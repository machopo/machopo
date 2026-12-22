# `audio`

Browser 側的聲音輸出（對應 Chromium 的 `media/audio/` 和 `services/audio/`）：每個 renderer 的每條 stream，各有自己的取樣率和聲道數，混成輸出裝置播的那一份。訊息在 `protocol::audio`。還沒有接到 `browser`，現在只有假的裝置。

## 用法

```rust
let output = AudioOutputDevice::new(Box::new(device), move |client, event| {
    // 告訴那個 renderer（`AudioClientEvent`）。在混音的 thread 上，不能等。
})?;
output.request(client, request)?;   // 收到 `AudioHostRequest` 時；Err 是壞訊息
output.forget_client(client);       // renderer 不在了
```

- `AudioOutputDevice`：建一條 thread（`AudioOutputDevice`），沒有 stream 要播時睡著；丟掉它就結束。`request` 可以在任何 thread 呼叫。
- `AudioDevice`：聲音從哪裡出去。`FakeAudioDevice` 是沒有人聽得到的：照時間消耗，把收到的交給一個函式，沒有裝置時和測試用。

## 怎麼運作

- **要了才給**：一條 stream 在播時，這裡最多有兩段（一段 40 ms，`protocol::audio::PIECE`）：在播的和下一段，連同要了還沒來的一起算。在播的那一段一用完就要下一段，所以 renderer 有約 40 ms 可以答。
- **一次混 10 ms**，先混好約 40 ms 放在裝置那裡（`device::AHEAD`）：混音的 thread 晚這麼多才聽得出來。
- **進來時就混成左右兩個聲道**（`channel_mixer`，比重照 Chromium 的 `ChannelMixingMatrix`），之後都只算兩個。不是數字的當 0，離譜地大的夾到 ±16，所以後面算出來的一定是數字。
- **轉取樣率**（`resampler`）：加窗的 sinc，往上轉 64 個 frame，往下轉照比例變寬。位置用整數記，播多久都不會漂。最後 32 個 frame 要等後面的來才放得出來，檔案的結尾補靜音。
- **斷掉或從中間開始的地方都用 5 ms 淡出淡入**，不會有「啪」的一聲：暫停、拖曳、關掉、renderer 不在了、來不及。新開的 stream 不淡入：短的音效可能一開頭就是它的全部。
- **暫停、拖曳、音量馬上算數**：只有已經交給裝置的那約 40 ms 改不了。
- **來不及時**：剩 5 ms 還沒有下一段就開始淡出，這時來了就再轉大聲；沒來就停下、說 `Starved`，等有滿滿一段才再出聲。位置不前進，晚到的照用。
- **時間**：`Playing` 說哪一個 frame 什麼時候出喇叭，renderer 照取樣率推算其他的；差超過 5 ms 才再說一次（裝置斷過、兩個時鐘走得不一樣快）。
- **名額**：同時在播的每個 renderer 最多 64 條、全部 256 條，因為共用一條混音的 thread。沒有名額的說 `NoRoom`，一條都不要；有人暫停、播完或關掉時給等最久的（`Room`）。暫停的不佔名額，開著的最多 128 條（每一條留著兩段）。
- 沒有東西播了 5 秒之後才停掉裝置。

## 不變量

- **不 panic**：收的是 renderer 給的東西，crate 根目錄打開 `unwrap_used`、`expect_used`、`indexing_slicing`、`panic`、`unreachable`。renderer 不會送的請求是 `BadAudioRequest`，由呼叫的一方結束它。
- **一個 renderer 留的有上限**：沒有要就不能給，一條 stream 最多兩段。
- **事件只由混音的 thread 送**，而且是放掉鎖之後照順序送：`request` 只改狀態，結果在下一次混音時說。
- 混音的狀態由一把鎖守著，收訊息的 thread 和混音的 thread 共用：每個請求做的事都比混一次短，而且壞訊息當場就知道。系統的 callback 不碰這把鎖。

## 模組

| 模組 | 職責 |
| --- | --- |
| `output_device` | `AudioOutputDevice`：混音的 thread、什麼時候醒來、開和停裝置 |
| `mixer` | 全部的 stream、名額、加總 |
| `output_stream` | 一條 stream 的狀態：要、答、播、暫停、拖曳、淡入淡出、告訴 renderer 的事 |
| `channel_mixer` | 1 到 8 個聲道混成左右兩個 |
| `resampler` | 轉取樣率 |
| `device` | `AudioDevice`、`FakeAudioDevice` |

## 測試

```sh
cargo test -p audio
```

混音的測試（`output_device` 的 `tests`）用假的裝置和手動往前走的時鐘，只有一個測試用真的 thread 和時間（它只等事情發生，不看多久）。轉取樣率的用純音量：該有的強度、旁邊有沒有多出來的。

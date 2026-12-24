# `audio`

Browser 側的聲音輸出（對應 Chromium 的 `media/audio/` 和 `services/audio/`）：每個 renderer 的每條 stream，各有自己的取樣率和聲道數，混成輸出裝置播的那一份。訊息在 `protocol::audio`，和 renderer 接起來的是 `browser` 的 `AudioService`。

## 用法

```rust
let manager = Box::<CpalAudioManager>::default();
let output = AudioOutputDevice::new(manager, move |client, event| {
    // 告訴那個 renderer（`AudioClientEvent`）。在混音的 thread 上，不能等。
})?;
let client = output.add_client(id, playing);   // 一個 renderer；`playing` 是它的 `Budget`
client.request(request)?;                      // 收到 `AudioHostRequest` 時；Err 是壞訊息
drop(client);                                  // renderer 不在了，它的聲音淡出
```

- `AudioOutputDevice`：建一條 thread（`AudioOutputDevice`），沒有 stream 要播時睡著；丟掉它，thread 自己結束，不等它（它可能正在等當住的聲音系統）。在 macOS 和 Windows 上它一開始就提高自己的優先權（`ipc::platform::raise_thread_for_audio`）。
- `AudioClient`：一個 renderer。可以在任何 thread 用；`AudioOutputDevice` 先丟掉的話，它的請求照收，沒有人聽得到。
- `AudioManager`：開出 `AudioDevice`，也就是聲音從哪裡出去。`CpalAudioManager` 開系統的預設裝置；`FakeAudioManager` 開沒有人聽得到的，照時間消耗、把收到的交給一個函式，不要出聲時和測試用。

## 怎麼運作

- **要了才給**：一條 stream 在播時，這裡最多有兩段（一段 40 ms，`protocol::audio::PIECE`）：在播的和下一段，連同要了還沒來的一起算。在播的那一段一用完就要下一段，所以 renderer 有約 40 ms 可以答。
- **一次混 10 ms**，先混好約 40 ms 放在裝置那裡（`device::AHEAD`）：混音的 thread 晚這麼多才聽得出來。裝置要很多時（剛開好、這條 thread 晚了），混 20 ms 就先停 2 ms，讓 renderer 有時間答：一條 stream 手上可能只剩一段。
- **進來時就混成左右兩個聲道**（`channel_mixer`，比重照 Chromium 的 `ChannelMixingMatrix`），之後都只算兩個。不是數字的當 0，離譜地大的夾到 ±16，所以後面算出來的一定是數字。
- **轉取樣率**（`resampler`，比重是 `media_base` 的 `SincKernel`）：加窗的 sinc，往上轉 64 個 frame，往下轉照比例變寬。位置用整數記，播多久都不會漂。最後 32 個 frame 要等後面的來才放得出來，檔案的結尾補靜音。
- **斷掉或從中間開始的地方都用 5 ms 淡出淡入**，不會有「啪」的一聲：暫停、拖曳、關掉、renderer 不在了、來不及。新開的 stream 不淡入：短的音效可能一開頭就是它的全部。
- **暫停、拖曳、音量馬上算數**：只有已經交給裝置的那約 40 ms 改不了。
- **來不及時**：剩 5 ms 還沒有下一段就開始淡出，這時來了就再轉大聲；沒來就停下、說 `Starved`，等有滿滿一段才再出聲。位置不前進，晚到的照用。
- **時間**：`Playing` 說哪一個 frame 什麼時候出喇叭，renderer 照取樣率推算其他的；差超過 5 ms 才再說一次（裝置斷過、兩個時鐘走得不一樣快）。
- **名額**：同時在播的每個 renderer 最多 64 條（呼叫的人給的 `Budget` 的上限，一條一個 `Charge`，所以誰用了多少讀得到）、全部 256 條，因為共用一條混音的 thread。沒有名額的說 `NoRoom`，一條都不要；有人暫停、播完或關掉時給等最久的（`Room`）。暫停的不佔名額，開著的最多 128 條（每一條留著兩段）。
- 有東西要播才開裝置，沒有東西播了 5 秒之後才關掉。

## 裝置

- **開裝置時不拿鎖**：可能要幾百 ms，這時 renderer 照樣答。
- **callback 只碰 ring**（`ring`）：一頭寫、一頭讀，位置和時間都是 atomic，不拿鎖、不配置記憶體。快用完時自己淡出，不靠混音的 thread。
- **callback 一次拿走的，照時間慢慢補**：一次拿 170 ms 的裝置也只向 renderer 一段一段要，到下一次 callback 時剛好補滿。
- **時間**：每次 callback 用當下的 `TimeTicks` 加 `cpal` 說的「還要多久出喇叭」，不用 `cpal` 自己的時刻（每個系統的時鐘不一樣）。有的系統一開始說 0，不信；連續說了 20 次才信。知道之前不混。
- **一律用裝置現在的格式開**：在 macOS 上要別的會改掉硬體的設定，影響其他程式。
- **Windows 上直接開現在是預設的那個裝置，不用 `cpal` 代表「預設」的那一個**：有裝置被拔掉之後，後者就再也開不起來（`cpal_device` 的 `default_output` 寫了為什麼），到 process 結束為止。預設換了因此沒有人說，由一條 thread（`AudioDeviceListener`，裝置開著時才有）每秒問一次，換了就當成壞了、重開。不在混音的 thread 上問：一次要幾 ms，電腦忙時更久。
- **沒有裝置、開不起來、或壞了**：先換成沒有人聽得到的，每秒再試一次，開得起來就換回來。取樣率不一樣時，還沒播的照新的轉。
- **怎樣算壞了**：`cpal` 說的（換裝置後要重開、裝置不見、聲音伺服器斷線），或 5 秒沒有 callback（睡眠和有的系統什麼都不說）。不到一秒就壞的，等一秒再開。
- **Linux 上有過聲音伺服器，就只等它回來**，不退到 ALSA：ALSA 可能就是硬體，佔住了伺服器反而拿不到。和它的連線一直留著：丟掉 `cpal::Host` 不會真的斷，一台伺服器給全部程式的名額有限。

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
| `device` | `AudioManager`、`AudioDevice`，沒有人聽得到的那一種 |
| `cpal_device` | 系統的裝置：開、什麼時候算壞了、跟著預設的裝置換（Windows）、寫成裝置的格式 |
| `ring` | 混好的放在這裡等 callback 拿；下一個 frame 什麼時候出喇叭 |

## 測試

```sh
cargo test -p audio
```

混音的測試（`output_device` 的 `tests`）用假的裝置和手動往前走的時鐘，只有兩個測試用真的 thread 和時間（它們只等事情發生，不看多久）。轉取樣率的用純音量：該有的強度、旁邊有沒有多出來的。

真的裝置只能手動試，換 `cpal` 的版本時每個平台都要：

```sh
cargo run -p audio --example play -- 60 0.02   # 放 60 秒很小聲的長音
```

它印出每次更正的時間、斷音和重開。放的時候換預設的裝置、拔掉耳機、睡眠再醒來，都要能接著播，而且沒有事的時候不會有更正。Linux 上不想動到自己的桌面時，用另一個 `XDG_RUNTIME_DIR` 開一組 `pipewire`、`wireplumber -p policy`、`pipewire-pulse`，用 `pactl load-module module-null-sink` 加虛擬的喇叭，可以隨意換、拿掉、整組重開。

ring 的記憶體順序在 x86 上測不出來，改它時用 Miri 跑（約 20 秒；nightly 的日期見 `python3 scripts/test.py ipc miri`）：

```sh
CARGO_TARGET_DIR=target/miri cargo +<nightly> miri test -p audio --lib -- two_threads
```

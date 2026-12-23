# `media`

renderer 這一側的播放流程（對應 Chromium 的 `media/filters/` 和 `media/renderers/`）：讀檔案、拆成一包一包、解碼。不認得元素、文件和請求，所以不用頁面就測得到。

## 用法

```rust
let mut demuxer = media::open(source)?;                    // 看內容認出是什麼檔案，讀到第一個聲音
let track = demuxer.audio();                               // 格式，和有幾個 frame（檔案說的，或照長度猜的）
let mut decoder = media::audio_decoder(track.config)?;
while let Some(packet) = demuxer.next_packet()? {
    decoder.send(&packet)?;
    while let Some(buffer) = decoder.receive()? {          // f32，每個聲道輪流；從第幾個 frame 開始
    }
}
```

- **都會等**：資料還沒來時 `DataSource::read` 停在那裡，所以每個檔案在自己的 thread 上跑。要它放手時，讓來源回 `ReadError::Aborted`。
- **時間都是 frame**：從聲音的開頭數，照檔案的取樣率。編碼器在前後多補的那些不算，解碼器會拿掉。
- **`Error`**：`Read` 是資料來不了（不要了，或斷線），`NotSupported` 是播不了的檔案，`Malformed` 是壞掉的。出錯之後那個 demuxer 或 decoder 就不能再用。

## 怎麼運作

- **`Demuxer` 和 `AudioDecoder` 是自己的介面**，Symphonia 是其中一種實作（`symphonia_demuxer`、`symphonia_decoder`）。同一種檔案可以換解碼器，也可以換拆檔案的。
- **壞掉的一包沒有聲音，後面的照播**，位置不變：`AudioBuffer::start` 會跳過那一段，由用的人補靜音。檔案被截斷時，播到斷掉的地方就結束。
- **Symphonia 遇到壞檔案可能 panic**，所以呼叫它的地方都接住（`or_malformed`），當成檔案壞掉。
- **來源壞了要自己記**（`Failure`）：打開檔案時，Symphonia 會把讀取的錯誤說成「認不得的格式」，原因要看我們記的。來源失敗一次之後就要一直失敗：Symphonia 會略過有些讀取的錯誤，再讀一次時才會發現。
- **跟它說來源不能跳著讀**：能跳的話，它一打開就先去檔案的最後找標題，網路上的檔案要多一個請求。
- **ID3v2 自己跳過**：裡面是標題和封面圖片，用不到；給 Symphonia 讀的話，圖片會整張留在記憶體，標籤太長時（超過 1 MB）也找不到後面的聲音。
- **長度**：檔案有說就用它的。沒說時，PCM 用位元組數算；MP3 先讀 16 包，用平均的大小推（位元率一直變的檔案會不準）。伺服器沒說檔案多長時就不知道。

## `canPlayType` 的表

在 `mime`，和 Chromium 的 `media::MimeUtil` 一樣。加一種格式時，`Cargo.toml` 的 `symphonia` 的 feature、`AudioCodec`、這張表和測試一起改。

## 測試

`cargo test -p media`。測試用的 MP3 和 `ffmpeg` 解出來的樣子在 `tests/data/`（怎麼做的見那裡的 README）；WAV 由測試自己組。`broken.rs` 把檔案剪短、改掉幾個位元組，確認不會 panic 也不會卡住。

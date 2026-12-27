# `media_base`

影音裡，renderer 的播放流程（`media`）和別的 process 都要用的部分（對應 Chromium 的 `media/base/`）：Browser 的聲音輸出（`audio`）也要用的混音和轉取樣率，和 GPU process 的解碼器（`viz`）也要讀的 H.264 的參數、VP9 每張的開頭，和系統的 H.264 解碼器每一包要另外知道的。只算數字、讀位元組：不認得檔案、stream 和裝置，只依賴 `gfx`（大小和範圍的型別）。不是兩邊都要用的不放這裡。

## `SincKernel`

兩個 frame 之間的聲音：附近的 frame 各乘一個比重加起來（加窗的 sinc，Chromium 的 `SincResampler`）。

```rust
let kernel = SincKernel::new(48_000, 44_100);              // 比例一樣的共用一份：算比重要一點時間
let window = &frames[at..at + kernel.taps()];              // 中間兩個 frame 之間
let frame = kernel.convolve(0.25, window);                 // 前一個 frame 之後四分之一的地方
```

- **輸出比輸入少時照比例變寬**：高過輸出放得下的頻率要先拿掉，不然會變成別的低音。輸出比較多、或一樣多時都是 64 個 frame，也都是同一份（`is_for`）。
- 每個 frame 有幾個聲道由型別決定（`[f32; N]`），一次算完。
- `along` 可以是 1（剛好在下一個 frame）：從 `f64` 轉成 `f32` 時會進位到那裡。

`Resampler` 用它轉取樣率，`media` 用它改播放的速度又不管音調時（`audio_renderer_algorithm`）。

## `to_stereo` 和 `Resampler`

任何聲道數、任何取樣率的聲音變成左右兩個聲道、另一個取樣率（Chromium 的 `ChannelMixer` 和 `SincResampler`）。`audio` 用在每一條 stream，`media` 用在播到一半會換格式的聲音。

```rust
let frames = to_stereo(&samples, 6, |sample: f32| sample); // 1 到 8 個聲道，照 WAVE 的順序；比重照 ChannelMixingMatrix
let mut resampler = Resampler::new(22_050, 48_000, Some(kernel)); // 一樣快的不用 kernel
resampler.push(frames);                                    // 一段一段給，結果和一次給完一樣
while let Some(frame) = resampler.next_frame() {}                // 最後 32 個 frame 要等後面的來
resampler.finish();                                        // 後面沒有了：補靜音，把剩下的拿出來
```

- 位置用整數記，播多久都不會漂。
- `to_stereo` 不管數字合不合理：`audio` 先把不是數字的當 0、離譜地大的夾住。

## `H264Stream`

系統的 H.264 解碼器會自己拆封包，但是要先告訴它畫面是什麼樣子，有些封包給了它反而會出錯。`H264Stream` 一包一包看，說每一包要不要給、給之前要先說什麼：`viz` 給 VideoToolbox、Media Foundation 和 Linux 系統的 FFmpeg（用顯示卡解的）、`media` 給 Media Foundation（用 CPU 解的）用的是同一份。

```rust
let mut stream = H264Stream::new(avcc, rules)?;            // 哪些收、要不要拿掉裁切、換了參數能不能接著解，由解碼器的 `H264Rules` 說
match stream.next(packet, time)? {
    H264Step::Skip => {}                                   // 比開始解的那個 key 還早顯示，要靠更前面的：不給
    H264Step::Decode { sps, record, packet } => {}         // `record` 有的時候，要先給它這一組參數
}
stream.restart();                                          // 下一包是別的地方的
```

- **用哪一組參數看每張畫面自己說的**：一份檔案可以有好幾組，後來的會蓋掉同號碼的。
- **參數最多留 64 KiB**（`MOST_BYTES_OF_SETS`），超過是 `NotSupported`。
- 解碼器吃的是沒有長度、只有記號的（Annex B）時，用 `h264` 的 `to_annex_b` 轉。
- 解碼器給的畫面只帶著一個數字，順序也和封包不同。`ComingPictures` 記著每個數字是哪一包的：`push` 給下一包的數字，`take` 拿回那一包的。不會來的（壞封包）最多記 64 個。

## `h264` 和 `BitReader`

影片說自己的畫面是什麼樣子，不解碼就讀得到（Chromium 的 `media::H264Parser`，只有 SPS 的部分）。

```rust
let sets = ParameterSets::of_record(avcc)?;                // MP4 的 avcC 裡的，或封包裡的（of_packet）
let sps = Sps::read(sets.sps.first()?)?;                   // 大小、裁切、色彩、要等幾張
let record = sets.to_record(4)?;                           // 組一份新的 avcC
```

- **位元組是網頁給的，可以是任何東西**：讀不懂、截斷了、數字大得不合理都是 `None`，不 panic，也不照裡面寫的數字配記憶體。
- `coded_size` 是整張編碼的大小，`visible_rect` 是其中看得到的。
- `reorder_depth` 是一張畫面最多要等幾張才輪到它顯示。影片沒寫時照 level 和大小算最多能留幾張（Chromium 的 `ComputeH264ReorderWindow`），所以只會多等，不會少等。
- `Samples` 只讀到位元深度就停：檔案的參數被截斷時，`media` 還是看得出解不解得了。

## `vp9`

VP9 沒有另外的參數，每一張的開頭說自己是什麼（Chromium 的 `media::Vp9Parser`，只有開頭的一小段）。

```rust
for frame in frames(packet) {                              // 一包可能有好幾張，照解碼的順序；裝不下的是 None
    let header = FrameHeader::read(frame?)?;               // profile、是不是 key、顯不顯示
}
let key = KeyFrame::read(frame)?;                          // key 才有：大小、色彩、範圍
```

- 和 `h264` 一樣，位元組可以是任何東西，讀不懂就是 `None`。
- `KeyFrame` 只讀 profile 0 的。大小是解出來的，不管影片另外寫的顯示大小（`render_size`），和 FFmpeg 一樣。
- 不是 key 的也可能換大小、換色彩（`is_intra_only`），`KeyFrame` 說的到那裡為止。

## 測試

`cargo test -p media_base`。讀出來的和 FFmpeg 對同一批影片說的一樣，在 `cargo test -p media_ffmpeg --test it h264_parser::` 和 `cargo test -p media_ffmpeg --test it vp9_parser::`。轉出來乾不乾淨由 `resampler` 和 `media` 的 `audio_renderer_algorithm` 用純音量。

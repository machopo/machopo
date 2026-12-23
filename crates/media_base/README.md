# `media_base`

聲音的算法裡，renderer 的播放流程（`media`）和 Browser 的聲音輸出（`audio`）都要用的部分（對應 Chromium 的 `media/base/`）。只算數字：不認得檔案、stream 和裝置，不依賴別的 crate。不是兩邊都要用的不放這裡。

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

`audio` 用它轉取樣率（`resampler`），`media` 用它改播放的速度又不管音調時（`audio_renderer_algorithm`）。

## 測試

`cargo test -p media_base`。轉出來乾不乾淨由 `audio` 的 `resampler` 和 `media` 的 `audio_renderer_algorithm` 用純音量。

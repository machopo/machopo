# media_ffmpeg

FFmpeg 的 H.264、VP9、AAC、Opus 解碼器，包成 safe 的 API（Chromium 的 `//media/ffmpeg`，和它的 `FFmpegVideoDecoder`、`FFmpegAudioDecoder` 對封包做的事）。它只解碼：壓縮的封包進來，畫面或聲音出去；不認得檔案格式（MP4、WebM）、網頁和畫面怎麼顯示，只依賴 `base`（`sanity.py deps` 檢查）。

FFmpeg 是 C，所以這個 crate 可以寫 `unsafe`，論證在 `soundness.md`。

## 用法

```rust
let limits = VideoLimits { max_side: 8192, max_pixels: 8192 * 4352 };
let mut decoder = VideoDecoder::new(VideoCodec::H264, &avcc, limits, threads)?;
for (packet, timestamp) in packets {
    decoder.send(packet, timestamp)?;
    while let Some(frame) = decoder.receive()? {
        for row in frame.y().rows() { /* 一列，frame.width() 個位元組 */ }
    }
}
decoder.finish(); // 之後 receive 到 None：解碼器還留著的
```

`AudioDecoder` 一樣，拿到的 `AudioFrame` 是每個聲道一段 `f32`（`samples(channel)`）。

- **`send` 一次、`receive` 到 `None`**。不收就一直送會得到 `FramesWaiting`，那一包沒有被收下，收完再送一次。
- **封包壞了是 `InvalidData`**，後面的可能照樣解得出來。**`Unsupported` 是整個串流不支援**：超過 `VideoLimits`、不是 8 bit 的 4:2:0、聲音超過 8 聲道。
- **大小、取樣率、聲道數每一張（段）都重新看**：串流中途可以換。HE-AAC 給的取樣率是檔頭前面寫的兩倍。
- **`VideoLimits` 由用的人給**，沒有預設值：檔案說自己多大，解碼器就先配置好幾張那麼大的記憶體。整張的上限（`max_pixels`，寬度先補到 64 的倍數）在配置之前檢查，每一邊的（`max_side`）在拿到畫面時檢查。
- **執行緒數由用的人給**（1 到 16）：只有它知道畫面多大、同時有幾個影片、分頁是不是在背景。多一條，畫面就可能晚一包出來，也多佔一張畫面的記憶體。
- **聲音開頭多出來的 sample 沒有丟**：Opus 的寫在 `OpusHead`、AAC 的寫在容器裡，由用的人丟。
- **`extradata`**：H.264 是 MP4 的 `avcC`（封包就是 MP4 裡的樣子）；AAC 是 `AudioSpecificConfig`；Opus 是 `OpusHead`（MP4 的 `dOps` 內容相同、順序不同，要先轉）；VP9 沒有。
- **`flush`** 用在拖曳：之前送的都忘掉，下一包要是 key frame。
- 畫面和聲音可以留著、交給別的 thread，解碼器先關掉也沒關係。留著的畫面是解碼器的記憶體，多留一張就多配置一張。

## FFmpeg 從哪裡來

`build.rs` 從我們的 fork（https://github.com/machopo/grempreg）的 release 下載編好的靜態函式庫和同一份標頭檔產生的綁定，放在 cargo 的資料夾（`~/.cargo/.grempreg/`），每次解開之前比對 `grempreg.txt` 的 SHA-256；不符、下載失敗、沒有這個平台都停下來，不換成別的版本。要有系統的 `curl`。

`GREMPREG_DIR` 指到 fork 的 `machopo/build.py` 留下的資料夾時用那一份，不下載也不驗證：改 fork 的時候，或在沒有編好的平台上用。

換一個 release：改 `grempreg.txt` 的 tag 和雜湊，跑測試，照 `soundness.md` 的「升級時」重看一次假設。

## 測試

`cargo test -p media_ffmpeg`。整合測試在 `tests/it/`：

| 檔案 | 測什麼 |
| --- | --- |
| `decode.rs` | 每種格式解出來的和 `ffmpeg` 的相同：畫面逐位元組（1 條和 4 條執行緒），聲音差在 16 bit 的 2 階以內 |
| `use_of_it.rs` | 用的人能做的事：關掉解碼器之後的畫面、`flush`、沒收就再送、上限、不支援的格式 |
| `h264_fields.rs` | 自己寫出來的 H.264 小串流，單數行和雙數行分開送、少了一半、中途換大小：交出去的畫面不會再變，除了 FFmpeg 的一個已知的 bug（`soundness.md` 的「已知的例外」） |
| `bad_data.rs` | 固定的幾百組改壞的封包 |
| `release.rs` | 下載和驗證（`build/prebuilt.rs`），用本機的資料夾代替 GitHub |

FFmpeg 不會給、但是要擋住的畫面（行寬太短或是負的、超出記憶體、對不齊）用手做的 `AVFrame` 測，在 `src/` 各檔案的單元測試。樣本怎麼來的見 `tests/samples/README.md`。renderer 的 sandbox 裡真的解一段在 `shell` 的 `renderer_sandbox*` 測試。

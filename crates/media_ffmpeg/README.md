# media_ffmpeg

FFmpeg 的 VP9 和 Opus 解碼器，Linux 上還有系統裝的 FFmpeg 的 H.264 和 AAC 解碼器，包成 safe 的 API（Chromium 的 `//media/ffmpeg`，和它的 `FFmpegVideoDecoder`、`FFmpegAudioDecoder` 對封包做的事）。它只解碼：壓縮的封包進來，畫面或聲音出去；不認得檔案格式（MP4、WebM）、網頁和畫面怎麼顯示，只依賴 `base`，Windows 上另外有 `windows`，Linux 上有 `libc`（`sanity.py deps` 檢查）。

連結進來的 FFmpeg 是我們的 fork 編的，只有 VP9 和 Opus。H.264 和 AAC 有專利，所以裡面沒有，由系統的解碼器解：Linux 上是執行時載入使用者裝的 FFmpeg（下面的「系統的 FFmpeg」），macOS 和 Windows 的不在這個 crate（`media_platform`、`viz_platform`）。

FFmpeg 是 C，所以這個 crate 可以寫 `unsafe`，論證在 `soundness.md`。

## 用法

```rust
let limits = VideoLimits { max_side: 8192, max_pixels: 8192 * 4352 };
let mut decoder = VideoDecoder::new(limits, threads)?; // VP9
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
- **`extradata`**（只有聲音的要）：AAC 是 `AudioSpecificConfig`；Opus 是 `OpusHead`（MP4 的 `dOps` 內容相同、順序不同，要先轉）。
- **`flush`** 用在拖曳：之前送的都忘掉，下一包要是 key frame。例外是 HE-AAC：FFmpeg 只清掉 AAC 的，它的上半部（SBR）還在，下一包有前面的聲音。不要的話重開一個解碼器（約 0.1 ms）。
- 畫面和聲音可以留著、交給別的 thread，解碼器先關掉也沒關係。留著的畫面是解碼器的記憶體，多留一張就多配置一張。
- **解碼器關掉、畫面都放掉之後，記憶體還給系統**。Linux 的 glibc 平常會自己留著大部分，所以開影像的解碼器時改它的設定（`src/memory.rs`）：整個 process 裡用 `malloc` 的，128 KiB 以上的都直接向系統要。

### 系統的 FFmpeg（Linux）

H.264 和 AAC 用使用者自己裝的 `libavcodec`（`src/system/`）。

- **`load` 在進 sandbox 之前叫一次**：它找 `libavcodec.so` 的 60 到 63，要讀檔案；之後的解碼什麼都不用再開。沒有叫的話，第一次用到時才找。
- **AAC 也是 `AudioDecoder`**（`AudioCodec::Aac`，只有 Linux 有），用法和 Opus 一樣。
- **H.264 是 `SystemH264Decoder`**：封包是 Annex B，第一包（和換參數時）前面要帶著 SPS、PPS。它只說畫面多大、是第幾包的，已經照串流裁好；色彩、像素的形狀由用的人自己讀串流，因為 OpenH264 不說。
- **它用哪個解碼器看系統**：先用 FFmpeg 自己的，沒有時用 OpenH264（Fedora 自己的那一份只有它）。`takes_fields` 說會不會解交錯的，也就是是不是前者。
- **OpenH264 只能從 IDR 開始解**：從別種 key frame 開始的話，每一包都是 `InvalidData`，到下一個 IDR 為止。
- **換大小、拖曳時換一個**（換大小時先 `finish`、收完）：OpenH264 會丟掉留著的，或忘不掉之前的。
- **沒有裝、版本不認得、裝了卻打不開，都是沒有這種解碼器**（`SystemH264Decoder::is_there`、`has_aac`），`new` 是 `Unsupported`。

### 顯示卡解（Windows、Linux）

`D3d12VideoDecoder`（Direct3D 12）和 `VaapiVideoDecoder`（VA-API）解 VP9，用法一樣（`send` 一次、`receive` 到 `None`、`finish`），解析照舊是 FFmpeg，像素由顯示卡的驅動解，在 GPU process 裡用。Linux 的 H.264 是另一個，`VaapiH264Decoder`（最後面）。不一樣的：

- **顯示卡解不了的不會改用 CPU 解**，一律說錯：沒有影片解碼器、不是 8 bit 的 4:2:0、大小不行。`is_for_gpu` 由用的人給，每次串流說出大小時都會問，還沒碰到驅動。
- **VP9 中途換了大小就不能再用**：換大小的那一包，`send` 說 `Error::SizeChanged`，驅動沒有聽到新的大小。之前給的畫面照樣等得到。再建一個、同一包再送一次就接得下去，只要那一包不用前面的畫面（key frame）；要用到的是 `InvalidData`。VP9 換大小之後可以拿之前大小的畫面來畫，FFmpeg 換大小時重建的驅動解碼器卻不認得它們，不會說錯，畫出來是壞的。
- **`receive` 不等顯示卡**：給的是 `UnfinishedVideoFrame`，顯示卡可能還在解。它的 `wait` 才等到做完、給畫面，所以不要在還有別的事的 thread 上叫。等之前可以先送下一包，顯示卡中間就不會停下來。不要的可以不等、直接丟掉。
- **畫面留在顯示卡上**：拿著 `D3d12VideoFrame`、`VaapiVideoFrame` 的時候解碼器不會再寫那一塊，丟掉就是還回去。`visible_rect` 說畫面在裡面的哪裡：解碼的大小比畫面大。
- **沒有 `flush`**：拖曳時丟掉、重建。FFmpeg 的 `flush` 不重建顯示卡的解碼器，有的驅動之後會解錯。
- **壞的資料是錯**（`AV_EF_EXPLODE`）：CPU 解時 FFmpeg 會把缺的補起來再交，這裡不要驅動看到壞的。

兩個平台不同的：

- **Windows**：建的時候給它 `ID3D12Device`，畫面就在那個 device 的 texture（NV12）裡。device 沒了是 `DeviceLost`。
- **Linux**：建的時候給它 `VaDisplay`，一張顯示卡一個，所有解碼器共用。`VaDisplay::open` 收那張顯示卡的 `/dev/dri/renderD*`；它載入 libva 和驅動，要讀檔案，所以要在進 sandbox 之前叫，之後就不再開檔案。`wait` 另外給 `Nv12Memory`：Y 和 UV 各在哪一塊 dmabuf 的哪裡、怎麼排的。拿它做成 texture 是 `viz_platform` 的事。解碼器輪流解進幾個 surface，`UnfinishedVideoFrame::surface` 說是哪一個：同一個解碼器給的，編號一樣就是同一塊記憶體，匯入過的可以再用；換了解碼器就不算。
  - **系統沒有 libva 照樣能用這個 crate**：執行時才載入（`src/libva.rs`），沒有就是 `CantOpen::NoLibrary`。FFmpeg 自己也叫 libva 的函式，靜態連結時要有人定義，同一個檔案裡的轉接就是。FFmpeg 換版本後多叫了哪一個，連結時會說少了它，加進那張表。
  - **驅動會什麼看發行版**（`VaDisplay::decodes`）：有的因為專利拿掉了 H.264。
  - **不知道能不能從好幾條 thread 叫的驅動不用**（`CantOpen::NotForThreads`）：現在收 Mesa 的和 Intel 的 `iHD`。
  - `wait` 等兩次：先問驅動（`vaSyncSurface`），再問核心那塊 dmabuf 還有沒有人在寫。Mesa 26.3 以前的驅動在解碼器關掉之後（影片中途換大小時 FFmpeg 會關）就忘了還在解的畫面，只問它會拿到解到一半的。
  - 每個 plane 不是單獨一層的不收（`Unsupported`）：有些驅動會另外附一份壓縮的資訊，Vulkan 沒有驅動讀得懂。
  - **H.264 是 `VaapiH264Decoder`**，系統的 FFmpeg 解析，經過同一個 `VaDisplay` 解。要有兩樣才有（`is_there`）：驅動會 H.264，系統的 FFmpeg 有自己的 H.264 解碼器（OpenH264 不會叫驅動）。封包和 `SystemH264Decoder` 一樣是 Annex B，畫面一樣只說多大、是第幾包的，`wait` 給的一樣是 `Nv12Memory`。一個解碼器只解一組參數的畫面，換了就另外建一個。`held` 說用的人最多同時拿著幾張：FFmpeg 6 的 surface 有幾個是一開始就定好的，拿走太多就沒得解。
  - **key 之前的畫面也要給它**：從中間的 key 開始時，後面可能跟著幾張更早顯示的，它自己不會交出來。跳過它們的話編號會有空缺，9.1 之前的 FFmpeg 補空缺時會告訴驅動錯的順序，之後的畫面都是壞的。

## FFmpeg 從哪裡來

`build.rs` 從我們的 fork（https://github.com/machopo/grempreg）的 release 下載編好的靜態函式庫和同一份標頭檔產生的綁定，照 `grempreg.txt` 的 SHA-256 驗證；怎麼下載、`GREMPREG_DIR` 怎麼用，見 `crates/prebuilt/README.md`。

fuzzer（`--cfg fuzzing`）在 Linux 上連結同一個 release 的另一份（`-fuzz`）：帶 AddressSanitizer 和「走到哪裡」的標記，沒有組合語言。其他平台沒有這一份，fuzzer 連結平常的，建置時有警告。

換一個 release：`python3 scripts/ci.py ffmpeg <tag>` 下載它、算雜湊、改寫 `grempreg.txt`；整個步驟見 `docs/README.md` 的「升級 FFmpeg」。FFmpeg 出了新的修正版時，每天的 CI 會失敗（`ci.py ffmpeg --check`）。

## 測試

`cargo test -p media_ffmpeg`。整合測試在 `tests/it/`：

| 檔案 | 測什麼 |
| --- | --- |
| `decode.rs` | 每種格式解出來的和 `ffmpeg` 的相同：畫面逐位元組（1 條和 4 條執行緒），聲音差在 16 bit 的 2 階以內。H.264 的 `.pictures` 也真的是 `ffmpeg` 解出來的那些（`tests/samples/README.md`） |
| `use_of_it.rs` | 用的人能做的事：關掉解碼器之後的畫面、`flush`、沒收就再送、上限、不支援的格式 |
| `system_h264.rs` | 系統的 FFmpeg 解的 H.264：和 `.pictures` 的相同、太大的和 10 bit 的是錯誤、改壞的封包（只有 Linux）。AAC 的在 `decode.rs`、`use_of_it.rs` 和 `bad_data.rs`，也只有 Linux |
| `h264_parser.rs`、`vp9_parser.rs` | `media_base` 自己讀出來的（大小、色彩、哪幾張留著）和 FFmpeg 說的一樣 |
| `memory.rs` | 放掉的大塊記憶體還給系統（只有 Linux 的 glibc） |
| `h264_fields.rs` | 自己寫出來的 H.264 小串流，單數行和雙數行分開送、少了一半、中途換大小：系統的 FFmpeg 交出去的畫面不會再變，除了它的一個已知的 bug（`soundness.md` 的「已知的例外」；只有 Linux，OpenH264 解不了所以跳過） |
| `bad_data.rs` | 固定的幾百組改壞的封包 |
| `decoder_fuzz.rs` | fuzzer 對解碼器做的事，和它自己的測試；重放 `fuzz/regressions/` |

顯示卡解的部分，單元測試（`src/hardware.rs`、`src/d3d12.rs`、`src/libva.rs`、`src/vaapi.rs`、`src/system/vaapi.rs`）只到驅動之前：Windows 用 CPU 的 device（WARP），它不會解碼；Linux 上有驅動時打開它、建解碼器再放掉，不送封包。真的解出來和 CPU 解的（H.264 是 `.pictures`）比，在 `viz` 的 `drawing_tests::video::decoded::by_the_gpu`，要自己指定才跑（`docs/testing.md` 的「測試的種類」）。

FFmpeg 不會給、但是要擋住的畫面（行寬太短或是負的、超出記憶體、對不齊）用手做的 `AVFrame` 測，在 `src/` 各檔案的單元測試。樣本怎麼來的見 `tests/samples/README.md`。renderer 的 sandbox 裡真的解一段在 `shell` 的 `renderer_sandbox*` 測試。

### Fuzz

`python3 scripts/test.py media_ffmpeg fuzz` 跑兩個 fuzzer，VP9 和 Opus 各一個（`fuzz/`，cargo-fuzz）；每天的 CI 也跑。輸入是 extradata 和一串封包，加上用的人在中間做的事：幾條執行緒、`flush`、`finish`、先不收、留著或放掉之前的畫面。看的是：不當掉、不越界、一分鐘內跑得完，交出去的都在上限之內、讀得到，而且之後不變。系統的 FFmpeg 沒有 fuzzer：那一份沒有 AddressSanitizer，也不是我們編的，出錯了只能由發行版換；它只跑 `bad_data.rs` 和 `system_h264.rs` 固定的幾百組。

輸入的格式就是樣本的 `.packets`，所以 fuzzer 從 `tests/samples/` 開始；加一個用到新功能的樣本，它就走得到更多地方。跑完之後，找到的輸入全部再用 machopo 平常連結的那一份跑一次，看組合語言會不會當掉。

在 macOS 上要讓 FFmpeg 也帶標記，要自己編一份，用 `GREMPREG_DIR` 指過去：fork 的 `machopo/build.py --fuzz` 只讓 Linux 編。

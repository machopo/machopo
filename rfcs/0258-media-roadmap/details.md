# RFC 0258 的細節：現況、量測、三家的做法和沒選的做法

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，要開哪些 RFC 在 `roadmap.md`，這裡不重複。

**這些事實怎麼來的**（2026-12-22）：machopo 的現況是讀 `main`（`9e81d530`）；Chromium 的是讀 `chromium/src` 的 `main` 上列出的檔案，Firefox 的是讀 `mozilla-firefox/firefox` 的 `main`。標【照記憶】的沒有讀原始碼。數字都是在同一台機器上量的：Windows 11、i9-13900K、release build。

## machopo 的現況

- `<audio>`、`<video>`、`<source>`（在媒體元素裡的）、`<track>`：沒有行為；沒有解碼器、聲音輸出、控制列。
- `protocol::viz::ResourceFormat` 只有 `Rgba8Premul`；renderer 送的 shared image 一張最多 `MAX_SHARED_IMAGE_BYTES`（一塊 tile，256 × 256 × 4）。
- `CompositorFrame` 的 quad 是純色、texture、surface、render pass；`compositor` 的 `Layer` 是 `Picture` 和 `Surface`。
- `viz_platform` 的 `PlatformPresenter` 是一層底色加一層內容（[RFC 0156](../0156-platform-compositing/README.md)）。
- 已經有、用得上的：`net` 的 `Range` 請求（送 `Accept-Encoding: identity`）、`blob:` 的 206；CSP 的 `media-src` 已經解析，沒有東西可以擋（[RFC 0239](../0239-csp-fetch-directives/README.md)）；user activation；共用的時鐘 `ipc::TimeTicks`；`ipc` 的共用記憶體；GPU process 交畫面用的 dmabuf 和 composition surface 的 handle（[RFC 0250](../0250-gpu-process/README.md)）。
- wgpu 30.0.1：NV12 的 texture 在 DX12 和 Vulkan 有、Metal 沒有；wgpu-hal 的 Vulkan 匯入 dmabuf 只支援單一 plane，DX12 和 Metal 有 `texture_from_raw`；有 `EXTERNAL_TEXTURE` 的 feature。
- CI 的 runner 是 4 個 CPU、沒有 GPU（lavapipe）。

## 網站用什麼格式

- YouTube：VP9 加 Opus 為主；H.264 加 AAC 最高到 1080p；AV1 較新。來源是第三方的整理（[urtech，2025](https://www.urtech.ca/2025/06/solved-what-codecs-does-youtube-use/)），2026 年的優先順序沒查到。
- 一般網站放的檔案以 MP4（H.264 加 AAC）為主【照記憶】。

### WPT 要的格式

`../third_party/wpt` 的 `common/media.js`：`getVideoURI` 在支援 `vp9, opus` 時用 `.webm`，否則用 `.mp4`；`getAudioURI` 支援 `audio/ogg` 時用 `.oga`，否則用 `.mp3`。

- `media/` 的 MP4 幾乎都是 H.264 加 AAC（`counting.mp4` 是 MPEG-4 ASP，不支援）；WebM 是 VP8 或 VP9 加 Opus 或 Vorbis；沒有 AV1。
- `media-source/` 的 WebM 多半是 VP8 加 Vorbis，也都有 MP4 的版本。

所以 MP4 加 WebM（VP9、Opus）跑得了大部分，不支援 VP8 時少掉的有 MP4 可以代替。

## 解碼的速度

測試片由 WPT 的 `movie_300.mp4`（320 × 240）放大、加雜訊編成，1080p、30 fps、8 秒、240 張；真的影片細節不同，數字只用來比較解碼器。解一張、丟一張，沒有轉色彩、沒有複製到 GPU。

| 格式（位元率） | 解碼器 | 單執行緒 | 最慢的一張 | 4 執行緒 |
| --- | --- | --- | --- | --- |
| H.264（約 8 Mbps） | FFmpeg 的 `h264` | 約 320 fps | 沒量 | 沒量 |
| H.264 | `rust_h264` 0.6.1 | 93 fps | 49 ms | 128 fps |
| VP9（約 6 Mbps） | FFmpeg 的 `vp9` | 約 268 fps | 沒量 | 沒量 |
| VP9 | libvpx | 約 291 fps | 沒量 | 沒量 |
| VP9 | `rusty_vp9` 0.4.0 | 約 160 fps | 30 ms | 沒量 |
| AV1 | dav1d | 約 635 fps | 沒量 | 沒量 |
| AV1 | `heifer-av1-dec` 1.7.0 | 34.5 fps | 72 ms | 34.4 fps |

- `rust_h264`、`rusty_vp9` 的輸出（240 張的 YUV）和 FFmpeg 的 MD5 相同。
- 一開始只量了 AV1，因此以為「軟體解碼撐不住」；量了 H.264 和 VP9 才知道 1080p 沒有問題，順序才改成軟體先。
- 一般的筆電比這台慢幾倍，4K 是 1080p 的四倍像素：4K 要靠硬體解碼。

FFmpeg 和純 Rust 的比較，除了速度：

| | FFmpeg | `rust_h264`、`rusty_vp9`、`opus-decoder` |
| --- | --- | --- |
| 成熟度 | Chromium（H.264、AAC）、Firefox（VP9 等）都在用，被 fuzz 很久 | 都在 0.x；自己說通過大部分的標準向量，沒有大的使用者 |
| 記憶體安全 | C 和手寫的組合語言 | Rust，SIMD 的部分是 `unsafe`（約 63 行和 216 行提到） |
| AAC | 不只 LC（HE-AAC 要用檔案試過） | Symphonia 只有 LC |
| 授權 | LGPL 2.1（不開 GPL 的部分） | MIT 或 Apache-2.0 |
| 建置 | `configure` 加 `make`；x86 的組合語言要 `nasm`（沒有時要明說 `--disable-x86asm`，慢很多） | Cargo |

FFmpeg 的 Opus 解碼器依賴 `libswresample`（`configure` 的 `opus_decoder_deps`），H.264、VP9、AAC 只要 `libavcodec` 和 `libavutil`。

## 拆容器

容器（MP4、WebM）是檔案的結構：一份目錄，加上一包一包壓縮過的影像和聲音。拆容器只讀目錄、照位置切資料、標上時間，不解壓縮。

**成本可以忽略**：用 Symphonia 拆 5 分鐘的 `movie_300`，MP4（13,663 包）約 0.10 秒、WebM（22,202 包）約 0.08 秒，還包含 process 啟動、每一包算 MD5 和印出來。選 demuxer 看的是對不對、安全、支不支援 MSE。

**Symphonia 0.6.1 拆影片**：WPT 的 21 個檔案（12 個 MP4、9 個 WebM）和 `ffprobe -show_packets` 逐包比：

| | 資料 | 時間 |
| --- | --- | --- |
| WebM | 全部相同 | 影像全部相同；有的檔案聲音差 1 ms |
| MP4 | 全部相同 | 有 B-frame 的檔案影像的 PTS 是錯的（等於 DTS）；有的檔案整條軌差一個固定的值（像是 edit list 沒有套用，沒有細查） |

- 原因：`symphonia-format-isomp4` 跳過 `ctts`（解碼順序和顯示順序的差）和 `stss`（哪幾張是完整的畫面），`trun` 裡的 composition offset 也不用。原始碼的註解寫明這是影像才要的。
- `Packet` 不帶「是不是完整的畫面」。WebM 的 seek 照 cue 走，MP4 影像的 seek 做不了。
- 它是自己去讀（`Read`、`Seek`），MSE 是 JS 推進來，方向相反。
- Chromium 也有用它的 demuxer（`media/filters/symphonia_demuxer.h`），還在實驗、正式版不編進去，註解寫明影像軌還不支援、碰到就退回 FFmpeg。

**`re_mp4` 0.6.0**：讀過原始碼，有處理 `ctts`、`stss`、`moof`，每個 sample 帶 `is_sync` 和 `composition_timestamp`；有一處 `unsafe`；沒有跑過。

**為什麼傾向不用 FFmpeg 的 `libavformat`**（Chromium 一般播放用它）：解析檔案的結構最容易出記憶體錯誤，用 Rust 就避開了，C 的部分只收到拆好的壓縮資料；而且 MSE 本來就要另一份（Chromium 的 MSE 也是自己的解析器）。要最快支援最多檔案時才值得換。

## 三家的做法

### Chromium

讀的檔案：`media/README.md`、`media/mojo/README.md`、`media/renderers/default_decoder_factory.cc`、`media/filters/decoder_selector.cc`、`media/filters/offloading_video_decoder.h`、`media/ffmpeg/ffmpeg_common.cc`、`media/audio/README.md`、`services/audio/README.md`，和安全的規則「The Rule Of 2」（連結在「參考資料」）。

- **分工**：播放流程（拆容器、解碼、對時）大多在 renderer 的 sandbox 裡，因為安全；sandbox 裡碰不到的（硬體、CDM）才在別的 process。
- **軟體和硬體解碼是同一個介面**（`VideoDecoder`），照清單依序試，第一個能用的就用：硬體（`MojoVideoDecoder`，GPU process）→ libvpx → dav1d → FFmpeg。影片高度不到 360 時軟體優先。
- 軟體解碼在自己的工作佇列（`OffloadingVideoDecoder`），不卡播放流程；高解析度的 VP9 偶爾一張超過 100 ms。
- **依賴**：FFmpeg 只編 `h264` 和 `aac` 兩個解碼器，另外用來拆容器；VP8、VP9 是 libvpx，AV1 是 dav1d，Opus 是 libopus；MP3、FLAC、Vorbis、PCM 是 Symphonia，已經不經過 FFmpeg。
- **聲音輸出**：Windows、macOS、Linux 桌面版在自己的 audio process（Linux 的沒有 sandbox），其他平台在 browser process。資料走共用記憶體，renderer 這一側是 `AudioOutputDevice`；輸出的 thread 等 renderer 一小段時間，來不及就算斷音。Linux 先 PulseAudio 再 ALSA。
- **「三選二」**：不可信的輸入、不安全的語言、高的權限，一段程式最多佔兩個。

### Firefox

讀的檔案：`dom/media/platforms/PDMFactory.cpp`、`dom/media/ipc/RemoteMediaManagerChild.h`、`modules/libpref/init/StaticPrefList.yaml`、`dom/media/CubebUtils.cpp`、`media/ffvpx/README_MOZILLA`。

- **解碼不在 content process**：影像的軟體解碼在 RDD process，聲音在 utility process；硬體解碼在 Windows 上是 GPU process，在 macOS 和 Linux 上是 RDD process（和軟體的在一起）。
- 內建一份裁剪過的 FFmpeg（`ffvpx`）；Linux 上另外會用系統的 FFmpeg。
- **聲音輸出**：parent process 裡的一個 server（`audioipc2`），content 經過共用記憶體給它。

### 對照

| | Chromium 桌面版 | Firefox 桌面版 | machopo |
| --- | --- | --- | --- |
| 軟體解碼 | renderer | 專用的 process | renderer |
| 硬體解碼 | GPU process | Windows：GPU process；macOS、Linux：專用的 process | H 開始時定 |
| 聲音輸出 | 獨立的 audio process | parent process | Browser |
| H.264 | FFmpeg | 系統的解碼器（Linux 是系統的 FFmpeg） | FFmpeg |
| VP9 | libvpx | FFmpeg | FFmpeg |
| AAC | FFmpeg | 沒查 | FFmpeg |
| Opus | libopus | 沒查 | FFmpeg |
| MP3、FLAC、Vorbis | Symphonia | 沒查 | Symphonia |
| 拆容器 | FFmpeg；MSE 自己寫 | 沒查 | 各份 RFC 自己定 |

WebKit 沒有查；它的 OS layer 的做法在 [RFC 0245](../0245-gpu-process-roadmap/README.md) 的 `../0245-gpu-process-roadmap/details.md`。

## 軟體解碼放在哪裡

| | renderer（選的） | GPU process | 專用的 process |
| --- | --- | --- | --- |
| 被攻破時拿得到什麼 | 那個網站的資料（renderer 照網站分） | Windows 上每個 renderer 的全部；其他平台是每個網站的像素 | 只有正在解的影片 |
| 當掉時 | 用那個 renderer 的分頁 | 全部分頁重畫；最近第 3 次就退回 Browser | 只有影片停一下 |
| sandbox | 最嚴 | 要放行 GPU 的驅動 | 可以比 renderer 嚴 |
| 解好的畫面 | 經共用記憶體到 GPU process | 已經在那裡 | 經共用記憶體到 GPU process |
| 要先做的 | 沒有 | 收回 Windows 的 process handle；退回 thread 模式時的另一條路 | 三個平台的啟動、sandbox、當掉重開 |

「軟體在 renderer、硬體在別的 process」看起來是兩條路，但差別都在解碼器的介面後面：播放流程一律「送一包、拿回一張畫面的號碼」。真正多出來的是硬體解到一半失敗時換成軟體，這件事只要有軟體的退路就要做，和軟體在哪裡無關。

## 聲音輸出的 crate

`cpal` 0.18.2（Apache-2.0），只讀過文件和依賴，沒有放過聲音：

- 依賴：Windows 用 `windows` 0.62.2、macOS 用 `objc2` 0.6 系列，machopo 已經有同樣的版本；Linux 多 `alsa`，要系統的 ALSA。
- Linux：桌面有 PipeWire 或 PulseAudio 時，它們佔著 ALSA 的 `default` 裝置，第二個來開的會失敗（`DeviceBusy`），文件建議打開 `pipewire` 或 `pulseaudio` 的 feature。它的文件說 `pulseaudio` 要系統的開發套件，但用的 crate（`pulseaudio` 0.3）是 Rust 寫的協定，要試過才知道。
- 預設裝置換掉時各平台不一樣（重新接過去，或回報錯誤），版本之間也改過。

## 多層的 OS layer 在三個平台上

OS layer 省的是電（影片不經過一次合成），HDR 和 DRM 的影片也要它；播影片本身不需要，聲音和它無關。

| 平台 | 現在（RFC 0250） | 多一層要做什麼 | 難度 |
| --- | --- | --- | --- |
| macOS | layer 在 GPU process 自己的 `CAContext` 裡 | 在同一棵樹裡多掛一個 layer，內容是 IOSurface | 低 |
| Windows | DirectComposition 的樹在 Browser，GPU process 畫進 Browser 給的 composition surface | 每一層一對 handle；位置由 Browser 改、內容由 GPU process present，會動的層差一個 frame | 中 |
| Wayland | GPU process 畫進 dmabuf，Browser 掛到 subsurface | 每一層一個 subsurface；影片的 dmabuf 有多個 plane，Browser 要檢查得更多，說不通時 compositor 斷掉整條連線 | 高 |

Chromium 什麼時候不升（`components/viz/service/display/dc_layer_overlay.cc` 和 `ca_layer_overlay.cc`）：最近移動過的影片、不是單純的平移和縮放、有混合模式、透明、上面有 `backdrop-filter`、有截圖或錄影的要求、已經有太多 overlay。macOS 上 layer 的數量也有上限。蓋在影片上面的東西很少時才用 underlay（影片在最下面、主要的畫面挖洞），效率比較差，先試 overlay。

## 影片的 shared image 和之後的 GPU raster

L1、L2 的設計替 GPU raster（GPU process 直接畫 tile）留四件事，兩者不衝突：

1. 「背後是什麼」可以再加：GPU process 自己的 texture 是另一種。
2. 大小的上限照種類分：影片一張幾 MB，tile 現在 256 KiB。
3. 記憶體的額度分開算：一部影片同時拿著好幾張，不能把 tile 擠掉。
4. 同步用的 fence 跟著 shared image，不跟著影片。

之後才會碰到的：解碼、raster、合成搶同一個 GPU 時怎麼排（Chromium 的 `gpu::Scheduler`）；GPU 上的 canvas 怎麼 `drawImage(video)`。

## 沒查到、要在子 RFC 裡確認的

- Windows 的系統解碼：Media Foundation 的 H.264 有軟體的退路；VP9 要不要另外裝擴充。
- Linux 各家驅動對 Vulkan Video 的 VP9 解碼支援到哪裡（擴充 2025-06 發布）；VA-API 的情況。
- 一般筆電上 1080p 軟體解碼佔多少 CPU。
- FFmpeg 裁剪之後的大小，靜態連結後 machopo 的執行檔大多少。

## 參考資料

- Chromium：[media/mojo/README.md](https://chromium.googlesource.com/chromium/src/+/refs/heads/main/media/mojo/README.md)、[default_decoder_factory.cc](https://chromium.googlesource.com/chromium/src/+/refs/heads/main/media/renderers/default_decoder_factory.cc)、[ffmpeg_common.cc](https://chromium.googlesource.com/chromium/src/+/refs/heads/main/media/ffmpeg/ffmpeg_common.cc)、[symphonia_demuxer.h](https://chromium.googlesource.com/chromium/src/+/refs/heads/main/media/filters/symphonia_demuxer.h)、[media/audio/README.md](https://chromium.googlesource.com/chromium/src/+/refs/heads/main/media/audio/README.md)、[services/audio/README.md](https://chromium.googlesource.com/chromium/src/+/refs/heads/main/services/audio/README.md)、[The Rule Of 2](https://chromium.googlesource.com/chromium/src/+/refs/heads/main/docs/security/rule-of-2.md)
- Firefox：[PDMFactory.cpp](https://github.com/mozilla-firefox/firefox/blob/main/dom/media/platforms/PDMFactory.cpp)、[CubebUtils.cpp](https://github.com/mozilla-firefox/firefox/blob/main/dom/media/CubebUtils.cpp)、[ffvpx](https://searchfox.org/firefox-main/source/media/ffvpx/README_MOZILLA)
- FFmpeg：[授權](https://ffmpeg.org/doxygen/8.0/md_LICENSE.html)、[configure](https://github.com/FFmpeg/FFmpeg/blob/master/configure)
- crate：[symphonia](https://crates.io/crates/symphonia)、[cpal](https://crates.io/crates/cpal)、[re_mp4](https://crates.io/crates/re_mp4)、[rust_h264](https://crates.io/crates/rust_h264)、[rusty_vp9](https://crates.io/crates/rusty_vp9)

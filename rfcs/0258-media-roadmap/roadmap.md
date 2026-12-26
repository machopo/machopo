# RFC 0258 的路線圖：要開哪些 RFC、誰先誰後

這份放「影音要切成哪些 RFC、順序、相依和規模」。為什麼這樣切、路線圖層級的選項在 `README.md`；量測、三家的做法和沒選的做法在 `details.md`，這裡不重複。

**狀態**：里程碑的內容和順序 2026-12-22 確認（`README.md` 的已決定的事項第 7、8 條）。切成哪幾份和規模是 2026-12-22 的看法，每一份開始時重估；H 和 L2 2026-12-24 重新切過：一個平台一份（Windows 的 H.264 和 VP9 分開），每一份帶自己的 L2。

## 要開的 RFC

代號只在這份裡用，編號建立時再取。規模以 renderer 拆 process 那份（RFC 0004）為 1：S 是 0.25 以下，M 約 0.5，L 約 1。都是粗估，合計約 5：M1 約 1.5（A、F），M2 約 0.75（L1、V），M3 約 0.75（S），M4 約 1.5（K、H、L2），M5 約 0.5（L3）。

| 代號 | RFC | 範圍 | 規模 | 依賴 | 主要動到 | 里程碑 |
| --- | --- | --- | --- | --- | --- | --- |
| A：[RFC 0260](../0260-audio-element/README.md) | `<audio>` 和播放流程 | `HTMLMediaElement`、`HTMLAudioElement` 的狀態、方法、屬性、事件；抓資料（`Range`、`blob:`、`data:`、快取多少）；拆聲音檔；Symphonia 的格式；聲音輸出（Browser 的 thread、聲音自己的通道、`cpal`、假的裝置）；時鐘；拖曳、音量、速度；`controls` 的控制列；autoplay 的規則；CSP 的 `media-src`、Mixed Content、ORB 對媒體的請求。先 MP3、WAV，最後一段接上 F 的 AAC、Opus | L | —；最後一段要 F | `dom`、`dom_api`、`dom_js`、`renderer`、`protocol`、`browser`、`net`、新的媒體的 crate | M1 |
| F：[RFC 0259](../0259-ffmpeg-decoders/README.md) | FFmpeg 的 fork 和它的 crate | fork、裁剪的設定、三個平台的 CI 和 release、安全更新怎麼跟；包 FFI 的 crate（`unsafe`、`soundness.md`、`sanity.py` 的清單）；H.264、VP9、AAC、Opus；和 `ffmpeg` 的輸出逐位元組比；壞資料的 fuzz；授權的檔案 | M | — | 新的 crate、`third_party.toml`、`scripts/`、CI | M1 |
| L1：[RFC 0261](../0261-video-frames/README.md) | 影片的畫面進得了 Viz | shared image 收 YUV（4:2:0，8 bit）和一張影片大小的資料，上限和額度跟 tile 分開；YUV 的 quad、色彩（BT.601、BT.709、full 和 limited range）；頁面只留影片的位置，新的畫面由播放流程直接交給 Viz，不經過 main thread 和 compositor thread；截圖和 `CopyOutput` 照樣對 | S | — | `protocol`、`viz`、`compositor` | M2 |
| V：[RFC 0264](../0264-video-element/README.md) | `<video>` | `HTMLVideoElement`（`videoWidth`、`poster`、`object-fit`、`requestVideoFrameCallback`）；拆 MP4 再拆 WebM；解碼器的介面和軟體的實作；影音對時、丟畫面；全螢幕的控制列；`drawImage(video)`、`createImageBitmap(video)` | M | A、F、L1 | `dom`、`dom_api`、`dom_js`、`renderer`、`compositor`、`canvas`、媒體的 crate | M2 |
| S：[RFC 0266](../0266-media-source/README.md) | MSE | `MediaSource`、`SourceBuffer`、`SourceBufferList`、`MediaSource` 的 object URL；一段一段收的 MP4 和 WebM；照 coded frame 的規則插入、蓋掉、丟掉；`buffered`、記憶體的額度和 `QuotaExceededError`；換畫質（`changeType`、中途換設定） | M–L | V | `dom`、`dom_api`、`dom_js`、`renderer`、媒體的 crate | M3 |
| K：[RFC 0262](../0262-gpu-process-without-renderer-handles/README.md) | GPU process 不拿 renderer 的 process handle | 共用記憶體改由 Browser 建，直接給 renderer 和 GPU process 各一份。被攻破的 GPU process 不能再直接接管 renderer，和 macOS、Linux 一樣；它仍然看得到、改得了畫面 | S | — | `ipc`（核心、`soundness.md`、fuzzer）、`browser`、`viz` | M4 |
| H：第一份是 [RFC 0265](../0265-hardware-decoding-windows/README.md) | 硬體解碼 | 一個平台一份，L2 跟著做。第一份是三個平台共用的部分（送壓縮資料的訊息、Viz 收得下已經在 GPU 上的畫面、失敗時換軟體）和 Windows 的 H.264；2026-12-25 做完了。macOS 的 H.264 和 VP9 是 [RFC 0267](../0267-hardware-decoding-macos/README.md)，同一天做完；Windows 的 VP9 是 [RFC 0268](../0268-vp9-hardware-decoding-windows/README.md)，2026-12-26 做完；之後是 Linux 的 VA-API 或 Vulkan Video | 第一份比開始前粗估的大一倍（約 13,000 行，一半以上是測試）；其他的開始時再估 | V（第一份的前兩段不用等）；K。Windows 的 VP9 原本排在 S 之後，因為用它的主要是 YouTube；技術上不用等，2026-12-25 改成同時做 | `viz`、`viz_platform`、`shell`（sandbox）、`protocol`、媒體的 crate | M4 |
| L2 | OS buffer 的 shared image | 併進 H 的每一份：shared image 多一種「背後是解碼器的畫面」，Viz 的 device 直接取樣它，不複製；NV12；同步。Windows 的做完了：解碼器和 Viz 用同一個 D3D12 的 device，所以不用 OS 的共用 handle。macOS 的也做完了，是 IOSurface。Linux 是 dmabuf。種類之後可以再加（GPU raster 的 tile、WebGPU 的輸出） | 算在 H 裡 | L1 | `viz`、`viz_platform`、`protocol` | M4 |
| L3 | 多層的 OS layer | presenter 從一層擴成多層；Viz 決定哪些 quad 升成 OS 的 layer、不行時照常合成；截圖和 `CopyOutput` 照樣對；捲動和動畫時不抖 | M | H、L2 | `viz`、`viz_platform`、`browser`（Windows 和 Wayland 的那一半） | M5 |

### 每一份開始時要定的（先記下來）

- **A**：在 [RFC 0260](../0260-audio-element/README.md) 的「已決定的事項」。2026-12-24 做完，三個平台都過。留給 V 的：喇叭晚的怎麼補；影像的解碼器的介面；macOS 睡眠再醒來之後的十幾秒，聲音的時間會更正幾次（每次 5 ms），原因沒有查。
- **F**：2026-12-22 做完，在 [RFC 0259](../0259-ffmpeg-decoders/README.md) 的「已決定的事項」。解出來的畫面直接寫進要交給 Viz 的共用記憶體，不在那份裡，見 V。
- **L1**：在 [RFC 0261](../0261-video-frames/README.md) 的「已決定的事項」。2026-12-23 做完，三個平台都過。留給 V 的：沒寫明的色彩怎麼猜、BT.2020 怎麼辦、元素搬到別的文件時要不要接著播、解碼器直接解進共用記憶體；在 macOS 的視窗裡量 1080p 60 fps 會不會掉畫面（L1 用計時器當螢幕量時偶爾會，原因沒有找到，見它的 `progress.md` 的「量測」）。
- **V**：在 [RFC 0264](../0264-video-element/README.md) 的「已決定的事項」。2026-12-25 做完，三個平台都過。喇叭晚的不補。留給 H 的：解碼器的介面和 `PictureOnGpu`（硬體解的畫面給 script 時怎麼拿像素）；留給 S 的：中途換設定時建新的解碼器。
- **S**：在 [RFC 0266](../0266-media-source/README.md) 的「已決定的事項」。2026-12-26 做完，三個平台都過。播放器用到的 API 和三家的額度在它的 `details.md`。留給之後的：完整的字幕自己一份 RFC（現在只有軌的介面）。
- **K**：在 [RFC 0262](../0262-gpu-process-without-renderer-handles/README.md) 的「已決定的事項」。2026-12-23 做完，三個平台都過。之後真的有專用的解碼 process 時（H 選了 GPU process），它和 renderer、GPU process 之間用同一種通道，一開始就不拿 renderer 的 handle。
- **H**：
  - 在 GPU process，Windows 的 H.264 由 FFmpeg 解析、用 D3D12、和 Viz 共用 device（[RFC 0265](../0265-hardware-decoding-windows/README.md) 第 1 到 3 條），做完了。
  - Windows 的 VP9：在 [RFC 0268](../0268-vp9-hardware-decoding-windows/README.md) 的「已決定的事項」，做完了。建解碼器的訊息說得出是哪一種格式，Linux 直接用。
  - Linux 的開始之前，先驗證 RFC 0265 在那個平台上沒有弄壞東西（macOS 的 2026-12-25 跑過，都過，見 [RFC 0267](../0267-hardware-decoding-macos/README.md) 的 `details.md`）：`cargo test --workspace` 和 `python3 scripts/test.py media_ffmpeg fuzz`（它換了 FFmpeg 的 release，也改了 Viz 畫影片的程式和 renderer 的通道什麼時候開始讀）。CI 跑過前一項（結果在 RFC 0265 的 `progress.md`），後一項每天的 CI 會跑，看結果就好。
  - macOS：直接呼叫 VideoToolbox，不經過 FFmpeg（RFC 0267 第 1 條），H.264 和 VP9 都做完了。
  - Linux：用哪個 API（VA-API 或 Vulkan Video，驅動支援 VP9 的情況要查；2026-12-24 問過一台 Fedora 45、Radeon 890M 的筆電，VA-API 有 VP9 和 AV1，沒有 H.264），FFmpeg 的硬體解碼能省多少平台的程式；進 sandbox 之前要先載入什麼（Chromium 先初始化 VA-API），GPU process 的 sandbox 裡做不做得到。
- **L2**（Windows 的在 RFC 0265、macOS 的在 RFC 0267，做完了；下面是 Linux 和 WebGPU 的）：
  - OS buffer 由誰配置（GPU process；Chromium 的 `SharedImage` 也是 GPU process 那一側擁有 backing），解碼器要的配置方式。
  - 合成的 device 怎麼取樣一張 OS buffer：同一個 device 建的直接用；別的 device 建的要用 wgpu-hal 匯入（Firefox 三個平台各一套，Windows 還要求同一張 adapter）。wgpu 30.0.1 的 NV12 在 DX12 和 Vulkan 有、Metal 沒有；wgpu-hal 的 Vulkan 匯入 dmabuf 只支援單一 plane。
  - 影片送進來的同時 WebGPU 的輸出也要用得上：格式、用途的旗標、fence 的種類。
- **L3**：
  - 升成 OS layer 的條件（Firefox 的 WebRender：最多 4 個、只能是平移和縮放、不能有濾鏡和混合、overlay 上面不能有遮罩；Chromium 是每個平台一個 overlay processor 逐個策略試；`details.md` 的「多層的 OS layer 在三個平台上」）。先做影片在最上面的（overlay），控制列蓋在上面的（underlay）之後。
  - Windows：樹在 Browser（RFC 0250 第 89 到 92 條），每一層一個 composition surface 的 handle；會動的第二層差一個 frame，最近移動過的影片不升（Chromium 也不升）。
  - Wayland：每一層一個 subsurface，Browser 要檢查 NV12 這種多個 plane 的 dmabuf（說不通的會讓 compositor 斷掉整條連線）；和 RFC 0250 的「全螢幕時照每個 surface 的 dmabuf feedback 換 modifier」一起看。
  - 多層之後截圖、`captureWindow`、reftest 怎麼拿到合成後的像素（RFC 0156 當時不選多層的理由之一；Chromium 最近有截圖的要求時停用 overlay）。

## 里程碑

| 里程碑 | 做完之後 | 要的 RFC | 達成 |
| --- | --- | --- | --- |
| M1 | `<audio>` 播得出 MP3、WAV、FLAC、Vorbis、AAC、Opus，拖得了、有控制列；三個平台 | A、F | 2026-12-24 |
| M2 | `<video>` 播得出 MP4（H.264）和 WebM（VP9），影音對得上；三個平台的行為一樣 | L1、V | 2026-12-25 |
| M3 | MSE：常見的播放器動得了，串流網站的基本條件有了 | S | 2026-12-26 |
| M4 | 硬體解碼是預設，不行時退回軟體；4K 播得順；解碼的畫面不複製就能合成 | K、H、L2 | macOS：2026-12-25；Windows：2026-12-26（H.264 是 2026-12-25）；Linux 還沒有 |
| M5 | 影片直接交給作業系統當 layer，不行時照常合成 | L3 | |

## 相依和可以同時做的

```
A ──┐
F ──┼─► V ─┬─► S
L1 ─┘      └─► H（連同 L2）──► L3
               ▲
K ─────────────┘
```

- A、F、L1 動的地方不同（播放流程和聲音、建置和 FFI、Viz 和 compositor），可以同時做，也可以交給不同的機器。A 的最後一段（AAC、Opus）等 F。
- K 只動 `ipc` 和 Windows 的那一側，隨時可以做；最晚在 H 之前（H 選 GPU process 時），或 WebGL、WebGPU 之前。
- S 和 H 都只等 V，互不依賴（`README.md` 第 7 條先做 S）。H 的第一份（RFC 0265）前兩段和 V 同時做，第三段接在 V 後面。兩份碰在一起的是解碼器的介面，硬體的解碼器要顧到什麼在 RFC 0265 的「接上播放流程」。2026-12-25 起 S、macOS 的硬體解碼、Windows 的 VP9 在三台機器上同時做；後兩份的 VP9 都要建解碼器的訊息說得出格式，由 RFC 0268 的第 1 段做，先進 `main`。macOS 的當天做完，Windows 的 VP9 隔天做完。
- H 和 L2 一起做：解碼器怎麼配置 buffer 決定 shared image 的樣子。

## 每個里程碑之後還沒有的

寫給之後更新 `docs/limitations.md` 的人：

- **M1 之後**：`<video>` 還是沒有行為。聲音輸出在 Browser 的 process，音效程式當掉會帶走它。沒有 Web Audio、字幕、`setSinkId`。
- **M2 之後**：只有軟體解碼，4K 多半播不順、比較耗電；沒有 MSE，串流網站播不了；沒有 VP8、AV1、HEVC、DRM、HDR；影片和其他內容在同一層。
- **M3 之後**：沒有 DRM，付費的串流網站照樣播不了。
- **M4 之後**：thread 模式（`--in-process-gpu`、GPU process 退回之後）只有軟體解碼；影片還是由 Viz 合成。
- **M5 之後**：在捲動或動畫中的、有濾鏡或遮罩的、正在截圖的影片照樣由 Viz 合成；`--in-process-gpu` 有沒有多層，L3 定。

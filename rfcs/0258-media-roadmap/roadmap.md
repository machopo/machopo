# RFC 0258 的路線圖：要開哪些 RFC、誰先誰後

這份放「影音要切成哪些 RFC、順序、相依和規模」。為什麼這樣切、路線圖層級的選項在 `README.md`；量測、三家的做法和沒選的做法在 `details.md`，這裡不重複。

**狀態**：里程碑的內容和順序 2026-12-22 確認（`README.md` 的已決定的事項第 7、8 條）。切成哪幾份和規模是 2026-12-22 的看法，每一份開始時重估。

## 要開的 RFC

代號只在這份裡用，編號建立時再取。規模以 renderer 拆 process 那份（RFC 0004）為 1：S 是 0.25 以下，M 約 0.5，L 約 1。都是粗估，合計約 5：M1 約 1.5（A、F），M2 約 0.75（L1、V），M3 約 0.75（S），M4 約 1.5（K、H、L2），M5 約 0.5（L3）。

| 代號 | RFC | 範圍 | 規模 | 依賴 | 主要動到 | 里程碑 |
| --- | --- | --- | --- | --- | --- | --- |
| A | `<audio>` 和播放流程 | `HTMLMediaElement`、`HTMLAudioElement` 的狀態、方法、屬性、事件；抓資料（`Range`、`blob:`、`data:`、快取多少）；拆聲音檔；Symphonia 的格式；聲音輸出（Browser 的 thread、共用記憶體、`cpal`、假的裝置）；時鐘；拖曳、音量、速度；`controls` 的控制列；autoplay 的規則；CSP 的 `media-src`、Mixed Content、ORB 對媒體的請求。先 MP3、WAV，最後一段接上 F 的 AAC、Opus | L | —；最後一段要 F | `dom`、`dom_api`、`dom_js`、`renderer`、`protocol`、`browser`、`net`、新的媒體的 crate | M1 |
| F | FFmpeg 的 fork 和它的 crate | fork、裁剪的設定、三個平台的 CI 和 release、安全更新怎麼跟；包 FFI 的 crate（`unsafe`、`soundness.md`、`sanity.py` 的清單）；H.264、VP9、AAC、Opus；和 `ffmpeg` 的輸出逐位元組比；壞資料的 fuzz；授權的檔案 | M | — | 新的 crate、`third_party.toml`、`scripts/`、CI | M1 |
| L1 | 影片的畫面進得了 Viz | shared image 收 YUV（4:2:0，8 bit）和一張影片大小的資料，上限和額度跟 tile 分開；YUV 的 quad、色彩（BT.601、BT.709、full 和 limited range）；compositor 的影片 layer，新的畫面不經過 main thread；截圖和 `CopyOutput` 照樣對 | S | — | `protocol`、`viz`、`compositor` | M2 |
| V | `<video>` | `HTMLVideoElement`（`videoWidth`、`poster`、`object-fit`、`requestVideoFrameCallback`）；拆 MP4 再拆 WebM；解碼器的介面和軟體的實作；影音對時、丟畫面；全螢幕的控制列；`drawImage(video)`、`createImageBitmap(video)` | M | A、F、L1 | `dom`、`dom_api`、`dom_js`、`renderer`、`compositor`、`canvas`、媒體的 crate | M2 |
| S | MSE | `MediaSource`、`SourceBuffer`、`SourceBufferList`、`MediaSource` 的 object URL；一段一段收的 MP4 和 WebM；照 coded frame 的規則插入、蓋掉、丟掉；`buffered`、記憶體的額度和 `QuotaExceededError`；換畫質（`changeType`、中途換設定） | M–L | V | `dom`、`dom_api`、`dom_js`、`renderer`、媒體的 crate | M3 |
| K | GPU process 不拿 renderer 的 process handle | Windows 上由 Browser 代為複製（Chromium 的 broker）。被攻破的 GPU process 不能再直接接管 renderer，和 macOS、Linux 一樣；它仍然看得到、改得了畫面 | S | — | `ipc`（核心、`soundness.md`、fuzzer）、`browser`、`viz` | M4 |
| H | 硬體解碼 | 三個平台的硬體解碼：Windows 的 Direct3D、macOS 的 VideoToolbox、Linux 的 VA-API 或 Vulkan Video；在哪個 process 和它的 sandbox；依序試、失敗時換軟體；解得動什麼回報給 `canPlayType` | L 以上；開始時再看要不要一個平台一份 | V；在 GPU process 解碼時要先有 K | `viz`、`viz_platform`、`shell`（sandbox）、`protocol`、媒體的 crate | M4 |
| L2 | OS buffer 的 shared image | shared image 多一種「背後是 OS 的 buffer」（dmabuf、IOSurface、DXGI 的共用 handle），合成的 device 能取樣它，解碼的畫面不複製；NV12；同步用的 fence；種類之後可以再加（GPU raster 的 tile、WebGPU 的輸出） | S；和 H 一起設計，可以併成一份 | L1 | `viz`、`viz_platform`、`protocol` | M4 |
| L3 | 多層的 OS layer | presenter 從一層擴成多層；Viz 決定哪些 quad 升成 OS 的 layer、不行時照常合成；截圖和 `CopyOutput` 照樣對；捲動和動畫時不抖 | M | H、L2 | `viz`、`viz_platform`、`browser`（Windows 和 Wayland 的那一半） | M5 |

### 每一份開始時要定的（先記下來）

- **A**：
  - **第一步先做 `cpal` 的原型**：三個平台放得出聲音、拿得到播到哪裡的時間、換預設裝置和拔掉時怎麼樣；Linux 桌面有 PipeWire 或 PulseAudio 時 ALSA 的預設裝置會被佔住（它的文件寫的），PulseAudio 的後端要不要裝開發套件（文件和依賴的 crate 說的不一樣）。
  - 播放流程放哪個 crate（新的 `media`，對應 Chromium 的 `//media`），哪些在 `renderer`；解碼的 thread 是每個元素一條，或共用一組。
  - 共用記憶體的 ring：多長（只有播放時延遲不重要，長一點比較不會斷）；兩邊怎麼知道對方的位置；renderer 不在了時怎麼停。
  - 混音在哪裡：Browser 混每個 renderer 的，renderer 裡的每個元素各一條 ring，或先在 renderer 混好。
  - 取樣率的轉換：檔案常是 44.1 kHz、裝置常是 48 kHz。`libswresample` 會隨 F 進來（只在 renderer），或自己寫一個（Chromium 自己寫）。速度不是 1 時要不要保持音高。
  - 拆聲音檔用 Symphonia（`README.md` 的「待決定」）。它自己去讀檔案，資料還沒下載到時要停下來等，和非同步的請求怎麼接。
  - autoplay：沒有使用者的操作時擋不擋有聲音的（Chromium 桌面版看 Media Engagement；user activation 已經有）。
  - 控制列怎麼做：user agent 的 shadow tree（Chromium 的做法）。
  - 測試的時鐘：假的裝置照真的時間走，WPT 會慢；能不能快轉。
- **F**：
  - 哪一版、跟哪個分支；出安全更新時多快要跟上，誰會知道。
  - Windows 用 MSVC 的工具鏈編，C runtime 要和 `v8` 的一致。
  - 綁定用現成的 crate（`rusty_ffmpeg`、`ffmpeg-sys-next`）或自己產生一份只有用到的。
  - 記憶體：解出來的畫面能不能直接寫進要交給 Viz 的共用記憶體（自訂 `get_buffer2`），省一次複製；解碼器還在用它當參考畫面時不能給人改。
  - 長寬和 profile 的上限，配不到記憶體時怎麼樣。
  - HE-AAC 是不是真的解得開（用檔案試過才算）。
- **L1**：
  - `MAX_SHARED_IMAGE_BYTES` 現在是一塊 tile（256 KiB），1080p 的 4:2:0 是約 3 MB：照種類分開的上限；每個 client 的影片額度。
  - 一張 shared image 三個 plane，或三張 shared image；region 怎麼輪流用（每秒 30 到 60 張）。
  - 影片 layer 換畫面不經過 main thread：compositor 向播放流程要「這一個 frame 該顯示哪一張」（Chromium 的 `VideoFrameProvider`），或播放流程推過來。
  - 奇數的長寬、chroma 的位置和放大的濾鏡怎麼處理；reftest 怎麼比（換算和縮放各平台的 GPU 會差一點）。
- **V**：
  - 拆 MP4 用 `re_mp4` 或自己寫；S 終究要自己寫一份時，直接寫好給兩邊用。
  - 解碼器的介面：一次給一包或一批、同時幾張在路上、清空、中途換設定；要讓 H 不用改它。
  - 對時的規則：晚了丟哪些、早了等多久；分頁在背景時不解碼影像。
  - 旋轉（MP4 的 matrix）、非正方形的 pixel、中途換大小。
- **S**：
  - 先列出 hls.js、dash.js、Shaka Player 和 YouTube 用到的 API；YouTube 能不能播在這一份實測。
  - 每個 `SourceBuffer` 的額度（Chromium 桌面版影像約 150 MB【照記憶，沒讀原始碼】），丟哪些。
  - `MediaSource` 在 worker 裡做不做。
  - VP8 加 Vorbis 的 WebM：WPT 的 `media-source` 的 WebM 多半是這個，也都有 MP4 的版本。
- **K**：
  - Browser 代為複製時檢查什麼：只收 GPU process 自己的共用記憶體，只放進它本來就有通道的 renderer。
  - renderer 還信任 GPU process 的地方（`crates/ipc/soundness.md` 的 I5）要收回哪些：Windows 上 renderer 把對方寫的數值直接當成 handle，改由 Browser 代為複製之後，這個數值要從 Browser 來或另外檢查。
  - 照 RFC 0250 第 96 條寫的：由 Browser 代為複製要改 `ipc` 的核心、它的 soundness 和 fuzzer；多一趟 Browser 的成本。
  - H 選了專用的解碼 process 時，那個 process 一開始就不拿 renderer 的 handle；K 仍然要在 WebGL、WebGPU 之前做。
- **H**：
  - 在哪個 process：GPU process（Chromium；畫面和合成同一個 device），或專用的（Firefox 在 macOS 和 Linux；Windows 的也在 GPU process）。連帶決定軟體解碼要不要搬（`README.md` 第 5 條）。
  - 每個平台用哪個 API：Windows 是 D3D11 或 D3D12 Video，直接用、經過 Media Foundation，或經過 FFmpeg；Linux 是 VA-API 或 Vulkan Video（驅動支援 VP9 的情況要查）。純用 FFmpeg 的硬體解碼能省多少平台的程式。
  - sandbox：進去之前要先載入什麼（Chromium 進 sandbox 之前先初始化 Media Foundation 和 VA-API）。
  - GPU process 退回 thread 模式、`--in-process-gpu` 時不用硬體解碼：網頁的資料不在 Browser 裡交給驅動。
  - GPU process 重開時，正在播的影片從前一張完整的畫面重來。
  - 自動測試做不到：CI 沒有 GPU。
- **L2**：
  - OS buffer 由誰配置（GPU process；Chromium 的 `SharedImage` 也是 GPU process 那一側擁有 backing），解碼器要的配置方式（例如 Windows 的解碼器要 texture array）。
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
| M1 | `<audio>` 播得出 MP3、WAV、FLAC、Vorbis、AAC、Opus，拖得了、有控制列；三個平台 | A、F | |
| M2 | `<video>` 播得出 MP4（H.264）和 WebM（VP9），影音對得上；三個平台的行為一樣 | L1、V | |
| M3 | MSE：常見的播放器動得了，串流網站的基本條件有了 | S | |
| M4 | 硬體解碼是預設，不行時退回軟體；4K 播得順；解碼的畫面不複製就能合成 | K、H、L2 | |
| M5 | 影片直接交給作業系統當 layer，不行時照常合成 | L3 | |

## 相依和可以同時做的

```
A ──┐
F ──┼─► V ─┬─► S
L1 ─┤      └─► H ──┐
    │          ▲   ├─► L3
K ──┼──────────┘   │
    └─► L2 ────────┘
```

- A、F、L1 動的地方不同（播放流程和聲音、建置和 FFI、Viz 和 compositor），可以同時做，也可以交給不同的機器。A 的最後一段（AAC、Opus）等 F。
- K 只動 `ipc` 和 Windows 的那一側，隨時可以做；最晚在 H 之前（H 選 GPU process 時），或 WebGL、WebGPU 之前。
- S 和 H 都只等 V，互不依賴（`README.md` 第 7 條先做 S）。
- H 和 L2 要一起設計：解碼器怎麼配置 buffer 決定 shared image 的樣子。

## 每個里程碑之後還沒有的

寫給之後更新 `docs/limitations.md` 的人：

- **M1 之後**：`<video>` 還是沒有行為。聲音輸出在 Browser 的 process，音效程式當掉會帶走它。沒有 Web Audio、字幕、`setSinkId`。
- **M2 之後**：只有軟體解碼，4K 多半播不順、比較耗電；沒有 MSE，串流網站播不了；沒有 VP8、AV1、HEVC、DRM、HDR；影片和其他內容在同一層。
- **M3 之後**：沒有 DRM，付費的串流網站照樣播不了。
- **M4 之後**：thread 模式（`--in-process-gpu`、GPU process 退回之後）只有軟體解碼；影片還是由 Viz 合成。
- **M5 之後**：在捲動或動畫中的、有濾鏡或遮罩的、正在截圖的影片照樣由 Viz 合成；`--in-process-gpu` 有沒有多層，L3 定。

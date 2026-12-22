# RFC 0245 的細節：現況和三家的做法

這份放路線圖依據的事實：machopo 現在是什麼樣子、Chromium、Firefox、WebKit 各自怎麼做、對 renderer 的 compositor 的影響、machopo 自己會碰到的風險。選了什麼、為什麼在 `README.md`，要開哪些 RFC 在 `roadmap.md`；不在路線圖裡的功能（GPU raster、WebGPU、WebGL、video）開始時要先定的事在最後面的「路線圖之後的功能」。

**這些事實怎麼來的**（2026-12-19）：machopo 的現況是讀程式和文件；三家的是讀各自的原始碼和 tree 裡的文件（Chromium 和 Firefox 是當天的 main，WebKit 是 2026-12-12 的 main `7340174b`），大的檔案只讀了相關的函式。寫草稿的人沒有逐條再對一次原始碼；標【沒查證】的是連讀的人都沒有讀到原文的。每一份子 RFC 開始時，它要照做的那幾條要再讀一次。

## machopo 的現況

### Viz 和 GPU

- 沒有 GPU process。Viz 是 Browser 的 process 裡的兩條 thread（`crates/viz/src/thread.rs`）：`VizCompositorThread` 做 surface 的聚合、`DisplayScheduler`、hit test、VSync 和 `BeginFrame`；`CrGpuMain` 獨占 `WgpuRenderer`（device、queue）和 `PlatformPresenter`（視窗的 surface）。
- 兩條 thread 之間是 crate 內部的 `VizToGpu` 和 `GpuToViz`，佇列沒有上限，帶著 closure 和聚合好的 frame。它們都會搬進 GPU process，不用過 process。
- 整個 process 一個 wgpu instance、一個 device（`crates/viz/src/gpu_context.rs`），所有 client 的 shared image 共用。後端是 Windows 的 DX12、macOS 的 Metal、Linux 的 Vulkan 和 GL。
- 一個 process 一個視窗，或沒有（headless、沒有視窗的模式畫進自己的 texture）。

### frame 怎麼到畫面

- renderer 的 compositor 送 `CompositorFrameSinkMsg`（`crates/protocol/src/viz.rs`）：`SubmitCompositorFrame`、`SetNeedsBeginFrame`、`DidNotProduceFrame`、`CreateSharedImage`、`DestroySharedImage`。同一個 process 時直接搬進 Viz 的佇列，renderer 是自己的 process 時寫進控制通道、由 Browser 的 IO thread 解開、照 `ViewSinks` 和 `SinkAuth` 檢查之後交給 Viz。
- quad 的種類只有純色、texture、surface、render pass；資源的格式只有 RGBA8 premultiplied。沒有 video、YUV、外部 texture、overlay 的候選。
- Browser 給 Viz 的 `VizMsg` 裡，`BeginFrameObserver` 和 `CopyOutputRequest` 是 closure（`serde(skip)`），理由寫的是 Viz 留在 Browser 的 process。
- Browser 自己的 UI 是另一個 client（`crates/shell/src/browser_view.rs`），是嵌著分頁的 surface 的 root。
- 交給視窗：`viz_platform` 的 `PlatformPresenter`，Windows 是 DirectComposition 的 visual，macOS 是 `CAMetalLayer`，Wayland 是 subsurface，X11 和其他是一般的 surface。每個平台一層背景加一層內容；介面寫明是為了之後多層的 OS 合成樹留的（`crates/viz_platform/README.md`）。

### raster 和 shared image

- tile 在 renderer 裡畫：compositor thread，或 `--num-raster-threads` 時的 worker。用 vello_cpu，畫出來是 CPU 的 RGBA8。`raster`、`compositor`、`compositor_paint` 都不依賴 wgpu。
- 像素直接畫進 Browser 給的共用記憶體（啟動時 16 塊，每塊一個 256×256 的 tile），Viz 從那裡複製進 wgpu 的 buffer，一共一次複製。
- shared image 的號碼由 client 自己編（`Mailbox`），Viz 照 frame sink 加號碼查；每個 client、每個 process、合計各有上限。超過 process 的上限是壞訊息，合計滿了或 GPU 配不出來是 context lost。
- renderer 從來不拿 device。每個 renderer 的 tile 可以用多少、Viz 對每個 client 的 shared image 的上限，由 Browser 決定（`crates/browser/src/gpu_memory.rs`）：它知道螢幕和機器，sandbox 裡的 renderer 不知道。

### display list、字型、圖片

- `PaintOp`（`crates/compositor_paint/src/lib.rs`）不能序列化：`DrawGlyphs` 直接帶 `gfx::FontData`，`DrawImage` 帶 `gfx::ImageData`，`WritePixels` 帶像素，`DrawRecord` 帶另一份 display list。`FontData` 和 `ImageData` 的註解寫明不能序列化，號碼是 process 裡的計數。
- canvas 2D 的錄製已經是一串 `PaintOp`，交給每個分頁一條的 `CanvasRaster` thread 重播（[RFC 0081](../0081-canvas-raster-thread/README.md)）。
- 圖片在 renderer 解碼（`raster` 的解碼器、`compositor` 的 `ImageDecodePool`）。系統字型由 Browser 的 `FontDataService` 開檔、交給 renderer；web font 在 renderer。沒有 glyph 的 atlas（做過、量過、不採用）。

### 沒有的

- `<video>`、`<audio>`、解碼、聲音輸出：都沒有。
- WebGL、WebGPU：`getContext` 認得名字、回 `null`。
- GPU 的 sandbox、`--type=gpu`、child 的種類：都沒有。啟動 child 的型別（`RendererProcess`、`RendererLauncher`、`ChildInit`）是 renderer 專用的，種類只有 `--type=renderer` 和 `worker_only`。
- 跨 process 共用 texture（IOSurface、dmabuf、DXGI 的共用 handle）：程式裡沒有。
- `ReturnResources`、sync token：沒有；先後靠同一條通道。

### 出事的時候

- device lost：`CrGpuMain` 在原地重建（等 0、500 毫秒、2 秒三次），成功之後告訴每個 client context lost，renderer 的 compositor 忘掉所有 shared image、重畫、重送。三次都失敗時程式以 1 結束。
- 驅動真的當掉（segfault）時 Browser 跟著結束。

### 過去的 RFC 已經寫下的方向

- 「GPU process：做 WebGL、WebGPU，或 raster 搬到 Viz 那一側之前」（`docs/architecture.md` 的對照表；[RFC 0123](../0123-browser-survives-renderer/README.md)）。
- renderer 要有直連 GPU process 的通道，`CopyOutputRequest` 的 callback 要改成回答的訊息，GPU process 建的 buffer 要交給別人；child 之間先經過 Browser 轉送、量到太慢才直連（[RFC 0004](../0004-multi-process/README.md) 的「之後的可能」）。
- GPU raster 畫在 Viz 的 device 上，入口是 `RasterInterface` 那樣的介面，拆 process 之後就是它的位置；vello_cpu 不是過渡，留著（[RFC 0007](../0007-gpu-raster/README.md)、[RFC 0095](../0095-vello-gpu/README.md)）。RFC 0095 延後原型的理由：vello 的 GPU renderer 自己在 CPU 上的成本沒量過，建場景那一段（25% 到 71%）它省不到，效益最高的圖片多的頁面要先有圖片的 GPU 快取。
- 沿用 `VizCompositorThread` 和 `CrGpuMain` 的邊界搬進獨立的 process；多層的 OS 合成樹和 overlay 是之後的事（[RFC 0156](../0156-platform-compositing/README.md)）。
- 非同步的 raster 要 active tree 在 pending tree raster 時照樣畫、tile 的記憶體兩棵樹一起分（`docs/limitations.md`）。

## 三家的做法

### 什麼在哪裡

| | Chromium | Firefox | WebKit（Apple） | WebKit（GTK／WPE） |
| --- | --- | --- | --- | --- |
| 合成 | GPU process 的 `VizCompositorThread` | GPU process 的 WebRender | UI process 的 CALayer 樹，系統的 render server | web process 的 `ThreadedCompositor` |
| renderer 留什麼 | 整個 cc | display list、scroll data、blob 的錄製；沒有 layer tree | layer tree（沒有真的 CALayer）和 tile 的決定 | 全部 |
| GPU raster | renderer 的 worker 序列化 paint op，GPU process 的 `RasterDecoder` 執行 | GPU process 的 WebRender；不支援的 primitive 由 content 錄成位元組、GPU process 重播成 256×256 的 blob | 每個繪圖操作一則串流訊息，GPU process 用 CoreGraphics 畫進 IOSurface | web process 自己用 Skia 畫 |
| CPU raster | 還在 renderer | 軟體的 WebRender | 退路是共用記憶體的 bitmap | web process |
| WebGL | GPU process 的 `GLES2Decoder` | GPU process 的 `HostWebGLContext` | GPU process | 預設在 web process |
| WebGPU | renderer 是 Dawn 的 wire client，GPU process 是 wire server | content 是 wgpu 的 client，GPU process 是 wgpu-core | GPU process 的 `RemoteGPU`（Metal） | 預設關 |
| 硬體解碼 | GPU process | Windows 在 GPU process，macOS 和 Linux 在另一個 process（RDD） | GPU process | web process（GStreamer） |

- Chromium 的 display compositor 雖然和 GPU 的服務在同一個 process，還是當成一個 client 排程（`components/viz/README.md`）；GPU 的工作由協作式的 scheduler 排，display 的 draw 可能排在 raster 後面。
- Firefox 在 Linux 預設沒有 GPU process（`layers.gpu-process.enabled` 只在 Windows、Android、macOS 是 true），WebGL、WebGPU 靠 `allow-in-parent` 跑在 parent。
- WebKit 在 Cocoa 上「DOM 在 GPU process 畫」已經寫死；GTK／WPE 刻意不支援（`supportsGPUProcessRendering` 回 `false`）。WebKit 的 Windows port 是 tree 裡唯一把 compositor 放進 GPU process 的。

### renderer 怎麼連到 GPU process

三家都是直連，由 Browser（UI process）牽線：

- **Chromium**：renderer 向 Browser 要（`EstablishGpuChannel`），Browser 建一條 pipe，一端給 GPU process、一端回給 renderer。frame sink 另外由 Browser 經過特權的介面替 renderer 建，`FrameSinkId` 由 Browser 決定。文件把 client 分成特權的（Browser）和不特權的：「unprivileged clients may be malicious… mutually distrusting of one another」。
- **Firefox**：UI process 替每個 content process 建四條 endpoint，一端送給 GPU process。content 自報的 namespace 要和 UI process 指定的相同，frame 屬於誰由 UI process 告訴 GPU process。
- **WebKit**：web process 自己建一對連線，把一端經 UI process 轉給 GPU process。之後每個子系統（rendering backend、每個 WebGL context、WebGPU）各建一條共用記憶體的串流。

GPU process 怎麼擋 renderer：

- Chromium：paint op 逐個反序列化、失敗就中止；共用記憶體用 `volatile` 讀；shared image 的請求不合就切掉整條 channel；mailbox 是猜不到的名字。
- Firefox：display list 的 namespace、scroll data、資源的範圍都檢查；display list 的位元組本身和 WebGPU 的號碼不合時是 panic，靠 GPU process 可以重開。
- WebKit：`MESSAGE_CHECK` 失敗時請 UI process 結束那個 web process；號碼由 web process 編，GPU process 檢查重複和不存在；每個 web process 的 image buffer 有上限。

Browser 怎麼看 GPU process：Chromium 的 Wayland host 檢查 GPU process 送來的資料、不合就結束它；WebKit 的 UI process 收到 GPU process 的壞訊息就結束它。

### 大量指令的傳法

- **Chromium**：command buffer，指令寫進共用記憶體的 transfer buffer，訊息只帶 flush。
- **Firefox**：WebGL 的指令接在一個大 buffer 後面成批送；WebGPU 的訊息是一個 serde 的 enum、接成一個 buffer，每個 task 結束（或 4,000 則）送一次。
- **WebKit**：`StreamConnectionBuffer`，共用記憶體上的環狀 buffer（2 MiB），兩個 atomic 的位置，對方睡著時才叫醒，成批的訊息累積 100 則才叫醒；帶 handle 的訊息在串流裡留一個記號、本體走一般的連線，順序不變。註解寫明 server 不信任 client，讀到的位置一律夾住。

machopo 的 lane（一個 child 寫、另一個 child 讀的共用記憶體，Browser 建的）和 WebKit 的串流是同一個形狀。

### shared image 和 OS 的 buffer

- **Chromium**：`SharedImage` 把「記憶體」和「怎麼用它」分開：backing 由 GPU process 的 manager 擁有，每種 API 一個 representation（Skia、Dawn、GL、overlay、記憶體、video）。各平台的 backing：Windows 是 D3D 的 texture 和 DXGI 的 swap chain，macOS 是 IOSurface，Linux 是 native pixmap（dmabuf），另有共用記憶體的。先後用 sync token。
- **Firefox**：`RemoteTextureMap`，content 只產生（owner 的號碼、texture 的號碼），GPU process 把 texture 推進一張表，compositor 用號碼取；WebGL 和 WebGPU 共用。
- **WebKit**：`ImageBufferBackendHandle` 是共用的 bitmap 或 IOSurface 的 send right；layer 的 backing store 是 GPU process 擁有的三張一組（前、後、備用）。IOSurface 的 right 從 GPU process 經 web process 轉到 UI process，web process 不碰像素。

### raster 過邊界時的字型和圖片（Chromium）

- 字型：renderer 的 `SkStrikeServer` 把 strike 的資料寫進另一塊 buffer，跟著 raster 的指令一起送；GPU process 的 `SkStrikeClient` 讀進來。就算那次 raster 失敗也要讀，因為 renderer 那邊已經把它們記成送過了。
- 圖片：在 renderer 的 worker 解碼，上傳到 GPU process 的 transfer cache；解碼可以好幾條 thread 同時，上傳要排隊。GPU process 那一側管上限和淘汰。

### 對 renderer 的 compositor 的影響

- **Chromium**：cc 留在 renderer 的有 layer tree 和 property tree、commit、pending 和 active tree、activation、tile 的管理和優先順序、圖片解碼的排程、動畫、輸入、排程、組 frame。搬走的只有 GPU raster 的執行。raster 的模式有三種組合（軟體合成加軟體 raster、GPU 合成加軟體 raster、GPU 合成加 GPU raster），換模式會丟掉所有資源。raster 趕不上時不 activate、用現有的 active tree 送 frame；缺 tile 時畫 checkerboard，動畫中缺 tile 時丟掉那個 frame。
- **Firefox**：content 沒有合成的結構；切成哪些面在 GPU process 的 WebRender 裡決定。非同步的捲動（APZ）在 GPU process，hit test 的資料來自 content。
- **WebKit（Apple）**：rendering 搬到 GPU process 時，web process 的 layer tree、tile 的決定、transaction 的格式都沒動，改的只有 backing store 那一層；多了流量控制（UI process 回答之前不開始下一次更新）。
- Chromium 進行中、預設關的 TreesInViz：renderer 的樹不自己 draw，activation 時把差異推給 GPU 那一側的樹；raster 和 tile 的管理留在 renderer。

對 machopo（照 Chromium 的切法）：

| 哪一份 | `compositor` 改什麼 |
| --- | --- |
| G1、G2 | frame sink 接到哪裡；GPU process 不見時走現有的 context lost，加上重新連上。layer tree、tile、排程不動 |
| L（搬到 RFC 0258） | 多幾種 quad；要不要升成 OS layer 由 Viz 決定 |
| 之後：paint op 能過 process | raster 的入口收序列化過的 display list |
| 之後：非同步的 tile raster | 改動最大：pending 和 active tree 同時活著、tile 的優先順序、checkerboard、記憶體兩棵樹一起分 |
| 之後：GPU raster | tile 的 raster 多一條「交給 GPU process」的路 |

compositor thread 上的捲動、輸入、動畫都不受影響。

### 畫面怎麼交給視窗

| 平台 | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| Windows | GPU process 擁有一個子視窗和 DirectComposition 的樹，Browser 把子視窗改掛到自己的視窗下 | 同左（compositor window，UI process 做 `SetParent`） | GPU process 拿視窗的 handle 直接畫（Windows port） |
| macOS | GPU process 建 CALayer 的樹，用遠端的 CAContext 的編號交給 Browser，Browser 用 `CALayerHost` 掛上；沒有遠端 layer 時交 IOSurface | GPU process 畫進 IOSurface，把 layer 的指令和 IOSurface 送給 parent，parent 擁有 CALayer | UI process 擁有 CALayer；GPU process 的 video layer 用遠端的 CAContext host |
| Wayland | 只有 Browser 連 Wayland。GPU process 配置 dmabuf，請 Browser 建 `wl_buffer`、掛到 surface 和 subsurface | GPU process 不連 display，畫進 dmabuf，layer 的指令送給 parent | （GTK）web process 把 dmabuf 交給 UI process |
| X11 | GPU process 自己連 X server，拿視窗的編號建 surface | 同左（預設關） | — |

所以在 Wayland（和不用私有 API 時的 macOS）上，GPU process 沒有視窗，不能用視窗的 swapchain，要自己畫進 OS 的 buffer 再交出去。

### video 和 OS 的 layer

- 硬體解碼時，三家的 video 像素都不經過 renderer：Chromium 的 frame 是 `SharedImage`；Firefox 的 content 只拿到一個 handle，compositor 用它向解碼的那一端找回 texture；WebKit 的 web process 只傳遠端 context 的編號。
- **Chromium**：能不能當 overlay 看 shared image 的用途旗標；每個平台一個 overlay processor（macOS 可以把 root pass 的 quad 全部換成 CALayer；Windows 是 DirectComposition 的 layer；Wayland 是 subsurface；X11 沒有）。最近 10 個 frame 有截圖的要求時停用 overlay。
- **Firefox**：WebRender 對 embedder 的介面是一個 `Compositor` trait（建 surface、建外部的 surface、加進這一個 frame、順序就是加入的順序）。能升成自己的面的條件：最多 4 個、要在 root 的 tile cache 上（沒有濾鏡、混合、3D）、transform 只能是平移和縮放、overlay 不能有遮罩（單一的圓角例外）、underlay 要不透明。Windows 上 YUV 的 video 是自己的 swap chain；macOS 上 HDR、DRM 或全螢幕時用 `AVSampleBufferDisplayLayer`；Wayland 上 video 的 dmabuf 直接掛到 subsurface。
- **WebKit**：GPU process 把 video 的 layer 包成可以遠端 host 的 context，UI process 把它掛進頁面的 layer tree；改大小用 fence 讓兩邊對齊。

### 當掉和卡住

| | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| 重開的上限 | 桌面 3 次，每 5 分鐘寬恕一次 | 6 次；畫過 10 個 frame 而且活過 30 秒才算穩定 | 30 秒內超過 2 次就結束所有 web process |
| 退到哪裡 | 硬體 → 軟體的 GL → 只跑合成（軟體）→ 結束 Browser | WebRender → 軟體的 WebRender → 關掉遠端的 canvas → 關掉 GPU process（改在 parent 裡跑） | 沒有退路 |
| 卡住 | watchdog thread，15 到 50 秒沒回應就自己結束 | 啟動和回答各 10 秒的期限 | client 等 15 秒沒回答，請 UI process 結束 GPU process |
| renderer 怎麼恢復 | frame sink 沒了 → 重新要 channel 和 frame sink，失敗就重試 | 收到新的 endpoint，重建、所有留著的 layer 作廢、重送 display list | 重新連線；所有 backing store 標成要重畫；WebGL context lost；media 重新載入 |

- Chromium 的 GPU process 自己也數 context lost：5 次，或 5 秒內又一次，就重開自己。in-process 時不能重開，「just hope for recovery」。
- Firefox 在退到最後之前先關遠端的 canvas，理由是 content 對它的輸入控制很多。

### sandbox

- 三家的 GPU process 都比 renderer 鬆，因為要直接跟驅動、視窗系統講話。
- **Linux**：Chromium 整個放行 `ioctl`、`mprotect`、`dlopen` 這幾類，檔案經過 broker（DRM 的裝置、各家的 driver），預設在 GL 初始化之後才進 sandbox；Firefox 的 GPU process 在 Linux 沒有 sandbox（層級 0，也沒有入口）。
- **Windows**：Chromium 和 Firefox 都是 low integrity、受限的 token，沒有 win32k lockdown。
- **macOS**：放行 `CARenderServer`、Metal 的編譯服務、IOSurface 和加速器的 IOKit client。WebKit 因此把 web process 的 IOKit 整個擋掉。

### 同一個 process 裡跑

- **Chromium**：`--in-process-gpu` 和 `--single-process` 跑同一份程式（同一個 `GpuChildThread`），只是變成 thread；不進 sandbox；不能重開。
- **Firefox**：協定不變，兩端在同一個 process；`CompositorSession` 有 in-process 和 remote 兩個實作。in-process 時直接拿視窗的 surface，GPU process 時走遠端的 layer：兩條交畫面的路並存。沒有 GPU process 時 WebGL 和 WebGPU 預設關。

## 直連要 `ipc` 補什麼

2026-12-19 讀 `crates/ipc/README.md` 和 `crates/ipc/soundness.md`（加上 `Config`、`IoLoop::join`、renderer 的 child 怎麼用 `IoLoop`、macOS 的訊息層）得到的；核心和平台層沒有逐行讀。

- **現在的樣子**：通道只在 host（Browser）和每個 child 之間，child 之間沒有。renderer 之間的訊息都經過 Browser 的 IO thread；大的內容寫進 lane 的 region（Browser 建的、一個 child 寫、另一個讀），Browser 轉送時只帶編號、不複製。
- **核心不分 Browser 和 renderer，只分「能附 handle 的一端」和「不能附的一端」**（`Config::may_attach`）：能附的一端建共用記憶體、替兩個方向的 region 編號，把對方的每個位元組當成惡意的。G1 到 G11 是對一條通道的兩端寫的。所以 GPU process 在它和 renderer 的通道上當能附的一端，核心照原樣用。
- **一個 process 好幾條通道**：`IoLoop` 本來就服務很多條（Browser），renderer 的 child 用的是同一個 `IoLoop`。
- **要補的**：(1) 通道的一端在 child 啟動之後才交給它（現在只在啟動時拿一次：Linux 的環境變數指的 fd、macOS 的 rendezvous、Windows 繼承的 handle）；macOS 的訊息層搬得動 receive right（rendezvous 在用），通道層現在收到會丟掉。(2) Windows 上附 handle 是 host 把它複製進 child 的 process，GPU process 沒有 renderer 的 process handle。(3) `soundness.md` 的「信任誰」和 I5。(4) frame 的檢查（`SinkAuth` 這一類）搬到 GPU process，這是 G2 的事。
- **沒確認的**：核心有沒有假設不能附的一端只有一條通道；macOS 上 K5 怎麼重新論證；GPU process 的 sandbox 裡建共用記憶體要放行什麼。

## 路線圖之後的功能

不在這份路線圖裡（`README.md` 的已決定的事項第 2 條）。這裡記的是讀三家和盤點現況時看到的、它們開始時要先定的事，免得之後重查；規模是 2026-12-19 的粗估（以 renderer 拆 process 那份為 1），GPU raster 連同兩份前置約 2 到 2.5，WebGPU 約 1 以上。

- **paint op、字型和圖片能過 process**（不依賴 GPU process）：`PaintOp` 和 `DisplayItemList` 能序列化；字型和圖片不再直接放在 op 裡，改成號碼加兩邊各一份的快取；還在 renderer 裡 raster，但經過序列化再重播一次來驗證。要定的：
  - 字型傳什麼：整個字型檔一次（machopo 的系統字型本來就是 Browser 開檔交給 renderer 的，GPU process 可以拿同一個檔）；web font 是 renderer 解過的位元組。Chromium 傳的是 strike 的資料，不是字型檔【agent 只確認走 strike，沒確認不傳字型檔】。
  - 圖片在哪裡解碼（Chromium 在 renderer 解、上傳；machopo 的解碼 worker 已經在 renderer）。
  - 號碼現在是 process 裡的全域計數，改成每個 client 自己的。
  - 序列化的格式和上限，照 process 邊界的規則（有界、兩邊都檢查）。
- **非同步的 tile raster**（不依賴 GPU process）：pending tree 在 raster 時 active tree 照樣畫；tile 的優先順序、activation 的條件、checkerboard；tile 的記憶體兩棵樹一起分。用現在 CPU 的 raster worker 就能做和驗證。要定的：
  - checkerboard 畫什麼、動畫中缺 tile 時要不要丟 frame（Chromium 會）。
  - headless 和 reftest 要等全部畫完（現在的 `wait_for_all_pipeline_stages_before_draw`）照舊。
- **GPU raster**（要 G2 和上面兩份）：GPU process 裡執行 raster，畫進 GPU process 自己的 shared image；圖片的 GPU 快取；畫不了的 tile 退回 renderer 的 CPU raster。要定的：
  - 先量再決定做不做（照 RFC 0095 的「之後的可能」寫的重新打開的條件）。
  - 同一個 device 上 raster 和合成怎麼排（Chromium 的 GPU raster 一次只有一個 worker，display 的 draw 可能排在 raster 後面）。
  - tile 的大小要不要跟著改（Chromium 的 GPU raster 用大的 tile）。
- **WebGPU**（要 G2 和 RFC 0258 的 L2）：DOM 的 API；renderer 這一側的 client（自己編號、成批送）；GPU process 那一側的 server（wgpu-core）；每個 device 的上限和不信任 client 的檢查；canvas 的輸出成為 shared image；device lost。要定的：
  - 用不用 wgpu 上游的 `wgpu-core-remote`（Firefox 在用；它對壞的號碼是 panic，Firefox 靠 GPU process 可以重開來擋）；和 machopo 釘的 wgpu 版本合不合，開始時確認。
  - 每個頁面的 device 和合成的 device 的關係：同一個 wgpu instance 裡的兩個 device，texture 怎麼交過去（RFC 0258 的 L2 的那一題）。
  - 沒有 GPU process（thread 模式）時 WebGPU 開不開（Firefox 預設關）。
  - API 的範圍和 WPT 的哪些目錄當驗收。
- **WebGL**：要 ANGLE（三家都是）；指令的通道和輸出的 shared image 和 WebGPU 同一種。
- **video**：[RFC 0258](../0258-media-roadmap/README.md)。三家硬體解碼的像素都不經過 renderer；軟體解碼的 Chromium 在 renderer、Firefox 在專用的 process，像素從那裡過去。

## machopo 自己會碰到的

1. **wgpu-hal**：把 texture 做成 dmabuf 或 IOSurface、從 handle 匯入，wgpu 的公開 API 沒有，要用 hal（Firefox 的 WebGPU 用 `create_texture_from_hal`、`create_device_from_hal`，Linux 上自己建 Vulkan 的 device 才加得了 dmabuf 的 extension）。G2 在 Wayland 上就會碰到，L 全面碰到。是 `unsafe`，要定放哪個 crate。
2. **`wgpu-core-remote` 對壞的號碼是 panic**：和「收到不可信輸入不 panic」的規則衝突。要嘛接受 GPU process 可以被 renderer 弄當（靠重開），要嘛在它前面自己檢查號碼。它和 machopo 釘的 wgpu 版本合不合【沒查證】。
3. **WebGPU 的 device 和合成的 device 是兩個**：Firefox 的合成是 GL，所以一定要經過 OS 的 handle，而且三個平台各一套 fence，Windows 還要求同一張 adapter。machopo 的合成也是 wgpu，同一個 instance 裡的兩個 device 能不能省掉這一層【沒查證】。
4. **macOS 的遠端 CAContext 是私有 API**：Chromium 和 WebKit 在用。不用的話是 Firefox 的做法（IOSurface 交給 Browser），又回到第 1 點。
5. **Linux 沒有先例**：Firefox 在 Linux 預設沒有 GPU process；Chromium 有，但它的 GPU 堆疊（Ozone、GBM、ANGLE）和 wgpu 不同。
6. **vello 的 GPU renderer 的成本沒量過**：GPU raster 開始前要先量（不在這份路線圖裡）。
7. **WebGL 要 ANGLE**：不在這份，但通道和 shared image 的形狀要讓它之後接得上。
8. **測試平行跑**：現在 device 是每個 process 一個，`about:gpucrash` 的情境要注意同一個 process 的其他測試；GPU process 之後是每個 Browser 一個 child，測試啟動的 process 數變多。

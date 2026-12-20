# RFC 0250 的細節

這份放設計依據的事實、選項的比較、每個階段要回答的問題。選了什麼、為什麼在 `README.md`。

**這些事實怎麼來的**（2026-12-20）：machopo 的現況是讀 `main`（`60259ca0`，RFC 0246 和 0247 做完之後）的程式和那兩份 RFC；讀的是下面列的檔案的相關部分，沒有逐行讀。三家的做法來自 RFC 0245 的 `../0245-gpu-process-roadmap/details.md`（2026-12-19 讀原始碼的報告），這份沒有再讀原始碼：照做的那幾條，各階段開始時要再讀一次。macOS 的 API 那幾條是照記憶寫的，標【沒查證】，第 3 階段的原型要先確認。

## 現在的樣子

- **Viz 怎麼啟動**（`crates/browser/src/gpu_host.rs`）：`GpuHost::launch` 收一個 `GpuLauncher`、往 Viz 的佇列的兩端、`VizInit`、一條給 Browser 的路（`viz::FrameSinkManagerClient`）。launcher 只有 `InProcess { make_renderer, vsync }`：`make_renderer` 是在 `CrGpuMain` 上跑的 closure，回傳 `viz::WgpuRenderer`；`vsync` 是 `Box<dyn viz::VSyncSource>`。它呼叫 `viz::spawn_viz_compositor_thread_with_vsync`。
- **誰給 launcher**：
  - 視窗（`crates/shell/src/window.rs`）：在 UI thread 上從視窗建 presenter（macOS 是 `viz_platform::macos::create_ca_presenter`，建不出來時退到視窗自己的 surface）和 VSync（macOS 是 `create_macos_vsync_source`），`make_renderer` 是 `WgpuRenderer::with_presenter(presenter, …)`。
  - 沒有平台視窗的（`crates/shell/src/windowless.rs`，情境和 WPT 用的）：`WgpuRenderer::offscreen(size, …)` 和 `SoftwareVSyncSource::default_60hz()`。這條路不碰任何平台的視窗 API。
- **macOS 的 presenter**（`crates/viz_platform/src/macos/ca.rs`）：在 `NSView` 的 backing layer 底下掛一個 `CAMetalLayer` 的子類別，wgpu 的 surface 建在它上面（`SurfaceTargetUnsafe::CoreAnimationLayer`）；bounds 和 scale 用 KVO 跟著，resize 時的重力、關掉隱含的動畫都在這裡。要在 UI thread 上建（要 `MainThreadMarker`）。
- **macOS 的 VSync**（`crates/viz_platform/src/macos/vsync.rs`）：macOS 14 以上的 `CADisplayLink`，在 UI thread 上從 `NSView` 建（視窗換螢幕時系統自己跟著），交給一條自己的 thread 跑 run loop。
- **child 的分派**（`crates/shell/src/main.rs`）：第一個參數是 `--type=<種類>` 時在一處分派，現在認 renderer 和測 sandbox 用的那一種，不認得的以 2 結束。啟動 child 的是 `browser::child_process_launcher` 和 `browser::ChildProcess`。
- **renderer 的 sandbox**（`crates/shell/src/renderer_sandbox.rs`）：machopo 的清單，機制是 `sunaba` 的；macOS 上是一份 profile，進 sandbox 是 renderer process 做的第一件事；有一個 probe 的種類專門測「這件事在 sandbox 裡做不做得了」。
- **frame 的檢查**（`crates/browser/src/render_process_host.rs` 的 `SinkAuth`）：每個 renderer process 一份，記它擁有的 sink、每個 local root 的 sink、退休了還在等確認的 sink（這段期間還在路上的訊息安靜地丟掉，不算壞訊息）、每個 sink 可以嵌誰。Browser 的 IO thread 照它檢查之後才交給 Viz。
- **tile 的像素**：Browser 啟動 renderer 時給它 16 塊 region（`TILE_REGIONS`），renderer 直接畫在裡面，`CreateSharedImage` 的像素是 `protocol::RegionBuffer`（只在通道的 region 裡才編得出來），Viz 從那裡複製進 wgpu 的 buffer。
- **device lost**：`CrGpuMain` 在原地重建，成功之後 Viz 經過每個 sink 的端點告訴 client context lost；三次都失敗時 machopo 以 1 結束。

## G1 和 C 留下的

RFC 0247（G1）：

- `protocol::viz` 裡 Browser 和 Viz 之間只剩 `FrameSinkClient` 一項不能序列化（`sanity.py boundary` 的例外清單只有它）。
- `VizInit { root_frame_sink, shared_image_limits }` 就是打算當 GPU process 的第一則訊息的。
- 給 client 的和給 Browser 的分成兩個型別，理由就是這份：前一類改成直接到 renderer。
- 它記下這份開始時要定的：client 的端點換成什麼（一對 process 一條通道加 sink 的號碼）、給 Browser 的訊息在 IO thread 上怎麼到 UI thread、往外的訊息的長度上限、`BadMessage` 和不信任 GPU process 怎麼一起成立、`about:gpucrash`。都列進了 `README.md` 的「待決定」。

RFC 0246（C）：

- host 用 `Link::channel_ends` 建一對，只在兩條通道在它這一端都能附 handle 時；收的一端用 `ChannelEnd::into_channel` 變成通道、自己建端點、加入 `IoLoop`。
- 拿不能附的一端的 child 信任拿能附的一端的 child，像 child 信任 host。Windows 上能附的一端帶著對方的 process handle，因此能完全控制對方（它的已決定的事項第 4 條）：GPU process 在 Windows 上能控制每個連著它的 renderer，那個平台的階段要記得這件事對 sandbox 的意思。
- macOS 上 child 的那一端是向 host 的 rendezvous 拿的：child 結束時 host 要說 `child_gone`，host 在 child 拿到它那一端之前關掉通道的話 child 拿不到。重開 GPU process 時會碰到同樣的時機。
- 沒做 child 往 host 附 handle（它的已決定的事項第 2 條）。
- 直連的來回一趟大約是經過 host 轉送的一半（Linux 和 macOS 都量了）。

## 第 1 階段定的事的依據

2026-12-20 讀的，對應 `README.md` 已決定的事項第 2 到 7 條。Chromium 的那幾句是照記憶寫的【沒查證】，實作時讀一次。

- **renderer 的開關怎麼寫**（`crates/shell/src/main.rs`、`scripts/test.py`）：`--single-process` 和 `--process-per-tab` 各設一個布林，兩個一起給是錯誤，之後只看前者（預設固定是 process）；`--help` 兩個都列、後者標「The default」。`test.py` 的 `--single-process` 設 `MACHOPO_SINGLE_PROCESS`，wptrunner、真視窗的情境和 `shell` 的 pipe 測試看它。GPU 的預設會換，所以存的是「有沒有明講」（`Option<bool>`），環境變數也要分得出兩種明講的值。Chromium 只有 `--in-process-gpu`【沒查證】。
- **renderer process 的程式放哪裡**：收訊息的那一層在 `renderer` 自己的 crate（`child_process.rs` 的 `run_child_process`），`shell::renderer_main` 只拿繼承來的通道、呼叫它、把結果變成結束碼；目的地定在 `protocol::control_channel`。`viz` 現在不依賴 `ipc`（只有測試用），`browser` 和 `shell` 都依賴 `viz`。Chromium 的 `VizMainImpl` 在 `components/viz/service/main`，`GpuMain` 和 `GpuChildThread` 在 `content/gpu`【沒查證】。
- **訊息的長度上限**（`crates/protocol/src/bounded.rs`）：過 process 的訊息 derive `MaxWireLen`，算的是大內容全部放在訊息裡的最壞情況；一則最長 128 MiB（`ipc::core::frame::MAX_PAYLOAD_LEN`）。`VizHostMsg` 現在沒有 derive：截圖的像素（`BigBuffer`）、hit test 的清單（`Arc<[…]>`，Viz 自己擋在 `MAX_AGGREGATED_REGIONS`，4,096 項）、`GpuFailed` 的字串、`GpuInfo` 的五個字串沒有上限。畫面最大 8192×8192（`MAX_TEXTURE_SIZE`），RGBA 是 256 MiB；7680×4320 是 126.6 MiB。不能附 handle 的一端建不了 region，只能寫 host 給的（`Config::peer_region_limit`），renderer 的通道上是 64 MiB。Chromium 的截圖放在 GPU process 自己建的共用記憶體裡【沒查證】。
- **寫通道的是哪條 thread**（`crates/ipc/README.md` 的 `core::channel`）：`Link::send` 任何 thread 都能呼叫，在那條 thread 上序列化，傳輸收得下就當場寫；收不下的排進通道的佇列（上限 256 MiB，超過算對方不讀、通道關掉），IO thread 在傳輸有空間時寫出去。讀一律在 IO thread（一個 process 一條，等所有的通道），在那裡解碼、交給 handler。Browser 寫給 renderer、renderer 寫給 Browser 現在都是這樣。
- **往 Viz 的路現在是什麼**：`Sender<VizMsg>`（crossbeam 的佇列），`browser` 和 `shell` 有 45 處拿著它送，UI thread 和 IO thread 都送；`CompositorFrameSinkSender` 裡面已經是兩種（同一個 process 的佇列、一條通道）。Viz 給 Browser 的路是 `viz::FrameSinkManagerClient`（`Arc<dyn Fn(VizHostMsg) + Send + Sync>`），在 Viz 的 thread 上被呼叫、只丟到 UI thread，UI thread 上由 `browser::viz_host_event` 分。Chromium 的 `HostFrameSinkManager` 兩種模式用同一個 mojo 的 remote【沒查證】。
- **device 和測試**（`crates/viz/src/gpu_context.rs`、`scripts/test.py`）：整個 process 一個 wgpu 的 instance 和一個 device，第一次畫時建（約 180 ms）、留到 process 結束，理由是一個測試的 binary 開很多次 browser。`browser` 的整合測試啟動 renderer process 是把測試自己的執行檔再跑一次。WPT 用 CPU 的 adapter 時同時跑的數目降到 CPU 數的四分之一（`wpt_processes`）。

## 一則訊息怎麼走

| | 現在（renderer 是 process、Viz 是 thread） | 這份之後（兩者都是 process） |
| --- | --- | --- |
| renderer 的 frame | renderer → 控制通道 → Browser 的 IO thread（`SinkAuth` 檢查）→ 搬進 Viz 的佇列 | renderer → 直連的通道 → GPU process 的 IO thread（檢查）→ Viz 的佇列 |
| `BeginFrame` | Viz 的 thread → sink 的端點 → 寫進那個 renderer 的控制通道 | Viz 的 thread → 寫進那個 renderer 的直連通道 |
| tile 的像素 | Browser 給的 region，Viz 直接讀 | GPU process 給的 region，Viz 直接讀 |
| Browser 自己的 UI 的 frame | 搬進 Viz 的佇列 | Browser → 特權的通道 → GPU process |
| 登記 sink、視窗的大小、截圖的要求 | 搬進 Viz 的佇列 | Browser → 特權的通道 |
| hit test 的資料、第一個 frame、截圖的結果 | Viz → 丟到 UI thread | GPU process → 特權的通道 → Browser 的 IO thread → 丟到 UI thread |
| 壞的 frame | Browser 的 IO thread 自己發現、結束 renderer | GPU process 發現、告訴 Browser，Browser 結束 renderer |

renderer 的 frame 少經過 Browser 的 IO thread 一次；Browser 自己的 UI 和每一則 Viz 給 Browser 的，多一次序列化和一次 process 的切換。

## 兩條通道的先後

2026-12-20 第 2 階段開始前重讀程式（`crates/browser/src/render_process_host.rs` 的 `SinkAuth` 和 `ChannelHost`、`crates/ipc/README.md` 的 `core::channel` 和 `channel_end`、`crates/renderer/src/child_process.rs`、`crates/compositor/src/proxy_main.rs`）之後改寫。

**現在為什麼沒有這個問題**：`SinkAuth` 在一把鎖裡，UI thread 改它（給 sink、給嵌入、撤銷嵌入、退休 sink、收回退休的），改完才送訊息告訴 renderer；renderer 的 frame 到 Browser 的 IO thread 時照同一把鎖檢查。授權的改動是當場生效的，不是訊息。直連之後檢查在 GPU process，授權的改動變成 Browser 經過特權的通道送的訊息，renderer 的 frame 走另一條通道。

**先後會出錯的有五種**（不只登記）：

| Browser 做的 | 告訴 renderer 的 | renderer 之後送的 | GPU process 還沒讀到授權時 |
| --- | --- | --- | --- |
| 給 sink | `CreateLocalRoot`、`CreateNewWindow` 的回答 | 那個 sink 的訊息 | 不認得的 sink：壞訊息 |
| 給嵌入（連同 `RegisterFrameSinkHierarchy`） | `SetRemoteFrameSurface`（有 surface） | 嵌那個 surface 的 frame | 沒授權的嵌入：壞訊息 |
| 撤銷嵌入（號碼加一） | `SetRemoteFrameSurface`（沒有 surface，帶號碼） | `embed_epoch` 是新號碼的 frame | 號碼比知道的大：壞訊息 |
| 退休 sink（帶 epoch） | `DestroyLocalRoot` | compositor 停了之後的 `AckFrameLifecycleEpoch` | 見下一條 |
| 收回退休的 sink | （renderer 的 ack 引起的） | ack 之前送的 frame 還在直連的通道上 | ack 現在走控制通道到 Browser；Browser 轉給 GPU process 的「收回」可能比那些 frame 先到，frame 的 sink 既不是它的也不在退休的清單：壞訊息 |

- 都是把守規矩的 renderer 當成送了壞訊息。最後一種要 ack 改走和 frame 同一條路（frame sink 的那條：thread 模式是控制通道的 `FRAME_SINK`，process 模式是直連的通道），這樣它一定排在那些 frame 後面。
- 退休期間還在路上的 frame（安靜地丟掉）、撤銷之後還在路上的嵌入（放行，Viz 不畫）照舊由 `SinkAuth` 的兩個清單容忍，這兩個清單留著。

**「先讀完 Browser 的通道」（A）擋不住**：`Link::send` 在傳輸收不下時把訊息排進送的一端自己的佇列（上限 256 MiB；macOS 的 port 佇列是 1024 則），之後由 IO thread 寫出去。Browser 送授權時 GPU process 那一端滿了的話，授權還在 Browser 的佇列裡，給 renderer 的訊息卻已經寫出去；GPU process 把特權的通道讀到空，還是先看到 frame。另外 `IoLoop` 沒有「這條先讀」的次序（`run` 照 waiter 給的順序推每條通道一步），三個平台的 waiter 都要改。

**Chromium 怎麼做**（2026-12-20 讀 main `6360c9e3` 的 `services/viz/privileged/mojom/compositing/frame_sink_manager.mojom`、`components/viz/service/frame_sinks/` 的 `frame_sink_manager_impl.cc`、`compositor_frame_sink_impl.cc`、`compositor_frame_sink_support.cc`、`components/viz/host/host_frame_sink_manager.cc`、`content/browser/renderer_host/render_widget_host_impl.cc` 的 `CreateFrameSink`；只讀了相關的函式）：

- **每個 sink 一條 mojo 管道，Viz 的那一端由 Browser 經過特權的管道交過去**：renderer 自己建一對、把 Viz 要拿的那一端交給 Browser（`RenderWidgetHostImpl::CreateFrameSink`），Browser 用 `FrameSinkManager::CreateCompositorFrameSink(frame_sink_id, receiver, client)` 送給 Viz。mojom 寫明 `RegisterFrameSinkId` 要在它之前呼叫，兩則在同一條管道上、照順序。renderer 在 Viz 綁好之前寫的訊息在管道裡等。所以「給 sink」的先後是結構保證的；mojom 的註解在另一個方法上明說靠的就是這個（「Both messages travel on this pipe, which preserves ordering」）。
- **嵌入沒有授權的檢查**：`CompositorFrameSinkSupport::MaybeSubmitCompositorFrame` 拒絕的理由是 frame 不合、display transform、`BeginFrameAck`、不准的 copy request、surface id 倒退、surface 是別的 client 的（指它自己要交的那個 surface）、hit test 資料、大小不合；沒有一項是「這個 client 可不可以嵌那個 surface」。`RegisterFrameSinkHierarchy` 在 mojom 裡寫的是 BeginFrame 的關係。嵌入靠的是 `SurfaceId` 裡猜不到的 `embed_token`。所以 Chromium 沒有「給嵌入」「撤銷嵌入」的先後問題，是因為它不檢查。
- **不合的 frame 不結束 renderer**：`CompositorFrameSinkImpl::SubmitCompositorFrame` 在不是 `ACCEPTED` 時把那個 sink 的管道關掉並附上理由（`ResetWithReason`），Viz 這一側接著把那個 sink 拆掉（`OnClientConnectionLost`）。這幾個檔案裡沒有因為 frame 而結束 renderer process 的路【Browser 那一側收到之後做什麼沒有讀】。
- **mojo 層的壞訊息會結束 renderer**（同一天讀 `mojo/core/core_ipcz.cc`、`mojo/core/ipcz_driver/driver.cc` 和 `transport.cc`、`content/browser/renderer_host/render_process_host_impl.cc` 的 `OnMojoError`）：`mojo::ReportBadMessage` 把那則訊息退回（`Reject`），driver 對它來的那條 transport 回報（`ReportBadActivity`），transport 的 error handler 是送邀請的一方裝的；Browser 對 renderer 裝的是 `RenderProcessHostImpl::OnMojoError`，它結束那個 renderer（`RPH_MOJO_PROCESS_ERROR`）。Viz 裡用到 `ReportBadMessage` 的例子：`SetParams` 呼叫得不對。【GPU process 裡對 renderer 直接送來的訊息回報時，怎麼到 Browser 的那一段（ipcz 裡面）沒有讀】
- 所以 Chromium 分兩種：frame 的內容不合，只關那個 sink 的管道；介面用錯，結束 renderer。
- machopo 現在比它嚴：不認得的 sink、沒授權的嵌入、號碼不對都是壞訊息，結束 renderer（`BadMessageReason::UnknownFrameSink`、`FrameSink(EmbedsSurface)`）；表裡後四種先後的問題是這些檢查帶來的。

做法（第 2 階段定）：

| 做法 | 怎麼做 | 代價 |
| --- | --- | --- |
| A：先讀完 Browser 的 | IO thread 每次醒來先把特權的通道讀到沒有東西，再讀其他的 | 擋不住（上面）；三個平台的 waiter 都要改 |
| B：不認得的先留著 | 對不上授權的訊息留在一個有上限的佇列，授權到了再放 | 「授權還沒到」和「永遠不會到」分不出來，只能靠上限或時間：惡意的 renderer 不被回報，守規矩的在積壓時可能碰到上限 |
| C：柵欄，GPU process 等 | Browser 給每個 renderer process 的授權改動編號；告訴 renderer 之前先在控制通道送一則「授權到第 N 號」；renderer 的 IO thread 收到就在直連的通道送「柵欄 N」；GPU process 讀到柵欄而第 N 號還沒到時，把那條通道之後的訊息留著 | GPU process 裡多一塊有上限的暫存，上限滿了要定怎麼辦（柵欄的號碼是 renderer 給的，亂給的要靠上限擋）；暫存在收不可信輸入的那一側 |
| D：Browser 等 GPU process 回答才告訴 renderer | 每次授權來回一趟 | 導覽的 `CreateLocalRoot`、`window.open` 的同步回答、嵌 iframe 都要等；給那個 renderer 的後續訊息要排在後面；GPU process 卡住時導覽跟著卡 |
| E：每個 sink 一條通道（Chromium 的做法） | sink 的一端跟著登記走，登記到之前寫的在通道裡等 | 推翻 RFC 0247 的「一對 process 一條通道」；嵌入的授權不是 sink 的通道管得到的，還要另一個辦法 |
| G：照 Chromium 放寬，對不上的不算壞訊息 | 不認得的 sink 的訊息丟掉、沒授權的嵌入不畫、號碼不看 | 拿掉現在的三種壞訊息的檢查；丟掉的不會重送：新 sink 的第一則 `SetNeedsBeginFrame` 被丟掉的話那個 sink 之後收不到 BeginFrame、不再畫（Chromium 沒有這個問題是因為管道會等），所以「給 sink」還是要另一個辦法 |
| F：renderer 等 GPU process 說「套用了」 | 編號和控制通道的那一則同 C；GPU process 套用第 N 號之後在直連的通道告訴 renderer「套用到 N」；renderer 知道有第 N 號而 GPU process 還沒說套用到 N 的期間，要送到直連通道的訊息留在 renderer 自己這邊，照順序，之後一起送 | renderer 的送端多一個閘門和佇列；每次授權的改動 GPU process 多送一則小訊息。GPU process 這一側不用暫存、沒有上限要定，檢查照舊嚴格：不等就送的 renderer 是壞訊息 |

- C 和 F 的時間一樣（都是 GPU process 讀到授權的那一刻放行），差在等的東西放在哪個 process。
- 原本的「授權放進 GPU process 驗得了的值、由 renderer 轉交」（要偽造不了的值，撤銷還是要狀態）不再列。
- thread 模式（renderer 的 frame 經過 Browser 到 Viz 的佇列）沒有這個問題：授權和 frame 進同一個佇列，授權先進。
- F 對 machopo 這邊的前提（2026-12-20 讀程式確認）：renderer 只從 Browser 的訊息知道 sink（`CreateLocalRoot` 和 `CreateNewWindow` 的回答 `NewWindowCreated` 都帶 `frame_sink_id`）和嵌入（`SetRemoteFrameSurface`），所以每一個授權的改動 renderer 都有一則控制通道的訊息可以帶號碼；號碼比知道的大是壞訊息（`RetiredSet::ack`）；renderer 送 frame sink 訊息的地方只有 `CompositorFrameSinkSender`（compositor thread 送，raster 的 thread 等 region），閘門放在它裡面。

2026-12-20 定了 F（`README.md` 已決定的事項第 11 條）。

## 畫面交給視窗

三家的做法在 RFC 0245 的 `../0245-gpu-process-roadmap/details.md` 的「畫面怎麼交給視窗」。每個平台打算走的路在 `README.md` 的表；這裡是 macOS 的比較，和另外三種現在就看得到的問題。

### macOS 的交畫面

| | A：遠端的 `CAContext` | B：IOSurface 交給 Browser |
| --- | --- | --- |
| 做法 | GPU process 建 `CAMetalLayer`、放進一個 `CAContext`，把 context 的號碼（一個整數）經過通道給 Browser；Browser 在視窗的 layer 底下加一個 `CALayerHost`、設那個號碼 | GPU process 配置幾張 IOSurface、把它們包成 Metal 的 texture 畫進去，畫好的那一張交給 Browser；Browser 把它設成視窗的 layer 的 `contents` |
| 誰這樣做 | Chromium、WebKit | Firefox |
| API | `CAContext`、`CALayerHost` 是私有的【沒查證：照記憶】；objc2 沒有它們的 binding，要自己宣告 | IOSurface、`CALayer.contents` 是公開的 |
| wgpu | 照現在：surface 建在 `CAMetalLayer` 上，swapchain 是系統的 | 要 wgpu-hal：從 IOSurface 建 texture（wgpu 的公開 API 沒有，RFC 0245 的「machopo 自己會碰到的」第 1 條）；幾張 buffer 輪流、哪一張還在畫面上，都自己管 |
| `ipc` | 不用改（號碼是訊息裡的整數） | IOSurface 是 Mach port，要從 GPU process 交給 Browser：child 往 host 附 handle，RFC 0246 沒做，動到 I4 |
| 現有的 presenter | 大部分照搬進 GPU process（layer 的設定、scale）；掛在 `NSView` 底下的那一半留在 Browser | process 模式另寫一條；thread 模式照舊，兩條路並存（Firefox 也是） |
| resize | 視窗在 Browser、內容的 layer 在 GPU process，兩邊各自 commit：拖視窗時內容跟不跟得上要看原型 | Browser 自己設 `contents`，可以和視窗的大小在同一個 transaction 裡 |
| sandbox | GPU process 要連 render server | 不用；IOSurface 的 IOKit client 本來就要 |
| 之後的 L（多層的 OS layer） | GPU process 自己建 layer 的樹，video 的 layer 直接加進去（Chromium 的做法） | 每一層一張 IOSurface 交給 Browser，Browser 擁有 layer 的樹（Firefox 的做法）；wgpu-hal 的那一段是 L 本來就要的 |
| Linux 的階段 | 幫不上：Wayland 還是要 dmabuf 過 process | `ipc` 的那一段（child 往 host 附 handle）Wayland 也要，做一次兩邊用 |

還有一種沒有人這樣做的【沒查證】：**C：Browser 配置 IOSurface、交給 GPU process**。IOSurface 不用 GPU 的 device 就配置得出來，Browser 配置幾張、把 Mach port 交給 GPU process（host 往 child 附 handle，`ipc` 現在就有這個方向，但 codec 要多認一種值），GPU process 畫好了只說「第幾張好了」。不用動 I4；wgpu-hal 照樣要；Wayland 用不上（Browser 配置不了 dmabuf）。

第 3 階段開始時先做原型（放在這個資料夾，不合併），每個要回答：

- **A**：
  1. 沒有視窗、沒有 `NSApplication` 的 child 裡，wgpu 在一個放進 `CAContext` 的 `CAMetalLayer` 上建得出 surface、畫得出 frame 嗎？
  2. Browser 的 `CALayerHost` 顯示得出來嗎？scale、色彩空間對不對？
  3. 拖視窗改大小時內容跟得上嗎（和現在的 thread 模式比，錄影看）？
  4. 在 sandbox 裡要放行什麼？
  5. 私有的 API 在現在的 macOS 上叫什麼、怎麼宣告。
- **B**：
  1. wgpu-hal 從 IOSurface 建的 texture 能當 render target 嗎？要多少 `unsafe`？
  2. Browser 設 `contents` 之後多久上畫面、和 VSync 的關係；會不會撕裂或掉 frame。
  3. 每個 frame 交一次 Mach port，還是先交一組、之後只說號碼。
  4. 和 A 的第 3 題同樣的 resize 比較。
- 兩個都量：一個 frame 從畫完到上畫面多久、CPU 和 GPU 的用量，和現在的 thread 模式比。

2026-12-20 的看法：沒有。A 的工作少、和 Chromium 一樣，但靠私有 API，resize 的行為不知道；B 都是公開的 API、它的兩段工作（wgpu-hal、`ipc`）之後的 L 和 Linux 的階段都要，但 G2 在 macOS 上的工作多很多。原型做完再定。

### 另外三種現在就看得到的問題

- **Windows 的子視窗**：GPU process 建一個視窗、Browser `SetParent`。GPU process 的 sandbox 要能建視窗；輸入要全部落在 Browser 的視窗上。RFC 0246 第 4 條讓 GPU process 在 Windows 上拿到每個 renderer 的 process handle（`PROCESS_DUP_HANDLE`），那個階段要重看這件事。
- **Wayland 的 dmabuf**：wgpu 的公開 API 做不出 dmabuf，要 wgpu-hal 自己建 Vulkan 的 device 才加得了 extension（RFC 0245 的「machopo 自己會碰到的」第 1 條），而且沒有先例可以照抄（第 5 條）。這是三個平台裡工作最多的。
- **X11**：GPU process 自己連 X server，sandbox 要放行那條連線。

## VSync

| | 留在 Browser | GPU process 自己建 |
| --- | --- | --- |
| 做法 | Browser 照現在從視窗建，每個 tick 寫一則給 GPU process（VSync 的 thread 可以直接送，`Link` 任何 thread 都能送） | Browser 告訴 GPU process 視窗在哪個螢幕，GPU process 從螢幕的編號建 |
| macOS | 現有的 `CADisplayLink`（從 `NSView` 建）不動 | 沒有 `NSView`：要另一種 API 從螢幕的編號建【沒查證：有哪些、哪個版本還能用】 |
| 代價 | 每個 frame 多一則訊息、多一次 process 的切換，tick 的時間多一段抖動；`BeginFrame` 不要時要告訴 Browser 停 | 視窗換螢幕時 Browser 要說；兩個 process 都要知道螢幕 |

Chromium 現在怎麼做沒有讀【沒查證】，第 3 階段開始時讀。沒有平台視窗的模式是軟體的計時器，直接在 GPU process 裡建，第 1 階段就這樣。

## 當掉和卡住

三家的數字在 RFC 0245 的 `../0245-gpu-process-roadmap/details.md` 的「當掉和卡住」：Chromium 桌面重開 3 次、每 5 分鐘寬恕一次，卡住由 watchdog thread 在 15 到 50 秒沒回應時自己結束；Firefox 重開 6 次、畫過 10 個 frame 而且活過 30 秒才算穩定，最後退到在 parent 裡跑；WebKit 30 秒內超過 2 次就結束所有 web process，client 等 15 秒沒回答就請 UI process 結束 GPU process。

machopo 重開時要做的（第 5 階段）：

1. `GpuHost` 知道 GPU process 不在了（通道，或 child 結束）；macOS 上說 `child_gone`。
2. 等著的截圖拿到「沒有結果」。
3. 啟動新的、送 `VizInit`、重新登記每個 sink 和它的授權（Browser 這一側要留著夠重建的資料：現在 `SinkAuth` 是每個 renderer process 一份，在 Browser 裡）。
4. 給每個 renderer 新的 channel end；renderer 的舊通道已經說對方不在了，它等新的。
5. renderer 和 Browser 自己的 UI 走現有的 context lost：忘掉所有 shared image、重畫、重送。
6. 交畫面重新接上（跟著那個平台的做法）。
7. 太多次時改用 `GpuLauncher::InProcess`：要在 Browser 的 process 裡從視窗建 presenter，就是現在的路。

測試平行跑：現在 device 是每個測試的 process 一個；process 模式下每個 Browser 多一個 child（RFC 0245 的「machopo 自己會碰到的」第 8 條）。

## 路線圖列的每一項在哪個階段定

RFC 0245 的 `../0245-gpu-process-roadmap/roadmap.md` 的「每一份開始時要定的（先記下來）」G2 那幾條：

| 路線圖的項目 | 階段 |
| --- | --- |
| 畫面交給視窗，每個平台各選一種 | 3（macOS）；Linux、Windows 各自的階段 |
| thread 模式交畫面走哪一條 | 3 |
| GPU process 往 Browser 交 OS 的 handle | 3（macOS 選 B 時），不然是 Linux 的階段 |
| wgpu-hal 用在哪裡、`unsafe` 放哪個 crate | 3（選 B 時），不然是 Linux 的階段 |
| VSync | 3；Linux、Windows 各自的階段 |
| sandbox | 4（macOS）；Linux、Windows 各自的階段 |
| 重開的規則、卡住怎麼偵測 | 5 |
| renderer 怎麼重新連上 | 2（拿到通道）、5（重開之後） |
| frame 的檢查搬到 GPU process；Browser 還要不要看 | 2 |
| Browser 自己的 UI 的 tile 怎麼過去 | 1 |
| 整個 process 一個 device 的假設 | 1 |

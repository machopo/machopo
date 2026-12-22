# RFC 0250 的細節

這份放設計依據的事實、選項的比較、每個階段開始時要回答的問題和答案。選了什麼、為什麼在 `README.md`。寫到 `prototype/` 的，原型和重跑的方法在 git 的歷史裡（`bb8536a0` 的 `rfcs/0250-gpu-process/prototype/`）。

**這些事實怎麼來的**（2026-12-20）：machopo 做之前的樣子是讀 `main`（`60259ca0`，RFC 0246 和 0247 做完之後）的程式和那兩份 RFC；讀的是下面列的檔案的相關部分，沒有逐行讀。三家的做法來自 RFC 0245 的 `../0245-gpu-process-roadmap/details.md`（2026-12-19 讀原始碼的報告），這份沒有再讀原始碼：照做的那幾條，各階段開始時要再讀一次。macOS 的 API 那幾條是照記憶寫的，標【沒查證】，第 3 階段的原型要先確認。

## 做之前的樣子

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
- 它記下這份開始時要定的：client 的端點換成什麼（一對 process 一條通道加 sink 的號碼）、給 Browser 的訊息在 IO thread 上怎麼到 UI thread、往外的訊息的長度上限、`BadMessage` 和不信任 GPU process 怎麼一起成立、`about:gpucrash`。都在 `README.md` 的已決定的事項第 2 到 47 條定了。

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
| API | `CAContext`、`CALayerHost` 是私有的，`CGSMainConnectionID` 也是；objc2 沒有它們的 binding，要自己宣告（Chromium 也是自己宣告，執行時確認類別和方法在不在） | IOSurface、`CALayer.contents` 是公開的 |
| wgpu | 照現在：surface 建在 `CAMetalLayer` 上，swapchain 是系統的 | 要 wgpu-hal：從 IOSurface 建 texture（wgpu 的公開 API 沒有，RFC 0245 的「machopo 自己會碰到的」第 1 條）；幾張 buffer 輪流、哪一張還在畫面上，都自己管 |
| `ipc` | 不用改（號碼是訊息裡的整數） | IOSurface 是 Mach port，要從 GPU process 交給 Browser：child 往 host 附 handle，RFC 0246 沒做，動到 I4 |
| 現有的 presenter | 大部分照搬進 GPU process（layer 的設定、scale）；掛在 `NSView` 底下的那一半留在 Browser | process 模式另寫一條；thread 模式照舊，兩條路並存（Firefox 也是） |
| resize | 視窗在 Browser、內容的 layer 在 GPU process，兩邊各自 commit：拖視窗時內容跟不跟得上要看原型 | Browser 自己設 `contents`，可以和視窗的大小在同一個 transaction 裡 |
| sandbox | GPU process 要連 render server | 不用；IOSurface 的 IOKit client 本來就要 |
| 之後的 L（多層的 OS layer） | GPU process 自己建 layer 的樹，video 的 layer 直接加進去（Chromium 的做法） | 每一層一張 IOSurface 交給 Browser，Browser 擁有 layer 的樹（Firefox 的做法）；wgpu-hal 的那一段是 L 本來就要的 |
| Linux 的階段 | 幫不上：Wayland 還是要 dmabuf 過 process | `ipc` 的那一段（child 往 host 附 handle）Wayland 也要，做一次兩邊用 |

**Chromium 實際的做法**（2026-12-20 讀 main 的 `ui/base/cocoa/remote_layer_api.h`、`ui/accelerated_widget_mac/ca_layer_tree_coordinator.mm`、`display_ca_layer_tree.mm`、`ui/base/ui_base_features.cc`）：

- GPU process 用 `[CAContext contextWithCGSConnection:CGSMainConnectionID() options:@{}]` 建 context，把根的 `CALayer` 設成它的 `layer`，交給 Browser 的是 `contextId`（一個 `uint32_t`）；Browser 建 `CALayerHost`、設 `contextId`，加到視窗的 layer 底下。
- 放進 context 的**不是 `CAMetalLayer`**：是一棵 `CALayer` 的樹，每一層的 `contents` 是一張 IOSurface（`CARendererLayerTree`，畫進 IOSurface 是 Chromium 自己管的）。上表的 A 把 wgpu 的 `CAMetalLayer` 放進 context，沒有查到誰這樣做：原型的第 1 題就是問這個。
- 改大小時用 fence（`createFencePort`、`setFencePort`，`kCAContextFenceOnResize` 預設開著）：fence 的 Mach port 交給 Browser，新大小的 frame 和視窗的改變在同一次 commit 上畫面。A 的 resize 那一題要用到它，port 要從 GPU process 交給 Browser，是 B 的 `ipc` 那一段同一個方向。
- 執行時找不到 `CAContext` 或 `CALayerHost` 時退回 B：把 IOSurface 的 Mach port 交給 Browser，Browser 設成 layer 的 `contents`。

還有一種沒有人這樣做的【沒查證】：**C：Browser 配置 IOSurface、交給 GPU process**。IOSurface 不用 GPU 的 device 就配置得出來，Browser 配置幾張、把 Mach port 交給 GPU process（host 往 child 附 handle，`ipc` 現在就有這個方向，但 codec 要多認一種值），GPU process 畫好了只說「第幾張好了」。不用動 I4；wgpu-hal 照樣要；Wayland 用不上（Browser 配置不了 dmabuf）。

第 3 階段開始時先做原型（先做 A，A 不行才做 B；改 machopo，做完留成 `prototype/` 裡的 patch，不合併：`README.md` 的已決定的事項第 22、23 條），每個要回答：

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

**原型 A 的結果**（2026-12-20，macOS 26、Apple M4、60 Hz 的螢幕；程式和重跑的方法在 `prototype/README.md`，數字在 `progress.md` 的「macOS 的交畫面的原型」）：

1. 可以，但 GPU process 要自己送出 Core Animation 的 transaction：它的 thread 沒有 run loop，隱含的 transaction 不會在一輪結束時送出去（Chromium 的 GPU process 的 main thread 跑 `NSRunLoop`）。每次改 layer 和 present 之後 `CATransaction::flush()`；沒有 flush 時 surface 建得出來、frame 也 present 了，畫面上只有 Browser 的 view 的底色。
2. 顯示得出來：方向、Retina 的 scale 對，顏色看起來和 thread 模式一樣（沒有逐像素比）。
3. 跟得上，沒有用 fence：用滑鼠拖，兩種模式看不出差別；從 automation pipe 一步一步改大小，每個大小都畫出來了，從視窗變大小到畫出那個大小的 frame，兩種模式的範圍重疊、最多都是兩個 frame 左右。沒看到的：process 模式裡視窗和內容的 layer 各自 commit，有沒有哪一個 frame 兩邊的大小不一樣（新露出的地方是底色），要錄螢幕才看得到。
4. 沒有答：GPU process 還沒有 sandbox（第 4 階段）。至少要連 WindowServer（`CGSMainConnectionID`）。
5. 照 Chromium 的宣告就行：`CGSMainConnectionID` 從 CoreGraphics 連得到；`CAContext`（`contextWithCGSConnection:options:`、`setLayer:`、`contextId`）和 `CALayerHost`（`setContextId:`）用 objc2 的 `AnyClass::get`、`msg_send!` 叫得到。建 context 要 34 到 39 ms，一個 GPU process 一次。

兩個都量的：CPU 的總量一樣，畫圖用的從 Browser 移到 GPU process；動畫沒有掉 frame；VSync 的 tick 到 Viz 多約 50 µs（60 Hz 一個 frame 的 0.3%）。沒量的：從 present 到上螢幕多久、GPU 的用量、120 Hz 的螢幕、搬到 scale 不同的螢幕。3b 做完轉送之後量了 GPU 的用量（兩種模式一樣），也用同樣速度的腳本再比了改大小（兩種模式在同一個範圍）；其他三樣這台機器量不了（`progress.md` 的「量測」）。

2026-12-20 的看法：第 22 條說的四種情形（remote context 裡建不出 surface 或畫不出來、`CALayerHost` 顯示不出來、私有 API 不在、resize 比 thread 模式差很多且 fence 補不了）都沒有發生，B 不用做（`README.md` 的已決定的事項第 25 條）；不用 fence（第 26 條）。

### 另外三種現在就看得到的問題

- **Windows 的子視窗**：GPU process 建一個視窗、Browser `SetParent`。GPU process 的 sandbox 要能建視窗；輸入要全部落在 Browser 的視窗上。RFC 0246 第 4 條讓 GPU process 在 Windows 上拿到每個 renderer 的 process handle（`PROCESS_DUP_HANDLE`），那個階段要重看這件事。
- **Wayland 的 dmabuf**：wgpu 的公開 API 做不出 dmabuf，要 wgpu-hal 自己建 Vulkan 的 device 才加得了 extension（RFC 0245 的「machopo 自己會碰到的」第 1 條），而且沒有先例可以照抄（第 5 條）。這是三個平台裡工作最多的。2026-12-21 讀 wgpu-hal 30.0.1 之後這句有一半不對了，見下面的「Wayland 的交畫面」。
- **X11**：GPU process 自己連 X server，sandbox 要放行那條連線。2026-12-21 定了不做（`README.md` 的已決定的事項第 58 條）。

### Wayland 的交畫面

第 6 階段開始時（2026-12-21）讀的。Chromium 是 main 的 `7e5a36e3`（`ui/ozone/platform/wayland/`、`components/viz/service/display_embedder/`、`content/browser/gpu/`），Firefox 是 `9916acd6c273`（`gfx/layers/`、`widget/gtk/`、`gfx/ipc/`），WebKit 是 `47ee477c059d`（`Source/WebKit/WebProcess/WebPage/CoordinatedGraphics/`、`Source/WebKit/UIProcess/`、`Source/WebKit/WPEPlatform/`）。沒標的是讀到的，【推論】是從讀到的程式推出來的，【沒讀】是沒打開能確定它的那段程式。

**三家都是同一條路**：畫的那個 process 不連 Wayland 的 compositor，畫進 dmabuf，把 fd 交給有視窗的 process，那個 process 用 `zwp_linux_dmabuf_v1` 做成 `wl_buffer`、attach 到自己的 surface。差別在細節：

| | Chromium（GPU process） | Firefox（GPU process，Linux 上預設關） | WebKit（WPE 的 Wayland；合成在 web process） |
| --- | --- | --- | --- |
| 畫的 process 連不連 compositor | 不連（`OzonePlatformWayland::InitializeGPU` 不建 `WaylandConnection`；README：「The browser process is the sole Wayland client」） | 不連（`GPUParent.cpp`：「On Wayland we don't connect to the display」） | 不連【推論】（EGL 的 display 是 GBM 的或 surfaceless 的） |
| dmabuf 誰配置、怎麼配置 | GPU process，GBM（`GbmPixmapWayland::InitializeBuffer`） | GPU process，GBM（`gbm_bo_create_with_modifiers2`）或把 GL 的 texture 匯出（`EGL_MESA_image_dma_buf_export`） | web process，GBM，或 EGL 匯出，或退到 SHM |
| 用哪個 DRM device | Browser 從 compositor 的 dmabuf feedback 的 `main_device` 找到 render node 的路徑，放在命令列（`--render-node-override`）給 GPU process；沒有時 GPU process 自己找 | parent 經過 `gfxVars::DrmRenderDevice` 給 | UI process 選（`drmMainDevice()`），放在啟動的參數裡 |
| 哪些格式和 modifier | Browser 把 compositor 給的那張表送給 GPU process（`WaylandBufferManagerGpu.Initialize`） | parent 經過 gfxVars 給 | UI process 給一份偏好的清單，web process 和自己的 EGL 支援的取交集 |
| 過 process 的訊息 | 每個 buffer 一次 `CreateDmabufBasedBuffer(fd、大小、stride、offset、modifier、fourcc、號碼)`；每個 frame `CommitOverlays(視窗、frame 的號碼、每一層的 buffer 號碼和位置、fence)`；`DestroyBuffer(號碼)` | 每個 frame 一批 layer 的指令，換了內容的那一層帶整份 `SurfaceDescriptorDMABuf`（fd 也在裡面）【推論：每個 frame 都重送 fd】 | 每個 buffer 一次 `DidCreateDMABufBuffer(號碼、fd 等)`；每個 frame `Frame(號碼、damage、fence)`；`DidDestroyBuffer(號碼)` |
| 幾個 buffer | 3 個（`SkiaOutputDeviceBufferQueue`），最多 2 個 frame 在路上 | 一個池，上限 25 | 2 到 4 個 |
| buffer 怎麼還 | Browser 等 compositor 放掉上一個 frame 的 buffer（`wl_buffer.release` 或 syncobj 的 release point）才回上一個 frame 的 `OnSubmission`，GPU process 收到才重用 | 不是訊息：兩邊共用一個 eventfd 當計數，compositor 放掉之後 parent 讀掉 | UI process 回 `ReleaseBuffer(號碼、fence)`，另外每個 frame 回 `FrameDone()`，web process 收到才畫下一個 |
| 畫完和 compositor 讀之間 | 明確的 fence 跟著 frame 過去：compositor 有 `wp_linux_drm_syncobj_manager_v1`（kernel 6.11 以上）就交給它，沒有就用 `DMA_BUF_IOCTL_IMPORT_SYNC_FILE` 掛到 dmabuf 上（kernel 6.0 以上），都沒有時 GPU process 自己等 fence 好了才送 | fence 跟著過去，parent 在 CPU 上 `poll` 它（最多 100 ms）才 attach；沒有 fence 的 extension 時 GPU process `glFinish` | fence 跟著過去；compositor 有 `zwp_linux_explicit_synchronization_v1` 就交給它，沒有就 UI process 等它好了才畫；沒有 fence 的 extension 時 web process 自己等 |
| 改大小 | 丟掉全部的 buffer、配置新的；frame 帶著一個序號，Browser 等到那個 configure 之後的第一個 frame 才 `ack_configure`、設視窗的大小，然後 commit | 沒有看到兩邊對 configure 的序號；`wp_viewport` 把大小不對的 buffer 拉成視窗的大小 | 丟掉全部的 buffer；沒有序號【推論】 |
| 有視窗的 process 驗什麼 | 號碼不重複、大小不是空的、fd 有效、plane 的數目和三個陣列一樣長、stride 不是 0、fourcc 認得；不對就結束 GPU process。不驗：格式是不是 compositor 說過的、offset 和大小放不放得進那個 dmabuf。compositor 拒絕時當掉的是 Browser（非同步建立的那條 `CHECK`）【立即建立的那條是推論】 | plane 的數目和陣列的長度 | 大小、fourcc、plane 的數目、陣列一樣長 |
| VSync | 不是每個 tick 一則訊息：GPU process 自己的計時器，照 Browser 轉回來的 `wp_presentation` 的時間校正；frame callback 只在 Browser 這邊擋著不要送太快 | parent 的 `wl_surface.frame` callback，每個 tick 一則訊息給 GPU process（`PVsyncBridge::NotifyVsync`） | UI process 量（DRM 的 vblank 或計時器），每個 tick 一則 |
| 沒有 dmabuf 時 | SHM 的 buffer（軟體合成），或 `glReadPixels` 進 SHM | SHM【沒讀細節】 | SHM，每個 frame 讀回來 |

另外讀到的：

- **Chromium 在 Wayland 上不用 Vulkan 合成**（`supports_vulkan_compositing = false`，`VulkanImplementationWayland::CreateViewSurface` 是 `NOTIMPLEMENTED`）：三家畫的都是 GL，dmabuf 是 GBM 或 EGL 做的。machopo 的 Viz 用 wgpu 的 Vulkan，「Vulkan 畫進 dmabuf、交給另一個 process」這一段沒有哪一家可以照抄。
- **WebKit 以前讓 UI process 當一個巢狀的 Wayland compositor**（web process 當它的 client），2019 年換掉、2023 年改成現在這樣經過自己的 IPC 交 dmabuf，理由是「rendering is independent from the platform」。
- **Firefox 在 Linux 上預設不開 GPU process**（`layers.gpu-process.enabled` 在 `MOZ_X11` 之下是 false）：上表是它開了之後的路。

**wgpu 這一側**（讀 wgpu-hal 30.0.1 的 `src/vulkan/`）：

- device 支援時，wgpu-hal 自己打開 `VK_KHR_external_memory_fd`、`VK_EXT_external_memory_dma_buf`、`VK_EXT_image_drm_format_modifier`（`adapter.rs` 的 `required_device_extensions`），feature 是 `VULKAN_EXTERNAL_MEMORY_DMA_BUF`。寫 RFC 0245 時以為要自己建 Vulkan 的 device 才加得了 extension，現在不用。
- **匯入有現成的**：`Device::texture_from_dmabuf_fd(fd, desc, modifier, stride, offset)` 把一個單 plane 的 dmabuf 做成 texture（`unsafe`）。
- **匯出沒有**：沒有 `vkGetMemoryFdKHR` 的包裝。要自己用 ash 在 wgpu 的 device 上建 image、配置記憶體、匯出 fd，再用 `texture_from_raw` 包成 wgpu 的 texture（`raw_device()`、`raw_physical_device()` 都拿得到）。
- **fence 沒有**：找不到 `VK_KHR_external_semaphore_fd`、`VK_KHR_external_fence_fd` 的任何用法（device 要自己開，見下面的小實驗）。原本寫「wgpu 的 submit 也沒有地方放自己的 semaphore」，6b 的原型時找到了：wgpu-hal 的 `Queue::add_signal_semaphore` 讓 wgpu 的下一次 submit 也 signal 自己的 semaphore，不用繞過 wgpu 的 queue（2026-12-21）。
- `unsafe` 放在 `viz_platform`（它已經是允許 `unsafe` 的 crate）。

**這台機器**（mutter 51.2、kernel 7.3.9、RADV 和 llvmpipe 是 Mesa 26.3.2；2026-12-21 用 scratchpad 裡的小程式問的：Vulkan 那一側用 ash 問驅動，compositor 那一側用 Python 直接講 Wayland 的協定）：

- compositor 有 `zwp_linux_dmabuf_v1` v5、`wp_linux_drm_syncobj_manager_v1`、`wp_viewporter`、`wp_presentation` v2、`wp_fifo_manager_v1`、`wp_commit_timing_manager_v1`、`wp_single_pixel_buffer_manager_v1`、`wl_subcompositor`。
- compositor 的 dmabuf feedback：main device 是 `226:128`（`/dev/dri/renderD128`，和 RADV 的 render node 是同一個），一個 tranche、沒有 scanout 的旗標；ARGB8888、XRGB8888、ABGR8888、XBGR8888 都收 8 個 modifier（LINEAR、AMD 的 6 種 tiling，其中 3 種帶 DCC 的壓縮、是 2 或 3 個 plane）和 `DRM_FORMAT_MOD_INVALID`（隱含的）。
- RADV：`VK_KHR_external_memory_fd`、`VK_EXT_external_memory_dma_buf`、`VK_EXT_image_drm_format_modifier`、`VK_KHR_external_semaphore_fd`、`VK_KHR_external_fence_fd`、`VK_EXT_queue_family_foreign` 都有；`B8G8R8A8_UNORM` 和 `R8G8B8A8_UNORM` 的 8 個 modifier 和 compositor 收的一模一樣，每個都能當 render target、都能匯出也能匯入成 dmabuf（帶 DCC 的三個裡兩個最大 2560×2560）；semaphore 和 fence 都能匯出成 sync_file。
- llvmpipe：同樣的 extension 都有，只有 LINEAR 一個 modifier，能匯出也能匯入；它沒有 DRM 的 device（`has_render` 是 0）。它匯出的 dmabuf compositor 收不收：見下面的小實驗和原型的答案第 5 題（一行要對齊）。


**machopo 可以走的路**：

| | A：dmabuf 交給 Browser | B：GPU process 自己連 compositor | C：Browser 當巢狀的 compositor | D：讀回 SHM |
| --- | --- | --- | --- | --- |
| 做法 | GPU process 畫進 dmabuf，fd 交給 Browser；Browser 做成 `wl_buffer`，attach 到現在放內容的那個 subsurface | GPU process 自己開一條 Wayland 的連線，把畫面放進 Browser 的視窗 | Browser 開一個 Wayland 的 socket 給 GPU process，GPU process 照現在的寫法用 wgpu 的 surface；Browser 把收到的 buffer 轉給真的 compositor | GPU process 畫完讀回 CPU，放進共享記憶體，Browser 做成 `wl_shm` 的 buffer |
| 誰這樣做 | Chromium、Firefox、WebKit | 沒有 | WebKit 以前，換掉了 | 三家沒有 dmabuf 時的退路 |
| 做不做得到 | 要原型：Vulkan 畫進 dmabuf 沒有先例 | 做不到：subsurface 只能建在同一條連線的 surface 上，別的 client 的 surface 放不進來【從協定知道的，沒有試】 | 做得到，但 Browser 要實作 Wayland 的 server 那一側（`wl_compositor`、`zwp_linux_dmabuf_v1`、wgpu 的 WSI 會用到的其他協定） | 做得到 |
| wgpu | wgpu-hal 的 `unsafe`（匯出或匯入 dmabuf）；buffer 幾個、輪到哪一個自己管 | — | 照現在，不用 wgpu-hal | 照沒有平台視窗時的路（畫進自己的 texture） |
| `ipc` | child 往 host 交 fd（RFC 0246 沒做的方向） | — | 一開始 host 往 child 交一個 socket（現在就有的方向）；之後不經過 `ipc` | 共享記憶體照現有的 |
| Browser 收的不可信輸入 | 幾個數字和 fd，驗完交給 compositor | — | 整個 Wayland 的協定，由 GPU process 送來 | 像素 |
| 每個 frame 的成本 | 不複製 | — | 不複製 | 讀回和上傳各一次，視窗多大就多少像素 |
| 之後的 L（video 等多層） | 每一層一個 dmabuf、一個 subsurface，是同一條路的延伸 | — | 巢狀的 compositor 要再多認 subsurface | 不適合 |

A 之下 dmabuf 從哪裡來：

| | A1：Vulkan 配置、匯出 | A2：GBM 配置、Vulkan 匯入 |
| --- | --- | --- |
| 做法 | 用 ash 在 wgpu 的 device 上建一張帶 modifier 清單的 image、配置記憶體、`vkGetMemoryFdKHR` 匯出，`texture_from_raw` 包成 wgpu 的 texture | GPU process 打開 render node、`gbm_bo_create_with_modifiers2` 配置，fd 一份給 Browser、一份用 `texture_from_dmabuf_fd` 匯入 wgpu |
| 誰這樣做 | 沒有（三家畫的是 GL） | 配置的那一半是 Chromium、WebKit、Firefox；Vulkan 匯入的那一半 Chromium 有（`VulkanImplementationWayland` 只做匯入） |
| 新的依賴 | `ash`（wgpu-hal 已經用的同一版） | libgbm（系統的 C 函式庫，要 FFI 或 `gbm` crate）；它的 backend 會再載入 Mesa 的 GL 那一側的驅動（這台的 `/usr/lib64/gbm/dri_gbm.so` 連著 `libgallium` 和 `libLLVM`，`ldd` 看的） |
| device | 只有 Vulkan 已經開的那一個 | 兩個：GBM 開的和 Vulkan 開的，要是同一張卡 |
| wgpu-hal 裡要自己寫的 | 建 image、配置、匯出（多） | 匯入是現成的（少） |
| sandbox（6e） | 驅動要的只有 Vulkan 的 | 多了 libgbm、`libgallium` 和它們要的檔案 |
| 只能用一個 plane 的 modifier | 不用：自己寫的匯出可以給 Browser 每個 plane 的 fd、offset、stride | 要：wgpu-hal 的 `texture_from_dmabuf_fd` 只收一個 plane，這台的 8 個裡帶 DCC 的 3 個不能用 |
| llvmpipe（沒有 DRM 的 device） | 照樣匯得出（上面問的），compositor 收不收得下要試 | GBM 要一個 DRM 的 device：只能用別的卡配置、再匯入 llvmpipe |
| 最大的未知 | RADV 和 llvmpipe 之外的驅動（NVIDIA 的、Intel 的）；這台的兩個上面問過了都能匯出 | GBM 配置的 buffer 匯入 Vulkan 之後能不能當 render target（用途旗標對不對得上） |


6b 的原型（`README.md` 的已決定的事項第 60 到 62 條：A，Vulkan 配置後匯出；改 machopo、留成 patch）要回答的：

1. wgpu 畫得進匯出的 image 嗎？Browser 用 `zwp_linux_dmabuf_v1` 做成 `wl_buffer`、掛到現在放內容的 subsurface 之後，顏色、方向、scale 對嗎？帶 DCC 的 modifier（多個 plane）也行嗎？
2. 畫完到 compositor 讀之間：GPU process 等畫完才送，和 sync_file 跟著送（`DMA_BUF_IOCTL_IMPORT_SYNC_FILE`），各花多少、有沒有看得到的錯（撕裂、畫到一半的 frame）。
3. buffer 的輪替：3 個夠不夠，`wl_buffer.release` 回到 GPU process 要多久，有沒有等不到 buffer 的時候。
4. 改大小：拖視窗時和 thread 模式比跟不跟得上；要不要像 Chromium 那樣等新大小的 frame 到了才 `ack_configure`。
5. llvmpipe 匯出的 LINEAR dmabuf compositor 收不收。
6. GPU process 當掉時畫面上留下什麼（Browser 和 compositor 還拿著 buffer）。
7. 量：每個 process 的 CPU、frame 從 Viz 畫完到 Browser commit 多久，和 thread 模式比。

**改 machopo 之前的小實驗**（2026-12-21，這台；一個 process 裡做完整條路的小程式，在 scratchpad，沒有留在 repo）：wgpu 開 device，用 ash 在它上面建 `B8G8R8A8_UNORM`、帶 modifier 清單的 image，配置能匯出的記憶體、匯出 fd，包成 wgpu 的 texture、畫一個漸層；最後一個 pass 之後在 wgpu 的 queue 上自己送一個 barrier，把 image 交給 `VK_QUEUE_FAMILY_FOREIGN_EXT`（layout 換成 `GENERAL`）；再用 `zwp_linux_dmabuf_v1` 的 `create_immed` 做成 `wl_buffer`，掛到一個 `xdg_toplevel` 上。

- RADV：driver 從 8 個 modifier 裡挑了帶 DCC、2 個 plane 的那個（`0x2000000104abb04`）；只給 LINEAR 時是 LINEAR。兩種 compositor 都收了（沒有協定的錯誤，frame callback 照常來），讀回來的像素對。等 GPU 做完（fence）是 0.14 到 0.34 ms。
- llvmpipe：LINEAR，compositor 也收了；等 GPU 做完是 27 ms（它的「GPU」是 CPU）。
- sync_file：wgpu-hal 不會打開 `VK_KHR_external_semaphore_fd`，用它的 device 匯出 semaphore 會失敗（ash 找不到 `vkGetSemaphoreFdKHR`）。改用 wgpu-hal 的 `Adapter::open_with_callback` 開 device、在 callback 裡加上這個 extension，再用 `create_device_from_hal` 包成 wgpu 的 device，RADV 和 llvmpipe 都匯得出 sync_file，`DMA_BUF_IOCTL_IMPORT_SYNC_FILE` 也成功。所以第 62 條的 (b) 要換掉 machopo 開 device 的方法（只在要它的時候）。
- 畫面上的樣子：RADV 帶 DCC 的、llvmpipe 的 LINEAR、RADV 加 sync_file 的三種，截圖看都對（左上的白色方塊、往右變紅、往下變綠、右下黃色）。截圖用 GNOME 的 screenshot portal（`org.freedesktop.portal.Screenshot`，`interactive` 給 false）：不在 sandbox 裡的程式要截圖不會跳出詢問的對話框，所以不用人在電腦前；它把檔案存成 `~/Pictures/Screenshot.png`，截完馬上搬走。

**原型的答案**（2026-12-21，這台；`prototype/wayland.patch`、`dev` 的 build；thread 模式是 `--in-process-gpu`，process 模式是 `--gpu-process`；數字和量法在 `progress.md` 的「Wayland 的交畫面的原型」。沒標的是量的或截圖看的）：

1. **畫得進，顯示對**。RADV 照樣從 compositor 收的 modifier 裡挑了帶 DCC、2 個 plane 的 `0x2000000104abb04`，和 thread 模式的 swapchain（Mesa 的 Vulkan WSI 也是 Vulkan 配置、匯出 dmabuf）交給 compositor 的同一個 modifier、同樣的 stride 和 offset；Browser 匯入、掛到 thread 模式的那個 subsurface 之後截圖：`anim.html` 的藍色在左上、綠色在視窗右下、紅色方塊在動、字正常，和 thread 模式一樣；scale 是 1.33 的螢幕上照 thread 模式的 viewport 的算法顯示，沒有拉伸。llvmpipe（LINEAR，第 5 題）和 sync_file 的也對。wgpu 這一側不用繞過它的 queue：交給 compositor 和拿回來的 barrier 記在 wgpu 自己的 command encoder 裡（`CommandEncoder::as_hal_mut`；同一個 encoder 不能混用 wgpu 的指令，所以另開一個），和 wgpu 的 submit 一起送；送之前用 `transition_resources` 讓 wgpu 記得 texture 是 color attachment（要讀回時 wgpu 最後一次用它是 copy）。
2. **sync_file 比等便宜，和 thread 模式一樣快；這台看不出不同步會錯**。(a) 等那次 submit 做完：`CrGpuMain` 每個 frame 平均等 0.83 到 1.05 ms（最多 3.3 ms），frame 從 presenter 拿到到 Browser commit 的 p50 是 1.07 到 1.13 ms。(b) sync_file：用上面的 `add_signal_semaphore` 讓畫 frame 的那次 submit 也 signal 一個能匯出的 semaphore（不用另外送一個空的 submit），匯出 sync_file、`DMA_BUF_IOCTL_IMPORT_SYNC_FILE` 掛到 dmabuf 上：每個 frame 8 到 11 µs，p50 0.10 到 0.15 ms，和 thread 模式的 0.12 ms 一樣。原型裡這個 ioctl 是 GPU process 對自己手上的 fd 做的：fence 掛在 dmabuf 這個物件上（這台的 `linux/dma-buf.h` 的說明：「insert a sync_file into a dma-buf」），哪個 process 的 fd 都一樣【推論】，所以 frame 的訊息不用帶 fd、Browser 不用做 ioctl；和第 62 條寫的（Browser 做）不同，正式做時再定。看得到的錯沒有看到，但這台機器證明不了什麼：不同步的對照組（`MACHOPO_PROTO_SYNC_NONE`）送出 `Present` 的那一刻，dmabuf 上也每次都有還沒好的 write fence，也就是 amdgpu 的 kernel driver 自己在匯出的 BO 上掛了隱含的 fence【有 fence 是量的；是 amdgpu 掛的是推論】；每個 frame 換一種底色的頁面在三種同步下各截 12 張，都沒有混色。所以 (a)、(b) 在這台是多的保險，在不掛隱含的 fence 的驅動上才看得出差別【推論，沒有那種驅動可以試】。
3. **2 個 buffer 就夠，3 個是上限**。60 Hz 下 buffer 從 `Present` 到 `wl_buffer.release` 回到 GPU process 平均 31.7 到 32.9 ms（約兩個 frame），最多 52 ms；11 次 20 秒的量測只有 1 次建了第 3 個，從來沒有等 buffer、沒有跳過 frame。原型在下次畫進同一個 buffer 之前，在 `CrGpuMain` 上等 compositor 讀完（`DMA_BUF_IOCTL_EXPORT_SYNC_FILE` 加 `poll`）：每個 frame 平均 10 到 530 µs；把那個 sync_file 匯入成 semaphore、讓 GPU 等就不用在 CPU 上等【沒有試】。
4. **改大小跟得上，比 thread 模式好**。`drive_resize.py`（每次 242 或 243 個大小，兩種模式各 3 次）：process 模式 239 或 240 個大小在 100 ms 內畫出了那個大小的 frame，從視窗變成新的大小到 Browser commit 那個大小的 frame p50 11 到 12 ms、p90 18 ms、最大 23 ms，改大小時每秒 60 到 63 個 frame。thread 模式只有 69 到 72 個，每秒 24 到 36 個：每換一個大小 wgpu 要重設 surface（Mesa 的 WSI 重建 swapchain）【慢在這裡是推論，沒有量那一段】，process 模式只是多配一個新大小的 buffer。要不要像 Chromium 那樣等新大小的 frame 到了才 `ack_configure`：這次是 `setWindowBounds`，Wayland 上是 client 自己改大小、沒有 configure；用手拖時 compositor 送 configure、winit 自己馬上 ack，新的 frame 到之前 subsurface 照 viewport 的算法顯示舊的 frame（不拉伸、超出視窗的裁掉）、其餘是 backdrop，和 thread 模式一樣。新的 frame 晚一個 frame 左右，看不出要扣住 ack【手拖沒有試】。
5. **收，但一行要對齊，而且被拒絕時 Browser 會死**。llvmpipe 給的 LINEAR 的一行是寬度乘 4 再對齊 64 bytes（1365 px 是 5504 bytes），mutter 回 `zwp_linux_buffer_params_v1` 的協定錯誤 7（`invalid_wl_buffer`）。Wayland 的協定錯誤會斷掉整條連線：Browser 的視窗跟著沒了，machopo 結束。小實驗時寬 640（一行 2560 bytes，剛好是 256 的倍數）所以收了。用 `VkImageDrmFormatModifierExplicitCreateInfoEXT` 自己定一行 256 的倍數（5632 bytes）之後收了，畫面對、每秒 60 個 frame【要 256 是推論：沒有讀 mutter 和 Mesa 怎麼檢查】。原型用的是 `create_immed`（Chromium 的立即建立的那條也是）。協定的 XML（`linux-dmabuf-v1.xml`）：錯誤 7 是 `create_immed` 專用的「原因不明或和平台有關」，換成非同步的 `create` 時同樣的情況是一個 `failed` 事件、連線不斷；但參數的錯（plane 的數目和格式不合、格式不對、寬高不是正的、offset 或 stride 不對：`INCOMPLETE`、`INVALID_FORMAT`、`INVALID_DIMENSIONS`、`OUT_OF_BOUNDS`）兩種都是致命的協定錯誤。所以 Browser 除了用 `create`，還要自己先驗那些參數，GPU process 送錯的時候結束的是 GPU process、不是 Browser。
6. **當掉時停在最後一個 frame，76 ms 後接上**。`about:gpucrash` 之後，畫面停在當掉前的最後一個 frame（Browser 還 attach 著它、compositor 還拿著那塊記憶體）；Browser 照現在的做法再開一個 GPU process，它建自己的 buffer、畫出第一個 frame，舊的 buffer 換掉之後才銷毀。從最後一個 frame 到新的第一個 frame 76 ms，之後照常每秒 60 個，截圖對；沒有黑一下或花掉。
7. **CPU 總量一樣**（`anim.html` 20 秒，RADV，兩種模式輪流各 3 次，一個 core 的百分比）：thread 模式 16.6 到 16.9%；process 模式 (a) 15.3 到 15.7%、(b) 15.0 到 16.7%。Browser 從 8.9 到 9.0% 降到 1.6 到 1.8%，GPU process 6.4 到 7.4%。frame 從 Viz 到 commit 多久見第 2 題。VSync 由 Browser 每個 tick 轉送和 GPU process 自己用 60 Hz 的計時器（`MACHOPO_PROTO_GPU_TIMER`）各跑 3 次：總量的差在雜訊之內（計時器 11.9 到 17.4%、轉送 15.0 到 17.2%），Browser 一直少約 0.4 個百分點。

**6d 的第 (1) 題時讀的**（2026-12-21；Chromium、mutter 是 GitHub 上的 main，協定是 `wayland-protocols` 0.32.13 帶的 `linux-drm-syncobj-v1.xml`）：

- **Chromium 的 explicit sync，timeline 是 Browser 建的**（`ui/ozone/platform/wayland/host/wayland_syncobj_timeline.cc`、`wayland_frame_manager.cc`）：Browser 用自己的 DRM 的 fd `drmSyncobjCreate`、匯出、`import_timeline`；每個 frame GPU process 送一個 fence（`access_fence_handle`），Browser 把它 `SyncobjImportSyncFile` 進一個暫時的 syncobj、再 `SyncobjTransfer` 到 timeline 的點上；release 的點由 Browser 用 `drmSyncobjEventfd` 等，好了再匯出成 sync_file，放在 `OnSubmission` 裡送回 GPU process。所以每個 frame 兩個 fd 過 process（GPU process 往 Browser、Browser 往 GPU process），Browser 做五、六次 syncobj 的 ioctl。Browser 用的 DRM 的 fd 從哪裡來、什麼時候選這條路、`IMPORT_SYNC_FILE` 的退路在哪個 process，在沒讀的 `wayland_buffer_manager_host.cc`、`wayland_buffer_handle.cc`、`wayland_surface.cc`【沒讀】。
- **mutter 沒有 explicit sync 的 dmabuf 時自己在 CPU 上等**（`src/wayland/meta-wayland-dma-buf.c` 的 `meta_wayland_dma_buf_create_source`、`meta-wayland-transaction.c`）：每次 commit 帶 dmabuf，fd 還不能讀時用 `DMA_BUF_IOCTL_EXPORT_SYNC_FILE`（`DMA_BUF_SYNC_READ`）拿出 fence，在主迴圈上等它好了才套用那次 commit；沒有看驅動或設定。所以 GPU process 掛上去的 sync_file 由 mutter 自己等，不靠它那一側的 GPU 驅動。用 explicit sync 的 buffer 也走這一段。release 的點什麼時候 signal 在沒讀的檔案裡【沒讀】。
- **`wp_linux_drm_syncobj_surface_v1` 的規則**（協定的 XML）：有它的 surface，每次帶 buffer 的 commit 都要有 acquire 和 release 的點，少了、buffer 不是 dmabuf、同一條 timeline 上 acquire 不小於 release，都是致命的協定錯誤；`import_timeline` 匯入不了也是；一個 `wl_surface` 只能有一個，Vulkan 的 WSI 用過的 surface 再 `get_surface` 是 `surface_exists`（也致命）。有它的期間 compositor 可以不管 implicit sync，`wl_buffer.release` 什麼時候來變成沒有定義。
- **Chromium 怎麼避開那些致命的錯誤**（同一天再讀 `wayland_surface.cc`、`wayland_buffer_handle.cc`、`wayland_buffer_manager_host.cc`、`wayland_connection.cc`，和 GitHub、Gerrit 上的變更清單：只看了標題和日期，沒有看 diff）：GPU process 給的東西都不直接進協定：timeline 是 Browser 自己的，GPU process 的 fence 匯入不了時那個 frame 丟掉（`ImportSyncFdAtCurrentSyncPoint` 失敗，`return std::nullopt`），兩個點在 `SetExplicitSync` 裡一起設或都不設。有人踩過：buffer 換成不走 syncobj 的種類時拆掉 syncobj 的 surface，註解是「Remove the existing surface sync to avoid compositor throwing error」（Gerrit 6674977，「Unset surface_sync if sync_method is not Syncobj」，2025-06-26）；只在 kernel 6.11 以上綁這個協定，註解是「to avoid using buggy implementation」。2024-10 做完之後到 2026-11 還在修 release 那一側（「Remove release timeline assumption to complete fence wait」2025-04-15、「Handle wl_buffer.release for syncobj buffers」2026-11-10）。沒有開關：綁不綁只看 kernel 的版本（`MinSupportedKernelForLinuxDrmSyncobj`）。註解和變更的標題都沒有提到 `surface_exists`：Chromium 的 Browser 不在這些 surface 上用 EGL 或 Vulkan 的 WSI，這個錯誤是 machopo 的 5c（退回 thread 模式時 wgpu 在同一個 subsurface 上建 surface）才有的。Chromium 的 issue tracker 和搜尋沒有拿到【沒讀】。
- **為什麼要 explicit sync**：Chromium 自己的變更說明沒有寫理由（讀了「linux_drm_syncobj_v1」Part 1、Part 6、加開關和拿掉開關的四則，都只寫做了什麼；引用的 issue 367623923 要登入，沒讀到）。順序是新的在前：syncobj（kernel 6.11 以上、compositor 有協定），再來 `kDMAFence`（kernel 6.0 以上），最後 implicit。2026-11-10 的「Handle wl_buffer.release for syncobj buffers」修的是驅動沒有 native fence 時退回去的那條路「the window stopped updating after a few frames」。KWin 的開發者 Xaver Hugl 的說明（2024-04-05，`zamundaaa.github.io` 的「Explicit sync」）：NVIDIA 的專有驅動「doesn't support implicit sync at all」，在 Wayland 上造成「significant flickering and frame pacing issues」；implicit sync 會讓程式「accidentally and unknowingly synchronize to GPU commands」；效能的好處「are _minor_」；compositor 拿到還沒畫完的 buffer 而掉 frame 的問題，近兩年大多數 compositor 已經用 kernel 的 implicit 和 explicit 之間的轉換解決了（mutter 就是上面讀到的那樣）。舊的 `zwp_linux_explicit_synchronization_v1` 要先送出 GPU 的工作才有 fence，新的不用（Chromium 在 2025-06 把舊的標成 deprecated）。協定的 XML 的著作權有「2016 The Chromium Authors」，是從舊的那份來的【推論】。
- **release 那一側的差別**：沒有 explicit sync 時，`wl_buffer.release` 之後 compositor 的 GPU 可能還在讀，下一次寫之前要等 dmabuf 上的讀的 fence（6b 的原型這樣做，這台每個 frame 都有，是 Mesa 的 GL 掛的）。compositor 用的 GPU 驅動不掛 implicit 的 fence 時，這裡等不到東西【推論；NVIDIA 的驅動掛不掛沒查】；explicit sync 的 release 的點由 compositor 在讀完時 signal，不靠驅動。

**6d 的第 (2) 題時讀的**（2026-12-21，Chromium 的 main：`ui/ozone/platform/wayland/host/wayland_zwp_linux_dmabuf.cc`、`wayland_buffer_manager_host.cc`、`ozone_platform_wayland.cc`）：

- 綁 `zwp_linux_dmabuf_v1` 最多到 v4，只用 `get_default_feedback`，沒有 `get_surface_feedback`；v3 的 `format`、`modifier` 事件也收。feedback 讀 `main_device`（`drmGetDeviceFromDevId` 找到它的 render node）、format table（mmap）、每個 tranche 的 `target_device` 和格式；只收 `target_device` 是 main device 的 tranche；tranche 的 `scanout` 旗標沒讀（`NOTIMPLEMENTED_LOG_ONCE`）。收到 `done` 就放掉 feedback 的物件，之後 compositor 再送的不管。
- 這三個檔案裡 GPU process 的卡是它自己找的（`DrmRenderNodePathFinder`），不是 Browser 給的；`--render-node-override` 是給人指定的開關，指定的卡和 main device 不同時 Browser 只收 LINEAR（註解：「Only linear buffers are portable between devices」）。上面的表寫的「Browser 從 main_device 找到 render node、放在 `--render-node-override` 給 GPU process」這次沒有讀到 Browser 加這個開關的地方，第 6 階段開始時讀的 `content/browser/gpu/` 這次沒有重讀【沒讀】。`ozone_platform_wayland.cc` 的註解說 compositor 給的那張卡同時用來合成和解碼，避免分在兩張卡上。
- 格式的表在 GPU service 起來之後送給 GPU process 一次，之後不再送；Browser 收到 buffer 時驗 plane 的數目、stride、fourcc，不驗 modifier 在不在表裡。

**6d 的第 (3) 題時讀的**（2026-12-21，GitHub 上的 main；協定是 `wayland-protocols` 0.32.13 帶的 `linux-dmabuf-v1.xml`）：

- **三家都用 `create_immed`**：Chromium（`wayland_zwp_linux_dmabuf.cc` 的 `CreateBuffer`：協定 v2 以上用 `create_immed`，v1 才用非同步的 `create`，失敗時 callback 拿到空的 buffer）、WebKit（`WPEViewWayland.cpp` 的 `createWaylandBufferFromDMABuf`，空的時候回錯誤）、Firefox（`DMABufSurface.cpp` 的 `CreateWlBuffer`【只拿到摘要，沒有逐字讀到】）。都沒有寫為什麼。
- **mutter 和 wlroots 匯入失敗時**（`meta-wayland-dma-buf.c` 的 `buffer_params_create_common`、wlroots 的 `types/wlr_linux_dmabuf_v1.c` 的 `params_create_common`，後者讀的是 GitHub 的鏡像）：`create` 是 `failed` 事件，`create_immed` 是致命的 `INVALID_WL_BUFFER`（wlroots 的註解說是故意的）。
- **兩種請求都致命的**：mutter：plane 的號碼超過 4、同一個 plane 設兩次、plane 之間的 modifier 不同、沒有 plane、plane 有缺、不認得的 flags；沒有驗寬高、offset、stride。wlroots 多驗：寬或高小於 1、offset + stride 溢位、`lseek` 問得到大小時 offset 超過大小、offset + stride 超過大小或 stride 是 0、第一個 plane 的 offset + stride × 高超過大小（後面的 plane 可能是 subsampled 的，不驗）；`lseek` 失敗就跳過。兩個都不看 fd 是不是 dmabuf。協定另外寫 v4 起 modifier 沒列過是 `invalid_format`。

**6d 開始實作時讀的：Browser 由哪條 thread 對 compositor 發 frame 的請求**（2026-12-21，GitHub 上的 main）：

- **Chromium**：`ui/ozone/platform/wayland/host/wayland_buffer_manager_host.cc` 的 `CommitOverlays`、`CreateDmabufBasedBuffer`、`DestroyBuffer`、`OnSubmission`、`OnPresentation` 都 `CHECK(base::CurrentUIThread::IsSet(), base::NotFatalUntil::M163)`，沒有 PostTask；receiver 在 `WaylandBufferManagerConnector::OnGpuServiceLaunched`（`DCHECK_CALLED_ON_VALID_THREAD(ui_thread_checker_)`）裡綁。`wayland_frame_manager.cc`：`RecordFrame` 只排隊；`PlayBackFrame` 裡 `AttachBuffer`、subsurface `Commit(false)`、根 surface `Commit(true)`；它自己沒有 thread 的檢查（在 UI thread 是從呼叫它的那一層推的）。commit 之前不在 CPU 上等 GPU 的 fence（acquire 的 fence 交給 surface，release 的合併後在 `OnSubmission` 回給 GPU process）；上一個 frame 的 frame callback 還沒回來時不 commit 下一個（`WaitForFrameCallback`，`kFrameCallbackTimeoutMs = 50`）。讀到的部分沒有說為什麼在 UI thread。`wayland_event_watcher` 的檔案這次拿不到（404），事件在哪條 thread 讀沒查到。
- **WebKit**：`Source/WebKit/UIProcess/gtk/AcceleratedBackingStore.cpp` 的 `frame` 收到 buffer 之後等 rendering 的 fence（`m_fenceMonitor`），好了 `gtk_widget_queue_draw`，GTK 畫的時候 `snapshot` 裡 `gtk_snapshot_append_texture`、之後 `frameDone`。訊息在哪條 thread 分派、GTK 在哪條 thread 畫，這個檔案沒寫。
- **Firefox**：`modules/libpref/init/StaticPrefList.yaml` 的 `layers.gpu-process.enabled` 在 Windows、Android、macOS 是 `true`，其他（含 Linux）是 `false`；`gfxPlatformGtk.cpp` 寫 Wayland 上 GPU process 要 WebRender 的 native compositor 才開。`widget/gtk/NativeLayerWayland.cpp` 這次拿不到。

### child 往 host 交 fd

6c 開始時（2026-12-21）讀 GitHub 上三家的 main。現在的 `ipc` 只有一種權限：能附 handle 的一端（host）也是建 region 的一端，child 什麼 handle 都交不過來（`crates/ipc/soundness.md` 的 G3、I4）。

| | Chromium（mojo） | Firefox | WebKit |
| --- | --- | --- | --- |
| Linux 上 child 能不能交 fd 給 parent | 能【`channel_posix.cc` 收和送是同一個 class，沒看到分方向的檢查；Linux 實際用的 `channel_linux.cc` 和收 fd 的 `socket_utils_posix.cc` 沒讀】 | 能（`ipc_channel_posix.cc`，兩個方向同一套程式） | 能（`Platform/IPC/unix/ConnectionUnix.cpp`，同一個 `Connection`） |
| 收的一端檢查什麼 | 一則訊息的上限沒讀到（`kMaxSendmsgHandles` 的定義不在讀的檔案裡）；fd 還沒到齊時等（`kMissingHandles`） | 一則訊息最多 `MAX_DESCRIPTORS_PER_MESSAGE` 個，超過、fd 不夠、`MSG_CTRUNC` 都關掉通道；`MSG_CMSG_CLOEXEC`；fd 表滿了當成「rogue renderer」關掉通道。不看 fd 是什麼 | 一則訊息最多 254 個；`MSG_CTRUNC` 當成讀失敗；收到後設 close-on-exec。不看 fd 是什麼 |
| 每條通道有沒有自己的權限 | 沒看到 | 沒有 | 沒有 |
| Windows | 沒讀懂（`channel_win.cc` 說 ipcz 把 handle 寫成訊息的資料） | parent 用 `PROCESS_DUP_HANDLE` 開 child，把 handle 從 child 複製出來（`DUPLICATE_CLOSE_SOURCE`），再照白名單過濾種類（file、section、event……），pseudo handle 不收 | 沒讀 |

所以三家都讓任何 child 交任何 fd，型別由用它的程式管。`pidfd_getfd`（6b 的原型用的）的限制讀的是 man page：要通過 `PTRACE_MODE_ATTACH_REALCREDS` 的檢查，對方不是 dumpable（`PR_SET_DUMPABLE` 是 0）時要 `CAP_SYS_PTRACE`，Yama 和其他 LSM 也可以擋。

### Windows 的交畫面

第 7 階段開始時（2026-12-22）讀 GitHub 上 Chromium 和 Firefox 的 main、Microsoft Learn 的文件、wgpu 30.0.1 的原始碼。7b 的原型做完時在這一節後面補答案。

**DirectComposition 的 target 只能建在自己 process 的視窗上**：`IDCompositionDevice::CreateTargetForHwnd` 和 `IDCompositionDesktopDevice::CreateTargetForHwnd` 的 Remarks 都寫視窗要屬於呼叫的 process，別的 process 的回 `DCOMPOSITION_ERROR_ACCESS_DENIED`（Chromium 的 `ui/gl/dc_layer_tree.cc` 的註解也這樣寫）。所以 GPU process 不能在 Browser 的視窗上建現在 thread 模式用的那棵樹（`viz_platform` 的 `WindowsDCompPresenter`）。

| | A：GPU process 的子視窗 | B：composition surface 的 handle |
| --- | --- | --- |
| 做法 | GPU process 在自己的一條 thread 上建子視窗、在它上面建 target 和樹；Browser 驗過視窗是那個 GPU process 的之後 `SetParent` 到自己的視窗下 | Browser 留著自己視窗上的 target 和樹；`DCompositionCreateSurfaceHandle` 建一個 handle、複製進 GPU process，自己用 `IDCompositionDevice::CreateSurfaceFromHandle` 設成 visual 的內容；GPU process 用 `IDXGIFactoryMedia::CreateSwapChainForCompositionSurfaceHandle` 在 handle 上建 swap chain |
| Chromium | 主畫面走這條。`ui/gl/child_window_win.cc`：GPU process 的 `ChildWindowThread`（「Window owner thread」，有 UI 的 message pump）建一個隱藏、disabled 的 popup 當一開始的 parent，再建子視窗（`WS_CHILDWINDOW \| WS_DISABLED \| WS_VISIBLE`，`WS_EX_NOPARENTNOTIFY \| WS_EX_LAYERED \| WS_EX_TRANSPARENT \| WS_EX_NOREDIRECTIONBITMAP`，視窗程序是 `DefWindowProc`）；`.h` 的註解說畫的視窗要屬於正在畫的 process。`components/viz/host/gpu_host_impl.cc` 的 `AddChildWindow` 交給 `ui/gfx/win/rendering_window_manager.cc` 的 `RegisterChild`：在 Browser 的 UI thread 上，parent 要登記過，`GetWindowThreadProcessId` 要等於 GPU process 的 pid（不是就不掛），再 `SetParent`、`SetWindowPos(HWND_BOTTOM)`。改大小是 GPU process 自己 `SetWindowPos` 子視窗（`DCompPresenter::Resize`） | 主畫面不走這條，video 用。一般的 video：`ui/gl/swap_chain_presenter.cc` 建 handle、swap chain 和 visual 都在 GPU process 裡。受保護的 video 的 handle 會過 process：`MediaFoundationService`（utility process，關在 LPAC 裡；`media/mojo/mojom/renderer_extensions.mojom`）的 `MediaFoundationRenderer` 從 `IMFMediaEngineEx::GetVideoSwapchainHandle` 拿到 handle，縮成 `GENERIC_READ \| GENERIC_EXECUTE` 再交出去，GPU process 用 `CreateSurfaceFromHandle` 掛進自己的樹（`gl::DCOMPSurfaceRegistry`、`gpu/ipc/service/dcomp_texture_win.cc`、`SwapChainPresenter`） |
| Firefox | 也是子視窗、disabled、同樣的 extended style（`widget/windows/WinCompositorWindowThread.cpp`，有自己的 thread）；`SetParent` 由 UI process 做（`CompositorWidgetChild::RecvUpdateCompositorWnd`）；target 建在這個視窗上（`gfx/webrender_bindings/DCLayerTree.cpp`）。子視窗在哪個 process 建沒有直接讀到【推論：GPU process，否則 target 建不起來】 | 沒看到 |
| wgpu 30.0.1 | `SurfaceTargetUnsafe::CompositionVisual`（現在 thread 模式用的） | `SurfaceTargetUnsafe::SurfaceHandle`，wgpu-hal 的 DX12 照它呼叫 `CreateSwapChainForCompositionSurfaceHandle`：不用碰 wgpu-hal |
| GPU process 要什麼 | 視窗和 message pump（user32、win32k），job 不能擋別的 process 的視窗 handle | 一個 Browser 交過來的 handle（`ipc` 現有的 host 往 child） |
| 輸入 | 子視窗 disabled 加 `WS_EX_LAYERED \| WS_EX_TRANSPARENT`，輸入落到 parent（Chromium 的註解）；跨 process 的 `SetParent` 之後兩邊的視窗互相送訊息 | Browser 的視窗照舊，沒有別人的視窗 |
| 退回 thread 模式 | 拆掉子視窗，在 Browser 的視窗上重建 target 和樹 | 樹一直在 Browser，visual 的內容換成 Browser 自己的 swap chain |
| 之後的 L（多層的 OS layer） | GPU process 自己改樹；texture 可以直接當 layer（`IDCompositionTexture`，Chromium 有這條路） | 每一層一個 surface 的 handle，和內容那一層同一條路；位置、裁切、順序要送給 Browser 改（Wayland 的 subsurface 也要）；texture 直接當 layer 要呼叫的 process 有那個 texture 的 D3D device（`CreateCompositionTexture` 收的就是 D3D 的 texture），所以要 Browser 也載入 GPU 的驅動 |
| 開始時不知道的（答案在下面） | 改大小時邊緣露出什麼（parent 沒有 redirection bitmap）；兩個 process 的 DPI awareness 要一樣（`SetParent` 的文件） | 主畫面這樣畫時的改大小、延遲；GPU process 重開後同一個 handle 能不能再建 swap chain；只有 CPU 的 adapter（WARP）行不行（文件說不支援 `D3D_DRIVER_TYPE_REFERENCE` 這類軟體的驅動） |

**B 的 swap chain 過 process 是文件寫明的用法**（2026-12-22，7b 開始前讀的）：`DCompositionCreateSurfaceHandle` 的 `desiredAccess` 寫著「except when duplicating a surface in another process」；`ISwapChainPanelNative2::SetSwapChainHandle` 的說明就是一個 process 建 swap chain、另一個 process 的 XAML 顯示它（VoIP 的 app 的兩個 process），範例用的正是 `DCompositionCreateSurfaceHandle` 加 `CreateSwapChainForCompositionSurfaceHandle`。加上上表 Chromium 的 `MediaFoundationService`，畫的那個 process 可以關在 LPAC 裡。沒有先例的只剩「整個視窗的畫面這樣畫」。

**B 的原型的答案（2026-12-22，7b）**：Windows 11 Home build 26300、Radeon RX 7900 XTX、144 Hz、scale 1.5。`prototype/windows.patch` 和 `windows.py`，數字在 `progress.md` 的「Windows 的交畫面的原型」。

1. **顯示得出來，和 thread 模式一樣**。Browser 建兩個 surface 的 handle（內容、1×1 的底色），掛在和 thread 模式同一棵樹的兩個 visual 上；GPU process 在上面用 `SurfaceTargetUnsafe::SurfaceHandle` 建 swap chain，之後 present 直接到 DWM，Browser 不用 commit。只有 Browser 有視窗：GPU process 一個都沒有，視窗也沒有子視窗，所以輸入照舊。
2. **延遲、CPU、改大小和 thread 模式分不出來**。CPU 只是從 Browser 搬到 GPU process。
3. **一個 handle 上同時只能有一個 swap chain，GPU process 死了也不會放掉**：新的 GPU process 在同一個 handle 上建會是 `DXGI_ERROR_ALREADY_EXISTS`（`0x887A0036`）。所以每個 GPU process 要有自己的一對 handle。沒有試先把舊的從樹上拿下來能不能再用【推論：handle 還被樹拿著，舊的 swap chain 就還綁在上面】，新建一對很便宜，不需要。
4. **換上新的那一對要等它畫好第一個 frame**。GPU process 死了之後螢幕留著它最後畫的 frame；一重開就換，視窗會黑約 0.4 秒；等新的那個說「畫好了」再換，舊畫面留到約 0.57 秒，換上後的第一個 frame 裡網頁還是白的約 10 ms（WARP 上約 0.5 秒），再來就是完整的。那是重開的 Viz 還沒拿到網頁的 frame 時先畫了 UI，和怎麼交畫面無關。
5. **在同一個 process 裡重建 device，同一個 handle 可以再用**：`WindowsDCompPresenter::prepare_for_device_lost` 先放掉舊的 swap chain 就行。中間螢幕留著舊畫面；thread 模式這時會拿下 visual 的內容，黑約 0.1 秒。
6. **WARP 可以**：畫得出來，重開、重建 device 也都行，速度和 thread 模式的 WARP 一樣慢。
7. **VSync 兩種來源都行，量不出差別**：GPU process 自己建（`DCompositionWaitForCompositorClock` 不用視窗）和 Browser 轉送，tick 到 Viz 的時間 p50 差約 10 到 30 µs，畫面的間隔、延遲和 CPU 一樣。選哪一種在 7c 定。

**A 的原型的答案（2026-12-22，7b）**：照 Chromium 的 `child_window_win.cc`，和 B 同一個 patch、同一個執行檔，用環境變數切換。

1. **顯示得出來，延遲、CPU、改大小和 B、thread 模式分不出來**，WARP 也一樣。放大視窗時新露出來的邊也一樣是底色，子視窗跟著改大小或一直比螢幕大都行。
2. **執行檔要有宣告支援 Windows 8 以後的 manifest**：子視窗要 `WS_EX_LAYERED` 才行，沒有宣告時 `CreateWindowExW` 回 NULL、不設錯誤碼。`machopo.exe` 現在沒有 manifest。
3. **輸入落在 Browser 的視窗**：`WindowFromPoint` 回的是 Browser 的。
4. **GPU process 整個停住時，Browser 的視窗照樣動得了**：把 GPU process 暫停，Browser 的視窗回訊息、移動、改大小都和平常一樣快，B 也是；關 machopo 都是等 2 秒後結束 GPU process。
5. **GPU process 死了，子視窗跟著沒有了**：視窗的內容立刻變黑，到新的 GPU process 畫好第一個 frame（約 0.56 秒）為止。這是量得到的差別裡最大的一個，B 這時留著舊畫面。在 Browser 的視窗上另外放一層底色可以把黑的換成底色【沒試】，留不住舊畫面。

**會動的第二層和網頁對不對得齊**（L 要的；三種做法都量）：網頁的 frame 裡畫一個標記，第二層的 swap chain 每個 frame 移到同一個位置，從螢幕上量差多少。機器閒著時三種都固定差一個 frame（99.9% 的時候，第二層先到）；機器很忙時三種都在差 0 和差 1 個 frame 之間跳，比例差不多。所以對不齊是因為 swap chain 的 present 和樹的 commit 是兩件事，和樹在哪個 process 無關：thread 模式和 A 也一樣，B 沒有比較差。要對得齊，內容和位置要在同一個 commit 裡送出，在 Windows 上就是 texture 直接當 layer 那條路【推論，沒試】。

沒有試的：用滑鼠真的拖視窗的邊（量的是 `Browser.setWindowBounds` 一步一步改）；多螢幕、不同的更新率；退回 thread 模式（樹已經在 Browser，一個視窗的同一層只能有一個 target，所以 presenter 要接手現有的樹，不能再建一棵）；GPU process 在 sandbox 裡（7d）。原型裡 handle 是 GPU process 用 `OpenProcess` 加 `DuplicateHandle` 從 Browser 拿的，正式做時由 Browser 經過 `ipc` 交。

### Windows 的 GPU process 的 sandbox

2026-12-22 讀 GitHub 上 Chromium 和 Firefox 的 main。

| | Chromium | Firefox（`security.sandbox.gpu.level` 是 2，Windows 的預設） | machopo（已決定的事項第 94 到 97 條） |
| --- | --- | --- | --- |
| 在哪裡 | `gpu_process_host.cc` 的 `GpuSandboxedProcessLauncherDelegate`、`sandbox/policy/win/sandbox_win.cc` | `sandboxBroker.cpp` 的 `SetSecurityLevelForGPUProcess` | `shell` 的 `gpu_sandbox`、`sunaba` |
| token | `USER_RESTRICTED_SAME_ACCESS` 到 `USER_LIMITED`（只剩給 Users、Everyone、Restricted、這次登入的） | 一樣 | 一樣開始，到 lockdown（只剩給 null SID 的，也就是沒有） |
| AppContainer | 沒有（舊版有過實驗的開關 `kGpuAppContainer`，預設關著，只從搜尋結果看到，為什麼拿掉沒有查到） | 沒有 | 有，沒有 capability |
| integrity | Low（桌面不給 Low 時啟動後才降） | Low | Low，建好 device 之後 Untrusted |
| job 的 UI 限制 | 放行 `SYSTEMPARAMETERS`、`DESKTOP`、`EXITWINDOWS`、`DISPLAYSETTINGS`；記憶體上限 1 TB | 再放行 `HANDLES`、`GLOBALATOMS` | 全部限制，沒有記憶體上限 |
| win32k、desktop | 放行；使用者的 desktop | 一樣 | 一樣 |
| 只載入微軟簽的 DLL | 降的時候才開（`SetDelayedProcessMitigations` 的 `FORCE_MS_SIGNED_BINS`；`--allow-third-party-modules` 時不開） | 不開 | 從啟動就開 |
| 什麼時候降 | GL 的 display 和 offscreen surface 建好之後（`gpu_init.cc` 的 `InitializeAndStartSandbox`、`gpu_main.cc` 的 `StartSandboxWindows`），DirectComposition 的 device 在那之後 | 沒有讀 | device 和視窗的 presenter 建好之後 |
| shader 快取 | 由 Browser 給的檔案【推論：`PersistentCacheSandboxedFileFactory` 的名字】 | 放行 profile 的 `shader-cache` 和 Intel 的快取目錄 | 從頭到尾都不開（AppContainer 開不了使用者的檔案） |

Chromium 的註解：到 `USER_LIMITED` 為止，再緊一級（`USER_RESTRICTED`）DirectX 和 OpenGL 都會壞。

**開始前的試驗**（`prototype/windows-gpu-sandbox/`，Windows 11 Home build 26300、RX 7900 XTX、driver 32.0.32031.5009）：一個小程式照 `sunaba` 的 policy 啟動自己，用 wgpu 的 DX12 做 GPU process 會做的事。不是 machopo，沒有它的 thread、通道和 watchdog。

1. renderer 的 policy 加 win32k，建好 device、畫了幾個 frame 之後降：之後編新的 pipeline、畫、讀回來、swap chain 改大小、在另一個 handle 上建 swap chain 都行，AMD 和 WARP 都是。同一個 process 裡再建一個 device 也行（驅動的 DLL 已經載入了）。
2. 降了之後讀不到 `C:\Windows\win.ini` 和自己旁邊的檔案，寫不進暫存目錄，socket 用不了（Winsock 載入不了）。
3. 先降再建 device：找不到 GPU，連 WARP 都沒有。不放行 win32k：process 起不來（`0xC0000142`）。
4. 只載入微軟簽的 DLL 時一樣，載入的 DLL 和不擋時逐個相同（這台沒有別的軟體塞 DLL）。`amdxc64.dll` 檔案裡的簽章是 AMD 的，catalog 的是 Microsoft Windows Hardware Compatibility Publisher。
5. 在別的 thread 上建 device：找不到 GPU，因為一開始的 token 只在第一條 thread 上。那條 thread 自己 `OpenThreadToken` 被拒；啟動它的 process 把 token 的 handle 複製過去、別的 thread `SetThreadToken` 之後就行。
6. 建 device 的時間：在 sandbox 裡 162 到 178 ms，沒有 policy 時約 590 到 640 ms，為什麼沒有查。
7. 降了之後拿著別的 process 的 `PROCESS_DUP_HANDLE` 照樣放得進 section，也照樣換得到它的全部權限（第 96 條）。
8. 降了之後才第一次用 `DCompositionWaitForCompositorClock`：`dcomp.dll` 載入不了。VSync 在 Browser（第 90 條），所以沒有影響。

## VSync

| | 留在 Browser | GPU process 自己建 |
| --- | --- | --- |
| 做法 | Browser 照現在從視窗建，每個 tick 寫一則給 GPU process（VSync 的 thread 可以直接送，`Link` 任何 thread 都能送） | Browser 告訴 GPU process 視窗在哪個螢幕，GPU process 從螢幕的編號建 |
| macOS | 現有的 `CADisplayLink`（從 `NSView` 建）不動 | 沒有 `NSView`：公開的只有 `CVDisplayLink`（macOS 15 起 deprecated）；`CADisplayLink` 要私有的 `SLSGetDisplayLink`；`NSScreen` 的 `displayLinkWithTarget:selector:`（macOS 14）在沒有 `NSApplication` 的 process 裡能不能用沒查 |
| 代價 | 每個 frame 多一則訊息、多一次 process 的切換，tick 的時間多一段抖動；`BeginFrame` 不要時要告訴 Browser 停 | 視窗換螢幕時 Browser 要說；兩個 process 都要知道螢幕 |

Chromium（2026-12-20 讀 main 的 `ui/display/mac/display_link_mac.mm`、`ca_display_link_mac.mm`、`ui/display/display_features.cc`）：VSync 在 GPU process 裡，Viz 的 `ExternalBeginFrameSourceMac` 用 Browser 給的螢幕編號（`CGDirectDisplayID`）建，預設是 `CVDisplayLink`。兩個實驗預設都關著：`kCADisplayLinkInGpu`（GPU process 用 SkyLight 私有的 `SLSGetDisplayLink` 從螢幕編號建 `CADisplayLink`，註解說這樣不用 `NSApplication`、`NSScreen`、`NSView`；要 WindowServer 的事件在跑，不然退回計時器；預設要 macOS 15 以上）和 `kCADisplayLinkInBrowser`（`ExternalDisplayLinkMac`：Browser 的 `CADisplayLink` 每個 tick 送給 GPU process，就是上表的「留在 Browser」）。

另外兩家（2026-12-20 讀 main）都是留在 Browser、每個 tick 送一則（Browser 是擁有視窗、處理輸入的那個 process：Firefox 叫 parent process，WebKit 叫 UI process）：

- **Firefox**（`gfx/thebes/gfxPlatformMac.cpp`、`gfx/ipc/VsyncBridgeChild.cpp`、`modules/libpref/init/StaticPrefList.yaml`）：macOS 上預設開 GPU process（`layers.gpu-process.enabled`）。VSync 是 parent process 的 `CVDisplayLink`（`CVDisplayLinkCreateWithActiveCGDisplays`），VSync 的 thread 把每個 tick 丟到 VSync 的 IO thread，經過 `PVsyncBridge` 送 `NotifyVsync` 給 GPU process，每個視窗一份。
- **WebKit**（`Source/WebKit/UIProcess/mac/DisplayLinkMac.cpp`、`UIProcess/DisplayLink.cpp`、`UIProcess/DisplayLinkProcessProxyClient.cpp`）：UI process（Safari 的 app 本身）每個螢幕一個 `CVDisplayLink`（`CVDisplayLinkCreateWithCGDisplay`），每個 tick 送 `DisplayDidRefresh` 給有人要的 web process（WebKit 的 web process 自己畫 layer），沒人要時不送。

三家的預設都是 `CVDisplayLink`。三家都在沒有東西要畫時停：machopo 現在也是（Viz 沒有 client 要 BeginFrame、也沒有等著的 surface 時 `set_active(false)`，display link 暫停）。量過的一則小訊息：控制通道上來回約 4.2 µs（RFC 0004），到 renderer 單程約 2.7 µs（RFC 0247）。沒有平台視窗的模式是軟體的計時器，直接在 GPU process 裡建，第 1 階段就這樣。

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
| 畫面交給視窗，每個平台各選一種 | 3（macOS）、6d（Wayland）、7c（Windows） |
| thread 模式交畫面走哪一條 | 3（macOS：照舊，`README.md` 的已決定的事項第 28 條）、7c（Windows：兩種模式同一條，第 92 條） |
| GPU process 往 Browser 交 OS 的 handle | 6c（Linux；macOS 走 A、不用 fence：`README.md` 的已決定的事項第 25、26 條；Windows 是 Browser 往 GPU process 交） |
| wgpu-hal 用在哪裡、`unsafe` 放哪個 crate | 6d（Linux 的 `viz_platform`；另外兩個平台不用） |
| VSync | 3、6d、7c |
| sandbox | 4（macOS）、6e（Linux）、7d（Windows） |
| 重開的規則、卡住怎麼偵測 | 5 |
| renderer 怎麼重新連上 | 2（拿到通道）、5（重開之後） |
| frame 的檢查搬到 GPU process；Browser 還要不要看 | 2 |
| Browser 自己的 UI 的 tile 怎麼過去 | 1 |
| 整個 process 一個 device 的假設 | 1 |

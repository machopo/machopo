# RFC 0247：Viz 的邊界能過 process

- 開始日期：2026-12-19
- 狀態：🚧 已排程：2026-12-19（已決定的事項第 1 到 5 條）
- 細節：`details.md`
- 進度和驗收：`progress.md`

## 摘要

[RFC 0245](../0245-gpu-process-roadmap/README.md) 路線圖的 G1。Viz 還在 Browser 的 process 裡，行為不變；改的是 Browser 和 Viz 之間的介面：現在有七個 closure 放在訊息裡、一個共用的物件、一個 Browser 直接讀的 global，這些過不了 process。這份把它們改成資料：給 Browser 的是帶編號的訊息和回答，Browser 這一側的 host 在 UI thread 上照編號分送；給 client 的經過登記時交給 Viz 的端點送出，Browser 自己的 UI 的 compositor 和 renderer 的走同一條路；啟動 child 的型別不再是 renderer 專用；啟動 Viz 的地方變成一個「thread 或 process」的 launcher，先只有 thread。

做完之後，GPU process 那一份（G2）要做的是把同樣的訊息接到通道上，不用再找哪裡過不了。

Viz 往外的訊息怎麼表示和分送、截圖的像素怎麼回來、哪些這一份做、child 的種類放在哪裡、thread 模式下訊息不序列化已確認（已決定的事項第 1 到 5 條）；第 1 階段開始時定了 host 的形狀（第 6 條，第 1 條和第 3 條跟著改）和「第一次 activation」由誰判斷（第 7 條），做的時候定了 sink 不另外放表（第 8 條，第 6 條跟著改）；第 2 階段開始時定了截圖的 callback 在 UI thread 上做完（第 9 條）、device 換了新的時 Viz 經過每個 sink 的端點直接告訴 client（第 10 條，第 1 條和第 3 條跟著改）。

## 動機

現況（`details.md` 的「現在 Browser 和 Viz 之間有什麼」，從程式列出來的）：

- `VizMsg::RegisterFrameSinkId` 帶一個 `BeginFrameObserver`，裡面是六個 closure（`BeginFrame`、像素還回來、context lost、壞訊息、第一個 frame、frame token）；`DisplayMsg::RequestCopyOfOutput` 帶一個 `CopyOutputRequest`，裡面是一個 closure。都標了 `serde(skip)`，理由寫的是 Viz 留在 Browser 的 process。
- 啟動 Viz 時交進去一個 hit test 的 closure；`WgpuRenderer` 上另外掛一個「畫不了」的 closure。
- Browser 和 Viz 共用一個 `Arc<GpuSharedImages>`（當成 `ContextProvider`），Browser 在上面註冊 context lost 的 observer，Viz 的 thread 直接呼叫。
- automation 的 `SystemInfo.getInfo` 直接讀 `viz::gpu_context::adapter_info()` 這個 global。
- 啟動 child 的型別（`RendererProcess`、`RendererLauncher`、`ChildInit`）和 `--type=renderer` 是 renderer 專用的；`shell` 的 `main` 裡是兩個 `if`。
- Viz 是 `BrowserWindow` 直接呼叫 `viz::spawn_viz_compositor_thread_with_vsync` 開的。

目標：

1. `VizMsg` 和 Viz 往外說的每一件事都是能序列化的值：`protocol` 裡 Browser 和 Viz 之間不再有 `serde(skip)`、closure、trait object，只剩登記時交給 Viz 的 client 的端點（GPU process 那一份換成 channel end）。
2. Viz 告訴 Browser 的事從一個入口進來，在 UI thread 上照編號分送；入口照「不信任送來的號碼」寫（不認得的丟掉、不 panic）。
3. Browser 自己的 UI 的 compositor 和 renderer 的 compositor 走同一條路。
4. 啟動 child 的程式分成通用的和 renderer 的；child 的執行檔照種類分派。
5. Viz 由一個 launcher 啟動，Browser 其他地方不知道它是 thread。
6. 視窗、沒有視窗的模式、headless、`--single-process` 的行為都不變。

**不在範圍內**（都是 GPU process 那一份的，`details.md` 的「選項的比較」第 3 項）：

- GPU process 本身、`--type=gpu`、sandbox、通道、重開。
- presenter、視窗的 surface、`make_surface`、整個 process 的 wgpu instance（「畫面交給視窗」）；VSync 的物件。
- renderer 直連 Viz：這一份裡 Viz 給 client 的訊息經過 Browser 給的端點，寫進 Browser 和 renderer 之間的通道。
- headless 的 process 模式。

要解決的 `docs/limitations.md` 裡的限制：無（行為不變）。

## 設計概要

給之後改這部分程式的人。

- **Browser 給 Viz**：還是 `VizMsg`。登記一個 sink 給編號、它屬於哪個 process，和這個 sink 的 client 的端點；要截圖只給一個 request 的號碼。
- **Viz 給外面**：分兩類，照 Chromium 的兩個介面。給送 frame 的 client 的（`BeginFrame`、像素還回來、context lost：device 換了新的，或那個 process 的記憶體不夠）是資料，經過那個 sink 的端點送出；給 Browser 的（第一個 frame、frame token、hit test 的資料、截圖的結果、壞訊息、畫不了、GPU 的資訊）是帶 `FrameSinkId` 或 request 的號碼的訊息，經過啟動時拿到的一條路送到 Browser 的 UI thread。
- **client 的端點**：Viz 拿著，照現在的擁有方式：`VizCompositorThread` 的表裡一個 sink 一個，`CrGpuMain` 在工作裡拿一份複製。這一份裡它是同一個 process 的物件（包著 renderer 的 compositor 的 `CompositorSender`，或 Browser 自己的 UI 的 handler），GPU process 那一份換成通往 renderer 的 channel end。
- **Browser 的 host**：在 UI thread 上，只有 UI thread 碰。給 Browser 的訊息照 sink 的號碼算出是哪個分頁的（分頁的 sink 照分頁的號碼配），交給分頁，分頁自己看那個 sink 還是不是它的；sink 不另外記一份（已決定的事項第 8 條）。要截圖時把 callback 留在表裡、拿到號碼，回答到了照號碼找到 callback（第 2 階段）。context lost 不經過這裡（第 10 條）。
- **同一個 process 時**訊息照舊是搬的；給 client 的不分送，和現在的 closure 一樣在 Viz 的 thread 上直接寫進通道；給 Browser 的本來就丟到 UI thread，在那裡查表。沒有新的鎖、複製或 thread 的切換。
- **啟動**：`shell` 給 Browser 一個 GPU 的 launcher（現在只有「同一個 process 的 thread」一種），就像它給 renderer 的 launcher。

例子：分頁的 renderer 要 `BeginFrame`。現在是 Viz 呼叫登記時拿到的 closure，closure 把 `CompositorMsg::BeginFrame` 寫進那個 renderer 的通道。之後是 Viz 把 `OnBeginFrame(args)` 這個值交給那個 sink 的端點，端點寫進同一條通道。GPU process 做完之後，端點是 GPU process 和 renderer 之間的通道，這一則不經過 Browser。

## 詳細設計

型別的名字是暫定的，實作時照周圍的程式定。

### 訊息（`protocol::viz`）

- `VizMsg::RegisterFrameSinkId(FrameSinkId, ChildProcessId, client 的端點)`：端點取代 `BeginFrameObserver`，只有一個方法：送一則給 client 的訊息。
- `DisplayMsg::RequestCopyOfOutput(CopyOutputRequestId)`：`CopyOutputRequest` 剩一個號碼，Browser 編的。
- 給 client 的（Chromium 的 `mojom::CompositorFrameSinkClient`）：`OnBeginFrame(BeginFrameArgs)`、`SharedImagePixelsReturned(Mailbox)`、`ContextLost`。
- 給 Browser 的（Chromium 的 `mojom::FrameSinkManagerClient`、`CopyOutputResultSender`，加上 GPU 這一端的狀態）：
  - `FirstSurfaceActivation(FrameSinkId)`、`FrameTokenChanged(FrameSinkId, u64, LocalSurfaceId)`。
  - `AggregatedHitTestRegionListUpdated(清單)`。
  - `CopyOutputResult(CopyOutputRequestId, Option<CopyOutputResult>)`；`CopyOutputResult` 的像素是 `BigBuffer`。
  - `BadMessage(FrameSinkId)`、`GpuFailed(字串)`、`GpuInfo(…)`（`SystemInfo.getInfo` 要的那幾欄）。`BadMessage` 不帶原因：現在只有一種（那個 sink 的 process 要的 shared image 超過上限），多了再加。
- `BeginFrameObserver`、`ContextProvider`、`ContextLostObserver` 從 `protocol` 拿掉；後兩個沒有東西再用（第 10 條）。
- `scripts/sanity.py` 的 `boundary`：`crates/protocol/src/viz.rs` 的兩段例外只剩 client 的端點一項，理由寫「同一個 process 的端點，過 process 時換成 channel end」。

### Viz（`viz`）

- `clients` 表裡放 client 的端點，取代 observer；`CrGpuMain` 照舊在 `CreateSharedImage` 的工作裡拿那個 sink 的一份複製，上傳完經過它還像素。
- 啟動時拿到一條給 Browser 的路（同一個 process 時是丟到 UI thread），取代 `hit_test_observer`、`on_failure` 和 observer 裡給 Browser 的三個 closure。`VizCompositorThread` 和 `CrGpuMain` 都從這條路送：`CrGpuMain` 送的是截圖的結果、畫不了、GPU 的資訊。
- 先後不變：聚合出新的 hit test 資料一定先於同一次 activation 的 `FrameTokenChanged` 送出（現在靠「兩者都在 Browser 的同一條 FIFO 上」，之後是同一條給 Browser 的路）。
- `GpuSharedImages` 不再是 Browser 手上的物件：它只留在 `WgpuRenderer` 這一側。
- device 換了新的（`WgpuRenderer::recreate_context`，在 `CrGpuMain` 上）：`CrGpuMain` 告訴 `VizCompositorThread`，它經過每個登記的 sink 的端點送 `ContextLost`（第 10 條）；headless 和測試直接驅動的 `Display` 把「換了新的」交給驅動它的地方，由它告訴自己的 client。一個 process 的記憶體不夠時（`TellClient::ContextLost`），告訴那個 process 的每個 sink，不只是出錯的那一個：renderer 的端點把 `ContextLost` 送給自己那個 local root，整個 process 的 local root 都聽到一次，和現在一樣。
- `viz::Display`（headless 和測試直接驅動的）自己記每個 sink 是不是第一次 activation，回傳給 Browser 的訊息（`FirstSurfaceActivation`、`FrameTokenChanged`），取代現在回傳的 `ActivatedSurface`；驅動它的地方（Viz 的 thread、`headless.rs`、測試）只轉交，不再各自留一個 `first_frames` 集合。每個 activation 都說，包括沒登記的 root 的（只有 root 不登記也能送 frame）：不是分頁的 sink 由 Browser 不理，回傳是空的就表示沒有 activation，Viz 的 thread 照這個決定要不要先更新 hit test，和現在一樣。
- `viz::Display` 的截圖改成「給號碼、之後交出（號碼、結果）」，不收 closure。

### Browser 的 host（`browser`）

對應 Chromium 的 `GpuProcessHost`（擁有 Viz 那一端：啟動、往 Viz 的路、結束）和 `HostFrameSinkManager`（sink 的表）。

- 表（只在 UI thread 上，沒有鎖；第 2 階段）：`CopyOutputRequestId` → callback；最近一次的 `GpuInfo`。
- sink 不在表裡（已決定的事項第 8 條）：分頁的 sink 照 `client_id = 分頁的號碼 + 1` 配（`client_id` 0 是 Browser 自己的 UI 的）。embedder 給 Viz 的那條路（`viz::FrameSinkManagerClient`）把每則經過 `browser::viz_host_event` 變成給那個分頁的 `ContentsEvent`（hit test 的給 embedder），丟到 UI thread；Browser 自己的 sink 的沒有人收，不叫醒 UI thread。
- 分頁的檢查，和現在一樣：第一個 frame 只認 main sink，frame token 照舊記；壞訊息從 frame tree 找到用那個 sink 的 renderer（local root，現在的或 speculative 的），丟出現有的 `ContentsEvent::BadMessage`，embedder 照舊在每個有它的分頁結束它；sink 已經不是它的就不理。
- client 的端點（Browser 給 renderer 的 sink 的那種，`RendererHandle::frame_sink_client`）**只轉送**：把給 client 的訊息寫成對應的 `CompositorMsg`、寫進那個 renderer 的通道，不做事。它在 Viz 的 thread 上被呼叫，和現在 observer 的約定一樣（「Called on Viz's thread, so it posts to the client's own」）。
- 入口的檢查（第 2 階段）：表裡沒有的號碼丟掉；`CopyOutputResult` 的像素長度不是寬乘高乘 4 的當成沒有結果。
- 登記的順序和現在一樣：端點和 sink 一起在 `RegisterFrameSinkId` 裡，Viz 那一側的先後由同一條佇列保證。
- host 丟掉時，等著的截圖拿到「沒有結果」。
- `WebContents` 和 `RenderProcessHost` 現在各拿一個 `Sender<VizMsg>` 和一個 `Option<Arc<dyn ContextProvider>>`：後者拿掉（第 10 條），`RenderProcessHost` 的 `ContextLostForwarder` 跟著拿掉。
- 自己跑 Viz 的地方（`headless.rs` 和 14 個測試檔）：照舊從 `RegisterFrameSinkId` 拿 client 的端點、自己存一張表（它們現在就這樣存 observer）；`Display` 要告訴 Browser 的事經過 `browser::viz_host_event` 放進它們的事件佇列，和 embedder 一樣。

### Browser 自己的 UI（`shell`）

`BrowserView` 把 `BROWSER_FRAME_SINK` 登記在 host，給的端點是它自己的 handler（`BeginFrame` 叫醒 UI thread、像素還給 `SharedImages` 的池）；工具列的 context lost 也從這個端點來（`window.rs` 的 `ToolbarContextLost`、`windowless.rs` 的 `SendContextLost` 拿掉，改成端點叫 embedder 給的 callback）。automation 的截圖和 `SystemInfo.getInfo` 問 host。`viz::gpu_context::adapter_info()` 不再被 `shell` 呼叫。

### child 的種類和 launcher

- `RendererProcess` 改成通用的名字（內容不變：command、sandbox、檔案、環境變數、啟動之後的 callback）；`RenderProcessHost` 裡「照它啟動 process、拿到通道」那一段抽成共用的，之後 GPU 的 host 直接用。
- child 怎麼知道自己是什麼是啟動它的人（embedder）的事，`browser` 照舊不知道：`shell` 用 `--type=<種類>`，`main` 把兩個 `if` 換成照種類分派的一處，不認得的種類是錯誤；測試把自己的執行檔再跑一次、用環境變數說角色，不變。
- Browser 這一側不加種類的 enum：它知道種類靠的是哪一種 host 啟動的。
- `ChildInit` 是 renderer 的第一則訊息，留在 `renderer`、名字不動；`worker_only` 留在裡面。
- GPU 的 launcher（`RendererLauncher` 的對應）：一種，同一個 process 的 thread，帶著只有同一個 process 才有意義的東西（建 renderer 的 closure、VSync 的物件）；能序列化的啟動參數（root 的 sink、shared image 的上限）另外放一個值，之後就是 GPU process 的第一則訊息。
- `BrowserWindow` 不再呼叫 `viz::spawn_viz_compositor_thread_with_vsync`，由 host 照 launcher 啟動。

### 測試

- **`protocol`**：往外的兩個型別加進 `boundary.rs`，和其他訊息一樣；`VizMsg` 除了 client 的端點都是值；每個 variant 一個 round trip（編碼、解碼、相等）。
- **分送和端點**（`browser` 的測試）：給 Browser 的照 sink 的號碼交給分頁，Browser 自己的 sink 的沒有人收，hit test 的給 embedder；sink 的壞訊息結束用那個 sink 的 renderer（local root，現在的或 speculative 的），不是分頁的 sink 的不結束任何 renderer；renderer 的端點把三種給 client 的訊息寫成對應的 `CompositorMsg`。第 2 階段的：截圖的結果只回給要的那一個、只回一次；長度不對的結果是「沒有結果」；不認得的號碼不 panic；host 丟掉時等著的拿到「沒有結果」。
- **Viz thread**（`viz` 現有的測試跟著改）：hit test 先於 frame token 的那個測試留著；像素還回來、第一個 frame、壞訊息各自從往外的路看得到；device 換了新的時每個登記的 sink 的端點各聽到一次 `ContextLost`，記憶體不夠時那個 process 的每個 sink 各聽到一次、別的 process 的沒有。
- **過得了序列化**（已決定的事項第 5 條）：靠上面 `protocol` 的型別檢查、每個 variant 的 round trip，和 `sanity.py boundary` 只剩 client 的端點的例外清單（`protocol::viz` 裡再出現別的 closure、`serde(skip)`、trait object 就失敗）。thread 模式下不另外編碼。守不住的一種記進 `docs/test-gaps.md`：有沒有程式假設「Viz 說完，Browser 當場就處理了」，由 GPU process 那一份的 process 模式補上。
- **行為不變**：`browser` 和 `shell` 現有的測試、情境（包括 `about:gpucrash`）、headless 的 reftest 照舊通過；動到視窗那一層（`browser_window.rs`、`windowless.rs`、Viz thread），階段驗收時跑真視窗的情境。
- **量測工具的測試**：第 3 階段動到 renderer 的啟動，照規定跑量測工具的那五份測試。
- mutation test 照常；只靠審查的寫進 `docs/test-gaps.md`。
- 不排效能量測：給 client 的和現在一樣是一次呼叫；給 Browser 的本來就丟到 UI thread，多的是在 UI thread 上查一次表；沒有新的鎖、複製和 thread 的切換。

### 分階段

每一階段做完行為都不變，可以各自 merge。

1. **Viz 往外的訊息和 host**：兩個訊息型別、client 的端點、給 Browser 的訊息經過 `browser::viz_host_event` 交給分頁（sink 不另外放表，已決定的事項第 8 條）、Viz 的兩條 thread 改送訊息（`BeginFrameObserver` 的六個和 hit test）、Browser 的 UI 走 host、`headless.rs` 和測試跟著改。最大的一段。
2. **剩下的 closure 和共用的東西**：`CopyOutputRequest` 改成號碼加回答（像素是 `BigBuffer`）、device 換了新的時經過端點告訴 client（`ContextProvider` 和 observer 拿掉）、`on_failure`、`GpuInfo`；`sanity.py boundary` 的例外只剩 client 的端點。截圖的 callback 在 UI thread 上做完（已決定的事項第 9 條）。
3. **child 的種類和 launcher**：通用的啟動型別、`--type=` 的分派、GPU 的 launcher、`BrowserWindow` 改由 host 啟動 Viz。

第 3 階段和前兩段動的地方不同，可以先做或交給別台機器。

## 缺點

- 多一層：以前一個 closure 做完的事，現在是一則訊息加一個 handler（給 Browser 的還要從 sink 的號碼算一次分頁）。讀程式的人要多跳一次。
- 改的地方多而且分散（`RegisterFrameSinkId(` 出現 75 次，14 個測試檔自己跑 Viz），但做完之後使用者看不到任何差別；值不值得只看 GPU process 那一份會不會做。
- client 的端點在這一份還不能序列化：`protocol::viz` 留一項例外，型別的檢查守不住它，GPU process 那一份換成 channel end 時才拿掉。
- thread 模式下訊息不序列化，「過得了 process」靠型別的檢查和每個 variant 的 round trip 保證，不是每次執行都驗證（Chromium 和 Firefox 是每次都序列化）；假設同步的錯要到 GPU process 那一份才看得到。

## 理由和其他做法

完整的比較在 `details.md` 的「選項的比較」。

- **給 Browser 的是帶編號的訊息、在 UI thread 上分送，給 client 的經過登記時交給 Viz 的端點**（Chromium 的形狀）：分送只在一條 thread 上、不用鎖；sink 由分頁自己查，不另存一份；給 client 的照現在的擁有方式，`BeginFrame` 不經過任何表。
- **往外的訊息分成給 client 的和給 Browser 的**：GPU process 那一份裡前一類會改成直接到 renderer，現在分開，那時候搬一整個型別。
- **這一份不直接做 GPU process**：把「介面過得了 process」和「真的過 process」分開，前者在一個 process 裡就能測、能分段 merge，後者才不會同時在除錯兩種問題（RFC 0245 的路線圖這樣切的理由）。
- **不做會怎樣**：GPU process 那一份開始時先做這些，它已經是路線圖裡最大的一份。

## 先例

`details.md` 的「三家的做法」。照做的：

- Chromium 把 Viz 往外的介面分成 `FrameSinkManagerClient`（給 host）和 `CompositorFrameSinkClient`（給 client）；hit test 的資料變了才推、查詢在 host。
- Chromium 的 Viz 拿著每個 client 的端點直接送（`CompositorFrameSinkImpl` 的 `Remote<CompositorFrameSinkClient>`，Browser 在 `CreateCompositorFrameSink` 裡轉交）；`HostFrameSinkManager` 的表只在 UI thread 上用。
- Chromium 的截圖：callback 留在要的那個 process，結果的像素放共用記憶體、由送結果的一方配置，收的一方檢查大小，沒回答時 callback 照樣拿到空的結果。
- Chromium 和 Firefox：child 的種類是命令列的一個字串，啟動的程式所有種類共用；只跑 worker 的還是同一種 process（WebKit 也是）。
- Chromium 的 `GpuProcessHost`：同一個 process 和自己的 process 用同一份 Browser 這一側的程式，差別只在怎麼啟動。

不照做的：

- Chromium 和 Firefox 在同一個 process 裡照樣序列化；machopo 的 thread 模式是搬的（已決定的事項第 5 條）。
- Chromium 的 `HostFrameSinkManager` 另存一張 sink 到 client 的表；machopo 從 sink 的號碼算出分頁、由分頁的 frame tree 查（已決定的事項第 8 條）。
- Chromium 每個 sink 一對 pipe；machopo 的端點這一份是同一個 process 的物件，過 process 時照「一對 process 一條通道、訊息帶目的地」換（「之後的可能」）。
- WebKit 每個種類一個執行檔；machopo 同一個執行檔再跑一次。
- Chromium 的 `content::ProcessType` 和 Firefox 的 `GeckoProcessType`（Browser 這一側的 enum）：machopo 現在只有一種、沒有東西讀它，先不加。
- Firefox 的 `GetSnapshot` 和 WebKit 的 `GetPixelBuffer` 是同步的、由要的一方給記憶體；machopo 的截圖本來就是非同步的。

## 已決定的事項

編號和草稿時「待決定」的編號相同。

1. **2026-12-19：Viz 往外說的事是資料，分成給 client 的和給 Browser 的兩個型別；給 Browser 的帶編號，由 Browser 這一側的表照編號分送。** 給送 frame 的 client 的（`BeginFrame`、像素還回來、context lost）經過那個 sink 的端點送出（第 6 條）；給 Browser 的（第一個 frame、frame token、hit test 的資料、截圖的結果、壞訊息、畫不了、GPU 的資訊）帶 `FrameSinkId` 或 request 的號碼，Browser 的 host 在 UI thread 上照號碼找到人。
   - 2026-12-20 改過（第 2 階段開始時，第 10 條）：「device 沒了」原本是給 Browser 的，Browser 再告訴每個 observer；改成給 client 的，Viz 經過每個 sink 的端點直接送。
   - 2026-12-19 改過（第 1 階段開始時，第 6 條）：原本是兩個型別都走同一條往外的路、都由 Browser 的表分送，thread 模式下分送在送的那條 thread 上做（Viz 的 thread 直接呼叫 host 的入口）。這樣表要給 Viz 的兩條 thread 和 UI thread 共用、要一把鎖，而且在每個 `BeginFrame` 都走的路上；給 client 的那一類改成照現在的擁有方式由 Viz 拿著端點之後，表只剩 UI thread 碰。原本這一條不選「每個 sink 一個端點的值」，理由是 `ipc` 是一對 process 一條通道、訊息帶目的地，每個 sink 一條要很多條通道或多一層端點的編號：這個理由在 GPU process 那一份還是成立，那時候的端點照「一對 process 一條通道」換（「之後的可能」）；這一份的端點是同一個 process 的物件，沒有這個問題。
   - 不選「closure 留著、GPU process 那一份再處理」：等於不做這一份。
   - 不選「放進佇列、由 Browser 的 UI thread 或 IO thread 分送」給 client 的那一類：`BeginFrame` 會被那條 thread 正在做的事擋住；現在的 closure 也是在 Viz 的 thread 上直接寫進 renderer 的通道。給 Browser 的那一類現在就是丟到 UI thread 的，在那裡分送不多繞。
   - 分成兩個型別的理由：GPU process 那一份裡，給 client 的那一類由 GPU process 直接寫進 renderer 的通道（RFC 0245 的已決定的事項第 3 條），不經過 Browser；現在分開，那時候換的是端點，訊息的型別不動。這一份裡它們經過 Browser 和 renderer 之間的通道，是因為 Viz 還在 Browser 的 process 裡、通往 renderer 的通道只有 Browser 的那一條，和現在的 closure 走的是同一條路。
2. **2026-12-19：截圖的結果是一則回答的訊息，像素是 `BigBuffer`。** request 的號碼由 Browser 編，callback 留在 Browser 的表裡，Viz 只拿到號碼；Browser 的入口檢查像素的長度是不是寬乘高乘 4，不是的當成沒有結果；Viz 不在了時等著的截圖拿到「沒有結果」。
   - 選它的理由是做法一致，不是效能：`protocol` 裡訊息帶的位元組都是 `BigBuffer`（`scripts/sanity.py` 檢查），`CopyOutputResult` 的 `Vec<u8>` 是例外清單裡的一筆、理由是「還在同一個 process」，這樣那一筆就沒有了；送的一方不用知道通道和 region，收的一方拿到的是自己的、不會再變的位元組；GPU process 那一份對這個欄位不用再做什麼（過 process 時 codec 自己把大的放進 region）。
   - 不選「像素直接讀進通道的 region」（`SharedBuffer`、`RegionBuffer`）：過 process 時少一次複製、那次複製不在 Browser 的 IO thread 上，但截圖的效能不是要在意的；tile 用 `RegionBuffer` 是為了流量控制（不被信任的 renderer 每個 frame 都送像素，Viz 還沒收的不超過它給的 region），截圖沒有這個需要，選它會是 `protocol` 裡唯一一個為了別的理由用這種型別的欄位。
   - 不選「要的一方先給記憶體」（Firefox 的 `GetSnapshot`、WebKit 的 `GetPixelBuffer`）：輸出多大是畫的那一刻定的，而且要一種新的「指定用途的 region」。
3. **2026-12-19：這一份做的是「Viz 告訴 Browser 一件事」的那些；和「畫面怎麼交給視窗」「VSync 在哪個 process」綁在一起的留給 GPU process 那一份。**
   - 這一份做：`BeginFrameObserver` 的六個 closure、`CopyOutputRequest` 的 callback、啟動時交進去的 hit test closure、`ContextProvider` 和 context lost 的 observer、`WgpuRenderer` 的 `on_failure`、automation 讀的 `viz::gpu_context::adapter_info()`。都變成 Viz 往外的訊息，走第 1 條的兩條路。2026-12-20 改過（第 10 條）：`ContextProvider` 和 observer 不變成訊息，直接拿掉，device 換了新的走給 client 的那條路。
   - 2026-12-19 改過（第 6 條）：`BeginFrameObserver` 裡給 client 的三個 closure 變成一個 client 的端點，訊息是資料，端點本身這一份還不能序列化：`sanity.py boundary` 的例外原本要清空，改成只剩它一項，GPU process 那一份換成 channel end 時拿掉。
   - 留給那一份：presenter、視窗的 surface、`make_surface`、整個 process 的 wgpu instance；VSync 的物件；headless 的 process 模式。前兩組的形狀要等那一份每個平台各選一種交畫面的做法才定得了。
   - 不用動：主題的底色、`about:gpucrash`、記憶體的額度（已經是值）；`viz::HitTestQuery` 在 Browser 查（只是計算，Chromium 也在 host 查）；`viz_platform` 的視窗函式（視窗是 Browser 的）。
   - `headless.rs` 和 14 個測試檔自己驅動的 `viz::Display` 跟著改介面，留在同一個 process（thread 模式一直留著，RFC 0245 的已決定的事項第 4 條）。
   - automation 的截圖在 callback 裡裁切和編 PNG：原本是這一份不動（thread 模式下還是在 Viz 的 thread 上）、過 process 之後再移開。2026-12-19 改過（第 6 條）：給 Browser 的訊息改在 UI thread 上分送之後，callback 照這樣會在 UI thread 上跑，PNG 也跟著到 UI thread；在哪條 thread 上跑由第 2 階段開始前定：2026-12-20 定了，在 UI thread 上做完（第 9 條）。
4. **2026-12-19：child 靠命令列的 `--type=<種類>` 知道自己是什麼；啟動的型別改成通用的。**
   - `shell` 的 `main` 在一個地方照種類分派；每個種類有自己的第一則訊息。怎麼告訴 child 是 embedder 的事（測試用環境變數），`browser` 不知道這個字串，照舊。
   - 不選「放在第一則訊息裡」：renderer 在讀通道之前、只有一條 thread 時就要進 sandbox，sandbox 照種類不同（`shell::start_renderer`），讀到訊息時已經太晚。
   - 不選「每個種類一個執行檔」（WebKit）：多一個要建置、要找得到的執行檔；現在是同一個執行檔再跑一次。
   - `worker_only` 不併進種類：它是 renderer，sandbox 一樣，差別是 renderer 自己的第一則訊息裡的一個欄位；三家也都把只跑 worker 的當成同一種 process。
   - `RendererProcess` 改成通用的名字，啟動 process、拿到通道的那一段抽成共用的。
   - Browser 這一側先不加種類的 enum：現在只會有 renderer 一個值、沒有程式讀它。GPU process 那一份有第二種、有東西要讀（記錄、算當掉的次數）時再加。
   - `ChildInit` 留在 `renderer`、名字不動。
5. **2026-12-19：thread 模式下 Browser 和 Viz 之間的訊息照舊是搬的，不序列化，也不加測試用的開關或編解碼的測試。** 「過得了 process」靠三樣：`protocol` 的型別檢查（`boundary.rs`）、每個 variant 的 round trip、`sanity.py boundary` 只剩 client 的端點的例外清單（第 6 條）。和 renderer 那一邊現在的做法一致。
   - 不選「一個整合測試在兩個方向各插一次編碼和解碼」（草稿時的看法）：`CreateSharedImage` 的像素是 `RegionBuffer`，只在通道的 region 裡才編得出來，同一個 process 裡要放行這一則；`VizMsg` 裡最複雜的 `CompositorFrameSinkMsg` 已經每次執行都過 process（renderer 預設是自己的 process）；這一份新變成可序列化的都是簡單的值。它多抓到的只有「假設 Browser 當場就處理了」這一種錯，GPU process 那一份做完之後每一次預設的執行都會碰到。
   - 不選執行時的開關：要維護、多一輪 CI，同樣要放行 tile 那一則，而且只在 GPU process 做完之前有用。
   - 不選「thread 模式一律序列化」（Chromium、Firefox）：machopo 的 thread 模式定的是訊息是搬的；Browser 自己的 UI 的 tile 在同一個 process 裡沒有 region 可以放，做不到。
6. **2026-12-19（第 1 階段開始時）：host 的表只在 UI thread 上用；給 client 的訊息經過登記時交給 Viz 的端點，照現在的擁有方式。**
   - `RegisterFrameSinkId` 帶這個 sink 的 client 的端點，取代 `BeginFrameObserver` 裡給 client 的三個 closure；`VizCompositorThread` 的表擁有它，`CrGpuMain` 在 `CreateSharedImage` 的工作裡拿一份複製（現在複製的是 observer：六個 `Arc`，之後是一個）。經過端點送的是資料（給 client 的那個型別）。
   - 給 Browser 的訊息丟到 UI thread（現在的 closure 本來就丟到那裡），host 的表在那裡查，只有 UI thread 碰。
   - 照 Chromium 的形狀：Viz 的 `CompositorFrameSinkImpl` 拿著 Browser 轉交的 `Remote<CompositorFrameSinkClient>` 直接送；`HostFrameSinkManager` 只在 UI thread 上用。
   - 不選「一張表給 Browser 這一側共用、Viz 的 thread 在送的時候查」（原本第 1 條的做法）：表要一把鎖，在每個 `BeginFrame` 都走的路上，和「擁有權先設計好，執行時的檢查不放在熱路徑上」的約定不合；現在的程式已經是不用鎖的擁有方式。成本本身很小（`progress.md` 的「做過的檢查」：每則多 7 到 35 ns，送一則本來要約 2.7 µs），不選的理由是擁有方式，不是效能。
   - 不選「Browser 整個分送的物件交給 `VizCompositorThread` 擁有，登記另走一條佇列」：要另外保證那條佇列和 `VizMsg` 的先後；Browser 找分頁的事也放到 Viz 的 thread 上；GPU process 那一份要把它搬到 Browser 的 IO thread。
   - 不選「給 Browser 的丟到 UI thread，給 client 的另一張表、照 process 查」：給 client 的那張還是在 Viz 的 thread 上查、還是要鎖。
   - 代價：client 的端點這一份還不能序列化（第 1 條、第 3 條跟著改的地方）。
   - 2026-12-20 改過（第 8 條）：host 的表裡 sink 的那部分沒有做，sink 由分頁自己查；UI thread 上的表只剩第 2 階段的截圖的 callback、context lost 的 observer 和 `GpuInfo`（observer 後來也拿掉了，第 10 條）。
7. **2026-12-19（第 1 階段開始時）：「這個 sink 是不是第一次 activation」由 `viz::Display` 判斷，它直接回傳給 Browser 的訊息。** `Display` 本來就知道有哪些 sink（`add_frame_sink`、`remove_frame_sink`），作廢時忘掉；回傳 `FirstSurfaceActivation` 和 `FrameTokenChanged`，取代 `ActivatedSurface`。驅動它的地方只轉交；headless 要的 root 的 frame token 從回傳的 `FrameTokenChanged` 裡找。
   - 照 Chromium：「第一次」是 Viz 那一側判斷的，host 只收到 `OnFirstSurfaceActivation`（`HostFrameSinkManager`）。
   - 不選「每個驅動的地方照舊留自己的 `first_frames`、把兩個呼叫換成兩則訊息」：同一個判斷現在有好幾份（`crates/viz/src/thread.rs`、`crates/shell/src/headless.rs`、`shell` 的 `browser_view.rs`、`fullscreen.rs`、`site_per_process.rs` 的幾個迴圈），這一份反正要改這些地方。
   - 像素還回來和 `TellClient` 不動：還是驅動的地方經過端點做。
8. **2026-12-20（第 1 階段做的時候）：sink 不另外放一張表；給 Browser 的訊息照 sink 的號碼算出分頁，分頁自己查那個 sink 還是不是它的。**
   - 分頁的 sink 照 `client_id = 分頁的號碼 + 1` 配（`WebContents::new`）；`browser::viz_host_event` 照這個把 `VizHostMsg` 變成給那個分頁的 `ContentsEvent`，Browser 自己的 sink（`client_id` 0）的沒有人收。分頁照現在的檢查（第一個 frame 只認 main sink、frame token 照舊記）；壞訊息從 frame tree 找到用那個 sink 的 renderer，丟出現有的 `ContentsEvent::BadMessage`，BrowserView、headless 和測試都不用多處理一種事件；不是它的 sink 的不理。
   - 原本（第 6 條、「詳細設計」的「Browser 的 host」）是 UI thread 上一張 `FrameSinkId → 分頁、renderer` 的表，登記前先登記進表、作廢前先拿掉。做的時候發現表裡要記的都已經有了：分頁的號碼從 `client_id` 算得出來，sink 是不是它的、屬於哪個 renderer 記在分頁的 frame tree 裡。
   - 不選那張表：多一份會過時的狀態；登記 sink 的地方（`RegisterFrameSinkId(` 75 處，包括測試）都要多登記、拿掉並守先後；檢查和現在一樣在分頁裡，表擋得住的分頁也擋得住。
   - 和 Chromium：`HostFrameSinkManager` 用 `frame_sink_data_map_` 找到 client，再由 client 處理；這裡查的是同一件事，只是沒有另存一份。GPU process 之後，被攻破的 GPU process 謊報已登記的 sink，兩種做法都一樣擋不住，也一樣只碰到那個分頁。
   - `VizHostMsg::BadMessage` 只帶 `FrameSinkId`：現在只有一種原因（shared image 超過上限），多了再加。
9. **2026-12-20（第 2 階段開始時）：截圖的 callback 在 UI thread 上做完。** host 的表在 UI thread 上照號碼叫 callback；automation 的裁切、編 PNG、base64 和回答都在那裡，不另外交給別的 thread。headless 自己驅動 `Display`，結果在它自己的那條 thread 上拿到，不變。
   - 選它的理由：沒有另外的 thread 和轉手，表在哪裡 callback 就在哪裡跑。UI thread 會被佔住一次截圖的編碼（量到的在 `progress.md` 的「做過的檢查」），但要截圖的只有 automation 的 client，那時它在等這個回答、沒有人在用 UI；WPT 和情境的速度不變。照 Firefox（parent 的 main thread 上同步的 `canvas.toDataURL`）和 WebKit（UI process 收到 `ShareableBitmap` 後在回覆的 lambda 裡同步編碼）。
   - 不選「UI thread 收到後交給另一條 thread 裁切、編碼、回答」（Chromium：`PageHandler::ScreenshotCaptured` 在 UI thread 上收到結果，用 `base::ThreadPool::PostTaskAndReplyWithResult` 裁切和編碼）：UI thread 不被佔住，但多一次轉手和一條 thread（machopo 沒有 thread pool），而現在沒有使用者會在那時用 UI。
   - 不選「在結果送出來的那條 thread 上跑」（現在的 `CrGpuMain`）：表要給 Viz 的 thread 用、要一把鎖（和第 6 條不合）；GPU process 之後那條是 Browser 的 IO thread，不放重的工作。
10. **2026-12-20（第 2 階段開始時）：device 換了新的時，Viz 經過每個登記的 sink 的端點直接告訴 client；`ContextProvider`、`ContextLostObserver` 和三個 observer 拿掉。**
   - `CrGpuMain` 換好新的 device 之後告訴 `VizCompositorThread`，它經過每個端點送 `ContextLost`（第 1 階段已經有的那一則）。renderer 的端點送給自己那個 local root（現在是送給整個 process 的每個 local root，一個 sink 一則之後會重複）；一個 process 的記憶體不夠時，Viz 告訴那個 process 的每個 sink。工具列的端點叫 embedder 給的 callback（視窗的 `ShellEvent::ContextLost`、沒有平台視窗的那一條 channel）。
   - 選它的理由：第 6 條之後 Viz 本來就拿著每個 client 的端點，直接送是最短的路；Browser 這一側的共用物件、observer 和一路傳下去的 `gpu` 參數都不用了；GPU process 那一份端點換成 channel end，GPU process 直接告訴 renderer，這部分不用再改。照 Chromium（每個 command buffer 的 `CommandBufferClient::OnDestroyed` 直接到 client 的 `ContextProviderCommandBuffer::OnLostContext`）和 WebKit（GPU process 直接送 `RemoteGraphicsContextGLProxy::WasLost`）。
   - 不選「Viz 送一則給 Browser，Browser 告訴每個 observer」（原本第 1 條和第 3 條的做法，照 Firefox：GPU process 用 `PGPU::NotifyDeviceReset` 告訴 parent，`GPUProcessManager::OnRemoteProcessDeviceReset` 叫 listener，`PContent::ReinitRenderingForDeviceReset` 告訴每個 content process）：多經過 UI thread 一次（GPU process 之後是 IO thread 再到 UI thread），要在 Browser 留一份 observer 的清單。它的好處是 Browser 知道 device 換過、可以數（Firefox 太多次就重開 GPU process）；要那樣做時（GPU process 那一份）讓 Viz 另外說一則給 Browser，和告訴 client 的路無關。
   - 行為上的差別：記憶體不夠時工具列也會聽到並重畫（現在它的端點不理 `ContextLost`，`docs/limitations.md` 記著），那一條限制跟著沒有。

## 待決定

無。每一階段開始前要定的，那時再列。

## 之後的可能

- **GPU process**（RFC 0245 的 G2）：這一份的訊息接到通道上；給 client 的那一類改成直接到 renderer。那一份開始時要多定的（這一份看到的）：
  - client 的端點換成什麼：照「一對 process 一條通道、訊息帶目的地」，是那個 renderer 和 GPU process 之間的一條通道（RFC 0246 的 channel end）加 sink 的號碼，不是每個 sink 一條；那條通道在 renderer 開始時給一次，還是跟著第一個 sink 給。
  - 給 Browser 的訊息在 process 模式下先到 Browser 的 IO thread、再丟到 UI thread；host 的表能不能一直只在 UI thread 上用。
  - 往外的訊息的長度上限；截圖比一則訊息的上限大、又沒有空的 region 時怎麼辦。
  - `BadMessage` 由 GPU process 說、Browser 就結束那個 renderer，和「Browser 不信任 GPU process 的位元組」怎麼一起成立。
  - `about:gpucrash` 要不要多一個真的結束 GPU process 的。
- 截圖的編碼交給另一條 thread（照 Chromium，已決定的事項第 9 條不選的那一種）：有使用者在視窗裡自己按的截圖（例如工具列上的）時，UI thread 被佔住的那一段看得出來，那時再改。
- thread 模式要不要也每次序列化（照 Chromium 和 Firefox）：GPU process 成為預設之後，thread 模式不再是每個 frame 都走的路，那時成本不同。

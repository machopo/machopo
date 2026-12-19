# RFC 0247：Viz 的邊界能過 process

- 開始日期：2026-12-19
- 狀態：🚧 已排程：2026-12-19（已決定的事項第 1 到 5 條）
- 細節：`details.md`
- 進度和驗收：`progress.md`

## 摘要

[RFC 0245](../0245-gpu-process-roadmap/README.md) 路線圖的 G1。Viz 還在 Browser 的 process 裡，行為不變；改的是 Browser 和 Viz 之間的介面：現在有七個 closure 放在訊息裡、一個共用的物件、一個 Browser 直接讀的 global，這些過不了 process。這份把它們改成帶編號的訊息和回答，Browser 這一側多一個 host（一張表，照編號分送），Browser 自己的 UI 的 compositor 也只經過它；啟動 child 的型別不再是 renderer 專用；啟動 Viz 的地方變成一個「thread 或 process」的 launcher，先只有 thread。

做完之後，GPU process 那一份（G2）要做的是把同樣的訊息接到通道上，不用再找哪裡過不了。

Viz 往外的訊息怎麼表示和分送、截圖的像素怎麼回來、哪些這一份做、child 的種類放在哪裡、thread 模式下訊息不序列化已確認（已決定的事項第 1 到 5 條）。

## 動機

現況（`details.md` 的「現在 Browser 和 Viz 之間有什麼」，從程式列出來的）：

- `VizMsg::RegisterFrameSinkId` 帶一個 `BeginFrameObserver`，裡面是六個 closure（`BeginFrame`、像素還回來、context lost、壞訊息、第一個 frame、frame token）；`DisplayMsg::RequestCopyOfOutput` 帶一個 `CopyOutputRequest`，裡面是一個 closure。都標了 `serde(skip)`，理由寫的是 Viz 留在 Browser 的 process。
- 啟動 Viz 時交進去一個 hit test 的 closure；`WgpuRenderer` 上另外掛一個「畫不了」的 closure。
- Browser 和 Viz 共用一個 `Arc<GpuSharedImages>`（當成 `ContextProvider`），Browser 在上面註冊 context lost 的 observer，Viz 的 thread 直接呼叫。
- automation 的 `SystemInfo.getInfo` 直接讀 `viz::gpu_context::adapter_info()` 這個 global。
- 啟動 child 的型別（`RendererProcess`、`RendererLauncher`、`ChildInit`）和 `--type=renderer` 是 renderer 專用的；`shell` 的 `main` 裡是兩個 `if`。
- Viz 是 `BrowserWindow` 直接呼叫 `viz::spawn_viz_compositor_thread_with_vsync` 開的。

目標：

1. `VizMsg` 和 Viz 往外說的每一件事都是能序列化的值：`protocol` 裡 Browser 和 Viz 之間不再有 `serde(skip)`、closure、trait object。
2. Browser 這一側所有「Viz 告訴我的事」從一個入口進來，照編號分送；入口照「不信任送來的號碼」寫（不認得的丟掉、不 panic）。
3. Browser 自己的 UI 的 compositor 和 renderer 的 compositor 走同一條路。
4. 啟動 child 的程式分成通用的和 renderer 的；child 的執行檔照種類分派。
5. Viz 由一個 launcher 啟動，Browser 其他地方不知道它是 thread。
6. 視窗、沒有視窗的模式、headless、`--single-process` 的行為都不變。

**不在範圍內**（都是 GPU process 那一份的，`details.md` 的「選項的比較」第 3 項）：

- GPU process 本身、`--type=gpu`、sandbox、通道、重開。
- presenter、視窗的 surface、`make_surface`、整個 process 的 wgpu instance（「畫面交給視窗」）；VSync 的物件。
- renderer 直連 Viz：這一份裡 Viz 給 client 的訊息還是經過 Browser 的 host。
- headless 的 process 模式。

要解決的 `docs/limitations.md` 裡的限制：無（行為不變）。

## 設計概要

給之後改這部分程式的人。

- **Browser 給 Viz**：還是 `VizMsg`。登記一個 sink 只給編號和它屬於哪個 process；要截圖只給一個 request 的號碼。
- **Viz 給外面**：一則訊息，帶 `FrameSinkId` 或 request 的號碼。分兩類，照 Chromium 的兩個介面：給送 frame 的 client 的（`BeginFrame`、像素還回來、這個 client 的 context lost），和給 Browser 的（第一個 frame、frame token、hit test 的資料、截圖的結果、device 沒了、壞訊息、畫不了、GPU 的資訊）。
- **Browser 的 host**：一張表。登記 sink 時說「這個 sink 的 client 的訊息給誰」（某個 renderer 的 compositor，或 Browser 自己的 UI）；要截圖時把 callback 留在表裡、拿到號碼。Viz 的訊息到了，照號碼找到人。context lost 的 observer 清單也在這裡。
- **同一個 process 時**訊息照舊是搬的，分送在送的那條 thread 上做，和現在的 closure 一樣不多繞一條 thread。
- **啟動**：`shell` 給 Browser 一個 GPU 的 launcher（現在只有「同一個 process 的 thread」一種），就像它給 renderer 的 launcher。

例子：分頁的 renderer 要 `BeginFrame`。現在是 Viz 呼叫登記時拿到的 closure，closure 把 `CompositorMsg::BeginFrame` 寫進那個 renderer 的通道。之後是 Viz 送出「給 sink 7 的 client：`BeginFrame`」，Browser 的 host 查表、寫進同一條通道。GPU process 做完之後，這一則直接從 GPU process 到 renderer，host 的表裡那一欄就不需要了。

## 詳細設計

型別的名字是暫定的，實作時照周圍的程式定。

### 訊息（`protocol::viz`）

- `VizMsg::RegisterFrameSinkId(FrameSinkId, ChildProcessId)`：不帶 `BeginFrameObserver`。
- `DisplayMsg::RequestCopyOfOutput(CopyOutputRequestId)`：`CopyOutputRequest` 剩一個號碼，Browser 編的。
- 給 client 的（Chromium 的 `mojom::CompositorFrameSinkClient`）：`OnBeginFrame(BeginFrameArgs)`、`SharedImagePixelsReturned(Mailbox)`、`ContextLost`。
- 給 Browser 的（Chromium 的 `mojom::FrameSinkManagerClient`、`CopyOutputResultSender`，加上 GPU 這一端的狀態）：
  - 給某個 sink 的 client 的一則（上面那一類，包在裡面）。
  - `FirstSurfaceActivation(FrameSinkId)`、`FrameTokenChanged(FrameSinkId, u64, LocalSurfaceId)`。
  - `AggregatedHitTestRegionListUpdated(清單)`。
  - `CopyOutputResult(CopyOutputRequestId, Option<CopyOutputResult>)`；`CopyOutputResult` 的像素是 `BigBuffer`。
  - `ContextLost`（device 沒了、有新的）、`BadMessage(FrameSinkId, 原因)`、`GpuFailed(字串)`、`GpuInfo(…)`（`SystemInfo.getInfo` 要的那幾欄）。
- `BeginFrameObserver`、`ContextProvider`、`ContextLostObserver` 從 `protocol` 拿掉；後兩個是 Browser 自己的介面，搬到 `browser`。
- `scripts/sanity.py` 的 `boundary`：`crates/protocol/src/viz.rs` 的兩段例外清空。

### Viz（`viz`）

- 啟動時拿到一條往外的路（同一個 process 時是 host 的入口），取代 `clients` 表裡的 observer、`hit_test_observer`、`on_failure`。
- `VizCompositorThread` 和 `CrGpuMain` 都從這條路送：`CrGpuMain` 送的是像素還回來、截圖的結果、device 沒了、畫不了、GPU 的資訊。
- 先後不變：聚合出新的 hit test 資料一定先於同一次 activation 的 `FrameTokenChanged` 送出（現在靠「兩者都在 Browser 的同一條 FIFO 上」，之後是同一條往外的路）。
- `GpuSharedImages` 不再是 Browser 手上的物件：它只留在 `WgpuRenderer` 這一側。
- `viz::Display`（headless 和測試直接驅動的）的截圖改成「給號碼、之後交出（號碼、結果）」，不收 closure。

### Browser 的 host（`browser`）

對應 Chromium 的 `GpuProcessHost`（擁有 Viz 那一端：啟動、往 Viz 的路、結束）和 `HostFrameSinkManager`（sink 的表）。

- 表：`FrameSinkId` → client 的訊息給誰；`CopyOutputRequestId` → callback；context lost 的 observer；最近一次的 `GpuInfo`。
- 一個入口收 Viz 的訊息，任何 thread 都能呼叫。**handler 只轉送**（寫進 renderer 的通道、放進 UI thread 的佇列），不做事：和現在 observer 的約定一樣（「Called on Viz's thread, so it posts to the client's own」）。
- 入口的檢查：表裡沒有的 sink 和號碼丟掉；`CopyOutputResult` 的像素長度不是寬乘高乘 4 的當成沒有結果。
- 登記的順序：先在表裡登記、再送 `RegisterFrameSinkId`；作廢時先拿掉、再送 `InvalidateFrameSinkId`（`details.md` 的「行為上會不一樣的地方」）。
- host 丟掉時，等著的截圖拿到「沒有結果」。
- `WebContents` 和 `RenderProcessHost` 現在各拿一個 `Sender<VizMsg>` 和一個 `Option<Arc<dyn ContextProvider>>`，改成拿 host 的一個 handle。
- 自己跑 Viz 的地方（`headless.rs` 和 14 個測試檔）：用同一個 host，自己的迴圈把 `Display` 要說的事交給 host 的入口。

### Browser 自己的 UI（`shell`）

`BrowserView` 把 `BROWSER_FRAME_SINK` 登記在 host，client 的訊息給它自己的 handler（`BeginFrame` 叫醒 UI thread、像素還給 `SharedImages` 的池）；工具列的 context lost 是 host 的 observer。automation 的截圖和 `SystemInfo.getInfo` 問 host。`viz::gpu_context::adapter_info()` 不再被 `shell` 呼叫。

### child 的種類和 launcher

- `RendererProcess` 改成通用的名字（內容不變：command、sandbox、檔案、環境變數、啟動之後的 callback）；`RenderProcessHost` 裡「照它啟動 process、拿到通道」那一段抽成共用的，之後 GPU 的 host 直接用。
- child 怎麼知道自己是什麼是啟動它的人（embedder）的事，`browser` 照舊不知道：`shell` 用 `--type=<種類>`，`main` 把兩個 `if` 換成照種類分派的一處，不認得的種類是錯誤；測試把自己的執行檔再跑一次、用環境變數說角色，不變。
- Browser 這一側不加種類的 enum：它知道種類靠的是哪一種 host 啟動的。
- `ChildInit` 是 renderer 的第一則訊息，留在 `renderer`、名字不動；`worker_only` 留在裡面。
- GPU 的 launcher（`RendererLauncher` 的對應）：一種，同一個 process 的 thread，帶著只有同一個 process 才有意義的東西（建 renderer 的 closure、VSync 的物件）；能序列化的啟動參數（root 的 sink、shared image 的上限）另外放一個值，之後就是 GPU process 的第一則訊息。
- `BrowserWindow` 不再呼叫 `viz::spawn_viz_compositor_thread_with_vsync`，由 host 照 launcher 啟動。

### 測試

- **`protocol`**：`boundary.rs` 的 `VizMsg` 從「能序列化（裡面有 skip）」改成和其他訊息一樣；往外的兩個型別加進去；每個 variant 一個 round trip（編碼、解碼、相等）。
- **host**（`browser` 的單元測試）：照 sink 分送；作廢之後到的訊息丟掉；不認得的 sink 和號碼不 panic；截圖的結果只回給要的那一個、只回一次；長度不對的結果是「沒有結果」；host 丟掉時等著的拿到「沒有結果」；context lost 給每個 observer。
- **Viz thread**（`viz` 現有的測試跟著改）：hit test 先於 frame token 的那個測試留著；像素還回來、第一個 frame、壞訊息各自從往外的路看得到。
- **過得了序列化**（已決定的事項第 5 條）：靠上面 `protocol` 的型別檢查、每個 variant 的 round trip，和 `sanity.py boundary` 清空之後的例外清單（`protocol::viz` 裡再出現 closure、`serde(skip)`、trait object 就失敗）。thread 模式下不另外編碼。守不住的一種記進 `docs/test-gaps.md`：有沒有程式假設「Viz 說完，Browser 當場就處理了」，由 GPU process 那一份的 process 模式補上。
- **行為不變**：`browser` 和 `shell` 現有的測試、情境（包括 `about:gpucrash`）、headless 的 reftest 照舊通過；動到視窗那一層（`browser_window.rs`、`windowless.rs`、Viz thread），階段驗收時跑真視窗的情境。
- **量測工具的測試**：第 3 階段動到 renderer 的啟動，照規定跑量測工具的那五份測試。
- mutation test 照常；只靠審查的寫進 `docs/test-gaps.md`。
- 不排效能量測：每則往外的訊息多一次查表，沒有新的複製和 thread 的切換。

### 分階段

每一階段做完行為都不變，可以各自 merge。

1. **Viz 往外的訊息和 host**：兩個訊息型別、host 的表和入口、Viz 的兩條 thread 改送訊息（`BeginFrameObserver` 的六個和 hit test）、Browser 的 UI 走 host、`headless.rs` 和測試跟著改。最大的一段。
2. **剩下的 closure 和共用的東西**：`CopyOutputRequest` 改成號碼加回答（像素是 `BigBuffer`）、context lost 的 observer 搬到 host、`on_failure`、`GpuInfo`；`sanity.py boundary` 的例外清空。
3. **child 的種類和 launcher**：通用的啟動型別、`--type=` 的分派、GPU 的 launcher、`BrowserWindow` 改由 host 啟動 Viz。

第 3 階段和前兩段動的地方不同，可以先做或交給別台機器。

## 缺點

- 多一層：以前一個 closure 做完的事，現在是一則訊息、一次查表、一個 handler。讀程式的人要多跳一次。
- 改的地方多而且分散（`RegisterFrameSinkId(` 出現 75 次，14 個測試檔自己跑 Viz），但做完之後使用者看不到任何差別；值不值得只看 GPU process 那一份會不會做。
- host 的表是 Browser 這一側新的共用狀態（一把鎖），Viz 的兩條 thread 和 UI thread 都會碰。
- thread 模式下訊息不序列化，「過得了 process」靠型別的檢查和每個 variant 的 round trip 保證，不是每次執行都驗證（Chromium 和 Firefox 是每次都序列化）；假設同步的錯要到 GPU process 那一份才看得到。

## 理由和其他做法

完整的比較在 `details.md` 的「選項的比較」。

- **帶編號的訊息加 Browser 的表**，不選「每個 sink 一個端點的值」（Chromium 的每個介面一條 pipe）：machopo 的 `ipc` 是一對 process 一條通道、訊息帶目的地，renderer 的訊息已經是這個形狀。
- **往外的訊息分成給 client 的和給 Browser 的**：GPU process 那一份裡前一類會改成直接到 renderer，現在分開，那時候搬一整個型別。
- **這一份不直接做 GPU process**：把「介面過得了 process」和「真的過 process」分開，前者在一個 process 裡就能測、能分段 merge，後者才不會同時在除錯兩種問題（RFC 0245 的路線圖這樣切的理由）。
- **不做會怎樣**：GPU process 那一份開始時先做這些，它已經是路線圖裡最大的一份。

## 先例

`details.md` 的「三家的做法」。照做的：

- Chromium 把 Viz 往外的介面分成 `FrameSinkManagerClient`（給 host）和 `CompositorFrameSinkClient`（給 client）；hit test 的資料變了才推、查詢在 host。
- Chromium 的截圖：callback 留在要的那個 process，結果的像素放共用記憶體、由送結果的一方配置，收的一方檢查大小，沒回答時 callback 照樣拿到空的結果。
- Chromium 和 Firefox：child 的種類是命令列的一個字串，啟動的程式所有種類共用；只跑 worker 的還是同一種 process（WebKit 也是）。
- Chromium 的 `GpuProcessHost`：同一個 process 和自己的 process 用同一份 Browser 這一側的程式，差別只在怎麼啟動。

不照做的：

- Chromium 和 Firefox 在同一個 process 裡照樣序列化；machopo 的 thread 模式是搬的（已決定的事項第 5 條）。
- Chromium 每個 sink 一對 pipe；machopo 一條路、帶編號。
- WebKit 每個種類一個執行檔；machopo 同一個執行檔再跑一次。
- Chromium 的 `content::ProcessType` 和 Firefox 的 `GeckoProcessType`（Browser 這一側的 enum）：machopo 現在只有一種、沒有東西讀它，先不加。
- Firefox 的 `GetSnapshot` 和 WebKit 的 `GetPixelBuffer` 是同步的、由要的一方給記憶體；machopo 的截圖本來就是非同步的。

## 已決定的事項

編號和草稿時「待決定」的編號相同。

1. **2026-12-19：Viz 往外說的事是帶編號的訊息，Browser 這一側的表照編號分送。** Viz 只有一條往外的路，訊息帶 `FrameSinkId` 或 request 的號碼；Browser 的 host 一張表照號碼找到人。訊息分成兩個型別：給送 frame 的 client 的（`BeginFrame`、像素還回來、這個 client 的 context lost），和給 Browser 的（第一個 frame、frame token、hit test 的資料、截圖的結果、device 沒了、壞訊息、畫不了、GPU 的資訊）。thread 模式下分送在送的那條 thread 上做（Viz 的 thread 直接呼叫 host 的入口）。
   - 不選「每個 sink 一個端點的值」（Chromium 的每個 sink 一對 pipe）：machopo 的 `ipc` 是一對 process 一條通道、訊息帶目的地，要在一對 process 之間有很多條通道或多一層端點的編號才做得到；renderer 的訊息已經是帶編號的形狀（`ToSink`、`Routed<M>`）。
   - 不選「closure 留著、GPU process 那一份再處理」：等於不做這一份。
   - 不選「放進佇列、由 Browser 的 UI thread 或 IO thread 分送」：`BeginFrame` 會被那條 thread 正在做的事擋住；現在的 closure 也是在 Viz 的 thread 上直接寫進 renderer 的通道。
   - 分成兩個型別的理由：GPU process 那一份裡，給 client 的那一類由 GPU process 直接寫進 renderer 的通道（RFC 0245 的已決定的事項第 3 條），不經過 Browser；現在分開，那時候搬的是一整個型別，Browser 的表裡「這個 sink 的 client 給誰」那一欄跟著拿掉。這一份裡它們經過 Browser 的 host，是因為 Viz 還在 Browser 的 process 裡、通往 renderer 的通道只有 Browser 的那一條，和現在的 closure 走的是同一條路。
2. **2026-12-19：截圖的結果是一則回答的訊息，像素是 `BigBuffer`。** request 的號碼由 Browser 編，callback 留在 Browser 的表裡，Viz 只拿到號碼；Browser 的入口檢查像素的長度是不是寬乘高乘 4，不是的當成沒有結果；Viz 不在了時等著的截圖拿到「沒有結果」。
   - 選它的理由是做法一致，不是效能：`protocol` 裡訊息帶的位元組都是 `BigBuffer`（`scripts/sanity.py` 檢查），`CopyOutputResult` 的 `Vec<u8>` 是例外清單裡的一筆、理由是「還在同一個 process」，這樣那一筆就沒有了；送的一方不用知道通道和 region，收的一方拿到的是自己的、不會再變的位元組；GPU process 那一份對這個欄位不用再做什麼（過 process 時 codec 自己把大的放進 region）。
   - 不選「像素直接讀進通道的 region」（`SharedBuffer`、`RegionBuffer`）：過 process 時少一次複製、那次複製不在 Browser 的 IO thread 上，但截圖的效能不是要在意的；tile 用 `RegionBuffer` 是為了流量控制（不被信任的 renderer 每個 frame 都送像素，Viz 還沒收的不超過它給的 region），截圖沒有這個需要，選它會是 `protocol` 裡唯一一個為了別的理由用這種型別的欄位。
   - 不選「要的一方先給記憶體」（Firefox 的 `GetSnapshot`、WebKit 的 `GetPixelBuffer`）：輸出多大是畫的那一刻定的，而且要一種新的「指定用途的 region」。
3. **2026-12-19：這一份做的是「Viz 告訴 Browser 一件事」的那些；和「畫面怎麼交給視窗」「VSync 在哪個 process」綁在一起的留給 GPU process 那一份。**
   - 這一份做：`BeginFrameObserver` 的六個 closure、`CopyOutputRequest` 的 callback、啟動時交進去的 hit test closure、`ContextProvider` 和 context lost 的 observer、`WgpuRenderer` 的 `on_failure`、automation 讀的 `viz::gpu_context::adapter_info()`。都變成 Viz 往外的訊息，走第 1 條的那條路。
   - 留給那一份：presenter、視窗的 surface、`make_surface`、整個 process 的 wgpu instance；VSync 的物件；headless 的 process 模式。前兩組的形狀要等那一份每個平台各選一種交畫面的做法才定得了。
   - 不用動：主題的底色、`about:gpucrash`、記憶體的額度（已經是值）；`viz::HitTestQuery` 在 Browser 查（只是計算，Chromium 也在 host 查）；`viz_platform` 的視窗函式（視窗是 Browser 的）。
   - `headless.rs` 和 14 個測試檔自己驅動的 `viz::Display` 跟著改介面，留在同一個 process（thread 模式一直留著，RFC 0245 的已決定的事項第 4 條）。
   - automation 的截圖在 callback 裡裁切和編 PNG：這一份不動（thread 模式下還是在 Viz 的 thread 上），過 process 之後要移開，記在「之後的可能」。
4. **2026-12-19：child 靠命令列的 `--type=<種類>` 知道自己是什麼；啟動的型別改成通用的。**
   - `shell` 的 `main` 在一個地方照種類分派；每個種類有自己的第一則訊息。怎麼告訴 child 是 embedder 的事（測試用環境變數），`browser` 不知道這個字串，照舊。
   - 不選「放在第一則訊息裡」：renderer 在讀通道之前、只有一條 thread 時就要進 sandbox，sandbox 照種類不同（`shell::start_renderer`），讀到訊息時已經太晚。
   - 不選「每個種類一個執行檔」（WebKit）：多一個要建置、要找得到的執行檔；現在是同一個執行檔再跑一次。
   - `worker_only` 不併進種類：它是 renderer，sandbox 一樣，差別是 renderer 自己的第一則訊息裡的一個欄位；三家也都把只跑 worker 的當成同一種 process。
   - `RendererProcess` 改成通用的名字，啟動 process、拿到通道的那一段抽成共用的。
   - Browser 這一側先不加種類的 enum：現在只會有 renderer 一個值、沒有程式讀它。GPU process 那一份有第二種、有東西要讀（記錄、算當掉的次數）時再加。
   - `ChildInit` 留在 `renderer`、名字不動。
5. **2026-12-19：thread 模式下 Browser 和 Viz 之間的訊息照舊是搬的，不序列化，也不加測試用的開關或編解碼的測試。** 「過得了 process」靠三樣：`protocol` 的型別檢查（`boundary.rs`）、每個 variant 的 round trip、`sanity.py boundary` 清空之後的例外清單。和 renderer 那一邊現在的做法一致。
   - 不選「一個整合測試在兩個方向各插一次編碼和解碼」（草稿時的看法）：`CreateSharedImage` 的像素是 `RegionBuffer`，只在通道的 region 裡才編得出來，同一個 process 裡要放行這一則；`VizMsg` 裡最複雜的 `CompositorFrameSinkMsg` 已經每次執行都過 process（renderer 預設是自己的 process）；這一份新變成可序列化的都是簡單的值。它多抓到的只有「假設 Browser 當場就處理了」這一種錯，GPU process 那一份做完之後每一次預設的執行都會碰到。
   - 不選執行時的開關：要維護、多一輪 CI，同樣要放行 tile 那一則，而且只在 GPU process 做完之前有用。
   - 不選「thread 模式一律序列化」（Chromium、Firefox）：machopo 的 thread 模式定的是訊息是搬的；Browser 自己的 UI 的 tile 在同一個 process 裡沒有 region 可以放，做不到。

## 待決定

無。每一階段開始前要定的，那時再列。

## 之後的可能

- **GPU process**（RFC 0245 的 G2）：這一份的訊息接到通道上；給 client 的那一類改成直接到 renderer。那一份開始時要多定的（這一份看到的）：
  - Browser 收 Viz 的訊息的入口在 process 模式下是 IO thread：automation 的截圖現在在 callback 裡裁切和編 PNG，要移開。
  - 往外的訊息的長度上限；截圖比一則訊息的上限大、又沒有空的 region 時怎麼辦。
  - `BadMessage` 由 GPU process 說、Browser 就結束那個 renderer，和「Browser 不信任 GPU process 的位元組」怎麼一起成立。
  - `about:gpucrash` 要不要多一個真的結束 GPU process 的。
- thread 模式要不要也每次序列化（照 Chromium 和 Firefox）：GPU process 成為預設之後，thread 模式不再是每個 frame 都走的路，那時成本不同。

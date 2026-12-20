# RFC 0247 的細節：現在的邊界、三家的做法、選項的比較

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

**這些事實怎麼來的**（2026-12-19）：

- machopo 的現況是讀程式列出來的（`crates/protocol/src/viz.rs`、`crates/viz/src/thread.rs`、`crates/viz/src/wgpu_renderer.rs`、`crates/browser/src/render_process_host.rs`、`crates/browser/src/web_contents.rs`、`crates/shell/src/` 的 `browser_window.rs`、`browser_view.rs`、`window.rs`、`windowless.rs`、`headless.rs`、`automation_session.rs`、`lib.rs`、`main.rs`，和 `scripts/sanity.py` 的 `boundary`）。清單用 grep 找出每一個用到 `viz::`、`viz_platform::`、`VizMsg`、`BeginFrameObserver`、`CopyOutputRequest`、`ContextProvider` 的地方，不是照情境想的。
- 三家的是當天各自的 main，從原始碼讀的（Chromium 和 Firefox 的 GitHub mirror，WebKit 是 `40eb125f`）；讀的人是三個 agent，每一條附了檔案和原文，寫草稿的人沒有再對一次。標【沒讀】的是沒有人讀到原文的；標【推論】的是從讀到的東西推出來的。
- RFC 0245 的 `details.md` 已經有的（三家什麼在哪裡、renderer 怎麼連、當掉和卡住）不重複，這裡只放 G1 的決定要用的。

## 現在 Browser 和 Viz 之間有什麼

### 已經是資料的訊息（不用動）

Browser 給 Viz 的 `VizMsg`，除了下一節那兩處，都是能序列化的值：

| 訊息 | 誰送 | 對應 Chromium |
| --- | --- | --- |
| `FrameSink(FrameSinkId, CompositorFrameSinkMsg)` | Browser 的 IO thread 轉送 renderer 的（檢查過）；Browser 自己的 UI 的 compositor；同一個 process 的 renderer 直接放進佇列 | `mojom::CompositorFrameSink` |
| `Display(Resize \| SetBackgroundColor \| ForceRedraw \| LoseContext \| Shutdown)` | 視窗、`about:gpucrash`、結束 | `mojom::DisplayPrivate` |
| `InvalidateFrameSinkId`、`RegisterFrameSinkHierarchy`、`UnregisterFrameSinkHierarchy` | `WebContents`、`BrowserView` | `mojom::FrameSinkManager` |

路線圖列的四樣裡有三樣已經是這種：**主題的底色**是 `DisplayMsg::SetBackgroundColor(Color)`；**`about:gpucrash`** 是 `DisplayMsg::LoseContext`；**tile 的記憶體額度**是 Browser 自己算的（`crates/browser/src/gpu_memory.rs`），給 renderer 的放在 `RendererFlags`，給 Viz 的是啟動時的一個值（`SharedImageLimits`）。

### 訊息裡的 closure（7 個）

| 在哪裡 | closure | 現在做什麼 | 在哪條 thread 上被呼叫 |
| --- | --- | --- | --- |
| `RegisterFrameSinkId` 的 `BeginFrameObserver` | `send(BeginFrameArgs)` | 寫進那個 renderer 的通道（`CompositorMsg::BeginFrame`），或叫醒 Browser 的 UI thread（UI 自己的 sink） | `VizCompositorThread` |
| 同上 | `pixels_returned(Mailbox)` | `CompositorMsg::SharedImagePixelsReturned`，或 UI 自己的 `SharedImages` 池 | `CrGpuMain`（上傳完），`VizCompositorThread`（拒絕時） |
| 同上 | `context_lost()` | 那個 renderer process 的 shared image 配不出來：`CompositorMsg::ContextLost` 給它所有的 local root | `VizCompositorThread` |
| 同上 | `bad_message()` | 那個 process 要的 shared image 超過上限：`ContentsEvent::BadMessage`，UI thread 結束它 | `VizCompositorThread` |
| 同上 | `first_frame()` | `ContentsEvent::FirstFrame(sink)` 給 UI thread | `VizCompositorThread` |
| 同上 | `frame_token(u64, LocalSurfaceId)` | `ContentsEvent::FrameTokenChanged` 給 UI thread | `VizCompositorThread` |
| `DisplayMsg::RequestCopyOfOutput` 的 `CopyOutputRequest` | `callback(Option<CopyOutputResult>)` | automation 的截圖：在 callback 裡裁切、編成 PNG、回答 | `CrGpuMain` |

`scripts/sanity.py boundary` 的例外清單裡 `crates/protocol/src/viz.rs` 那一段就是這些（加上 `ContextProvider` 的 `Weak<dyn …>`），理由寫的是「browser and Viz」。`CopyOutputResult` 的 `pixels: Vec<u8>` 是另一張例外清單（訊息裡的位元組要是 `BigBuffer`）裡的一條。

### 啟動時交進去的

`viz::spawn_viz_compositor_thread_with_vsync` 的參數（`crates/shell/src/browser_window.rs` 呼叫）：

| 參數 | 是什麼 | 能不能過 process |
| --- | --- | --- |
| `rx: Receiver<VizMsg>` | 佇列的收的一端 | 運輸，換成通道 |
| `root_frame_sink`、`shared_image_limits`、`BeginFrameSource::new()` | 值 | 能 |
| `hit_test_observer` | closure：`ContentsEvent::HitTestRegions(regions)` 給 UI thread | 不能 |
| `vsync: Box<dyn VSyncSource>` | UI thread 從視窗的 handle 建的物件 | 不能 |
| `make_renderer` | closure：在 `CrGpuMain` 上建 `WgpuRenderer`，帶著 UI thread 建好的 presenter（視窗的 surface）、`Arc<GpuSharedImages>`、`on_failure` 的 closure | 不能 |

`make_renderer` 裡面還有兩個 closure：`on_failure(String)`（device 重建三次都失敗：視窗模式是 `ShellEvent::GpuFailed`，沒有視窗的模式是一個 channel）；presenter 的 `make_surface`（device lost 之後 `CrGpuMain` 向 UI thread 要一個新的 surface，**同步等回答**：`ShellEvent::MakeSurface(reply)`）。

### 共用的物件和 global

| 東西 | Browser 這一側怎麼用 |
| --- | --- |
| `Arc<viz::GpuSharedImages>`，當成 `Arc<dyn protocol::viz::ContextProvider>` | `add_context_lost_observer(Weak<dyn ContextLostObserver>)`：每個 `RenderProcessHost` 一個（轉成 `CompositorMsg::ContextLost`），工具列一個（`ShellEvent::ContextLost`），沒有視窗的模式一個。device lost 時 `CrGpuMain` 逐個呼叫 |
| `viz::gpu_context::instance_with()`、`instance()` | UI thread 用整個 process 的 wgpu instance 建視窗的 surface（`crates/shell/src/window.rs`） |
| `viz::gpu_context::adapter_info()` | automation 的 `SystemInfo.getInfo` 直接讀 global（`crates/shell/src/automation_session.rs`） |
| `viz_platform` 的視窗函式（`NativeWindowHandles`、`create_*_presenter`、`create_*_vsync_source`、`set_window_background_color`） | UI thread 直接呼叫；視窗是 Browser 的 |
| `viz::HitTestQuery` | `browser` 的 `InputRouter` 在 UI thread 上查；只是計算，資料是推過來的那一份 |

### 同步的

- Browser 問 Viz、等回答的：沒有。截圖是非同步的 callback；hit test 的資料是 Viz 變了才推（上面的 `hit_test_observer`），查詢在 Browser 本地。
- Browser 讀 Viz 的 global：`adapter_info()`。
- Viz 問 Browser、等回答的：`make_surface`。
- 結束時 `viz_thread.join()`。

### 自己跑 Viz 的地方

`viz::spawn_viz_compositor_thread*` 只有 `BrowserWindow` 呼叫（視窗和沒有視窗的模式）。其他地方自己收 `VizMsg`、直接驅動 `viz::Display` 和 `BeginFrameSource`，`BeginFrame` 是它們自己發的（虛擬的時間）：

- `crates/shell/src/headless.rs`（reftest、testharness 的 driver）。
- 測試：`crates/browser/tests/it/` 的 4 個檔案（`multi_local_root.rs`、`navigation.rs`、`origin_agent_cluster.rs`、`site_per_process.rs`），`crates/shell/tests/it/` 的 10 個（`broadcast_channel.rs`、`browser_view.rs`、`canvas.rs`、`clipboard.rs`、`fullscreen.rs`、`images.rs`、`ime.rs`、`site_per_process.rs`、`window_open.rs`、`workers.rs`）。

它們都從 `RegisterFrameSinkId` 裡拿出 `BeginFrameObserver` 來用。`RegisterFrameSinkId(` 在 `crates/` 裡出現 75 次。

### 啟動 child 的型別

| 型別 | 在哪裡 | 是不是 renderer 專用 |
| --- | --- | --- |
| `RendererProcess`（command、sandbox、要交的檔案、要不要清環境變數、啟動之後的 callback） | `browser` | 內容不是，只有名字是 |
| `RendererLauncher`（`InProcess`、`Process { start, wasm_engine }`、`Detached`） | `browser` | 是（script engine） |
| `ChildInit`（`RendererFlags`、字型的名字、`worker_only`） | `renderer` | 是：renderer 的第一則訊息 |
| `--type=renderer`（`RENDERER_PROCESS_SWITCH`）、`--type=renderer-sandbox-probe` | `shell` | 字串本身是通用的形狀，`main` 裡是兩個 `if` |
| `ipc::platform::spawn`、`spawn_in`、`spawn_handing`、`inherited` | `ipc` | 不是 |
| `renderer_sandbox::ChildSwitches`、`enter` | `shell` | 是（renderer 的 sandbox） |

renderer 的 process 在有第二條 thread 之前、讀通道之前就進 sandbox，照的是它的引數（`shell::start_renderer`）。`worker_only` 的 renderer 沒有 `LocalRoot`、沒有 compositor、不拿 `gpu`，sandbox 和一般的 renderer 一樣。

## 三家的做法

### 合成的一端對外說話：給 host 的和給 client 的

- **Chromium**：兩個介面。`FrameSinkManagerClient`（Viz 給 Browser 的 host）有 `OnFirstSurfaceActivation`、`OnAggregatedHitTestRegionListUpdated`、`OnFrameTokenChanged` 等；`CompositorFrameSinkClient`（Viz 給送 frame 的 client）有 `OnBeginFrame`、`DidReceiveCompositorFrameAck`、`ReclaimResources` 等，三個都帶還回來的資源。hit test 的資料變了才推整份，Browser 的 `HostFrameSinkManager` 每個 root 存一個 `HitTestQuery`，查詢不問 Viz（`components/viz/common/hit_test/hit_test_query.h`）。
- **Chromium 的同步呼叫**：`frame_sink_manager.mojom` 裡只有 `DestroyCompositorFrameSink` 是 `[Sync]`（只在銷毀 root 時同步用，註解：「to ensure the GL context/surface is destroyed before the platform window」）和 Android 的 `EvictBackBuffer`；`display_private.mojom` 一個都沒有。
- **Firefox**：`PGPU` 是 GPU process 和 parent 之間的；device reset 是 GPU 給 parent 的 async 訊息（`NotifyDeviceReset`），parent 重建 compositor。
- **machopo 現在**：`BeginFrameObserver` 的六個 closure 把這兩種混在一起；comment 已經各自寫了對應的 Chromium 名字。

### 讀回的像素怎麼回到要的人

| | 怎麼回 | 誰配置記憶體 | 沒回答時 |
| --- | --- | --- | --- |
| Chromium `CopyOutputRequest` | request 帶一個 `pending_remote<CopyOutputResultSender>`，callback 留在要的那個 process；結果的 bitmap 是 `BitmapInSharedMemory` | **送結果的一方**（Viz）序列化時配置、複製一次；收的一方直接用 mapping，檢查 mapping 不小於照 `ImageInfo` 算出來的大小 | callback 一定會跑：Viz 那邊的 request 被銷毀、或 pipe 斷了，都給一個空的、error 是 `kUnknown` 的結果 |
| Firefox `GetSnapshot` | **sync** 訊息，參數是一個 texture 的 actor，只回 `bool` | **要的一方**：跨 process 是 Shmem，同一個 process 是一般的記憶體 | `Send` 回 false，不畫、不重試 |
| Firefox `EndRecording` | async，像素是回答裡的 `BigBuffer` | 送結果的一方 | 【沒讀】 |
| Firefox Android `RequestScreenPixels` | 一對 async 訊息，帶 request 的號碼 | 要的一方（`AHardwareBuffer`） | actor 銷毀時 reject |
| WebKit `TakeSnapshot` | async 加 reply，回 `ShareableBitmap::Handle`（或 IOSurface 的 send right） | 回答的一方，給唯讀的 handle；收的一方用 checked 的算術算大小，mapping 太小就不建 | 【沒讀】 |
| WebKit `GetPixelBuffer`（GPU process 給 web process） | sync，回答是空的，像素寫進預先分享的記憶體 | 要的一方，留著重複用，不夠大才換 | — |

Chromium 跨 process 只支援 RGBA；因為那一次複製很貴，Viz 那一側把送結果的工作排到可以 block 的 thread pool。

### 同一個 process 時訊息有沒有序列化

- **Chromium**：有。現在的 mojo 產生的 binding 只有序列化一條路（`mojo/public/cpp/bindings/README.md`：「These calls immediately serialize their arguments」）；以前測試用的 `OverrideDefaultSerializationBehaviorForTesting` 在 main 上已經不存在。`--in-process-gpu` 時 Browser 這一側的程式是同一份（`GpuProcessHost::Init` 只在 `in_process_` 時改成開一條 `Chrome_InProcGpuThread`，一樣用 mojo invitation 接上，再假裝一次 `OnProcessLaunched()`）。
- **Firefox**：in-process 和 GPU process 都走 `PCompositorBridge`（`CompositorSession` 的註解：「provides access to a compositor without exposing whether or not it's in-process or out-of-process」）。同一個 process 的 channel 也是一對 port，IPDL 產生器一律產生寫入的程式【推論：所以參數照樣序列化；訊息物件本身用指標交過去】。沒有找到強制多序列化一次的開關。
- **WebKit**：沒有「GPU process 的工作在別的 process 裡用同一套訊息跑」的模式；關掉時走另一條直接的路徑（本地的 backend）。IPC testing API 是手動和 fuzz 用的，預設關，不是自動的 round trip。
- **machopo 現在**：同一個 process 時訊息是搬的（`RendererLauncher::InProcess` 的註解；`CompositorFrameSinkSender` 的 `Way::Local`）；renderer 那一邊沒有測試用的開關，靠 `crates/protocol/tests/it/boundary.rs` 在編譯時確認型別能序列化，和 renderer 是自己的 process 的那些測試。

### child 的種類和啟動

| | 種類怎麼告訴 child | 啟動的程式 | 只跑 worker 的 |
| --- | --- | --- | --- |
| Chromium | `--type=`：`renderer`、`gpu-process`、`utility`、`zygote`、`sandbox-ipc`；Browser 這一側另有 `content::ProcessType` 的 enum | `ChildProcessLauncher` 加 `ChildProcessLauncherHelper` 所有種類共用；每個種類給自己的 `SandboxedProcessLauncherDelegate`、command line、要交的檔案。GPU 和 utility 經過 `BrowserChildProcessHostImpl`，renderer 的 `RenderProcessHostImpl` 直接用 launcher | 還是 `renderer`（shared worker 從 `SiteInstance` 拿一般的 `RenderProcessHost`；`PROCESS_TYPE_WORKER_DEPRECATED` 已經廢棄） |
| Firefox | 命令列最後一個引數是種類的字串（`tab`、`gpu`、`rdd`、`utility`…），`GeckoProcessType` 的 enum | 一個類別 `GeckoChildProcessHost(GeckoProcessType)`；GPU 是它的子類別、自己設 sandbox 的等級，content 直接擁有它。sandbox 有一部分還是基底類別裡的 `switch (mProcessType)`（註解說該拿掉） | 同一個 `Content` 種類，用 `RemoteType` 的 `Kind` 區分（`WebServiceWorker`…） |
| WebKit | 每個種類一個執行檔（GLib）或一個 XPC service 的名字（Cocoa），不靠引數 | 一個 `ProcessLauncher`，`ProcessLaunchType { Web, Network, GPU, … }`；`AuxiliaryProcessProxy` 是每個種類的 proxy 的基底（啟動、連線、啟動完成之前的訊息先排著） | 一般的 `WebProcessProxy` 加狀態；service worker 的在啟動的選項裡多一個旗標 |

### 測試用的當掉

- Chromium：`chrome://gpucrash` 是 Browser 對 GPU process 送 `GpuService::Crash()`，沒有回答；`chrome://gpuhang` 是 `Hang()`。
- Firefox：`CrashProcess()`（GPU process 自己 `MOZ_CRASH`）、從外面 kill 的 `KillProcessForTesting`（不算進停用 GPU process 的次數）、`SimulateDeviceReset()`。
- WebKit：`terminateForTesting` 走閒置結束的路，不算當掉的次數。
- machopo 的 `about:gpucrash` 現在是 device lost（`DisplayMsg::LoseContext`）；要不要多一個真的結束 GPU process 的，是 GPU process 那一份的事。

## 選項的比較

### 1. Viz 往外的訊息怎麼表示、誰分送

| | A：帶編號的訊息，Browser 的表分送 | B：每個 sink 一個端點的值 | C：留著 closure，外面包一層 |
| --- | --- | --- | --- |
| 做法 | Viz 只認一條往外的路；訊息帶 `FrameSinkId` 或 request 的號碼；Browser 這一側一張表（sink → 給誰）照號碼分送 | `RegisterFrameSinkId` 帶一個「給這個 sink 的 client 的端點」，Viz 每個 sink 各寫各的 | `BeginFrameObserver` 不動，只在 GPU process 那一份裡另外寫一套 |
| 對照 | machopo 的 renderer 訊息現在就是這樣（`ToSink { frame_sink_id, msg }`、`Routed<M>`）；Firefox 的 `RequestScreenPixels` 帶號碼 | Chromium：每個 sink 一對 pipe（`pending_remote<CompositorFrameSinkClient>`） | — |
| `ipc` 要什麼 | 不用 | 一個 process 對另一個 process 要很多條通道，或在一條通道上多一層端點的編號 | 不用 |
| thread 模式的成本 | 每則多查一次表（一把沒有人搶的鎖） | 和現在一樣 | 和現在一樣 |
| GPU process 那一份 | 給 client 的那一類改走 renderer 的通道，照 sink 屬於哪個 process 選通道 | 端點跟著訊息走（RFC 0246 的那種值），renderer 重開時要重發 | 那時候才第一次知道哪裡過不了 process |

2026-12-19 確認：A，連同下面兩點（`README.md` 的已決定的事項第 1 條）。第 1 階段開始時改過：給 client 的那一類改成 B 的形狀（見下面「第 1 階段：host 的形狀」），A 留給給 Browser 的那一類。machopo 的 `ipc` 是一對 process 一條通道、訊息帶目的地，A 和它同一個形狀；B 是把 Mojo 的「每個介面一條 pipe」搬過來，`ipc` 沒有這個東西。C 等於不做這一份。

A 裡面再分一件事：往外的訊息是一個 enum，還是照 Chromium 分成「給 host 的」和「給 client 的」兩個型別。分兩個（`README.md` 的「詳細設計」）：GPU process 那一份裡，給 client 的那一類會直接從 GPU process 到 renderer（RFC 0245 的已決定的事項第 3 條），不經過 Browser，現在就分開，那時候搬的是一整個型別。

thread 模式下分送在哪條 thread 上做：原本定在送的那條 thread 上（Viz 的兩條 thread 直接呼叫 host 的入口），和現在的 closure 一樣，`BeginFrame` 不多繞一條 thread；放進佇列、由 Browser 的 UI thread 或 IO thread 取，`BeginFrame` 會被那條 thread 正在做的事擋住，不選。第 1 階段開始時改了：在送的那條 thread 上查，表就要給三條 thread 共用、要一把鎖；改成給 client 的不查表（Viz 拿著端點），給 Browser 的在 UI thread 上查（見下面）。

### 2. `CopyOutput` 的像素

| | A：`BigBuffer` | B：直接讀進通道的 region | C：要的一方先給記憶體 |
| --- | --- | --- | --- |
| 做法 | 結果是一則回答的訊息，像素那一欄是 `protocol::BigBuffer` | 讀回時向通道要一塊 region、直接寫進去；欄位是 `SharedBuffer`（tile 是 `RegionBuffer`，只能在 region 裡） | request 帶著一塊 Browser 配置的記憶體 |
| 對照 | Chromium（送結果的一方配置、複製一次）；Firefox 的 `EndRecording`；WebKit 的 `TakeSnapshot` | — | Firefox 的 `GetSnapshot`（sync）；WebKit 的 `GetPixelBuffer`（sync） |
| thread 模式 | `Vec<u8>` 變成 `Bytes`，不複製，和現在一樣 | 自己的記憶體，一樣 | 多一次配置 |
| 過 process 時 | 64 KiB 以上 codec 放進 region（有空的話），收的一方解的時候複製出來：比 B 多一次複製 | 讀的一方只能複製出來（對方還能寫） | 大小要先知道：輸出多大是畫的那一刻定的，Browser 送 `Resize` 和它之間有先後 |
| 規則 | 「訊息裡的位元組是 `BigBuffer`」的例外少一條；`protocol` 裡其他訊息的位元組都是它 | `protocol` 的訊息裡沒有欄位直接用 `SharedBuffer`；`RegionBuffer` 只有 tile 用，理由是流量控制 | 要新的「Browser 給 child 寫的、指定用途的 region」 |

2026-12-19 確認：A（`README.md` 的已決定的事項第 2 條）。標準是做法一致，不是效能：A 和其他訊息的位元組同一種型別，不加東西；B 省的那一次複製（800×600 的截圖是 1.9 MiB，比後面的 PNG 編碼小得多）不是要在意的。8K 的截圖（132 MiB）沒有空的 region 時放不進一則訊息（上限 128 MiB），會是「沒有結果」：region 夠不夠大是 GPU process 那一份接通道時的事。

結果的大小和像素的長度要對得上：現在收的一方用 `get` 讀、不會 panic，改成訊息之後在 Browser 的入口檢查一次（長度不是寬乘高乘 4 的當成沒有結果），之後的人不用各自防。

request 的號碼由 Browser 編；callback 留在 Browser 的表裡，Viz 只拿到號碼（Chromium 的 `CopyOutputResultSenderImpl` 也是把 callback 留在要的那個 process）。Viz 不在了時表被丟掉，等的人拿到「沒有結果」（Chromium 是空的結果，callback 一定會跑）。

### 3. 清單裡的每一項：這一份做，或留給 GPU process 那一份

2026-12-19 確認（`README.md` 的已決定的事項第 3 條）。

| 項目 | 哪一份 | 理由 |
| --- | --- | --- |
| `BeginFrameObserver` 的六個 closure | 這一份 | 路線圖 |
| `CopyOutputRequest` 的 callback 和像素 | 這一份 | 路線圖 |
| `hit_test_observer` | 這一份 | 給 host 的訊息之一；和 `FrameTokenChanged` 的先後要保持（先 hit test），兩者要在同一條路上 |
| `ContextProvider` 和 context lost 的 observer | 這一份 | 路線圖。原本是 Viz 送一則「device 沒了」、observer 的清單搬到 Browser 這一側；2026-12-20 改成 Viz 經過每個 sink 的端點直接告訴 client，observer 拿掉（`README.md` 的已決定的事項第 10 條） |
| `on_failure` | 這一份 | 給 host 的訊息之一，一個字串 |
| `adapter_info()` 的 global | 這一份 | Browser 讀 Viz 的 process 的 global，換成 Viz 建好 device 時送一則、Browser 留一份 |
| `SetBackgroundColor`、`LoseContext`、記憶體的額度 | 不用動 | 已經是值 |
| `viz::HitTestQuery` 在 Browser | 不用動 | 只是計算；Chromium 也在 host 查 |
| presenter、視窗的 surface、`make_surface`、`gpu_context::instance()` | GPU process 那一份 | 「畫面交給視窗」每個平台各選一種，是那一份最大的決定 |
| `vsync` 的物件 | GPU process 那一份 | 「VSync 的來源在哪一個 process」 |
| `viz_platform` 的視窗函式 | 不用動 | 視窗是 Browser 的 |
| headless 和測試自己跑的 `Display` | 跟著改介面，留在同一個 process | thread 模式一直留著（RFC 0245 的已決定的事項第 4 條）；headless 的 process 模式是那一份的範圍 |
| automation 的 callback 在 Viz 的 thread 上編 PNG | 這一份不動 → 第 2 階段開始前定 | 原本的理由：改成訊息之後它在 host 的入口被呼叫，thread 模式下還是 Viz 的 thread。第 1 階段把給 Browser 的訊息改到 UI thread 上分送之後不再成立（見下面「第 1 階段：host 的形狀」最後） |

### 4. child 的種類放在哪裡

| | A：引數的字串 | B：第一則訊息裡 | C：每個種類一個執行檔 |
| --- | --- | --- | --- |
| 做法 | child 看 `--type=<種類>` 知道自己是什麼；每個種類有自己的第一則訊息的型別 | 一個通用的第一則訊息，裡面的 enum 說種類 | `machopo-renderer`、`machopo-gpu` |
| 對照 | Chromium、Firefox | — | WebKit |
| 問題 | — | child 要在讀通道之前、只有一條 thread 時進 sandbox，而 sandbox 照種類不同：讀到訊息時已經太晚 | 多一個要建置、要找得到的執行檔；現在 renderer 就是同一個執行檔再跑一次 |

2026-12-19 確認：A（`README.md` 的已決定的事項第 4 條）。`browser` 現在不知道 `--type=` 這個字串：`shell` 給它的是「怎麼建 command」的 closure，測試（`crates/browser/tests/it/renderer_process.rs`）把自己再跑一次、用環境變數說角色；這個分工留著。Browser 這一側的 enum（Chromium 的 `content::ProcessType`、Firefox 的 `GeckoProcessType`）先不加：只有一個值、沒有程式讀它。`worker_only` 不併進種類：它是 renderer，sandbox 一樣，差別是 renderer 自己的第一則訊息裡的一個欄位；三家也都把只跑 worker 的當成同一種 process。

### 5. thread 模式下訊息要不要序列化

| | A：不序列化，只有型別的檢查和每個 variant 的 round trip | B：再加一個整合測試，兩個方向各插一次編碼和解碼 | C：執行時的開關，CI 開著跑一輪 | D：thread 模式一律序列化 |
| --- | --- | --- | --- | --- |
| 抓得到 | 型別不能序列化；某個值 round trip 之後不同 | 加上：整條路在真的 frame 上過得去（載入一頁、畫出來、截圖一樣） | 加上：所有情境 | 全部，一直 |
| 成本 | 最小 | 一個測試；裡面要放行 tile 那一則 | 一個要維護的開關和一輪 CI；同樣要放行 | 做不到：Browser 自己的 UI 的 tile 在同一個 process 裡沒有 region 可以放；另外每個 frame 多一次編碼和解碼 |
| 對照 | machopo 的 renderer 現在 | — | — | Chromium、Firefox |

2026-12-19 確認：A（`README.md` 的已決定的事項第 5 條）。草稿時的看法是 B，確認前對了程式之後改的：

- `CompositorFrameSinkMsg::CreateSharedImage` 的像素是 `RegionBuffer`，它的 `Serialize` 只接受這一端寫的通道 region，自己的記憶體回錯誤（`crates/ipc/src/shared_buffer.rs`）。thread 模式沒有通道，所以 B、C、D 都要放行這一則；D 因此做不到。
- `VizMsg::FrameSink` 裡的 `CompositorFrameSinkMsg` 是 renderer 送的，renderer 預設是自己的 process，Browser 的 IO thread 每則都解：最複雜的那一部分已經每次執行都過 process。
- 這一份新變成可序列化的是編號、`BeginFrameArgs`、`Mailbox`、frame token、hit test 的清單、截圖的結果、一個字串、GPU 的資訊。

B 比 A 多抓到的只有「有程式假設 Viz 說完、Browser 當場就處理了」；GPU process 做完之後預設的跑法就是真的過 process，每次執行都會碰到。

## 第 1 階段：host 的形狀

2026-12-19 確認：D（`README.md` 的已決定的事項第 6 條）。第 1 條原本的做法是 A。

限制：給 client 的訊息在 Viz 的兩條 thread 上產生（`BeginFrame`、context lost 在 `VizCompositorThread`；像素還回來在 `CrGpuMain`，上傳完），登記和作廢在 UI thread 上。

| | A：一張表，Browser 這一側共用 | B：兩張表 | C：Browser 的分送物件交給 Viz 的 thread | D：給 client 的端點交給 Viz，給 Browser 的在 UI thread 上查 |
| --- | --- | --- | --- | --- |
| 做法 | host 一張表（`RwLock`），Viz 的 thread 送的時候查，UI thread 登記和作廢時寫 | 給 Browser 的丟到 UI thread 在那裡查；給 client 的另一張表照 process 查，Viz 的 thread 讀 | Browser 的 host 整個由 `VizCompositorThread` 擁有，登記走另一條 Browser 自己的佇列 | `RegisterFrameSinkId` 帶 client 的端點，Viz 的表擁有它、`CrGpuMain` 在工作裡拿複製；給 Browser 的丟到 UI thread，表只在那裡 |
| 鎖 | 一把，在每個 `BeginFrame` 的路上 | 給 client 的那張一把 | 沒有 | 沒有 |
| 先後 | host 的方法保證 | 同 A | 另一條佇列和 `VizMsg` 的先後要另外保證 | 同一條佇列（和現在一樣） |
| GPU process 那一份 | 表改由 IO thread 查，鎖還在 | 給 client 的那張拿掉 | 分送物件搬到 Browser 的 IO thread，登記的佇列跟著改 | 端點換成 channel end；UI thread 上的表不動 |
| 能不能序列化 | 能 | 能 | 能（分送物件不在訊息裡） | 端點不能，`protocol::viz` 留一項例外 |

- **A 不選**：鎖的成本很小（`progress.md` 的「做過的檢查」），但 `CLAUDE.md` 的約定是擁有權先設計好、執行時的檢查不放在熱路徑上，而現在的程式已經是不用鎖的擁有方式：`VizCompositorThread` 自己的 `clients` 表（`crates/viz/src/thread.rs`），`CrGpuMain` 在 `CreateSharedImage` 的工作裡拿那一筆的複製（`observer: clients.get(&sink).cloned()`）。
- **C 的一條缺點寫錯過**：提出時寫的是「`CrGpuMain` 也要一份，得再一份表要同步或繞回 `VizCompositorThread`」。其實 C 也能照現在的做法在工作裡帶那一筆的複製，兩個問題都不會有；C 和 D 在這點上一樣。C 不選是因為表裡的另外三列。
- **Chromium**（2026-12-19 的 main，寫 RFC 的人自己讀的）：`HostFrameSinkManager` 的標頭寫明「to be used from the UI thread」，`OnFirstSurfaceActivation`、`OnFrameTokenChanged` 查 `frame_sink_data_map_`，查不到就不理；`HostFrameSinkManager::CreateFrameSink` 把 renderer 給的 `PendingRemote<CompositorFrameSinkClient>` 原樣交給 Viz 的 `CreateCompositorFrameSink`；`CompositorFrameSinkImpl` 拿著 `Remote<CompositorFrameSinkClient>`，`CompositorFrameSinkSupport` 直接呼叫 `client_->OnBeginFrame`、`ReclaimResources`、`DidReceiveCompositorFrameAck`。每一則還是經過 mojo：ipcz 的 `Router` 在 `router.cc` 裡用了 36 次 `absl::MutexLock`，鎖在 pipe 裡面，不在表上。
- **`CrGpuMain` 的複製**：現在每上傳一塊 tile 複製一次 `BeginFrameObserver`（六個 `Option<Arc<dyn Fn>>`），之後是一個端點：包著 `CompositorSender`（同一個 process 的是 crossbeam 的 `Sender`，自己一個 process 的是 `ChannelLink`，即 `Link(Arc<Inner>)`）。工作還在 `CrGpuMain` 上時 sink 被作廢，手上的複製照樣把像素還給 renderer，和現在一樣。

**做的時候改的**（2026-12-20，`README.md` 的已決定的事項第 8 條）：D 的「給 Browser 的在 UI thread 上查表」裡，sink 的表沒有做：給 Browser 的訊息照 sink 的號碼（`client_id = 分頁的號碼 + 1`）算出分頁，分頁的 frame tree 本來就記著哪些 sink 是它的、屬於哪個 renderer。UI thread 上的表只剩第 2 階段的截圖的 callback、context lost 的 observer 和 `GpuInfo`。

**跟著出現、第 2 階段開始前要定的**（2026-12-20 確認：在 UI thread 上做完，`README.md` 的已決定的事項第 9 條）：截圖的結果是給 Browser 的訊息，改在 UI thread 上分送之後，automation 的 callback（`crates/shell/src/automation_session.rs` 的兩處：裁切、編 PNG、base64）會在 UI thread 上跑，現在是在 `CrGpuMain` 上。headless 的兩處（`crates/shell/src/headless.rs`）只把結果存起來。

**第 2 件：「第一次 activation」由誰判斷**（2026-12-19 確認：`Display` 判斷，`README.md` 的已決定的事項第 7 條）。現在每個驅動 Viz 的地方各自留一個 `first_frames` 集合（`grep -rn first_frames crates`：`crates/viz/src/thread.rs`、`crates/shell/src/headless.rs`、`shell` 的三個測試檔）；這一份這些地方都要改，改成轉交 `Display` 回傳的訊息，比各自翻譯少一份重複。

## 第 3 階段：同一個 process 的 GPU launcher 帶什麼

2026-12-20 確認：A（`README.md` 的已決定的事項第 11 條）。

限制：用 `BrowserWindow` 的只有兩個地方（`crates/shell/src/window.rs` 的視窗、`crates/shell/src/windowless.rs`），建的都是 `WgpuRenderer`；`browser` 本來就依賴 `viz`（hit test 的查詢），`viz` 本來就依賴 `wgpu`。`DirectRenderer` 有九個帶預設值的方法。

| | A：closure 回傳 `WgpuRenderer` | B：`Box<dyn DirectRenderer>` | C：泛型 `GpuLauncher<F>` | D：embedder 的 factory |
| --- | --- | --- | --- | --- |
| 做法 | `GpuLauncher::InProcess { make_renderer, vsync }`，host 呼叫 `viz` 的 spawn | 同 A，closure 回傳抹掉型別的 renderer | 同 A，型別參數一路到 `BrowserWindow::start<R, F>` | `shell` 給一個自己呼叫 `viz` 的 spawn 的 closure，host 只叫它 |
| 加的 | 無 | `viz` 裡轉送每個方法的 impl | enum 的型別參數 | 接收端、啟動參數、往 Browser 的路都經過 embedder |
| 問題 | 不能經過 `BrowserWindow` 塞假的 renderer（現在沒有人要） | 少轉一個有預設值的方法會安靜地用預設值 | process 那一種用不到型別參數 | 「誰啟動 Viz」分到兩個 crate |
| 對照 | — | — | — | Chromium 的 `GpuMainThreadFactory` |

三家（main，2026-12-20，讀的檔案在「參考資料」）：

- **Chromium**：`GpuProcessHost` 的建構子在 `--single-process` 或 `--in-process-gpu` 時設 `in_process_`，兩種都建 `BrowserChildProcessHostImpl`；`Init()` 在同一個 process 時用 `GetGpuMainThreadFactory()` 建 `in_process_gpu_thread_`、經過 `process_->GetInProcessMojoInvitation()` 接上，否則 `LaunchGpuProcess()`，之後兩種一樣綁 `VizMain`。factory 由 `content_main_runner_impl.cc` 的 `RegisterMainThreadFactories()` 登記（`CreateInProcessGpuThread`）；標頭沒寫理由，是 `content/DEPS` 的 `"-content"` 讓 `content/browser` 不能 include `content/gpu`。`InProcessGpuThread::Init` 建的是 GPU process 那一份 `GpuChildThread`，差別只在 `GpuInit::InitializeInProcess`。Browser 給 Viz 的只有視窗的 handle（`viz_process_transport_factory.cc` 的 `root_params->widget = compositor->widget()`）；`RootCompositorFrameSinkImpl::Create` 呼叫 `OutputSurfaceProvider::CreateOutputSurface(params->widget, ...)`，`Display` 自己建 `SkiaRenderer`。
- **Firefox**：`GPUProcessManager::CreateTopLevelCompositor` 有 GPU process 時 `CreateRemoteSession`，否則 `InProcessCompositorSession::Create`；後者交的是 widget（`CompositorWidget::CreateLocal`），renderer 由 render thread 自己建（`WebRenderAPI` 的 `RenderCompositor::Create(std::move(aWidget), ...)`、`RendererOGL`），和 GPU process 裡同一段。
- **WebKit**：`GPUProcessProxy::getOrCreate` 一定啟動另一個 process（`ProcessLauncher::ProcessType::GPU`）；GPU process 關掉的那幾種畫，由 WebContent process 自己畫（`WebProcess::shouldUseRemoteRenderingFor`），不是在 UI process 裡的 thread。

同時確認的三件（「詳細設計」和第 4 條已經寫了，開始前列出來）：

- **不認得的 `--type=`**：Chromium 的 `RunOtherNamedProcessTypeMain` 交給 embedder 的 `RunProcess`，沒人認的在 debug build 是 `DCHECK` 失敗，沒有訊息；Firefox 的 `SetGeckoProcessType` 是 `MOZ_CRASH("aProcessTypeString is not valid.")`；WebKit 每個種類一個執行檔，種類是編譯時的型別參數（`AuxiliaryProcessMain.h`），沒有這種情況。machopo 印一行錯誤、以結束碼 2 結束（`shell` 打錯參數的結束碼）。
- **啟動參數的值**：Chromium 的 GPU process 在命令列上拿 `--gpu-preferences`（`GpuPreferences` 序列化再 base64），`FrameSinkManagerParams`（`viz_main.mojom`：`restart_id`、activation 的 deadline、兩端的 pipe、debug 的設定）是之後的 mojo 呼叫。machopo 的 `VizInit` 是 root 的 sink 和 shared image 的上限，`viz` 的 spawn 收它。
- **共用的啟動程式**：Chromium 的 `ChildProcessLauncher` 收 command line、sandbox 的 delegate 和要交的檔案。machopo 搬的是 `RenderProcessHost::launch_inner` 裡從 `start()` 到 `started(child.id())` 的那一段；`end_child` 不搬（它等 renderer 送給別人、還沒被拿走的 bytes）。

## 行為上會不一樣的地方

設計的目標是行為不變，下面這兩處照設計會有差別，都不該看得出來，實作時各寫一個測試：

- **Browser 已經作廢的 sink**：現在 Viz 處理到 `InvalidateFrameSinkId` 之前還會呼叫那個 sink 的 closure（`BeginFrame` 寫給已經不要的 local root、`FirstFrame` 給 UI thread）。原本的設計是改成表之後，Browser 送出作廢時就拿掉那一筆，之後到的給 Browser 的訊息在入口丟掉。sink 的表沒有做（第 8 條）：之後到的照舊到分頁，分頁照現在的檢查不理不是它的 sink 的，和現在一樣。給 client 的也照舊：Viz 處理到作廢之前還會經過端點送（第 1 階段的 D）。
- **不認得的號碼**：訊息裡的 `FrameSinkId` 不是任何分頁的、或 request 的號碼表裡沒有時丟掉，不 panic。thread 模式下這只會是上面那種先後；GPU process 之後這是 Browser 不信任的輸入（RFC 0245 的已決定的事項第 5 條），入口現在就照那樣寫。

## 沒確認的

- Chromium 的 GPU 的資訊怎麼到 Browser：【沒讀】。context lost 怎麼到 client 2026-12-20 讀了（`README.md` 的已決定的事項第 10 條）：每個 command buffer 的 `gpu_channel.mojom` 的 `CommandBufferClient::OnDestroyed`，到 client 的 `ContextProviderCommandBuffer::OnLostContext`，不經過 Browser。
- `VizMsg` 和往外的訊息能不能都有編譯時的長度上限（`MaxWireLen`）：`VizMsg` 和 `DisplayMsg` 現在沒有（`CompositorFrameSinkMsg` 有，因為它從 renderer 來）；往外的訊息裡 hit test 的清單（renderer 給的那一份條數有上限，聚合之後的沒查）、`on_failure` 的字串、截圖的像素要各自看。這一份只要求能序列化；上限在接到通道時（GPU process 那一份）一定要有，做得到的這一份先做。
- 自己跑 Viz 的 14 個測試檔和 `headless.rs` 改起來是不是都只是機械的替換：只讀了 `headless.rs`，其他只看了 grep 的結果。

## 參考資料

- Chromium（main，2026-12-19）：`services/viz/public/mojom/compositing/copy_output_request.mojom`、`copy_output_result.mojom`、`bitmap_in_shared_memory.mojom`、`compositor_frame_sink.mojom`；`services/viz/public/cpp/compositing/copy_output_request_mojom_traits.cc`、`bitmap_in_shared_memory_mojom_traits.cc`；`services/viz/privileged/mojom/compositing/frame_sink_manager.mojom`、`display_private.mojom`；`services/viz/privileged/mojom/gl/gpu_service.mojom`；`components/viz/common/frame_sinks/copy_output_request.cc`；`components/viz/host/host_frame_sink_manager.h`、`host_frame_sink_manager.cc`；`components/viz/service/frame_sinks/compositor_frame_sink_impl.h`、`compositor_frame_sink_support.cc`；`third_party/ipcz/src/ipcz/router.cc`；`components/viz/service/hit_test/hit_test_aggregator.cc`；`mojo/public/cpp/bindings/README.md`；`content/browser/gpu/gpu_process_host.cc`、`gpu_main_thread_factory.cc`；`content/gpu/in_process_gpu_thread.cc`；`content/public/common/content_switches.cc`、`process_type.h`；`content/browser/child_process_launcher.h`、`child_process_launcher_helper.h`、`browser_child_process_host_impl.h`；`content/browser/worker_host/shared_worker_service_impl.cc`；`content/browser/renderer_host/debug_urls.cc`。
- Firefox（main，2026-12-19）：`gfx/layers/ipc/PWebRenderBridge.ipdl`、`PCompositorBridge.ipdl`、`PCompositorBridgeTypes.ipdlh`、`PUiCompositorController.ipdl`；`gfx/layers/wr/WebRenderLayerManager.cpp`、`WebRenderBridgeParent.cpp`；`gfx/layers/BufferTexture.cpp`；`gfx/ipc/CompositorSession.h`、`InProcessCompositorSession.cpp`、`GPUProcessManager.cpp`、`GPUProcessHost.cpp`、`PGPU.ipdl`、`GPUParent.cpp`；`ipc/glue/MessageChannel.cpp`、`NodeController.cpp`、`GeckoChildProcessHost.h`、`GeckoChildProcessHost.cpp`；`xpcom/geckoprocesstypes_generator/geckoprocesstypes/__init__.py`；`dom/ipc/RemoteType.h`、`ContentParent.cpp`。
- WebKit（main `40eb125f`）：`Source/WebKit/WebProcess/WebPage/WebPage.messages.in`、`WebPage.cpp`；`Source/WebKit/Shared/graphics/ImageBufferBackendHandle.h`；`Source/WebCore/platform/graphics/ShareableBitmap.cpp`；`Source/WebKit/GPUProcess/graphics/RemoteImageBuffer.messages.in`、`RemoteImageBuffer.cpp`；`Source/WebKit/UIProcess/Launcher/ProcessLauncher.h`、`glib/ProcessLauncherGLib.cpp`、`cocoa/ProcessLauncherCocoa.mm`；`Source/WebKit/UIProcess/AuxiliaryProcessProxy.h`、`AuxiliaryProcessProxy.cpp`、`WebProcessProxy.h`；`Source/WebKit/WebProcess/WebCoreSupport/WebChromeClient.cpp`；`Source/WebKit/Shared/IPCTester.cpp`；`Source/WebKit/UIProcess/WebProcessPool.cpp`、`GPU/GPUProcessProxy.cpp`。
- 第 2 階段開始時讀的（main，2026-12-20；已決定的事項第 9、10 條）：Chromium 的 `content/browser/devtools/protocol/page_handler.cc`（`PageHandler::ScreenshotCaptured`，原文）、`content/browser/renderer_host/delegated_frame_host.cc`、`services/viz/public/cpp/gpu/context_provider_command_buffer.cc`、`gpu/ipc/client/command_buffer_proxy_impl.cc`、`gpu/ipc/common/gpu_channel.mojom`；Firefox 的 `remote/shared/Capture.sys.mjs`、`remote/webdriver-bidi/modules/root/browsingContext.sys.mjs`、`remote/marionette/actors/MarionetteCommandsParent.sys.mjs`、`gfx/ipc/GPUProcessManager.cpp`、`gfx/ipc/PGPU.ipdl`、`dom/ipc/PContent.ipdl`；WebKit 的 `Source/WebKit/UIProcess/Automation/WebAutomationSession.cpp`、`cocoa/WebAutomationSessionCocoa.mm`、`skia/WebAutomationSessionSkia.cpp`、`cairo/WebAutomationSessionCairo.cpp`、`Source/WebKit/GPUProcess/graphics/RemoteGraphicsContextGL.cpp`、`Source/WebKit/WebProcess/GPU/graphics/RemoteGraphicsContextGLProxy.messages.in`、`Source/WebKit/WebProcess/GPU/GPUProcessConnection.cpp`。截圖那一部分有的是讀的 agent 看到的摘要，不是原文：Firefox 的 `WindowGlobalParent::DrawSnapshot`、WebKit 的 `WebAutomationSessionProxy::takeScreenshot`。
- 第 3 階段開始時讀的（main，2026-12-20；已決定的事項第 11 條）：Chromium 的 `content/browser/gpu/gpu_process_host.cc`、`gpu_main_thread_factory.h`、`content/app/content_main_runner_impl.cc`、`content/DEPS`、`content/gpu/in_process_gpu_thread.cc`、`gpu_main.cc`、`content/browser/compositor/viz_process_transport_factory.cc`、`components/viz/service/frame_sinks/root_compositor_frame_sink_impl.cc`、`components/viz/service/display_embedder/output_surface_provider_impl.cc`、`services/viz/privileged/mojom/compositing/frame_sink_manager.mojom`、`services/viz/privileged/mojom/viz_main.mojom`、`gpu/config/gpu_switches.cc`；Firefox 的 `gfx/ipc/GPUProcessManager.cpp`、`InProcessCompositorSession.cpp`、`gfx/layers/ipc/CompositorManagerParent.cpp`、`gfx/webrender_bindings/WebRenderAPI.cpp`、`ipc/app/MozillaRuntimeMain.cpp`、`mozglue/misc/ProcessType.cpp`、`toolkit/xre/nsEmbedFunctions.cpp`；WebKit 的 `Source/WebKit/UIProcess/GPU/GPUProcessProxy.cpp`、`Source/WebKit/WebProcess/WebProcess.cpp`、`Source/WebKit/UIProcess/Launcher/glib/ProcessLauncherGLib.cpp`、`Source/WebKit/Shared/glib/ProcessExecutablePathGLib.cpp`、`Source/WebKit/Shared/AuxiliaryProcessMain.h`、`Source/WebKit/UIProcess/Launcher/cocoa/ProcessLauncherCocoa.mm`。

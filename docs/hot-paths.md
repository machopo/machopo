# 熱路徑

renderer 和 Browser、Viz、network service 之間常走的路：一個子資源、一則 renderer 之間的訊息、一個畫面、一個輸入事件、renderer 停下來等 Browser 的每一個地方。每一條路寫它送幾則訊息、經過哪幾條 thread、大的內容複製幾次、會不會同步等，以及 Chromium 怎麼走同一條路、哪個測試數著。

吞吐量和延遲（一個大的 body 多快到頁面、一則小訊息來回多久）不在這裡，用 `bench.py ipc` 量（`docs/benchmarks.md`）。

數字是 renderer 在自己的 process 時（`machopo` 的預設）的；renderer 是 Browser 的 thread 時（`--single-process`）沒有兩邊的 IO thread 那一站，訊息裡的位元組大多不複製，不一樣的地方寫在那一列。Viz 是自己的 GPU process 時（預設，測試也是）的：renderer 和 Viz 之間的走 renderer 到 GPU process 的通道，不經過 Browser（GPU process 的 IO thread 那一站），Viz 和 Browser 之間的每一則經過通道（GPU process 的 IO thread，回來的經過 Browser 的 IO thread）；Viz 是 Browser 的 thread 時（`--in-process-gpu`）renderer 送給 Viz 的經過 Browser 的 IO thread，Viz 和 Browser 之間的不經過通道，新的 tile 的像素一樣在通道的 region 裡、不複製。網頁的 tile 都算由 CPU 畫（測試是這樣）；由 GPU process 上色時（有顯示卡時的預設）不送像素，改送算好的形狀，見 `docs/architecture.md` 的「網頁的 tile 可以由 GPU process 上色」。Chromium 那一欄是讀它的 main 的原始碼（2026-12-13）得來的，沒有量。

## 怎麼數

`shell` 的整合測試 `hot_paths`（`crates/shell/tests/it/hot_paths.rs`）開 `MACHOPO_TRACE` 跑 machopo，頁面在做那件事的前後各放一個 mark，測試讀 Browser 和每個 renderer process 的 trace，數兩個 mark 之間開始的這幾種 slice，一種一行，和寫死的清單比，多一則、少一則、換了 thread 都失敗：

| slice | 在哪裡 | 數的是 |
| --- | --- | --- |
| `Send <訊息>` | 送訊息的地方：renderer 給 Browser 的（`protocol` 的 `BrowserSender`）、給 Viz 的（`protocol` 的 `CompositorFrameSinkSender`），Browser 給 renderer 的 main thread 的（`renderer` 的 `RendererSender`）、給 compositor 的（`compositor` 的 `CompositorSender`），GPU process 給 renderer 的 compositor 的（`viz` 的 `viz_main`） | 一則訊息，在送的 thread 上 |
| `Receive <訊息>` | 每一條拿訊息來做事的 thread：Browser 的 IO thread（`IoThreadHost`，和 process 的通道的 `ChannelHost`）、UI thread（`BrowserView`）、Viz 的 thread；GPU process 的 IO thread（renderer 的通道的 `FromRenderer`）；renderer 的 IO thread（`ChildHandler`，GPU process 的通道的 `FromGpu`）、main thread、compositor thread、worker 的 thread | 訊息經過的每一站：一則訊息有幾個 `Receive`，就交給了幾條 thread |
| `SyncCall` | renderer 的 main thread（`MainThreadScheduler::sync_call_of`）和 worker 的 thread（`load_with_timeout`）停下來等 Browser 的回答 | 一次同步等 |
| `ipc::Copy…` | `ipc` 複製訊息的位元組的每一處（`crates/ipc/README.md` 的「複製在 trace 裡」） | 一次複製和它的位元組數 |
| `ipc::NewRing`、`ipc::DropRing` | Browser 為一個 renderer 的 data pipe 建一塊共用記憶體的 ring、放掉一塊空著的（同一節） | 建了或放掉幾塊、各多長 |

訊息的名字是它的 enum 和 variant（`protocol::message_name`，只在開了 trace 時算），所以 `Send RendererHostMsg::FetchResource` 一種一個名字，和 Chrome 的 trace 一個 mojo method 一個名字一樣。同步等的回答直接交給等著的 thread，不是一個 task，所以沒有 `Receive`。

數不到的：`ipc` 以外的複製（renderer 把串流的 body 一段一段接起來、交給 script 的 `ArrayBuffer`，renderer 是 thread 時 Viz 把 tile 的像素放進 GPU 的 staging buffer 的 `SharedImage::StageCopy`：像素在 renderer 自己的記憶體裡，不經過 `ipc`；renderer 是 process 時這一次是 `ipc::CopyFromSharedBuffer`）；Browser 自己的 thread 之間的 task（IO thread 交給 network service 的 thread）；renderer 自己的 thread 之間不是訊息的交接（compositor 交給 main thread 的輸入事件）。mark 的時間照規格粗化到 100 µs，所以測試在 mark 和要數的事之間留幾 ms 的空檔，或把 mark 對齊到它所在的 main frame 的開頭。

## 子資源

| 路 | machopo | Chromium | 測試 |
| --- | --- | --- | --- |
| 不串流的子資源（1 KiB 的 classic script） | 3 則：`FetchResource`（main → Browser 的 IO thread，交給 network service），`ResourceResponseHead`（標明由 IO thread 收齊）帶著回應的開頭和 data pipe，`ResourceComplete`（network service 的 thread → renderer 的 IO thread）；body 在 pipe 裡（一段），和串流的 body 一樣經過 Browser 的 IO thread。renderer 的 IO thread 收齊之後交給 main 一則 `ResourceResponse`。body 複製 2 次：Browser 的 IO thread 寫進 pipe 的 ring（共用記憶體）、renderer 的 IO thread 從 ring 直接讀到 body 的後面，沒有另外接成一塊的那一次。renderer 的第一條 pipe 建它的 ring（network service 的 thread 放回應的開頭時；body 的長度知道，所以是最小的 64 KiB），之後的 pipe 用空出來的那一塊，不再建（第二個 script 的計數裡沒有 `ipc::NewRing`）。thread 模式：network service 的 thread 寫 pipe 時收齊，交給 main 一則，不經過 IO thread，不複製 | renderer 直接連 network service，不經過 Browser：`CreateLoaderAndStart`，`OnReceiveResponse` 帶著 data pipe，`OnComplete`，共 3 則；同一個載入另外給 Browser 的有 `CodeCacheHost.FetchCachedCode`（script 才有，一來一回）、`SubresourceResponseStarted`、`ResourceLoadComplete`。答案從 IO thread 到一條背景的 sequence（`BackgroundResourceFetch`，預設開；script 在那裡讀 body），再一個 task 到 main。body 從 net 的 staging buffer 複製進 data pipe（共用記憶體的環狀緩衝區）、從 pipe 複製進 `SharedBuffer`，共 2 次 | `a_small_script` |
| 大的不串流的子資源（1 MiB 的 script） | 和 1 KiB 的一樣 3 則，body 在 data pipe 裡一段一段送，每一段複製 2 次（寫進 ring、讀出來）；ring 是 pipe 的容量那麼長（512 KiB，比 body 短）；IO thread 收齊之後交給 main 一則 `ResourceResponse`。thread 模式同上 | 同上 | `a_large_script` |
| 串流的 body（`fetch()` 1 MiB，`arrayBuffer()`） | 3 則：`FetchResource`，`ResourceResponseHead`、`ResourceComplete`（network service 的 thread → renderer 的 IO thread → main）。body 在 data pipe 裡：Browser 的 IO thread 一段一段寫進 ring、用通道自己的控制訊息說寫了多少（段數看網路一次讀到多少），每一段複製 2 次：寫進 ring、讀串流的 thread（main）讀出來（renderer 的 IO thread 只被告知寫了多少）；之後在 renderer 裡接起來、交給 script 的不在數裡。thread 模式：不複製 | 訊息同上一列（`fetch()` 也查一次 code cache，WebAssembly 的）。data pipe 本身是共用記憶體，沒有一段一則的訊息；body 複製 3 次：進 pipe、pipe 到 `SharedBuffer`、`SharedBuffer` 到 `DOMArrayBuffer`（沒讀的 body 放了 50 ms 時多一次） | `a_streamed_body` |
| `fetch()` 上傳 1 MiB | 3 則：`FetchResource`（main → Browser 的 IO thread，交給 network service），回應的 `ResourceResponseHead`、`ResourceComplete`。body 不在訊息裡（請求的訊息最多帶 64 KiB）：network service 的 thread 送出請求時向 renderer 拉，用通道自己的控制訊息要，不是訊息；它建一塊拉取用的 ring（512 KiB，Browser 建、renderer 寫），renderer 的 IO thread 寫進去、network service 的 thread 讀出來交給連線，複製 2 次。每一次嘗試（307、308 轉址、401、重試）再拉一次。thread 模式：位元組就在手上，不複製 | 1 則 `CreateLoaderAndStart`（renderer 直接給 network service）帶著 `ResourceRequestBody`：位元組是 `BigBuffer`，超過 64 KiB 時 renderer 放進共用記憶體，network service 解碼時複製進自己的 `std::vector`（`url_request_mojom_traits.cc`，2026-12-16 讀），之後從那裡送出、重送；回應同不串流的子資源 | `an_upload` |
| 登記並讀 1 MiB 的 blob 網址（`fetch(URL.createObjectURL(blob))`，blob 在頁面的記憶體裡） | 4 則：`RegisterBlobUrl`（main → Browser 的 IO thread，不等回答），`FetchResource`，回應的 `ResourceResponseHead`、`ResourceComplete`。blob 不在登記的訊息裡：IO thread 收到時照長度扣那個 renderer 的 blob 預算，network service 的 thread 向 renderer 拉一次（和上傳一樣用通道自己的控制訊息要，一塊 512 KiB 的拉取用的 ring，renderer 的 IO thread 寫），放進 blob storage；讀網址的載入等它拉完，之後從 blob storage 讀，和串流的 body 一樣由 Browser 的 IO thread 寫進 data pipe 的 ring、main 讀出來。複製 4 次：拉進來、讀出去各 2 次（寫進 ring、讀出來）；拉進來的放進預留的一塊，不再接。thread 模式：拉進 blob storage 時複製 1 次（不經過 ring，不在數裡），讀的時候不複製 | `new Blob` 時就交給 Browser：`BlobRegistry.Register` 帶著 `BytesProvider`，超過 250 KiB 的 Browser 先扣預算、再用 `RequestAsStream` 要（data pipe，最多 10 MiB），複製 2 次；`createObjectURL` 是同步的 `BlobURLStore.Register`（帶 blob 的 remote，不帶位元組）。讀：建 `Request` 時 `ResolveAsURLLoaderFactory`，再 `CreateLoaderAndStart`，Browser 的 `BlobURLLoader` 從 blob 寫進 data pipe，`OnReceiveResponse`、`OnComplete`（`blob_memory_controller.cc`、`blob_transport_strategy.cc`、`blob_utils.h`、`public_url_manager.cc`、`blob_url_store.mojom`、`request.cc`、`blob_url_loader.cc`，2026-12-16 讀） | `a_blob_url_registered_and_read` |
| worker 的 `fetch()`（1 KiB） | 3 則：worker 的 thread 送 `FetchResource`，`ResourceResponseHead`、`ResourceComplete`（network service 的 thread → renderer 的 IO thread → worker 的 thread，各是一個 task）；body 在 data pipe 裡，一段，複製 2 次；pipe 用 worker 自己的 script 用過的 ring，不再建 | 同不串流的子資源：worker 也直接連 network service | `a_workers_fetch` |
| worker 的 `importScripts`（1 KiB） | worker 的 thread 送 `FetchResource`、停下來等（`SyncCall`）；`ResourceResponseHead`、pipe 和 `ResourceComplete` 到 renderer 的 IO thread，它收齊之後把一則 `ResourceResponse` 直接交給等著的 worker。worker 自己的 script：main 送 `DedicatedWorkerCreated`，Browser 送 `DedicatedWorkerScript`（回應的開頭和 pipe）和 `ResourceComplete`，renderer 的 IO thread 收齊之後把一則 `DedicatedWorkerScript` 交給 worker 的 thread。body 複製 2 次；兩個 body 的 pipe 用同一塊 ring（worker 的 script 收齊、它的 pipe 放掉之後才跑，才 `importScripts`），建一塊 | 同步的載入（`WorkerClassicScriptLoader::LoadSynchronously` → `ResourceLoader::RequestSynchronously`）：worker 的 thread 等另一條 thread 上的載入，和同步 XHR 同一條路 | `a_workers_imported_script` |
| WebSocket 開線並收 1 MiB binary 訊息 | 2 則控制訊息：`Open`（main → Browser 的 IO thread，交給 network service）與 `Opened`（帶著 256 KiB 的下行 data pipe，network service 的 thread → renderer 的 IO thread → main）；1 MiB payload 全走 data pipe 帶內 4-byte 標頭串流，控制通道 0 則 payload 或額度訊息。跨行程複製 2 次：Browser 的 IO thread 寫進 256 KiB ring、renderer 的 main 直接讀進組裝緩衝區（之後交給 script 的 `ArrayBuffer` 不在數裡）。thread 模式：不複製、不建 ring | `WebSocketConnector.Connect` 經 Browser 授權後由 network service 直接回 `OnOpeningHandshakeStarted`／`OnFinishOpeningHandshake` 並附上 131,000 B `mojo::DataPipe`；payload 走 data pipe 複製 2 次，但每段另外在 mojo 控制通道送一則 `OnDataFrame(fin, type, data_length)` | `a_websocket_message` |

## renderer 之間

| 路 | machopo | Chromium | 測試 |
| --- | --- | --- | --- |
| 對別的網站的 iframe `postMessage` 1 MiB 的 `ArrayBuffer`（它回一個數字） | 每個方向 2 則：`RouteMessageEvent`（送的 renderer 的 main → Browser 的 IO thread → UI thread），`PostMessageEvent`（UI thread → 收的 renderer 的 IO thread → main）。內容在共用記憶體裡複製 3 次：寫進送的一方的通道的 region、Browser 複製進收的一方的通道的 region、收的一方讀出來（序列化和反序列化不在數裡）。renderer 的第一則大訊息還沒有 region：內容留在送的一方，Browser 經 data pipe 拉過去、交給收的一方（它這時要一塊）。thread 模式：只有讀出來的那一次 | 每個方向 2 則，經過同樣的 thread：`RemoteFrameHost.RouteMessageEvent`，Browser 的 UI thread 上的 `RenderFrameProxyHost` 轉成 `LocalFrame.PostMessageEvent`。內容是 `BigBuffer`（超過 64 KiB 在共用記憶體裡）：序列化之後複製進共用記憶體、Browser 讀出來、轉送時再複製進新的共用記憶體、收的一方複製出來，4 次，加上序列化和反序列化。`MessagePort` 的訊息經過 Browser 一次，之後兩個 renderer 直接連（ipcz） | `a_large_message_to_another_sites_frame` |

## 畫面

| 路 | machopo | Chromium | 測試 |
| --- | --- | --- | --- |
| 一個畫面，重畫一塊 tile（`requestAnimationFrame` 每次移動一個元素） | 5 則：`BeginFrame`（Viz 的 thread → renderer 的 IO thread → compositor），`CreateSharedImage`（新的 tile）、`DestroySharedImage`（放掉舊的）、`SubmitCompositorFrame`（compositor → GPU process 的 IO thread → Viz；Viz 是 Browser 的 thread 時經過 Browser 的 IO thread），`SharedImagePixelsReturned`（GPU 的 thread → renderer 的 IO thread → compositor）。tile 的像素畫在通道的共用記憶體裡，GPU 的 thread 複製 1 次到 GPU 的 staging buffer（256 KiB）。thread 模式：一樣的 5 則，不經過 IO thread；像素那一次複製一樣有，但不是 `ipc` 的，不在數裡 | 3 則：`OnBeginFrame`、`SubmitCompositorFrame`、`DidReceiveCompositorFrameAck`（用完的 resource 跟著 ack 回來；沒有 frame 在等時才另外送 `ReclaimResources`）。Viz 的 thread 直接送到 compositor thread（`DirectReceiver`），不經過 IO thread。tile 從 `ResourcePool` 重複用，只重畫變了的範圍（`TryAcquireResourceForPartialRaster`），不每個畫面建新的、放掉舊的。raster 在 GPU process：命令寫在共用記憶體的 command buffer，一次 flush 一則 `FlushDeferredRequests`，沒有像素的複製 | `ten_frames`（十個畫面，每種乘 10） |
| 一個畫面，重畫一個 canvas（`requestAnimationFrame` 每次在 100×100 的 canvas 上畫） | 和重畫一塊 tile 一樣的 5 則、像素複製 1 次：canvas 畫進它所在的 layer，它蓋到的 tile 重新 raster，送給 Viz 的只有 tile，canvas 的 bitmap 不經過 Viz。canvas 在 renderer 的 canvas raster thread 上畫，不是訊息 | 用 CPU 畫的 canvas（Linux、Windows 上 Viz 用 GPU 合成時）同上一列：它是 picture layer 裡的一張圖。用 GPU 畫的（Chrome 的預設）是自己的 `TextureLayer`：2D 的命令寫進 command buffer、在 GPU process 畫，frame 帶它的 shared image，沒有像素的複製 | `a_canvas_drawn_ten_frames`（十個畫面，每種乘 10） |

## 輸入

| 路 | machopo | Chromium | 測試 |
| --- | --- | --- | --- |
| 按下滑鼠，頁面有 listener | 3 則：`HandleInputEvent`（UI thread → renderer 的 IO thread → compositor，再交給 main），`InputEventAck`（compositor → Browser 的 IO thread → UI），`UpdateUserActivationState`（main → Browser 的 IO thread → UI） | 2 則：`WidgetInputHandler.DispatchEvent` 和它的回覆（就是 ack；按下會擋住事件流，所以走有回覆的那一個），`LocalFrameHost.UpdateUserActivationState`（每次按下都送）。UI thread 直接送到 compositor thread（`DirectReceiver`），回覆從 compositor 經過 Browser 的 IO thread 到 UI；activation 從 main 經過兩邊的 IO thread | `a_mouse_press` |

## renderer 停下來等 Browser 的地方

renderer 的 main thread 和 worker 的 thread 等 Browser 回答的每一個地方（`sync_call_of` 和 `load_with_timeout` 的每個呼叫的地方）。回答由 Browser 的 IO thread 或 network service 的 thread 給，經過 renderer 的 IO thread 交給等著的 thread。

| 什麼時候 | machopo | Chromium | 測試 |
| --- | --- | --- | --- |
| 讀 `document.cookie` | 1 次：`GetCookies`（main → Browser 的 IO thread）→ `Cookies`（network service 的 thread 回答），每讀一次都等。寫是一則不等的 `SetCookie` | `RestrictedCookieManager.GetCookiesString`（`[Sync]`），但回答帶著一塊共用記憶體裡的版本號，之後 cookie 沒變、寫的都已經生效時不問，直接用上次的（`CookieJar::IPCNeeded`）。寫 `SetCookieFromString` 不等 | `a_cookie_read_and_written` |
| 讀 `navigator.cookieEnabled` | 1 次：`CookiesEnabled` → `CookiesEnabled`，和讀 cookie 同一條路，每次都等 | 不問：`Navigator::cookieEnabled` 只讀 frame 的設定（`Settings::GetCookieEnabled`）；`CookiesEnabledFor`（`[Sync]`）只剩 `Document::CookiesEnabled` 在用 | `cookies_enabled` |
| 第一次用 `localStorage`、`sessionStorage` | 1 次：`OpenStorageArea`（main → Browser 的 IO thread → UI thread）→ `StorageAreaOpened`（storage 的 thread 回答）；之後讀寫是 renderer 自己的，寫的再送給 Browser、不等 | `StorageArea.GetAll`（`[Sync]`，`CachedStorageArea::EnsureLoaded`）；area 本身非同步地接上 | `a_storage_areas_first_use` |
| `window.open()` | 1 次：`CreateNewWindow`（main → Browser 的 IO thread → UI thread）→ `NewWindowCreated`；新視窗的導覽在那之後，不等 | `FrameHost.CreateNewWindow`（`[Sync]`） | `a_window_opened` |
| main thread 的同步 XHR（1 KiB） | 1 次：`FetchResourceSync`（main → Browser 的 IO thread）→ `SyncResourceResponse` 帶著回應的開頭和 data pipe、`ResourceComplete`（network service 的 thread → renderer 的 IO thread），body 在 pipe 裡；renderer 的 IO thread 收齊之後把整個 body 的 `SyncResourceResponse` 交給等著的 main thread，它只醒一次、不排 task。body 複製 2 次（寫進 ring、讀出來） | 不是 mojo 的同步呼叫：載入放在另一條 thread（`SyncLoadContext`，讀 body 的 data pipe），main thread 等一個 `WaitableEvent`，每次轉址和最後各醒一次 | `a_sync_xhr` |
| 第一次用一個系統字型的 family（不是 `--test-fonts` 時） | generic family 代表的每一個 family 各問一次 `GetFontFamily`、再問一次它的 `GetFontFiles`（main → Browser 的 IO thread，字型 thread 回答）：次數看機器上的字型，generic family 代表幾十個 family 的機器上就是幾十次等。fallback 的字型每種 script 多一次 `GetFontFallback`，漢字是每種語言一次（日文和韓文的後面接中文的，會多問中文的）；`local()` 是 `GetFontUniqueName`。同一個 family 再用不問 | 看平台：Linux 的 `FontService` 一個 family 是 `MatchFamilyName`（回一個字型）和開它的檔案的 `OpenStream`，方法不是 `[Sync]`，但呼叫的地方等它的 thread；Windows 的 `DWriteFontProxy` 都是 `[Sync]`；macOS 沒有找到字型的 IPC | `a_font_familys_first_use`（看每一次都是同步的、經過哪幾條 thread、再用不問；次數看機器，不比） |
| worker 的 `importScripts`、同步 XHR | 1 次：`FetchResource` → `ResourceResponse`（renderer 的 IO thread 收齊 pipe 之後交出），worker 的 thread 邊等邊把其他的事留著（同一個 `load_with_timeout`） | 同步的載入，和 main thread 的同步 XHR 同一條路 | `a_workers_imported_script` |

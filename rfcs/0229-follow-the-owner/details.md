# RFC 0229 的細節

## 七項的現況

2026-12-17 在 `main`（`045d8f29`）上逐項讀程式。「讀了」是沿著程式的路徑讀過；「搜尋」是靠找不到某個呼叫判斷的。標了「核對」的是寫這份時自己又讀過一次的。

| 路線圖的一項 | 現況 | 根據 |
| --- | --- | --- |
| 文件離開、元素移除時取消不走串流的子資源 | **還在**。文件離開時只取消 `fetch()`、XHR（`documents.rs` 的 `cancel_sent_fetches_for_root`、`cancel_fetches_of_gone_documents`）和網頁字型（`release_gone_web_fonts`）；script、stylesheet、圖片經過 `RendererLoadSink::send` 送出，`dom_api::LoadSink` 沒有取消它們的方法。整個 local root 拿掉時全部取消（`render_thread.rs` 的 `request_urls.take_root`，`client_gone: true`）。Browser 的 `LoadKey`、`HeldLoad` 只有 worker 和請求編號，不記 loader。 | 讀了 |
| `blob:` URL 的載入可以取消 | **已修好**（RFC 0215）：`net` 的 `start_blob_url_load` 留著 task 的 `AbortHandle`，`LoadHandle::cancel` 中止它。`docs/limitations.md` 還寫著取消不了。 | 讀了 |
| WebSocket 中止之後不留著連線 | **還在一部分**。Browser 收到 `Abort` 當場把它從 `active` 拿掉（名額還回去）；`net` 的 task 在迴圈裡直接 `await` `write_data`，寫被擋住時讀不到 `Abort`；`Abort` 的 `stream.shutdown().await` 沒有期限；`close()` 的 5 秒期限在 `write_close` 寫完之後才開始。 | 讀了，核對（`net/src/websocket.rs`）；「卡住」是從程式推的，沒有量 |
| renderer 結束時它的 frame sink 從 Viz 拿掉 | **一半**。子 frame 和 OOPIF 的 renderer 結束時 invalidate；主 renderer 結束時，`renderer_gone` 的迴圈跳過主 frame 的 local root，主 frame 的 sink 留到下一次換主 frame 或關分頁。`BeginFrame` 的回答送不出去的那一半已由 RFC 0211 修好（被拒時回 `DidNotProduceFrame`）。 | 讀了，核對（`web_contents.rs` 的 `renderer_gone`） |
| 送不出去的訊息帶著的 port 和 blob 的授權收回 | **還在**。`PortRouter::deliver` 在送之前就把 port 記成送到了（`arrived`）；`export_blobs_and_send` 在送之前發授權；`Routing::send` 丟掉送的結果（`PostMessageEvent`、`BroadcastChannel` 也是）。RFC 0211 之後 `Refused` 是「這一則送不出去、通道照舊」，所以 port 和授權留到收的 renderer 結束。 | 讀了，核對（`port_router.rs`） |
| 停在啟動中的 shared worker、每個 worker 的紀錄、晚到的同步回答 | shared worker 和同步回答**已修好**（RFC 0211）。**每個 worker 的紀錄還在**：`Loaders::worker_partitions` 只加不減（註解說 UI thread 在 worker 結束後還要用它忘掉 blob URL）。 | 讀了；worker 的紀錄核對過，「只加不減」靠搜尋 |
| `keepalive` 的請求有配額 | **還在，renderer 的 body 配額除外**。renderer 每個執行環境檢查 body 合計 64 KiB；Browser 不數個數。文件不在時（`client_gone`）`keepalive` 的載入 `detach`、從表裡拿掉，不算在 2,700 裡，跑到 `net` 自己的逾時。 | Browser 這一側讀了；renderer 的配額靠搜尋 |

另外兩項（RFC 0203 的 `details.md` 列在只讀了程式、同樣沒有個數上限的那幾條裡）：每份文件的 loader 留到 renderer 結束（刻意的，`docs/limitations.md` 記著）；停在 redirect 的載入沒有期限（`net` 的 `Redirects::wait_at`），RFC 0225 之後算在 2,700 裡。

## 三家的做法

2026-12-17 讀上游的 `main`（Chromium 和 WebKit 是 GitHub 的鏡像；Firefox 是 `mozilla-firefox/firefox` 的 `d1465cfe`）。三份是三個子代理各自讀的，下面標「核對」的是寫這份時自己在下載的原始檔裡又看過一次的；標「推論」的是讀程式推的，沒有跑。

### 文件離開時的子資源

- **Chromium**：renderer 取消。`LocalFrame::DetachImpl`、`FrameLoader::DetachDocument` 走到 `DocumentLoader::StopLoading`，`ResourceFetcher::StopFetching` 對每個 `ResourceLoader` 呼叫 `Cancel`，關掉那個載入的 mojo pipe；network service 的 `URLLoader` 在 pipe 斷線時 `DeleteSelf`。`Document::Shutdown` 的 `ClearContext` 再做一次。Browser 不按文件取消：每份文件的 `URLLoaderFactory` 關掉時，已經開始的 `URLLoader` 不受影響（`CorsURLLoaderFactory::DeleteIfNeeded` 等它們都結束）。
- **Firefox**：子 process 取消。`nsDocShell::InternalLoad` 在導覽開始時 `Stop`，`nsDocLoader::Stop` 取消整個 load group；frame 拿掉時 `nsDocShell::Destroy` 也是。parent 這一側沒有按文件取消：`HttpChannelParent::ActorDestroy` 只標記 `mIPCClosed`，channel 在下一個回呼時才失敗。
- **WebKit**：WebContent 取消。導覽通過 policy 時 `FrameLoader::stopAllLoaders`，commit 時 `DocumentLoader::stopLoadingSubresources`；每個 `SubresourceLoader` 取消時送 `RemoveLoadIdentifier`，network process 那邊 `abort()`。network process 不按頁面取消（`BrowsingContextRemoved` 只處理快取的重新驗證）。WebContent 結束時 `NetworkConnectionToWebProcess::didClose` 全部中止。

### 元素移除、換掉 `src`

- **Chromium**：`Resource::DidRemoveClientOrObserver` 在最後一個 client 或 observer 走了時呼叫 `AllClientsAndObserversRemoved`，`ResourceLoader::ScheduleCancel`（0 秒的 timer，到時還在載入、還是沒有 client 才 `Cancel`），不分類型（核對）。`HTMLImageElement::RemovedFrom` 不碰 `ImageLoader`（核對）；換 `src` 時 `ImageLoader` 移除舊的 observer，沒有別人用就取消。沒有 client 過的資源（preload scanner 的 preload）不走這條。
- **Firefox**：`UnbindFromTree` 不取消；元素銷毀、換 `src` 時以 `NS_BINDING_ABORTED` 清掉請求，`imgRequest::RemoveProxy` 在最後一個 observer 走了、狀態是失敗、還沒載完時取消。CSS 的圖片設成不能取消。
- **WebKit**：圖片都不取消。`CachedImage::allClientsRemoved` 只清解碼的等待（核對）；只有 `CachedRawResource`（XHR、`fetch()`）和 link preload 在沒有 client 時取消。`ImageLoader` 讓還在載入的元素活著，移除之後 `load` 和 `error` 照樣看得到。

### `keepalive`

- **Chromium**：network service 的 `URLLoaderFactory` 在開始時數：合計 `kMaxKeepaliveConnections = 2048`、每個最上層的 frame `kMaxKeepaliveConnectionsPerTopLevelFrame = 256`（核對）、每個最上層的 frame 的網址加 header 合計 512 KiB，超過的回 `ERR_INSUFFICIENT_RESOURCES`。renderer 的 `ResourceFetcher` 檢查 body 合計 64 KiB。Browser 的 `KeepAliveURLLoader` 在 renderer 的 pipe 斷了之後最多再留 `kDefaultDisconnectedKeepAliveURLLoaderTimeout = 30` 秒（核對）。
- **Firefox**：parent 的 `FetchService` 數：`dom.fetchKeepalive.total_request_limit = 2048`、`dom.fetchKeepalive.request_limit_per_origin = 256`（核對）；body 每個 load group 64 KiB。沒有找到期限。`sendBeacon` 走自己的 load group，沒有找到上限。
- **WebKit**：`KeepaliveRequestTracker` 每份文件 body 合計 64 KiB（`maxInflightKeepaliveBytes`，核對），不數個數；中止時還沒有回應的 `keepalive` 移進 `NetworkSession` 的 `m_keptAliveLoads`，沒有期限也沒有個數上限。

### WebSocket

- **Chromium**：文件離開時 `DOMWebSocket::ContextDestroyed` 關掉 mojo pipe，不送關閉的 frame；network service 的 `WebSocket` 在斷線時當場毀掉，連線直接斷。`close()` 的關閉握手 60 秒期限（`kClosingHandshakeTimeoutSeconds`），收到對方的關閉之後 2 秒。
- **Firefox**：文件離開、子 process 不在時送關閉（`CLOSE_GOING_AWAY`），`network.websocket.timeout.close = 20` 秒；關閉的 frame 排在還沒寫出去的資料後面時，計時從它輪到時才開始（推論：對方不讀時沒有期限）。
- **WebKit**：文件離開時送關閉 1001，WebKit 自己沒有期限（交給 NSURLSession 或 libsoup）；WebContent 結束、連線物件毀掉時 `cancel()`。

### renderer 當掉時的畫面

- **Chromium**：`RenderWidgetHostImpl::RendererExited` → `RenderWidgetHostViewAura::RenderProcessGone` → 毀掉 view，`DelegatedFrameHost` 的解構 `InvalidateFrameSinkId`；`FrameSinkId` 的值留在 `RenderWidgetHostImpl`，新的 view 再登記。sad tab 由 `SadTabHelper` 畫。
- **Firefox**：`BrowserParent::ActorDestroy` → `RemoteLayerTreeOwner::Destroy`，compositor 那邊 `DeallocateLayerTreeId`、`WebRenderBridgeParent::Destroy`。
- **WebKit**：`WebPageProxy::resetStateAfterProcessExited` → `setDrawingArea(nullptr)`；只有換 process 的導覽保留舊的 layer tree。

### 送不出去的訊息帶著的 port 和 blob

- **Chromium**：ipcz 的訊息或 `Parcel` 沒送到就毀掉時，關掉帶著的每一個 handle；port 另一端看到斷線、`close()`（`close` 事件在 flag 後面，預設不發）；`BlobImpl` 在 pipe 都斷了時放掉 `BlobDataHandle`。
- **Firefox**：structured clone 沒有送到時，`CustomFreeTransferHandler` 和 `~UniqueMessagePortId` `ForceClose` 帶著的 port（parent 那一側丟掉的訊息有沒有走到這裡沒有確認）；子 process 結束時 `RemoveDataEntriesPerContentParent` 收回它的 blob URL。
- **WebKit**：訊息丟掉時放掉為它保留的 blob URL handle；帶著的 port 沒有找到關掉的程式（推論：會漏，另一端等不到關閉）。

### 停在 redirect 的載入

三家都沒有期限：Chromium 的 `network::URLLoader` 等 `FollowRedirect` 或 pipe 斷線；Firefox 的 `HttpChannelParent` 等 `Redirect2Verify` 或 `Cancel`；WebKit 等 `WillSendRequest` 的回答或連線關掉。

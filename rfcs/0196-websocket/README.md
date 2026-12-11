# RFC 0196：WebSocket（`WebSocket` 與 `CloseEvent`）

- 開始日期：2026-12-11
- 完成日期：2026-12-11（macOS Apple Silicon）
- 狀態：✅ 已完成：2026-12-11
- 細節：無（主要設計選項與取捨目前收錄於本檔，實作期間若有實測補充再拆出）

## 摘要

為 `Window`、`DedicatedWorker` 與 `SharedWorker`（僅 JS，`[Exposed=(Window, Worker)]`，不限 `[SecureContext]`）實作經典 WHATWG WebSockets Standard 的 `WebSocket` 與 `CloseEvent`。所有網路連線維持於 Browser／`net` 側，複用 `Cargo.lock` 既有 `tokio-tungstenite 0.30`（`client_async_with_config`）、`tokio-rustls 0.26` 與 `rustls 0.23`（`aws_lc_rs`，零新增外部 crate 版本、零新增 `unsafe`），搭配 `MappedHostResolver`、Cookie store、`Sec-Fetch-*`、bad-port 與 mixed content 檢查。跨行程傳輸複用既有 per-renderer `control_channel`（`RendererHostMsg`／`RendererMsg`），採 `256 KiB` 固定分塊、`64 MiB` 單訊息組裝上限、單 renderer `255` 條連線上限與雙向 `2 MiB` byte-quota 背壓，不改動 `crates/ipc`。活躍連線比照 `XMLHttpRequest` 與 `Worker` 以 `ExecutionContext` 強參考清單保活。本案分 3 個階段實作，且與 `rfcs/0195-encoding-and-compression-streams/README.md`（`crates/dom_js/src/streams/`）完全隔離。

## 動機

目前頁面無法建立雙向即時連線，聊天室、協作工具、串流儀表板與前端開發伺服器的 HMR 皆會於 `new WebSocket(...)` 直接失敗，既有 WPT `cookies/` 測試集也有項目因此維持預期失敗。

要解決的 `docs/limitations.md` 與 crate 文件限制：
- `docs/limitations.md` 的「網路」：沒有 `WebSocket`（導致 WPT `cookies/secure/set-from-ws*`、`schemeful-websockets` 失敗）。
- `crates/site/README.md`：計算站點（registrable domain）前尚未將 `ws:`／`wss:` 正規化為 `http:`／`https:`。

同時與 `rfcs/0195-encoding-and-compression-streams/README.md` 保持隔離，不觸碰 `crates/dom_js/src/streams/`、`TextDecoderStream`、`TextEncoderStream`、`CompressionStream` 或 `DecompressionStream`。

### 目標

- 依 WHATWG WebSockets Standard 提供 `WebSocket` 與 `CloseEvent`（僅 JS，暴露於 `Window`、`DedicatedWorker` 與 `SharedWorker`）：
  - `new WebSocket(url, protocols = [])`：支援相對 URL、`http:` → `ws:` 與 `https:` → `wss:` 映射；拒絕含 fragment 或非 `http`/`https`/`ws`/`wss` scheme（`SyntaxError`）；驗證 `protocols` 不可重複且符合 RFC 9110 `token` 語法（`SyntaxError`）。
  - 常數 `CONNECTING = 0`、`OPEN = 1`、`CLOSING = 2`、`CLOSED = 3`。
  - 屬性 `url`、`readyState`、`bufferedAmount`、`extensions`（本案固定為 `""`）、`protocol`、`binaryType`（預設 `"blob"`，另支援 `"arraybuffer"`，未知字串靜默忽略）、`onopen`、`onerror`、`onclose`、`onmessage`。
  - 方法 `close(code?, reason?)`（驗證 `code` 為 `1000` 或 `3000..=4999`，否則丟 `InvalidAccessError`；驗證 UTF-8 `reason` 位元組長度 `<= 123`，否則丟 `SyntaxError`）與 `send(data)`（支援 `USVString`、`ArrayBuffer`、`ArrayBufferView` 與含本地／遠端 backing 的 `Blob`，嚴格維持 FIFO 傳送順序並同步累加 `bufferedAmount`；`CONNECTING` 時丟 `InvalidStateError`；`CLOSING`/`CLOSED` 時僅累加 `bufferedAmount` 不送出）。
  - `CloseEvent(type, eventInitDict = {})`：唯讀屬性 `wasClean`、`code`、`reason`（繼承 `Event`）。
- 握手階段於 `net` 嚴格執行：
  - `site` 計算 registrable domain 前將 `ws:`／`wss:` 視為 `http:`／`https:`。
  - Browser 端依權威 `FrameId` 或 `WorkerToken` 推導 `Origin`、`SiteForCookies`、`StoragePartitionId`、`User-Agent` 與 `is_secure_context`，絕不信任 renderer 提供的 `Origin`。
  - 強制附上 `Origin`、`User-Agent`、`Sec-Fetch-Dest: websocket`、`Sec-Fetch-Mode: websocket`、`Sec-Fetch-Site`（僅可信 URL，複用 `crates/net/src/sec_fetch.rs`）、`Cache-Control: no-cache` 與 `Pragma: no-cache`。
  - 複用既有 Cookie store（握手 URL 映射為 `http:`／`https:`）：帶出符合既有第一方／第三方政策的 `Cookie`，並將 `101` 與非 `101` 回應的 `Set-Cookie` 寫回 Cookie store。
  - 不跟隨 HTTP `3xx` redirect（直接失敗）。
  - 嚴格檢查 `101 Switching Protocols`、`Upgrade`、`Connection`、`Sec-WebSocket-Accept`、單一且屬於請求清單內的 `Sec-WebSocket-Protocol`（未請求時收到即失敗，重複標頭即失敗），以及拒絕未請求的 `Sec-WebSocket-Extensions`。
  - 套用 Fetch bad-port 阻擋清單（抽出為 `net` 共用 helper，供日後 `fetch()` 複用）與 mixed content 檢查（`is_secure_context` 環境阻擋連往非 potentially trustworthy 的 `ws:`；`localhost`、`*.localhost` 與 loopback 放行）。
- 維持 renderer process sandbox 邊界與 Browser 側 zero-panic 不可信輸入防護；零新增外部 crate 版本，零新增 `unsafe`。

### 不在範圍內

- `permessage-deflate`（RFC 7692，`tungstenite 0.30` 未內建，本案不發送 `Sec-WebSocket-Extensions`，`ws.extensions` 維持 `""`）。
- WebSocket over HTTP/2（RFC 8441 Extended `CONNECT`）。
- `WebSocketStream`（Streams 整合版新 API）。
- CSP `connect-src`（`crates/net/src/csp.rs` 目前僅強制 `frame-ancestors`，留待全站 CSP 指令 RFC 統一處理）。
- HTTP `401`／proxy 認證挑戰重試。
- DevTools `Network.webSocket*` CDP 事件。
- WHATWG §9.4 條件式弱參考 GC 回收（無任何 listener 且已失去 JS 參照的長駐連線將維持至伺服器關閉或文件／worker 結束；留待統一導入 `HasPendingActivity` 時處理）。
- `dom_wasm` WIT 介面擴充（維持僅對 JS 暴露）。

## 設計概要

網頁或 worker 腳本在 HTTP／HTTPS（含 loopback）環境下可直接建構 `new WebSocket("wss://example.test/chat", ["v1"])`（亦支援相對路徑與 `http:`/`https:` scheme）：

```js
const ws = new WebSocket("/ws", ["chat"]);
ws.binaryType = "arraybuffer";
ws.addEventListener("open", () => ws.send("hello"));
ws.addEventListener("message", (ev) => {
  console.log(ev.origin, ev.data); // "wss://example.test", string 或 ArrayBuffer
});
ws.addEventListener("close", (ev) => {
  console.log(ev.wasClean, ev.code, ev.reason);
});
```

- 呼叫 `send(blob)` 時，即便該 `Blob` 位於 Browser 側 `blob_storage` 需非同步讀取，緊接在後的 `send("after")` 也會排在 `blob` 之後依序送出，且兩次呼叫都會同步將各自位元組數加進 `ws.bufferedAmount`。
- `ws.bufferedAmount` 只會在後續 task 收到 Browser 寫入確認（`SendAck`）時遞減，不會在同一個 JS turn 執行期間突變。
- 文件導覽離開、frame detached 或 worker 終止時，renderer 會立即送出 `Abort` 給 Browser 關閉對應 TCP/TLS 連線。

## 詳細設計

1. **`crates/site`（決定 2A）**
   - 在計算 schemeful site／registrable domain 前，將 `ws` 正規化為 `http`、`wss` 正規化為 `https`（比照 Chromium `net::SchemefulSite` 的 `ws`/`wss` 摺疊規則），使同站判斷與 Cookie `SameSite`（含 `schemeful-websockets`）行為一致。
2. **`crates/net`（決定 1A、2A）**
   - 將 `tokio-tungstenite` 0.30（`default-features = false, features = ["handshake"]`）由 `dev-dependencies` 移入 `dependencies`，並引入 `Cargo.lock` 既有的 `tokio-rustls` 0.26、`rustls-platform-verifier`、`rustls-pki-types` 與 `futures-util`（零新增外部 crate 版本）。
   - 抽出 `rustls::ClientConfig` 建置 helper（沿用 `aws_lc_rs` provider、平台根憑證驗證器並合併 `NetworkContextParams::additional_trust_anchors`，WebSocket 分支將 ALPN 固定為 `["http/1.1"]` 避免誤協商 `h2`）。
   - 新增 Fetch bad-port 判斷 helper（WHATWG Fetch §2.9 阻擋清單，供 `net` 的 WebSocket 連線入口檢查）。
   - 擴充 `crates/net/src/sec_fetch.rs`（或對應 `RequestDestination::WebSocket`／helper），對可信目標輸出 `Sec-Fetch-Dest: websocket`、`Sec-Fetch-Mode: websocket` 與 `Sec-Fetch-Site`。
   - 新增 `net::websocket` 模組（對應 Chromium `//net/websockets/`）：
     - 透過既有 `crates/net/src/host_mapping.rs`（`HostMappingRules`）解析主機並開啟 `TcpStream`（套用連線逾時），以 `WebSocketContext` 內 per-`(host, port)` 的 `Weak<tokio::sync::Mutex<()>>` 序列化進行中握手（RFC 6455 §4.1，對應 Chromium `WebSocketEndpointLockManager`，等候鎖與握手期間皆可由 `Close`／`Abort` 立即中斷）；`wss:` 以 `tokio_rustls::TlsConnector` 完成 TLS 握手。
     - 將握手請求組為 `http::Request<()>`（帶 `Host`、`Origin`、`User-Agent`、`Cache-Control: no-cache`、`Pragma: no-cache`、條件式 `Cookie`、`Sec-Fetch-*` 與選用 `Sec-WebSocket-Protocol`），呼叫 `tokio_tungstenite::client_async_with_config`；`WebSocketConfig` 明確設定單 frame 與單 message 上限（`64 MiB`）。
     - 成功取得 `101` 或失敗取得非 `101` HTTP 回應時，皆將 `Set-Cookie` 交由既有 Cookie store 處理；`101` 時額外嚴格核對 `Sec-WebSocket-Protocol`（不可重複、未請求則不得出現、有請求須精確匹配其一）與 `Sec-WebSocket-Extensions`（不得出現）。
     - 握手完成後以單一 `std::future::poll_fn` 迴圈驅動讀寫（不需開啟 `tokio/macros` feature）：上行 `SendChunk` 即時以 RFC 6455 分片 frame 串流送出並於寫入後回報 `SendAck(bytes)`（避免單則大於 `2 MiB` 的訊息卡在 `2 MiB` 視窗死鎖）；下行將完整訊息依 `256 KiB` 切片送回上層並扣減 `receive_quota`（預設 `2 MiB`），配額耗盡時暫停 poll `WebSocketStream` 透過 TCP receive window 施加背壓；跨執行緒 `SharedFlowState` 採 `AtomicBool`／`AtomicU32`（`try_update` 搭配飽和加減與 `Release`-before-callback／`Acquire` 檢查）。
     - 收到對端 close frame 時轉送 closing/closed（過濾非法狀態碼與過長 reason 並依 RFC 6455 轉為異常關閉 `1006`、`wasClean = false`）；收到 `Abort` 或 channel 關閉時立即終止任務並關閉連線。
3. **`crates/protocol`（決定 3A）**
   - 新增 `protocol::websocket` 模組（對應 Chromium `services/network/public/mojom/websocket.mojom`），定義常數：`MAX_WEBSOCKETS_PER_RENDERER = 255`、`WEBSOCKET_CHUNK_BYTES = 256 * 1024`、`MAX_WEBSOCKET_MESSAGE_BYTES = 64 * 1024 * 1024`、`WEBSOCKET_FLOW_WINDOW_BYTES = 2 * 1024 * 1024`、`MAX_WEBSOCKET_CLOSE_REASON_BYTES = 123`。
   - 掛入 `RendererHostMsg`（`Open`、`SendChunk`、`Close`、`AddReceiveQuota`、`Abort`）與 `RendererMsg`（`Opened`、`MessageChunk`、`SendAck`、`Closing`、`Closed`），全部攜帶 `socket_id: u64`（下行並附目標 `frame` 或 `worker: WorkerToken` 路由鍵），payload 使用 `protocol::BigBuffer`。
   - 不修改 `crates/ipc`（維持零 `unsafe` 變更與「僅 Browser 可建立共用記憶體」邊界）。
4. **`crates/browser`（決定 2A、3A）**
   - 新增 `browser::websocket`（`WebSocketHost`，對應 Chromium `//services/network/websocket.cc` 橋接層），以 `WebSockets(Arc<Mutex<WebSocketHost>>)` 掛於 per-renderer `IoThreadHost` 與 `RenderProcessHost` 之間（決定 `1-2A`）：
     - 複用 `(loader: u64, worker: Option<WorkerToken>)` → `LoaderParams`／`lookup_worker` 權威查表推導 `Origin`、`SiteForCookies`、`StoragePartitionId`、`User-Agent` 與 `top_frame_origin`；忽略或拒絕 renderer 偽造身分。
     - 驗證 scheme（僅 `ws:`/`wss:`）、無 fragment、協議清單格式、`socket_id` 唯一性、跨 chunk 零配置增量 UTF-8 驗證與單 renderer 最多 `255` 條連線（達上限時對該連線回報失敗關閉 `Closed(1006)`，不殺掉正常分頁）；保留 1,024 筆 `RecentlyClosed` 環形集合吸收 Browser 端關閉／`Abort` 後仍在途的 renderer 訊息；違反協定不變式者一律回報 `BadMessageReason::InvalidWebSocketRequest`，所有算術採 checked／飽和運算且 zero panic。
     - 在 `IoThreadHost::drop`、`ForgetStorageAreas`、worker 結束（`DedicatedWorkerGone`、`SharedWorkerScriptFailed`、`SharedWorkerGone` 與 `remove_shared_worker`）時中止對應連線並釋放配額。
5. **`crates/dom`、`crates/dom_api`、`crates/dom_js`、`crates/dom_wasm`（決定 2A、4A、2-1A）**
   - `dom` 新增 `websocket` 模組，定義 `WebSocketReadyState`、`WebSocketBinaryType`、`WebSocketData`（掛於 `EventTargetImpl::websocket`，狀態置於 boxed `WebSocketState`）、`CloseEventData`（掛於 `Event::data`）、`WebSocketIdSource`（預設 `Dom` 獨立遞增，renderer 經 `Dom::set_websocket_id_counter` 注入每 renderer 專屬的 `Arc<AtomicSequenceNumber<u64>>`，避開跨 renderer `static` 全域狀態）與即時推入 `Dom::set_websocket_submitter`（無 submitter 時回退 `take_websocket_commands()` 供測試讀取）；於 `ExecutionContext` 新增 `websockets: HeapVector<Member<EventTargetImpl>>` 強參考保活清單並鏡像於 `websockets_active` 表；於 `crates/dom/src/window.rs` 新增 `ElementTaskKind::WebSocket`（`WEBSOCKET = 24`）；於 `Cx::discard_one_document` 與 top-level local root 的 `Cx::set_frame_document` 換頁分支皆呼叫 `abort_document_websockets`（實作期測試發現 top-level local root `owner.is_none()` 不經 `discard_one_document`，故兩處皆補上）。
   - `dom_api` 於 `crates/dom_api/src/interfaces.rs` 宣告僅 JS 暴露的 `#[exposed(Window, Worker)] interface CloseEvent : Event`（含 `CloseEventInit`）與 `interface WebSocket : EventTarget`，複用 `protocol::websocket` 驗證器執行 URL 解析與 scheme 映射、protocols 精確區分大小寫去重、`[Clamp]` round-ties-to-even `close()` 參數驗證（省略 `code` 時剝離 wire `reason`）、`send()` 狀態檢查與 `bufferedAmount` 同步累加；`dom_wasm` 跳過清單與 `dom_api` 介面快照表同步加入 `"CloseEvent"` 與 `"WebSocket"`。
   - `dom_js` 補齊 `websocket_protocols_arg`（抽出 `read_string_sequence_with_method` 確保 `[Symbol.iterator]` getter 只讀一次）、`websocket_send_arg`（拒絕 bare `SharedArrayBuffer` 及共用的 view，其餘非 `Blob`／`BufferSource` 值轉為 `USVString` 並以 `U+FFFD` 取代 lone surrogate）、`ScriptHost::websocket_message_value`（依派送當下 `binaryType` 建立 `string`、`dom::Blob` 或 `ArrayBuffer` 並附於 `MessageEvent`，`origin` 為 `ws.url` 的 serialized origin）與 `WorkerEngine` hooks。
   - `WebSocket` 與 `CloseEvent` 均不標註 `[Serializable]`／`[Transferable]`（`structuredClone` 維持既有 `DataCloneError`）。
6. **`crates/renderer`（決定 2A、3A、4A、2-1A、2-2A、2-3A）**
   - 新增 `renderer::websocket`（`WebSocketManager`），統一服務主執行緒（`Window`）與每條 `DedicatedWorker`／`SharedWorker` 執行緒（`DedicatedWorker` 帶 `creator_loader`、`SharedWorker` 帶 `0`，並由 `RendererBlobTransport::websocket_ids()` 共享 per-renderer `socket_id` 遞增器）：
     - 上行 FIFO 佇列同時承載即時 `Bytes`、遠端 `Blob` 與尾隨 `Close`；遠端 `Blob` 以高位元標記 `WS_BLOB_READ_ID_BIT` 複用既有 `BlobReaderManager` pull-driven `Streaming` 模式（`owns_blob_read` 零複製攔截），依 `min(剩餘上行視窗, 256 KiB)` 逐塊拉取分片送出並於 `fin` 立即 `cancel_read` 釋放 `RemoteBlob` handle；缺少 loader、單筆超過 `64 MiB`、`BlobBacking::Broken` 或讀取失敗時改送 `Abort` 並透過 `wake_local` 排送本地 `Closed(1006)`（不重入 `Dom`，也不觸發 `BadMessage`）。
     - 下行維持守恆不變式 `remaining_net_quota + held_for_queued_tasks + inbound.held_quota == 2 MiB`：一般已完成訊息於 `ElementTaskKind::WebSocket` 派送當下回補 `AddReceiveQuota`（即使已切至 `CLOSING` 亦照常歸還並抑制 `message` 事件）；僅在 `held_for_queued_tasks == 0`、`remaining_net_quota == 0` 且單則訊息仍未收到 `fin` 時提前續補 `inbound.held_quota`，避免 `(2 MiB, 64 MiB]` 單則大訊息死鎖。
     - 確保 `Closed` 先將 `readyState` 設為 `CLOSED`，再依序派送 `error`（若 `failed`）與 `close`（至多一次）後解除 rooting；worker 結束時呼叫 `abort_all_websockets()` 與 `websockets.borrow_mut().abort_all()`。

驗收項目、WPT、情境與突變測試數據見 `progress.md`；仍成立的限制統一記於 `docs/limitations.md`，等價 mutation 守衛記於 `docs/test-gaps.md`。

### 邊界情況與安全考量

- **Mixed content 時機**：採決定 `1-1A`，當來源 `origin` 或 `top_frame_origin` 為 potentially trustworthy 且目標 `ws:` 非 potentially trustworthy（`localhost`、`*.localhost`、`127.0.0.1`、`[::1]` 放行）時，於 `net` 握手前非同步回傳 `Closed { failed: true, was_clean: false, code: 1006, reason: "" }`。
- **惡意對端大訊息與慢消費者**：Browser 側透過 `WebSocketConfig` 拒絕超過 `64 MiB` 的單 frame／單訊息並回傳異常關閉 `1006`；renderer 慢於消費時 `receive_quota` 歸零即停止讀取 socket，避免無界緩衝。
- **惡意 UTF-8 文字訊息**：由 `tungstenite` 依 RFC 6455 驗證有效 UTF-8，非法位元組序列立即 fail the WebSocket connection（`1006`、`wasClean = false`）。
- **單連線關閉競態**：腳本呼叫 `close()` 時若尚在 `CONNECTING`，`readyState` 立即轉為 `CLOSING` 並通知 Browser 取消握手；最終一律只派送一次 `close` 事件。
- **跨 origin 錯誤不洩漏細節**：握手失敗（DNS 錯誤、TLS 錯誤、`404`、`302`、`Sec-WebSocket-Protocol` 不符、bad port）對 JS 一律只派送無細節的 `error` 事件與 `CloseEvent { wasClean: false, code: 1006, reason: "" }`。

### 測試

- **第 1 段**：
  - `site` 單元測試：`ws:`／`wss:` 與 `http:`／`https:` 算得相同 site／registrable domain。
  - `net` 整合／單元測試：以本機 `tokio-tungstenite` ws 與 wss 測試 server（自簽憑證經 `additional_trust_anchors` 注入）驗證握手、文字與二進位 echo、大訊息 `256 KiB` 多 chunk 分片與重組、`Sec-WebSocket-Protocol` 協商與異常拒收、unsolicited `Sec-WebSocket-Extensions` 拒收、`3xx` redirect 拒絕、`101` 與非 `101` 回應的 Cookie 讀寫、bad-port 阻擋、mixed content 阻擋、`2 MiB` receive quota 暫停讀取背壓、`64 MiB` 上限拒收與非法 UTF-8 斷線。
  - `browser` 測試：權威 `Origin` 注入（忽略偽造值）、`255` 條連線上限、重複 `socket_id`／跨 frame 存取／超額 chunk／配額溢位／非法 close code 與 reason 觸發 `BadMessage` 且不 panic，以及 frame／renderer 銷毀中止連線。
  - 第 1 段 mutation test（暫存 `mutants-1.toml`）。
- **第 2 段**：
  - `dom_js` 整合測試（mock transport）：`Window` 與 worker 暴露、URL 解析與 scheme 映射、protocols／`close()` 參數驗證、`CONNECTING`/`OPEN`/`CLOSING`/`CLOSED` 狀態轉換、`send()` 支援 `USVString`（含 lone surrogate）／`ArrayBuffer`／view／本地與遠端 `Blob`、遠端 `Blob` 與後續字串嚴格 FIFO 順序、`bufferedAmount` 同步遞增與 `SendAck` 非同步扣減、`binaryType` 切換與未知值忽略、`MessageEvent.origin` 與 `CloseEvent` 建構子／屬性、`error` 先於 `close` 順序、單次 `close` 派送與活躍 GC 保活。
  - `shell` 跨行程整合測試：真實多行程 sandboxed renderer 在 `Window` 與 worker 連往本機 ws／wss server，涵蓋 echo、大 payload 切片、Cookie 往返與導覽離開後伺服器端收到斷線。
  - 第 2 段 mutation test（暫存 `mutants-2.toml`）。
- **第 3 段**：
  - 試跑上游 `websockets/` WPT（排除明確範圍外的 `permessage-deflate`、HTTP/2 `?wpt_flags=h2` 與 `stream/`），納管核心檔案至 `tests/wpt/include.txt`，並重跑收斂 `tests/wpt/metadata/cookies/secure/set-from-ws.sub.html.ini`、`tests/wpt/metadata/cookies/secure/set-from-wss.https.sub.html.ini`、`tests/wpt/metadata/cookies/schemeful-same-site/schemeful-websockets.sub.tentative.html.ini` 及其他既有關聯 baseline。
  - `resources/demo.html` 新增 `#websocket-demo` 區塊與 `tests/scenarios/` 對應情境測試（同時回歸 `demo-script`）。
  - 如有第 3 段實作修補則補跑 `mutants-3.toml`，收尾前刪除全部暫存 `mutants-*.toml`，執行 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/sanity.py` 全 7 項與 `cargo test --workspace`。

### 分階段

1. **第 1 段：網路核心與 Browser／IPC 邊界**（`site`、`net`、`protocol`、`browser`）。
2. **第 2 段：DOM 介面、JS 繫結與 `renderer` 端到端整合**（`dom`、`dom_api`、`dom_js`、`dom_wasm` 跳過清單、`renderer`、`shell` 跨行程測試）。
3. **第 3 段：WPT 納管、示範／情境與文件收尾**（`tests/wpt/`、`resources/demo.html`、`tests/scenarios/`、`docs/` 與 RFC 文件）。

每段開始前若仍有該段細節需取捨，僅列出該段項目確認後再動工。

## 缺點

- 未支援 `permessage-deflate`，大量可壓縮文字訊息的網路頻寬用量高於 Chrome。
- 大流量 WebSocket payload 共用 per-renderer `control_channel`，雖由 `256 KiB` 切片與 `2 MiB` 配額視窗抑制阻塞，仍比獨立 ring buffer（`ipc::data_pipe`）多一次 framing 序列化開銷。
- `rustls::ClientConfig` 需與 `crates/net/src/http.rs` 中 `reqwest` 的憑證設定維持一致，日後新增網路信任選項時須確認共用 helper 有同步套用。
- 活躍連線採 `ExecutionContext` 強參考保活，長壽命頁面若不斷建立無 listener 且伺服器永不關閉的孤兒 `WebSocket`，須待頁面離開或 worker 結束才釋放。

## 理由和其他做法

- **底層協定（為何選 `1A`）**：
  - 不選 `1B`（`hyper` client HTTP/1.1 Upgrade 握手 + `WebSocketStream::from_raw_socket`）：`crates/net` 須另開 `hyper` client feature、手寫 Upgrade 與 `Sec-WebSocket-Accept` 驗證並為每連線多維護一條 upgrade driver，改動面積較大。
  - 不選 `1C`（自寫 RFC 6455 握手與 framing）：遮罩、control frame 穿插、分片 UTF-8 與 close 狀態機邊角多，開發與驗證成本遠高於複用 `Cargo.lock` 既有 `tokio-tungstenite 0.30`。
- **功能範圍（為何選 `2A`）**：
  - 不選 `2B`（同步納入 `permessage-deflate` 與 DevTools `Network.webSocket*`）：`tungstenite 0.30` 無內建 RFC 7692，會抵銷 `1A` 的精簡度並使首版範圍倍增。
  - 不選 `2C`（省略遠端 `Blob`、bad-port 與 Cookie 寫回）：會直接留下大量 `websockets/` 與 `cookies/` 非必要 baseline，且事後仍須重構上行 FIFO 佇列。
- **跨行程傳輸（為何選 `3A`）**：
  - 不選 `3B`（每連線一對雙向 `ipc::data_pipe`）：machopo 目前僅在 Browser → renderer 方向接線 `ipc::data_pipe`，新增 renderer → Browser `Producer` 消費端與跨 `tokio` 喚醒會增加 `ipc` 生命週期與安全審查成本；未來若有吞吐需求可於 `protocol`／`browser`／`renderer` 內部平滑抽換而不影響 DOM 行為。
  - 不選 `3C`（每連線獨立 `ipc::Endpoint`）：每條 WebSocket 消耗獨立 OS handle 且增加動態 endpoint 多工複雜度。
- **暴露與 GC（為何選 `4A`）**：
  - 不選 `4B`（WHATWG §9.4 條件式弱參考 GC 保活）：須在 `EventTarget` listener 增減與所有狀態轉移點維護強弱切換並處理 finalizer 與跨行程 `Abort` 順序，與現有 `XMLHttpRequest`／`Worker` 慣例不一致且漏 root 風險高。
  - 不選 `4C`（擴充 `dom_wasm` WIT）：`machopo:dom` WIT 目前未收錄網路與串流 API，維持一致的 JS-only 邊界。
- **分階段（為何選 `5A`）**：不選 `5B`（2 段，首段橫跨 8 個 crate 過大難審）與 `5C`（4 段，`WebSocketManager` 重複改動並拉長驗證週期）。

## 先例

- **Chromium**：網路層在 Network Service 內的 `//net/websockets/`（`WebSocketBasicHandshakeStream`／`WebSocketHttp2HandshakeStream`／`WebSocketBasicStream`）與 `//services/network/websocket.cc`，每連線以 Mojo interface pipe 搭配雙向 `mojo::DataPipe` 傳遞資料，單 render process 上限 255 條連線（`kMaxWebSocketsPerRenderProcess`），支援 `permessage-deflate`、RFC 8441、CSP `connect-src`、`WebSocketStream` 與 CDP `Network.webSocket*`；Blink 側（`//third_party/blink/renderer/modules/websockets/`）僅對 JS 暴露並以 `DOMWebSocket::HasPendingActivity()` 實作條件式弱參考 GC 保活。machopo 對齊其行程隔離、權威 origin、255 條連線上限、雙向背壓與經典 API 語意，刻意延後 `data_pipe` 雙向化、壓縮擴充、HTTP/2 WebSocket、`WebSocketStream`、CDP 事件與條件式弱參考 GC。

## 已決定的事項

- **1A（2026-12-11）**：底層協定於 `crates/net` 複用 `MappedHostResolver`、既有 `tokio-rustls 0.26`／`rustls 0.23`（`aws_lc_rs`、平台根憑證合併 `additional_trust_anchors`、ALPN 固定 `http/1.1`）與 `tokio-tungstenite 0.30`（`client_async_with_config`），零新增外部 crate 版本與 `unsafe`。不選 `1B`（`hyper` client handshake）與 `1C`（自寫 RFC 6455）。
- **2A（2026-12-11）**：實作完整經典 WHATWG `WebSocket` + `CloseEvent`（含相對 URL、`http`/`https` → `ws`/`wss` 映射、含遠端 `Blob` 的 FIFO `send()`、`site` 的 `ws`/`wss` 站點正規化、Cookie 讀寫、Browser 權威 `Origin`、`Sec-Fetch-*`、不跟隨 `3xx` redirect、Fetch bad-port 阻擋清單與 mixed content 檢查）；明確排除 `permessage-deflate`、RFC 8441、`WebSocketStream`、CSP `connect-src`、HTTP 認證重試與 DevTools `Network.webSocket*` CDP 事件。不選 `2B` 與 `2C`。
- **3A（2026-12-11）**：跨行程傳輸複用既有 per-renderer `control_channel`（`protocol::websocket` 掛入 `RendererHostMsg`／`RendererMsg`），不改動 `crates/ipc`；單 renderer 同時連線上限 `255` 條、單 chunk 上限 `256 KiB`、單則訊息組裝上限 `64 MiB`、雙向 byte-quota 視窗 `2 MiB`（`AddReceiveQuota` 施加 TCP 背壓、`SendAck` 於 task 內非同步扣減 `bufferedAmount`），違規一律 `BadMessage` 且 zero panic。不選 `3B`（雙向 `ipc::data_pipe`）與 `3C`（每連線獨立 `ipc::Endpoint`）。
- **4A（2026-12-11）**：`WebSocket` 與 `CloseEvent` 僅對 JS 暴露於 `Window`、`DedicatedWorker`、`SharedWorker`（`[Exposed=(Window, Worker)]`，不擴充 `dom_wasm` WIT），`dom`／`dom_api` 維持與 V8 及 IPC 無關；活躍連線比照 `XMLHttpRequest` 與 `Worker` 由 `ExecutionContext` 的強參考 `HeapVector` 保活，於 `close` 派送完畢或文件／worker 銷毀時移除。不選 `4B`（條件式弱參考 GC）與 `4C`（擴充 WIT）。
- **5A（2026-12-11）**：分 3 個階段實作（第 1 段網路核心與 Browser／IPC 邊界、第 2 段 DOM／JS 與 `renderer` 端到端整合、第 3 段 WPT 納管／示範情境／文件收尾），每段各自驗證並執行 mutation test。不選 `5B`（2 段）與 `5C`（4 段）。
- **1-1A（2026-12-11）**：Mixed content 與 Fetch §2.9 bad port 均於 Browser／`net` 握手前統一非同步拒絕（當來源 `origin` 或 `top_frame_origin` 為 potentially trustworthy 且目標 `ws:` 非 potentially trustworthy 時阻擋，`localhost`、`*.localhost`、`127.0.0.1`、`[::1]` 放行），直接回覆異常關閉 `Closed { failed: true, was_clean: false, code: 1006, reason: "" }`（對齊現行 WHATWG Mixed Content Level 2、Fetch §2.9、Chrome 與所釘 WPT `websockets/mixed-content.https.any.js`、`websockets/Create-blocked-port.any.js`）。不選 `1-1B`（建構期同步拋 `SecurityError`）。
- **1-2A（2026-12-11）**：Browser 端複用 `crates/browser/src/render_process_host.rs` 既有的 `(loader: u64, worker: Option<WorkerToken>)` → `LoaderParams` 權威查表，並將 `WebSocketHost` 作為 per-renderer 狀態掛在 `IoThreadHost` 上（各自維護 `socket_id -> ActiveSocket`、上限 `255` 與雙向 `2 MiB` quota，於 `IoThreadHost` 釋放或 worker 停止時中止對應連線）；`rustls` 設定在 `crates/net` 透過既有 `rustls-platform-verifier` 合併 `additional_trust_anchors` 並將 ALPN 固定為 `["http/1.1"]`。不選 `1-2B`（`StoragePartition` 集中式 `WebSocketHost`）。
- **2-1A（2026-12-11）**：`dom` → `renderer::WebSocketManager` 的出站指令採即時推入 callback（`dom::WebSocketSubmitter` 與 `Dom::set_websocket_submitter`，比照 `CryptoSubmitter`；未安裝時退回 `dom.changes` 並提供 `take_websocket_commands()` 供 `dom_js` 測試使用），不選 `2-1B`（event-loop turn 結尾拉取佇列 `take_websocket_commands()`）。
- **2-2A（2026-12-11）**：遠端 `Blob` 的 `send(blob)` 複用 `renderer::BlobReaderManager` 的 pull-driven `Streaming` 模式，輪到上行 FIFO 前端且連線 `OPEN` 時依 `min(剩餘上行 2 MiB 視窗, 256 KiB)` 逐塊拉取並分片送出，配合 `SendAck` 施加端對端背壓；單筆上行超過 `MAX_WEBSOCKET_MESSAGE_BYTES`（`64 MiB`）、`BlobBacking::Broken` 或讀取中途失敗時改送 `Abort` 並於本地派送 `error` + `close(1006, wasClean = false)`。不選 `2-2B`（`Buffered` 整塊讀入 `Vec<u8>`）。
- **2-3A（2026-12-11）**：所有下行事件（`Opened`、`SendAck` 扣減 `bufferedAmount`、完整 `Message`、`Closing`、`Closed`）依序排入 `ExecutionContext` 的 `ElementTaskKind::WebSocket`，二進位資料於派送當下才依 `ws.binaryType` 物化為 `Blob` 或 `ArrayBuffer`；每連線維持 `remaining_net_quota + held_for_queued_tasks + inbound.held_quota == 2 MiB` 不變式，一般訊息於 `message` task 實際投遞時回補 `AddReceiveQuota`（`0` 位元組不送），僅在 `held_for_queued_tasks == 0`、`remaining_net_quota == 0` 且仍有未完成訊息（`fin == false`）時提前釋放 `inbound.held_quota`，避免 `(2 MiB, 64 MiB]` 單則大訊息死鎖。不選 `2-3B`（收到 `MessageChunk` 立即無條件回補）。
- **3-1A（2026-12-11）**：全量試跑並於 `tests/wpt/include.txt` 納管經典 `websockets/`（排除 `websockets/stream/`、`?wpt_flags=h2` 與 `permessage-deflate` 等明確範圍外項目，並對未支援相依如 `serviceworker` 標記帶理由之 `.ini`），同時重跑收斂全部 8 支受影響既有 `.ini`（`cookies/` 3 支、`html/` 2 支、`workers/` 3 支）。不選 `3-1B`（僅抽樣納管 30–50 支核心檔）。
- **3-2A（2026-12-11）**：在 `resources/demo.html` 新增英文離線自足 `#websocket-demo` 面板（自動檢查按鈕覆蓋介面與常數、無效 URL fragment／重複 subprotocol 驗證、`CloseEvent` 屬性與 `ws://127.0.0.1:22/` bad-port 非同步 `error` + `close(1006)`，另附 URL 輸入框與 `Connect`／`Send`／`Close` 按鈕供手動連線任意本機 echo server），搭配 `tests/scenarios/websocket.txt` 驗證而不擴充 `crates/shell/src/scenario.rs`（跨行程真連線 echo／Cookie／大 payload／worker／導覽中止由 `crates/shell/tests/it/websocket.rs` 覆蓋）。不選 `3-2B`（於 `scenario.rs` 新增暫時 loopback WebSocket server 指令）。

## 待決定

無。

## 之後的可能

- 若未來高吞吐 WebSocket 出現 control channel 競爭，將 `protocol::websocket` payload 搬移至雙向 `ipc::data_pipe`（對 DOM 層透明）。
- 支援 `permessage-deflate`（RFC 7692）與 WebSocket over HTTP/2（RFC 8441）。
- 依全站 CSP 擴充補上 `connect-src` 檢查。
- 補上 DevTools `Network.webSocketCreated`／`webSocketWillSendHandshakeRequest`／`webSocketHandshakeResponseReceived`／`webSocketFrameSent`／`webSocketFrameReceived`／`webSocketClosed` 事件。
- 待 RFC 0195 落地且全站統一 `HasPendingActivity` 後，評估支援 `WebSocketStream` 與 WHATWG §9.4 條件式弱參考 GC 回收。
- 複用本案在 `crates/net` 抽出的 Fetch bad-port helper 補齊 `fetch()` 與 `XMLHttpRequest` 的 bad-port 阻擋。

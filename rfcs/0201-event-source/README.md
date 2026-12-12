# RFC 0201：`EventSource`（Server-Sent Events）

- 開始日期：2026-12-12
- 狀態：✅ 已完成：2026-12-12
- 細節：無

## 摘要

為 machopo 實作 WHATWG HTML §9.2 的 `EventSource`（Server-Sent Events，SSE）介面，僅對 JavaScript 暴露於 `Window`、`DedicatedWorker` 與 `SharedWorker`（`[Exposed=(Window, Worker)]`，不限 `[SecureContext]`，不擴充 `dom_wasm` WIT）。傳輸層完全複用既有 `FetchResource`（`stream_response: true`）與 `ipc::data_pipe` 串流管線，零新增 Browser IPC 訊息種類、零新增外部 crate、零新增 `unsafe`、不動 `crates/ipc`；由 `protocol`/`browser`/`net` 補上受嚴格驗證的免 preflight `Last-Event-ID`、`ResponseHead.permanent_redirect_url`（區分 `301`/`308` 與 `302`/`303`/`307` 重連目標）、免除長連線 60 秒 body idle `read_timeout`、無 `Content-Type` 跳過 `read_ahead(512)`，以及共用 Mixed Content Level 2 與 Fetch §2.9 bad-port 檢查；由引擎無關的 `dom`／`dom_api`／`renderer` 層實作連線重連狀態機、WHATWG §9.2.6 Event Stream 增量解析器與 `window.stop()`／換頁／worker 中止，分 2 段完成並納管上游 `eventsource/` WPT。

## 動機

Server-Sent Events（`EventSource`）是現代網頁即時單向推播的標準協定，廣泛用於 AI 串流回應、即時儀表板、開發者熱重載與通知系統。目前 machopo 尚無 `EventSource`：

1. **欠缺 `EventSource` 介面與 SSE 解析器**：頁面呼叫 `new EventSource(...)` 會拋 `ReferenceError`，既有 4 支 WPT 預期檔（`workers/` 3 支介面暴露測試與 `fetch/api/request/destination/fetch-destination.https.html`）亦因此殘留失敗項。
2. **既有串流底座已齊備但缺長連線微調**：`FetchResource` 的 `stream_response: true` 與 `ipc::data_pipe`、`content_encoding` 增量解壓皆已就緒，但 [crates/net/src/http.rs](../../crates/net/src/http.rs) 的全域 60 秒 `read_timeout` 會切斷閒置長連線，[crates/net/src/url_loader.rs](../../crates/net/src/url_loader.rs) 的 `AtRedirects::Follow` 尚未區分永久／暫時轉址目標，且跨源重連帶 `Last-Event-ID` 時若走一般 author header 會誤觸 CORS preflight（違反 HTML §9.2.2）。

### 目標

- 於 `Window`、`DedicatedWorker`、`SharedWorker` 僅對 JS 暴露符合 WHATWG HTML §9.2 的 `EventSource`（含 `EventSourceInit`、`CONNECTING`/`OPEN`/`CLOSED` 常數、`url`/`withCredentials`/`readyState`/`onopen`/`onmessage`/`onerror` 與 `close()`）。
- 完整實作 WHATWG §9.2.6 Event Stream 增量解析器（`encoding_rs` UTF-8 串流解碼、單次開頭 BOM 剝除、跨 chunk `CR`/`LF`/`CRLF`、`:` 註解、`data`/`event`/`id`/`retry`、空行派發 `MessageEvent`、`lastEventId` 跨重連維持與 UTF-8 編碼送出）。
- 複用既有 `FetchResource` 串流管線並維持嚴格 Browser 安全邊界：Browser 驗證 `EventSource` 專用欄位（防繞過 `fetch()` 的 CORS preflight），共用 Mixed Content Level 2 與 Fetch §2.9 83 個 bad-port 檢查（含每一跳 redirect），免除長連線 60 秒 body idle `read_timeout`，精確處理 `301`/`308` 永久轉址重連與 `302`/`303`/`307` 暫時轉址。
- 接通 `window.stop()` 強制中止關閉並派發 `error`（符合 `eventsource-request-cancellation.window.js`），以及主文件導覽／discard 與 worker 銷毀時的靜默取消與 GC 清理。
- 納管上游 `eventsource/` WPT（含 `dedicated-worker/`、`shared-worker/`），收斂 4 份既有受影響 `.ini`，並補上 `about:demo` 示範區塊與情境測試。

### 不在範圍內

- `dom_wasm` WIT 匯出（維持 JS-only，與 `WebSocket`、`WebCrypto`、`Web Streams`、`XMLHttpRequest` 一致）。
- DevTools 專屬 `Network.eventSourceMessageReceived` CDP 事件（複用 `FetchResource` 後，一般請求仍自動出現在 Network 面板）。
- 條件式弱參考 GC 回收（無 listener 且無腳本參照時提早回收活躍連線；與 `WebSocket`、`XMLHttpRequest` 一致，採強參考保活至 `CLOSED` 或執行環境銷毀）。
- CSP `connect-src` 強制攔截（machopo 目前 CSP 僅執行 `frame-ancestors`）。
- HTTP/1.1 每 host 6 條連線上限（屬全站網路層既有限制）。

### 已更新的 `docs/limitations.md` 條目

完成時已更新 [docs/limitations.md](../../docs/limitations.md)：

- **網路**：新增 `EventSource` 支援範圍與剩餘限制（無 `dom_wasm` WIT、無 DevTools `Network.eventSourceMessageReceived` CDP 事件、無 CSP `connect-src` 與 Service Worker 攔截、`64 KiB` `Last-Event-ID` 與 `64 MiB` 解析緩衝上限、活躍連線以強參考保活至 `CLOSED` 或執行環境銷毀）；同步更新 bad-port 與 CORS 條目，反映 `EventSource` 已納入封鎖與 CORS 範圍。驗收與測試結果見 [progress.md](progress.md)。

## 設計概要

```js
const es = new EventSource("/events", { withCredentials: true });
es.onopen = () => console.log("connected:", es.readyState === EventSource.OPEN);
es.onmessage = (e) => {
  console.log(e.data, e.lastEventId, e.origin);
};
es.addEventListener("status", (e) => {
  console.log("custom event:", e.data);
});
es.onerror = () => {
  if (es.readyState === EventSource.CLOSED) {
    console.log("permanently failed or stopped");
  } else {
    console.log("reconnecting with Last-Event-ID...");
  }
};
```

- 建構 `new EventSource(url, { withCredentials = false })` 時，依 `EventSource` 自身 relevant settings object 解析相對 URL（空字串解析為 base URL，無效 URL 丟 `SyntaxError`），立即以 `readyState = CONNECTING` 排送 CORS `GET` 串流請求（`Accept: text/event-stream`、`Cache-Control: no-cache`、不讀寫 HTTP cache）。
- 僅 HTTP `200` 且 `Content-Type` essence 為 `text/event-stream`（ASCII 不分大小寫，容許參數或尾端 `;`）視為開通：轉 `OPEN` 並派發 `open` 事件，隨後邊收串流 chunk 邊解析事件並於 `EventSource` 自身 realm 派發 `MessageEvent`（`origin` 取當次最終回應 URL 的 origin，`lastEventId` 採已派發事件的最後有效 `id`）。
- 遇非 `200`（如 `204`/`205`/`404`/`503`）、非 `text/event-stream` MIME、CORS 失敗、Mixed Content、bad port、不支援 scheme（`ftp:`/`about:`/`mailto:`/`javascript:`/`file:`）或初期連線錯誤時，直接 fail connection：設 `readyState = CLOSED` 並派發 `error` 事件，不再重連。
- 連線開通後若伺服器關閉連線（EOF）或串流中斷，轉回 `CONNECTING`、派發 `error` 事件，等待 `reconnectionTime`（預設 3,000 ms，可由 `retry:` 欄位更新）後自動發起新請求並附帶 UTF-8 `Last-Event-ID`（遇 `301`/`308` 永久轉址時重連新目標 URL，遇 `302`/`303`/`307` 維持原 URL；`es.url` 屬性始終維持建構時的原始 URL）。
- 呼叫 `es.close()` 立即中止連線與重連計時器、設為 `CLOSED` 且不發事件；呼叫 `window.stop()` 會強制中止文件內所有未關閉 `EventSource`、設為 `CLOSED` 並派發 `error`。

## 詳細設計

### 1. 協定與 Browser 安全邊界（`protocol` / `browser`）

- **`protocol::network::EventSourceRequest`**：
  - 於 [crates/protocol/src/network.rs](../../crates/protocol/src/network.rs) 的 `ResourceRequest` 新增 `pub event_source: Option<EventSourceRequest>`（預設 `None`），結構體包含 `pub last_event_id: Option<String>`。
  - 於 `ResponseHead` 新增 `pub permanent_redirect_url: Option<String>`（預設 `None`）。
- **Browser `check_request` 強制把關（[crates/browser/src/render_process_host.rs](../../crates/browser/src/render_process_host.rs)）**：
  - 當 `request.event_source` 為 `Some(es)` 時，`check_request` 必須驗證：
    1. `request.method == "GET"`、`request.body.is_none()`、`request.body_parts.is_none()`、`request.stream_response == true`。
    2. `request.mode == RequestMode::Cors`、`request.destination == RequestDestination::Empty`、`request.redirect == RedirectMode::Follow`、`!request.keepalive`、`!request.use_cors_preflight`。
    3. `request.headers` 僅允許單一 `("accept", "text/event-stream")`（名稱與值 ASCII 不分大小寫比對），不可夾帶任何其他 header。
    4. 若 `es.last_event_id` 為 `Some(id)`，驗證長度在上限內且不含 `\r`、`\n`、`\0`。
  - 違反任一條件即視為被攻破 renderer，回傳網路拒絕並通報 `BadMessageReason::InvalidEventSourceRequest`（確保 `fetch()` 與惡意 renderer 永遠無法藉此繞過 CORS preflight）。
  - Browser 側對串流 `FetchResource`（`StreamingResourceClient`）預設採 `AtRedirects::Wait` 供 `fetch()`／`XHR` 走 `ReceivedRedirect` → `FollowRedirect`；當 `request.event_source.is_some()` 時改傳 `AtRedirects::Follow`（實作期間由 `shell` 跨行程 `301` 測試抓出此問題並補上對應 mutation test），讓 `net::url_loader` 直接跟隨重導並計算 `permanent_redirect_url`。

### 2. 網路層微調（`net`）

- **共用安全檢查**：將 [crates/net/src/websocket.rs](../../crates/net/src/websocket.rs) 既有的 `is_bad_port`（Fetch §2.9 83 個埠）與 `is_mixed_content`（Mixed Content Level 2）抽出至 `crates/net` 內部共用模組（如 `security.rs`），供 `websocket` 與 `url_loader`（`request.event_source.is_some()` 的起始 URL 與每一跳 redirect 目標 URL）共用。
- **免 preflight 的 `Last-Event-ID` 與 `Cache-Control: no-cache`（[crates/net/src/url_loader.rs](../../crates/net/src/url_loader.rs)）**：
  - `EventSource` 請求設 `load_flags = LoadFlags { disable_cache: true, bypass_cache: true, .. }`：依 [crates/net/src/http_cache/transaction.rs](../../crates/net/src/http_cache/transaction.rs) 既有機制，這會跳過 HTTP cache 讀寫並於底層 `network()` 自動送出 `Cache-Control: no-cache`（不進 `request.headers`，故不觸發 CORS preflight）。
  - 在 `cors.preflight()` 之後，若 `request.event_source` 攜帶非空 `last_event_id`，將其 UTF-8 原始位元組以 isomorphic ByteString（逐 byte 轉 `char::from(b)`）附加為 `("last-event-id", ...)` 至 `sent`，使其既不觸發跨源 `OPTIONS` preflight（對齊 HTML §9.2.2 與 Chromium `kPreventPreflight`），又能原封不動送出非 ASCII UTF-8（通過 `format-field-id-2.any.js` 與 `request-credentials.window.js`）。
- **永久轉址追蹤**：於 `url_loader::load()` 的 redirect 迴圈加入 `still_permanent = true` 與 `permanent_redirect_url: Option<String>`；當 `raw.status` 為 `301 | 308` 且 `still_permanent` 為 `true` 時更新 `permanent_redirect_url = Some(next.to_string())`，遇 `302 | 303 | 307` 即設 `still_permanent = false`。最終寫入 `ResponseHead.permanent_redirect_url`。
- **無 `Content-Type` 跳過 `read_ahead(512)`**：`respond()` 中若 `request.event_source.is_some()` 且回應無 `Content-Type` header，直接以空 `mime_type` 回傳 `ResponseHead`，避免永不關閉且漏送 `Content-Type` 的 SSE 連線被 `read_ahead(SNIFF_LENGTH)` 阻塞。
- **依請求控制的 `read_timeout`（[crates/net/src/http.rs](../../crates/net/src/http.rs)）**：移除 `reqwest::ClientBuilder::read_timeout(60s)`（保留 `connect_timeout(30s)`）；於 `HttpTransport::send()` 等回應標頭仍包 60 秒 `tokio::time::timeout`，`HttpBody` 攜帶 `read_timeout: Option<Duration>`，一般請求維持 `Some(60s)`，`EventSource` 設 `None`，逾時統一轉 `NetErrorCode::TimedOut`。

### 3. DOM、解析器與 Renderer 接線（`dom` / `dom_api` / `dom_js` / `renderer`）

- **GC 物件與強參考保活（`crates/dom/src/eventsource.rs`）**：
  - `EventSource` 寄宿於 `EventTargetImpl` 的 `event_source: Member<EventSourceData>`（`elise::GcObject`），plain 狀態放在 `LocalExternal<Cell<Option<Box<EventSourceState>>>>`（與 `WebSocketData` 同模式，操作期間取出再放回，零額外 `RefCell`）。
  - 活躍連線（`readyState != Closed`）以 `ExecutionContext::event_sources: Member<HeapVector<EventTargetImpl>>` 強參考保活；轉入 `Closed` 或環境銷毀時立即移出。
  - 新增 `ElementTaskKind::EventSource` 與 `NativeAction::EventSourceReconnect`，確保事件派送與重連計時器嚴格歸屬所屬 `ExecutionContext` 的 event loop。
- **WHATWG §9.2.6 增量解析器（[crates/dom/src/eventsource.rs](../../crates/dom/src/eventsource.rs)）**：
  - 內含 `encoding_rs::Decoder`（`UTF_8.new_decoder_with_bom_removal()`，自動僅剝除串流最開頭單一 UTF-8 BOM，第二個 BOM 依規範保留，非法 UTF-8 序列轉 U+FFFD），以 `8 KiB` 切片逐段解碼以限制暫態記憶體。
  - 行狀態機跨任意 chunk 邊界切分 `\r`、`\n`、`\r\n`（記住前一個 chunk 尾端是否為 `\r` 以便吞掉下一個 chunk 開頭的 `\n`，單獨 `\r` 立即送行不等待後續 chunk）。
  - 欄位處理：
    - 空行：觸發 dispatch（先將 `last_event_id_buffer` 寫入 `last_event_id`；若 `data_buffer` 為空則清空 `event_type_buffer` 並透過 `EventSourceParsed::LastEventId` 仍提交最新 `last_event_id` 而不派發 `MessageEvent`；否則移除尾端單一 `\n`，建構 `MessageEvent`［`type` 預設 `"message"`，`data`，`origin = event_stream_origin`，`lastEventId = last_event_id`，`isTrusted = true`］，清空 `data_buffer` 與 `event_type_buffer`）。
    - `:` 開頭：註解，忽略。
    - 其餘行切第一個 `:` 得分欄位名與值（無冒號則整行為欄位名、值為空字串），若值開頭是單一 `U+0020` 空白則剝除一個：
      - `event`：覆寫 `event_type_buffer`。
      - `data`：附加值與一個 `\n` 至 `data_buffer`。
      - `id`：若值不含 `U+0000` NUL 才覆寫 `last_event_id_buffer`（含 NUL 則整個欄位忽略，保留前值；空值與無冒號 `id` 會將 buffer 設為空字串；超 `64 KiB` 回傳 `EventSourceParseError::LastEventIdTooLong`）。
      - `retry`：僅當值非空且全為 ASCII 數字（`0..=9`）時飽和解析為毫秒數更新 `reconnection_time_ms`（其餘忽略）。
      - 其他欄位名：忽略。
  - 串流結束（EOF）時丟棄未結尾行與未派發緩衝（不模擬尾端空行，未提交的 `id:` 不覆寫 `last_event_id`）。
- **WebIDL 介面與 cross-realm 行為（[crates/dom_api/src/interfaces.rs](../../crates/dom_api/src/interfaces.rs)、[crates/dom_api/src/eventsource.rs](../../crates/dom_api/src/eventsource.rs)、`crates/dom_js`）**：
  - 宣告 `interface EventSource : EventTarget`（`[Exposed=(Window, Worker)]`，JS-only），建構子 `constructor(url: DomString, eventSourceInitDict?: EventSourceInit)`；以 `this` 的 relevant settings object 解析相對 URL，並於 `EventSource` 自身 realm 建立事件物件（滿足 `eventsource-constructor-url-multi-window.htm` 與 `eventsource-onmessage-realm.htm`）。
  - `Content-Type` 驗證：複用 `form_data::extract_mime_type` 解析回應標頭的 `Content-Type`，檢查 essence（`type/subtype`）為 `text/event-stream`（ASCII 不分大小寫）；無 `Content-Type` 或無法解析或非 `text/event-stream` 一律 fail connection。
  - **永久失敗（`CLOSED` + `error`，不重連）**：HTTP 非 `200`（含 `204`/`205`/`4xx`/`5xx`）、無效或非 `text/event-stream` MIME、`window.stop()`／`Aborted`、`NetError.is_cors_error`、`NetErrorCode::BlockedByClient`（Mixed Content／Fetch §2.9 bad port）、`AccessDenied`、`UnknownUrlScheme`、`InvalidUrl`、`UnsafeRedirect`、`InvalidRedirect`、`TooManyRedirects`、`FileNotFound`、`BlockedByResponse`、`BlockedByOrb`，以及未開通階段的 `SslProtocolError`／`Cert*` 與通用 `Failed`（涵蓋 revoked／broken `blob:` URL）。
  - **自動重連（`CONNECTING` + `error` + `retry` 計時器）**：（1）已開通（`OPEN`）之後的正常 EOF 或任何非 `Aborted` 串流中斷；（2）連線／重連階段遭遇暫時性傳輸錯誤（`NameNotResolved`、`ConnectionRefused`、`ConnectionReset`、`ConnectionFailed`、`TimedOut`）。
  - **安全與記憶體上限**：`Last-Event-ID` 上限 `64 KiB`（`65,536` bytes），Browser `check_request` 驗證超限或含 `\r`/`\n`/`\0` 一律判 `BadMessage`，合法 renderer 亦於收到超過 `64 KiB` 的 `id:` 時立即本地失敗關閉（`CLOSED` + `error`）而不送超限請求；`EventSourceParser` 單行與單事件累加緩衝上限 `64 MiB`，超限即中止串流並轉 `CLOSED` + `error`。
- **Renderer 串流整合（[crates/renderer/src/eventsource.rs](../../crates/renderer/src/eventsource.rs)、[crates/renderer/src/render_thread.rs](../../crates/renderer/src/render_thread.rs)、[crates/renderer/src/worker_thread.rs](../../crates/renderer/src/worker_thread.rs)）**：
  - 主執行緒與 worker 共用 `EventSourceManager`，透過即時推入 `EventSourceSubmitter` 發送 `RendererHostMsg::FetchResource { stream_response: true, event_source: Some(...) }` 與 `CancelResource`，收到 `ResourceResponseHead` 後以 `ipc::data_pipe::Consumer` 依 `64 KiB`（`BYTES_PER_TASK`）分批讀取並送入 `dom_api::event_source_chunk`（`Consumer::watch` 非同步喚醒），`ResourceComplete` 與 `Read::Done` 會合後只把 `Option<NetError>` 交給 `dom_api::event_source_complete`（不暴露 `ipc::TimeTicks` 至 `dom_js`）。
  - `window.stop()`：於 [crates/dom_api/src/frame_ops.rs](../../crates/dom_api/src/frame_ops.rs) 的 `stop_local_subtree` 中止該文件所有活躍 `EventSource`（取消請求與重連計時器、設為 `CLOSED`、派發 `error`）；換頁／`discard_one_document`／top-level `set_frame_document` 與 worker 銷毀則靜默取消並清理。

### 測試

- **單元測試**：
  - `crates/protocol/src/network.rs`：`EventSourceRequest` 序列化與驗證輔助檢查。
  - `crates/net`：`301`/`308` vs `302`/`303`/`307`（含 `301→302`、`302→301`）`permanent_redirect_url` 測試、跨源重連帶非 ASCII UTF-8 `Last-Event-ID` 不觸發 CORS preflight、`Cache-Control: no-cache` 不進 HTTP cache、無 `Content-Type` 不卡死、bad port／Mixed Content 封鎖，以及長連線 body read timeout 解除不影響一般請求 60s 逾時。
  - `crates/browser`：`check_request` 對所有非法 `EventSource` 請求（非 `GET`、帶 body、帶額外 header、`last_event_id` 含 `\r`/`\n`/`\0`、非 `Cors` mode、非 `Empty` destination）一律判 `BadMessage`。
  - `crates/dom_api`：§9.2.6 解析器全面單元測試（BOM／雙 BOM、跨 chunk UTF-8 與 `CRLF`、`id` 含 NUL／清空／跨事件持久、`retry` 合法與非法值、空 `data`、EOF 殘留、註解與多行 `data`）。
- **整合與跨行程測試**：
  - `dom_js` 整合測試（新增 `eventsource` 模組）：WebIDL 介面與常數、URL 解析與 cross-realm 建構、`MessageEvent` realm、狀態轉換、`close()`、`window.stop()`、GC 保活、換頁與 worker 銷毀。
  - `shell` 跨行程整合測試（新增 `eventsource` 模組）：真實 sandboxed renderer 跨行程對 loopback HTTP server 端到端測試（`Window`、`DedicatedWorker`、`SharedWorker`、`text/event-stream` 串流、重連帶 UTF-8 `Last-Event-ID`、`301` 永久轉址重連、`window.stop()` 中止、CORS 與 `withCredentials`、非 `200`／錯 MIME 失敗）。
- **WPT、情境與 Mutation test**：
  - 納管上游 `eventsource/`（含 `dedicated-worker/`、`shared-worker/`）並收斂 4 份既有 `.ini`。
  - 新增 `about:demo` `#eventsource-demo` 面板與對應的 `eventsource` 情境測試（置於 `tests/scenarios/`）。
  - 第 1、2 段皆跑針對關鍵邊界與安全不變式的 mutation test（結果記於 `progress.md`，收尾時移除暫存 TOML）。

### 分階段

- **第 1 段：網路微調 + DOM／`dom_api`／`dom_js`／`renderer` 端到端實作**
  - 完成 `protocol`/`net`/`browser` 擴充、`dom`/`dom_api`/`dom_js`/`renderer` 端到端實作、單元與跨行程 `shell` 測試、以及第 1 段 mutation test。
- **第 2 段：WPT 納管、示範／情境與文件收尾**
  - 試跑並納管 `eventsource/` 與收斂既有 4 份 `.ini`，修補任何 WPT 揭露的規範細節並補測試／mutation test，加入 `about:demo` 面板與 `eventsource` 情境，完成文件定稿與清理。

## 缺點

- `ResourceRequest` 與 `ResponseHead` 各增加一個小欄位（`event_source`、`permanent_redirect_url`），前者由 Browser `check_request` 額外驗證。
- `EventSource` 活躍連線採強參考保活至 `CLOSED` 或環境銷毀，若頁面建立未關閉且無 listener 的連線並丟棄參照，記憶體與連線會延至換頁或關閉才釋放。
- 尚無 DevTools `Network.eventSourceMessageReceived` 逐筆訊息檢視事件。

## 理由和其他做法

- **網路管線**：不另建 Browser `EventSourceHost`（選項 B），因 SSE 本質是標準 HTTP `GET` 回應串流，複用 `FetchResource`（選項 A）可直接繼承 HTTP/1.1 & HTTP/2、TLS、Cookie、CORS、`Sec-Fetch-*`、解壓與 DevTools Network 紀錄，改動量小且對齊 Chromium。
- **長連線逾時**：不保留全域 60 秒 `read_timeout`（選項 B），改由 `HttpTransport`/`HttpBody` 依請求決定（選項 A），免除 SSE 閒置 60 秒無故重連，同時維持單一 `reqwest::Client` 連線池不增加額外資源。
- **永久轉址重連**：不為單一功能開子資源 `AtRedirects::Wait`（選項 B），亦不放棄區分 `301`/`308`（選項 C）；採 `ResponseHead.permanent_redirect_url`（選項 A）零額外 IPC 來回即 100% 符合規範，未來若實作 CSP 走 Browser `PolicyContainer` 時直接為終局設計，若整條子資源管線改 `AtRedirects::Wait` 亦可由編譯器引導無痛遷移。

## 先例

- **Chromium（Blink）**：`modules/eventsource/event_source.cc` 與 `event_source_parser.cc` 位於 renderer 側，透過 `ThreadableLoader` 走標準 `URLLoader`（`Mojo DataPipe`）並以 `CorsPreflightPolicy::kPreventPreflight` 免除 `Last-Event-ID` preflight，且對活躍串流不設固定 60 秒 body idle read timeout。差異在於 Chromium 子資源 redirect 採每跳 `WillFollowRedirect` IPC、GC 採條件式 `HasPendingActivity`、並額外回報 `Network.eventSourceMessageReceived` CDP 事件。

## 已決定的事項

2026-12-12 確認：

1. **1A（網路與 IPC 邊界）**：複用既有 `FetchResource`（`stream_response: true`）＋ `ipc::data_pipe`；於 `ResourceRequest` 新增受 Browser `check_request` 嚴格驗證的 `EventSource` 專用欄位以免除 `Last-Event-ID` 的 CORS preflight，搭配 `LoadFlags { disable_cache: true, bypass_cache: true }` 送 `Cache-Control: no-cache` 並跳過快取，且對無 `Content-Type` 的 SSE 回應跳過 `read_ahead(512)`。不選 1B（獨立 Browser `EventSourceHost`），避免重複維護整條 HTTP 堆疊並對齊 Chromium。
2. **2A（長連線 `read_timeout`）**：將 60 秒 `read_timeout` 從 `reqwest::ClientBuilder` 移至 `HttpTransport::send()` 與 `HttpBody::next()` 依請求套用，對 `EventSource` 免除 body idle read timeout（保留 connect 30s 與標頭 60s 逾時，共用單一連線池）。不選 2B（保留全域 60s 逾時），避免真實閒置推播每分鐘無故斷線重連。
3. **3A（永久轉址重連 URL）**：維持子資源 `AtRedirects::Follow`，於 `ResponseHead` 新增 `permanent_redirect_url: Option<String>` 追蹤前置連續 `301`/`308` 目標供重連使用（遇 `302`/`303`/`307` 停止更新）。不選 3B（為單一功能開子資源 `AtRedirects::Wait`）與 3C（不區分永久／暫時轉址）。
4. **4A（功能範圍與暴露邊界）**：完整經典 WHATWG HTML §9.2 `EventSource`（僅對 JS 暴露於 `Window`、`DedicatedWorker`、`SharedWorker`，不擴充 `dom_wasm` WIT，不限 `[SecureContext]`），共用 Mixed Content Level 2 與 Fetch §2.9 bad-port 檢查，接通 `window.stop()` 與換頁／worker 中止，採 `ExecutionContext` 強參考保活至 `CLOSED` 或環境銷毀。不選 4B（同步實作 `Network.eventSourceMessageReceived` CDP／條件式 GC／WIT 匯出）。
5. **5A（分階段規劃）**：分 2 段完成（第 1 段：網路微調與 `dom`／`dom_api`／`dom_js`／`renderer` 端到端實作及測試；第 2 段：WPT 納管、示範／情境與文件收尾）。不選 5B（拆成 3 段）。

6. **1-1A（網路錯誤重連 vs 永久失敗）**：於 `NetError` 保留 `NetErrorCode::Failed` 並新增 `pub is_cors_error: bool`，另增 `NetErrorCode::BlockedByClient` 供 Mixed Content 與 bad port 使用；非 `200`／錯 MIME／`Aborted`（`window.stop()`）／CORS／policy block／不支援 scheme／redirect 結構錯誤與未開通階段的憑證或通用錯誤一律永久 `CLOSED` 不重連；已開通後的 EOF／非 `Aborted` 中斷，以及未開通階段的暫時性傳輸錯誤（`NameNotResolved`、`ConnectionRefused`、`ConnectionReset`、`ConnectionFailed`、`TimedOut`）排程自動重連。不選 1-1B（未開通前一切網路錯誤永久關閉），避免伺服器重啟時重連首跳即永久死亡。
7. **1-2A（`dom` ↔ `renderer` 交握方式）**：於 `dom` 新增即時推入 `EventSourceSubmitter`（未安裝時回退至內部佇列供 `dom_js` 測試），並於 `renderer` 新增主執行緒與 worker 共用的 `EventSourceManager`（底層直發既有 `FetchResource { stream_response: true }`／`CancelResource`、共用 `ipc::data_pipe::Consumer` 與 `NetworkAgent`）。不選 1-2B（擴充 `FetchHostRequest`／`LoadSink` 與 `xhr_streams` 為三向分支），避免重連計時器／`window.stop()`／換頁漏排空及狀態糾纏。
8. **1-3A（`Last-Event-ID` 與解析緩衝上限）**：`Last-Event-ID` 上限 `64 KiB`（Browser `check_request` 違規判 `BadMessage`，合法 renderer 端同步拒收超限 `id:` 並本地關閉以免觸發 `BadMessage`）；`EventSourceParser` 單行／單事件累加緩衝上限 `64 MiB`（超限中止並轉 `CLOSED` + `error`，對齊 `WebSocket` 防護無 commit limit 平台的 OOM）。不選 1-3B（解析器不設上限）。
9. **2-1A（WPT `eventsource/` 納管與既有 `.ini` 收斂）**：於 `tests/wpt/include.txt` 整目錄納管 `eventsource/`（逐一排查修正實作問題，僅對不支援前置能力如 `serviceworker` 留精準 `.ini` 並附註解），同時收斂受 `EventSource` 暴露影響的 4 份既有 `.ini`（`expected-self-properties.worker.js.ini`、`001.worker.js.ini`、`003.any.js.ini`、`fetch-destination.https.html.ini`）。不選 2-1B（只挑少數檔案納管）。
10. **2-2A（`about:demo` 區塊、情境與文件收尾）**：於 `resources/demo.html` 新增離線自足 `#eventsource-demo`（驗證暴露、常數、無效網址 `SyntaxError`、離線 `data:text/event-stream` 真實 `open`／`message`／`lastEventId`／自訂事件／`close()` 與 port 22 非同步封鎖失敗），新增 `tests/scenarios/eventsource.txt` 自動驗證，收尾時移除暫存 mutation spec 並更新 `docs/limitations.md`、`docs/architecture.md` 與改到 crate 的 `README.md`。不選 2-2B（僅驗證建構子與封鎖埠）。

## 待決定

無（全數設計與分階段項目皆已確認）。

## 之後的可能

- DevTools `Network.eventSourceMessageReceived` CDP 事件（EventStream 面板逐筆檢視）。
- 與 `XMLHttpRequest`、`WebSocket` 一併實作條件式 `HasPendingActivity` GC 保活。
- 待實作完整 CSP `connect-src` 與 Service Worker 時，將 `EventSource` 自動納入攔截範圍（複用 `FetchResource` 已預留單一整合點）。

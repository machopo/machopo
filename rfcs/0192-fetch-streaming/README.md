# RFC 0192：Fetch 串流回應與 `Request`／`Response` 共用 `Body` 串流語意

- 開始日期：2026-12-11
- 狀態：✅ 已完成：2026-12-11（驗收、WPT 與突變測試結果見 [progress.md](progress.md)）
- 細節：無（設計與選項比較均收錄於本檔）

## 摘要

承接 [RFC 0106](../0106-streaming-loading/README.md) 既有的 `ResourceRequest::stream_response` 串流載入管線（`RendererMsg::ResourceResponseHead`／`ResourceComplete`／`CancelResource`）、[RFC 0190](../0190-web-streams/README.md) 的 Web Streams 核心與 `dom::AbortAlgorithm` `elise::JsEdge` 回呼機制，以及 [RFC 0191](../0191-blob-stream/README.md) 的 `HostByteSources` 底座，在 `Window`、`DedicatedWorker` 與 `SharedWorker` 為 JS 補上 `fetch()` 串流回應與 `Request`／`Response` 共用的 `Body` mixin 串流語意（零新增 `protocol`／`browser`／`net` IPC 訊息、零新增 `unsafe`、零新增 `elise` `GcObject` 種類、零新增外部 crate、`dom_wasm` WIT 零擴張）：

- **引擎無關的 `JsEdge` 擁有權（`0-2B`）**：在既有 `dom::Request` 與 `dom::Response` 各新增一個 `body_stream: elise::JsEdge` 欄位（搭配 `RequestData`／`ResponseData` 的 `body_is_stream: bool`），對齊 [RFC 0190](../0190-web-streams/README.md) 預留模型，同時保留靜態 `BodyData` 首次讀取 `.body` 的惰性具現化與未來 `FetchEvent`／`Cache API`／`dom_wasm`（`JsEdge::embedder_word`）的擴充性。
- **獨立 pull-driven `FetchStreamManager`（`0-3A`）**：在 `dom_api` 複用／別名共用 `StreamPullResult`（對應 `BlobPullResult`）並新增窄介面 `FetchStreamSink { pull_stream, cancel_stream }`；於 `renderer` 新增 `Window` 與 worker 共用的 `FetchStreamManager`，負責對 `body_pipe`（`ipc::data_pipe::Consumer`）施加端對端背壓、同步緩衝取回／`Consumer::watch` 非同步喚醒、`Read::Done` 與 `ResourceComplete { status }` 嚴格會合、發送 `CancelResource` 與 DevTools `NetworkAgent` 結算（並改傳明確 `is_xhr: bool` 區分 `"XHR"` 與 `"Fetch"`）；於 `dom_js` 的 `HostByteSources` 新增 `FetchResponse { stream_id }` 變體，以 `controller_weak` 搭配 `dom::AbortAlgorithm` `JsEdge` 達成同步中止且不釘死棄置串流。
- **單一 Fetch 規範流程與原生讀取（`0-4A`）**：在 `dom_api` 將 `Request`／`Response` 的 `clone()`、`bodyUsed` 與 6 個消費方法改採 `#[calls_script]` 並於 `ScriptHost` 補預設 no-op 窄 body-stream hook（不改動 `InfoFront::read`／`mutate` 熱路徑），讓 `dom_api` 繼續保有 `new Request`（含 `RequestInit.duplex` 與 body 轉移）、`new Response`、`clone()`（原生 `tee`）與 `fetch()` 的單一驗證流程；在 `crates/dom_js/src/streams/` 安裝 JS-only 的 `Request.prototype.body`／`Response.prototype.body` getter，並新增原生 `READ_REQ_COLLECT_BYTES`（嚴格要求 `Uint8Array` chunk、不碰可被腳本竄改的 `getReader()`／`read()`／`Promise.prototype.then`）。跨網路 `ReadableStream` 上傳另案處理，`fetch()` 遇到 `body_is_stream == true` 時明確以 `TypeError` reject。

## 動機

1. **`fetch()` 必須等待整份回應下載完才 resolve**：`crates/renderer/src/loader.rs` 目前僅對 `XMLHttpRequest` 設定 `resource.stream_response = true`，導致串流／無盡頭 HTTP 回應永遠無法 resolve `fetch()` 的 promise，且收到回應後 `AbortController.abort()` 無法中止底層網路連線。
2. **`Request` 與 `Response` 缺少 `.body` 與 `ReadableStream` 支援**：網頁無法使用 `response.body.getReader()`、`new Response(readableStream)`、`new Request(url, { body: readableStream, duplex: "half" })`，也無法經由 `clone()` 以 `tee()` 分叉串流或完整透過 `new Request(url, request)` 搬移 body stream；既已納管的 `tests/wpt/metadata/fetch/` 中仍有大量 `*stream*.ini`（例如 `tests/wpt/metadata/fetch/api/basic/stream-response.any.js.ini`、`tests/wpt/metadata/fetch/api/basic/stream-safe-creation.any.js.ini`、`tests/wpt/metadata/fetch/api/response/response-from-stream.any.js.ini`、`tests/wpt/metadata/fetch/api/request/request-init-stream.any.js.ini`、`tests/wpt/metadata/fetch/api/request/request-clone-readable-stream-body.any.js.ini`）標註失敗。
3. **跨行程與串流底座均已就緒**：`crates/protocol/src/renderer.rs` 已具備 `ResourceResponseHead { head, body, body_pipe }`、`ResourceComplete { status }` 與 `CancelResource`，`crates/dom_js/src/streams/source.rs` 也已建立可重用的 `HostByteSources`。

### 目標

- `fetch()` 於 `Window`、`DedicatedWorker` 與 `SharedWorker` 啟用 `resource.stream_response = true`，收到 `ResourceResponseHead` 即 resolve `Response`；body 透過 `body_pipe` 以 pull-driven 方式供應 `type: "bytes"` `ReadableStream`（上限 64 KiB／pull，支援 default 與 BYOB reader）。
- 依 Fetch 規範於 `Request.prototype` 與 `Response.prototype` 暴露 JS-only 的 `body` getter（`[SameObject]`，null body 時回 `null`）。
- 支援 `new Response(readableStream, init)`、`new Request(input, { body: readableStream, duplex: "half" })`（含 `duplex` 驗證與 `GET`/`HEAD`／locked／disturbed 檢查）、`new Request(url, existingRequest)` body 轉移與原 `Request` 置入 dummy disturbed／locked stream。
- `bodyUsed` 與 stream `disturbed` 狀態保持一致；`clone()` 在 stream 已具現化時呼叫原生 `tee(stream, false)`（未具現化維持零配置 `BodyData::clone()`）。
- `text()`、`json()`、`arrayBuffer()`、`bytes()`、`blob()` 與 `formData()` 統一透過原生 `READ_REQ_COLLECT_BYTES` 消費 `ReadableStream`（嚴格要求 `Uint8Array` chunk、對 prototype 竄改免疫）。
- 網路錯誤與 `AbortController.abort(reason)` 正確 error 串流並透過 `CancelResource` 關閉底層 `URLLoader`；DevTools 持續正確區分 `"XHR"` 與 `"Fetch"`。
- 收斂 `tests/wpt/metadata/fetch/` 下受惠的串流相關 `.ini`。

### 明確不在範圍內

- 跨網路 `ReadableStream` 串流上傳（`fetch(url, { method: "POST", body: readableStream, duplex: "half" })` 的反向 `ipc::data_pipe`、HTTP/2+ 限制與 `421`／不可重播 redirect 處理，如 `tests/wpt/metadata/fetch/api/basic/request-upload.any.js.ini`、`tests/wpt/metadata/fetch/api/basic/request-upload.h2.any.js.ini`、`tests/wpt/metadata/fetch/api/basic/request-upload-421.any.js.ini`）；`fetch()` 遇 JS stream `Request` 一律以 `TypeError` reject。
- `TextDecoderStream`／`TextEncoderStream` 與 `CompressionStream`／`DecompressionStream`。
- `ServiceWorker` `FetchEvent` 與 `Cache API`。
- `dom_wasm` WIT 與 Lua 前端的擴充。
- 非串流既有 `fetch()` 限制（例如 `integrity`／SRI、`keepalive` 64 KiB 限制、`window` 選項、`blob:` URL 撤銷窗口等）。

### 預計解決的 `docs/limitations.md` 限制

- 「Bindings 和 DOM API」→ Web Streams：從串流消費者未接線項目中改為僅剩 Fetch 串流上傳與 Encoding。
- 「網路」／`fetch()` 段落：移除「`fetch()` 等整份 body 收完才 resolve」、「`Request` 和 `Response` 沒有 `body`（`ReadableStream`，尚未接線）」與「`new Request(url, request)` 拿不到它的 body」，改為僅記錄跨網路 `ReadableStream` `Request.body` 上傳尚未支援（於 `fetch()` 以 `TypeError` reject）。

## 設計概要

完成後，網頁與 worker 腳本可在回應標頭送達當下即開始逐塊讀取網路資料，並在 `Request`／`Response` 上以標準 `ReadableStream` 組合、分叉與消費：

```js
// 1. 收到 response head 即 resolve，無須等待整個回應 EOF
const ac = new AbortController();
const res = await fetch("/stream", { signal: ac.signal });
const reader = res.body.getReader();
const { value, done } = await reader.read();

// 2. 提前取消或 abort 會立即送出 CancelResource 關閉底層連線
await reader.cancel(); // 或 ac.abort("stop")

// 3. 以自訂 ReadableStream 建立 Response / Request 並分叉消費
const r1 = new Response(userByteStream);
const r2 = r1.clone();
const [text, bytes] = await Promise.all([r1.text(), r2.bytes()]);

const req = new Request("/upload", {
  method: "POST",
  body: userStream,
  duplex: "half",
});
const moved = new Request("/upload-2", req); // req.body 轉為 disturbed + locked dummy stream
```

對 `fetch(req)` 傳入由 JS `ReadableStream` 建構的 `Request`（`body_is_stream == true`）時，會直接回傳 rejected `TypeError` promise，不送出網路請求。

## 詳細設計

### 1. `dom` 引擎無關 `body_stream` 槽位（`crates/dom/src/fetch.rs`）

- 於 `Request` 與 `Response`（兩者皆為既有 `elise::GcObject`）各新增 `body_stream: JsEdge` 欄位（初始化為 `()`，不新增 `GcObject` 種類）。
- 補上只借用邊參考的 accessor：`Cx::request_body_stream_edge` 與 `Cx::response_body_stream_edge`。
- 於 `RequestData` 與 `ResponseData` 各新增 `pub body_is_stream: bool`（預設 `false`），表示 body 來源本身為不可同步還原成 `BodyData` 的外部串流（JS 傳入的 `ReadableStream` 或尚在讀取的網路 `body_pipe`），避免在共用於 `FormData`／`XMLHttpRequest` 的 `dom::BodyData` 加入無關變體。
- 靜態 `BodyData` 未讀取 `.body` 時 `body_stream` 維持空槽位；`dom_wasm` 維持 `()` 不受影響，未來實作 WASI 0.3 `stream<u8>` 時可透過 `JsEdge::embedder_word` 存放自身 stream handle。

### 2. 跨層 pull-driven `FetchStreamSink` 與 `FetchStreamManager`（`dom_api`、`renderer`）

- **共用結果型別與 trait（`crates/dom_api/src/`）**：
  - 沿用並公開別名 `StreamPullResult`（對應既有 `BlobPullResult::{Chunk(Vec<u8>), Eof, Error, Pending}`）與 `StreamReadEvent`（`Chunk(Vec<u8>)`、`Eof`、`Error`）。
  - 新增 `pub trait FetchStreamSink`：
    - `fn pull_stream(&self, stream_id: u64, max_bytes: usize) -> StreamPullResult;`
    - `fn cancel_stream(&self, stream_id: u64);`
  - 擴充 `FetchedResponse` 的 body 欄位為 `FetchedResponseBody::{Inline(Arc<[u8]>), Stream(u64)}`（null body 與無 `body_pipe` 的 inline 回應如 `data:`／非串流 `blob:` 走 `Inline`，不配置 `FetchStreamManager` 項目）。
  - 於 `ScriptEngine` 與 `WorkerEngine` 新增預設 no-op 的 `set_fetch_stream_sink` 與 `fetch_stream_event(stream_id, event)`（`crates/dom_wasm/src/engine.rs` 僅同步 `fetch_response` 簽名）。
- **`FetchStreamManager`（`crates/renderer/src/`，`Window` 與 worker 共用）**：
  - 比照 `crates/renderer/src/blob.rs` 的 `BlobReaderManager`，每個執行緒各自以 `Rc<RefCell<FetchStreamManager>>` 擁有活躍中的 `fetch()` 串流表（絕不在借用期間呼入 script）。
  - 每筆 `ActiveFetchStream` 持有 `request_id: u64`、`body_pipe: Option<ipc::data_pipe::Consumer>`、`completion: Option<CompletionStatus>`、`pending_max: Option<usize>`、`devtools_bytes: Vec<bytes::Bytes>`、`record_for_devtools: bool` 與 `head`／metadata（主執行緒供 `NetworkAgent` 結算）。
  - **`register(request_id, head, body_pipe, ...)`**：掛載 `Consumer::watch(move || wake(stream_id))`，但不主動讀取任何位元組，使 512 KiB pipe 容量對上游 `URLLoader` 施加端對端背壓。
  - **`pull_stream(stream_id, max_bytes)`**：
    - `max_bytes == 0` 或查無項目時，取消（若存在）並回傳 `Error`。
    - 若 `completion` 已有 `status.error.is_some()`，移除項目（並完成 DevTools 失敗結算）且回 `Error`。
    - 若 `body_pipe` 為 `Some(pipe)`：
      - `Read::Data(bytes)`：若 `record_for_devtools` 為真則追加至 `devtools_bytes`；清空 `pending_max` 並同步回傳 `Chunk(Vec::from(bytes))`。
      - `Read::Empty`：設定 `pending_max = Some(max_bytes)` 並回 `Pending`（`Consumer::watch` 已自動 re-arm）。
      - `Read::Done`：將 `body_pipe` 設為 `None`，接著檢查 `completion`：
        - `Some(status)` 且 `status.error.is_none()`：移除項目、結算 DevTools `loadingFinished`，回 `Eof`。
        - `Some(status)` 且 `status.error.is_some()`：移除項目、結算 DevTools `loadingFailed`，回 `Error`。
        - `None`：保留 `pending_max = Some(max_bytes)` 並回 `Pending`，等待 `ResourceComplete` 會合。
    - 若 `body_pipe` 已為 `None`：依 `completion` 決定回 `Eof`、`Error` 或繼續 `Pending`。
  - **`on_complete(stream_id, status)`**：
    - 若 `status.error.is_some()`，比照既有 `xhr_streams`（`crates/renderer/src/render_thread/documents.rs`）立即丟棄 `body_pipe = None`。
    - 儲存 `completion = Some(status)`；若 `pending_max` 為 `Some(_)` 且（`body_pipe.is_none()` 或 `status.error.is_some()`），移除項目、結算 DevTools 並派發 `StreamReadEvent::Eof` 或 `StreamReadEvent::Error`；否則留待下次 `pull_stream` 回報。
  - **`drain(stream_id)`**（由主執行緒／worker 既有排程器新增之 `FetchStreamReadable { stream_id }` task 喚醒）：若 `pending_max` 為 `None` 直接回傳 `None`（維持背壓）；否則轉呼 `pull_stream(stream_id, max)` 轉為 `Option<StreamReadEvent>`。
  - **`cancel_stream(stream_id)`**：移除項目、drop `body_pipe`、透過取消回呼送出 `RendererHostMsg::CancelResource { request_id, worker, client_gone: false }`（若 `completion` 尚未抵達則結算 DevTools `loadingFailed`）。
- **開啟 `fetch()` 串流與 DevTools 修正**：
  - 於第 3 階段將 `crates/renderer/src/loader.rs` 改為非同步 `fetch()` 一併設 `resource.stream_response = true`（同步 XHR 維持 `false`）。
  - 修正 `crates/renderer/src/render_thread/network_agent.rs` 的 `will_send`，改由明確的 `is_xhr: bool` 參數判斷 `"XHR"` vs `"Fetch"`（不再以 `request.stream_response && destination == Empty` 推斷）。
  - 在 `crates/renderer/src/render_thread/documents.rs` 與 `crates/renderer/src/worker_thread.rs` 區分 `is_xhr`（續走既有 push 型 `xhr_streams`）與 `fetch()`（收到 `ResourceResponseHead` 後：若為 null body 或 `body_pipe.is_none()` 直接以 `FetchedResponseBody::Inline` 通知 engine 並在 `ResourceComplete` 收尾 DevTools；否則註冊至 `FetchStreamManager` 並以 `FetchedResponseBody::Stream(stream_id)` 立即 resolve `fetch()`；若在 `ResourceResponseHead` 抵達前即收到失敗的 `ResourceComplete`，比照原本 `fetch` 失敗路徑以 `TypeError("Failed to fetch")` reject）。

### 3. `HostByteSources` 擴充與 `AbortSignal` 弱參考中止（`crates/dom_js/src/streams/source.rs`）

- 於 `HostByteSource` 新增 `FetchResponse { stream_id: u64, abort_callback_id: Option<u64> }`，並於 `HostByteSources` 新增 `fetch_to_source: FxHashMap<u64, u64>`（由 `remove_entry` 同步清理）。
- `HostByteSource::FetchResponse` 失敗時以串流所屬 realm 的 `TypeError("Failed to fetch")` error controller（區別於 `Blob` 來源的 `NotReadableError` `DOMException`）。
- 於 `HostSourceEntry` 增加 `controller_weak: Option<v8::Weak<v8::Object>>`，並於 V8 state record 增設一個 optional internal field 保存 `signal` wrapper（供正常結束／取消時取回 `Gc<dom::EventTargetImpl>` 呼叫 `Cx::remove_callback_abort_algorithm`）。
- 在 `V8Engine`／`V8WorkerEngine` 收到 `FetchedResponseBody::Stream(stream_id)` 建立 `Response` 時：
  - 若關聯的 `signal` 已處於 aborted 狀態，立即呼叫 `FetchStreamSink::cancel_stream(stream_id)` 並建立已以 `abort_reason` errored 的 `ReadableStream` 寫入 `response` 的 `body_stream` `JsEdge`。
  - 否則建立 `HostByteSource::FetchResponse` byte stream（`highWaterMark = 0`、上限 `64 KiB`、BYOB 直接寫入與 EOF `respond(0)` 皆沿用既有實作），將其寫入 `response` 的 `body_stream` `JsEdge`，並透過 `Cx::add_callback_abort_algorithm`（其 `JsEdge` callback 僅封裝 `source_id`，**不**強參照 `controller` 或 `Response`）註冊中止回呼。
  - 當 `signal` 觸發 abort 回呼時，依 `source_id` 移除項目、呼叫 `FetchStreamSink::cancel_stream(stream_id)`；若 `controller_weak` 仍可升級（代表 `Response`／`reader` 仍存活或有 `in_flight` pull），切入 controller 所屬 realm 同步呼叫 `byte_controller_error(scope, controller, reason)`；若有 `in_flight.resolver` 則一併 resolve `undefined`。
  - 當串流正常 `Eof`、`Error`、`cancel()` 時立即移除 abort callback；若在長壽 `AbortController` 下 `Response` 與 `reader` 均被丟棄且閒置，V8 GC 可直接回收 `state_rec` 與 `controller`，經 `prune()` 呼叫 `cancel_stream(stream_id)` 關閉連線（稍後若 `signal` 才觸發 abort，因 `source_id` 已不在表中而為安全 no-op）。
- `Caches::drop` 一併呼叫 `cancel_all` 取消所有殘留的 `fetch_streams` 讀取。

### 4. `dom_api`／`dom_js` `Body` mixin 協作與原生 `READ_REQ_COLLECT_BYTES`

- **`dom_api::BodyArg` 與 `RequestInit.duplex`**：
  - 於 `RequestInit` 依 WebIDL 字母順序加入 `duplex: Option<String>`（於 `dom_js` 字典讀取時保序求值）。若有給定且不等於 `"half"`，丟 `TypeError`。
  - 於 `BodyArg` 加入 `Stream` 變體（由 `dom_js` 辨識 `has_brand(val, Brand::ReadableStream)` 時傳入，並於該次呼叫暫存該 `v8::Local<v8::Object>` 供 `extract_body_stream` 寫入 `body_stream` `JsEdge`）。
  - 在 `crates/dom_api/src/request.rs` 的 `new_request`：
    - 若 `init.body` 為 `Stream`：依 Fetch §5.4 檢查 `GET`/`HEAD`、必須提供 `duplex: "half"`、以及 stream 未 locked 且未 disturbed；通過後標記 `data.body_is_stream = true` 並將原 stream 寫入新 `Request` 的 `body_stream` `JsEdge`（不設隱含 `Content-Type`）。
    - 若未提供 `init.body` 且 `input` 為帶 body（`data.body.is_some() || data.body_is_stream`）的 `Request`（不強制要求 `duplex`）：檢查 `input` 非 locked／disturbed／`body_used`；通過後將 `body`、`body_is_stream` 與 `body_stream` `JsEdge` 移交至新 `Request`，將 `input.body_used = true`、`input.body = None`、`input.body_is_stream = false`，並透過 hook 在 `input` 的 `body_stream` 放入已 disturbed 且 locked 的 dummy `ReadableStream`。
  - 在 `crates/dom_api/src/response.rs` 的 `construct`：
    - 若 `body` 為 `Stream`：檢查 stream 未 locked 且未 disturbed，以及非 null-body status（`101`/`103`/`204`/`205`/`304`）；通過後標記 `data.body_is_stream = true` 並將原 stream 寫入 `Response` 的 `body_stream` `JsEdge`。
  - 在 `crates/dom_api/src/fetch.rs` 的 `start`：
    - 建出 `request` 後，若 `data.body_is_stream` 為真，立即回傳 `Err(ApiError::type_error(...))` 拒絕不支援的跨網路串流上傳。
    - 若 `data.body` 為 `Some(_)` 且 `body_stream` 曾被惰性具現化：若已 locked／disturbed 則回傳 `TypeError`；否則呼叫 `disturb_body_stream` 標記 disturbed／locked 並續走既有 `FetchHostRequest::Start`。
- **`dom_api::OpFront` 窄 body-stream hook（皆提供預設 no-op 實作）**：
  - `body_stream_state(cx, edge) -> BodyStreamState`（`Empty`、`Readable`、`Unusable { locked, disturbed }`）
  - `store_pending_body_stream(cx, edge) -> Result<(), ApiError>`（驗證並存入剛於參數解碼階段辨識到的 `ReadableStream`）
  - `move_body_stream_with_dummy(cx, from_edge, to_edge)`（搬移 `JsEdge` 並於來源放入 dummy disturbed + locked stream）
  - `tee_body_stream(cx, src_edge, dst_edge) -> Result<(), ApiError>`（依 controller brand 呼叫 byte 或 default `tee(stream, false)`，分別回寫 `src_edge` 與 `dst_edge`）
  - `disturb_and_lock_body_stream(cx, edge)`（供靜態 body 進 `fetch()` 或已具現化靜態 body 消費時同步鎖定與標記 disturbed）
  - `read_body_stream(cx, context, edge, kind) -> Result<u64, ApiError>`（啟動原生 `READ_REQ_COLLECT_BYTES` 並回傳 promise 編號）
- **`.body` getter、`bodyUsed`、`clone()` 與 6 個消費方法（`crates/dom_js/src/streams/` 新增 `fetch_body` 子模組）**：
  - 於 `crates/dom_js/src/templates.rs` 建立 `Request` 與 `Response` prototype template 時各掛上 JS-only 的唯讀 getter `body`（`enumerable: true`、`configurable: true`、附 receiver signature、`name = "get body"`）。
  - 讀取 `body` 時：
    1. 若 `body_stream` `JsEdge` 非空，直接回傳該 `ReadableStream`（保證 `[SameObject]` 與原物件身分）。
    2. 若 `data.body` 為 `None` 且 `!data.body_is_stream`，回傳 `null`。
    3. 若 `data.body` 為 `Some(body_data)`：
       - 若 `data.body_used` 為 `true`，建立一個已標記 `disturbed = true` 的 closed byte `ReadableStream` 寫入 `body_stream` 並回傳。
       - 否則將 `body_data`（`Bytes` 走 `HostByteSource::Memory`、`Parts` 經 `to_blob_data` 走 `HostByteSource::RemoteBlob`、`Broken` 走 `HostByteSource::Broken`）包裝為 `type: "bytes"` `ReadableStream`（若 `Response` 的 `signal` 已 aborted 則直接以 `abort_reason` error），寫入 `body_stream` 並回傳。
  - `bodyUsed`：若 `body_stream` 非空回傳 `disturbed`；否則回傳 `data.body_used`。
  - `clone()`：若 body 不可用（locked、disturbed 或 `body_used`）丟 `TypeError`；若 `body_stream` 非空呼叫 `tee_body_stream`；否則維持既有 `BodyData::clone()`。
  - **原生 `READ_REQ_COLLECT_BYTES`（擴充 `crates/dom_js/src/streams/readable.rs`）**：
    - 呼叫內部 `acquire_default_reader(scope, stream)`（不碰 JS `getReader`）；若失敗（已 locked）以 `TypeError` reject。
    - 連續發起帶 `READ_REQ_COLLECT_BYTES` tag 的 `default_reader_read`（狀態物件含 `reader`、`promise_id`、`kind`、`content_type` 與存於 Rust 收集表的 `Vec<u8>`，隨完成／錯誤／cancel 移除，零 `Promise.prototype.then` 查找）。
    - 每筆 chunk 嚴格以 `value.is_uint8_array()`（注意排除 `Uint8ClampedArray`、其他 `TypedArray`、`DataView`、`ArrayBuffer` 與 primitive）與 `!bindings::classify_view(scope, &view).detached` 檢查；不符時立即呼叫內部 `reader_generic_cancel` 並以 realm `TypeError` reject。
    - 附加 bytes 前先呼叫 `Vec::try_reserve(chunk.len())` 防止配置溢位。
    - 收到 close 時依 `kind` 複用既有 `dom_api` helper（UTF-8 decode、JSON parse、`ArrayBuffer`、`Uint8Array`、`BlobData::new` 含正規化 `Content-Type`、或 `parse_body_form_data`）完成 promise；收到 error 時直接以串流儲存的原始 `reason`（含自訂 abort reason 或使用者錯誤物件）reject promise。
    - 當 `body_stream` 尚未具現化且 `!data.body_is_stream` 時，6 個消費方法直接維持 `crates/dom_api/src/body.rs` 既有快路徑。

### 測試

- **第 1 階段（`renderer` 單元測試與 mutation test）**：
  - `FetchStreamManager`：無 `pending_max` 時 `drain()` 不消費 pipe（容量打滿回 `TryWriteError::Full` 驗證背壓）、同步緩衝取回後遇 `Read::Empty` 轉 `Pending` 並由 `watch` 喚醒、`Read::Done` 先於 `ResourceComplete(Ok)` 等齊才吐 `Eof`、`ResourceComplete(Ok)` 先於 `Read::Done` 讀完剩餘緩衝才吐 `Eof`、`ResourceComplete(Err)` 立即丟棄 `body_pipe` 並在 pending 或下次 pull 回 `Error`、`max_bytes == 0` 與重複／未知 `stream_id` 防禦、`cancel_stream` 觸發取消回呼並 drop `Consumer`、DevTools bytes 記錄與結算僅執行一次。
- **第 2 階段（`dom_js` 整合測試與 mutation test）**：
  - `Request.prototype.body`／`Response.prototype.body` WebIDL 描述子與 receiver brand check、`[SameObject]` 與原物件身分保留、`null` body 案例（`new Response()`、204、`Response.error()`、`GET`）。
  - `new Response(stream)`、`new Request(url, { body: stream, duplex: "half" })`、`RequestInit.duplex` 缺失／非法值／與 `GET`/`HEAD` 及 locked／disturbed 的錯誤驗證、`new Request(url, existingRequest)` 轉移 body 且原物件變為 disturbed + locked dummy stream。
  - `clone()` 在 default stream、byte stream（含 `tee` 兩支各自消費）與未具現化靜態 body 的行為；已 locked／disturbed 時拋 `TypeError`。
  - 6 個消費方法（`text`、`json`、`arrayBuffer`、`bytes`、`blob`、`formData`）消費 default 與 byte `ReadableStream`；非 `Uint8Array` chunk（字串、數字、`Int8Array`、`Uint8ClampedArray`、`DataView`、`ArrayBuffer`）觸發 reader cancel 並 reject `TypeError`；竄改 `ReadableStream.prototype.getReader` 與 `Promise.prototype.then` 仍正常運作；錯誤串流原樣傳遞 rejection reason。
  - 靜態 body 惰性具現化、先消費後讀 `.body` 取得 disturbed stream、先讀 `.body` 但未 lock／disturb 的靜態 `Request` 仍可送進 `fetch()` 並轉為 disturbed；`fetch()` 遇 JS stream `Request` 以 `TypeError` reject。
  - Closure 反向捕獲 `Response` wrapper 時觸發 full GC 不洩漏；cross-realm `Response`／`Request` 與 `TypeError` realm 驗證。
- **第 3 階段（`dom_js` mock sink、`shell` multi-process E2E、WPT、mutation test 與 GC 壓力檢查）**：
  - `dom_js` 使用 mock `FetchStreamSink` 驗證 `HostByteSource::FetchResponse` 同步／非同步混讀、BYOB 讀取、網路錯誤轉 `TypeError`、已 aborted `signal` 立即取消並回 errored stream、途中 `controller.abort(reason)` 同步 error controller（含閒置與 pending 兩種狀態）、長壽 `AbortController` 下棄置閒置串流經 GC + `prune()` 取消，以及 engine `Drop` 取消殘留讀取。
  - `crates/shell/tests/it/` 新增真實 multi-process 端對端測試（使用本機 TCP chunked server 與 barrier）：伺服器尚未送完 EOF 時 `fetch()` 即 resolve 並讀到首塊、BYOB reader、中途 `reader.cancel()` 與 `controller.abort(reason)` 關閉伺服器連線、伺服器中途斷線截斷 chunked body 使 reader reject `TypeError`、dedicated worker 串流 `fetch()`，以及 DevTools `Network.requestWillBeSent` 維持區分 `"Fetch"` 與 `"XHR"`。
  - 執行 `python scripts/test.py wpt --processes 8 fetch/ streams/` 並收斂 `tests/wpt/metadata/fetch/` 中轉綠的預期檔。
  - 三個階段皆撰寫暫存 mutation spec 並執行 `scripts/test.py mutate`，結果集中記於實作時建立的 `progress.md`，完成時刪除暫存 spec。
  - 因新增 `dom::Request::body_stream` 與 `dom::Response::body_stream` 兩條 `elise::JsEdge`，merge 回 `main` 後於 GitHub Actions 手動觸發一次 `gc.yml`。
- **只能靠審查或 CI 補齊的部分**：`v8::Weak::with_finalizer` 與跨 heap 壓力標記排程（本機以顯式 full GC 測試覆蓋回收行為，壓力 marking／fuzz 交由 merge 後的 `gc.yml`）。

### 分階段

1. **第 1 階段：`dom_api::FetchStreamSink` 與 `renderer` `FetchStreamManager` pull-driven 層**
   - 新增 `StreamPullResult`／`StreamReadEvent`、`FetchStreamSink`、`FetchedResponseBody` 與 `ScriptEngine`／`WorkerEngine` 對應介面（`dom_wasm` 同步空 stub）。
   - 於 `crates/renderer/src/` 新增 `Window` 與 worker 共用的 `FetchStreamManager`。此階段暫維持 `resource.stream_response = request.is_xhr`，確保零行為回歸。
   - 補齊單元測試與第 1 階段 mutation test，並完成階段檢查。
2. **第 2 階段：`dom` `body_stream: JsEdge` 與 `Response`／`Request` 本地 `Body` mixin**
   - 於 `crates/dom/src/fetch.rs` 加入 `body_stream: JsEdge`、`body_is_stream: bool` 與 accessor。
   - 擴充 `dom_api` 的 `RequestInit.duplex`、`BodyArg::Stream`、`OpFront` 窄 body-stream hook，更新 `request.rs`、`response.rs`、`body.rs` 與 `fetch.rs`。
   - 於 `crates/dom_js/src/streams/` 實作 `fetch_body`、原生 `READ_REQ_COLLECT_BYTES` 與 `templates.rs` 的 JS-only `.body` getter。
   - 補齊 `dom_js` 整合測試與第 2 階段 mutation test，並完成階段檢查。
3. **第 3 階段：開啟 `fetch()` 串流回應、跨行程 E2E、WPT 與收尾**
   - 於 `crates/dom_js/src/streams/source.rs` 加入 `HostByteSource::FetchResponse`、`controller_weak` 與 `dom::AbortAlgorithm` 弱參考中止回呼。
   - 將 `crates/renderer/src/loader.rs` 改為非同步 `fetch()` 啟用 `stream_response = true` 並修正 `network_agent.rs` 改傳 `is_xhr`；接通 `render_thread/documents.rs`、`worker_thread.rs`、`V8Engine`、`V8WorkerEngine` 與 `Caches::drop`。
   - 補齊 `dom_js` mock sink 測試與 `shell` multi-process 端對端測試（含 DevTools `"Fetch"` 回歸）。
   - 跑 `python scripts/test.py wpt --processes 8 fetch/ streams/` 並收斂 `tests/wpt/metadata/fetch/`，跑第 3 階段 mutation test、刪除暫存 spec、更新文件並完成最終 workspace 檢查。

## 缺點

- **新增 2 條 `elise::JsEdge`（`0-2B`）**：`dom::Request` 與 `dom::Response` 各增加一個槽位與 major GC 跨 heap trace 檢查（空槽位僅判空），merge 後須手動執行 `gc.yml`。
- **尚不支援跨網路 `ReadableStream` 上傳（`0-1A`）**：`fetch()` 傳入 JS stream `Request` 會暫時以 `TypeError` reject，`request-upload*.any.js` 仍維持失敗直到後續上傳 RFC。
- **DevTools 開啟時暫存回應 bytes**：當 DevTools Network session 啟用時，`FetchStreamManager` 會收集已讀出的 chunk 供 `Network.getResponseBody` 查詢；若 `ResourceComplete` 抵達時腳本尚未拉取回應 body（例如單純 `fetch('/ping')`），則僅在 `record_for_devtools == true` 時將已結束的 pipe 排空至 `buffered: VecDeque<Bytes>` 並單次送出 `on_finish`，避免卡住 `Network.loadingFinished`，同時保留 ref-counted `Bytes` 供後續 `pull_stream` 切片讀取（未開 DevTools 與 worker 路徑不收集亦不提前排空，完整保留端對端背壓）。
- **棄置串流的回收時機**：未呼叫 `cancel()` 即丟棄的閒置網路串流需待下一次 V8 GC 執行 finalizer 並經 `prune()` 才會送出 `CancelResource`（呼叫 `cancel()`、`AbortController.abort()` 或 engine teardown 時仍立即取消）。

## 理由和其他做法

- **範圍邊界（`0-1A`）**：
  - 不選只做 `Response`（`0-1B`）：`Request` 與 `Response` 本就共用 `Body` mixin，拆開省不了多少程式碼卻讓 API 半對稱，也無法順手修好 `new Request(url, request)` 轉移與 `request-*stream*.any.js`。
  - 不選合併實作跨網路 `ReadableStream` 上傳（`0-1C`）：該項需新增反向 `protocol::network` upload `ipc::data_pipe`、IO thread 安全配額、`net` HTTP/2+／`421` 與不可重播 redirect 處理，宜另案 RFC 處理。
- **`body_stream` 擁有權（`0-2B`）**：
  - 不選僅存於 V8 wrapper 的 `v8::Private`（`0-2A`）：雖可暫時免動 `JsEdge`，但未來實作 `ServiceWorker` `FetchEvent` 與 `Cache API` 時若需於 `dom` 側持有 `Gc<Request>`／`Gc<Response>` 仍須返工搬回 `JsEdge`，且未來 `dom_wasm` 也無法共用 `v8::Private`（而 `elise::JsEdge` 可透過 `embedder_word` 承載 wasm 端 handle，亦與 [RFC 0190](../0190-web-streams/README.md) 既有約定一致）。
  - 不選 `dom_js` 強持有 `FxHashMap<u64, v8::Global>`（`0-2C`）：與 [RFC 0190](../0190-web-streams/README.md) 否決的 `0-4B` 相同，一旦 stream closure 反向捕獲 `Request`／`Response` wrapper 就會造成不可回收的記憶體洩漏循環。
- **跨層 pull 介面（`0-3A`）**：
  - 不選沿用 `xhr_streams` 的 push 迴圈（`0-3B`）：下游停止 `read()` 時會把網路資料無上限堆進 V8 heap queue，徹底失去 `ipc::data_pipe` 背壓。
  - 不選硬塞進 `BlobReaderManager`／`BlobReadSink`（`0-3C`）：`Blob` 依賴 `RemoteBlob` grant 與固定 `expected_len: u64`，而 `fetch()` 依賴 `ResourceComplete { status }` 會合、`CancelResource` 與 DevTools 結算，拆分 manager 並共用 `StreamPullResult` 與 `HostByteSources` 更清晰。
- **`Body` mixin 接線與消費（`0-4A`）**：
  - 不選在 `dom_js` 用 custom V8 callback 整支外包 `Request`／`Response`／`fetch`（`0-4B`）：容易割裂 WebIDL 字典求值與錯誤順序。
  - 不選呼叫 JS `reader.read().then(...)` 收集 bytes（`0-4C`）：會被竄改的 `getReader()`／`Promise.prototype.then` 攔截，違反規範與 `stream-safe-creation.any.js`／`response-stream-with-broken-then.any.js`。
- **分階段（`0-5A`）**：
  - 不選 2 階段（`0-5B`）以免第 2 段同時混雜 `renderer` pipe 會合、`AbortSignal` 弱參考中止、DevTools 與全套 `fetch/` WPT；也不選 4 階段（`0-5C`）以免過度拆開共源的 `Request` 與 `Response` `Body` mixin。

## 先例

- **Chromium（Blink）**：
  - `Request` 與 `Response` 在 Oilpan 上直接持有 `Member<BodyStreamBuffer>`（對應 `0-2B` 的 `body_stream: elise::JsEdge`），共用同一套 `Body` 規範流程並呼叫 `core/streams/` 原生 `ReadableStreamDefaultReader::Read` 收集 `Uint8Array`（對應 `0-4A`）。
  - `FetchManager::Loader` 於 `URLLoaderClient::OnReceiveResponse` 拿到 Mojo `DataPipeConsumerHandle` 即 resolve `Response`，並獨立於 `BlobBytesConsumer` 與 `URLLoaderClient::OnComplete` 會合；取消時關閉 `URLLoader` 與 pipe，透過 `AbortSignal::AlgorithmHandle` 同步中止（對應 `0-3A`）。
  - Chromium 亦將 `Response.body` 與跨網路 streaming request upload（`duplex: "half"` + `ChunkedDataPipeGetter` over HTTP/2／H3）拆為獨立里程碑落地（對應 `0-1A`）。

## 已決定的事項

- **2026-12-11（`0-1A`）**：納入 `fetch()` 串流回應（複用既有 `ResourceRequest::stream_response`）與 `Request`／`Response` 共用本地 `Body` mixin 串流語意（含 `RequestInit.duplex` 與 `new Request(url, request)` 轉移）；跨網路 `ReadableStream` 上傳另案處理，`fetch()` 遇 JS stream `Request` 明確以 `TypeError` reject。不選只做 `Response`（`0-1B`）或合併實作跨網路上傳（`0-1C`）。
- **2026-12-11（`0-2B`）**：於既有 `dom::Request` 與 `dom::Response` 各新增引擎無關的 `body_stream: elise::JsEdge`（搭配 `body_is_stream: bool`），靜態 `BodyData` 首次讀取 `.body` 惰性具現化，兼顧未來 `FetchEvent`／`Cache API` 與 `dom_wasm`（`JsEdge::embedder_word`）；merge 後手動觸發 `gc.yml`。不選僅放 V8 wrapper `v8::Private`（`0-2A`）或易造成循環洩漏的 `FxHashMap<u64, v8::Global>`（`0-2C`）。
- **2026-12-11（`0-3A`）**：複用 `BlobPullResult`（別名 `StreamPullResult`）並新增獨立窄介面 `FetchStreamSink` 與 `Window`／worker 共用的 pull-driven `FetchStreamManager`；嚴格會合 `Read::Done` 與 `ResourceComplete { status }`（錯誤時立即丟棄 `body_pipe`）；`HostByteSources` 新增 `FetchResponse { stream_id }`，以 `controller_weak` 搭 `dom::AbortAlgorithm` `JsEdge` 同步中止且不釘死棄置串流；DevTools `NetworkAgent` 改傳明確 `is_xhr: bool`。不選沿用 `xhr_streams` push 迴圈（`0-3B`）或併入 `BlobReaderManager`（`0-3C`）。
- **2026-12-11（`0-4A`）**：於 `dom_api::OpFront` 補預設 no-op 窄 body-stream hook 維持 `dom_api` 單一 Fetch 主流程，於 `dom_js/src/streams/` 安裝 JS-only `.body` getter 並實作原生 `READ_REQ_COLLECT_BYTES`（嚴格要求 `Uint8Array` chunk、`try_reserve` 防禦、對 prototype 竄改免疫）。不選 `dom_js` 全包覆攔截（`0-4B`）或呼叫 JS `reader.read().then(...)`（`0-4C`）。
- **2026-12-11（`0-5A`）**：拆為 3 個階段實作（1. `dom_api::FetchStreamSink` 與 `renderer::FetchStreamManager`［暫不切 `stream_response` 開關］；2. `dom` `body_stream: JsEdge` 與 `Request`／`Response` 本地 `Body` mixin；3. 開啟 `fetch()` 串流回應、`HostByteSource::FetchResponse`、`AbortSignal` 弱參考中止、跨行程 E2E、WPT 與收尾）。不選 2 階段（`0-5B`）或 4 階段（`0-5C`）。

## 待決定

無。

## 之後的可能

- 跨網路 `ReadableStream` 串流上傳（`fetch(url, { body: readableStream, duplex: "half" })` 反向 `ipc::data_pipe`、HTTP/2+ 限制與 `421`／不可重播 redirect）。
- Encoding API 串流轉換器（`TextDecoderStream`、`TextEncoderStream`）與 Compression Streams（`CompressionStream`、`DecompressionStream`）。
- Transferable Streams、`ServiceWorker` `FetchEvent` 與 `Cache API`（直接沿用本次 `dom::Request`／`dom::Response` 的 `body_stream: JsEdge`）。
- 未來 `dom_wasm` 支援串流 `fetch()` 時，直接透過 `JsEdge::embedder_word` 搭配 `FetchStreamSink` 暴露 WASI 0.3 `stream<u8>`。

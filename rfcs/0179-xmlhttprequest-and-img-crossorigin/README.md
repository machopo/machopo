# RFC 0179：`XMLHttpRequest` 與 `<img crossorigin>`

- 開始日期：2026-12-09
- 狀態：✅ 已完成：2026-12-09
- 細節：無
- 進度：`progress.md`

## 摘要

補齊 `<img crossorigin>` 的 CORS 圖片載入與 `ImageCache` 隔離，以及 WHATWG XMLHttpRequest 規範的 `XMLHttpRequest`（`XMLHttpRequestEventTarget`、`XMLHttpRequestUpload`、`XMLHttpRequest`，涵蓋非同步與同步請求、`Window`／`DedicatedWorker`／`SharedWorker`）。設計上直接重用 [crates/net/src/url_loader.rs](../../crates/net/src/url_loader.rs)、[crates/net/src/cors.rs](../../crates/net/src/cors.rs)、[crates/protocol/src/header_list.rs](../../crates/protocol/src/header_list.rs)、[RFC 0172](../0172-referrer-policy/README.md) 的 `site::ReferrerPolicy`、[RFC 0174](../0174-dom-small-costs/README.md) 的 `dom::SecurityOrigin`、[RFC 0176](../0176-formdata-and-form-submission/README.md) 的 `FormData` 與序列化器，以及既有的 `ProgressEvent`、`dom::ScriptCors`、`html::parser` 與 `base64`；僅對 JS 暴露（不擴充 `dom_wasm` WIT）、全程純 safe Rust（零新增 `unsafe`）、不修改 `Cargo.lock`，亦不修改 `crates/dom_api/src/canvas.rs`、`crates/dom/src/canvas.rs`、`crates/canvas` 與 `crates/raster`（與 [RFC 0178](../0178-dedicated-worker-begin-frame-raf/README.md) 維持明確檔案邊界）。全案依決定 `S-A` 分三階段獨立落地。

## 動機

machopo 已具備 `fetch()`（[RFC 0027](../0027-fetch/README.md)）、`Blob`／`File`／`ProgressEvent`、`Referrer-Policy`（[RFC 0172](../0172-referrer-policy/README.md)）、`OffscreenCanvas`／`ImageBitmap`（[RFC 0175](../0175-offscreen-canvas/README.md)）與 `FormData`（[RFC 0176](../0176-formdata-and-form-submission/README.md)），但 `<img crossorigin>` 與 `XMLHttpRequest` 仍缺席：

1. **真實網頁與 `<canvas>` 圖片安全模型**：
   - `HTMLImageElement.crossOrigin` 的 IDL reflection 已存在，但圖片載入仍一律走 `no-cors`，導致跨源圖片即使伺服器回傳 `Access-Control-Allow-Origin` 仍會污染 `<canvas>`（`drawImage`/`createPattern`）與 `createImageBitmap()`，且 `ImageCache` 僅以 `url` 為 key，無法隔離 `no-cors` 與 CORS 請求或同行程內跨源文件的快取。
   - 大量既有網站、程式庫與測試 harness 仍透過 `XMLHttpRequest`（含 worker 內同步請求）收發資料。
2. **大量 WPT 直接解鎖**：
   - `xhr/` 根目錄（不含已納管的 `xhr/formdata/`）涵蓋非同步／同步請求、CORS preflight、upload／progress 事件、header／status、`abort`、`timeout`、`overrideMimeType`、Basic Auth 與 `responseXML`。
   - `referrer-policy/` 的 `4K`／`4K-1`／`4K+1` 剩餘失敗全數卡在 `XMLHttpRequest` 與 `<img crossorigin>` canvas taint；`css-integration/` 全數依賴 `requestViaXhr`；`referrer-policy/gen/`、`mixed-content/` 與 `content-security-policy/gen/` 的 harness 亦高度依賴 XHR 與 `img-tag`。
   - 既有已納管 `tests/wpt/metadata/` 中，包含 `the-img-element/relevant-mutations.html.ini`（僅剩 3 項 `crossorigin`）、`image-loading-lazy-{crossorigin-change.sub,different-crossorigin}.html.ini`、`fetch/metadata/generated/element-{img,picture}.https.sub.html.ini`，以及多份提及 `XMLHttpRequest`／`xhr` 的 `.ini`（含 `FileAPI/url/`、`workers/semantics/xhr/`、`workers/nested_worker_sync_xhr.worker.js`、`requestidlecallback/callback-xhr-sync.html`、`encoding/single-byte-decoder.any.js`、`navigator.any.js` 等）。
3. **與並行工作隔離**：
   - [crates/dom_api/src/canvas.rs](../../crates/dom_api/src/canvas.rs) 的 `createImageBitmap` 與 `drawImage`/`createPattern` 皆只呼叫 `Cx::image_for_canvas` 讀取 `origin_clean`，因此 `<img crossorigin>` 完全不需碰觸 `canvas.rs`、`crates/canvas` 或 `crates/raster`。
   - 先做第 1 段 `<img crossorigin>` 可與軌道 B 的 [RFC 0178](../0178-dedicated-worker-begin-frame-raf/README.md) 保持幾乎零檔案重疊。

**目標**：

- 完成 `<img crossorigin>` 端對端 CORS 圖片載入、`(url, cors, origin)` `ImageCache` 隔離、per-request `origin_clean` 追蹤與 `crossorigin` `relevant-mutations` canonical state 去重。
- 在 `Window`、`DedicatedWorker` 與 `SharedWorker`（僅 JS）提供符合規範的非同步與同步 `XMLHttpRequest`（含 `XMLHttpRequestEventTarget`、`XMLHttpRequestUpload`、重用與修補 `ProgressEvent` finite `double` 檢查、upload listener 強制 CORS preflight、`overrideMimeType`、`timeout`、`abort`、`responseType`/`response` 同物件快取、HTML `responseXML`、`send(htmlDoc)` 與 `open(user, pass)` Basic Auth）。
- 維持零新增 `unsafe`、不修改 `Cargo.lock`、不修改 `crates/dom_api/src/{canvas,history,location}.rs` 與 `crates/dom/src/canvas.rs`。

**不在範圍內**（決定 `SCOPE-A`）：

- **`dom_wasm` 的 WIT 擴充**：僅對 JS 暴露。
- **放寬第三方 cookie 封鎖**：維持 `docs/limitations.md` 既定全面阻擋跨站非 `Partitioned` cookie 政策。
- **CORS preflight cache**：維持既有逐請求 `OPTIONS` preflight 行為（屬獨立網路最佳化）。
- **全站 strict XML parser（`DOMParser`／navigation）與完整 `XMLSerializer`**：另有獨立範圍；XHR 的 XML `responseXML` 務實策略於第 2 段開工前拍板。
- **Worker DevTools `NetworkAgent` target**：worker 目前尚未接 DevTools target。
- **SVG `<img>` 繪製進 `<canvas>`**：`Cx::image_for_canvas` 維持僅接受 `Image::Raster`。
- **`document.domain` 跨文件借用 `no-cors` `<img>` 繪製至另一 origin `<canvas>` 的 taint 比對**：因不修改 `crates/dom_api/src/canvas.rs`，`ImageForCanvas::Image { origin_clean }` 維持記錄相對於載入該 `<img>` 之 document 的 `origin_clean` 狀態，並於 `docs/limitations.md` 記明此邊角。

**要解決的 `docs/limitations.md` 限制**：

- 第 1 段：移除 `<img>` 一律以 `no-cors` 載入、`crossorigin` 不影響 canvas taint 的限制（補記 `document.domain` 跨文件 `drawImage` 邊角）。
- 第 2／3 段：移除「沒有 `XMLHttpRequest`」與 `navigator.any.js` 因缺 XHR 失敗等敘述，並如實記載 XHR 剩餘限制（如串流／XML／`statusText` 依第 2／3 段定案）。

## 設計概要

- **`<img crossorigin>`**：
  - 依 `crossorigin` 屬性切換 `no-cors`／`anonymous`（`Cors` + `SameOrigin`）／`use-credentials`（`Cors` + `Include`），自動送出正確的 `Origin`、`Sec-Fetch-Mode: cors`、credentials 與 `Referer`。
  - 記憶體快取（list of available images）依 `(url, cors, origin)` 分開，每筆 `CacheEntry::Loaded` 與 `ImageRequest` 直接記錄 `origin_clean`，讓 `drawImage`/`createPattern`/`createImageBitmap` 在 CORS 允許時維持 origin-clean，且同行程跨源 iframe 與併發 `no-cors`/`cors` 請求互不干擾。
- **`XMLHttpRequest`**（第 2、3 段）：
  - 在 `Window`、`DedicatedWorker` 與 `SharedWorker` 暴露 `XMLHttpRequestEventTarget`、`XMLHttpRequestUpload`、`XMLHttpRequest`，沿用既有的 `ProgressEvent`、`FormData`、`Blob`、`URLSearchParams`、`header_list` 與 `net::url_loader`／`net::cors`。

## 詳細設計

### 1. 第 1 段：`<img crossorigin>`（已定案：`1A` + `2A` + `3A`）

#### 1.1 `ImageCacheKey` 與 per-request `origin_clean`（決定 `1A`）
- 在 [crates/dom/src/image.rs](../../crates/dom/src/image.rs) 新增：
  - `pub enum ImageOriginKey { Tuple(url::Origin), Document(NodeId) }`：tuple origin 直接重用 [RFC 0174](../0174-dom-small-costs/README.md) 掛於 `Document` 的 `SecurityOrigin.origin`；因 `Cx::document_origin` 對 opaque origin 每次回傳全新的 `url::Origin::new_opaque()`，opaque 與無 URL 文件統一改以 `ImageOriginKey::Document(node_id(origin_document(document)))`（不同 `sandbox`／`data:` iframe 互不相等，繼承父／建立者 `SecurityOrigin` 的 `about:blank`／`about:srcdoc` 則共用同一 canonical `origin_document`）。
  - `pub struct ImageCacheKey { pub url: String, pub cors: Option<ScriptCors>, pub origin: ImageOriginKey }`：所有 CORS 模式（包含 `cors: None` 的 `no-cors` 與 CSS 背景圖）皆帶 `origin`，因為 machopo 的 `ImageCache` 由同一 `Dom` 內所有 document 共用；若 `no-cors` 不帶 `origin`，同站跨源 iframe（例如 `a.example` 與 `b.example`）載入 `https://a.example/pic.png` 時會誤命中同源快取而繞過 canvas taint 檢查。同源 document（例如父頁與同源 iframe）仍可共享已解碼的 `Image`（底層 `Arc`）。
- `ImageCache` 的 `entries`、`users`、`backgrounds` 全面改以 `ImageCacheKey` 為鍵值，並**移除 `opaque: HashSet<String>`**。
- `CacheEntry::Loaded(Image, bool)` 與 `ImageRequest`（新增 `cors: Option<ScriptCors>` 與 `origin_clean: bool`）直接保存 `origin_clean`：
  - `release_document_images` 移除不再被 document 使用的快取後，已載入元素的 `ImageRequest.origin_clean` 仍正確保留。
  - `Cx::image_for_canvas` 直接回傳 `current.origin_clean`，不再借用 `changes.images`，且 [crates/dom_api/src/canvas.rs](../../crates/dom_api/src/canvas.rs) 完全不需修改。
- 併發回報與請求比對：
  - `ImageFetch` 與 `SentImage`（[crates/dom/src/fetch.rs](../../crates/dom/src/fetch.rs)）攜帶 `key: ImageCacheKey`（`url` 可由 `key.url` 讀取或維持同步），並新增 `Cx::image_fetched_for(&self, key: &ImageCacheKey, image: Option<Image>, origin_clean: bool)` 精準結算對應 `Loading` entry（避免同 URL 同時進行 `no-cors` 與 `anonymous` 抓取時互相配錯）。
  - `image.rs` 內全部請求比對位置（`update_image_data`、`run_image_update`、`image_request_done`）一併比對 `request.cors == cors`，使 `loading="lazy"` 圖片在 `crossorigin` 不同時不誤用 list of available images，且 deferred 期間修改 `crossorigin` 時能替換請求並於進入視口後以新 CORS 模式抓取。
- CSS 背景圖固定 `cors: None`；`Cx::cached_image` 改為 `Cx::cached_image_for(document, url, cors)`，於 [crates/dom_api/src/image.rs](../../crates/dom_api/src/image.rs)（`select_among` 帶入 `cx.image_cors(element)`）與 [crates/renderer/src/frame_view.rs](../../crates/renderer/src/frame_view.rs)（背景圖帶 `None`）呼叫（`crates/paint` 無呼叫）。

#### 1.2 `ImageFetch` 與 `LoadSink::start_image_fetch` 的 CORS 傳遞（決定 `2A`）
- [crates/dom/src/script.rs](../../crates/dom/src/script.rs) 的 `ScriptCors` 補上 `#[derive(Hash)]` 並直接重用 `Option<dom::ScriptCors>`（不另建 `ImageCors`，亦不塞入 `FetchOrigin`）。
- [crates/dom_api/src/engine.rs](../../crates/dom_api/src/engine.rs) 的 `LoadSink::start_image_fetch` 補上 `cors: Option<dom::ScriptCors>` 參數，簽名與既有 `LoadSink::start_sheet_fetch` 完全對齊。
- [crates/dom_api/src/image.rs](../../crates/dom_api/src/image.rs) 的 `send_image_fetches_for` 傳遞 `fetch.key.cors`（`None` 時以 `cx.image_fetched_for(&fetch.key, None, true)` 失敗結算）。
- [crates/renderer/src/render_thread/documents.rs](../../crates/renderer/src/render_thread/documents.rs) 的 `RendererLoadSink::start_image_fetch` 比照 `start_sheet_fetch`，於 `Some(cors)` 時設定 `request.mode = RequestMode::Cors` 與 `request.credentials = crate::loader::script_credentials(cors)`（`Anonymous` → `SameOrigin`、`UseCredentials` → `Include`）；`image_loaded` 改呼 `cx.image_fetched_for(&sent.key, image, origin_clean)`（沿用既有的 `tainting != ResponseTainting::Opaque`）。
- **HTTP cache 互動說明**：`net::http_cache` 已依 `credentials`（`0/` vs `1/`）切 key，因此 `no-cors`（`1/`）與跨源 `anonymous`（`0/`，含同源→跨源 redirect 第 2 跳）天然隔離；`no-cors`（`1/`）與跨源 `use-credentials`（`1/`）共用 cache key，仰賴伺服器 `Vary: Origin`（缺 `Vary: Origin` 時命中無 ACAO 的快取並判 CORS 失敗），與 Chromium 一致。

#### 1.3 `crossorigin` 屬性解析與 `relevant-mutations` 去重（決定 `3A`）
- 在 `dom::ScriptCors` 新增 `pub fn from_attribute(value: &str) -> Self`（嚴格依 HTML §2.6.6：不 trim 空白，僅 `value.eq_ignore_ascii_case("use-credentials")` 為 `UseCredentials`，其餘含 `""` 與無效值皆為 `Anonymous`）；`dom_api/src/{image,script,link_style}.rs` 共用同一 helper 消除重複邏輯。
- 在 [crates/dom/src/image.rs](../../crates/dom/src/image.rs) 的 `image_attribute_changed` 比照 `REFERRERPOLICY` 既有機制，對 `names::local::CROSSORIGIN` 比對 `old.map(ScriptCors::from_attribute) == new.map(ScriptCors::from_attribute)`，狀態未變時提早返回不觸發 `update_image_data`（例如 `""` ↔ `"anonymous"` ↔ `"foobar"` 與 `"use-credentials"` ↔ `"USE-CREDENTIALS"` 皆不重抓；缺席 ↔ `""` 則重抓）。
- `run_image_update` 於 microtask 階段（「await a stable state」）讀取 `<img>` 當下的 `crossorigin` 狀態（`<picture><source>` 不具 `crossorigin`）。

### 2. 第 2 段：非同步 `XMLHttpRequest`（已定案：`2-1A` + `2-2A` + `2-3A` + `2-4A`）

- **回應真串流（決定 `2-1A`）**：`ResourceRequest` 新增 `stream_response: bool`（僅 XHR 設 `true`），Browser 改呼既有 `net::NetworkContext::load(request, AtRedirects::Wait, client)`，收到 header 時送 `RendererMsg::ResourceResponseHead { request_id, worker, head, body_pipe }`（沿用 `ipc::data_pipe::Consumer`，512 KiB `BODY_PIPE_CAPACITY`），結束時送 `RendererMsg::ResourceComplete { request_id, worker, status }`；`render_thread` 與 `worker_thread` 邊讀 pipe 邊推進 `HEADERS_RECEIVED` → `LOADING` → `progress`（50 ms 節流）→ `DONE`，並做增量文字解碼；`abort()` 或 `timeout` 直接 drop `Consumer` 即刻中斷下載。
- **XML `responseXML` 與 `send(xmlDoc)`（決定 `2-2A`）**：HTML `responseXML` 用 `html::parser::parse_document_safe_in`、`send(htmlDoc)` 用 `serialize_children`；XML `responseXML` 新增 `html::parser::parse_xml_document_checked_in`（複用 `xml5ever` 與 `xml::prepare`，要求 `Sink::errors == 0` 且恰有一個 root element，否則依 XHR 規範回 `null`，支援 BOM 與 `<?xml encoding="..."?>`，不影響 SVG 寬容路徑）；`send(xmlDoc)` 新增精簡 `html::serialize::serialize_xml_document`（`application/xml;charset=UTF-8`，不暴露 `XMLSerializer`）。`xml5ever` 的 XML5 邊角差異與精簡序列化不含完整 namespace prefix fixup 記於 `docs/limitations.md`。
- **HTTP/1.1 自訂 `statusText`（決定 `2-3A`）**：[crates/net/src/http.rs](../../crates/net/src/http.rs) 對 HTTP/1.x 先讀取 `response.extensions().get::<hyper::ext::ReasonPhrase>()` 做 isomorphic decode，無值時回退 `canonical_reason()`（HTTP/2+ 維持 `""`），零改 `Cargo.lock`；開工先以 `TestServer` 測試驗證 `reqwest 0.13` 保留行為（若遭剝除則退回 `2-3B`）。
- **`xhr.upload` 進度事件（決定 `2-4A`）**：`send()` 當下若 `xhr.upload` 有 listener 則設 `upload_listener = true` 並強制 `use_cors_preflight = true`；收到 `ResourceResponseHead` 時於 `readyState === 1`（`HEADERS_RECEIVED` 之前）合成單次 `upload.progress(total, total, true)` → `upload.load` → `upload.loadend`；於此之前發生 `error`/`abort`/`timeout` 則依規範先對 `xhr.upload` 派發再對 `xhr` 派發，避免早於延遲測試 timeout 的競態且不動 `Cargo.lock`。
- **DOM / WebIDL 與基礎規範**：
  - `dom::Xhr` / `dom::XhrUpload`（獨立於 `crates/dom/src/xhr.rs`，透過 `EventTargetImpl` 支援 `XMLHttpRequestEventTarget : EventTarget`、`XMLHttpRequestUpload : XMLHttpRequestEventTarget`、`XMLHttpRequest : XMLHttpRequestEventTarget`，更新 `Cx::target_context`、`typed.rs` `interface_index` 與 `ObjectType`，並以 `ExecutionContext` 保活進行中的 XHR 防止 GC 過早回收）。
  - `ProgressEventInit` 補上 `dict_number` 的 `is_finite()` 檢查，抽出共用 `fire_progress_event`。
  - 完整非同步狀態機（`UNSENT`/`OPENED`/`HEADERS_RECEIVED`/`LOADING`/`DONE`）：`open`、`setRequestHeader`、`send`（`Blob`/`BufferSource`/`FormData`/`URLSearchParams`/`USVString`/`Document` + `charset=UTF-8` 覆寫）、`abort`、`timeout`、`overrideMimeType`、`withCredentials`、`getResponseHeader`、`getAllResponseHeaders`、`responseURL`（剝除 `#fragment`）、`status`、`statusText`、`responseType`（`""`/`"text"`/`"arraybuffer"`/`"blob"`/`"json"`/`"document"`）、`response`（透過 `JsEdge` 快取 `ArrayBuffer` 與 JSON 值確保 `===`）、`responseText`、`responseXML`。
  - `ResourceRequest`／`Cors::preflight` 補上 `use_cors_preflight`；`data:` 維持 Fetch 現行規則接受所有非禁用 method（`HEAD` 回空 body，見 `xhr/data-uri.htm`）；`form_data::parse_mime_type` 擴充保留 `charset`／參數；`NetworkAgent` 區分 `"XHR"` 與 `"Fetch"`（維持 `Sec-Fetch-Dest: empty`）。

### 3. 第 3 段：同步 `XMLHttpRequest`、Basic Auth 與收尾（已定案：`3-1A` + `3-2A` + `3-3A`）

- **同步 `XMLHttpRequest` IPC 與等待機制（決定 `3-1A`）**：
  - `Window`（main thread）：新增專用 `[Sync]` IPC `RendererHostMsg::FetchResourceSync { request_id, loader, request }`、`RendererHostMsg::CancelSyncResource { request_id }` 與 `RendererMsg::SyncResourceResponse { request_id, redirects, result }`。Browser IO thread（`RenderProcessHost`）沿用 `check_request`、`is_file_url`、`is_blob_url` 與獨立 `LoadKey::SyncResource(request_id)`，在 browser 端直接跟隨 redirect（不經 UI thread，亦不回 main thread 等 `FollowRedirect`）並收集 `RedirectInfo` 供 DevTools 回報；Renderer IO thread 將 `SyncResourceResponse` 直接轉送 `MainThreadScheduler::post_reply`；main thread 呼叫 `scheduler.sync_call_of(Some(local_root), ...)`（絕不 drain `TaskQueue::Browser`、不重入 JS），若因 `DestroyLocalRoot` 或 `Shutdown` 提前喚醒則補送 `CancelSyncResource`。
  - `Worker`（`DedicatedWorker`／`SharedWorker`）：擴充既有 `GlobalHost::load()` 支援 `timeout: Option<Duration>`，回傳 `Done(LoadResult)`／`TimedOut`／`Stopped`，逾時或 `Stop` 時送 `CancelResource`，並一併暫存 `put_back` 期間抵達的 `WorkerTask::XhrBody` 以免遺失同 worker 非同步 XHR 的串流通知。
  - `dom_api`／`dom_js`：遵循 WHATWG XHR §4.5，在 `Window` 中對同步 XHR 的非零 `timeout` 或非空 `responseType` 擲 `InvalidAccessError`（`open(..., false)` 與對應 setter）；`send()` 以同步呼叫取得結果後直接套用回應標頭／body，成功時設 `readyState = DONE` 並依序同步派發 `readystatechange` → `load` → `loadend`（不派發中間 `HEADERS_RECEIVED`/`LOADING`/`progress` 與 `upload` 事件），網路錯誤／逾時／中斷時重設回應、設 `readyState = DONE` 並擲出 `NetworkError`／`TimeoutError`（`DOMException`）。
- **`open(method, url, async, username, password)` 的 Basic Auth（決定 `3-2A`）**：
  - [crates/net/src/url_loader.rs](../../crates/net/src/url_loader.rs) 抽出並 `percent_decode` URL 的 `username`/`password`，送出前與回報 `response.head.url` 前一律剝除 userinfo；`open()` 本身對跨源 URL 不擲錯，且依 Fetch §4.5 與 WPT `access-control-preflight-credential-{async,sync}.htm`，初始跨源 CORS URL 不在 `Cors::start` 拒絕（跨源 redirect 目標含 userinfo 仍由 `Cors::redirect` 封鎖），而是將 `401 Unauthorized` 的自動 Basic 重試嚴格限於**同源 hop（`ResponseTainting::Basic`）**——當 `WWW-Authenticate` 含 `Basic` challenge、該 hop 允許 `credentials`、作者未設 `Authorization`、URL 含憑證且本 hop 尚未重試時，丟棄 `401` body 後以精簡 RFC 4648 `encode_base64`（避免改動 `Cargo.lock` 內 `net` 的相依邊）加上 `Authorization: Basic <encoded>` 重送一次；跨源 CORS 若伺服器回 `401` 則原樣回傳、絕不送出 URL 憑證。不建 `HttpAuthCache`（記於 `docs/limitations.md`，日後可直接於 `crates/net` 疊加）。
- **WPT 納管、`about:demo`／情境與收尾（決定 `3-3A`）**：
  - 於 `tests/wpt/include.txt` 整目錄納管 `xhr/`（取代既有 `xhr/formdata/`）與 `referrer-policy/4K/`、`referrer-policy/4K-1/`、`referrer-policy/4K+1/`，並收斂既有受 sync XHR／Basic Auth 影響之 `.ini` 與過時註解。
  - 於 `about:demo` 補上精簡互動區塊，並新增 `tests/scenarios/xhr.txt`（與 `tests/scenarios/pages/xhr.html`）驗證 async／sync／worker sync XHR 與 `<img crossorigin>` canvas 讀取。
  - 更新 `docs/limitations.md`、`tests/wpt/README.md` 與 `progress.md`，刪除暫存 `stage{1,2,3}-mutate.toml`。

### 測試

- **第 1 段**：
  - `crates/dom/tests/it/images.rs`：`ImageCacheKey`（同 URL 不同 `cors`、同站跨源／不同 opaque origin、`about:blank` 繼承 origin）、per-request `origin_clean`（含 `release_document_images` 後保留）、併發 `no-cors` + `anonymous` 回報配對、`crossorigin` canonical state `relevant-mutations` 去重（含不 trim 空白與 `loading="lazy"` 切換）。
  - `crates/shell/tests/it/images.rs`：端對端跨源 `<img crossorigin="anonymous">`／`use-credentials`（含帶／不帶 ACAO／ACAC、`Sec-Fetch-Mode: cors`、`Origin` header、cookie、canvas `getImageData` origin-clean vs tainted、同站跨源 iframe 隔離、redirect、CORP）。
  - WPT：收斂 `the-img-element/`（`relevant-mutations.html`、`image-loading-lazy-{crossorigin-change.sub,different-crossorigin}.html`）、`fetch/metadata/generated/element-{img,picture}.https.sub.html`、`cookies/samesite/img.https.html`、`fetch/cross-origin-resource-policy/`、`html/cross-origin-embedder-policy/`、`the-canvas-element/` security 測項，並本機實測 `referrer-policy/{4K,4K-1,4K+1}` 的 `img-tag` 測項。
  - Mutation test：`stage1-mutate.toml`（整份 RFC 完成後刪除並記結果於 `progress.md`）。
- **第 2／3 段**：單元／整合測試、mutation test（暫存 spec 已於收尾移除，結果見 `progress.md`）、`xhr/` 與 `referrer-policy/{4K,4K-1,4K+1}` 納管、既有受影響 `.ini` 收斂、`about:demo`（`#xhr-demo`）與 `tests/scenarios/xhr.txt` 情境測試。因新增 `GcObject` 型別，整份 merge 後手動觸發 `gc.yml`。

### 分階段

1. **第 1 段：`<img crossorigin>`**（`1A` + `2A` + `3A`，零碰觸 `canvas.rs`）。
2. **第 2 段：非同步 `XMLHttpRequest`**（`Window` + `DedicatedWorker` + `SharedWorker`）。
3. **第 3 段：同步 `XMLHttpRequest`、Basic Auth、`about:demo`／情境與收尾**。

## 缺點

- **`ImageCacheKey` 含 `origin`**：跨源 iframe 載入相同公開 `no-cors` 圖片時各自持有一份 `ImageCache` entry（但同源 document 仍共享 decoded `Image`，且跨源隔離為避免 canvas taint 繞過的必要成本）。
- **`ScriptCors` 含 `Omit` 變體**：重用 `ScriptCors` 供 `<img>` 與 `<link>` 使用時，型別層面仍存在專供 module worker 的 `Omit` 變體（由 `ScriptCors::from_attribute` 保證永不產出）。
- **`document.domain` 跨文件 `drawImage` 邊角**：為不修改軌道 B 的 `crates/dom_api/src/canvas.rs`，保留 `ImageForCanvas::Image { origin_clean }` 既有介面，僅在兩份同站跨源 iframe 皆設 `document.domain` 且互畫 `no-cors` `<img>` 時與 Chrome 有別。
- **新增 GC 型別**：`dom::XhrData` 與 `dom::XhrUploadData` 進入 `elise` GC heap（merge 後需觸發 `gc.yml`）。

## 理由和其他做法

- **為什麼先做 `<img crossorigin>` 再做 async／sync XHR（`S-A`）？**：`<img crossorigin>` 改動小、與 [RFC 0178](../0178-dedicated-worker-begin-frame-raf/README.md) 幾乎零重疊，先落地能立即收斂既有圖片／Fetch Metadata `.ini` 與 `referrer-policy` `img-tag`；將 sync XHR 拆到第 3 段可獨立隔離 main thread sync IPC deadlock 設計風險。
- **為什麼 `ImageCacheKey` 不省略 `origin`（`1A` vs `1B`）也不改 per-`Document` cache（`1C`）？**：`1B` 在同 renderer 跨源 iframe 共用 `ImageCache` 時會繞過 canvas taint；`1C` 讓同源 parent 與 iframe 失去記憶體快取共享。`1A` 兼顧安全性與共享效益。
- **為什麼重用 `Option<dom::ScriptCors>`（`2A` vs `2B`/`2C`）？**：`LoadSink::start_sheet_fetch` 已採用相同簽名與 `loader::script_credentials`，無需重複列舉或污染 `FetchOrigin`。
- **為什麼將 `from_attribute` 放在 `dom::ScriptCors`（`3A` vs `3B`/`3C`）？**：消除 `image`/`script`/`link_style` 的重複解析，並直接滿足 HTML §4.8.4.3.2 的 canonical state 變更判定。

## 先例

- **Chromium / Blink**：
  - `HTMLImageElement`、`HTMLScriptElement`、`HTMLLinkElement` 共用 `CrossOriginAttributeValue` 與 `ResourceLoaderOptions::SetCrossOriginAccessControl`；`HTMLImageElement::ParseAttribute` 比較 canonical state（不 trim 空白）。
  - `MemoryCache` 與 per-`Document` `ResourceFetcher` 依 URL、CORS 模式與 origin 隔離；`ImageResourceContent::IsAccessAllowed()` 檢查 `ResponseType::kOpaque`。
  - `XMLHttpRequest`（`third_party/blink/renderer/core/xmlhttprequest/`）透過 `ThreadableLoader` 區分 async 與 sync 模式。
- **與 Chromium 刻意不同的地方**：
  - `ImageCache` 由同一 `Dom` 內所有 document 共用，改以 `ImageCacheKey.origin`（重用 `SecurityOrigin.origin`）達成隔離而非每個 `Document` 各自持表。
  - `ImageForCanvas` 暫不傳回 `image_origin` 供 `canvas.rs` 做 `document.domain` 跨文件 `WouldTaintOrigin` 比對（待日後需要時再補）。

## 已決定的事項

2026-12-09（使用者確認）：

1. **`S-A`（分 3 段實作）**：依序分第 1 段（`<img crossorigin>`）、第 2 段（非同步 `XMLHttpRequest`）、第 3 段（同步 `XMLHttpRequest`、Basic Auth、`about:demo`／情境與收尾），每段可獨立 fast-forward merge 回 `main`。不選 `S-B`（將 async 與 sync XHR 合併為 2 段），以降低審查、rebase 與 sync IPC 風險。
2. **`SCOPE-A`（範圍邊界）**：涵蓋 `<img crossorigin>`、JS-only 非同步與同步 `XMLHttpRequest`（`Window`／`DedicatedWorker`／`SharedWorker`）、`XMLHttpRequestUpload` + `use-CORS-preflight`、HTML `responseXML`／`send(htmlDoc)`、`timeout`/`abort`/`overrideMimeType`、Basic Auth；排除 `dom_wasm` WIT 擴充、放寬第三方 cookie 封鎖、CORS preflight cache、全站 `DOMParser`/navigation XML parser 與完整 `XMLSerializer`、Worker DevTools target、SVG `<img>` 繪製進 canvas。不選 `SCOPE-B`。
3. **`1A`（第 1 段 `ImageCache` key 與 `origin_clean` 存放）**：`ImageCache` 改以 `ImageCacheKey { url, cors: Option<ScriptCors>, origin: ImageOriginKey }`（重用 RFC 0174 的 `SecurityOrigin.origin: Option<url::Origin>`，無 URL 文件以 `Document(NodeId)` 隔離，含 `no-cors` 皆帶 `origin`）為 key，移除 `opaque: HashSet<String>`，將 `origin_clean: bool` 直接存入 `CacheEntry::Loaded` 與 `ImageRequest`；`ImageFetch`/`SentImage` 攜帶 `key` 並新增 `Cx::image_fetched_for` 精準結算併發請求；`image.rs` 內請求比對一併比對 `request.cors == cors`；`document.domain` 跨文件借用 `no-cors` `<img>` 繪製至另一 origin `<canvas>` 的邊角記入 `docs/limitations.md` 以免動到 `canvas.rs`。不選 `1B`（缺 `origin` 會跨源繞過 taint）與 `1C`（同源文件失去快取共享）。
4. **`2A`（第 1 段 `ImageFetch`／`LoadSink` CORS 型別）**：對 `dom::ScriptCors` 補 `#[derive(Hash)]` 並直接重用 `Option<dom::ScriptCors>`，對齊 `LoadSink::start_sheet_fetch` 與 `loader::script_credentials`；HTTP cache 沿用既有 `credentials` 切 key（`no-cors` 與 `use-credentials` 依賴 `Vary: Origin`，同 Chromium）。不選 `2B`（重複 `ImageCors` 列舉）與 `2C`（混入 `FetchOrigin`）。
5. **`3A`（第 1 段 `crossorigin` 解析與 `relevant-mutations` 去重）**：於 `dom::ScriptCors` 新增 `from_attribute(&str) -> Self`（不 trim 空白，ASCII 不分大小寫比對 `"use-credentials"`，其餘為 `Anonymous`），由 `image_attribute_changed` 比對 canonical state 去重，並於 `dom_api/src/{image,script,link_style}.rs` 共用。不選 `3B`（保留重複邏輯）與 `3C`（不做去重）。
6. **`2-1A`（第 2 段非同步回應傳輸模式）**：重用 `net::NetworkContext::load(request, AtRedirects::Wait, client)` 與 `ipc::data_pipe::Consumer`（512 KiB `BODY_PIPE_CAPACITY`）真串流，新增 `RendererMsg::ResourceResponseHead` 與 `ResourceComplete`（僅 `ResourceRequest.stream_response` 為 `true` 時啟用），與 Chromium 的 `URLLoaderClient` + data pipe 對齊。不選 `2-1B`（IPC chunk 缺天然 backpressure 且多一次拷貝）與 `2-1C`（整包合成無法支援 `trickle`、漸進 `responseText` 與即時 `abort`/`timeout`）。
7. **`2-2A`（第 2 段 XML `responseXML` 與 `send(xmlDoc)`）**：複用 `xml5ever` 新增 `parse_xml_document_checked_in`（要求 `Sink::errors == 0` 且恰有 1 個 root element，否則回 `null`，不影響 SVG 寬容路徑），並補精簡 `serialize_xml_document` 供 `send(xmlDoc)`（不暴露 `XMLSerializer`），零改 `Cargo.lock`。不選 `2-2B`（HTML 序列化破壞 XML 語法）與 `2-2C`（XML 測項全數失效）。
8. **`2-3A`（第 2 段 HTTP/1.1 自訂 `statusText`）**：在 `crates/net/src/http.rs` 對 HTTP/1.x 讀取 `response.extensions().get::<hyper::ext::ReasonPhrase>()` 做 isomorphic decode，無值回退 `canonical_reason()`（先以 `TestServer` 驗證 `reqwest 0.13` 保留行為；若遭剝除則退回 `2-3B`）。不選直接放棄（`2-3B`）或替換 `reqwest`。
9. **`2-4A`（第 2 段 `xhr.upload` 進度事件）**：於 `ResourceResponseHead` 抵達、`readyState === 1` 時合成單次 `upload.progress(total, total, true)` → `upload.load` → `upload.loadend`，提前 `error`/`abort`/`timeout` 依規範先對 `xhr.upload` 派發再對 `xhr` 派發。實查 WPT `xhr/` 全部 29 份含 `upload` 測項皆無需多段 `loaded < total`，且 `event-timeout-order.any.js`（5 ms timeout 送 12 bytes 到 `delay.py`）要求 `upload.timeout` 而非搶先觸發 `upload.load`；不選 `2-4B`（`reqwest` `stream` 僅量到寫入 TCP buffer，還需額外輪詢節流器避免 timeout 競態與重送處理）。

10. **`3-1A`（第 3 段同步 XHR IPC 與等待機制）**：`Window` 新增專用 `[Sync]` IPC `FetchResourceSync`／`CancelSyncResource`／`SyncResourceResponse`（Browser IO thread 獨立 `LoadKey::SyncResource` 自動跟隨 redirect 並附帶 `RedirectInfo`，Renderer 走 `post_reply` + `scheduler.sync_call_of(Some(local_root), ...)`，零 JS 重入、不搬移 `TaskQueue::Browser`、不經 UI thread，`DestroyLocalRoot`/`Shutdown` 即刻喚醒並取消下載）；`Worker` 沿用既有 `GlobalHost::load()` 擴充 `timeout: Option<Duration>` 並保留 `WorkerTask::XhrBody`。不選 `3-1B`（drain `TaskQueue::Browser` 風險高且搬移同行程大回應）與 `3-1C`（破壞 `RendererSender` 單向收信職責）。
11. **`3-2A`（第 3 段 Basic Auth 處理）**：採 RFC 9110 / Fetch §4.5 的同源 `401` challenge-response 單次重試（`net::url_loader` `percent_decode` URL userinfo、送出與 `head.url` 一律剝除 userinfo；依 Fetch §4.5 僅於跨源 redirect 由 `Cors::redirect` 封鎖憑證，初始跨源 CORS 請求不於 `Cors::start` 攔截但絕不重試 URL 憑證，僅限同源 `ResponseTainting::Basic` hop 在收到 `401` 且 `WWW-Authenticate` 含 `Basic`、允許 `credentials`、無作者 `Authorization` 時以 `net` 內精簡 RFC 4648 `encode_base64` 重試一次，維持 `Cargo.lock` 零變動）。不建 `HttpAuthCache`（因 WPT 共用 `realm="test"` 需完整 path prefix、`top_level_site` 分區與 session 清除生命週期，留待日後直接在 `crates/net` 疊加，對齊 `3-2B` 且零返工）；不選 `3-2C`（預先送出違反規範且洩漏憑證）。
12. **`3-3A`（第 3 段 WPT 納管粒度）**：於 `tests/wpt/include.txt` 整目錄納管 `xhr/`（取代 `xhr/formdata/`）與 `referrer-policy/{4K,4K-1,4K+1}`（324/324 全綠，零 `.ini` 成本），同時收斂既有受影響 `.ini`、補 `about:demo` 與 `tests/scenarios/xhr.txt`。不選 `3-3B`（缺少 `4K*` 回歸保護）與 `3-3C`（`css-integration/` 易與軌道 B CSS 交錯）。

## 待決定

無（三階段設計決定均已定案）。

## 之後的可能

- 若後續支援 `XMLSerializer` 與嚴格 XML parser，補齊全站 `DOMParser`／navigation XML 與 XHR XML 邊角。
- CORS preflight cache（`Access-Control-Max-Age`）。
- Streams API 落地後統一 XHR／`fetch()` 上下行串流與真實上傳進度回報。
- 於 `canvas.rs` 補上 `WouldTaintOrigin(destination_origin)` 涵蓋 `document.domain` 跨文件 `drawImage`。
- Worker DevTools `Network` target。

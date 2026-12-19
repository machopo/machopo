# RFC 0240：Fetch 安全檢查補完（Bad Port、`nosniff` 與 MIME、Embedded Credentials、ORB 缺口）

- 開始日期：2026-12-19
- 狀態：✅ 已完成：2026-12-19（兩階段全數完成於 Windows 11，已決定的事項第 1 到 9 條；驗收與檢查結果見 `progress.md`，剩餘限制見 `docs/limitations.md`）
- 路線圖：RFC 0237 的 F（`../0237-csp-and-web-security-roadmap/roadmap.md`）
- 細節：`details.md`
- 進度：`progress.md`

## 摘要

補齊 RFC 0237 路線圖中不依賴 CSP 卻屬同一批 Fetch 網路與子資源安全邊界的四項缺口（純 safe Rust、零新外部 crate、零新 `unsafe`、零 `legacy_unbounded`、`dom_wasm` WIT 零擴張，並維持既有 `reqwest`/`hyper` HTTP 傳輸層不動）：

1. **全請求 Fetch §2.9 Bad Port 阻擋**：將既有 83 個 bad port 檢查自 `EventSource` 專屬路徑提升至 `net::url_loader::load` redirect 迴圈最頂端（HTTP cache、cookie、CORS preflight 之前），一次覆蓋所有 HTTP(S) 請求（導覽、`fetch()`、sync/async XHR、子資源、Dedicated／Shared Worker、`sendBeacon`、keepalive、CORS preflight 與每一跳轉址），並新增 `NetErrorCode::UnsafePort`（`ERR_UNSAFE_PORT`）。
2. **共用嚴格 `nosniff` 與 `Content-Type` 解析及子資源／導覽 MIME 檢查**：於 `site` 建立單一共用 Fetch `nosniff` 解析器（嚴格 HTTP whitespace）與符合 MIME Sniffing §4.4／Fetch §2.2.5 的 `Content-Type` 解析器，淘汰重複實作；補齊 classic `<script>` `nosniff`、stylesheet `nosniff` 與 quirks mode 僅限 CORS-same-origin（`!opaque`）放寬、導覽在 `nosniff` 下禁止 HTML 嗅探（且子資源／`fetch()` 缺 `Content-Type` 時不再強制預讀 1,024 bytes，同步修復無 `Content-Type` 串流回應），並將 DedicatedWorker classic HTTP(S) 主腳本與 `importScripts()`（全 scheme 含 `data:`/`blob:`）收緊為無條件強制 JavaScript MIME type（對齊 HTML 規範與 SharedWorker）。
3. **子資源 Embedded Credentials 與 `fetch/security/` 納管**：依 Fetch §4.5 封鎖子資源初始 URL 含 `user:pass@`（除非與頂層文件同源且憑證相符）與 CORS 跨源轉址帶憑證，納管 `fetch/nosniff/`、`fetch/content-type/` 與 `fetch/security/`。
4. **ORB 缺口補齊（不含 JS parser）**：補齊 MIME Sniffing §6.1/6.2 圖片與影音 magic-byte sniffer，安全收緊無 `Content-Type` 回應（非圖／影音時有 `nosniff` 直接擋、無 `nosniff` 跑 HTML/XML/JSON/script-breaking 嗅探）、非 safelist／非 JS／未知 MIME 搭 `nosniff`、`font/*`、`206` 搭 blocklisted MIME、non-ok（非 2xx）跨源 opaque 回應與移掉 `safelisted()` 4 項非規範型別；並覆寫 RFC 0128 第 2 條決定，將 `RequestDestination::Empty`（`fetch(..., { mode: "no-cors" })`）納入 ORB 並於阻擋時一律回傳網路錯誤（對齊 Fetch ORB 規範與 WPT）。

## 動機

### 現況與問題

盤點細節見 `details.md`，主要缺口如下：

1. **Bad Port 只擋兩種請求**：`crates/net/src/security.rs` 已有 83 個 Fetch §2.9 bad port（含 port 0），但只在 `crates/net/src/websocket.rs` 與 `crates/net/src/url_loader.rs` 的 `if is_event_source` 呼叫；導覽、redirect、`fetch()`、XHR、子資源、workers、`sendBeacon`、keepalive 與 preflight 全數繞過（在 Windows 上連 port 13/25 等更會實際打 TCP 造成 WPT 逾時）。
2. **`nosniff` 與 MIME 檢查分散且有安全漏洞**：
   - `X-Content-Type-Options: nosniff` 在 `crates/net/src/orb.rs` 與 `crates/renderer/src/loader.rs` 重複實作，且誤用 `.trim()`（把 `\x0B`、`\x0C`、NBSP 錯當空白）。
   - `crates/dom_api/src/subresource.rs` 的 classic `<script>` 完全不讀 `nosniff`；quirks mode stylesheet 不讀 `nosniff` 且跨源亦照收；`crates/dom/src/cssom.rs` 對 `<style type>` 多做 `.trim()`。
   - `crates/net/src/url_loader.rs` 遇缺／無效 `Content-Type` 時無視 `nosniff` 強制預讀 1,024 bytes 嗅成 `text/html`/`text/plain`：既會把缺 `Content-Type`＋`nosniff` 的導覽當 HTML 執行，也阻塞無 `Content-Type` 的串流 `fetch()` 回應。
   - `Content-Type` 解析分散於 `crates/net/src/mime.rs`（未驗 HTTP token、不認引號內 `;`）與 `crates/dom_api/src/form_data.rs`（未先在引號外依逗號切分）等四處。
   - DedicatedWorker classic 主腳本與 `importScripts()` 的 HTTP(S) 回應無 `nosniff` 時仍採寬鬆模式（`text/plain`、`text/html` 放行），與 HTML 規範及 SharedWorker 不一致。
3. **ORB 留有明顯資訊洩漏缺口**：`crates/net/src/orb.rs` 對缺 `Content-Type` 回應直接略過 `nosniff` 並在 `sniff()` 盲目放行（連 `<html>`/`{"a":1}` 與 `empty Content-Type + nosniff` 皆放行）；未知 MIME（如 `font/ttf`、`application/octet-stream`）帶 `nosniff` 不擋；`206` 從 byte 0 開始的 blocklisted MIME 與 non-ok（4xx/5xx）不擋；`safelisted()` 多列 4 個非規範項；且 `fetch(..., { mode: "no-cors" })` 跳過 ORB 回傳空回應，與 Fetch ORB 規範及 WPT 不一致。
4. **子資源 Embedded Credentials 未阻擋**：一般子資源 URL 含 `http://user:pass@host/...` 尚未依 Fetch §4.5 拒絕。

### 目標

- 全站所有 HTTP(S) 與 WebSocket 請求（含導覽、子資源、`fetch()`、XHR、workers、keepalive、preflight 與每一跳 redirect）一律阻擋 Fetch §2.9 bad port 並以 `ERR_UNSAFE_PORT` 回報。
- `X-Content-Type-Options: nosniff` 與 `Content-Type` 解析於 `site` 收斂為單一嚴格實作；classic `<script>`、stylesheet（含 quirks 同源限制）、導覽（缺 `Content-Type`＋`nosniff` 禁 HTML 嗅探）與 DedicatedWorker classic／`importScripts()`（HTTP(S) 強制 JS MIME）全數對齊 Fetch 與 HTML 規範；無 `Content-Type` 的串流回應不再被預讀阻塞。
- ORB 補齊不用 JS parser 可安全涵蓋的所有規則（圖片／影音 magic-byte 嗅探、缺 `Content-Type`、未知 MIME＋`nosniff`、`font/*`、`206` blocklisted、non-ok、safelist 修正，以及 `fetch(no-cors)` 納入 ORB 回傳網路錯誤）。
- 納管 WPT `fetch/nosniff/`、`fetch/content-type/` 與 `fetch/security/`，並大幅收斂 `fetch/orb/`、`fetch/corb/`、`fetch/api/request/request-bad-port.any.js`、`fetch/api/basic/stream-response.any.js`、`css/cssom/stylesheet-cross-origin-redirect-quirks.sub.html`、`workers/Worker_script_mimetype.htm`、`workers/importscripts_mime.any.js` 與 `html/semantics/document-metadata/the-style-element/style_type_html.html`。

### 要解決的 `docs/limitations.md` 限制

- 「隔離」的「被攻破的 renderer 做得到、Browser 沒有擋的」：移除 ORB「沒有 `Content-Type` 的不檢查」並改寫為精確反映剩餘限制（僅剩未實作完整 JS parser 與媒體 `Range`）。
- 「網路」的「`fetch()` 與 `XMLHttpRequest` 尚未擋 Fetch 的 bad port」整條刪除。
- 「網路」的「classic `<script>` 和 stylesheet 不讀 `X-Content-Type-Options: nosniff`……」整條刪除。
- 「事件」的「dedicated worker 與 shared worker」：更新 dedicated classic worker 主腳本（HTTP(S) 強制 JavaScript MIME、`data:`/`blob:` 依 HTML 規範放行）與 `importScripts()`（全 scheme 含 `data:`/`blob:` 強制 JavaScript MIME）的描述。

### 不在範圍內

- **替換 `reqwest`/`hyper` 或 fork `httparse`/`hyper`/`h2` 以保留含控制字元的 HTTP header**（已決定的事項第 1 條）：RFC 0238「之後的可能」點名給 F 評估的這項問題經追查確認由 `httparse`、`http::HeaderValue` 與 `h2` 三層上游硬擋且無 hook，改動規模屬獨立網路層重構，留作後續獨立 RFC。
- **完整 ORB 的 JavaScript parser（Fetch ORB Step 15）**（RFC 0237 決定）：仍維持不做整份 body JS 語法解析。
- **`<video>`／`<audio>` 媒體元素與後續媒體 `206` URL 記錄**：尚未實作媒體元素。
- **實驗性 `dangling-markup` 緩解（`fetch/security/dangling-markup/`）**：需在 URL 解析前跨 DOM 追蹤原始 `\r`/`\n`/`<`，納管目錄後記為 `.ini` 預期失敗留待後續。
- **CSS `@import`、`<link rel=preload>` 與 `Content-Disposition: attachment` 下載處理**：不屬本 RFC。

## 設計概要

- **對網頁與開發者**：
  - 任何請求（導覽、圖片、腳本、`fetch()`、XHR、worker、轉址）指向 Fetch bad port（如 `:22`、`:25`、`:6667`、`:10080`）皆立即失敗並於 DevTools／錯誤頁顯示 `ERR_UNSAFE_PORT`，不建立任何 TCP 連線。
  - 伺服器加上 `X-Content-Type-Options: nosniff` 後，classic `<script>` 非 JS MIME 不執行、stylesheet（含 quirks mode）非 `text/css` 不套用、缺 `Content-Type` 的導覽以純文字顯示不當 HTML 執行；quirks mode 文件也不再接受跨源非 `text/css` 回應。
  - Dedicated Worker 與 `importScripts()` 載入 HTTP(S) 腳本時，同 Shared Worker 一律要求合法 JavaScript MIME type。
  - 跨源 `no-cors` 回應（包含 `fetch(..., { mode: "no-cors" })`）即使缺少 `Content-Type`、為未知 MIME＋`nosniff`、`font/*`、4xx/5xx 或 `206` 敏感型別，皆由 Browser 端 ORB 攔截並回傳網路錯誤，同時仍放行真實的無標頭跨源圖片。
- **對後續維護者**：
  - `X-Content-Type-Options: nosniff` 與 `Content-Type` 解析統一收斂於 `crates/site`，`net`、`browser`、`dom_api`、`renderer` 共用同一份規則。

## 詳細設計

### 1. 階段 1：Bad Port、共用 `nosniff`／`Content-Type` 解析、子資源與導覽 MIME 及 Embedded Credentials

- **統一 Bad Port（`crates/protocol/src/network.rs`、`crates/net/src/url_loader.rs`、`crates/browser/`、`crates/dom_api/src/eventsource.rs`）**：
  - `NetErrorCode` 新增 `UnsafePort`（字串 `"ERR_UNSAFE_PORT"`，歸類為 `EventSource` fatal 錯誤與 Browser 導覽錯誤頁顯示）。
  - 於 `url_loader::load` 的 `for hops in 0..=MAX_REDIRECTS` 迴圈頂部（`transport.blocks_url_host` 同層，位於 HTTP cache、cookie、CORS preflight 之前）對所有 `http:`/`https:` URL 檢查 `url.port_or_known_default().is_some_and(crate::security::is_blocked_port)`，命中即回傳 `Err(NetErrorCode::UnsafePort)`；`check_event_source_security` 移除重複的 bad port 判斷，僅保留 EventSource 的 Mixed Content 檢查；WebSocket 維持於 `crates/net/src/websocket.rs` 檢查。
- **共用 `nosniff` 與 `Content-Type` 解析（`crates/site/src/` 新增 `mime` 模組）**：
  - 全模組開 panic 類 lint（`unwrap_used`、`expect_used`、`indexing_slicing`、`panic`、`unreachable`），因用於解析不可信網路輸入。
  - **`is_nosniff(headers)`**：依 Fetch「get, decode, and split」＋「determine nosniff」實作：大小寫無關匹配 `x-content-type-options`、串接多條標頭（引號感知逗號切分）、僅裁切 HTTP tab／space（`0x09`/`0x20`，不把 `\x0B`/`\x0C`/Unicode 空白視為空白），檢查首個 token 是否 ASCII 不分大小寫等於 `"nosniff"`。淘汰 `crates/net/src/orb.rs` 與 `crates/renderer/src/loader.rs` 的重複實作。
  - **`parse_mime_type` / `extract_mime_type`**：依 MIME Sniffing §4.4 與 Fetch §2.2.5 實作：先對所有 `content-type` 標頭做引號外逗號切分，嚴格驗證 `type`/`subtype` 為合法 HTTP token、正確處理參數 quoted-string 內的 `;` 與 `\` 轉義、重複參數取第一個、跨多個有效值時最後一個勝出（若本質型別相同且新值無參數則保留前一個 `charset`，略過 `*/*`）。收斂 `crates/net/src/mime.rs`、`crates/dom_api/src/form_data.rs` 與 `crates/net/src/orb.rs`（第 2 階段依 `2-1B` 改為共用嚴格 `extract_mime_type_from_headers`）。
- **缺 `Content-Type` 的嗅探收緊（`crates/net/src/url_loader.rs`）**：
  - 當回應無有效 `Content-Type` 時：
    - 若為導覽（`RequestDestination::Document | RequestDestination::Iframe`）且 **無 `nosniff`**：維持 `read_ahead(1024)` 並以 `mime::sniff` 判為 `"text/html"` 或 `"text/plain"`；
    - 若為導覽且 **有 `nosniff`**：不嗅探、不讀 body，直接視為 `"text/plain"`（防止缺 CT＋`nosniff` 回應被當成 HTML 執行）；
    - 若為非導覽（子資源、`fetch()`、XHR、workers、EventSource）：**不嗅探、不預讀 body**，`ResponseHead.mime_type` 留空字串 `""`，同步解除 `fetch/api/basic/stream-response.any.js` 阻塞。
- **子資源與 Worker MIME／`nosniff`（`crates/dom_api/src/subresource.rs`、`crates/dom_api/src/body.rs`、`crates/dom_api/src/form_data.rs`、`crates/dom_api/src/script.rs`、`crates/renderer/src/loader.rs`、`crates/renderer/src/worker_thread.rs`、`crates/dom/src/cssom.rs`）**：
  - `SubresourceResponse` 補齊 `nosniff: bool`（由 `site::mime::is_nosniff` 計算；原本規劃額外帶最終 URL 同源旗標 `same_origin: bool`，實作時對照 HTML §4.6.6.13 與 `css/cssom/stylesheet-cross-origin-redirect-quirks.sub.html` 確認規範要求的是 **CORS-same-origin**——即 `!response.opaque`，跨源再轉回同源的 `no-cors` 鏈仍為 opaque 應拒絕，因此直接沿用既有 `response.opaque` 而不新增欄位）。
  - `script_loaded`（classic `<script>`）：除原有 `is_blocked_as_script` 外，若 `response.nosniff && !is_javascript_mime_type(response.mime_type)` 則拒絕。
  - `stylesheet_text`（`<link rel=stylesheet>` 與 DevTools 重抓）：要求 2xx；若 `response.mime_type != "text/css"`，僅在 `quirks && !response.opaque && !response.nosniff` 時允許，否則拒絕。
  - `site::mime::is_javascript_mime_type` 收斂為全專案唯一來源，`dom_api::script` 直接 re-export；`body::blob` 改走 Fetch §5.2 `extract_mime_type`＋`serialize()`；`form_data.rs` 移除重複 MIME parser。
  - DedicatedWorker classic 主腳本與 `importScripts()`（`worker_thread.rs`）：完全對齊 HTML 規範——`new Worker()`／`new SharedWorker()` classic 主腳本僅對 `http:`／`https:` 強制 `is_javascript_mime_type(mime_type)`（`data:`／`blob:` 照規範與既有 `new Blob([code])` worker 放行）；`importScripts()` 則對**所有 scheme（含 `http:`／`https:`／`data:`／`blob:`）**強制 `is_javascript_mime_type(mime_type)`（收斂 `importscripts_mime.any.js` 與 `importscripts_mime_local.any.js`）。
  - 修正 `crates/dom/src/cssom.rs` 的 `is_css_type` 移除多餘 `.trim()`（修復 `style_type_html.html`）。
- **Embedded Credentials（`crates/browser/src/{render_process_host,web_contents,frame_tree,navigation_request,shared_worker}.rs`、`crates/net/src/cors.rs`）**：
  - 依 Fetch §4.5 與 WPT `fetch/security/embedded-credentials.tentative.sub.html`：Browser 端透過 `EmbeddedCredentials` 追蹤頂層文件（含轉址）憑證並傳遞給同源子 frame 的 `LoaderParams`（零新增跨行程 IPC 欄位），於 `handle_fetch_resource` 與 `DedicatedWorkerCreated` 拒絕含憑證且與頂層文件不同源或憑證不符的子資源請求（`NetErrorCode::BlockedByClient`，豁免導覽與 `RequestDestination::Empty` 讓 `XHR.open(user, pass)` 照常運作而 `fetch()` 已於 `Request::new` 拒絕）；
  - 依 Fetch §4.4 與 `redirect-to-url-with-credentials.https.html`：`RequestMode::Cors` 跨源轉址目標含憑證時由 `net::cors` 拒絕為網路錯誤（同源或 `no-cors`／導覽轉址允許）。

### 2. 階段 2：ORB 缺口補齊（`crates/net/src/orb.rs`、`crates/net/src/url_loader.rs`、`crates/net/src/cors.rs`）

- **檢查管線順序調整（配合 `4B`）**：
  - 將 `crates/net/src/cors.rs` 的 `Cors::filter` 拆為 `Cors::apply_tainting`（僅設 `tainting`，保留 body）與 `Cors::discard_opaque_fetch_body`（丟棄 `Opaque && RequestDestination::Empty` 的 body）。
  - HTTP(S) 最終回應依序執行 `apply_tainting` → `orb::check(request, response)`（涵蓋包含 `RequestDestination::Empty` 在內的所有 `no-cors` opaque 回應，被阻擋時一律回傳 `Err(NetErrorCode::BlockedByOrb)`，使 `fetch(no-cors)` reject `TypeError`）→ 放行後執行 `discard_opaque_fetch_body`，確保跨源內容絕不進入 renderer。
- **圖片與影音 Magic-Byte Sniffer（MIME Sniffing §6.1 / §6.2）**：
  - 在 `crates/net/src/orb.rs` 實作純安全、零 panic 位元組特徵比對：
    - 圖片：PNG、JPEG、GIF87a/89a、WebP（`RIFF....WEBPVP`）、BMP（`BM`）、ICO/CUR、AVIF（ISO BMFF `ftyp` 含 `avif`/`avis`）；
    - 影音：MP4（§6.2.1 ISO BMFF `ftyp` 含 `mp4*`）、WebM（§6.2.2 EBML `1A 45 DF A3`＋`DocType` `"webm"`）、MP3（`ID3` 與 §6.2.3 雙幀 MPEG Layer III sync frame）、OGG（`OggS\0`）、MIDI、AVI、WAVE、AIFF、FLAC（`fLaC`）。
  - 預讀至多 `1,446` bytes（`SNIFF_LENGTH = 1,445`＋1），藉 `ahead.len() <= 1,445` 精確判定 body 是否於嗅探視窗內達 EOF。
- **補齊後的 ORB 決策鏈（對齊 Fetch ORB，排除 Step 15 JS parser）**：
  1. **嚴格 `Content-Type` 提取（`2-1B`）**：`orb::mime_type` 改直接呼叫 `site::mime::extract_mime_type_from_headers`，全站統一單一解析實作。
  2. **Non-ok 狀態碼與 Safelist／Never-sniffed**：`!(200..300).contains(&status)`（包含未轉址 3xx、4xx、5xx）優先阻擋（`Blocked::NonOkStatus`）；`safelisted()` 保留 `text/css`、`image/svg+xml`、`audio/*`（排除 `audio/mpegurl` 與 `audio/x-mpegurl`）、`video/*`、`application/ogg`，將 4 項非規範型別（`application/dash+xml`、`application/vnd.apple.mpegurl`、`audio/mpegurl`／`audio/x-mpegurl`、`text/vtt`）與 `font/*` 皆歸入 `Kind::NeverSniffed` 直接阻擋。
  3. **`206` Partial Content 與前置 `nosniff`（Step 3(iii)–(iv)）**：`status == 206` 搭 `Html`/`Json`/`Xml` 即使從 byte 0 開始亦阻擋（連同原有起始位元 > 0 阻擋）；`nosniff` 搭 `Html`/`Json`/`Plain`/`Xml` 於圖片／影音嗅探前直接阻擋（確保偽裝為 `text/html`＋`nosniff` 的 PNG 被阻擋）。
  4. **嗅探與後置 `nosniff`（Step 8–14）**：
     - 先跑圖片／影音 magic-byte sniffer → 命中即**放行**（確保缺 `Content-Type` 或 JS MIME 搭 PNG 等合法圖片通過）。
     - 若有 **`nosniff`** 且非 JavaScript MIME type（涵蓋未知 MIME 與 **missing / empty `Content-Type`**）一律**阻擋**（Fetch ORB Step 10）。
     - 若無 **`nosniff`**：對所有未決回應（包含 `Html`/`Json`/`Xml`/`Plain`、未知 MIME 與 **missing / empty `Content-Type`**）皆執行既有 HTML／XML／JSON／script-breaking 前綴嗅探，命中即**阻擋**。
     - 對 `Kind::Json`（`application/json`、`text/json`、`*+json`）且完整 body 落在 `1,445` bytes 內達 EOF：以純安全迭代掃描器執行 RFC 8259 JSON 值驗證（`2-2A`），整份為單一合法 JSON 值（如 `{}`、`["你好"]`、`[1, 2]`）時阻擋，JSONP 與合法 JS 腳本則安全放行。
     - 其餘無法判定的無 `nosniff` 回應仍採 fail-open（因不做 Step 15 JS parser）。

### 測試

- **單元與整合測試**：
  - `crates/site`：`is_nosniff`（大小寫、多標頭、逗號、引號、嚴格 HTTP whitespace 拒絕 `\x0B`/`\x0C`/NBSP）與 `parse_mime_type`/`extract_mime_type`（HTTP token、引號內 `;` 與轉義、多標頭逗號切分、保留 `charset`）。
  - `crates/net`：全路徑 bad port 阻擋（初始請求與 redirect，回 `ERR_UNSAFE_PORT`）、導覽缺 CT＋`nosniff` 不嗅成 HTML、非導覽缺 CT 不預讀、CORS 跨源帶憑證 redirect 阻擋；ORB 圖片／影音 magic-byte 嗅探、missing CT＋`nosniff`、missing CT＋HTML/JSON、未知 MIME＋`nosniff`、`font/*`、206 blocklisted、non-ok 與 `Empty` destination 回網路錯誤且 body 不外洩。
  - `crates/dom_api` 與 `crates/renderer`：classic `<script>` `nosniff`、stylesheet `nosniff`＋quirks 同源 vs 跨源（含 CORS 與跨源轉址）、DedicatedWorker classic 與 `importScripts()` HTTP(S) 強制 JS MIME、子資源 embedded credentials、`style_type_html`。
- **WPT**：
  - 階段 1：納管 `fetch/nosniff/`、`fetch/content-type/`、`fetch/security/`；重跑並收斂 `fetch/api/request/request-bad-port.any.js`、`fetch/api/basic/stream-response.any.js`、`css/cssom/stylesheet-cross-origin-redirect-quirks.sub.html`（解除 `disabled`）、`workers/Worker_script_mimetype.htm`、`workers/importscripts_mime.any.js`、`workers/importscripts_mime_local.any.js`、`html/semantics/document-metadata/the-style-element/style_type_html.html`、`fetch/corb/script-resource-with-nonsniffable-types.tentative.sub.html`。
  - 階段 2：重跑並收斂 `fetch/orb/` 與 `fetch/corb/`。
- **突變測試與靜態檢查**：每階段跑 `test.py mutate`、改動 crate 測試、`cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`scripts/protocol_overview.py --check` 與 `scripts/sanity.py`。

### 分階段

1. **第 1 階段：Bad Port、共用 `nosniff`／`Content-Type` 解析、子資源／導覽／Worker MIME 與 Embedded Credentials**（`site`、`protocol`、`net`、`browser`、`dom`、`dom_api`、`renderer`、WPT `fetch/nosniff/`、`fetch/content-type/`、`fetch/security/` 及既有 `.ini` 收斂）
2. **第 2 階段：ORB 缺口補齊（圖片／影音嗅探、無 `Content-Type`、未知 MIME＋`nosniff`、`font/*`、206／non-ok、safelist 與 `fetch(no-cors)` 網路錯誤）與文件收尾**（`net`、WPT `fetch/orb/`、`fetch/corb/`、`docs/limitations.md`）

## 缺點

- **HTTP 回應 header 控制字元暫未解決（1A）**：`httparse`/`http`/`h2` 仍會丟棄含控制字元的回應標頭，CSP `invalid-bytes.html` 與 lone CR 需待日後網路傳輸層獨立 RFC 解決。
- **DedicatedWorker 與 `importScripts()` 較 Chrome 嚴格（3B）**：少數以 `text/plain` 供應 HTTP(S) worker 腳本的舊網站會被拒絕（與 HTML 規範、Firefox 及 machopo 既有 SharedWorker 一致）。
- **`fetch(no-cors)` 改回網路錯誤的取捨（4B）**：與 Fetch ORB 規範及 WPT 一致，但不同於 Chrome 的空 opaque 回應例外；少數把 `fetch(no-cors)` 當 fire-and-forget ping 的舊網站可能收到 `TypeError`，且理論上新增 resolve/reject 狀態差異。
- **仍無 JS parser（Step 15）**：不帶 `nosniff` 且開頭非 HTML/XML/JSON 特徵的跨源 `text/plain` 或無 `Content-Type` 文本仍採 fail-open，避免誤殺未設正確 MIME 的跨源 `<script>`。

## 理由和其他做法

完整盤點與方案比較見 `details.md`，核心取捨摘要如下：

- **不動 `reqwest`/`hyper`（1A）vs 自寫 HTTP/1.1 或 fork（1B/1C）**：三個上游 crate 均無保留非法 header 的 hook，替換傳輸層會把 `S–M` 的 Fetch 檢查補完膨脹為 `L–XL` 的網路重構，分拆更穩健。
- **統一於 `url_loader::load` 頂端檢查 bad port＋`ERR_UNSAFE_PORT`（2A）vs 沿用 `BlockedByClient`（2B）**：所有非 WebSocket HTTP(S) 請求均匯流於此，零遺漏且錯誤碼與 Chrome 一致。
- **DedicatedWorker／`importScripts()` HTTP(S) 一併強制 JS MIME（3B）vs 維持寬鬆（3A）**：與 HTML 規範、Firefox 及既有 SharedWorker 完全對齊，一併消除兩份 worker WPT 預期失敗。
- **ORB 對 `fetch(no-cors)` 回網路錯誤（4B）vs 維持空 opaque 回應（4A）**：覆寫 RFC 0128 第 2 條，對齊 Fetch ORB 規範與 WPT 語意統一，讓 `fetch/orb/` 與 `fetch/corb/response_block` 真實反映 ORB 規則。

## 先例

- **Chromium**：
  - `net/base/port_util.cc`（`IsPortAllowedForScheme`）於所有 HTTP(S) 與 redirect 擋下 83 個 bad port 並回傳 `ERR_UNSAFE_PORT`；
  - `services/network/public/cpp/orb/` 與 Blink `ScriptResource`／`CSSStyleSheetResource` 實施 `nosniff` 與 quirks 同源限制；
  - 與 Chromium 刻意不同之處：(1) HTTP 傳輸仍用 `reqwest`/`hyper` 尚未自寫寬鬆 header parser；(2) DedicatedWorker classic 與 `importScripts()` HTTP(S) 採規範嚴格 JS MIME（對齊 Firefox）；(3) ORB 對 `RequestDestination::Empty` 採規範回傳網路錯誤而非 Chromium `kEmptyResponse` 例外。
- **Firefox / WHATWG Fetch**：
  - Fetch §2.9 bad port、§4.5 embedded credentials、§4.9 `nosniff` 與 MIME Sniffing §4.4 / §6.1 / §6.2；
  - Fetch ORB 規範（PR #1442）要求所有 destination（含 `fetch`）被 ORB 阻擋時皆回傳網路錯誤。

## 已決定的事項

2026-12-19，使用者決定：

1. **1A（HTTP header 控制字元留作獨立網路層 RFC）**：本 RFC 維持 `reqwest`/`hyper` 不動，不新增 `httparse`/`hyper`/`h2` fork，亦不重寫 HTTP/1.1 parser；RFC 0238 提到的控制字元 header 遭 hyper 丟行問題留待獨立網路層 RFC 處理。不選 1B（工期膨脹為網路重構）或 1C（多兩個 fork 且不涵蓋 HTTP/2）。
2. **2A（統一於 `url_loader::load` 頂端檢查 bad port 並新增 `NetErrorCode::UnsafePort`）**：在 `url_loader::load` redirect 迴圈頂端統一覆蓋所有 HTTP(S) 請求與每一跳 redirect，移除 `EventSource` 重複檢查，並新增 `ERR_UNSAFE_PORT` 錯誤碼。不選 2B（沿用 `BlockedByClient` 辨識度較差）。
3. **3B（統一 `nosniff`／`Content-Type` 解析、補齊子資源／導覽 `nosniff` 與 quirks 同源，且 DedicatedWorker classic 與 `importScripts()` HTTP(S) 強制 JS MIME）**：於 `site` 建單一共用嚴格 `nosniff` 與 MIME parser，補齊 classic `<script>` `nosniff`、stylesheet `nosniff`＋quirks 限最終 URL 同源、`url_loader` 僅非 `nosniff` 導覽嗅探（解除無 CT 串流阻塞），並將 DedicatedWorker classic 主腳本與 `importScripts()` HTTP(S) 改為強制 JS MIME，納管 `fetch/nosniff/` 與 `fetch/content-type/`。不選 3A（留 DedicatedWorker 與 SharedWorker 不對稱）。
4. **4B（ORB 補齊無 JS parser 可涵蓋之缺口，且覆寫 RFC 0128 第 2 條將 `fetch(no-cors)` 改回網路錯誤）**：新增圖片／影音 magic-byte sniffer，收緊缺 `Content-Type`、非 safelist／未知 MIME＋`nosniff`、`font/*`、206 blocklisted、non-ok 回應與 safelist 4 項非規範型別；調整 `Cors::filter` 於 ORB 之後才丟棄放行之 `Empty` opaque body，被 ORB 阻擋時包含 `fetch()` 在內一律回傳 `ERR_BLOCKED_BY_ORB` 網路錯誤。不選 4A（維持 `fetch()` 空回應例外與 Fetch ORB 規範及 WPT 不一致）。
5. **5A（一併納管 `fetch/security/` 補齊 embedded credentials，分 2 階段推進）**：納管 `fetch/security/` 並實作子資源 embedded credentials 與 CORS 跨源帶憑證轉址阻擋（實驗性 `dangling-markup/` 記為 `.ini` 留後），依序分 2 階段完成（階段 1：bad port＋`nosniff`/MIME/`Content-Type`/Worker/embedded credentials；階段 2：ORB 缺口補齊與收尾）。不選 5B（漏掉 `fetch/security/`）。
6. **1-1A（非導覽缺／無效 `Content-Type` 以空字串 `""` 表達，零 IPC 新欄位）**：`ResponseHead.mime_type` 僅在導覽（`Document`/`Iframe`）且 `!nosniff` 時預讀 1,024 bytes 嗅成 `"text/html"`／`"text/plain"`；導覽且有 `nosniff` 時直接填 `"text/plain"` 不預讀；所有非導覽回應不預讀直接保留 `""`，自然對齊 `is_javascript_mime_type("") == false`、`!= "text/css"` 與 `is_blocked_as_script("") == false`，並解開 `stream-response.any.js` 阻塞。不選 1-1B（多增跨行程布林欄位）。
7. **1-2B（Worker 與 `importScripts()` 嚴格依 HTML 規範區分 scheme）**：`new Worker()` 與 `new SharedWorker()` classic 主腳本依 HTML *fetch a classic worker script* 僅對 `http:`／`https:` 強制 JavaScript MIME（`data:`／`blob:` 放行，保留無 `type` 的 `new Blob([code])` worker 與對應 WPT）；`importScripts()` 依 HTML *fetch a classic worker-imported script* 對所有 scheme（含 `http:`／`https:`／`data:`／`blob:`）強制 JavaScript MIME（收斂 `importscripts_mime_local.any.js`）。不選 1-2A（`importScripts()` local URL 照 Chrome 略過）。
8. **2-1B（`orb::mime_type` 改共用嚴格 `site::mime::extract_mime_type_from_headers`）**：全站所有 `Content-Type` 解析統一走 `site::mime`，對齊 Fetch ORB 規範呼叫 *extract a MIME type*；含非法字元的標頭（如 `image/svg xml`、`text/html(foo)`）視為缺 `Content-Type` 並交由後續圖片／影音與 HTML/XML/JSON 嗅探處理。不選 2-1A（保留一份 ORB 專屬寬鬆切分）。
9. **2-2A（`Kind::Json` 完整落在 1,445 bytes 緩衝內時額外做 RFC 8259 JSON 值檢查）**：保留原本 `sniff_json`（`{"key":`）與 script-breaking 前綴檢查，並對 `Kind::Json`（`application/json`、`text/json`、`*+json`）且完整 body 已收完於 `1,445` bytes 內者以純安全迭代掃描器驗證是否為單一合法 JSON 值（阻擋 `{}`、`["你好"]`、`[1, 2]` 等純 JSON 回應，同時放行 JSONP 與合法 JS 腳本，收斂 `known-mime-type.sub.any.worker.html`）。不選 2-2B（放過空物件與 JSON 陣列）。

## 待決定

無（第 1 與第 2 階段所有設計選擇皆已確認）。

## 之後的可能

- **獨立網路層 RFC（自寫 HTTP/1.1 寬鬆 header parser 或可留原始 bytes 的傳輸層）**：根本解決 RFC 0238 留下的 CSP 控制字元 header 遭 hyper 丟行、lone CR、非 ASCII reason phrase 與 request header 控制字元。
- **完整 ORB（Step 15 JS parser）**與 **`<video>`/`<audio>` 媒體 `206` URL 記錄**。
- **實驗性 `dangling-markup` 緩解**（追蹤 URL 解析前原始 `\r`/`\n`/`<`）。
- **DevTools 顯示 ORB 被擋原因與 console 警告**。

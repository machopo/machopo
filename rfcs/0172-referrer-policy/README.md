# RFC 0172：`Referrer-Policy`、`Referer` header 與 `document.referrer`

- 開始日期：2026-12-08
- 狀態：✅ 已完成：2026-12-08
- 細節：無
- 進度：`progress.md`

## 摘要

實作 W3C Referrer Policy、HTTP `Referer` request header 與 `Document.referrer`，並與 [RFC 0171](../0171-inner-html-tree-building/README.md)（`html::fast_path*`、`dom` 節點樹／屬性存法／`FormAssociation`／文字節點／`link`）維持零重疊：在 `site` 定義全 workspace 單一共用的 `ReferrerPolicy` 列舉（由 `protocol::network` 與 `dom` re-export，並由 `css::UrlContext` 與 `computed_style::ImageUrl` 直接持有），將 `referrer_policy` 納入 `net::policy_container::PolicyContainer` 既有繼承通道（`about:blank`、`about:srcdoc`、`data:`、`blob:`、session history、dedicated／shared worker），在 `net` 集中於 `url_loader` 逐 hop 計算與附掛 `Referer`（含 4096-byte 降 origin、redirect 單調降級、redirect 回應 `Referrer-Policy` 覆寫、CORS preflight `Referer`、`Vary: Referer` 與 `no-referrer` 下的 `Origin: null`），經 `ResponseHead::effective_referrer` 回傳最終送出的值作為 `Document.referrer` 的單一來源；並完整接線 `<meta name="referrer">`（複用 `PRAGMAS_SEEN` + `ElementChange::MetaReferrer` 並經 `DidUpdateReferrerPolicy` 同步至 Browser `PolicyContainer`）、元素 `referrerpolicy`／`rel="noreferrer"`、module graph／`modulepreload`／classic 與 module 動態 `import()`、dedicated／nested dedicated／shared worker 與 CSS `background-image: url(...)` 的 referrer 與 policy 傳遞。

## 動機

machopo 目前完全不送 `Referer` request header，也未實作 `Document.referrer` 或 `Referrer-Policy` 執行：

1. **真實網站相容性與安全性**：許多網站與 CDN 依賴 `Referer`、`Referrer-Policy` 與 `document.referrer` 做防盜鏈、CSRF 檢查與隱私降級（預設 `strict-origin-when-cross-origin`）。
2. **大量既有已納管與全量 WPT 失敗／逾時**：
   - `tests/wpt/metadata/` 中已有大量跨領域已納管 `.ini` 直接等待本功能，涵蓋 `fetch/api/basic/`（`referrer.any.js`、`request-referrer.any.js`、`request-referrer-redirected-worker.html`）、`fetch/api/cors/cors-preflight-referrer.any.js`、`fetch/api/redirect/`（`redirect-referrer.any.js`、`redirect-referrer-override.any.js`）、`html/semantics/scripting-1/the-script-element/module/`（`referrer-*.sub.html`、`module-import-referrer.html`、`modulepreload-referrer*.html`）、`workers/modules/*-import-referrer.html`、`html/browsers/history/the-location-interface/`（`assign-replace-*`、`assign-with-nested-iframe`、`replace-with-nested-iframe`、`location-ancestor-origins*`）、`html/browsers/browsing-the-web/navigating-across-documents/`（`javascript-url-referrer`、`navigate-child-src-about-blank`、`refresh/*`）、`html/browsers/windows/nested-browsing-contexts/iframe-referrer.html`、`rel-attribute-clearing.html` 與 `Node-append-meta-referrer-and-script-from-fragment.html`。
   - 全量 WPT `referrer-policy/` 根目錄（含 `4K`／`4K-1`／`4K+1`、`css-integration`、`generic`、`gen`）因缺少 `document.referrer`（`undefined` 導致 `TypeError: Invalid URL: undefined`）在 `iframe-tag`、`a-tag`、`svg-a-tag` 產生大量長逾時。（註：`referrer-policy/generic/test-case.sub.js` 依規範容許更嚴格的 `undefined`，因此 `fetch`／`script`／`worker` 在不送 `Referer` 時看似通過，實則未測到正確送值；嚴格比對由 `fetch/api/`、`module/` 與 `referrer-policy/generic/`、`4K*`、`css-integration/` 守住。）
3. **底層基礎設施幾乎全數就緒，且與 [RFC 0171](../0171-inner-html-tree-building/README.md) 高度正交**：
   - [crates/net/src/policy_container.rs](../../crates/net/src/policy_container.rs) 已貫穿文件、`about:blank`、`about:srcdoc`、`data:`、`blob:`（`blob_url_policy_container`）、`NavigationController` session history、dedicated worker 與 shared worker，註解原本就預留了 referrer policy。
   - [crates/net/src/sec_fetch.rs](../../crates/net/src/sec_fetch.rs) 與 [crates/net/src/url_loader.rs](../../crates/net/src/url_loader.rs) 已有 `is_potentially_trustworthy`（[RFC 0169](../0169-webidl-secure-context-and-buffers/README.md) 統一之 `site` 判定）、per-hop header 附掛、preflight `OPTIONS`、redirect 迴圈與 `http_cache` 的 `VaryData`。
   - [crates/dom_api/src/interfaces.rs](../../crates/dom_api/src/interfaces.rs) 已宣告 `Request` 與全部 6 個 HTML 元素（`<a>`、`<area>`、`<link>`、`<script>`、`<iframe>`、`<img>`）的 `referrerPolicy` reflection；[crates/dom_api/src/request.rs](../../crates/dom_api/src/request.rs) 已解析 `RequestInit.referrer`（含同源檢查）與 `referrerPolicy`。
   - [crates/dom_api/src/module.rs](../../crates/dom_api/src/module.rs) 的 `ModuleHost::fetch` 已傳遞 `importer: Option<&Url>`；[crates/dom/src/cssom.rs](../../crates/dom/src/cssom.rs) 與 [crates/dom/src/image.rs](../../crates/dom/src/image.rs) 已追蹤 `LoadInitiator::Stylesheet(url)`。
   - 全 repo 非測試的 `ResourceRequest::new` 僅 9 處，收斂範圍非常明確。

**目標**：

- 實作 W3C Referrer Policy 全部 8 個政策值與空／預設值（fallback 為 `strict-origin-when-cross-origin`）、`Referrer-Policy` HTTP header 解析（多值逗號分隔取最後合法 token，不區分大小寫）與 legacy `<meta name="referrer">` 關鍵字映射（`never`、`always`、`default`、`origin-when-crossorigin`）。
- 在 `net` 集中實作「strip URL for use as a referrer」與「determine request's referrer」（含 local scheme 省略、剝除 username／password／fragment、超過 4096 bytes 降為 origin、a priori trustworthy URL 降級比較、redirect 單調降級與 redirect 回應 `Referrer-Policy` 覆寫）。
- 為導覽、`fetch()`（含 CORS preflight）、`<img>`、`<script>`（classic／module／`modulepreload`／`import()`）、`<link rel=stylesheet>`、CSS `url()`（背景圖／`@font-face`）、dedicated／shared worker 主 script 與 `importScripts()` 附掛正確的 `Referer` header，並讓 `fetch()` 的 `Origin` header 在 `no-referrer` 規則下符合規範／Chrome。
- 實作 `Document.referrer`（對 HTTP(S) 導覽直接沿用最終 hop 送出的 `Referer`；對 `about:blank`、`about:srcdoc`、`data:`、`javascript:` 依 HTML 規範繼承或計算），並正確處理 `location.assign()`／`replace()`、`window.open()`、`rel="noreferrer"` 與 refresh。
- 維持嚴格的 Browser 安全邊界（導覽 referrer URL 由 Browser 權威決定，不可信 renderer 不可偽造任意 `Referer` 或 `Origin`，`browser`/`net`/`protocol` 零新增未註明 panic）、零新增 `unsafe`、零新增第三方 crate，且不修改 `html::fast_path*`、`ElementData` 屬性存法或 `FormAssociation`。

**不在範圍內**：

- **`<img crossorigin>` 與圖片 CORS 載入**：`referrer-policy/gen/*/img-tag` 的 canvas taint 屬於 `ImageLoader` CORS 與 cache keying，另開獨立 RFC。
- **`XMLHttpRequest`**：`referrer-policy/gen/*/xhr` 需先有 XHR。
- **`<form rel="noreferrer">` 與表單送出導覽**：留待表單送出與 `FormData` RFC 接上本 RFC 的 `ReferrerPolicy` 欄位。
- **CSS `@import`**：machopo 尚未支援 `@import`；僅涵蓋既有 `<link rel=stylesheet>`、`<style>` 的背景圖與 `@font-face`。
- **DevTools `Network.requestWillBeSentExtraInfo`**：既有 `Network` 面板限制（`net` 端附上的 `Sec-Fetch-*`、`Cookie`、`Origin`、`Referer` 另案處理）；僅同步更新 [crates/protocol/src/devtools_network.rs](../../crates/protocol/src/devtools_network.rs) 的靜態 `referrerPolicy` 欄位若已有資料可填。
- **CSP / `Permissions-Policy`**：不在 `PolicyContainer` 本次範圍。

**要解決的 `docs/limitations.md` 限制**：

- 「網路」：移除「preflight 不帶 `Referer`（machopo 都不送）」與「`fetch()` 的 `Origin` 不看 referrer policy（`no-referrer` 時 Chrome 送 `null`）」。
- 「圖片」：移除 `referrerPolicy`「只有 reflection，抓圖時不管」（保留 `decoding`、`fetchPriority`、`crossOrigin`）。
- 「Script」：移除 `<script>` 的 `referrerpolicy`「不管」（保留 `integrity`）。
- 「Bindings 和 DOM API」：
  - 修正過時的 `HTMLScriptElement（沒有 referrerPolicy...）` 敘述（已存在）。
  - `fetch()` 條目移除「不送 `Referer`」與「也沒有 `document.referrer`」（保留 `integrity`、`priority`、`SRI`）。

## 設計概要

對網頁作者而言：

- HTTP 回應 header `Referrer-Policy`（如 `no-referrer`、`origin`、`same-origin`、`strict-origin-when-cross-origin`、`unsafe-url` 等，支援逗號分隔多值 fallback）與 `<meta name="referrer" content="...">`（含 legacy 關鍵字 `never`、`always`、`default`、`origin-when-crossorigin`）皆生效，並依 HTML `PolicyContainer` 規則繼承至 `about:blank`、`about:srcdoc`、`data:`、`blob:` 文件與 worker。
- 所有導覽、`fetch()`（含 `RequestInit.referrer`／`referrerPolicy` 與 CORS preflight `OPTIONS`）、子資源、module graph（`import`／`import()`／`modulepreload`）、CSS stylesheet 載入之資源與 worker 請求皆會送出符合政策的 `Referer` header（超過 4096 bytes 自動降為 origin；跨 redirect 單調降級並套用 redirect 回應的 `Referrer-Policy`）。
- `document.referrer` 回傳最終導覽送出的 `Referer`（無則為 `""`）；`<a referrerpolicy>`、`<area>`、`<img>`、`<iframe>`、`<link>`、`<script>` 與 `rel="noreferrer"` 皆於發起請求或導覽時套用。

## 詳細設計

### 1. `ReferrerPolicy` 與 `net` 計算核心

- **`site::ReferrerPolicy`**（[crates/site/src/referrer_policy.rs](../../crates/site/src/referrer_policy.rs)，由 `protocol::network::ReferrerPolicy` 與 `dom::ReferrerPolicy` re-export，對應 Chromium `network::mojom::ReferrerPolicy`）：
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]` `#[repr(u8)]` 1-byte 列舉：
    - `Default`（empty string `""`，代表「未指定、沿用環境或預設 `strict-origin-when-cross-origin`」）
    - `NoReferrer`
    - `NoReferrerWhenDowngrade`
    - `SameOrigin`
    - `Origin`
    - `StrictOrigin`
    - `OriginWhenCrossOrigin`
    - `StrictOriginWhenCrossOrigin`
    - `UnsafeUrl`
  - 提供 `KEYWORDS`、`parse_token(s: &str) -> Option<Self>`（ASCII 不分大小寫，不含 empty）、`parse_exact(s: &str) -> Option<Self>`（區分大小寫 WebIDL 枚舉含 `""`）、`parse_header(headers: &[(String, String)]) -> Option<Self>`（依 W3C Referrer Policy §8.1 逗號切分取最後合法 token）、`parse_meta_token(s: &str) -> Option<Self>`（額外接受 HTML legacy 關鍵字：`never` → `NoReferrer`、`always` → `UnsafeUrl`、`default` → `StrictOriginWhenCrossOrigin`、`origin-when-crossorigin` → `OriginWhenCrossOrigin`）、`as_str(self) -> &'static str`、`effective(self) -> Self`（`Default` → `StrictOriginWhenCrossOrigin`）與 `or_fallback(self, fallback: Self) -> Self`。
  - 取代 [crates/dom_api/src/image.rs](../../crates/dom_api/src/image.rs) 與 [crates/dom_api/src/request.rs](../../crates/dom_api/src/request.rs) 的重複關鍵字陣列；`net::referrer::parse_header` 直接委派至 `ReferrerPolicy::parse_header`。
- **`net` referrer 模組**（對應 Chromium `net::URLRequestJob::ComputeReferrerForPolicy`）：
  - `parse_header(headers: &[(String, String)]) -> Option<ReferrerPolicy>`：依 W3C Referrer Policy §8.1 走訪所有 `Referrer-Policy` header，以 `,` 切分、trim ASCII 空白，取**最後一個**可辨識的非空 token（忽略未知 token；若全無合法 token 回傳 `None`，不覆寫既有政策）。
  - `strip_url(url: &Url, origin_only: bool) -> Option<String>`：
    - 非 `http:`／`https:`（如 `about:`、`blob:`、`data:`、`file:`）回傳 `None`（local / non-network scheme 不送 referrer）。
    - 清空 `username`、`password`、`fragment`。
    - 若 `origin_only`，回傳 `url.origin().ascii_serialization() + "/"`（確保為 `https://example.com/` 形式，與 WPT `origin` 測試一致）。
  - `determine_referrer(source: &Url, target: &Url, policy: ReferrerPolicy) -> Option<String>`：
    - `policy = policy.effective()`。
    - 依 W3C Referrer Policy §8.3 計算 `referrer_url = strip_url(source, false)?` 與 `referrer_origin = strip_url(source, true)?`。
    - 若 `referrer_url.len() > 4096`，依規範（§8.3 step 7 / Chrome 4K 規則）將 `referrer_url` 降為 `referrer_origin`。
    - 以既有 `is_potentially_trustworthy` 判定 `source` 與 `target` 的 trustworthiness，依 8 種政策回傳 `Some(referrer_url)`、`Some(referrer_origin)` 或 `None`。
    - 額外規則：依 W3C Referrer Policy §8.3，當 `source` 為 trustworthy（如 `https:`）且 `target` 非 trustworthy（如 `http:`）時，`no-referrer-when-downgrade`、`strict-origin`、`strict-origin-when-cross-origin` 皆回傳 `None`。
- **`ResourceRequest` 與 `ResponseHead`（[crates/protocol/src/network.rs](../../crates/protocol/src/network.rs)）**：
  - `ResourceRequest` 新增：
    - `pub referrer: Option<String>`（`None` 表示 `no-referrer`；`Some(url)` 表示尚未套用 policy 裁切前的候選 referrer URL）。
    - `pub referrer_policy: ReferrerPolicy`（請求層級 policy；`Default` 時 `url_loader` 回退至 `TrustedParams::referrer_policy`）。
  - `TrustedParams` 新增 `pub referrer_policy: ReferrerPolicy`（由 Browser 依 loader 的 `PolicyContainer` 填入，比照 `embedder_policy`）。
  - `ResponseHead` 新增 `pub effective_referrer: Option<String>`（最後一個 hop 實際送出的 `Referer` 值，供 Browser 在 commit 導覽時寫入 `Document.referrer`）。
- **`url_loader.rs` 逐 hop 流程（[crates/net/src/url_loader.rs](../../crates/net/src/url_loader.rs)）**：
  - 迴圈前初始化 `let mut current_policy = request.referrer_policy.or_fallback(trusted_policy);` 與 `let mut current_referrer: Option<Url> = request.referrer.as_deref().and_then(|s| Url::parse(s).ok());`。
  - 每個 hop 開始：
    - 若有 `current_referrer`，執行 `let hop_referer = determine_referrer(&r, &url, current_policy);`，並**立即將 `current_referrer` 更新為 `hop_referer.as_deref().and_then(|s| Url::parse(s).ok())`**（確保跨 redirect 單調降級：已被裁成 origin 或 `None` 者，不會因後續 redirect header 設 `unsafe-url` 而還原；對齊 `fetch/api/redirect/redirect-referrer-override.any.js`）。
    - 若 `hop_referer` 為 `Some(ref r)`，於 `http_cache::transaction::send` 之前加入 `("referer", r.clone())`（自動參與 `Vary: Referer`），並同步附掛於 CORS preflight `OPTIONS` 請求（對齊 `cors-preflight-referrer.any.js`）。
    - `Cors::add_origin`：依 Fetch「append a request `Origin` header」，對非 `GET`／`HEAD` 且 `request.mode != RequestMode::Cors` 的請求（不可改用 `tainting != ResponseTainting::Cors`：核對 `fetch/origin/assorted.window.js` 確認同源 `mode: "cors"` `POST` 在 `no-referrer` 下 `tainting` 為 `Basic` 但仍須送出實際 `Origin`），於 `NoReferrer`、跨源 `SameOrigin`，或 `NoReferrerWhenDowngrade`／`StrictOrigin`／`StrictOriginWhenCrossOrigin` 由 `https:` 降級至非 `https:` 時輸出 `"null"`；CORS preflight `OPTIONS` 一律送出實際 `request_origin`。
  - 收到 redirect 回應時：若 `parse_header(&raw.headers)` 回傳 `Some(next_policy)`，更新 `current_policy = next_policy`（先於下一 hop 計算 `Referer`）。
  - 收到最終回應時，將該 hop 的 `hop_referer` 寫入 `response.head.effective_referrer`。

### 2. `PolicyContainer` 與 Browser 安全邊界

- **`net::policy_container::PolicyContainer`（[crates/net/src/policy_container.rs](../../crates/net/src/policy_container.rs)）**：
  - 新增 `pub referrer_policy: ReferrerPolicy`（預設 `ReferrerPolicy::Default`，執行時 `effective()` 為 `StrictOriginWhenCrossOrigin`）。
  - HTTP(S) 文件 commit（[crates/browser/src/web_contents.rs](../../crates/browser/src/web_contents.rs)）：`parse_header(&head.headers).unwrap_or_default()`；local scheme（`about:blank`、`about:srcdoc`、`data:`、`blob:`）自動沿用既有 `inherited_policy_container` 與 `blob_url_policy_container` 邏輯，並由 `NavigationController` 保存於 session history entry。
  - Dedicated worker（[crates/browser/src/render_process_host.rs](../../crates/browser/src/render_process_host.rs)）與 shared worker（[crates/browser/src/shared_worker.rs](../../crates/browser/src/shared_worker.rs)）：比照 `resolve_worker_embedder_policy` 新增 `resolve_worker_referrer_policy`（`blob:` 用 `blob_maker`、`data:` 用 `owner`、HTTP(S) 用主 script 回應 header 的 `Referrer-Policy`）。
  - 動態 `<meta name="referrer">` 同步（決定 `2A-1`）：renderer 新增 `RendererHostMsg::DidUpdateReferrerPolicy { frame, policy }` 更新 Browser 端 frame 與其 `LoaderParams` 的 `policy_container.referrer_policy`（對應 Chromium `PolicyContainerHost::SetReferrerPolicy`），使後續導覽、新建立的 `blob:` URL 與 `reload`／refresh 都看到最新政策。
- **Browser 端不可信 renderer 輸入檢查（不 panic）**：
  - `BeginNavigation`、`OpenUrl`、`CreateNewWindow`（[crates/protocol/src/renderer.rs](../../crates/protocol/src/renderer.rs)）新增 `referrer_policy: ReferrerPolicy`（`OpenUrl`、`CreateNewWindow` 亦拆出 `noreferrer: bool`，不再只折進 `noopener`）。
  - **導覽 referrer URL 一律由 Browser 權威取出**：從 `FrameTree::referrer_url` 讀取 `initiator` frame 當前已 commit 的 URL（若 `initiator` origin 為 opaque［如未帶 `allow-same-origin` 的 sandboxed iframe］一律回傳 `None`；若為 `about:srcdoc`，沿 `parent` 往上找第一個非 `about:srcdoc` 祖先；瀏覽器自行發起的導覽、或 `noreferrer == true` 時為 `None`）。`FrameTree::referrer_url_for_loader` 供 Browser 發起的 `SharedWorker` 主 script 抓取查表（涵蓋 root 與子 frame）。`NavigationController` 的 session history entry 記住最初送出的 `kept_referrer` 供 `reload()` 與歷史前後移動使用。
  - **Subresource `check_request`（[crates/browser/src/render_process_host.rs](../../crates/browser/src/render_process_host.rs)）**：
    - `request.headers` 內的 `Referer` header 已由 forbidden header 規則擋掉（再於 Browser 端確認）。
    - 驗證 `request.referrer`（決定 `2A-1`）：限制長度上限（`MAX_REFERRER_URL`，如 64 KiB，防 IPC 濫用），只允許 `http:`／`https:`（其餘 scheme 視為 `None` 或 bad message），對 `RequestDestination::Empty`（`fetch()`）嚴格核對 origin 符合 `origin_lock`（`opaque` context 強制清空為 `None`）。

### 3. `Document.referrer`、`<meta name="referrer">` 與與 RFC 0171 的隔離

- **`crates/dom`**（刻意不碰 `ElementData` 屬性存法、`FormAssociation`、文字節點、`link` 與 `html::fast_path*`）：
  - `DocumentData`（[crates/dom/src/lib.rs](../../crates/dom/src/lib.rs)）：直接透過 `pub use site::ReferrerPolicy` 使用 1-byte `ReferrerPolicy`（不需鏡像列舉或轉換函式）；新增 `referrer: LocalExternal<RefCell<Box<str>>>`（預設 `""`）與 `referrer_policy: LocalExternal<Cell<ReferrerPolicy>>`（預設 `Default`），以及對應的 `Cx::{document_referrer, set_document_referrer, document_referrer_policy, set_document_referrer_policy}` 與 `WorkerGlobalScope` 的 `referrer_policy: LocalExternal<Cell<ReferrerPolicy>>`（由 `WorkerGlobalParams::referrer_policy` 初始化、`ExecutionContext::context_referrer_policy` 統一讀取，比照 `context_encoding`）。
  - **`<meta name="referrer" content="...">`**：僅於 HTML `<meta name="referrer">` 設上既有的 **`PRAGMAS_SEEN` 旗標**並排入 `ElementChange::MetaReferrer(NodeId)`，在 post-insertion steps 依 tree order 解析 legacy 關鍵字（支援 parser 與 `DocumentFragment` 批次插入，**最後一個有效值覆寫；空字串、無效值與 shadow tree 忽略**），更新文件政策並送出 `DidUpdateReferrerPolicy` 同步至 Browser。對未含 `<meta>` 的頁面零熱路徑成本。
- **`Document.referrer`（[crates/dom_api/src/interfaces.rs](../../crates/dom_api/src/interfaces.rs)）**：
  - HTTP(S) commit：由 `CommitNavigation` 傳入 `response.head.effective_referrer.unwrap_or_default()`。
  - `about:blank`、`about:srcdoc`、`data:`：顯式導覽至 `about:blank` 與 `data:` 依 `determine_referrer` 計算發起導覽文件的 stripped referrer（`about:blank` 的 URL origin 為 opaque 且屬 trustworthy，預設政策下為 `origin + "/"`，對齊 `navigate-child-src-about-blank.html`）；`about:srcdoc` 為 `""`（對齊 `iframe-referrer.html`）。
  - `javascript:` URL 回傳字串取代文件時，沿用既有文件的 `referrer` 與 `referrer_policy`（對齊 `javascript-url-referrer.window.js`）。
  - `location.assign()`／`replace()`：依 HTML 規範核對來源文件（entry vs incumbent，對齊 `assign-replace-from-iframe.html`、`assign-with-nested-iframe.html`、`replace-with-nested-iframe.html`）。
  - 既有 `NavigationTiming` 的 `no_referrer`（[crates/dom_api/src/frame.rs](../../crates/dom_api/src/frame.rs)）改為依實際 `effective_referrer.is_none()`／`referrer_policy` 判斷。

### 4. 子資源、Module Graph 與 CSS Stylesheet 接線

- **`fetch()`（[crates/dom_api/src/fetch.rs](../../crates/dom_api/src/fetch.rs)、[crates/renderer/src/loader.rs](../../crates/renderer/src/loader.rs)）**：
  - `dom::FetchRequest` 帶入 `referrer: Option<String>`（`Referrer::NoReferrer` → `None`、`Referrer::Client` → client URL［`srcdoc` 取祖先非 `srcdoc` 文件 URL；redirected worker 取最終回應 URL，對齊 `request-referrer-redirected-worker.html`］、`Referrer::Url(u)` → `Some(u)`）與 `referrer_policy: ReferrerPolicy`。
- **元素 `referrerpolicy` 與 `rel="noreferrer"`**：
  - `<a>`／`<area>`（[crates/dom_api/src/hyperlink.rs](../../crates/dom_api/src/hyperlink.rs)）：`rel="noreferrer"` 設 `noreferrer = true`（與 `noopener` 分離，並修正 `rel-attribute-clearing.html`）；否則讀 `referrerpolicy` 屬性覆寫導覽 policy。
  - `<iframe>`（[crates/dom_api/src/frame.rs](../../crates/dom_api/src/frame.rs)）：讀 `referrerpolicy` 屬性覆寫子 frame 導覽 policy。
  - `<img>`（[crates/dom/src/image.rs](../../crates/dom/src/image.rs)）：讀 `referrerpolicy` 屬性並於 relevant mutations 比對 canonical enum 狀態（而非原始字串，順修 `the-img-element/relevant-mutations.html` 的 5 項失敗）。
  - `<script>`（classic／module）與 `<link rel=stylesheet>`／`<link rel=modulepreload>`：讀 `referrerpolicy` 屬性傳給 `ResourceRequest`。
- **Module Graph、Classic `import()` 與 Worker（[crates/dom_api/src/module.rs](../../crates/dom_api/src/module.rs)、[crates/dom_js/src/modules.rs](../../crates/dom_js/src/modules.rs)、[crates/bindings/src/script_state.rs](../../crates/bindings/src/script_state.rs)、[crates/renderer/src/worker_thread.rs](../../crates/renderer/src/worker_thread.rs)、[crates/browser/src/shared_worker.rs](../../crates/browser/src/shared_worker.rs)）**：
  - 根 module（`<script type=module>`、`<link rel=modulepreload>`、worker 主 module）：referrer 為 document／owner URL（opaque origin 或非 HTTP(S) 為 `None`），policy 為元素 `referrerpolicy`（缺省則環境 policy；window 呼叫當下 snapshot `.effective()` 以免與 `DidUpdateReferrerPolicy` 競態）。
  - 子孫 `import` 與動態 `import()`：`ScriptFetch::importer` 與 DevTools `LoadInitiator` 分離保存（避免動態 `import()` 覆寫 `LoadInitiator::Script(stack)`）；保留非 HTTP(S) `resource_name` 使 `data:`／`blob:` module 的靜態與動態 import 回傳 `None` 而不洩漏文件或 worker URL，`about:srcdoc` 則沿祖先鏈取非 `srcdoc` 文件 URL；policy 為父 module 回應的 `Referrer-Policy` header（無／無效時沿用父 script fetch options）。
  - V8 `HostDefinedOptions` 透過純 safe Rust `bindings::script_options_with_referrer`（3-slot `v8::PrimitiveArray`，slot 2 存 `referrer_policy`）同時供應 module 與 classic `<script referrerpolicy>`（`ClassicScript::referrer_policy`，含 parser inline、dynamic inline 與 external）內的動態 `import()`。
  - Dedicated／nested dedicated／shared worker：`script_request` 帶入 `owner_referrer`（window owner 帶 snapshot policy，worker owner 留 `Default` 交由 Browser `TrustedParams::referrer_policy` 權威套用）；`importScripts()` 送 worker 最終 HTTP(S) `script_url`；module worker 靜態子孫（`outside == true`）在無回應 header 覆寫時回退至 `owner_referrer_policy`（`SharedWorkerInit::{owner_referrer_policy, response_referrer_policy}` 與 `WorkerGlobalParams::referrer_policy` 涵蓋 shared 與巢狀 dedicated worker），動態 `import()`（`outside == false`）回退至 worker 自身政策。
- **CSS Stylesheet（決定 `4A`、`4B`）**：
  - [crates/css/src/css_url_data.rs](../../crates/css/src/css_url_data.rs)（`UrlContext` 與 `Arc` 內的 `CssUrlDataInner`，`CssUrlData` 維持 8 bytes）與 [crates/computed_style/src/lib.rs](../../crates/computed_style/src/lib.rs)（`ImageUrl`）直接持有 `site::ReferrerPolicy`。
  - 外部 HTTP(S) stylesheet（[crates/dom_api/src/document_loader.rs](../../crates/dom_api/src/document_loader.rs)）不繼承文件 policy：無／無效 `Referrer-Policy` header 解析為 `.effective()`（`strict-origin-when-cross-origin`）；inline `<style>`、`style=""`、CSSOM 與 local scheme（`data:`、`blob:`）保留 `Default` 繼承文件 policy（`data:`/`blob:` stylesheet 的 `Referer` 為 `None`，`about:srcdoc` 沿祖先鏈取值）。machopo 目前無 `@font-face` 與 CSS `@import`，因此實際覆蓋 `background-image: url(...)`。

### 測試

- **單元與整合測試**：
  - `protocol`：`ReferrerPolicy` 解析（大小寫、legacy meta 關鍵字、序列化 round-trip）。
  - `net`：`parse_header`（多值、多 header、未知 token 忽略、空白）、`strip_url`（credentials／fragment／local scheme）、`determine_referrer` 全 8×(same-origin / cross-origin / downgrade / upgrade) 矩陣、4095／4096／4097 bytes 邊界、redirect 單調降級與 `Referrer-Policy` 覆寫、CORS preflight `Referer`、`Vary: Referer`、`Origin: null`。
  - `browser`：`PolicyContainer` 繼承（HTTP header、`about:blank`、`srcdoc`、`data:`、`blob:`、dedicated／shared worker、session history）、`DidUpdateReferrerPolicy`、導覽 referrer 權威取值（含 `srcdoc` 祖先鏈）、惡意 renderer 偽造跨源 `fetch()` referrer 或超長 referrer 觸發 bad message／淨化而不 panic。
  - `dom` / `dom_api` / `dom_js` / `shell`：`Document.referrer`、`<meta name="referrer">` 動態插入／修改／fragment 批次插入（`Node-append-meta-referrer-and-script-from-fragment`）、元素 `referrerpolicy`、`rel="noreferrer"` 清除、module 子孫與 CSS stylesheet referrer。
- **WPT**：
  - 收斂既有已納管 `.ini`（`fetch/api/`、`html/semantics/scripting-1/the-script-element/module/`、`workers/modules/`、`html/browsers/history/the-location-interface/`、`navigating-across-documents/`、`iframe-referrer.html`、`rel-attribute-clearing.html`、`Node-append-meta-referrer-and-script-from-fragment.html`、`the-img-element/relevant-mutations.html`）。
  - 依實測結果與 CI 耗時評估納管 `referrer-policy/generic/`、`referrer-policy/4K*`、`referrer-policy/css-integration/` 與代表性 `referrer-policy/gen/` 測項。
- **Mutation test 與靜態檢查**：
  - 每段執行對應 TOML mutation spec（完成後刪除並記錄於 `progress.md`）；每段完成跑 `sanity.py` 全項、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。

### 分階段

分成三個獨立可驗收、可先行 fast-forward merge 回 `main` 的階段（第 1 段完全不碰 `<meta>` hook，將與 [RFC 0171](../0171-inner-html-tree-building/README.md) 的交集壓到最低）：

1. **第 1 段：核心型別、`net` `Referer` 管線、`PolicyContainer` 繼承、`fetch()` 與 `Document.referrer`**
   - `protocol::network::ReferrerPolicy`、`ResourceRequest`／`TrustedParams`／`ResponseHead` 欄位、`net` referrer 解析與逐 hop 計算（含 4K 規則、redirect 單調降級與 header 覆寫、preflight `Referer`、`Vary: Referer`、`Origin` 規則）。
   - `PolicyContainer::referrer_policy` 與 HTTP(S)／`about:blank`／`srcdoc`／`data:`／`blob:`／worker／session history 繼承。
   - Browser `check_request` 安全檢查與導覽 referrer 權威取值、`CommitNavigation` 傳遞 `referrer`／`referrer_policy`、`Document.referrer`（含 `location`、`window.open`、`about:blank`、`javascript:`、refresh）。
   - `fetch()` 與 worker `fetch()` 接線；收斂 `fetch/api/` 與基礎導覽 `.ini`。
2. **第 2 段：`<meta name="referrer">`、元素 `referrerpolicy` 與 `rel="noreferrer"`**
   - `<meta name="referrer">`（複用 `PRAGMAS_SEEN`，支援 legacy 關鍵字）與 `RendererHostMsg::DidUpdateReferrerPolicy` 同步至 Browser `PolicyContainer`。
   - `<a>`／`<area>`（含 `rel="noreferrer"` 與清除）、`<iframe>`、`<img>`（含 `relevant-mutations` enum 比對）、`<script>`、`<link>` 的 `referrerpolicy` 接線與 `NavigationTiming::no_referrer` 整合。
   - 依情況評估順修 `location.ancestorOrigins` 的 referrer policy masking（或明確列為後續）。
3. **第 3 段：Module Graph、Worker Module、CSS Stylesheet 與收尾**
   - `ModuleHost::fetch` 與 `FetchedModule` 傳遞父 module URL 與回應 `Referrer-Policy`（含 `import()`、`modulepreload`、dedicated／shared worker module）。
   - CSS stylesheet（`<link rel=stylesheet>`、`<style>`）保存回應 `Referrer-Policy` 並傳給背景圖與 `@font-face`。
   - 納管 `referrer-policy/` WPT、收斂剩餘 `module/` 與 `workers/modules/` `.ini`、更新 `docs/limitations.md` 與各 crate `README.md`。

## 缺點

- **Browser／Renderer 跨行程欄位增加**：`ResourceRequest`、`TrustedParams`、`ResponseHead`、`BeginNavigation`、`OpenUrl`、`CreateNewWindow`、`CommitNavigation` 各自增加 1–2 個欄位（其中 `ReferrerPolicy` 為 1-byte enum）。
- **跨源 module／stylesheet 的 referrer 驗證較寬鬆（若採 `2A-1`）**：為支援規範要求的「以跨源父 module／stylesheet URL 作為 referrer」，Browser 不對非 `fetch()` 子資源強制 `referrer` 同源於文件 `origin_lock`（與 Chromium 現行做法一致）。
- **`img-tag` WPT 仍受限於 `<img crossorigin>`**：在圖片 CORS 實作前，`referrer-policy/gen/*/img-tag` 的 canvas readback 仍會因 taint 失敗。

## 理由和其他做法

- **為什麼在 `net` 逐 hop 計算而非 renderer 預先裁切（`1A` vs `1B`）？**：redirect 回應可能攜帶新的 `Referrer-Policy` 且跳轉目標 origin／scheme 會在 network service 內改變；集中在 `net` 只需一份實作，同時自然涵蓋 `Vary: Referer`、preflight `OPTIONS` 與 `ResponseHead::effective_referrer` 單一來源。
- **為什麼將 `<meta name="referrer">` 同步回 Browser（`2A` vs `2B`）？**：Browser 的 `PolicyContainer` 是 `blob:` URL 建立、跨行程導覽、refresh 與 session history 的權威來源，同步一次即可維持單一事實來源（同 Chromium `PolicyContainerHost::SetReferrerPolicy`）。
- **為什麼不把 `<img crossorigin>` 併入本 RFC（`4A`）？**：圖片 CORS 牽涉 `ImageLoader` 的 `RequestMode::Cors`、credentials mode、taint 標記與 `MemoryCache` key 拆分，與 `Referrer-Policy` 屬於正交問題。

## 先例

- **Chromium**：
  - `network::mojom::ReferrerPolicy`（`services/network/public/mojom/referrer_policy.mojom`）集中定義跨行程列舉。
  - `net::URLRequestJob::ComputeReferrerForPolicy`（`net/url_request/url_request_job.cc`）與 `URLRequest::SetReferrer`（含 `kMaxReferrerLength = 4096` 與 redirect 更新）。
  - `content::PolicyContainerHost::SetReferrerPolicy`（`content/browser/renderer_host/policy_container_host.cc`）讓 renderer 的 `<meta name="referrer">` 同步到 Browser 端 `PolicyContainerPolicies`。
  - `blink::SecurityPolicy::GenerateReferrer`（`third_party/blink/renderer/platform/weborigin/security_policy.cc`）與 `Referrer::SanitizeForRequest`。
- **與 Chromium 刻意不同的地方**：
  - 第 1 hop 與 redirect 統一於 `net` 計算（Chromium 在 Blink 也會先做一次 `GenerateReferrer`、network service 於 redirect 與安全檢查再算一次），減少重複程式碼。

## 已決定的事項

1. **2026-12-08 — `1A`（`ReferrerPolicy` 型別與 `Referer` 計算位置）**：在 `protocol::network` 定義 1-byte `Copy` `ReferrerPolicy` enum，並於 `net` 集中解析 `Referrer-Policy` HTTP header 與逐 hop 計算 `Referer`（含 4096-byte 降 origin、redirect 單調降級與 header 覆寫、CORS preflight `Referer`、`Vary: Referer`），透過 `ResponseHead::effective_referrer` 作為 `Document.referrer` 單一來源（對照 Chromium `network::mojom::ReferrerPolicy` 與 `URLRequestJob::ComputeReferrerForPolicy`）。不選 `1B`（renderer 預先算第 1 hop、`net` 只處理 redirect），避免演算法拆兩份造成漂移與重複驗證。
2. **2026-12-08 — `2A-1`（Browser 安全邊界與 `<meta name="referrer">` 同步）**：導覽 referrer URL 由 Browser 權威從 `FrameTree` 取出（`srcdoc` 沿 parent 找非 `srcdoc` 祖先）；`<meta name="referrer">` 以 `RendererHostMsg::DidUpdateReferrerPolicy` 同步至 Browser `PolicyContainer`（對照 Chromium `PolicyContainerHost::SetReferrerPolicy`）；subresource 對 `fetch()`（`RequestDestination::Empty`）強制 `referrer` 同源於 `origin_lock`，對 module／stylesheet 等子資源比照 Chromium `SanitizeForRequest` 驗 scheme（`http:`／`https:`）與 `MAX_REFERRER_URL` 並剝除 credentials／fragment。不選 `2A-2`（全部 subresource 一刀切強制同源，會破壞跨源 module／CSS stylesheet 的規範行為與 WPT）或 `2B`（不同步 `<meta name="referrer">` 至 Browser，會破壞 `PolicyContainer` 與 `blob:` 繼承的單一來源）。
3. **2026-12-08 — `3A`（RFC 範圍與分階段粒度）**：單一 RFC 分 3 個可獨立 fast-forward merge 回 `main` 的階段（第 1 段核心／`net`／`PolicyContainer`／`fetch()`／`Document.referrer`；第 2 段 `<meta name="referrer">` 與元素 `referrerpolicy`／`rel="noreferrer"`；第 3 段 module graph／worker module／CSS stylesheet），兼顧與 [RFC 0171](../0171-inner-html-tree-building/README.md) 隔離與完整收斂既有 WPT。不選 `3B`（只做第 1 段、其餘另開 RFC）。
4. **2026-12-08 — `4A`（CSS stylesheet referrer 與 `<img crossorigin>`）**：第 3 段納入 CSS stylesheet URL 與回應 `Referrer-Policy`（複用既有 `LoadInitiator::Stylesheet`），`<img crossorigin>` 留在獨立 RFC（避免混入 `ImageLoader` CORS 與 `MemoryCache` key 拆分）。不選 `4B`（連 CSS stylesheet 也延後）。
5. **2026-12-08 — 第 3 段 `4B`（`ReferrerPolicy` 下移至 `site`）**：將 `ReferrerPolicy` 從 `protocol::network` 移至 `site`（`crates/site/src/referrer_policy.rs`，加上 `serde`；`computed_style`、`css`、`protocol` 依賴 `site`），`protocol::network` 與 `dom` 直接 `pub use site::ReferrerPolicy`。消除 `dom` 鏡像列舉、`dom_api` 雙向轉換函式與 `css`／`computed_style` 的 `u8` 編碼，同時保持 `base` 零依賴與瀏覽器無關的定位（`ui`、`viz_platform` 依賴不變）。不選維持 `u8` 編碼、僅放 `computed_style` 或另建新 crate。
6. **2026-12-08 — 第 3 段 `1A`（本次不納管 `referrer-policy/` WPT）**：僅收斂既有已納管 `.ini`，不將 `referrer-policy/` 加入 `tests/wpt/include.txt`，實測結果記於 `progress.md`（`4K*` 失敗全為缺少 XHR 與 `<img crossorigin>`，`css-integration/` 全依賴 XHR，`generic/` 多為缺少 XHR／`<img crossorigin>`／`Refresh`／`document.open()`／`javascript:`／表單送出／HTTP `Connection` header），避免新增大量因缺其他 API 而寫的預期失敗 `.ini` 與 ~50 秒 CI 耗時。不選納管 `4K*` 整目錄或零碎單檔。
7. **2026-12-08 — 第 3 段 `2A`（延後 2 項 `referrer-policy/generic/` 既有邊界）**：初始 `about:blank` iframe／popup 未裁切的 `document.referrer` 與 `about:srcdoc` `history.back()` 重用舊 `PolicyContainer` 快照留待後續處理（記於 `docs/limitations.md` 與下方「之後的可能」），避免擴大動到初始 `about:blank` 建立與 history traversal；另將 `FrameTree::referrer_url` 對 opaque origin（如 sandboxed `srcdoc` iframe）回傳 `None` 作為隱私漏洞修正併入第 3 段。
8. **2026-12-08 — 第 3 段 `3A`（補齊巢狀 dedicated worker 與 classic `<script referrerpolicy>` 動態 `import()`）**：將 `referrer_policy` 補入 `WorkerGlobalParams`（使巢狀 dedicated module worker 的 static import 正確繼承父 worker 的 `Referrer-Policy` header）與 `ClassicScript`（經 `bindings::script_options_with_referrer` 讓 classic `<script referrerpolicy>` 的 inline／external `import()` 套用元素政策，對齊 Chromium `GlobalScopeCreationParams` 與 `ClassicScript::FetchOptions`）。不選留作已知缺口。

## 待決定

無。

## 之後的可能

- `<img crossorigin>` CORS 載入與 `MemoryCache` key 拆分（解鎖 `referrer-policy/gen/*/img-tag` 與 `4K*` 圖片測項）。
- `XMLHttpRequest` 就緒後重新評估整目錄納管 `referrer-policy/{4K,4K-1,4K+1,generic,css-integration}/`。
- 初始 `about:blank` iframe／popup 的 `document.referrer` 依 HTML 設為建立者文件的未裁切完整 URL（不受 `Referrer-Policy` 裁切）。
- `about:srcdoc` 透過 `history.back()` 返回時重用 session history entry 保存的 `PolicyContainer` 快照，而非重繼承父文件當前的 `Referrer-Policy`。
- 日後新增 `location.ancestorOrigins` 時依 `Referrer-Policy` 套用 masking；新增 `BroadcastChannel` 後收斂 `rel-attribute-clearing.html.ini`。
- CSS `@font-face` 與 `@import` 實作時直接沿用 `css::UrlContext::referrer_policy`。
- DevTools `Network.requestWillBeSentExtraInfo`（在 Network 面板顯示 `net` 端附上的 `Referer`、`Origin`、`Cookie`、`Sec-Fetch-*`）。
- 表單送出 RFC 接上 `<form rel="noreferrer">` 與導覽 referrer。
- 若需更嚴格防範 compromised renderer 偽造跨源 module／stylesheet `Referer`，於 Browser `LoaderParams` 記錄該 loader 實際載入過的 stylesheet／module URL 清單再比對。

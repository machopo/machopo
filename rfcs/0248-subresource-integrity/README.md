# RFC 0248：Subresource Integrity（SRI）

- 開始日期：2026-12-19
- 狀態：✅ 已完成：2026-12-19（已決定的事項第 1 到 5 條；兩階段全數完成於 macOS Apple Silicon）
- 進度：[`progress.md`](progress.md)
- 路線圖：RFC 0237 的 I（`../0237-csp-and-web-security-roadmap/roadmap.md`）
- 細節：[`details.md`](details.md)（現有的接點、規範演算法與邊角、Chromium 對照、WPT 盤點）

## 摘要

實作 W3C Subresource Integrity（SRI）的雜湊驗證（`sha256`、`sha384`、`sha512`），讓外部 `<script>`（classic、module、wasm）、`<link rel="stylesheet">`、`<link rel="modulepreload">` 與 `fetch()`（Window、DedicatedWorker、SharedWorker）的 `integrity` 屬性真正生效，並補上 RFC 0243 留給這份的 CSP 外部 script SRI hash 放行（`script-src`／`script-src-elem`／`default-src` 與 `'strict-dynamic'`）。

全部驗證放在 renderer 內完成，**不改動 `protocol`、`browser` 或 `net`**（零新 IPC、零 `legacy_unbounded`、零新外部 crate、零 `unsafe`、`dom_wasm` WIT 零擴張，已決定的事項第 1 條）；在 `site` 新增 `site::sri` 模組，與 `site::csp` 共用 `HashAlgorithm`、`Hash` 與 base64／base64url 解碼設定，實際雜湊由 `dom`／`dom_api` 透過既有 `webcrypto::digest`（AWS-LC）計算（第 2 條）；CSP 外部 SRI hash 放行僅套用於 `script-src-elem`（第 3 條）；無已識別演算法的 `integrity` 直接放行，並以 `<link>` 閒置位元補齊 `explicitly_enabled` 讓 `alternate stylesheet` 測試全過（第 4 條）；帶已識別 SRI hash 的 `fetch()` 設 `stream_response = false`，複用既有 `BodyCollector` 於 renderer IO thread 收齊 body 後驗證。分兩階段實作（第 5 條），做完時 RFC 0237 路線圖的 M3 達成（F 的 RFC 0240 已完成）。

## 動機

### 現況與問題

完整盤點見 `details.md` 的「現有的接點」：

- **`integrity` 目前只有 reflection 與欄位儲存**：`<script integrity>`、`<link integrity>`、`RequestInit.integrity` 與 `Request.integrity` 都已實作 reflection 與讀取，但載入與回應處理完全不讀也不驗它，CDN 資源遭竄改時照樣執行或套用。
- **CSP 外部 script 的 SRI hash 放行尚未接上**：RFC 0243 已把 inline 的 hash 驗證接進 `site::csp`，但外部 `<script src="…" integrity="sha256-…">` 仍無法靠 CSP 的 hash source（或搭配 `'strict-dynamic'`）放行；`tests/wpt/metadata/content-security-policy/` 裡有四份既有的 SRI hash 測試因此失敗。
- **既有的 module 與 `fetch()` 測試受阻**：`html/semantics/scripting-1/the-script-element/module/integrity.html`、`preload/modulepreload.html`、`preload/modulepreload-sri.html` 與 `fetch/api/basic/integrity.sub.any.js` 都在等待 SRI。

### 目標

1. 依 W3C SRI 規範解析 `integrity` metadata（空白切 token、略過 `?` 後選項、ASCII 不分大小寫比對 `sha256-`／`sha384-`／`sha512-`、支援標準 base64 與 base64url 含省略 padding、忽略未知演算法與格式錯誤 token），選取**最強演算法**集合，比對解壓縮（`Content-Encoding` 還原）後、字元解碼前的原始回應位元組。
2. 強制執行 CORS-same-origin 資格檢查：跨源 `no-cors`（`opaque`）回應一律無法通過有效的 SRI 驗證，防止透過 hash 側通道探測跨源資源內容。
3. 涵蓋四類載入入口：
   - 外部 `<script>`（classic 的 parser-blocking／`defer`／`async`／動態插入、external module 根模組、wasm component script）；inline `<script>` 忽略 `integrity`，prepare 之後改動 `integrity` 屬性不影響進行中的載入。
   - `<link rel="stylesheet">`（含 `alternate stylesheet` 經 `disabled = false` 啟用者、shadow tree 內的 stylesheet）。
   - `<link rel="modulepreload">`（驗證失敗不汙染 module map，後續無 `integrity` 的 `<script type="module">` 可重新抓取成功）。
   - `fetch()`（Window、DedicatedWorker、SharedWorker），驗證失敗以 `TypeError("Failed to fetch")` reject promise，並正確處理 `opaque`、`opaque-redirect`、`null-body` 狀態與 `keepalive` 配額釋放。
4. 補上 CSP3 §6.7.2.1 外部 script（`script-src-elem`／`script-src`／`default-src`，含 `'strict-dynamic'` 與轉址每跳）以 `integrity` hash 放行。
5. 驗證失敗時在文件／worker 的 console 輸出 Chromium 風格的安全性錯誤訊息。

### 既有的限制與更新結果

已完成 `docs/limitations.md` 更新：

- 「Script」：移除 `<script>` 不管 `integrity` 之限制。
- 「DOM 和 HTML」：移除 `<link>` `integrity` 只有 reflection 與 `fetch()` 無 SRI 之敘述，改記為現行 SRI 支援範圍與 `fetch()` 有效 SRI 改採非串流整份緩衝驗證。
- 「隔離」：於 CSP 條目 `script-src-elem` 補上外部 script SRI hash 放行，並新增獨立 SRI 條目記錄支援範圍與不在範圍內草案。

### 不在範圍內

- **簽章式 SRI**（`ed25519-…`、`Accept-Signature` header、`subresource-integrity/signatures/tentative/`）：RFC 0237 路線圖已明定不做。
- **`Integrity-Policy`／`Integrity-Policy-Report-Only` 標頭**（`subresource-integrity/integrity-policy/`）與 **`Unencoded-Digest` 標頭**（`subresource-integrity/unencoded-digest/tentative/`）：分別屬獨立的新草案，非 classic SRI。
- **`<link rel="preload">`**（`preload/subresource-integrity*.html`）：machopo 尚未實作 `rel="preload"`。
- **Import map 的 `integrity` 欄位**（`import-maps/*integrity*.html`）：machopo 尚未實作 import map（註：`preload/modulepreload-sri-importmap.html` 僅測 modulepreload SRI 失敗不汙染 module map，未依賴 import map 解析，隨本 RFC 一併通過並移除 `.ini`）。
- **CSS `url(...)` 的 `integrity(...)` 修飾子**（`css/css-values/urls/integrity/`）：CSS Values 5 草案，machopo 未實作。
- **JSON／CSS／text module 的 SRI**（`html/semantics/scripting-1/the-script-element/{css,json,text}-module/integrity.html`）：machopo 僅支援 JavaScript module。

## 設計概要

做完之後，從網頁作者的角度：

```html
<script src="https://cdn.example/lib.js"
        integrity="sha384-…"
        crossorigin="anonymous"></script>
<link rel="stylesheet" href="https://cdn.example/app.css"
      integrity="sha256-… sha512-…"
      crossorigin="anonymous">
<link rel="modulepreload" href="/app.mjs" integrity="sha384-…">
```

- 內容符合最強演算法的任一 hash 且為同源或 CORS 允許（非 `opaque`）時正常執行／套用並觸發 `load`；不符或缺少 `crossorigin` 造成 `opaque` 回應時阻擋載入、於 console 印出錯誤、觸發 `error` 事件（`<script>` 不執行、`<link>` 不套用規則、`modulepreload` 不進 module map）。
- 同時提供 `sha256-… sha512-…` 時只以較強的 `sha512` 集合為準；未知演算法（例如 `foo666-…`）與格式錯誤 token 忽略；全為未知／錯誤或空字串時視為無限制直接放行。
- `fetch(url, { integrity: "sha384-…" })` 在收齊回應 body 並驗過雜湊後才 resolve `Response`；驗不過、或 `mode: "no-cors"` 收到 `opaque` 回應時直接以 `TypeError` reject。
- CSP 設 `script-src 'sha256-…'`（即使含 `'strict-dynamic'`、未列 host）時，帶相同 `integrity="sha256-…"` 的外部 `<script>` 獲准送出，收齊後再由 SRI 驗證內容確實與該 hash 相符。

從之後改程式的人的角度：

- 解析、最強演算法篩選與比對規則集中在 `site::sri`（純資料、無 crypto 依賴、無 panic）；實際雜湊透過 `webcrypto::digest` 計算。
- 每個支援 SRI 的載入在啟動請求時快照 `integrity` 字串，在回應收齊的單一檢查點（`dom_api::subresource` 或 `dom_api::fetch::did_receive_response`）呼叫共用驗證輔助函式。

## 詳細設計

完整接點盤點與規範／Chromium 對照見 `details.md`。

### 1. 共用解析與比對（`site::sri`）

- 將 `crates/site/src/csp.rs` 現有的 `HashAlgorithm`（`Sha256 < Sha384 < Sha512`，已衍生 `Ord`）、`Hash`、`is_base64`、`HASH_ENGINE` 與 `strip_prefix_ignore_case` 抽至 `crates/site/src/` 共用處（`site::sri`，並於 `site::csp` 維持 `pub use` re-export，外部零破壞）。
- 在 `crates/site/src/` 實作 `sri` 模組（`crates/site/src/sri.rs`，開啟與 `csp.rs` 相同的非測試無 panic clippy lint）：
  - `parse_metadata(raw: &str) -> Vec<Hash>`：
    1. 依 ASCII 空白切 token。
    2. 每個 token 在第一個 `?` 處切開（忽略 `?` 後選項）。
    3. 以 ASCII 不分大小寫比對 `sha256-`、`sha384-`、`sha512-` 前綴（不含 `sha-256-`，符合 W3C SRI §3.1 ABNF）。
    4. 檢查前綴後的 digest 字串符合 `is_base64`（非空、最多兩個尾端 `=`、其餘皆為 base64／base64url 字元；不合法字元如 `.`、`%` 或中間 `=` 直接忽略該 token）。
    5. 以 `HASH_ENGINE`（相容標準 base64、base64url 與省略 padding）解碼為位元組；若符合語法但長度 `len % 4 == 1` 無法解碼，仍保留一筆帶空 `Vec::new()` digest 的 `Hash`（因真實 SHA-256／384／512 永遠為 32／48／64 bytes，空 digest 必不命中，避免如 `sha256-a` 被誤當成「無 metadata」而放行）。
  - `strongest_algorithm(metadata: &[Hash]) -> Option<HashAlgorithm>`：回傳 `metadata` 中最大的 `HashAlgorithm`（`Sha512 > Sha384 > Sha256`）。
  - `verify_digest(metadata: &[Hash], algorithm: HashAlgorithm, actual_digest: &[u8]) -> bool`：比對 `metadata` 中演算法等於 `algorithm` 的項目是否有任一 `digest == actual_digest`。
  - `IntegrityFailure`（`Ineligible`／`Mismatch { algorithm, actual_base64 }`）與 Chromium 風格的錯誤訊息格式化函式，供 console 輸出。

### 2. `<script>`、`<link rel="stylesheet">` 與 `<link rel="modulepreload">`

- **快照 `integrity`**：
  - `dom::ScriptRequest` 與 `dom::SentScript` 新增 `pub integrity: String`（預設空字串）。
  - `dom_api/src/script.rs`：`prepare_with` 與 `prepare_wasm_script` 在 prepare 當下快照 `<script>` 的 `integrity` 屬性（inline `<script>` 不套用）；`ModuleStart` 新增 `pub integrity: String`，僅供根模組 fetch 使用。
  - `dom/src/link_sheet.rs`：`SentSheet` 新增 `pub integrity: String`；`dom_api/src/link_style.rs` 在送出請求當下快照 `<link>` 的 `integrity` 屬性。
  - `dom_js/src/modules.rs`：`preload` 快照 `<link rel="modulepreload">` 的 `integrity` 屬性；`dom_api/src/module.rs::Modulator` 僅對根模組（`fetch_tree_with_referrer` 的第一次 `fetch_single`）傳遞 `integrity`，靜態 `import` 後代與動態 `import()` 一律傳空字串（符合 HTML descendant script fetch options；`bindings::ReferrerFetchOptions` 不需更動）。
  - 檢查 `dom/src/script.rs::link_attribute_changed`：依 HTML §4.6.6.11 確認 `integrity` 屬性變更對 `modulepreload` 的處理。
- **收齊後驗證（`crates/dom_api/src/subresource.rs` 與 `document_loader.rs`）**：
  - 抽出共用函式 `verify_integrity(bytes: &[u8], opaque: bool, integrity: &str) -> Result<(), IntegrityFailure>`（同時供 `fetch()` 複用）與 `check_subresource_integrity(response: &SubresourceResponse<'_>, integrity: &str) -> Result<(), String>`：
    1. 若 `integrity.is_empty()` 直接 `Ok(())`（熱路徑零配置）。
    2. 呼叫 `site::sri::parse_metadata(integrity)`；若為空集合（全為未知演算法或格式錯誤）直接 `Ok(())`。
    3. 若 `response.opaque` 回傳 `Err(IntegrityFailure::Ineligible)`。
    4. 取 `strongest_algorithm`，用 `webcrypto::digest` 對 `response.body`（已還原 `Content-Encoding`、尚未字元解碼的原始位元組）算一次雜湊並比對；不合則回傳 `Err(IntegrityFailure::Mismatch { .. })`。
  - `script_loaded`、`module_loaded`、`wasm_loaded`、`stylesheet_text` 各自接收 `integrity: &str`，在 status 與 MIME 檢查後呼叫 `check_subresource_integrity`（驗證失敗時由 `document_loader` 記錄 `ConsoleNote { source: ConsoleSource::Security, level: ConsoleLevel::Error, .. }` 並回傳 `None`，走既有失敗路徑觸發 `error`、記 `note_load_failed`、解除 render／script blocking、移出 module map）。
- **`<link rel="alternate stylesheet" disabled>` 啟用**：
  - 依 HTML §4.2.4，`<link>` 借用 `Node::flags` 上對 `<link>` 閒置的 `NON_BLOCKING` 位元（`LINK_EXPLICITLY_ENABLED`，不增大 `Node` 56 B），當 `HTMLLinkElement.disabled` IDL setter 被設為 `false` 時置位（移除 `disabled` 屬性後於 `style::sheets::of_preferred_set` 放行該 alternate stylesheet），使 `subresource-integrity/subresource-integrity.html` 最後兩支 `alternate stylesheet` 測試通過。

### 3. CSP 外部 script SRI hash 放行

- `site::csp::FetchMetadata` 新增 `pub integrity: Vec<Hash>`（預設空 `Vec`，無 `integrity` 時零配置）。
- `prepare_with`／`prepare_wasm_script`／`dom_js/src/modules.rs::preload` 建立 `FetchMetadata` 時填入 `site::sri::parse_metadata(&integrity)`；動態 `import()` 與後代模組之 `FetchMetadata.integrity` 維持空 `Vec`（不繼承根元素的 `integrity`）。
- `crates/site/src/csp.rs` 的 `refusal_of_request`：對 `Directive::ScriptSrcElem`，若 `!metadata.integrity.is_empty() && metadata.integrity.iter().all(|h| list.hashes().contains(h))`，直接回傳 `None`（允許請求），位置在 `allows_nonce` 之後、`'strict-dynamic'` 與 `allows_url` 之前（涵蓋初始請求與 `SentScript` 保存的每次轉址檢查）。

### 4. `fetch()` 的 SRI（Window、DedicatedWorker、SharedWorker）

- `dom::FetchRequest` 新增 `pub integrity: String`（由 `dom_api/src/fetch.rs::start` 從 `RequestData.integrity` 填入；`send_beacon` 與 `XMLHttpRequest` 填 `String::new()`）。
- `dom::FetchRecord` 保存 `integrity`（透過 `LocalExternal<Cell<Option<Box<str>>>>`，無 `integrity` 時不配置）。
- `crates/renderer/src/loader.rs` 的 `fetch_streams_response` 與 `fetch_resource_request`：
  - `fetch_streams_response` 僅在 `!request.is_beacon && !site::sri::has_valid_metadata(&request.integrity)` 時為 `true`，並指派給 `resource.stream_response`。
  - 修正 `crates/renderer/src/render_thread/documents.rs` 的 `start_fetch` 中 `request_urls.sent_by_sink` 硬編碼 `true` 為傳入 `resource.stream_response`，並在 `crates/renderer/src/worker_thread.rs` 的 `WorkerFetch` 保存 `streaming` 旗標（同步修正 `refuse_fetch`、`worker_redirect_received` 與 `worker_load_failure`，使 `destination` 保持 `Empty` 而失敗通知依 `streaming` 送出 `ResourceResponse` 而非 `ResourceComplete`）。
  - 當 `stream_response == false` 時，Browser 端既有的 `fetch_for_renderer` 會送出 `ResourceResponseHead { collect: true }`，由 renderer IO thread 的 `BodyCollector` 收齊（守 1 GiB `BODY_LIMIT`），完成後投遞 `ResourceResponse` 至 main thread 或 worker thread，呼叫 `engine.fetch_response(id, fetched_response(&result))`。
- `crates/dom_api/src/fetch.rs` 的 `did_receive_response`：
  - 若 `FetchRecord` 攜帶非空已解析 SRI metadata：
    - 遇 `response.tainting == ResponseTainting::Opaque`、或 `redirect == RequestRedirect::Manual && is_redirect_status(response.status)`（`OpaqueRedirect`）、或 `is_null_body_status(response.status)`（如 `204`／`205`／`304`），視為驗證失敗。
    - 否則對 `FetchedResponseBody::Inline(bytes)` 呼叫共用驗證函式計算最強演算法雜湊並比對；失敗時寫入 console 安全性錯誤（Window 或 Worker）、釋放 `keepalive` 配額並以 `failed_to_fetch()`（`TypeError`）reject promise。
    - HTTP 4xx／5xx 回應若有 body 且通過雜湊檢查，仍依 Fetch 規範正常 resolve `Response`。

### 測試

- **單元測試（`crates/site`）**：`site::sri` 解析（空字串、三種演算法、大小寫不敏感、標準 base64／base64url、省略 padding、非法字元如 `.`／`%`／中間 `=`、長度 `len % 4 == 1`、未知演算法、各種 malformed token、`?` 選項）、最強演算法選取、多 hash 同強度任一命中、錯誤訊息格式；`site::csp::violations_of_request` 對外部 script 單一／多個／含未知演算法／部分符合／搭配 `'strict-dynamic'`／轉址的 SRI hash 放行。
- **整合測試（`crates/dom_api`、`crates/dom_js`、`crates/renderer`、`crates/shell`）**：
  - classic `<script>`（parser-blocking／defer／async／動態插入／inline 忽略／prepare 後修改 `integrity` 快照／opaque 拒絕）、module `<script>`（根模組驗、靜態後代不繼承根 `integrity`、失敗不執行後代）、wasm component script、`<link rel="stylesheet">`（標準／quirks／alternate 啟用／shadow tree／opaque 拒絕）、`<link rel="modulepreload">`（失敗不汙染 module map）。
  - `fetch()`（Window／DedicatedWorker／SharedWorker）：成功／失敗／opaque／opaque-redirect／204 null-body／404 帶合法 body／未知演算法維持串流／`keepalive` 配額回收／`AbortSignal` 取消。
  - `shell` 端對端驗證 DevTools Console 收到 SRI 失敗錯誤訊息。
- **WPT**：
  - 新增納管：`subresource-integrity/subresource-integrity.html`（零 `.ini` 全通過）。
  - 既有收斂並移除 `.ini`：`fetch/api/basic/integrity.sub.any.js`、`html/semantics/scripting-1/the-script-element/module/integrity.html`、`preload/modulepreload-sri.html`、`preload/modulepreload-sri-importmap.html`、`content-security-policy/script-src/script-src-sri_hash.sub.html`、`content-security-policy/default-src/default-src-sri_hash.sub.html`、`content-security-policy/script-src/script-src-strict_dynamic_hashes.html`、`content-security-policy/script-src/script-src-report-only-policy-works-with-external-hash-policy.html`；並移除 `preload/modulepreload.html.ini` 的兩項 SRI 預期。
- **情境與示範**：`about:demo`（`resources/demo.html` 的 `#sri-demo`）與 `tests/scenarios/subresource-integrity.txt`（含 `tests/scenarios/pages/subresource-integrity.html`、`sri-script.js`、`sri-style.css`）。
- **Mutation test**：每階段完成時對改動的核心邏輯跑 `test.py mutate`。

### 分階段

已決定的事項第 5 條：

1. **第 1 階段 — 核心 SRI（`site::sri`）、`<script>`／`<link rel="stylesheet">`／`<link rel="modulepreload">` 與 CSP 外部 script hash 放行**：實作 `site::sri` 與共用 hash 型別、所有元素載入入口的 SRI 驗證與 console 錯誤、`<link>` `explicitly_enabled`、CSP `script-src-elem` 外部 SRI hash 放行；納管 `subresource-integrity/subresource-integrity.html` 並收斂既有 CSP／module／modulepreload `.ini`；完成第 1 階段單元／整合測試與 mutation test。
2. **第 2 階段 — `fetch()` 的 SRI、端對端示範與收尾**：打通 Window／DedicatedWorker／SharedWorker 的 `fetch()` SRI（含 `stream_response = false` 複用 `BodyCollector` 與 `sent_by_sink`／`refuse_fetch` 修正）、清光 `fetch/api/basic/integrity.sub.any.js.ini`、補齊 `shell` DevTools 測試、`about:demo` 與情境測試、完成第 2 階段 mutation test 與 `docs/`／路線圖收尾（M3 達成）。

## 缺點

- **帶有效 `integrity` 的 `fetch()` 退回整份收齊（非串流）**：這是 Fetch 規範本身的要求（必須驗證完整 body 才能 resolve `Response`）；大檔案會在記憶體中留存完整 body（受既有 1 GiB `BODY_LIMIT` 保護）。
- **雜湊計算在 main thread／worker thread 收齊後同步執行**（第 1 條）：一般數百 KiB JS／CSS 以 AWS-LC 硬體加速僅需不到 1 ms，對常見網頁無感；但數十 MiB 以上且帶 `integrity` 的大檔會在驗證瞬間短暫佔用該 thread，且 `no-cors` 跨源大檔不會在收到 `ResponseHead` 時提早斷線。
- **`FetchMetadata` 增加 `Vec<Hash>` 欄位**：無 `integrity` 時為空 `Vec`（零堆積配置），但每個 `FetchMetadata` 值多 24 bytes（僅存在於進行中或排隊的 script／sheet 載入紀錄，不進 `Node`）。

## 理由和其他做法

- **為什麼不改 `protocol` 移去 Browser 驗（第 1 條不選 `1C`）**：classic SRI 不影響 HTTP 請求標頭或網路路由，三家瀏覽器（Chromium／Firefox／WebKit）都在 content／renderer process 驗；留在 renderer 避免增加跨行程不可信輸入與 Browser 端 CPU 負擔。
- **為什麼先不在 `BodyCollector` 邊收邊算（第 1 條不選 `1B`）**：`BodyCollector` 與 DOM 狀態解耦，也不涵蓋 `blob:`／`data:` 直接回 `ResourceResponse` 的路徑；採 `1A` 可讓所有載入走單一驗證點且完全不擴張 `webcrypto` streaming API，未來若實測遇到超大 SRI 資源瓶頸仍可無痛下推至 IO thread。
- **為什麼不在本 RFC 做 `signatures/`、`Integrity-Policy`、`Unencoded-Digest`**：這三項皆屬獨立的較新草案，依賴額外的 HTTP 標頭（`Accept-Signature`、`Signature`、`Signature-Input`、`Unencoded-Digest`、`Integrity-Policy`）與 Ed25519／Reporting 擴充，規模與風險獨立於 classic SRI。

## 先例

- **Chromium**：Blink 的 `third_party/blink/renderer/platform/loader/subresource_integrity.cc`（`SubresourceIntegrity::ParseAttribute`、`CheckSubresourceIntegrity`、`CheckSubresourceIntegrityImpl`）在 renderer 端收齊回應後以 BoringSSL 計算最強演算法雜湊並比對；空有效 metadata 直接通過；`opaque` 回應拒絕；失敗時寫入 console 錯誤；CSP 端 `third_party/blink/renderer/core/frame/csp/csp_directive_list.cc` 僅對 `script-src-elem` 以全部已解析 SRI hash 匹配 source list 放行。**照做**（已決定的事項第 1 到 4 條）。
- **Firefox／WebKit**：同樣在 content／WebContent process 驗證 classic SRI，並依 W3C SRI 與 Fetch 規範在 `fetch()` 收到完整 body 後驗證。

## 已決定的事項

2026-12-19，使用者決定（全採 `1A`–`5A`）。

1. **驗證全放在 renderer、`protocol`／`browser`／`net` 零改動，帶已識別 SRI hash 的 `fetch()` 設 `stream_response = false` 複用 `BodyCollector`（`1A`）**：元素載入於 `dom_api::subresource` 收齊後呼叫 `webcrypto::digest` 同步驗證，`fetch()` 經既有 IO thread `BodyCollector` 收齊後於 `did_receive_response` 驗證。理由：零 IPC 擴張與零 `legacy_unbounded`，單一驗證入口，與 Chromium（Blink `SubresourceIntegrity`）一致，無 `integrity` 零成本。不選 `1B`（`BodyCollector` 邊收邊算）：需擴充 `webcrypto` 串流雜湊 API 與雙路徑處理 `blob:`／`data:`。不選 `1C`（Browser 端驗證）：偏離三家分工並增加 Browser 不可信輸入與 CPU 負擔。
2. **在 `crates/site` 新增獨立模組 `site::sri`，與 `site::csp` 共用 `HashAlgorithm`、`Hash` 與 base64／base64url 解碼常數（`2A`）**：`site` 維持不依賴 crypto，只負責解析與 digest 比對（`site::csp` re-export 既有型別）。理由：延續 RFC 0243 第 2 條不把 AWS-LC 拉進 `site` 的原則，職責與 `site::sandbox`／`site::reporting`／`site::mime` 對齊，並供 `site::csp` 直接解析外部 SRI。不選 `2B`（併入 `csp.rs`）：`csp.rs` 已逾 2,400 行且 SRI 獨立於 CSP。不選 `2C`（放 `dom_api`）：重複維護解析且 `site::csp` 無法共用。
3. **納入 CSP 外部 script 的 SRI hash 放行，且僅對 `script-src-elem` 生效（`3A`）**：當 `integrity` 解析出非空 hash 集合且全部皆在治理 directive 的 hash 來源清單時放行（早於 `'strict-dynamic'` 與 host 檢查，含轉址每跳）。理由：對齊 CSP3 §6.7.2.1 與 Chromium `CSPDirectiveListAllowFromSource`，一次清掉四份既有失敗的 CSP SRI WPT `.ini`。不選 `3B`（同時對 `style-src-elem` 開放）：超出規範與現行 Chromium 行為。不選 `3C`（留作後續）：CSP 路線圖留尾。
4. **先解析 `integrity`，空有效 metadata（全未知演算法或格式錯誤）直接放行；WPT 僅納管 `subresource-integrity/subresource-integrity.html`，並以 `<link>` 閒置位元補齊 HTML `explicitly_enabled`（`4A`）**：符合 W3C SRI §3.3.3 前向相容與 Blink `CheckSubresourceIntegrityImpl` 空集合早退，`fetch()` 遇未知演算法維持串流；`signatures/`、`integrity-policy/`、`unencoded-digest/` 不納入；補齊 `<link>` `explicitly_enabled`（借用 `NON_BLOCKING` 位元，零記憶體膨脹）使主 WPT 零 `.ini` 全過。不選 `4B`（字面依 Fetch §4.3 強制非空字串檢 null body 且不修 `alternate stylesheet`）：破壞未來演算法前向相容且主 WPT 留非 SRI 失敗。
5. **分兩階段實作（`5A`）**：第 1 階段實作 `site::sri`、元素載入（`<script>`／`<link rel="stylesheet">`／`<link rel="modulepreload">`）與 CSP 外部 script hash 放行；第 2 階段實作 `fetch()` SRI（Window／DedicatedWorker／SharedWorker）、`about:demo`／情境與收尾。不選 `5B`（單階段）：一次跨七個 crate，審核與 mutation 範圍過大。

## 待決定

無（已決定的事項第 1 到 5 條）。

## 之後的可能

- `Integrity-Policy`／`Integrity-Policy-Report-Only` HTTP 標頭（可接在既有的 Reporting API 上）。
- `Unencoded-Digest` HTTP 標頭（RFC 9530）。
- 簽章式 SRI（`ed25519-…`、`Accept-Signature`）。
- `<link rel="preload">` 與 import map 的 `integrity` 支援（等那兩項功能實作後接入同一套 `site::sri` 驗證）。
- 若日後量測發現超大 SRI 資源在 main thread 同步算雜湊造成明顯卡頓，再將雜湊計算下推至 `BodyCollector`（IO thread）增量執行。

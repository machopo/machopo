# RFC 0243：CSP 的 inline 和 `eval`

- 開始日期：2026-12-19
- 狀態：✅ 已完成：2026-12-19（已決定的事項第 1 到 16 條；四段都完成）
- 進度：[`progress.md`](progress.md)
- 路線圖：RFC 0237 的 P3（`../0237-csp-and-web-security-roadmap/roadmap.md`）
- 細節：[`details.md`](details.md)（現有的接點、規範的演算法、Chromium 的做法和讀了哪些檔案、V8 的 API、WPT）

## 摘要

RFC 0239 做完時，一份文件的 CSP 擋得住外部的 script、stylesheet 和連線，擋不住寫在頁面裡的：inline 的 `<script>` 和 `<style>`、事件屬性、`style` 屬性、`javascript:` URL、`eval`。這份把它們接上：`'unsafe-inline'`、nonce、hash（sha256／384／512）、`'strict-dynamic'`、`'unsafe-hashes'` 對 inline 的檢查，`script-src-attr`、`style-src-attr`，`'unsafe-eval'` 和 `'wasm-unsafe-eval'`（V8 的兩個 callback 和字串的 timer），`nonce` 的 IDL 屬性和隱藏，以及 `base-uri`。做完時路線圖的 M1 達成（P1、P2 已經完成）。

全部在 renderer 查（RFC 0237 的第 3 條）：這些只有它看得到。違規走 RFC 0242 接好的那條回報的路：`ReportingObserver`、`report-to`、`report-uri` 不用另外接，這份把它們要的欄位（`inline`／`eval`、`sample`、來源位置）填上。

## 動機

RFC 0237 的「動機」。RFC 0239 留下的狀態：`script-src 'self'` 擋得住別的 origin 的 `<script src>`，但注入的 `<script>alert(1)</script>`、`<img onerror=…>`、`<a href="javascript:…">` 和 `eval` 照樣跑：靠 CSP 擋 XSS 的網站在 machopo 上還是少一層。

目標：

1. inline 的 `<script>`（classic 和 module）和 `<style>` 照 `script-src-elem`、`style-src-elem` 查：`'unsafe-inline'`、nonce、hash、`'strict-dynamic'`。
2. 事件屬性照 `script-src-attr`、`style` 屬性照 `style-src-attr`、`javascript:` URL 照 `script-src-elem` 查；hash 要有 `'unsafe-hashes'` 才算。
3. `eval`、`new Function`、字串的 `setTimeout`／`setInterval` 沒有 `'unsafe-eval'` 時不准；`WebAssembly` 的編譯沒有 `'unsafe-eval'` 或 `'wasm-unsafe-eval'` 時不准。文件和 worker 都算。
4. `nonce` 是元素的內部 slot（`HTMLOrSVGElement.nonce`），header 送來的 policy 在時把 content attribute 清掉；有 dangling markup 跡象的元素的 nonce 不算。
5. `<base href>` 照 `base-uri` 查。
6. inline 的違規發在元素上（不在文件裡的發在 document），`blockedURI` 是 `inline`、`eval`、`wasm-eval`，有 `'report-sample'` 時帶 `sample`；送出去的報告（`ReportingObserver` 的 `CSPViolationReportBody`、`report-to`、`report-uri` 的 `script-sample`）帶同樣的值。

**不在範圍內**：

- 用 `integrity` 的 hash 放行外部 script（SRI，路線圖的 I）；`sandbox`（P4）；`report-hash`（`'report-sha256'` 這幾個關鍵字；RFC 0242 列為實驗性的、沒有做）。
- Trusted Types（`'trusted-types-eval'`、`require-trusted-types-for`）；Chromium 在 flag 後面的 `script-src-v2` 和 `eval` 的 hash；speculation rules（machopo 沒有）。
- CSSOM 的字串入口（`cssText`、`insertRule`、`replace`）照 `'unsafe-eval'` 擋（已決定第 3 條：不擋）。

要解決的 `docs/limitations.md` 裡的限制：「隔離」的「CSP 只查文件和 worker 的子資源、worker 的腳本、導覽和 `frame-ancestors`」那一條的最後一句「還不執行的」，刪掉 inline 的 script 和 style、事件屬性、`javascript:` URL、hash、`'unsafe-hashes'`、`eval`、nonce 的隱藏（剩 `sandbox`）；它底下「classic script 裡的 `import()` 帶的 nonce」那個子項跟著 nonce 改成內部 slot 重看一次。

## 設計概要

做完之後：

```
Content-Security-Policy: script-src 'nonce-abc' 'strict-dynamic'; style-src 'self' 'sha256-…'; base-uri 'none'
```

- `<script nonce="abc">…</script>` 跑，它用 `document.createElement("script")` 插入的也跑；沒有 nonce 的 `<script>…</script>` 不跑。
- `<button onclick="…">`、`<a href="javascript:…">` 不跑。
- `<style>` 的內容的 hash 合那個 `sha256-…` 才套用；`<div style="…">` 不套用（`el.style.color = "red"` 照樣可以：那是 script 做的，不是 markup）。
- `eval("…")`、`new Function("…")` 丟 `EvalError`，`setTimeout("…")` 不排、回傳 0；`WebAssembly.compile()` 丟 `CompileError`。
- `<base href="https://evil.example/">` 不算。
- `document.querySelector("script").getAttribute("nonce")` 是空字串，`.nonce` 是 `"abc"`。
- 每一個違規：console 一則訊息，元素（或 document）上一個 `securitypolicyviolation`，`blockedURI` 是 `inline`／`eval`／`wasm-eval`；policy 有 `report-to` 或 `report-uri` 時送一份報告。

從改程式的人的角度：

- 新增一個會執行 markup 裡的字串的地方時，在它要執行（或套用）之前問一次「這個元素、這種 inline、這段文字」；規則在 `site::csp`，和請求的那張表放在一起。

## 詳細設計

### inline 的檢查

`site::csp` 多一個型別 `InlineType`（CSP3 的 type；Blink 的 `ContentSecurityPolicy::InlineType`）和一個函式 `violations_of_inline`，和 `violations_of_request` 同一個形狀：

| inline 的種類 | directive（之後的 fallback 照 CSP3 的鏈） | nonce | hash |
| --- | --- | --- | --- |
| `<script>` 的內容（classic、module） | `script-src-elem` | 算 | 算 |
| 事件屬性 | `script-src-attr` | 不算 | 要 `'unsafe-hashes'` |
| `javascript:` URL | `script-src-elem` | 不算 | 要 `'unsafe-hashes'`，hash 的是整個 URL（含 `javascript:`） |
| `<style>` 的內容 | `style-src-elem` | 算 | 算 |
| `style` 屬性 | `style-src-attr` | 不算 | 要 `'unsafe-hashes'` |

一份 policy 准不准（CSP3 的「Does element match source list for type and source?」，`details.md` 的「規範」）：

1. `'unsafe-inline'` 在、而且清單裡沒有任何 nonce 和 hash（script 的三種還要沒有 `'strict-dynamic'`）：准。
2. `<script>`、`<style>` 的元素的 nonce 合清單的：准。元素有 dangling markup 的跡象時 nonce 不算（下面「nonce」）。
3. `'strict-dynamic'` 在、是 `<script>`、不是 parser 插入的：准。
4. 內容的 hash 合清單的（屬性和 `javascript:` 要 `'unsafe-hashes'`）：准。
5. 其他：不准。

- **hash**（已決定第 2 條）：內容照 UTF-8 算 sha256／384／512，在 `dom` 用 `webcrypto` 的 digest 算（renderer 已經連著的 AWS-LC），`site::csp` 只吃算好的 digest 比對。`site::csp` 說得出一份 policy 清單對這種 inline 用到哪幾種演算法（Blink 的 `hash_algorithms_used_`），`dom` 只算那幾種；沒有 policy 列 hash 的文件一次都不算。`webcrypto` 現在的 digest 只有 `execute(CryptoOp::Digest)` 這個入口（給背景 thread 用、吃擁有的 `Vec`），加一個吃 slice 的同步函式；hash 在 main thread 當場算（Blink 也是）。
- **`dom` 的入口**：`Cx::csp_allows_inline(at, type, element, text)`，在 `crates/dom/src/csp.rs`，和 `csp_allows_request` 並排；沒有 policy 的文件一次判斷就過。它算需要的 digest，連同元素的 nonce、是不是 parser 插入的、nonceable 一起交給 `site::csp::violations_of_inline`。

### 每一種 inline 在哪裡查

現有的接點在 `details.md` 的「現有的接點」。

- **`<script>`**：`dom_api` 的 `prepare_script`，在決定是 inline 之後、交出 `Prepared::Inline` 或排 inline module 之前（HTML 的「prepare the script element」；Blink 的 `ScriptLoader::PrepareScript`）。被擋的什麼都不發生（不發 `error`），元素照樣記成 already started。
- **`<style>`**：sheet 是用到時才做的（`dom` 的 `owner_sheet`），而且同一份文件裡文字一樣的 `<style>` 共用內容。查在規範的「update a style block」的時候（已決定第 5 條）：連進文件、連著時子節點或 `type` 變了、parser 做完它的 children；parser 還沒做完的不查。結果記在元素上，`owner_sheet` 只看結果，所以檢查在共用的快取之前（RFC 0238 第 6 條的規則：先於幾份東西共用的）。被擋的沒有 sheet（`sheet` 是 `null`），每被擋一次就在元素上排一個 `error`（2026-12-19 做第 1 段時改：原本寫不發，因為規範在這條路上沒有；但 Chromium 發，WPT 的 `style-src-error-event-fires`、`style-src-inline-style-nonce-blocked-error-event` 等的就是它）。准的照舊不發 `load`（machopo 的 `<style>` 本來就不發，不在這份）。`type` 不是 CSS 的不查（規範先看 `type`；Chromium 不論 `type` 都查）。parser 做的 `<style>` 只在文件已經有 policy 時等它的文字收完，等的時候沒有 sheet（Chromium 一律等；沒有 policy 的頁面照舊，行為不變）。`textContent` 換掉文字是「先拿掉、再放進」兩次子節點的變動，各查一次（DOM 的 replace all；Chromium 對只有一個文字子節點的改成直接改 data，只查一次）。
- **事件屬性**：屬性被設定時查（parser、`setAttribute`；`dom` 的 `handler_attribute_changed`），被擋的不設 handler、舊的留著（HTML 的 attribute change steps；Chromium 的 `ShouldBlockInlineScriptAttributeSet`）。設定時沒查到的（複製來的、在沒有視窗的文件裡設的）第一次編譯時查（`dom_js` 的 `compile_event_handler`；Chromium 的 `GetCompiledHandler`），被擋的當成 null（已決定第 8 條）。違規不帶來源位置（Chromium 傳 `BelowRangePosition`，WPT 的 `targeting-for-inline-handler-in-markup.html` 要行號 0）；script 設的帶正在跑的 script 的位置。編譯時才查到的在查到的當下補上位置（觸發事件的 script 的），不等之後的 listener 跑的 script。
- **`style` 屬性**：屬性被設定時查（parser、`setAttribute`），複製節點時不查（WPT 的 `inline-style-allowed-while-cloning-objects`；Chromium 的 `kByCloning`）；被擋的屬性照樣在，元素沒有任何 inline 的宣告，之前的也不留（已決定第 9 條），記在元素上，`inline_style` 看到就不解析。`el.style` 的 CSSOM 寫回屬性不查，寫回之後被擋的記號清掉。parser 設的帶文件的 URL 和 parser 的行（Chromium 用 parser 當時的位置）。
- **`javascript:` URL**：查兩次（已決定第 10 條）。導覽開始時，在排進被導覽的文件的 task 之前，查發起導覽的文件的 policy，違規發在發起的文件，被導覽的是它裡面的 iframe 時發在那個 iframe 上（Chromium 的 `FrameLoader::AllowRequestForThisFrame` 呼叫 origin window 的 `AllowInlineJavascriptUrl`，元素是 `DeprecatedLocalOwner()`）；`dom_api` 的 `run_javascript_urls` 執行每一個之前，再查被導覽的文件自己的 policy，違規發在它那裡（Chromium 的 `CheckAndGetJavascriptUrl`）。兩次都對 percent-decode 過、含 `javascript:` 的整個 URL（Chromium 的 `DecodeUrlEscapeSequences`）。iframe 的 `src` 是 `javascript:` 時發起的是 iframe 的文件。`window.open` 和 `target=_blank` 的新視窗的只查 opener 的：machopo 把新視窗的 `javascript:` 交給 Browser 載入，本來就不跑（2026-12-19 做第 2 段時發現，記在 `docs/limitations.md`，不在這份）。
- **`eval` 和 wasm**：下面。
- **`<base>`**：`<base>` 連上、拿掉或 `href` 改了的當下（`crates/dom/src/base.rs` 的 `base_changed`），文件的 policy 有 `base-uri` 時，馬上拿第一個有 `href` 的 `<base>` 解析出來的 URL 問 `base-uri`，結果記在文件上；之後算 base URL 時，記著被擋的用 fallback 的 base URL（Blink 的 `Document::ProcessBaseElement`；已決定第 15 條）。沒有 `base-uri` 的文件照原本的懶算法。之後才加的 policy 不回頭查已經在的 `<base>`。被擋的 `<base>` 每查一次報一次（Chromium 也是）。違規發在 document 上，沒有元素，`blockedURI` 是整個 URL（去掉 fragment 和帳號密碼），位置是 parser 的行或正在跑的 script 的位置。`base-uri` 沒有 fallback。草稿寫 base URL 重算時查（2026-12-19 第 4 段開始時改：那樣違規的時機看誰先要 base URL，之後加的 `<meta>` 會擋到已經在的 `<base>`）。

### nonce

- `nonce` 是元素的內部 slot（HTML 的 `[[CryptographicNonce]]`）：content attribute 設定時跟著設，`el.nonce` 讀寫 slot。RFC 0239 讀 content attribute 的三處（`dom_api` 的 `script.rs`、`link_style.rs`，`dom_js` 的 `modules.rs`）改成讀 slot。slot 放在元素的 rare data（`NodeRareData` 底下一個小的物件），大部分元素沒有 nonce，不讓每個元素變大。
- **隱藏**：元素連進有視窗的文件、而且文件有 header 送來的 policy 時，content attribute 改成空字串，slot 不變（三家一致；`<meta>` 的 policy 不隱藏）。複製時 slot 跟著複製。parser 把第二個 `<html>`、`<body>` 開始標籤的屬性併進已有的元素時也隱藏（2026-12-19 做第 1 段時加：規範只在連上時隱藏，但 dangling markup 讓 `<body` 吞掉後面 script 的 nonce 時，元素早就連上了；Chromium 的 `MergeAttributesFromTokenIntoElement` 併完呼叫 `HideNonce()`，WPT 的 `nonce-hiding/dangling-html-or-body.html` 要它）。有 policy 的文件一定有視窗（policy 只設在 frame 的文件上），所以實作不另外問視窗。
- **nonceable**：元素的 token 有重複的屬性、或 script 元素的任何屬性的名字或值含 `<script`、`<style`、`<link`（不分大小寫）時，它的 nonce 不算（CSP3 的「Is element nonceable?」，擋 dangling markup 把別人的 nonce 吃進來；屬性的檢查規範只對 script 做）。html5ever 的 token 已經有 `had_duplicate_attributes`，`crates/html/src/parser.rs` 把它記到元素上，不用改 fork。外部 script 的 nonce（RFC 0239）也照這個。規範的第一步「沒有 `nonce` 屬性就不算」照 Chromium 不做：它看的是 slot（`IsNonceableElement` 的 `nonce().IsNull()`），script 用 `el.nonce = …` 設的、沒有屬性的也算。

### `eval` 和 wasm

- V8 的兩個 callback 裝在 isolate 上（`bindings`，照 `set_shared_array_buffer_check` 的寫法）：`ModifyCodeGenerationFromStrings` 和 `AllowWasmCodeGeneration`。callback 從 context 找到它的 realm 的 execution context（文件的視窗或 worker 的 global），問它的 policy（`dom_js`）。
- 一個 realm 的 policy 裡有任何一份（含 report-only）不准 `eval` 時，把它的 context 的「准許從字串產生程式」關掉，V8 才會問 callback；callback 裡 enforce 的擋、report-only 的只報（Chromium 的 `ApplyPolicySideEffectsToDelegate` 的註解寫的做法；已決定第 11 條）。policy 變了（commit 到沿用的視窗、`<meta>`、繼承）都經過 `dom` 的 `set_document_content_security_policies`：`dom` 記下不准與否變了的文件，engine 在那個 DOM 操作結束時重算它的視窗的 context 的開關（沒有不准的就打開；`dom_api` 的 `update_elements` 的開頭和結尾，所以同一個操作裡 script 的步驟跑的 script 和 iframe 的步驟做的 `about:blank` 都照新的；parser 的 `<meta>` 在它之後第一次跑 script 之前：parser 的 `<script>` 跑之前、custom element 的建構子之前的 microtask checkpoint、task 結束的 checkpoint 都先回報 DOM 的位元）；context 建立時照當時的 policy 設，worker 的 policy 在它的 global 建立之前就給了。草稿寫「兩個 setter」、「記下 execution context」，做的時候 `<meta>` 也經過同一個 setter，記文件就夠（2026-12-19 做第 3 段時改）。wasm 的 callback V8 每次編譯都問，不用開關。
- 字串的 `setTimeout`／`setInterval`：在呼叫時查（Blink 的 `DOMTimer::setTimeout` 的 `IsAllowed`），被擋的不排、回傳 0（WPT 的 `eval-scripts-setTimeout-blocked`）。字串在執行時用 `Script::compile` 編，V8 不問 callback，所以只有呼叫時這一次。呼叫時記下正在跑的 script 的 fetch 的選項（V8 的 `GetCurrentHostDefinedOptions` 裡的 base URL、credentials、referrer policy、nonce），放在 timer 的引數那一格（字串的 timer 不用引數），執行時用它們編、parser metadata 是 not-parser-inserted，裡面的 `import()` 就照那個 script 的 base URL 解析、帶它的 nonce 和 credentials（HTML 的 timer initialization steps；已決定第 14 條）。草稿寫帶那個 script 的 parser metadata，規範是 not-parser-inserted（2026-12-19 做第 3 段時改）。
- 問的是 `script-src`（沒有就 `default-src`），不看 `script-src-elem`／`-attr`；違規的 effective directive 是 `script-src`。
- 釘住的 rusty_v8 有這兩個 callback 和 `Context::set_allow_generation_from_strings`，沒有 `SetErrorMessageForCodeGenerationFromStrings`（`details.md` 的「V8 的 API」）：`EvalError`、`CompileError` 的字用 V8 預設的，不改 fork（已決定第 12 條）。console 的那一則照 Chrome 的字；Chrome 只在 report-only 和不丟例外（字串的 timer）時印，因為丟例外時例外的字就是它，machopo 的例外是 V8 的字，所以丟例外時也印（2026-12-19 第 3 段開始時讀 `ReportEvalViolation` 定的）。
- machopo 自己的 wasm component script（wasmtime 跑的）不查 `'wasm-unsafe-eval'`（已決定第 13 條）。

### 違規

- `site::csp::Violation` 的 `blocked_url` 改成「被擋的是什麼」：URL、`inline`、`eval`、`wasm-eval`；多一個 `sample`（有 `'report-sample'` 時內容的前 40 個字元）。`report_to`、`report_uris`（RFC 0242 加的）照現有的三個做違規的函式從 policy 填。
- 事件的目標：inline 的是那個元素，它的 shadow-including root 不是那份文件時改成 document（CSP3 的「Report a violation」）；`eval` 的是 document 或 worker 的 global。事件冒泡、composed（已有）。
- console 的字照 Chromium 現在的（`details.md` 的「Chromium 的做法」：`Executing inline script violates the following Content Security Policy directive '…'. Either the 'unsafe-inline' keyword, a hash ('sha256-…'), or a nonce ('nonce-...') is required to enable inline execution.`）。
- `sourceFile`、`lineNumber`、`columnNumber`（已決定第 6 條）：parser 做的 `<script>`、`<style>`、`style` 屬性、`<base>` 填文件的 URL、parser 記的行、列 1（Blink 傳 `context_url` 和 `context_position`；html5ever 不給列）。script 做的元素、script 設的屬性、script 發起的 `javascript:`、`<base>` 和 `eval` 的填正在跑的 script 的 URL、行、列（Blink 的 `CaptureSourceLocationForReporting` 也是先拿 stack，拿不到才用元素的位置）：`eval` 的在 callback 裡從 stack 拿；`dom` 裡查到的，事件的 task 先排、值先不做，engine 在那個操作結束時補上位置再做值和報告，沒等到的（不是 script 做的）由 task 做、沒有位置。`eval` 出來的程式碼裡做的沒有位置（V8 不給 `eval` 的程式網址）。
- **報告**（RFC 0242 做好的，`details.md` 的「回報的路」）：`report_csp_violation` 從事件的值做出 `CspViolationReportFields`，交給 `ReportingObserver`，policy 有 `report-to` 或 `report-uri` 時排一份網路的報告。這份不改這條路，只讓事件的值不再是空的：`blocked_uri` 是 `inline`／`eval`／`wasm-eval`，`sample`、`source_file`、行和列有值，報告就跟著有。要一起看的有兩處：
  - **網路報告的去重**：鍵是文件的 URL、被擋的 URL、effective directive、policy 的原文、disposition 和來源位置，沒有 `sample`。inline 的違規被擋的都是 `inline`，沒有來源位置的話同一份文件裡不同的 inline script 只送得出第一份報告。所以來源位置在這份不是可有可無的，鍵也加 `sample`（已決定第 7 條）。
  - **Browser 查到的違規**（`WireCspViolation`）只有 URL 的，這份不動。

### 測試

- `site`：inline 的表的每一列、五條規則、digest 對三種演算法和 base64url 的來源的比對、用到哪幾種演算法、console 的字。
- `webcrypto`：同步的 digest（已有的 NIST 向量）。
- `dom`、`dom_js`：每一種 inline 被擋時沒有執行（或套用）、hash 算的是 UTF-8 的內容（WPT 的 `script-src/hash-always-converted-to-utf-8/`）、沒有 hash 的 policy 不算 digest、事件的目標和欄位、report-only；nonce 的 slot、隱藏、nonceable；`eval`、`new Function`、timer、`WebAssembly`，文件和 worker；`<base>`。
- `html`：重複屬性的標記。
- `bindings`：callback 的單元測試；新的 `unsafe` 照 `crates/bindings/soundness.md` 更新。
- `shell` 的端到端：console 的訊息；inline 的違規的報告送到 `report-uri`、`report-to` 的端點，帶 `inline` 和 `script-sample`。
- WPT：`content-security-policy/` 的 `script-src/`、`style-src/`、`script-src-attr-elem/`（已經收了，預期失敗的重看）和新收的 `style-src-attr-elem/`、`unsafe-eval/`、`unsafe-hashes/`、`wasm-unsafe-eval/`、`nonce-hiding/`、`base-uri/`；RFC 0238、0239 收的目錄裡因為 inline 而預期失敗的重看；RFC 0242 收的 `reporting/`、`reporting-api/` 裡等 inline、nonce、`eval` 的重看（`report-clips-sample`、`report-only-unsafe-eval`、`report-multiple-violations-02`、`report-uri-effective-directive`、`report-uri-from-child-frame`、`report-uri-scheme-relative`、`link-preload-report-only-nonce`）。
- 每一段：mutation test。驗收、mutation test 和 WPT 的結果在 `progress.md`。不排效能量測（`blink-perf` 和 Speedometer 只在有人要求時量）：沒有 policy 的文件在每個入口先看清單是空的就回去，不算 digest、不碰 nonce（2026-12-19 做第 1 段時改：原本寫每段用 `blink-perf` 量，和專案量測的規則不合）。

### 分階段

已決定第 1 條。

1. **inline 的 `<script>` 和 `<style>`**：`site::csp` 的 inline 檢查和 hash、`dom` 的入口、違規的新欄位（`inline`、元素、`sample`）；`nonce` 的 slot、nonceable、隱藏。
2. **屬性和 `javascript:`**：事件屬性（`script-src-attr`）、`style` 屬性（`style-src-attr`）、`javascript:` URL、`'unsafe-hashes'`。
3. **`eval` 和 wasm**：V8 的兩個 callback、字串的 timer，文件和 worker。
4. **`base-uri`；收 WPT；收尾**（M1 達成）。

## 缺點

- 有 policy 列 hash 的文件，每個 inline 的 script 和 style 多算一到三次 SHA-2。
- 算（`dom`）和比（`site`）分在兩個 crate：`site` 的測試要自己帶 digest，SRI 到時在 renderer 這一側再呼叫一次同一個 digest。
- 有不准 `eval` 的 policy（含 report-only）的 realm，每次 `eval` 多一次 callback。
- `bindings` 多一處 `unsafe`（wasm 的 callback 是 `extern "C"`；`eval` 的那個 rusty_v8 已經包成安全的函式）。
- `<style>` 的檢查結果記在元素上，多一個狀態要跟著文字和 nonce 的改變失效。

## 理由和其他做法

定了的在「已決定的事項」，還沒定的選項在「待決定」。

- **不做的話**：M1 達不到；`script-src` 看起來有作用、其實 inline 照跑（RFC 0239 的「缺點」）。
- **在 Browser 查**：做不到，這些都不過 process 的邊界（RFC 0237 的第 3 條）。

## 先例

`details.md` 的「Chromium 的做法」（2026-12-19 由 agent 從 `main` 讀的，標了哪些是逐字讀到的）。Firefox 和 WebKit 這份沒有另外讀，RFC 0237 的 `details.md` 有三家共同的部分（inline 和 `eval` 都在 content process；nonce 只在 header 的 policy 時隱藏）。

- **一個函式吃種類、元素、內容、nonce**：Blink 的 `ContentSecurityPolicy::AllowInline`；每份 policy 先比 hash，再走 nonce、`'strict-dynamic'`、`'unsafe-inline'`。**照做**。
- **`eval`**：context 關掉、由 callback 放行，report-only 也一樣；文件和 worker 同一組 callback。**照做**。
- **事件屬性設定時查，沒查到的編譯時查**（Chromium）：設定時的檢查以前只在編譯時（`GetCompiledHandler`），後來加在設定屬性時（`CheckCSPOnInlineScriptAttributeSet`，2026-12-19 讀的時候是 `stable`），編譯時的那一個留著。**照做**（已決定第 8 條）。草稿原本寫「Blink 只在編譯時查」，是照舊的讀法。
- **字串的 timer 在呼叫時查**：`scheduled_action.cc` 沒有讀到（404），依據是 WPT。

## 已決定的事項

沿用的：RFC 0237 的第 3 條（inline 和 `eval` 的檢查在 renderer）；RFC 0238 的第 6 條（查在各文件共用的東西之前）、第 7 條（inline 的違規發在元素上）、第 8 條（DevTools 的出口只有 console）；RFC 0239 的第 1 條（外部 script 和 stylesheet 的 nonce 和 `'strict-dynamic'` 已經做了，這份把 `nonce` 改成讀內部的 slot）。

2026-12-19，使用者決定。

1. **分四段，順序是 inline 的 `<script>` 和 `<style>`、屬性和 `javascript:`、`eval` 和 wasm、`base-uri` 和收尾**（「分階段」）。每一段做完 `main` 上的行為都是完整的一塊；inline 的檢查、hash 和違規的新欄位在第 1 段定形，第 2 段只加種類。
   - 不選「`eval` 先做」：它和 inline 互不相依、範圍最小，但 M1 最明顯的缺口是 inline；違規的新欄位（`inline`、`eval`、`sample`）也要先照 inline 定形。
   - 不選「併成三段（第 1、2 段合一）」：一段同時動 `<script>`、`<style>`、事件屬性、`style` 屬性、`javascript:` 五個出發點和 nonce 的 slot，審核和 mutation test 的範圍大。

2. **hash 在 `dom` 用 `webcrypto` 的 digest 算，`site::csp` 只比算好的 digest**。
   - 為什麼：不新增任何依賴。renderer 已經連著 AWS-LC（`dom`、`dom_api`、`dom_js`、`renderer` 透過 `webcrypto`，`crypto.subtle` 用的同一套），Browser 這一側也有（`net` 的 TLS）；inline 的檢查只在 renderer，hash 本來就只會在 `dom` 這一側被呼叫。`site` 是 `protocol`、`css`、`computed_style` 也依賴的底層 crate，維持不帶 crypto。和 Chromium 用同一套實作（Blink 的 `ComputeDigest` 走 BoringSSL，AWS-LC 是它的 fork）。
   - 不選「`sha2` 放 `site::csp`」：算和比在同一個函式、測試好寫，但同一個 process 裡 SHA-2 有兩套實作，而 workspace 選 aws-lc-rs 的理由就是不要重複的 crypto stack。
   - 不選「aws-lc-rs 放 `site`」：算和比在一起、也是同一套實作，但 `site` 和依賴它的每個 crate 單獨編或測時都要先編 AWS-LC。
   - 更正：草稿原本寫 aws-lc-rs「會多拉一個 C 的函式庫」，不對：兩個 process 的 binary 本來就都連著它。

3. **CSSOM 的字串入口不擋**：`cssText`、`insertRule`、`replace`、`replaceSync`、`el.style` 的改動都不問 CSP。
   - 為什麼：CSP3 的 `style-src` 寫這些演算法「gated on `'unsafe-eval'`」，但同一節自己註明還沒有說清楚、CSSOM 沒有 hook 可以接；WPT 的 `style-src/style-src-inline-style-with-csstext.html` 要 `style-src 'self'` 之下設 `cssText` 生效、而且沒有違規。Chromium 這一點沒有讀到原始碼，依據是 WPT。
   - 不選「照規範的字面擋」：那個 WPT 會失敗，用 CSSOM 的網站在有 `style-src` 的頁面上壞掉。

4. **等 RFC 0242 的 CSP 回報 merge 回 `main` 之後才開始實作**。條件已經成立：RFC 0242 三個階段都在 `main` 上（`97dd0ec6`，2026-12-19），這份的設計照它進去之後的程式改過（「違規」的「報告」）。
   - 為什麼：兩份都改 `site::csp::Violation` 和 `report_csp_violation`；等它進去，這份只要在定形的型別上加欄位，不用兩邊協調誰先 merge、誰 rebase。
   - 不選「同時做，後 merge 的 rebase」：重疊只有那兩處，但兩條線要同時顧著同一個型別。
   - 等的結果：這份不用接回報的路，範圍小了一塊；多了一件要定的事（網路報告的去重對 inline 的違規夠不夠，「待決定」的第 1 段）。

第 1 段開始時，2026-12-19，使用者決定（依據在 `details.md` 的「第 1 段開始時讀的」和「第 1 段的接點」）。

5. **`<style>` 當場查**：連進文件、連著時子節點或 `type` 變了、parser 做完它的 children（接 html5ever 的 `TreeSink::pop`）時查，結果記在元素上，`owner_sheet` 只看結果。
   - 為什麼：規範的「update a style block」和 Chromium（`StyleElement::CreateSheetOrModule`，從 `InsertedInto`、`ChildrenChanged`、`FinishParsingChildren` 來）都是這樣；違規的時間固定，hash 對的是完整的文字。沒有 policy 的文件只多一次判斷。
   - 不選「`owner_sheet` 第一次做 sheet 時查」：只改一處，但違規的時間跟著 style 什麼時候算；parser 還在餵文字時 style 一算，sheet 和 hash 對的都是半截的文字，會擋錯。

6. **來源位置這一段只做 parser 的**：parser 做的 `<script>`、`<style>` 的違規填文件的 URL、parser 記的行、列 1；script 做的元素沒有位置。正在跑的 script 的位置第 3 段和 `eval` 一起做。
   - 為什麼：parser 的行已經記著（`<script>` 的給 V8、`<style>` 的給 DevTools），這一段的範圍不變大；`eval` 的違規一定要正在跑的 script 的位置，到時一條路給兩種用。
   - 不選「這一段就接正在跑的 script 的位置」：和 Chromium 一樣完整，但 `dom` 現在問不到，要在這一段多開一條到 `dom_js` 的路。
   - 不選「都不填」：inline 的違規在網路報告上會併成一筆（第 7 條）。
   - 已知的差別：WPT 的 `securitypolicyviolation/blockeduri-inline.html` 要列是 9，維持預期失敗；html5ever 不給列。

7. **網路報告去重的鍵加 `sample`**。
   - 為什麼：Chromium 的鍵是整份報告的字串（`ShouldSendViolationReport`），`script-sample` 在裡面；它有、這裡沒有的其他欄位（`referrer`、`status-code`）在一份文件裡不變。
   - 不選「不加」：沒有位置的 inline 違規（script 做的元素）不管內容是什麼都只送第一份。

第 2 段開始時，2026-12-19，使用者決定（依據在 `details.md` 的「第 2 段開始時讀的」）。

8. **事件屬性在設定時查，設定時沒查到的第一次編譯時查**：parser 和 `setAttribute` 設的當場查，被擋的不設 handler；複製來的和在沒有視窗的文件裡設的（`DOMParser`、`<template>` 的內容），第一次要編譯時照它當時的文件的 policy 查。
   - 為什麼：規範（HTML 的 attribute change steps）和 Chromium 現在都在設定時查；WPT 的 `securitypolicyviolation/targeting-for-inline-handler-*` 要它（parser 做的 `onclick` 沒有被點也要有違規、違規在搬到別的文件之前就排了）。Chromium 編譯時的檢查還在，擋的是設定時沒有 policy 可問的那些：`<template>` 或 `DOMParser` 裡寫的 `onerror` 被搬進頁面之後，只靠設定時查會照跑。
   - 不選「只在設定時查」（規範）：上面那條路繞得過 CSP。
   - 不選「只在編譯時查」（Chromium 以前、WebKit）：WPT 的 `targeting-for-inline-handler-*` 失敗，違規的時間跟著事件什麼時候發。

9. **被擋的 `style` 屬性一條宣告都不套用**，之前的（`el.style` 設的、hash 對得上的舊值）也不留（Firefox 的 `nsStyledElement::ParseStyleAttribute`）。
   - 為什麼：machopo 的 `style` 屬性是用到時才解析的，被擋只要在元素上記一下；規範寫的是這個值裡的規則不套用，元素的宣告就是屬性的值解析出來的。
   - 不選「留著之前的」（Chromium 的 `StyleAttributeChanged`：被擋就不呼叫 `SetInlineStyleFromString`）：換掉屬性之前要先把舊的值解析好存著，多一個要跟著失效的狀態。兩者只在先有准的宣告、再設一個被擋的值時不同，WPT 沒有測。

10. **`javascript:` URL 查發起導覽的文件和被導覽的文件的 policy，發起的先查**。
   - 為什麼：Chromium（導覽開始時查 origin window 的，執行時再查自己的）和 Firefox 都這樣（WPT 的 `navigation/to-javascript-parent-initiated-check-csp-order.html` 的註解）；WPT 的 `navigation/to-javascript-parent-initiated-*` 三份兩邊都測，也要發起的先查。
   - 不選「只查發起的」（CSP3 的 4.2.4 用導覽的 policy container）：`to-javascript-parent-initiated-child-csp.html` 的子頁 `script-src 'none'` 的幾項失敗。
   - 不選「只查被導覽的」：父頁的 policy 擋不住它導覽子頁到 `javascript:`，`to-javascript-parent-initiated-parent-csp.html` 失敗。

第 3 段開始時，2026-12-19，使用者決定（依據在 `details.md` 的「第 3 段開始時讀的」）。

11. **只有 policy 不准 `eval` 的 context 關掉從字串產生程式**，V8 只在那裡問 callback（Chromium 的 `ScriptController::SetEvalForWorld`）；policy 變了時重算。
   - 為什麼：沒有這種 policy 的頁面（大部分）的 `eval` 一點成本都沒有；Chromium 這樣做。policy 變的路最後都經過 `dom` 的 setter，記下來、在那個 DOM 操作結束時重算就跟得上（草稿寫兩個 setter、在跑 script 之前重算，做的時候 `<meta>` 也經過同一個 setter，操作結束時重算就在下一個 script 之前；2026-12-19 做第 3 段時改）。
   - 不選「每個 context 都關、callback 每次看當下的 policy」：程式最少、永遠是最新的，但每個頁面的每次 `eval`、`new Function` 都多一次 Rust 的 callback，而且在 V8 的 eval 快取之前（估計每次 0.1 到 0.3 µs，沒有量）。

12. **`EvalError`、`CompileError` 的字用 V8 預設的**，不改 rusty_v8 的 fork；console 的那一則照 Chrome 的字。
   - 為什麼：WPT 只看例外的型別。要和 Chrome 一樣得包 `SetErrorMessageForCodeGenerationFromStrings` 和 `SetErrorMessageForWasmCodeGeneration`，它們在 `binding.cc`，編在預先建好的 V8 library 裡：要 fork 的 CI 重建 V8、發新的 release。
   - 不選「改 fork」：成本是一次 V8 的建置和 release，換到的是例外的字。

13. **machopo 的 wasm component script（wasmtime 跑的）不查 `'wasm-unsafe-eval'`**。
   - 為什麼：它是照 `script-src-elem` 抓來的外部 script，不是字串變成的程式；Chromium 沒有這種東西，規範的 `'wasm-unsafe-eval'` 管的是 `WebAssembly` 的 JS API。
   - 不選「和 `WebAssembly.compile` 一樣擋」：只准 `'self'` 的頁面連自己的 component 都跑不了，還得另外寫 `'wasm-unsafe-eval'`。

14. **字串的 timer 帶呼叫它的 script 的 host-defined options 編譯**，裡面的 `import()` 帶那個 script 的 nonce（HTML 的 timer initialization steps）。
   - 為什麼：規範要的；釘住的 rusty_v8 已經有 `get_current_host_defined_options`，不改 fork；字串的 timer 不用參數，options 放在參數的位置，不多佔空間。`code-cache-nonce.html` 的第二、三個 frame 一起查，查不出來就記成限制。
   - 查的結果（2026-12-19 做第 3 段時）：`string-compilation-nonce-*` 和 `-base-url-*` 的 `setTimeout` 那項通過。`code-cache-nonce.html` 和 `code-cache-base-url.html` 的原因是 V8 的 compilation cache：eval 的 cache 的鍵是原始碼和外層的函式，不含呼叫者的 host-defined options，第二個 frame 的 `new Function` 拿到第一個編的函式、帶著第一個的選項；`MACHOPO_V8_FLAGS=--no-compilation-cache` 時兩份都通過。要修得改 V8（鍵加上選項）或關掉 cache，記成限制（`docs/limitations.md` 的「Script」）。Chrome 的 `code-cache-nonce.html` 的第三項也失敗。
   - 不選「和 Chromium 一樣不帶」（`ScheduledAction::Execute` 用預設的 `ScriptFetchOptions`，有 TODO crbug.com/1133238）：WPT 的 `string-compilation-nonce-*` 失敗，只准 nonce 的 `script-src` 擋掉字串 timer 裡的 `import()`。

第 4 段開始時，2026-12-19，使用者決定（依據在 `details.md` 的「第 4 段開始時讀的」）。

15. **`base-uri` 在 `<base>` 連上、拿掉或 `href` 改了的當下查**，結果記在文件上，之後算 base URL 照它（被擋的用 fallback）；只有 policy 有 `base-uri` 的文件這樣做。之後才加的 policy 不回頭查。
   - 為什麼：Chromium 的 `ProcessBaseElement` 在這三個時刻馬上跑、加 policy 時不重跑，HTML 的「set the frozen base URL」也在這些時刻；沒有 `base-uri` 的文件（幾乎全部）照原本的懶算法，不多花時間。
   - 不選「算 base URL 時才查」：改最少，但違規的時機看誰先要 base URL；`<meta>` 加在 `<base>` 之後、第一次要之前的話會擋到它（和 Chromium、HTML 不同）；`about:blank`、srcdoc 的文件每次要都重算，同一個違規會一直報，要另外去重。

16. **V8 的 compilation cache 造成的 `code-cache-*` 失敗這份不處理**，留在「之後的可能」。
   - 為什麼：要修得改 V8（cache 的鍵加上呼叫者的選項，要 fork 的 CI 重建 V8）或關掉 cache（每個頁面的 `eval`、`new Function` 變慢，要量）；兩份測試都是同樣原始碼的 `new Function` 在不同 frame 裡的邊角情況，Chrome 的 `code-cache-nonce.html` 也有一項失敗。
   - 不選「這段改 V8 的 fork」：一次 V8 的建置和 release，換兩份邊角的測試。
   - 不選「這段先量關掉 cache 的成本」：量完多半還是要改 V8，關掉 cache 的成本落在每個頁面。

## 待決定

都定了（已決定的事項第 1 到 16 條）。

## 之後的可能

- 路線圖的 X、I（I 用這份的 hash；P4 的 RFC 0244 在這份之前併進 `main`）。
- Trusted Types 有了之後，`eval` 的 callback 是它的入口之一。
- `eval` 的 hash（Chromium 在 flag 後面）。
- V8 的 compilation cache 不分呼叫者的 host-defined options（已決定第 14 條的查的結果）：改 V8 讓鍵含選項，或在有 nonce 的頁面不用 cache；兩者都要量成本。
- DevTools 的 Issues（RFC 0238 的「之後的可能」）。

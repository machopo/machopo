# RFC 0243 的細節：CSP 的 inline 和 `eval`

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

每一節開頭寫它憑的是什麼：「讀過」是這份讀了那一段程式或測試；「agent 讀的」是 2026-12-19 由另一個 agent 從網路上的原始碼或規範讀回來的，它標了哪些是逐字讀到、哪些只有摘要或沒有讀到，這裡照樣標；沒有讀到的寫「沒讀」。各段開始實作時，用到的那幾條要自己再讀一次。

## 現有的接點

讀過，2026-12-19 在 `main` 上：表是在 `fc53e2c9` 讀的，RFC 0242 進去之後（`97dd0ec6`）重看了它改到的「違規」和「規則」兩列，其他列它沒有動。

| 要查的 | 現在經過的地方 | 現況 |
| --- | --- | --- |
| inline 的 classic `<script>` | `crates/dom_api/src/script.rs` 的 `prepare_with`，沒有 `src` 時回 `Prepared::Inline`（文字和 base URL） | 不查 |
| inline 的 module `<script>` | 同一個函式，`queue_module` 帶 `ModuleSource::Inline` | 不查（它 import 的照 `script-src-elem` 查了） |
| 外部 script、stylesheet、module 的 nonce | `dom_api` 的 `script.rs` 的 `fetch_metadata`、`link_style.rs`，`dom_js` 的 `modules.rs`：都讀 content attribute `nonce` | 沒有內部的 slot、沒有 `nonce` 的 IDL 屬性、沒有隱藏 |
| 是不是 parser 插入的 | `ScriptFlags::parser_inserted`，`document.write` 插入的也算 parser 的 | 已有 |
| 事件屬性 | `crates/dom/src/event.rs` 的 `handler_attribute_changed`：屬性設定時記一個還沒編譯的 handler（原文、行號、元素）；`crates/dom_js/src/handlers.rs` 的 `compile_event_handler` 在第一次需要時編譯，那裡已經有「scripting 關掉時當成 null」的分支 | 不查 |
| `javascript:` URL | `dom` 的 `queue_javascript_url` 排進文件的 task；`crates/dom_api/src/history.rs` 的 `run_javascript_urls` 執行（`javascript:` 之後的部分 percent-decode 之後當 classic script 跑）。不經過 Browser。表單的 action 是 `javascript:` 時 `form-action` 已經在送出前查了 | `script-src` 不查 |
| `<style>` | `crates/dom/src/cssom.rs` 的 `owner_sheet`：樣式或 script 第一次要時才從子節點的文字做 sheet；同一份文件裡文字相同的 `<style>` 共用內容（`SheetTextCache`） | 不查 |
| `style` 屬性 | `crates/dom/src/style.rs` 的 `inline_style`：第一次要時才從屬性解析，之後留著；CSSOM 的改動走 `set_inline_style`，屬性之後才序列化回去 | 不查 |
| `eval`、`new Function` | V8 自己做；isolate 的設定在 `crates/dom_js/src/state.rs`（`set_shared_array_buffer_check` 那一段），context 建在 `dom_js` 的 `window.rs`、`worker.rs` | 沒有裝 callback |
| 字串的 `setTimeout`／`setInterval` | `crates/dom_api/src/timer.rs` 的 `add`；handler 是 `TimerHandler`（函式照舊，其他轉成字串，timer 到時當 classic script 跑） | 不查 |
| `WebAssembly` 的編譯 | V8 自己做 | 沒有裝 callback |
| wasm component script | `prepare_wasm_script` 回 `Prepared::Wasm`，抓的時候照 `script-src-elem` 查了，wasmtime 跑 | — |
| `<base href>` | `crates/dom/src/base.rs` 的 `frozen_base_url`：第一個有 `href` 的 `<base>`，解析不出來或是 `data:`、`javascript:` 的用 fallback | `base-uri` 不查 |
| 違規 | `crates/dom/src/csp.rs` 的 `report_csp_violation`：目標是 document 或 worker 的 global，`blocked_url` 一定是 URL，`sample`、來源位置是空的；事件之外還做報告（下面「回報的路」） | 沒有元素、沒有 `inline`／`eval` |
| 規則 | `crates/site/src/csp.rs`：`SourceList` 已經解析了 nonce、hash（三種演算法、base64 和 base64url）、`'unsafe-inline'`、`'unsafe-eval'`、`'wasm-unsafe-eval'`、`'strict-dynamic'`、`'unsafe-hashes'`、`'report-sample'`，各有讀的函式；只有 nonce 和 `'strict-dynamic'` 有人問（請求的檢查）。`Policy` 另有解析好的 `report_to`、`report_uris` | inline 的規則沒有 |
| 重複的屬性 | html5ever 0.40 的 token 有 `had_duplicate_attributes`，tree builder 傳給建立元素的地方；`crates/html/src/parser.rs` 收得到 `ElementFlags` | 沒有記到元素上 |

workspace 已經有 `sha2`（`net`、`indexed_db` 在用）和 `base64`（`site` 在用）；`webcrypto` 用 aws-lc-rs。

## 回報的路

讀過，2026-12-19 在 `main`（`97dd0ec6`）上：RFC 0242 做的，這份接在它上面。

- **`site::csp::Violation`** 多了 `report_to`（policy 的 `report-to` 的端點名字）和 `report_uris`（有 `report-to` 時是空的）。做違規的三個函式（`violations_of_request`、`violations_of_navigation`、`violations_of_form_action`）各從 policy 填這兩個欄位；這份新的做違規的函式要一樣填。
- **`site::csp::CspViolationReportFields`**：報告的欄位（`document_url`、`referrer`、`blocked_url`、`effective_directive`、`original_policy`、`source_file`、`sample`、`disposition`、`status_code`、`line_number`、`column_number`），`blocked_url` 是字串。兩個序列化：Reporting API 的 body（`blockedURL`、`sample`、`sourceFile`……）和 `report-uri` 的 `application/csp-report`（`blocked-uri`、`script-sample`、`source-file`……）。
- **`crates/dom/src/csp.rs` 的 `report_csp_violation`**：照舊寫 console、排事件，再從事件的值（`SecurityPolicyViolationEventValues`）做出 `CspViolationReportFields`：`source_file` 是空字串時是 `None`，行和列是 0 時是 `None`，`sample` 照抄。然後交給 `ReportingObserver`（`queue_report`，種類是 `csp-violation`，不去重），違規有 `report_to` 或 `report_uris` 時排一份 `PendingCspReport`，renderer 在 `crates/renderer/src/render_thread.rs` 拿走送出。
- **網路報告的去重**（`crates/dom/src/reporting.rs` 的 `CspDedupKey`，一個 execution context 最多記 512 個）：鍵是 `document_url`、`blocked_url`、`effective_directive`、`original_policy`、`report_only`、`source_file`、`line_number`、`column_number`。沒有 `sample`。事件和 `ReportingObserver` 不去重。
- **`protocol` 的 `WireCspViolation`**（Browser 查到的違規）多了 `allow_report_uri`，收的那一側把 policy 的原文再解析一次拿 `report-to` 和 `report-uri`；`blocked_url` 還是 URL。
- **所以這份要做的**：事件的值填對（`blocked_uri` 是 `inline`／`eval`／`wasm-eval`，`sample`、來源位置），報告的三個出口就跟著對；不用另外接。inline 的違規的 `blocked_url` 都是 `inline`，沒有來源位置時同一份文件、同一個 directive 的違規在網路報告上會被當成同一筆。
- **等這份的 WPT**（`tests/wpt/metadata/content-security-policy/reporting/` 的 `.ini`，註解寫了原因）：`report-clips-sample.https.html`（`eval` 的 sample 截到 40 個字元；Trusted Types 的那幾項不會過）、`report-only-unsafe-eval.html`、`report-multiple-violations-02.html`（字串的 `setTimeout`）、`report-uri-effective-directive.html`、`report-uri-scheme-relative.html`（inline 的 script 要被擋；註解另外提到 `window.alert`）、`report-uri-from-child-frame.html`（inline 的 nonce）、`link-preload-report-only-nonce.sub.html`（`nonce` 的 IDL setter）。同一個資料夾裡 `post-redirect-stacktrace.https.html` 和 `report-original-url-on-mixed-content-frame.https.sub.html` 的註解寫的原因（`script-src`、`connect-src`、`frame-src` 還沒有執行）在 RFC 0239 之後已經不成立，開始時重跑、照結果改。

## 第 1 段的接點

讀過，2026-12-19 在 `0243`（`a3328bdc`）上。

- **`<style>` 的 sheet**：`crates/dom/src/cssom.rs` 的 `owner_sheet` 是要用時才做（`style` 的 `collect_sheets`、`el.sheet`、`document.styleSheets`、DevTools）；文字變了走 `style_children_changed`，只把舊的 sheet 的 owner 清掉。沒有「parser 做完這個元素」的通知：`crates/html/src/parser.rs` 的 sink 沒有實作 `TreeSink::pop`（markup5ever 0.40 有，預設什麼都不做；html5ever 每次把元素從 open elements 拿掉時呼叫）。所以現在 parser 還在餵 `<style>` 的文字時 style 一算，sheet 是半截文字做的，文字再來時重做。
- **行號**：parser 做的 `<style>` 記了開始標籤結束的那一行（`set_style_parser_line`，給 DevTools）；`<script>` 的行在 `script_line`，執行時當 V8 的 `line_offset`；會載入東西的元素另有 `set_parser_load_line`。html5ever 只給行，沒有列。
- **正在跑的 script 的位置**：`crates/dom_js/src/state.rs` 的 `script_location`（V8 的 stack 最上面一格的 URL 和行），現在只給 console 的訊息用，在回到 script 之前補上（`place_console_notes`）；`dom` 自己問不到。
- **`<style>` 的 `load`、`error`**：沒有發。

## 規範

agent 讀的：CSP3 的 Editor's Draft（<https://w3c.github.io/webappsec-csp/>），整份分段讀過，步驟是照編號轉述的，不是逐字。

- **「Should element's inline type behavior be blocked by Content Security Policy?」**（4.2.3）：對元素的文件的每一份 policy 的每一個 directive 跑它的 inline check；不准的做一個違規，effective directive 照種類（下一條），resource 是 `inline`，element 是那個元素，directive 的值有 `'report-sample'` 時 sample 是內容的前 40 個字元；enforce 的才擋。
- **種類對 directive**（6.8.2）：`script` 和 `navigation` 是 `script-src-elem`，`script attribute` 是 `script-src-attr`，`style` 是 `style-src-elem`，`style attribute` 是 `style-src-attr`。fallback（6.8.3）：`-elem`、`-attr` 到 `script-src`／`style-src` 到 `default-src`。
- **「Does element match source list for type and source?」**（6.7.3.3）和「Does a source list allow all inline behavior for type?」（6.7.3.2）：
  - `'unsafe-inline'` 只在清單沒有任何 nonce、hash 時算；`script`、`script attribute`、`navigation` 還要沒有 `'strict-dynamic'`（style 的兩種不受它影響）。
  - nonce 只對 `script` 和 `style`，而且元素要是 nonceable。
  - hash：`script` 和 `style` 一律算，其他三種要 `'unsafe-hashes'`。內容轉成 UTF-8 再算 SHA-2、base64；清單裡 base64url 的 `-`、`_` 換成 `+`、`/` 再比。
  - `'strict-dynamic'`：種類是 `script`、元素不是 parser 插入的，准。
- **「Is element nonceable?」**（6.7.3.1，規範標成 at-risk）：沒有 `nonce` 屬性的不是；`script` 元素的任何屬性的名字或值含 `<script`、`<style`、`<link`（不分大小寫）的不是；token 化時有重複屬性的不是。
- **`javascript:` 的導覽**（4.2.4）：對導覽的 policy container 的每一份 policy，用 `navigation` 這個種類、元素是 null、內容是導覽的 URL 跑 inline check；違規的 resource 是 `inline`，沒有元素。hash 的是整個 URL（規範沒有明寫含不含 `javascript:`；WPT 的 `unsafe-hashes/support/helper.js` 的註解寫的是含的）。
- **`EnsureCSPDoesNotBlockStringCompilation`**（4.4.1）：每一份 policy 拿 `script-src` 的值，沒有就 `default-src` 的；有 `'unsafe-eval'` 就過；否則違規，effective directive 是 `script-src`，resource 是 `eval`，有 `'report-sample'` 時 sample 是字串的前 40 個字元；enforce 的讓它丟 `EvalError`。Trusted Types 的部分在前面，這份不做。
- **`EnsureCSPDoesNotBlockWasmByteCompilation`**（4.5.1）：同樣的來源清單，有 `'unsafe-eval'` 或 `'wasm-unsafe-eval'` 就過；違規的 resource 是 `wasm-eval`；enforce 的丟 `WebAssembly.CompileError`。
- **`base-uri`**（6.3.1.1「Is base allowed for document?」）：每一份有 `base-uri` 的 policy，URL 不合它的來源清單（redirect count 0）就違規，resource 是 `inline`；沒有 `base-uri` 的 policy 跳過，不 fallback 到 `default-src`。由 HTML 的「set the frozen base URL」呼叫。
- **CSSOM**（6.1.13）：寫「insert a CSS rule」、「parse a CSS rule」、「parse a CSS declaration block」、「parse a group of selectors」這幾個演算法「gated on `'unsafe-eval'`」，舉例是 `cssText` 的 setter 和 `insertRule`；同一節有 issue 註明「This needs to be better explained」（w3c/webappsec-csp 的 212 號），`style-src` 的初始化那一段寫 CSSOM 沒有 hook。constructable stylesheet 的 `replace`、`replaceSync` 沒有提到。
- **違規的欄位**：`blockedURI` 對字串的 resource 原樣回傳（`inline`、`eval`、`wasm-eval`）。來源位置：2.4.1 寫「可以從正在跑的 script 拿」，沒有演算法設定 inline 的。
- **「Report a violation」**（5.5）：global 是 Window、目標的 shadow-including root 不是它的 Document 時目標改成 null；目標是 null 時用 global（Window 的話用它的 Document）；事件冒泡、composed。
- **nonce 的隱藏**：CSP3 只描述攻擊（CSS 的屬性選擇器把 nonce 偷出去），機制在 HTML 的 `nonce` 屬性那一節。

## Chromium 的做法

agent 讀的：`main` 的原始碼（raw.githubusercontent.com 的 mirror）。每個檔案只逐字讀到一部分，下面照它的標記寫。

### inline

- **`ContentSecurityPolicy::AllowInline(inline_type, element, content, nonce, context_url, context_position, reporting_disposition)`**（`core/frame/csp/content_security_policy.cc`，逐字）：種類是 `kNavigation`、`kScriptSpeculationRules`、`kScriptAttribute`、`kScript`、`kStyleAttribute`、`kStyle`。先對內容算 hash（`FillInCSPHashValues(content, hash_algorithms_used_, …)`，演算法是所有 policy 的 script 和 style 的 directive 列到的那幾種），再對每一份 policy：`CheckHashAgainstPolicy(…) || CSPDirectiveListAllowInline(…)`，hash 先比。
- **`CSPDirectiveListAllowInline`**（`csp_directive_list.cc`，逐字）：directive 照 `EffectiveDirectiveForInlineCheck`（和規範的表一樣，speculation rules 算 `script-src-elem`）；nonce 合就准；是 `HTMLScriptElement`、種類是 script、不是 parser 插入的（`IsParserInsertedForCSP`）、而且 `'strict-dynamic'` 在，准；最後看 `CSPSourceListAllowAllInline`（它的內容沒讀；訊息裡寫「'unsafe-inline' is ignored if either a hash or nonce value is present in the source list」）。
- **`'unsafe-hashes'`**（逐字）：`kNavigation`、`kScriptAttribute`、`kStyleAttribute` 要 `allow_unsafe_hashes`，`kScript`、`kStyle` 不用。
- **`IsNonceableElement`**（逐字）：`nonce()` 是 null 的不是；`HasDuplicateAttribute()` 的不是；任何屬性的名字或值有 `<SCRIPT`、`<STYLE`、`<LINK`（不分大小寫）的不是。誰呼叫它沒有讀到。
- **console 的字**（`CheckInlineAndReportViolation`，逐字）：開頭是 `Running the JavaScript URL`、`Executing inline event handler`、`Executing inline script`、`Applying inline style`，接 ` violates the following Content Security Policy directive '<directive 的原文>'.`，再接 ` Either the 'unsafe-inline' keyword, a hash ('<hash>'), or a nonce ('nonce-...') is required to enable inline execution.`；種類要 `'unsafe-hashes'` 而沒有時多一句 ` Note that hashes do not apply to event handlers, style attributes and javascript: navigations unless the 'unsafe-hashes' keyword is present.`；fallback 到 `default-src` 時有附註；最後是 ` The action has been blocked.` 或 report-only 的那一句。訊息裡的 hash：`<script>` 和 `<style>` 是內容的 sha256，`kNavigation` 和 `kScriptAttribute` 是字面的 `sha256-...`。舊的「Refused to execute inline script…」在讀到的檔案裡已經沒有。
- **違規**（逐字）：`kInlineViolation`，被擋的 URL 是 null（`blockedURI` 在做事件時才定，沒讀）；sample 只在 `report_sample` 時給；來源位置用呼叫的人給的 `context_url` 和 `context_position`；元素傳給回報的函式（事件發在哪裡沒讀）。sample 的上限是 `kMaxSampleLength`（值沒有逐字讀到，摘要說 40）。
- **`<script>`**（`core/script/script_loader.cc` 的 `PrepareScript`，逐字）：沒有 `src` 時 `AllowInlineScriptForCSP(GetNonceForElement(), position, source_text)`，不准就 `return nullptr`，這一支不發 `error`；`already_started_ = true` 在它之前；檢查不分 classic 和 module。
- **事件屬性**（`bindings/core/v8/js_event_handler_for_content_attribute.cc`，整個檔逐字）：`GetCompiledHandler` 裡 `if (!document->AllowInlineEventHandler(element, this, source_url_, position_)) return v8::Null(...)`，在標成已編譯之後：第一次要 handler 時才查，被擋的之後一直是 null、不重試。`element.cc` 另有 `ShouldBlockInlineScriptAttributeSet`，它 CSP 的部分沒有讀到。
- **`<style>`**（`core/css/style_element.cc` 的 `CreateSheetOrModule`，整個檔逐字）：`csp->AllowInline(kStyle, &element, text, element.nonce(), document.Url(), start_position_, reporting_disposition)`；user agent 的 shadow tree 裡的不查；`DOMParser` 的文件不回報。不准時不做 sheet，舊的 sheet 在那之前已經清掉。`StyleEngine::CreateSheet`（文字的快取在那裡）只在准的時候呼叫，所以檢查在快取之前。
- **`style` 屬性**：`Element::StyleAttributeChanged` 的內容沒有逐字讀到（哪些情況不查、被擋時怎麼辦都沒讀）。依據是 WPT（下面）。
- **`Element::HideNonce`**：只有摘要、沒有逐字：nonce 是空的不做；不在 active 的文件裡不做；文件的 policy 有 header 送來的（`HasHeaderDeliveredPolicy`）才把 content attribute 設成空字串。

### 第 1 段開始時讀的

2026-12-19，agent 從 `main` 讀的。`style_element.cc`、`html_style_element.cc`、`content_security_policy.cc`、`csp_directive_list.cc`、`source_list_directive.cc` 整個檔逐字；`capture_source_location.cc`、`execution_context_csp_delegate.cc`、`html_script_element.cc` 只有片段逐字、其餘是 agent 的摘要；`element.cc` 只讀到一部分。

- **`<style>` 什麼時候查**（逐字）：當場查，不等 style 要用。`HTMLStyleElement::InsertedInto` 連著時呼叫 `ProcessStyleSheet`，`ChildrenChanged` 和 `type` 屬性改變呼叫 `StyleElement::ChildrenChanged`，parser 做完 children 呼叫 `FinishParsingChildren`；它們都到 `Process`（不連著就不做）再到 `CreateSheetOrModule`，CSP 在那裡查。parser 做的 `<style>` 在 `has_finished_parsing_children_` 之前前兩條路都直接回去，所以只在結束標籤那裡查一次、對的是完整的文字。`media`、`title` 改變不重查，`nonce` 屬性不在這個檔的觸發裡。不准時 `new_sheet` 是 null、回 `kProcessingFatalError`，`HTMLStyleElement` 之後在元素上發 `error`。
- **位置**（逐字）：`<style>` 的 `start_position_` 是 parser 做它時的 `GetTextPosition()`（`document.write` 裡的和 script 做的是 `BelowRangePosition()`）；`<script>` 的是 `PrepareScript` 收到的 `script_start_position`，script 做的和 `document.write` 裡的是 `MinimumPosition()`。`ReportViolationWithLocation` 把它交給 `CaptureSourceLocationForReporting(context, context_url, 行, 列)`（行、列都是 1 起算）。那個函式（片段和摘要）：抓得到正在跑的 script 的 stack 就用 stack 的位置，抓不到才用傳進來的 URL、行、列。`GatherSecurityPolicyViolationEventData`（逐字）：行是 0 的當成沒有位置，`sourceFile` 空、行和列是 0；有的話 `sourceFile` 是去掉 query 再照回報的規則剝過的 URL。
- **sample**（逐字）：`kMaxSampleLength = 40`；內容先去頭尾的空白再取前 40 個字元；只在 directive 有 `'report-sample'` 時給（`directive.source_list->report_sample ? source : g_empty_string`）。
- **事件的目標**（`DispatchViolationEventInternal`，片段逐字）：排一個 task；文件裡是 `element && element->isConnected() && element->GetDocument() == document` 時發在元素上，否則發在 document；worker 發在 global；worklet 不發。程式裡沒有看到 shadow tree 的判斷。
- **網路報告的去重**（`PostViolationReport`，逐字）：把整份 `{"csp-report": {…}}` 序列化，存它的字串的 hash（`ShouldSendViolationReport`、`DidSendViolationReport`）。所以鍵裡有 `document-uri`、`referrer`、`violated-directive`、`effective-directive`、`original-policy`、`disposition`、`blocked-uri`、`status-code`、`script-sample`，有值時還有 `line-number`、`column-number`、`source-file`。註解：「Only POST unique reports to the external endpoint; repeated reports add no value on the server side, as they're indistinguishable」，事件每一筆都發。交給 delegate 的 `PostViolationReport` 的那一行在這個判斷裡面，而 delegate 的那個函式（片段）同時排 `ReportingObserver` 的 report 和送 `report-uri`：照讀到的，Chromium 的 `ReportingObserver` 也跟著去重，和這裡現在的做法（`ReportingObserver` 不去重）不一樣；這一點只有片段，沒有整段逐字確認。
- **`'unsafe-inline'`**（`CSPSourceListAllowAllInline`，逐字）：`allow_inline && !CSPSourceListIsHashOrNoncePresent(source_list) && (!IsScriptDirective(directive_type) || !source_list.allow_dynamic)`。
- **hash**（逐字）：`CSPDirectiveListAllowHash` 是 `CheckUnsafeHashesAllowed(inline_type, directive) && CheckHash(directive, hash_value)`，`CheckHash` 在沒有 directive 時是准；`CSPSourceListAllowHash` 逐一比。
- **nonceable**（逐字）：`HTMLScriptElement::GetNonceForElement` 是 `IsNonceableElement(this) ? nonce() : g_null_atom`，`PrepareScript` 把它交給 `AllowInlineScriptForCSP`。`<style>` 直接傳 `element.nonce()`，不問 nonceable。
- **nonce 的隱藏**（`core/html/html_element.cc`，2026-12-19 讀，逐字的部分）：`HTMLElement::InsertedInto` 先呼叫 `Element::InsertedInto`（註解：讓 `InActiveDocument()` 更新），接著無條件呼叫 `HideNonce()`；條件（header 送來的 policy 等）在 `HideNonce` 裡，它的定義沒有讀到。`nonce` 屬性的變更走 `OnNonceAttrChanged`（內容沒有逐字讀到）。插入時同步隱藏，和 WPT 的 `nonce-hiding/nonces.html`（`appendChild` 之後馬上 `getAttribute` 是空字串）一致。
- **沒讀到的**：`Element::HideNonce` 和誰呼叫它、`HTMLElement::OnNonceAttrChanged`、複製元素時 nonce 怎麼帶（`element.cc` 的那幾段沒讀到）。這三件照 HTML 的 `nonce` 那一節做。

### 第 2 段開始時讀的

2026-12-19。`runtime_enabled_features.json5` 和 `element.cc` 的 `ShouldBlockInlineScriptAttributeSet`、`Set*AttributeEventListenerFromScriptBody` 是直接抓 `main` 的檔案讀的，逐字；其他是 agent 讀的，`element.cc` 的 `StyleAttributeChanged`、`document.cc` 的 `AllowInlineEventHandler`、`ProcessJavaScriptUrl`、`ExecuteJavaScriptUrls`、`local_dom_window.cc`、`script_controller.cc`、`frame_loader.cc` 的 `javascript:` 那一支逐字，`html_element.cc` 只有摘要。Firefox 的 `nsStyledElement::ParseStyleAttribute` 直接抓檔案讀的，逐字。

- **事件屬性**（逐字）：`Element::Set{Element,Document,Window}AttributeEventListenerFromScriptBody` 先做 listener，`ShouldBlockInlineScriptAttributeSet` 不擋才設；擋了什麼都不做，舊的 handler 留著。那個函式：沒有 listener（屬性拿掉、不能跑 script）不擋；flag `CheckCSPOnInlineScriptAttributeSet`（`stable`，註解指向 HTML 的 event handler content attributes 和 CSP 的 should-block-inline）；只在 `kDirectly`、`kByParser` 時查（複製不查）；文件沒有視窗時不查（註解：`DOMParser` 的、`<template>` 的內容的文件 CSP 清單是空的）；查的是元素的文件的視窗的 policy，`AllowInline(kScriptAttribute, target, ScriptBody(), 空的 nonce, 視窗的 URL, BelowRangePosition())`。編譯時的 `GetCompiledHandler` → `Document::AllowInlineEventHandler`（逐字）：沒有視窗不准；`GetContentSecurityPolicyForCurrentWorld()->AllowInline(kScriptAttribute, element, ScriptBody(), 空的 nonce, 記下的 URL 和位置)`；再看能不能跑 script；元素在別的文件時再問那份文件。被擋的當成 null，之後不重試。
- **`style` 屬性**（逐字）：`StyleAttributeChanged`：值是 null 就清掉；`kByCloning` 不查直接設；其他走 `IsStyleAttributeChangeAllowed`，准才 `SetInlineStyleFromString`，不准時舊的 inline style 不動。`IsStyleAttributeChangeAllowed`：user agent 的 shadow tree 裡的准；沒有 execution context 或 CSP 時不准；`DOMParser` 的文件不回報；位置是 parser 當時的 `GetTextPosition()`（不在 `document.write` 裡時），否則 `BelowRangePosition()`。
- **Firefox 的 `style` 屬性**（逐字）：`ParseStyleAttribute` 先問 `CSPAllowsInlineStyle`，不准就直接回去，屬性的值不解析成宣告；元素的樣式只從這個值來，所以之前的宣告也沒了。
- **`javascript:`**（逐字）：`FrameLoader` 的 `AllowRequestForThisFrame` 對 `javascript:` 呼叫 `request.GetOriginWindow()->AllowInlineJavascriptUrl(world, url, frame_->DeprecatedLocalOwner())`，同步，不准就不導覽。`AllowInlineJavascriptUrl` 先 `DecodeUrlEscapeSequences(url, kUtf8OrIsomorphic)`，再 `AllowInline(kNavigation, element, 解碼過的 URL, 空的 nonce, 自己的 URL, 第 1 行)`。`StartNavigation` 之後只在目前的分頁、origin window 能跑 script 時呼叫 `Document::ProcessJavaScriptUrl`（排 task，不查）；`ExecuteJavaScriptUrls` 對每一個呼叫 `ExecuteJavaScriptURL(url, CSPDisposition::CHECK, …)`，到 `LocalDOMWindow::CheckAndGetJavascriptUrl`：用的是被導覽的視窗自己的 `GetContentSecurityPolicyForWorld(world)`，對解碼過、含 `javascript:` 的 URL 查 `kNavigation`，元素是 null；不准回空字串，不跑。
- **WPT**：`securitypolicyviolation/targeting-for-inline-handler-*` 要設定時就有違規（`in-markup` 不點也要有，行號 0、列 0 或 1；`connected-after-set` 在連上之前設、違規發在元素上，行號是 `setAttribute` 那一行；`on-main-frame-element-moved-to-subframe` 設完搬到子 frame，違規發在原來的 document）。`navigation/to-javascript-parent-initiated-*` 兩邊的 policy 都要查，發起的先查（註解寫 Chrome 和 Firefox 都是）；被導覽的文件的違規發在它的視窗。

### 第 3 段開始時讀的

2026-12-19。`script_controller.cc`、`content_security_policy.cc`、`csp_directive_list.cc`、`v8_initializer.cc`、`worker_or_worklet_script_controller.cc` 直接抓 `main` 的檔案讀的，逐字；`core/scheduler/dom_timer.cc`、`scheduled_action.cc`（從 `core/frame/`、`bindings/core/v8/` 搬來的）是 agent 讀的，只有摘要和短的引文。Chrome 的 WPT 預期結果（`-expected.txt`）直接抓檔案讀的。

- **關掉 `eval`**（逐字）：`ContentSecurityPolicy` 加一份 policy 時，`CSPDirectiveListShouldDisableEval` 說要關的第一份記下訊息，`ApplyPolicySideEffectsToDelegate` 呼叫 `DisableEval`（report-only 也關）；wasm 的只記訊息（`SetWasmEvalErrorMessage`），不關。視窗的 `ScriptController::SetEvalForWorld`：context 還沒建就不做，建的時候（`LocalWindowProxy::Initialize`）照 policy 設；建了就 `AllowCodeGenerationFromStrings(allow_eval)`，關的時候再設訊息。worker 的 `WorkerOrWorkletScriptController::DisableEval`：context 還沒建時記成 `disable_eval_pending_`，建好時再關。
- **callback**（逐字）：`CodeGenerationCheckCallbackInMainThread` 先做 Trusted Types 的檢查（把 `TrustedScript` 變成字串；不是字串也不是 `TrustedScript` 的原樣放過），再 `ContentSecurityPolicyCodeGenerationCheck`：`AllowEval(kReport, kWillThrowException, 字串)`。註解說這個 callback 只在關了 `eval` 的 context 會被呼叫。DevTools 的 sandbox world 不查。wasm 的 `WasmCodeGenerationCheckCallback`：`AllowWasmCodeGeneration(kReport, kWillThrowException, 字串截到 kMaxSampleLength)`；V8 每次編譯 wasm 都呼叫它。
- **判斷**（逐字）：`eval` 問 `script-src` 的 operative directive（沒有就 `default-src`）：沒有，或有 `'unsafe-eval'`（而且沒有 `eval` 的 hash，那是 flag 後面的）就准。wasm：沒有、`'unsafe-eval'`、`'wasm-unsafe-eval'`（`'wasm-eval'` 只給擴充功能的 scheme）。Trusted Types 強制時 `'trusted-types-eval'` 也准（machopo 沒有 Trusted Types）。
- **訊息**（逐字）：`eval` 的是 `Evaluating a string as JavaScript violates the following Content Security Policy directive because 'unsafe-eval' is not an allowed source of script: "<名字> <值>".`，fallback 時接 ` Note that 'script-src' was not explicitly set, so 'default-src' is used as a fallback.`，再接換行，最後是 ` The action has been blocked.` 或 report-only 的那句。wasm 的是 `Compiling or instantiating a WebAssembly module violates the following Content Security policy directive because 'unsafe-eval' is not an allowed source of script: "<名字> <值>".`，接 fallback 的那句和結尾，沒有換行（`policy` 是小寫，原文如此）。console 只在 report-only、或不會丟例外的時候（字串的 timer）印：會丟例外的時候，例外的字就是這則。machopo 的例外用 V8 預設的字（已決定第 12 條），所以會丟例外的時候也印。
- **違規**（逐字）：`kEvalViolation`、`kWasmEvalViolation`，blocked URL 是空的（事件的 `blockedURI` 是 `eval`、`wasm-eval`），effective directive 是 `script-src`，sample 是內容的前 `kMaxSampleLength` 個字、只在 `'report-sample'` 時；沒有元素，位置交給 `ReportViolation` 自己抓（正在跑的 script 的）。
- **字串的 timer**（摘要）：`DOMTimer::setTimeout` 的字串版先做 Trusted Types 的檢查，再 `IsAllowed`：`GetContentSecurityPolicyForWorld(...)->AllowEval(kReport, kWillNotThrowException, 字串)`，不准回傳 0；字串是空的也回傳 0。執行時（`ScheduledAction::Execute`）不再查，用 `ClassicScript::Create(code, NullUrl(), NullUrl(), ScriptFetchOptions(), …)` 編：沒有 base URL、預設的 fetch options，註解是 `TODO(crbug.com/1133238): Plumb base URL etc. from the initializing script.`。
- **Chrome 的 WPT 結果**：`string-compilation-nonce-classic.html`、`-module.html` 的 `setTimeout` 那一項失敗（`import()` 被擋）；`code-cache-nonce.html` 只有第三項失敗。`unsafe-eval/` 只看例外是不是 `EvalError`，`wasm-unsafe-eval/` 只看是不是 `CompileError`，不看字。
- **rusty_v8**（釘住的 `44a64b1`）：`PinScope::get_current_host_defined_options` 有（`v8__Isolate__GetCurrentHostDefinedOptions`）。`src/binding.cc` 在 `BUILD.gn` 的來源裡，編進預先建好的 library，改它要重建 V8。
- **machopo**：WebDriver 的 `executeScript` 用 `v8::Script::compile`（`dom_js` 的 `webdriver.rs`），V8 的 API 編譯不問 callback，不受 `eval` 的開關影響；字串的 timer 也是（`listeners.rs` 的 `call_timer`）。policy 都經過 `dom` 的 `set_document_content_security_policies` 和 `set_worker_global_content_security_policies` 設。

### 第 4 段開始時讀的

2026-12-19，agent 從 `main` 抓 `html_base_element.cc`、`document.cc`（讀了一部分：0 到 39886、139886 到 219658 字元）、`content_security_policy.cc`、`csp_directive_list.cc` 讀的，逐字的引文；沒讀到的部分裡可能還有呼叫 `ProcessBaseElement` 的地方。

- **什麼時候查**：`HTMLBaseElement` 的 `InsertedInto`、`RemovedFrom`（連著文件時）和 `ParseAttribute`（`href`、`target`，在文件的樹裡時）呼叫 `Document::ProcessBaseElement`。文件的 URL 變了（`SetURL`）只呼叫 `UpdateBaseURL`，用記著的 `base_element_url_`，不重查；`ContentSecurityPolicy::AddPolicies` 不呼叫它，之後加的 policy 不回頭查。
- **`ProcessBaseElement`**：第一個有 `href` 的 `<base>`，對 `FallbackBaseURL()` 解析；`data:`、`javascript:` 的寫 console 錯誤；解析出的 URL 和記著的不同時才問 `AllowBaseURI`，准的記它，不准的（和 `data:`、`javascript:`）記 fallback。被擋之後記的是 fallback，所以下一次跑還會再問、再報一次。
- **`AllowBaseURI`**：只查 `base-uri`；report-only 的報、照樣准，enforce 的報、擋。違規沒有元素（`element=nullptr`），在 document 上；位置交給 `delegate->GetSourceLocation()`。`blockedURI` 是整個 URL 去掉 fragment 和帳號密碼（只有 `frame-src`、`object-src` 砍到 origin）。網路報告去重，事件和 console 每次都有。console 的字開頭是 `Setting the document's base URI to '`（machopo 的 `site::csp` 已經有）。
- **srcdoc、`about:blank`**：`FallbackBaseURL` 是記著的 fallback（srcdoc 的是同源的 parent 的 base URL），`<base>` 對它解析。

### `eval`、wasm

- **callback**（`bindings/core/v8/v8_initializer.cc`，整個檔讀過）：`InitializeMainThread` 和 `InitializeWorker` 都裝 `SetModifyCodeGenerationFromStringsCallback(CodeGenerationCheckCallbackInMainThread)` 和 `SetAllowWasmCodeGenerationCallback(WasmCodeGenerationCheckCallback)`，worker 沒有另一組。callback 用 `ToExecutionContext(context)` 找到 execution context，拿它的 `ContentSecurityPolicy`，呼叫 `AllowEval(kReport, kWillThrowException, 整個字串)`；wasm 的呼叫 `AllowWasmCodeGeneration`，字串截到 `kMaxSampleLength`。Trusted Types 的檢查在 CSP 之前。
- **關掉 `eval`**（`content_security_policy.cc` 的 `ApplyPolicySideEffectsToDelegate`，逐字的註解）：「We disable 'eval()' even in the case of report-only policies, and rely on the check in the V8Initializer::codeGenerationCheckCallbackInMainThread callback」。視窗的路是 `ScriptController::SetEvalForWorld`：`v8_context->AllowCodeGenerationFromStrings(false)`，再 `SetErrorMessageForCodeGenerationFromStrings(訊息)`；wasm 的只設訊息（`SetErrorMessageForWasmCodeGeneration`）。worker 走 `WorkerOrWorkletGlobalScope::DisableEval`，它底下到 V8 的那一段沒讀。
- **判斷**（`csp_directive_list.cc`，逐字）：`CheckAllowEval` 是沒有 directive，或 `allow_eval`（而且沒有 `eval` 的 hash）；`CheckWasmEval` 是沒有 directive、`allow_eval` 或 `allow_wasm_unsafe_eval`。違規是 `kEvalViolation`、`kWasmEvalViolation`，sample 是內容的前 `kMaxSampleLength` 個字元、只在 `report_sample` 時。
- **訊息**（逐字）：console 的是 `Evaluating a string as JavaScript violates the following Content Security Policy directive because 'unsafe-eval' is not an allowed source of script: …`；wasm 的是 `Compiling or instantiating a WebAssembly module violates the following Content Security policy directive because …`。給 V8 當例外訊息的那一份由 `CSPDirectiveListShouldDisableEval` 做（console 的字加 directive 的原文）。
- **字串的 timer**：`scheduled_action.cc` 沒讀到（網址 404）。依據是 WPT 的 `unsafe-eval/eval-scripts-setTimeout-blocked.sub.html`：被擋的 `setTimeout("…")` 回傳 0。

### `javascript:`、`<base>`

- **`javascript:`**（`core/dom/document.cc`、`bindings/core/v8/script_controller.cc`，逐字）：`Document::ProcessJavaScriptUrl` 排一個 task，`ExecuteJavaScriptUrls` 呼叫 `ScriptController::ExecuteJavaScriptURL(url, CSPDisposition::CHECK, …)`，CSP 的檢查在 `LocalDOMWindow::CheckAndGetJavascriptUrl` 裡（沒讀）。
- **`<base>`**（`Document::ProcessBaseElement`，逐字）：取第一個有 `href` 的 `<base>`；URL 不是 `data:`、`javascript:` 而且 `AllowBaseURI(url)` 才用，否則用 `FallbackBaseURL()`。`AllowBaseURI` 的內容只有摘要。

## V8 的 API

讀過：釘住的 rusty_v8（`44a64b1`）的 `src/isolate.rs`、`src/context.rs`、`src/binding.cc`。

- `Isolate::set_modify_code_generation_from_strings_callback`：callback 是安全的 Rust 函式（`fn(&mut PinScope, Local<Value>, bool) -> ModifyCodeGenerationFromStringsResult`），rusty_v8 自己包了 `extern "C"` 的那一層，放在 isolate 的 slot。V8 只在 context 准許從字串產生程式、而且來源已經是字串時跳過它。
- `Isolate::set_allow_wasm_code_generation_callback`：callback 是 `unsafe extern "C" fn(Local<Context>, Local<String>) -> bool`，要在 `bindings` 包一層（和 `shared_array_buffer_enabled` 同一種寫法，一處新的 `unsafe`）。
- `Context::set_allow_generation_from_strings`、`is_code_generation_from_strings_allowed`：有。
- `Context::SetErrorMessageForCodeGenerationFromStrings`、`SetErrorMessageForWasmCodeGeneration`：沒有包。沒有它們時例外的字是 V8 預設的。

## WPT

讀過：`../third_party/wpt/content-security-policy/` 的目錄和下面點名的幾個測試。

- 已經收的（`tests/wpt/include.txt`）：`script-src/`、`script-src-attr-elem/`、`style-src/`，裡面靠 inline、hash、`eval` 的現在是預期失敗；`reporting/`、`reporting-api/` 裡等這份的列在「回報的路」。
- 這份新收的：`style-src-attr-elem/`、`unsafe-eval/`、`unsafe-hashes/`、`wasm-unsafe-eval/`、`nonce-hiding/`、`base-uri/`。
- `style-src/style-src-inline-style-with-csstext.html`：`style-src 'self'` 之下設 `el.style.cssText` 要生效，而且不能有 `securitypolicyviolation`。
- `style-src/inline-style-allowed-while-cloning-objects.sub.html`：複製帶 `style` 屬性的節點不算違規。
- `unsafe-eval/eval-scripts-setTimeout-blocked.sub.html`：被擋的 `setTimeout("…")` 回傳 0，`violatedDirective` 是 `script-src`。
- `unsafe-hashes/`：`javascript:` 的 hash 是整個 URL 的（`support/helper.js` 的註解：`javascript:navigated();` 對 `sha256-l0Wxf12cHMZT6UQ2zsQ7AcFSb6Y198d37Ki8zWITecM=`）；事件屬性被擋時 `violatedDirective` 是 `script-src-attr`、`blockedURI` 是 `inline`。
- `script-src/non-nonceable-elements.html`、`nonce-hiding/dangling-html-or-body.html`：nonceable。
- 用到 Trusted Types、audio worklet、service worker 的幾個不會過（machopo 沒有）。

## 參考資料

- CSP3：<https://w3c.github.io/webappsec-csp/>（4.2.3、4.2.4、4.4.1、4.5.1、5.5、6.3.1.1、6.7.3、6.8.2）。
- HTML：<https://html.spec.whatwg.org/>（「prepare the script element」、「update a style block」、event handler content attributes、`nonce` 屬性、「set the frozen base URL」、timer 的初始化）。

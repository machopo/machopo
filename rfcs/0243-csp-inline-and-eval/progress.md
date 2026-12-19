# RFC 0243 的進度：CSP 的 inline 和 `eval`

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

- 開始日期：2026-12-19
- 完成日期：2026-12-19
- 驗證平台：macOS 26.7.3（Apple M4，10 核、24 GiB），Rust 1.99.0；Linux 和 Windows 沒有跑

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. inline 的 `<script>` 和 `<style>`：`site::csp` 的 inline 檢查和 hash、`dom` 的入口、違規的新欄位；`nonce` 的 slot、nonceable、隱藏 | ✅ | 2026-12-19 |
| 2. 屬性和 `javascript:`：事件屬性、`style` 屬性、`javascript:` URL、`'unsafe-hashes'` | ✅ | 2026-12-19 |
| 3. `eval` 和 wasm：V8 的兩個 callback、字串的 timer，文件和 worker | ✅ | 2026-12-19 |
| 4. `base-uri`；收 WPT；收尾 | ✅ | 2026-12-19 |

## 驗收

照 `README.md` 的「動機」的六個目標。mutation test 的結果在下面「做過的檢查」；spec 已刪，要看的話在 git 的歷史裡。

### 目標 1：inline 的 `<script>` 和 `<style>` 照 `script-src-elem`、`style-src-elem` 查

| 項目 | 怎麼驗證 |
| --- | --- |
| 五條規則（`'unsafe-inline'` 只在沒有 nonce 和 hash 時算、nonce、`'strict-dynamic'`、hash）、三種演算法、要算哪幾種 digest、console 的字 | `site` 的 `csp::tests` |
| hash 算的是 UTF-8 的內容，用 `webcrypto` 的同步 digest | `webcrypto` 的 NIST 向量；WPT 的 `script-src/hash-always-converted-to-utf-8/` |
| `<script>`（classic、module）被擋時不跑、不發 `error`；nonce、hash、`'strict-dynamic'`、report-only | `dom_js` 的 `csp::an_inline_script_runs_only_as_its_documents_policy_lets_it`、`strict_dynamic_and_report_only_let_an_inline_script_run`；WPT 的 `script-src/`、`script-src-attr-elem/`、`default-src/` |
| `<style>` 被擋時沒有 sheet、發 `error`；parser 做的等文字收完才查 | `dom_js` 的 `csp::an_inline_style_its_policy_refuses_has_no_sheet_and_an_error`；`html` 的 `sink::`；WPT 的 `style-src/` |

### 目標 2：事件屬性、`style` 屬性、`javascript:` URL；hash 要有 `'unsafe-hashes'`

| 項目 | 怎麼驗證 |
| --- | --- |
| 三種新的 inline 的指令、nonce 不算、`'strict-dynamic'`、`'unsafe-hashes'`、console 的字和 `'unsafe-hashes'` 的提醒 | `site` 的 `csp::tests`（`a_hash_lets_an_attribute_or_a_url_be_with_unsafe_hashes` 等） |
| 事件屬性設定時查、`script-src-attr` 和 report-only 只說一次、設定時沒問的編譯時查、parser 的事件屬性 | `dom_js` 的 `csp::an_event_handler_attribute_is_asked_as_it_is_set`、`an_event_handler_is_asked_of_script_src_attr_once`、`an_event_handler_set_without_asking_is_asked_as_it_is_compiled`、`the_parsers_event_handler_is_refused_as_it_is_set`；WPT 的 `script-src-attr-elem/`、`script-src/` 的事件屬性的 |
| 被擋的 `style` 屬性沒有宣告；CSSOM 和複製不查；parser 的位置；user agent 的 shadow tree 不查 | `dom_js` 的 `csp::a_style_attribute_its_policy_refuses_has_no_declarations`、`the_parsers_style_attribute_is_told_where_it_is`；WPT 的 `style-src-attr-elem/`、`style-src/` 的 `style` 屬性的 |
| `javascript:` URL 查發起的和被導覽的兩次、percent-decode、iframe 的 `src`、新視窗的只查 opener 的 | `dom_js` 的 `csp::a_javascript_url_is_asked_as_it_starts_and_as_it_runs`、`an_iframes_javascript_src_is_asked_of_its_documents_policy`、`window_open::window_open_to_a_javascript_url_its_openers_policy_refuses_goes_nowhere`；WPT 的 `navigation/`、`unsafe-hashes/`（新視窗的六份除外） |

### 目標 3：`eval`、`new Function`、字串的 timer、`WebAssembly`，文件和 worker

| 項目 | 怎麼驗證 |
| --- | --- |
| 管它的清單（`script-src`、`default-src`）、`'unsafe-eval'`、`'wasm-unsafe-eval'`；realm 要不要每次問；console 的字和 `sample` | `site` 的 `csp::tests`（`a_string_or_wasm_is_asked_of_script_src`、`a_realm_asks_of_strings_while_a_policy_refuses_them`、`a_string_violation_is_told_as_chromium_tells_it`） |
| V8 的兩個 callback：開關打開時不問、不是字串的不問、WebAssembly 每次問 | `bindings` 的 `code_generation::` |
| `eval` 和 `Function` 丟 `EvalError`、report-only；realm 的開關跟著 policy（`<meta>`、header、同一個操作裡的 script、parser 的 `<meta>` 之後的 script 和之前排的 timer） | `dom_js` 的 `csp::a_string_compiled_as_script_is_asked_of_script_src`、`a_realm_asks_of_strings_while_a_policy_refuses_them`；WPT 的 `unsafe-eval/`（`tentative/` 除外）、`script-src/` 的 `eval` 的 |
| 字串的 timer 在建立時查、被擋的回傳 0；它的 `import()` 帶建立它的 script 的 nonce 和 base URL | `dom_js` 的 `csp::a_string_timer_is_asked_as_it_is_made`、`a_string_timers_import_carries_its_makers_nonce`；WPT 的 `dynamic-import/string-compilation-*` |
| `WebAssembly` 的編譯丟 `CompileError`；`about:blank` 的 iframe 照 parent 的；worker 照自己的 | `dom_js` 的 `csp::webassembly_is_asked_of_script_src`、`an_about_blank_iframe_asks_of_strings_as_its_parent`、`worker::a_workers_strings_are_asked_of_its_own_policies`；WPT 的 `wasm-unsafe-eval/`（streaming、service worker、`postMessage` 的除外）、`inside-worker/` 的 `eval` 和字串的 `setTimeout` |

### 目標 4：`nonce` 是元素的內部 slot、隱藏、nonceable

| 項目 | 怎麼驗證 |
| --- | --- |
| header 的 policy 在時清掉屬性、slot 留著、複製時跟著；parser 併進 `<html>`、`<body>` 的也清 | `dom_js` 的 `csp::a_nonce_is_hidden_from_the_attribute_and_kept`、`a_nonce_the_parser_merges_into_the_body_is_hidden`；WPT 的 `nonce-hiding/`（MathML 和 SVG `<script>` 的除外） |
| 重複的屬性、script 的屬性有 `<script`、`<style`、`<link` 的 nonce 不算 | `dom_js` 的 `csp::a_nonce_of_a_script_an_attribute_may_have_swallowed_counts_for_nothing`；`html` 的 `sink::a_nonce_of_an_element_markup_may_have_swallowed_counts_for_nothing`；WPT 的 `script-src/non-nonceable-elements.html` |
| 外部 script、`<link>`、`modulepreload` 的請求帶 slot 的 nonce | `dom_js` 的 `scripts::a_scripts_requests_carry_its_nonce_and_parser_metadata`；`dom_api` 的 `link_style::a_sheet_its_documents_policy_refuses_is_handed_over_refused` |

### 目標 5：`<base href>` 照 `base-uri` 查

| 項目 | 怎麼驗證 |
| --- | --- |
| 只看 `base-uri`（沒有 fallback）、被擋的是整個 URL、enforce 和 report-only、console 的字 | `site` 的 `csp::tests::a_base_url_is_asked_of_base_uri_alone` |
| `<base>` 連上、拿掉、`href` 改了的當下查；被擋的 base URL 照 fallback；每查一次說一次；`data:` 的不查；report-only 照樣算；之後才加的 policy 不回頭查；parser 的帶 parser 的行、script 的帶 script 的位置；`about:blank` 的 iframe 照 parent 的 | `dom_js` 的 `csp::a_base_url_is_asked_of_base_uri_as_the_base_comes`、`the_parsers_base_is_asked_as_it_is_inserted`、`an_about_blank_iframes_base_is_asked_of_its_parents_policies`；WPT 的 `base-uri/`（6/6） |

### 目標 6：inline 的違規和報告

| 項目 | 怎麼驗證 |
| --- | --- |
| 違規發在元素上，不在文件裡的發在 document，iframe 的 `src` 的發在 iframe；`blockedURI` 是 `inline`、`eval`、`wasm-eval`；`sample` | `dom_js` 的 `csp::a_violation_by_an_element_gone_is_told_at_its_document`；`site` 的 `an_inline_violation_has_a_sample_with_report_sample`；`protocol` 的 `an_inline_violation_doesnt_cross`；WPT 的 `securitypolicyviolation/` 的 `*-sample*`、`targeting-for-inline-*`、`blockeduri-eval` |
| 位置：parser 做的是文件的 URL 和行；script 做的、設的、發起的和 `eval` 的是正在跑的 script 的 | `dom_js` 的 `csp::inline_content_the_parser_made_is_told_where_it_is`、`inline_content_script_made_is_told_where_the_script_is`；WPT 的 `securitypolicyviolation/` 的 `source-file-*`、`linenumber*`、`script-sample*` |
| 網路報告：去重的鍵有 `sample`；`report-uri` 的 `application/csp-report` 和 `report-to` 的 `application/reports+json` 帶 `inline`、`eval`、`base-uri` 的 URL 和 sample | `dom_js` 的 `csp::inline_violations_are_reported_once_each`；`browser` 的 `content_security_policy::inline_eval_and_base_violations_are_reported_with_their_samples`；WPT 的 `reporting/` 的 `report-uri-*`、`report-only-unsafe-eval`、`report-multiple-violations-02` |
| console 的字照 Chrome（inline 的 script、`eval`、`<base>`，parser 的行和 script 的行） | `shell` 的 `devtools_log::what_the_page_itself_is_refused_is_logged_as_chrome_logs_it` |

### WPT

`content-security-policy/` 裡這份動到的目錄（整份過的檔案／檔案數，括號裡是 subtest；`tests/wpt/include.txt` 的註解寫了失敗的原因）：`script-src/` 74/90（161/206；RFC 0239 做完時 44/90）、`style-src/` 37/42（80/87；之前 24/42）、`script-src-attr-elem/` 8/8（10/10；之前 4/8）、`securitypolicyviolation/` 25/35（111/126）、`navigation/` 3/6（19/29），新收的 `style-src-attr-elem/` 7/7（11/11）、`unsafe-eval/` 11/15（17/23）、`unsafe-hashes/` 18/24（18/24）、`wasm-unsafe-eval/` 9/37（60/106）、`nonce-hiding/` 5/8（81/95）、`base-uri/` 6/6（11/11）；`html/semantics/scripting-1/the-script-element/module/dynamic-import/` 42/53（196/210）。`content-security-policy/` 收的 554 個檔案裡 415 個整份過，1324 個 subtest 過 1054 個；連同 `html/` 的 `base-url/`、`the-base-element/`、`dynamic-import/` 一共 1574 個結果，沒有不在預期裡的。rebase 到 RFC 0244（`sandbox`）之後的 `main` 再跑：571 個檔案裡 429 個整份過，1350 個 subtest 過 1071 個（多的是 RFC 0244 收的），這份的目錄的數字不變。

還失敗的、和這份有關的：

- `unsafe-eval/tentative/`（`eval` 的 hash，Chromium 在 flag 後面）；`wasm-unsafe-eval/` 的 `compileStreaming`、`instantiateStreaming`（machopo 沒有，`*-allows-wasm` 的 5 項裡各 2 項）、service worker 的 9 份、`postMessage-wasm-module.html`（`postMessage` 收到的 `Module` 不查，Chromium 也不查）。
- `unsafe-hashes/` 的 6 份、`navigation/` 的 3 份：新視窗和 iframe 的 `src` 的 `javascript:` 不跑（`docs/limitations.md`）；`javascript-url-navigation-evaluated-to-string-inherits-csp.html` 找不到 `frame-src` 的報告，原因還沒查。
- `nonce-hiding/` 的 MathML（沒有 `MathMLElement`）和 SVG `<script>`（machopo 不跑）；`script-src/nonce-enforce-blocked.html` 也是 SVG `<script>`。
- `securitypolicyviolation/blockeduri-inline.html` 的列（html5ever 不給列，已決定第 6 條）；`style-src/inline-style-allowed-while-cloning-objects.sub.html` 的三項（Chrome 一樣失敗）。
- `dynamic-import/` 的 `code-cache-nonce.html`、`code-cache-base-url.html`（V8 的 compilation cache，已決定第 16 條）。
- 其餘是 machopo 沒有的：SRI、Trusted Types（`reporting/report-clips-sample.https.html` 也是）、service worker、`<link rel=preload>`、`@import`、JSON 和 text module。

這份讓之前的預期失敗過了、`.ini` 刪了或改小的：第 1 段 35 份整份刪掉；第 2 段 24 份刪掉、4 份改小；第 3 段 35 份刪掉（`script-src/` 11、`securitypolicyviolation/` 13、`dynamic-import/` 8、`reporting/` 2、`generic/` 1）、6 份改小或改註解；第 4 段 `navigation/` 的 3 份的註解改成現在的原因。

## 做過的檢查

### mutation test

四段各一份 spec，最後一共 122 條，都抓到；沒抓到的 2 條是等價的，把程式改了、mutant 刪了。每次跑完檔案都還原了（`target/mutate/originals/` 是空的）。

| 段 | 條數 | 第一次 | 沒抓到的和補上的 |
| --- | --- | --- | --- |
| 1（inline 的 `<script>` 和 `<style>`、nonce） | 52 → 51 | 停在 1 條；`--keep-going` 再跑沒抓到 2 條 | 下面 |
| 2（屬性和 `javascript:`） | 32 | 29 抓到、3 沒抓到 | 下面 |
| 3（`eval` 和 wasm） | 29 → 28 | 停在 1 條；`--keep-going` 再跑沒抓到 1 條 | 下面 |
| 4（`base-uri`） | 11 | 11 抓到 | 沒有；測試指令是 `dom_js` 的 `csp::`（`site` 的那條是它自己的） |

第 1 段：

- 「`'unsafe-inline'` 的提醒沒有 nonce 和 hash 也說」：`'unsafe-inline'` 加 `'strict-dynamic'`、沒有 nonce 和 hash 時被擋的訊息沒有測試，補在 `site` 的 `an_inline_violation_is_told_as_chromium_tells_it`。
- `modulepreload` 的 nonce 讀屬性：測試裡屬性和 slot 一樣；補一個屬性是 `x`、IDL 設成 `jkl` 的 link。原本的測試指令篩不到任何測試（基準 0 秒），改成那個測試的名字。
- `hides_nonces` 不看文件有沒有 window：等價（有 policy 的文件一定是 frame 的），把判斷拿掉、mutant 刪了。

第 2 段：

- 複製的、沒有視窗的文件裡的事件屬性設定時就查：測試裡 `<template>` 的 `innerHTML` 寫的屬性是用有視窗的文件設的；改成 `createHTMLDocument` 的文件和複製，設定之後、編譯之前才加 policy。
- user agent 的 shadow tree 裡的 `style` 屬性也查：測試頁不做樣式更新，文字欄的 shadow tree 沒建；測試裡呼叫 `create_scheduled_shadow_trees`。
- 補了之後重跑沒抓到的三條和相關的三條，都抓到；`cargo fmt` 之後一條的 `from` 對不上，改了重跑。

第 3 段：

- 「字串的 `sample` 不看 `'report-sample'`」：`site` 的測試補上沒有 `'report-sample'` 時 `sample` 是空的。
- 「parser 插入 `<meta>` 時不重設 realm」：等價（parser 插入 `<meta>` 之後跑 script 的入口都先回報 DOM 的位元，設 `ELEMENTS` 就夠），把判斷拿掉、mutant 刪了；為它補的 timer 的測試留著。

### 找到的問題

- parser 把第二個 `<body>`、`<html>` 的屬性併進已有的元素時沒有隱藏 nonce（WPT 的 `nonce-hiding/dangling-html-or-body.html`）：照 Chromium 的 `MergeAttributesFromTokenIntoElement` 併完就隱藏（`Cx::attributes_merged`）。
- 照草稿做會和 Chromium、WPT 不同而改的（都改在 README 原本的段落、留了理由）：被擋的 `<style>` 發 `error`；nonceable 的屬性檢查只對 script；IDL 的 `nonce` 不要求有屬性；`type` 不是 CSS 的 `<style>` 不查；`javascript:` 的違規發在被導覽的 iframe 上；policy 變了時重算 realm 的開關改成記文件、在 DOM 操作結束時重算；字串的 timer 的 parser metadata 是 not-parser-inserted；`base-uri` 改成在 `<base>` 改變的當下查（已決定第 15 條）。
- `html/semantics/scripting-1/the-script-element/module/dynamic-import/` 的 `.ini` 從 `import()` 的 CSP 檢查加進來之後就是舊的；字串的 `setTimeout` 從來不帶 nonce。第 3 段做了字串的 timer 的 host-defined options 之後，`string-compilation-*` 的 `setTimeout` 那幾項通過；`code-cache-nonce.html`、`code-cache-base-url.html` 的原因是 V8 的 compilation cache（eval 的 cache 的鍵不含呼叫者的 host-defined options；`MACHOPO_V8_FLAGS=--no-compilation-cache` 時兩份都通過），記進 `docs/limitations.md`，已決定第 16 條。
- `window.open` 和 `target=_blank` 的新視窗的 `javascript:` 本來就不跑（交給 Browser 載入），之前沒有寫進 `docs/limitations.md`，補上。
- 和這份無關、跑 WPT 時看到的過時預期：`dom/nodes/` 的 5 份（例如 `remove-unscopable.html` 的是 11 月的初始 commit 留下的，unscopables 在 12 月 15 日做了）和 `failure-check-sequence.https.html`，`.ini` 一起更新。
- 這份收的違規之前在網路報告上會併成一筆（去重的鍵沒有 `sample`、script 做的元素沒有位置）：鍵加了 `sample`（已決定第 7 條），第 3 段補上 script 的位置。

### 不穩定的測試

- `shell` 的 `webdriver::frames_of_another_site_are_worked_in`：第 2 段的 `cargo test --workspace` 停在它一次，單獨重跑三次都通過；之前幾份 RFC 記過的負載下的不穩定。
- WPT 的 `content-security-policy/inheritance/blob-url-inherits-from-initiator.sub.html`：兩項都會通過，但跨 origin 的那一項的 popup 有時來不及回報、整份逾時（改之前也是），預期寫成 `[TIMEOUT, OK]`、`[TIMEOUT, PASS]`。
- rebase 之後第一次整組跑 WPT，`connect-src/connect-src-syncxmlhttprequest-redirect-to-blocked.sub.html` 不在預期裡（同步 XHR 跟了轉址）：它的 policy 是 `<meta>` 的，Browser 那一份還沒更新時到的轉址不受它管（RFC 0239 記過、`docs/limitations.md` 有寫），單獨跑 5 次、整組再跑一次都過，預期沒改。
- rebase 之後的 `cargo test --workspace` 有兩個失敗，都不在這份動到的 crate、單獨跑都過：`shell` 的 `blob_registry::indexed_db_blobs_persist_across_reopen_self_copy_delete_and_keypaths`（`InUse`，`docs/test-gaps.md` 記過）、`blob_storage` 的 `room_for_a_blob_still_to_come_is_charged_before_it_comes`（RFC 0233 記過一次，連跑 5 次都過）。
- WPT 的 `content-security-policy/inheritance/inheritance-from-initiator.sub.html?scheme=blob`：第 3 段接在建置後面、機器還忙著的那一次 5 項失敗（它查的是 `img-src` 的繼承，這份沒有動），單獨跑三次、整組再跑兩次都通過，預期沒改。

### 跑過的（最後一次，2026-12-19）

- rebase 到 `main`（`98e20895`，RFC 0244、0245、0246、0247 之後）：每個 commit 解完衝突都 `cargo check --workspace --all-targets` 過；`cargo test --workspace --no-fail-fast` 8594 個通過、2 個失敗（上面「不穩定的測試」的兩個，單獨跑都過）、2 個略過；`cargo fmt --check`、clippy 沒有訊息，`sanity.py` 的八項都過；CSP 的 WPT 上面的數字。
- rebase 之前：`cargo test --workspace --no-fail-fast`：8574 個通過、0 個失敗、2 個略過。`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 沒有訊息；`sanity.py` 的 `unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`、`tla` 都過。前三段各跑過一次同樣的檢查（8546、8556、8568 個通過，0 個失敗）。
- `python3 scripts/test.py wpt` 跑 `content-security-policy/`、`html/infrastructure/urls/base-url/`、`html/semantics/document-metadata/the-base-element/`、`dynamic-import/`：上面的數字，沒有不在預期裡的。前三段另外跑過的 `html/webappapis/timers/`、`html/webappapis/scripting/`、`html/browsers/browsing-the-web/navigating-across-documents/`、`dom/nodes/`、`html/dom/reflection-*.html` 在它們的那一段之後沒有再動到。
- `test.py boundary` 沒跑：四段都沒有改跨 process 的訊息（`protocol` 只改了型別的轉換）。
- 視窗：被擋的 inline 的東西不顯示、不套用，看得到的只有 console 的訊息（`shell` 的端到端測試看了），`about:demo` 和情境沒有加。
- `reftest`、`scenarios`、`wdspec`、`matrix`、GC 的 `fuzz` 沒有在本機跑（每天的 CI 跑）。

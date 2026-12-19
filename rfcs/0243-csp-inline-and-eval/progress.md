# RFC 0243 的進度：CSP 的 inline 和 `eval`

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-19

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. inline 的 `<script>` 和 `<style>`：`site::csp` 的 inline 檢查和 hash、`dom` 的入口、違規的新欄位；`nonce` 的 slot、nonceable、隱藏 | 做完，等審核 | 2026-12-19 |
| 2. 屬性和 `javascript:`：事件屬性、`style` 屬性、`javascript:` URL、`'unsafe-hashes'` | 做完，等審核 | 2026-12-19 |
| 3. `eval` 和 wasm：V8 的兩個 callback、字串的 timer，文件和 worker | 做完，等審核 | 2026-12-19 |
| 4. `base-uri`；收 WPT；收尾 | 還沒開始 | |

## 驗收

照 `README.md` 的「動機」的六個目標，各步做完時填。

| 項目 | 怎麼驗證 |
| --- | --- |
| 1. inline 的 `<script>`（classic、module）和 `<style>` 照 `script-src-elem`、`style-src-elem` 查：`'unsafe-inline'`、nonce、hash、`'strict-dynamic'`（第 1 步） | `cargo test -p site --lib csp::`（inline 的五條規則、三種演算法、要算哪幾種 digest、console 的字）；`cargo test -p dom_js --test it csp::`（`an_inline_script_runs_only_as_its_documents_policy_lets_it`、`strict_dynamic_and_report_only_let_an_inline_script_run`、`an_inline_style_its_policy_refuses_has_no_sheet_and_an_error`、`inline_content_the_parser_made_is_told_where_it_is`）；`cargo test -p html --test it sink::`（parser 的 `<style>` 等文字收完才查）；WPT 的 `script-src/`、`style-src/`、`default-src/`、`script-src-attr-elem/` |
| 2. 事件屬性照 `script-src-attr`、`style` 屬性照 `style-src-attr`、`javascript:` URL 照 `script-src-elem` 查；hash 要有 `'unsafe-hashes'` 才算（第 2 步） | `cargo test -p site --lib csp::`（三種新的 inline 的指令、nonce 不算、`'strict-dynamic'`、`a_hash_lets_an_attribute_or_a_url_be_with_unsafe_hashes`、console 的字和 `'unsafe-hashes'` 的提醒）；`cargo test -p dom_js --test it csp::`（`an_event_handler_attribute_is_asked_as_it_is_set`、`an_event_handler_is_asked_of_script_src_attr_once`、`an_event_handler_set_without_asking_is_asked_as_it_is_compiled`、`the_parsers_event_handler_is_refused_as_it_is_set`、`a_style_attribute_its_policy_refuses_has_no_declarations`、`the_parsers_style_attribute_is_told_where_it_is`、`a_javascript_url_is_asked_as_it_starts_and_as_it_runs`、`an_iframes_javascript_src_is_asked_of_its_documents_policy`）；`window_open::window_open_to_a_javascript_url_its_openers_policy_refuses_goes_nowhere`；WPT 的 `script-src-attr-elem/`、`style-src-attr-elem/`、`unsafe-hashes/`（新視窗的 `javascript:` 的六份除外）、`navigation/`、`style-src/` 的 `style` 屬性的、`script-src/` 的事件屬性和 `javascript:` 的 |
| 3. `eval`、`new Function`、字串的 `setTimeout`／`setInterval` 沒有 `'unsafe-eval'` 時不准；`WebAssembly` 的編譯沒有 `'unsafe-eval'` 或 `'wasm-unsafe-eval'` 時不准；文件和 worker（第 3 步） | `cargo test -p site --lib csp::`（`a_string_or_wasm_is_asked_of_script_src`、`a_realm_asks_of_strings_while_a_policy_refuses_them`、`a_string_violation_is_told_as_chromium_tells_it`）；`cargo test -p bindings --test it code_generation::`；`cargo test -p dom_js --test it csp::`（`a_string_compiled_as_script_is_asked_of_script_src`、`a_realm_asks_of_strings_while_a_policy_refuses_them`、`a_string_timer_is_asked_as_it_is_made`、`a_string_timers_import_carries_its_makers_nonce`、`webassembly_is_asked_of_script_src`、`an_about_blank_iframe_asks_of_strings_as_its_parent`）；`worker::a_workers_strings_are_asked_of_its_own_policies`；WPT 的 `unsafe-eval/`（`tentative/` 除外）、`wasm-unsafe-eval/`（streaming、service worker、`postMessage` 的除外）、`script-src/` 的 `eval` 的、`inside-worker/` 的 `eval` 和字串的 `setTimeout`、`dynamic-import/string-compilation-*` |
| 4. `nonce` 是元素的內部 slot，header 的 policy 在時清掉屬性；有 dangling markup 跡象的不算（第 1 步） | `dom_js` 的 `csp::a_nonce_is_hidden_from_the_attribute_and_kept`、`a_nonce_of_a_script_an_attribute_may_have_swallowed_counts_for_nothing`、`a_nonce_the_parser_merges_into_the_body_is_hidden`、`scripts::a_scripts_requests_carry_its_nonce_and_parser_metadata`；`html` 的 `sink::a_nonce_of_an_element_markup_may_have_swallowed_counts_for_nothing`；`dom_api` 的 `link_style::a_sheet_its_documents_policy_refuses_is_handed_over_refused`；WPT 的 `nonce-hiding/`（MathML 和 SVG `<script>` 的除外）、`script-src/non-nonceable-elements.html` |
| 6. inline 的違規發在元素上，`blockedURI` 是 `inline`、`eval`、`wasm-eval`，`sample`；送出去的報告帶同樣的值（第 1 步的 inline 部分，第 2 步的屬性和 `javascript:`，第 3 步的 `eval`、wasm 和 script 做的、設的、發起的違規的位置） | `dom_js` 的 `csp::a_violation_by_an_element_gone_is_told_at_its_document`、`inline_violations_are_reported_once_each`；第 2 步的 `dom_js` 的 `csp::` 的測試的違規的目標（元素、不在文件裡的在 document、iframe 的 `src` 的在 iframe）和位置（parser 的事件屬性沒有、parser 的 `style` 屬性是 parser 的行）；`site` 的 `an_inline_violation_has_a_sample_with_report_sample`；`protocol` 的 `an_inline_violation_doesnt_cross`；WPT 的 `securitypolicyviolation/` 的 `*-sample*`、`targeting-for-inline-*`，`reporting/` 的 `report-uri-*`；第 3 步的 `dom_js` 的 `csp::inline_content_script_made_is_told_where_the_script_is` 和第 2 步的三個測試多的 script 的位置（`setAttribute` 的事件屬性、編譯時才查到的、script 發起的 `javascript:`）、`a_string_compiled_as_script_is_asked_of_script_src` 的位置和 report-only；WPT 的 `securitypolicyviolation/` 的 `blockeduri-eval`、`script-sample*`、`source-file-*`、`linenumber*`，`reporting/` 的 `report-only-unsafe-eval`、`report-multiple-violations-02` |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 第 1 步（2026-12-19，macOS、Apple Silicon）

- **新的測試**：`site` 的 inline 9 個（`csp::tests`）；`webcrypto` 的同步 digest 加進 NIST 向量的測試；`protocol` 的 `an_inline_violation_doesnt_cross`；`html` 的 `sink::` 4 個（parser 的 `<style>` 等文字收完才查、重複屬性和 dangling markup、fragment parser 的重複屬性、`<script>` 的行）；`dom_js` 的 `csp::` 10 個（script、style、strict-dynamic 和 report-only、違規的目標、nonce 的隱藏和 clone、nonceable 和外部 script、報告的去重、parser 做的元素的位置、併進 `<body>`、`<html>` 的 nonce）和 `scripts::a_scripts_requests_carry_its_nonce_and_parser_metadata` 多一個 IDL 設的 nonce 的 `modulepreload`。`dom_js` 的 `document_write::Page`（parser 照 host 那樣跑的頁面）開放給別的模組用。
- **Mutation test**（`mutate-1.toml`，52 條）：第一輪停在「`'unsafe-inline'` 的提醒沒有 nonce 和 hash 也說」：`'unsafe-inline'` 加 `'strict-dynamic'`、沒有 nonce 和 hash 時 script 被擋的訊息沒有測試，補在 `an_inline_violation_is_told_as_chromium_tells_it`。第二輪（`--keep-going`）沒抓到兩條：
  - `modulepreload` 的 nonce 讀屬性：測試裡屬性和 slot 一樣；補一個屬性是 `x`、IDL 設成 `jkl` 的 link，請求要帶 `jkl`。原本的測試指令（`modulepreload`）篩不到任何測試，基準 0 秒，改成那個測試的名字。
  - `hides_nonces` 不看文件有沒有 window：等價。有 policy 的文件一定是 frame 的（policy 只在 commit 時和 `<meta>` 加，`<meta>` 要文件有 window），所以把那個判斷拿掉，註解寫明理由；這一條從清單刪掉。
  - 之後重跑沒抓到的和相關的：51 條都抓到。
- **WPT**（`content-security-policy/` 的 `script-src/`、`style-src/`、`script-src-attr-elem/`、`securitypolicyviolation/`、`reporting/`、`reporting-api/`、`meta/`、`generic/`、`default-src/`，新收的 `nonce-hiding/`、`style-src-attr-elem/`；`html/dom/reflection-*.html`、`html/semantics/scripting-1/`、`dom/nodes/moveBefore/`）：
  - CSP 的目錄第一次跑有 43 個非預期的通過（子測試和整份的），35 份 `.ini` 整份刪掉。新的失敗是預期的：`blockeduri-inline.html` 從逾時變成列不對（已決定第 6 條），`targeting-for-inline-style-in-shadow-dom.html` 的行和列（script 做的元素沒有位置，第 3 步），`nonce-enforce-blocked.html` 逾時（裡面的 SVG `<script>` machopo 不跑，等不到它的違規），`script-src-1_1`、`1_2` 的事件屬性（第 2 步）。
  - `nonce-hiding/dangling-html-or-body.html` 一開始失敗：parser 把第二個 `<body>`、`<html>` 的屬性併進已有的元素時沒有隱藏 nonce。Chromium 的 `MergeAttributesFromTokenIntoElement` 併完呼叫 `HideNonce()`（2026-12-19 讀，逐字），照做（`Cx::attributes_merged`）之後通過。`nonces.html` 的 MathML 的 12 項失敗（沒有 `MathMLElement`，記進 `docs/limitations.md`），`svgscript-nonces-hidden*` 逾時（SVG `<script>`）。
  - `style-src-attr-elem/` 的兩個要 `style` 屬性被擋，第 2 步。
  - `html/dom/reflection-metadata.html`：`nonce` IDL 有了，`style.nonce` 的子測試都通過。
  - `html/semantics/scripting-1/the-script-element/module/dynamic-import/` 的 3 個新的失敗不是這次的改動造成的（沒有在 `main` 上重跑確認，依據是程式）：字串的 `setTimeout` 編譯時不帶 nonce（`dom_js` 的 `listeners.rs` 從來沒帶），裡面的 `import()` 被只准 nonce 的 `script-src` 擋（`string-compilation-nonce-classic`、`-module`）；`code-cache-nonce.html` 第二、三個 frame 的 `new Function` 的 `import()` 不帶自己 frame 的 nonce，原因還沒查。`import()` 的 CSP 檢查是 RFC 0239 加的，那時沒跑這個目錄，`.ini` 一直是舊的。標成預期失敗、附註解，記進 `docs/limitations.md`，第 3 步做字串的 timer 時一起看（README 的「待決定」）。同一個目錄的事件屬性的兩項跟著變成通過（`import()` 被擋，是規範要的）。
- **做到一半改的設計**（都改在 README 原本的段落）：被擋的 `<style>` 發 `error`（Chromium 和 WPT）；nonceable 的屬性檢查只對 script（規範；`<link` 也在規範裡，草稿寫成 Blink 才有，不對）；IDL 的 `nonce` 不要求有屬性（Chromium）；`type` 不是 CSS 的 `<style>` 不查；parser 做的 `<style>` 只在文件有 policy 時等文字收完；測試計畫拿掉每段量 `blink-perf`（和專案量測的規則不合）。
- **跑過的檢查**：`sanity.py` 的 `deps`、`spans`、`boundary`、`tla`、`unsafe`、`tests`、`numerics`、`docs`；`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`；`cargo test --workspace`：8546 個通過、0 個失敗、2 個略過。`test.py boundary` 沒跑：`protocol` 只改了型別的轉換（inline 的違規不轉成要過邊界的值），訊息的格式和 Browser 收訊息的程式沒變。

### 第 2 步（2026-12-19，macOS、Apple Silicon）

- **新的測試**：`site` 的 `a_hash_lets_an_attribute_or_a_url_be_with_unsafe_hashes`，另外 7 個 inline 的測試加上三種新的（指令、nonce 不算、`'strict-dynamic'`、要算的 digest、console 的字和 `'unsafe-hashes'` 的提醒、事件屬性和 URL 的訊息不算 digest）；`dom_js` 的 `csp::` 8 個（事件屬性設定時查、`script-src-attr` 和 report-only 只說一次、設定時沒問的編譯時查、parser 的事件屬性；被擋的 `style` 屬性沒有宣告、CSSOM 和複製、parser 的 `style` 屬性的位置和 user agent 的 shadow tree；`javascript:` 的兩次檢查和 decode、iframe 的 `src`、父頁的 policy 擋子 frame 的導覽）和 `window_open::window_open_to_a_javascript_url_its_openers_policy_refuses_goes_nowhere`。`dom` 的 `events::` 跟著 `set_uncompiled_handler` 多一個參數。
- **Mutation test**（`mutate-2.toml`，32 條）：第一輪（`--keep-going`）沒抓到三條：
  - 複製的、沒有視窗的文件裡的事件屬性設定時就查：測試裡 `<template>` 的 `innerHTML` 寫的屬性在 machopo 是用有視窗的文件設的，設定時本來就查了；複製的那個的違規事件在 task 裡發，那時元素已經連上了，看目標分不出是設定時還是編譯時查的。改成 `createHTMLDocument` 的文件和複製，設定之後、編譯之前才加 policy：沒問過的在編譯時被擋，mutant 讓它們照跑。
  - user agent 的 shadow tree 裡的 `style` 屬性也查：測試頁不做樣式更新，文字欄的 shadow tree 沒建，placeholder 的 `style` 沒設過；測試裡呼叫 `create_scheduled_shadow_trees`。
  - 之後重跑這三條和相關的三條：都抓到。`cargo fmt` 之後一條的 `from` 對不上，改了重跑，抓到。32 條都抓到。
- **WPT**（`content-security-policy/` 的 `script-src-attr-elem/`、`style-src-attr-elem/`、新收的 `unsafe-hashes/`、`navigation/`、`securitypolicyviolation/`、`style-src/`、`script-src/`、`reporting/`、`default-src/`、`generic/`、`meta/`、`nonce-hiding/`、`reporting-api/`、`frame-src/`、`inheritance/`）：
  - 24 份 `.ini` 整份刪掉、4 份改小，新收的 `unsafe-hashes/` 24 份裡 18 份通過。
  - 新的預期失敗：
    - `unsafe-hashes/` 的 6 份逾時：新視窗（`window.open`、`target=_blank`）的 `javascript:` 不跑，machopo 交給 Browser 載入。之前就是這樣，`docs/limitations.md` 沒寫，補上。
    - `style-src/inline-style-allowed-while-cloning-objects.sub.html` 的 19、20 和「non-HTML namespace」：Chromium 的 `-expected.txt`（2026-12-19 讀）一樣失敗，訊息逐字相同。被擋的 `style` 屬性留著、沒有宣告，和測試要的互相矛盾（第 12 項要 `ops.style.background` 是空的，第 19 項要它算出來的背景是紫色）。
    - `securitypolicyviolation/targeting-for-inline-handler-on-subframe-element.html` 從整份一項的 FAIL 變成行和列的四項 FAIL：script 設的事件屬性的違規沒有位置（第 3 步）。其他的 `targeting-for-inline-handler-*` 一樣停在行號。
  - `inheritance/` 的 6 份（blob、data 的 iframe 裡被擋的 inline `<script>` 的報告）通過：第 1 步做的，那時沒跑這個目錄。
  - 不更新預期再跑一次，加上 `html/webappapis/scripting/events/`、`html/browsers/browsing-the-web/navigating-across-documents/`、`dom/nodes/`：CSP 的目錄沒有非預期的結果。另外 6 項非預期的通過不是這次的改動：`dom/nodes/` 的 5 份和 `failure-check-sequence.https.html` 的 `.ini` 是之前沒更新的，例如 `remove-unscopable.html` 的是 11 月的初始 commit 留下的，unscopables 在 12 月 15 日做了。一起更新。
- **做到一半改的設計**：RFC 的 `javascript:` 寫明違規發在被導覽的 iframe 上（Chromium 的 `DeprecatedLocalOwner()`），新視窗的只查 opener 的。
- **跑過的檢查**：`sanity.py` 的 `deps`、`spans`、`boundary`、`tla`、`unsafe`、`tests`、`numerics`、`docs`；`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`；`cargo test --workspace --no-fail-fast`：8556 個通過、0 個失敗、2 個略過。第一次跑（沒有 `--no-fail-fast`）停在 `shell` 的 `webdriver::frames_of_another_site_are_worked_in`，單獨重跑三次都通過，是之前幾份 RFC 記過的負載下的不穩定。`test.py boundary` 沒跑：沒有改跨 process 的訊息。

### 第 3 步（2026-12-19，macOS、Apple Silicon）

- **新的測試**：`site` 的 3 個（管它的清單和 `'wasm-unsafe-eval'`、realm 要不要每次問、console 的字和 `sample`）；`bindings` 的 `code_generation::a_realm_asks_of_strings_only_while_it_compiles_none_unasked`（開關打開時不問、不是字串的不問、WebAssembly 每次問）；`dom_js` 的 `csp::` 7 個（`eval` 和 `Function` 的違規和位置、report-only；realm 的開關跟著 policy：`<meta>`、header、拿掉、同一個操作裡和 `<meta>` 一起插入的 script、parser 的 `<meta>` 之後的 script 和之前排的 timer；字串的 timer 在建立時查；字串的 timer 的 `import()` 帶建立它的 script 的 nonce；WebAssembly；script 做的 inline 元素的位置；`about:blank` 的 iframe 照 parent 的）和 `worker::a_workers_strings_are_asked_of_its_own_policies`；第 2 步的三個測試加上 script 的位置（`setAttribute` 的事件屬性、編譯時才查到的、script 發起的 `javascript:`）。`dom_js` 的測試頁多了 `exec`、`value`（直接跑 classic script，不經過 `eval`），policy 不准 `eval` 之後的 helper 改用它們。
- **Mutation test**（`mutate-3.toml`，28 條）：第一輪停在「字串的 `sample` 不看 `'report-sample'`」：`site` 的測試沒有看沒有 `'report-sample'` 時 `sample` 是空的，補上。第二輪（`--keep-going`）沒抓到「parser 插入 `<meta>` 時不重設 realm」（parser 插入元素之後要不要馬上跑元素的步驟，也看 realm 有沒有要重設）：測試裡 `<meta>` 之後的 `<script>` 跑之前本來就重設了；補了一個 `<meta>` 之前排的 timer，在 `<meta>` 之後跑 `eval`，還是抓不到。等價：parser 插入 `<meta>` 之後跑 script 的入口都先回報 DOM 的位元（parser 的 `<script>` 由 engine 跑之前、custom element 的建構子之前的 microtask checkpoint、parser 的 task 結束的 checkpoint），設 `ELEMENTS` 就夠。把那個判斷拿掉，註解寫明理由，這一條從清單刪掉；timer 的那段測試留著。清單上的 28 條在第二輪都抓到；`cargo fmt` 之後 `from` 都還對得上。
- **WPT**（`content-security-policy/` 新收的 `unsafe-eval/`、`wasm-unsafe-eval/`，`script-src/`、`securitypolicyviolation/`、`inside-worker/`、`generic/`、`default-src/`、`reporting/`、`reporting-api/`、`inheritance/`、`meta/`、`nonce-hiding/`、`script-src-attr-elem/`、`unsafe-hashes/`、`worker-src/`、`navigation/`、`style-src/`、`style-src-attr-elem/`；`html/semantics/scripting-1/the-script-element/module/dynamic-import/`、`html/webappapis/timers/`、`html/webappapis/scripting/`）：
  - `unsafe-eval/` 的 11 份都通過；`tentative/` 的 4 份（`eval` 的 hash，Chromium 在 flag 後面）預期失敗。
  - `wasm-unsafe-eval/` 在視窗、dedicated worker、shared worker 裡不用 streaming 的都通過。預期失敗的：`compileStreaming`、`instantiateStreaming`（machopo 沒有）；service worker 的（沒有 service worker）；`postMessage-wasm-module.html` 逾時（`postMessage` 收到的 `Module` 不查，Chromium 也不查；agent 查到 Edge 也逾時）。
  - 35 份 `.ini` 整份刪掉（`script-src/` 11、`securitypolicyviolation/` 13、`dynamic-import/` 8、`reporting/` 2、`generic/` 1），6 份改小或改註解。`securitypolicyviolation/` 的 `targeting-for-inline-*` 的行和列、`blockeduri-eval`、`script-sample*`、`source-file-*`、`linenumber*` 通過，第 1、2 步留下的位置的預期失敗都清掉了。
  - `dynamic-import/` 的 `string-compilation-*` 的 `setTimeout` 那幾項通過（nonce、base URL、credentials、別的文件的）。`code-cache-nonce.html` 和 `code-cache-base-url.html` 還是失敗：原因是 V8 的 compilation cache（README 的已決定第 14 條的查的結果），`MACHOPO_V8_FLAGS=--no-compilation-cache` 時兩份都通過；預期的註解寫上原因，記進 `docs/limitations.md`。
  - `inheritance/blob-url-inherits-from-initiator.sub.html`：兩項都會通過，但跨 origin 的那一項的 popup 有時來不及回報，整份逾時（跑三次，一次兩項都通過、兩次逾時；改之前也是這樣），預期寫成 `[TIMEOUT, OK]`、`[TIMEOUT, PASS]`。
  - `reporting/report-clips-sample.https.html` 還是失敗：它要的是 Trusted Types 的違規，不是 `eval`，改註解。
  - 不更新預期再跑三次（`script-src/`、`securitypolicyviolation/`、`inside-worker/`、`generic/`、`reporting/`、`inheritance/`、`script-src-attr-elem/`、`unsafe-hashes/`、`navigation/`、`default-src/`、`meta/`、新收的兩個目錄、`dynamic-import/`、`html/webappapis/timers/`）：第一次 `inheritance/inheritance-from-initiator.sub.html?scheme=blob` 的 5 項失敗（blob 的文件載入的圖不是剛好一張：它查的是 `img-src` 的繼承，這一步沒有動），那次接在建置後面、機器還忙著；單獨跑三次、整組再跑兩次都通過，記成負載下的不穩定，預期不改。其餘沒有非預期的結果。
- **做到一半改的設計**（都改在 README 原本的段落）：policy 變了時重算 realm 的開關：草稿寫兩個 setter、記 execution context、跑 script 之前重算，做的時候 `<meta>` 也經過同一個 setter，記文件、在 DOM 操作結束時重算就夠（同一個操作裡 script 的步驟跑的 script 和 iframe 的步驟做的 `about:blank` 照新的，parser 的 `<meta>` 在它之後第一次跑 script 之前）。字串的 timer 的 parser metadata 是 not-parser-inserted（規範），草稿寫帶呼叫者的。`dom` 裡查到的違規的位置：事件的 task 照樣先排，engine 在操作結束時補上位置才做值和報告；`update_elements` 裡 script 的步驟跑的 script 做的違規比呼叫的位元晚，engine 另外問 DOM 有沒有等位置的違規。
- **跑過的檢查**：`sanity.py` 的 `unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`、`tla`；`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`；`cargo test --workspace --no-fail-fast`：8568 個通過、0 個失敗、2 個略過。`test.py boundary` 沒跑：沒有改跨 process 的訊息。

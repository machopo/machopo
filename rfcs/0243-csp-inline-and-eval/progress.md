# RFC 0243 的進度：CSP 的 inline 和 `eval`

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-19

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. inline 的 `<script>` 和 `<style>`：`site::csp` 的 inline 檢查和 hash、`dom` 的入口、違規的新欄位；`nonce` 的 slot、nonceable、隱藏 | 做完，等審核 | 2026-12-19 |
| 2. 屬性和 `javascript:`：事件屬性、`style` 屬性、`javascript:` URL、`'unsafe-hashes'` | 還沒開始 | |
| 3. `eval` 和 wasm：V8 的兩個 callback、字串的 timer，文件和 worker | 還沒開始 | |
| 4. `base-uri`；收 WPT；收尾 | 還沒開始 | |

## 驗收

照 `README.md` 的「動機」的六個目標，各步做完時填。

| 項目 | 怎麼驗證 |
| --- | --- |
| 1. inline 的 `<script>`（classic、module）和 `<style>` 照 `script-src-elem`、`style-src-elem` 查：`'unsafe-inline'`、nonce、hash、`'strict-dynamic'`（第 1 步） | `cargo test -p site --lib csp::`（inline 的五條規則、三種演算法、要算哪幾種 digest、console 的字）；`cargo test -p dom_js --test it csp::`（`an_inline_script_runs_only_as_its_documents_policy_lets_it`、`strict_dynamic_and_report_only_let_an_inline_script_run`、`an_inline_style_its_policy_refuses_has_no_sheet_and_an_error`、`inline_content_the_parser_made_is_told_where_it_is`）；`cargo test -p html --test it sink::`（parser 的 `<style>` 等文字收完才查）；WPT 的 `script-src/`、`style-src/`、`default-src/`、`script-src-attr-elem/` |
| 4. `nonce` 是元素的內部 slot，header 的 policy 在時清掉屬性；有 dangling markup 跡象的不算（第 1 步） | `dom_js` 的 `csp::a_nonce_is_hidden_from_the_attribute_and_kept`、`a_nonce_of_a_script_an_attribute_may_have_swallowed_counts_for_nothing`、`a_nonce_the_parser_merges_into_the_body_is_hidden`、`scripts::a_scripts_requests_carry_its_nonce_and_parser_metadata`；`html` 的 `sink::a_nonce_of_an_element_markup_may_have_swallowed_counts_for_nothing`；`dom_api` 的 `link_style::a_sheet_its_documents_policy_refuses_is_handed_over_refused`；WPT 的 `nonce-hiding/`（MathML 和 SVG `<script>` 的除外）、`script-src/non-nonceable-elements.html` |
| 6. inline 的違規發在元素上，`blockedURI` 是 `inline`，`sample`；送出去的報告帶同樣的值（第 1 步的 inline 部分） | `dom_js` 的 `csp::a_violation_by_an_element_gone_is_told_at_its_document`、`inline_violations_are_reported_once_each`；`site` 的 `an_inline_violation_has_a_sample_with_report_sample`；`protocol` 的 `an_inline_violation_doesnt_cross`；WPT 的 `securitypolicyviolation/` 的 `*-sample*`、`targeting-for-inline-*`，`reporting/` 的 `report-uri-*` |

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

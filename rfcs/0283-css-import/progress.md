# RFC 0283 的進度：`@import`

<!-- 設計理由寫在 README.md，查證寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-30

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 解析、cascade、`CSSImportRule`（內容由測試塞，還不載入） | ✅ | 2026-12-30 |
| 2 載入：請求、擋住 render 和 script、循環、CSP、referrer、`load` 和 `error` | | |
| 3 改匯入的 sheet、`insertRule('@import')`、DevTools、Resource Timing | | |
| 4 重複的匯入和收尾 | | |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 解析 | 每一種條件單獨和一起、寫錯的、寫出來再解析一次是同一條 | `cargo test -p css import::`，`test.py wpt css/css-cascade/parsing` |
| | `supports()` 不成立的沒有 sheet，也收不到 | `cargo test -p css import::` |
| | 位置：前面只能有 `@layer` 的 statement；丟掉的規則不算；constructed sheet 沒有 | `cargo test -p css import::` |
| Cascade | 匯入的規則在 `@import` 的位置；巢狀匯入；media 跟著 viewport 變 | `cargo test -p css import::`，`cargo test -p style --test it imports::` |
| | layer（還沒載入時就登記）、`scope()`（巢狀的兩層都要成立） | 同上 |
| | `@keyframes`、`@font-face`、`@property` 也算 | 同上 |
| 失效 | 一份匯入來了或改了，只重算它的規則配得到的；media 不符的不重算 | `cargo test -p style --test it imports::`，`cargo test -p style --lib rule_set_invalidation` |
| CSSOM | `CSSImportRule` 的成員、`insertRule` 和 `deleteRule` 的位置 | `cargo test -p dom_js --test it style_sheets::import`，`test.py wpt css/cssom` |
| | 匯入的 `CSSStyleSheet`：每次同一個、`ownerRule`、`parentStyleSheet`、`href`、`media` 是同一個物件、別的 origin 的讀不到、經過 GC 還在 | `cargo test -p dom_js --test it style_sheets::imported` |
| | 改匯入的 sheet 一路換到最外面，但不算改了最外面的原文；`FontFace` 改 descriptor 找得到匯入的 `@font-face` | `cargo test -p dom --test it sheets::` |

## 做過的檢查

### 第 1 段（2026-12-30，macOS，Apple M4）

**新的測試**：`css` 的 `import.rs` 11 個，`style` 的 `imports.rs` 8 個和 `rule_set_invalidation` 1 個，`dom` 的 `sheets.rs` 2 個，`dom_js` 的 `style_sheets.rs` 3 個。`style_resolver` 的兩個舊測試改了期待：`@import` 現在留著。

**WPT**：`css/cssom` 和 `css/css-cascade` 沒有退步，69 個子測試從失敗變成通過；新加進清單的 `css/css-cascade/parsing/layer-import-parsing.html`、`supports-import-parsing.html` 整份通過；`CSSStyleSheet-constructable-disallow-import.tentative.html` 不再停用，4 個都過。另外跑了清單裡用到 `@import` 的其他目錄（`css/CSS2/cascade`、`css/css-conditional`、`css/mediaqueries`、`css/css-nesting`、`css/css-font-loading`、`css/css-shadow`、`css/css-text/letter-spacing`、`html/semantics/document-metadata`、`css-module`、`content-security-policy/style-src`、`shadow-dom/declarative`、`resource-timing` 的兩份）：3568 項，沒有退步。`CSSImportRule-layer-media.html` 和 `CSSImportRule-layer-false-positive.html` 等 `<style>` 的 `load`，第 2 段才能開；後一份的案例先寫進單元測試。

**Mutation test**：規格是 `mutants-1.toml`。第一輪 60 條，抓到 55，沒抓到 4，編不過 1：

| 弄壞什麼 | 處理 |
| --- | --- |
| 找匯入時遇到 `@layer` 的 statement 就停 | 補測試（`a_sheet_comes_to_its_import`） |
| 巢狀的 `@import … layer(x)` 登記成最外層的 layer | 補測試（`imported_rules_are_in_their_imports_layer`） |
| 同一條匯入的 media 換了照樣往裡面比 | 檢查是多的：兩邊都符合時，往裡面比才準。拿掉 |
| 同一側出現兩次的匯入照樣往裡面比 | 檢查是多的：規則出現兩次時，後面的比對本來就不抵銷。拿掉 |
| `MediaList` 給空的 media（編不過） | 改寫 |

改完後規格剩 58 條，全部抓到（重跑了改過的 5 條）。

**順手修的**：認不得的 media function（例如 `@media  foo(x)`）序列化時，前面會多一個空白。

**找到、沒有動的**：`html/semantics/document-metadata/the-link-element/document-without-browsing-context.html` 的 2 個子測試現在會過，預期還寫著失敗。它的樣式表沒有 `@import`，不是這一段造成的。

**跑過的檢查**：`cargo test --workspace` 11066 個通過、13 個略過、1 個失敗（下一段）；`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的 `deps`、`spans`、`boundary`、`tla`、`unsafe`、`tests`、`numerics`、`docs` 都通過。

**不穩定的測試**：失敗的是 `bindings` 的 `cpu_profiles::idle_and_busy_out_of_script`，和這一段無關（`bindings` 用到的 crate 都沒有改）。它要每段 100 ms 至少有 30 個取樣；和同一個執行檔的其他測試一起跑時，第一段只有 26 到 29 個，狀態的順序是對的。單獨跑 40 次都過，整個執行檔跑 20 次失敗 5 次，`--test-threads=1` 跑 6 次都過。還沒修。

**沒做的**：這一段在網頁上看不出差別（還不下載），所以沒有加情境和 `about:demo`，等第 2 段。

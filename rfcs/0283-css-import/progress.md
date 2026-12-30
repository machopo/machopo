# RFC 0283 的進度：`@import`

<!-- 設計理由寫在 README.md，查證寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-30

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 解析、cascade、`CSSImportRule`（內容由測試塞，還不載入） | ✅ | 2026-12-30 |
| 2a `<link media>` 不符時不擋 render | ✅ | 2026-12-30 |
| 2b 載入：請求、擋住 render 和 script、循環、CSP、referrer、`load` 和 `error` | ✅ | 2026-12-30 |
| 3 改匯入的 sheet、`insertRule('@import')`、DevTools | ✅ | 2026-12-30 |
| 3b script 加的樣式表不擋畫面 | ✅ | 2026-12-30 |
| 4a 同一份樣式表正在下載時，等同一個回應、共用內容 | ✅ | 2026-12-30 |
| 4b 文件已經載入過的再用一次，和收尾 | ✅ | 2026-12-30 |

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
| 載入 | media 不符的 `<link>` 照樣下載，但不擋 render 和 script；`onload` 改了 `media` 就套用 | `cargo test -p dom_api --test it link_style::`，`cargo test -p shell --test it network::a_sheet_of_other_media` |
| | 匯入的規則照 `@import` 的先後，不管哪一份先到；網址對自己那份 sheet 解析；巢狀的 | `cargo test -p shell --test it css_imports::rules_apply` |
| | 擋住 render 和 parser 的 script，跟最外面的元素一樣；一路上任何一層的 media 不符就不擋；文件的 `load` 等每一份 | `cargo test -p dom_api --test it link_style::`，`cargo test -p shell --test it css_imports::` |
| | script 加的 `<link>`、`<style>` 的 `@import` 和 `insertRule` 的 `@import` 不擋畫面，也不擋 parser 的 script；parser 做的照樣擋，它匯入的來得再晚也擋 | `cargo test -p dom_api --test it link_style::rendering_waits`，`cargo test -p shell --test it css_imports::what_script`，`cargo test -p shell --test it network::` |
| | 循環（照要的網址和轉址後的網址，不看 fragment）和第 128 層以下的不送，不算失敗 | `cargo test -p css import::`，`cargo test -p shell --test it css_imports::imports_are_fetched_so_deep` |
| | referrer、referrer policy、CSP（含轉址之後）、編碼照匯入它的 sheet；別的 origin 的讀不到 | `cargo test -p shell --test it css_imports::`，`test.py wpt referrer-policy/css-integration content-security-policy/style-src` |
| | `<style>` 和 `<link>` 的 `load`、`error`：全部來了才一次；`<style>` 每次改了文字都有 | `cargo test -p dom --test it imports::`，`cargo test -p shell --test it css_imports::`，`test.py wpt html/semantics/document-metadata` |
| | 文字換了、`@import` 刪了、元素拿走時取消下載 | `cargo test -p shell --test it unwanted_loads::imports` |
| | Resource Timing 的 `initiatorType` 是 `css`，巢狀的也是；別的 origin 的 sheet 匯入的不列 | `cargo test -p dom_api --test it link_style::`，`test.py wpt resource-timing` |
| | 在視窗裡：匯入的主題、換主題、從 HTTP 載入的頁面 | `test.py scenarios css-imports` |
| | 正在下載的同一份只送一次：很多個 shadow root 的 `<link>` 和 `@import` 一起等，各自有 `load`、各自改各自的；拿掉一個不影響別的，全部拿掉才取消；script 先要、parser 的後來加入時，照 parser 的擋 script 和畫面 | `cargo test -p dom --test it link_sheets::`，`cargo test -p dom --test it unwanted_loads::`，`cargo test -p shell --test it css_imports::a_sheet`，`cargo test -p shell --test it css_imports::a_document_that_goes` |
| | 不合併的：CORS、nonce、`integrity`、編碼的 fallback、升級 `https`、頁面能不能從 Resource Timing 看到不同的，和 CSP 擋掉的 | `cargo test -p dom --test it link_sheets::`，`cargo test -p dom_api --test it link_style::one_request` |
| | 原本同一份內容的，匯入的來了之後還是同一份，中間的每一層也是；同一條 `@import` 在兩個位置時各自是各自的 | `cargo test -p css import::`，`cargo test -p dom --test it imports::sheets_that_wait` |
| | 文件載入過的再用：`load` 之前一律用、之後看新鮮不新鮮，`no-store` 和 `blob:` 每次重抓；直接用的不送請求、`load` 是之後的 task；它匯入的照樣擋 script 和畫面 | `cargo test -p dom --test it loaded_sheets::`，`cargo test -p dom_api --test it link_style::`，`cargo test -p shell --test it css_imports::a_` |
| | 要法不同的（CORS、nonce、`integrity`……）和 CSP 擋掉的不用；轉址來的在文件多了 CSP 之後重抓 | `cargo test -p dom --test it loaded_sheets::` |
| | 過期的回頭問，內容一樣時還是同一份；沒有元素在用的只留 2 MiB 文字 | `cargo test -p dom --test it loaded_sheets::` |
| | 新鮮到什麼時候：`net` 照 cache 的標頭算，從 cache 來的也一樣，轉址來的不算新鮮 | `cargo test -p net http_cache::` |
| | `Clear-Site-Data: "cache"` 和 DevTools 關掉 cache 之後重抓 | `cargo test -p shell --test it css_imports::a_cleared_cache`，`cargo test -p shell --test it devtools_network::a_loaded` |
| CSSOM | `CSSImportRule` 的成員、`insertRule` 和 `deleteRule` 的位置 | `cargo test -p dom_js --test it style_sheets::import`，`test.py wpt css/cssom` |
| | 匯入的 `CSSStyleSheet`：每次同一個、`ownerRule`、`parentStyleSheet`、`href`、`media` 是同一個物件、別的 origin 的讀不到、經過 GC 還在 | `cargo test -p dom_js --test it style_sheets::imported` |
| | 改匯入的 sheet 一路換到最外面，但不算改了最外面的原文；`FontFace` 改 descriptor 找得到匯入的 `@font-face` | `cargo test -p dom --test it sheets::` |
| | `insertRule('@import')` 會下載：插在 `<style>`、`<link>`、匯入的 sheet 裡；來了再觸發一次 `load` 或 `error`；馬上刪掉的、不屬於任何元素的 sheet 裡的不抓；改過的 sheet 之後再來東西，改的還在 | `cargo test -p dom --test it imports::an_import_script`，`cargo test -p shell --test it css_imports::an_import_script`，`test.py wpt css/cssom/insertRule-from-script.html` |
| | 匯入的 sheet 的 `disabled` 讀得回來、沒有效果；最外面的關掉就全部關掉 | `cargo test -p shell --test it css_imports::an_import_script` |
| DevTools | 每份 sheet 後面跟著它匯入的，載入失敗的也列；原文是載入的回應；規則和 `@keyframes` 標在自己的 sheet 和位置上；`@import` 的 media | `cargo test -p shell --test it devtools_css::imported_sheets_are_told_with` |
| | 匯入的來了、改了、刪了時告知，匯入它的那份不算改了；`insertRule` 加的也列 | `cargo test -p shell --test it devtools_css::imported_sheets_coming` |
| | 同一份匯入兩次時是兩份 sheet，元素配到的規則各自標在自己那一份，media 不符的跳過 | `cargo test -p shell --test it devtools_css::a_sheet_imported_twice` |
| | DevTools 打開之前就載入的，原文再抓一次：不用 CORS，編碼照原來的 | `cargo test -p shell --test it devtools_css::imported_sheets_loaded` |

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

### 第 2a 段（2026-12-30，macOS，Apple M4）

**改了什麼**：`send_sheet_fetches` 在 `<link>` 的 media 不符時，`blocks_render` 也是 false；原本只有 `blocks_scripts` 看 media。

**新的測試**：`shell` 的 `network::a_sheet_of_other_media_doesnt_block_rendering`；`dom_api` 的 `link_style` 兩個測試改了期待。

**Mutation test**：`mutants-2.toml` 的 4 條。第一輪漏掉 1 條：頁面的測試用 `requestAnimationFrame` 當成「畫出來了」，但被擋住的頁面照樣執行它的 callback。改用 `ResizeObserver` 之後抓到。

**跑過的檢查**：`dom`、`dom_api` 全部的測試；`shell` 的 `documents`、`geometry`、`resource_timing`、`network`、`unwanted_loads` 219 個；三個 crate 的 clippy；WPT 的 `css/mediaqueries` 和 `the-link-element` 54 項，沒有退步（非預期的只有第 1 段記的那份過時的預期）。

**找到、沒有動的**：一份 CSS 裡的 `@media` 巢狀 4000 層會用完 8 MiB 的 stack（3000 層沒事），和 `@import` 無關，還沒處理。直接呼叫 `css` 量的，沒有在真的頁面上試。

### 第 2b 段（2026-12-30，macOS，Apple M4）

**新的測試**：`css` 的 `import.rs` 5 個，`dom` 的 `imports.rs` 8 個，`dom_api` 的 `link_style.rs` 4 個，`html` 的 `sink.rs` 2 個，`shell` 的 `css_imports.rs` 11 個、`network.rs` 和 `unwanted_loads.rs` 各 1 個，情境 `css-imports`。

**WPT**：清單裡用到 `@import` 的，和 `css/cssom`、`css/css-cascade`、`css/CSS2/cascade`、`css/css-conditional`、`css/mediaqueries`、`css/css-shadow`、`html/semantics/document-metadata`、`content-security-policy/style-src`、`resource-timing`，一共 1388 個測試，沒有退步，39 項從失敗變成通過。`CSSImportRule-layer-media.html` 和 `CSSImportRule-layer-false-positive.html` 不再停用，都過。清單新加 136 個測試（`details.md` 的「WPT」），只有兩個檔案有過不了的：`import-conditions.html` 6 項（`supports()` 的 `font-tech()`、`font-format()`、`at-rule()` 還沒有），`style-element-media-match-block-script.html`（下面的 `Content-Type`）。

**Mutation test**：`mutants-2.toml` 的 71 條（4 條是第 2a 段的）。第一輪漏掉 6 條，補了測試之後都抓到：

- 兩個文字一樣的 `<style>` 共用解析好的內容，把一個的請求算到另一個頭上：沒有測試有兩個一樣的。
- 只有巢狀那一層還沒來時，也算還沒載入完。
- 一次讀完的文件，結尾還開著的 SVG `<style>`。
- XML parser 做的 `<style>` 也要記成 parser 做的（才會擋 script）。
- `<link>` 的 sheet 來了、再看它匯入什麼時，不再要一次 `<link>` 自己的。
- 匯入的 sheet 循環時，元素的 `load` 要在被它擋住的 script 之前。

**順手修的**：

- `<link>` 插入之後，同一個 task 裡 script 讓頁面排版過（例如讀 `getComputedStyle`），它的請求一直不送；在 `<iframe>` 的 `load` 事件裡加進文件的 `<link>` 也是。請求改從文件的清單找之後都好了。
- 有 CSP 的文件裡，HTML 裡直接寫的 SVG `<style>` 一直沒有 sheet：它要等 parser 讀完它的文字，但 html5ever 對 SVG 的元素不說讀完了。現在 parser 自己看。

**找到、沒有動的**：回應沒有 `Content-Type` 的 stylesheet 當成不是 CSS，Chrome 和 Firefox 照樣套用。`<link>` 本來就這樣，寫進 `docs/limitations.md` 了。

**跑過的檢查**：`cargo test --workspace` 11100 個通過、13 個略過、沒有失敗（第 1 段的不穩定測試這次也過了，還沒修）；`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的 `deps`、`spans`、`boundary`、`tla`、`unsafe`、`tests`、`numerics`、`docs` 都通過；`test.py scenarios css-imports` 通過；上面列的 WPT 目錄（1367 個測試）照新的預期再跑一次，沒有退步；和預期不同的只有 5 個本來就過時、和 `@import` 無關的（現在會過，預期還寫著失敗：`document-without-browsing-context.html`，`css/css-shadow` 的 `host-is-002`、`-005`、`-006`、`host-multiple-003`），沒有動。

**留到第 3 段的**：`insertRule('@import …')` 加進去的還不下載。DevTools 的 stylesheet 清單沒有匯入的 sheet；`<link>` 匯入的到了之後，留給 DevTools 的原文會丟掉，看的時候再抓一次。

### 第 3 段（2026-12-30，macOS，Apple M4）

**改了什麼**：

- `insertRule` 加的 `@import` 會下載，插在 `<style>`、`<link>` 或匯入的 sheet 裡都是。事件、擋不擋、CSP、循環、取消走的是第 2 段那條路。
- DevTools 的清單列出匯入的 sheet，規則和 `@keyframes` 標在自己的 sheet 和位置上，`@import` 的 media 列在規則上。
- `<link>` 匯入的到了之後，留給 DevTools 的原文不再丟掉（第 2 段留下的）；匯入的 sheet 的原文也留著。

**和設計不同的**：`RuleSet` 不加「規則是哪一份匯入的」的對照，DevTools 問的時候再找（`README.md` 的「2. Cascade：建 `RuleSet` 時展開」）。

**新的測試**：`css` 的 `import.rs` 1 個，`dom` 的 `imports.rs` 1 個，`shell` 的 `css_imports.rs` 1 個、`devtools_css.rs` 4 個。

**WPT**：`css/cssom/insertRule-from-script.html` 從失敗變成通過，拿掉它的 `.ini`。`css/cssom`、`css/css-cascade`、`css/CSS2`、`css/css-conditional`、`css/mediaqueries`、`css/css-nesting`、`css/css-font-loading`、`css/css-shadow`、`css/css-text/letter-spacing`、`css-module`、`html/semantics/document-metadata`、`html/semantics/interactions-of-styling-and-scripting`、`html/links/stylesheet`、`content-security-policy/style-src`、`referrer-policy/css-integration`、`shadow-dom/declarative`、`resource-timing`，一共 3533 個測試，沒有這一段造成的退步。和預期不同的：

- 現在會過、預期還寫著失敗的：第 2 段列的 5 個，和 `css/CSS2` 的 `new-fc-beside-adjoining-float`、`new-fc-separates-from-float-2`、`clear-on-parent-and-child`、`margin-collapse-009`、`table-anonymous-objects-214`。都沒有動。
- 失敗的：`css/CSS2/floats/float-nowrap-8`、`-9`。沒有 script 也沒有 `@import`，在 `main` 上就不過（[RFC 0280](../0280-css-paint-gaps/progress.md) 記過）。

**Mutation test**：`mutants-3.toml`。第一輪 20 條，抓到 19。漏掉的那條是多餘的比較（沒改過的 sheet，id 一樣出處就一樣），拿掉之後剩 19 條，全部抓到（重跑了改過的 3 條）。

**找到、沒有動的**：頁面畫出來之後，script 加的 `<link>` 或 `insertRule` 加的 `@import` 還沒來時，整頁的畫面停住；Chromium 不會。`<link>` 本來就這樣，寫進 `docs/limitations.md` 了。

**跑過的檢查**：`cargo test --workspace` 11107 個通過、13 個略過、沒有失敗；`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的 `deps`、`spans`、`boundary`、`tla`、`unsafe`、`tests`、`numerics`、`docs` 都通過；`test.py scenarios css-imports` 通過。

**沒做的**：真的 DevTools 前端沒有看過，只測了協定；由使用者手動看。

### 第 3b 段（2026-12-30，macOS，Apple M4）

第 3 段「找到、沒有動的」那一項，使用者決定先修（`README.md` 的「已決定的事項」第 5 條）。

**改了什麼**：擋不擋 render 在元素列進「要抓 sheet」的清單時決定：parser 做的，parser 又還在跑。不在送出請求時才看，因為小的文件一次就 parse 完，送的時候 parser 已經停了。擋住 render 的那份來了之後，它匯入的也擋。擋 script 的條件沒有變。

**改了的舊測試**：原本拿 script 加的 `<link>` 當成「擋住畫面」的樣式表，現在那種不擋了。

- `network::a_child_frames_sheet_asked_for_later_blocks_its_rendering` 守的就是舊的行為，反過來寫成 `a_child_frames_sheet_script_asks_for_holds_no_frame`。「擋住時留著上一次的排版」還有 `renderer` 的 `a_child_frame_whose_rendering_is_blocked_waits` 守著。
- `network::a_frames_media_queries_before_its_link_loads_leave_it_unstyled` 和 `geometry::a_render_blocked_document` 改用 HTML 裡的 `<link>`。
- `browser` 的 `navigation::links::an_ack_waits_through_render_blocking` 和 `a_compositor_scroll_is_acked_while_rendering_is_blocked` 要畫出來之後又被擋住的頁面：點了之後改用 `document.write()` 重寫整頁，帶一個慢的 `<link>`。
- `devtools_css::imported_sheets_coming_and_going_are_told` 不再需要 `media=print`。

**新的測試**：`dom_api` 的 `link_style.rs` 1 個，`shell` 的 `css_imports.rs` 1 個、`network.rs` 1 個。

**WPT**：兩輪，沒有這一段造成的退步。

- 第一輪 19,851 項：`css/cssom`、`css/css-cascade`、`css/css-values`、`css/mediaqueries`、`content-security-policy` 的樣式和字型、`preload`、`resource-timing`、`navigation-timing` 等。失敗的一項是 `document-write/module-tla-import.html`：單獨跑時改之前的版本也是 6 次都不過，在整個目錄裡跑則時過時不過，頁面裡沒有樣式表。
- 第二輪（最後的版本）44,469 項：上面和樣式表有關的，加上 `css/css-transitions`、`css/css-animations`、`css/css-fonts`、`css/css-shadow`、`html/semantics/scripting-1`、`shadow-dom`、`dom/nodes`、`intersection-observer`、`resize-observer` 等。沒有失敗的；11 個測試現在會過、預期還寫著失敗，沒有動。
- `html/dom/render-blocking` 試跑過，不加進清單：要 `blocking` 屬性，或 `PerformancePaintTiming`，兩個都還沒有。

**Mutation test**：`mutants-3b.toml` 11 條，全部抓到。

**跑過的檢查**：`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的 8 項、`test.py scenarios css-imports subresource-integrity` 都通過。`cargo test --workspace` 跑了兩次：

- 第一次失敗 5 個。2 個是上面 `browser` 的那兩個，改好了。`ipc` 的 `inherited_pipe::children_started_at_once_…` 單獨跑 40 次失敗 1 次，以前就記過（[RFC 0178](../0178-dedicated-worker-begin-frame-raf/progress.md)），`ipc` 也不依賴這次改的 crate。`shell` 的 `video_decoders::whatever_a_renderer_does_…`（每次用新的 seed）單獨跑 12 次都過，沒有查原因。最後一個見下一項。
- 第二次 11109 個通過、13 個略過、失敗 1 個：`renderer` 的 `resource_timing::tests::a_loads_times`，整個 binary 一起跑時 6 次都失敗。測試拿兩個不同的時鐘比，前後各讀一次，差約 1 µs，卻一點誤差都不容許。改成容許 5 ms，之後整個 `renderer` 的 binary 跑 10 次都過；沒有再跑一次整個 workspace。

### 第 4a 段（2026-12-30，macOS，Apple M4）

**量到的**：300 個 shadow root 匯入同一份 200 條規則的，從 322 ms、228 MiB 變成 34 ms、29 MiB；100 個、伺服器每次都要回頭問的，從 5.8 秒變成 63 ms（`details.md` 的「同一個 URL 匯入很多次」）。

**寫的時候改掉的設計**：

- 請求原本用 `prelude` 認是哪一條 `@import`。內容共用之後，匯入兩次的 sheet 裡面的 `@import` 是同一個 `prelude`：第二個位置永遠拿不到內容，請求一直重送。新的測試抓到的，改成用位置認。
- DevTools 原本找到第一個有這條規則的 sheet 就算數。`a.css` 和 `b.css` 都匯入 `tokens.css` 時會把後面那份的規則標成前面那份的，改了看起來沒有效果。

**新的測試**：`css` 的 `import.rs` 1 個，`dom` 的 `imports.rs`、`link_sheets.rs`、`unwanted_loads.rs` 各 1 個，`dom_api` 的 `link_style.rs` 1 個，`shell` 的 `css_imports.rs` 3 個、`devtools_css.rs` 1 個。

**WPT**：5,691 個測試沒有退步：`css/cssom`、`css/css-cascade`、`css/CSS2`、`css/css-conditional`、`css/mediaqueries`、`css/css-nesting`、`css/css-font-loading`、`css/css-fonts`、`css/css-shadow`、`css/css-text/letter-spacing`、`html/semantics/document-metadata`、`html/links/stylesheet`、`content-security-policy`、`referrer-policy/css-integration`、`shadow-dom`、`resource-timing`、`subresource-integrity`、`mixed-content`、`upgrade-insecure-requests`、`encoding`。和預期不同的 13 個：11 個現在會過、預期還寫著失敗，沒有動；失敗的 2 個是 `float-nowrap-8`、`-9`，`main` 上就不過（第 2 段記過）。之後又小改了程式，和樣式表最有關的 775 個再跑一次，也沒有退步。

**Mutation test**：`mutants-4.toml`，第一輪 28 條，沒抓到 4 條：

| 弄壞什麼 | 處理 |
| --- | --- |
| 位置的中途還沒載入時，說它在等 | 補檢查（`what_is_still_to_come_is_found_at_any_depth`） |
| 被 CSP 擋掉的也給別的 sheet 合併 | 補檢查（`a_sheet_its_documents_policy_refuses_is_handed_over_refused`） |
| 只看第一個在等的，決定它匯入的擋不擋畫面 | 測試的頁面改成 parser 已經跑完 |
| 文件被拿掉之後，還對其他元素觸發 `load` | 等價：engine 本來就不對拿掉的文件送事件。拿掉多餘的檢查和這一條 |

剩下的 27 條全部抓到。

**跑過的檢查**：`cargo test --workspace` 11119 個通過、13 個略過、沒有失敗；`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的 8 項、`test.py scenarios css-imports subresource-integrity` 都通過。時間和記憶體是在最後的小改（DevTools 的位置、`ImportedInto` 的型別）之前量的，沒有重量。

### 第 4b 段（2026-12-30，macOS，Apple M4）

**量到的**：100 個元素陸續匯入同一份 200 條規則的，從 142 ms、90 MiB 變成 25 ms、23 MiB，和同樣文字的 `<style>` 一樣；文件的 `load` 之前、伺服器每次都要回頭問的，從 5.9 秒變成 82 ms。`load` 之後要回頭問的還是一個一個問，照 Chromium（`details.md` 的「同一個 URL 匯入很多次」）。

**和草稿不同**：草稿只在還有元素在用時留著（弱參照）。讀原始碼發現桌面版 Chromium 預設留著沒有元素在用的（`MemoryCache` 的強參照，合計 200 MiB），改成一樣，但只留 2 MiB 文字。

**新的測試**：`css` 的 `import.rs` 1 個，`dom` 的 `loaded_sheets.rs` 5 個、`imports.rs` 1 個，`dom_api` 的 `link_style.rs` 2 個，`net` 的 `headers.rs` 和 `http_cache.rs` 各 1 個，`shell` 的 `css_imports.rs` 3 個、`devtools_network.rs` 1 個。`dom_wasm` 的 `clear_loaded_for_origin` 沒有測試，`dom_js` 的有。

**WPT**：5,716 個測試沒有退步，目錄和第 4a 段一樣，加上 `clear-site-data` 和 `FileAPI/url`。和預期不同的是第 4a 段那 13 個。新加進清單的：`css/CSS2/media` 整個目錄、`css/CSS2/css1` 用到 `@import` 的 2 份、`svg/styling/style-sheet-interfaces.svg`，和 `the-script-element/execution-timing` 裡等匯入的 9 份，都通過；`the-script-element/css-module` 也通過。

**Mutation test**：`mutants-4.toml` 加到 60 條，沒抓到 2 條，都是直接用留著的那份時：沒有 `@import` 的 `<link>` 少了 `load`，和 parser 跑完之後它匯入的不擋畫面。各補一個檢查，之後 60 條都抓到。

**跑過的檢查**：`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的 8 項、`protocol_overview.py --check`、`test.py scenarios css-imports subresource-integrity` 都通過。`Bodies.tla` 重讀過：`body_collector.rs` 只多了測試資料的一個欄位，模型不用改。

`test.py boundary`：84 個情境，83 個符合預期；`filtered-elements` 預期太慢，現在 2 秒就過，頁面沒有要下載的樣式表，和這次無關，預期沒有動。`--explore 20` 的 20 個新 seed 都過。

`cargo test --workspace` 11131 個通過、13 個略過、3 個失敗，都沒有經過這次改的程式：

- `browser` 的 `video_decoder::a_renderers_video_is_decoded_in_the_gpu_process`：`target/debug/deps` 累積到 37 萬個檔案，GPU process 起得慢（同一個 binary 在那裡跑要 4 秒，複製到空的目錄 0.24 秒；[RFC 0250](../0250-gpu-process/progress.md) 記過），整套一起跑時超過 renderer 等的 10 秒。單獨跑 60 次都過。
- `shell` 的 `resource_timing::what_another_document_loaded_is_told_of_once`：iframe 在自己的第 0.1 ms 之內就要圖片時，取整後的時間是 0，測試會當成被隱藏的。這是推出來的：再跑 160 次都過，其中 40 次印出開始時間，是 0.2 到 4.5 ms，沒有碰到 0。測試改成先等到第 1 ms。
- `shell` 的 `automation_pipe::waits_end_with_the_frame_that_shows_them`：capture 是點擊之前的顏色，和 [RFC 0246](../0246-channels-between-children/progress.md) 記的一樣，原因沒有查。單獨跑 5 次都過。

之後 `browser` 和 `shell` 的整合測試整個再跑一次，都通過。

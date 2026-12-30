# RFC 0283 的進度：`@import`

<!-- 設計理由寫在 README.md，查證寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-30
完成日期：2026-12-30（macOS，Apple M4；Linux 和 Windows 沒有跑過，見「沒有做的」）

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

2026-12-30，macOS，Apple M4。

### 測試

rebase 到 `b7b1e7104`（多了 87 個 commit，主要是 [RFC 0277](../0277-webgl/README.md) 的 WebGL）之後跑的。衝突只有 `dom` 的 task 種類的編號：兩邊都用了 38，`STYLE_LOADS` 改成 39。

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 11,730 個通過、13 個略過、沒有失敗 |
| clippy、`cargo fmt --check`、`sanity.py` 的 8 項、`protocol_overview.py --check` | 全過 |
| `test.py scenarios css-imports subresource-integrity` | 全過 |
| `test.py boundary`，再加 `--explore 20` | rebase 之前跑的，之後沒有重跑。84 個情境，83 個符合預期；`filtered-elements` 預期太慢，現在 2 秒就過，頁面沒有要下載的樣式表，和這份無關，預期沒有動。20 個新的 seed 都過 |

`Bodies.tla` 重讀過：`body_collector.rs` 只多了測試資料的一個欄位，模型不用改。

**改了期待的舊測試**：

- `style_resolver` 的兩個：`@import` 現在留著，不丟掉。
- 原本拿 script 加的 `<link>` 當成「擋住畫面」的樣式表的（已決定的事項第 5 條之後不擋了）：
  - `network::a_child_frames_sheet_asked_for_later_blocks_its_rendering` 守的就是舊的行為，反過來寫成 `a_child_frames_sheet_script_asks_for_holds_no_frame`。「擋住時留著上一次的排版」還有 `renderer` 的 `a_child_frame_whose_rendering_is_blocked_waits` 守著。
  - `network::a_frames_media_queries_before_its_link_loads_leave_it_unstyled` 和 `geometry::a_render_blocked_document` 改用 HTML 裡的 `<link>`。
  - `browser` 的 `navigation::links::an_ack_waits_through_render_blocking` 和 `a_compositor_scroll_is_acked_while_rendering_is_blocked` 要畫出來之後又被擋住的頁面：點了之後用 `document.write()` 重寫整頁，帶一個慢的 `<link>`。

**不穩定的測試**，都沒有經過這份改的程式。

修好的：

- `renderer` 的 `resource_timing::tests::a_loads_times`：拿兩個不同的時鐘比，差約 1 µs，卻一點誤差都不容許。改成容許 5 ms。
- `shell` 的 `resource_timing::what_another_document_loaded_is_told_of_once`：iframe 在自己的第 0.1 ms 之內就要圖片時，取整後的時間是 0，測試會當成被隱藏的。這是推出來的，再跑 160 次沒有碰到 0。改成先等到第 1 ms。

沒有修的：

- `bindings` 的 `cpu_profiles::idle_and_busy_out_of_script`：要求每段 100 ms 至少有 30 個取樣，和同一個 binary 的其他測試一起跑時第一段有時只有 26 到 29 個（整個 binary 跑 20 次失敗 5 次）。單獨跑 40 次都過。
- `browser` 的 `video_decoder::a_renderers_video_is_decoded_in_the_gpu_process`：`target/debug/deps` 累積到 37 萬個檔案，GPU process 起得慢（同一個 binary 在那裡跑要 4 秒，複製到空的目錄 0.24 秒；[RFC 0250](../0250-gpu-process/progress.md) 記過），整套一起跑時超過 renderer 等的 10 秒。單獨跑 60 次都過。
- `ipc` 的 `inherited_pipe::children_started_at_once_…`：單獨跑 40 次失敗 1 次，[RFC 0178](../0178-dedicated-worker-begin-frame-raf/progress.md) 記過。
- `shell` 的 `automation_pipe::waits_end_with_the_frame_that_shows_them`：capture 是點擊之前的顏色，和 [RFC 0246](../0246-channels-between-children/progress.md) 記的一樣，原因沒有查。單獨跑 5 次都過。
- `shell` 的 `video_decoders::whatever_a_renderer_does_…`（每次用新的 seed）：失敗過 1 次，單獨跑 12 次都過，沒有查原因。

### WPT

rebase 之後跑了 6,083 個測試，沒有退步：`css/cssom`、`css/css-cascade`、`css/CSS2`、`css/css-conditional`、`css/mediaqueries`、`css/css-nesting`、`css/css-font-loading`、`css/css-fonts`、`css/css-shadow`、`css/css-text/letter-spacing`、`html/semantics/document-metadata`、`html/semantics/scripting-1/the-script-element`、`html/links/stylesheet`、`content-security-policy`、`referrer-policy/css-integration`、`shadow-dom`、`resource-timing`、`subresource-integrity`、`mixed-content`、`upgrade-insecure-requests`、`encoding`、`clear-site-data`、`FileAPI/url`、`svg/styling`。

改了 script 加的樣式表擋不擋畫面之後，另外跑了 `css/css-values`、`css/css-transitions`、`css/css-animations`、`html/semantics/scripting-1`、`dom/nodes`、`intersection-observer`、`resize-observer`、`preload`、`navigation-timing` 等，也沒有退步（rebase 之前）。

- **變好的**：原本標成失敗的一百多個子測試通過了，拿掉它們的 `.ini`；`CSSStyleSheet-constructable-disallow-import.tentative.html`、`CSSImportRule-layer-media.html`、`CSSImportRule-layer-false-positive.html` 不再停用，都過。
- **新加進清單的**：`details.md` 的「WPT」。過不了的只有 `import-conditions.html` 6 項（`supports()` 的 `font-tech()`、`font-format()`、`at-rule()` 還沒有）和 `style-element-media-match-block-script.html`（沒有 `Content-Type` 的樣式表，`docs/limitations.md`）。
- **和預期不同、沒有動的**：`float-nowrap-8`、`-9` 失敗，沒有 script 也沒有 `@import`，在 `main` 上就不過（[RFC 0280](../0280-css-paint-gaps/progress.md) 記過）。另外 13 項現在會過、預期還寫著失敗，和 `@import` 無關。
- `document-write/module-tla-import.html` 在整個目錄裡跑時過時不過，單獨跑時改之前的版本也是 6 次都不過；頁面裡沒有樣式表。

### mutation test

219 條（spec 在 `48b4faf5d` 的這個資料夾裡），每一段做完時都抓到。第 4 段改寫了載入，前面的 spec 有 22 條套不上最後的程式，沒有重寫；那一段自己的 60 條蓋住改寫的部分。rebase 之後只重跑兩邊都改過的檔案裡的 6 條，都抓到。

第一輪沒抓到的 18 條：

- 補了測試的 14 條：
  - 找匯入時遇到 `@layer` 的 statement 就停；巢狀的 `@import … layer(x)` 登記成最外層的 layer。
  - `<link media>` 不符時照樣擋 render：頁面的測試用 `requestAnimationFrame` 當成「畫出來了」，但被擋住的頁面照樣執行它的 callback。改用 `ResizeObserver`。
  - 兩個文字一樣的 `<style>`，把一個的請求算到另一個頭上；只有巢狀那一層還沒來時算已經載入完；一次讀完的文件結尾還開著的 SVG `<style>`；XML parser 做的 `<style>` 沒有記成 parser 做的；`<link>` 的 sheet 來了又再要一次；循環時元素的 `load` 排在被它擋住的 script 之後。
  - 位置的中途還沒載入時說它在等；被 CSP 擋掉的也給別的 sheet 合併；只看第一個在等的，決定它匯入的擋不擋畫面。
  - 直接用留著的那份時，沒有 `@import` 的 `<link>` 少了 `load`；parser 跑完之後它匯入的不擋畫面。
- 弄壞的是多餘的程式，拿掉了的 4 條：同一條匯入的 media 換了、同一側出現兩次時不往裡面比；沒改過的 sheet 另外比出處；文件被拿掉之後不對其他元素觸發 `load`（engine 本來就不送）。

`dom_wasm` 的 `clear_loaded_for_origin` 沒有測試，`dom_js` 的有。

### 效能

**Speedometer**（使用者 2026-12-30 要求）

和做之前的 `main`（`b7b1e7104`）輪流各跑 3 次、每次 10 個 iteration，`perf` profile，接電源。20 個 suite 的幾何平均是 0.999，**沒有變**；每個 suite 從 −1.1% 到 +1.0%，兩邊的 95% 區間都重疊。這些頁面都沒有用 `@import`，量的是沒有它的頁面有沒有變慢。單位是 ms，括號裡是 95% 區間：

| Suite | `b7b1e7104` | 做完 | 變化 | 記憶體的峰值 |
| --- | --- | --- | --- | --- |
| TodoMVC-JavaScript-ES5 | 21.6（21.0 到 21.9） | 21.6（21.1 到 22.1） | 0.0% | +0.1% |
| TodoMVC-JavaScript-ES6-Webpack-Complex-DOM | 26.1（25.7 到 26.4） | 25.9（25.6 到 26.4） | −0.8% | −2.3% |
| TodoMVC-WebComponents | 11.4（11.1 到 11.7） | 11.4（11.1 到 11.7） | 0.0% | −0.2% |
| TodoMVC-React-Complex-DOM | 18.3（18.2 到 18.6） | 18.4（18.2 到 18.7） | +0.5% | +1.4% |
| TodoMVC-React-Redux | 20.0（19.7 到 20.2） | 19.8（19.5 到 20.3） | −0.8% | +0.3% |
| TodoMVC-Backbone | 14.4（14.2 到 14.7） | 14.4（14.0 到 14.9） | −0.3% | −0.4% |
| TodoMVC-Angular-Complex-DOM | 15.8（15.6 到 16.3） | 15.8（15.6 到 16.1） | 0.0% | −1.8% |
| TodoMVC-Vue | 13.6（13.4 到 14.1） | 13.6（13.3 到 13.8） | −0.4% | −2.3% |
| TodoMVC-jQuery | 64.3（63.6 到 65.1） | 63.6（63.1 到 65.4） | −1.1% | −1.6% |
| TodoMVC-Preact-Complex-DOM | 6.6（6.4 到 6.7） | 6.5（6.4 到 6.6） | −0.8% | +4.1% |
| TodoMVC-Svelte-Complex-DOM | 5.9（5.8 到 6.1） | 5.9（5.9 到 6.0） | 0.0% | +3.7% |
| TodoMVC-Lit-Complex-DOM | 10.5（10.4 到 10.6） | 10.5（10.4 到 10.6） | 0.0% | +1.0% |
| NewsSite-Next | 37.9（37.5 到 38.3） | 37.9（37.8 到 38.2） | +0.1% | −7.3% |
| NewsSite-Nuxt | 32.9（32.3 到 33.1） | 32.8（32.6 到 33.2） | −0.3% | −5.8% |
| Editor-CodeMirror | 11.8（11.7 到 12.0） | 11.9（11.8 到 12.1） | +0.8% | +1.8% |
| Editor-TipTap | 21.7（21.4 到 22.0） | 21.8（21.3 到 22.1） | +0.2% | +1.5% |
| Charts-observable-plot | 23.6（23.3 到 23.9） | 23.5（23.1 到 23.9） | −0.6% | −0.5% |
| Charts-chartjs | 26.8（26.4 到 27.3） | 26.8（26.5 到 27.4） | 0.0% | −0.9% |
| React-Stockcharts-SVG | 45.2（44.9 到 45.8） | 45.5（45.2 到 46.1） | +0.8% | +0.1% |
| Perf-Dashboard | 24.5（24.3 到 25.0） | 24.7（24.4 到 25.0） | +1.0% | +0.9% |

記憶體的峰值從 −7.3% 到 +4.1%，差在 renderer；兩個 NewsSite 少最多（renderer 少 26 到 30 MB），原因沒有查，不當成這份的效果。

**同一份樣式表用很多次**

`perf` profile，三次的中位數（`details.md` 的「同一個 URL 匯入很多次」有全部的數字）：

| 200 條規則的同一份樣式表 | 每一個各自載入、解析 | 做完之後 |
| --- | --- | --- |
| 300 個 shadow root 一次加進來 | 322 ms，228 MiB | 34 ms，29 MiB |
| 100 個元素陸續加進來 | 142 ms，90 MiB | 25 ms，23 MiB |

20 條規則、100 個、伺服器每次都要回頭問的（來回約 57 ms）：一次加進來的從 5.8 秒變成 63 ms；陸續加進來的，文件的 `load` 之前從 5.9 秒變成 82 ms，之後照 Chromium 還是一個一個問。

一次加進來的是在最後的小改（DevTools 的位置、`ImportedInto` 的型別）之前量的，沒有重量。

### 做的時候才發現的

原本就有、順手修好的：

- `<link>` 插入之後，同一個 task 裡 script 讓頁面排版過（例如讀 `getComputedStyle`），它的請求一直不送；在 `<iframe>` 的 `load` 事件裡加進文件的 `<link>` 也是。
- 有 CSP 的文件裡，HTML 裡直接寫的 SVG `<style>` 一直沒有 sheet：它要等 parser 讀完它的文字，但 html5ever 對 SVG 的元素不說讀完了。現在 parser 自己看。
- 認不得的 media function（例如 `@media  foo(x)`）序列化時，前面會多一個空白。

和設計不同、寫的時候改掉的：

- 請求原本用 `prelude` 認是哪一條 `@import`。內容共用之後，匯入兩次的 sheet 裡面的 `@import` 是同一個 `prelude`：第二個位置永遠拿不到內容，請求一直重送。改成用位置認。
- DevTools 原本找到第一個有這條規則的 sheet 就算數。`a.css` 和 `b.css` 都匯入 `tokens.css` 時會把後面那份的規則標成前面那份的，改了看起來沒有效果。
- 留著載入過的，草稿只在還有元素在用時留（弱參照）；桌面版 Chromium 會留住沒有元素在用的，改成一樣，但只留 2 MiB 文字。

沒有動的：

- 一份 CSS 裡的 `@media` 巢狀 4000 層會用完 8 MiB 的 stack（3000 層沒事），和 `@import` 無關。直接呼叫 `css` 量的，沒有在真的頁面上試。
- 回應沒有 `Content-Type` 的樣式表當成不是 CSS，`<link>` 本來就這樣（`docs/limitations.md`）。

### 沒有做的

- 真的 DevTools 前端沒有看過，只測了協定。
- 真的 Chrome 沒有跑過，這台機器沒有；和 Chromium 比的都是讀它的原始碼（`details.md` 的「沒有確認的」）。
- Linux 和 Windows 沒有跑過。

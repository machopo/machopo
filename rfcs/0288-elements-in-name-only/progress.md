# RFC 0288 的進度：只有名字的 HTML 元素

開始日期：2026-12-31

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a. `<details>` 和 `<summary>`：元素、開關、`name`、`::details-content` | ✅ | 2026-12-31 |
| 1b. `content-visibility: hidden`，收合的內容藏起來 | ✅ | 2026-12-31 |
| 1c. `hidden=until-found`、`beforematch`，跳到收合的內容 | ✅ | 2026-12-31 |
| 1d. WPT 的清單、情境、`about:demo`，整段的檢查 | ✅ | 2026-12-31 |
| 1e. 三角形和清單的符號畫成圖形 | ✅ | 2026-12-31 |
| 2a. `<fieldset>` 和 `<legend>` 的盒子和排版 | ✅ | 2026-12-31 |
| 2b. `<fieldset>` 的邊框：UA 樣式、斷開的地方、背景 | ✅ | 2026-12-31 |
| 2c. `<fieldset>` 的捲動：內容盒子捲，legend 不動 | ✅ | 2026-12-31 |
| 2d. WPT 的清單、情境、`about:demo`、文件，整段的檢查 | ✅ | 2026-12-31 |
| 3a. `<progress>` 和 `<meter>`：shadow tree、UA 樣式、數字，`<meter>` 的原生樣子 | ✅ | 2026-12-31 |
| 3b. `<progress>` 的原生樣子 | ✅ | 2026-12-31 |
| 3c. 不知道進度的 `<progress>` 的動畫 | ✅ | 2026-12-31 |
| 3d. WPT 的清單、reftest、情境、`about:demo`、文件，整段的檢查 | ✅ | 2026-12-31 |
| 4a. 載入失敗的 `<img>`：圖示和 `alt` 的字，大小和灰框 | ✅ | 2026-12-31 |
| 4b. WPT 的清單、reftest、情境、`about:demo`、文件，整段的檢查 | ✅ | 2026-12-31 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 1a：哪個子節點在哪個 slot、誰的 summary、同名的只開一個 | `cargo test -p dom --test it details::` |
| 1a：`open`、`name`、`toggle`、點擊、鍵盤、focus | `cargo test -p dom_js --test it details::` |
| 1a：summary 的標記、`::details-content` 的規則 | `cargo test -p style --test it parts::`；`cargo test -p style_resolver --test it details` |
| 1a：`getComputedStyle(x, "::details-content")` | `cargo test -p dom_api --test it computed_style::`；`cargo test -p shell --test it details::` |
| 1b：哪些盒子藏內容、有哪些 containment，值和動畫 | `cargo test -p computed_style what_skips`；`cargo test -p dom --test it style::`；`cargo test -p style_resolver --test it`；`cargo test -p animation --test it transitions::` |
| 1b：大小、top layer、`innerText`、游標、scroll anchor | `cargo test -p layout --test it` |
| 1b：不畫、點不到、不相交 | `cargo test -p paint --test it` |
| 1b：收合的 `<details>` 裡 focus、選取、`checkVisibility()`、`ResizeObserver`、延遲載入的圖 | `cargo test -p shell --test it`（`details::`、`geometry::`、`resize_observers::`、`lazy_images::`） |
| 1b：捲不到藏著的元素 | `cargo test -p renderer --lib scroll::` |
| 1c：打開的順序、`beforematch`、中途被 script 改掉、shadow tree、回到同一份文件的項目 | `cargo test -p dom_js --test it reveal::` |
| 1c：網址帶 fragment 打開、點連結、iframe、`popstate` 和捲動的先後、`hidden` 的樣式 | `cargo test -p shell --test it`（`details::`、`documents::`） |
| 1c：上一頁回到別的文件，照原本的位置，不打開 | `cargo test -p shell --test it history::` |
| 1d：在 `about:demo` 開關、同名的、鍵盤、滑開、點連結打開 | `python3 scripts/test.py scenarios details` |
| 1d：WPT 的六個目錄和 `hidden-elements.html` | `python3 scripts/test.py wpt css/css-contain/content-visibility html/browsers/browsing-the-web/scroll-to-fragid html/editing/the-hidden-attribute html/rendering/non-replaced-elements/hidden-elements.html html/rendering/the-details-element html/semantics/interactive-elements/the-details-element html/semantics/interactive-elements/the-summary-element` |
| 1e：符號的大小和位置、改樣式之後、`counter()` 的三角形、比第一行高的標記 | `cargo test -p layout --test it`（`symbols::`、`images::`）；`cargo test -p layout --lib counters::` |
| 1e：畫成什麼形狀、對齊 device pixel、顏色、`rtl` 的方向 | `cargo test -p paint --test it symbols::` |
| 2a：哪個是 legend、放在哪裡、內容從哪裡開始、寬高、flex 和 grid、絕對定位、baseline、改了之後 | `cargo test -p layout --test it fieldset::` |
| 2b：邊框、背景和陰影從哪裡開始，邊框在哪裡斷開 | `cargo test -p paint --test it fieldset::`、`cargo test -p layout --test it fieldset::the_border` |
| 2c：哪個盒子捲、捲動範圍、`sticky`、scroll anchor、baseline、改了 `overflow` 之後 | `cargo test -p layout --test it`（`fieldset::`、`sticky::`、`scroll_anchor::`） |
| 2c：捲了之後畫在哪裡、滾輪由 compositor 捲 | `cargo test -p paint --test it`（`fieldset::`、`hit_test::the_region`） |
| 2c：script 和滾輪捲、拖曳到邊緣時捲、DevTools 的 box model、巢狀一千層 | `cargo test -p renderer --lib scroll::`；`cargo test -p shell --test it`（`clipboard::a_drag_over`、`devtools_overlay::nodes_have_box_models`、`geometry::a_thousand_levels_deep`） |
| 2b：legend 移動、變高、不見時，邊框重畫 | `cargo test -p paint --test it paint_controller::a_fieldsets_legend` |
| 2d：在 `about:demo` 移動 legend、捲動內容 | `python3 scripts/test.py scenarios fieldset` |
| 2d：WPT 的目錄和零散的檔案 | `python3 scripts/test.py wpt html/rendering/non-replaced-elements/the-fieldset-and-legend-elements html/semantics/forms/the-fieldset-element html/semantics/forms/the-legend-element` |
| 3a：`<meter>` 的值怎麼收進範圍、在哪個區間，兩種元素的 part 跟著屬性 | `cargo test -p dom --test it gauge::` |
| 3a：part 的規則照有沒有原生樣子換 | `cargo test -p style --test it parts::`、`cargo test -p style --test it parallel::`、`cargo test -p style_resolver --test it stylesheet::` |
| 3b：粗細、圓角、值的長度、邊框、顏色、`rtl`、2x | `cargo test -p paint --test it theme::` |
| 3b：值改了、hover、動了一步時只重畫它 | `cargo test -p paint --test it paint_controller::a_progress` |
| 3c：多久走一步、走到哪裡、看不到時停 | `cargo test -p renderer --lib progress_bars` |
| 3c：頁面閒著時自己會動 | `cargo test -p shell --test it a_progress_bar_moves` |
| 3d：`<meter>` 的原生樣子、網頁給 `<progress>` 的 part 寫的樣式 | `python3 scripts/test.py reftest forms/` |
| 3d：在 `about:demo` 改值、變成不知道進度 | `python3 scripts/test.py scenarios progress` |
| 3d：WPT 的目錄 | `python3 scripts/test.py wpt html/semantics/forms/the-meter-element html/semantics/forms/the-progress-element html/rendering/widgets css/css-ui` |
| 4a：什麼時候有圖示和字，字是哪個屬性的，換了 `src`、`alt`、`title` 之後 | `cargo test -p dom --test it ua_shadow::an_image` |
| 4a：什麼時候有圖示、什麼時候是灰框，quirks 模式 | `cargo test -p style --test it parts::a_broken_image` |
| 4a：大小、灰框、換行、比例、`content` 的圖、換到載得到的圖 | `cargo test -p layout --test it alt_text::`；`cargo test -p computed_style an_image_that_failed` |
| 4a：圖示的形狀，灰框裡的字點不到 | `cargo test -p paint --test it broken_image` |
| 4a：真的載入失敗之後的大小、`elementFromPoint`、選取、點連結 | `cargo test -p shell --test it images::an_image_that_fails` |
| 4b：太小的、灰框的邊 | `python3 scripts/test.py reftest images/` |
| 4b：在 `about:demo` 修好再弄壞、點圖示所在的連結 | `python3 scripts/test.py scenarios broken-image` |
| 4b：WPT 的目錄和零散的檔案 | `python3 scripts/test.py wpt html/rendering/replaced-elements html/semantics/embedded-content/the-img-element` |
| 2a：`legend.align` | `cargo test -p dom_js --test it html_elements::` |
| 1e：WPT 的清單和標記 | `python3 scripts/test.py wpt css/css-lists/ css/CSS2/lists/ css/CSS2/generated-content/ css/css-pseudo/ html/rendering/non-replaced-elements/lists/ html/rendering/the-details-element/` |

## 做過的檢查

### 1a（2026-12-31，Fedora 45，Ryzen AI 9 HX 370）

**WPT**（和做之前的比，`details.md` 的「做之前的 WPT」）：三個目錄 60 個檔案，通過的從 31 變成 51。

| 目錄 | 之前 | 之後 |
| --- | --- | --- |
| `html/semantics/interactive-elements/the-details-element` | 10/19（子測試 5/42） | 16/19（40/42） |
| `html/semantics/interactive-elements/the-summary-element` | 2/7（30/50） | 6/7（49/53） |
| `html/rendering/the-details-element` | 19/34（8/13） | 29/34（11/13） |

清單裡原本有的測試另外多過了 7 個檔案裡的項目（`reflection-misc`、`tabindex-getter`、`interfaces`、`popover-focus-5` 等），沒有退步。

還沒過的 9 個：

- 等 1b：`details-focus-steps.html`、`details-add-summary.html`。
- 等 1c：`auto-expand-details-element-fragment.html`。
- 這份不做：`details-toggle-source-commandfor.tentative.html`（command invokers）、`auto-expand-details-text-fragment.html`（text fragment）、`details-display-type-001-ref.html`（subgrid）、`details-content-pseudo-attr.html`（部件的 `attr()`）、`details-pseudo-elements-005.html`（部件的 `::first-letter`、`::first-line`）。
- `interactive-content.html` 剩 4 項：點的是 machopo 不排版的東西（SVG 的 `foreignObject`、`<embed>`、`<input type=file>`、`<input type=image>`）。

**mutation test**（`mutants-1a.toml`）：第一輪 46 條抓到 39 條。漏掉的 7 條：

- 三條是測試不夠，補上了：別的 shadow tree 裡的 summary、關著的同名的也被當成另一個、子節點的 `slot` 改了也重分。
- 四條弄壞的是多餘的程式，拿掉了。打開時把同名的全部收集起來再關（規範保證最多一個）；改成同樣的 `name` 時不看（看了結果一樣）；關著的先跳過（一樣）；平行計算 style 時記著誰是 summary（`<details>` 有 shadow tree，它的子樹一律在主執行緒算，問不到）。

改完之後 43 條都抓到。

**找到的 bug**：`<details open>` 在沒有 window 的 document 裡（`DOMParser`、`createHTMLDocument`、`<template>`）不發 `toggle`；parser 建那些 document 時還不知道它們的 window。改成 parse 之前就設好。

### 1b（2026-12-31，同一台）

**WPT**（和 1a 比）：

| 目錄 | 1a | 1b |
| --- | --- | --- |
| `css/css-contain/content-visibility` | 130/239 | 196/239 |
| `html/semantics/interactive-elements/the-details-element` 和 `html/rendering/the-details-element` | 45/53 | 46/53 |
| `html/semantics/interactive-elements/the-summary-element` | 6/7 | 6/7 |

- `content-visibility` 剩的 43 個：大多要 `auto`（B9）或 anchor positioning。其他的是 multicol（`-003`）、`scrollWidth` 不算裡面的 margin（`-090`）、`caretRangeFromPoint()` 在 `<html>` 上（`-080`）、SVG 的 `checkIntersection()` 那一組、`<input type=image>`，和藏著的內容裡的動畫要停住（`animation-display-lock`；`docs/limitations.md`）。
- 1a 列的 `details-focus-steps.html`、`details-add-summary.html` 過了。`details-toggle-source.html` 反而少一項：它點的是 `<details>` 的正中央再往上半個高度，測試的字型讓那一行高 19px，中心取整數之後剛好落在它上面半個 px。1a 時內容還露著，高度是兩行才點得到。Chrome 的字型是 18px，沒有這個零頭。
- 清單裡原本有的測試（和樣式、排版、focus、選取、observer 有關的 3563 個）：6 個變好，已更新預期；其他和預期不同的，拿 1a 的版本跑了同樣的檔案，結果一模一樣。
- 幾個規範沒寫清楚的，用 Chrome 160 問過再照做：`checkVisibility()` 對 inline、表格的 caption 和 cell、SVG；`<table>` 不藏內容但仍有 layout 和 paint containment；雙擊選字跨過藏著的 `inline-block`；可編輯區塊的第一個游標位置。

**mutation test**（`mutants-1b.toml`）：第一輪 50 條抓到 47 條。漏掉的 3 條：

- 兩條是測試不夠，補上了：改這個 property 時沒有別的理由重排的盒子；`inline` 的 `<video>`。
- 一條弄壞的是多餘的檢查（畫藏著內容的盒子之前先看它是不是在畫面外，後面每一步自己會看），拿掉了。

改完之後 49 條都抓到。

**順便看到的**（原本就有，2026-12-31 另外修了，不算這份 RFC 的）：雙擊選字時，外層區塊直接的子區塊沒有斷開（`one<div>x</div>two` 雙擊「one」會連「two」一起選）。

### 1c（2026-12-31，同一台）

**WPT**（後兩個沒有量做之前的）：

| 目錄 | 之前 | 1c |
| --- | --- | --- |
| `html/editing/the-hidden-attribute` | 12/25（這份開始前） | 23/25 |
| `html/semantics/interactive-elements/the-details-element` 和 `html/rendering/the-details-element` | 46/53（1b） | 47/53 |
| `html/browsers/browsing-the-web/scroll-to-fragid` | — | 21/24 |
| `html/rendering/non-replaced-elements/hidden-elements.html` | — | 1/1 |

- 剩的：`the-hidden-attribute` 的 2 個和 `auto-expand-details-text-fragment.html` 要 text fragment；`focus-changes-after-scroll-to-fragment.html` 要導覽時移動焦點（`docs/limitations.md`）；`scroll-position-vertical-{lr,rl}.html` 要 `writing-mode`。
- 清單裡原本有的測試（`html/browsers`、`html/editing`、`html/rendering`、`html/semantics/interactive-elements`、`html/dom`、`css/css-contain`、`css/selectors`，1556 個）：沒有退步。和預期不同的 11 個在 `main` 上就是這樣，其中 `cross-document-traversal-cross-document-nav.html` 兩種結果輪流出現（連跑 6 次有 2 次失敗）。

**拿 Chrome 160 問過的**：`location.hash` 設了之後，`popstate` 的 handler 看到的還是舊的捲動位置和舊的 `:target`，之後才打開、捲過去（machopo 原本先捲，改成一樣）；上一頁回到別的文件時，捲回原本的位置，`:target` 照樣有，收合的內容不打開；`history.scrollRestoration` 是 `manual` 的新頁面照樣打開、捲過去。

一個地方刻意和 Chrome 不同：上一頁回到**同一份文件**裡、有存捲動位置的項目時，machopo 只捲回原位，不打開收合的內容。Chrome 第一次會打開，之後不會：它的捲動是等下一次排版才還原，那時還不知道有位置可以還原。規範寫的是還原了位置就不處理 fragment。

**mutation test**（`mutants-1c.toml`）：第一輪 34 條抓到 30 條。漏掉的 4 條都是測試不夠，補上了：打開的路上有一個本來就開著的 `<details>`；上一頁回到別的文件時不打開，也還有 `:target`；回到同一份文件裡沒有存位置的項目時捲到 fragment。補完之後 34 條都抓到。

### 1d（2026-12-31，同一台）

- **WPT 的清單**：加上六個目錄和 `hidden-elements.html`，共 349 個測試，都符合預期。其中 9 個不跑（等的是 machopo 沒有的東西，會等到逾時），沒過的逐個在 `.ini` 寫了原因。原本單獨列的 6 個檔案併進目錄。
- **情境**：新的 `details`，兩種快捷鍵都過，真的視窗（`--window`，GNOME Wayland）也過。
- **整段的檢查**：`cargo test --workspace` 通過（12074 個，13 個 ignored），`cargo fmt --check`、clippy（`--workspace --all-targets`）、八項 `sanity.py`、`protocol_overview.py --check` 通過。

**看截圖時發現的**：`<summary>` 的三角形是從 fallback 的字型拿的字，比 Chrome 的小很多，`rtl` 時方向也不對。1e 改成圖形。

### 1e（2026-12-31，同一台）

**拿 Chrome 160 量過再照做的**（五種符號 × 外側和內側 × `ltr` 和 `rtl`，1x 和 2x）：1x 時大小、位置、字從哪裡開始都和 Chrome 一樣；放大比對，方塊的像素一樣，另外四種佔的像素相同，只有邊緣反鋸齒的深淺不同。2x 時大小一樣，和字的間隔照已知的差別（`docs/limitations.md`）。一起改掉的兩件事：

- 比第一行高的外側標記把那一行往下推，不管標記是圖、符號、數字還是字；原本只有圖會。
- 內側的圓點後面多空一個字的寬，三角形後面多空 0.4 個字。

**WPT**：

- 清單和標記的目錄 520 個測試：`marker-letter-spacing.html`、`marker-word-spacing.html` 從失敗變成通過，沒有退步。
- 會用到清單的其他目錄（`css/CSS2`、`css-text`、`css-display`、`css-contain`、`html/rendering`、`html/editing` 等，5071 個測試）：只有 `content-counter-004.xht` 從通過變成失敗。它拿 `content` 裡的方塊（字）和標記的方塊（圖形）比，Chrome 也過不了，記成預期的失敗。其他和預期不同的，拿 1d 的版本跑了同樣的檔案，結果一樣。
- `marker-word-break.html`、`marker-overflow-wrap.html` 原本寫的原因是符號，符號對了之後還有別的：內側的標記裡面和後面不能斷行（`docs/limitations.md`）。

**machopo 的 reftest**：有清單、counter 或 `<details>` 的目錄 170 個都過。情境 `details` 過。

**mutation test**（`mutants-1e.toml`）：第一輪 31 條抓到 27 條。漏掉的 3 條和一條編不過的：兩條是測試不夠，補上了（圓點的上緣也往下取整；圓圈的線有一半在形狀外面，要算進 ink）；一條弄壞的有一半是多餘的程式（字級是 0 時邊長本來就是 0），拿掉了，剩下的補了測試；編不過的那條改寫了。改完之後 31 條都抓到。

**整段的檢查**（1e 之後再跑一次）：`cargo test --workspace` 通過（12086 個，13 個 ignored），`cargo fmt --check`、clippy（`--workspace --all-targets`）、八項 `sanity.py`、`protocol_overview.py --check` 通過。

**順便看到的**（原本就有，2026-12-31 決定不改）：UA stylesheet 給每個標記 `white-space: pre`，Chrome 只給外側的，所以內側的標記不能斷行。規範和 Firefox 都是每個標記都給；照 Chrome 改會多過 1 個 WPT 測試，少過 4 個子測試。

### 2a（2026-12-31，同一台）

**拿 Chrome 160 比對**：42 種 legend 的大小、對齊、margin 和邊框的組合，加上寬高、baseline、絕對定位、`contain`、`aspect-ratio`。除了刻意不同的（`details.md` 的「`<fieldset>` 的排版」），數字都一樣。

**WPT**（檔名有 `fieldset` 或 `legend` 的，2b 之前）：96/122 個檔案、286/345 個子測試。沒過的 26 個：

- 15 個要邊框、斷開的地方或捲動（2b、2c）。
- 10 個要 machopo 沒有的：`writing-mode`（4 個）、`display: ruby`（4 個）、multicol、`last baseline`。
- `fieldset-as-container-justify-center.tentative.html` 是 Chrome 自己的做法，不照做（`details.md`）。

清單裡原本有的測試（`html/rendering`、`html/dom`、`html/semantics/forms`、`css/css-contain`、`css-display`、`css-flexbox`、`css-grid`、`css-sizing`、`css-tables` 等 14 個目錄，3854 個）：`legend.align` 的 38 個子測試和 `display-contents-dynamic-fieldset-legend-001.html` 變好，已更新預期。第一輪有三個從通過變成失敗，都修好了：

- `contain-size-fieldset-002.html`：`contain: size` 時不該替 legend 留高度。這個判斷因為 mutation test 沒抓到、以為多餘而拿掉過，放回去並補了測試。
- `contain-size-fieldset-003.html`：原本就有的錯，`contain: size` 的盒子有自己的 `width` 時，`min-width: min-content` 仍用內容的寬。UA 樣式給每個 `<fieldset>` 這個最小寬度之後才碰得到，另外一個 commit 修了。
- `aspect-ratio/fieldset-element-001.html`：照規範，不能比內容矮。

**mutation test**（`mutants-2a.toml`）：第一輪 73 條抓到 56 條，一條編不過。漏掉的 16 條：

- 11 條是測試不夠，補上了（內容的 `align-content`、欄、換行和 `row-gap`；空的 `<fieldset>` 的 baseline；legend 的 `display` 改了；legend 裡的絕對定位元素等）。
- 2 條弄壞的是錯的程式，照 Chrome 量的改了：`max-height` 放不下時，內容的百分比照剩下的高度算；`inline-flex` 的 baseline 是第一行。
- 3 條弄壞的是多餘的程式，拿掉了；其中一條拿錯了，就是上面的 `contain: size`。

補完、加上新的之後，整份重跑一次，75 條都抓到。

### 2b（2026-12-31，同一台）

**和 Chrome 160 逐像素比對**：15 種邊框（`groove`、`dashed`、`dotted`、`double`、`ridge`、圓角、四邊不同色、`border-image`、沒有上邊框、比 legend 厚的）加上背景、陰影、`outline`。`<fieldset>` 造成的差別只有一處，改掉了：不透明的圓角邊框底下，背景原本只畫到一半，缺口裡就少一條。剩下的差別一般的盒子也有（圓角和斜接邊緣的反鋸齒、點的位置、奇數寬的 `ridge` 哪一半多 1px）。

**WPT**（檔名有 `fieldset` 或 `legend` 的）：96/122 變成 109/126 個檔案，297/345 個子測試（多的 4 個檔案是 `css-sizing` 的）。沒過的 17 個：

- 10 個要 machopo 沒有的（2a 那一節），1 個是 Chrome 自己的做法。
- 4 個要捲動：`fieldset-overflow`、`-overflow-hidden`、`-overflow-cssomview`、`legend-position-relative-2`（2c）。
- `fieldset-painting-order.html`、`legend-tall.html`：畫面和 Chrome 160 一樣，Chrome 也過不了。前一個要 legend 整個先畫完再畫其他內容，後一個要固定高度的 `<fieldset>` 不必包住 legend。

清單裡原本有的測試（16 個目錄，4625 個）沒有退步；machopo 的 reftest 170 個都過。途中有一個退步，修好了：`content-visibility-fieldset-size.html`，內容藏著時 legend 也藏著，邊框不該有缺口。

**mutation test**（`mutants-2b.toml`）：第一輪 18 條抓到 17 條，漏掉的一條是測試不夠（邊框比 legend 厚、legend 在中線下面時，邊框不動），補上之後抓到。

### 2c（2026-12-31，同一台）

**拿 Chrome 160 比對**：17 種捲動的 `<fieldset>` 的數字（`scrollTop`、`scrollWidth`、`clientHeight`、`getBoundingClientRect()`）、裡面 `sticky` 和絕對定位的元素、24 張圖。除了 `text-overflow`（`details.md`）和 Chrome 的捲軸佔 15px，都一樣。

**順便看到的**（一般的盒子也這樣，和 `<fieldset>` 無關，沒有改）：不是捲動容器的盒子，`scrollWidth` 和 `scrollHeight` 多算了結尾的 padding；行內元素的 `position: sticky` 不會黏住。

**WPT**（檔名有 `fieldset` 或 `legend` 的，和 2b 同一批）：109/126 變成 113/126 個檔案，298/345 個子測試，要捲動的 4 個都過了。清單裡原本有的測試（16 個目錄，4184 個）有一個退步：`intersection-ratio-with-fractional-bounds-2.html`。那是 1e 造成的，1e 沒有跑到這個目錄：清單標記成了一個盒子，`IntersectionObserver` 把它算進清單項目的大小。`::before` 和 `::after` 的盒子原本就有同樣的錯，另外一個 commit 一起修了，那個目錄的 152 個測試都過。

**`shell` 的測試抓到的**：巢狀一千層的盒子讓 renderer 的 main thread 用完 stack。`<fieldset>` 的程式被 inline 進每層都呼叫的函式，每層用掉 6 KiB 的 stack。搬到不 inline 的函式（`set_fieldset`）之後是 4 KiB，一千層有 legend 的 `<fieldset>` 也過了，加進同一個測試。2a 和 2b 之後沒有跑 `shell` 的測試，所以到這裡才看到。

**mutation test**（`mutants-2c.toml`）：第一輪 33 條抓到 31 條。

- 一條是測試不夠：`overflow` 改了，外層的 flex 要重新排。補上了。
- 一條弄壞的才是對的：`<fieldset>` 自己不捲時，裡面 `sticky` 的元素照 Chrome 只在內容盒子裡動。改了程式，補了測試。

寫紀錄時多找到兩處照元素比對捲動節點、認不出內容盒子的（滾輪落在哪個捲動容器），改了並補了測試和 mutant。最後 35 條都抓到。

**整套測試**：`layout`、`paint`、`renderer`、`dom_js`、`shell` 通過，clippy 和八項 `sanity.py` 通過。

### 2d（2026-12-31，同一台）

**WPT 的清單**：加了 `the-fieldset-and-legend-elements`、`the-fieldset-element` 兩個目錄和 11 個零散的檔案。第一個目錄有 9 個檔案沒過，原因寫在各自的 `.ini`（`display: ruby` 4 個、`writing-mode` 2 個、多欄 1 個、Chrome 也過不了的 2 個）。

**情境的截圖抓到的**：legend 換了位置，邊框的缺口留在原處。paint 比對「盒子畫的東西變了沒有」時沒有比 legend 的位置，`<fieldset>` 自己的樣式和大小都沒變就沿用舊的。這是 2b 漏的，另外一個 commit 修了，補了測試和一條 mutant（抓到）；`docs/architecture.md` 的那張清單也寫明存在 fragment 上的東西一樣要比。

**整段的檢查**：`cargo test --workspace` 通過（12135 個，13 個 ignored），`cargo fmt --check`、clippy（`--workspace --all-targets`）、八項 `sanity.py`、`protocol_overview.py --check` 通過。清單裡的 WPT 跑了 10 個目錄（2604 個），沒有退步；情境 `demo-*`、`details`、`fieldset` 都過。

### 3a 到 3c（2026-12-31，同一台）

**和 Chrome 160 比畫面**：`<meter>` 三種顏色、`<progress>` 各種長度、大小、`rtl`，加上網頁自己寫樣式的（hover、按下、停用的顏色只照原始碼，沒有比畫面）。只有兩種差別，都不是這兩個元素的：圓角的反鋸齒；行內的盒子上下差不到 0.5px（`vertical-align` 的位移，machopo 取整到 px，Chrome 留到 1/64，`docs/limitations.md`）。

**WPT**（檔案裡寫到這兩個元素的 213 個，和 2d 比）：9 個變好，沒有退步。`the-meter-element` 從 3/7 變成 7/7，`the-progress-element` 照舊 5/5。還沒過的：

- 要 machopo 沒有的：直的（`writing-mode`）、`appearance: base`、`get_computed_label`。
- `compute-kind-widget-no-fallback-props-001.html`：按鈕和文字框也沒過，其中一個原因是 `background-repeat` 也被當成網頁改了背景（`docs/limitations.md`）。
- 其他的和這兩個元素無關（`css-pseudo/slider`、`pseudo-replaced-elements.html`、view transition 等）。

**測試抓到的**：part 的規則要知道 host 有沒有原生樣子。第一版在算 host 的樣式時記下來，但 shadow tree 可能在那之後才建，就漏了。改成走進 shadow tree 之前記，每一條路都經過那裡。

**mutation test**（`mutants-3a.toml`、`mutants-3b.toml`）：第一輪 66 條抓到 63 條。漏掉的 3 條都是測試不夠，補上了（`high` 改了要換區間、新的 pseudo-class 序列化回來要一樣、盒子的邊不在整個 device pixel 上），補完都抓到。

### 3d（2026-12-31，同一台）

- **WPT 的清單**：兩個目錄整個加進去，另外加了背景的顏色和圖會關掉這兩個元素原生樣子的 4 個；`default-styles.html` 的預期更新了。跑了 `html/semantics/forms`、`html/rendering`、`css/css-ui`、`css/css-pseudo`、`shadow-dom` 清單裡的 1384 個，沒有退步。
- **reftest**：WPT 沒有測 `<progress>` 的 part 怎麼排、也沒有測 `<meter>` 的原生樣子，寫了兩個，在 Chrome 160 上也和參考頁一樣。
- **情境**：新的 `progress`，過；真的視窗（`--window`，GNOME Wayland）也過。`demo-*` 照舊過。
- **整段的檢查**：`cargo test --workspace` 通過（12152 個，13 個 ignored），`cargo fmt --check`、clippy（`--workspace --all-targets`）、八項 `sanity.py`、`protocol_overview.py --check` 通過。

**不穩定的測試**（和這份無關，沒有改）：`shell` 的 `devtools_lifecycle::a_subresource_on_its_way_keeps_the_network_busy` 和 WPT 同時跑時失敗過一次，單獨跑 10 次都過。原因：它等主 frame 的 `networkIdle`，但沒有看是哪一次載入的；機器忙時起始的 `about:blank` 的那一個晚到，被當成新頁面的。

### 4a（2026-12-31，同一台）

**和 Chrome 160 比大小**：5 個頁面約 140 種情形（有沒有 `alt`、`title`、`src`、寬高、比例、`max-width`、quirks 模式、float、flex、表格裡），加上 script 改屬性的一頁。照做的都一樣，刻意不照的在 `details.md` 的「失敗的圖片」。剩下的差別是早就有的：Ahem 的行高取整、直排、`white-space: nowrap` 的字在 float 旁邊被推到下一行（Chrome 和 Firefox 不推）。

**測試抓到的**：

- 裝圖示和字的 `<div>` 帶著 UA 的 `unicode-bidi: isolate`，行尾的空白因此不能懸掛，某些寬度的字會掉到圖示下面。改成 `normal`（Blink 的是 `<span>`，本來就沒有）。懸掛的錯是早就有的，`<bdi>` 也會碰到，沒有改。
- 為了很扁的圖設過最小高度 20px，拿掉了（`details.md`）。

**mutation test**（`mutants-4.toml`）：第一輪 65 條抓到 55 條。漏掉的 10 條：

- 9 條是測試不夠，補上了：要過的圖才算失敗、字放不下時的省略號、`content` 的圖有指定大小、灰框裡的字點不到、灰框裁掉放不下的字、拿掉 `src` 之後馬上量、沒有來源的改了別的屬性、根元素是 `display: none` 的 `<img>`；`<video>` 的那一條只是跑錯了測試。
- 1 條弄壞的是多餘的程式：一行裡的和自己一塊的，盒子用不同的 `display`。盒子在不在一行裡由父元素決定，改成一樣。
補完之後 65 條都抓到。

### 4b（2026-12-31，同一台）

**WPT**（和圖片有關的 1318 個檔案，和 4a 之前比）：6 個變好，6 個變差，其他一樣。變好的是 `multicol-on-broken-image-alt-text`、`overflow-img-scroll-non-replaced`、`replaced-element-028`、`img-aspect-ratio`、`img-empty-alt-replaced`、`current-pixel-density/error`（7 項）。變差的都是原本因為失敗的圖沒有大小、什麼都不畫才過的：

- `grid-lanes` 底下 4 個：它們的 `pink-image.png` 在 WPT 裡不存在，而 machopo 沒有 grid lanes。
- `contain-inline-size-replaced.html` 的 1 項：直排。
- `image-fallback-respect-max-width.html`：照比例只有 2px 高的圖，參考頁沒有 `max-width`，被邊框和 padding 撐到 4px。有 `max-width` 時 machopo 不套用這個最小高度，早就有的錯。

清單加了 `html/rendering/replaced-elements/images` 整個目錄，和零散的 13 個；沒過的 3 個原因寫在 `.ini` 裡。`intersection-observer`、`css-lists`、`css-content` 清單裡的沒有退步。

**reftest**：`images/m5-broken.html` 原本說失敗的圖什麼都不畫，改成現在的樣子（太小的不畫、灰框、只有圖示那麼高的）。

**情境**：新的 `broken-image`，過。

**整段的檢查**：`cargo test --workspace` 通過（12174 個，13 個 ignored），`cargo fmt --check`、clippy（`--workspace --all-targets`）、八項 `sanity.py`、`protocol_overview.py --check` 通過。

**不穩定的測試**（和這份無關，沒有改）：`shell` 的 `eventsource::cross_origin_credentials_without_preflight_and_fatal_status_and_mime_errors` 整套跑時失敗過一次（超過 30 秒），單獨跑 60 次都過。原因：測試的伺服器說回應有 31 個 byte，實際只有 30 個，第一個連線因此算錯誤，要等 3 秒以上重連；機器忙時等得更久。

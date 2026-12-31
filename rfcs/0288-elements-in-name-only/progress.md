# RFC 0288 的進度：只有名字的 HTML 元素

開始日期：2026-12-31
完成日期：2026-12-31（Fedora 45，Ryzen AI 9 HX 370）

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

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| `<details>` | 哪個子節點在哪個 slot、誰的 summary、同名的只開一個 | `cargo test -p dom --test it details::` |
| | `open`、`name`、`toggle`、點擊、鍵盤、focus | `cargo test -p dom_js --test it details::` |
| | summary 的標記、`::details-content` 的規則和 `getComputedStyle()` | `cargo test -p style --test it parts::`；`cargo test -p style_resolver --test it details`；`cargo test -p dom_api --test it computed_style::` |
| | 開關、同名的、鍵盤、滑開、點連結打開 | `python3 scripts/test.py scenarios details` |
| 藏住內容 | 哪些盒子藏內容、有哪些 containment，值和動畫 | `cargo test -p computed_style what_skips`；`cargo test -p dom --test it style::`；`cargo test -p style_resolver --test it`；`cargo test -p animation --test it transitions::` |
| | 大小、top layer、`innerText`、游標、scroll anchor；不畫、點不到、不相交 | `cargo test -p layout --test it`；`cargo test -p paint --test it` |
| | 收合的內容裡 focus、選取、`checkVisibility()`、`ResizeObserver`、延遲載入的圖；捲不到 | `cargo test -p shell --test it`（`details::`、`geometry::`、`resize_observers::`、`lazy_images::`）；`cargo test -p renderer --lib scroll::` |
| 跳到收合的內容 | 打開的順序、`beforematch`、中途被 script 改掉、shadow tree | `cargo test -p dom_js --test it reveal::` |
| | 網址帶 fragment、點連結、iframe、`popstate` 和捲動的先後、上一頁、`hidden` 的樣式 | `cargo test -p shell --test it`（`details::`、`documents::`、`history::`） |
| 符號 | 大小和位置、`counter()` 的三角形、比第一行高的標記 | `cargo test -p layout --test it`（`symbols::`、`images::`）；`cargo test -p layout --lib counters::` |
| | 形狀、對齊 device pixel、顏色、`rtl` 的方向 | `cargo test -p paint --test it symbols::` |
| `<fieldset>` | 哪個是 legend、放在哪裡、寬高、flex 和 grid、絕對定位、baseline、`legend.align` | `cargo test -p layout --test it fieldset::`；`cargo test -p dom_js --test it html_elements::` |
| | 邊框、背景和陰影從哪裡開始，邊框在哪裡斷開，legend 變了時重畫 | `cargo test -p paint --test it`（`fieldset::`、`paint_controller::a_fieldsets_legend`） |
| | 捲動：哪個盒子捲、範圍、`sticky`、scroll anchor、script、滾輪、拖曳、DevTools、巢狀一千層 | `cargo test -p layout --test it`（`fieldset::`、`sticky::`、`scroll_anchor::`）；`cargo test -p paint --test it hit_test::the_region`；`cargo test -p renderer --lib scroll::`；`cargo test -p shell --test it`（`clipboard::a_drag_over`、`devtools_overlay::nodes_have_box_models`、`geometry::a_thousand_levels_deep`） |
| | 移動 legend、捲動內容 | `python3 scripts/test.py scenarios fieldset` |
| `<progress>` 和 `<meter>` | 值怎麼收進範圍、在哪個區間，part 跟著屬性，規則照有沒有原生樣子換 | `cargo test -p dom --test it gauge::`；`cargo test -p style --test it`（`parts::`、`parallel::`）；`cargo test -p style_resolver --test it stylesheet::` |
| | 粗細、圓角、值的長度、邊框、顏色、`rtl`、2x；值改了、動了一步時只重畫它 | `cargo test -p paint --test it`（`theme::`、`paint_controller::a_progress`） |
| | 多久走一步、看不到時停、閒著時自己會動 | `cargo test -p renderer --lib progress_bars`；`cargo test -p shell --test it a_progress_bar_moves` |
| | `<meter>` 的原生樣子、網頁給 part 寫的樣式；改值 | `python3 scripts/test.py reftest forms/`；`python3 scripts/test.py scenarios progress` |
| 載入失敗的圖片 | 什麼時候有圖示和字、字是哪個屬性的，換了 `src`、`alt`、`title` 之後 | `cargo test -p dom --test it ua_shadow::an_image` |
| | 什麼時候是灰框，quirks 模式 | `cargo test -p style --test it parts::a_broken_image` |
| | 大小、灰框、換行、比例、`content` 的圖、換到載得到的圖 | `cargo test -p layout --test it alt_text::`；`cargo test -p computed_style an_image_that_failed` |
| | 圖示的形狀，灰框裡的字點不到，太小的不畫 | `cargo test -p paint --test it broken_image`；`python3 scripts/test.py reftest images/` |
| | 真的載入失敗之後的大小、`elementFromPoint`、選取、點連結；修好再弄壞 | `cargo test -p shell --test it images::an_image_that_fails`；`python3 scripts/test.py scenarios broken-image` |
| WPT | 清單裡這幾個元素的目錄 | `python3 scripts/test.py wpt css/css-contain/content-visibility css/css-lists html/browsers/browsing-the-web/scroll-to-fragid html/editing/the-hidden-attribute html/rendering/non-replaced-elements html/rendering/replaced-elements html/rendering/the-details-element html/rendering/widgets html/semantics/embedded-content/the-img-element html/semantics/forms/the-fieldset-element html/semantics/forms/the-legend-element html/semantics/forms/the-meter-element html/semantics/forms/the-progress-element html/semantics/interactive-elements` |

## 做過的檢查

### 弄壞程式

一共 441 條，最後都抓到：`<details>` 和藏住內容 126、符號 31、`<fieldset>` 129、`<progress>` 和 `<meter>` 66、圖片 65、修效能的改動 24。清單做完就刪了，在 git 的歷史裡（`mutants-*.toml`）。

- 第一輪漏掉的多半是測試不夠，補上了。約十條弄壞的是多餘的程式，拿掉了；其中一條拿錯了（`contain: size` 時不替 legend 留高度），WPT 抓到之後放回去、補了測試。
- 三條弄壞的才是對的，照 Chrome 量過之後改了程式：`max-height` 放不下時內容的百分比、`inline-flex` 的 `<fieldset>` 的 baseline、`<fieldset>` 自己不捲時裡面 `sticky` 的元素。

### WPT

和做之前比（`details.md` 的「做之前的 WPT」）：

| 目錄 | 之前 | 之後 |
| --- | --- | --- |
| `html/semantics/interactive-elements/the-details-element` 和 `html/rendering/the-details-element` | 29/53 | 47/53 |
| `html/semantics/interactive-elements/the-summary-element` | 2/7 | 6/7 |
| `html/editing/the-hidden-attribute` | 12/25 | 23/25 |
| `css/css-contain/content-visibility` | 130/239（做了 `<details>` 之後量的） | 196/239 |
| 檔名有 `fieldset` 或 `legend` 的 | 沒有一起量 | 113/126 |
| `html/semantics/forms/the-meter-element` | 3/7 | 7/7 |
| `html/rendering/replaced-elements/images` | 7/9 | 6/9 |

- **沒過的**都在 `.ini` 裡寫了原因。大多要 machopo 沒有的東西：`content-visibility: auto`、直排、分欄、ruby、text fragment、`command` 屬性、anchor positioning。
- **其他清單裡的測試**：每一段都跑了可能受影響的目錄（每次 500 到 5000 個），途中的退步都修好了。留下的有兩種：`content-counter-004.xht`（拿 `content` 裡的方塊字和標記比，標記改成圖形之後不同，Chrome 也過不了），和圖片那一段的 6 個。
- **圖片那一段的 6 個**原本是因為失敗的圖沒有大小、什麼都不畫才過的：4 個 grid lanes 的測試用了 WPT 裡不存在的圖；`contain-inline-size-replaced.html` 的 1 項是直排；`image-fallback-respect-max-width.html`（表格最後一列）是照比例只有 2px 高的圖，有 `max-width` 時 machopo 不把它撐到內容的高度，早就有的錯。

### 和 Chrome 160 比

- **`<details>` 和 `hidden=until-found`**：規範沒寫清楚的先問 Chrome 再照做（`checkVisibility()`、雙擊選字、`popstate` 和打開的先後）。一處刻意不同：上一頁回到同一份文件裡、有存捲動位置的項目時，只捲回原位、不打開。Chrome 第一次會打開、之後不會；規範說還原了位置就不處理 fragment。
- **符號**：1x 時大小和位置都一樣，只有邊緣反鋸齒的深淺不同。
- **`<fieldset>`**：42 種 legend 的排法、15 種邊框（逐像素）、17 種捲動，除了 `details.md` 寫的都一樣。
- **`<progress>` 和 `<meter>`**：差別只有圓角的反鋸齒，和行內盒子不到 0.5px 的高低（`docs/limitations.md`）。
- **失敗的圖片**：約 140 種情形的大小，除了 `details.md` 寫的都一樣。

### 效能

做完之後和做之前（`origin/main` 的 `ab106af1c`）比，Fedora 45，`perf` profile，兩個版本輪流跑，都在移到有 RFC 0286 和 0287 的 `main` 之前。

第一次量到變慢，原因有三個，都改了：

- **UA shadow tree 的 part 的規則放在同一堆**，每個 part 一條一條比。這份加了 `<progress>`、`<meter>` 和圖片的規則，別的控制項的 part 也要跟著比。改成照 part 的名稱分（Blink 的做法），之後再加控制項也不會拖慢別的。
- **修 `calc()` 時每個盒子都多了檢查**，沒有 `calc()` 的也付。改成先看有沒有，沒有的走原來的路。
- **每個盒子多存了進度條的位置**，`BoxFragment` 從 400 byte 變 432。和 legend 的位置合成一個指標（`BoxFragment::rare`），現在是 416。

| 頁面（時間，和做之前比） | 改之前 | 改之後 |
| --- | --- | --- |
| 八個錄好的網站和三個離線頁面，排版的中位數（各 3 輪） | +3%（-5% 到 +6%） | +1%（-2% 到 +4%） |
| 同上，算樣式的中位數 | 0% | +1%（-5% 到 +5%） |
| 圓點清單：建立、改樣式、改寬度 | -30%、-32%、-19% | 沒有再動到 |
| 1800 個表單控制項，改寬度 | +7.7% | +1.5% |
| 1500 個 flex 盒子，改寬度 | +7.0% | +3.3% |
| 4000 個有文字的盒子，改寬度 | +3.3% | +0.2% |
| 60 個表格，改寬度 | +7.9% | 0% |
| 1800 個表單控制項，改樣式的指令數 | +12% | -32% |

- 清單變快是因為符號不再當成文字排。
- 改寬度的指令數還多 1% 到 4%，分散在很多地方，主要是照規範算 `calc()` 要看的，沒有再追。
- **單次 DOM 呼叫**：`bench.py calls` 的 13 種幾乎沒變（指令數）：`setAttribute` 962 → 964，`appendChild` 1830 → 1835，其他一樣或更少。

### 過程中找到、改掉的錯

- `<details open>` 在沒有 window 的文件裡不發 `toggle`：parser 建那些文件時還不知道它們沒有 window。
- 巢狀一千層的盒子讓 renderer 用完 stack：`<fieldset>` 的程式被 inline 進每一層都呼叫的函式。搬出去之後每層從 6 KiB 降到 4 KiB。之後每一段都跑 `shell` 的測試。
- legend 換了位置，邊框的缺口留在原處：paint 比「盒子畫的東西變了沒有」時沒有比 legend。情境的截圖才看到。
- `IntersectionObserver` 把清單的標記算進清單項目的大小；`::before` 和 `::after` 早就有同樣的錯，一起改了。
- part 的規則要知道 host 有沒有原生樣子，但 shadow tree 可能在 host 算完樣式之後才建。改成走進 shadow tree 之前記。
- 失敗圖片的字在某些寬度掉到圖示下面：裝字的 `<div>` 帶著 `unicode-bidi: isolate`，行尾的空白不能懸掛。改成 `normal`。

另外單獨修的、和這份無關的錯：雙擊選字跨過子區塊、`contain: size` 的盒子的 `min-width: min-content`、有百分比的 `calc()` 在量內容時整個被丟掉。

### 整個 workspace

2026-12-31，移到有 RFC 0286 和 0287 的 `main` 之後，Fedora 45：`cargo test --workspace` 通過（12,465 個，13 個 ignored），`cargo fmt --check`、clippy（`--workspace --all-targets`）、八項 `sanity.py`、`protocol_overview.py --check` 通過。machopo 的 reftest 由 GPU process 畫也都過（`--gpu-raster`，172 個），情境 `broken-image`、`progress`、`details`、`fieldset`、`demo-forms` 都過。

WPT 跑了 `css-contain/content-visibility`、`css-lists`、`css-pseudo`、`html/rendering`、`the-img-element`、`html/semantics/forms`、`interactive-elements`、`intersection-observer`（1755 個檔案）：7 個和預期不同，在 `main` 上就是這樣。移之前還跑過 `css-values` 和 `css-flexbox`，多一個 `random-in-animations`，用這份之前的版本跑也一樣。`the-label-element/clicking-interactive-content.html` 因為這份全過了（`<label>` 裡的 `<img usemap>` 自己收點擊），預期失敗的那一項拿掉。

`<details>` 沒有 `<summary>` 時的「Details」移過來之後改從 `l10n` 拿，五種語言的字和 Chrome 160 的語言檔一樣。

- **其他平台**：沒有在 macOS 和 Windows 上跑。這份只動 HTML、CSS、排版和繪圖共用的程式，沒有哪一段是某個平台才編的。
- **不穩定的測試**（和這份無關，沒有改），原因都找到了：`devtools_lifecycle::a_subresource_on_its_way_keeps_the_network_busy` 等主 frame 的 `networkIdle` 時沒有看是哪一次載入的，機器忙時會拿到 `about:blank` 的；`eventsource::cross_origin_credentials_without_preflight_and_fatal_status_and_mime_errors` 的伺服器說回應有 31 個 byte、實際 30 個，第一個連線算錯誤，要等 3 秒以上重連。

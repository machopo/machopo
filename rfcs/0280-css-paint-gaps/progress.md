# RFC 0280 的進度：繪圖的小件

<!-- 設計理由寫在 README.md，查證寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-29
完成日期：2026-12-29（macOS，Apple M4；Linux 和 Windows 沒有跑過，見「沒有做的」）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a 問 Chrome 不確定的行為（`details.md` 的「Chromium 的行為」） | ✅ | 2026-12-29 |
| 1b 值：`background-clip` 的 `text`、別名、`-webkit-text-stroke` | ✅ | 2026-12-29 |
| 1c 畫：字的遮罩和描邊，快取和 ink | ✅ | 2026-12-29 |
| 2 `conic-gradient()`、`border-image`、`image-rendering` | ✅ | 2026-12-29 |
| 3a 樣式直接指著圖，背景圖和邊框圖搬過去；下載 `::before`、`::after` 的圖 | ✅ | 2026-12-29 |
| 3b `list-style-image`、`content` 的圖、漸層和替代文字，一般元素的 `content` | ✅ | 2026-12-29 |
| 3c 行內元素的 `vertical-align`：`middle`、`text-top`、`text-bottom` 連裡面的東西一起算 | ✅ | 2026-12-29 |
| 4 `text-decoration-skip-ink` | ✅ | 2026-12-29 |
| 5 `background-attachment` 的 `fixed` 和 `local` | ✅ | 2026-12-29 |
| 收尾：量 Speedometer，和做之前的 `main`（`8596e495`）比（使用者 2026-12-29 要求） | ✅ | 2026-12-29 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 值 | `background-clip: text`、`-webkit-background-clip`、`background` shorthand 裡的 `text`：解析、computed value、序列化 | `cargo test -p style --test it background`，`cargo test -p style_resolver --test it background_serialization`，`test.py wpt css/css-backgrounds/parsing` |
| | `-webkit-text-stroke` 和它的兩個 longhand：繼承、關鍵字是 em 的幾分之幾、顏色的插值 | `cargo test -p style --test it text_strokes`，`cargo test -p style_resolver --test it text_strokes` |
| | 沒寫顏色的裝飾線照描邊或填色的顏色 | `cargo test -p style --test it decorations` |
| 遮罩 | 裡面有哪些字：區塊、浮動、行內區塊、絕對定位、裝飾線、描邊、marker；行內元素逐行、bidi、行尾的連字號；table 的列和欄；canvas 不裁 | `cargo test -p paint --test it text_clip::`，`test.py wpt css/css-backgrounds/background-clip` |
| | 只留下字的部分，底下原本的東西不變，空的 tile 也是 | `cargo test -p raster a_layer_cut_by_a_mask` |
| 描邊 | 在填色上、在刪除線下，沒有陰影；選取時照 Chrome | `cargo test -p paint --test it stroke` |
| 快取 | 改了裡面的字，外面盒子的背景重畫；沒改就沿用 | `cargo test -p paint --test it text_in_a_box` |
| 平鋪 | 一塊就蓋滿的背景只畫一次，任何一邊蓋不到就照樣平鋪 | `cargo test -p paint --lib background` |
| `conic-gradient()` | 解析、序列化、computed value（角度和百分比的色標、`from`、`at`、色彩空間）和插值 | `cargo test -p css images_serialize_as_written`，`cargo test -p style --test it conic`，`test.py wpt css/css-images/parsing` |
| | 畫：繞著中心、從上面開始、超過一圈的色標、`repeating-` | `cargo test -p paint --lib conic`，`cargo test -p raster a_sweep`，`test.py wpt css/css-images` |
| `border-image` | 九宮格：切片和寬度怎麼算、放不下時縮小、對齊 device pixel、`stretch`、`repeat`、`round`、`space`、`fill` | `cargo test -p paint --lib border_image` |
| | 畫什麼：點陣圖、SVG 圖、漸層、`image-set()`；outset；行內元素逐行；`border-collapse` 不畫 | `cargo test -p paint --test it border_image::`，`test.py wpt css/css-backgrounds` |
| | 圖載入中兩個都不畫，失敗時畫邊框；動圖照樣播 | `cargo test -p renderer border_image` |
| | 作者設了 `border-image-*` 的控制項用 CSS 的樣子畫 | `cargo test -p style --test it form_controls::`，`test.py wpt css/css-ui/compute-kind-widget-generated` |
| `image-rendering` | 解析、繼承、讀回；只重畫、不重新排版 | `cargo test -p style --test it image_rendering`，`cargo test -p style_resolver --test it image_rendering`，`cargo test -p layout --lib` |
| | `<img>`、`<canvas>`、背景、邊框圖各用哪一種取樣 | `cargo test -p paint --test it image_rendering` |
| 有邊框的背景 | 圖只畫到不透明的實線邊框的內緣，半透明、虛線、`double` 和有邊框圖的照舊；`padding-box`、`content-box` 的不變；1.5x 時也只畫一塊 | `cargo test -p paint --test it a_backgrounds`，`cargo test -p paint --test it a_collapsed_border` |
| 動圖 | 裁到字的背景是動圖時照樣播 | `cargo test -p shell --test it animated_images_advance` |
| 樣式的圖 | `::before`、`::after`、`::marker` 的背景、邊框和 `content` 的圖會下載；`display: none` 的、CSP 擋掉的不下載；同一個網址一份文件一張，iframe 不會拿到外層頁面的 | `cargo test -p style --test it cascade::`，`cargo test -p renderer --lib frame_view` |
| | 圖到了或失敗時，背景和邊框只重畫，`content` 和 marker 只重建那個元素的盒子 | `cargo test -p renderer --lib boxes_of_images` |
| `content` | 解析、序列化、computed value：圖、漸層、`image-set()`、`/` 後面的替代文字 | `cargo test -p style_resolver --test it cssom::`，`test.py wpt css/css-content` |
| | 圖和文字、counter 混著；每一種 `display`；載入中、失敗、沒有自然大小；換了 device scale factor | `cargo test -p layout --test it images::` |
| | 一般元素只有一張圖時被取代，哪些元素不會 | `cargo test -p layout --test it replace`，`test.py wpt css/css-content` |
| `list-style-image` | 解析、`list-style` shorthand、computed value、繼承 | `cargo test -p style_resolver --test it cssom::`，`test.py wpt css/css-lists` |
| | 大小、7px 的間隔、內側和外側、比第一行高時往下推、失敗時變回圓點 | `cargo test -p layout --test it marker` |
| | 畫：點陣圖、SVG、漸層；換了漸層會重畫 | `cargo test -p paint --test it generated_images`，`cargo test -p paint --test it another_gradient` |
| `vertical-align` | 行內元素的 `middle`、`text-top`、`text-bottom` 照它在每一行上的內容算，互相包、換行、放不下退回時也是 | `cargo test -p layout --test it vertical_align` |
| 行內的負 margin | 內容只往左移一次 | `cargo test -p layout --test it a_negative_margin` |
| `text-decoration-skip-ink` | 解析、繼承、computed value、動畫、`::marker` 可以設；改了只重畫 | `cargo test -p style --test it`，`cargo test -p style_resolver --test it cssom::`，`cargo test -p layout --lib`，`test.py wpt css/css-text-decor` |
| | 哪些字元不避開；ligature、好幾個 glyph 的 cluster、從右到左 | `cargo test -p text skip_ink`，`cargo test -p text --test it shape_` |
| | 外框線和線交在哪裡：直線、曲線、合成的粗體和斜體、彩色的字；記住的那一份和重算的一樣 | `cargo test -p text --lib ink::` |
| | 每個字用自己的字型和位置；`text-overflow` 藏起來的不算；選取的部分有哪些字 | `cargo test -p layout --test it text_ink::` |
| | 線斷在哪裡：每一種線、上線、刪除線不斷、粗細、2x、頁面上的任何位置；陰影跟著斷 | `cargo test -p paint --test it skip_ink::`，`cargo test -p paint --lib text_decoration` |
| | 選取的部分和兩側各自算；字型還在載入時線是完整的 | `cargo test -p paint --test it a_selected_underline`，`cargo test -p shell --test it selection_painting::`，`cargo test -p renderer --lib paint_skips_draw_glyphs` |
| `background-attachment: fixed` | 照 viewport 定位，盒子只是窗口：圓角、不透明的邊框、好幾層、行內元素逐行、table 的列和欄、canvas、iframe；有 `transform` 時照 `scroll` | `cargo test -p paint --test it background_attachment::`，`test.py wpt css/css-backgrounds css/CSS2/backgrounds css/css-transforms` |
| | 捲動時只有 clip 移動；只 raster 窗口附近的 tile，不夠分時露得出來的先拿；整塊在 clip 外的不送、不等它的圖 | `cargo test -p compositor --lib fixed_background`，`cargo test -p compositor --lib clip` |
| `background-attachment: local` | 跟著內容捲、照整個內容定位；從右到左和倒著排的容器；不能捲的盒子照 `scroll`；在邊框之前或之後畫 | `cargo test -p paint --test it background_attachment::`，`test.py wpt css/css-backgrounds` |
| 視窗 | `about:demo` 的漸層字和空心字，「Change the words」改了字、漸層跟著變；圓餅圖、菱形的邊框和像素圖，「Change the pictures」換了畫法；清單的勾、連結的圖示和變成圖的字，「Change the icons」換了圖、字跟著移動；實線、點線和波浪線的底線避開字，「Draw the lines whole」把缺口補滿；捲動時不動的漸層和跟著字捲的橫線紙，「Tie them to the boxes」讓兩個都跟著盒子 | `python3 scripts/test.py scenarios backgrounds` |

## 做過的檢查

2026-12-29，macOS，Apple M4，五段各跑一次；rebase 到升級 Vello 之後的 `main`（`6d40951c`）再全部跑一次，下面是這一次的結果。mutation test、和 Chrome 比、Speedometer 與效能的數字是 rebase 之前的。

### 測試

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 11,039 條過，13 條略過，2 條沒過：`renderer` 的 `resource_timing::tests::a_loads_times` 和 `bindings` 的 `cpu_profiles::idle_and_busy_out_of_script`，都是下面說的不穩定的測試，單獨跑 30 次和 15 次都過 |
| clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 全過 |
| `test.py reftest` | 170 份都過 |
| `test.py scenarios backgrounds text-effects`，沒有視窗的和真的視窗（`--window`，rebase 之前跑的）各一次 | 過，截圖看過 |

**改了一份既有的 reftest**，`text/t17-text-decorations.html`：它期待填色透明時 `line-through` 還是 `color` 的顏色，Chrome 160 不畫那條線；它用整塊的 Ahem 字加底線，照新規則整條都避開，加上 `text-decoration-skip-ink: none`。

**不穩定的兩條**，都不是這份造成的，沒有在這裡修：

- `resource_timing::tests::a_loads_times`：先後讀 `Instant::now()` 和 `TimeTicks::now()`，再要求兩個時間照順序，差距在微秒的捨入以內時就反過來。單獨跑過 25 次失敗 7 次，也跑過 30 次都過。
- `bindings` 的 `cpu_profiles::idle_and_busy_out_of_script`：要 V8 的 profiler 在每段 100 ms 裡至少取到 30 個樣本。整個 `bindings` 的測試一起跑時，GC 的測試占滿所有核心，取樣的 thread 排不到，60 次失敗 21 次；單獨跑 60 次都沒有失敗。

### 和 Chrome 比

都是 Chrome for Testing 160，差別都找到原因：這份的寫在 `docs/limitations.md`，其他是既有的（後備字型、2x 時線的上下差 1 到 2px）和反鋸齒。

| 哪些 | 比了什麼 |
| --- | --- |
| `content` 的圖、marker | 十幾頁不同的寫法（內側和外側、每一種 `display`、每一種標籤、載入中、失敗、SVG、`image-set()`），盒子的位置和大小，再比 1x 的像素 |
| 行內元素的 `vertical-align` | 10 種值兩兩互相包、前後相接，加上換行、float、不同的字型，共 560 種寫法。`middle`、`text-top`、`text-bottom` 最常見的寫法原本差 19px，現在都在 1px 以內（machopo 的 baseline 取整數） |
| 底線的缺口 | 100 多種寫法，1x 和 2x：每一種線、粗細、位移、合成的粗體和斜體、十幾種語言、從右到左、`letter-spacing`、陰影、選取一部分。缺口的左右兩端全部相同或差 1px |
| 固定的背景 | 四組頁面、捲動前後各截一張：每一種盒子的 `fixed` 和 `local`、混用、圓角、陰影、從右到左和倒著排的容器 |

### WPT

前後過了多少在 `details.md`，清單多了 325 份。清單裡有的，每一段都跑過改到的目錄，rebase 之後再跑這些目錄的 10,954 份，沒有這份造成的退步。

- **`main`（`8596e495`）上也不過的**，和這份無關，沒有動：`text-overflow-012`、`-022`、`float-nowrap-8`、`-9`、`text-indent-min-max-content-001`、`selection-background-painting-order`、`drop-shadow-clipped-001`、`will-change-blur-filter-under-clip`、`input-type-button-clip`。
- **第 4 段的執行檔也不過的 4 份**，和繪圖無關，前幾段沒有跑到那些目錄，沒有在這裡查：`cssom-view/MediaQueryList-addListener-handleEvent`、`dom/events/EventListener-incumbent-global-1`、`-2`、`the-dialog-element/inertness-with-modal-dialogs-and-iframes`。
- **放寬的 1 份**：`css-tables/tentative/paint/background-image-column.html` 的 fuzzy 從 140 個像素改成 323 個，都只差 1 階。它的參考頁現在從邊框的內緣開始畫漸層，左邊 2 欄像素走 Vello 的另一條混色的路，進位不同。
- **還不過的 `css-pseudo/marker-text-decoration-skip-ink.html`**：缺口都對，差在空的 `<li>` 的 marker 結尾多一個空白寬的底線（`docs/limitations.md`）。
- **清單外有 2 份從過變成不過**：`cross-fade()` 和 `image-orientation: none` 的各一份，原本兩邊都沒有畫，所以「過」。
- **`css-pseudo/text-selection.html` 在 debug build 會 panic**（`crates/text/src/shape/positions.rs` 的檢查，兩種算法的寬度差 0.000003 px），第 2 段的執行檔也是，不在清單裡。沒有在這裡修。
- **`span-limits`**（6 萬多列的 table）在電腦忙時逾時一次，單獨跑過。它的時間幾乎都是 table 的排版，3 萬列一次 6 到 10 秒，原本就這樣。

### mutation test

302 條（spec 在「RFC 0280 stage 5」那個 commit 的這個資料夾裡），全部抓到，在原始碼的複本裡同時跑。第一輪沒抓到的大多補了測試，值得記的：

- **多餘的程式，拿掉了**：描邊寬度變了不必重新排版，只重做 fragment；被取代的 list item 換成 block；`content` 的 `/` 不能在最前面的檢查；`local` 的判斷多算的一步。
- **一起跑才看得到的**：`image-set()` 在元素、pseudo-element 和 marker 上各自要記下來，原本三種寫在同一頁，記到一種就全部重建；屬性裡的 U+0000，平行和單執行緒各有一份同樣的程式，測試只走到一份，改成共用。
- **兩個重複的保險互相擋住**：`PaintController` 從上次的結果拿、記下這一次的。補了「外面的盒子加了 `perspective` 要重畫」的測試，兩條都抓到。
- **斷言本來是空的 3 處**：引號寫錯、宣告沒有生效的；高度是 0、本來就不畫的漸層；沒有 `counter-reset`、怎樣都看不到的 counter。
- **等價的 3 條**，從清單拿掉，寫在 `docs/test-gaps.md`。

### 過程中找到的 bug

**原本就有的，一起修了**，都補了測試：

- **認錯 frame 的圖**：iframe 的 CSP 是 `img-src 'none'`，外層頁面用過同一個網址時，iframe 照樣畫出那張圖。
- **`::before`、`::after` 的背景圖和邊框圖從來沒有下載**，除非頁面上有元素用同一個網址。
- **行內的負 margin 算了兩次**：一行的第一個東西有負的左 margin、超出行首時，內容多往左移一次。
- **捲動容器的 layer 範圍算錯**：從右到左或 `column-reverse` 的容器，內容往左或往上長，layer 卻從容器的左上角算起，捲過去的部分沒有畫。

**原本就有的，記進 `docs/limitations.md`、沒有修**：捲動的 pseudo-element；從右到左的文字只選取一部分時不畫反白；一段開頭的 float 比容器還寬時，放到第一行下面（Chrome 放在最上面）。

**這份寫錯、比對 Chrome 或跑既有的測試才找到的**：

- `image-set()` 沒有一個能用的選項時，邊框圖被當成還在載入，邊框就不見了。
- `list-style` 多收了兩種無效的寫法：圖加兩個 `none`，和圖、type 再加一個 `none`。
- pseudo-element 和它的圖共用同一個 id，`getComputedStyle(e, '::before')` 讀到圖的大小。圖改成自己的 `BoxRole::GeneratedImage`。
- 底線的缺口：少加了文字在頁面上的位置；線的位置要從取整過的 ascent 算；寬度是奇數的點線和虛線，裁切的範圍沒有跟著線移半個像素；選取的字旁邊多一個缺口。
- 主 frame 捲動時選錯 tile：viewport 的捲動在 property tree 裡沒有自己的節點，compositor 以為固定的 layer 和它的 clip 一起動，不替捲過來的部分準備 tile。

### 效能

`perf` profile，2x（Speedometer 是 1x）。除了 Speedometer，「之前」都是改到它的那一段之前的執行檔，輪流跑。

**Speedometer**

和做之前的 `main`（`8596e495`）輪流各跑 3 次、每次 10 個 iteration，20 個 suite 的幾何平均是 1.000，**沒有變**；每個 suite 從 −1.8% 到 +2.5%，記憶體的峰值從 −2.0% 到 +3.6%。單位是 ms，括號裡是 95% 區間：

| Suite | `8596e495` | 做完 | 變化 | 記憶體的峰值 |
| --- | --- | --- | --- | --- |
| TodoMVC-JavaScript-ES5 | 19.9（19.6 到 20.1） | 19.8（19.6 到 20.2） | −0.5% | −0.5% |
| TodoMVC-JavaScript-ES6-Webpack-Complex-DOM | 27.0（26.4 到 27.4） | 26.7（26.4 到 27.2） | −0.9% | +1.0% |
| TodoMVC-WebComponents | 10.4（10.3 到 10.6） | 10.5（10.4 到 10.6） | +0.5% | −0.7% |
| TodoMVC-React-Complex-DOM | 18.8（18.6 到 19.1） | 18.9（18.6 到 19.1） | +0.8% | +0.5% |
| TodoMVC-React-Redux | 18.9（18.8 到 19.1） | 18.7（18.6 到 18.8） | −1.1% | +0.3% |
| TodoMVC-Backbone | 12.5（12.2 到 12.6） | 12.3（12.1 到 12.5） | −1.6% | −1.7% |
| TodoMVC-Angular-Complex-DOM | 16.3（16.1 到 16.7） | 16.2（16.1 到 16.5） | −0.6% | −0.2% |
| TodoMVC-Vue | 11.5（11.5 到 11.8） | 11.6（11.4 到 11.8） | +0.9% | +0.3% |
| TodoMVC-jQuery | 66.1（65.6 到 66.9） | 65.9（65.2 到 66.5） | −0.2% | +0.6% |
| TodoMVC-Preact-Complex-DOM | 6.7（6.6 到 6.9） | 6.7（6.6 到 6.8） | +0.0% | +2.1% |
| TodoMVC-Svelte-Complex-DOM | 5.9（5.9 到 6.1） | 6.1（6.0 到 6.1） | +2.5% | −0.3% |
| TodoMVC-Lit-Complex-DOM | 10.6（10.5 到 10.7） | 10.7（10.7 到 10.8） | +0.9% | −2.0% |
| NewsSite-Next | 37.5（37.3 到 37.8） | 38.0（37.8 到 38.2） | +1.2% | +3.6% |
| NewsSite-Nuxt | 32.8（32.3 到 33.1） | 33.1（32.6 到 33.4） | +1.1% | +1.6% |
| Editor-CodeMirror | 11.7（11.6 到 12.0） | 11.7（11.6 到 12.0） | −0.4% | −0.3% |
| Editor-TipTap | 22.0（21.7 到 22.5） | 22.0（21.7 到 22.6） | +0.2% | −0.4% |
| Charts-observable-plot | 24.0（23.4 到 24.7） | 23.7（23.3 到 24.5） | −1.2% | +1.8% |
| Charts-chartjs | 27.4（27.1 到 27.8） | 27.7（27.2 到 27.9） | +0.7% | −0.5% |
| React-Stockcharts-SVG | 45.7（45.4 到 46.1） | 45.8（45.1 到 46.4） | +0.0% | −0.5% |
| Perf-Dashboard | 25.1（24.8 到 25.4） | 24.6（24.4 到 25.1） | −1.8% | −1.3% |

- **NewsSite 的兩個 suite 慢了約 1%（0.3 ms）**：看起來偏慢的 4 個再各跑 8 次，NewsSite-Next 是 37.7 變 38.0 ms（+0.8%），NewsSite-Nuxt 是 32.7 變 33.0 ms（+0.9%），兩次量的方向都一樣。原因沒有查：可能是真的多做了事，也可能只是兩個 build 的程式碼排列不同（同樣的程式碼編兩次也會差這麼多，`docs/benchmarks.md`）。
- **其他兩個是雜訊**：Svelte 是 6.0 變 6.1 ms，區間重疊；Lit 都是 10.7 ms。NewsSite-Next 的記憶體第一次多 3.6%，第二次少 5.9%，也是。

**raster**：一頁 80 段長文從頭捲到尾，810 個 tile，每個 tile 平均：

| 頁面 | 之前 | 做完 |
| --- | --- | --- |
| 一般的字 | 0.45 ms | 0.44、0.46 ms |
| `<body>` 有漸層背景 | 5.14 ms | 0.56 ms |
| `<body>` 有 `1px solid` 的邊框和漸層背景 | 5.12 ms | 0.53 ms |
| 每段有 `1px solid` 的邊框和漸層背景 | 1.18 ms | 0.54 ms |
| 每段的邊框是漸層的 `border-image`，拉伸、`round` | 不畫 | 0.43、0.58 ms |
| `<body>` 有 `conic-gradient()` 的背景 | 不畫 | 0.64 ms |
| 整個 `<body>` 是漸層字 | 不畫 | 0.78 到 0.85 ms |
| 每段各自是漸層字 | 不畫 | 0.70 ms |
| 每段都是空心字 | 不畫 | 1.13 ms |

- 漸層字慢在每個 tile 多兩層 layer；整個 `<body>` 的還要走過整份錄下來的字，才知道哪些在 tile 裡。最壞的情況是一般頁面的 1.7 倍，不用為它替 `DrawRecord` 另外做索引。
- 空心字慢在外框線：Vello 不快取描邊的字形，每個 tile 都重新展開。
- 半透明、虛線的邊框底下的漸層還是慢（「已決定的事項」第 5 條）。
- Vello 升級之後沒有變：rebase 前後的執行檔輪流各跑 2 次，一般的字、漸層背景、有邊框的漸層、兩種漸層字和空心字，每個 tile 都差不到 0.1 ms，沒有一種變慢。

**樣式**：6,000 個小元素、每個 frame 都重算樣式和重畫，背景是 4 KB 的 `data:` 網址時每個 frame 33.3 ms 變 16.7 ms，20 KB 時 66.7 ms 變 16.7 ms（16.7 ms 是螢幕更新的上限）。3,000 個 block 全部一起重算：`<li>` 慢了 2 到 3%（每個 0.1 µs，每個 marker 多看一次有沒有圖），其他沒有變。

**排版**：沒有用到 `middle`、`text-top`、`text-bottom` 的頁面差在雜訊裡；用到的整頁重排一次多 0 到 5%，一個圖示約 0.05 µs。

**底線**：4,000 個連結的頁面，每個 frame 全部重畫，`LocalFrameView::PaintTree` 的中位數：

| 頁面 | 之前 | 之後 |
| --- | --- | --- |
| 沒有底線 | 1.42 ms | 1.40 ms |
| 連結 | 1.57 ms | 1.63 ms |
| 連結，點線 | 1.58 ms | 1.64 ms |
| 連結，1 到 250 種不同的字級 | 2.35 到 2.42 ms | 2.44 到 2.56 ms |
| 連結，4,000 種不同的字級 | 2.52 ms | 4.59 ms |

- 第一次畫（還沒有記過的答案）多約 0.1 ms。
- 4,000 種字級是刻意做的最差情況：`GlyphInk` 最多記 256 組「字型和大小」，超過就整批丟掉重算。

**固定的背景**：記憶體和捲動的數字在 `details.md`。30 個 viewport 大小的比照 `scroll` 畫多約 60 MB，捲動都是 60 fps。沒有用到的頁面，4,000 列每個 frame 全部重畫，中位數：

| 頁面 | pre-paint：之前 | 之後 | paint：之前 | 之後 | layout：之前 | 之後 |
| --- | --- | --- | --- | --- | --- | --- |
| 純文字 | 0.76 ms | 0.78 ms | 1.48 ms | 1.37 ms | 4.44 ms | 4.40 ms |
| 有邊框和漸層 | 0.80 ms | 0.82 ms | 1.49 ms | 1.55 ms | 4.90 ms | 4.60 ms |
| 每列兩個行內元素 | 0.82 ms | 0.87 ms | 1.87 ms | 1.90 ms | 7.60 ms | 7.63 ms |

pre-paint 多 0.02 到 0.05 ms，其他差在雜訊裡。行內元素有沒有固定的背景由 `layout` 記在盒子上：pre-paint 自己逐行看的話是 1.11 ms。

### 沒有做的

- Linux 和 Windows 沒有跑過。這份沒有動到平台專屬的程式。

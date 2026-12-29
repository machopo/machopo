# RFC 0280 的進度：繪圖的小件

<!-- 設計理由寫在 README.md，查證寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-29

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
| 收尾：量 Speedometer，和做之前的 `main`（`8596e495`）比（使用者 2026-12-29 要求；做到一半的各段不量） | | |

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

### 第 1 段

2026-12-29，macOS，Apple M4。

**測試**

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 10,771 條過，13 條略過，沒有失敗 |
| clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 全過 |
| `test.py reftest`（全部 170 份） | 過。`text/t17-text-decorations.html` 改了：它期待填色透明時 `line-through` 還是 `color` 的顏色，Chrome 160 不畫那條線 |
| `test.py scenarios` 的 `backgrounds`、`text-effects` | 過，截圖看過 |

**WPT**

| 目錄 | 結果 |
| --- | --- |
| `css/css-backgrounds`、`css/css-text-decor`、`css/fill-stroke`、`css/css-images` | 沒有退步；清單多了 30 份 |
| `css/css-text`、`css/css-pseudo`、`css/css-transitions`、`css/css-masking`、`css/compositing`、`css/filter-effects`、`css/CSS2/backgrounds`、`css/css-transforms`、`css/css-content` | 沒有這份造成的退步 |

- **`main`（`8596e495`）上本來就不過的 4 份**，畫面的 hash 也相同，沒有動：`css-pseudo/selection-background-painting-order.html`、`css-text/text-indent/text-indent-min-max-content-001.html`、`filter-effects/drop-shadow-clipped-001.html`、`filter-effects/will-change-blur-filter-under-clip.html`。
- **`main` 上就已經過了、`.ini` 還寫失敗的**，也沒有動：`css-images` 的 `object-fit-*-png-00{1,2}c` 和 `object-position-png-00{1,2}c` 共 8 份、`css-content` 的 1 份，`css-text`、`css-pseudo`、`css-transitions` 的 11 項。
- 沒有加進清單的 `clip-text-*`，原因寫在 `include.txt` 的註解裡。

**mutation test**

43 條（`mutants-1.toml`），全部抓到。第一輪沒抓到的 3 條：

- 描邊寬度變了要重新排版：不需要，它只影響畫面和 ink，改成只重做 fragment，這一條拿掉。
- 連字號不在行內元素的盒子裡：補了 `layout` 的測試。
- 遮罩裡的行內區塊：補了兩個重疊的例子。

**效能**

一頁 80 段長文，2x，從頭捲到尾，raster 810 個 tile，每個 tile 平均花的時間（`perf` profile）：

| 頁面 | 平鋪改之前 | 平鋪改之後 |
| --- | --- | --- |
| 一般的字 | 0.44 ms | 0.45 ms（`main` 0.45 ms） |
| `<body>` 有一般的漸層背景 | 5.14 ms（`main`） | 0.58 ms |
| 整個 `<body>` 是漸層字 | 5.30 ms | 0.78 ms |
| 每段各自是漸層字 | 1.16 ms | 0.70 ms |
| 每段都是空心字 | 1.16 ms | 1.13 ms |

- 沒有用到這些功能的頁面沒有變慢。
- 漸層字慢在每個 tile 多兩層 layer；整個 `<body>` 的還要走過整份錄下來的字，才知道哪些在 tile 裡。最壞的情況是一般頁面的 1.7 倍，不用為它替 `DrawRecord` 另外做索引。
- 空心字慢在外框線：Vello 不快取描邊的字形，每個 tile 都重新展開。

### 第 2 段

2026-12-29，macOS，Apple M4。

**測試**

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 10,801 條過，13 條略過，1 條失敗：`bindings` 的 `cpu_profiles::idle_and_busy_out_of_script`，不是這一段造成的（見下面） |
| clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 全過 |
| `test.py reftest` | 過 |
| `test.py scenarios backgrounds` | 過，截圖看過 |

- **`idle_and_busy_out_of_script` 本來就不穩定**：它要 V8 的 profiler 在每段 100 ms 裡至少取到 30 個樣本。整個 `bindings` 的測試一起跑時，GC 的測試占滿所有核心，取樣的 thread 排不到，60 次失敗 21 次；單獨跑 60 次、限制 3 條 thread 跑 40 次都沒有失敗。`bindings` 沒有依賴這一段改到的 crate。沒有在這裡修。

**WPT**

- 這一段的 240 份，前後的數字在 `details.md`；清單多了 194 份，6 份 `.ini` 更新或刪掉。
- `css` 的 21 個目錄、`html/rendering`、`html/semantics/embedded-content`、`html/canvas`、`svg` 裡清單有的 8,349 份：沒有留下這一段造成的退步。
- **過程中找到的 bug**：`image-set()` 沒有一個能用的選項時，邊框圖被當成還在載入，邊框就不見了。改成畫邊框，補了測試。
- **放寬的**：`css-tables/tentative/paint/background-image-column.html` 的 fuzzy 從 140 個像素改成 323 個，都只差 1 階。它的參考頁現在從邊框的內緣開始畫漸層，左邊 2 欄像素走 Vello 的另一條混色的路，進位不同。
- **第 1 段就不過的 6 份**，沒有動：第 1 段寫的 3 份，加上 `CSS2/floats/float-nowrap-8.html`、`float-nowrap-9.html` 和 `html/rendering/widgets/button-layout/input-type-button-clip.html`（第 1 段沒有跑這幾個目錄；用第 1 段的執行檔跑，畫面的 hash 相同）。

**mutation test**

69 條（`mutants-2.toml`），全部抓到。分成三份在原始碼的複本裡同時跑。第一輪沒抓到的 7 條：

- 補了測試的 5 條：`round` 該四捨五入、右邊寬度的百分比照寬度算、寬度相接時不畫浮點誤差留下的細條、`padding-box` 的背景不畫到邊框底下、`image-set()` 沒有能用的選項時畫邊框（測試有寫，但是引號寫錯，宣告沒有生效）。
- 寫錯的 1 條：`image-rendering` 不重新排版，改成真的比較它，並改跑 `layout` 的測試。
- 等價的 1 條，拿掉：角度和百分比在不收的地方相加，後面還有一次檢查（`docs/test-gaps.md`）。

**效能**

和第 1 段同樣的頁面和做法，每個 tile 平均花的時間：

| 頁面 | 第 1 段 | 第 2 段 |
| --- | --- | --- |
| 一般的字 | 0.44、0.46 ms | 0.46、0.44 ms |
| 整個 `<body>` 是漸層字 | 0.83、0.85 ms | 0.85、0.85 ms |
| `<body>` 有 `1px solid` 的邊框和漸層背景 | 5.12 ms | 0.53 ms（沒有邊框 0.56 ms） |
| 每段有 `1px solid` 的邊框和漸層背景 | 1.18 ms | 0.54 ms（沒有邊框 0.54 ms） |
| 每段的邊框是漸層的 `border-image`，拉伸 | 不畫 | 0.43 ms |
| 每段的邊框是漸層的 `border-image`，`round` | 不畫 | 0.58 ms |
| `<body>` 有 `conic-gradient()` 的背景 | 不畫 | 0.64 ms |

- 沒有用到這些功能的頁面沒有變慢；前兩列是兩個版本交錯各跑兩次。
- 半透明、虛線的邊框還是慢（「已決定的事項」第 5 條）。

**查到的既有問題**：`::before`、`::after` 的背景圖從來沒有下載（除非頁面上有元素用同一個網址），第 1 段的執行檔也是。記進 `docs/limitations.md`。

### 第 3 段

2026-12-29，macOS，Apple M4。

**測試**

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 10,839 條全過，13 條略過。3b 做完那一次有 1 條失敗：`bindings` 的 `cpu_profiles::idle_and_busy_out_of_script`，第 2 段查過，機器忙時取樣不夠；單獨跑 5 次都過 |
| clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 全過 |
| `test.py reftest` | 170 份都過 |
| `test.py scenarios backgrounds` | 過，截圖看過 |

- **`resource_timing::tests::a_loads_times` 本來就不穩定**：它先後讀 `Instant::now()` 和 `TimeTicks::now()`，再要求兩個時間照順序，差距在微秒的捨入以內時就反過來。單獨跑 25 次失敗 7 次；這一段沒有改到那個檔案。沒有在這裡修。

**和 Chrome 比**

Chrome for Testing 160，十幾頁不同的寫法（內側和外側的 marker、每一種 `display`、每一種標籤、載入中、失敗、SVG、`image-set()`），盒子的位置和大小逐個比，再比 1x 的像素。除了 `docs/limitations.md` 寫的幾處，全部一樣。

**WPT**

- 前後的數字在 `details.md`。清單多了 4 份（其他目錄裡用到 `content` 的圖的），38 份 `.ini` 更新或刪掉，另外 3 份只改了過期的說明。
- `css` 的 18 個目錄裡清單有的 5,511 份跑了三次，最後的版本再跑 15 個目錄的 4,947 份：沒有退步。不過的 8 份第 2 段的執行檔也不過，畫面的 hash 相同：`text-overflow-012`、`-022`、`text-indent-min-max-content-001`、`float-nowrap-8`、`-9`、`selection-background-painting-order`、`drop-shadow-clipped-001`、`will-change-blur-filter-under-clip`。
- `css-content`、`css-lists`、`css-pseudo`、`CSS2`、`css-inline`、`css-images` 整個目錄的 7,901 份（含不在清單裡的）和第 2 段比：清單裡的沒有退步。清單外有 2 份從過變成不過（`cross-fade()` 和 `image-orientation: none` 的各一份）：原本兩邊都沒有畫，所以「過」。
- `css-pseudo/text-selection.html` 在 debug build 會 panic（`crates/text/src/shape/positions.rs` 的檢查，兩種算法的寬度差 0.000003 px），第 2 段的執行檔也是，不在清單裡。沒有在這裡修。

**過程中找到的 bug**

- **認錯 frame 的圖**（原本就有）：iframe 的 CSP 是 `img-src 'none'`，外層頁面用過同一個網址時，iframe 照樣畫出那張圖。圖改成跟著文件之後就不會，補了測試。
- **行內的負 margin 算了兩次**（原本就有，一般的文字也是）：一行的第一個東西有負的左 margin、超出行首時，內容多往左移一次。改成照第一個東西的位置，補了測試。
- **`list-style` 多收了兩種無效的寫法**（這一段寫錯的）：圖加兩個 `none`，和圖、type 再加一個 `none`。WPT 的 `list-style-020` 找到的。
- **pseudo-element 和它的圖共用同一個 id**（這一段寫錯的）：`getComputedStyle(e, '::before')` 讀到圖的大小。圖改成自己的 `BoxRole::GeneratedImage`。
- **捲動的 pseudo-element**（原本就有，沒有修）：記進 `docs/limitations.md`。

**mutation test**

64 條（`mutants-3.toml`），全部抓到。分成幾份在原始碼的複本裡同時跑。第一輪沒抓到的 11 條：

- 補了測試的 7 條：`image-set()` 在 pseudo-element、marker 上各自要記下來（原本三種寫在同一頁，記到一種就全部重建）；`<img>` 已經載好的圖，樣式第一次用到時當場就有；`@container` 的規則在排版途中帶進來的圖；藏起來的漸層（原本的測試高度是 0，本來就不畫）；`display: contents` 的元素不會被圖取代，裡面的 top layer 照樣顯示；屬性裡的 U+0000（平行和單執行緒各有一份同樣的程式，測試只走到一份，改成共用）。
- 多餘的程式 2 條，直接拿掉：被取代的 list item 換成 block（它本來就不會有 marker）、`/` 不能在最前面（後面還有一次檢查）。
- 等價的 2 條，從清單拿掉，記進 `docs/test-gaps.md`。
- 順便發現一條空的斷言：被取代的元素裡面的 counter 不算，原本因為沒有 `counter-reset`，怎樣都看不到。修好，並多加一條 mutant。

**效能**

`perf` profile，和第 2 段的執行檔（`6068e5a5`）輪流跑。

6000 個小元素、每個 frame 都重算樣式和重畫，每個 frame 的時間（16.7 ms 是螢幕更新的上限）：

| 背景 | 第 2 段 | 第 3 段 |
| --- | --- | --- |
| 沒有圖、檔案、1 KB 的 `data:` 網址 | 16.7 ms | 16.7 ms |
| 4 KB 的 `data:` 網址 | 33.3 ms | 16.7 ms |
| 20 KB 的 `data:` 網址 | 66.7 ms | 16.7 ms |

3000 個 block，全部一起重算的時間（中位數）：

| 頁面 | 只換顏色：第 2 段 | 第 3 段 | 換字的大小：第 2 段 | 第 3 段 |
| --- | --- | --- | --- | --- |
| `<p>` | 2.9 ms | 2.9 ms | 5.4 ms | 5.4 ms |
| `<p>`，有 `::before` | 7.5 ms | 7.4 ms | 7.6 ms | 7.6 ms |
| `<p>`，有背景圖 | 3.0 ms | 2.9 ms | 5.5 ms | 5.4 ms |
| `<li>` | 12.5 ms | 12.8 ms | 13.0 ms | 13.4 ms |
| `<div>` 裡的 `<p>` 裡的 `<b>` | 7.8 ms | 7.9 ms | 15.6 ms | 15.6 ms |

- `<li>` 慢了 2 到 3%（每個 0.1 µs）：每個 marker 多看一次有沒有圖。沒有再處理。

**行內元素的 `vertical-align`**

行內元素的 `middle`、`text-top`、`text-bottom` 原本照它自己的字型和 `line-height` 算，不看裡面的東西，60px 高的圖示旁邊的字比 Chrome 低 19px。改成照這一行上所有的內容算。

- **和 Chrome 比**：10 種值兩兩互相包、前後相接，加上換行、float、不同的字型，共 560 種寫法。這三種值最常見的寫法原本差 19px，現在都在 1px 以內（machopo 的 baseline 取整數）。Ahem 的 17 種有 16 種完全相同，寫成測試。剩下差超過 1px 的是既有的：`top`、`bottom` 和別的位移互相包、空的行內元素、`sub` 和 `super` 的 1px。
- **WPT**：21 個目錄清單裡有的 5,403 份沒有退步。含不在清單裡的，寫了這三種值、能自動跑的 58 份前後的結果都相同：WPT 沒有測到這件事。
- **`main` 上也不過的**：`text-overflow-012`、`-022`、`float-nowrap-8`、`-9`、`input-type-button-clip` 這 5 份，用 `main`（`8596e495`）編出來的執行檔跑，畫面的 hash 相同，不是這份 RFC 造成的。
- **mutation test**：10 條，全部抓到（算在上面的 64 條裡）。
- **效能**（`perf` profile，和改之前輪流跑 3 次，整頁重排一次的中位數）：

| 頁面 | 換寬度：之前 | 之後 | 換字的大小：之前 | 之後 |
| --- | --- | --- | --- | --- |
| 一段 60,000 個英文字的純文字 | 2.7 ms | 2.7 ms | 2.6 ms | 2.7 ms |
| 4,000 個 `<p>`，裡面有 `<b>` | 5.4 ms | 5.5 ms | 16.1 ms | 16.1 ms |
| 一段裡 12,000 個 `<b>` 和 `<i>` | 402 ms | 403 ms | 421 ms | 423 ms |
| 一段裡 6,000 個 `middle` 的 `<span>` | 104.2 ms | 104.2 ms | 111.1 ms | 111.5 ms |
| 4,000 個 `<p>`，各有一個 `middle` 的圖示 | 5.6 ms | 5.8 ms | 17.6 ms | 17.8 ms |
| 3,000 個 `<p>`，`middle` 包三層 | 6.4 ms | 6.7 ms | 21.3 ms | 21.6 ms |
| 不換行的一行裡 3,000 個 `middle` | 50.5 ms | 51.6 ms | 62.5 ms | 63.3 ms |

沒有用到的頁面差在雜訊裡；用到的多 0 到 5%，一個圖示約 0.05 µs。

**查到的既有差別**：一段開頭的 float 比容器還寬時，machopo 放到第一行下面，Chrome 放在最上面。記進 `docs/limitations.md`，沒有在這裡修。

### 第 4 段

2026-12-29，macOS，Apple M4。

**測試**

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 10,867 條全過，13 條略過 |
| clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 全過 |
| `test.py reftest` | 170 份都過。`text/t17-text-decorations` 用整塊的 Ahem 字加底線，照新規則整條都避開（Chrome 也是）；它測的是線的位置，加上 `text-decoration-skip-ink: none` |
| `test.py scenarios backgrounds text-effects` | 過，截圖看過 |

**和 Chrome 比**

Chrome for Testing 160，100 多種寫法，1x 和 2x：每一種線、上線和刪除線、粗細、位移、字的大小、合成的粗體和斜體、十幾種語言的文字、不避開的那些字元、從右到左、`letter-spacing`、陰影、選取一部分的文字。缺口的左右兩端全部相同或差 1px。剩下的差別都是既有的，和缺口無關：emoji、`※`、`「` 用的後備字型不同；2x 時線的上下差 1 到 2px，`text-underline-position: under` 高 1px；Ahem 邊緣的反鋸齒。

**WPT**

- 清單多了 9 份（6 份畫面、3 份解析），3 份 `.ini` 拿掉過期的預期。
- 16 個目錄裡清單有的 4,925 份：沒有退步。不過的 7 份在 `main` 上也不過：`text-overflow-012`、`-022`、`float-nowrap-8`、`-9`、`selection-background-painting-order`、`text-indent-min-max-content-001`、`input-type-button-clip`。
- `css-text-decor` 整個目錄（含不在清單裡的）：和這個屬性有關的只剩直排文字的 2 份不過（machopo 沒有直排）。
- `css-pseudo/marker-text-decoration-skip-ink.html` 還是不過：缺口都對，差在空的 `<li>` 的 marker 結尾多一個空白寬的底線。記進 `docs/limitations.md`，`.ini` 寫了原因。

**過程中找到的 bug**

都是這一段寫錯的，和 Chrome 比對或跑既有的測試時找到，修好並補了測試：

- **只有頁面左上角的線會斷**：算缺口時少加了文字在頁面上的位置。
- **差半個像素時多斷或少斷**：線的位置要從取整過的 ascent 算（`FontMetrics`），原本用沒有取整的。
- **寬度是奇數的點線和虛線，有缺口時最下面一排只剩一半**：裁切的範圍沒有跟著線移半個像素。
- **`::marker` 設了沒有作用**：漏了加進 marker 可以用的 property。
- **選取的字旁邊多一個缺口**：原本整段文字一起算。Chrome 把選取的部分和兩側分開畫，每一塊只避開自己的字。`shell` 既有的 `selection_painting::decorations_and_shadows`（期待值是 Chrome 的）抓到的。

順便查到、原本就有的：從右到左的文字只選取一部分時不畫反白（`TextFragment::x_range` 只認從左到右）。記進 `docs/limitations.md`，沒有在這裡修。

**mutation test**

65 條（`mutants-4.toml`），全部抓到，在原始碼的複本裡同時跑。第一輪沒抓到 10 條，都補了測試：缺口兩端取整到像素、缺口的先後順序、一個缺口在另一個裡面、超過線尾的缺口、取整的 ascent、三次曲線的係數、`inherit`、動畫、選取的前面那一塊、選取的字自己的缺口。

**效能**

`perf` profile，和第 3 段的執行檔（`dc13fe66`）輪流跑 3 次。4,000 個連結的頁面，每個 frame 全部重畫，2x，`LocalFrameView::PaintTree` 的中位數：

| 頁面 | 第 3 段 | 第 4 段 |
| --- | --- | --- |
| 沒有底線 | 1.42 ms | 1.40 ms |
| 連結 | 1.57 ms | 1.63 ms |
| 連結，`text-decoration-skip-ink: none` | 1.55 ms | 1.56 ms |
| 連結，點線 | 1.58 ms | 1.64 ms |
| 連結，1 到 250 種不同的字級 | 2.35 到 2.42 ms | 2.44 到 2.56 ms |
| 連結，4,000 種不同的字級 | 2.52 ms | 4.59 ms |

- 第一次畫（還沒有記過的答案）多約 0.1 ms。
- 4,000 種字級是刻意做的最差情況：`GlyphInk` 最多記 256 組「字型和大小」，超過就整批丟掉重算。250 種以內都用得到。
- 換掉 60,000 字的文字再排版（英文 1.8 ms、中文 30 ms、日文 46 ms）：沒有變。每個字元的分類多了一項，但用的是原本就要查的那張表。

### 第 5 段

2026-12-29，macOS，Apple M4。

**測試**

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 10,905 條過，13 條略過，1 條失敗：`renderer` 的 `resource_timing::tests::a_loads_times`，第 3 段查過的不穩定測試（兩個時鐘的捨入）；單獨跑 20 次都過。跑完之後只整理了一個函式的參數（clippy 要求），`paint`、`compositor`、`renderer` 重跑全過 |
| clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 全過 |
| `test.py reftest` | 170 份都過 |
| `test.py scenarios backgrounds text-effects` | 過，截圖看過 |

**和 Chrome 比**

Chrome for Testing 160，四組頁面、捲動前後各截一張，逐個像素比：每一種盒子的 `fixed` 和 `local`、混用、圓角、陰影、從右到左和倒著排的容器。差別都有原因：裁到字上的 `fixed`（已決定的事項第 16 條）、`will-change`（machopo 沒有），剩下的是字、圓角、陰影和虛線邊緣的反鋸齒。

**WPT**

- 前後的數字在 `details.md`。清單多了 88 份，1 份寫了 `.ini`（要 `will-change`）。
- 28 個目錄清單裡有的 9,206 份：沒有這一段造成的退步。不過的都和背景無關，前幾段就記過：`float-nowrap-8`、`-9`、`text-overflow-012`、`-022`、`selection-background-painting-order`、`drop-shadow-clipped-001`、`will-change-blur-filter-under-clip`、`input-type-button-clip`。
- 前幾段沒有跑到、第 4 段的執行檔也不過的 4 份：`cssom-view/MediaQueryList-addListener-handleEvent`、`dom/events/EventListener-incumbent-global-1`、`-2`、`the-dialog-element/inertness-with-modal-dialogs-and-iframes`。都和繪圖無關，沒有在這裡查。
- `span-limits`（6 萬多列的 table）在電腦忙時逾時一次，單獨跑過。它的時間幾乎都是 table 的排版，第 4 段的執行檔一樣慢；3 萬列的 table 排版一次 6 到 10 秒，原本就這樣，沒有在這裡處理。

**過程中找到的 bug**

- **捲動容器的 layer 範圍算錯**（原本就有，`main` 也是）：從右到左或 `column-reverse` 的容器，內容往左或往上長，layer 卻從容器的左上角算起，捲過去的部分沒有畫。改成從內容的起點算，補了測試。
- **主 frame 捲動時選錯 tile**（這一段寫錯的）：viewport 的捲動在 property tree 裡沒有自己的節點，compositor 以為固定的 layer 和它的 clip 一起動，不替捲過來的部分準備 tile。寫測試時找到。
- **行內元素多的頁面，pre-paint 慢了三成**（這一段寫錯的）：逐行看每個行內元素有沒有固定的背景。改成 `layout` 記在盒子上（見下面的效能）。

**mutation test**

61 條（`mutants-5.toml`），全部抓到，在原始碼的複本裡同時跑。第一輪 60 條裡有 13 條沒抓到、1 條寫錯不能編譯：

- 補了測試的 10 條，另外寫錯的那一條改寫後也補了測試：原生外觀的控制項和看不到的盒子不多開 clip、同一個盒子裡裁到字的和固定的各走各的、行內元素在容器的 clip 底下、兩層 `local` 夾一層一般的順序、clip 自己也固定時、不擴散的 filter、容器可以捲到的 tile、整個看不到的容器的 tile 排在後面、clip 切在像素中間時那一排 tile 要畫、collapse 的邊框底下不畫。
- `local` 的判斷多算了一步（比圖還多的值不算），只影響速度，拿掉，這 1 條也拿掉。
- 兩個重複的保險（從上次的結果拿、記下這一次的）互相擋住，2 條都沒抓到。補了「外面的盒子加了 `perspective` 要重畫」的測試，兩條都抓到。

**效能**

`perf` profile，2x。

- **記憶體和捲動**：數字在 `details.md`。30 個 viewport 大小的固定背景比照 `scroll` 畫多約 60 MB，沒有看 clip 之前推算要多 600 MB；捲動都是 60 fps。
- **沒有用到的頁面**：和第 4 段的執行檔輪流跑 3 次，4,000 列，每個 frame 全部重畫，中位數：

| 頁面 | pre-paint：第 4 段 | 第 5 段 | paint：第 4 段 | 第 5 段 | layout：第 4 段 | 第 5 段 |
| --- | --- | --- | --- | --- | --- | --- |
| 純文字 | 0.76 ms | 0.78 ms | 1.48 ms | 1.37 ms | 4.44 ms | 4.40 ms |
| 有邊框和漸層 | 0.80 ms | 0.82 ms | 1.49 ms | 1.55 ms | 4.90 ms | 4.60 ms |
| 每列兩個行內元素 | 0.82 ms | 0.87 ms | 1.87 ms | 1.90 ms | 7.60 ms | 7.63 ms |

pre-paint 多 0.02 到 0.05 ms，其他差在雜訊裡。行內元素那一列，`layout` 還沒有記下來時 pre-paint 是 1.11 ms。

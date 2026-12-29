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
| 3 `list-style-image`、`content: url()` | | |
| 4 `text-decoration-skip-ink` | | |
| 5 `background-attachment` 的 `fixed` 和 `local` | | |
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
| 視窗 | `about:demo` 的漸層字和空心字，「Change the words」改了字、漸層跟著變；圓餅圖、菱形的邊框和像素圖，「Change the pictures」換了畫法 | `python3 scripts/test.py scenarios backgrounds` |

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

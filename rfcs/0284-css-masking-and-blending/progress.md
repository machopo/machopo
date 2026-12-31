# RFC 0284 的進度：`mask` 和混色

<!-- 設計理由寫在 README.md，查證和量的數字寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-31
完成日期：2026-12-31（macOS 26.7，Apple M4；Windows 和 Linux 沒有編過、跑過，見「沒有驗證的」）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 遮罩，在同一層 | ✅ | 2026-12-31 |
| 2. 遮罩，跨 layer | ✅ | 2026-12-31 |
| 3. 混色，在同一層 | ✅ | 2026-12-31 |
| 4. 混色，跨 layer | ✅ | 2026-12-31 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| CSS 的值 | 九個 longhand、`mask`、`mask-position` 和 `-webkit-` 的別名：寫法、寫錯的、讀回來；別名收的值不同 | `cargo test -p style_resolver --test it mask_values`，`test.py wpt css/css-masking/parsing` |
| | computed value、不繼承、動畫（位置和大小內插，其他的一次換過去） | `cargo test -p style --test it mask_values`，`test.py wpt css/css-masking/animations` |
| | 有遮罩的元素是 stacking context，也讓 `preserve-3d` 變平；只有 `none` 或 `url(#id)` 時不算 | `cargo test -p computed_style mask`，`cargo test -p computed_style grouping` |
| 圖片 | 用 CORS 抓，和同一個網址的背景分開；圖來之前整個元素看不見，來了不重新排版 | `cargo test -p renderer --lib a_masks_image` |
| | 會動的圖當遮罩時跟著動 | `cargo test -p renderer --lib an_animated_mask` |
| 畫 | 遮罩在元素裡的東西都畫完之後才畫，位置、大小、重複、`mask-origin`、`mask-clip`（含 `no-clip` 和 `text`）照背景的算法 | `cargo test -p paint --test it mask::` |
| | 幾層怎麼疊（`mask-composite` 和別名的十二種）、`none` 的那一層、`luminance` | 同上，`test.py wpt css/css-masking/mask-image` |
| | 圖還沒來、來不了、`backdrop-filter` 加上來不了的圖 | 同上的 `what_a_mask_hides` |
| | 只在被遮的東西那裡套用，不是整個 layer；遮罩變了，被遮的地方重畫 | 同上的 `a_mask_is_played_where`、`a_mask_that_changes` |
| | 遮住的地方照樣點得到；`IntersectionObserver` 的 `isVisible` 是假的 | 情境 `mask`，`cargo test -p paint --test it intersection` |
| | GPU 畫的和 CPU 畫的一樣 | `cargo test -p raster playback` |
| 跨 layer | 捲動容器、影片、WebGL 的 canvas 的遮罩是自己的 layer，在元素的空間；它遮的都在同一個 render surface | `cargo test -p paint --test it mask`（`mask::` 和 `a_masked_video_is_two_layers`） |
| | 先 filter 後遮罩，同一層和跨 layer 都是 | 同上的 `a_box_is_masked_after_its_filter`，`test.py reftest effects/mask-after-filter.html` |
| | render surface 只到遮罩那麼大；空的遮罩什麼都不畫 | `cargo test -p compositor --lib mask` |
| | 捲動時遮罩不動 | `test.py reftest effects/mask-scroller.html`，情境 `mask` |
| | `backdrop-filter` 模糊過的底也遮；在 filter 之後、跟著元素轉 | `cargo test -p viz --lib backdrop_mask`，`test.py reftest effects/mask-backdrop-filter.html` |
| | 遮罩的 pass 不在前面的 frame 是壞訊息 | `cargo test -p protocol --lib a_passs_mask` |
| 混色，同一層 | `mix-blend-mode`、`background-blend-mode` 和 `isolation` 的值、computed value、動畫（一次換過去）；`plus-lighter` 只有前者收；有混色的元素是 stacking context，也讓 `preserve-3d` 變平 | `cargo test -p style_resolver --test it cssom::blend_modes`，`cargo test -p style --test it`，`cargo test -p computed_style`，`test.py wpt css/compositing/parsing` |
| | 混色到所在的 stacking context 為止，不管怎麼排版（float、行內、out-of-flow、top layer、SVG 的 `<g>`）；沒有混色的頁面不多出 effect | `cargo test -p layout --test it stacking::`，`cargo test -p paint --test it blend_mode::` |
| | 混得到頁面的背景，混不到最底下的白色；iframe 的文件和 SVG 圖各自一組 | 同上的 `blend_mode::`，`test.py wpt css/compositing/mix-blend-mode` |
| | 背景圖層互相混，不混到盒子底下的；裁到文字、`fixed`、canvas 的背景 | 同上的 `blend_mode::`，`test.py wpt css/compositing/background-blending` |
| | 根元素的 `opacity`、`filter`、`clip-path`、`mask` 也套在 canvas 的背景上，背景不跟著它的 `transform` | 同上的 `the_canvas_is_in`、`the_root_elements_mask`，`test.py wpt css/compositing/root-element-opacity.html`、`css/css-masking/clip-path/clip-path-document-element.html` |
| | 模式變了時重畫；`IntersectionObserver` 的 `isVisible` 是假的，只是一組時不算 | `cargo test -p paint --test it what_is_mixed_otherwise`、`what_distorts` |
| | 混色的元素只在它畫得到的 tile 裡跑 | `cargo test -p compositor_paint` |
| 混色，跨 layer | 底不全在自己的 layer 裡、或自己分在幾個 layer 裡的，交給 compositor；都在同一層的照舊畫進 tile | `cargo test -p paint --test it blend_mode::what_is_mixed` |
| | 元素和它那一組中間有合成的圓角、轉過的裁切、`clip-path` 時照樣混得到底；iframe 的文件裡、top layer 的盒子也是 | 同上 |
| | 16 種模式的算式：半透明的、透明的底、轉過的邊、疊在一起的、裡面還有一組的，和規範差 1 以內 | `cargo test -p viz --lib blending::` |
| | 混色只在畫 render pass 的 quad 上、不在 root 的 pass 裡，不然是壞訊息；compositor 不會送出這種 | `cargo test -p protocol --lib what_is_mixed`，`cargo test -p compositor --lib a_blend_mode_is_on` |
| | 同一層的和跨 layer 的看起來一樣，16 種各一次 | `test.py reftest effects/blend-modes-scroller.html` |
| | 固定在上方的標題列，頁面在它底下捲過去時照新的底混 | `test.py reftest effects/blend-fixed-scrolled.html` |
| | render surface 超過 Viz 給的面積時，看得到內容，不是整頁變白 | `cargo test -p compositor --lib a_render_surface_is_as_big`、`render_surfaces_past_vizs_area` |
| 在視窗裡 | 對比字、疊印的三色、雙色調的圖、SVG；拿掉模式、拿掉 `isolation` | `test.py scenarios blend-mode`（看截圖） |
| | 換顏色的圖示、兩邊淡出、漸層的框、照亮度的遮罩、捲動的清單、漸漸不模糊的玻璃；拿掉再加回來 | `test.py scenarios mask`（看截圖） |

## 做過的檢查

2026-12-31，macOS 26.7，Apple M4。每一段做完都跑過一次；下面沒有另外寫的，是全部做完、接到 `46a731293`（`main`）之後的結果。

### 測試

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace`（分兩半同時跑） | 12,510 個通過、1 個失敗、13 個略過。失敗的是 `ui` 的 `a_language_adds_a_font_of_its_own_if_any`，`main` 上也是（見「找到、沒有動的」） |
| clippy（`-D warnings`）、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 全過 |
| `test.py scenarios`，全部 | 204 次都過，之後加的 `fullscreen-quickly` 也過；`mask` 和 `blend-mode` 的截圖每一段都看過 |
| `test.py reftest`；`effects/` 再用 GPU 畫頁面（`--gpu-raster`）跑一次 | 177 個都和預期一樣，新的五個在裡面；`effects/` 的 29 個也是 |
| WPT 清單裡的 `css/compositing`、`css-masking`、`filter-effects`、`css-backgrounds`、`css-images`、`css-position`、`css-will-change`、`css-conditional`、`css-transforms`、`svg` | 失敗的只有兩份 `filter-effects`，`main` 上也是；比預期好的十份和這份無關（見「找到、沒有動的」） |
| `test.py browser fuzz`，五個各 5 分鐘（第 2、4 段各一次，接到最後的 `main` 之前） | 沒有找到問題 |
| `test.py boundary` 和 `--explore 20`（同上） | 84 個情境都照預期，20 個新的種子都過 |
| `test.py scenarios --window`，全部 | 151 個都過，`mask`、`blend-mode` 和新的 `fullscreen-quickly` 在裡面，前兩個的截圖和沒有視窗時一樣；automation pipe 的視窗測試也過。第 4 段剛做完時 150 個裡 `fullscreen` 沒過，見「找到、修好的」 |

**用手看**（在真的視窗裡，`ci` profile，臨時的一頁，都正常）：

- 遮罩：捲動的清單、條紋一直動的玻璃（`backdrop-filter`）、影片、WebGL。
- 混色：固定的標題列、捲動的清單上的字、影片上的色紙、WebGL 上的字、轉動的框。

### WPT

| 目錄 | 做之前整份過 | 現在 |
| --- | --- | --- |
| `css-masking/mask-image/` | 18／118 | 80／118 |
| `css-masking/parsing/` 裡 `mask-*` 的 | 沒有量 | 14／18 |
| `css-masking/animations/` 裡 `mask-image`、`mask-position` 和不內插的三份 | 都不過 | 都過 |
| `compositing/mix-blend-mode/` | 4／48 | 41／48 |
| `compositing/parsing/` | 5／10 | 10／10 |
| `compositing/background-blending/` | 1／3 | 2／3 |
| `compositing/isolation/` | 2／2 | 2／2 |
| `compositing/svg/` | 1／2 | 2／2 |
| `compositing/` 這一層 | 5／16 | 14／16 |

`compositing/` 整個加進清單，`css-masking/` 加過的；其他目錄裡用到混色或根元素的效果、整份過的 13 份，和 `filter-effects/backdrop-filter-backdrop-root-mask.html` 也加了。沒過的逐份看過截圖：

- `mask-image/` 的 38 份：SVG 的 `<mask>` 和 SVG 裡面的元素（G2）、inline 元素的三份和 `mask-image-6.html`（C6），和 `mask-image-url-image-hash.html`（圖的網址的 `#ref` 沒有作用）。
- `parsing/` 的四份缺 `mask-type`（三份）和 `mask-border`。
- `compositing/` 的十份，原因寫在各自的 `.ini`：兩份的參考頁和規範的算式差一點；兩份是轉過的邊，內容和底各自抗鋸齒，底下的顏色透出來一點；一份整片差 1 階（兩個一半加起來），`<svg>` 也沒有對齊像素；一份的預期和規範不同（computed `z-index`）；四份和混色無關（邊框、`execCommand`、canvas 的模式，和 Chrome 也不收的 `background-blend-mode: plus-lighter`）。
- 沒有加進清單的三份：`paint-timing/fcp-only/mask-image.html`（只有遮罩圖的元素，Chrome 算進 first contentful paint）、`background-clip/clip-text-blend-mode.html`（每一層各自裁到文字，邊緣差最多 64 階；Blink 也是各自裁）、`clip-path/clip-path-blending-offset.html`（out-of-flow 的盒子不被祖先的 `clip-path` 裁）。

WPT 沒有測捲動中的遮罩、遮罩遮模糊過的底、先 filter 後遮罩、16 種模式跨 layer 和捲過去的固定標題列，所以寫了五份 reftest（`effects/mask-*.html`、`effects/blend-*.html`）。

用 GPU 畫 tile（`--gpu-raster=any`）跑 `css/compositing` 和 `css-masking`（420 份）：前者都和預期一樣，後者有 15 份只差 1 階、一到三個像素；`filter-effects` 和 `css-backgrounds` 每次也有幾份差 1 階，不全是同樣的那幾份。這份之前的執行檔也這樣。

### 同一層和跨 layer 差多少

`effects/blend-modes-scroller.html`（800×600，16 種模式各一次）：

| tile 用什麼畫 | 差 1 階以上的像素 | 其中差得多的 | 最多 |
| --- | --- | --- | --- |
| GPU | 約 12,000 | 2 到 4 階的 85 個 | 4 階 |
| CPU | 約 104,000 | 3 階以上的約 2,300 個 | 7 階 |

CPU 的 raster 用整數算，Viz 用浮點數算；`color-burn` 和 `color-dodge` 的除數接近 0、`hue` 這類的飽和度接近 0 時，差 1 階的輸入會被放大，所以那一頁的顏色避開 0 和 1 附近。

### mutation test

215 條（66、43、53、53），每一段做完時都抓到（spec 在「RFC 0284 stage 4」那個 commit 的這個資料夾裡）。第一輪沒抓到 29 條，補了測試、改寫，或拿掉多餘的程式和等價的。值得記的：

- **補了測試**：
  - 被遮的東西轉到背面時，遮罩把底下的頁面一起清掉。
  - 元素裡有跑出捲動容器的東西時，遮罩還是要直接在它遮的那個 render surface 裡。
  - 混色的元素在捲動容器裡、那一組的背景在外面的 layer 時，也要交出去。
  - 會清掉東西的六種模式，和沒有範圍的畫圖指令（`DrawColor`），要當成哪裡都畫得到。
  - root 的 pass 裡不混的，也不複製底：視窗的 texture 不一定能複製。
- **拿掉的程式**：
  - 遮罩是空的時提早離開：後面取交集本來就是空的。
  - top layer 的盒子不算進別的盒子的 out-of-flow：本來就不會在裡面。
  - 只在元素的第一個 chunk 檢查底：後面的 chunk 看到的那一組和第一個一樣。

`FullscreenToggleWatch` 的 15 條（見下面）也都抓到，spec 沒有留。

### 找到、修好的

- **整頁變白**：render surface 加起來超過 Viz 給一個 client 的面積時，Viz 丟掉最後的 pass，也就是整頁那一個。16 種模式的 reftest 抓到的，修法在 `details.md` 的「render surface 的面積」。
- **`position: fixed` 的盒子在 root 的 effect 裡**：由 `LayoutView` 擺的 fixed 盒子（top layer 的、`::backdrop`）和頁面混不到。跟著它在 fragment tree 裡的 parent 走就對了。
- **用到混色的 SVG 圖會當掉**：先收尾的 display list 又被加東西。
- **同時有 `backdrop-filter` 和 `filter` 的元素**，框在畫面外、內容還在畫面裡時，內容沒有套 `filter`。
- **rebase 時 git 看不出來的衝突**：`main` 新的 `content-visibility: hidden` 讓元素提早離開，沒有畫遮罩，自己的背景因此不會被遮。
- **`fullscreen` 在真視窗裡有時不過**，是兩件事，都和混色無關（第 3 段的版本也會：兩個版本交替各跑 30 次，它失敗 2 次，第 4 段的失敗 3 次）：
  - **shell 原有的 bug，只在 macOS**：視窗還在進全螢幕時就要它離開，winit 會留到動畫做完，再從視窗的 delegate（`windowDidEnterFullScreen:`）裡要求，macOS 不理那裡的要求，winit 卻當成做了。頁面離開了，視窗還停在全螢幕；這時再進去，macOS 反而把視窗切出來，shell 當成是使用者自己離開的，頁面又被退出來。現在 `FullscreenToggleWatch` 拿 winit 說的和視窗說的比，不一樣就從 event loop 再要求一次，像 Chromium 的 `NativeWidgetNSWindowFullscreenController` 從自己的 task 裡要求。
  - **情境自己的問題**：修好之後視窗真的會縮回來，第二次進去的 `click` 有時按在按鈕縮回來之前的位置（40 次失敗 7 次）。改成用鍵盤按。新的情境 `fullscreen-quickly` 連續進出，看頁面有沒有沒要求就變了、視窗最後的大小對不對。
  - 第一版的修正（等 macOS 開始做了才送下一個要求）連跑 30 次都過，但視窗還是停在全螢幕，那個情境看不出來，所以換掉了。
  - 量過的（真的視窗）：`fullscreen-quickly` 沒有修正時 4 次都失敗，修好之後 25 次都過，每次都有再要求；`fullscreen` 25 次都過。離開的時間從進去之後 200 到 620 毫秒每 12 毫秒試一次、離開後馬上再進去，修正前 36 次裡 4 次頁面被退出來（476 到 536 毫秒），修好之後 0 次。
- **`ui-animations-panels` 有時不過，是情境自己的問題**：氣泡裡的一行字剛好和氣泡一樣寬，網址的 port 的數字寬一點就折成兩行，下面那一列低 18px，按不按得到要看 port。改成按兩種排法都在那一列裡的地方。

### 找到、沒有動的

- `ui` 的 `a_language_adds_a_font_of_its_own_if_any`：macOS 的 `system-ui` 會得到同一個字型兩次，介面的清單去掉了重複，測試拿來比的沒有。
- `filter-effects/drop-shadow-clipped-001.html` 和 `will-change-blur-filter-under-clip.html` 不過，`main` 上也是。
- 比預期好的十份 WPT：`css-images` 的八份 `object-*-png-*`、`position-sticky-transforms.html` 和 `SVGGraphicsElement.getScreenCTM.html`，預期結果沒有更新。
- `filter-effects/backdrop-filter-plus-mask.html` 測的是 `clip-path`，不是 `mask`：自己的路徑 `clip-path` 擋住了底，記在 `docs/limitations.md`。

### 沒有驗證的

- **Windows 和 Linux 都沒有編過、跑過。** 沒有平台專屬的程式，除了 `fullscreen` 的那一個（只有 macOS）。Viz 的新 shader 只在 Metal 上跑過。

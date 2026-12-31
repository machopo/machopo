# RFC 0284 的進度：`mask` 和混色

開始日期：2026-12-31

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

### 第 1 段（2026-12-31，macOS，Apple M4）

Linux 和 Windows 沒有跑過。

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 12,200 個通過、13 個略過、沒有失敗 |
| clippy、`cargo fmt --check`、`sanity.py` 的八項 | 全過 |
| `test.py scenarios mask` | 過，截圖看過：圖示、淡出、漸層的框、照亮度的遮罩都對，拿掉和加回來、換顏色也對 |
| `test.py reftest` | 170 個都和預期一樣 |
| 清單裡 20 個相關的 WPT 目錄（4,131 份） | 沒有這份造成的失敗，見下面 |

**WPT**：

| 目錄 | 做之前整份過 | 現在 |
| --- | --- | --- |
| `css-masking/mask-image/` | 18／118 | 79／118 |
| `css-masking/parsing/` 裡 `mask-*` 的 | 沒有量 | 14／18，另外四份缺 `mask-type`（三份）和 `mask-border`（`mask-valid.sub.html` 的一部分） |
| `css-masking/animations/` 裡 `mask-image`、`mask-position` 和不內插的三份 | 都不過 | 都過 |

- 過的都加進清單；`mask-image/` 再用 GPU 畫 tile（`--gpu-raster=any`）跑一次，也都過。
- `mask-image/` 沒過的 39 份，截圖都看過：SVG 的 `<mask>` 和 SVG 裡面的元素（G2）、inline 元素的三份和 `mask-image-6.html`（C6）、`mask-under-border-radius.html`（內容在捲動容器的 layer 裡，第 2 段），和 `mask-image-url-image-hash.html`（圖的網址的 `#ref` 沒有作用，`docs/limitations.md` 有記）。
- `filter-effects/backdrop-filter-backdrop-root-mask.html` 還不過：`backdrop-filter` 的子元素是自己的 layer，遮不到（第 2 段）。
- `paint-timing/fcp-only/mask-image.html` 逾時：只有遮罩圖的元素，Chrome 算進 first contentful paint，machopo 不算。
- `main`（`54dd5d029`）上也不過的，用它的執行檔跑過對照：`filter-effects/drop-shadow-clipped-001.html`、`will-change-blur-filter-under-clip.html` 和 `web-animations/animation-model/animation-types/` 的 `*-per-property-002.html`。沒有動。
- `intersection-observer/nested-cross-origin-iframe.sub.html` 在同時編譯時失敗過一次；單獨跑，這份和 `main` 都是五次都過。

**mutation test**（`mutants-1.toml`，66 條，在另外複製的一份上跑）：第一次抓到 60 條。沒抓到的六條：

- 三條缺測試，補了：被遮的東西轉到背面時，遮罩把底下的頁面一起清掉（`a_mask_of_what_is_turned_away_clears_nothing`）；外面的裁切改了時，遮罩那塊多重畫一次（`a_clip_that_changes_draws_no_mask_again`）；有遮罩的元素是 stacking context。
- 一條測試的情況不夠：好幾層又裁到文字時，圖在兩層 record 裡（`an_animated_mask_plays` 加一種）。
- 一條測試沒有網址，看不出 `url(#id)` 有沒有被換成完整的網址（`a_masks_fragment_is_no_image`）。
- 一條 mutation 本身沒有改到行為，改寫了。

改完六條都抓到。

**接到 `9ea0b46a6`（RFC 0286 進了 `main`）上重跑**（2026-12-31，同一台）：

- `cargo test --workspace` 12,284 個通過、1 個失敗、13 個略過。失敗的是 `ui` 的 `a_language_adds_a_font_of_its_own_if_any`，不是這份造成的：RFC 0286 沒有在 macOS 上跑過，而 macOS 的 `system-ui` 會得到同一個字型兩次，介面的清單去掉了重複，測試拿來比的沒有。沒有動。
- clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` 全過；情境 `mask` 過，`test.py reftest` 170 個都和預期一樣。
- WPT 的 `css-masking`、`compositing`、`filter-effects`、`css-backgrounds`、`css-images`（1,330 份）：失敗的只有上面那兩份 `filter-effects`；`css-images` 有八份 `object-*-png-*` 比預期好，`main` 上就是這樣。

### 第 2 段（2026-12-31，macOS，Apple M4）

Linux 和 Windows 沒有跑過。

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 12,304 個通過、1 個失敗、13 個略過。失敗的是上面寫的 `ui` 那一個，`main` 上也是 |
| clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 全過 |
| `test.py scenarios mask` | 過，截圖看過：清單上下淡出、捲動之後遮罩留在原地、捲軸也跟著淡出，玻璃的模糊往下漸漸消失 |
| `test.py scenarios --window`，全部 | 145 個裡 144 個過，`mask` 在裡面，截圖和沒有視窗時一樣；automation pipe 的視窗測試也過。沒過的是 `ui-animations-panels`，和遮罩無關（見下面） |
| 真視窗，人看（`ci` profile，臨時的一頁） | 捲動的清單、條紋一直動的玻璃（`backdrop-filter`）、影片、WebGL 四樣的遮罩都正常 |
| `test.py reftest`；`effects/` 再用 GPU 畫頁面（`--gpu-raster`）跑一次 | 173 個都和預期一樣（新的三個在裡面）；`effects/` 的 27 個也是 |
| WPT 的 `css-masking`、`filter-effects`、`compositing`（清單裡的 498 份） | 失敗的只有第 1 段記的兩份 `filter-effects`，`main` 上也不過 |
| `test.py browser fuzz`，五個各 5 分鐘 | 沒有找到問題 |
| `test.py boundary` 和 `--explore 20` | 84 個情境都照預期，20 個新的種子都過 |

**WPT**：`mask-image/` 從 79 份變成 80 份整份過（多了 `mask-under-border-radius.html`），`filter-effects/backdrop-filter-backdrop-root-mask.html` 也過了，兩份都加進清單。`mask-image/` 剩下的都是第 1 段寫的原因（SVG、inline 元素、圖的網址的 `#ref`）。WPT 沒有測捲動中的遮罩、遮罩遮模糊過的底、先 filter 後遮罩，所以寫了三份 reftest（`effects/mask-*.html`）。

**順便修好的**：

- 同一層的遮罩原本套在 `filter` 之前（第 1 段的錯）：`drop-shadow()` 的影子會跑到遮罩外面。
- 同時有 `backdrop-filter` 和 `filter` 的元素，框在畫面外、內容還在畫面裡時，內容沒有套 `filter`。

**查過、沒有動的**：

- `filter-effects/backdrop-filter-plus-mask.html` 和 `-large.html` 不過，但測的是 `clip-path`，不是 `mask`，第 1 段的執行檔也不過。前者是自己的路徑 `clip-path` 擋住了底；後者是盒子太大，pass 超過 Viz 的面積上限，沒有 `clip-path` 時也不畫。都記在 `docs/limitations.md`。
- 用 GPU 畫頁面跑 `filter-effects`（238 份）時，每次會有一兩份差 1 階而失敗，每次不同份（`filter-grayscale-*`、`backdrop-filter-paint-order` 這些）；`background-image-blur-repaint.html` 每次都差 1 階。第 1 段的執行檔也這樣，兩個版本各跑四次對照過。
- `ui-animations-panels` 有時不過，是情境自己的問題：氣泡裡「Continue blocking pop-ups from http://a.test:<port>」剛好和氣泡一樣寬，port 的數字寬一點就折成兩行，下面那一列低 18px。情境按的是固定的 (550, 217)，只有折行時按得到。port 是 56726 時不折行、失敗；568xx 的八次都折行、都過。另外一個 commit 改成按 (550, 208)，兩種排法都在那一列裡；用名字比較短和比較長的網址各跑過，沒有視窗和真視窗都有。

**mutation test**（`mutants-2.toml`，42 條，在另外複製的兩份上跑）：第一次有五條沒抓到。

- 三條缺測試，補了：遮罩不會讓它所在的 layer 變大（`a_mask_makes_no_layer_bigger`）；遮罩的 layer 不被外面的裁切切小（`a_mask_layer_is_as_big_as_its_box`）；元素裡有跑出捲動容器的東西時，遮罩還是直接在它遮的那個 render surface 裡（`a_mask_is_right_in_what_it_masks`）。
- 一條是多餘的程式：遮罩是空的時提早離開，但後面取交集本來就是空的。刪掉了，換成一條會改到行為的。
- 一條是等價的，拿掉了：把遮罩當成和它的 texture 一樣大。多出來的部分一定是透明的，看起來一樣。

改完都抓到。

**接到 `7dd4c5086`（`main` 多了 34 個 commit，有 `<fieldset>`、`content-visibility` 和進度條的動畫）上重跑**（2026-12-31，同一台）：

- 文字的衝突有四個檔案，都是兩邊各加各的。另外有一個 git 看不出來的：`content-visibility: hidden` 的元素提早離開，沒有畫遮罩，自己的背景因此不會被遮。補上了，加了測試（`a_box_that_skips_its_contents_is_masked`）和一條 mutant（抓到）。`<fieldset>` 的遮罩和背景用同一個框，從 legend 那邊的邊框開始，和 Blink 的 `FieldsetPainter::PaintMask` 一樣，加了測試（`a_fieldsets_mask_begins_at_its_border`）。
- `cargo test --workspace`：12,452 個通過、2 個失敗、13 個略過。一個是 `ui` 那一個。另一個是 `a_signal_ends_machopo_as_closing_it_does`，是跑法的問題：那次用 shell 的 `&` 放到背景，shell 讓背景的程式忽略 SIGINT，machopo 照設計繼續忽略。`trap '' INT` 之後跑一定失敗，前景跑都過。
- 情境 203 次、reftest 175 個（`effects/` 的 27 個也用 `--gpu-raster`）都和預期一樣。WPT 的 `css-masking`、`filter-effects`、`compositing`、`css-contain/content-visibility`（737 份）只有上面那兩份 `filter-effects` 不過。clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` 都過。
- 真視窗的情境、fuzz 和 `boundary` 沒有重跑：衝突不在 `viz`、`protocol` 和 `browser`。

### 第 3 段（2026-12-31，macOS，Apple M4）

Linux 和 Windows 沒有跑過。真視窗的情境沒有跑，也還沒有人在視窗裡看過：這一段沒有動到視窗、`viz`、`protocol` 和 `browser`。

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace`（分兩半同時跑） | 12,477 個通過、1 個失敗、13 個略過。失敗的是第 1 段寫的 `ui` 那一個，`main` 上也是 |
| clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 全過 |
| `test.py scenarios`，全部 | 204 次都過。`blend-mode` 的截圖看過：對比字在黑底是白的、白底是黑的，三個圓疊出紅、綠、藍，拿掉 `isolation` 之後條紋透出來 |
| `test.py reftest` | 175 個都和預期一樣 |
| WPT 清單裡的 `css/compositing`、`css-masking`、`filter-effects`、`css-backgrounds`、`css-images`、`css-position`、`css-will-change`、`css-conditional`、`svg`（2,020 份） | 失敗的只有第 1 段記的兩份 `filter-effects`。比預期好的有 `css-images` 的八份（第 1 段記過），和 `position-sticky-transforms.html`、`SVGGraphicsElement.getScreenCTM.html`：它們等的是 3D 變換和 `DOMPoint`，早就有了，預期結果沒有更新。這一段之前的執行檔也過，和這份無關，沒有動 |

**WPT**：`css/compositing/` 整個加進清單。

| 目錄 | 做之前整份過 | 現在 |
| --- | --- | --- |
| `mix-blend-mode/` | 4／48 | 39／48 |
| `parsing/` | 5／10 | 10／10 |
| `background-blending/` | 1／3 | 2／3 |
| `isolation/` | 2／2 | 2／2 |
| `svg/` | 1／2 | 2／2 |
| 這一層 | 5／16 | 14／16 |

- 沒過的 12 份，原因寫在各自的 `.ini`：兩份等第 4 段（底在捲動容器裡）；兩份的參考頁和規範的算式差一點；兩份是轉過的邊，內容和底各自抗鋸齒，底下的顏色透出來一點；一份整片差 1 階（兩個一半加起來），`<svg>` 也沒有對齊像素；一份的預期和規範不同（computed `z-index`）；其他四份和混色無關（邊框、`execCommand`、canvas 的模式、`background-blend-mode: plus-lighter`，後者 Chrome 也不收）。
- 其他目錄裡用到混色或根元素的效果、整份過的 13 份也加進清單。沒過、和混色有關的兩份沒有加：`background-clip/clip-text-blend-mode.html`（每一層各自裁到文字，邊緣差最多 64 階；Blink 也是各自裁）和 `clip-path/clip-path-blending-offset.html`（out-of-flow 的盒子不被祖先的 `clip-path` 裁，`docs/limitations.md` 有記）。
- 用 GPU 畫 tile 跑 `css/compositing`、`css-masking`、`css-backgrounds`（1,033 份）：`css/compositing` 都和預期一樣；後兩個目錄跑了兩次，各有 30 和 21 份失敗，不全是同樣的那幾份；第二次的 21 份逐份比過，都只差 1 階，18 份只有一到三個像素。這一段之前的執行檔也有 19 份失敗（扣掉這一段才加的 4 份），所以不是混色造成的。
- `effects/` 的 reftest 用 GPU 畫（`--gpu-raster`）：27 個都和預期一樣。

**找到、修好的**：

- 用到混色的 SVG 圖會當掉：先收尾的 display list 又被加東西。`paint` 的 `an_images_list_is_a_group` 抓到的。
- `about:demo` 的對比字一開始沒有混到：那一頁有影片和捲動容器，字和它的底分在兩個 layer。這是第 4 段的事；示範的那兩個盒子先寫了 `isolation: isolate`，**第 4 段做完時把 `#bl-word` 的拿掉**，情境就會守住跨 layer 的。

**mutation test**（`mutants-3.toml`，在另外複製的兩份上跑）：第一次 54 條裡有 12 條沒抓到。

- 十條缺測試，補了：模式比圖層少時從頭輪；SVG 圖的根知道裡面有混色；有 iframe 的頁面，根元素的遮罩還是從自己的 canvas 算起；有混色的是 stacking context；多出來的模式不算；top layer 的盒子自成一組；會清掉東西的六種模式都當成哪裡都畫得到；`background-attachment` 不同的圖層不互相混；每層都是 `normal` 時照舊一層一個 item，合成一個時和最大的那層一樣大。
- 兩條是多餘的程式，刪掉了：top layer 的盒子本來就不會出現在別的盒子的 out-of-flow 裡；最底下那一層的模式本來就沒有人用。

改完剩 53 條，都抓到。

### 第 4 段（2026-12-31，macOS，Apple M4）

Linux 和 Windows 沒有跑過。

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace`（分兩半同時跑） | 12,494 個通過、1 個失敗、13 個略過。失敗的是第 1 段寫的 `ui` 那一個，`main` 上也是 |
| clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 全過 |
| `test.py scenarios`，全部 | 204 次都過。`blend-mode` 的對比字和它的底現在在兩個 layer 裡（示範頁拿掉了那裡的 `isolation: isolate`），截圖看過，和第 3 段的一樣 |
| `test.py reftest`；`effects/` 再用 GPU 畫頁面（`--gpu-raster`）跑一次 | 177 個都和預期一樣（新的兩個在裡面）；`effects/` 的 29 個也是 |
| WPT 清單裡的 `css/compositing`、`css-masking`、`filter-effects`、`css-backgrounds`、`css-images`、`css-position`、`css-will-change`、`css-conditional`、`css-transforms`、`svg` | 失敗的只有第 1 段記的兩份 `filter-effects`；比預期好的是第 3 段記的那十份 |
| `test.py browser fuzz`，五個各 5 分鐘 | 沒有找到問題 |
| `test.py boundary` 和 `--explore 20` | 84 個情境都照預期，20 個新的種子都過 |
| `test.py scenarios --window`，全部 | 150 個裡 149 個過，`blend-mode` 和 `mask` 在裡面，截圖看過，顏色和沒有視窗時一樣；automation pipe 的視窗測試也過。沒過的是 `fullscreen`，和混色無關（見下面） |
| 真視窗，人看（`ci` profile，臨時的一頁） | 五樣的混色都正常：固定的標題列、捲動的清單上的字、影片上的色紙、WebGL 上的字、轉動的框 |
| 臨時的一頁，沒有視窗的截圖 | 固定的標題列捲過影片、WebGL 和色塊時照新的底反過來；影片和 WebGL 上的混色、轉動的混色都對 |

**WPT**：`css/compositing/mix-blend-mode/` 從 39 份變成 41 份整份過，多的兩份是底在捲動容器裡的（`mix-blend-mode-parent-element-overflow-scroll.html` 和 `-blended-position-fixed.html`），`.ini` 刪掉了。剩下沒過的十份是第 3 段寫的原因。用 GPU 畫 tile 跑 `css/compositing` 和 `css-masking`（420 份）：`css/compositing` 都和預期一樣，`css-masking` 有 15 份只差 1 階、一到三個像素，和第 3 段一樣。

**找到、修好的**：

- **整頁變白**：新的 reftest（16 種模式各一個捲動容器）抓到的。render surface 加起來超過 Viz 給一個 client 的面積時，Viz 丟掉最後的 pass，也就是整頁那一個。現在 render surface 只到畫得到的地方那麼大，還是超過時 compositor 把放不下的畫進外面的（`details.md` 的「render surface 的面積」）。盒子很大的 `backdrop-filter` 也因此看得到內容了，原本連內容一起不見。
- **`position: fixed` 的盒子在 root 的 effect 裡**：由 `LayoutView` 擺的 fixed 盒子（top layer 的、`::backdrop`）拿到的是 root 的 effect，不是頁面那一組，所以它和頁面混不到。跟著它在 fragment tree 裡的 parent 走就對了。

**查過、沒有動的**：`fullscreen` 在真視窗裡有時不過，都停在同一步：按 Escape 離開全螢幕之後，馬上再按「Enter fullscreen」沒有反應。頁面寫「Exited fullscreen.」時視窗還是全螢幕那麼大，macOS 的動畫做完才縮回去；失敗時的截圖就是 2940×1846 的。照這樣推，按鈕的位置是用縮回去之前的排版算的，按下去時已經不在那裡。第 3 段的版本也會：兩個版本交替各跑 30 次，它失敗 2 次，這一段的失敗 3 次；全部加起來是 55 次裡 2 次和 60 次裡 8 次，差別還說不準。沒有視窗時（視窗不會動）每次都過。

**同一層和跨 layer 差多少**：reftest 那一頁（800×600）用 GPU 畫 tile 時，差 1 階的有約 12,000 個像素，2 到 4 階的 85 個；用 CPU 畫時多很多，約 104,000 個，其中 3 階以上的約 2,300 個，最多 7 階。CPU 的 raster 用整數算，Viz 用浮點數算；`color-burn` 和 `color-dodge` 的除數接近 0、`hue` 這類的飽和度接近 0 時，差 1 階的輸入會被放大，所以那一頁的顏色避開 0 和 1 附近。

**mutation test**（`mutants-4.toml`，在另外複製的兩份上跑）：第一次 47 條裡有 6 條沒抓到。

- 五條的測試不夠，補了：那一組的背景在外面的 layer、混色的元素在捲動容器裡時，也要交出去；轉過的混色元素裡的捲動容器，不多合成一個 render surface；同一個混色元素的第二個 layer 不會再混一次；沒有範圍的畫圖指令（`DrawColor`）當成哪裡都畫得到；root 的 pass 裡不混的，也不複製底（視窗的 texture 不一定能複製）。
- 一條是多餘的條件，刪掉了：「只在元素的第一個 chunk 檢查底」。同一個 effect 後面的 chunk 看到的那一組和第一個一樣。

改完剩 46 條，都抓到。`handed_effects` 整個重寫過，所以前幾段的規則（遮罩、`opacity`、別的 process 的 iframe、`backdrop-filter`、被 layer 裁掉的 filter，和 iframe 的文件自成一組）也各弄壞一次，多 7 條，也都抓到。

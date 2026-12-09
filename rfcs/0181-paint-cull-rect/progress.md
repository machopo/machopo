# RFC 0181 的進度：paint 只記錄看得到的範圍（cull rect）

開始日期：2026-12-09

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 文字真正的 ink 範圍 | 做完 | 2026-12-09 |
| 2. 盒子的 ink 範圍存在 fragment 上 | 做完 | 2026-12-09 |
| 3. 照不重新 paint 就不會動的 clip 裁 | 還沒開始 | |
| 4. 使用者捲得動的容器和主 frame 的 viewport | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| canvas 的 `measureText` 查同一份 glyph 的範圍，結果不變 | `cargo test -p shell --test it canvas::text_is_measured`；`python3 scripts/test.py wpt html/canvas/element/text` |
| glyph 的範圍每個 strike 量一次、到上限整份清掉，跨 layout 留著 | `cargo test -p text ink::`；`cargo test -p layout --test it text_ink::` |
| 文字 fragment 的 ink 是沒被 `text-overflow` 藏起來的 glyph（各在自己的字型、合成的粗斜體）加上文字的框，從 fragment 自己的位置算；省略號和 hyphen 也有 | `cargo test -p layout --test it text_ink::`、`text_overflow::a_cut_runs_ink_is_what_it_shows`；`cargo test -p layout --lib each_glyph_is_measured_where_it_is` |
| SVG 文字的 ink 是每個 glyph 照它的角度轉過、加上 cell | `cargo test -p layout --test it svg::svg_text_runs_ink_is_their_glyphs_turned` |
| paint 的文字 item 的範圍是放好的 ink（HTML、SVG 的填色和描邊）；可見的判斷用它（glyph 斜出 text box 的部分也遮住） | `cargo test -p paint --test it artifact::a_runs_visual_rect_is_its_ink svg::svg_text_items_cover_their_ink intersection::what_covers_a_target raster_invalidation::` |
| 盒子的 ink 是它和它裡面不是 stacked 的子孫畫到的範圍：border box、陰影、outline、行（文字、裝飾線、陰影、選取、行尾的那一格）、行內盒子、SVG 和被替換元素的內容，裁內容的裁到 border box，套上 filter | `cargo test -p layout --test it ink::` |
| paint 記錄的每個 item 都在它的盒子的 ink 範圍裡（對齊 device pixel 多出的 3 個 device pixel 以內） | `cargo test -p paint --test it ink::`；debug build 的交叉檢查，整套測試、`test.py reftest`、`test.py wpt` |
| 被使用者捲不動的容器裁掉的盒子不記錄 | `paint` 的測試；Speedometer 的 trace 上每次 paint 新記錄的 item 數 |
| script 捲這種容器之後畫面、hit test 正確 | `renderer` 的測試、reftest、WPT |
| 長的頁面上 paint 的時間不跟著文件的長度走 | 重跑 `details.md` 的「長的頁面」 |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 1（2026-12-09，Linux x86-64，Fedora 45，AMD Ryzen AI 9 HX 370）

做了什麼：`text` 的 `GlyphInk`，每個 strike 一份每個 glyph 的範圍；量法（外框、bitmap、合成的粗體和斜體）從 `raster` 搬過來，合成粗斜體的量（`embolden_side`、`slant`）放到 `gfx`，`raster` 畫的時候用同一份。`layout` 在每一行做完時量 `TextFragment::ink`（`BoxTree::layout` 多收 `TextContext`，排版期間借它的 `GlyphInk`），SVG 的 run 量 `ink`。`paint` 的文字 item 的 `visual_rect` 換成放好的 ink，`glyph_reach`、`svg_glyph_reach` 拿掉，hit test 和 `IntersectionObserver` 的可見判斷直接用它。canvas 的 `measureText` 查同一份。

新的測試：

- `text` 的 `ink.rs` 的 10 個：從 `raster` 搬過來 6 個（外框、控制點、合成的粗體和斜體、variable font 的軸、collection 的 face、點陣 glyph），新的 4 個（PNG 的大小、每個 strike 量一次、到上限整份清掉、合起來的邊）。`gfx` 的 `bold_is_wider_by_the_size` 跟著 `embolden_side` 從 `raster` 搬過來。
- `layout` 的 `text_ink` 的 5 個（Ahem 的 ink 是文字的框；跨 layout 不重量、layout 以外量的不算進去；合成的粗體和斜體超出文字的框；每個 glyph 在自己的字型量；hyphen 和省略號），`text_overflow::a_cut_runs_ink_is_what_it_shows`、`svg::svg_text_runs_ink_is_their_glyphs_turned`、`inline::fragments` 的 `each_glyph_is_measured_where_it_is`。
- `paint` 的 `artifact::a_runs_visual_rect_is_its_ink`、`svg::svg_text_items_cover_their_ink`；`intersection::what_covers_a_target` 多一個 glyph 斜出文字的框的情況。

改了的測試：

- `paint` 的 `raster_invalidation` 的兩個預期值：文字的範圍從「文字的框上下各放寬半個字級」改成 Ahem 的 glyph 的 ink（剛好是文字的框）。
- `raster` 的 playback 測試改用 `text::GlyphInk` 量，照舊比對畫出來的像素和量到的範圍；`layout`、`paint`、`renderer` 的測試呼叫 `BoxTree::layout` 時多傳 `TextContext`。

mutation test（`mutants-1.toml`，39 條，全部抓到）：

| 弄壞了什麼 | 哪個測試失敗 |
| --- | --- |
| 頁數到上限不清 | `text` 的 `all_are_dropped_past_the_most_kept` |
| 新的一頁不算進頁數 | 同上 |
| strike 不分 collection 的 face | `a_collections_face_is_measured_and_no_font_has_no_ink`（第一次沒抓到，見下） |
| strike 不分字級 | `a_glyph_is_measured_once_for_each_strike`、`all_are_dropped_past_the_most_kept` |
| strike 不分合成的粗體 | `a_glyph_is_measured_once_for_each_strike` |
| strike 不分斜度 | 同上 |
| strike 不分軸的值 | `a_glyph_is_measured_once_for_each_strike`、`a_variable_font_is_measured_at_its_axes` |
| 記住的 glyph 也當成沒量過 | `a_glyph_is_measured_once_for_each_strike`、`all_are_dropped_past_the_most_kept` |
| 量到的不記住 | 同上 |
| 合起來時左邊取右邊的 | `layout` 和 `paint` 的 13 個：`text_ink::` 的 4 個、`text_overflow::a_cut_runs_ink_is_what_it_shows`、`each_glyph_is_measured_where_it_is`、`svg::` 的 2 個、`artifact::a_runs_visual_rect_is_its_ink`、`intersection::what_covers_a_target`、`raster_invalidation::` 的 3 個 |
| 合起來時上邊取下面的 | 15 個：上面的 13 個加 `paint_controller::` 的 2 個（選取的範圍） |
| 合起來時右邊取左邊的 | 9 個：`text_ink::` 的 4 個、`text_overflow::`、`each_glyph_is_measured_where_it_is`、`svg::` 的 2 個、`artifact::` |
| 合起來時下邊取上面的 | 12 個 |
| 行做完不量 ink | 11 個：`text_ink::` 的 5 個、`text_overflow::`、`artifact::`、`intersection::what_covers_a_target`、`raster_invalidation::` 的 3 個 |
| `text-overflow` 藏起來的 glyph 也算 | `text_overflow::a_cut_runs_ink_is_what_it_shows` |
| 每一段字型都量全部的 glyph | `text_ink::each_glyph_is_measured_in_its_font`（第二次沒抓到，見下） |
| 都在第一個字型量 | 同上 |
| 有沒量過的 glyph 時不再走一次 | 6 個：`text_ink::` 的 3 個、`each_glyph_is_measured_where_it_is`、`artifact::`、`intersection::what_covers_a_target` |
| 沒量過的 glyph 當成沒有 ink | 同上的 6 個 |
| glyph 的位置從行的起點算，不是 fragment 的 | 5 個（`text_ink::`、`text_overflow::`、`each_glyph_is_measured_where_it_is`、`artifact::`） |
| glyph 的位置從行的頂端算，不是 baseline | 10 個（加 `intersection::`、`raster_invalidation::`） |
| 不合文字的框 | `text_ink::an_ahem_runs_ink_is_its_text_box`、`each_glyph_is_measured_where_it_is` |
| 文字的框從 run 的起點、不是看得到的起點 | `each_glyph_is_measured_where_it_is`、`text_overflow::a_cut_runs_ink_is_what_it_shows` |
| 文字的框是整個 run 的寬度 | `text_overflow::a_cut_runs_ink_is_what_it_shows` |
| 文字的框沒有 ascent | `text_ink::an_ahem_runs_ink_is_its_text_box`、`each_glyph_is_measured_where_it_is` |
| 文字的框沒有 descent | `text_ink::an_ahem_runs_ink_is_its_text_box` |
| box tree 用自己的 `GlyphInk`，不借 `TextContext` 的 | `text_ink::glyphs_are_measured_once_across_layouts` |
| 排完不還回去 | 同上 |
| 排版開始時不把量過的數歸零 | 同上 |
| 量過的數不記在 `LayoutUpdate` | 同上 |
| SVG 的 run 不量 ink | `svg::svg_text_runs_ink_is_their_glyphs_turned`、`svg::svg_text_items_cover_their_ink` |
| SVG 的 glyph 不轉 | 同上 |
| SVG 的 glyph 往反方向轉 | 同上 |
| SVG 的 run 不合 cell | `svg::svg_text_runs_ink_is_their_glyphs_turned` |
| SVG 的 glyph 都在 run 的原點 | `svg::` 的 2 個、`intersection::what_covers_a_target_scrolled` |
| 文字 item 的範圍少加 fragment 的 x | `artifact::a_runs_visual_rect_is_its_ink` |
| 文字 item 的範圍從行的頂端、不是 baseline 算 | `artifact::`、`intersection::what_covers_a_target`、`raster_invalidation::` 的 2 個 |
| SVG 的文字 item 只蓋 cell | `svg::svg_text_items_cover_their_ink` |
| `measureText` 不量 ink | `shell` 的 `canvas::text_is_measured` |

沒抓到過的兩條，補了測試之後重跑都抓到：

- strike 不分 collection 的 face：`a_collections_face_is_measured_and_no_font_has_no_ink` 每個 face 用一份新的 `GlyphInk` 量，看不出兩個 face 共用一份。改成用同一份量。
- 每一段字型都量全部的 glyph：`each_glyph_is_measured_in_its_font` 原本用 `X\u{174}X`，Ahem 的 `X` 的 glyph id 在 Lato 裡的 glyph 沒有超出 Ahem 的框，在錯的字型量也看不出來。改成 `~`（Ahem 的 glyph 96，Lato 的同一個 id 是 `ĥ`，超出原點的左邊），並斷言 ink 的左邊是 0。

量測（`perf` profile，headless，每個 frame 在 `requestAnimationFrame` 裡改 `body` 的寬度、每一行都重新斷行、fragment 重建，暖機 20 個、量 60 個 frame，trace 上 renderer main thread 的 self time 除以 60，單位 ms；這一步之前的 commit 和改了的輪流跑三輪取中位數，每一種做法各量一輪，和同一輪的舊 build 比）：

| 頁面 | layout，第一版 | layout，查的路 inline、量的路 cold | layout，只讀的走法 | paint，只讀的走法 |
| --- | ---: | ---: | ---: | ---: |
| 合成的 3000 段 | 13.79 → 16.62（+20.5%） | 13.81 → 16.47（+19.2%） | 13.89 → 14.70（+5.8%） | 16.10 → 16.22（+0.8%） |
| 合成的 10000 段 | 45.98 → 54.50（+18.5%） | 46.07 → 53.52（+16.2%） | 45.80 → 48.43（+5.7%） | 56.37 → 56.79（+0.7%） |
| Gutenberg | 4.73 → 5.96（+26.2%） | 4.85 → 5.73（+18.1%） | 4.80 → 5.32（+10.9%） | 3.57 → 3.42（−4.1%） |

- paint 的差在雜訊裡（同一個 build 的三次之間差到 ±0.15 ms；Gutenberg 的 paint 只有 3.5 ms，幾 % 就是這個量）：item 的範圍變小，記錄的 item 數一樣（這一步還沒有裁）。
- 第一版：每個 glyph 呼叫一次沒有 inline 的 `StrikeInk::glyph`（它配置新頁時在 stack 上建 4 KiB 的陣列，每次呼叫都有 stack probe），走 glyph 的三層 closure 捕捉的計數和累加值都留在記憶體裡。把查的路 inline、量的路放進 `#[cold]` 的函式之後只少一點（第二欄）：迴圈裡還有那個呼叫，LLVM 在快路徑上就把筆的位置和 ink 存進 stack、呼叫之後讀回來，每個 glyph 一條「存進去、下一輪讀出來」的相依鏈。改成迴圈裡只讀（`StrikeInk::kept`），有沒量過的 glyph 時另外走一次量，迴圈的狀態全在 register 裡（反組譯確認），才是第三欄。也試過把走 glyph 的幾層改成 fold（狀態當值傳）：計數進了 register，但只要迴圈裡有呼叫，浮點的值照樣存進 stack，所以沒留。
- 剩下的（`perf record`，合成的 10000 段）：走 glyph 本身約每個 glyph 8 個 cycle，每個 fragment 查一次 strike（建 key、雜湊）約佔兩成。

WPT 和 reftest：

- `test.py wpt` 跑 `html/canvas/element/text`、`css/css-text`、`css/css-fonts`、`css/css-text-decor`、`svg/text`、`css/css-overflow`、`intersection-observer`（1182 個測試、8850 個子測試）：只有一個非預期的結果，`intersection-observer/cross-origin-iframe.sub.html` 的「First rAF」（子 frame 的 `html` 的 `boundingClientRect.right` 預期 160、得到 0）。和這一步無關：用 `perf` profile 編這一步之前的 commit 和這一步，各跑 10 次，之前的 9 次、這一步的 10 次都是這個失敗。每天的 CI 在 2026-12-08（`87c8446`）通過，所以是那之後進 `main` 的 commit 造成的，還沒查是哪一個。子 frame 的 `html` 的寬度來自 viewport，固定寬度的 `target` 是對的：和 RFC 0150 做 `IntersectionObserver` 時看過的一樣，是 frame 還沒拿到尺寸就算了第一次的樣子。
- machopo 自己的 reftest 168 個全部通過（最後的程式）。
- 情境（文字的 raster invalidation 變緊，畫面留下殘影的話截圖比對看得到）：`caret`、`caret-editing-host`、`caret-inactive`、`demo-input`、`selection`、`text-effects`、`line-clamp`、`svg`、`intersection-observer`、`canvas`（名字裡有 `canvas` 的三份都跑了），18 次（有的分 mac 和其他平台的按鍵各一次）都通過。

整個階段的檢查：`cargo fmt --check` 抓到 7 個檔案的排版，跑 `cargo fmt` 之後通過；排版改了一條 mutation 的原文（文字的框沒有 descent），那一條重跑抓到。`cargo test --workspace`（6647 個通過、1 個 ignored）、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的七項：通過。改到的 crate 的測試：`text` 62 + 121、`layout` 72 + 527、`paint` 10 + 318、`raster` 99、`renderer` 167、`canvas` 25、`gfx` 31（lib + 整合測試）。

### 2（2026-12-09，Linux x86-64，Fedora 45，AMD Ryzen AI 9 HX 370）

做了什麼：`layout` 的 `ink::of_box` 在建 fragment 時算 `BoxFragment::ink`（border box、外側的陰影、outline、每一行的、不是 stacked 的子 fragment 的、`<svg>` 和被替換元素的內容，裁內容的盒子裁到 border box，再套 filter），SVG 圖片的兩層 fragment 也算。`LineEnd::reach` 給選取跨過行尾時畫的那一格的左右（換行符號的那一格從 `TextEnd::hanging`，掛在行外的空白的寬度，算到內容的結尾，不碰 cluster）。SVG 元素的 `outline_rect` 從 `paint` 搬到 `layout` 的 `SvgNode`，focus ring 的寬度 `FOCUS_RING_WIDTH` 也搬到 `layout`；`stroke_reach` 給 `ink` 用。`paint` 的 `ink_check`（只在 debug build）：背景、collapsed border、行、outline 四個階段記錄的每個 item，經過它和盒子之間的 clip 裁過之後，在盒子的 ink 加上 3 個 device pixel 裡。

做到一半改的設計（README 的第 2 段已改）：

- table 的 collapsed border 原本另外合進 ink：寫測試時發現 table 自己的 border 是每一邊最寬的邊的一半，畫的都在 border box 裡，拿掉（原本上下也多算了最寬的邊的一半）。
- 裁內容的盒子原本照 clip 本身（padding box，`<svg>` 是 content box）裁：border box 本來就在 ink 裡，裁到它結果一樣，少一段算法（只裁一個軸時，整個落在 border 那一條裡的內容多算另一個軸的範圍）。
- 原本寫「`overflow-clip-margin` 照規範加上」：machopo 沒有這個屬性。
- 交叉檢查原本在 stacking context 裡把 owner 清掉：它只在各階段之間被呼叫（那時沒有 owner），拿掉。
- SVG 的矩形、圓、橢圓的描邊原本照 layout 的 stroke bounding box 只算寬度的一半（它們的角不會超出）：WPT 的交叉檢查抓到 paint 的 `visual_rect` 照 miter 放寬、超出 ink（下面的 `background-size-043`、`044`），改成和 paint 一樣乘上 miter 和方形端點的倍數。收緊 paint 的範圍會動到 raster invalidation 和 hit test，不在這一步做。

新的測試：

- `layout` 的 `ink` 的 15 個：盒子自己的（陰影、`inset`、負的 spread 清空的陰影、outline、focus ring、往內翻過來的 outline）；子盒子（stacked 的和 collapse 的列不算）；裁內容的盒子（`overflow: hidden`、`contain: paint`、只裁一個軸）；行（文字、陰影、裝飾線、選取的背景：比盒子高的行、負的 `text-indent` 時從盒子左邊伸出去的空白、`direction: rtl` 被 `text-overflow` 從左邊截掉的字）；裝飾線的位置和粗細（`auto` 的間隔、`double`、`from-font` 的位置和粗細、`under`、上線、刪除線、細於 1 px 的）；沒有 ink 的 run 沒有陰影、`::selection` 的陰影和裝飾線；行尾那一格（`<br>`、掛在行外的空白之後的換行、比行高的字型）；行內盒子；filter（blur、drop-shadow、兩個加起來、只改顏色的、空的盒子）；`<svg>` 的內容（矩形的描邊照 miter 放寬、`stroke-linejoin: round` 不放寬、content box 的原點、沒有描邊的、`<defs>`、outline、`transform`、filter、文字的描邊、巢狀的 `<svg>` 照它的 viewport 移和裁）；SVG 圖片的根 `<svg>` 和裝它的 view；被替換元素的內容；table；line clamp。
- `paint` 的 `ink` 的 6 個：四個階段的 item 超出 ink 3.2 px 時每一邊都抓到、2.9 px 不抓、device scale factor 3 時 2.9 px 抓到；clip 擋住的不查（擋住一部分和整個）；描邊的矩形照 paint 的範圍在 `<svg>` 的 ink 裡（WPT 抓到的那種）；空的 item 不查（轉過的 `<svg>` 裡 `<line>` 的 fill）；caret 不查；device scale factor 從 1 到 3（含 1.25、1.5、1.75、2.5）時，放在小數位置的盒子、outline、裝飾線、陰影對齊之後都在放寬的範圍裡。

改了的測試：`layout` 的 `reach_tests` 建 `BoxFragment` 時多給 `ink`。

mutation test（`mutants-2.toml`，93 條，全部抓到；失敗的測試很多時照模組數）。原本 94 條，WPT 之後拿掉了「矩形、圓、橢圓的描邊只算寬度的一半」那段程式，改它的那一條跟著刪掉：

| 弄壞了什麼 | 哪個測試失敗 |
| --- | --- |
| 行不算進盒子的 ink | 14 個：`layout` 的 `ink::` 6 個、`artifact::` 5 個、`hit_test::` 1 個、`paint` 的 `ink::` 1 個、`intersection::` 1 個 |
| stacked 的子盒子算進 parent 的 ink | `ink::a_box_takes_in_its_childrens_ink_but_a_stacked_ones` |
| layout 藏起來的子盒子算進 parent 的 ink | 同上 |
| 子盒子的 ink 沒移到它的位置 | `ink::a_box_takes_in_its_childrens_ink_but_a_stacked_ones`、`ink::a_clipping_boxs_ink_takes_in_its_content_where_it_shows` |
| `<svg>` 的內容不從 content box 算 | `ink::an_svg_elements_ink_is_what_it_draws` |
| 被替換元素的內容不算 | `artifact::object_fit_sizes_and_object_position_places_an_image`、`ink::a_replaced_elements_content_is_in_its_ink_unless_it_clips` |
| 裁內容的盒子不裁 | 4 個：`layout` 的 `ink::` 3 個、`paint` 的 `ink::` 1 個 |
| 盒子的 ink 不套 filter | `ink::a_filter_grows_the_ink_by_its_reach` |
| 外側的陰影不位移 | `artifact::box_shadows_paint_around_and_inside_the_box`、`ink::a_boxs_ink_is_its_border_box_shadows_and_outline`、`intersection::what_covers_a_target` |
| 外側的陰影不 spread | `ink::a_boxs_ink_is_its_border_box_shadows_and_outline`、`intersection::what_covers_a_target` |
| 陰影照模糊半徑、不是 1.5 倍 | `ink::a_boxs_ink_is_its_border_box_shadows_and_outline` |
| `inset` 的陰影也算 | 同上 |
| 形狀是空的陰影也算 | 同上 |
| outline 不算 | 7 個：`layout` 的 `ink::` 3 個、`paint` 的 `ink::` 2 個、`artifact::` 1 個、`intersection::` 1 個 |
| focus ring 只算 offset | `ink::a_boxs_ink_is_its_border_box_shadows_and_outline`、`ink::snapping_stays_in_what_the_check_allows_at_any_scale` |
| 不畫的 outline 也算 | 18 個：`layout` 的 `ink::` 15 個、`paint` 的 `ink::` 3 個 |
| outline 不加 offset | `ink::a_boxs_ink_is_its_border_box_shadows_and_outline`、`intersection::what_covers_a_target` |
| 往內翻過來的 outline 是空的 | `ink::a_boxs_ink_is_its_border_box_shadows_and_outline` |
| blur 只算一個標準差 | `ink::a_filter_grows_the_ink_by_its_reach`、`ink::an_svg_elements_ink_is_what_it_draws` |
| drop-shadow 只算 x 的位移 | `ink::a_filter_grows_the_ink_by_its_reach` |
| drop-shadow 只算 y 的位移 | 同上 |
| drop-shadow 的模糊不算 | 同上 |
| filter 取最遠的一個、不是加起來 | 同上 |
| 空的 ink 也套 filter | 同上 |
| 不管 `overflow-x` 都橫向裁 | `ink::a_clipping_boxs_ink_takes_in_its_content_where_it_shows`、`ink::a_lines_ink_is_its_texts_with_decorations_shadows_and_selection` |
| 沒有 `contain: paint` 就不縱向裁 | `ink::a_clipping_boxs_ink_takes_in_its_content_where_it_shows`、`ink::a_replaced_elements_content_is_in_its_ink_unless_it_clips`、`ink::an_svgs_ink_takes_in_its_content_unless_it_clips` |
| `contain: paint` 照 `overflow` 裁 | `ink::a_clipping_boxs_ink_takes_in_its_content_where_it_shows` |
| line clamp 藏起來的行也算 | `ink::lines_a_line_clamp_hides_are_not_in_the_ink` |
| 行內盒子不算 | `hit_test::an_inline_block_container_is_over_the_inline_box_around_it`、`ink::an_inline_elements_box_is_in_its_blocks_ink`、`ink::snapping_stays_in_what_the_check_allows_at_any_scale` |
| 行尾那一格不算 | `ink::a_lines_ink_is_its_texts_with_decorations_shadows_and_selection`、`ink::a_selected_line_ends_box_is_in_the_ink`、`ink::lines_a_line_clamp_hides_are_not_in_the_ink` |
| 行尾那一格不比行高 | `ink::a_selected_line_ends_box_is_in_the_ink` |
| 行尾那一格不比行低 | 同上 |
| 文字放在行的頂端、不是 baseline | 6 個：`layout` 的 `ink::` 5 個、`paint` 的 `ink::` 1 個 |
| 文字放在行的開頭、不是 run 的位置 | `ink::a_lines_ink_is_its_texts_with_decorations_shadows_and_selection` |
| 裝飾線不算 | 6 個：`artifact::` 3 個、`layout` 的 `ink::` 2 個、`paint` 的 `ink::` 1 個 |
| 文字的陰影不算 | `artifact::text_shadows_are_under_the_text_and_its_lines`、`ink::a_lines_ink_is_its_texts_with_decorations_shadows_and_selection`、`intersection::what_covers_a_target` |
| 選取的背景不算 | `ink::a_lines_ink_is_its_texts_with_decorations_shadows_and_selection` |
| `::selection` 畫的不算 | `ink::a_runs_shadows_are_of_what_it_draws` |
| `::selection` 自己的裝飾線不算 | 同上 |
| 沒有 ink 的文字也有陰影 | 同上 |
| 文字的陰影不位移 | `ink::a_lines_ink_is_its_texts_with_decorations_shadows_and_selection`、`ink::a_runs_shadows_are_of_what_it_draws`、`intersection::what_covers_a_target` |
| 文字的陰影照模糊半徑、不是 1.5 倍 | `ink::a_lines_ink_is_its_texts_with_decorations_shadows_and_selection` |
| `auto` 的裝飾線是字級的五分之一粗 | `ink::a_lines_ink_is_its_texts_with_decorations_shadows_and_selection`、`ink::a_runs_shadows_are_of_what_it_draws`、`ink::decorations_are_where_paint_draws_them` |
| `from-font` 的粗細當成 `auto` | `ink::decorations_are_where_paint_draws_them` |
| 裝飾線可以比 1 px 細 | 同上 |
| 裝飾線從 baseline、不是文字的頂端算 | 5 個：`layout` 的 `ink::` 3 個、`artifact::` 1 個、`paint` 的 `ink::` 1 個 |
| `solid` 只有 1 px 粗 | 5 個：`layout` 的 `ink::` 3 個、`artifact::` 1 個、`paint` 的 `ink::` 1 個 |
| `double` 只有一條 | `ink::decorations_are_where_paint_draws_them` |
| `wavy` 不位移 | `artifact::decoration_styles`、`ink::a_lines_ink_is_its_texts_with_decorations_shadows_and_selection` |
| `wavy` 只有線的粗細那麼高 | `ink::a_lines_ink_is_its_texts_with_decorations_shadows_and_selection` |
| `under` 的底線不多 1 px | `ink::decorations_are_where_paint_draws_them` |
| `under` 的底線在 ascent | 同上 |
| `from-font` 的底線當成 `auto` | 同上 |
| 底線的間隔不進位 | 同上 |
| 有 `text-underline-offset` 時也留間隔 | `ink::a_lines_ink_is_its_texts_with_decorations_shadows_and_selection`、`ink::a_runs_shadows_are_of_what_it_draws`、`ink::decorations_are_where_paint_draws_them` |
| 底線不加 `text-underline-offset` | 4 個：`layout` 的 `ink::` 3 個、`paint` 的 `ink::` 1 個 |
| `double` 的第二條在上面 | `ink::decorations_are_where_paint_draws_them` |
| 上線在文字的頂端 | `artifact::decorations_are_their_decorating_boxs`、`ink::a_lines_ink_is_its_texts_with_decorations_shadows_and_selection`、`ink::decorations_are_where_paint_draws_them` |
| 刪除線在文字的頂端 | `ink::decorations_are_where_paint_draws_them`、`ink::snapping_stays_in_what_the_check_allows_at_any_scale` |
| 刪除線不置中 | 同上 |
| `<svg>` 的內容不經過 `viewBox` | `ink::an_svg_elements_ink_is_what_it_draws`、`ink::an_svgs_ink_takes_in_its_content_unless_it_clips` |
| `stroke: none` 也算描邊 | `ink::an_empty_item_is_not_checked`、`ink::an_svg_elements_ink_is_what_it_draws`、`ink::an_svg_images_boxes_have_their_ink` |
| 描邊只算寬度的一半、不乘倍數 | `ink::a_rects_stroke_is_in_the_ink_as_far_as_paint_takes_it`、`ink::an_svg_elements_ink_is_what_it_draws`、`ink::an_svgs_ink_takes_in_its_content_unless_it_clips` |
| SVG 文字的描邊不算 | `ink::an_svg_elements_ink_is_what_it_draws` |
| 容器的內容不經過它的 `content_transform` | 同上 |
| 巢狀的 `<svg>` 不裁 | 同上 |
| `<defs>` 裡的也算 | 同上 |
| SVG 元素的 outline 不算 | 同上 |
| SVG 元素不經過 `transform` | 同上 |
| SVG 元素不套 filter | 同上 |
| spread 只放一半 | 9 個：`layout` 的 `ink::` 5 個、`paint` 的 `ink::` 2 個、`artifact::` 1 個、`intersection::` 1 個 |
| 掛在行外的空白之後的換行從內容的結尾算 | `ink::a_selected_line_ends_box_is_in_the_ink` |
| 行尾那一格沒有寬度 | `ink::a_lines_ink_is_its_texts_with_decorations_shadows_and_selection`、`ink::a_selected_line_ends_box_is_in_the_ink`、`ink::lines_a_line_clamp_hides_are_not_in_the_ink` |
| 掛在行外的空白不記 | `ink::a_selected_line_ends_box_is_in_the_ink` |
| fragment 的 ink 不算 | 230 個：`artifact::` 60 個、`layerize::` 45 個、`paint_controller::` 43 個、`raster_invalidation::` 16 個、`layout` 的 `ink::` 15 個、`theme::` 9 個、`hit_test::` 8 個、`intersection::` 8 個、`svg::` 8 個、`child_frames::` 7 個、`tables::` 7 個、`paint` 的 `ink::` 4 個 |
| SVG 圖片的 ink 不算 | `ink::an_svg_images_boxes_have_their_ink` |
| paint 只能超出 2 個 device pixel | `ink::an_item_past_its_boxs_ink_is_caught` |
| paint 能超出 4 個 device pixel | 同上 |
| 放寬的 3 個 device pixel 當成 CSS px（不除以 device scale factor） | 同上 |
| ink 不移到盒子的位置 | 66 個：`artifact::` 18 個、`paint_controller::` 10 個、`theme::` 9 個、`layerize::` 8 個、`child_frames::` 5 個、`intersection::` 4 個、`raster_invalidation::` 4 個、`tables::` 3 個、`hit_test::` 2 個、`paint` 的 `ink::` 2 個、`layout` 的 `ink::` 1 個 |
| caret 也檢查 | `ink::a_caret_is_not_checked` |
| 空的 item 也檢查 | `ink::an_empty_item_is_not_checked` |
| item 和盒子之間的 clip 不裁 | 10 個：`artifact::` 2 個、`child_frames::` 2 個、`paint_controller::` 2 個、`svg::` 2 個、`paint` 的 `ink::` 1 個、`intersection::` 1 個 |
| 整個被 clip 擋住的也檢查 | `ink::what_a_clip_hides_is_not_checked` |
| 不檢查 ink 的左邊 | `ink::an_item_past_its_boxs_ink_is_caught` |
| 不檢查 ink 的上邊 | 同上 |
| 不檢查 ink 的右邊 | `ink::an_item_past_its_boxs_ink_is_caught`、`ink::what_a_clip_hides_is_not_checked` |
| 不檢查 ink 的下邊 | `ink::an_item_past_its_boxs_ink_is_caught` |
| item 都不檢查 | `ink::an_item_past_its_boxs_ink_is_caught`、`ink::what_a_clip_hides_is_not_checked` |
| 盒子的背景不屬於它 | `ink::an_item_past_its_boxs_ink_is_caught` |
| table 的 collapsed border 不屬於它 | 同上 |
| 盒子的行不屬於它 | `ink::an_item_past_its_boxs_ink_is_caught`、`ink::what_a_clip_hides_is_not_checked` |
| 盒子的 outline 不屬於它 | `ink::an_item_past_its_boxs_ink_is_caught` |

第一次跑沒抓到的六條，補了測試之後重跑都抓到：

- layout 藏起來的子盒子算進 parent 的 ink：測試裡 collapse 的列的格子有 `box-shadow`，但列 collapse 之後格子沒有高度，陰影的形狀是空的、本來就不畫。改成格子裡放一個有大小、有陰影的 `div`。
- 文字放在行的開頭、不是 run 的位置：測試的 run 都從行的開頭起。加負的 `text-indent` 加 `white-space: pre` 的前導空白，run 從 −100 起、glyph 在 0。
- 選取的背景不算：行尾那一格和整行一樣高、文字的 ink 含文字的框（橫向是整個看得到的 advance），兩者合起來的外框本來就蓋住選取的背景；只有 `text-overflow` 藏起來的字不在文字的框裡，paint 照樣在上面畫選取（`overflow-x` 不裁時畫到盒子外）。加 `direction: rtl`、`overflow-y: clip` 從左邊截掉的一行，選取的背景從 −110 起、其他的都從 0 起。順帶找到 paint 和 Chrome 的差別，記進 `docs/limitations.md`：被截掉的字被選取時 machopo 照樣畫選取的背景（盒子的 padding 裡看得到），Blink 畫的時候跳過被截掉的 item（`box_fragment_painter.cc` 的 `PaintInlineItems`）。
- 容器的內容不經過它的 `content_transform`：巢狀的 `<svg>` 裡的矩形從 −100 到 100，移不移都蓋滿 viewport 的 clip。改成從 0 起。
- SVG 圖片的 ink 不算：SVG 圖片在 `renderer` 裡畫（mutation test 只跑 `layout` 和 `paint`），layout 沒有直接建 SVG 圖片的測試。加 `an_svg_images_boxes_have_their_ink`。
- 空的 item 也檢查：沒有轉的時候空的 `visual_rect` 換到 root 還是空的，後面「整個被 clip 擋住」的那一步一樣跳過；轉過才有面積。先確認 paint 會記錄空的 item（只有 ZWSP 的文字、`<line>` 的 fill），再加 `an_empty_item_is_not_checked`。

WPT 和 reftest：

- `test.py wpt` 用 debug build（交叉檢查開著）跑兩批：`css/css-backgrounds`、`css-ui`、`css-text-decor`、`css-overflow`、`css-pseudo`、`css-masking`、`filter-effects`、`css-contain`、`css-images`、`css-text`、`css-inline`、`css-tables`、`html/rendering`、`svg`（35408 個結果）；`css/compositing`、`CSS2`、`css-align`、`css-anchor-position`、`css-borders`、`css-box`、`css-break`、`css-color`、`css-color-adjust`、`css-content`、`css-display`、`css-flexbox`、`css-fonts`、`css-gaps`、`css-grid`、`css-lists`、`css-logical`、`css-multicol`、`css-position`、`css-shadow`、`css-shapes`、`css-sizing`、`css-transforms`、`css-values`、`css-viewport`、`css-writing-modes`、`fill-stroke`、`motion`、`selectors`、`css-conditional`、`cssom-view`、`html/semantics`、`html/canvas`、`html/editing`（78529 個結果）。
- 交叉檢查在第一批抓到 `css/css-backgrounds/background-size-043`、`044`（SVG 背景圖裡描邊 32 px 的矩形：paint 的 `visual_rect` 照 miter 放寬到 64、ink 只算 16），改成照 paint 的算法（上面「做到一半改的設計」）之後重跑第一批，沒有再觸發。
- 其他非預期的結果和這一步無關：`css/filter-effects/drop-shadow-clipped-001`（整張白）和 `will-change-blur-filter-under-clip`（blur 的邊在外層的 overflow clip 處變淡，像是先裁再模糊）失敗，把這一步的改動 stash 起來、在第 1 段的 commit 上一樣失敗；兩個都是 `overflow: hidden` 的容器裡有 filter，最後一次通過的 nightly 在 `87c8446`，之後進 `main` 的 RFC 0177 讓這種容器不再是 layer（clip 改在 raster 裡套），還沒 bisect 確認。意外通過的 `css/css-contain/contain-paint-clip-002` 在第 1 段的 commit 上也通過；`html/rendering/widgets/shadow-dom.html` 的兩個 `<select>` 的子測試、`css/css-display/display-contents-button.html`、`css/css-shadow/host-is-002`、`005`、`006`、`host-multiple-003` 是 DOM 和 style 的，這一步沒有改到畫出來的東西。已知不穩定的 `css/cssom-view/scroll-behavior-smooth-navigation.html` 這次是預期裡列著的另一個結果（通過）。
- machopo 自己的 reftest 168 個全部通過，交叉檢查沒有觸發（描邊的修改之前跑的；修改只讓 ink 變大，不會多出觸發）。
- 情境全部（`test.py scenarios`，117 次，debug build）通過，交叉檢查沒有觸發：選取、focus ring、caret、編輯這些 WPT 少碰到的狀態。

量測（和第 1 段同一套：`perf` profile，headless，每個 frame 在 `requestAnimationFrame` 裡改 `body` 的寬度、每一行都重新斷行、fragment 重建，暖機 20 個、量 60 個 frame，trace 上 renderer main thread 的 self time 除以 60，單位 ms；第 1 段的 commit 和這一步輪流跑三輪取中位數）：

| 頁面 | layout | paint |
| --- | ---: | ---: |
| 合成的 3000 段 | 14.28 → 14.75（+3.2%） | 15.63 → 15.48（−1.0%） |
| 合成的 10000 段 | 46.98 → 48.45（+3.1%） | 55.27 → 54.45（−1.5%） |
| Gutenberg | 5.09 → 5.19（+1.8%） | 3.41 → 3.24（−5.1%） |

- layout 多的是每個 fragment 建好時的 `ink::of_box`（每一行、每段文字、每個子盒子各合一次）：三輪都一致（合成的頁面上這一步最快的一輪也比之前最慢的一輪慢）。
- paint 的程式這一步沒有改（交叉檢查只在 debug build），少的不是這一步的工作；合成的 10000 段上三輪都少 0.3 到 1 ms，比同一個 build 的三次之間的差距大，可能是程式碼或記憶體的排列，沒有追。

Speedometer（`bench.py speedometer --against 7d8cdb9e --sample`：第 1 段之前的 `main` 對這一步的工作目錄，輪流各三次，每次 10 個 iteration，取樣 renderer main thread 在 runner 計時區間裡的 cycle 和指令，每一百萬個一個樣本；各 suite 取三次的中位數）：

- 整套持平：cycle 34949 → 35022（+0.2%），指令 83712 → 83698（0.0%）。
- 指令數的變化超出兩邊各自三次範圍的：大部分 suite 多 0.3% 到 1.7%（ink 的成本；NewsSite 兩個最多）；三個變得多：
  - Editor-TipTap +9.9%（cycle +3.9%）：多的幾乎都在 `InlineContent::fragments_sharing`（指令樣本 31 → 299），每段文字逐 glyph 讀 ink 的迴圈 inline 在裡面：編輯時重排的每一行都重讀一次。
  - React-Stockcharts-SVG +2.2%（cycle +3.0%）：`svg_node_ink` 每次重排都重算每個 path 的範圍（`Path::bounds`，含控制點，和 paint 的 `visual_rect` 一樣；layout 存的 `bbox` 是緊的範圍，單換 ink 會比 paint 記錄的小）。paint 沿用記錄過的 item，這一步幾乎不算。
  - Perf-Dashboard −8.1%、Charts-chartjs −5.0%：canvas 的 `measureText` 改查同一份 glyph 的範圍，原本每次從字型讀外框的工作（`raster::ink::ink_bounds`、skrifa 的 `load_simple`、`FontRef::table_data`）沒有了。
- 照函式加總（cycle 樣本，各 suite 的中位數相加）：ink 多了約 210 個，約整套 cycle 的 0.6%、每個 iteration 4 ms 上下：文字約 117（`fragments_sharing` +98、`GlyphInk::strike` +19），盒子約 93（`of_box` +38、`Path::bounds` 和它的迭代 +38、`svg_node_ink` +17）；`measureText` 少了約 140 個（約 3 ms）。第 3 段的粗略實驗量到的收益上限是 21.5 ms。

整個階段的檢查：`cargo fmt --check`、`cargo test --workspace`（6668 個通過、1 個 ignored；交叉檢查開著，沒有觸發）、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的七項：通過。改到的 crate 的測試：`layout` 72 + 542、`paint` 10 + 324（lib + 整合測試）。

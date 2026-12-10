# RFC 0181 的進度：paint 只記錄看得到的範圍（cull rect）

開始日期：2026-12-09。
完成日期：2026-12-10（Linux x86-64，Fedora 45，AMD Ryzen AI 9 HX 370；`rust-toolchain.toml` 釘的 toolchain）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 文字真正的 ink 範圍 | ✅ | 2026-12-09 |
| 2. 盒子的 ink 範圍存在 fragment 上 | ✅ | 2026-12-09 |
| 3. 照不重新 paint 就不會動的 clip 裁 | ✅ | 2026-12-10 |
| 4a. 找 stacked 的盒子只走通往它們的路 | ✅ | 2026-12-10 |
| 4b. 使用者捲得動的容器和主 frame 的 viewport：往外擴、捲得夠遠才重新 paint | ✅（compositor 那一側的第 3 條拿掉，README 的第 20 條） | 2026-12-10 |
| 4c. 一個 block 裡跳過記錄範圍外的行 | ✅ | 2026-12-10 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| **量測** | |
| Speedometer 上每個 iteration 新記錄的 item：開始時 21585，做完 9193（沒有 PGO 的 Chromium 7483）；TodoMVC 的十二個和 Editor-TipTap 和 Chromium 差不多，NewsSite 兩個比它少 | 暫時的計數寫成 trace 的 mark，`python3 scripts/bench.py speedometer --trace --browser machopo`（第 3 段、4c 和「整份做完時」） |
| Speedometer 的時間和取樣：paint 的 cycle 樣本少約四成；各段分開量的時間合起來，幾何平均約 −3% | `python3 scripts/bench.py speedometer --against <之前的 commit>`，取樣加 `--sample`（各段和「整份做完時」） |
| 長的頁面上記錄的 item 和分 layer 不跟著文件的長度走（很多段落、同一段裡很多行）；還跟著長度的是記錄那一步每個子盒子、每一行判斷一次，Chrome 也是 | 重跑 `details.md` 的「長的頁面」（4b、4c 和「整份做完時」） |
| layout 多的：每一行都重新斷行時，第 1 段 6% 到 11%、第 2 段 2% 到 3%；Speedometer 上 ink 約是整套 cycle 的 0.6%，4c 每一行的範圍再多約 0.07% | `perf` profile，每個 frame 改寬度的頁面（第 1、2 段）；Speedometer 的 `--sample`（第 2 段、4c） |
| **`text`** | |
| glyph 的範圍每個 strike 量一次、到上限整份清掉，跨 layout 留著 | `cargo test -p text ink::`；`cargo test -p layout --test it text_ink::` |
| **`layout`** | |
| 文字 fragment 的 ink 是沒被 `text-overflow` 藏起來的 glyph（各在自己的字型、合成的粗斜體）加上文字的框，從 fragment 自己的位置算；省略號和 hyphen 也有 | `cargo test -p layout --test it text_ink::`、`text_overflow::a_cut_runs_ink_is_what_it_shows`；`cargo test -p layout --lib each_glyph_is_measured_where_it_is` |
| SVG 文字的 ink 是每個 glyph 照它的角度轉過、加上 cell | `cargo test -p layout --test it svg::svg_text_runs_ink_is_their_glyphs_turned` |
| 盒子的 ink 是它和它裡面不是 stacked 的子孫畫到的範圍：border box、陰影、outline、行（文字、裝飾線、陰影、選取、行尾的那一格）、行內盒子、SVG 和被替換元素的內容，裁內容的裁到 border box，套上 filter | `cargo test -p layout --test it ink::` |
| 每一行在 block 方向的範圍（`LineFragment` 的 `ink_top`、`ink_bottom`）是行框、行上畫的（文字和它的陰影、裝飾線、行內盒子、行尾那一格）和跟著這一行畫的 atomic inline 的 ink；stacked 的、被 `text-overflow` 藏起來的 atomic inline 和 line clamp 藏起來的行上的不算 | `cargo test -p layout --test it ink::` |
| 盒子是不是 stacked、是不是 stacking context、底下有沒有 stacked 的盒子存在 fragment 上，和 style 一致；stacking context 的子清單只走進通往 stacked 盒子的路，找到的盒子、順序和 `z-index` 和照 style 走全部的一樣 | `cargo test -p layout --test it stacking::`；`cargo test -p paint --test it stacking:: hit_test::`；debug build 的交叉檢查（整套測試、`test.py reftest`、`test.py wpt`） |
| box tree 的每個 box 有自己的編號，box 還在時它的 fragment 都帶著同一個 | `cargo test -p layout --test it update::boxes_keep_their_numbers`；測試的 `Page::check` 每次檢查 |
| **`paint`** | |
| paint 的文字 item 的範圍是放好的 ink（HTML、SVG 的填色和描邊）；可見的判斷用它（glyph 斜出 text box 的部分也遮住） | `cargo test -p paint --test it artifact::a_runs_visual_rect_is_its_ink svg::svg_text_items_cover_their_ink intersection::what_covers_a_target raster_invalidation::` |
| paint 記錄的每個 item 都在它的盒子的 ink 範圍裡（對齊 device pixel 多出的 3 個 device pixel 以內） | `cargo test -p paint --test it ink::`；debug build 的交叉檢查，整套測試、`test.py reftest`、`test.py wpt` |
| 被使用者捲不動的容器裁掉的盒子不記錄 | `cargo test -p paint --test it cull:: paint_controller::`；Speedometer 的 trace 上每次 paint 新記錄的 item 數 |
| 整塊沿用 stacking context 時，只算狀態的 node 或它們的祖先和上一次 paint 不同的 cull rect；紀錄跟著整塊沿用的 stacking context 搬 | `cargo test -p paint --test it paint_controller::`；Speedometer 的 `--sample` 上整塊沿用時比 cull rect 的樣本 |
| paint 只記錄成為 layer 的捲動容器和 frame 的 viewport 附近的範圍：scrollport 往外擴 4000 px（照縮放換到容器的空間，兩個軸各一半、用不完的給另一個，每邊至少 1024 px、至多能捲的範圍），小的容器和跨 process 的子 frame 的小 viewport 只擴 1024 px；容器在外面的記錄之外時裡面全部不記錄 | `cargo test -p paint --test it cull::` |
| 記錄的範圍留到捲得夠遠才換（離上次換的地方 512 px 以上、往那邊還有沒記錄的；新的超出舊的 512 px 以上或碰到內容的邊緣），使用者捲不動的捲了就換；容器的範圍變了、不再是 layer、viewport 沒了，也算換了 | `cargo test -p paint --test it cull::` |
| 記錄換了只重走用到它的 stacking context，其他的整塊沿用；結果和全部重畫一樣 | `cargo test -p paint --test it paint_controller::the_viewports_record_moving_walks_what_it_cuts paint_controller::a_containers_record_moving_walks_only_what_it_cuts` |
| paint 照盒子 contents 的 cull rect 跳過外面的行：它們沒有 item 和 hit test 的對象，跨在邊上的、陰影伸進來的有，outline 也一樣；行上畫的 item 在那一行的範圍裡 | `cargo test -p paint --test it cull:: ink::`；debug build 的交叉檢查（整套測試、`test.py reftest`、`test.py wpt`） |
| 記錄的範圍移動時，跳過了行的盒子兩次都畫的行照搬，只畫新進來的；結果和全部重畫一樣 | `cargo test -p paint --test it paint_controller::a_records_move_paints paint_controller::a_containers_record_moving_paints_the_lines_right_in_it` |
| raster invalidation 照 item 的 id（元素、種類、畫它的 layout box、第幾行的第幾段、同一個 chunk 裡的第幾個）在整個 layer 裡對：記錄移動、前面的盒子或行被裁掉、有自己狀態的盒子不見時，只有出現、消失和變了的重新 raster；id 在 layer 裡不重複 | `cargo test -p paint --test it raster_invalidation:: paint_controller::` |
| **`renderer`、`shell`** | |
| compositor 照第一個 item 認 layer：前面有 layer 出現或消失時，後面的保有 id、沿用 display list；第一個 item 換了的照位置對上 | `cargo test -p renderer --lib compositing::` |
| 記錄沒換的 frame 沿用上一次的 paint，換了才重新 paint | `cargo test -p renderer --lib what_the_compositor_scrolls_is_painted_again_once_scrolled_far_enough` |
| script 捲這種容器之後畫面、hit test 正確 | `cargo test -p shell --test it documents::what_script_scrolls_into_a_clip_is_drawn wheel::a_listener_script_scrolls_into_a_clip_waits_the_wheel`；`python3 scripts/test.py wpt css/css-overflow/ css/css-position/ css/css-transforms/ css/cssom-view/`（debug build 的交叉檢查開著） |
| compositor 一次捲到記錄的範圍外之後，那裡重新 paint、畫得出來，wheel listener 的區域跟著有 | `python3 scripts/test.py scenarios long-page` |
| canvas 的 `measureText` 查同一份 glyph 的範圍，結果不變 | `cargo test -p shell --test it canvas::text_is_measured`；`python3 scripts/test.py wpt html/canvas/element/text` |

## 做過的檢查

照做的順序，一段一節：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；找到的 bug；不穩定的測試；跑過的檢查和測試數字；最後是「整份做完時」。mutation test 的 spec（`mutants-1.toml`、`mutants-2.toml`、`mutants-3.toml`、`mutants-4a.toml`、`mutants-4b.toml`、`mutants-4c.toml`）在 git 的歷史裡（`a5d2baf9` 和它之前），結果記在各節。這份文件裡這份 RFC 自己的 commit 編號是 merge 前 rebase 到 `main`（`dbae6a50`）之後的；量的時候是 rebase 之前、內容相同的 commit。沒有在視窗裡手動確認：看得到的只有 compositor 捲到記錄的範圍外時，那一段等 main thread 重新 paint 才畫出來，由情境 `long-page` 守（視窗裡也跑了，「整份做完時」）。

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

### 3（2026-12-09 到 2026-12-10，Linux x86-64，Fedora 45，AMD Ryzen AI 9 HX 370）

做了什麼：

- `paint` 的 `cull_rect` 模組：
  - `CullRects` 照 pre-paint 的 property tree 算每個狀態的 cull rect，這次 paint 第一次問時算、記著。從狀態的 clip 往外，每個 clip 映射到狀態的空間取交集。
  - 往外遇到 compositor 會移動的 transform（成為 layer 的捲動容器的捲動位移、它移動的 sticky、主 frame 的 fixed）、不可逆的 transform、會移動像素的 filter 的 output clip 時，從那裡往外的 clip 不裁。
  - `judge` 拿盒子的 ink（移到它的位置、四邊放寬 3 個 device pixel）和它的狀態的 cull rect 比，不相交就裁掉。自己有會移動像素的 filter 的盒子在 filter 外面判斷，它的 ink 已經含 filter 的範圍。
- paint 的五趟裡，被裁掉的盒子和它裡面的都不畫：行、float、子盒子、outline、caret。stacked 的照樣在 stacking context 的清單裡另外判斷（第 9 條）。
- 沿用：
  - 被裁掉的盒子在 `PaintCache` 記成 `culled`，下次不從那裡拿 item；盒子的紀錄記著是所在的 stacking context 哪一次走訪記的。
  - 判斷盒子時用到的狀態和 cull rect 照 paint 的順序記成一條（`Previous::judged`），stacking context 記自己和裡面的那一段（`Subsequence::judged`），整塊沿用前比那一段、照搬到這次的那一條（第 11、13 條）。
  - paint 開始時拿這次和上一次 paint 的 property tree 逐個 node 比 cull rect 讀的值（`cull_rect::CullInputs`、`Changes`），一趟標出自己或祖先變了的 node；紀錄的狀態的三個 node 都沒被標到的不算，其他的算出來比。
- compositor 照 layer 的第一個 item 的元素和種類認 layer，對不上的照它在同一個容器的 layer 裡排第幾，對上一次沒被認走的；document 自己的 layer 一直是第一個（第 14 條）。
- debug build 的交叉檢查（hit test 的對象）照同樣的判斷裁。`PaintController::culled_for_testing` 給測試數這次 paint 裁掉了幾個盒子，`rechecked_for_testing` 數整塊沿用時算出來比的 cull rect。

做到一半改的設計（README 的第 3 段和第 11 條已改）：

- 整塊沿用的條件改了兩次：
  - README 原本寫記 stacking context 自己的 cull rect：`overflow: hidden` 的容器在 stacking context 裡被 script 捲動時，stacking context 的 cull rect 不變、會少畫，改成照狀態記。
  - 接著是「只記有盒子被跳過的狀態，現在的包在記下的裡面才沿用」。寫測試時（現在的 `paint_controller::scrolling_a_box_out_of_a_clip_walks_its_stacking_context_again`）debug build 的 `assert_recorded` 失敗：沒跳過東西的 stacking context 什麼都不記，容器捲動之後整塊沿用，留下現在整個在 clip 外的盒子的 item 和 hit test 的對象，和重畫的不同。
  - 列了選項（照 Blink 平常沿用整個畫完的、檢查時一律重走；放寬檢查；判斷用到的每個狀態都記、一樣才沿用），2026-12-09 使用者選了最後一個。
- 整塊沿用時怎麼比、compositor 怎麼認 layer（第 13、14 條，README 的第 3 段第 3、4 條已改）：做完之後量 Speedometer（下面的「取樣」）找到兩件事。
  - 原本每個 stacking context 記自己的紀錄，整塊沿用時照記下的 `nested` 一層一層到 `subsequences` 裡找、每一筆查這次 paint 的 cull rect：每次 paint 整頁比一次，Complex-DOM 約 2.5 ms／iteration，比出來全部一樣。
  - 裁掉一個元素讓它的 layer 不見時，compositor 照序號認的 layer 錯開，內容沒變的也重建。
  - 列了選項（Blink 的 `CullRectUpdater`、在寫 node 的地方記下改變、比 tree；照第一個 item 認、照 Blink 的 `LayerizeGroup` 把 layer 併回去），2026-12-10 使用者選了比 tree 和照第一個 item 認，併 layer 之後另開 RFC。

新的測試：

- `paint` 的 `cull` 的 11 個：
  - clip 外的盒子不記（item 和 hit test 的對象），四邊各差一點的盒子和空的 clip；
  - 放寬的像素照 device pixel 算；
  - 被裁掉的盒子裡什麼都不畫（文字、outline、子盒子、float；被裁掉的 float、stacking context、atomic inline、flex item 裡的），裡面的 float 也不找；
  - clip 外的盒子裡 stacked 的照它畫的地方判斷；被拉進 clip 的 float 算進父盒子的 ink，父盒子不裁；
  - 經過 transform 映射（平移、兩層、平移之後 scale、旋轉後伸進 clip 的）；
  - filter（會移動像素的外面的 clip 不裁、裡面的照裁，只改顏色的照裁，自己有 filter 的照 ink 判斷）；
  - compositor 捲的不裁，compositor 移動的 sticky 不照外面的 clip 裁；
  - 使用者捲不動的子 frame 照它的 viewport 裁；
  - 被裁掉的盒子的 caret 不畫（Blink 也是：`BoxFragmentPainter::PaintInternal` 在 `PaintCaretsIfNeeded` 之前回去）。
- `paint_controller` 的 7 個：
  - script 把盒子捲出 clip 時重走所在的 stacking context，捲回來時重畫它；
  - 捲動的容器裡的 stacking context 讓外面的重走，旁邊的整塊沿用；
  - 被裁掉的盒子裡的盒子再露出來時重畫；
  - 捲 clip 時每個 frame 走多少（下面的量測）；
  - 整塊沿用時只算 node 變了的 cull rect：只改顏色時一個都不算，捲一個 clip 時不算另一個 clip 裡的；
  - 三棵樹各一例，狀態的 node 沒變、祖先變了的照算（script 捲動的盒子裡的 transform、縮小的盒子裡的 clip、filter 變成會移動像素時裡面的 opacity），和 compositor 開始捲的容器裡的，每一例裁掉的盒子都和之前不同；
  - 整塊沿用的 stacking context 的紀錄跟著它搬：前面多了一筆之後，捲它的 clip 時找得到。
- `renderer` 的 `compositing` 的 2 個：
  - 兩個捲動容器中間的盒子藏起來、它的 layer 不見時，後面的 layer 還是同一個、沿用 display list；那個 layer 的第一個盒子也藏起來時，照位置對上同一個 layer，只重新 raster 換掉的那個 chunk；
  - 最前面多一個捲動容器時，document 的 layer（變成空的）還是同一個，第一個 item 沒見過的 layer 不搶走後面照第一個 item 對上的。
- `shell` 的 2 個（整個 renderer）：
  - `documents::what_script_scrolls_into_a_clip_is_drawn`：一個 frame 畫過之後，script 把被裁掉的盒子捲進 `overflow: hidden` 的盒子和 `scrolling=no` 的子 frame（`file:` 的子 frame 是別的 origin，用 `postMessage` 請它自己捲），畫面上有它、捲出去的沒有留著。
  - `wheel::a_listener_script_scrolls_into_a_clip_waits_the_wheel`：有 blocking `wheel` listener 的元素被裁掉之後，script 把它捲進 clip，滾輪在它上面時等 main thread（給 compositor 的區域從 paint 記錄的對象來）。
- WPT 清單加 7 個（照清單跑都通過）：`css/css-overflow/clipped-scroller-add-content.html`、`document-element-overflow-hidden-scroll.html`、`css/css-position/containing-block-change-scrollframe.html`、`position-absolute-under-non-containing-stacking-context.html`、`sticky/position-sticky-escape-scroller-001.html`、`003`、`css/css-transforms/transform-containing-block-and-scrolling-area-for-fixed.html`。
  - 找的方法：這幾個目錄裡用 script 捲 `overflow: hidden`（或 `clip`）的盒子的 reftest，清單沒有的 9 個用 `--all` 試。
  - 沒加的兩個：`css/css-overflow/single-axis-overflow-scroll-to-clip.html` 失敗，`overflow-y` 換成 `clip` 之後那個軸的捲動位移沒有歸零，畫的位置就錯了，和裁切無關；`css/css-position/fixed-z-index-blend.html` 通過，但它測 `mix-blend-mode`，machopo 沒有，通過只是剛好。

mutation test（`mutants-3.toml`，62 條，全部抓到；失敗的測試很多時照模組數）。第一次跑是 39 條；改了整塊沿用時的比法和 compositor 認 layer 的方法之後（第 13、14 條），拿掉「裡面的 stacking context 不比」（遞迴的比法沒有了，stacking context 的那一段本來就含裡面的），加 26 條，整份重跑：

| 弄壞了什麼 | 哪個測試失敗 |
| --- | --- |
| 成為 layer 的捲動容器裡的內容也裁 | 7 個：`cull::` 2 個、`hit_test::` 2 個、`paint_controller::` 2 個、`layerize::` 1 個 |
| compositor 移動的 sticky 盒子照外面的 clip 裁 | `cull::a_sticky_box_the_compositor_moves_is_not_culled_by_clips_around_it` |
| compositor 移動的 transform 外面的 clip 照樣裁 | 8 個：`cull::` 3 個、`hit_test::` 2 個、`paint_controller::` 2 個、`layerize::` 1 個 |
| 中間的 transform 不合起來（只用最近的一個） | `cull::the_cull_rect_is_mapped_through_transforms`、`layerize::remote_frame_irregular_clips_set_ask_and_clean_rotation_stays_fast` |
| 中間的 transform 合的順序反了 | `cull::the_cull_rect_is_mapped_through_transforms` |
| 只改顏色的 filter 也讓外面的 clip 不裁 | `cull::filters_that_move_pixels`、`paint_controller::a_cull_rect_under_a_changed_node_is_worked_out_again` |
| 會移動像素的 filter 裡面的 clip 也不裁 | `cull::filters_that_move_pixels` |
| 會移動像素的 filter 底下照樣裁（不記它的 output clip） | `cull::filters_that_move_pixels`、`paint_controller::a_cull_rect_under_a_changed_node_is_worked_out_again` |
| 過了 filter 的 output clip，外面的 clip 照樣裁 | 同上 |
| 自己有會移動像素的 filter 的盒子在 filter 底下判斷 | `cull::filters_that_move_pixels` |
| 不放寬對齊 device pixel 的那幾個像素 | 7 個：`cull::` 5 個、`paint_controller::` 2 個 |
| 放寬的 3 個 device pixel 當成 CSS px（不除以 device scale factor） | `cull::the_slack_for_snapping_is_in_device_pixels` |
| 空的 cull rect 不裁 | `cull::a_box_is_culled_on_each_side_of_the_clip` |
| 剛好碰到 clip 左邊的盒子不裁 | 同上 |
| 剛好碰到 clip 右邊的盒子不裁 | 同上 |
| 剛好碰到 clip 上邊的盒子不裁 | 同上 |
| 剛好碰到 clip 下邊的盒子不裁 | 同上 |
| 被裁掉的盒子照畫 | 22 個：`cull::` 11 個、`paint_controller::` 8 個、`intersection::` 2 個、`layerize::` 1 個 |
| stacking context 不知道它裁過盒子 | `cull::nothing_in_a_culled_box_is_painted` |
| 裁掉的盒子不計數 | 10 個：`paint_controller::` 7 個、`cull::` 3 個 |
| 被裁掉的盒子記成有畫 | 6 個：`paint_controller::` 4 個、`cull::` 2 個 |
| 被裁掉的 stacking context 照畫裡面的 | `cull::nothing_in_a_culled_box_is_painted`、`paint_controller::what_scrolling_a_clip_walks` |
| 被裁掉的 float 照畫後面幾趟 | `cull::nothing_in_a_culled_box_is_painted` |
| 被裁掉的盒子裡照樣找 float | 同上 |
| 被裁掉的盒子的行照畫 | 4 個：`cull::` 2 個、`paint_controller::` 2 個 |
| 被裁掉的盒子的 outline 照畫 | `cull::nothing_in_a_culled_box_is_painted`、`paint_controller::a_box_in_a_culled_box_shown_again_is_painted_anew`、`paint_controller::an_out_of_flow_box_paints_under_its_parents_effect_again` |
| 被裁掉的 flex item 裡照樣找 float | `cull::nothing_in_a_culled_box_is_painted` |
| 被裁掉的 atomic inline 照畫各趟 | 同上 |
| 不記狀態的 cull rect | 7 個：`paint_controller::` 7 個 |
| 只比有沒有 cull rect | 同上 |
| 不管 cull rect 都整塊沿用 | 同上 |
| 和別的 stacking context 那一段的最後一筆同一個狀態的不記 | `paint_controller::what_scrolling_a_clip_walks` |
| stacking context 的那一段從整次 paint 的開頭算起 | `paint_controller::a_stacking_context_in_a_scrolled_box_walks_those_around_it_again`、`paint_controller::a_stacking_context_taken_whole_works_out_only_changed_cull_rects`、`paint_controller::what_scrolling_a_clip_walks` |
| 整塊沿用的 stacking context 的紀錄不搬到這次的那一條 | `paint_controller::a_stacking_context_taken_whole_works_out_only_changed_cull_rects`、`paint_controller::the_cull_rects_of_a_stacking_context_taken_whole_move_with_it` |
| 整塊沿用的 stacking context 的那一段不跟著移 | `paint_controller::the_cull_rects_of_a_stacking_context_taken_whole_move_with_it` |
| 上次被裁掉的盒子從上次拿 item | `paint_controller::a_box_in_a_culled_box_shown_again_is_painted_anew`、`paint_controller::a_cull_rect_under_a_changed_node_is_worked_out_again`、`paint_controller::scrolling_a_box_out_of_a_clip_walks_its_stacking_context_again` |
| 盒子的紀錄比所在的 stacking context 最近一次走訪舊也拿 | `paint_controller::a_box_in_a_culled_box_shown_again_is_painted_anew` |
| 每一筆都算出來比 | `paint_controller::a_stacking_context_taken_whole_works_out_only_changed_cull_rects` |
| 算出來比的不計數 | `paint_controller::a_cull_rect_under_a_changed_node_is_worked_out_again`、`paint_controller::a_stacking_context_taken_whole_works_out_only_changed_cull_rects` |
| 不和上一次 paint 的 node 比（全部當成變了） | `paint_controller::a_stacking_context_taken_whole_works_out_only_changed_cull_rects` |
| 不留這次 paint 的 node 給下一次比 | 同上 |
| node 自己變了當成沒變（只有新的 node 算變了） | 7 個：`paint_controller::` 7 個 |
| 祖先變了的 node 當成沒變 | `paint_controller::a_cull_rect_under_a_changed_node_is_worked_out_again` |
| transform node 不跟著 parent | 同上 |
| clip node 不跟著 parent | 同上 |
| effect node 不跟著 parent | 同上 |
| 不看狀態的 transform node | 7 個：`paint_controller::` 7 個 |
| 不看狀態的 clip node | `paint_controller::a_cull_rect_under_a_changed_node_is_worked_out_again` |
| 不看狀態的 effect node | 同上 |
| 不比 transform 的矩陣 | 7 個：`paint_controller::` 7 個 |
| 不比 compositor 會不會移動 transform | `paint_controller::a_cull_rect_under_a_changed_node_is_worked_out_again` |
| 不比 clip 的矩形 | 同上 |
| 不比 filter 會不會移動像素 | 同上 |
| compositor 照位置認 layer（原本的做法） | `compositing::tests::a_layer_is_known_by_what_it_starts_with`、`compositing::tests::a_new_layer_takes_none_another_starts_with` |
| document 的 layer 也照第一個 item 認 | `compositing::tests::a_new_layer_takes_none_another_starts_with` |
| 第一個 item 換了的 layer 當成新的 | `compositing::tests::a_layer_is_known_by_what_it_starts_with` |
| 第一個 item 換了的 layer 先照位置拿，不等照第一個 item 的對完 | `compositing::tests::a_new_layer_takes_none_another_starts_with` |
| 交叉檢查（hit test 的對象）不照 paint 裁 | 22 個：`cull::` 11 個、`paint_controller::` 8 個、`intersection::` 2 個、`layerize::` 1 個 |
| 交叉檢查走進被裁掉的 stacking context | 8 個：`cull::` 5 個、`paint_controller::` 2 個、`intersection::` 1 個 |
| 交叉檢查要被裁掉的盒子的行 | `cull::nothing_in_a_culled_box_is_painted` |
| 交叉檢查要被裁掉的盒子的 border box | 19 個：`cull::` 10 個、`paint_controller::` 7 個、`intersection::` 1 個、`layerize::` 1 個 |
| 交叉檢查要被裁掉的 float | `cull::nothing_in_a_culled_box_is_painted` |

第一次跑時沒抓到的兩條，和補的一條：

- 「filter 的 output clip 不在盒子的 clip 上時整個不裁」（`cull_rect` 最後的 `outputs.is_empty()`）：
  - 測試裡那一例（filter 裡、containing block 照說在 filter 外面的 `position: absolute` 盒子）其實在 filter 的 output clip 底下判斷。filter 是它裡面定位的盒子（含 fixed）的 containing block，所以 output clip 一定在盒子的 clip 上，這個判斷走不到。
  - 測試的那一例拿掉。判斷留著，因為不裁是安全的那一邊，程式的註解寫明。spec 拿掉這一條，記進 `docs/test-gaps.md` 的等價的 mutation。
- 「被裁掉的 float 照畫後面幾趟」：測試裡 float 的父盒子沒有高度，ink 只有 float 的，父盒子自己被裁掉，float 根本沒被判斷到。float 裡原本是文字，先改成子盒子，還是沒抓到，才找到這個原因。最後給父盒子 10 px 的高度；照畫的話，子盒子也被判斷、裁掉的數目多一。
- 補的「會移動像素的 filter 裡面的 clip 也不裁」：寫這份紀錄時重讀測試的說明，發現 README 寫 filter 裡面的 clip 照樣裁，但測試沒有這一例。加了 `clipped_in_blur` 和這一條 mutant，抓到。

`shell` 的兩個測試另外拿三條 mutant（不記狀態的 cull rect、不管 cull rect 都整塊沿用、上次被裁掉的盒子從上次拿 item）只跑它們：都抓到；改了比法之後重跑，也都抓到。

等價、沒放進 spec 的 mutation（記進 `docs/test-gaps.md`）：

- 只省工：
  - `CullRects::of` 對不在任何 clip 底下的狀態直接回 `None`，每個狀態算過的記著；
  - `unmap` 的平移捷徑；
  - `cull_rect` 不再裁、又沒有要找的 output clip 時提早停；
  - `judged_state` 沒有 filter 時提早回去；
  - `keep` 跳過不在 clip 底下的狀態，和跟同一個 stacking context 那一段的上一筆一樣的；
  - hit test 的走訪在 flex 和 grid 的 item、atomic inline 整個被裁掉時不往裡面走（`whole_culled`；拿掉時每一趟各自判斷，結果一樣），和 `Walker::culled` 跳過 `LayoutView`（在根的 clip 底下，本來就不裁）。
- 結果一樣：
  - `moved_by_compositor` 不把主 frame 的 fixed 盒子的 transform 當成 compositor 會動的：fixed 盒子的狀態在根的 clip 底下，本來就不裁；它裡面的 clip 在它的 transform 底下，往外映射時碰不到它。
  - 映射不過去時不是停下、而是跳過那一個 clip 繼續往外：之後的每一個都要經過同一個不可逆的矩陣，乘起來還是不可逆，也都映射不過去。
  - `judged_state` 的 `reach() > 0.0` 改成 `>= 0.0`（自己只改顏色的盒子也在 filter 外面判斷）：cull rect 只看會移動像素的 filter 的 output clip，兩邊算出來一樣。
  - `cull_rect` 最後的 `outputs.is_empty()`：上面的第一條。
  - `take_subsequence` 在上一次 paint 的紀錄裡找不到它的那一段時不沿用（`previous.judged.get`）：走不到，那一段是它在上一次 paint 的位置（那次重走時記下，整塊沿用時連同裡面的跟著搬）。
  - `cull_rect::changed` 的 parent 還沒標到時當成變了、`Changes::touch` 的 node 不在這次的 tree 裡時當成變了（兩個 `unwrap_or(true)`）：走不到，pre-paint 給 node 的位置在 parent 之後，整塊沿用的 stacking context 的狀態的 node 都還在。
  - `CullInputs` 比 clip 在哪個 transform 的空間、filter 的 output clip 是哪一個：只有它們變了的情況碰不到（clip 裁的都在它的盒子的 transform 底下，盒子換了 transform 時裡面的 node 也被標到；output clip 也是 filter 裡面的 clip 鏈經過的）。
- compositor 的 `layer_keys` 的 `ordinal`（同一個容器裡第一個 item 一樣的 layer 照順序分開）：拿掉時只多 raster（後面的蓋過前面的紀錄，下一次前面的拿到後面的），id 照樣不重複；要同一個元素的同一種 item 開始同一個容器的兩個 layer，測試沒有這樣的頁面。記進 `docs/test-gaps.md` 的「等價、不用處理的 mutation」（只會變慢的那幾項）。

WPT、reftest 和情境：

- `test.py wpt` 用 debug build（交叉檢查開著）跑清單裡的 `css/css-overflow`、`cssom-view`、`css-position`、`css-transforms`、`filter-effects`、`css-masking`、`css-contain`，18723 個結果；改了整塊沿用時的比法和 compositor 認 layer 的方法之後重跑，結果一樣。
  - 不符預期的 3 個都是第 2 段記過的：`css/css-contain/contain-paint-clip-002` 意外通過，`css/filter-effects/drop-shadow-clipped-001`、`will-change-blur-filter-under-clip` 失敗。
  - 交叉檢查沒有觸發。已知不穩定的 `css/cssom-view/scroll-behavior-smooth-navigation.html` 這次是預期裡列著的另一個結果。
- machopo 自己的 reftest 168 個全部通過，交叉檢查沒有觸發；改了比法和認 layer 的方法之後重跑也是。
- 情境（`test.py scenarios`，debug build；選取、caret、編輯、捲動這些 WPT 少碰到的狀態）117 次全部通過，交叉檢查沒有觸發；重跑也是。

量測（`paint_controller::what_scrolling_a_clip_walks`：script 每個 frame 捲一次，連續三個 frame；頁面上 clip 之外另有 20 段 `<p>` 和旁邊一個 stacking context）：

| 頁面 | 每個 frame 走過的盒子 | 整塊沿用的 stacking context | 裁掉的盒子 |
| --- | ---: | ---: | ---: |
| 跑馬燈（比容器寬的一條，每個 frame 移 1 px，沒有盒子整個出去） | 24 | 1 | 0 |
| 輪播（10 張和容器一樣寬的投影片，每個 frame 移一張） | 32 | 1 | 7 |
| 輪播，每張投影片是 stacking context | 32 | 1 | 7 |

- 三種都重走 clip 所在的 stacking context（這裡是根）的每個盒子，盒子照舊從上次拿 item；旁邊的 stacking context 整塊沿用。
- 輪播裁掉的 7 張是看得到的那張和兩邊各一張（在放寬的像素裡）以外的。每張投影片是 stacking context 時，它們判斷了 clip 裡的狀態，所以也重走；Blink 整塊沿用整個看得到的（`kFullyPainted`），只重畫可能被裁的。

Speedometer（使用者同意之後量）。每次 paint 記錄多少，和動機那張表同一套：暫時的計數寫成 trace 的 mark，量完還原；`bench.py speedometer --trace --browser machopo`，20 個 suite 各 10 個 iteration，計時區間裡每個 iteration 的合計。之前是動機那次的 trace（`e0840126` 加計數，沒有裁），Chromium 也是那次的。兩邊都算計時區間裡的每一次 paint（動機那張表只算 item 多的），所以之前的數字和那張表差一點。

| suite（每個 iteration） | 新記錄的 item | Chromium | 走過的盒子 | 裁掉的盒子 |
| --- | ---: | ---: | ---: | ---: |
| Complex-DOM 的六個 | 679–775 → 69–76 | 52–64 | 783–989 → 100–126 | 293–479 |
| 其他的 TodoMVC 六個 | 374–770 → 57–74 | 58–68 | 478–1174 → 96–134 | 191–762 |
| NewsSite 兩個 | 2175–2194 → 2174–2201 | 1462–1507 | 2310–2371 → 2310–2367 | 0–2 |
| Editor-TipTap | 4009 → 4007 | 488 | 625 → 624 | 0 |
| Perf-Dashboard | 282 → 185 | 140 | 324 → 223 | 38 |
| 其他四個 | 不變 | | | 0–1 |
| 20 個合計 | 21585 → 14668 | 7483 | 16212 → 7318 | 4386 |

- TodoMVC 的十二個新記錄的 item 和 Chromium 差不多了：iframe 是 `scrolling="no"`，看不到的 todo 都裁掉。
- 沒有變的都在使用者捲得動的容器裡，第 4 段的事：NewsSite 的 `#page`（`overflow-x: hidden`，y 算成 `auto`）、TipTap 和 CodeMirror 的 `#editor`（`overflow: auto`）。
- Complex-DOM 的 artifact 裡每個 iteration 還有約 2480 個 item（之前約 3150；粗略的實驗約 790）。
  - iframe 的 viewport 外沒裁的只有使用者捲得動的容器裡的（和 compositor 會動的、會移動像素的 filter 底下的）。這幾頁上多出來的主要是外面那一大片 DOM 的 `.tree-area`（`overflow-y: scroll`），第 4 段的事。
  - ES6-Webpack 和 React 兩個（它們的 `.tree-area` 少了另外四個有的 `isolation: isolate`，不是 stacking context）每個 iteration 進到約 3710 個 stacking context 和定位的盒子，約 3375 個整塊沿用；實驗裡整塊沿用的約 676 個。
- trace 上的 paint 階段（pre-paint、記錄、分 layer、給 compositor 的區域）合計 48.0 → 42.4 ms／iteration。之前那次和這次中間還有第 1、2 段，各只錄一次，只當參考，時間看下面的比較。
  - 少的在 TodoMVC：不是 Complex-DOM 的六個各約少一半（例如 TodoMVC-Vue 2.0 → 1.1）；Complex-DOM 的四個少 0.4 到 0.6 ms，ES6-Webpack 和 React 兩個 3.7 → 3.7。
  - 粗略的實驗（裁掉 iframe 裡 900 px 以下的一切）是 28.0：差的在 NewsSite、TipTap 和 Complex-DOM 的 `.tree-area`，都在使用者捲得動的容器裡。

時間（`bench.py speedometer --against e37142b9`：第 2 段做完時的 commit 對這一步的工作目錄，輪流各三次，每次 10 個 iteration；各 suite 取三次的中位數）：

- 20 個 suite 合計 715.7 → 706.9 ms（−8.8），幾何平均 −1.6%。粗略的實驗（上限，連使用者捲得動的容器裡的也裁）是 −21.5 ms、−4.7%。
- 三次的範圍分得開的三個都變快：TodoMVC-WebComponents 17.2 → 16.0（−6.7%）、TodoMVC-Vue 19.7 → 18.5（−5.9%）、TodoMVC-Lit-Complex-DOM 18.2 → 16.9（−7.4%）。實驗裡 WebComponents 和 Vue 各少 1.6、1.7 ms。
- 其他的範圍都重疊：ES6-Webpack 和 React 兩個 Complex-DOM 是 −1.7%、−0.3%，和 trace 上一樣看不出變化；變慢最多的是 Editor-CodeMirror +3.1%（19.2 → 19.8，範圍 19.0–19.8 對 19.1–20.2）。
- 記憶體 −3.6% 到 +4.0%，沒有一致的方向。

取樣（同一次比較加 `--sample`，輪流各三次，每次 10 個 iteration，取樣 renderer main thread 在計時區間裡的 cycle 和指令，每一百萬個一個樣本；各 suite 取三次的中位數）：

- 整套：cycle 35101 → 34834（−0.8%），指令 83743 → 83215（−0.6%）。
- 照函式加總（cycle 樣本，各 suite 的中位數相加；一個樣本約 0.02 ms／iteration）：

| 部分 | 之前 → 之後 |
| --- | ---: |
| `FrameView::paint` | 2042 → 1804 |
| 其中記錄（`paint_with`） | 1163 → 1026 |
| 其中整塊沿用時比 cull rect（`judges_the_same`） | 0 → 123 |
| 其中 `stacking_children` | 96 → 93 |
| 分 layer 和給 compositor（`PaintArtifactCompositor::update`） | 510 → 438 |
| 其中重建 display list | 240 → 211 |
| pre-paint | 471 → 478 |

- 比 cull rect 的 123 個裡 121 個在 Complex-DOM 的六個（每個約 0.4 ms／iteration），約是記錄省下的一半。
  - 每次 paint，整塊沿用的 stacking context 連同裡面的每一個都比一次：Complex-DOM 每個 iteration 4605 次、4625 筆，Angular 和 React 一樣多。一次約 400 個 cycle：一半是遞迴時到 `subsequences` 的 map 裡找裡面的 stacking context（`judges_the_same` 自己 61 個），一半是查和算 cull rect（`CullRects::of` 59 個；每個 iteration 查約 5000 次、算 822 次）。
  - 成本跟著頁面裡 stacking context 和定位的盒子的數量走，不跟著改變的範圍走，什麼都沒動的 paint 也一樣。第 11 條估的「不超過重走時判斷的盒子數」只算了一個 stacking context，沒算到每次 paint 整頁都比。
  - 再暫時加計數錄 React 和 Angular 兩個（各 2 個 iteration，量完還原）：每次 paint 比 1500 到 1600 次，全部一樣。和上一次 paint 比，transform 和 clip node 每一步只變 0 到 3 個（加 todo 時另外多 101 個 effect node，刪掉時它們變空）；完成全部 todo 那一步一個都沒變。
  - 同一條路上原本就有的 `PaintCache::moved`（整塊沿用時把裡面的 stacking context 一個一個移到新的 paint，也是遞迴查 map）在這六個是 53 → 45 個。
- ES6-Webpack 和 React 兩個 Complex-DOM 重建的 display list 變多（`display_list` 11 → 25、10 → 30）。暫時把每次分 layer 的結果寫成 trace 的 mark（量完還原），React 每個 iteration 重建的 item 900 → 1716。
  - 它們的 `.tree-area`（不是 stacking context）的內容在 paint 的順序裡被不跟著它捲動的內容隔開，分成三個 layer。夾在第一、二個中間的一個元素（8 個 item）在前兩步整個在 clip 外，第三步（刪掉全部的 todo）才看得到。
  - 不裁時它照樣記錄，留著一個範圍是空的 layer。裁掉時它沒有 item、沒有 layer，兩邊的 `.tree-area` 的 layer 合成一個，後面的序號都少一；compositor 照（捲動容器、sticky、序號）認 layer，序號錯開之後內容沒變的 layer（536 個 item）也當成新的重建。第三步它出現時再錯開一次，每個 iteration 兩次。
- `stacking_children`（第 12 條）：96 → 93，`paint_with` 的 8.3% → 9.1%、整套 cycle 的 0.27%；ES6-Webpack 23、React 24（各約是它們 `paint_with` 的兩成）。

第 13、14 條做完之後再量（2026-12-10，同樣的三種量法，`e37142b9` 對工作目錄）。

時間（`--against e37142b9`）：

- 20 個 suite 合計 720.3 → 714.5 ms（−5.8），幾何平均 −1.4%（第一次做的是 −1.6%）。同一個 `e37142b9` 兩次量到 715.7、720.3 ms；這次比第一次做的多省的約 1.2 ms／iteration（只在 Complex-DOM 的六個），在這個差裡面，時間上看不出來。
- 三次的範圍分得開的三個都變快：TodoMVC-WebComponents 16.8 → 16.1（−3.9%）、TodoMVC-Angular-Complex-DOM 28.6 → 27.7（−3.1%）、TodoMVC-Vue 19.5 → 18.3（−6.2%）。
- 記憶體 −5.2% 到 +8.5%，沒有一致的方向。

取樣（`--against e37142b9 --sample`，cycle 樣本，各 suite 三次的中位數相加）：

| 部分 | 第一次做 | 現在 |
| --- | ---: | ---: |
| 整套 | 35101 → 34834 | 35525 → 35259 |
| `FrameView::paint` | 2042 → 1804 | 2066 → 1753 |
| 其中 Complex-DOM 的六個 | 888 → 825 | 888 → 763 |
| 記錄（`paint_with`） | 1163 → 1026 | 1192 → 963 |
| 其中整塊沿用時比 cull rect（`judges_the_same`） | 0 → 123 | 拿掉 |
| 其中 `PaintCache::moved` | 53 → 44 | 46 → 73 |
| 分 layer 和給 compositor（`PaintArtifactCompositor::update`） | 510 → 438 | 523 → 438 |
| 其中重建 display list | 240 → 211 | 222 → 183 |
| pre-paint | 471 → 478 | 472 → 475 |

- 整套分不出來：同一個 `e37142b9` 兩次差 424 個樣本，單一 suite 也差到上百（Charts-chartjs 2580、2703）；這一段改不到的 suite，前後的差每次跳幾十個。
- `FrameView::paint` 分得出來：每個 suite 都一樣或更好（ES6-Webpack +4 → −26、React +1 → −13），除了 NewsSite 兩個。NewsSite 的 paint 的指令比第 2 段多約 3%，第一次做和現在一樣：內容在使用者捲得動的 `#page` 裡，這一段沒有東西可裁，只多了判斷和記錄；cycle 的差在同一個版本自己三次的範圍裡（`e37142b9` 的 NewsSite-Next 是 154 到 169）。
- 比對的成本（第 13 條估計每次 paint 從約 150 µs 降到 25 µs）量到約 70 到 80 µs。Complex-DOM 的六個，三次的平均：
  - 第一次做的 `judges_the_same` 是 121 個 cycle 樣本、54 個指令樣本，大半在等記憶體。現在記錄比第一次做的再少 67 個樣本；paint 開始時比 tree（inline 在 `PaintController::paint` 裡）約 11 個 cycle 樣本、24 個指令樣本。
  - `moved` 的指令 29.0 → 30.7，cycle 44.7 → 75.0；整塊沿用時掃、搬紀錄的迴圈（inline 在 `stacking_context` 裡）cycle 多 25、指令多 7。原本的遞迴先讀過一次同一批 `subsequences` 的項目，`moved` 接著改它們時已經在 cache 裡；拿掉之後由 `moved` 付。這是從 cycle 和指令的差推的，沒有量 cache miss。
  - `moved` 也比第 2 段的（49.0 個 cycle、38.3 個指令樣本）多等：那時也沒有東西先讀；第 3 段給 `Subsequence` 加了 24 bytes（`walked`、`judged`），是不是原因沒有驗證。怎麼處理見 README 的第 15 條。

計數（暫時的計數寫成 trace 的 mark，量完還原；`bench.py speedometer --trace --browser machopo`，每個 iteration 的合計）：

- 整塊沿用時算出來比的 cull rect（`rechecked`）在 20 個 suite 都是 0：沒有一筆紀錄的狀態碰到比 tree 標出來的 node。
- Complex-DOM 每個 iteration 記約 4950 筆紀錄（三次 paint）；ES6-Webpack 和 React 每個 iteration 整塊沿用約 3375 個 stacking context，其他四個 162 個。
- React 每個 iteration 重建的 item 1716 → 665（估計約 640），ES6-Webpack 670；三次分 layer 合計 17 個 layer，重建 11 個、新的 2 個。
- 這兩個 suite 重建 display list 的指令仍約是第 2 段的 1.7 倍（React 23.7 → 40.0 個指令樣本，三次的平均），雖然重建的 item 比較少。推測是那個元素被裁掉和出現時，`.tree-area` 的 layer 合起來又拆開，內容變了，照哪種方式認都要重建（Blink 的 `LayerizeGroup` 把 layer 併回去才避得掉，「之後的可能」）；沒有驗證，要把每個 layer 的內容寫進 trace。兩個 suite 的 paint 整體仍比第 2 段少。

整個階段的檢查：`cargo fmt --check`、`cargo test --workspace`（6690 個通過、1 個 ignored；交叉檢查開著，沒有觸發）、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的七項：通過（改了比法和認 layer 的方法之後重跑；之前那次是 6685 個）。改到的 crate 的測試：`paint` 10 + 342（lib + 整合測試）、`renderer` 169（lib）、`shell` 113 + 14 + 944（lib、`machopo` 執行檔 + 整合測試）。

### 4a（2026-12-10，Linux x86-64，Fedora 45，AMD Ryzen AI 9 HX 370）

做了什麼：

- `layout` 的 `BoxFragment` 多三個 bit，建 fragment 時記下：
  - `stacked`、`stacking_context`：照 `ComputedStyle::is_stacked`、`is_stacking_context`；
  - `stacked_below`：它的子 fragment 和它放的 out-of-flow 盒子（`out_of_flow`）有 stacked 的、或底下有 stacked 的（`fragment::stacked_below`）。
  - 建 fragment 的三個地方都設：`BoxTree::fragment`，SVG 圖片的根和 view（`svg_image_fragment`）。
- `paint` 的 `stacking_children`（paint 和 hit test 共用）只走進不是 stacking context、`stacked_below` 的子盒子；子盒子的 style 只在它是 stacked 或底下有的時候讀（是不是 out-of-flow，收到的讀 `z-index`）。底下沒有的 stacking context 不走。
- paint 和 hit test 其他判斷 stacked 的地方（背景、float、行、outline 那幾趟），和 `layout` 的 ink（stacked 的子盒子不算進 parent），改讀 bit。清單已經照 `z-index` 排好，paint 和 hit test 用 `partition_point` 分出負的，不再各掃一次。
- debug build 的交叉檢查（`assert_stacking_children_as_walked`）：每次找子清單，照 style 走進每個不是 stacking context 的盒子再找一次，比對找到的盒子、順序、`z-index`、外面最近的元素，和走過的盒子的兩個 bit 和它的 style。
- `paint::stacking_children_walked_for_testing` 給測試看找到的盒子和走進了幾個盒子。

做到一半改的設計（README 的第 4a 段已改）：

- layout 合 `stacked_below` 原本照 paint 的走法：跳過掛在 containing block 底下的 out-of-flow 子盒子，stacking context 底下的不算。簡化成子 fragment 全部算，結果一樣：out-of-flow 盒子的父盒子是這個盒子或在它底下，它在那裡的位置已經讓那一路標上；stacking context 自己是 stacked。合的時候只讀 bit、不讀 style，交叉檢查每次比。

找到的 bug（從最初的 commit 就有，不是這一段造成的）：

- positioned（stacked、不是 stacking context）的 flex item 和 atomic inline 裡的 float 畫了兩次。flex 容器的行那一趟、行上的 atomic inline 碰到 stacked 的子盒子時，背景那一步跳過它、回答「可能看得到」，接著照樣畫它裡面的 float；它之後在 stacking context 的清單裡又整個畫一次，hit test 也照樣多找一次。兩次畫在同一個位置，後畫的那次順序是對的，平常看不出來，半透明的顏色會疊深。
- 改法照 Blink（每一趟都跳過有自己 `PaintLayer` 的子盒子：`PaintBlockChildren`、`PaintBoxItem` 的 `HasSelfPaintingLayer`）：paint 和 hit test 走子盒子、行上的 atomic inline 時先跳過 stacked 的。行那一趟開頭對 stacked 的判斷跟著拿掉（叫它的地方都先跳過了）；hit test 的 `whole_culled` 也拿掉，剩下的就是 `culled`（flex、grid item 和 atomic inline 不會是 float）。
- 怎麼找到的：第一次跑 mutation test，`whole_culled` 的 `stacked` 換成 `stacking_context` 沒被抓到；追它為什麼等價時，看到 hit test 和 paint 一樣，對 stacked 的子盒子照樣找它裡面的 float。

新的測試：

- `layout` 的 `stacking` 的 5 個：
  - 三個 bit 和 style 一致：relative、opacity、`z-index` 沒作用的（static）和有作用的（flex item）、sticky、`contain: paint`；
  - 通往 stacked 盒子的路上的盒子都標著（float、flex item 裡的 absolute、atomic inline、stacked 的盒子底下又有的），路外的沒有；
  - stacking context 記自己裡面的，外面的盒子因為它是 stacked 而標著，它裡面沒有也一樣；
  - out-of-flow 盒子算在放它的父盒子底下，containing block 在更外面時也是；
  - SVG 圖片的根照它的 style，view 記它。
- `paint` 的 `stacking` 的 2 個：子清單照 paint 的順序（`z-index`、tree order、flex 的 `order`、out-of-flow 照父盒子的位置、子 stacking context 裡的不算、positioned 盒子裡的算）；找的時候只走進通往它們的路（走進的盒子數；底下沒有的 stacking context 一個都不走）。
- `paint` 的 `artifact::a_float_in_a_positioned_box_painted_whole_is_painted_with_it`：上面的 bug，flex item 和 inline-block 各一。

改了的測試：`layout` 的 `reach_tests` 建 `BoxFragment` 時多給三個 bit。

mutation test（`mutants-4a.toml`，30 條，全部抓到；失敗的測試很多時照模組數，兩個 crate 都有的模組寫出 crate）。第一次跑 30 條抓到 28 條：沒抓到的一條是「每個子盒子都讀 style」（只是慢，記在 `docs/test-gaps.md`，從規格拿掉），一條是上面 `whole_culled` 那條。修了 bug 之後，`whole_culled` 和行那一趟開頭的判斷拿掉，改它們的三條換成「跳過 stacked 的子盒子」的四條，整份重跑。hit test 的幾條多半由 debug build 的交叉檢查（`assert_recorded`：hit test 走到的對象和 paint 記的不同）在 paint 的測試裡抓到；「走進每個盒子」和「底下沒有的 stacking context 也走」找到的一樣，只有走進的盒子數抓得到：

| 弄壞了什麼 | 哪個測試失敗 |
| --- | --- |
| `stacked` 照 `is_stacking_context` 記（positioned、不是 stacking context 的不算） | 40 個：`layerize::` 7 個、`hit_test::` 6 個、`intersection::` 6 個、`artifact::` 5 個、`layout` 的 `stacking::` 4 個、`paint_controller::` 4 個、`child_frames::` 2 個、`cull::` 2 個、`paint` 的 `stacking::` 2 個、`layout` 的 `ink::` 1 個、`tables::` 1 個 |
| 沒有盒子是 stacking context | 122 個：`layerize::` 31 個、`paint_controller::` 27 個、`hit_test::` 17 個、`artifact::` 15 個、`raster_invalidation::` 8 個、`child_frames::` 7 個、`intersection::` 6 個、`cull::` 4 個、`paint` 的 `stacking::` 2 個、`theme::` 2 個、`layout` 的 `stacking::` 1 個、`geometry::` 1 個、`paint` 的 `ink::` 1 個 |
| `stacked_below` 一律是 false | 138 個：`layerize::` 33 個、`paint_controller::` 28 個、`hit_test::` 20 個、`artifact::` 16 個、`intersection::` 10 個、`child_frames::` 8 個、`raster_invalidation::` 8 個、`cull::` 5 個、`layout` 的 `stacking::` 3 個、`paint` 的 `stacking::` 2 個、`theme::` 2 個、`geometry::` 1 個、`paint` 的 `ink::` 1 個、`tables::` 1 個 |
| 盒子放的 out-of-flow 盒子不算進 `stacked_below` | 26 個：`layerize::` 9 個、`intersection::` 5 個、`child_frames::` 3 個、`hit_test::` 3 個、`layout` 的 `stacking::` 2 個、`paint_controller::` 2 個、`artifact::` 1 個、`paint` 的 `stacking::` 1 個 |
| 只看子盒子自己是不是 stacked，不看它底下 | 137 個：`layerize::` 33 個、`paint_controller::` 28 個、`hit_test::` 20 個、`artifact::` 16 個、`intersection::` 10 個、`child_frames::` 8 個、`raster_invalidation::` 8 個、`cull::` 5 個、`layout` 的 `stacking::` 2 個、`paint` 的 `stacking::` 2 個、`theme::` 2 個、`geometry::` 1 個、`paint` 的 `ink::` 1 個、`tables::` 1 個 |
| 只看子盒子底下，不看它自己是不是 stacked | 139 個：`layerize::` 33 個、`paint_controller::` 28 個、`hit_test::` 20 個、`artifact::` 16 個、`intersection::` 10 個、`child_frames::` 8 個、`raster_invalidation::` 8 個、`cull::` 5 個、`layout` 的 `stacking::` 4 個、`paint` 的 `stacking::` 2 個、`theme::` 2 個、`geometry::` 1 個、`paint` 的 `ink::` 1 個、`tables::` 1 個 |
| 子盒子不算，只算盒子放的 out-of-flow 盒子 | 138 個：`layerize::` 33 個、`paint_controller::` 28 個、`hit_test::` 20 個、`artifact::` 16 個、`intersection::` 10 個、`child_frames::` 8 個、`raster_invalidation::` 8 個、`cull::` 5 個、`layout` 的 `stacking::` 3 個、`paint` 的 `stacking::` 2 個、`theme::` 2 個、`geometry::` 1 個、`paint` 的 `ink::` 1 個、`tables::` 1 個 |
| SVG 圖片的根一律不是 stacked | `stacking::an_svg_images_root_is_stacked_as_its_style_says` |
| SVG 圖片的 view 不記它底下的根 | 同上 |
| ink 只排除 stacking context 的子盒子（positioned 的算進 parent） | `ink::a_box_takes_in_its_childrens_ink_but_a_stacked_ones` |
| 找子清單時走進每個不是 stacking context 的盒子 | `stacking::finding_them_walks_only_the_way_to_them` |
| 找子清單時也走進子 stacking context | 30 個：`layerize::` 12 個、`paint_controller::` 9 個、`hit_test::` 4 個、`artifact::` 3 個、`cull::` 1 個、`paint` 的 `stacking::` 1 個 |
| 找子清單時只走進 stacked 的盒子 | 135 個：`layerize::` 33 個、`paint_controller::` 28 個、`hit_test::` 20 個、`artifact::` 16 個、`intersection::` 10 個、`child_frames::` 8 個、`raster_invalidation::` 8 個、`cull::` 5 個、`paint` 的 `stacking::` 2 個、`theme::` 2 個、`geometry::` 1 個、`paint` 的 `ink::` 1 個、`tables::` 1 個 |
| 只收 stacking context（positioned 的不收） | 35 個：`layerize::` 7 個、`hit_test::` 6 個、`intersection::` 6 個、`artifact::` 5 個、`paint_controller::` 4 個、`child_frames::` 2 個、`cull::` 2 個、`paint` 的 `stacking::` 2 個、`tables::` 1 個 |
| out-of-flow 盒子在 containing block 那裡也收一次 | 33 個：`layerize::` 12 個、`intersection::` 6 個、`hit_test::` 4 個、`artifact::` 3 個、`child_frames::` 3 個、`paint_controller::` 3 個、`cull::` 1 個、`paint` 的 `stacking::` 1 個 |
| 底下沒有 stacked 盒子的 stacking context 也走 | `stacking::finding_them_walks_only_the_way_to_them` |
| positioned、不是 stacking context 的盒子也有自己的子清單 | 11 個：`layerize::` 4 個、`artifact::` 2 個、`paint_controller::` 2 個、`cull::` 1 個、`hit_test::` 1 個、`intersection::` 1 個 |
| 子清單不照 `z-index` 排 | 5 個：`artifact::` 2 個、`hit_test::` 1 個、`raster_invalidation::` 1 個、`paint` 的 `stacking::` 1 個 |
| 每個的 `z-index` 都當成 0 | 10 個：`artifact::` 4 個、`hit_test::` 3 個、`child_frames::` 1 個、`raster_invalidation::` 1 個、`paint` 的 `stacking::` 1 個 |
| paint 把 `z-index` 0 的畫在 stacking context 的內容之前 | 116 個：`layerize::` 33 個、`paint_controller::` 28 個、`artifact::` 15 個、`intersection::` 10 個、`hit_test::` 9 個、`raster_invalidation::` 8 個、`child_frames::` 6 個、`cull::` 4 個、`paint` 的 `ink::` 1 個、`tables::` 1 個、`theme::` 1 個 |
| float 那一趟畫 positioned 的 float | `artifact::out_of_flow_boxes_paint_where_the_tree_places_them`、`cull::stacked_boxes_and_floats_in_a_box_outside_the_clip` |
| 背景那一趟畫 positioned 的盒子 | 25 個：`intersection::` 6 個、`layerize::` 6 個、`artifact::` 4 個、`paint_controller::` 4 個、`child_frames::` 2 個、`cull::` 1 個、`hit_test::` 1 個、`tables::` 1 個 |
| 行那一趟走進 positioned 的子盒子 | 27 個：`intersection::` 6 個、`layerize::` 6 個、`artifact::` 5 個、`paint_controller::` 4 個、`child_frames::` 2 個、`cull::` 2 個、`hit_test::` 1 個、`tables::` 1 個 |
| stacked 的 atomic inline 也在它的行裡畫 | 4 個：`artifact::` 3 個、`theme::` 1 個 |
| outline 那一趟畫 positioned 的盒子 | 26 個：`intersection::` 6 個、`layerize::` 6 個、`artifact::` 4 個、`paint_controller::` 4 個、`child_frames::` 2 個、`cull::` 2 個、`hit_test::` 1 個、`tables::` 1 個 |
| hit test 把 `z-index` 0 的放在 stacking context 的內容底下 | 128 個：`layerize::` 33 個、`paint_controller::` 28 個、`hit_test::` 19 個、`artifact::` 15 個、`intersection::` 10 個、`raster_invalidation::` 8 個、`child_frames::` 7 個、`cull::` 4 個、`geometry::` 1 個、`paint` 的 `ink::` 1 個、`tables::` 1 個、`theme::` 1 個 |
| hit test 的行那一趟走進 positioned 的子盒子 | 8 個：`intersection::` 4 個、`artifact::` 3 個、`paint_controller::` 1 個 |
| hit test 在行裡也找 stacked 的 atomic inline | `artifact::a_float_in_a_positioned_box_painted_whole_is_painted_with_it`、`artifact::inline_blocks_paint_whole_where_they_come_in_their_line`、`theme::menu_lists` |
| hit test 的背景那一趟找 positioned 的盒子 | 25 個：`intersection::` 6 個、`layerize::` 6 個、`artifact::` 4 個、`paint_controller::` 4 個、`child_frames::` 2 個、`cull::` 1 個、`hit_test::` 1 個、`tables::` 1 個 |
| hit test 的 float 那一趟找 positioned 的 float | `artifact::out_of_flow_boxes_paint_where_the_tree_places_them`、`cull::stacked_boxes_and_floats_in_a_box_outside_the_clip` |

跑過的檢查：

- 改到的 crate 的測試：`layout` 72 + 547、`paint` 10 + 345（lib + 整合測試）、`renderer` 169（lib）；`cargo clippy -p layout -p paint --all-targets -- -D warnings`、這兩個 crate 的 `cargo fmt --check`、`sanity.py` 的七項：通過。整個階段的檢查（`cargo test --workspace` 和整個 workspace 的 fmt、clippy）在 4b 做完時跑。
- `test.py reftest`：168 個都照預期。
- `test.py wpt` 的 16 個目錄（`css/CSS2/`、`css/css-position/`、`css/css-flexbox/`、`css/css-grid/`、`css/css-contain/`、`css/css-transforms/`、`css/css-masking/`、`css/css-overflow/`、`css/filter-effects/`、`css/compositing/`、`css/cssom-view/`、`css/css-display/`、`css/css-backgrounds/`、`css/css-ui/`、`svg/`、`html/rendering/`）：5125 個測試，debug build 的交叉檢查開著，沒有觸發。和預期不同的 6 個都和這一段無關：
  - 第 3 段就有的三個：`css/filter-effects/drop-shadow-clipped-001.html`、`will-change-blur-filter-under-clip.html` 失敗，`css/css-contain/contain-paint-clip-002.html` 通過。
  - 預期結果過時的三個，這一段不改：`css/css-display/display-contents-button.html` 通過（預期結果寫的失敗原因是沒有 `all` shorthand，2026-12-06 已經有了）；`html/rendering/widgets/shadow-dom.html` 的 `<select multiple>`、`<select size=4>` 兩個 subtest 通過（DOM 的 shadow tree，和 paint 無關）。

Speedometer（第 19 條：4a 做完量不量由使用者決定，2026-12-10 使用者要量）。第 3 段的 commit `226c245e` 對 4a 的 commit `d3b6c770`，輪流各三次，每次 10 個 iteration；各 suite 取三次的中位數。

時間（`bench.py speedometer --against 226c245e`）：

- 20 個 suite 合計 704.3 → 702.6 ms（−1.7），幾何平均 −0.1%：時間上看不出來。
- ES6-Webpack 和 React 兩個 Complex-DOM 36.2 → 35.9、29.3 → 29.1（各 −0.7%），三次的範圍重疊。
- 三次的範圍分得開的只有 TodoMVC-Preact-Complex-DOM（13.3 → 13.6，+2.3%）和 TodoMVC-Lit-Complex-DOM（16.8 → 17.3，+3.0%），都變慢。這兩個各再輪流跑五次（`--suites ... --runs 5`），反過來是 12.9 → 12.4（−3.9%）、17.4 → 17.0（−2.6%），每次的中位數在 12.2 到 13.3、16.7 到 18.1 之間跳；取樣（下面）裡它們的 main thread 也沒有多花：是雜訊。
- 記憶體 −6.5% 到 +2.2%，沒有一致的方向。

取樣（`--against 226c245e --sample`，renderer main thread 在計時區間裡的 cycle 和指令，每一百萬個一個樣本；各 suite 三次的中位數相加）：

| 部分 | cycle | 指令 |
| --- | ---: | ---: |
| 整套 | 34718 → 34585 | 83069 → 82910 |
| `FrameView::paint` | 1744 → 1705 | 2636 → 2579 |
| 其中記錄（`paint_with`） | 969 → 909 | 1284 → 1231 |
| 其中 `stacking_children` | 107 → 57 | 89 → 22 |
| hit test | 166 → 165 | 468 → 458 |
| layout 建 fragment（`BoxTree::fragment`） | 1165 → 1156 | 2424 → 2435 |

- `stacking_children` 的 cycle 少 47%、指令少 75%，幾乎都在 ES6-Webpack 和 React：cycle 28 → 16、25 → 17（指令 14 → 3、17 → 5）。走訪裡（`collect`，三次相加）279 → 182：讀 style 判斷 stacking context 時比 clip path 的 `ClipPath::eq`（34）沒有了，剩下的幾乎都是走訪本身（164），其餘是收集的 `Vec` 長大。走進的盒子變少，走進去的盒子的子盒子還是一個一個看（約 3300 個，第 18 條的估計）。
- layout 多算三個 bit 看不出來：建 fragment 的 cycle 少 9、指令多 11（約 0.5%），都在雜訊裡。
- 整套少 133 個 cycle 樣本（−0.4%），在同一個版本兩次的差（第 3 段量到 424）裡面。和第 18 條估的一樣，Speedometer 上省得不多；這一段要的是長頁面上每次 paint 不走整份文件，4b 量長頁面時看。

### 4b（2026-12-10，Linux x86-64，Fedora 45，AMD Ryzen AI 9 HX 370）

做了什麼：

- `paint` 的 `cull_rect`：
  - `ScrollRecords`（`PaintController` 留著，跨 paint）：每個成為 layer 的捲動容器（照元素）和 frame 的 viewport 各一個記錄的範圍（`Recorded`：scrollport 往外擴、和可捲範圍取交集的矩形，算它時的位移，哪個軸擴了，碰到可捲範圍的哪幾個邊）。
  - `Scroller`：算範圍用到的 scroll node（viewport 是 `paint::Viewport`）的值：scrollport、照捲動的原點放的可捲範圍、會不會往外擴（使用者捲得動、有東西可捲）、擴多遠（小的 1024 px，其他 4000 px 照 root 到容器的空間的最小縮放換過去，超過 2^25 px 的當成壓扁、不換）。`outsets` 照 Blink 分給兩個軸，`record_at` 擴出去、取交集。
  - `Recorded::moved_to`：`scrolled_far_enough`（`HasScrolledEnough`）和 `changed_enough`（`ChangedEnough`），順序和 Blink 一樣。
  - `PaintController::update_scroll_records`：paint 之前給 pre-paint、哪些容器是 layer、捲動位移、frame 的 viewport 和它的位移，回答有沒有記錄換了。`Scroller` 變了（範圍、可捲範圍、能不能捲）的在原地重算；不再是 layer 的容器、沒了的 viewport，記錄拿掉，也算換了。
  - `Expansions`：一次 paint 裡記錄在哪個 transform node 裁（容器的在它的 scroll translation，viewport 的在 root），照 node 排好。容器的記錄只在它的 `Scroller` 和這次的一樣時用：沒先 `update_scroll_records` 的 paint，那個容器外面照舊不裁。
  - `CullRects` 走到 compositor 會動的 transform：那裡有記錄的，先看容器在它外面的狀態的 cull rect 裡有沒有露出來，沒有的話整個清空（Blink 的 `ApplyScrollTranslation` 的「No intersection with container rect」），有的話用記錄裁，之後不再往外裁。clip 鏈走完之後到 root，用 viewport 的記錄裁；不在 clip 底下的狀態，viewport 有記錄時也要算。
  - `CullInputs` 多存這次的 `Expansions`，`Changes::between` 把記錄變了的 transform node 當成變了：用到它的狀態重算 cull rect 來比，那些 stacking context 重走，盒子照舊從上次拿。
  - `keep`：不在 clip 底下的狀態也記進 stacking context 的紀錄（viewport 的記錄會裁它們，換了要知道）。
- `paint::Viewport`：frame 的 viewport 的大小、文件的大小、捲動的原點、使用者能不能捲、是不是主 frame。
- `renderer` 的 `FrameView::paint`：決定要不要重新 paint 之前先 `update_scroll_records`，記錄換了就重新 paint（`recorded_anew`），沒換的 frame 照舊拿上一次的。`cull_viewport` 從 viewport 的 scroll node 給 `paint::Viewport`。
- debug build 的 hit test 交叉檢查（`assert_recorded`）照同樣的記錄裁。

做到一半改的設計（README 的第 4b 段、第 16 條已改）：

- 距離不乘 DPR：Blink 的常數乘 `ExpansionRatio`（預設就是 DPR）是換成 device pixel，換回 CSS px 就是 4000、512、1024 px。原本照 README 寫的乘上去，machopo 的空間是 CSS px，等於比 Blink 擴得多。
- 跨 process 的子 frame 的小 viewport 也算小的：一開始做成每個 frame 的 viewport 都不算，寫 mutation test 時對照 Blink 的 `IsSmallScroller`，它只排除 global root scroller（`CompositingReasonFinder::RequiresCompositingForRootScroller`），改成照 `Viewport::main_frame`。
- compositor 捲了之後不另外要 frame：原本讓 `apply_compositor_scroll` 在捲得夠遠時要一個，寫情境的 mutation 時發現拿掉它情境照樣通過：位移變了，main thread 的 scroll steps 本來就要一個 frame，在那個 frame 的 paint 之前判斷。
- 容器的距離不先夾到 1024 px：Blink 在 `LocalPixelDistanceToExpand` 和最後各夾一次，`outsets` 在每個軸上夾，前一次多餘（拿掉的寫成註解）。

第 3 條（compositor 那一側：`PictureLayer` 照 cc 的 `recorded_bounds` 不 raster、不畫記錄的範圍外，範圍變了時兩塊都算 invalidation）沒有做：做了一版之後發現在 machopo 沒有好處，程式拿掉，README 也拿掉了（第 20 條）。

- 範圍外的 tile 本來就不 raster：tile 先看有沒有 op 畫到它，沒有的不 raster（`a_tile_outside_the_content_is_not_rastered`），display list 的範圍外一定沒有。
- 那兩塊 invalidation 本來就有：raster invalidation 對每個出現、消失、變了的 item 都把舊的和新的範圍算進去，display list 的範圍只會因為這些變。
- compositor 畫範圍外時沒有東西可畫，露出的和 cc 不畫 quad 時一樣：主 frame 的 layer 和整棵樹的底色都是白的；mask layer 用 `DrawColor` 畫在 clip path 底下，不受影響。
- 那一版讓 compositor 的 5 個測試要跟著改，量不到好處，所以拿掉。

新的測試：

- `paint` 的 `cull` 的 11 個（測試用 `paint_recording` 照 frame 的做法先給記錄的範圍再 paint）：
  - `the_viewport_records_the_document_near_it`：往下 4000 px 加對齊多出的 3 px 以內的有記錄，更遠的、文件開頭之上的沒有；
  - `the_viewports_record_moves_once_scrolled_far_enough`：511、512 px 不換，513 換；捲 512 px、新的範圍碰到結尾或開頭的換（超出舊的不到 512 px 也換）；碰到結尾之後往下捲不換；往上捲照樣換；
  - `a_viewport_scrolled_both_ways_records_half_as_far_each_way`：兩個軸各 2000 px，一個軸只能捲 300 px 時剩下的給另一個（兩個方向）；
  - `a_viewport_the_user_cant_scroll_records_what_it_shows`：只記錄看得到的，橫向、縱向捲 1 px 就換；
  - `a_right_to_left_viewport_records_to_its_left`：從捲動的原點往左記錄；
  - `a_child_frames_small_viewport_records_the_least`：300×300 的跨 process 子 frame 只擴 1024 px，主 frame 的不會；
  - `a_container_that_is_a_layer_records_what_is_near_its_scrollport`：4000 px；面積剛好 100000 px² 和更小的 1024 px；小的兩個軸都能捲時各 1024 px；
  - `a_scaled_container_records_as_far_as_the_roots_space_reaches`：`scale(0.5)` 8000 px，`scale(0.5, 2)` 照小的那個 2000 px，`scale(0.0001)` 當成壓扁、4000 px；
  - `a_container_that_changed_records_anew`：範圍變了的容器在原地重算；中間沒先給記錄就 paint 的，容器外面不裁；
  - `a_record_that_goes_is_a_change`：容器不再是 layer、viewport 沒了都回報換了；不是 layer 的容器被捲了不算；
  - `a_container_outside_the_viewports_record_records_nothing`：容器在 viewport 的記錄之外時，裡面 stacked 的盒子也不記錄。
- `paint` 的 `paint_controller` 的 2 個（測試的 `Page` 多了 viewport 的位移，每次 paint 照樣和全部重畫比，全部重畫用 `with_same_records_for_testing` 拿同樣的記錄）：
  - `the_viewports_record_moving_walks_what_it_cuts`：沒捲夠遠時什麼都不重畫；捲夠遠時只重畫新記錄到的盒子，不受影響的容器整塊沿用；
  - `a_containers_record_moving_walks_only_what_it_cuts`：一個容器的記錄換了，另一個容器裡的 stacking context 整塊沿用。
- `renderer` 的 `what_the_compositor_scrolls_is_painted_again_once_scrolled_far_enough`：compositor 捲 viewport 和容器，沒捲夠遠的 frame 沿用上一次的 paint，夠遠的重新 paint、畫出新記錄到的。
- 情境 `long-page`：一次捲 10000 px，那裡的盒子畫出來，它的 blocking `wheel` listener 等得到、取消得了滾輪。把 `FrameView::paint` 的 `recorded_anew` 換成 false 時失敗。

mutation test（`mutants-4b.toml`，47 條，44 條抓到；沒抓到的 3 條是等價的，記在 `docs/test-gaps.md`；renderer 的 3 條用 `cargo test -p renderer --lib what_the_compositor_scrolls` 跑）。第一次跑抓到 43 條：「不是 layer 的容器也有記錄」沒抓到（那個容器的記錄因為不再擴而重算，照樣回報換了），`a_record_that_goes_is_a_change` 補上「被 script 捲了的不是 layer 的容器不算」之後抓到。`cargo fmt` 之後原文換了行的「距離不換到容器的空間」照新的原文重跑，照樣抓到。等價的 3 條都是照 Blink 留的：每邊夾在能捲的範圍以內（`ApplyScrollTranslation` 最後的修剪）、往已經碰到的邊緣捲不重算（`HasScrolledEnough` 的捷徑）、包在舊的裡面的先排除（`ChangedEnough` 的順序）。

| 弄壞了什麼 | 哪個測試失敗 |
| --- | --- |
| 小的容器擴得和大的一樣遠 | `cull::a_container_that_is_a_layer_records_what_is_near_its_scrollport` |
| 面積剛好 100000 px² 的 scrollport 不算小 | 同上 |
| 距離不換到容器的空間（不乘縮放） | `cull::a_scaled_container_records_as_far_as_the_roots_space_reaches` |
| 縮放取最大的，不取最小的 | 同上 |
| 縮得太小的不當成壓扁的（超過 2^25 px 也照用） | 同上 |
| 主 frame 的 viewport 也可能算小的 | `cull::a_child_frames_small_viewport_records_the_least` |
| 沒有 frame 的 viewport 算小的 | 同上 |
| 可捲範圍從 scrollport 算起，不照捲動的原點（右到左的文件） | `cull::a_right_to_left_viewport_records_to_its_left` |
| 使用者捲不動的也往外擴 | `cull::a_viewport_the_user_cant_scroll_records_what_it_shows` |
| 兩個軸都能捲時不各減半 | `cull::a_right_to_left_viewport_records_to_its_left`、`cull::a_viewport_scrolled_both_ways_records_half_as_far_each_way` |
| 橫向用不完的不給縱向 | `cull::a_viewport_scrolled_both_ways_records_half_as_far_each_way` |
| 縱向用不完的不給橫向 | 同上 |
| 每邊可以少於 1024 px | `cull::a_container_that_is_a_layer_records_what_is_near_its_scrollport` |
| 每邊可以超過能捲的範圍 | （沒抓到） |
| 記錄的範圍不和可捲範圍取交集 | `cull::the_viewport_records_the_document_near_it` |
| 永遠沒碰到開頭的邊緣 | `cull::the_viewports_record_moves_once_scrolled_far_enough` |
| 剛好碰到結尾不算碰到 | 同上 |
| 重算出來的一律換上 | 同上 |
| 不擴的也要捲 512 px 才換 | `cull::a_viewport_the_user_cant_scroll_records_what_it_shows` |
| 兩個軸都要捲到 512 px 才算 | `cull::the_viewports_record_moves_once_scrolled_far_enough`、`paint_controller::a_containers_record_moving_walks_only_what_it_cuts`、`paint_controller::the_viewports_record_moving_walks_what_it_cuts` |
| 剛好捲 512 px 不算夠遠 | `cull::the_viewports_record_moves_once_scrolled_far_enough` |
| 往上捲永遠不算夠遠 | 同上 |
| 往已經碰到的結尾捲也算夠遠 | （沒抓到） |
| 沒擴的軸橫向動了不算變 | `cull::a_viewport_the_user_cant_scroll_records_what_it_shows` |
| 沒擴的軸縱向動了不算變 | 同上 |
| 包在舊的裡面的不先排除 | （沒抓到） |
| 舊的不往外放寬 512 px（超出一點就換） | `cull::the_viewports_record_moves_once_scrolled_far_enough` |
| 超出舊的 512 px 以上不算變 | `cull::the_viewports_record_moves_once_scrolled_far_enough`、`paint_controller::a_containers_record_moving_walks_only_what_it_cuts`、`paint_controller::the_viewports_record_moving_walks_what_it_cuts` |
| 碰到舊的沒碰到的邊緣不算變 | `cull::the_viewports_record_moves_once_scrolled_far_enough` |
| 容器的範圍變了照舊留著記錄 | `cull::a_container_that_changed_records_anew` |
| 換了記錄不回報 | 4 個：`cull::` 2 個、`paint_controller::` 2 個 |
| 新的記錄不回報 | 4 個：`cull::` 4 個 |
| 容器一律當成捲在原點 | `paint_controller::a_containers_record_moving_walks_only_what_it_cuts` |
| 不是 layer 的容器也有記錄 | `cull::a_record_that_goes_is_a_change` |
| 容器的記錄沒了不回報 | 同上 |
| viewport 的記錄沒了不回報 | 同上 |
| 容器變了之後還用舊的記錄裁 | `cull::a_container_that_changed_records_anew` |
| viewport 的記錄不裁 | 8 個：`cull::` 7 個、`paint_controller::` 1 個 |
| 不在 clip 底下的不裁（viewport 的記錄也不裁） | 同上 |
| clip 之後不再用 viewport 的記錄裁 | 同上 |
| 容器的記錄不裁 | 4 個：`cull::` 3 個、`paint_controller::` 1 個 |
| 容器在外面的記錄之外時不清空 | `cull::a_container_outside_the_viewports_record_records_nothing` |
| 記錄換了不標到 node | `paint_controller::a_containers_record_moving_walks_only_what_it_cuts`、`paint_controller::the_viewports_record_moving_walks_what_it_cuts` |
| 不在 clip 底下的狀態不記進 stacking context 的紀錄 | `paint_controller::the_viewports_record_moving_walks_what_it_cuts` |
| 記錄換了 frame 不重新 paint | `frame_view::tests::what_the_compositor_scrolls_is_painted_again_once_scrolled_far_enough` |
| 每個 frame 都不當成主 frame | 同上 |
| viewport 一律當成使用者捲不動 | 同上 |

跑過的檢查：

- `cargo test -p paint`（10 + 358 個）、`cargo test -p renderer --lib`（170 個）全部通過。
- `test.py reftest scroll/ position/ effects/ invalidation/ frames/ paint/ transforms/`：70 個，沒有和預期不同的。
- `test.py wpt css/css-overflow/ css/cssom-view/ css/css-position/ css/css-transforms/`：1105 個測試（9510 項），沒有和預期不同的；debug build 的交叉檢查開著。
- `test.py scenarios long-page` 通過。
- 整個階段做完時的檢查（4b 做完時先跑，4c 做完再跑一次）：`cargo fmt --check`（`cargo fmt` 整理過 4b 改的四個檔案）、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（63 個 binary，6712 個通過，1 個 ignored）。

長的頁面（`details.md` 的「長的頁面」，同樣的頁面和量法；machopo 是 4b 的工作目錄，`perf` profile，加上同樣的暫時的計數，量完拿掉；「開始時」是那裡 2026-12-09 量的 `fdc57b2d`，Chrome 也是那次的）。每個 frame 的 paint 階段（pre-paint、記錄、分 layer，ms）和每次 paint 的 item：

| 頁面 | 改什麼 | item：開始時 → 4b | Chrome | paint 階段：開始時 → 4b | Chrome |
| --- | --- | ---: | ---: | ---: | ---: |
| 合成的 30 段（1,814 px） | 顏色 | 208 → 208 | 178 | 0.22 → 0.21 | 0.26 |
| | 移動 | 208 → 208 | 178 | 0.27 → 0.32 | 0.81 |
| 合成的 300 段（17,744 px） | 顏色 | 2,071 → 567 | 468 | 1.10 → 0.43 | 0.47 |
| | 移動 | 2,071 → 564 | 468 | 1.88 → 0.70 | 1.72 |
| 合成的 3000 段（177,044 px） | 顏色 | 20,701 → 567 | 468 | 6.94 → 1.08 | 0.88 |
| | 移動 | 20,701 → 564 | 468 | 13.60 → 1.49 | 4.53 |
| 合成的 10000 段（590,044 px） | 顏色 | 69,001 → 567 | 468 | 25.76 → 2.99 | 2.37 |
| | 移動 | 69,001 → 564 | 468 | 48.54 → 3.94 | 14.18 |
| Gutenberg（55,893 px） | 顏色 | 2,819 → 195 | 178 | 1.82 → 0.67 | 0.83 |
| | 移動 | 2,819 → 195 | 178 | 3.35 → 0.96 | 1.86 |

照 slice 分（4b，ms）：

| 頁面 | 改什麼 | `Paint`（記錄） | `PaintArtifactCompositor::Update`（分 layer） | `PrePaint` |
| --- | --- | ---: | ---: | ---: |
| 合成的 300 段 | 顏色 | 0.20 | 0.21 | 0.01 |
| | 移動 | 0.44 | 0.20 | 0.07 |
| 合成的 3000 段 | 顏色 | 0.85 | 0.21 | 0.01 |
| | 移動 | 0.86 | 0.15 | 0.47 |
| 合成的 10000 段 | 顏色 | 2.83 | 0.14 | 0.01 |
| | 移動 | 2.04 | 0.11 | 1.78 |
| Gutenberg | 顏色 | 0.44 | 0.11 | 0.11 |
| | 移動 | 0.52 | 0.08 | 0.36 |

- item 停在 565 個左右（Chrome 468）：viewport 往下 4000 px 的內容。分 layer 不再跟著文件走（10000 段 13.59 → 0.14 ms）。
- 移動時每個盒子的位置都變，machopo 的 paint 階段比 Chrome 少（10000 段 3.94 對 14.18 ms）：只重畫記錄範圍裡的，pre-paint（1.78 ms）照樣走整棵樹。
- 還跟著文件走的是記錄那一步走訪每個盒子：300、3000、10000 段換顏色時 0.20、0.85、2.83 ms，10000 段的比 Chrome 整個 paint 階段的 2.37 慢一點。取樣（`perf`，renderer 的 main thread，`paint_with` 底下 703 個 cycle 樣本）：保留每個盒子畫了什麼（`keep_painted` 的兩個 `HashMap` 插入 17%、放掉上一次的 `PaintedBox` 16%、`Arc<BoxFragment>` 的 clone 4%，盒子大多是被裁掉的，後面的 phase 靠它知道被裁了）約 37%，讀盒子的 pre-paint 資料（`properties` 16%、找 node 13%）約 29%，判斷裁不裁（`judge`、`CullRects::of`）約 7.5%，其餘是後面的 phase 再走一次（文字、outline、float 約 9%）和搬移。Blink 也是每個子盒子判斷一次（`BoxFragmentPainter::PaintLineBoxChildItems`、`PaintBlockChildren`），所以 Chrome 的也跟著長（0.47、0.88、2.37 ms）。

同一段裡很多行（同樣的頁面加上 `one=1`：每一部分的文字照舊，部分之間是 `<br>`，全部在一個 `<p>` 裡；同一天、同樣的 build 和計數，Chrome 也重量）。machopo 照盒子判斷，沒被跳過的盒子每一行都畫；Blink 照每一行的 ink 範圍在 block 的方向上跳過（`BoxFragmentPainter::PaintLineBoxChildItems` 的 `IntersectsVerticalRange`）：

| 頁面 | 改什麼 | item：machopo | Chrome | paint 階段：machopo | Chrome |
| --- | --- | ---: | ---: | ---: | ---: |
| 同一段 300 部分（14,452 px） | 顏色 | 2,101 | 595 | 1.12 | 0.39 |
| | 移動 | 2,101 | 594 | 1.54 | 1.65 |
| 同一段 3000 部分（144,052 px） | 顏色 | 21,001 | 595 | 5.62 | 0.50 |
| | 移動 | 21,001 | 594 | 10.19 | 3.60 |
| 同一段 10000 部分（480,052 px，約 2 萬行） | 顏色 | 70,001 | 595 | 20.01 | 0.85 |
| | 移動 | 70,001 | 594 | 35.47 | 8.69 |

- machopo 每次 paint 記錄整段：10000 部分換顏色時，記錄（從上一次拿 7 萬個 item）7.61 ms、分 layer 12.38 ms；移動時重畫整段，記錄 20.71 ms、分 layer 14.75 ms。
- Chrome 的 item 不跟著長度變；移動時跟著長度的是 pre-paint（`Blink.PrePaint.UpdateTime` 0.48、2.32、6.84 ms，沒查是哪一部分）。
- WebKit 和 Firefox 直接找到第一行（從原始碼查，2026-12-10）：
  - WebKit 的 `InlineContent::boxesForRect` 照平均行高估出範圍的第一行和最後一行，再往前、往後看相鄰的行的 ink 修正；有一行的 ink 超過相鄰的行（`m_hasMultilinePaintOverlap`）或 block 方向反過來時畫全部。
  - Firefox 的 `nsBlockFrame` 走完一次時，每一行的 ink 的上緣和下緣都不往回、至少 20 行（`MIN_LINES_NEEDING_CURSOR`）的，記一個 line cursor；下次從 cursor 往前後走到第一個下緣過了範圍上緣的行（`GetFirstLineContaining`），往下走到上緣過了範圍下緣就停。Firefox 的「行」也包含 block 子盒子，很多段落時也從 cursor 開始。

驗收表最後一項（長的頁面上 paint 的時間不跟著文件的長度走）只做到一部分：很多段落的頁面上，記錄的 item 和分 layer 不再跟著長度，記錄那一步照樣走每個盒子（Chrome 也是，每個子盒子判斷一次）；同一段裡很多行的，整段照樣記錄，由 4c 做（README 的第 21 條）。

### 4c（2026-12-10，Linux x86-64，Fedora 45，AMD Ryzen AI 9 HX 370）

做了什麼：

- `layout`：
  - `LineFragment` 多存 `ink_top`、`ink_bottom`：block 方向的範圍，從 block 的 border box 的原點算，是行框、`line_ink`（文字、行內盒子、行尾那一格）和跟著這一行畫的 atomic inline（不是 stacked、沒被 `text-overflow` 藏起來的；line clamp 藏起來的行上的不算）的 ink 合起來。`ink::set` 算盒子的 ink 時逐行算好存下來（`of_box` 拿合起來的行的 ink），SVG 的兩個盒子也走它。
  - `BoxFragment` 多存 `layout_box`：box 在 box tree 裡的編號。
- `paint`：
  - `cull_rect::LineCull`：照盒子 contents 的狀態的 cull rect 判斷每一行（只比 block 方向，放寬 3 個 device pixel；沒有東西裁時全部畫，cull rect 是空的時全部不畫，NaN 不跳過）。line phase（`Painter::lines`）、outline phase 和 debug build 的 hit test 交叉檢查都用它。
  - 有行、沒被跳過的盒子，contents 的狀態的 cull rect 也記進 stacking context 的紀錄。
  - 逐行沿用：跳過了行的盒子在 `PaintedBox` 記下 `LineEnds`（判斷行的 `LineCull`、第一個畫的行，和從那裡到最後一個畫的行每一行的 item 和 hit test 對象到哪裡為止；中間被跳過的行什麼都沒畫，後面被跳過的不記），放在 `Box` 裡（每個畫過的盒子都有一個 `PaintedBox`，跳過了行的很少）。沿用時：`LineCull` 一樣，整段搬、記錄留著；上次沒跳過、這次每一行都畫，整段搬；其他的逐行看（`LinesBefore`），兩次都畫的行照搬，其他的畫。
  - `DisplayItem` 多一個 `scope`（`ItemScope`：layout box 的編號和第幾行的第幾段，行尾那一格在所有段之後）。`push` 從 `Painter::scope` 拿，畫的人改成給 `Drawing`；盒子的背景、內容、行的每一段、caret、outline（盒子的和每一行的行內盒子的）、table 的 collapsed border、document 的背景各在畫之前設好，沿用的 item 帶著原本的。
  - `DisplayItemKind::TableCollapsedBorders`（Blink 的 `kTableCollapsedBorders`）。
  - `PaintController` 把新的 fragment 當成同樣的畫法時，也要是同一個 box（`layout_box` 一樣）。
  - `raster_invalidator`：chunk 不再有 id，item 照 id（元素、種類、scope、同一個 chunk 裡同樣的第幾個）在整個 layer 裡對；對上的比 chunk 的狀態（照 chunk 對記住最後一對）、內容和先後（對上的舊的位置在前面對上過的之前的算換了順序）；整塊沿用的 chunk 照舊只複製，當成一個比先後，它的舊 item 不進 map、最後也不掃。debug build 檢查 layer 裡的 id 不重複。
  - debug build 的 ink 交叉檢查多查每一行畫的 item 在那一行的範圍裡（`InkCheck::own_line`）。
  - hit test 的 walker（debug build 的交叉檢查）照同樣的 `LineCull` 跳過行。

做到一半改的設計（README 的 4c 第 1、4、5 條和第 22、24、25 條已改）：

- 盒子的 ink 不合進行框：原本要合進去，好讓盒子整個在 cull rect 裡時不必逐行看。盒子和它的行比的是不同的 cull rect（盒子比自己的狀態的，行比 contents 的），這條捷徑不成立；合進去也會讓空的行撐大盒子的 ink。逐行比，和 Blink 一樣。
- table 的 collapsed border 多一個種類：它和 table 自己的背景都是 table 的盒子畫的，table 有自己的 clip 時 cell 的背景在兩者之間、另一個 chunk，id 重複。
- `PaintController` 比 layout box：圖片來了 box 重建時，原本把新的 fragment 當成同樣的畫法，沿用帶著舊 layout box 的 item，和全部重畫的不同（`an_svg_image_that_arrives_is_painted` 的交叉檢查抓到）。
- 逐行的記錄放進 `Box`：一開始 `LineCull` 和 `LineEnds` 直接放在 `PaintedBox` 和 `CachedBox` 裡，`PaintedBox` 從 4b 的 208 bytes 變 288 bytes；放進 `Box`（`CachedBox` 的 `LineCull` 也併進 `LineEnds`：沒跳過行的盒子，判斷一樣時一定也每一行都畫，用不到它）之後 232 bytes。

新的測試：

- `layout`：
  - `ink::each_line_reaches_as_far_as_what_is_painted_with_it`：每一行的範圍是行框、文字的陰影、行內元素的 padding、空的行的行框、inline-block 的陰影；`position: relative` 的 inline-block（stacked）和被 `text-overflow` 藏起來的不算。
  - `ink::lines_a_line_clamp_hides_are_not_in_the_ink` 多一段：line clamp 藏起來的行只有行框，行上的 inline-block 的陰影不算。
  - `update::boxes_keep_their_numbers`：每個 box 的編號不同（匿名 block、偽元素的盒子也是），restyle 之後元素的匿名 block 留著編號；測試的 `Page::check` 每次檢查每個 fragment 的編號是它的 box 的（`assert_numbered`）。
- `paint` 的 `cull` 的 3 個：
  - `lines_outside_the_cull_rect_record_nothing`：clip 外的行沒有 item 和 hit test 的對象，跨在邊上的和陰影伸進來的有；
  - `a_clip_with_no_area_culls_every_line`：clip 沒有面積時一行都不畫（第一行在 clip 的邊上，放寬的 3 px 碰得到）；
  - `the_viewport_records_a_blocks_lines_near_it`：1000 行的 block 只記錄 viewport 往下 4000 px 加 3 px 以內的 231 行，跨這些行的行內元素的 outline 也是。
- `paint` 的 `ink::an_item_past_its_lines_ink_is_caught`：行的範圍比畫的小 3.2 px 時 debug build 的檢查抓到，2.9 px 時不會（上緣、下緣都試）。
- `paint` 的 `paint_controller` 的 7 個：
  - `a_records_move_paints_only_the_lines_newly_in_it`：記錄移動時，長的 block 只畫新進來的行，兩次都畫的照搬；再移回來也是，陰影伸進範圍的那一行跨在邊上；
  - `a_records_move_paints_the_lines_of_a_box_it_now_cuts`：行都在範圍裡、移動之後也在的盒子整段搬；有行出去的盒子重畫範圍裡的行；
  - `a_containers_record_moving_paints_the_lines_right_in_it`：成為 layer 的捲動容器裡直接放的文字，捲夠遠之後新進來的行有記錄（它所在的 stacking context 照 contents 的 cull rect 判斷了它的行）；
  - `a_records_move_rasters_again_only_what_came_or_went`：記錄移動時只有記錄到和不再記錄的重新 raster，viewport 裡的都不：盒子（前面沒有背景，同一個狀態底下第一個畫的換了）、一個 block 的行、跨這些行的行內元素的 outline；
  - `a_selected_lines_end_is_told_from_its_runs`：選取的行的行尾那一格和行的第一段分得開（中間夾了內容被裁的 inline-block，行尾自己一個 chunk）；
  - `what_a_box_paints_keeps_its_id_whatever_is_painted_before_it`：`<svg>` 前面多一個盒子、最後多一個盒子時，`<svg>` 的形狀和盒子的 outline 都不重新 raster；
  - `a_chunk_taken_whole_in_another_order_is_rastered_again`：整塊沿用的 stacking context 換到另一個之後畫時重新 raster，和逐個比的一樣。
- `paint` 的 `raster_invalidation` 的 5 個：
  - `chunks_a_box_going_joins_raster_only_it_again`：一個有自己狀態的盒子不見、前後兩段合成一個 chunk 時，只有它畫的重新 raster；
  - `an_elements_items_in_boxes_of_their_own_are_told_apart`：同一個元素在不同盒子裡、分在不同 chunk 的 item（block 前後的匿名 block 的文字、偽元素的盒子和它後面的匿名 block、偽元素的背景和元素的、block 前後的行內元素的背景）分得開：沒變時都不重新 raster，文字變了只有那一段；
  - `a_tables_collapsed_borders_are_told_from_its_background`：table 有自己的 clip、cell 的背景夾在中間時，collapsed border 和 table 的背景分得開；
  - `what_is_painted_before_one_it_was_after_is_rastered_again`：三個分開的盒子，最後一個換到最前面畫時，被它越過的兩個重新 raster，它自己不用（Blink 的 `DisplayItemRasterInvalidator`）；
  - `two_items_of_a_layer_with_the_same_id_are_caught`：debug build 抓得到 layer 裡兩個 id 一樣的 item。
- 改的測試（item 照 id 在整個 layer 裡對之後，重新 raster 的變少）：
  - `paint_controller::a_chunk_changed_anyhow_isnt_taken_whole` 的 opacity 那一步從 4 個矩形變 2 個：兩個盒子新舊的位置一樣，原本 chunk 新舊的範圍各算一個，現在每個 item 一樣的只算一次。
  - `renderer` 的 `compositing::a_layer_is_known_by_what_it_starts_with` 最後一步從 3 個矩形變 1 個：layer 的第一個盒子藏起來時，原本它開頭的 chunk 換了 id，新舊的範圍都重新 raster，現在只有藏起來的盒子，下一個盒子的 item 照 id 對上、沒變。
- 照 chunk 對的舊做法跑新的測試，2 個失敗：`a_records_move_rasters_again_only_what_came_or_went`（前面沒有背景的盒子）和 `chunks_a_box_going_joins_raster_only_it_again`。

mutation test（`mutants-4c.toml`，55 條，52 條抓到；沒抓到的 3 條是等價的，記在 `docs/test-gaps.md`；raster invalidation 對 item 的最後 3 條也跑 `renderer` 的 `--lib`）。第一次跑 51 條抓到 41 條，沒抓到的 10 條：

- 「line clamp 藏起來的行上的 atomic inline 算在範圍裡」：`lines_a_line_clamp_hides_are_not_in_the_ink` 補上行上有 inline-block 的陰影的一段，抓到。
- 「layout 藏起來的 atomic inline 算在行的範圍裡」：layout 藏起來的盒子（`BoxFragment::hidden`）只有 collapse 的 table row 和 cell，不會在行上，這個判斷拿掉，mutation 也拿掉；同一行原文的「stacked 的 atomic inline 算在行的範圍裡」照新的原文重跑，抓到。
- 「空的 cull rect 照它的位置裁行」：補 `a_clip_with_no_area_culls_every_line`，抓到。
- 「item 不分畫它的 box」：`an_elements_items_in_boxes_of_their_own_are_told_apart` 補上偽元素的盒子（元素有自己的 clip，偽元素的背景和元素的在不同 chunk），抓到。
- 「盒子的圖片在前一個 scope 裡」和「盒子的 outline 在前一個 scope 裡」：補 `what_a_box_paints_keeps_its_id_whatever_is_painted_before_it`，抓到。
- 「inline box 的 outline 在前一個 scope 裡」：`a_records_move_rasters_again_only_what_came_or_went` 補上跨 1000 行的行內元素的 outline，抓到。
- 「整塊沿用、順序變了的 chunk 不重新 raster」：補 `a_chunk_taken_whole_in_another_order_is_rastered_again`，抓到。
- 「順序變了的 item 也當成最後對上的」：補 `what_is_painted_before_one_it_was_after_is_rastered_again`，抓到。
- 「文件的背景在前一個 scope 裡」：等價。main frame 的 document 背景是每次 paint 最先畫的，帶著 `Painter` 建好時的 scope；子 frame 的帶著畫 `<iframe>` 的盒子的，盒子還在就不變。

逐行的記錄放進 `Box` 時改了兩個判斷，各加一條（「跳過了行的盒子不管現在怎麼判斷都整段沿用」、「記下的行的結尾不帶當時怎麼判斷行」）；「上次裁掉的行也從上次拿」的原文跟著改。最後整份重跑一次。之後寫 `docs/test-gaps.md` 時，照 chunk 對的做法留下的等價 mutation 換成現在的對法，補 3 條實際跑：

- 「序號照整個 layer 算，不在每個 chunk 重新算」：抓到。id 不重複時結果一樣，但兩個 item 的元素、種類和 scope 一樣時序號把它們分開，debug build 就查不到重複的 id（`two_items_of_a_layer_with_the_same_id_are_caught`）。
- 「一個舊的 item 可以對上兩次」、「一個舊的 chunk 可以整塊沿用兩次」：等價。新的 item 的 id 不重複，兩個新的找不到同一個舊的；每個 stacking context 只整塊沿用一次。

| 弄壞了什麼 | 哪個測試失敗 |
| --- | --- |
| 行的範圍不含行上文字的 ink | `ink::each_line_reaches_as_far_as_what_is_painted_with_it` |
| 行的範圍不含行上的 atomic inline | 同上 |
| `text-overflow` 藏起來的 atomic inline 算在行的範圍裡 | 同上 |
| line clamp 藏起來的行上的 atomic inline 算在範圍裡 | `ink::lines_a_line_clamp_hides_are_not_in_the_ink` |
| stacked 的 atomic inline 算在行的範圍裡 | `ink::each_line_reaches_as_far_as_what_is_painted_with_it` |
| 行的範圍只有 ink，不含行框 | `ink::each_line_reaches_as_far_as_what_is_painted_with_it`、`ink::lines_a_line_clamp_hides_are_not_in_the_ink` |
| 空的 ink 也把行的範圍擴到它的位置 | 同上 |
| 每個 box 的編號都一樣 | 135 個：`update::` 123 個、`geometry::` 5 個、`font_selection::` 2 個、`contain::` 1 個、`float::` 1 個、`form_controls::` 1 個、`generated::` 1 個、`layout` 的 `ink::` 1 個 |
| 不裁行 | 7 個：`paint_controller::` 4 個、`cull::` 3 個 |
| 空的 cull rect 照它的位置裁行，不全部裁掉 | `cull::a_clip_with_no_area_culls_every_line` |
| 裁行時不留餘裕 | `paint_controller::a_records_move_paints_the_lines_of_a_box_it_now_cuts` |
| 裁行時不加盒子的位置（當成在原點） | `cull::nothing_in_a_culled_box_is_painted` |
| 裁行照盒子自己的狀態的 cull rect，不照 contents 的 | `cull::a_clip_with_no_area_culls_every_line`、`cull::lines_outside_the_cull_rect_record_nothing`、`paint_controller::a_containers_record_moving_paints_the_lines_right_in_it` |
| line phase 照樣畫裁掉的行 | 7 個：`paint_controller::` 4 個、`cull::` 3 個 |
| outline phase 每一行都畫 | `cull::the_viewport_records_a_blocks_lines_near_it` |
| hit test 的走訪不裁行 | 7 個：`paint_controller::` 4 個、`cull::` 3 個 |
| 判斷行用的 cull rect 不記在 stacking context 上 | `paint_controller::a_containers_record_moving_paints_the_lines_right_in_it` |
| 跳過了行的盒子不管現在怎麼判斷都整段沿用 | `paint_controller::a_containers_record_moving_paints_the_lines_right_in_it`、`paint_controller::a_records_move_paints_only_the_lines_newly_in_it`、`paint_controller::a_records_move_rasters_again_only_what_came_or_went` |
| 記下的行的結尾不帶當時怎麼判斷行 | `paint_controller::a_records_move_paints_only_the_lines_newly_in_it` |
| 上次沒跳過行的盒子這次跳過一些時照樣整段沿用 | 4 個：`paint_controller::` 4 個 |
| 兩次都沒跳過行的盒子重畫它的行 | 5 個：`paint_controller::` 4 個、`artifact::` 1 個 |
| 不記下每一行到哪裡為止 | `paint_controller::a_containers_record_moving_paints_the_lines_right_in_it`、`paint_controller::a_records_move_paints_only_the_lines_newly_in_it` |
| 不從上一次逐行沿用 | 同上 |
| 上次裁掉的行也從上次拿 | `paint_controller::a_records_move_paints_only_the_lines_newly_in_it` |
| 兩個畫了的行之間裁掉的行沒有結尾 | 同上 |
| 第一個畫的行被當成下一行拿 | `paint_controller::a_containers_record_moving_paints_the_lines_right_in_it`、`paint_controller::a_records_move_paints_only_the_lines_newly_in_it`、`paint_controller::a_records_move_rasters_again_only_what_came_or_went` |
| 從上一次拿的行不帶它的 hit test 對象 | 同上 |
| 換成別的 box 的新 fragment 拿上一個的 item | `paint_controller::an_svg_image_that_arrives_is_painted` |
| item 不分畫它的 box | `raster_invalidation::an_elements_items_in_boxes_of_their_own_are_told_apart` |
| 行上的 item 不分哪一行 | `paint_controller::a_records_move_rasters_again_only_what_came_or_went`、`paint_controller::a_selected_lines_end_is_told_from_its_runs` |
| 同一行的 item 不分第幾段 | `paint_controller::a_selected_lines_end_is_told_from_its_runs`、`paint_controller::an_inline_block_paints_under_its_own_properties_again`、`raster_invalidation::an_elements_items_in_two_chunks_are_told_apart` |
| 行上選取的尾端算成第一段 | `paint_controller::a_selected_lines_end_is_told_from_its_runs` |
| 盒子的背景在前一個 scope 裡 | 6 個：`paint_controller::` 4 個、`raster_invalidation::` 2 個 |
| 盒子的圖片在前一個 scope 裡 | `paint_controller::what_a_box_paints_keeps_its_id_whatever_is_painted_before_it` |
| 插入點在它前面的行的 scope 裡 | `paint_controller::a_blinking_caret_paints_only_itself_again` |
| 盒子的 outline 在前一個 scope 裡 | `paint_controller::what_a_box_paints_keeps_its_id_whatever_is_painted_before_it` |
| inline box 的 outline 在前一個 scope 裡 | `paint_controller::a_records_move_rasters_again_only_what_came_or_went` |
| 一行的每一段都在第一段的 scope 裡 | `paint_controller::a_selected_lines_end_is_told_from_its_runs`、`paint_controller::an_inline_block_paints_under_its_own_properties_again`、`raster_invalidation::an_elements_items_in_two_chunks_are_told_apart` |
| 表格合併的邊框在前一個 scope 裡 | `paint_controller::collapsed_borders_paint_again` |
| 表格合併的邊框當成它的背景 | `raster_invalidation::a_tables_collapsed_borders_are_told_from_its_background` |
| 文件的背景在前一個 scope 裡 | （沒抓到） |
| item 的 id 不含 scope | 13 個：`paint_controller::` 8 個、`raster_invalidation::` 5 個 |
| 序號跨 scope 數同一元素、同種的 item | `paint_controller::a_records_move_rasters_again_only_what_came_or_went`、`raster_invalidation::chunks_a_box_going_joins_raster_only_it_again` |
| 不檢查 layer 裡的 item id 不重複 | `raster_invalidation::two_items_of_a_layer_with_the_same_id_are_caught` |
| 對上的 item 不比 chunk 的狀態 | 4 個：`raster_invalidation::` 3 個、`paint_controller::` 1 個 |
| 上一對 chunk 狀態比較的結果用在任何一對上 | 9 個：`paint_controller::` 6 個、`raster_invalidation::` 3 個 |
| 順序變了的 item 不重新 raster | 4 個：`raster_invalidation::` 3 個、`paint_controller::` 1 個 |
| 整塊沿用、順序變了的 chunk 不重新 raster | `paint_controller::a_chunk_taken_whole_in_another_order_is_rastered_again` |
| 順序變了的 item 也當成最後對上的 | `raster_invalidation::what_is_painted_before_one_it_was_after_is_rastered_again` |
| 整塊沿用的 chunk 的 item 又逐個對一次 | 21 個：`paint_controller::` 21 個 |
| 序號照整個 layer 算，不在每個 chunk 重新算 | `raster_invalidation::two_items_of_a_layer_with_the_same_id_are_caught` |
| 一個舊的 item 可以對上兩次 | （沒抓到） |
| 一個舊的 chunk 可以整塊沿用兩次 | （沒抓到） |
| 行上的 item 不對照那一行的 ink 檢查 | `ink::an_item_past_its_lines_ink_is_caught` |
| 行的 ink 不加上餘裕 | `artifact::the_baseline_snaps_to_a_device_pixel`、`ink::an_item_past_its_lines_ink_is_caught`、`ink::snapping_stays_in_what_the_check_allows_at_any_scale` |

跑過的檢查：

- `cargo test -p layout`（72 + 549 個）、`cargo test -p paint`（10 + 374 個）、`cargo test -p renderer --lib`（170 個）全部通過。
- `test.py reftest`（全部，168 個）：沒有和預期不同的。
- `test.py wpt css/css-text/ css/css-text-decor/ css/css-inline/ css/css-overflow/ css/cssom-view/ css/css-position/ css/css-transforms/ css/css-tables/ css/css-pseudo/ css/css-ui/ css/css-backgrounds/`：2804 個測試（23679 項），沒有和預期不同的；debug build 的交叉檢查開著。
- `test.py scenarios long-page` 通過。
- 整個階段做完時的檢查：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（63 個 binary，6730 個通過，1 個 ignored）。第一次跑 `cargo test --workspace` 時 `renderer` 的 `compositing::a_layer_is_known_by_what_it_starts_with` 失敗：它預期的是照 chunk 對的結果，照現在的做法改了（上面的「改的測試」）。

長的頁面（`details.md` 的「長的頁面」，同樣的頁面和量法；machopo 是 4c 的工作目錄，`perf` profile，加上同樣的暫時的計數，量完拿掉）。多量一種改法：

- **捲動**：每個 frame 用 `scrollTo` 往下捲 100 px。兩邊都是捲到離上次記錄的地方夠遠才重新 paint，約 6 個 frame 一次。item 是每次 paint 的，括號裡是其中新畫的（其他的從上一次拿）。

同一段裡很多行（4b 那一節的頁面；4b 的數字是那一節的，Chrome 同一天重量）：

| 頁面 | 改什麼 | item：4b → 4c | Chrome | paint 階段：4b → 4c | Chrome |
| --- | --- | ---: | ---: | ---: | ---: |
| 同一段 300 部分（14,452 px） | 顏色 | 2,101 → 701 | 595 | 1.12 → 0.50 | 0.37 |
| | 移動 | 2,101 → 699 | 594 | 1.54 → 0.69 | 1.46 |
| 同一段 3000 部分（144,052 px） | 顏色 | 21,001 → 701 | 595 | 5.62 → 0.51 | 0.52 |
| | 移動 | 21,001 → 699 | 594 | 10.19 → 0.69 | 3.58 |
| 同一段 10000 部分（480,052 px，約 2 萬行） | 顏色 | 70,001 → 701 | 595 | 20.01 → 0.56 | 0.87 |
| | 移動 | 70,001 → 699 | 594 | 35.47 → 0.94 | 8.75 |

很多段落（4b 的數字是那一節的，不同時段量的，和 4b 比看後面交錯量的；Chrome 是那一節的，2026-12-09）：

| 頁面 | 改什麼 | item：4b → 4c | Chrome | paint 階段：4b → 4c | Chrome |
| --- | --- | ---: | ---: | ---: | ---: |
| 合成的 300 段 | 顏色 | 567 → 563 | 468 | 0.43 → 0.51 | 0.47 |
| | 移動 | 564 → 562 | 468 | 0.70 → 0.84 | 1.72 |
| 合成的 3000 段 | 顏色 | 567 → 563 | 468 | 1.08 → 1.20 | 0.88 |
| | 移動 | 564 → 562 | 468 | 1.49 → 1.63 | 4.53 |
| 合成的 10000 段 | 顏色 | 567 → 563 | 468 | 2.99 → 3.28 | 2.37 |
| | 移動 | 564 → 562 | 468 | 3.94 → 3.86 | 14.18 |
| Gutenberg | 顏色 | 195 → 195 | 178 | 0.67 → 0.57 | 0.83 |
| | 移動 | 195 → 195 | 178 | 0.96 → 0.97 | 1.86 |

照 slice 分（4c，ms）：

| 頁面 | 改什麼 | `Paint`（記錄） | `PaintArtifactCompositor::Update`（分 layer） | `PrePaint` |
| --- | --- | ---: | ---: | ---: |
| 同一段 300 部分 | 顏色 | 0.17 | 0.30 | 0.01 |
| | 移動 | 0.44 | 0.24 | 0.01 |
| 同一段 3000 部分 | 顏色 | 0.20 | 0.29 | 0.01 |
| | 移動 | 0.45 | 0.23 | 0.01 |
| 同一段 10000 部分 | 顏色 | 0.28 | 0.27 | 0.01 |
| | 移動 | 0.71 | 0.22 | 0.01 |
| 合成的 300 段 | 顏色 | 0.24 | 0.25 | 0.01 |
| | 移動 | 0.51 | 0.23 | 0.08 |
| 合成的 3000 段 | 顏色 | 0.97 | 0.21 | 0.01 |
| | 移動 | 0.94 | 0.16 | 0.52 |
| 合成的 10000 段 | 顏色 | 3.08 | 0.17 | 0.01 |
| | 移動 | 1.98 | 0.12 | 1.75 |
| Gutenberg | 顏色 | 0.37 | 0.10 | 0.09 |
| | 移動 | 0.55 | 0.08 | 0.33 |

捲動（每個 frame 的是 60 個 frame 的平均，每次 paint 的是除以 paint 的次數；ms）：

| 頁面 | item：machopo | Chrome | 每個 frame：machopo | Chrome | 每次 paint：machopo | Chrome |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 同一段 300 部分 | 1,246（88） | 1,032（76） | 0.18 | 0.23 | 1.09 | 1.40 |
| 同一段 3000 部分 | 1,246（88） | 1,032（76） | 0.18 | 0.24 | 1.11 | 1.43 |
| 同一段 10000 部分 | 1,246（88） | 1,032（76） | 0.23 | 0.35 | 1.39 | 2.08 |
| 合成的 300 段 | 999（71） | 813（60） | 0.18 | 0.21 | 1.11 | 1.29 |
| 合成的 3000 段 | 999（71） | 813（60） | 0.34 | 0.32 | 2.07 | 1.93 |
| 合成的 10000 段 | 999（71） | 813（60） | 0.78 | 0.75 | 4.65 | 4.53 |
| Gutenberg | 483（38） | 423（35） | 0.23 | 0.29 | 1.38 | 1.74 |

- 同一段裡很多行的頁面，item 不再跟著長度（701 個，Chrome 595）：記錄範圍外的行不畫。換顏色時那一段整段沿用（判斷行的範圍和上次一樣），移動時重畫範圍裡的行。還跟著長度的是逐行判斷：記錄那一步 10000 部分（約 2 萬行）比 300 部分（約 600 行）多 0.11 ms（換顏色，沿用時查行上的元素有沒有要重畫的、outline phase 判斷每一行，約 6 ns 一行）和 0.27 ms（移動，line phase 也判斷每一行，約 14 ns 一行）。Chrome 也跟著長（換顏色 0.37、0.52、0.87 ms），Blink 也逐行判斷（`BoxFragmentPainter::PaintLineBoxChildItems`）。
- 捲動時兩次都畫的行照搬，每次 paint 新畫的 item 和 Chrome 差不多（同一段 88 對 76，很多段落 71 對 60）。

逐行沿用關掉再量（README 的第 24 條；4c 的記錄放進 `Box` 之前的 build，只差逐行沿用；同一段裡很多行，捲動；ms）：

| 頁面 | 每次 paint 新畫的 item：逐行沿用 → 關掉 | 每次 paint | `Paint`（記錄）每個 frame |
| --- | ---: | ---: | ---: |
| 同一段 300 部分 | 88 → 1,245 | 1.09 → 1.96 | 0.08 → 0.22 |
| 同一段 3000 部分 | 88 → 1,245 | 1.18 → 2.13 | 0.11 → 0.24 |
| 同一段 10000 部分 | 88 → 1,245 | 1.43 → 2.01 | 0.15 → 0.25 |

關掉時記錄的範圍一動，跳過了行的那一段範圍裡的行整個重畫：每次 paint 多畫 1,157 個 item，慢 0.58 到 0.95 ms，所以留著。

很多段落的頁面上 4c 比 4b 慢。兩個 build 在同一個時段交錯量（輪流各跑 5 次，每個 frame 的 ms 取中位數，括號裡是 5 次的範圍）：

| 頁面 | 改什麼 | slice | 4b | 4c |
| --- | --- | --- | ---: | ---: |
| 合成的 3000 段 | 顏色 | `Paint` | 0.81（0.79–0.91） | 0.97（0.89–1.04） |
| 合成的 10000 段 | 顏色 | `Paint` | 2.75（2.70–2.90） | 3.03（2.92–3.08） |
| | 移動 | `Paint` | 1.97（1.86–2.07） | 1.99（1.98–2.15） |
| | 移動 | `PrePaint` | 1.70（1.59–1.85） | 1.88（1.80–1.92） |
| Gutenberg | 顏色 | `Paint` | 0.40（0.37–0.44） | 0.41（0.38–0.43） |

4b 只加一個不讀的欄位，同樣交錯量（合成的 10000 段，ms）：

| 4b 加上 | `BoxFragment` | 換顏色的 `Paint`：4b → 加上之後 | 移動的 `PrePaint`：4b → 加上之後 |
| --- | --- | ---: | ---: |
| `layout_box: u32` | 360 → 368 bytes | 2.67 → 2.90 | 1.66 → 1.93 |
| `layout_box: u8`（塞進最後的空隙） | 360 → 360 bytes | 2.73 → 2.60 | 1.74 → 1.66 |

- 只加 `u32` 就有和 4c 差不多的退步，加大小不變的 `u8` 反而快一點：不是 4c 多做了事，是東西放的位置。取樣（`perf`，同樣的條件，`paint_with` 底下）4b 對 4c：cycle 樣本 684 → 750（+9.6%），指令 605 → 626（+3.5%）；cycle 多得比指令多，多出的集中在讀盒子欄位的指令上（例如 `background` 開頭讀 `role`）。
- 照 `offset_of!` 算每個欄位在 `Arc<BoxFragment>` 裡落在哪一條 cache line：兩版都在 mimalloc 384 bytes 的格子裡（376、384 bytes），不管格子從 cache line 的哪裡開始，每個盒子讀到的 cache line 兩版一樣。是資料還是程式碼的排列造成的，沒有分出來。
- 使用者決定接受（README 的第 25 條）。

驗收表最後一項（長的頁面上 paint 的時間不跟著文件的長度走）：兩種長的頁面上記錄的 item 和分 layer 都不再跟著長度，捲動時每次 paint 新畫的和 Chrome 差不多。還跟著長度的是走訪，Chrome 也一樣：很多段落時記錄那一步走每個盒子（4b 那一節），同一段裡很多行時逐行判斷。移動時都比 Chrome 快；捲動時差不多（很多段落的 3000、10000 段慢 0.02、0.03 ms 一個 frame）；換顏色時很多段落的比 Chrome 慢（10000 段 3.28 對 2.37 ms，Chrome 是 2026-12-09 量的），是記錄那一步走每個盒子的成本（4b 那一節的取樣）。

Speedometer（使用者要量，2026-12-10）。4a 的 commit `d3b6c770` 對 4c 的 `42d39e5d`：4b 做完時沒有量，這是 4b 和 4c 合起來的。輪流各三次，每次 10 個 iteration；各 suite 取三次的中位數。

時間（`bench.py speedometer --against d3b6c770`）：

- 20 個 suite 合計 706.5 → 697.7 ms（−8.8），幾何平均 −1.7%。
- 三次的範圍分得開的是 Editor-TipTap 34.6 → 31.4（−9.2%；每次 34.4、34.8、34.5 對 31.5、31.4、31.5）和 TodoMVC-Svelte-Complex-DOM 12.9 → 11.9（−7.8%）。其他的 Complex-DOM 和 NewsSite-Nuxt 也是三次的中位數都變快（−0.6% 到 −5.2%），範圍重疊。
- 記憶體 −4.3% 到 +5.5%，沒有一致的方向。

取樣（`--against d3b6c770 --sample`，renderer main thread 在計時區間裡的 cycle 和指令，每一百萬個一個樣本；各 suite 三次的中位數相加）：

| 部分 | cycle | 指令 |
| --- | ---: | ---: |
| 整套 | 34670 → 34261 | 83050 → 81994 |
| `FrameView::paint` | 1704 → 1277 | 2579 → 1571 |
| 其中記錄（`paint_with`） | 914 → 647 | 1215 → 677 |
| 其中分 layer（`PaintArtifactCompositor::update`） | 442 → 320 | 787 → 522 |
| 分 layer 裡記下每個 item 的 id 和範圍（`PaintedLayer`） | 107 → 56 | 194 → 111 |
| 分 layer 裡的 raster invalidation（`PaintedLayer::invalidation`） | 33 → 32 | 53 → 34 |
| hit test（`paint::hit_test`：paint 時算的區域和事件的） | 153 → 110 | 467 → 305 |
| pre-paint（`FrameView::update_pre_paint`） | 544 → 538 | 571 → 568 |
| layout（`BoxTree::layout`） | 3114 → 3164 | 6628 → 6681 |
| 其中 ink（`layout::ink`） | 77 → 100 | 250 → 264 |

- paint 少的都在第 3 段留給第 4 段的 suite，內容在使用者捲得動的容器裡：Editor-TipTap 194 → 55（`Painter::text_run` 的指令 237 → 26）、NewsSite 兩個 338 → 232、Complex-DOM 六個 725 → 537（paint 時算的 frame 歸屬區域少了大半，`frame_attribution_region` 的指令 98 → 28）。
- 其他 11 個 suite 的 paint 447 → 453（+1.3%），整套的 pre-paint 544 → 538：4c 多的（`DisplayItem` 大 16 bytes、item 照 id 在整個 layer 裡對、`BoxFragment` 大 4 bytes）在 Speedometer 上看不出來。
- layout 多 50（+1.6%，整套的 0.14%）：其中 23 是 `layout::ink`（每一行的範圍，都在建 fragment 裡，建 fragment 的其他部分持平），其餘分散，在雜訊裡。整套少 409（−1.2%），在同一個版本兩次的差（第 3 段量到 424）裡面；分開看，paint 少的（−427）和 layout 多的都在預期的地方。

每次 paint 記錄多少（和第 3 段同一套：暫時的計數寫成 trace 的 mark，量完還原；`bench.py speedometer --trace --browser machopo`，計時區間裡每個 iteration 的合計）。之前是第 3 段做完時的 trace（4a 不改記錄的東西），Chromium 也是那次的：

| suite（每個 iteration） | 新記錄的 item | Chromium | artifact 裡的 item | 走過的盒子 | 裁掉的盒子 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Editor-TipTap | 4009 → 513 | 488 | 4053 → 563 | 625 → 140 | 0 → 447 |
| NewsSite 兩個 | 2174–2208 → 1179–1224 | 1462–1507 | 2249–2250 → 1252–1266 | 2310–2367 → 1228–1276 | 0–2 → 336–344 |
| Complex-DOM 的六個 | 69–76 → 69–73 | 52–64 | 2478–2493 → 852–867 | 100–126，不變 | 293–479，不變 |
| 其他十一個 | 差不多不變 | | | | |
| 20 個合計 | 14678 → 9193 | 7483 | 30110 → 14872 | 7317 → 4658 | 4386 → 5513 |

- 第 3 段留給第 4 段的三種都裁了：TipTap 和 CodeMirror 的 `#editor`、NewsSite 的 `#page` 和 Complex-DOM 外面那一大片 DOM 的 `.tree-area`，都是使用者捲得動、成為 layer 的容器，範圍外的盒子照它們的記錄不記錄。TipTap 新記錄的 item 和 Chromium 差不多，NewsSite 的比 Chromium 少；Complex-DOM 新記錄的本來就差不多，artifact 裡的 item 從約 2480 個變約 855 個（第 3 段的粗略實驗約 790），沿用時複製的、分 layer 和 hit test 的區域跟著少（hit test 的對象 7237–7278 → 1993–2035）。CodeMirror 的 `#editor` 裡沒有記錄的範圍外的盒子，不變。
- trace 上 `Paint` 的 slice 每個 iteration 合計 19.75 → 13.49 ms。

### 整份做完時

2026-12-10，Linux x86-64，Fedora 45，AMD Ryzen AI 9 HX 370。

**檢查**：

- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（63 個測試 binary，6730 個通過、1 個 ignored）在最後一個改程式的 commit（`42d39e5d`）上通過，之後只改文件。`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 通過。
- 情境全部（`test.py scenarios`，debug build）118 次通過，交叉檢查沒有觸發：4c 的 item 的 id（行尾那一格、caret、選取）和每一行的 ink 在選取、caret、編輯這些 WPT 少碰到的狀態下也對。
- 真的視窗裡（`test.py scenarios --window`，Wayland，AMD Radeon 890M 的 Vulkan）跑捲動和選取的十一個：`long-page`、`wheel`、`selection`、`caret-editing-host`、`caret-inactive`、`rtl-scroll`、`sidebar-scroll`、`scroll-anchoring`、`position-sticky`、`fixed-into-view` 通過，`caret` 被 runner 跳過（它讓游標閃）。截圖看過，machopo 的 log 沒有警告和錯誤。
- merge 前 rebase 到 `main`（`dbae6a50`：taffy 換到 `6f90b06e`，加上 backdrop-filter、CSS sizing、`XMLHttpRequest`、IndexedDB）。衝突在文件和 `DisplayItemKind`（兩邊各加了一種 item）；4c 的 `push` 改收 `Drawing`（item 屬於哪個 layout box、哪一行由 painter 補上），`main` 新加的 backdrop-filter 的佔位 item 照著改寫。每個改程式的 commit 都編得過（`cargo check --workspace --all-targets`）。之後上面這幾項再跑一次：`cargo fmt --check`、clippy、`cargo test --workspace`（65 個測試 binary，6850 個通過、1 個 ignored）、`sanity.py` 的七項；WPT 的 `css/filter-effects`、`css/css-sizing`（`main` 新加的，這之前沒有在 cull rect 底下跑過）和 `css/css-overflow`、`css/cssom-view`、`css/css-position`、`css/css-transforms`，reftest 全部，情境全部（debug build，交叉檢查沒有觸發），視窗裡的那十個：都通過，除了三個在 `main` 上單獨跑也一樣失敗、和這份 RFC 無關的。`css/filter-effects/drop-shadow-clipped-001.html` 和 `will-change-blur-filter-under-clip.html` 畫出來像是 filter 的輸入先被它外面的 clip 裁過（paint 這一步兩頁要畫的都記錄了），沒有在這裡改。情境 `scroll-anchoring`：`main` 在 about:demo 的那一段後面加了幾段，頁面變長，捲到按鈕時它上面的盒子出了畫面，按鈕的 script 用 `elementFromPoint` 讀不到盒子的第一行；情境改成捲到盒子，另外一個 commit。
- backdrop-filter 不放寬 cull rect：它讀的背景由 compositor 裁在元素的 border box（含圓角）裡、邊緣照鏡像補，不讀外面的（Blink 的 `CullRectUpdater` 的 `ShouldUseInfiniteCullRect` 也只看 `filter`，`PaintLayer::ComputeHasFilterThatMovesPixels` 不算 backdrop-filter；2026-12-10 讀），寫在 `docs/architecture.md` 的「快取和增量：加新東西時要跟著改的地方」。它讓盒子成為 stacking context（`is_stacking_context`），fragment 上的 bit 照它；只改它的 style 也重建 fragment。

**Speedometer**：各段分開量的，每次兩邊輪流各三次、每次 10 個 iteration，各 suite 取三次的中位數（細節在各段）。

| 段 | 比的兩個版本 | 20 個 suite 合計（ms） | 幾何平均 | `FrameView::paint` 的 cycle 樣本 |
| --- | --- | ---: | ---: | ---: |
| 1、2 | `7d8cdb9e` → 第 2 段做完 | 只取樣：整套 cycle +0.2% | | |
| 3 | `e37142b9` → 第 3 段做完 | 720.3 → 714.5 | −1.4% | 2066 → 1753 |
| 4a | `226c245e` → `d3b6c770` | 704.3 → 702.6 | −0.1% | 1744 → 1705 |
| 4b、4c | `d3b6c770` → `42d39e5d` | 706.5 → 697.7 | −1.7% | 1704 → 1277 |

- 各段相乘（沒有拿開始前和做完的直接比一次）：幾何平均約 −3.2%，`FrameView::paint` 的 cycle 樣本約 −38%。粗略的實驗（可見範圍以下全部不畫）估的上限是 −4.7%。
- 同一個版本量兩次，整套的 cycle 樣本差到 424 個、時間差到 4.6 ms（`e37142b9` 的 715.7 和 720.3 ms），所以每一段的時間只看三次的範圍分得開的 suite：第 3 段是 TodoMVC-WebComponents、TodoMVC-Vue、TodoMVC-Angular-Complex-DOM（−3% 到 −6%），4b 和 4c 是 Editor-TipTap（−9.2%）和 TodoMVC-Svelte-Complex-DOM（−7.8%），都變快。paint 的樣本每一段都分得出來。
- layout 多的：第 1、2 段的 ink 約是整套 cycle 的 0.6%（`measureText` 改查同一份，少約 0.4%），4c 每一行的範圍再多約 0.07%。

每次 paint 新記錄的 item（每個 iteration，計時區間裡；暫時的計數寫成 trace 的 mark，量完還原；開始時和 Chromium 是動機那次的 trace）：

| suite | 開始時 | 第 3 段做完 | 做完 | Chromium |
| --- | ---: | ---: | ---: | ---: |
| Complex-DOM 的六個 | 679–775 | 69–76 | 69–73 | 52–64 |
| 其他的 TodoMVC 六個 | 374–770 | 57–74 | 59–74 | 58–68 |
| NewsSite 兩個 | 2175–2194 | 2174–2201 | 1179–1224 | 1462–1507 |
| Editor-TipTap | 4009 | 4007 | 513 | 488 |
| Perf-Dashboard | 282 | 185 | 185 | 140 |
| 20 個合計 | 21585 | 14668 | 9193 | 7483 |

- 第 3 段裁了 `scrolling="no"` 的 iframe 裡看不到的 todo，第 4 段裁了使用者捲得動的容器裡的：TipTap 和 CodeMirror 的 `#editor`、NewsSite 的 `#page`、Complex-DOM 外面那一大片 DOM 的 `.tree-area`。
- Complex-DOM 的 artifact 裡的 item（沿用時複製的、分 layer 和 hit test 的區域跟著走）每個 iteration 約 3150 → 2480 → 855。
- 剩下比 Chromium 多最多的是 React-Stockcharts-SVG（2729 對 821）：裁掉的盒子是 0，圖都在看得到的地方，多的不是範圍的事，沒有查。

**長的頁面**（`details.md` 的「長的頁面」，每個 frame 的 paint 階段：pre-paint、記錄、分 layer，ms；「開始時」是 2026-12-09 的 `fdc57b2d`，同一段裡很多行的頁面那時沒有量，用 4b 的，記錄的 item 和開始時一樣是整段；Chrome：很多段落的是開始時量的，同一段裡很多行的是 4c 時量的）：

| 頁面 | 改什麼 | item：開始時 → 做完 | Chrome | paint 階段：開始時 → 做完 | Chrome |
| --- | --- | ---: | ---: | ---: | ---: |
| 合成的 300 段（17,744 px） | 顏色 | 2,071 → 563 | 468 | 1.10 → 0.51 | 0.47 |
| | 移動 | 2,071 → 562 | 468 | 1.88 → 0.84 | 1.72 |
| 合成的 3000 段（177,044 px） | 顏色 | 20,701 → 563 | 468 | 6.94 → 1.20 | 0.88 |
| | 移動 | 20,701 → 562 | 468 | 13.60 → 1.63 | 4.53 |
| 合成的 10000 段（590,044 px） | 顏色 | 69,001 → 563 | 468 | 25.76 → 3.28 | 2.37 |
| | 移動 | 69,001 → 562 | 468 | 48.54 → 3.86 | 14.18 |
| Gutenberg（55,893 px） | 顏色 | 2,819 → 195 | 178 | 1.82 → 0.57 | 0.83 |
| | 移動 | 2,819 → 195 | 178 | 3.35 → 0.97 | 1.86 |
| 同一段 10000 部分（480,052 px，約 2 萬行） | 顏色 | 70,001 → 701 | 595 | 20.01 → 0.56 | 0.87 |
| | 移動 | 70,001 → 699 | 594 | 35.47 → 0.94 | 8.75 |

- 記錄的 item 和分 layer 不再跟著文件的長度。移動時都比 Chrome 快；每個 frame 捲 100 px 時差不多（4c 那一節的「捲動」）；不到兩個畫面高的頁面（合成的 30 段）和開始時一樣（4b 量的）。
- 還跟著長度的是走訪：很多段落時記錄那一步每個子盒子判斷一次、記下被裁掉的（4b 那一節的取樣），同一段裡很多行時每一行判斷一次。Chrome 也是，但很多段落的頁面換顏色時 machopo 比它慢（10000 段 3.28 對 2.37 ms）；直接找到第一個畫得到的子盒子和行列在 README 的「之後的可能」。
- 很多段落的頁面上 4c 比 4b 慢約一成，是東西放的位置，使用者接受（4c 那一節，README 的第 25 條）。

### merge 之後重新取樣（2026-12-10，Linux x86-64，Fedora 45，AMD Ryzen AI 9 HX 370）

整套 Speedometer 和兩邊的取樣（使用者要求），merge 之後的 `main`（`b7d115cf`），同一天接連量；`docs/performance-gaps.md` 照它改寫。`bench.py speedometer`（10 個 iteration）、`--sample --iterations 5`、`--sample --browser chrome --iterations 5`（Fedora 的 Chromium 158.0.8127.88）。

- 計時：machopo 704.2 ms／iteration、Chrome for Testing 152 677.3 ms，各 suite 比值的幾何平均 1.061（2026-12-08 是 711.1 對 671.5，1.09）。
- 沒有 PGO 的 Chromium 不取樣時 829.1 ms，machopo 對它的幾何平均 0.883（2026-12-08 是 0.895）；它對 Chrome for Testing 每個 suite 1.07 到 1.46 倍，幾何平均 1.202。
- paint 這一類 47.0 → 34.7 ms（Chromium 48.0 → 50.5）；照 Chrome for Testing 的時間換算，差 +9.1 → −5.7。Chromium 的 paint 裡有 6.6 ms 是 Skia 替文字量 glyph（`ShapeResultView::ComputeInkBounds` 和 HarfBuzz 的 advance 呼叫的），machopo 對應的在文字和 box layout。
- layout 之後的工作照階段（樣本的 stack 上碰到的第一個階段，machopo 在 `update_lifecycle_and_layers` 底下、Chromium 在 `RequestMainFrameUpdate` 底下；Chromium 的 pre-paint 連同 `PaintLayer::UpdateDescendantDependentFlags`；取樣本身的不算），ms：

| 階段 | 2026-12-08 | 這次 | Chromium |
| --- | ---: | ---: | ---: |
| pre-paint | 7.2 | 7.2 | 23.3 |
| 記錄 display item | 26.5 | 16.7 | 20.2 |
| 分 layer、raster invalidation | 10.5 | 6.7 | 7.3 |
| scroll hit test 和 frame 歸屬的區域 | 2.6 | 1.4 | 0.7（在上一列裡） |
| 其他 | 1.5 | 1.9 | 4.0 |
| 合計 | 48.3 | 33.9 | 54.7（2026-12-08 是 57.5） |

- 記錄：`text_run` 2.7 → 0.6、`background` 2.6 → 1.1、`memmove` 1.9 → 0.8 ms（樣本最裡面的函式）；丟掉上一次的 `Subsequence` 2.1 沒有變；判斷 cull rect 本身 0.8。分 layer：重建 display list 4.5 → 3.1，raster invalidation 3.35 → 2.0。區域：`frame_attribution_region` 2.0 → 0.9。
- 其他類別兩次之間也動了幾 ms，Chromium 這一側（同一個 binary）也是：box layout 77.0 → 73.5、DOM 83.2 → 87.5、GC 19.7 → 16.9。machopo 的 box layout 63.3 → 65.4 裡約 1 ms 是 layout 時量的墨水範圍（`layout::ink`），文字的 `fragments_sharing` 2.9（2026-12-07）→ 4.4 是逐 glyph 讀墨水範圍的迴圈 inline 在裡面（第 2 段那一節）。
- 兩次之間 `main` 上還加了 taffy 0.16.1 和 CSS sizing、backdrop-filter、`XMLHttpRequest`、IndexedDB 等，合計的變化不全是這份 RFC 的；它自己前後互比的是上面的「Speedometer」（幾何平均約 −3.2%）。
- 順帶看到、沒有改的：「other」裡 1.0 ms 是每次跑完 DOM 的 task 找要抓的樣式表時，先替每個 frame 把 DevTools token 寫成十六進位的字串（`Frames::send_sheet_fetches` 呼叫 `fmt_hex_token`），沒有要抓的也寫。

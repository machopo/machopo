# RFC 0181 的進度：paint 只記錄看得到的範圍（cull rect）

開始日期：2026-12-09

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 文字真正的 ink 範圍 | 做完 | 2026-12-09 |
| 2. 盒子的 ink 範圍存在 fragment 上 | 還沒開始 | |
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
| paint 記錄的每個 item 都在它的 fragment 的 ink 範圍裡 | debug build 的交叉檢查，整套測試 |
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

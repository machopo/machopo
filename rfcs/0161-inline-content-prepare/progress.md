# RFC 0161 的進度：行內內容的準備

開始日期：2026-12-05

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 字詞拼回一段 | ✅ | 2026-12-05 |
| 2. 段落快取不命中時的分析 | ✅ | 2026-12-05 |
| 3. 重建行內內容時重讀、重建的東西 | ✅ | 2026-12-05 |
| 4a. 讀的邊界 | ✅ | 2026-12-05 |
| 4b. 簡單的行找行尾；內容寬度 | ✅ | 2026-12-06 |
| 4c. 一行的 run 和 fragment | ✅ | 2026-12-06 |
| 4d. 真的排版時不必要的內容寬度 | ✅ | 2026-12-06 |
| 5a. 位置換成文字位移 | ✅ | 2026-12-06 |
| 5b. 分析的結果不建每個字元一筆 | ✅ | 2026-12-06 |
| 5c. glyph 一筆 8 byte、cluster 不另外存 | 🚧 | |
| 5d. text node 的字元表照範圍存 | | |
| 5e. 收尾：拿掉舊的表；整套量測 | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 以字為單位 shaping 的結果和整段 shaping 的相同（run、cluster、glyph 逐項） | `cargo test -p text`（`shape_words`、`shape_words_space` 逐項比對；debug build 每次用到字詞快取都再整段 shaping 一次比對）、`cargo test -p layout`、`python3 scripts/test.py reftest`、`python3 scripts/test.py wpt css/css-text css/css-fonts` |
| 簡單的文字一趟分析出來的和一趟一趟分析的相同（每個字元的 byte、script、level 和旗標） | `cargo test -p text analysis`（範圍裡的每個字元單獨、夾在字母中間、全部排在一起各比對一次；debug build 每次走這條路都比對）、`cargo test -p layout`、reftest、`css/css-text`、`css/css-fonts` 的 WPT |
| 重建行內內容時不重做的四項結果不變：metrics 和重讀的相同（debug build 每次用到留著的都重讀比對）、收集出來的文字、run、tag 和來源位置 | `cargo test -p text fonts`、`cargo test -p text font_service`、`cargo test -p layout`（`collapse_white_space` 的 unit test、`shaping`）、reftest、`css/css-text`、`css/css-fonts` 的 WPT |
| 讀 shaping 的結果只經過 `text` 的問法，讀到的和原本直接拿表的相同 | `cargo test -p text shape_read`（位置、一個和一段 cluster、旗標、glyph、spacing、grapheme、方向、run 的開頭）、`cargo test -p layout`（`TextStyles` 的 unit test；排成行、fragment、SVG 文字的既有測試）、reftest、`css/css-text`、`css/css-fonts` 的 WPT |
| 一段普通的 cluster 一次處理，排出來的行和內容寬度與逐個 cluster 的相同 | debug build 的每一行、每次量內容寬度都比對（`cargo test -p layout`、reftest、WPT 都走到）；`cargo test -p layout plain_clusters`、`a_stretch`（哪些 cluster 一次處理、哪些逐個）；`cargo test -p text shape_read`（`plain_clusters`） |
| 沒有 atomic inline 的內容，兩個內容寬度只走一遍 | `cargo test -p layout content_is_gone_over_once_for_both_content_widths` |
| 同一個 shaped run、同一個樣式的文字 fragment 共用一份紀錄，重新斷行時不重做；樣式或 shaped text 換了才重做 | `cargo test -p layout text_fragments`（`LayoutUpdate` 的 `text_runs_made`、`space_advances_read`）；debug build 每次取用留著的那一份都重做一份比對 |
| 一個 run 在它的 text node 裡的頭尾、cluster 的位置，從上一次查到的地方找起，和整張表的二分搜尋相同 | debug build 每次查都比對；`cargo test -p layout a_text_sources_characters_are_looked_for_from_the_last`（每個起點、每個 byte 的結果，和搜尋了多少字元） |
| taffy 給了寬度的盒子真的排版時不量內容寬度；沒有 atomic inline 和 float 的內容，高度變了不重量、不重斷行；排出來的結果和可捲動溢出範圍不變 | `cargo test -p layout content_is_gone_over_once_for_both_content_widths`、`what_shrinks_to_fit_breaks_its_lines_at_its_width`、`a_stretched_items_atomic_inlines_are_sized_of_its_height`；`css/css-overflow`、`css/css-flexbox`、`css/css-grid`、`css/css-sizing` 的 WPT |
| 文字裡的位置是 byte 位移：在某個位置的 cluster 是從那裡或之後開始的第一個；帶的提示不對（另一次 shaping 的）或沒有時結果相同；一份文字自己給的位置不必搜尋 | `cargo test -p text shape_read`（`a_position_is_a_byte_of_the_text`）；debug build 每次查都和整張表的二分搜尋比對、每段文字 shaping 完檢查前提；`cargo test -p layout`、reftest、WPT 走到 |
| 兩個文字 fragment 照值比較 | `cargo test -p layout text_fragments_are_compared_by_value` |

## 做過的檢查

### 第 1 段：字詞拼回一段（2026-12-05，Linux x86_64）

**新的測試**（`crates/text/tests/it/shape_words.rs`；每個都把以字為單位的結果和另一個關掉字詞那條路的 `ShapeContext` 整段 shaping 的逐項比對：run、cluster、glyph、variation 的座標）：

- `a_word_met_again_goes_in_where_it_is_in_the_text`：留著的字換了位置（前面有兩個 byte 的字元，byte 和字元的位移不一樣），cluster 的三個範圍和 run 的範圍。
- `a_word_kept_at_one_size_is_not_the_word_at_another`：兩個字級的兩個 segment，各自的空白和字；第二個 run 的 cluster 和 glyph 接在第一個後面。
- `a_word_in_two_fonts_is_kept_as_its_runs`：一個字裡兩種字型（做出來的字型加 Ahem），留著之後再遇到。
- `words_shaped_again_with_the_one_before_replace_what_they_were`：空白兩邊一起重新 shaping 時換掉原本接上的，scale 不是 1 時也是。
- `words_shaped_again_in_a_later_run_leave_the_runs_before_it`：第二個 run 裡的重新 shaping（run 的第一個字、run 的前兩個字）不動到前一個 run。
- `a_kept_word_joins_by_its_own_font`：兩種字型各自的 `space_reach`，留著的字照自己字型的。
- `a_segment_s_first_character_counts_for_where_its_words_start`：segment 以空白、以 object 開頭；帶 mark 的空白不是單一個空白。
- `a_shaped_text_has_room_for_its_characters_up_front`：glyph 和 cluster 的容量等於字元數。

**mutation test**（`mutants-1.toml`，37 條）：全部抓到。第一次跑有 2 條沒抓到，補了測試之後抓到：重新 shaping 的那一段沒乘上文字的 scale（沒有 scale 不是 1 又會重新 shaping 的測試；補在 `words_shaped_again_with_the_one_before_replace_what_they_were`）、留著的字用第一個字型的 `space_reach`（原本的測試裡只有空白那一步看得出差別，補了「空白後面的字」的 kerning；`a_kept_word_joins_by_its_own_font`）。

**設計上比預期簡單的一處**：原本打算在接的時候重算每個字最後幾個 cluster 的「是不是 grapheme 的結尾」（要看字後面的字元）；讀 `itemize` 之後確認 segment、字和字裡每個字型的那一段都只在 grapheme 的邊界切開，字後面一定是 grapheme 的開頭，所以不用重算，改成 debug assert 守著這個前提。

**計時**（臨時的測試，沒有 commit：系統的 Liberation Sans 13px，每輪 49 萬 byte、約 4740 段沒看過的段落、14.3 萬個字全部在字詞快取裡；`cargo test --release`，glibc 的配置器，取 11 輪裡最快的）：

| | 每輪 ms |
| --- | --- |
| 之前 | 30.6 |
| 字詞快取存做好的 cluster、直接接進 `ShapedText` | 27.5 |
| 加上分析的結果不複製、glyph 和 cluster 先留好空間 | 22.7 |
| 加上空白每個 segment 查一次、字帶著 `space_reach` 的號碼、切字不配置、雜湊表的值是 `SmallVec` | 19.3 |

Noto Sans 是 18.9 ms。剩下的 19 ms 裡分析和 ICU 的查找約四分之一（第 2 段）、配置約五分之一。這個計時的 build 設定和配置器都和 Speedometer 的不一樣，不能直接換算。

**Speedometer**（`bench.py speedometer --against main --runs 5`，`main` 是 `8c7ee1f6`，這一段是 `fd237e75`；兩個版本輪流跑，每次 10 個 iteration，中位數和範圍）：

| | `main` | 第 1 段 | 變化 |
| --- | --- | --- | --- |
| Editor-TipTap，ms | 77.4（76.7–78.3） | 69.6（68.8–70.1） | −10.2% |
| 其他 19 個 suite 合計，ms | 782.3 | 780.8 | −0.2%（每個都在 ±1.5% 以內） |
| 20 個 suite 合計，ms | 859.7 | 850.4 | −1.1%（幾何平均 −0.9%） |
| Editor-TipTap 的尖峰記憶體 | 501 MB | 477 MB | −4.6% |

TipTap 對 Chrome（46.1 ms）從 1.68 倍到 1.51 倍。其他 suite 的尖峰記憶體在 −1.5% 到 +3.8% 之間，NewsSite-Next 是 461 → 493 MB（renderer 290 → 318 MB）：同一份程式（`main` 就是上一份 RFC 做完的樣子）在上一次量測裡 renderer 是 317 MB，這個 suite 的尖峰在兩個值之間跳，不是這一段造成的。

**取樣**（同一天，`bench.py speedometer --sample --browser machopo --suites Editor-TipTap`，每個 iteration 的 ms；「之前」是 RFC 的 `details.md` 的「準備裡面」）：

| Editor-TipTap | 之前 | 第 1 段之後 |
| --- | --- | --- |
| 準備（`InlineContent::new`） | 35.4 | 27.8 |
| 　`shape_words` | 18.1 | 11.1（自己 4.0；`WordRuns::push` 4.9，其中 `append_word` 1.6；shaping 沒看過的字 1.5；選字型 0.5） |
| 　分析 | 5.7 | 5.8 |
| 　`InlineContent::new` 自己 | 3.8 | 3.7 |
| 最小和最大內容寬度 | 4.7 | 4.5 |
| 排成行 | 10.0 | 10.3 |
| 合計（對 Chrome 的 20.0） | 50.5 | 43.1 |

`shape_words` 的目標是 Chrome 整段 shaping 的 8 ms 上下，做到 11 ms（其中 1.5 ms 是真的在 shaping 沒看過的字）。剩下的是每個字查一次雜湊表和比對文字、看空白兩邊要不要一起 shaping（每個字查兩三次 glyph 的 bit）、複製 cluster：每一項都是一兩 ms，沒有再往下做。

**跑過的檢查**：`cargo test -p text -p layout -p paint -p renderer`、`cargo fmt --check`、`cargo clippy -p text -p layout --all-targets -- -D warnings`、`sanity.py` 的七項、`test.py reftest`（168 個）、`test.py wpt css/css-text css/css-fonts`（7301 個檢查），都沒有非預期的。

### 第 2 段：段落快取不命中時的分析（2026-12-05，Linux x86_64）

**新的測試**（`crates/text/src/analysis/mod.rs` 的 unit test；`analyzed` 這個 helper 每次都把 `analyze` 的結果和一趟一趟分析的 `analyze_each` 比對，release build 也比）：

- `a_plain_text_s_characters_are_what_each_pass_finds_of_them`：範圍裡的 650 個字元，每個單獨、夾在兩個 `a` 中間，各在 LTR 和 auto 的 base direction 下；全部排成一段、倒過來排成一段。數量寫死，範圍多一個少一個都會錯。
- `a_text_with_another_character_is_not_a_plain_one`：範圍外面緊鄰的（U+0250、U+200F、U+202A–U+202E、U+204F）和每一種不該有的（別的 script、combining mark、ZWJ、emoji、箭頭、inline object）共 19 個字元，單獨、在文字的前面和後面，都不走那條路。
- `a_plain_text_is_one_under_a_direction_from_left_and_no_word_boundaries`：base direction 是 RTL、要 word boundary 時不走，結果照原本的。
- `a_plain_text_s_characters_have_their_bytes_breaks_and_flags`：一段有兩個、三個 byte 的字元的文字，寫死每個旗標落在哪些字元、斷行機會的 byte 位置、CR LF 的 grapheme。
- `a_plain_text_takes_its_breaks_under_each_rule`：`break-all`、每個字元各有規則時的斷行機會；同一個 `Analyzer` 先後用兩種規則。
- `an_empty_text_has_its_direction_s_level`：空的文字三種 base direction 的 level，不查斷行、不算一趟的那條路。

**mutation test**（`mutants-2.toml`，41 條）：全部抓到，沒有補測試。分類：範圍（6）、旗標（13）、CR LF 的 grapheme（4）、斷行機會（3）、填的內容（3）、什麼時候走（6）、空的文字（3）、每種規則的 segmenter（3）。「segmenter 每次都重建」結果一樣、只是慢，記在 `docs/test-gaps.md`。

**和原本說的不一樣的一處**：說的是「一趟做完」，做出來是兩趟：斷行的表（`line_table::line_breaks`）還是在前面自己走一趟。它照字走、表決定不了的字整個交給 ICU4X，和每個字元填一筆的迴圈合不起來；併起來記在 RFC 的「之後的可能」。

**計時**（和第 1 段同一個臨時的測試，沒有 commit）：每輪 19.3 → 13.4 ms（三次：13.8、13.4、14.0）；分析在取樣上約 15%，2 ms 上下。

**Speedometer**（`bench.py speedometer --against main --runs 5`，`main` 是 `8c7ee1f6`，這一段是 `9d7e6fdc`，所以是第 1、2 段合計；中位數和範圍）：

| | `main` | 第 1、2 段 | 變化 | 只有第 1 段時 |
| --- | --- | --- | --- | --- |
| Editor-TipTap，ms | 77.4（76.6–78.3） | 66.9（66.4–67.8） | −13.6% | 69.6 |
| 其他 19 個 suite 合計，ms | 780.9 | 779.5 | −0.2%（每個都在 ±2% 以內） | 780.8 |
| 20 個 suite 合計，ms | 858.3 | 846.4 | −1.4%（幾何平均 −0.9%） | 850.4 |
| Editor-TipTap 的尖峰記憶體 | 499 MB | 481 MB | −3.6% | 477 MB |

這一段在 TipTap 上是 69.6 → 66.9 ms（−2.7），和估計的「分析 5.8 → 3 ms 上下」相符。TipTap 對 Chrome（46.1 ms）是 1.45 倍，還差約 21 ms。其他 suite 的尖峰記憶體在 −2.3% 到 +2.4% 之間。

**跑過的檢查**：`cargo test -p text -p layout -p paint -p renderer`、`cargo fmt --check`、`cargo clippy -p text -p layout --all-targets -- -D warnings`、`sanity.py` 的七項、`test.py reftest`（168 個）、`test.py wpt css/css-text css/css-fonts`（7301 個檢查），都沒有非預期的。

### 第 3 段：重建行內內容時重讀、重建的東西（2026-12-05，Linux x86_64）

**新的測試**：

- `text` 的 `font_service`：`a_text_asks_for_the_fallbacks_of_its_scripts_once`、`a_text_of_another_script_alone_asks_for_no_latin`（一個記下被問了哪些 script 的假 service：只有引號和破折號的文字要 Latin；Latin 的文字裡有一個別的 script 的字母時還是逐字元看；只有別的 script 的文字不要 Latin）。
- `text` 的 `fonts`：`a_face_s_metrics_are_read_once_for_a_size_and_its_variation`（兩張表各自：同一個 key 讀一次，大小、字型、座標、設定的 axis、值、順序不同的各讀一次，值和直接讀的相同）、`the_metrics_kept_are_dropped_when_there_are_many`（1024 筆時第一筆還在，再多一筆就全部重讀）。
- `text` 的 `shape_cache`：`a_run_s_kept_metrics_are_by_its_own_font_size_and_coordinates`（兩個 run 兩個字型；測試用的字型沒有 variable 的，variation 的座標是把 shaped text 複製一份、手動填的）。
- `layout` 的 `shaping`：`spans_that_share_a_font_have_it_converted_once`（元素、它的文字、繼承它的元素共用一份；不同大小、weight 各一份，重複出現的不重做）、`a_font_looked_for_among_the_last_few_is_the_one_found`（9 個大小之後重複最後一個：找到的是它、不是前面的；剛好第 8 份找得到、第 9 份找不到）、`a_font_s_metrics_are_read_once_for_the_layouts_that_have_it`（第二次排版同一個字型不讀；讀的次數寫死）。
- `layout` 的 `text.rs` 的 unit test：`a_removed_space_leaves_the_runs_with_their_own_text`（被拿掉的空白是 run 的結尾、是整個 run、是同一個文字自己的換行拿掉的、是前一個文字的；兩個、三個、四個 byte 的字元的 byte 位移和 UTF-16 位置）、`tags_are_at_bytes_of_the_text`。

**mutation test**（`mutants-3.toml`，43 條）：全部抓到，其中 2 條補了測試之後抓到：找字型時只看最近 7 份（測試沒有釘住 8；補了剛好第 8 份的案例）、run 的 metrics 不看它自己的 variation 座標（測試用的字型都不是 variable 的；補了手動填座標的測試）。分類：fallback 的 script（2）、共用的字型（12）、metrics（17）、收集文字（12）。

**結果一樣、只是慢的**（`docs/test-gaps.md`）：留在 Latin 的文字還是逐字元查 script。

**對到行時發現的**：

- 每個 span 的樣式都帶 optical size（`opsz`）的 variation 設定，所以 `shaped_run_metrics`（span 沿用 run 的 metrics）對一般的文字從來沒走到：每個 span 每次排版都呼叫 `selected_font_metrics`，重算 variation 的位置、重讀 metrics。現在照設定留著。
- 兄弟元素各自用 inline style 設同樣的字型時，`FontDescription` 不是同一個 `Arc`（規則比對出來的才共用），各轉一份：結果一樣，沒有處理。
- 每個文字節點另有一份每個字元 12 byte 的來源位置（`TextSource::chars`，對應 Blink 的 `OffsetMapping`，它是用範圍存的），屬於第 5 段。

**計時**：這一段的四項主要在 `layout`，臨時的計時測試（只量 `text` 的 shaping）量不到，沒有數字。

**Speedometer**（`bench.py speedometer --against main --runs 5`，`main` 是 `8c7ee1f6`，這一段是 `3e786706`，所以是第 1 到 3 段合計；中位數和範圍）：

| | `main` | 第 1–3 段 | 變化 | 只到第 2 段時 |
| --- | --- | --- | --- | --- |
| Editor-TipTap，ms | 77.7（76.9–78.6） | 64.9（63.8–65.9） | −16.5% | 66.9 |
| 其他 19 個 suite 合計，ms | 781.1 | 778.5 | −0.3% | 779.5 |
| 20 個 suite 合計，ms | 858.8 | 843.4 | −1.8%（幾何平均 −1.0%） | 846.4 |
| Editor-TipTap 的尖峰記憶體 | 502 MB | 481 MB | −4.2% | 481 MB |

這一段在 TipTap 上是 66.9 → 64.9 ms（−2.0），比估計的 5 ms 上下少；其他 suite 合計 −1 ms，在雜訊裡，估計的 3–5 ms 沒有出現。TipTap 對 Chrome（46.1 ms）是 1.41 倍，還差約 19 ms。其他 suite 的尖峰記憶體在 −2.4% 到 +1.4% 之間。

**TodoMVC-Preact-Complex-DOM 慢了約 0.5 ms，原因沒有找到**。其他 suite 都在 ±2.2% 以內（Charts-chartjs 第一次是 +2.1%，單獨再量 9 次是 −0.9%，是雜訊），這一個不是：

| 比較（`--runs 9`，只量這個 suite；第一列是整套的 5 次） | 舊的 | 新的 | 變化 |
| --- | --- | --- | --- |
| `main` 對第 3 段（整套） | 14.7（14.5–15.3） | 15.3（14.9–15.6） | +4.1% |
| `main` 對第 3 段 | 14.5（14.3–14.8） | 15.1（15.0–15.4） | +4.5% |
| 第 2 段（`9d7e6fdc`）對第 3 段 | 14.8（14.3–15.0） | 15.3（14.9–15.5） | +3.4% |
| 第 3 段對「第 3 段，但 metrics 每次重讀、字型每個 span 轉一次」 | 15.0（14.8–15.3） | 15.0（14.9–15.3） | 0.0% |
| 第 3 段對「第 3 段，但收集文字換回原本的寫法」 | 15.1（14.8–15.3） | 14.9（14.8–15.2） | −1.3% |

- 對兩個版本取樣（`--against 9d7e6fdc --sample`，各 3 次）看不到：main thread 在計時區間裡的 cycles 是 707 對 712 個樣本（+0.75%，各次的範圍重疊），指令數 1301 對 1291（−0.7%），開著 trace 和取樣時計時區間的牆上時間也一樣（每個 iteration 15.67 對 15.62 ms）。差最多的函式都不在文字裡（`memmove` +15 個樣本，呼叫它的是 paint 和 compositing）。取樣只看得到 user space（`perf_event_paranoid` 是 2），kernel 裡的時間（page fault、`madvise`）看不到。
- 把四項分兩半各自關掉，沒有一半能把 0.5 ms 拿回來（上表後兩列；fallback 的 script 那一項對 ASCII 的文字和原本走同一條路，沒有單獨量）。關掉的只是用的地方，`SpanFonts` 和 `OwnedFont` 的結構還在。
- 還沒排除的：每份行內內容固定多出來的配置（`SpanFonts` 的四個 `Vec`、收集文字時先配置和原文一樣長的字串：這個 suite 是很多份很短的行內內容）；執行檔排列不同造成的（指令數沒有變多）。第 4、5 段會重寫這兩處，做的時候對這個 suite 單獨量。

**跑過的檢查**：`cargo test -p text -p layout -p paint -p renderer`、`cargo fmt --check`、`cargo clippy -p text -p layout --all-targets -- -D warnings`、`sanity.py` 的七項、`test.py reftest`（168 個）、`test.py wpt css/css-text css/css-fonts`（7301 個檢查），都沒有非預期的。

### 第 4 段 4a：讀的邊界（2026-12-05，Linux x86_64）

行為不變的一步：`layout` 讀 `ShapedText` 的 cluster、glyph 和字元分析的地方（`inline.rs` 34 處、`text.rs` 9 處、`svg_text.rs` 7 處）改成經過 `text` 的 `shape/read.rs`；`fragment.rs`、`paint`、`renderer` 和 `text` 的 `line.rs` 原本就只用 `GlyphSpan`，只改型別。做成的樣子和草稿不一樣的地方在 RFC 的「目標的形狀」第一節。

**新的測試**：

- `text` 的 `shape_read`（新檔）：`clusters_are_read_in_order_one_or_a_range_at_a_time`、`a_cluster_s_advance_takes_the_spacing_it_is_asked_with`、`a_cluster_inside_a_grapheme_cluster_starts_none`、`a_byte_s_direction_and_a_run_s_start_are_the_text_s_to_say`。
- `layout` 的 `inline.rs` 的 unit test：`a_character_s_style_is_its_range_s_however_it_is_asked`（照順序、倒著、從任何一個位置開始亂序問，結果相同；照順序和倒著時游標一次移一個範圍；沒有範圍、第一個範圍不從 0 開始）。
- `layout` 的 `svg`：`svg_text_runs_have_their_glyphs_and_their_element_s_font`（原本 SVG 文字的測試只看每個字元的位置，沒有看 run 的 glyph 和它用哪個元素的字型）。
- `text` 的 `shape_cache`、`shape_words`、`shape_words_space` 讀表的地方改走新的問法或 `*_for_testing`。

**mutation test**（`mutants-4a.toml`，34 條）：全部抓到，其中 2 條補了測試之後抓到（SVG 文字的 run 沒有 glyph、run 用第一個字元所在元素的字型：都是既有的行為原本沒有測試守著）。分類：讀的問法（18）、樣式的範圍和游標（10）、一行的 slice 和 glyph run（4）、SVG 文字（2）。

**沒有放進 spec 的**：會讓斷行不前進的（接續的 token 指回同一個 cluster、忽略接續的位置），測試會卡住到逾時而不是失敗。這幾處的邏輯沒有改，只換了型別（`usize::MAX` 改成 `None`）。

**量測**（`bench.py speedometer --suites Editor-TipTap,TodoMVC-Preact-Complex-DOM --against 40c79aec --runs 7`，ms，中位數和四分位）：

| suite | 4a 之前 | 4a | |
| --- | ---: | ---: | ---: |
| Editor-TipTap | 64.6（64.2–65.1） | 63.7（63.2–64.4） | −1.4% |
| TodoMVC-Preact-Complex-DOM | 15.0（14.7–15.5） | 14.9（14.6–15.2） | −1.0%（雜訊內） |

第一版的 4a 慢了：TipTap 64.8 → 65.5 ms，取樣上指令數多 2.7%，都在逐個 cluster 的迴圈（`compute_content_widths` +10%、`try_line` +13%、`break_lines` 裡做 glyph run 的部分 +22%）。原因是樣式的查法：原本是每個字元一格的陣列、一次索引；換成範圍之後，第一版每個 cluster 帶著 hint 查（兩次取範圍、兩次比較，right-to-left 的 run 倒著走時每個都退回二分搜尋），而且每個 item 重新開始。改成游標（`StyleCursor`）：記著上一個 cluster 所在範圍的頭尾，還在裡面就只比兩次，出去了先看前後相鄰的範圍；游標放在 item 的迴圈外面。`Clusters` 也從「編號的範圍、每個再索引一次」改成直接走陣列。改完取樣：指令數比 4a 之前少 0.3%（收集文字時不再填每個字元一格的樣式，省的比迴圈多花的多），`compute_content_widths` 還多約 3%（4b 重寫這一段）。

**跑過的檢查**：`cargo test -p text -p layout -p paint -p renderer`、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的七項、`test.py reftest`（168 個）、`test.py wpt css/css-text css/css-fonts`（7301 個檢查），都沒有非預期的。

### 第 4 段 4b：簡單的行找行尾；內容寬度（2026-12-06，Linux x86_64）

三件事：`text` 的 `plain_clusters`（走一段普通的 cluster）；`layout` 的 `try_line` 和 `compute_content_widths` 各多一條一段一次處理的路，debug build 兩條都走、比對相同；內容寬度沒有 atomic inline 時只走一遍。

**條件改過一次**（RFC「已決定的事項」第 12 條）。第一版照 RFC 原本的條件（`overflow-wrap: normal`、不是 `break-spaces`）做，量到：

| TipTap，對 4a（取樣，各 2 次） | 4a | 第一版 | 放寬之後 |
| --- | ---: | ---: | ---: |
| 指令數（百萬個一個樣本） | 8968 | 8719（−2.8%） | 7336（−18.1%） |
| cycles | 3238 | 3227（−0.3%） | 2982（−8.0%） |
| `compute_content_widths` | 1231 | 672 | 363 |
| `try_line` | 890 | 1247 | 290 |
| `append_text_cluster` | 134 | — | 1 |

第一版的 `try_line` 反而多了 40%，計時沒有變（63.5 對 63.7 ms）：TipTap 的文字是 `white-space: break-spaces` 加 `word-wrap: break-word`（ProseMirror 自己的樣式），快的路一行都沒走到，逐個 cluster 的那條路又因為迴圈改寫多了判斷；內容寬度少的一半全是「只走一遍」。放寬到這兩種樣式之後才是上表右邊那一欄。逐個 cluster 那條路在 TipTap 上的成本，大頭是 `overflow-wrap` 不是 `normal` 時每個 cluster 存一次行的狀態（緊急斷行用）；快的路一段最多存兩次。

**量測**（`bench.py speedometer --suites Editor-TipTap,TodoMVC-Preact-Complex-DOM --against ecd0d9e3 --runs 7`，ms，中位數和四分位）：

| suite | 4a | 4b | |
| --- | ---: | ---: | ---: |
| Editor-TipTap | 64.1（63.2–64.5） | 58.2（57.8–58.6） | −9.2% |
| TodoMVC-Preact-Complex-DOM | 15.1（14.8–15.3） | 14.9（14.6–15.1） | −1.7%（範圍重疊） |

TipTap 對 Chrome（46.1 ms）從 1.41 倍到 1.26 倍。尖峰記憶體沒有變（476 對 477 MB）。整套 Speedometer 沒有量。

**新的測試**：

- `text` 的 `shape_read`：`plain_clusters_are_walked_until_one_is_not`（每個 cluster 的位置、寬度和性質對照 `Cluster`；只有 U+0020 和 U+3000 是會掛的空白；tab、soft hyphen、強制換行、inline object 各自停下一次走訪；範圍的結尾、`byte_end`、`visit` 說停）、`a_plain_cluster_inside_a_grapheme_cluster_starts_none`（Devanagari 的 conjunct 在 Ahem 是三個 cluster、一個 grapheme）。
- `layout` 的 `inline.rs` 的 unit test（直接呼叫兩條路、比對行相同，並數逐個處理的 cluster）：`plain_clusters_of_a_line_are_taken_at_once`（普通的文字 0 個；tab、soft hyphen、強制換行各 1 個；行頭一個比行寬的字整行逐個；剛好排滿；`break-spaces` 的空白佔寬度、後面可斷，括號前也可以；`overflow-wrap` 斷在字中間、有斷行機會時斷在那裡、不斷在 grapheme 中間、不斷在行頭）、`a_stretch_of_plain_clusters_ends_with_its_style`（同一個 run 裡樣式換成不換行的）、`a_stretch_that_fits_leaves_where_the_line_could_end`（放得下的一段留下的兩個可以斷的地方，被後面不換行的文字用到）、`plain_clusters_are_measured_at_once`（內容寬度）。
- `layout` 的 `inline`（整合）：`a_line_ends_at_an_opportunity_before_text_that_does_not_wrap`、`a_line_may_start_after_a_space_that_breaks`、`content_is_gone_over_once_for_both_content_widths`（`LayoutUpdate` 的 `content_widths_measured`：沒有 atomic inline 1 次，有 2 次加它自己的）。

**mutation test**（`mutants-4b.toml`，59 條）：全部抓到。分類：`plain_clusters`（13）、找行尾（27）、內容寬度（17）、只走一遍（2）。漏掉、補了測試之後抓到的 7 條：inline object 當成普通的、剛好排滿行寬算放不下、`break-spaces` 的空白後面的斷行（找行尾和內容寬度各一）、樣式延續到文字結尾、cluster 都當成 grapheme 的開頭、斷在 grapheme 中間。「位置從文字的第一個 cluster 算起」那一條用 `layout` 的測試跑會卡住（行永遠不結束），spec 裡指定它只跑 `text` 的測試。

**等價、沒有放進 spec 的**（`docs/test-gaps.md` 的「排成行時一段普通的 cluster 一次處理的幾件省事」）：放不下又沒有地方斷時這一行改成逐個（`plain = false`）；最後一個斷行機會之前的「字中間可以斷的地方」不存；停在不普通的 cluster 時直接逐個處理它；內容寬度裡不掛的 cluster 把「有條件地掛」的旗標清掉（掛出去的寬度同時歸零，旗標不影響結果）。

**跑過的檢查**：`cargo test -p text -p layout -p paint -p renderer`、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的七項、`test.py reftest`（168 個）、`test.py wpt css/css-text css/css-fonts css/css-inline css/css-sizing css/CSS2 css/css-writing-modes css/css-flexbox`（16207 個檢查；debug build，每一行都比對兩條路），都沒有非預期的。

**發現**：

- 一個沒有內容決定寬度的 block（`width: 100px`）也量了內容寬度（`content_widths_measured` 是 1）：這是 4d 要拿掉的那一次，測試現在記的是 1。
- 這套測試字型裡 cluster 幾乎都是 grapheme 的開頭（harfrust 把 mark 併進 base）；不是的要用字型沒有 glyph 的複雜文字（Devanagari 的 conjunct 在 Ahem）。

### 第 4 段 4c：一行的 run 和 fragment（2026-12-06，Linux x86_64）

做法照「已決定的事項」第 13 條：`layout` 的 `SharedTextRun`（同一個 shaped run、同一個樣式的 fragment 共用的一份：shaped text、文字來源、字型、字級、合成的粗體和斜體、variations、ascent／descent、裝飾線的量、樣式、空白的寬度），`InlineContent` 照（run 的編號，brush）留著；`TextFragment` 拿一個指到它的 `Arc`，自己放那一段 glyph（`GlyphSpan`，不再另外配置）和算出來的 cluster。原本是欄位的十二項改成方法（`font()`、`style()`、`ascent()`……），`layout`、`paint` 和測試裡讀的地方跟著改（照編譯器的錯誤逐一改的）。

一起改的（RFC「目標的形狀」第四節）：留著的紀錄取用時比對 shaped text 和樣式（tab 對齊和只改畫法的樣式會就地換）；行尾只記是那一行的哪一個 run，`LineEnd::x`、`kind` 多一個 `runs` 參數；空白的寬度每份紀錄讀一次字型；fragment 的相等改成手寫。

**量測**（對 4b 的 `edd01399`）：

| Editor-TipTap，取樣各 2 次（cycles 的樣本） | 4b | 4c |
| --- | ---: | ---: |
| 全部 | 2998 | 2941（−1.9%，範圍重疊） |
| 建 fragment（`InlineContent::fragments` 和它呼叫的） | 174 | 151 |
| 其中讀字型算空白的寬度 | 13.5 | 3.5 |
| 釋放 fragment（`Arc<BoxFragment>` 的 `drop_slow`） | 26.5 | 20 |
| paint 讀 fragment（`Painter::contents`） | 218.5 | 209.5 |

| `bench.py speedometer --suites Editor-TipTap,TodoMVC-Preact-Complex-DOM --against edd01399 --runs 7`（ms） | 4b | 4c | |
| --- | ---: | ---: | ---: |
| Editor-TipTap | 58.2（57.8–59.1） | 57.5（57.0–58.1） | −1.2% |
| TodoMVC-Preact-Complex-DOM | 14.6（14.4–15.0） | 14.7（14.4–15.0） | +0.3%（雜訊內） |

比 RFC 原本估的少（「建 fragment 的 3.6 ms 約四分之三是這些計數」）：TipTap 每次改動都重建行內內容，段落又多半一行、一個 fragment，共用的紀錄每個 fragment 還是要建一份，省下的是三次配置裡的兩次和每行讀字型的那一次。整套 Speedometer 沒有量（第 14 條）。

**發現（取樣對到指令）**：4c 之後建 fragment 自己的時間（105 個樣本）約七成在同一個地方：`TextSource::run_source` 用二分搜尋在 text node 的字元表裡找 run 的頭尾（每個 fragment 兩次，沒有從上一次的位置找起）。算 cluster 的那一條路已經有從上一次找起的 `index_from`；這裡還沒用。這是下一個 commit。

**新的測試**：

- `layout` 的 unit test `text_fragments_are_compared_by_value`：fragment 的每個欄位、共用紀錄的每個欄位各自不同時不相等；不是同一份紀錄、同一份 shaped text、同一個樣式或文字來源但值相同時相等；同一份 shaped text 的另一段、glyph 相同但 cluster 不同的一段、自己存 glyph 的和拿一段的，都不相等；自己存 glyph 的問了 cluster 也不算算過。
- `layout` 的 `update`：`text_fragments_share_what_their_run_and_style_give`（四行一個 run 建一份、換寬度重排建 0 份、每個樣式一份、只改顏色時只重做那個元素的而且 fragment 拿到新的樣式、`<br>` 的、同一個元素的兩個 text node 各一份而且 cluster 的位置各自從 0 起、一個 text node 兩個字型各一份；空白的寬度各讀幾次）、`text_fragments_made_again_are_of_the_text_as_it_is_now`（`text-indent` 是百分比時 tab 的寬度隨寬度變，重排後 glyph 的位置是新的）、`substitutes_and_line_ends_have_their_fonts_metrics`（省略號和 soft hyphen 的連字號的字型、字級、ascent／descent、樣式和寬度；行尾那一格的寬度和高度，`<br>` 的也是）。

**mutation test**（`mutants-4c.toml`，71 條）：全部抓到。分類：fragment 的相等（18）、共用紀錄的相等（17）、cluster 和行尾（6）、共用和留著（16）、行尾的量（6）、省略號和連字號（4）、紀錄的內容（4）。第一輪漏掉、補了 `substitutes_and_line_ends_have_their_fonts_metrics` 之後抓到的 3 條：`<br>` 和文字的行尾的 ascent／descent（原本就沒有測試）、省略號沒有字型。

**等價、沒有放進 spec 的**（`docs/test-gaps.md` 的「比較兩個文字 fragment 時的幾條捷徑」）：同一份紀錄不逐欄比、同一份 shaped text 的同一段不逐個 glyph 比（`Arc::ptr_eq` 的捷徑各自拿掉結果相同）；`first_cluster_start` 在 cluster 算過時直接讀；`line_end` 裡 `<br>` 的 run 編號不在 shaped text 裡時回傳 `None`（不會發生，留著是因為建紀錄會用它索引）。

**跑過的檢查**：`cargo test -p text -p layout -p paint -p renderer`、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的七項、`test.py reftest`（168 個）、`test.py wpt css/css-text css/css-fonts css/css-inline css/CSS2 css/css-text-decor css/css-overflow css/css-ui`（14296 個檢查），都沒有非預期的。量測是在加 debug build 的交叉檢查之前跑的（那個檢查不在 release build 裡）。

### 第 4 段 4c 之後：run 在 text node 裡的頭尾從上一次的位置找起（2026-12-06，Linux x86_64）

4c 的取樣對到指令看到的：建 fragment 自己的時間約七成是 `TextSource::run_source` 的兩次二分搜尋（在 text node 留下來的字元的表裡找 run 的頭和尾）。改成：

- `index_from`（算 cluster 的那條路原本就在用）先看「從上一次的位置起每個字元都是一個 byte」時它該在的地方（ASCII 的文字一次就中，也認得「在最後一個字元之後」），不中再搜尋：字元一個比一個至少晚一個 byte，所以只要找「相隔的 byte 數」那麼多個字元，不是整張表。原本是往後走 8 步、走不到就搜尋後面全部。
- `run_source` 用它，每個 brush 的 text source 記著上一次查到哪裡（一行的 run 從上一行的結尾開始）。

**量測**（對 4c 的 `5accf6d8`）：

| Editor-TipTap，取樣各 2 次（cycles 的樣本） | 4c | 之後 |
| --- | ---: | ---: |
| 全部 | 2957 | 2901（−1.9%） |
| 建 fragment（含查表） | 152 | 99 |
| 其中建 fragment 的函式自己 | 102 | 32.5 |

| `bench.py speedometer --suites Editor-TipTap,TodoMVC-Preact-Complex-DOM --against 5accf6d8 --runs 7`（ms） | 4c | 之後 | |
| --- | ---: | ---: | ---: |
| Editor-TipTap | 57.5（57.0–57.8） | 56.5（56.3–57.2） | −1.7% |
| TodoMVC-Preact-Complex-DOM | 15.1（14.7–15.3） | 14.9（14.7–15.1） | −1.3%（範圍重疊） |

TipTap 對 Chrome（46.1 ms）是 1.23 倍（4a 做完時 1.41 倍）。

**發現**：改完之後查這張表還有約 40 個樣本（1.3%）：建 fragment 時 23 個，editing host 取得 focus 時看每個 run 的第一個 cluster（`caret` 的 `LaidOut::add`）16 個。每次查只讀兩三筆，所以剩下的是讀到沒在快取裡的表本身；TipTap 的文字是 ASCII、空白都留著，這張表在這種文字上每一筆都是「前一筆加一」。不存它的做法記在 RFC 的「之後的可能」。

**新的測試**：`layout` 的 unit test `a_text_sources_characters_are_looked_for_from_the_last`：四種表（全是一個 byte 的、混著三個 byte 的和中間有空缺的、空的、一筆的）上，每個起點（包括超過結尾的）、每個 byte 的結果和整張表的二分搜尋相同，搜尋的字元數不超過相隔的 byte 數（往回時不超過起點之前的）；全是一個 byte 的不搜尋；幾個點的搜尋範圍逐一寫明。

**mutation test**（`mutants-4c-lookup.toml`，12 條）：全部抓到。

**等價、沒有放進 spec 的**（`docs/test-gaps.md` 的「建文字 fragment 時，run 在 text node 裡的頭尾從上一次查到的地方找起」）：`run_source` 不傳上一次的位置、各個 brush 共用一個、開頭不歸零，結果都相同。

**跑過的檢查**：`cargo test -p text -p layout -p paint -p renderer`、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的七項、`test.py reftest`（168 個）、`test.py wpt css/css-text css/css-fonts css/css-inline css/CSS2 css/css-text-decor css/css-overflow css/css-ui css/css-writing-modes`（14426 個檢查），都沒有非預期的。

### 第 4 段 4d：真的排版時不必要的內容寬度（2026-12-06，Linux x86_64）

**前置的確認**：taffy 的 leaf 把 measure 回報的寬度用在兩個地方：box 沒有別的寬度時當它的寬度，和它自己那份可捲動溢出範圍。taffy 給了寬度時只剩後者。那一份會變（已決定的事項第 15 條）；`layout` 的可捲動溢出範圍是從 fragment 算的，`css/css-overflow` 的 WPT 沒有變化。

**做了兩件事**：

- `compute_inline` 的 measure：`inputs.known_dimensions.width` 有值時不算 `fit`。
- `InlineContent::set_height`：沒有 atomic inline 也沒有 float 時，高度變了不丟掉內容寬度和 item 的大小。這是改既有測試的預期時看到的：flex 的 item 被拉到列高時 measure 拿到新的高度，原本因此重量內容寬度，而量內容寬度會丟掉斷好的行；grid 在列高定了之後還會再問一次內容寬度（帶著高度），同樣丟掉。

**計數的變化**（`LayoutUpdate`）：

| | 之前 | 之後 |
| --- | ---: | ---: |
| 給了寬度的 block、一般的 block：`content_widths_measured` | 1 | 0 |
| shrink-to-fit 的 flex 裡兩個 item：`lines_broken` | 4 | 2 |
| shrink-to-fit 的 grid 裡兩個 item：`lines_broken` | 4 | 2 |

**量測**（`bench.py speedometer --suites Editor-TipTap,TodoMVC-Preact-Complex-DOM --against c68a21c6 --runs 7`，ms，中位數和四分位）：

| | 之前 | 4d | |
| --- | ---: | ---: | ---: |
| Editor-TipTap | 56.7（56.2–57.1） | 56.8（56.2–57.2） | +0.1% |
| TodoMVC-Preact-Complex-DOM | 14.7（14.4–14.9） | 14.5（14.4–15.0） | −1.0%（範圍重疊） |

**這兩個 suite 上量不到差別**，和估的（TipTap 量內容寬度剩下的約 3.3% 是上限）不同。原因：TipTap 的每一段先被 `body`（flex）問 min-content 寬度，量好的寬度留著，真的排版時算 `fit` 讀的是留著的那一份，沒有再走一遍內容；剩下的那 3.3% 是 flex 問的那一次，Chrome 也算。4d 省到的是沒有人先問過內容寬度的 block（一般 block 流裡的段落）和被拉高的 flex、grid item 的重斷行，要看整套 Speedometer 才知道有沒有 suite 受惠。

**新的測試**：`inline.rs` 的 `content_is_gone_over_once_for_both_content_widths` 加兩種（給了寬度的 block、一般的 block，都是 0 次）；`flex.rs` 的 `what_shrinks_to_fit_breaks_its_lines_at_its_width`（flex 和 grid 的 item 各斷一次行、各量一次內容寬度）；`a_stretched_items_atomic_inlines_are_sized_of_its_height`（列高由旁邊的 item 決定時，被拉高的 item 裡百分比高度的 inline-block 和 float 照新的高度重新排，float 旁邊的行跟著它的高度）。

**mutation test**（`mutants-4d.toml`，7 條）：全部抓到。第一次跑漏 1 條（只有 float 時高度變了不重排）：測試裡的 flex container 自己有高度，item 一開始拿到的就是那個高度，沒有「變」；改成列高由旁邊的 item 決定之後抓到。

**發現**（既有的行為，和這一步無關，沒有動）：被拉高的 flex item 裡 `height: 50%; aspect-ratio: 1` 的 inline-block 寬度是 0（高度是對的）。Chrome 是照高度算出寬度。

**跑過的檢查**（整個第 4 段做完的那一次）：`cargo test --workspace`（6181 個通過）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的七項、`test.py reftest`（168 個）、`test.py wpt css/css-text css/css-fonts css/css-inline css/CSS2 css/css-text-decor css/css-overflow css/css-ui css/css-writing-modes css/css-flexbox css/css-grid css/css-sizing css/css-align css/css-position css/css-contain css/css-multicol css/css-tables`（30121 個檢查），都沒有非預期的。之後只改了測試（上面補的那一個），再跑 `cargo test -p layout` 和 mutation test。

### 第 4 段合計：整套 Speedometer（2026-12-06，Linux x86_64）

`bench.py speedometer --against main --runs 5`，`main` 是 `8c7ee1f6`，這一段是 `96a23d71`，所以是第 1 到 4 段合計；中位數和範圍，ms：

| | `main` | 第 1–4 段 | 變化 | 只到第 3 段時 |
| --- | --- | --- | --- | --- |
| Editor-TipTap | 77.1（76.3–77.5） | 56.7（56.1–57.1） | −26.4% | 64.9 |
| NewsSite-Next | 74.9（73.7–76.7） | 72.4（72.0–73.7） | −3.4% | 75.1 |
| NewsSite-Nuxt | 64.0（63.1–65.2） | 61.7（60.7–62.4） | −3.5% | 63.6 |
| 其他 19 個 suite 合計 | 776.8 | 773.0 | −0.5% | 778.5 |
| 20 個 suite 合計 | 853.9 | 829.7 | −2.8%（幾何平均 −1.8%） | 843.4 |
| Editor-TipTap 的尖峰記憶體 | 508 MB | 482 MB | −5.0% | 481 MB |

- TipTap 對 Chrome（46.1 ms）是 1.23 倍，還差約 10.6 ms（第 3 段做完時 1.41 倍、約 19 ms）。
- NewsSite 的兩個 suite 在第 4 段各快了約 2–2.7 ms（範圍和 `main` 的幾乎不重疊）。是 4b、4c 還是 4d 的沒有分開量：4b、4c 只量了 TipTap 和 TodoMVC-Preact-Complex-DOM；NewsSite 有 flex 的 item 重斷行（4d 減半的那一種），也有大量文字（4b）。
- 其他 suite 都在 ±2.4% 以內。變慢最多的是 TodoMVC-Preact-Complex-DOM（+2.4%，14.6 → 15.0，範圍重疊；第 3 段時是 +4.1%，那 0.5 ms 沒有查）和 TodoMVC-React-Complex-DOM（+2.1%，第 3 段時 +1.8%）、Charts-chartjs（+1.8%，第 3 段時 +2.1%，當時單獨重量是雜訊）。
- 其他 suite 的尖峰記憶體在 −2.3% 到 +2.1% 之間。

### 第 5 段開始前：非 Latin 文字的基準（2026-12-06，Linux x86_64）

`bench.py blink-perf --pages layout/ArabicLineLayout.html,layout/hindi-line-layout.html,layout/japanese-kokoro-insert.html,layout/character_fallback.html,layout/latin-ebook.html,layout/line-layout.html --timeout 180`，machopo 是 `3d08ef58`（和 `96a23d71` 同樣的程式），Chrome for Testing 152.0.7977.82。六頁 machopo 都跑得起來、結果有效：

| 頁 | 單位 | machopo | Chrome | machopo 慢幾倍 |
| --- | --- | ---: | ---: | ---: |
| `ArabicLineLayout` | runs/s | 928 | 605 | 0.65 |
| `hindi-line-layout` | runs/s | 1579 | 2444 | 1.55 |
| `japanese-kokoro-insert` | ms | 26.3 | 43.7 | 0.60 |
| `character_fallback` | ms | 4.6 | 24.8 | 0.19（工具標成可疑：快超過 2 倍，兩邊做的事可能不一樣，沒有查） |
| `latin-ebook` | ms | 90.6 | 42.6 | 2.13 |
| `line-layout` | runs/s | 1420 | 923 | 0.65 |

阿拉伯文、日文和 `line-layout` 三頁現在就比 Chrome 快；慢的是印地文（1.55 倍）和 Latin 的長文（2.13 倍）。各一次、沒有重複，只當第 5 段各步比較的起點。

### 第 5 段 5a：位置換成文字位移（2026-12-06，Linux x86_64）

`ClusterPosition` 裡面從 cluster 的編號換成它開頭的 byte 位移，加一個提示（給出位置的那份文字把這個 cluster 放在第幾筆）。只改 `text`；`layout` 沒有動（4a 之後它不對位置做算術）。表還是原本的三張。

**前提和預想的不同**：原本要確認「cluster 把整段文字不留空隙地切完」，不成立。找不到任何字型的字元（`layout` 的 `font_service::files_are_asked_for_sixteen_at_a_time`：字型還沒送到）沒有 cluster，也不在任何 run 裡。位置的定義因此是「從那裡或之後開始的第一個 cluster」，依賴的只有順序和不重疊（debug build 每段文字 shaping 完檢查），5c 要照這個設計 run 的結尾。

**做了三版**（都對 `96a23d71`，`bench.py speedometer --suites Editor-TipTap,TodoMVC-Preact-Complex-DOM --against 96a23d71`，ms，中位數和四分位）：

| 版本 | Editor-TipTap | | TodoMVC-Preact-Complex-DOM | | 取樣上查找自己的 cycles |
| --- | ---: | ---: | ---: | ---: | --- |
| 一、猜「第幾個 byte 就是第幾筆」，不中就對整張表二分搜尋（7 次） | 56.5 → 58.5 | +3.6% | 14.9 → 14.9 | 0.0% | `ShapedText::clusters`、`GlyphSpan::text_range`、`first_cluster` 合計約 60 個樣本（2%），`Painter::contents` 另多 35 |
| 二、不中時按比例估、在誤差裡找（7 次） | 56.6 → 57.0 | +0.7% | 14.9 → 15.0 | +1.0% | 42.5 個樣本（1.4%） |
| 三、位置帶提示，先驗證、不對才走二（7 次；第 6 次兩個 suite 都有離群值） | 56.6 → 57.2 | +1.1% | 14.9 → 15.4 | +3.0% | 不在增加最多的函式裡 |
| 三，重量（9 次） | 56.6（56.2–57.0）→ 56.9（56.2–57.2） | +0.6% | 15.0（14.8–15.2）→ 14.9（14.6–15.2） | −0.7% | |

- 第一版慢的原因：猜法只在「前面每個字元都是一個 byte、一個 cluster」時中，前面有一個 ligature 或非 ASCII 的字元，後面的位置就全部落空。
- 最後一版在雜訊裡（範圍重疊），但三次量到的 TipTap 都是略慢（+0.6% 到 +1.1%），可能有約 0.3 ms 的真實成本：每次查多讀一筆、多比一次。5c 換存法時查的是 glyph 的紀錄，那時重量。
- 取樣（第三版對 `96a23d71`，各 2 次）：cycles 2892.5 → 2927.5（+1.2%），指令數 +0.4%。

**發現**：

- `ShapedText::set_inline_object_advance` 沒有人呼叫（`layout` 把 atomic inline 的寬度放在自己的 item 上），只有 `shape_cache.rs` 的一個測試用。第一版裡它把 byte 位移當 cluster 的編號用，測試和 mutation test 都沒抓到（測試的文字是 ASCII，兩者相同）。拿掉了，那個測試改用 `set_cluster_advance`。
- 第一版的 mutation test 16 條全抓到、相關的檢查全過，慢是量測才看到的：這一類改動（讀的路上多一次查找）要量。

**新的測試**：`text` 的 `shape_read.rs` 的 `a_position_is_a_byte_of_the_text`：兩個 byte 的字元和一個 byte 的混著時，每個 cluster 的位置、下一個位置、run 和整段的範圍；每個 byte（cluster 的開頭、中間、最後一個之後）對到第幾個 cluster；沒有提示時搜尋了幾個 cluster（逐一寫明，ASCII 是 0）；拿另一份文字的位置來問（提示太後面、太前面兩個方向）結果相同，而且是搜尋來的；一份文字自己給的位置（cluster 的、下一個、run 的、頭尾）都不搜尋；位置照 byte 比較和 hash；改一個 cluster 的寬度照位置找。

**mutation test**（`mutants-5a.toml`，23 條）：全部抓到（一部分是 debug build 的比對抓的）。第三版第一次跑 25 條漏 3 條：「提示永遠不用」結果相同、只是慢，補了「自己的位置不搜尋」；「提示指到太前面的 cluster 也接受」補了反方向的過期提示；「提示超過 cluster 的數目也接受」是多餘的條件（前一筆不存在時本來就不接受），從程式裡拿掉。

**跑過的檢查**：`cargo test -p text -p layout -p paint -p renderer -p ui -p dom_api`（1469 個通過）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的七項、`test.py reftest`（168 個）、`test.py wpt css/css-text css/css-fonts css/css-inline css/CSS2 css/css-text-decor css/css-overflow css/css-ui css/css-writing-modes css/css-pseudo css/selectors editing selection svg/text html/canvas`（52249 個檢查），都沒有非預期的。

### 第 5 段 5b：分析的結果不建每個字元一筆（2026-12-06，Linux x86_64）

`TextAnalysis` 不再有每個字元一筆 12 byte 的 `CharInfo`：

- **旗標**是文字的每個 byte 對一個 byte（`CharFlags`：grapheme 的開頭、斷行機會、強制換行、空白、可忽略、inline object、emoji、soft hyphen，剛好 8 個 bit），字元的在它第一個 byte，其餘的是 0。讀某個 byte 位移的旗標就是取那一格。
- **script 和 bidi level** 是它們延續的範圍（`AnalysisRun`：結束的 byte、script、level；簡單的文字只有一個，放在 `SmallVec` 裡不另外配置）。
- **UAX #29 的 word 開頭**放不進那個 byte，另外存成排好序的 byte 位移：只有 `word_boundaries` 要求時才算，排版從來不要求（只有測試用）。
- shaping 裡原本用「第幾個字元」定址的地方都換成 byte 位移：`itemize`、整段 shaping 的 grapheme 迴圈、字詞的切法（`WordRanges`）、把 shaper 的 glyph 做成 cluster（給 shaper 的 cluster 值從 run 裡第幾個字元換成 run 裡的 byte 位移）、字詞快取（`WordRun` 不存字元數）。`ShapedCluster` 和 `ShapedRun` 的 `char_range` 拿掉（`ShapedCluster` 32 → 24 byte）。
- debug build 另外建每個字元一筆的紀錄，建好時整份比對（「已決定的事項」第 19 條改了比對的方式和原因）。

**和原本不同的行為**（一處）：`ShapedText::bidi_level_at` 給字元中間的 byte 時，原本回答「下一個字元」的 level，現在是「這個字元」的。唯一的呼叫者（`layout` 準備行內內容時問 tag 所在的位置）給的都是字元的邊界，結果不變。

**量測**（都對 5a 的 `a1fd153e`）：

| | 5a | 5b | |
| --- | ---: | ---: | ---: |
| Editor-TipTap（`bench.py speedometer --suites Editor-TipTap,TodoMVC-Preact-Complex-DOM --against a1fd153e --runs 9`，ms，中位數和四分位） | 56.6（56.3–57.0） | 55.9（55.6–56.4） | −1.1% |
| TodoMVC-Preact-Complex-DOM | 14.7（14.5–14.8） | 14.8（14.5–15.0） | +0.3% |
| Editor-TipTap 的 renderer 記憶體尖峰 | 324 MB | 294 MB | −30 MB |
| Editor-TipTap，取樣各 2 次：cycles 的樣本 | 2904.5 | 2877 | −0.9% |
| 同上，指令數的樣本 | 7324 | 7157.5 | −2.3% |

TipTap 的計時前一次量（同樣的程式，只差 `grapheme_end` 的寫法）是 56.8（56.6–57.3）→ 55.9（55.4–56.3），−1.7%。取樣上 `shape_words` 自身的指令 601 → 458。

非 Latin 的六頁（`bench.py blink-perf --pages … --against a1fd153e --runs 5`，中位數和範圍）：

| 頁 | 單位 | 5a | 5b | |
| --- | --- | ---: | ---: | ---: |
| `layout/ArabicLineLayout.html` | runs/s | 874.5（872.8–876.4） | 874.8（873.0–876.6） | 0.0% |
| `layout/hindi-line-layout.html` | runs/s | 1494.9（1492.1–1497.0） | 1493.9（1489.8–1497.0） | −0.1% |
| `layout/japanese-kokoro-insert.html` | ms | 26.2（26.1–26.4） | 26.7（26.5–26.8） | +1.9% |
| `layout/character_fallback.html` | ms | 4.5（4.1–5.2） | 4.5（4.0–5.2） | −2.2% |
| `layout/latin-ebook.html` | ms | 91.2（90.9–91.4） | 91.1（90.7–91.5） | −0.1% |
| `layout/line-layout.html` | runs/s | 1365.7（1362.0–1368.6） | 1372.3（1370.8–1375.5） | +0.5% |

- **日文那一頁**三次比較（程式略有不同）是 −0.2%、+0.8%、+1.9%。最後一版用 `perf record` 逐函式比：指令數的樣本 29747 對 29778（相同），cycles 10115 對 10301（+1.8%），多的散在和這一步無關的函式（`FontRef::table_data`、釋放 `SharedTextRun`、`TextSource::index_from`、`try_line`），這一步改的函式不在裡面。當成 build 之間的差別記著，5c 換 glyph 的存法時再量。旗標照 byte 存的代價在這裡看得到：三個 byte 的字元，找下一個 grapheme 的開頭要多看兩格。
- **和早上量的基準不能直接比**：同一份 5a，早上對 Chrome 量是 928／1579／1420 runs/s（Arabic／Hindi／line-layout），現在是 874／1495／1366。之後一律用 `--against` 兩版輪流量。

**做了三版才到這些數字**（量測找到的，測試和 mutation test 都看不出來）：

1. 第一版的 `itemize` 每個 grapheme 切一段字串數字元（為了查每個字元的樣式索引）。TipTap 的文字都帶逐字元的樣式，取樣上 `shape_with_line_breaks` 自身的指令 559.5 → 785.5，整體指令數 +0.5%。改成一趟走過 byte（不切字串、不數），單一 run、沒有逐字元樣式、沒有 box 的文字直接是一個 segment（debug build 和走一趟的結果比對）：指令數 −2.3%。
2. 第二版 latin-ebook 慢 0.9%（91.1 → 91.9 ms，範圍不重疊），但指令數少 2%。cycles 的差在 `shape_segment_whole`（+10%）：每個 grapheme 問一次 `grapheme_end`，原本的寫法每次建一個 slice 的 iterator。改成直接往後看的迴圈：−0.1%。
3. 同時把「cluster 後面是不是 grapheme 的結尾」改成先看旗標、遇到可忽略的字元才解碼。

**發現**：

- **latin-ebook 沒有走字詞快取**：這頁（每次改字型大小、重排整本書）的指令約三成在 `cluster_coverage`、`FontSelector::select` 和 charmap，是 `shape_segment_whole` 逐個 grapheme 選字型，不是一個字一個字 shaping。為什麼它的 segment 不能切成字（字型有跨空白的規則、文字裡有 tab，或別的）還沒查。它比 Chrome 慢 2.13 倍，這是最可能的原因；和這一步無關，另外處理。
- 準備段落快取的 key 時逐個字元掃樣式索引（`CacheKey::new`）在 TipTap 的取樣上約佔 `shape_with_line_breaks` 自身的兩成：`ShapeInput::char_style_indices` 是每個字元一格。5d 把 `layout` 的表改成照範圍存時，這個輸入一起改成範圍。
- 文字的第一個字元一定是 grapheme 的開頭（UAX #29 的 GB1）：`itemize` 原本為它寫的條件是多餘的，拿掉、改成 debug build 的檢查。
- inline object 前一個字元是強制換行時「不加斷行機會」的那個條件，實際上沒有作用：強制換行之後 UAX #14 本來就給一個斷行機會。沒有動它。

**新的測試**（`text`）：

- `analysis.rs`：`scripts_and_levels_are_the_stretches_they_hold_over`（Latin、Hebrew、Han 混著時 run 的結尾、script 和 level，包括只有 level 變、只有 script 變；每個 byte 在哪個 run、文字結尾沒有；emoji 在哪些 byte 的範圍裡）；`analyzer_flags_special_characters` 補上兩個 byte 的字元之後的 inline object、object 後面的 mark、prepend 之後的 object、文字開頭的 object。
- `analysis` 的單元測試：簡單的文字每個 byte 一格、字元中間和文字之外沒有旗標、只有一個 run、`grapheme_end` 和 `starts_grapheme` 在 CR LF 和文字結尾的答案。
- `shape_words.rs`：字詞快取的上限照字元不照 byte（32 個字元 48 byte 的留著、34 個的不留）；逐字元的樣式照字元查（前面有兩個「字母加 mark」的 grapheme）；有 emoji 的 segment 不切成字；emoji 用 emoji family 的字型、自己一個 run。
- `shape_words_space.rs`：空白前面是兩個 byte 的字元時不算 mark；多個字元的 cluster（空白加 mark 的 ligature、soft hyphen 加字母的 ligature）的旗標照全部字元和最後一個字元。測試用的字型多一個可以指定的字元（`Rules::also`）。
- `shape_read.rs`：字元中間的 byte 的 level 是那個字元的。

**mutation test**（`mutants-5b.toml`，40 條）：全部抓到（一部分是 debug build 的比對抓的）。第一次跑 34 條漏 9 條，都補了測試：inline object 自己是一個 grapheme（要 prepend 字元才分得出來）；樣式照 byte 或照 grapheme 查（兩條）；有 emoji 的 segment 也切成字、emoji 不問 emoji 字型（兩條，原本就沒有 shaping 這一層的測試，測試字型沒有 emoji）；空白前一個字元往回一個 byte 找；cluster 的空白／可忽略／soft hyphen 只看第一個字元（三條，要多個字元的 cluster）。改寫 `itemize` 之後又漏 1 條（文字開頭不是 grapheme 的開頭），是上面那個多餘的條件。沒放進清單的等價變異：「單一 segment 的捷徑永遠不走」（結果相同、只是慢，debug build 有比對）；`WordRanges` 對字元中間的 byte 也問一次（沒有旗標、也不是空白，什麼都不改，所以迴圈不檢查字元的邊界）。

**跑過的檢查**：`cargo test -p text -p layout -p paint -p renderer -p ui -p dom_api`、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的七項、`test.py reftest`（168 個）、`test.py wpt css/css-text css/css-fonts css/css-inline css/CSS2 css/css-text-decor css/css-overflow css/css-ui css/css-writing-modes css/css-pseudo css/selectors editing selection svg/text html/canvas`（52249 個檢查），都沒有非預期的。

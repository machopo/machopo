# RFC 0161 的進度：行內內容的準備

開始日期：2026-12-05

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 字詞拼回一段 | ✅ | 2026-12-05 |
| 2. 段落快取不命中時的分析 | ✅（Speedometer 還沒量） | 2026-12-05 |
| 3. 重建行內內容時重讀、重建的東西 | | |
| 4. 排成行和內容寬度（量了再決定） | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 以字為單位 shaping 的結果和整段 shaping 的相同（run、cluster、glyph 逐項） | `cargo test -p text`（`shape_words`、`shape_words_space` 逐項比對；debug build 每次用到字詞快取都再整段 shaping 一次比對）、`cargo test -p layout`、`python3 scripts/test.py reftest`、`python3 scripts/test.py wpt css/css-text css/css-fonts` |
| 簡單的文字一趟分析出來的和一趟一趟分析的相同（每個字元的 byte、script、level 和旗標） | `cargo test -p text analysis`（範圍裡的每個字元單獨、夾在字母中間、全部排在一起各比對一次；debug build 每次走這條路都比對）、`cargo test -p layout`、reftest、`css/css-text`、`css/css-fonts` 的 WPT |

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

**Speedometer**：還沒量（使用者要求時量）。

**跑過的檢查**：`cargo test -p text -p layout -p paint -p renderer`、`cargo fmt --check`、`cargo clippy -p text -p layout --all-targets -- -D warnings`、`sanity.py` 的七項、`test.py reftest`（168 個）、`test.py wpt css/css-text css/css-fonts`（7301 個檢查），都沒有非預期的。

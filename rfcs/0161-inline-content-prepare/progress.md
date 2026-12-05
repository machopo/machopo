# RFC 0161 的進度：行內內容的準備

開始日期：2026-12-05

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 字詞拼回一段 | ✅（Speedometer 還沒量） | 2026-12-05 |
| 2. 段落快取不命中時的分析 | | |
| 3. 重建行內內容時重讀、重建的東西 | | |
| 4. 排成行和內容寬度（量了再決定） | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 以字為單位 shaping 的結果和整段 shaping 的相同（run、cluster、glyph 逐項） | `cargo test -p text`（`shape_words`、`shape_words_space` 逐項比對；debug build 每次用到字詞快取都再整段 shaping 一次比對）、`cargo test -p layout`、`python3 scripts/test.py reftest`、`python3 scripts/test.py wpt css/css-text css/css-fonts` |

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

**Speedometer**：還沒量（使用者要求時量）。

**跑過的檢查**：`cargo test -p text -p layout -p paint -p renderer`、`cargo fmt --check`、`cargo clippy -p text -p layout --all-targets -- -D warnings`、`sanity.py` 的七項、`test.py reftest`（168 個）、`test.py wpt css/css-text css/css-fonts`（7301 個檢查），都沒有非預期的。

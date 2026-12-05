# RFC 0160 的進度：文字 shaping 外面每次重做的工作

開始日期：2026-12-05

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 快取命中時不做分析 | ✅ | 2026-12-05 |
| 2. Liberation Sans 的 `space_reach` | ✅（做法等使用者看過） | 2026-12-05 |
| 3. 分析每個字元的成本 | ✅ | 2026-12-05 |
| 4. 以字為單位 shaping 時每個字的固定成本 | ✅ | 2026-12-05 |
| 5. 找第一個可用字型 | ✅ | 2026-12-05 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 段落快取命中時不分析文字，拿到的分析和重新分析的一樣 | `cargo test -p text --test it shape_cache::a_text_shaped_before_is_not_analyzed_again` |
| 決定分析的每個輸入不同時不命中（`AnalysisOptions` 的三個欄位、每個字元的斷行規則和它的長度），各自再來一次時命中自己的 | `cargo test -p text --test it shape_cache::a_text_analyzed_another_way_is_shaped_anew` |
| shaping 讀的每個樣式屬性都在 key 裡（字型、大小、weight、width、style、feature、variation 的 tag、值和數量、語言、字距、詞距）；差一個屬性的兩個 run 不併成一個 | `cargo test -p text --test it shape_cache::every_property_of_a_style_that_shaping_reads_is_in_the_key` |
| 樣式一樣的 run 不管怎麼編號都是同一個 run；run 結束在別處或多一個 run 時不命中 | `cargo test -p text --test it shape_cache::runs_of_styles_alike_are_one_run_however_they_are_numbered`、`shape_cache::styles_for_fewer_characters_than_the_text_has_are_another_text` |
| 兩個 key 的雜湊相同時靠比對分開（key 的每一部分） | `cargo test -p text --lib shape::cache::tests::texts_under_one_hash_are_told_apart` |
| 快取的上限照字元數算（不是 byte），超過時整個重來 | `cargo test -p text --test it shape_cache::the_cache_starts_over_past_so_many_characters` |
| 附著標記的 lookup（mark-to-base、mark-to-ligature、mark-to-mark）和調整單一 glyph 的 lookup 帶 `IGNORE_BASE_GLYPHS` 時，文字照樣以字為單位 shaping，結果和整段逐位相同（標記在空白前、空白後、連續兩個標記） | `cargo test -p text --test it shape_words_space::marks_attached_by_a_lookup_that_skips_bases_stay_with_their_word` |
| 把兩個以上的 glyph 一起看的 lookup（pair、cursive、context、chained context）帶 `IGNORE_BASE_GLYPHS` 時照舊整段 shaping | `cargo test -p text --test it shape_words_space::rules_reaching_further_shape_text_whole` |
| 沒有會造成 emoji 呈現的字元（U+231A 以上、ZWJ、U+20E3）的文字不掃 emoji，結果和掃過的一樣；這個範圍以外沒有字元帶 `Emoji_Presentation` 或 `Emoji_Modifier` | `cargo test -p text --lib analysis::emoji` |
| 只有「留在 Latin」的字元的文字整段是 Latin，不查表；範圍裡每個字元照 ICU 的資料都是 Latin，或是 Common／Inherited 而且 script extensions 包含 Latin | `cargo test -p text --lib analysis::script` |
| 只有「自己就是一個 grapheme」的字元的文字不跑斷詞器，CR 後面的 LF 不是開頭；範圍裡每個字元的 `Grapheme_Cluster_Break` 都是 `Other`、`Control`、`CR` 或 `LF`；ASCII 沒有 default ignorable | `cargo test -p text --lib analysis::tests` |
| 同一個字在不同樣式下各自快取；空白旁邊的 glyph 集合（一個 glyph 一個 bit）有而且只有建它的那些 glyph | `cargo test -p text shape` |
| 同一組 family 和屬性的第一個可用字型只查一次；不同的屬性、不同的清單（包含開頭相同的、順序相反的）各自記；找不到也記；字型集合變了之後重新查；記滿 1024 筆之後從頭來 | `cargo test -p text first_available` |

## 做過的檢查

### 第 1 段：快取命中時不做分析（2026-12-05，Linux x86_64）

新的測試：上面「驗收」的七個（六個在 `crates/text/tests/it/shape_cache.rs`，一個單元測試在 `crates/text/src/shape/cache.rs`：用一個永遠回傳 0 的雜湊，讓所有 key 落在同一格，只剩比對能分開它們）。

mutation test（`mutants-1.toml`，35 條，全部抓到）：

- `RunStyle::is` 的每個屬性各拿掉一條（12 條，variation 的 tag、值、數量各一條）：`every_property_of_a_style_that_shaping_reads_is_in_the_key` 失敗。
- 建 run 的八條（樣式一樣不併、永遠併、比對用的樣式留著上一個 run 的、run 的結尾不更新兩條、超出範圍的號碼不當成第一個樣式、讀超過字元數的號碼、沒有號碼時 run 不到結尾）：`runs_of_styles_alike_…`、`styles_for_fewer_characters_…`、`distinct_style_indices_…`、`font_size_scale_and_weight_…` 失敗。
- `Entry::matches` 的每一項各拿掉一條（9 條）：`texts_under_one_hash_are_told_apart` 失敗。第一次跑時其中 8 條沒抓到：spec 的測試篩選是 `shape_cache`，沒有跑到單元測試（路徑是 `shape::cache`）；篩選改成 `cache` 之後全部抓到。
- 存進快取的分析選項換成預設的、斷行規則換成空的、字元數不計、字元數算成 byte 數（4 條）：`a_text_analyzed_another_way_is_shaped_anew`、`the_cache_starts_over_past_so_many_characters` 失敗。
- 命中時照樣分析、交叉檢查用同一個 analyzer（2 條）：`a_text_shaped_before_is_not_analyzed_again` 失敗。
- 沒有做的：雜湊裡的每一項。拿掉一項只讓更多 key 落在同一格，比對照樣分得開，結果不變，只影響速度。

跑過的檢查：`cargo test -p text`（19 ＋ 50 個）、`cargo test -p layout`（39 ＋ 491 個，補測試之前跑的，之後只改了 `text` 的測試和排版）、`cargo fmt --check`、`cargo clippy -p text --all-targets -- -D warnings`、`sanity.py` 的七項、`test.py reftest`（168 個，沒有非預期的）、`test.py wpt css/css-text`（2751 個檢查，沒有非預期的）。

Speedometer（`bench.py speedometer --against main --runs 5`，`main` 是 b1e2b414，和改之後的輪流各 5 次，每個 suite 取中位數）：

| | 改之前 | 改之後 | |
| --- | ---: | ---: | ---: |
| 20 個 suite 合計 | 916.0 ms | 896.3 ms | −19.7 ms（−2.2%） |
| 幾何平均 | | | −1.7% |
| Editor-TipTap | 118.3 | 112.1 | −5.2% |
| Perf-Dashboard | 54.3 | 50.6 | −6.9% |
| NewsSite-Next | 79.6 | 77.2 | −3.0% |
| NewsSite-Nuxt | 66.6 | 64.5 | −3.2% |
| TodoMVC-WebComponents | 23.5 | 22.6 | −3.6% |
| TodoMVC-Backbone | 23.0 | 22.2 | −3.3% |

20 個裡 15 個變快，變慢最多的是 TodoMVC-Lit-Complex-DOM（21.2 → 21.7，+2.1%，兩邊各次的範圍 20.9–21.4 和 21.2–21.9 有重疊）。尖峰記憶體每個 suite −3.8% 到 +5.3%。沒有重新取樣，文字一類現在剩多少還沒量。

### 第 2 段：Liberation Sans 的 `space_reach`（2026-12-05，Linux x86_64）

原因和做法在 `README.md` 的「詳細設計」（第 2 段）。怎麼查到的：臨時在 `space.rs` 每個回 `Across` 的地方印出行號（查完還原），對這台機器的字型跑 `space_reach`：Liberation Sans 停在 `position()` 開頭的 `skips_bases`，Adwaita Sans 停在 `rule()` 的「三個位置以上的規則含空白」（40 次）。再用 `read-fonts` 列出 Liberation Sans 的 GPOS lookup 和 flag：只有第 3 個（mark-to-base，0x0007）帶 `IGNORE_BASE_GLYPHS`；空白在 GDEF 裡是基字。harfrust 0.15.0 的 `src/ot/lookup/gpos.rs`：`find_mark_base` 用 `IGNORE_MARKS`（第 1193 行），mark-to-mark 用 `lookup_props & !IGNORE_FLAGS`（第 1531 行）。

改完之後 `space_reach` 的結果：Liberation Sans Regular、Bold、Italic、Bold Italic 和 Liberation Serif Regular 是 `Beside`（`skips_marks`），Liberation Mono 是 `Apart`。

新的測試：`marks_attached_by_a_lookup_that_skips_bases_stay_with_their_word`（四種 lookup 各一個字型，四段文字）；`rules_reaching_further_shape_text_whole` 多四個字型（pair、cursive、context、chained context 各帶 `IGNORE_BASE_GLYPHS`、規則只有標記）。

真的字型（臨時的測試，沒有留在 repo：字型在系統的路徑上）：Liberation Sans Regular、Bold Italic 和 Liberation Serif Regular，各 778 段文字、127 萬 byte（U+0021 到 U+017F 和幾個標點、希伯來、希臘、西里爾字母兩兩夾一個空白，每個字元配組合標記在空白前後，加上兩份授權條款的英文），以字為單位 shaping（每個字型 3,571 個字 shaping、594,305 個沿用、約 8 萬次把空白兩側併起來重做），debug build 每一段都和整段 shaping 比對，全部相同。

mutation test（`mutants-2.toml`，11 條，全部抓到）：`IGNORE_BASE_GLYPHS` 不分種類都算、都不算、反過來；single、mark-to-base、mark-to-ligature、mark-to-mark 各自從例外裡拿掉（`marks_attached_…` 失敗）；pair、cursive、context、chained context 各自加進例外（`rules_reaching_further_…` 失敗）。沒有做的：`EmptyExtension`（沒有 subtable 的 extension lookup，用 `write-fonts` 做不出來；它沒有規則，算不算例外結果一樣）。

跑過的檢查：`cargo test -p text`（19 ＋ 51 個）、`cargo test -p layout`（39 ＋ 491 個）、`cargo fmt --check`、`cargo clippy -p text --all-targets -- -D warnings`、`sanity.py` 的六項（`deps`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）、`test.py reftest`（168 個，沒有非預期的）、`test.py wpt css/css-text css/css-fonts`（7301 個檢查，沒有非預期的）。

Speedometer（`bench.py speedometer --against main --runs 5`，`main` 是 b1e2b414，沒有第 1、2 段；和兩段都有的輪流各 5 次，每個 suite 取中位數。第 1 段沒有另外 commit，所以量的是兩段合起來）：

| | 改之前 | 第 1、2 段 | |
| --- | ---: | ---: | ---: |
| 20 個 suite 合計 | 921.6 ms | 885.8 ms | −35.8 ms（−3.9%） |
| 幾何平均 | | | −2.4% |
| Editor-TipTap | 118.7 | 95.8 | −22.9 ms（−19.3%） |
| Perf-Dashboard | 54.5 | 50.8 | −6.7% |
| NewsSite-Next | 80.9 | 77.4 | −4.3% |
| NewsSite-Nuxt | 67.6 | 65.0 | −3.8% |
| TodoMVC-WebComponents | 23.4 | 22.4 | −4.1% |

第 1 段單獨量是 −19.7 ms（TipTap −6.2 ms），所以第 2 段約 −16 ms，幾乎都在 TipTap（112.1 → 95.8）。其他 suite 和只有第 1 段時差不多：它們九成以上命中段落快取，走不到字詞那條路。變慢最多的是 React-Stockcharts-SVG（82.6 → 83.5，+1.2%，兩邊的範圍 82.0–83.5 和 81.6–84.3 重疊）。

**TipTap 的尖峰記憶體多 30 MB**（465 → 495 MB，renderer 312 → 338 MB；只有第 1 段時是 469 → 476 MB）：字詞快取開始收 TipTap 的字。其他 suite −2.2% 到 +4.5%。字詞快取的上限是 2^15 個字，沒有動。

### 第 3 段：分析每個字元的成本（2026-12-05，Linux x86_64）

做法在 `README.md` 的「詳細設計」（第 3 段）。先重新取樣一次（第 1、2 段都在）決定做哪些：TipTap 的分析 20.2 ms 裡 `consume_single_emoji` 7.8、`analyze_with_char_rules` 自己 5.5、`resolve_scripts` 3.3、`scan_emoji_presentation` 自己 1.2、ICU 的斷行 1.1、bidi 0.2；其他 19 個 suite 的分析合計只剩 0.8 ms（命中的不分析了）。

新的測試（都是 `crates/text/src/analysis/` 裡的單元測試）：

- `emoji`：`the_characters_that_make_a_sequence_emoji_are_looked_for`（U+231A、沒有 VS16 的 keycap、ZWJ 接起來的 © 和 ®）、`no_other_character_makes_a_sequence_emoji`（範圍以外的每個字元對 ICU 的屬性；每個字元單獨、以及和範圍以外帶 `Emoji` 的字元相鄰時，逐字掃的結果都沒有 emoji）。
- `script`：`the_characters_that_stay_latin_do_by_the_data`（範圍裡每個字元對 ICU 的 script 和 script extensions；全部放在一段文字裡，正著和倒著逐字解析都是 Latin）、`a_character_of_another_script_has_every_character_looked_at`。第一版的範圍收了整個 General Punctuation，這個測試找出 U+204F、U+205A、U+205D 三個不符合的，範圍改成到 U+204E。
- `mod`：`the_characters_alone_in_their_grapheme_are_by_the_data`、`a_line_feed_stays_with_its_carriage_return`、`characters_ignored_by_default_are_flagged_outside_ascii_alone`。

mutation test（`mutants-3.toml`，18 條，全部抓到）：emoji 五條（門檻差一、不看 ZWJ、不看 keycap、只看最後一個字元、判斷反過來）；script 六條（只看最後一個字元、判斷反過來、四個範圍各放寬到隔壁的區段）；grapheme 六條（每段文字都當成簡單的、LF 一律是開頭、不記 CR、每個 LF 都不是開頭、範圍放寬到組合標記、放寬到 ZWNJ 和 ZWJ）；default ignorable 一條。其中一部分是 debug build 的交叉檢查抓到的（快路徑的結果和慢的不同就 assert），測試在 debug build 跑。沒有做的：把範圍縮小的 mutation（只會讓更多文字走慢路徑，結果不變）；`(!alone || cfg!(debug_assertions))` 拿掉後半（只影響 debug build 有沒有交叉檢查）。

跑過的檢查：`cargo test -p text`（26 ＋ 51 個）、`cargo test -p layout`（39 ＋ 491 個）、`cargo fmt --check`、`cargo clippy -p text --all-targets -- -D warnings`、`sanity.py` 的六項、`test.py reftest`（168 個，沒有非預期的）、`test.py wpt css/css-text css/css-fonts`（7301 個檢查，沒有非預期的）。

Speedometer（`bench.py speedometer --against main --runs 5`，`main` 是 b1e2b414；第 1 到 3 段都在的和它輪流各 5 次）：

| | 改之前 | 第 1 到 3 段 | |
| --- | ---: | ---: | ---: |
| 20 個 suite 合計 | 922.2 ms | 865.9 ms | −56.3 ms（−6.1%） |
| 幾何平均 | | | −3.7% |
| Editor-TipTap | 118.7 | 81.4 | −37.3 ms（−31.4%） |
| Perf-Dashboard | 54.1 | 51.0 | −5.7% |
| TodoMVC-Backbone | 23.0 | 21.9 | −4.8% |
| NewsSite-Next | 80.2 | 76.5 | −4.6% |

20 個裡 19 個變快；變慢的是 TodoMVC-Svelte-Complex-DOM（14.6 → 14.9，+2.1%，兩邊的範圍 14.1–15.1 和 14.7–15.2 重疊）。第 3 段單獨約 −20 ms（合計 885.8 → 865.9），TipTap 95.8 → 81.4。TipTap 的尖峰記憶體 479 → 511 MB（第 2 段的字詞快取，見上）；NewsSite-Next 453 → 492 MB 這一次也多了，前兩次量是 457 → 455 和 461 → 443，沒有查是不是雜訊。

取樣（第 1 到 3 段都在，文字一類照最深的認得出來的 frame 分，每個 iteration 的 ms；Chrome 是同一天稍早的取樣）：

| | 開始前 | 第 1、2 段 | 第 1 到 3 段 | Chrome |
| --- | ---: | ---: | ---: | ---: |
| 文字合計 | 155.8 | 118.0 | 99.2 | 43.4 |
| 　Editor-TipTap | 90.4 | 68.8 | 54.3 | 20.2 |
| 　其他 19 個 | 65.4 | 49.2 | 44.8 | 23.2 |
| 分析 | 39.6 | 27.3 | 12.4 | 0.7 |
| 選字型 | 20.7 | 4.5 | 4.0 | 0.8 |
| harfrust／HarfBuzz | 15.3 | 4.7 | 5.1 | 13.3 |
| shaping 的簿記（run、cluster、字詞）和段落快取 | 20.1 | 22.2 | 20.1 | 14.4 |
| 斷行、fragment、內容寬度 | 29.5 | 31.5 | 29.3 | 約 14 |
| canvas 的文字 | 10.2 | 8.9 | 9.5 | 0.4 |
| 其他（`InlineContent::new` 自己、配置和複製） | 20.5 | 18.9 | 18.7 | 約 10 |

TipTap 現在的文字 54.3 ms：`shape_words` 20.3（自己 6.3、`WordRuns::flush` 6.1、`WordRuns::push` 5.0、雜湊 1.0）、`analyze_with_char_rules` 6.2（自己 3.7）、`InlineContent::new` 自己 3.9、`break_lines` 6.5、`content_widths` 4.8、`fragments` 3.4。

### 第 4 段：以字為單位 shaping 時每個字的固定成本（2026-12-05，Linux x86_64）

做法在 `README.md` 的「詳細設計」（第 4 段）。用 `perf annotate -l` 把 `shape_words`、`WordRuns::push`、`WordRuns::flush` 的取樣對到行：`shape_words` 自己的時間裡字詞快取的比對那一行（`Words::get`）佔 19%；`WordRuns::push` 裡 `Sides::after`／`before` 的二分搜尋佔三成以上。

- 新的測試：`shape::space::tests::glyph_bits_have_the_glyphs_they_are_made_of`（0 到 70000 每個 glyph 的答案、順序不同的集合相等、空的集合、長度剛好到最後一個 glyph）。字詞快取的 key 沒有加新的測試：現有的 `shape_words` 測試已經會在同一個字用兩個樣式時比對。
- mutation test（`mutants-4.toml`，9 條，全部抓到）：bit 的判斷反過來、同一個 word 裡有任何一個 glyph 就算有、只留最後一個 glyph、集合少一個 word、多一個 word、空白之前和之後的集合對調（兩條）、查字和存字時樣式一律當成第一個（兩條）。沒有做的：拿掉雜湊裡的樣式或比對裡的樣式其中一個（另一個還在，結果不變，除非 64 bit 的雜湊相撞）。
- TipTap 單獨量（`bench.py speedometer --suites Editor-TipTap --against main --runs 7`）：117.9 → 78.1 ms（第 1 到 3 段是 81.4）。重新取樣：`shape_words` 20.3 → 18.9 ms，`WordRuns::push` 5.0 → 3.4。
- 改完再對到行，`shape_words` 和 `analyze_with_char_rules` 剩下的時間都平均散在每個字元、每個字上（最高的一行一成），沒有再動。要再省得改存的東西（`README.md` 的「之後的可能」）。

### 第 5 段：找第一個可用字型（2026-12-05，Linux x86_64）

做法在 `README.md` 的「詳細設計」（第 5 段）。第 3 段之後的取樣裡 `FontContext::first_available_font` 在 TipTap 以外的 19 個 suite 合計 5.9 ms（`memmove` 3.1、`QueryState::clear` 0.8、`load_bucket` 0.8），呼叫端是 `layout` 的 `resolve_style_metrics`；之前在 `details.md` 把它記成 canvas 的文字，是照 frame 的名字分的，分錯了。canvas 的 `measureText` 自己是 5.7 ms，其中 `raster::ink_bounds` 3.6。

- 新的測試（`crates/text/tests/it/fonts.rs`）：`the_first_available_font_is_looked_for_once_for_its_families_and_attributes`、`the_first_available_font_is_looked_for_again_once_the_fonts_change`（同一個 family 後來多了一個粗體的 face，答案要換成它；記滿之後從頭來）。查了幾次用 `FontContext::take_first_available_queries` 數。
- mutation test（`mutants-5.toml`，9 條，全部抓到）：字型變了不清、每次都清、清了不歸零、不比屬性、只用清單的第一個 family 查、找到不記、上限差一、從頭來不歸零、不計數。
- debug build 用了記住的答案時也跑一次 query 比對（`docs/testing.md` 的表）。

### 五段合計（2026-12-05，Linux x86_64）

跑過的檢查：`cargo test -p text`（27 ＋ 53 個）、`cargo test -p layout`（39 ＋ 491 個）、`cargo test -p ui`、`sanity.py` 的七項、`test.py reftest`（168 個，沒有非預期的）、`test.py wpt css/css-text css/css-fonts`（7301 個檢查，沒有非預期的）。

Speedometer（`bench.py speedometer --against main --runs 5`，`main` 是 b1e2b414）：

| | 改之前 | 五段都在 | |
| --- | ---: | ---: | ---: |
| 20 個 suite 合計 | 917.3 ms | 859.8 ms | −57.5 ms（−6.3%） |
| 幾何平均 | | | −3.7% |
| Editor-TipTap | 118.5 | 77.3 | −41.2 ms（−34.8%） |
| Perf-Dashboard | 54.3 | 49.6 | −8.7% |
| NewsSite-Next | 79.8 | 76.2 | −4.5% |
| TodoMVC-Backbone | 22.7 | 21.7 | −4.4% |

20 個裡 14 個變快；另外 6 個（都是 TodoMVC 的）在 −0.3% 到 +2.0% 之間，兩邊 5 次的範圍都重疊（例如 TodoMVC-Preact-Complex-DOM 14.4–15.0 對 14.7–15.4）。TipTap 的尖峰記憶體 466 → 503 MB（第 2 段的字詞快取）。

取樣（文字一類照最深的認得出來的 frame 分，每個 iteration 的 ms；Chrome 是同一天稍早的取樣）：

| | 開始前 | 五段都在 | Chrome |
| --- | ---: | ---: | ---: |
| 文字合計 | 155.8 | 93.2 | 43.4 |
| 　Editor-TipTap | 90.4 | 50.5 | 20.2 |
| 　其他 19 個 | 65.4 | 42.7 | 23.2 |
| 分析 | 39.6 | 11.9 | 0.7 |
| 選字型 | 20.7 | 1.8 | 0.8 |
| harfrust／HarfBuzz | 15.3 | 4.8 | 13.3 |
| shaping 的簿記（run、cluster、字詞）和段落快取 | 20.1 | 18.5 | 14.4 |
| 斷行、fragment、內容寬度 | 29.5 | 29.6 | 約 14 |
| 收集行內的項目 | 1.6 | 1.4 | |
| canvas 的文字（這一列照 frame 的名字也收了找第一個可用字型） | 10.2 | 6.7 | 0.4 |
| 其他（`InlineContent::new` 自己、配置和複製） | 20.5 | 18.5 | 約 10 |

`first_available_font` 自己（從它的 frame 往下算，20 個 suite）從第 3 段之後的 5.9 ms 以上降到 0.9 ms；canvas 的 `measureText` 和 `fillText`（從 `shape_canvas_text` 往下算）是 5.9 ms，沒有變，其中 `raster::ink_bounds` 3.6。

還比 Chrome 多的 50 ms 在哪裡：斷行、fragment、內容寬度 16；分析 11（大半在 TipTap：段落快取不命中的那些段落每個字元還是走一次）；`InlineContent::new` 自己和配置 9；canvas 的文字 6；shaping 的簿記 4。harfrust 比 Chrome 的 HarfBuzz 少 8.5。

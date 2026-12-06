# RFC 0161 的進度：行內內容的準備

開始日期：2026-12-05。
完成日期：2026-12-06（Linux x86_64，Fedora 45；`rust-toolchain.toml` 釘的 toolchain）。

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
| 5c. glyph 一筆 8 byte、cluster 不另外存；斷行讀位置表 | ✅ | 2026-12-06 |
| 5d. text node 的字元表照範圍存 | ✅ | 2026-12-06 |
| 5e. 收尾：拿掉舊的表；整套量測 | ✅ | 2026-12-06 |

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
| text node 留下來的字元照範圍存（連續、間隔相同的一段一筆）；一個 run 在它的 text node 裡的頭尾、cluster 的位置，從上一次查到的那一段找起，和每個字元一筆的表的二分搜尋相同 | `cargo test -p layout`：`a_text_sources_characters_are_looked_for_from_the_last`（每種字元表、每個起點、每個 byte 的結果，和搜尋了幾段）、`kept_characters_that_follow_one_another_alike_are_one_stretch`、`a_run_s_part_of_the_data_takes_in_what_collapsed_away_around_it`、`a_character_taken_away_leaves_the_stretches_of_those_before`、`characters_moved_apart_are_stretches_of_their_own`；selection、`dom/ranges` 的 WPT 走到 |
| taffy 給了寬度的盒子真的排版時不量內容寬度；沒有 atomic inline 和 float 的內容，高度變了不重量、不重斷行；排出來的結果和可捲動溢出範圍不變 | `cargo test -p layout content_is_gone_over_once_for_both_content_widths`、`what_shrinks_to_fit_breaks_its_lines_at_its_width`、`a_stretched_items_atomic_inlines_are_sized_of_its_height`；`css/css-overflow`、`css/css-flexbox`、`css/css-grid`、`css/css-sizing` 的 WPT |
| 文字裡的位置是 byte 位移：在某個位置的 cluster 是從那裡或之後開始的第一個；帶的提示不對（另一次 shaping 的）或沒有時結果相同；一份文字自己給的位置不必搜尋 | `cargo test -p text shape_read`（`a_position_is_a_byte_of_the_text`）；debug build 每次查都和整張表的二分搜尋比對、每段文字 shaping 完檢查前提；`cargo test -p layout`、reftest、WPT 走到 |
| 兩個文字 fragment 照值比較 | `cargo test -p layout text_fragments_are_compared_by_value` |
| 分析的結果是文字的每個 byte 一個旗標 byte 和 script、level 的範圍；照 byte 讀到的和每個字元的相同 | `cargo test -p text analysis`；每段文字分析完檢查照 byte 讀的前提（debug build）；簡單的文字一趟填的和一趟一趟分析的比對 |
| shaping 的結果是每個 glyph 一筆 8 byte 的紀錄；cluster 的範圍、寬度、旗標和 glyph 從紀錄和旗標 byte 推出來；太長的 run 切在同一個地方 | `cargo test -p text`（`shape::record` 的單元測試、`shape_records`、`shape_read`、`shape_words_space`）；每段文字 shaping 完檢查紀錄的前提、用到字詞快取的文字整段再 shaping 一次比對紀錄（debug build）；reftest、`css/css-text`、`css/css-fonts` 的 WPT |
| 斷行、max-content 寬度和一行的一片文字從位置表讀：停在哪、可以斷在哪和逐個 cluster 走的相同，寬度相同到加法順序能差的範圍；長文字後面的行和開頭的一樣精確 | debug build 每一行、每次量寬度、每片文字都比對；`cargo test -p text shape_stretch`（17 個）；`cargo test -p layout`（`a_stretch_goes_on_through_the_text_items_that_follow`、`a_line_far_into_a_long_text_fits_what_the_first_does`、`long_text_that_fits_exactly_stays_on_one_line`）；reftest、WPT |

## 做過的檢查

第 1 到 3 段和 4a 在 2026-12-05、4b 到 5d 在 2026-12-06，都在 Linux x86_64 上做。下面的「第 N 條」是 `README.md` 的「已決定的事項」。

**新的測試**：

- 第 1 段（`text` 的 `shape_words.rs`，8 個；每個都把以字為單位的結果和另一個關掉字詞那條路的 `ShapeContext` 整段 shaping 的逐項比對：run、cluster、glyph、variation 的座標）：留著的字換了位置（前面有兩個 byte 的字元，byte 和字元的位移不一樣）時 cluster 的三個範圍和 run 的範圍；兩個字級的兩個 segment 各自的空白和字，第二個 run 的 cluster 和 glyph 接在第一個後面；一個字裡兩種字型（做出來的字型加 Ahem），留著之後再遇到；空白兩邊一起重新 shaping 時換掉原本接上的，scale 不是 1 時也是；第二個 run 裡的重新 shaping（run 的第一個字、run 的前兩個字）不動到前一個 run；兩種字型各自的 `space_reach`，留著的字照自己字型的；segment 以空白、以 object 開頭，帶 mark 的空白不是單一個空白；glyph 和 cluster 的容量等於字元數。
- 第 2 段（`crates/text/src/analysis/mod.rs` 的 unit test，6 個；`analyzed` 這個 helper 每次都把 `analyze` 的結果和一趟一趟分析的 `analyze_each` 比對，release build 也比）：範圍裡的 650 個字元，每個單獨、夾在兩個 `a` 中間，各在 LTR 和 auto 的 base direction 下，再全部排成一段、倒過來排成一段（`a_plain_text_s_characters_are_what_each_pass_finds_of_them`；數量寫死，範圍多一個少一個都會錯）；範圍外面緊鄰的（U+0250、U+200F、U+202A–U+202E、U+204F）和每一種不該有的（別的 script、combining mark、ZWJ、emoji、箭頭、inline object）共 19 個字元，單獨、在文字的前面和後面，都不走那條路；base direction 是 RTL、要 word boundary 時不走，結果照原本的；有兩個、三個 byte 的字元的文字，寫死每個旗標落在哪些字元、斷行機會的 byte 位置、CR LF 的 grapheme；`break-all`、每個字元各有規則時的斷行機會，同一個 `Analyzer` 先後用兩種規則；空的文字三種 base direction 的 level（不查斷行、不算一趟的那條路）。
- 第 3 段：`text` 的 `font_service` 2 個（一個記下被問了哪些 script 的假 service：只有引號和破折號的文字要 Latin；Latin 的文字裡有一個別的 script 的字母時還是逐字元看；只有別的 script 的文字不要 Latin）；`text` 的 `fonts` 2 個（兩張表各自：同一個 key 讀一次，大小、字型、座標、設定的 axis、值、順序不同的各讀一次，值和直接讀的相同；1024 筆時第一筆還在，再多一筆就全部重讀）；`text` 的 `shape_cache` 1 個（`a_run_s_kept_metrics_are_by_its_own_font_size_and_coordinates`：兩個 run 兩個字型；測試用的字型沒有 variable 的，variation 的座標是把 shaped text 複製一份、手動填的）；`layout` 的 `shaping` 3 個（元素、它的文字、繼承它的元素共用一份轉好的字型，不同大小、weight 各一份，重複出現的不重做；9 個大小之後重複最後一個，找到的是它、不是前面的，剛好第 8 份找得到、第 9 份找不到；第二次排版同一個字型不讀 metrics，讀的次數寫死）；`layout` 的 `text.rs` 的 unit test 2 個（`a_removed_space_leaves_the_runs_with_their_own_text`：被拿掉的空白是 run 的結尾、是整個 run、是同一個文字自己的換行拿掉的、是前一個文字的，兩個、三個、四個 byte 的字元的 byte 位移和 UTF-16 位置；`tags_are_at_bytes_of_the_text`）。
- 4a：`text` 的 `shape_read`（新檔）4 個（`clusters_are_read_in_order_one_or_a_range_at_a_time`、`a_cluster_s_advance_takes_the_spacing_it_is_asked_with`、`a_cluster_inside_a_grapheme_cluster_starts_none`、`a_byte_s_direction_and_a_run_s_start_are_the_text_s_to_say`）；`layout` 的 `inline.rs` 的 unit test `a_character_s_style_is_its_range_s_however_it_is_asked`（照順序、倒著、從任何一個位置開始亂序問，結果相同；照順序和倒著時游標一次移一個範圍；沒有範圍、第一個範圍不從 0 開始）；`layout` 的 `svg` 的 `svg_text_runs_have_their_glyphs_and_their_element_s_font`（原本 SVG 文字的測試只看每個字元的位置，沒有看 run 的 glyph 和它用哪個元素的字型）；`text` 的 `shape_cache`、`shape_words`、`shape_words_space` 讀表的地方改走新的問法或 `*_for_testing`。
- 4b：`text` 的 `shape_read` 2 個（`plain_clusters_are_walked_until_one_is_not`：每個 cluster 的位置、寬度和性質對照 `Cluster`，只有 U+0020 和 U+3000 是會掛的空白，tab、soft hyphen、強制換行、inline object 各自停下一次走訪，範圍的結尾、`byte_end`、`visit` 說停；`a_plain_cluster_inside_a_grapheme_cluster_starts_none`：Devanagari 的 conjunct 在 Ahem 是三個 cluster、一個 grapheme）。`layout` 的 `inline.rs` 的 unit test 4 個，直接呼叫兩條路、比對行相同，並數逐個處理的 cluster：`plain_clusters_of_a_line_are_taken_at_once`（普通的文字 0 個；tab、soft hyphen、強制換行各 1 個；行頭一個比行寬的字整行逐個；剛好排滿；`break-spaces` 的空白佔寬度、後面可斷，括號前也可以；`overflow-wrap` 斷在字中間、有斷行機會時斷在那裡、不斷在 grapheme 中間、不斷在行頭）、`a_stretch_of_plain_clusters_ends_with_its_style`（同一個 run 裡樣式換成不換行的）、`a_stretch_that_fits_leaves_where_the_line_could_end`（放得下的一段留下的兩個可以斷的地方，被後面不換行的文字用到）、`plain_clusters_are_measured_at_once`（內容寬度）。`layout` 的 `inline`（整合）3 個：`a_line_ends_at_an_opportunity_before_text_that_does_not_wrap`、`a_line_may_start_after_a_space_that_breaks`、`content_is_gone_over_once_for_both_content_widths`（`LayoutUpdate` 的 `content_widths_measured`：沒有 atomic inline 1 次，有 2 次加它自己的）。
- 4c：`layout` 的 unit test `text_fragments_are_compared_by_value`（fragment 的每個欄位、共用紀錄的每個欄位各自不同時不相等；不是同一份紀錄、同一份 shaped text、同一個樣式或文字來源但值相同時相等；同一份 shaped text 的另一段、glyph 相同但 cluster 不同的一段、自己存 glyph 的和拿一段的，都不相等；自己存 glyph 的問了 cluster 也不算算過）。`layout` 的 `update` 3 個：`text_fragments_share_what_their_run_and_style_give`（四行一個 run 建一份、換寬度重排建 0 份、每個樣式一份、只改顏色時只重做那個元素的而且 fragment 拿到新的樣式、`<br>` 的、同一個元素的兩個 text node 各一份而且 cluster 的位置各自從 0 起、一個 text node 兩個字型各一份；空白的寬度各讀幾次）、`text_fragments_made_again_are_of_the_text_as_it_is_now`（`text-indent` 是百分比時 tab 的寬度隨寬度變，重排後 glyph 的位置是新的）、`substitutes_and_line_ends_have_their_fonts_metrics`（省略號和 soft hyphen 的連字號的字型、字級、ascent／descent、樣式和寬度；行尾那一格的寬度和高度，`<br>` 的也是）。
- 4c 之後（run 在 text node 裡的頭尾從上一次的位置找起）：`layout` 的 unit test `a_text_sources_characters_are_looked_for_from_the_last`：四種表（全是一個 byte 的、混著三個 byte 的和中間有空缺的、空的、一筆的）上，每個起點（包括超過結尾的）、每個 byte 的結果和整張表的二分搜尋相同，搜尋的字元數不超過相隔的 byte 數（往回時不超過起點之前的）；全是一個 byte 的不搜尋；幾個點的搜尋範圍逐一寫明。
- 4d：`inline.rs` 的 `content_is_gone_over_once_for_both_content_widths` 加兩種（給了寬度的 block、一般的 block，都是 0 次）；`flex.rs` 的 `what_shrinks_to_fit_breaks_its_lines_at_its_width`（flex 和 grid 的 item 各斷一次行、各量一次內容寬度）、`a_stretched_items_atomic_inlines_are_sized_of_its_height`（列高由旁邊的 item 決定時，被拉高的 item 裡百分比高度的 inline-block 和 float 照新的高度重新排，float 旁邊的行跟著它的高度）。
- 5a：`text` 的 `shape_read.rs` 的 `a_position_is_a_byte_of_the_text`：兩個 byte 的字元和一個 byte 的混著時，每個 cluster 的位置、下一個位置、run 和整段的範圍；每個 byte（cluster 的開頭、中間、最後一個之後）對到第幾個 cluster；沒有提示時搜尋了幾個 cluster（逐一寫明，ASCII 是 0）；拿另一份文字的位置來問（提示太後面、太前面兩個方向）結果相同，而且是搜尋來的；一份文字自己給的位置（cluster 的、下一個、run 的、頭尾）都不搜尋；位置照 byte 比較和 hash；改一個 cluster 的寬度照位置找。
- 5b（都在 `text`）：`analysis.rs` 的 `scripts_and_levels_are_the_stretches_they_hold_over`（Latin、Hebrew、Han 混著時 run 的結尾、script 和 level，包括只有 level 變、只有 script 變；每個 byte 在哪個 run、文字結尾沒有；emoji 在哪些 byte 的範圍裡），`analyzer_flags_special_characters` 補上兩個 byte 的字元之後的 inline object、object 後面的 mark、prepend 之後的 object、文字開頭的 object。`analysis` 的單元測試：簡單的文字每個 byte 一格、字元中間和文字之外沒有旗標、只有一個 run、`grapheme_end` 和 `starts_grapheme` 在 CR LF 和文字結尾的答案。`shape_words.rs`：字詞快取的上限照字元不照 byte（32 個字元 48 byte 的留著、34 個的不留）；逐字元的樣式照字元查（前面有兩個「字母加 mark」的 grapheme）；有 emoji 的 segment 不切成字；emoji 用 emoji family 的字型、自己一個 run。`shape_words_space.rs`：空白前面是兩個 byte 的字元時不算 mark；多個字元的 cluster（空白加 mark 的 ligature、soft hyphen 加字母的 ligature）的旗標照全部字元和最後一個字元；測試用的字型多一個可以指定的字元（`Rules::also`）。`shape_read.rs`：字元中間的 byte 的 level 是那個字元的。
- 5c 的存法（都在 `text`）：`shape/record.rs` 的單元測試 10 個（一筆 8 byte；cluster 照開頭分組；旗標照第一個 glyph；沒有 glyph 的 cluster、強制換行各是一筆「沒有 glyph」；位移只留非零的、y 反向；glyph id `0xFFFF` 以上是 0；byte 和 glyph 數各自的切點，前一個不切、到了才切；複製進來時整個放得下、跨過切點、自己就比 run 長三種；inline object）。`analysis` 的單元測試：字元的其他 byte 重複「是什麼」、不帶前面那兩個旗標；一段 byte 的「都是空白／都可忽略」；grapheme 的結尾跳過後面可忽略的字元（joiner），但不跳過自己是 grapheme 開頭的可忽略字元（Hangul filler 加母音）。`shape_records.rs`（新，13 個）：太長的一段切成兩個 run（一個字元 1、2、3 個 byte 各一種；切點落在快取裡的字中間；併起來重新 shaping 的字跨過切點；glyph 數先到上限）；兩個 run 之間的位置、從後面走、從兩頭走、落在 run 最後一個 cluster 中間的 byte；沒有字型時沒有 run；x/y 位移（整段和逐字拼的一樣多、重新 shaping 之後不留舊的、span 的任何一段從左從右給的 glyph）；別的 shaping 給的位置（指著 cluster 的第二筆、指著前一個 cluster 的 glyph、run 的開頭落在別人的 run 裡、結尾落在別人的 cluster 中間）要搜尋；簡單的 cluster 的迴圈給的位置不必搜尋；tab 的寬度寫回第一筆；兩個字型的字各自的位移和切點；逐字 shaping 放棄、改整段時不留下位移；重新 shaping 之後 run 的最後一個 glyph。`shape_read.rs`、`shape_words.rs` 照新的讀法改寫（搜尋的次數、容量、`cluster_range_for_testing`）。
- 5c 的讀法（斷行讀位置表）：`text` 的 `shape_stretch.rs`（新檔，17 個）：一段走到行寬為止、空白掛出去或佔位置、`overflow-wrap` 斷在字中間、一段跨過後面的 run、一行要另外處理的字元逐個走、讀表和逐個走在 8 種 Ahem 文字和三種自製字型（兩個 glyph 的 cluster、ligature、蓋住斷行機會的 ligature）上每個起點、每個行寬都相同（二十萬次以上的比對）、寬度是負的 run、沒有 glyph 的 run、設了寬度（tab）之後表作廢、一片文字是它的 cluster 當成一個讀（每個範圍、每個截止的 byte、正反向、有沒有 spacing）、cluster 裡 glyph 相加的順序、斷過行之後一片文字從表上讀、長文字後面的一段和開頭的一樣精確、非有限的寬度不影響後面的 run、範圍的 byte、`first`／`pass`／`position`、`plain` 從上次停的地方接。`layout` 的 `inline.rs` 單元測試 4 個（一段跨過後面的文字 item、哪些 item 連在一起、幾個 run 的 cluster 一次量、debug 比對只容許寬度的差），整合測試 `a_line_far_into_a_long_text_fits_what_the_first_does`（80×150 個等寬字、三種不是整數的字級，每行都剛好 80 個）、`long_text_that_fits_exactly_stays_on_one_line` 多一個每段方向一個 run 的片語。
- 5d（`layout` 的 `text.rs` 的單元測試）：七種字元表（一個 byte 一個、長度交錯、空的、一個、中間有收合掉的、一個變兩個的、兩個 unit 的）各切成哪幾段、展開回去和原本的相同，同一個 byte 的兩個、間隔超過 16 bit 的各自一段，經過 `collapse_white_space` 的 ASCII、有收合的空白、三個 byte 一個字元、surrogate pair 的 text node 各切成哪幾段；拿掉最後幾個字元之後和只加前面幾個的相等（fragment 的來源照值比）；位置往後移之後和照移過的位置加的相等；從每個起點查每個 byte 都和整張表的二分相同、搜尋的段數是預期的（在那一段或下一段時是 0）、查完記著那一段；一個 run 的範圍把前後收合掉的空白算進去。既有的測試（`an_expanded_character_keeps_its_source`、`a_removed_space_leaves_the_runs_with_their_own_text`、fragment 的相等）改成經過展開的表比。
- 5e（拿掉舊的表之後補的，原本靠 debug build 的比對守）：`shape_read` 的 `a_space_and_a_no_break_space_separate_words`（空白和 no-break space 是 word separator、ideographic space 不是，從 `word-spacing` 加在哪幾個 cluster 上看）；`shape_words_space` 多一個斷言（帶著 combining mark 的空白不是 word separator）；`shape_words` 的 `default_ignorable_after_space_joins_with_space` 多一段文字（soft hyphen 前面還有一個字的）；`shape::record` 的單元測試多一個斷言（強制換行的紀錄前面可以安全斷開）。

**mutation test**（`test.py mutate`，每一步一份 spec，在 `systemd-run --user --scope -p MemoryMax=16G -p MemorySwapMax=0` 底下跑；每一份最後都全部抓到。spec 在 RFC 完成時刪掉了，要看的話在 git 的歷史裡）：

- `mutants-1.toml`（37 條）。第一次跑漏 2 條，補了測試：重新 shaping 的那一段沒乘上文字的 scale（沒有 scale 不是 1 又會重新 shaping 的測試；補在 `words_shaped_again_with_the_one_before_replace_what_they_were`）；留著的字用第一個字型的 `space_reach`（原本的測試裡只有空白那一步看得出差別，補了「空白後面的字」的 kerning；`a_kept_word_joins_by_its_own_font`）。
- `mutants-2.toml`（41 條），沒有補測試：範圍（6）、旗標（13）、CR LF 的 grapheme（4）、斷行機會（3）、填的內容（3）、什麼時候走（6）、空的文字（3）、每種規則的 segmenter（3）。「segmenter 每次都重建」結果一樣、只是慢，記在 `docs/test-gaps.md`。
- `mutants-3.toml`（43 條）：fallback 的 script（2）、共用的字型（12）、metrics（17）、收集文字（12）。漏 2 條，補了測試：找字型時只看最近 7 份（測試沒有釘住 8；補了剛好第 8 份的案例）；run 的 metrics 不看它自己的 variation 座標（測試用的字型都不是 variable 的；補了手動填座標的測試）。「留在 Latin 的文字還是逐字元查 script」結果一樣、只是慢（`docs/test-gaps.md`）。
- `mutants-4a.toml`（34 條）：讀的問法（18）、樣式的範圍和游標（10）、一行的 slice 和 glyph run（4）、SVG 文字（2）。漏 2 條，補了測試：SVG 文字的 run 沒有 glyph、run 用第一個字元所在元素的字型（都是既有的行為原本沒有測試守著）。沒有放進 spec 的：會讓斷行不前進的（接續的 token 指回同一個 cluster、忽略接續的位置），測試會卡住到逾時而不是失敗；這幾處的邏輯沒有改，只換了型別（`usize::MAX` 改成 `None`）。
- `mutants-4b.toml`（59 條）：`plain_clusters`（13）、找行尾（27）、內容寬度（17）、只走一遍（2）。漏 7 條，補了測試：inline object 當成普通的、剛好排滿行寬算放不下、`break-spaces` 的空白後面的斷行（找行尾和內容寬度各一）、樣式延續到文字結尾、cluster 都當成 grapheme 的開頭、斷在 grapheme 中間。「位置從文字的第一個 cluster 算起」那一條用 `layout` 的測試跑會卡住（行永遠不結束），spec 裡指定它只跑 `text` 的測試。等價、沒有放進 spec 的（`docs/test-gaps.md` 的「排成行時一段普通的 cluster 一次處理的幾件省事」）：放不下又沒有地方斷時這一行改成逐個（`plain = false`）；最後一個斷行機會之前的「字中間可以斷的地方」不存；停在不普通的 cluster 時直接逐個處理它；內容寬度裡不掛的 cluster 把「有條件地掛」的旗標清掉（掛出去的寬度同時歸零，旗標不影響結果）。
- `mutants-4c.toml`（71 條）：fragment 的相等（18）、共用紀錄的相等（17）、cluster 和行尾（6）、共用和留著（16）、行尾的量（6）、省略號和連字號（4）、紀錄的內容（4）。第一輪漏 3 條，補了 `substitutes_and_line_ends_have_their_fonts_metrics` 之後抓到：`<br>` 和文字的行尾的 ascent／descent（原本就沒有測試）、省略號沒有字型。等價、沒有放進 spec 的（`docs/test-gaps.md` 的「比較兩個文字 fragment 時的幾條捷徑」）：同一份紀錄不逐欄比、同一份 shaped text 的同一段不逐個 glyph 比（`Arc::ptr_eq` 的捷徑各自拿掉結果相同）；`first_cluster_start` 在 cluster 算過時直接讀；`line_end` 裡 `<br>` 的 run 編號不在 shaped text 裡時回傳 `None`（不會發生，留著是因為建紀錄會用它索引）。
- `mutants-4c-lookup.toml`（12 條）。等價、沒有放進 spec 的（`docs/test-gaps.md` 的「建文字 fragment 時，run 在 text node 裡的頭尾從上一次查到的地方找起」）：`run_source` 不傳上一次的位置、各個 brush 共用一個、開頭不歸零，結果都相同。
- `mutants-4d.toml`（7 條）。第一次跑漏 1 條（只有 float 時高度變了不重排）：測試裡的 flex container 自己有高度，item 一開始拿到的就是那個高度，沒有「變」；改成列高由旁邊的 item 決定之後抓到。
- `mutants-5a.toml`（23 條；一部分是 debug build 的比對抓的）。第一版的 16 條全抓到（慢是量測才看到的，見下面）。第三版第一次跑 25 條漏 3 條：「提示永遠不用」結果相同、只是慢，補了「自己的位置不搜尋」；「提示指到太前面的 cluster 也接受」補了反方向的過期提示；「提示超過 cluster 的數目也接受」是多餘的條件（前一筆不存在時本來就不接受），從程式裡拿掉。
- `mutants-5b.toml`（40 條；一部分是 debug build 的比對抓的）。第一次跑 34 條漏 9 條，都補了測試：inline object 自己是一個 grapheme（要 prepend 字元才分得出來）；樣式照 byte 或照 grapheme 查（兩條）；有 emoji 的 segment 也切成字、emoji 不問 emoji 字型（兩條，原本就沒有 shaping 這一層的測試，測試字型沒有 emoji）；空白前一個字元往回一個 byte 找；cluster 的空白／可忽略／soft hyphen 只看第一個字元（三條，要多個字元的 cluster）。改寫 `itemize` 之後又漏 1 條（文字開頭不是 grapheme 的開頭），是下面「找到的問題」說的那個多餘的條件。沒放進清單的等價變異：「單一 segment 的捷徑永遠不走」（結果相同、只是慢，debug build 有比對）；`WordRanges` 對字元中間的 byte 也問一次（沒有旗標、也不是空白，什麼都不改，所以迴圈不檢查字元的邊界）。
- `mutants-5c.toml`（246 條：存法那一次的 116 條、後面幾輪讀法的 38 條、位置表和新讀法的 70 條、`layout` 的 22 條；一部分是 debug build 的比對抓的）。
  - 存法那一次：第一次跑 117 條漏 16 條、1 條規格寫錯編不過；都補了測試之後重跑那 17 條全抓到：重新 shaping 之後 run 的最後一個 glyph；一個字第二個字型那一段的位移編號；太長的字的切點（從文字開頭算、從 scratch 的第一個 glyph 算，兩條）；放棄逐字 shaping 時留下的位移；位置的提示指著 cluster 的第二筆、指著 run 的第一筆但前一個 run 還沒結束（兩條）、落在 run 最後一個 cluster 中間時要換到下一個 run；tab 加別的字元不是 tab；沒有位移時從右邊給 glyph（原本的測試文字剛好是迴文）；從右邊給時位移從哪裡開始；從左邊給時第二個以後的位移；`plain_clusters` 給的提示；grapheme 的結尾遇到「自己是開頭的可忽略字元」。拿掉 1 條等價的（「下一個 run 就是後面那個，不管它有沒有紀錄」：run 都有紀錄）。沒放進清單的等價變異：複製字的紀錄時「字自己沒有切點」這個條件（放得下就一定沒有，拿掉了、改成 debug 的檢查）；`plain_clusters` 先用一次比較濾掉大部分 cluster 的那個條件（拿掉結果相同、只是慢）；從後面走時記住的 run（只是少找幾步）。
  - 整份：第一次跑 247 條漏 5 條。cluster 裡的幾筆從最後一筆加起：原本的測試字級下三筆的和剛好和順序無關，加了一個有關的字級，並檢查它真的有關。有「沒有 glyph 的紀錄」的 run 算簡單的：加了字型把字元拿掉、那個字元自己一個 run 的測試（一片文字的 `has_glyphs` 要是 false）。沒有 cluster 從那裡開始的 byte 拿到下一個 cluster 的紀錄：加了 ligature 蓋住一個斷行機會的字型（空白和後面的字是一個 cluster，那個字前面可以斷行、但沒有 cluster 從那裡開始）。往回找時「只留最後一個字中間可以斷的地方」的條件寫了兩次，拿掉一處另一處擋著：改成只算一次。等價，從清單拿掉：位置的提示指著沒有紀錄的 run 時不採用（byte 範圍不是空的 run 一定有紀錄，debug build 每段檢查）。
  - 沒放進清單的等價變異記在 `docs/test-gaps.md`（`record_at` 的三個早退、找到字中間的位置之後不再查紀錄、`glyph_in` 先驗證提示）；「run 沒有緊接在前一個後面就不算簡單」沒有測試（做不出洞），記在同一份的「能補、還沒補」。
- `mutants-5d.toml`（46 條）。第一次漏 2 條，都補了測試：同一個 byte 的字元併進同一段（實際的文字不會有，測試直接給）；一個 run 的結尾取「前一個字元的結尾」而不是「下一個留下來的字元的開頭」（run 後面有收合掉的空白時才不同，原本沒有這種測試）。
- 收尾時拿掉舊的表之後重跑（233 條：5b 的 32 條、5c 裡 `shape/mod.rs`、`shape/read.rs`、`shape/record.rs` 的 155 條、5d 的 46 條；`cargo test -p text` 和 `cargo test -p layout`）：這些原本有一部分是 debug build 和舊的表的比對抓的。229 條照樣抓到，漏 4 條，都補了測試（上面「新的測試」的 5e）之後抓到：字詞之間找可忽略的字元時多看一個 byte；強制換行的紀錄丟掉旗標；帶著別的字元的空白算成 word separator；no-break space 不算 word separator。

**做成的樣子：和預想不同的前提、中途改掉的做法**：

- 第 1 段，比預期簡單的一處：原本打算在接的時候重算每個字最後幾個 cluster 的「是不是 grapheme 的結尾」（要看字後面的字元）；讀 `itemize` 之後確認 segment、字和字裡每個字型的那一段都只在 grapheme 的邊界切開，字後面一定是 grapheme 的開頭，所以不用重算，改成 debug assert 守著這個前提。
- 第 2 段說的是「一趟做完」，做出來是兩趟：斷行的表（`line_table::line_breaks`）還是在前面自己走一趟。它照字走、表決定不了的字整個交給 ICU4X，和每個字元填一筆的迴圈合不起來；併起來記在 RFC 的「之後的可能」。
- 4a 是行為不變的一步：`layout` 讀 `ShapedText` 的 cluster、glyph 和字元分析的地方（`inline.rs` 34 處、`text.rs` 9 處、`svg_text.rs` 7 處）改成經過 `text` 的 `shape/read.rs`；`fragment.rs`、`paint`、`renderer` 和 `text` 的 `line.rs` 原本就只用 `GlyphSpan`，只改型別。做成的樣子和草稿不一樣的地方在 RFC 的「目標的形狀」第一節。
- 4b 的條件改過一次（第 12 條）：第一版照 RFC 原本的條件（`overflow-wrap: normal`、不是 `break-spaces`）做，TipTap 的 `try_line` 反而多了 40%，計時沒有變（63.5 對 63.7 ms）。TipTap 的文字是 `white-space: break-spaces` 加 `word-wrap: break-word`（ProseMirror 自己的樣式），快的路一行都沒走到，逐個 cluster 的那條路又因為迴圈改寫多了判斷；內容寬度少的一半全是「只走一遍」。放寬到這兩種樣式之後才是「量測」裡 4b 取樣表右邊那一欄。逐個 cluster 那條路在 TipTap 上的成本，大頭是 `overflow-wrap` 不是 `normal` 時每個 cluster 存一次行的狀態（緊急斷行用）；快的路一段最多存兩次。
- 4c 做成 `layout` 的 `SharedTextRun`（第 13 條），`InlineContent` 照（run 的編號，brush）留著；原本是 `TextFragment` 欄位的十二項改成方法（`font()`、`style()`、`ascent()`……）。量測是在加 debug build 的交叉檢查之前跑的（那個檢查不在 release build 裡）。
- 4d（`compute_inline` 的 measure 在 `inputs.known_dimensions.width` 有值時不算 `fit`）前置的確認：taffy 的 leaf 把 measure 回報的寬度用在兩個地方（box 沒有別的寬度時當它的寬度，和它自己那份可捲動溢出範圍），taffy 給了寬度時只剩後者，那一份會變（第 15 條）；`layout` 的可捲動溢出範圍是從 fragment 算的，`css/css-overflow` 的 WPT 沒有變化。`InlineContent::set_height`（沒有 atomic inline 也沒有 float 時，高度變了不丟掉內容寬度和 item 的大小）是改既有測試的預期時看到、一起做的：flex 的 item 被拉到列高時 measure 拿到新的高度，原本因此重量內容寬度，而量內容寬度會丟掉斷好的行；grid 在列高定了之後還會再問一次內容寬度（帶著高度），同樣丟掉。
- 5a 的前提和預想的不同：原本要確認「cluster 把整段文字不留空隙地切完」，不成立。找不到任何字型的字元（`layout` 的 `font_service::files_are_asked_for_sixteen_at_a_time`：字型還沒送到）沒有 cluster，也不在任何 run 裡。位置的定義因此是「從那裡或之後開始的第一個 cluster」，依賴的只有順序和不重疊（debug build 每段文字 shaping 完檢查），5c 照這個設計 run 的結尾。5a 只改 `text`，`layout` 沒有動（4a 之後它不對位置做算術）。
- 5b 除了分析的表（`TextAnalysis` 不再有每個字元一筆 12 byte 的 `CharInfo`；第 21 條），shaping 裡原本用「第幾個字元」定址的地方都換成 byte 位移：`itemize`、整段 shaping 的 grapheme 迴圈、字詞的切法（`WordRanges`）、把 shaper 的 glyph 做成 cluster（給 shaper 的 cluster 值從 run 裡第幾個字元換成 run 裡的 byte 位移）、字詞快取（`WordRun` 不存字元數）；`ShapedCluster` 和 `ShapedRun` 的 `char_range` 拿掉（`ShapedCluster` 32 → 24 byte）。和原本不同的行為一處：`ShapedText::bidi_level_at` 給字元中間的 byte 時，原本回答「下一個字元」的 level，現在是「這個字元」的；唯一的呼叫者（`layout` 準備行內內容時問 tag 所在的位置）給的都是字元的邊界，結果不變。
- 5c 的存法（每個 cluster 一筆 24 byte 的 `ShapedCluster` 和每個 glyph 一筆 16 byte 的 `ShapedGlyph`，換成每個 glyph 一筆 8 byte 的 `GlyphRecord`：一個字元一個 glyph 的文字，每個字元從 40 byte 變成 8 byte）和原本的設計不同的兩處。**tab 保留它的空白 glyph**：tab 一直是 shaping 成一個空白，排成行時把 tab stop 的寬度寫回去（`set_cluster_advance`）；原本的設計寫「tab 是沒有 glyph 的紀錄」，那會改掉畫出來的 glyph（少一個空白的 glyph，畫面上沒有差別，但 paint 的結果和既有的測試都要跟著變），所以沒有照做，寫回的寬度在那個 cluster 的第一筆上。**x/y 位移是整段文字一個稀疏的表**（`GlyphOffset`）：原本的設計寫「只在有非零的 run 另外存」；每個 run 一份的話，同一段文字整段 shaping 和一個字一個字拼會切成不一樣的份數，一張表就沒有這個問題，Latin 文字也不必為每個 run 多留一個欄位。另外：字詞快取多帶 shaper 給的第一個和最後一個 glyph 的 id（`GlyphEnds`），因為「字型的規則會不會跨過空白」要問原本的 id，而強制換行的紀錄沒有 id；cluster 的寬度是它的幾筆從 `0.0` 加起，和原本逐位元相同；`ShapedCluster` 留著當「讀出來的值」（`Cluster::record`），只給測試和比較用；debug build 只在整段 shaping 的那條路建舊的兩張表（`shape/before.rs`）逐一比對（第 19 條），另外檢查紀錄依賴的前提，以及「沒有 spacing 的 span 直接走紀錄」和「一個 cluster 一個 cluster 讀」給的 glyph 相同。
- 5c 對外的 API 變了的地方：`Clusters` 不再知道確切的個數（不是 `ExactSizeIterator`；`cluster_count` 要走一遍，另有不必走的上限 `cluster_count_at_most`，`layout` 預留 `Vec` 時用它）；`ShapedRun::cluster_range` 換成 `glyph_range`，多一個 `number`（它是第幾個 run）；同一個字型的一段文字不保證是一個 run（`OpenRun`：cluster 的開頭離這一段的開頭超過 16383 byte，或這一段前面已經有 65535 筆紀錄，就從這個 cluster 開始新的 run；規則只看前面的 cluster，所以整段 shaping、字詞快取複製進來、併起來重新 shaping 都切在同一處）。第二版時 `layout` 只改一行，後面幾輪 `layout` 的三個迴圈都改了。
- 5c 分兩次 commit：存法先以未完成的狀態 commit（`3c7cb5da`，第 23 條），因為讀比 5b 貴、blink-perf 的阿拉伯文和印地文兩頁變慢（下面和「量測」的 5c 表）；照 Blink 的讀法做了一個沒有 commit 的原型量過（第 23 條的實驗），再重寫成正式的（`shape/positions.rs`，第 24、25 條），連同後面幾輪讀法欠的測試和 mutant 一起收尾。
- 原型做的事：每筆紀錄一個「整段文字到它為止的寬度」（`f64`）的位置表和每個 run「從它起第一個不簡單的 run」，一段文字第一次斷行時才建（`OnceLock`）；`Clusters::plain_fit`，整段放得下就比一次，放不下在表上二分、往回掃旗標 byte 找斷行機會；一段可以跨 run（連續的文字 item 在同一個樣式裡當成一段讀，哪些 item 連在一起算一次、留著）；建行時一片文字的寬度，位置表建好了就直接相減。debug build 把新讀法和逐個 cluster 走的結果逐行比對，寬度的加法順序不同，所以數字允許差千分之一。當時沒有回答的（後來的答案在第 24、25 條）：寬度和 5b 差到最後幾個 bit 這件事要怎麼處理（接受）；位置表每筆 8 byte 在很長的文字上的成本（TipTap 看不出來，沒有另外量）；寬度是負的 glyph、有 spacing 的文字都還走舊路（照舊）。
- 正式版和原型不同的地方：
  - **位置表的精度**。正式版先把表改成「run 裡 `f32` 累計、每個 run 一個 `f64` 的起點」（小一半），多個 run 的長文字測試在 debug 的內容寬度比對失敗（136659.89 對 136675.83）：長的 run 後面的寬度帶著前面每個 glyph 的捨入誤差。改回整段文字一張 `f64` 的表、一趟建完；非有限的寬度不加進去，那個 run 不算簡單。
  - **max-content 讀同一張表**（`plain_advance`；原型只改了斷行）。
  - **debug 比對的容許值**從固定的千分之一改成照加法次數算（`text::sums_apart`）：位置完全相同、寬度在加法順序的範圍內；有 cluster 的結尾落在行寬的這個範圍裡時那一行不比。
  - 寬度是負的、不是有限的、有不畫 glyph 的紀錄的 run 都不算簡單，各有測試。位置表是 `text` 的 `shape/positions.rs` 的 `Positions`，每個 run 除了「從它起第一個不簡單的 run」還記反過來的「下一個簡單的 run」；讀的是 `Clusters::plain_stretch`（讀表）、`plain_stretch_walked`（不簡單的 run 逐個走，到下一個簡單 run 為止）、`plain_advance`（量 max-content）、`ShapedText::advance_between`（一片文字的寬度）；`layout` 的 `try_line_by` 的一段普通 cluster 問 `plain_stretch`，一段跨過連續的文字 item（`text_items_end`），`content_widths_by` 的 max-content 問 `plain_advance`。
- 5d 只動 `crates/layout/src/text.rs`（`TextSource` 每個留下來的字元一筆 12 byte，改成一段一筆 16 byte 的 `Kept`；第 26 條）：收集文字時加一個字元是看最後一段接不接得上（`TextSource::push`），拿掉收合出來的空白是最後一段少一個（`pop`），bidi 控制字元插進文字之後位置往後移，改成一個一個重新加（`moved`）；讀的地方問 `start_at` 和 `end_before`，兩個都先找段（`place_and_searched`：上一次的那一段、下一段，不然在段之間二分），段裡第幾個是除法。那時 debug build 留著原本的表，`start_at`、`end_before` 每次都和它比對；收尾時拿掉了。
- 5e 拿掉的：`text` 的分析裡每個字元一筆的 `CharInfo` 和建它的程式、`shape/before.rs`（舊的 cluster 和 glyph 的表、和新的紀錄的比對）、`layout` 的 `TextSource` 裡每個字元一筆的表。留下來的 debug 檢查只看結構（分析：旗標和文字一樣長、字元的其他 byte 重複它是什麼、文字從 grapheme 的開頭開始、範圍照順序到結尾；shaping：紀錄的前提，搬到 `shape/record.rs`）；內容由測試、簡單的文字兩條路的比對、用到字詞快取的文字整段再 shaping 一次的比對守。

**量測才看到、改了幾版的**（測試和 mutation test 都看不出來；表在「量測」）：

- 4a 的第一版慢了：TipTap 64.8 → 65.5 ms，取樣上指令數多 2.7%，都在逐個 cluster 的迴圈（`compute_content_widths` +10%、`try_line` +13%、`break_lines` 裡做 glyph run 的部分 +22%）。原因是樣式的查法：原本是每個字元一格的陣列、一次索引；換成範圍之後，第一版每個 cluster 帶著 hint 查（兩次取範圍、兩次比較，right-to-left 的 run 倒著走時每個都退回二分搜尋），而且每個 item 重新開始。改成游標（`StyleCursor`）：記著上一個 cluster 所在範圍的頭尾，還在裡面就只比兩次，出去了先看前後相鄰的範圍；游標放在 item 的迴圈外面。`Clusters` 也從「編號的範圍、每個再索引一次」改成直接走陣列。改完取樣：指令數比 4a 之前少 0.3%（收集文字時不再填每個字元一格的樣式，省的比迴圈多花的多），`compute_content_widths` 還多約 3%（4b 重寫了這一段）。
- 4c 比 RFC 原本估的少（「建 fragment 的 3.6 ms 約四分之三是這些計數」）：TipTap 每次改動都重建行內內容，段落又多半一行、一個 fragment，共用的紀錄每個 fragment 還是要建一份，省下的是三次配置裡的兩次和每行讀字型的那一次。取樣對到指令：4c 之後建 fragment 自己的時間（105 個樣本）約七成在同一個地方，`TextSource::run_source` 用二分搜尋在 text node 的字元表裡找 run 的頭尾（每個 fragment 兩次，沒有從上一次的位置找起）。
- 4c 之後的那一個 commit 改掉它：`index_from`（算 cluster 的那條路原本就在用）先看「從上一次的位置起每個字元都是一個 byte」時它該在的地方（ASCII 的文字一次就中，也認得「在最後一個字元之後」），不中再搜尋：字元一個比一個至少晚一個 byte，所以只要找「相隔的 byte 數」那麼多個字元，不是整張表（原本是往後走 8 步、走不到就搜尋後面全部）；`run_source` 用它，每個 brush 的 text source 記著上一次查到哪裡（一行的 run 從上一行的結尾開始）。改完之後查這張表還有約 40 個樣本（1.3%）：建 fragment 時 23 個，editing host 取得 focus 時看每個 run 的第一個 cluster（`caret` 的 `LaidOut::add`）16 個。每次查只讀兩三筆，所以剩下的是讀到沒在快取裡的表本身；TipTap 的文字是 ASCII、空白都留著，這張表在這種文字上每一筆都是「前一筆加一」。這張表改成照範圍存是 5d 做的（第 16 條）。
- 4d 在兩個 suite 上量不到差別，和估的（TipTap 量內容寬度剩下的約 3.3% 是上限）不同。原因：TipTap 的每一段先被 `body`（flex）問 min-content 寬度，量好的寬度留著，真的排版時算 `fit` 讀的是留著的那一份，沒有再走一遍內容；剩下的那 3.3% 是 flex 問的那一次，Chrome 也算。4d 省到的是沒有人先問過內容寬度的 block（一般 block 流裡的段落）和被拉高的 flex、grid item 的重斷行，要看整套 Speedometer 才知道有沒有 suite 受惠。
- 5a 做了三版（「量測」的 5a 表）。第一版慢的原因：猜法只在「前面每個字元都是一個 byte、一個 cluster」時中，前面有一個 ligature 或非 ASCII 的字元，後面的位置就全部落空。最後一版在雜訊裡（範圍重疊），但三次量到的 TipTap 都是略慢（+0.6% 到 +1.1%），可能有約 0.3 ms 的真實成本：每次查多讀一筆、多比一次。第一版的 mutation test 16 條全抓到、相關的檢查全過，慢是量測才看到的：這一類改動（讀的路上多一次查找）要量。5c 把提示換成「第幾個 run、run 裡第幾筆」（各 16 bit，`ClusterPosition` 還是 8 byte），提示不對時先二分找 run、再在 run 的紀錄裡二分，第二版的「按比例估」拿掉了。
- 5b 做了三版：
  1. 第一版的 `itemize` 每個 grapheme 切一段字串數字元（為了查每個字元的樣式索引）。TipTap 的文字都帶逐字元的樣式，取樣上 `shape_with_line_breaks` 自身的指令 559.5 → 785.5，整體指令數 +0.5%。改成一趟走過 byte（不切字串、不數），單一 run、沒有逐字元樣式、沒有 box 的文字直接是一個 segment（debug build 和走一趟的結果比對）：指令數 −2.3%。
  2. 第二版 latin-ebook 慢 0.9%（91.1 → 91.9 ms，範圍不重疊），但指令數少 2%。cycles 的差在 `shape_segment_whole`（+10%）：每個 grapheme 問一次 `grapheme_end`，原本的寫法每次建一個 slice 的 iterator。改成直接往後看的迴圈：−0.1%。
  3. 同時把「cluster 後面是不是 grapheme 的結尾」改成先看旗標、遇到可忽略的字元才解碼。
- 5c 的存法做了兩版，之後又幾輪：
  - 第一版 TipTap 慢 2.8%（56.8（56.2–57.1）→ 58.4（58.1–58.8）ms），雖然記憶體少了 32 MB（renderer 298 → 266 MB）。取樣上指令數 +23.5%（7138.5 → 8816），多的都在「讀」：畫 glyph 的 `GlyphSpan::for_each_glyph`（自身 676，原本併在呼叫者裡）、`materialize_line` 逐個 cluster 的那一段（601.5）、`try_line`（313.5 → 551）、`compute_content_widths`（339 → 525.5）。原因是每讀一個 cluster 都重新查它的 run（拿 run 的 byte 和紀錄的範圍）、每次問寬度都重新加一遍、每個 glyph 都經過它的 cluster。
  - 第二版：走 cluster 的 iterator 自己帶著所在 run 的範圍，只在走到 run 的結尾時換，`Cluster` 建的時候就把寬度、第一筆紀錄、它在 run 裡第幾筆算好帶著（位置和下一個位置不必再查 run）；沒有 spacing 的 span 畫 glyph 時直接走紀錄的陣列，不經過 cluster（debug build 和逐 cluster 讀的結果比對）；簡單的 cluster 的迴圈（`plain_clusters`）一個 run 一個 run 走，「是不是要另外處理的字元」用第一個和最後一個 byte 的旗標 OR 起來比一次大小（種類的編碼刻意排成：tab、強制換行、soft hyphen、inline object 的值都不小於 tab 的）；`layout` 預留一行的 cluster 的 `Vec` 時不再為了個數把 cluster 走一遍。
  - 第二版的 TipTap 快了、blink-perf 卻慢了三成（「量測」的 5c 表）：Speedometer 上文字只排一次，blink-perf 是同一段文字用兩個寬度反覆排，量的幾乎全是「讀」。
  - 第二版之後為了 blink-perf 的幾輪：`ClusterPosition` 包成一個 `u64`（byte 低 32 bit、第幾個 run 16 bit、run 裡第幾筆 16 bit），傳遞和比較是一個暫存器；一段 cluster 的頭尾在同一個 run 裡時（`places`），兩端直接在那個 run 裡用提示找（`glyph_in`），不先找 run；一行的一片文字（`materialize_line`）不再逐個 cluster 讀，`ShapedText::stretch` 一次給「到樣式換的地方為止」的紀錄、寬度和 byte 範圍，沒有 spacing 時寬度照 cluster 分組加（`advance_kept`，和逐個 cluster 加的逐位元相同，debug build 比對）；`try_line` 和 `compute_content_widths` 直接拿著 `Clusters` 走，簡單的 cluster 的迴圈是它的 `plain`，位置只在要的時候才組（`PlainCluster::position`）。
  - 幾輪之後剩下的差距和原因：阿拉伯文、印地文的頁面每個字、每個空白各是一個 run（字型 fallback），每 run 約 7600 個 text item；兩版每個 item 做的事次數相同（暫時加計數器對過），差在每個 run 的固定成本和分支預測失誤，不是 cache miss。cluster 不存之後，「下一筆紀錄是不是同一個 cluster」是每筆紀錄一個看資料的分支：`Clusters::plain` 的內層迴圈和 `advance_kept` 兩處合計佔全部預測失誤的四成多（5b 每個 cluster 的寬度是存好的，沒有這個迴圈）。改成不分支的寫法四頁都更慢，撤回了。對照 Blink（`ShapeResultRun`、`ShapeResultView`、`ShapingLineBreaker`）：存法幾乎一樣（glyph 一筆 8 byte、位移和 grapheme 另外放），但它不逐個 cluster 走——整個 item 放得下就比一次存好的寬度；放不下才建每個字元的位置表、二分找寬度用完的地方；一行裡整個 run 都在時用 run 存好的寬度，被切開的才把 glyph 的寬度直接加（定點數，不分 cluster）。也就是退步來自「存法換了、讀法還是 5b 的」。
- 原型中間的兩版（「量測」的表）說明哪一部分管哪一種文字：拉丁文的長段落靠二分；一個字一個 run 的文字靠「一段跨 run」——只在一個 run 裡讀時，五六筆紀錄的 run 的固定成本比直接走還多。`ArabicLineLayout` 上 `try_line` 跑的程式碼量（branch record，正規化）從 5b 的 1252 降到約 330，全部 5146 → 4638；時間只打平，剩下的在建行：`materialize_line` 還是每個 run 一片（`break_lines` 931 → 1154）。
- 正式版比原型慢的部分：TipTap 少賺 3 個百分點，日文那一頁由快 3% 變成慢 2.3%。查了一項：暫時關掉「max-content 讀位置表」（改回逐個 cluster 加）再量，TipTap 是 51.8（51.3–52.3，5 次；−7.3%），日文那一頁 26.8、印地文 1459（各 3 次，和沒關時在同一個範圍）。所以 TipTap 的差距約一半（0.9 ms）是 max-content 每一段多問一次位置表，日文和印地文的不是。為了長的行寬度一致留著（第 25 條），便宜的做法記在 RFC 的「之後的可能」。其餘的沒有再查：日文那一頁先前用 branch record 比過，正式版跑的程式碼比原型少，時間卻多，像是程式碼位置的影響（`bench.py` 的說明：同樣的程式兩次 build 在一頁上可以差到三分之一）。

**找到的問題**（既有的行為、順手看到的）：

- 第 3 段對到行時發現：每個 span 的樣式都帶 optical size（`opsz`）的 variation 設定，所以 `shaped_run_metrics`（span 沿用 run 的 metrics）對一般的文字從來沒走到，每個 span 每次排版都呼叫 `selected_font_metrics`，重算 variation 的位置、重讀 metrics。現在照設定留著。
- 兄弟元素各自用 inline style 設同樣的字型時，`FontDescription` 不是同一個 `Arc`（規則比對出來的才共用），各轉一份：結果一樣，沒有處理。
- 每個文字節點另有一份每個字元 12 byte 的來源位置（`TextSource::chars`，對應 Blink 的 `OffsetMapping`，它是用範圍存的）：第 3 段看到，5d 改掉。
- 4b：一個沒有內容決定寬度的 block（`width: 100px`）也量了內容寬度（`content_widths_measured` 是 1），4d 拿掉了這一次。這套測試字型裡 cluster 幾乎都是 grapheme 的開頭（harfrust 把 mark 併進 base）；不是的要用字型沒有 glyph 的複雜文字（Devanagari 的 conjunct 在 Ahem）。
- 4d（既有的行為，和這一步無關，沒有動）：被拉高的 flex item 裡 `height: 50%; aspect-ratio: 1` 的 inline-block 寬度是 0（高度是對的）。Chrome 是照高度算出寬度。
- 5a：`ShapedText::set_inline_object_advance` 沒有人呼叫（`layout` 把 atomic inline 的寬度放在自己的 item 上），只有 `shape_cache.rs` 的一個測試用。第一版裡它把 byte 位移當 cluster 的編號用，測試和 mutation test 都沒抓到（測試的文字是 ASCII，兩者相同）。拿掉了，那個測試改用 `set_cluster_advance`。
- 5b：**latin-ebook 沒有走字詞快取**。這頁（每次改字型大小、重排整本書）的指令約三成在 `cluster_coverage`、`FontSelector::select` 和 charmap，是 `shape_segment_whole` 逐個 grapheme 選字型，不是一個字一個字 shaping。為什麼它的 segment 不能切成字（字型有跨空白的規則、文字裡有 tab，或別的）還沒查。它比 Chrome 慢 2.13 倍，這是最可能的原因；和這一步無關，另外處理（RFC 的「之後的可能」）。
- 5b：準備段落快取的 key 時逐個字元掃樣式索引（`CacheKey::new`）在 TipTap 的取樣上約佔 `shape_with_line_breaks` 自身的兩成：`ShapeInput::char_style_indices` 是每個字元一格。當時打算 5d 把 `layout` 的表改成照範圍存時，把這個輸入一起改成範圍；5d 的紀錄只動了 `crates/layout/src/text.rs`。
- 5b：文字的第一個字元一定是 grapheme 的開頭（UAX #29 的 GB1），`itemize` 原本為它寫的條件是多餘的，拿掉、改成 debug build 的檢查。inline object 前一個字元是強制換行時「不加斷行機會」的那個條件，實際上沒有作用：強制換行之後 UAX #14 本來就給一個斷行機會；沒有動它。
- 5c：測試字型裡 `T` 和後面的空白 kern −300 時，位移是兩邊各一半（`T` 的寬度 20 → 17），而且空白也帶 x 位移：有 kerning 的文字，位移的表不只有 mark。tab 加上後面的 mark 被字型併成一個 glyph 時，那個 cluster 不是 tab（原本就是這樣，現在有測試）。一個 run 一定至少有一筆紀錄（沒有 glyph 的 cluster 也有一筆），除非它的 byte 範圍是空的，debug build 檢查這一點；讀的程式仍然容許空的 run（跳過去），沒有測試走得到。

**沒有找到原因、沒有再查的**：

- **TodoMVC-Preact-Complex-DOM 在第 3 段慢了約 0.5 ms，原因沒有找到**（表在「量測」的第 3 段；第 7 條決定不繼續查）。其他 suite 都在 ±2.2% 以內（Charts-chartjs 第一次是 +2.1%，單獨再量 9 次是 −0.9%，是雜訊），這一個不是：
  - 對兩個版本取樣（`--against 9d7e6fdc --sample`，各 3 次）看不到：main thread 在計時區間裡的 cycles 是 707 對 712 個樣本（+0.75%，各次的範圍重疊），指令數 1301 對 1291（−0.7%），開著 trace 和取樣時計時區間的牆上時間也一樣（每個 iteration 15.67 對 15.62 ms）。差最多的函式都不在文字裡（`memmove` +15 個樣本，呼叫它的是 paint 和 compositing）。取樣只看得到 user space（`perf_event_paranoid` 是 2），kernel 裡的時間（page fault、`madvise`）看不到。
  - 把四項分兩半各自關掉，沒有一半能把 0.5 ms 拿回來（表的後兩列；fallback 的 script 那一項對 ASCII 的文字和原本走同一條路，沒有單獨量）。關掉的只是用的地方，`SpanFonts` 和 `OwnedFont` 的結構還在。
  - 沒有排除的：每份行內內容固定多出來的配置（`SpanFonts` 的四個 `Vec`、收集文字時先配置和原文一樣長的字串：這個 suite 是很多份很短的行內內容）；執行檔排列不同造成的（指令數沒有變多）。之後每一步都對這個 suite 單獨量（下面各表），第 4 段合計時是 +2.4%（14.6 → 15.0，範圍重疊）。
- 5b 的日文那一頁（`japanese-kokoro-insert`）三次比較（程式略有不同）是 −0.2%、+0.8%、+1.9%。最後一版用 `perf record` 逐函式比：指令數的樣本 29747 對 29778（相同），cycles 10115 對 10301（+1.8%），多的散在和這一步無關的函式（`FontRef::table_data`、釋放 `SharedTextRun`、`TextSource::index_from`、`try_line`），這一步改的函式不在裡面，當成 build 之間的差別記著。旗標照 byte 存的代價在這裡看得到：三個 byte 的字元，找下一個 grapheme 的開頭要多看兩格。
- 第 5 段開始前的基準裡 `character_fallback` 快超過 2 倍，工具標成可疑（兩邊做的事可能不一樣），沒有查。
- NewsSite 的兩個 suite 在第 4 段各快了約 2–2.7 ms，是 4b、4c 還是 4d 的沒有分開量（「量測」的第 4 段合計）。

**量法的發現**：

- 這台機器（AMD Ryzen AI 9 HX 370，`perf_event_paranoid=2`）上 `cycles:u`／`instructions:u` 的取樣有 skid，停頓會記到不相干的函式（同樣的程式、同樣的呼叫次數，兩版看起來差幾倍），IBS 開不了；照它追了幾個錯的假設（NaN／denormal、cache miss、store forwarding）。準的是 branch record（`perf record -j any,u -e branches:u`）：從紀錄算每個函式實際跑的程式碼量和每個分支的預測失誤，兩版之間用一組沒變的函式正規化。
- blink-perf 的數字隔一段時間不能直接比：同一份 5a，早上對 Chrome 量是 928／1579／1420 runs/s（Arabic／Hindi／line-layout），做 5b 時是 874／1495／1366。之後一律用 `--against` 兩版輪流量。
- 第 1 段臨時的計時測試（只量 `text` 的 shaping）的 build 設定和配置器都和 Speedometer 的不一樣，不能直接換算；第 3 段的四項主要在 `layout`，它量不到。
- 會讓斷行不前進的 mutant 讓測試卡住到逾時而不是失敗（4a 沒有放進 spec；4b 的一條指定只跑 `text` 的測試）。

**跑過的檢查**（除了另外寫明的，每一步做完都跑 `cargo fmt --check`、`sanity.py` 的七項、`test.py reftest`（168 個）和下面的測試、clippy、WPT，都沒有非預期的）：

- 第 1 到 3 段：`cargo test -p text -p layout -p paint -p renderer`、`cargo clippy -p text -p layout --all-targets -- -D warnings`、`test.py wpt css/css-text css/css-fonts`（7301 個檢查）。
- 4a：同樣的測試和 WPT（7301 個檢查），clippy 從這一步起是 `cargo clippy --workspace --all-targets -- -D warnings`。
- 4b：測試和 clippy 同 4a，`test.py wpt css/css-text css/css-fonts css/css-inline css/css-sizing css/CSS2 css/css-writing-modes css/css-flexbox`（16207 個檢查；debug build，每一行都比對兩條路）。
- 4c：測試和 clippy 同 4a，`test.py wpt css/css-text css/css-fonts css/css-inline css/CSS2 css/css-text-decor css/css-overflow css/css-ui`（14296 個檢查）；4c 之後的那一個 commit 多 `css/css-writing-modes`（14426 個檢查）。
- 4d（整個第 4 段做完的那一次）：`cargo test --workspace`（6181 個通過）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的七項、`test.py reftest`（168 個）、`test.py wpt css/css-text css/css-fonts css/css-inline css/CSS2 css/css-text-decor css/css-overflow css/css-ui css/css-writing-modes css/css-flexbox css/css-grid css/css-sizing css/css-align css/css-position css/css-contain css/css-multicol css/css-tables`（30121 個檢查）。之後只改了測試（mutation test 補的那一個），再跑 `cargo test -p layout` 和 mutation test。
- 5a、5b：`cargo test -p text -p layout -p paint -p renderer -p ui -p dom_api`（5a 時 1469 個通過）、`cargo clippy --workspace --all-targets -- -D warnings`、`test.py wpt css/css-text css/css-fonts css/css-inline css/CSS2 css/css-text-decor css/css-overflow css/css-ui css/css-writing-modes css/css-pseudo css/selectors editing selection svg/text html/canvas`（52249 個檢查）。
- 5c 存法那一次（`3c7cb5da`）：`cargo test -p text -p layout`、`cargo clippy -p text -p layout --all-targets -- -D warnings`、`cargo fmt`、`sanity.py` 的七項。原型：`cargo test -p text -p layout -p paint` 通過（沒有一個比對確切數字的既有測試因為寬度的差失敗）。reftest 和 WPT 等正式的讀法做完才跑。
- 5c 做完：`cargo test -p text -p layout -p paint -p renderer -p ui -p dom_api`、`cargo clippy -p text -p layout --all-targets -- -D warnings`、`test.py wpt` 的 `css/css-text css/css-fonts css/css-inline css/CSS2 css/css-text-decor css/css-overflow css/css-ui css/css-writing-modes css/css-pseudo css/selectors selection svg/text html/canvas css/css-sizing css/css-flexbox css/css-grid css/css-tables`（5548 個測試、63717 個檢查；debug build，每一行都經過兩種讀法的比對）。
- 5d：`cargo test -p layout -p paint -p renderer -p dom_api -p ui`、`cargo clippy -p layout --all-targets -- -D warnings`、`test.py wpt css/css-text css/css-inline css/CSS2 css/css-pseudo css/css-writing-modes selection dom/ranges html/canvas svg/text css/css-ui`（4241 個測試、90201 個檢查；debug build，每次查都和原本的表比對）。
- 5e（整個第 5 段做完的那一次）：`cargo test --workspace`（6240 個通過）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的七項、`test.py reftest`（168 個）、`test.py wpt css/css-text css/css-fonts css/css-inline css/CSS2 css/css-text-decor css/css-overflow css/css-ui css/css-writing-modes css/css-pseudo css/selectors selection dom/ranges svg/text html/canvas css/css-sizing css/css-flexbox css/css-grid css/css-tables`（5620 個測試、108307 個檢查），都沒有非預期的。

**量測**（照步驟的順序；Speedometer 的 ms 越小越快，blink-perf 的 runs/s 越大越快、ms 越小越快。整套 Speedometer 在第 1、2、3 段和第 4 段做完時各量一次，4a 起每一步只量 Editor-TipTap 和 TodoMVC-Preact-Complex-DOM（第 14、20 條）；Editor-TipTap 在 Chrome 是 46.1 ms）：

第 1 段的計時（臨時的測試，沒有 commit：系統的 Liberation Sans 13px，每輪 49 萬 byte、約 4740 段沒看過的段落、14.3 萬個字全部在字詞快取裡；`cargo test --release`，glibc 的配置器，取 11 輪裡最快的）：

| | 每輪 ms |
| --- | --- |
| 之前 | 30.6 |
| 字詞快取存做好的 cluster、直接接進 `ShapedText` | 27.5 |
| 加上分析的結果不複製、glyph 和 cluster 先留好空間 | 22.7 |
| 加上空白每個 segment 查一次、字帶著 `space_reach` 的號碼、切字不配置、雜湊表的值是 `SmallVec` | 19.3 |

Noto Sans 是 18.9 ms。剩下的 19 ms 裡分析和 ICU 的查找約四分之一（第 2 段）、配置約五分之一。第 2 段做完，同一個測試每輪 19.3 → 13.4 ms（三次：13.8、13.4、14.0）；分析在取樣上約 15%，2 ms 上下。

第 1 段的 Speedometer（`bench.py speedometer --against main --runs 5`，`main` 是 `8c7ee1f6`，這一段是 `fd237e75`；兩個版本輪流跑，每次 10 個 iteration，中位數和範圍）：

| | `main` | 第 1 段 | 變化 |
| --- | --- | --- | --- |
| Editor-TipTap，ms | 77.4（76.7–78.3） | 69.6（68.8–70.1） | −10.2% |
| 其他 19 個 suite 合計，ms | 782.3 | 780.8 | −0.2%（每個都在 ±1.5% 以內） |
| 20 個 suite 合計，ms | 859.7 | 850.4 | −1.1%（幾何平均 −0.9%） |
| Editor-TipTap 的尖峰記憶體 | 501 MB | 477 MB | −4.6% |

TipTap 對 Chrome（46.1 ms）從 1.68 倍到 1.51 倍。其他 suite 的尖峰記憶體在 −1.5% 到 +3.8% 之間，NewsSite-Next 是 461 → 493 MB（renderer 290 → 318 MB）：同一份程式（`main` 就是上一份 RFC 做完的樣子）在上一次量測裡 renderer 是 317 MB，這個 suite 的尖峰在兩個值之間跳，不是這一段造成的。

第 1 段的取樣（同一天，`bench.py speedometer --sample --browser machopo --suites Editor-TipTap`，每個 iteration 的 ms；「之前」是 RFC 的 `details.md` 的「準備裡面」）：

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

第 2 段的 Speedometer（`bench.py speedometer --against main --runs 5`，`main` 是 `8c7ee1f6`，這一段是 `9d7e6fdc`，所以是第 1、2 段合計；中位數和範圍）：

| | `main` | 第 1、2 段 | 變化 | 只有第 1 段時 |
| --- | --- | --- | --- | --- |
| Editor-TipTap，ms | 77.4（76.6–78.3） | 66.9（66.4–67.8） | −13.6% | 69.6 |
| 其他 19 個 suite 合計，ms | 780.9 | 779.5 | −0.2%（每個都在 ±2% 以內） | 780.8 |
| 20 個 suite 合計，ms | 858.3 | 846.4 | −1.4%（幾何平均 −0.9%） | 850.4 |
| Editor-TipTap 的尖峰記憶體 | 499 MB | 481 MB | −3.6% | 477 MB |

這一段在 TipTap 上是 69.6 → 66.9 ms（−2.7），和估計的「分析 5.8 → 3 ms 上下」相符。TipTap 對 Chrome（46.1 ms）是 1.45 倍，還差約 21 ms。其他 suite 的尖峰記憶體在 −2.3% 到 +2.4% 之間。

第 3 段的 Speedometer（`bench.py speedometer --against main --runs 5`，`main` 是 `8c7ee1f6`，這一段是 `3e786706`，所以是第 1 到 3 段合計；中位數和範圍）：

| | `main` | 第 1–3 段 | 變化 | 只到第 2 段時 |
| --- | --- | --- | --- | --- |
| Editor-TipTap，ms | 77.7（76.9–78.6） | 64.9（63.8–65.9） | −16.5% | 66.9 |
| 其他 19 個 suite 合計，ms | 781.1 | 778.5 | −0.3% | 779.5 |
| 20 個 suite 合計，ms | 858.8 | 843.4 | −1.8%（幾何平均 −1.0%） | 846.4 |
| Editor-TipTap 的尖峰記憶體 | 502 MB | 481 MB | −4.2% | 481 MB |

這一段在 TipTap 上是 66.9 → 64.9 ms（−2.0），比估計的 5 ms 上下少；其他 suite 合計 −1 ms，在雜訊裡，估計的 3–5 ms 沒有出現。TipTap 對 Chrome（46.1 ms）是 1.41 倍，還差約 19 ms。其他 suite 的尖峰記憶體在 −2.4% 到 +1.4% 之間。TodoMVC-Preact-Complex-DOM 慢的約 0.5 ms（上面「沒有找到原因、沒有再查的」）：

| 比較（`--runs 9`，只量這個 suite；第一列是整套的 5 次） | 舊的 | 新的 | 變化 |
| --- | --- | --- | --- |
| `main` 對第 3 段（整套） | 14.7（14.5–15.3） | 15.3（14.9–15.6） | +4.1% |
| `main` 對第 3 段 | 14.5（14.3–14.8） | 15.1（15.0–15.4） | +4.5% |
| 第 2 段（`9d7e6fdc`）對第 3 段 | 14.8（14.3–15.0） | 15.3（14.9–15.5） | +3.4% |
| 第 3 段對「第 3 段，但 metrics 每次重讀、字型每個 span 轉一次」 | 15.0（14.8–15.3） | 15.0（14.9–15.3） | 0.0% |
| 第 3 段對「第 3 段，但收集文字換回原本的寫法」 | 15.1（14.8–15.3） | 14.9（14.8–15.2） | −1.3% |

4a（`bench.py speedometer --suites Editor-TipTap,TodoMVC-Preact-Complex-DOM --against 40c79aec --runs 7`，ms，中位數和四分位）：

| suite | 4a 之前 | 4a | |
| --- | ---: | ---: | ---: |
| Editor-TipTap | 64.6（64.2–65.1） | 63.7（63.2–64.4） | −1.4% |
| TodoMVC-Preact-Complex-DOM | 15.0（14.7–15.5） | 14.9（14.6–15.2） | −1.0%（雜訊內） |

4b 的第一版和放寬條件之後（上面「做成的樣子」的 4b）：

| TipTap，對 4a（取樣，各 2 次） | 4a | 第一版 | 放寬之後 |
| --- | ---: | ---: | ---: |
| 指令數（百萬個一個樣本） | 8968 | 8719（−2.8%） | 7336（−18.1%） |
| cycles | 3238 | 3227（−0.3%） | 2982（−8.0%） |
| `compute_content_widths` | 1231 | 672 | 363 |
| `try_line` | 890 | 1247 | 290 |
| `append_text_cluster` | 134 | — | 1 |

4b（`bench.py speedometer --suites Editor-TipTap,TodoMVC-Preact-Complex-DOM --against ecd0d9e3 --runs 7`，ms，中位數和四分位）：

| suite | 4a | 4b | |
| --- | ---: | ---: | ---: |
| Editor-TipTap | 64.1（63.2–64.5） | 58.2（57.8–58.6） | −9.2% |
| TodoMVC-Preact-Complex-DOM | 15.1（14.8–15.3） | 14.9（14.6–15.1） | −1.7%（範圍重疊） |

TipTap 對 Chrome（46.1 ms）從 1.41 倍到 1.26 倍。尖峰記憶體沒有變（476 對 477 MB）。

4c（對 4b 的 `edd01399`）：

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

4c 之後的那一個 commit（run 的頭尾從上一次的位置找起；對 4c 的 `5accf6d8`）：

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

4d 的計數（`LayoutUpdate`）：

| | 之前 | 之後 |
| --- | ---: | ---: |
| 給了寬度的 block、一般的 block：`content_widths_measured` | 1 | 0 |
| shrink-to-fit 的 flex 裡兩個 item：`lines_broken` | 4 | 2 |
| shrink-to-fit 的 grid 裡兩個 item：`lines_broken` | 4 | 2 |

4d（`bench.py speedometer --suites Editor-TipTap,TodoMVC-Preact-Complex-DOM --against c68a21c6 --runs 7`，ms，中位數和四分位）：

| | 之前 | 4d | |
| --- | ---: | ---: | ---: |
| Editor-TipTap | 56.7（56.2–57.1） | 56.8（56.2–57.2） | +0.1% |
| TodoMVC-Preact-Complex-DOM | 14.7（14.4–14.9） | 14.5（14.4–15.0） | −1.0%（範圍重疊） |

第 4 段合計的整套 Speedometer（`bench.py speedometer --against main --runs 5`，`main` 是 `8c7ee1f6`，這一段是 `96a23d71`，所以是第 1 到 4 段合計；中位數和範圍，ms）：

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

第 5 段開始前，非 Latin 文字的基準（`bench.py blink-perf --pages layout/ArabicLineLayout.html,layout/hindi-line-layout.html,layout/japanese-kokoro-insert.html,layout/character_fallback.html,layout/latin-ebook.html,layout/line-layout.html --timeout 180`，machopo 是 `3d08ef58`（和 `96a23d71` 同樣的程式），Chrome for Testing 152.0.7977.82；六頁 machopo 都跑得起來、結果有效）：

| 頁 | 單位 | machopo | Chrome | machopo 慢幾倍 |
| --- | --- | ---: | ---: | ---: |
| `ArabicLineLayout` | runs/s | 928 | 605 | 0.65 |
| `hindi-line-layout` | runs/s | 1579 | 2444 | 1.55 |
| `japanese-kokoro-insert` | ms | 26.3 | 43.7 | 0.60 |
| `character_fallback` | ms | 4.6 | 24.8 | 0.19（工具標成可疑：快超過 2 倍，兩邊做的事可能不一樣，沒有查） |
| `latin-ebook` | ms | 90.6 | 42.6 | 2.13 |
| `line-layout` | runs/s | 1420 | 923 | 0.65 |

阿拉伯文、日文和 `line-layout` 三頁這時就比 Chrome 快；慢的是印地文（1.55 倍）和 Latin 的長文（2.13 倍）。各一次、沒有重複，只當第 5 段各步比較的起點。

5a 的三版（都對 `96a23d71`，`bench.py speedometer --suites Editor-TipTap,TodoMVC-Preact-Complex-DOM --against 96a23d71`，ms，中位數和四分位）：

| 版本 | Editor-TipTap | | TodoMVC-Preact-Complex-DOM | | 取樣上查找自己的 cycles |
| --- | ---: | ---: | ---: | ---: | --- |
| 一、猜「第幾個 byte 就是第幾筆」，不中就對整張表二分搜尋（7 次） | 56.5 → 58.5 | +3.6% | 14.9 → 14.9 | 0.0% | `ShapedText::clusters`、`GlyphSpan::text_range`、`first_cluster` 合計約 60 個樣本（2%），`Painter::contents` 另多 35 |
| 二、不中時按比例估、在誤差裡找（7 次） | 56.6 → 57.0 | +0.7% | 14.9 → 15.0 | +1.0% | 42.5 個樣本（1.4%） |
| 三、位置帶提示，先驗證、不對才走二（7 次；第 6 次兩個 suite 都有離群值） | 56.6 → 57.2 | +1.1% | 14.9 → 15.4 | +3.0% | 不在增加最多的函式裡 |
| 三，重量（9 次） | 56.6（56.2–57.0）→ 56.9（56.2–57.2） | +0.6% | 15.0（14.8–15.2）→ 14.9（14.6–15.2） | −0.7% | |

取樣（第三版對 `96a23d71`，各 2 次）：cycles 2892.5 → 2927.5（+1.2%），指令數 +0.4%。

5b（都對 5a 的 `a1fd153e`）：

| | 5a | 5b | |
| --- | ---: | ---: | ---: |
| Editor-TipTap（`bench.py speedometer --suites Editor-TipTap,TodoMVC-Preact-Complex-DOM --against a1fd153e --runs 9`，ms，中位數和四分位） | 56.6（56.3–57.0） | 55.9（55.6–56.4） | −1.1% |
| TodoMVC-Preact-Complex-DOM | 14.7（14.5–14.8） | 14.8（14.5–15.0） | +0.3% |
| Editor-TipTap 的 renderer 記憶體尖峰 | 324 MB | 294 MB | −30 MB |
| Editor-TipTap，取樣各 2 次：cycles 的樣本 | 2904.5 | 2877 | −0.9% |
| 同上，指令數的樣本 | 7324 | 7157.5 | −2.3% |

TipTap 的計時前一次量（同樣的程式，只差 `grapheme_end` 的寫法）是 56.8（56.6–57.3）→ 55.9（55.4–56.3），−1.7%。取樣上 `shape_words` 自身的指令 601 → 458。非 Latin 的六頁（`bench.py blink-perf --pages … --against a1fd153e --runs 5`，中位數和範圍）：

| 頁 | 單位 | 5a | 5b | |
| --- | --- | ---: | ---: | ---: |
| `layout/ArabicLineLayout.html` | runs/s | 874.5（872.8–876.4） | 874.8（873.0–876.6） | 0.0% |
| `layout/hindi-line-layout.html` | runs/s | 1494.9（1492.1–1497.0） | 1493.9（1489.8–1497.0） | −0.1% |
| `layout/japanese-kokoro-insert.html` | ms | 26.2（26.1–26.4） | 26.7（26.5–26.8） | +1.9% |
| `layout/character_fallback.html` | ms | 4.5（4.1–5.2） | 4.5（4.0–5.2） | −2.2% |
| `layout/latin-ebook.html` | ms | 91.2（90.9–91.4） | 91.1（90.7–91.5） | −0.1% |
| `layout/line-layout.html` | runs/s | 1365.7（1362.0–1368.6） | 1372.3（1370.8–1375.5） | +0.5% |

5c 的存法（第二版；都對 5b 的 `ef4f3615`）：

| | 5b | 5c | |
| --- | ---: | ---: | ---: |
| Editor-TipTap（`bench.py speedometer --suites Editor-TipTap,TodoMVC-Preact-Complex-DOM --against ef4f3615 --runs 9`，ms，中位數和四分位） | 57.0（56.3–57.8） | 55.4（55.0–56.1） | −2.8% |
| TodoMVC-Preact-Complex-DOM | 14.8（14.7–15.0） | 14.6（14.4–14.9） | −1.7% |
| Editor-TipTap 的 renderer 記憶體尖峰 | 297 MB | 277 MB | −20 MB |

blink-perf 的 `layout/` 六頁（單次，`one_page.py`；「5c 現在」是存法那一次 commit `3c7cb5da` 時的樣子，第二版加後面幾輪）：

| | 5b | 5c 第二版 | 5c 現在 | 現在對 5b | Chrome 152（同一次 `bench.py blink-perf`） |
| --- | ---: | ---: | ---: | ---: | ---: |
| `ArabicLineLayout`（runs/s） | 866 | 584 | 736–752 | 慢 13–15% | 599 |
| `hindi-line-layout`（runs/s） | 1476 | 1061 | 1325–1347 | 慢 9–10% | 2422 |
| `line-layout`（runs/s） | 1362 | 954 | 1405 | 快 3% | 914 |
| `japanese-kokoro-insert`（ms） | 27.4 | 29.8 | 27.6 | 持平 | 45.2 |
| `latin-ebook`（ms） | | | 87.1 | | 43 |
| `character_fallback`（ms） | | | 4.75 | | 25.8 |

5c 的原型（沒有 commit，疊在 `3c7cb5da` 上；都對 5b 的 `ef4f3615`）：

| | 5b | 5c 加原型 | |
| --- | ---: | ---: | ---: |
| `ArabicLineLayout`（`bench.py blink-perf --pages … --against ef4f3615 --runs 5`，runs/s，中位數和四分位） | 875.9（874.2–877.8） | 894.0（891.9–897.0） | 快 2.1% |
| `hindi-line-layout`（runs/s） | 1492.7（1489.4–1496.8） | 1458.3（1453.8–1464.1） | 慢 2.3% |
| `line-layout`（runs/s） | 1375.6（1372.6–1378.2） | 1681.9（1676.9–1688.9） | 快 22.3% |
| `japanese-kokoro-insert`（ms） | 26.5（26.4–26.6） | 25.7（25.7–25.8） | −3.0% |
| `latin-ebook`（ms） | 91.1（90.7–91.5） | 87.8（87.3–88.2） | −3.6% |
| `character_fallback`（ms） | 4.5（4.0–5.2） | 4.7（4.2–5.1） | +4.4%（在雜訊裡） |
| Editor-TipTap（`bench.py speedometer --suites Editor-TipTap,TodoMVC-Preact-Complex-DOM --against ef4f3615 --runs 9`，ms） | 56.0（55.6–56.3） | 51.0（50.8–51.4） | −9.0% |
| TodoMVC-Preact-Complex-DOM（ms） | 14.7（14.4–15.0） | 14.8（14.6–15.2） | +0.7%（在雜訊裡） |
| Editor-TipTap 的 renderer 記憶體尖峰 | 295 MB | 268 MB | −27 MB |

六頁時間的幾何平均 −3.6%。TipTap 的 −9.0% 包含 5c 後面幾輪（第二版量到的是 −2.8%），不全是原型的。原型中間的兩版（單次，`one_page.py`）：

| | 5c | 只在一個 run 裡讀 | 跨 run，每行把後面的 item 掃一遍 | 跨 run，連在一起的 item 算一次 |
| --- | ---: | ---: | ---: | ---: |
| `line-layout`（runs/s） | 1405 | 1718 | 1595 | 1656 |
| `ArabicLineLayout`（runs/s） | 736–752 | 788 | 710 | 871 |
| `hindi-line-layout`（runs/s） | 1347 | 1316 | 1416 | 1431 |

5c 做完（正式的讀法；對 5b 的 `ef4f3615`；`bench.py blink-perf --pages … --against ef4f3615 --runs 5`、`bench.py speedometer --suites Editor-TipTap,TodoMVC-Preact-Complex-DOM --against ef4f3615 --runs 9`，中位數和 95% 區間）：

| | 5b | 5c | | 原型當時 |
| --- | ---: | ---: | ---: | ---: |
| `ArabicLineLayout`（runs/s） | 876.6（874.3–877.3） | 880.5（879.7–882.2） | 快 0.5% | 快 2.1% |
| `hindi-line-layout`（runs/s） | 1500.5（1495.0–1504.1） | 1450.4（1445.5–1453.8） | 慢 3.3% | 慢 2.3% |
| `line-layout`（runs/s） | 1372.8（1370.2–1374.8） | 1624.2（1623.3–1626.6） | 快 18.3% | 快 22.3% |
| `japanese-kokoro-insert`（ms） | 26.4（26.3–26.5） | 27.0（26.9–27.1） | +2.3% | −3.0% |
| `latin-ebook`（ms） | 91.2（90.9–91.4） | 86.5（86.1–86.8） | −5.2% | −3.6% |
| `character_fallback`（ms） | 4.5（4.1–5.3） | 4.6（4.1–5.2） | +1.1%（在雜訊裡） | +4.4% |
| Editor-TipTap（ms） | 56.0（55.5–56.2） | 52.7（52.2–52.9） | −6.0% | −9.0% |
| TodoMVC-Preact-Complex-DOM（ms） | 14.9（14.6–15.1） | 14.9（14.6–15.3） | +0.3%（在雜訊裡） | +0.7% |
| Editor-TipTap 的 renderer 記憶體尖峰 | 298 MB | 265 MB | −33 MB | −27 MB |

六頁時間的幾何平均 −2.6%（原型 −3.6%）。

5d（對 5c 的 `3b25f13d`；`bench.py speedometer --suites Editor-TipTap,TodoMVC-Preact-Complex-DOM --against 3b25f13d --runs 9`）：

| | 5c | 5d | |
| --- | ---: | ---: | ---: |
| Editor-TipTap（ms） | 52.9（52.6–53.3） | 50.9（50.6–51.3） | −3.8% |
| TodoMVC-Preact-Complex-DOM（ms） | 14.6（14.4–14.9） | 14.5（14.3–14.7） | −0.7%（在雜訊裡） |
| Editor-TipTap 的 renderer 記憶體尖峰 | 272 MB | 251 MB | −21 MB |

5e，整份 RFC 合計的整套 Speedometer（`bench.py speedometer --against main --runs 5`，`main` 是 `8c7ee1f6`，這一邊是 `8dd8a3de` 加上 5e 的改動：5e 只拿掉 debug build 才建的表，release 的程式和 5d 的相同；中位數和範圍，ms）：

| | `main` | 第 1–5 段 | 變化 | 第 4 段做完時 |
| --- | --- | --- | --- | --- |
| Editor-TipTap | 77.3（76.7–78.3） | 51.0（50.7–51.4） | −34.0% | 56.7 |
| NewsSite-Next | 75.6（74.9–76.2） | 72.9（72.0–74.4） | −3.5% | 72.4 |
| NewsSite-Nuxt | 63.7（63.1–64.9） | 61.7（60.9–62.7） | −3.3% | 61.7 |
| 其他 19 個 suite 合計 | 779.9 | 770.8 | −1.2% | 773.0 |
| 20 個 suite 合計 | 857.2 | 821.8 | −4.1%（幾何平均 −2.9%） | 829.7 |
| Editor-TipTap 的尖峰記憶體 | 501 MB | 405 MB | −19.1% | 482 MB |
| Editor-TipTap 的 renderer 記憶體尖峰 | 338 MB | 250 MB | −88 MB | |

- 其他 suite 都在 −2.7% 到 +2.4% 之間。變慢最多的還是 TodoMVC-Preact-Complex-DOM（+2.4%，14.6 → 15.0，範圍幾乎不重疊；「沒有找到原因、沒有再查的」的那 0.5 ms）和 TodoMVC-JavaScript-ES5（+1.6%，28.8 → 29.3，範圍重疊）。
- 其他 suite 的尖峰記憶體在 −0.9% 到 +3.0% 之間（TodoMVC-Backbone +3.0%、TodoMVC-Angular-Complex-DOM +2.8%、TodoMVC-Vue +2.3%，都在 renderer；第 4 段做完時是 −2.3% 到 +2.1%，沒有查是不是雜訊）。

5e，和 Chrome 比（`bench.py speedometer`，兩邊各一次、10 個 iteration；Chrome for Testing 152.0.7977.82）：20 個 suite 的幾何平均 1.225 倍（830.9 對 686.7 ms）；Editor-TipTap 51.3 對 46.0 ms（1.12 倍；`main` 時 77 ms、1.67 倍）。

5e，兩邊照類別分的取樣（`bench.py speedometer --sample --iterations 5` 和 `--sample --browser chrome --iterations 5`，Chrome 那一側是 Fedora 的 Chromium 的比例乘上 Chrome for Testing 的時間；每個 iteration 的 ms，20 個 suite 合計）：

| 類別 | machopo | Chrome | 差 | 倍數 |
| --- | ---: | ---: | ---: | ---: |
| JS | 308.4 | 252.5 | +55.8 | 1.22 |
| DOM | 110.4 | 73.3 | +37.1 | 1.51 |
| style | 91.4 | 60.0 | +31.4 | 1.52 |
| bindings | 24.6 | 6.1 | +18.6 | 4.07 |
| 文字 | 62.8 | 44.8 | +18.0 | 1.40 |
| box layout | 74.2 | 57.8 | +16.4 | 1.28 |
| GC | 31.2 | 16.0 | +15.2 | 1.95 |
| paint | 54.0 | 39.5 | +14.5 | 1.37 |
| HTML parse | 16.9 | 14.0 | +2.9 | 1.21 |
| V8 API | 15.2 | 20.0 | −4.7 | 0.76 |
| canvas | 3.4 | 37.8 | −34.4 | 0.09 |
| 分不到類的 | 38.2 | 65.0 | −26.8 | 0.59 |
| 全部 | 830.9 | 686.7 | +144.2 | 1.21 |

- 這份 RFC 開始前文字是 88 對 45 ms（+42，「動機」）。剩下的 +18 裡 Editor-TipTap +7.6、Perf-Dashboard +4.0、TodoMVC-WebComponents +1.0、TodoMVC-Backbone +0.5，其他 16 個 suite 合計約 +5。
- machopo 這一類最多的函式（自己的時間）：`shape_with_line_breaks` 5.4、`InlineContent::new` 5.2、`shape_words` 4.4、`Collapsed::push` 3.2、`analyze_with_char_rules` 2.9、`compute_content_widths` 2.8、`FontRef::table_data` 2.5、`fragments_sharing` 2.5。Chrome 的：`ShapeResultView::ComputeInkBounds` 2.2、`PairPosFormat1_3::apply` 2.1、`hb_ot_shape_internal` 1.9、`InlineLayoutAlgorithm::Layout` 1.4、`LazyLineBreakIterator::NextBreakablePosition` 1.4。
- 第一次算類別時 machopo 每個 suite 的時間用到前一天留下的 `machopo-runs.json`（`--against` 不更新它；Editor-TipTap 還是 77.0 ms），文字算成 76.8 對 44.8；重量兩邊的時間之後才是上面的數字。

5e，blink-perf 六頁和 Chrome 比（`bench.py blink-perf --pages …（同第 5 段開始前） --timeout 180`，各一次）：

| 頁 | 單位 | machopo | Chrome | machopo 慢幾倍 | 第 5 段開始前 |
| --- | --- | ---: | ---: | ---: | ---: |
| `ArabicLineLayout` | runs/s | 818 | 590 | 0.722 | 0.65 |
| `hindi-line-layout` | runs/s | 1389 | 2436 | 1.75 | 1.55 |
| `japanese-kokoro-insert` | ms | 26.6 | 44.1 | 0.603 | 0.60 |
| `character_fallback` | ms | 4.45 | 24.3 | 0.183（可疑，同前） | 0.19 |
| `latin-ebook` | ms | 85.9 | 42.5 | 2.02 | 2.13 |
| `line-layout` | runs/s | 1601 | 920 | 0.575 | 0.65 |

不算 `character_fallback` 的五頁幾何平均 0.976。慢的還是印地文（1.75 倍）和 Latin 的長文（2.02 倍），其他三頁比 Chrome 快。machopo 這一欄不能和第 5 段開始前的那一次直接比（「量法的發現」：同一份程式隔一段時間量，`ArabicLineLayout` 就從 928 變成 874 runs/s；Chrome 這一次也是 590 對 605）；第 5 段各步的變化看上面 `--against` 的表：5a 到 5b 六頁都在 ±2.2% 內，5b 到 5c `line-layout` 快 18.3%、`latin-ebook` −5.2%、`hindi-line-layout` 慢 3.3%、`japanese-kokoro-insert` +2.3%，5d 沒有量這六頁。

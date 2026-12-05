# RFC 0160 的進度：文字 shaping 外面每次重做的工作

開始日期：2026-12-05。
完成日期：2026-12-05（Linux x86_64，Fedora 45；`rust-toolchain.toml` 釘的 toolchain）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 快取命中時不做分析 | ✅ | 2026-12-05 |
| 2. Liberation Sans 的 `space_reach` | ✅ | 2026-12-05 |
| 3. 分析每個字元的成本 | ✅ | 2026-12-05 |
| 4. 以字為單位 shaping 時每個字的固定成本 | ✅ | 2026-12-05 |
| 5. 找第一個可用字型 | ✅ | 2026-12-05 |

## 驗收

依段落的順序：段落快取（前六列）、`space_reach`（兩列）、分析（三列）、字詞快取和 glyph 的集合、第一個可用字型、整體。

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
| shaping 的結果不變：debug build 每條捷徑都和慢的那條路比對，`text`、`layout` 的測試、reftest 和 `css/css-text`、`css/css-fonts` 的 WPT 沒有非預期的 | `cargo test -p text`、`cargo test -p layout`、`python3 scripts/test.py reftest`、`python3 scripts/test.py wpt css/css-text css/css-fonts` |
| Speedometer：20 個 suite 合計 −6.3%，Editor-TipTap −34.8%；文字一類 155.8 → 93.2 ms（「做過的檢查」的「Speedometer」） | `python3 scripts/bench.py speedometer --against main --runs 5`、`--sample --browser machopo` |

## 做過的檢查

五段都在 2026-12-05、上面寫的平台上做。

**新的測試**：上面驗收表的每一列。`text` 的整合測試新的 9 個（`shape_cache` 6 個、`shape_words_space` 1 個、`fonts` 2 個），`shape_words_space` 另有 1 個多了四個字型；單元測試 9 個（`shape::cache` 1 個、`shape::space` 1 個、`analysis::emoji` 2 個、`analysis::script` 2 個、`analysis` 3 個）。分析的三個範圍各有一個測試拿 ICU 的資料逐字元驗證：Unicode 的資料改了、某個字元不再符合時測試會失敗。

**mutation test**（`test.py mutate` 的五份 spec，在 `systemd-run --user --scope -p MemoryMax=16G -p MemorySwapMax=0` 底下跑；82 條都抓到。spec 在 RFC 完成時刪掉了，要看的話在 git 的歷史裡）：

- 段落快取（35 條）：`RunStyle::is` 的每個屬性各拿掉一條（12 條）；建 run 的八條（樣式一樣不併、永遠併、比對用的樣式留著上一個 run 的、run 的結尾不更新、超出範圍的號碼、讀超過字元數的號碼、沒有號碼時 run 不到結尾）；`Entry::matches` 的每一項各拿掉一條（9 條）；存進快取的分析選項換成預設的、斷行規則換成空的、字元數不計、字元數算成 byte 數；命中時照樣分析、交叉檢查用同一個 analyzer。第一次跑時 `Entry::matches` 的 8 條沒抓到：spec 的測試篩選是 `shape_cache`，沒有跑到單元測試（路徑是 `shape::cache`）；篩選改成 `cache` 之後全部抓到。
- `space_reach`（11 條）：`IGNORE_BASE_GLYPHS` 不分種類都算、都不算、反過來；single、mark-to-base、mark-to-ligature、mark-to-mark 各自從例外裡拿掉；pair、cursive、context、chained context 各自加進例外。
- 分析（18 條）：emoji 五條（門檻差一、不看 ZWJ、不看 keycap、只看最後一個字元、判斷反過來）；script 六條（只看最後一個字元、判斷反過來、四個範圍各放寬到隔壁的區段）；grapheme 六條（每段文字都當成簡單的、LF 一律是開頭、不記 CR、每個 LF 都不是開頭、範圍放寬到組合標記、放寬到 ZWNJ 和 ZWJ）；default ignorable 一條。其中一部分是 debug build 的交叉檢查抓到的，測試在 debug build 跑。
- 字詞快取和 glyph 的集合（9 條）：bit 的判斷反過來、同一個 word 裡有任何一個 glyph 就算有、只留最後一個 glyph、集合少一個 word、多一個 word、空白之前和之後的集合對調（兩條）、查字和存字時樣式一律當成第一個（兩條）。
- 第一個可用字型（9 條）：字型變了不清、每次都清、清了不歸零、不比屬性、只用清單的第一個 family 查、找到不記、上限差一、從頭來不歸零、不計數。
- 沒有列成 mutant 的記在 `docs/test-gaps.md`：分析的三個範圍縮小、段落快取和字詞快取的雜湊裡少一項（「沒有計數守著的優化」和「等價、不用處理的 mutation」）；`EmptyExtension`（沒有 subtable 的 extension lookup，用 `write-fonts` 做不出來；它沒有規則，算不算例外結果一樣）。

**第 2 段怎麼查到的**：臨時在 `space.rs` 每個回 `Across` 的地方印出行號（查完還原），對這台機器的字型跑 `space_reach`：Liberation Sans 停在 `position()` 開頭的 `skips_bases`，Adwaita Sans 停在 `rule()` 的「三個位置以上的規則含空白」（40 次）。再用 `read-fonts` 列出 Liberation Sans 的 GPOS lookup 和 flag：只有第 3 個（mark-to-base，0x0007）帶 `IGNORE_BASE_GLYPHS`；空白在 GDEF 裡是基字。harfrust 0.15.0 的 `src/ot/lookup/gpos.rs`：`find_mark_base` 用 `IGNORE_MARKS`（第 1193 行），mark-to-mark 用 `lookup_props & !IGNORE_FLAGS`（第 1531 行）。改完之後 Liberation Sans 的四個字重和 Liberation Serif Regular 是 `Beside`（`skips_marks`），Liberation Mono 是 `Apart`。

**真的字型**（手動，臨時的測試，沒有留在 repo：字型在系統的路徑上；記在 `docs/test-gaps.md` 的「只做過手動確認」）：Liberation Sans Regular、Bold Italic 和 Liberation Serif Regular，各 778 段文字、127 萬 byte（U+0021 到 U+017F 和幾個標點、希伯來、希臘、西里爾字母兩兩夾一個空白，每個字元配組合標記在空白前後，加上兩份授權條款的英文），以字為單位 shaping（每個字型 3,571 個字 shaping、594,305 個沿用、約 8 萬次把空白兩側併起來重做），debug build 每一段都和整段 shaping 比對，全部相同。

**找到的問題**：

- 「留在 Latin」的範圍第一版收了整個 General Punctuation；對 ICU 資料的測試找出 U+204F、U+205A、U+205D 三個的 script extensions 沒有 Latin，範圍改成到 U+204E。
- `first_available_font` 在第一次的取樣裡被記成 canvas 的文字（照 frame 的名字分的）；看呼叫端才知道是 `layout` 的 `resolve_style_metrics`，每個行內 span 每次排版都問一次。canvas 的 `measureText` 自己花的時間在 `raster::ink_bounds`，這份沒有動。
- 第 4 段改完再把取樣對到行（`perf annotate -l`），`shape_words` 和 `analyze_with_char_rules` 剩下的時間平均散在每個字元、每個字上（最高的一行一成），沒有再動。

**跑過的檢查**：每一段做完跑 `cargo test -p text`、`cargo test -p layout`、`cargo fmt --check`、`cargo clippy -p text --all-targets -- -D warnings`、`sanity.py` 的七項、`test.py reftest`（168 個）、`test.py wpt css/css-text css/css-fonts`（7301 個檢查），都沒有非預期的。五段做完：`cargo test --workspace`、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`（rebase 到最新的 `main` 之後、merge 之前再跑一次）。

**Speedometer**（使用者確認每段做完量一次；Linux x86_64，AC 電源，`perf` profile；Chrome for Testing 152.0.7977.82）：

- **和改之前的版本輪流**（`--against main --runs 5`，`main` 是 `b1e2b414`，各 5 次，每個 suite 取中位數）。每一列是到那一段為止都在的版本，各自和 `main` 一起量，所以「改之前」每次略有不同：

  | | 改之前 | 改之後 | | Editor-TipTap |
  | --- | ---: | ---: | ---: | ---: |
  | 第 1 段 | 916.0 ms | 896.3 ms | −2.2% | 118.3 → 112.1 |
  | 第 1、2 段 | 921.6 | 885.8 | −3.9% | 118.7 → 95.8 |
  | 第 1 到 3 段 | 922.2 | 865.9 | −6.1% | 118.7 → 81.4 |
  | 五段 | 917.3 | 859.8 | −6.3%（幾何平均 −3.7%） | 118.5 → 77.3（−34.8%） |

  五段都在時 20 個裡 14 個變快：Perf-Dashboard −8.7%、NewsSite-Next −4.5%、TodoMVC-Backbone −4.4%；另外 6 個（都是 TodoMVC 的）在 −0.3% 到 +2.0% 之間，兩邊 5 次的範圍都重疊（例如 TodoMVC-Preact-Complex-DOM 14.4–15.0 對 14.7–15.4）。TipTap 的尖峰記憶體 466 → 503 MB：第 2 段之後它的字都進了字詞快取。

- **取樣**（`--sample --browser machopo`，文字一類照最深的認得出來的 frame 分，每個 iteration 的 ms，用同一次 `--against` 的中位數換算；Chrome 是同一天稍早的取樣）：

  | | 開始前 | 第 1、2 段 | 第 1 到 3 段 | 五段 | Chrome |
  | --- | ---: | ---: | ---: | ---: | ---: |
  | 文字合計 | 155.8 | 118.0 | 99.2 | 93.2 | 43.4 |
  | 　Editor-TipTap | 90.4 | 68.8 | 54.3 | 50.5 | 20.2 |
  | 　其他 19 個 | 65.4 | 49.2 | 44.8 | 42.7 | 23.2 |
  | 分析 | 39.6 | 27.3 | 12.4 | 11.9 | 0.7 |
  | 選字型 | 20.7 | 4.5 | 4.0 | 1.8 | 0.8 |
  | harfrust／HarfBuzz | 15.3 | 4.7 | 5.1 | 4.8 | 13.3 |
  | shaping 的簿記（run、cluster、字詞）和段落快取 | 20.1 | 22.2 | 20.1 | 18.5 | 14.4 |
  | 斷行、fragment、內容寬度 | 29.5 | 31.5 | 29.3 | 29.6 | 約 14 |
  | canvas 的文字（這一列照 frame 的名字也收了找第一個可用字型） | 10.2 | 8.9 | 9.5 | 6.7 | 0.4 |
  | 其他（`InlineContent::new` 自己、配置和複製、收集） | 20.5 | 18.9 | 18.7 | 19.9 | 約 10 |

  `first_available_font` 自己（從它的 frame 往下算）從 5.9 ms 以上降到 0.9 ms；canvas 的 `measureText` 和 `fillText`（從 `shape_canvas_text` 往下算）是 5.9 ms，沒有變，其中 `raster::ink_bounds` 3.6。

- **還比 Chrome 多的 50 ms**：斷行、fragment、內容寬度 16；分析 11（大半在 TipTap：段落快取不命中的段落每個字元還是走一次）；`InlineContent::new` 自己和配置 10；canvas 的文字 6；shaping 的簿記 4。harfrust 比 Chrome 的 HarfBuzz 少 8.5。TipTap 的文字 50.5 ms 裡：`shape_words` 18.1（自己 7.5、`WordRuns::flush` 5.6、`WordRuns::push` 3.4）、`analyze_with_char_rules` 5.7、`break_lines` 6.5、`content_widths` 4.7、`fragments` 3.4、`InlineContent::new` 自己 3.8。

**重建行內內容的計數**（五段做完之後，臨時的計數，沒有 commit）：一次修改之後重新收集行內內容的 block 屬於哪一類、斷行和內容寬度各做了幾次，結果和看得出來的在 `details.md` 的「重建行內內容的計數」。

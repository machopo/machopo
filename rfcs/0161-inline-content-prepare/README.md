# RFC 0161：行內內容的準備

- 開始日期：2026-12-05
- 狀態：🚧 已排程：2026-12-05（第 5 段）
- 細節：`details.md`
- 進度：`progress.md`

## 摘要

[RFC 0160](../0160-text-shaping-reuse/README.md) 做完之後，Speedometer 上文字還比 Chrome 多約 42 ms（每個 iteration 88 對 45 ms，不含 canvas 的文字）。照階段分，多的 32 ms 在「準備」：`InlineContent::new` 收集文字、分析、shaping，54 對 22 ms；排成行（斷行、建行、fragment）只在 Editor-TipTap 上多 5.5 ms，其他 19 個 suite 合計不比 Chrome 多；算內容寬度多 3 ms。

準備裡最大的一項是把字詞快取裡的字拼回一段：TipTap 上 18 ms，其中真的在 shaping 的（harfrust）只有 0.5 ms，而 Chrome 把同樣的文字整段交給 HarfBuzz 只要 8.4 ms。這份 RFC 分段處理準備裡的三件事：字詞拼回一段的成本、沒命中段落快取時的分析、每次重建行內內容時重讀的字型 metrics 和重建的樣式；排成行和內容寬度量過，放在最後、量了再決定做不做。

## 動機

2026-12-05 的取樣，照階段分（`details.md` 的「照階段分」）：

| 每個 iteration，ms | machopo：Editor-TipTap | Chrome：Editor-TipTap | machopo：其他 19 個 | Chrome：其他 19 個 |
| --- | --- | --- | --- | --- |
| 準備（收集、分析、shaping） | 35.4 | 12.2 | 19.0 | 10.1 |
| 最小和最大內容寬度 | 4.7 | 3.3 | 2.8 | 1.1 |
| 排成行（斷行、建行、fragment） | 10.0 | 4.5 | 12.8 | 14.0 |
| 其他 | 0.4 | | 2.3 | |
| 合計 | 50.5 | 20.0 | 37.0 | 25.2 |

RFC 0160 收尾時留下兩個問題，原本以為下一步是斷行和內容寬度；同一天加臨時的計數查了（`details.md` 的「誰問內容寬度、為什麼重斷行」），答案是：

1. TipTap 的每一段都被問內容寬度，是頁面的 `body`（`display: flex`）要 item 的 min-content 寬度；Chrome 也算（3.3 ms）。這不是多做的。
2. 真的排版時 `compute_inline` 的 measure 每次都先算內容寬度，一般的 block 用不到（Blink 的一般 block 不算，讀原始碼核對過）。這是多做的，但內容寬度整類只比 Chrome 多 3 ms。
3. NewsSite 同一份內容斷行兩次，是 flex 的 item 在兩個寬度各排一次。排成行在這 19 個 suite 上已經不比 Chrome 多。

所以差距不在那裡，在準備。準備裡面（`details.md` 的「準備裡面」）：

- **TipTap（35.4 ms）**：`shape_words` 18.1 ms：把每個字從字詞快取拿出來、接到 run 上、再把 run 的 glyph 換算成 cluster（`WordRuns::push` 3.4、`flush` 5.6、它自己 7.5），harfrust 0.5 ms。分析 5.7 ms（段落快取不命中，每個字元走一次）。`InlineContent::new` 自己 3.8 ms。
- **其他 19 個 suite（18.9 ms）**：段落快取多半命中，`shape_with_line_breaks` 只有 5.5 ms；其餘 13 ms 是每次重建行內內容都重做的事：每個 span 的樣式換成 shaping 的樣式（2.4 ms）、從字型的表讀 metrics（`selected_font_metrics`、`run_metrics`，2.4 ms）、比對快取的 key、配置。

TipTap 的兩步（換新的 DOM、全選改粗體）都把整份文件重新 shaping，Chrome 也是（RFC 0160 的 `details.md`）：這裡比的是「一段文字從頭準備一次要多久」，不是重用。

目標：

- 以字為單位 shaping、字都在快取裡時，一段文字的準備不比整段交給 shaper 貴：TipTap 的 `shape_words` 從 18 ms 降到 Chrome 整段 shaping 的 8 ms 上下或更少。
- 段落快取不命中時，分析的成本降下來（TipTap 5.7 ms；Chrome 不到 1 ms）。
- 重建行內內容時，字型和樣式沒變的不重讀字型的表、不重建 shaping 的樣式。
- shaping 和排版的結果不變：每一段都靠 debug build 的交叉檢查和既有的 reftest、WPT 守著。

不在範圍內：

- 加大段落快取讓 TipTap 命中：RFC 0083 和 RFC 0160 都決定不做，Chrome 也不快取長的段落。
- 在 block 上留住上一次的 shaping 結果：RFC 0160 量過，Speedometer 上幾乎用不到。
- canvas 的 `measureText`（約 6 ms，在 `raster::ink_bounds`）。
- taffy 的 flex 為什麼在兩個寬度各排一次：要改 fork，另外處理。

這份 RFC 不對應 `docs/limitations.md` 的限制；現況記在 `docs/performance-gaps.md`。

## 設計概要

網頁看不到差別：同樣的文字、字型和樣式，shaping 和排版的結果和現在完全一樣，只是比較快。

對之後改這部分程式的人：

- 字詞快取裡的一筆是「做好的」一段 run：接到段落上不需要再換算一次。
- 分析的結果哪些是 shaping 之前就要的、哪些排到才要，會寫清楚；不需要的不事先算。
- 字型的 metrics 跟著字型留著，shaping 的樣式跟著 computed style 留著，`InlineContent::new` 只拿，不重算。

## 詳細設計

每一段開始前先在 TipTap 的取樣上對到行（`perf annotate`），再決定那一段的做法；下面寫的是 2026-12-05 的看法，不是決定。

### 第 1 段：字詞拼回一段

原本的流程（`text::shape::shape_words`）：`collect_word_ranges` 把 segment 在每個空白的前後切開（空白自己也是一個「字」），存成一個 `Vec`；每個字算雜湊、查 `Words`、比對文字；命中的把它的 `HarfGlyph` 複製到 run 的暫存裡、每個 glyph 的 cluster 加上位移（`WordRuns::push`，先用 `joins` 看空白兩邊要不要一起重新 shaping）；一個 run 收完，`flush` 呼叫 `push_run`，`process_shaped_clusters` 再把 `HarfGlyph` 換算成 `ShapedGlyph` 和 `ShapedCluster`（照 CSS 的單位、標上空白、斷點的旗標）。TipTap 一個 iteration 約 49 萬 byte，估計十幾萬個字（含空白；沒有數過），每個字付一次這些。

考慮過三個做法：

- **A1：讓接起來便宜**（選這個，「已決定的事項」第 1 條）。
- **A2：長的段落整段交給 harfrust**，照 Chrome。同一天的實驗：把字詞那條路關掉，TipTap 77.3 → 95.2 ms（+17.9），其他 19 個 suite 在雜訊範圍內。整段那條路現在比較貴：harfrust 自己約 8 ms（RFC 0160 取樣時 7.8），其餘是每個 grapheme 選字型和把結果轉成 run。要它比 A1 好，得把那條路降到只比 harfrust 多一點，底是 8 ms。
- **A3：加大段落快取**。不在範圍內（見上）。

做成的樣子：

- **字詞快取存做好的結果**。`Words` 的一筆（`Word`）存 `ShapedGlyph` 和 `ShapedCluster`，就是 `ShapedText` 裡的樣子（換算成 px、標好旗標），只是 cluster 的 byte、字元、glyph 的範圍從這個字（字裡每個字型的那一段，`WordRun`）自己的開頭算。字第一次 shaping 時用同一個 `process_shaped_clusters` 換算，再把範圍減掉字的開頭。
- **接到段落上是複製加位移**（`append_word`）：glyph 整段複製，cluster 的三個範圍各加上字在段落裡的位置。`WordRuns` 直接寫進 `ShapedText` 的 `glyphs` 和 `clusters`，沒有中間的暫存；run 結束時（`flush`）只記 run 自己的那一筆（`ShapedText::close_run`），不再換算。
- **為什麼 cluster 可以照抄**：cluster 的旗標（空白、強制換行、soft hyphen、default ignorable）都只看字元本身；「這個 cluster 之後是不是 grapheme 的結尾」要看後面的字元，但 segment（`itemize`）、字（`WordRanges`）和字裡每個字型的那一段都只在 grapheme 的邊界切開，字後面一定是 grapheme 的開頭或文字的結尾，所以也只由字自己的文字決定。`append_word` 用 debug assert 守著這個前提。
- **空白兩邊要一起重新 shaping 時**（`Join::Last`、`LastTwo`）：把 `ShapedText` 的 glyph 和 cluster 切回那個字開始的地方（`RunWord` 記著），把合起來的範圍 shaping 一次、直接換算進去。
- **單一個空白每個 segment 只查一次**（`SpaceWord`）：一個 segment 的字都在同一個樣式和選項底下，空白查到之後留一份，之後不再算雜湊。
- **字帶著字型的 `space_reach` 的號碼**（`WordRun::reach`、`Words::reach`），不每次照字型查一次雜湊表。
- **切字不配置**（`WordRanges`）：一次給一個字；看字元的 byte offset 上是不是空白的那個 byte，不解 UTF-8。
- **`Words` 的雜湊表的值是 `SmallVec<[Word; 1]>`**：一個雜湊底下通常只有一個字，直接放在表裡，少一次指標。
- 順帶的兩項（不在字詞那條路上，同一個入口）：沒命中段落快取時分析的結果搬進 `ShapedText`，不再複製一份；`ShapedText` 的 `glyphs` 和 `clusters` 先照字元數留好空間。

對照 Chromium：`HarfBuzzShaper` 以 item 為單位整段 shaping；它的 shape cache 只收短的文字，長的每次重做。以字為單位接起來的路這次在讀到的部分沒有看到（舊的 `CachingWordShaper` 是以字為單位的，現在還有沒有用沒有核對）。

### 第 2 段：段落快取不命中時的分析

第 1 段之後 TipTap 的分析是 5.8 ms（`analyze_with_char_rules` 自己 3.7、script 0.9、emoji 0.4、bidi 0.3、向 ICU 的資料要斷行用的東西 0.3）。同一段文字走五趟：bidi、script、emoji 各一趟（RFC 0160 之後這三趟對簡單的文字只是確認「不用查表」，各自配置一個每個字元一格的 `Vec`）、斷行的表一趟、最後填每個字元的 `CharInfo` 一趟（再確認一次每個字元自己是一個 grapheme）。

Chrome 在這一步幾乎不花時間（`details.md` 的「和 Chrome 的對照」，這一段開始前補讀的）：它沒有每個字元一筆的紀錄；文字簡不簡單是收集的時候順便知道的一個 bit，簡單的不做 bidi、不切 script 和 emoji；斷行的機會排到才算。

考慮過的做法：

- **B1：簡單的文字一趟做完**（選這個，「已決定的事項」第 2 條）。
- **不建每個字元的紀錄、斷行排到才算**，照 Chrome。要改 `layout` 和 shaping 讀 `CharInfo` 的每個地方（約 35 處），斷行的成本只是搬到排成行；這一段不做，之後定成第 4、5 段（「已決定的事項」第 6 條）。
- **字詞快取的一筆帶著那個字的分析結果**：字裡面的旗標只和字自己有關，但字的邊界上的斷行機會、script 的傳遞要另外算，省的不比 B1 多，沒有做。

做成的樣子（`text` 的 `analysis/mod.rs`）：

- **簡單的文字**（plain text）是每個字元都在這個範圍裡的：U+0000 到 U+024F（到 Latin Extended-B）、U+2010 到 U+2029 和 U+202F 到 U+204E（一般標點從破折號起，跳過 bidi 的 embedding 和 override）。這是原本三條不查表的路的範圍（留在 Latin、每個字元自己一個 grapheme、沒有會造成 emoji 呈現的字元）和「bidi 的類別不會讓文字不是全部 LTR」的交集。U+FFFC（inline object）不在裡面。
- **一趟**（`plain_chars`）：照 byte 走，ASCII 查一張 128 格的旗標表，其他的解一個字元、照範圍給旗標（`plain_flags`），碰到範圍外的就放棄、回到原本的路；script 一律 Latin、bidi level 一律 0；CR 後面的 LF 不是 grapheme 的開頭；斷行的機會照已經算好的位置標上。只配置結果那一個 `Vec`。
- **什麼時候走**：base direction 不是 RTL、沒有要 word boundary（`layout` 都不要）。每個字元各有斷行規則時也走（斷行的位置在這之前就算好了）。
- **斷行的表還是自己一趟**（`line_table::line_breaks`，在這一趟之前）：它照字（空白之間）走、表決定不了的字整個交給 ICU4X，和每個字元一筆的填法合不起來，沒有併。
- **ICU4X 的 line segmenter 留在 `Analyzer` 裡**，每種斷行規則一個，第一次用到時建：原本每次分析都建一個，建的時候要在 ICU 的資料裡找字典和模型。
- debug build 走了一趟的那條路時，也跑原本的五趟，比對整個結果相同。

估計 5.8 → 3 ms 上下。臨時的計時（`progress.md`）整體 19.3 → 13.4 ms，分析在裡面約 2 ms。

### 第 3 段：重建行內內容時重讀、重建的東西

兩組成本，都在 `InlineContent::new` 周圍（第 2 段之後對到行的）：

- **其他 19 個 suite**（段落快取多半命中，剩下的是重建行內內容自己的工作）：字型的 metrics 每次從字型的表讀（`text::fonts::selected_font_metrics`、`ShapedText::run_metrics` → `scaled_metrics` → `FontRef::table_data`，合計 2.4 ms）；每個 span 的 computed style 換成 `OwnedShapeStyle`（`from_css`，連同兩個 closure 2.4 ms，同一個 run 連著建兩份一樣的）。
- **TipTap**（「準備的其他部分」10.9 ms，Chrome 對應的約 3.8 ms）：收集文字走兩趟，先把每個字元存成一筆 24 byte 的 `(char, item, 來源的 UTF-16 起訖)`、再一筆一筆搬進字串和位移表（`InlineContent::new` 自己 3.7 ms，陣列長大 0.9 ms）；每個字元各推一筆樣式、shaping 樣式、斷行規則（0.9 ms）；切 segment 和段落快取的 key（2.5 ms）；準備 fallback 字型時非 ASCII 的文字逐字元查 script（`ServedFonts::prepare_text`，1.3 ms：TipTap 的文字有彎引號，每段都走到）。

做保留現在資料形狀、之後改形狀也留得住的四項（「已決定的事項」第 5 條）：

1. 字型的 metrics 照字型、大小和 variation 留著，不重讀。
2. `OwnedShapeStyle` 一個 run 只建一次，同一個 computed style 不重建。
3. 收集文字直接寫進字串，不經過中間那份每個字元一筆的紀錄。
4. 簡單的文字（第 2 段的範圍）不逐字元查 script。

每個字元一格的三個陣列不在這一段動：第 5 段會拿掉。

做成的樣子：

1. **metrics**：`text` 的 `FontContext` 留著讀過的（`KeptMetrics`），兩張表：照 blob、index、大小和 variation 的座標（shaped run 的，`FontContext::scaled_metrics`、`ShapedText::run_metrics_kept`），照 blob、index、大小、synthesis 和樣式的 variation 設定（span 的，`FontContext::selected_font_metrics`）。metrics 只由 key 決定，不隨字型集合失效；各 1024 筆，滿了全部丟掉。對到行時發現的：每個 span 的樣式都帶 `opsz`（optical size）的設定，所以「span 沿用 run 的 metrics」那條捷徑對一般的文字從來沒走到，每個 span 每次排版都重算 variation 的位置、重讀 metrics。
2. **`OwnedShapeStyle`**：拆成字型的部分（`OwnedFont`：families、大小、weight、width、style、features、variations）和 letter-spacing、word-spacing。一份行內內容裡（`SpanFonts`）字型的部分照 computed style 的 `font`（`Arc<FontDescription>`）的位址共用：元素和它的文字、繼承它的子元素都是同一個 `Arc`，原本每個 span 一份、每個 run 再一份。只在最近做的 8 份裡找（一段裡同時在用的字型不多；找不到就再做一份，結果一樣）。不跨行內內容留著：位址在樣式重算之後會換人，要留就得連同 `Arc` 一起留、字型集合變了還要清，這一項的成本主要是同一份裡的重複，先不做。
3. **收集文字**（`collapse_white_space`）：直接寫進字串、run 和 tag 的位置（`Collapsed`），不經過每個字元一筆的 `Vec` 和 byte 位移表。拿掉一個收合出來的空白（在強制換行前、內容的結尾）時：字串去掉最後一個 byte，最後一個 run 跟著縮短、它在文字節點裡的位置去掉一筆，縮到空的 run 拿掉，後面的 tag 往回移。每個文字節點每個字元的來源位置（`TextSource::chars`，12 byte）還在，屬於第 5 段。
4. **fallback 字型**（`ServedFonts::prepare_text`）：每個字元都在分析用的「留在 Latin」的範圍裡的文字要的就是 Latin（有 Latin 的字母，或都沒有 script 而預設 Latin），不逐字元查 script。

### 第 4、5 段：資料的形狀

第 1 段之後 TipTap 的文字是 43 對 20 ms；前三段和「排成行不重複走」做完，估計還剩 10 ms 上下（估計，不是量的），是形狀本身的成本：一個普通的 Latin 字元留下約 77 byte（`CharInfo` 12、`ShapedCluster` 32、`ShapedGlyph` 16、byte 位移 8、三個樣式的陣列 9），每一階段把這些表走一遍；Blink 對簡單的文字只存範圍（`details.md` 的「資料的形狀」）。

方向（「已決定的事項」第 6 條）：

- **先把讀和存分開**：`layout` 和 shaping 讀每個字元、每個 cluster 的地方（約 60 處）改成經過存取函式和 iterator，不直接拿陣列。介面不能假設後面是一張表：不回傳整段 `CharInfo` 或 cluster 的 slice，只有「問第幾個的某個性質」和 iterator。這一步行為和效能都不變。
- **再換簡單文字的存法**：邊界後面，簡單的文字用範圍表示（整段一個 script、一個 level；樣式照 run 的範圍；一個字元一個 glyph 時 cluster 從 glyph 推，不另外存），其他的文字照舊存表。一段文字只用一種；debug build 兩種都建、比對讀出來的相同。
- **第 4 段**：立邊界；簡單的行在新的形狀上找行尾（位置表上二分搜尋，照 Blink 的 `ShapingLineBreaker`）、一行的 run 用範圍表示、建 fragment 不複製 `Arc`；真的排版時不必要的內容寬度（`compute_inline` 的 measure 在 taffy 給了 box 寬度的真的排版時不算 `fit`；`layout` 自己從 fragment 算的可捲動溢出範圍不變，taffy 拿回報的寬度算的那一份會變、沒有人讀，見已決定的事項第 15 條）。
- **第 5 段**：簡單的文字不再建 cluster 的紀錄、`CharInfo` 和每個字元一格的樣式陣列。

#### 目標的形狀

**一、讀的邊界**（第 4 段第一步；行為和效能不變）

現在 `layout`、`paint`、`renderer` 和 `text` 的 `line.rs` 直接拿 `ShapedText` 的三個陣列：`clusters`（`&shaped.clusters[ci]`）、`glyphs`、`analysis.chars`（`chars[cluster.char_range.start]`），加上 `layout` 自己每個字元一格的樣式（`char_styles[char]`）。約 60 處，讀的東西其實不多：

| 誰讀 | 讀什麼 |
| --- | --- |
| `inline.rs` 的排成行、內容寬度、收尾（`try_line`、`compute_content_widths`、`compute_hanging_advance`、`materialize_line`） | cluster 的寬度、byte 範圍、旗標（強制換行、soft hyphen、tab、可忽略）；cluster 第一個字元是不是 grapheme 的開頭、前面有沒有斷行機會；cluster 的樣式 |
| `fragment.rs`、`text.rs` 建 fragment、算游標和選取的位置 | 一段 cluster 範圍的 glyph（id、位置）、每個 cluster 的 byte 範圍和寬度 |
| `text` 的 `line.rs`（hit test、選取） | cluster 的 byte 範圍、寬度、方向 |
| `svg_text.rs`、canvas、`paint` 的 SVG | 自己走一遍 cluster 和 glyph，各自複製成自己的表 |

改成：三個陣列和 `CharInfo` 不再是 `pub`，`ShapedText` 給這些問法，回傳的都是值（不是指向某張表的 reference 或 slice）：

- **一個 cluster**（`shaped.cluster(ci)`）：一個小的值，有 byte 範圍、寬度、旗標、glyph 的範圍，以及原本要另外查 `CharInfo` 的兩件事（第一個字元是 grapheme 的開頭、前面有斷行機會）。現在 `try_line` 每個 cluster 讀三張表，之後問一次。
- **一段 cluster**（iterator）：`clusters(range)`、`glyphs(range)`。`GlyphSpan` 的 `for_each_cluster`、`for_each_glyph` 已經是這個樣子，直接拿陣列的地方改走它們。
- **範圍的問法**（新的；簡單的行靠它們，也是之後換存法時實作不一樣的地方）：從某個 cluster 起能放進多少寬度（回傳放不下的那個 cluster 和到它之前的寬度）；某個 cluster 之前最近的斷行機會；一段範圍的寬度；一段範圍裡下一個「特別的」cluster（強制換行、tab、soft hyphen、可忽略的）在哪裡。
- **樣式**：`layout` 的 `char_styles`（每個字元一個 `u32`）改成照 byte 位置的範圍（span 的邊界），問「這個 cluster 的樣式、這個樣式到哪裡為止」。

位址（「已決定的事項」第 8 條）：文字裡的位置是 `text` 定義的一個不透明的型別，`layout` 只存它、比較它、交回去問（下一個、一段範圍、對應的 byte 位置），不自己做算術（`GlyphSpan`、`InlineBreakToken`、一行的 run、tab 的寬度都存它）。裡面現在裝的是 cluster 的編號，在兩種存法下都有定義（下面），hit test 和選取的行為不變。

4a 做成的樣子，和上面不一樣的地方：

- `text` 的 `shape/read.rs`：`ClusterPosition`（位置）、`Cluster`（一個 cluster；它是指著文字的一個小的值，各個性質問到才讀，不是先把全部抄出來：建 fragment 只問 glyph 的地方不必去讀字元那張表）、`Clusters`（一段，可以從兩頭走）、`RunStart`（run 的第一個字元：atomic inline 和 tag 後面要問）、`bidi_level_at`、`paragraph_level`。`ShapedText` 的 `clusters`、`glyphs`、`analysis` 和 `ShapedRun` 的 `cluster_range`、`char_range` 只在 crate 裡看得到；`CharInfo` 還是公開的，它是 `Analyzer` 的輸出，但從 `ShapedText` 拿不到。`*_for_testing` 給 shaping 自己的測試看存的東西（字詞拼回一段的測試逐項比對 cluster 和 glyph 的表）。
- **範圍的問法是一個**（4b 加的）：`plain_clusters(text, range, byte_end, visit)`，把一段普通的 cluster 逐個交給 `visit`，遇到不普通的（強制換行、tab、soft hyphen、inline object）、`visit` 說停、或過了 `byte_end`（樣式的範圍到哪）就停。原本列的四個（能放進多少寬度、之前最近的斷行機會、一段的寬度、下一個特別的 cluster）是它的呼叫方各自的迴圈：「放不放得下」「掛不掛」是 `layout` 的規則，留在 `layout` 給的 `visit` 裡；走表的迴圈在 `text`，換存法時只換它（generic，在 `layout` 裡展開成一個迴圈，沒有每個 cluster 一次的呼叫）。寬度要逐個加（結果要和逐個 cluster 的那條路逐位元相同），所以沒有「一段的寬度」這種一次回答的問法。
- **tab 的寬度沒有搬**：排成行時回頭改 cluster 的寬度（`set_cluster_advance`）還在，改成收位置。它是邊界上的一個寫入；簡單的存法怎麼處理（有 tab 要對齊的文字不算簡單，或改的時候轉成存表）在第 5 段定。原本想在 4a 把 tab 的寬度搬進行自己的資料，但那要讓一個 tab 自己成為一段 fragment，會改到 fragment 的切法和游標，不是「行為不變」的一步。
- `layout` 每個字元一格的 `char_styles` 換成 `TextStyles`（照 byte 位置的範圍，收集文字時每個 run 推一筆），讀的時候用游標（`StyleCursor`：記著上一個 cluster 所在的範圍，還在裡面就不找；逐個帶 hint 查的第一版量到變慢，`progress.md`）；`InlineBreakToken` 的 cluster 位置從 `usize::MAX` 當「從頭」改成 `Option`。

**二、簡單的文字存什麼**（第 5 段做；現在定是為了讓邊界的問法不必再改）

條件：第 2 段的「簡單的文字」（字元都在那個範圍、LTR、每個字元一個 grapheme），而且 shaping 之後每個 cluster 剛好一個 glyph（ligature 可以：一個 glyph 對兩個字元；一個字元拆成兩個 glyph 的不行），沒有 inline object，每個 run 的長度裝得進 glyph 那一筆的位置欄位（14 或 15 bit，看旗標要幾個，第 5 段對到行時定）。一段文字只用一種存法；不符合的（包括 shaping 到一半才發現的、接字詞時位置平移溢出的）整段照舊存表。

| | 現在（每個字元） | 簡單的文字 |
| --- | --- | --- |
| glyph | `ShapedGlyph` 16 byte（id、x/y 位移、寬度） | 每個 glyph 一筆 8 byte：id 16 bit（OpenType 的 glyph id 就是 16 bit）、寬度 32 bit、它的 cluster 相對 run 開頭的 byte 位置和旗標（可以安全斷開、可以安全接起來）共 16 bit；x/y 位移只在有非零的 run 另外存 |
| cluster | `ShapedCluster` 32 byte | 不存：第 k 個 cluster 就是第 k 個 glyph，byte 範圍是它到下一個 glyph 的位置，寬度是 glyph 的寬度；空白、tab、soft hyphen、換行從那個位置的字元看出來 |
| 字元 | `CharInfo` 12 byte | 不存：script 和 level 是整段一個值，每個字元都是 grapheme 的開頭 |
| 斷行機會 | `CharInfo` 的旗標 | 排好序的 byte 位置（一個字大約一筆 4 byte） |
| 樣式 | 三個每字元一格的陣列 9 byte | 照 byte 位置的範圍 |
| 對回文字節點的位置（`layout` 的 `TextSource::chars`） | 12 byte | 照範圍：一段連續、沒有被收合的文字一筆 |
| 合計（普通的 Latin） | 約 89 byte | 約 9 byte |

和 Blink 的 `ShapeResult::RunInfo` 同一個形狀（每個 glyph 一筆，帶字元位移；cluster 從相鄰 glyph 的位移推），一筆也是同樣的配置（2026-12-06 對 Chromium `main` 的 `glyph_data.h` 核對：`HarfBuzzRunGlyphData` 是 glyph 16 bit、`character_index` 15 bit、`unsafe_to_break_before` 1 bit，加一個 `TextRunLayoutUnit` 的 `advance`；一個 run 最多 32768 個字元和 glyph；x/y 位移不在這一筆裡，`ShapeResultRun::GlyphDataCollection` 的 `RareData` 只在 run 有非零的位移時另外配置，grapheme 的資料也是）。Blink 只有一種存法，run 太長時切開；我們裝不下的退回存表。其他差別：位置是 UTF-8 的 byte（Blink 是 UTF-16 的 code unit）；斷行機會是算好存著的（Blink 排到才問 ICU；我們已經有那張表，留著比較便宜）。

**三、簡單的行怎麼找行尾**（第 4 段第二步）

現在 `try_line` 對每個 cluster 做一樣多的事：讀三張表、判斷樣式和旗標、把它加進行的狀態（`append_text_cluster`，含這個 cluster 的字型對行高的影響），每個斷行機會存一份狀態。一行 80 個字元就是 80 次。

簡單的那一段（樣式會換行、run 沒有 `letter-spacing`／`word-spacing`、前一個 cluster 沒留下 soft hyphen、不是黏在 tag 後面的第一個 cluster，而且到下一個特別的 cluster 或樣式的範圍結束之前）改成一次做完。原本的條件還要 `overflow-wrap: normal`、不是 `break-spaces`；照那個條件做出來在 TipTap 上一行都沒走到（ProseMirror 的文字是 `white-space: break-spaces` 加 `word-wrap: break-word`，定條件時沒有去看），所以把這兩種放進來（「已決定的事項」第 12 條）：`break-spaces` 的空白不掛、佔寬度，每個後面可以斷；`overflow-wrap` 在放不下又沒有斷行機會時斷在字中間，所以除了最後一個斷行機會，還記最後一個「字中間可以斷的地方」。

做法：

1. 從行的開頭一路加寬度，到放不下的那個 cluster 為止（行尾會掛出去的空白照現在的規則不算放不下）。
2. 行斷在它之前最近的斷行機會：一路上記著最後一個（和最後一個字中間可以斷的地方），不必往回找。
3. 這一段對行的狀態的影響一次加進去：每個樣式的範圍加一次（不是每個 cluster 一次），只在選定的斷點存狀態。

不是簡單的那一段走現在逐個 cluster 的路；一行放不下、這一段和它之前都沒有地方可以斷時（一個比行寬的字在行頭），這一行剩下的部分也是。debug build 兩條路都走、比對排出來的行相同。

找「放不下的那個 cluster」有兩個做法：

| | A. 一路加過去 | B. 位置表上二分搜尋（Blink 的 `CachedOffsetForPosition`） |
| --- | --- | --- |
| 做法 | 從行頭逐個加 glyph 的寬度，超過就停 | 每個 glyph 多存一個「從 run 開頭到這裡的寬度」，要找的時候二分搜尋 |
| 成本 | 一行 O(行的長度)，但每個 cluster 只是一次浮點加法和比較 | 一行 O(log n)；每個 glyph 多 4 byte，第一次用到時建 |
| 結果 | 加的順序和現在一樣，寬度逐位元相同，debug 的比對可以要求完全相等 | 寬度是兩個前綴和相減，和逐個加的結果差在最後一位：要嘛容許誤差（debug 的比對變弱、reftest 可能有次像素的差），要嘛找到候選之後再逐個加一次確認 |
| Chromium | — | 這樣做（它的 run 以 item 為單位、一個 item 可能很長） |

選 **A**（「已決定的事項」第 10 條）：成本的大頭是每個 cluster 做的那些事，不是加法本身；A 拿掉那些事而結果逐位元不變，debug 的比對最強。Blink 的位置是定點數，前綴和相減沒有誤差；我們是浮點數，B 要結果一致就得在找到候選之後再逐個加一次，那一次就是 A 的成本。做完取樣，如果「一路加」本身還看得到，再加位置表（那時是邊界後面的事，不動 `layout`）。

內容寬度（`compute_content_widths`）同樣改：簡單的那一段用同一個問法，每個 cluster 只剩「前面能不能斷」和兩次加法（加的順序不變，寬度逐位元相同），不逐個判斷樣式、soft hyphen 和 tab。另外，兩個寬度原本各把整段走一遍（先把 atomic inline 量成 min-content 走一遍取 min，再量成 max-content 走一遍取 max）；沒有 atomic inline 時兩遍的輸入相同，走一遍就得到兩個（debug build 還是走第二遍比對）。

**四、一行的 run 和 fragment**（第 4 段第三步）

現在每個文字 fragment 自己配置一個 `Arc<ShapedSpan>`，裡面再各拿一份 `Arc<ShapedText>`、樣式和來源的 `Arc`：取樣上建 fragment 的 3.6 ms 約四分之三是這些計數。對到行之後，每個文字 fragment 實際做的是：最多三次配置（`Arc<ShapedSpan>`、字型的 bytes 外面再包一層的 `Arc`、`variations` 的 `Arc<[..]>`）、四個計數（shaped text、文字來源、樣式、字型的 blob），粗體字每次重讀字型的表看它有沒有 `wght` 軸。

Blink（2026-12-06 核對 `fragment_item.h` 和 `shape_result_view.h`）：`FragmentItem` 的文字 item 拿一個 `Member<const ShapeResultView>` 和文字範圍（`TextOffsetRange`），樣式不存、經 `Member<const LayoutObject> layout_object_` 取；`ShapeResultView` 是 `GarbageCollected`，每個文字 item 一個。指標都是 Oilpan 的，複製不計數：每個文字 fragment 一個 GC 物件、零個計數。

做法（「已決定的事項」第 13 條）：同一個 shaped run、同一個樣式的 fragment 共用一份紀錄，放每個 fragment 都一樣的東西（shaped text、文字來源、字型、variations、字級、合成的粗體和斜體、ascent／descent 和裝飾線的量、樣式），第一次用到時建、留在行內內容裡給之後的行和之後的 layout 用；fragment 拿一個指到它的 `Arc`，自己只放這一行才有的（哪一段 glyph、位置、被 `text-overflow` 藏掉的範圍、算出來的 cluster）。每個 fragment 零次配置、一個計數；fragment 仍然自己讀得到全部（paint、hit test 不必連所屬的 box 一起傳），shaped text 由共用紀錄擁有，fragment 活著它就活著。形狀和 Blink 相同（item 自己拿指標），比它少一次配置、多一個計數。

做的時候另外看到、一起改的：

- **留著的紀錄會過期**：tab 對齊在斷行時就地改 shaped text 的寬度（有別人拿著時是換一份），只改畫法的樣式就地換進行內內容。取用留著的紀錄時比對這兩個是不是現在的那一個，不是就重做；debug build 每次取用都照現在的輸入重做一份比對。
- **每一行的行尾**也各拿一份 glyph 的計數，而且每行重讀一次字型的 `cmap` 和 `hmtx` 算空白的寬度（選取蓋到行尾時畫的那一格）。行尾改成只記「這一行的第幾個 run」（`LineEnd::x`、`kind` 要傳那一行的 `runs`），空白的寬度放在共用的紀錄裡、每份讀一次。`<br>` 的行尾也用它那個 run 的紀錄，不再每行把字型包一次。
- fragment 的相等原本是 derive 的，現在 shaped text 在共用的紀錄裡、那一段 glyph 在 fragment 裡，要兩邊一起看，改成手寫：照值比，欄位在比較裡全部列出來（加欄位時沒列會編譯不過）。

**五、真的排版時不必要的內容寬度**（第 4 段第四步）：taffy 的 leaf 在真的排版時（`PerformLayout`）不把已知的寬度傳給 measure，而是把它當成空間；measure 原本這時一律先算 `fit`（要內容寬度），再照 box 是不是由內容決定寬度來用它。taffy 給了寬度（`known_dimensions.width`）時，box 就是那個寬度，回報的寬度只流進 taffy 自己的可捲動溢出範圍；這時不算 `fit`，回報最寬的一行。條件只取「taffy 給了寬度」這一種：style 的寬度、`aspect-ratio` 算出來的寬度 taffy 不一定解得出來（百分比對不確定的寬度），解不出來時回報的寬度就是 box 的寬度，照舊算。

原本寫的條件是「taffy 的可捲動溢出範圍不變，確認不過就不做」。確認的結果是它會變（它就是從回報的寬度算的），但 `layout` 的可捲動溢出範圍是自己從 fragment 算的，taffy 的那一份在 `layout`、`renderer`、`dom_api` 沒有人讀（`ui` 讀的是它自己的 taffy tree，不經過這個 measure）。條件改成「`layout` 自己算的不變」（已決定的事項第 15 條）。

做的時候另外看到的一項：行內內容記著 box 的高度（atomic inline 和 float 的百分比高度用），高度一變就丟掉量好的內容寬度和 item 的大小。沒有 atomic inline 也沒有 float 的內容不受高度影響，不丟。flex 和 grid 被拉高的 item 原本因此重量一次內容寬度（量的時候會丟掉斷好的行）、重斷一次行。

**第 4 段分成四步**，每一步各自有測試和 mutation test：4a 讀的邊界 → 4b 簡單的行找行尾、內容寬度 → 4c 一行的 run 和 fragment → 4d 不必要的內容寬度。4b 在現在的存法上做（邊界後面還是三張表）；第 5 段換存法時 `layout` 不用再改。

### 測試

- **等價**：debug build 既有的交叉檢查（用到字詞快取的段落整段再 shaping 一次比對；段落快取命中時重新 shaping 比對）每一段都要繼續通過，`cargo test --workspace` 和 reftest、WPT 的 `css/css-text`、`css/css-fonts` 在 debug build 下跑到的文字都經過它。新留著的東西（metrics、shaping 的樣式）各加自己的交叉檢查。
- **有沒有少做**：每一段加計數的測試（例如接字詞時沒有再跑整個 run 的換算、字型的 metrics 讀的次數），照 RFC 0160 的寫法。
- **mutation test**：每一段一份 spec，弄壞新的路（位移、旗標、失效的條件），確認測試或交叉檢查抓得到。
- **只能手動確認的**：這台機器上真的字型（Liberation Sans）的結果，照 RFC 0160 的做法在 debug build 跑 TipTap 的頁面。
- Speedometer 只在使用者要求時量；每一段做完要不要量由使用者決定。

### 分階段

1. 字詞拼回一段。
2. 段落快取不命中時的分析。
3. 重建行內內容時重讀、重建的東西。
4. 讀和存分開；簡單的行在新的形狀上排成行；內容寬度。
5. 簡單的文字不建每個字元、每個 cluster 的紀錄。

每一段開始前只決定那一段的事。

## 缺點

- 字詞快取的一筆變大（存換算好的 glyph 和 cluster，不只 shaper 的輸出）；RFC 0160 之後 TipTap 的尖峰記憶體已經從 466 升到 503 MB。
- 接起來的結果要和整段 shaping 的逐位元一樣，邊界上的旗標是最容易錯的地方；錯了不會 crash，是斷行或游標位置不對。靠交叉檢查和 mutation test。
- 多幾份留著的資料（metrics、shaping 的樣式），各要一個失效的條件（字型換了、樣式換了）。
- 目標是 Speedometer 上一個 suite 佔大半的差距；一般的頁面（段落快取命中）拿到的是第 3 段的那幾 ms。

## 理由和其他做法

- 為什麼先做準備、不先做斷行：量出來差距在準備（32 對 10 ms）。
- 為什麼不照 Chrome 整段 shaping（A2）：見第 1 段；實驗量過，現在那條路比較貴，底也比 A1 高。
- 不做會怎樣：文字維持比 Chrome 多約 42 ms，TipTap 維持 1.7 倍。

## 先例

- Blink：一般的 block 不算內容寬度；內容寬度留在 box 上；shaping 以 item 為單位整段做，重新準備時沿用字型和方向沒變的 item 的 `ShapeResult`；`SimpleFontData` 留著 `FontMetrics`（這一項是記得的，沒有核對）。細節和沒核對到的項目在 `details.md` 的「和 Chrome 的對照」。
- Firefox：`gfxFont` 有以字為單位的 shaped word cache（`gfxShapedWord`），接成 `gfxTextRun` 時複製 glyph 的紀錄；這次沒有讀原始碼核對，第 1 段開始前讀。

## 已決定的事項

2026-12-05：

1. 第 1 段做 A1：字詞快取裡的字接回一段要便宜（存換算好的結果、空白不查表、不為字的範圍配置），不改成長的段落整段交給 harfrust（A2）。理由：字都在快取裡時不需要 shaper，下限比 A2 低；關掉字詞那條路量過，TipTap 多 17.9 ms，A2 要先把整段那條路降到接近 harfrust 自己的 8 ms，也只是和 Chrome 打平。不加大段落快取（A3）維持之前的決定。細節（18 ms 裡各佔多少、先做哪一項）在取樣上對到行之後定。

2. 第 2 段做 B1：簡單的文字（Latin 到 Extended-B 和一般標點，沒有 bidi 控制字元）在一趟裡確認並填好每個字元的結果，其他的走原本的路。不選「不建每個字元的紀錄、斷行排到才算」（Chrome 的做法）：要改 `layout` 和 shaping 讀它的每個地方，斷行的成本只是搬到排成行，淨省多少現在估不出來。
3. 順序不變（分析 → 準備的其他部分 → 排成行）。第 1 段之後的取樣上 TipTap 還差 23 ms，四項都有：shaping 2.7、分析 5.8、準備的其他部分 7.1、排成行 5.8、內容寬度 1.2（`details.md`）。「不建每個字元的紀錄」等第 4 段收尾時重新取樣再決定：分析還剩 2 ms 以上、讀那張表的地方已經不多，就在這份 RFC 加一段；剩不到 1 ms 就記進 `docs/performance-gaps.md`、不做。
4. 每一段做完不各自 merge，整份做完才 merge 回 `main`。

5. 第 3 段做四項保留現在資料形狀的（metrics 留著、`OwnedShapeStyle` 一個 run 建一次、收集文字直接寫進字串、簡單的文字不逐字元查 script）。不在這一段把每個字元一格的樣式陣列改成範圍：單獨做只多省不到 1 ms，而且是下一條的一部分。
6. 資料的形狀要改，現在就承諾（改掉第 3 條的「第 4 段收尾時再決定」）：簡單的文字用範圍表示，其他的文字照舊存表，兩種並存，debug build 比對。理由：每個字元一筆紀錄的形狀決定下限，簡單的文字付了複雜文字的價錢；第 4 段本來就要引進新的形狀（位置表），不先定目標會建在 cluster 的紀錄上、之後重寫。先立讀取的邊界，再換邊界後面的存法。不選「全部換成 Blink 的形狀、只留一種」：複雜的文字本來就需要逐字元的資訊，改動從簡單文字的存法變成整個文字引擎的存法；有了邊界，之後可以一類一類擴大（「之後的可能」）。代價：邊界後面的程式和測試多一份；立邊界動到的檔案多。
7. TodoMVC-Preact-Complex-DOM 在第 3 段慢的約 0.5 ms（原因沒找到，`progress.md`）不繼續查，帶著往下做：使用者判斷不重要。第 4b 和第 5 段重寫收集文字和每份內容的字型時，對這個 suite 單獨量。
8. 讀的邊界照「目標的形狀」的第一節（回傳值、不回傳 slice；一個 cluster 問一次；iterator；範圍的問法；樣式照範圍）。文字裡的位置用不透明的型別，裡面現在是 cluster 的編號。不選裸的編號：`layout` 對它做算術的地方之後換位址時都要再改。不選現在就換成文字位移（Blink 的做法；理論上比較好：位置屬於文字而不是某一次 shaping 的結果、能指到 cluster 中間、簡單文字不需要「每個 cluster 一個 glyph」的條件、和 DOM 之間少一層轉換）：要同時動斷行的 token、fragment、hit test 和選取，和立邊界疊在一起，錯了分不出是哪一件；值不值得現在也量不到。第 5 段收尾時評估要不要換，看三項：多少文字因為「每個 cluster 一個 glyph」退回存表（第 5 段加計數；多的話提前到第 5 段裡做）、需不需要斷在 cluster 中間（WPT）、要不要全部換成 Blink 的形狀。
9. 簡單的文字的存法照「目標的形狀」的第二節：每個 glyph 一筆 8 byte，cluster 和字元不另外存，斷行機會存成排序的位置，樣式和對回文字節點的位置存成範圍；一段文字一種存法。glyph 的一筆不選 16 byte（id 和位置各 32 bit、沒有長度限制）：有存表那條路可以退，長度的限制寫成條件就好，不必像 Blink 切 run；「到一半發現不符合就退回存表」本來就要有，只是多一個觸發的條件；8 byte 每個字元合計約 9 而不是 17 byte，加寬度的迴圈一條 cache line 放 8 個而不是 4 個。斷行機會不選排到才算（Blink）：那張表分析時已經算好。不選一個 run 一種存法：同一段裡混著兩種，位置和 debug 的比對都變複雜；第 5 段加計數（各個條件各有多少段落退回存表），多的話再放寬。
10. 簡單的行找行尾照「目標的形狀」的第三節，找放不下的那個 cluster 用 A（從行頭一路加 glyph 的寬度）。不選 B（位置表上二分搜尋，Blink 的做法）：寬度是兩個前綴和相減，浮點數下和逐個加的結果差在最後一位，要結果一致就得再逐個加一次確認，只省下「找」；每個 glyph 多 4 byte。A 的結果逐位元不變，debug build 兩條路都走、要求排出來的行完全相等。B 之後可以加在邊界後面（同一段文字在很多寬度下反覆排、段落又很長時才贏），取樣看得到加法的成本再做。

11. 第 4 段分四步，順序 4a 讀的邊界 → 4b 簡單的行找行尾和內容寬度 → 4c 一行的 run 和 fragment → 4d 真的排版時不必要的內容寬度；每一步各自有測試和 mutation test、各自 commit。4a 一定在前（4b、4c 建在上面）；4b 在 4c 前（目標最大，也是 TodoMVC-Preact-Complex-DOM 要重新量的地方）；4d 最後（估計最小、不依賴邊界，而且要先確認 taffy 算的可捲動溢出範圍不變，確認不過就不做、記進 `docs/performance-gaps.md`）。量測：4a 做完量 Editor-TipTap 和 TodoMVC-Preact-Complex-DOM 兩個 suite 確認沒有變慢（約 60 處從直接索引改成呼叫函式）；4b 做完對 TipTap 取樣一次，決定要不要加位置表、4c 和 4d 還剩多少。

12. （2026-12-06）4b 的「簡單的那一段」的條件放寬成「樣式會換行、沒有 `letter-spacing`／`word-spacing`」，`break-spaces` 和 `overflow-wrap` 不是 `normal` 的也走快的路（「目標的形狀」第三節）。原本排除它們是為了讓快的路只有一種空白的規則、沒有緊急斷行；做完量到 TipTap 的 `try_line` 沒有變快，才發現 ProseMirror 的文字正是這兩種，這份 RFC 要解決的 suite 一行都沒走到。放寬的代價是快的路多記兩件事（前一個是不是 `break-spaces` 的空白、最後一個字中間可以斷的地方），debug build 的逐行比對不變。4b 另外加了一項原本沒列的：內容寬度沒有 atomic inline 時只走一遍（讀程式時發現兩遍的輸入相同）。
13. （2026-12-06）一個文字 fragment 拿一個計數的指標：同一個 shaped run、同一個樣式的 fragment 共用一份紀錄（「目標的形狀」第四節）。不選 fragment 只存索引、共用的表掛在所屬的 box 上（零個計數，和 Blink 的成本相同）：fragment 離開所屬的 box 就讀不了，paint、hit test、選取、DevTools 的 overlay 約兩百個讀的地方都要多傳一個 box，比這個做法多省的只是每個 fragment 一次不競爭的原子加減；之後量到這個計數時再做，讀的地方要再改一次。不選只把每個 run 算一次的東西存起來、形狀不變：留下一次配置和五個計數。
14. （2026-12-06）整套 Speedometer 等 4d 做完、整個第 4 段一起量一次；4b、4c 各自只量 Editor-TipTap 和 TodoMVC-Preact-Complex-DOM（這幾步只動行內的排版）。
15. （2026-12-06）4d 的條件改成「`layout` 自己從 fragment 算的可捲動溢出範圍不變」（WPT 的 `css/css-overflow` 驗證），照做。不選原本的「taffy 算的那一份不變，否則不做」：那一份一定會變（它從 measure 回報的寬度算），但在 `layout`、`renderer`、`dom_api` 沒有人讀。代價：之後有人改去讀 taffy 的那一份時，給了寬度的行內 box 的值是最寬的一行，不是 fit-content 的寬度；`compute_inline` 的註解和 `docs/architecture.md` 寫著。
16. （2026-12-06）text node 的字元表在簡單文字上不存的做法，併進第 5 段一起設計（同一個想法：簡單的文字用範圍表示），不另外先做。

## 待決定

第 5 段開始前：

1. **分成幾步、什麼順序**。建議五步，各自有測試、mutation test 和量測，各自 commit：
   - 5a 計數：每一段文字照「簡單的文字」的每個條件各數一次（分析是不是簡單的、每個 cluster 是不是一個 glyph、有沒有 inline object、run 的長度裝不裝得下、有沒有要對齊的 tab），行為不變；帶著計數跑一次整套 Speedometer，得到各個條件有多少文字會退回存表。下面第 2 項和位置欄位的 bit 數用這個數字定。
   - 5b `layout` 的 text node 字元表照範圍存（第 16 條）：和 `text` 的存法無關，最小，先做。
   - 5c 簡單的文字不建每個字元的分析結果（`CharInfo`）：整段一個 script、一個 level，斷行機會存成排好序的位置。
   - 5d 簡單的文字的 glyph 一筆 8 byte、不建 cluster 的紀錄，字詞快取裡存的也是；debug build 兩種都建、比對讀出來的相同。
   - 5e 收尾：評估位置要不要換成文字位移（第 8 條）；整套 Speedometer；整個 workspace 的檢查。
   不選先做 5d（最大的一塊）：它要 5a 的數字定條件，也建在 5c 的「這一段是簡單的」之上。
2. **有 tab 的文字**（排成行時回頭改 tab 那個 cluster 的寬度）。建議：有要對齊的 tab 的文字不算簡單，整段照舊存表（`white-space` 會留下 tab 的才算，其他的 tab 收集時已經變成空白）。不選「改的時候轉成存表」：要多一條把省的存法展開的路，而且排到一半位置的意義會變。5a 的計數看得到有多少文字因此退回；多的話（程式碼編輯器）再回來看。
3. **量測**。建議和第 4 段一樣：每一步量 Editor-TipTap 和 TodoMVC-Preact-Complex-DOM、TipTap 取樣；整套在 5e 量一次。另外 5a 要帶計數跑一次整套（只收計數，不比時間）。

## 之後的可能

- taffy 的 flex 在兩個寬度各排一次 item 的原因。
- 文字 fragment 剩下的計數：paint 每個 fragment 把字型和 variations 各複製一次進 display list（`DrawGlyphs` 自己拿一份）；每一行的行尾拿一份樣式；fragment 自己的那一個（「已決定的事項」第 13 條）。
- text node 的字元表（`TextSource` 的每個留下來的字元一筆：byte 位移和它在 data 裡的 UTF-16 範圍）在「每個字元一個 byte、沒有空白被折疊」的文字上不必存：位置差一個常數。收集文字時每個字元 push 一筆（`Collapsed::push` 在 Editor-TipTap 的取樣上佔指令數約 6%，這張表是其中一部分），查的時候也不必猜。和第 5 段的省的存法是同一個想法，換到這張表上。查這張表在 4c 之後的取樣上還有約 1.3%（建 fragment 和 editing host 取得 focus 時各讀每個 run 的一兩筆，讀的是不在快取裡的表）。
- 只要 atomic inline 的位置時不建文字 fragment（`InlineContent::atomics_placed`，atomic inline 往上交 out-of-flow 的 box 時才走到）。
- canvas 的 `measureText` 算墨水範圍的成本。
- 文字裡的位置從 cluster 的編號換成文字位移（「已決定的事項」第 8 條，第 5 段收尾時評估）。
- 邊界後面省的存法一類一類擴大：加上 inline object、多種 script 但全部 LTR 的文字（script 存成幾個範圍）、有 bidi 的文字（level 存成範圍）；用表的那條路沒剩多少文字在走時，評估要不要全部換成 Blink 的形狀、只留一種。換不掉的差別：文字是 UTF-8（非 ASCII 的文字仍需要 byte 和字元的對應）、字詞快取。
- 轉給 shaper 的字型跨行內內容留著（現在只在一份裡共用），以及照值而不是照位址共用（兄弟元素各自用 inline style 設同樣的字型時各轉一份）。
- 簡單的文字裡容許 U+FFFC（inline object）：Blink 的範圍有它；要在那一趟裡補上它前後的斷行機會。
- 斷行的表和填每個字元併成一趟。

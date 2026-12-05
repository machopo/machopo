# RFC 0160：文字 shaping 外面每次重做的工作

- 開始日期：2026-12-05
- 狀態：✅ 已完成：2026-12-05（五段；驗收結果見 `progress.md`）
- 細節：`details.md`
- 進度和驗收：`progress.md`

## 摘要

Speedometer 上文字是和 Chrome 差最多的一類（每個 iteration 156 對 43 ms）。慢的不是 shaping 本身（harfrust 15 ms，Chrome 的 HarfBuzz 13 ms），是它外面的事：文字分析（40 對不到 1 ms）在段落的 shaping 快取命中時也先做完一次，而且每個字元的成本高；這台機器（Linux）預設的無襯線字型被判成「不能以字為單位 shaping」，字詞快取幾乎沒有作用；整段 shaping 時每個 grapheme 選一次字型（21 對不到 1 ms）。這份 RFC 分五段依序處理，每段做完量一次；字詞快取救回來之後，以字為單位 shaping 時每個字的固定成本成了最大的一項，也在裡面。

做完之後 20 個 suite 合計 −6.3%（Editor-TipTap 118.5 → 77.3 ms），文字一類 156 → 93 ms。還比 Chrome 多的 50 ms 大半在這份範圍之外（斷行、fragment、內容寬度和行內內容自己的配置），見 `progress.md` 和「之後的可能」。

## 動機

2026-12-05 的取樣（`docs/performance-gaps.md`）：文字 156 對 43 ms，佔全部差距的四成；Editor-TipTap 一個 suite 91 對 20 ms，其他 19 個合計 66 對 23 ms。

同一天在 shaping 的入口（`ShapeContext::shape_with_line_breaks`）加臨時的計數，20 個 suite 各跑 5 個 iteration（`details.md` 的「實測」）：

| | Editor-TipTap | 其他 19 個 suite |
| --- | --- | --- |
| 段落快取命中（照次數） | 1% | 60% 到 99%，多數在 90% 以上 |
| 文字以前看過（照次數） | 89% | 78% 到 99% |
| 快取整個清掉的次數 | 8 次 | 0 次 |
| 走字詞那條路成功的（照 byte） | 0% | 0% 到 3%（Editor-CodeMirror 93%、Charts-chartjs 42%） |

從這裡看得到三件事：

1. **快取命中也不便宜**。其他 19 個 suite 九成以上命中，但分析（`Analyzer::analyze_with_char_rules`：emoji、script、斷行、bidi）在查快取之前就做完了，key 也要用分析的結果比對，所以每次呼叫都付一次。這 19 個 suite 的 `shape_with_line_breaks` 合計 23 ms，其中分析 11 ms；建 key 時每個字元比一次整個 `RunStyle`（裡面有三個 `Vec`），TipTap 上是 5.7 ms。
2. **字詞快取在這台機器上幾乎沒用到**。字詞那條路要字型的空白不和遠處的 glyph 互動才能用（`space_reach`）；Liberation Sans（Linux 上 Arial 和 Helvetica 對到的字型）和 Adwaita Sans 被判成 `Across`，整段 shaping。Nimbus Sans、Noto Sans 是 `Apart`。字詞快取是在 Windows 上做和量的（RFC 0083），那裡的 Arial 是 `Beside`，字詞快取有用；Linux 上的字型沒有量過。TipTap 的 2458 個 segment 全部因為這個原因放棄，整段 shaping 佔 35 ms。
3. **整段 shaping 的成本大半不在 harfrust**。TipTap 的 `shape_segment_whole` 35 ms 裡，harfrust 7.8 ms，每個 grapheme 選字型 14.4 ms（`FontSelector::select`、`cluster_coverage`、`Charmap::map`），把結果轉成 run 5.3 ms，其餘是它自己。

另外 TipTap 的分析 21 ms 裡 emoji 的掃描佔 9 ms：文字只要有一個非 ASCII 的字元（彎引號、破折號）就整段逐字查五張屬性表。

TipTap 的段落快取不命中是已知的（[RFC 0083](../0083-text-layout-work/README.md)）：走一遍文件約 26 萬 byte 的文字，快取到 2^18 個字元就整個清掉，每走完一遍清一次。那時決定不為了 Speedometer 加大它，改用字詞快取；這份 RFC 維持這個決定，把字詞快取在 Linux 上救回來。

目標：

- 段落快取命中時不做分析，key 的比對不隨字元數做昂貴的比較。
- Liberation Sans 這類字型能以字為單位 shaping，或確認它為什麼不能。
- 分析每個字元的成本降下來：沒有 emoji、沒有 RTL 字元、只有 Latin 的文字不付它們用不到的部分。
- 以字為單位 shaping 時每個字的固定成本降下來。
- 找第一個可用字型時不每次重新查、不複製字型的資料。

**不在範圍內**：

- 加大段落快取、或改它的淘汰方式。
- 斷行和 fragment（22 ms）、內容寬度（8 ms）、`InlineContent::new` 自己的配置和複製、canvas 的文字算 ink bounds：各自是另一塊，這份做完再看剩多少。
- 整段 shaping 時每個 grapheme 選一次字型：字詞快取救回來之後只剩 4 ms（「已決定的事項」第 2 條）。
- 在 block 上留住上一次的 shaping 結果（Blink 的 `ReusingTextShaper` 對沒變的 item 沿用）：要改 box tree 怎麼留住行內內容，範圍大。五段做完之後量了有多少用得上，見「之後的可能」。
- harfrust 本身。

要解決的 `docs/limitations.md` 裡的限制：無。

## 設計概要

對網頁沒有看得見的改變：shaping 的結果要和現在逐位相同。

對之後改文字的人：

- 段落快取的 key 不再包含分析的結果，改成包含決定分析的輸入（文字、分析的選項、每個字元的斷行規則）。分析的結果跟著快取的 `ShapedText` 存。新增會影響分析的輸入時，要加進 key。
- `space_reach` 能判成 `Beside` 的字型變多；debug build 照舊拿字詞 shaping 的結果和整段的比對。
- 分析有三條不查表的路（沒有會造成 emoji 呈現的字元、整段留在 Latin、每個字元自己就是一個 grapheme），各是一組寫死的字元範圍，由測試對 ICU 的資料驗證；升級 ICU 之後測試失敗時，把不再符合的字元從範圍裡拿掉。
- `FontContext::first_available_font` 記住每組 family 和屬性的答案，跟著 `generation` 清掉；之後有新的輸入影響這個查詢時，要加進它的 key。

## 詳細設計

分五段。

### 第 1 段：快取命中時不做分析

- `CacheKey` 用輸入算：文字、`AnalysisOptions`、`char_line_breaks`、scale、out-of-flow 的位置、樣式的 run、要不要 unsafe-to-concat 的 flag。命中就直接回傳，不呼叫 analyzer；不命中才分析、shaping、存進去。分析的結果在存下的 `ShapedText` 裡，快取的 entry 不另外存一份每個字元的分析。
- key 借用輸入的樣式，不複製：樣式的 run 記成（結束的字元、樣式的號碼），和 entry 存的 `RunStyle` 逐欄比（`RunStyle::is`）。相鄰的字元號碼相同時什麼都不比；號碼換了才比兩個樣式是不是一樣（一樣就併成一個 run，所以只差顏色的兩個 span 照舊和沒有 span 的同一段文字共用），所以比較的次數跟著號碼換了幾次，不跟著字元數。
- 字詞快取用的樣式號碼（`ShapeCache::font_styles`）也移到不命中時才算。
- debug build 的交叉檢查照舊（命中時重新 shaping 一次比對），連分析一起重做比對；用另一個 analyzer，讓斷行的計數和沒有檢查的 build 一樣。

### 第 2 段：Liberation Sans 為什麼是 `Across`

- **原因**（2026-12-05 查到）：`space_reach` 看到 GPOS 的 lookup 帶 `IGNORE_BASE_GLYPHS` 就整個字型判成 `Across`：略過基字的 lookup 可以把空白兩側的 glyph 當成相鄰的。Liberation Sans 的 37 個 GPOS lookup 裡只有一個帶這個 flag（第 3 個，`mark` feature 底下的 mark-to-base，flag 是 0x0007），就這一個讓四個字重和 Liberation Serif 都不能以字為單位。
- **這個 flag 對附著標記的 lookup 沒有作用**：harfrust（照 HarfBuzz）找標記要附著的對象時用自己固定的規則，不看 lookup 的 flag：mark-to-base 和 mark-to-ligature 往回只略過標記（`find_mark_base` 的 `IGNORE_MARKS`），mark-to-mark 把 lookup 的 flag 裡略過的那幾個 bit 拿掉（`lookup_props & !IGNORE_FLAGS`）。所以帶不帶 `IGNORE_BASE_GLYPHS`，標記找到的對象都一樣，伸得不比不帶 flag 的遠；不帶 flag 的這三種 lookup 本來就不算 `Across`（空白自己當標記時除外）。調整單一 glyph 的 lookup（single）不看別的 glyph。
- **做法**：`IGNORE_BASE_GLYPHS` 只對會把兩個以上的 glyph 一起看的 lookup 判成 `Across`：pair、cursive、context、chained context；mark-to-base、mark-to-ligature、mark-to-mark 和 single 照它們不帶 flag 時的規則看。GSUB 那一側不動。
- 改完 Liberation Sans 四個字重和 Liberation Serif 是 `Beside`（和 Windows 的 Arial 同一類：kerning 的 pair 牽涉空白），Liberation Mono 是 `Apart`。
- Adwaita Sans 的原因不同，沒有動：GSUB 有 40 條三個位置以上、含空白的規則（它是 Inter 改的，`calt` 的規則會看空白兩側），規則真的伸得遠，只能整段。

### 第 3 段：分析每個字元的成本

分析是和 Chrome 差最多的一項（`details.md` 的「和 Chrome 的對照」）。第 1 段之後命中的呼叫不分析，剩下的幾乎都在 TipTap（不命中的那 99%）：emoji 9.1 ms、script 3.5 ms、`analyze_with_char_rules` 自己 5.5 ms（grapheme 的斷詞器 inline 在裡面）、ICU 的斷行 1.1 ms。

做了三條「這段文字用不到表，就不查」的檢查，每條都是整段文字掃一次、只比範圍：

- **emoji**：文字裡沒有 U+231A 以上的字元、沒有 ZWJ、沒有 keycap 的記號（U+20E3）時，一定沒有 emoji 呈現的序列，不掃。讓一個序列變成 emoji 呈現的只有這些：預設 emoji 呈現的字元（最小的是 U+231A）、VS16、膚色的修飾字元、regional indicator、黑旗；另外兩個是 keycap 的記號和把兩個預設文字呈現的字元接起來的 ZWJ。原本是「全 ASCII 才不掃」，所以有一個彎引號的段落就逐字查五張屬性表。照 Blink 的 `MaybeEmojiPresentation`（它是每個字元問一次，這裡是整段問一次）。
- **script**：文字只有「留在 Latin 的 run 裡」的字元時整段是 Latin，不查表：U+0000 到 U+024F、U+2000 到 U+204E、U+20A0 到 U+20CF、U+2190 到 U+22FF。這些字元不是 Latin 就是 Common 或 Inherited，而且 script extensions（有的話）包含 Latin。General Punctuation 只收到 U+204E：後面有三個（U+204F、U+205A、U+205D）的 script extensions 只有別的 script。照 Blink 的 `ScriptRunIterator` 每個 script 一份的 bitset，這裡只做 Latin、而且寫成固定的範圍。
- **grapheme**：文字只有「自己就是一個 grapheme」的字元時不跑 ICU 的斷詞器：U+0000 到 U+02FF、U+2010 到 U+205E（`Grapheme_Cluster_Break` 是 `Other`、`Control`、`CR`、`LF`）。這時每個字元都是 grapheme 的開頭，只有接在 CR 後面的 LF 不是。會把這類字元併起來的規則都需要一個不在這裡的字元（組合標記、ZWJ、regional indicator、Hangul 的字母、prepend）。Blink 不事先算 grapheme，這一條不是照它做的。
- 另外，查 default ignorable 的表只對非 ASCII 的字元查。

每個範圍都由測試對 ICU 的資料驗證（Unicode 的資料改了、某個字元不再符合時測試會失敗，把它從範圍裡拿掉）；debug build 走快路徑時照樣跑一次慢的，結果不同就 assert。

沒有做的：

- **bidi** 已經有純 LTR 的快路徑，TipTap 上剩 0.2 ms。
- **斷行的機會** 剩 1.1 ms（查表的快路徑本來就有），沒有改成排到才算。
- **斷行器每次呼叫重建**（`LineSegmenter::new_auto`）：第 1 段之後命中的呼叫走不到，其他 19 個 suite 的分析合計只剩 0.8 ms，不值得動。

### 第 4 段：以字為單位 shaping 時每個字的固定成本

第 2 段讓 TipTap 走字詞快取之後，harfrust 只剩 4.4 ms，但每個字查快取、把 glyph 接到 run 上、組 cluster 的成本浮上來：`shape_words` 20.3 ms（第 3 段之後的取樣），比它省下的 shaping 還多。逐行看取樣之後改的：

- **字詞快取的 key 只帶一個樣式號碼**。原本每個字帶一份「每個字元的樣式號碼」（查之前先填一個 `Vec`，雜湊和比對都跟著字的長度走，存的時候再配置一份）；一個字一定在同一個樣式裡（segment 在樣式換的地方就斷了），所以一個號碼就夠。
- **空白旁邊的 glyph 集合改成一個 glyph 一個 bit**。每接一個字要問「前一個字的最後一個 glyph 會不會和空白一起動」「這個字的第一個 glyph 呢」，原本是在排序過的陣列上二分搜尋（Liberation Sans 有上百個），現在是讀一個 bit。一個字型最多 65536 個 glyph，四個集合合計最多 32 KB，只留到最後一個有的 glyph 為止。

### 第 5 段：找第一個可用字型

`FontContext::first_available_font`（CSS Fonts 的 first available font，行框的 strut 和每個行內 span 的 metrics 用它）在 20 個 suite 合計約 6 ms，其中一半以上在複製記憶體：每次呼叫都對 fontique 開一個 query，query 把經過的每個 family 的所有 face 複製一份才回答。原本以為它是 canvas 的文字在用，取樣的呼叫端看下來是 `layout` 的 `resolve_style_metrics`：每個行內 span 每次排版都問一次，同一個樣式問到的答案都一樣。

做法：`FontContext` 記住每組（family 的清單，屬性）找到的字型（找不到也記），字型集合變動（`generation`）時整個清掉，最多 1024 筆，滿了從頭來。Blink 的 `FontFallbackList` 也是這樣留住 primary font，font selector 的版本變了才重找。debug build 用了記住的答案時照樣跑一次 query 比對。

canvas 的文字（`measureText`）真正花時間的是算墨水的範圍：每次把每個 glyph 的外框讀出來一遍（19 個 suite 合計 3.6 ms）。那在 `raster`，不在這份裡，列在「之後的可能」。

整段 shaping 時每個 grapheme 選一次字型的成本也不在這份裡處理：TipTap 走字詞快取之後，選字型在 20 個 suite 合計只剩 4.0 ms（開始前 20.7）。

### 測試

- 每一段：`text` 和 `layout` 現有的測試、reftest 和 WPT 的相關目錄不變；debug build 的交叉檢查在測試裡全程開著。
- 第 1 段：快取命中時 analyzer 沒有被呼叫（計數）；會影響分析的每一個輸入不同時不命中（`AnalysisOptions` 的每個欄位、`char_line_breaks`）。
- 第 2 段：Liberation Sans（或一個有同樣構造的小測試字型）以字為單位 shaping 的結果和整段逐位相同，包含空白兩側會互動的那些 glyph。
- 第 3 段：有 emoji、keycap、旗幟、ZWJ 序列的文字照舊；混合 script、有 RTL 字元或 bidi 控制字元的文字照舊；每條快路徑有「該走而走了」和「不該走而沒走」兩邊的測試。
- 第 4 段：同一個字在不同樣式下各自快取；glyph 的集合和原本的陣列答案相同。
- 第 5 段：同一組 family 和屬性只查一次；字型集合變了之後重新查；不同的屬性、不同的清單各自記。
- 每一條跑 mutation test。
- 每段做完量一次 Speedometer（`--sample` 和 `--against`），數字記在 `progress.md`。

### 分階段

1. 快取命中時不做分析。
2. Liberation Sans 的 `space_reach`。
3. 分析每個字元的成本：emoji、script、grapheme。
4. 以字為單位 shaping 時每個字的固定成本。
5. 找第一個可用字型。

五段都在 2026-12-05 做完，每段的數字在 `progress.md`。

## 缺點

- 段落快取的 key 改成跟著分析的輸入：之後新增影響分析的輸入而忘了加進 key，會沿用錯的分析。原本的 key 比對分析的結果，沒有這個風險。用 debug build 的交叉檢查和測試守。
- 放寬 `space_reach` 是在「和整段逐位相同」的邊界上動，錯了是字距或 ligature 不對，肉眼不容易看出來。靠 debug build 的交叉檢查。
- 字詞快取用得上之後，長文件的記憶體多了：TipTap 的尖峰 466 → 503 MB。
- 分析的三條路各靠一組寫死的範圍：範圍太小只是比較慢，沒有測試會發現（`docs/test-gaps.md` 的「沒有計數守著的優化」）。
- 做完文字還是比 Chrome 多約 50 ms：剩下的在斷行、fragment、內容寬度和每個字元一定走一遍的分析，這份的做法（能沿用就不重算）碰不到。

## 理由和其他做法

- **照量到的大小依序做（這份 RFC）**：每一項都有取樣和計數的數字，前一段不依賴後一段。
- **加大段落快取或改成分代淘汰**：TipTap 走一遍文件就 26 萬 byte，正好在上限；加大能讓它命中，但記憶體跟著文件大小長，之前已經決定不這樣做。
- **照 Blink 在 block 上留住上一次的 shaping 結果**：對大文件最根本，但要改 box tree 留住行內內容的方式，範圍比這份大得多。列在「之後的可能」。
- **照 Blink 先用第一個字型 shaping、缺字才 fallback**：能拿掉逐字選字型，但 fallback 的順序和 emoji 的處理要重寫；第 2 段之後選字型只剩 4 ms，不值得（「已決定的事項」第 2 條）。
- **不做**：文字繼續佔差距的四成。

## 先例

- **Blink**（2026-12-05 讀 `inline_node.cc`、`ng_shape_cache.h`、`harfbuzz_shaper.cc` 的 `main`；標「沒核對」的是沒讀到原文的）：
  - `InlineNode::PrepareLayoutIfNeeded`：block 沒有被標成要重新收集（`NeedsCollectInlines`）就直接沿用上一次的 `InlineNodeData`，什麼都不做；要重新收集時把舊的資料拿出來，依序 `CollectInlines`、`SegmentText`、`ShapeText`。
  - `ReusingTextShaper`：舊的 item 方向和字型相同、沒套過間距、不是 `IsUnsafeToReuseShapeResult` 的，把 `ShapeResult` 的那一段 `CopyRange` 過來，只重新 shaping 中間的空隙。文字改了一小段時，`InlineNodeDataEditor` 比出相同的開頭和結尾，只換中間。
  - `NGShapeCache`：key 是文字、範圍、locale、feature、方向；只收 30 字以內的文字、最多 2048 筆，滿了不淘汰也不再收；有 fallback 字型或缺字的結果不收。
  - `HarfBuzzShaper::ShapeSegment`：整個 segment 先用第一個字型 shaping，`ExtractShapeResults` 找出 glyph 是 0 的 cluster，只把那些範圍排進去用 `FontFallbackIterator` 的下一個字型重做；shaping 之前不逐字查字型有沒有那個字。
  - 斷行的機會不事先算：`LineBreaker` 排到哪裡，`LazyLineBreakIterator` 才算到哪裡。
  - 分析（同一天讀 `harfbuzz_shaper.cc` 的 `Shape`、`run_segmenter.cc`、`symbols_iterator.cc`、`script_run_iterator.cc`、`inline_node.cc` 的 `SegmentText`、`text_break_iterator.cc`）：
    - 8-bit（Latin-1）的字串不切 segment：`HarfBuzzShaper::Shape` 直接當成一個 `USCRIPT_LATIN` 的 segment；`InlineNode::SegmentScriptRuns` 在文字是 8-bit（或 16-bit 但只多了物件的佔位字元）而且沒有 bidi 時也整段當成 Latin。文字和上一次相同時沿用上一次的 segment。
    - emoji：`SymbolsIterator::Consume` 對每個字元先問 `MaybeEmojiPresentation`，不可能是 emoji 的直接跳過，不進 Ragel 的掃描器。
    - script：`ScriptRunIterator` 每個字元查 `uscript_getScript`、`uscript_getScriptExtensions` 和括號的種類；目前的 script 確定之後有快路徑：每個 script 一份「這個字元可以留在同一個 run」的 bitset（算一次留著），用一個緊的迴圈往下走。
    - bidi：`is_bidi_enabled_` 沒有設時 `SegmentBidiRuns` 直接回傳。這個 flag 一開始怎麼設的沒讀到。
    - 斷行的機會不事先算：`LazyLineBreakIterator::NextBreakablePosition` 被問到才往下找，兩個字元都在快表的範圍內（到 U+00FF 以內，確切的範圍沒讀到）時查表，其餘交給 ICU。
    - grapheme 的邊界沒有看到整段事先算的：`ShapeResult` 用 HarfBuzz 的 cluster，可以安全斷開的位置用到才算。
  - Chrome 自己的時間見 `details.md` 的「和 Chrome 的對照」：它的 HarfBuzz 和 machopo 的 harfrust 差不多，差在分析和選字型幾乎不花時間。
- **Gecko**：`gfxShapedWord` 以字為單位快取，machopo 的字詞快取照它，但放在選字型之前。
- **照做的**：分析和 shaping 的結果能沿用就不重算。**不照做的**：不把結果留在 block 上（不在範圍內）。

## 已決定的事項

2026-12-05（使用者確認）：

1. **範圍和順序**：四段，1 → 2 → 3 → 4：快取命中時不做分析；Liberation Sans 為什麼不能以字為單位；分析每個字元的成本；選字型。原本的草稿只有三段，分析只處理命中時的那一半和 emoji、script 兩條快路徑；和 Chrome 對照之後分析是差最多的一項（40 對不到 1 ms），所以整個放進來，選字型另成一段。canvas 的文字只收找第一個可用字型的複製（改動小）。不選把斷行、fragment、內容寬度也放進來：還沒查到多在哪裡，留給下一份。段落快取的上限、在 block 上留結果照舊不在範圍內。

2. **第 3 段之後調整範圍**（同一天，看過第 1 到 3 段之後的取樣）：目標是做完之後文字不比 Chrome 慢，做法不必和它一樣。
   - 加一段「以字為單位 shaping 時每個字的固定成本」（第 4 段）：第 2 段之後它是 TipTap 的文字裡最大的一項，原本的四段沒有它。
   - 選字型那一段縮成只做找第一個可用字型（第 5 段；確認時以為它是 canvas 的文字在用，實際上是每個行內 span 每次排版都問一次）。原本列的兩個做法（每個字型留一份「有沒有這個字元」的快取；照 Blink 先用第一個字型 shaping、缺字才 fallback）都不做：TipTap 走字詞快取之後選字型只剩 4 ms，後者還要重新對 fallback 的行為。
   - 斷行、fragment、內容寬度和 `InlineContent::new` 自己的配置在 `layout`，另開一份 RFC；在 block 上留住上一次的行內內容是再另外一份，要先量一次修改之後有多少 block 重建行內內容才知道值不值得。

3. **第 2 段的做法**（同一天，查到原因之後先照這個做了，回報之後確認）：附著標記的 lookup 和調整單一 glyph 的 lookup 帶 `IGNORE_BASE_GLYPHS` 時不判成 `Across`，理由見「第 2 段」。不選把 256 的上限放寬或改 GSUB 那一側：Liberation Sans 不是卡在那裡。不選不動、只靠後面兩段：字詞快取是 TipTap 上省得最多的一條路，而且這個判斷本來就比 harfrust 的行為保守。

## 待決定

沒有。

## 之後的可能

- 在 block 上留住上一次的行內內容和 shaping 結果，文字和字型沒變就沿用（Blink 的 `ReusingTextShaper`）：五段做完之後量過（`details.md` 的「重建行內內容的計數」），Speedometer 上幾乎沒有它能多沿用的（19 個 suite 合計 3% 的文字，TipTap 沒有），不值得為它改 box tree。
- 斷行和算內容寬度的次數：19 個 suite 斷行的文字是收集的 2.1 倍、算內容寬度的 1.8 倍（同一節）。為什麼幾乎每個行內內容都被問內容寬度、NewsSite 為什麼斷兩次以上，還沒查。
- 斷行、內容寬度、fragment、`InlineContent::new` 自己的配置和複製。
- canvas 的 `measureText` 算墨水範圍時每次把每個 glyph 的外框讀一遍（`raster::ink_bounds`）：照字型、大小和 glyph 留住每個 glyph 的範圍（Skia 的 strike 快取也留）。
- 以字為單位 shaping 時，字詞快取存的是 harfrust 的輸出，每次還要換算成 cluster 和 glyph；直接存換算好的可以再省，但併字重新 shaping 時要能退回去。

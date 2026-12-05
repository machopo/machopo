# RFC 0160：文字 shaping 外面每次重做的工作

- 開始日期：2026-12-05
- 狀態：📝 草稿
- 細節：`details.md`

## 摘要

Speedometer 上文字是和 Chrome 差最多的一類（每個 iteration 156 對 43 ms）。慢的不是 shaping 本身（harfrust 15 ms，Chrome 的 HarfBuzz 13 ms），是它外面的事：文字分析（40 對不到 1 ms）在段落的 shaping 快取命中時也先做完一次，而且每個字元的成本高；這台機器（Linux）預設的無襯線字型被判成「不能以字為單位 shaping」，字詞快取幾乎沒有作用；整段 shaping 時每個 grapheme 選一次字型（21 對不到 1 ms）。這份 RFC 分四段依序處理，每段做完量一次。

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
- 整段 shaping 時選字型的成本降下來。
- canvas 的文字找第一個可用字型時不複製字型的資料。

**不在範圍內**：

- 加大段落快取、或改它的淘汰方式。
- 斷行和 fragment（22 ms）、內容寬度（8 ms）、`InlineContent::new` 自己的配置和複製、canvas 的文字裡找字型以外的部分（讀字型的表、算 ink bounds）：各自是另一塊，這份做完再看剩多少。
- 一次修改之後有多少 block 重建行內內容（Blink 的 `ReusingTextShaper` 對沒變的 item 沿用上一次的結果）：要改 box tree 怎麼留住行內內容，範圍大，另外開。
- harfrust 本身。

要解決的 `docs/limitations.md` 裡的限制：無。

## 設計概要

對網頁沒有看得見的改變：shaping 的結果要和現在逐位相同。

對之後改文字的人：

- 段落快取的 key 不再包含分析的結果，改成包含決定分析的輸入（文字、分析的選項、每個字元的斷行規則）。分析的結果跟著快取的 `ShapedText` 存。新增會影響分析的輸入時，要加進 key。
- `space_reach` 能判成 `Beside` 的字型變多；debug build 照舊拿字詞 shaping 的結果和整段的比對。

## 詳細設計

分四段，每段的做法在開始前確認。

### 第 1 段：快取命中時不做分析

- `CacheKey` 改成用輸入算：文字、`AnalysisOptions`、`char_line_breaks`、scale、out-of-flow 的位置、樣式的 run。命中就直接回傳，不呼叫 analyzer；不命中才分析、shaping、存進去。
- 樣式的 run 用樣式的號碼比，不比整個 `RunStyle`：同一次呼叫裡 `char_style_indices` 相同的字元樣式一定相同，不同號碼的樣式先各自轉成 `RunStyle` 比一次（樣式的數量，不是字元的數量）。
- debug build 的交叉檢查照舊（命中時重新 shaping 一次比對），多比一次分析的結果。

### 第 2 段：Liberation Sans 為什麼是 `Across`

- 先查原因（`space.rs` 回 `Across` 的地方有六處：AAT 的表、讀不了的表、GSUB 或 GPOS 的規則伸得比旁邊一個 glyph 遠、空白旁邊會互動的 glyph 超過 256 個）。
- 照原因決定怎麼做：如果是 256 的上限或某一種沒有細看的 lookup，放寬到結果仍然和整段逐位相同的範圍；如果字型的規則真的伸得遠，就不動，改靠第 3、4 段。
- 這一段的做法要等原因查出來才能定，到時候另外確認。

### 第 3 段：分析每個字元的成本

分析是和 Chrome 差最多的一項（`details.md` 的「和 Chrome 的對照」）。Chrome 不事先算的，這裡看能不能也不算，或對用不到的文字跳過：

- **emoji 的掃描**：先用一次便宜的檢查排除不可能是 emoji 的字元（emoji 相關的字元除了 `#`、`*`、數字和 ©、® 之外都在 U+203C 以上，而且集中在幾個區段），整段都排除時不查屬性表。
- **script 的解析**：全部是 Latin 和 Common 的文字走短路。
- **bidi**：沒有 RTL 字元、沒有 bidi 控制字元、基礎方向是 LTR 時不做。
- **斷行的機會**：現在整段先算完。先查 ICU 那一段的時間是什麼（一個 frame 掛在東南亞文字的斷詞上，是不是每次呼叫都在準備它），再決定要不要改成排到才算（Blink 的 `LazyLineBreakIterator`）：那要改 `layout` 斷行和內容寬度讀斷行機會的方式，比前三項大。
- 做法在這一段開始前另外確認。

### 第 4 段：選字型

- 整段 shaping 時每個 grapheme 呼叫一次 `FontSelector::select`，裡面逐字查 charmap。做法待定（「待決定」第 1 條）。
- canvas 的文字找第一個可用字型（`FontContext::first_available_font`）有 3.3 ms 在複製記憶體：改成不複製。

### 測試

- 每一段：`text` 和 `layout` 現有的測試、reftest 和 WPT 的相關目錄不變；debug build 的交叉檢查在測試裡全程開著。
- 第 1 段：快取命中時 analyzer 沒有被呼叫（計數）；會影響分析的每一個輸入不同時不命中（`AnalysisOptions` 的每個欄位、`char_line_breaks`）。
- 第 2 段：Liberation Sans（或一個有同樣構造的小測試字型）以字為單位 shaping 的結果和整段逐位相同，包含空白兩側會互動的那些 glyph。
- 第 3 段：有 emoji、keycap、旗幟、ZWJ 序列的文字照舊；混合 script、有 RTL 字元或 bidi 控制字元的文字照舊；每條快路徑有「該走而走了」和「不該走而沒走」兩邊的測試。
- 第 4 段：選字型的結果在混合字型的文字上不變；canvas 的文字量到的寬度不變。
- 每一條跑 mutation test。
- 每段做完量一次 Speedometer（`--sample` 和 `--against`），數字記在 `progress.md`。

### 分階段

1. 快取命中時不做分析。
2. Liberation Sans 的 `space_reach`：先查原因，再決定。
3. 分析每個字元的成本：emoji、script、bidi、斷行的機會。
4. 選字型，和 canvas 的文字找第一個可用字型。

第 2 段的調查可以先做，不影響第 1 段。

## 缺點

- 段落快取的 key 改成跟著分析的輸入：之後新增影響分析的輸入而忘了加進 key，會沿用錯的分析。現在的 key 比對分析的結果，沒有這個風險。用 debug build 的交叉檢查和測試守。
- 放寬 `space_reach` 是在「和整段逐位相同」的邊界上動，錯了是字距或 ligature 不對，肉眼不容易看出來。靠 debug build 的交叉檢查。
- 效果是估的：字詞快取在 Linux 上救不救得回來，要到第 2 段才知道。

## 理由和其他做法

- **照量到的大小依序做（這份 RFC）**：每一項都有取樣和計數的數字，前一段不依賴後一段。
- **加大段落快取或改成分代淘汰**：TipTap 走一遍文件就 26 萬 byte，正好在上限；加大能讓它命中，但記憶體跟著文件大小長，之前已經決定不這樣做。
- **照 Blink 在 block 上留住上一次的 shaping 結果**：對大文件最根本，但要改 box tree 留住行內內容的方式，範圍比這份大得多。列在「之後的可能」。
- **照 Blink 先用第一個字型 shaping、缺字才 fallback**：能拿掉逐字選字型，但 fallback 的順序和 emoji 的處理要重寫，是「待決定」第 1 條的選項之一。
- **不做**：文字繼續佔差距的四成。

## 先例

- **Blink**（2026-12-05 讀 `inline_node.cc`、`ng_shape_cache.h`、`harfbuzz_shaper.cc` 的 `main`；標「沒核對」的是沒讀到原文的）：
  - `InlineNode::PrepareLayoutIfNeeded`：block 沒有被標成要重新收集（`NeedsCollectInlines`）就直接沿用上一次的 `InlineNodeData`，什麼都不做；要重新收集時把舊的資料拿出來，依序 `CollectInlines`、`SegmentText`、`ShapeText`。
  - `ReusingTextShaper`：舊的 item 方向和字型相同、沒套過間距、不是 `IsUnsafeToReuseShapeResult` 的，把 `ShapeResult` 的那一段 `CopyRange` 過來，只重新 shaping 中間的空隙。文字改了一小段時，`InlineNodeDataEditor` 比出相同的開頭和結尾，只換中間。
  - `NGShapeCache`：key 是文字、範圍、locale、feature、方向；只收 30 字以內的文字、最多 2048 筆，滿了不淘汰也不再收；有 fallback 字型或缺字的結果不收。
  - `HarfBuzzShaper::ShapeSegment`：整個 segment 先用第一個字型 shaping，`ExtractShapeResults` 找出 glyph 是 0 的 cluster，只把那些範圍排進去用 `FontFallbackIterator` 的下一個字型重做；shaping 之前不逐字查字型有沒有那個字。
  - 斷行的機會不事先算：`LineBreaker` 排到哪裡，`LazyLineBreakIterator` 才算到哪裡。
  - 沒核對：8-bit（Latin-1）的字串不經過 `RunSegmenter`，整段當成一個 Latin 的 segment；`SegmentText` 的結果留在 `InlineNodeData`。
  - Chrome 自己的時間見 `details.md` 的「和 Chrome 的對照」：它的 HarfBuzz 和 machopo 的 harfrust 差不多，差在分析和選字型幾乎不花時間。
- **Gecko**：`gfxShapedWord` 以字為單位快取，machopo 的字詞快取照它，但放在選字型之前。
- **照做的**：分析和 shaping 的結果能沿用就不重算。**不照做的**：不把結果留在 block 上（不在範圍內）。

## 已決定的事項

2026-12-05（使用者確認）：

1. **範圍和順序**：四段，1 → 2 → 3 → 4：快取命中時不做分析；Liberation Sans 為什麼不能以字為單位；分析每個字元的成本；選字型。原本的草稿只有三段，分析只處理命中時的那一半和 emoji、script 兩條快路徑；和 Chrome 對照之後分析是差最多的一項（40 對不到 1 ms），所以整個放進來，選字型另成一段。canvas 的文字只收找第一個可用字型的複製（改動小）。不選把斷行、fragment、內容寬度也放進來：還沒查到多在哪裡，留給下一份。段落快取的上限、在 block 上留結果照舊不在範圍內。

## 待決定

2026-12-05 的看法：

1. **第 4 段選字型怎麼省**（到第 4 段開始前再定，先列出來）：
   - A. 每個字型留一份「這些字元有沒有」的快取（ASCII 用 bitmap，其他用小的表），`select` 的邏輯不變。改動小，結果一定相同。看法：先做這個，量完不夠再換。
   - B. 照 Blink 先用第一個字型 shaping，缺字的範圍才 fallback。省得最多（選字型的 21 ms 幾乎全拿掉），但 fallback 的行為要重新對 Chrome，風險高。
2. **第 2 段**：原因查出來之後再列選項。
3. **第 3 段斷行的機會要不要改成排到才算**：先查 ICU 那一段的時間是什麼，到第 3 段開始前列選項。

## 之後的可能

- 在 block 上留住上一次的行內內容和 shaping 結果，文字和字型沒變就沿用（Blink 的 `ReusingTextShaper`）。
- 斷行、內容寬度、fragment、`InlineContent::new` 自己的配置和複製、canvas 的文字裡讀字型的表和算 ink bounds。

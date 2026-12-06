# RFC 0164 的細節：現在的結構，和 Blink 怎麼分

`README.md` 的「動機」引用的數字和對照。兩邊都是 2026-12-06 讀的：machopo 是 `main` 的 `5ade0795`，Chromium 是 GitHub mirror 的 `main`（碰到 `core/layout/inline/` 的最新 commit 是 `0ed5d43c`，2026-12-04）。

## 現在的結構

### 檔案

文字相關的程式約 21600 行（`text` 的 `src/` 和 `layout` 的 `text.rs`、`inline.rs`，含檔案裡的單元測試）。最大的：

| 檔案 | 行 | 放什麼 |
| --- | ---: | --- |
| `layout` 的 `text.rs` | 5120 | 準備（`InlineContent::new`）、收集文字和空白的收合、bidi 控制字元、text node 的位置（`TextSource`）、行的 fragment（`fragments_sharing`）、截斷、字型 metrics、文字的轉換 |
| `layout` 的 `inline.rs` | 4491 | 斷行（`try_line_by`）、內容寬度（`content_widths_by`）、建行（`materialize_line`）、行的 metrics、樣式的範圍 |
| `text` 的 `shape/mod.rs` | 2120 | shaping 的輸入和結果的型別、`ShapeContext`、分段、字詞那條路、`GlyphSpan` |
| `text` 的 `shape/read.rs` | 1466 | 讀 shaping 的結果：`ClusterPosition`、`Cluster`、`Clusters`、`stretch`、`plain`、`plain_clusters` |
| `text` 的 `analysis/mod.rs` | 1274 | 分析的結果和一趟分析完的路 |
| `text` 的 `shape/space.rs` | 1145 | 空白旁邊的 glyph 會不會受影響（字詞快取的前提） |
| `text` 的 `shape/record.rs` | 878 | 一筆 glyph 紀錄和 run 怎麼切 |
| `text` 的 `shape/positions.rs` | 673 | 位置表、`plain_stretch`、`plain_advance` |

### 最長的函式

| 函式 | 行 | 做什麼 |
| --- | ---: | --- |
| `InlineLayout::try_line_by` | 685 | 排一行（Blink 的 `LineBreaker::NextLine`） |
| `InlineContent::new` | 490 | 準備：收集、樣式、tab stop、soft hyphen 的 glyph、字型、shaping、把 run 和 tag 併成 item |
| `InlineLayout::content_widths_by` | 330 | min-content 和 max-content 寬度 |
| `InlineContent::fragments_sharing` | 308 | 一行的 fragment |
| `InlineLayout::materialize_line` | 226 | 斷好的行排成視覺順序、算每片的位置 |

`try_line_by` 的結構：一個照 item 種類分的 `match`（float、out-of-flow、open tag、close tag、atomic、text），text 那一支裡一個照 cluster 走的迴圈，迴圈開頭先試「一段一次拿」。open tag、close tag、atomic、逐個 cluster、一段一次拿各有一份「放不下 → `prev_boundary` → `emergency_boundary` → 溢出」，每份呼叫 `finalize_from_boundary`（8 個參數）兩次。

`content_widths_by` 自己帶一份同樣的狀態（`prev_wrap`、`prev_was_break_space`、`glue_next`、`soft_hyphen`、`line_has_content`），照同樣的 item 種類走一遍。

### 誰讀 shaping 的結果

`text` 以外用到讀的問法的地方（`rg` 的次數）：`layout` 的 `inline.rs` 136、`text.rs` 70、`fragment.rs` 8、`svg_text.rs` 8、`canvas_text.rs` 5、`paint` 的 `lib.rs` 7，其餘各 1。

一段文字一次讀的入口：

| 入口 | `layout` 的呼叫點 | `text` 的測試裡 |
| --- | ---: | ---: |
| `ShapedText::stretch` | 2（`materialize_line`） | 14 |
| `Clusters::plain` | 1（`content_widths_by`） | 5 |
| `Clusters::plain_advance` | 2（`content_widths_by`） | 18 |
| `Clusters::plain_stretch` | 1（`try_line_by`） | 10 |
| `ShapedText::plain_clusters` | 0 | 7 |

另外 `text` 裡面有 `plain_stretch_walked`（`plain_stretch` 逐個走的那一半，也是 debug build 比對的另一邊）和 `advance_between`（位置表相減，`plain_advance` 和 `stretch` 的一條路用）。

`GlyphSpan`（`shape/mod.rs`）是另一組讀法：一片文字的 glyph 和 cluster，給 fragment、paint、canvas、SVG、UI 的單行文字用；這份不動它。

### 一段文字什麼時候一次讀

三層條件，全部成立才走位置表：

1. `layout`（`try_line_by`）：`plain`（debug 的另一邊關掉它）、不是剛讓上一段停下來的那個 cluster、run 沒有 letter／word spacing、這個樣式會換行、前一個 cluster 的樣式會換行、沒有黏著下一個、前面沒有留著 soft hyphen。
2. `text`（`Positions::of`，每個 run 算一次）：不是 inline object 的 run、有 glyph、緊接在前一個 run 後面（紀錄和文字都是）、每筆紀錄都是 glyph（沒有「沒有 glyph」的 cluster）、寬度都不是負的也都是數字、這段 byte `none_on_its_own`。
3. `text`（`plain_stretch` 裡）：一段可以跨到後面的 run，只要後面的也是簡單的、而且在 `layout` 給的 byte 範圍裡（同一個樣式到哪）。

`layout` 另外用 `text_items_end`（每個文字 item 一格）記「從這個 item 起、同一個樣式的文字 item 到哪一個」，讓一段跨過字型換了但樣式沒換的地方。

### 位置

`ClusterPosition` 是一個 `u64`：低 32 bit 是 byte 位移，再 16 bit 是第幾個 run，最高 16 bit 是 run 裡第幾筆紀錄。`PartialEq`、`Ord`、`Hash` 只看 byte。從位置找到 cluster（`place_of`）先驗證提示，不對才找 run、在它的紀錄裡二分；debug build 每次都和不看提示的搜尋比對。

### 樣式

- `layout` 斷行時：`TextStyles`，byte 的範圍和樣式的索引；`StyleCursor` 記著上一次問到的範圍，多數 cluster 只比一次頭尾。
- 交給 shaping：`ShapeInput::styles`（樣式的表）加 `char_style_indices`（每個字元一個索引；空的表示全部是第一個樣式）。

## Blink 怎麼分

路徑相對於 `third_party/blink/renderer/`。除了註明的，都是在原始碼裡讀到的。

### 階段和交接的型別

`core/layout/inline/README.md` 的表：

| 階段 | 輸入 | 輸出 |
| --- | --- | --- |
| Pre-layout | LayoutObject | `InlineItem` |
| Line breaking | `InlineItem` | `InlineItemResult` |
| Line box construction | `InlineItemResult` | `LogicalLineItem` |
| Generate fragments | `LogicalLineItem` | `FragmentItem` |

- **準備**：`InlineNode::PrepareLayout` 依序 `CollectInlines`（`InlineItemsBuilder`：文字和 item 的列表、空白的收合、控制字元切成自己的 item、bidi 控制字元；不知道字型和寬度）、`SegmentText`、`ShapeTextIncludingFirstLine`。
- **斷行**：`LineBreaker` 量每個 item、決定一行收哪些，只知道邏輯順序上的位置，不知道 block 方向、baseline、bidi 重排、fragment。`InlineItemResult` 的註解：「LineBreaker produces, and InlineLayoutAlgorithm consumes」。`ShapingLineBreaker`（在 `platform/fonts/shaping/`）在一個 `ShapeResult` 裡找斷點，不知道 `InlineItem`。
- **建行**：`InlineLayoutAlgorithm`、`LogicalLineBuilder`（bidi 重排）、`InlineBoxState`（inline box 的 metrics 和 vertical-align）。
- **fragment**：`FragmentItemsBuilder`、`FragmentItem`。

檔案的大小：`line_breaker.cc` 4980 行、`shape_result.cc` 2956、`inline_node.cc` 2482、`inline_layout_algorithm.cc` 1900、`inline_items_builder.cc` 1858、`inline_box_state.cc` 1590、`shaping_line_breaker.cc` 730、`shape_result_view.cc` 809。檔案的粒度不比我們細；`LineBreaker::BreakLine` 的主迴圈照 `item.Type()` 分給各個 `Handle…`。

### 斷行怎麼讀 `ShapeResult`

主要的入口一個：`LineBreaker::BreakText` 呼叫 `ShapingLineBreaker::ShapeLine(start, available_space, &result)`，拿回一個 `ShapeResultView` 和斷在哪。

item 裡面的位置都落在同一份資料：`ShapeResult::character_position_`，每個字元一筆（`x_position` 加 `is_cluster_base`、`safe_to_break_before`、`has_auto_spacing_after` 三個 bit），`EnsurePositionData()` 用到才建。問法只有：位移 → 位置（`CachedPositionForOffset`）、位置 → 位移（`CachedOffsetForPosition`，二分）、前後一個可以安全斷開的地方、兩個位移之間的寬度（`CachedWidth`，兩次位移 → 位置相減；只有 min-content 用）。沒有一次讀出一段 cluster 的 API。

「整個放得下」在 `ShapeLine` 開頭，建位置表之前，四個條件：

```
start == range_start
&& available_space >= result_->SnappedWidth()
&& !(IsStartOfWrappedLine(start) && ShouldTrimStartOfWrappedLine(text_spacing_trim_))
&& result_->IsStartSafeToBreak()
```

不換行的樣式（`!auto_wrap_`）在 `HandleText` 直接收整個 item，寬度是 `SnappedWidth()`。

沒有「簡單的文字」切換讀法。最接近的三樣都只在一個地方決定、不改斷行的讀法：`InlineNode::SegmentScriptRuns` 對 8-bit 或沒有特殊字元又沒有 bidi 的文字不跑 `RunSegmenter`；等寬而且一對一的文字位置表壓成一筆（`IsPositionDataCompacted`，每個 `Cached…` 自己分支）；`IsNGShapeCacheAllowed` 只決定用不用 shape cache。

### 要自己處理的字元

`InlineItemsBuilder` 的 `IsControlItemCharacter`（LF、tab、ZWNJ、CR、FF）的註解：「Characters needing a separate control item than other text items. It makes the line breaker easier to handle.」

| 字元 | 怎麼表示 |
| --- | --- |
| 保留的換行、`<br>` | 自己的 `kControl` item，長度 1 |
| 保留空白時的 tab | 連續的 tab 一個 `kControl` item；寬度斷行時照當時的位置算（`CreateForTabulationCharacters`），再交給同一個 `HandleText` |
| 收合時的 tab、換行 | 收成一個空白，留在 `kText` |
| `<wbr>` | 自己的 `kControl`，文字是 U+200B |
| soft hyphen、字面的 U+200B | 留在 `kText` |
| CSS 產生的 bidi 控制字元 | 自己的 `kBidiControl` |
| atomic inline | `kAtomicInline`，長度 1，文字是 U+FFFC |
| float、out-of-flow、open／close tag | 長度 0 的 item |

所以文字的 item 裡 `LineBreaker` 不必逐字元看 tab、換行、U+FFFC；看的只有可以斷的空白、斷點前是不是 soft hyphen，其餘交給斷行的 iterator。

樣式也不是每個 item 重設：`SetCurrentStyle` 在 `HandleOpenTag`／`HandleCloseTag` 呼叫，把會不會換行、spacing、斷行的規則設成 `LineBreaker` 的狀態。

### 內容寬度

`InlineNode::ComputeMinMaxSizes` 用同一個 `LineBreaker`，`LineBreakerMode` 是 `kContent`／`kMinContent`／`kMaxContent`。

- min：`kMinContent` 跑 `NextLine`，取各行寬度的最大值。`HandleTextForFastMinContent` 對一個文字 item 在每個斷行機會之間量 `CachedWidth`；不適用（負的 `text-indent` 等）就回 `false` 走一般的路。
- max：預設不跑第二趟，在 min 那一趟用每個文字 item **整個的** `SnappedWidth()` 加起來（`MaxSizeFromMinSize`；註解：「For max size, use the original text widths from InlineItem instead」）；`box-decoration-break: clone` 或 ruby 時才用 `kMaxContent` 再跑一次。

### 位置和寬度的型別

- 位置是 `wtf_size_t`，`text_content` 的 code unit 位移；要 item 時是 `InlineItemTextIndex { item_index, text_offset }`。位置不帶提示。
- glyph 的寬度是 `TextRunLayoutUnit`（16 bit 小數的定點數），累計用 `InlineLayoutUnit`（64 bit）；run 和整個結果的 `width_` 是 `float`；位置表的 `x_position` 和 `LineBreaker` 裡的位置是 `LayoutUnit`（6 bit 小數）。

### item、樣式和字型

- 每個 `kText` item 剛好一個 `ComputedStyle`（`InlineItem::Style()` 從它的 `LayoutObject` 拿）；沒有每個字元的樣式索引。item 在 bidi level 的邊界切開，不照 script 切（script 的分段另外存，一個 item 裡可以有幾段）。
- `InlineNode::ShapeText` 把字型、方向相同的相鄰 item 併成一段 shaping 一次（跨元素的 ligature 和 kerning），再用 `ShapeResult::CopyRanges` 分給各個 item。
- 一個 item 在一行上是一個 `InlineItemResult`、一片 `FragmentItem`，帶一個 `ShapeResultView`；字型 fallback 的幾個 run 是 view 裡的幾個 `RunInfoPart`，不複製 glyph。

### `platform` 和 `layout` 的邊界

`layout` 只用 `ShapeResult`／`ShapeResultView` 公開的方法；run 和 glyph 的資料對它不可見。`core/layout/inline/` 裡逐個 glyph 走的只有 SVG 文字的 `SplitTextIntoSegments`（經過 `ForEachGlyph` 的 callback）。改 glyph 資料的（justify、autospace、spacing）都是 `platform` 的方法。

### Blink 自己沒解決的

- `ShapeResult` 的 API 有的吃絕對的位移、有的吃相對於 `StartIndex()` 的。
- `ShapeResultView` 幾乎沒有查位置的 API，layout 之後的游標、hit test、截斷每次先 `CreateShapeResult()` 建一個 `ShapeResult`。
- `core/layout/inline/README.md` 寫著 `InlineItemResult` 和 `LogicalLineItem` 想合併，還沒做。
- 行尾保留的空白另成一個 `InlineItemResult`，程式裡的 TODO 問能不能改最後一個就好。

## 兩邊的對照

| | machopo | Blink |
| --- | --- | --- |
| 文字的 item | 一個字型的 run | 一個 `LayoutText` 的一段，一個樣式；幾個字型在裡面 |
| 樣式 | byte 的範圍另一張表，每個 cluster 問 | 跟著 item；會不會換行等在 tag 的邊界設成斷行的狀態 |
| tab、強制換行 | 文字 run 裡的 cluster | 自己的 item |
| spacing | 讀的時候加 | shaping 完加進結果 |
| item 裡的位置 | 位置表（簡單的 run）或逐個 cluster | 位置表，一種 |
| 整個放得下 | 位置表上找 | 整個的寬度比一次，不建表 |
| max-content | 每一段查位置表 | 每個 item 整個的寬度相加 |
| min-content 和斷行 | 兩個函式各一份狀態機 | 一個 `LineBreaker` 加 mode |
| 位置 | byte 位移加提示，包在一個 `u64` | 單純的整數 |
| 一行裡的一片文字 | 每個字型的 run 一片 | 每個 item 一片 |
| 行的頭尾 | 不重新 shaping | 不能安全斷開的地方重新 shaping |

## 參考資料

- Chromium：`core/layout/inline/README.md`、`line_breaker.cc`、`inline_node.cc`、`inline_items_builder.cc`、`inline_item.h`、`inline_item_result.h`、`platform/fonts/shaping/shaping_line_breaker.cc`、`shape_result.h`、`shape_result_view.h`、`ng_shape_cache.h`、`platform/geometry/layout_unit.h`。
- machopo：上面各表列的檔案；[RFC 0161 的細節](../0161-inline-content-prepare/details.md)裡兩邊資料形狀的對照。

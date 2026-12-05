# RFC 0161 的細節：行內內容的準備

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 實測

2026-12-05，Linux x86_64（AMD），machopo `97092ae4`（`perf` profile），Chrome for Testing 152.0.7977.82。取樣是上一份 RFC 做完時的那一次（`bench.py speedometer --sample`，兩個瀏覽器各一次），每個 suite 的樣本照它沒取樣時的時間換算成每個 iteration 的 ms。

### 照階段分

每個樣本算給它的 stack 上最外面的那一個階段。machopo 的三個階段是 `InlineContent::new`（連同 `resolve_style_metrics`）、`InlineContent::content_widths`、`InlineContent::break_lines` 和 `fragments`；Chrome 的是 `InlineNode` 底下不屬於另外兩項的（收集、切段、shaping）、`InlineNode::ComputeMinMaxSizes`、`InlineLayoutAlgorithm::Layout`。canvas 的文字不在裡面。

| 每個 iteration，ms | machopo：Editor-TipTap | Chrome：Editor-TipTap | machopo：其他 19 個 | Chrome：其他 19 個 |
| --- | --- | --- | --- | --- |
| 準備（收集、分析、shaping） | 35.4 | 12.2 | 19.0 | 10.1 |
| 最小和最大內容寬度 | 4.7 | 3.3 | 2.8 | 1.1 |
| 排成行（斷行、建行、fragment） | 10.0 | 4.5 | 12.8 | 14.0 |
| 其他（`layout::text`、`layout::inline`） | 0.4 | | 2.3 | |
| 合計 | 50.5 | 20.0 | 37.0 | 25.2 |

差的 42 ms 裡，準備佔 32 ms（TipTap 23、其他 9）；排成行只在 TipTap 上比 Chrome 多（5.5 ms），其他 19 個 suite 合計比 Chrome 少；內容寬度多 3 ms。

Chrome 在 TipTap 的準備 12.2 ms 裡，stack 上有 `hb_shape` 的是 8.4 ms：它真的把每一段交給 HarfBuzz。machopo 的 35.4 ms 裡 harfrust 只有 0.5 ms：字幾乎都在字詞快取裡，時間花在把字拼回一段。

### 準備裡面

Editor-TipTap（35.4 ms；括號裡是自己的，不含底下的）：

| | ms |
| --- | --- |
| `InlineContent::new` | 35.4（3.8） |
| 　`ShapeContext::shape_with_line_breaks` | 27.1（2.1） |
| 　　`shape_words` | 18.1（7.5） |
| 　　　`WordRuns::flush`（`push_run`、`process_shaped_clusters`） | 5.6（2.2；`process_shaped_clusters` 3.1） |
| 　　　`WordRuns::push` | 3.4 |
| 　　　shaping 沒看過的字（harfrust 0.5） | 0.9 |
| 　　`Analyzer::analyze_with_char_rules` | 5.7（3.7） |
| 　　比對快取的 key（`memcmp`） | 0.5 |
| 　每個 span 的樣式（closure） | 1.3 |
| 　`ServedFonts::prepare_text` | 1.2 |

其他 19 個 suite（18.9 ms）：

| | ms |
| --- | --- |
| `InlineContent::new` | 18.9（2.7） |
| 　`ShapeContext::shape_with_line_breaks` | 5.5（1.2；`shape_words` 2.5、分析 0.7、比對 `RunStyle` 0.5） |
| 　每個 span 的樣式（兩個 closure；`OwnedShapeStyle::from_css` 1.2） | 2.4 |
| 　`selected_font_metrics`（`FontRef::table_data` 1.1） | 1.4 |
| 　`ShapedText::run_metrics`（`scaled_metrics`；`table_data` 0.5） | 1.0 |
| 　`memcmp` | 0.8 |
| 　`substitute_fragment`（`shape_single` 0.5） | 0.8 |
| 　`FontContext::first_available_font` | 0.7 |
| 　`FontContext::resolve_families` | 0.5 |
| 　`Vec` 長大 | 0.5 |
| 　其餘各不到 0.35 | 2.6 |

### 誰問內容寬度、為什麼重斷行

同一天在 `compute_inline` 的 measure、`InlineContent::content_widths` 和 `break_lines` 加臨時的計數（量完拿掉），每一次記下文字的 byte 數、taffy 的要求（`RunMode`、軸、有沒有給寬度、可用空間）和 parent 的 `display`。20 個 suite 各 5 個 iteration；一個 suite 的事件不到 4000 次的沒印出來（6 個），每個 suite 只留最大的 40 列，所以是下限。

| 5 個 iteration 合計，KB | Editor-TipTap | 其他（印出來的 13 個） |
| --- | --- | --- |
| 內容寬度，算：只問大小（`ComputeSize`），在 block 裡 | 2440 | 75 |
| 內容寬度，算：只問大小，在 flex、grid 裡 | 1 | 842 |
| 內容寬度，算：真的排版（`PerformLayout`），在 block 裡 | 0 | 144 |
| 內容寬度，算：真的排版，在 flex、grid 裡 | 0 | 650 |
| 內容寬度，留著的答案 | 2381 | 1742 |
| 斷行，第一次：真的排版 | 2372 | 1181 |
| 斷行，第一次：只問大小（問寬度給定時的高度） | 0 | 438 |
| 斷行，再一次：寬度不一樣 | 0 | 396（NewsSite 的兩個 suite 392） |
| 斷行，再一次：旁邊的 float 不一樣 | 0 | 8 |
| 斷行，留著的結果（括號裡是做 fragment 時的） | 2197（2196） | 1522（1009） |

看得到的事：

1. **TipTap 的每一段都被問內容寬度，是 flex 要的**。頁面的 `body` 是 `display: flex`，它的 item（`#app`）的最小寬度是 `auto`，要 item 的 min-content 寬度，於是一路問到每一個段落（`ComputeSize`、水平、可用空間是 min-content）。Chrome 也算：它的取樣裡 `ComputeMinMaxSizes` 在 `FlexLayoutAlgorithm` 底下，3.3 ms。之後真的排版時 measure 再問一次，拿到留著的答案。
2. **真的排版時，measure 每次都問內容寬度**。taffy 的 leaf 在 `PerformLayout` 時不把已知的寬度傳給 measure，`compute_inline` 的 closure 只要可用空間是確定的就先算 `fit`（`min(max(room, min), max)`），不管這個 box 是不是由內容決定寬度。其他 suite 上有 794 KB 是在這裡第一次算的。算出來的寬度除了由內容決定寬度的 box 之外，只用在回報的內容寬度上（taffy 拿它算可捲動的溢出範圍）；拿掉要先確認溢出範圍不變。
3. **NewsSite 的重斷行是 flex 的 item 在兩個寬度各排一次**：`display: flow-root`、寬度不是 `auto` 的 item，先以一個寬度排（`PerformLayout`、兩軸），再以另一個寬度排（`PerformLayout`、垂直軸）。兩個 suite 合計 392 KB。taffy 的 flex 為什麼用兩個寬度還沒查。
4. 這三件事的上限都不大：內容寬度 machopo 合計 7.5 ms 對 Chrome 的 4.4 ms，排成行在其他 19 個 suite 上已經不比 Chrome 多。

### 關掉字詞那條路

同一天，把 `Words` 的 `enabled` 預設改成關（整段交給 harfrust；沒有 commit），`bench.py speedometer --browser machopo --iterations 10` 跑三次：開、關、開。

| ms | 開 | 關 | 開 | 關減去兩次開的平均 |
| --- | --- | --- | --- | --- |
| Editor-TipTap | 77.6 | 95.2 | 77.0 | +17.9 |
| 其他 19 個 suite 合計 | 787.4 | 781.2 | 779.9 | −2.5 |

其他 19 個 suite 每個的差都在 ±2 ms 以內，兩次「開」之間也差這麼多。

## 和 Chrome 的對照

讀過原始碼核對的（`length_utils.cc`、`block_node.cc`、`harfbuzz_shaper.cc` 和 `inline_node.cc` 的前半）：

- 一般的 block（`width: auto`、stretch）不算內容寬度：`ComputeInlineSizeForFragmentInternal` 把 `auto` 解成 `Length::Stretch()`，只用可用寬度和 margin；算內容寬度的 callback（`MinMaxSizesFunctionRef`）只在長度是 `min-content`、`max-content`、`fit-content` 這類由內容決定的時候才被呼叫。
- 內容寬度留在 box 上，`CanUseCachedIntrinsicInlineSizes` 在 `IntrinsicLogicalWidthsDirty()`、旁邊有 float、在 shrink-to-fit 的子樹裡或 padding 是百分比時不用留著的。
- shaping 以 item 為單位整個交給 HarfBuzz；item 在字型、方向、script 改變的地方，和有 padding、margin、border 的行內 box 的邊上斷開（`ShouldBreakShapingBeforeText`、`ShouldBreakShapingBeforeBox`）。
- 重新準備時能重用上一次的 `ShapeResult`（`ReusingTextShaper`、`CollectReusableShapeResults`）：方向和字型一樣、沒有套過 spacing 的 item；字型變了（例如變粗體）就重新 shaping。

沒讀到原文、還沒核對的：

- `InlineNode::ComputeMinMaxSizes` 怎麼算最小和最大（`LineBreaker` 跑一趟還是兩趟、建不建行）。
- `SegmentText` 對 8-bit 字串有沒有不切 script、bidi 的快路。
- `ShapeText` 什麼條件下查 shape cache（`allow_shape_cache_` 是怎麼決定的、長度的上限）。
- 文字一樣、只有樣式變了的時候，block 要不要重新收集（`NeedsCollectInlines` 由誰設）。
- `SimpleFontData` 是不是建的時候讀一次 `FontMetrics`、之後只拿；舊的以字為單位的 `CachingWordShaper` 現在還有沒有用。

## 參考資料

- Chromium：`third_party/blink/renderer/core/layout/inline/inline_node.cc`、`core/layout/length_utils.cc`、`core/layout/block_node.cc`、`platform/fonts/shaping/harfbuzz_shaper.cc`。

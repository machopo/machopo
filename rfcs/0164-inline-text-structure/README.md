# RFC 0164：行內文字的結構

- 開始日期：2026-12-06
- 狀態：✅ 已完成：2026-12-07
- 細節：`details.md`
- 進度：`progress.md`

## 摘要

[RFC 0161](../0161-inline-content-prepare/README.md) 把文字分析和 shaping 的結果換成 Blink 的形狀，Speedometer 上文字從 88 降到 63 ms（Chrome 45）。存法現在只有一種、對得上 Blink 的類別，但讀它的程式是幾輪疊出來的：同一個問題有幾套問法，斷行走哪條路由三個檔裡的條件一起決定，最大的幾個函式三百到七百行。

這份 RFC 先整理結構、再做整理之後才做得動的優化；結果和數字在 `progress.md`。整理的目標是三件事，都寫成可以檢查的：

1. **讀 shaping 的結果只有一套問法**：一段文字的寬度、行在哪裡放不下、可以斷在哪，都問同一張位置表；逐個 cluster 走只留給需要每個 cluster 的地方。
2. **斷行走哪條路在一個地方決定**，「簡單」只有一個定義。
3. **階段之間用具名的資料交接**（準備 → 斷行 → 建行 → fragment），每個階段的函式拆到讀得完的大小。

整理完之後的優化：文字的 item 從「一個字型的 run」改成「一段樣式」（Blink 的 `InlineItem`），一行裡同一個 item 的文字是一片 fragment；交給 shaping 的樣式從每個字元一格改成範圍；選字型改成先用第一個字型 shaping、缺 glyph 的才問別的字型（原本排的「長文走字詞快取」查過不成立，第 7 段）。做的途中量到行內排版的時間八成在準備內容，中間插了一段處理它（shaping 的段落快取分兩代、每份內容的固定成本、第一次 shaping）；最後把 `layout` 的兩個大檔案照階段分成 `inline/` 目錄。

## 動機

### 現在的結構哪裡不清楚

數字和出處在 `details.md` 的「現在的結構」。

1. **「一段的寬度」有三種算法**，「一段普通的 cluster 一次讀完」有四個入口：

   | 問法 | 誰在用 | 怎麼算 |
   | --- | --- | --- |
   | `ShapedText::stretch` | 建行（`materialize_line`，2 處） | 把範圍裡每個 glyph 的寬度加起來 |
   | `Clusters::plain` | min-content（`content_widths_by`，1 處） | 給每個 cluster 一個 callback |
   | `Clusters::plain_advance` | max-content（2 處） | 位置表相減 |
   | `Clusters::plain_stretch` | 斷行（1 處） | 位置表上找放不下的地方 |
   | `ShapedText::plain_clusters` | 沒有，只有測試 | `plain` 的前身 |

   每一輪加了新的，舊的沒有收掉。Blink 的斷行讀 `ShapeResult` 的位置只有一種：每個字元一筆的位置表（`character_position_`），問法是「位移 → 位置」「位置 → 位移」「前後一個可以安全斷開的地方」；沒有「一次讀出一段 cluster」的 API。

2. **「plain／simple」有四個意思**，斷行走哪條路要讀三個檔才知道：

   | 名字 | 在哪 | 意思 |
   | --- | --- | --- |
   | plain text | `text` 的 `analysis`（`plain_flags_of`） | 每個字元都在 Latin 到 Extended-B 和一般標點裡，一趟分析完 |
   | `none_on_its_own` | `text` 的 `analysis` | 這段 byte 裡沒有 tab、強制換行、soft hyphen、inline object |
   | simple run | `text` 的 `shape/positions.rs` | 每個 cluster 都有 glyph（一個 cluster 幾個 glyph 沒關係；有「沒有 glyph」的 cluster 就不算）、寬度不是負的、不是 inline object、`none_on_its_own`、緊接在前一個 run 後面 |
   | `layout` 的條件 | `layout` 的 `try_line_by` | 沒有 letter／word spacing、樣式會換行、前一個 cluster 的樣式會換行、沒有黏著下一個、前面沒有留著 soft hyphen、不是剛停下來的那個 cluster |

   Blink 的 `LineBreaker` 和 `ShapingLineBreaker` 裡沒有「簡單的文字」這種切換：tab、強制換行、atomic inline 在建 item 時就是各自的 item，文字的 item 裡沒有它們；spacing 在 shaping 完就加進 `ShapeResult` 裡；等寬文字的壓縮藏在位置表的存取函式後面，呼叫的人不知道。

3. **文字的 item 是「一個字型的 run」，樣式另外一張表**。`PreparedItem::Text { run_index, bidi_level }` 一個 shaped run 一個；樣式照 byte 存成範圍（`TextStyles`），斷行的迴圈裡每個 cluster 問一次（`StyleCursor`）。Blink 的 `InlineItem` 是一個 `LayoutText` 的一段，樣式剛好一個，字型 fallback 造成的幾個 run 都在它的 `ShapeResult` 裡面。我們這邊從這個差別長出來的：

   - 斷行讀一段時要跨過後面同樣式的幾個 item（`text_items_end`、`plain_stretch` 跨 run 的那一半程式）；
   - 一行裡每個字型的 run 各建一片 fragment（`hindi-line-layout` 比 Chrome 慢 1.75 倍的原因）；
   - 交給 shaping 的樣式是每個字元一格的索引（`ShapeInput::char_style_indices`），準備段落快取的 key 時逐個掃（Editor-TipTap 上約佔 `shape_with_line_breaks` 自身的兩成）。

4. **位置是包了提示的 `u64`**。`ClusterPosition` 是 byte 位移，上面 32 個 bit 塞著「第幾個 run、第幾筆紀錄」，比較和雜湊都特別寫成不看提示。Blink 的位置是單純的整數（要 item 時是兩個欄位的 `InlineItemTextIndex`），查找用的快取在 `ShapeResult` 那一側。提示是為「逐個 cluster 走、每次從位置找回紀錄」加的；斷行改讀位置表之後還需不需要，沒有重新量過。

5. **幾個函式太長，同一段處理重複**。`try_line_by` 685 行、`InlineContent::new` 490 行、`content_widths_by` 330 行、`fragments_sharing` 308 行、`materialize_line` 226 行。`try_line_by` 裡「放不下 → 退回上一個斷行機會 → 沒有就退回字中間 → 再沒有就溢出」的處理寫了五次（open tag、close tag、atomic、文字的兩條路）。`content_widths_by` 是 `try_line_by` 的狀態機再寫一份（同樣的 `prev_wrap`、`glue_next`、`soft_hyphen`、`prev_was_break_space`）；Blink 是同一個 `LineBreaker` 加一個 mode（`kContent`／`kMinContent`／`kMaxContent`）。

   檔案大本身不是問題：Blink 的 `line_breaker.cc` 也有 4980 行。差在它的每個 item 種類一個 `Handle…` 函式，階段之間交接的是具名的型別（`InlineItem` → `InlineItemResult`／`LineInfo` → `LogicalLineItem` → `FragmentItem`），每個型別的註解寫著誰產生、誰讀。

### 目標

- 上面的五項各自有一個檢查得出來的結果（「驗收」一節）。
- 整理的每一步不改網頁看得到的行為；量得出來的不變慢。
- 整理之後做三項優化（「分階段」的第 5 到 7 段），各自量。

### 不在範圍內

- **寬度改成定點數**（Blink 的 `TextRunLayoutUnit`）：`text`、`layout`、`paint` 的寬度型別都要動，範圍比這份其他部分加起來大；另一份 RFC。
- **taffy 的 flex 在兩個寬度各排一次 item**：是第三方 fork 的行為，和文字的結構無關。
- **shaping、字詞快取、段落快取的內部**（`shape/mod.rs` 的 `shape_words`、`WordRuns`）：RFC 0160、0161 剛整理過，這份只動它的輸入（樣式的範圍）。
- **canvas、SVG、UI 的單行文字**（`text` 的 `line.rs`）：它們用 `GlyphSpan` 讀，不經過斷行；除非第 1 段的問法改名牽連到，不動。
- 新的 CSS 功能。

## 設計概要

對之後改這部分程式的人，做完之後：

- 要知道一段文字多寬、一行在哪裡放不下：問 `text` 的一個入口，不必知道這段文字是不是「簡單的」。
- 要逐個 cluster 看：`Clusters` 的 iterator，一個入口。
- 一段文字會不會被一次讀完：`text` 裡一個函式回答，`layout` 不自己判斷文字的性質，只判斷樣式（會不會換行、有沒有黏著）。
- 斷行的程式讀起來是：每種 item 一個函式；「放不下時怎麼辦」寫在一個地方。
- 文字的 item 就是一段樣式：斷行的迴圈不查樣式，一行裡一個 item 一片 fragment。

網頁看不到差別；寬度在最後幾個 bit 上可能和現在不同（建行改問位置表的地方，和 RFC 0161 第 24、25 條接受的是同一種差）。

## 詳細設計

每一段做成的樣子，和原本的草稿不一樣的地方連同理由。每一段開始前才決定那一段的事，決定在「已決定的事項」。

### 第 1 段：讀的問法收成一套

做完之後 `text` 對外讀一段文字的入口，每個對應一個階段，寫進 `crates/text/README.md`：

| 入口 | 回答什麼 | 哪個階段用 |
| --- | --- | --- |
| `Clusters` 的 iterator | 一個一個完整的 cluster | 需要每個 cluster 的地方 |
| `plain_stretch` | 行的空間到哪裡用完、之前最後可以斷在哪 | 斷行 |
| `plain`、`plain_advance` | 一段普通的 cluster 各自的寬度和前面能不能斷；同一段照斷行的讀法合起來多寬 | 內容寬度（min-content、max-content） |
| `stretch` | 一個 run 裡同一個樣式的一片到哪、多寬、有沒有 glyph | 建行 |

做兩件事（「已決定的事項」第 3 條）：

1. **拿掉 `plain_clusters`** 和只測它的測試：沒有呼叫者。
2. **「一段多寬」在 `text` 裡一個內部函式**：能讀位置表就讀，不能（有 spacing、不是簡單的 run）才把 glyph 或 cluster 加起來。`stretch` 現在自己寫著這三條路的選擇，改成呼叫它；之後第 2 段放寬「能讀位置表」的條件時只改這一處。

原本的草稿寫得比這多，讀過程式之後改了：

- **`stretch` 留著**：它回答的是建行的問題（一片到哪裡、有沒有 glyph），不只是寬度；寬度它已經在能讀位置表時讀位置表。它照樣式切段的那一半在第 5 段之後不需要，到時候再看。
- **`plain` 留到第 4 段**：內容寬度如果改成同一個斷行的程式加 mode，`plain` 沒有人用；現在先把 min-content 換成另一個問法（Blink 的 `HandleTextForFastMinContent` 那樣在斷行機會之間問位置表），入口一樣多，第 4 段選了 A 又要拿掉。
- **`plain_advance` 也留到第 4 段**（2026-12-06 先定了「max-content 在 `plain` 走過 cluster 時用 `f64` 累計、拿掉 `plain_advance`」，動手前核對時撤回）。斷行每讀完一段就把行寬捨入成 `f32` 一次（`Span::line_to`：行到這一段之前的 `f32` 加上位置表上的差），逐個走的 run 是每個 cluster 捨入一次。max-content 要和斷行算出同一個數，就要在同樣的地方捨入：一段到哪裡，由樣式的範圍、哪些 run 是簡單的、哪個 cluster 要自己處理一起決定，而 `plain` 是一個 run 一個 run 走的，不知道一段會跨到下一個字型的 run。照 `plain` 的邊界捨入的話，一個字一個 run 的文字（字型 fallback 的阿拉伯文、印地文）每個 run 的邊界多捨入一次；很長的一行（一萬 px、上千個 run）累積起來的差和 `BREAK_TOLERANCE`（1/64 px）同一個量級，shrink-to-fit 的 box 最後一個字會掉到下一行。`plain_advance` 經過和斷行同一個 `Span`，是靠寫法保證相同的；要拿掉它，內容寬度得讀斷行讀的那一段，那是第 4 段的事。寬度是定點數的話沒有這個問題（「之後的可能」）。

### 第 2 段：走哪條路在一個地方決定

目標：一段文字要不要一段一段拿，每一層各一個地方決定；名字只留兩個，各有一句定義，寫在 `crates/text/README.md`。這一段不改任何算出來的數字，也不擴大位置表（「已決定的事項」第 5 條）。

做三件事：

1. **`layout` 的條件收成一個**（`StretchStart::takes_stretch`）：斷行和量內容寬度原本各寫一份六個條件（沒有 spacing、樣式會換行、前一個 cluster 的樣式會換行、沒有黏著前面的 tag、前面沒有留著 soft hyphen、不是剛讓上一段停下來的那個 cluster），改成兩邊填同一個有欄位名字的值、問同一個函式。兩邊對「黏著」的寫法不同（斷行讀 `state.glue_next`，量寬度讀「run 的第一個而且黏著」）是同一件事：斷行的旗標在讀完下一個 cluster 時才清掉，量寬度在 run 開頭就取出來。照原樣各自傳進去。
2. **名字**：「plain」（普通的）只指 cluster：一行不必另外處理的，也就是不是 tab、強制換行、soft hyphen、inline object。「simple」（簡單的）只指 run：能讀位置表的。分析那一趟快路原本也叫 plain text，改叫 Latin text（`latin_flags_of`；它的範圍是 Latin 到 Extended-B 和一般標點）；bidi 的 `is_simple_ltr` 改叫 `is_only_ltr`；`try_line_by`、`content_widths_by` 的參數 `plain`（這次要不要一段一段拿）改叫 `stretches`；`Positions::of` 裡的區域變數 `plain` 改叫 `is_simple`。
3. **`text` 裡的兩個定義已經各只有一處**，寫明就好：普通的 cluster 是 `Clusters::plain` 停下來的條件，簡單的 run 是 `Positions::of`。

**原本的草稿列了四項「可以從位置表拿掉的條件」，量過之後這一段都不做**（數字在 `progress.md` 的「第 2 段開始前：cluster 是怎麼被讀的（2026-12-06）」）：斷行已經有 96% 到 100% 的 cluster 從位置表讀，四項裡有 spacing 的、有「沒有 glyph」的 cluster 的、有 tab 的在量測的頁面上是 0 到幾百個，有強制換行的 run 佔 0.9%；擴表換不到時間。它們還值得做的理由是少一條路，放到本來就要改寫那塊程式的階段：

| 條件 | 現在為什麼逐個走 | Blink | 什麼時候處理 |
| --- | --- | --- | --- |
| 樣式不換行（斷行時 3% 的 cluster，剩下最多的） | 一段一段拿的那條寫成「找放不下的地方和最後能斷的地方」，沒有納入不必斷的文字 | 同一個斷行程式，不換行只是找不到斷行機會 | 第 4 段（4b 做了：整段當成放得下收進去，收完才看有沒有超出） |
| tab、強制換行 | 是文字 run 裡的 cluster，含有它們的 run 不簡單 | 各自的 `kControl` item，文字的 item 裡沒有 | 第 5 段（重切 item 時） |
| letter／word spacing | 讀的時候才加（`Cluster::spacing_delta`），位置表裡是沒加的寬度 | shaping 完加進 `ShapeResult`（`ApplySpacing`） | 第 5 段做完時看逐個走的還剩多少再決定 |
| 有「沒有 glyph」的 cluster 的 run（shaper 拿掉 glyph 的可忽略字元：ZWJ、ZWNJ、U+200B、variation selector） | 建表時保守排除；表存得下（寬度 0） | 位置表每個字元一筆，都在 | 同上 |
| 負的、不是數字的寬度 | 位置表要單調才能二分 | — | 留著，唯一「不能讀表」的情況 |

一個 cluster 幾個 glyph（ligature、組合字元、印地文的音節）現在就讀位置表（`Span` 的 `cluster_start`、`cluster_end`、`record_at`）；草稿原本寫成它們不算簡單，是讀錯了條件。

### 第 3 段：位置的提示和留下來的快路

`ClusterPosition` 的兩個提示（第幾個 run、run 裡第幾筆紀錄）、同一個 run 裡直接找頭尾、照 cluster 分組加寬度，是 RFC 0161 的 5a 到 5c 為「逐個 cluster 走」加的。這一段逐一數它們用了多少、關掉來量（數字在 `progress.md` 的「第 3 段：位置的提示用了多少（2026-12-06）」）：

| 快路 | 用了多少 | 關掉 | 結論 |
| --- | --- | --- | --- |
| 「第幾個 run」的提示（同一個 run 裡直接找頭尾靠它） | 一個字一個 run 的頁每頁 2.5 億次 | `ArabicLineLayout` 慢 39%、`hindi-line-layout` 慢 36%、`japanese-kokoro-insert` 慢 29% | 留 |
| 「第幾筆紀錄」的提示 | `line-layout` 2.73 億次 | `line-layout` 慢 20% | 留 |
| 照 cluster 分組加寬度（`advance_kept`） | 建行時不到 5% 的紀錄（表還沒建或 run 不簡單的） | 量不出差別 | 拿掉：一段多寬只有讀位置表和逐個 cluster 兩種 |

提示留在位置裡（「已決定的事項」第 6 條），這一段只做內部的整理：驗證提示的邏輯原本寫了兩份（`hinted` 和 `glyph_in`），收成一份。

**草稿原本寫「提示如果還要留，照 Blink 放在 shaped text 那一側，位置自己是單純的 byte 位移」，不這樣做**：對 `text` 以外的程式，位置已經是不透明的值（只能存、比較、交回去問），提示看不到，複雜度只在 `shape/read.rs`；搬到讀的那一側，斷行的狀態、break token、一行的每一片都要另外帶一個游標，是把一個地方的事散到 `layout` 的幾個結構。Blink 的位置能是單純的整數，是因為它的位置表每個字元一筆、從位移查是 O(1)；我們的表每筆 glyph 紀錄一筆，從 byte 找紀錄一定要搜尋或提示，搬位置不改變這件事。

### 第 4 段：斷行的程式

不改行為，只改寫法。分兩半（「已決定的事項」第 7 條），中間先查準備內容的時間。

**4a**：

- `try_line_by` 照 item 的種類拆成函式（Blink 的 `HandleText`、`HandleOpenTag`、`HandleCloseTag`、`HandleAtomicInline`、`HandleFloat`），一行試排的狀態是一個具名的值（Blink 的 `LineBreaker` 自己），行怎麼結束也是（在留下的地方、強制換行、item 用完）。
- 「放不下時退到哪」（最後一個斷行機會，沒有就最後一個字中間能斷的地方，都沒有就溢出）寫成一個函式，五處都呼叫它。

**準備內容的時間**（4a 之後）：`progress.md` 的「第 4 段開始前：行內排版的時間在哪（2026-12-06）」量到斷行、量內容寬度、建行、切 item 合計約佔行內排版的 20%，準備內容（`InlineContent::new`）佔 80%：shaping 37%、找字型 18%、收集 13%、每個字元的樣式 7%。找字型和收集原本沒有任何一段處理。這一步查它們各自為什麼花這些時間，列出能做的優化給人選；選了的排成新的段落。查到的（`progress.md` 的「準備內容的時間在哪（2026-12-06）」）：找字型幾乎都是每個 process 一次的字型載入（不在這份的範圍），每次都付的只有約 4%；shaping 的時間集中在 Editor-TipTap，其中 74% 是 shaping 快取滿了整個清空之後重做的，上限調大的實驗讓 TipTap 快 25.9%。兩邊照同樣的細項取樣先不做：文字上和 Chrome 的差大半是這一項，改完、整份做完量整套時再看。

**4b**：

- `content_widths_by` 和 `try_line_by` 的關係：
  - **A**：一個斷行的程式加一個 mode（Blink 的做法；max-content 在 min-content 那一趟順便得到，我們現在沒有 atomic inline 的內容也已經是一趟）。少一份狀態機；風險是 min-content 的速度（Blink 為它另外有一個快的函式和「一開始就當成溢出」）。
  - **B**（選了，「已決定的事項」第 12 條）：留兩個函式，「一行能不能結束在這個東西前面」只寫一份（`WrapState`：兩邊原本各自維護的四個狀態，和 cluster、atomic inline、open tag 前面的三個問法），拿到答案之後做什麼各自寫。改動小；兩個迴圈還在。
- min-content 改成在斷行機會之間讀位置表：試過，比逐個 cluster 走慢，撤掉（「已決定的事項」第 12 條）。
- 不換行的樣式納入一段一段拿的那條（第 2 段留下來的）：做了，`StretchStart::takes_stretch` 的條件從「兩個都會換行」改成「兩個相同」，`text` 不用多一個模式。
- 階段之間交接的型別（`PreparedItem`、`TrialLine`、`CommittedSlice`、`LaidOutLine`、`TextFragment`）各自寫明誰產生、誰讀，對上 Blink 的 `InlineItem`、`InlineItemResult`／`LineInfo`、`LogicalLineItem`、`FragmentItem`。

### 第 5 段：文字的 item 是一段樣式

這是範圍最大的一段。整段都做（「已決定的事項」第 13 條），分兩半：5a 只動 `layout`，做完是可以停的狀態；5b 動到 fragment 和 `paint`，開始前列它要決定的事。

5a：item 是一段樣式。

- `PreparedItem::Text` 從「一個 shaped run」改成「一段樣式的文字」：cluster 的頭尾（帶提示的位置）、樣式、bidi level（Blink 的 item 也在 bidi level 的邊界切開）和它的第一個 shaped run；其餘的 run 是接在後面的那幾個，逐個走時問 cluster 自己在哪個 run。
- 斷行的迴圈一個 item 一個樣式，不在每個 cluster 查 `StyleCursor`；一段不必跨 item（`text_items_end` 拿掉）。
- 5a 做完時，一行裡的文字照舊一個 run 一片（`CommittedSlice::Text` 是一個 item 在這一行、同一個 run 裡的 cluster，帶著 item 的樣式，所以建行不必再照樣式切），fragment、`paint`、hit test 不動。tab 和強制換行照舊是文字 item 裡帶旗標的 cluster；位置裡「第幾個 run」的提示留著。

5b：一個 item 一片 fragment。

- 一行裡一個 item 的文字是一片 fragment，裡面可以有幾個字型的 run（Blink 的 `ShapeResultView` 有幾個 `RunInfoPart`）。`paint` 畫一片 fragment 時照字型分幾次畫。
- 一片的 ascent、descent 和裝飾線的 metrics 用樣式的主要字型（「已決定的事項」第 14 條）。分兩步：5b-1 只換 metrics 的來源，fragment 照舊一個字型一片；5b-2 把一個 item 的文字併成一片。
- 做出來的結構（5b-2）：
  - 行裡的片段（`CommittedSlice::Text`）和 `LaidOutGlyphRun` 是「一個 item 在這一行的 cluster」，同樣式、同 bidi level、接得上的就併，不在 run 的交界切。`GlyphSpan` 的範圍可以跨同一個方向的幾個 run。
  - `text` 加「一段 cluster 一個 run 一個 run 讀」（`ShapedText::run_parts`、`GlyphSpan::for_each_part`）：要照字型分開的地方問它。既有的讀法（glyph、cluster、byte 範圍）本來就能讀跨 run 的範圍。
  - fragment 共用的資料（`SharedTextRun`）從「一個 shaped run、一個樣式一份」改成「一段文字（一個樣式）一份」：樣式層的（樣式、文字來源、主要字型的 metrics）一份，字型層的（字型、合成的粗體和斜體、variations、空白的寬度）是 `RunFont`，這段文字落在的每個 shaped run 一個。fragment 照舊拿一個計數的指標。
  - 讀 fragment 的地方：`paint` 照字型把 glyph 分成幾個 `DrawGlyphs`（相鄰、畫法相同的字型併成一個，所以同一個字型、不同 script 的兩個 run 現在是一個 op）。glyph 和字型分開問（`for_each_visible_glyph` 和 `for_each_font_of_visible_glyphs`），不讓每個 glyph 帶著字型：第一版那樣寫，Editor-TipTap 慢 3.8%（`progress.md` 的 5b-2）；DevTools 數字型照 `font_runs`。裝飾線、選取、hit test、游標、`text_rects`、scroll anchoring 只用 x、cluster 和一組 ascent／descent，程式沒改。
  - 省略號和選取怎麼對到幾個字型的 glyph：`text-overflow` 藏的是「第幾個 glyph 起、第幾個之前」，照整片畫的順序數，和字型無關，所以沒有改；選取的疊圖是把每個字型的 op 各自裁到選取的矩形、換顏色再畫一次。
  - 行尾選取框的寬度（一個空白）照舊用行尾那段文字的字型：片裡邏輯順序最後一個 run 的。Blink 用樣式的主要字型的空白寬；這裡不改，不在這一段決定的範圍內。

### 第 6 段：交給 shaping 的樣式是範圍

`ShapeInput::char_style_indices`（每個字元一格）改成 byte 的範圍。整段只有一種樣式的文字在 P4 已經不給每個字元的號碼（最常見的情況）；這一段剩下的是有幾種樣式的文字。第 5 段之後 `layout` 手上本來就是範圍；段落快取的 key 比範圍，不逐個字元掃。

做成的樣子（「已決定的事項」第 21 條；不為了變快，為了少一趟來回）：

- `ShapeInput::style_ranges` 是 `StyleRange { start, style }` 的清單：從哪個 byte 開始、`styles` 裡的哪一個，照開始的位置排；空的就是整段在第一個樣式。`layout` 記 span 樣式的 `TextStyles` 裝的就是這個型別，交給 shaping 的那一份是另一個 `TextStyles`（裡面是 shaping 樣式的號碼），直接把它的清單借出去。
- `text` 裡讀這份清單的只有一個地方（`style_ends`：每段樣式到哪裡結束、是哪個樣式；第一段從文字開頭、最後一段到結尾，沒有字元的範圍不算，號碼超出 `styles` 的算第一個）。段落快取的鍵（`CacheKey::new`，樣式相同的相鄰範圍併成一個 run，run 的結尾改記 byte）和切 segment（`itemize_each`，照 byte 往前走，不再數字元）都讀它。
- 拿掉的：`layout` 替 shaping 樣式寫的 `PerCharacter<u32>`、`CacheKey::new` 裡逐個字元讀回範圍的迴圈、`itemize_each` 的字元計數、SVG 文字替每個字元寫的號碼。
- 沒有動的：`word-break` 的規則照舊每個字元一格（`PerCharacter<LineBreakRule>`；整段同一個規則時只記一個值），不改（「已決定的事項」第 23 條）。

### 第 7 段：選字型

原本的想法：`layout/latin-ebook` 比 Chrome 慢 2 倍，RFC 0161 查到它的文字沒走字詞快取；先查清楚為什麼沒走，再決定怎麼做。

查過了（2026-12-07，`progress.md` 的「第 7 段開始前：`latin-ebook` 的時間在哪（2026-12-07）」），原本的想法不成立：

- 沒走字詞快取的條件：這一頁開了 `font-variant-ligatures: historical-ligatures discretionary-ligatures`，也就是 `hlig`、`dlig`，預設關閉的 feature。`text` 判斷「shaping 會不會跨過空白」（`space_reach`）只看預設打開的 feature 的 lookup，所以要求了預設關閉的 feature 的文字一律整段 shaping（`Words::may_split`）。
- 但讓它走字詞快取也不會變快：臨時把那個條件拿掉量過，同樣是 55 ms 上下。這一頁每次 layout 換一個字型大小，快取的鍵有大小，每個不同的字每次都要重新 shaping；省下的 shaping 被每個字查快取、接起來、選字型的固定成本吃掉。
- 差距也不是 2 倍了：第一次 shaping 的選字型改成整段問一次之後是 52.8 ms，Chrome 是 42.5 ms（1.24 倍）。
- 現在的時間：shaping 佔取樣的 49%，其中 HarfBuzz 的工作（harfrust）17%，選字型 12%——整段問一次第一個字型有沒有每個字元（6.5%，幾乎都是逐個字元查字型的字元表），而有任何一個字元沒有時整段退回逐個 grapheme 問（5.8%）。

所以這一段要做的是選字型的成本，不是字詞快取（原本的標題是「長文走字詞快取」）。

做法（「已決定的事項」第 17 條）：**一段文字先用樣式的第一個可用字型 shaping，缺什麼從 shaping 的結果讀**，不先問字型的字元表。Blink 的 `HarfBuzzShaper` 也是這樣：用主要字型 shaping，出來是 `.notdef` 的範圍才交給下一個字型。

- 整段 shaping（`shape_text`）和以字為單位（`shape_words`）用同一個判斷（`lacking_units`）：shaping 出來沒有缺 glyph，這次 shaping 就是結果，沒有任何字元被查兩次。有缺的話，缺的部分一個「單位」一個單位問 `FontSelector::select`（照舊逐個字型看字元表、找第一個有的），其餘留在第一個字型；相鄰同字型的併成一個 run，每個 run 各自 shaping（和原本一樣）。單位是「shaping 的 cluster 和 grapheme cluster 都完整」的最小一段：重音符號跟著它的底字、沒有 glyph 的字元（soft hyphen）跟著前一個字。
- 兩條路必須用同一個判斷：debug build 會把以字為單位的結果和整段 shaping 的比對，一條看字元表、一條看 glyph 的話，「字元表沒有、但 shaping 得出來」的字（例如字型沒有 `á`、但有 `a` 和重音符號）會對不上。所以原本「先問字元表」的 `select_whole`、`covers_whole` 整個拿掉，不是只改整段的那條路。
- 控制字元（換行、歸位、換頁；tab 除外，它當成空白 shaping）不算缺：沒有字型畫它們。原本每個換行都要問遍所有 fallback 字型、最後回到第一個字型，`latin-ebook` 的 15,599 個換行佔了取樣的 5%。
- 有 emoji 的 segment 照舊逐個 grapheme 看字元表（emoji 要在樣式的 family 之後、fallback 之前找 emoji 的 family，第一個字型不是它的答案）；inline object 照舊自己一個 run、用前一個 run 的字型。
- 看得到的改變：字元表沒有、但 shaping 得出來的字留在第一個字型（Chrome 也是）；沒有 glyph 的字元跟著前一個字換字型（多一個寬度是零的 glyph，畫面不變）。
- 順帶修掉的：新的 `FontSelector` 一開始的 script 是 Latin，但沒有替它設 fallback（只有換到別的 script 時才設），所以以 Latin 開頭的文字沒有 Latin 的 fallback 字型，後面換過 script 再回來的才有。

「缺的部分怎麼找到字型」留著一個單位問一次、每次逐個字型看字元表（`japanese-kokoro-insert` 取樣的 21%）。照 Blink 把整個缺的範圍交給別的字型 shaping 的兩種做法都試過、量過，沒有留（「已決定的事項」第 18 條）。

### 第 8 段：檔案照階段分

純搬動，不改內容：`layout` 的 `text.rs` 和 `inline.rs`（搬的時候 5594 和 4957 行）收成一個 `inline/` 目錄，照 Chromium 的 `core/layout/inline/` 一個階段一個檔案（「已決定的事項」第 19 條）。放最後是因為前面幾段會刪掉、改寫其中不少，先搬會讓每一步的 diff 難讀。

| 檔案 | 階段 | Blink 的對應 |
| --- | --- | --- |
| `inline/collect.rs` | 收集行內的項目和文字：收合空白、`text-transform`、bidi 控制字元 | `InlineItemsBuilder` |
| `inline/source.rs` | 文字在 text node 的資料裡的位置 | `OffsetMapping` |
| `inline/content.rs` | 準備好的行內內容（`InlineContent`），和它在一個寬度下的斷行 | `InlineNode` |
| `inline/items.rs` | 各階段交接的型別 | `InlineItem`、`InlineBreakToken` |
| `inline/break_lines.rs` | 斷行（`InlineLayout`） | `LineBreaker` |
| `inline/widths.rs` | 量內容寬度 | `InlineNode::ComputeMinMaxSizes` |
| `inline/line_box.rs` | 行高、對齊、bidi 重排 | `InlineBoxState`、`LogicalLineBuilder` |
| `inline/fragments.rs` | 產生 fragment、省略號、截斷 | `FragmentItemsBuilder` |

`text.rs` 留下和行內排版無關、別的模組（控制項、SVG 文字、canvas）也用的部分：`TextContext`、一份字型描述解析出的字型和 metrics、單行的 shaping。原本兩個檔案的分法（`text.rs` 放準備和 fragment、`inline.rs` 放斷行和建行）是歷史留下的：`InlineContent` 的 method 和 `InlineLayout` 的 method 各自跨了兩三個階段，所以這兩個 `impl` 照 method 分到各階段的檔案，型別本身放在它主要的階段。

跨檔案用到的私有項目開成 `pub(super)`（只在 `inline/` 裡看得到），和 `text.rs` 之間的開成 `pub(crate)`；除此之外只有 `use` 不同。怎麼確認是純搬動見 `progress.md` 的「第 8 段：檔案照階段分（2026-12-07）」。

### 驗收

結果在 `progress.md` 的「驗收」。

| 項目 | 怎麼檢查 |
| --- | --- |
| 讀一段文字的入口 | `text` 對外的清單就是第 1 段的表（各對應一個階段）；`plain_clusters` 不存在；`plain`、`plain_advance` 在第 4 段之後只剩內容寬度需要的 |
| 一段多寬只在一個地方算 | `text` 裡選「讀位置表還是加起來」的地方一個 |
| 走哪條路在一個地方決定 | `layout` 裡樣式和行的條件只寫在 `StretchStart::takes_stretch`，斷行和量內容寬度都問它；`text` 裡普通的 cluster 和簡單的 run 各一個定義 |
| 名字 | 「plain」「simple」各一個定義，寫在 `crates/text/README.md`；程式裡沒有第三種用法 |
| 位置 | `ClusterPosition` 的提示留著，理由有量測的數字；驗證提示的地方一個 |
| 「放不下時退到哪」 | 寫一次 |
| 文字的 item | 一段樣式一個；一行裡一個 item 一片 fragment |
| 不變慢 | 每一步量 Editor-TipTap、TodoMVC-Preact-Complex-DOM 和 blink-perf 的六頁；整理的各段對前一步約 3% 以內，第 4 段做完時對 `main` 合計在雜訊內或更快（「已決定的事項」第 4 條） |

### 測試

- **整理的各段不改行為**：既有的測試（`text`、`layout`、`paint`、reftest、相關的 WPT 目錄）和 debug build 的交叉檢查要一直通過。拿掉一個入口時，只測它的測試跟著拿掉或改成測留下來的那個，數量寫進 `progress.md`。
- **改了算法的地方**（建行改問位置表、位置表收進 spacing 和沒有 glyph 的 cluster、tab 成為自己的 item、文字的 item 改成樣式）是新的行為：各自的測試和 mutation test。
- **debug build 的交叉檢查**：現在「位置表讀的」和「逐個走的」互相比對。逐個走的那條路變少之後，比對的另一邊還在不在、守得住什麼，每一段寫明；守不住的記進 `docs/test-gaps.md`。
- 量測：「已決定的事項」第 2 條。

### 分階段

1. 讀的問法收成一套。
2. 走哪條路在一個地方決定。
3. 位置的提示和留下來的快路。
4. 斷行的程式，分兩半，中間插一段「準備內容」（P）：
   - 4a：照 item 拆、退到哪寫一次。
   - P1 查準備內容的時間在哪；P2 shaping 的段落快取分兩代；P3 兩邊的文字照同樣的細項取樣；P4 每份行內內容的固定成本（收集、建 span、字型和 metrics；字型和 metrics 照「已決定的事項」第 10 條分兩步）；P5 第一次 shaping。
   - 4b：和量內容寬度的關係。
5. 文字的 item 是一段樣式；一個 item 一片 fragment，分兩半：
   - 5a：item 是一段樣式（只動 `layout`）。
   - 5b：一個 item 一片 fragment，裡面可以有幾種字型（`layout` 的 fragment、`paint`、DevTools）。先換 metrics 的來源（5b-1），再併（5b-2）。
6. 交給 shaping 的樣式是範圍。
7. 選字型。
8. 檔案照階段分。

第 1 到 4 段是整理（插進去的 P 是優化：量過之後發現行內排版的時間八成在準備內容，原本沒有任何一段處理它），第 5 段是結構也是優化，第 6 段是結構整理（量不出速度的差別），第 7 段是優化，第 8 段是搬動。第 7 段之後另外做了一項排程裡沒有的：收合空白時原樣留下的文字一句拿一次（「已決定的事項」第 22 條）。八段都做了，做完一起 merge 回 `main`。

## 缺點

- 整理不產生新功能，卻會動到文字最核心的程式；錯了是斷行、游標或選取的位置不對，不會 crash。靠既有的測試、交叉檢查和每一步的 mutation test。
- 建行改問位置表之後，一片文字的寬度和現在差在最後幾個 bit；比對確切數字的測試要改成容許這個差。
- 位置表沒有收進更多種文字（沒有 glyph 的 cluster、spacing；量過佔不到 1%，「已決定的事項」第 5、15 條），所以「不能讀表、逐個 cluster 走」的那條路還在：整理是把分散的條件收到一個地方，不是讓它們消失。
- 第 5 段動到 fragment 的形狀，`paint`、hit test、游標、選取都要跟著改，是這份裡最可能出錯、也最可能做到一半發現範圍比預期大的一段。
- 逐個走的那條路變少，debug build 的交叉檢查能比的東西也變少。

## 理由和其他做法

- **不整理、直接做優化**：一個 item 一片 fragment 要動的正是斷行和建行現在三條路交錯的那一段，在現在的結構上做，每一處都要同時顧三條路。
- **整個照 Blink 重寫斷行**（一個 `LineBreaker`、`ShapingLineBreaker`、行首行尾重新 shaping）：Blink 靠 safe-to-break 在行的頭尾重新 shaping，我們是整段 shaping 一次、斷在哪都不重做（字和 segment 只在 grapheme 的邊界切開，字詞快取靠這個前提；`docs/architecture.md` 的對照表「文字的 shaping 快取」），不改。這份只照它分責任的方式，不照它的演算法。
- **只收問法、不動 item**（只做第 1 到 4 段）：做得到，也是這份的前半；但第 3 項不清楚的地方（樣式另外一張表、一段跨 item）會留著，印地文那一類文字的成本也留著。所以第 5 段列在裡面，開始前單獨確認過（「已決定的事項」第 13 條）。

## 先例

Chromium 的對照在 `details.md` 的「Blink 怎麼分」（讀的是 2026-12-04 的 `main`）。照做的：

- 位置只有一種讀法，在 shaping 的結果那一側；等寬之類的最佳化藏在存取函式後面。
- 要自己處理的字元在建 item 時就分開。
- 樣式以 item 為單位。
- 階段之間用具名的型別交接。
- `layout` 看不到 glyph，只用 shaping 結果公開的問法（RFC 0161 的 4a 已經做了）。

不照做的：

- 行的頭尾重新 shaping（上面）。
- 位置表每個字元一筆、用到才建：我們是每筆 glyph 紀錄一個、整段文字一張，也是用到才建（RFC 0161 第 25 條）。
- Blink 自己沒解決的：`ShapeResult` 的位移有絕對和相對兩種慣例混用；layout 之後查位置每次要從 view 建一個 `ShapeResult`；`InlineItemResult` 和 `LogicalLineItem` 它的 README 寫著想併還沒併。

## 已決定的事項

1. （2026-12-06）方向和分段照這份：先整理（第 1 到 4 段）、再做整理之後才做得動的優化（第 5 到 7 段），最後搬檔案；每一段開始前只決定那一段的事。目標是結構變清楚，優化做可行的：第 5 段之後的任何一段，前面做完覺得夠了可以不做。不選「直接做優化」和「整個照 Blink 重寫斷行」（「理由和其他做法」）。
2. （2026-12-06）量測：每一步量 Editor-TipTap、TodoMVC-Preact-Complex-DOM（`bench.py speedometer --suites … --against 前一步`）和 blink-perf `layout/` 的六頁（`ArabicLineLayout`、`hindi-line-layout`、`japanese-kokoro-insert`、`character_fallback`、`latin-ebook`、`line-layout`，`--against 前一步`）；開始前和整份做完各量一次整套 Speedometer。開始前那一次是新的基準（`main` 在 RFC 0161 量完之後多了 style 的改動）。數字記在 `progress.md`。
3. （2026-12-06）第 1 段做兩件：拿掉 `plain_clusters`；「一段多寬」收成 `text` 裡一個內部函式。`stretch` 留著（它是建行的問法），`plain` 和 `plain_advance` 留到第 4 段決定。不選「現在就把 min-content 改成在斷行機會之間問位置表、拿掉 `plain`」：入口數一樣，改動較大，而且第 4 段若用同一個斷行的程式算內容寬度，新的問法又要拿掉。同一天先定的「max-content 用 `f64` 累計、拿掉 `plain_advance`」動手前撤回：它和斷行捨入的地方不一樣，很長的行上差得到 `BREAK_TOLERANCE` 的量級（第 1 段的段落）。
4. （2026-12-06）每一步照樣量、照樣記，但整理的各段（第 1 到 4 段）裡約 3% 以內、看不出是算法造成的差不當場追：這幾段不改算法，量到的是程式碼排列的影響（第 1 段只搬了一個函式，各頁就在 −3.3% 到 +1.3% 之間、方向不一），後面的段落會再改寫同一段程式。超過約 3%、或看得出是多做了事的才當場處理；其餘在第 4 段做完時對 `main` 量一次、一起看。「驗收」的「不變慢」照這個讀。
5. （2026-12-06）第 2 段只整理、不擴大位置表（選項 A）。量過：斷行 96% 到 100% 的 cluster 已經從位置表讀，草稿列的四項條件在量測的頁面上合計不到 1%。不選「順便把不換行的樣式收進位置表」（B）：要在一段一段拿的那條多一個模式，第 4 段會重寫同一段，效益量不出來。不選「現在就照 Blink 把 tab、強制換行拆成 item、spacing 算進表」（C）：第 5 段本來就要重切 item，現在做是做兩次。各項改在哪一段處理，寫在第 2 段的表。
6. （2026-12-06）位置的提示留在 `ClusterPosition` 裡（選項 A），第 3 段只做內部整理。量過：兩個提示關掉各讓 blink-perf 的頁慢 20% 到 39%，量測的頁面上從來沒有不中。不選「搬到讀的那一側、位置是單純的 byte」（B）：理由在第 3 段。不選「現在就讓 item 說自己是第幾個 run、位置只留紀錄的提示」（C）：要改 `text` 對外的問法和每個呼叫的地方，而第 5 段會把 item 從一個 run 改成一段樣式，現在做是做兩次；第 5 段再看（「待決定」）。
7. （2026-12-06）第 4 段分兩半，中間插一步查準備內容（選項 A）。量過行內排版的時間：整理的對象（斷行、量內容寬度、建行、切 item）約佔 20%，準備內容佔 80%，其中找字型和收集（合計約 31%）沒有任何一段處理。先做 4a（純整理，沒有要決定的事），再查準備內容、列能做的優化，再回來做 4b。不選「照原本的順序做完第 4、5 段再說」（B）：最多的工作落在佔 20% 的地方，要追平 Chrome 的部分最後才碰。不選「先停下整理、直接查準備內容」（C）：這份以整理為主，斷行的程式會留在現在的樣子。
8. （2026-12-06）shaping 的段落快取滿了不再整個清空，分兩代，每代 2^19 個字元（選項 A）。滿了的時候，上次滿了之後 shaping 過或用過的留下來成為舊的一代，更早的丟掉；從舊的一代找到的搬回新的一代。Editor-TipTap 的文件 244 KB、一輪兩步共 488 KB，舊的上限（2^18、滿了全丟）每一輪都整份重做。每代的上限一起調大，因為只分兩代、上限不變時，比一代大的工作量仍然會在輪到之前被丟掉約四成。不選「只把上限調大、滿了照樣全丟」（B）：更大的頁面會回到一樣的情況。不選「照 Blink 把長文字的 shaping 掛在 block 上一次的結果上」（C）：改動大，而且 framework 重做 DOM 時 block 是新的、文字是舊的，掛在 block 上用不到（Speedometer 上 55% 的文字是這種）。記憶體的上限從 2^18 變成最多 2^20 個字元的 shaping（一個字元估 15–20 bytes，沒有實測；TipTap 實際的 peak 沒有變）。要記得的是：TipTap 上的好處大半來自第二輪起文字和第一輪一樣，Chrome 每一輪都重新 shaping 而仍然比較快，所以「第一次 shaping 一段文字」的成本另外追。每份行內內容把字型清單轉兩次（約佔準備時間的 5%）這次不動，第 5 段重切 item、改 span 的建法時一起看。
9. （2026-12-06）兩邊取樣之後的順序：先做每份行內內容的固定成本（收集、建 span、字型和 metrics；15.1 對 2.1 ms，每個 suite 的每一輪都付），再做第一次 shaping（逐個 grapheme 選字型、以字為單位的那套；TipTap 第一輪 shaping 141 對 69），然後回到 4b。建行（9.5 對 6.4 ms）併到第 5 段，那時建行本來就要改寫。文字現在只佔和 Chrome 整體差距的一小部分，但這台機器專做文字，其他部分由別的機器做，所以不因此換題目，能快就快。每一項開始前照樣先看時間落在哪幾行，有要選的才列選項。
10. （2026-12-07）字型和 metrics：一份字型描述對到 `text` 裡一個解析好的字型，`layout` 用一張以字型描述的內容為鍵的表找到它（選項 A1）。現在找字型要查五張表，各用自己的鍵：字型清單到家族、樣式到 shaping 快取用的號碼、家族到第一個可用的字型、兩張 metrics；最簡單的一份內容（一個 block、一段文字）前三張合計查 6 次，其中 3 次先把字型清單從樣式的型別轉成 `text` 的型別。Blink 只有一個物件：一份 `FontDescription` 對到一個 `Font`，家族、主要字型、metrics 和 shaping 快取用的身分都問它，以 `FontDescription` 為鍵的表是 `FontFallbackMap`。做兩步：字型家族的型別只留一份（放在 `gfx`，樣式和 `text` 共用）；解析好的字型和那張表，取代每個 span 查的家族、第一個字型和 metrics。做完每個 span 只查這一張；找字型的表從五張變四張（這一張、字型清單到家族、樣式到字詞快取用的號碼、照 shaping 結果查 metrics）。原本定的是三步、做完剩兩張，做的時候改了兩處（同一天）：「字型清單到家族」留著，canvas 的文字沒有 CSS 的字型描述、直接用它，新的表沒命中時也用（Blink 也是兩層，`FontFallbackMap` 底下是以名字查的 `FontCache`）；第三步「shaping 的快取改用解析好的字型的號碼」不做，那張表只在段落快取沒命中、真的要 shaping 時才查（動手前把它算成每份內容查一次是錯的），改成比號碼要讓 `text` 信任 `layout` 給的號碼，而號碼在表清空後重新分配，得另外保證不會比到別的字型，換到的最多是 20 個 suite 合計 0.5 ms。表以內容為鍵、不以位址：自己設了字型的元素各有一份描述，內容相同位址不同；以位址為鍵還得握著那一份讓位址不被重用。連續的 span 多半是同一份描述，所以只記上一個是哪一份、相同就不算雜湊。不選「把解析好的字型記在樣式上」（B，Blink 的做法）：比 A1 只多省一次查表，但樣式存在 GC 的節點上、最後一份可能由別的 thread 上的 finalizer 釋放，必須是純資料（不能有事後才填的欄位、不能握著字型的資料），而且樣式在幾個 thread 上平行計算，算樣式時填就要上鎖；`computed_style` 相依 `text` 之後，改 `text` 會連同相依樣式的 12 個 crate 一起重編。不選「型別先不合併」（A2）：表沒命中時仍要轉一次，之後還要回來動一次。不選「五張表都留著、只把鍵改便宜」（C）：省得最少，結構也沒有變清楚。
11. （2026-12-07）第一次 shaping 的選字型：以字為單位問一次（選項 A）。量過 Editor-TipTap 的第一輪（`progress.md` 的「第一次 shaping 的時間在哪（2026-12-07）」）：逐個 grapheme 選字型佔整輪 7.7%，每個 grapheme 重新取一次字型的字元表、回傳一份字型（原子的加一）、和目前的字型比完是同一個就丟掉（原子的減一）。改成整個字的字元第一個字型都有就整個字用它；有缺的字、有變體選擇符的字照舊逐個 grapheme 問，選出來的字型和現在一樣，debug build 每個字都確認逐個 grapheme 問也會落在第一個字型上。不選「照 Blink 的 `HarfBuzzShaper`：不先查，直接用第一個字型 shaping，再找出缺 glyph 的範圍換字型重做」（B）：換字型的依據從「字元表有沒有」變成「shaping 出來有沒有 glyph」，組合字、變體選擇符這些邊界的結果可能和現在不同，要整批重新對 WPT，字詞快取裡一個字存多段的地方也要跟著改，比 A 多省的只有查字元表的那一趟；有缺字的文字成為瓶頸時再看（「之後的可能」）。不選「選字型不動」（C）：最大的一塊留著。同一步裡不用決定的兩件一起做：找下一個字的結尾、每個字重建一次字型物件來算縮放。
12. （2026-12-07）4b 量內容寬度和斷行的關係：留兩個函式，「哪裡可以斷」的規則只寫一份、兩邊共用（選項 B）。Editor-TipTap 第一輪量內容寬度是斷行的兩倍（16.8 對 8.5 個樣本）。B 原本還包括「min-content 的文字在斷行機會之間讀位置表」，做了、量了、撤掉（同一天）：Editor-TipTap 慢 2.6%（35.1 → 36.0 ms，範圍不重疊），第一輪取樣量內容寬度從 16.8 變成 25.8 個樣本。逐個 cluster 走的迴圈本來就很緊，一個字一個字讀時每個字要找紀錄的位置、找結尾的空白、掃一次有沒有內容，固定成本比走幾個 cluster 多；Latin 的文字一個 cluster 一個 byte，掃旗標 byte 找斷行機會和逐個 cluster 走是一樣多的步數。Blink 的 `HandleTextForFastMinContent` 有用是因為它的另一條路是把每個字當一行排。數字在 `progress.md` 的「4b：min-content 讀位置表試過（2026-12-07）」。不選「只留斷行那一套加一個只量寬度的 mode」（A，Blink 名義上的做法）：斷行的每個函式都要多「現在是不是只量」的分支，熱路變複雜，每個字當一行排也很可能比現在慢；而 Blink 自己為 min-content 的文字另外寫了 `HandleTextForFastMinContent`（在斷行機會之間量每個字，處理不了的退回一般的路），max-content 另有 `MaxSizeCache`，實際的結構更接近 B。第 5 段把 item 改成一段樣式之後兩個迴圈會更像，那時再看要不要併（「之後的可能」）。不選「不動」（C）：規則仍是兩份。
13. （2026-12-07）第 5 段整段都做：item 改成一段樣式，而且一行裡一個 item 的文字是一片 fragment、裡面可以有幾種字型（選項 A，Blink 的做法）。分兩半，5a 只動 `layout`（item 是一段樣式，行裡照舊一個 run 一片），5b 才動 fragment 和 `paint`；5a 剛好是選項 B 的全部，所以沒有做兩次的部分，5a 做完也是可以停的狀態。不選「只做 5a」（B，動手前的建議）：建議它是因為 5b 的效益在量測的頁面上看不出來、又要跨到 `paint`；但這份的目標是結構清楚，只做 5a 會留下兩種單位（斷行之前是一段樣式，行裡的片段、fragment 和 `paint` 仍是一個字型的 run），兩者的換算只是從斷行搬到建行。整段做完，fragment 就是「一個 item 落在這一行的部分」，剛好一個樣式，建行時另外照樣式再切一次的那段可以拿掉。不選「不做、直接到第 7 段」（C）：結構上最不清楚的一處（文字的 item 是字型的 run、樣式另外一張表）留著。代價是量得到差距的第 7 段晚一點做。5a 裡另外兩件照原樣：位置裡「第幾個 run」的提示留著（item 記它涵蓋哪幾個 run，讀的時候照舊帶提示；換成 item 的欄位要改 `text` 對外的問法，效益沒有量到）；tab 和強制換行不拆成自己的 item（它們已經是 `Clusters::plain` 停下來的地方，拆開只是換一個地方分支，5b 做完再看）。
14. （2026-12-07）5b 裡一片文字的 ascent、descent、底線和刪除線的位置和粗細，用它的樣式的主要字型（第一個可用的字型）的 metrics（選項 A，Blink 的做法：`InlineBoxState::ComputeTextMetrics` 用 `PrimaryFont()` 的 metrics 當文字 item 的高度，fallback 字型只在 `line-height: normal` 時由 `AccumulateUsedFonts` 算進行高，我們的行高已經是這樣）。樣式的每個 family 都沒有字型時（Blink 會有 last resort 的字型當主要字型，我們沒有這個概念），用畫這段字的字型的。不選「每種字型留自己的量」（B）：畫面和原本一樣，但 hit test、選取、幾何、scroll anchoring 都要改成一片裡逐個字型讀，是把原本的複雜度搬進 fragment，也和 Blink 不同。不選「高度取用到的字型裡最大的」（C）：既不是原本的行為也不是 Blink 的。看得到的改變只在混了 fallback 字型的文字：選取的反白、`getClientRects()`、inline box 的高度在同一個樣式裡一致，底線和刪除線整段同一個高度和粗細；行高不變。分兩步，讓行為的改變和結構的改變分開看：5b-1 只換 metrics 從哪個字型來（fragment 照舊一個字型一片），5b-2 才把一個 item 的文字併成一片（畫面不應該再變）。省略號和選取疊圖怎麼對到幾個字型的 glyph 是內部的做法，照 Blink 的結構，5b-2 做的時候寫在這一段的說明裡。

15. （2026-12-07）第 5 段做完時看的兩件都不做，移到「之後的可能」。spacing 和沒有 glyph 的 cluster 不收進位置表：第 2 段開始前量過，Speedometer 的 140 萬個 cluster 裡有 spacing 的 198 個、沒有 glyph 的 0 個，第 5 段沒有改變這個比例。tab 和強制換行不拆成自己的 item：有強制換行的 run 佔斷行的 0.9%，要改切 item 和斷行兩處，換到的只是和 Blink 的 `kControl` 對得上。
16. （2026-12-07）第 5 段之後先做第 7 段（量得到和 Chrome 的差距的那一段），第 6 段等量得出它佔多少時間再決定做不做。為了查第 7 段，同意對 `latin-ebook` 取樣一次。5b-2 讓 `text-decoration-dotted-001.html` 變成預期失敗的事照樣留著，不為它把一個元素的裝飾線改成一條畫。
17. （2026-12-07）第 7 段照 Blink 做：先用第一個字型 shaping，缺 glyph 的部分才問別的字型（選項 A，第 11 條當時沒選的 B）。「shaping 之前先問字元表」已經是第三次成為最花時間的一塊（逐個 grapheme 問、整個字問一次、這次的整段問一次加上有缺字時退回逐個問），再疊一層（每個字型記住有哪些字元，選項 B）是第四層；A 是拿掉一層，結構也和 Blink 對得上。第 11 條擔心的兩件做的時候確認了：換字型的依據改變只影響「字元表沒有、但 shaping 得出來」的字（往 Chrome 靠），reftest 和文字相關的 WPT 沒有一個結果改變；字詞快取裡一個字存幾段的地方不用改（一個字照舊是幾段各自 shaping 的 run）。原本打算分兩步（先只改整段的路），做的時候發現不能分：debug build 比對兩條路的結果，判斷必須是同一個。不做「看第一個 cluster 第一個字型有沒有、沒有就不試」的防護：它讓同一個字在整段的路和以字為單位的路走到不同的判斷，比對會對不上；代價是第一個字型完全沒有的文字多 shaping 一次（`japanese-kokoro-insert` 慢 2%、`character_fallback` 慢 8%），等「缺的範圍交給下一個字型」做了一起回來。缺 glyph 時第一趟 shaping 的結果整個不用、每段字型各自重新 shaping，不切出留下的 glyph（Blink 會切）：重新 shaping 的結果和原本逐位相同，切的話留下的 glyph 是在「旁邊是缺的 glyph」的情況下 shaping 的，Arabic 這類會看鄰居的 script 結果會變；混了缺字的 segment 多 shaping 一次，量到再看。不選「留著先問字元表、降低問的成本」（B）和「不做」（C）。

18. （2026-12-07）第一個字型缺的部分照 Blink 交給別的字型 shaping：決定做（選項 A），做了兩種、量了，都不留，仍是一個單位問一次。數字在 `progress.md` 的「第 7 段：缺的範圍交給別的字型 shaping，試過（2026-12-07）」。第一種「照字型的順序一個一個試」（Blink 對 CSS 列出的 family 的做法）：這台機器上 `serif` 展開成 51 個 family，日文的排在第 9 個，每段缺的文字要先在前面每個字型各 shaping 一次，`character_fallback` 從 4.85 變成 13.1 ms，`japanese-kokoro-insert` 沒有變快。第二種「用缺的第一個 cluster 找字型、整段交給它」（Blink 對系統 fallback 的做法）：`japanese-kokoro-insert` 只快 4%（這一頁每兩三個字換一次 script，一段問一次仍然問得很頻繁），代價是 `font-family: A, B` 時跟在「只有 B 有的字」後面的字會用 B，而逐個問的做法和 Chrome 都用 A（日文字型和簡體字型並列時字形不同）——為了 4% 把原本正確的行為改錯，不值得。兩種合起來才是 Blink 完整的做法（作者列的 family 照順序試，其餘用字元找），但那要讓 family 清單帶著哪幾個是作者列的，從樣式一路傳到 `text` 和字詞快取的鍵，這一份不做（「之後的可能」）。留下來的只有試的時候發現的 Latin fallback 的修正。同一次也定了：接著對 Editor-TipTap 取樣一次，決定第 6 段做不做。

19. （2026-12-07）第 8 段的模組：照 Chromium 的 `core/layout/inline/` 收成一個 `inline/` 目錄，一個階段一個檔案（收集和收合空白、行內內容、交接的型別、斷行、量內容寬度、建行、fragment、text node 的位置）；`text.rs` 只留找字型、metrics 和單行的 shaping。不選「`text/` 和 `inline/` 各一個目錄」：路徑改得少，但「`text` 放準備和 fragment、`inline` 放斷行和建行」是歷史留下的分法，和階段對不上。
20. （2026-12-07）收合空白佔 Editor-TipTap 的 5.1%（`progress.md` 的「每個字元一格的樣式號碼佔多少（2026-12-07）」）：先查、列選項，不直接改。

21. （2026-12-07）第 6 段做，當成結構整理（不期待變快：每個字元一格的樣式號碼在 Editor-TipTap 上最多佔 0.4%）：交給 shaping 的樣式是「從哪個 byte 開始、哪個樣式」的清單，和 `layout` 的 `TextStyles` 同一個形狀，少掉展開成每個字元的號碼再讀回來的一趟。這一段只改樣式；`word-break` 的規則照舊每個字元一格（`PerCharacter` 留著給它用），要不要跟著改另外決定。
22. （2026-12-07）收合空白做「記帳變便宜」：一個字接在上一段後面時直接把那一段加長、找空白查表，結果不變。做成的比這句話再進一步、同樣不改結果：一次拿的範圍從「一個字」變成「一句」（字和兩個字之間的單一空白：那個空白在每一種 `white-space` 下都原樣留著），位置表一句記一次，原本要加的捷徑就不必了；text node 的資料有多長（UTF-16）不另外數一遍，用收合時一路數到的。找空白沒有改成查表：一句拿一次之後它佔得更少，量了再說。不選「位置表需要時才建」（Blink 的做法，省最多，但每片 fragment 都帶著它在 text node 裡的範圍，要動 fragment、paint、caret、DevTools；列在「之後的可能」）和「沒變的 text node 重用上次的結果」（只幫得到改一個 text node 的編輯）。

23. （2026-12-07）`word-break` 的規則不從每個字元一格改成範圍，`PerCharacter` 留著給它用。樣式改成範圍之後量不出速度的差別（第 21 條：每個字元一格的樣式號碼在 Editor-TipTap 上最多佔 0.4%），這一項更小：整段同一個規則時只記一個值，絕大多數的文字是這樣；改的話要多動分析文字的介面和段落快取的鍵。不選「一起改、把 `PerCharacter` 整個刪掉」（列在「之後的可能」）。同一次定了整份收尾、merge 回 `main`。

## 之後的可能

- `word-break` 的規則從每個字元一格改成範圍，`PerCharacter` 整個刪掉（「已決定的事項」第 23 條）：要動分析文字的介面和段落快取的鍵；量得到它的成本時再看。
- spacing 和沒有 glyph 的 cluster 收進位置表、tab 和強制換行拆成自己的 item（Blink 的強制換行是 `kControl` 的 item）：量到逐個 cluster 走的那條路成為瓶頸時再看（「已決定的事項」第 15 條）。
- 要求了預設關閉的 feature（`font-variant-ligatures: discretionary-ligatures`、`font-feature-settings`）的文字也以字為單位 shaping：`space_reach` 要把要求的 feature 的 lookup 算進去。`latin-ebook` 上量過沒有差（第 7 段）；同一個大小反覆排、又開了這類 feature 的頁面量得到時再看。

- 第一個字型缺的範圍交給別的字型 shaping（Blink 的 `FontFallbackIterator`）：作者列的 family 照順序一個一個試，generic family 和 script 的 fallback 用缺的字元去找。要先讓 family 清單帶著「前幾個是作者列的」（`FontFallbackMap`、`ShapeStyle`、字詞快取的鍵）；少了這個，兩半各自都不能用（「已決定的事項」第 18 條）。
- 「一個 cluster 用哪個字型」問得便宜一點：`cluster_coverage` 每次呼叫都重新取一次字型的字元表，選到的字型不用變。`japanese-kokoro-insert` 上它佔取樣的 21%，能省多少沒有量過。
- text node 的位置表需要時才建（Blink 排版時不建 offset mapping，選取和編輯問到才建）：收合空白時記這張表約佔收合的 45%。每片 fragment 現在都帶著它在 text node 裡的範圍，要改成問到才查。
- 寬度改成定點數（Blink 的 `LayoutUnit`、`TextRunLayoutUnit`）：加法和順序無關，位置表相減和逐個相加完全相等，debug 的比對可以回到要求相等。這份不做：整個 layout（包括 taffy）都是 `f32`，只改文字內部會讓算出來的數字差在次像素、reftest 和 WPT 要整批重新確認；而它要解決的最麻煩的一件（斷行和 max-content 要在同樣的地方捨入）在第 4 段兩邊走同一段程式之後就不存在。
- 量內容寬度併進斷行，成為它的一個 mode（Blink 的 `LineBreakerMode::kMinContent`；「已決定的事項」第 12 條的 A）：第 5 段之後看。
- taffy 的 flex 重複排 item 的原因。
- canvas 的 `measureText` 算墨水範圍的成本。
- relayout 時沿用沒變的 item 的 shaping 結果（Blink 的 `ReusingTextShaper`）：RFC 0161 用計數量過，Speedometer 上同一個 block 只改一部分文字的不到 1%，現在沒有理由做；文字的 item 改成一段樣式之後，要做的話有地方放。

# RFC 0167：box layout 的效能

- 開始日期：2026-12-07
- 狀態：✅ 已完成：2026-12-07
- 細節：無（還沒有需要分出去的）
- 進度：`progress.md`

## 摘要

開始時 Speedometer 上 box layout 一類是 machopo 72 ms、Chrome 57 ms（+15），三個 suite（NewsSite-Next、NewsSite-Nuxt、React-Stockcharts-SVG）佔了 +14，而且集中在少數幾個函式。這份 RFC 照取樣找到的五處一段一段看，每一段做完量了再決定留不留。五處裡留下兩處，加上收尾時找到的一處（第 6 段）：scrollable overflow 存在 fragment 上、不每次重走（NewsSite 兩個 suite 快 3% 到 4%）；建 fragment 和釋放盒子時少配置、少動別的 thread 也動的計數（Speedometer 上分不出來，blink-perf 釋放盒子的兩頁快 15% 和 6%）。另外三處量過之後沒有採用：`lay_out_box` 裡每個盒子都付的小事（量不到）；巢狀的 flexbox 重複量大小（做過一版，NewsSite 快 2% 到 4%，但要多一條跟著 taffy 內部行為維護的規則）；SVG 的子樹重排時沿用沒變的部分（做完量到一個 suite 的 3.4%，不夠換多出來的機制）。做完後 box layout 是 64.7 對 Chrome 的 57.5 ms（+7.2；開始時 +15.2；少的 7 ms 裡約一半搬到了 layout 之後找捲動容器的走訪上，整套 Speedometer 淨省約 4 ms），剩下的差距都在這兩處（巢狀的 flexbox 和 SVG），要從底層改才拿得到，留給之後（「之後的可能」）。收尾時的取樣看到第 1 段省下的有一半搬到 layout 之後找捲動容器的走訪上，所以加了第 6 段：layout 之後只查有捲動過的容器，不走整棵 fragment tree（整套 Speedometer 合計再少 6.7 ms，幾何平均 −1.0%）。整份做完，整套 Speedometer 從 767.9 降到 757.4 ms。

## 動機

### 現在的時間在哪

2026-12-07 的取樣（`docs/performance-gaps.md` 的量法：20 個 suite 各 5 個 iteration，renderer main thread 在 runner 計時的區間裡的樣本，換成每個 iteration 的 ms）。box layout 一類 machopo 72.0、Chrome 56.8 ms；照 suite 分：

| Suite | machopo | Chrome | 差 |
| --- | ---: | ---: | ---: |
| NewsSite-Nuxt | 15.2 | 10.1 | +5.1 |
| React-Stockcharts-SVG | 7.8 | 3.0 | +4.8 |
| NewsSite-Next | 18.6 | 14.6 | +4.0 |
| TodoMVC-Svelte-Complex-DOM | 2.3 | 0.9 | +1.3 |
| TodoMVC-Preact-Complex-DOM | 1.9 | 0.8 | +1.1 |
| 其他 15 個 | 各 0.4 到 4.6 | | 各 −2.1 到 +0.7 |

machopo 最多的函式（自己的時間）：`extend_overflow` 8.3、taffy 的 `compute_flexbox_layout` 6.4、`BoxTree::fragment` 5.2、`BoxTree::release` 4.1、`BoxTree::lay_out_box` 3.8、taffy 的 block `compute_inner` 2.9、`set_content` 2.5、`collect` 2.2。Chrome 最多的是 `BlockLayoutAlgorithm::Layout` 1.7、`FlexLayoutAlgorithm::LayoutInternal` 1.6，其餘每個都在 1.1 ms 以下。

### 找到的五處

1. **scrollable overflow 每次問都重走整棵 fragment 子樹**（`extend_overflow`，8.3 ms，這一類差距的一半以上）。`scrollable_overflow(fragment)` 和 `document_rect` 沒有存結果，問一次就從那個 fragment 遞迴走到每個不裁切的子孫。取樣裡呼叫它的：`renderer` 的 `scroll::container_nodes` 59%（它自己遞迴走 fragment 樹，遇到每個 scroll container 問一次，所以巢狀的 scroller 底下的子樹被走好幾遍）、paint 的 pre-paint 走樹 24.5%、每次 layout 之後算文件大小 15%。一次更新整棵樹至少被走三遍。Blink 在 layout 時由下往上算好（`ScrollableOverflowCalculator`），存在 `LayoutBox` 和 fragment 上，問的時候是讀一個欄位。

2. **巢狀的 flexbox**（NewsSite 兩個 suite，`compute_flexbox_layout` 連同它底下的合計 21.7 ms，自己 6.0 ms）。取樣的堆疊裡 flex container 巢狀到 11 層，最多的樣本在第 7、8 層。flexbox 的演算法要先量每個 item 的大小再排，巢狀時沒有快取就是每多一層多排一倍；taffy 有每個節點的快取，但實際每個 container 在一次更新裡被算了幾次、快取中了多少，沒有量過（之前只知道「NewsSite 的 flex item 在兩個寬度各排一次」）。自己的 6 ms 幾乎都在 `compute_preliminary` 裡零散的小函式（`is_row`、`is_out_of_flow`、`determine_flex_base_size`），沒有單一的熱點，所以看起來是次數的問題。Blink 的 `FlexLayoutAlgorithm` 靠每個盒子的 `LayoutResult` 快取和 min/max 寬度的快取避開重排。

3. **建 fragment 和釋放盒子時的計數和配置**（`BoxTree::fragment` 5.2 ms、`BoxTree::release` 連同它底下的 5.1 ms，每個 suite 都付）。`fragment` 自己的樣本裡 27% 是拿沿用的子 fragment（`Arc<BoxFragment>` 的計數加一；草稿時誤讀成複製整個 `BoxFragment`，不是）、15% 是樣式指標的加一、22% 在建幾個暫時的陣列；`release` 每釋放一個盒子就用 layout view 的樣式建一個完整的 `LayoutBox` 填位子（樣式轉成 taffy 的、layout view 的樣式指標加一），自己的樣本有一半是樣式指標的加一和減一。

4. **`lay_out_box` 裡每個盒子都付的小事**（3.8 ms）。自己的樣本裡 20% 是 `place_slider_thumbs`（只有 slider 需要）、15% 是 `order_children`（只有用了 `order` 的 flex 和 grid 需要）、14% 是 `compute_content`。

5. **SVG 的子樹有變動就整個重抓、重排**（React-Stockcharts-SVG，`layout::svg` 自己 7.0 ms，Chrome 整個 suite 的 box layout 是 3.0 ms）。`capture_node` 把 `<svg>` 底下的 DOM 重新抓成自己的樹，再算每個元素的變換和路徑、`stroke_bbox`。Blink 的 `LayoutSVG*` 是一般的 layout object，各自有 dirty bit，只重排變了的。

還沒細看的：建 box tree（`set_content`、`collect`、`walk_element`、`build_block`、`taffy_style` 合計約 9 ms）、out-of-flow 的排版（`perform_oof_layout` 1.2 ms）。

### 目標

- 上面五處各自查到原因、有量測，做了的那幾處在對應的 suite 上量得到。
- 不改網頁看得到的行為。

### 不在範圍內

- 行內排版和文字（剛整理完）。
- paint、pre-paint 本身（它們呼叫 overflow 的地方會跟著變快，但它們自己的成本是另一件事）。
- 換掉 taffy，或重寫它的演算法；對它的 fork 的修改要盡量小。
- 寬度改成定點數。

要解決的 `docs/limitations.md` 裡的限制：「CSS 和 layout」的「文件大小和捲動容器的 scrollable overflow 每次 layout 都走過整棵 fragment tree」（第 1 段；那一條改寫成還留著的部分：找捲動容器的那一趟仍走整棵）。

## 設計概要

對之後改 layout 的人：

- 要知道一個盒子的內容伸到哪裡，讀它的 fragment 上存的值；新增會讓內容伸出去的東西（新的 fragment 種類、新的裁切規則）時，改的是建 fragment 時算那個值的一個地方。
- 其餘是內部的做法，介面不變。

網頁看不到差別。

## 詳細設計

每一段開始前才決定那一段的事。留下的兩段（第 1、2 段）寫的是最後的設計和當時的選項；沒有採用的三段留著量到的數字和做過的那一版，之後要再做時不用從頭查。

### 第 1 段：scrollable overflow 存在 fragment 上

每個 `BoxFragment` 建好時子孫的 fragment 都已經在了，所以「這個 fragment 連同它不裁切的內容，從它自己的原點伸到哪裡」可以在建的時候由子節點的值合起來，之後問的人只看一層。選項：

- **A：建 fragment 時算好、存成欄位**（Blink 的做法）。問的時候 O(子節點數)。每個 fragment 多 16 byte（四個 `f32`），或只在伸出自己的 border box 時才存。沒變的子樹的 fragment 是重用的，值跟著重用。
- **B：用到才算、算了記在 fragment 上**。沒有人問的 fragment 不付成本；但 fragment 是跨 thread 共用的不可變資料，要放一個執行時才填的格子，而且第一次問還是整棵走一遍。
- **C：fragment 不動，三個呼叫的地方各自在一次更新裡只算一次**。改動最小，但三個地方各有一份快取、各要知道什麼時候作廢，巢狀 scroller 重複走的問題也還在。

選了 A（「已決定的事項」第 2 條）。

做成的樣子：`BoxFragment::reach`（`layout` 裡才看得到的欄位，16 byte）是盒子從自己 border box 的原點伸到哪裡：自己的 border box（有面積時）、不裁切時加上它的行和每個子 fragment 的 `reach`（搬到子節點的位移上）；fixed 到 viewport 的是「哪裡都不到」，用一個加了不會變的值表示（左、上是正無限大，右、下是負無限大），不用 `Option`。建 fragment 的三個地方（`BoxTree::fragment` 和 SVG 圖片的兩個）都經過同一個函式 `Reach::of_box`。`extend_overflow` 變成讀這個值、搬到被問的原點，呼叫它的地方（scrollable overflow、文件的大小、scroll anchoring）都不用改。

加法的順序：原本的算法從被問的那個 fragment 開始一路把位移加下去，現在是每一層先算相對自己的、再加上自己的位移，`f32` 加法的順序不同，結果可能差在最後幾個 bit。debug build 留著原本的走法當交叉檢查（`assert_reach_as_walked`），容許途中最大座標的萬分之一：比深的樹累積的捨入大得多，比任何漏掉的盒子或行小得多。`scrollWidth` 這類結果有沒有因此變，靠 WPT 的 `css/cssom-view`、`css/css-overflow` 確認（沒有變）。

### 第 2 段：建 fragment 和釋放盒子

沒有要選的大做法（2026-12-07 開始前看過：改的都在兩個函式裡面，介面和資料結構不變），照最單純的做：

- **釋放盒子**（`BoxTree::release`）：空出來的位子填 `LayoutBox::vacant`，不是 `LayoutBox::new`：沒有人排它，所以樣式不轉成 taffy 的（`taffy::Style::DEFAULT`）；它的樣式是樹自己留的一份（`BoxTree::vacant_style`），不是 layout view 的。layout view 的樣式也是 fragment 的樣式，compositor 那一側拿著 fragment，計數是別的 thread 也會動的；樹自己的那一份只有 main thread 動。
- **建 fragment**（`BoxTree::fragment`）：子節點的順序（in-flow、inline formatting context 的 float、它是 containing block 的 out-of-flow 盒子）排進一個陣列，不再經過 partition 的兩個、串起來的一個和複製的 `absolute`；`FragmentLink` 的陣列先留好大小。五次配置變兩次。
- **不動的**：拿沿用的子 fragment 和樣式時的計數加一（合計約 2.2 ms）。fragment 是不可變、共用子節點的樹，parent 重建就要再拿一次每個子節點；要省得改 fragment 怎麼擁有它的子節點和樣式，不在這份的範圍。

### 第 3 段：`lay_out_box` 的小事

不採用（「已決定的事項」第 7 條）。

- **slider 的 thumb**（`place_slider_thumbs`）：每個排好的盒子都經過這裡，先算書寫方向和內距、複製一份子節點的清單，再看有沒有 thumb。做過一版：照索引看子節點，碰到第一個 thumb 才算那些。量不到（Speedometer 五個 suite +0.1%、blink-perf 十頁 −0.4%，都在雜訊裡），函式也沒有比較好讀，所以還原。留下的是它帶來的測試（thumb 的位置直接從 fragment 讀，原本沒有測試看垂直方向）。
- **照 `order` 排子節點**（`order_children`，沒做）：flex 和 grid 容器每被量一次就讀一次每個子節點的 `order`，一次排版裡同一個容器會被量好幾次。要省就要記「這一次排版排過了」（樹上一個序號、每個盒子一個欄位），或記「子節點和它們的 `order` 沒變」（每個改樣式、改子節點的地方都要跟著作廢）。取樣裡它約 0.6 ms（整個 Speedometer 的千分之一不到），不值得多一份要維護的狀態；Blink 的 `FlexChildIterator` 也是每次排版讀一次。

### 第 4 段：SVG 的子樹

2026-12-07 量的（Stockcharts 跑兩個 iteration，暫時的計數，數字在 `progress.md`）：一個 iteration 重抓 26 次，約 15400 個節點次；平移的 10 次每次 723 個節點裡 721 個和上一次完全相同，縮放的 16 次約三到四成相同；照節點數算，約三分之二的重排是在重算沒變的東西。取樣裡重抓（`SvgSource::capture`）4.9 ms、重排（`SvgSource::lay_out`，在建 fragment 時）5.9 ms。

重排是「抓到的節點、viewport 的大小、`<use>` 給的大小」的純函式（文字在抓的時候就 shape 好了，paint server 和 clip 的來源也抓在節點裡），所以可以照相等沿用。選項：

- **A：重抓照舊，重排時沿用沒變的子樹**。新舊兩棵抓到的樹照位置比對，一樣的子樹（連同 viewport 和 `<use>` 給的大小）直接拿上一次排好的 `SvgNode`。`SvgFragment` 的子節點要從各自擁有改成共用（`Arc`），`paint` 和 hit test 讀它的地方跟著改型別。debug build 從頭排一次比對。估計省重排的三分之二，約 4 ms（這個 suite 的 5%）。
- **B：A 加上只重抓變了的元素**。要知道 `<svg>` 底下哪些元素變了（DOM 那一側的 dirty 資訊），範圍大得多；多省的上限是平移那 10 次的重抓，約 2 ms。
- **C：不做**，留給把 SVG 元素做成 box tree 裡各自的盒子（Blink 的 `LayoutSVG*`）的另一份 RFC，重抓、重排和 paint 的重畫一起解決。

選了 A（「已決定的事項」第 6 條），做完量了之後不採用（第 8 條）：Stockcharts −3.4%（約 2.6 ms，各 6 輪，區間不重疊），其他 suite 沒有變化。換來的是 SVG 排版多一層和上一次逐節點比對的機制、一條之後要守的規則（節點排出來的東西只能來自來源、viewport 和 `<use>` 的大小）和 `paint` 的 pre-paint 連帶的一處修改；這個 suite 和 Chrome 差 15 ms，這一段補六分之一，不夠換。程式已還原，下面是做過的那一版，之後要再做（或把 SVG 元素做成各自的盒子）時不用從頭查。

做過的那一版：

- **上一次的結果在哪**：`SvgFragment` 記著它是從哪一份 `SvgSource`、在多大的 content box 裡排的（`from`，不算在它的相等比較裡）。建 `<svg>` 盒子的 fragment 時，盒子留著的上一個 fragment 的 `SvgFragment` 就是上一次的結果，不另外存狀態。來源是同一份、大小也相同時整個沿用。
- **比對**：一趟由下往上。每個節點先排子節點（子節點各自決定沿用或重排），自己在「除了子節點以外和上一次同位置的來源相同」（`SourceNode::same_but_children`：元素、樣式、種類和屬性、paint server、clip）而且每個子節點都是上一次的那一個時沿用，否則重排。樣式只比是不是同一份：樣式引擎重算出相同的樣式時留著原本那一份（試過 class、屬性、`style` 屬性和祖先的規則，重算後相同的都是同一份），所以不做深比對；哪天不是同一份了，只是少沿用，結果不會錯。
- **所在的 viewport**：子節點是在 parent 給的 viewport 和 `<use>` 給的大小裡排的（`SourceNode::below`：`<g>` 原樣傳下去，`<use>` 加上它的 `width` 和 `height`，巢狀的 `<svg>` 和 `<symbol>` 換成自己的 viewport）。新舊算出來的不同時，底下的節點都沒有可沿用的；所以 `<g>` 換了 `transform` 只重排它自己，巢狀的 `<svg>` 換了 `x` 只重排它自己、換了 `width` 連同底下的。最外層有 `viewBox` 時，盒子改變大小只換 `content_transform`。
- **照位置**：第 i 個子節點只和上一次的第 i 個比。中間插入或移除一個元素，它後面的兄弟都重排（Stockcharts 的平移和縮放沒有這種情況；照元素比對要多一張表）。
- **沒有沿用的情況**：`<svg>` 自己的樣式或屬性改變時盒子是重建的，沒有上一個 fragment。
- **型別**：`SvgFragment::children` 和 `SvgNodeKind::Container`、`Hidden` 的子節點是 `Vec<Arc<SvgNode>>`。`paint`、hit test、intersection 和 `svg_geometry` 讀它們的地方只改了型別。
- **pre-paint**（`paint`）：它用節點的位址記每個 SVG 節點的狀態。節點共用之後，盒子的上一個 fragment 和新的 fragment 有同一個位址的節點：放掉上一個時不能把這一次 pre-paint 剛走到的清掉，所以每筆狀態多記是哪一次 pre-paint 走到的（`SvgState::epoch`），只清不是這一次的。現在的走訪都是先放掉舊的再走新的，這個情況只有測試裡手動搬 fragment 才做得出來；留著是因為漏了的後果是 hit test 找不到狀態而 panic。
- **交叉檢查**（debug build）：帶著上一次的結果排完，再不帶地從頭排一次，比對整個結果相同。

### 第 5 段：巢狀的 flexbox

不採用（「已決定的事項」第 7 條）。量到的和做過的一版留在這裡，之後要再做時不用從頭查。

**量到的**（2026-12-07，NewsSite-Next 跑兩個 iteration，暫時的計數，數字在 `progress.md`）：323 次排版裡 `lay_out_box` 被呼叫 76294 次、13841 個盒子次（一個盒子平均 5.5 次）；flex 容器 8410 個次、54121 次呼叫（平均 6.4 次），其中真的排版只有 7198 次，其餘都是量大小。沒有任何一次是輸入完全相同的：taffy 的快取對相同的輸入是有效的。13 次的那種容器，輸入是同樣的四種量法（max-content 的寬、min-content 的寬、給定可用寬度下的寬、給定寬度下的高）各用三種「可用高度」（全部、沒有、一個定值）做一遍，再加最後的排版。可用高度不同是因為上層的 flex 容器量 item 時把自己的可用高度傳下去，taffy 的 block 量子節點的寬度時傳的是「沒有」、排版時傳的是「全部」；而多數盒子量出來的大小不看它。

**做過的一版**（沒有 commit）：`BoxTree::compute_box` 進 taffy 的快取之前，只量大小（`ComputeSize`）、高度未知、不在共用的 block formatting context 裡的呼叫，盒子量出來的大小不跟著可用高度變時，把可用高度換成「全部」（`MaxContent`）：三種可用高度共用一個快取的 key，往下傳的也是同一個值。

盒子跟著什麼變是 `BlockDependence`（Blink 的 `MinMaxSizesResult::depends_on_block_constraints`；Blink 是各演算法算的時候自己設，taffy 不回報，所以從盒子和子節點判斷，不確定的都當成會）：

| | 寬度跟著給它的高度 | 寬度跟著可用高度 | 高度跟著可用高度 |
| --- | --- | --- | --- |
| grid、垂直的書寫方向（目前沒有） | 會 | 會 | 會 |
| replaced、照 replaced 算大小的控制項、有 taffy 的比例的盒子、table | 會 | 不會 | 不會 |
| 行內內容的盒子 | 它的 atomic inline 或 float 有百分比的 `height`、`min-height`、`max-height` 時會 | 不會 | 不會 |
| 其他不是 flexbox 的盒子（block） | 不會 | 不會 | 不會 |
| 會換行的 flexbox | 會 | 會 | 會 |
| 不換行的 flexbox | 有 item「寬度跟著給它的高度」而且 flexbox 會給它高度時會 | 同左，或有 item 會 | column 會；有 item 會時會 |

flexbox「會給 item 高度」：row 裡是自己的 `height` 不是長度的 item（會被 stretch）；column 裡是每個 item（照 main size 分配）。out-of-flow 的子節點不算。block 不往下看：taffy 的 block 量寬度時不把自己的高度和可用高度傳給子節點（量子節點時 parent size 是空的，可用高度是固定的值）。

量寬度的呼叫看第二欄，量高度（或兩者）的看第二、三欄。判斷的結果留在盒子上（`LayoutBox::block_dependence`），和 taffy 的快取一起在 `mark_needs_layout` 清掉：它讀的東西（盒子和子節點的樣式、內容）改變時盒子本來就會被標成要 layout。

它的交叉檢查（debug build）：每次換掉可用高度而結果不是從快取拿的，再用原本的可用高度量一次，這一次底下所有盒子也都照原本的量（不換），比對要的那一軸完全相同；這一次不算進計數。它在底下的盒子的 taffy 快取裡留下的結果是帶著原本的可用高度存的：不跟著可用高度的盒子不會再被這樣問到，跟著的盒子被這樣問到時拿到的也是對的結果。每次 layout 之後另外比對每個盒子留著的判斷和現在找到的相同。

**放行多少**（NewsSite 兩個 suite 各兩個 iteration，數字在 `progress.md`）：可以換的呼叫（只量大小、高度未知、可用高度不是全部）約一半被換掉，flex 容器每次排版被量的次數從 6.5 次降到 3.6 次。沒放行的是 column 的高度和會換行的 flexbox、以及裝著它們的 flexbox。上限（不管對不對一律換）是 NewsSite-Next −7.2%、NewsSite-Nuxt −6.0%，只換量寬度的呼叫的上限是 −4.4% 和 −4.2%。

**為什麼不採用**：實驗版量到的是 NewsSite-Next −2.2%、NewsSite-Nuxt −4.1%（各約 1.5 到 2 ms），其他 suite 沒有。換來的是一條照 taffy 內部現在的行為寫的規則（約 270 行，含兩個交叉檢查）：taffy 不回報盒子跟著什麼，所以每次加會讓大小跟著高度變的 layout 功能（`aspect-ratio`、垂直的書寫方向、grid 的改動）或更新 taffy 的 fork 時都要回來看；判斷漏了的後果是 release build 的尺寸錯，只有 debug build 的交叉檢查在測試踩到時抓得到。前兩段是「同樣的結果算得比較省」，這一段是多一份要一直跟著 taffy 維護的知識，效益不夠。

### 第 6 段：layout 之後只查捲動過的容器

收尾時的取樣（`progress.md` 的「整份做完時（2026-12-07）」）：每次 layout 之後 `ScrollState::clamp` 走過整棵 fragment tree、替每個 scroll container 建一個 scroller（`renderer` 的 `scroll::container_nodes`），20 個 suite 合計自己 5.8 ms、連同問每個容器的 scrollable overflow 是 8.1 ms。它要的只是「有 offset 的容器現在能捲多遠」，而絕大多數的 layout 之後沒有任何容器有 offset。選項：

- **A：fragment 上記「底下有沒有 scroll container」**（和 `sticky_below` 同一種做法），走訪跳過沒有的子樹。三個呼叫的地方（layout 之後、script 捲動一個元素、compositor 交回的位移）都變快；每個 fragment 多一個旗標，`overflow: hidden` 的盒子也是 scroll container，有它們的頁面照樣要走到每一個。
- **B：沒有容器有 offset 時不走**。三行，沒有新的狀態；但只要有一個容器捲過，每次 layout 之後還是走整棵。
- **C：只查有 offset 的容器，每個從 box tree 的索引直接找到它的 fragment**（`BoxTree::fragment_of`，沿著盒子的連結往下，和 script 問幾何用的同一條路）。沒有新的狀態；成本是「捲過的容器數 × 樹的深度」，沒有容器捲過時什麼都不做。Blink 也不走樹：每個 `PaintLayerScrollableArea` 在自己的 `UpdateAfterLayout` 裡 clamp 自己。

選了 C（「已決定的事項」第 10 條）；量了之後留（第 11 條）：整套 Speedometer 合計 764.1 → 757.4 ms，20 個 suite 裡 15 個變快。

做成的樣子：`ScrollState::clamp` 多拿 box tree；對每個有 offset 的容器，用 `fragment_of` 找它自己的盒子的 fragment，是 scroll container 就 clamp，不是（或沒有盒子）就丟掉它的 offset。另外兩個呼叫的地方（script 捲動一個元素、compositor 交回位移）照舊走整棵：它們是每次捲動一次，不是每次 layout 一次，而且那時 box tree 可能在上一次 layout 之後改過，`fragment_of` 要求沒改過。

和走訪不同的一點：走訪看到的是「node 是這個元素的每個 fragment」，`fragment_of` 找的是元素自己的盒子。debug build 在有容器有 offset 時照舊走一遍、比對每個容器查到的 scroller 相同（`assert_scrollers_as_walked`）。

### 測試

- 第 1 段是快取：debug build 的交叉檢查（存的值對現在的走法），加進 `docs/testing.md` 的清單；每種會讓內容伸出去或被裁掉的情況（裁切、layout containment、fixed、out-of-flow、行、空的盒子、`rtl`）要有走到的測試，跑 mutation test。
- 第 2 段不改行為：既有的 `layout`、`paint`、`renderer` 測試、reftest、相關的 WPT 目錄（`css/css-overflow`、`css/cssom-view`、`css/css-flexbox`、`css/css-position`、`css/css-tables`）一直通過；mutation test 找到三個原本沒有測試守的行為，各補了測試。
- 沒有採用的第 3 段留下一個測試（range 的 thumb 的位置直接從 fragment 讀）。
- 量測：「已決定的事項」第 3 條。

### 分階段

1. scrollable overflow 存在 fragment 上：留。
2. 建 fragment 和釋放盒子：留。
3. `lay_out_box` 的小事：不採用（已決定的事項第 7 條）。
4. SVG 的子樹：做完量了，不採用（第 8 條）。
5. 巢狀的 flexbox：做過一版，不採用（第 7 條）。
6. layout 之後只查捲動過的容器：收尾時加的（第 10 條），留（第 11 條）。

順序照「原因清楚、範圍小」排，可能要動第三方 fork 的排在最後；第 5 段實際上先於第 4 段做。

## 缺點

- 每個 fragment 多一個欄位，建 fragment 時多算一次（原本沒有人問的 fragment 也算）。
- 留下的三段在 Speedometer 上量得到的是第 1 段和第 6 段；box layout 剩下的差距（巢狀的 flexbox 和 SVG）這份沒有解決。JS 和 DOM 的差距更大，這份排在前面是因為原因集中、範圍清楚。

## 理由和其他做法

- **只做 `extend_overflow`**：一個函式就是差距的一半，做完這一類剩 +7 左右。其餘四處列在裡面是因為取樣已經指到函式，但每一段都可以在開始前決定不做。結果留下的就是它和第 2 段。
- **先做 DOM**：差距是兩倍，也集中在幾個函式；但動的是 `dom` 的資料結構，和 GC 的配置連在一起。排在這份之後。

## 先例

Chromium（2026-12-04 的 `main`）：

- scrollable overflow：layout 時由 `ScrollableOverflowCalculator` 從子 fragment 合起來，存在 `LayoutBox` 的 overflow 資料和 `PhysicalBoxFragment` 上；之後只有子孫的 overflow 變了才沿著 containing block 鏈重算（`RecalcScrollableOverflow`）。照做的是「建的時候算、存在 fragment 上」；不照做的是另外一條重算的路——我們的 fragment 變了就重建，不需要。
- flexbox：每個盒子的 `LayoutResult` 照 constraint space 快取，量寬度有另一份 min/max 的快取；輸入不同但結果相同的情況由 `CalculateSizeBasedLayoutCacheStatus` 判斷命中。
- SVG：`LayoutSVG*` 是一般的 layout object，各自標 dirty。

## 已決定的事項

1. （2026-12-07）方向和分段照這份：box layout 先做，照取樣找到的五處一段一段來，每一段開始前只決定那一段的事。不選「只做 `extend_overflow`」和「先做 DOM」（「理由和其他做法」）。
2. （2026-12-07）第 1 段選 A：建 fragment 時把「連同不裁切的內容伸到哪裡」算好、存成欄位（Blink 的做法）。不選「用到才算、記在 fragment 上」（B）：要在跨 thread 共用的不可變資料上放一個執行時才填的格子，第一次問還是整棵走一遍。不選「fragment 不動、三個呼叫的地方各自快取」（C）：三份快取各要知道什麼時候作廢，巢狀 scroller 重複走的問題還在。加法順序和原本不同造成的差，照第 1 段寫的確認。
3. （2026-12-07）量測：每一段做完量 Speedometer 的 NewsSite-Next、NewsSite-Nuxt、React-Stockcharts-SVG、TodoMVC-Svelte-Complex-DOM、Perf-Dashboard（`bench.py speedometer --suites … --against 前一步`）；開始前和整份做完各量一次整套。blink-perf `layout/` 的頁在第 1 段開始前挑，挑了哪幾頁記在 `progress.md`。數字記在 `progress.md`。
4. （2026-12-07）巢狀的 flexbox 排到最後一段，到那時量了次數再決定怎麼做：它是五處裡唯一可能要改 taffy 的 fork 的，其餘四處都在 machopo 自己的程式裡，先做完。草稿原本把它排在第 2 段（照估計的效益）。
5. （2026-12-07）巢狀的 flexbox 選 A：在 machopo 這一側，量大小時不看可用高度的盒子用同一個可用高度去查快取，不改 taffy 的 fork。不選「改 taffy，量 item 時不把可用高度傳下去」（B）：一樣要知道盒子看不看可用高度，而那只有 machopo 知道，fork 上多一個不好送上游的修改。不選「改 taffy，min-content 和 max-content 一趟算完」（C）：要動三個演算法的介面。先於 SVG 做：量到的上限比較大（NewsSite 兩個 suite 各約 −6% 到 −7%）。
6. （2026-12-07）SVG 的子樹選 A：重抓照舊，重排時沿用和上一次相等的子樹，排在巢狀的 flexbox 之後做。不選「再加上只重抓變了的元素」（B）：要 DOM 那一側的 dirty 資訊，範圍大得多，多省的上限約 2 ms。把 SVG 元素做成各自的盒子留給另一份 RFC。排好的 SVG 節點改成共用（`Arc`）：沒變的子樹要被新舊兩棵結果共用，和 box fragment 沿用子節點是同一種情況。
7. （2026-12-07）第 3 段和第 5 段不採用，直接做第 4 段，做完量了再決定第 4 段留不留。第 3 段（slider 的 thumb）量不到效益，程式還原、測試留著。第 5 段做過一版、沒有 commit：實驗版量到 NewsSite 兩個 suite −2.2% 和 −4.1%，但要多一條照 taffy 內部行為寫的規則，之後每次動 layout 或更新 taffy 都要跟著維護，漏了是 release build 的尺寸錯；效益不夠換這個負擔（第 5 段的「為什麼不採用」）。第 5、6 條裡「第 5 段先於第 4 段做」因此不再適用。
8. （2026-12-07）第 4 段不採用。做完量到 React-Stockcharts-SVG −3.4%（75.4 → 72.8 ms），其他 suite 沒有變化；多出來的機制和 `paint` 連帶的修改換這 2.6 ms 不值得。程式還原（`f6af2a4f` 是做過的那一版）。這份 RFC 留下的是第 1、2 段。
9. （2026-12-07）第 1、2 段都留，RFC 收在這裡。第 1 段是唯一在 Speedometer 上量得到的，省的是重複的走訪，做法和 Blink 相同。第 2 段在 Speedometer 上分不出來，但 blink-perf 釋放盒子的兩頁快 15% 和 6%，沒有加新的機制或要守的規則，所以也留。不選「整份放棄」：之後要從底層改的兩個方向（「之後的可能」的第二、三項）動的是 taffy 和 SVG，和這兩段不重疊。
10. （2026-12-07）加第 6 段：layout 之後找捲動容器不走整棵（使用者要求加在這份裡）。做法選 C：只查有 offset 的容器，從 box tree 的索引找它的 fragment。不選「fragment 上加旗標」（A）：多一個要維護的狀態，而且 `overflow: hidden` 的盒子多的頁面還是要走到每一個。不選「沒有容器有 offset 時不走」（B）：有一個捲過的容器就回到走整棵。做法是實作時選的，沒有先列給使用者；做完量了由使用者決定留不留。
11. （2026-12-07）第 6 段留：整套 Speedometer 合計快 6.7 ms（幾何平均 −1.0%），沒有新的狀態。做完後沒有再照種類取樣一次（使用者決定不用），所以 box layout 和「other」各類的數字是第 6 段之前的；整套的時間是第 6 段對前一步量的。

## 待決定

沒有。

## 之後的可能

第 1、2 段做完後的取樣（第 6 段之前；數字在 `progress.md`）：20 個 suite 的 box layout 差 Chrome 7.2 ms，都在三個 suite（React-Stockcharts-SVG +5.2、NewsSite-Nuxt +2.3、NewsSite-Next +1.4；其他 suite 合計比 Chrome 少），原因是下面的第二、三項，都要從底層改，不是再找熱點。

- script 捲動一個元素、compositor 交回容器的位移時仍走過整棵 fragment tree 找 scroll container（`renderer` 的 `scroll::container_nodes`；第 6 段只改了每次 layout 之後的那一次）。每次捲動一次，取樣裡看不到；要改的話先確定那時 box tree 和上一次 layout 一致。
- **內容的大小（min-content、max-content）變成每個盒子算一次、存起來的結果**。taffy 把量大小當成帶著各種可用空間的一般呼叫，同一個 flex 容器一次排版被問 6 到 13 次；Blink 每個盒子算一次 `MinMaxSizes`（NewsSite 兩個 suite 上 Chrome 算它只花 0.8 和 0.5 ms）。NewsSite 兩個 suite 的 box layout 比 Chrome 多 1.5 和 3.4 ms，第 5 段量到的上限是 4.7 和 3.2 ms。要改 taffy 的 fork 裡 flexbox 演算法問 item 大小的方式，寫成能送上游的樣子；還沒有設計，先做的是讀 taffy 為什麼問這麼多次、Blink 怎麼只算一次。和第 5 段做過的那一版不同的是，這是拿掉重複的工作，不是在 machopo 這一側加一條跟著 taffy 走的規則。
- **SVG 的元素變成持久的、各自標 dirty 的物件**（Blink 的 `LayoutSVG*`），取代「有變動就整棵重抓」：抓來源、排版、畫三步都只做變了的部分。React-Stockcharts-SVG 上 SVG 是 6.8 ms，Chrome 是 2.1 ms。要重寫 `layout` 的 SVG 那幾個檔；第 4 段做過的那一版只處理了三步裡的排版。
- **巢狀的 flexbox 的小項**（第 5 段沒有採用；要再做時）：(1) 做過的那一版沒放行 column 的高度：「全部」和「沒有」兩種可用高度在 taffy 的 flexbox 裡走同一條路，只有定值的不同，把「跟著可用高度」分成這兩層可以多放行 column（多兩個旗標；row 把「沒有」換成 item 的 `min-height`、「全部」換成 `max-height` 傳下去，所以要連 item 有沒有這兩個值一起看）。(2) taffy 的 block 量子節點寬度時傳的可用高度是「沒有」（`determine_content_based_container_width`），排版時是「全部」：改成一樣就少一種，是 fork 上一行的修改，不需要 machopo 這一側的規則，效益沒有量過。(3) 行內內容的盒子只量寬度、高度未知的結果不進 taffy 的快取（量出來高度是 0，被當成 margin 會穿過去的盒子，taffy 不快取這種結果）：每次重算，但內容的寬度是留著的，所以便宜；NewsSite 兩個 suite 各兩個 iteration 有 3696 次這樣的重複。
- 建 box tree（`set_content`、`collect`、`walk_element`、`build_block`、`taffy_style`）：做完後的取樣裡 NewsSite 兩個 suite 合計 5.0 ms，Chrome 建和拆 layout tree 約 3.5 ms（照函式名分的，只是大概）。差距不在這裡。
- relayout boundary（大小不受內容影響的盒子不往祖先標）：沒有量過在 Speedometer 上值多少；扣掉內容的大小和 SVG 那兩項，box layout 沒有剩下的差距。
- out-of-flow 的排版。
- DOM 那一類（照 id 查屬性、插入時的連結、名稱的查找、form 的關聯）。

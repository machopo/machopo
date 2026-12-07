# RFC 0167：box layout 的效能

- 開始日期：2026-12-07
- 狀態：🚧 已排程：2026-12-07（第 1 到 3 段做完；接著第 5 段、第 4 段）
- 細節：無（還沒有需要分出去的）
- 進度：`progress.md`

## 摘要

Speedometer 上 box layout 一類是 machopo 72 ms、Chrome 57 ms（+15）。差距不是平均分散的：三個 suite（NewsSite-Next、NewsSite-Nuxt、React-Stockcharts-SVG）佔了 +14，而且集中在少數幾個函式。這份 RFC 照取樣找到的五處一段一段做：scrollable overflow 存在 fragment 上、不每次重走；建 fragment 和釋放盒子時少複製、少動計數；`lay_out_box` 裡每個盒子都付的幾件小事；SVG 的子樹不整個重抓；可能要改 taffy 的 fork 的那一處（巢狀的 flexbox 重複排了幾次）排在最後，量了再決定。每一段開始前只決定那一段的事。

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

要解決的 `docs/limitations.md` 裡的限制：「CSS 和 layout」的「文件大小和捲動容器的 scrollable overflow 每次 layout 都走過整棵 fragment tree」（第 1 段；做完後那一條改寫成還留著的部分：找捲動容器的那一趟仍走整棵）。

## 設計概要

對之後改 layout 的人：

- 要知道一個盒子的內容伸到哪裡，讀它的 fragment 上存的值；新增會讓內容伸出去的東西（新的 fragment 種類、新的裁切規則）時，改的是建 fragment 時算那個值的一個地方。
- 其餘四處是內部的做法，介面不變。

網頁看不到差別。

## 詳細設計

每一段開始前才決定那一段的事；這裡寫的是每一段要回答的問題和目前看到的選項。

### 第 1 段：scrollable overflow 存在 fragment 上

每個 `BoxFragment` 建好時子孫的 fragment 都已經在了，所以「這個 fragment 連同它不裁切的內容，從它自己的原點伸到哪裡」可以在建的時候由子節點的值合起來，之後問的人只看一層。選項：

- **A：建 fragment 時算好、存成欄位**（Blink 的做法）。問的時候 O(子節點數)。每個 fragment 多 16 byte（四個 `f32`），或只在伸出自己的 border box 時才存。沒變的子樹的 fragment 是重用的，值跟著重用。
- **B：用到才算、算了記在 fragment 上**。沒有人問的 fragment 不付成本；但 fragment 是跨 thread 共用的不可變資料，要放一個執行時才填的格子，而且第一次問還是整棵走一遍。
- **C：fragment 不動，三個呼叫的地方各自在一次更新裡只算一次**。改動最小，但三個地方各有一份快取、各要知道什麼時候作廢，巢狀 scroller 重複走的問題也還在。

選了 A（「已決定的事項」第 2 條）。

做成的樣子：`BoxFragment::reach`（`layout` 裡才看得到的欄位，16 byte）是盒子從自己 border box 的原點伸到哪裡：自己的 border box（有面積時）、不裁切時加上它的行和每個子 fragment 的 `reach`（搬到子節點的位移上）；fixed 到 viewport 的是「哪裡都不到」，用一個加了不會變的值表示（左、上是正無限大，右、下是負無限大），不用 `Option`。建 fragment 的三個地方（`BoxTree::fragment` 和 SVG 圖片的兩個）都經過同一個函式 `Reach::of_box`。`extend_overflow` 變成讀這個值、搬到被問的原點，呼叫它的地方（scrollable overflow、文件的大小、scroll anchoring）都不用改。

加法的順序：原本的算法從被問的那個 fragment 開始一路把位移加下去，現在是每一層先算相對自己的、再加上自己的位移，`f32` 加法的順序不同，結果可能差在最後幾個 bit。debug build 留著原本的走法當交叉檢查（`assert_reach_as_walked`），容許途中最大座標的萬分之一：比深的樹累積的捨入大得多，比任何漏掉的盒子或行小得多。`scrollWidth` 這類結果有沒有因此變，靠 WPT 的 `css/cssom-view`、`css/css-overflow` 確認（沒有變）。

### 第 5 段：巢狀的 flexbox 排了幾次

排在最後（「已決定的事項」第 4 條）。先量、再決定。加計數（只在 debug 或測試用的計數裡）：一次更新裡每個 flex container 的 `compute_flexbox_layout` 被呼叫幾次、各是什麼輸入（已知的寬高、可用空間、只量還是真的排）、taffy 的快取中了幾次；對 NewsSite 的頁面看分佈。可能的結果和對應的做法：

- 同樣的輸入被算了不只一次：快取的鍵或容量的問題，修快取。
- 輸入不同、但其中幾種的結果可以從另一種推出來（例如 max-content 的寬度剛好不超過可用寬度時，兩次排版一樣）：照 Blink 的 `LayoutResult` 快取命中的規則（`CalculateSizeBasedLayoutCacheStatus`）放寬。
- 每一層真的要排兩種輸入：巢狀 n 層是 2 的 n 次方，要改成量寬度時不排版（taffy 的 fork 已經對不換行的 column flexbox 這樣做）。

### 第 2 段：建 fragment 和釋放盒子

沒有要選的大做法（2026-12-07 開始前看過：改的都在兩個函式裡面，介面和資料結構不變），照最單純的做：

- **釋放盒子**（`BoxTree::release`）：空出來的位子填 `LayoutBox::vacant`，不是 `LayoutBox::new`：沒有人排它，所以樣式不轉成 taffy 的（`taffy::Style::DEFAULT`）；它的樣式是樹自己留的一份（`BoxTree::vacant_style`），不是 layout view 的。layout view 的樣式也是 fragment 的樣式，compositor 那一側拿著 fragment，計數是別的 thread 也會動的；樹自己的那一份只有 main thread 動。
- **建 fragment**（`BoxTree::fragment`）：子節點的順序（in-flow、inline formatting context 的 float、它是 containing block 的 out-of-flow 盒子）排進一個陣列，不再經過 partition 的兩個、串起來的一個和複製的 `absolute`；`FragmentLink` 的陣列先留好大小。五次配置變兩次。
- **不動的**：拿沿用的子 fragment 和樣式時的計數加一（合計約 2.2 ms）。fragment 是不可變、共用子節點的樹，parent 重建就要再拿一次每個子節點；要省得改 fragment 怎麼擁有它的子節點和樣式，不在這份的範圍。

### 第 3 段：`lay_out_box` 的小事

- **slider 的 thumb**（`place_slider_thumbs`，做了）：每個排好的盒子都經過這裡，原本先算書寫方向和內距、複製一份子節點的清單，再看有沒有 thumb。改成照索引看子節點，碰到第一個 thumb 才算那些。沒有新的狀態。
- **照 `order` 排子節點**（`order_children`，不做）：flex 和 grid 容器每被量一次就讀一次每個子節點的 `order`，一次排版裡同一個容器會被量好幾次。要省就要記「這一次排版排過了」（樹上一個序號、每個盒子一個欄位），或記「子節點和它們的 `order` 沒變」（每個改樣式、改子節點的地方都要跟著作廢）。取樣裡它約 0.6 ms（整個 Speedometer 的千分之一不到），不值得多一份要維護的狀態；Blink 的 `FlexChildIterator` 也是每次排版讀一次。

### 第 4 段：SVG 的子樹

2026-12-07 量的（Stockcharts 跑兩個 iteration，暫時的計數，數字在 `progress.md`）：一個 iteration 重抓 26 次，約 15400 個節點次；平移的 10 次每次 723 個節點裡 721 個和上一次完全相同，縮放的 16 次約三到四成相同；照節點數算，約三分之二的重排是在重算沒變的東西。取樣裡重抓（`SvgSource::capture`）4.9 ms、重排（`SvgSource::lay_out`，在建 fragment 時）5.9 ms。

重排是「抓到的節點、viewport 的大小、`<use>` 給的大小」的純函式（文字在抓的時候就 shape 好了，paint server 和 clip 的來源也抓在節點裡），所以可以照相等沿用。選項：

- **A：重抓照舊，重排時沿用沒變的子樹**。新舊兩棵抓到的樹照位置比對，一樣的子樹（連同 viewport 和 `<use>` 給的大小）直接拿上一次排好的 `SvgNode`。`SvgFragment` 的子節點要從各自擁有改成共用（`Arc`），`paint` 和 hit test 讀它的地方跟著改型別。debug build 從頭排一次比對。估計省重排的三分之二，約 4 ms（這個 suite 的 5%）。
- **B：A 加上只重抓變了的元素**。要知道 `<svg>` 底下哪些元素變了（DOM 那一側的 dirty 資訊），範圍大得多；多省的上限是平移那 10 次的重抓，約 2 ms。
- **C：不做**，留給把 SVG 元素做成 box tree 裡各自的盒子（Blink 的 `LayoutSVG*`）的另一份 RFC，重抓、重排和 paint 的重畫一起解決。

目前的看法：A，排在第 5 段之後（第 5 段量到的上限比較大）。

### 第 5 段：巢狀的 flexbox 排了幾次

2026-12-07 量的（NewsSite-Next 跑兩個 iteration，暫時的計數）：323 次排版裡 `lay_out_box` 被呼叫 76294 次、13841 個盒子次（一個盒子平均 5.5 次）；flex 容器 8410 個次、54121 次呼叫（平均 6.4 次），其中真的排版只有 7198 次，其餘都是量大小。**沒有任何一次是輸入完全相同的**：taffy 的快取對相同的輸入是有效的。照巢狀深度：第 0 層 1.0 次，第 3 到 6 層約 5 次，第 7、8 層約 9 次，最多 13 次。

13 次的那種容器，輸入是同樣的四種量法（max-content 的寬、min-content 的寬、給定可用寬度下的寬、給定寬度下的高）各用三種「可用高度」（max-content、min-content、一個定值）做一遍，再加最後的排版。可用高度不同是因為上層的 flex 容器量 item 的 flex base size 時把自己的可用高度當成 item 的可用 cross 空間傳下去（taffy 的 `determine_flex_base_size`）；而水平書寫的盒子多數寬度不看可用高度。把「只量大小、高度未知」的呼叫的可用高度當成一樣，76297 次呼叫剩 55339 次（−27%）。

上限（把這一類的可用高度一律換成 max-content，不管對不對，只為了看最多省多少；`--against` 各 3 輪）：NewsSite-Next 65.0 → 60.3 ms（−7.2%）、NewsSite-Nuxt 53.7 → 50.5 ms（−6.0%）。Chrome 是 63.5 和 49.9。

選項：

- **A：machopo 這一側，量大小時不看可用高度的盒子用同一個可用高度**。在 `BoxTree::compute_box` 進 taffy 的快取之前，「只量大小、高度未知」而且盒子和它底下都沒有會讓大小跟著可用高度變的東西時，把可用高度換成固定的一個值：快取就中了，往下傳的也是同一個值。不改 taffy 的 fork。要有一個保守的判斷（哪些盒子的大小會看可用高度：會換行的 column flexbox、垂直書寫、grid、multicol、aspect-ratio…先全部當成會），和它在子樹上的彙總（盒子上一個旗標，子樹裡有就往上標；只會多標、不會少標）；debug build 在每次換掉時用原本的輸入再算一次比對，判斷漏了什麼，測試和 WPT 踩到就當場失敗。
- **B：改 taffy，量 item 的 flex base size 時不把可用高度傳下去**。一樣需要知道 item 的大小看不看可用高度，而那是 machopo 這一側才知道的事；fork 上多一個不容易送上游的修改。
- **C：改 taffy，min-content 和 max-content 一趟算出來**（Blink 的 `MinMaxSizes`）。能再少一批呼叫（剩下的平均 4.7 次裡的兩次），但是是 flexbox、block、grid 三個演算法的介面的改動。
- **D：不做**。

目前的看法：A。判斷哪些盒子會看可用高度、旗標放哪裡，在這一段開始時列出來。

### 測試

- 第 1 段是快取：debug build 的交叉檢查（存的值對現在的走法），加進 `docs/testing.md` 的清單；每種會讓內容伸出去或被裁掉的情況（裁切、layout containment、fixed、out-of-flow、行、空的盒子、`rtl`）要有走到的測試，跑 mutation test。
- 其餘各段不改行為：既有的 `layout`、`paint`、`renderer` 測試、reftest、相關的 WPT 目錄（`css/css-overflow`、`css/cssom-view`、`css/css-flexbox`、`svg`）要一直通過；第 5 段的計數寫成測試守著次數。
- 量測：「已決定的事項」第 3 條。

### 分階段

1. scrollable overflow 存在 fragment 上。
2. 建 fragment 和釋放盒子。
3. `lay_out_box` 的小事。
4. SVG 的子樹（在第 5 段之後做：已決定的事項第 6 條）。
5. 巢狀的 flexbox。

每一段做完可以單獨 merge。順序照「原因清楚、範圍小」排，可能要動第三方 fork 的排在最後。

## 缺點

- 每個 fragment 多一個欄位，建 fragment 時多算一次（原本沒有人問的 fragment 也算）。
- 第 5 段可能要改 taffy 的 fork，fork 上多一個要維護的修改。
- 五處加起來最多約 +15 ms 裡的十來 ms；JS（+63）和 DOM（+33）的差距更大，這份排在前面是因為原因集中、範圍清楚。

## 理由和其他做法

- **只做 `extend_overflow`**：一個函式就是差距的一半，做完這一類剩 +7 左右。其餘四處列在裡面是因為取樣已經指到函式，但每一段都可以在開始前決定不做。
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

## 待決定

沒有。

## 之後的可能

- 每次 layout 之後找捲動容器（`renderer` 的 `scroll::container_nodes`）仍走過整棵 fragment tree，自己約 1.9 ms（取樣裡算在「其他」，不在 box layout）：fragment 上記「底下有沒有捲動容器」就能跳過沒有的子樹，和 `sticky_below` 同一種做法。
- 建 box tree 的成本（`set_content`、`collect`、`walk_element`、`build_block`、`taffy_style`，合計約 9 ms）。
- out-of-flow 的排版。
- DOM 那一類（照 id 查屬性、插入時的連結、名稱的查找、form 的關聯）。

# RFC 0177：paint 這一側的成本：哪些捲動容器成為 layer

- 開始日期：2026-12-08
- 狀態：🚧 已排程：2026-12-08
- 細節：`details.md`；進度：`progress.md`

## 摘要

Speedometer 上 layout 之後的工作（pre-paint、記錄 display item、分 layer、給 compositor 的區域）machopo 和沒有 PGO 的 Chromium 差不多，約 60 對 58 ms；machopo 的 pre-paint 少一半以上，被後面三項吃回去。其中最大的一項（每次 paint 之後重算 scroll hit test 的區域，10.9 對 0.5 ms）量下來不是演算法的問題，是 layer 太多：machopo 讓每個有東西可捲的捲動容器都成為 layer，連 `overflow: hidden` 這種使用者捲不動的也是，TodoMVC 的一頁因此有一百個容器是 layer；Chromium、WebKit 和 Firefox 都只讓使用者捲得動的走 compositor 的捲動。

這份 RFC 分段做，每段量過才留。第 1 段：**只有使用者捲得動的容器成為 layer**（三家的規則），不加機制、少一條和 Chrome 不同的限制。之後的兩段（分 layer 和 raster invalidation、記錄 display item）等第 1 段做完重新取樣再決定做不做。

## 動機

2026-12-08 的取樣（20 個 suite 各 5 個 iteration，計時區間裡 renderer 的 main thread，machopo 對 Fedora 的 Chromium 158，各用自己的時間）照階段算（一個階段底下的樣本都算它的）：

| 階段（ms） | machopo | Chromium |
| --- | ---: | ---: |
| pre-paint（Chromium 連同它之前更新 `PaintLayer` 旗標的那一步 11.1） | 7.1 | 24.5 |
| 記錄 display item | 26.3 | 20.4 |
| 分 layer、raster invalidation | 13.2 | 7.7 |
| scroll hit test 和 frame 歸屬的區域 | 10.9 | 0.5 |
| 一個 frame 裡的其他 | 2.6 | 4.4 |
| 合計 | 60.1 | 57.5 |

區域的那 10.9 ms（`main_thread_scroll_hit_test_region` 8.9、`frame_attribution_region` 2.0）集中在 TodoMVC-WebComponents 和 TodoMVC-Vue，正好是對 Chrome 比值最高的兩個 suite。在這兩個 suite 上印出它的輸入（`details.md` 的「區域那一趟的輸入」）：

- TodoMVC-WebComponents 的一次 paint：205 個 scroll node，其中 **102 個是 layer**，517 個 hit test chunk。102 個裡只有一個是使用者捲得動的（suite 的 iframe 的 viewport）；其餘是每個 todo 項目裡一個 1×1、內容 110×20 的 `overflow: hidden` 盒子。TodoMVC-Vue 是 104 個裡 101 個。
- `covered_scrollers` 對每個是 layer 的容器走它之後的每個 chunk，所以是 100 × 500 次比較，每次配置幾個 `Vec`。

也就是說，花時間的不是「算區域」這件事，是 100 個不該是 layer 的容器。這一條本來就記在 `docs/limitations.md`（「使用者捲不動的容器（`overflow: hidden`、`clip`）有東西可捲時也成為 layer，Chrome 不會」），RFC 0043 在 2026-10-14 發現時留給「另寫一份 RFC」，RFC 0077 的草稿把它列在「之後的可能」。當時看到的只有畫面差 1 級；現在量到它也是 paint 這一類最大的一項成本。

把規則暫時換成「使用者捲得動的才是 layer」量過（一行的實驗，量完還原；`details.md` 的「實驗」）：四個 suite 的 trace 上，區域那一趟從 6.4 降到 0.1 ms，分 layer 從 4.2 降到 2.7～3.3 ms，paint 整個階段從 20.5 降到 12.4～14.6 ms。

目標：

- 第 1 段：只有使用者捲得動的容器成為 layer，三家都是這樣。區域那一趟不改演算法，靠少了 layer 降到量不到。
- 之後每段重新取樣，量過才留；量不到、或換來的複雜度不值得的，還原並記下來。
- paint 這一類從和沒有 PGO 的 Chromium 持平變成領先。

**不在範圍內**：

- 把「被蓋住」的判斷搬到 compositor thread（Chromium 的 scroll unification，`docs/limitations.md` 已經記著「之後改成」）：動到 compositor 和輸入的路；第 1 段之後區域那一趟已經量不到，沒有理由現在做。
- layer 的合併（RFC 0077 的草稿）。
- canvas 的 `Path::bounds`（5.0 ms，分在 other）：是 canvas 的 `fill` 和 `stroke`，不是 paint。
- `elementFromPoint`：machopo 5.8 對 Chromium 20.7 ms，不是差距。

要解決的 `docs/limitations.md` 裡的限制：

- 「每個成為 layer 的容器把頁面切成……」那一條裡「使用者捲不動的容器（`overflow: hidden`、`clip`）有東西可捲時也成為 layer，Chrome 不會……」的那一句，連同它說的 `css/css-overflow/text-overflow-012`、`022`。
- 「有東西可捲的捲動容器都成為 layer」那一條的開頭，改成「使用者捲得動、有東西可捲的」。

## 設計概要

網頁看到的行為不變；變的是哪些盒子有自己的 layer：

- `overflow: auto` 或 `scroll`、那個方向上有東西可捲的容器：和現在一樣是 layer，滾輪由 compositor 捲。
- `overflow: hidden`（和 `scrolling="no"` 的 iframe）有東西可捲的容器：不再是 layer，畫在它所在的 layer 裡、被自己的 overflow clip 裁掉。使用者本來就捲不動它；script 捲它（`scrollTop`、`scrollIntoView`、focus）時，那一塊重新 paint、raster，而不是移動一個 layer。
- 滾輪落在這種容器上：compositor 不認識它，直接捲它外面的；main thread 碰到它也是整個往外傳，結果一樣（現在沒有東西可捲的容器就是這樣）。

對改程式的人：「使用者捲不捲得動」只有一個判斷（scroll node 上的一個方法），決定成為 layer 和決定放不放進 main thread 的區域用同一個。

## 詳細設計

### 1. 只有使用者捲得動的容器成為 layer

現況（讀程式）：

- `paint::composited_scrollers`：每個 scroll node，內容比容器寬或高、而且 `can_be_layer`（它的空間沒有被壓扁）就是 layer。不看 `user_scrollable_x`、`user_scrollable_y`。
- `paint` 的 hit test 已經有 `user_can_scroll`（某個軸使用者可以捲、而且那個軸有東西可捲），用來決定不是 layer 的容器要不要放進 main thread 的區域。
- 不是 layer 的容器怎麼畫、怎麼捲，已經有路：它的內容畫在所在的 layer 裡，script 捲它時 `FrameView::containers_moved` 讓它重新 paint。但現在只有「被壓扁、不能成為 layer」的容器走這條路，平常的頁面很少走到。
- 每個成為 layer 的容器把頁面切成「之前、容器、之後」，n 個容器最多 2n+1 個 layer：一百個容器是兩百個左右的 layer，每個都有自己的 display list、raster invalidation 的紀錄和 compositor 那一側的 tile。

做法：

- `user_can_scroll` 搬到 `ScrollNode` 上，`composited_scrollers` 的條件從「有東西可捲」換成它。其他問「是不是 layer」的地方（`layerize`、`composited_scroller_of`、`composited_sticky`、區域、compositor 的 scroll tree）都從 `composited_scrollers` 的結果來，不用各自改。
- 區域那一趟的程式不動。

要確認的（現在只有壓扁的容器會走到、之後 `overflow: hidden` 都會走到的路）：

- script 捲這種容器之後畫面跟著變：`scrollTop`／`scrollLeft`、`scrollTo`、`scrollIntoView`、focus 和游標捲進來、`<a href="#...">` 的 fragment。
- 它裡面的 sticky 盒子：外面的容器不是 layer 時，sticky 的位移由 main thread 算、重新 paint（`composited_sticky` 已經照容器是不是 layer 判斷）。
- 它裡面的 canvas、子 frame、`position: fixed` 的內容，和它裡面使用者捲得動的容器（那個還是 layer，外面多一層不是 layer 的 clip）。
- raster invalidation：捲動之後只有它的範圍是 damage。
- hit test、`getBoundingClientRect` 在 script 捲過之後的位置。

實驗時 `paint`、`renderer`、`compositor`、`shell`、`browser` 的測試只有 `paint` 的三個失敗（都是用 `overflow: hidden` 的容器當「一個是 layer 的容器」的測試，換成 `overflow: auto` 或改預期）：規則本身幾乎沒有東西依賴舊的行為，風險在上面那幾條平常沒走到的路。

### 2. 分 layer 和 raster invalidation（第 1 段之後再決定）

取樣時 13.2 對 7.7 ms：有變的 layer 整份重建 display list（4.6，其中建 R-tree 1.7）、raster invalidation 記每個 item 的範圍（4.7）、丟掉上一次的 1.1。從快取整塊搬來的 chunk 兩邊都不逐項比。第 1 段會讓 layer 少很多，這一項的組成會變（實驗裡四個 suite 從 4.2 降到約 3），所以等重新取樣。

### 3. 記錄 display item（第 1 段之後再決定）

26.3 對 20.4 ms，分散：畫文字 2.5、背景 2.2、`memmove` 2.1、stacking context 1.9、快取搬動 1.3、收集 stacking children 1.2、配置和釋放約 2，另有 2.2 是在這裡釋放上一次的 fragment。沒有單一的大項；重新取樣之後照函式一個一個看，沒有說得出原因的就不做。

### 測試

- 第 1 段：
  - `paint`：哪些容器是 layer 的測試（`overflow: hidden` 有東西可捲不是；`overflow-x: hidden; overflow-y: auto` 只有橫向溢出不是、直向溢出是；`scrolling="no"` 的子 frame 的 viewport 不是）；區域的測試（不是 layer、使用者捲不動的不放進去）。
  - script 捲 `overflow: hidden` 的容器：畫面（reftest 或 WPT 已有的）、damage 的範圍、裡面的 sticky、裡面的 `overflow: auto`、hit test。
  - WPT：`css/css-overflow`、`css/cssom-view`、`css/css-position/sticky`，以及 `text-overflow-012`、`022` 的預期結果。
  - mutation test：條件裡拿掉 `user_scrollable`、兩個軸對調、「有東西可捲」拿掉。
- 量測：改之前和之後各取一次 trace（區域那一趟和 paint 階段的時間）；整套 Speedometer 等使用者要求時跑。

### 分階段

1. 只有使用者捲得動的容器成為 layer。
2. 重新取樣；分 layer 和 raster invalidation 值不值得做、做什麼。
3. 記錄 display item 值不值得做、做什麼。

每一段開始前只決定那一段的事。

## 缺點

- script 每個 frame 捲 `overflow: hidden` 的容器（用 `scrollLeft` 做的輪播）從「移動一個 layer」變成「每個 frame 重新 paint、raster 那一塊」。三家都是這樣；Blink 靠 `will-change` 這類直接的合成理由讓作者選回 layer，machopo 還沒有。
- 平常沒走到的路（不是 layer 的容器被捲）變成常走的路：第一次會暴露出本來就在的 bug。
- macOS 上照平台分的 reftest 預期結果可能要跟著改（這台是 Linux，改不到）。

## 理由和其他做法

- **A（選這個，已決定的事項 1）：使用者捲得動的才成為 layer。** 少做工：少約一百個 layer 和它們在 paint、分 layer、區域、raster、Viz 的每一份成本。不加機制，反而少一條和 Chrome 不同的限制。
- **B：規則不動，改區域的演算法**（clip 換到根空間的結果算一次留著、先用範圍排除再配置；2026-12-08 取樣之後原本的提議）。只治區域那一趟，一百個 layer 在其他地方的成本還在，而且多一份快取。A 做完之後這一趟已經量不到，B 沒有東西可省。
- **C：照 cc 把「被蓋住」的判斷搬到 compositor thread。** 範圍大，動到輸入的路；A 之後沒有量得到的理由。
- 不做：paint 這一類維持和沒有 PGO 的 Chromium 持平，TodoMVC 的小 suite 維持 1.2～1.6 倍。

「使用者捲得動」照哪個定義、script 捲這種容器時怎麼辦，見「已決定的事項」的 2、3。

## 先例

- **Chromium**（讀原始碼）：`PaintArtifactCompositor::ComputeNeedsCompositedScrolling` 一開始就是「Don't automatically composite non-user-scrollable scrollers」：`ScrollNode()->UserScrollable()`（任一軸使用者可以捲）不成立、又沒有直接的合成理由時不走 composited scrolling。區域是 `LayerPropertiesUpdater::Update` 每個 layer 走一遍自己的 chunk；「被蓋住」在 compositor thread 收到捲動時才判斷（`InputHandler::IsInitialScrollHitTestReliable`）。
- **WebKit**（讀原始碼）：`RenderLayerScrollableArea::computeHasCompositedScrollableOverflow` 要 `hasScrollableHorizontalOverflow() || hasScrollableVerticalOverflow()`，各是「那個軸有溢出」而且 `scrollsOverflowX()`／`Y()`（`overflow` 是 `scroll` 或 `auto`）。
- **Firefox**（讀原始碼）：`ScrollContainerFrame::WantAsyncScroll`：兩個軸都是 `hidden` 時直接不要；否則要某個軸的捲動範圍至少一個 device pixel、而且那個軸不是 `hidden`。
- 照做的：規則。不照做的：Blink 的直接合成理由（`will-change: scroll-position` 等，machopo 還沒有）、LCD 文字的考量（machopo 沒有次像素的文字）。

## 已決定的事項

2026-12-08（使用者確認，第 1 段）：

1. **只有使用者捲得動的容器成為 layer**（A）。不選 B（規則不動、改區域的演算法）：只治區域那一趟，一百個 layer 在其他地方的成本還在，還多一份快取。不選 C（「被蓋住」搬到 compositor thread）：範圍大，A 之後沒有量得到的理由。
2. **「使用者捲得動」是某個軸使用者可以捲、而且那個軸有東西可捲**（2a；WebKit 和 Firefox 的定義，也是 machopo 決定 main thread 的區域時已經在用的判斷）。不選 2b（任一軸使用者可以捲、任一軸有東西可捲；Blink 的 `UserScrollable()`）：差別只在 `overflow-x: hidden; overflow-y: auto` 而且只有橫向溢出的盒子，2b 會讓它成為一個滾輪捲不動的 layer；2a 讓成為 layer 和放進區域用同一個判斷。
3. **script 捲使用者捲不動的容器時重新 paint**（三家的做法）。不選「被 script 捲過的容器之後成為 layer」：那是新的機制和狀態。

## 待決定

第 2、3 段做不做、做什麼：第 1 段做完重新取樣之後。

## 之後的可能

- `will-change`、transform 和 opacity 的動畫成為 layer（直接的合成理由）：輪播這類每個 frame 捲的內容靠它回到 compositor。
- layer 的合併（RFC 0077）。
- scroll unification：「被蓋住」由 compositor 判斷，main thread 不必每次 paint 算。有很多使用者捲得動的容器的頁面（第 1 段幫不到的）量到成本時再看。

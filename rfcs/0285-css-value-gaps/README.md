# RFC 0285：CSS 值的小件：`env()`、`will-change`、`grid`、`safe` 和其他三樣

- 開始日期：2026-12-30
- 狀態：🚧 已排程：2026-12-30
- 細節：`details.md`；進度和驗收：`progress.md`

[RFC 0278](../0278-html-css-dom-roadmap/README.md) 路線圖的 C2。

## 摘要

補上七樣常用、但 machopo 不認得的 CSS 值：`env()`、`will-change`、`grid` shorthand、對齊的 `safe`／`unsafe`（連同 `left`、`right`）、`float` 和 `clear` 的 `inline-start`／`inline-end`，和只要收下的 `touch-action`、`print-color-adjust`。不認得的值會讓整條宣告失效，所以少了它們，丟掉的不只是新功能，還有寫在同一條裡的 padding、欄寬或對齊。

`env()` 走 `var()` 已經有的那條路。`will-change` 做規範要求的：它對排版和疊放的影響；讓元素自己一層是加速用的，另開一份 RFC。

## 動機

| | 用到的網頁 | 現在 |
| --- | --- | --- |
| `touch-action` | 48% | 宣告無效；桌面的滑鼠用不到它，但 `CSS.supports()` 回答錯 |
| `will-change` | 43% | 宣告無效：裡面的 `position: fixed` 和 `z-index` 對著錯的祖先 |
| `env()` | 21% | **整條宣告無效**，連寫了備用值的也是 |
| `grid` shorthand | 1.9% | 宣告無效：格線整個沒有，每個項目自己一列 |
| `safe`／`unsafe`、`inline-start`、`print-color-adjust` | 沒有查到數字 | 宣告無效 |

使用率是 Chrome 的公開統計，出處和怎麼看在 RFC 0278 的 `details.md`。

最急的是 `env()`。手機版的頁首和頁尾常這樣寫：

```css
.bar { padding-bottom: calc(12px + env(safe-area-inset-bottom, 0px)) }
```

在桌面上它就是 12px，machopo 現在卻是 0。

目標：

1. 上面每一種寫法，解析、`getComputedStyle()`、`CSS.supports()` 和畫面都和 Chrome 一樣。
2. 沒有用到它們的頁面不變慢，`ComputedStyle` 也不變大。

**不在範圍內**：

- **`last baseline`、`align-content: baseline`、`justify-items: legacy`**：和這些值在同一個文法裡，但要的是排版的新功能（taffy 還不會照最後一條基線對齊）。照舊無效，留在限制裡。
- **subgrid 和 masonry**：路線圖的 B10。
- **寫了 `will-change` 的元素自己一層**：路線圖的 B11（「已決定的事項」第 2 條）。
- **正在跑的動畫當成寫了 `will-change`**（web-animations 的規定，Chrome 做了）：要在動畫開始和結束時重算排版，是另一件事。記成限制。
- **`touch-action` 真的影響觸控**：machopo 沒有觸控輸入。
- **`attr()` 的新語法、`if()`**：也是替換用的函式，但使用率低，語法也大得多。

要解決的 `docs/limitations.md` 裡的限制：

- flex 和 grid 的那一條：`left`、`right`、`safe`、`unsafe`、`grid` shorthand（留下 `last baseline`、`legacy`、subgrid 和 masonry）。
- float 的那一條：沒有 `inline-start`、`inline-end`。
- 背景的那一條：祖先有 `will-change: transform` 時 `background-attachment: fixed` 照 `scroll` 畫。
- property 白名單的那一條：`print-color-adjust`。
- 自訂 property 的那一條：`env()`（留下 `attr()`、`if()`、`ident()`、`sibling-index()` 和 `revert-rule`）。
- 絕對定位的那一條：`will-change` 的祖先不當 containing block。
- `backdrop-filter` 的那一條：`will-change` 還不是 Backdrop Root（留下 `mix-blend-mode`、`mask` 和 `view-transition-name`）。

捲動容器的那一條（`will-change` 不讓元素成為 layer）留給 B11。

## 設計概要

```css
.bar    { padding: env(safe-area-inset-top, 20px) 16px }   /* 桌面上是 0px 16px */
.drawer { will-change: transform }                         /* 裡面的 fixed 以它為準 */
.layout { grid: auto-flow / 200px 1fr }
.menu   { display: flex; justify-content: safe center }    /* 太寬時靠左，不會切掉開頭 */
.quote  { float: inline-end }                              /* 左到右的頁面在右邊 */
```

照 Chrome：

- **`safe-area-inset-*` 是 `0px`，不是備用值**。備用值只在瀏覽器不認得那個名字時才用，所以上面的 `20px` 在桌面的 Chrome 上也用不到。
- **`will-change` 認得的是 property 的名字，不是現在的值**：`will-change: opacity` 就建立 stacking context，即使 `opacity` 一直是 1。
- **`will-change: contents`、`scroll-position` 和不認得的名字**收下、讀得回來，沒有別的作用。

## 詳細設計

### `env()`

和 `var()` 走同一條路：解析時只檢查寫法，原文留著（`cssText` 讀回來是原樣），cascade 時換成值再解析。所以 shorthand、keyframes、`calc()`、自訂 property 裡的 `env()` 都不用另外做。

- **寫法**：`env( <名字> <非負整數>* [, <備用值>? ]? )`。寫錯的整條宣告無效；名字分大小寫，函式名不分。
- **換值**：有這個名字就用它的值，沒有就用備用值（裡面還可以有 `var()` 和 `env()`；前後的空白和註解不算在裡面，`var()` 的備用值也跟著這樣，和 Chrome 一樣），再沒有就是 invalid at computed-value time，和 `var()` 一樣變成 `unset`。
- **值是 `css` 裡一張固定的表**，照 Chrome 桌面版（`details.md` 的「`env()` 的值」）。值不會變，所以不用記誰用了它，matched properties cache 也照舊能用。
- **快速檢查**：自訂 property 的值要不要替換，先看有沒有 `var(` 或 `env(`（`has_substitution`），沒有就不用再拆成 token。
- **container 的 `style()` 查詢**裡的 `env()` 也真的換值。
- **`@property` 的 `initial-value`** 裡有 `env()` 時無效，和 `var()` 一樣。

### `will-change`

`ComputedStyle` 的 rare 部分多一個指標，沒寫的元素是空的。裡面是照原樣的名字（給 `getComputedStyle()`），和解析時就算好的幾個旗標：

| 寫了 | stacking context | 裡面的絕對定位 | 裡面的 `position: fixed` | `preserve-3d` 壓平 |
| --- | --- | --- | --- | --- |
| `transform`、`translate`、`scale`、`rotate`、`perspective`、`transform-style`、`offset-path`、`offset-position` | 是 | 以它為準 | 以它為準 | — |
| `filter`、`backdrop-filter` | 是 | 以它為準（根元素除外） | 同左 | 是 |
| `contain` | 是 | 以它為準（`contain` 對它有作用時） | 同左 | — |
| `position` | 是 | 以它為準 | — | — |
| `opacity` | 是 | — | — | 是 |
| `clip-path`、`mask-image`、`mix-blend-mode`、`isolation`、`view-transition-name`、`-webkit-box-reflect` | 是 | — | — | — |
| `z-index` | 只有 `z-index` 對它有作用時 | — | — | — |

- shorthand 和別名和它們的 longhand 一樣，所以 `mask` 和 `-webkit-transform` 也算（都列在同一張照名字的表裡：`css` 的 `will_change::effects_of`）。
- 表裡有 machopo 還沒有的 property（`offset-path`、`mask-image`……）：只認名字，不等它們做完。Chrome 認得，頁面的疊放就要一樣。
- 接的地方都已經有單一的函式：`is_stacking_context`、`contains_fixed_position_objects`、`forces_flat_transform_style`、taffy 的 `is_containing_block`、固定的背景。
- `opacity`、`filter`、`backdrop-filter`、`clip-path`、`mask-image` 和 `mix-blend-mode` 也讓元素成為 `backdrop-filter` 取樣的界線（Backdrop Root）。
- `z-index` 對元素有沒有作用只有 style 知道（要看 parent），所以在算 `effective_z_index` 時處理：有作用而且是 `auto` 的當成 0，就是一個在第 0 層的 stacking context，不必多存東西。
- **裡面的絕對定位或 `fixed` 換了 containing block 才重新排版**，和 `transform` 出現或消失時一樣；裡面沒有這種盒子，或只有名字不同（`will-change: color` 換成 `auto`），就不排版。script 常在動畫前後開關它，這一點要有測試。

非 atomic 的 inline 元素（`<span>`）沒有盒子，`will-change` 在上面沒有作用，和 `opacity` 現在一樣，等路線圖的 C6。

### `grid` shorthand

三種寫法，沒寫到的 longhand 回到初始值：

1. `<grid-template>` 的任何寫法；
2. `<rows> / auto-flow dense? <auto-columns>?`；
3. `auto-flow dense? <auto-rows>? / <columns>`。

共用現有的 `grid-template` 和 track list 的解析。寫回來時，六個 longhand 湊不成其中一種寫法就是空字串。Blink 也這樣，但有一種它漏看：`auto-flow` 寫在欄的時候，另外設的 `grid-auto-rows` 會不見（讀回來的寫法設不回原本的值），這裡寫成空字串。`getComputedStyle()` 的 `grid` 也照規範寫最短的，Chrome 寫六個 longhand。

沒有子元素的 grid 容器也照格線的大小撐開：以前一律當成空的盒子，`grid` 收下之後才露出來（`css-grid/abspos/positioned-grid-items-019.html` 的參考頁是一個空的 `inline-grid`）。

### 對齊

taffy 已經有 `safe`／`unsafe`（flex、grid、block 的 `justify-self`、絕對定位），現在只是沒有值可以給它，所以這一塊是解析、寫回來和對應。

- `safe center`：放不下時改成靠開頭。`unsafe center`：照樣置中，兩邊都切掉。沒寫的，絕對定位以外和 `unsafe` 一樣。
- `left`、`right` 只有 `justify-*` 收，照容器的方向換成 `start` 或 `end`；直的 flex 容器裡都是 `start`。`justify-self` 的看不到容器，照項目自己的方向換成 `self-start` 或 `self-end`，taffy 再照容器的方向換回來。
- `self-start`、`self-end` 照項目自己的方向，以前當成容器的 `start`、`end`。
- `justify-items` 只給容器的子元素：不算到旁邊文字的匿名盒子（Blink 一律撐滿），也不算到 inline 元素裡的 block（它的 parent 是那個 inline 元素）。以前就不對，但只有寫 `center`、`end` 才看得出來；收下 `right` 之後，兩份 WPT 才露出來，所以一起改。
- `flow-start`、`flow-end` 是 `flex-start`、`flex-end` 的新名字，Chrome 的 `getComputedStyle()` 也改寫成新的（`flex-start` 變成 `flow-start`）。照做。

### `float` 和 `clear` 的 `inline-start`、`inline-end`

照 containing block 的方向換成左或右，不是元素自己的 `direction`。換的地方在 `layout` 接上父子盒子的時候（`BoxTree::resolve_in_container`），那裡知道容器是誰；computed value 維持原樣。容器的 `direction` 變了，它的 float 要跟著重算。

### 只要收下的

- `touch-action`：照 Blink 的文法（`auto`、`none`、`manipulation`，或 `pan-*` 和 `pinch-zoom` 的組合），讀回來照固定的順序，沒有作用。
- `print-color-adjust`（和 `-webkit-print-color-adjust`）：`economy` 或 `exact`，會繼承，沒有作用。

### 測試

- **WPT** 是主要的（2026-12-30 的基準在 `details.md`）：`css-env`、`css-will-change`、`css-align`、`css-grid/parsing` 的 `grid` shorthand、`css-logical` 的 float 和 clear、`css-box/parsing`、`pointerevents/parsing`。通過的加進清單。
- **單元測試**：`env()` 在 shorthand、自訂 property、keyframes、`style()` 裡；上面那張表的每一格；`will-change` 換了值時該不該重新排版；容器的 `direction` 變了之後的 float。
- **情境**：`about:demo` 加一塊，看得到 `env()` 的間距、`safe center` 和 `will-change` 裡的 `fixed`。
- mutation test 照 `docs/testing.md`。

### 分階段

1. **`env()`**。用的人多，也只有它會連累同一條宣告裡的其他值。
2. **`will-change`**。
3. **其他五樣**：各自獨立，一起審。

每一段都可以單獨 merge。

## 缺點

- **一份裝了七樣不相干的東西**，審的時候要一樣一樣看。好處是不用為每一樣開一份。
- **`will-change` 會改變現在的畫面**：疊放和 `fixed` 的位置跟著變。那是 Chrome 的樣子，但現在碰巧對的頁面也可能看出別的限制。
- **`will-change` 要認得還沒有的 property 的名字**：做那些 property 的時候，這張名字的表要一起看。

## 理由和其他做法

- **`env()` 在解析樣式表時就換掉**：比較快，但 `cssText` 讀不回原文，備用值裡的 `var()` 也還是要等到 cascade。
- **`env()` 的表放在 document 上，讓 Browser 可以改**：Chrome 這樣做，因為手機的瀏海、螢幕鍵盤和可以放網頁內容的標題列會改變它。machopo 這三樣都沒有，做了也沒有東西會去改。
- **`will-change` 只收下、不做影響**：最省，但裡面的 `position: fixed` 和 `z-index` 照樣和 Chrome 不同；用的人多，值得一次做對。
- **不做**：路線圖把它排在第一個里程碑，因為 `env()` 會讓別的宣告一起失效。

## 先例

- **Chromium**：`env()` 和 `var()` 走同一套（`StyleCascade::ResolveEnvInto`），值在 `StyleEnvironmentVariables`。`will-change` 解析時就算出是不是 transform 類的（`StyleWillChangeData`），也用它決定誰自己一層（`CompositingReasonsForWillChange`）。
- 逐項的對照在 `details.md` 的「Chromium 怎麼做」。

## 已決定的事項

2026-12-30，使用者決定。

1. **`env()` 的值是 `css` 裡一張固定的表**，照 Chrome 桌面版。理由：machopo 沒有會改變這些值的東西（瀏海、螢幕鍵盤、放網頁內容的標題列），值不變就不用記哪些元素用了它，matched properties cache 也照舊能用。代價：之後要讓值會變時，除了換掉查表的函式，還要在值改變時重算用到它的 style。不選放在 document 上讓 Browser 改（Chrome 的做法）：現在做了也沒有東西會去改它。
2. **寫了 `will-change` 的元素不在這份自己一層，另開一份 RFC**（路線圖的 B11）。這份只做排版和疊放的影響。理由：
   - 規範只要求建立 stacking context 和 containing block，其他的「只是給瀏覽器的提示」（css-will-change，2026-12-30 讀的），所以畫面是對的，之後再加也不用重寫這份做的。
   - 自己一層最大的工作是合併不重疊的 layer（現在 n 個自己一層的元素最多把頁面切成 2n+1 個，43% 的網頁有寫 `will-change`）。正在跑的動畫要自己一層也要它，放在同一份才只設計一次。
   - 不碰 [RFC 0282](../0282-tiles-on-the-gpu/README.md) 正在改的程式：照 `origin/0282` 看（`3386f3e35`），它沒有改 `css`、`computed_style`、`style_resolver`、`layout` 和 `paint`。會一起改到的只有文件。

   代價：一直在移動的元素照舊每個畫面重畫，和現在一樣。不選當成這份的最後一段：要等 RFC 0282 進 `main`，這份就一直做不完。不選現在只做移動、轉動和透明度：縮放照舊重畫，只做了一半，合併 layer 的工作卻省不掉。

## 待決定

無。

## 之後的可能

- 會動的元素自己一層：路線圖的 B11。
- 正在跑的動畫當成寫了 `will-change`。
- `env()` 的值由 Browser 給：手機的瀏海、螢幕鍵盤。

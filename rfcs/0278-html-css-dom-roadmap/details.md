# RFC 0278 的細節：HTML、CSS 和 DOM 還缺的功能

這份是 `README.md` 的補充，放盤點的結果和數字。`README.md` 裡的結論和決定以那邊為準；代號（C1、H2……）見 `roadmap.md`，這裡不重複它們的範圍。

## 怎麼盤點的

2026-12-28，`main` 的 `b2923bd6`。四個來源：

1. **實測**：一個離線的頁面，在 headless 的 machopo 上問 `CSS.supports()`、各 interface 和成員在不在、幾個元素的 computed style 和大小，`file:` 和 `http://127.0.0.1`（secure context）各跑一次，兩次缺的 API 一樣。執行檔是同一天 17:59 編的 debug 版，當時在 branch `0276` 上，所以不含 `b2923bd6`（它只改成員怎麼編譯，不改有哪些）。
2. **CSS property 的對照**：`crates/css/src/properties.rs` 收的名字，和 Chrome 公開的使用統計裡的名字比。
3. **`docs/limitations.md`** 逐條看過「Style」、「Layout」、「圖片」、「Paint 和 raster」、「Parser 和載入」、「Script」、「Bindings 和 DOM API」、「事件」、「iframe」。
4. **WPT 的全量量測**：2026-12-27，machopo 的 `c8058b4b`，WPT 的 `0f195499`。

`CSS.supports()` 回答「有」不代表畫得出來：`border-image`、`resize` 收了但沒有作用（來自第 3 個來源）。

JavaScript 語言和 `Intl` 沒有盤點：它們跟著 V8（16.0，Chrome 160 的版本）。

### 使用率怎麼看

數字是 chromestatus.com 的公開統計（2026-12-26 的資料）：Chrome 載入的頁面裡，有多少百分比碰過這個功能。三個要小心的地方：

- **CSS property 的是「樣式表裡有這個 property」**，不是它有作用。`zoom` 是 28.6%，值不等於 1 的只有 2.9%；很多來自整包載入的 CSS 框架。
- **API 的是「script 呼叫過」**，廣告和分析的 script 佔很大一塊。它們多半先檢查有沒有才用。
- **沒有量「少了會怎樣」**。`clearResourceTimings` 會讓 GitHub 停住，是打開網站才知道的，統計上看不出來。

所以它只用來排先後，不當成「幾 % 的網站是壞的」。

## 缺口和使用率

「machopo 現在」沒有寫的就是完全沒有。WPT 的檔數是目錄裡的測試檔（不含 reference 和 support），有些現在就會過，只表示這一塊有多大。

### M1

| 代號 | 項目 | 使用率 % | machopo 現在 | WPT 檔數 |
| --- | --- | --- | --- | --- |
| D1 | Resource Timing：script 讀 entry | 51 | `supportedEntryTypes` 只有 `mark`、`measure`、`navigation` | 153 |
| D2 | `permissions.query()` | 21 | 沒有 `navigator.permissions` | — |
| D2 | `Notification.permission` | 21 | 沒有 `Notification` | — |
| D2 | `storage.estimate()` | 15 | 沒有 `navigator.storage` | — |
| D2 | `checkVisibility()` | 9 | | — |
| D2 | `caretPositionFromPoint()` | 6 | 舊的 `caretRangeFromPoint()` 也沒有 | — |
| D2 | `clipboard.writeText()` | 0.25 | 沒有 `navigator.clipboard`；「複製」按鈕幾乎都用它，數字低是因為要按了才算 | — |
| C1 | `-webkit-background-clip`／`-webkit-text-fill-color` | 19／17 | `-webkit-text-fill-color` 有，`background-clip` 不收 `text`：兩個一起用的漸層字只剩一塊漸層，看不到字 | — |
| C1 | `text-decoration-skip-ink` | 13 | 一律畫滿 | — |
| C1 | `image-rendering`、`border-image`、`list-style-image` | 8、7、5 | `border-image` 收但不畫；`list-style-image` 只收 `none` | — |
| C1 | `-webkit-text-stroke` | 4 | | — |
| C1 | `conic-gradient()` | 沒有單獨的數字 | canvas 的有，CSS 的沒有；繪圖那一層已經有 sweep gradient | — |
| C2 | `touch-action` | 48 | 桌面的滑鼠用不到，收下就好 | — |
| C2 | `will-change` | 43 | | — |
| C2 | `zoom` | 29（不等於 1 的 2.9） | | 144（`css-viewport/`） |
| C2 | `text-wrap` | 26（`pretty` 6） | 只有 `wrap`、`nowrap` | — |
| C2 | `env()` | 21 | 整條宣告無效，連寫了 fallback 的也是 | 11 |
| C2 | `field-sizing`、`quotes`、`line-break` | 9、8.5、7 | | — |
| C2 | `accent-color`、`text-align-last`、`size-adjust` 等 descriptor | 6、4、4 | | — |
| C2 | `grid` shorthand | 1.9 | | — |
| C3 | `mask-image`、`mask` | 32、25 | | 568（`css-masking/`，含 `clip-path`） |
| C3 | `mask-composite` | 15 | | 同上 |
| C3 | `mix-blend-mode`、`background-blend-mode` | 12、4 | canvas 的混色有；頁面的 compositor 只有 `SrcOver` 和 `DstIn` | 92（`compositing/`） |
| C4 | `scrollbar-width`、`-color`、`-gutter` | 45、22、17 | | 57 |
| C4 | `overscroll-behavior` | 26 | | 12 |
| C4 | `::-webkit-scrollbar` | 12 | 規則收下，但配不到東西 | — |
| C4 | `scroll-padding`、`scroll-margin`、`overflow-clip-margin` | 10、8、5 | | — |
| C8 | `@import` | 12 | 整條丟掉 | — |
| H1 | `<details>` | 6.5 | 是 `HTMLElement`，內容一直顯示 | 19 |
| H1 | `<progress>`、`<meter>` | 1.8、0.2 | 沒有大小和外觀 | — |
| H1 | `<fieldset>` 的邊框和 `<legend>` | 沒有查到 | 沒有邊框，`<legend>` 照一般的 inline 排 | 511（`html/rendering/` 全部） |
| H1 | 載入失敗的圖片的 `alt` | 沒有數字 | 不佔位置，什麼都不顯示 | — |

### M2

| 代號 | 項目 | 使用率 % | machopo 現在 | WPT 檔數 |
| --- | --- | --- | --- | --- |
| H2 | `<input type=file>` | 7（打開選檔案的 0.5） | 點了沒有反應，沒有 `files` 和 `FileList` | — |
| H2 | `::file-selector-button` | 20 | 不認得，含它的整組選擇器無效 | — |
| C5 | `scroll-snap-type`、`-align`、`-stop` | 22、20、6 | | 213 |
| D6 | `scheduler.yield()`、`postTask()` | 11、5.5 | | 39 |
| D6 | Web Locks | 9 | | 36 |
| D5 | Trusted Types 的 `createPolicy()` | 59（強制的 11） | `trustedTypes` 不在，函式庫會退回一般字串 | 233 |
| G1 | SVG 的 `<image>`、`foreignObject` | 58、10 | 不畫 | 1,952（`svg/` 全部） |
| G1 | `paint-order`、`vector-effect` | 3、3 | | 同上 |
| G2 | SVG 的 `<filter>`、`<mask>` | 沒有單獨的數字 | 不畫；`filter: url()` 無效 | 391（`filter-effects/`） |
| C6 | inline 元素的 `opacity`、`filter` 等 | 沒有數字 | 收了但沒有作用 | — |
| C7 | `@starting-style` | 15 | | — |
| C7 | `interpolate-size`、`animation-composition` | 9、1.5 | | — |
| D3 | `preconnect`、`preload`、`dns-prefetch`、`prefetch` | 56、53、28、8 | `relList.supports()` 只對 `stylesheet`、`modulepreload` 回答有 | 72 |
| D3 | `Link` header 的 `preconnect`、`preload` | 29、9 | 不看 | 同上 |
| D3 | `fetchpriority` | 50 | 只有 reflection | — |
| D4 | LCP、Event Timing、layout-shift、paint timing | 48、48、43、41 | | 72、72、82、58 |
| H3 | 日期、時間、顏色的欄位 | 0.45、0.08、0.07 | 收任何字串，打不進字，沒有選單 | — |
| H3 | `<datalist>` | 1.5 | 沒有建議的清單 | 5 |
| H4 | `beforeunload` 有註冊／發出 | 56／36（跳出對話框的 0.2） | 從來不分派，靠它存檔或送統計的收不到 | 65（`unloading-documents/`） |

H3 的使用率很低，放在 M2 是因為它屬於「使用者做不完一件事」：訂票和表單的網站上，日期欄位填不了就卡住。

### M3

| 代號 | 項目 | 使用率 % | WPT 檔數 |
| --- | --- | --- | --- |
| B9 | `content-visibility` | 12 | 240 |
| B7 | anchor positioning | 9（`anchor-name` 11） | 534 |
| B8 | 捲動驅動的動畫（`timeline-scope`、`view-timeline`、`scroll-timeline`） | 8、7、5 | 281 |
| B5、B6 | View Transitions：`view-transition-name`、`@view-transition`、真的用到的 | 14、12、1.4 | 505 |
| B1、B2 | `writing-mode`（`vertical-rl`、`vertical-lr`） | 15（6.4、1.1） | 1,385 |
| B3 | 多欄（`column-count`、`columns`） | 7、5 | 723 |
| B4 | `break-inside`、`page-break-inside`、`orphans`／`widows` | 6、5、3 | 1,253 |
| B10 | subgrid | 0.8 | 139 |

M3 的 property 現在全部無效。`break-*` 和 `orphans` 的使用率大半來自列印用的樣式，machopo 沒有列印，所以排在 B3 之後。

### M4

| 代號 | 項目 | 使用率 % | WPT 檔數 |
| --- | --- | --- | --- |
| R1 | `::first-letter`、`::first-line`、Custom Highlight API | 3.5、0.1、0.9 | 356（`css-pseudo/`） |
| R2 | `shape-outside`、`offset-path` | 1.7、1.7（`offset-distance` 8） | 383、148 |
| R3 | CSS Typed OM | 1.5 | 373 |
| R4 | `text-emphasis`、`initial-letter`、ruby | 1.3、1.7、沒有查到 | 180（`css-ruby/`） |
| R5 | MathML | 沒有查到 | 618 |
| R6 | `<object>`、`<marquee>`、image map、`<embed>` | 2.4、0.7、0.4、0.2 | 25、—、7、24 |
| R7 | 拖放 | 約 0.1 | 942 |
| R8 | form-associated custom element、`attachInternals()` | 1.9、0.6 | 24 |
| R9 | `designMode`、`execCommand` | 1.3、1.0 | 386（`editing/`） |
| R10 | XPath 的 `evaluate()` | 3.1 | 38 |
| R11 | Navigation API | 3.3 | 456 |
| R12 | `@counter-style` | 0.4 | 263 |

## property 的覆蓋率

machopo 收的 property，和使用率到某個門檻的比：

| 使用率 | property 的數目 | machopo 缺的 |
| --- | --- | --- |
| 20% 以上 | 192 | 9 |
| 10% 以上 | 271 | 24 |
| 5% 以上 | 337 | 55 |
| 2% 以上 | 406 | 97 |

缺的 9 個最常用的：`touch-action`、`scrollbar-width`、`will-change`、`mask-image`、`zoom`、`overscroll-behavior`、`mask`、`scrollbar-color`、`scroll-snap-type`，都在 M1 和 M2。

## WPT

2026-12-27 的全量量測，檔案（子測試）：

| 目錄 | 過的檔案 | 檔案 % | 子測試 % | 主要對應 |
| --- | --- | --- | --- | --- |
| `css/` | 19,618／34,336 | 57.1 | 57.8 | C、B |
| `html/` | 7,234／10,423 | 69.4 | 85.8 | H |
| `dom/` | 606／825 | 73.5 | 97.9 | — |
| `svg/` | 517／1,369 | 37.8 | 76.9 | G1、G2 |
| `resource-timing/` | 7／169 | 4.1 | 9.2 | D1 |
| `permissions/` | 4／18 | 22.2 | 51.3 | D2 |
| `clipboard-apis/` | 8／61 | 13.1 | 19.8 | D2 |
| `storage/` | 0／56 | 0.0 | 21.5 | D2 |
| `preload/` | 18／86 | 20.9 | 14.4 | D3 |
| `paint-timing/` | 2／58 | 3.4 | 5.3 | D4 |
| `largest-contentful-paint/` | 0／72 | 0.0 | 5.8 | D4 |
| `event-timing/` | 3／74 | 4.1 | 26.8 | D4 |
| `layout-instability/` | 0／82 | 0.0 | 1.7 | D4 |
| `trusted-types/` | 12／241 | 5.0 | 7.6 | D5 |
| `scheduler/` | 0／118 | 0.0 | 0.9 | D6 |
| `web-locks/` | 6／91 | 6.6 | 13.4 | D6 |
| `scroll-animations/` | 26／275 | 9.5 | 16.5 | B8 |
| `custom-elements/` | 64／198 | 32.3 | 74.4 | R8 |
| `shadow-dom/` | 229／346 | 66.2 | 96.6 | R1 |
| `mathml/` | 260／622 | 41.8 | 23.4 | R5 |
| `editing/` | 169／859 | 19.7 | 7.9 | R9 |
| `domxpath/` | 2／36 | 5.6 | 0.3 | R10 |
| `navigation-api/` | 4／484 | 0.8 | 1.1 | R11 |

這裡的檔案數和上面幾張表的不同：量測把一個檔的變體（`?1-10`、`.any.worker`）各算一個，上面的是檔案系統裡的檔。`css/` 裡每個模組各過多少，這台機器上沒有，每一份開始前要自己跑那個目錄。

## 每一項的底座有多少

讀程式碼得到的，只看了有沒有，沒有逐條複查；子 RFC 開始時要自己再讀一次。

- **`mask`**：compositor 已經有一種 mask layer（`clip-path` 畫不成幾何時用），用 `DstIn` 合成。`protocol` 的 `BlendMode` 只有 `SrcOver`、`DstIn`；canvas 用的 `compositor_paint::BlendMode` 有全部的混色。
- **`conic-gradient()`**：`compositor_paint` 有 sweep gradient，canvas 的 `createConicGradient()` 用它。
- **直排**：`layout` 的 `logical.rs` 有邏輯的大小、位置和轉換，用到它的還不多（檔案開頭寫明 dead code 要一個一個接上）；`css` 的邏輯屬性已經會照 `WritingMode` 換成實際的邊，但 `writing-mode` 這個 property 不收，所以一律是橫排。
- **分段**：只有行有斷點的記號（`InlineBreakToken`），block 沒有。
- **選單**：`<select>` 的彈出選單在 `shell` 的 `popup_menu.rs`，H3 的 `<datalist>` 可能可以用；日期和顏色的不行。
- **`beforeunload`**：對話框在 RFC 0276 的 branch 上做好了，還沒進 `main`。
- **subgrid**：taffy 0.14 不支援（RFC 0003 記的），現在的 fork 沒有重查。
- **declarative shadow DOM**：parser 已經會做，不在這份的清單裡。

## 限制文件要改的

盤點時找到 `docs/limitations.md` 和實際不同的地方。這份沒有改它們：

過期的：

- **declarative shadow DOM**：「Parser 和載入」兩處、「Bindings 和 DOM API」兩處說沒有；實測 `<template shadowrootmode=open>` 會掛上 shadow root，`HTMLTemplateElement` 也有 `shadowRootMode`。
- **`pagehide`、`unload`**：「事件」的 event handler 那一條說從來不分派；「Bindings 和 DOM API」的那一條說離開文件時會發，程式碼也是（`crates/dom_api/src/lifecycle.rs`）。

漏寫的：沒有 `Notification`、Web Locks、`scheduler`、URLPattern、`checkVisibility()`、`caretPositionFromPoint()` 和 `caretRangeFromPoint()`、ARIA 屬性的 reflection（`element.ariaLabel`）。

## 和 2026-12-28 口頭估的差別

盤點之前估的是 36 到 47 份。逐條看過之後是 42 份，內容有三個差別：

- **加了** C6（inline 元素的效果）、D2（權限、剪貼簿和小 API）和 C2 的 `env()`：這三樣原本沒有算到。
- **拿掉** declarative shadow DOM：已經有了。
- **合併**：image map 和 `<marquee>` 併進 `<object>` 那一份，`<datalist>` 併進日期和顏色那一份。

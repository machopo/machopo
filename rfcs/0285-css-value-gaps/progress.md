# RFC 0285 的進度：CSS 值的小件

<!-- 設計理由寫在 README.md，查證寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-30
完成日期：2026-12-30（macOS，Apple M4；Linux 和 Windows 沒有跑過，見「沒有做的」）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 `env()` | ✅ | 2026-12-30 |
| 2 `will-change` | ✅ | 2026-12-30 |
| 3 `grid` shorthand、對齊、float 和 clear 的邏輯值、`touch-action`、`print-color-adjust` | ✅ | 2026-12-30 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| `env()` | 寫法：名字、索引、備用值，寫錯的整條無效；`cssText` 讀回來是原樣；`CSS.supports()` | `cargo test -p style --test it variables::declarations_with_env`，`test.py wpt css/css-env` |
| | 每個有值的名字和它的值；不認得的、寫了索引的、大小寫不同的用備用值 | `cargo test -p style --test it variables::env_` |
| | 備用值裡的 `var()` 和 `env()`、循環、沒有備用值時是 `unset`；前後的註解不算在值裡，`var()` 的也是 | `cargo test -p style --test it variables::an_unknown_env` |
| | 在 shorthand、`calc()`、keyframes 和註冊過的自訂 property 裡 | `cargo test -p style --test it env` |
| | `@property` 的 `initial-value` 不收 | `cargo test -p css validates_computationally` |
| | container 的 `style()`：範圍、數學函式裡、宣告的值 | `cargo test -p css style_query`，`test.py wpt css/css-conditional/container-queries` |
| `will-change` | 寫法：`auto` 只能單獨寫，不收的關鍵字，名字照原樣讀回來；`CSS.supports()` | `cargo test -p style_resolver --test it will_change`，`cargo test -p style --test it will_change_is_computed_as_written`，`test.py wpt css/css-will-change` |
| | 每個名字有什麼作用，連同別名、shorthand 和還沒有的 property | `cargo test -p css will_change` |
| | 旗標對 stacking context、containing block 和 `preserve-3d` 的影響 | `cargo test -p computed_style will_change` |
| | `will-change: z-index` 只在 `z-index` 有作用的地方算 | `cargo test -p style --test it will_change_z_index` |
| | 裡面的絕對定位和 `fixed` 以誰為準；表格的 cell 也是 | `cargo test -p layout --test it will_change`，`cargo test -p layout --test it a_containing_cell` |
| | 開關 `will-change` 時，裡面有盒子換了 containing block 才重新排版 | `cargo test -p layout --test it containing_blocks_follow` |
| | 固定的背景、Backdrop Root、`IntersectionObserver` 的扭曲判斷 | `cargo test -p paint --test it` 的 `fixed_background`、`backdrop_root`、`distorts` |
| | `offsetParent` | `cargo test -p dom_api --test it offsets_are` |
| `grid` shorthand | 三種寫法，沒寫到的 longhand 回到初始值；寫錯的無效；`cssText` 和 longhand 之間換來換去，湊不成一種寫法時是空字串 | `cargo test -p style_resolver --test it grid_reads_back`，`cargo test -p style_resolver --test it shorthands_read_back`，`test.py wpt css/css-grid/parsing` |
| | `auto-flow` 真的照列或欄加格線 | `cargo test -p layout --test it the_grid_shorthand_flows_items` |
| | 空的 grid 容器照格線的大小撐開 | `cargo test -p layout --test it an_empty_grid` |
| 對齊 | 哪些收 `safe`、`unsafe`、`left`、`right`；`flex-start` 的 computed value 是 `flow-start` | `cargo test -p style_resolver --test it cssom`，`cargo test -p style --test it alignments_are_computed`，`test.py wpt css/css-align` |
| | 放不下時 `safe` 靠開頭，`unsafe` 照樣置中：flex、grid 和絕對定位 | `cargo test -p layout --test it safe` |
| | block 容器的 `align-content` 兩個都沒寫時當成 `safe`，flex 和 grid 不變 | `cargo test -p layout --test it a_blocks_content` |
| | `left`、`right` 在兩個方向和直的 flex 容器裡；`self-start` 照項目自己的方向 | `cargo test -p layout --test it left_and_right`，`cargo test -p layout --test it items_align_to_sides`，`cargo test -p layout --test it self_start` |
| | `justify-items` 不算到匿名盒子和 inline 元素裡的 block | `cargo test -p layout --test it justify_items` |
| float 和 clear | 照容器的方向，不是自己的；在一行裡、區塊之間、表格、`<svg>`；容器的 `direction` 變了跟著換邊 | `cargo test -p layout --test it flow_relative`，`test.py wpt css/css-logical` |
| 只收下的 | `touch-action` 和 `print-color-adjust` 的寫法、computed value、會不會繼承；改了不重新排版 | `cargo test -p style --test it the_properties_parsed_only`，`cargo test -p layout --test it a_property_parsed_only`，`test.py wpt pointerevents/parsing` |
| 在視窗裡 | `env()`：有值的名字當 padding，不認得的用 `var()` 當寬度，`var()` 變了就跟著變 | `test.py scenarios css-values` |
| | `will-change`：`fixed` 的盒子跟著寫了 `will-change: transform` 的卡片 | 同上 |
| | 變窄之後 `safe center` 的第一步還看得到，`float: inline-end` 在右邊，`grid` 的兩欄是 1:2 | 同上 |

## 做過的檢查

2026-12-30，macOS，Apple M4，三段各跑一次；下面是全部做完之後的結果，沒有另外寫的都是。

### 測試

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 11,760 個通過、13 個略過、沒有失敗 |
| clippy、`cargo fmt --check`、`sanity.py` 的八項 | 全過 |
| `test.py scenarios css-values` | 過，截圖看過 |

**merge 前** rebase 到 `main`（`5a6c3c485`，多了 RFC 0276），沒有衝突，再跑一次：`cargo test --workspace` 11,971 個通過、沒有失敗，clippy、`fmt`、`sanity.py` 都過；情境 `css-values` 和 `demo-script` 過；相關的 16 個 WPT 目錄（3,407 份）沒有新的不同。

**不穩定的測試**（和這份無關，沒有改）：`bindings` 的 `cpu_profiles::idle_and_busy_out_of_script` 在同時跑 clippy 時失敗一次，每段 100 ms 要至少 30 個取樣，第一段只有 29 個。[RFC 0283](../0283-css-import/progress.md) 記過一樣的情形。

### WPT

release。前面是做之前的（`details.md` 的「WPT 的基準」；標 * 的是第 2 段做完時才量的，第 1、2 段和它們幾乎無關），後面是做完的：

| 目錄 | 整份過的檔 | 子測試 |
| --- | --- | --- |
| `css-env` | 0 → 10／11 | 13 → 52／53 |
| `css-will-change` | 13 → 50／53 | 127 → 173／173 |
| `css-align` | 90 → 123／297 | 2,687 → 3,769／5,311 |
| `css-grid/parsing` | 36 → 39／61 | 1,026 → 1,230／1,598 |
| `css-grid/abspos` * | 76 → 158／209 | 535 → 2,010／3,510 |
| `css-flexbox` * | 1,071 → 1,107／1,410 | 3,361 → 3,390／4,755 |
| `css-logical` | 65 → 73／92 | 990 → 1,002／1,366 |
| `css-box/parsing` * | 23 → 27／29 | 235 → 243／255 |
| `pointerevents/parsing` | 1 → 3／3 | 3 → 15／15 |

- **全部做完後再跑一次清單裡的**（`css-variables`、`css-cascade`、`css-transforms`、`css-position`、`CSS2`、`css-flexbox`、`css-grid`、`filter-effects`、`cssom`、`intersection-observer` 等 19 個目錄，6,735 份、42,360 個子測試）：沒有這份弄壞的。和預期不同的有 12 份，1 份是 `cssom/getComputedStyle-calc.html` 用到的 `env()` 現在過了，預期已經更新，其他的列在下面。
- **加進清單的**：`css-env` 和 `css-will-change` 整個目錄；其他目錄裡用到 `will-change`、整份過的 48 份；用到第 3 段的值、整份過的 344 份，不收直排的，也不收 subgrid 和 `grid-lanes` 目錄裡碰巧過的。
- **還沒過的**：
  - `css-env/env-revert-rule.html` 要 `revert-rule`；`css-will-change` 的三份都寫在 `<span>` 上（非 atomic 的 inline 元素沒有盒子，路線圖的 C6）。
  - `css-align/parsing` 剩下 `last baseline`、`align-content: baseline`、`legacy`（README 的「不在範圍內」）和 `gap: normal` 的 computed value；其他目錄多半是直排的。
  - `css-align/blocks/align-content-block-002.html` 到 `-011.html` 這 10 份各剩 `baseline` 和 `last baseline`。
  - `css-box/parsing` 剩下 `margin-trim`；`css-color-adjust/parsing` 剩下 Chrome 也沒有的 `color-adjust`。
- **以前碰巧過、現在沒過的**：以前測試頁和參考頁少了同一樣東西，所以一樣。
  - `css-transforms/individual-transform/stacking-context-001.html`：參考頁的 `will-change: transform` 現在會疊放，測試頁要的是「還在延遲的動畫也算 `will-change`」，這份不做。
  - 9 份直排的，其中 `css-grid/grid-items/grid-items-minimum-width-vertical-*-002.html` 兩份在清單裡，標成失敗。
  - `css-align/blocks/align-content-block-display-coverage.html` 的 `ruby-text`：machopo 沒有 ruby，`display` 停在上一個值，所以照著置中。
- **和預期不同、和這份無關、沒有動的**：
  - 做之前的版本（`549663911`）結果一樣，照樣不過的：`filter-effects/drop-shadow-clipped-001.html`（整張是白的）、`filter-effects/will-change-blur-filter-under-clip.html`。
  - 做之前的版本結果一樣，標成失敗、其實會過的：`css-position/sticky/position-sticky-transforms.html`、`CSS2/margin-padding-clear/margin-collapse-009.xht`、`CSS2/tables/table-anonymous-objects-214.html`、`css-contain/contain-paint-clip-002.html`。
  - 做之前的版本結果一樣的 `web-animations`：`computed-keyframes-shorthands`，`interfaces` 的 4 份和 `responsive` 的 5 份。`accumulation-per-property-002`、`addition-per-property-002`、`interpolation-per-property-002` 只多了 `touch-action` 的子測試，都過。
  - 第 2 段的版本結果一樣的：`CSS2/floats` 的 `float-nowrap-8`、`float-nowrap-9`、`new-fc-beside-adjoining-float`、`new-fc-separates-from-float-2`，`CSS2/floats-clear/clear-on-parent-and-child`，`html/rendering/widgets` 的 `input-type-button-clip`、`input-text-overflow-ellipsis-focused`。

### mutation test

164 條，都抓到：`env()` 28 條，`will-change` 40 條，第 3 段 92 條（spec 在「RFC 0285 stage 3」那個 commit 的這個資料夾裡），block 容器的 `align-content` 4 條（spec 沒有留）。

- **第 3 段第一輪沒抓到的 9 條**：7 條補了測試；`parse_grid` 裡一個多餘的檢查，拿掉；1 條等價。
- **等價的**，沒有放進 spec，記在 `docs/test-gaps.md`：
  - `substitute_var` 和 `substitute_env` 最後的長度檢查。
  - 盒子不再需要 `justify-self: normal` 時還留著。只有沿用的盒子換到（或離開）inline 元素裡才看得出來，而那時盒子一定重建：在那裡放 `panic!`，`layout` 的 651 個測試都沒有碰到。

### 過程中找到的 bug

原本就有的，一起修了，都補了測試：

- **備用值前後的註解留在值裡**：`env(x, /* c */ 10px)`，`getComputedStyle()` 讀得到，`var()` 的也是。Chrome 兩個走同一段（`AppendDataWithFallback`），都不算在值裡。
- **`justify-items` 算到了匿名盒子和 inline 元素裡的 block**：`css-align/blocks` 的 `justify-items-anonymous.html` 和 `justify-self-block-in-inline-002.html`。
- **block 容器的 `align-content: center`、`end` 放不下時切掉開頭**：收尾時看 `css-align/blocks/align-content-block-003.html` 為什麼不過才發現。照規範改成靠開頭，5 份各多過 3 個子測試，`align-content-block-overflow-000.html` 整份過。
- **空的 grid 容器沒有照格線撐開**：`css-grid/abspos/positioned-grid-items-019.html`。修好之後另外 6 份也過了，像 `empty-grid-001.html` 和 `grid-auto-repeat-dynamic-*.html`。

找到、沒有修的：只有文字或 inline 內容的 block 容器和表格的 cell，`align-content` 沒有作用。taffy 有給它用的函式（`compute_block_align_content_offset`），`layout` 還沒有接。

原本沒有測試守住、順便補上的：`IntersectionObserver` 往上看不只一層 effect node。

### 沒有做的

- Linux 和 Windows 沒有跑過。這份沒有動到平台專屬的程式。
- 沒有在真的 Chrome 上對照，值和規則照 2026-12-30 讀的原始碼。
- 效能沒有量。

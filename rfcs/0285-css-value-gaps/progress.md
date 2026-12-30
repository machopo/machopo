# RFC 0285 的進度：CSS 值的小件

<!-- 設計理由寫在 README.md，查證寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-30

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
| | 在視窗裡：有值的名字當 padding，不認得的用 `var()` 當寬度，`var()` 變了就跟著變 | `test.py scenarios css-values` |
| `will-change` | 寫法：`auto` 只能單獨寫，不收的關鍵字，名字照原樣讀回來；`CSS.supports()` | `cargo test -p style_resolver --test it will_change`，`cargo test -p style --test it will_change_is_computed_as_written`，`test.py wpt css/css-will-change` |
| | 每個名字有什麼作用，連同別名、shorthand 和還沒有的 property | `cargo test -p css will_change` |
| | 旗標對 stacking context、containing block 和 `preserve-3d` 的影響 | `cargo test -p computed_style will_change` |
| | `will-change: z-index` 只在 `z-index` 有作用的地方算 | `cargo test -p style --test it will_change_z_index` |
| | 裡面的絕對定位和 `fixed` 以誰為準；表格的 cell 也是 | `cargo test -p layout --test it will_change`，`cargo test -p layout --test it a_containing_cell` |
| | 開關 `will-change` 時，裡面有盒子換了 containing block 才重新排版 | `cargo test -p layout --test it containing_blocks_follow` |
| | 固定的背景、Backdrop Root、`IntersectionObserver` 的扭曲判斷 | `cargo test -p paint --test it` 的 `fixed_background`、`backdrop_root`、`distorts` |
| | `offsetParent` | `cargo test -p dom_api --test it offsets_are` |
| | 在視窗裡：`fixed` 的盒子跟著寫了 `will-change: transform` 的卡片 | `test.py scenarios css-values` |
| `grid` shorthand | 三種寫法，沒寫到的 longhand 回到初始值；寫錯的無效；`cssText` 和 longhand 之間換來換去，湊不成一種寫法時是空字串 | `cargo test -p style_resolver --test it grid_reads_back`，`cargo test -p style_resolver --test it shorthands_read_back`，`test.py wpt css/css-grid/parsing` |
| | `auto-flow` 真的照列或欄加格線 | `cargo test -p layout --test it the_grid_shorthand_flows_items` |
| 對齊 | 哪些收 `safe`、`unsafe`、`left`、`right`；`flex-start` 的 computed value 是 `flow-start` | `cargo test -p style_resolver --test it cssom`，`cargo test -p style --test it alignments_are_computed`，`test.py wpt css/css-align` |
| | 放不下時 `safe` 靠開頭，`unsafe` 照樣置中：flex、grid 和絕對定位 | `cargo test -p layout --test it safe` |
| | `left`、`right` 在兩個方向和直的 flex 容器裡；`self-start` 照項目自己的方向 | `cargo test -p layout --test it left_and_right`，`cargo test -p layout --test it items_align_to_sides`，`cargo test -p layout --test it self_start` |
| | `justify-items` 不算到匿名盒子和 inline 元素裡的 block | `cargo test -p layout --test it justify_items` |
| float 和 clear | 照容器的方向，不是自己的；在一行裡、區塊之間、表格、`<svg>`；容器的 `direction` 變了跟著換邊 | `cargo test -p layout --test it flow_relative`，`test.py wpt css/css-logical` |
| 只收下的 | `touch-action` 和 `print-color-adjust` 的寫法、computed value、會不會繼承；改了不重新排版 | `cargo test -p style --test it the_properties_parsed_only`，`cargo test -p layout --test it a_property_parsed_only`，`test.py wpt pointerevents/parsing` |
| 第 3 步在視窗裡 | 變窄之後 `safe center` 的第一步還看得到，`float: inline-end` 在右邊，`grid` 的兩欄是 1:2 | `test.py scenarios css-values` |

## 做過的檢查

### 第 1 步：`env()`（2026-12-30，macOS，Apple M4）

- **WPT**（release）：`css-env` 從 0／11 份、13／53 個子測試變成 10／11 份、52／53 個，整個目錄加進清單；剩下的 `env-revert-rule.html` 要 `revert-rule`。原本標成失敗的兩個 `env()` 子測試（`css-properties-values-api/unit-cycles.html`、`container-queries/query-evaluation-style.html`）過了，預期拿掉。`css-env`、`css-variables`、`css-properties-values-api`、`css-conditional` 清單裡的 701 份、4,134 個子測試，沒有非預期的結果。
- **WPT 找到的**：備用值前面的註解（`env(x, /* c */ 10px)`）原本留在值裡，`getComputedStyle()` 讀得到。Chrome 的 `var()` 和 `env()` 走同一段（`AppendDataWithFallback`），前後的空白和註解都不算，所以在兩個共用的地方改，`var()` 的也對了。
- **mutation test**（`mutants-env.toml`）：28 條，全部抓到：解析 7 條、換值 9 條、快速檢查 2 條、值的表 3 條、`style()` 5 條、`@property` 2 條。
- **沒有放進清單的**：`substitute_var` 和 `substitute_env` 最後的長度檢查，拿掉也看不出來（`docs/test-gaps.md` 的「等價、不用處理的 mutation」）。
- **跑過的**：`cargo test --workspace`（11,736 個通過，13 個 ignored）、`cargo fmt --check`、clippy、`sanity.py` 的八項、`test.py scenarios css-values`。
- **沒有做的**：Linux 和 Windows 沒有跑；沒有在真的 Chrome 上對照，值和規則照原始碼。

### 第 2 步：`will-change`（2026-12-30，macOS，Apple M4）

- **WPT**（release）：`css-will-change` 從 13／53 份、127／173 個子測試變成 50／53 份、173／173 個，整個目錄加進清單。剩下三份都寫在 `<span>` 上（非 atomic 的 inline 元素沒有盒子，路線圖的 C6）。其他目錄裡用到 `will-change`、整份過的 48 份也加進清單。
- **原本標成失敗、現在過了的**：`transform-fixed-bg-008.tentative.html`、`getBoundingClientRect-scroll.html`、`cross-origin-occlusion.sub.html`、`css-logical/parsing` 的 `padding-block-inline-computed.html` 和 `margin-block-inline-computed.html`，預期拿掉。
- **原本碰巧過、現在標成失敗的**：`css-transforms/individual-transform/stacking-context-001.html`。它的參考頁用 `will-change: transform` 疊放，以前兩頁都沒有疊，所以一樣；現在參考頁對了，測試頁要的是「還在延遲的動畫也算 `will-change`」，那是這份不做的（README 的「不在範圍內」）。限制補上了延遲這一種。因為它，另外找出參考頁或共用檔案用到 `will-change` 的測試補跑，清單裡的都符合預期。
- **和這次無關的非預期結果**：`web-animations` 的 `accumulation-per-property-002`、`addition-per-property-002`、`interpolation-per-property-002`、`computed-keyframes-shorthands` 共 41 個子測試，和 `filter-effects/will-change-blur-filter-under-clip.html`（拿掉 `will-change` 一樣失敗）。編了第 1 步的版本對照，結果一樣，沒有動。
- **mutation test**（`mutants-will-change.toml`）：40 條，全部抓到。解析和名字的表 17 條，`computed_style`、`css` 和 cascade 14 條，排版、繪圖、`IntersectionObserver` 和 `offsetParent` 9 條。在工作目錄外的副本裡跑。
- **順便補上的測試**：`IntersectionObserver` 往上看不只一層 effect node，原本沒有測試守住（`docs/test-gaps.md` 那一條拿掉）。
- **跑過的**：`cargo test --workspace`（11,744 個通過，13 個 ignored）、`cargo fmt --check`、clippy、`sanity.py` 的八項、`test.py scenarios css-values`（截圖看過）；WPT 跑了 `css-will-change`、`css-transforms`、`css-logical/parsing`、`intersection-observer/v2`、`web-animations/animation-model`，和其他目錄裡用到 `will-change` 的測試。
- **沒有做的**：Linux 和 Windows 沒有跑；沒有在真的 Chrome 上對照，值和規則照原始碼。

### 第 3 步：`grid`、對齊、float 和只收下的（2026-12-30，macOS，Apple M4）

- **WPT**（release，前面是第 2 步的版本，子測試在後）：

  | 目錄 | 以前 | 現在 |
  | --- | --- | --- |
  | `css-align` | 90／297 份、2,687／5,311 | 122 份、3,754 |
  | `css-grid/parsing` | 36／61 份、1,026／1,598 | 39 份、1,230 |
  | `css-grid/abspos` | 76／209 份、535／3,510 | 158 份、2,010 |
  | `css-flexbox` | 1,071／1,410 份、3,361／4,755 | 1,107 份、3,390 |
  | `css-logical` | 65／92 份、990／1,366 | 73 份、1,002 |
  | `css-box/parsing` | 23／29 份、235／255 | 27 份、243 |
  | `pointerevents/parsing` | 1／3 份、3／15 | 3 份、15 |

  兩個版本都跑過的 4,816 份裡，多 211 份整份通過。用到這些值、整份過的 343 份加進清單，不收直排的和 subgrid、`grid-lanes` 目錄裡碰巧過的。
- **`css-align/parsing` 還沒過的**：`last baseline`、`align-content: baseline`、`legacy`（README 的「不在範圍內」）和 `gap: normal` 的 computed value。`css-box/parsing` 剩下的是 `margin-trim`，`css-color-adjust/parsing` 剩下的是 Chrome 也沒有的 `color-adjust`。
- **以前碰巧過、現在沒過的 10 份**：9 份是直排的，以前測試寫的對齊或 `grid` 無效，橫著排剛好一樣；其中 `css-grid/grid-items/grid-items-minimum-width-vertical-*-002.html` 兩份在清單裡，標成失敗。另一份是 `css-align/blocks/align-content-block-display-coverage.html` 的 `ruby-text`：machopo 沒有 ruby，`display` 停在上一個值，所以照著置中。
- **WPT 找到的、一起修的**：
  - `justify-items` 算到了匿名盒子和 inline 元素裡的 block（`css-align/blocks/justify-items-anonymous.html`、`justify-self-block-in-inline-002.html`）。
  - 空的 grid 容器沒有照格線撐開（`css-grid/abspos/positioned-grid-items-019.html`）。修好之後另外 6 份也過了，像 `empty-grid-001.html` 和 `grid-auto-repeat-dynamic-*.html`。
- **和這次無關的非預期結果**：`web-animations` 的 `*-per-property-002.html` 三份（第 2 步查過），和第 2 步的版本結果一樣的七份：`CSS2/floats` 的 `float-nowrap-8`、`float-nowrap-9`、`new-fc-beside-adjoining-float`、`new-fc-separates-from-float-2`，`CSS2/floats-clear/clear-on-parent-and-child`，`html/rendering/widgets` 的 `input-type-button-clip`、`input-text-overflow-ellipsis-focused`。沒有動。
- **mutation test**（`mutants-shorthand-alignment.toml`）：92 條，全部抓到：解析、寫回來和 computed value 60 條，排版 32 條。第一次跑有 9 條沒抓到：7 條補了測試；`parse_grid` 裡一個多餘的檢查，拿掉；一條等價，不在檔案裡。在工作目錄外的副本裡跑。
- **等價的那一條**：盒子不再需要 `justify-self: normal` 時還留著。只有沿用的盒子換到（或離開）inline 元素裡才看得出來，而那時盒子一定重建：在那裡放 `panic!`，`layout` 的 651 個測試都沒有碰到。
- **不穩定的測試**（和這次無關，沒有改）：`bindings` 的 `cpu_profiles::idle_and_busy_out_of_script` 在同時跑 clippy 時失敗一次。它每 1 ms 取樣一次，要 100 ms 裡至少有 30 個樣本，機器忙的時候只拿到 29 個。第二次跑整套時通過。
- **跑過的**：`cargo test --workspace`（11,759 個通過，13 個 ignored）、`cargo fmt --check`、clippy、`sanity.py` 的八項、`test.py scenarios css-values`（截圖看過）。
- **沒有做的**：Linux 和 Windows 沒有跑；沒有在真的 Chrome 上對照，值和規則照原始碼。

# RFC 0285 的進度：CSS 值的小件

<!-- 設計理由寫在 README.md，查證寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-30

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 `env()` | ✅ | 2026-12-30 |
| 2 `will-change` | ✅ | 2026-12-30 |
| 3 `grid` shorthand、對齊、float 和 clear 的邏輯值、`touch-action`、`print-color-adjust` | — | |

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

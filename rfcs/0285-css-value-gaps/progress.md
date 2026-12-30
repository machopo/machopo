# RFC 0285 的進度：CSS 值的小件

<!-- 設計理由寫在 README.md，查證寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-30

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 `env()` | ✅ | 2026-12-30 |
| 2 `will-change` | — | |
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

## 做過的檢查

### 第 1 步：`env()`（2026-12-30，macOS，Apple M4）

- **WPT**（release）：`css-env` 從 0／11 份、13／53 個子測試變成 10／11 份、52／53 個，整個目錄加進清單；剩下的 `env-revert-rule.html` 要 `revert-rule`。原本標成失敗的兩個 `env()` 子測試（`css-properties-values-api/unit-cycles.html`、`container-queries/query-evaluation-style.html`）過了，預期拿掉。`css-env`、`css-variables`、`css-properties-values-api`、`css-conditional` 清單裡的 701 份、4,134 個子測試，沒有非預期的結果。
- **WPT 找到的**：備用值前面的註解（`env(x, /* c */ 10px)`）原本留在值裡，`getComputedStyle()` 讀得到。Chrome 的 `var()` 和 `env()` 走同一段（`AppendDataWithFallback`），前後的空白和註解都不算，所以在兩個共用的地方改，`var()` 的也對了。
- **mutation test**（`mutants-env.toml`）：28 條，全部抓到：解析 7 條、換值 9 條、快速檢查 2 條、值的表 3 條、`style()` 5 條、`@property` 2 條。
- **沒有放進清單的**：`substitute_var` 和 `substitute_env` 最後的長度檢查，拿掉也看不出來（`docs/test-gaps.md` 的「等價、不用處理的 mutation」）。
- **跑過的**：`cargo test --workspace`（11,736 個通過，13 個 ignored）、`cargo fmt --check`、clippy、`sanity.py` 的八項、`test.py scenarios css-values`。
- **沒有做的**：Linux 和 Windows 沒有跑；沒有在真的 Chrome 上對照，值和規則照原始碼。

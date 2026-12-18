# RFC 0234 的進度：CSS Container Queries

開始日期：2026-12-18

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：屬性、語法、`@container` 解析／`RuleSet`、`CSSContainerRule` CSSOM 與隱含 containment | 完成 | 2026-12-18 |
| 第 2 階段：單趟交錯 Style／Layout、`ContainerQueryEvaluator`、`cq*` 實值與 `getComputedStyle` | 待辦 | |
| 第 3 階段：WPT 收斂納管、`about:demo` 與情境、文件定稿 | 待辦 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `container-type`、`container-name`、`container` 解析／計算值／序列化與隱含 containment | 單元測試、mutation test 與 WPT `container-*-parsing.html`、`container-*-computed.html`、`container-type-containment.html` |
| `@container` 解析／序列化／巢狀與 `CSSContainerRule` CSSOM | 單元測試、mutation test 與 WPT `at-container-parsing.html`、`at-container-serialization.html`、`idlharness.html` |
| 單趟交錯 Style／Layout、`ContainerQueryEvaluator` 零重算、`cq*` 單位、Shadow DOM、偽元素、`getComputedStyle` 與動畫／過渡 | 單元與整合測試、mutation test 與 WPT `css/css-conditional/container-queries/` |
| `about:demo` 與自動化情境 | `python3 scripts/test.py scenarios container-queries` 與截圖視覺確認 |

## 做過的檢查

### 第 1 階段（2026-12-18）

- `cargo test --workspace`：全 workspace 單元測試、整合測試與 doc-tests 通過（新增測試含 `css::container::tests::*`、`style_resolver::cascade::tests::container_units_bypass_mpc_and_record_axes`、`dom_js::style_sheets::container_rule_cssom`、`layout::contain::container_type_implicit_containment`）。
- `cargo fmt --check` 與 `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 警告）。
- `python3 scripts/sanity.py` 全 8 項（`deps`、`spans`、`boundary`、`tla`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過。
- 突變測試（`python3 scripts/test.py mutate`）：14 / 14 全部抓到（涵蓋 `implied_contain`、`container_type` BFC、`cq*` 軸追蹤與視口回退、`container-name` 保留字、`container` shorthand 序列化、未知特徵選取失敗、`aspect-ratio` 交叉相乘、`RuleSet` 巢狀前綴鏈、MPC 寫入與 partial-hit backfill 排除、`@media` `cqw` 支援與 `CSSContainerRule.conditions` FrozenArray），完成後確認暫存備份已清除、原始檔完整還原。

# RFC 0241 的進度：CSS Style Container Queries（`@container style(...)` 與 Style Range Queries）

開始日期：2026-12-19

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 語法、序列化、求值引擎與 CSS Color 4 色彩相等（`computed_style`、`css`） | ✅ 完成 | 2026-12-19 |
| 2. `style` 執行期整合、動態失效、WPT 收斂納管與情境驗證 | ⬜ 未開始 | — |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| CSS Color 4 § 12 色彩相等（跨色空間、無效色相邊界、顯式 `none`、`StyleColor` 與清單自訂值） | `cargo test -p computed_style --lib color_space::tests::css_color_equal_cross_space_missing_and_powerless_hues`、`cargo test -p computed_style --lib variables::tests::typed_values_distinguish_raw_and_variants` |
| `@container style(...)` 宣告與範圍語法解析、序列化、求值引擎、`RuleSet` 旗標與相對 URL 擷取 | `cargo test -p css --lib container::tests::` |
| `CSSContainerRule` CSSOM `style(...)` 小寫規範化與未知函式保留原文 | `cargo test -p dom_js --test it style_sheets::` |

## 做過的檢查

### 第 1 階段（2026-12-19，macOS Apple Silicon）

- **新測試**：
  - `computed_style`：新增 `color_space::tests::css_color_equal_cross_space_missing_and_powerless_hues`（涵蓋 9 組跨色空間等價黑色、6 組顯式 `none` 非等價黑色、`lch` `0.0015`/`0.0016` 與 `oklch` `0.000004`/`0.000005` 精確含等邊界、`hsl`/`hwb` 無效色相、色相 0°/360° 環繞與 `StyleColor::style_query_eq`），並於 `variables::tests::typed_values_distinguish_raw_and_variants` 補齊 `ComputedCustomValue::style_query_eq` 單值與 `+`/`#` 清單測試（27/27 通過）。
  - `css`：新增 `container::tests::style_query_parsing_and_serialization`（涵蓋 WPT `at-container-style-parsing.html` 全 35 條已知與 8 條未知條件、`at-container-style-serialization.html` 全 17 條與 `container-rule-cssom.html`）、`style_query_declaration_evaluation`、`style_query_range_evaluation` 與 `rule_set_tracks_style_queries_and_resolves_query_urls`（79/79 通過）。
  - `dom_js`：更新 `tests/it/style_sheets.rs` 的 `@container STYLE(--x: 1)` 序列化為 `style(--x: 1)` 並新增 `UNKNOWN(foo)` 保持原文檢查。
- **Mutation test**（`rfcs/0241-css-style-container-queries/stage1-mutations.toml`，17/17 全數抓到）：
  - 初跑抓到 10 條、漏掉 1 條（`style revert keyword does not always fail`：原測試僅對已設值的 `--foo` 測 `revert`，未覆蓋未設值 `--unset-var` 仍須回 `false`），補齊 `--unset-var: revert` 與 `--unset-var: revert-layer` 斷言後重跑 **17/17 全部抓到**（涵蓋 `lch`/`oklch` 邊界、跨色空間顯式 `none`、Oklab 轉換、色相環繞、清單色彩等價、未知特徵傳播、布林反轉、空值對 guaranteed-invalid、已註冊 IACVT、`revert`、非繼承 `unset`、範圍混向拒絕、`BareZero` 長度比對、雙邊範圍第二段、`RuleSet::has_style_container_queries` 與 `stylesheet` URL 解析）。
- **品質與全量檢查**：
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 全部零警告通過。
  - `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）全部通過。
  - `cargo test --workspace --no-fail-fast`：8,404 passed；高併發期間於無關之 `shell` 測試偶發 1 筆既有時序波動（`webdriver::frames_of_another_site_are_worked_in`），單獨複驗通過；初跑時亦曾見 1 筆無關 `shell` 測試波動（`blob_registry::indexed_db_blobs_persist_across_reopen_self_copy_delete_and_keypaths`，單獨複驗通過）。

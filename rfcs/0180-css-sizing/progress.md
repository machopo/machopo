# RFC 0180 的進度：CSS Sizing（Intrinsic／`stretch` 關鍵字、`aspect-ratio` 與 `contain-intrinsic-size`）

開始日期：2026-12-09

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 0 步（前置）：升級 `../third_party/taffy` fork 至上游 `6d53ad8f15`（2026-12-08） | 完成 | 2026-12-09 |
| 第 1 段：Sizing 關鍵字（`min-content`、`max-content`、`fit-content`、`fit-content(<lp>)`、`stretch` 與 `-webkit-*`） | 完成 | 2026-12-09 |
| 第 2 段：`aspect-ratio` | 待辦 | |
| 第 3 段：`contain-intrinsic-size` 與收尾 | 待辦 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 第 0 步：`taffy` 升級至 `6d53ad8f1512974d8bdeb9d1a298702388106173`（v0.16.1），適配 `CalcHandle` 與 `CacheTree::cache_get(&self)`（`layout`、`ui`）；舊 tip 標記本機 tag `machopo-2026-12-09`（`0de7a64fed`） | `python3 scripts/ci.py third-party`；移除 7 份上游修復的 float／BFC／table-beside-float `.ini` |
| 第 1 段（`taffy` Patch 1，commit `96b4cc4e`、`HEAD` `c07528b209131510d6cec8bd49b904e45c24bd1b`）：`CoreStyle`/`Style` 的 `min_size`/`max_size` 改為 `Size<Dimension>`，新增 `resolve_min_max_sizing_keyword` 並支援 root、block、float、BFC slot、oof、flexbox（含 indefinite main-axis `min-*: stretch` 解析為 0 及 wrap cross-axis `max-*: stretch` 依 flex line clamp）、grid | `cargo test --manifest-path ../third_party/taffy/Cargo.toml --no-fail-fast`（195 unit + 188 `hand_written` 含 9 支 `min_max_sizing_keywords` + 6,841 XML + 5 doctest，全過）、`clippy --lib -- -D warnings`（0 warning）、`fmt --check`、`--no-default-features --features block_layout`；`patches/taffy/` 匯出 3 份 patch 對應 `c07528b20913` |
| 第 1 段（`computed_style` / `css`）：扁平 `Copy` `Size` 與 `MaxSize`；`Value::FitContentLimit(LengthPercentage)` 直接放在 `Value` 上以保住 niche optimization；`SizeParseKind` 區分 `Auto`/`Max`/`FlexBasis` 並拒絕負數／空白／多餘 token；宣告值保留 4 個 `-webkit-*` 前綴，computed value 正規化為標準關鍵字（對齊 Blink）；`fit-content(<lp>)` 支援插值與負值裁切 | `computed_style_is_compact_and_shares_border_singletons`（`<= 176 B`）、`declaration_types_stay_compact`（`Value <= 24 B`、`Declaration <= 32 B`、`PropertyValue <= 40 B`）、`css::property_set::tests::sizing_keywords_parse_and_serialize_specified_values`、`style` 的 `computed::sizing_keywords_and_webkit_aliases_compute_to_standard`、`interpolation::sizing_keywords_and_fit_content_limit`、`matched_properties::fit_content_limit_respects_font_size_and_viewport` |
| 第 1 段（`layout` / `replaced` / `table`）：`taffy_style()`、`replaced_taffy_style()`、`compute_inline()`、`keyword_space()`、`atomic_keyword_width_bound()`、`replaced.rs`（含 `width: stretch` + `percent_base.is_some()` 判斷與自然比例保持）、`table.rs`（table 與 cell 關鍵字、height `stretch`、cell child 重排） | `layout` 的 `block::sizing_keywords_on_blocks_flex_grid_abspos_and_floats`、`inline_block::atomic_inline_and_replaced_sizing_keywords`、`tables::table_and_cell_sizing_keywords` |
| 第 1 段 WPT 與 reftest 收斂／納入 | 收斂 39 份既存 `.ini`（16 份全過刪除：6 份 `css-sizing/parsing/*-valid`、6 份 `css-sizing/animation/*-interpolation`、2 份 `css-logical/parsing/max-*-computed`、`css-tables/tentative/table-width-redistribution.html`、`css-flexbox/flex-base-size-ignores-max-width.html`；23 份縮減並更新過時 `#` 註解，0 新增失敗）；於 `tests/wpt/include.txt` 新納入 36 支全過 WPT（5 支 `parsing/*-computed` + 31 支 `stretch/*`）；35 支 layout reftest 全過 |
| 第 1 段硬性不變量與平行隔離 | 0 新 `unsafe`、0 新 `GcObject`、未碰觸 Track A 隔離路徑（`crates/dom_api/src/interfaces.rs`、`crates/dom_js`、`crates/net`、`crates/browser`、`crates/dom/src/image.rs`） |

## 第 1 段 Mutation Test（`rfcs/0180-css-sizing/mutate-stage1.toml`）

| 範圍 | 條數 | 結果 | 備註 |
| --- | --- | --- | --- |
| `crates/css/src/properties.rs`（`SizeParseKind`、`fit-content` 負值、`compute`/`compute_max` `-webkit-*` 正規化） | 6 | 6 caught | `css` / `style` 指定測試抓到 |
| `crates/css/src/serialize.rs`（保留 `-webkit-fill-available` / `-webkit-min-content` 前綴） | 2 | 2 caught | `sizing_keywords_parse_and_serialize_specified_values` 抓到 |
| `crates/css/src/computed.rs`（`Size::Stretch` / `MaxSize::Stretch` 序列化） | 2 | 2 caught | `computed::sizing_keywords_and_webkit_aliases_compute_to_standard` 抓到 |
| `crates/css/src/interpolate.rs`（`Size` / `MaxSize` 的 `FitContentLimit` 插值與負值裁切） | 4 | 4 caught | `interpolation::sizing_keywords_and_fit_content_limit` 抓到 |
| `crates/layout/src/lib.rs`（`taffy_style`、`compute_inline` `fit_content`、atomic inline `Stretch`、`keyword_space` `%`） | 5 | 5 caught | `disable fit_content` 由 `layout --test it` 抓到；另 `!is_stretch()` 與 `ContentSize` 兩條初測漏網經確認為等價防禦，已記至 `docs/test-gaps.md` |
| `crates/layout/src/replaced.rs`（`width_auto` 排除明確 `Stretch`） | 1 | 1 caught | 初測漏網 → 補 `<canvas style='width: stretch; max-height: 40px'>` 測試並補 `percent_base.is_some()` 判斷後抓到 |
| `crates/layout/src/table.rs`（table `css_width` / `css_height` `Stretch`、cell `min_width` `MaxContent`） | 3 | 3 caught | `tables::table_and_cell_sizing_keywords` 抓到 |
| `../third_party/taffy/src/compute/{common/sizing_keyword,flexbox}.rs`（Patch 1 核心與 2 項 flexbox 修正） | 3 | 3 caught | `taffy` `min_max_sizing_keywords` 抓到 |
| **合計** | **26** | **26 caught（0 missed）** | 另 2 條等價守衛記於 `docs/test-gaps.md`；跑完確認 `target/mutate/` 為空且 `../third_party/taffy` 工作目錄乾淨 |

## 做過的檢查

- 2026-12-09：完成現況盤點、上游 `DioxusLabs/taffy` commit 比對（`4aca4f4933..6d53ad8f15`，30 commits）、Chromium `main` Blink 原始碼核對（`length.h`、`css_parsing_utils.cc`、`style_builder_converter.cc`）與 `1A`/`2C`/`3A`/`4C` 設計確認。
- 2026-12-09（第 0 步）：升級 `../third_party/taffy` 至 `6d53ad8f15`（v0.16.1），跑 `css/CSS2/floats`、`floats-clear`、`css-flexbox`、`css-grid`、`css-sizing`、`visudet`、`css-position`、`css-tables`、`css-align`、`css-contain` 共 1,672 支 WPT（14,926 checks），0 退步，移除 7 份上游已修復 `.ini`。
- 2026-12-09（第 1 段 `taffy`）：`cargo test --manifest-path ../third_party/taffy/Cargo.toml --no-fail-fast` 全過（195 unit + 187 → 188 `hand_written` 含 9 支 `min_max_sizing_keywords` + 6,841 XML + 5 doctest）、`clippy --lib -- -D warnings` 0 warning、`fmt --check` 通過、`--no-default-features --features block_layout` 通過；`python3 scripts/ci.py patches taffy` 匯出 3 份 patch 對應 `c07528b20913`。
- 2026-12-09（第 1 段 WPT / reftest）：
  - `css/css-sizing`、`css/css-tables/tentative/table-width-redistribution.html`、`css/css-logical/parsing`、`css/css-box/parsing`、`css/css-values/calc-size/animation`：188 支（8,709 checks / 8,521 subtests），0 unexpected results。
  - `css/css-flexbox`：284 支（1,646 checks / 1,362 subtests），0 退步、1 `UNEXPECTED-PASS`（已刪除 `flex-base-size-ignores-max-width.html.ini`）。
  - `css/css-grid`、`css/css-position`、`css/css-tables`、`css/CSS2/visudet`：623 支（7,305 checks / 6,682 subtests），0 unexpected results。
  - `scripts/test.py reftest --processes 4 block flex grid floats inline tables position`：35/35 全過。
  - 備註：第 0 步掃描到 6 份既有與本次無關的 `UNEXPECTED-PASS` `.ini`（源自先前 commit `57d47f22`：`css/CSS2/floats/{new-fc-beside-adjoining-float,new-fc-separates-from-float-2}.html.ini`、`css/CSS2/floats-clear/clear-on-parent-and-child.html.ini`、`css/css-contain/contain-paint-clip-002.html.ini`、`css/CSS2/margin-padding-clear/margin-collapse-009.xht.ini`、`css/css-overflow/text-overflow-020.html.ini`），保留未動以避免混入。
- 2026-12-09（第 1 段 mutation test）：26/26 caught（初測 24/26，補測並重跑後 `replaced.rs` 與 `compute_inline` `fit_content` 皆 caught；`!is_stretch()` 與 `ContentSize` 確認為等價防禦並記於 `docs/test-gaps.md`）。
- 2026-12-09（第 1 段全套驗證）：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`（0 warning / 0 error）、`scripts/sanity.py` 全 7 項（`deps`/`spans`/`boundary`/`unsafe`/`tests`/`numerics`/`docs`，585 份文件）、`scripts/ci.py third-party`、LF 檢查（0 CR）、`caffeinate -i cargo test --workspace --no-fail-fast`（63 test binaries，6,638 passed / 0 failed / 1 ignored）。

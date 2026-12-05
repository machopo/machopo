# RFC 0157 的進度：ComputedStyle 全分組、MPC partial hit 與殘餘熱點優化

開始日期：2026-12-04

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：低風險止血與高頻小重算加速（1A-a、1B-1a、1B-2a） | 完成 | 2026-12-05 |
| 第 2 段：`ComputedStyle` 分組重構 | 待開始 | |
| 第 3 段：`MatchedPropertiesCache` partial hit 與 `GroupCache` | 待開始 | |
| 第 4 段：SVG Presentation Hints 深度優化 | 待開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 第 1 段（1A-a）：`ComputedStyle::PartialEq` 與 `Transitions::PartialEq` 的 `Arc::ptr_eq` 短路、逐群組相等性檢查，以及 `SvgInherited`／`SvgNonInherited` 拆分（繼承零 heap 分配、非繼承 SVG 隔離、`same_inherited` 動態傳播） | `cargo test -p computed_style --lib`、`cargo test -p style --test it -- style_groups:: svg::` |
| 第 1 段（1B-1a）：`Walk::element` clean 兄弟 O(1) 早退（含 `viewport_used`／`!removed_since_styled` debug 斷言、只讀 `Cx::animations_moved_on`、`siblings_below` 在關閉 debug verify 時的傳遞）、移除 `CHILDREN_ATTRIBUTES_CHANGED` 改作 `StyleFlags::EMPTY_CHANGED`、文字 `data_changed` 僅於空／非空切換時標記（不觸發 `:nth-child`）、`FormState::seen` 擴為 `u32` 與 `LINK_COLORS_SEEN` 單調旗標早退及 `FORM_SUBTREE_SEEN` 收窄 | `cargo test -p dom --test it style::`、`cargo test -p style --test it -- recalc:: hints:: animations:: invalidation::` |
| 第 1 段（1B-2a）：`FrameView::update_style_and_layout_for` 單鏈更新（跳過無關前後兄弟與子孫 iframe、父調整大小後仍正確更新目標鏈）、`FrameLayout::update_style_and_layout_for_selected` 與 `ApiCx::with_all_layout` 區分單 frame 查詢與跨 frame hit test／座標換算，以及 `FrameView::update_style_and_layout_only` 的 `LayoutTreeFlags::CLEAN` 早退（debug build 斷言 `BoxTree::update` 回傳空更新） | `cargo test -p renderer --lib update_style_and_layout_for`、`cargo test -p dom_api --test it geometry::` |

## 做過的檢查

### 第 1 段（2026-12-05，macOS ARM64 / Apple M4）

- **實作細節與設計微調**：
  - 原擬名 `SvgGeometry` 實作時改名 `SvgNonInherited`（欄位 `svg_non_inherited`、`svg_non_inherited_mut()`），避開與 `crates/gfx` 既有 `gfx::SvgGeometry` 重名並完整涵蓋漸層 `<stop>` 的 `stop_color`/`stop_opacity`（已同步更新 `README.md`、`details.md`、`docs/architecture.md`）。
  - `Walk::element` clean 兄弟早退原本在熱路徑檢查 `uses_viewport` 與 `removed_since_styled`，經 mutation test 檢核確認 `Walk::viewport_used` 改以 `self.viewport_used` 初始化後兩項皆為結構不變式，提昇為 `debug_assert!` 並移除熱路徑分支。
  - `dom::FormState::seen` 擴為 `u32` 加入 `LINK_COLORS_SEEN`，同時將 `form_inserted`/`form_removed` 原先誤含 `IFRAMES_SEEN`/`SCRIPTS_SEEN`/`DIRS_SEEN`/`EDITING_SEEN` 的遮罩收窄為 `FORM_SUBTREE_SEEN | PICTURES_SEEN`。
- **Mutation test（`stage1-mutants.toml`）**：
  - 第一輪 43 條抓到 35 條、1 條語法編不過、7 條沒抓到：據此補上 `same_inherited` 的 SVG 動態傳播測試（`style::svg::inherited_svg_change_propagates_to_children`）、關閉 debug verify 的 `siblings_below` 測試（`style::recalc::clean_sibling_fast_path_respects_sibling_descendant_invalidation`）、更新第二個子 frame 跳過第一個髒子 frame 與 `last_layout().laid_out > 0` 守衛（`renderer::frame_view::update_style_and_layout_for_updates_only_target_chain_and_skips_clean_box_tree`），並將 `viewport_used`/`removed_since_styled` 提昇為 `debug_assert!`。
  - 另確認 `FrameView::update_style_and_layout_inner` 開頭的 `target != Some(self.document_node)` 屬等價優化（內層迴圈的 `child.view_of(doc).is_none()` 已排除全部子 frame），已記進 `docs/test-gaps.md`「等價、不用處理的 mutation」。
  - 第二輪重跑 **`40 of 40 run: 40 caught`**（0 missed、0 build failed），所有原始碼檔案皆已確認還原。
- **全工作區測試與靜態檢查**：
  - `python3 scripts/sanity.py` 全部 7 項通過（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`：522 docs 通過）。
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 皆通過。
  - `cargo test --workspace`：**62 個 test suite、5,963 passed、0 failed、1 ignored**（首輪高併發執行時既有跨行程測試 `shell::webdriver::frames_of_another_site_are_worked_in` 出現一次子頁視窗尚未就緒之已知時序波動，單獨執行 2.47s 通過；並補上 `WebDriverQuery::Viewport` 改走 `with_all_layout` 防止巢狀同程子 frame 內嵌遠端 frame 讀取舊佈局後，完整重跑 `cargo test --workspace` 全數通過）。
  - 目標 reftest（`python3 scripts/test.py reftest --processes 6 cascade/ invalidation/ frames/ svg/ link/`）：**63 / 63 passed，0 unexpected**。
  - 目標 WPT（`python3 scripts/test.py wpt --processes 6 css/selectors/ css/css-transitions/ css/cssom-view/ svg/`）：**9,143 checks（8,536 subtests、607 tests），9,142 expected（1 known intermittent）、1 skipped、0 unexpected**。

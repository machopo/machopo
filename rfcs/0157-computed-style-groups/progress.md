# RFC 0157 的進度：ComputedStyle 全分組、MPC partial hit 與殘餘熱點優化

開始日期：2026-12-04

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：低風險止血與高頻小重算加速（1A-a、1B-1a、1B-2a） | 完成 | 2026-12-05 |
| 第 2 段：`ComputedStyle` 分組重構（2A-a、2A-1a、2A-2a、2B-a） | 完成 | 2026-12-05 |
| 第 3 段：`MatchedPropertiesCache` partial hit 與 `GroupCache` | 待開始 | |
| 第 4 段：SVG Presentation Hints 深度優化 | 待開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 第 1 段（1A-a）：`ComputedStyle::PartialEq` 與 `Transitions::PartialEq` 的 `Arc::ptr_eq` 短路、逐群組相等性檢查，以及 `SvgInherited`／`SvgNonInherited` 拆分（繼承零 heap 分配、非繼承 SVG 隔離、`same_inherited` 動態傳播） | `cargo test -p computed_style --lib`、`cargo test -p style --test it -- style_groups:: svg::` |
| 第 1 段（1B-1a）：`Walk::element` clean 兄弟 O(1) 早退（含 `viewport_used`／`!removed_since_styled` debug 斷言、只讀 `Cx::animations_moved_on`、`siblings_below` 在關閉 debug verify 時的傳遞）、移除 `CHILDREN_ATTRIBUTES_CHANGED` 改作 `StyleFlags::EMPTY_CHANGED`、文字 `data_changed` 僅於空／非空切換時標記（不觸發 `:nth-child`）、`FormState::seen` 擴為 `u32` 與 `LINK_COLORS_SEEN` 單調旗標早退及 `FORM_SUBTREE_SEEN` 收窄 | `cargo test -p dom --test it style::`、`cargo test -p style --test it -- recalc:: hints:: animations:: invalidation::` |
| 第 1 段（1B-2a）：`FrameView::update_style_and_layout_for` 單鏈更新（跳過無關前後兄弟與子孫 iframe、父調整大小後仍正確更新目標鏈）、`FrameLayout::update_style_and_layout_for_selected` 與 `ApiCx::with_all_layout` 區分單 frame 查詢與跨 frame hit test／座標換算，以及 `FrameView::update_style_and_layout_only` 的 `LayoutTreeFlags::CLEAN` 早退（debug build 斷言 `BoxTree::update` 回傳空更新） | `cargo test -p renderer --lib update_style_and_layout_for`、`cargo test -p dom_api --test it geometry::` |
| 第 2 段（2A-a、2A-1a、2A-2a、2B-a）：`ComputedStyle` 瘦身至 152 B（`StyleVariables` 壓為 8 B、外移 `BoxData`/`SurroundData`/`BorderData`/`FlexData`/`EffectsData`/`Arc<Transitions>`、`outline_*` 併入 `RareNonInherited`、表格／清單 4 欄位併入 `RareInherited`）、`BorderData` 雙單例零配置與 `set_group!` 無變動免 `make_mut`、`ComputedStyle::inherit`/`inherit_for_cascade` 直接自 `INITIAL` 組合，以及 `layout::StyleDifference::between`／`disables_scroll_anchoring` 零複製零配置窮舉比對 | `cargo test -p computed_style --lib`、`cargo test -p style --test it style_groups::`、`cargo test -p layout --lib style_difference_tests::` |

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

### 第 2 段（2026-12-05，macOS ARM64 / Apple M4）

- **實測資料結構大小（64-bit `repr(Rust)`）**：
  - `ComputedStyle`：**592 B → 152 B（−74.3%）**；`StyleVariables`：**24 B → 8 B（−66.7%）**（單元測試鎖定 `size_of::<ComputedStyle>() <= 152` 與 `size_of::<StyleVariables>() == size_of::<usize>()`）。
  - 各群組大小：`BoxData` 104 B、`SurroundData` 144 B、`BorderData` 40 B、`FlexData` 56 B、`EffectsData` 64 B、`Transitions` 80 B、`RareNonInherited` 888 B（由 904 B 降 16 B）、`RareInherited` 184 B、`FontDescription` 136 B、`Backgrounds` 128 B、`SvgInherited` 112 B、`SvgNonInherited` 112 B。
- **實作要點**：
  - `BorderData` 採 `INITIAL.border`（`width: 0`）與 `CASCADE_START_BORDER`（`width: 3px`）雙 thread-local 單例；`css::properties::finish` 對未碰邊框或全 `none`＋`currentcolor`（含 `* { border: 0; }`）直接切回 `BorderData::initial_arc()`，並妥善保留 `BorderStyle::Hidden` 與部分繪製邊框的歸零語意。
  - `css::properties::apply`/`copy` 以 `set_group!` 等值守衛避免 `* { margin: 0; padding: 0; border: none; outline: none; }` 觸發 `Arc::make_mut`；`style_resolver` 的 `effective_z_index` 與 `theme::adjust_style` 僅在值實際改變時才寫 `box_data_mut()`。
  - `layout::StyleDifference::between` 改寫為零複製、零配置的窮舉解構比對（`layout_equal`＋各群組 helper＋`Arc::ptr_eq` 短路），徹底移除原本每次樣式變動的 592 B clone 與 paint-only 變更時的 904 B `RareNonInherited` 臨時配置。
- **Mutation test（`stage2-mutants.toml`）**：
  - 全量重跑 **`52 of 52 run: 52 caught`**（0 missed、0 build failed）；經 clippy 合併 `css::properties::finish` 條件後另補跑 `--only "css/properties: finish"` **`4 of 4 run: 4 caught`**，所有原始碼檔案皆已確認還原。
- **全工作區測試與靜態檢查**：
  - `python3 scripts/sanity.py` 全部 7 項通過（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`：522 docs 通過）。
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 皆通過。
  - `cargo test --workspace`：**62 個 test suite、5,969 passed、0 failed、1 ignored**。
  - 目標 reftest（`python3 scripts/test.py reftest --processes 6 cascade/ invalidation/ flex/ grid/ block/ effects/ transforms/ tables/ svg/`）：**94 / 94 passed、0 unexpected**。
  - 目標 WPT（`python3 scripts/test.py wpt --processes 6 css/css-transitions/ css/css-flexbox/ css/css-grid/ css/css-variables/ svg/`）：**13,825 checks（12,868 subtests、957 tests）、13,814 expected、11 skipped、0 unexpected**。

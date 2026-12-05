# RFC 0157 的進度：ComputedStyle 全分組、MPC partial hit 與殘餘熱點優化

開始日期：2026-12-04

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：低風險止血與高頻小重算加速（1A-a、1B-1a、1B-2a） | 完成 | 2026-12-05 |
| 第 2 段：`ComputedStyle` 分組重構（2A-a、2A-1a、2A-2a、2B-a） | 完成 | 2026-12-05 |
| 第 3 段：`MatchedPropertiesCache` partial hit（3A-b、3B-b） | 完成 | 2026-12-05 |
| 第 4 段：SVG Presentation Hints 深度優化（4A-a） | 完成 | 2026-12-05 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 第 1 段（1A-a）：`ComputedStyle::PartialEq` 與 `Transitions::PartialEq` 的 `Arc::ptr_eq` 短路、逐群組相等性檢查，以及 `SvgInherited`／`SvgNonInherited` 拆分（繼承零 heap 分配、非繼承 SVG 隔離、`same_inherited` 動態傳播） | `cargo test -p computed_style --lib`、`cargo test -p style --test it -- style_groups:: svg::` |
| 第 1 段（1B-1a）：`Walk::element` clean 兄弟 O(1) 早退（含 `viewport_used`／`!removed_since_styled` debug 斷言、只讀 `Cx::animations_moved_on`、`siblings_below` 在關閉 debug verify 時的傳遞）、移除 `CHILDREN_ATTRIBUTES_CHANGED` 改作 `StyleFlags::EMPTY_CHANGED`、文字 `data_changed` 僅於空／非空切換時標記（不觸發 `:nth-child`）、`FormState::seen` 擴為 `u32` 與 `LINK_COLORS_SEEN` 單調旗標早退及 `FORM_SUBTREE_SEEN` 收窄 | `cargo test -p dom --test it style::`、`cargo test -p style --test it -- recalc:: hints:: animations:: invalidation::` |
| 第 1 段（1B-2a）：`FrameView::update_style_and_layout_for` 單鏈更新（跳過無關前後兄弟與子孫 iframe、父調整大小後仍正確更新目標鏈）、`FrameLayout::update_style_and_layout_for_selected` 與 `ApiCx::with_all_layout` 區分單 frame 查詢與跨 frame hit test／座標換算，以及 `FrameView::update_style_and_layout_only` 的 `LayoutTreeFlags::CLEAN` 早退（debug build 斷言 `BoxTree::update` 回傳空更新） | `cargo test -p renderer --lib update_style_and_layout_for`、`cargo test -p dom_api --test it geometry::` |
| 第 2 段（2A-a、2A-1a、2A-2a、2B-a）：`ComputedStyle` 瘦身至 152 B（`StyleVariables` 壓為 8 B、外移 `BoxData`/`SurroundData`/`BorderData`/`FlexData`/`EffectsData`/`Arc<Transitions>`、`outline_*` 併入 `RareNonInherited`、表格／清單 4 欄位併入 `RareInherited`）、`BorderData` 雙單例零配置與 `set_group!` 無變動免 `make_mut`、`ComputedStyle::inherit`/`inherit_for_cascade` 直接自 `INITIAL` 組合，以及 `layout::StyleDifference::between`／`disables_scroll_anchoring` 零複製零配置窮舉比對 | `cargo test -p computed_style --lib`、`cargo test -p style --test it style_groups::`、`cargo test -p layout --lib style_difference_tests::` |
| 第 3 段（3A-b、3B-b）：`CssPropertyValueSet` 8-bit 旗標（`has_inherited`、`has_non_inherited_var`）、`ComputeContext::em_used` 與分離繼承／非繼承 `viewport_used`、`ComputedStyle::from_inherited_and_non_inherited` 窮舉非繼承複製與 `empty_applied_text_decorations` 單例、`MatchedPropertiesCache` 主副雙表（`1024 × 4` full hit ＋ `1024 × 2` partial hit、前綴複用雜湊、共用 `Arc<CacheEntry>`、主表回填、`clear()` 同步清除）與四項相依條件＋繼承後處理調整 | `cargo test -p computed_style --lib`、`cargo test -p css --lib`、`cargo test -p style_resolver --lib cascade::tests::partial_hit`、`cargo test -p style --test it matched_properties::` |
| 第 4 段（4A-a）：CSS `Value`／`Declaration`／`PropertyValue` 瘦身（24／32／40 B、`SpecifiedColor` 5 B `Copy`、`CssUrlData` 8 B、`Shorthand` 2 B、`LengthUnit` 1 B）、單趟 `PathAbsoluter` 與 `Value::AbsolutePath(Arc<[PathSegment]>)`、純 ASCII SVG 屬性快路徑與 2-way LRU 單屬性快取、per-`StyleEngine` `SvgHintTable`（`NameId` 查表跳過非表現屬性）、2 次門檻 `WholeElementPresentationCache`（跳過 `url()`／多屬性／長 `<path d>`）、元素級 `ElementStyle::presentation`（`PRESENTATION_VALID` 失效與 `<td>`/`<th>` 排除）及 `Walk::cascade` `partition_point` 有序插入 | `cargo test -p css --lib`、`cargo test -p style_resolver --lib hints::tests::`、`cargo test -p style --lib hints::tests::`、`cargo test -p style --test it svg::` |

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
- **Speedometer 3.1 檢查點（`bench.py speedometer --against 18288190 --runs 3`，AC 供電，第 1＋2 段 `d65ad0dc` vs pre-RFC 基準 `18288190`）**：
  - 20 套件幾何平均：**`0.986`（−1.4%）**；20 套件中位數總和：**`605.8 ms → 595.9 ms`（−9.9 ms / −1.6%）**（17 套件變快、無實質倒退）。
  - 重點套件時間與 renderer 記憶體峰值：`Charts-observable-plot` **−4.5%**（renderer −36 MB、總 −10.6%）、`React-Stockcharts-SVG` **−3.6%**（renderer −26 MB、總 −7.0%）、`NewsSite-Next` **−2.8%**（renderer −38 MB、總 −9.0%）、`Editor-CodeMirror` **−2.6%**、`TodoMVC-React-Redux` **−2.4%**、`TodoMVC-Preact-Complex-DOM` **−2.4%**（renderer −11 MB）、`NewsSite-Nuxt` **−2.2%**、`Perf-Dashboard` **−2.2%**、`TodoMVC-React-Complex-DOM`（renderer −21 MB、總 −5.0%）。

### 第 3 段（2026-12-05，macOS ARM64 / Apple M4）

- **實作要點（`3A-b`、`3B-b`）**：
  - `CssPropertyValueSet::flags` 用滿剩餘 3 個免費位元（`FLAG_NORMAL_INHERITED`、`FLAG_IMPORTANT_INHERITED`、`FLAG_NON_INHERITED_VAR`），其中 `FLAG_NON_INHERITED_VAR` 僅標記非繼承 `Value::Unparsed(_)`，讓僅在繼承屬性用 `var()`（如 `color: var(--fg)`）的規則仍可跨主題 partial hit。
  - `ComputeContext` 增 `em_used: Option<&Cell<bool>>`；`cascade_as` 以獨立的 `cx_inherited`／`cx_non_inherited` 分離追蹤非繼承 `em`（含 `SearchFieldCancelButton`）與非繼承 `viewport_used`，避免繼承 `font-size: var(--s)` 在 `5vw` ↔ `10px` 切換時污染 `has_viewport_units`。
  - `ComputedStyle::from_inherited_and_non_inherited` 採窮舉解構直接由 `parent` 繼承欄位與快取範本非繼承欄位建構（省去 9 組 `INITIAL` `Arc` 的 clone＋drop），並共用 `empty_applied_text_decorations()` 單例。
  - `MatchedPropertiesCache` 採主表 `1024 × 4`（64 KB、`H_full` 含 `parent.hash_inherited_summary()`）＋副表 `1024 × 2`（32 KB、`H_base` 前綴複用雜湊不含 `parent`，共用 `Arc<CacheEntry>`）；full hit 完全不碰副表，full miss 查副表觸發 partial hit（無繼承／自訂宣告時先檢核四項相依條件、零 `cascade` 走訪；有繼承宣告時僅跑 `cascade_inherited_only`），並補跑 `blocking_wheel`、`Menulist` `line-height`、`applied_text_decorations` 與 `::marker` `text-indent` 調整後回填主表。
- **Mutation test（`stage3-mutants.toml`）**：
  - 首輪 35 / 36 抓到、1 條漏抓（`cascade_inherited_only skips FontSize seen guard`）；補上 `font-size: calc(2em + 0px)` 測試與確定性 `clear()` 副表測試後，完整重跑 **`36 of 36 run: 36 caught`**（0 missed、0 build failed），所有原始碼檔案皆已確認還原。
- **全工作區測試與靜態檢查**：
  - `python3 scripts/sanity.py` 全部 7 項通過（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`：522 docs 通過）。
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 皆通過。
  - `cargo test --workspace`：**62 個 test suite、5,972 passed、0 failed、1 ignored**（全程開啟 debug build partial-hit 全量重算比對）。
  - 目標 reftest（`python3 scripts/test.py reftest --processes 6 cascade/ invalidation/ text/ shadow/ generated/ tables/ svg/`）：**71 / 71 passed、0 unexpected**。
  - 目標 WPT（`python3 scripts/test.py wpt --processes 6 css/css-variables/ css/css-values/ css/css-pseudo/ css/css-text/ css/selectors/`）：**9,705 checks（8,553 subtests、1,152 tests）、9,694 expected、11 skipped、0 unexpected**。
- **Speedometer 3.1 檢查點（`bench.py speedometer --against d65ad0dc --runs 3`，AC 供電，第 3 段 `de03bf6e` vs 第 2 段 `d65ad0dc`）**：
  - 20 套件幾何平均：**`0.999`（−0.1%）**；20 套件中位數總和：**`602.6 ms → 602.8 ms`（+0.2 ms）**（多數套件在 M4 雜訊區間內持平，無實質倒退）。
  - 明確受益套件與 renderer 記憶體峰值：`TodoMVC-Lit-Complex-DOM`（Shadow DOM 跨父樣式典型 partial-hit 場景）**−6.0%**（`12.6 → 11.8 ms`，3 輪全不重疊：`12.6, 12.5, 12.6` vs `11.8, 11.9, 11.8`；renderer −10 MB / 總 −2.5%）、`TodoMVC-Angular-Complex-DOM`（renderer **272 → 239 MB / −33 MB**、總 −7.6%）、`Editor-TipTap`（renderer **263 → 240 MB / −23 MB**、總 −4.3%）、`TodoMVC-JavaScript-ES6-Webpack-Complex-DOM`（renderer −12 MB）、`NewsSite-Next`（renderer −8 MB）、`TodoMVC-jQuery`（renderer −7 MB）。
  - 解讀：多數非 Shadow DOM 套件原本即高比例命中主表 full hit，因此 `3A-b` 保住零退化的同時精準兌現了 `TodoMVC-Lit-Complex-DOM`（−6.0%）與複雜 DOM 套件的額外非繼承群組共享省記憶體（−7 至 −33 MB）；而 SVG 套件（`Charts-observable-plot`、`React-Stockcharts-SVG`）因每次新建元素皆重建 `Arc<CssPropertyValueSet>` 尚未讓 MPC 命中 `Arc::ptr_eq`，待第 4 段補上整元素快取後可望與第 3 段形成疊加效益。

### 第 4 段（2026-12-05，macOS ARM64 / Apple M4）

- **實測 CSS 宣告型別大小（64-bit `repr(Rust)`）**：
  - `Value`：**136 B → 24 B（−82.4%）**；`Declaration`：**144 B → 32 B（−77.8%）**；`PropertyValue`：**152 B → 40 B（−73.7%）**（單元測試 `css::property_set::tests::declaration_types_stay_compact` 鎖定）。
  - 子型別：`LengthUnit` **24 B → 1 B**（1-byte `ViewportUnit`）、`Length` **32 B → 16 B**、`LengthPercentage` **40 B → 16 B**、`SpecifiedColor` **32 B → 5 B `Copy`**（1-byte `#[repr(u8)] NamedColor` 150 變體，具名色零 heap 分配）、`CssUrlData` **48 B → 8 B**（`Arc<CssUrlDataInner>`，單次原子增量）、`SpecifiedPaint` **64 B → 16 B**、`Shorthand` **16 B → 2 B**，其餘罕見大型 `Value` 變體與 `PropertyDeclaration::Custom` 皆改 `Box`。
- **實作要點（`4A-a`）**：
  - `computed_style::PathAbsoluter` 與 `css::svg::parse_d_attribute` 單趟轉為絕對座標並以 `Value::AbsolutePath(Arc<[PathSegment]>)` 零複製搬移進 `ComputedStyle`（CSS `Value::Path` 全絕對時亦直接共享 `Arc`）。
  - `style_resolver::hints::try_fast_svg_property` 直接解析常見 ASCII SVG 數字、長度／百分比（與 `cssparser` 位元等價）、不透明度、色彩／paint 與關鍵字，跳過雙重 `cssparser` 與字串拼接（debug build 每筆命中皆 `debug_assert_eq!` 對照慢路徑）；單屬性快取 `PresentationAttributeCache<K>` 改為延遲配置 `512 × 2` 2-way LRU，免去全表清空。
  - `style::hints` 新增 per-`StyleEngine` 的 `SvgHintTable`（`u16` 標籤遮罩＋74 個表現屬性 `NameId`，跳過 `x1`/`y1`/`x2`/`y2`/`dx`/`dy`/`points`/`viewBox` 等非表現屬性的值讀取與雜湊）與 2 次出現門檻 `WholeElementPresentationCache`（`512 × 2` 2-way LRU＋8 KiB 篩選表、直接持 `DomString` 零配置 `ptr_eq` 比對，跳過未解析 `url()`、`> 8` 表現屬性與 `> 64` 位元組 `<path d>`）。
  - `ElementStyle::presentation` 改存 `Option<(Arc<CssPropertyValueSet>, Option<NonZeroU64>)>`（16 B 不變，長 `<path d>` 傳 `None` 進 `BlockSource::Own` 免污染 MPC），配合 `Node::PRESENTATION_VALID`（`1 << 4`，於非 `id`/`class`/`style` 屬性變動與 `RTL` 切換時清除，`<td>`/`<th>` 由 `can_cache_on_element` 排除）在同元素重算時直接複用（debug build 每次命中皆對照全量重算）；`Walk::cascade` 以 `partition_point` 依優先序直接合併 `SmallVec<[Block<'_>; 3]>` 取代 `sort_by_key`。
- **Mutation test（`stage4-mutants.toml`）**：
  - 首輪 27 / 33 抓到、6 條漏抓：補上 `ViewportUnit` 軸向／序列化斷言、`Value::AbsolutePath` 套用測試目標、負值 `em`/`rem` 回退測試、`WholeElementPresentationCache` 雜湊碰撞與 way-1 LRU 測試，並將 `parse_ascii_css_number_f64` 的 `i == exp_start` 確認為等價早退（`str::parse::<f64>()` 亦拒絕）記進 `docs/test-gaps.md`。
  - 第二輪重跑 **`34 of 34 run: 34 caught`**（0 missed、0 build failed）；`cargo fmt` 後另補跑被重新排版的 3 條 mutant（`2/2`＋`1/1 caught`），所有原始碼檔案皆已確認還原。
- **全工作區測試與靜態檢查**：
  - `python3 scripts/sanity.py` 全部 7 項通過（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`：522 docs 通過）。
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 皆通過。
  - `cargo test --workspace`：**62 個 test suite、5,978 passed、0 failed、1 ignored**（全程開啟 debug build 的 SVG fast path、`SvgHintTable`、`PRESENTATION_VALID`、cascade 排序與 MPC partial-hit 全量驗證）。
  - 目標 reftest（`python3 scripts/test.py reftest --processes 6 svg/ cascade/ invalidation/ tables/ text/ effects/`）：**83 / 83 passed、0 unexpected**。
  - 目標 WPT（`python3 scripts/test.py wpt --processes 6 svg/ css/css-values/ css/css-color/ css/css-backgrounds/ css/selectors/`）：**15,473 checks（14,644 subtests、829 tests）、15,473 expected、0 unexpected**。

# RFC 0183 的進度：CSS `backdrop-filter`

開始日期：2026-12-09

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. `protocol::viz` 與 `viz` 後端及跨表面隔離 | 做完 | 2026-12-09 |
| 2. CSS 屬性、computed style、layout containing block 與動畫 | 做完 | 2026-12-09 |
| 3. `paint`、`compositor` 與 `renderer` 接線及 Backdrop Root | 做完 | 2026-12-09 |
| 4. WPT、情境測試、真視窗驗收與文件收尾 | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `protocol::viz` 拒絕超量／非法 `backdrop_filters` 並放行缺失／退化 `backdrop_filter_bounds` | `cargo test -p protocol` |
| `surface_aggregator` 傳遞新欄位且不攤平含 `backdrop_filters` 的子 `Surface` 根 pass | `cargo test -p viz surface_aggregator::` |
| `wgpu_renderer` 正確繪製 outset 子矩形模糊、貼邊 `EdgeMode::Duplicate`、pass 空間圓角與旋轉圓角、空 pass、`opacity == 0`/`0.5`/`1.0` 與根 pass 離屏 fallback | `cargo test -p viz wgpu_renderer::` |
| `backdrop-filter` 與 `-webkit-backdrop-filter` 正確解析、序列化、插值、建立 stacking context 與 positioned containing block | `cargo test -p css`、`cargo test -p computed_style`、`cargo test -p layout` |
| 空透明元素仍出 `CompositorRenderPass`、溢出子元素不撐大模糊區、`filter` 置於內層，且 Backdrop Root 僅在後代含 `backdrop-filter` 時升級 | `cargo test -p paint`、`cargo test -p compositor`、`cargo test -p renderer` |
| WPT `css/filter-effects/backdrop-filter-*` 通過（剩餘差異記錄於 `.ini` 與 `docs/limitations.md`） | `python3 scripts/test.py wpt css/filter-effects` |
| `about:demo` 與情境在 headless 與 macOS Metal 真視窗下畫面正確 | `python3 scripts/test.py scenarios`、`python3 scripts/test.py scenarios --window` |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 1（2026-12-09，macOS Apple Silicon，Apple M4 / Metal）

完成項目：
- `crates/protocol/src/viz.rs`：`CompositorRenderPass` 新增 `backdrop_filters: Vec<FilterOperation>` 與 `backdrop_filter_bounds: Option<RRectF>`（不加 `#[serde(default)]`）；`CompositorFrame::check()` 沿用 `MAX_FILTERS` 與 `FilterOperation::can_be_right()` 驗證並以 `InvalidFrameSinkMsg::Filters` 拒絕非法輸入，缺失／空／非有限 `backdrop_filter_bounds` 放行並於繪製端略過（依決定 `1-1A`）。同步補齊 `compositor`、`viz`、`shell`、`browser` 所有既有的 `CompositorRenderPass` 結構字面量。
- `crates/viz/src/surface_aggregator.rs`：於 `PassOut::finish()` 原樣保留中間 pass 的新欄位，並在 root 與 `surface_pass` 輸出清空；新增 `draws_backdrop_filter()`，禁止 `merges()` 攤平根 pass 直接繪製非空 `backdrop_filters` pass 的子 `Surface`，避免跨 surface 像素回讀。
- `crates/viz/src/gpu_context.rs`：`GpuContext::render_target()` 加上 `COPY_SRC | COPY_DST`。
- `crates/viz/src/rounded_corner.rs` 與 `crates/viz/src/filters.rs`：抽出 `rounded_sdf()` 作為 `ROUNDED_CLIP_WGSL` 單一來源；`FilterPipelines::apply()` / `blur()` 支援 `EdgeMode::Duplicate`（既有 `pass.filters` 維持 `EdgeMode::None`）；新增 `filter_outset()`（blur sigma 上限 `532.0`，`DropShadow` 依 `fs_shadow` 取樣方向反向累加）；新增延遲建立的 `backdrop` render pipeline（`BACKDROP_WGSL` + `COLOR_MATRIX_WGSL` + `ROUNDED_CLIP_WGSL`，`PREMULTIPLIED_ALPHA_BLENDING`，支援旋轉／縮放 pass-local 圓角抗鋸齒與最多 8 個內聯 trailing `ColorMatrix`，依決定 `1-2A`）。
- `crates/viz/src/wgpu_renderer.rs`：`PassTarget` 補 `content_size` 以避免重用過大紋理時取樣到透明餘白；以 `quad_matrices_at` 切分 `backdrop_filters`；`!(opacity > 0.0 && opacity.is_finite())` 直接跳過且不配置紋理；`PassStep::Backdrop` 為 pass 第一步或空 pass 時仍先 `LoadOp::Clear`；複製經 `filter_outset` 擴張並裁切至 `content_size` 的子矩形，僅在 `pass_filters` 非空時跑離屏濾鏡；實作 `opacity >= 1.0` 快速路徑與 `0.0 < opacity < 1.0` 池化 `BackdropGroup` 單次調變路徑；新增 `root_needs_offscreen()` 處理 root pass 格式非 `RENDER_PASS_FORMAT` 或缺少 `COPY_SRC` 時的條件式離屏 fallback。

新的測試（共 11 項）：
- `protocol`：`viz::tests::a_passs_backdrop_filters_follow_filter_limits`
- `viz`（`surface_aggregator`）：`surface_with_root_backdrop_filter_stays_isolated`、`surface_with_nested_backdrop_filter_still_merges`
- `viz`（`filters`）：`filters::tests::filter_outset_accumulates_blur_and_shadow_direction`
- `viz`（`wgpu_renderer::drawing_tests`，於 Apple M4 Metal 實際編譯並執行 `fs_backdrop`）：
  - `backdrop_color_matrix_filters_empty_pass_inline`
  - `backdrop_blur_clamps_edges_and_reads_outset`
  - `backdrop_bounds_clips_rounded_overflow_and_rotation`
  - `backdrop_opacity_modulates_grouped_backdrop_and_foreground_once`
  - `backdrop_outer_rounded_clip_and_degenerate_bounds`
  - `backdrop_clears_first_and_clamps_reused_parent_pass`
  - `backdrop_root_offscreen_fallback_handles_bgra_output`

Mutation test（`rfcs/0183-backdrop-filter/mutants-1.toml`，18/18 caught，43s；已確認原檔還原且 `target/mutate/` 為空）：

| 弄壞的項目 | 抓到的測試 | 結果 |
| --- | --- | --- |
| `protocol`: drop `backdrop_filters` length check | `a_passs_backdrop_filters_follow_filter_limits` | caught |
| `protocol`: drop `backdrop_filters` `can_be_right` check | `a_passs_backdrop_filters_follow_filter_limits` | caught |
| `surface_aggregator`: drop backdrop isolation in `merges` | `surface_with_root_backdrop_filter_stays_isolated` | caught |
| `surface_aggregator`: always isolate surfaces in `draws_backdrop_filter` | `surface_with_nested_backdrop_filter_still_merges` | caught |
| `surface_aggregator`: drop copied `backdrop_filters` on intermediate pass | `surface_with_root_backdrop_filter_stays_isolated` | caught |
| `filters`: disable `EdgeMode::Duplicate` flag in `blur` | `backdrop_blur_clamps_edges_and_reads_outset` | caught（補強後） |
| `filters`: zero out blur outset | `backdrop_blur_clamps_edges_and_reads_outset` | caught |
| `filters`: flip `DropShadow` outset offset sign | `filter_outset_accumulates_blur_and_shadow_direction` | caught |
| `wgpu_renderer`: skip inline `QuadMatrices` split for `backdrop_filters` | `backdrop_color_matrix_filters_empty_pass_inline` | caught |
| `wgpu_renderer`: disable grouped opacity path when `opacity < 1` | `backdrop_opacity_modulates_grouped_backdrop_and_foreground_once` | caught |
| `wgpu_renderer`: drop `opacity <= 0` early skip for backdrop quad | `backdrop_opacity_modulates_grouped_backdrop_and_foreground_once` | caught（補強後） |
| `wgpu_renderer`: clamp snapshot to texture size instead of `content_size` | `backdrop_clears_first_and_clamps_reused_parent_pass` | caught |
| `wgpu_renderer`: disable pass-local rounded anti-aliasing flag | `backdrop_bounds_clips_rounded_overflow_and_rotation` | caught |
| `wgpu_renderer`: drop parent `rounded_clip` on fast-path backdrop | `backdrop_outer_rounded_clip_and_degenerate_bounds` | caught |
| `wgpu_renderer`: skip negative radius clamp in `sanitize_rrect` | `backdrop_outer_rounded_clip_and_degenerate_bounds` | caught |
| `wgpu_renderer`: skip overlapping corner radius scaling | `backdrop_outer_rounded_clip_and_degenerate_bounds` | caught（補強後） |
| `wgpu_renderer`: drop format check in `root_needs_offscreen` | `backdrop_root_offscreen_fallback_handles_bgra_output` | caught |
| `wgpu_renderer`: drop `COPY_SRC` check in `root_needs_offscreen` | `backdrop_root_offscreen_fallback_handles_bgra_output` | caught |

- 初跑漏抓的 3 條均已透過強化測試補捉（無等價 mutant）：
  1. `disable EdgeMode::Duplicate flag in blur`：純 `blur(3)` 以 `SrcOver` 疊在不透明純紅背景上時，邊緣漏出的透明會被底層紅色補滿；改為串接 `[blur(3), invert_filter()]`（同步套用於 `backdrop_clears_first_and_clamps_reused_parent_pass`）。
  2. `drop opacity <= 0 early skip for backdrop quad`：原順序先跑 `0.5` 再跑 `0.0` 且未驗證配置量；改為先測 `opacity == 0.0` 並斷言 `renderer.filter_textures.made == 0`。
  3. `skip overlapping corner radius scaling`：`RRectF::uniform` 建構時已預先裁切半徑；改用原始 `RRectF { rect, radii: [gfx::SizeF::new(10.0, 10.0); 4] }` 字面量直接送入 renderer。

視窗裡的手動確認：
- 執行 `python3 scripts/test.py scenarios --window rounded text-effects` 通過（`2 runs, 0 failed`，`rounded` 3s、`text-effects` 0s；首次執行時因視窗被遮擋出現 `status="occluded"`，解除遮擋後重跑即通過）。已檢視 `target/automation-results/` 產生的 4 張截圖（`rounded/scrolled.png`、`text-effects/decorated.png`、`text-effects/wavy.png`、`text-effects/blurred.png`）：圓角平滑裁切、`drop-shadow()`、波浪底線與陰影、以及 `popover` 套用 `blur()` 後邊緣自然朝透明淡出（`EdgeMode::None` 維持不變）皆無異常。階段 1 尚未對外暴露 CSS 屬性，`backdrop-filter` 實景截圖將於階段 4 驗收。

找到的 bug／修正：
- 初跑 `cargo clippy --workspace --all-targets -- -D warnings` 指出 `crates/viz/src/wgpu_renderer.rs` 的 `PassStep` 觸發 `clippy::large_enum_variant`（`Quad` 56 bytes、`Backdrop` 1128 bytes）；改為 `PassStep::Backdrop(Box<BackdropDraw<'a>>)` 後通過，避免一般 quad 步驟承擔額外記憶體配置。

不穩定的測試：無。

跑過的檢查與結果：
- `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 warnings）。
- `cargo fmt --check`：通過。
- `cargo test --workspace`：通過（63 個測試套件，6688 passed；0 failed；1 ignored；其中 `protocol` 35 + 16 passed，`viz` 152 passed，`compositor` unit 197 passed，`browser` unit 158 passed，`shell` unit 110 passed）。
- `python3 scripts/test.py mutate rfcs/0183-backdrop-filter/mutants-1.toml`：通過（18/18 caught）。
- `python3 scripts/test.py scenarios rounded text-effects`：通過（2 runs, 0 failed）。
- `python3 scripts/test.py scenarios --window rounded text-effects`：通過（2 runs, 0 failed，首次因 `status="occluded"` 未繪出，解除遮擋後重跑通過並確認 4 張截圖無回歸）。
- `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過。

### 2（2026-12-09，macOS Apple Silicon，Apple M4）

完成項目：
- `crates/computed_style/src/lib.rs`：`RareNonInherited` 新增 `pub backdrop_filter: Arc<[FilterFunction]>`（初始為空 `Arc::new([])`，未設定時維持共用 `Arc` 不增加 `ComputedStyle` 本體大小）；`ComputedStyle::is_stacking_context()` 納入 `!self.rare.backdrop_filter.is_empty()`。
- `crates/css/src/properties.rs`：新增 `LonghandId::BackdropFilter`（`LonghandId::ALL` 擴為 258 項，使 `all` shorthand 與 `CSSStyleDeclaration` 屬性列舉自動涵蓋）；`from_name` 同時接受 `"backdrop-filter" | "-webkit-backdrop-filter"`（正規名稱 `"backdrop-filter"`，`css_property_for_attribute` 自動支援 `backdropFilter`、`webkitBackdropFilter`、`WebkitBackdropFilter`，`CSS.supports`／`@supports` 自動接通）；解析複用 `crate::filter::parse_filter`；`apply` 與 `copy` 均以 `set_rare!` 寫入，避免 `backdrop-filter: none` 無故複製 `RareNonInherited`。
- `crates/css/src/computed.rs`：`longhand_to_css` 新增 `BackdropFilter` 分支，複用 `crate::filter::computed_filter_to_css`。
- `crates/css/src/interpolate.rs`：`LonghandId::animation_type()` 將 `BackdropFilter` 歸類為 `ByComputedValue`；`style_group()` 歸類為 `StyleGroupMask::RARE`；`visit()` 對應至 `field!(rare.backdrop_filter)`。
- `crates/layout/src/lib.rs` 與 `crates/layout/src/tree_builder.rs`：`rare_layout_equal` 忽略 `backdrop_filter`（使 `StyleDifference::between` 回傳 `StyleDifference::Paint`，與 `filter` 一致）；`contains_out_of_flow` 納入 `(!style.rare.backdrop_filter.is_empty() && !root)`，讓 `tree_builder.rs` 在 `none` ↔ 非 `none` 且子樹含 out-of-flow 盒子時升級呼叫 `mark_needs_layout(index)`，無 out-of-flow 或兩者皆非 `none` 時僅重建 fragment。

新的與擴充的測試：
- `style_resolver`（`tests/it/cssom.rs`）：新增 `backdrop_filter_and_its_alias`（標準名與 `-webkit-backdrop-filter` 解析與正規化、非法值拒收、`css_text`、`css_property_for_attribute`、`css_property_attributes`）。
- `style_resolver`（`tests/it/interpolation.rs`）：擴充 `animation_types`，驗證 `backdrop-filter` 與 `-webkit-backdrop-filter` 皆為 `AnimationType::ByComputedValue`。
- `style`（`tests/it/computed.rs`）：新增 `backdrop_filter_computed_and_keywords`（計算值序列化、別名讀回、與 `filter` 獨立、預設不繼承、`inherit`、`initial`、`all: initial`）。
- `style`（`tests/it/cascade.rs`）：新增 `backdrop_filter_stacking_context_arc_sharing_and_supports`（stacking context 建立、`backdrop-filter: none` 與未宣告元素共用 `rare` 的 `Arc`、`@supports` 接受合法值與 `-webkit-` 別名並拒絕 `url(#f)`）。
- `style`（`tests/it/interpolation.rs`）：新增 `backdrop_filters`（filter 清單插值、負進度下限、`none` 補初始值、`drop-shadow()` 插值、`-webkit-backdrop-filter` 別名、不匹配清單不插值）。
- `css`（`src/interpolate.rs`）：擴充 `diff_groups_detects_inline_and_every_arc_group_and_skips_shared`，納入 `rare.backdrop_filter` → `StyleGroupMask::RARE`。
- `layout`（`tests/it/contain.rs`）：新增 `backdrop_filter_contains_out_of_flow_except_root`（非根元素包含 `absolute`／`fixed` 後代，根元素不包含）。
- `layout`（`tests/it/update.rs`）：擴充 `a_transform_origin_makes_fragments_only`（無 out-of-flow 後代不重排）與 `containing_blocks_follow_transforms_and_containment`（`none` ↔ `blur(1px)` 觸發重排、`blur(1px)` → `blur(4px)` 僅重建 fragment 不重排）。

Mutation test（`rfcs/0183-backdrop-filter/mutants-2.toml`，12/12 caught，1m16s；已確認原檔還原且 `target/mutate/` 為空）：

| 弄壞的項目 | 抓到的測試 | 結果 |
| --- | --- | --- |
| `computed_style`: drop `backdrop_filter` from `is_stacking_context` | `backdrop_filter_stacking_context_arc_sharing_and_supports` | caught |
| `css/properties`: drop `-webkit-backdrop-filter` alias | `backdrop_filter_and_its_alias` | caught |
| `css/properties`: parse `BackdropFilter` always as empty | `backdrop_filter_and_its_alias` | caught |
| `css/properties`: drop `BackdropFilter` apply | `backdrop_filter_computed_and_keywords` | caught |
| `css/properties`: eagerly clone `rare` on `backdrop-filter` apply | `backdrop_filter_stacking_context_arc_sharing_and_supports` | caught |
| `css/properties`: drop `BackdropFilter` copy | `backdrop_filter_computed_and_keywords` | caught |
| `css/computed`: serialize `BackdropFilter` from `rare.filter` | `backdrop_filter_computed_and_keywords` | caught |
| `css/interpolate`: drop `BackdropFilter` from interpolable `animation_type` | `animation_types` | caught（補強後） |
| `css/interpolate`: map `BackdropFilter` field to `rare.filter` | `backdrop_filters` | caught |
| `css/interpolate`: classify `BackdropFilter` under `EFFECTS` mask | `diff_groups_detects_inline_and_every_arc_group_and_skips_shared` | caught |
| `layout`: drop `backdrop_filter` from `contains_out_of_flow` | `backdrop_filter_contains_out_of_flow_except_root` | caught |
| `layout`: drop `!root` guard for `backdrop_filter` in `contains_out_of_flow` | `backdrop_filter_contains_out_of_flow_except_root` | caught |

- 初跑漏抓的 1 條已補強（無等價 mutant）：`css/interpolate: drop BackdropFilter from interpolable animation_type` 原指向 `style::tests::it::interpolation::backdrop_filters`，但該 helper 直接呼叫插值函式未檢查 `LonghandId::animation_type()`；於 `crates/style_resolver/tests/it/interpolation.rs` 的 `animation_types` 補上 `backdrop-filter` 與 `-webkit-backdrop-filter` 斷言並指向該測試後補捉。

視窗裡的手動確認：
- 本階段未改動視窗層或 `viz`，且尚未接上 `paint`／`compositor`，不重複跑 `--window` 情境。

找到的 bug／修正：
- 無實作 bug。測試初次執行時，`crates/layout/tests/it/update.rs` 的 `containing_blocks_follow_transforms_and_containment` 誤將 `page.laid_out()` 當作累計值比對（實際為單次增量計數：`none` → `blur(1px)` 為 `(6, 7)`、`blur(1px)` → `blur(4px)` 為 `(0, 4)`），已修正為直接斷言 `.0 > 0` 與 `.0 == 0`。

不穩定的測試：
- `shell` 整合測試 `webdriver::frames_of_another_site_are_worked_in`（`crates/shell/tests/it/webdriver.rs:849`）在階段 1（`06e4a7de`）全量執行時通過，但在本階段 `cargo test --workspace` 與單獨重跑時回傳 HTTP 400 `element not interactable: the element isn't in view`（第 824–848 行皆已通過）。`RUST_LOG=browser=debug,renderer=debug,driver=debug` 顯示子 renderer 啟動後僅 9.5 ms 即失敗並退出；檢視 `crates/dom_api/src/webdriver.rs:207-212` 與 `crates/shell/src/automation_session.rs:3371-3374`，`MachopoGetElementClickPoint` 以 `ready(...)` 直接轉發 `WebDriverCommand::ElementClickPoint` 到子 renderer，未等待父 frame 同步跨站 `<iframe>` 尺寸。未在本 RFC 改動無關的 WebDriver 程式碼，亦尚未切回 `06e4a7de` 單獨交叉重測。

跑過的檢查與結果：
- `cargo test -p computed_style -p css -p style_resolver -p style -p animation -p layout`：通過（`animation` 1 + 24、`computed_style` 18、`css` 53、`layout` 71 + 528、`style` 18 + 638、`style_resolver` 24 + 66，0 failed）。
- `python3 scripts/test.py mutate rfcs/0183-backdrop-filter/mutants-2.toml`：通過（12/12 caught）。
- `cargo fmt --check`：通過。
- `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 warnings）。
- `cargo test --workspace`：前 49 個測試套件共 5507 passed、1 ignored，於 `shell` 整合測試 `webdriver::frames_of_another_site_are_worked_in` 失敗 1 項（其餘 `shell` 整合測試 948 passed，詳見上方「不穩定的測試」）。
- `cargo test -p site -p sql -p style -p style_resolver -p text -p ui -p viz -p viz_platform`（補跑 `cargo test --workspace` 中斷後的其餘 crate）：通過（13 個測試套件，1184 passed、0 failed、0 ignored）。
- `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過。

### 3（2026-12-09，macOS Apple Silicon，Apple M4）

完成項目：
- `crates/paint/src/filter.rs`：抽出 `build_image_filter()`，新增 `backdrop_image_filter(style)` 複用既有 filter 轉換邏輯。
- `crates/paint/src/property_trees.rs`：`EffectNode` 新增 `backdrop_filter: Option<ImageFilter>`、`backdrop_filter_bounds: Option<RRectF>` 與 `is_backdrop_root: bool`（root `EffectNode(0)` 為 `true`，`add_effect` 依 `opacity < 1.0` 設值，`EMPTY` 為 `false`）；`NodeRole` 新增 `Filter` 與 `FrameEffect`。
- `crates/paint/src/lib.rs` 與 `crates/paint/src/svg.rs`：新增 `EffectSpec` 與 `DisplayItemKind::BackdropFilter`（依決定 `3-1A`）。`PrePaint` 僅在 `style.is_visible() && fragment.size.width > 0.0 && fragment.size.height > 0.0` 時填入 `backdrop_filter` 與 `backdrop_filter_bounds`（`border_rrect`），並依 Filter Effects Level 2 §4.1 將 `opacity < 1.0`、`filter.is_some()`、`!style.rare.backdrop_filter.is_empty()`（含 `visibility: hidden` 與零面積盒）、`isolation: isolate`、`fragment.clip_path.is_some()` 與同 process `<iframe>` 的 `FrameEffect` 標記為 `is_backdrop_root = true`。同時具 `backdrop-filter` 與 `filter` 時拆成外層 `Effect`（`opacity` + `backdrop_filter`）與內層 `Filter`（`opacity = 1.0` + `filter`）。`box_decoration` 對可見且面積非零的 `backdrop-filter` 元素寫入零面積、透明 `DisplayItemKind::BackdropFilter` 佔位 item；`chunks_to_display_list` 跳過 `filter.is_none() && opacity >= 1.0` 的 `SaveLayerAlpha`（`restores = 0`）並跳過 `DisplayItemKind::BackdropFilter` item 錄製。
- `crates/paint/src/layerize.rs` 與 `crates/paint/src/raster_invalidator.rs`：`CompositedEffect` 新增 `BackdropRoot(EffectNodeId)`；抽出 `mark_backdrop_roots()` 僅升級每個活躍 `backdrop-filter` 最近的非根 `is_backdrop_root` 祖先；`handed_effects()` 強制交接 `backdrop_filter` 節點、其直接子層的 `filter` 節點與必要的 `BackdropRoot`，不讓純 Backdrop Root 在無 `backdrop-filter` 後代時裂層，並以不依賴節點索引順序的迴圈維持 `handed` prefix-closed；`layer_effects()` 將 `backdrop_filter` 與 `BackdropRoot` 皆視為 `definite = true`；`painted_rect()` 跳過 `DisplayItemKind::BackdropFilter`，避免旋轉時 `bleed` 膨脹出 tile bounds；`raster_invalidator.rs` 略過未 handed 且 `opacity >= 1.0 && filter.is_none()` 的純 Backdrop Root。
- `crates/compositor/src/property_trees.rs` 與 `crates/compositor/src/layer_tree_host_impl.rs`：`RenderSurfaceReason` 新增 `BackdropFilter` 與 `BackdropRoot`（均走既有 `count >= 1` 無條件 render surface 規則）；`EffectNode` 新增 `backdrop_filter` 與 `backdrop_filter_bounds`；`draw_surface()` 依 `surface.scale` 換算 `backdrop_filters`，在 `ClipSpace::Node` 直接使用 `surface.rrect(bounds)`、在 `ClipSpace::Document` 透過 `effect_to_surface` 保留取整偏移後的小數殘差，並在前景 `filters_reach` 擴張後與非空 `backdrop_filter_bounds.rect` 取聯集，使空元素亦產出對應 `CompositorRenderPass` 而溢出前景不擴大 `backdrop_filter_bounds`。
- `crates/renderer/src/compositing.rs`：將 `CompositedEffect::Effect` 依序映射為 `BackdropFilter` / `Filter` / `Opacity` / `None` 並轉傳 `backdrop_filter` 與 `backdrop_filter_bounds`；將 `CompositedEffect::BackdropRoot` 映射為保留原 `opacity` 的 `Some(RenderSurfaceReason::BackdropRoot)`。

新的測試（共 10 項）：
- `paint`（`tests/it/layerize.rs`）：
  - `backdrop_filter_empty_element_gets_zero_bounds_layer_and_skips_display_list`
  - `backdrop_filter_with_zero_size_or_visibility_hidden_emits_no_active_filter`
  - `backdrop_filter_splits_inner_filter_and_keeps_outer_opacity`
  - `backdrop_root_promotes_only_nearest_ancestor_with_backdrop_descendant`
  - `backdrop_filter_placeholder_matches_fresh_paint_on_cached_reuse`
- `compositor`（`src/layer_tree_host_impl.rs`）：
  - `backdrop_filter_empty_layer_emits_scaled_pass_and_bounds`
  - `backdrop_filter_overflowing_child_enlarges_output_without_expanding_bounds`
  - `backdrop_filter_document_space_translation_maps_bounds_to_surface`
  - `backdrop_root_forces_render_surface_for_single_layer_with_opacity`
- `renderer`（`src/compositing.rs`）：
  - `backdrop_filter_maps_reasons_inner_filter_and_backdrop_root`

Mutation test（`rfcs/0183-backdrop-filter/mutants-3.toml`，16/16 caught，54s；已確認原檔還原且 `target/mutate/` 為空）：

| 弄壞的項目 | 抓到的測試 | 結果 |
| --- | --- | --- |
| `paint`: disable visibility gate for `backdrop_filter` | `backdrop_filter_with_zero_size_or_visibility_hidden_emits_no_active_filter` | caught |
| `paint`: disable non-empty size gate for `backdrop_filter` effect | `backdrop_filter_with_zero_size_or_visibility_hidden_emits_no_active_filter` | caught |
| `paint`: omit `has_backdrop_filter` from `is_backdrop_root` | `backdrop_filter_with_zero_size_or_visibility_hidden_emits_no_active_filter` | caught |
| `paint`: omit `isolation: isolate` from `is_backdrop_root` | `backdrop_root_promotes_only_nearest_ancestor_with_backdrop_descendant` | caught |
| `paint`: omit `clip_path` from `is_backdrop_root` | `backdrop_root_promotes_only_nearest_ancestor_with_backdrop_descendant` | caught |
| `paint`: skip splitting inner `filter` when combined with `backdrop_filter` | `backdrop_filter_splits_inner_filter_and_keeps_outer_opacity` | caught |
| `paint`: drop `FrameEffect` Backdrop Root on same-process iframe | `backdrop_root_promotes_only_nearest_ancestor_with_backdrop_descendant` | caught |
| `paint`: drop `BackdropFilter` placeholder display item | `backdrop_filter_empty_element_gets_zero_bounds_layer_and_skips_display_list` | caught |
| `paint`: emit `BackdropFilter` placeholder for zero-size box | `backdrop_filter_with_zero_size_or_visibility_hidden_emits_no_active_filter` | caught |
| `paint`: emit `SaveLayerAlpha` for opaque Backdrop Root | `backdrop_root_promotes_only_nearest_ancestor_with_backdrop_descendant` | caught |
| `paint`: record `BackdropFilter` placeholder into display list | `backdrop_filter_empty_element_gets_zero_bounds_layer_and_skips_display_list` | caught |
| `layerize`: promote all ancestor Backdrop Roots instead of nearest | `backdrop_root_promotes_only_nearest_ancestor_with_backdrop_descendant` | caught |
| `layerize`: hand plain Backdrop Root across multiple layers without backdrop descendant | `backdrop_root_promotes_only_nearest_ancestor_with_backdrop_descendant` | caught |
| `layerize`: include `BackdropFilter` placeholder rect in `painted_rect` | `backdrop_filter_empty_element_gets_zero_bounds_layer_and_skips_display_list` | caught（補強後） |
| `compositor`: drop `backdrop_filter_bounds` union when pass content is empty | `backdrop_filter_empty_layer_emits_scaled_pass_and_bounds` | caught |
| `renderer`: demote `BackdropRoot` to `Opacity` render surface reason | `backdrop_filter_maps_reasons_inner_filter_and_backdrop_root` | caught |

- 初跑漏抓的 1 條已補強（無等價 mutant）：`layerize: include BackdropFilter placeholder rect in painted_rect` 原測試元素位於 `(0, 0)`，旋轉 `15deg` 後原點落在 `y < 0` 文件外而被 `.intersect(document)` 裁空；加上 `margin: 40px` 後立即捕獲。

視窗裡的手動確認：
- 本階段未改動視窗層或 `viz`，端到端真視窗與 WPT 將於階段 4 集中驗收。

找到的 bug／修正：
- 初跑 `backdrop_filter_with_zero_size_or_visibility_hidden_emits_no_active_filter` 時，發現零寬度元素雖未發佔位 item，但 `PrePaint` 仍把 `backdrop_filter` 寫進 `EffectNode`；補上 `fragment.size.width > 0.0 && fragment.size.height > 0.0` 條件（仍維持 `is_backdrop_root = true`），避免零面積元素因溢出可見子元素白開 `BackdropFilter` surface。

不穩定的測試：
- `browser` 整合測試 `window_open::new_window_in_shares_host_sets_initial_loader_and_carries_name_across_swap`（`crates/browser/tests/it/window_open.rs:351`）在全量併發執行時超時失敗 1 次（新分頁導覽 `http://localhost:64634/dest` 尚未回報 commit，`committed None`，兩 renderer 均未 crash）；本階段未改動 `browser`，依指示略過不處理。
- 備註：階段 2 曾失敗的 `shell` 整合測試 `webdriver::frames_of_another_site_are_worked_in` 於本次全量執行通過（`shell` 整合測試 949/949 passed）。

跑過的檢查與結果：
- `cargo test -p paint -p compositor -p renderer`：通過（`compositor` 201 passed、`paint` 10 + 321 passed、`renderer` 168 passed，0 failed）。
- `python3 scripts/test.py mutate rfcs/0183-backdrop-filter/mutants-3.toml`：通過（16/16 caught）。
- `cargo fmt --check`：通過。
- `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 warnings）。
- `cargo test --workspace --no-fail-fast`：63 個測試套件中 6702 passed、1 ignored、1 failed（僅 `browser` 整合測試 `window_open::new_window_in_shares_host_sets_initial_loader_and_carries_name_across_swap` 超時，詳見上方「不穩定的測試」）。
- `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過。

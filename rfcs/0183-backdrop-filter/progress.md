# RFC 0183 的進度：CSS `backdrop-filter`

開始日期：2026-12-09

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. `protocol::viz` 與 `viz` 後端及跨表面隔離 | 做完 | 2026-12-09 |
| 2. CSS 屬性、computed style、layout containing block 與動畫 | 還沒開始 | |
| 3. `paint`、`compositor` 與 `renderer` 接線及 Backdrop Root | 還沒開始 | |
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

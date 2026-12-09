# RFC 0183：CSS `backdrop-filter`

- 開始日期：2026-12-09
- 狀態：✅ 已完成：2026-12-09
- 進度：`progress.md`

## 摘要

實作 CSS Filter Effects Module Level 2 的 `backdrop-filter`（連同 legacy 別名 `-webkit-backdrop-filter`），複用既有 CSS `filter` 的函式解析、main-thread 插值與 Viz GPU filter shader。凡非根且可見、border box 面積非零、`backdrop-filter` 非 `none` 的元素一律強制建立 compositor 的獨立 `RenderSurface`（`RenderSurfaceReason::BackdropFilter`），由 `protocol::viz::CompositorRenderPass` 攜帶 `backdrop_filters` 與 pass 本地座標系的 `backdrop_filter_bounds: Option<RRectF>`，在 `crates/viz/src/wgpu_renderer.rs` 將父 target 嚴格裁切在 `backdrop_filter_bounds` 的像素子矩形（不往外擴張、不裁至 scissor）、以 mirror-repeat（`EdgeMode::Mirror`，對齊 Skia `SkTileMode::kMirror`）套用 GPU filter、裁切於抗鋸齒圓角矩形並與前景正確合成（`opacity == 1` 且無同元素 `filter` 時直接疊回；`0 < opacity < 1` 或同時設有 `filter` 時先於 pooled 暫存紋理疊合濾後背景與前景，再依序套用元素自身的 `filter` 與 `opacity`）。同時在子樹實際含活躍 `backdrop-filter` 時強制保留最近非根祖先的 Backdrop Root render surface（文件與 `<iframe>` 根、`opacity < 1`、`filter != none`、外層 `backdrop-filter != none`、`clip-path != none`；不含 `isolation: isolate`，對齊 Chromium 與 WPT），並於 `crates/viz/src/surface_aggregator.rs` 禁止攤平根 pass 直接繪製 `backdrop_filters` 的子 `Surface`，守住跨 process 隔離邊界。實作採由下而上 4 個階段完成；驗收與測試結果見 `progress.md`，現況限制見 `docs/limitations.md`。

## 動機

依 2026-12-09 執行 `scripts/features.py` 的全網使用率統計，`backdrop-filter` 為 Baseline Widely，Chrome 頁面載入使用率為 38.0%，是尚未支援的現代視覺特性中覆蓋率最高的項目之一，廣泛用於毛玻璃導覽列、側欄、對話框與卡片遮罩。machopo 已具備完整的 CSS `filter` 函式（`blur()`、`brightness()`、`contrast()`、`drop-shadow()`、`grayscale()`、`hue-rotate()`、`invert()`、`opacity()`、`saturate()`、`sepia()`）、`crates/viz/src/filters.rs` 的 wgpu filter pipeline、`crates/viz/src/rounded_corner.rs` 的抗鋸齒圓角裁切與 `crates/protocol/src/viz.rs` 的 `FilterOperation`／`CompositorRenderPass`，適合直接沿著 Chromium 的合成器模型打通 backdrop readback 管線。

目標：

- 支援 `backdrop-filter` 與 legacy 別名 `-webkit-backdrop-filter` 的解析、computed style、CSSOM 序列化、`@supports` 查詢與既有 `filter` 函式的 main-thread CSS transitions／animations 插值。
- `backdrop-filter` 非 `none` 時依 Filter Effects Level 2 建立 stacking context 與 `absolute`／`fixed` positioned 後代的 containing block。
- 透過 compositor／Viz 強制 `RenderSurface` 支援捲動中的背景（含 `position: fixed`／`sticky` 導覽列）、`<canvas>` 與子 `<iframe>`，不觸發 main thread repaint 或 CPU tile re-raster。
- 正確支援空透明元素、溢出子元素（不撐大模糊區）、`border-radius` 與 2D 旋轉／縮放圓角邊界、嚴格裁切至元素邊界的 mirror-repeat 模糊取樣、同元素 `filter` 與 `opacity` 同時存在時的合成順序，以及 machopo 既有屬性對應的 Backdrop Root 隔離與跨 `Surface` 安全邊界。

**不在範圍內**：

- SVG `url()` filter 參考與 SVG 元素／`<foreignObject>` 上的 `backdrop-filter`（與目前 `filter` 的限制相同）。
- 非 atomic `display: inline` 元素上的 `backdrop-filter`（machopo 的 inline 元素沒有獨立盒子）。
- `vello_cpu` 的同 layer CPU backdrop playback 路徑。
- compositor thread 驅動的 `backdrop-filter` 動畫（維持 main-thread 插值，與目前 `filter` 一致）。
- 穿透非 Backdrop Root 的合成 render surface（`RenderSurfaceReason::RoundedCorner`、`RenderSurfaceReason::ClipAxisAlignment`）讀取更外層祖先 pass。
- 尚未支援的其他 Backdrop Root 屬性（`mix-blend-mode`、`mask`／`mask-image`／`mask-border`、`will-change`、3D `transform`／`preserve-3d`、`view-transition-name`）；日後實作時再接上同一個 Backdrop Root 標記。
- 瀏覽器自身的 UI 毛玻璃外觀調整。

要解決的 `docs/limitations.md` 裡的限制：

- `docs/limitations.md` 的「Layout」中 `filter` 條目的「也沒有 `backdrop-filter`」；完成後移除 `backdrop-filter`，並補記上述非 Backdrop Root 合成 surface 邊界與 main-thread 動畫的現況限制。

## 設計概要

對網頁作者而言，替任何元素加上 `backdrop-filter: blur(12px) saturate(1.4)`（或 `-webkit-backdrop-filter`）後：

- 元素後方直到最近 Backdrop Root 之間已經繪製的像素（包括下方正在捲動的文字與圖片）會先經過濾鏡處理，再裁切進元素自身的 border box（含 `border-radius`）貼回；元素自己的背景色、邊框與子元素疊在濾後背景上方。
- 即使元素背景全透明、沒有邊框也沒有子元素，只要 border box 面積非零，仍看得到後方模糊／變色效果；若有子元素（例如下拉選單）溢出 border box，子元素照常繪製，但濾鏡區域不會隨之擴大。
- 遇到文件根（含 `<iframe>`）、`opacity < 1`、`filter` 非 `none`、外層 `backdrop-filter` 非 `none` 或 `clip-path` 非 `none` 時，取樣停在該 Backdrop Root，不往外穿透（`isolation: isolate` 僅建立 stacking context，不形成 Backdrop Root，對齊 Chromium 與 WPT `backdrop-filter-isolation-isolate.html`）。
- 根元素（`<html>`）與零面積或 `visibility: hidden` 的元素不對背景套用濾鏡（但非根且 `backdrop-filter` 非 `none` 的零面積／隱藏元素仍可作為後代的 Backdrop Root）。
- `backdrop-filter` 不影響 `hit testing`；切換 `none` 與非 `none` 會影響 stacking context 與 positioned containing block。

對開發者而言，新增欄位遵循既有 `filter` 的分層，不改 `crates/compositor_paint` 與 `crates/raster`，也不新增 `unsafe` 或 `Cargo.lock` 依賴：

- `protocol::viz::CompositorRenderPass` 承載 `backdrop_filters` 與 `backdrop_filter_bounds`。
- `viz` 負責驗證不可信輸入、保護子 `Surface` 隔離、將 snapshot 嚴格裁切於 `backdrop_filter_bounds` 並以 `EdgeMode::Mirror` 套用濾鏡，在繪製 `Material::RenderPass` quad 時合回父 target（同元素含 `filter` 時延後至前景與濾後背景合成後再套用）。
- `css`／`computed_style`／`style`／`layout` 透過 `rare.backdrop_filter` 複用既有 `filter` 邏輯，未設定的元素不增加 `ComputedStyle` 大小。
- `paint`／`compositor`／`renderer` 負責標記 `BackdropFilter` 與條件式升級的 `BackdropRoot`，確保空元素仍產出 `CompositorRenderPass`。

## 詳細設計

### 1. 跨 process 協定與驗證（`crates/protocol/src/viz.rs`）

- 在 `CompositorRenderPass` 新增兩個欄位（對應 `cc::CompositorRenderPass`／`viz::CompositorRenderPass`）：
  - `backdrop_filters: Vec<FilterOperation>`：以該 pass 的縮放空間 device px 表示，預設為空 `Vec`。
  - `backdrop_filter_bounds: Option<RRectF>`：元素 border box（含 `border-radius`）在該 pass 本地座標系中的圓角矩形。
- 在 frame 驗證路徑補上不可信輸入檢查（不 panic）：
  - `backdrop_filters.len() <= MAX_FILTERS`，且每項皆滿足 `FilterOperation::can_be_right`（違規回 `InvalidFrameSinkMsg::Filters`，與 `filters` 一致）。
  - `backdrop_filter_bounds` 沿用同檔 `SharedQuadState.rounded_clip` 與座標欄位的慣例：`check()` 允許 `None`、寬高 `<= 0` 或含非有限值，由 `crates/viz/src/wgpu_renderer.rs` 視為 no-op 略過（並將負的圓角半徑夾到 `0.0`、依標準比例正規化重疊半徑）。

### 2. Viz 聚合隔離與 GPU 繪製（`crates/viz/`）

- **跨表面隔離（`crates/viz/src/surface_aggregator.rs`）**：
  - 聚合 `CompositorRenderPass` 時複製 `backdrop_filters` 與 `backdrop_filter_bounds`。
  - 若嵌入的子 `Surface`（跨 process `<iframe>` 或網頁主 frame 嵌入瀏覽器根表面）的根 pass 直接或間接包含繪製 `backdrop_filters` 的 quad，禁止把該子 `Surface` 根 pass 直接攤平進父 pass，改以獨立的中間 `CompositorRenderPass` 包裹，確保不可信 renderer 無法透過 `backdrop-filter` 讀取父頁面或瀏覽器 chrome 像素。
- **紋理用途（`crates/viz/src/gpu_context.rs`）**：
  - 中間 render pass 紋理（`RENDER_PASS_FORMAT`）的 usage 補上 `wgpu::TextureUsages::COPY_SRC`。
- **邊緣取樣（`crates/viz/src/filters.rs`）**：
  - 模組內定義 `EdgeMode::{None, Mirror}`，傳入 `FilterPipelines::apply` 與 blur uniform（轉給 `GaussianBlur::new` 的 `vello_common::filter_effects::EdgeMode` 則對應 `None` / `Duplicate`）：`filter` 維持 `EdgeMode::None`（透明黑 decal）；`backdrop-filter` 使用 `EdgeMode::Mirror`，在 `sample_at()` 以約 4 行 WGSL 算術對 `[0, size)` 做對稱折返（對齊 Skia `SkTileMode::kMirror` 與 CSSWG 決議 `w3c/fxtf-drafts#374`），既不讓貼邊毛玻璃滲出透明暗邊，也不會像 clamp-to-edge 那樣把邊緣 1px 細線拉長成厚色暈，且不增加額外 sampler 或 binding。
  - 原本階段 1 採 `EdgeMode::Duplicate`；階段 4 實作 `4-1A`（裁切在元素邊界）後，`backdrop-filter-edge-mirror.html` 暴露出 clamp-to-edge 會過度拉長邊緣 1px 藍線，且 `backdrop-filter-blur-large-value.html` 殘留左右漸層，因此於決定 `4-4A` 改為 `EdgeMode::Mirror`。
  - blur sigma 上限沿用既有的 `532` device px；沿用 `crates/viz/src/wgpu_renderer.rs` 既有的 `quad_matrices_at` 與 `QuadMatrices`，將 `backdrop_filters` 結尾最多 8 個 `ColorMatrix` 合併進 backdrop quad 的 fragment shader，僅將之前的操作送入 `FilterPipelines::apply`。
- **子矩形拷貝與根 target fallback（`crates/viz/src/wgpu_renderer.rs`）**：
  - 若根 pass 本身直接畫到帶 `backdrop_filters` 的 `Material::RenderPass` quad，且目標 surface 格式不等於 `RENDER_PASS_FORMAT` 或不具 `COPY_SRC` usage，當幀改先將根 pass 畫進 `FilterTextures` 池化紋理，結束後再 blit 到 swapchain；一般畫面零額外整幀 blit。
  - 在父 pass 以 `quad_list.iter().rev()` 由後往前繪製時，遇到指向含非空 `backdrop_filters` 與非空 `backdrop_filter_bounds` 子 pass 的 `Material::RenderPass` quad（以 `PassStep::Backdrop(Box<BackdropDraw<'a>>)` 裝箱避免撐大 `PassStep` 枚舉）：
    1. 將 `backdrop_filter_bounds` 經 `quad_to_target_transform` 映射到父 target 像素空間，取軸對齊外接整數矩形並裁切至父 target 的有效 `content_size`（不往外擴張 `filter_outset`，也不裁切至 `vis_rect`/scissor，對齊 cc/Viz 的 `ShouldCropToBackdropBounds` 與 WPT `backdrop-filter-edge-clipping.html`、`backdrop-filter-edge-behavior.html`）。交集為空時略過濾鏡繪製。原本階段 1 曾往外擴張 `filter_outset`；階段 4 跑 WPT 時確認相鄰框外色塊會錯誤滲入模糊區，遂於決定 `4-1A` 改為嚴格裁切至 `backdrop_filter_bounds`。
    2. 若子 pass 同時攜帶 `pass.filters`，延後至 `BackdropSpec::fg_filters`（不預先單獨濾子 pass 前景，避免雙重濾鏡與遺漏濾後背景）。
    3. 結束當前 `wgpu::RenderPass`，以 `encoder.copy_texture_to_texture` 將該子矩形拷貝到池化 `RENDER_PASS_FORMAT` 紋理（含 `COPY_DST`）。
    4. 僅在 `pass_filters`（扣除結尾內聯 `ColorMatrix` 後）非空時呼叫 `FilterPipelines::apply(..., EdgeMode::Mirror, ...)` 產出 `filtered_backdrop`。
    5. 重新開啟父 pass（`LoadOp::Load`）或先組 `BackdropGroup` 暫存紋理：
       - **快路徑（`sqs.opacity >= 1.0 && spec.fg_filters.is_empty()`）**：繪製覆蓋 `backdrop_filter_bounds` 的 backdrop quad（UV 對齊拷貝子矩形原點），在 fragment shader 同時套用 pass 本地空間的 `backdrop_filter_bounds` 抗鋸齒圓角裁切與父 `sqs` 的 `clip_rect`／`rounded_clip`，以 `SrcOver` 貼回父 pass；接著照既有流程繪製該子 pass 自身的前景 quad。
       - **群組路徑（`0.0 < sqs.opacity < 1.0` 或 `!spec.fg_filters.is_empty()`）**：配置覆蓋「子 pass 輸出矩形聯集 `backdrop_filter_bounds`（若含 `fg_filters` 再外擴 `fg_outset` 並夾至 `content_size`）」的池化暫存紋理，先畫入裁切後的 `filtered_backdrop`，再將未濾鏡的子 pass 前景以 `SrcOver` 疊上；若 `fg_filters` 非空則對此整組紋理執行 `FilterPipelines::apply(..., EdgeMode::None, ...)`；最後將結果紋理以外層 `scissor`、`rounded_clip`、`sqs.opacity` 與 `blend_mode` 疊回父 pass。
    - `!(sqs.opacity > 0.0 && sqs.opacity.is_finite())` 時略過整個拷貝與濾鏡步驟且不配置紋理。

### 3. CSS 屬性、style、layout 與動畫（`crates/css/`、`crates/computed_style/`、`crates/style/`、`crates/layout/`）

- 參照既有 `rare.filter`：
  - `crates/computed_style/src/lib.rs`：在 `Rare` 加入 `backdrop_filter` 欄位（與 `filter` 相同型別，未設定時不撐大常態 `ComputedStyle`），並將 `!self.rare.backdrop_filter.is_empty()` 納入 `is_stacking_context()`。
  - `crates/css/src/properties.rs`：新增 `PropertyId::BackdropFilter`，同時接受 `"backdrop-filter" | "-webkit-backdrop-filter"`（比照 `"transform" | "-webkit-transform"`），複用既有 filter parser 與初始值 `none`；`computed.rs` 複用 `computed_filter_to_css`；`interpolate.rs` 對應 `BackdropFilter => field!(rare.backdrop_filter)`；`supports` 隨屬性註冊自動生效。
  - `crates/layout/src/lib.rs`：非根元素（比照 `filter`）在 `!style.rare.backdrop_filter.is_empty()` 時成為 `absolute`／`fixed` 後代的 containing block。
  - `style` 的 restyle diff（動手前核對 `docs/architecture.md` 的「要注意的地方」）：`none` 與非 `none` 之間切換觸發 layout／fragment 重建（因 containing block 與 stacking context 改變）；兩者皆非 `none` 但函式值變動時僅觸發 fragment／paint 更新。

### 4. Property tree、layerize 與合成（`crates/paint/`、`crates/compositor/`、`crates/renderer/src/compositing.rs`）

- `crates/paint/src/property_trees.rs`：在 `EffectNode` 加入 `backdrop_filter: Option<ImageFilter>`、`backdrop_filter_bounds: Option<RRectF>` 與 `is_backdrop_root: bool`。
- `crates/paint/src/lib.rs`：
  - 排除 `fragment.role == BoxRole::RootElement`、不可見（`!style.is_visible()`）與零面積元素，不寫入活躍 `backdrop_filter` 亦不發佔位 item（階段 4 由 WPT `backdrop-filter-root-element.html` 補捉到根元素不應過濾 canvas 背景）。
  - 當元素同時具有 `filter` 與 `backdrop-filter` 時共用同一個 `EffectNode`（原本階段 3 拆成內層 `NodeRole::Filter` 僅濾前景；階段 4 依 WPT `backdrop-filter-plus-filter.html` 與 Chromium 行為於決定 `4-2A` 合併回單一節點並移至 Viz `BackdropGroup` 在合成後套用 `filter`，同時移除未再使用的 `NodeRole::Filter`）。
  - 在文件根、`<iframe>` 根（`NodeRole::FrameEffect`）、`opacity < 1.0`、`filter.is_some()`、非根 `!style.rare.backdrop_filter.is_empty()`（含 `visibility: hidden` 與零面積盒）與 `fragment.clip_path.is_some()` 的 `EffectNode` 標記 `is_backdrop_root = true`。原本階段 3 包含 `isolation: isolate`；階段 4 依 WPT `backdrop-filter-isolation-isolate.html` 與 Chromium 實作於決定 `4-3A` 移除。
  - 即使帶活躍 `backdrop-filter` 且 border box 面積非零的非根元素背景透明、無 border 且無子元素，仍於該 `EffectNode` 下以 `DisplayItemKind::BackdropFilter` 記錄 1 筆空的佔位 `DisplayItem`（`visual_rect` 寬高為 0、`PaintOp::DrawRect` 透明），在轉為 `PaintList` 時跳過錄製（零 CPU tile raster 成本），守住 `PaintChunk.items` 非空不變式與 `PaintCache` 快取（決定 `3-1A`）。
- `crates/paint/src/layerize.rs`：
  - 凡 `node.backdrop_filter.is_some()`，強制拆出獨立 `PendingLayer` 並設 `handed[effect.0] = true`、`definite = true`。
  - `PendingLayer::clip()` 會沿 `self.effect` 找最內層帶 `backdrop_filter` 的節點，避免非合成祖先 clip（例如 `overflow: hidden`、圓角裁切、變換裁切）在分群時被放寬回 `ClipNodeId(0)`（階段 4 修正 `backdrop-filter-fixed-clip.html`、`backdrop-filter-clip-rounded-clip.html` 與 `css-backdrop-filter-transform-clip.html`）。
  - 透過 `mark_backdrop_roots()` 僅升級每個活躍 `backdrop-filter` 最近的非根 `is_backdrop_root` 祖先，禁止折疊；無活躍 `backdrop-filter` 後代時維持不裂層。
- `crates/compositor/src/property_trees.rs` 與 `crates/compositor/src/layer_tree_host_impl.rs`：
  - `RenderSurfaceReason` 新增 `BackdropFilter` 與 `BackdropRoot`（皆為無條件 render surface）。
  - `EffectNode` 帶入 `backdrop_filter` 與 `backdrop_filter_bounds`（CSS px），建立 `CompositorRenderPass` 時沿用既有 `filter_operations` 依表面縮放比換算為 `protocol::viz::FilterOperation`，並將 `backdrop_filter_bounds` 縮放到 pass 本地像素座標系；先將非空 `backdrop_filter_bounds.rect` 聯集進 `content`，再套用 `grow(content, filters_reach(&filters))`（配合決定 `4-2A`，確保空元素產出 pass 且同元素 `filter` 外擴範圍覆蓋整個濾後背景）。
- `crates/renderer/src/compositing.rs`：將 `paint::EffectNode` 的新欄位與 `RenderSurfaceReason::BackdropFilter`／`BackdropRoot` 轉送到 compositor。

### 測試

- **第 1 階段**：`protocol` 的 `viz` 單元測試（超量與非法 `backdrop_filters` 拒收，`None`／退化 `backdrop_filter_bounds` 放行）；`viz` 的 `surface_aggregator` 測試（欄位傳遞、含 `backdrop_filters` 的子 `Surface` 不被攤平）；`viz` 的 `wgpu_renderer` 像素測試（blur、color matrix、嚴格裁切至 `backdrop_filter_bounds`、貼邊 `EdgeMode::Mirror`、pass 本地空間圓角與旋轉圓角裁切、空子 pass、`opacity == 0`／`0.5`／`1.0` 與同元素 `pass.filters` 合成檢查、根 pass 離屏 fallback）。
- **第 2 階段**：`css`／`computed_style`／`layout` 測試（`backdrop-filter` 與 `-webkit-backdrop-filter` 解析與序列化、invalid 值拒收、transitions／animations 插值、stacking context 與 `fixed`／`absolute` containing block、切換 `none` ↔ 非 `none` 的 restyle diff）。
- **第 3 階段**：`paint`／`compositor`／`renderer` 測試（強制成層、排除根元素／零面積／隱藏元素、保留非合成祖先 `output_clip`、空透明元素仍出 `CompositorRenderPass`、溢出子元素不擴大 `backdrop_filter_bounds`、同元素 `filter` 與 `backdrop-filter` 共用節點並於聯集 bounds 後外擴 `filters_reach`，以及 Backdrop Root 僅在後代含 `backdrop-filter` 時升級且排除 `isolation: isolate`）。
- **第 4 階段**：WPT `css/filter-effects/` 匯入與收斂；在 `resources/demo.html` 加上 `backdrop-filter` 示範區塊並補 `tests/scenarios/backdrop-filter.txt`（含捲動、切換、空元素、旋轉＋溢出子元素、`opacity: 0.5`、`backdrop-filter + filter` 與 `isolation: isolate` 對照 `clip-path: inset(0)`）；因改動 `crates/viz/src/wgpu_renderer.rs`，在 macOS Metal 執行 `python3 scripts/test.py scenarios --window` 並目視檢查 `target/automation-results/` 截圖。
- **每階段皆執行**：改動 crate 的測試、`python3 scripts/test.py mutate` mutation test，以及相關 `scripts/sanity.py` 檢查；所有結果與測試數字記錄在 `progress.md`。

### 分階段

採由下而上 4 個階段，在 `0183` branch 上依序推進（各階段細節若尚有實作微調，於該段開始前先確認並寫回「已決定的事項」）：

1. **`protocol::viz` + `viz` 後端與跨表面安全隔離**：不連結 V8、迭代快，且對網頁尚未暴露 CSS 屬性，完成後可視需要單獨 stage-merge 回 `main`。
2. **CSS 屬性、computed style、layout containing block 與動畫**：不單獨 merge 回 `main`，避免在尚未能繪製時 `@supports (backdrop-filter: none)` 誤報 `true`。
3. **`paint` + `compositor` + `renderer/src/compositing.rs` 全鏈路打通與 Backdrop Root**。
4. **WPT、情境、真視窗驗收與文件收尾**。

## 缺點

- 每個可見的 `backdrop-filter` 元素都會強制開立獨立 `CompositorRenderPass` 並在 `wgpu_renderer.rs` 中斷一次 GPU render pass 執行子矩形 `copy_texture_to_texture`；若單頁同時疊放大量毛玻璃元件，pass 切換與紋理頻寬會隨之上升。
- `0 < opacity < 1` 時多一次池化暫存紋理與繪製步驟（`opacity == 1` 不受影響）。
- 含有 `backdrop-filter` 的子 `Surface` 無法被 `surface_aggregator.rs` 直接攤平，多一層中間 `RenderPass`（為跨 process 安全隔離的必要代價）。
- 非 Backdrop Root 的合成 surface（`RenderSurfaceReason::RoundedCorner`、`ClipAxisAlignment`）仍會截斷背景取樣，極端雙層圓角裁切或旋轉 `overflow: hidden` 內的 `backdrop-filter` 與規範理想行為有差異。

## 理由和其他做法

- **執行路徑（決定 1：選 A，強制 Viz `RenderSurface`）**：
  - 不選「CPU + GPU 雙路徑（B）」：需維護兩套 readback 與擴邊邏輯，且 `vello_cpu` tile raster 跨 tile 擷取整條祖先／兄弟背景鏈成本極高，而真實網站最常見的 `fixed`／`sticky` 導覽列本來就跨 layer，幾乎打不到 CPU 路徑。
  - 不選「純 CPU（C）」：無法濾到 compositor 捲動中的主文件／捲動容器、`<canvas>` 與跨 process `<iframe>`。
- **Backdrop Root 隔離（決定 2：選 A，並由 `4-3A` 排除 `isolation: isolate`）**：
  - 不選「不做額外升級（B）」：單層 `opacity < 1`、`clip-path` 會錯誤穿透，且子 `Surface` 被攤平時可能洩漏父頁面或瀏覽器 UI 像素。
  - 不選「穿透 `RoundedCorner`／`ClipAxisAlignment` 合成 surface（C）」：需在 `wgpu_renderer.rs` 跨多層旋轉／平移 pass 維護合併背景快照，複雜度與 VRAM 成本過高。
  - 依 `4-3A` 移除 `isolation: isolate`：與 Chromium 實作及 WPT `backdrop-filter-isolation-isolate.html` 一致。
- **Viz 讀取與邊緣取樣（決定 3：選 A，並由 `4-1A` 改裁切在元素邊界、`4-4A` 改 `EdgeMode::Mirror`）**：
  - 不選「整張父 target 複製或沿用 `EdgeMode::None`（B）」：高 DPI 下小元件模糊整幀浪費頻寬與 VRAM，且 `EdgeMode::None` 會讓貼邊毛玻璃滲出透明暗邊。
  - 不選「強制 swapchain 開 `COPY_SRC`（C）」：並非所有平台／present mode 的 swapchain 都支援 `COPY_SRC`，且格式可能與 `RENDER_PASS_FORMAT` 不同。
  - 依 `4-1A` 移除 `filter_outset` 外擴並依 `4-4A` 以 mirror-repeat 取代 clamp-to-edge：避免框外相鄰顏色滲入模糊區，也避免邊緣 1px 細線被拉長成厚色暈，對齊 Chromium `ShouldCropToBackdropBounds` 與 `SkTileMode::kMirror`。
- **邊界與合成順序（決定 4：選 A，並由 `4-2A` 改為合成後套用同元素 `filter`）**：
  - 不選「僅軸對齊矩形且 `opacity` 分開乘兩張 quad（B）」：圓角毛玻璃卡片會退化成直角方塊，半透明前景配 `opacity` 動畫會雙重混色失真。
  - 依 `4-2A` 讓同元素 `filter` 在 `BackdropGroup` 合成濾後背景與前景之後執行：對齊 WPT `backdrop-filter-plus-filter.html` 與 Chromium 行為，同時簡化 `paint` effect tree（省去 `NodeRole::Filter`）。
- **分階段順序（決定 5：選 A，由下而上）**：
  - 不選「由上而下（B）」：高風險的 GPU readback、邊緣取樣與座標換算會拖到最後才驗證；且前兩段因 `@supports` 不能 stage-merge，每次重編也需連帶編譯與連結較重的上層 crate。

## 先例

- **Chromium / Blink / cc / Viz**：
  - 照做：Blink 直接賦予 `CompositingReason::kBackdropFilter` 強制成層，不 decomposite；`EffectPaintPropertyNode` 標記 Backdrop Root（排除 `isolation: isolate`），只在後代有 `backdrop-filter` 時阻止 `opacity` 等條件式 surface 被折疊；`cc::CompositorRenderPass` 攜帶 `backdrop_filters` 與 pass 本地座標系的 `backdrop_filter_bounds`（`RRectF`）；`viz::SkiaRenderer` 將背景讀回裁切於 `backdrop_filter_bounds`（`ShouldCropToBackdropBounds`），blur 採 mirror-repeat（`SkTileMode::kMirror`，對應 CSSWG 決議 `w3c/fxtf-drafts#374`），同元素 `filter` 套用於濾後背景與前景的合成結果，並在不支援 readback 的 root output surface 改畫到可讀 backing texture。
  - 暫不照做：不實作 compositor-threaded `backdrop-filter` 動畫、不支援 SVG `url()` filter，也不實作 `backdrop_filter_quality` 的降解析度取樣（先採全解析度，若日後有明確效能需求再補）。
- **Firefox（WebRender）與 WebKit**：同樣以合成器 render target readback 實作 `backdrop-filter` 並對模糊區域做 outset 擴張與 edge clamp，確保捲動期間維持 GPU 合成。

## 已決定的事項

2026-12-09 確認：

1. **1A（執行路徑）**：凡 `backdrop-filter` 非 `none` 一律強制建立 Viz `RenderSurface`（`RenderSurfaceReason::BackdropFilter`），不做 `vello_cpu` 同 layer CPU 路徑。
2. **2A（Backdrop Root 隔離；`4-3A` 修訂）**：對 machopo 既有觸發條件（文件與 `<iframe>` 根、`opacity < 1`、`filter != none`、`backdrop-filter != none`、`clip-path != none`；原含 `isolation: isolate`，後由 `4-3A` 移除）標記 Backdrop Root，僅在後代實際含 `backdrop-filter` 時強制升為無條件 `RenderSurfaceReason::BackdropRoot`；`surface_aggregator.rs` 禁止攤平含 `backdrop_filters` 的子 `Surface`；非 Backdrop Root 合成 surface（`RoundedCorner`、`ClipAxisAlignment`）暫作讀取邊界。
3. **3A（Viz 背景讀取與邊緣取樣；`4-1A`、`4-4A` 修訂）**：中斷當前 pass 並以 `copy_texture_to_texture` 截取子矩形（原外擴 `filter_outset`，後由 `4-1A` 改為嚴格裁切至 `backdrop_filter_bounds`）；中間 pass 補 `COPY_SRC`；根 pass 僅在自身直接畫到 `backdrop_filters` quad 且無法直接拷貝時改畫進 pooled `RENDER_PASS_FORMAT` 紋理；邊緣取樣原採 `EdgeMode::Duplicate`，後由 `4-4A` 改為 `EdgeMode::Mirror`（`filter` 維持 `EdgeMode::None`）。
4. **4A（邊界與合成順序；`4-2A` 修訂）**：`CompositorRenderPass` 新增 `backdrop_filters` 與 pass 本地座標系的 `backdrop_filter_bounds: Option<RRectF>`（元素 border box 含 `border-radius`，支援空元素與旋轉，溢出子元素不撐大模糊區）；同元素 `filter` 原置於內層只濾前景，後由 `4-2A` 改為共用單一 `EffectNode` 並於 `BackdropGroup` 合成濾後背景與前景後套用；`opacity >= 1` 且無 `filter` 直接 `SrcOver` 貼回，其餘先於 pooled 暫存紋理合成再套 `filter` 與 `opacity`。
5. **5A（屬性／動畫範圍與分階段順序）**：支援 `backdrop-filter` 與 legacy 別名 `-webkit-backdrop-filter`，複用既有 10 個 filter 函式與 main-thread 插值（不含 SVG `url()` filter）；採由下而上 4 階段（`protocol::viz` + `viz` → CSS／style／layout → `paint`／`compositor`／`renderer` → WPT／情境／真視窗／收尾）。
6. **1-1A（`backdrop_filter_bounds` 驗證）**：`CompositorFrame::check` 對 `backdrop_filters` 沿用 `InvalidFrameSinkMsg::Filters` 檢查；缺失、空（寬高 `<= 0`）或含非有限值的 `backdrop_filter_bounds` 由 `check()` 放行並由 `crates/viz/src/wgpu_renderer.rs` 安全視為 no-op（負半徑夾到 `0.0`），對齊 `SharedQuadState.rounded_clip` 慣例。
7. **1-2A（結尾 `ColorMatrix` 合併）**：`backdrop_filters` 沿用 `quad_matrices_at` 與 `QuadMatrices`，將結尾最多 8 個 `ColorMatrix` 直接在 backdrop quad 的 fragment shader 乘入，不另開中間 filter pass。
8. **3-1A（空 `backdrop-filter` 元素佔位記錄）**：於 `paint::DisplayItemKind` 新增 `BackdropFilter`，凡 `backdrop_filter` 非空且 border box 面積非零的非根可見元素皆在該 backdrop `EffectNode` 下寫入 1 筆空 `visual_rect` 與透明 `PaintOp::DrawRect` 的佔位 `DisplayItem`，轉錄 `PaintList` 時跳過該 item（零 CPU tile raster 成本）；不允許空 `PaintChunk`，也不改動 `PaintCache` 快取格式或 `compositor_paint::PaintOp`。
9. **4-1A（snapshot 嚴格裁切至 `backdrop_filter_bounds`，修訂 3A）**：將 `crates/viz/src/wgpu_renderer.rs` 的 backdrop snapshot 嚴格裁切於 `backdrop_filter_bounds` 映射後的父 target 像素矩形（夾至 `content_size`，不再外擴 `filter_outset`，亦不裁切至 `vis_rect`/scissor），防止框外相鄰顏色滲入模糊區，對齊 cc/Viz 的 `ShouldCropToBackdropBounds` 與 WPT `backdrop-filter-edge-clipping.html`。
10. **4-2A（同元素 `backdrop-filter` 與 `filter` 合成順序，修訂 4A）**：取消 `paint` 的內層 `NodeRole::Filter` 拆分，改由單一 `EffectNode`／`CompositorRenderPass` 承載；`compositor` 先將非空 `backdrop_filter_bounds.rect` 聯集進 `content` 再外擴 `filters_reach`；`wgpu_renderer` 將 `pass.filters` 延後至 `BackdropGroup` 合成濾後背景與未濾鏡前景之後再以 `EdgeMode::None` 執行，對齊 Chromium 與 WPT `backdrop-filter-plus-filter.html`。
11. **4-3A（`isolation: isolate` 不建立 Backdrop Root，修訂 2A）**：從 `paint` 的 `is_backdrop_root` 條件移除 `isolation: isolate`（僅保留 stacking context 效果），對齊 Chromium 實作與 WPT `backdrop-filter-isolation-isolate.html`。
12. **4-4A（`backdrop-filter` 邊界採樣改為 mirror-repeat，修訂 3A）**：在 `crates/viz/src/filters.rs` 以模組內 `EdgeMode::{None, Mirror}` 取代直接曝露 `vello_common::filter_effects::EdgeMode`，於 `sample_at()` 以 WGSL 算術對 `[0, size)` 做對稱折返（一般 `filter` 維持 `EdgeMode::None`），對齊 Skia `SkTileMode::kMirror` 與 CSSWG 決議 `w3c/fxtf-drafts#374`。

## 待決定

目前無待決定事項。

## 之後的可能

- 補上 `mix-blend-mode` 與 CSS Masks（`mask-image` 等），直接複用本 RFC 建立的 `RenderSurfaceReason::BackdropRoot` 與 `has_backdrop_filter` 隔離機制（並把兩者加入 Backdrop Root 觸發條件）。
- 支援 compositor-threaded `backdrop-filter` 動畫與 `will-change: backdrop-filter`。
- 實作 SVG `<filter>` 後一併接上 `backdrop-filter: url(#id)`。
- 視高 DPI 多層毛玻璃頁面的 GPU 量測結果，評估引入類似 Chromium `backdrop_filter_quality` 的半解析度降採樣選項。

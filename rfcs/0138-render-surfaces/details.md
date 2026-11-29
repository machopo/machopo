# RFC 0138 的細節：compositor 的 render surface 和 Viz 的多個 render pass

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 現況

2026-11-29，`main` `7ceaf2a8`。「一個 render pass、effect 一律畫進 layer」的假設在下面這些地方：

- **paint**（`crates/paint`）：
  - `property_trees.rs` 的 `EffectNode`：`parent`、`opacity`、`filter: Option<ImageFilter>`（在 opacity 之前套）、`transform`（filter 的空間，Blink 的 `LocalTransformSpace`）、`output_clip`（Blink 的 `OutputClip`）；沒有混合、mask。只有 opacity 小於 1 或有 `filter` 時才建（`lib.rs` 的 `effect_node`）。`ClipNode` 有 `rect`、`radii`、`paths`（只有 `clip-path` 有路徑）。
  - `lib.rs` 的 `chunks_to_display_list`（Blink 的 `PaintChunksToCcLayer`）：opacity 是 `SaveLayerAlpha`，filter 是 `SetMatrix`、output clip、`SaveLayer { image_filter }`；clip 是 `ClipRect`、`ClipRRect`、`ClipPath`、`ClipPaths`。`compositor_paint::LayerFlags` 已經有 `blend_mode`，paint 一律用預設的。
  - `layerize.rs` 的 `can_be_layer`：可逆、clip 鏈裡沒有路徑、圓角至多一個而且在 root 的軸上、矩形在 root 或 layer 的軸上、**effect 鏈是空的**；捲動容器、canvas、sticky 盒子都經過它。`PendingLayer` 和 `LayerSpace` 只有 transform、clip、原點，沒有 effect。
  - **fixed 盒子不經過 `can_be_layer`**（`is_fixed` 只看 transform 鏈）：在祖先的 effect 底下照樣切成自己的 layer，每個 layer 各做一次 `SaveLayerAlpha`。reftest（opacity 0.5 的群組裡一個一般的盒子和一個重疊 20 px 的 fixed 盒子）確認重疊的地方比較深，每個通道差到 65。
  - `hit_test.rs`：子 frame 在圓角或路徑 clip 底下時歸屬標成 `masked`；滾輪的範圍只用 clip 的矩形（圓角和路徑用外框）；opacity 0 的不算蓋到。
  - `mix-blend-mode` 不支援（style 的測試斷言它不收），`backdrop-filter`、`mask`、`mask-image` 沒有；`isolation` 只建 stacking context，paint 不讀。
- **renderer**：`compositing.rs` 的 `PropertyTreeManager` 只轉 transform、clip（`assert!` 沒有路徑）、scroll 和 frame 的歸屬；`LayerProperties` 是 `{ transform, clip, origin, fixed, over_surfaces }`。
- **compositor**（`crates/compositor`）：
  - `property_trees.rs`：transform、clip、scroll 三棵樹和 `DrawClips`；沒有 effect。
  - `layer_tree_host_impl.rs` 的 `generate_compositor_frame`：一個 pass（`RenderPassId(1)`，`output_rect` 是 viewport）；每個 layer 一個 `SharedQuadState`（矩陣、`quad_layer_rect`、`clip_rect`、`rounded_clip`），`opacity` 一直是 1。quad 的順序：`over_surfaces` 的 layer、surface、一般的 layer（surface 一律在一般的 layer 前面）。
  - damage：`Damage { None, Rect, Full }`，一個 frame 一份；tile 的記憶體只算 tile（`assign_tile_memory`）。
- **protocol::viz**：`CompositorFrame::render_pass_list` 已經是一串（`MAX_RENDER_PASSES` 1024），最後一個是 root；`Material` 只有 `SolidColor`、`Texture`、`Surface`，沒有畫另一個 pass 的 quad。`check` 只看 root 的 `output_rect`、數量、resource 和 `SharedQuadState` 的 index、`Surface` 准不准嵌；不看 pass 的 id 和互相的參照。
- **viz**（`crates/viz`）：
  - `surface_aggregator.rs`：每個 frame（root 和每個子 surface）只取最後一個 pass，輸出一個 pass；opacity 逐個 quad 乘；圓角只留一個（子 surface 自己的優先，沒有才用嵌入它的）；轉過、縮放的嵌入只留嵌入的圓角，clip 是外接矩形；damage 沒有合起來。
  - `wgpu_renderer.rs`：只畫 `render_pass_list.last()`，一個 wgpu 的 render pass 畫進輸出；一個 pipeline（premultiplied 的 src-over），fragment shader 是「取樣 × 顏色 × 圓角的覆蓋率 × 邊的覆蓋率」；resource 的 texture 只能取樣、不能當畫的目標；沒有中間的 texture（只有 headless 的 `Output::Offscreen` 和 readback）。
  - `gpu_context.rs`：texture pool（32 MiB、256 張，大小完全一樣才重用）；wgpu 的錯誤：validation 在 debug build 停下、記憶體不夠清掉 pool、internal 當成 device 不見了。
  - GPU 記憶體：`SharedImageLimits`（每個 client 是 tile 預算的兩倍，全部是實體記憶體的一半），`Display::create_shared_image` 檢查；render pass 的 texture 沒有算在任何預算裡（現在也沒有這種 texture）。
- **shell**：`browser_view.rs` 把分頁嵌成 `SurfaceLayer`，卡片的版面下 `corner_radius` 是 8 px（`chrome.rs` 的 `CardRadius`）。

## Chromium 的對照

2026-11-29 讀 Chromium `main` 的原始碼（`raw.githubusercontent.com` 的鏡像）：

- **cc 自己建樹時的 render surface**（`cc/trees/property_tree_builder.cc` 的 `ComputeRenderSurfaceReason`，Blink 不走這條）：mask、filter、backdrop filter、不是 fast 的圓角而且有兩個以上畫東西的子孫、不是 src-over 的混合、clip 不軸對齊、可能透明而且至少兩個 layer 畫東西（「conservatively create a surface whenever at least two layers draw content」）……
- **Blink 建樹時**（`property_tree_manager.cc`）：
  - `RenderSurfaceReasonForEffect`：filter、backdrop filter、不是 src-over 或 dst-in 的混合、3D flattening……一定有；opacity、dst-in 是「有條件的」。
  - `UpdateConditionalRenderSurfaceReasons`：「A reason is conditional if it can be omitted if it controls less than two composited layers or render surfaces」；拿掉之後 opacity 由 cc 的 `LayerDrawOpacity` 乘進 layer 的 draw opacity。
  - `SynthesizeCcEffectsForClipsIfNeeded`：composited 的內容在圓角或 `clip-path` 底下時，`ShaderBasedRRect` 表達得出的（軸對齊、不是 `clip-path`……）只設 `mask_filter_info`、`is_fast_rounded_corner`，不建 render surface；其他的是 `kRoundedCorner` 或 `kClipPath` 的 render surface，`EmitClipMaskLayer` 在裡面加一個 `SynthesizedClip` 的 picture layer，`blend_mode = kDstIn`。不軸對齊的 clip 是 `kClipAxisAlignment` 的合成 effect。「Nested rounded corner clips need to force render surfaces for clips other than the leaf ones」（`ForceRenderSurfaceIfSyntheticRoundedCornerClip`）。
- **Blink 的 decomposite**（`paint_artifact_compositor.cc` 的 `Layerizer::DecompositeEffect`）：effect 的子群組只產生一個 pending layer、那個 layer 的 effect 就是它、`!ChunkRequiresOwnLayer()`、effect 沒有直接的 compositing reason、`CanUpcastWith` 成立時，effect 畫進 layer；其他的成為 cc 的 effect node。
- **Viz 的合併**（`surface_aggregator.cc`）：只有嵌入的 surface 的 root pass 能合併，其他的 pass 一律複製；合併的條件是 `CanPotentiallyMergePass`（`allow_merge`、opacity 約為 1）、矩陣保持軸對齊、`CanMergeMaskFilterInfo`（嵌入的圓角是 fast 的、裡面的圓角軸對齊、是 fast 的、在外面的圓角的範圍裡）。pass 的 id 由 `ResolvedFrameData` 換成跨 frame 不變的 `AggregatedRenderPassId`；render pass 的 quad 指到沒有先畫的 pass、id 重複時拒收那個 frame。
- **畫 render pass**：
  - `direct_renderer.cc` 的 `CalculateTextureSizeForRenderPass`：寬高取到 64 的倍數（「reduces memory fragmentation」），夾到 texture 的上限。
  - `skia_renderer.cc` 的 `UpdateRenderPassTextures`：這個 frame 沒有的 id、或不夠大的 backing 刪掉；非 root 的夠大就重用。沒有找到 render pass 的 backing 的記憶體上限。
  - `CanSkipRenderPass`：沒有 damage 的非 root pass 只在 `cache_render_pass`（或 Mac 上預設開的 feature）時不重畫。
  - `CalculateRPDQParams`：filter 由 `RenderSurfaceFilters::BuildImageFilter` 串成 Skia 的 image filter，`filters_scale`、`filters_origin` 是 filter 的局部矩陣；能變成 color filter 的就當 color filter。
- **damage**（`damage_tracker.cc`）：每個 render surface 一個 `DamageTracker`，子的先；surface 自己的 damage 用 `Filters().MapRect` 擴大（blur 三個 sigma），再用 draw transform 對應到 target。Viz 的 aggregator 對有會移動像素的 filter 的 pass 把 damage 擴大到整個 `output_rect`。
- **render surface 的範圍**（`render_surface_impl.cc`）：子 layer 和子 surface 看得到的範圍的聯集，裁到 clip（有會移動像素的 filter 時用 `ExpandRect` 擴大過的 clip），再夾到 texture 的上限。
- **filter 的種類**（`cc/paint/filter_operation.h`）：grayscale、sepia、saturate、hue-rotate、invert、brightness、contrast、opacity、blur、drop-shadow、color matrix、zoom、reference、saturating brightness、alpha threshold、offset。machopo 的 `filter` 有的是前十個裡的 grayscale 到 drop-shadow。

## 選項的比較

### 範圍

| 選項 | 做什麼 | 優點 | 缺點 |
| --- | --- | --- | --- |
| **R1（建議）** | 群組的 opacity、filter、`clip-path`、兩層以上的圓角、不軸對齊的 clip，加上 aggregator 不合併的 surface | 路線圖的 `G2`；`F2` 的 OOPIF 在任何 machopo 已經支援的效果底下都畫得出；fixed 盒子和分頁的圓角畫對 | 最大：Viz 要有 filter 和 mask，四段 |
| R2 | 只有 render pass、opacity、圓角、軸對齊、aggregator；filter 和 `clip-path` 下一份 | 小一半，先解決畫錯的兩個地方 | `F2` 前還是要做完 filter 和 `clip-path`（OOPIF 不能退回畫進父 frame 的 layer） |
| R3 | R1 再加 `mix-blend-mode`（和 `isolation` 的混合） | Chromium 的 `kBlendMode` 也一起有 | `mix-blend-mode` 是新的 CSS：style、paint、raster（vello 的混合）、Viz 的混合都要加，還有 Blink 對混合的 decomposite 規則（要有目的地的像素），是一份自己的 RFC 的量 |

Chromium 在這些效果底下都用 render surface；machopo 還沒有的 CSS 沒有要畫的東西，不影響 `F2`。

### 哪些 effect 有 render surface

| 選項 | 規則 | 成本 |
| --- | --- | --- |
| **E1（建議）** | 照 Blink：filter、mask、合成的圓角和軸對齊一定有；opacity 只在控制兩個以上的 layer 或 render surface 時有，否則乘進那個 layer 的 quad 的 opacity | 要在 layerize 之後數每個 effect 底下的 layer（一次走過 layer）；Viz 的 quad 已經有 `opacity` |
| E2 | 交給 compositor 的 effect 一律有 render surface | 程式少一點；但 `opacity: 0.5` 的 canvas、只有一個 layer 的 opacity 每個 frame 多一張 texture 和一次畫（canvas 大的時候就是一整張的 texture），和 Chromium 不同 |

兩者畫出來一樣（只有一個 layer 時，群組的 opacity 就是那個 layer 的每個 quad 的 opacity：tile 之間不重疊）。

### Viz 的 filter

| 選項 | 做法 | 優點 | 缺點 |
| --- | --- | --- | --- |
| **V1（建議）** | 全部的 filter 都在 Viz：color matrix 在 render pass 的 quad 的 fragment shader 裡乘（連續的幾個先在 CPU 上乘成一個）；blur 和陰影用 `vello_common` 的 `plan_decimated_blur` 同一個規劃（每次縮成一半直到 σ ≤ 2、最多 13 個 tap 的分離 kernel、再放大），在 WGSL 裡做，陰影是 alpha 模糊、上色、移動，再把原本的畫在上面 | 和 raster 的 blur 同一個演算法，reftest 的差小；大的 σ 也只有 13 個 tap，縮小的那幾層只有原本的 ¼、⅟₁₆…… | WGSL 多幾個 pass 和 shader；縮小、放大的取樣要和 vello_cpu 的一樣才對得上 |
| V2 | 只有 color matrix 在 Viz；blur 和陰影底下的照舊不成為 layer | 沒有會移動像素的 filter，damage 和範圍不必擴大 | `F2` 前還是要做 blur 和陰影；blur 底下的捲動容器照舊重新 raster |
| V3 | 全部在 Viz，blur 用不縮小的 Gaussian | 程式最少 | `blur(20px)` 在 2x 是 σ 40、241 個 tap，兩個方向每個像素 482 次取樣，大的 blur 每個 frame 都慢；和 raster 的結果也不同 |

Chromium 的 filter 都在 Viz（Skia 的 image filter）。

### `clip-path` 和不在 document 的軸上的圓角

| 選項 | 做法 | 優點 | 缺點 |
| --- | --- | --- | --- |
| **C1（建議）** | 照 Blink 的 `EmitClipMaskLayer`：paint 在合成的 effect 的最後加一個 mask layer（填滿 `clip-path` 的路徑或那個圓角矩形的 picture layer），raster 照一般的 tile；compositor 把它畫在那個 render surface 的最後，`SharedQuadState` 的混合是 `DstIn` | 邊的反鋸齒和直接畫的一樣（同一個 vello）；mask 只 raster 一次，捲動容器捲動時不動它；Viz 只多一個 blend state | 每個這種 clip 多一個 picture layer 的 tile 和一次 `DstIn` 的畫 |
| C2 | Viz 自己畫路徑當 mask（protocol 送路徑） | 不多一個 layer | Viz 要有路徑的 tessellation 和反鋸齒，和 vello 畫的不同；protocol 多一種不可信的幾何要檢查 |
| C3 | `clip-path` 底下的照舊不成為 layer | 不用做 | `F2` 的 OOPIF 在 `clip-path` 底下畫不出 |

### render pass 的記憶體

render pass 的大小和數量由 renderer 送來的 frame 決定，不可信；Chromium 的 GPU 在自己的 process，記憶體不夠時那個 process 結束、Browser 再開一個，machopo 的 GPU 在 Browser 裡（RFC 0123：renderer 送什麼都不能讓 Browser 結束）。

| 選項 | 做法 | 優點 | 缺點 |
| --- | --- | --- | --- |
| **M1（建議）** | 照 Chromium 留著和重用 texture（取到 64 的倍數、夾到 texture 的上限、照 id 跨 frame 留著），再加每個 client 的 frame 的上限：非 root 的 pass 加起來最多是它的 root pass 的幾倍（第 1 段量了再定），超過的 pass 不畫（它的 quad 什麼都不畫）、記一筆 log；aggregator 不合併時建的 pass 算嵌入它的 client 的 | 正常的頁面碰不到（compositor 的 render surface 裁到看得到的範圍）；上限和 viewport 一起長，不必另外調 | 數字要量；超過時畫得不完全（只在惡意或很極端的頁面） |
| M2 | render pass 的 texture 算進那個 client 的 shared image 的預算（`bytes_per_client`） | 一個預算管 tile 和 pass | renderer 的 compositor 照 tile 的預算分配時不知道 pass 要多少，頁面的 tile 用滿預算時 pass 就畫不出來；Chromium 的 cc 也不把 render surface 算進 tile 的預算 |
| M3 | 照 Chromium，只有 texture 的上限和 pass 的數量（1024） | 最簡單 | 一個 renderer 可以讓 Viz 要 1024 張最大的 texture，GPU 的記憶體不夠時所有的分頁和 Browser 的 UI 都受影響 |

## 參考資料

- Chromium（`main`，2026-11-29）：`cc/trees/property_tree_builder.cc`、`cc/trees/draw_property_utils.cc`、`cc/trees/effect_node.h`、`cc/trees/damage_tracker.cc`、`cc/layers/render_surface_impl.cc`、`cc/paint/filter_operation.h`、`cc/paint/render_surface_filters.cc`；`third_party/blink/renderer/platform/graphics/compositing/paint_artifact_compositor.cc`、`property_tree_manager.cc`；`third_party/blink/renderer/core/paint/paint_property_tree_builder.cc`、`clip_path_clipper.cc`；`components/viz/service/display/surface_aggregator.cc`、`resolved_frame_data.cc`、`direct_renderer.cc`、`skia_renderer.cc`；`components/viz/common/quads/compositor_render_pass_draw_quad.h`。
- vello：`vello_common/src/filter/gaussian_blur.rs`（`plan_decimated_blur`、`compute_gaussian_kernel`、`decimation_levels`）。
- RFC 0134 的實驗 6、RFC 0135 的 `G2`。

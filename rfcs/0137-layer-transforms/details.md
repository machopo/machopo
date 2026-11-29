# RFC 0137 的細節：compositor 和 Viz 的 2D 矩陣

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 現況

2026-11-29，`main` `9894baba`。只平移的假設在下面這些地方，第 1 段（compositor 和 Viz）、第 2 段（paint 和 renderer）照這個清單改：

- **`gfx`**：`gfx::Transform`（`crates/gfx/src/lib.rs`）是 2D 仿射矩陣，有 `translate`、`scale`、`rotate`、`skew`、`then`、`inverse`、`map_point`、`map_rect`、`as_translation`、`blend`；沒有「保持軸對齊」和縮放分量。
- **paint**：
  - `property_trees.rs` 的 `TransformNode::matrix` 已經是 `Transform`（到 parent）。
  - `layerize.rs` 的 `can_be_layer`：一路到根 `matrix.as_translation()` 都要有，沒有 effect、至多一個圓角、沒有路徑 clip；`composited_scrollers`、canvas 都經過它。
  - `hit_test.rs` 的 `movers` 和 `translation`：被 compositor 移動的容器用 `as_translation().expect(...)` 換算。
- **renderer**：`compositing.rs` 的 `transform`：`node.matrix.as_translation().expect("a layer is under translations only")`，產生 compositor 的 `TransformNode { offset, scroll, sticky }`；`clip` 照抄矩形和圓角。
- **compositor**：
  - `property_trees.rs`：`TransformNode { parent, offset, scroll, sticky }`（模組的說明寫明「只有平移」）；`position`（offset 加總、減捲動、加 sticky）；`clip_rect`（文件空間的矩形）、`rounded_clip`；`scroll_hit_test`（`border_box.offset(origin)`、`contains`）；`frame_attribution`。
  - `layer_tree_host_impl.rs`：`layer_origin_in_pixels`（`position` 乘裝置比例、`round`）、`layer_clip_in_pixels`、`visible_rect`（viewport 減捲動）；`generate_compositor_frame`（`PictureLayerImpl::AppendQuads`：每個 tile 一個 quad，`rect` 直接是目標像素；`TextureLayerImpl`；surface layer 的 `position`）；`damage_of_commit`；`Tiling`（`contents_scale` = 裝置比例、`tile_rect` 沒有邊框）；`prepare_tiles` 的 interest rect。
  - `input_handler.rs`：`scroll_hit_test` 之後 `wheel_scroll_delta(delta)` 直接交給 `scroll_from`，沒有換算到容器的空間。
  - `proxy_impl.rs`：`InputAttribution`、`frame_attribution` 的使用處。
- **protocol::viz**：`SharedQuadState { clip_rect, rounded_clip, opacity }`；`DrawQuad::rect` 在目標空間；`CompositorFrameSinkMsg::check`。
- **viz**：
  - `surface_aggregator.rs`：嵌入時 `moved = rect.offset(offset)`，`clip_rect`、`rounded_clip` 也只平移。
  - `wgpu_renderer.rs`：`SHADER`（頂點帶目標像素的位置、uv、顏色、圓角 clip；fragment 在目標像素算 `rounded_clip_coverage`）；四個角 `r.x, r.y, r.right(), r.bottom()` → `to_ndc`；`scissor(size, clip_rect)`；tile 用最近點取樣的 `bind_group`，canvas 用 `linear_bind_group`。
  - headless（`shell/src/headless.rs`）也用 `WgpuRenderer::offscreen`：只有這一個 renderer 要改。

## Chromium 的對照

- **矩陣**：`gfx::Transform` 是 4×4（`SkM44` 的 row-major），有 `IsIdentityOrTranslation`、`Preserves2dAxisAlignment`、`IsScaleOrTranslation` 這些快速判斷；cc 的 `TransformNode::local`、`to_parent`，`TransformTree::ToScreen`、`ToTarget`；`TransformTree::UpdateSnapping` 只在 2D 平移時對齊像素。
- **quad**：`SharedQuadState::quad_to_target_transform`（content 空間到 render pass 的目標空間）、`quad_layer_rect`、`visible_quad_layer_rect`、`clip_rect`（目標空間，`std::optional`）、`mask_filter_info`（fast rounded corner，目標空間：cc 只在矩陣保持軸對齊時用它，否則要 render surface，`RenderSurfaceReason::kRoundedCorner`）。`DrawQuad::rect`、`visible_rect` 在 content 空間：`visible_rect` 是保守的剔除（被蓋住、在可見範圍外的部分不畫），不負責精確的裁切；精確的裁切只有目標空間的 `clip_rect`。
- **clip 和 render surface**：Blink 的 `PropertyTreeManager::SyntheticEffectType` 的註解是「Cc requires that a rectangular clip is 2d-axis-aligned with the render surface to correctly apply the clip」：矩形 clip 的空間和目前的 render surface 不互相保持軸對齊（`TransformsMayBe2dAxisMisaligned`），就加一個 synthetic effect，`render_surface_reason = kClipAxisAlignment`，render surface 的空間和 clip 軸對齊；這個理由不是 conditional 的（`IsConditionalRenderSurfaceReason` 只有 `kBlendModeDstIn`、`kOpacity`、`kOpacityAnimation`，只管一個 layer 時才拿掉），所以轉過的捲動容器在 Chromium 一定有 render surface。圓角（`ShaderBasedRRect`）在要 `kSyntheticFor2dAxisAlignment` 時不用 shader 的圓角，改用 render surface 和遮罩（`kRoundedCorner`）。
- **render surface 的理由**（`render_surface_reasons.h`）：`kClipAxisAlignment`（clip 的空間和目標空間不互相軸對齊）、`kRoundedCorner`、`kOpacity`、`kFilter`、`kBlendMode`、`kClipPath`……，都是 `G2` 的範圍。
- **raster 的比例**：`LayerImpl::GetIdealContentsScale`：`ScreenSpaceTransform()`（已經含裝置比例）的 `TryComputeTransform2dScaleComponents`，x、y 兩個分量（`gfx::Vector2dF`；有透視、算不出來時才退回 `ComputeApproximateMaxScale` 的一維），`GetPreferredRasterScale` 讓大的最多是小的 5 倍（`kMaxScaleRatio`）。`PictureLayerImpl::UpdateIdealScales` 再夾在 `MinimumContentsScale`（1 ÷ 錄下的範圍較短的邊）和 `kMaxIdealContentsScale`（10000，註解說比例通常不超過 5）之間；`MaximumContentsScale` 讓「大小 × 比例」不超過 `int` 的範圍（只有 backdrop filter 的 mask 照最大的 texture）。`ShouldAdjustRasterScale`：裝置比例、page scale 變了就換；compositor 的動畫中保留最大的動畫比例（`MaximumAnimationToScreenScale`），理想的比例超過它的 1.5 倍（`kRatioToAdjustRasterScaleForTransformAnimation`）才換；`will-change: transform` 在不小於 `kMinScaleRatioForWillChangeTransform`（0.25）時不換；pinch 時用 `kMaxScaleRatioDuringPinch` 的倍數、接近已有的 tiling（`kSnapToExistingTilingRatio`）就用它；其他情況理想的比例變了就換。`PictureLayerTilingSet` 同時留幾個比例。
- **tile 的邊框和取樣**：`PictureLayerTiling` 的 `TilingData tiling_data_{gfx::Size(), gfx::Rect(), kBorderTexels}`，`kBorderTexels = 1`：每個 picture layer 的相鄰的 tile 重疊一圈，雙線性取樣不出縫。SkiaRenderer 的 `GetSampling`：預設雙線性，quad 的 `nearest_neighbor`（`image-rendering: pixelated` 這類）才最近點；Skia（Ganesh）的 `TextureOp::Make` 用 `FilterAndMipmapHaveNoEffect` 在 quad 軸對齊、來源和目標一樣大、第 0 個角在整數像素上時把雙線性降成最近點。
- **反鋸齒**：`SkiaRenderer::CalculateDrawQuadParams` 的 `aa_flags` 由 `GetRectilinearEdgeFlags` 決定：quad 的邊和 `SharedQuadState::quad_layer_rect` 的邊重合（`DrawQuad::IsLeftEdge` 這類，比的是 `rect`）、而且沒被 `visible_rect` 裁到時才開那個邊（註解：「turn on AA for edges that represent the outside of the layer, and that aren't clipped by the visible rect」），tile 之間的邊不開；BSP 切開的 quad 再用 `GetClippedEdgeFlags` 關掉內部的邊。覆蓋率交給 Skia 的 per-edge AA quad（要反鋸齒的邊往外推半個像素）；GLRenderer 時代是 `SetupQuadForClippingAndAntialiasing` 把 quad 往外長、在 shader 裡算到邊的距離。
- **捲動**：`InputHandler::ScrollSingleNode`：直接操作畫面的（觸控）用 `ScrollNodeWithViewportSpaceDelta`，把 viewport 空間的位移用 screen space transform 的逆對應到容器的 local 空間，讓內容跟著手指；其他的（滾輪，註解是「represent a fixed amount of scrolling so we can just apply them directly」）用 `ScrollNodeWithLocalDelta`，直接用 local 的位移。
- **hit test**：`LayerTreeImpl::FindLayerThatIsHitByPoint`、`PointHitsLayer` 把點用 screen space transform 的逆對應到 layer 的空間。

## 選項的比較

### 不軸對齊的 clip

已決定的事項第 2 條比較過的選項（K1 是嚴格照 Chromium，K1+ 是選的）：

| | K1+（選的） | K1（嚴格照 Chromium） | K2（shader 在 quad 空間裁） | K3（stencil） |
| --- | --- | --- | --- | --- |
| 縮放的捲動容器（可以有圓角） | layer | layer | layer | layer |
| 轉過的捲動容器（沒有圓角） | layer（compositor 裁 quad） | 不是 layer（Chromium 用 render surface） | layer | layer（邊緣沒有 AA） |
| 轉過、有圓角的捲動容器 | 不是 layer（等 `G2`） | 不是 layer | layer | layer（邊緣沒有 AA） |
| 沒轉的容器（可以有圓角）裡轉過的 canvas | layer（scissor、目標空間的圓角） | layer | layer | layer |
| 轉過的 `overflow: hidden` 裡同方向的 canvas | layer（compositor 裁 quad） | 不是 layer | layer | layer |
| 轉過的容器裡又轉另一個角度的 canvas | 不是 layer | 不是 layer | 不是 layer（一個 quad 只帶一份 clip） | layer |
| 每個頂點多的資料 | 無 | 無 | quad 空間的座標和 clip（約 12 個 float） | 無（多畫 clip 的形狀） |
| Viz 多的 GPU 資源 | 無 | 無 | 無 | stencil attachment（4K 約 32 MB） |
| 和 `G2` 的關係 | 裁 quad 留著當快速路徑或拿掉，Viz 不依賴 | `G2` 補上其他情況 | `G2` 之後 Viz 裡兩條路並存 | `G2` 之後兩條路並存 |

### 反鋸齒

已決定的事項第 3 條的做法的細節：

- 開哪幾個邊：compositor 產生 tile 的 quad 時填 `quad_layer_rect`（layer 的範圍 ∩ 第 2 種 clip，在 quad 的空間），Viz 比 quad 的 `rect` 和它（cc 的 `kAAEpsilon` 是 1/1024）。
- 頂點：CPU 把四個角對應到目標像素，要反鋸齒的邊沿著它的法向往外推 0.5 像素（外推出去的 texture 座標用 clamp 的取樣，覆蓋率把它淡掉）；每個頂點帶到四個邊的有號距離（vec4），沒開的邊給一個大的數。
- 覆蓋率：`min(clamp(d + 0.5, 0, 1))`，和 `rounded_clip` 的覆蓋率相乘。
- 不開的情況：只有平移又對齊像素的 quad（四個邊都在像素的邊上，開了結果也一樣，省掉多畫的半個像素）。

### raster 的比例

已決定的事項第 4 條的細節：

- 二維的比例：`Tiling` 的 `contents_scale` 和 `raster` 的參數（`raster/src/lib.rs` 的 `contents_scale`、`vello_backend.rs` 的 scale）改成 x、y 兩個；tile 的格子照 content 空間（照舊是正方形的 tile），layer 的空間到 content 空間是 `scale(sx, sy)`；`quad_to_target_transform` 乘上它的逆。
- 只有平移的 layer：兩個分量都等於裝置比例，和現在一樣。
- 記憶體：可見範圍對應回 layer 的空間取外接矩形，轉 45 度時最多是螢幕面積的 2 倍；interest rect 照舊從它長大。
- 每個 frame 都在變的比例（已決定的事項第 9 條）：`bench.py raster` 沒有動畫中縮放的情境，第 2b 段用臨時的 compositor 測試數 main thread 的 `scale()` 動畫套在成為 layer 的捲動容器上時每個 frame raster 的 tile 數，和它不成為 layer 時比（內容只有單色和點，時間沒有意義）。

## 參考資料

- Chromium：`cc/trees/property_tree.h`、`cc/trees/draw_property_utils.cc`、`cc/layers/picture_layer_impl.cc`、`cc/tiles/tiling_data.cc`、`cc/trees/render_surface_reasons.h`、`components/viz/common/quads/shared_quad_state.h`、`components/viz/service/display/skia_renderer.cc`、`cc/input/input_handler.cc`、`cc/trees/layer_tree_impl.cc`。
- RFC 0134 的實驗 6（`../0134-oopif-prototype/`）：`scale`、`rotate`、`opacity`、`filter`、`clip-path`、兩層的 `border-radius` 底下 OOPIF 不能成為 layer 的實測。

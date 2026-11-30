# RFC 0144 的細節

這份整理 `F2`（OOPIF 正式畫面嵌合與測試多 sink 底座）的現況逐檔盤點、`G1`/`G2`/`F1` 與 RFC 0134 原型的缺口對照、實作須避開的底層陷阱，以及與平行進行中 [RFC 0143](../0143-finish-load-without-frame/README.md) 的衝突矩陣（基準：`main` `6edff107`，2026-11-30）。

---

## 1. 現況盤點與 RFC 0134 缺口對照

| 原 RFC 0134 缺口 | 現況（`R1` + `G1` + `G2` + `F1` 之後） | `F2`（本份）須完成 |
| --- | --- | --- |
| **任意 2D 矩陣（原 G3）** | 已由 [RFC 0137](../0137-layer-transforms/README.md) 完成（`TransformNode`、`SharedQuadState::quad_to_target_transform`、`WgpuRenderer` 反鋸齒與雙線性） | 直接沿用 |
| **多 `CompositorRenderPass` 與 CSS 效果（原 G4）** | 已由 [RFC 0138](../0138-render-surfaces/README.md) 完成（`EffectTree`、`CompositorRenderPassDrawQuad`、`SurfaceAggregator::merges` 與 `surface_pass`，已解父子雙層 `border-radius`、旋轉、群組透明、filter、`clip-path`） | `paint` 端納入 `RemoteFrame` 到 `replaced` / `handed_effects` / `on_bearers = false`；補齊 `SurfaceAggregator` 兩處邊界（第 2 節） |
| **多 local root 與跨行程 `FrameTree` / 崩潰隔離** | 已由 [RFC 0136](../0136-multi-local-root-foundation/README.md) 與 [RFC 0142](../0142-oopif-frame-tree/README.md) 完成（每 OOPIF 獨立 `LocalRootWidget` + `FrameSinkId`、`is_main_frame`、`RemoteFrame { token, crashed }`、`ChildFrameCrashed`） | 接上視覺同步與繪圖 |
| **嵌入安全（原 G1）** | `ChannelHost` 寫死 `check(false)`；`LocalSurfaceId` 無 `embed_token`；`VizMsg`/`Display` 無 hierarchy 表；in-process 繞過 `ChannelHost` | 128-bit `EmbedToken` 進 `LocalSurfaceId`；Browser IO thread + Viz 雙層 `FrameSinkHierarchy` 與 token 檢查 |
| **`Layer::Surface` 入 `PropertyTrees`（原 G2）** | `SurfaceLayer` 仍獨立於 `enum Layer`；`paint` 無 `DisplayItemKind::RemoteFrame` | `DisplayItemKind::RemoteFrame` → `PendingLayer` → `Layer::Surface` / `LayerImpl::Surface` |
| **子視口／透明／節流／sad frame／fallback／多 sink（原 G6）** | 子 `CreateLocalRoot` 用預設 `800×600`；三處硬寫白底不透明；無 `viewport_intersection`；`ChildFrameCrashed` 無 UI；`headless.rs` 未對子 sink 呼 `add_frame_sink`；`first_frame` 只認主 sink | 全數於本份補齊 |
| **Resize 多版本與 deadline（原 G5）** | 未做 | 依 RFC 0135 決策 6 延後至 `G3` |

---

## 2. 逐層實作細節與已識別陷阱

### 2.1 `crates/protocol/src/viz.rs` 與 `crates/viz/`

1. **`LocalSurfaceId` 與 `EmbedToken`**：
   - 現況：`LocalSurfaceId { parent_sequence_number: u32, child_sequence_number: u32 }` 直接 `#[derive(PartialOrd, Ord)]`。
   - 升級：新增 `#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)] pub struct EmbedToken(pub [u8; 16]);`，放入 `LocalSurfaceId { parent_sequence_number, child_sequence_number, embed_token }`。
   - **比較陷阱**：移除 `PartialOrd, Ord` 的直接 derive，改提供 `is_newer_or_equal_within_same_token`（或 `SurfaceManager::submit` 在 `embed_token` 相同時比較 `(parent_sequence_number, child_sequence_number)`，若 `embed_token` 不同則視為新一輪 allocation 允許取代舊幀）。
2. **`FrameSinkHierarchy` 與 `embed_token` 驗證**：
   - `VizMsg` 新增 `RegisterFrameSinkHierarchy { parent: FrameSinkId, child: FrameSinkId }` 與 `UnregisterFrameSinkHierarchy { parent: FrameSinkId, child: FrameSinkId }`（`InvalidateFrameSinkId(sink)` 時自動清理所有以 `sink` 為 parent 或 child 的邊，避免殘留）。
   - `SurfaceAggregator::copy_pass` 遇到 `Material::Surface { surface_id, fallback, default_background_color }` 時：
     - **對所有 embedder 零例外（決策 1a-i）**，先檢查 `hierarchy` 是否授權 `(embedder_sink, surface_id.frame_sink_id)`；若未授權則跳過 primary（不展開子 surface）。`BrowserView` 嵌分頁亦須配發 `EmbedToken` 並送 `RegisterFrameSinkHierarchy(BROWSER_FRAME_SINK, tab_sink)`，確保 headless 模式下本身就是 `root_frame_sink` 的主頁→OOPIF 同樣在 Viz 層受檢。
     - 查 `manager.latest(surface_id.frame_sink_id)` 時核對 `surface.local_surface_id.embed_token == surface_id.local_surface_id.embed_token`。
     - `fallback` 亦走同樣的 hierarchy + token 檢查（主頁跨行程切換完整驗證此路徑）。
3. **`SurfaceAggregator` 三個既有邊界修正**（`crates/viz/src/surface_aggregator.rs`）：
   - **`quad.rect` 原點問題**（L442–443、L583）：`child_embedding.to_target` 套用 `Transform::translate(quad.rect.x, quad.rect.y)` 且 `surface_pass` 的 `output_rect = (0, 0, rect.width, rect.height)`。若父端 `clips.in_layer` 裁掉 `quad.rect` 左緣或上緣（`x > 0` 或 `y > 0`），子 surface 畫面會整塊往右下偏移而非被裁切。解法：`paint::layerize` 對 `RemoteFrame` 設 `on_bearers = false`（遇非軸對齊 clip 合成 `AxisAlignment` pass），同時在 `compositor::draw_layer` 針對 `LayerImpl::Surface` 不以 `in_layer` 改寫 `quad.rect` 原點（改由 `SharedQuadState::clip_rect` 裁切）。
   - **`surface_pass` 快取鍵**（L582）：現為 `(child_sink, child_root.id)`；若同一個 surface 以不同目標 rect 被嵌入兩次會誤用第一個尺寸，改帶入尺寸（或 `quad.rect` 整數化大小）。
   - **透明子頁背景 quad**（L499–504、L608–612）：當子 `root_background_color.a == 0` 時略過多餘的全透明 `SolidColor` quad。

### 2.2 `crates/paint/` 與 `crates/compositor/`

1. **`crates/paint/src/lib.rs`**：
   - `DisplayItemKind` 新增 `RemoteFrame`；`Painter::push_item`（L1899）改為 `let alone = matches!(item.kind, DisplayItemKind::Canvas | DisplayItemKind::RemoteFrame);`。
   - `PrePaint::walk`（L1327）：`replaced` 條件納入「屬於 remote `<iframe>` 的元素」，確保 `NodeRole::InnerClip`（`border-radius`）與 `replaced_clip` 正確套用到 `properties.contents.clip`。
   - `Painter::contents`（L2728）：查詢該 `<iframe>` 是否在傳入的 `RemoteFrames`（`NodeIdHashMap<RemoteFramePaint>`，包含 `Live { token, surface_id }` 與 `Crashed`）：
     - `Live`：以 `snap(content, dsf)` 為 `visual_rect` 推入 `DisplayItemKind::RemoteFrame`（記錄 `token`／`surface_id`）；
     - `Crashed`：直接以 `PaintOp` 繪製淺灰底 `Color::rgb(248, 249, 250)` 與居中精簡哭臉（若 content box 寬或高小於最小圖示門檻則僅畫灰底），受 `properties.contents` 完整裁切。
   - `PaintController` 快取：遠端 `<iframe>` 亦標記不重用 line-phase 快取（或於 live↔crashed / Local↔Remote 切換時強制 `invalidate` 該 `<iframe>` 節點）。
2. **`crates/paint/src/layerize.rs`**：
   - `PendingLayer` 新增 `remote_frame: Option<RemoteFrameLayer>`（帶 `RemoteFrameToken`、`SurfaceId` 與 `RectF`）。
   - `layerize_with`（L257）比照 `Canvas` 在 `RemoteFrame` chunk 前後強制切層，且因 `can_be_layer` 僅檢查 `to_root.is_invertible()`，旋轉／縮放／opacity／filter／clip-path／雙層圓角皆正常成層。
   - `handed_effects`（L369）：改為 `layer.canvas.is_some() || layer.remote_frame.is_some()`，保證包住 OOPIF 的任何 `opacity`/`filter` 交由 compositor 建 render surface。
   - `layer_effects`（L649）：當 `layer.remote_frame.is_some()` 時不採 `on_bearers` 捷徑，遇非軸對齊 clip 一律合成 `CompositedEffect::AxisAlignment`。
3. **`crates/compositor/` 與 `crates/shell/src/browser_view.rs`（決策 2B）**：
   - `enum Layer`（`layer.rs:72`）新增單一乾淨的 `Surface(SurfaceLayer)`（欄位：`id`、`bounds`、`surface_id`、`fallback_surface_id`、`background_color`、`properties: LayerProperties`，與 `PictureLayer`/`TextureLayer` 對齊）；`enum LayerImpl`（`layer_tree_host_impl.rs:414`）對應新增 `Surface(SurfaceLayerImpl)`。
   - 徹底刪除 `LayerTreeHost::surface_layers`、`set_surface_layers`、`LayerProperties::over_surfaces`、`PassQuads::over` 與 `draw_layers` 的獨立迴圈；`BrowserView::update()`（`crates/shell/src/browser_view.rs:2021-2160`）快取 `self.surfaces_drawn`，將活著的分頁當成 `Layer::Surface(SurfaceLayer)`（搭配圓角 `ClipNode`）排在一般 chrome `PictureLayer` 與浮動側邊欄／popup `PictureLayer` 之間（`self.chrome_layers` 既有的 `Arc<DisplayItemList>` 維持零重畫）。
   - `draw_layer`（`layer_tree_host_impl.rs:2264`）為 `LayerImpl::Surface` 產出 `DrawQuad`（`Material::Surface { surface_id, fallback, default_background_color }`），帶入 `PropertyTrees` 算出的完整 `SharedQuadState`（`quad_to_target_transform`、`quad_layer_rect`、`clip_rect`、`rounded_clip`、`opacity`）。
   - 同步更新 `commit`、`damage_of_commit`、`did_lose_layer_tree_frame_sink`、`prepare_tiles`；並在 `LayerTreeHost` / `LayerTreeHostImpl` 加上 `viewport_intersection: Option<RectF>`，讓子 local root 的 `prepare_tiles()` 以 `viewport_intersection`（向外擴展 256 CSS px 預畫 margin）取代整張 `viewport_size` 作為可見／interest 範圍。

### 2.3 `crates/dom_api/`、`crates/dom_js/`、`crates/renderer/` 與 `crates/browser/`

1. **`RemoteFrame` 視覺狀態（`dom_api` / `dom_js`）**：
   - `RemoteFrame`（`crates/dom_js/src/frames.rs:133`）擴充 `surface_id: Option<SurfaceId>`（收到 `ChildFrameCrashed` 時清空為 `None` 並設 `crashed = true`）。
   - `ScriptEngine` 新增 `set_remote_frame_surface(remote, surface_id)` 與 `remote_frames_of_local_root(root) -> Vec<RemoteFramePaintInfo>`（供 `FrameView` 排版後計算幾何與 `paint` 查詢）。
2. **父端幾何回報與嵌套 `viewport_intersection`（`crates/renderer/`，決策 3b-i）**：
   - `FrameView::update_style_and_layout` 完成後，對所有 attached `RemoteFrame` 以既有 `box_tree.fragment_of` + `content_box_size` 取得 CSS 尺寸與在父 local root 座標系中的 content box rect；再與父的可見 viewport rect（若父本身亦是 subframe，再與父收到的 `viewport_intersection` 取交集，經 `PrePaint` 變換換算至子局部座標）得出 `viewport_intersection: RectF`。
   - `size`／`visible`／進出視口邊界變化時立刻透過 `RendererHostMsg::SynchronizeChildVisualProperties` 上報給 Browser；純捲動導致的 `viewport_intersection` 位移僅於相對 `last_sent` 偏移超過半個預畫 margin（128 CSS px）時才送。
3. **子端透明根層與離屏節流（`crates/renderer/`，決策 3a-i）**：
   - 依 F1 已有的 `LocalRootWidget::is_main_frame`：在 `compositing.rs:183`、`documents.rs:303`、`documents.rs:2304` 三處，對 `!is_main_frame` 改設 `contents_opaque: false` 與 `Color::TRANSPARENT`。
   - 收到 `UpdateVisualProperties`（帶 `viewport_intersection: Option<RectF>` 與 `throttled: bool`；尚未收到前預設 `None` 不誤節流）時：更新 `LayerTreeHost` 的 `viewport_intersection`；若 `throttled` 變更，透過 `ProxyMain` 切換 `ProxyImpl` 是否向 Viz 請求 `BeginFrame`（畫面外停 `BeginFrame` 與 rAF，一般 DOM task／timer／網路載入照常；滾入視口即刻喚醒補畫）。
   - 若僅收到 `SetRemoteFrameSurface`（未改 layout），父端可直接原地更新 `Layer::Surface` 的 `surface_id` 並觸發 compositor commit（比照 `swap_canvas_textures`），不需重跑 style/layout/paint。
4. **Browser 端授權表、轉送與主頁／子 Frame 換行程清理（`crates/browser/`，決策 1b-i 與 4a-iii）**：
   - `render_process_host.rs`：`ViewSinks` 升級為 `Arc<Mutex<SinkAuth>>`，記錄本 renderer 擁有的 local root sinks，以及每個父 sink 的「現行授權表 `active: HashMap<FrameSinkId, EmbedToken>`」與「剛撤銷在途表 `revoked: HashSet<(FrameSinkId, EmbedToken)>`」；`check_frame_sink` 呼叫 `to_sink.msg.check(true)` 後，遍歷所有 `CompositorRenderPass` 的 `Material::Surface` 逐一核對：
     - 不在 `active` 也不在 `revoked`（從未授權或偽造 token）→ 回報 `BadMessageReason::FrameSink(InvalidFrameSinkMsg::EmbedsSurface)` 立刻終結父行程；
     - 在 `revoked` → 放行進 Viz 不誤殺（由 Viz 依即時 `hierarchy` 靜默略過）；當該 `parent_sink` 交出不再引用它的幀（或 `parent_sink` 結束）即自 `revoked` 清除，避免長期分頁記憶體累積。
   - `frame_tree.rs` / `web_contents.rs`：
     - 主頁跨行程換行程仍保留 `fallback_sink: Option<(FrameSinkId, EmbedToken)>`，由 `BrowserView` 帶入 `Layer::Surface::fallback_surface_id` 並註冊其 hierarchy，於新主頁 `ContentsEvent::FirstFrame` 到達或下一次換行程時撤銷 hierarchy 與作廢舊 sink。
     - 每個跨行程子節點記錄其 `visual_properties: VisualProperties`（由 Browser 分配 128-bit `EmbedToken` 並隨 `(size, dsf)` 遞增 `parent_sequence_number`）；建立子 local root 與升格時送 `VizMsg::RegisterFrameSinkHierarchy { parent, child }`、更新父 `SinkAuth`、對父送 `RendererMsg::SetRemoteFrameSurface`；跨行程子 frame（`Remote → Remote`）依決策 4a-iii 即時撤銷舊子 hierarchy 與作廢舊 sink（不留跨站舊畫面作 fallback）。
     - 子行程崩潰（`renderer_gone_for`）：立即撤銷其 hierarchy 與父 `SinkAuth` 授權（移入 `revoked` 防競態），通知父 `ChildFrameCrashed`。

---

## 3. 與平行開發中 RFC 0143 的檔案交集與避衝突策略

另一台裝置正平行實作 [RFC 0143](../0143-finish-load-without-frame/README.md)（`DidFinishLoad` 不綁畫面、`VisualStateReady` 帶 `frame_token`、`headless.rs` 改以 visual state 讀回）。兩份 RFC 的檔案交集如下：

| 層／檔案 | RFC 0143 改動 | RFC 0144（`F2`）改動 | 衝突評估與排程 |
| --- | --- | --- | --- |
| `crates/protocol/src/viz.rs`、`crates/viz/`、`crates/paint/`、`crates/compositor/`、`crates/shell/src/browser_view.rs` | 無（僅改 `shell/tests/it/browser_view.rs` 測試斷言） | 第 1 段全部改動 | **零衝突**（排第 1 段） |
| `crates/dom_api/`、`crates/dom_js/`、`crates/browser/` | `browser/src/web_contents.rs` 不變（只改部分測試斷言） | 第 2 段全部改動 | **近乎零衝突**（排第 2 段） |
| `crates/protocol/src/renderer.rs` | 修改 `DidFinishLoad`、`ReftestWaitEnded`、`VisualStateReady` | 新增 `SynchronizeChildVisualProperties`、`SetRemoteFrameSurface`、擴充 `VisualProperties` | **極低衝突**（不同 variant） |
| `crates/renderer/src/render_thread/documents.rs` | `update_document_rendering`（L3055–3078）、`tell_hidden_load`（L3199） | `update_lifecycle_and_layers`（L257–312）、`commit_empty_frame`（L2304）、`compute_intersections`（L4741+） | **行段完全錯開**（排第 2 段） |
| `crates/shell/src/headless.rs`、`automation_session.rs` | 重構 `drive()` 等 `VisualStateReady`、`DidFinishLoad` 處理 | 第 3 段（決策 6 待 0143 合併後對照實碼決定） | **高交集**（刻意排第 3 段，待 0143 合併後再拍板） |
| `crates/driver/`、`scripts/bench/raster/raster.py` | 調整 `wait_for_load` | 不動 | **零衝突** |

---

## 4. Chromium 原始碼對照（2026-11-30 對應關係）

| machopo（`F2`） | Chromium / Blink / Viz 對應 |
| --- | --- |
| `protocol::viz::EmbedToken` + `LocalSurfaceId` | `viz::LocalSurfaceId`（`components/viz/common/surfaces/local_surface_id.h`） |
| `VizMsg::{Register,Unregister}FrameSinkHierarchy` | `HostFrameSinkManager::RegisterFrameSinkHierarchy` / `FrameSinkManagerImpl` |
| `ChannelHost` `SinkAuth` + `SurfaceAggregator` 檢查 | Mojo `CompositorFrameSink` + `SurfaceAggregator::PrewalkTree` / `EmitSurfaceContent` |
| 單一 `Layer::Surface`（網頁 OOPIF + `BrowserView`） | 單一 `cc::SurfaceLayer`（`blink::RemoteFrameView::RecordForeignLayer` 與 `ui::Layer::SetShowSurface`） |
| `SynchronizeChildVisualProperties` + `viewport_intersection` | `blink::RemoteFrameView::PropagateFrameRects` → `content::CrossProcessFrameConnector::SynchronizeVisualProperties` → `RenderWidgetHostViewChildFrame` |
| 子 local root 透明根層（`!is_main_frame`） | `blink::WebFrameWidgetImpl` subframe 透明 `background_color` 與 `SetContentsOpaque(false)` |
| 離屏節流（空 `viewport_intersection` 停 `BeginFrame`） | `RenderWidgetHostViewChildFrame` / `LocalFrameView::UpdateRenderThrottlingStatus` |
| 跨行程子 frame 不留跨站舊畫面（主頁維持 `fallback_sink`） | `RenderWidgetHostViewChildFrame::TakeFallbackContentFrom`（no-op）vs `RenderWidgetHostViewAura/Mac` |
| 父端 Sad Frame 繪製 | `content::ChildFrameCompositingHelper::ChildFrameGone`（`SadPageBitmap`） |

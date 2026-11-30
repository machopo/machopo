# RFC 0144：OOPIF 正式畫面嵌合與測試多 sink 底座

- 開始日期：2026-11-30
- 完成日期：2026-12-01
- 狀態：✅ 已完成：2026-12-01
- 細節：`details.md`
- 進度與驗收：`progress.md`

[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖的 **`F2`**（接續已完成的 `G1` [RFC 0137](../0137-layer-transforms/README.md)、`G2` [RFC 0138](../0138-render-surfaces/README.md) 與 `F1` [RFC 0142](../0142-oopif-frame-tree/README.md)，以 `--site-per-process` 旗標保護、預設關閉）。

## 摘要

本份完成 `--site-per-process` 下的正式跨行程 OOPIF 畫面合成管線與多 sink 測試／自動化同步底座：在 `LocalSurfaceId` 加入 128-bit `EmbedToken` 並建立 Browser IO thread（`SinkAuth`）與 Viz（`SurfaceAggregator`）零例外雙層 `FrameSinkHierarchy` 嵌入授權（全 embedder 統一，含 `BrowserView`）；在 `paint` 與 `compositor` 收斂為單一 `Layer::Surface(SurfaceLayer)` 參與 `PropertyTrees` 與 paint order（同步將 `BrowserView` 遷入並刪除 `surface_layers`／`over_surfaces` 特例），直接承接 `G1`/`G2` 的任意 2D 矩陣與多 `CompositorRenderPass` 能力；打通父端幾何／`viewport_intersection` 回報、子端透明根層、tile 裁切與離屏 `BeginFrame` 節流、跨行程子 frame 不留跨站舊畫面 fallback、以及父端 sad frame 繪製；最後對齊 [RFC 0143](../0143-finish-load-without-frame/README.md) 完成 Viz `BeginFrameObserver::on_frame_token` 回報 `ContentsEvent::FrameTokenChanged`、`WebContents` 多 local root 收斂波次視覺同步、`headless` 多 sink 支援與 `SystemInfo.getProcessInfo` 涵蓋所有活著的 renderer PID。

## 動機

`F1` 已在 `--site-per-process` 下將跨網站 `<iframe>` 拆至獨立的 renderer 行程並建立 `RemoteFrame` 骨架，`G1`/`G2` 也已讓 `compositor` 與 `viz` 支援任意 2D 矩陣與多 `CompositorRenderPass`。在此基礎上，`F2` 補齊跨行程畫面嵌合原本缺少的 6 個關鍵環節：

1. **嵌入安全邊界**：原本 Browser IO thread 寫死 `to_sink.msg.check(false)` 拒絕任何 renderer 嵌入 surface，`LocalSurfaceId` 沒有 128-bit `EmbedToken`，`VizMsg` 與 `viz::Display` 亦無 `FrameSinkHierarchy` 授權表。
2. **單一 `Layer::Surface` 進入 `PropertyTrees`**：原本的 `SurfaceLayer` 獨立於 `enum Layer` 之外（僅供 `BrowserView` 使用，配 `over_surfaces` 特例），不參與捲動與 paint order；`paint` 亦尚未為 remote `<iframe>` 產出獨立 `RemoteFrame` chunk、保留 `replaced` `InnerClip`、納入 `handed_effects` 或避開 `in_layer` 偏移。
3. **子幾何、透明根層與離屏節流**：跨行程子 local root 原本固定 800×600 @ 1.0x 與不透明白底，亦無 `viewport_intersection` tile 裁切或畫面外 `BeginFrame` 節流。
4. **跨行程子 frame fallback 邊界**：對齊 Chromium 確認僅主頁跨行程保留 Viz `fallback_sink`（升級為帶 128-bit `EmbedToken` 的 `SurfaceId`），跨行程子 frame 不留跨站舊畫面。
5. **子行程崩潰 Sad Frame**：父端 `paint` 依 `crashed` 狀態繪製局部灰底＋哭臉圖示，避免只留空白框。
6. **多 Sink 測試與自動化同步**：原本 `headless.rs` 未替非 root sink 呼叫 `display.add_frame_sink(sink)`，且 `request_visual_state` 與 `SystemInfo.getProcessInfo` 只看主框架，無法穩定取得完整 OOPIF 合成像素與子行程 PID。

本份仍在 `--site-per-process` 旗標保護下（尚未切換為預設），不移除 `docs/limitations.md` 中預設模式的已知限制；相關架構現況已同步更新至 `docs/architecture.md` 與對應 crate 的 `README.md`，驗收細節與測試數字見 `progress.md`。

**不在範圍內**

- **跨行程 hit test、滑鼠／滾輪分派、捲動鏈結、游標、focus 與鍵盤輸入**：屬於後續 `I1` 與 `I2`。
- **跨行程 script、`RemoteDOMWindow`、`postMessage`、`MessagePort`、跨行程 `load` / `<iframe onload>` 接力**：屬於平行軌道 `S1`。
- **Resize 同步多版本 `SurfaceRange`、4 幀 `SurfaceDependencyTracker` deadline 與 `ParentLocalSurfaceIdAllocator`**：依 RFC 0135 決策 6 與本份決策 3 延後至 `G3`。
- **DevTools 多 target、WebDriver 切 frame 與將 `--site-per-process` 切換為預設**：屬於收官 `T1`。

## 設計概要與架構

### 1. 嵌入安全邊界（`EmbedToken` + 雙層零例外 `FrameSinkHierarchy`）

- **`protocol::viz`**：`LocalSurfaceId` 包含 `(parent_sequence_number, child_sequence_number, embed_token: EmbedToken([u8; 16]))`，移除直接 `derive(Ord)` 改為同 token 才以 `is_older_than` 比較序號、跨 token 視為換代；新增 `CompositorFrame::embedded_surfaces()` 與 `VizMsg::{Register,Unregister}FrameSinkHierarchy`。
- **Browser IO thread（`SinkAuth`）**：`ViewSinks` 升級為 `Arc<Mutex<SinkAuth>>`，為每個 `parent_sink` 維護 `active`（授權的 `child_sink -> EmbedToken`）與 `revoked`（剛撤銷的 `(child_sink, EmbedToken)`）。收到 `SubmitCompositorFrame` 時驗證 `check(true)` 並檢查每筆嵌入 surface：未授權或 token 不符立刻以 `BadMessageReason::FrameSink(InvalidFrameSinkMsg::EmbedsSurface)` 終結父行程；曾授權但剛撤銷的在途引用放行過 IO thread（避免非同步拆下／切換／崩潰誤殺無辜父行程），交由 Viz 依即時 hierarchy 靜默略過，待父端送出不再引用它的乾淨幀後即清除撤銷紀錄。
- **Viz 端零例外核對**：`SurfaceManager` 維護 `FrameSinkHierarchy`（`remove` 同步清除雙向邊），`SurfaceAggregator` 對**所有** embedder（含 `BrowserView` 與 headless root）零例外一律核對 hierarchy 與 `embed_token`，確保 multi-process 與 in-process 路徑受同一套不變式保護。

### 2. 單一 `Layer::Surface` 進入 `PropertyTrees` 與 `BrowserView` 遷移

- **`paint`**：透過 `BackgroundImages::remote_frame` 查詢 `RemoteFramePaint::{Live, Crashed}`（`paint` 零依賴 `protocol`）。活著時產出獨立 `PaintChunk` 的 `DisplayItemKind::RemoteFrame`，沿用 `replaced` 圓角 `InnerClip`、納入 `handed_effects`，並在 `layer_effects` 設 `layer_can_bear = false`（非軸對齊裁切一律走 `AxisAlignment` render surface，避免 `clips.in_layer` 裁切偏移子 surface 原點）。
- **`compositor`**：將 `SurfaceLayer` 收斂為 `enum Layer::Surface(SurfaceLayer)` / `LayerImpl::Surface` 進入 `PropertyTrees` 與 paint order，同步刪除舊的 `LayerTreeHost::surface_layers`、`set_surface_layers`、`LayerProperties::over_surfaces`、`PassQuads::over` 與 `draw_layers` 特例迴圈；`draw_layer` 不對 `Surface` 套用 `in_layer` 裁切；`damage_of_commit` 追蹤 surface 變更。
- **`viz::SurfaceAggregator`**：`PassKey::Surface` 區分不同嵌入尺寸，略過全透明背景的無效 solid-color quad，直接承接 `G1`/`G2` 的縮放、旋轉、`opacity`、`filter`、`clip-path` 與雙層 `border-radius`。
- **`shell::BrowserView`**：活著的分頁改以統一 `Layer::Surface`（搭配圓角 `ClipNode`）排入一般 chrome 與浮動側邊欄／popup 之間，並透過 `sync_surface_hierarchy` 維護主與 fallback 的 Viz `FrameSinkHierarchy`。

### 3. 子幾何同步、透明根層、`viewport_intersection` 與離屏節流

- **Browser 權威推進**：`WebContents` 於 `prepare_subframe_commit` 配發隨機 `EmbedToken`，並於 `finish_speculative_promotion` 嚴格依序執行 `grant_embed` → `RegisterFrameSinkHierarchy` → `SetRemoteFrameSurface`；僅在 `(viewport_size, dsf)` 變化時遞增 `parent_sequence_number` 並回推父 `SetRemoteFrameSurface`，純 `viewport_intersection` 變化只單向推給子端。
- **父端計算與防抖**：`paint::remote_frame_geometries` 透過 `Mapper` 計算每個 remote `<iframe>` 的 content-box 尺寸、多層裁切交集（含嵌套 `parent_viewport_intersection` 遞迴交集）與可見性；`RenderThread` 在 `size`／`visible`／進出視口邊界變化時立即送 `SynchronizeChildVisualProperties`，純捲動偏移超過 128 CSS px（半個預畫 margin）才送；`FrameView::swap_remote_surfaces` 支援原地更新 `SurfaceId` 不觸發重繪。
- **子端透明根層與節流**：`!is_main_frame` 的子 local root 自動設為透明根層（`contents_opaque: false`、`Color::TRANSPARENT`）；`compositor::prepare_tiles` 以 `viewport_intersection` 外擴 256 CSS px 作為預畫 margin 裁切 tile；`throttled == true` 時暫停向 Viz 請求 `BeginFrame`（DOM timer 與網路載入照跑），滾入視口立刻恢復並同步向下傳遞嵌套節流狀態。
- **實作踩坑紀錄**：替未 resize 的 `0×0` 分頁先配發隨機 `EmbedToken` 後，`renderer::render_thread` 原本用 `!= LocalSurfaceId::default()` 判斷 placeholder 會誤套 `0×0` layout viewport；已改為明確檢查 `parent_sequence_number != 0 || child_sequence_number != 0`。

### 4. Paint Holding Fallback 與 Sad Frame

- **Paint holding 邊界**：同行程主頁維持 renderer 端 `paint_holding`；跨行程主頁沿用 Viz `fallback_sink`（升級為 `Option<SurfaceId>` 連同舊 `EmbedToken` 與 hierarchy 授權）；跨行程子 frame（`Remote → Remote`）照 Chromium `RenderWidgetHostViewChildFrame` 不留前一個跨站 origin 的舊畫面作 fallback，換行程／detach／crash 時即時撤銷並作廢舊 sink。
- **Sad Frame**：當 `RemoteFrame` 的 `crashed == true` 時不產出 `Layer::Surface`，由父端 `paint` 直接繪製 `DisplayItemKind::SadFrame`（淺灰底 `rgb(248, 249, 250)`＋content box ≥ 56×56 CSS px 時繪製居中哭臉向量圖示），自動繼承父端圓角與 CSS 效果，子重導覽或重整後恢復 live `Layer::Surface`。

### 5. Viz `FrameTokenChanged`、多 Root 視覺同步與 `headless`／自動化整合

- **Viz 回報 `frame_token`（對齊 Chromium `OnFrameTokenChanged` + `FrameTokenMessageQueue`）**：`BeginFrameObserver` 新增 `with_frame_token` / `on_frame_token(u64)`，由 `viz::thread`、`headless.rs` 與測試 Viz 迴圈於每次 `SubmitCompositorFrame` 後回報 `ContentsEvent::FrameTokenChanged(sink, token)`。
- **`WebContents` 收斂波次**：`WebContents::request_visual_state` 維護 `viz_frame_tokens` 與 `PendingVisualState`：首波送主 root（使用 `1 << 62` 起的內部 id 避免跨 `A → B → A` 共用行程碰撞）；每次波次結算需同時滿足 renderer 回報 `VisualStateReady { frame_token }` **且** Viz 確認 `viz_frame_tokens[sink] >= token`（或 `None`）；若期間觸發 `UpdateVisualProperties`、`SetRemoteFrameSurface` 或 `ChildFrameCrashed`，下一波並行同步所有尚未同步或 `dirty_roots` 中的活著未節流 local root（安全上限為樹深＋2；崩潰／detach／轉為節流自動移出等待清單），全數收斂後才對外送出一則 `ContentsEvent::VisualStateReady`。`BrowserView::on_contents_event` 折疊原始 renderer `VisualStateReady` 並交付 Viz 確認後的事件。
- **`headless.rs` 與 `AutomationSession`**：`headless.rs` 對非 root sink 呼叫 `display.add_frame_sink(sink)`、於 embedded 更新時驅動 `display.draw_and_swap()`、`site_per_process` 下於 `DidFinishLoad` 後過渡等待 `web_contents.has_pending_subframe_loads()`（待 `S1` 落地後可移除）並於輸入後補跑一輪多 root 視覺收斂；`SystemInfo.getProcessInfo` 改用 `WebContents::renderer_pids` 回報含跨行程子 frame 在內的所有活著 renderer PID（實作第 3 段時由多行程 `Page.captureScreenshot` 測試抓出原本只報主框架 PID 的 bug 並當場修補）。

## 缺點與已知邊界

- **過渡期雙軌分支延續至 `T1`**：`WebContents` 與 `headless` 在 `--site-per-process` 切換為預設前維持條件分支（同 RFC 0135 決策 4）。
- **動態 resize 仍有 ~1–2 幀透明 gutter**：因 `G3`（`SurfaceRange` + 4 幀 deadline + `ParentLocalSurfaceIdAllocator`）依 RFC 0135 決策 6 與本份決策 3 延後，拖拉縮放跨站 iframe 會在短暫 gutter 後收斂。
- **跨行程子 frame 換行程會短暫露出父背景**：依決策 4 對齊 Chromium `RenderWidgetHostViewChildFrame`，不保留前一個跨站 origin 的舊畫面作 fallback。

## 先例

- **Chromium / Blink / Viz**：`viz::LocalSurfaceId`（含 128-bit `embed_token`）、`HostFrameSinkManager::RegisterFrameSinkHierarchy`、`HostFrameSinkClient::OnFrameTokenChanged` + `FrameTokenMessageQueue`、單一 `cc::SurfaceLayer`（同時用於 `RemoteFrameView::RecordForeignLayer` 與 `ui::Layer::SetShowSurface`）、`CrossProcessFrameConnector::SynchronizeVisualProperties`、`ViewportIntersectionState` 與離屏節流、`RenderWidgetHostViewChildFrame::TakeFallbackContentFrom`（no-op）、`ChildFrameCompositingHelper::ChildFrameGone`（`SadPageBitmap`）、`SurfaceAggregator` fallback 與 `kClipAxisAlignment`。
- **machopo 內部**：[RFC 0134](../0134-oopif-prototype/README.md) 原型實測與 8 類實驗矩陣、[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖、[RFC 0137](../0137-layer-transforms/README.md) `G1`、[RFC 0138](../0138-render-surfaces/README.md) `G2`、[RFC 0142](../0142-oopif-frame-tree/README.md) `F1` 與 [RFC 0143](../0143-finish-load-without-frame/README.md)。

## 已決定的事項

2026-11-30 確認第 1–2 段設計（決策 1 至 5）：

1. **決策 1：選 A（細項 1a-i + 1b-i）——128-bit `EmbedToken` 進 `LocalSurfaceId` + IO thread 與 Viz 零例外雙層 `FrameSinkHierarchy` 驗證**。
   - 選什麼：`LocalSurfaceId` 加入 `EmbedToken([u8; 16])`（移除直接 `derive(Ord)`，同 token 才比序號、跨 token 視為換代）；Browser 以 `getrandom` 配發並透過 `VizMsg::{Register,Unregister}FrameSinkHierarchy` 維護層級表；**1a-i**：`SurfaceAggregator` 對**所有** embedder 零例外一律驗證 hierarchy 與 `embed_token`（含視窗模式 `BrowserView → tab_sink`，確保 headless 模式下本身就是 `root_frame_sink` 的主頁→OOPIF 同樣在 Viz 層受檢）；**1b-i**：IO thread 的 `SinkAuth` 區分「從未授權給該 `parent_sink` 或 `embed_token` 不符」（立刻 `BadMessage` 終結父行程）vs「曾經合法授權但剛被 Browser 撤銷的在途引用」（放行過 IO thread 避免非同步拆下誤殺無辜父行程，由 Viz 依即時 hierarchy 靜默略過不畫，待該 `parent_sink` 交出不再引用它的幀或結束即清除撤銷紀錄）。
   - 不選什麼：不選只做 `FrameSinkId` 白名單不加 `EmbedToken`（B），不選 `root_frame_sink` 例外放行（1a-ii），不選撤銷即刻 `BadMessage`（1b-ii，有真實多行程誤殺競態）或永不回收（1b-iii）。
2. **決策 2：選 B——收斂為單一 `Layer::Surface(SurfaceLayer)` 進 `PropertyTrees`，同步遷移 `BrowserView` 並刪除 `surface_layers` 與 `over_surfaces`**。
   - 選什麼：`enum Layer` / `LayerImpl` 新增單一乾淨的 `Surface(SurfaceLayer)`（與 `PictureLayer`、`TextureLayer` 對齊），同步修改 `crates/shell/src/browser_view.rs` 將活著的分頁以 `Layer::Surface`（搭配圓角 `ClipNode`）排入一般 chrome 與浮動面板／popup 之間，當場刪除 `LayerTreeHost::surface_layers`、`set_surface_layers`、`LayerProperties::over_surfaces`、`PassQuads::over` 與 `draw_layers` 的特例迴圈；同步補齊 `paint` 的 `replaced` / `handed_effects` / `layer_can_bear = false` 與 `SurfaceAggregator` 的 `PassKey::Surface` 及略過全透明背景 quad。
   - 不選什麼：不選暫時並存兩處 Surface 入口與 `over_surfaces`（A）。改動小、零 `ui` crate 異動，直接達成 Chromium 單一 `cc::SurfaceLayer` 架構、不留技術債。
3. **決策 3：選 A（細項 3a-i + 3b-i），並明確記錄 `G3` 實作時改採 B（`ParentLocalSurfaceIdAllocator` 下放父端）**。
   - 選什麼：由 Browser 持有並推進子 `VisualProperties` 與 `LocalSurfaceId`（純 `viewport_intersection` 變化不遞增序號也不回推父端）；子端依 `!is_main_frame` 自動透明根層（不增 `SetSubframeMode` IPC）；**3a-i**：`viewport_intersection` 為空或不可見時暫停向 Viz 請求 `BeginFrame`（連同 rAF 一併節流，DOM task／timer／網路載入照常），滾入視口立刻恢復；**3b-i**：`size`／`visible`／進出視口邊界變化立刻送，純捲動偏移超過半個預畫 margin（128 CSS px）才送，子端 `prepare_tiles` 以 `viewport_intersection` 外擴 256 CSS px 作為預畫 margin。
   - 不選什麼：不在 `F2` 提前下放 `ParentLocalSurfaceIdAllocator`（B），待開工 `G3` 時再下放父端（並維持由 Browser 獨佔 `EmbedToken` 配發）。亦不選畫面外空轉 `BeginFrame`（3a-ii）或每 1 px 捲動都送 IPC（3b-ii）。
4. **決策 4：選 A（細項 4a-iii）——保留同行程 renderer 端 `paint_holding`；跨行程僅主頁保留 Viz `fallback_sink`，跨行程子 frame（`Remote → Remote`）不留舊跨站畫面**。
   - 選什麼：同行程導覽維持 renderer 端 `paint_holding`；跨行程 `fallback_sink` 與 `first_frame` 回收僅用於主頁跨站換行程（於決策 1a-i + 2B 下已完整覆蓋 `fallback_surface_id` 的 `EmbedToken` 與 hierarchy 授權）；跨行程子 frame（`Remote → Remote`）切換時即時作廢舊 sink 並撤銷 hierarchy，新子首幀到前顯示透明／預設底色。
   - 不選什麼：不選同行程也換 `FrameSinkId`（B），也不選替跨行程子 frame 保留前一個跨站 origin 的舊畫面當 fallback（4a-i、4a-ii）。完全對齊 Chromium `RenderWidgetHostViewChildFrame::TakeFallbackContentFrom`（no-op）。
5. **決策 5：選 A——父 renderer `paint` 端直接繪製 Sad Frame**。
   - 選什麼：當 `RemoteFrame` 的 `crashed == true` 時不產出 `Layer::Surface`，由父 `paint` 直接在 content box 繪製淺灰底（`rgb(248, 249, 250)`）＋居中哭臉向量路徑（content box 過小時僅畫灰底不溢位）。
   - 不選什麼：不選 Browser 在 Viz 另建假 sink 軟體 raster `SadTab`（B）。對齊 Chromium `ChildFrameCompositingHelper::ChildFrameGone`，自動繼承父端圓角與 CSS 效果且零額外 Viz 資源。

2026-12-01 對照已合併的 [RFC 0143](../0143-finish-load-without-frame/README.md) 實碼確認第 3 段設計（決策 6）：

6. **決策 6：選 A（細項 6a-i + 6b-viz + 6c-i）——Viz 經 `BeginFrameObserver::on_frame_token` 回報 `FrameTokenChanged`、`WebContents` 統一多 local root 收斂同步與 `headless` 多 sink 支援**。
   - 選什麼：
     - **主體（A）**：`crates/shell/src/headless.rs` 補齊非 root sink 的 `display.add_frame_sink(sink)`、支援 embedded sink 重繪與 `site_per_process` 選項；多 local root 視覺同步統一實作於 `WebContents`（涵蓋 `headless`、`Page.captureScreenshot`、`Machopo.captureWindow` 與 `BrowserView`）。
     - **6a-i（收斂波次）**：有活著未節流 OOPIF 時，以波次詢問（首波主 root；若觸發 `UpdateVisualProperties`、`SetRemoteFrameSurface` 或 `ChildFrameCrashed` 則下一波並行詢問尚未同步或 `dirty_roots` 中的活著未節流 local root，安全上限為樹深＋2；期間崩潰／detach／轉為節流自動移出等待清單）。**註記：日後 `G3` 將 `ParentLocalSurfaceIdAllocator` 下放父端並補上 Viz `SurfaceDependencyTracker` 啟用等待後，可簡化 `6a-i` 的多波 `LocalSurfaceId` 收斂補波**（保留如 Chromium `CompositeAllFramesThen` 的單輪掃描即可）。
     - **6b-viz（由 Viz 回報 `frame_token`，對齊 Chromium `OnFrameTokenChanged` + `FrameTokenMessageQueue`）**：在 `BeginFrameObserver` 新增 `with_frame_token` / `on_frame_token(u64)`，由 Viz（`viz::thread`、`headless.rs` 與測試 Viz 迴圈）在 `submit_compositor_frame` 後回報 `ContentsEvent::FrameTokenChanged(sink, token)`；`WebContents` 記錄各 sink 已到達 Viz 的最大 `frame_token`，僅在 Renderer 回報 `VisualStateReady { frame_token }` **且** Viz 確認該 `sink` 的 `frame_token` 已到達（或 `frame_token` 為 `None`）後才放行該波／最終的對外 `VisualStateReady` 通知，徹底消除跨通道超車，並替 `G3` 的 surface activation 通知鋪路。
     - **6c-i（`headless.rs` 過渡等待子 frame 載入）**：僅在 `headless.rs`（且 `site_per_process == true`）等待 `FrameTree` 無 pending 子導覽且所有活著的子 local root 皆已完成 `DidFinishLoad`（或崩潰）後才發 `request_visual_state`；`WebContents::request_visual_state` 本身**不**等待未完成導覽，避免 `Page.captureScreenshot`／`Machopo.captureWindow` 被慢載 iframe 卡住。**註記：日後 `S1` 實作跨行程 `load` / `DidFinishLoad` 接力（對齊 Chromium `IncrementLoadEventDelayCount` / `DidStopLoading`）後，即可移除 `6c-i` 的這段過渡檢查**。
   - 不選什麼：不選只補 `add_frame_sink` 不做多 root 同步（B，截圖會隨機拍到空白 iframe）；不選固定兩拍（6a-ii，首次 commit／resize／兩層嵌套無法收斂）；不選把 per-sink token 追蹤特寫在 `headless.rs`（6b-i，不如由 Viz 統一回報 `FrameTokenChanged` 對齊 Chromium 且惠及全路徑）；不選要求每個像素測試手寫輪詢等待子頁載入（6c-ii）。

## 待決定

無。

## 之後的可能

- **`I1` / `I2`**：跨行程 `HitTestRegionList`（直接共用 `G1` 矩陣與 `F2` 的 `Layer::Surface`）、指標／滾輪分派、捲動鏈結、focus 與鍵盤 Tab 穿梭。
- **`S1`**：跨行程 `RemoteDOMWindow`、`postMessage`、`MessagePort` 與跨行程 `load` / `<iframe onload>` 接力（可與 `F2` 平行；落地後可移除本份決策 `6c-i` 在 `headless.rs` 的過渡子 frame 載入等待）。
- **`G3`**：`SurfaceManager` 多版本 `SurfaceRange`、4 幀 `SurfaceDependencyTracker` deadline、gutter 填充，並依本份決策 3 將 `ParentLocalSurfaceIdAllocator` 下放父 renderer（由 Browser 獨佔 `EmbedToken` 配發；落地後可簡化本份決策 `6a-i` 的多波補波並讓 `on_frame_token` 對齊 surface activation）。

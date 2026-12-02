# RFC 0151 的細節：Resize 視覺同步

這份是 `README.md` 的技術補充，集中記錄：(1) 2026-12-02 `main`（`372ba1e6`）現況盤點；(2) `SurfaceManager` 與 `SurfaceDependencyTracker` 狀態機與邊界推導；(3) `EmitGutterQuadsIfNecessary` 與 `gutter_color` 幾何及混色規則；(4) 父端 `ParentLocalSurfaceIdAllocator` 的生命週期切入點與競態矩陣；(5) `VizCompositorThread`、`headless.rs` 與 `BrowserWindow::resize` 時序處理；(6) 設計選項完整比較、Chromium 類別對照與與平行中 `T1`（[RFC 0150](../0150-site-isolation-default/README.md)）的衝突評估。結論與定案以 `README.md` 為準。

---

## 1. 現況盤點

基準：2026-12-02，`main` `372ba1e6`。

### 1.1 `LocalSurfaceId` 與 `SurfaceId` 現況

- `crates/protocol/src/viz.rs`：
  - `LocalSurfaceId { parent_sequence_number: u32, child_sequence_number: u32, embed_token: EmbedToken }`；`is_older_than` 僅在同 `embed_token` 時比較序號，`child_sequence_number` 在所有產品碼中恆為 `0`。
  - `Material::Surface` 與 `HitTestRegion` 分別持有 `surface_id: SurfaceId` 與 `fallback: Option<SurfaceId>`（目前 `fallback` 僅供主頁跨站換行程 `fallback_sink` 使用）。
  - `CompositorFrameMetadata` 僅有 `device_scale_factor`、`frame_token`、`root_background_color`，無 `activation_dependencies`、`deadline_in_frames` 或 `gutter_color`。
  - `CompositorFrame::check(may_embed)` 與 `crates/browser/src/render_process_host.rs` 的 `SinkAuth::validate_message` 僅驗證 `embedded_surfaces()` 與 `hit_test_surfaces()` 的 `(child_sink, embed_token)`（**不檢核 `parent_sequence_number`**）。
- 現有三處分散的序號遞增（無共用 allocator）：
  1. `crates/shell/src/browser_view.rs`：`BrowserView::resize` 手動對 `self.local_surface_id.parent_sequence_number += 1`。
  2. `crates/browser/src/web_contents.rs`：`WebContents::resize` 對主頁 `visual_properties.local_surface_id.parent_sequence_number += 1`，且在 `dsf_changed` 時迴圈對所有非 root 子節點呼叫 `apply_child_visual_properties`。
  3. `crates/browser/src/web_contents.rs`：`apply_child_visual_properties` 收到父端 `SynchronizeChildVisualProperties` 後遞增子節點 `parent_sequence_number`，再同時送 `UpdateVisualProperties` 給子端與 `SetRemoteFrameSurface` 回父端。

### 1.2 現有 Resize 訊息流與視覺表現

- **頂層視窗 resize**：`BrowserWindow::resize`（`crates/shell/src/browser_window.rs`）先送 `DisplayMsg::Resize(size)`（`Display::resize` 立刻 reconfigure swapchain 並設 `needs_draw = true`），接著呼叫 `BrowserView::resize`（同步 `SingleThreadProxy::composite()` 送出新尺寸 `BROWSER_FRAME_SINK` 幀）與 `WebContents::resize`（非同步送 `UpdateVisualProperties` 給主 renderer）。Viz 立即 `draw_and_swap()` 並因 `latest_for_token` 不比對序號而把舊尺寸 tab 幀畫在左上角，放大露白底 gutter、縮小裁切。
- **OOPIF iframe resize**：`ActiveRoot::update_document_rendering`（`crates/renderer/src/render_thread/documents.rs`）先呼叫 `sync_remote_frames` → `update_lifecycle_and_layers` → `layer_tree_host.commit`（送出帶新 `quad.rect` 但舊 `SurfaceId(N)` 的 Frame #1），**commit 之後**才呼叫 `synchronize_child_visual_properties` 通知 Browser → Browser 遞增 `N+1` 送子端並回推 `SetRemoteFrameSurface(N+1)` → 父端下一拍才送出 Frame #2（`swap_remote_surfaces`）。放大時必現 1–2 幀透明 gutter（[RFC 0134](../0134-oopif-prototype/details.md) 實測收斂中位數 52.84 ms）。

### 1.3 現有 Viz 與三種執行模式差異

- `crates/viz/src/surface_aggregator.rs`：`SurfaceManager` 為 `HashMap<FrameSinkId, Surface>`；`manager.image(sink, resource)`、`SurfaceAggregator::resource_ids`（鍵 `(FrameSinkId, ResourceId)`）與 `PassKey` 皆未納入 `LocalSurfaceId`。
- `crates/viz/src/display.rs`：`Display::destroy_shared_image` 立刻扣掉 `usage` 帳面用量，被 `Surface.images` 鎖住的 `SharedImageHandle` 不計入 `SharedImageLimits`。
- `crates/viz/src/thread.rs`（視窗與 windowless scenarios）：固定 `BEGIN_FRAME_INTERVAL = 16_667 µs`；當 `!begin_frames.wants_begin_frame() && !begin_frames.is_pending()` 時進入 `rx.recv()` 無限睡眠；收到 `SubmitCompositorFrame` 後無條件呼叫 `on_first_frame` 與 `on_frame_token`。
- `crates/shell/src/headless.rs`（reftest 與像素矩陣）：不跑 `VizCompositorThread`，在主迴圈 inline 驅動 `Display`，於 `begin_frames.wants_begin_frame()` 時以 0 ms 虛擬時鐘連發 `BeginFrame`；收到 `SubmitCompositorFrame` 後無條件回報 `on_frame_token` 並於主 sink 時更新 `drawn_token`。

---

## 2. `SurfaceManager` 多版本與 `SurfaceDependencyTracker` 狀態機

### 2.1 資料結構與不變式

```rust
const MAX_ACTIVE_SURFACES_PER_SINK: usize = 4;

struct SinkSurfaces {
    /// Activated surfaces for the current `EmbedToken`, oldest → newest.
    /// Invariant: len <= MAX_ACTIVE_SURFACES_PER_SINK, strictly monotonic
    /// `LocalSurfaceId` within one `EmbedToken`.
    active: VecDeque<Surface>,
    /// At most one frame waiting on `activation_dependencies`.
    pending: Option<PendingSurface>,
    /// Dependencies whose activation deadline already expired while this sink
    /// was pending (keyed by child `FrameSinkId`), preventing subsequent parent
    /// scroll/animation frames from re-stalling every 4 frames on a hung child
    /// while still granting a full deadline to any newer `seq + 1` or fresh token.
    expired_dependencies: HashMap<FrameSinkId, LocalSurfaceId>,
}

struct PendingSurface {
    surface: Surface,
    /// Unsatisfied dependencies (`SurfaceId`s that must activate before this frame).
    dependencies: Vec<SurfaceId>,
    /// Remaining `BeginFrame` ticks before forced activation.
    remaining_frames: u32,
}
```

### 2.2 `submit()` 狀態轉移規則

當 `(sink, local_surface_id, frame, images)` 到達 `SurfaceManager::submit`：

1. **過舊檢查**：與該 `sink` 現存最新 `LocalSurfaceId`（優先看 `pending`，其次 `active.back()`）比較；若同 `EmbedToken` 且 `local_surface_id.is_older_than(&latest)`，**直接丟棄並回傳空激活清單**（不觸發 `on_frame_token`）。
2. **計算未滿足依賴**：
   - 對 `frame.metadata.activation_dependencies` 中每筆 `dep`：
     - 若 `dep.frame_sink_id == sink`（自依賴）或 `!self.allows_embed(sink, dep.frame_sink_id)`（未授權，含剛撤銷的在途幀），忽略該依賴（避免惡意或競態自鎖）。
     - 若 `self.is_dependency_satisfied(dep)` 為真（目標 sink 的 `active` 中已有同 `EmbedToken` 且 `>= dep.local_surface_id` 的幀），視為已滿足。
     - 若該 embedder 維持相同 `EmbedToken` 且 `expired_dependencies` 中已記有對同一 `(dep.frame_sink_id, dep.embed_token)` 且 `>= dep.local_surface_id` 的逾時記錄，忽略該依賴（避免卡死子頁讓父頁後續捲動／動畫每 4 幀重停一次，而子頁若出現新版 `seq + 1` 或新 token 仍可重獲完整 4 幀等待）。
     - 其餘加入 `unsatisfied`。
3. **立即啟用 vs 進入 `pending`**：
   - 若 `unsatisfied.is_empty()` 或 `frame.metadata.deadline_in_frames == 0`：
     - **取消既有 `pending`**（若有舊 `pending` 被新已滿足幀超車，直接 drop 其 `images`）。
     - 呼叫 `activate_surface(sink, surface)`（推進 `active`，記錄 `(sink, frame_token)`，並連鎖喚醒等待 `sink` 的其他 `pending` embedder）。
   - 否則進入 `pending`：
     - 若 `sink` 原本已有 `old_pending`：新 `pending` 取代之，並設定 `remaining_frames = old_pending.remaining_frames.min(frame.metadata.deadline_in_frames)`（**繼承剩餘 deadline**，對應 Chromium `DeadlinePolicy::UseExistingDeadline`，防止連續拖拉 resize 每 16 ms 重置為 4 幀導致整段拖拉畫面凍結）。
     - 若無 `old_pending`：`remaining_frames = frame.metadata.deadline_in_frames`。
     - 若計算後的 `remaining_frames == 0`（例如舊 pending 已倒數到 0 邊界），當場啟用。

### 2.3 連鎖啟用（Iterative Cascade）與提早解鎖

- **`activate_surface` 工作佇列**：
  - 當 `sink` 啟用 `surface`（含 `lsid`）：
    1. 若 `active.back()` 的 `embed_token != lsid.embed_token`：先清空舊 token 的 `active`，並將「等待 `sink` 舊 token 的所有其他 `pending` embedder」的該筆依賴移除（**換 token 提早解鎖**）。
    2. 若 `active.back()` 的 `local_surface_id == lsid`：原地替換（平時捲動／動畫不消耗槽位）。否則 `active.push_back(surface)`，超過 `MAX_ACTIVE_SURFACES_PER_SINK` 時 `pop_front()` 立即釋放最舊 `SharedImageHandle`。
    3. 掃描其他有 `pending` 的 sink：移除其 `dependencies` 中已滿足（目標 `== sink` 且同 token 且 `dep <= lsid`）的項目；若該 embedder 的 `dependencies` 歸空，移出其 `pending` 加入工作佇列繼續啟用（處理 `Child → Parent → BrowserView` 多層同步，無遞迴堆疊風險）。
    4. 收集本輪全部啟用的 `(FrameSinkId, u64)` 回傳給 `Display`，由 `Display` 設 `needs_draw = true`（只要任一啟用的 sink 為 `root_frame_sink` 或 `self.embedded.contains(&sink)`，或它原先是某個 embedder 的依賴）。
- **其他提早解鎖事件**：
  - `remove(sink)`（`InvalidateFrameSinkId`）：清除 `sink` 的 `active`/`pending` 與 `hierarchy` 邊，並從所有其他 `pending` 的 `dependencies` 移除 `dep.frame_sink_id == sink`；歸空者立刻連鎖啟用。
  - `unregister_hierarchy(parent, child)`：若 `parent` 有 `pending` 正在等 `child`，立即移除該筆依賴；歸空者立刻啟用。
- **`tick_deadlines()`**：
  - 對每個有 `pending` 的 sink 執行 `remaining_frames = remaining_frames.saturating_sub(1)`；凡歸 `0` 者取出，將其尚未滿足的依賴記進該 sink 的 `expired_dependencies`（供後續同 token 捲動／動畫略過已卡死子頁，並於子激活、父換 token、`unregister_hierarchy` 或 `remove` 時清除），並依工作佇列啟用（子先父後或由上而下均可，啟用任一者時同樣會檢查並喚醒相依上層）。

### 2.4 `SurfaceRange` 解析與多版本鍵值防碰撞

- **`resolve_surface_range_excluding(embedder, range, visited) -> Option<(FrameSinkId, &Surface)>`**：
  1. 若 `allows_embed(embedder, range.end.frame_sink_id)`：
     - 檢查 `range.start` 是否與 `range.end` 同 `(FrameSinkId, EmbedToken)`，記下下界 `min_lsid = start.map(|s| s.local_surface_id)`。
     - 由新到舊遍歷 `end.frame_sink_id` 的 `active`：回傳第一個同 `end.embed_token`、且 `!end.is_older_than(&s.lsid)`（即 `s.lsid <= end`）、且若同 token 下界存在則 `!s.lsid.is_older_than(&min_lsid)`（即 `s.lsid >= start`）的 `Surface`。
     - *註*：這同時保護「子早於父」（`C(2)` 已進 `active`，`P(1)` 帶 `end = C(1)` 仍能命中 `active` 裡的 `C(1)`）與「連續 resize fallback」（`start = C(0), end = C(4)` 時就算只收到初始 `C(0)` 也能命中 `C(0)`）。
  2. 若第 1 步未命中，且 `range.start` 為 `Some(start)` 且 `(start.frame_sink_id, start.embed_token) != (end.frame_sink_id, end.embed_token)`（例如主頁跨站導覽 `fallback_sink`）：
     - 若 `allows_embed(embedder, start.frame_sink_id)`，在 `start.frame_sink_id` 的 `active` 中從新到舊取最新同 `start.embed_token` 的 `Surface`。
- **三處鍵值升級**：
  - `SurfaceAggregator` 讀取 texture 對應 `SharedImageHandle` 時，直接查已解析 `surface.images.get(&resource_id)`，不再呼叫 `manager.image(sink, resource_id)`。
  - `SurfaceAggregator::resource_ids` 鍵從 `(FrameSinkId, ResourceId)` 改為 `(SurfaceId, ResourceId)`（且同幀內先查 `out.used_ids` 再查 `self.resource_ids`）；平時 `LocalSurfaceId` 不變零額外映射，resize 換版時 `WgpuRenderer::sync_resources` 對 `SharedImage` 僅做 `Arc::clone`（不重傳 GPU 紋理），同時杜絕惡意 renderer 跨版本重複 `ResourceId` 撞鍵。
  - `PassKey` 從 `Own(FrameSinkId, RenderPassId)` / `Surface(FrameSinkId, RenderPassId, w, h)` 升級為攜帶 `SurfaceId`，避免同幀引用同 sink 兩版本時 render pass 誤去重。
- **`HitTestAggregator` 同步**：`crates/viz/src/hit_test.rs` 的 `append_children` 改走同一支 `manager.resolve_surface_range_excluding(sink, region.surface_range, visited)`，確保點擊與實際繪製版本嚴格一致。

---

## 3. `EmitGutterQuadsIfNecessary` 與 `gutter_color` 細節

### 3.1 `paint` 擷取 CSS canvas 背景色

在 `crates/paint/src/lib.rs` 的 `Painter::paint_document` 中，原本已依 CSS 2.1 §14.2 算出 `canvas_source`（優先非透明或有背景圖的 `<html>`，否則非 containment 的 `<body>`）。

- 新增記錄 `canvas_background: Option<Color>`（取 `source.style.resolve(source.style.background_color)`，若 `a == 0` 視為 `None`）存於 `PaintArtifact`。
- 在 `crates/renderer/src/render_thread/documents.rs` 的 `update_lifecycle_and_layers` 計算傳給 `LayerTreeHost::set_gutter_color(color)`：
  - **主頁（`is_main_frame == true`）**：將 `canvas_background` 以標準 source-over 疊在 `Color::WHITE` 上（透明或 `None` 結果為 `Color::WHITE`，不透明深色頁如 `#1e1e1e` 結果為 `#1e1e1e`）。
  - **子頁（`is_main_frame == false`）**：直接取 `canvas_background.unwrap_or(Color::TRANSPARENT)`（有設不透明或半透明底色的 OOPIF 記下其背景色；未設背景的透明 iframe 為 `Color::TRANSPARENT`）。
- **`root_background_color` 維持既有語意不變**：主頁 `Color::WHITE`（不透明底）、子頁 `Color::TRANSPARENT`（不畫子區底色）。

### 3.2 `SurfaceAggregator` 條狀 Gutter 幾何

當 `Material::Surface { surface_range, default_background_color }` 解析出 `child` 且其 `child_root.output_rect` 尺寸為 `(child_w, child_h)`，目標 `quad.rect` 尺寸為 `(quad_w, quad_h)`：

1. 若 `child` 為 `None`：維持既有行為——若 `default_background_color.a != 0`，畫一張涵蓋 `quad.rect` 的 `SolidColor` quad。
2. 若 `child` 存在：
   - `child_rect` 內部：維持既有 `root_background_color` 處理（若 `root_background_color.a != 0`，僅覆蓋 `RectF(0, 0, child_w.min(quad_w), child_h.min(quad_h))` 範圍，不越界覆蓋 gutter 區）。
   - Gutter 區域（`quad_w > child_w || quad_h > child_h`）且 `child.metadata.gutter_color.a != 0`：
     - **右條**（當 `quad_w > child_w` 且 `child_h.min(quad_h) > 0.0`）：
       `RectF::new(child_w, 0.0, quad_w - child_w, child_h.min(quad_h))`
     - **下條**（當 `quad_h > child_h` 且 `quad_w > 0.0`）：
       `RectF::new(0.0, child_h, quad_w, quad_h - child_h)`
     - 兩條幾何完全不相交（不重疊覆蓋右下角），在子局部座標中套用 `child_embedding.to_target`、`surface_clip`、`quad_rounded`、`quad_opacity`（合併路徑）或直接進 offscreen `surface_pass`（offscreen 路徑），自動支援 `G1` 旋轉／縮放與 `G2` 圓角／opacity／filter。
   - 效果驗證：半透明子頁（如 `rgba(0, 0, 255, 0.5)`）在 `child_rect` 內不畫額外底色（零雙重混色），僅於放大逾時露出的右／下 gutter 條補畫單層 `rgba(0, 0, 255, 0.5)`；全透明子頁 `gutter_color.a == 0` 略過不畫，照常透出父頁背景。

---

## 4. 父端 `ParentLocalSurfaceIdAllocator` 下放與競態矩陣

### 4.1 單拍 `BeginMainFrame` 新順序（消除雙幀 ping-pong）

在 `crates/renderer/src/frame_view.rs` 的 `FrameView::update_all_lifecycle_phases`：

```
1. update_style_and_layout()
2. update_pre_paint()                     ← 算出最新 remote_frame_geometries
3. [新增] advance_remote_frame_visuals()  ← 對每個已 attached 且有 (sink, token) 的 RemoteFrame（僅 sync_remote_visuals == true）：
     - 換算實體 physical_size = snap_subframe_physical_size(css_size, dsf)
     - 檢查 (physical_size, dsf) 是否改變、force_reallocate 為真，或 parent_sequence_number == 0 且 physical_size 非空
     - 若是：父端 ParentLocalSurfaceIdAllocator::generate_id() → N+1
     - 記錄是否需要同步等待：sync_deadline = visible && !viewport_intersection.is_empty() && !physical_size.is_empty()
     - 暫存待送之 RendererHostMsg::SynchronizeChildVisualProperties { ..., local_surface_id: Some(new_lsid) }
4. paint() + PaintArtifactCompositor::update()
     - 讀到剛剛更新的 SurfaceId(N+1) 與 sync_deadline
     - 建出 Layer::Surface {
         surface_range: SurfaceRange {
             start: Some(SurfaceId(sink, LocalSurfaceId { parent: 0, child: 0, embed_token })),
             end: SurfaceId(sink, new_lsid),
         },
         deadline_in_frames: sync_deadline.then_some(DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES),
         ...
       }
5. take_pending_child_visual_sync()       ← ★ commit 前立刻送出 SynchronizeChildVisualProperties 給 Browser
6. layer_tree_host.commit(promises)       ← ★ Frame #1 直接帶 N+1 與 activation_dependency 送進 Viz！
```

*(註：非 lifecycle 路徑例如僅收到 `UpdateVisualProperties` 改動 `viewport_intersection`/`throttled` 或 `SwapLocalToRemote` 時，透過 `FrameView::propagate_remote_frame_intersections()` 送出 `local_surface_id: None`，不遞增 `parent_sequence_number`；DevTools 斷點暫停期間的 `devtools.rs` 重繪傳 `sync_remote_visuals = false`。)*

### 4.2 跨行程競態與安全邊界逐項檢核

| 競態場景 | 處理方式與不變式 |
| --- | --- |
| **正常 OOPIF resize** | 父端推進 `N → N+1` 並送 `SynchronizeChildVisualProperties(N+1)`；Browser 確認 `embed_token == current.embed_token` 且 `seq >= current.seq` 後，更新 `current.visual_properties` 並送 `UpdateVisualProperties(N+1)` 給子端，**不再回推 `SetRemoteFrameSurface`**。 |
| **跨站 `Remote → Remote` 切換途中，父端送來舊 `EmbedToken` 的 `SynchronizeChildVisualProperties`** | Browser 檢查 `lsid.embed_token != current.embed_token`：**絕不誤殺父行程**；僅更新 `ChildReportedGeometry`（供新子端套用最新尺寸）並忽略舊 `lsid`。父端收到新 `SetRemoteFrameSurface(new_token)` 後自動重設本地 allocator。 |
| **惡意父行程送出倒序 `parent_sequence_number`（小於 Browser 已記錄序號）** | Browser 忽略倒序 `lsid`（保持既有單調序號），僅更新經 `sanitize_child_geometry` 過濾的幾何；Viz 端亦有 `is_older_than` 雙重防線。 |
| **惡意父行程偽造別人的 `FrameSinkId` 或 `EmbedToken` 塞進 `activation_dependencies`** | Browser IO thread 的 `SinkAuth::validate_message` 對 `activation_dependencies` 做與 `embedded_surfaces()` 相同的 `(child_sink, embed_token)` 白名單檢查，未授權立刻 `BadMessage` 終結父行程。 |
| **`speculative` 子行程尚未升格時父端 resize** | `speculative` 持有 Browser 預配的獨立 `EmbedToken`（父端尚未得知）；Browser 繼續用 `ChildReportedGeometry` 與 `speculative` 自己的 allocator 更新並送 `UpdateVisualProperties` 給 `speculative`；待 `finish_speculative_promotion` 才送 `SetRemoteFrameSurface` 移交給父端。 |
| **頂層視窗 DSF 變更（移至 HiDPI 螢幕或 `--scale` 切換）** | `WebContents::resize` 只更新主分頁 allocator 並送 `UpdateVisualProperties` 給主 local root（移除原本迴圈直接改子節點序號的雙寫路徑）；主 local root 跑 lifecycle 偵測 DSF 變更 → 父端 allocator 推進直接子節點 → 子收到新 DSF 後再推進孫節點，與 Chromium 嚴格一致。 |
| **畫面外已節流（`throttled == true`）或 `0×0` iframe 被 JS 改尺寸** | 父端仍更新幾何並送 `SynchronizeChildVisualProperties`（不漏記錄尺寸），但 `deadline_in_frames = None`（不將其放入 `activation_dependencies`），避免可見父頁被不會出幀的離屏子頁拖慢 4 幀。 |
| **子行程崩潰（`ChildFrameCrashed`）** | Browser 立刻 `InvalidateFrameSinkId` + `UnregisterFrameSinkHierarchy` → Viz 當場提早解除父端任何對該子 sink 的 pending 依賴，不等 4 幀；父端收到 `ChildFrameCrashed` 改畫 `SadFrame`。 |

---

## 5. `VizCompositorThread`、`headless.rs` 與 `BrowserWindow::resize` 時序

### 5.1 `VizCompositorThread`（視窗＋windowless scenarios）

在 `crates/viz/src/thread.rs`：
- 新增 `let mut next_deadline_tick = Instant::now();`。
- 喚醒條件：
  - `wants_bf = begin_frames.wants_begin_frame()`
  - `has_pending = display.has_pending_surfaces()`
  - 只要 `wants_bf || has_pending`，`wait` 取 `next_begin_frame` 與 `next_deadline_tick` 的較早值（每 16.667 ms 喚醒一次），徹底消除 `BrowserView`（`SingleThreadProxy`）或閒置／卡死子頁導致 deadline 永遠不倒數的死鎖。
- 每次 `display.submit_compositor_frame`、`display.tick_deadlines()`、`display.remove_frame_sink`、`display.unregister_frame_sink_hierarchy` 回傳 `activated: Vec<(FrameSinkId, u64)>`：
  - 統一呼叫共用 helper `notify_activated(&clients, &mut first_frames, activated)` 觸發 `client.on_first_frame()` 與 `client.on_frame_token(token)`。

### 5.2 `Display::resize`、`BrowserWindow::resize` 與 Root Pending 延後重繪

在 `crates/viz/src/display.rs`、`crates/viz/src/wgpu_renderer.rs` 與 `crates/shell/src/browser_window.rs`：
- `BrowserWindow::resize` 改為先呼叫 `self.view.resize`（送出新尺寸且帶 `activation_dependency` 的 root 幀）再送 `DisplayMsg::Resize`，藉 FIFO channel 因果順序保證 Viz 處理 resize 時已經看見匹配的 pending root 幀。
- `WgpuRenderer::resize` 對 `Output::Surface` 僅更新目標尺寸並設 `needs_reconfigure = true`（`apply_surface_resize`），延後至 `WgpuRenderer::draw()` 實際要繪製前才呼叫一次 `surface.configure()`，避免連續拖曳期間於跳過繪製或同批次排隊的多筆 `DisplayMsg::Resize` 上重複觸發 DX12 `ResizeBuffers` 管線停頓。
- `Display` 新增 `output_size: Option<Size>`（於 `Display::resize(size)` 更新）。
- 在 `draw_and_swap()` 開頭檢查：若 `self.surfaces.has_pending_for(self.root_frame_sink)` 且該 pending root 幀的 `size_in_pixels() == output_size`（代表 `BrowserView` 已提交匹配新視窗尺寸的新 root 幀，正等 4 幀內的 tab 同步），則**延後本次 `draw_and_swap()`**（保留 `needs_draw = false`，待 root 啟用時 `activate_surface` 會再設 `needs_draw = true`），避免把舊尺寸 active chrome 畫進已放大的 swapchain 造成露邊。

### 5.3 `headless.rs` 真實時間 Deadline Tick

在 `crates/shell/src/headless.rs`：
- 維持正常載入時 `begin_frames.wants_begin_frame()` 的 0 ms 虛擬背對背 `BeginFrame`（確保既有 reftest 與動畫速度與決定性不變）。
- 新增 `pending_deadline_at: Option<Instant>`：
  - 僅當 `display.has_pending_surfaces()` 為真時設定 `pending_deadline_at.get_or_insert_with(|| Instant::now() + BEGIN_FRAME_INTERVAL)`；一旦 `has_pending_surfaces()` 轉為假立刻清回 `None`。
  - `events.recv_timeout(wait)` 將 `pending_deadline_at` 納入最小等待時間；到期即呼叫 `display.tick_deadlines()` 並對回傳的 `activated` 清單觸發 `on_first_frame` / `on_frame_token`。
  - 主迴圈的 `drawn_token` 改為在 **root sink 實際出現在 `activated` 清單且 `display.draw_and_swap()` 成功後** 更新為該已啟用 token（而不再是 submit 當下的 token）。

---

## 6. 設計選項完整比較

### 決定 1：`SurfaceManager` 多版本策略

| 面向 | 1A（採用）：有界 `active`（上限 4）＋單一 `pending`＋繼承剩餘 deadline | 1B（記為之後的可能）：無上限 `HashMap<SurfaceId, Surface>`＋`SurfaceReference` 全圖 GC | 1C（不採）：1 active + 1 pending |
| --- | --- | --- | --- |
| 防「子早於父」競態 | 完整防護（`C(1)` 留存至 `P(2)` 到達） | 完整防護 | 失敗（`C(2)` 立刻覆寫 `C(1)` 造成閃白） |
| 防連續拖拉餓死 | 繼承剩餘 deadline，最長 4 幀必刷新 | 同左 | 同左 |
| GPU 記憶體最壞上界 | 嚴格受限於 `4 + 1` 版／sink | 需另實作防惡意配額與 GC 掃描 | 嚴格受限於 `2` 版／sink |
| 實作與維護成本 | 低（~150 行），日後可直接在內部無痛升級 1B | 高（`SurfaceReference` 圖＋`SurfaceAllocationGroup`） | 最低 |

### 決定 2：`headless.rs` 與 Deadline 策略

| 面向 | 2A（採用）：`headless.rs` 共用完整 activation＋真實 16.67 ms 倒數 | 2B（不採）：`headless.rs` 設 `deadline = 0` 停用等待 |
| --- | --- | --- |
| 測試涵蓋度 | `headless.rs`、windowless、真視窗共用同一套狀態機，像素測試可直接驗零 gutter | `headless.rs` 測不到 activation 等待，與視窗分叉 |
| 正常測試耗時影響 | 零（無 OOPIF 立刻啟用；快 OOPIF ~5 ms 到達立刻啟用） | 零 |
| 避免 0.1 ms 誤燒與 30 秒卡死 | 僅在 `has_pending_surfaces()` 時走真實 16.67 ms 計時，最長 ~67 ms 乾淨逾時 | 跳過等待故無此問題 |

### 決定 3：Gutter 填充與顏色來源

| 面向 | 3A（採用）：不拉伸、`EmitGutterQuadsIfNecessary`＋`paint` 擷取獨立 `gutter_color` | 3B（不採）：不拉伸但沿用寫死 `root_background_color` | 3C（不採）：拉伸舊圖填滿 |
| --- | --- | --- | --- |
| 深色主頁／有底色 OOPIF 逾時體驗 | 自然銜接頁面真實底色 | 深色主頁閃白、OOPIF 露透明洞 | 無色邊但文字與邊框明顯拉扁變形 |
| 半透明／透明 OOPIF 正確性 | 零雙重混色、透明 iframe 照常透出父背景 | 透明 iframe 正確，但半透明／有底色皆露透明洞 | 不適用 |
| 實作成本 | `paint` ~15 行＋`SurfaceAggregator` ~40 行，零 shader 改動 | 免動 `paint` | 需修改 `SurfaceAggregator` 縮放矩陣與 hit test 反矩陣 |

### 決定 4：`ParentLocalSurfaceIdAllocator` 下放與 `SurfaceRange`

| 面向 | 4A（採用）：下放父端於 `PrePaint → Paint` 推進＋統一 `SurfaceRange` | 4B（不採）：維持 Browser 端分配子序號 |
| --- | --- | --- |
| OOPIF resize 消除 1–2 幀 gutter | 達成（Frame #1 直接宣告 `activation_dependency = child(N+1)`） | 無法達成（Frame #1 尚不知 `N+1`，仍必現 1–2 幀 gutter） |
| 跨行程往返次數 | 1 趟單向（Parent → Browser → Child），省掉 Browser → Parent 回推 | 2 趟往返（含 Browser → Parent `SetRemoteFrameSurface` 與父 Frame #2） |
| 與 RFC 0144 決策 3 一致性 | 一致 | 推翻既有決策 |

---

## 7. Chromium 類別對照與與平行 `T1` 的衝突評估

### 7.1 Chromium 類別對照

| machopo（本份） | Chromium / Blink / cc / Viz 對應 |
| --- | --- |
| `protocol::viz::SurfaceRange` | `viz::SurfaceRange`（`components/viz/common/surfaces/surface_range.h`） |
| `protocol::viz::ParentLocalSurfaceIdAllocator` | `viz::ParentLocalSurfaceIdAllocator`（`components/viz/common/surfaces/parent_local_surface_id_allocator.h`） |
| `CompositorFrameMetadata::{activation_dependencies, deadline_in_frames, gutter_color}` | `viz::CompositorFrameMetadata::activation_dependencies`、`viz::FrameDeadline`（`kDefaultActivationDeadlineInFrames = 4`）與 `root_background_color` |
| `viz::SurfaceManager`（`SinkSurfaces`）＋連鎖啟用 | `viz::SurfaceManager` + `viz::Surface::QueueFrame` / `ActivatePendingFrame` / `GetLatestInFlightSurface` |
| `Display::has_pending_surfaces` + `tick_deadlines` | `viz::SurfaceDependencyTracker` + `SurfaceDependencyDeadline` |
| `SurfaceAggregator::emit_gutter_quads_if_necessary` | `viz::SurfaceAggregator::EmitGutterQuadsIfNecessary`（桌面 `stretch_content_to_fill_bounds = false`） |
| `HitTestAggregator` 共用 `resolve_surface_range` | `viz::HitTestAggregator::AppendRegion`（透過 `GetLatestInFlightSurface`） |
| `Display::draw_and_swap` 於 root pending 延後重繪 | `viz::DisplayScheduler::AttemptDrawAndSwap` / `Display::ShouldDraw` |
| `BeginFrameObserver::on_frame_token` 於 activation 觸發 | `viz::Surface::ActivateFrame` → `HostFrameSinkClient::OnFrameTokenChanged` |
| `FrameView` 於 `PrePaint → Paint` 推進子 `LocalSurfaceId` | `blink::LocalFrameView::RunPrePaintLifecyclePhase` → `blink::RemoteFrameView::PropagateFrameRects` → `RunPaintLifecyclePhase` |
| `WebContents::synchronize_child_visual_properties` 驗 token／單調性直轉 | `content::CrossProcessFrameConnector::SynchronizeVisualProperties` |

### 7.2 與平行 `T1` 的衝突矩陣

| 模組／檔案 | 衝突程度 | 說明 |
| --- | --- | --- |
| `crates/protocol/src/viz.rs`、`crates/viz/`、`crates/compositor/`、`crates/paint/` | **零衝突** | 第 1–2 段核心戰場，`T1` 不動合成與 Viz 管線 |
| `crates/renderer/src/frame_view.rs`、`compositing.rs`、`render_thread/documents.rs` | **極低** | `T1` 專注 DevTools／WebDriver；`G3` 只動 `PrePaint → Paint` 與 `gutter_color` |
| `crates/browser/src/web_contents.rs` | **低（同檔異段）** | `G3` 動 `resize` / `synchronize_child_visual_properties` / `apply_child_visual_properties` / `request_visual_state`，與 `T1` 要清理的 `site_per_process` 分支行段完全錯開 |
| `crates/shell/src/headless.rs`、`docs/limitations.md` | **中（易合併）** | `headless.rs` 以 2A 真實 16.67 ms tick 保底，不造成 `T1` 切預設後的 WPT／reftest 逾時或 flaky |

---

## 參考資料

- [RFC 0134：OOPIF 畫面嵌合原型](../0134-oopif-prototype/README.md) 與 [details.md](../0134-oopif-prototype/details.md)（實驗 5 動態 resize 實測數據）
- [RFC 0135：M3 後半與 M4（OOPIF）路線圖](../0135-oopif-roadmap/README.md) 與 [roadmap.md](../0135-oopif-roadmap/roadmap.md)
- [RFC 0143：`DidFinishLoad` 不綁畫面](../0143-finish-load-without-frame/README.md)
- [RFC 0144：OOPIF 正式畫面嵌合與測試多 sink 底座](../0144-oopif-compositing/README.md)（決策 3、決策 6）
- [RFC 0150：跨網站的 iframe 預設放在自己的 process](../0150-site-isolation-default/README.md)（平行 `T1`）
- Chromium：`components/viz/common/surfaces/surface_range.h`、`parent_local_surface_id_allocator.h`、`components/viz/service/surfaces/surface.cc`、`surface_manager.cc`、`components/viz/service/display/surface_aggregator.cc`、`third_party/blink/renderer/core/frame/remote_frame_view.cc`、`content/browser/renderer_host/cross_process_frame_connector.cc`

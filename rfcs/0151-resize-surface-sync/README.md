# RFC 0151：Resize 視覺同步（`SurfaceRange`、4 幀 Deadline 與父端 `ParentLocalSurfaceIdAllocator`）

- 開始日期：2026-12-02
- 狀態：✅ 已完成：2026-12-02
- 進度和驗收：`progress.md`
- 細節：`details.md`

[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖的 **`G3`**（接續已完成的 `F2` [RFC 0144](../0144-oopif-compositing/README.md)，獨立打磨、不阻塞 `T1` [RFC 0150](../0150-site-isolation-default/README.md) 且與 `T1` 幾乎零衝突）。

## 摘要

本份補齊頂層視窗與跨行程 OOPIF 在動態 resize 時的視覺同步機制，消除放大縮小過程中的畫面撕裂與 1–2 幀透明／白底 gutter：

1. **`protocol::viz` 統一原語**：新增 `SurfaceRange { start: Option<SurfaceId>, end: SurfaceId }` 與共用 `ParentLocalSurfaceIdAllocator`，取代既有分散的 `surface_id + fallback` 與三處手寫 `+= 1`；在 `CompositorFrameMetadata` 補上 `activation_dependencies`、`deadline_in_frames`（預設 4 幀，協議強制封頂）與 `gutter_color`，並納入 `CompositorFrame::check` 與 Browser IO thread `SinkAuth` 驗權。
2. **`viz` 多版本保留、4 幀 Deadline 與 Gutter 填充**：`SurfaceManager` 改為每 `FrameSinkId` 保留有界 `active` 歷史（上限 4，同 `EmbedToken`；換 token 立即清舊）＋最多 1 個 `pending`（新 pending 取代舊 pending 時繼承剩餘 deadline，防連續拖拉餓死；並維護每 embedder `expired_dependencies` 防止卡死子頁讓後續捲動／動畫每 4 幀重複停頓，同時對新版 `seq + 1` 或新 token 仍給予完整 4 幀）；`Display::has_pending_surfaces()` 主動喚醒 60Hz tick 避開無 `BeginFrame` 死鎖，sink 失效／撤銷 hierarchy／換 token 立即解鎖；`SurfaceAggregator` 與 `HitTestAggregator` 共用 `resolve_surface_range_excluding()`，逾時退回舊版時以非拉伸 `emit_gutter_quads_if_necessary` 僅針對右／下未覆蓋區域發送最多 2 張 `Material::SolidColor` quad（使用從 `paint` 擷取的 CSS canvas 背景色，不重疊畫在 `child_rect` 後方以避開半透明 iframe 雙重混色）；`on_frame_token`／`on_first_frame` 對齊 surface activation，`Display::draw_and_swap` 於 root pending 匹配新 `output_size` 期間延後重繪舊尺寸 root（搭配 `BrowserWindow::resize` 先送新 root 幀再送 `DisplayMsg::Resize`）；`headless.rs` 共用同一套 activation 狀態機並以真實 16.67 ms 間隔倒數逾時。
3. **`ParentLocalSurfaceIdAllocator` 下放父端**：落實 [RFC 0144](../0144-oopif-compositing/README.md) 決策 3，Browser 獨佔 128-bit `EmbedToken` 配發，父 renderer 的 `FrameView` 在 `FrameView::update_all_lifecycle_phases` 的 `PrePaint` 與 `Paint` 之間推進子 `parent_sequence_number`，並在 `layer_tree_host.commit()` 前送出 `SynchronizeChildVisualProperties`，讓父端 Frame #1 直接攜帶 `SurfaceRange` 與 `activation_dependency`（僅對可見、非節流且非空子 frame 宣告），省掉 Browser → Parent 的 `SetRemoteFrameSurface` resize 回推往返，同時將 DSF 變更改為父→子逐層下推並簡化 `WebContents::request_visual_state` 補波。

## 動機

現況（2026-12-02，`main` `372ba1e6`；逐檔盤點見 `details.md` 的「現況盤點」）：

1. **Viz 不比對 `parent_sequence_number`，無多版本與等待機制**：
   - `viz::SurfaceManager`（`crates/viz/src/surface_aggregator.rs`）每個 `FrameSinkId` 只保留單一最新幀，`SurfaceAggregator` 與 `HitTestAggregator` 只呼叫 `latest_for_token` 檢查 `EmbedToken`、完全忽略序號。
   - 頂層視窗放大時，`BrowserWindow::resize` 立刻送 `DisplayMsg::Resize` 並由 `BrowserView` 同步送出新尺寸 chrome；Viz 馬上把 tab 舊尺寸幀貼在左上角，右側與底部露出 1–2 幀底色 gutter，同時 chrome 與網頁脫節。
2. **OOPIF resize 存在兩趟 ping-pong 與必現透明 gutter**：
   - 目前父 renderer（`crates/renderer/src/render_thread/documents.rs`）先以舊 `SurfaceId(N)` 畫出新 `quad.rect` 並 `commit()`（Frame #1），之後才送 `SynchronizeChildVisualProperties`；Browser（`crates/browser/src/web_contents.rs`）遞增 `N+1` 後再回推 `SetRemoteFrameSurface(N+1)` 讓父端下拍補送 Frame #2。
   - [RFC 0134](../0134-oopif-prototype/details.md) 實測跨行程 iframe 動態 resize 收斂中位數約 52.84 ms（~3 VSync），放大後必出現 1–2 幀透明 gutter；且 `!is_main_frame` 的子頁預設 `root_background_color = Color::TRANSPARENT`，就算 fallback 退回也無法填上子頁實際 CSS 背景色。
3. **`on_frame_token` 綁在 submit 而非 activation**：
   - `crates/viz/src/thread.rs` 與 `crates/shell/src/headless.rs` 目前在 `submit_compositor_frame` 後無條件呼叫 `on_frame_token`（連過舊被拒的幀也回報），無法與 pending surface 的真實啟用時機對齊。

**目標**

1. 頂層視窗與跨行程 OOPIF 在 4 幀（約 66.7 ms）內完成新尺寸渲染時，父與子幀在 Viz **原子同步啟用**，畫面零撕裂、零 gutter。
2. 超過 4 幀（例如持續快速拖拉或極慢子頁）時，Viz 依 `SurfaceRange` 退回範圍內最新已啟用版本並於右／下未覆蓋條狀區域填上對應 CSS canvas 背景色（透明子頁維持透明、不雙重混色、不拉伸變形），且連續拖拉最長每 4 幀保證刷新一次不凍結。
3. 消除 OOPIF resize 的 Browser → Parent `SetRemoteFrameSurface` 往返，由父端 `ParentLocalSurfaceIdAllocator` 在單一 `BeginMainFrame` 內送出完整 `SurfaceRange` 與 `activation_dependency`。
4. 視窗、windowless（scenarios）與 headless 共用同一套 surface activation 與 `HitTestAggregator` 解析邏輯，不卡死、不 flaky。

**不在範圍內**

- **`SurfaceReference` 全圖可達性 GC 與多 embedder 跨多代釘住舊版**：本份採有界 per-sink 歷史上限（已決定的事項第 1 條），完整參考圖留待「之後的可能」。
- **`ChildLocalSurfaceIdAllocator`（子端自增 `child_sequence_number`）**：目前 machopo 無需子端主動配發新 `LocalSurfaceId`（如 browser controls 高度變化或 sub-frame 自行改 DSF），`child_sequence_number` 維持 `0`。
- **拉伸 fallback（`stretch_content_to_fill_bounds = true`）**：桌面瀏覽器採不拉伸＋gutter 填充（已決定的事項第 3 條）。
- **視窗模式改接系統 VSync 或新增 main thread commit deadline**：`VizCompositorThread` 維持既有 60Hz `BEGIN_FRAME_INTERVAL`（16.667 ms）。
- **Viz partial swap / damage rect 局部重繪**：`WgpuRenderer` 維持整張重畫，本份確保 activation／fallback 切換必設 `needs_draw = true`。

要解決的 `docs/limitations.md` 的限制：

- 「Viz、GPU 和記憶體」中「網頁 frame 的 `LocalSurfaceId` 不比對：Viz 用那個 sink 最新的 frame，視窗大小改變的那一下會先顯示舊大小的 frame」那一條。

## 設計概要

對使用者與網頁開發者而言：

- **一般拖拉或腳本改變視窗／跨站 `<iframe>` 大小**：只要網頁／子 frame 在 4 個 VSync（約 66.7 ms）內完成新尺寸繪製，瀏覽器 chrome、父頁面邊框與子頁面內容會在**同一個畫面**一起跳到新尺寸，不再出現「外框先變大、裡面慢 1–2 幀露白或露透明洞」的現象。
- **極慢頁面或長時間連續拖拉視窗邊緣**：拖拉不會凍結視窗——最長等待 4 幀後 Viz 會強制啟用新外框，以舊尺寸內容不變形地靠左上角顯示，並把右／下新增的空白條填上該頁面（或該 OOPIF）自己的 CSS 背景色（例如深色頁面填深灰而非刺眼白邊；未設背景的透明 iframe 照舊透出父頁底色）；新尺寸內容一到立刻無縫替換。
- **縮小視窗或 `<iframe>`**：舊內容於逾時退回期間乾淨裁切至新框內，不產生 gutter。
- **點擊與畫面一致**：即使處於 fallback 期間，滑鼠點擊與滾輪的跨行程 hit test 與實際畫在螢幕上的版本完全一致。

對維護 `browser`／`renderer`／`viz` 的開發者而言：

- 所有 `LocalSurfaceId` 序號推進統一經由 `protocol::viz::ParentLocalSurfaceIdAllocator`，不再手動 `+= 1`。
- `Material::Surface`、`HitTestRegion` 與 `compositor::SurfaceLayer` 統一改用 `SurfaceRange { start, end }`，同時表達「同 sink resize 退回範圍」與「主頁跨站換行程 `fallback_sink`」。
- OOPIF 的 `LocalSurfaceId` 由父 renderer 在 `PrePaint` 後、`Paint` 前當拍推進並隨 `SynchronizeChildVisualProperties` 上報，Browser 驗證 `EmbedToken` 與單調性後直轉子端，不再回推 `SetRemoteFrameSurface`。

## 詳細設計

完整狀態機、邊界推導與資料結構定義見 `details.md`，以下為各層核心契約。

### 1. `protocol::viz`：統一型別、Allocator 與不可信輸入上限

檔案：`crates/protocol/src/viz.rs`、`crates/protocol/src/renderer.rs`。

- **`SurfaceRange`**：
  ```rust
  pub struct SurfaceRange {
      pub start: Option<SurfaceId>,
      pub end: SurfaceId,
  }
  ```
  - 取代 `Material::Surface` 與 `HitTestRegion` 原本的 `surface_id` + `fallback` 兩欄。
  - `CompositorFrame::embedded_surfaces()` 與 `hit_test_surfaces()` 同步列舉 `end` 與 `start`（若有）。
- **`ParentLocalSurfaceIdAllocator`**：
  - 封裝 `current: LocalSurfaceId`，提供 `new(embed_token)`、`from_local_surface_id(lsid)`、`generate_id()`（以 `checked_add(1)` / 單調遞增，無 `#[allow]`）、`reset_with_token(embed_token)`、`update_from_parent(incoming)` 與 `current()`。
  - 嚴格不變式：`EmbedToken` 只能由 Browser 經 `getrandom` 配發；allocator 永不自行偽造或替換 `EmbedToken`。
- **`CompositorFrameMetadata` 擴充**：
  - `activation_dependencies: Vec<SurfaceId>`：本幀啟用前須等待激活的子 `SurfaceId` 清單。
  - `deadline_in_frames: u32`：等待上限幀數（`0` 表示不等待、立即啟用；預設常數 `DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES = 4`）。
  - `gutter_color: Color`：超出子尺寸的右／下 gutter 填充色（與 `root_background_color` 區隔，避免影響 `child_rect` 內部混色）。
- **不可信輸入驗證（no-panic）**：
  - `CompositorFrame::check(may_embed)` 新增檢查：`activation_dependencies.len() <= MAX_ACTIVATION_DEPENDENCIES`（64）、`deadline_in_frames <= MAX_ACTIVATION_DEADLINE_IN_FRAMES`（16）；若 `!may_embed` 則 `activation_dependencies` 必須為空；`SurfaceRange` 若 `start` 與 `end` 屬同 `(FrameSinkId, EmbedToken)`，不可違反 `end.local_surface_id.is_older_than(&start.local_surface_id)`。
  - Browser IO thread 的 `SinkAuth::validate_message`（`crates/browser/src/render_process_host.rs`）將 `frame.metadata.activation_dependencies` 一併納入 `(child_sink, embed_token)` 白名單與剛撤銷寬限表檢核。
- **`RendererHostMsg::SynchronizeChildVisualProperties`**：
  - 新增 `local_surface_id: Option<LocalSurfaceId>` 欄位，供父端把新推進的序號（連同 Browser 配發的 `EmbedToken`）一併送給 Browser。

### 2. `viz`：多版本 `SurfaceManager`、`SurfaceDependencyTracker` 與 `EmitGutterQuadsIfNecessary`

檔案：`crates/viz/src/surface_aggregator.rs`、`crates/viz/src/display.rs`、`crates/viz/src/hit_test.rs`、`crates/viz/src/thread.rs`。

- **多版本 `SurfaceManager`（已決定的事項第 1 條）**：
  - 每個 `FrameSinkId` 對應 `SinkSurfaces { active: VecDeque<Surface>, pending: Option<PendingSurface>, expired_dependencies: HashMap<FrameSinkId, LocalSurfaceId> }`：
    - 拒絕同 `EmbedToken` 且比當前最新（active 或 pending）還舊的 `LocalSurfaceId`（`is_older_than`）。
    - 提交幀的 `activation_dependencies` 先過濾掉「已滿足（目標 sink 已有同 token 且 `>= dep` 的 active surface）」、「同 `EmbedToken` 下已記錄於 `expired_dependencies`（卡死子頁先前逾時且尚未有新版 `seq + 1` 或新 token，避免父頁後續捲動／動畫每 4 幀重複停頓）」與「目標未獲 `hierarchy` 授權」者；若剩餘依賴為空或 `deadline_in_frames == 0`，**立即啟用**。
    - 否則存入 `pending`；若該 sink 已有舊 `pending`，新 `pending` 取代舊 `pending` 並**繼承 `old.remaining_frames.min(deadline)`**（避免連續拖拉每拍重置 deadline 造成畫面凍結），同時立刻 drop 舊 `pending` 鎖住的 `SharedImageHandle`。
    - 啟用時：若新幀與既有 `active` 的 `EmbedToken` 不同，清空舊 token 列表與 `expired_dependencies`；若同 `LocalSurfaceId` 原地更新；否則推入尾端並於長度超過 `MAX_ACTIVE_SURFACES_PER_SINK = 4` 時淘汰最舊項。
    - 任何 surface 啟用後，清除其他 sink 針對該子 sink 的已滿足 `expired_dependencies`，並遞迴喚醒所有等待它的 `pending` embedder（用迭代工作佇列防止深度遞迴，處理 `BrowserView → Parent → Child` 多層連鎖啟用，並回傳本輪全部已啟用的 `(FrameSinkId, u64)` `frame_token` 清單）。
- **`SurfaceRange` 統一解析與鍵值隔離**：
  - `SurfaceManager::resolve_surface_range_excluding(&self, embedder: FrameSinkId, range: SurfaceRange, visited: &[FrameSinkId]) -> Option<(FrameSinkId, &Surface)>`：
    1. 檢查 `allows_embed(embedder, range.end.frame_sink_id)`；若授權，在該 sink 的 `active` 中從新到舊尋找同 `EmbedToken` 且 `<= range.end`（若 `start` 屬同 sink+token，則同時滿足 `>= start`）的最新版本。
    2. 找不到且 `range.start` 存在並屬不同 `FrameSinkId` 或 `EmbedToken`（主頁跨站 `fallback_sink`），則檢查 `allows_embed(embedder, start.frame_sink_id)` 並取其同 token 最新版本。
  - `SurfaceAggregator` 與 `HitTestAggregator` 皆改走此函式，並同步將 `manager.image` 改由 `&Surface` 直接查表、`resource_ids` 升格為 `(SurfaceId, ResourceId)`（且同幀先查 `out.used_ids`）、`PassKey` 升格納入 `SurfaceId`。
- **4 幀 Deadline 喚醒與提早解鎖（已決定的事項第 2 條）**：
  - `Display::has_pending_surfaces() -> bool` 回報是否存在任何 `pending` surface。
  - `VizCompositorThread` 主迴圈的 `wait` 與定時推進改為判斷 `begin_frames.wants_begin_frame() || display.has_pending_surfaces()`，每 `BEGIN_FRAME_INTERVAL`（16.667 ms）呼叫 `display.tick_deadlines()` 遞減各 pending 的 `remaining_frames`，歸零即強制啟用、連鎖喚醒上層並設 `needs_draw = true`。
  - `Display::remove_frame_sink`（`InvalidateFrameSinkId`）、`unregister_frame_sink_hierarchy` 與某 sink 啟用新 `EmbedToken` 時，立即自其他 pending 的依賴清單中移除對舊 sink/token 的等待，若依賴歸空立刻啟用。
  - `Display` 的 `submit_compositor_frame`、`tick_deadlines`、`remove_frame_sink`、`unregister_frame_sink_hierarchy` 皆回傳本步驟新啟用的 `Vec<(FrameSinkId, u64)>`；`VizCompositorThread` 與 `headless.rs` 據此觸發 `client.on_first_frame()` 與 `client.on_frame_token(token)`。
  - **Root pending 延後 `Display::resize` 重繪**：`Display` 記錄 `pending_output_size: Option<Size>`；當 `root_frame_sink` 正有 pending surface 且其尺寸匹配新輸出尺寸時，跳過 `draw_and_swap()`（保留上一張已交換畫面），直到 root 啟用或 deadline 到期才一次 draw+swap。
- **Gutter 填充（已決定的事項第 3 條）**：
  - `SurfaceAggregator` 在成功解析出 `child` 且 `quad.rect` 寬或高大於 `child_root.output_rect` 時，呼叫 `emit_gutter_quads_if_necessary`（對應 Chromium `SurfaceAggregator::EmitGutterQuadsIfNecessary`）：
    - 右條：`RectF(child_w, 0, quad_w - child_w, child_h.min(quad_h))`（當 `quad_w > child_w`）
    - 下條：`RectF(0, child_h, quad_w, quad_h - child_h)`（當 `quad_h > child_h`）
    - 使用 `child.metadata.gutter_color`（若 `a == 0` 則略過不發），透過 `child_embedding.to_target` 與 `surface_clip`／`rounded_clip`／`opacity` 送入當前 pass（合併路徑與 offscreen `surface_pass` 路徑皆適用）。
    - `child_rect` 內部維持既有 `root_background_color` 行為（主頁不透明、子頁 `TRANSPARENT`），徹底避免半透明 iframe 雙重混色；若 `child` 為 `None` 則整個 `quad.rect` 照舊填 `default_background_color`。

### 3. `paint`、`compositor`、`renderer`、`browser` 與 `shell` 銜接

- **`paint` 擷取 `gutter_color`**：
  - `crates/paint/src/lib.rs` 於 `paint_document` 計算 `canvas_source` 時同步記下 `canvas_background: Option<Color>` 存入 `PaintArtifact`；`renderer` 於 `update_lifecycle_and_layers` 計算 `gutter_color`（主頁把 `canvas_background` 疊在 `Color::WHITE` 上；子頁取 `canvas_background.unwrap_or(Color::TRANSPARENT)`）交給 `LayerTreeHost::set_gutter_color`。
- **`compositor` 升級 `SurfaceLayer`**：
  - `SurfaceLayer`（`crates/compositor/src/layer.rs`）改持有 `surface_range: SurfaceRange`、`deadline_in_frames: Option<u32>`（`Some(4)` 表示需要同步等待且加入 `activation_dependencies`，`None` 表示不加依賴）。
  - `LayerTreeHostImpl::generate_compositor_frame` 掃描當幀所有可見 `LayerImpl::Surface` 收集 `activation_dependencies`（去重、不超過上限）與 `deadline_in_frames`（取各需等待 layer 的最大值，預設 4；無需等待者則為 `0`），並填寫 `gutter_color`。
- **頂層視窗與 `headless.rs`**：
  - `BrowserView`（`crates/shell/src/browser_view.rs`）與 `WebContents`（`crates/browser/src/web_contents.rs`）主分頁均改用 `ParentLocalSurfaceIdAllocator`。
  - `WebContents::surface_range()` 為活著的分頁建構 `SurfaceRange`：若無跨站 `fallback_sink`，設 `start = Some(SurfaceId(tab_sink, same_token, seq=0))`（實作改用 `seq = 0` 而非原草稿的 `1`，因為初始頁面首次提交即帶 `seq = 0`，從 `0` 起算才能在第一次 resize 逾時時退回初始幀）、`end = tab_surface_id`；若有跨站 `fallback_sink`，設 `start = fallback_sink`、`end = tab_surface_id`。
  - `BrowserView` 僅在「已嵌入的同 `(sink, embed_token)` 推進 `LocalSurfaceId`」（即視窗 resize、DSF 變更或側邊欄拖曳）時設 `deadline_in_frames = Some(4)`；純 chrome 重繪（例如在慢頁期間於網址列打字）與跨站換行程切換維持 `None`（0 幀等待），避免不相關的 UI 互動被慢頁卡住；`BrowserWindow::resize` 先呼叫 `BrowserView::resize` 送出新尺寸 root 幀再送 `DisplayMsg::Resize`，由 FIFO channel 因果保證 `Display::draw_and_swap` 必定看見匹配的 pending root 幀。
  - `headless.rs`（`crates/shell/src/headless.rs`）：沿用 `Display` 回傳的 activated token 清單觸發 `on_first_frame` / `on_frame_token` 並僅於 root 實際激活時更新 `drawn_token` 與 `first_copy`；當 `display.has_pending_surfaces()` 時，記錄下一次真實 16.67 ms 間隔並將 `events.recv_timeout` 縮短至該 tick，不綁定在 0 ms 虛擬 `BeginFrame` 迴圈上。
- **父端 `ParentLocalSurfaceIdAllocator` 下放（已決定的事項第 4 條）**：
  - 改放在 `renderer` 的 `FrameView`（`RemoteFrameSurfaceState`，以 `RemoteFrameToken` 為鍵，而非原先預想的 `dom_js`；將生命週期同步狀態集中在 `FrameView` 可讓 `dom_js` 維持引擎／DOM 單純職責，不把 compositor 同步狀態塞進 V8 層）：收到 `SetRemoteFrameSurface { remote, surface_id: Some(id) }` 時初始化或重設其 `ParentLocalSurfaceIdAllocator`（`EmbedToken` 或 `FrameSinkId` 變更時標記 `force_reallocate = true`，確保併發 resize 立即以新 token 推出；重複 `sync_remote_frames` 時保留父端已推進的序號不回退）。
  - 在 `FrameView::update_all_lifecycle_phases(..., sync_remote_visuals: bool)`（`crates/renderer/src/frame_view.rs`）的 `update_pre_paint()` 之後、`paint()` 之前，當 `sync_remote_visuals == true`（`ActiveRoot::update_document_rendering` 傳 `true`，斷點暫停的 `devtools.rs` 重繪傳 `false`）時呼叫 `advance_remote_frame_visuals()`：
    - 計算每個 remote `<iframe>` 的物理 `physical_size`（以 `snap_subframe_physical_size` 對齊 Browser 的 `clamp_round` 與 `MAX_TEXTURE_SIZE`）、`dsf`、`viewport_intersection`、`visible`、`scrolling_disabled`。
    - 若實體 `(physical_size, dsf)` 改變、或 `force_reallocate` 為真、或當前序號為 `0` 且尺寸非空，父端 allocator 當場推進 `N → N+1`，立即更新該遠端 frame 的 `SurfaceId` 與是否需要 activation dependency（僅當 `visible && !viewport_intersection.is_empty() && !physical_size.is_empty()` 才設 `deadline_in_frames = Some(4)`，離屏／節流／空尺寸子頁設 `None` 避免拖慢父頁），並暫存待發的 `SynchronizeChildVisualProperties { ..., local_surface_id: Some(new_lsid) }`。
    - 緊接著的 `paint()` 與 `PaintArtifactCompositor::update()` 在同一拍 Frame #1 就產出含新 `SurfaceRange`（同 token 下界 `seq = 0`）與 `activation_dependency` 的 `Layer::Surface`。
    - `ActiveRoot::update_document_rendering` 在呼叫 `layer_tree_host.commit(promises)` **之前**透過 `take_pending_child_visual_sync()` 先將 `SynchronizeChildVisualProperties` 送給 Browser，讓子端儘早啟動渲染；非 lifecycle 路徑（例如僅 `UpdateVisualProperties` 變動 `viewport_intersection`/`throttled` 或 `SwapLocalToRemote`）則走 `FrameView::propagate_remote_frame_intersections()` 送出 `local_surface_id: None`。
  - Browser `WebContents::synchronize_child_visual_properties`：
    - 驗證 `local_surface_id` 的 `embed_token == current.embed_token` 且 `parent_sequence_number >= current.parent_sequence_number`（若屬跨站切換前的舊 token，只更新 `ChildReportedGeometry`、忽略舊 `lsid` 且不誤殺父行程；若序號倒退則忽略且不於舊 id 下覆寫 `viewport_size`/`dsf`；將 `child_sequence_number` 清為 `0` 並以 `ParentLocalSurfaceIdAllocator::update_from_parent` 單調合併）；合規時直接更新 `current.visual_properties` 並轉發 `UpdateVisualProperties` 給子端，**不再回推 `SetRemoteFrameSurface` 給父端**；`local_surface_id: None` 則僅更新 `viewport_intersection`／`throttled`／`scrolling_disabled`。
    - `WebContents::resize` 在 `dsf_changed` 時僅通知主 local root（由父→子逐層下推），避免 Browser 與父端雙寫 `parent_sequence_number`；尚在導覽中的 `speculative` 子節點則由 Browser 透過 `apply_speculative_child_visual_properties` 以其獨立 `EmbedToken` 轉發最新幾何與 DSF。
    - `WebContents::request_visual_state` 保留既有波次收斂安全網，但因 resize 不再回推 `SetRemoteFrameSurface` 且不標記父端 dirty，不再觸發多餘父端補波。

### 測試

- **單元與整合測試（每個改到的 crate 皆跑 mutation test）**：
  - `protocol`：`SurfaceRange`、`ParentLocalSurfaceIdAllocator` 單調性與溢位邊界、`CompositorFrame::check` 擋超量 `activation_dependencies`／超大 `deadline_in_frames`／倒序同 token `SurfaceRange`。
  - `viz`：
    - `SurfaceManager` 多版本保留上限 4 與最舊驅逐、子早於父提交（`C(2)` 先到、`P(1)` 仍命中 `C(1)`）、同 token 原地替換、換 token 清舊；
    - 4 幀 deadline 精確計數、連續取代 pending 繼承剩餘 deadline 不餓死、`InvalidateFrameSinkId` / `UnregisterFrameSinkHierarchy` / 換 token 提早解鎖、多層連鎖啟用（`Root → Parent → Child`）；
    - `SurfaceAggregator` 與 `HitTestAggregator` 同步解析 fallback／primary、`EmitGutterQuadsIfNecessary` 右／下條狀幾何（含旋轉／圓角／offscreen pass）、半透明子頁零雙重混色、`(SurfaceId, ResourceId)` 與 `PassKey` 防碰撞；
    - `Display::resize` 於 root pending 期間延後重繪、`on_frame_token` 僅於 activation 觸發；
    - `VizCompositorThread` 在無 client 請求 `BeginFrame` 時仍能於 4 幀後喚醒並啟用。
  - `compositor`、`paint`、`renderer`、`browser`：
    - `paint` 擷取深色主頁、有底色 OOPIF、半透明與全透明 OOPIF 的 `gutter_color`；
    - `FrameView` 在 `PrePaint → Paint` 單拍產出帶 `N+1` 的 `SurfaceRange` 與 `activation_dependency`，離屏節流 iframe 不加依賴；
    - Browser 拒收倒序／舊 token 不誤殺、不回推 `SetRemoteFrameSurface`、DSF 逐層下推、`speculative` 並存、`SinkAuth` 擋偽造 `activation_dependency`。
- **端對端與情境測試**：
  - `shell` 雙模式（in-process + multi-process）像素測試：頂層視窗與 OOPIF 放大／縮小、深色背景與帶底色子頁逾時 gutter 驗證、連續高速 resize、`A→B→A` 嵌套與子行程崩潰恢復。
  - `tests/scenarios/oopif-resize.txt`（搭配 `tests/scenarios/pages/oopif-resize-parent.html`、`oopif-resize-child.html`）驗證跨行程 OOPIF 動態放大與頂層視窗窄／寬縮放，並跑完 headless 與 `python3 scripts/test.py scenarios --window` 目視檢核截圖（所有驗收結果見 `progress.md`）。
- **只靠手動確認的部分**：真視窗高速拖拉調整大小的體感流暢度（記於 `progress.md` 與 `docs/test-gaps.md`）。

### 分階段

1. **第 1 段（`protocol::viz` + `viz` 核心底座）**：
   - `SurfaceRange`、`ParentLocalSurfaceIdAllocator`、`CompositorFrameMetadata` 欄位與 `check()`／`SinkAuth` 檢核；
   - `SurfaceManager` 多版本（上限 4＋單一 pending＋繼承剩餘 deadline）、`SurfaceDependencyTracker`（4 幀＋無 `BeginFrame` 喚醒＋提早解鎖）、`resolve_surface_range()` 共用於 `SurfaceAggregator` 與 `HitTestAggregator`、`EmitGutterQuadsIfNecessary`、activation 驅動 `on_frame_token` 與 root pending 延後重繪；
   - 完成 `protocol`、`viz`、`browser::render_process_host` 單元測試與 mutation test。
2. **第 2 段（`compositor` + `paint` + `shell` 頂層視窗同步與 `headless.rs`）**：
   - `SurfaceLayer` 改用 `SurfaceRange` 與 `deadline_in_frames`、`LayerTreeHostImpl` 產出依賴與 `gutter_color`；
   - `paint` 擷取 `canvas_background` 傳遞為 `gutter_color`；
   - `BrowserView`／`WebContents` 頂層改用 `ParentLocalSurfaceIdAllocator` 與 `SurfaceRange`；`headless.rs` 支援真實 16.67 ms deadline tick 與 activated `drawn_token`；
   - 完成 `compositor`、`paint`、`shell` 測試與 mutation test。
3. **第 3 段（父端 `ParentLocalSurfaceIdAllocator` + OOPIF 零閃動 + 驗收收尾）**：
   - 父 `renderer` 於 `PrePaint → Paint` 推進子 `LocalSurfaceId`、離屏節流免依賴、Browser 驗權直轉與 DSF 逐層下推、簡化 `request_visual_state` 補波；
   - 雙模式像素測試、headless 與 `--window` 情境驗收、mutation test、更新 `docs/limitations.md`（移除舊條目）與 `docs/architecture.md`。

## 缺點

- **每 sink 最多多保留 3 份舊版 active `Surface` 的 GPU tile 引用**：在短時間連續 resize 期間，最多同時鎖住 4 代 `SharedImageHandle`（非 resize 期間同 `LocalSurfaceId` 原地替換，不佔額外版本槽位）。
- **極慢頁面會有最長 4 幀（約 66.7 ms）的視覺延遲**：對超過 4 幀仍交不出新尺寸的頁面，畫面會延後最多 4 幀才更新並以 gutter 補齊；實務上與 Chrome 桌面版體驗一致，且連續拖拉期間因繼承剩餘 deadline 不會累積延遲。
- **父端持有子 `LocalSurfaceId` 狀態增加跨行程同步複雜度**：需謹慎維護 `EmbedToken` 單一所有權（Browser 獨佔）與跨站 `Remote → Remote` 切換時的舊 token 寬容處理。
- **`headless.rs` 若遇到永遠不回幀的跨行程依賴會多等約 67 ms**：正常測試子幀幾毫秒內即到達不受影響，僅故意不回幀的逾時測試會走到 67 ms deadline。

## 理由和其他做法

四項核心選擇的完整選項分析見 `details.md` 的「設計選項完整比較」，摘要如下：

- **為何不採無上限 `SurfaceReference` 全圖 GC（1B）或只留 1 active（1C）**：1C 無法避開「子比父早到」覆寫舊幀的閃白競態；1B 複雜度高且 machopo 目前無多獨立 Viz client 跨多代凍結需求，加上 Viz 在 Browser 行程內，有界上限 4 更能防範惡意 renderer 耗盡 GPU 記憶體，且未來仍可在 `SurfaceManager` 內部無痛升級為 1B。
- **為何 `headless.rs` 不關閉 activation（2B）**：若關閉則 headless 測試與真實視窗狀態機分叉、測不到同步激活；以真實 16.67 ms 間隔僅在 `has_pending_surfaces()` 時倒數（2A），對正常測試零耗時又能兼顧不誤燒、不卡死。
- **為何不拉伸 fallback（3C）且不沿用寫死底色（3B）**：拉伸會導致桌面拖拉文字嚴重變形；直接沿用寫死白底／透明會讓深色頁面閃白、不透明 OOPIF 露洞；獨立 `gutter_color` 只增約 15 行 `paint` 擷取即可同時解掉深色頁、不透明 OOPIF 與半透明防雙重混色。
- **為何必須下放 `ParentLocalSurfaceIdAllocator`（4A 而非 4B）**：若維持 Browser 端分配，父端送出 Frame #1 時尚不知道新序號 `N+1`，根本無法宣告 `activation_dependency`，OOPIF 仍必現 1–2 幀 gutter；下放父端亦正是 [RFC 0144](../0144-oopif-compositing/README.md) 決策 3 預先拍板的方向。

## 先例

**Chromium / Blink / cc / Viz**（對照表與原始碼對應見 `details.md`）：

- **照做**：`viz::SurfaceRange`（`start` + `end`）、`viz::ParentLocalSurfaceIdAllocator`（頂層在 Browser／UI、子層下放 Blink `RemoteFrameView::PropagateFrameRects` 於 `PrePaint → Paint` 之間推進，Browser `CrossProcessFrameConnector` 獨佔配發 `EmbedToken`）、預設 4 幀 `kDefaultActivationDeadlineInFrames`、`DeadlinePolicy::UseExistingDeadline`（新 pending 繼承剩餘 deadline 防連續拖拉餓死）、`SurfaceDependencyTracker` 訂閱 `BeginFrameSource` 防無 client 請求時卡死、`SurfaceAggregator::EmitGutterQuadsIfNecessary`（桌面不拉伸，以 `DocumentBackgroundColor` 畫最多 2 條 gutter quad）、`HitTestAggregator` 共用 `SurfaceRange` 解析、`OnFrameTokenChanged` 對齊 `Surface::ActivateFrame`、`DisplayScheduler` 於 root pending 期間延後重繪。
- **不照做**：不實作完整的 `SurfaceReference` 全圖 GC 與 `SurfaceAllocationGroup`（以每 sink 上限 4 的 `active` 佇列＋單一 `pending` 替代，保留日後升級空間）；不實作 `ChildLocalSurfaceIdAllocator`。

## 已決定的事項

2026-12-02 逐條確認（全部 4 項）：

1. **決策 1：選 1A——`SurfaceManager` 每 sink 保留有界 `active` 佇列（上限 4，同 `EmbedToken`；換 token 立即清舊）＋最多 1 個 `pending`（取代時繼承剩餘 deadline）**（2026-12-02，使用者決定）。
   - 選什麼：以 `SinkSurfaces { active: VecDeque<Surface>, pending: Option<PendingSurface> }` 管控每 sink 版本，上限 `MAX_ACTIVE_SURFACES_PER_SINK = 4`；新 pending 取代舊 pending 時繼承剩餘 deadline；`manager.image` 改查已解析 `&Surface`，`SurfaceAggregator::resource_ids` 與 `PassKey` 升格納入 `SurfaceId`，並與 `HitTestAggregator` 共用 `resolve_surface_range()`。
   - 不選什麼：不選完整 `SurfaceReference` 全圖可達性 GC（1B，記為「之後的可能」），不選僅留 1 active + 1 pending（1C，無法防子頁早於父頁到達覆寫舊幀）。
   - 理由：兼顧「子早於父」正確性、連續拖拉不凍結、Browser 內嵌 Viz 的嚴格 GPU 記憶體上限與 `SurfaceId` 鍵值防碰撞；協定層與 Chromium 一致，未來升級 1B 僅侷限於 `SurfaceManager` 內部。
2. **決策 2：選 2A——預設 4 幀 deadline、協議上限檢查、無 `BeginFrame` 喚醒、root pending 延後重繪、`on_frame_token` 對齊 activation，且 `headless.rs` 以真實 16.67 ms 間隔啟用同一套 activation 狀態機**（2026-12-02，使用者決定）。
   - 選什麼：`DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES = 4`、`CompositorFrame::check` 封頂（最多 16 幀、64 依賴）與 `SinkAuth` 驗權；`Display::has_pending_surfaces()` 主動驅動 `VizCompositorThread` 16.67 ms tick；sink 失效／撤銷 hierarchy／換 token 立即解鎖；root pending 期間延後 `Display::resize` 重繪；`on_frame_token`/`on_first_frame` 改於 activation 觸發；`headless.rs` 共用完整 activation 機制但以真實 16.67 ms 計時推進 deadline（不綁 0 ms 虛擬迴圈）並追蹤 root activated `drawn_token`。
   - 不選什麼：不選在 `headless.rs` 關閉 activation 等待（2B，會造成 headless 與視窗行為分叉且測不到同步激活）。
   - 理由：對正常測試零耗時、徹底避免無 `BeginFrame` 死鎖與 0.1 ms 誤燒 flaky，同時讓所有執行模式共用同一套狀態機。
3. **決策 3：選 3A——不拉伸，實作 `EmitGutterQuadsIfNecessary`（右／下最多 2 條 `SolidColor` quad）並從 `paint` 擷取 CSS canvas 背景色作為獨立 `gutter_color`**（2026-12-02，使用者決定）。
   - 選什麼：從 `paint` 的 `canvas_source` 擷取背景色寫入 `CompositorFrameMetadata::gutter_color`（主頁疊白底、子頁保留透明）；`SurfaceAggregator` 只針對 `quad.rect \ child_rect` 發送最多 2 張 `Material::SolidColor` quad，不改動 `child_rect` 內部 `root_background_color` 行為。
   - 不選什麼：不選沿用寫死白底／透明（3B，深色頁與不透明 OOPIF 逾時觀感差），不選拉伸舊圖填滿（3C，桌面拖拉文字變形）。
   - 理由：視覺與桌面 Chrome 一致，免改 GPU shader，且徹底避開半透明子頁在 `child_rect` 內雙重混色。
4. **決策 4：選 4A——落實 [RFC 0144](../0144-oopif-compositing/README.md) 決策 3，將 `ParentLocalSurfaceIdAllocator` 下放父端並統一 `SurfaceRange`**（2026-12-02，使用者決定）。
   - 選什麼：`protocol::viz` 新增共用 `ParentLocalSurfaceIdAllocator` 與 `SurfaceRange`，統一 `BrowserView`、`WebContents` 與父 `renderer`；父端於 `PrePaint → Paint` 之間推進子 `parent_sequence_number` 並隨 `SynchronizeChildVisualProperties` 上報，Frame #1 直接宣告 `SurfaceRange` 與 `activation_dependency`（僅限可見、非節流且非空子 frame）；Browser 獨佔 `EmbedToken` 配發、驗 token 與單調性直轉子端（不再回推 `SetRemoteFrameSurface`）、DSF 由父→子逐層下推、`speculative` 升格前維持 Browser 獨立 token 轉發、簡化 `request_visual_state` 補波。
   - 不選什麼：不選維持 Browser 端分配子序號（4B，父端 Frame #1 無法宣告依賴，無法消滅 OOPIF resize 第 1–2 幀 gutter）。
   - 理由：唯一能讓 OOPIF resize 在單一往返內達到零 gutter 同步的架構，完全對齊 Blink + Viz。

## 待決定

無。

## 之後的可能

- **`SurfaceReference` 全圖可達性 GC（原選項 1B）**：未來若新增分頁縮圖預覽、跨作業系統視窗拖曳分頁交接、背景錄影（`FrameSinkVideoCapturer`）或 DevTools screencast（`Page.startScreencast`）等需要多個獨立 Viz embedder 跨多代長期釘住不同 `LocalSurfaceId` 的功能，可在 `SurfaceManager` 內部將上限 4 的 `active` 佇列升級為 `HashMap<SurfaceId, Surface>`＋`SurfaceReference` 參考圖 GC，協定層只需純新增參考註冊訊息，不破壞本份既有介面。
- **`ChildLocalSurfaceIdAllocator`**：若日後引入子端自行發起的視覺屬性變化（例如行動端可伸縮網址列、子頁自發 DSF 變更），可啟用 `LocalSurfaceId::child_sequence_number` 搭配子端 allocator。
- **`BrowserView` 60Hz 合併重繪與 `WebContents` resize 背壓**：對齊 Chromium `ui::Compositor` `BeginFrame` 節流與 `RenderWidgetHostImpl::visual_properties_ack_pending_`，在有未完成 resize 時暫緩推進下一號 `LocalSurfaceId` 並於每拍合併連續 `Resized`，讓快頁在連續拖曳視窗邊緣時維持 30–60 FPS 而非每拍被新尺寸超車落至 15 FPS（須兼顧 Windows `WM_ENTERSIZEMOVE` modal loop 與自動化 `SetBounds` 邊界，另開 RFC 處理）。
- **Windows DirectComposition（`DXGI_SCALING_NONE`）**：以 DirectComposition visual（`wgpu::SurfaceTargetUnsafe::CompositionVisual` 搭配 `WS_EX_NOREDIRECTIONBITMAP`）取代現行 `wgpu` HWND swapchain（`DXGI_SCALING_STRETCH`），徹底消除 Windows 上 4 幀等待期間的 DWM 拉伸並為硬體 overlay 鋪路（牽涉 Win32 COM `unsafe` 邊界與 lost device 生命週期，另開獨立平台 RFC）。
- **系統 VSync 對齊與 main thread commit deadline**：讓 `VizCompositorThread` 改由顯示器 VSync 驅動並加入 `DisplayScheduler` 繪製前 deadline，可進一步縮短 resize 端對端延遲（現有 `docs/limitations.md` 中「Compositor、layer 和 input」的對應限制）。

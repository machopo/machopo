# RFC 0155：流暢 Resize 管線底座（UI `BeginFrame` 合併、Resize 背壓、Commit Deadline 與可見區優先 Prepaint）

- 開始日期：2026-12-03
- 狀態：✅ 已完成：2026-12-04（收斂為純平台無關的零 `unsafe` 渲染管線底座；三平台原生視窗合成與真實 VSync 移至下一份 RFC，驗收結果見 `progress.md`）
- 進度和驗收：`progress.md`
- 細節：`details.md`

承接 [RFC 0151](../0151-resize-surface-sync/README.md)（「之後的可能」中的 UI 合併、resize 背壓與 commit deadline），補齊視窗邊緣與側邊欄連續拖拉調整大小時的平台無關渲染管線底座，在不新增任何 `unsafe` 程式碼的前提下消除 15 FPS 鎖死、縮短單幀延遲並降低同步 raster 壓力。

## 摘要

本份聚焦在與平台視窗合成正交的**純管線與排程底座**（零 `unsafe`、不綁特定平台 swapchain 實作）：

1. **UI 60Hz `BeginFrame` 合併與 `WebContents` resize 背壓（`1A` + `2A-1`）**：讓 `BrowserView` 的 `BROWSER_FRAME_SINK` 透過 Viz `BeginFrame` 合併連續的視窗 `Resized`、`ScaleFactorChanged` 與側邊欄拖曳（以 `EventLoopProxy` 喚醒，確保 Windows `WM_ENTERSIZEMOVE`、macOS `NSEventTrackingRunLoopMode` 與 Linux Wayland/X11 皆正常推進），並讓 `WebContents` 在主分頁上一版 `LocalSurfaceId` 尚未啟用前暫緩推進新序號（搭配 6 幀逾時與崩潰／換行程／隱藏重置），避免連續拖拉每拍超車 renderer 而鎖死在 4 幀 deadline（~15 FPS）。
2. **`ProxyImpl` BeginImplFrame commit deadline（`3A`）**：在視窗模式（`wait_for_all_pipeline_stages_before_draw == false`）的 `CompositorRunner` 加入動態短 commit deadline（`8 ms`，且有 compositor 捲動時切為 `IMMEDIATE` 立即出幀），讓快頁面在同一個 `BeginFrame` 內完成 commit、raster 並送出，把單頁 resize 與互動延遲縮短 1 幀（~16.7 ms），並避免慢頁捲動受 Windows 15.6 ms timer 粒度拖累。
3. **`FrameTokenChanged` 立即管線化補送與 `VizCompositorThread` 固定步進排程（`advance_interval`）**：當主分頁 `FrameTokenChanged` 解除背壓當下，立即呼叫 `WebContents::flush_deferred_resize()` 並更新根幀，消除單雙拍相位鎖死；`VizCompositorThread` 改採固定格點步進 `advance_interval`，消除 Windows 15.625 ms 預設 timer 粒度將 60 Hz 動畫與 4 幀 deadline 拖慢成 32 Hz 的漂移。
4. **可見區優先啟用（`NOW`）與可搶佔閒置分批 Prepaint（`SOON`）（`5B`）**：視窗模式 compositor 改採 `PrepareTilesMode::VisibleOnly`（`NOW`），保留完整 interest rect 既有 tile（縮小時不丟離屏快取），但只同步 raster 可見區立即啟用出圖；離屏預畫改由 `CompositorRunner` 在閒置且無進行中主幀／deadline 時依距視口近至遠分批執行 `PrepaintChunk`（`SOON`），並於視窗縮放 commit 後加上 64 ms 閒置防抖（捲動時立即清除），避免連續拖曳期間與主路徑爭搶 Viz 上傳通道。

**收斂調整（2026-12-04）**：原實作過程中曾嘗試三項針對單一 `wgpu` swapchain 的過渡優化——Windows DX12 `DxgiFromVisual` + `WS_EX_NOREDIRECTIONBITMAP`（`4A`）、全平台 `desired_maximum_frame_latency = 1`（`6A`）與閒置首拍立即直發雙路徑（`7B`）。經 Windows 11、macOS 與 Linux 實機驗證後，確認三平台要達到與原生瀏覽器比肩的拖曳流暢度，本質上需要讓 **Viz 呈現輸出與三平台原生視窗合成器及真實顯示器 VSync 接軌**（macOS `CAMetalLayer` + `DisplayLink`、Linux Wayland `wl_surface.frame` + subsurface、Windows DirectComposition 多層樹 + `SetSourceSize`）。為避免在單一 `wgpu` swapchain 假設上留下僅限單平台的過渡補丁與雙路徑複雜度，本份於 2026-12-04 撤回 `4A`、`6A`、`7B`，收斂為純平台無關的管線底座後結案，並將三平台原生視窗合成與真實 VSync 獨立排入下一份 RFC。

## 動機

開始時現況（2026-12-03，`main` `4dffb271`；逐檔盤點與各平台事件迴圈分析見 `details.md`）：

1. **無 UI 合併且無 `WebContents` 背壓，連續拖拉鎖死在 ~15 FPS**：
   - `crates/shell/src/window.rs` 每收到一次 `WindowEvent::Resized`（滑鼠拖拉時每秒 125 次以上），就同步呼叫 `BrowserWindow::resize` → `BrowserView::resize`（`crates/shell/src/browser_view.rs`）；拖拉側邊欄（`resize_sidebar`）每收到一次 `CursorMoved` 亦同。
   - 每次事件都在 UI 執行緒同步重排、重畫、`vello_cpu` raster Chrome 圖層、推進 `BROWSER_FRAME_SINK` 與 `WebContents` 的 `LocalSurfaceId`（`crates/browser/src/web_contents.rs`），並向 renderer 連發 `RendererMsg::UpdateVisualProperties`。
   - 等到 renderer 交回 `Tab(N)` 時，Viz 中 `BROWSER_FRAME_SINK` 的 pending root 幀早已被後續滑鼠事件推到依賴 `Tab(N+8)`，導致 `Tab(N)` 永遠無法提前解除 pending；每一輪都撞滿 4 幀（66.7 ms）deadline 才被迫刷新一次，體感鎖死在 ~15 FPS。
2. **視窗模式沒有 main-thread commit deadline，每次 resize 白等一整幀（+16.7 ms）**：
   - `crates/shell/src/browser_window.rs` 設定 `wait_for_all_pipeline_stages_before_draw: false`，`ProxyImpl::begin_frame`（`crates/compositor/src/proxy_impl.rs`）發出 `BeginMainFrame` 後立刻呼叫 `draw_or_answer()` 回覆 `DidNotProduceFrame`。
   - 即使快頁面在 2–5 ms 內就完成 layout、paint、commit 與 raster，compositor 仍乾等到下一個 16.67 ms `BeginFrame` 才送給 Viz。單頁 resize 硬性至少 2 幀（~25–33 ms），帶 OOPIF 更達 4 幀（~50–67 ms），極易撞滿 4 幀同步 deadline。
3. **單執行緒同步 raster 整塊 interest rect 拖長單幀耗時**：
   - 視窗縮放與動畫每次 commit 同步重畫整個 interest rect（含大量離屏 tile），在 `about:demo` 等中量頁面上單幀 `TileManager::PrepareTiles` 達 11–20 ms，頻繁超時 8 ms commit deadline。

**目標**

1. 輕中量網頁連續拖拉視窗邊緣與側邊欄時，不再每拍超車 renderer 或鎖死在 15 FPS，UI 執行緒每拍最多重畫一次 Chrome，且單頁主線背壓不餓死 OOPIF 同步。
2. 單一 `BeginFrame` 內能完成渲染的頁面，於同一幀內 commit、raster 並送出，不再無故晚一幀；同時不犧牲慢頁面的 compositor 捲動流暢度（包含 Windows 15.6 ms timer 精度下）。
3. 視窗模式同步 raster 只阻擋可見區（`NOW`）以壓低單幀關鍵路徑耗時，離屏捲動緩衝（`SOON`）改於閒置分批背景補畫且不與連續縮放搶通道。
4. 保持零新增 `unsafe`、不改動 `wgpu` 跨平台預設 swapchain 政策，並確保自動化（`Browser.setWindowBounds`、`test.py scenarios`、`scenarios --window`、headless reftest）與 Wayland `request_inner_size`／`ASKED_SIZE_KEPT` 行為完全不退步、不 flaky。

**不在範圍內（移入下一份「Viz 平台視窗合成與真實 VSync」RFC）**

- **三平台原生視窗合成器接軌與消除邊緣拉伸**：包含 macOS 自有 `CAMetalLayer`（`kCAGravityTopLeft`、`contentsScale`、主題底色）與 `CVDisplayLink`/`CADisplayLink`、Linux Wayland `wl_surface.frame` callback 與 `wl_subsurface`/`wp_viewport`、Windows DirectComposition 多層 visual 樹（純色底色層 + 內容層）與超額配置 swapchain（`IDXGISwapChain2::SetSourceSize`），以及各平台獨立量測的 `desired_maximum_frame_latency` 策略。
- **系統真實 VSync 與高刷新率（120Hz+）排程**：`VizCompositorThread` 暫維持 60Hz `BEGIN_FRAME_INTERVAL`（16.667 ms）搭配 `advance_interval` 固定步進。
- **非同步多執行緒雙樹 `TileManager` 或 GPU raster（`vello_gpu`）**：大頁面或高 DPI 下單幀可見區 CPU raster 超過 16 ms 屬於 [RFC 0095](../0095-vello-gpu/README.md) 與 [RFC 0096](../0096-raster-speed/README.md) 的範疇。
- **Windows 高解析度全域 timer（`timeBeginPeriod(1)`）**：屬於獨立的平台 timer 議題（見 `docs/limitations.md` 的「平台和建置」）。

要解決的 `docs/limitations.md` 的限制：

- 「Compositor、layer 和 input」中「不等 main thread 的模式（視窗）沒有 deadline：main thread 的結果一律晚一個 frame 才畫出來，即使它在那個 frame 裡就 commit 了」那一條（已刪除），並更新 `transform: scale()` 動畫條目說明視窗模式已採可見區優先與閒置分批預畫。
- 「Viz、GPU 和記憶體」中「連續拖曳視窗邊緣調整大小的手感尚未節流與整合 DirectComposition……」改寫為精確反映現況：管線合併與背壓已完成，剩下的限制為三平台原生視窗合成器與真實顯示器 VSync 尚未接軌。

## 設計概要

對使用者而言：

- **拖拉視窗邊緣與側邊欄**：拖動過程中 UI 執行緒不再被高頻滑鼠事件塞滿，也不再因每拍超車 renderer 而每 4 幀才跳一格；連續拖曳時單幀可見區繪製成本大幅下降。
- **一般互動與網頁更新**：點擊、鍵盤輸入、resize 與 rAF 動畫在快頁面上少等 1 幀（約少 16.7 ms 延遲）；頁面 JS 卡住時，compositor 滾輪捲動依然立刻回應、不被 commit deadline 拖慢。

對維護 `shell`、`browser`、`compositor`、`viz` 的開發者而言：

- `BrowserWindow` 區分互動式排程 resize（`schedule_resize`，按 Viz `BeginFrame` 合併）與立即生效 resize（`resize`，供初始化與自動化 `SetBounds` 使用）；`BrowserView` 透過 `SingleThreadProxy` 既有的 `set_needs_begin_frame` 訂閱 Viz `BeginFrame`。
- `WebContents` 維護單一主分頁的 resize 背壓狀態（目標 `(size, scale)` 與待確認 `LocalSurfaceId`），在 Viz 啟用該 `LocalSurfaceId`（或 6 幀安全逾時／換行程／崩潰／隱藏）後才送出下一個尺寸，且在 `FrameTokenChanged` 解除當下由 `BrowserView::on_contents_event` 立即管線化補送。
- `CompositorRunner` 在等待任務時納入各 `ProxyImpl` 的最早 commit deadline 與延後預畫時刻，於收到 `Commit`、`BeginMainFrameAborted` 或 compositor 捲動時提前結束等待，並於空閒且無進行中 deadline 時以可搶佔切片執行 `prepaint_tiles_chunk()`。

## 詳細設計

完整狀態機、跨平台風險矩陣與設計選項比較見 `details.md`，以下為最終收斂後的實作重點。

### 1. 第 1 段：UI 60Hz `BeginFrame` 合併與 `WebContents` Resize 背壓

主要檔案：`crates/protocol/src/viz.rs`、`crates/viz/src/thread.rs`、`crates/browser/src/web_contents.rs`、`crates/shell/src/browser_view.rs`、`crates/shell/src/browser_window.rs`、`crates/shell/src/window.rs`、`crates/shell/src/windowless.rs`。

- **UI `BeginFrame` 合併（已決定的事項第 1 條：`1A`）**：
  - `BrowserView` 一律向 Viz 註冊 `BROWSER_FRAME_SINK` 的 `BeginFrameObserver`，其 `on_begin_frame` 經由 `BrowserWindow` 注入的喚醒回呼送回 UI 執行緒（`window.rs` 走 `EventLoopProxy::send_event(ShellEvent::UiBeginFrame)`；`windowless.rs` 走 `select!` 監聽的 channel）。
  - 互動式視窗 `WindowEvent::Resized`（非自動化 `self.resized` 等待中）、`WindowEvent::ScaleFactorChanged` 與側邊欄拖曳（`resize_sidebar`）不直接重畫，而是將目標 `(size, scale)` 或 `sidebar_width` 合併進待處理槽位並呼叫 `compositor.set_needs_begin_frame(true)`；這同時讓視窗啟動期間平台重播的過期尺寸 burst（例如 Windows `winit` 重播 `CreateWindowExW(CW_USEDEFAULT)` 後立即送出請求尺寸）天然合併抵銷，完全不進入 renderer 或 Viz。
  - 因 `VizCompositorThread` 在閒置超過 16.67 ms 後收到 `SetNeedsBeginFrame(true)` 會於 `now >= next_begin_frame` 當場派發首拍，**拖拉開始的第一個事件零額外整拍延遲**，後續事件則在每 16.67 ms 合併成一次 chrome 重排／raster 與一次 `DisplayMsg::Resize`（維持 Wayland `configure` 與 Vulkan swapchain 同步，不跟 renderer 背壓互相卡死）。
  - 自動化 `Input::SetBounds`（含 Wayland `request_inner_size` 同步回傳 `Some(applied)` 與 `self.resized` 等待中之 `Resized`）、視窗初始 `0×0 → initial_size` 與側邊欄拖曳放開滑鼠，走立即路徑（同步清空待處理槽位並繞過背壓），確保自動化與情境測試零延遲、零競態。
- **`WebContents` resize 背壓（已決定的事項第 2 條：`2A-1`）**：
  - 擴充 `BeginFrameObserver::on_frame_token` 與 `ContentsEvent::FrameTokenChanged` 一併帶回 `ActivatedSurface.local_surface_id`（Viz 端已在 `ActivatedSurface` 持有該欄位，零新 IPC 訊息）。
  - `WebContents::resize_interactive` 維護單一在途背壓：
    - 無 pending 時立刻推進 `ParentLocalSurfaceIdAllocator` 並送 `UpdateVisualProperties`；有 pending 時僅覆寫 `desired_resize`，**不推進 `LocalSurfaceId`、不發 `UpdateVisualProperties`**（`BrowserView` 該拍提交的新 chrome 幀仍嵌入舊 pending `SurfaceRange`，並在 web view 的 `bounds` 或 `scale` 變更時維持 `deadline_in_frames = Some(4)` 繼承 Viz 剩餘等待幀數，避免因序號未推進而提早打斷 `Tab(N)` 同步；純 Chrome 重繪因 `bounds` 未變仍維持 `None`）。
    - 當主分頁 `FrameSinkId` 的 `FrameTokenChanged` 帶回同 `EmbedToken` 且 `>= pending_lsid` 的 `LocalSurfaceId` 時解除 pending；若 `desired_resize` 仍待送，`BrowserView::on_contents_event` **當下立即**呼叫 `flush_deferred_resize()` 並透過 `self.update()` 更新根幀嵌入的 `SurfaceRange`（對齊 Chromium `RenderWidgetHostImpl::OnRenderFrameMetadataChangedAfterActivation` 立即呼叫 `SynchronizeVisualProperties`），讓下一版尺寸趕在緊接而來的 `BeginFrame` 之前送達 renderer，避免單雙拍相位鎖死，同時確保滑鼠停手後尾幀必達。
    - **防卡死安全網**：(a) 分頁隱藏（`set_visible(false)`）、`RendererGone`、`replace_renderer` 或自動化立即 `resize` 時一律清空 pending；(b) 每個 UI `BeginFrame` 遞減 pending 剩餘 tick（上限 `MAX_RESIZE_BACKPRESSURE_FRAMES = 6`，約 100 ms，略大於 Viz 4 幀 deadline），歸零即由 `on_ui_begin_frame` 強制放行最新目標尺寸，避免卡死或 `render_blocked()` 頁面永遠收不到最終尺寸。
    - 頂層背壓只看**主分頁** `LocalSurfaceId`，不額外阻塞於慢 OOPIF（跨站子頁沿用既有的 4 幀 deadline + gutter 獨立追趕）。

### 2. 第 2 段：`ProxyImpl` BeginImplFrame Commit Deadline

主要檔案：`crates/compositor/src/layer_tree_host.rs`、`crates/compositor/src/proxy_impl.rs`、`crates/compositor/src/proxy_main.rs`、`crates/renderer/src/render_thread.rs`。

- **動態模式 Commit Deadline（已決定的事項第 3 條：`3A`）**：
  - `LayerTreeSettings` 新增 `begin_impl_frame_deadline: Option<Duration>`（`headless` 維持 `wait_for_all_pipeline_stages_before_draw: true`；視窗與 windowless 在 `render_thread` 啟用 `Some(Duration::from_millis(8))`）。
  - `ProxyImpl::begin_frame` 在 `starts_main_frame && !wait_for_all_pipeline_stages_before_draw` 時：
    - 若 `self.needs_redraw` 已為真（代表 compositor 端剛捲動或已有待畫內容）或無設定 deadline：採 `IMMEDIATE`，立即 `draw_or_answer()`。
    - 否則進入等待：`begin_frame_pending = true`、`commit_deadline = Some(now + deadline)`。
  - **提前結束等待的三種事件**：
    1. `ProxyImpl::commit` / `begin_main_frame_aborted` 到達：清除 `commit_deadline` 並執行 `finish_begin_frame()`——快頁面當拍直接 `draw_and_submit()`，不受 Windows 15.6 ms timer 粒度影響。
    2. 等待期間收到 compositor 捲動（`did_scroll()`）、隱藏或 GPU context lost：立刻將 `commit_deadline` 升級為 `IMMEDIATE` 並 `finish_begin_frame()`，確保捲動零延遲。
    3. `CompositorRunner::run` 以各 `ProxyImpl` 最早的 `commit_deadline` 作為 `self.rx.recv_timeout(wait)` 上限；超時呼叫 `proxy.on_begin_frame_deadline()` 觸發 `finish_begin_frame()`（此時 `main_frame_in_flight` 仍為真，後續 `BeginFrame` 不會重啟主幀也不會重複等待 deadline，因此即使在 Windows 15.6 ms timer 下，卡死頁面也只觸發一次超時）。
  - 保留對 `ProxyImpl` 以顯式時間參數／`on_begin_frame_deadline()` 驅動的純同步單元測試介面，不依賴真實 `sleep`。

### 3. 第 3 段：`VizCompositorThread` 固定步進排程與 `FrameTokenChanged` 管線化

主要檔案：`crates/viz/src/thread.rs`、`crates/shell/src/browser_view.rs`。

- **`VizCompositorThread` 固定步進排程（`advance_interval`）**：
  - 2026-12-03 release `MACHOPO_TRACE` 揭露 Windows 15.625 ms 預設 timer 粒度會把 `after(now, 16_667 µs)` 每次進位至 `31.25 ms`，把 `VizCompositorThread` 的 `BeginFrame`（含閒置動畫）與 4 幀 `deadline_tick_at` 一併鎖死在 32 Hz（4 幀同步延遲拉長為 125 ms）。
  - `crates/viz/src/thread.rs` 改以 `advance_interval(scheduled, now, BEGIN_FRAME_INTERVAL)` 沿原固定格點推進（落後超過整拍才對齊 `now + interval` 防止補發風暴），在不引入 `timeBeginPeriod(1)` 或 `unsafe` 的前提下將 Windows 閒置與連續動畫／拖拉節奏拉回 ~60 Hz，同時作為未來真實 VSync 不可用（headless／X11）時的軟體計時器底座。
- **`FrameTokenChanged` 解除背壓當下立即管線化補送**：見第 1 段。

### 4. 第 4 段：可見區優先啟用（`NOW`）＋可搶佔閒置分批 Prepaint（`SOON`）

主要檔案：`crates/compositor/src/layer_tree_host_impl.rs`、`crates/compositor/src/proxy_impl.rs`、`crates/compositor/src/proxy_main.rs`。

- **可見區優先啟用與閒置分批補畫（已決定的事項第 4 條：`5B`）**：
  - `LayerTreeHostImpl` 新增 `PrepareTilesMode::{FullInterest, VisibleOnly, PrepaintChunk(usize)}`：
    - `VisibleOnly` 保留完整 `interest` 區域既有 tile（縮小視窗時不丟掉有效離屏快取），但只建立與同步 raster 與可見視口（含 filter 擴散）重疊的 tile，若離屏尚有未畫 tile 則設 `needs_prepaint = true`。
    - `PrepaintChunk(max_jobs)` 在 `active_tree` 上依 `assign_tile_memory` 的距視口近至遠順序每次最多 raster `max_jobs`（`raster_pool.num_threads().max(4)`）塊離屏 tile，發射 `TileManager::PrepaintTiles` trace span；單色預測在 release 不消耗批次額度；全部畫完或達 `tile_memory_limit` 即清除 `needs_prepaint` 防空轉。
  - `ProxyImpl` 在視窗模式（`!wait_for_all_pipeline_stages_before_draw`）於 `commit_at()` 改呼叫 `prepare_tiles_visible()`、捲動時呼叫 `prepare_tiles_visible_if_scrolled()`（headless／測試模式維持 `FullInterest`），並提供 `can_prepaint_at(now)`／`prepaint_ready_at()`／`prepaint_tiles_chunk()`。
  - **實測調校（64 ms 縮放後防抖）**：首次 release `MACHOPO_TRACE` 顯示不加防抖時 `CompositorRunner` 會在 60 Hz 連續拖曳兩幀間的 ~6 ms 空檔塞入 1,219 次 `PrepaintTiles`（上傳 7,347 塊隨即作廢的離屏 tile，拖出 9.67 ms Viz staging 尖峰）；加入 `PREPAINT_AFTER_RESIZE_DELAY = 64 ms` 縮放後閒置防抖（僅在 `is_pending_viewport_resize()` 成立時套用，初次載入不延遲、捲動時立即清除防抖）後，連續拖曳期間 `PrepaintTiles` 僅在停手後補畫，單幀 `PrepareTiles` 由 11–20 ms 壓至平均 ~4.3–4.5 ms（p95 ~7.8–8.0 ms）。
  - `CompositorRunner::run` 在 `try_recv()` 為空且無進行中 `commit_deadline` 時每次僅執行一個 `prepaint_tiles_chunk()` 切片後立刻回到迴圈頂部檢查訊息佇列，若處於防抖窗口則把 `prepaint_ready_at()` 納入 `recv_deadline` 喚醒。

### 測試

- **單元與整合測試（改到的 crate 皆跑 mutation test，結果見 `progress.md`）**：
  - `browser`：`WebContents` resize 背壓（單次即發、pending 期間合併覆寫不推進 `LocalSurfaceId`、同 token `>= pending_lsid` 激活解除並 flush 目標尺寸、舊 token／低序號不誤解、逾時強制放行、`RendererGone`／`replace_renderer`／`set_visible(false)` 清空、立即 `resize` 繞過背壓、OOPIF 不干擾主頁背壓）。
  - `shell`：`BrowserView` 連續多筆 `schedule_resize`／`ScaleFactorChanged`／側邊欄拖曳合併成單次 `BeginFrame` 合成與 `DisplayMsg::Resize`；啟動過期 burst 合併抵銷不送入 renderer／Viz；`FrameTokenChanged` 立即管線化補送 `desired_resize`；背壓逾時由 `on_ui_begin_frame` 強制放行；`SetBounds` 立即套用不延遲；windowless 迴圈收到 `UiBeginFrame` 正常推進。
  - `compositor`：`ProxyImpl` 與 `CompositorRunner` commit deadline（快頁同拍 `draw_and_submit`、慢頁超時 `DidNotProduceFrame` 且後續 `BeginFrame` 不重複卡等、已有 `needs_redraw` 時直接 `IMMEDIATE`、等待中收到捲動立即升級 `IMMEDIATE` 提前出幀、`begin_main_frame_aborted` 提前收尾），以及 `VisibleOnly` / `PrepaintChunk` / 64 ms 縮放後防抖 / `tile_memory_limit` 停止條件 / 隱藏與主幀在途保護。
  - `viz`：`ActivatedSurface.local_surface_id` 完整透傳至 `BeginFrameObserver::on_frame_token`；`advance_interval` 吸收粗粒度計時器超時不漂移且閒置後不補發風暴。
- **端對端與真視窗驗收**：
  - `python scripts/test.py scenarios`（含 `resize`、`oopif-resize`、`sidebar*`、`demo-busy`、`wheel`）與 `python scripts/test.py scenarios --window`（含 `gpu-crash`、`demo-busy`、`card-corners`、`resize`、`oopif-resize`、`sidebar*` 與 WARP 驗證，並檢視 `target/automation-results/` 截圖）。
  - `cargo test --workspace`、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`python scripts/sanity.py`。

### 分階段

1. **第 1 段（UI 60Hz `BeginFrame` 合併＋`WebContents` resize 背壓）**：完成 `protocol::viz`／`viz::thread` `LocalSurfaceId` 透傳、`WebContents::resize_interactive` 背壓狀態機與 `BrowserView`／`BrowserWindow`／`window.rs`／`windowless.rs` 合併排程。
2. **第 2 段（`ProxyImpl` BeginImplFrame commit deadline）**：完成 `LayerTreeSettings`、`ProxyImpl` 與 `CompositorRunner` 動態 `IMMEDIATE` / `REGULAR`（8 ms）commit deadline 與捲動／隱藏／context lost 搶佔。
3. **第 3 段（`VizCompositorThread` 固定步進排程與 `FrameTokenChanged` 管線化）**：完成 `advance_interval` 修正 Windows 32 Hz 漂移與 `BrowserView::on_contents_event` 解除背壓立即管線化補送 `desired_resize`。
4. **第 4 段（可見區優先啟用＋可搶佔閒置分批 Prepaint 與底座收斂）**：完成 `5B`（`VisibleOnly` / `PrepaintChunk` / 64 ms 縮放後防抖），並於跨平台實機驗證後撤回原本嘗試的 `4A`（Windows 單層 `wgpu` `DxgiFromVisual`）、`6A`（全平台硬設 `desired_maximum_frame_latency = 1`）與 `7B`（閒置首拍直發雙路徑），收斂為純平台無關的管線底座並完成全量回歸與突變測試驗收。

## 缺點

- **三平台原生視窗合成與真實 VSync 尚未納入本份**：Windows 仍走 `wgpu` 預設 DX12 HWND swapchain（等待同步期間 DWM 拉伸）、macOS 仍走預設 `CAMetalLayer`（`kCAGravityResize` 拉伸且未接 120 Hz `DisplayLink`）、Linux Wayland 仍走軟體 60 Hz 節拍與每次縮放重建 Vulkan swapchain；這些需於下一份「Viz 平台視窗合成與真實 VSync」RFC 以獨立平台呈現層徹底處理。
- **UI 執行緒與 Viz 之間多一條 `BROWSER_FRAME_SINK` `BeginFrame` 回呼**：互動 resize 變成經 Viz `BeginFrame` 合併的非同步路徑（閒置首拍由 Viz 立即派發，連續拖拉每 16.67 ms 合併一次），`BrowserView` 需清楚區分互動排程與自動化立即套用兩條入口。
- **主分頁在極慢頁面下可能短暫延後 1 拍收到最新尺寸**：背壓期間新尺寸會等上一版回來或安全逾時才送出，但正因如此才避免每拍超車導致鎖死在 15 FPS。
- **非捲動情境的極慢主執行緒首次超時在 Windows 上受 15.6 ms timer 粒度影響**：`recv_timeout(8 ms)` 實際可能約 15.6 ms 才醒來，不過僅影響該次慢主幀起頭（`main_frame_in_flight` 期間後續幀不再等，且 compositor 捲動一律走 `IMMEDIATE` 不受影響）。

## 理由和其他做法

完整選項比較見 `details.md` 的「設計選項完整比較」，摘要如下：

- **為何選 Viz `BeginFrame`（`1A`）而非 UI 執行緒 `WaitUntil` 節流（`1B`）**：`winit` 0.30 在 Windows `WM_ENTERSIZEMOVE` modal loop 期間不跑 `about_to_wait`／`ControlFlow::WaitUntil`，`1B` 會讓拖拉尾幀卡死直到放開滑鼠；`1A` 走 `EventLoopProxy` 在三個平台的拖拉模式皆活著，且與 Chromium `ui::Compositor` 同構。
- **為何選 Viz activation 帶 `LocalSurfaceId`（`2A-1`）而非 submission（`2A-2`）或新增 IPC（`2B`）**：無 OOPIF 時 `2A-1` 與 `2A-2` 同時刻觸發；有 OOPIF 時 `2A-1` 不會在 `Tab(N)` 尚等 `OOPIF(M)` 期間搶推 `Tab(N+1)` 餓死 OOPIF 同步；相較 `2B` 則免去新的 Renderer→Browser IPC 與雙軌同步維護。
- **為何選動態模式短 deadline（`3A`）而非一律等固定 deadline（`3B`）或完整歷史估算器（`3C`）**：`3B` 在慢頁捲動時會於 Windows 15.6 ms timer 下拖垮捲動幀率；`3C` 複雜度高且現階段 8 ms 固定短 deadline 已足以讓快頁單幀提交、慢頁退回舊樹。
- **為何在收斂時撤回 `4A`、`6A`、`7B` 而改由下一份 RFC 做三平台原生視窗合成**：
  - `4A`（`wgpu` 單層 `DxgiFromVisual`）只處理 Windows 拉伸，macOS `CAMetalLayer`（`kCAGravityResize` + 無 `DisplayLink`）與 Linux Wayland（無 `wl_surface.frame` + 每拍重建 Vulkan swapchain）毫無改善，後續進入三平台原生視窗合成時 Windows 本身也會改由自有 DComp 樹取代。
  - `6A`（全平台硬設 `desired_maximum_frame_latency = 1`）未在 macOS Metal 與 Linux Vulkan `FIFO` 上個別調校，跨平台硬套容易在接近 VSync 邊界時增加 `get_current_texture()` 阻塞風險。
  - `7B`（閒置首拍直發雙路徑 `resize_coalescing_active`）是為軟體 60 Hz 固定 timer 硬擠出半拍延遲的狀態機，引入了 Windows 啟動過期 `WM_SIZE` burst 競態與額外 `BrowserWindow::on_contents_event` 鉤子；在換上真實高刷 VSync 與原生視窗合成後得不償失，回歸單一乾淨的 `BeginFrame` 合併路徑即可天然抵銷啟動 burst。

## 先例

**Chromium / Blink / cc / Viz**（對照表見 `details.md` 的「Chromium 類別對照」）：

- **照做**：`ui::Compositor` 訂閱 Viz `BeginFrame` 合併重繪；`content::RenderWidgetHostImpl::visual_properties_ack_pending_` 背壓並於 `OnRenderFrameMetadataChangedAfterActivation`（對應 Viz surface activation 攜帶 `LocalSurfaceId`）解除並立即呼叫 `SynchronizeVisualProperties`，於 crash／swap／hide 重置；`cc::Scheduler` 的 `BeginImplFrameDeadlineMode::{IMMEDIATE, REGULAR}` 與捲動搶佔；`cc::TileManager` 區分可見區 `NOW` 與離屏預畫 `SOON` 並依距視口近至遠分批補畫。
- **不照做（留待後續 RFC）**：不實作 `cc::CompositorTimingHistory` 動態估計 commit/raster 耗時（改用固定短 deadline 8 ms）；不於本份引入平台 `unsafe` 實作原生視窗合成（macOS `CALayerTree`/`CAMetalLayer` + `DisplayLink`、Windows DirectComposition 多層樹 + `IDXGISwapChain2::SetSourceSize`、Linux Ozone/Wayland `wl_surface.frame` + subsurface）；不引入 `timeBeginPeriod(1)`。

## 已決定的事項

1. **決定 1（第 1 段）：選 `1A`——`BROWSER_FRAME_SINK` 訂閱 Viz `BeginFrame` 經 `EventLoopProxy`／channel 合併 UI Resize、跨螢幕 Scale 變更與側邊欄拖曳，自動化 `SetBounds` 與初始 `0×0` 走立即 flush**（2026-12-03，使用者決定）。
   - 選什麼：讓 `BrowserView` 透過 `SingleThreadProxy::set_needs_begin_frame` 訂閱 Viz `BeginFrame`，以 `EventLoopProxy::send_event`（windowless 走 channel）喚醒 UI 執行緒合併 `(size, scale)` 與側邊欄寬度；閒置首拍由 Viz 立即派發、無工作時回覆 `DidNotProduceFrame` 並取消訂閱；純 Chrome 互動維持立即重畫；自動化 `SetBounds`、初始建立與側邊欄放開滑鼠走立即 flush。
   - 不選什麼：不選 UI 執行緒時間戳＋`ControlFlow::WaitUntil`（`1B`，在 Windows `WM_ENTERSIZEMOVE` modal loop 下不觸發 `about_to_wait`／`WaitUntil`，會造成拖拉尾幀卡死直到放手）。
   - 理由：單一跨平台機制同時相容 Windows modal loop、macOS `NSEventTrackingRunLoopMode` 與 Linux Wayland/X11，零整拍首幀延遲、天然吸收平台啟動過期 `Resized` burst，並直接對齊 Chromium `ui::Compositor`。
2. **決定 2（第 1 段，並於第 3 段補齊立即管線化）：選 `2A-1`——沿用 Viz surface activation 透傳 `LocalSurfaceId` 解除 `WebContents` resize 背壓，解除當下立即管線化補送 `desired_resize`，搭配 6 幀 UI `BeginFrame` 安全逾時與背壓期間保留 `deadline_in_frames`**（2026-12-03，使用者決定）。
   - 選什麼：擴充既有 `BeginFrameObserver::on_frame_token` 與 `ContentsEvent::FrameTokenChanged` 一併帶回 `ActivatedSurface.local_surface_id`；互動 resize 在主分頁 `>= pending_lsid` 激活前只更新 `desired_resize`、不推進序號；解除當下若仍有未送目標則在 `BrowserView::on_contents_event` 立即 `flush_deferred_resize()` 並呼叫 `self.update()` 管線化送出；每拍遞減 6 幀安全逾時，並於 `RendererGone`／`replace_renderer`／`set_visible(false)`／自動化立即 `resize` 時清空；背壓期間若 web view `bounds` 或 `scale` 變更則維持 `deadline_in_frames = Some(4)` 避免提早打斷 Viz 同步，純 Chrome 重繪維持 `None`。
   - 不選什麼：不選 Viz submission 提早解除（`2A-2`，內嵌 OOPIF 時可能過早推 `N+1` 餓死 OOPIF 同步），不選新增 Renderer → Browser `VisualPropertiesAck` IPC（`2B`，成本高且無法反映 Viz 實際激活）。
   - 理由：零新 IPC、與無 OOPIF 情境的 submission 同時刻觸發、保護 OOPIF 同步、避免單雙拍相位鎖死、具備完整防卡死安全網，並對齊 Chromium `RenderWidgetHostImpl::OnRenderFrameMetadataChangedAfterActivation`。
3. **決定 3（第 2 段）：選 `3A`——`ProxyImpl` 採動態 `IMMEDIATE` / `REGULAR`（預設 8 ms）commit deadline 並支援 compositor 捲動搶佔**（2026-12-03，使用者決定）。
   - 選什麼：`LayerTreeSettings` 新增 `begin_impl_frame_deadline: Option<Duration>`（`Default` 為 `None`，`render_thread` 在 `wait_for_all_pipeline_stages_before_draw == false` 時啟用 `DEFAULT_BEGIN_IMPL_FRAME_DEADLINE = 8 ms`）；`ProxyImpl::begin_frame_at` 僅在 `starts_main_frame && !needs_redraw` 時進入 `REGULAR` 等待，commit／abort 提前到達即同拍 `draw_and_submit()`，等待中遇 compositor 捲動／隱藏／GPU 遺失立刻升級 `IMMEDIATE` 提前回答，超時後留著 `main_frame_in_flight = true` 避免後續幀重等；`CompositorRunner::run` 以多 `ProxyImpl` 最早 deadline 做 `recv_deadline` 並在任務後補查已到期 deadline。
   - 不選什麼：不選一律等固定 deadline（`3B`，慢頁面捲動在 Windows 15.6 ms timer 粒度下會掉幀），不選完整 `CompositorTimingHistory` 歷史估算器（`3C`，複雜度高且現階段無必要）。
   - 理由：兼顧快頁面 resize／rAF 省一拍（~16.7 ms）與慢頁面捲動 60 FPS 零退步，純狀態機可決定性單元測試且直接對齊 Chromium `cc::Scheduler`。
4. **決定 4（第 4 段）：選 `5B`——視窗模式改為僅同步 raster 可見區（`NOW`）立即啟用出圖，離屏預畫（`SOON`）改由 `CompositorRunner` 閒置分批近至遠補畫並加上 64 ms 縮放後防抖**（2026-12-03，使用者決定）。
   - 選什麼：`LayerTreeHostImpl` 拆出 `PrepareTilesMode::{FullInterest, VisibleOnly, PrepaintChunk(usize)}`；視窗模式（`!wait_for_all_pipeline_stages_before_draw`）於 commit 與捲動走 `VisibleOnly`（保留完整 interest rect 既有 tile、只同步 raster 可見區），無任務與無 deadline 時由 `CompositorRunner` 每次執行 1 批（`num_threads.max(4)` 塊）近至遠 `PrepaintChunk` 並隨時讓位於新訊息；viewport resize commit 後加 64 ms 閒置防抖（初次載入不延遲、捲動立即清除），避免連續拖曳空檔把作廢 tile 塞滿 Viz 上傳佇列；headless 與單執行緒測試維持 `FullInterest`。
   - 不選什麼：不選只改 resize 當幀暫時縮小 interest rect（`5A`，只在縮放當幀有效且無法把一般動畫／捲動／載入的離屏預畫從同步關鍵路徑移開）；完整非同步雙樹 pending-tree `TileManager`（`TileTaskManager`＋背景 raster＋checkerboard）留入「之後的可能」。
   - 理由：在維持零 checkerboard、單樹記憶體預算與純安全 Rust 的前提下，把連續 resize 單幀 `TileManager::PrepareTiles` 由 11–20 ms 壓至平均 ~4.3–4.5 ms（降幅 >60%），停手或捲動後立刻在背景補齊離屏捲動緩衝。
5. **決定 5（底座收斂）：撤回單一 `wgpu` swapchain 過渡補丁（原 `4A`、`6A`、`7B`），保留 `advance_interval` 與純管線底座並收尾本份 RFC，將三平台原生視窗合成與真實 VSync 移至下一份 RFC**（2026-12-04，使用者決定）。
   - 選什麼：保留 `1A`、`2A-1`（含 `FrameTokenChanged` 管線化）、`3A`、`VizCompositorThread` `advance_interval` 與 `5B`；還原 `crates/viz/src/gpu_context.rs`、`crates/viz/src/wgpu_renderer.rs`（移除 `DxgiFromVisual`、`swap_chain_alpha_mode`、`desired_maximum_frame_latency = 1`）、`crates/shell/src/window.rs` 的 `with_no_redirection_bitmap(true)`，以及 `BrowserView` 的 `7B` 雙路徑首拍直發狀態機與 `WebContents::has_drawn_frame()`。
   - 不選什麼：不留在單一 `wgpu` swapchain 假設上繼續修補 Windows 單平台設定或雙路徑狀態機，也不把三平台原生視窗合成塞進本份 RFC。
   - 理由：macOS 與 Linux 實機測試確認流暢的跨平台 resize 必須由三平台各自對接原生視窗合成器與真實顯示器 VSync（需要規劃獨立、可審查的平台呈現層與 `unsafe` 邊界）；本份收斂為乾淨、純安全、平台無關的管線底座後即可安全合入並作為下一份 RFC 的起點。

## 待決定

無。

## 之後的可能

- **Viz 平台視窗合成與系統真實 VSync（下一份 RFC）**：新增專責隔離平台 `unsafe` 與 `soundness.md` 的平台呈現層（例如 `viz_platform`），讓 Viz 呈現輸出與系統真實 VSync 原生接軌：macOS 自有 `CAMetalLayer`（`kCAGravityTopLeft`、`contentsScale`、主題底色）+ `CVDisplayLink`/`CADisplayLink`（支援 120 Hz ProMotion）、Linux Wayland `wl_surface.frame` callback + `wl_subsurface`/`wp_viewport`（X11 保持 fallback）、Windows DirectComposition 樹（底色 visual + 內容 visual + DXGI VSync + 評估 `IDXGISwapChain2::SetSourceSize`），並預留未來多層 OS 合成樹（Chrome 層／網頁層分離）與各平台獨立 swapchain latency 調校。
- **完整非同步雙樹 `TileManager`（`TileTaskManager`＋背景執行緒 raster＋checkerboard）與 GPU raster（`vello_gpu`）**：讓 pending tree 在背景非同步 raster、active tree 持續出圖（超出預算時暫畫 checkerboard／低解析度 tile），解決大面積複雜頁面或高 DPI 下單幀可見區 CPU raster 仍超過 16 ms 的上限（[RFC 0095](../0095-vello-gpu/README.md)、[RFC 0096](../0096-raster-speed/README.md)）。
- **`cc::CompositorTimingHistory` 動態 deadline**：依近期主執行緒與 raster 耗時自動調整 commit deadline，對剛跨過 8 ms 的中等頁面自動延長至 VSync 前緣。
- **Windows 高解析度 timer（`timeBeginPeriod(1)`）**：改善 Windows 短 timer（包含慢主幀超時與 `setTimeout(1)`）。

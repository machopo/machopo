# RFC 0155：流暢 Resize（UI `BeginFrame` 合併、Resize 背壓、Commit Deadline 與 Windows DirectComposition）

- 開始日期：2026-12-03
- 狀態：✅ 已完成：2026-12-03（四段全數完成，驗收結果見 `progress.md`）
- 進度和驗收：`progress.md`
- 細節：`details.md`

承接 [RFC 0151](../0151-resize-surface-sync/README.md)（「之後的可能」中的 UI 合併與背壓、Windows DirectComposition 與 commit deadline），改善視窗邊緣與側邊欄連續拖拉調整大小時的卡頓、低幀率與 Windows 拉伸抖動。

## 摘要

本份分四個階段補齊連續 resize 的節流、延遲與平台呈現瓶頸，在不新增任何 `unsafe` 程式碼的前提下，讓三個平台的連續拖曳體感從約 15 FPS 提升至 30–60 FPS，並消除 Windows 上等待同步期間的畫面拉伸：

1. **UI 60Hz `BeginFrame` 合併與 `WebContents` resize 背壓**：讓 `BrowserView` 的 `BROWSER_FRAME_SINK` 透過 Viz `BeginFrame` 合併連續的視窗 `Resized`、`ScaleFactorChanged` 與側邊欄拖曳（以 `EventLoopProxy` 喚醒，確保 Windows `WM_ENTERSIZEMOVE`、macOS `NSEventTrackingRunLoopMode` 與 Linux Wayland/X11 皆正常推進），並讓 `WebContents` 在主分頁上一版 `LocalSurfaceId` 尚未啟用前暫緩推進新序號（搭配 frame-count 逾時與崩潰／換行程／隱藏重置），避免連續拖拉每拍超車 renderer 而鎖死在 4 幀 deadline（~15 FPS）。
2. **`ProxyImpl` BeginImplFrame commit deadline**：在視窗模式（`wait_for_all_pipeline_stages_before_draw == false`）的 `CompositorRunner` 加入短 commit deadline（`8 ms`，且有 compositor 捲動時切為 `IMMEDIATE` 立即出幀），讓快頁面在同一個 `BeginFrame` 內完成 commit、raster 並送出，把單頁 resize 延遲從 2 幀（~25–33 ms）縮短到 1 幀以內（並避免慢頁捲動受 Windows 15.6 ms timer 粒度拖累）。
3. **Windows DX12 `DxgiFromVisual`（DirectComposition）與固定步進排程**：利用 `wgpu` 30 內建的 DirectComposition visual swapchain（零 `unsafe`、`CreateSwapChainForComposition`）取代傳統 HWND swapchain，顯式選取 `CompositeAlphaMode::Opaque` 並在 Windows 視窗啟用 `WS_EX_NOREDIRECTIONBITMAP`（`with_no_redirection_bitmap(true)`），消除等待同步期間的 DWM 拉伸與黑邊閃爍；搭配 `FrameTokenChanged` 解除背壓當下立即管線化補送 `UpdateVisualProperties` 與 `VizCompositorThread` 固定步進排程（`advance_interval`），消除單雙拍相位鎖死與 Windows 15.625 ms timer 導致的 32 Hz 漂移。
4. **端到端降延遲（Swapchain Latency 1、閒置首拍立即送出與可見區優先＋閒置分批 Prepaint）**：全平台 swapchain 設定 `desired_maximum_frame_latency = 1` 少排一幀呈現佇列；閒置且作用中分頁已畫出首幀（或已崩潰）時由首拍立即套用互動式 resize／側邊欄拖曳並於 `FrameTokenChanged` 解除背壓時連同 `pending_resize`／`pending_sidebar_width` 一起管線化送出；視窗模式 compositor 改採 `PrepareTilesMode::VisibleOnly`（`NOW`）僅同步 raster 可見區立即啟用出圖，保留完整 interest rect 既有 tile，並由 `CompositorRunner` 在閒置且無進行中主幀／deadline 時依距視口近至遠分批背景預畫 `PrepaintChunk`（`SOON`），加上視窗縮放後 64 ms 閒置防抖避免連續拖曳期間與主路徑爭搶 Viz 上傳通道。

## 動機

現況（2026-12-03，`main` `4dffb271`；逐檔盤點與各平台事件迴圈分析見 `details.md`）：

1. **無 UI 合併且無 `WebContents` 背壓，連續拖拉鎖死在 ~15 FPS**：
   - `crates/shell/src/window.rs` 每收到一次 `WindowEvent::Resized`（滑鼠拖拉時每秒 125 次以上），就同步呼叫 `BrowserWindow::resize` → `BrowserView::resize`（`crates/shell/src/browser_view.rs`）；拖拉側邊欄（`resize_sidebar`）每收到一次 `CursorMoved` 亦同。
   - 每次事件都在 UI 執行緒同步重排、重畫、`vello_cpu` raster Chrome 圖層、推進 `BROWSER_FRAME_SINK` 與 `WebContents` 的 `LocalSurfaceId`（`crates/browser/src/web_contents.rs`），並向 renderer 連發 `RendererMsg::UpdateVisualProperties`。
   - 等到 renderer 交回 `Tab(N)` 時，Viz 中 `BROWSER_FRAME_SINK` 的 pending root 幀早已被後續滑鼠事件推到依賴 `Tab(N+8)`，導致 `Tab(N)` 永遠無法提前解除 pending；每一輪都撞滿 4 幀（66.7 ms）deadline 才被迫刷新一次，體感鎖死在 ~15 FPS。
2. **視窗模式沒有 main-thread commit deadline，每次 resize 白等一整幀（+16.7 ms）**：
   - `crates/shell/src/browser_window.rs` 設定 `wait_for_all_pipeline_stages_before_draw: false`，`ProxyImpl::begin_frame`（`crates/compositor/src/proxy_impl.rs`）發出 `BeginMainFrame` 後立刻呼叫 `draw_or_answer()` 回覆 `DidNotProduceFrame`。
   - 即使快頁面在 2–5 ms 內就完成 layout、paint、commit 與 raster，compositor 仍乾等到下一個 16.67 ms `BeginFrame` 才送給 Viz。單頁 resize 硬性至少 2 幀（~25–33 ms），帶 OOPIF 更達 4 幀（~50–67 ms），極易撞滿 4 幀同步 deadline。
3. **Windows DX12 HWND swapchain（`DXGI_SCALING_STRETCH`）在等待期間拉伸畫面**：
   - `crates/viz/src/gpu_context.rs` 建立 `wgpu::Instance` 時使用預設 `Dx12SwapchainKind::DxgiFromHwnd`。在 Viz 延後重繪等待同步期間，Windows DWM 會把舊尺寸畫面硬拉伸填滿新視窗框，等下一次 present 再彈回，視覺上顯得晃動卡頓。
   - 查證 workspace 使用的 `wgpu` 30（`wgpu-hal` DX12 後端）已原生實作 `Dx12SwapchainKind::DxgiFromVisual`（內部載入 `dcomp.dll` 建立 `IDCompositionTarget`/`IDCompositionVisual` 與 `CreateSwapChainForComposition`），machopo 無需引入任何 `unsafe` Win32 COM 程式碼即可切換。

**目標**

1. 輕中量網頁連續拖拉視窗邊緣與側邊欄時，不再每拍超車 renderer 或鎖在 15 FPS，在三平台上均穩定維持 30–60 FPS 且 UI 執行緒每拍最多重畫一次 Chrome。
2. 單一 `BeginFrame` 內能完成渲染的頁面，於同一幀內 commit、raster 並送出，不再無故晚一幀；同時不犧牲慢頁面的 compositor 捲動流暢度（包含 Windows 15.6 ms timer 精度下）。
3. Windows 上連續拖拉與等待同步期間不再出現 DWM 拉伸變形，且不新增任何 `unsafe`，並相容 WARP、`about:gpucrash` device lost 重建與 `--window` 截圖讀回。
4. 保持自動化（`Browser.setWindowBounds`、`test.py scenarios`、`scenarios --window`、headless reftest）與 Wayland `request_inner_size`／`ASKED_SIZE_KEPT` 行為完全不退步、不 flaky。

**不在範圍內**

- **系統真實 VSync 對齊與高刷新率（120Hz+）排程**：`VizCompositorThread` 維持現有 60Hz `BEGIN_FRAME_INTERVAL`（16.667 ms）。
- **非同步多執行緒 raster 或 GPU raster（`vello_gpu`）**：大頁面單執行緒 CPU raster 超過 16 ms 屬於 [RFC 0095](../0095-vello-gpu/README.md) 與 [RFC 0096](../0096-raster-speed/README.md) 的範疇。
- **超額配置 swapchain（`IDXGISwapChain2::SetSourceSize`）或 partial swap**：`wgpu` 30 未暴露 `SetSourceSize`，本份沿用既有 `apply_surface_resize` 延後至 `draw()` 前合併 `surface.configure()`。
- **Windows 高解析度全域 timer（`timeBeginPeriod(1)`）**：屬於獨立的平台 timer 議題（見 `docs/limitations.md` 的「平台和建置」）。
- **macOS `CAMetalLayer` `presentsWithTransaction` / `kCAGravityTopLeft`**：`wgpu` 30 未暴露這兩項 `CALayer` 屬性，不在本份引入 Objective-C `unsafe`。

要解決的 `docs/limitations.md` 的限制：

- 「Compositor、layer 和 input」中「不等 main thread 的模式（視窗）沒有 deadline：main thread 的結果一律晚一個 frame 才畫出來，即使它在那個 frame 裡就 commit 了」那一條。
- 「Viz、GPU 和記憶體」中「連續拖曳視窗邊緣調整大小的手感尚未節流與整合 DirectComposition……」那一條。

## 設計概要

對使用者而言：

- **拖拉視窗邊緣與側邊欄**：拖動過程中瀏覽器外框與頁面內容會平滑跟上（輕中量頁面 30–60 FPS），不再每四幀跳一格，也不再因高頻滑鼠事件把 UI 執行緒塞滿。
- **Windows 拖拉視覺**：放大視窗等待新幀的瞬間，既有畫面保持 1:1 比例固定於左上角，不再整個視窗文字被拉長再彈回。
- **一般互動與網頁更新**：點擊、鍵盤輸入、resize 與 rAF 動畫在快頁面上少等 1 幀（約少 16.7 ms 延遲）；頁面 JS 卡住時，compositor 滾輪捲動依然立刻回應、不被 commit deadline 拖慢。

對維護 `shell`、`browser`、`compositor`、`viz` 的開發者而言：

- `BrowserWindow` 區分互動式排程 resize（`schedule_resize`，按 Viz `BeginFrame` 合併）與立即生效 resize（`resize`，供初始化與自動化 `SetBounds` 使用）；`BrowserView` 透過 `SingleThreadProxy` 既有的 `set_needs_begin_frame` 訂閱 Viz `BeginFrame`。
- `WebContents` 維護單一主分頁的 resize 背壓狀態（目標 `(size, scale)` 與待確認 `LocalSurfaceId`），在 Viz 啟用該 `LocalSurfaceId`（或安全逾時／換行程／崩潰／隱藏）後才送出下一個尺寸。
- `CompositorRunner` 在等待任務時納入各 `ProxyImpl` 的最早 commit deadline，並於收到 `Commit`、`BeginMainFrameAborted` 或 compositor 捲動時提前結束等待。

## 詳細設計

完整狀態機、跨平台風險矩陣與設計選項比較見 `details.md`，以下為四個階段的最終設計與實作重點。

### 1. 第 1 段：UI 60Hz `BeginFrame` 合併與 `WebContents` Resize 背壓

主要檔案：`crates/protocol/src/viz.rs`、`crates/viz/src/thread.rs`、`crates/browser/src/web_contents.rs`、`crates/shell/src/browser_view.rs`、`crates/shell/src/browser_window.rs`、`crates/shell/src/window.rs`、`crates/shell/src/windowless.rs`。

- **UI `BeginFrame` 合併（已決定的事項第 1 條：`1A`）**：
  - `BrowserView` 一律向 Viz 註冊 `BROWSER_FRAME_SINK` 的 `BeginFrameObserver`，其 `on_begin_frame` 經由 `BrowserWindow` 注入的喚醒回呼送回 UI 執行緒（`window.rs` 走 `EventLoopProxy::send_event(ShellEvent::UiBeginFrame)`；`windowless.rs` 走 `select!` 監聽的 channel）。
  - 互動式視窗 `WindowEvent::Resized`（非自動化 `self.resized` 等待中）、`WindowEvent::ScaleFactorChanged` 與側邊欄拖曳（`resize_sidebar`）不直接重畫，而是將目標 `(size, scale)` 或 `sidebar_width` 合併進待處理槽位並呼叫 `compositor.set_needs_begin_frame(true)`。
  - 因 `VizCompositorThread` 在閒置超過 16.67 ms 後收到 `SetNeedsBeginFrame(true)` 會於 `now >= next_begin_frame` 當場派發首拍，**拖拉開始的第一個事件零額外延遲**，後續事件則在每 16.67 ms 合併成一次 chrome 重排／raster 與一次 `DisplayMsg::Resize`（維持 Wayland `configure` 與 Vulkan swapchain 同步，不跟 renderer 背壓互相卡死）。
  - 自動化 `Input::SetBounds`（含 Wayland `request_inner_size` 同步回傳 `Some(applied)` 與 `self.resized` 等待中之 `Resized`）以及視窗初始 `0×0 → initial_size`，走立即 `resize()` 路徑（同步清空待處理槽位並繞過背壓），確保自動化與情境測試零延遲、零競態。
- **`WebContents` resize 背壓（已決定的事項第 2 條：`2A-1`）**：
  - 擴充 `BeginFrameObserver::on_frame_token` 與 `ContentsEvent::FrameTokenChanged` 一併帶回 `ActivatedSurface.local_surface_id`（Viz 端已在 `ActivatedSurface` 持有該欄位，零新 IPC 訊息）。
  - `WebContents` 新增互動式背壓路徑（例如 `resize_interactive` 或帶模式參數的 `resize`）：
    - 記錄 `desired_visual_properties: (Size, f32)` 與 `resize_ack_pending: Option<(LocalSurfaceId, u8)>`（待確認的主分頁 `LocalSurfaceId` 與剩餘逾時 tick）。
    - 無 pending 時立刻推進 `ParentLocalSurfaceIdAllocator` 並送 `UpdateVisualProperties`；有 pending 時僅覆寫 `desired_visual_properties`，**不推進 `LocalSurfaceId`、不發 `UpdateVisualProperties`**（`BrowserView` 該拍提交的新 chrome 幀仍嵌入舊 pending `SurfaceRange`，並在 web view 的 `bounds` 變更時維持 `deadline_in_frames = Some(4)` 繼承 Viz 剩餘等待幀數，避免因序號未推進而提早打斷 `Tab(N)` 同步；純 Chrome 重繪因 `bounds` 未變仍維持 `None`）。
    - 當主分頁 `FrameSinkId` 的 `FrameTokenChanged` 帶回同 `EmbedToken` 且 `>= pending_lsid` 的 `LocalSurfaceId` 時解除 pending；若 `desired_visual_properties` 與已送出值不同，`BrowserView::on_contents_event` **當下立即**呼叫 `flush_deferred_resize()` 並透過 `self.update()` 更新根幀嵌入的 `SurfaceRange`（對齊 Chromium `RenderWidgetHostImpl::OnRenderFrameMetadataChangedAfterActivation` 立即呼叫 `SynchronizeVisualProperties`），讓下一版尺寸趕在緊接而來的 `BeginFrame` 之前送達 renderer，避免單雙拍相位鎖死，同時確保滑鼠停手後尾幀必達。（第 1 段原實作先採「等到下一拍 UI `BeginFrame` 才 flush」，經 2026-12-03 Windows 11 release 錄影與 `MACHOPO_TRACE` 驗證發現連續拖拉半數分頁幀因而浪費在舊尺寸上，第 3 段改為當下立即管線化補送。）
    - **防卡死安全網**：(a) 分頁隱藏（`set_visible(false)`）、`RendererGone`、`replace_renderer` 或自動化立即 `resize` 時一律清空 pending；(b) 每個 UI `BeginFrame` 遞減 pending 剩餘 tick（上限 `MAX_RESIZE_BACKPRESSURE_FRAMES = 6`，約 100 ms，略大於 Viz 4 幀 deadline），歸零即強制放行最新目標尺寸，避免卡死或 `render_blocked()` 頁面永遠收不到最終尺寸。
    - 頂層背壓只看**主分頁** `LocalSurfaceId`，不額外阻塞於慢 OOPIF（跨站子頁沿用既有的 4 幀 deadline + gutter 獨立追趕）。

### 2. 第 2 段：`ProxyImpl` BeginImplFrame Commit Deadline

主要檔案：`crates/compositor/src/layer_tree_host.rs`、`crates/compositor/src/proxy_impl.rs`、`crates/compositor/src/proxy_main.rs`、`crates/shell/src/browser_window.rs`。

- **動態模式 Commit Deadline（已決定的事項第 3 條：`3A`）**：
  - `LayerTreeSettings` 新增 `begin_impl_frame_deadline: Option<Duration>`（`headless` 維持 `wait_for_all_pipeline_stages_before_draw: true`；視窗與 windowless 設為 `Some(Duration::from_millis(8))`）。
  - `ProxyImpl::begin_frame` 在 `starts_main_frame && !wait_for_all_pipeline_stages_before_draw` 時：
    - 若 `self.needs_redraw` 已為真（代表 compositor 端剛捲動或已有待畫內容）或無設定 deadline：採 `IMMEDIATE`，立即 `draw_or_answer()`。
    - 否則進入等待：`begin_frame_pending = true`、`commit_deadline = Some(now + deadline)`。
  - **提前結束等待的三種事件**：
    1. `ProxyImpl::commit` / `begin_main_frame_aborted` 到達：清除 `commit_deadline` 並執行 `finish_begin_frame()`——快頁面當拍直接 `draw_and_submit()`，不受 Windows 15.6 ms timer 粒度影響。
    2. 等待期間收到 compositor 捲動（`did_scroll()`）：立刻將 `commit_deadline` 升級為 `IMMEDIATE` 並 `finish_begin_frame()`，確保捲動零延遲。
    3. `CompositorRunner::run` 以各 `ProxyImpl` 最早的 `commit_deadline` 作為 `self.rx.recv_timeout(wait)` 上限；超時呼叫 `proxy.on_begin_frame_deadline()` 觸發 `finish_begin_frame()`（此時 `main_frame_in_flight` 仍為真，後續 `BeginFrame` 不會重啟主幀也不會重複等待 deadline，因此即使在 Windows 15.6 ms timer 下，卡死頁面也只觸發一次超時）。
  - 保留對 `ProxyImpl` 以顯式時間參數／`on_begin_frame_deadline()` 驅動的純同步單元測試介面，不依賴真實 `sleep`。

### 3. 第 3 段：Windows DX12 `DxgiFromVisual`（DirectComposition）與實測節奏修補

主要檔案：`crates/viz/src/gpu_context.rs`、`crates/viz/src/wgpu_renderer.rs`、`crates/viz/src/thread.rs`、`crates/shell/src/window.rs`、`crates/shell/src/browser_view.rs`。

- **切換 `DxgiFromVisual` 與 `WS_EX_NOREDIRECTIONBITMAP`（已決定的事項第 4 條：`4A`）**：
  - `crates/viz/src/gpu_context.rs` 新增 `configure_instance_descriptor`，將 `descriptor.backend_options.dx12.presentation_system` 預設為 `wgpu::Dx12SwapchainKind::DxgiFromVisual` 並尊重 `wgpu::Dx12SwapchainKind::from_env()`（保留上游 `WGPU_DX12_PRESENTATION_SYSTEM=hwnd` 供除錯或 RenderDoc 切回）。
  - `crates/viz/src/wgpu_renderer.rs` 新增 `swap_chain_alpha_mode`：於 `Output::surface` 若 `caps.alpha_modes` 包含 `wgpu::CompositeAlphaMode::Opaque` 則顯式指定 `Opaque`（避開 `wgpu-hal` DX12 visual 回報 `Auto` 為首選），否則退回 surface 首選。
  - `crates/shell/src/window.rs` 在 `#[cfg(windows)]` 開啟 `attrs.with_no_redirection_bitmap(true)`（`WS_EX_NOREDIRECTIONBITMAP`）：`winit` 0.30 註冊視窗類別時 `hbrBackground` 為 `NULL`，關閉冗餘的 GDI redirection bitmap 可避免放大瞬間在未覆蓋邊緣露出黑色背景並節省一塊全視窗緩衝；實測同時相容 RX 7900 XTX、WARP（`MACHOPO_GPU_ADAPTER=cpu`）、`about:gpucrash` 與 `WGPU_DX12_PRESENTATION_SYSTEM=hwnd` 覆寫。
- **`VizCompositorThread` 固定步進排程（`advance_interval`）**：
  - 2026-12-03 release `MACHOPO_TRACE` 揭露 Windows 15.625 ms 預設 timer 粒度會把 `after(now, 16_667 µs)` 每次進位至 `31.25 ms`，把 `VizCompositorThread` 的 `BeginFrame`（含閒置動畫）與 4 幀 `deadline_tick_at` 一併鎖死在 32 Hz（4 幀同步延遲拉長為 125 ms）。
  - `crates/viz/src/thread.rs` 改以 `advance_interval(scheduled, now, BEGIN_FRAME_INTERVAL)` 沿原固定格點推進（落後超過整拍才對齊 `now + interval` 防止補發風暴），在不引入 `timeBeginPeriod(1)` 或 `unsafe` 的前提下將 Windows 閒置與連續動畫／拖拉節奏拉回 ~60 Hz。

### 4. 第 4 段：降低端到端延遲（Swapchain Latency 1、閒置首拍立即送出與可見區優先＋閒置分批 Prepaint）

主要檔案：`crates/viz/src/wgpu_renderer.rs`、`crates/browser/src/web_contents.rs`、`crates/shell/src/browser_view.rs`、`crates/shell/src/browser_window.rs`、`crates/shell/src/window.rs`、`crates/compositor/src/layer_tree_host_impl.rs`、`crates/compositor/src/proxy_impl.rs`、`crates/compositor/src/proxy_main.rs`。

- **全平台 Swapchain 單幀排隊上限（已決定的事項第 5 條：`6A`）**：
  - `crates/viz/src/wgpu_renderer.rs` 的 `configure_surface` 顯式將 `SurfaceConfiguration::desired_maximum_frame_latency` 設為 `SWAP_CHAIN_MAX_FRAME_LATENCY = 1`（對齊 Chromium `SwapChainPresenter` 的 `SetMaximumFrameLatency(1)`），減少一拍（~16.7 ms）呈現佇列延遲。
- **閒置首拍立即送出與 `FrameTokenChanged` 全量管線化（已決定的事項第 6 條：`7B`）**：
  - `BrowserView` 以純狀態機旗標 `resize_coalescing_active` 控制：當閒置、無待處理調整、無分頁背壓且作用中分頁已畫出首幀（`WebContents::has_drawn_frame()`）或已崩潰時，首筆 `schedule_resize`／`resize_sidebar` 直接套用並送出 `UpdateVisualProperties` 與 `DisplayMsg::Resize` 隨後進入合併狀態；同拍內後續高頻事件照舊合併於 `pending_resize`／`pending_sidebar_width`。
  - 當主分頁 `FrameTokenChanged` 解除背壓時，`BrowserView::on_contents_event` 同時管線化 flush `pending_resize`、`pending_sidebar_width` 與 `WebContents::flush_deferred_resize`，並由 `BrowserWindow::on_contents_event` 同步補發 `DisplayMsg::Resize`；直到空閒 `on_ui_begin_frame` 才清除 `resize_coalescing_active` 並退訂 `BeginFrame`。
  - **實測抓到的啟動反例**：2026-12-03 `demo-busy (window)` 穩定重現 Windows `winit` 在視窗建立後重播一筆來自 `CreateWindowExW(CW_USEDEFAULT)` 的過期 `WindowEvent::Resized(2858×1481)`、0.06 ms 後才送請求尺寸 `1536×1152`；原本缺少 `has_drawn_frame()` 守門時會把 `2858×1481` 立即送給 renderer 並卡住背壓，讓首幀以過高視口排版而無法垂直捲動。補上 `active.has_drawn_frame() || active.is_crashed()` 條件與回歸測試 `startup_resize_burst_before_first_frame_coalesces_without_flushing` 後，啟動過期 burst 會乾淨合併抵銷、完全不進 renderer 與 Viz。
- **可見區優先啟用（`NOW`）＋可搶佔閒置分批 Prepaint（`SOON`）（已決定的事項第 7 條：`5B`）**：
  - `LayerTreeHostImpl` 新增 `PrepareTilesMode::{FullInterest, VisibleOnly, PrepaintChunk(usize)}`：
    - `VisibleOnly` 保留完整 `interest` 區域既有 tile（縮小視窗時不丟掉有效離屏快取），但只建立與同步 raster 與可見視口（含 filter 擴散）重疊的 tile，若離屏尚有未畫 tile 則設 `needs_prepaint = true`。
    - `PrepaintChunk(max_jobs)` 在 `active_tree` 上依 `assign_tile_memory` 的距視口近至遠順序每次最多 raster `max_jobs`（`raster_pool.num_threads().max(4)`）塊離屏 tile，發射 `TileManager::PrepaintTiles` trace span；單色預測在 release 不消耗批次額度；全部畫完或達 `tile_memory_limit` 即清除 `needs_prepaint` 防空轉。
  - `ProxyImpl` 在視窗模式（`!wait_for_all_pipeline_stages_before_draw`）於 `commit_at()` 改呼叫 `prepare_tiles_visible()`、捲動時呼叫 `prepare_tiles_visible_if_scrolled()`（headless／測試模式維持 `FullInterest`），並提供 `can_prepaint_at(now)`／`prepaint_ready_at()`／`prepaint_tiles_chunk()`。
  - **實測調校（64 ms 縮放後防抖）**：首次 release `MACHOPO_TRACE` 顯示不加防抖時 `CompositorRunner` 會在 60 Hz 連續拖曳兩幀間的 ~6 ms 空檔塞入 1,219 次 `PrepaintTiles`（上傳 7,347 塊隨即作廢的離屏 tile，拖出 9.67 ms Viz staging 尖峰）；加入 `PREPAINT_AFTER_RESIZE_DELAY = 64 ms` 縮放後閒置防抖（僅在 `is_pending_viewport_resize()` 成立時套用，初次載入不延遲、捲動時立即清除防抖）後，連續拖曳期間 `PrepaintTiles` 僅在停手後補畫，單幀 `PrepareTiles` 由 11–20 ms 壓至平均 ~4.3–4.5 ms（p95 ~7.8–8.0 ms）。
  - `CompositorRunner::run` 在 `try_recv()` 為空且無進行中 `commit_deadline` 時每次僅執行一個 `prepaint_tiles_chunk()` 切片後立刻回到迴圈頂部檢查訊息佇列，若處於防抖窗口則把 `prepaint_ready_at()` 納入 `recv_deadline` 喚醒。

### 測試

- **單元與整合測試（改到的 crate 皆跑 mutation test）**：
  - `browser`：`WebContents` resize 背壓（單次即發、pending 期間合併覆寫不推進 `LocalSurfaceId`、同 token `>= pending_lsid` 激活解除並 flush 目標尺寸、舊 token／低序號不誤解、逾時強制放行、`RendererGone`／`replace_renderer`／`set_visible(false)` 清空、立即 `resize` 繞過背壓、OOPIF 不干擾主頁背壓）。
  - `shell`：`BrowserView` 與 `BrowserWindow` 連續多筆 `schedule_resize`／`ScaleFactorChanged`／側邊欄拖曳合併成單次 `BeginFrame` 合成與 `DisplayMsg::Resize`；閒置後首拍立即送出；`SetBounds` 立即套用不延遲；windowless 迴圈收到 `UiBeginFrame` 正常推進。
  - `compositor`：`ProxyImpl` 與 `CompositorRunner` commit deadline（快頁同拍 `draw_and_submit`、慢頁超時 `DidNotProduceFrame` 且後續 `BeginFrame` 不重複卡等、已有 `needs_redraw` 時直接 `IMMEDIATE`、等待中收到捲動立即升級 `IMMEDIATE` 提前出幀、`begin_main_frame_aborted` 提前收尾）。
  - `viz`：`ActivatedSurface.local_surface_id` 完整透傳至 `BeginFrameObserver::on_frame_token`；`Output::surface` 優先選 `CompositeAlphaMode::Opaque`（含 `DxgiFromVisual` 設定單元檢查）。
- **端對端與真視窗驗收**：
  - `python scripts/test.py scenarios`（含 `resize`、`oopif-resize`、`sidebar*`）與 `python scripts/test.py scenarios --window`（含 `gpu-crash` 與 `MACHOPO_GPU_ADAPTER=cpu` WARP 驗證，並檢視 `target/automation-results/` 截圖）。
  - `cargo test --workspace`、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`python scripts/sanity.py`。
- **只靠手動確認的部分**：
  - Windows 11 真視窗高速拖拉視窗邊緣與側邊欄的體感流暢度、邊緣無拉伸表現，以及未來於 macOS 與 Linux Wayland 機器補測真視窗拖拉體感（更新至 `docs/test-gaps.md`）。

### 分階段

1. **第 1 段（UI 60Hz `BeginFrame` 合併＋`WebContents` resize 背壓）**：
   - `protocol::viz`／`viz::thread`／`shell::headless` 讓 `on_frame_token` 攜帶 `LocalSurfaceId`；
   - `WebContents` resize 背壓狀態機與防卡死安全網；
   - `BrowserView`／`BrowserWindow`／`window.rs`／`windowless.rs` 接通 `BROWSER_FRAME_SINK` `BeginFrame` 合併（含 `ScaleFactorChanged` 與側邊欄拖曳，保留自動化 `SetBounds` 立即路徑）；
   - 完成單元測試、mutation test 與 `scenarios`／`scenarios --window` 驗證。
2. **第 2 段（`ProxyImpl` BeginImplFrame commit deadline）**：
   - `LayerTreeSettings`、`ProxyImpl` 與 `CompositorRunner` 實作動態模式（`IMMEDIATE` / `REGULAR`）commit deadline 與捲動搶佔；
   - `BrowserWindow` 啟用視窗／windowless deadline；
   - 完成 `compositor` 單元測試、mutation test 與 `scenarios`／`scenarios --window` 驗證。
3. **第 3 段（Windows DX12 `DxgiFromVisual` 實測與切換＋節奏修補）**：
   - 在 Windows 11 實測 `DxgiFromVisual` 搭配／不搭配 `with_no_redirection_bitmap(true)`、WARP、`about:gpucrash` 與 `--window` 截圖；
   - 合入 `4A`、`FrameTokenChanged` 立即管線化補送與 `VizCompositorThread` 固定步進排程，並更新 `docs/limitations.md`、`docs/architecture.md` 與 `docs/test-gaps.md`。
4. **第 4 段（降低端到端拖曳延遲＋最終收尾）**：
   - 全平台 swapchain `desired_maximum_frame_latency = 1`（`6A`）；
   - 首幀呈現後閒置首拍 resize／側邊欄拖曳立即送出＋`FrameTokenChanged` 一併管線化 `pending_resize`／`pending_sidebar_width`（`7B`，含 Windows 啟動過期 `Resized` burst 守門）；
   - 視窗模式 `PrepareTilesMode::VisibleOnly`（`NOW`）優先啟用＋`CompositorRunner` 可搶佔近至遠分批閒置 `PrepaintChunk`（`SOON`）與 64 ms 縮放後防抖（`5B`）；
   - 完成單元測試、16/16 mutation test（全四段 52/52）、release `MACHOPO_TRACE` 對照、RX 7900 XTX／WARP `--window` 情境、`automation_pipe::` 與最終文件收尾。

## 缺點

- **UI 執行緒與 Viz 之間多一條 `BROWSER_FRAME_SINK` `BeginFrame` 回呼**：互動 resize 變成非同步一拍合併（閒置首拍即發，連續拖拉每 16.67 ms 合併一次），`BrowserView` 需清楚區分互動排程與自動化立即套用兩條入口。
- **主分頁在極慢頁面下可能短暫延後 1 拍收到最新尺寸**：背壓期間新尺寸會等上一版回來或安全逾時才送出，但正因如此才避免每拍超車導致鎖死在 15 FPS。
- **非捲動情境的極慢主執行緒首次超時在 Windows 上受 15.6 ms timer 粒度影響**：`recv_timeout(8 ms)` 實際可能約 15.6 ms 才醒來，不過僅影響該次慢主幀起頭（`main_frame_in_flight` 期間後續幀不再等，且 compositor 捲動一律走 `IMMEDIATE` 不受影響）。
- **Windows `DxgiFromVisual` 不相容 RenderDoc 擷取**：`wgpu` 文件載明 `DxgiFromVisual` 不支援 RenderDoc，但透過 `.with_env()` 可隨時以 `WGPU_DX12_PRESENTATION_SYSTEM=hwnd` 切回。
- **macOS 與 Linux Wayland 的真視窗手動手感需在對應平台補驗**：本機為 Windows 11，macOS 與 Linux 的自動測試由 CI 覆蓋，手動拖拉流暢度留待跨平台確認。

## 理由和其他做法

四項設計選擇的完整比較見 `details.md` 的「設計選項完整比較」，摘要如下：

- **為何選 Viz `BeginFrame`（1A）而非 UI 執行緒 `WaitUntil` 節流（1B）**：`winit` 0.30 在 Windows `WM_ENTERSIZEMOVE` modal loop 期間不跑 `about_to_wait`／`ControlFlow::WaitUntil`，1B 會讓拖拉尾幀卡死直到放開滑鼠；1A 走 `EventLoopProxy` 在三個平台的拖拉模式皆活著，且與 Chromium `ui::Compositor` 同構。
- **為何選 Viz activation 帶 `LocalSurfaceId`（2A-1）而非 submission（2A-2）或新增 IPC（2B）**：無 OOPIF 時 2A-1 與 2A-2 同時刻觸發；有 OOPIF 時 2A-1 不會在 `Tab(N)` 尚等 `OOPIF(M)` 期間搶推 `Tab(N+1)` 餓死 OOPIF 同步；相較 2B 則免去新的 Renderer→Browser IPC 與雙軌同步維護。
- **為何選動態模式短 deadline（3A）而非一律等固定 deadline（3B）或完整歷史估算器（3C）**：3B 在慢頁捲動時會於 Windows 15.6 ms timer 下拖垮捲動幀率；3C 複雜度高且現階段 8 ms 固定短 deadline 已足以讓快頁單幀提交、慢頁退回舊樹。
- **為何選 `wgpu` 內建 `DxgiFromVisual`（4A）而非手寫 DirectComposition COM（4B）**：4A 零 `unsafe`、改動約 20 行、自動處理 `dcomp.dll` 生命週期與 lost device 釋放；僅當實測發現無法滿足邊緣底色或重建需求時才回頭考慮 4B。

## 先例

**Chromium / Blink / cc / Viz**（對照表見 `details.md` 的「Chromium 類別對照」）：

- **照做**：`ui::Compositor` 訂閱 Viz `BeginFrame` 合併重繪；`content::RenderWidgetHostImpl::visual_properties_ack_pending_` 背壓並於 `OnRenderFrameMetadataChangedAfterActivation`（對應 Viz surface activation 攜帶 `LocalSurfaceId`）解除，於 crash／swap／hide 重置；`cc::Scheduler` 的 `BeginImplFrameDeadlineMode::{IMMEDIATE, REGULAR}` 與捲動搶佔；Windows DirectComposition（`CreateSwapChainForComposition`）避免 HWND 拉伸。
- **不照做**：不實作 `cc::CompositorTimingHistory` 動態估計 commit/raster 耗時（改用固定短 deadline 8 ms）；不實作 DirectComposition 多層硬體 overlay 與獨立背景色 visual（先用 `wgpu` 單 visual）；不引入 `timeBeginPeriod(1)`。

## 已決定的事項

2026-12-03 全部確認：

1. **決定 1（第 1 段）：選 `1A`——`BROWSER_FRAME_SINK` 訂閱 Viz `BeginFrame` 經 `EventLoopProxy`／channel 合併 UI Resize、跨螢幕 Scale 變更與側邊欄拖曳，自動化 `SetBounds` 與初始 `0×0` 走立即 flush**（2026-12-03，使用者決定）。
   - 選什麼：讓 `BrowserView` 透過 `SingleThreadProxy::set_needs_begin_frame` 訂閱 Viz `BeginFrame`，以 `EventLoopProxy::send_event`（windowless 走 channel）喚醒 UI 執行緒合併 `(size, scale)` 與側邊欄寬度；閒置首拍由 Viz 立即派發、無工作時回覆 `DidNotProduceFrame` 並取消訂閱；純 Chrome 互動維持立即重畫；自動化 `SetBounds` 與初始建立走立即 flush。
   - 不選什麼：不選 UI 執行緒時間戳＋`ControlFlow::WaitUntil`（`1B`，在 Windows `WM_ENTERSIZEMOVE` modal loop 下不觸發 `about_to_wait`／`WaitUntil`，會造成拖拉尾幀卡死直到放手）。
   - 理由：單一跨平台機制同時相容 Windows modal loop、macOS `NSEventTrackingRunLoopMode` 與 Linux Wayland/X11，零首幀延遲、與 Viz 16.67 ms 節奏天然對齊，並直接對齊 Chromium `ui::Compositor`。
2. **決定 2（第 1 段，並於第 3 段補齊立即管線化）：選 `2A-1`——沿用 Viz surface activation 透傳 `LocalSurfaceId` 解除 `WebContents` resize 背壓，解除當下立即管線化補送暫存新尺寸，搭配 6 幀 UI `BeginFrame` 安全逾時與背壓期間保留 `deadline_in_frames`**（2026-12-03，使用者決定）。
   - 選什麼：擴充既有 `BeginFrameObserver::on_frame_token` 與 `ContentsEvent::FrameTokenChanged` 一併帶回 `ActivatedSurface.local_surface_id`；互動 resize 在主分頁 `>= pending_lsid` 激活前只更新 `desired_visual_properties`、不推進序號；解除當下若仍有未送目標則在 `BrowserView::on_contents_event` 立即 `flush_deferred_resize()` 並呼叫 `self.update()` 管線化送出；每拍遞減 6 幀安全逾時，並於 `RendererGone`／`replace_renderer`／`set_visible(false)`／自動化立即 `resize` 時清空；背壓期間若 web view `bounds` 變更則維持 `deadline_in_frames = Some(4)` 避免提早打斷 Viz 同步，純 Chrome 重繪維持 `None`。
   - 不選什麼：不選 Viz submission 提早解除（`2A-2`，內嵌 OOPIF 時可能過早推 `N+1` 餓死 OOPIF 同步），不選新增 Renderer → Browser `VisualPropertiesAck` IPC（`2B`，成本高且無法反映 Viz 實際激活）。
   - 理由：零新 IPC、與無 OOPIF 情境的 submission 同時刻觸發、保護 OOPIF 同步、避免單雙拍相位鎖死、具備完整防卡死安全網，並對齊 Chromium `RenderWidgetHostImpl::OnRenderFrameMetadataChangedAfterActivation`。
3. **決定 3（第 2 段）：選 `3A`——`ProxyImpl` 採動態 `IMMEDIATE` / `REGULAR`（預設 8 ms）commit deadline 並支援 compositor 捲動搶佔**（2026-12-03，使用者決定）。
   - 選什麼：`LayerTreeSettings` 新增 `begin_impl_frame_deadline: Option<Duration>`（`Default` 為 `None`，`render_thread` 在 `wait_for_all_pipeline_stages_before_draw == false` 時啟用 `DEFAULT_BEGIN_IMPL_FRAME_DEADLINE = 8 ms`）；`ProxyImpl::begin_frame_at` 僅在 `starts_main_frame && !needs_redraw` 時進入 `REGULAR` 等待，commit／abort 提前到達即同拍 `draw_and_submit()`，等待中遇 compositor 捲動／隱藏／GPU 遺失立刻升級 `IMMEDIATE` 提前回答，超時後留著 `main_frame_in_flight = true` 避免後續幀重等；`CompositorRunner::run` 以多 `ProxyImpl` 最早 deadline 做 `recv_deadline` 並在任務後補查已到期 deadline。
   - 不選什麼：不選一律等固定 deadline（`3B`，慢頁面捲動在 Windows 15.6 ms timer 粒度下會掉幀），不選完整 `CompositorTimingHistory` 歷史估算器（`3C`，複雜度高且現階段無必要）。
   - 理由：兼顧快頁面 resize／rAF 省一拍（~16.7 ms）與慢頁面捲動 60 FPS 零退步，純狀態機可決定性單元測試且直接對齊 Chromium `cc::Scheduler`。
4. **決定 4（第 3 段）：選 `4A`——Windows DX12 預設採用 `wgpu::Dx12SwapchainKind::DxgiFromVisual`（支援 `WGPU_DX12_PRESENTATION_SYSTEM` 覆寫）、優先選 `CompositeAlphaMode::Opaque` 並啟用 `with_no_redirection_bitmap(true)`，並以 `VizCompositorThread` 固定步進排程消除 Windows 32 Hz timer 漂移**（2026-12-03，使用者決定）。
   - 選什麼：`gpu_context::configure_instance_descriptor` 預設 DX12 使用 `DxgiFromVisual` 並允許環境變數覆寫（如 `hwnd` 供 RenderDoc 使用）；`wgpu_renderer::swap_chain_alpha_mode` 優先選 `Opaque`；`window.rs` 在 Windows 上啟用 `WS_EX_NOREDIRECTIONBITMAP`（避開 `winit` `hbrBackground = NULL` 冗餘黑色 redirection surface）；`viz::thread::advance_interval` 沿固定格點推進 `next_begin_frame` 與 `deadline_tick_at`。
   - 不選什麼：不選自寫 Win32 DirectComposition COM（`4B`，須新增大量 `unsafe` 與 `soundness.md` 維護成本），也不引入全域 `timeBeginPeriod(1)`。
   - 理由：零 `unsafe`、改動精簡且於 Windows 11（RX 7900 XTX、WARP、`hwnd` 覆寫與 `about:gpucrash`）真視窗實測全數通過。
5. **決定 6（第 4 段）：選 `6A`——全平台 swapchain 統一設定 `desired_maximum_frame_latency = 1`**（2026-12-03，使用者決定）。
   - 選什麼：`wgpu_renderer::configure_surface` 顯式將 `SurfaceConfiguration::desired_maximum_frame_latency` 設為 `SWAP_CHAIN_MAX_FRAME_LATENCY = 1`（由 `wgpu` 依各平台後端能力夾緊套用），取代 `get_default_config` 預設的 `2`。
   - 不選什麼：不選僅在 Windows 設定（`6B`，造成跨平台延遲行為不一致且讓 macOS／Linux 多排一拍）。
   - 理由：對齊 Chromium `SwapChainPresenter` 的 `SetMaximumFrameLatency(1)`，避免互動 resize 與輸入在 swapchain 管線多排一幀陳舊畫面（約省 16.7 ms）。
6. **決定 7（第 4 段）：選 `7B`——閒置首拍 resize 立即送出（作用中分頁已畫出首幀或已崩潰後），並於 `FrameTokenChanged` 解除背壓時一併管線化 flush `pending_resize`／`pending_sidebar_width`**（2026-12-03，使用者決定）。
   - 選什麼：`BrowserView` 新增純狀態機旗標 `resize_coalescing_active`（零 `Instant` 依賴）；閒置無待處理 resize、無分頁背壓且作用中分頁已呈現首幀（`WebContents::has_drawn_frame()`）或已崩潰時，首筆 `schedule_resize`／`resize_sidebar` 直接套用並送出 `UpdateVisualProperties` 與 `DisplayMsg::Resize` 隨後進入合併狀態，同拍內高頻事件（與首幀前平台重播的過期啟動尺寸）照舊合併；當主分頁 `FrameTokenChanged` 解除背壓時，一併管線化 flush `pending_resize`／`pending_sidebar_width`（經 `BrowserWindow::on_contents_event` 補發 `DisplayMsg::Resize`）與 `WebContents::flush_deferred_resize`，直到空閒 `on_ui_begin_frame` 才清除 `resize_coalescing_active` 並退訂。
   - 不選什麼：不選只做首拍立即送出而連續拖曳仍只等 `UiBeginFrame`（`7A`，快頁會在 `UiBeginFrame` 與分頁 `BeginFrame` 撞拍落回 30 FPS 交替拍）。
   - 理由：消除起拖／反轉 ~16–24 ms 相位差、讓快頁連續拖曳對齊每一拍 60 Hz `BeginFrame`，同時仍嚴格維持每拍最多 1 次 Chrome 重畫與單筆在途背壓，且避免啟動過期 `WM_SIZE` 污染首幀排版。
7. **決定 5（第 4 段）：選 `5B`——視窗模式改為僅同步 raster 可見區（`NOW`）立即啟用出圖，離屏預畫（`SOON`）改由 `CompositorRunner` 閒置分批近至遠補畫並加上 64 ms 縮放後防抖**（2026-12-03，使用者決定）。
   - 選什麼：`LayerTreeHostImpl` 拆出 `PrepareTilesMode::{FullInterest, VisibleOnly, PrepaintChunk(usize)}`；視窗模式（`!wait_for_all_pipeline_stages_before_draw`）於 commit 與捲動走 `VisibleOnly`（保留完整 interest rect 既有 tile、只同步 raster 可見區），無任務與無 deadline 時由 `CompositorRunner` 每次執行 1 批（`num_threads.max(4)` 塊）近至遠 `PrepaintChunk` 並隨時讓位於新訊息；viewport resize commit 後加 64 ms 閒置防抖（初次載入不延遲、捲動立即清除），避免連續拖曳空檔把作廢 tile 塞滿 Viz 上傳佇列；headless 與單執行緒測試維持 `FullInterest`。
   - 不選什麼：不選只改 resize 當幀暫時縮小 interest rect（`5A`，只在縮放當幀有效且無法把一般動畫／捲動／載入的離屏預畫從同步關鍵路徑移開）；完整非同步雙樹 pending-tree `TileManager`（`TileTaskManager`＋背景 raster＋checkerboard）留入「之後的可能」。
   - 理由：在維持零 checkerboard、單樹記憶體預算與純安全 Rust 的前提下，把連續 resize 單幀 `TileManager::PrepareTiles` 由 11–20 ms 壓至平均 ~4.3–4.5 ms（降幅 >60%），停手或捲動後立刻在背景補齊離屏捲動緩衝。

## 待決定

無。

## 之後的可能

- **完整非同步雙樹 `TileManager`（`TileTaskManager`＋背景執行緒 raster＋checkerboard）與 GPU raster（`vello_gpu`）**：讓 pending tree 在背景非同步 raster、active tree 持續出圖（超出預算時暫畫 checkerboard／低解析度 tile），解決大面積複雜頁面或高 DPI 下單幀可見區 CPU raster 仍超過 16 ms 的上限（[RFC 0095](../0095-vello-gpu/README.md)、[RFC 0096](../0096-raster-speed/README.md)）。
- **系統 VSync 驅動 `VizCompositorThread`**：以顯示器真實 VSync（支援 120Hz/144Hz）取代固定 16.667 ms 軟體計時器，進一步縮短相位延遲並解鎖高刷新率拖拉與捲動。
- **`cc::CompositorTimingHistory` 動態 deadline**：依近期主執行緒與 raster 耗時自動調整 commit deadline，對剛跨過 8 ms 的中等頁面自動延長至 VSync 前緣。
- **Windows 高解析度 timer（`timeBeginPeriod(1)`）與多層 DirectComposition overlay**：前者改善 Windows 短 timer（包含慢主幀超時與 `setTimeout(1)`），後者供日後硬體合成與影片 overlay 使用。

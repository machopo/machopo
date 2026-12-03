# RFC 0155 的細節：流暢 Resize

這份是 `README.md` 的技術補充，集中記錄：(1) 2026-12-03 `main`（`4dffb271`）現況盤點；(2) 三大平台（Windows／macOS／Linux Wayland & X11）於 `winit` 0.30 與 `wgpu` 30 下的事件迴圈與 surface 風險盤點；(3) 各階段狀態機與邊界條件；(4) 設計選項完整比較與 Chromium 類別對照。結論與定案以 `README.md` 為準。

---

## 1. 現況盤點

基準：2026-12-03，`main` `4dffb271`。

### 1.1 視窗與側邊欄 Resize 路徑

- `crates/shell/src/window.rs`：
  - `WindowEvent::Resized` 同步呼叫 `running.browser.resize(size_of(new_size), f32_from_f64(scale))`，無事件合併或節流。
  - `WindowEvent::ScaleFactorChanged` 立刻呼叫 `view.resize(size_of(running.window.inner_size()), ...)`，隨後作業系統又送出 `WindowEvent::Resized`，跨螢幕拖拉時連續觸發兩次 resize。
  - 自動化 `Input::SetBounds` 透過 `window.request_inner_size(wanted)`：Wayland 立即回傳 `Some(applied)` 並當場呼叫 `browser.resize` 與 `done.done()`；Windows／macOS／X11 回傳 `None` 並存入 `self.resized = Some(done)`，待對應 `WindowEvent::Resized` 到達後回答 `done.done()`。另有 `ASKED_SIZE_KEPT`（1 秒）防止 Wayland 初始 `configure` 蓋回舊尺寸。
- `crates/shell/src/browser_window.rs`：
  - `BrowserWindow::resize` 先呼叫 `self.view.resize(size, scale)`（同步重排、重畫並提交 `BROWSER_FRAME_SINK` root 幀），再送 `VizMsg::Display(DisplayMsg::Resize(size))`。
  - 建立 tab 時傳給 renderer 的 `RendererFlags::wait_for_all_pipeline_stages_before_draw` 為 `false`。
- `crates/shell/src/browser_view.rs`：
  - `BrowserView::new` 在 `gpu.is_some()` 時已向 Viz 註冊 `BROWSER_FRAME_SINK` 的 `BeginFrameObserver`，但目前 `on_begin_frame` 是空閉包 `|_| {}`；`SingleThreadProxy`（`crates/compositor/src/single_thread_proxy.rs`）已實作 `set_needs_begin_frame(bool)` 與 `did_not_produce_frame()`，尚未由 `BrowserView` 呼叫。
  - `BrowserView::resize` 與 `BrowserView::resize_sidebar` 每次呼叫皆立刻執行 `relayout()` → `WebContents::resize` → `update()` → `chrome.tree.paint()` → `SingleThreadProxy::composite()`。
- `crates/browser/src/web_contents.rs`：
  - `WebContents::resize` 只要 `(viewport_size, device_scale_factor)` 與上次不同，便無條件呼叫 `local_surface_id_allocator.generate_id()` 並送出 `RendererMsg::UpdateVisualProperties`，無任何 `ack_pending` 節流。
  - `BeginFrameObserver::with_frame_token` 目前只收 `token: u64`（`ContentsEvent::FrameTokenChanged(FrameSinkId, u64)`），未將 `viz::ActivatedSurface.local_surface_id` 傳回 `WebContents`。

### 1.2 Renderer Compositor 排程現況

- `crates/compositor/src/proxy_impl.rs`：
  - `ProxyImpl::begin_frame` 在 `wait_for_all_pipeline_stages_before_draw == false` 時發出 `ToMainThread::BeginMainFrame` 後，立即呼叫 `self.draw_or_answer()`（回覆 `DidNotProduceFrame`），不設 `begin_frame_pending`。
  - `ProxyImpl::commit` 完成 `prepare_tiles()` 與 `activate()` 後呼叫 `finish_begin_frame()`，但因 `begin_frame_pending == false`，不會送出剛做好的幀，必須等下一個 16.67 ms `BeginFrame` 才在 `draw_or_answer()` 送出。
- `crates/compositor/src/proxy_main.rs`：
  - `CompositorRunner::run` 目前是無逾時的 `while let Ok(task) = self.rx.recv()`，尚未管理 per-proxy deadline。

### 1.3 Windows DX12 SwapChain 現況

- `crates/viz/src/gpu_context.rs`：
  - `instance_with` 未指定 `descriptor.backend_options.dx12.presentation_system`，在 `wgpu` 30 上預設為 `Dx12SwapchainKind::DxgiFromHwnd`（走 `IDXGIFactory2::CreateSwapChainForHwnd` 搭配 `DXGI_SCALING_STRETCH`）。
- `crates/viz/src/wgpu_renderer.rs`：
  - `Output::surface` 以 `surface.get_default_config(...)` 取得預設設定後只覆寫 `format`、`present_mode` 與 `usage`，沿用預設 `alpha_mode`（在 `wgpu-hal` 30 DX12 `VisualFromWndHandle` 下首選為 `CompositeAlphaMode::Auto`，且因 `caps.alpha_modes` 包含 `Auto` 而直接對應至 `DXGI_ALPHA_MODE_UNSPECIFIED`，改用 `DxgiFromVisual` 時必須顯式選 `CompositeAlphaMode::Opaque` 以對應 `DXGI_ALPHA_MODE_IGNORE`）。
  - `WgpuRenderer::resize` 已透過 `apply_surface_resize` 將 `surface.configure()` 延後至 `draw()` 前合併執行。

---

## 2. 跨平台事件迴圈與 Surface 風險矩陣

基準依賴版本：`winit` 0.30.13、`wgpu` / `wgpu-hal` / `wgpu-core` 30.0.1（均已直接檢視原始碼確認）。

| 平台 | 實際行為與潛在風險 | 本 RFC 對應設計 |
| --- | --- | --- |
| **Windows（`WM_ENTERSIZEMOVE`）** | 拖住視窗邊緣進入 `DefWindowProc` modal sizing loop 後，`winit` 外層迴圈暫停，**`about_to_wait` 與 `ControlFlow::WaitUntil` 均不觸發**；若用 `WaitUntil` 排程 UI 合併會凍結至放開滑鼠。相對地，`EventLoopProxy::send_event`（`PostMessageW(USER_EVENT_MSG_ID)`）在 modal loop 內照常派送。 | UI 合併一律由 Viz `BeginFrame` 經 `EventLoopProxy::send_event` 驅動，完全不依賴 `about_to_wait`／`WaitUntil`。 |
| **Windows（15.6 ms timer）** | 預設系統計時器 tick 約 15.6 ms；`CompositorRunner` 以 `recv_timeout(8 ms)` 等待 commit deadline 時，快頁靠 channel 喚醒不受影響，但慢頁超時可能拉長至 ~15.6–31 ms。 | 有 compositor 捲動（`needs_redraw`）一律走 `IMMEDIATE`（0 ms）；等待期間收到捲動立即提前觸發；且慢主幀進行中（`main_frame_in_flight`）後續 `BeginFrame` 不重複等待，最多僅在慢主幀起頭超時一次。 |
| **Windows（DX12 SwapChain）** | `DxgiFromHwnd` 在等待同步期間由 DWM 拉伸舊幀。`wgpu` 30 內建 `DxgiFromVisual`（`dcomp.dll` + `CreateSwapChainForComposition`）可零 `unsafe` 消除拉伸，但須顯式設 `CompositeAlphaMode::Opaque`，並實測 `WS_EX_NOREDIRECTIONBITMAP`、WARP、device lost 重建與 `COPY_SRC` 截圖。 | 第 3 段先在 Windows 11 實測驗證後再定案；保留 `.with_env()` 允許以 `WGPU_DX12_PRESENTATION_SYSTEM=hwnd` 切回。 |
| **macOS（AppKit + Metal）** | 拖拉期間 `CFRunLoop` 進入 `NSEventTrackingRunLoopMode`。`winit` 的 `EventLoopProxy`（`CFRunLoopSource`）註冊於 `kCFRunLoopCommonModes`，拖拉期間照常觸發；但重入排隊的 `queue_closure` 僅在 `kCFRunLoopDefaultMode` 跑，不可在 `Resized` 裡反向呼叫會重入的視窗方法。跨 Retina 螢幕拖曳會連續送 `ScaleFactorChanged` + `Resized`。 | 採 `EventLoopProxy` 喚醒，且將 `(size, scale)` 合併成單一待套用目標，避免跨螢幕雙重全量重畫。 |
| **Linux（Wayland + Vulkan）** | 收到 `xdg_surface.configure` 時 `winit` 立即更新 `set_window_geometry` 與 `wp_viewport.set_destination`，期待 client 盡快 commit 新尺寸 buffer；若 `DisplayMsg::Resize` 跟著 renderer 背壓被卡住，不只會被 compositor 拉伸，還可能讓 Vulkan `vkAcquireNextImageKHR` 反覆回傳 `Outdated` 用舊尺寸空轉重建。另 `request_inner_size` 同步回傳 `Some(applied)` 且有 `ASKED_SIZE_KEPT`。 | UI 與 renderer 背壓分層：UI 每 16.67 ms 照常送出新尺寸 root 幀與 `DisplayMsg::Resize`；只有 `WebContents` 往 renderer 送出的 `LocalSurfaceId` 受背壓節流。自動化 `SetBounds` 走立即 flush，不干擾 `Some(applied)` 與 `ASKED_SIZE_KEPT`。 |
| **Linux（X11）** | `winit` 0.30 未實作 `_NET_WM_SYNC_REQUEST`，拖拉時高頻連發 `ConfigureNotify` → `Resized`，無 modal loop 限制。 | 60Hz 合併與背壓直接受惠。 |

---

## 3. 各階段狀態機與邊界條件

### 3.1 第 1 段：UI `BeginFrame` 合併與 `WebContents` 背壓時序

```text
[拖拉視窗邊緣 / 側邊欄]
  WM_SIZE / Resized(801x600) @ t=0ms
    → BrowserWindow::schedule_resize(801x600, scale)
      → pending_resize = Some((801x600, scale))
      → BrowserView::request_ui_begin_frame() → SetNeedsBeginFrame(true) to Viz
    → Viz 閒置中 (now >= next_begin_frame) → 立刻回送 UiBeginFrame (t≈0.1ms)
      → BrowserWindow::on_ui_begin_frame():
        1. 取出 pending_resize(801x600)
        2. BrowserView::resize_interactive(801x600, scale)
           → WebContents::resize_interactive(web_size, scale):
             - 無 ack_pending → 推進 lsid=1、設 ack_pending=(lsid=1, ttl=6)、送 UpdateVisualProperties(lsid=1)
           → chrome.tree.paint() + SingleThreadProxy::composite() 送 BROWSER(deps=[Tab(1)], deadline=4)
        3. 送 DisplayMsg::Resize(801x600)
        4. 若無剩餘 pending 工作，SetNeedsBeginFrame(false)

  WM_SIZE / Resized(803x600, 806x600, 810x600) @ t=3ms, 7ms, 12ms
    → 全部合併覆寫為 pending_resize = Some((810x600, scale))
    → UI 執行緒零 paint、零 raster、零 IPC

  Renderer 處理 UpdateVisualProperties(lsid=1) @ t=1~6ms (搭配第 2 段 commit deadline)
    → 提交 Tab(lsid=1) 給 Viz
    → Viz 立刻激活 Tab(1) → 連鎖激活 BROWSER → draw_and_swap() 一次同步畫出 801x600！
    → Viz 透過 on_frame_token(token, lsid=1) 通知 UI 執行緒
      → WebContents 看到 lsid=1 >= ack_pending(1) → 解除 ack_pending！

  下一個 Viz BeginFrame @ t=16.7ms
    → 取出 pending_resize(810x600) → 推進 lsid=2 → 同步循環，穩在 30–60 FPS！
```

**慢頁面（超過 1 拍、仍在 4 幀內或超時）情境**：
- 若 `t = 16.7 ms` 時 `Tab(1)` 尚未啟用（`ack_pending = Some((lsid=1, ttl))`）：
  - `BrowserView` 在 `t = 16.7 ms` 依然以新視窗尺寸 `810×600` 重排並提交新 chrome root 幀＋`DisplayMsg::Resize(810×600)`（滿足 Wayland `configure` 與即時更新瀏覽器外框），但 `WebContents::resize_interactive` **只更新 `desired_visual_properties = (web_810, scale)`，不推進 `lsid=2`**。
  - 因此 `BrowserView` 的 `surfaces_drawn` 仍指向 `Tab(1)`（序號未前進 → `resized == false` 或仍維持對 `Tab(1)` 的單次等待），不會把 Viz pending 推成 `Tab(2)` 超車 `Tab(1)`！
  - 一旦 `Tab(1)` 在第 2 或第 3 幀啟用，Viz 立刻喚醒繪製並回報 `lsid=1`，`WebContents` 馬上解除背壓並請求下拍送出 `desired_visual_properties`（`810×600, lsid=2`）。
  - 若頁面卡死超過 `ttl`（例如 6 個 UI `BeginFrame` ≈ 100 ms），背壓強制解除並送出最新 `desired_visual_properties`（確保卡死恢復後最終尺寸一致）；同時因 Viz 在第 4 幀逾時已強制啟用並記下 `expired_dependencies`，畫面仍保持互動不凍結。

**特別注意的細節**：
- 當 `WebContents` 解除背壓後發現 `desired_visual_properties != last_sent` 時，即使使用者此時**已經停手不再移動滑鼠**（沒有新的 `Resized` 事件），`BrowserView` 必須自動再呼叫一次 `request_ui_begin_frame()`，確保最後停手的精確尺寸必定送給 renderer 並重繪收斂，絕不遺漏尾幀！
- 側邊欄拖曳（`resize_sidebar`）與視窗 resize 應共用同一個 `BrowserView` `BeginFrame` 排程器（例如 `pending_sidebar_width: Option<f32>`），在 `on_ui_begin_frame` 裡一次合流處理後呼叫單次 `relayout()` + `update()`。
- 當 `BrowserView` 收到 `UiBeginFrame` 卻沒有產生新 frame（例如已提前被自動化立即 `resize` 清空），必須呼叫 `self.compositor.did_not_produce_frame()` 並關閉 `set_needs_begin_frame(false)`，避免 `BeginFrameSource` 的 `client.pending` 卡死（[crates/viz/src/begin_frame_source.rs](../../crates/viz/src/begin_frame_source.rs) 規則：未回答的 `BeginFrame` 不會再發下一個）。

### 3.2 第 2 段：`ProxyImpl` Commit Deadline 狀態轉移

```text
ProxyImpl::begin_frame(args):
  starts_main_frame = wants_main_frame && !main_frame_in_flight
  if starts_main_frame:
      send_begin_main_frame(args)
  if starts_main_frame && wait_for_all_pipeline_stages_before_draw:
      begin_frame_pending = true
      commit_deadline = None          // 無限等待（headless / web tests）
  else if starts_main_frame && !needs_redraw && commit_deadline_duration.is_some():
      begin_frame_pending = true
      commit_deadline = Some(now + d) // REGULAR 模式（預設 8 ms）
  else:
      draw_or_answer()                // IMMEDIATE 模式（含捲動中與慢主幀進行中）
```

- `ProxyImpl::commit` / `begin_main_frame_aborted`：清 `commit_deadline = None`，呼叫 `finish_begin_frame()`（若 `begin_frame_pending` 為真則立刻 `draw_or_answer()`）。
- `ProxyImpl::did_scroll`：設 `needs_redraw = true`；若 `commit_deadline.is_some()`，立即清 `commit_deadline = None` 並呼叫 `finish_begin_frame()`（搶佔升級為 `IMMEDIATE`，讓捲動當拍立刻送出）。
- `ProxyImpl::on_begin_frame_deadline`（由 `CompositorRunner` 到時呼叫）：清 `commit_deadline = None`，呼叫 `finish_begin_frame()`；接著 `update_needs_begin_frame()`（若 `main_frame_in_flight` 仍為真且無其他事，先不重複索取，待 commit 到達再設 `needs_redraw = true` 索取下一幀）。
- `ProxyImpl::set_visible(false)`：若正在等 `commit_deadline`，清 `commit_deadline = None` 並呼叫 `finish_begin_frame()` 回覆 `DidNotProduceFrame`，避免隱藏分頁白白阻塞 `BeginFrameSource`。

### 3.3 第 3 段：Windows DX12 `DxgiFromVisual` 驗證清單

開工第 3 段前須於 Windows 11 實測驗證以下項目並記錄結果：

1. `Dx12SwapchainKind::DxgiFromVisual` + `CompositeAlphaMode::Opaque` 在真實 GPU（DX12）與 WARP（`MACHOPO_GPU_ADAPTER=cpu`）均可正常建立並呈現。
2. 比較 `with_no_redirection_bitmap(true)` 與 `false` 在淺色／深色主題下快速拉大視窗時，尚未 present 前右／下緣是否無拉伸且無刺眼閃爍。
3. `python scripts/test.py scenarios --window gpu-crash`（`WgpuRenderer::recreate_context` 丟棄舊 `Surface` 與 `DCompState` 並透過 `MakeSurface` 重建）零錯誤通過。
4. `python scripts/test.py scenarios --window`（特別是 `resize`、`oopif-resize`、`card-corners`、`sidebar*`）截圖讀回（`COPY_SRC`）與像素完全正確。

---

## 4. 設計選項完整比較

### 決定 1（第 1 段）：UI 60Hz 合併驅動方式

| 面向 | 1A（傾向）：Viz `BeginFrame` → `EventLoopProxy` / channel | 1B：UI 執行緒時間戳＋`ControlFlow::WaitUntil` |
| --- | --- | --- |
| Windows `WM_ENTERSIZEMOVE` modal loop | **正常運作**（`PostMessageW` 照常派送 `UserEvent`） | **失效**（`about_to_wait`／`WaitUntil` 停擺，尾幀卡死至放開滑鼠） |
| macOS `NSEventTrackingRunLoopMode` | **正常運作**（`CFRunLoopSource` 在 `kCFRunLoopCommonModes`） | 正常運作（`EventLoopWaker` 在 `kCFRunLoopCommonModes`） |
| Linux Wayland / X11 | **正常運作**，且與 Viz 繪製節奏自然對齊 | 正常運作，但時鐘與 Viz 16.67 ms 節拍不同步 |
| 閒置後首拍延遲 | **零額外延遲**（`now >= next_begin_frame` 立即回送） | 零額外延遲 |
| 與現有架構契合度 | 直接複用 `SingleThreadProxy::set_needs_begin_frame` 與 `BROWSER_FRAME_SINK` | 需在 `window.rs` 與 `windowless.rs` 各自維護 timer |
| Chromium 對照 | 對應 `ui::Compositor` 訂閱 Viz `BeginFrame` | 無對應 |

### 決定 2（第 1 段）：`WebContents` Resize 背壓確認訊號

| 面向 | 2A-1（傾向）：Viz activation 帶 `LocalSurfaceId` + UI frame 逾時 | 2A-2：Viz submission 帶 `LocalSurfaceId` + UI frame 逾時 | 2B：新增 Renderer → Browser `VisualPropertiesAck` IPC |
| --- | --- | --- | --- |
| 無 OOPIF 頁面表現 | 收到新幀即激活，立刻解除背壓 | 與 2A-1 相同（同一次 submit 呼叫內） | 略早於 GPU 上傳／Viz 攝入，但可能過早送下一版 |
| 內嵌 OOPIF 頁面表現 | `Tab(N)` 激活（同步完成或 4 幀逾時）才推 `N+1`，不餓死 OOPIF 同步 | 主頁提交即推 `N+1`，可能讓 `OOPIF(M)` 被 `OOPIF(M+1)` 超車餓死 | 同 2A-2，且無法感知 Viz 實際是否激活 |
| 協定與程式碼成本 | 最低：擴充既有 `on_frame_token` 帶上已有之 `ActivatedSurface.local_surface_id`，零新 IPC | 需新增 `on_surface_submitted` 回呼與 `ContentsEvent` 變體 | 最高：新增跨行程 IPC 訊息、IO 驗證與 renderer 端回報點 |
| 慢頁／卡死／隱藏防護 | UI `BeginFrame` 計數上限（6 幀）＋崩潰／換行程／隱藏清空 | 同左 | 仍須處理卡死與崩潰逾時 |
| Chromium 對照 | 對應 `RenderWidgetHostImpl::OnRenderFrameMetadataChangedAfterActivation` | 近似 `DidReceiveCompositorFrameAck` | 舊版 `ViewHostMsg_UpdateRect`（已被 Surface sync 取代） |

### 決定 3（第 2 段）：`ProxyImpl` BeginImplFrame Commit Deadline

| 面向 | 3A（傾向）：動態 `IMMEDIATE` / `REGULAR`（預設 8 ms）＋捲動搶佔 | 3B：一律等固定短 deadline | 3C：完整歷史耗時估算器（`CompositorTimingHistory`） |
| --- | --- | --- | --- |
| 快頁面 resize／rAF 延遲 | **1 幀內完成**（省 ~16.7 ms） | 1 幀內完成 | 1 幀內完成 |
| 慢頁面捲動（尤其 Windows 15.6 ms timer） | **不掉幀**（捲動一律 `IMMEDIATE`，等待中收到捲動立即搶佔） | **風險高**（每次超時在 Windows 睡到 15.6–31 ms 拖垮捲動） | 不掉幀，但初期樣本未穩前仍需保守策略 |
| 實作與測試成本 | 中等（~120 行，純狀態機可決定性測試） | 低 | 高（統計滑動視窗、百分位估計、調整測試困難） |

### 決定 4（第 3 段）：Windows DirectComposition 整合方式

| 面向 | 4A（傾向）：`wgpu` 內建 `Dx12SwapchainKind::DxgiFromVisual` + `Opaque` | 4B：自寫 Win32 DirectComposition COM + `SurfaceTargetUnsafe::CompositionVisual` |
| --- | --- | --- |
| `unsafe` 程式碼 | **零 `unsafe`** | 需新增 Win32 COM `unsafe` 並維護 `soundness.md` |
| 改動規模 | ~20 行，含 `.with_env()` 除錯逃生口 | 數百行 COM 生命週期、device lost 與多執行緒同步 |
| DWM 拉伸消除 | `CreateSwapChainForComposition` 1:1 釘左上角不拉伸 | 同左，且可額外掛底色 visual |
| 風險 | 須實測放大未覆蓋緣底色、WARP 與 device lost（可先驗證再決定是否需 4B） | 維護負擔高且與 `wgpu` 升級耦合 |

---

## 5. Chromium 類別對照

| machopo（本份） | Chromium / cc / Viz 對應 |
| --- | --- |
| `BrowserView` 訂閱 `BROWSER_FRAME_SINK` `BeginFrame` | `ui::Compositor` 透過 `cc::SingleThreadProxy` 訂閱 `BeginFrameSource` |
| `WebContents` resize 背壓（`resize_ack_pending`） | `content::RenderWidgetHostImpl::visual_properties_ack_pending_` 與 `SynchronizeVisualProperties` |
| `BeginFrameObserver::on_frame_token(token, local_surface_id)` | `viz::Surface::ActivateFrame` → `RenderWidgetHostImpl::OnRenderFrameMetadataChangedAfterActivation` |
| `ProxyImpl` `IMMEDIATE` / `REGULAR` commit deadline 與捲動搶佔 | `cc::Scheduler::BeginImplFrameDeadlineMode`（`IMMEDIATE` / `REGULAR`）與 `OnScroll` 提前結束 deadline |
| `wgpu::Dx12SwapchainKind::DxgiFromVisual` + `WS_EX_NOREDIRECTIONBITMAP` | `gl::DirectCompositionSurfaceWin` / `ui::DirectCompositionChildSurfaceWin`（`CreateSwapChainForComposition`） |

---

## 參考資料

- [RFC 0151：Resize 視覺同步](../0151-resize-surface-sync/README.md) 與 [details.md](../0151-resize-surface-sync/details.md)
- [RFC 0095：tile 的 raster 花在哪裡、上傳，和 GPU raster（vello_gpu）的評估](../0095-vello-gpu/README.md)
- [RFC 0096：tile 的 raster 的速度](../0096-raster-speed/README.md)
- Chromium：`content/browser/renderer_host/render_widget_host_impl.cc`（`SynchronizeVisualProperties`、`visual_properties_ack_pending_`）、`cc/scheduler/scheduler.cc`（`ScheduleBeginImplFrameDeadline`）、`ui/compositor/compositor.cc`、`ui/gl/dcomp_presenter.cc`
- `wgpu` 30.0.1：`wgpu_types::Dx12SwapchainKind::DxgiFromVisual`、`wgpu_hal::dx12::dcomp`
- `winit` 0.30.13：`platform_impl::windows::event_loop`、`platform_impl::macos::observer`、`platform_impl::linux::wayland::window::state`

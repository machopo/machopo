# RFC 0156 的細節：Viz 平台視窗合成與系統真實 VSync

這份是 `README.md` 的技術補充，集中記錄：(1) 2026-12-04 `main`（`c6049e63`）現況盤點；(2) Chrome（Chromium）與 Ladybird 三平台視窗合成與 VSync 逐項對照；(3) `viz_platform` 介面與 `VizCompositorThread`／`CrGpuMain` 雙執行緒狀態機草案；(4) 設計選項完整比較與 Chromium 類別對照。第 1、3、4 節是開工前的盤點和草案，留著當時的樣子：各段實際怎麼做（例如 macOS 只用 `CADisplayLink`、Linux 用子 surface）以 `README.md` 的「詳細設計」和「已決定的事項」為準。

---

## 1. 現況盤點

基準：2026-12-04，`main` `c6049e63`（已完成 RFC 0155 純管線底座）。

### 1.1 Viz 排程與呈現現況

- `crates/viz/src/thread.rs`：
  - `BEGIN_FRAME_INTERVAL` 寫死為 `Duration::from_micros(16_667)`（固定 60 Hz 軟體計時器），靠 `advance_interval` 吸收粗粒度 timer 超時，完全沒有系統 VSync 訊號源，無法跟隨 120 Hz ProMotion 或 144/240 Hz 顯示器。
  - 單一 `VizCompositorThread` 迴圈依序執行：收全部 `VizMsg`（含 `CreateSharedImage` 上傳與 `SubmitCompositorFrame`）→ `flush_shared_images()` → `tick_deadlines()` → 若 `display.needs_draw()` 直接同步呼叫 `display.draw_and_swap()` → 再檢查 `next_begin_frame` 派發 `BeginFrame`。只要 `draw_and_swap()` 內部的 `surface.configure()` 或 `get_current_texture()` 阻塞，整條排程迴圈的 `BeginFrame` 派發與下一批 `on_frame_token` 都會一起卡死。
  - 沒有 `DisplayScheduler` 或 `pending_swaps` 控制：每次 `needs_draw` 為真就立刻畫，未對齊 VSync 呈現窗口。
- `crates/viz/src/begin_frame_source.rs` 與 `crates/protocol/src/viz.rs`：
  - `BeginFrameArgs` 僅包含 `sequence: u64` 與 `frame_time: f64`，沒有 `interval` 或 `deadline`；`crates/compositor/src/proxy_impl.rs` 只能用寫死 8 ms 的 `DEFAULT_BEGIN_IMPL_FRAME_DEADLINE`，在 120 Hz（8.33 ms）螢幕上過長。
- `crates/viz/src/wgpu_renderer.rs` 與 `crates/viz/src/gpu_context.rs`：
  - 視窗輸出僅有單一 `Output::Surface`，直接使用 `wgpu::Instance::create_surface(window.clone())` 與 `wgpu` 預設設定（Windows 為 DX12 HWND `DXGI_SCALING_STRETCH`，macOS 為預設 `CAMetalLayer` `kCAGravityResize`，Linux 為 Vulkan `VK_KHR_wayland_surface` 或 X11 swapchain）。
  - `WgpuRenderer::target()` 呼叫 `surface.get_current_texture()` 遇到 `CurrentSurfaceTexture::Outdated | Lost` 時只呼叫 `self.reconfigure()` 就直接回傳 `Err(CopyFailure::NotDrawn)` 丟棄該幀，沒有原地重試一次。
  - `WgpuRenderer::resize()` 透過 `apply_surface_resize` 延後至 `draw()` 前呼叫 `surface.configure()`，但每次尺寸改變仍觸發完整 swapchain 重建（Windows `ResizeBuffers` 實測偶發 15–26 ms、Linux Vulkan `vkCreateSwapchainKHR`）。

### 1.2 視窗宿主（`winit` 0.30）現況

- `crates/shell/src/window.rs`：
  - `winit` 視窗與事件迴圈只存在於這一個檔案（其他 `crates/shell` 檔案僅使用 `winit::keyboard` 的鍵盤型別）。
  - 收到 `WindowEvent::RedrawRequested` 時無條件送出 `VizMsg::Display(DisplayMsg::ForceRedraw)`；在 macOS 與 Wayland 連續 resize 期間，系統事件會逼迫 Viz 在尚未完成 4 幀同步前就提前重配 swapchain 畫出陳舊幀。
  - 建窗時直接用 `event_loop.owned_display_handle()` 建 `wgpu::Instance` 與 `surface`，尚未經過獨立的平台呈現層；也尚未傳遞主題底色（Light/Dark）給系統合成器。
- `Cargo.lock` 已含平台 crate：
  - macOS：`objc2`、`objc2-app-kit`、`objc2-quartz-core`、`objc2-metal`
  - Windows：`windows`、`windows-sys`
  - Linux：`wayland-client`、`wayland-protocols`、`smithay-client-toolkit`
  - 跨平台 handle：`raw-window-handle`、`wgpu`、`wgpu-hal`

---

## 2. Chromium 與 Ladybird 逐項對照

### 2.1 三平台視窗合成與 VSync 比較

| 平台 | Chromium（Chrome） | Ladybird | machopo 現況（2026-12-04） |
| --- | --- | --- | --- |
| **Chrome UI** | 跨平台自繪（Views + `ui::Compositor` → Viz） | 三平台原生 UI（macOS AppKit、Linux Qt6/GTK） | 跨平台自繪（`crates/ui` + `crates/shell` → Viz） |
| **macOS 輸出與 VSync** | `SkiaOutputDeviceBufferQueue`（`IOSurface` 池）→ `CARendererLayerTree` + `CAContext` 遠端 `CALayer` 樹；`DisplayLinkMac`（`CVDisplayLink` / `CADisplayLink`，支援 120 Hz ProMotion）＋ `CATransaction` / `AsyncLiveResize` | 獨立 `Services/Compositor` 用 Skia Metal 畫進 `IOSurface`，零拷貝設進 `LadybirdWebView` 的 `CALayer.contents` | `wgpu` 預設 `CAMetalLayer`（`kCAGravityResize` 會拉伸、`presentsWithTransaction = NO`），60 Hz 軟體計時器 |
| **Linux Wayland 輸出與 VSync** | `SkiaOutputDeviceBufferQueue` + `WaylandBufferManagerGpu`（`zwp_linux_dmabuf_v1`）→ `WaylandFrameManager`（`wl_surface`/`wl_subsurface` + `wp_viewport`）；`wl_surface.frame` 節流 + **`xdg_surface.ack_configure` 延遲原子提交（State Latching）** | 獨立 `Services/Compositor` 用 Skia Vulkan 畫進 `DMA-BUF` `SharedImage` → `WaylandPageSurface`（`wl_subsurface`）；resize 追趕期暫時 `hide_page_surface()` 退回 Qt CPU fallback（在半透明 compositor 易殘影） | `wgpu` 直接接 `winit` 主 `wl_surface`；`winit` 提前 `ack_configure`、每拍 `vkCreateSwapchainKHR`、`Outdated` 直接丟幀、60 Hz 軟體計時器 |
| **Linux X11** | `SkiaOutputDeviceX11` + `_NET_WM_SYNC_REQUEST` | Qt `WebContentView::paintEvent` CPU 退路 | `wgpu` Vulkan/GL swapchain + 60 Hz 軟體計時器 |
| **Windows 輸出與 VSync** | `SkiaOutputDeviceDComp` + `DCLayerTree`（純色底色 visual + 內容 visual、`CreateSwapChainForComposition`、`SetSourceSize`、`WS_EX_NOREDIRECTIONBITMAP`）；`VSyncThreadWin` + `DCompositionWaitForCompositorClock`（Win11） | 非主力原生合成器目標（Qt fallback） | `wgpu` 預設 DX12 HWND swapchain（`DXGI_SCALING_STRETCH`、每拍 `ResizeBuffers`），60 Hz 軟體計時器 |
| **排程與 GPU 分工** | GPU process 內拆成 `VizCompositorThread`（排程、聚合、`DisplayScheduler`）與 `CrGpuMain`（GPU 驅動與呈現） | 獨立 `Services/Compositor` process | Browser process 內單一 `VizCompositorThread` 兼做排程與阻塞式 GPU present |

### 2.2 Chromium 類別對照

| 本 RFC 元件 | Chromium 對應類別 | 備註 |
| --- | --- | --- |
| `viz_platform` crate | `//ui/gfx`、`//ui/gl`、`//components/viz/service/display_embedder`（平台層） | 隔離全部平台 FFI `unsafe` 與 `soundness.md`，不依賴 `winit` |
| `viz_platform::VSyncSource` | `viz::ExternalBeginFrameSource` + `ui::DisplayLinkMac` / `gl::VSyncThreadWin` / `ui::WaylandFrameManager` frame callback | 閒置時 `set_active(false)` 停掉硬體 VSync |
| `viz_platform::PlatformPresenter` | `viz::SkiaOutputDevice`（`DComp` / `BufferQueue` / `Vulkan`） | 隱藏底層是 `wgpu::Surface` 還是局部 `wgpu-hal` BufferQueue |
| `viz::DisplayScheduler`（精簡版） | `viz::DisplayScheduler` | 追蹤 `pending_swaps` 上限並合併過期未畫幀 |
| `CrGpuMain` 執行緒 | `CrGpuMain`（`viz::SkiaOutputSurfaceImplOnGpu`） | 先跑在 Browser process 內，為未來獨立 GPU process 預留邊界 |
| `BeginFrameArgs::interval_ms` | `viz::BeginFrameArgs::interval` | 讓 `ProxyImpl` commit deadline 依真實螢幕更新率縮放 |

---

## 3. 核心架構與執行緒狀態機草案

### 3.1 `VizCompositorThread` ↔ `CrGpuMain` 資料流

```text
[OS VSyncSource] ──VSyncTick(ts, interval)──▶ [VizCompositorThread (純 CPU)]
[Browser / Renderers] ──VizMsg──────────────▶   • SurfaceManager / activation / deadline tick
                                                • 立刻回報 on_first_frame & on_frame_token
                                                • HitTestAggregator → 推快照給 Browser
                                                • BeginFrameSource → 發 BeginFrameArgs(interval)
                                                • DisplayScheduler (pending_swaps < MAX_PENDING_SWAPS)
                                                     │
                   ┌─── FIFO 保序訊息 ───────────────┘
                   ▼
             [CrGpuMain (阻塞式 GPU 驅動)]
               • CreateSharedImage / DestroySharedImage / flush_shared_images
               • PlatformPresenter::resize / set_background_color
               • PlatformPresenter::acquire_target (Outdated 自動重試一次)
               • WgpuRenderer::record + queue.submit + PlatformPresenter::present
               • CopyOutputRequest 同步讀回 / about:gpucrash 重建
               • 呈現完送回 SwapAck ──▶ 遞減 VizCompositorThread 的 pending_swaps
```

**關鍵不變式**：

1. **SharedImage 保序**：multi-process renderer 送來的 `CreateSharedImage` 經 `VizCompositorThread` 配額檢查後，與 `DrawFrame` 走**同一條 FIFO channel** 送到 `CrGpuMain`（in-process 的 `GpuSharedImages` 照舊透過 `GpuContext` 共享，但 `submit_lock` 保護 `reconfigure` 與上傳互斥），確保 `CrGpuMain` 繪製某幀時，該幀引用的所有 `SharedImage` 均已就緒；`on_pixels_returned` 必須等 `CrGpuMain` 完成從 `SharedBuffer` 複製並釋放 buffer 後才回報（避免 renderer 提早覆寫同一塊共用記憶體）。
2. **單槽位／有界 `pending_swaps` 防積壓**：當 `pending_swaps >= MAX_PENDING_SWAPS`（第 1 段決定 1 或 2）時，`VizCompositorThread` 照常接收 `SubmitCompositorFrame`、激活 surface 並通知 `on_frame_token`，但**不立即送出下一個 `DrawFrame`**，只標記 `needs_draw = true`；一旦收到 `SwapAck`，立刻重新聚合當前最新已激活的 surface 樹送給 `CrGpuMain`，中間過期幀自動淘汰。
3. **`CopyOutputRequest` 正確性**：`CopyOutputRequest` 掛在該次 `DrawFrame` 上一同送往 `CrGpuMain`，由 `CrGpuMain` 畫完並完成 `Readback::read` 後直接回覆；若 `pending_swaps` 已滿則在 `SwapAck` 後的那次繪製一起帶出，絕不讀回過期舊幀。
4. **`LoseContext` 與 `Shutdown`**：`LoseContext` 送進 `CrGpuMain` 觸發 `PlatformPresenter::recreate_after_device_lost` 與 `GpuSharedImages::context_lost`；`Shutdown` 先結束 `VizCompositorThread` 迴圈、送 `GpuCmd::Shutdown` 並 `join` `CrGpuMain`，確保 GPU device 釋放順序與原本一致。

### 3.2 `PlatformPresenter` 最小安全介面草案

```rust
/// Window-level native handles borrowed only during presenter construction on
/// the UI thread (from `raw-window-handle`, zero `winit` dependency).
pub struct NativeWindowHandles { ... }

/// Abstracts OS-compositor presentation behind a safe Rust boundary (`viz_platform`).
/// Phase 1 / 2A wraps a `wgpu::Surface` backed by a native layer/visual;
/// specific platforms may later upgrade to a `wgpu-hal` BufferQueue (`2B`)
/// without changing `WgpuRenderer`.
pub trait PlatformPresenter: Send + 'static {
    fn resize(&mut self, size: Size, scale: f32);
    fn set_background_color(&mut self, color: Color);
    fn acquire_target(
        &mut self,
        device: &wgpu::Device,
        submit_lock: &Mutex<()>,
    ) -> Result<PresentedTarget, PresentFailure>;
    fn present(
        &mut self,
        queue: &wgpu::Queue,
        target: PresentedTarget,
    );
    fn recreate_surface(
        &mut self,
        instance: &wgpu::Instance,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        submit_lock: &Mutex<()>,
    ) -> Result<(), String>;
}
```

- 注意 **macOS / Windows UI 執行緒規則**：建立 `CAMetalLayer`（掛上 `NSView`）與建立 `IDCompositionTarget`（綁 `HWND`）在 UI 執行緒進行，完成後將 thread-safe 的 presenter 句柄移交給 `CrGpuMain`；若 `about:gpucrash` 需要向 UI 執行緒重新取 handle，沿用既有的 `ShellEvent::MakeSurface`（廣義化為重建請求）回呼機制。

---

## 4. 三平台實作細節與已知風險

### 4.1 第 2 段：Windows（DirectComposition + Compositor Clock）

- **層樹**：UI 執行緒建立 `IDCompositionDevice` → `CreateTargetForHwnd(hwnd, TRUE)` → 根 `IDCompositionVisual` → 子 visual 1（純色底色 surface／effect，填滿視窗，隨主題色更新）＋ 子 visual 2（內容 visual，以 `SurfaceTargetUnsafe::CompositionVisual` 交給 `wgpu` DX12 建立 `CreateSwapChainForComposition` + `CompositeAlphaMode::Opaque`）。視窗開 `WS_EX_NOREDIRECTIONBITMAP` 避免 GDI redirection bitmap 閃黑。
- **VSync**：獨立 VSync 執行緒動態載入 `dcomp.dll` 的 `DCompositionWaitForCompositorClock(0, null, INFINITE)`，每次喚醒送出 `VSyncTick`（並以 `QueryPerformanceCounter`／`DwmGetCompositionTimingInfo` 或平滑間隔估計螢幕 `interval`）；在較舊 Windows 或虛擬機無法取得時依序退回 `IDXGIOutput::WaitForVBlank` → `SoftwareVSyncSource`。
- **已知風險與 `2C` 升級門檻**：
  - WARP（`MACHOPO_GPU_ADAPTER=cpu`）、`about:gpucrash` device lost 重建與 `COPY_SRC` 截圖讀回均須與自建 DComp 樹完整驗證。
  - 若拆開 `CrGpuMain` 後實測折返點仍受 `ResizeBuffers()` 15–26 ms 尖峰影響，依 `2C` 於 Windows presenter 內部評估超額配置 `IDXGISwapChain2`（例如以 256/512 px 階梯進位）＋ `SetSourceSize` + DComp `SetClip`。

### 4.2 第 3 段：macOS（Core Animation + `DisplayLink`）

- **層樹**：UI 執行緒於標準 `NSView`（設 `wantsLayer = YES`）的 root `CALayer` 設主題 `backgroundColor`，掛載自有子層 `CAMetalLayer`：
  - `contentsGravity = kCAGravityTopLeft`（消除預設 `kCAGravityResize` 拉伸變形）；
  - `contentsScale = backingScaleFactor`（必須隨 `ScaleFactorChanged` 同步更新，否則 Retina 座標錯位）；
  - `opaque = YES`、`framebufferOnly = !readback`；
  - 更新 layer `frame` 與 `contentsScale` 時包在 `[CATransaction begin]` + `[CATransaction setDisableActions:YES]` + `[CATransaction commit]` 內，避免 Core Animation 補間動畫拖影。
- **VSync**：以 `CVDisplayLinkCreateWithCGDisplay`（並實機比較 macOS 14+ `CADisplayLink` 對 ProMotion 120 Hz 可變刷新率的行為）喚醒 `VizCompositorThread`，閒置時呼叫 `CVDisplayLinkStop` 省電。
- **已知風險**：
  - `presentsWithTransaction = YES` 搭配背景 `CrGpuMain` 執行緒呼叫 `wgpu` present 極易與 AppKit 主執行緒互相死鎖，不預設啟用；先測 `kCAGravityTopLeft` + 主題底色 + 120 Hz `DisplayLink` 的實際表現。
  - 跨螢幕拖拉（例如從 60 Hz 外接螢幕拖到 120 Hz 內建 ProMotion 螢幕）時，須監聽螢幕變更並重建／重綁對應 display 的 `DisplayLink`。

### 4.3 第 4 段：Linux（Wayland `wl_surface.frame` + X11 退路）

- **VSync**：偵測到 `RawDisplayHandle::Wayland` 時，直接掛 `wl_surface.frame` callback（需在獨立或共用 Wayland event queue 上正確 dispatch，且只在有 client 請求 `BeginFrame` 時掛下一個 callback，避免閒置空轉）；若環境為 X11、XWayland 或 headless，自動退回 `SoftwareVSyncSource`。
- **與 `winit` 0.30 的邊界**：
  - `winit` 0.30（`smithay-client-toolkit`）控制主視窗的 `xdg_toplevel` 與 `xdg_surface.ack_configure`。
  - 第 4 段開工前在 Fedora Wayland 實機做了小原型比較兩種做法（選了 L2，實作見 `README.md` 的「詳細設計」第 4 節）：
    - **方案 L1**：沿用主 `wl_surface` 搭配 `wl_surface.frame` VSync、修掉 `RedrawRequested → ForceRedraw` 與 `Outdated` 原地重試；
    - **方案 L2**：在父 `wl_surface` 下建立自有 `wl_subsurface` + `wp_viewport` 承接 `wgpu` Vulkan surface（避開與 `winit` 父 surface 搶 commit），同時特別驗證半透明視窗 compositor（如 Hyprland）不出現舊幀殘影、分數縮放（133% / 150%）與 `ASKED_SIZE_KEPT` 真視窗情境全數通過。
  - 依 `2C`，若實測 `vkCreateSwapchainKHR` 耗時仍是主要瓶頸，再單獨評估 Vulkan `VK_EXT_external_memory_dma_buf` + `zwp_linux_dmabuf_v1` BufferQueue；實測不是（下面的數字），沒有做。Hyprland 等半透明視窗的 compositor 沒有環境，沒有驗。
- **原型的結果**（2026-12-05，Fedora 45、GNOME 51 Mutter、Radeon 890M RADV、Mesa 26.2.8、60 Hz、縮放 1.3333；選了 L2，理由見 `README.md` 的決定 4.1–4.4）：
  - compositor 有的 globals：`wl_compositor` 6、`wl_subcompositor` 1、`wp_viewporter` 1、`wp_single_pixel_buffer_manager_v1` 1、`wp_presentation` 2、`wp_fractional_scale_manager_v1` 1、`wp_fifo_manager_v1` 1、`wp_commit_timing_manager_v1` 1、`zwp_linux_dmabuf_v1` 5；沒有 `zxdg_decoration_manager_v1`。
  - `winit` 0.30.13 的 Wayland 後端（讀原始碼）：有 `wp_viewporter` 就在主 surface 建 `wp_viewport`，resize 時 `set_destination(視窗邏輯大小)`＋`set_window_geometry`（pending）；初始 commit 之後自己不再 commit 主 surface，靠 app 的 present；`ack_configure` 立刻回；`request_inner_size` 立刻套用。
  - 從 `winit` 的 `wl_display` 另開 event queue 收 frame callback：間隔 p50 16.6 ms，240 次沒漏；`wp_presentation` 的 refresh 16,667,080 ns。空 commit 要 callback：120 次 0 逾時，抖動 0.1–34 ms；空 commit 的 presentation feedback 120 次回 50 次。
  - `surface.configure`（`vkCreateSwapchainKHR`）300 個尺寸 ×5 組：p50 1.8 ms、p99 3.1–3.8 ms、最大 5.5 ms，沒有回過 `Outdated`。present 在 `Fifo` 和 `Mailbox` 都 < 0.6 ms，最小化時也不卡；最小化時 callback 停。
  - Mesa 的 Vulkan WSI（讀原始碼）：沒有 `wp_fifo_v1` 時 `Fifo` 的 present 自己等 frame callback，沒有逾時；`Mailbox` 不等；resize 不回 out-of-date；對 app 給的 `wl_surface` 用 proxy wrapper 和自己的 queue。

---

## 5. 設計選項完整比較

| 決定 | 選定 | 其他考慮過但未選的選項 | 不選的主要理由 |
| --- | --- | --- | --- |
| **決定 1：`unsafe` 位置** | **1A**：獨立 `viz_platform` crate + 專屬 `soundness.md`（禁止依賴 `winit`） | **1B**：直接放寬 `crates/viz`；**1C**：塞進 `crates/ipc` | `1B` 讓處理不可信 renderer 輸入的整顆 `viz` 失去編譯器 `unsafe` 防護；`1C` 把視窗／GPU FFI 污染進 renderer 依賴樹 |
| **決定 2：呈現輸出路線** | **2C**：統一 `PlatformPresenter`，先以 `2A` 打通三平台再局部升級 `2B` | **2A**：寫死永遠只用 `wgpu::Surface`；**2B**：一開始三平台全做 `wgpu-hal` BufferQueue | `2A` 堵死後續消除 `ResizeBuffers`/`vkCreateSwapchainKHR` 的路；`2B` 前期跨三平台 `wgpu-hal`、DMA-BUF modifier 與自管 fence 風險過高且 macOS 未必需要 |
| **決定 3：OS 合成層數** | **3A**：純主題底色層＋單一內容層（預留多層擴展） | **3B**：直接實作多層 OS 合成樹（Chrome／網頁／覆蓋層分離） | `3B` 須同時解 `OverlayProcessor`、三平台圓角裁切、`over_surfaces` Z-order、多層 `captureWindow` 讀回與 Wayland 多 subsurface 殘影；`3A` 本身就是日後 `3B` 的樹根與退路 |
| **決定 4：VSync 與執行緒** | **4A**：三平台 `VSyncSource` + `BeginFrameArgs.interval` + `VizCompositorThread`／`CrGpuMain` 雙執行緒分離 | **4B**：只接 `VSyncSource`，維持單條 `VizCompositorThread` | 搭配 `2C` 第一輪仍走 `wgpu::Surface`，`4B` 無法阻止 `ResizeBuffers`/`vkCreateSwapchainKHR`/`AutoVsync` 阻塞反咬 `BeginFrame` 與背壓解除 |
| **決定 5：分階段順序** | **5A**：第 1 段底座 → 第 2 段 Windows → 第 3 段 macOS → 第 4 段 Linux | **5B**：先 macOS → Linux → Windows | 本機開發環境為 Windows 11，先在 Windows 打磨 `PlatformPresenter` 與 `VSyncSource` 介面可大幅縮短迭代與返工成本 |

---

## 參考資料

- Chromium `ui/accelerated_widget_mac/ca_renderer_layer_tree.mm`、`ui/display/mac/display_link_mac.mm`
- Chromium `components/viz/service/display_embedder/skia_output_device_dcomp.cc`、`ui/gl/dc_layer_tree.cc`、`ui/gl/vsync_thread_win.cc`（`DCompositionWaitForCompositorClock`）
- Chromium `ui/ozone/platform/wayland/host/wayland_frame_manager.cc`、`wayland_window.cc`（`ack_configure` latching 與 `wl_surface.frame`）
- Chromium `components/viz/service/display/display_scheduler.cc`、`components/viz/service/display_embedder/skia_output_surface_impl_on_gpu.cc`
- `wgpu` 30：`SurfaceTargetUnsafe::{CoreAnimationLayer, CompositionVisual, RawHandle}`、`wgpu::Surface::as_hal`
- Ladybird `Services/Compositor`、`UI/AppKit`（`CALayer` + `IOSurface`）、`UI/Qt`（`WaylandPageSurface` + `DMA-BUF` `SharedImage`）

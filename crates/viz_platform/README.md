# `viz_platform`

Viz 的平台視窗呈現與系統 VSync 邊界（對應 Chromium 的 `//ui/gfx`、`//ui/gl` 與 `//components/viz/service/display_embedder` 平台層）。

## 職責與邊界

- **隔離所有視窗合成與 VSync 相關的平台 FFI `unsafe`**：`viz`、`shell` 與 `browser` 維持 `unsafe_code = "deny"`，所有需要對接 OS 合成器（DirectComposition、Core Animation、Wayland）與顯示器 VSync 的原生程式集中在此 crate，並由 `soundness.md` 與 `scripts/sanity.py unsafe` 守門。
- **嚴格不依賴 `winit` 與上層瀏覽器 crate**：只接受標準 `raw-window-handle` 原生 handle（由 `scripts/sanity.py deps` 強制禁止依賴 `winit`、`browser`、`renderer`、`dom*`、`shell`、`ui`、`viz`），以便未來替換視窗宿主時零改動沿用。
- **不給 renderer 側依賴**：屬於 Browser 側 crate（由 `scripts/sanity.py boundary` 強制守門）。

## 主要抽象

- `VSyncSource` 與 `SoftwareVSyncSource`（`src/vsync.rs`）：以真實顯示器 VSync（push channel）或無漂移固定步進軟體計時器（`advance_interval`）驅動 Viz 的 `BeginFrame` 節拍；支援閒置停用（`set_active(false)`）。有自己 thread 的來源（macOS 的 display link）可以把每一拍改送到別處（`forward_ticks` 與 `ForwardTicks`：Viz 在 GPU process 裡時 Browser 留著視窗的 display link，從它的 thread 直接送給 GPU process），計時器不行；GPU process 那一端是 `ForwardedVSyncSource`（拍子從 channel 來，開關只在改變時告訴 Browser）。另提供刷新週期範圍夾緊與平滑換算工具（`clamp_vsync_interval`、`refresh_interval_from_dwm_timing`、`refresh_interval_from_hz`、`refresh_interval_from_display_link_timestamps`、`refresh_interval_from_presentation_feedback`、`smooth_measured_interval`）。
- `PlatformPresenter`、`SurfacePresenter`、`MakeSurface`、`FrameTarget` 與 `NativeWindowHandles`（`src/presenter.rs`）：區分視窗層級狀態（`resize`、`set_background_color`、`prepare_for_device_lost`、`flush_background`）與內容呈現槽（`acquire_target`、`present`），內建 `Outdated`/`Lost` 原地重配單次重試（`acquire_surface_with_retry`）與硬體 VSync 下優先 `PresentMode::Mailbox`（`select_present_mode`），並為日後多層 OS 合成樹與 `wgpu-hal` BufferQueue 預留擴展邊界。
- Windows 原生後端（`src/windows/`，僅於 `cfg(windows)` 編譯）：
  - `DCompLib` 與 `WinEvent`（`src/windows/mod.rs`）：以 `LoadLibraryW`／`GetProcAddress` 動態載入 `dcomp.dll`（不引入靜態 DLL 匯入表，避免影響 renderer AppContainer sandbox），並以手動重設 Win32 事件讓 VSync 執行緒在閒置時 0% CPU 休眠、關窗時即時喚醒退出。
  - `WindowsVSyncSource` 與 `create_windows_vsync_source`（`src/windows/vsync.rs`）：獨立 `VizVSyncWin` 執行緒優先呼叫 Windows 11 `DCompositionWaitForCompositorClock`（配 `DwmGetCompositionTimingInfo` 取得權威更新率，無支援時退回 `IDXGIOutput::WaitForVBlank`，再退回 `SoftwareVSyncSource`）。
  - `WindowsDCompPresenter` 與 `create_dcomp_presenter`（`src/windows/dcomp.rs`）：建立 `IDCompositionDevice` → `IDCompositionTarget`（綁 `HWND`）→ `root_visual` 雙層樹，底層 `bg_visual` 以 1×1 DX12 swapchain 配 `IDCompositionScaleTransform`＋`NearestNeighbor` 繪製主題底色（僅於啟動、深淺色切換與 device lost 重建時重畫一次，平時零 GPU 開銷），上層 `content_visual` 透過 `SurfaceTargetUnsafe::CompositionVisual` 配 `CompositeAlphaMode::Opaque` 與 `PresentMode::Mailbox` 呈現，並於 `CrGpuMain` 原地重建 device lost swapchain。設 `WGPU_DX12_PRESENTATION_SYSTEM=hwnd` 可切回一般 HWND `SurfacePresenter` 供 RenderDoc 等工具除錯。
- macOS 原生後端（`src/macos/`，僅於 `cfg(target_os = "macos")` 編譯）：
  - `MacOSCoreAnimationPresenter`、`create_ca_presenter` 與 `visual_top_left_gravity`（`src/macos/ca.rs`）：維持 layer-backed `NSView`（`wantsLayer = YES`，保住 `winit` 的 IME／`drawRect:` 與 `wgpu-hal` 沿 `superlayer` 檢查 `NSWindow.occlusionState`），於 backing `root_layer` 下掛載自有 `CAMetalLayer` 子類 `MachopoMetalLayer`（以 `Weak<CALayer>` KVO 即時同步 `bounds` 與真實螢幕 `contentsScale`、依 `contentsAreFlipped()` 設視覺左上角 `contentsGravity` 消除拉伸、以 `actions = NSNull` 字典與顯式 `CATransaction` 關掉隱式動畫、同步主題 `backgroundColor` 至 `MachopoMetalLayer`／`root_layer`／初始 `NSWindow`，並保持 `presentsWithTransaction = false` 與 `PresentMode::Fifo`）。另於 `src/macos/mod.rs` 提供 `set_window_background_color` 供深淺色切換時在 UI 主執行緒同步 `NSWindow.backgroundColor`。
  - `RemoteLayerPresenter`、`RemoteLayerHost` 與 `remote_layer_api_supported`（`src/macos/remote_layer.rs`）：Viz 是 GPU process 時的兩半（Chromium 的 `CALayerTreeCoordinator` 和 `DisplayCALayerTree`）。GPU process 在 `CrGpuMain` 建私有的 `CAContext`，把 wgpu 的 `CAMetalLayer` 放進去（大小是像素除以視窗的 scale，`contentsScale` 是視窗的 scale，gravity 照 layer 自己那棵樹取視覺的左上：它是 context 的根、沒有翻轉，Browser 那邊宿主的翻轉不算），把 context 的號碼告訴 Browser；Browser 在 UI 主執行緒把視窗的 layer 底下換成指向那個號碼的 `CALayerHost`。畫圖的 thread 沒有 run loop，改了 layer 要自己 `CATransaction::flush()`，只在 `flush()` 一處做：建 context、換底色、拿下 layer 時當場送，新的大小和 scale 等畫好那個大小的 frame、present 之後一起送。私有的 API（兩個類別和 `CGSMainConnectionID`）都在執行時查，沒有時 `remote_layer_api_supported` 說少了什麼。
  - `darwin_user_cache_dir`（`src/macos/mod.rs`）：使用者的快取目錄（`confstr` 的 `_CS_DARWIN_USER_CACHE_DIR`）。不在 app bundle 裡的程式的 Metal 的 shader 快取在它底下，GPU process 的 sandbox 照它放行（Chromium 的 sandbox 參數 `DARWIN_USER_CACHE_DIR`）。
  - `MacOSVSyncSource`、`create_macos_vsync_source` 與 `preferred_frame_rate_range_values`（`src/macos/vsync.rs`）：於 macOS 14+ 在 UI 主執行緒透過 `NSView::displayLinkWithTarget:selector:` 建立 `CADisplayLink`（設 `CAFrameRateRange` 上限至少 240 Hz 以支援 120 Hz ProMotion 與高刷外接螢幕跨屏切換），移交獨立 `VizVSyncMac` 執行緒加入專屬 `CFRunLoop`/`NSRunLoop`，以 version-0 `CFRunLoopSource` 實現零丟失喚醒、0% 閒置休眠與關窗零死鎖 `Drop`；每拍以 `targetTimestamp - timestamp`（退回 `duration`）更新刷新週期，設了 `forward_ticks` 之後每拍（含被遮住時的心跳）只送到那裡，macOS 13 以下或無顯示器環境自動退回 `SoftwareVSyncSource`。
- Linux 原生後端（`src/linux/`，僅於 `cfg(target_os = "linux")` 編譯；Wayland 才有，X11 和缺協定的 compositor 用 `SurfacePresenter`＋`SoftwareVSyncSource`）：
  - `create_wayland_window`、`WaylandWindow` 與 `WaylandWindowExtent`（`src/linux/wayland.rs`）：presenter 和 VSync source **一起建立**（都有或都沒有）。在宿主的 `wl_display` 上另開一條 event queue，需要 `wl_compositor`、`wl_subcompositor`、`wp_viewporter`、`wp_single_pixel_buffer_manager_v1`（`wp_presentation` 可有可無）；視窗不是 Wayland、或缺任何一個時回 `Err`，不在視窗上留下任何東西，呼叫端改用一般 surface。`WaylandWindowExtent::set` 讓宿主在 UI 執行緒一知道視窗新的大小和 compositor 的真實縮放就告訴 presenter。
  - `WaylandSubsurfacePresenter`（`src/linux/wayland.rs`）：內容畫在宿主 `wl_surface` 底下自己的 desync `wl_subsurface`（空的 input region，輸入全部落在宿主的 surface），用自己的 `wp_viewport` 每幀把 buffer 以 1:1 貼在左上角（`viewport_extent`：source 是 buffer 與視窗大小的交集，destination 是 source 除以真實縮放），所以視窗大小改變時畫面不被拉伸，也不凸出視窗（子 surface 不會被父 surface 裁切）。宿主的 surface 只放一個 1×1 的主題底色 buffer，由宿主自己的 viewport 鋪滿視窗，補在內容還沒畫到的地方；它在第一次 present 才 attach，之後每次 present 之後 commit 一次，把宿主（`winit`）累積的 pending 狀態（window geometry、viewport）一起套用。`PresentMode::Mailbox`：節拍已經是 compositor 的 frame callback，present 不再等一次。
  - `WaylandVSyncSource` 與 `CallbackPacer`（`src/linux/vsync.rs`）：獨立 `VizVSyncWayland` 執行緒在內容 surface 上要 `wl_surface.frame`，每個 callback 是一個 tick 並立刻要下一個（沒有新畫面時用不帶 buffer 的 commit）；`poll` Wayland socket 和一個 `eventfd`（啟停與關閉時喚醒），閒置時不要 callback、0% CPU。要了 callback 100 ms 沒回來（視窗最小化、被完全遮住、還沒顯示）改由計時器照最後的更新率 tick，callback 回來就切回。更新率取 `wp_presentation` 回報的 refresh（啟動時、之後每 60 次要一次；presenter 也隨 present 要，因為 compositor 會丟掉被同一拍的 present 蓋掉的那次 commit 的 feedback），沒有回報時量 callback 的間隔。`ticked_by_frame_callbacks` 回報最後一拍是不是 compositor 給的。

## 測試

`src/macos/remote_layer.rs` 的測試在測試的 thread 上（沒有 `NSApplication`、不是主執行緒）建 context 和 Metal 的 device，檢查 layer 的設定、`Resize` 之後畫出的 frame 帶著新的大小和 scale、每一種改動都送出（數 `flush()`）、Browser 那一半換 `CALayerHost`；不檢查內容有沒有真的顯示在螢幕上。

`src/linux/tests.rs` 對著執行測試的 session 的 Wayland compositor 跑（沒有就跳過）：自己當視窗宿主，檢查計時器接手、啟停、建立與釋放的兩種順序不留 protocol error；設 `MACHOPO_WINDOW_TESTS=1` 時多跑一個會開視窗約一秒的（compositor 真的送 frame callback、各種大小與裁切、換底色、重建 surface）。

```sh
cargo test -p viz_platform
python scripts/sanity.py unsafe
python scripts/sanity.py deps
python scripts/sanity.py boundary
```

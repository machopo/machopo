# `viz_platform`

Viz 的平台視窗呈現與系統 VSync 邊界（對應 Chromium 的 `//ui/gfx`、`//ui/gl` 與 `//components/viz/service/display_embedder` 平台層）。

## 職責與邊界

- **隔離所有視窗合成與 VSync 相關的平台 FFI `unsafe`**：`viz`、`shell` 與 `browser` 維持 `unsafe_code = "deny"`，所有需要對接 OS 合成器（DirectComposition、Core Animation、Wayland）與顯示器 VSync 的原生程式集中在此 crate，並由 `soundness.md` 與 `scripts/sanity.py unsafe` 守門。
- **嚴格不依賴 `winit` 與上層瀏覽器 crate**：只接受標準 `raw-window-handle` 原生 handle（由 `scripts/sanity.py deps` 強制禁止依賴 `winit`、`browser`、`renderer`、`dom*`、`shell`、`ui`、`viz`），以便未來替換視窗宿主時零改動沿用。
- **不給 renderer 側依賴**：屬於 Browser 側 crate（由 `scripts/sanity.py boundary` 強制守門）。

## 主要抽象

- `VSyncSource` 與 `SoftwareVSyncSource`（`src/vsync.rs`）：以真實顯示器 VSync（push channel）或無漂移固定步進軟體計時器（`advance_interval`）驅動 Viz 的 `BeginFrame` 節拍；支援閒置停用（`set_active(false)`），並提供刷新週期範圍夾緊與平滑換算工具（`clamp_vsync_interval`、`refresh_interval_from_dwm_timing`、`smooth_measured_interval`）。
- `PlatformPresenter`、`SurfacePresenter`、`MakeSurface`、`FrameTarget` 與 `NativeWindowHandles`（`src/presenter.rs`）：區分視窗層級狀態（`resize`、`set_background_color`、`prepare_for_device_lost`、`flush_background`）與內容呈現槽（`acquire_target`、`present`），內建 `Outdated`/`Lost` 原地重配單次重試（`acquire_surface_with_retry`）與硬體 VSync 下優先 `PresentMode::Mailbox`（`select_present_mode`），並為日後多層 OS 合成樹與 `wgpu-hal` BufferQueue 預留擴展邊界。
- Windows 原生後端（`src/windows/`，僅於 `cfg(windows)` 編譯）：
  - `DCompLib` 與 `WinEvent`（`src/windows/mod.rs`）：以 `LoadLibraryW`／`GetProcAddress` 動態載入 `dcomp.dll`（不引入靜態 DLL 匯入表，避免影響 renderer AppContainer sandbox），並以手動重設 Win32 事件讓 VSync 執行緒在閒置時 0% CPU 休眠、關窗時即時喚醒退出。
  - `WindowsVSyncSource` 與 `create_windows_vsync_source`（`src/windows/vsync.rs`）：獨立 `VizVSyncWin` 執行緒優先呼叫 Windows 11 `DCompositionWaitForCompositorClock`（配 `DwmGetCompositionTimingInfo` 取得權威更新率，無支援時退回 `IDXGIOutput::WaitForVBlank`，再退回 `SoftwareVSyncSource`）。
  - `WindowsDCompPresenter` 與 `create_dcomp_presenter`（`src/windows/dcomp.rs`）：建立 `IDCompositionDevice` → `IDCompositionTarget`（綁 `HWND`）→ `root_visual` 雙層樹，底層 `bg_visual` 以 1×1 DX12 swapchain 配 `IDCompositionScaleTransform`＋`NearestNeighbor` 繪製主題底色（僅於啟動、深淺色切換與 device lost 重建時重畫一次，平時零 GPU 開銷），上層 `content_visual` 透過 `SurfaceTargetUnsafe::CompositionVisual` 配 `CompositeAlphaMode::Opaque` 與 `PresentMode::Mailbox` 呈現，並於 `CrGpuMain` 原地重建 device lost swapchain。設 `WGPU_DX12_PRESENTATION_SYSTEM=hwnd` 可切回一般 HWND `SurfacePresenter` 供 RenderDoc 等工具除錯。

## 測試

```sh
cargo test -p viz_platform
python scripts/sanity.py unsafe
python scripts/sanity.py deps
python scripts/sanity.py boundary
```

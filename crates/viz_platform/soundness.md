# `viz_platform` 的 soundness

這份文件說明 `viz_platform` 的安全邊界、平台 handle 生命週期與執行緒歸屬規則，以及每一處 `unsafe` 的安全論證。`viz_platform` 是 workspace 裡除了 `bindings` 與 `ipc` 以外唯一允許撰寫 `unsafe` 的 crate（由 `scripts/sanity.py unsafe` 守門），專門隔離作業系統視窗合成器與顯示器 VSync 的 FFI 呼叫。

## 結論

- **目標**：不寫 `unsafe` 的上層 crate（`viz`、`shell`、`browser`）僅透過 `viz_platform` 的 safe API 操作視窗呈現與 VSync，不得因無效視窗尺寸、視窗關閉、裝置遺失（`about:gpucrash`）或跨執行緒生命週期交錯而造成 undefined behavior。
- **信任誰**：`viz_platform` 只接收來自 Browser 進程內 UI 執行緒的原生視窗 handle（`raw-window-handle`）與經過 `viz` 驗證的尺寸／顏色數值；它不直接解讀任何來自不可信 renderer 行程的位元組，且由 `scripts/sanity.py boundary` 禁止 renderer 側依賴。

## 執行緒與生命週期不變式

| | 不變式 | 怎麼守 |
| --- | --- | --- |
| I1 | **不依賴 `winit` 與上層瀏覽器 crate** | `scripts/sanity.py deps` 檢查 `crates/viz_platform/Cargo.toml` 不得依賴 `winit`、`browser`、`renderer`、`dom*`、`shell`、`ui`、`viz` |
| I2 | **視窗 handle 必須活得比 presenter 久** | `PlatformPresenter` 由 `CrGpuMain` 持有，視窗關閉流程（`BrowserWindow::shutdown`）必須先送 `DisplayMsg::Shutdown` 並 join `VizCompositorThread` 與 `CrGpuMain` 釋放 presenter 後，才銷毀平台視窗 |
| I3 | **原生視窗層建立與銷毀遵守平台執行緒歸屬** | Windows 上 `WindowsDCompPresenter::new`（`CreateTargetForHwnd` 與 Visual 樹建立）在 UI 主執行緒執行，完成後移交給 `CrGpuMain` 獨佔存取（`&mut self`）；`WindowsVSyncSource` 的 `IDXGIOutput` 在 `VizVSyncWin` 執行緒就地建立並獨佔持有 |
| I4 | **Swapchain 必須先於 DirectComposition Visual 樹釋放** | `WindowsDCompPresenter` 欄位宣告順序把 `content_surface` 與 `bg_surface` 放在 `dcomp: DCompTree` 之前（Rust 照宣告順序 drop），確保兩個 DXGI swapchain 與 `wgpu::Surface` 釋放後，`DCompTree::drop` 才 `SetContent(None)` + `Commit()` 並釋放 Visual / Target / Device |
| I5 | **`dcomp.dll` 動態載入、進程生命週期內不卸載** | `DCompLib` 透過 `OnceLock` 以 `LoadLibraryW` + `GetProcAddress` 動態載入，避免在 `machopo` 產生 `dcomp.dll` 靜態匯入（保護 Windows renderer AppContainer 啟動），且載入成功後不呼叫 `FreeLibrary`，確保函式指標與 COM 物件不會懸空 |
| I6 | **瀏覽器不可信路徑零 panic 紀律** | `crates/viz_platform/src/lib.rs` 打開 `clippy::unwrap_used`、`expect_used`、`indexing_slicing`、`panic`、`unreachable` 警告，所有非平凡數值轉型遵守 `crates/base/README.md` |

## 每一處 `unsafe`

每一處在程式裡都必須有 `// SAFETY:`；新增或修改任何一處 `unsafe` 時，必須同步更新下表。非 Windows 平台目前尚未啟用 `allow(unsafe_code)`（透過 `#![cfg_attr(windows, allow(unsafe_code, ...))]` 僅於 Windows 啟用）。

### Windows 模組（`crates/viz_platform/src/windows/`）

| 檔案 | 位置／符號 | 做的事 | 為什麼安全 |
| --- | --- | --- | --- |
| `windows/mod.rs` | `DCompLib::load_uncached` | `LoadLibraryW(w!("dcomp.dll"))`、`GetProcAddress`、`FreeLibrary`（僅於必要符號缺失時）、`transmute` 函式指標 | 字串為靜態 NUL 結尾字面值；函式簽章對照 Windows SDK `dcomp.h` 之 `DCompositionCreateDevice2` 與 `DCompositionWaitForCompositorClock`（`extern "system"` ABI）；僅在尚未建立任何 COM 物件與匯出指標時才 `FreeLibrary`，成功後依 I5 常駐整個進程生命週期 |
| `windows/mod.rs` | `DCompLib::create_device` | 呼叫 `DCompositionCreateDevice2(null, &IDCompositionDevice::IID, &mut raw)` 並以 `IDCompositionDevice::from_raw(raw)` 接管 | `dcomp.dll` 依 I5 保持載入；null `renderingDevice` 為 MSDN 定義的無裝置模式；回傳 `S_OK` 且非 null 時才以 `from_raw` 接管唯一參考計數 1 |
| `windows/mod.rs` | `DCompLib::wait_for_compositor_clock` | 呼叫 `DCompositionWaitForCompositorClock(count, ptr, timeout_ms)` | `wake_event: Option<&WinEvent>` 在整個同步呼叫期間借用有效的 Win32 event handle（`count == 1`），或傳入 `0` 與 `null`（探測模式） |
| `windows/mod.rs` | `WinEvent` (`Send`, `Sync`, `CreateEventW`, `SetEvent`, `ResetEvent`, `WaitForSingleObject`, `CloseHandle`) | 包裝手動重設的 Win32 核心事件 handle | Win32 kernel event handle 屬於進程全域不透明 handle，可跨執行緒傳遞；`SetEvent`/`ResetEvent`/`WaitForSingleObject` 由核心同步可並發呼叫；`CloseHandle` 僅在最後一個 `Arc` 於 `Drop`（且 `WindowsVSyncSource::drop` 已 `join()` 結束工作執行緒）時執行一次 |
| `windows/vsync.rs` | `create_primary_dxgi_output`、`run_vsync_worker` (`WaitForVBlank`) | `CreateDXGIFactory1`、`EnumAdapters1(0)`、`EnumOutputs(0)`、`IDXGIOutput::WaitForVBlank` | 透過 `dxgi.dll`（已在 `crates/shell/build.rs` 延遲載入）在 `VizVSyncWin` 執行緒建立並獨佔持有 `IDXGIOutput`，不跨執行緒共享，COM 介面由 `windows-rs` 自動管理參考計數 |
| `windows/vsync.rs` | `query_qpc_frequency`、`query_dwm_refresh_interval` | `QueryPerformanceFrequency`、`DwmGetCompositionTimingInfo(HWND::default(), &mut info)` | `dwmapi.dll` 已在 `build.rs` 延遲載入；`info.cbSize` 明確填為 `size_of::<DWM_TIMING_INFO>() as u32`，`hwnd` 傳 NULL 符合 Windows 8+ MSDN 規範；回傳值經過 `refresh_interval_from_dwm_timing` 範圍檢查與夾緊 |
| `windows/dcomp.rs` | `DCompTree` (`unsafe impl Send`, `new`, `commit`, `detach_surfaces`) | 建立與操作 `IDCompositionDevice`、`IDCompositionTarget`（`CreateTargetForHwnd`）、`IDCompositionVisual`（root / bg / content）、`IDCompositionScaleTransform` | DirectComposition COM 物件依 MSDN 為 free-threaded；`DCompTree` 於 UI 執行緒建立後單次移交給 `CrGpuMain` 獨佔（`&mut self`、不實作 `Sync`）；`hwnd` 生命週期由 I2 守住；`detach_surfaces` 先 `SetContent(None)` 再 `Commit()` |
| `windows/dcomp.rs` | `create_surface_for_visual` | `instance.create_surface_unsafe(SurfaceTargetUnsafe::CompositionVisual(visual.as_raw()))` | `visual` 為 `DCompTree` 持有的有效 `IDCompositionVisual`；`wgpu-hal` DX12 後端在呼叫當下立即 `AddRef`（`from_raw_borrowed().cloned()`），且依 I4 `WindowsDCompPresenter` 保證兩個 `wgpu::Surface` 必先於 `DCompTree` 釋放 |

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
| I3 | **原生視窗層建立與銷毀遵守平台執行緒歸屬** | Windows 上 `WindowsDCompPresenter::new`（`CreateTargetForHwnd` 與 Visual 樹建立）在 UI 主執行緒執行，完成後移交給 `CrGpuMain` 獨佔存取（`&mut self`）；`WindowsVSyncSource` 的 `IDXGIOutput` 在 `VizVSyncWin` 執行緒就地建立並獨佔持有。macOS 上 `MacOSCoreAnimationPresenter::new`、`set_window_background_color` 與 `MacOSVSyncSource::new` 以 `MainThreadMarker::new()` 強制驗證位於 UI 主執行緒，建完 `CATree` 後移交 `CrGpuMain` 獨佔，建完暫停中的 `CADisplayLink` 後單次移交 `VizVSyncMac` 獨佔並於其專屬 `CFRunLoop`/`NSRunLoop` 上啟動與 `invalidate()`。Linux Wayland 上 `create_wayland_window` 在 UI 主執行緒向活體視窗借用 `wl_display` 與 `wl_surface`，建好的物件全部掛在本 crate 自己的 `wl_event_queue` 上（libwayland 的 `wl_display` 可跨執行緒送 request；事件只由擁有該 queue 的 `VizVSyncWayland` 執行緒以 `prepare_read`／`read` 讀取與分派，宿主的 queue 與它上面的物件完全不碰）；之後 `WaylandSubsurfacePresenter` 單次移交 `CrGpuMain` 獨佔（`&mut self`），`WaylandVSyncSource` 單次移交 `VizCompositorThread`。兩個執行緒對內容 surface 的 commit 以 `WaylandShared::commit` 這把鎖排開（見 I7） |
| I4 | **Swapchain 必須先於原生合成層樹釋放** | Windows 上 `WindowsDCompPresenter` 欄位宣告順序把 `content_surface` 與 `bg_surface` 放在 `dcomp: DCompTree` 之前（Rust 照宣告順序 drop），確保兩個 DXGI swapchain 與 `wgpu::Surface` 釋放後，`DCompTree::drop` 才 `SetContent(None)` + `Commit()` 並釋放 Visual / Target / Device。macOS 上 `MacOSCoreAnimationPresenter` 欄位宣告順序把 `surface` 放在 `ca_tree: CATree` 之前，確保 `wgpu::Surface` 釋放其 swapchain 參照後，`CATree::drop` 才將 `MachopoMetalLayer` 自 `root_layer` 移除並由 `MachopoMetalLayer::drop` 解除 KVO 觀察者。Linux Wayland 上 `WaylandSubsurfacePresenter` 欄位宣告順序把 `surface` 放在 `tree: SubsurfaceTree` 之前，確保 `wgpu::Surface`（與 Mesa WSI 對內容 `wl_surface` 的 proxy wrapper、它的 swapchain buffer）釋放後，`SubsurfaceTree::drop` 才銷毀 `wp_viewport`、`wl_subsurface` 與內容 `wl_surface`；`prepare_for_device_lost` 也先丟掉舊的 `wgpu::Surface` 才在同一個內容 surface 上建新的 |
| I5 | **`dcomp.dll` 動態載入、進程生命週期內不卸載** | `DCompLib` 透過 `OnceLock` 以 `LoadLibraryW` + `GetProcAddress` 動態載入，避免在 `machopo` 產生 `dcomp.dll` 靜態匯入（保護 Windows renderer AppContainer 啟動），且載入成功後不呼叫 `FreeLibrary`，確保函式指標與 COM 物件不會懸空 |
| I6 | **瀏覽器不可信路徑零 panic 紀律** | `crates/viz_platform/src/lib.rs` 打開 `clippy::unwrap_used`、`expect_used`、`indexing_slicing`、`panic`、`unreachable` 警告，所有非平凡數值轉型遵守 `crates/base/README.md` |
| I7 | **Wayland：送給 compositor 的 request 不得構成 protocol error** | protocol error 會讓 compositor 關掉整條連線，也就是宿主的每一個視窗，所以它和記憶體安全同等對待。三條規則：(1) `wp_viewport` 的 source 必須落在套用它的那個 buffer 之內：`viewport_extent` 把 source 夾在 buffer 與視窗大小以內且至少 1×1，`present` 在持有 `WaylandShared::commit` 的情況下先設 viewport、再讓 `wgpu` 的 present attach 並 commit 新 buffer，VSync 執行緒的空 commit（只帶 frame callback）拿同一把鎖，不會夾在中間把新的 source 套到舊 buffer 上；(2) 宿主的主 `wl_surface` 在第一次 present 之前不 attach、不 commit（compositor 可能還沒送出第一個 `xdg_surface.configure`，這時 attach buffer 是 `unconfigured_buffer`），`flush_background` 也受 `presented` 保護；(3) 本 crate 不在主 surface 上建第二個 `wp_viewport`、不給它第二個 role，只 attach 1×1 底色 buffer 並 commit。`linux::tests` 對實機 compositor 檢查（每一步後 `roundtrip` 並確認沒有 protocol error），但 compositor 不一定每條都查：Mutter 51 對 source 超出 buffer 的 commit 不報錯（實測），所以規則 (1) 的順序只靠審查 |

## 每一處 `unsafe`

每一處在程式裡都必須有 `// SAFETY:`；新增或修改任何一處 `unsafe` 時，必須同步更新下表。`allow(unsafe_code)` 僅於已實作原生後端的平台啟用（`#![cfg_attr(any(windows, target_os = "macos", target_os = "linux"), allow(unsafe_code, ...))]`），其他平台維持禁止。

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

### macOS 模組（`crates/viz_platform/src/macos/`）

| 檔案 | 位置／符號 | 做的事 | 為什麼安全 |
| --- | --- | --- | --- |
| `macos/mod.rs` | `borrow_ns_view` | 將來自 `RawWindowHandle::AppKit` 的 `NonNull<c_void>` 檢查 `isKindOfClass(NSView::class())` 後借用為 `&NSView` | 呼叫點受 `MainThreadMarker` 強制在 UI 主執行緒執行，且僅在呼叫當下向活體視窗借用 handle（視窗壽命依 I2 嚴格長於 presenter 與 VSync source）；先以 `NSObject::isKindOfClass` 驗證動態型別後才轉型為 `&NSView` |
| `macos/ca.rs` | `visual_top_left_gravity` | 讀取 Core Animation 靜態全域常數 `kCAGravityBottomLeft`／`kCAGravityTopLeft` | 兩者為 QuartzCore 連結的不可變常數 `NSString` 全域指標 |
| `macos/ca.rs` | `MachopoMetalLayer`（`define_class!`、`new`、`observe_value`、`Drop`） | 繼承 `CAMetalLayer`、註冊與移除對 `root_layer` 的 `bounds`／`contentsScale` KVO、轉發未知 context 給 `super` | `CAMetalLayer` 允許子類別化；`define_class!` 方法簽章與 `NSKeyValueObserving` 標頭完全相符；`ivars` 僅保存 `Weak<CALayer>` 避免循環參照，並在 `Drop` 以相同 `kvo_context()` 解除兩個 observer（若 `root_layer` 已先釋放則 `Weak::load()` 為 `None` 安全略過）；所有 KVO 變更讀取均不使用 `unwrap`/`panic` |
| `macos/ca.rs` | `CATree`（`unsafe impl Send`） | 封裝 `MachopoMetalLayer` 與 `root_layer` 並移交給 `CrGpuMain` 獨佔存取 | Core Animation 的 `CALayer`/`CAMetalLayer` 屬性內部有鎖且允許在顯式 `CATransaction` 內跨執行緒修改（`wgpu-hal` Metal backend 與 `raw-window-metal` 亦依賴相同保證）；`CATree` 建立於 UI 主執行緒、移交後僅由 `CrGpuMain` 透過 `&mut self` 獨佔（不實作 `Sync`） |
| `macos/ca.rs` | `create_surface_for_metal_layer` | `instance.create_surface_unsafe(SurfaceTargetUnsafe::CoreAnimationLayer(raw))` | `raw` 指向 `CATree` 持有的有效 `MachopoMetalLayer`（`CAMetalLayer` 子類）；`wgpu-hal` Metal backend 在 `Surface::from_layer` 內立即 `retain()`，且依 I4 `MacOSCoreAnimationPresenter` 保證 `surface` 必先於 `ca_tree` 釋放 |
| `macos/vsync.rs` | `DisplayLinkTarget`（`define_class!`、`new`） | 繼承 `NSObject` 並定義 `-(void)onDisplayLink:(CADisplayLink *)` 回呼目標 | 簽章符合 Apple `CADisplayLink.h` 規範；`ivars` 僅持有 `Arc<SharedState>` 與 `Sender<VSyncTick>`，由 `CADisplayLink` retain 並在 `VizVSyncMac` 呼叫 `invalidate()` 後安全釋放 |
| `macos/vsync.rs` | `SendDisplayLink`（`unsafe impl Send`）與 `MacOSVSyncSource::new`（`displayLinkWithTarget_selector`） | 在 UI 主執行緒自活體 `NSView` 建立暫停中的 `CADisplayLink`（`available!(macos = 14.0)` 閘門），單次移交 `VizVSyncMac` 執行緒 | `NSView` 壽命依 I2 長於 VSync source；`CADisplayLink` 在加入任何 `NSRunLoop` 前先 `setPaused(true)` 並單次 move 給 `VizVSyncMac`，之後僅由該單一執行緒註冊、啟停與 `invalidate()` |
| `macos/vsync.rs` | `RunLoopWakeHandle`（`unsafe impl Send` / `Sync`、`CFRunLoopSource::new`、`kCFRunLoopCommonModes`）與 `run_vsync_worker`（`addToRunLoop_forMode`、`kCFRunLoopDefaultMode`） | 在 `VizVSyncMac` 執行緒掛載 version-0 `CFRunLoopSource` 與 `CADisplayLink`，供 `VizCompositorThread` 跨執行緒喚醒並於 `Drop` 停機 | Apple 文件明定 `CFRunLoopSourceSignal` 與 `CFRunLoopWakeUp` 為 thread-safe；`CFRunLoopSourceContext` 的 `info` 為 null 且 `perform` 為無副作用函式；`CFRetained` 確保 `CFRunLoop` 與 `CFRunLoopSource` 活到 `MacOSVSyncSource::drop` 完成 `thread.join()` 之後；`addToRunLoop_forMode` 僅在 `VizVSyncMac` 對其自身 `NSRunLoop::currentRunLoop()` 呼叫 |

### Linux 模組（`crates/viz_platform/src/linux/`）

只有 Wayland 的路徑有 `unsafe`，都在 `linux/wayland.rs`；X11 用 safe 的 `SurfacePresenter` 和 `SoftwareVSyncSource`。`linux/vsync.rs`（`poll`、`eventfd` 經 `rustix` 的 safe API）沒有 `unsafe`。

| 檔案 | 位置／符號 | 做的事 | 為什麼安全 |
| --- | --- | --- | --- |
| `linux/wayland.rs` | `create_wayland_window`（`Backend::from_foreign_display`） | 把來自 `RawDisplayHandle::Wayland` 的 `wl_display*` 包成不擁有它的 guest `wayland_backend::client::Backend` | 呼叫點在 UI 主執行緒，向活體視窗借用 handle；`wl_display` 活得和宿主的 event loop 一樣久，event loop 在每個視窗、presenter 與 VSync source 都結束之後才結束（I2）。guest backend 不關閉、不讀寫宿主的 queue：它建自己的 `wl_event_queue`，新物件經 proxy wrapper 掛在上面，`Drop` 時只銷毀那個 queue |
| `linux/wayland.rs` | `create_wayland_window`（`ObjectId::from_ptr`） | 把來自 `RawWindowHandle::Wayland` 的 `wl_surface` proxy 指標借成 `WlSurface`，當子 surface 的父、並在它上面 attach 底色 | 指標是宿主活體 `wl_surface` 的 `wl_proxy`；`from_ptr` 對照 `wl_surface` 的 interface 才接受，型別不符回 `Err`（退回一般 surface）。這個 proxy 不是本 crate 建的，wayland-backend 對它只送 request、不接管也不銷毀；由它衍生的物件只由 presenter 持有，視窗依 I2 活得比 presenter 久。送的 request 依 I7 |
| `linux/wayland.rs` | `create_surface_for_content` | `instance.create_surface_unsafe(SurfaceTargetUnsafe::RawHandle { .. })`，視窗 handle 是本 crate 自己建的內容 `wl_surface` | `display` 同上；內容 `wl_surface` 只由 `SubsurfaceTree::drop` 銷毀，而依 I4 `wgpu::Surface` 必先於 `SubsurfaceTree` 釋放（`NonNull::new` 先擋掉已銷毀 proxy 的 null 指標）。Mesa 的 Vulkan WSI 對它用自己的 proxy wrapper 與 queue，不讀本 crate 的事件 |

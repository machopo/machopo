# RFC 0156 的進度：Viz 平台視窗合成與系統真實 VSync

開始日期：2026-12-04（Windows 11 x86-64）。
完成日期：2026-12-05（第 1、2 段在 Windows 11 x86-64、AMD Radeon RX 7900 XTX；第 3 段在 macOS 26.7.3 arm64、Apple M4；第 4 段和收尾在 Fedora 45 x86-64、GNOME 51 Wayland、Radeon 890M）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：跨平台底座與止血（`viz_platform` 骨架、`BeginFrameArgs.interval_ms`＋動態 deadline、`VizCompositorThread`/`CrGpuMain` 雙執行緒與 `DisplayScheduler`、修 `Outdated` 丟幀與 `RedrawRequested` 閘門） | 完成 | 2026-12-04 |
| 第 2 段：Windows DirectComposition + Compositor Clock | 完成 | 2026-12-04 |
| 第 3 段：macOS Core Animation + `CADisplayLink` | 完成 | 2026-12-05 |
| 第 4 段：Linux Wayland 原生呈現與 `wl_surface.frame` + X11 退路 | 完成 | 2026-12-05 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 跨平台底座 | `viz_platform` 安全邊界與零 `winit` 依賴 | `python scripts/sanity.py unsafe`、`python scripts/sanity.py deps`、`python scripts/sanity.py boundary` 與 `crates/viz_platform/soundness.md` 審查（第 1 段零 `unsafe` 區塊） |
| 跨平台底座 | 雙執行緒排程與 `DisplayScheduler` 不被阻塞 | `cargo test -p viz --lib`（139 passed）與 `python scripts/test.py mutate rfcs/0156-platform-compositing/mutations-stage1.toml`（阻塞模擬 renderer 驗證 `on_frame_token` 不阻塞、命中樹更新嚴格早於 `on_frame_token`、FIFO `CreateSharedImage` 與 `SharedImageLease` 即時釋放、`pending_swaps` 合併過期幀、`CopyOutputRequest` / `NotDrawn` 重試、外接 `VSyncSource` 傳播 `interval_ms` 與閒置關閉） |
| 跨平台底座 | `BeginFrameArgs.interval_ms` 與高刷動態 commit deadline | `cargo test -p compositor --lib`（193 passed）與 mutation test（60 Hz 8 ms、120 Hz 4.17 ms、144 Hz 3.47 ms） |
| 跨平台底座 | `Outdated` 單次重試與 `RedrawRequested` 閘門 | `cargo test -p viz_platform --lib`（9 passed）、`cargo test -p viz --lib`、`cargo test -p shell --lib`（114 passed）與 mutation test |
| 跨平台底座 | 全工作區回歸、windowless 與真視窗情境零退步 | `cargo test --workspace`（63 suites、5970 passed、0 failed、2 ignored）、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`python scripts/sanity.py` 全 7 項、`python scripts/test.py scenarios`（連續兩輪皆 110 runs、0 failed）、`python scripts/test.py scenarios --window`（83 runs、0 failed、`pipe --window` 通過並目視檢視截圖）、`MACHOPO_WINDOW_TESTS=1 cargo test -p shell --test it automation_pipe::`（62 passed、0 failed） |
| Windows | Windows 動態載入 `dcomp.dll` 與 AppContainer sandbox 零回歸 | `cargo test -p shell --test it renderer_sandbox`（13 passed、0 failed，驗證無 `dcomp.dll` 靜態匯入）、`python scripts/sanity.py unsafe` 與 `crates/viz_platform/soundness.md` 審查（I1–I6 與 8 筆 Windows `unsafe` 項目） |
| Windows | Windows Compositor Clock 真實 VSync、0% 閒置休眠與 `DwmGetCompositionTimingInfo` | `cargo test -p viz_platform --lib`（19 passed、0 failed，含真機 `WindowsVSyncSource` 啟停／閒置靜默／即時 `Drop` 與 DWM 間隔換算／平滑測試）與 `python scripts/test.py mutate rfcs/0156-platform-compositing/mutations-stage2.toml`（21 of 21 caught） |
| Windows | Windows DirectComposition 雙層樹、主題底色同步、`PresentMode::Mailbox` 與原地 `about:gpucrash` 重建 | `cargo test -p protocol -p viz_platform -p viz -p shell --lib --bins`、`python scripts/test.py scenarios --window`（83 runs、0 failed + `pipe --window` 通過；83/83 `machopo.log` 皆確認 `WindowsDCompPresenter` + `backend=CompositorClock` + `present_mode=Some(Mailbox)`，並目視檢視截圖）、`WGPU_DX12_PRESENTATION_SYSTEM=hwnd` 退路 4/4 通過 |
| Windows | 慢速 GPU／WARP 背壓防發散與全工作區零退步 | `cargo test -p viz --lib`（142 passed，含 `should_issue_begin_frame` 與 `gpu_backpressure_throttles_begin_frame_until_swap_ack`）、`MACHOPO_GPU_ADAPTER=cpu` WARP 真視窗 `resize`／`gpu-crash`／`card-corners` 5/5 通過、`cargo test --workspace`（63 suites、5985 passed、0 failed、2 ignored）、`python scripts/test.py scenarios`（110 runs、0 failed）、`MACHOPO_WINDOW_TESTS=1 cargo test -p shell --test it automation_pipe::`（62 passed、0 failed） |
| macOS | macOS Core Animation 層樹、KVO 幾何／縮放同步、反轉座標 `contentsGravity` 與主題底色 | `cargo test -p viz_platform --lib`（26 passed、0 failed，含 `MachopoMetalLayer` flipped/unflipped `contentsGravity`、KVO bounds／scale 即時同步、停用隱式動畫 `actions`、sRGB `CGColor` 主題底色同步、`Drop` 解除 KVO，以及 `RunLoopWakeHandle` 預觸發／背景喚醒測試）、`python3 scripts/test.py mutate rfcs/0156-platform-compositing/mutations-stage3.toml`（18 of 18 caught）與 `crates/viz_platform/soundness.md` 審查（I1–I6 與 8 筆 macOS `unsafe` 項目） |
| macOS | macOS `CADisplayLink` 真實 VSync、背景 `VizVSyncMac` RunLoop、Seatbelt sandbox 與全工作區零退步 | `cargo test -p shell --test it renderer_sandbox`（12 passed、0 failed）、`cargo test --workspace`（63 suites、5994 passed、0 failed、1 ignored）、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`python3 scripts/sanity.py` 全 7 項、`python3 scripts/test.py scenarios`（110 runs、0 failed）、`python3 scripts/test.py scenarios --window`（83 runs、0 failed + `pipe --window` 通過；83/83 `machopo.log` 皆確認啟用 `MacOSCoreAnimationPresenter` 與 `VizVSyncMac` 真實 `CADisplayLink` 回呼 `interval_ms=16.666`，零退回、零錯誤）與 `MACHOPO_WINDOW_TESTS=1 cargo test -p shell --test it automation_pipe::`（66 passed、0 failed） |
| Linux Wayland | Linux Wayland 的 frame callback 節拍、100 ms 計時器接手、啟停與更新率 | `cargo test -p viz_platform --lib linux::vsync::`（`CallbackPacer` 的純狀態機與 `Control`）、`cargo test -p viz_platform --lib linux::tests::`（對 session 的 compositor：沒被顯示的 surface 由計時器接手且不早於 100 ms、閒置後停、`Drop` 結束 worker）與 `python3 scripts/test.py mutate rfcs/0156-platform-compositing/mutations-stage4.toml` |
| Linux Wayland | Linux Wayland 的子 surface、viewport 的裁切與縮放、底色、device lost 重建，且不留 protocol error | `cargo test -p viz_platform --lib linux::wayland::`（`viewport_extent`、`single_pixel_channel`、`feedback_due`）、`MACHOPO_WINDOW_TESTS=1 cargo test -p viz_platform --lib linux::tests::`（自己當視窗宿主開一個視窗：compositor 送 frame callback、縮小／放大／視窗比畫面小／換縮放／換底色／重建 surface 各一幀，每一步後 `roundtrip` 確認沒有 protocol error；沒有畫面時 12 拍仍是 frame callback）、`crates/viz_platform/soundness.md` 審查（I1–I7 與 3 筆 Linux `unsafe` 項目） |
| Linux Wayland | Linux 真視窗走 Wayland 路徑、X11 與 CPU adapter 的退路，全工作區零退步 | `python3 scripts/test.py scenarios --window`（83 runs、0 failed，`pipe --window` 與 `platform --window` 通過；83/83 `machopo.log` 皆為 `configured Wayland subsurface presenter`＋`present_mode=Mailbox`＋`Wayland frame callbacks drive VSync interval_ms=16.667`，零退回）、`MACHOPO_GPU_ADAPTER=cpu python3 scripts/test.py scenarios --window resize gpu-crash card-corners`（lavapipe，5/5）、`env -u WAYLAND_DISPLAY python3 scripts/test.py scenarios --window resize gpu-crash card-corners sidebar`（XWayland，8/8，log 為 `no Wayland subsurface presenter … not a Wayland window`）、`python3 scripts/test.py scenarios`（110 runs、0 failed）、`MACHOPO_WINDOW_TESTS=1 cargo test -p shell --test it automation_pipe::`（67 passed）、`cargo test -p shell --test it renderer_sandbox`（18 passed）、`cargo test --workspace`（63 suites、5997 passed、0 failed、1 ignored） |

## 做過的檢查

各段在自己的機器上做完時各跑一次全部的檢查；最後一項是 merge 前在最新的 `main` 上重跑的。

- **第 1 段（2026-12-04，Windows 11 x86-64）**：
  - **靜態檢查與格式**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`（0 警告；初輪 clippy 抓出新測試內 3 處被禁止的 `AtomicU32::fetch_add`，已改為 `AtomicBool`）與 `python scripts/sanity.py` 全 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs` 521 份文件）皆通過；變更與新增的文字檔皆確認為純 LF。
  - **Mutation test**（`python scripts/test.py mutate rfcs/0156-platform-compositing/mutations-stage1.toml`）：25 of 25 caught（涵蓋 `viz_platform` 的 `advance_interval` / `SoftwareVSyncSource` / `acquire_surface_with_retry` / `apply_surface_resize`、`compositor` 的 `effective_commit_deadline`、`viz` 的 `DisplayScheduler` / `VizCompositorThread` / `CrGpuMain` / `SharedImageLease` / 命中樹優先序、以及 `shell` 的 `RedrawGate`）。
    - 首輪 mutation test 抓到測試空缺：mutant #18（`SharedImageLease::drop` 洩漏 GPU texture）一開始逃脫，原因是測試只在 `Shutdown` 後才斷言 `Weak::upgrade().is_none()`，而 `CrGpuMain` 結束時本來就會清掉 `gpu_images`；已於 `Shutdown` 前加入第 3 次 `CopyOutputRequest` 因果屏障斷言活體釋放後穩定抓到。
  - **情境與真視窗驗收中發現並修正的兩個跨執行緒／跨行程競態**：
    1. **雙執行緒下命中樹晚於 `FrameTokenChanged`**：原實作僅在 `CrGpuMain` 排程出圖（`finish_draw`）時呼叫 `update_hit_test()`，當 `pending_swaps == 1` 合併延後繪製時，`on_frame_token` 仍會立刻發給 Browser 並放行 `VisualStateReady`，導致後續輸入路由讀到舊命中樹。改為 `VizCompositorThread` 在表面啟用時嚴格早於 `on_frame_token` 更新並推送 `HitTestRegions`（同時處理 hierarchy 變更與 sink 移除），補上單元測試 `hit_test_updates_before_frame_token_even_while_gpu_main_is_blocked` 與 mutant #25。
    2. **離屏受節流 OOPIF 的 `ScrollIntoViewIfNeeded` 競態（`oopif-frame-below`）**：4-worker 平行執行全量無視窗情境時，`oopif-frame-below` 於子 frame 尚未套用父層 `UpdateVisualProperties`（視口暫為 `0×0`）或元素超出子視口的情況下，`scroll_into_view_if_needed` 僅將捲動排到下一次 main frame，使 `tell_scroll_to_embedder` 沒送出 `ScrollRectToVisibleInParent` 就先回覆 `reply_webdriver`，Browser 端的 `request_visual_state` 又會略過受節流子 frame 而在父層尚未捲動前即結算完成。已於非 main frame local root 的 `scroll_into_view_if_needed` 同步執行 `update_style_and_layout`，保證 `ScrollRectToVisibleInParent` 嚴格早於 `reply_webdriver` 送出；修正後全量無視窗情境連續兩輪皆 110 runs、0 failed。
  - **真視窗截圖目視檢查**（Windows 11、`target/automation-results/`）：83 份真視窗情境全部通過、83 份 `machopo.log` 零非預期錯誤與零意外軟體退回；已目視檢視 `card-corners`、`resize/{narrow,wide-again}`、`resize-observer/padded`、`sidebar`、`sidebar-collapse`、`demo-busy`、`gpu-crash/recovered`、`oopif-frame-below`、`oopif-resize/{oopif-grown,window-narrow,window-wide}`、`popup-blocker/bubble-sidebar` 與 `todomvc-app-js/done`，圓角、尺寸同步、GPU crash 恢復與文字渲染皆無異常。
- **第 2 段（2026-12-04，Windows 11 x86-64，AMD Radeon RX 7900 XTX）**：
  - **靜態檢查與格式**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`（0 警告）與 `python scripts/sanity.py` 全 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）皆通過；全部修改與新增文字檔確認為純 LF。
  - **Renderer Sandbox 驗證**：`cargo test -p shell --test it renderer_sandbox` 13/13 全數通過，確認 `DCompLib` 以 `LoadLibraryW`／`GetProcAddress` 動態載入 `dcomp.dll` 未在 `machopo.exe` 引入靜態 DLL 匯入，不影響 Windows AppContainer 啟動。
  - **Mutation test**（`python scripts/test.py mutate rfcs/0156-platform-compositing/mutations-stage2.toml`）：**21 of 21 caught**（涵蓋 `viz_platform` 的 `clamp_vsync_interval`、`refresh_interval_from_dwm_timing`、`smooth_measured_interval`、`swap_chain_alpha_mode`、`select_present_mode`、`clear_color_for_format`、`WindowsVSyncSource` 啟停與退路、`WindowsDCompPresenter` handle 拒絕，`viz` 的 `DisplayScheduler::should_issue_begin_frame`、`DisplayMsg::SetBackgroundColor` 傳遞順序與慢速 GPU 背壓節流，以及 `shell` 的 `BrowserTheme::window_backdrop_color` 與 `WGPU_DX12_PRESENTATION_SYSTEM=hwnd` 覆寫邏輯）。
  - **WARP 實窗測試抓出並修正的慢速 GPU 無上限上傳佇列 bug**：
    - 以 `MACHOPO_GPU_ADAPTER=cpu` 跑真視窗 `resize` 與 `gpu-crash` 時，`about:demo` 持續 60 FPS `rAF` 動畫在 WARP 單幀繪製＋readback 耗時大於 16.67 ms 的情況下，原排程器仍於每拍持續派發 `BeginFrame`，造成 `CreateSharedImage` 與 `FlushSharedImages` 在 `CrGpuMain` 佇列中指數級堆疊（2.15 s → 4.68 s → 6.55 s → 9.11 s → 32–37 s 逾時）。
    - 修正方式：(1) 新增 `DisplayScheduler::should_issue_begin_frame(display_needs_draw, has_pending_surfaces)` 僅在 `can_draw() || !display_needs_draw || has_pending_surfaces` 時派發 `BeginFrame`（保有 1 幀 CPU/GPU 管線化與等待依賴激活活性，但在未畫幀已排於在途 swap 後方時施加背壓）；(2) `CrGpuMain` 在通道非空時合併背靠背的 `FlushSharedImages`。修正後 WARP 真視窗 `resize`、`gpu-crash`、`card-corners` 5/5 通過（降至 7–13 s），並補上單元測試 `gpu_backpressure_throttles_begin_frame_until_swap_ack` 與對應 mutant。
  - **全工作區與多組態實窗回歸**：
    - `cargo test --workspace`：63 suites、5985 passed、0 failed、2 ignored（首輪平行測試曾偶發 1 次 `automation_pipe::waits_end_with_the_frame_that_shows_them` 收到 `Disconnected`，同期 log 觀察到多行程並行建 D3D12 device 爭搶而落回 WARP；單跑、`automation_pipe::` 62/62 與次輪全工作區 5985/5985 皆全數通過）。
    - `python scripts/test.py scenarios`：110 runs、0 failed。
    - `python scripts/test.py scenarios --window`（RX 7900 XTX）：83 runs、0 failed、`ok pipe --window (2s)`；檢視全部 83 份 `machopo.log` 確認 83/83 皆啟用 `WindowsDCompPresenter`、`backend=CompositorClock` 與 `present_mode=Some(Mailbox)`，零非預期錯誤與零意外軟體退回；目視檢視 `resize/{narrow,wide-again}.png`、`gpu-crash/recovered.png`、`card-corners/card-corners.png`、`sidebar/sidebar.png`、`sidebar-collapse/sidebar-floating.png`、`oopif-resize/{window-narrow,window-wide}.png`、`popup-blocker/bubble-sidebar.png`，畫面銳利、圓角、跨行程 resize 與 GPU crash 重建皆正常。
    - `MACHOPO_GPU_ADAPTER=cpu`（WARP 軟體 DX12）：`scenarios --window resize gpu-crash card-corners` 5/5 通過。
    - `WGPU_DX12_PRESENTATION_SYSTEM=hwnd`（RenderDoc HWND 退路）：`scenarios --window resize gpu-crash` 4/4 通過（0–1 s）。
    - `MACHOPO_WINDOW_TESTS=1 cargo test -p shell --test it automation_pipe::`：62 passed、0 failed。
  - **Windows 11 實機連續拖拉手動驗收**（2026-12-04，AMD Radeon RX 7900 XTX、4K 顯示器設於 60 Hz；實測 `DCompositionWaitForCompositorClock` 平均 `16.666 ms` / `60.00 Hz`，實作亦已解除 60 Hz 上限支援至高刷）：
    - 逐幀檢查 5.2 秒連續來回拖拉錄影（156 幀）：全程零黑閃、零拉伸變形，往左縮小每幀貼齊邊框（`gap = 0 px`），正常速度往右放大空隙約 1–16 px，極速 6,000–7,000 px/s 甩拉放大時工具列僅落後視窗外框約 1 拍（淺灰主題底色平順補邊）＋跨行程網頁晚 1 拍（白色 gutter）。經使用者確認滿意並決定不於第 2 段追加 `IDXGISwapChain2::SetSourceSize`，已記進 `README.md` 的「之後的可能」。
- **第 3 段（2026-12-05，macOS 26.7.3 arm64，Apple M4）**：
  - **靜態檢查、依賴與格式**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`（0 警告）與 `python3 scripts/sanity.py` 全 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）皆通過；`Cargo.lock` 確認零新增外部 crate（全部沿用既有 `objc2` 0.6.5／`objc2-*` 0.3.2），全部修改與新增文字檔確認為純 LF。
  - **Renderer Sandbox 驗證**：`cargo test -p shell --test it renderer_sandbox` 12/12 全數通過，確認 macOS Seatbelt sandbox 零回歸。
  - **Mutation test**（`python3 scripts/test.py mutate rfcs/0156-platform-compositing/mutations-stage3.toml`）：**18 of 18 caught**（涵蓋 `viz_platform` 的 `refresh_interval_from_hz`、`refresh_interval_from_display_link_timestamps`、`srgb_components`、`extract_ns_view_ptr`、`visual_top_left_gravity`、`MachopoMetalLayer` 的 `actions = NSNull`／`addSublayer` 後查詢 `contentsAreFlipped()`／`bounds` 與 `contentsScale` KVO、`CATree::set_background_color` 雙層同步與 `Drop` 移除 sublayer、`preferred_frame_rate_range_values`、以及 `RunLoopWakeHandle` 的 `CFRunLoopSource::signal` 與 `CFRunLoop::wake_up`）。
    - 首輪 mutation test 抓出等價重疊：mutant #9（在 `addSublayer` 前先查 `contentsAreFlipped()`）一開始逃脫，原因是 `"bounds"` KVO 的 `Initial` 通知裡又重複呼叫了一次 `setContentsGravity`；已移除 `"bounds"` KVO 內的冗餘設定讓職責單一，重跑即穩定 18 of 18 caught。
  - **真視窗情境中抓出並修正的 Retina 2× 視口高度問題（`demo-busy`）**：
    - 首輪 `scenarios --window` 跑出 82/83 通過，僅 `demo-busy` 於第 19 行失敗。查因：`tests/scenarios/pages/busy.html` 總高僅 1390 px，而在 macOS 2× Retina 螢幕上預設視窗（`1024×768` logical = `2048×1536` physical）搭配 `--scale=1` 的視口高度為 `1462 CSS px`（`> 1390 px`），整頁已完全裝進畫面無需捲動。已於 `tests/scenarios/pages/busy.html` 補齊 `.stripe` 高度至 2290 px，修正後 `scenarios`（110/110）與 `scenarios --window`（83/83）皆 0 failed。
  - **全工作區與真視窗回歸**：
    - `cargo test --workspace`：63 suites、5994 passed、0 failed、1 ignored（`viz_platform --lib` 26 passed）。
    - `python3 scripts/test.py scenarios`：110 runs、0 failed。
    - `python3 scripts/test.py scenarios --window`（Apple M4，2940×1912 2× 60 Hz）：83 runs、0 failed、`ok pipe --window (3s)`；稽核全部 83 份 `machopo.log` 確認 **83/83** 均啟用 `MacOSCoreAnimationPresenter`（`readback=true`、`flipped=true`、`present_mode=Some(AutoVsync)`）且 `VizVSyncMac` 背景 `CFRunLoop`/`NSRunLoop` 執行緒皆收到真實 `CADisplayLink` 硬體回呼（`interval_ms=16.666`），零非預期錯誤與零意外軟體退回；目視檢視 `resize/narrow.png`、`gpu-crash/recovered.png`、`card-corners/card-corners.png`、`sidebar/sidebar.png`、`sidebar-collapse/sidebar-floating.png`、`oopif-resize/window-narrow.png`、`popup-blocker/bubble-sidebar.png` 與 `demo-busy/after.png`，圓角、縮放、GPU crash 原地重建與文字渲染皆無異常。
    - `MACHOPO_WINDOW_TESTS=1 cargo test -p shell --test it automation_pipe::`：66 passed、0 failed。
  - **macOS 實機連續拖拉手動驗收**（2026-12-05，macOS 26.7.3 arm64、Apple M4、2940×1912 2× Retina 60 Hz；`release` build 實測 `VizVSyncMac` `CADisplayLink` `interval_ms = 16.666` / `60.00 Hz`，中途視窗短暫遮擋正常切入 `occluded` 並恢復，關窗 exit 0）：
    - 逐幀分析 7.36 秒連續來回拖拉錄影（442 幀 @ 60 FPS）：全程 **0 幀拉伸**（頂部藍色橫幅 442/442 幀鎖死在 `y = 144 pt`、`height = 97 pt`，確認 `WinitView::isFlipped == true` 下 `kCAGravityBottomLeft` 與 `actions = NSNull` 生效）、**0 幀右側黑閃**；縮小 91 幀空隙中位數與最大值皆為 `0 pt`；放大 83 幀淺灰主題底色補邊空隙中位數 `24 pt`、p90 `56 pt`，即使在高達 10,000 pt/s（20,000 px/s，單拍 `+167 pt`）極速甩拉當下工具列空隙亦僅 `90 pt`（≤ 1 拍）＋跨行程網頁 ~1 拍白色 gutter。本機無 120 Hz ProMotion／144 Hz 外接螢幕硬體，高刷與跨螢幕切換體感已誠實登記於 `docs/test-gaps.md`（程式層 `CAFrameRateRange` 60–240 Hz、`targetTimestamp - timestamp`、`ProxyImpl` 動態 deadline 與 KVO `contentsScale` 皆已由單元與 mutation test 守住）。
- **第 4 段（2026-12-05，Fedora 45 x86-64，GNOME 51 Mutter／Wayland，Radeon 890M RADV，Mesa 26.2.8，60 Hz、縮放 1.3333）**：
  - **開工前的原型**（不在 repo 裡；數字在 `details.md` 的 4.3）：主 surface 與子 surface 兩種都接上 `winit` 0.30.13 的視窗跑過，量了 frame callback 的間隔、空 commit 的 callback、`wp_presentation`、swapchain 重建和 present 的時間，據此定下決定 4.1–4.4。
  - **靜態檢查、依賴與格式**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`（0 警告）與 `python3 scripts/sanity.py` 全 7 項皆通過（`unsafe` 的白名單和 `viz_platform` 禁止依賴 `winit` 的檢查都不用改）。`Cargo.lock` 沒有新的外部 crate：`wayland-backend`、`wayland-client`、`wayland-protocols`、`rustix` 都已經是 `winit` 的依賴，只是 `viz_platform` 現在直接用（`wayland-backend` 開 `client_system`，`winit` 本來就開）；`pollster` 是測試用的。
  - **Mutation test**（`python3 scripts/test.py mutate rfcs/0156-platform-compositing/mutations-stage4.toml`）：**49 of 49**（48 caught、1 hung）（涵蓋 `refresh_interval_from_presentation_feedback`、`CallbackPacer` 的啟停／callback／計時器／watchdog／feedback 的週期／量測、`Control` 的更新率、`WaylandVSyncSource` 的喚醒與停機、worker 送 tick 與等待的期限、`viewport_extent` 的裁切／縮放／下限、`single_pixel_channel`、`feedback_due`、`WaylandWindowExtent`、拒絕非 Wayland 的 handle，以及 presenter 對 compositor 的行為：commit 主 surface、底色、重建 surface、新的大小、要 frame callback 與空 commit）。「worker 在 source 被丟掉後不結束」是以逾時（hung）抓到的。
    - 第一輪 50 個裡 5 個沒抓到，都處理了：
      1. **啟用時不喚醒 worker**：測試一建好就 `set_active(true)`，worker 還沒進到第一次等待，自己就看到了。測試改成先等 300 ms（worker 已在 `poll` 裡）再啟用。
      2. **要 frame callback 的 commit 沒送**：最後一次 present 的 commit 已經帶著一個 callback 的要求，測試只等一拍就過了。改成沒有畫面時連續 12 拍之後仍必須是 frame callback（順便把「空 commit 會得到 callback」這個假設放進測試）。
      3. **共用更新率寫入時不夾緊**：等價，讀的時候也夾。拿掉寫入的那一次，mutant 換成「讀的時候不夾」。
      4. **viewport 的 source 用要求的大小而不是 buffer 的**：等價（重新 configure 之後兩者相同），mutant 寫得不好。換成「不讀視窗現在的大小」，並把 buffer→viewport 這一步抽成 `viewport_for` 讓測試直接看。
      5. **viewport 在 present 之後才設**：抓不到，也補不了：照協定這會讓 source 超出較小的新 buffer（protocol error），但實測 Mutter 51 不報錯（`WAYLAND_DEBUG` 確認 400×300 的 buffer 帶著 800×600 的 source 被接受）。從清單拿掉，記進 `docs/test-gaps.md`，順序靠 `crates/viz_platform/soundness.md` 的 I7 審查。
  - **實作中用 `WAYLAND_DEBUG` 對照協定發現並修正的事**：
    - 原型在視窗一建好就對主 surface attach 底色並 commit；照 xdg-shell，第一個 `configure` 之前 attach buffer 是 `unconfigured_buffer`（Mutter 沒報）。實作改成第一次 present 才 attach。
    - VSync 執行緒隨 frame callback 要的 presentation feedback，在連續畫的時候全部回 `discarded`（那次空 commit 被同一拍的 present 蓋掉）。改成 presenter 也隨第一次和每 60 次 present 要一次。
    - 關閉時 libwayland 沒有印「queue destroyed while proxies still attached」，83 份 log 都沒有。
  - **真視窗與退路**：
    - `python3 scripts/test.py scenarios --window`：83 runs、0 failed，`ok pipe --window`、`ok platform --window`；83 份 `machopo.log` 全部走 Wayland 子 surface（`present_mode=Mailbox`）且收到 frame callback（`interval_ms=16.667`），沒有非預期的錯誤或退回。看過 `resize/narrow.png`、`gpu-crash/recovered.png`：畫面正常。**截圖是從 swapchain 讀回的，看不出 compositor 實際顯示的樣子**（`docs/test-gaps.md`）。
    - `MACHOPO_GPU_ADAPTER=cpu`（lavapipe）：`resize`、`gpu-crash`、`card-corners` 等 5/5 通過，同樣走 Wayland 路徑。
    - XWayland（`env -u WAYLAND_DISPLAY`）：`resize`、`gpu-crash`、`card-corners`、`sidebar*` 8/8 通過，log 顯示退回視窗自己的 surface 和 60 Hz 計時器。
    - `linux::tests` 的三個（含開視窗的）連跑 25 次都通過。
  - **實機連續拖拉的錄影**（2026-12-05，使用者以 GNOME 的螢幕錄影錄下拖拉右邊緣，9.5 秒、224 幀、1000×830 的區域，視窗寬度在 609–996 px 之間來回，相鄰兩幀最多差 191 px；`ffmpeg` 拆成原始畫面逐幀量像素）：
    - **拉伸**：224/224 幀裡橫幅的上下緣（y 150–233）、它左邊框的寬度（20 px）和標題字「machopo」的左右緣（x 78–261）完全沒變，0 幀拉伸。
    - **縮小**（52 幀）：內容沒有任何一幀超出視窗右緣；工具列的右端對齊視窗邊緣（2 幀是為較大視窗畫的工具列被裁掉 5 px，裁切有作用）。
    - **放大**（68 幀量得到的）：工具列（Browser 自己的 UI）63 幀貼齊視窗邊緣（±2 px），5 幀落後 3–12 px，露出的是底色；跨 process 的網頁內容再晚一拍左右，橫幅右緣落後的中位數 7 px、p90 35 px、最大 79 px（那一幀視窗一次放大了 157 px），空隙是白色，沒有黑色或殘影。
    - **靜止**（85 幀）：空隙 0。
    - 錄影本身每 33–50 ms 才有一幀（GNOME 的錄影器），看不出 60 Hz 的節拍順不順；視窗超出錄影區域的幾幀沒有量。
  - **使用者實機確認**（2026-12-05）：拖拉的觀感可以接受，最小化再還原後畫面照常更新。這台只有 60 Hz 的螢幕和 GNOME；KDE、wlroots 系 compositor 與高更新率沒有環境（`docs/test-gaps.md`）。
- **merge 前（2026-12-05，Fedora 45 x86-64，rebase 到最新的 `main` 之後）**：
  - rebase 只有文件的衝突（`docs/architecture.md`、`docs/test-gaps.md`、`rfcs/README.md`），程式碼沒有。
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`（0 警告）、`python3 scripts/sanity.py` 全 7 項、`python3 scripts/ci.py third-party` 皆通過。
  - `cargo test --workspace`：63 suites、6111 passed、0 failed、1 ignored。`cargo test -p shell --test it renderer_sandbox`：18 passed。`MACHOPO_WINDOW_TESTS=1 cargo test -p shell --test it automation_pipe::`：67 passed。
  - `python3 scripts/test.py scenarios`：112 runs、0 failed。`python3 scripts/test.py scenarios --window`：84 runs、0 failed，`ok pipe --window`、`ok platform --window`；84 份 `machopo.log` 全部走 Wayland 子 surface 並收到 frame callback，沒有退回。
  - Windows 和 macOS 的後端在這台機器上編不到（`cfg`），rebase 之後沒有在那兩個平台上重跑。

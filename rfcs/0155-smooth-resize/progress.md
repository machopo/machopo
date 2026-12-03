# RFC 0155 的進度：流暢 Resize（UI `BeginFrame` 合併、Resize 背壓、Commit Deadline 與 Windows DirectComposition）

開始日期：2026-12-03（Windows 11 x86-64，AMD Radeon RX 7900 XTX + WARP）。
完成日期：2026-12-03（Windows 11 x86-64，AMD Radeon RX 7900 XTX + WARP）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. UI 60Hz `BeginFrame` 合併＋`WebContents` resize 背壓（`1A` + `2A-1`） | 完成 | 2026-12-03 |
| 2. `ProxyImpl` BeginImplFrame commit deadline（`3A`） | 完成 | 2026-12-03 |
| 3. Windows DX12 `DxgiFromVisual`＋`Opaque`＋`WS_EX_NOREDIRECTIONBITMAP`（`4A`）、背壓解除立即管線化與 `VizCompositorThread` 固定步進排程 | 完成 | 2026-12-03 |
| 4. 降低端到端拖曳延遲（`6A` swapchain latency 1、`7B` 閒置首拍立即送出＋全量管線化、`5B` 可見區優先＋可搶佔閒置分批 prepaint） | 完成 | 2026-12-03 |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| Viz 啟動回報與固定步進排程 | `on_frame_token` 傳遞 `(frame_token, local_surface_id)`；`advance_interval` 吸收 Windows 15.625 ms timer 超時而不漂移至 32 Hz，閒置後自動對齊不補發風暴 | `cargo test -p viz thread::tests`（`viz_thread_ticks_deadlines_without_begin_frame_clients_and_notifies_on_activation`、`advance_interval_absorbs_coarse_timer_overshoot_without_bursting`） |
| Viz DX12 DirectComposition、不透明合成與單幀排隊上限 | `configure_instance_descriptor` 預設 DX12 採 `DxgiFromVisual` 並尊重 `WGPU_DX12_PRESENTATION_SYSTEM` 覆寫；`swap_chain_alpha_mode` 優先選 `CompositeAlphaMode::Opaque`；`configure_surface` 全平台設 `desired_maximum_frame_latency = 1` | `cargo test -p viz gpu_context::tests`、`cargo test -p viz wgpu_renderer::tests`（`instance_descriptor_defaults_dx12_to_direct_composition_and_respects_override`、`the_swap_chain_alpha_mode_prefers_opaque`、`configure_surface_sets_low_latency_opaque_vsync_policy`） |
| `WebContents` resize 背壓 | 單一在途互動式 resize 背壓、同 `EmbedToken` 單調驗證、6 幀安全逾時、隱藏／換行程／崩潰／自動化立即 `resize` 清空重置與 `has_drawn_frame()` 首幀狀態 | `cargo test -p browser resize_interactive`（`resize_interactive_backpressures_until_viz_activation_and_flushes_latest`、`resize_interactive_backpressure_expires_after_max_frames_and_resets_on_lifecycle`） |
| `BrowserView` UI `BeginFrame` 合併、首拍立即送出與管線化 | 首幀前過期啟動 resize burst 合併抵銷不送入 renderer／Viz；首幀後閒置首拍立即套用視窗／側邊欄調整並進入 `resize_coalescing_active` 合併同拍高頻事件；`FrameTokenChanged` 解除背壓當下立即管線化套用暫存 `pending_resize`／`pending_sidebar_width` 與 `desired_resize` 並更新根幀；背壓期間維持 4 幀同步 deadline、純 chrome 重繪零等待、`DidNotProduceFrame` 防卡死、閒置自動退訂與放開滑鼠立即 flush | `cargo test -p shell --test it browser_view::`（`interactive_resize_coalesces_until_begin_frame_and_backpressures_tab`、`sidebar_drag_coalesces_until_begin_frame_and_flushes_on_mouse_up`、`startup_resize_burst_before_first_frame_coalesces_without_flushing`） |
| `ProxyImpl` / `CompositorRunner` commit deadline 與可見區優先＋閒置分批 Prepaint | 動態 `IMMEDIATE` / `REGULAR`（8 ms）commit deadline、快頁同拍 `draw_and_submit`、慢頁超時 `DidNotProduceFrame` 且 `main_frame_in_flight` 期間不重複等待、捲動／隱藏／GPU 遺失搶佔並保留 `InputEventAck`；視窗模式 `PrepareTilesMode::VisibleOnly` 僅同步 raster 可見區並保留完整 interest rect 既有 tile、`PrepaintChunk` 依距視口近至遠分批補畫並在達 `tile_memory_limit` 時停止、`ProxyImpl` 縮放後 64 ms 防抖（捲動立即清除）與隱藏／主幀在途停畫、`CompositorRunner` 空閒切片背景預畫且不搶佔訊息佇列 | `cargo test -p compositor`（`commit_deadline`、`compositor_runner_fires_commit_deadline_and_draws_fast_commit_same_frame`、`visible_only_rasters_viewport_retains_offscreen_and_prepaint_chunk_fills_nearest_first`、`prepaint_chunk_stops_when_tile_memory_limit_is_full`、`windowed_proxy_activates_visible_only_gates_prepaint_and_scrolls_without_raster_stall`、`compositor_runner_draws_visible_tiles_first_and_prepaints_offscreen_when_idle`）、`cargo test -p renderer begin_impl_frame_deadline_enabled_only_when_not_waiting_for_all_stages` |
| 端對端與 Windows 11 真視窗 | windowless 情境、真視窗情境（RX 7900 XTX、WARP `MACHOPO_GPU_ADAPTER=cpu`、`WGPU_DX12_PRESENTATION_SYSTEM=hwnd` 覆寫、含 `gpu-crash`、`demo-busy` 與截圖讀回）與真視窗自動化 pipe | `python scripts/test.py scenarios`、`python scripts/test.py scenarios --window`、`MACHOPO_WINDOW_TESTS=1 cargo test -p shell --test it automation_pipe::` |

## 做過的檢查

- **全套單元與整合測試（2026-12-03，Windows 11）**：`cargo test --workspace` 全數通過（62 個測試執行檔、5,920 passed、0 failed、2 ignored）。
- **真視窗自動化測試（2026-12-03）**：`MACHOPO_WINDOW_TESTS=1 cargo test -p shell --test it automation_pipe::` 全數通過（62 passed、0 failed）。
- **情境測試（2026-12-03）**：
  - windowless（`gpu-crash`、`resize`、`resize-observer`、`oopif-resize`、`card-corners`、`sidebar`、`sidebar-collapse`、`sidebar-scroll`、`demo-busy`、`wheel`、`css-animations`、`transitions`）：17 runs、0 failed。
  - `--window`（RX 7900 XTX，DX12 `DxgiFromVisual` + `Opaque` + `WS_EX_NOREDIRECTIONBITMAP` + `desired_maximum_frame_latency = 1` + `VisibleOnly`/`PrepaintChunk`）：10 runs、0 failed（含 `card-corners`、`demo-busy`、`gpu-crash`、`oopif-resize`、`resize`、`resize-observer`、`sidebar`、`sidebar-collapse`、`sidebar-scroll`、`wheel`），並已目視檢視 `target/automation-results/` 截圖（`demo-busy/after.png`、`sidebar/sidebar.png`、`resize/wide-again.png`、`oopif-resize/window-wide.png`、`card-corners/card-corners.png`）。
  - `--window` WARP（`MACHOPO_GPU_ADAPTER=cpu`，`card-corners`、`gpu-crash`、`oopif-resize`、`resize-observer`、`resize`）：5 runs、0 failed。
  - `--window` HWND 覆寫逃生口（`WGPU_DX12_PRESENTATION_SYSTEM=hwnd`，`gpu-crash`、`oopif-resize`、`resize-observer`、`resize`）：4 runs、0 failed。
- **Mutation test（52 / 52 caught、0 survived）**：
  - 第 1 段：`python scripts/test.py mutate rfcs/0155-smooth-resize/mutations-stage1.toml` — 17 of 17 caught。
  - 第 2 段：`python scripts/test.py mutate rfcs/0155-smooth-resize/mutations-stage2.toml` — 11 of 11 caught。
  - 第 3 段：`python scripts/test.py mutate rfcs/0155-smooth-resize/mutations-stage3.toml` — 8 of 8 caught。
  - 第 4 段：`python scripts/test.py mutate rfcs/0155-smooth-resize/mutations-stage4.toml` — 16 of 16 caught（首輪抓到兩項測試覆蓋缺口：`resize_coalescing_active` 同拍快速激活後合併與 `can_prepaint` 在僅 `main_frame_in_flight` 時阻擋，補齊斷言後全數抓到；修補 `demo-busy (window)` 後再補第 16 條 `has_drawn_frame()` 啟動 burst 守門條目）。
- **實測抓到並修補的瓶頸與 bug（2026-12-03，Windows 11）**：
  1. **Windows 15.625 ms timer 漂移（第 3 段）**：`VizCompositorThread` 原 `after(now, 16_667 µs)` 遭系統 timer 粒度進位至 `31.25 ms`（32 Hz）；改用 `advance_interval` 固定格點推進後拉回 ~60 Hz。
  2. **`FrameTokenChanged` 解除背壓後未立即管線化（第 3–4 段）**：補齊解除當下立即套用 `pending_resize`／`pending_sidebar_width` 與 `desired_resize`，消除單雙拍相位鎖死。
  3. **連續拖曳中 `PrepaintTiles` 爭搶 Viz 上傳通道（第 4 段）**：無防抖時 1.4 秒拖曳期間插縫跑了 1,219 次 `PrepaintTiles`（上傳 7,347 塊隨即作廢的離屏 tile，造成 9.67 ms `SharedImage::StageBuffer` 尖峰）；加入 `PREPAINT_AFTER_RESIZE_DELAY = 64 ms` 縮放後防抖後，拖曳期間 `PrepaintTiles` 僅在停手後補畫（`n = 79–98`，sum ~29–34 ms）。
  4. **Windows 啟動過期 `WM_SIZE` burst 導致 `demo-busy (window)` 失敗（第 4 段）**：`winit` 建窗時重播一筆 `CreateWindowExW(CW_USEDEFAULT)` 的 `2858×1481` 再送 `1536×1152`，導致 `7B` 過早把假尺寸送給 renderer 並鎖住背壓、`busy.html` 首幀高度超過內容而無法垂直捲動；在 `BrowserView::can_flush_interactive_resize_immediately` 加上 `active.has_drawn_frame() || active.is_crashed()` 守門並補整合回歸測試後 100% 通過。
- **Release `MACHOPO_TRACE` 與錄影前後對照（2026-12-03，Windows 11 RX 7900 XTX，`about:demo` 1.4 秒連續 `MoveWindow`）**：
  - 第 2 段後（修補前）：`Display::DrawAndSwap` 總數 `90`、最大拖曳影格間隔 `79.2 ms`、閒置動畫 `31.25 ms`（32 FPS）、DWM 拉伸明顯。
  - 第 3 段後（`4A` + 管線化 + `advance_interval`）：`Display::DrawAndSwap` 總數 `131`（拖曳段 96 幀 ≈ 56.5 FPS）、最大影格間隔 `53.4 ms`、閒置動畫 `15.75 ms`（~60 FPS）；錄影量測 DWM 拉伸 0%（寬高比 `1.000`），但快速放大仍有 ~120–200 px（~80–120 ms）邊框落後，`TileManager::PrepareTiles` 單幀 `11–20 ms`。
  - 第 4a 段後（`6A` + `7B`，使用者第 3 次錄影 `1540×1198`，30 FPS，175 幀）：DWM 拉伸 0%（寬高比 `1.000`），穩態放大邊框落後自 ~120–200 px 降至 ~25–45 px（約 1–2 幀）。
  - 第 4b 段完成（`6A` + `7B` + `5B` 含 64 ms 防抖與啟動守門，release `MACHOPO_TRACE`）：拖曳段（1.7 秒）`Display::DrawAndSwap` 與 `ProxyMain::BeginMainFrame`／`TileManager::PrepareTiles` 全數 1:1 對齊達 `101` 幀（**59.4 FPS**），`TileManager::PrepareTiles` 自 `11–20 ms` 降至 **avg `4.48 ms`、p95 `7.79 ms`、max `9.08 ms`**（降幅 >60%），背景 `TileManager::PrepaintTiles` 僅在停手後分批補畫（`n = 79`、avg `0.37 ms`、max `1.00 ms`）。
- **靜態檢查與 release 建置（2026-12-03）**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo build --release -p shell --bin machopo` 與 `python scripts/sanity.py` 全部 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）皆通過。

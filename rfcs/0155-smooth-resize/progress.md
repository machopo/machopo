# RFC 0155 的進度：流暢 Resize 管線底座（UI `BeginFrame` 合併、Resize 背壓、Commit Deadline 與可見區優先 Prepaint）

開始日期：2026-12-03（Windows 11 x86-64，AMD Radeon RX 7900 XTX + WARP）。
完成日期：2026-12-04（Windows 11 x86-64，AMD Radeon RX 7900 XTX；2026-12-04 收斂撤回原單一 `wgpu` swapchain 過渡補丁 `4A`、`6A`、`7B`，保留純平台無關管線底座）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. UI 60Hz `BeginFrame` 合併＋`WebContents` resize 背壓（`1A` + `2A-1`） | 完成 | 2026-12-03 |
| 2. `ProxyImpl` BeginImplFrame commit deadline（`3A`） | 完成 | 2026-12-03 |
| 3. `VizCompositorThread` 固定步進排程（`advance_interval`）與背壓解除立即管線化補送 | 完成 | 2026-12-03 |
| 4. 可見區優先啟用（`NOW`）＋可搶佔閒置分批 `PrepaintChunk`（`SOON`）（`5B`）與底座收斂（撤回 `4A`、`6A`、`7B`） | 完成 | 2026-12-04 |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| Viz 啟動回報與固定步進排程 | `on_frame_token` 傳遞 `(frame_token, local_surface_id)`；`advance_interval` 吸收 Windows 15.625 ms timer 超時而不漂移至 32 Hz，閒置後自動對齊不補發風暴 | `cargo test -p viz thread::tests`（`viz_thread_ticks_deadlines_without_begin_frame_clients_and_notifies_on_activation`、`advance_interval_absorbs_coarse_timer_overshoot_without_bursting`） |
| `WebContents` resize 背壓 | 單一在途互動式 resize 背壓、同 `EmbedToken` 單調驗證、6 幀安全逾時、隱藏／換行程／崩潰／自動化立即 `resize` 清空重置 | `cargo test -p browser resize_interactive`（`resize_interactive_backpressures_until_viz_activation_and_flushes_latest`、`resize_interactive_backpressure_expires_after_max_frames_and_resets_on_lifecycle`） |
| `BrowserView` UI `BeginFrame` 合併與管線化 | 高頻互動視窗 `Resized`／`ScaleFactorChanged` 與側邊欄拖曳合併於單一 Viz `BeginFrame`（啟動過期 burst 合併抵銷不進入 renderer／Viz）；`FrameTokenChanged` 解除背壓當下立即管線化補送 `desired_resize` 並更新根幀；背壓期間維持 4 幀同步 deadline、純 chrome 重繪零等待、`DidNotProduceFrame` 防卡死、逾時由 `on_ui_begin_frame` 強制放行、閒置自動退訂與放開滑鼠立即 flush | `cargo test -p shell --test it browser_view::`（`interactive_resize_coalesces_until_begin_frame_and_backpressures_tab`、`sidebar_drag_coalesces_until_begin_frame_and_flushes_on_mouse_up`、`startup_resize_burst_before_first_frame_coalesces_without_flushing`） |
| `ProxyImpl` / `CompositorRunner` commit deadline 與可見區優先＋閒置分批 Prepaint | 動態 `IMMEDIATE` / `REGULAR`（8 ms）commit deadline、快頁同拍 `draw_and_submit`、慢頁超時 `DidNotProduceFrame` 且 `main_frame_in_flight` 期間不重複等待、捲動／隱藏／GPU 遺失搶佔並保留 `InputEventAck`；視窗模式 `PrepareTilesMode::VisibleOnly` 僅同步 raster 可見區並保留完整 interest rect 既有 tile、`PrepaintChunk` 依距視口近至遠分批補畫並在達 `tile_memory_limit` 時停止、`ProxyImpl` 縮放後 64 ms 防抖（捲動立即清除）與隱藏／主幀在途停畫、`CompositorRunner` 空閒切片背景預畫且不搶佔訊息佇列 | `cargo test -p compositor`（`commit_deadline`、`compositor_runner_fires_commit_deadline_and_draws_fast_commit_same_frame`、`visible_only_rasters_viewport_retains_offscreen_and_prepaint_chunk_fills_nearest_first`、`prepaint_chunk_stops_when_tile_memory_limit_is_full`、`windowed_proxy_activates_visible_only_gates_prepaint_and_scrolls_without_raster_stall`、`compositor_runner_draws_visible_tiles_first_and_prepaints_offscreen_when_idle`）、`cargo test -p renderer begin_impl_frame_deadline_enabled_only_when_not_waiting_for_all_stages` |
| 端對端與 Windows 11 真視窗 | windowless 情境、真視窗情境（RX 7900 XTX，含 `gpu-crash`、`demo-busy`、`card-corners`、`resize`、`oopif-resize`、`sidebar*`、`wheel` 與截圖讀回）與真視窗自動化 pipe | `python scripts/test.py scenarios`、`python scripts/test.py scenarios --window`、`MACHOPO_WINDOW_TESTS=1 cargo test -p shell --test it automation_pipe::` |

## 做過的檢查

- **全套單元與整合測試（2026-12-04，Windows 11，收斂後最終狀態）**：`cargo test --workspace` 全數通過（62 個測試執行檔、5,917 passed、0 failed、2 ignored）。
- **真視窗自動化測試（2026-12-04）**：`MACHOPO_WINDOW_TESTS=1 cargo test -p shell --test it automation_pipe::` 全數通過（62 passed、0 failed）。
- **情境測試（2026-12-04）**：
  - windowless（`card-corners`、`css-animations`、`demo-busy`、`gpu-crash`、`oopif-resize`、`resize-observer`、`resize`、`sidebar-collapse`、`sidebar-scroll`、`sidebar`、`transitions`、`wheel`）：17 runs、0 failed。
  - `--window`（RX 7900 XTX）：10 runs、0 failed（含 `card-corners`、`demo-busy`、`gpu-crash`、`oopif-resize`、`resize-observer`、`resize`、`sidebar-collapse`、`sidebar-scroll`、`sidebar`、`wheel`），並已目視檢視 `target/automation-results/` 截圖（`resize/wide-again.png`、`oopif-resize/window-wide.png`、`sidebar/sidebar.png`、`demo-busy/after.png`、`card-corners/card-corners.png`）。
- **Mutation test（2026-12-04，收斂後四段全數重跑：41 / 41 caught、0 survived）**：
  - 第 1 段：`python scripts/test.py mutate rfcs/0155-smooth-resize/mutations-stage1.toml` — 17 of 17 caught。
  - 第 2 段：`python scripts/test.py mutate rfcs/0155-smooth-resize/mutations-stage2.toml` — 11 of 11 caught。
  - 第 3 段：`python scripts/test.py mutate rfcs/0155-smooth-resize/mutations-stage3.toml` — 4 of 4 caught。
  - 第 4 段：`python scripts/test.py mutate rfcs/0155-smooth-resize/mutations-stage4.toml` — 9 of 9 caught。
- **實測抓到並修補的瓶頸與架構收斂紀錄（2026-12-03 至 2026-12-04）**：
  1. **Windows 15.625 ms timer 漂移**：`VizCompositorThread` 原 `after(now, 16_667 µs)` 遭系統 timer 粒度進位至 `31.25 ms`（32 Hz）；改用 `advance_interval` 固定格點推進後拉回 ~60 Hz。
  2. **`FrameTokenChanged` 解除背壓後未立即管線化**：補齊解除當下立即呼叫 `WebContents::flush_deferred_resize()` 並更新根幀，消除單雙拍相位鎖死。
  3. **連續拖曳中 `PrepaintTiles` 爭搶 Viz 上傳通道**：無防抖時 1.4 秒拖曳期間插縫跑了 1,219 次 `PrepaintTiles`（上傳 7,347 塊隨即作廢的離屏 tile，造成 9.67 ms `SharedImage::StageBuffer` 尖峰）；加入 `PREPAINT_AFTER_RESIZE_DELAY = 64 ms` 縮放後防抖後，單幀 `TileManager::PrepareTiles` 由 11–20 ms 降至平均 ~4.48 ms（p95 7.79 ms、max 9.08 ms），離屏 `PrepaintTiles` 僅在停手後分批補畫（`n = 79`、avg 0.37 ms、max 1.00 ms）。
  4. **跨平台實測後收斂撤回 `4A`、`6A`、`7B`**：於 Windows 11、macOS 與 Linux 實機確認後，單一 `wgpu` swapchain 上疊加 Windows-only `DxgiFromVisual`（`4A`）、全平台硬寫 `desired_maximum_frame_latency = 1`（`6A`）與閒置首拍直發雙路徑（`7B`，亦曾引出 Windows 啟動過期 `WM_SIZE` burst 競態）不足以解決 macOS／Linux 的平台拉伸與高刷 VSync 問題；決議於收斂階段全數撤回，讓本份乾淨保留純管線底座並將三平台原生視窗合成與真實 VSync 移至下一份 RFC。
- **靜態檢查（2026-12-04）**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 與 `python scripts/sanity.py` 全部 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）皆通過。

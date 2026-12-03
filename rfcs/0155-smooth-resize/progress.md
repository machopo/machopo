# RFC 0155 的進度：流暢 Resize（UI `BeginFrame` 合併、Resize 背壓、Commit Deadline 與 Windows DirectComposition）

開始日期：2026-12-03（Windows 11 x86-64，AMD Radeon RX 7900 XTX + WARP）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. UI 60Hz `BeginFrame` 合併＋`WebContents` resize 背壓（`1A` + `2A-1`） | 完成 | 2026-12-03 |
| 2. `ProxyImpl` BeginImplFrame commit deadline（`3A`） | 完成 | 2026-12-03 |
| 3. Windows DX12 `DxgiFromVisual`＋`Opaque`＋`WS_EX_NOREDIRECTIONBITMAP`（`4A`）、背壓解除立即管線化與 `VizCompositorThread` 固定步進排程 | 完成 | 2026-12-03 |
| 4. 降低端到端拖曳延遲（resize 僅同步 raster 可見區、`desired_maximum_frame_latency = 1`、閒置首拍 resize 立即送出） | 待決定 | — |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| Viz 啟動回報與固定步進排程 | `on_frame_token` 傳遞 `(frame_token, local_surface_id)`；`advance_interval` 吸收 Windows 15.625 ms timer 超時而不漂移至 32 Hz，閒置後自動對齊不補發風暴 | `cargo test -p viz thread::tests`（`viz_thread_ticks_deadlines_without_begin_frame_clients_and_notifies_on_activation`、`advance_interval_absorbs_coarse_timer_overshoot_without_bursting`） |
| Viz DX12 DirectComposition 與不透明合成 | `configure_instance_descriptor` 預設 DX12 採 `DxgiFromVisual` 並尊重 `WGPU_DX12_PRESENTATION_SYSTEM` 覆寫；`swap_chain_alpha_mode` 優先選 `CompositeAlphaMode::Opaque` 並在未提供時退回首選 | `cargo test -p viz gpu_context::tests`、`cargo test -p viz wgpu_renderer::tests`（`instance_descriptor_defaults_dx12_to_direct_composition_and_respects_override`、`the_swap_chain_alpha_mode_prefers_opaque`） |
| `WebContents` resize 背壓 | 單一在途互動式 resize 背壓、同 `EmbedToken` 單調驗證、6 幀安全逾時、隱藏／換行程／崩潰／自動化立即 `resize` 清空重置 | `cargo test -p browser resize_interactive`（`resize_interactive_backpressures_until_viz_activation_and_flushes_latest`、`resize_interactive_backpressure_expires_after_max_frames_and_resets_on_lifecycle`） |
| `BrowserView` UI `BeginFrame` 合併與管線化 | 60Hz 合併視窗 `Resized`／`ScaleFactorChanged` 與側邊欄拖曳（放開滑鼠立即 flush）、背壓期間維持 4 幀同步 deadline、純 chrome 重繪零等待、`DidNotProduceFrame` 防卡死、`FrameTokenChanged` 解除背壓當下立即管線化補送 `desired_resize` 並更新根幀、閒置自動退訂 | `cargo test -p shell --test it browser_view::`（`interactive_resize_coalesces_until_begin_frame_and_backpressures_tab`、`sidebar_drag_coalesces_until_begin_frame_and_flushes_on_mouse_up`） |
| `ProxyImpl` / `CompositorRunner` commit deadline | 動態 `IMMEDIATE` / `REGULAR`（8 ms）commit deadline、快頁同拍 `draw_and_submit`、慢頁超時 `DidNotProduceFrame` 且 `main_frame_in_flight` 期間不重複等待、捲動／隱藏／GPU 遺失搶佔並保留 `InputEventAck`、多 local root 最早 deadline `recv_deadline` 與 `render_thread` 視窗模式接線 | `cargo test -p compositor commit_deadline`、`cargo test -p compositor compositor_runner_fires_commit_deadline_and_draws_fast_commit_same_frame`、`cargo test -p renderer begin_impl_frame_deadline_enabled_only_when_not_waiting_for_all_stages` |
| 端對端與 Windows 11 真視窗 | windowless 情境、真視窗情境（RX 7900 XTX、WARP `MACHOPO_GPU_ADAPTER=cpu`、`WGPU_DX12_PRESENTATION_SYSTEM=hwnd` 覆寫、含 `gpu-crash` 與截圖讀回）與真視窗自動化 pipe | `python scripts/test.py scenarios`、`python scripts/test.py scenarios --window`、`MACHOPO_WINDOW_TESTS=1 cargo test -p shell --test it automation_pipe::` |

## 做過的檢查

- **全套單元與整合測試（2026-12-03，Windows 11）**：`cargo test --workspace` 全數通過（62 個測試執行檔、5,914 passed、0 failed、2 ignored）。
- **真視窗自動化測試（2026-12-03）**：`MACHOPO_WINDOW_TESTS=1 cargo test -p shell --test it automation_pipe::` 全數通過（62 passed、0 failed）。
- **情境測試（2026-12-03）**：
  - windowless（`gpu-crash`、`resize`、`resize-observer`、`oopif-resize`、`card-corners`、`sidebar`、`sidebar-collapse`、`sidebar-scroll`、`demo-busy`、`wheel`、`css-animations`、`transitions`）：17 runs、0 failed。
  - `--window`（RX 7900 XTX，DX12 `DxgiFromVisual` + `Opaque` + `WS_EX_NOREDIRECTIONBITMAP`）：9 runs、0 failed（含 `gpu-crash`、`card-corners`、`demo-busy`、`resize`、`oopif-resize`、`sidebar*`），並已目視檢視 `target/automation-results/` 截圖（`gpu-crash/recovered.png`、`card-corners/card-corners.png`、`demo-busy/after.png`、`resize/`、`oopif-resize/`、`sidebar/`）。
  - `--window` WARP（`MACHOPO_GPU_ADAPTER=cpu`，`card-corners`、`gpu-crash`、`oopif-resize`、`resize-observer`、`resize`）：5 runs、0 failed。
  - `--window` HWND 覆寫逃生口（`WGPU_DX12_PRESENTATION_SYSTEM=hwnd`，`gpu-crash`、`oopif-resize`、`resize-observer`、`resize`）：4 runs、0 failed。
- **Mutation test（36 / 36 caught、0 survived）**：
  - 第 1 段：`python scripts/test.py mutate rfcs/0155-smooth-resize/mutations-stage1.toml` — 17 of 17 caught。
  - 第 2 段：`python scripts/test.py mutate rfcs/0155-smooth-resize/mutations-stage2.toml` — 11 of 11 caught。
  - 第 3 段：`python scripts/test.py mutate rfcs/0155-smooth-resize/mutations-stage3.toml` — 8 of 8 caught。
- **Release `MACHOPO_TRACE` 與錄影排查（2026-12-03，Windows 11，`about:demo`）**：
  - 第 2 段後錄影分析與 release `MACHOPO_TRACE` 發現兩個額外瓶頸：(1) `VizCompositorThread` 以 `after(now, 16_667 µs)` 排程在 Windows 15.625 ms 預設 timer 粒度下漂移鎖死在 `31.25 ms`（32 FPS）；(2) `FrameTokenChanged` 解除背壓後未當場管線化補送 `desired_resize`，導致拖拉期間半數分頁幀送出舊尺寸。
  - 第 3 段補齊 `advance_interval` 固定步進與 `FrameTokenChanged` 立即管線化後，同條件 1.4 秒連續 `MoveWindow` release `MACHOPO_TRACE` 實測：`Display::DrawAndSwap` 總數由 `90` 增至 `131`（+46%，拖拉段 96 幀 ≈ 56.5 FPS）、最大影格間隔由 `79.2 ms` 降至 `53.4 ms`（剩餘瓶頸為 `TileManager::PrepareTiles` 以 `rayon` 多執行緒 CPU raster 同步等待 3×3 視窗面積之離屏預畫區，單幀耗時 11–20 ms），閒置動畫間隔由 `31.25 ms`（32 FPS）改善至平均 `15.75 ms`（~60 FPS）。
  - 第 3 段手動錄影分析（`1144×962`，30 FPS，162 幀）：DWM 拉伸全程歸零（寬高比 `1.000`），無黑底閃爍；快速往右下拉大時因 `PrepareTiles`（11–20 ms）、DXGI `desired_maximum_frame_latency = 2`（~16.7 ms）與起拖首拍相位差（~16–24 ms）合計仍有約 80–120 ms 邊框延遲（`WS_EX_NOREDIRECTIONBITMAP` 下露出透明空隙），遂新增第 4 段處理這三項瓶頸。
- **靜態檢查（2026-12-03）**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 與 `python scripts/sanity.py` 全部 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）皆通過。

# RFC 0146 的進度：OOPIF 跨行程 Hit Test 與指標／捲動分派

- 開始日期：2026-12-01
- 完成日期：2026-12-01
- 狀態：已完成（Windows 11 x86-64）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. Hit Test 資料管線與 Viz 聚合底座（`paint`、`protocol::viz`、`compositor`、`browser` IO thread `SinkAuth`、`viz`） | 完成 | 2026-12-01 |
| 2. Browser `InputRouter`、非同步 `ASK`、Capture／`MouseLeave`／`CursorManager` 與多 Sink Ack（`protocol`、`dom_api`、`renderer`、`browser`、`shell`） | 完成 | 2026-12-01 |
| 3. 跨行程滾輪分派、Scroll Bubbling、`VisualProperties::scrolling_disabled`、端對端矩陣與文件收尾 | 完成 | 2026-12-01 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| `paint` | 遠端 `<iframe>` 記錄 `hittable`（尊重 `pointer-events: none` 與外層本地 `<iframe>`）、保留 `opacity: 0`、補齊圓角 `InnerClip`；`remote_frame_hit_test_ask` 對圓角／`clip-path`／相對旋轉裁切、上層重疊可命中元素（含透明無背景 `<div>`）與不同 compositor mover 標記 `ASK`（乾淨旋轉、下層、`pointer-events: none` 遮罩與不重疊 scroller 維持快路徑）；`paint::hit_test_remote_frame` 精確檢查 content box、圓角 `InnerClip`、`clip-path`、遮擋與 CSS 變換 | `crates/paint/tests/it/layerize.rs`（`remote_frame_hittable_and_opacity_zero`、`remote_frame_irregular_clips_set_ask_and_clean_rotation_stays_fast`、`remote_frame_overlay_and_mover_rules_for_ask`、`hit_test_remote_frame_checks_content_box_clips_overlays_and_transforms`） |
| `protocol` | `HitTestRegionList` / `AggregatedHitTestRegion`（含 `MAX_HIT_TEST_REGIONS` 上限、有限值／非負尺寸／未知 flag 檢查與 `hit_test_surfaces()`）、`InputEvent::{MouseLeave, BubbledScroll}`、`ScrollDelta::to_pixels`、`RendererMsg::HitTestAt` / `RendererHostMsg::HitTestResult`、`WheelScrollOutcome`（附於 `InputEventAck`）、`VisualProperties::scrolling_disabled` 與 `SynchronizeChildVisualProperties::scrolling_disabled` | `crates/protocol/src/viz.rs`（`hit_test_regions_validation_and_surfaces`）與 `crates/protocol/tests/it/` 序列化邊界測試 |
| `compositor` | `LayerTreeHostImpl::build_hit_test_data` 直接由 `LayerTreeImpl` + 即時捲動／sticky 建構物理像素 `HitTestRegionList`（無可命中 surface 送 `None`、保留 `opacity: 0`、濾除 `pointer-events: none` 與奇異矩陣、前至後排序、左上裁切保留子原點）；`scroll_from` 回傳 `ScrollResult { moved, remaining }` 並透過 SwapPromise／drop ack 帶出 `WheelScrollOutcome`；`BubbledScroll` 跳過 `wheel_event_handler_region` 與被動非阻塞 DOM `wheel`，僅於 `main_thread_scroll_hit_test_region` 轉交主執行緒且 `cancelable: false` | `crates/compositor/src/layer_tree_host_impl.rs`（`hit_test_data_omitted_without_hittable_surfaces_and_includes_opacity_zero`、`hit_test_data_tracks_live_scroll_top_left_clip_and_transform`）、`crates/compositor/src/proxy_impl.rs`（`wheel_ack_reports_consumed_and_partial_remaining_delta`、`bubbled_scroll_skips_wheel_handlers_and_passive_listeners_but_honors_main_thread_scroll_region`） |
| `viz` | `HitTestAggregator` 依 `FrameSinkHierarchy` + `EmbedToken` + fallback + 環路防護輸出前序 `AggregatedHitTestRegion`；`HitTestQuery` 統一支援 3 層視窗與 2 層 headless 以 `tab_sink` 為起點做 2D 反投影、奇異矩陣跳過、`ASK` 中止與續查、`transform_to_target`；`Display::draw_and_swap` 僅於變更時推送快照並納入 `opacity: 0` 子 sink 追蹤 | `crates/viz/src/hit_test.rs`（4 項單元測試）、`crates/viz/src/display.rs`（`hit_test_observer_fires_only_on_change_and_tracks_opacity_zero_children`） |
| `dom_api` 與 `renderer` | `EventHandler::mouse_leave` 清除 `:hover`、`last_mouse`、`last_point` 與 `under_mouse_pre_paints`，防止 `recompute_under_mouse` 復活 `:hover` 或搶奪游標；`FrameView::hit_test_remote_frame` 遞迴支援同源子 frame 內的遠端 `<iframe>`；`ScrollState::wheel_with_remaining` / `FrameView::wheel_with_remaining` 回傳未消耗剩餘量、`handle_wheel` 區分 `preventDefault()`（`Consumed`）與 `BubbledScroll`（跳過 `lr.handle_wheel`）；`VisualProperties::scrolling_disabled` 對應 `FrameView::scrolling_off` 停用 OOPIF root viewport 使用者捲動同時保留內部 `overflow: auto` 容器，並於 `SynchronizeChildVisualProperties` 立即同步切換 | `crates/dom_api/tests/it/input.rs`（`mouse_leave_clears_hover_and_local_capture_drags_outside_viewport`）、`crates/renderer/src/frame_view.rs`（`scrolling_disabled_blocks_viewport_wheel_while_keeping_inner_container_scrollable`）、`crates/renderer/src/render_thread.rs`（`should_send_child_visual_properties_debounces_small_scrolls_and_syncs_boundaries`） |
| `browser` | IO thread `SinkAuth` 以 `EmbedToken` 驗證 `hit_test_surfaces()`（含 `revoked` 在途寬容）；`InputRouter` 與 `CursorManager` 完整實作快路徑跨行程分派、非同步 `ASK` FIFO 佇列（尾端連續 `MouseMove` 合併補 ack、多層 `A → B → C` 遞迴與 `MAX_ASK_HOPS` 防護、互動模式 200 ms timeout）、跨行程 `MouseLeave` 合成、全鍵 pointer capture（附 `cached_transform` 後備）、per-`LocalFrameToken` `input_in_flight` 驗證與崩潰／卸載／swap 排空、沿 `FrameTree::parent_local_root` 單調夾緊剩餘量之多層 `BubbledScroll` 冒泡（單一 ack 與連續 non-zero `input_in_flight`）、`VisualProperties::scrolling_disabled` 傳遞與多 root `request_idle_frame()` | `crates/browser/src/render_process_host.rs`（`sink_auth_validates_hit_test_region_surfaces_and_limits`）、`crates/browser/src/input_router.rs`（11 項單元測試，含多層 `C → B → A` 冒泡、惡意放大／反向／`NaN` 拒絕、多跳單調預算夾緊與中間父層崩潰排空） |
| `shell` | `BrowserWindow` 透過 `spawn_viz_compositor_thread_with_hit_test` 推送快照、`BrowserView` 直接讀取 `WebContents::cursor()`、放寬 capture 至所有按鍵、移離網頁與 `pointer_left_window()` 轉發 `pointer_left()`、`window.rs` 透過 `about_to_wait` 驅動互動模式 `ASK` timeout、`headless.rs` 同步 `display.hit_test_regions()` 並消費聚合 `InputEventAck` 與 `IdleFrameReady` | `crates/shell/tests/it/site_per_process.rs`（11 組共 19 項真實多行程與雙模式整合測試：`oopif_input_fast_path_*`、`oopif_input_ask_*`、`oopif_input_mouse_leave_*`、`oopif_input_pointer_capture_*`、`oopif_browser_view_cursor_manager_*`、`oopif_automation_pipe_click_inside_oopif_multi_process`、`oopif_wheel_compositor_scroll_and_three_level_bubble_*`、`oopif_wheel_ancestor_container_receives_bubbled_scroll_*`、`oopif_wheel_prevent_default_blocks_bubbling_and_passive_bubbles_*`、`oopif_wheel_scrolling_no_bubbles_to_parent_*`、`oopif_automation_pipe_wheel_and_bubble_multi_process`） |

## 做過的檢查

全部於 2026-12-01 在 Windows 11 x86-64（`rust-toolchain.toml` 釘定 toolchain，AMD Radeon RX 7900 XTX DX12）執行：

- **格式與靜態檢查**：
  - `cargo fmt --check`：通過（全數檔案確認為純 LF，無 CRLF）。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告）。
  - `python scripts/sanity.py`（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：7 項全數通過（489 docs OK，零新增 `PROTOCOL_ALLOWED` 例外）。
- **突變測試（合計 55 / 55 全部捕獲，`target/mutate/originals/` 皆已確認還原清理）**：
  - 階段 1（`mutants-stage1.toml`）：19 / 19 捕獲。
  - 階段 2（`mutants-stage2.toml`）：18 / 18 捕獲（過程中移除 `dom_api/src/input.rs` 冗餘分支並補上 `border-radius` + `padding` `InnerClip` 邊界測試）。
  - 階段 3（`mutants-stage3.toml`）：18 / 18 捕獲（首輪抓 17 / 18 並揭露祖先容器測試未觸發主執行緒 `BubbledScroll` 路徑，於容器角落補重疊 sibling 命中 `main_thread_scroll_hit_test_region` 後重跑 18 / 18 全數捕獲）。
- **自動化與端對端測試**：
  - `cargo build --bin machopo` + `cargo test --workspace`：其餘全部 crate（含 `paint` 309、`protocol` 44、`compositor` 182、`viz` 115、`dom_api` 205、`renderer` 141、`browser` 95 單元 + 295 整合、`shell` 107 單元）100% 通過；預設 32-thread 滿載跑 `shell --test it` 時既有 `automation_pipe::a_single_processs_hung_renderers_have_their_script_stopped` 偶發一次非零結束（高並發下 DX12／`--single-process` 關閉時序），單獨執行於 0.68 s 通過，且改以 `cargo test -p shell --test it -- --test-threads=8` 執行全部 819 項 `shell` 整合測試 819 / 819（0 failed，46.84 s）全數通過。
  - `python scripts/test.py scenarios`：103 runs，0 failed。
  - `python scripts/test.py scenarios --window`：78 runs，0 failed（外加 `pipe --window` 通過），已檢視 `target/automation-results/` 實機視窗截圖（`demo-input/focused-link.png`、`sidebar/sidebar.png`）確認渲染正常。

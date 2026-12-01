# RFC 0146 的進度：OOPIF 跨行程 Hit Test 與指標／捲動分派

- 開始日期：2026-12-01
- 狀態：進行中（Windows 11 x86-64）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. Hit Test 資料管線與 Viz 聚合底座（`paint`、`protocol::viz`、`compositor`、`browser` IO thread `SinkAuth`、`viz`） | 完成 | 2026-12-01 |
| 2. Browser `InputRouter`、非同步 `ASK`、Capture／`MouseLeave`／`CursorManager` 與多 Sink Ack（`protocol`、`dom_api`、`renderer`、`browser`、`shell`） | 完成 | 2026-12-01 |
| 3. 跨行程滾輪分派、Scroll Bubbling、端對端矩陣與文件收尾 | 未開始 | — |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| `paint` | 遠端 `<iframe>` 記錄 `hittable`（尊重 `pointer-events: none` 與外層本地 `<iframe>`）、保留 `opacity: 0`，並確認 `<iframe style="border-radius">` 不需 `overflow: hidden` 即具 `InnerClip` | `crates/paint/tests/it/layerize.rs`（`remote_frame_hittable_and_opacity_zero`、`remote_frame_irregular_clips_set_ask_and_clean_rotation_stays_fast`） |
| `paint` | `remote_frame_hit_test_ask` 對圓角／`clip-path`／相對旋轉裁切、上層重疊可命中元素（含透明無背景 `<div>`）與不同 compositor mover（`position: fixed`／重疊 scroller）標記 `ASK`；乾淨旋轉、下層元素、`pointer-events: none` 遮罩與不重疊 scroller 維持快路徑 | `crates/paint/tests/it/layerize.rs`（`remote_frame_irregular_clips_set_ask_and_clean_rotation_stays_fast`、`remote_frame_overlay_and_mover_rules_for_ask`） |
| `protocol::viz` 與 `browser` | `HitTestRegionList`（`Box` 封裝於 `CompositorFrame::hit_test`）、`MAX_HIT_TEST_REGIONS` 上限、有限值／非負尺寸／未知 flag 檢查，與 Browser IO thread `SinkAuth` 以 `EmbedToken` 驗證 `hit_test_surfaces()`（含 `revoked` in-flight 寬容與清理） | `crates/protocol/src/viz.rs`（`hit_test_regions_validation_and_surfaces`）、`crates/browser/src/render_process_host.rs`（`sink_auth_validates_hit_test_region_surfaces_and_limits`） |
| `compositor` | `LayerTreeHostImpl::build_hit_test_data` 直接由 `LayerTreeImpl` + 即時捲動／clip 建構物理像素 `HitTestRegionList`：無可命中 surface 時略過（`None`）、保留 `opacity: 0`、濾除 `pointer-events: none` 與奇異矩陣、前至後排序、左上裁切保留子原點 | `crates/compositor/src/layer_tree_host_impl.rs`（`hit_test_data_omitted_without_hittable_surfaces_and_includes_opacity_zero`、`hit_test_data_tracks_live_scroll_top_left_clip_and_transform`） |
| `viz` | `HitTestAggregator` 依 `FrameSinkHierarchy` + `EmbedToken` + fallback + 環路防護輸出前序 `AggregatedHitTestRegion`；`HitTestQuery` 支援 3 層視窗與 2 層 headless 同用 `tab_sink` 子樹查詢、2D 反投影、奇異矩陣安全跳過、`ASK` 中止與續查、`transform_point_to_target`；`Display::draw_and_swap` 僅於變更時推送快照並納入 `opacity: 0` 子 sink 追蹤 | `crates/viz/src/hit_test.rs`（4 項單元測試）、`crates/viz/src/display.rs`（`hit_test_observer_fires_only_on_change_and_tracks_opacity_zero_children`） |
| `protocol`、`paint`、`dom_api` 與 `renderer` | 新增 `InputEvent::MouseLeave`、`RendererMsg::HitTestAt` 與 `RendererHostMsg::HitTestResult`（含 `RemoteHitTestResult`）；`paint::hit_test_remote_frame` 精確驗證 content box、`border-radius` `InnerClip`、`clip-path`、遮擋與 CSS 變換（並由 `FrameView::hit_test_remote_frame` 遞迴支援同源子 frame 內的遠端 `<iframe>`）；`EventHandler::mouse_leave` 清除 `:hover`、`last_mouse`、`last_point` 與 `under_mouse_pre_paints`，防止 `recompute_under_mouse` 復活 `:hover` 或搶奪游標 | `crates/paint/tests/it/layerize.rs`（`hit_test_remote_frame_checks_content_box_clips_overlays_and_transforms`）、`crates/dom_api/tests/it/input.rs`（`mouse_leave_clears_hover_and_local_capture_drags_outside_viewport`） |
| `browser` | `InputRouter`（含 `CursorManager`）支援快路徑跨行程分派、非同步 `ASK` FIFO 佇列（尾端連續 `MouseMove` 合併並補 ack）、多層 `A -> B -> C` 遞迴續查（防環路上限）、互動模式 200 ms timeout 回退（headless／自動化停用）、跨行程 `MouseLeave` 合成、全按鈕 pointer capture（附 `cached_transform` 回退）、per-`LocalFrameToken` `input_in_flight` 驗證與崩潰／卸載／swap 排空、`ContentsEvent::{InputEventAck, IdleFrameReady, HitTestRegions}` 與多 root `WebContents::request_idle_frame()` | `crates/browser/src/input_router.rs`（8 項單元測試） |
| `shell` | `BrowserWindow` 透過 `spawn_viz_compositor_thread_with_hit_test` 推送快照、`BrowserView` 移除重複 `cursors` map 並直接讀取 `WebContents::cursor()`、放寬 `BrowserView::captured` 至所有按鍵、`pointer_left_window()`／移出 web view 轉發 `pointer_left()`、`window.rs` 透過 `about_to_wait` 驅動互動模式 `ASK` timeout、`headless.rs` 同步 `display.hit_test_regions()` 並消費彙整後的 `InputEventAck` 與 `IdleFrameReady` | `crates/shell/tests/it/site_per_process.rs`（6 組真實多行程與雙模式整合測試：`oopif_input_fast_path_*`、`oopif_input_ask_*`、`oopif_input_mouse_leave_*`、`oopif_input_pointer_capture_*`、`oopif_browser_view_cursor_manager_*`、`oopif_automation_pipe_click_inside_oopif_multi_process`） |

## 做過的檢查

### 步驟 1（2026-12-01）
- `cargo fmt --check`：通過。
- `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告）。
- `cargo test --workspace`：全 workspace 通過（0 failed；含 `paint` 317 項、`protocol` 44 項、`compositor` 180 項、`viz` 120 項、`browser` 與 `shell` 801 項整合測試）。
- `python scripts/test.py mutate rfcs/0146-oopif-hit-test-and-input/mutants-stage1.toml`：19 / 19 全部捕獲（19 caught），`target/mutate/originals/` 已確認還原清理。
- `python scripts/sanity.py`（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：7 項全數通過（489 docs OK，零新增 `PROTOCOL_ALLOWED` 例外）。

### 步驟 2（2026-12-01）
- `cargo fmt --check`：通過（無 CRLF）。
- `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告）。
- `cargo test --workspace`（及 `cargo test -p shell --test it -- --test-threads=8`）：全 workspace 通過（0 failed；含 `dom_api` 205 項整合測試、`browser` 92 項單元測試與整合測試、`shell` 107 項單元測試 + 810 項整合測試）。
- `python scripts/test.py mutate --keep-going rfcs/0146-oopif-hit-test-and-input/mutants-stage2.toml`：18 / 18 全部捕獲（18 caught；並透過突變測試移除 `dom_api/src/input.rs` 一處冗餘分支且補上 `border-radius` + `padding` `InnerClip` 邊界測試），`target/mutate/originals/` 已確認還原清理。
- `python scripts/sanity.py`（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：7 項全數通過（489 docs OK）。

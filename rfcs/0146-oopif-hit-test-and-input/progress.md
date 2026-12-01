# RFC 0146 的進度：OOPIF 跨行程 Hit Test 與指標／捲動分派

- 開始日期：2026-12-01
- 狀態：進行中（Windows 11 x86-64）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. Hit Test 資料管線與 Viz 聚合底座（`paint`、`protocol::viz`、`compositor`、`browser` IO thread `SinkAuth`、`viz`） | 完成 | 2026-12-01 |
| 2. Browser `InputRouter`、非同步 `ASK`、Capture／`MouseLeave`／`CursorManager` 與多 Sink Ack（`protocol`、`dom_api`、`renderer`、`browser`、`shell`） | 未開始 | — |
| 3. 跨行程滾輪分派、Scroll Bubbling、端對端矩陣與文件收尾 | 未開始 | — |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| `paint` | 遠端 `<iframe>` 記錄 `hittable`（尊重 `pointer-events: none` 與外層本地 `<iframe>`）、保留 `opacity: 0`，並確認 `<iframe style="border-radius">` 不需 `overflow: hidden` 即具 `InnerClip` | `crates/paint/tests/it/layerize.rs`（`remote_frame_hittable_and_opacity_zero`、`remote_frame_irregular_clips_set_ask_and_clean_rotation_stays_fast`） |
| `paint` | `remote_frame_hit_test_ask` 對圓角／`clip-path`／相對旋轉裁切、上層重疊可命中元素（含透明無背景 `<div>`）與不同 compositor mover（`position: fixed`／重疊 scroller）標記 `ASK`；乾淨旋轉、下層元素、`pointer-events: none` 遮罩與不重疊 scroller 維持快路徑 | `crates/paint/tests/it/layerize.rs`（`remote_frame_irregular_clips_set_ask_and_clean_rotation_stays_fast`、`remote_frame_overlay_and_mover_rules_for_ask`） |
| `protocol::viz` 與 `browser` | `HitTestRegionList`（`Box` 封裝於 `CompositorFrame::hit_test`）、`MAX_HIT_TEST_REGIONS` 上限、有限值／非負尺寸／未知 flag 檢查，與 Browser IO thread `SinkAuth` 以 `EmbedToken` 驗證 `hit_test_surfaces()`（含 `revoked` in-flight 寬容與清理） | `crates/protocol/src/viz.rs`（`hit_test_regions_validation_and_surfaces`）、`crates/browser/src/render_process_host.rs`（`sink_auth_validates_hit_test_region_surfaces_and_limits`） |
| `compositor` | `LayerTreeHostImpl::build_hit_test_data` 直接由 `LayerTreeImpl` + 即時捲動／clip 建構物理像素 `HitTestRegionList`：無可命中 surface 時略過（`None`）、保留 `opacity: 0`、濾除 `pointer-events: none` 與奇異矩陣、前至後排序、左上裁切保留子原點 | `crates/compositor/src/layer_tree_host_impl.rs`（`hit_test_data_omitted_without_hittable_surfaces_and_includes_opacity_zero`、`hit_test_data_tracks_live_scroll_top_left_clip_and_transform`） |
| `viz` | `HitTestAggregator` 依 `FrameSinkHierarchy` + `EmbedToken` + fallback + 環路防護輸出前序 `AggregatedHitTestRegion`；`HitTestQuery` 支援 3 層視窗與 2 層 headless 同用 `tab_sink` 子樹查詢、2D 反投影、奇異矩陣安全跳過、`ASK` 中止與續查、`transform_point_to_target`；`Display::draw_and_swap` 僅於變更時推送快照並納入 `opacity: 0` 子 sink 追蹤 | `crates/viz/src/hit_test.rs`（4 項單元測試）、`crates/viz/src/display.rs`（`hit_test_observer_fires_only_on_change_and_tracks_opacity_zero_children`） |

## 做過的檢查

### 步驟 1（2026-12-01）
- `cargo fmt --check`：通過。
- `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告）。
- `cargo test --workspace`：全 workspace 通過（0 failed；含 `paint` 317 項、`protocol` 44 項、`compositor` 180 項、`viz` 120 項、`browser` 與 `shell` 801 項整合測試）。
- `python scripts/test.py mutate rfcs/0146-oopif-hit-test-and-input/mutants-stage1.toml`：19 / 19 全部捕獲（19 caught），`target/mutate/originals/` 已確認還原清理。
- `python scripts/sanity.py`（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：7 項全數通過（489 docs OK，零新增 `PROTOCOL_ALLOWED` 例外）。

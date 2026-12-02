# RFC 0151 的進度：Resize 視覺同步（`SurfaceRange`、4 幀 Deadline 與父端 `ParentLocalSurfaceIdAllocator`）

<!-- 排程（開始實作）時複製進 RFC 的資料夾。怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-02。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. `protocol::viz` + `viz` 核心底座：`SurfaceRange`、`ParentLocalSurfaceIdAllocator`、`CompositorFrameMetadata`（`activation_dependencies`／`deadline_in_frames`／`gutter_color`）與 `check()`／`SinkAuth` 驗權；`SurfaceManager` 每 sink 有界 `active`（上限 4）＋單一 `pending`（繼承剩餘 deadline）；`SurfaceDependencyTracker`（4 幀＋無 `BeginFrame` 喚醒＋提早解鎖）；`SurfaceAggregator`／`HitTestAggregator` 共用 `resolve_surface_range()` 與 `SurfaceId` 鍵值、`EmitGutterQuadsIfNecessary`；`on_frame_token` 對齊 activation 與 root pending 延後重繪 | 已完成 | 2026-12-02 |
| 2. `compositor` + `paint` + `shell` 頂層視窗同步與 `headless.rs`：`SurfaceLayer` 改用 `SurfaceRange` + `deadline_in_frames`、`LayerTreeHostImpl` 產出依賴與 `gutter_color`；`paint` 擷取 `canvas_background` 傳遞為 `gutter_color`；`BrowserView`／`WebContents` 頂層統一 allocator 與 `SurfaceRange`；`headless.rs` 真實 16.67 ms 逾時推進與 activated `drawn_token` | 已完成 | 2026-12-02 |
| 3. 父端 `ParentLocalSurfaceIdAllocator` + OOPIF 零閃動 + 驗收收尾：父 renderer 於 `PrePaint → Paint` 推進子 `LocalSurfaceId`、離屏節流免依賴、Browser 驗 token／單調性直轉不再回推 `SetRemoteFrameSurface`、DSF 父→子逐層下推、`speculative` 並存、簡化 `request_visual_state` 補波；雙模式像素測試與 headless／`--window` 情境驗收、mutation test、更新 `docs/limitations.md` 與 `docs/architecture.md` | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `protocol::viz`：`LocalSurfaceId::is_same_or_newer_than`、`SurfaceRange`（`new`／`single`／`is_valid`／`surface_ids`）、`ParentLocalSurfaceIdAllocator`（單調遞增、換 token 重置、`update_from_parent`）、`CompositorFrameMetadata`（`gutter_color`／`activation_dependencies`／`deadline_in_frames`）與 `CompositorFrame::check()` 上限／`InvalidSurfaceRange`／`InvalidActivationSync` 驗證 | `cargo test -p protocol` |
| `browser::SinkAuth`：Browser IO thread 核對 `activation_dependency_surfaces()` 與 `SurfaceRange` 雙端授權、未授權立即處罰並放行剛撤銷在途幀 | `cargo test -p browser --lib render_process_host::tests::sink_auth` |
| `viz` 多版本 `SurfaceManager`、4 幀 deadline 追蹤（含 3 層 cascade、連續拖曳剩餘 deadline 繼承、token 切換防在途舊 token 誤觸與提早解鎖）、`SurfaceAggregator`（`SurfaceId` 鍵值隔離資源與 render pass、非拉伸 `EmitGutterQuadsIfNecessary` 含深色主頁／半透明 OOPIF 不雙重疊色／純透明／縮小／變寬變矮／offscreen `surface_pass`）、`HitTestAggregator` 共用 `resolve_surface_range_excluding`、`Display` root pending resize 延後重繪、`VizCompositorThread` 零 `BeginFrame` client 自動 deadline 推進與 activation 才回報 `on_first_frame`／`on_frame_token` | `cargo test -p viz --lib` |
| 全 workspace 既有呼叫端適配與 windowless 情境回歸（`compositor` 過渡 `surface_range_for`、`browser`／`shell` 呼叫端） | `cargo test --workspace`、`python scripts/test.py scenarios` |
| `compositor`：`SurfaceLayer` 改用 `surface_range: SurfaceRange` + `deadline_in_frames: Option<u32>`，僅對實際繪出（含 offscreen render pass）且 `deadline > 0` 的 surface 收集 `activation_dependencies`（並 clamp 至 `MAX_ACTIVATION_DEADLINE_IN_FRAMES`）；`LayerTreeHost::set_gutter_color` 傳遞 `gutter_color` 並納入 `damage_of_commit` | `cargo test -p compositor` |
| `paint` + `renderer`：`PaintArtifact::canvas_background` 僅對根 document 擷取 CSS canvas 背景色（不被同行程子 iframe 覆寫、尊重 `contain`）；`renderer` 透過 `gutter_color_for`（主頁 source-over 疊白底、子頁保留原始 alpha）傳遞給 `LayerTreeHost::set_gutter_color` | `cargo test -p paint`、`cargo test -p renderer --lib`、`python scripts/test.py reftest frames` |
| `WebContents` + `BrowserView` + `BrowserWindow` + `headless.rs`：頂層統一使用 `ParentLocalSurfaceIdAllocator` 與 `WebContents::surface_range()`；`BrowserView` 僅於已嵌入 surface 推進序號（resize／DSF／側邊欄拖曳）時請求 4 幀同步（純 chrome 重繪與跨站切換零等待）；`BrowserWindow::resize` 先送新 root 幀再送 `DisplayMsg::Resize` 防 FIFO 競態；`headless.rs` 以真實 16.67 ms 推進 `tick_deadlines()` 並僅於 root activation 更新 `drawn_token` 與 `first_copy` | `cargo test -p browser --lib surface_range_tracks`、`cargo test -p shell --lib headless::tests::`、`cargo test -p shell --test it browser_view::` |

## 做過的檢查

### 第 1 步（2026-12-02，Windows 11 x86_64）

- **新增測試**：
  - `crates/protocol/src/viz.rs`：`parent_local_surface_id_allocator_is_monotonic_and_resets_on_token_change`、`surface_range_and_activation_sync_validation`。
  - `crates/browser/src/render_process_host.rs`：`sink_auth_validates_activation_dependencies_and_limits`。
  - `crates/viz/src/surface_aggregator.rs`：`multi_version_retention_cap_child_ahead_of_parent_and_token_switch_eviction`、`surface_range_exact_same_allocation_and_cross_allocation_resolution`、`activation_dependencies_cascade_deadline_inheritance_and_early_unblock`、`emit_gutter_quads_merged_offscreen_transparent_and_shrink`、`surface_id_keying_isolates_resources_and_passes_across_versions`。
  - `crates/viz/src/hit_test.rs`：`hit_test_resolves_same_allocation_surface_range_consistently`。
  - `crates/viz/src/display.rs`：`display_defers_stale_root_draw_during_pending_resize_until_activation_or_deadline`。
  - `crates/viz/src/thread.rs`：`viz_thread_ticks_deadlines_without_begin_frame_clients_and_notifies_on_activation`。
- **Mutation test（`rfcs/0151-resize-surface-sync/mutations-stage1.toml`，23/23 全數抓到，0 存活、0 編譯失敗，原檔確認已還原）**：
  - `protocol::viz`（5/5）：`SurfaceRange::is_valid` 略過順序檢查、`ParentLocalSurfaceIdAllocator::update_from_parent` 未取 max、`CompositorFrame::check` 漏檢 quad `SurfaceRange`／`deadline_in_frames` 上限／非 embedder `activation_dependencies` → 全由 `protocol` 單元測試抓到。
  - `browser::SinkAuth`（1/1）：`validate_message` 漏串 `activation_dependency_surfaces()` → 由 `sink_auth_validates_activation_dependencies_and_limits` 抓到。
  - `viz::surface_aggregator`（13/13）：`newest_local_surface_id` 忽略 pending、連續拖曳未繼承 `old.remaining_frames.min(deadline)`、換 token 未清舊 `active`、未依 `MAX_ACTIVE_SURFACES_PER_SINK` 淘汰、未以 `replaced_token` 保護導致在途舊 token 誤解鎖新 token 等待者、`tick_deadlines` 未遞減、`unregister_hierarchy`／`remove` 未提早解鎖、`SurfaceRange::single` 錯誤降級、同 allocation range 忽略 `end` 上限、右側 gutter 高度誤用 `quad_rect.height` 與下側重疊、快路徑略過獨立 `gutter_color`、`aggregated_id` 拿掉 `LocalSurfaceId` key → 全由 `surface_aggregator::tests::` 抓到。
  - `viz::hit_test`（1/1）：`HitTestAggregator` 略過 `resolve_surface_range_excluding` 改取最新 surface → 由 `hit_test::tests::` 抓到。
  - `viz::display`（1/1）：`Display::draw_and_swap` 未於 pending resize 期間延後繪製舊尺寸 root → 由 `display::tests::` 抓到。
  - `viz::thread`（2/2）：`VizCompositorThread` 未於 pending 時排程 `deadline_tick_at`、以及於原始 submit 而非 activation 時就呼叫 `on_frame_token` → 全由 `thread::tests::` 抓到。
- **找到並修正的問題**：
  1. 初次執行 mutation test 時（22/23），`viz: aggregated_id drops LocalSurfaceId from resource key` 存活：原因一是 `surface_id_keying_isolates_resources_and_passes_across_versions` 僅聚合了首幀（首幀 `self.resource_ids` 為空，碰撞在第二幀才會互相覆蓋），二是 `aggregated_id` 同幀內未先查 `out.used_ids`。已改為先查 `out.used_ids` 再查 `self.resource_ids` 並在測試中驗證兩幀聚合與跨幀 ID 穩定性，重跑後成功抓到（23/23）。
  2. `CompositorFrameMetadata` 擴充欄位後，`crates/shell/src/headless.rs` 中 `Event` 的 `#[expect(clippy::large_enum_variant)]` 不再觸發並被 `clippy -D warnings` 報為 unfulfilled expectation；已移除該過時 `#[expect]`。
- **跑過的檢查與測試數字**：
  - `cargo test -p protocol`：46 passed（31 unit + 15 integration），0 failed。
  - `cargo test -p viz --lib`：128 passed，0 failed。
  - `cargo test -p compositor`：182 passed，0 failed。
  - `cargo test -p browser --lib render_process_host::tests::sink_auth`：3 passed，0 failed。
  - `cargo test --workspace`：60 個測試套件、5768 passed、0 failed、2 ignored。
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告）。
  - `python scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過。
  - `python scripts/test.py scenarios`：107 runs、0 failed。
  - `python scripts/test.py scenarios --window`（真視窗 winit + wgpu 驗證）：80 runs、0 failed（1 skipped: `caret`）＋ `pipe --window` 通過；檢視 `target/automation-results/resize/narrow.png`、`resize/wide-again.png`、`card-corners/card-corners.png` 與 `oopif-focus-and-tab/oopif-typed.png`，縮放、圓角裁切與跨行程 OOPIF 嵌合畫面均正常。

### 第 2 步（2026-12-02，Windows 11 x86_64）

- **新增測試**：
  - `crates/compositor/src/layer_tree_host_impl.rs`：`surface_layer_collects_visible_activation_dependencies_and_gutter_color`。
  - `crates/paint/tests/it/artifact.rs`：`canvas_background_extracted_from_root_or_body_without_containment`。
  - `crates/paint/tests/it/child_frames.rs`：`child_frame_canvas_does_not_overwrite_outer_canvas_background`。
  - `crates/renderer/src/render_thread.rs`：`gutter_color_for_main_and_subframe_backgrounds`。
  - `crates/browser/src/web_contents.rs`：`surface_range_tracks_same_token_resize_and_cross_site_fallback`。
  - `crates/shell/src/headless.rs`：`apply_headless_activated_tracks_root_activation_and_skips_pending`。
  - `crates/shell/tests/it/browser_view.rs`：`top_level_resize_waits_for_tab_sync_and_fills_dark_gutter_on_deadline`（真實 GPU 端對端像素驗證：4 幀同步延後舊尺寸繪製、子幀到達同步呈現、卡住逾時第 4 幀強制激活並以深色 `gutter_color` 填充右／下 gutter 條、以及慢頁下網址列輸入 0 幀即時激活）。
- **Mutation test（`rfcs/0151-resize-surface-sync/mutations-stage2.toml`，14/14 全數抓到，0 存活、0 編譯失敗，原檔確認已還原）**：
  - `compositor`（4/4）：`ActivationSync::record` 未濾除 `deadline == 0`、未 clamp `MAX_ACTIVATION_DEADLINE_IN_FRAMES`、`draw_surface` 漏合併 offscreen pass 依賴、`draw_layers` 漏傳 `tree.gutter_color` → 全由 `compositor` 單元測試抓到。
  - `paint`（2/2）：同行程子 iframe 覆寫外層 `canvas_background`、未濾除全透明背景色 → 全由 `paint` 整合測試抓到。
  - `renderer`（3/3）：`gutter_color_for` 把 subframe 誤疊白底、未對半透明主頁疊白底、`update_lifecycle_and_layers` 漏呼叫 `host.set_gutter_color` → 分別由 `renderer --lib` 與 `browser_view` 深色 gutter 像素測試抓到。
  - `browser`（1/1）：`WebContents::surface_range` 丟棄 fallback `start` → 由 `web_contents` 單元測試抓到。
  - `shell::browser_view`（2/2）：`BrowserView` resize 永不設 deadline、或純 chrome 重繪誤設 deadline → 皆由 `top_level_resize_waits_for_tab_sync_and_fills_dark_gutter_on_deadline` 抓到。
  - `shell::headless`（2/2）：`apply_headless_activated` 對子 sink 激活誤改 root `drawn_token`、或未等 root 激活就提前排入 `first_copy` → 皆由 `headless::tests::` 抓到。
- **找到並修正的問題**：
  1. 初次執行 Stage 2 mutation test 時（13/14），`shell: apply_headless_activated fires first_copy without root activation` 存活（原測試在 root pending 時 `display.needs_draw()` 為假，未覆蓋外部標記 `needs_draw == true` 的路徑）；於測試補上 `display.set_needs_draw()` 與 `premature_copy` 斷言後成功抓到（14/14）。
  2. `crates/shell/src/browser_window.rs` 的 `BrowserWindow::resize` 原先先送 `DisplayMsg::Resize` 再呼叫 `self.view.resize`，多執行緒下 Viz 可能在收到新 root 幀前就以新尺寸重繪舊 root；已對調順序由 FIFO channel 因果保證 `Display::draw_and_swap` 必定看到匹配的 pending root 幀。
- **跑過的檢查與測試數字**：
  - `cargo test -p compositor`：183 passed，0 failed。
  - `cargo test -p paint`：311 passed，0 failed。
  - `cargo test -p renderer --lib`：151 passed，0 failed。
  - `cargo test -p shell --test it browser_view::`：55 passed，0 failed。
  - `cargo test --workspace`：60 個測試套件、5775 passed、0 failed、2 ignored。
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告）。
  - `python scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過。
  - `python scripts/test.py scenarios`：107 runs、0 failed。
  - `python scripts/test.py scenarios --window`（真視窗 winit + wgpu 驗證）：80 runs、0 failed（1 skipped: `caret`）＋ `pipe --window` 通過；檢視 `target/automation-results/resize/narrow.png`、`resize/wide-again.png`、`card-corners/card-corners.png`、`sidebar/sidebar.png`、`sidebar-collapse/sidebar-floating.png`、`resize-observer/padded.png` 與 `oopif-focus-and-tab/oopif-typed.png`，視窗縮放、側邊欄展開／收合、滿版背景圓角卡片與跨行程 OOPIF 畫面均無撕裂或殘邊。
  - `python scripts/test.py reftest frames`：18 checks（18 tests）、18 expected、0 unexpected。

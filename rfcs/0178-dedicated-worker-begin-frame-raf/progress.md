# RFC 0178 的進度：`DedicatedWorker` 的 `BeginFrame`（VSync）管線、`requestAnimationFrame` 與 VSync 對齊的 placeholder 提交

- 開始日期：2026-12-09
- 完成日期：2026-12-09
- 驗證平台：macOS（Apple Silicon）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`CompositorThread` `BeginFrame` 訂閱管線與 `DedicatedWorkerGlobalScope` `requestAnimationFrame`／`cancelAnimationFrame` | 已完成 | 2026-12-09 |
| 第 2 階段：Placeholder `OffscreenCanvas` 切換為 VSync-gated 提交 | 已完成 | 2026-12-09 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| Compositor `BeginFrame` 管線 | `CompositorThread`／`ProxyImpl` 獨立 `BeginFrameObservers`（per-`CompositorHandle` `Arc<AtomicSequenceNumber<u64>>` 不跨 renderer 共享）、不喚醒閒置主執行緒、`visible` 暫停與恢復、`in_flight` backpressure、雙模式 `wants_begin_frame`、lazy `BeginFrameSubscription`（`last_needs` 同步與 `Drop` 自動反註冊）與 `early_observers` 重放／`Shutdown` 清理 | `cargo test -p compositor -- begin_frame_`（4 項新測試全過） |
| `AnimationFrameProvider` 共用 | `ExecutionContext` 共用動畫幀佇列（零新增 `GcObject`）、`u32` handle（對齊 WebIDL `unsigned long`）、`DedicatedWorkerGlobalScope` 暴露 `requestAnimationFrame`／`cancelAnimationFrame`（`SharedWorkerGlobalScope` 不暴露）、負 timestamp clamp 至 `0.0`、同幀 timestamp／順序／取消／`ToUint32`／re-entrant／例外回報／microtask checkpoint | `cargo test -p dom_api --test it animation_frame::`（3 項全過，含 1 項新測試）、`cargo test -p dom_js --test it worker::dedicated_worker_animation_frames` |
| Worker `rAF` 端對端 | `DedicatedWorker`（classic 與 module）與巢狀 `DedicatedWorker` 端對端 `rAF`（主頁無 `rAF` 仍獨立推進）、`SharedWorker` 巢狀 `DedicatedWorker` 無 rendering opportunity（回傳正整數 handle 但不觸發 callback）、前景切換隱藏暫停與恢復、`terminate()` 後 `SetNeedsBeginFrame` 歸 `false` | `cargo test -p shell --test it workers::dedicated_worker_and_nested_worker_request_animation_frame`、`cargo test -p shell --test it workers::dedicated_worker_raf_pauses_when_hidden_and_stops_on_terminate` |
| Placeholder dirty 追蹤 | `Cx::has_dirty_offscreen_placeholders` 區分一般畫布、live dirty placeholder、已 flush 與 transfer detach 畫布，並在佇列全數 detached 時丟棄過期佇列 | `cargo test -p dom_js --test it canvas::has_dirty_offscreen_placeholders` |
| VSync-gated placeholder 提交 | 手動 `BeginFrameSource` 下連續 3 次繪圖 task 於 `BeginFrame` 前維持 `0,0,0,0` 且 `SetNeedsBeginFrame == true`；單一 `BeginFrame` 合併提交最終藍色；worker `rAF` 繪製於同幀 flush；`self.close()` 前最後一幀在 0 次 `BeginFrame` 下強制提交；既有 worker／shared worker transfer 回歸通過 | `cargo test -p shell --test it canvas::dedicated_worker_placeholder_flush_is_vsync_gated`、`cargo test -p shell --test it canvas::transfer_control_to_offscreen_worker_and_shared_worker_end_to_end` |
| 情境測試 | `offscreen-canvas` 情境頁新增 `#animate`（`Animate via worker rAF`）按鈕執行 2 幀 worker `rAF` 動畫（`240×100` `#6a1b9a` 紫底＋`200×40` `#00e5ff` 青色橫條），驗證 `expect-differs repainted #stage` 與 `animated.png` | `python3 scripts/test.py scenarios offscreen-canvas`（windowless 與 `--window` 真視窗皆通過並人工檢視截圖） |
| WPT | 移除 `WorkerGlobalScope_requestAnimationFrame.worker.js.ini` 與 `worker-request-animation-frame.html.ini`，相關目錄全數符合預期且零 regression | `python3 scripts/test.py wpt --processes 4 workers html/canvas/offscreen imagebitmap-renderingcontext html/webappapis/animation-frames html/webappapis/update-rendering` |

## 做過的檢查

全部於 **2026-12-09、macOS（Apple Silicon）**，依 `rust-toolchain.toml` 釘住之 toolchain 執行。本 RFC **零新增 `unsafe`、零新增 `GcObject` 型別**（不需觸發 `gc.yml`）、**零 `Cargo.toml`／`Cargo.lock` 變更**、**零 `protocol`/`browser`/`viz` 變更**。

- **建置、格式與靜態檢查**：
  - `cargo fmt --check`（不帶 `--all`）：第 1、2 階段皆通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：第 1 階段通過（1m58s，零警告）；第 2 階段通過（10.23s，零警告）。
  - `scripts/sanity.py` 全 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：全數通過（第 1 階段初跑 `boundary` 抓出 `begin_frame_observers.rs` 的 `static IDS` 會在 InProcess 模式跨 renderer 共享，已改為 per-`CompositorHandle` 的 `Arc<AtomicSequenceNumber<u64>>`）。
  - LF 檢查：所有新增與修改檔案皆為 LF（0 個 `\r`）。
- **實作過程中調整的細節（實作零 bug）**：
  - `crates/dom_api/tests/it/animation_frame.rs` 配合 `u32` handle 由 `Ret::F64` 改為 `Ret::U32`。
  - `crates/compositor/src/proxy_impl.rs` 測試調整 `SetNeeds(false)` 至 `set_visible(true)`（會設 `needs_redraw = true`）之前，並於 `set_visible(true)` 後補一次 `begin_frame_at` 清除 `needs_redraw` 再驗證 `Unregister`。
  - `crates/shell/tests/it/workers.rs` 測試的 `BrowserView::open_tab(url, background)` 改傳 `background = false` 讓新分頁在前景開啟以真正隱藏 Tab 0，並改以 `visibilitychange` 偵測隱藏→恢復後收到 2 幀再 `terminate()` 消除計數競態。
  - `crates/dom_js/src/worker.rs` 的 `has_dirty_placeholders` 改以 HRTB closure `dom.read(|cx| cx.has_dirty_offscreen_placeholders())` 避免 `FnOnce is not general enough`。
  - `crates/shell/tests/it/canvas.rs` 的 `dedicated_worker_placeholder_flush_is_vsync_gated_coalesced_and_flushed_on_close` 改以 `automation: true` 搭配 `WebDriverCommand::ExecuteScript` 與動態 `frame_sink_id()`（零 `sleep`）。
- **目標測試**：
  - 第 1 階段：`cargo test -p compositor -p dom_api -p dom_js -p renderer -p shell --no-fail-fast -- animation_frame begin_frame_observer begin_frame_subscription dedicated_worker_raf_pauses_when_hidden` → **14 / 14 通過**（34s）。
  - 第 2 階段：`cargo test -p dom_js -p shell --test it -- canvas::has_dirty_offscreen_placeholders canvas::dedicated_worker_placeholder_flush_is_vsync_gated canvas::transfer_control_to_offscreen_worker_and_shared_worker_end_to_end` → **3 / 3 通過**（`dom_js` 0.00s、`shell` 0.20s）。
- **Workspace 測試（`caffeinate -i cargo test --workspace --no-fail-fast`，63 個測試 binary；本 RFC 改動之 `compositor`、`dom`、`dom_api`、`dom_js`、`renderer`、`shell` 相關測試均通過）**：
  - 第 1 階段（3m31s）：**`6602 passed, 1 failed, 1 ignored`**（`ignored` 為 `bench::bench_calls`；`+8` 項新測試全過）。唯一失敗為既有不相關之 `shell` `webdriver::frames_of_another_site_are_worked_in`（`crates/shell/tests/it/webdriver.rs:849`，`400 element not interactable`；單獨複跑 2.43s 亦重現；測頁為靜態跨站 `iframe` + `<button>`，零 worker／`rAF`，曾記於 RFC 0154、0157、0162、0163、0166、0172）。該項於第 2 階段完整 workspace 測試中通過。
  - 第 2 階段（3m50s）：**`6603 passed, 2 failed, 1 ignored`**（總計 6606，`+2` 項新測試全過；`shell` 全數通過）。2 筆失敗皆落在未改動的 crate 且為先前已記錄之既有不相關不穩定測試：
    - `ipc` `inherited_pipe::children_started_at_once_each_have_their_own_ends_alone`（`crates/ipc/tests/it/inherited_pipe.rs:226`，`BrokenPipe`；曾記於 RFC 0162 `progress.md`；單獨複跑通過，0.01s）。
    - `style_resolver` `cascade::tests::merge_hot_from_promotes_reused_entries_and_skips_one_shots`（`crates/style_resolver/src/cascade.rs:3673`，`l2.partial_hits: 0 != 1`，64-set pointer-hash 2-way eviction flake；曾記於 RFC 0166 `progress.md`；單獨複跑通過，0.00s）。
- **情境測試與截圖確認**：
  - `python3 scripts/test.py scenarios offscreen-canvas`（windowless）：**通過（1 runs, 0 failed）**。已人工檢視 `target/scenario-results/offscreen-canvas/other/{repainted,animated}.png`，確認呈現 `240×100` `#6a1b9a` 紫色畫布、置中 `200×40` `#00e5ff` 青色橫條、3 顆按鈕並排及狀態列 `Worker animated 240x100 (2 rAF frames).`。
  - `python3 scripts/test.py scenarios --window offscreen-canvas`（真視窗，macOS `CADisplayLink` 16.666 ms + Apple M4 Metal Core Animation `2048×1536` `AutoVsync`，2026-12-09）：**通過（`1 runs, 0 failed`，3s）**。已人工檢視 `target/automation-results/offscreen-canvas/{initial,recolored,repainted,animated}.png`（`initial` 綠底白方塊 `160×80`、`recolored` 紅底 `160×80`、`repainted` 藍底黃矩形 `240×100`、`animated` `#6a1b9a` 紫底＋置中 `#00e5ff` 青色橫條 `240×100` 與狀態 `Worker animated 240x100 (2 rAF frames).`，3 顆按鈕並排、邊緣銳利）與 `machopo.log`（無警告／錯誤，renderer 以 `ExitStatus(0)` 正常結束）。
- **WPT（`--processes 4`，windowless 60 Hz `SoftwareVSyncSource`）**：
  - 第 1 階段移除 `tests/wpt/metadata/workers/WorkerGlobalScope_requestAnimationFrame.worker.js.ini` 與 `tests/wpt/metadata/workers/worker-request-animation-frame.html.ini` 後：`workers html/webappapis/animation-frames html/webappapis/update-rendering`（1m1s）→ **349 tests / 1889 checks（1860 expected［含 1 known intermittent `/workers/baseurl/alpha/xhr-in-moduleworker.html`］、29 skipped），0 unexpected**。
  - 第 2 階段擴大複驗 `workers html/canvas/offscreen imagebitmap-renderingcontext html/webappapis/animation-frames html/webappapis/update-rendering`（44s）→ **735 tests / 2772 checks（2037 subtests：2743 expected［含 1 known intermittent `/workers/baseurl/alpha/xhr-in-moduleworker.html`］、29 skipped），0 unexpected（0 unexpected passes）**。
- **Mutation test：合計 27 / 27 全數抓到（27 caught、0 missed、0 hung）**
  - 第 1 階段（18 / 18 caught，6m5s；初跑因 `cargo clean` 後冷編譯 `dom_js` baseline 超過 180s 中止，調高 `timeout = 600` 後全過）；第 2 階段（9 / 9 caught，6m40s，`timeout = 600`）。兩次跑完皆已確認原檔全數還原且 `target/mutate/` 清空；收尾時已刪除工作用 `mutate-stage1.toml` 與 `mutate-stage2.toml`。

| 階段 | Mutation | 檔案 | 結果 | 抓到的測試指令 |
| --- | --- | --- | --- | --- |
| 1 | `compositor begin_frame_observers dispatch skips in_flight guard` | `crates/compositor/src/begin_frame_observers.rs` | caught (2s) | `cargo test -q -p compositor -- begin_frame_observer_drives_vsync` |
| 1 | `compositor begin_frame_observers dispatch skips setting in_flight` | `crates/compositor/src/begin_frame_observers.rs` | caught (2s) | `cargo test -q -p compositor -- begin_frame_observer_drives_vsync` |
| 1 | `compositor begin_frame_observers done leaves in_flight true` | `crates/compositor/src/begin_frame_observers.rs` | caught (2s) | `cargo test -q -p compositor -- begin_frame_observer_drives_vsync` |
| 1 | `compositor begin_frame_observers done ignores needs_next` | `crates/compositor/src/begin_frame_observers.rs` | caught (2s) | `cargo test -q -p compositor -- begin_frame_observer_drives_vsync` |
| 1 | `compositor begin_frame_observers wants_begin_frame ignores wait_for_all` | `crates/compositor/src/begin_frame_observers.rs` | caught (2s) | `cargo test -q -p compositor -- begin_frame_observer_pauses_while_in_flight` |
| 1 | `compositor begin_frame_observers wants_begin_frame pauses in vsync mode` | `crates/compositor/src/begin_frame_observers.rs` | caught (2s) | `cargo test -q -p compositor -- begin_frame_observer_drives_vsync` |
| 1 | `compositor begin_frame_subscription skips lazy false guard` | `crates/compositor/src/begin_frame_observers.rs` | caught (2s) | `cargo test -q -p compositor -- begin_frame_subscription_is_lazy` |
| 1 | `compositor begin_frame_subscription skips finish_frame last_needs sync` | `crates/compositor/src/begin_frame_observers.rs` | caught (2s) | `cargo test -q -p compositor -- begin_frame_subscription_is_lazy` |
| 1 | `compositor begin_frame_subscription skips drop unregister` | `crates/compositor/src/begin_frame_observers.rs` | caught (2s) | `cargo test -q -p compositor -- begin_frame_subscription_is_lazy` |
| 1 | `compositor proxy_impl update_needs_begin_frame omits observers` | `crates/compositor/src/proxy_impl.rs` | caught (2s) | `cargo test -q -p compositor -- begin_frame_observer_drives_vsync` |
| 1 | `compositor proxy_impl begin_frame_at skips observer dispatch` | `crates/compositor/src/proxy_impl.rs` | caught (2s) | `cargo test -q -p compositor -- begin_frame_observer_drives_vsync` |
| 1 | `compositor proxy_main Initialize skips early_observers replay` | `crates/compositor/src/proxy_main.rs` | caught (13s) | `cargo test -q -p compositor -- begin_frame_observer_early_registration` |
| 1 | `dom_api animation_frame skips negative clamp` | `crates/dom_api/src/animation_frame.rs` | caught (26s) | `cargo test -q -p dom_api --test it animation_frame::` |
| 1 | `dom_api animation_frame worker_cancel_animation_frame is no-op` | `crates/dom_api/src/animation_frame.rs` | caught (9s) | `cargo test -q -p dom_js --test it worker::dedicated_worker_animation_frames` |
| 1 | `renderer worker_thread skips set_inherited_begin_frame` | `crates/renderer/src/worker_thread.rs` | caught (44s) | `cargo test -q -p shell --test it workers::dedicated_worker_and_nested_worker_request_animation_frame` |
| 1 | `renderer worker_thread skips finish_frame on BeginFrame` | `crates/renderer/src/worker_thread.rs` | caught (37s) | `cargo test -q -p shell --test it workers::dedicated_worker_and_nested_worker_request_animation_frame` |
| 1 | `renderer worker_thread skips set_needs sync in loop` | `crates/renderer/src/worker_thread.rs` | caught (37s) | `cargo test -q -p shell --test it workers::dedicated_worker_and_nested_worker_request_animation_frame` |
| 1 | `renderer render_thread skips set_begin_frame_registrar` | `crates/renderer/src/render_thread.rs` | caught (38s) | `cargo test -q -p shell --test it workers::dedicated_worker_and_nested_worker_request_animation_frame` |
| 2 | `dom has_dirty_offscreen_placeholders always returns false` | `crates/dom/src/canvas.rs` | caught (10s) | `cargo test -q -p dom_js --test it canvas::has_dirty_offscreen_placeholders` |
| 2 | `dom has_dirty_offscreen_placeholders drops live list` | `crates/dom/src/canvas.rs` | caught (35s) | `cargo test -q -p shell --test it canvas::dedicated_worker_placeholder_flush_is_vsync_gated` |
| 2 | `dom has_dirty_offscreen_placeholders ignores detached status` | `crates/dom/src/canvas.rs` | caught (11s) | `cargo test -q -p dom_js --test it canvas::has_dirty_offscreen_placeholders` |
| 2 | `dom_js worker has_dirty_placeholders returns false` | `crates/dom_js/src/worker.rs` | caught (89s) | `cargo test -q -p shell --test it canvas::dedicated_worker_placeholder_flush_is_vsync_gated` |
| 2 | `renderer worker_thread skips flush before closing` | `crates/renderer/src/worker_thread.rs` | caught (80s) | `cargo test -q -p shell --test it canvas::dedicated_worker_placeholder_flush_is_vsync_gated` |
| 2 | `renderer worker_thread flushes eagerly every task` | `crates/renderer/src/worker_thread.rs` | caught (27s) | `cargo test -q -p shell --test it canvas::dedicated_worker_placeholder_flush_is_vsync_gated` |
| 2 | `renderer worker_thread omits has_dirty_placeholders from set_needs` | `crates/renderer/src/worker_thread.rs` | caught (26s) | `cargo test -q -p shell --test it canvas::dedicated_worker_placeholder_flush_is_vsync_gated` |
| 2 | `renderer worker_thread skips flush on BeginFrame` | `crates/renderer/src/worker_thread.rs` | caught (26s) | `cargo test -q -p shell --test it canvas::dedicated_worker_placeholder_flush_is_vsync_gated` |
| 2 | `renderer worker_thread flushes before run_animation_frames on BeginFrame` | `crates/renderer/src/worker_thread.rs` | caught (26s) | `cargo test -q -p shell --test it canvas::dedicated_worker_placeholder_flush_is_vsync_gated` |

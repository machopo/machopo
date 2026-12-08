# RFC 0178 的進度：`DedicatedWorker` 的 `BeginFrame`（VSync）管線、`requestAnimationFrame` 與 VSync 對齊的 placeholder 提交

開始日期：2026-12-09

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`CompositorThread` `BeginFrame` 訂閱管線與 `DedicatedWorkerGlobalScope` `requestAnimationFrame`／`cancelAnimationFrame` | 已完成 | 2026-12-09 |
| 第 2 階段：Placeholder `OffscreenCanvas` 切換為 VSync-gated 提交 | 待辦 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `CompositorThread`／`ProxyImpl` 獨立 `BeginFrameObservers`（per-`CompositorHandle` `Arc<AtomicSequenceNumber<u64>>` 不跨 renderer 共享）、不喚醒閒置主執行緒、`visible` 暫停、`in_flight` backpressure、雙模式 `update_needs_begin_frame`、lazy `BeginFrameSubscription`（`last_needs` 同步與 `Drop` 自動反註冊）與 `early_observers` 重放 | `cargo test -p compositor -- begin_frame_`（4 項新測試全過） |
| `ExecutionContext` 共用動畫幀佇列（零新增 `GcObject`）、`u32` handle（對齊 WebIDL `unsigned long`）、`DedicatedWorkerGlobalScope` 暴露 `requestAnimationFrame`／`cancelAnimationFrame`（`SharedWorkerGlobalScope` 不暴露）、負 timestamp clamp 至 `0.0`、同幀 timestamp／順序／取消／`ToUint32`／re-entrant／例外回報／microtask checkpoint | `cargo test -p dom_api --test it animation_frame::`（3 項全過，含 1 項新測試）、`cargo test -p dom_js --test it worker::dedicated_worker_animation_frames` |
| `DedicatedWorker`（classic 與 module）與巢狀 `DedicatedWorker` 端對端 `rAF`（主頁無 `rAF` 仍獨立推進）、`SharedWorker` 巢狀 `DedicatedWorker` 無 rendering opportunity（回傳正整數 handle 但不觸發 callback）、前景切換隱藏暫停與恢復、`terminate()` 後 `SetNeedsBeginFrame` 歸 `false` | `cargo test -p shell --test it workers::dedicated_worker_and_nested_worker_request_animation_frame`、`cargo test -p shell --test it workers::dedicated_worker_raf_pauses_when_hidden_and_stops_on_terminate` |
| 既有 WPT 轉綠與零 regression（移除 `WorkerGlobalScope_requestAnimationFrame.worker.js.ini` 與 `worker-request-animation-frame.html.ini`） | `python3 scripts/test.py wpt --processes 4 workers html/webappapis/animation-frames html/webappapis/update-rendering` |
| Placeholder `OffscreenCanvas` VSync-gated 提交（`rAF` 後一次 raster、高頻繪圖合併、`self.close()` 最後一幀保留）與真視窗情境測試 | 第 2 階段補齊 |

## 做過的檢查

### 第 1 階段（2026-12-09，macOS Apple Silicon）

- **建置、格式與靜態檢查**：
  - `cargo fmt --check`（不帶 `--all`）：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（1m58s，零警告）。
  - `scripts/sanity.py` 全 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：全數通過（初跑 `boundary` 抓出 `begin_frame_observers.rs` 的 `static IDS` 會在 InProcess 模式跨 renderer 共享，已改為 per-`CompositorHandle` 的 `Arc<AtomicSequenceNumber<u64>>`）。
  - LF 檢查：所有 23 個新增／修改檔案皆為 LF（0 個 `\r`）。
- **實作過程中調整的測試細節（實作零 bug）**：
  - `crates/dom_api/tests/it/animation_frame.rs` 配合 `u32` handle 由 `Ret::F64` 改為 `Ret::U32`。
  - `crates/compositor/src/proxy_impl.rs` 測試調整 `SetNeeds(false)` 至 `set_visible(true)`（會設 `needs_redraw = true`）之前，並於 `set_visible(true)` 後補一次 `begin_frame_at` 清除 `needs_redraw` 再驗證 `Unregister`。
  - `crates/shell/tests/it/workers.rs` 測試的 `BrowserView::open_tab(url, background)` 改傳 `background = false` 讓新分頁在前景開啟以真正隱藏 Tab 0，並改以 `visibilitychange` 偵測隱藏→恢復後收到 2 幀再 `terminate()` 消除計數競態。
- **目標測試**：
  - `cargo test -p compositor -p dom_api -p dom_js -p renderer -p shell --no-fail-fast -- animation_frame begin_frame_observer begin_frame_subscription dedicated_worker_raf_pauses_when_hidden`：14 / 14 通過（34s；`compositor` 4、`dom_api` 3、`dom_js` 2、`shell` 5）。
- **Workspace 測試**：
  - `caffeinate -i cargo test --workspace --no-fail-fast`（63 個測試 binary，3m31s）：**`6602 passed, 1 failed, 1 ignored`**（`ignored` 為 `bench::bench_calls`；`+8` 項新測試全數通過）。
  - **已知既有不穩定測試（與本 RFC 無關）**：`shell` 的 `webdriver::frames_of_another_site_are_worked_in` 失敗（`crates/shell/tests/it/webdriver.rs:849` 回傳 `400 element not interactable: the element isn't in view`；單獨複跑 `2.43s` 亦重現同錯）。該測頁僅含靜態跨站 `iframe` 與 `<button>`，未使用任何 worker 或 `requestAnimationFrame`（lazy `BeginFrameSubscription` 完全未註冊），為先前已在 RFC 0154、0157、0162、0163、0166、0172 記錄之既有跨行程 `ElementClickPoint` 偶發早於父端 `SynchronizeChildVisualProperties` 送達非零 viewport 的時序競態。
- **WPT（`--processes 4`）**：
  - 移除 `tests/wpt/metadata/workers/WorkerGlobalScope_requestAnimationFrame.worker.js.ini` 與 `tests/wpt/metadata/workers/worker-request-animation-frame.html.ini`。
  - `python3 scripts/test.py wpt --processes 4 workers html/webappapis/animation-frames html/webappapis/update-rendering`（1m1s）：**349 tests / 1889 checks（1860 expected［含 1 known intermittent `/workers/baseurl/alpha/xhr-in-moduleworker.html`］、29 skipped），0 unexpected（0 unexpected passes）**。
- **Mutation test（`mutate-stage1.toml`）：18 / 18 全數抓到（18 caught、0 missed、0 hung，6m5s）**
  - 初跑因 `cargo clean` 後獨立 `target/mutate/` 冷編譯 `dom_js` baseline 超過 180s 中止（尚未改動任何實作檔），將 `timeout` 調為 `600` 秒後重跑一次 18/18 全數抓到；跑完已確認原檔全數還原且 `target/mutate/` 清空。

| Mutation | 檔案 | 結果 | 抓到的測試指令 |
| --- | --- | --- | --- |
| `compositor begin_frame_observers dispatch skips in_flight guard` | `crates/compositor/src/begin_frame_observers.rs` | caught (2s) | `cargo test -q -p compositor -- begin_frame_observer_drives_vsync` |
| `compositor begin_frame_observers dispatch skips setting in_flight` | `crates/compositor/src/begin_frame_observers.rs` | caught (2s) | `cargo test -q -p compositor -- begin_frame_observer_drives_vsync` |
| `compositor begin_frame_observers done leaves in_flight true` | `crates/compositor/src/begin_frame_observers.rs` | caught (2s) | `cargo test -q -p compositor -- begin_frame_observer_drives_vsync` |
| `compositor begin_frame_observers done ignores needs_next` | `crates/compositor/src/begin_frame_observers.rs` | caught (2s) | `cargo test -q -p compositor -- begin_frame_observer_drives_vsync` |
| `compositor begin_frame_observers wants_begin_frame ignores wait_for_all` | `crates/compositor/src/begin_frame_observers.rs` | caught (2s) | `cargo test -q -p compositor -- begin_frame_observer_pauses_while_in_flight` |
| `compositor begin_frame_observers wants_begin_frame pauses in vsync mode` | `crates/compositor/src/begin_frame_observers.rs` | caught (2s) | `cargo test -q -p compositor -- begin_frame_observer_drives_vsync` |
| `compositor begin_frame_subscription skips lazy false guard` | `crates/compositor/src/begin_frame_observers.rs` | caught (2s) | `cargo test -q -p compositor -- begin_frame_subscription_is_lazy` |
| `compositor begin_frame_subscription skips finish_frame last_needs sync` | `crates/compositor/src/begin_frame_observers.rs` | caught (2s) | `cargo test -q -p compositor -- begin_frame_subscription_is_lazy` |
| `compositor begin_frame_subscription skips drop unregister` | `crates/compositor/src/begin_frame_observers.rs` | caught (2s) | `cargo test -q -p compositor -- begin_frame_subscription_is_lazy` |
| `compositor proxy_impl update_needs_begin_frame omits observers` | `crates/compositor/src/proxy_impl.rs` | caught (2s) | `cargo test -q -p compositor -- begin_frame_observer_drives_vsync` |
| `compositor proxy_impl begin_frame_at skips observer dispatch` | `crates/compositor/src/proxy_impl.rs` | caught (2s) | `cargo test -q -p compositor -- begin_frame_observer_drives_vsync` |
| `compositor proxy_main Initialize skips early_observers replay` | `crates/compositor/src/proxy_main.rs` | caught (13s) | `cargo test -q -p compositor -- begin_frame_observer_early_registration` |
| `dom_api animation_frame skips negative clamp` | `crates/dom_api/src/animation_frame.rs` | caught (26s) | `cargo test -q -p dom_api --test it animation_frame::` |
| `dom_api animation_frame worker_cancel_animation_frame is no-op` | `crates/dom_api/src/animation_frame.rs` | caught (9s) | `cargo test -q -p dom_js --test it worker::dedicated_worker_animation_frames` |
| `renderer worker_thread skips set_inherited_begin_frame` | `crates/renderer/src/worker_thread.rs` | caught (44s) | `cargo test -q -p shell --test it workers::dedicated_worker_and_nested_worker_request_animation_frame` |
| `renderer worker_thread skips finish_frame on BeginFrame` | `crates/renderer/src/worker_thread.rs` | caught (37s) | `cargo test -q -p shell --test it workers::dedicated_worker_and_nested_worker_request_animation_frame` |
| `renderer worker_thread skips set_needs sync in loop` | `crates/renderer/src/worker_thread.rs` | caught (37s) | `cargo test -q -p shell --test it workers::dedicated_worker_and_nested_worker_request_animation_frame` |
| `renderer render_thread skips set_begin_frame_registrar` | `crates/renderer/src/render_thread.rs` | caught (38s) | `cargo test -q -p shell --test it workers::dedicated_worker_and_nested_worker_request_animation_frame` |

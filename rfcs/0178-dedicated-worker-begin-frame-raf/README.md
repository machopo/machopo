# RFC 0178：`DedicatedWorker` 的 `BeginFrame`（VSync）管線、`requestAnimationFrame` 與 VSync 對齊的 placeholder 提交

- 開始日期：2026-12-09
- 狀態：✅ 已完成：2026-12-09
- 細節：無
- 進度：`progress.md`

## 摘要

將 renderer 共用 `CompositorThread` 接收的 Viz `BeginFrame`（VSync）訊號延伸至同行程的 `DedicatedWorker`（含巢狀 `DedicatedWorker`），在 `DedicatedWorkerGlobalScope` 實作 HTML `AnimationFrameProvider`（`requestAnimationFrame`／`cancelAnimationFrame`，僅對 JS 暴露），並將 [RFC 0175](../0175-offscreen-canvas/README.md) 的 placeholder `OffscreenCanvas` 提交由「每個 dirty task 尾端立即 CPU raster」改為「對齊 `BeginFrame` 一次 raster 並提交」（`self.close()` 前保留最後一幀強制 flush）。全程維持純 safe Rust（零新增 `unsafe`）、零新增 `GcObject` 型別、不修改 `Cargo.toml`／`Cargo.lock`、不擴充 `dom_wasm` WIT，且不碰觸 `protocol`、`browser`、`viz` 與 [RFC 0176](../0176-formdata-and-form-submission/README.md) 的表單／網路熱點。

## 動機

[RFC 0175](../0175-offscreen-canvas/README.md) 完成 `OffscreenCanvas`、`ImageBitmap` 與 `HTMLCanvasElement.transferControlToOffscreen()` 後，machopo 的 `DedicatedWorker` 仍缺少 VSync／rendering opportunity 管線（[RFC 0175](../0175-offscreen-canvas/README.md) 決定 `9A`）：

1. **`DedicatedWorker` 缺少 `requestAnimationFrame`／`cancelAnimationFrame`**：
   - 使用 `transferControlToOffscreen()` 的真實網頁與遊戲／圖表引擎，幾乎都以 worker 內的 `requestAnimationFrame()` 驅動 60/120 Hz 動畫迴圈。
   - 既有已納管 WPT 中，`tests/wpt/metadata/workers/WorkerGlobalScope_requestAnimationFrame.worker.js.ini`（原 `FAIL`）與 `tests/wpt/metadata/workers/worker-request-animation-frame.html.ini`（原 `ERROR`／`TIMEOUT`）均直接受阻於此（兩份 `.ini` 已隨本 RFC 完成移除）。
2. **Placeholder `OffscreenCanvas` 原於每個 dirty task 尾端重複 CPU raster**：
   - 先前實作於 [crates/renderer/src/worker_thread.rs](../../crates/renderer/src/worker_thread.rs) 每次 task 結束立刻呼叫 `engine.flush_dirty_placeholders()`。雖然主執行緒端已用 `AtomicBool` 合併喚醒並對齊 `BeginMainFrame` 合成，但若 worker 在兩次 VSync 之間透過高頻 `setTimeout(0)` 或連續 `onmessage` 多次繪圖，會在 worker 執行緒重複執行多次同步 CPU raster，浪費 CPU 且不符合 HTML §8.1.7.3 DedicatedWorker event loop「update the rendering」語意。
3. **既有架構已高度就緒**：
   - `RenderThread` 一律使用 threaded compositor（`LayerTreeHost::new_threaded`，共用 [crates/compositor/src/proxy_main.rs](../../crates/compositor/src/proxy_main.rs) 的單一 `CompositorThread`），每個 `LocalFrameToken` 各有一個 [crates/compositor/src/proxy_impl.rs](../../crates/compositor/src/proxy_impl.rs)（`ProxyImpl`），已維護 `visible` 狀態與 `SetNeedsBeginFrame` 切換。
   - `Workers`（[crates/renderer/src/worker_thread.rs](../../crates/renderer/src/worker_thread.rs)）已維護 `loader_roots: HashMap<u64, LocalFrameToken>`（含 `window.open()` 初始 loader），可直接將每個由頁面建立的 `DedicatedWorker`（及其巢狀子 worker）對應到所屬 `LocalFrameToken`。
   - `dom::AnimationFrame`、[crates/dom_api/src/animation_frame.rs](../../crates/dom_api/src/animation_frame.rs) 與 [crates/dom_js/src/listeners.rs](../../crates/dom_js/src/listeners.rs) 的 `call_animation_frame` 已完整支援 `Window` 的 `requestAnimationFrame`／`cancelAnimationFrame` 與 `TimeClamper` coarsening。

**目標**：

- 建立 `CompositorThread`／`ProxyImpl` 到 `DedicatedWorker`（含同 `LocalRoot` 的巢狀 `DedicatedWorker`）的按需 `BeginFrame` 訂閱管線，具備 `visible` 暫停、per-worker `in_flight` backpressure、分頁／worker 銷毀自動清理，且不影響 `headless` 虛擬時間與真視窗 `CADisplayLink` 省電行為。
- 在 `DedicatedWorkerGlobalScope`（僅 JS，`SharedWorkerGlobalScope` 不暴露）實作符合 HTML 規範的 `requestAnimationFrame(callback)` 與 `cancelAnimationFrame(handle)`，對齊 `performance.timeOrigin`、`TimeClamper` coarsening、單幀內相同 timestamp、嚴格遞增（真實 VSync 下）、re-entrant 排程延至下一幀、callback 例外回報與逐筆 microtask checkpoint。
- 將 `DedicatedWorker` 的 placeholder `OffscreenCanvas` flush 改為對齊 `BeginFrame` 執行（於同一幀 `rAF` callbacks 之後一次 raster 並提交；`self.close()` 前保留最後一幀強制 flush；無 compositor 訂閱的 worker 保留 per-task fallback）。
- 讓既有的 `WorkerGlobalScope_requestAnimationFrame.worker.js` 與 `worker-request-animation-frame.html` 轉綠並移除對應 `.ini`。
- 維持零新增 `unsafe`、零新增 `GcObject` 型別、不修改 `Cargo.toml`／`Cargo.lock`、不擴充 `dom_wasm` WIT。

**不在範圍內**：

- **Worker 直連 Viz 的獨立 `OffscreenCanvasFrameSink`（`SurfaceId`）**：本 RFC 僅將 `BeginFrame` 繞過主執行緒送達 worker；placeholder 畫布的合成顯示仍經既有 `PlaceholderSink`／`FrameView` `TextureLayer` 提交（主執行緒跑重 JS 時 worker 端 `rAF` 與離屏 raster 仍可持續推進，但螢幕呈現仍須待主執行緒 `BeginMainFrame` 合成）。直連 Viz 獨立 `FrameSink` 與跨行程 placeholder transfer 留待後續獨立 RFC。
- **`Window.requestAnimationFrame` 跨行程 `BeginFrame` 時鐘原點改寫**：維持現行 `Instant::now()` 換算規則（見 `docs/limitations.md` 的 `Performance` 條目）。
- **`SharedWorkerGlobalScope` 暴露 `requestAnimationFrame`**：依 HTML 規範，`AnimationFrameProvider` 僅 include 於 `Window` 與 `DedicatedWorkerGlobalScope`，不包含 `SharedWorkerGlobalScope`；而在 `SharedWorker` 內建立的巢狀 `DedicatedWorker` 因無 owner `Window`（無 rendering opportunity），呼叫 `requestAnimationFrame()` 回傳合法 handle 但不執行 callback。
- **`dom_wasm` WIT 擴充**：僅對 JS 暴露。

**已更新的 `docs/limitations.md` 限制**：

- 「Bindings 和 DOM API」→ `OffscreenCanvas` 條目：已移除 worker 缺乏 `BeginFrame`／`requestAnimationFrame` 與每個 dirty task 尾端重複 raster 的敘述，改記 VSync 對齊的 placeholder raster、`self.close()` 強制 flush、無 compositor 訂閱 worker 的 fallback，並保留尚無直連 Viz 獨立 `FrameSink` 與跨行程 transfer 觸發 `messageerror`。
- 「Bindings 和 DOM API」→ `Performance` 條目：補充 `DedicatedWorkerGlobalScope.requestAnimationFrame` 採 `CompositorThread` 收到 `BeginFrame` 時擷取之單一 `Instant::now()`（經 `TimeClamper` 粗化並 clamp 非負）。
- 「Bindings 和 DOM API」→ dedicated worker 與 shared worker 條目：補充 `DedicatedWorkerGlobalScope` 支援 `requestAnimationFrame`／`cancelAnimationFrame`（僅 JS，`SharedWorkerGlobalScope` 不暴露；`SharedWorker` 內巢狀 dedicated worker 無 rendering opportunity 不觸發 callback）。

## 設計概要

對網頁作者而言，在 `DedicatedWorker`（包含 `Window` → `Worker` → `Worker` 的巢狀 worker）中可直接以 `requestAnimationFrame` 驅動 `OffscreenCanvas` 動畫：

```js
// worker.js
let off, ctx, handle;
let x = 0;

function tick(now) {
  ctx.clearRect(0, 0, off.width, off.height);
  ctx.fillStyle = "#1565c0";
  ctx.fillRect(x, 10, 40, 40);
  x = (x + 2) % off.width;
  handle = requestAnimationFrame(tick);
}

self.onmessage = e => {
  if (e.data.canvas) {
    off = e.data.canvas;
    ctx = off.getContext("2d");
    handle = requestAnimationFrame(tick);
  } else if (e.data === "stop") {
    cancelAnimationFrame(handle);
  }
};
```

- `now` 是相對於該 worker 自身 `performance.timeOrigin`、並依 `crossOriginIsolated` 經過 `TimeClamper` 粗化（5 µs／100 µs）且 clamp 非負的 `DOMHighResTimeStamp`，滿足 `0 <= now <= performance.now()`。
- 同一幀內註冊的多個 callback 依註冊順序收到完全相同的 `now`，每個 callback 之後執行一次 microtask checkpoint；在 callback 內呼叫 `requestAnimationFrame()` 會排到下一幀；以 `cancelAnimationFrame(handle)` 取消同幀尚未執行的 callback 會立即略過。
- 當所屬分頁隱藏（`visibilityState === "hidden"`）時，`ProxyImpl` 停止向 Viz 請求 `BeginFrame`，worker 的 `requestAnimationFrame` 與 placeholder raster 自動暫停，恢復顯示後接續。
- 若 worker 在非 `rAF` 的 task（例如連續 `setTimeout(0)` 或多則 `onmessage`）中多次繪製 placeholder `OffscreenCanvas`，2D 繪圖指令會累積到下一個 `BeginFrame` 才一次 CPU raster 並提交；若呼叫 `self.close()`，結束前會強制 flush 最後一幀。
- `SharedWorkerGlobalScope` 沒有 `requestAnimationFrame`／`cancelAnimationFrame`；在 `SharedWorker` 內建立的巢狀 `DedicatedWorker` 雖有這兩個方法，但因沒有 owner `Window`（無 rendering opportunity），callback 不會被呼叫。

## 詳細設計

### 1. `CompositorThread`／`ProxyImpl` 的 `BeginFrame` 訂閱管線（決定 `1A`、`3A`）

- **檔案**：[crates/compositor/src/begin_frame_observers.rs](../../crates/compositor/src/begin_frame_observers.rs)、[crates/compositor/src/proxy_main.rs](../../crates/compositor/src/proxy_main.rs)、[crates/compositor/src/proxy_impl.rs](../../crates/compositor/src/proxy_impl.rs)、[crates/compositor/src/lib.rs](../../crates/compositor/src/lib.rs)。
- `CompositorHandle::begin_frame_registrar()` 回傳可跨執行緒克隆的輕量 `BeginFrameRegistrar`，封裝 `crossbeam_channel::Sender<CompositorTask>` 與**每個 `CompositorHandle` 各自擁有的 `Arc<base::AtomicSequenceNumber<u64>>`**（供 `Workers` 持有並傳入子 `Workers`）。
  - 踩坑紀錄：初版在模組內使用 `static IDS` 分配 `ObserverId`，被 `sanity.py boundary` 抓出會在 InProcess 模式跨 renderer 共享全域狀態，隨即改為由 `CompositorHandle` 持有並傳入 `BeginFrameRegistrar::new`。
- 每個具 `LocalFrameToken` 的 `DedicatedWorker` 透過 `BeginFrameRegistrar` 建立一個 lazy 的 `BeginFrameSubscription`（`Drop` 時若曾註冊則自動送出 `Unregister`；日後若將後端改接獨立 Viz `CompositorFrameSink`，worker 端事件迴圈與 DOM 層不需改動）：
  - `CompositorTask::Observer(LocalFrameToken, ObserverOp)` 統一承載四種操作：
    - `ObserverOp::Register { id, notify, needs }`：`notify: BeginFrameNotify`（`Box<dyn Fn(BeginFrameArgs, Instant) + Send + 'static>`），採惰性註冊——直到首次 `set_needs(true)` 才送出，避免不使用 `rAF`／placeholder 的 worker 產生任何 compositor 訊息。
    - `ObserverOp::SetNeeds { id, needs }`：僅於布林值相較 `last_needs` 改變時發送，避免熱路徑重複送 channel 訊息。
    - `ObserverOp::Done { id, needs_next }`：由 `BeginFrameSubscription::finish_frame(needs_next)` 在 worker 跑完該幀 `rAF` 與 placeholder flush 後送出，將 `in_flight` 重設為 `false`、原子更新 `needs = needs_next`，並同步本地 `last_needs = needs_next`。
    - `ObserverOp::Unregister { id }`：移除 observer 並重算 `update_needs_begin_frame()`；若 `local_root` 已被 `Shutdown` 移除（或列入 `retired`）則安全忽略。
- `ProxyImpl` 端將 observer 追蹤抽成獨立的 `BeginFrameObservers` 結構（以 `Vec` 依註冊順序保存 `{ id, notify, needs, in_flight }`，零 hash 成本且派送順序確定）：
  - `begin_frame_at(args, now)`：於同一個 `BeginFrame` 擷取一次 `now`（`Instant::now()`），對每個 `needs && !in_flight` 的 entry 設 `in_flight = true` 並呼叫 `(entry.notify)(args, now)`（callback 僅非阻塞地 `post_task` 投遞 `WorkerTask::BeginFrame { frame_time }` 至 `WorkerScheduler`）。
  - 主執行緒路徑不變：若 `!wants_main_frame`，`ProxyImpl` 直接呼叫 `draw_or_answer()` 回覆 `DidNotProduceFrame`，不觸發空的 `BeginMainFrame`。
  - `wants_begin_frame(wait_for_all)` 與 `update_needs_begin_frame()`（決定 `3A`）：
    - `wait_for_all_pipeline_stages_before_draw == false`（真視窗／`windowless` WPT，由真實或 60 Hz 軟體 `VSyncSource` 節拍驅動）：任一 entry `needs == true` 即維持 `SetNeedsBeginFrame(true)`，避免連續動畫每幀反覆開關 `CADisplayLink`。
    - `wait_for_all_pipeline_stages_before_draw == true`（`headless` 0 ms back-to-back 虛擬幀）：僅當任一 entry `needs && !in_flight` 時要求 `BeginFrame`，派發後立即暫停直到 `ObserverOp::Done` 回報，避免在 worker 尚未執行前爆掉 `MAX_REFTEST_WAIT_FRAMES`，且不阻塞 `begin_frame_pending`（無 `Atomics.wait` 死鎖風險）。
  - `set_visible(false)` 時既有 `self.visible && ...` 條件自動停止向 Viz 請求 `BeginFrame`；恢復 `set_visible(true)` 時若仍有 observer `needs == true` 會自動重新請求。
  - 早期訊息：`CompositorRunner` 以 `early_observers` 暫存早於 `CompositorTask::Initialize` 抵達的 `ObserverOp`，於 `Initialize` 時依序重放，於 `Shutdown` 時一併清理（已 `retired` 的 token 直接丟棄）。

### 2. `dom`、`dom_api` 與 `dom_js` 的 `AnimationFrameProvider` 共用（決定 `4A`）

- **檔案**：[crates/dom/src/execution_context.rs](../../crates/dom/src/execution_context.rs)、[crates/dom/src/window.rs](../../crates/dom/src/window.rs)、[crates/dom_api/src/animation_frame.rs](../../crates/dom_api/src/animation_frame.rs)、[crates/dom_api/src/interfaces.rs](../../crates/dom_api/src/interfaces.rs)、[crates/dom_api/src/engine.rs](../../crates/dom_api/src/engine.rs)、[crates/dom_api/src/typed.rs](../../crates/dom_api/src/typed.rs)、[crates/dom_js/src/engine.rs](../../crates/dom_js/src/engine.rs)、[crates/dom_js/src/listeners.rs](../../crates/dom_js/src/listeners.rs)、[crates/dom_js/src/window.rs](../../crates/dom_js/src/window.rs)、[crates/dom_js/src/worker.rs](../../crates/dom_js/src/worker.rs)。
- 將 `animation_frames: Member<HeapVector<AnimationFrame>>` 與 `last_animation_frame: Cell<u32>`（`1` 起跳 `checked_add`，對齊 WebIDL `unsigned long` 與旁鄰 `requestIdleCallback`）從 `Window` 移至 `ExecutionContext`（零新增 `GcObject` 型別），`add_animation_frame`／`take_animation_frame`／`animation_frame_handles`／`has_animation_frames` 皆改收 `ExecutionContext` 與 `u32`。
- 在 [crates/dom_api/src/interfaces.rs](../../crates/dom_api/src/interfaces.rs) 同步將 `Window` 的 handle 改為 `u32`，並於 `DedicatedWorkerGlobalScope` 區塊加入：
  - `method requestAnimationFrame(callback: FrameRequestCallback) -> u32`
  - `method cancelAnimationFrame(handle: u32)`
  - `SharedWorkerGlobalScope` 維持不宣告；`dom_wasm` WIT 不受影響（`requestAnimationFrame` 未暴露於 WIT）。
- `dom_api::run_animation_frame_callbacks` 與 `ScriptHost::call_animation_frame` 泛化為接受 `dom::GlobalRoot`，逐筆取出 `u32` handle、以 `time_clamper::coarsen_in(cx, context, now.max(0.0)).max(0.0)` 計算非負粗化時間（防止跨執行緒排程微幅早於 `time_origin` 或 jitter 造成負值）、呼叫 `host.call_animation_frame`（例外於該 realm 回報）、再執行 `host.perform_microtask_checkpoint()`。
- `WorkerEngine`（[crates/dom_api/src/engine.rs](../../crates/dom_api/src/engine.rs)）新增（因 `V8WorkerEngine::state()` 需可變借用，查詢方法皆取 `&mut self`）：
  - `fn has_animation_frames(&mut self) -> bool { false }`
  - `fn has_dirty_placeholders(&mut self) -> bool { false }`
  - `fn run_animation_frames(&mut self, _frame_time: Instant) {}`
  - 皆於 `V8WorkerEngine`（[crates/dom_js/src/worker.rs](../../crates/dom_js/src/worker.rs)）實作。
- `Cx::has_dirty_offscreen_placeholders(&self) -> bool`（[crates/dom/src/canvas.rs](../../crates/dom/src/canvas.rs)）檢查 `dirty_placeholders` 佇列中是否存在 `placeholder_dirty && has_placeholder && mode != OffscreenCanvasMode::Detached` 的畫布；若佇列內所有項目均已被 transfer detach，則順手丟棄過期佇列避免後續重複掃描。

### 3. `WorkerThread` 事件迴圈與 placeholder 提交（決定 `2A`）

- **檔案**：[crates/renderer/src/worker_thread.rs](../../crates/renderer/src/worker_thread.rs)、[crates/renderer/src/render_thread.rs](../../crates/renderer/src/render_thread.rs)、[crates/dom/src/canvas.rs](../../crates/dom/src/canvas.rs)。
- `Workers` 追蹤：
  - 主執行緒上：`RenderThread` 於 `CompositorHandle::spawn` 成功時將 `BeginFrameRegistrar` 安裝至 `Workers`，並以 `loader_roots` 查詢 `owner_loader` → `Option<LocalFrameToken>`（`worker_only` 行程或無 compositor 的純單元測試為 `None`）。
  - 巢狀 `DedicatedWorker`：從父 `WorkerThread` 透過 `inherited_local_root` 與 `BeginFrameRegistrar` 直接繼承。
  - `SharedWorker`（及其巢狀 `DedicatedWorker`）：`local_root = None`，不建立 `BeginFrameSubscription`。
- `WorkerTask::BeginFrame { frame_time: Instant }` 排入 `WorkerQueue::Internal`（不餓死 `Control` 佇列的 `Stop`）。
- `run_worker_loop()` 流程（主執行緒 `RenderThread::after_task` 的 `flush_dirty_placeholders()` 維持不變）：
  - 若 `closing.get()` 為 `true`：先呼叫 `engine.flush_dirty_placeholders()` 保留最後一幀，再 `tasks.close()` 並跳出迴圈（HTML「close a worker」）。
  - 一般 task（及初始腳本）結束後：
    - 若持有 `BeginFrameSubscription`：不立即 flush placeholder，改呼叫 `sub.set_needs(engine.has_animation_frames() || engine.has_dirty_placeholders())`（lazy 註冊且值未變不重複發送）。
    - 若無 `BeginFrameSubscription`（例如無 local root 的純單元測試）：維持立即呼叫 `engine.flush_dirty_placeholders()` 作為 fallback，避免更新滯留。
  - 收到 `WorkerTask::BeginFrame { frame_time }`：
    1. 呼叫 `engine.run_animation_frames(frame_time)`（每筆 callback 後執行 microtask checkpoint；若 `rAF` 期間呼叫 `self.close()` 則結束後於迴圈頂端退出）。
    2. 若 `!shared.stopping()`，呼叫 `engine.flush_dirty_placeholders()`（將 `rAF` 之前與 `rAF` 期間累積的 dirty placeholder 一次 CPU raster 並寫入共享 `PlaceholderState`，以既有的 `AtomicBool` 合併喚醒主執行緒）。
    3. 若 `!closing.get() && !shared.stopping()`，呼叫 `sub.finish_frame(engine.has_animation_frames())`（因 `flush_dirty_placeholders()` 為純 Rust、不會重入 JS，此時 `has_dirty_placeholders()` 必為 `false`，避免等價突變的死分支）。
  - 清理順序：迴圈結束後先 drop `begin_frame_sub`（立即向 `ProxyImpl` 送 `Unregister`），再呼叫 `workers.terminate_all()`。
- 邊角保護：
  - Worker 在 `rAF` 排程後、尚未收到 `BeginFrame` 前呼叫 `cancelAnimationFrame()` 且無 dirty placeholder → `set_needs(false)` 立即通知 `ProxyImpl`，不浪費空幀。
  - Worker 收到 `terminate()` → `shared.stopping()` 立即中止迴圈，`Drop` 自動送 `ObserverOp::Unregister`，`ProxyImpl` 釋放 observer 並停止無謂的 `BeginFrame`。
  - Worker 畫完 placeholder 後將其 `postMessage` transfer 走 → `has_dirty_offscreen_placeholders()` 忽略 `Detached` 並丟棄過期佇列，不觸發空 `BeginFrame`。

### 測試

完整驗收項目、測試指令、WPT、情境測試與突變測試結果見 [`progress.md`](progress.md)。涵蓋層級包括：

- **`compositor` 單元測試**（[crates/compositor/src/proxy_impl.rs](../../crates/compositor/src/proxy_impl.rs)、[crates/compositor/src/proxy_main.rs](../../crates/compositor/src/proxy_main.rs)）：observer 驅動 `SetNeedsBeginFrame` 而不喚醒主執行緒、`visible` 暫停與恢復、`in_flight` backpressure、雙模式 `wants_begin_frame`、lazy `BeginFrameSubscription` 與 `Drop` 反註冊、`early_observers` 重放與 `Shutdown` 清理。
- **`dom_api`／`dom_js` 整合測試**（[crates/dom_api/tests/it/animation_frame.rs](../../crates/dom_api/tests/it/animation_frame.rs)、[crates/dom_js/tests/it/worker.rs](../../crates/dom_js/tests/it/worker.rs)、[crates/dom_js/tests/it/canvas.rs](../../crates/dom_js/tests/it/canvas.rs)）：`u32` handle、`DedicatedWorkerGlobalScope` 暴露／`SharedWorkerGlobalScope` 不暴露、負 timestamp clamp、同幀順序與共享 timestamp、取消、`ToUint32`、re-entrant、例外回報、microtask checkpoint，以及 `has_dirty_offscreen_placeholders` 對 live／flushed／detached 畫布的追蹤與過期佇列丟棄。
- **`shell` 端對端整合測試**（[crates/shell/tests/it/workers.rs](../../crates/shell/tests/it/workers.rs)、[crates/shell/tests/it/canvas.rs](../../crates/shell/tests/it/canvas.rs)）：classic／module 與巢狀 `DedicatedWorker` `rAF`、`SharedWorker` 巢狀 `DedicatedWorker` 無 rendering opportunity、前景分頁切換隱藏暫停與恢復、`terminate()` 後 `SetNeedsBeginFrame` 歸 `false`，以及手動 `BeginFrameSource` 下連續繪圖於 VSync 前保持未提交、單一 `BeginFrame` 合併提交最終幀、worker `rAF` 同幀 flush 與 `self.close()` 無 `BeginFrame` 強制提交。
- **情境測試**：擴充 [tests/scenarios/pages/offscreen-canvas.html](../../tests/scenarios/pages/offscreen-canvas.html) 與 [tests/scenarios/offscreen-canvas.txt](../../tests/scenarios/offscreen-canvas.txt)，新增 `#animate` 按鈕以 worker `rAF` 驅動 2 幀動畫繪製並截圖驗證 `animated.png`。
- **WPT**：移除 `tests/wpt/metadata/workers/WorkerGlobalScope_requestAnimationFrame.worker.js.ini` 與 `tests/wpt/metadata/workers/worker-request-animation-frame.html.ini`，並複驗 `workers`、`html/canvas/offscreen`、`imagebitmap-renderingcontext`、`html/webappapis/animation-frames` 與 `html/webappapis/update-rendering`。
- **Mutation test**：兩階段 TOML spec 皆全數抓到，結果歸檔於 [`progress.md`](progress.md) 後已刪除工作用 TOML 檔。

### 分階段

1. **第 1 階段：`CompositorThread` `BeginFrame` 訂閱管線與 `DedicatedWorkerGlobalScope` `requestAnimationFrame`／`cancelAnimationFrame`**（已完成）
   - 實作 `compositor` 的 `BeginFrameObservers`／`BeginFrameRegistrar`／`BeginFrameSubscription`（backpressure、雙模式 `wants_begin_frame`、`visible` 閘控、`early_observers` 重放）。
   - 共用 `ExecutionContext` 動畫幀佇列並於 `DedicatedWorkerGlobalScope` 暴露 `requestAnimationFrame`／`cancelAnimationFrame`（`u32` handle、巢狀 worker `local_root` 繼承、`SharedWorker` 巢狀 worker 無 rendering opportunity 行為）。
   - 移除 `WorkerGlobalScope_requestAnimationFrame.worker.js.ini` 與 `worker-request-animation-frame.html.ini`，完成單元／整合／WPT／mutation test。
2. **第 2 階段：Placeholder `OffscreenCanvas` 切換為 VSync-gated 提交**（已完成）
   - 新增 `Cx::has_dirty_offscreen_placeholders` 與 `WorkerEngine::has_dirty_placeholders`，將 `WorkerThread` 的 `flush_dirty_placeholders()` 從一般 task 尾端移至 `WorkerTask::BeginFrame`（`rAF` callbacks 之後）與 `closing` 前（無 compositor 訂閱的 worker 保留 per-task fallback）。
   - 補齊高頻繪圖合併與 `self.close()` 測試、擴充 `offscreen-canvas` 情境測試、複驗 WPT 與 mutation test，更新 `docs/limitations.md` 與 crate README 收尾。

## 缺點

- **主執行緒阻塞時畫面仍受限於主執行緒合成**：雖然 `1A` 讓 worker 的 `rAF` 與離屏 CPU raster 繞過主執行緒，但 placeholder `<canvas>` 目前仍經 `PlaceholderSink` → `FrameView::flush_canvas()` 由主執行緒提交 `TextureLayer`；要連螢幕呈現都完全繞過主執行緒，仍需後續的 Worker 直連 Viz `OffscreenCanvasFrameSink`。
- **非 `rAF` 的 worker 繪圖多最多 1 幀 VSync 延遲**：採 `2A` 後，worker 在 `onmessage` 畫完 placeholder 不再立刻 raster，而是等到下一個 `BeginFrame`（60 Hz 下最多約 16.7 ms、120 Hz 約 8.3 ms），與 Chromium 和 HTML 規範一致，但若測試未等待 `requestAnimationFrame` 即同步讀回 placeholder 像素可能會看到上一幀（既有 `offscreen-canvas.html` 情境與規範相容 WPT 皆以 `rAF` 輪詢等待）。
- **`ProxyImpl` 需維護雙模式 `wants_begin_frame` 條件**：為兼顧真視窗不抖動 `CADisplayLink` 與 `headless` 不空轉，多一個依 `wait_for_all_pipeline_stages_before_draw` 分支的條件（結構小且已由單元與突變測試守住）。

## 理由和其他做法

- **為何選 `1A`（`ProxyImpl` 直接派送）而非 `1B`（主執行緒轉發）或 `1C`（worker 直連 Viz）？**
  - `1B` 會讓純 worker 動畫每幀喚醒主執行緒跑空的 `BeginMainFrame`，且主執行緒跑重 JS 時 worker 動畫完全停擺。
  - `1C` 需改動 `protocol`、`browser`、`viz`、`ipc` 與 `BadMessage` 驗證，但在還沒實作 `OffscreenCanvasFrameSink` 提交 `CompositorFrame` 前，多出跨行程 `BeginFrame` IPC 卻只能回 `DidNotProduceFrame`，投入產出比低。
  - `1A` 零新 IPC、零跨行程邊界變更，且已具備獨立的 `BeginFrameObservers` 與 `BeginFrameSubscription` 抽象，未來要升級或疊加擴大範圍的 `1C`（直連 Viz 獨立 `OffscreenCanvasFrameSink`）時 worker 端與 DOM 端不需重寫。
- **為何選 `2A`（VSync-gated placeholder flush）而非 `2B`（維持每個 task 尾端 flush）？**
  - 這是 [RFC 0175](../0175-offscreen-canvas/README.md) 決定 `9A` 明確留待本 RFC 補齊的核心元件：讓高頻 `setTimeout(0)`／連續 `onmessage` 繪圖在兩次 VSync 之間累積 `PaintOp`、一次 CPU raster，並嚴格對齊 HTML DedicatedWorker「update the rendering」步驟（隱藏分頁另有既有 `MAX_RECORDED_OPS = 10_000` 上限保護）。
- **為何選 `3A`（雙模式 `wants_begin_frame`）而非 `3B`（阻塞 `begin_frame_pending`）或 `3C`（一律 `needs && !in_flight`）？**
  - `3B` 在 worker `rAF` 使用 `Atomics.wait()` 等主執行緒下一幀時會死鎖。
  - `3C` 在真視窗連續動畫時每幀多兩則 `SetNeedsBeginFrame` IPC 且會反覆停啟 `CADisplayLink`（[crates/viz/src/thread.rs](../../crates/viz/src/thread.rs) 直接將 `has_clients_needing_begin_frame()` 接到 `vsync.set_active()`）。
- **為何選 `4A`（共用 `ExecutionContext`＋對齊 `u32`）而非 `4A-i32` 或 `4B`？**
  - 零新增 `GcObject` 型別、避免 `Window` 與 `WorkerGlobalScope` 重複維護 callback 佇列邏輯，且 `requestAnimationFrame` 未暴露於 `dom_wasm` WIT，一併對齊 WebIDL `unsigned long`（`u32`）與旁鄰 `requestIdleCallback` 一致。
- **不做會怎樣？**
  - `DedicatedWorker` 無法使用 `requestAnimationFrame` 驅動 `OffscreenCanvas` 動畫，兩份既有 WPT 持續失敗／逾時，且 worker 高頻繪製 placeholder 持續浪費 CPU 重複 raster。

## 先例

- **Chromium / Blink**：
  - `DedicatedWorkerGlobalScope` 透過 `WorkerAnimationFrameProvider`（`third_party/blink/renderer/core/workers/worker_animation_frame_provider.{h,cc}`）與 `FrameRequestCallbackCollection`（與 `ScriptedAnimationController` 共用 callback 容器）實作 `AnimationFrameProvider`；`SharedWorkerGlobalScope` 不實作。
  - `BeginFrameProvider` 透過 Mojo 向 Viz 訂閱 `OnBeginFrame`，以 `requested_needs_begin_frame_` 與 in-flight 狀態防止重複排程，分頁不可見時停止送幀；`WorkerAnimationFrameProvider::BeginFrame` 先執行 animation frame callbacks，再對已註冊的 `OffscreenCanvas` 呼叫 `PushFrameIfNeeded()`（透過 `CanvasResourceDispatcher` 提交給 Viz）。
  - 本 RFC 採 `1A` 在同行程 `ProxyImpl` 複用 `LocalRoot` 的 `BeginFrame`，省去獨立 Viz `FrameSinkId` IPC，其餘生命週期、callback 順序、backpressure 與 `PushFrameIfNeeded` 時機皆照 Blink 設計。
- **Firefox / Gecko**：
  - `DedicatedWorkerGlobalScope` 透過 `RemoteWorker`／`VsyncWorkerChild` 訂閱對應 `BrowserChild` 的 compositor VSync 通知，並在 worker event loop 內先跑 `rAF` callbacks 再提交 `OffscreenCanvas` 至 `ImageBridge`。
- **WebKit**：
  - `DedicatedWorkerGlobalScope` 透過 `WorkerAnimationController` 訂閱 `Page` 的 `DisplayRefreshMonitor`（同樣以 per-page display refresh 驅動 worker `rAF` 與 `OffscreenCanvas` commit，不為每個 worker 單獨開 compositor surface）。

## 已決定的事項

2026-12-09 確認：

1. **`1A` — 由同行程 `CompositorThread` 對應 `LocalRoot` 的 `ProxyImpl` 直接派送 `BeginFrame`**：將 observer 狀態機抽為獨立 `BeginFrameObservers`（不污染 `ProxyImpl` 主排程邏輯），worker 端僅依賴 `BeginFrameSubscription` 抽象（lazy 註冊、`Drop` 自動反註冊），透過既有 `CompositorTask` channel 傳遞 `ObserverOp::{Register, SetNeeds, Done, Unregister}`。零新 IPC、不動 `protocol`／`browser`／`viz`、純 worker 動畫不喚醒閒置主執行緒、主執行緒阻塞時 worker `rAF` 照常依 VSync 運作，且自動沿用 `ProxyImpl::visible` 隱藏暫停（與 Gecko／WebKit 的同行程 VSync fan-out 架構一致）。不選 `1B`（主執行緒 `begin_main_frame()` 轉發，會無謂喚醒主執行緒跑空幀且在主執行緒阻塞時連帶卡住 worker `rAF`）與 `1C`（單獨為每個 worker 向 Browser／Viz 申請獨立 `FrameSinkId` 卻尚無 `OffscreenCanvasFrameSink` 提幀，會增加大量只回 `DidNotProduceFrame` 的跨行程 IPC 與驗證成本）；將擴大範圍的 `1C`（Worker 直連 Viz 獨立 `OffscreenCanvasFrameSink`／`SurfaceId` 與跨行程 placeholder transfer）列入「之後的可能」。
2. **`2A` — Placeholder `OffscreenCanvas` 改為 VSync-gated 提交**：一般 worker task 結束不再立刻 `flush_dirty_placeholders()`，改透過 `set_needs(has_animation_frames || has_dirty_placeholders)` 請求 `BeginFrame`；等到 `WorkerTask::BeginFrame` 跑完該幀所有 `rAF` callbacks（含各自 microtask checkpoint）後一次 CPU raster 並推入 `PlaceholderSink`（對齊 HTML §8.1.7.3 DedicatedWorker「update the rendering」與 Blink `WorkerAnimationFrameProvider::BeginFrame` + `PushFrameIfNeeded()`）。`self.close()` 前保留強制 flush 最後一幀；無 compositor 訂閱的 worker（例如單元測試）維持 task 尾端 fallback；主動讀像素／匯出（`getImageData`／`convertToBlob`／`transferToImageBitmap`）仍即時 flush；隱藏分頁若長期 `setTimeout` 繪圖，既有 `canvas::context::MAX_RECORDED_OPS`（`10_000`，對應 Blink `FlushIfRecordingLimitExceeded`）已於 worker 端自動收斂 recording 緩衝、避免記憶體無限成長，且不提前喚醒主執行緒。不選 `2B`（維持每個 dirty task 尾端立即提交，無法消除兩次 VSync 之間的重複 CPU raster）。
3. **`3A` — 雙模式 `wants_begin_frame()` ＋ `CompositorThread` 單次 `Instant::now()` timestamp**：真視窗／`windowless`（`wait_for_all_pipeline_stages_before_draw == false`）只要任一 observer `needs == true` 即維持 `SetNeedsBeginFrame(true)`，避免連續 60/120 fps 動畫每幀反覆停啟 `CADisplayLink`（仍以 `in_flight` 防止慢速 worker 堆積 `BeginFrame`）；`headless`（`wait_for_all_pipeline_stages_before_draw == true`）僅於 `needs && !in_flight` 時要求 `BeginFrame`，派發後立即 `SetNeedsBeginFrame(false)` 直到 worker 回報 `ObserverOp::Done { needs_next }`，避免 0 ms back-to-back 空轉耗盡 `MAX_REFTEST_WAIT_FRAMES` 且無 `Atomics.wait()` 死鎖風險。Timestamp 於 `CompositorThread` 收到 `BeginFrame` 時擷取單一 `Instant::now()` 傳給該幀所有 worker，經 `time_at(...).max(0.0)` 與既有 `TimeClamper` 粗化並 clamp 非負（保證 `0 <= dt <= performance.now()`，對齊主執行緒現行規則）。不選 `3B`（阻塞 `begin_frame_pending` 等待 worker 回報，有 `Atomics.wait()` 死鎖風險與複合狀態複雜度）與 `3C`（真視窗也每幀 `SetNeedsBeginFrame(false/true)`，會造成 `CADisplayLink` 頻繁停啟與額外 IPC）。
4. **`4A` — 共用 `dom::ExecutionContext` 動畫幀佇列並將 handle 對齊 WebIDL `unsigned long`（`u32`）**：將 `animation_frames` 與 `last_animation_frame` 從 `Window` 移至 `ExecutionContext`（零新增 `GcObject` 型別、`Window` 零淨增記憶體），`Window` 與 `DedicatedWorkerGlobalScope` 共用 `dom::AnimationFrame` 與 `dom_api::animation_frame::run_animation_frame_callbacks`（`SharedWorkerGlobalScope` 不暴露；`SharedWorker` 的巢狀 `DedicatedWorker` 回傳合法 handle 但無 rendering opportunity 不觸發；僅對 JS 暴露，不影響 `dom_wasm` WIT）；handle 一併由 `i32` 改為 `u32`（`1` 起跳 `checked_add`）對齊 HTML `AnimationFrameProvider` 規範與旁鄰 `requestIdleCallback`。不選 `4A-i32`（保留與 WebIDL `unsigned long` 的簽章落差）與 `4B`（在 `WorkerGlobalScope` 複製重複的佇列與執行邏輯）。

## 待決定

無。

## 之後的可能

- **擴大範圍的 `1C` — Worker 直連 Viz 的獨立 `FrameSinkId`／`OffscreenCanvasFrameSink`（`SurfaceId`）**：
  - 補齊 `protocol`、`ipc`、`browser`（`FrameSinkId` 分配、hierarchy 註冊、`BadMessage` 授權驗證、visibility 同步與清理）與 `viz` 路由，讓每個 placeholder `OffscreenCanvas` 擁有獨立 `OffscreenCanvasFrameSink`（對應 Chromium `CanvasResourceDispatcher`）直接向 Viz 提交 `CompositorFrame`（含 `SharedImage` 回收與 `LocalSurfaceId` resize 同步），主頁面端將對應 `TextureLayer` 改為 `SurfaceLayer`（複用既有 remote `<iframe>` 嵌入機制與 `VisualStateReady` 收斂），同時保留既有 `PlaceholderSink` 快照回傳供 `drawImage`/`toDataURL`/`toBlob`/`width`/`height` 讀取。
  - 可一併達成：（1）主執行緒跑重 JS 阻塞時，worker 畫布仍維持 60/120 fps 獨立呈現在螢幕上；（2）解鎖含 placeholder 的 `OffscreenCanvas` 跨行程 transfer（例如傳給獨立行程的 `SharedWorker` 或跨站 `iframe`；其中 `SharedWorker` 無 `rAF`，由 per-canvas `OffscreenCanvasFrameSink` 自行驅動 `BeginFrame`）；（3）若需要，亦可將 `BeginFrameSubscription` 後端從 `BeginFrameObservers` 替換為獨立 Viz `CompositorFrameSink`（worker 迴圈與 DOM 層不需改寫），或讓純 `rAF` worker 繼續零 IPC 沿用 `1A`。
- **統一 `BeginFrame` 跨行程時鐘換算**：將 Viz `BeginFrameArgs.frame_time` 對齊 renderer monotonic clock，讓 `Window` 與 `DedicatedWorker` 的 `requestAnimationFrame` 都回報真正的 `BeginFrame` 時刻而非收到時刻。
- **背景分頁或低電量模式的 worker `rAF` 節流**。

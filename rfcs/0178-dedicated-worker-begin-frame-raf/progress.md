# RFC 0178 的進度：`DedicatedWorker` 的 `BeginFrame`（VSync）管線、`requestAnimationFrame` 與 VSync 對齊的 placeholder 提交

開始日期：2026-12-09

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`CompositorThread` `BeginFrame` 訂閱管線與 `DedicatedWorkerGlobalScope` `requestAnimationFrame`／`cancelAnimationFrame` | 進行中 | |
| 第 2 階段：Placeholder `OffscreenCanvas` 切換為 VSync-gated 提交 | 待辦 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `CompositorThread`／`ProxyImpl` 獨立 `BeginFrameObservers` 訂閱、不喚醒閒置主執行緒、`visible` 暫停、`in_flight` backpressure、雙模式 `update_needs_begin_frame` 與自動反註冊 | `cargo test -p compositor -- begin_frame_observer` |
| `ExecutionContext` 共用動畫幀佇列（零新增 `GcObject`）、`u32` handle、`DedicatedWorkerGlobalScope` 暴露 `requestAnimationFrame`／`cancelAnimationFrame`（`SharedWorkerGlobalScope` 不暴露）、同幀 timestamp／順序／取消／re-entrant／例外回報／microtask checkpoint | `cargo test -p dom_js --test it` |
| `DedicatedWorker` 與巢狀 worker 端對端 `rAF`（含 `SharedWorker` 巢狀 worker 無 rendering opportunity、`set_visible(false/true)`、`terminate()` 清理）與既定 WPT | `cargo test -p shell --test it`；WPT `workers/WorkerGlobalScope_requestAnimationFrame.worker.js`、`workers/worker-request-animation-frame.html`、`html/webappapis/animation-frames/`、`html/webappapis/update-rendering/` |
| Placeholder `OffscreenCanvas` VSync-gated 提交（`rAF` 後一次 raster、高頻繪圖合併、`self.close()` 最後一幀保留）與真視窗情境測試 | 第 2 階段補齊 |

## 做過的檢查

（第 1 階段進行中。）

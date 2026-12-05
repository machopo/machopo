# RFC 0159 的細節：V8 低優先權的 foreground task 排在其他工作之後

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 實測

2026-12-05，Fedora 45，接電源。`main` 的 `d87b34e977db`（`perf` profile）對 Chrome for Testing 152.0.7977.82；AMD Ryzen AI 9 HX 370，瀏覽器綁在 CPU 0–3、12–15。整體和分類的數字在 RFC 0012 的 `progress.md` 的同一天那一筆。

### 取樣的 GC 拆開

`bench.py speedometer --sample`（兩邊各 5 個 iteration）算在 GC 的樣本，照 stack 上的 frame 分（ms，每個 iteration、20 個 suite 合計）：

| 部分 | machopo | Chrome |
| --- | ---: | ---: |
| V8 的 scavenge | 17.8 | 6.9 |
| DOM heap 的配置（elise 的 `alloc_at`、`Inner::allocate`） | 12.2 | 0 |
| DOM heap 的其他（elise 的 sweep、barrier、wrap；Chrome 是 cppgc） | 5.7 | 6.3 |
| V8 的 full GC（marking、sweep） | 3.6 | 2.6 |
| V8 的其他 | 3.9 | 0 |
| 合計 | 43.2 | 15.7 |

Chrome 的 cppgc 配置 inline 在 Blink 裡，算在 DOM 那一類，所以配置那一列不是差距。machopo 的 scavenge 的樣本有 53% 在 `MinorGCJob::Task::RunInternal` 底下（從 `RenderThread::run_platform_tasks` 進去），其餘在配置失敗的路上；Chrome 的全部在配置失敗的路上。

### trace 裡的 scavenge

`bench.py speedometer --trace`（各 10 個 iteration），renderer main thread 上的 `MinorGC` slice，照它在不在 runner 計時的區間裡、外面有沒有 script 的 slice 分（每個 iteration、20 個 suite 合計）：

| | machopo | Chrome |
| --- | --- | --- |
| 配置觸發，計時區間裡 | 16.2 次，11.30 ms（每次 0.70） | 21.8 次，11.36 ms（0.52） |
| 配置觸發，兩個區間之間 | 1.1 次，0.89 ms | 4.0 次，1.84 ms |
| task 觸發，計時區間裡 | 9.1 次，14.36 ms（1.58） | 0 次 |
| task 觸發，兩個區間之間 | 6.0 次，8.66 ms（1.44） | 21.5 次，17.12 ms（0.80） |
| task 觸發，整次執行的頭尾 | 4.0 次，3.41 ms | 2.0 次，1.56 ms |

這張表在 2026-12-05 用修好的 trace 讀取器重算過（`progress.md` 的「找到的問題」）：原本的讀取器把 slice 解得太早，Chrome 的那一欄寫的是 task 觸發、計時區間裡 1.4 次，machopo 是 9.6 次。下面每個 suite 的數字是修正之前算的，沒有重算。

每個 suite 計時區間裡 task 觸發的（次數 × ms）：NewsSite-Nuxt 0.4 × 2.31、Charts-observable-plot 1.0 × 1.53、NewsSite-Next 0.6 × 1.48、Charts-chartjs 0.6 × 1.24、Perf-Dashboard 0.4 × 1.12、Angular 0.6 × 1.04、React-Complex-DOM 1.0 × 0.96、Vue 0.5 × 0.95，其餘各在 0.7 ms 以內。

scavenge 的各階段（每個 iteration，machopo 對 Chrome）：平行的那一段 17.6 對 7.1 ms，處理弱的 global handle 3.2 對 1.1 ms（其中重設 traced handle 2.6 對 0.9 ms）。

數的方法：trace 的 track event 裡，取 User Timing 的 mark 最多的那個 track 當 main thread，照 runner 的 mark 切計時區間（`speedometer.mark_windows`）；`MinorGC` 外面有 `v8.callFunction`、`EvaluateScript`、`ParseHTML` 這類 slice 的算配置觸發，直接在 task 的 slice（machopo 的 `RenderThread::run_platform_tasks`、Chrome 的 `ThreadControllerImpl::RunTask`）底下的算 task 觸發。這次用的是臨時的腳本，沒有放進 `scripts/bench/`。

### 把 `MinorGCJob` 關掉

`MACHOPO_V8_FLAGS=--no-minor-gc-task` 和不加，`bench.py speedometer --browser machopo` 輪流各兩次（各 10 個 iteration）：

| | 第 1 輪 | 第 2 輪 | 平均 |
| --- | ---: | ---: | ---: |
| 預設 | 943.8 | 951.0 | 947.4 |
| `--no-minor-gc-task` | 938.5 | 942.6 | 940.5 |

每個 suite 的比值的幾何平均 0.994。差最多的是 TodoMVC-jQuery（−2.8 ms）、ES6-Webpack-Complex-DOM（−1.4）、NewsSite-Nuxt（−1.3）；有 9 個 suite 是變慢 0.1 到 0.8 ms。同一個設定的兩輪之間差 4 到 7 ms，所以這個差在起伏的邊緣。

## 參考資料

- V8：`src/heap/minor-gc-job.cc`（`TryScheduleTask`、`Task::RunInternal`）、`src/heap/incremental-marking-job.cc`、`src/heap/memory-reducer.cc`、`include/v8-platform.h`（`TaskPriority`、`GetForegroundTaskRunner`）、`src/flags/flag-definitions.h`（`minor_gc_task`、`minor_gc_task_trigger`、`minor_gc_task_with_lower_priority`）。
- Chromium：`gin/v8_platform.cc`、`gin/per_isolate_data.h`、`third_party/blink/renderer/platform/scheduler/main_thread/main_thread_scheduler_impl.cc`、`main_thread_task_queue.h`、`third_party/blink/renderer/core/workers/worker_backing_thread.cc`、`third_party/blink/renderer/platform/bindings/v8_per_isolate_data.cc`、`base/task/sequence_manager/task_queue_selector.cc`（2026-12-05 讀 `main` 的）。
- rusty_v8 的 fork：`src/binding.cc` 的 `CustomTaskRunner`、`CustomPlatform`，`src/platform.rs` 的 `PlatformImpl`。
- machopo：`crates/bindings/src/platform_tasks.rs`、`crates/base/src/sequence_manager.rs`、`crates/renderer/src/task_queue.rs`、`crates/renderer/src/worker_thread.rs`。

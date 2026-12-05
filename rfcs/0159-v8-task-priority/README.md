# RFC 0159：V8 低優先權的 foreground task 排在其他工作之後

- 開始日期：2026-12-05
- 狀態：✅ 已完成：2026-12-05（一段；驗收結果見 `progress.md`）
- 細節：`details.md`
- 進度和驗收：`progress.md`

## 摘要

V8 貼給嵌入端的 foreground task 帶著優先權（`v8::TaskPriority`）：`kUserBlocking` 是要盡快做的，`kUserVisible` 和 `kBestEffort` 是「不急，閒了再做」的（新生代快滿時預先做的 scavenge、incremental marking 的步驟、memory reducer）。machopo 原本不看優先權，一律當成 thread 的下一個 task。這份 RFC 讓優先權從 V8 一路傳到 thread 的排程器：`base::sequence_manager` 的 queue 有優先權，低優先權的 platform task 只在沒有其他到期的 task 時才跑，和 Blink 一樣。main thread 和 worker 都照這樣做。

## 動機

2026-12-05 量 Speedometer 時，取樣算在 GC 的時間是 43 對 16 ms（2026-11-10 是 28 對 16）。拆開之後，真正比 Chrome 多的只有 V8 的 scavenge（17.8 對 6.9 ms），而多的幾乎全是一種：V8 的 `MinorGCJob` task 觸發的。

從兩邊的 trace 數計時區間裡 main thread 上的 scavenge（每個 iteration、20 個 suite 合計；`details.md` 的「實測」）：

| 觸發的原因 | machopo | Chrome |
| --- | --- | --- |
| 配置失敗（新生代滿了） | 16.2 次，11.3 ms | 21.8 次，11.4 ms |
| `MinorGCJob` task，在計時區間裡 | 9.1 次，14.4 ms | 0 次 |
| `MinorGCJob` task，在兩個區間之間 | 6.0 次，8.7 ms | 21.5 次，17.1 ms |

Chrome 做的 task 觸發的 scavenge 比 machopo 還多，但都在計時區間之外；machopo 的落在區間裡，而且每次比較貴（1.58 對 0.80 ms）。

原因是排程：

- V8 在新生代用到 80% 時貼一個 `MinorGCJob` task，優先權 `kUserVisible`。Speedometer 的一個 test 是一個 animation frame 加一個 0 ms 的 timer；task 是在 frame 裡的 script 配置時貼的，比 timer 早。
- Blink 把 `kUserVisible` 的 task 放進低優先權的 queue：frame 做完之後，到期的 timer 先跑，test 結束，之後才輪到 scavenge。
- machopo 的 platform task 原本不帶優先權（rusty_v8 的 `PlatformImpl` 不傳，`bindings` 的 `platform_tasks` 和 renderer 的排程器也沒有這個概念；`base::sequence_manager` 取的是所有 queue 裡最早貼的）：scavenge 排在 timer 前面，落在 test 的計時裡。這個行為是 2026-11-24 把 V8 的 platform task 變成排程器的 task 時開始的。

這不只是 benchmark 怎麼算：一個到期的 timer、一則訊息、一個輸入事件，被一次不急的 GC 擋在後面 1 到 6 ms（NewsSite-Nuxt 每次約 5.8 ms），正是 V8 標優先權要避免的事。

目標：

- V8 標成 `kUserVisible`、`kBestEffort` 的 foreground task，在 main thread 和 worker 上都排在其他到期的 task 之後。
- `base::sequence_manager` 有 queue 的優先權，之後別的低優先權工作可以沿用。

**不在範圍內**：

- 省下 scavenge 本身的時間：這份 RFC 只改它什麼時候做，做的量不變。scavenge 裡重設被丟掉的 wrapper 的 root（2.6 對 0.9 ms）是另一件事。
- Blink 排程器的其他優先權（input 最高、compositor 隨 use case 調整、frame 的 throttling）和 idle task（`requestIdleCallback` 的 deadline）。
- V8 的 worker thread 上的 job 的優先權（`PostJob`）：那是 platform 的 thread pool，已經照優先權。

**效果**：做之前估的是 0.7% 到 1.5%，可能量不出來。依據是把 `MinorGCJob` 整個關掉（`--no-minor-gc-task`）量兩輪，Speedometer 合計 947.4 → 940.5 ms（−0.7%，幾何平均 0.994），在一次量測的起伏之內；關掉和排到後面不一樣（關掉之後那些垃圾改由計時區間裡配置觸發的 scavenge 收，排到後面則是在區間之外收），所以估在它和「區間裡 task 觸發的 14.4 ms 全部移出去」之間（「已決定的事項」第 1 條是照這個幅度決定的）。做完之後量到的比估的多：和改之前輪流各 5 次，合計 −20.4 ms、−2.2%，計時區間裡 task 觸發的 scavenge 從每個 iteration 9.1 次變成 0 次（`progress.md` 的「Speedometer」）。

要解決的 `docs/limitations.md` 裡的限制：無。那裡原本有一條已經不成立的（「JS 文件的 V8 platform task……只在有別的 task 叫醒 renderer 的 event loop 時才執行」：2026-11-24 起 platform 放進 task 時就叫醒 loop），一起刪掉了。

## 設計概要

對網頁的作者沒有看得見的行為改變：所有 task 照樣會跑，只是 V8 不急的那幾種排在後面。

例子：一個 animation frame 的 callback 配置了很多物件，新生代用到 80%，V8 貼了一個 scavenge 的 task；同一個 callback 裡頁面也排了 `setTimeout(f, 0)`。

- 原本：frame 做完 → scavenge（1 到 6 ms）→ `f`。
- 現在：frame 做完 → `f` → 沒有別的到期的 task 了 → scavenge。

如果 `f` 還沒到期（例如 `setTimeout(f, 10)`），thread 是閒的，scavenge 馬上跑，和原本一樣。如果 scavenge 還沒輪到之前新生代就滿了，V8 照樣在配置失敗時做，並取消那個 task。

對之後改這部分的人：`base::sequence_manager` 的 `Spec` 多一個「這個 queue 的優先權」；取下一個 task 時先看優先權高的 queue，同一級裡照舊取最早貼的。

## 詳細設計

優先權從 V8 到排程器經過四層，每層只加一個參數或一個分類。

### rusty_v8 的 fork

upstream 的 `CustomPlatform::GetForegroundTaskRunner(isolate, priority)` 已經照 `(isolate, priority)` 各建一個 `CustomTaskRunner`，但 runner 不記得自己的優先權，呼叫 Rust 時也不傳。

- `CustomTaskRunner` 記下它的 `v8::TaskPriority`。
- Rust 這一側多一個 `v8::TaskPriority`（`BestEffort`、`UserVisible`、`UserBlocking`，照 V8 的值；C++ 用 `static_assert` 釘住）。不認得的值（V8 之後加的優先權）當成最急的：不會把東西錯排到後面。
- `PlatformImpl` 加**一個**有預設實作的新 method（「已決定的事項」第 5 條）（收 task、優先權、延後的秒數、能不能巢狀），預設轉給現有的四個 `post_*`；C++ 的四個 `Post*Impl` 改呼叫它。新的 method 是 `post_prioritized_task(isolate, task, priority, nestable, delay_in_seconds: Option<f64>)`，C++ 經過一個新的 callback（`v8__Platform__CustomPlatform__BASE__PostPrioritizedTask`）呼叫它；upstream 原本的四個 callback 留著（C++ 不再呼叫）。upstream 的 trait 的四個 method 簽名不動，fork 的差異最小，沒有覆寫新 method 的使用者行為不變。
- 照約定標上 `machopo:`、記在 fork 的 `README.machopo.md`；fork 的 commit 是 `aa4bd6e`，prebuilt 從 release `machopo-v152.2.0-35` 起有這段 C++。

### `bindings`

- `platform_tasks` 的 `EmbedderPlatform` 覆寫新的 method，把 V8 的三級收成兩級：`kUserBlocking` 是一般，`kUserVisible` 和 `kBestEffort` 是低（「已決定的事項」第 3 條）。upstream 的四個 `post_*` 也照舊覆寫（收成一般的那一級）：新的 platform 不會呼叫它們，但它們的預設實作是在貼的那條 thread 上當場跑 task，萬一連結到傳優先權之前的 V8 library（C++ 還呼叫舊的 callback），task 照舊留給 isolate 的 thread，不會在別的 thread 上跑。
- 每個 isolate 的 `ready` 和 `delayed` 各分兩級存；waker 多帶一個優先權（`Fn(PlatformTaskPriority, Option<Instant>)`），thread 才知道要排哪一種 task。
- `V8PerIsolateData::pump_platform_tasks` 收一個優先權，只取那一級到期的；沒有自己的 loop 的呼叫端（測試、`gc_bench`）用 `pump_all_platform_tasks`，兩級都抽、一般的先。測試讀得到某一級有幾個不延後的 task 在等（`platform_tasks_ready`）。`DefaultPlatform` 自己的 message loop（`pump_message_loop`）照舊在一般那一級裡抽：`CustomTaskRunner` 不把 task 轉給它，那裡平常是空的。
- 不增加 `unsafe`：FFI 在 fork 裡。

### `dom_api`

`ScriptEngine` 和 `WorkerEngine` 的 `run_platform_tasks`、`set_platform_task_waker` 多帶優先權。型別放在 `dom_api`（和 engine 無關的兩級 enum `PlatformTaskPriority`，和 waker 的型別 `PlatformTaskWaker`）：`renderer` 不認得 V8 的型別；`dom_js` 在兩邊的 enum 之間轉（`platform_tasks.rs`）。`dom_wasm` 沒有 platform task，照舊回 `false`。

### `base::sequence_manager`

- `Spec` 多一個 `fn priority(queue) -> QueuePriority`（Chromium 的 `TaskQueue::QueuePriority`），預設是一般；先只有兩級（`Normal`、`Low`）。
- `earliest` 改成：在要的 queue 裡，先取優先權最高、有 task 的那一級，那一級裡取最早貼的。到期的延後 task 照舊在取下一個 task 時才排進它的 queue，所以「到期的 timer 比低優先權的 task 先跑」不需要特別處理。
- `next` 的等待、`wait_for`、`take_matching`、`put_back` 的行為不變：它們看的是「要的 queue 裡有沒有 task」。
- 嚴格照優先權，不防餓死（「已決定的事項」第 2 條）。

### `renderer`

- main thread：`TaskQueue` 多一個低優先權的 queue（`LowPriorityPlatform`），`InternalTask::PlatformTasks` 帶著優先權，照它決定貼到哪個 queue（`InternalTask::queue`：貼的地方選不錯 queue）；「同時只排一個」的旗標各一個。script 停在斷點時不取它（和 `Internal` 一樣）。
- worker：`WorkerQueue` 和 `WorkerTask` 照樣各多一個，`worker_thread` 的 waker 照優先權分。
- 低優先權的 platform task 跑完之後照舊做 checkpoint。

### 測試

- `base`：單元測試。低優先權的 task 比它晚貼的一般 task 晚取；只剩還沒到期的延後 task 時取低優先權的；同一級裡照貼的順序；只要低優先權的 queue 時照樣取得到；延後的低優先權 task 到期後還是低優先權。
- `bindings`：V8 真的用 `kUserVisible` 貼的 task 到了低的那一級（配置到新生代 80% 讓 `MinorGCJob` 貼出來，或 `FinalizationRegistry` 的 cleanup 對照一般的那一級），`pump_platform_tasks` 只取要的那一級。
- `renderer`：main thread 和 worker 各一個測試，低優先權的 platform task 排在已經到期的 DOM task 之後。
- rusty_v8 的 fork：它自己的 platform 測試加一條，新的 method 收到正確的優先權，預設實作轉給原本的四個。
- 上面每一條跑過 mutation test（35 條，`progress.md`）。
- 隨機 GC 旗標的那個 job（`MACHOPO_V8_FLAGS`）照舊要過：GC 的時機變了，不能有東西依賴舊的時機。新的測試在 `test.py matrix` 的每一組旗標下各跑過；整套由 CI 跑。
- **量測當驗收**（使用者要求之後量的）：`bench.py speedometer --trace` 之後照 `details.md` 的方法數計時區間裡 task 觸發的 scavenge（每個 iteration 9.1 次變成 0 次，和 Chrome 一樣）；`bench.py speedometer --against` 看合計（−2.2%）。
- 從 V8 到 renderer 的 loop 的整條路沒有自動的測試（scavenge 從 script 觀察不到），靠 trace 確認過一次：`docs/test-gaps.md`。

### 分階段

一段做完，沒有做原型：fork、`bindings`、`dom_api`、`base`、`renderer` 一起改才看得到行為。

## 缺點

- **收穫不大**：Speedometer 合計 −2.2%（做之前估 0.7% 到 1.6%）。
- **工作是移走，不是省掉**：scavenge 照樣做，只是不擋在到期的 task 前面。
- **嚴格的優先權會餓死**：一個一直有到期 task 的頁面（例如不斷 `postMessage` 給自己）上，低優先權的 task 輪不到；V8 的後盾是配置失敗時的 scavenge 和配置時推進的 marking，memory reducer 則不會跑。Blink 也是這樣。
- **fork 多一處差異**，升級 rusty_v8 時要帶著。
- **排程器多一個概念**，五個 crate 各動一點。

## 理由和其他做法

- **照 Blink 帶優先權（這份 RFC）**：行為和 Chrome 一致，閒的時候仍然預先 scavenge，`sequence_manager` 的優先權之後還能用。
- **關掉 `--minor-gc-task`**：一行設定，量過是 −0.7%（`details.md`）。失去閒置時預先回收的好處（之後每次 scavenge 都落在 script 配置的當下），incremental marking 和 memory reducer 的 task 也還是不看優先權。
- **不改 fork，把所有不延後的 platform task 都排到後面**：分不出哪些是急的，`kUserBlocking` 的（`FinalizationRegistry` 的 cleanup、GC 的收尾）也被拖慢。
- **不做**：GC 的取樣繼續比 Chrome 多約 11 ms，到期的 task 偶爾被不急的 GC 擋住幾 ms。

## 先例

- **V8**（15.2，machopo 用的）：`MinorGCJob::TryScheduleTask` 在 `--minor-gc-task-with-lower-priority`（預設開）時用 `TaskPriority::kUserVisible` 的 runner 貼；`IncrementalMarkingJob`、`MemoryReducer`、context 丟掉之後的 task 也用 `kUserVisible`；不指定優先權的 `GetForegroundTaskRunner(isolate)` 是 `kUserBlocking`。`v8-platform.h` 對 `kUserVisible` 的說明是「完成之後會改善效能和記憶體用量的長時間背景工作」。
- **Chromium 的 gin**：`V8Platform::GetForegroundTaskRunner(isolate, priority)` 照優先權取 `PerIsolateData` 的 `task_runner`、`user_visible_task_runner`、`best_effort_task_runner`，後兩個沒有時退回下一個。
- **Blink 的 main thread**：`MainThreadSchedulerImpl` 建三個 queue：`kV8`（預設的 prioritisation）、`kV8UserVisible`（`PrioritisationType::kLow`）、`kV8BestEffort`（`PrioritisationType::kBestEffort`）。`ComputePriority` 把 `kLow` 對到 `TaskPriority::kLowPriority`、`kBestEffort` 對到 `kBestEffortPriority`：這一段是從摘要讀的，沒有逐字核對。
- **Blink 的 worker**：`WorkerBackingThread::InitializeOnBackingThread` 用 scheduler 的 `V8TaskRunner()`、`V8UserVisibleTaskRunner()`、`V8BestEffortTaskRunner()` 建 isolate，所以 worker 也分；worker 的這三個 queue 各是什麼優先權沒有查到。
- **Chromium 的 `TaskQueueSelector`**：取有工作的最高優先權，那一級裡取最早的；檔案裡唯一的防餓死是同一級裡「延後的」和「立刻的」之間的計數，沒有讓低優先權插隊的邏輯（`ChooseWithPriority` 在 header 裡，沒有讀）。
- **照做的**：低優先權的定義（其他 queue 沒有到期的 task 才跑）、嚴格的優先權、worker 也分。**不照做的**：三級收成兩級；不做 Blink 其他的優先權。

## 已決定的事項

2026-12-05：

1. **要做，照 Chromium 帶優先權**。不選關掉 `--minor-gc-task`（失去閒置時預先回收，其他不急的 task 還是不看優先權），也不選把所有 platform task 都排到後面（急的也被拖慢）。效果估 0.7% 到 1.6%、可能量不出來，這一點確認時已經知道：做的理由是行為和 Chrome 一致、到期的 task 不被不急的 GC 擋住，改動小。
2. **低優先權是嚴格的**：其他 queue 沒有到期的 task 時才跑，Blink 的做法。不選加等待上限：多一個要調的數字，Blink 沒有，而且一直很忙的頁面上又回到不急的 GC 擋在到期的 task 前面。餓死時 V8 的後盾是配置失敗時的 scavenge 和配置時推進的 marking；memory reducer 不會跑，接受。
3. **`kBestEffort` 和 `kUserVisible` 同一級**：V8 的三級收成一般和低兩級。不選照 Blink 分三級：V8 15.2 的 foreground task 沒有用 `kBestEffort` 的，分了測不到；之後 V8 開始用時再分。
4. **worker 一起做**：worker 的 queue 用同樣的規則。不選只做 main thread：會留一條限制，而 Blink 的 worker 也分，兩邊的程式是同一個形狀。
5. **fork 加一個有預設實作的新 method 傳優先權**，`PlatformImpl` 原本的四個 `post_*` 不動。不選四個各多一個參數：這個 trait 是 upstream 的，改四個簽名的差異比加一個 method 大，升級 rusty_v8 時容易衝突。

## 待決定

無。

## 之後的可能

- `requestIdleCallback` 的 idle period、其他不急的 renderer 內部工作用同一個低優先權。
- input 和 rendering 的優先權（Blink 的 `kHighestPriority`、compositor 的優先權隨 use case 調整）。
- scavenge 裡重設被丟掉的 wrapper 的 root 不經過 Rust（`docs/performance-gaps.md` 的「GC」）。

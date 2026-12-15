# RFC 0217：data pipe 的位元組放進共用記憶體的 ring

- 開始日期：2026-12-15
- 狀態：✅ 已完成：2026-12-16（驗收和做過的檢查在 [`progress.md`](progress.md)）
- 起因：[RFC 0215](../0215-subresource-response-bodies/README.md) 的「已決定的事項」第 4 條和「之後的可能」；[RFC 0203](../0203-process-boundary-roadmap/README.md) 的「之後的可能」（不是路線圖的子 RFC：路線圖不再加新的子 RFC）
- 細節：[`details.md`](details.md)（今天的程式、RFC 0215 驗收時量到的、Chromium、Firefox、WebKit 的做法）

## 摘要

跨 process 的 data pipe 的位元組不再放在通道上的訊息裡：開 pipe 時 Browser 給那條 pipe 一塊共用記憶體（region），當成 ring 用，位元組寫在裡面，訊息只帶「寫了幾個」「讀了幾個」（Chromium 的做法）。renderer 拿到的 mapping 只能讀。讀的一方直接從 ring 複製到它要的地方，由 renderer 收齊的 body 每個位元組從複製四次加上 kernel 的兩次，變成兩次。ring 照 body 的長度選大小，用完回到池子給下一條 pipe，空著的超過一點備用就放掉；每個 renderer 同時拿著的有上限，超過或建不出來的載入是網路錯誤，沒有退回訊息的路。分兩段做：先讓 renderer 的 IO thread 從 ring 讀（B-1），量過再讓讀的一方直接讀（B-2），B-2 比較快，留著。

## 動機

RFC 0215 之後，要整個 body 的載入都走 data pipe，而 machopo 的 data pipe 跨 process 時，位元組是控制通道上的訊息（`details.md` 的「今天的程式」）：每段放進訊息、放進 frame、經過 kernel、從 frame 讀出來，renderer 收齊時再接一次。RFC 0215 驗收時 `medium-scripts`（48 個 256 KiB 的 script）比改之前慢 5–9%，兩次都在 95% 區間之外；`perf` 看到多的 CPU 主要在兩邊 IO thread 的 memmove，正是這幾次複製（`details.md` 的「RFC 0215 驗收時量到的」）。RFC 0215 的第 4 條接受這個差，ring 留到這一份。

### 目標

1. 跨 process 的 pipe 的位元組不經過訊息：放在 Browser 給那條 pipe 的 region 裡，訊息只帶數量。
2. 由 renderer 收齊的 body，每個位元組在使用者空間複製兩次（寫進 ring、收齊時讀出來），沒有 kernel 的複製（和 Chromium 一樣）。
3. `medium-scripts` 回到 RFC 0215 之前的數字，其他 case 不比 RFC 0215 做完時差（第 6 條）。
4. Browser 為 ring 留的共用記憶體有上限；超過或建不出來的載入是網路錯誤（第 4 條）。
5. ring 的範圍算術有 Verus 證明（第 5 條），新的 `unsafe` 和不變式寫進 `crates/ipc/soundness.md`。
6. Browser 長期替一個 renderer 留的 ring 只有正在用的加上一點備用：ring 用完會縮（第 13 條）。

### 不在範圍內

- **renderer 開的 pipe**（`fetch()` 和 XHR 上傳的 body）：RFC 0203 路線圖的 B2。這份只有 Browser 往 renderer 的 pipe（今天只有這個方向），ring 的型別不寫死方向，B2 用得上（「之後的可能」）。
- **每個 renderer 同時進行中的載入數**：路線圖的 C2（第 7 條不選的那一個）。
- **renderer 的 main thread 多的約 7.6%**（`details.md`）：這份量不回來時另外查（第 6 條）。
- **`--single-process`**：兩端在同一個 process，pipe 本來就不複製，不變。
- **region 其他的用法**：`BigBuffer`、`SharedBuffer`、lane 怎麼用不變。
- **`ipc` 其他只長不縮的**（Browser 和 renderer 寫的 region 池、lane、編碼和接收訊息的 buffer）：「之後的可能」（第 14 條）；記在 `docs/limitations.md` 的「隔離」。
- **邊收邊處理**：RFC 0215 的「之後的可能」。

### 預計解決的 `docs/limitations.md` 條目

無：這份改的是複製的次數（在 `docs/hot-paths.md` 的「子資源」那幾列）和留著的記憶體，原本的限制裡沒有寫到這兩件。多了兩條限制：ring 用完時的載入失敗（「網路」；「缺點」的第 3 點），和 `ipc` 其他只長不縮的（「隔離」；第 14 條）。

### 和其他 RFC 的先後

B2 也改 `crates/ipc/src/data_pipe.rs` 和 `endpoint`：這份排在 B2 之前（RFC 0215 的「之後的可能」也這樣建議），B2 直接用這份的 ring。

## 設計概要

給網頁的作者：看不出差別。只有一個新的失敗：同一個 renderer 同時開著的 pipe 用完 ring 的上限時（照第 7、8、13 條，不知道長度或大的 body 同時超過 512 條，64 KiB 以下的超過 4,096 條），之後的載入是網路錯誤（Chromium 在一個 process 同時進行中的請求超過 2,700 個時也是網路錯誤）。

給之後改這部分程式的人：

- **開 pipe**：Browser 從那條通道的 ring 池子拿一塊 region（照 body 的長度選大小，第 7 條），讓它跟著開 pipe 的訊息過去；renderer map 成只能讀的（`create(len, false)`，`soundness.md` 的 K2）。拿不到時 pipe 不開，帶著它的那則訊息送不出去（`SendError::Refused`），上層照今天送不出去的路變成網路錯誤（第 4 條）。
- **寫**：Browser 的 IO thread 照額度（`core::credit`，今天的）把來源的位元組寫進 ring 的空的那一段（繞回時分兩段），送 `PipeData`，只帶寫了幾個。讀寫的位置兩邊各自從數量算，不放在共用記憶體裡（Chromium 也是）。
- **讀**：renderer 的 IO thread 收到 `PipeData` 時只記寫了多少、叫醒讀的一方；讀的一方在自己的 thread 上直接從 ring 複製，收齊的一方接在它的 body 後面（B-2）。讀了多少照今天送 `PipeRead`。先做的 B-1（IO thread 從 ring 複製成 `Bytes`、寫進 renderer 這一側的 pipe）量過之後換成 B-2（第 2 條）。
- **還**：讀的一端放掉 pipe 時一律送一則 `PipeClosed`（讀到結尾的也送），寫的一端收到時那條 pipe 的 ring 回到池子，下一條 pipe 用；池子裡空著的超過備用的量（8 MiB）時從最長的放掉，送 `Withdrawn` 叫對方 unmap（第 3、10、13 條）。
- **拿掉的**：`PipeData` 帶位元組的路，和 `ipc::CopyToMessage`、`ipc::CopyFromMessage` 在 pipe 上的那兩種複製。

## 詳細設計

### ring 的算術（`core::ring`，新的）

和 `core::credit`、`core::fit` 一樣是 `verus!` 裡的程式（第 5 條）：一般的 build 拿掉規格和證明，其餘的就是跑的程式。

- **位置從數量算**：長度 `L` 的 ring，寫的位置是「送出的」除以 `L` 的餘數，讀的位置是「讀了的」除以 `L` 的餘數；還沒讀的（送出的減讀了的）不超過 `L`（`credit` 已經證明送的不超過容量，容量就是 `L`）。
- **一次寫或讀的範圍**：最多兩段，每段都在 `[0, L)` 裡，合起來剛好是要的長度。
- **要證明的**：寫的那幾段和還沒讀的那一段不重疊（不覆蓋對方還沒讀的位元組）；讀的那幾段就是最早寫的那些、照順序。
- 算錯的後果是寫到對方正在讀的地方，或讀到還沒寫的：測試只有剛好碰到某個長度和位置才看得到，所以證明。

### ring 的 region（`core::region`）

- **另一個池子**：ring 不和 `BigBuffer` 的池子共用（第 7 條），用同一套大小和選塊的規則（`class_len`、`best_fit`、`admits`，Verus 證明過），上限另外設（`Config` 多一項）。
- **生命週期**：開 pipe 時拿出來，到讀的一端的 `PipeClosed` 到為止都屬於那條 pipe；這段期間寫的一端寫空的那一段，讀的一端讀有資料的那一段。之後回到池子；池子裡空著的合計超過備用的量時，從最長的拿掉、送 `Withdrawn`，到不超過為止（第 3、13 條）。這是 `ipc` 第一次有「出去了還在寫」的 region：今天的規則（`soundness.md` 的 I10）是出去了就不再寫。新增一條不變式：寫的一端只寫 `core::ring` 說空的那幾段，只經過指標複製（和 `Pool::put` 一樣），不把 region 借成 slice；對方的 mapping 只能讀（K2）。
- **讀的一端**：ring 在它的表裡（`Table`），讀的一方在自己的 thread 上照 I3 只複製出來（`copy_out_of_ring`，接在它的 `Vec` 後面），位置和長度照 G1 檢查。renderer 信任 Browser（I5），但不靠它：讀的程式和讀任何對方寫的 region 是同一份。

### 訊息（`core::control`）

- **開 pipe**（第 9 條）：新建的 ring 先用今天的 `Granted`（`writable` 是 false，帶 handle）交給對方，記進它的表，和 `BigBuffer` 的 region 同一條路；`PipeOpened` 帶 pipe 和 region 的編號，重複用的 ring 只有這一則。`capacity` 欄位拿掉：額度就是那塊 region 的長度。編號不在表裡（`UnknownRegion`）、那塊已經是另一條還沒關的 pipe 的，是壞訊息。
- **`PipeData`**：只帶編號和數量。數量超過額度是壞訊息（今天的 `PipeOverrun`）。
- **`PipeRead`、`PipeEnded`**：不變。對方說讀了的比寫的多，照舊是 `PipeOverRead`。
- **`Withdrawn`**（第 13 條；今天只有 lane 用）：Browser 放掉一塊空著的 ring 時送，對方從表裡拿掉、unmap（拿著那塊的 `Arc` 的人用完才真的 unmap，今天的處理）。只送不屬於任何開著的 pipe 的；之後提到那個編號是壞訊息（`UnknownRegion`）。
- **`PipeClosed`**（第 10 條；今天的 `PipeCancelled` 改名、改意思）：讀的一端放掉 pipe 時一律送一次，沒讀到結尾的（今天的取消）和讀到結尾的都是。寫的一端收到時：pipe 還開著的停下來（今天的取消），已經結束的不用再記；兩種那塊 ring 都回到池子。所以寫的一端記著已經結束、還沒關的 pipe。同一條 pipe 關兩次、關一條沒開過的，是壞訊息。送的只有讀的一端的 `Reporter`（今天送 `PipeCancelled` 的地方），每條 pipe 多一則訊息（今天讀到結尾之後什麼都不送）。

### 寫的一端（`endpoint` 的 `feed_pipes`）

照今天的順序：額度有多少就從來源讀多少，寫進 ring（新的 copy span `ipc::CopyToRing`），一輪裡寫進同一條 pipe 的合成一則 `PipeData`。`MAX_PIPE_CHUNK` 拿掉：它限制的是一則訊息裡的位元組，位元組不在訊息裡了。

### ring 的大小和上限（第 7、8 條）

- **長度**：`Consumer` 帶著 body 的長度（知道的話）：`net` 在有 `Content-Length` 而且不解壓縮 body 時給，`blob:` 給 blob 的大小；壓縮過的回應的 `Content-Length` 是壓縮後的長度，當成不知道。開 pipe 時 ring 的大小是 `class_len`（64 KiB 起每次加倍）放得下長度的最小的那一種，不超過容量；不知道長度的用容量。pipe 的額度（`PipeOpened` 的容量、`core::credit` 的 `capacity`）就是 ring 的長度，所以 body 放得進它的 ring 時，寫的一端從頭到尾不用等 `PipeRead`。
- **上限**：每個 renderer 同時拿著的 ring 合計最多 256 MiB（第 13 條）：容量 512 KiB 時不知道長度或大的 body 同時 512 條，64 KiB 以下的 4,096 條。記憶體只在那麼多 pipe 同時開著時才佔。
- **備用**：空著的 ring 合計最多留 8 MiB，超過的從最長的放掉（第 13 條）；1c 量過全部留著不比較快（第 15 條）。
- 長度 0 的 body 照樣拿最小的 ring（第 12 條），沒有特例。

### 失敗（第 4 條）

拿不到 ring（超過上限，或平台建不出 region）時，`open_pipe` 回 `SendError::Refused`（今天 pipe 的編號用完時也是），帶著那個 `Consumer` 的訊息送不出去。上層今天就有送不出去的路，1b 開始前逐條看過（第 16 條）：

| 訊息 | 送不出去時 | 頁面看到 |
| --- | --- | --- |
| 子資源（`ResourceResponseHead`）、同步 XHR（`SyncResourceResponse`） | A1 的 `Responder` 改送 `RequestFailure::ReplyRefused` | 網路錯誤 |
| dedicated worker 的主 script（`DedicatedWorkerScript`） | 同上 | worker 的 `error` |
| 讀 blob（`ReadStarted`） | 同上 | 讀失敗 |
| shared worker 的主 script（`SharedWorkerInit`） | 當成 script 載入失敗（`shared_worker.rs`） | 每個 client 的 `error` |
| 導覽（`CommitNavigation`） | `Refused` 時改 commit `ERR_INSUFFICIENT_RESOURCES` 的錯誤頁（新的，第 16 條）；`Gone`（renderer 不在了）照今天停下來（`WebContents::commit_failed`） | 錯誤頁 |

錯誤頁的內容在訊息裡、沒有 pipe，不會因為 ring 用完再被拒。沒有退回訊息的路。

### 讀的一端

renderer 這一側的 `Consumer` 背後是 ring（`data_pipe::ring`）：IO thread 收到 `PipeData` 只延長可讀的數量、叫醒 `watch`（`RingProducer::wrote`；說寫了的加上還沒讀的比 ring 長是 `PipeOverrun`）。讀的一方在自己的 thread 上從 ring 複製（新的 copy span `ipc::CopyFromRing`）：`read` 複製成 `Bytes`；`read_into` 直接接在呼叫的人的 buffer 後面，`body_collector` 用它，收齊的 body 沒有另外接成一塊的那一次。讀了多少照 `ReadReport` 送 `PipeRead`，從讀的那條 thread 送（`Sender::send` 哪條 thread 都可以）。串流的 `fetch()` 的複製在讀它的 thread 上（main thread 或 worker 的 thread），取代它從 `Bytes` 的那一次（第 17 條）。讀的一方放掉 pipe 時先標成關掉、才送 `PipeClosed`：IO thread 看到同一塊 ring 被下一條 pipe 要時，前一條已經不讀了。

第 1 段先做 B-1：renderer 的 IO thread 收到 `PipeData` 時從 ring 複製成 `Bytes`，寫進 renderer 這一側（同一個 process 的那一種）的 pipe，讀的一方和原本一樣。B-1 是 B-2 的前半；第 2 段量過 B-2 比較快，留 B-2（第 2 條）。

### 平台

用今天的 `Platform::create(len, false)`：三個平台都已經交出只能讀的 handle，不預計加平台的程式。Windows 建 region 時就預訂整塊（`crates/ipc/README.md` 的 `platform::windows::memory`）。

### 測試

- **證明**：`core::ring` 的 Verus 證明（`test.py ipc verus`）；`core::fit`、`core::credit` 照舊。
- **模型**（第 11 條）：`crates/ipc/tla/Pipe.tla` 加上 ring：讀的一端的 `PipeClosed` 到了之後，寫的一端才把那塊給下一條 pipe（模型裡是「為別的 pipe 寫那塊」的動作）；不變式是讀的一端還可能讀的時候，那塊不會為別的 pipe 寫。每個 mutation 要有反例：寫的一端結束時就放回 ring（不等關掉）、讀到結尾不送關掉（ring 漏掉）、收到關掉之後還寫那條 pipe、關掉之前就放掉（`Withdrawn`）。數量的部分照舊。
- **單元測試和 Miri**：`core::ring`、ring 的池子（拿、寫、還、超過上限、空著的超過備用時放掉）；`test.py ipc miri`。
- **fuzz**：`pipe`、`endpoint`、`region` 三個 fuzzer 加上 ring：不被信任的讀的一端亂送 `PipeRead`、亂還 ring、在任何時候取消，結果只能是照規則或壞訊息，寫的一端不寫到 ring 的還沒讀的那一段。
- **跨 process**：renderer 寫不了 ring（`process_channel.rs`、`pipe_in_message.rs`）；`--single-process` 不變。
- **熱路徑**：`docs/hot-paths.md` 的計數測試（`crates/shell/tests/it/hot_paths.rs`）改成 ring 的複製和訊息數；加上新建的 ring 的數目：同一個工作量跑第二輪時新建幾塊（第 15 條）。
- **壓力測試**（`test.py boundary`）：整套照舊；加一個情境（`pipes-past-the-ring-limit`）：用真的上限，超過的載入是網路錯誤、「失敗」的表每一列照表上的失敗（導覽是 `ERR_INSUFFICIENT_RESOURCES` 的錯誤頁，第 16 條）、放掉之後載入得了、Browser 的記憶體在預設的 128 MiB 以內。原本寫的是在測試裡把上限調小；改成真的上限，因為整套的情境都是對著真的上限跑（「剛好超過」），調小要多一個只給測試用的開關。body 用 1 KiB 的 gzip：解開之後多長不知道，每個拿一塊 512 KiB 的 ring，但 Browser 真的寫的只有 1 KiB，記憶體檢查量到的是留著的，不是每個載入自己的 data pipe（1 MiB 的 body 時 Browser 多 943 MiB，大部分是 network service 那一側每個載入的 512 KiB，是「沒有同時的載入數的上限」那條已知限制）。
- **量測**：`bench.py ipc` 全部的 case。1c 量 B-1 對 RFC 0215 做完時（`b00791b2`）、容量 512 KiB 對 2 MiB（第 8 條）、備用的量（`medium-scripts` 的 8 MiB 對全部留著，每個 case 數新建的 ring，第 15 條）；2b 量 B-2 對 B-1（第 2 條），和驗收：B-2 對 `b00791b2`、`medium-scripts` 對 RFC 0215 之前（`506a95fc`）（第 6 條）。數字在 `progress.md`。
- **WPT**：在本機跑 `fetch/`、`xhr/`、`workers/`、`html/semantics/scripting-1/`、`FileAPI/`。
- **mutation test**：每一步的新行為。
- `crates/ipc/soundness.md`：新的 `unsafe` 和不變式（`core/region.rs` 寫 ring 的地方）；只能靠審查的寫進 `docs/test-gaps.md`。

### 分階段

| 段 | 內容 | 做完時看得到的 |
| --- | --- | --- |
| 1a | `core::ring`（Verus）、ring 的池子和生命週期（包括放掉空著的）、寫 ring 的 `unsafe` 和 `soundness.md`；單元測試、Miri、fuzz | 核心的測試和證明過；其餘行為不變 |
| 1b | 訊息（包括 `PipeClosed`、`Withdrawn`）、`feed_pipes` 寫 ring、renderer 的 IO thread 從 ring 讀（B-1）、`net` 和 `blob:` 給長度、上限和失敗；`Pipe.tla` 加上 ring（第 11 條）；拿掉 `PipeData` 帶位元組的路 | pipe 的位元組不在訊息裡；熱路徑的計數改完；壓力測試照預期；超過上限的載入是網路錯誤 |
| 1c | 量 B-1：`bench.py ipc --against`；容量 512 KiB 和 2 MiB 各量一次；備用的量 | 容量、上限和備用的數字寫進第 8、13 條 |
| 2a | B-2：背後是 ring 的 `Consumer`、直接複製進 buffer 的讀法、`body_collector` 用它 | 收齊的 body 每個位元組複製兩次 |
| 2b | 量 B-2 和驗收，照第 2 條決定留不留 B-2；收尾 | 驗收的數字；第 6 條的判斷 |

## 缺點

- **`ipc` 多一種 region 的用法和新的 `unsafe`**：「出去了還在寫」的 region，第一次有一塊共用記憶體同時被這一端寫、被對方讀。範圍算術靠 Verus，其餘靠不變式、fuzz、Miri 和審查。
- **每條開著的 pipe 佔一塊 region**：沒有空的可以用時要建、封、送 handle、兩邊各 map 一次；用完回到池子，空著的超過備用的量就放掉，所以一陣很多載入過去之後，下一陣又要建。開著的 pipe 多時最多佔到上限（256 MiB，Windows 上是預訂的記憶體），長期留的是備用的量。
- **新的、頁面看得到的失敗**：同時開著的 pipe 超過上限時載入是網路錯誤。machopo 沒有「同時進行中的載入數」的上限（C2），也沒有每個 host 6 條連線，所以這個數由頁面決定；照長度建讓小的 body 不太佔額度，上限高到一般的頁面碰不到（大的 512 條），記在 `docs/limitations.md` 的「網路」。
- **B-2 把串流的讀者的複製搬到讀它的 thread**：`fetch()` 的是 main thread，取代它原本從 `Bytes` 的那一次，次數不變（第 17 條）；2b 量到 `fetch-body` 反而快了 10%。
- **`medium-scripts` 只回到區間重疊**：`perf` 看到 RFC 0215 多的主要是 IO thread，這份拿掉了；驗收時和 RFC 0215 之前區間重疊，但中位數還慢 3%。RFC 0215 看到 main thread 多的約 7.6%，原因不明，這份沒有查（第 6 條）。

## 理由和其他做法

完整的比較在 `details.md` 的「做法的比較」和「ring 的大小和上限」。

- **做法**（第 1 條）：A（每段借池子的一塊 region，Firefox 和 WebKit 在 macOS 上的形狀）回到 RFC 0215 之前的三次，改得最少，但要和 `BigBuffer` 搶池子、每段多一則 `Released`，之後要做 B 時白做。C（不用共用記憶體，直接編進 frame、收的一側不複製就拿走）留著 kernel 的兩次，要動 `core::frame`、`channel` 和每個平台讀的緩衝區，macOS 上不一定做得到。B-2 是唯一做到兩次、沒有 kernel 複製的。
- **分段**（第 2 條）：B-1 是 B-2 的前半，先量 B-1 不多做事；B-2 多的機制量到有差才留，量到 `fetch-body` 快了 10%，留著。
- **退路**（第 4 條）：拿不到 ring 時可以退回今天的 `PipeData` 帶位元組，頁面不會失敗；不留，只有一條路。
- **大小和上限**（第 7、13 條）：一律等於容量（Chromium）在圖片多的頁面上就碰到上限；限條數（Chromium 的 2,700）讓 Browser 最多留約 1.3 GiB（512 KiB）到 5.3 GiB（2 MiB）。用完會縮，所以上限可以高到一般的頁面碰不到，又不長期佔著。

不做的話：RFC 0215 之後所有要整個 body 的載入照舊多兩次使用者空間和兩次 kernel 的複製，`medium-scripts` 停在比改之前慢 5–9%；B2 的上傳也會照這個樣子做。

## 先例

`details.md` 的「各瀏覽器的做法」。照做的：Chromium 的每條 pipe 一塊共用記憶體當 ring、只送數量、讀寫的位置兩邊各自記、建不出來時那個載入失敗（`ERR_INSUFFICIENT_RESOURCES`）。不照做的：Chromium 的兩端都可寫（machopo 的 renderer 只能讀：今天只有 Browser 寫 pipe）、每條新建、關掉就放（machopo 留一點備用重複用）、一律 2 MiB 而且沒有記憶體的預算（machopo 照長度建、有上限，因為沒有 Chromium 的請求數上限）。Firefox 的 HTTP 回應每則最多 128 KiB、超過 64 KiB 的那則新建一塊共用記憶體，WebKit 在 macOS 上每則新建一塊、在 Linux 上放在訊息裡：是 A 的形狀，不選（第 1 條）。Firefox 自己的 `DataPipe` 也是 ring，用在 `nsIInputStream`。

## 已決定的事項

2026-12-15 逐條確認（第 9 到第 14 條是第 1 段開始前定的，第 15、16 條是 1b 開始前定的；第 13 條改了第 3、7 條）：

1. **做法是 B-2**（2026-12-15）：每條 pipe 一塊 region 當 ring，讀的一方直接從 ring 複製到它要的地方。由 renderer 收齊的 body 每個位元組複製兩次，沒有 kernel 的複製；`PipeData` 只帶數量。不選 A（每段借池子的一塊 region，三次）：要和 `BigBuffer` 搶池子、每段多一則 `Released`，之後還是要做 B。不選 B-1 就停（三次）：少的那一次是收齊的一方本來就要做的接成一塊。不選 C（直接編進 frame、收的一側不複製就拿走，兩次加 kernel 兩次）：kernel 的複製和每段一次系統呼叫留著，要動每個平台讀的緩衝區，macOS 的 Mach 訊息不一定做得到。對照（讀原始碼，`details.md`）：Chromium 是 B（`mojo/core/ipcz_driver/data_pipe.cc`），寫的一側預設先寫進暫存區再複製進 ring，所以也是兩次；Firefox 的 HTTP 回應是一則一則的訊息，超過 64 KiB 的那則新建一塊共用記憶體（A 的形狀，但每則新建），它的 `DataPipe` 是 ring、用在 `nsIInputStream`；WebKit 在 macOS 上每則新建一塊、收的一方不複製，在 Linux 上放在訊息裡。
2. **分兩段：先 B-1，量過再 B-2**（2026-12-15）：B-1 是 B-2 的前半（ring、每條 pipe 的 region、`PipeData` 只帶數量、上限和失敗），分開做不多做事。B-2 多的機制（`Consumer` 背後是 ring 的那一種、直接複製進 buffer 的讀法）量到少掉一次複製確實有差才留，不然留在 B-1。不選直接做 B-2：量不到兩者的差，多的機制留不留沒有根據。這是 machopo 自己怎麼排工作，沒有三家的對照。**2b 量過，留 B-2**（2026-12-16）：B-2 對 B-1（`bench.py ipc --against 03948f8e --runs 5`）`fetch-body` 快了 10%、區間不重疊，其他 case 區間重疊；收齊 body 的 `script`、`medium-scripts` 少的那一次複製在時間上看不出來（數字在 `progress.md`）。
3. **ring 用完回到池子重複用，空著的超過備用的量就放掉**（2026-12-15；原本是「到通道結束才放掉」，第 1 段開始前改成留一點備用，第 13 條）：同一條通道的 ring 回到池子，下一條 pipe 用；空著的不用再建、封、送 handle、map，今天的 region 池子也是重複用的。不選每條新建、用完就放（Chromium：`DataPipe::CreatePair` 每次 `UnsafeSharedMemoryRegion::Create`）：每個載入多幾次系統呼叫。不選全部留到通道結束（原本選的）：用過的 ring 一直佔著，最多到上限，上限就不能定高（第 13 條）。
4. **超過上限或建不出 region 的載入失敗，不留退路**（2026-12-15）：頁面看到網路錯誤，走今天送不出去的路（`SendError::Refused` → A1 的 `ReplyRefused`）。`PipeData` 帶位元組的路拿掉，`ipc` 的 pipe 只有一條路。不選超過時退回 `PipeData` 帶位元組（像 `BigBuffer` 沒有空塊時放在訊息裡）：頁面不會因此失敗，但留著兩條路和今天的複製；使用者確認不要退路。對照：Chromium 建不出共用記憶體時 `URLLoader` 以 `ERR_INSUFFICIENT_RESOURCES` 結束（`url_loader.cc`），沒有別的路；Firefox 的 `MessageBufferWriter` 建不出共用記憶體時放回訊息裡。
5. **ring 的範圍算術用 Verus 證明**（2026-12-15）：繞回、切成兩段、寫的不碰還沒讀的。和 `core::fit`、`core::credit` 一樣是 `verus!` 裡跑的程式。不選只靠測試和 fuzz：算錯是寫到對方正在讀的地方，測試只有剛好碰到那個長度和位置才看得到。這是 machopo 自己的驗證方式，三家沒有可以對照的證明。
6. **驗收**（2026-12-15）：`medium-scripts` 回到 RFC 0215 之前（`506a95fc`）的數字（兩邊的 95% 區間重疊或更快），其他 case 和 RFC 0215 做完時（`b00791b2`）比不能變差（區間不重疊算變差）。量不回來時記下結果，renderer 的 main thread 多的約 7.6% 另外查，不在這份。不選在這份裡接著查：這份的範圍是 pipe 的傳輸。量測的方法沒有三家的對照。**2b 驗收過了**（2026-12-16，B-2）：對 `b00791b2` 沒有變差的，`fetch-body`、`medium-scripts` 變快、區間不重疊；`medium-scripts` 對 `506a95fc` 區間重疊（中位數還慢 3%）。數字在 `progress.md`。
7. **ring 照 body 的長度建**（2026-12-15；上限原本是容量 × 128（64 MiB），第 1 段開始前改成 256 MiB，第 13 條）：知道長度的用 `class_len` 放得下的最小的那一種（64 KiB 起，最多到容量），不知道的（沒有 `Content-Length`、壓縮過的）用容量；每個 renderer 同時拿著的 ring 合計有上限（第 13 條），和 `BigBuffer` 的池子分開算。大部分子資源的 body 小、長度知道，64 KiB 以下的 body 同時能開的 pipe 是一律等於容量時的八倍（`details.md` 的「ring 的大小和上限」）。不選一律等於容量、上限 32 MiB（P1）：同時 65 個載入就失敗，圖片多的頁面在一般使用下會壞（machopo 沒有同時的載入數的上限，也沒有每個 host 6 條連線）。不選照 Chromium 限條數（P5）：Browser 最多替一個 renderer 留約 1.3 GiB（512 KiB）到 5.3 GiB，Windows 建時就預訂；同時的載入數的上限是 C2。不選和 `BigBuffer` 的池子一起算：pipe 多的時候把導覽的 body、WebSocket 這些擠到訊息裡。對照：Chromium 每條 pipe 一律 2 MiB（64 位元的桌面平台，`loading_params.cc`），沒有記憶體的預算，間接的上限是每個 process 2,700 個請求（`network_context.h`）；Firefox 的窗口 1 MiB、每則新建；WebKit 沒有看到窗口。
8. **容量在 1c 量過再定**（2026-12-15）：B-1 做好時 512 KiB 和 2 MiB 各量一次 `bench.py ipc`。2 MiB 沒有明顯比較快（區間重疊）就用 512 KiB；比較快就由使用者決定接不接受 2 MiB（上限 256 MiB 時大的 body 同時 128 條；原本寫的「一個 renderer 最多長期留 256 MiB」，第 13 條之後只在那麼多 pipe 同時開著時才佔）。數字定了寫進這一條。對照：Chromium 給回應的 body 的 pipe 在 64 位元的桌面平台是 2 MiB、ChromeOS 和 32 位元是 512 KiB（`loading_params.cc`）；RFC 0215 定 512 KiB 時寫的「照 Chromium」只對了後者。**1c 量過，留 512 KiB**（2026-12-16）：2 MiB 對 512 KiB（B-1，`bench.py ipc --against 03948f8e --runs 5`，只有 body 超過 512 KiB 的三個 case）`fetch-body`、`cookie-round-trip-while-loading` 區間重疊，`script`（8 MiB）慢了 5%、區間不重疊（數字在 `progress.md`）。
9. **ring 用今天的 `Granted` 交過去，`PipeOpened` 帶 region 的編號**（2026-12-15，第 1 段開始前）：新建的 ring 先送 `Granted`（帶 handle，對方記進它的表），重複用的只送 `PipeOpened`。`PipeOpened` 的 `capacity` 拿掉，額度就是那塊的長度。handle 怎麼交、交出去之前不提到它（`Regions.tla` 的 `use_before_grant`）、表怎麼檢查編號，都是 `BigBuffer` 已經在用、驗證過的。不選 `PipeOpened` 新建時自己帶 handle：只在第一次少一則訊息，開 pipe 要多一套收 handle 和檢查的程式，「先交出、再提到」要在 pipe 這邊再做一次。對照（讀原始碼）：Chromium 的 `DataPipe::Serialize` 和 Firefox 的 `DataPipe` 的 `WriteParam(mShmemHandle)` 都讓 handle 跟著 pipe 一起序列化，它們每條 pipe 新建，沒有重複用，所以沒有「只帶編號」；WebKit 沒有 ring。
10. **讀的一端放掉 pipe 時一律送一次 `PipeClosed`，寫的一端收到時把 ring 放回池子**（2026-12-15，第 1 段開始前）：今天的 `PipeCancelled` 改名，讀到結尾的也送。每條 pipe 剛好一則，送的只有一個地方（讀的一端的 `Reporter`），ring 的生命週期就是 pipe 的。代價：每個載入多一則訊息。不選用今天的 `Released` 帶 ring 的編號、由最後讀它的一方送：可以和別的 region 一起批次送，但取消時的 `PipeCancelled` 和 `Released` 可能從不同的 thread 送出，兩則的先後要另外保證，不然正常的 renderer 也會被當成送了壞訊息（寫的一端收到 pipe 還開著的 ring 的 `Released`）；寫的一端也要從編號判斷那塊能不能放回去。對照（讀原始碼）：Chromium 讀的一端關掉 portal，寫的一端看到 `IPCZ_PORTAL_STATUS_PEER_CLOSED`，兩端各自 unmap（`data_pipe.cc`）；Firefox 的 `DataPipe` 關的一端在 port 上送一則帶狀態的訊息（`SetPeerError(..., aSendClosed)`）；WebKit 沒有 ring。
11. **ring 的生命週期放進 `Pipe.tla`**（2026-12-15，第 1 段開始前）：第 10 條讓 ring 的生命週期等於 pipe 的，所以擴充 pipe 的模型，加上「關掉之後才為別的 pipe 寫那塊」。不選擴充 `Regions.tla`：它的一塊 region 放一筆資料，ring 是一條 pipe 寫很多次，`content` 得改寫。不選另寫一份：和 `Pipe.tla` 重複描述 pipe 的訊息。不選不寫模型、只靠 Verus 和 fuzz：Verus 證明的是一條 pipe 裡的位置，ring 什麼時候能給下一條 pipe 是訊息交錯的問題（關掉和最後的 `PipeData` 交錯、結束和關掉交錯），fuzz 只有剛好碰到那個順序才看得到。這是 machopo 自己的驗證方式，三家沒有可以對照的模型。
12. **長度 0 的 body 照樣拿最小的 ring**（2026-12-15，第 1 段開始前）：沒有特例，ring 在 `PipeClosed` 到的時候就回到池子。不選不給 ring（`PipeOpened` 的 region 可以沒有，之後的 `PipeData` 是壞訊息）：多一個分支，只省下一塊很快就回來的 ring。對照：Chromium 連空的 body 也建一條 pipe（`url_loader.cc` 的 `ContinueOnResponseStarted` 不看長度就建，容量照 `GetDataPipeDefaultAllocationSize`；只有 `kURLLoadOptionReadAndDiscardBody` 不建）。
13. **ring 用完會縮，上限拉高到 256 MiB**（2026-12-15，第 1 段開始前；放哪幾塊在 1b 開始前改過）：池子裡空著的 ring 合計超過 8 MiB 時，從最長的放掉、送 `Withdrawn`，到不超過為止（今天 lane 用的訊息，renderer 那一側的處理不分是哪一種 region），所以 Browser 長期替一個 renderer 留的只有正在用的加上 8 MiB。記憶體只在那麼多 pipe 同時開著時才佔，上限因此可以定高：每個 renderer 同時拿著的 ring 合計 256 MiB，容量 512 KiB 時不知道長度或大的 body 同時 512 條、64 KiB 以下的 4,096 條。8 MiB 是起點，1c 量過再調（第 15 條）；**1c 量過，備用留 8 MiB、上限留 256 MiB**（2026-12-16）：全部留著不比較快（第 15 條），容量留 512 KiB（第 8 條），所以上限照舊。**放哪幾塊**：原本寫的是放掉回到池子的那一塊；1a 寫的 `Pool::trim` 從最長的放，1b 開始前確認照程式：新建一塊的成本主要是固定的（建、map、`Granted` 和 `Withdrawn` 兩則訊息）加上 body 碰到的頁，和 ring 多長關係不大，所以同樣的備用量留下的塊數多，下一陣要新建的少；代價是要大的 ring 的（壓縮過的、大的 body）比較常新建。不選放掉回來的那一塊：留下哪幾塊看歸還的順序，沒有理由。三家都沒有池子，沒有可以對照的。為什麼改：照原本的第 3、7 條（全部留到通道結束、上限 64 MiB），不知道長度或大的 body 同時超過 128 條時，之後的載入失敗；壓縮過的回應都算不知道長度（`Content-Length` 是壓縮後的長度），一次載入上百個壓縮過的 script 的網站、一頁幾百張大照片在慢的網路上就會碰到，machopo 沒有每個 host 6 條連線的上限，這些都同時開著。代價：一陣很多載入過去之後，下一陣要重建 ring。不選照原本的（128 條就失敗）：一般的網站碰得到。不選上限用掉一半之後新建的一律最小（64 KiB）：多一條選大小的規則，大的 body 也只能開到約 576 條。不選壓縮過的也照 `Content-Length` 給：拿掉一條規則、壓縮過的 script 不再佔 512 KiB，但大照片照樣 128 條就失敗。不選把每條最大的 ring 縮小（例如 128 KiB）：讀的一方忙的時候能先收的少，`fetch()` 在 main thread 忙時下載比較早停（Chromium 在 64 位元上刻意用比較大的 2 MiB，`kLargerSizeIfPossible`）。不選只把上限拉高、照舊全部留著：一個 renderer 長期佔 256 MiB。不選拿不到 ring 的載入在 Browser 等別條關掉：頁面先發一堆 `fetch()`、等全部的開頭到了才讀 body 時，兩邊互等、永遠卡住。對照：Chromium 每條 pipe 關掉就放、不重複用，沒有記憶體的上限（`data_pipe.cc`、`url_loader.cc`，讀原始碼）；Firefox 和 WebKit 每則大的訊息新建一塊共用記憶體、用完就放（`MessageBufferWriter`、`SharedMemory::copyBuffer`，讀原始碼）。這個做法介於中間：留一點備用重複用，其餘關掉就放。
14. **`ipc` 其他只長不縮的不在這份做，放進「之後的可能」**（2026-12-15：第 1 段開始前決定做其中三個，同一天 1a 量過之後拿掉）：從 `crates/ipc/src` 逐項列出會長、不會縮的（`details.md` 的「只長不縮的」），共五個：Browser 寫給 renderer 的 region 池（`BigBuffer`，每個 renderer 最多 64 MiB）、renderer 寫給 Browser 的 region 池（`BigBuffer` 和 tile 共用，最多 64 MiB）、renderer 之間的 lane（和前一個共用額度）、`endpoint` 編碼訊息的 buffer（`Out.scratch`）、`core::frame` 接起分段的 buffer（`Decoder.partial`），後兩個停在這一端編過或收過最大的一則（最多 128 MiB）。另外兩個一開始就不改（理由在 `details.md`）：送出佇列的格子（只在 renderer 不讀時排得起來，排滿就關掉通道；記在 `docs/limitations.md`）、同一個 process 裡 data pipe 的格子（只活到 pipe 關掉）。
    - **一開始的決定**：這份做三個，Browser 寫的 region 池照第 13 條（空著的超過備用的量就放掉、送 `Withdrawn`），兩個 buffer 照 `core::channel` 已經有的 `SCRATCH_KEPT`（超過 64 KiB 的用完就丟）；renderer 寫的兩種另開一份（哪幾塊空著只有寫的 renderer 知道，要它交還）。
    - **1a 寫了兩個 buffer，量過拿掉**：接收的照 `SCRATCH_KEPT` 寫，一個獨立的 microbenchmark（照 `feed_checked` 的結構，mimalloc）量到有負載時幾乎每次讀都觸發（一次讀進來的 256 KiB 本身就超過 64 KiB），慢 14% 到一倍，改成清空了才放掉，microbenchmark 量起來和一直留著一樣。整條的路用 `bench.py ipc --against b00791b2 --runs 5` 量：其他 case 的區間都重疊，`post-message`（32 MiB 的 `ArrayBuffer`）從 1592.0 變成 1311.5 MiB/s（慢 21%，區間不重疊）。只量 `post-message`、一次拿掉一個：只留接收的慢 14%（1388.3 對 1588.1），只留編碼的慢 7%（1467.9 對 1576.4），兩個都拿掉一樣（1596.0 對 1592.0）。這個 case 沒有空的 region 時 32 MiB 放在訊息裡，放掉了的 buffer 每則都要從頭長一次（配置、複製、page fault）；microbenchmark 的訊息一則接一則，buffer 沒有清空的時候，量不到這種。
    - **拿掉之後**：中途加的都先拿掉，連還沒寫的 Browser 寫的 region 池也是，五個都放進「之後的可能」；這份只有 ring 自己用完會縮（第 13 條）。不選留著接受變慢：放在訊息裡的大訊息是今天會走到的路。不選閒置一段時間才放：多一套計時，這份不需要它。
    - **對照**：Firefox 和 WebKit 的大訊息每則新建一塊、用完就放（讀原始碼）；Chromium 的通道每則訊息照長度新配一塊、讀的 buffer 清空時縮回 4 KiB（`mojo/core/channel.cc` 的 `IpczMessage`、`ReadBuffer::Discard`，讀原始碼），`BigBuffer` 也是每則新建（記得的，沒有讀原始碼）；三家都沒有留著重複用的池子，大訊息的配置是它們每則都付的。
15. **1c 量備用的量時數新建的 ring，並量「全部留著」的對照組**（2026-12-15，1b 開始前；量哪幾個在 1c 開始前改過）：1b 加上 Browser 為每個 renderer 新建和放掉的 ring 的數目，`hot_paths` 的計數測試寫明同一個工作量跑第二輪時新建幾塊；1c 每個 case 數新建的，`medium-scripts` 量全部留著對 8 MiB（臨時改程式量，不留開關，和 B-1 同一次輪流）；全部留著比較快（區間不重疊）才再量 16 MiB。為什麼：兩個 buffer（第 14 條）的教訓是只看時間分不出變慢是哪一個機制，獨立的 microbenchmark 又量不到；新建的數目是確定的，不受雜訊影響。照第 13 條，一陣同時開著的 ring 超過「正在用的加上備用」時，每一陣都重建超過的那些：`small-scripts`（200 個 2 KiB，每個最小的 64 KiB）和 `medium-scripts`（48 個 256 KiB）同時開著的話都超過 8 MiB。**1c 開始前改**：原本三種備用的量（8 MiB、更大的、全部留著）每個 case 都量。開 trace 數過（備用 8 MiB，每個 case 12 個 iteration，開著 trace 的一次）：`small-scripts` 不會 200 個同時開著，新建 84 塊（5.25 MiB）之後不再建；`medium-scripts` 新建 41 塊、放掉 10 塊，一個 iteration 重建不到一塊；其他 case 各一塊。只有 `medium-scripts` 重建，其他 case 三種備用做的事一樣；全部留著是上界，它不比較快，更大的備用也不會。**結果**（2026-12-16）：`medium-scripts` 全部留著對 8 MiB（`bench.py ipc --against 03948f8e --cases medium-scripts --runs 5`）1021.3 對 1008.4 MiB/s，區間重疊；全部留著新建 37 塊、不放，8 MiB 新建 41 塊、放掉 10 塊（各開 trace 一次）。不量 16 MiB，備用留 8 MiB（第 13 條）。不選只看時間（原本的）：看到變慢也說不出是不是重建。不選留一個執行時調備用的開關：只為了量測留機制。對照（讀原始碼）：Chromium 每個載入都新建、關掉就放（`url_loader.cc` 的 `CreateDataPipe`、`data_pipe.cc` 的 `UnsafeSharedMemoryRegion::Create`），Firefox 的 body 在訊息裡、最多 128 KiB 一段，超過 64 KiB 的那一則新建一塊共用記憶體（`nsHttp::kCopyChunkSize`、`MessageBufferWriter`）：重建是它們每個載入（或每段）都付的，是這裡最壞的情況；但這份比的是今天的 machopo，它每個載入都不建。
16. **導覽因為 ring 用完被拒時 commit `ERR_INSUFFICIENT_RESOURCES` 的錯誤頁**（2026-12-15，1b 開始前）：`CommitNavigation` 送不出去而且是 `SendError::Refused` 時，改 commit 那個錯誤頁（`CommittedDocument::error_page`，內容在訊息裡、沒有 pipe）；`Gone` 照今天的 `commit_failed`。其他帶 pipe 的訊息逐條看過，今天就是網路錯誤（「失敗」的表），補測試。為什麼：目標第 4 點是超過或建不出來的載入是網路錯誤，只有導覽是停下來、什麼都沒發生；原本的文件還拿著它的 ring，同一個網站的導覽一直被拒，到它的載入結束為止。錯誤頁取代原本的文件，它的 ring 回來，重新整理就載入得了。不選照今天停下來：見上。對照：Chromium 建不出 data pipe 時 `URLLoader` 以 `ERR_INSUFFICIENT_RESOURCES` 結束（`url_loader.cc`，讀原始碼），導覽的網路錯誤 commit 錯誤頁（記得的，沒有讀原始碼）；Firefox 建不出共用記憶體時退回放在訊息裡（`MessageBufferWriter`，讀原始碼），導覽不因此失敗；WebKit 沒有讀。
17. **串流的讀者也直接從 ring 讀**（2026-12-16，第 2 段開始前）：B-2 的 `Consumer` 背後一律是 ring，讀的人在自己的 thread 上從 ring 複製，`fetch()` 的是 main thread。為什麼：1c 之後量 B-1 的 `fetch-body`（32 MiB 的 `arrayBuffer()`），trace 裡 renderer 的 IO thread 每次從 ring 讀出平均約 260 KiB、95% 超過 64 KiB，main thread 一次從串流拿 64 KiB，拿到的 `Bytes` 是切開的，`Vec::from` 照樣複製（`bytes` 只在獨占、沒切開時接手記憶體）：main thread 今天本來就從 `Bytes` 複製每一段，B-2 換成從 ring 複製，次數不變，IO thread 少一次。`perf`（軟體的取樣、沒有呼叫堆疊）：renderer 的 main thread 約 44% 在 memmove、約 10% 在 memset，renderer 的 IO thread 的時間約 main thread 的十分之一。2b 用 `fetch-body` 對 B-1 量，不能變差。不選串流的讀者留在 B-1（只有 `body_collector` 從 ring 讀）：pipe 到 renderer 時還不知道誰讀它，IO thread 得先替它複製、或兩種讀法並存到讀的時候才定，機制多，換到的只是保留 IO thread 的一次複製。對照：Chromium 的 renderer 由讀的那條 thread 從共用記憶體的 pipe 複製出來（記得的，沒有讀原始碼）；`docs/hot-paths.md` 的 Chromium 的三次（進 pipe、pipe 到 `SharedBuffer`、`SharedBuffer` 到 `DOMArrayBuffer`）和這個一致。

## 待決定

（沒有）

## 之後的可能

- **renderer 開的 pipe 用同一種 ring**（B2 的上傳）：region 由 Browser 建、給 renderer 寫（`create(len, true)`），Browser 讀時照 I3 只複製出來；額度和上限是 B2 的「對端開的 data pipe 在 `ipc` 裡加上限」。
- **每個 renderer 同時進行中的載入數的上限**（C2）：有了之後，ring 的上限可以照條數重新想。
- **`net` 直接寫進 ring**（Chromium 的 `BeginWriteData`，但 Chromium 預設也先寫進暫存區）：hyper 交出來的是 `Bytes`，要換讀法，少一次複製。
- RFC 0215 的「邊收邊處理」。
- **`fetch()` 的 body 交給 script 時少複製**（第 17 條量到的）：`arrayBuffer()` 經過串流，main thread 上每段約三、四次複製（`Bytes` 或 ring 到 `Vec`、`Vec` 到 chunk 的 `ArrayBuffer`（V8 先清成 0）、chunk 接進收集的 `Vec`，最後交出去），`fetch-body` 的 main thread 約 44% 在 memmove、約 10% 在 memset，比 pipe 本身多得多。可以直接從 ring 讀進 chunk 的 backing store、`arrayBuffer()` 在串流沒被 script 碰過時不經過 chunk。這份只管跨 process 的傳輸，不做。
- **`ipc` 其他只長不縮的用完會縮**（第 14 條；清單在 `details.md` 的「只長不縮的」）：Browser 寫給 renderer 的 region 池（每個 renderer 最多 64 MiB）、renderer 寫的 region 池和 lane（哪幾塊空著只有 renderer 知道，要它交還）、編碼和接收訊息的 buffer（停在這一端編過或收過最大的一則，最多 128 MiB）。buffer 用完就放在 1a 量過：放在訊息裡的大訊息每則都要從頭長一次，`post-message` 慢了 21%。要做的話，不能讓每則大訊息都付這個代價（例如閒置一段時間才放、或大的內容不再放進訊息裡）。

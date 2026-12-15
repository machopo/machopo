# RFC 0217：data pipe 的位元組放進共用記憶體的 ring

- 開始日期：2026-12-15
- 狀態：📝 草稿
- 起因：[RFC 0215](../0215-subresource-response-bodies/README.md) 的「已決定的事項」第 4 條和「之後的可能」；[RFC 0203](../0203-process-boundary-roadmap/README.md) 的「之後的可能」（不是路線圖的子 RFC：路線圖不再加新的子 RFC）
- 細節：[`details.md`](details.md)（今天的程式、RFC 0215 驗收時量到的、Chromium、Firefox、WebKit 的做法）

## 摘要

跨 process 的 data pipe 的位元組不再放在通道上的訊息裡：開 pipe 時 Browser 給那條 pipe 一塊共用記憶體（region），當成 ring 用，位元組寫在裡面，訊息只帶「寫了幾個」「讀了幾個」（Chromium 的做法）。renderer 拿到的 mapping 只能讀。讀的一方直接從 ring 複製到它要的地方，由 renderer 收齊的 body 每個位元組從複製四次加上 kernel 的兩次，變成兩次。ring 用完留著給下一條 pipe，照 body 的長度選大小，每個 renderer 有上限，超過或建不出來的載入是網路錯誤，沒有退回訊息的路。分兩段：先讓 renderer 的 IO thread 從 ring 讀（B-1），量過再讓讀的一方直接讀（B-2）。

## 動機

RFC 0215 之後，要整個 body 的載入都走 data pipe，而 machopo 的 data pipe 跨 process 時，位元組是控制通道上的訊息（`details.md` 的「今天的程式」）：每段放進訊息、放進 frame、經過 kernel、從 frame 讀出來，renderer 收齊時再接一次。RFC 0215 驗收時 `medium-scripts`（48 個 256 KiB 的 script）比改之前慢 5–9%，兩次都在 95% 區間之外；`perf` 看到多的 CPU 主要在兩邊 IO thread 的 memmove，正是這幾次複製（`details.md` 的「RFC 0215 驗收時量到的」）。RFC 0215 的第 4 條接受這個差，ring 留到這一份。

### 目標

1. 跨 process 的 pipe 的位元組不經過訊息：放在 Browser 給那條 pipe 的 region 裡，訊息只帶數量。
2. 由 renderer 收齊的 body，每個位元組在使用者空間複製兩次（寫進 ring、收齊時讀出來），沒有 kernel 的複製（和 Chromium 一樣）。
3. `medium-scripts` 回到 RFC 0215 之前的數字，其他 case 不比 RFC 0215 做完時差（第 6 條）。
4. Browser 為 ring 留的共用記憶體有上限；超過或建不出來的載入是網路錯誤（第 4 條）。
5. ring 的範圍算術有 Verus 證明（第 5 條），新的 `unsafe` 和不變式寫進 `crates/ipc/soundness.md`。

### 不在範圍內

- **renderer 開的 pipe**（`fetch()` 和 XHR 上傳的 body）：RFC 0203 路線圖的 B2。這份只有 Browser 往 renderer 的 pipe（今天只有這個方向），ring 的型別不寫死方向，B2 用得上（「之後的可能」）。
- **每個 renderer 同時進行中的載入數**：路線圖的 C2（第 7 條不選的那一個）。
- **renderer 的 main thread 多的約 7.6%**（`details.md`）：這份量不回來時另外查（第 6 條）。
- **`--single-process`**：兩端在同一個 process，pipe 本來就不複製，不變。
- **region 其他的用法**：`BigBuffer`、`SharedBuffer`、lane 不變。
- **邊收邊處理**：RFC 0215 的「之後的可能」。

### 預計解決的 `docs/limitations.md` 條目

無：這份改的是複製的次數，在 `docs/hot-paths.md` 的「子資源」那幾列。做完時會多一條限制（「缺點」的第 3 點）。

### 和其他 RFC 的先後

B2 也改 `crates/ipc/src/data_pipe.rs` 和 `endpoint`：這份排在 B2 之前（RFC 0215 的「之後的可能」也這樣建議），B2 直接用這份的 ring。

## 設計概要

給網頁的作者：看不出差別。只有一個新的失敗：同一個 renderer 同時開著的 pipe 用完 ring 的上限時（照第 7、8 條的起點，不知道長度或大的 body 同時超過 128 條），之後的載入是網路錯誤（Chromium 在一個 process 同時進行中的請求超過 2,700 個時也是網路錯誤）。

給之後改這部分程式的人：

- **開 pipe**：Browser 從那條通道的 ring 池子拿一塊 region（照 body 的長度選大小，第 7 條），讓它跟著開 pipe 的訊息過去；renderer map 成只能讀的（`create(len, false)`，`soundness.md` 的 K2）。拿不到時 pipe 不開，帶著它的那則訊息送不出去（`SendError::Refused`），上層照今天送不出去的路變成網路錯誤（第 4 條）。
- **寫**：Browser 的 IO thread 照額度（`core::credit`，今天的）把來源的位元組寫進 ring 的空的那一段（繞回時分兩段），送 `PipeData`，只帶寫了幾個。讀寫的位置兩邊各自從數量算，不放在共用記憶體裡（Chromium 也是）。
- **讀**：第 1 段（B-1）renderer 的 IO thread 收到 `PipeData` 時從 ring 複製成 `Bytes`、寫進 renderer 這一側的 pipe，上面的程式不改；第 2 段（B-2）讀的一方直接從 ring 讀，收齊的一方複製進它的 body。讀了多少照今天送 `PipeRead`。
- **還**：pipe 結束、讀的一方放掉之後，ring 回到池子，下一條 pipe 用（第 3 條）。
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
- **生命週期**：開 pipe 時拿出來，到讀的一方放掉為止都屬於那條 pipe；這段期間寫的一端寫空的那一段，讀的一端讀有資料的那一段。之後回到池子（第 3 條）。這是 `ipc` 第一次有「出去了還在寫」的 region：今天的規則（`soundness.md` 的 I10）是出去了就不再寫。新增一條不變式：寫的一端只寫 `core::ring` 說空的那幾段，只經過指標複製（和 `Pool::put` 一樣），不把 region 借成 slice；對方的 mapping 只能讀（K2）。
- **讀的一端**：ring 在它的表裡（`Table`），讀時照 I3 只複製出來（`copy_out`），位置和長度照 G1 檢查。renderer 信任 Browser（I5），但不靠它：讀的程式和讀任何對方寫的 region 是同一份。

### 訊息（`core::control`）

- **開 pipe**：要告訴對方 pipe 用哪一塊 region。新建的 region 的 handle 怎麼跟過去、重複用的只帶編號，格式在第 1 段開始前定（「待決定」）。
- **`PipeData`**：只帶編號和數量。數量超過額度是壞訊息（今天的 `PipeOverrun`）。
- **`PipeRead`、`PipeEnded`、`PipeCancelled`**：不變。對方說讀了的比寫的多，照舊是 `PipeOverRead`。
- **ring 放回池子**：讀的一方放掉 pipe（讀完或不要了）之後要告訴寫的一端那塊可以再用。用今天的 `Released` 還是新的訊息，第 1 段開始前定。對方還一塊不是它的、或還在用的，是壞訊息（今天的 `RegionNotOut`、`UnknownRegion`）。

### 寫的一端（`endpoint` 的 `feed_pipes`）

照今天的順序：額度有多少就從來源讀多少，寫進 ring（新的 copy span `ipc::CopyToRing`），一輪裡寫進同一條 pipe 的合成一則 `PipeData`。`MAX_PIPE_CHUNK` 拿掉：它限制的是一則訊息裡的位元組，位元組不在訊息裡了。

### ring 的大小和上限（第 7、8 條）

- **長度**：`Consumer` 帶著 body 的長度（知道的話）：`net` 在有 `Content-Length` 而且不解壓縮 body 時給，`blob:` 給 blob 的大小；壓縮過的回應的 `Content-Length` 是壓縮後的長度，當成不知道。開 pipe 時 ring 的大小是 `class_len`（64 KiB 起每次加倍）放得下長度的最小的那一種，不超過容量；不知道長度的用容量。pipe 的額度（`PipeOpened` 的容量、`core::credit` 的 `capacity`）就是 ring 的長度，所以 body 放得進它的 ring 時，寫的一端從頭到尾不用等 `PipeRead`。
- **上限**：每個 renderer 的 ring 合計最多「容量 × 128」，讓不知道長度或大的 body 同時至少能開 128 條。起點是容量 512 KiB、上限 64 MiB（`details.md` 的 P2），1c 量完再定（第 8 條）。
- 長度 0 的 body 要不要 ring：第 1 段定（「待決定」）。

### 失敗（第 4 條）

拿不到 ring（超過上限，或平台建不出 region）時，`open_pipe` 回 `SendError::Refused`（今天 pipe 的編號用完時也是），帶著那個 `Consumer` 的訊息送不出去。上層今天就有送不出去的路：子資源、同步 XHR、worker 的主 script 的回答由 A1 的 `Responder` 改送 `RequestFailure::ReplyRefused`，頁面看到網路錯誤；導覽的 `CommitNavigation` 送不出去時，導覽像 commit 之前被放棄的一樣停下來（`WebContents::commit_failed`），頁面留在原本的文件，不是錯誤頁（Chromium 是 `ERR_INSUFFICIENT_RESOURCES` 的錯誤頁）。第 1 段逐條確認每一種帶 pipe 的訊息走到哪裡（「待決定」）。沒有退回訊息的路。

### 讀的一端

- **第 1 段（B-1）**：renderer 的 IO thread 收到 `PipeData` 時，從 ring 複製那幾個位元組成一個 `Bytes`（新的 copy span `ipc::CopyFromRing`），寫進 renderer 這一側的 pipe（今天的 `Producer::try_write`）。讀的一方和 `PipeRead` 都和今天一樣。
- **第 2 段（B-2）**：renderer 這一側的 `Consumer` 多一種背後是 ring 的：`PipeData` 只延長可讀的數量、叫醒 `watch`；`read` 從 ring 複製成 `Bytes`；新的讀法把位元組直接複製進呼叫的人給的 buffer，`body_collector` 用它接成一塊（今天的 `extend_from_slice` 那一次）。讀了多少照 `ReadReport` 送 `PipeRead`，從讀的那條 thread 送（`Sender::send` 哪條 thread 都可以）。串流的 `fetch()` 的複製在讀它的 thread 上：會不會讓 main thread 多做事，第 2 段開始前查（「待決定」）。

### 平台

用今天的 `Platform::create(len, false)`：三個平台都已經交出只能讀的 handle，不預計加平台的程式。Windows 建 region 時就預訂整塊（`crates/ipc/README.md` 的 `platform::windows::memory`）。

### 測試

- **證明**：`core::ring` 的 Verus 證明（`test.py ipc verus`）；`core::fit`、`core::credit` 照舊。
- **模型**：`crates/ipc/tla/Pipe.tla` 數的是數量，不分位元組，不變；ring 的 region 的生命週期要不要進模型（`Regions.tla`），第 1 段開始前定（「待決定」）。
- **單元測試和 Miri**：`core::ring`、ring 的池子（拿、寫、還、超過上限）；`test.py ipc miri`。
- **fuzz**：`pipe`、`endpoint`、`region` 三個 fuzzer 加上 ring：不被信任的讀的一端亂送 `PipeRead`、亂還 ring、在任何時候取消，結果只能是照規則或壞訊息，寫的一端不寫到 ring 的還沒讀的那一段。
- **跨 process**：renderer 寫不了 ring（`process_channel.rs`、`pipe_in_message.rs`）；`--single-process` 不變。
- **熱路徑**：`docs/hot-paths.md` 的計數測試（`crates/shell/tests/it/hot_paths.rs`）改成 ring 的複製和訊息數。
- **壓力測試**（`test.py boundary`）：整套照舊；加一個情境：測試裡把上限調小，超過的載入是網路錯誤、Browser 留的不超過上限。
- **量測**：`bench.py ipc` 全部的 case，`--against` RFC 0215 做完時（`b00791b2`）；`medium-scripts` 另外和 RFC 0215 之前（`506a95fc`）比（第 6 條）；1c 比容量 512 KiB 和 2 MiB（第 8 條）。
- **WPT**：在本機跑 `fetch/`、`xhr/`、`workers/`、`html/semantics/scripting-1/`、`FileAPI/`。
- **mutation test**：每一步的新行為。
- `crates/ipc/soundness.md`：新的 `unsafe` 和不變式（`core/region.rs` 寫 ring 的地方）；只能靠審查的寫進 `docs/test-gaps.md`。

### 分階段

| 段 | 內容 | 做完時看得到的 |
| --- | --- | --- |
| 1a | `core::ring`（Verus）、ring 的池子和生命週期、寫 ring 的 `unsafe` 和 `soundness.md`；單元測試、Miri、fuzz | 核心的測試和證明過；行為不變 |
| 1b | 訊息、`feed_pipes` 寫 ring、renderer 的 IO thread 從 ring 讀（B-1）、`net` 和 `blob:` 給長度、上限和失敗；拿掉 `PipeData` 帶位元組的路 | pipe 的位元組不在訊息裡；熱路徑的計數改完；壓力測試照預期；超過上限的載入是網路錯誤 |
| 1c | 量 B-1：`bench.py ipc --against`；容量 512 KiB 和 2 MiB 各量一次 | 容量和上限的數字寫進第 8 條 |
| 2a | B-2：背後是 ring 的 `Consumer`、直接複製進 buffer 的讀法、`body_collector` 用它 | 收齊的 body 每個位元組複製兩次 |
| 2b | 量 B-2 和驗收，照第 2 條決定留不留 B-2；收尾 | 驗收的數字；第 6 條的判斷 |

## 缺點

- **`ipc` 多一種 region 的用法和新的 `unsafe`**：「出去了還在寫」的 region，第一次有一塊共用記憶體同時被這一端寫、被對方讀。範圍算術靠 Verus，其餘靠不變式、fuzz、Miri 和審查。
- **每條開著的 pipe 佔一塊 region**：第一次用到時要建、封、送 handle、兩邊各 map 一次；用完留著，所以最多「上限」那麼多共用記憶體長期替一個 renderer 留著，直到通道結束（Windows 上是預訂的記憶體）。
- **新的、頁面看得到的失敗**：同時開著的 pipe 超過上限時載入是網路錯誤。machopo 沒有「同時進行中的載入數」的上限（C2），所以這個數由頁面決定；照長度建讓小的 body 不太佔額度，但做完時要記進 `docs/limitations.md`。
- **B-2 把串流的讀者的複製搬到讀它的 thread**：`fetch()` 的是 main thread（「待決定」）。
- **不保證量得回來**：`perf` 看到多的主要是 IO thread，但 `medium-scripts` 的吞吐量可能受 main thread 限制，main thread 多的 7.6% 原因不明（第 6 條）。

## 理由和其他做法

完整的比較在 `details.md` 的「做法的比較」和「ring 的大小和上限」。

- **做法**（第 1 條）：A（每段借池子的一塊 region，Firefox 和 WebKit 在 macOS 上的形狀）回到 RFC 0215 之前的三次，改得最少，但要和 `BigBuffer` 搶池子、每段多一則 `Released`，之後要做 B 時白做。C（不用共用記憶體，直接編進 frame、收的一側不複製就拿走）留著 kernel 的兩次，要動 `core::frame`、`channel` 和每個平台讀的緩衝區，macOS 上不一定做得到。B-2 是唯一做到兩次、沒有 kernel 複製的。
- **分段**（第 2 條）：B-1 是 B-2 的前半，先量 B-1 不多做事；B-2 多的機制量到有差才留。
- **退路**（第 4 條）：拿不到 ring 時可以退回今天的 `PipeData` 帶位元組，頁面不會失敗；不留，只有一條路。
- **大小和上限**（第 7 條）：一律等於容量（Chromium）在圖片多的頁面上就碰到上限；限條數（Chromium 的 2,700）讓 Browser 最多留約 1.3 GiB（512 KiB）到 5.3 GiB（2 MiB）。

不做的話：RFC 0215 之後所有要整個 body 的載入照舊多兩次使用者空間和兩次 kernel 的複製，`medium-scripts` 停在比改之前慢 5–9%；B2 的上傳也會照這個樣子做。

## 先例

`details.md` 的「各瀏覽器的做法」。照做的：Chromium 的每條 pipe 一塊共用記憶體當 ring、只送數量、讀寫的位置兩邊各自記、建不出來時那個載入失敗（`ERR_INSUFFICIENT_RESOURCES`）。不照做的：Chromium 的兩端都可寫（machopo 的 renderer 只能讀：今天只有 Browser 寫 pipe）、每條新建（machopo 留著重複用）、一律 2 MiB 而且沒有記憶體的預算（machopo 照長度建、有上限，因為沒有 Chromium 的請求數上限）。Firefox 的 HTTP 回應每則最多 128 KiB、超過 64 KiB 的那則新建一塊共用記憶體，WebKit 在 macOS 上每則新建一塊、在 Linux 上放在訊息裡：是 A 的形狀，不選（第 1 條）。Firefox 自己的 `DataPipe` 也是 ring，用在 `nsIInputStream`。

## 已決定的事項

2026-12-15 逐條確認：

1. **做法是 B-2**（2026-12-15）：每條 pipe 一塊 region 當 ring，讀的一方直接從 ring 複製到它要的地方。由 renderer 收齊的 body 每個位元組複製兩次，沒有 kernel 的複製；`PipeData` 只帶數量。不選 A（每段借池子的一塊 region，三次）：要和 `BigBuffer` 搶池子、每段多一則 `Released`，之後還是要做 B。不選 B-1 就停（三次）：少的那一次是收齊的一方本來就要做的接成一塊。不選 C（直接編進 frame、收的一側不複製就拿走，兩次加 kernel 兩次）：kernel 的複製和每段一次系統呼叫留著，要動每個平台讀的緩衝區，macOS 的 Mach 訊息不一定做得到。對照（讀原始碼，`details.md`）：Chromium 是 B（`mojo/core/ipcz_driver/data_pipe.cc`），寫的一側預設先寫進暫存區再複製進 ring，所以也是兩次；Firefox 的 HTTP 回應是一則一則的訊息，超過 64 KiB 的那則新建一塊共用記憶體（A 的形狀，但每則新建），它的 `DataPipe` 是 ring、用在 `nsIInputStream`；WebKit 在 macOS 上每則新建一塊、收的一方不複製，在 Linux 上放在訊息裡。
2. **分兩段：先 B-1，量過再 B-2**（2026-12-15）：B-1 是 B-2 的前半（ring、每條 pipe 的 region、`PipeData` 只帶數量、上限和失敗），分開做不多做事。B-2 多的機制（`Consumer` 背後是 ring 的那一種、直接複製進 buffer 的讀法）量到少掉一次複製確實有差才留，不然留在 B-1。不選直接做 B-2：量不到兩者的差，多的機制留不留沒有根據。這是 machopo 自己怎麼排工作，沒有三家的對照。
3. **ring 用完留著重複用**（2026-12-15）：同一條通道的 ring 回到池子，下一條 pipe 用，到通道結束才放掉。第一次之後不用再建、封、送 handle、map；今天的 region 池子也是重複用的。代價是用過的 ring 一直佔著，最多到上限（第 7 條）。不選每條新建、用完就放（Chromium：`DataPipe::CreatePair` 每次 `UnsafeSharedMemoryRegion::Create`）：每個載入多幾次系統呼叫。閒置的 ring 要不要放掉，1c 看（「待決定」）。
4. **超過上限或建不出 region 的載入失敗，不留退路**（2026-12-15）：頁面看到網路錯誤，走今天送不出去的路（`SendError::Refused` → A1 的 `ReplyRefused`）。`PipeData` 帶位元組的路拿掉，`ipc` 的 pipe 只有一條路。不選超過時退回 `PipeData` 帶位元組（像 `BigBuffer` 沒有空塊時放在訊息裡）：頁面不會因此失敗，但留著兩條路和今天的複製；使用者確認不要退路。對照：Chromium 建不出共用記憶體時 `URLLoader` 以 `ERR_INSUFFICIENT_RESOURCES` 結束（`url_loader.cc`），沒有別的路；Firefox 的 `MessageBufferWriter` 建不出共用記憶體時放回訊息裡。
5. **ring 的範圍算術用 Verus 證明**（2026-12-15）：繞回、切成兩段、寫的不碰還沒讀的。和 `core::fit`、`core::credit` 一樣是 `verus!` 裡跑的程式。不選只靠測試和 fuzz：算錯是寫到對方正在讀的地方，測試只有剛好碰到那個長度和位置才看得到。這是 machopo 自己的驗證方式，三家沒有可以對照的證明。
6. **驗收**（2026-12-15）：`medium-scripts` 回到 RFC 0215 之前（`506a95fc`）的數字（兩邊的 95% 區間重疊或更快），其他 case 和 RFC 0215 做完時（`b00791b2`）比不能變差（區間不重疊算變差）。量不回來時記下結果，renderer 的 main thread 多的約 7.6% 另外查，不在這份。不選在這份裡接著查：這份的範圍是 pipe 的傳輸。量測的方法沒有三家的對照。
7. **ring 照 body 的長度建，上限是容量 × 128**（2026-12-15）：知道長度的用 `class_len` 放得下的最小的那一種（64 KiB 起，最多到容量），不知道的（沒有 `Content-Length`、壓縮過的）用容量；每個 renderer 的 ring 合計最多容量 × 128，和 `BigBuffer` 的池子分開算，讓不知道長度或大的 body 同時至少能開 128 條，容量變大時這個數不變少。大部分子資源的 body 小、長度知道，64 KiB 以下的 body 同時能開的 pipe 是一律等於容量時的十六倍（`details.md` 的 P1、P2）。不選一律等於容量、上限 32 MiB（P1）：同時 65 個載入就失敗，圖片多的頁面在一般使用下會壞（machopo 沒有同時的載入數的上限，也沒有每個 host 6 條連線）。不選照 Chromium 限條數（P5）：Browser 最多替一個 renderer 留約 1.3 GiB（512 KiB）到 5.3 GiB，Windows 建時就預訂；同時的載入數的上限是 C2。不選和 `BigBuffer` 的池子一起算：pipe 多的時候把導覽的 body、WebSocket 這些擠到訊息裡。對照：Chromium 每條 pipe 一律 2 MiB（64 位元的桌面平台，`loading_params.cc`），沒有記憶體的預算，間接的上限是每個 process 2,700 個請求（`network_context.h`）；Firefox 的窗口 1 MiB、每則新建；WebKit 沒有看到窗口。
8. **容量在 1c 量過再定**（2026-12-15）：B-1 做好時 512 KiB 和 2 MiB 各量一次 `bench.py ipc`。2 MiB 沒有明顯比較快（區間重疊）就用 512 KiB、上限 64 MiB（P2）；比較快就由使用者決定接不接受 2 MiB、上限 256 MiB（P4，一個 renderer 最多長期留 256 MiB）。數字定了寫進這一條。對照：Chromium 給回應的 body 的 pipe 在 64 位元的桌面平台是 2 MiB、ChromeOS 和 32 位元是 512 KiB（`loading_params.cc`）；RFC 0215 定 512 KiB 時寫的「照 Chromium」只對了後者。

## 待決定

第 1 段開始前：

- **開 pipe 時 ring 怎麼過去**：新建的 region 用今天的 `Granted` 先給、還是開 pipe 的訊息自己帶 handle；重複用的只帶編號。
- **ring 放回池子的訊息**：用今天的 `Released`，還是新的一則。讀完（`PipeEnded` 之後讀到結尾）和不要了（`PipeCancelled`）兩種都要。
- **ring 的生命週期要不要進模型**：擴充 `Regions.tla`，或在 `Pipe.tla` 加上 ring 屬於哪條 pipe。
- **長度 0 的 body**：要不要 ring（不要的話 pipe 開了就結束）。

第 1 段做的時候：

- **每一種帶 pipe 的訊息送不出去時頁面看到什麼**：子資源（`ResourceResponseHead`）、同步 XHR（`SyncResourceResponse`）、dedicated worker（`DedicatedWorkerScript`）和 shared worker 的主 script、讀 blob（`ReadStarted`）逐條確認是網路錯誤、補測試；導覽（`CommitNavigation`）今天是停下來、留在原本的文件，要不要改成錯誤頁（Chromium）在這時定。

1c：

- **容量和上限的數字**（第 8 條）。
- **閒置的 ring 要不要放掉**：用完留著的量多大、要不要過一段時間放掉超過某個量的。

第 2 段開始前：

- **串流的讀者的複製**：`fetch()` 讀 ring 時在 main thread 上複製，會不會比今天多做事（今天 main thread 拿到的是 IO thread 複製好的 `Bytes`）；量 `fetch-body`，看要不要讓串流的讀者留在 B-1 的讀法。

## 之後的可能

- **renderer 開的 pipe 用同一種 ring**（B2 的上傳）：region 由 Browser 建、給 renderer 寫（`create(len, true)`），Browser 讀時照 I3 只複製出來；額度和上限是 B2 的「對端開的 data pipe 在 `ipc` 裡加上限」。
- **每個 renderer 同時進行中的載入數的上限**（C2）：有了之後，ring 的上限可以照條數重新想。
- **`net` 直接寫進 ring**（Chromium 的 `BeginWriteData`，但 Chromium 預設也先寫進暫存區）：hyper 交出來的是 `Bytes`，要換讀法，少一次複製。
- RFC 0215 的「邊收邊處理」。

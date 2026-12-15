# RFC 0215：子資源的回應

- 開始日期：2026-12-15
- 狀態：👍 已接受：2026-12-15
- 路線圖：[RFC 0203](../0203-process-boundary-roadmap/README.md) 的 B1（`roadmap.md` 的「軌道 B：大的資料怎麼走」）；依賴 A1（[RFC 0211](../0211-request-results-and-budgets/README.md)）和 K2（[RFC 0205](../0205-boundary-stress-suite/README.md)）
- 細節：[`details.md`](details.md)（今天的程式、改之前的基準，和 Chromium、Firefox、WebKit 的做法）

## 摘要

要整個 body 的載入（script、stylesheet、圖片、字型、同步 XHR、worker 的 script 和 `importScripts`、`blob:` 的載入和導覽）不再由 Browser 收齊、放進一則訊息：Browser 讀到 body 的結尾或讀滿一個門檻就停，到齊的小 body 照舊跟著回應的開頭一則訊息送，其餘的開頭跟著回應送、剩下的走 data pipe。renderer 在位元組到的地方（renderer 的 IO thread）把 pipe 收齊，收完再一次交給要它的 thread，同步的等待也一樣，所以 main thread 忙的時候下載不停，等的那一方拿到的和今天一樣是整個 body。renderer 收齊時每個載入有上限，超過的是網路錯誤。回應的開頭、body、結束和取消怎麼交錯都不會卡住或漏掉，有一個 TLA+ 模型。

## 動機

RFC 0203 的規則 1（一則訊息有上限，大的內容不放在訊息裡）和 3（Browser 替 renderer 留的有預算），路線圖這一層的選擇「Browser 不替伺服器收齊 body」（它的「已決定的事項」第 6 條，「詳細設計」的第 5 點）。A1 做完之後（`details.md` 的「今天的程式」）：

- Browser 收齊整個 body：收的時候在 Browser 佔 body 的約 3.5 倍（一塊一塊收的、接成一塊的、編進訊息的），A1 的預算讓它停在一則訊息放得下的量（128 MiB）和每個 renderer 256 MiB，超過的載入失敗。
- 所以 128 MiB 以上的 `<script>`、`<img>`、同步 XHR、`importScripts`、`fetch()` 讀 `blob:` URL 都是網路錯誤；Chromium 都成功。
- 好幾個大的 body 同時排在給同一個 renderer 的佇列裡，合計超過 256 MiB 時通道關掉、renderer 被結束（記成佇列滿）：同時載入 8 個 120 MiB 的 `<img>` 就會。
- 頁面不要了的載入（文件離開、元素移除），Browser 照樣收到一則訊息放得下的量為止。

### 目標

1. 要整個 body 的載入，body 不在 Browser 裡收齊：Browser 替一個載入留的不超過一個門檻（data pipe 的容量），和走串流的載入一樣。
2. 大的 body 載入成功（到 renderer 這一側的上限為止），頁面看到的和 Chromium 一樣；放不進一則訊息不再是失敗的原因。
3. 大的 body 不再讓 renderer 因為佇列滿被結束：pipe 一段最多 64 KiB，有流量控制。
4. main thread 或 worker 的 thread 忙的時候，它的下載不停。
5. 小的子資源不變慢：訊息數、main thread 的 task 數和複製次數不比今天多（`docs/hot-paths.md` 的計數測試守著），吞吐量不比今天差（`bench.py ipc`）。
6. 協定有一個 TLA+ 模型，模型的不變式同時是 debug build 的斷言。

### 不在範圍內

- **renderer 送給 Browser 的大內容**（`fetch()` 和 XHR 的上傳、`createObjectURL()`）：B2。
- **取消**：文件離開、元素移除時取消子資源是 A3；這份做完之後，renderer 放掉 pipe 就會讓 Browser 停（今天 `fetch()` 就是這樣），但「什麼時候放掉」留給 A3。
- **data pipe 換成共用記憶體的 ring**：改之前的基準（`details.md` 的「基準（改之前）」）裡走 pipe 的 `fetch()` 比 Chrome 快，pipe 不是瓶頸；驗收時照 RFC 0203 的第 21 條量兩個分頁互相拖累的情況，量到有差再另開。
- **renderer 自己的記憶體**：同時收很多個大的 body 時 renderer 合計用多少，不在 RFC 0203 的範圍（`roadmap.md` 的「做完之後還留著的」）。
- **`WebSocket` 的訊息**（B3）、renderer 之間的訊息（B4）、給 Viz 的像素（B5）。
- **一則訊息和佇列的上限**：照 RFC 0203 的第 6 條留著當最後的防線。

### 預計解決的 `docs/limitations.md` 條目

- 「網路」的「不走串流的載入……由 Browser 收齊整個 body」：拿掉載入的部分；上傳（B2）和 `WebSocket`（B3）的部分留著。
- 「網路」的「放不進一則訊息（128 MiB）的內容是網路錯誤」：拿掉 `<script>`、`<img>`、同步 XHR、`importScripts`、`fetch()` 讀 `blob:` URL；上傳和 `postMessage` 的留著。
- 「隔離」的「頁面的內容能讓 Browser 的記憶體沒有上限地長」：拿掉不走串流的載入。
- 「隔離」的「正常的頁面會讓 renderer 被 Browser 結束的情況」的 (1)：拿掉同時載入好幾個大的 `<img>`；`BroadcastChannel` 的留著（B4）。

## 設計概要

給網頁的作者：300 MiB 的 `<script>`、200 MiB 的 `<img>` 和同步 XHR、worker 的 200 MiB 的 script 照常載入（Chromium 也是）；一個 body 超過 renderer 這一側的上限時，那個載入是網路錯誤（`<script>`、`<img>` 的 `error`，同步 XHR 和 `importScripts` 的 `NetworkError`）。

給之後改這部分程式的人：

- **Browser**：要整個 body 的載入和串流的載入走同一個 `net` 的載入。`net` 讀到結尾或讀滿門檻時交出回應：讀到結尾的照舊一則訊息帶著整個 body；讀滿的帶著讀到的開頭和其餘的 data pipe，之後一則「結束」。Browser 留的不超過門檻，記在 A1 的預算表上，交出去就還。
- **renderer**：「收齊」的那一方在 renderer 的 IO thread（訊息和 pipe 的位元組都在那裡到；`--single-process` 時在寫 pipe 的那條 thread）。它把 pipe 的每一段收下來（不複製，留著收到的那幾塊），pipe 讀完而且「結束」也到了，才把整個回應一次交給要它的 thread，形式和今天一樣（`LoadResult`）。所以 main thread、worker 的 thread 和同步的等待都不知道 body 是怎麼來的。
- **上限**：一個 body 在 renderer 收到上限就停、放掉 pipe（Browser 跟著停），交出去的是網路錯誤。
- **失敗**：回應的開頭之後才失敗（連線斷了、超過上限、Browser 的回答被丟掉）都在收齊的那一方變成整個載入的失敗，等的一方只看到一次結果。

## 詳細設計

### 第 1 段：模型、協定和 Browser 這一側

- **模型**（`crates/protocol/tla/`，`test.py tla` 跑）：Browser 的載入（讀到結尾或門檻、交出回應、pipe、結束或失敗）、A1 的回答被丟掉時的失敗、renderer 收齊的一方（讀、上限、放掉 pipe）和通道斷掉；用 `ipc` 的 `Pipe` 模型的 pipe。不變式：等的一方剛好得到一次結果；收齊的一方交出去的長度是 Browser 寫的長度、不超過上限；Browser 在交出回應之前留的不超過門檻。活性：Browser 和通道還在時每個載入都結束；renderer 放掉 pipe 之後 Browser 的載入結束。
- **協定**：要整個 body 的載入用自己的訊息（不和 `fetch()` 的 `ResourceResponseHead` 混用），讓 renderer 的 IO thread 不查表就知道要收齊：讀到結尾的照舊是 `ResourceResponse`、`SyncResourceResponse` 等；讀滿的是開頭、pipe 和結束兩則。訊息的形狀在這一段定。
- **`net`**：一種新的載入方式「讀到結尾或門檻」：讀到結尾的交出整個回應（今天的 `collect`，上限換成門檻）；讀滿的交出 head、讀到的開頭和其餘的 pipe（今天的 `stream_body`），之後交出結束。門檻是 data pipe 的容量（512 KiB，「已決定的事項」第 1 條）。
- **Browser**：`fetch_for_renderer` 不走串流的載入改走它；`HeldLoad` 的回答一方在開頭和結束兩則之間照 A1 的規則（開頭被拒時那個載入失敗，回答被丟掉時送失敗）。

### 第 2 段：renderer 收齊

- **收齊的一方**：在 `deliver_locally`（renderer 的 IO thread，`--single-process` 時是送的 thread）收到開頭時拿走 pipe，`watch` pipe，每次可讀就讀到空（`Read::Data` 是收到的那一塊，不複製），記下長度；pipe 讀完而且結束到了，把開頭和那幾塊接成今天的 `LoadResult`，照今天的路交給 main thread、worker 的 thread 或同步等的那一方。只有結束、沒有 pipe 的失敗直接交出失敗。
- **上限**：每個載入 1 GiB（「已決定的事項」第 3 條），超過時放掉 pipe、交出網路錯誤；接起來的時候配置失敗也是網路錯誤（`try_reserve`），不讓 renderer 結束。
- **接起來在哪裡**：IO thread 只收下那幾塊，接成一塊的那次複製在拿到它的 thread 上做（或交給不需要連續記憶體的解碼），IO thread 上沒有和 body 大小成正比的工作。
- **DevTools**：Network 的 `dataReceived` 和 `getResponseBody` 照今天整個 body 來的時候記。

### 第 3 段：同步的等待和 worker 的 script

- **main thread 的同步 XHR**：Browser 照舊自己跟著轉址；回答變成開頭、pipe 和結束，收齊的一方收完才叫醒等的 main thread（今天 `SyncResourceResponse` 直接交給等的一方，這一點不變）。Chromium 的 `SyncLoadContext` 是同一個做法：另一條 thread 收齊、叫醒一次。
- **worker 的 `importScripts`、同步 XHR**：`load_with_timeout` 照舊等整個 `ResourceResponse`，收齊在 IO thread。
- **worker 的主 script**：`DedicatedWorkerScript` 和 `CreateSharedWorker` 帶的 script 改成開頭和 pipe（Chromium 的 `WorkerMainScriptLoadParams` 帶 head 和 data pipe），收齊之後才開始 worker；shared worker 的 script 今天由 Browser 解碼，改成 renderer 解碼。

### 第 4 段：`blob:`、beacon 和驗收

- **`blob:`**：不串流的 `blob:` 載入（`load_blob_url_async`）、串流的 `fetch()` 讀在記憶體裡的 blob（今天整個放在 `ResourceResponseHead` 裡）、導覽到 `blob:` URL（今天整個放在 `CommitNavigation` 裡）：超過門檻的走 pipe（`open_blob_url` 已經開得出 pipe，導覽已經有 `body_pipe`）。
- **`sendBeacon`**：不讀 body，Browser 不收也不送。
- **驗收**：`bench.py ipc` 加兩個 case：很多小的子資源（看門檻的效果），和 RFC 0203 第 21 條的「分頁 A 用 data pipe 高速下載、分頁 B 量小訊息的來回和輸入的延遲」；`--against` 和改之前的 commit 比。

### 測試

- **模型**：`test.py tla` 跑，每個 `Mutation` 有它要給的反例（同 `ipc` 的模型）；不變式同時是 debug build 的斷言（收齊的一方交出一次、長度相符、Browser 留的不超過門檻）。
- **單元測試**：`net` 讀到結尾、讀滿門檻、讀滿之後失敗、讀到一半 renderer 放掉 pipe；收齊的一方：開頭之後結束先到、pipe 先讀完、超過上限、配置失敗、只有失敗、通道斷掉；同步的等待在收齊之前不醒。
- **壓力測試**（`test.py boundary`）：`script-over-a-message`、`script-gzip`、`script-stalled`、`script-left-behind`、`image-over-a-message`、`images-at-once`、`image-removed`、`sync-xhr-over-a-message`、`worker-sync-xhr-over-a-message`、`worker-scripts-stalled`、`blob-fetch-over-a-message` 的預期改成通過（頁面的檢查照 Chromium：200 MiB 的 script 載入成功）；加一個超過 renderer 上限的 body 是網路錯誤的情境。
- **熱路徑**（`docs/hot-paths.md`）：`a_small_script`、`a_sync_xhr`、`a_workers_imported_script` 的數字不變；`a_large_script`（1 MiB）改成開頭、pipe 和結束，數字照實改。
- **WPT**：改到的目錄在本機跑（`fetch/`、`xhr/`、`workers/`、`html/semantics/scripting-1/`、`css/css-fonts/` 的載入、`FileAPI/` 的 `blob:` URL）。
- **mutation test**：每一段的新行為。

### 分階段

| 段 | 內容 | 做完時看得到的 |
| --- | --- | --- |
| 1 | 模型、協定、`net` 的「讀到結尾或門檻」、Browser 這一側 | 模型過；Browser 不再收齊超過門檻的 body（renderer 這一側暫時在 main thread 接起來） |
| 2 | renderer 的 IO thread 收齊、上限 | main thread 和 worker 的非同步載入：200 MiB 的 `<script>`、`<img>` 成功，同時 8 個 120 MiB 的 `<img>` 不結束 renderer |
| 3 | 同步的等待、worker 的主 script | 200 MiB 的同步 XHR（main thread 和 worker）、`importScripts`、worker 的 script 成功 |
| 4 | `blob:`、beacon、基準的兩個新 case 和驗收 | 壓力測試的預期全部改完；`bench.py ipc --against` 的數字 |

## 缺點

- **兩條路**：小的 body 一則訊息、大的走 pipe，Browser 和 renderer 都要處理兩種回答。用一個「收齊的一方」把兩種在 renderer 的入口接成同一個 `LoadResult`，之後的程式只看到一種。
- **小的 body 要等讀到結尾才送**：今天也是；開頭不比讀滿門檻或結尾早到 renderer。要整個 body 的那幾種本來就要等。
- **IO thread 多做事**：每一段多一次 `watch` 的回呼和一次 `read`（不複製）；接起來的複製在要它的 thread。
- **renderer 這一側的上限是新的、網頁看得到的行為**：三家都沒有單一的固定上限（`details.md` 的「收齊時的上限」）。數字取在每一種用的一方自己的上限之上，只在比那還大的 body 上和 Chromium 不同。
- **pipe 的位元組比今天的 region 多一次複製**：大的 body 今天放進 region、讀出來，兩次；pipe 是放進訊息、放進 frame、讀出來，三次（`docs/hot-paths.md` 的「子資源」的「串流的 body」那一列）。基準裡 pipe 的吞吐量比今天一則訊息的路高，驗收時再比一次。

## 理由和其他做法

完整的比較在 `details.md`。這份決定的四件事（RFC 0203 的 `roadmap.md` 的「每一份開始時要定的」的 B1，加上門檻和上限的數字）：

1. **小的 body 怎麼送**。(a) 一律開 pipe（Chromium：連空的 body 也給 pipe）；(b) 讀到結尾或門檻：小而到齊的照舊一則訊息，其餘開頭跟著回應送、剩下的走 pipe（Firefox 對 1 MiB 以下的不做流量控制是同一個想法；RFC 0203 的第 6 條，它的「詳細設計」的第 4 點「小而且已經到齊的回應跟著回應的開頭一起送，不開 pipe」）；(c) Browser 收齊、有上限、分成幾則訊息送（WebKit 在 Network process 收齊；RFC 0203 的第 6 條，它的「詳細設計」的第 5 點「Browser 不替伺服器收齊 body」已經不選）。(a) 讓一個 1 KiB 的 script 的回答從 1 則訊息變成 5 則（開頭、`ipc` 開 pipe 的 `PipeOpened`、一段 `PipeData`、`PipeEnded`、結束）；(b) 讓它不變，Browser 留的不超過門檻。**選 (b)，門檻是 data pipe 的容量（512 KiB）**（「已決定的事項」第 1 條）：走 pipe 時 Browser 一樣替一個載入留到這麼多，所以不比 pipe 多留；64 KiB 到 512 KiB 的 body 留在 region 裡（複製兩次，pipe 是每段三次）。照 RFC 0203 的「量過再改」，第 1 段先量 (a) 和 (b) 在很多小子資源的頁面上的差，量不到差就改成 (a)。
2. **renderer 這一側誰讀 pipe**。(i) 要它的 thread 自己讀（今天的 `fetch()`；Chromium 的圖片和 stylesheet、Firefox 的 script）：thread 忙的時候 pipe 滿了下載就停，同步的等待要在等的時候讀 pipe；(ii) 位元組到的地方（renderer 的 IO thread）收齊、一次交出去（Chromium 的 script 和字型的 `BackgroundResourceFetch`、同步載入的 `SyncLoadContext`，都是另一條 thread 收齊、交一次）；(iii) 另開一條 thread 收齊（Chromium 的做法：每個 frame 一條 `ThreadPool` 的 sequence、每個同步載入一條 thread）。**選 (ii)**（第 2 條）：位元組本來就在 IO thread 上寫進 pipe，在那裡收不多一次 thread 的交接；下載不受 main thread 影響；同步的等待和之後的程式拿到的和今天一樣；IO thread 只收下收到的那幾塊、不複製。(iii) 比 (ii) 多一次交接和一條 thread，machopo 的 IO thread 沒有 Chromium 的 IO thread 那麼忙（不跑 mojo 的分派）。
3. **renderer 收齊時的上限，和超過時怎麼辦**。(A) 沒有，配置失敗時 renderer 當掉（Chromium、WebKit 的一般情況）；(B) 配置失敗時那個載入失敗（Firefox：fallible 的配置）；(C) 每個載入一個固定的上限，超過時是網路錯誤，上限以下照 (B)。超過時結束 renderer 不在選項裡：一般的頁面就碰得到（RFC 0203 的性質 1）。**選 (C)，上限 1 GiB**（第 3 條）：比每一種用的一方自己的上限大（V8 的字串約 2^29 個字元、Chromium 的字型 128 MiB、Chromium 的 XHR 文字約 1 GiB），所以頁面看到的只在超過 1 GiB 的 body 上和 Chromium 不同；固定的數字測得到（測試裡把它調小），Linux 的 overcommit 下單靠配置失敗（B）幾乎不會發生、而是被 OOM 殺掉。
4. **data pipe 要不要換成共用記憶體的 ring**。**不在這份做**（第 4 條，見「不在範圍內」）。

不做的話：Browser 繼續替伺服器收齊 body，大的 body 繼續失敗、繼續讓 renderer 因為佇列滿被結束，路線圖第一層（K1、K2、A1、B1）的目的「子資源的載入是對的」沒有達到。

## 先例

`details.md` 的「各瀏覽器的做法」。照做的：Chromium 的「Browser（network service）不收齊、renderer 收齊」和「另一條 thread 收齊、交一次」（`BackgroundResourceFetch`、`SyncLoadContext`），worker 的主 script 給 head 和 pipe（`WorkerMainScriptLoadParams`）；Firefox 的「小的不做流量控制」的想法。不照做的：Chromium 的「小的也開 pipe」（訊息數；Chromium 的 pipe 是共用記憶體，開一條 pipe 和寫一段的成本和 machopo 的不一樣）；WebKit 的「網路那一側收齊」（RFC 0203 的第 6 條）；Firefox 的「回報經過 main thread」（main thread 忙的時候下載會停）；三家都沒有的單一固定上限（理由在「理由和其他做法」的第 3 點）。

## 已決定的事項

2026-12-15 確認（「理由和其他做法」的四點）：

1. **小而到齊的 body 照舊一則訊息，其餘走 data pipe**：Browser 讀到 body 的結尾或讀滿門檻就交出回應，讀到結尾的整個 body 跟著回應一則訊息送；讀滿的開頭跟著回應送、剩下的走 data pipe，之後一則結束。門檻是 data pipe 的容量（512 KiB）：走 pipe 時 Browser 替一個載入一樣留到這麼多，所以不比 pipe 多留；64 KiB 到 512 KiB 的 body 留在 region 裡（複製兩次，pipe 每段三次）。照 RFC 0203 的「量過再改」，第 1 段先量這樣和一律開 pipe 在很多小子資源的頁面上的差，量不到差就改成一律開 pipe。不選一律開 pipe（Chromium，連空的 body 也給 pipe）：一個 1 KiB 的 script 的回答從 1 則訊息變成 5 則，而 machopo 的 pipe 每一段是一則通道上的訊息，不是 Chromium 的共用記憶體。不選 Browser 收齊、分幾則送（WebKit）：RFC 0203 的第 6 條已經不選（Browser 不替伺服器收齊 body）。
2. **renderer 的 IO thread 收齊，一次交出去**：位元組到的地方（renderer 的 IO thread；`--single-process` 時寫 pipe 的那條 thread）把 pipe 的每一段收下來（不複製），pipe 讀完而且結束到了，才把整個回應交給要它的 thread 或同步等的一方，形式和今天的整個回應一樣。不選要它的 thread 自己讀（今天的 `fetch()`；Chromium 的圖片、stylesheet，Firefox 的 script）：thread 忙的時候 pipe 滿了下載就停，同步的等待要邊等邊讀。不選另開一條 thread（Chromium 的 `BackgroundResourceFetch` 和 `SyncLoadContext`）：比在 IO thread 收多一次 thread 的交接和一條 thread，而位元組本來就在 IO thread 上寫進 pipe。
3. **renderer 收齊時每個載入 1 GiB 的上限**：超過時放掉 pipe（Browser 跟著停），那個載入是網路錯誤；接成一塊時配置失敗也是網路錯誤。1 GiB 比每一種用的一方自己的上限大（V8 的字串約 2^29 個字元、Chromium 的字型 128 MiB、Chromium 的 XHR 文字約 1 GiB），頁面看到的只在超過 1 GiB 的 body 上和 Chromium 不同；固定的數字測得到。不選沒有上限、配置失敗時 renderer 當掉（Chromium、WebKit 的一般情況），也不選只靠配置失敗（Firefox）：Linux 的 overcommit 下配置幾乎不會失敗，而是 renderer 被 OOM 殺掉。超過時結束 renderer 不在選項裡：一般的頁面就碰得到（RFC 0203 的性質 1）。
4. **data pipe 不在這份換成共用記憶體的 ring**：改之前的基準裡走 pipe 的 `fetch()` 比 Chrome 快（`details.md` 的「基準（改之前）」）；驗收時照 RFC 0203 的第 21 條量兩個分頁互相拖累的情況，量到有差再另開一份。

## 待決定

- 每一段開始時定的：第 1 段的訊息的形狀和模型放在哪個 crate 的 `tla` 目錄、量「門檻」和「一律開 pipe」用的頁面；第 3 段的 shared worker 的 script 由 renderer 解碼之後 Browser 還要不要看它（今天 Browser 解碼是為了什麼）；第 4 段兩個新的基準 case 的做法。

## 之後的可能

- data pipe 換成共用記憶體的 ring（驗收的兩個分頁的量測拖累到時；RFC 0203 的「之後的可能」的單通道優先權也在那裡）。
- 邊收邊處理（Chromium 的串流編譯 script、Firefox 的邊收邊解碼）：收齊的一方已經在 IO thread 上，之後可以把開頭交給 V8 的串流編譯。
- renderer 合計收著的 body 的上限（RFC 0203 的範圍之外）。

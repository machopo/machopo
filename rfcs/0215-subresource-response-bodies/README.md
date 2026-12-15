# RFC 0215：子資源的回應

- 開始日期：2026-12-15
- 狀態：✅ 已完成：2026-12-15（驗收和做過的檢查在 [`progress.md`](progress.md)）
- 路線圖：[RFC 0203](../0203-process-boundary-roadmap/README.md) 的 B1（`roadmap.md` 的「軌道 B：大的資料怎麼走」）；依賴 A1（[RFC 0211](../0211-request-results-and-budgets/README.md)）和 K2（[RFC 0205](../0205-boundary-stress-suite/README.md)）
- 細節：[`details.md`](details.md)（今天的程式、改之前的基準，和 Chromium、Firefox、WebKit 的做法）

## 摘要

要整個 body 的載入（script、stylesheet、圖片、字型、同步 XHR、worker 的 script 和 `importScripts`、`blob:` 的載入和導覽）不再由 Browser 收齊、放進一則訊息：Browser 收到回應就把回應的開頭和 data pipe 一則訊息送，body 都走 pipe（和 Chromium 一樣；原本小的 body 照舊一則訊息送，量過之後改，「已決定的事項」第 1 條）；`blob:` 的載入也由 `net` 用同一種回答（第 14 條）。renderer 在位元組到的地方（renderer 的 IO thread）把 pipe 收齊，收完再一次交給要它的 thread，同步的等待也一樣，所以 main thread 忙的時候下載不停，等的那一方拿到的和今天一樣是整個 body。renderer 收齊時每個載入有上限，超過的是網路錯誤。回應的開頭、body、結束和取消怎麼交錯都不會卡住或漏掉，有一個 TLA+ 模型。和改之前比，8 MiB 的 script 快 8–12%，64 KiB 到 512 KiB 的 body 慢 5–9%（多的是 data pipe 自己的複製，接受，和共用記憶體的 ring 另一份考慮；第 4 條）。

## 動機

RFC 0203 的規則 1（一則訊息有上限，大的內容不放在訊息裡）和 3（Browser 替 renderer 留的有預算），路線圖這一層的選擇「Browser 不替伺服器收齊 body」（它的「已決定的事項」第 6 條，「詳細設計」的第 5 點）。A1 做完之後（`details.md` 的「今天的程式」）：

- Browser 收齊整個 body：收的時候在 Browser 佔 body 的約 3.5 倍（一塊一塊收的、接成一塊的、編進訊息的），A1 的預算讓它停在一則訊息放得下的量（128 MiB）和每個 renderer 256 MiB，超過的載入失敗。
- 所以 128 MiB 以上的 `<script>`、`<img>`、同步 XHR、`importScripts`、`fetch()` 讀 `blob:` URL 都是網路錯誤；Chromium 都成功。
- 好幾個大的 body 同時排在給同一個 renderer 的佇列裡，合計超過 256 MiB 時通道關掉、renderer 被結束（記成佇列滿）：同時載入 8 個 120 MiB 的 `<img>` 就會。
- 頁面不要了的載入（文件離開、元素移除），Browser 照樣收到一則訊息放得下的量為止。

### 目標

1. 要整個 body 的載入，body 不在 Browser 裡收齊：Browser 替一個載入留的不超過 data pipe 的容量，和走串流的載入一樣。
2. 大的 body 載入成功（到 renderer 這一側的上限為止），頁面看到的和 Chromium 一樣；放不進一則訊息不再是失敗的原因。
3. 大的 body 不再讓 renderer 因為佇列滿被結束：pipe 一段最多 64 KiB，有流量控制。
4. main thread 或 worker 的 thread 忙的時候，它的下載不停。
5. 小的子資源不變慢：main thread 的 task 數不比今天多（`docs/hot-paths.md` 的計數測試守著），吞吐量不比今天差（`bench.py ipc`）。原本也要訊息數和複製次數不比今天多；1c 量過之後（2026-12-15）改成一律開 pipe（第 1 條），一個小的 script 的回答從 1 則訊息變成 5 則、在 renderer 的 IO thread 多接一次，量不到變慢。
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
- 「網路」的「放不進一則訊息（128 MiB）的內容是網路錯誤」：拿掉 `<script>`、`<img>`、同步 XHR、`importScripts`、`blob:` URL 的 worker 主 script；上傳、`postMessage` 和 `createObjectURL()` 登記頁面在記憶體裡做的大 blob（B2）的留著。原本寫拿掉「`fetch()` 讀 `blob:` URL」，3a 時（2026-12-15）發現 128 MiB 以上的那種失敗在 `createObjectURL()` 的登記（renderer 把整個 blob 放在一則訊息裡），不在載入，登記是 B2 的範圍（「不在範圍內」），改。
- 「隔離」的「頁面的內容能讓 Browser 的記憶體沒有上限地長」：拿掉不走串流的載入。
- 「隔離」的「正常的頁面會讓 renderer 被 Browser 結束的情況」的 (1)：拿掉同時載入好幾個大的 `<img>`；`BroadcastChannel` 的留著（B4）。

## 設計概要

給網頁的作者：300 MiB 的 `<script>`、200 MiB 的 `<img>` 和同步 XHR、worker 的 200 MiB 的 script 照常載入（Chromium 也是）；一個 body 超過 renderer 這一側的上限時，那個載入是網路錯誤（`<script>`、`<img>` 的 `error`，同步 XHR 和 `importScripts` 的 `NetworkError`）。

給之後改這部分程式的人：

- **Browser**：要整個 body 的載入和串流的載入走同一個 `net` 的載入：回應的開頭和 data pipe 一則訊息送，body 走 pipe，之後一則「結束」。Browser 留的不超過 pipe 的容量，和串流的載入一樣不記在 A1 的預算表上（原本小的 body 照舊一則訊息送，1c 量過之後改，第 1 條）。
- **renderer**：「收齊」的那一方在 renderer 的 IO thread（訊息和 pipe 的位元組都在那裡到；`--single-process` 時在寫 pipe 的那條 thread）。它把 pipe 的每一段讀出來（不複製），接到同一塊上（有 `Content-Length` 時先照它配好），pipe 讀完而且「結束」也到了，才把整個回應一次交給要它的 thread，形式和今天一樣（`LoadResult`）。所以 main thread、worker 的 thread 和同步的等待都不知道 body 是怎麼來的。
- **上限**：一個 body 在 renderer 收到上限就停、放掉 pipe（Browser 跟著停），交出去的是網路錯誤。
- **失敗**：回應的開頭之後才失敗（連線斷了、超過上限、Browser 的回答被丟掉）都在收齊的那一方變成整個載入的失敗，等的一方只看到一次結果。

## 詳細設計

### 第 1 段：模型、`net`、Browser 和 renderer 收齊（非同步的載入）

分三步（「已決定的事項」第 5 條）：1a 模型和 `net`，頁面看到的不變；1b 協定、Browser、renderer 收齊和上限，一次接上 main thread 和 worker 的非同步載入；1c 量門檻（量完改成一律開 pipe，1a 的 `net` 的部分拿掉；第 1 條）。

- **模型**（1a；`crates/protocol/tla/Bodies.tla`，和請求的模型 `Requests.tla` 放在一起，`test.py tla` 跑；第 8 條）：Browser 的載入（交出回應的開頭和 pipe、寫 pipe、結束或失敗、沒有回應、任務丟了）、A1 的回答一方（開頭或結束被拒時送失敗）、renderer 收齊的一方（讀、上限、放掉 pipe、認得失敗和結束）、等的一方（可能先放棄，Browser 收到取消）和通道斷掉。pipe 抽象成有容量的佇列，有結尾、讀的一方可以放掉：它的視窗和回報不超發、不卡住，`ipc` 的 `Pipe` 模型已經證明，這份只用它的結果。pipe 和通道各自照順序，彼此之間不：結束可能比 pipe 最後的位元組先到。不變式：等的一方最多得到一次結果，不會拿到該給收齊的一方的結束；交出去的 body 是 Browser 讀到的全部；收齊的一方收的不超過上限；通道斷掉之後收齊的一方的表是空的。活性照 `Requests.tla` 寫成「沒有東西在等一個不會來的」不變式：等的一方的每個請求都有東西會結束它；收齊的一方表裡的每一筆都有東西會讓它離開（結束或失敗在路上、Browser 還在寫、或好的結束已到而 pipe 的結尾還沒讀）；Browser 等空間的寫都有讀的一方會讀，或 pipe 已經被放掉（寫會失敗）。每拿掉一個部分（`Mutation`）都有它要給的反例（八個：pipe 讀完就交出、不等結束；不查表就把失敗或結束交出去；已經送出開頭的載入取消時什麼都不說；不檢查上限；超過上限沒有放掉 pipe；好的結束到了之後才超過上限，還在等結束；通道斷掉之後表還留著）；模型開頭列它描述的 Rust 檔案（`sanity.py tla`）。1c 改成一律開 pipe 時（2026-12-15）拿掉門檻：Browser 讀到結尾或門檻的那一部分、不變式「Browser 在交出回應之前留的不超過門檻」和它的 mutation（Browser 多讀一段才交出）。
- **`net`**：沿用串流的載入（`NetworkContext::load`），不加新的載入方式。1a 加了「讀到結尾或門檻」（讀到結尾的交出整個回應，讀滿的交出 head、讀到的開頭和其餘的 pipe，門檻是 pipe 的容量），1c 量過之後（2026-12-15）改成一律開 pipe，拿掉（第 1 條）。
- **協定**（1b；第 6 條）：不串流的載入的回應是 `ResourceResponseHead` 加上 `collect`（回應的開頭和 pipe，`body` 是空的），結束沿用 `ResourceComplete`；沒有回應的載入照舊是一則帶著失敗的 `ResourceResponse`。Browser 照請求的 `stream_response` 選：要串流的（`fetch()`）照舊是 `ResourceResponseHead`，`collect` 是 false。1b 做的時候讀到結尾的照舊是 `ResourceResponse`、讀滿的 `body` 帶著讀到的開頭，1c 改成一律開 pipe（第 1 條）。
- **Browser**（1b）：`fetch_for_renderer` 不走串流的非同步載入改走串流的載入（`ResourceClient` 帶著 `collect`；1b 做的時候走「讀到結尾或門檻」，1c 改）；回應之前就失敗的，照舊用 `ResourceResponse` 交出失敗（等的一方等的是它）；`HeldLoad` 的回答一方在開頭和結束兩則之間照 A1 的規則。**已經送出要收齊的開頭（`collect` 的 `ResourceResponseHead`）的載入被取消時（等的一方放棄了），回答的一方送失敗，不照 A1 什麼都不說**：那個載入的 pipe 在 IO thread 那裡收著，Browser 停下時 pipe 的結尾和讀完的結尾一樣，沒有結束或失敗的話，收齊的一方表裡那一筆（最多 1 GiB）會一直等到通道斷掉。寫模型時發現的（`forget_started` 的反例：送出請求、放棄、Browser 送出開頭、收到取消、pipe 結束），每個被取消的大載入多一則訊息。main thread 的同步 XHR（`FetchResourceSync`）和 worker 的主 script 在這一段照舊由 Browser 收齊，第 2 段改。worker 的同步 XHR 和 `importScripts` 在這一段就接上：它們送的是和非同步的載入一樣的 `FetchResource`，Browser 分不出來，也不必分，`load_with_timeout` 等的是 `ResourceResponse`，收齊的一方交出的就是它（原本寫成第 2 段改，1b 做的時候（2026-12-15）發現它們跟著來）。
- **收齊的一方**（1b）：在 `deliver_locally`（renderer 的 IO thread，`--single-process` 時是送的 thread）收到 `collect` 的 `ResourceResponseHead` 時拿走 pipe、記進它自己的表（一把鎖：pipe 可讀的通知是在 `ipc` 裡寫進 pipe 的地方叫來的，不經過 `deliver_locally`；`--single-process` 時送訊息和寫 pipe 的是 Browser 的幾條 thread。renderer 是 process 時兩者都在 IO thread 上，沒有人搶；main thread 和 worker 的 thread 不碰它。原本寫成不加鎖，1b 做的時候（2026-12-15）改），`watch` pipe，每次可讀就讀到空，每一段接到同一塊上；pipe 讀完而且好的結束到了，交出今天的 `LoadResult`，照今天的路給 main thread 或 worker 的 thread；結束說失敗或 `RequestFailed` 到了，當場交出失敗、放掉 pipe，不等 pipe 的結尾。`ResourceComplete` 和 `RequestFailed` 先查這張表：在表裡的是它在收的，不在的照舊交出去（`fetch()` 的）。所以 main thread 和 worker 對這些載入只看到 `ResourceResponse`，和今天一樣。
- **接成一塊**（1b；第 7 條）：有 `Content-Length` 時一開始照它配好一塊（不超過上限），沒有的邊收邊長大；收齊時已經是一塊（`BigBuffer`），直接交出去，拿到它的 thread 不多做事。
- **上限**（1b）：每個載入 1 GiB（第 3 條），超過時放掉 pipe、交出網路錯誤；配置失敗也是網路錯誤（`try_reserve`），不讓 renderer 結束。測試裡把上限調小。交出失敗之後那一筆留在表裡，等那個載入的結束或失敗來了再拿掉（不讓它被當成 `fetch()` 的交給 main thread）；好的結束已經先到了的（pipe 最後的位元組比它晚到），當場拿掉，因為不會再有東西來（模型的 `limit_waits_for_answer`）。
- **DevTools**：Network 的 `dataReceived` 和 `getResponseBody` 照今天整個 body 來的時候記。
- **量門檻**（1c；第 9 條）：`bench.py ipc` 加 `small-scripts`（每次同時插入 200 個 2 KiB 的 `<script src>`，量到全部 `load`，每個 script 幾 µs）和 `medium-scripts`（每次 48 個 256 KiB 的，MiB/s；第 9 條）；`--against` 一個只在本機、不推上去的暫時 commit（門檻 0，一律開 pipe），`--runs 5`。一律開 pipe 在任一個 case 比較慢、而且兩邊的 95% 區間不重疊，才留著門檻；否則照第 1 條改成一律開 pipe。結果（2026-12-15）：兩個 case 都重疊，改成一律開 pipe（數字在第 1 條和 `progress.md`）。

### 第 2 段：同步的等待和 worker 的 script

分兩步（「已決定的事項」第 13 條）。同步 XHR 和 dedicated worker 的主 script 的開頭是原本的回答訊息加上 `body_pipe`（第 10 條）。

- **main thread 的同步 XHR**（2a）：Browser 照舊自己跟著轉址；回答變成帶開頭和 pipe 的 `SyncResourceResponse` 和結束，收齊的一方收完才叫醒等的 main thread（今天 `SyncResourceResponse` 直接交給等的一方，這一點不變）。Chromium 的 `SyncLoadContext` 是同一個做法：另一條 thread 收齊、叫醒一次。
- **worker 的 `importScripts`、同步 XHR**：已經在 1b 接上（見第 1 段的「Browser」）。
- **worker 的主 script**（2b）：`DedicatedWorkerScript` 和 `CreateSharedWorker` 帶的 script 改成開頭和 pipe（Chromium 的 `WorkerMainScriptLoadParams` 帶 head 和 data pipe），IO thread 收齊之後才開始 worker（第 11 條）；shared worker 的 script 今天由 Browser 檢查和解碼，改成 renderer 檢查和解碼，Browser 不看 body（第 12 條）。

### 第 3 段：`blob:`、beacon 和驗收

分三步（「已決定的事項」第 18 條）。

- **`blob:`**（3a）：不串流的 `blob:` 載入（`load_blob_url_async`）、串流的 `fetch()` 讀在記憶體裡的 blob（今天整個放在 `ResourceResponseHead` 裡）、導覽到 `blob:` URL（今天整個放在 `CommitNavigation` 裡）、shared worker 的 `blob:` 主 script：走 pipe，由 `net` 的一個入口用 `UrlLoaderClient` 回答，在記憶體裡的也一律開（第 14 條）；`bodies` 的預算拿掉（第 15 條）。原本寫「超過門檻的走 pipe」，1c 拿掉門檻之後（2026-12-15）改。
- **`sendBeacon`**（3b）：照今天由 renderer 收齊再丟，只改說它不開 pipe 的註解（第 16 條），加一個守著「回應讀到結尾之後才還 keepalive 額度」的測試（原本沒有）。原本寫「不讀 body，Browser 不收也不送」，1c 之後 beacon 的 body 由 renderer 收齊再丟，第 3 段開始時（2026-12-15）定成照這樣（Chromium）。
- **驗收**（3c）：`bench.py ipc` 加 RFC 0203 第 21 條的「分頁 A 用 data pipe 高速下載、分頁 B 量小訊息的來回」（`cookie-round-trip-while-loading`，第 17 條；原本也寫輸入的延遲，headless 量不到，不量）；全部的 case（包括第 1 段加的兩個）`--against` 改之前的 commit（`main`），照第 4 條的規則判斷要不要另開 data pipe 換成 ring 的一份。iframe 載入的 script 用一般的 `<script>`，頁面量完之後（不計時）要 iframe 停在一個載入的結尾、檢查它在量的時候有載入完的。結果在第 4 條。

### 測試

- **模型**：`test.py tla` 跑，每個 `Mutation` 有它要給的反例（同 `ipc` 的模型）；不變式同時是 debug build 的斷言（收齊的一方交出一次、長度相符）。
- **單元測試**：Browser：不串流的載入的 body 一律走 pipe、整個交給要它的 thread，沒有回應的交出失敗，串流的照舊；收齊的一方：開頭之後結束先到、pipe 先讀完、超過上限、配置失敗、只有失敗、通道斷掉；同步的等待在收齊之前不醒。
- **壓力測試**（`test.py boundary`）：`script-over-a-message`、`script-gzip`、`script-stalled`、`script-left-behind`、`image-over-a-message`、`images-at-once`、`image-removed`、`sync-xhr-over-a-message`、`worker-sync-xhr-over-a-message`、`worker-scripts-stalled` 的預期改成通過（頁面的檢查照 Chromium：200 MiB 的 script 載入成功），`blob-fetch-over-a-message` 的預期照舊、說明改成登記送不出去（原本也列在這裡，3a 時發現它失敗在 `createObjectURL()` 的登記，是 B2 的範圍）；加一個超過 renderer 上限的 body 是網路錯誤的情境，和一個 dedicated、shared worker 的 200 MiB 主 script 跑得起來的情境（`worker-script-over-a-message`，2b 加的：原本的情境只看 script 停住時 Browser 留多少）。
- **熱路徑**（`docs/hot-paths.md`）：`a_small_script`、`a_workers_imported_script`、`a_large_script` 改成開頭、pipe 和結束（main thread 的 task 數不變），數字照實改；`a_sync_xhr` 第 2 段改。原本小的這兩個不變，1c 改成一律開 pipe 之後跟著改（第 1 條）。
- **WPT**：改到的目錄在本機跑（`fetch/`、`xhr/`、`workers/`、`html/semantics/scripting-1/`、`css/css-fonts/` 的載入、`FileAPI/` 的 `blob:` URL）。
- **mutation test**：每一段的新行為。

### 分階段

| 段 | 內容 | 做完時看得到的 |
| --- | --- | --- |
| 1a | 模型；`net` 的「讀到結尾或門檻」（1c 拿掉） | 模型過；`net` 的單元測試；頁面看到的不變 |
| 1b | 協定、Browser、renderer 的 IO thread 收齊和上限（非同步的載入，和 worker 的同步 XHR、`importScripts`） | Browser 不再收齊超過門檻的 body；main thread 和 worker 的非同步載入：200 MiB 的 `<script>`、`<img>` 成功，同時 8 個 120 MiB 的 `<img>` 不結束 renderer |
| 1c | `bench.py ipc` 的 `small-scripts`、`medium-scripts`，量門檻；量完改成一律開 pipe | 門檻留不留的數字；Browser 不收齊任何非同步的子資源的 body |
| 2a | main thread 的同步 XHR | 200 MiB 的同步 XHR（main thread）成功 |
| 2b | worker 的主 script（dedicated、shared） | worker 的 200 MiB 的 script 成功 |
| 3a | `blob:` | Browser 不收齊任何 body，`blob:` 的也走 pipe（原本也寫「200 MiB 的 `blob:` 的 `fetch()` 成功」：頁面做的 200 MiB 的 blob 在 `createObjectURL()` 登記時就送不出去，是 B2 的範圍，3a 時拿掉） |
| 3b | beacon | 程式和文件說的是 beacon 今天的樣子（renderer 收齊再丟） |
| 3c | 兩個分頁的基準 case 和驗收 | 壓力測試的預期全部改完；`bench.py ipc --against` 的數字和第 4 條的判斷 |

## 缺點

- **每個小的子資源多幾則訊息**：一個 1 KiB 的 script 的回答從 1 則訊息變成 5 則（開頭、`ipc` 開 pipe 的 `PipeOpened`、一段 `PipeData`、`PipeEnded`、結束），renderer 的 IO thread 多接一次；main thread 一樣只收到一則。1c 量過，很多個小的 script 量不到差（第 1 條）。原本這裡是「兩條路」（小的 body 一則訊息、大的走 pipe，Browser 和 renderer 都要處理兩種回答）和「小的 body 要等讀到結尾才送」，1c 改成一律開 pipe 之後都沒有了。
- **IO thread 多做事**：每一段多一次 `watch` 的回呼、一次 `read`（不複製）和一次接到同一塊上的複製（64 KiB 約幾 µs，估計；第 7 條）。
- **renderer 這一側的上限是新的、網頁看得到的行為**：三家都沒有單一的固定上限（`details.md` 的「收齊時的上限」）。數字取在每一種用的一方自己的上限之上，只在比那還大的 body 上和 Chromium 不同。
- **64 KiB 以上的 body 的每個位元組從複製三次變成六次**（64 KiB 以下的本來就放在訊息裡，使用者空間三次加上 kernel 兩次，走 pipe 多接成一塊的一次）：今天 Browser 接成一塊、寫進 region、renderer 讀出來，三次；走 pipe 是每段放進訊息、放進 frame、經過 kernel 送和收各一次、從 frame 讀出來、接成一塊，使用者空間四次加上 kernel 兩次（`docs/hot-paths.md` 的「子資源」的「串流的 body」那一列，加上接成一塊的一次）。Chromium 的 pipe 是共用記憶體，兩次。原本這一條寫「多一次」，第 1 段開始時（2026-12-15）重算，少算了 kernel 的兩次和接成一塊的一次。估計（沒量過）200 MiB 合計約一百多 ms 的 CPU，分在兩個 process 的幾條 thread 上：從網路來的載入看不出來，從 cache 或 `blob:` 來的大資源才看得出來；改之前的基準裡走 pipe（五次）的 `fetch()` 比 Chrome（兩次）快，複製次數不是吞吐量的全部。驗收時照第 4 條的規則比，降回來的路在「之後的可能」（先拿掉從 frame 讀出來的那次，再換 ring）。1c 改成一律開 pipe 之後，64 KiB 到 512 KiB 的也是六次：`medium-scripts` 量到中位數比留門檻慢 9%，區間重疊（第 1 條）；驗收時和改之前比慢 5–9%、區間不重疊，接受（第 4 條）。

## 理由和其他做法

完整的比較在 `details.md`。這份決定的四件事（RFC 0203 的 `roadmap.md` 的「每一份開始時要定的」的 B1，加上門檻和上限的數字）：

1. **小的 body 怎麼送**。(a) 一律開 pipe（Chromium：連空的 body 也給 pipe）；(b) 讀到結尾或門檻：小而到齊的照舊一則訊息，其餘開頭跟著回應送、剩下的走 pipe（Firefox 對 1 MiB 以下的不做流量控制是同一個想法；RFC 0203 的第 6 條，它的「詳細設計」的第 4 點「小而且已經到齊的回應跟著回應的開頭一起送，不開 pipe」）；(c) Browser 收齊、有上限、分成幾則訊息送（WebKit 在 Network process 收齊；RFC 0203 的第 6 條，它的「詳細設計」的第 5 點「Browser 不替伺服器收齊 body」已經不選）。(a) 讓一個 1 KiB 的 script 的回答從 1 則訊息變成 5 則（開頭、`ipc` 開 pipe 的 `PipeOpened`、一段 `PipeData`、`PipeEnded`、結束）；(b) 讓它不變，Browser 留的不超過門檻。**原本選 (b)，1c 量過之後（2026-12-15）改成 (a)**（「已決定的事項」第 1 條）：(b) 的門檻是 data pipe 的容量（512 KiB），64 KiB 到 512 KiB 的 body 留在 region 裡（每個位元組複製三次，走 pipe 是六次：「缺點」的最後一條）；照 RFC 0203 的「量過再改」先量 (a) 和 (b) 的差，量不到差就改成 (a)。很多個 2 KiB 的 script 和很多個 256 KiB 的 script 都量不到確定的差。
2. **renderer 這一側誰讀 pipe**。(i) 要它的 thread 自己讀（今天的 `fetch()`；Chromium 的圖片和 stylesheet、Firefox 的 script）：thread 忙的時候 pipe 滿了下載就停，同步的等待要在等的時候讀 pipe；(ii) 位元組到的地方（renderer 的 IO thread）收齊、一次交出去（Chromium 的 script 和字型的 `BackgroundResourceFetch`、同步載入的 `SyncLoadContext`，都是另一條 thread 收齊、交一次）；(iii) 另開一條 thread 收齊（Chromium 的做法：每個 frame 一條 `ThreadPool` 的 sequence、每個同步載入一條 thread）。**選 (ii)**（第 2 條）：位元組本來就在 IO thread 上寫進 pipe，在那裡收不多一次 thread 的交接；下載不受 main thread 影響；同步的等待和之後的程式拿到的和今天一樣；IO thread 讀出那幾塊不複製，接成一塊的那次複製也在 IO thread 上、每到一段做一次（第 7 條）。(iii) 比 (ii) 多一次交接和一條 thread，machopo 的 IO thread 沒有 Chromium 的 IO thread 那麼忙（不跑 mojo 的分派）。
3. **renderer 收齊時的上限，和超過時怎麼辦**。(A) 沒有，配置失敗時 renderer 當掉（Chromium、WebKit 的一般情況）；(B) 配置失敗時那個載入失敗（Firefox：fallible 的配置）；(C) 每個載入一個固定的上限，超過時是網路錯誤，上限以下照 (B)。超過時結束 renderer 不在選項裡：一般的頁面就碰得到（RFC 0203 的性質 1）。**選 (C)，上限 1 GiB**（第 3 條）：比每一種用的一方自己的上限大（V8 的字串約 2^29 個字元、Chromium 的字型 128 MiB、Chromium 的 XHR 文字約 1 GiB），所以頁面看到的只在超過 1 GiB 的 body 上和 Chromium 不同；固定的數字測得到（測試裡把它調小），Linux 的 overcommit 下單靠配置失敗（B）幾乎不會發生、而是被 OOM 殺掉。
4. **data pipe 要不要換成共用記憶體的 ring**。**不在這份做**（第 4 條，見「不在範圍內」），驗收時照第 4 條的規則判斷要不要另開一份。

第 1 段開始前（2026-12-15）又定了五件事：怎麼分段、讀滿的回應用什麼訊息、接成一塊的那次複製在哪裡、模型放在哪裡和 pipe 怎麼放進去、量門檻用的頁面。選項、三家的對照和理由在「已決定的事項」的第 5 到第 9 條。

第 2 段開始前（2026-12-15）又定了四件事：同步 XHR 和 dedicated worker 的開頭用什麼訊息、dedicated worker 的 script 由誰讀 pipe、shared worker 的 script 在哪裡檢查和解碼、怎麼分步，在第 10 到第 13 條。

不做的話：Browser 繼續替伺服器收齊 body，大的 body 繼續失敗、繼續讓 renderer 因為佇列滿被結束，路線圖第一層（K1、K2、A1、B1）的目的「子資源的載入是對的」沒有達到。

## 先例

`details.md` 的「各瀏覽器的做法」。照做的：Chromium 的「Browser（network service）不收齊、renderer 收齊」和「另一條 thread 收齊、交一次」（`BackgroundResourceFetch`、`SyncLoadContext`），worker 的主 script 給 head 和 pipe（`WorkerMainScriptLoadParams`）；Firefox 的「小的不做流量控制」的想法。不照做的：Chromium 的「小的也開 pipe」（訊息數；Chromium 的 pipe 是共用記憶體，開一條 pipe 和寫一段的成本和 machopo 的不一樣）；WebKit 的「網路那一側收齊」（RFC 0203 的第 6 條）；Firefox 的「回報經過 main thread」（main thread 忙的時候下載會停）；三家都沒有的單一固定上限（理由在「理由和其他做法」的第 3 點）。

## 已決定的事項

2026-12-15 確認（「理由和其他做法」的四點；第 5 到第 9 條是第 1 段開始前定的，第 10 到第 13 條是第 2 段開始前定的，第 14 到第 18 條是第 3 段開始前定的）：

1. **一律開 pipe**（2026-12-15，1c 量過之後改；原本是「小而到齊的 body 照舊一則訊息，其餘走 data pipe」）：Browser 收到回應就把回應的開頭和 data pipe 一則訊息送，body 都走 pipe，之後一則結束（Chromium，連空的 body 也給 pipe）；沒有回應的載入照舊一則訊息帶著失敗。Browser 替一個載入留的不超過 pipe 的容量，和串流的載入一樣。原本選讀到結尾或門檻（門檻是 pipe 的容量，512 KiB）：讀到結尾的整個 body 跟著回應一則訊息送，讀滿的開頭跟著回應送、剩下的走 pipe；一個 1 KiB 的 script 的回答維持 1 則訊息（一律開 pipe 是 5 則：開頭、`PipeOpened`、`PipeData`、`PipeEnded`、結束；machopo 的 pipe 每一段是一則通道上的訊息，不是 Chromium 的共用記憶體），64 KiB 到 512 KiB 的 body 留在 region 裡（每個位元組複製三次，走 pipe 六次）。照 RFC 0203 的「量過再改」，第 1 段量這兩種的差（第 9 條），規則是一律開 pipe 在任一個 case 比較慢、而且兩邊的 95% 區間不重疊才留門檻。量到的（`--runs 5`，`progress.md` 的 1c）：`small-scripts` 一律開 pipe 每個 script 177.0 µs（95% 區間 175.0–180.5），留門檻 181.7 µs（174.5–192.5），量不到差；`medium-scripts` 一律開 pipe 912.6 MiB/s（888.9–944.9），留門檻 1000.0 MiB/s（930.2–1025.6），中位數慢 9%，區間重疊。照規則改成一律開 pipe（它和原本的目標 5 衝突，2026-12-15 確認照規則）：Browser 和 renderer 對這些載入只剩一種回答，`net` 少一種載入方式（1a 做的「讀到結尾或門檻」拿掉）。代價：目標 5 原本的「訊息數和複製次數不比今天多」做不到，改成看 main thread 的 task 數和吞吐量；64 KiB 到 512 KiB 的 body 可能慢到 9%（沒有確定）。不選 Browser 收齊、分幾則送（WebKit）：RFC 0203 的第 6 條已經不選（Browser 不替伺服器收齊 body）。
2. **renderer 的 IO thread 收齊，一次交出去**：位元組到的地方（renderer 的 IO thread；`--single-process` 時寫 pipe 的那條 thread）把 pipe 的每一段讀出來（不複製）、接到同一塊上，pipe 讀完而且結束到了，才把整個回應交給要它的 thread 或同步等的一方，形式和今天的整個回應一樣。原本寫成收下來就不複製，第 1 段開始時（2026-12-15）發現交出去的 `BigBuffer` 是一塊連續的記憶體，pipe 收到的卻是一段一段的，總要有一次接起來：那次複製在哪裡做是第 7 條。不選要它的 thread 自己讀（今天的 `fetch()`；Chromium 的圖片、stylesheet，Firefox 的 script）：thread 忙的時候 pipe 滿了下載就停，同步的等待要邊等邊讀。不選另開一條 thread（Chromium 的 `BackgroundResourceFetch` 和 `SyncLoadContext`）：比在 IO thread 收多一次 thread 的交接和一條 thread，而位元組本來就在 IO thread 上寫進 pipe。
3. **renderer 收齊時每個載入 1 GiB 的上限**：超過時放掉 pipe（Browser 跟著停），那個載入是網路錯誤；接成一塊時配置失敗也是網路錯誤。1 GiB 比每一種用的一方自己的上限大（V8 的字串約 2^29 個字元、Chromium 的字型 128 MiB、Chromium 的 XHR 文字約 1 GiB），頁面看到的只在超過 1 GiB 的 body 上和 Chromium 不同；固定的數字測得到。不選沒有上限、配置失敗時 renderer 當掉（Chromium、WebKit 的一般情況），也不選只靠配置失敗（Firefox）：Linux 的 overcommit 下配置幾乎不會失敗，而是 renderer 被 OOM 殺掉。超過時結束 renderer 不在選項裡：一般的頁面就碰得到（RFC 0203 的性質 1）。
4. **data pipe 不在這份換成共用記憶體的 ring**：改之前的基準裡走 pipe 的 `fetch()` 比 Chrome 快（`details.md` 的「基準（改之前）」）；驗收時照 RFC 0203 的第 21 條量兩個分頁互相拖累的情況，量到有差再另開一份。ring 改的是 `ipc` 的 data pipe 本身，走 pipe 的都受影響（`fetch()`、`EventSource`、導覽、B2 的上傳），要的驗證（`ipc` 的新 `unsafe` 和 `soundness.md`、惡意的對端的 fuzz）和這份的模型不同；`Producer` 和 `Consumer` 的介面照 ring 的語意設計（只寫得到滿），換了之後這份做的不用重做，模型也不用改（第 8 條）。 **要不要另開的規則**（2026-12-15，第 1 段開始前加的）：驗收時全部的 case `--against` 改之前的 commit，以兩邊的 95% 區間不重疊算有差。吞吐量（`script`、`medium-scripts`、`fetch-body`）比改之前差：先拿掉從 frame 讀出來的那次複製（「之後的可能」），再量，還差才另開 ring 的一份。分頁 A 下載時分頁 B 的延遲比改之前差：另開一份，比較 ring 和 RFC 0203「之後的可能」的單通道優先權（改之前大的 body 是一則大訊息，Browser 的 IO thread 一次複製一大塊，改之後是一段一段的，這一項也可能變好）。都沒有變差：數字記進 `progress.md`，不做。**驗收的結果**（2026-12-15，數字在 `progress.md` 的「`bench.py ipc`」）：`medium-scripts` 兩次都比改之前慢、區間不重疊（中位數 9%、5%）；`script` 快、`fetch-body` 重疊；兩個分頁的 `cookie-round-trip-while-loading` 和改之前重疊（下載時 cookie 的來回兩個版本都多約 3 µs），延遲沒有變差。`perf` 取樣看到多的 CPU 在兩邊的 IO thread：Browser 把 pipe 的位元組複製進 frame、renderer 把 frame 複製進這一側的 pipe，都是 data pipe 自己的複製；renderer 的 main thread 多約 7.6%，沒有單一的來源。照規則應該先拿掉從 frame 讀出來的那次複製再量；使用者確認（2026-12-15）接受這個差、不在這份做，和 ring 在另一份一起考慮（兩項都在「之後的可能」）：本來就打算做 ring，慢的正是 ring 拿掉的複製。
5. **原本的第 1、2 段併成第 1 段，分三步，全部三段**（2026-12-15，第 1 段開始前）：1a 模型和 `net` 的「讀到結尾或門檻」（`net` 的部分 1c 拿掉，第 1 條），頁面看到的不變；1b 協定、Browser、renderer 的 IO thread 收齊和上限，一次接上 main thread 和 worker 的非同步載入；1c 量門檻。原本的第 3、4 段變成第 2、3 段。Browser 送 pipe 和 renderer 收齊是一件事的兩半：Browser 一對大的 body 送 pipe，renderer 當下就得有人讀。不選照原本的四段、第 1 段讓 main thread 暫時讀 pipe（今天 `fetch()` 的讀法）：寫了要丟的程式；第 1 段單獨 merge 時 main thread 忙著跑 script 下載就停，比今天差；同步的等待不能邊等邊讀，還得特別走舊的路。不選照載入的種類切（先只做 `<img>`）：兩段之間 Browser 有新舊兩條路並存，要多一個「這種載入走哪條」的判斷，量門檻要等大部分載入換過來才有意義。代價是 1b 比較大，第 1 段比較晚能先 merge 回 `main`。這是 machopo 自己怎麼排工作，沒有三家的對照。
6. **不串流的回應是 `ResourceResponseHead` 加上 `collect`，IO thread 自己記著在收的**（2026-12-15；原本是一則新的訊息，1b 做的時候改，理由在這一條最後）：帶回應的開頭和 pipe（`body` 是空的；1b 做的時候只有讀滿的這樣送、`body` 帶著讀到的開頭，讀到結尾的照舊是 `ResourceResponse`，1c 改成一律開 pipe，第 1 條），結束沿用 `ResourceComplete`。Browser 照請求的 `stream_response` 選。renderer 的 IO thread 收到它就開始收齊，記在只有它用的表裡；`ResourceComplete` 和 A1 的 `RequestFailed` 先查這張表（一次雜湊查找），不在表裡的照舊交出去。main thread 和 worker 對這些載入只看到 `ResourceResponse`，`fetch()` 的路不改。同步 XHR 和 worker 的主 script 的對應訊息第 2 段開始時定。對照：Chromium 每個載入一條 Mojo 的 `URLLoaderClient` pipe，收的一端綁在讀它的 thread 上（`BackgroundURLLoader` 是每個 frame 一條背景的 sequence；「綁在那條 sequence 上」是從 Mojo 的模型推的，沒有讀到原始碼），所以 loader 不用查表；Firefox 由 `OnStartRequest` 的 listener 決定要不要轉到背景的 thread（`RetargetDeliveryTo`）；WebKit 的請求帶 `maximumBufferingTime`，Network process 照它決定回答的形式，最接近這個做法。machopo 一個 renderer 只有一條通道、全部先到 IO thread，訊息裡的 `collect` 代替 Chromium 的「每個載入一條 pipe」。原本選一則新的訊息（暫名 `ResourceBodyStarted`），不選在 `ResourceResponseHead` 加欄位：`fetch()` 和收齊混在同一則訊息裡，每個處理它的地方都要先看欄位，它的 `body` 也有兩種意思（讀在記憶體裡的 blob 時是整個 blob，收齊時是開頭）。1b 做的時候（2026-12-15）改成加欄位：新的訊息過不了 K1 的檢查。它帶的 `ResponseHead` 還有沒遷移的無界欄位，開頭的 `BigBuffer` 也是，兩個都要標 `legacy_unbounded`，那份清單只准變短；`ResponseHead` 又難加界（`data:` URL 的回應開頭帶著整個 URL，最長到一則請求訊息裝得下的量），用 `BoundedWire` 包起來的上限只能取接近一則訊息的上限，名義上有界、每個大的載入多編碼一次。加欄位不多無界的欄位；看欄位的實際上只有 IO thread（它先拿走 `collect` 的，main thread 和 worker 只看到串流的）。`ResponseHead` 加界是 K1 留給各軌道的遷移，不在這一份做。不選發請求之前先告訴 IO thread「這個編號要收齊」：main thread、每個 worker 的 thread 和 IO thread 要共用一張加鎖的表（`--single-process` 時寫它的 thread 又不一樣），說不出非用不可的理由。
7. **接成一塊的那次複製在 IO thread 上，每到一段做一次**（2026-12-15）：交出去的 `BigBuffer` 是一塊連續的記憶體，pipe 收到的是最多 64 KiB 的一段一段，總要有一次接起來。有 `Content-Length` 時一開始照它配好一塊（不超過第 3 條的上限），沒有的邊收邊長大。拿到它的 thread 和今天一樣不多做事；有 `Content-Length` 時峰值約是 body 的 1 倍；每段 64 KiB 的複製約幾 µs（估計），和 IO thread 每段本來就做的那次（從 frame 讀出來）同一個量級。對照：Chromium 讀進 `SegmentedBuffer`、原樣交出去，script 的串流編譯和圖片的解碼直接讀分段的；Firefox 的 stylesheet 在背景的 thread 邊收邊接（有 `Content-Length` 時先配好），XHR 的 `ArrayBufferBuilder` 邊收邊長大（32 MiB 以下每次加倍，之後每次加 32 MiB）；WebKit 收成分段的 `SharedBuffer`、一則訊息送，收的一方再接成一塊。不選 IO thread 只收下那幾塊、拿到的 thread 最後接起來：複製落在 main thread（200 MiB 約幾十 ms，估計），接的時候峰值約 2 倍。不選讓用的一方吃分段的 body（Chromium）：`ResourceResponse` 和用它的每一方（script、stylesheet、圖片、字型、XHR、DevTools）都要改，圖片和字型的解碼還是要一塊連續的記憶體；它是「邊收邊處理」的一部分（「之後的可能」）。這樣大的 body 的每個位元組複製六次（「缺點」的最後一條）。
8. **模型放在 `crates/protocol/tla/`，pipe 抽象成有容量的佇列**（2026-12-15）：和請求的模型 `Requests.tla` 放在一起：這個協定跨 `net`、Browser 和 renderer，雙方共用的訊息在 `protocol`（A1 對跨好幾個 crate 的協定也是這樣放）。pipe 只用 `ipc` 的 `Pipe` 模型已經證明的性質（寫的一方不超過容量、有結尾、讀的一方可以放掉），狀態少；之後 data pipe 換成 ring 時這幾點不變，這份的模型不用改（ring 的那一份另外證明它的 ring；那一份如果改到收齊的檔案，`sanity.py tla` 會要這份的模型重讀一次）。不選擴充 `ipc` 的 `Pipe` 模型：`ipc` 不知道回應的開頭、結束和 `Responder`，上下兩層混在一份。不選放在 `renderer`：模型有一半在描述 Browser 和 `net`。不選在模型裡直接引用 `Pipe` 模型（`INSTANCE`）：每一段、每一次回報都在模型裡，狀態多很多、TLC 慢，證明的是同一件事，而且 pipe 的實作一換就得跟著改。這是 machopo 自己的驗證方式（RFC 0203 的第 7 條），三家沒有可以對照的模型。
9. **量門檻用 `bench.py ipc` 的兩個新 case**（2026-12-15）：門檻在兩種大小上省的不一樣。`small-scripts`（每次同時插入 200 個 2 KiB 的 `<script src>`，量到全部 `load`，換算成每個 script 幾 µs）看訊息數：一則對五則（開頭、`PipeOpened`、`PipeData`、`PipeEnded`、結束）。`medium-scripts`（每次 48 個 256 KiB 的，MiB/s）看複製：三次對六次。原本寫每次 16 個，1c 做的時候（2026-12-15）改成 48 個：16 個 machopo 一次只要約 5 ms，`bench.py ipc` 要每次 10 ms 以上（`performance.now()` 的解析度是 0.1 ms）；大小不變，量的還是 64 KiB 到 512 KiB 那一段。script 的內容照 `script` 那個 case，大多是註解加一行計數，頁面檢查每個都跑了，量到的主要是載入的路。比法：`--against` 一個只在本機、不推上去、量完就刪的暫時 commit（門檻 0，一律開 pipe），`--runs 5`；一律開 pipe 在任一個 case 比較慢、而且兩邊的 95% 區間不重疊，才留著門檻，否則照第 1 條改成一律開 pipe。兩個 case 之後留著，驗收和平常和 Chrome 比都用得上。machopo 每個請求開一條新的連線，本機的連線建立也算在每個 script 裡：兩個 build 都有，比較時抵掉；它大到蓋過門檻省下的，表示真的頁面上也看不出差別，照「量過再改」就改成一律開 pipe。不選只加 `small-scripts`：量不到 64 KiB 到 512 KiB 那一段，那一段的差別是複製，不是訊息數。不選只靠 `hot_paths` 數訊息和複製：數字固定、不受雜訊影響，但數到多幾則訊息不代表頁面看得到變慢。量測的方法沒有三家的對照。
10. **同步 XHR 和 dedicated worker 的主 script 的開頭是原本的回答訊息加上 `body_pipe`**（2026-12-15，第 2 段開始前）：`SyncResourceResponse` 和 `DedicatedWorkerScript` 各加一個 `body_pipe`；有 pipe 時 `result` 是回應的開頭、`body` 是空的，之後一則 `ResourceComplete`（和第 6 條的 `collect` 一樣）。IO thread 收齊的一方認得帶 pipe 的這兩則，收齊之後交出同一則訊息（`body` 是整個），所以 main thread 的同步等待和 worker thread 照舊等一則；收齊的一方的表多記一項「收完交出哪一種」。同步 XHR 的轉址照舊由 Browser 跟、放在這則裡，main thread 只醒一次。不選三種都用 `collect` 的 `ResourceResponseHead`：收齊的一方要從編號認出是哪一種載入，同步 XHR 的轉址要另外送，開頭到了才知道它們是誰的。不選新的訊息：同第 6 條，K1 的檢查不准多無界的欄位。對照（讀原始碼）：Chromium 的同步 XHR 由 network service 寫 data pipe，renderer 另開一條 thread（`ThreadPool::CreateSingleThreadTaskRunner`）讀、接起來，main thread 等 `WaitableEvent`，每次轉址醒來跑 Blink 的檢查、再叫讀的 thread 跟，最後醒一次（`resource_request_sender.cc`、`sync_load_context.cc`）；machopo 的那些檢查本來就在 Browser，所以只醒一次。Firefox 的 main thread 跑巢狀的 event loop（`SpinEventLoopUntil`），parent 用 IPC 分段送 body，每一段在 main thread 上收。WebKit 的 network process 收齊，用一則同步回覆帶整個 body（`PerformSynchronousLoad` 的回覆帶 `Vector<uint8_t>`，就是 machopo 改之前的做法）。
11. **dedicated worker 的主 script 由 IO thread 收齊**（2026-12-15，第 2 段開始前）：和第 2 條同一個收齊的一方、同一個上限，worker thread 照舊等一則 `DedicatedWorkerScript`。不選 worker thread 自己讀 pipe（Chromium：拿到開頭和 pipe 才起 worker thread，`WorkerMainScriptLoader` 在 worker thread 上讀、邊讀邊解碼）：worker thread 閒著在等，不會像 main thread 那樣卡住下載，但要多一套讀 pipe 和上限的程式；邊讀邊解碼是「之後的可能」的邊收邊處理。對照：Firefox 先起 worker thread，由跑它的 content process 的 main thread 開 channel、讀，worker thread 在 sync loop 裡等；WebKit 由建立者的 web process 讀（是 main thread 是從 loader 的 context 推的），整份到了才起 thread。
12. **shared worker 的主 script，Browser 不看 body，renderer 檢查和解碼**（2026-12-15，第 2 段開始前；回答原本「待決定」的「今天 Browser 解碼是為了什麼」）：今天 Browser 收齊、用 renderer 的 `decode_*_worker_script` 查 status、MIME、nosniff 和解碼，只為了兩件事：script 不對就不挑或開 worker 的 process，`CreateSharedWorker` 帶解碼好的 `source`。改成 `CreateSharedWorker` 帶回應的開頭和 pipe，IO thread 收齊之後交給 main thread，renderer 照 dedicated worker 同一套規則檢查和解碼，不過的照今天語法錯誤的路（`SharedWorkerScriptFailed`）告訴 clients。Browser 照舊只從開頭決定 COEP、referrer policy 和 process。代價：status 或 MIME 不對的 script 也會先挑或開一個 worker 的 process（只在出錯時）；請求是 `SameOrigin`（或 `data:`、`blob:`），晚一點查不會洩漏跨來源的資料。不選 Browser 只看開頭、照舊在挑 process 之前查：規則分在 Browser 和 renderer 兩處，Browser 還是要用 renderer 的函式或另寫一份。對照（讀原始碼）：Chromium 的 Browser 只看轉址（`worker_script_fetcher.cc` 裡沒有 MIME 的檢查），status 在 worker thread 拿到開頭時查，MIME 和 nosniff 讀完之後查（`worker_main_script_loader.cc`、`worker_classic_script_loader.cc`）；Firefox 的 MIME 和 nosniff 在 parent 的 `nsHttpChannel` 查，status 在 content process；WebKit 在抓 script 的 web process 查（shared worker 的是 client 的那一個）。
13. **第 2 段分兩步**（2026-12-15）：2a main thread 的同步 XHR；2b dedicated 和 shared worker 的主 script。兩步各自有測試和 mutation test；2b 用 2a 加在收齊的一方的「收完交出哪一種」。這是 machopo 自己怎麼排工作，沒有三家的對照。
14. **`blob:` 的載入由 `net` 的一個入口用 `UrlLoaderClient` 回答，在記憶體裡的也一律開 pipe**（2026-12-15，第 3 段開始前；回答原本「待決定」的「在記憶體裡的 blob 是不是也一律開 pipe」）：今天四條路各自處理：串流的 `fetch()`、XHR 讀在記憶體裡的 blob 時整個放在 `ResourceResponseHead.body`，讀 Browser 的 `blob_storage` 的自己 relay 進 pipe；不串流的（`<script>`、`<img>`、同步 XHR、dedicated worker 的主 script）由 `load_blob_url_async` 收齊、記在 `bodies` 上；導覽收齊之後放進 `CommitNavigation`；shared worker 的主 script 收齊、記在 client 的 `bodies` 上；放不進一則訊息（128 MiB）的都失敗。改成 `net` 一個入口：在呼叫的 thread 上當場解析（照舊保住和 revoke 的先後），之後在 network 的 thread 上把 body（在記憶體裡的 `Bytes`，或 `blob_storage` 的 pipe）寫進一條新的 pipe，用 `UrlLoaderClient` 回答（`on_receive_response` 帶開頭和 pipe，之後 `on_complete`），和網路的載入一樣。呼叫的地方用各自現成的 client（`ResourceClient`、`NavigationClient`、`SharedWorkerScriptClient`），`blob:` 的特別分支拿掉；導覽到 `blob:` 照網路的導覽讀開頭、commit，blob 自己的 policy container 和 COEP 的檢查搬到那裡。容量照網路的 body（512 KiB）：machopo 的 pipe 的容量是額度，不先配記憶體，不用照 blob 的大小選。`ResourceResponseHead.body` 之後一律是空的，拿掉（少一個 `legacy_unbounded` 的欄位）。代價：小的 blob 從 1 則訊息變成 5 則（開頭、`PipeOpened`、`PipeData`、`PipeEnded`、結束）；第 1 條量過網路上的小 script 量不到差，`blob:` 沒有網路的時間蓋過，差可能看得到，但 `blob:` 的子資源不在常見的熱路徑上（推測，沒有量）。Chromium 也是幾則（推的，沒有數過）：`OnReceiveResponse` 帶 pipe 的 handle、「寫了幾個」的通知、寫的一端關掉、`OnComplete`；差在位元組在 pipe 的共用記憶體裡，不在訊息裡（第 4 條的 ring）。不選每個呼叫的地方自己開 pipe、relay（今天串流的 `fetch()` 的寫法擴到其他三處）：四份差不多的程式，`net` 照舊有收齊的 API。不選在記憶體裡的小 blob 照舊一則訊息：Browser 和 renderer 多一種回答，和第 1 條的理由相反。對照（讀原始碼）：Chromium 的 `BlobURLLoader` 是一個 `URLLoader`，`OnCalculatedSize` 一律 `OnReceiveResponse(head, pipe)`，容量是 `BlobUtils::GetDataPipeCapacity`（blob 的大小和 2 MiB 取小的，至少 1 KiB），導覽也用 blob 的 loader factory（`NavigationURLLoaderImpl::Start`）；Firefox 的 `blob:` 是一種 channel（`BlobURLChannel`），content process 裡用非同步的 input stream 讀，blob 不在這個 process 時先用 `SendBlobURLDataRequest` 向 parent 要；WebKit 在 Network process 的 `NetworkDataTaskBlob` 讀（和 HTTP 的 data task 同一個介面），用 512 KiB 的 buffer 經 `didReceiveData` 送（每次一個 buffer 是從程式推的）。
15. **拿掉 `bodies` 這個預算**（2026-12-15，第 3 段開始前）：第 14 條之後 Browser 不替 renderer 收齊任何 body，`bodies` 沒有東西可記。拿掉 `BudgetItem::Bodies`、`Machopo.getRendererBudgets` 的回答裡的 `bodies`、壓力測試的 `budget:bodies:*` 和報告的那一欄。不選留著：永遠是 0 的記帳。這是 machopo 自己的記帳，沒有三家的對照。
16. **beacon 的回應照今天由 renderer 收齊再丟**（2026-12-15，第 3 段開始前）：1c 之後 beacon 不串流，Browser 開 pipe，renderer 的 IO thread 收齊（最多 1 GiB，第 3 條）才交給 main thread，main thread 丟掉，和其他不串流的載入同一條路。只改說它不開 pipe 的註解。代價：伺服器回大的 body 時，renderer 為了沒人讀的資料暫時多用最多 1 GiB；Browser 只留 pipe 的量。不選回應的開頭一到就放掉 body（Firefox；beacon 改成和 `fetch(..., {keepalive: true})` 一樣串流，main thread 收到開頭時丟掉 pipe）：renderer 的串流的路要多認一種請求，DevTools 的 Network 裡 beacon 可能變成失敗或取消（Chrome 是完成）。不選由 Browser 丟掉 body：請求要多一個「不要 body」的欄位，協定要改。對照：Chromium 的 `SendBeaconCommon` 以 `RawResource::Fetch(..., nullptr)` 發，`ResponseBodyLoader` 照樣讀、`RawResource::AppendData` 放進 resource（讀了；沒有 client 時 `CancelTimerFired` 會不會取消它，沒有讀到）；Firefox 的 `BeaconStreamListener::OnStartRequest` 回 `NS_ERROR_ABORT`、`OnDataAvailable` 是 `MOZ_ASSERT(false)`（讀了）；WebKit 的 beacon 是 `CachedResource::Type::Beacon` 的 `CachedRawResource`，走一般的 `ScheduleResourceLoad`，body 怎麼處理沒有讀到（`PingLoad.cpp` 抓不到）。
17. **兩個分頁的基準 case 是 `cookie-round-trip-while-loading`，和 `main` 比**（2026-12-15，第 3 段開始前；回答原本「待決定」的「兩個分頁的基準 case 的做法」）：頁面放一個別的網站的 iframe（自己的 renderer process），iframe 一直載入 32 MiB 的不串流 `<script>`（這份改的路；改之前是一則大訊息），頁面同時量 `cookie-round-trip`（讀要經過 Browser 的 IO thread 和 network 的 thread，和下載共用）；和沒有下載的 `cookie-round-trip` 比，也 `--against` 比。不選兩個真的分頁：`bench.py ipc` 一個 case 一頁，要改工具，Chrome 會節流背景分頁的 timer（記得的，沒有讀原始碼），兩邊比不起來；別的網站的 iframe 一樣是另一個 renderer、共用 Browser 的 thread。不選量輸入的延遲：headless 下頁面量不到從 Browser 收到輸入到 handler 的時間。比較的「改之前」是 `main`（`506a95fc`，只有這份 RFC 的草稿）：`bench.py ipc --against 506a95fc --runs 5`，在 `../machopo-against` checkout、build 在 `target/against`（2026-12-15 確認可以用），頁面用工作目錄的，新的 case 兩邊都量得到。量測的方法沒有三家的對照。
18. **第 3 段分三步**（2026-12-15）：3a `blob:`（第 14、15 條）；3b beacon（第 16 條）；3c 新的基準 case、全部的 case `--against` 和照第 4 條的判斷、收尾。每一步各自有測試和 mutation test。這是 machopo 自己怎麼排工作，沒有三家的對照。

## 待決定

（沒有）

## 之後的可能

- **收齊的一方直接從收到的 frame 接到那一塊上**：取代今天「從 frame 讀成 `Bytes`、寫進 renderer 這一側的 pipe」和「從 pipe 讀出來接起來」的兩次，大的 body 的每個位元組從複製六次變成五次。`ipc` 要多一種 pipe 的讀法（位元組直接寫進收的一方給的 buffer，不經過 `Bytes` 的佇列）。第 4 條的規則裡吞吐量變差時先做這個。
- **data pipe 換成共用記憶體的 ring**（第 4 條的規則量到需要時另開一份；RFC 0203 的「之後的可能」的單通道優先權也在那裡）：照 Chromium 的做法（讀了 `mojo/core/ipcz_driver/data_pipe.cc`：每條 pipe 一塊和容量一樣大的共用記憶體，位元組在裡面，「寫了幾個」「讀了幾個」各送一則 4 bytes 的訊息，讀寫的位置兩邊各自記、不放在共用記憶體裡），machopo 的 pipe 協定（`PipeData`、`PipeRead`）已經是這個形狀，換的只是位元組放在哪裡，`ipc` 的 `Pipe` 模型和這份的模型照舊；被攻破的 renderer 在共用記憶體裡能動的只有位元組本身。大的 body 的每個位元組可以降到複製兩次（和 Chromium 一樣）；成本是 `ipc` 裡從對方可能同時在寫的記憶體讀出位元組的新 `unsafe`、每條 pipe 一塊記憶體（一個 fd 或 handle）和三個平台各接一次。要做的話建議排在 B2 之前（B1 和 B2 都動 `crates/ipc/src/data_pipe.rs`，B2 要讓 renderer 也能開 pipe）。驗收時 `medium-scripts` 比改之前慢 5–9%，多的正是這兩次複製（第 4 條），下一份考慮它和上一項。
- 邊收邊處理（Chromium 的串流編譯 script、Firefox 的邊收邊解碼）：收齊的一方已經在 IO thread 上，之後可以把開頭交給 V8 的串流編譯；那時用的一方改成吃分段的 body（Chromium 的 `SegmentedBuffer`），接成一塊的那次複製也跟著拿掉（第 7 條不選的那一個）。
- renderer 合計收著的 body 的上限（RFC 0203 的範圍之外）。

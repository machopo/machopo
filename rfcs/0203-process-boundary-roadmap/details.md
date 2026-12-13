# RFC 0203 的細節：process 邊界的盤點和各瀏覽器的對照

這份是 `README.md` 的補充，放支撐它的細節：2026-12-12 的盤點、實測的數字、各瀏覽器的逐項對照、怎麼測的。`README.md` 裡的結論和決定以那邊為準；要開哪些 RFC、先後和相依在 `roadmap.md`；每一種訊息各一列的清單在 `inventory.md`。

看的是三件事：**正確**（該結束的會結束、該送到的會送到）、**安全**（一個頁面或一個 renderer 不能拖垮 Browser 或別的 renderer，正常的頁面不會被當成壞的）、**高效**（不多複製、不互相擋）。

每一項標明依據：**測**＝實際跑過，**讀**＝只讀了程式，**推**＝從程式推論、沒有驗證。

## 盤點的方法

分兩輪。第一輪照情境查：想到一種載入或一種訊息，讀程式、寫頁面實測。這一輪每多想到一個情境就多找到問題，而且找到的是同樣幾個缺陷換個地方出現，所以它查不完。

第二輪改成照訊息查，因為訊息的種類是有限的：

1. `inventory.py`（和這份放在一起）從 `crates/protocol` 的原始碼把每一種訊息和它的欄位列出來，標出型別上沒有上限的欄位（`String`、`Vec`、`BigBuffer`、表……）。巢狀的訊息展開之後是 249 列，其中 106 列有這樣的欄位（不同的訊息是 238 種：給 Viz 的 11 種包在 `VizMsg` 裡又列了一次）。
2. 每一種訊息讀送和收兩邊的程式，回答同樣幾個問題：大小誰決定、上限在哪一邊檢查、超過或送不出去時怎樣、有沒有人等回答、收的一方留什麼、個數有沒有界。結果在 `inventory.md`。
3. 訊息清單看不到的另外列：通道建立時交的東西、`ipc` 自己的控制訊息、其他的通道（DevTools、WebDriver、字型）、Browser 和 renderer 裡接在通道後面的佇列（下面的「訊息清單之外的」）。
4. 讀出來標成「一般的頁面做得到」的，挑來實測。

後來又做了兩輪，方法相同、問的題目不同：授權（下面的「授權的盤點」）和順序（「順序的盤點」）。

**讀程式的判定是候選，不是結論**。第 4 步實測了 10 項讀出來的推論：確認的 4 項（render pass 的個數、16 個大 canvas、超過一則訊息的 canvas、iframe 很長的名字），照測的量沒有發生的 5 項（連續設很大的標題、連續設很大的 cookie、一個 task 裡開關 1,400 個 WebSocket、把 canvas 的寬改成 9,000、blur 是 NaN 的 drop-shadow），測試本身沒跑成的 1 項（2,100 個檔案的表單）。`inventory.md` 的判定沒有另外標的都只是讀的。

## 盤點的結論

`ipc` 這個 crate 本身沒有查到問題，它有模型和證明守著（下面的「現在有哪些檢查」）。249 列訊息裡 156 列沒有發現問題，88 列至少違反一條規則（各條的列數在 `inventory.md` 的「統計」），其餘 5 列是包著別的訊息的。問題都在它上面沒有規則的幾層，歸成七條（編號就是 `README.md` 的規則；規則 8、9 來自另一輪授權的盤點，在下面的「授權的盤點」）：

1. **大小沒有界的內容放進一則訊息**。一則訊息最大 128 MiB，超過的送不出去。249 列訊息裡 106 列有型別上沒有上限的欄位，約四成的可變長度欄位除了一則訊息的上限之外沒有任何檢查。
2. **送不出去時沒有人知道**。送的函式記一行 log 就回報成功；等回答的一方永遠等，同步的等待把整條 thread 卡死。Browser 這一側 64 處、renderer 這一側 98 處把送的結果丟掉。
3. **替別人留資料沒有預算**：收齊的子資源、組好的 WebSocket 訊息、很長的 URL、`history.state`、被擋下的彈出視窗的 POST body、每個 worker 的一筆紀錄、Browser 裡接在通道後面的每一個佇列。
4. **上限只有收的一方檢查**，守規矩的 renderer 超過時被當成壞訊息結束：referrer 的長度、一個 port 排著的量、render pass 的個數、iframe 的名字。
5. **不跟著主人結束**：不走串流的子資源取消不了；renderer 結束之後它的 frame sink 還留在 Viz；送不出去的訊息帶著的 port 和 blob 的授權收不回來。
6. **一個 renderer 的流量落在另一個的佇列裡**：`BroadcastChannel`、`storage` 事件、frame 的名字都是每個接收者一份，沒有每個接收端的預算；佇列滿了算在收的一方頭上。
7. **個數沒有界**：連線、載入、frame、worker、port、data pipe、IndexedDB 的連線。

**走串流的那條路（非同步的 `fetch()`、非同步 XHR、`EventSource`、導覽的文件、blob 的讀取、transfer 出去的 stream）和 port router 平常的情況是對的**，是其他幾條該看齊的樣子。

## `ipc` 提供什麼

底層是一條通道上一則一則的訊息：20 bytes 的開頭加 postcard 編的內容。在這上面有幾種帶東西的方式：

| 方式 | 位元組在哪 | 複製 | 有界嗎 |
| --- | --- | --- | --- |
| 一般的值 | 訊息裡 | 編碼、解碼各一次 | 一則 128 MiB |
| 大的位元組（`protocol::BigBuffer`） | 64 KiB 以上放進共用記憶體的 region；沒有空的 region 就留在訊息裡 | 送的寫進去一次，收的複製出來一次 | region 每條通道合計 64 MiB；放不進去的落回訊息 |
| `SharedBuffer` | 直接畫在 region 裡 | 送的不複製 | 同上 |
| 通道（lane） | 一個 renderer 可寫、另一個唯讀的 region | Browser 只轉編號 | 算在寫的一方的額度裡 |
| data pipe | 最多 64 KiB 一段，放在訊息裡 | 每段經過訊息 | 送出而沒被讀的不超過容量（有背壓） |
| 開著的檔案 | handle 跟著訊息 | 不複製 | 一則最多 16 個 |

三個數字決定了下面大部分的問題（讀：`crates/ipc/src/core/channel.rs`、`crates/ipc/src/endpoint.rs`、`crates/ipc/src/core/region.rs`、`crates/protocol/src/control_channel.rs`）：

- **一則訊息 128 MiB**。超過的被拒絕。
- **region 每條通道合計 64 MiB**。region 的大小是 2 的次方，所以一個稍大於 32 MiB 的內容就佔掉整個額度；**超過 64 MiB 的內容一定留在訊息裡**。這個 pool 不會縮：大小的組合定了就跟著通道一輩子。
- **排著沒送的 256 MiB**。超過就關掉通道，關的時候把已經排著的全部清掉。

還有兩件事：

- `String`、字串的陣列一律放在訊息裡，進不了 region；只有 `BigBuffer` 這一類可以。
- region 在收的一方的 IO thread 解完那則訊息就還回來，不等 main thread 處理。例外是跨 process 的 `window.postMessage`，它拿著 region 直到 main thread 跑到那個 task。

權限不對稱：只有 Browser 能附 handle、建 region、開 data pipe；renderer 只能寫 Browser 給它的 region。

## 誰用哪一種

| 操作 | 怎麼過 process | Browser 拿多少 | renderer 怎麼收 | 依據 |
| --- | --- | --- | --- | --- |
| 導覽的文件 | data pipe，512 KiB | 有界 | 邊收邊餵 parser | 讀 |
| 非同步的 `fetch()` | data pipe，512 KiB | 每個約 1.5 MiB | 頁面拉才讀（背壓一路通到伺服器）；`arrayBuffer()` 這一類由 renderer 累積，沒有上限 | 測 |
| 非同步 XHR | data pipe，512 KiB | 同上 | 每個 task 讀 1 MiB，全部累積，沒有上限 | 測 |
| `EventSource` | data pipe，512 KiB | 同上 | 邊收邊解析，緩衝最多 64 MiB | 讀 |
| `<script>`、module、stylesheet、`<img>`、CSS 的圖、字型、wasm | `net` 收齊整個 body，一則訊息 | **沒有上限** | 每一種都要整個 body；只有字型有上限（32 MiB） | 測（`<script>`、`<img>`） |
| 同步 XHR（main thread） | 同上 | **沒有上限** | main thread 卡著等，沒有逾時 | 測 |
| dedicated worker 的主 script、`importScripts`、worker 裡的同步 XHR | 同上 | **沒有上限** | worker 的 thread 卡著等；`importScripts` 沒有逾時 | 測 |
| shared worker 的主 script | Browser 自己抓、解成字串，放在訊息裡 | **沒有上限** | 拿到的是字串 | 讀 |
| WebSocket 收訊息 | `net` 組好整則，再切成 256 KiB 的訊息 | **每條連線一整則，最多 64 MiB** | 依額度（2 MiB）收 | 測 |
| WebSocket 送訊息 | 256 KiB 的訊息，2 MiB 的額度 | 每條 2 MiB | — | 讀 |
| `fetch()`、XHR 的 request body | 整個 body 放在請求的那一則訊息 | 一則訊息的大小 | — | 測 |
| `new Blob()` | 內容留在 renderer，要給別人時才登記到 Browser（每個 partition 256 MiB 的預算） | 有預算 | — | 測、讀 |
| `URL.createObjectURL()` | **整個 blob 的內容**放在一則訊息送給 Browser | **沒有上限，不算在 blob 的預算裡** | — | 測、讀 |
| blob 的讀取、`Blob.stream()` | data pipe，512 KiB；每個 renderer 同時 64 個 | 有界 | — | 測 |
| `fetch(blob: URL)` | 記憶體裡的 blob 整個放在回應的訊息裡 | 一則訊息的大小 | — | 測 |
| 跨 renderer 的 `MessagePort`、transfer 出去的 stream | Browser 的 port router，大內容走通道；一則超過 64 MiB 的留在訊息裡、經過 Browser | 每個 port 64 MiB、每個 renderer 256 MiB；收的一方不收時由送的 renderer 留著 | — | 測 |
| 跨 process 的 `window.postMessage` | 經過 UI thread 轉送，一則訊息 | 一則訊息的大小 | — | 測 |
| `BroadcastChannel` | 同一個 renderer 的接收者不搬內容；別的 renderer 的**每個接收者各送一份** | 每則 64 MiB × 接收者的個數 | — | 測 |
| IndexedDB 的值 | 一則訊息，兩邊都檢查 64 MiB | 有界 | — | 讀 |
| HTTP cache 的寫入 | 不過 process | 超過單筆上限就放棄不存 | — | 讀 |

目前沒有的：request body 用 `ReadableStream`（`fetch()` 會 reject）、`sendBeacon`、CSS 的 `@import`、`<link rel=preload>`、`<video>`／`<audio>`、`WebAssembly.instantiateStreaming`。renderer 沒有 script 和 stylesheet 的記憶體快取；圖片和字型在 renderer 裡各有一份去重複。

## 放不進一則訊息的被默默丟掉（規則 1、2）

`crates/protocol/src/control_channel.rs` 送訊息的函式遇到「被拒絕」時記一行 `a message the channel refused was dropped` 就回 `Ok`。兩個方向都一樣。

**門檻剛好是 128 MiB（測）**：上傳和下載各試了 60 到 136 MiB，127 MiB 成功，128 MiB 以上失敗。

| 操作 | machopo | Chromium 158 | 依據 |
| --- | --- | --- | --- |
| `<script src>` 300 MiB | `load`、`error` 都不觸發 | `load` | 測 |
| `<img>` 128 MiB 以上 | `load`、`error` 都不觸發 | `error`（內容不是圖片） | 測 |
| `fetch()` 上傳 128 MiB 以上（window 和 worker 都是） | 永遠不結束，伺服器一個 byte 都沒收到 | 伺服器收到 | 測 |
| 同步 XHR 200 MiB（main thread） | **main thread 永遠卡住**，頁面不再回應 | 回傳 200 MiB | 測 |
| 同步 XHR 200 MiB（worker） | **worker 的 thread 永遠卡住** | 回傳 | 測 |
| `fetch(blob: URL)` 200 MiB | `TypeError: Failed to fetch` | 讀到 200 MiB | 測 |
| 對跨網站的 iframe `postMessage` 200 MiB | `message`、`messageerror` 都不觸發 | iframe 收到 | 測 |
| 經過 `MessagePort` 送 200 MiB 給別的 renderer | 兩邊的 `message`、`messageerror` 都不觸發（60、100 MiB 送得到） | 收到 | 測 |
| 一個約 137 MiB 的 canvas（6,000×6,000，headless） | 帶著它的那則給 Viz 的訊息被丟掉（`a message the channel refused was dropped`，`kind` 是 `ToSink`），頁面照常跑 | — | 測 |
| IndexedDB `put` 200 MiB | `put()` 當場丟出 `QuotaExceededError`（renderer 這一側 64 MiB 的檢查），請求有結果。盤點時記成「transaction 的 `complete`、`error`、`abort` 都不觸發」是測試頁面的錯：它在 `put()` 之後才設 transaction 的 handler，`put()` 一丟例外就沒設上（2026-12-13 照 RFC 0205 的壓力測試更正） | 存進去 | 測 |
| `importScripts` 128 MiB 以上 | 沒測到（測試在前一步就卡住）；程式上那個等待沒有逾時 | 丟出 `NetworkError` | 讀 |
| `blob:` 導覽 128 到 256 MiB | frame 永遠不 commit | — | 推 |
| shared worker 的主 script 超過 128 MiB | worker 不啟動，也沒有 `error` | — | 推 |

**送的結果幾乎沒人看（讀）**：

- Browser 這一側約 110 處送訊息，看結果的 5 處，都只是記 log。renderer 這一側約 150 處，沒有一處看。
- 「被拒絕」一律回報成功，所以去看也看不到。
- 通道已經關掉時，有些情況也會以「被拒絕」的樣子回報成功（開 data pipe 的控制訊息送不出去時）。

**同步的等待都沒有逾時（讀：`crates/renderer/src/task_queue.rs`、`crates/renderer/src/worker_thread.rs`）**：同步 XHR、`window.open()`、讀 cookie、開 storage area、取字型。只有離開頁面或關閉才放掉。內容有界的幾個（字型、storage）不會被拒絕；同步 XHR 和 `window.open()`（帶 URL 和名字）沒有界。

## 排著沒送的超過 256 MiB，renderer 被殺（規則 6）

**機制（讀）**：

1. 送的時候排著的超過 256 MiB，`ipc` 關掉通道，並清掉已經排著的全部訊息。
2. `crates/browser/src/render_process_host.rs` 把「佇列滿」和「壞訊息」當成同一件事：記 `a renderer sent a bad message; ending it reason=Channel`，殺掉 process，分頁變成當掉。
3. 反方向（renderer 送給 Browser 的佇列滿）：renderer 自己立刻結束，Browser 只看到對方關了，不記成壞訊息。

超過 64 MiB 的內容一定在訊息裡，所以兩三則大的同時排著就會超過。會不會超過看兩邊誰快，所以同樣的頁面不一定每次都中。

| 情況 | machopo | Chromium 158 | 依據 |
| --- | --- | --- | --- |
| 4 個 100 MiB 的 `<img>` 同時載入（debug build） | **不到一秒 renderer 被殺**，`reason=Channel` | 4 個都 `error`，正常 | 測 |
| 同上，release build | 4 個都 `error`，正常 | — | 測 |
| 8 個 120 MiB 的 `<img>` 同時載入（release build） | **renderer 被殺** | — | 測 |
| 3 個 100 MiB、2 個 120 MiB（debug build） | 正常 | — | 測 |
| `BroadcastChannel`：一則 60 MiB，另一個分頁有 6 個接收者 | **接收的那個分頁被殺**，`reason=Channel`；送的分頁不知道 | 沒跑 | 測 |
| `BroadcastChannel`：同一個 renderer 裡 6 個 iframe、4 個 worker 各 10 則 60 MiB | 全部送到 | — | 測 |
| 10 個 100 MiB 的 blob 各 `createObjectURL()` 一次 | **renderer 不見了**，Browser 沒有記錯誤（和「renderer 自己的佇列滿」相符，是推論） | 正常 | 測 |
| 先對 `MessagePort` 送 20 則或 40 則 16 MiB，再把另一端 transfer 給別的 renderer | **送的 renderer 不見了**（自己結束，Browser 沒有記錯誤），收的那個跟著沒了 | 40 則都送到 | 測 |
| 對跨網站的 iframe 連續 `postMessage` 6 則 60 MiB 或 30 則 16 MiB | **送的 renderer 不見了**（自己結束，Browser 沒有記錯誤），30 則的那次收的一方只拿到 2 則；3 則 60 MiB、12 則 16 MiB 沒事 | 全部送到 | 測 |
| 16 個或 24 個 2,048×2,048 的 canvas 每個畫面都重畫（一個畫面約 256 MiB） | **renderer 不到一秒就不見了**（自己結束）；3 個、8 個沒事 | 24 個正常 | 測 |
| 3 個 100 MiB 的 `fetch()` 上傳同時送 | 正常 | — | 測 |

- 「自己結束」的那幾列：`crates/renderer/src/child_process.rs` 在通道因為任何原因斷掉時（自己的佇列滿也算）直接結束 process，結束碼是 0，只記在 debug 層級的 log，所以 Browser 那邊只看到「renderer 不在了」（讀）。
- `BroadcastChannel` 的每則上限（64 MiB）有守，但 `crates/browser/src/broadcast_channel.rs` 對別的 renderer 的每個接收者各送一份完整的內容，沒有 port router 那種「每個接收端排多少」的預算。
- `window.name` 改了之後，Browser 把它送給每個有這個 frame 的 proxy 的 renderer，一個很長的名字同時落在好幾個佇列裡（讀）。

## Browser 替別人留資料沒有上限（規則 3、7）

### 大小由伺服器決定

**不走串流的載入**：`crates/net/src/lib.rs` 的 `collect` 把整個 body 讀進 Browser 的記憶體才交出去，沒有上限，解壓後的大小也不算。

伺服器每秒送約 96 MiB，送到 1,500 MiB 左右。單位 MiB，是 process 的 RSS。

| 情況 | machopo 的 Browser | machopo 的 renderer | Chromium 的 browser／network service | Chromium 的 renderer | 依據 |
| --- | --- | --- | --- | --- | --- |
| `<script src>`，收到一半 | 132 → 2,353 | 79，不動 | 265／112，不動 | 558 → 3,670 | 測 |
| `<script src>`，收齊之後（debug 和 release 都是） | **5,200 到 5,400**（body 的約 3.5 倍），然後那則訊息被拒絕 | 不動 | — | — | 測 |
| 同步 XHR | 129 → 2,351 | 84，不動 | 266／110，不動 | 553 → 2,114 | 測 |
| `<img>` | 140 → 2,387 | 94，不動 | Chromium 讀 1 MiB 就取消 | — | 測 |
| worker 的主 script、worker 裡的 `importScripts` | 約 130 → 2,200 | 約 90，不動 | 沒跑 | — | 測 |
| 沒讀的 `fetch()`（對照） | 160，不動；伺服器送 6 MiB 就被擋住 | 88，不動 | 沒跑 | — | 測 |
| gzip：線上不到 2 MiB，解開 1,536 MiB，`<script src>` | 144 → 3,437 | — | — | — | 測 |
| 同一個 gzip，沒讀的 `fetch()` | 162，不動 | — | — | — | 測 |

- Chromium 也不設大小的上限，但記憶體長在 sandbox 裡的 renderer，吃光時只死那一個分頁。
- 載入結束或失敗之後 Browser 的 RSS 不降，是 allocator 留著、不是漏（測：連續載 7 個 100 MiB 的圖，停在約 570，沒有一次次往上長）。但載一個 100 MiB 的資源就讓 Browser 常駐多約 440 MiB。
- 閒置逾時是每一塊 60 秒；每 59 秒送 1 byte 的伺服器可以讓載入和它的緩衝一直活著（讀）。`EventSource` 的 body 沒有逾時（讀）。

**WebSocket**：`crates/net/src/websocket.rs` 向 `tungstenite` 拿的是完整的訊息，之後才照額度切。額度管的是「組好之後送多快」，管不到組的過程。20 條連線、每條一則 60 MiB：

| 情況 | machopo 的 Browser | machopo 的 renderer | Chromium 的 browser／network service | Chromium 的 renderer | 依據 |
| --- | --- | --- | --- | --- | --- |
| 訊息少最後 1 byte，伺服器停住 | 143 → 1,398 | 86，不動 | 269／113，不動 | 680 → 2,191 | 測 |
| 訊息完整，頁面的 main thread 卡住不讀 | 138 → 1,399 | 82 → 137 | 268／113，不動 | 不動；伺服器只送出 44 MiB 就被擋住 | 測 |

每個 renderer 最多 255 條，照比例約 16 GiB（255 條沒有實際跑）。64 MiB 這個上限也是網頁看得到的：超過的在 machopo 是 `1006` 斷線，Chromium 的上限約 4 GiB。

### 大小由頁面決定

「Browser 多了」是那一步期間 Browser 的 RSS 的增加，單位 MiB。

| 頁面做的事 | machopo | machopo：Browser 多了 | Chromium | Chromium：browser 多了 | 依據 |
| --- | --- | --- | --- | --- | --- |
| `location.hash` 設成 16 MiB | 讀得回來 | 約 1,560（debug 和 release 都是） | 讀得回來 | 約 70 | 測 |
| `location.hash` 設成 100 MiB | 幾秒內瀏覽器合計超過測試的 8 GiB 上限，被 kernel 結束 | — | 讀得回來 | 約 390 | 測 |
| `history.pushState` 100 次、每次 8 MiB 的 state | `history.length` 是 101 | 約 970 | `history.length` 是 50 | 約 590 | 測 |
| `localStorage`：同一個 key 寫 300 次、每次 2 MiB | 沒有錯誤 | **約 735** | 沒有錯誤 | 沒有長 | 測 |
| `window.name` 設成 100 MiB | 讀得回來 | 約 720 | 讀得回來 | 約 400 | 測 |
| `document.title` 設成 100 MiB | 讀得回來 | 沒有長（Browser 截到 4,096 字） | 讀得回來 | 沒有長 | 測 |
| `sessionStorage`、`localStorage` 放 8 MiB 的值 | `QuotaExceededError` | 沒有長 | `QuotaExceededError` | 沒有長 | 測 |
| 3,000 個 4,000 bytes 的 cookie | 留下 179 個 | 約 10 | 留下 179 個 | 約 16 | 測 |

- **URL 沒有長度上限**，每 1 MiB 讓 Browser 長約 100 MiB（1、4、16 MiB 各量一次：116、427、1,557）。哪些地方各留了一份沒有查。
- **session history 沒有筆數上限**，每筆的 URL 和 state 也沒有大小上限（`crates/browser/src/navigation_controller.rs`；只有重送用的 POST body 有 4 MiB）。
- **`localStorage` 的寫入批次不合併**：`crates/browser/src/dom_storage.rs` 每次 `setItem` 往批次裡加一筆，最快 5 秒才寫入，而且有每小時的寫入限制。配額只看 area 現在的大小，管不到批次。
- 只讀了程式、同樣沒有上限而且 Browser 會留著的：iframe 的 `srcdoc` 和名字（`crates/browser/src/frame_tree.rs`）、`createObjectURL()` 送來的內容（`crates/net/src/blob.rs`，不算在 blob 的預算裡）、transfer 中的 port 在 renderer 回報 `PortReleaseDone` 時帶來的訊息（讀到的是那一條路不檢查 port router 的佇列上限；實測碰到的是另一頭，見「只有 Browser 檢查的上限（規則 4）」：Browser 替 port 排的超過 64 MiB 就關掉它）、`<select>` 的選項。

### 個數沒有上限

| 項目 | machopo | Chromium 158 | 依據 |
| --- | --- | --- | --- |
| 3,000 個連到不回應的伺服器的 `fetch()` | Browser 開了 3,000 條連線（fd 23 → 3,029） | 同時 6 條 | 測 |
| 10,000 個小的 `fetch()` 同時發 | 同時開了 10,000 條連線，全部成功；Browser 133 → 646 MiB | 沒跑 | 測 |
| 同上，Browser 的 fd 上限設成 1,024 | 3,000 個請求裡約三分之二拿不到連線；Browser 還活著，之後的小請求成功 | — | 測 |
| 1,000 個不讀的 `fetch()`（每個 8 MiB） | 1,000 個都拿到回應的開頭；Browser 140 → 1,603 MiB | 同時 6 個；browser 不動 | 測 |

- `crates/net/src/http.rs` 的 HTTP client 只設了連線逾時；每個 host、每個 renderer、整個瀏覽器都沒有連線數的上限，閒置的連線留 90 秒（讀）。Chromium 是每個 host 6 條、總共 256 條。
- 每個 renderer 同時的載入數沒有上限；每個載入在 `net` 的 thread 上是一個 task（讀）。
- 只讀了程式、同樣沒有個數上限的：blob URL 的登記、shared worker 和等它啟動的 client、DOM storage 的 origin 數、每個 renderer 登記過的 document（renderer 活著就不清）、`keepalive` 的載入（沒有配額，renderer 結束後繼續跑）、停在 redirect 等 renderer 回答的載入（沒有逾時）、IndexedDB 在磁碟上的總量、分區的 cookie 的總數。
- fd 用完時其他要 fd 的事（開新的 renderer、建 region）會怎樣沒有測。

### Browser 裡沒有上限的佇列（讀）

| 佇列 | 誰往裡面放 | 最壞的情況 |
| --- | --- | --- |
| IO thread 交給 UI thread 的訊息 | 每個 renderer 送來、檢查過的訊息 | IO thread 不停地讀，renderer 送多快就長多快；每筆最多 128 MiB |
| `net` 收工作的佇列 | 載入、WebSocket、cookie、cache | 平常立刻消化；每筆帶著請求和上傳的 body |
| DOM storage 的工作佇列 | `setItem` | 每筆約 10 MiB，接到上面的寫入批次 |
| IndexedDB 的工作佇列 | IndexedDB 的操作 | 每筆最多 64 MiB |
| HTTP cache 寫磁碟的佇列 | 收到的回應 | 磁碟比網路慢時長 |
| DevTools 的訊息 | renderer 的 CDP 回覆和事件 | 只在有 client 連著時 |

## 只有 Browser 檢查的上限（規則 4）

| 上限 | 頁面怎麼碰到 | machopo | Chromium 158 | 依據 |
| --- | --- | --- | --- | --- |
| referrer 64 KiB | `pushState` 把 URL 弄到 100 KiB，再發一個 `fetch()` | **renderer 被殺**，`reason=InvalidReferrer` | 正常 | 測 |
| 同上 | `location.hash` 設成 16 MiB 之後發 `fetch()` | **renderer 被殺**，`reason=InvalidReferrer` | 正常 | 測 |
| 一個 port 在 Browser 排著的訊息 64 MiB | 先對 `MessagePort` 送 5 則或 10 則 16 MiB，再把另一端 transfer 給別的 renderer（3 則沒事） | **送的 renderer 被殺**，`reason=InvalidPortMessage`；Browser 先記 `a message port's messages waited past the limit: the pipe is closed` | 正常 | 測 |
| render pass 1,024 個 | 1,100 個 12×12、各有 `backdrop-filter` 的元素（900 個沒事） | release build：**renderer 被殺**，`reason=FrameSink(TooManyRenderPasses)`。debug build：compositor thread 在送之前的 `debug_assert` panic，之後頁面不再有畫面、`requestAnimationFrame` 不再跑 | 正常 | 測 |
| 一則訊息 128 MiB | iframe 的 `name` 設成 130 M 字，接著改它的 `srcdoc` | 建立 frame 的那則被丟掉，接著的那則變成不認得的 frame：**renderer 被殺**，`reason=SrcdocOfUnknownFrame` | 沒跑 | 測 |
| DevTools 的 session 狀態 1 MiB | 除錯的 client | renderer 被殺 | — | 讀 |
| WebDriver 回傳值的巢狀深度 128 | `executeScript` 回傳很深的物件 | renderer 被殺 | — | 推 |

renderer 送的是完整的文件 URL，沒有先截或先檢查。port 的那一項：超過上限時 Browser 關掉那條 pipe，送的 renderer 不知道、繼續送剩下的，那些訊息就成了壞訊息（後半是從 `crates/browser/src/port_router.rs` 推的）。其他兩邊都檢查的上限（WebSocket 的 chunk 和關閉原因、字型、IndexedDB 的值、blob 的 inline 大小）沒有這個問題。

## 取消和釋放（規則 5）

載到約 480 MiB（第 5 秒）時做的事，和之後伺服器看到什麼：

| 情況 | machopo | Chromium 158 | 依據 |
| --- | --- | --- | --- |
| `<script src>` 1,500 MiB，離開頁面 | **Browser 照樣下載完**（RSS 到 5,431 MiB），下一頁已經載好了 | 0.3 秒內關掉連線 | 測 |
| `<img>` 1,500 MiB，清掉 `src` 並移除元素 | **Browser 照樣下載完**（RSS 到 5,483 MiB） | 不能比（Chromium 讀 1 MiB 就取消） | 測 |
| `fetch()` 1,500 MiB，`AbortController` 中止 | 0.1 秒內關掉連線；Browser 不動 | — | 測 |
| 非同步 XHR 1,500 MiB，`abort()` | 0.1 秒內關掉連線；Browser 不動 | — | 測 |
| `<script src>` 1,500 MiB，renderer 被殺 | 0.1 秒內關掉連線 | — | 測 |
| 300 MiB 之後伺服器停住 | 約 60 秒後照閒置逾時失敗 | — | 測 |

- Browser 不知道哪個載入屬於哪個 frame，取消全靠 renderer 送取消的訊息。走串流的有送；不走串流的子資源在離開頁面和移除元素時沒有送（測）。
- `blob:` URL 的載入沒有取消的路徑，讀到整個 blob 讀完為止（讀）。
- WebSocket 中止之後，如果對方不讀，連線的 task 和 fd 會一直留著，而名額已經釋放，可以重複做（推）。
- renderer 重用同一個 request id 時，`crates/browser/src/render_process_host.rs` 直接蓋掉表裡的舊項目，前一個載入就再也取消不了。要攻破 renderer 才做得到（讀）。

## 逐訊息盤點新找到的（讀）

第一輪的情境沒有碰到、照訊息查才看到的。都只讀了程式，標「推」的連後果也是推論；有實測的已經列在上面各節。

**規則 1、2（太大的被丟掉，等的人不知道）**

- `CommitNavigation`：URL、frame 的名字、`history.state`、`blob:` 的 body 各自只受帶它來的那則訊息限制，加起來可以超過一則；commit 被丟掉之後沒找到逾時，上一層的 `load` 一直等（推）。
- `DidFinishLoad` 帶著每一個失敗的子資源的 URL，沒有上限；超過一則時 Browser 不知道這份文件載完了，別的 process 裡的上一層等不到 `<iframe>` 的 `load`（推）。
- dedicated worker 的主 script 超過一則：回答被丟掉，worker 的 thread 等下去，建立它的頁面沒有 `error`。
- shared worker：`data:` URL 的 script 在一則訊息裡出現三份，約 43 MiB 就超過（算的）；送不出去之後那個 worker 一直停在啟動中，port 和 process 都留著。
- IndexedDB：資料庫、store、index 的名字每個最多 32 M 字，合計沒有上限；`open()` 的回答和 `indexedDB.databases()` 的清單可以超過一則，之後這個 origin 的 `open()` 和 `databases()` 都不結束（推）。
- `WebSocket` 的 URL 兩邊都沒有上限：超過一則時連線停在 `CONNECTING`；之後 `close()` 送的是 Browser 沒看過的編號，是壞訊息（推）。
- `BroadcastChannel` 的 `postMessage`：內容、blob、bitmap 各自最多 64 MiB，合計沒有；送不出去時同一個 renderer 裡的接收者也收不到（推）。第 4,097 個 channel、或名字超過 64 KiB 的，不會登記，也沒有錯誤。
- `ShowPopupMenu`、`BeginNavigation`：選項或 URL 超過一則時被丟掉，renderer 以為選單開著、導覽在進行（推）。
- 同步的等待（`base` 的 `sync_wait`）沒有逾時：請求本身送不出去時（`window.open()` 的 URL 和名字、讀 cookie 的 URL 沒有上限），main thread 一直等（推）。

**規則 2（沒有逾時的等待）**

- 跨 process 的 Tab 焦點交接（`AdvanceFocus`）：Browser 等那個 renderer 回答沒有逾時，等的期間這個分頁所有的輸入事件排進一個沒有上限的佇列。旁邊的 hit test 詢問有 200 ms 的退路，但只在視窗模式。
- Browser 扣住 commit 等 `NavigationCancellationWindowEnded`、等 `PortLaneLeft` 和 `PortReleaseDone`，都沒有逾時。
- `BeginFrame` 的回答（那個 frame）送不出去時，那個 frame sink 之後再也拿不到 `BeginFrame`，Viz 只在 1 秒後記一次警告。

**規則 3（留著沒有預算）**

- 被 popup blocker 擋下的視窗把整個 POST body 留著：每個分頁最多 25 筆、每筆最多 64 MiB，到下一次 main frame commit 才清。
- 每個 dedicated worker 在 Browser 留一筆紀錄，renderer 活著就不移除。
- `window.open()` 的 shared worker 的名字、`data:` URL 當成 key 留好幾份。
- DevTools 的 session 狀態的 1 MiB 上限只算字串的長度、不算筆數：幾千萬筆空的算成 0（要攻破 renderer）。
- renderer 這一側沒有收的預算：它的 IO thread 把每一則訊息放進 main thread、worker、port 的佇列，都沒有上限；只有 WebSocket 的額度和 data pipe 會擋回去。
- 佇列的上限只算位元組、不算跟著訊息的檔案：字型的回答一則帶 16 個，要了不讀的 renderer 可以把 Browser 的 fd 用完（要攻破 renderer，推）。

**規則 4（只有收的一方檢查）**

- `fetch()`、XHR 的 body 帶著別處的 blob 而且超過 4,096 段或 64 MiB 的 inline 內容：`InvalidBlobRequest`。
- 超過約 2,047 個檔案的 multipart 表單：`InvalidPostData`（想測，測試沒跑成）。
- WebDriver 的 `executeScript`：參數的巢狀深度只有 renderer 解碼時檢查，約 63 層以上 renderer 拒絕 Browser 的訊息而結束；64 MiB 的 JSON 編成訊息約 288 MiB，被丟掉，client 沒有回答（算的）。

**規則 5（不跟著主人）**

- 帶著 port 的訊息被丟掉時，那個 port 一直停在運送中，到 renderer 結束為止。
- blob 的授權在送之前就給了對方，訊息被拒絕時沒有收回（推）。
- 一個晚到的同步回答（等的人已經放棄）留在表裡不清。

**規則 6（落在別人的佇列裡）**

- `window.name` 和 `<iframe name>`：每次改、每次 commit 都把完整的名字送給每個有這個 frame 的 proxy 的 renderer。跨網站的 frame 輪流設兩個很長的名字，可以把別的 renderer 的佇列排滿。
- `storage` 事件：每次 `setItem` 把 key、新值、舊值和 URL 送給每個開著這個 area 的 renderer，寫的那個也有，不合併；URL 沒有檢查。實測 100 次、每次 2 M 字沒事（「查過沒問題的」）。
- IndexedDB 的結果每個最多 64 MiB，但做好就送、不等對方收：幾個大的 `get()` 同時做就超過佇列的上限（推）。
- WebSocket 的額度是每條連線 2 MiB，255 條合計 510 MiB 可以同時在路上。

**規則 7（個數）**

- frame 的個數沒有上限，renderer process 的個數也沒找到上限；每多一個子 frame，Browser 對這個分頁的其他每個 renderer 各送一則。
- port router 的項目、IndexedDB 開著的資料庫和連線（只有閒置的會清，最多留 64 個）、`pushState` 之後送給每個 proxy 的狀態更新，都沒有個數或頻率的上限。
- 被攻破的 renderer 可以不經過使用者的動作一直開分頁：Browser 不檢查 `OpenUrl` 有沒有 user activation，也不限速。

## Viz 這一側

renderer 的 compositor 把 frame 和像素交給 Browser 的 process 裡的 Viz。這一側原本就有檢查（`protocol::viz` 的 `check`、每個 client 和合計的 shared image 上限、tile 的記憶體由 Browser 分），40 種訊息裡 30 種沒有問題。

**測過正常的**（debug build，headless）：1,500 個各有 `filter` 和 `opacity` 的元素（renderer 沒有被結束；之後在 ci build 上重跑（2026-12-13）時 5 個畫面 10 秒內畫不完，記進 `docs/limitations.md` 的「Compositor、layer 和 input」）、40 個 filter 函式、16,384×16,384 的 canvas、5,000 個合成層、100,000 px 見方的合成層、3,000 個小捲動區、把畫過的 canvas 的寬改成 9,000、blur 是 NaN 的 `drop-shadow`（算出來的值是 0）。

**測到的問題**（已經列在上面各節）：

| 情況 | machopo | Chromium 158 |
| --- | --- | --- |
| 1,100 個有 `backdrop-filter` 的小元素 | release build：renderer 被殺（`TooManyRenderPasses`）。debug build：compositor thread panic，頁面不再有畫面 | 正常 |
| 16 個 2,048×2,048 的 canvas 每個畫面重畫 | renderer 自己結束 | 24 個正常 |
| 一個 6,000×6,000 的 canvas（headless） | 那則訊息被丟掉 | — |

**讀到的**：

- compositor 送之前只照上限裁掉 quad 和 shared quad state（`fit_to_limits`），render pass 的個數只有一個 `debug_assert`。其他的上限（filter 的個數、hit test 的區域、activation 的相依、tile 的記憶體）送的一方都有守。
- canvas 的快照不算在 compositor 的 tile 預算裡；Viz 那邊每個 client 的上限是 tile 預算的兩倍（至少 1 GiB）和 65,536 張，超過的那張不建、畫成空的，client 不知道。
- 「client」是 frame sink、不是 process：一個 renderer 有幾個 local root 就有幾份上限，只有合計（實體記憶體的一半）管得住它，而合計是所有分頁和 Browser 自己的 UI 共用的。一個 client 把它用完時，其他每個 client 新的圖都建不出來（推）。
- 沒有 GPU 的 shared image 時（headless 而 renderer 是自己的 process），每個 frame 帶著看得到的每一塊 tile 的像素；超過約 770 塊不是純色的 tile、或一個大的 canvas，frame 就超過一則訊息（算的）。
- renderer 結束之後，它的 main frame 的 sink 沒有從 Viz 拿掉，它的 surface 和 shared image 留到重新載入、導覽或關閉。
- 所有 renderer 的訊息在一條 IO thread 上解開和檢查，所有 frame 在一條 Viz thread 上合成、一條 GPU thread 上畫：一個看得到的 client 交一個 262,144 個 quad 的 frame，每個分頁都付它的時間。GPU thread 卡在 present 時，每個分頁都拿不到 `BeginFrame`，兩邊都沒有逾時。
- 要攻破 renderer 才碰得到的：frame 的 `resource_list` 沒有長度上限，檢查時照那個長度先配一個表；帶在 frame 裡的像素不算在 shared image 的預算裡；可以不等 `BeginFrame` 一直交 frame，Viz 的佇列沒有上限。

## 訊息清單之外的（讀）

| 種類 | 有幾種 | 沒有界的 |
| --- | --- | --- |
| 通道建立時交的 | 8 | 沒有（系統字型的名字的清單隨機器，不隨頁面） |
| `ipc` 自己的控制訊息（data pipe、region、通道） | 16 | 每條通道的 data pipe 沒有條數上限，而且 Browser 的 IO thread 每一輪對全部的 pipe 掃一次：一個分頁有很多沒讀的串流 `fetch()` 時，每個分頁的 IPC 都變慢；寫的一方不回報「映射好了」的通道各佔 Browser 一個 fd，每個 renderer 最多 1,024 個；一則訊息可以提同一塊 region 很多次，每次都複製出來 |
| 其他的通道（DevTools 的 pipe 和 WebSocket、WebDriver 的 HTTP、字型的 thread） | 14 | client 不讀時給它的輸出沒有上限；給 UI thread 的指令沒有上限（每則最多 64 MiB）；`machopodriver` 沒有設 HTTP body 的上限；字型的 thread 是整個 Browser 共用的一條，renderer 同步地等它、沒有逾時 |
| Browser 裡接在通道後面的佇列 | 16 | IO thread 交給 UI thread 的（壞訊息的處理也排在裡面）、交給 `net` 的、交給 Viz 的、Viz 交給 GPU thread 的、DOM storage、IndexedDB、設定、字型、HTTP cache 和 cookie 寫磁碟的，都沒有上限；輸入事件的佇列沒看到上限；每個 renderer 的幾張表只增不減 |
| renderer 裡接在通道後面的佇列 | 10 | main thread 和 worker 的 task 佇列、port 的收件佇列、給 compositor 的，都沒有上限 |

`--single-process` 時 renderer 和 Browser 之間的訊息不經過 `ipc` 的通道：一則訊息、佇列和 region 的三個上限都不適用。

另外更正前面的一個數字：有 GPU 的 renderer 啟動時先拿到 4 MiB 的 tile 用的 region，所以 64 MiB 那一級的 region 它永遠要不到；renderer 送給 Browser 的內容超過 32 MiB 就一定留在訊息裡，不是 64 MiB。

## 授權的盤點

前面幾節問的是大小、結果、預算和個數。這一輪對同樣的 249 列和訊息清單之外的通道問另一題：**假設送的 renderer 已經被攻破（可以送任何格式正確的訊息），這則訊息能不能讓它讀到、改到或動到不屬於它的網站的東西；Browser 送的訊息有沒有帶收的 renderer 不該看到的資料**。每一列另外記「有沒有一個測試，在違反那個檢查時會失敗」，因為這一類要攻破 renderer 才碰得到，沒辦法像前面用一般的頁面實測。每一列的結果在 `inventory.md` 各表標著「授權」的那一欄。

**結論**：249 列裡 36 列不涉及，173 列有檢查（其中 19 列沒找到測試），40 列有缺口。沒有找到「renderer 拿得到任意網站的資料」這種洞：frame、loader、blob、port、cookie、storage、frame sink 的歸屬 Browser 都有檢查，renderer 的 process 鎖在它的網站上。缺口歸成兩條（編號接著 `README.md` 的規則）：

- **規則 8：Browser 自己查**。訊息裡的編號屬於誰、renderer 的宣稱是不是真的、一件事允不允許，要由 Browser 對照它自己知道的決定。26 列。
- **規則 9：只給該看的**。Browser 送給一個 renderer 的資料，只有那個 renderer 的網站該看到的。14 列。

40 列裡 27 列後果很小或要有別的條件，5 列是 `docs/limitations.md` 已經列的，剩下 8 列。

**一般的頁面就碰得到的兩項（測）**

| 情況 | machopo | Chromium 158 |
| --- | --- | --- |
| 網站 A 的一筆歷史紀錄帶著 `history.state`，那個 URL 後來轉址到網站 B，`history.back()` | 網站 B 的文件讀得到網站 A 寫的 `history.state` | `null` |
| 頁面和它的跨網站 iframe 同時各跑 40 個 100 ms 的 IndexedDB transaction | 每次都有一個 transaction 被中止（`InvalidStateError`），跑 4 次都是 | 都完成 |

- 第一項（規則 9）：Browser 把那筆紀錄的 state 和 blob 送給最後 commit 的 renderer，沒有檢查 commit 的文件和那筆紀錄是不是同一個來源（讀）。`window.name` 在兩個瀏覽器都留著。
- 第二項（規則 8）：transaction 的編號是每個 renderer 自己數的，Browser 原樣放進整個 profile 共用的一張表，撞號時後到的被當成重複（讀）。不是資料外洩，是一個網站的正常操作讓另一個網站的操作失敗。

**要攻破 renderer 才碰得到的（讀）**

規則 8：

- **導覽的編號沒有檢查是誰的**：`SameDocumentNavigationFailed`、`DidCommitSameDocumentNavigation` 帶的編號不必屬於送的 frame，可以拿掉同一個分頁裡別的 frame 進行中的導覽紀錄、移動分頁目前的歷史位置。拿掉之後 commit 的路會怎樣沒有追到底。
- **開視窗憑 renderer 一句話**：`OpenUrl` 不經過 Browser 的使用者輸入檢查和 popup blocker，`new_window` 是 false 時不看 sandbox；`CreateNewWindow` 的 popup blocker 信 renderer 說的 `user_gesture`。
- **DevTools 的 session 狀態**：分頁裡任何一個 renderer 都能覆寫，Browser 只檢查大小；session 的編號是連續的。下一個接手的 renderer 在 attach 時照著裡面的指令執行。「有 DevTools 或自動化連著時，被攻破的跨網站 iframe 能讓 script 在分頁之後導覽到的網站執行」是推論，沒有跑過，也沒有讀 V8 inspector 那一側。
- **user activation 是 renderer 說的**（已知）：Browser 沒有自己的狀態，不對照它實際送出的輸入。`Sec-Fetch-User`、把分頁帶到前面、移動焦點都跟著信。
- **幾個政策只在 renderer 檢查**（已知）：script 能不能關掉分頁、sandbox 的 frame 能不能導覽。
- 後果小的：選單的位置沒有限制在自己的 frame 裡；`StorageEvent.url` 可以假造；hit test 回答的座標照單全收；main frame 的 renderer 可以假造子 frame 的 DevTools 訊息；referrer 的 URL 只在一種請求檢查來源；換網站而且留著舊畫面時，舊網站的 frame sink 到新的第一個畫面出來之前都還在，沒有逾時（推）。

規則 9：

- **不透明的回應**：`net` 有擋跨來源內容的檢查，但只擋認得出是 HTML、XML、JSON 的、標了 `nosniff` 的和從中間開始的 206；沒有 `Content-Type` 的不檢查就過。狀態、最後的 URL、`Set-Cookie` 以外的標頭、`no-cors` 請求每一次轉址的 URL 和標頭都送到 renderer 的 process。請求的模式和目的地是 renderer 選的。
- **frame 的複製**：別的網站的 frame 的 `window.name` 和完整的來源送給同一棵樹（和 opener 那一串）上的每個 renderer；換網站時，新的 renderer 拿到前一份文件的來源和 `window.name`。
- 後果小的：導覽每一次轉址的完整 URL 送給 commit 的 renderer；上一層的 renderer 知道被 `frame-ancestors` 擋的回應最後的來源；字型檔的編號和 `BeginFrame` 的 `sequence` 是共用的計數，看得出別的 renderer 的活動（推）。

**訊息清單之外的**（32 項，讀；一項實測）：沒有找到缺口。`ipc` 的 region、通道和 data pipe 的編號都是每條通道自己的，一個 renderer 提不到別人的；DevTools 和 WebDriver 的端點的檢查沒有發現問題；字型的服務只認系統的字型，不讓 renderer 指定路徑。唯一沒辦法從程式確定的是「啟動 renderer 時有沒有把 Browser 別的 fd 留給它」：程式沒有一步是關掉其他的 fd，靠的是每一個 fd 都標了 close-on-exec。實測 Linux 的 headless：renderer 繼承到的只有 stdin、stdout、stderr 和它的通道（一個時間點、一個 renderer；macOS 和 Windows 沒看）。

**沒有測試守著的檢查**：19 列的檢查是對的，但沒找到「renderer 違反時測試會失敗」的測試（另外有缺口的那 40 列裡也有 11 列是這樣）。這些檢查之後被改掉不會有東西發現。只搜了 `crates/` 底下的測試，沒有搜 WPT 和情境測試。

**各瀏覽器**：這一輪沒有讀三個瀏覽器的原始碼；上面和 Chromium 的比較只有實測的那兩項。每一份子 RFC 開始時再從原始碼讀。

## 順序的盤點

前兩輪是一則訊息一則訊息問的，看不到要好幾則訊息才成立的問題：兩邊同時動作、訊息在路上交錯、一邊已經結束一個物件而另一邊還在提它。這一輪改成照**有編號的物件**列（frame、導覽、loader、port、worker、transaction、frame sink……），每一種問同樣幾題：編號誰發、會不會重用；哪一邊能結束它；每一則提到它的訊息在它已經結束時怎麼處理；等它的人在每一種結束的方式下會不會被叫醒；有沒有測試。

**結論**：列了 86 種物件，51 種沒有問題，36 項發現。它們沒有帶來新的性質或規則，都落在已有的性質 1（守規矩的 renderer 被當成壞訊息）、性質 2（等的人沒有被叫醒）和規則 5（結束之後留著東西）；新的是查的方法。交錯的情況沒有找到任何一個測試。

**壞訊息的 48 種理由裡，讀程式判成「守規矩的 renderer 因為交錯碰得到」的有 15 種**；實測到 4 種（下面兩張表）。其中 `CommitOfNoNavigation` 讀程式時判成碰不到、實測碰到了：讀出來的判定兩個方向都可能錯。

**實測**（一般的頁面，debug build，headless）

| 情況 | machopo | Chromium 158 |
| --- | --- | --- |
| 迴圈裡建立跨網站的 iframe、隨機移除，iframe 裡的頁面同時自己在兩個網站之間導覽（6 到 12 秒） | 14 次裡 10 次，主頁面的 renderer 在幾秒內被殺；理由看到 `DetachUnknownFrame`、`SrcdocOfUnknownFrame`、`CommitOfNoNavigation` | 12 秒建立 1,506 個，正常 |
| 同樣的迴圈，iframe 裡的頁面不自己導覽（8 種變化，各 200 個） | 都正常；之後在 ci build 上重跑（2026-12-13）：「把跨網站的 iframe 改成 `srcdoc` 再移除」那一種 11 次裡 2 次被殺（`DetachUnknownFrame`），改成 1,000 個是 4 次裡 3 次，另外 7 種都正常 | — |
| 迴圈裡建立會開關 WebSocket 的 worker，隨機終止（8 秒） | 2 次裡 2 次，renderer 被殺，`InvalidWebSocketRequest` | 8 秒 1,909 個，正常 |
| worker、shared worker、`fetch()` 加中止、blob URL、IndexedDB、port、`BroadcastChannel` 隨機建立和結束（10 秒，約一萬個操作） | 2 次都正常 | 正常 |

**原因和其他讀到的**（讀；時間上碰不碰得到是推論，除非上面測到）

frame 和導覽（20 種物件，7 項）：

- 一個 frame 被別的 renderer 的 commit 換掉時，Browser 把它底下的 frame 從表裡拿掉，但沒有記成「剛退役的」；舊的 renderer 之後提到它們的訊息是壞訊息。這一條路通到 12 種理由。
- 「剛退役的編號」只有兩則焦點的訊息會查；改 `srcdoc`、改政策、移除 frame 提到同一個編號時不查。
- 開始一個導覽的 renderer 在它說「可以 commit 了」之前不在了，那個導覽被扣住、永遠不 commit。
- 四種情況下 Browser 和 renderer 對同一個東西的認知之後一直不一樣：回不來的同文件 traversal 留在 pending 裡，之後 `back()`、`forward()` 的位置算錯；被放棄的 speculative frame；焦點的兩則訊息交錯；renderer 丟掉的 commit。

載入和 worker（19 種物件，6 項）：

- worker 的 WebSocket 的 `Open` 和 worker 被移除交錯時，Browser 拒絕那個 `Open` 但沒有記下這個編號，worker 接著送的 `Close` 是壞訊息（上面測到的）。
- 「剛關掉的 WebSocket」只記最近 1,024 個；中間隔了更多個關閉時，晚到的訊息是壞訊息。
- shared worker：連線和 worker 自己的 `close()` 交錯時，port 被丟掉、沒有 `error`；client 的紀錄照 renderer 和 loader 清，比文件粗，worker 會活得比它的 client 久。

renderer 之間的訊息和儲存（19 種物件，15 項）：

- port 的 5 條路會讓守規矩的 renderer 以 `InvalidPortMessage` 結束：帶著還沒送到的訊息（裡面又帶著另一個 port）再被 transfer；`PortReleaseDone` 交回的訊息帶著前一個持有者還沒放完的 port；運送途中因為排的量被關掉（已經測到的那一項）；Browser 關掉 port 沒有通知現在拿著它的 renderer；一個 port 被放超過 64 次而第一個持有者還沒回答。
- 帶著 port 的訊息送給已經不在的 renderer 或 frame 時，port 沒有被關掉、留在 router 裡（三條路）。
- IndexedDB 和 DOM storage 在 renderer 結束之後（UI thread 和 IO thread 的先後）會重新建出那個 renderer 的紀錄；`AckVersionChange` 只照請求的編號對。
- 兩個 renderer 同時寫 DOM storage 的同一個 key 會收斂到同一個值。

process 本身、Viz 和輸入（28 種物件，8 項）：

- 上一層的 compositor 有一個畫面沒畫某個 iframe 的 surface（捲出看得到的範圍），Browser 就忘了它被允許嵌入那一塊；embed 被換掉之後它再畫舊的那一塊，是 `FrameSink(EmbedsSurface)`。
- 輸入事件的回答照「第幾個」對，但 renderer 回答的順序和送的不一樣（滑鼠移動等下一個畫面、滾輪立刻），滾輪的資訊會配到別的回答上。
- 選單的結果不帶是哪一個選單：晚到的結果會套到下一個 `<select>` 上。
- 第一個分頁的 frame sink 是在 renderer 的 compositor 啟動之後才向 Viz 登記的，其他的都是先登記。
- renderer 結束時有幾張表沒有清；等畫面狀態的請求在 renderer 換掉時沒有回答（只影響 headless 的測試工具）。

**沒有做的**：除了上面的四個壓力測試，其他 30 多項都沒有實測；沒有對照其他瀏覽器的原始碼。

## 現在有哪些檢查（讀）

**`ipc` 這個 crate**（`crates/ipc/soundness.md` 的「怎麼驗證的」）：TLA+ 的四個模型守通道、data pipe、region 和通道（lane）的協定；Verus 守 `core/fit.rs`、`core/credit.rs` 的算術；loom 和 shuttle 守送出的佇列和它的鎖；Miri 和四個 fuzz target 守 `unsafe` 和惡意的對端。模型檢查的是協定，不是 Browser 的 router 和 renderer 的 bridge 的程式；這些都只在本機跑。

**`ipc` 上面的幾層**：

- `scripts/sanity.py boundary` 檢查 crate 的方向、訊息能不能序列化、訊息裡不能有裸的 `Vec<u8>`（照行比對）。不檢查大小。
- 沒有帶上限的字串或陣列的型別；新增一個沒有上限的 `String`、`Vec`、`BigBuffer` 欄位，沒有任何測試會失敗。
- 送的結果：`let _ = …send` 在 `browser` 出現 64 次、`renderer` 98 次；clippy 的 `let_underscore_must_use` 沒有開。
- 不可信輸入的 panic lint 沒有涵蓋 `shell`（它解析 DevTools 的輸入）、`ipc` 和 `protocol` 的大部分。
- Browser 收訊息的 fuzzer 是位元組的變異、只看 panic、每則最多 64 KiB、沒有 region，不在 CI 上。沒有任何測試灌大量訊息或看佇列長多少。
- 壞訊息有 48 種理由，都經過同一個函式，它只記 log；佇列滿和解碼失敗都記成 `Channel`。一般的頁面碰得到的：實測到的 `InvalidReferrer`、`InvalidPortMessage`、`Channel`、`FrameSink(TooManyRenderPasses)`、`SrcdocOfUnknownFrame`；讀到的 `InvalidBlobRequest`、`InvalidPostData`。

沒有人寫下來、所以也沒有東西守的，是整個邊界的性質：守規矩的 renderer 不會被當成壞的、每個請求都會結束、Browser 替一個 renderer 留的不超過它的預算、一個 renderer 不會讓另一個被結束。

## 高效

吞吐量和 Browser 的 IO thread 的佔用都沒有量過。量到和讀到的：

- **一個不走串流的 body 在 Browser 佔約 3.5 倍**（測）：一塊一塊收的一份、接成一塊的一份、編進訊息的一份。
- **大的位元組複製兩次**（讀）：送的寫進 region 一次，收的在 IO thread 上複製出來一次。
- **Browser 只有一條 IO thread 管所有 renderer 的通道**（讀）：一個 renderer 的大資料在上面複製時，其他 renderer 的訊息都在等。
- **data pipe 的資料是訊息，不是共用記憶體**（讀）：每段最多 64 KiB，和其他訊息排同一條通道。Chromium 的 data pipe 是每條一塊共用記憶體的 ring。
- **WebSocket 不走 data pipe 是對的**：它的 chunk 到 64 KiB 已經在共用記憶體裡，改過去不會更快。
- **renderer 對 renderer 都繞 Browser**：量過，小訊息單程多 2 到 5 µs，大內容走通道時 Browser 不碰內容。這一項不用動。例外是一則超過 64 MiB 的：它留在訊息裡，經過 `MessagePort` 送一則 100 MiB 時 Browser 的 RSS 從 132 到過 629 MiB（40 則 16 MiB 是 243；每秒取樣一次，可能沒取到最高點）（測）。
- blink_perf 有現成的 `websocket/receive-arraybuffer-1MBx100.html`，`bench.py` 沒有接。

## 改成串流時 renderer 這一側要處理的（讀）

- **每一種不走串流的子資源都要整個 body**：script、module、stylesheet、圖片、字型、wasm 都是把完整的位元組交給解析或解碼，沒有一個能邊收邊處理。所以改走串流之後是 renderer 自己收齊（和 Chromium 一樣），並且要決定 renderer 這一側的上限。
- **worker 裡的同步載入只認整則的回應**：`crates/renderer/src/worker_thread.rs` 的等待看到串流的回應開頭不會結束。
- **main thread 的同步 XHR 卡在等待裡**，沒辦法在同一條 thread 上讀 pipe；要由 IO thread 讀，或把回應直接交給等的那一方。
- **renderer 這一側幾乎沒有大小上限**：`fetch()` 的 `arrayBuffer()`、XHR 的累積都沒有。
- **取消的訊息已經有**（`CancelResource`），不走串流的子資源只是沒送。
- **上傳要讓 renderer 開 data pipe**，現在只有 Browser 能開；`crates/ipc/src/endpoint.rs` 收到對端開 pipe 時容量照對方說的建、條數不限，要先加上限。

## 改走 data pipe 的成本

子資源的回應從「一則訊息」改成 data pipe 時，原本沒有的成本有四項。除了第 3 項的數字，都是從程式讀出來的，還沒量。

| 成本 | 為什麼 | 能不能設計掉 |
| --- | --- | --- |
| 小的回應變貴 | 現在一個小子資源是一則訊息、main thread 一個 task。走 pipe 是回應開頭、開 pipe、資料、結束、完成，加上 renderer 回報讀了多少，約五到六則訊息 | 能：body 小而且已經到齊時，回應開頭那則訊息直接帶 body、不開 pipe（`blob:` 和沒有 body 的回應現在就這樣走）。Firefox 在 `Content-Length` 已知且小於視窗、或從 cache 讀的時候不做流量控制，是同一個想法 |
| main thread 忙的時候下載會停 | pipe 只有 512 KiB，renderer 不讀，Browser 就不讀 socket。由 main thread 讀的話，一段長的 script 執行期間所有子資源的下載都停住 | 能：要整個 body 的那幾種由 renderer 的 IO thread 收齊，收完才交給 main thread |
| 位元組走 socket，不走共用記憶體 | 現在 64 KiB 到 64 MiB 的 body 寫進 region，訊息只帶位置。pipe 的資料是 64 KiB 一段的訊息，每一段經過 kernel 進出各複製一次，並且佔用 Browser 那一條所有 renderer 共用的 IO thread | 部分：[RFC 0004](../0004-multi-process/README.md) 的原型量過 16 MiB 當管道送，一段一段走控制通道是 1.47 ms、共用記憶體的 ring 是 0.31 ms（macOS）。1.47 ms 遠快於網路，只對從 cache 或 blob 來的大資源有感；要不要換成 ring 等量過再決定 |
| 失敗不再是一次到位 | 現在 renderer 拿到的是完整的回應或失敗。走 pipe 之後有「收到一半才失敗」；三個同步的等待也要認得分段的回應 | 是複雜度、不是執行時的成本；由 IO thread 收齊才交，可以把它收在一個地方 |

會變好的：Browser 不再佔 body 的 3.5 倍；沒有「一則訊息太大」和「佇列滿」（每段最多 64 KiB，其他訊息可以插在中間）；取消有效。複製次數大致持平：現在是接成一塊、寫進 region、renderer 複製出來三次；pipe 是進訊息、進 pipe 的緩衝、讀出來三次，多的是 kernel 那兩次。

## 各瀏覽器的做法

2026-12-12 從三個專案的 `main` 讀的：Chromium（`chromium/chromium`）、Firefox（`mozilla-firefox/firefox`，`935724ec`）、WebKit（`WebKit/WebKit`，`e38df90e`）。沒有另外標的都是在原始碼裡讀到的；「沒找到」是讀了相關的函式、搜過相關的目錄沒有看到，不是全庫搜尋的結果；「推」是從讀到的型別推論；「沒查」是沒有讀。

Firefox 現在的 `main` 已經沒有 socket process（process 的種類裡沒有它，`netwerk/ipc/` 底下沒有 `SocketProcess*`），下面 Firefox 的「網路這一側」都是 parent process。WebKit 的是 Network process。

### 訊息和佇列

| 項目 | machopo | Chromium | Firefox | WebKit |
| --- | --- | --- | --- | --- |
| 一則訊息的大小 | 128 MiB；超過的丟掉、回報成功 | 沒有可以設定的上限（`mojo/core/embedder/configuration.h` 只剩三個欄位；長度是 32 位元的欄位）；陣列超過時送的一方 `CHECK` 失敗、自己當掉 | 256 MiB（`ipc_channel.h` 的 `kMaximumMessageSize`）；超過時送的一方 `MOZ_CRASH`（`MessageLink.cpp`、`NodeChannel.cpp`） | 沒找到上限；附件超過 16,383 個時丟掉、回報失敗（Cocoa） |
| 大的位元組 | 64 KiB 以上放 region；每條通道合計 64 MiB，超過 64 MiB 的一定留在訊息裡 | `BigBuffer`：64 KiB 以上放共用記憶體，配不到才留在訊息裡 | 64 KiB 以上放共用記憶體（`kMessageBufferShmemThreshold`），配不到才留在訊息裡；不算在 256 MiB 裡 | 整則訊息超過 4 KiB 就放到訊息外（Cocoa 是 Mach 的 out-of-line 記憶體，Unix socket 是共用記憶體） |
| 排著沒送的 | 256 MiB；超過就關掉通道 | 沒有配額：`MojoSetQuota` 回「沒有實作」，`MessageQuotaChecker` 的檔案已經不在（2022-12 移除，依據是 commit 的紀錄） | 沒有上限（`ipc_channel_posix.cc` 的 `output_queue_`、`MessageChannel.cpp` 的 `mPending`） | 沒有上限；超過 128 則或排了 20 秒只記 log，並叫醒被暫停的對方 |
| 因為積壓結束 process | Browser 結束**收的** renderer，記成壞訊息 | 沒找到 | 沒找到 | UI process 收某個 WebContent 的訊息、沒處理的到 50,000 則時，結束**送的**那個 WebContent（只在 Cocoa；`Connection.cpp` 的 `maxPendingIncomingMessagesKillingThreshold`） |
| 壞訊息 | 結束送的 renderer | 驗證或反序列化失敗、`ReportBadMessage` 都結束送的 renderer（`bad_message.cc`） | parent 結束送的 child（`ContentParent::ProcessingError` 的 `KillHard`）；child 收到 parent 的壞訊息時自己當掉 | `MESSAGE_CHECK` 失敗或解碼失敗，結束送的 WebContent |

三家都沒有「一則訊息太大就默默丟掉、回報成功」，也沒有「積壓就結束收的一方」。三家大的內容都自動走共用記憶體，沒有 machopo 這種「超過 64 MiB 一定留在訊息裡、超過 128 MiB 送不出去」的斷層。

### 載入

| 項目 | machopo | Chromium | Firefox | WebKit |
| --- | --- | --- | --- | --- |
| 子資源回應的 body | 不走串流的：Browser 收齊，一則訊息。走串流的：data pipe，512 KiB | data pipe（桌面 64 位元 2 MiB，其他 512 KiB；`loading_params.cc`），滿了就不讀 socket（`URLLoader::ReadMore`）；renderer 收齊 | 128 KiB 一則的訊息（`nsHttp.h` 的 `SendDataInChunks`），1 MiB 的視窗，content 每消化 256 KiB 回報一次（`HttpChannelParent.cpp`、`HttpChannelChild.cpp`）；`Content-Length` 已知且小於視窗、或從 cache 讀時不做流量控制（`NeedFlowControl`）；content 收齊 | 看資源的種類（`WebLoaderStrategy.cpp`）：script、stylesheet、字型、JSON、文字在 Network process 收齊，載完一次送；圖片 500 ms 一批；文件、`fetch()`、XHR 不緩衝，一塊一則訊息；同步的載入收齊放在回答裡。body 沒找到背壓 |
| 收齊的大小上限 | 沒有 | 沒查（renderer 這一側） | 沒查 | 沒找到 |
| request 的 body | 整個放在請求的那一則訊息裡 | 位元組是 `BigBuffer`；blob 和串流的 body 是 data pipe（`DataPipeGetter`、`ChunkedDataPipeGetter`）；`request_conversion.cc` 裡沒有大小的門檻 | 1 MiB 以下放在訊息裡，以上走 `DataPipe`（64 KiB 的共用記憶體 ring；`IPCStreamUtils.cpp` 的 `kTooLargeStream`） | 位元組放在訊息裡，檔案送路徑，blob 送 URL；串流的 body 一塊一則訊息，沒找到上限 |
| blob 的內容 | 留在 renderer，給別人時才登記；`createObjectURL()` 整個送給 Browser | 250 KiB 以下放在訊息裡，以上走共用記憶體（10 MiB 一段）或檔案；記憶體裡合計的上限在 64 位元桌面是 2 GiB（`blob_memory_controller.cc`） | 沒查 | 沒查 |
| 同時的連線 | 沒有上限 | 每個 host 6 條、WebSocket 255 條、每個 pool 256 條（`client_socket_pool_manager.cc`） | 每個 server 6 條、合計 900 條（Android 128）、WebSocket 200 條，超過的 WebSocket 直接失敗（`all.js`） | Cocoa 上每個 host 6 條，交給系統的網路程式庫（`NetworkProcessCocoa.mm`） |
| 同時的載入 | 沒有上限 | 每個 process 沒完成的請求 2,700 個，超過的以 `ERR_INSUFFICIENT_RESOURCES` 失敗（`network_context.h`）；可以延後的請求每個 client 同時 10 個、每個 host 6 個（`resource_scheduler`） | 沒查 | 沒找到 |
| `keepalive` 的請求 | 沒有配額 | 合計 2,048 個、每個最上層的 frame 256 個（`url_loader_factory.h`）；進行中的 body 合計 64 KiB，由 renderer 檢查（`resource_fetcher.h`） | 沒查 | 沒查 |
| 取消 | 走串流的由 renderer 送取消；不走串流的子資源沒送 | renderer 放掉 loader 或 body 的 pipe，network service 就結束那個請求（`URLLoader::OnMojoDisconnect`） | 文件停止載入時取消它的 load group（`nsDocLoader::Stop`），child 送 `Cancel`（`HttpChannelChild::Cancel`） | loader 移除時送 `RemoveLoadIdentifier`，Network process 中止那個載入 |
| WebSocket 收訊息 | Browser 組完整的訊息（最多 64 MiB），切成 256 KiB 的訊息，2 MiB 的額度 | network service 逐 frame 轉給 renderer，內容寫進 data pipe（131,000 bytes），滿了就不讀 socket；Blink 組訊息；上限約 4 GiB | parent 組完整的訊息（上限預設 2 GiB，`network.websocket.max-message-size`），切成 128 KiB 的訊息，content 接起來；這條路上沒找到流量控制 | Network process 拿到完整的訊息（Cocoa 是系統的 `NSURLSessionWebSocketTask`），一則訊息一則 IPC；實質沒有上限，收的方向沒找到流量控制 |

子資源的 body 三家是三種做法：Chromium 串流、由 renderer 收齊；Firefox 串流加視窗，小的跳過；WebKit 對要整個 body 的那幾種在 Network process 收齊。machopo 現在的做法最接近 WebKit，差在兩件事：收在 Browser 的 process 裡（WebKit 的 Network process 是另一個 process，吃光記憶體時 UI 還在），和 WebKit 的訊息沒有大小的斷層。WebSocket 也一樣：machopo 現在的做法是 Firefox 和 WebKit 的做法，逐 frame 轉送只有 Chromium。

### 頁面的狀態

| 項目 | machopo | Chromium | Firefox | WebKit |
| --- | --- | --- | --- | --- |
| session history 的筆數 | 沒有上限 | 50（`kMaxSessionHistoryEntries`） | 50（`browser.sessionhistory.max_entries`） | 100（`WebBackForwardList.cpp`） |
| URL 的長度 | 沒有上限 | 2 MiB（`url::kMaxURLChars`）：送的一方超過就送空的；同一份文件裡的改動 renderer 照做，回報給 browser 時換成 `about:blank#blocked`，browser 留著原本的 URL，不結束 renderer | 1 MiB（`network.standard-url.max-length`），超過的 URL 建不出來 | 沒找到 |
| `history.state` 的大小 | 沒有上限 | 沒找到 | 一筆 16 MiB（`browser.history.maxStateObjectSize`） | 每份最上層的文件合計 64 MiB，超過丟 `QuotaExceededError`（`History.cpp`） |
| `pushState` 的次數 | 沒有上限 | 10 秒 200 次，超過的不做、印一次警告（`navigation_rate_limiter.cc`） | 10 秒 200 次，超過的不做、印警告（`dom.navigation.navigationRateLimit.*`） | 10 秒 100 次，超過丟 `SecurityError` |
| `document.title` | Browser 截到 4,096 字 | renderer 截到 4,096 字；browser 收到更長的當成壞訊息 | 沒查 | WebContent 截到 1,000 字 |
| `window.name` | 沒有上限 | 沒找到（只有內部的 unique name 有 80 字的上限） | 沒找到 | 沒找到 |
| referrer 的長度 | Browser 檢查 64 KiB，超過的當成壞訊息 | 超過 4,096 字就縮成 origin，renderer 和 network service 都做（`security_policy.cc`、`url_request_job.cc`） | 沒查 | 沒查 |
| `localStorage` 的寫入 | 每次 `setItem` 往批次加一筆，不合併；最快 5 秒寫入 | 批次裡每個 key 只留一筆（`storage_area_impl.h` 的 `CommitBatch`）；5 秒，每小時 60 次；配額 10 MiB | content 和 parent 兩層都照 key 合併（`LSWriteOptimizer`），5 秒寫入磁碟；配額 5 MiB | 每次 `setItem` 一則訊息，500 ms 一個 transaction；配額 5 MiB |
| `BroadcastChannel` 的扇出 | 同一個 renderer 的接收者不搬內容；別的 renderer 的每個接收者一份；一則 64 MiB | browser 裡每個連線一份（內容是 `BigBuffer`，各自放一塊共用記憶體：推）；沒找到大小上限 | parent 裡每個接收的 actor 一份；只有同一個 process 讀得到的內容只送編號；沒找到專屬的上限 | Network process 裡**每個連線**一份，同一個 process 裡的多個 channel 由收的一方自己分；沒找到大小上限 |

實測 Chromium 收下了 100 MiB 的 `location.hash`，和上面讀到的相符：renderer 自己照做，browser 那一側不留那個 URL（browser 只多了約 390 MiB，沒有再查是誰的）。

### 沒有追到底的

- Chromium：「沒有其他地方設佇列的配額」只查了 `connector.cc`、`multiplex_router.cc`、`interface_endpoint_client.cc`、`ipc_mojo_bootstrap.cc`；`history.state` 沒有大小上限只查了 `history.cc`、`history_item.cc`、`page_state_serialization.cc` 和 `RenderFrameHostImpl::UpdateState`；「只有壞訊息才結束 renderer」沒辦法證明（還有 `CrashHungProcess` 這一類）；`keepalive` 的請求在 renderer 結束之後怎麼繼續沒有追。WebSocket 的幾項是稍早另外讀的（`services/network/websocket.cc`、`net/websockets/websocket_channel.cc`、Blink 的 `websocket_channel_impl.cc`）。
- Firefox：收的一方有沒有檢查 256 MiB 只讀了 POSIX 的實作；parent 的 channel 暫停之後到 socket 停讀的路沒有追完；文件的導覽有沒有同一套流量控制沒查。
- WebKit：Cocoa 的 out-of-line 記憶體「沒有上限」是沒看到檢查，kernel 自己的限制沒查；body 沒有背壓是讀 `NetworkResourceLoader.cpp`、`NetworkLoad.cpp`、`NetworkDataTask.h` 得出的，系統的網路程式庫裡面有沒有間接的節流看不到；每個 host 6 條是設給系統的私有介面，實際的效果看不到。
- 三家都沒有實際跑來對照的：只有 Chromium 158 跑過上面各節的實測。

## 查過沒問題的

- 超大的回應 header：送出約 4 MiB 時 Browser 就斷線（測）。
- storage 的配額、cookie 的上限、標題的長度、表單 POST 的 64 MiB（測、讀）。
- WebSocket 送的方向、chunk 的大小、關閉原因、子協定的長度（讀）。
- blob 的讀取（同時 64 個）、blob 的預算（讀）。
- IndexedDB 的值、字型的請求（讀）。
- HTTP cache 的記憶體和磁碟上限（讀）。
- Browser 不解碼圖片、沒有 favicon；DevTools 要的回應 body 留在 renderer（讀）。
- 訊息裡的數字不會讓 Browser 照著配置：region 的要求有每條通道 64 MiB 的上限，blob 的範圍、WebSocket 的額度都對過實際的大小（讀）。
- renderer 被殺時 Browser 立刻關掉它的連線（測）。
- 跨 renderer 的 `MessagePort` 平常的情況（測）：40 則 16 MiB 全部送到；收的一方的 main thread 卡 10 秒，之後 40 則都送到；收的一方拿著 port 但一直不開始收，送 640 MiB 時 Browser 不長（約 245 MiB），內容留在送的 renderer。
- renderer 之間其他幾條路（測）：transfer 給跨網站 iframe 的 `ReadableStream`，寫進 40 塊 16 MiB，對方讀的話 640 MiB 全部讀到、不讀的話 Browser 不長（約 150 MiB）；對另一個 process 裡的 shared worker 送 20 則 16 MiB，全部送到；一個分頁寫 `localStorage` 100 次、每次 2 M 字，另一個分頁收到 100 個 `storage` 事件，它的 main thread 卡 10 秒也一樣（Browser 最高 447 MiB，Chromium 272）；對跨網站的 iframe `postMessage` 12 則 16 MiB，對方卡 10 秒，之後 12 則都送到。

## 還沒查的

- macOS 和 Windows：全部只在 Linux 上測。
- 視窗模式：很長的 URL 在網址列排版會不會卡住 Browser。
- Viz 這一側在視窗模式（有 GPU 的 shared image）下的實測：這次都是 headless。
- `inventory.md` 裡每一個只讀了程式的判定。
- 授權的那 40 列裡要攻破 renderer 才碰得到的：都只讀了程式，沒有用假的 renderer 送過。
- cookie 附在 `no-cors` 請求上的規則（`SameSite`、分割）、被攻破的 renderer 對 `127.0.0.1` 上 DevTools 和 WebDriver 的端點發請求時 `net` 這一側的檢查。
- Firefox 和 WebKit 沒有實際跑（只讀了原始碼）。
- 吞吐量和 IO thread 的佔用。
- 很長的 URL 在 Browser 裡被複製到哪些地方；`window.name` 為什麼比 Chromium 多一倍。
- `localStorage` 的批次寫入之後 Browser 的記憶體會不會降（只看了 11 秒）。
- 255 條 WebSocket 同時各拿一則訊息。
- renderer 之間沒有測的：transfer 的 `ArrayBuffer`、`ImageBitmap`、`OffscreenCanvas`（跨 process 時是複製，另有 64 MiB 的檢查）；訊息裡帶著 blob；`window.name` 和 frame 的狀態複製給每個 proxy；對別的 process 的 frame 設很長的 `location`；shared worker 有很多個 client 時。
- 上面標「讀」和「推」的每一項。

## 怎麼測的

- 機器：Linux（Fedora 45）。`target/debug/machopo`，另外有標 release 的用 `target/release/machopo`；預設的多 process。Chromium 是系統的 158。
- `BroadcastChannel`、`MessagePort`、renderer 之間的其他幾條路和 Viz 的幾項在 2026-12-12 的 `5df1f78d` 上測（Viz 的 release build 那一項用的是 `a42af2d3` 編的），其他的在它之前兩個 commit 的 `a42af2d3` 上測；這兩個 commit 沒有動到 `ipc`、`net` 和載入的程式。
- 本機的 HTTP 和 WebSocket 伺服器（Python），瀏覽器用 `--remote-debugging-pipe --headless` 經過 `scripts/bench/common.py` 的 `CdpPipe` 驅動；每秒讀一次 Browser 和它的子 process 的 `VmRSS`、fd 數。全程掛著 CDP。
- 全程在記憶體上限 8 GiB 的 cgroup 裡跑（`systemd-run --user --scope -p MemoryMax=8G`）。
- 測試的腳本沒有放進 repo。

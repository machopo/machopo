# RFC 0231：renderer 之間的訊息

- 開始日期：2026-12-17
- 狀態：✅ 已完成：2026-12-18（驗收和做過的檢查在 [`progress.md`](progress.md)）
- 路線圖：[RFC 0203](../0203-process-boundary-roadmap/README.md) 的 B4（規則 1「一則訊息有上限」、規則 6「每個接收端有預算」）。
- 細節：[`details.md`](details.md)（現況逐條、K2 的結果、三家的做法和讀了哪些檔案）

## 摘要

renderer 之間經過 Browser 的訊息有三條路：跨 process 的 window `postMessage`、`MessagePort`、`BroadcastChannel`。它們的大內容先放進 region 或 lane（Browser 建的共用記憶體，一則放一格，每條通道每個方向合計 64 MiB）；放不進時整則放進訊息。放進訊息的大內容會碰到一則 128 MiB 和佇列 256 MiB 的上限，正常的頁面就會：

- 讓收的或送的 renderer 被結束；
- 送不到，也沒有事件；
- 讓 Browser 多出內容的好幾倍記憶體。

做法：放不進 region 和 lane 的大內容不再放進訊息，改帶 B2 的把手（`ipc::getter`）：Browser 用 data pipe 的 ring 從送的 renderer 拉、交給收的 renderer；放得進的路不變。`BroadcastChannel` 給別的 renderer 時每個 renderer 一份，由收的 renderer 自己分（WebKit 的做法）。

## 動機

K2 在 Linux 上有 7 個情境沒過（`details.md` 的「K2 的情境」）：

- **收的分頁被結束**：別的分頁有 6 個同名的 `BroadcastChannel`，一則 60 MiB 的訊息 Browser 給那個 renderer 6 份，超過佇列的 256 MiB（`broadcast-to-another-tab`）。
- **送的分頁自己結束**：同時對跨網站的 frame `postMessage` 6 則 60 MiB。region 一次只放得下一則，其餘放進訊息，送的一方的佇列滿了（`post-messages-at-once`）。
- **送不到，也沒有事件**：200 MiB 的 `postMessage` 或 port 訊息超過一則訊息的上限，送的一方只記一行 log（`post-message-over-a-message`、`port-message-over-a-message`）。
- **Browser 多出內容的 5 倍**：超過 64 MiB 的 port 訊息放不進 lane 和 region，整則經過 Browser（`port-message-through-the-browser`）。
- **port 的訊息不見**：port 送到別的 process 之前排了超過 64 MiB，pipe 被關掉（`port-messages-queued`、`port-messages-past-the-limit`）。

macOS 上前兩個常常剛好不會發生（Mach IPC 讀得快），但 Browser 多出三百多 MiB。三家都沒有因為內容大或排得多結束 renderer（`details.md` 的「三家的做法」）。

起因有兩個：

- region 和 lane 放不進時的退路是整則放進訊息，佇列和一則訊息的上限是為了擋住不讀的 renderer 設的，正常的大訊息也撞上去。
- `BroadcastChannel` 對別的 renderer 的每個接收者各給一份完整的內容。

已經沒問題、不在這份裡改的：

- 收的一方忙的時候：訊息在它的 renderer 裡等，不在 Browser（`post-messages-to-a-busy-frame` 等通過）；
- 同一個 renderer 裡的 `BroadcastChannel`；
- 64 KiB 以下的訊息。

### 目標

1. 上面 7 個情境在 Linux 上通過，macOS 上 Browser 不再多出三百多 MiB。
2. 大內容不放在訊息裡。Browser 為這三條路拿著的記憶體只有 region、lane 和 data pipe 的 ring，有上限，不隨內容的大小和則數長。
3. 一則 1 GiB 以內的訊息送得到（第 4 條）；送不到的，收的一方有 `messageerror`，不再只有 log。
4. 大內容不在收的一方的通道的佇列裡，一個收得慢的 renderer 不影響別的接收者和送的一方；很多則小訊息先量（第 8 條），撞到 RFC 0220 給 B4 的 96 MiB 的，在這份裡加額度。
5. 放得進 region 和 lane 時的路不變慢（`bench.py ipc` 的 `post-message`，用 `--against` 和第 0 步的 commit 比）。
6. `protocol` 裡這幾則訊息的 `legacy_unbounded` 清掉。
7. `storage` 事件和 `window.name` 用大的值、連續改名量過（第 6 條）；會讓 renderer 被結束或 Browser 的記憶體跟著長的，在這份裡修。

做完時（`progress.md`）：目標 1 的 Linux 那一半和目標 3 到 7 做到，macOS 沒有量（`[expected.mac]` 跟著拿掉了）。目標 2 做到大內容的部分：64 KiB 以下的照舊在訊息裡，則數沒有上限，量過沒有撞到給 B4 的 96 MiB，所以照第 8 條不加額度（第 15 條；`docs/limitations.md` 寫明收的一方沒有上限）。

### 不在範圍內

- **renderer 自己的記憶體**：還沒被拉的內容留在送的 renderer，收到的內容在收的 renderer 裡；路線圖寫明 renderer 自己的記憶體用量不在這一系列裡。
- **port 不經過 Browser、renderer 之間直接連**（Chromium 的做法）：是 port router 的架構，比這份大得多。
- **用過的 region 和 lane 留到 renderer 結束**（`docs/limitations.md` 的「隔離」裡那一條）：是它們的回收，另一件事。
- **`--single-process`**：thread 之間不序列化，不受這些上限影響。
- **`SharedArrayBuffer`、`WebAssembly.Module` 到別的 agent cluster** 照舊是 `messageerror`。

### 預計解決的 `docs/limitations.md` 條目

- 「隔離」的「正常的頁面會讓 renderer 被 Browser 結束的情況」：(1) `BroadcastChannel`、(2) 連續的大 `postMessage` 兩項拿掉。
- 「網路」的「放不進一則訊息（128 MiB）的內容」：`postMessage` 和 `MessagePort` 的部分拿掉或照第 4 條改寫。
- `MessageChannel` 和 `MessagePort` 那一條：「一則超過 64 MiB 的……Browser 的記憶體多約內容的 5 倍」、「port 在路上……超過上限時那條 pipe 被溫和關掉」改寫。
- `BroadcastChannel` 那一條：「跨行程單則訊息……上限 64 MiB」照第 4 條改寫。
- `postMessage` 那一條的 resizable `ArrayBuffer` 的 `maxByteLength` 合計 64 MiB（「對齊 port 佇列與共用記憶體上限」）：照第 4 條重看。

## 設計概要

做完之後，從頁面看得到的：

- 對跨網站的 iframe 一次 `postMessage` 6 則 60 MiB：6 則照順序都到，兩個分頁都不會被結束。第一則走 region；之後的內容留在送的 renderer，收的 renderer 一則一則經 Browser 拉過去。
- 別的分頁有 6 個同名的 `BroadcastChannel`：一則 60 MiB，Browser 給那個 renderer 一份，6 個 channel 各自收到。
- 經 port 送 200 MiB：送得到。Browser 只拿著兩邊的 ring，記憶體不跟著內容長。
- port 送到別的 process 之前排了 40 則 16 MiB：40 則都到。
- 一則超過 1 GiB：收的一方是 `messageerror`（第 4 條）。
- 送完就關掉分頁：照樣收到；送的 renderer 當掉時，還沒拉完的是 `messageerror`（第 3 條）。

放得進 region 和 lane 時（一般的大小、不是一次很多則），每一則走的路和現在一樣。

## 詳細設計

### 1. 放不進 region 和 lane 的大內容走 data pipe 的 ring（第 1 條）

現在的 `RelayBuffer`（這三條路的內容）放進送的一方的 region、兩個 renderer 之間的 lane，或由 Browser 複製進它給收的一方的 region，都是一則一格。放不進時，退路從「整則放進訊息」改成：

- **送的一方**：`RelayBuffer` 超過 64 KiB、lane 和給 Browser 的 region 都放不進（沒有空的一格，或比一池還長）時，編碼成 B2 的把手。位元組留在送的 renderer，訊息裡只有把手的編號和長度。
- **Browser**：轉送時：
  - 內容是把手：給收的一方的訊息照送，內容的位置只寫「之後才到，編號 n」；把手排進那一對（送的 renderer、收的 renderer）的拉取（第 10 條）。輪到時對把手呼叫 `read`，把得到的 `Consumer` 放進另一則帶編號 n 的訊息；`ipc` 替它開一條給收的一方的 pipe，`endpoint` 從拉取用的 ring 讀出來、寫進給收的一方的 ring（Browser 這一側的 `Consumer` 放進訊息本來就是這樣送的）。拉不了的（送的一方走了、目的地沒了），那則訊息帶「失敗」。每個編號一定回一則（第 9 條）。
  - 內容在送的一方的 region 裡、Browser 給收的一方的 region 放不進：從那塊 region 餵給收的一方的 ring。送的一方的那一格拿到讀完為止；這段期間它之後放不進的走把手，不用等。
  - Browser 只拿著 ring 和送的一方的 region，不收齊內容。
- **收的一方**：IO thread 等到每個編號的那則訊息、把 pipe 讀完、組成整個內容之後，才把訊息交給 main thread，main thread 看到的和現在一樣；帶「失敗」的是 `messageerror`。同一個目的地（一個 port、一個 window、一個 renderer 的 `BroadcastChannel`）之後的訊息排在它後面，順序不變。編號和等著的訊息在通道結束時一起丟掉。
- **一個收得慢的不拖住別人**：每個收件的 renderer 同時從同一個送的 renderer 拉的最多 2 個，ring 512 KiB；超過的把手在 Browser 裡排著（排著的只有把手），前一個拉完才開始下一個（第 10 條）。這樣 Browser 從送的一方拉的額度（每條通道的拉取用的 ring 合計 64 MiB，一次拉取最多 512 KiB）一個不讀的接收者最多佔 1 MiB；額度被別的接收者用完時也是排著等。
- 把手在收的一方讀完、訊息被丟掉、或通道結束時放掉，送的 renderer 跟著放掉位元組（B2 的 `GetterReleased`）。
- **送的 renderer 被要求結束時**（`RendererMsg::Shutdown`、卸載），等它的把手都放掉再結束；期限照現在的 5 秒，卸載的 500 ms 在還有把手時延長到 5 秒（第 3 條）。

這三個部分都是現有的：

- 把手和 Browser 拉的 ring 是 B2 做的（`ipc` 的 `Getter.tla`，拉的段落有 Verus 的證明）；
- Browser 交給 renderer 的 data pipe 是 B1 做的（`ipc` 的 `Pipe.tla`，額度有 Verus 的證明）；
- renderer 的 IO thread 收齊 body 也是 B1 做的。

新的是把它們接起來：一個 renderer 的把手經過 Browser 變成給另一個 renderer 的 pipe。

### 2. `BroadcastChannel` 給別的 renderer 每個 renderer 一份

- 內容改成 `RelayBuffer`，Browser 不再解出來、為每個接收者重編。
- Browser 對每個有接收者的 renderer 送一則，帶那個 renderer 的接收的 channel 的清單。收的 renderer 照建立的順序分給它們，每個 channel 各自反序列化（WebKit 的 `postMessageLocally`；同一個 renderer 的接收者現在已經是這樣分的）。

### 3. port 在路上時排著的訊息

大內容是把手之後，Browser 排著的只有訊息本身。每個 port 64 MiB 和每個 renderer 256 MiB 的上限改成只算 Browser 自己拿著的位元組（放在訊息裡的、解出來的 blob），加上訊息本身在記憶體裡的大小；在 region 裡的和帶把手的不算（第 5、14 條），正常的頁面不再碰到。port 排著的是空的時單獨一則照收。送的 renderer 本地預排的用同一個函式（`protocol` 的 `queued_len`、`port_queue_takes`）。

### 4. 上限

一則訊息的大內容合計上限（第 4 條）由送的一方檢查：超過的照現在 `BroadcastChannel` 的做法，送到收的一方變成 `messageerror`。Browser 也檢查，超過的是壞訊息（被攻破的 renderer 才送得出來）。

放在訊息裡的部分另有上限（第 12 條）：位元組合計 64 MiB、物件合計 65,536 個，檢查和超過時的做法同上。有了它們，這幾則訊息的最壞長度算得出來，`legacy_unbounded` 清掉。port 交回 Browser 時排著的訊息一則一個（`PortReleaseMessage`），照貼來的算上限。

`BroadcastChannel` 的訊息是 `CloneableMessage`，嵌在 port 和 window 的 `TransferableMessage` 裡（第 13 條）：上限寫在它上面，三條路共用。

### 5. `window.name`

第 0 步量到改名會讓 Browser 的記憶體跟著長：名字排在 IO thread 交給 UI thread 的佇列裡。Browser 的 IO thread 每個 frame 只留最新的名字給 UI thread（第 11 條）。

### 6. 轉送 window 的 `postMessage` 之後不更新 Browser 的介面

第 3 步重量時，很多則小的 `postMessage` 會讓 Browser 的記憶體超過情境的上限：訊息排在 IO thread 交給 UI thread 的佇列裡，UI thread 每轉送一則就把介面更新一次，跟不上。shell 轉送之後不更新介面，除非轉送時因為壞訊息結束了分頁的 renderer（第 15 條）。

### 測試

- **K2**：上面 7 個情境改預期、在 Linux 上通過（macOS 沒有量）。
- **`browser` 的單元測試**：
  - 把手轉成 pipe；
  - region 不夠時改走 pipe；
  - 收得慢的接收者不影響同一個送的一方的別的接收者；
  - 把手在丟掉、通道結束、送的一方走了時放掉；
  - `BroadcastChannel` 每個 renderer 一則；
  - port 在路上時排著把手。
- **`shell` 的整合測試**（從頁面看）：
  - 6 則 60 MiB 照順序到；
  - 超過 1 GiB 是 `messageerror`；
  - 送完就關掉分頁照樣收到，送的 renderer 被結束時是 `messageerror`；
  - 別的分頁 6 個 channel 各收到一份；
  - 轉送 window 的 `postMessage` 不更新介面。
- **`ipc`**：送的一方的 codec 放不進 region 和 lane 時改帶把手；照 `ipc` 的規則在本機跑它的 fuzz、Miri、模型和 Verus。
- **模型**（第 7 條）：扇出的模型（一個接收端不讀時，別的接收端和送的一方照常）和延伸的 `Ports.tla`（port 在路上時的訊息不漏、不重複、照順序）。
- **WPT**：`webmessaging/`、`html/webappapis/` 的 `postMessage`、`workers/`。
- **效能**：`bench.py ipc` 的 `post-message`，用 `--against` 和第 0 步的 commit 比。
- 每一段的新行為跑 mutation test。

### 分階段

0. **量**：
   - K2 的這幾個情境，在 Linux 上；`bench.py ipc` 的 `post-message`（32 MiB，一次一則；原本以為一定走 region，第 1 步量的時候發現加上開頭要 64 MiB 的級距、從來放不進，走的是退路，見 `progress.md` 的「做過的檢查」）在第 1 步做完時用 `--against` 和第 0 步的 commit 一起 build、輪流跑，不另外量；
   - `storage` 事件和 `window.name` 的兩個情境（第 6 條）；
   - 很多則小訊息的兩個情境（第 8 條）。
1. **把手的退路**：送的一方、Browser、收的一方，先做 window `postMessage` 和 port；每個接收端同時拉的上限；一則的上限（第 4 條）；送的 renderer 被要求結束時等把手（第 3 條）；扇出的模型（第 7 條）。做完時讓 `bench.py ipc` 的 `post-message` 強制走 ring 量一次（第 1 條）。
2. **`BroadcastChannel` 和 port 在路上**：`BroadcastChannel` 改 `RelayBuffer`、每個 renderer 一份（第 2 條）；port 在路上的上限（第 5 條）；延伸 `Ports.tla`（第 7 條）；放在訊息裡的部分的上限、清掉 `legacy_unbounded`（第 12 條）；第 0 步只有 `window.name` 沒過，在這一步修（第 6、11 條）。
3. **量和收尾**：重量時 `post-many-small-messages` 會失敗，改成轉送之後不更新介面（第 15 條）。

## 缺點

- **大內容多一條路**：region、lane 之外多了 data pipe 的 ring。放得進 region 和 lane 時不走它，所以平常測不到，要靠 K2 和專門的測試。
- **送的 renderer 當掉或被結束，還沒拉的內容就沒了**：被要求結束時會等（第 3 條），當掉的沒辦法；Chromium 和 Firefox 的內容在共用記憶體或 parent 裡，送的 process 當掉也還在。
- **renderer 結束的時機多一個條件**：還有人要拉的把手時，卸載之後最多多留 4.5 秒。
- **送的 renderer 多拿著還沒被拉的內容**：Chromium 把它們放在共用記憶體裡；這裡算在送的 renderer 自己的記憶體裡。
- **走退路的那一則多一趟來回**（收的一方 → Browser → 送的一方）：只在 region 和 lane 放不進時。

## 理由和其他做法

每一條選了什麼、不選什麼和理由在「已決定的事項」。三家完整的做法在 `details.md`。

不做會怎樣：上面的頁面照舊會讓分頁被結束、訊息不見；`BroadcastChannel` 是 RFC 0203 的盤點裡最早查到的例子，路線圖第二層只剩這一份。

## 先例

| | Chromium | Firefox | WebKit | machopo 現在 | 這份 |
| --- | --- | --- | --- | --- | --- |
| `BroadcastChannel` 給別的 process | 每個接收的物件一份，各自一塊共用記憶體（推） | 每個接收的 actor 一份 | 每個 process 一份，收的 process 自己分 | 每個接收的 channel 一份完整的內容 | 每個 renderer 一份（照 WebKit） |
| 大內容 | `BigBuffer`：超過 64 KiB 每則新的共用記憶體 | parent 收著、轉送 | IPC 把大的放在訊息外面 | region 和 lane（一則一格，合計 64 MiB），放不進時放進訊息 | region 和 lane，放不進時帶把手、經 Browser 用 data pipe 的 ring 拉 |
| port 在路上排著 | 留在 mojo pipe 裡，沒有上限 | parent 排著，沒有上限 | 排著，沒有上限 | Browser 排著，64 MiB 時關 pipe | Browser 排著（大內容只有把手） |
| 一則的上限 | 沒找到 | IPC 256 MiB | 沒找到 | 128 MiB（`postMessage`、port）、64 MiB（`BroadcastChannel`） | 1 GiB（第 4 條） |
| 接收端來不及收 | 一直排 | 一直排 | Unix 上送的一方等；Cocoa 上排到 50,000 則時結束對方 | 256 MiB 時結束 renderer | 大內容在送的一方，Browser 排的只有把手 |

## 已決定的事項

2026-12-18 逐條確認（三家的做法在 `details.md`）：

1. **region 和 lane 放不進的大內容退到 data pipe 的 ring（1A）**：
   - 放得進 region 和 lane 的照舊走它們。
   - 放不進的（一則超過 64 MiB，或同時在路上的合計超過一池），送的一方帶把手、內容留在它那裡；Browser 用拉取用的 ring 拉，寫進給收的一方的 ring；收的一方的 IO thread 收齊再交給 main。不再整則放進訊息。
   - 用到的把手、兩種 ring 和收齊都是現成的。
   - 現在的 lane 解決不了：它和 region 一樣是一則一格，同時放得下的只是還沒被讀的訊息的合計。
   - 第 1 步做完時，讓 `bench.py ipc` 的 `post-message` 強制走 ring 量一次，看退路上 Browser 的複製花多少。

   不選的：
   - **大內容一律走 ring（A′）**：訊息要整則到了才能派事件，串流只多一趟來回，還讓每則大訊息在送的一方走了時都收不到；三家都沒有用 data pipe 送訊息。
   - **每則一塊新的 region（B，Chromium 的 `BigBuffer`）**：送的一方走了也送得到，但 `ipc` 的核心要一種一個寫、幾個讀、跨通道的 region；renderer 不能自己建，每則要多一趟向 Browser 要；記憶體還是要預算。
   - **ring 用 lane 那種（D）**：Browser 不碰內容，但要一種兩端都不可信的新 pipe 和整套模型與證明，只在退路上少兩次複製。記在「之後的可能」，看量到的數字再決定。
   - **在送的一方等、一則上限 64 MiB（E）**：64 MiB 以上送不到（Chrome 送得到）；收得慢的接收者會拖住送的一方。
   - **加大上限（C）**：只是把撞牆的地方往後移。

2. **`BroadcastChannel` 給別的 renderer 每個 renderer 一份（2A）**：
   - Browser 對每個有接收者的 renderer 送一則，帶那個 renderer 裡接收的 channel 清單（最多 4,096 個，`MAX_CHANNELS_PER_RENDERER`）。
   - 收的 renderer 照建立的順序分給它們，各自反序列化，派事件時各自檢查有沒有關掉（同一個 renderer 送出的訊息現在就是這樣分的）。
   - 這是 WebKit 的做法（`postMessageLocally`）。

   不選每個 channel 一份（B，Chromium、Firefox、現在）：同一份內容在 Browser 和兩個 renderer 之間搬 N 次，第 1 條的退路也要向送的一方拉 N 次。

3. **送的 renderer 被要求結束時，等它還有人要拉的把手都放掉再結束（3B）**：
   - 關分頁（`RendererMsg::Shutdown`）照現在的 5 秒（`CHILD_EXIT_WAIT`），到了就 kill；卸載的 500 ms（`UNLOAD_TIMEOUT`）在還有把手時延長到同樣的 5 秒。
   - 當掉、被結束的，還沒拉完的那幾則，收的一方是 `messageerror`。
   - 起因：現在這些內容在訊息裡，送出去就送得到，三家也都送得到；不處理的話，「popup 送一則 100 MiB 再關掉」會變成送不到。把手的位元組在 process 的 `ipc` 這一層，文件離開、process 還在時不受影響。

   不選的：
   - **收的一方 `messageerror`（A）**：比現在退步，和三家都不同。
   - **先拉進 blob storage 再讓它結束（C）**：一樣要等拉完；Browser 多一份，算在 blob 的預算裡；給收的一方的 pipe 要能中途換來源。多的只是不靠收的一方讀得多快。

4. **三條一樣，一則的大內容合計 1 GiB（4A）**：
   - `postMessage`、port、`BroadcastChannel` 一則訊息的大內容合計 1 GiB，跨 process 的 resizable `ArrayBuffer` 的 `maxByteLength` 合計也是。
   - 超過的，收的一方 `messageerror`（照現在 `BroadcastChannel` 和 `maxByteLength` 的做法）；`postMessage` 和 port 不再只記 log。Browser 也檢查，超過的是壞訊息。
   - 和 renderer 收一個 body 的上限（`BODY_LIMIT`）一樣，理由也一樣：比 V8 最長的字串大，頁面在它以下看到的和 Chromium 一樣；是固定的數字，不靠配置失敗（Linux 的 overcommit 讓配置失敗變成 process 被 kill）。

   不選的：
   - **沒有上限（B，Chromium）**：一則訊息就能讓收的 renderer 被 kill，而不是一個事件。
   - **維持 64 MiB 和 128 MiB（C）、256 MiB（D，Firefox 的一則 IPC 訊息）**：比 1 GiB 小，說不出更好的理由；(C) 讓 Chrome 送得到的 100 MiB 送不到。

5. **port 在路上時照舊每個 port 64 MiB、每個送的 renderer 256 MiB，只算 Browser 自己拿著的位元組（5A）**：
   - 算訊息本身和放在訊息裡的內容；在 region 裡的（已經算在送的一方那一池裡）和帶把手的不算。現在算的是 `TransferableMessage::size()`，內容的全長。
   - 送的 renderer 本地預排的上限照同樣的算法。
   - 超過時照舊溫和關掉那條 pipe。

   不選的：
   - **拿掉上限（B，三家都沒有）**：被攻破的 renderer 可以用很多小訊息讓 Browser 的記憶體一直長。
   - **不改（C）**：內容的全長都算進去，K2 的兩個情境照舊沒過。

6. **`storage` 事件和 `window.name` 先量（6A）**：第 0 步加兩個情境：
   - 別的分頁開著同一個 area，在一個 task 裡用約 5 M 個字元的值連續寫 100 次（一則 `StorageAreaChanged` 帶舊的值和新的值，約 10 MB；字串照 UTF-8 放在訊息裡、不進 region。原本寫「約 20 MiB、region 一池只放得下兩則」，第 0 步讀程式時更正）；
   - 跨網站的 iframe 在一個 task 裡把 64 KiB 的名字改 10,000 次，每次不同。

   都通過就不改；沒過的，在這份 RFC 裡加一段，那時再列做法。

   不選的：
   - **現在就給每個接收端預算（B）**：超過時頁面少收到 `storage` 事件，和規格、三家都不同；還沒量就先加機制。
   - **不在範圍內（C）**：真的會讓 renderer 被結束時，違反路線圖第二層的準則。

7. **延伸 `Ports.tla`，再加一個扇出的模型（7A）**：兩個都放在 `protocol` 的 `tla` 目錄、用它的 `check.py`，照現有的規則把每一部分拿掉、確認 TLC 找得到反例。
   - `Ports.tla` 加上訊息帶著的內容的種類（在訊息裡、region、把手）：port 在路上時排著，到了照送的順序交出，關掉或送不出去時把手只放一次。
   - 扇出的模型：一個送的 renderer、幾個收的 renderer（其中一個可以一直不讀）、Browser 的拉取額度和每個接收端同時拉的上限、送的 renderer 被要求結束（第 3 條）。檢查：額度不超過；會讀的接收端最後都照順序收到；把手只放一次，而且在每次拉完之後；送的一方送的動作不等；拉到一半結束的是 `messageerror`、不卡住。
   - 路線圖要 B4 驗證的兩件事（扇出時一個接收端來不及收不影響別人、port 在路上的訊息不漏不重複）各在一個模型裡。收齊（`Bodies.tla`）和單一個把手（`ipc` 的 `Getter.tla`、`Pipe.tla`）已經有模型，新的是它們接起來的那一層。

   不選的：
   - **只延伸 `Ports.tla`、扇出靠測試（B）**：「一個不讀的接收者用完送的一方的額度」正是測試排不完的交錯。
   - **只靠測試（C）**：同上，port 那一層也是。

8. **很多則小訊息先量（8A）**：第 1 到 7 條讓大內容不進通道的佇列，但每則 64 KiB 以下的照舊在訊息裡，則數沒有上限；收的 renderer 的 IO thread 讀得比送的一方產生的慢時，佇列照樣會長。
   - 第 0 步加情境：一個 task 裡 10,000 則 60 KiB 的 `postMessage` 給跨網站的 iframe，和同樣的量經 `BroadcastChannel` 給別的分頁。
   - 都通過就不加機制，在 `docs/limitations.md` 寫明小訊息沒有每個接收端的預算：路線圖給 B4 的 96 MiB（RFC 0220 的 5A）和第 19 條的「須確保」沒有做到。
   - 沒過的，在這份 RFC 裡加額度，那時用量到的情況選額度的單位。

   不選的：
   - **現在就加額度（B）**：Browser 算每個收的 renderer 排著的、超過時留在送的 renderer。要一整套額度的機制和一個模型；以送的一方為單位時一個收得慢的接收者拖住送的一方給別人的訊息，以目的地為單位時 `BroadcastChannel` 一個收得慢的分頁拖住別的分頁；三家都沒有；還沒量就先加。
   - **不在範圍內（C）**：和路線圖給 B4 的配額不一致。

9. **收的一方同時拉的到了上限時，訊息照送、內容之後再到（9C）**（2026-12-18，第 1 步開始時確認）：
   - 給收的一方的訊息照送，大內容的位置只寫「之後才到，編號 n」；Browser 開始拉的時候才另外送一則帶編號 n 和 pipe 的訊息，拉不了的帶「失敗」。
   - 收的一方的 IO thread 等到那則訊息、讀完 pipe 才交出；它和同一個目的地之後的訊息留在收的一方。
   - Browser 每個編號一定回一則；扇出的模型（第 7 條）檢查這一點：漏回的話那個目的地會一直卡住。
   - 收的一方的 ring 只給正在拉的內容用；Browser 只拿著把手；輪到時把 `getter.read()` 的 `Consumer` 直接放進訊息，用 `ipc` 現有的餵法，`ipc` 的 pipe 協定不改。代價是每個走把手的內容多一則小訊息，收的一方多一張編號的表。
   - 拉的時候才開 pipe，和上傳的 body 一樣。

   不選的：
   - **訊息照送、pipe 先開、晚一點才餵（A）**：送的時候還沒開始拉、手上沒有 `Consumer`，Browser 要自己建一條 data pipe、輪到時另起工作把拉來的搬進去；等著的訊息佔著收的一方的 ring（每條通道合計 256 MiB，和它的 fetch 的 body 共用），一個頁面送很多則大訊息給別的網站的 iframe，可以讓那個 iframe 的 fetch 失敗。
   - **訊息和它之後給同一個目的地的都排在 Browser（B）**：小訊息排在 Browser，又是第 0 步 `window.name` 那種情況，要再加上限和超過時的處理。
   - 三家都不拉，送的時候就把內容放進共用記憶體或訊息，也沒有接收端的上限（`details.md`）：沒有直接的先例。

10. **每一對送的、收的 renderer 同時拉 2 個，ring 512 KiB，額度用完時排著等（10A）**（2026-12-18，第 1 步開始時確認）：
    - 一個不讀的接收者最多佔送的一方拉取額度（每條通道 64 MiB）的 1 MiB。
    - 送的一方的額度被別的接收者用完時（`ReadError::Refused`），把手照樣排著，等那個送的一方有一個拉完再試；不變成 `messageerror`，送不送得到不看時機。

    不選的：
    - **每對 1 個（B）**：最簡單，但給同一個 renderer 另一個 port 的訊息會被前面一則大的擋住。
    - **每個收的 renderer 不分送的一方合計 4 個（C）**：一個送很多的頁面佔掉別的送的一方給同一個 renderer 的份。
    - Chromium 對訊息沒有這種上限。

11. **`window.name`：Browser 的 IO thread 每個 frame 只留最新的名字給 UI thread（11A）**（2026-12-18，第 2 步開始時確認）：
    - 第 0 步的 `frame-renames-itself` 加暫時的輸出量到：名字排在 IO thread 交給 UI thread 的佇列（最多約 4,000 則、約 240 MiB），Browser 給 page 的 renderer 的佇列沒超過 16 MiB。UI thread 處理一則 26 µs，renderer 約 17 µs 改一次；名字要給幾個 proxy，UI thread 的工作就乘上幾倍，所以弄快不是上限。
    - IO thread 收到 `DidChangeName` 時把名字放進那個 renderer 的「等著的名字」表（以 frame 的 token 為 key），表裡原本沒有那個 frame 時才交給 UI thread 一則「名字改了」；UI thread 處理它時拿走表裡最新的那個。每個 frame 最多一個名字在等。
    - 只有這一則多一次鎖和查表，別的訊息照舊；UI thread 只拿走名字時碰那個鎖。
    - 中間的名字別的 process 本來就看不到（跨源讀不到 `window.name`，名字只拿來找 frame，各 process 看到的本來就是非同步的），Browser 只是比較早拿到 renderer 最後設的名字。同一個 renderer 送來的訊息裡沒有會改名字的（清名字只在換 browsing instance 時，那是新的 renderer、新的 token），所以不會蓋掉之後的重設。
    - 三家都每改一次送一則、沒有合併（Chromium 的 `LocalFrame::DidChangeName` 和 `BrowsingContextState::SetFrameName`，Firefox 的 `BrowsingContext` 的 transaction，WebKit 的 `FrameNameChanged` 和 `setFrameNameAndNotifyOtherProcesses`，都讀了）；Chrome 在這個情境長 36 MiB 只是 UI thread 跟得上。

    不選的：
    - **renderer 一個 task 只送最後的名字（B）**：頁面每個 task 改一次就又一樣，被攻破的 renderer 也不受限，不是上限。
    - **IO 轉 UI 的佇列每個 renderer 給預算、超過時先不讀它（C）**：所有訊息都有上限，但改名的 renderer 自己送的佇列滿 256 MiB 時自己結束；三家都沒有；改動大，還要模型。
    - **不修（D）**：違反第 6 條。

12. **放在訊息裡的部分：位元組合計 64 MiB、物件合計 65,536 個（12A）**（2026-12-18，第 2 步開始時確認）：
    - 位元組：序列化的值、64 KiB 以下的 buffer（第 1 步之後只有它們留在訊息裡）、blob 的型別、檔名和帶著的內容，合計 64 MiB。物件：ArrayBuffer、ImageBitmap、OffscreenCanvas、port 合計 65,536 個，blob 照舊 4,096 個。`BroadcastChannel` 的內容同一套；window 訊息的 origin 用現有的 URL 上限（2 MiB），比它長的 origin 沒有 document 是，renderer 直接丟掉那則、關掉它帶的 port，和送到 origin 不合的 window 一樣。
    - blob 的內容也算（2026-12-18 第 2 步做這個上限時改，原本只算型別和檔名）：Browser 收到的 blob 內容分不出原本放在訊息裡還是 region 裡，不算的話一則的上界超過 128 MiB。
    - 兩邊量的是同一件事：renderer 送之前算它會放在訊息裡的（64 KiB 以下的 buffer 和 blob），Browser 收到時算它自己拿著的（隨訊息來的，`held_len`）。要兩邊一致，ipc 改了一處：會給 getter 的一端（renderer）getter 的號碼用完時，64 KiB 以上的 bytes 不再改寫進訊息，整則拒絕送；renderer 被拒絕時改送降級的那則（port 照帶、收的一方 `messageerror`）。號碼是 `u32`，實際上用不完。
    - 超過的照第 4 條：送的一方檢查，收的一方 `messageerror`（port 太多的，port 不送、關掉）；Browser 當壞訊息，檢查在處理 blob 之前。
    - `MaxWireLen` 手寫、經審查（合計加上個數乘每個的固定大小），登記在 `sanity.py` 的清單、寫最壞情況的測試；`PortReleaseDone` 拆成每則一個 `PortReleaseMessage`、最後一個 `PortReleaseDone`。Browser 把交回的先放在旁邊，到 `PortReleaseDone` 才排在之後來的前面；交回的照貼來的算 port 和送的 renderer 在路上的上限，超過時關掉兩端（原本整批一起交回，沒有算）。
    - 64 MiB 和每個 port 在路上的上限（第 5 條）一樣：放得進一則的訊息一定排得進；這個合計就是第 5 條要算的「Browser 拿著的位元組」。
    - 起因：每個 buffer 有上限，但個數沒有，很多個小的加起來超過一則 128 MiB 時 ipc 拒絕送，renderer 不看送的結果，整則安靜地不見（讀程式推的）。
    - 頁面看得到的：64 KiB 以下的 buffer 合計超過 64 MiB 的一則（例如 1,000 多個將近 64 KiB 的）變成 `messageerror`；現在 64 到 128 MiB 的送得到，128 MiB 以上的不見。Chrome 都送得到。
    - 三家：Chromium 沒有每則的個數上限，舊的 mojo channel 每則的 handle 數用 `uint16` 記；Firefox 一則 IPC 最大 256 MiB、最多 32,767 個 descriptor（讀了）；WebKit 沒讀。

    不選的：
    - **超過合計時剩下的小 buffer 改走 region、再不夠就拉（B）**：頁面看不到差別，但 1 KiB 的也佔 region 一格 64 KiB，很多個時一個一個拉（每對同時 2 個）很慢，codec 要加每則的狀態。
    - **每個欄位各自設個數上限（C，`BoundedVec`）**：每個 buffer 照 64 KiB 算，128 MiB 裡只放得下約 2,000 個，分給各欄位後正常的頁面比較容易碰到。
    - **只清 `BroadcastChannel`（D）**：違反目標 6，送不出去的照舊安靜地不見。

13. **`BroadcastChannel` 的訊息是 `CloneableMessage`，嵌在 `TransferableMessage` 裡（13C）**（2026-12-18，第 2 步改 `BroadcastChannel` 時確認）：
    - `CloneableMessage`：序列化的值、blob、`ImageBitmap` 的整張表（轉移的和複製的，順序和序列化裡的索引不變）、鎖在 agent cluster。`TransferableMessage` 是它加上轉移的 `ArrayBuffer`、`OffscreenCanvas`、port。`BroadcastChannel` 只帶 `CloneableMessage`。
    - 型別本身就放不下 `BroadcastChannel` 沒有的東西，Browser 的 `BroadcastChannelService` 不用知道 port；第 12 條的上限、手寫的 `MaxWireLen` 寫在 `CloneableMessage` 上，`TransferableMessage` 只加上它多的那些，renderer 扣住內容晚到的訊息時兩種都收。
    - 照 Chromium 的分層（`CloneableMessage` 嵌在 `TransferableMessage` 裡，`BroadcastChannel` 的 `OnMessage` 只帶前者）。不同的是 `ImageBitmap`：Chromium 轉移的在 `TransferableMessage`、複製的寫在序列化裡；這裡兩種都在一張表，所以整張放在 `CloneableMessage`，`dom_js` 的序列化不改。
    - 三家（讀了）：Chromium 如上；Firefox 的 `BroadcastChannel` 和 `MessagePort` 都是 `MessageData`（同一個型別）；WebKit 的 `BroadcastChannel` 只帶 `SerializedScriptValue`，比 `MessageWithMessagePorts` 少 port。

    不選的：
    - **直接用 `TransferableMessage`（A，照 Firefox）**：改得最少，但型別容許 `BroadcastChannel` 沒有的欄位，要靠 Browser 檢查是空的。
    - **獨立的型別改 `RelayBuffer`（B，照 WebKit）**：型別精確，但上限的計算、`MaxWireLen`、最壞情況的測試各寫兩份，renderer 扣住訊息的地方也要認兩種。

14. **port 在路上時，第 5 條的「訊息本身」算它在記憶體裡的大小；port 的佇列空著時單獨一則照收（14A）**（2026-12-18，第 2 步做 port 在路上的上限之前確認）：
    - 一則算的是 Browser 拿著的位元組（放在訊息裡的、解出來的 blob），加上訊息本身（`TransferableMessage` 的 192 bytes，每個 `ArrayBuffer` 和 `ImageBitmap` 56、`OffscreenCanvas` 和 port 16、blob 104；x86-64 上量的，照型別的大小算）。Browser 和送的 renderer 本地預排的用 `protocol` 的同一個函式（送的一方算它會放進訊息裡的）。
    - 現在算的 `size()` 只有內容的長度，空的訊息算 0：往在路上的 port 送很多則空的訊息，Browser 和送的 renderer 的記憶體沒有上限地長。
    - 加上訊息本身之後，第 12 條放行的一則可能超過 64 MiB（例如 1,024 個將近 64 KiB 的 buffer）：port 的佇列空著時照收，第 12 條「Browser 放行的一則放得進空的佇列」照舊成立；每個送的 renderer 合計 256 MiB 照舊不例外。
    - 三家在 port 在路上時都沒有上限（第 5 條），沒有可對照的算法。

    不選的：
    - **併進第 12 條的 64 MiB（B）**：只有一種量法，合法的一則一定放得進；但改了已定的第 12 條，送的一方物件多時提早降級。
    - **照算、超過就關（C）**：最簡單，但極端的合法一則送往在路上的 port 時整條 pipe 被關，送的一方不知道。

15. **轉送 window 的 `postMessage` 之後不更新 Browser 的介面（15A）**（2026-12-18，第 3 步量的時候確認）：
    - 第 3 步重量 `post-many-small-messages`（第 8 條的情境），`ci` build 上 21 次裡 8 次超過 128 MiB（37–203 MiB）。實作前的 commit 16 次都通過，但最高已經 125 MiB；第 1 步的 commit 起就會失敗。兩個版本加上同樣的計數之後，每則的時間一樣、都會失敗（10 次裡 4 次和 1 次）：找不到第 1 步讓哪一段變慢，差別是落在臨界點的兩邊。
    - 長的是 Browser 的 IO thread 交給 UI thread、還沒轉送的 window 訊息（落後的則數乘 60 KiB）。UI thread 每則約 30 µs：轉送 9 µs，其餘是 shell 在每則 renderer 訊息之後把介面更新一次（`BrowserView::update`）；`ci` build 開著 debug assertions，`ui` 的交叉檢查（`ViewTree` 的 `check_recordings`）每次把整個介面重錄、比對，約 16 µs，10,019 次裡介面變了 5 次。訊息到得快時每則約 27 µs 到，UI thread 跟不上。
    - 暫時改了量：轉送之後不更新，13 次 7–24 MiB；關掉交叉檢查（release 的情況），13 次 7–48 MiB。Chrome 是 26 MiB（第 0 步）。
    - 三家轉送跨 process 的 `postMessage` 都不碰瀏覽器的介面（Chromium 的 `RenderFrameProxyHost::RouteMessageEvent`、Firefox 的 `ContentParent::RecvWindowPostMessage`、WebKit 的 `WebPageProxy::postMessageToRemote`）；介面只在狀態變了時更新（Chromium 的 `NavigationStateChanged`，再合併 200 ms 才做；Firefox 的 web progress；WebKit 的 `PageLoadState` 有欄位變了才通知），重畫排到下一個 frame。三家都沒有限制排著的位元組（WebKit 只在 Cocoa 上數則數，50,000 則時結束對方）。
    - 轉送時發現壞訊息、結束了分頁的 renderer 時照樣更新（sad tab 當場畫）。
    - 照第 8 條：情境通過、留了很大的空間，不加額度的機制；`docs/limitations.md` 的小訊息那條照現在的行為改寫（Browser 的 IO thread 交給 UI thread 的佇列也沒有上限）。

    不選的：
    - **介面的更新改成每個 frame 合併一次（B）**：Chromium、Firefox 的做法，對所有訊息都有效；但要改 shell 整個更新的方式（`update()` 有約 20 處呼叫），介面可能漏更新，超出這份。記在「之後的可能」。
    - **交叉檢查少做（C）**：只影響 debug build（release 本來就沒問題），但削弱「view 變了卻沒要求重畫」的檢查。
    - **照第 8 條加額度（D）**：一整套機制和模型，三家都沒有；release 量到的用不到。

## 待決定

無。

## 之後的可能

- 退路上的 ring 換成 lane 那種（第 1 條的 (D)）：送的 renderer 可寫、收的 renderer 唯讀，Browser 只轉計數、不碰內容。看第 1 步量到的退路上 Browser 的複製再決定。
- port 的兩端在不同的 renderer 時直接連（Chromium 的做法），Browser 只管轉手。
- 用過的 region 和 lane 在一陣子沒用之後放掉。
- Browser 的介面的更新改成每個 frame 合併一次（第 15 條的 (B)）：renderer 的其他訊息一次來很多則時，UI thread 也不必每則都更新一次。

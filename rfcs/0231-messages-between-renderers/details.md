# RFC 0231 的細節

## 現況

2026-12-17 在 `main`（`11f59968`）上讀程式和文件。「讀了」是沿著程式的路徑讀過；「文件」是照 `docs/` 現在的說明，沒有再沿著程式讀一次。

### 三條路的大內容

| 路 | 內容的型別 | region 或 lane 放得進時 | 放不進時 | 一則的上限 | 根據 |
| --- | --- | --- | --- | --- | --- |
| 跨 process 的 window `postMessage`（`RouteMessageEvent` → `PostMessageEvent`） | `RelayBuffer`（`TransferableMessage` 的 `data`、transfer 的 `ArrayBuffer`、`ImageBitmap`） | 送的一方寫進它給 Browser 的 region，Browser 複製進它給收的一方的 region（一次），收的一方複製出來 | 整則放在訊息裡 | 一則訊息 128 MiB（`ipc::core::frame::MAX_PAYLOAD_LEN`）；超過的送的一方記一行 log，沒有 `message` 也沒有 `messageerror` | 讀了（`relay_buffer.rs`、`ipc` 的 codec）；文件（`docs/hot-paths.md`） |
| `MessagePort`（`PostPortMessage` → `PortMessage`） | `RelayBuffer` | 兩端各在一個 renderer 時走兩者之間的 lane（Browser 建、一端寫一端讀，只屬於這一對），Browser 只轉編號；port 的另一端在路上、剛換 renderer 時 Browser 複製一次 | 整則放在訊息裡，經過 Browser；超過 64 MiB 的一則一定是這樣，Browser 多約內容的 5 倍 | 同上，128 MiB | 文件（`docs/limitations.md` 的 `MessagePort`、`docs/architecture.md` 的「大的訊息內容不經過 Browser 的記憶體」） |
| `BroadcastChannel`（`PostMessage` → `Deliver`） | `BigBuffer`（Browser 解碼時從 region 複製出來） | Browser 對每個接收的 channel 各編一次，放進它給那個 renderer 的 region | 整則放在訊息裡 | 64 MiB（`MAX_BROADCAST_MESSAGE_BYTES`），超過的收的一方 `messageerror` | 讀了（`broadcast_channel.rs` 的 `post_message`、`protocol` 的 `broadcast_channel.rs`） |

- region（Browser 建的共用記憶體，一則的大內容整則放一格，讀到那則訊息才還；lane 也是）每條通道每個方向最多 64 MiB（`control_channel.rs` 的 `REGION_LIMIT`），都由 Browser 建（renderer 不能送 handle）。沒有空塊時那一筆放在訊息裡，同時要一塊（`Wanted`）。讀了。
- 通道的佇列最多 256 MiB（`MAX_QUEUED_BYTES`）：超過時通道關掉（`Gone::QueueFull`），那個 renderer 被結束。算的是訊息的位元組，在 region 裡的不算。文件（`crates/ipc/README.md`）。
- `BroadcastChannel` 同一個 renderer 裡的接收者不搬內容（`LocalBroadcastAttachments` 的 `local_token`）；別的 renderer 的**每個接收的 channel 各一份完整的內容**。讀了。
- port 在路上時，另一端送的訊息排在 Browser 的 port router：每個 port 64 MiB、每個 renderer 合計 256 MiB，超過時那條 pipe 被溫和關掉；一端第一次匯出時，送的 renderer 本地預排的超過 64 MiB（`PORT_QUEUE_LIMIT`）也提早停下、關掉。文件。
- 收的一方：renderer 的 IO thread 收訊息，交給 main thread；main thread 忙的時候訊息在 renderer 裡等（K2 的 `post-messages-to-a-busy-frame` 通過）。`data` 第一次讀時才反序列化。文件。
- B2 的把手（`ipc::getter::Getter`，Chromium 的 `DataPipeGetter`）：位元組留在 renderer，Browser 對它 `read(offset, len)` 得到一條 `data_pipe::Consumer`，可以讀很多次；`Consumer` 放進 Browser 給 renderer 的訊息，`ipc` 替它開一條 data pipe。現在只用在上傳的 body 和 `createObjectURL()`。讀了（`getter.rs`）。
- `protocol` 裡這幾則訊息的欄位還標著 `legacy_unbounded`：`broadcast_channel.rs` 8 處；`renderer.rs` 的 82 處裡有 `TransferableMessage`、`TransferredArrayBuffer`、`TransferredImageBitmap` 等這幾條路的。讀了（只數了，還沒逐處分）。

### `storage` 事件和 frame 的名字

- `storage` 事件：Browser 對每個開著那個 area 的 renderer 送一則 `StorageAreaChanged`（新的值、舊的值；每則上限 48 MiB），renderer 自己分給它的每份文件（`dom_storage.rs`）。和 Chromium 一樣是每個 renderer 一份。沒有每個接收端的預算。讀了。
- `window.name`：跨 process 同步的上限 64 KiB，超過時同步空字串、本地照舊（RFC 0216）。文件。

### K2 的情境

Linux 上的預期結果（`tests/boundary/` 的 `[expected]`）。

| 情境 | 做什麼 | 現在 |
| --- | --- | --- |
| `broadcast-to-another-tab` | `BroadcastChannel` 一則 60 MiB，另一個分頁有 6 個接收者 | **收的分頁被結束**（`QueueFull`）：Browser 給它 6 份；macOS 上 Mach IPC 讀得快，6 份都到、Browser 多約 310 MiB |
| `post-messages-at-once` | 同時對跨網站的 frame `postMessage` 6 則 60 MiB | **送的分頁自己結束**（`QueueFull`）；macOS 上都到、Browser 多約 370 MiB |
| `post-message-over-a-message` | `postMessage` 一則 200 MiB 給跨網站的 frame | **沒有送到**，頁面等不到 |
| `port-message-over-a-message` | `MessagePort` 一則 200 MiB 給跨網站的 frame | **沒有送到** |
| `port-message-through-the-browser` | `MessagePort` 一則 100 MiB | 送到，**Browser 的記憶體超過情境的上限** |
| `port-messages-queued` | port 送到跨網站的 frame 之前排了 40 則 16 MiB | **pipe 被關掉**，之後的訊息不見 |
| `port-messages-past-the-limit` | 同上，10 則 16 MiB | **pipe 被關掉** |
| `frame-renames-itself` | 跨網站的 iframe 在一個 task 裡把 60 KiB 的名字改 10,000 次，每次不同 | **Browser 的記憶體超過情境的上限**：約 300 MiB，跟著次數長（30,000 次約 900 MiB）；Chrome 36 MiB |
| `storage-events-near-the-quota` | 別的分頁開著同一個 area，忙 10 秒；5,000,000 個字元的值寫 100 次 | 另一個分頁少收到 `storage` 事件（67 到 86 個）：Browser 寫入的佇列滿時同一個 key 的寫入合併，已經寫在 limitations 的 Web Storage。Browser 長約 130 MiB，不跟著次數長（300 次一樣）；Chrome 100 個都收到，Browser 長約 430 MiB |
| `broadcast-in-one-renderer`、`post-messages-to-a-busy-frame`、`port-messages-to-a-busy-frame`、`port-messages-unread`、`shared-worker-messages`、`stream-to-another-renderer`、`stream-to-another-renderer-unread`、`storage-events-to-another-tab`（64 KiB 的值 100 次）、`long-window-name`、`post-many-small-messages`、`broadcast-many-small-messages`（各 10,000 則 60 KiB） | | 通過 |

## 三家的做法

2026-12-17 讀上游的 `main`（GitHub 的鏡像：`chromium/chromium`、`mozilla-firefox/firefox`、`WebKit/WebKit`）。三份是三個子代理各自讀的；「讀了」是讀到原文，「推」是讀程式推的或只看了摘要，「沒讀到」照實寫。`BroadcastChannel` 的扇出和幾項上限，RFC 0203 的 `details.md` 已經讀過一次，這次的結果和它一致。

### `BroadcastChannel`

- **Chromium**：browser 的 `BroadcastChannelService::ReceivedMessageOnConnection` 對同一個 `(storage_key, name)` 的每個 connection（每個 `BroadcastChannel` 物件一個）呼叫 `MessageToClient`，`client_->OnMessage(message.ShallowClone())`（讀了）。`ShallowClone` 在 browser 裡不複製（讀了註解）；送給每個接收者時序列化成各自的 `BigBuffer`，超過 64 KiB（`kMaxInlineBytes = 64 * 1024`，讀了）的複製進一塊新的共用記憶體（`BigBufferView` 的註解，讀了；用在這條路上是推）。沒有大小上限、沒有接收端的預算（讀了，沒有）。
- **Firefox**：parent 的 PBackground 上 `BroadcastChannelService::PostMessage`，對每個接收的 actor（每個 `BroadcastChannel` 物件一個）`SendNotify`（讀了），同一份 `SharedMessageBody` 交給每一個；每次送各自序列化（推）。`SharedMessageBody.cpp` 讀不到（404）。沒有找到上限。
- **WebKit**：network process 的 `NetworkBroadcastChannelRegistry::postMessage` 對**每個連線**（process）送一次，收的 process 的 `WebBroadcastChannelRegistry::postMessageLocally` 自己分給它的每個 channel（前幾個 `clone()`、最後一個拿原本的）（讀了）。沒有大小上限（讀了，沒有）。

### 跨 process 的 window `postMessage`

- **Chromium**：`RenderFrameProxyHost::RouteMessageEvent` 檢查之後 `target_rfh->PostMessageEvent(..., std::move(message))`（讀了），沒有大小的檢查（讀了的部分沒有）。內容是 `BigBuffer`，超過 64 KiB 在共用記憶體裡，經過 browser 時再複製進新的一塊（`docs/hot-paths.md` 之前讀的）。
- **Firefox**：`BrowsingContext::PostMessageMoz` 寫成 `StructuredCloneData`，經 parent 的 `ContentParent::RecvWindowPostMessage` 轉給目標的 process（送的那段讀了；轉的那段推）。`BigBuffer` 的門檻 `kShmemThreshold = 64 * 1024`（讀了），這條路用不用它沒讀到。IPC 一則最多 256 MiB（`kMaximumMessageSize`，讀了），收到超過的是通道錯誤。
- **WebKit**：`RemoteDOMWindow::postMessage` 序列化之後交給 `RemoteFrameClient::postMessageToRemote`（讀了），之後怎麼送沒讀到。沒有大小上限（讀了的部分沒有）。

### `MessagePort`

- **Chromium**：renderer 之間直接一條 mojo pipe，`connector_->Accept(&mojo_message)`（讀了），browser 不轉送訊息；port 在路上時訊息留在 pipe 裡跟著走（推）。沒有排隊的上限（讀了的部分沒有）。
- **Firefox**：main process 的 `MessagePortService` 轉送；port 在路上時訊息排在 `mMessages`（讀了），沒有個數和大小的上限，只有配置失敗（讀了）。
- **WebKit**：`MessagePortChannel::postMessageToRemote` 排進 `m_pendingMessages`，收的一方 `takeAllMessagesForPort` 一次拿走（讀了），沒有上限。registry 在哪個 process 沒讀到。

### `storage` 事件和 frame 的名字

- **Chromium**：`StorageAreaImpl::Put` 對每個 observer（每個 renderer 的 `CachedStorageArea` 一個）送 `KeyChanged`，帶新的值和舊的值；renderer 自己分給每份文件（讀了）。每個 area 10 MiB（`kPerStorageAreaQuota`，讀了）。`window.name`：`BrowsingContextState::SetFrameName` 對每個活著的 proxy 送 `SetReplicatedName`（讀了），沒有找到大小上限。
- **Firefox**：`Datastore::NotifyOtherProcessObservers` 對每個 observer（每個 process 每個 origin 一個）送，跳過造成改動的 process（讀了）。`window.name` 是 `BrowsingContext` 的同步欄位，每個有那個 `BrowsingContext` 的 process 都有（讀了宣告；送出去的那段推），沒有找到大小上限。
- **WebKit**：`StorageAreaBase::dispatchEvents` 對每個在聽的連線（process）送一次，帶新的值和舊的值（讀了）。frame 的名字在建子 frame 時帶給別的 process（讀了），之後改名怎麼同步沒讀到。

### IPC 這一層：接收端來不及收時

- **Chromium**：`mojo/core` 的設定裡沒有一則訊息的上限（讀了，沒有），`channel.cc` 沒有佇列的上限（讀了，沒有）；ipcz 沒讀。
- **Firefox**：一則最多 256 MiB（讀了）；`MessageChannel` 收到的排在 `mPending`，沒有上限（讀了）。
- **WebKit**：Unix 上超過 4,096 bytes 的內容放在訊息外面（`messageMaxSize`，讀了），socket 滿了就等（`poll`），送的佇列沒有上限（讀了）；Cocoa 上收的一方排著超過 50,000 則時要求結束對方（`maxPendingIncomingMessagesKillingThreshold`，讀了）。

三家都沒有因為「一則很大」或「排了很多位元組」結束 renderer；Chromium 和 Firefox 的大內容在共用記憶體或 parent 裡，送的 process 走了也還在。

### 沒有讀到的

- Chromium 的 `BigBuffer` 序列化時怎麼選放在訊息裡還是共用記憶體（`big_buffer.cc`、`big_buffer_mojom_traits`）、`RenderFrameHostImpl::PostMessageEvent` 送的那一則、ipcz 的上限。
- Firefox 的 `SharedMessageBody`（404）、`JSStructuredCloneData` 過 IPC 時用不用 `BigBuffer`、`dom.storage.default_quota` 的預設值（RFC 0203 讀到的是 5 MiB）。
- WebKit 的 `MessagePort` registry 在哪個 process、`RemoteFrameClient::postMessageToRemote` 怎麼送、Darwin 的 out-of-line 門檻（`MachMessage.mm` 404）、`localStorage` 的配額。

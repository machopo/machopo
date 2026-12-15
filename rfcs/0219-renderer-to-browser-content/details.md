# RFC 0219 的細節：renderer 送給 Browser 的大內容（B2）

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 今天的程式

2026-12-16 在 `7c689b9d` 上讀的。行號會隨程式移動。

### 上傳的 body

**每一種 body 怎麼帶**（`crates/dom_js/src/front.rs` 的 `body_of`、`crates/dom_api/src/body.rs` 的 `extract`）：

| body | renderer 裡 | 訊息裡 |
| --- | --- | --- |
| 字串、`URLSearchParams` | 轉成 UTF-8，`Arc<[u8]>` | `ResourceRequest.body: Option<BigBuffer>` |
| `ArrayBuffer`、typed array | 從 V8 複製成 `Vec`，再成 `Arc<[u8]>` | 同上 |
| 在 renderer 記憶體裡的 `Blob` | 整個 blob 的 `Arc<[u8]>`（一段的話複製） | 同上 |
| Browser 那邊的 `Blob` | 參照 | `body_parts: [Blob { id, offset, len }]` |
| `FormData` | multipart 接成一個 `Vec`；記憶體裡的 `File` 複製進去，Browser 那邊的 blob 留參照 | 全在記憶體裡的是 `body`；有參照的是 `body_parts`，記憶體裡的那幾段是 `Data(BigBuffer)` |
| `ReadableStream` | `fetch()`：TypeError（`crates/dom_api/src/fetch.rs`）；XHR：TypeError | — |

`body` 和 `body_parts` 在 `crates/protocol/src/network.rs` 都標 `legacy_unbounded`。帶它們的訊息是 `FetchResource` 和 `FetchResourceSync`。

**複製**（讀程式數的，沒有量）：

- renderer：從 V8 複製成 `Vec`，再複製成 `Arc<[u8]>`，再由 `fetch_resource_request`（`crates/renderer/src/loader.rs`）複製進 `BigBuffer`。
- body 可能放進 Browser 給的 region，但 renderer 沒有空的那一塊時，只送 `Wanted` 要一塊給下一次（`endpoint.rs` 的 `place_with`），這一次放在訊息裡。region 的大小是 64 KiB 起的 2 的次方，renderer 的額度合計 64 MiB（`peer_region_limit`）：
  - 32 到 64 MiB 的 body 要一塊 64 MiB 的，之前給過別的就拿不到；
  - 64 MiB 以上的一定放在訊息裡。
- 放在訊息裡時，編碼複製一次，`core::channel` 接成 frame 再複製一次。
- Browser：
  - 超過讀的 buffer（Linux 256 KiB）的訊息在 `core::frame` 接起來時複製一次（推）。
  - 解碼時複製一次：放在訊息裡的走 `visit_bytes`，region 的走 `Table::read`。
  - `net` 每次建請求時 `body.to_vec()` 複製一次（`crates/net/src/http.rs` 的 `build_request`）。keep-alive 重試時重建，所以會再複製一次。
- `docs/limitations.md` 量到 Browser 的記憶體多約 body 的 2.4 倍：三個 100 MiB 同時上傳，多約 700 MiB。

**上限**：

| 上限 | 值 | 誰檢查 |
| --- | --- | --- |
| 一則訊息 | 128 MiB（`core::frame` 的 `MAX_PAYLOAD_LEN`） | 送的一方：送不出去，`SendError::Refused` |
| `body_parts` 裡記憶體的那幾段 | 64 MiB（`MAX_INLINE_BLOB_UPLOAD_BYTES`） | 兩邊；Browser 判壞訊息 `InvalidBlobRequest` |
| 整個 `body` | 沒有，只有一則訊息的上限 | — |
| keepalive 和 `sendBeacon()` | 每個 execution context 合計 64 KiB（`crates/dom/src/fetch.rs` 的 `MAX_KEEPALIVE_BYTES`） | 只有 renderer |
| 表單送出的 POST（導覽，不是這份的） | 64 MiB（`MAX_FORM_POST_BODY_BYTES`） | 兩邊 |

**128 MiB 以上**：

- 送不出去時，`fetch()` 是網路錯誤（TypeError），從 window 和 worker 都一樣。同步 XHR 是 `NetworkError`。Browser 記一行 `tracing::error!`。
- 這是 A1 做的。之前是請求永遠不結束（RFC 0203 的 `inventory.md` 寫的就是那時的情況）。
- 同時排著的大上傳合計超過 256 MiB 時，佇列滿，通道關掉，renderer 沒了（`docs/limitations.md` 的「隔離」）。

**轉址和重試時重送**（`crates/net/src/url_loader.rs`、`http.rs`、`blob_source.rs`）：

- `net` 在三種情況下再送一次 body：
  - 307 和 308 轉址；
  - 401 的 Basic 驗證，每一跳最多一次；
  - keep-alive 的連線在請求送出時被伺服器關掉。
- `body` 每次從 Browser 手上的那份再複製一次。
- `body_parts` 是 `UploadBody`。它的 Browser 那邊的 blob（`BlobSource::open_range`）每一次嘗試重新開一條 pipe 讀。
- 301 和 302 的 `POST`、303 的非 `GET`／`HEAD`，改成 `GET` 並丟掉 body。

### `URL.createObjectURL()`

- `RegisterBlobUrl` 帶的是 `BlobUrlData`（`crates/renderer/src/blob.rs` 的 `to_blob_url_data`）：
  - 記憶體裡的 blob 是 `Data`，**整個內容**，沒有多複製（`Arc<[u8]>` 直接變 `BigBuffer`）；
  - Browser 那邊的 blob 只帶參照。
- 送的結果用 `let _ =` 丟掉（`crates/renderer/src/loader.rs`、`worker_thread.rs`）。`sanity.py` 的 `LET_UNDERSCORE_EXPECT_ALLOWED` 有這兩處。
- Browser 把內容放進 `net` 的 `BlobUrlRegistry`（`crates/net/src/blob.rs`），不檢查大小，不算進 blob 的預算。
- 網址在撤銷時放掉，或在 renderer 結束時由 `revoke_all_of` 放掉。
- 128 MiB 以上送不出去，renderer 以為網址在，Browser 沒有。讀它的 `fetch()`、XHR、`<img>`、worker 的主 script 都是網路錯誤。
- blob 的預算是 A1 加的（`crates/browser/src/renderer_budget.rs`、`crates/protocol/src/blob.rs`）：
  - 每個 renderer 256 MiB；
  - 每個 `StoragePartition` 1 GiB；
  - 超過的 blob 是 `Broken`。
- `RegisterBlobUrl` 的內容不經過這個預算。

### `ipc`

- **renderer 不能開 pipe**（`crates/protocol/src/control_channel.rs` 的 `config`）：
  - renderer 這一端 `may_attach: false`、`ring_limit: 0`；
  - Browser 這一端 `peer_may_open_pipes: false`，收到 renderer 的 `PipeOpened` 判 `BadMessage::Rejected`（`endpoint.rs`）。
  - `open_pipe` 和 `make_ring` 只有做 region 的那一端能用。
- **Browser 開給 renderer 的 pipe**：
  - ring 是 Browser 做的、renderer 只能讀的 region；
  - 照 body 的長度選大小，容量 512 KiB；
  - 每個 renderer 合計最多 256 MiB（`RING_LIMIT`），空著的超過 8 MiB 就放掉（`RING_SPARE`）。
- **renderer 寫、Browser 讀的 region 只有訊息的池子**：
  - `grant_one` 做可寫的 region（`create(class, true)`），合計最多 64 MiB（`peer_region_limit`）；
  - 給 renderer 放訊息裡大的內容，不當 ring 用。
- **IO thread 每一輪對開著的 pipe 掃一次**（`endpoint.rs` 的 `feed_pipes`）：
  - 每一輪結束時，對每一條在餵的 pipe 用 `pipes.room` 找它的額度，這是對開著的 pipe 的線性搜尋（`core/pipe.rs` 的 `Outgoing`）。
  - 所以是「在餵的條數 × 開著的條數」（推，沒有量）。
- **一則訊息可以重複引用同一塊 region**：
  - `codec.rs` 的 `Run::visit_seq` 每碰到一次就 `resolve` 一次，`Table::read` 每次都整塊複製、記一次「讀過」。
  - 一塊 region 被引用 N 次就複製 N 次，之後的 `Released` 裡它也出現 N 次。
  - 第二次讓 renderer 的池子判 `RegionNotOut`，renderer 關掉自己的通道（推）。
  - 複製只受一則訊息的上限和解碼的記憶體限制。
- **還沒回報 `Mapped` 的 lane**（`endpoint.rs` 的 `Lanes`、`grant_lane`）：
  - Browser 每做一塊 lane 的 region，留著要給讀的那一端的 handle（Linux 上是一個 fd），直到 renderer 回 `Mapped`。
  - 這些 region 算在同一個 64 MiB 的 `peer_region_limit` 裡，最小一塊 64 KiB。所以每條通道最多 1,024 個 fd，這個數程式裡沒有寫，是除出來的。
  - `LaneWanted` 收到就排進 `wanted`，沒有上限。

### 壓力測試的情境（`tests/boundary/`）

| 情境 | 做什麼 | 今天的預期 |
| --- | --- | --- |
| `upload-over-a-message` | window 和 worker 各上傳 200 MiB | 兩個都失敗（Chrome 成功） |
| `uploads-at-once` | 同時三個 100 MiB 的上傳 | `browser-memory`（Browser 長太多） |
| `object-urls-at-once` | 十個 100 MiB 的 blob 各 `createObjectURL()` | `browser-memory`（Chrome 留約 500 MiB，其餘拒絕） |
| `blob-fetch-over-a-message` | `fetch()` 一個 200 MiB 的記憶體裡的 blob 的網址 | 頁面失敗 |

沒有情境的：`sendBeacon()`、keepalive、`FormData`、同步 XHR 的上傳。

## 各瀏覽器的做法

2026-12-16 用 `gh api` 讀三家的 `main`。「讀」是讀到的，「推」是從讀到的推的。

### 上傳的 body

| | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| 位元組 | `BigBuffer`：64 KiB 以下放在訊息裡，以上放 renderer 做的共用記憶體；network service 解碼時複製進自己的 `std::vector`（`url_request_mojom_traits.cc`）。讀 | 1 MiB 以下放在訊息裡（`nsStringStream.cpp`，`Length() >= aMaxSize` 才走 pipe），以上走子程序做的 64 KiB `DataPipe`（`IPCStreamUtils.cpp` 的 `kTooLargeStream`、`InputStreamUtils.cpp`）。讀 | 放在 `ScheduleResourceLoad` 訊息裡；訊息超過 4 KiB 時傳輸層改用 out-of-line（macOS 的 Mach OOL、Unix 的 shm fd）。讀 |
| Blob | Browser 的 `BlobImpl` 實作 `DataPipeGetter`，network service 做 64 KiB 的 pipe 叫它寫（`data_pipe_element_reader.cc`、`blob_impl.cc`）。讀 | 同位元組（子程序推過來）。讀 | 只帶 blob 的網址，network process 查自己的 registry。讀 |
| `ReadableStream` | network service 做 64 KiB 的 pipe，renderer 的 `BytesUploader` 寫（`chunked_data_pipe_upload_data_stream.cc`、`bytes_uploader.cc`）。讀 | 支援（pref `dom.fetch.streaming_upload` 預設開，只限 https），子程序寫 64 KiB 的 `DataPipe`。讀 | 一個 chunk 一則訊息（`PendingStreamAppendData`），送的一方自限在途 64 KiB，network process 的佇列沒有上限。讀 |
| 門檻 | 沒有（`request_conversion.cc`）。讀 | 1 MiB。讀 | 沒有。讀 |

**Browser 或 network 那一側留整個 body**：

- Chromium 的位元組留在 network service：解碼成 `std::vector`，沒有預算。
- Firefox 的 parent 把不能 clone、不能 seek 或非同步的上傳 stream 整份複製進 `nsStorageStream`，segment 數不設上限，複製完才開始請求（`HttpBaseChannel.cpp` 的 `NormalizeUploadStream`）。原始碼註解寫的理由是 307/308 和驗證重試時要倒回去。讀
- WebKit 的 network process 留著它的 `FormData`。讀

三家都沒有讓 Browser 不留 body 的做法；Chromium 的 Blob 是例外，位元組本來就在 Browser 的 blob storage。

### 轉址和重試時重送

| | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| 一般的 body 和 Blob | 每次嘗試重新 `Init`：`DataPipeElementReader::Init` 建一條新的 pipe，對同一個 getter 再叫一次 `Read()`。getter 都在 Browser（`BlobImpl` 等），renderer 裡沒有 `DataPipeGetter` 的實作（`url_request.cc`、`http_network_transaction.cc`、`upload_data_stream.cc`、`data_pipe_element_reader.cc`）。讀 | 從 parent 那份 seek 回 0 或 clone（`CloneReplacementChannelConfig`、`nsHttpTransaction::Restart`）。讀 | network process 把自己的 `FormData` 掛回新的請求（`NetworkDataTaskCocoa.mm` 的 `willPerformHTTPRedirection`、`NetworkSessionCocoa.mm` 的 `needNewBodyStream`）；送回 web process 的那份在 macOS 上不被採用（`NetworkLoad.cpp`）。讀 |
| `ReadableStream` | 非 303 的轉址以 `ERR_INVALID_ARGUMENT` 失敗（`cors_url_loader.cc`）；重試只能重播前面約 64 KiB 的快取；401 失敗；renderer 被要求重送時關掉（`bytes_uploader.cc`）。讀 | 非 303 的轉址失敗（`FetchDriver.cpp`）；開始送了就不能重試；401 是 `NS_ERROR_NET_BODY_NOT_REPLAYABLE`。讀 | 非 303 的轉址失敗（`NetworkLoad.cpp`）；401 取消。讀 |

### Blob 的內容和 blob 網址

- **Chromium**（讀）：
  - 每個 `Blob` 一建立就登記到 Browser：`BlobDataHandle::Create` → `BlobRegistryImpl::Register` → `BlobUnderConstruction::StartTransportation`（`platform/blob/blob_data.cc`、`blob_registry_impl.cc`）。
  - Browser 當下照大小選怎麼拉位元組（`blob_memory_controller.cc` 的 `DetermineStrategy`）：
    - 250 KiB 以下用回覆（`RequestAsReply`）；
    - 以上用 Browser 做的 data pipe，容量是 min(大小, 10 MiB)，一次一條（`blob_transport_strategy.cc`）；
    - 記憶體快滿時用 Browser 做的檔案（每個最多 100 MiB）。
  - 預算是整個 profile 一份：64 位元的桌面平台記憶體 2 GiB 加磁碟的 1/10，其他平台照記憶體算。不是每個 renderer 一份。
  - 超過時 blob 是 broken（`ERR_OUT_OF_MEMORY`），讀它得到 `NotReadableError`，不算壞訊息。
  - 預算不夠時排隊等（`PENDING_QUOTA`）。
  - 網址登記（`BlobURLStore::Register`）只帶 blob 的 remote。
- **Firefox**（讀）：
  - 子程序登記 blob 網址或 `postMessage` 一個 blob 時推位元組：1 MiB 以下放在訊息裡，以上走子程序做的 `DataPipe`。
  - parent 收到後立刻整份複製進自己的 `nsPipe`（`StreamBlobImpl.cpp` 的 `EnsureCloneableStream`）。
  - 每個程序沒有上限，只有一則訊息 256 MiB。
  - parent 給子程序的 blob 才是用拉的（`RemoteLazyInputStream`，只在 parent 用）。
- **WebKit**（讀）：
  - 建 `Blob` 時 `RegisterInternalBlobURL` 帶著各段的資料，大的放 read-only 的共用記憶體；
  - network process 放在記憶體裡，有設定檔案目錄時另外寫成檔案；
  - 沒有大小的上限或預算；
  - `createObjectURL` 只送兩個網址。

### 一則訊息重複引用、替對方拿著的 handle

| | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| 同一個 handle 在一則訊息裡用兩次 | ipcz 判整則訊息無效（`message.cc` 的 `DeserializeDriverObject`）。讀 | 讀第一次就清空，第二次是無效的 handle（`ipc_message.cc` 的 `ConsumeFileHandle`）。讀 | 每個 attachment 取一次就拿掉（`Decoder::takeLastAttachment`）。讀 |
| 兩個不同的 handle 指向同一塊共用記憶體 | 沒有檢查。讀 | `DataPipe` 檢查 mapping 的大小和容量相符。讀 | `SharedBufferReference` 檢查 mapping 不小於宣告的大小。讀 |
| 替對方拿著的 handle 的數量 | 沒找到上限。讀 | 每則訊息最多 32,767 個；累積的沒有上限。讀 | 每則訊息 Unix 254 個、macOS 127 個；累積的沒有上限。讀 |

### data pipe 的條數和記憶體

- Chromium 沒有每個 process 能開幾條 data pipe、用多少共用記憶體的上限。`MojoSetQuotaIpcz` 回 `MOJO_RESULT_UNIMPLEMENTED`，建不出來時回 `RESOURCE_EXHAUSTED`（`core_ipcz.cc`）。讀
- 寫太多時：network service 只讀到宣告的大小，超過的 getter 回報以 `ERR_FAILED` 結束（`data_pipe_element_reader.cc`）。讀
- 拿著 pipe 不寫時，沒有逾時。讀

## 讀了哪些原始碼

2026-12-16，三家的 `main`，檔案存在 scratchpad 的 `engines-b2/`（不進 repo）。

- **Chromium**：
  - `mojo/public/cpp/base/big_buffer.cc`、`mojo/core/core_ipcz.cc`、`mojo/core/ipcz_driver/{data_pipe,transport,shared_buffer}.cc`、`third_party/ipcz/src/ipcz/{message,node_link,node_link_memory,buffer_pool}.cc`
  - `services/network/{url_loader,url_loader_util,data_pipe_element_reader,chunked_data_pipe_upload_data_stream}.cc`、`services/network/cors/cors_url_loader.cc`、`services/network/public/cpp/{url_request_mojom_traits,resource_request_body}.cc`
  - `net/base/{upload_data_stream,elements_upload_data_stream}.cc`、`net/url_request/{url_request,url_request_http_job,redirect_util}.cc`、`net/http/http_network_transaction.cc`
  - `storage/browser/blob/{blob_registry_impl,blob_impl,blob_memory_controller,blob_transport_strategy,blob_builder_from_stream}.cc`、`content/browser/blob_storage/chrome_blob_storage_context.cc`
  - `third_party/blink/renderer/platform/blob/{blob_data,blob_bytes_provider}.cc`、`third_party/blink/renderer/platform/loader/fetch/url_loader/request_conversion.cc`、`third_party/blink/renderer/core/fetch/{fetch_manager,bytes_uploader}.cc`、`third_party/blink/renderer/core/fileapi/file_reader_loader.cc`
- **Firefox**：`ipc/glue/{IPCStreamUtils,InputStreamUtils,DataPipe}.cpp`、`ipc/chromium/src/chrome/common/ipc_message.cc`、`xpcom/io/{nsStringStream,nsMultiplexInputStream}.cpp`、`netwerk/protocol/http/{HttpBaseChannel,HttpChannelChild,nsHttpChannel,nsHttpTransaction}.cpp`、`dom/fetch/{FetchDriver,Request}.cpp`、`dom/file/ipc/{IPCBlobUtils,RemoteLazyInputStream}.cpp`、`dom/file/StreamBlobImpl.cpp`、`dom/file/uri/BlobURLProtocolHandler.cpp`
- **WebKit**：`Source/WebCore/platform/network/{FormData,BlobRegistryImpl}.cpp`、`Source/WebCore/platform/SharedBuffer.cpp`、`Source/WebKit/WebProcess/FileAPI/BlobRegistryProxy.cpp`、`Source/WebKit/NetworkProcess/{NetworkLoad,NetworkResourceLoader,NetworkConnectionToWebProcess}.cpp`、`Source/WebKit/NetworkProcess/cocoa/{NetworkDataTaskCocoa,NetworkSessionCocoa}.mm`、`Source/WebKit/Platform/IPC/{Decoder,FormDataReference,SharedBufferReference}.cpp`、`Source/WebKit/WebProcess/Network/WebResourceLoader.cpp`

## 參考資料

- RFC 0203 的 `details.md`（2026-12-12 的實測和三家的對照）、`inventory.md` 的 `FetchResource`、`FetchResourceSync`、`RegisterBlobUrl` 三列。
- RFC 0217（ring、`BlobSource` 的讀法）。

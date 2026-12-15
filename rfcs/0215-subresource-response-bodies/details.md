# RFC 0215 的細節：子資源的回應

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 今天的程式

2026-12-15 在 `main`（`47a373cb`）上讀的。

### 整個 body 用一則訊息交給 renderer 的

Browser 用 `net` 的 `fetch_with_options`、`fetch_with_redirects_and_options`（`Listener::Whole`）收齊整個 body（`collect`：一塊一塊收、接成一塊），再用一則訊息交出去。收的時候記在發起的 renderer 的預算表的 `bodies` 上，到一則訊息放得下的量（`MAX_WHOLE_BODY_BYTES`，128 MiB 扣掉信封）或預算就停，載入以 `ERR_INSUFFICIENT_RESOURCES` 失敗。

| 訊息 | 誰要的 | 在 renderer 誰收 |
| --- | --- | --- |
| `ResourceResponse` | main thread 的 classic script、module script、stylesheet、`<img>` 和 CSS 的圖、字型、`sendBeacon`（不讀 body）；worker 的 module script、`importScripts`、同步 XHR | main thread 的 task（`did_receive_resource`）；worker 的 thread（`importScripts` 和同步 XHR 在 `load_with_timeout` 裡等，module script 是 task） |
| `SyncResourceResponse` | main thread 的同步 XHR（`FetchResourceSync`） | renderer 的 IO thread 直接交給等著的 main thread（`sync_call_of`） |
| `DedicatedWorkerScript` | dedicated worker 的主 script（`DedicatedWorkerCreated`） | worker 的 thread |
| `CreateSharedWorker`（`SharedWorkerInit` 的 script） | shared worker 的主 script，Browser 照 client 的身分載入、解碼 | 新開的 worker 的 thread |
| `CommitNavigation` 的 `body` | 導覽到 `blob:` URL：Browser 讀出整個 blob（`load_blob_url_async`） | main thread |
| `ResourceResponseHead` 的 `body` | 串流的 `fetch()` 讀 `blob:` URL、blob 在記憶體裡時（`StreamingBlobBody::Bytes`）：整個 blob 放在 head 那一則裡 | main thread 或 worker 的 thread |

`blob:` URL 不串流的載入（`<script src="blob:...">` 之類）一樣收齊（`load_blob_url_async`），走第一列。

### 已經走 data pipe 的

`fetch()`、非同步 XHR（`stream_response` 是 true）、`EventSource` 和導覽的文件：`net` 的 `load_with_options`，`stream_body` 一塊一塊寫進 512 KiB 的 data pipe（`BODY_PIPE_CAPACITY`）。renderer 收到 `ResourceResponseHead`（head 和 pipe）、之後 `ResourceComplete`。

- **pipe 怎麼跨 process**（`crates/ipc/src/core/pipe.rs`）：pipe 的位元組是通道上的訊息，每段最多 64 KiB，和其他訊息排同一條通道；讀的一方每讀了一半的容量回報一次，寫的一方不超過容量。renderer 的 IO thread 收到一段，寫進 renderer 這一側的 pipe（`Producer::try_write`）。
- **誰讀**：main thread 和 worker 的 thread 自己讀（`fetch_stream`：script 拉多少讀多少；`EventSource` 一個 task 讀 64 KiB）。讀的 thread 忙的時候 pipe 滿了，Browser 就不再讀 socket。
- **導覽的文件**：`CommitNavigation` 帶 body 的開頭（1,024 bytes，比它短就是整個 body）和其餘的 pipe。

### renderer 這一側的上限

- 整個 body 用一則訊息來的：一則訊息的上限就是上限。
- 串流的：`fetch()` 的 `arrayBuffer()`、`text()` 和 XHR 的累積沒有上限。

## 基準（改之前）

2026-12-15，`python3 scripts/bench.py ipc`，`47a373cb`（`perf` profile）和 Chrome for Testing 152.0.7977.82，Linux（Fedora 45，Ryzen AI 9 HX 370），renderer 是自己的 process，各跑 3 次、每次 10 次計時；中位數（95% 區間）：

| case | machopo | Chrome | machopo 的時間 ÷ Chrome 的 |
| --- | --- | --- | --- |
| `fetch-body`（32 MiB，data pipe） | 2,870.0 MiB/s（2,735.0–2,963.0） | 1,748.6（1,693.1–1,787.7） | 0.61 |
| `script`（8 MiB，Browser 收齊、一則訊息） | 952.4 MiB/s（941.2–1,000.0） | 561.4（540.5–588.2） | 0.59 |
| `frame-round-trip` | 31.5 µs（31.0–32.8） | 78.8（69.8–92.0） | 0.40 |
| `cookie-round-trip` | 12.4 µs（12.1–12.7） | 40.4（36.8–45.1） | 0.31 |
| `post-message`（32 MiB） | 1,600.0 MiB/s（1,576.4–1,624.4） | 300.5（277.5–315.3） | 0.19 |

走 data pipe 的 `fetch-body` 比一則訊息的 `script` 快（`script` 多了把 script 加進文件、編譯和 `load` 的時間，兩者不能直接比 body 的路），也比 Chrome 的共用記憶體的 pipe 快：pipe 的位元組走通道的訊息（每段 64 KiB）在這個大小不是瓶頸。小的子資源多幾則訊息的成本這裡沒有量（`bench.py ipc` 沒有很多小子資源的 case）。

## 各瀏覽器的做法

2026-12-15 從三個專案的 `main` 讀的：Chromium（`chromium/chromium`，`a9c1de9d`）、Firefox（`mozilla-firefox/firefox`，`67ab8219`）、WebKit（`WebKit/WebKit`，`78cef152`），用 `gh api` 讀檔案。讀的人是這次開的三個子代理；下面標「推」的是從讀到的程式推論的，其餘是讀到的。我自己抽查過五條，都對：Chromium 的 `kBackgroundResourceFetch` 預設開（`third_party/blink/common/features.cc`）、圖片沒有背景的讀法（`image_resource.cc` 的註解）、字型解開之後的上限 128 MiB（`web_font_decoder.cc`）、script 超過 `v8::String::kMaxLength` 時丟「Source file too large.」（`v8_script_runner.cc`）；Firefox 的 `NeedFlowControl`（`HttpChannelParent.cpp`，`network.http.send_window_size` 是 1024 KiB）；WebKit 的 `maximumBufferingTime`（`WebLoaderStrategy.cpp`）。[RFC 0203](../0203-process-boundary-roadmap/details.md) 的「載入」已經有的（data pipe 的大小、Firefox 的視窗、WebKit 收齊哪幾種）這裡只補細節。

### body 怎麼過去

| 項目 | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| 小的 body | 一律開 data pipe：`URLLoader::SendResponseToClient` 的 `OnReceiveResponse(head, pipe, cached_metadata)`，`cached_metadata` 從 network service 來時一定是空的；連空的 body 也給一條 pipe（`url_loader.mojom`：OnComplete 之前丟掉 pipe 就是取消）。沒有找到不 inline 的理由的註解 | 不跟著 `OnStartRequest` 送（只有 JS bytecode cache 的 alt-data 例外）；資料一塊（最多 128 KiB）一則 `OnTransportAndData`，走 PBackground | 不跟著 `DidReceiveResponse` 送；script、stylesheet、字型、JSON、文字在 Network process 收齊，載完之後一則 `DidReceiveData` 帶整個 body、再一則 `DidFinishResourceLoad`；圖片 500 ms 一批；文件、`fetch()`、XHR 一塊一則 |
| 位元組 | pipe 是共用記憶體（每條 pipe 開好整個容量、兩邊都 map；每次讀寫送一則 4 bytes 的控制訊息，`mojo/core/ipcz_driver/data_pipe.cc`）；桌面 64 位元 2 MiB，ChromeOS 和 32 位元 512 KiB（註解：OOM 和位址空間） | 訊息（128 KiB 一則） | 超過 4 KiB 的放共用記憶體（Cocoa、Windows 每一塊都複製進新的唯讀共用記憶體；Linux 整則訊息超過 4 KiB 放進 memfd） |
| 背壓 | pipe 滿了不讀 socket（`URLLoader::ReadMore`） | 1 MiB 的視窗，content 每消化 256 KiB 回報一次；`Content-Length` 小於 1 MiB、從 cache 讀的不做流量控制；回報要經過 main thread（PHttpChannel 在 main thread），main thread 忙的時候視窗用完、parent 暫停（推） | 沒有：`setDefersLoading` 之類是空的，Network process 照讀 |

### renderer 這一側誰讀、什麼時候交出去

| 種類 | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| script（classic、module） | 背景的 thread（`BackgroundResourceFetch`，預設開；每個 frame 一條 `ThreadPool` 的 sequence；GET、http(s) 或 blob、不是 keepalive）邊讀邊串流編譯，收完一個 task 交給 main（raw 的 `SegmentedBuffer`、解碼的文字、編譯的結果）。worker 不用它 | main thread 邊收邊解碼（`ScriptLoadHandler::OnIncrementalData`，沒有 retarget）；5 KB 以上的編譯在別的 thread | 收齊的整個 body 一則訊息到 main |
| 字型 | 背景的 thread 收齊（`DataPipeDrainer`），一個 task 交出去；OTS 在字型的 thread | retarget 到背景（STS 的 TaskQueue），收完在 main | 同 script |
| 圖片 | main thread 讀（`DataPipeBytesConsumer`、`ResponseBodyLoader`），每次可讀一個 task，一個 task 最多 1 MiB（`kMaxNumConsumedBytesInTask`） | retarget 到解碼的 IO thread（SVG 和 `data:` 留在 main） | 500 ms 一批到 main |
| stylesheet | main thread 讀，同圖片 | retarget 到背景，解析可以在背景開始 | 同 script |
| main thread 忙的時候 | script、字型不停；圖片、stylesheet 在 2 MiB 的 pipe 滿了之後停（推） | 超過 1 MiB 而做流量控制的都會停（回報經過 main thread）（推） | 不停（沒有背壓） |

### 同步的載入

| 項目 | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| main thread 的同步 XHR | `ResourceRequestSender::SendSync`：載入放在新開的一條 `ThreadPool` thread 上（`SyncLoadContext`），它讀 pipe、收齊之後叫醒一次；等的 thread 停在 `WaitableEvent`，不跑 task | 巢狀的 event loop（`SpinEventLoopUntil`，`nsAutoSyncOperation` 擋住輸入），資料照一般的 main thread 回呼來 | `PerformSynchronousLoad` 同步的 IPC，整個 body 放在回答裡（`Vector<uint8_t>`），等的時間沒有上限 |
| 轉址 | `SyncLoadContext` 停下來叫醒等的 thread，它做轉址的檢查，再叫它繼續 | 巢狀迴圈裡照一般的轉址走（每次經過 content 一來一回） | 全在 Network process |
| worker 的同步 XHR、`importScripts` | 同 main thread 的同步 XHR | worker 等在 `AutoSyncLoopHolder`，content 的 main thread 收齊（非同步地載入）再交給 worker | worker 的 run loop 轉著等，main thread 非同步地載入、一塊一塊交過去 |
| 期限 | 沒有（`TimeoutInterval` 預設是最大值）；worker 的 XHR 的 `timeout` 照用 | `xhr.timeout`，unload 期間強制 10 秒 | 沒有 |

### worker 的主 script

| Chromium | Firefox | WebKit |
| --- | --- | --- |
| Browser 的 `WorkerScriptFetcher` 跟著轉址、收到回應時把 head、body 的 data pipe 和還活著的 `URLLoader` 交給 renderer（`WorkerMainScriptLoadParams`）；renderer 的 `WorkerMainScriptLoader` 在 worker 的 thread 讀 pipe | worker 等著，content 的 main thread 載入、收齊 | 建它的文件載入（`WorkerScriptLoader`，一塊一塊來）；shared worker 由 Network process 叫一個 client 去載，結果再送給跑它的 process |

### 收齊時的上限

| 種類 | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| 一般 | 沒有（`Resource::AppendData`）；配置失敗時 renderer 當掉（推） | 讀到的配置都是 fallible 的，失敗時那個載入失敗（推：沒有查別處 infallible 的配置） | 沒有（Network process 的 `m_bufferedData` 也沒有） |
| script | `v8::String::kMaxLength`（64 位元約 2^29 個字元）以上丟「Source file too large.」，是 script 的錯誤、不是載入的錯誤 | 解碼照 32 位元的長度檢查；配置失敗是載入的錯誤（`error`，推） | 解碼配置失敗時是空的字串（推） |
| 字型 | 解開之後 128 MiB，超過時字型載入失敗 | OTS 的輸出 256 MiB | 沒有 |
| 圖片 | 編碼的大小沒有；解碼的尺寸溢位時解碼失敗 | 沒有總量；一邊 65,535 px，解碼失敗 | 2^29−1 個 pixel 以上解碼失敗 |
| XHR | 文字超過約 1 GiB 時默默清空；`arraybuffer` 配不到時是 null | 文字最多 `UINT32_MAX` 個 UTF-16 單位；配置失敗是網路錯誤（推） | — |

三家都沒有「renderer 收齊的 body 固定多大就失敗」的單一上限：Chromium 和 WebKit 靠各種類自己的上限和配置失敗，Firefox 靠 fallible 配置。

## 參考資料

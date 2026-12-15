# RFC 0217 的細節：data pipe 的位元組放進共用記憶體的 ring

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 今天的程式

2026-12-15，`main` 的 `b00791b2`（RFC 0215 做完時）。

一條跨 process 的 data pipe 兩邊各有一條同一個 process 裡的 pipe（`ipc::data_pipe`：一把鎖加一串 `Bytes`），中間的位元組是控制通道上的訊息（`crates/ipc/src/core/pipe.rs` 的開頭：「Mojo 的 data pipe 是共用記憶體裡的 ring；這裡管道的位元組是訊息」）：

| 訊息 | 內容 | 誰送 |
| --- | --- | --- |
| `PipeOpened` | 編號、容量 | 寫的一端，在帶著 `Consumer` 的那則訊息前面 |
| `PipeData` | 編號、一段位元組（最多 `MAX_PIPE_CHUNK`，64 KiB） | 寫的一端 |
| `PipeRead` | 編號、讀了多少 | 讀的一端，讀到容量的一半時（`ReadReport`） |
| `PipeEnded`、`PipeCancelled` | 編號 | 寫完的、不要了的一端 |

- **寫的一端**：Browser 的 IO thread 在迴圈的每一輪（`Endpoint::feed_pipes`）照額度（`core::credit::room`，Verus 證明過）從來源讀一段，編進 `PipeData`（`ipc::CopyToMessage`），通道把訊息放進 frame（`ipc::CopyToFrame`），寫進 socket（Linux、Windows）或 Mach 訊息（macOS）。
- **讀的一端**：renderer 的 IO thread 收到 `PipeData` 時 `Bytes::copy_from_slice`（`ipc::CopyFromMessage`），寫進 renderer 這一側的 pipe（`Producer::try_write`，滿了是壞訊息 `PipeOverrun`）；讀的一方（收齊的一方 `body_collector`、串流的 `fetch()`）讀出那些 `Bytes`，讀的量經過 `ReadObserver` 變成 `PipeRead`。
- **只有 Browser 開 pipe**：`Config::peer_may_open_pipes` 只在 Browser 那一端是 `false`（`crates/protocol/src/control_channel.rs`），renderer 開 pipe 是壞訊息。
- **`--single-process`**：兩端在同一個 process，pipe 是同一條，`Bytes` 原樣交過去，不複製。

一個跨 process、由 renderer 收齊的 body，每個位元組在使用者空間複製四次（放進訊息、放進 frame、讀出來、收齊時接成一塊），加上 kernel 的寫和讀兩次（Linux 和 Windows；macOS 的 Mach 訊息大的部分是 out-of-line）。RFC 0215 之前 Browser 收齊、一則訊息送，大的 body 走 region（收齊、放進 region、renderer 讀出來）是三次，沒有 kernel 的兩次。

region（`core::region`）今天的用法是「一塊一筆」：池子（`Pool`）裡的一塊放一筆資料，出去之後整塊不再寫，對方說讀完了（`Released`）才回到池子。用它的有兩種：`BigBuffer`（`protocol` 的欄位型別；codec 把 64 KiB 以上的放進一塊，收的一方解碼時複製出來、當場還）和 `SharedBuffer`（tile 的像素，compositor 直接畫在 region 裡，收的一方拿著那一塊，用完才還）。Browser 自己寫的 region 交給 renderer 的 handle 在三個平台上都只能讀（`crates/ipc/soundness.md` 的 K2）。Browser 給一個 renderer 建的 region 合計最多 64 MiB（`REGION_LIMIT`）。

## RFC 0215 驗收時量到的

`python3 scripts/bench.py ipc --against 506a95fc --runs 5`（2026-12-15，Linux，AMD Ryzen AI 9 HX 370，接電源；`506a95fc` 是 RFC 0215 之前的 `main`）。中位數和 95% 區間；吞吐量的三個 case 又量了一次。數字抄自 [RFC 0215 的進度](../0215-subresource-response-bodies/progress.md)的「`bench.py ipc`」。

| case | 單位 | 改之前 | 0215 之後 | 0215 之後的時間 ÷ 改之前的 |
| --- | --- | --- | --- | --- |
| `fetch-body` | MiB/s | 2909.1（2711.9–3047.6） | 2831.9（2666.7–2935.8） | 1.03 |
| `script`（8 MiB） | MiB/s | 952.4（919.5–987.7） | 1081.1（1039.0–1095.9） | 0.88 |
| `small-scripts` | µs | 177.2（174.0–179.5） | 177.0（175.5–179.0） | 1.00 |
| `medium-scripts`（48 個 256 KiB） | MiB/s | 1030.1（1000.0–1052.6） | 944.9（923.1–960.0） | 1.09 |
| `frame-round-trip` | µs | 30.1（29.6–31.0） | 30.6（30.0–31.0） | 1.02 |
| `cookie-round-trip` | µs | 12.1（11.9–12.4） | 12.2（12.0–12.6） | 1.00 |
| `cookie-round-trip-while-loading` | µs | 15.0（13.5–16.7） | 15.5（14.2–16.8） | 1.03 |
| `post-message` | MiB/s | 1561.0（1553.4–1584.2） | 1584.2（1576.4–1600.0） | 0.99 |

再量一次：`medium-scripts` 1034.5（1000.0–1052.6）對 983.6（960.0–991.7）；`script` 975.6（941.2–1000.0）對 1059.6（1025.6–1081.1）；`fetch-body` 2831.9（2758.6–2882.9）對 2612.3（2539.7–2782.6），重疊。

`perf`（使用者空間的 cycles，`medium-scripts` 每次 52 個 iteration，兩個版本各兩次）照 thread 分：

| thread | 改之前 | 0215 之後 |
| --- | --- | --- |
| Browser 的 IO thread（`Chrome_IOThread`） | 約 39M | 約 260M |
| renderer 的 IO thread（`Chrome_ChildIOT`） | 約 110M | 約 270M |
| renderer 的 main thread（`CrRendererMain`） | 約 1,570M | 約 1,690M（+7.6%） |
| network service 的 thread | 一樣 | 一樣 |

IO thread 多的大部分是 memmove：Browser 把 pipe 的位元組複製進送出去的 frame（`Endpoint::feed_pipes`），renderer 把收到的 frame 複製進這一側的 pipe（`Producer::try_write`）。renderer 的 main thread 多的分散在 UTF-8 的檢查、算行尾、memmove、配置這些地方，沒有單一的來源，原因沒有查到。

## 各瀏覽器的做法

2026-12-15 讀的原始碼（各自的 `main`，檔案列在「參考資料」）。

### Chromium

- **ring**（`mojo/core/ipcz_driver/data_pipe.cc`、`ring_buffer.h`）：`DataPipe::CreatePair` 建一塊和容量一樣大的共用記憶體（`base::UnsafeSharedMemoryRegion::Create(byte_capacity)`）、複製一份 handle，兩端各 map 一次，兩端都可寫。讀寫的位置（`RingBuffer::data_range_` 的 offset、size）每一端自己記，不在共用記憶體裡。控制訊息只有一個 `uint32_t`，經過一對 ipcz portal（`SendPeerUpdate`）：寫的一端寫了 n 個送 n，讀的一端收到就延長可讀的範圍（`ExtendDataRange`）；讀了 n 個送 n，寫的一端收到就放出那 n 個（`DiscardAll`）。0 不送；收到超過容量的，`ExtendDataRange` 回 `false`，`FlushUpdatesFromPeer` 不理它。兩階段的讀寫（`BeginWriteData`、`BeginReadData`）給的是指向共用記憶體的指標，只給到 ring 的尾端那一段。
- **network service 寫**（`services/network/url_loader.cc`、`public/cpp/net_adapters.cc`、`features.cc`）：每個回應開始時建一條 pipe，容量是 `GetDataPipeDefaultAllocationSize(kLargerSizeIfPossible)`（`loading_params.cc`：64 位元的桌面平台 2 MiB，ChromeOS 和 32 位元 512 KiB）。`ReadMore` 用 `NetToMojoPendingBuffer::BeginWrite` 拿 ring 的一段；`kStageNetToMojoBuffer` 預設開著：`net` 先讀進自己的 heap 暫存區，寫完才複製進 ring。所以 Chromium 的寫的一側也複製一次。為什麼有這個開關，原始碼沒寫。
- **renderer 讀**（`third_party/blink/renderer/platform/loader/fetch/data_pipe_bytes_consumer.cc`）：`BeginReadData` 拿到指向 ring 的那一段，交給 `ResponseBodyLoader`；之後 `Resource` append 進自己的 buffer 那一步是記得的，這次沒有讀。
- **上限**：pipe 的共用記憶體沒有預算。間接的上限是每個 process 同時進行中的請求最多 2,700 個（`network_context.h` 的 `kMaxOutstandingRequestsPerProcess`；`url_loader_factory.cc` 超過時回 `ERR_INSUFFICIENT_RESOURCES`），優先權低於 `MEDIUM` 的（圖片）`ResourceScheduler` 每個 client 10 個、每個 host 6 個（`resource_scheduler.cc`、`resource_scheduler_params_manager.cc`）。最多約 2,700 × 2 MiB。
- **建不出來**：`MojoCreateDataPipeIpcz` 配不到或 map 不了共用記憶體時回 `MOJO_RESULT_RESOURCE_EXHAUSTED`（`mojo/core/core_ipcz.cc`），`URLLoader` 以 `ERR_INSUFFICIENT_RESOURCES` 結束那個載入（`url_loader.cc`），沒有別的路。
- **沒有讀到的**：ipcz 送那 4 bytes 的方式（`parcel.h` 看得出 parcel 的資料可以放在兩邊共用的記憶體裡，每一則要不要系統呼叫沒有讀下去）；Blink 的 `Resource` append 那一步。

### Firefox

- **HTTP 的回應不走 ring**（`netwerk/protocol/http/PHttpBackgroundChannel.ipdl`、`HttpBackgroundChannelParent.cpp`、`HttpChannelParent.cpp`、`nsHttp.h`）：parent 的 `OnDataAvailable` 把讀到的讀成一個 `nsCString`（`NS_ReadInputStreamToString`），經過 `OnTransportAndData` 訊息送，每則最多 128 KiB（`SendDataInChunks` 的 `kCopyChunkSize`）。
- **大的那一則用新的共用記憶體**（`ipc/chromium/src/chrome/common/ipc_message_utils.h`、`.cc`、`ipc/glue/IPCMessageUtilsSpecializations.h`）：字串照 `WriteSequenceParam` 經過 `MessageBufferWriter`，超過 `kMessageBufferShmemThreshold`（64 KiB）時當場建一塊（`shared_memory::Create(full_len)`），建不出來時放回訊息裡。
- **流量控制**（`HttpChannelParent.cpp`、`nsHttpHandler.h`、`modules/libpref/init/all.js`、`StaticPrefList.yaml`）：窗口 `network.http.send_window_size` 是 1024 KiB，child 讀了送 `BytesRead`，窗口用完時 parent 暫停 channel。`Content-Length` 小於窗口的回應不控制；不知道長度的照樣控制（`network.http.flow_control_unknown_content_length`）。
- **Firefox 自己的 ring**（`ipc/glue/DataPipe.h`、`.cpp`、`InputStreamUtils.cpp`）：`DataPipe` 也是共用記憶體的 ring（預設容量 `kDefaultDataPipeCapacity`，64 KiB），讀了多少經過 port 回報；用在跨 process 送 `nsIInputStream`，HTTP 的回應不經過它。
- **沒有讀到的**：content process 從那塊共用記憶體讀出來時有沒有再複製、那塊交出去的 handle 是不是唯讀。

### WebKit

- **一段一則訊息**（`Source/WebKit/NetworkProcess/NetworkResourceLoader.cpp`、`WebProcess/Network/WebResourceLoader.messages.in`）：網路每交一段，`sendDidReceiveDataMessage` 送一則 `DidReceiveData(IPC::SharedBufferReference)`；有些載入帶 `maximumBufferingTime`，先湊一段時間（`bufferingTimerFired`）。這兩個檔裡看不到讀的一方回報讀了多少。
- **macOS 和 iOS 每則新建一塊共用記憶體**（`Platform/IPC/SharedBufferReference.cpp`、`.serialization.in`）：送的一方 `SharedMemory::copyBuffer`（複製一次），交出唯讀的 handle；收的一方 `unsafeBuffer()` 把 mapping 包成 `SharedBuffer`，不複製（第一段不到一頁時複製成一般的記憶體，`WebResourceLoader.cpp`）。
- **Linux 的 GTK 和 WPE**（`USE(UNIX_DOMAIN_SOCKETS)`）：`SharedBufferReference` 序列化的是 buffer 本身，放在訊息裡。
- **沒有讀到的**：GTK 和 WPE 上 buffer 放進訊息的細節；別的地方有沒有流量控制。

## 做法的比較

一個跨 process、由 renderer 收齊的 body，每個位元組在使用者空間複製幾次（不算 `net` 自己的）：

| 做法 | 複製 | kernel | 每 64 KiB 多的訊息 | 要新做的 |
| --- | --- | --- | --- | --- |
| 今天 | 4（放進訊息、放進 frame、讀出來、收齊） | 2 | `PipeData`（帶位元組）、`PipeRead` | |
| RFC 0215 之前 | 3（收齊、放進 region、讀出來） | 0 | | |
| A：每段借池子的一塊 region | 3（放進 region、讀出來、收齊） | 0 | `PipeData`（編號和長度）、`Released`、`PipeRead` | 幾乎沒有：`Pool::put`、`copy_out`、`fit` |
| B-1：每條 pipe 一塊 region 當 ring，renderer 的 IO thread 複製成 `Bytes` | 3（寫進 ring、讀出來、收齊） | 0 | `PipeData`（只帶數量）、`PipeRead` | ring 的算術和寫法、每條 pipe 的 region |
| B-2：同 B-1，讀的一方直接從 ring 複製到要去的地方 | 2（寫進 ring、收齊時讀出來） | 0 | 同 B-1 | B-1 的全部，加上 `Consumer` 的另一種讀法 |
| C：不用共用記憶體，直接編進 frame、收的一側不複製就拿走 | 2（放進 frame、收齊） | 2 | 同今天 | `core::frame`、`channel` 和每個平台讀的緩衝區（macOS 的 Mach 訊息的記憶體是平台的，不一定做得到） |

A 是 Firefox 和 WebKit（macOS）的形狀，差在 machopo 的池子重複用；B 是 Chromium 的形狀，也是 Firefox 的 `DataPipe`。

## ring 的大小和上限

ring 照長度建時，知道長度的 body 用剛好放得下的 region 大小（`class_len`：64 KiB 起每次加倍，最多到容量），不知道的（沒有 `Content-Length`、壓縮過的）用整個容量。「小 body」是 64 KiB 以下的。

| | ring 多大 | 容量 | 上限 | 同時幾條才失敗：小 body | 不知道長度或大的 | 一個 renderer 最多留的 |
| --- | --- | --- | --- | --- | --- | --- |
| P1 | 一律等於容量 | 512 KiB | 32 MiB | 64 | 64 | 32 MiB |
| P2 | 照長度 | 512 KiB | 64 MiB | 1,024 | 128 | 64 MiB |
| P3 | 照長度 | 2 MiB | 64 MiB | 1,024 | 32 | 64 MiB |
| P4 | 照長度 | 2 MiB | 256 MiB | 4,096 | 128 | 256 MiB |
| P5（Chromium） | 一律等於容量，限條數 | 2 MiB | 2,700 條 | 2,700 | 2,700 | 約 5.3 GiB |

上面是第 1 段開始前比較的五種（`README.md` 的第 7 條）。第 13 條改成用完會縮之後：

| | ring 多大 | 容量 | 上限 | 同時幾條才失敗：小 body | 不知道長度或大的 | 長期留的 |
| --- | --- | --- | --- | --- | --- | --- |
| 第 13 條 | 照長度 | 512 KiB | 256 MiB | 4,096 | 512 | 正在用的 + 8 MiB 備用 |

machopo 沒有「一個 renderer 同時進行中的載入數」的上限（`docs/limitations.md` 的「網路」），也沒有每個 host 6 條連線的限制，所以同時開著的 pipe 的條數由頁面決定；這是 P1 在圖片多的頁面上會失敗的原因。ring 用完留著重複用，所以「最多留的」也是 Browser 長期替那個 renderer 留著的量；Windows 建 region 時就預訂整塊。

## 只長不縮的

2026-12-15 從 `crates/ipc/src` 逐項列出會長的東西（`endpoint.rs`、`core/` 底下每個 struct 的欄位、`data_pipe.rs`、`shared_buffer.rs`、三個平台讀寫的 buffer），看它會不會縮回來。都是讀程式得到的，沒有跑過。`ipc` 以上的佇列（Browser 的 IO thread 交給 UI thread、`net`、Viz 的，port router）不在這裡：那是 RFC 0203 路線圖的 C2。

| | 是什麼 | 最多停在多少 | 什麼時候放掉 | 這份 |
| --- | --- | --- | --- | --- |
| 1 | Browser 寫給 renderer 的 region 池（`BigBuffer`：`history.state`、IndexedDB 的值、剪貼簿……） | 每個 renderer 64 MiB（`REGION_LIMIT`），兩邊都 map 著 | renderer 結束 | 之後的可能（第 14 條） |
| 2 | renderer 寫給 Browser 的 region 池（`BigBuffer` 和 tile 的 `PixelBuffer` 共用；Browser 建、renderer 寫） | 每個 renderer 64 MiB（`peer_region_limit`） | renderer 結束 | 之後的可能（第 14 條） |
| 3 | renderer 之間的 lane（`postMessage` 的大內容），和 2 共用額度 | 同上 | 那一對其中一個結束（`LaneClosed`） | 之後的可能（第 14 條） |
| 4 | `endpoint` 編碼訊息的 buffer（`Out.scratch`，每次 `clear()`） | 這一端編過最大的一則，最多 128 MiB | 通道結束 | 之後的可能（第 14 條：用完就放在 1a 量過，`post-message` 變慢） |
| 5 | `core::frame` 接起分段的 buffer（`Decoder.partial`，接完 `drain()`）：一則比一次讀到的多（Linux 一次讀 256 KiB）就分段 | 收過最大的一則分段的，最多 128 MiB | 通道結束 | 之後的可能（同上） |
| 6 | `core::channel` 送出的佇列的格子（`VecDeque<Pending>`，`pop_front`）：對方不讀時排著的訊息，每則一格 56 bytes | 排過最多的則數；最壞是每則 20 bytes 的訊息排滿 256 MiB，約 1,300 萬格、750 MB | 通道結束 | 不改：只在 renderer 不讀時排得起來，排滿就關掉通道、跟著放掉；要留到幾百 MB 得刻意排上千萬則小訊息。記在 `docs/limitations.md` 的「隔離」 |
| 7 | 同一個 process 裡的 data pipe 的格子（`VecDeque<Bytes>`，每段一格 32 bytes） | 那條 pipe 排過最多的段數 | pipe 關掉 | 不改：只活到 pipe 關掉 |

已經會縮、或大小固定的：送出時組 frame 的 buffer（`core::channel` 的 `scratch`，超過 `SCRATCH_KEPT`（64 KiB）的用完就丟，測試 `a_large_messages_buffer_isnt_kept`）；三個平台讀的 buffer（Linux 256 KiB、Windows `RECORD_MAX`、macOS inline 64 KiB，大小固定）；同一個 process 裡的 data pipe 的位元組（讀完的那段就放掉）；pipe、lane、region 的表（只記編號，留下的容量幾 KiB）；pipe、region 的編號（只增不減是刻意的：認得出過期的訊息）。

6 另外一點：排著的時候實際用的比算的多。佇列的上限（256 MiB）算的是 frame 的位元組，每則另有 56 bytes 的格子和一次配置，全是小訊息時實際用的是算的兩三倍。

## 參考資料

2026-12-15 讀的（GitHub 上的鏡像，`main`）：

- Chromium（`chromium/chromium`）：`mojo/core/ipcz_driver/data_pipe.cc`、`data_pipe.h`、`ring_buffer.cc`、`ring_buffer.h`；`mojo/core/core_ipcz.cc`；`services/network/url_loader.cc`、`url_loader_factory.cc`、`network_context.h`、`network_context.cc`；`services/network/public/cpp/net_adapters.cc`、`net_adapters.h`、`features.cc`、`loading_params.cc`；`services/network/resource_scheduler/resource_scheduler.cc`、`resource_scheduler_params_manager.cc`；`third_party/blink/renderer/platform/loader/fetch/data_pipe_bytes_consumer.cc`、`response_body_loader.cc`；`third_party/ipcz/src/ipcz/parcel.h`。
- Firefox（`mozilla-firefox/firefox`）：`ipc/glue/DataPipe.h`、`DataPipe.cpp`、`InputStreamUtils.cpp`、`IPCMessageUtilsSpecializations.h`；`ipc/chromium/src/chrome/common/ipc_message_utils.h`、`ipc_message_utils.cc`；`netwerk/protocol/http/PHttpBackgroundChannel.ipdl`、`HttpBackgroundChannelParent.cpp`、`HttpChannelParent.cpp`、`nsHttp.h`、`nsHttpHandler.h`；`modules/libpref/init/all.js`、`StaticPrefList.yaml`。
- WebKit（`WebKit/WebKit`）：`Source/WebKit/NetworkProcess/NetworkResourceLoader.cpp`；`Source/WebKit/Platform/IPC/SharedBufferReference.cpp`、`SharedBufferReference.h`、`SharedBufferReference.serialization.in`；`Source/WebKit/WebProcess/Network/WebResourceLoader.cpp`、`WebResourceLoader.messages.in`。

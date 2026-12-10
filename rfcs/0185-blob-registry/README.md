# RFC 0185：`BlobRegistry`（Browser 側跨行程 Blob 儲存與串流讀取底座）

- 開始日期：2026-12-10
- 狀態：✅ 已完成（2026-12-10）
- 細節：無
- 進度：`progress.md`

## 摘要

建立掛載於 [storage_partition.rs](../../crates/browser/src/storage_partition.rs) 下的 Browser 側 `BlobStorageContext`／`BlobRegistry` 底座（對應 Chromium 的 `//storage/browser/blob`），提供不可變跨行程 Blob 身份（`BlobId`）、per-`RendererId` capability 引用計數與 Browser 內部 RAII `BlobLease`、建構時自動展平的不可變扁平 `Arc<[BlobItem]>`（涵蓋記憶體 `Bytes` 與預留給磁碟外部檔／active lease 的 `File` 變體）、以及經由 `ipc::data_pipe` 執行的非同步背壓串流讀取。共用 wire 型別置於 `protocol::blob`，Browser 側核心新建獨立小型 workspace crate `blob_storage`（列入 `BROWSER_SIDE`、純 safe Rust、零新增 `unsafe`、零新外部 crate、開啟無 panic clippy lints）；renderer 端擴充 [blob.rs](../../crates/dom/src/blob.rs) 的 `dom::BlobData` 支援 `InMemory`（純本地延遲註冊）與 `Remote { handle, range }`（本地零 IPC `slice()`）兩種 backing，並將既有 6 處 `dom_api` 消費者全面接通為全非同步串流或 Browser 側直讀（零 `ReadBlobSync` 同步 IPC）。本 RFC 不直接暴露新 WebIDL 介面（`dom_wasm` WIT 零擴張），完成後緊接於下一份 RFC 建構 `Blob`/`File` structured clone 與 IndexedDB 外部 blob 儲存／GC；與排程中的 [RFC 0181](../0181-paint-cull-rect/README.md)（paint cull rect）及 [RFC 0184](../0184-pointer-events/README.md)（Pointer Events 滑鼠核心）無核心檔案重疊。

## 動機

目前 machopo 的 IPC 已具備 `BigBuffer`、`SharedBuffer`／`RelayBuffer`（`ipc::core::region` 共用記憶體池）、`ipc::data_pipe` 與單向 `ipc::file::ReadOnlyFile`（每則訊息上限 16 個 handle）等傳輸原語，但缺少「跨行程不可變 `Blob` 物件的身份、授權與生命週期管理」：

1. **現況限制**：一般的 `Blob`／`File` 完全留在建立它的 renderer 記憶體內（[blob.rs](../../crates/dom/src/blob.rs) 以 `Arc<[u8]>` + `range` 持有）；唯有呼叫 `URL.createObjectURL(blob)` 時才把整份 `bytes: BigBuffer` 複製到 [net/src/blob.rs](../../crates/net/src/blob.rs) 的 `BlobUrlRegistry`。所有 `dom_api` 消費者皆同步呼叫 `BlobData::bytes() -> &[u8]`。
2. **後續功能共同底座**：若只靠 by-value IPC 搬運 `Blob` bytes，後續實作 IndexedDB 外部大檔（承接 [RFC 0182](../0182-indexeddb/README.md) 的 `records.row_id`）、`<input type=file>` 選取使用者本機大檔、`Blob.stream()`（Web Streams）、`Cache API`／`ServiceWorker` 或 `<video>` Range 讀取時，都會面臨跨行程重複複製、renderer 記憶體實體化撞 64 MiB／128 MiB 上限，以及無法在 sandbox 內安全切片讀取本機／外部檔的問題。
3. **不依賴 Web Streams**：跨行程串流直接重用 Rust 層的 `ipc::data_pipe`（見 [ipc README](../../crates/ipc/README.md)），不需等待 JS `ReadableStream`；且目前全 repo 實質讀取 `BlobData` 位元組的 `dom_api` 模組僅有 6 處（[blob.rs](../../crates/dom_api/src/blob.rs)、[file_reader.rs](../../crates/dom_api/src/file_reader.rs)、[canvas.rs](../../crates/dom_api/src/canvas.rs)、[url.rs](../../crates/dom_api/src/url.rs)、[body.rs](../../crates/dom_api/src/body.rs)、[form_data.rs](../../crates/dom_api/src/form_data.rs)），改造面集中。

**目標**（決定方案 A、`0-1A`、`0-2A`、`0-3A`、`0-4A`）：

- 於 `protocol::blob` 定義跨行程純資料 wire 型別；於獨立 workspace crate `blob_storage`（零新外部 crate、純 safe Rust、無 panic clippy lints、列入 `BROWSER_SIDE`）實作 `BlobStorageContext`、`BlobId`、RAII `BlobLease`、per-`RendererId` capability 持有帳本與 `forget_renderer` O(N) 斷線清理、不可變扁平 `Arc<[BlobItem]>`（`Bytes` 與 `File { path, offset, len, expected_file_size, lease }`）、註冊時展平與防禦上限（單 blob 最多 `4_096` 段、邏輯總長上限 `2^53 - 1`、單次 inline 上傳上限 `64 MiB`、每 `StoragePartition` 記憶體型 `Bytes` 配額上限 `256 MiB`）、`Broken` 狀態，以及背景讀取執行緒串流至 `ipc::data_pipe::Producer`（支援任意 byte range 與 `close()`／`closed_by(deadline)` 優雅關閉）。
- 掛載 `BlobStorageContext` 於 `StoragePartition`；`IoThreadHost` 直接處理註冊、讀取、釋放與斷線清理（不繞經 Browser UI thread），worker 讀取回應直接 `post_to_worker` 繞過 renderer main thread。
- 擴充 `dom::BlobData` 支援 `InMemory`（純本地建立不發 IPC）與 `Remote { handle, range }`（快取不可變 `size: u64`、`type_: String`、`file: Option<FileInfo>`；本地零 IPC `slice()`；混合 `Remote` part 建構 composite `Blob` 時採非同步 fire-and-forget `RegisterBlob`，零同步 IPC）。
- 全面接通 6 處 `dom_api` 消費者：`blob.rs`、`file_reader.rs`（含 `abort()` drop `Consumer` 中止讀取）與 `canvas.rs`（`createImageBitmap`）非同步讀取 `ipc::data_pipe::Consumer`；`url.rs` 與 `net::BlobUrlRegistry` 對 `Remote` blob 直接透過 `BlobLease` 串流（支援 single `Range` `206`，不搬回 renderer）；`body.rs` 與 `form_data.rs`（服務 `request.rs`、`response.rs`、`xhr.rs`［含同步 XHR］與 `forms.rs`）擴充為結構化片段 `Bytes | RemoteBlob`，上傳時由 Browser 直接換成 `BlobLease` 串流送出，全程不新增 `ReadBlobSync` 同步 IPC。
- 跨 origin `postMessage` 的 capability 語意由 per-`RendererId` 持有帳本支援（不綁死 `StorageKey`），且猜測他行程 `BlobId` 或超額 `DropBlob` 一律拒絕（`BadMessage`），無法存取或提早釋放他人資料。

**不在範圍內**（留待下一份或後續 RFC）：

- `Blob`/`File` 的 `structuredClone()`、`postMessage()`、`TransferableMessage`、`history.pushState`/`replaceState`、`Performance.mark`/`measure` `detail` 序列化，以及 IndexedDB schema v2 外部 blob 檔與 active lease 整合（緊接由下一份獨立 RFC 直接建構於本底座之上）。
- `FileList` 介面、`<input type=file>` 本機檔案選取器與 `Blob.stream()`（Web Streams）。
- `BlobMemoryController` 超過記憶體水位時的自動 spill-to-disk 暫存檔換頁，與跨 origin quota／eviction。
- Renderer 端上傳超過 `64 MiB` 單次記憶體 `Bytes` part 的串流註冊通道（`RegisterBlobStream`；`BlobItem::File` 本身已採 `u64` 範圍支援大於 `64 MiB`）。
- `dom_wasm` WIT 介面擴充（零 WebIDL／WIT 變動）。

**相關現況文件**：

- 本 RFC 完成後更新 [docs/architecture.md](../../docs/architecture.md)（新增 `protocol::blob` 與 `blob_storage` crate 列及 `StoragePartition`／`IoThreadHost` 串流說明），並新增 `blob_storage` crate README；若有任何僅靠審查守住的邊界同步記入 [docs/test-gaps.md](../../docs/test-gaps.md)。既有網頁可見功能與 [docs/limitations.md](../../docs/limitations.md) 中 `Blob`/`File` structured clone 限制將於下一份 RFC 完成時解除。

## 設計概要

- **對網頁腳本**：現有純記憶體建立與操作的 `Blob`／`File` 行為與零 IPC 成本完全不變；當物件背後是 Browser 託管的 `Remote` blob（本 RFC 以測試注入涵蓋 `Bytes` 與 `File` backing；下一份 RFC 由 IndexedDB 與跨行程 `postMessage` 產生）時，`size`/`type`/`name`/`lastModified` 與 `slice()` 皆立即可用且零 IPC，`text()`/`arrayBuffer()`/`bytes()`、`FileReader`（含 `abort()`）與 `createImageBitmap()` 以 `ipc::data_pipe` 非同步串流讀取，`URL.createObjectURL()`、`fetch()`、`XMLHttpRequest` 與 `FormData`／`<form>` 送出則由 Browser 端直接透過 `BlobLease` 讀取，不把大檔繞回 renderer。
- **對 Browser 側模組**：`StoragePartition::blobs()` 暴露 `BlobStorageContext`。後續 IndexedDB、`<input type=file>` 等只需呼叫內部 API 註冊 `BlobItem::File`（附帶自訂 RAII `Arc<dyn Any + Send + Sync>` lease，例如 IndexedDB active reader guard），取得 `BlobLease` 或直接匯入目標 `RendererId` 的 capability 帳本即可；當所有 renderer 引用、`BlobUrlRegistry`、進行中讀取與 Browser 內部 `BlobLease` 全部釋放後，底層 lease 自動 `Drop` 觸發外部檔回收。

## 詳細設計

### 1. 第 1 段：`protocol::blob` 與 `blob_storage` 核心（決定 `1-1A`、`1-2A`、`1-3A'`）

- **Wire 型別與 `WireBlobId` 命名空間（`1-1A`）**：於 `protocol::blob` 定義常數（`MAX_BLOB_ITEMS = 4_096`、`MAX_BLOB_BYTE_LENGTH = 2^53 - 1`、`MAX_INLINE_BLOB_UPLOAD_BYTES = 64 MiB`、`DEFAULT_PARTITION_MEMORY_BUDGET_BYTES = 256 MiB`、`MAX_CONCURRENT_READS_PER_RENDERER = 64`、`BLOB_PIPE_CAPACITY_BYTES = 512 KiB`、`BLOB_READ_CHUNK_BYTES = 64 KiB`）、`WireBlobId::{Host(u64), Client(u64)}`（`0` 為無效保留值）、`BlobPartWire::{Data(BigBuffer), Blob { id, offset, len }}`、`BlobError` 與 `inline_bytes_total`。
- **核心狀態機與 capability 帳本（`0-2A`、`1-1A`）**：
  - `BlobStorageContext` 以 `Arc<Mutex<State>>` 管理 `entries: HashMap<BlobId, BlobEntry>`、`renderers: HashMap<RendererId, RendererTable>` 與全 partition 記憶體型 `total_memory_bytes: u64`。
  - 每個 `RendererTable` 分開存放 `host_refs: HashMap<BlobId, u64>`（由 `export_to_renderer` 匯出，僅能以 `WireBlobId::Host` 操作）與 `client_aliases: HashMap<u64, BlobId>`（由 `register_from_renderer` 綁定，每筆各自持有 1 份 ref，僅能以 `WireBlobId::Client` 操作；`DropBlob` 移除後釋放 alias 避免長壽命分頁無界累積），徹底防止同一 `BlobId` 同時以 `Client` 與 `Host` 存在於同 renderer 時互相誤扣。
  - `BlobEntry` 僅記錄單一 `total_refs: u64`（所有 `BlobLease`、`host_refs` 計數與 `client_aliases` 條目總和）及 `state: Ready { items: Arc<[BlobItem]>, logical_len: u64, memory_bytes: u64 } | Broken { logical_len: u64, error: BlobError }`（`Broken` 仍保留 `logical_len` 以驗證後續切片邊界，佔 0 backing bytes）。
  - `BlobLease` 為 Browser 內部 RAII handle；所有回收的 `Arc<[BlobItem]>` 一律在釋放 `MutexGuard` **之後**才 `Drop`，避免外部檔 lease 析構造成鎖重入或死鎖。
  - 註冊含既有 `BlobId` 切片的 composite blob 時，先核對 `client_id != 0`、無活躍重複 `client_id`、inline `Bytes` 總和 `<= 64 MiB`、每個來源 `WireBlobId` 均合法且屬該 `RendererId`，以及 `offset + len <= source.logical_len`（違規回傳 `CapabilityError` 供 `browser` 判 `BadMessage`）；若 `state.closed`、任一來源為 `Broken`、`logical_len > 2^53 - 1`、展平後段數 `> 4_096` 或保守累計之 `Bytes` 超過 `256 MiB` 分區配額，則建立 `Broken` entry（佔 0 bytes，避免殺掉合法觸頂的 renderer）。
- **串流讀取與共用 runtime 優雅關閉（`1-2A`、`1-3A'`）**：
  - `net` 不直接依賴 `blob_storage`（第 3 段才於 `net` 定義窄 trait）。`BlobStorageContext::new(runtime: tokio::runtime::Handle)` 採依賴注入（第 2 段接上 `NetworkContext::runtime_handle()`，不新增額外 runtime 或常駐執行緒），內部以 `tokio::sync::Semaphore(4)` 限制同時 `spawn_blocking` 讀檔數，且永不呼叫 `block_on`。
  - `read_range`／`read_range_for_renderer`（後者另受每 renderer `64` 條併發讀取上限約束）於 `closed`、`Broken` 或越界時直接回 `Err`；合法且 `len == 0` 直接回傳已關閉空 pipe（`expected_len = 0`，不觸碰磁碟、不 spawn task）；`len > 0` 回傳 `BlobReadStream { expected_len, consumer }`（`512 KiB` 容量），`runtime.spawn` 一律在**釋放 `MutexGuard` 後**呼叫以避免對已關閉 runtime spawn 同步 drop future 造成鎖重入死鎖。
  - 背景 task 依序以 `64 KiB` chunk 零複製切片寫出 `Bytes`，或於 `Semaphore` 保護下以單 chunk `spawn_blocking` 讀取 `File`（開檔驗證 `metadata().len() == expected_file_size`、讀取前檢查 `cancelled: AtomicBool`、於取得下一塊前先釋放 semaphore permit 避免慢速 consumer 佔住讀檔名額、最後一塊返回前再核對一次 `expected_file_size`）。任何開檔失敗、大小不符、I/O 錯誤或提前 EOF 立即中止並 drop `Producer`，收端以 `received == expected_len` 嚴格判別完整成功與 `NotReadable`。
  - `Arc<ActiveTaskGuard>` 同時持有於外層 async future 與內層 `spawn_blocking` closure；`close()` 設定 `closed = true` 並對所有待登記／進行中 task 置位 `cancelled` 與呼叫 `abort()`，`forget_renderer(r)` 亦同步中止該 renderer 進行中的所有讀取，`closed_by(deadline)` 於 `Condvar` 等待 `active_tasks_live == 0`。

### 2. 第 2 段：IPC 接線與 `dom::BlobData` `Remote` backing（決定 `2-1A`、`2-2A`）

- **`NetworkContext::runtime_handle()` 與關機順序（`2-1A`）**：於 `crates/net/src/lib.rs` 的 `NetworkContext::start` 以 `std::sync::mpsc::sync_channel(1)` 同步取得 `NetworkService` 執行緒建好的 `tokio::runtime::Handle`（失敗回傳 `io::Error::other`），提供 `pub fn runtime_handle(&self) -> tokio::runtime::Handle`。`StoragePartition` 持有 `blobs: BlobStorageContext::new(network.runtime_handle())`，於 `StoragePartition::close()` 最先呼叫 `self.blobs.close()` 並於 `closed_by` 最先等待 `self.blobs.closed_by(deadline)`（確保外部檔讀取 handle 在關庫前優先釋放）。
- **IPC 封裝與 `IoThreadHost`（`2-2A`）**：
  - 於 `crates/protocol/src/blob.rs` 新增 `BlobHostRequest::{Register { client_id, parts }, Read { request_id, worker, id, offset, len }, Drop { id }}` 與 `BlobClientEvent::ReadStarted { request_id, result: Result<u64, BlobError>, pipe: Option<ipc::data_pipe::Consumer> }`；於 `RendererHostMsg`／`RendererMsg` 各新增單一封裝 variant `Blob`。
  - `IoThreadHost` 直接處理 `RendererHostMsg::Blob`（不繞經 UI thread）：`CapabilityError` 一律上報 `BadMessageReason::InvalidBlobRequest`；`Read` 若帶有 `worker: Some(token)` 且 `lookup_worker` 查無活著的 worker，直接回覆 `Err(BlobError::ShuttingDown)`（不開 pipe、不佔讀檔名額）；`on_peer_gone` 呼叫 `self.blobs.forget_renderer(RendererId(self.renderer_id))` 釋放該 renderer 全部 grant 並中止進行中讀取。`ForgetStorageAreas` 不清理 process 級 blob capabilities。
  - Renderer 端於 `task_queue::RendererSender::send` 將 `RendererMsg::Blob { worker: Some(worker), .. }` 直接 `post_to_worker` 繞過主執行緒，`render_thread` 與 `worker_thread` 各自透過 `PendingBlobReads` 派發 `ReadStarted`。
- **`dom::BlobData` `Remote` backing（`2-2A`，零新增 `GcObject`、零 `protocol` 依賴）**：
  - `crates/dom/src/blob.rs` 新增 `RemoteBlobId::{Host(u64), Client(u64)}`、`RemoteBlobPart::{Data(Vec<u8>), Blob { id, offset, len }}`、`RemoteBlobTransport: Send + Sync` 與 `RemoteBlob(Arc<RemoteBlobInner>)`（最後一個引用於任意執行緒 `Drop` 時直接經行程級有序 `BrowserSender` 送出 `Drop { id }`，不回彈建立執行緒）；`BlobData` 改持 `size: u64`、`type_: String`、`file: Option<FileInfo>` 與 `BlobBacking::{InMemory, Remote { handle, range }, Broken}`。
  - `dom::BlobData::slice(start: u64, end: u64, type_)` 純本地裁剪 `range`（零 IPC；`Remote` 的 0-byte 切片轉為空 `InMemory` 以避免不必要地釘住遠端 lease，`Broken` 的 0-byte 切片維持 `Broken` 保留錯誤語意）。
  - `dom::BlobData::compose` 維持純 `InMemory` 零 IPC 快路徑；一旦含 `Remote` part，先合併相鄰純文字／bytes part，若含 `Broken` part、混用不同 transport、inline bytes 超出 `64 MiB` 或總長超過 `2^53 - 1` 則於本地直接回傳 `BlobBacking::Broken`（零 IPC，避免誤觸 `BadMessage`），否則於構造返回前同步透過 `RemoteBlobTransport::register_composite`（使用共用單調 `AtomicSequenceNumber<u64>`）入列 `Register` 確保 FIFO 嚴格先於後續 `Read`／composite 引用／`Drop`。
  - `crates/dom_api/src/blob.rs` 的 `construct`、`size` 與 `slice` 改接 `u64` 長度與 `BlobData::compose`；其餘 6 處讀 bytes 消費者先保留對 `InMemory` 的原行為，待第 3 段全面切至非同步 `ipc::data_pipe` 與 `BodyPart`。

### 3. 第 3 段：既有 6 處 `dom_api` 消費者接線與驗證（決定 `3-1A`、`3-2A`）

- **結構化上傳 body 與 `net::BlobSource`（`3-1A`）**：
  - 於 `protocol::network` 新增 `RequestBodyPart::{Data(BigBuffer), Blob { id: WireBlobId, offset: u64, len: u64 }}`（沿用 `Data` 命名對齊 `BlobPartWire` 並符合 `sanity.py boundary`），供 `ResourceRequest` 與 `PostData` 攜帶零複製遠端 Blob 片段（inline 總量上限維持 `64 MiB`）。
  - 於 `net` 定義狹窄 `BlobSource: Send + Sync` trait（回報邏輯長度與 `open_range(offset, len) -> Result<ipc::data_pipe::Consumer, BlobError>`），維持 `net` 不依賴 `blob_storage`；`browser` 包裝 `BlobLease` 並於 `IoThreadHost`（子資源與 `blob:` URL）或導覽送出前驗證 capability 轉換為 `Arc<dyn net::BlobSource>`。
  - `NavigationController` 對純 inline `PostData` 維持 `<= MAX_HISTORY_POST_BODY_BYTES`（`4 MiB`）保留供 reload／back-forward 重送；凡含任何 `Blob` 段落之 `POST`，當次完整串流送出但不留存於 `FrameNavigationEntry`（重播降級為 `GET`），避免歷史條目長期釘住分區記憶體預算或外部檔 `BlobLease`。
- **測試專用 `Remote` blob 注入點（`3-2A`）**：
  - 僅於 `web_tests` 啟用：Browser 側透過 `StoragePartition`／測試設定預先登記具名 `(BlobLease, size, mime_type)` fixture 表（renderer 不得傳入檔案路徑）。
  - `Window` 與 worker 在 `RendererFlags::web_tests == true` 時沿用既有 `testRunner` 暴露非同步 `testRunner.createTestRemoteBlob(name) -> Promise<Blob>`；`IoThreadHost` 查表後執行 `export_to_renderer` 回傳真實 `WireBlobId::Host(id)`、`size` 與 `type_`（與日後正式來源同路徑），非 `web_tests` 模式收到該請求直接回 `BadMessageReason::InvalidBlobRequest`。
- [blob.rs](../../crates/dom_api/src/blob.rs)（`text()`/`arrayBuffer()`/`bytes()`）、[file_reader.rs](../../crates/dom_api/src/file_reader.rs)（含 `progress` 與 `abort()` 立即 drop `Consumer`）與 [canvas.rs](../../crates/dom_api/src/canvas.rs)（`createImageBitmap`）對 `Remote` blob 非同步消費 `ipc::data_pipe::Consumer`。
- [url.rs](../../crates/dom_api/src/url.rs) 與 [net/src/blob.rs](../../crates/net/src/blob.rs) 對 `Remote` blob 直接以 `(id, range)` 換取 `Arc<dyn net::BlobSource>` 串流回應（保留既有 single `Range` `206` 與雙階段 revoke／forget 語意）。
- [body.rs](../../crates/dom_api/src/body.rs) 與 [form_data.rs](../../crates/dom_api/src/form_data.rs) 擴充為結構化片段清單 `Bytes(Arc<[u8]>) | RemoteBlob { handle, range }`，連通 `request.rs`、`response.rs`、`xhr.rs`（含非同步與同步 `XHR.send`）與 `forms.rs`；網路／表單上傳於 Browser 驗證 capability 換成 `Arc<dyn net::BlobSource>` 後直接在 Browser／`net` 側串流送出，`new Response(remoteBlob).blob()` 零複製零 IPC 回傳新 `Blob`。

### 測試

- **第 1 段**：`blob_storage` 單元／整合測試（`Bytes` 與真實暫存 `File` slice 註冊、多層 composite 展平、父 `BlobId` 提前 `Drop` 不影響子 blob、跨區段 range 讀取、背壓與 `Consumer` 提前 drop 取消、越權 `RendererId` 拒絕、超額 `DropBlob` 拒絕、RAII `BlobLease` 觸發外部檔 lease `Drop`、`forget_renderer` O(N) 回收、`MAX_BLOB_ITEMS`／`2^53 - 1`／`256 MiB` 配額轉 `Broken`、`expected_file_size` 不符／缺檔／截斷偵測、`closed_by` deadline shutdown），加上 mutation test。
- **第 2 段**：`browser` `IoThreadHost` capability／`BadMessage`／`forget_renderer` 測試，renderer 主執行緒與 worker 路由、`slice()` 零 IPC、composite `new Blob([...])` FIFO 排序與 `Arc` guard 釋放測試，加上 mutation test。
- **第 3 段**：`shell` 端對端測試（透過測試專用掛勾注入 `Bytes` 與暫存 `File` backing 的 `Remote` blob，驗證 `Window` 與 worker 的 `Blob.text()`/`arrayBuffer()`/`bytes()`、`slice()`、composite `new Blob([remote, "!"])`、`FileReader` 進度與 `abort()`、`createImageBitmap(remote)`、`URL.createObjectURL(remote)` 含 `206 Range`、`fetch(POST)`、async／sync `XHR.send`、含 `Remote` blob 的 `FormData` 與 `new Response(remote).blob()`／`.text()`、`Broken` blob 回報錯誤與 `File` 截斷不誤認成功），回歸既有 `FileAPI/`、`fetch/`、`xhr/`、`form-submission-0/` 測試，加上 mutation test。
- **既有行為無視覺變動**：本 RFC 屬內部儲存與串流底座，不新增網頁可見 UI；既有 `about:demo` 與 `indexed-db`／`xhr`／`form-submit` 情境作為回歸檢查。

### 分階段

1. **第 1 段**：`protocol::blob` ＋ 獨立 `blob_storage` crate（狀態機、capability 帳本、`BlobLease`、展平與配額、背景串流讀取執行緒）與突變測試。
2. **第 2 段**：`StoragePartition`／`IoThreadHost`／worker IPC 路由與 `dom::BlobData` `Remote` backing（含本地 `slice()` 與 composite 註冊）與突變測試。
3. **第 3 段**：6 處既有 `dom_api` 消費者（`blob.rs`、`file_reader.rs`、`canvas.rs`、`url.rs`、`body.rs`、`form_data.rs`）全面接通、端對端整合與突變測試，以及文件定稿。

## 缺點

- **新增內部 workspace crate 與跨層 body 型別**：`Cargo.lock` 增加一條內部 `blob_storage` 紀錄（無外部依賴）；`Request`/`Response`、`ResourceRequest.body` 與 `PostData` 需擴充支援 `Blob` 片段。
- **本 RFC 單獨完成時尚無直接新增的 WPT 覆蓋率**：大量 `Blob`/`File` structured clone 與 IndexedDB WPT 會在緊接的下一份 RFC 才一次性解鎖；本 RFC 須靠純 Rust 與測試注入的 `shell` 端對端測試嚴格把關。
- **尚未包含 spill-to-disk 與串流上傳註冊**：記憶體型 `Bytes` 受 `256 MiB` 分區配額與 `64 MiB` 單次 inline 上傳上限約束；磁碟型 `BlobItem::File` 本身支援 `u64` 任意大小。

## 理由和其他做法

- **為什麼拆成「RFC 0185 `BlobRegistry` ＋ 下一份 RFC（`Blob`/`File` structured clone ＋ IndexedDB 外部儲存）」而非先用 by-value side-table（方案 C）或合併為單一 6 段 RFC（方案 B）？**：長期而言，`<input type=file>`、大於 64 MiB 的 IndexedDB 外部檔、composite blob 與未來 `Cache API`／`Blob.stream()` 皆需要跨行程 Blob 身份與生命週期管理；底層 `ipc::data_pipe` 已就緒，不需等待 Web Streams，且全 repo 僅 6 個 `dom_api` 檔案讀 `BlobData` bytes。拆為兩份各 3 段的 RFC 可一步建立終局抽象（免除過渡 `INLINE_BLOB_TAG` 與 eager 64 MiB readback 妥協），同時保持每份 RFC 職責單純、易於審查與 merge。
- **為什麼建獨立 `blob_storage` crate（`0-1A`）而非放進 `browser`（`0-1B`）或 `net`（`0-1C`）？**：比照 `sql` 與 `indexed_db`，編譯期隔離 `WebContents`/UI/V8 並維持秒級單元／突變測試回饋；也不把 IndexedDB／`history.state`／`<input type=file>` 狀態混進未來可拆 process 的 `net`。
- **為什麼用 per-`RendererId` capability 帳本 ＋ `BlobLease`（`0-2A`）而非隨機 UUID ＋ 全域 refcount（`0-2B`）或綁 `StorageKey`（`0-2C`）？**：`0-2B` 在 renderer 崩潰時永久洩漏且無法防惡意重複 `Drop`；`0-2C` 違反跨 origin `postMessage(blob, targetOrigin)` 規範語意。`0-2A` 在單一控制通道下提供與 Chromium per-blob Mojo pipe 等價的安全與回收保證。
- **為什麼建構時展平 `Arc<[BlobItem]>`（`0-3A`）而非保留巢狀 DAG（`0-3B`）或立即加入 spill-to-disk（`0-3C`）？**：展平直接杜絕 billion-laughs 指數膨脹與深層遞迴讀取，且父 blob 提前釋放不影響子 blob；spill-to-disk 留待未來 quota RFC 以控制範圍。
- **為什麼 `body.rs`／`form_data.rs` 採結構化 `BodyPart` 全非同步設計（`0-4A`）而非 `ReadBlobSync`（`0-4B`／`0-4C`）？**：`ReadBlobSync` 會阻塞主執行緒並把大檔多繞一趟 `Browser → Renderer → Browser`，抵銷 `BlobRegistry` 的核心優勢，且無法讓 `FileReader.abort()` 即時取消讀取。

## 先例

- **Chromium**：`//storage/browser/blob`（`BlobStorageContext`、`BlobRegistryImpl`、`BlobDataHandle`、`BlobDataBuilder`）為獨立於 `content/browser` 與 `services/network` 的元件，掛於 `StoragePartition`，控制面走 IO thread、讀檔派往背景 thread pool；composite blob 建構時展平並限制總量，資源耗盡時標記 `BlobStatus::ERR_OUT_OF_MEMORY`；每個發給 renderer 的 blob 對應一條 `mojo::Remote<blink::mojom::Blob>` capability pipe；讀取透過 Mojo `DataPipeConsumer` 非同步串流，`fetch`/`XHR`/`<form>` 經 `network::ResourceRequestBody` 由 Browser／network 側直讀。
- **與 Chromium 刻意不同的地方**：
  - 不為每個 `Blob` 配置獨立 OS pipe，改在單一控制通道上以 Browser 側 per-`RendererId` refcount 帳本＋Rust RAII `BlobLease` 達成等價 capability 與斷線回收語意。
  - 純記憶體建立的 `new Blob(...)` 延遲至跨邊界或混入 `Remote` part 時才向 Browser 註冊。
  - 本階段以固定 `256 MiB` 分區記憶體配額取代 `BlobMemoryController` 的自動 spill-to-disk。

## 已決定的事項

2026-12-10（使用者確認）：

1. **拆分為兩份獨立 RFC（方案 A）**：先於本 RFC 建立 `BlobRegistry` 底座（分 3 段），完成後緊接於下一份 RFC 建構 `Blob`/`File` structured clone 與 IndexedDB 外部儲存／GC。不選單一大 RFC 合併（戰線過長）與跳過 `BlobRegistry` 先做 by-value side-table（留待日後重換 `INLINE_BLOB_TAG` 與 eager readback）。
2. **`0-1A`（模組／crate 落點與執行模型）**：wire 型別放 `protocol::blob`，核心新建獨立小型 workspace crate `blob_storage`（列入 `BROWSER_SIDE`、純 safe Rust、零新外部 crate、無 panic clippy lints），掛於 `StoragePartition`；控制操作於 `IoThreadHost` 透過 `Arc<Mutex<State>>` 直接完成（不繞經 UI thread），`ReadBlob` 串流寫入交由背景 I/O 執行緒處理避免阻塞 IO thread。不選塞進 `browser`（Windows 重編與突變測試回饋慢且邊界較鬆）或塞進 `net`（混淆 Browser storage 與網路服務分層）。
3. **`0-2A`（授權、`BlobId` 身份與引用計數模型）**：Browser 配發單調 `BlobId(u64)`，搭配 per-`RendererId` 持有帳本（`HashMap<RendererId, u64>` 與反向索引 `RendererId → HashSet<BlobId>`）嚴格驗證 capability（越權與超額 `DropBlob` 拒絕／`BadMessage`），不綁死 `StorageKey` 以支援跨 origin `postMessage`，Browser 內部持有者統一使用 Rust RAII `BlobLease`，renderer 斷線透過 `forget_renderer` O(N) 回收。不選 UUID ＋ 全域 refcount（崩潰洩漏且易遭過度 `Drop` 攻擊）與綁定 `StorageKey`（違反跨源 `postMessage` 規範）。
4. **`0-3A`（資料模型、延遲註冊與展平／上限）**：renderer 端 `dom::BlobData` 採 `InMemory`（純本地不發 IPC）與 `Remote { handle, range }`（快取不可變 metadata，本地零 IPC `slice()`）；Browser 端 `BlobEntry` 採不可變扁平 `Arc<[BlobItem]>`（`Bytes` 與預留的 `File { path, offset, len, expected_file_size, lease }`），composite 註冊時立即展平；單 blob 上限 `4_096` 段、邏輯總長上限 `2^53 - 1`、單次 inline 上傳 `64 MiB`、每 `StoragePartition` 記憶體型 `Bytes` 配額 `256 MiB`，暫不做 spill-to-disk。不選巢狀 DAG（易受 billion-laughs 指數膨脹）與立即導入 spill-to-disk（超出本底座範圍）。
5. **`0-4A`（註冊／讀取協議與消費者接線）**：composite 註冊採非同步 fire-and-forget `RegisterBlob`（資源觸頂記為 `Broken` entry 而不殺 renderer）；`blob.rs`、`file_reader.rs`（含 `abort()` 取消）與 `canvas.rs` 以 `ipc::data_pipe::Consumer` 非同步串流讀取（worker 直送 `post_to_worker`）；`url.rs` 與 `net::BlobUrlRegistry` 直接持有 `BlobLease` 串流回應（支援 `206 Range`）；`body.rs` 與 `form_data.rs`（服務 `request.rs`、`response.rs`、`xhr.rs` 與 `forms.rs`）擴充為結構化片段 `Bytes | RemoteBlob`，上傳由 Browser 直讀，全程零 `ReadBlobSync` 同步 IPC。不選對 `body.rs`／`form_data.rs` 或全部消費者使用 `ReadBlobSync`（阻塞主執行緒、多繞一趟 IPC 並破壞取消與大檔效益）。
6. **`1-1A`（`WireBlobId` 命名空間與重複匯入計數對齊）**：Browser 內部使用單調 `BlobId(u64)`，IPC 邊界明確區分 `WireBlobId::{Host(u64), Client(u64)}`（`0` 無效），每個 `RendererTable` 分開維護 `host_refs: HashMap<BlobId, u64>` 與 `client_aliases: HashMap<u64, BlobId>`，搭配「1 次匯出／註冊 ＝ +1 refcount ＝ renderer 側 1 個 `Arc<RemoteBlobGuard>` ＝ `Drop` 時恰好送 1 次 `DropBlob`」（對齊 Chromium `pending_receiver`／`scoped_refptr<BlobDataHandle>`）。不選 `1-1B`（`RegisterBlobSync` 阻塞）與 `1-1C`（128-bit UUID 加 renderer 全域 `Weak` table 合併鎖與 ABA 競態）。
7. **`1-2A`（`ipc::data_pipe` 串流 EOF 與錯誤／截斷區分）**：初始回應回傳 `Result<BlobReadStream { expected_len, consumer }, BlobError>`（`Broken`、越界或 `ShuttingDown` 直接回 `Err` 不開 pipe；`len == 0` 回空 pipe 不觸碰磁碟），背景讀檔遇開檔失敗、`expected_file_size` 不符、I/O 錯誤或提前 EOF 立刻停寫並 drop `Producer`，收端於 `Read::Done` 嚴格比對 `received == expected_len`（不符即視為 `NotReadable`）。不選 `1-2B`（額外 `BlobReadComplete` 控制訊息造成雙通道亂序合流）與 `1-2C`（修改核心 `ipc::data_pipe` frame 原語）。
8. **`1-3A'`（`net` 依賴邊界與共用 `tokio::runtime::Handle`）**：`net` 不直接依賴 `blob_storage`（第 3 段僅於 `net` 定義窄 trait，由 `browser` 包裝 `BlobLease` 傳入）；`BlobStorageContext::new(runtime: tokio::runtime::Handle)` 採依賴注入（第 2 段由 `StoragePartition` 傳入 `NetworkContext::runtime_handle()`，零新增 runtime 與常駐執行緒），內部以 `Semaphore(4)` 限制併發 `spawn_blocking` 讀檔（每次最多 1 塊 `64 KiB`、`data_pipe` 容量 `512 KiB`、每 renderer 並行上限 `64` 條），`Arc<ActiveTaskGuard>` 同時持於外層 future 與內層 `spawn_blocking` 確保 `close()`／`closed_by(deadline)` 或外部 `Runtime` 先行 drop 時安全釋放且絕不 panic（永不呼叫 `block_on`，`runtime.spawn` 置於 `MutexGuard` 外避免鎖重入）。不選 `1-3A`（每 partition 多建第二個 `current_thread` tokio runtime）、`1-3B`（`net` 直接耦合 `blob_storage`）與 `1-3D`（改動 `ipc::data_pipe` 加 `watch_writable` 並手刻純 `std::thread` 排程器）。
9. **`2-1A`（`NetworkContext::runtime_handle()` 取得時機與關閉順序）**：在 `NetworkContext::start` 以一次性 `std::sync::mpsc::sync_channel(1)` 同步取得 `NetworkService` 執行緒剛建好的 `tokio::runtime::Handle`（失敗回傳 `io::Error::other`）；`StoragePartition::new` 注入給 `BlobStorageContext::new`，`StoragePartition::close()` 與 `closed_by(deadline)` 最先中止並等待 `self.blobs` 完成，確保外部檔讀取 handle 在關庫前釋放。不選 `2-1B`（`OnceLock` 與啟動前暫存佇列增加無謂狀態機）。
10. **`2-2A`（`dom::BlobData` `RemoteBlob` 抽象與跨執行緒順序）**：`dom` 維持不依賴 `protocol`／`serde`，於 `crates/dom/src/blob.rs` 定義 `RemoteBlobId`、`RemoteBlobPart`、`RemoteBlobTransport: Send + Sync`、`RemoteBlob(Arc<RemoteBlobInner>)` 與 `BlobBacking::{InMemory, Remote, Broken}`（`size`/`type_`/`file` 快取於 `BlobData`，`slice()` 本地零 IPC 裁剪，`compose` 合併相鄰 inline 片段並對含 `Broken`／超 `64 MiB` inline／超 `2^53 - 1` 直接於本地建 `BlobBacking::Broken` 零 IPC）；`register_composite` 於構造返回前即推進全行程有序 `BrowserSender`（`RendererBlobTransport` 內 per-renderer 單調 `AtomicSequenceNumber<u64>`），`Drop` 於最後一個 `Arc` 釋放所在執行緒直接送 `Drop { id }`（不回彈建立執行緒，避免 worker 終止漏送）。不選 `2-2B`（讓 `dom` 依賴 `protocol` 放大重編面）與 `2-2C`（`Drop` 回彈建立執行緒導致 worker 關閉漏釋放）。
11. **`3-1A`（結構化上傳 body、`net::BlobSource` 與歷史 `4 MiB` 重送上限）**：於 `protocol::network` 新增 `RequestBodyPart::{Data(BigBuffer), Blob { id: WireBlobId, offset: u64, len: u64 }}`，於 `net` 新增狹窄 `BlobSource: Send + Sync` trait（維持 `net` 不依賴 `blob_storage`，`BlobUrlRegistry` 與 HTTP 上傳共用），Browser 端驗證 capability 後包裝 `BlobLease` 傳入並以串流送出；`NavigationController` 對純 inline `PostData` 維持 `<= MAX_HISTORY_POST_BODY_BYTES`（`4 MiB`）保留重送，凡含任何 `Blob` 段落之 `POST` 當次完整送出但不留存進 `FrameNavigationEntry`（重整／上下頁降級 `GET`），避免歷史紀錄長期釘住記憶體預算或外部檔 `BlobLease`。不選 `3-1B`（於 `NavigationController` 攜帶不可序列化 runtime `BlobLease`）與 `3-1C`（對歷史條目 eager 複製 `<= 4 MiB` 快照並引入非同步競態）。
12. **`3-2A`（測試專用 `Remote` blob 注入點）**：Browser 側僅於 `web_tests` 模式提供具名 `(BlobLease, size, mime_type)` fixture 註冊表（renderer 不得傳入檔案路徑）；`Window` 與 worker 在 `RendererFlags::web_tests == true` 時沿用既有 `testRunner` 暴露非同步 `testRunner.createTestRemoteBlob(name) -> Promise<Blob>`，由 `IoThreadHost` 查表呼叫 `export_to_renderer` 回傳真實 `WireBlobId::Host(id)` 走完整正式路徑；非 `web_tests` 模式不暴露 JS 介面且 Browser 端收到直接回報 `BadMessageReason::InvalidBlobRequest`。不選 `3-2B`（新增 Cargo feature 破壞 feature unification 快取並偏離現有 `web_tests` 慣例）與 `3-2C`（延後跨行程端對端測試至下一份 RFC）。

## 待決定

無。

## 之後的可能

- **下一份 RFC**：建構於本底座之上的 `Blob`/`File` structured clone（`TransferableMessage`、`history.state`、`Performance.mark`/`measure` `detail` 統一走 `BlobId`）與 IndexedDB schema v2 外部 blob 檔、active reader lease 延遲 GC、`evaluate_single_key_path` 與 WPT 收斂。
- `Blob.stream()`（Web Streams `ReadableStream` 直接包裝 `ipc::data_pipe::Consumer`）。
- `<input type=file>` 與 `FileList`（以 `BlobItem::File` 加修改時間驗證安全暴露使用者選取的本機大檔）。
- `RegisterBlobStream(data_pipe)` 支援 renderer 上傳大於 `64 MiB` 的記憶體型 `Blob`。
- `BlobMemoryController` 記憶體壓力下的自動 spill-to-disk 暫存檔換頁，與 `Cache API`／`ServiceWorker` 整合。

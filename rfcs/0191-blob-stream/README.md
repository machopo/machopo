# RFC 0191：`Blob.stream()`、`Blob.textStream()` 與 pull-driven 遠端串流讀取

- 開始日期：2026-12-11
- 狀態：✅ 已完成：2026-12-11
- 細節：無（設計與選項比較均收錄於本檔；驗收與突變測試結果見 [progress.md](progress.md)）

## 摘要

承接 [RFC 0185](../0185-blob-registry/README.md) 的跨行程 `BlobRegistry`／`ipc::data_pipe` 讀取底座與 [RFC 0190](../0190-web-streams/README.md) 的 Web Streams 核心，於 `Window`、`DedicatedWorker` 與 `SharedWorker` 為 JS 補上 `Blob.prototype.stream()`（readable byte stream）與 `Blob.prototype.textStream()`（固定 UTF-8 串流解碼的 default `ReadableStream`；`File` 經原型鏈自動繼承）。實作完全維持在 `dom_api`、`renderer` 與 `dom_js` 三個 crate 內（純 safe Rust、零新增 `unsafe`、零新增 `elise` `GcObject`、零新增外部 crate、不動 `protocol`／`blob_storage`／`browser` 安全邊界與 `dom_wasm` WIT）：

- 在 `dom_api::BlobReadSink`／`BlobReadEvent` 與 `crates/renderer/src/blob.rs` 的 `BlobReaderManager` 擴充 pull-driven 串流模式（有緩衝資料時同步取回、管線暫空或尚未收到 `ReadStarted` 時轉為 `Consumer::watch` 非同步喚醒），避免將整份遠端 `Blob` 實體化成 `Vec<u8>` 並對 `ipc::data_pipe` 形成端對端背壓。
- 在 `crates/dom_js/src/streams/` 建立可重用的 `HostByteSources` 底座（以 `v8::Weak::with_finalizer` 延遲回收棄置串流，僅在 async pull 掛起期間持有暫時強 `v8::Global` root），後續 Fetch response body 串流可直接新增 variant 重用。
- 以 workspace 既有的 `encoding_rs` 實作 `Blob.prototype.textStream()` 的內部 UTF-8 串流解碼，忽略 `blob.type` 的 `charset` 參數、剝除單一開頭 BOM 且不受腳本竄改 prototype 影響。

## 動機

Web Streams 核心與跨行程 `Blob` 讀取管線均已就緒，但兩者尚未銜接：

1. **缺少標準 `Blob` 串流 API**：網頁無法透過 `blob.stream()` 逐塊消費（包含 `ReadableStreamBYOBReader` 與 `pipeTo()`／`pipeThrough()`）或透過 `blob.textStream()` 串流解碼文字；既已收錄於 `tests/wpt/include.txt` 的 `FileAPI/` 測試仍有 5 份 metadata 因缺少 `stream()`／`textStream()` 標註失敗（`tests/wpt/metadata/FileAPI/blob/Blob-stream.any.js.ini`、`tests/wpt/metadata/FileAPI/blob/Blob-textStream.any.js.ini`、`tests/wpt/metadata/FileAPI/blob/Blob-newobject.any.js.ini`、`tests/wpt/metadata/FileAPI/Blob-methods-from-detached-frame.html.ini`、`tests/wpt/metadata/FileAPI/idlharness.any.js.ini`）。
2. **既有遠端 `Blob` 讀取為整份緩衝**：`crates/renderer/src/blob.rs` 的 `BlobReaderManager` 目前會把整條 `ipc::data_pipe` 累積進 `ActiveRead::buf: Vec<u8>` 再回報 `BlobReadEvent::Complete(Vec<u8>)`，無法隨下游消費速度施加背壓，也不適合大型檔案型遠端 `Blob`。
3. **缺少 `dom_js` 原生 byte-stream host 橋接慣例**：後續串接 Fetch `Response.body` 等原生串流來源同樣需要 `BALGO_*` pull／cancel 分派、BYOB 直接寫入與棄置 GC 清理機制，趁本次建立單一內部底座可避免重複實作。

### 目標

- 依 W3C File API 暴露 `Blob.prototype.stream()` 與 `Blob.prototype.textStream()`（`[NewObject]`，含 `File` 繼承、`Window`／`DedicatedWorker`／`SharedWorker`、正確的 receiver realm 與 detached frame 支援）。
- `Blob.stream()` 回傳 `type: "bytes"`、`highWaterMark = 0` 的 `ReadableStream`，支援 default reader、BYOB reader（含 `read(view, { min })`）、`tee()`、`values()` 與 `pipeTo()`／`pipeThrough()`。
- 遠端 `Blob` 僅在首次 `pull()` 時惰性開啟讀取，全程以 pull 驅動端對端背壓，嚴格以 `u64` 核對總長度（對齊 `protocol::blob::BlobClientEvent::ReadStarted` 的契約），於 `cancel()`、棄置回收或執行緒結束時立即關閉 `ipc::data_pipe::Consumer`。
- 清除上述 5 份 `FileAPI/` WPT metadata 中全部 `stream()`／`textStream()` 相關失敗條目。

### 明確不在範圍內

- Renderer 上傳超過 `64 MiB` 單次 inline 記憶體 `Bytes` part 的串流註冊通道（`RegisterBlobStream`，原延後於 [RFC 0185](../0185-blob-registry/README.md)），以及 Browser 側記憶體 `Blob` spill-to-disk 或 IndexedDB 超過 `64 MiB` 的串流寫入。
- `TextDecoderStream`／`TextEncoderStream`（Encoding API，留待另案）。
- Fetch `Request.body`／`Response.body` 串流接線（留待另案，屆時重用本次 `HostByteSources` 底座）。
- `dom_wasm` WIT 與 Lua 前端的擴充。
- `FileList`、`<input type="file">` 與 `FileReaderSync`。

### 已解決的 `docs/limitations.md` 限制

- 「Bindings 和 DOM API」→ `Blob`：已移除「沒有 `stream()`、`textStream()`（尚未接線至 Web Streams）」，改記現行 64 KiB 分塊與 pull-driven 遠端串流讀取行為；剩餘限制維持於 `docs/limitations.md`。
- 「Bindings 和 DOM API」→ Web Streams：已從串流消費者未接線項目中移除 `Blob`。

## 設計概要

完成後，網頁與 worker 腳本可直接以標準方式串流讀取任意 `Blob` 或 `File`（不論底層是純記憶體、遠端 Browser 檔案／IndexedDB 紀錄，或經 `slice()` 切片的視圖）：

```js
// 1. Default reader 逐塊消費 Uint8Array（每塊上限 64 KiB）
for await (const chunk of blob.stream()) {
  consumeBytes(chunk);
}

// 2. BYOB reader 直接填入呼叫端提供的 buffer（零額外中繼 ArrayBuffer）
const reader = blob.stream().getReader({ mode: "byob" });
const { value, done } = await reader.read(new Uint8Array(16 * 1024));

// 3. 固定以 UTF-8 串流解碼（忽略 blob.type 的 charset、剝除單一開頭 BOM）
for await (const text of blob.textStream()) {
  consumeText(text);
}

// 4. 提前停止時立即釋放遠端 data_pipe
await reader.cancel();
```

對 `Broken` 或讀取中途截斷／超送／底層檔案異動的遠端 `Blob`，首次（或出錯當下的）拉取會以串流所屬 realm 的 `NotReadableError` `DOMException` 讓 `ReadableStream` 進入 `"errored"` 狀態。

## 詳細設計

### 1. 跨層 pull-driven 遠端讀取介面（`crates/dom_api/src/blob.rs`、`crates/dom_api/src/lib.rs`）

維持 `dom_api` 與 `dom_js` 不依賴 `ipc` 或 `protocol` 的邊界，在既有介面擴充串流模式：

- 新增 `pub enum BlobPullResult`：
  - `Chunk(Vec<u8>)`：立即取回非空位元組片段（長度介於 `1..=max_bytes`）。
  - `Eof`：已收到 `Read::Done` 且累計位元組數嚴格等於 `expected_len`；entry 已由 sink 移除。
  - `Error`：開啟失敗、長度不符、提前截斷、超送位元組或 `read_id` 無效；entry 已由 sink 移除。
  - `Pending`：尚未收到 `ReadStarted` 或 pipe 暫空（已 re-arm `Consumer::watch`），結果將於後續透過 `BlobReadEvent` 派送。
- 於 `BlobReadEvent` 新增 `Chunk(Vec<u8>)` 與 `Eof`（既有 `Progress { loaded, total }`、`Complete(Vec<u8>)`、`Error` 語意不變）。
- 於 `BlobReadSink` 新增兩個方法：
  - `start_stream_read(&self, read_id: u64, handle: dom::RemoteBlob, offset: u64, len: u64)`
  - `pull_read(&self, read_id: u64, max_bytes: usize) -> BlobPullResult`
- 取消沿用既有 `BlobReadSink::cancel_read(read_id)`。

### 2. `BlobReaderManager` 串流狀態機（`crates/renderer/src/blob.rs`）

將 `ActiveRead` 拆成兩種模式列舉 `ActiveReadMode`：

- `Buffered { report_progress: bool, buf: Vec<u8> }`：維持既有 `Promise`、`FileReader` 與 `ImageBitmap` 行為完全不變。
- `Streaming { read_so_far: u64, pending_max: Option<usize> }`：
  - `start_stream_read` 發出既有的 `RendererBlobTransport::request_read(self.worker, handle.id(), offset, len)`，寫入 `ipc_to_read` 與 `active`，不額外配置整份容量緩衝。
  - `ReadStarted` 抵達時：
    - 核對 `result == Ok(actual_len)`、`actual_len == expected_len` 與 `pipe.is_some()`；失敗則移除 entry，僅於 `pending_max.is_some()` 時立即派發 `BlobReadEvent::Error`，否則記錄 `failed = true` 留待下次 `pull_read` 立即回 `BlobPullResult::Error`（避免在尚未開始或尚未掛起 pull 時送出無主事件）。
    - **不做** `usize::try_from(expected_len)` 拒收，全程以 `u64` 追蹤 `read_so_far` 與 `expected_len`。
    - 若 `expected_len == 0`，移除 entry（若 `pending_max.is_some()` 派發 `BlobReadEvent::Eof`，否則標記已結束待 `pull_read` 回 `Eof`）。實際上因 `dom_js` 在首次 `pull()` 才呼叫 `start_stream_read` 並緊接著呼叫 `pull_read`，`pending_max` 通常已為 `Some(max)`；保留未掛起分支可讓 `BlobReaderManager` 狀態機單獨呼叫時也嚴謹無競態。
    - 掛上既有的 `consumer.watch(move || wake(read_id))`。若 `pending_max` 為 `Some(max)`，立刻呼叫共用的 `poll_stream_locked(read_id, max)`，有結果就直接透過 `BlobDispatch::Read` 回報；若 `pending_max` 為 `None`，不讀取 `consumer`。
  - `pull_read(read_id, max_bytes)`：
    - 若 `max_bytes == 0`，視為契約防禦回傳 `BlobPullResult::Error` 並移除 entry。
    - 若 `consumer` 尚未就緒（仍在等 `ReadStarted`），記下 `pending_max = Some(max_bytes)` 並回 `Pending`。
    - 否則呼叫 `poll_stream_locked(read_id, max_bytes)`：
      - `Read::Data(chunk)`：空片段略過並續讀（避免產出 0-byte `Chunk`）；以 `read_so_far.checked_add(chunk_len_u64)` 檢查不可溢位且不得超過 `expected_len`，超界則移除 entry（drop `consumer`）並回 `Error`；合法則更新 `read_so_far`、清掉 `pending_max` 並回 `Chunk(chunk)`。
      - `Read::Done`：移除 entry；僅當 `read_so_far == expected_len` 時回 `Eof`，否則回 `Error`。
      - `Read::Empty`：此時 `ipc::data_pipe::Consumer` 已自動重新 arm `watch`，設定 `pending_max = Some(max_bytes)` 並回 `Pending`。
  - `drain_locked(read_id)`（由 `Window` 的 `crates/renderer/src/render_thread.rs` 與 worker 的 `crates/renderer/src/worker_thread.rs` 既有 `BlobPipeReadable` 喚醒）：在 `Streaming` 模式下，若 `pending_max` 為 `None` 直接回傳 `None` 不讀 `consumer`，讓 512 KiB `ipc::data_pipe` 寫滿後自然形成端對端背壓；若為 `Some(max)` 則呼叫 `poll_stream_locked(read_id, max)` 轉成 `Option<BlobReadEvent>`。
  - `cancel_read(read_id)`：移除 `active` 與 `ipc_to_read` 並 drop `Consumer`，立刻中止 Browser 端生產者。

### 3. `dom_js` 可重用 host byte-stream 底座（`crates/dom_js/src/streams/`）

在 `crates/dom_js/src/streams/` 新增內部子模組 `source`（對應 `HostByteSources`），並將 `crates/dom_js/src/streams/byte.rs`、`crates/dom_js/src/streams/readable.rs` 既有的內部建立與 controller 操作函式放寬為 `pub(super)`：

- **常數與編號**：
  - `HOST_CHUNK_BYTES: usize = 64 * 1024`（對齊 `protocol::blob::BLOB_READ_CHUNK_BYTES`）。
  - `source_id: u64` 單調遞增（永不為 `0`），拆成高低 32-bit 兩個 `i32` 存於 V8 internal fields，避免 `f64` 精度問題。
  - 於 `byte.rs` 新增 `BALGO_HOST_PULL` 與 `BALGO_HOST_CANCEL`；於 `readable.rs` 新增對應的 default stream tagged algorithm 供 `textStream()` 共用。
- **資料結構（掛於 `StreamsCache`）**：
  - `HostByteSources`：`next_id: u64`、`dead: Rc<RefCell<Vec<u64>>>`、`entries: FxHashMap<u64, HostSourceEntry>`、`remote_to_source: FxHashMap<u64, u64>`。
  - `HostByteSource`（封閉 enum，後續 Fetch response body 直接擴充新 variant）：
    - `Memory { bytes: Arc<[u8]>, cursor: usize, end: usize }`（以 `ChunkBytes::{Shared, Owned}` 直接從 `Arc<[u8]>` 寫入目標 `BackingStore` 或餵給 UTF-8 解碼器，零中繼 `Vec<u8>` 配置）
    - `RemoteBlob { handle: Option<dom::RemoteBlob>, offset: u64, len: u64, read_id: Option<u64> }`（首次 `pull()` 才惰性取 `handle` 向 `RemoteBlobState::sink` 配號並呼叫 `start_stream_read`）
    - `Broken`
  - `HostStreamMode`：
    - `Bytes`（對應 `Blob.stream()`）
    - `Utf8Text { decoder: encoding_rs::Decoder }`（對應 `Blob.textStream()`，於 `crates/dom_js/Cargo.toml` 啟用 workspace 既有 `encoding_rs` 依賴，以 `encoding_rs::UTF_8.new_decoder()` 初始化）
  - `InFlightPull`（僅在遠端 `pull_read` 回傳 `Pending` 期間為 `Some`，收到結果或取消時立刻 `take()` 清除）：
    - `context: v8::Global<v8::Context>`（stream 所屬 realm，即 `Blob` wrapper 的 creation context）
    - `controller: v8::Global<v8::Object>`
    - `resolver: v8::Global<v8::Object>`（由 `new_promise_pair` 透過快照的 `%Promise%` 建構，不受 `globalThis.Promise` 竄改影響）
  - `weak: v8::Weak<v8::Object>`：比照 `crates/dom_js/src/strings.rs` 以 `v8::Weak::with_finalizer` 綁定 V8 state record；finalizer 只把 `source_id` 推進 `dead` 佇列，不在回呼內碰表或 drop `v8::Weak`。`prune(sink)` 於建立新串流、`pull`、`cancel` 時呼叫，移除已死 entry 並對殘留的遠端 `read_id` 呼叫 `sink.cancel_read(read_id)`；engine／worker 結束時執行 `cancel_all(sink)` 釋放所有仍在冊的遠端讀取。
- **`Bytes` 模式拉取（`Blob.stream()`）**：
  - `highWaterMark = 0`，不設 `autoAllocateChunkSize`（符合 File API "get stream"）。
  - 計算 `max_bytes`：先檢查 controller 具備 `Brand::ReadableByteStreamController`（`Utf8Text` 的 default controller 固定回傳 `HOST_CHUNK_BYTES`，避免跨型別讀取 internal fields），再透過 `byte_controller_pending_byob_len` 取 `view.byteLength.min(HOST_CHUNK_BYTES)`；否則取 `HOST_CHUNK_BYTES`。
  - `Memory`：剩餘長度為 `0` 時移除 entry 並呼叫 `byte_controller_close`；否則切出最多 `max_bytes` 同步寫入並推進 `cursor`，回傳 resolved promise。
  - `RemoteBlob`：若 `len == 0` 直接移除 entry 並關閉（不發 IPC）；否則若 `read_id` 為 `None`，先 `prune` 並從 `RemoteBlobState::next_id()` 取號、呼叫 `sink.start_stream_read`（若無 sink 則視同 `Error`），再呼叫 `sink.pull_read(read_id, max_bytes)`。同步得到 `Chunk`/`Eof`/`Error` 時直接交給共用 `settle_pull` 並回傳 resolved promise；得到 `Pending` 時建立 promise resolver、填入 `in_flight` 並回傳該 promise。
  - `Broken`：移除 entry，於 stream 所屬 realm 建立 `NotReadableError` `DOMException` 並呼叫 `byte_controller_error`，回傳 resolved promise。
  - 寫入 `Chunk(bytes)`：重新檢查 `byte_controller_get_byob_request`；若存在且 `view` 未 detach 且長度足夠，以 `bindings::write_backing_store_bytes` 直接寫進 `view` 並於 `v8::tc_scope!` 內呼叫 `byte_controller_respond(written)`；若無可用 `byobRequest`，配置精確長度 `Uint8Array` 寫入後呼叫 `byte_controller_enqueue`。
  - 關閉（EOF）：於 `v8::tc_scope!` 內呼叫 `byte_controller_close`（吸收 BYOB typed-array 殘餘位元組未對齊 `elementSize` 時同步拋出的 `TypeError`，此時 controller 已轉為 `"errored"`）；若關閉成功且 `byte_controller_pending_byob_len` 仍為 `Some`，依 File API "get stream" 補呼 `byte_controller_respond(0)` 讓等待中的 BYOB reader 以 `done: true` 結束。
- **`Utf8Text` 模式拉取（`Blob.textStream()`）**：
  - 建立 default（非 byte）`ReadableStream`（`highWaterMark = 0`），不經由可被腳本竄改的 `ReadableStream.prototype.pipeThrough` 或 `Promise.prototype.then`。
  - 收到 `Chunk(bytes)` 時以 `decoder.decode_to_string(&bytes, &mut out, false)` 解碼；若 `out` 為空（例如該塊僅含 3-byte UTF-8 BOM 或多字節序列前半段），**不** enqueue 空字串 `""`，而是直接在迴圈內拉取下一塊（對遠端串流再次呼叫 `pull_read`，必要時掛回 `Pending`）。
  - 收到 `Eof` 時以 `decoder.decode_to_string(&[], &mut out, true)` flush 尾端殘留不完整位元組（若有則轉為 `U+FFFD`）；若 `out` 非空先 enqueue，再關閉 controller。
  - 收到 `Error`／`Broken` 時同樣以 stream 所屬 realm 的 `NotReadableError` error controller。
- **取消行為**：`cancel()` 立即清除 `in_flight`、移除 entry，若 `read_id` 已開啟則呼叫 `sink.cancel_read(read_id)`，並回傳 resolved `Promise<undefined>`。

### 4. Prototype 安裝、Realm 與事件派送（`templates.rs`、`engine.rs`、`worker.rs`）

- 在 `crates/dom_js/src/templates.rs` 建立 `Blob` 的 prototype template 時額外安裝 `stream` 與 `textStream` 方法（`length = 0`、`writable: true`、`enumerable: true`、`configurable: true`，附帶 `Blob` receiver signature 檢查，僅對 JS 暴露、`File` 自動繼承）。
- 方法回呼中先透過 receiver wrapper 取得 `dom::BlobData` 快照（clone `BlobData`，對 `InMemory` 為 `Arc::clone`、對 `Remote` 為 `RemoteBlob` 引用計數加一），並進入 `args.this()` 的 creation context（`this` 的 relevant realm），在該 realm 建立 `ReadableStream` 或錯誤物件，確保如 detached iframe 的 `iframe.contentWindow.Blob.prototype.stream.call(mainBlob)` 與已移除 iframe 自建 `Blob` 都能正常運作。
- 在 `crates/dom_js/src/engine.rs` 與 `crates/dom_js/src/worker.rs` 的 `blob_read_event` 中：
  - `BlobReadEvent::Chunk(bytes)` 與 `BlobReadEvent::Eof` 直接轉交 `streams::on_remote_blob_event`。
  - `BlobReadEvent::Error` 若 `streams` 認領該 `read_id`（因與 `RemoteBlobState::pending` 共用單調 `next_id()`，鍵值互斥）則走串流錯誤路徑，否則維持既有 buffered 錯誤路徑。
  - 派送時進入 `in_flight.context` 並執行 `perform_microtask_checkpoint()`，不依賴目前仍掛載的 `frames` 清單反查。
  - 在 `crates/dom_js/src/state.rs` 的 `impl Drop for Caches` 中呼叫 `self.streams.cancel_all_remote(self.blob_reads.sink.as_deref())`，統一於 `V8Engine` 與 `V8WorkerEngine` 釋放時取消未結串流讀取。

### 測試

- **第 1 階段（`crates/renderer/src/blob.rs` 單元測試）**：
  - `pull_read` 先於 `ReadStarted`（回 `Pending`，待 `ReadStarted` 送達首塊）。
  - 背壓驗證：`pending_max` 為 `None` 時呼叫 `drain()` 不消費 pipe 內已寫入資料，待 `pull_read` 才讀出。
  - 同步緩衝取回後遇 `Read::Empty` 轉 `Pending`，寫入下一批觸發 `watch` 喚醒並送達。
  - `max_bytes == 0` 防禦、`expected_len == 0` 回 `Eof`、`actual_len != expected_len` 回 `Error`、提前截斷回 `Error`、超送 1 byte 回 `Error`、`ReadStarted` 前後 `cancel_read` 立即關閉 `Consumer`。
  - `Buffered` 模式回歸測試不受影響。
- **第 2 階段（`crates/dom_js` 整合測試，使用 mock `BlobReadSink`）**：
  - `Blob.stream()`（`InMemory`）：空 `Blob`、小資料、`> 64 KiB` 多塊切片、`Blob.slice()`、`File` 繼承、default reader 與 BYOB reader（含 `read(view, { min })` 跨越多個 64 KiB 分塊）。
  - `Blob.stream()`（`RemoteBlob` 與 `Broken`）：首次 `pull()` 才惰性開啟（建立後丟棄零 IPC）、同步緩衝與非同步 `Pending` 混合完成、讀取中與閒置時 `cancel()` 呼叫 `cancel_read`、`Error` 與 `Broken` 產生該 realm 的 `NotReadableError`、中途棄置半開串流觸發 V8 GC 後經 `prune()` 呼叫 `cancel_read`。
  - `Blob.textStream()`：空 `Blob`、UTF-8 BOM 剝除、僅含 BOM 的 `Blob` 產出 0 個 chunk、4-byte emoji 橫跨 chunk 邊界不斷裂、非法 UTF-8 序列轉 `U+FFFD`、忽略 `blob.type` 的 `charset`、對竄改 `ReadableStream.prototype.pipeThrough` 與 `Promise.prototype.then` 免疫、`cancel()` 與 `NotReadableError`。
  - Cross-realm／detached iframe：`iframe.contentWindow.Blob.prototype.stream.call(blob)` 與 `textStream.call(blob)` 回傳主 realm 的 `ReadableStream`。
- **第 2 階段（`crates/shell` 跨行程整合測試）**：
  - 利用既有 `web_tests` fixture（`testRunner.createTestRemoteBlob`）在 `Window` 與 worker 實測真跨行程 `ipc::data_pipe` 下的 `Blob.stream()`（default + BYOB）、`Blob.textStream()`、`> 64 KiB` 多塊拉取、`cancel()` 與 `Broken`／檔案截斷錯誤。
- **第 2 階段（WPT 與 Mutation Test）**：
  - 執行 `python scripts/test.py wpt FileAPI/ streams/`，移除／收斂 `tests/wpt/metadata/FileAPI/` 下 5 份 `.ini` 的全部 `stream()`／`textStream()` 預期失敗。
  - 已於 `docs/limitations.md`、`docs/architecture.md`、`crates/dom_api/README.md` 與 `crates/dom_js/README.md` 同步現況，驗收結果與全部突變測試紀錄見 [progress.md](progress.md)（暫存 mutation spec 已於完成時刪除）。
- **只能靠審查的部分**：`v8::Weak::with_finalizer` 發生時機取決於 V8 GC 排程（整合測試透過顯式觸發 GC 覆蓋回收後 `prune()` 的取消行為）。

### 分階段

1. **第 1 階段：pull-driven 遠端 `Blob` 串流層**
   - 修改 `crates/dom_api/src/blob.rs`、`crates/dom_api/src/lib.rs` 與 `crates/renderer/src/blob.rs`（以及 `crates/dom_js/src/engine.rs`、`crates/dom_js/src/worker.rs` 的最小 match 接線以維持 workspace 可編譯）。
   - 補齊 `crates/renderer/src/blob.rs` 串流模式單元測試、執行第 1 階段 mutation test、`sanity.py` 與完整階段檢查。
2. **第 2 階段：`dom_js` `HostByteSources`、`Blob.stream()`／`Blob.textStream()`、端對端測試、WPT 與收尾**
   - 於 `crates/dom_js/Cargo.toml` 接上 workspace 既有的 `encoding_rs`，實作 `HostByteSources`、`BALGO_HOST_*`、BYOB 零中繼寫入、`Utf8Text` 解碼、`Blob.prototype.{stream,textStream}` 安裝（`templates.rs`）與 `engine.rs`／`worker.rs` 回呼及 teardown 清理。
   - 補齊 `dom_js` 整合測試與 `shell` 跨行程遠端 `Blob` 端對端測試。
   - 跑 `python scripts/test.py wpt FileAPI/ streams/` 並更新 5 份 `FileAPI/` metadata `.ini`。
   - 執行第 2 階段 mutation test、更新 `docs/limitations.md`、`crates/dom_js/README.md` 與 RFC 文件，完成完整階段檢查。

## 缺點

- **延遲回收棄置串流**：網頁若讀完部分 chunk 後直接丟棄 `stream` 與 `reader` 且不呼叫 `cancel()`，遠端 `ipc::data_pipe` 需等到下一次 V8 GC 執行 finalizer 並經 `prune()` 才會釋放（呼叫 `cancel()` 或換頁／結束 worker 時仍立即釋放）。
- **同步／非同步雙回報路徑**：`pull_read` 兼採同步回傳與 `Pending` 非同步回呼，須透過單一共用 `settle_pull` helper 避免狀態分歧。
- **未放寬寫入端 `64 MiB` 上限**：單次從 renderer 上傳本地記憶體 `Blob` 至 Browser 仍受 `protocol::blob::MAX_INLINE_BLOB_UPLOAD_BYTES`（`64 MiB`）約束。

## 理由和其他做法

- **範圍選擇（`0-1A`）**：
  - 不選只做 `Blob.stream()`（`0-1B`）：`Blob.textStream()` 在共用 `HostByteSource` 與既有 `encoding_rs` 上邊際成本極小，一併納入即可清空 `FileAPI/` 全部串流 baseline，避免二次碰檔。
  - 不選合併實作 `> 64 MiB` `RegisterBlobStream`（`0-1C`）：該項涉及 `protocol`、`blob_storage` 與 `browser` 的非同步上傳協議、配額記帳與 `BadMessage` 防禦，且在尚無 spill-to-disk（分區記憶體上限 256 MiB）與 IndexedDB 寫入 64 MiB 上限下短期效益有限，宜另案處理。
- **狀態託管與 GC 生命週期（`0-2A`）**：
  - 不選在 `dom` 新增 `elise::GcObject`（`0-2B`）：machopo 的 Web Streams 全部住於 `dom_js` 的 V8 heap，把 JS 專屬串流 cursor 與 UTF-8 解碼器塞進引擎無關的 `dom` 會汙染分層、擴大 `JsEdge` trace 範圍，且仍須在 `dom_js` 另留 in-flight strong root。
  - 不選純強持有 `FxHashMap`（`0-2C`）：未讀即丟或讀到一半棄置串流會持續洩漏 `Arc<[u8]>`、`RemoteBlob` lease 與每 renderer 64 條並發讀取額度直到頁面／worker 結束。
- **跨層 pull 介面（`0-3A`）**：
  - 不選把 `ipc::data_pipe::Consumer` 直接交進 `dom_js`（`0-3B`）：會破壞 `dom_api`／`dom_js` 不依賴 `ipc` 的分層，並拆散 `ReadStarted` 前的請求與取消狀態。
  - 不選 `pull_read` 一律非同步派 task（`0-3C`）：即使 512 KiB pipe 已緩衝多塊資料，每塊 64 KiB 仍須多繞一次 event loop task、`in_context` 切換與 `v8::Global` 建／拆，損耗大檔吞吐量。
- **分階段（`0-4A`）**：
  - 不選單段合併（`0-4B`）以免 `ipc::data_pipe` 狀態機與 V8 Web Streams／UTF-8 解碼／WPT／文件混於同一筆審核；也不選 3 段（`0-4C`）以免將極小的 `textStream()` 過度切分。

## 先例

- **Chromium（Blink）**：
  - `Blob::stream()` 以 `BodyStreamBuffer`／`ReadableByteStreamController` 包裝 `BlobBytesConsumer` 與 `DataPipeBytesConsumer`，持有 `scoped_refptr<BlobDataHandle>`（對應 `dom::RemoteBlob`），於首次 `BeginRead()` 時惰性呼叫 `BlobDataHandle::ReadAll()`；寫入端大檔上傳則走獨立的 `BlobRegistry::Register` `BytesProvider` 通道，與 Web Streams 分離。
  - `DataPipeBytesConsumer::BeginRead()` 採同步嘗試讀取 Mojo `DataPipeConsumerHandle`，遇 `MOJO_RESULT_SHOULD_WAIT` 才 arm `SimpleWatcher` 等待下一次可讀通知；本 RFC 的 `pull_read`（`0-3A`）完全對應此模式，僅將 `ipc::data_pipe` 封裝於 `renderer` 的 `BlobReadSink` 之後。
  - 刻意不同處：Blink 因僅有 V8 單一引擎，`ReadableStream` 與 `BlobBytesConsumer` 全住於同一個 Oilpan heap 並靠 pre-finalizer／destructor 關閉 pipe；machopo 的 Web Streams 寄宿於 V8 heap 而 `dom` 保持引擎無關，因此以 `StreamsCache` 內的 `HostByteSources` 搭配 `v8::Weak::with_finalizer` 重現「consumer 與 stream 同 GC 生命週期、僅 pending read 期間強存活」的語意。

## 已決定的事項

- **2026-12-11（`0-1A`）**：範圍涵蓋讀取端 `Blob.stream()`、`Blob.textStream()`（`File` 自動繼承）、`BlobReaderManager` pull-driven 遠端讀取與 `dom_js` 可重用 `HostByteSources` 底座；不選僅做 `Blob.stream()`（`0-1B`），也不選合併實作 `> 64 MiB` `RegisterBlobStream`（`0-1C`）。
- **2026-12-11（`0-2A`）**：於 `StreamsCache` 維護 `HostByteSources`，沿用 `v8::Weak::with_finalizer` + `dead` 佇列延遲回收、僅於 async pull 掛起期間持有強 `v8::Global` root、首次 `pull()` 惰性開啟遠端讀取、單次上限 `64 KiB`（BYOB 直接寫入 `byobRequest.view`），`textStream()` 共用同一 source 與 workspace 既有 `encoding_rs::UTF_8.new_decoder()`；不選在 `dom` 新增 `GcObject`（`0-2B`）或純強持有 `FxHashMap`（`0-2C`）。
- **2026-12-11（`0-3A`）**：於既有 `dom_api::BlobReadSink`／`BlobReadEvent` 與 `renderer::BlobReaderManager` 擴充混合同步／非同步 `start_stream_read`＋`pull_read -> BlobPullResult`（`u64` 嚴格比對 `expected_len`、維持 `dom_api`／`dom_js` 零 `ipc` 依賴）；`Blob.prototype.{stream,textStream}` 僅於 `dom_js` 安裝並以 `this` 的 creation context 處理 realm 與 detached frame；不選交出 `ipc::data_pipe::Consumer` 至 `dom_js`（`0-3B`）或強制每塊排 task 的純 async `pull_read`（`0-3C`）。
- **2026-12-11（`0-4A`）**：拆為 2 個階段實作（第 1 階段：`dom_api`／`renderer::blob` pull-driven 層；第 2 階段：`dom_js` `HostByteSources`、`Blob.stream()`／`Blob.textStream()`、端對端測試、WPT 與收尾）；不選單段合併（`0-4B`）或 3 段切分（`0-4C`）。

## 待決定

無。

## 之後的可能

- 重用 `HostByteSources` 串接 Fetch `Response.body`（與 streaming `Request.body`）。
- 實作 Encoding API 的 `TextDecoderStream` 與 `TextEncoderStream`。
- 實作 `RegisterBlobStream` 串流上傳通道，解除 renderer 上傳超過 `64 MiB` 單次記憶體 `Blob` 的限制（可視需要搭配 Browser 側 spill-to-disk 與 IndexedDB 串流寫入）。

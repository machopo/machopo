# RFC 0190：Web Streams 核心

- 開始日期：2026-12-10
- 狀態：✅ 已完成：2026-12-11
- 細節：無
- 進度：`progress.md`

## 摘要

於 `crates/dom_js/src/` 下新增純 safe Rust 的 `streams` 模組，為 JS 執行環境（`Window`、`DedicatedWorker`、`SharedWorker`）實作 WHATWG Streams Standard 全部 13 個核心介面（含 Default `ReadableStream`／`WritableStream`／`TransformStream`、queuing strategies、`tee()`、`values()`／`[Symbol.asyncIterator]`、`ReadableStream.from()`、`pipeTo()`／`pipeThrough()`，以及 Readable Byte Streams／BYOB 3 個介面與 `read(view, { min })`）。所有 stream 內部狀態與 Promise reaction 狀態物件直接寄宿在 V8 heap 的 internal fields 與 per-isolate `v8::Private::for_api` brand 內（零新增 `elise` `GcObject`、零長駐 `v8::Global` 表、零新增 `unsafe`、零新增外部 crate 且 `Cargo.lock` 零變動、`dom_wasm` WIT 零擴張）；BYOB 沿用既有的零複製 `BackingStore` 轉移；`pipeTo({ signal })` 透過擴充既有 [abort.rs](../../crates/dom/src/abort.rs) 的 `AbortAlgorithm`（新增 `callback_id: u64` 與 `callback: elise::JsEdge`）在 `abort` 事件派發前保序執行，`WritableStreamDefaultController.signal` 直接內嵌既有 `dom::AbortController`。本 RFC 不含 Fetch／Blob／Encoding 消費者接線與 Transferable Streams，與排程中的 [RFC 0187](../0187-document-write/README.md)（`document.write`，HTML parser）及 [RFC 0054](../0054-chrome-cdp/README.md) 完全零檔案重疊。

## 動機

1. **解除多個 Web API 的共同前置缺口**：目前 `machopo` 尚未實作任何 WHATWG Streams 介面，使 [docs/limitations.md](../../docs/limitations.md) 中的 `Blob.stream()`、`Blob.textStream()`、串流 `fetch()` `Response.body`／`Request.body`、`TextDecoderStream`／`TextEncoderStream`，以及未來的 `CompressionStream`／`DecompressionStream` 皆無法推進。
2. **避免未來接線時二次返工**：`Blob.stream()` 與 Fetch `Response.body` 在規範中皆為 readable byte stream（須同時支援 default reader 與 `{ mode: "byob" }` reader），因此在獨立的核心 RFC 一次補齊含 BYOB 的完整 13 個介面，後續各消費者 RFC 只需透過 `dom_js` 內部 Rust helper 接入既有的 `ipc::data_pipe` 與 `BlobReaderManager` 即可，無需回頭拆改 `ReadableStream` 內部 controller、`getReader()` 與 `tee()`。
3. **對齊既有 WPT**：上游 `../third_party/wpt/streams/`（排除 `transferable/` 與實驗性 `owning-type*.tentative.any.js`）共 71 份標準主測（外加 10 份 `crashtests/` 與 1 份 `invalid-realm.tentative.window.js`）目前全數尚未納管。

**目標**（確認決定 `0-1A`、`0-2A`、`0-3A`、`0-4A`、`0-5A`）：

- **完整 13 個核心介面（`0-1A`）**：
  - Default 路徑（10 個）：`ReadableStream`（含 `locked`、`cancel()`、`getReader()`、`pipeThrough()`、`pipeTo()`、`tee()`、`values()`、`[Symbol.asyncIterator]` 與靜態方法 `ReadableStream.from()`）、`ReadableStreamDefaultReader`、`ReadableStreamDefaultController`、`WritableStream`、`WritableStreamDefaultWriter`、`WritableStreamDefaultController`、`TransformStream`、`TransformStreamDefaultController`、`ByteLengthQueuingStrategy`、`CountQueuingStrategy`。
  - Readable Byte Streams（3 個）：`ReadableByteStreamController`、`ReadableStreamBYOBReader`、`ReadableStreamBYOBRequest`（`type: "bytes"`、`autoAllocateChunkSize`、`getReader({ mode: "byob" })`、`byobRequest`、pull-into descriptor 佇列與 byte `tee()`）。
- **純 Rust + V8 heap 狀態模型（`0-2A`）**：全程實作於 `crates/dom_js/src/` 下的 `streams` 子模組，沿用 [exception.rs](../../crates/dom_js/src/exception.rs) 的 internal fields + `v8::Private::for_api` brand 慣例，零新增 `elise` `GcObject`、零長駐 `v8::Global`、零跨 heap `JsEdge` 寫屏障熱路徑成本，跨 realm 錯誤與物件一律切進目標物件 creation context 並使用原生 V8 intrinsic API 防止 primordial 污染。
- **BYOB 零複製轉移與 `min` 選項（`0-3A`）**：`TransferArrayBuffer` 沿用 [serialize.rs](../../crates/dom_js/src/serialize.rs) 的 `get_backing_store()` → `detach(None)` → `v8::ArrayBuffer::with_backing_store()`；依 WHATWG Streams WebIDL（無 `[AllowShared]`／`[AllowResizable]`）拒絕 `SharedArrayBuffer`、resizable `ArrayBuffer`、已 detached 與 `!is_detachable()` buffer；完整支援 `ReadableStreamBYOBReader.read(view, { min })`。
- **`AbortSignal` 內部演算法整合（`0-4A`）**：擴充既有 `dom::AbortAlgorithm`（新增 `callback_id: u64` 與 `callback: elise::JsEdge`）與 `ScriptHost::run_abort_callback`，讓 `pipeTo({ signal })` 的 abort 步驟嚴格早於 `abort` 事件派發並隨 `finalize()` 移除；`WritableStreamDefaultController.signal` 直接內嵌既有 `dom::AbortController` 並複用 `dom_api` 的 `signal_abort`。
- **分 4 段落地（`0-5A`）**：每段各自附單元測試、突變測試並對齊該章節 WPT 目錄。

**不在範圍內**（留待後續 RFC）：

- `Blob.stream()`、`Blob.textStream()`（以及大於 `64 MiB` 的本地串流上傳）。
- Fetch 整合：`Response.body`、`Request.body`、`new Response(readableStream)` 與串流 `fetch()`。
- Encoding／Compression 整合：`TextDecoderStream`、`TextEncoderStream`、`CompressionStream`、`DecompressionStream`。
- Transferable Streams（`structuredClone()`／`postMessage()` 傳遞 `ReadableStream`／`WritableStream`／`TransformStream`，WPT `streams/transferable/` 13 份；後續可直接建構在既有 `MessageChannel` + `pipeTo()` 之上）。
- 非標準實驗提案 `type: "owning"`（`streams/readable-streams/owning-type*.tentative.any.js` 3 份）。
- `dom_wasm`（`machopo:dom` WIT）擴充：`dom_wasm` 為 WASI 0.3 無 JS 文件模式，原生具備 `stream<T>`／`future<T>`，未來若有串流 I/O 需求會直接橋接底層 `ipc::data_pipe`，不包裝 JS Web Streams 物件。

**相關現況文件**：

- 已同步更新 [docs/architecture.md](../../docs/architecture.md)、[docs/limitations.md](../../docs/limitations.md)、[crates/dom_js/README.md](../../crates/dom_js/README.md) 與 [crates/dom/README.md](../../crates/dom/README.md)；驗收、WPT 與突變測試結果見 [progress.md](progress.md)。

## 設計概要

- 在 `Window`、`DedicatedWorker` 與 `SharedWorker` 的全域物件上暴露全部 13 個標準 Web Streams 建構子，每個 realm 擁有各自獨立的建構子、prototype 與 per-global `ByteLengthQueuingStrategy.prototype.size`／`CountQueuingStrategy.prototype.size` 函式身分。
- 網頁可建立自訂 default stream 與 byte stream（`new ReadableStream({ type: "bytes", autoAllocateChunkSize, pull, cancel })`），透過 `getReader()`、`getReader({ mode: "byob" })`（含 `read(view, { min })`）或 `for await (const chunk of stream)`／`stream.values({ preventCancel })` 消費，以 `ReadableStream.from(iterable)` 包裝同步／非同步 iterable，以 `tee()` 分流為兩個互不干擾的分支（byte stream 依規範 clone 另一分支或轉移給待命中 pull-into request），並以 `pipeTo(writable, { preventClose, preventAbort, preventCancel, signal })` 與 `pipeThrough(transform, options)` 串接背壓、關閉與錯誤／`AbortSignal` 傳播。
- 所有對外部物件的屬性讀取（如 `start`／`pull`／`cancel`／`write`／`close`／`abort`／`transform`／`flush`／`size`／`highWaterMark`／`then`）嚴格遵循 WHATWG Streams 規範求值次數與順序；內部 Promise 鏈均透過原生 `Promise` 反應接線並在規範標記 `[[PromiseIsHandled]] = true` 處呼叫 `mark_as_handled()`，避免產生假的 `unhandledrejection`。
- 後續消費者 RFC（如 `Blob.stream()`、`Response.body`）可在 `dom` 物件上以單一既有 `elise::JsEdge` 保存 V8 `ReadableStream` wrapper，並呼叫 `dom_js` 內部的建立／`enqueue`／`close`／`error`／`is_locked`／`is_disturbed` Rust helper 驅動背壓。

## 詳細設計

### 共用架構（`crates/dom_js/src/` 下之 `streams` 子模組）

- **Realm 安裝與 per-context 快取**：於 `Window`、[worker.rs](../../crates/dom_js/src/worker.rs) 與 iframe 建立新 V8 context 時，由 [templates.rs](../../crates/dom_js/src/templates.rs) 呼叫 `streams::install(scope, global)` 掛上 13 個不可列舉的 lazy interface property，並將 per-context 介面 constructor／prototype 與快照 intrinsic（`%Promise%`、`%AsyncIteratorPrototype%`、`%ArrayBuffer%`、`%Float16Array%` 與 queuing strategy 快取 `size` 函式）存於 `v8::Context::get_extras_binding_object` 的 `v8::Private::for_api("machopo:WebStreamsRealm")` 紀錄（`MAX_RECORD_FIELDS = 33`）；isolate 層 `StreamsCache` 僅保存 `ObjectTemplate`、`FunctionTemplate` 與遞增 `next_abort_callback_id`，不放跨 realm JS 值或 context `v8::Global`。
- **Brand 與內部槽布局**：
  - 每個公開介面與內部複合 record 共用 `StreamsCache::record_templates` 依槽位數快取的 `v8::ObjectTemplate`，公開實例與 async iterator 另以 per-isolate `v8::Private::for_api("machopo:WebStreamsBrand")` 標記品牌，拒絕跨介面偽造與無效建構子直接 `new`（如 `new ReadableStreamDefaultController()` 拋 `TypeError`）。因 `rusty_v8` 的 `v8::PromiseResolver` 無安全 `TryFrom<v8::Value>`，改以快照之原生 `%Promise%` 建構雙槽 `[resolve, reject]` internal record；因 `rusty_v8` 未提供 `From<Local<Float16Array>> for Local<Value>`，BYOB `Float16Array` 還原亦改走快照之原生 `%Float16Array%`；內部 `ArrayBuffer` 配置走快照之原生 `%ArrayBuffer%` 以便過大 `autoAllocateChunkSize` 拋出 `RangeError` 而非觸發 V8 OOM abort。
  - 內部複合 record（FIFO `QueueWithSizes` 的 entry、read／read-into request、write request、`PullIntoDescriptor`、`TeeState`、`ByteTeeState`、`PipeToState`、`AsyncIteratorState`）均僅透過 internal fields 存取（使用者 script 無法取得參考，亦不受 `Object.prototype` 存取器影響）；FIFO 佇列使用 head／tail index + `v8::Array` 與壓縮前移以維持攤銷 O(1) `enqueue`／`dequeue`。
  - Promise reaction（`UponFulfillment`／`UponRejection`）透過 `v8::Function::builder(...).data(...)` 將對應內部狀態物件直接綁在 closure `data` 上，Rust 端不保存任何長駐 `v8::Global<v8::Value>`。
- **跨 realm 與 primordial 防護**：
  - 建立錯誤（`TypeError`／`RangeError`）、結果物件（`{ value, done }`）、`Uint8Array`／BYOB view 與內部 `Promise` 時，依規範切入對應物件的 creation context（*relevant Realm*）；內部串接兩個 `Promise` 時嚴格區分「可被使用者 `.then` 攔截的 `PromiseResolve`」與「不可被 `Promise.prototype.then`／`Object.prototype.then` 攔截的原生 `PerformPromiseThen`（callback 一律回傳 `undefined`）」。
  - `QueueWithSizes` 的 `queueTotalSize` 依規範使用 IEEE 754 `f64`，出隊歸空或出現負零／極小誤差導致 `< 0.0` 時重設為 `+0.0`；`ExtractHighWaterMark` 驗證非 `NaN` 且 `>= 0`（否則拋 `RangeError`）；`ExtractSizeAlgorithm` 驗證 `undefined` 或 callable（否則拋 `TypeError`）。
  - 所有 byte offset／length／element size／`minimumFill` 運算一律使用 checked arithmetic（遵循 [crates/base/README.md](../../crates/base/README.md) 規則），禁止無保護轉型或溢位。

### 1. 第 1 段：底座、Queuing Strategies 與 Default `ReadableStream`

- 安裝基礎設施、WebIDL property descriptor helper（`name`、`length`、`Symbol.toStringTag`、enumerable／configurable、accessor getter／setter brand 檢查）、`QueueWithSizes` 與 Promise 反應 helper。
- `ByteLengthQueuingStrategy({ highWaterMark })` 與 `CountQueuingStrategy({ highWaterMark })`：強制 `init` 含必要欄位 `highWaterMark`（依 WebIDL 轉 `unrestricted double`），每 global 共用唯一一份具名 `size` 函式實例。
- `ReadableStream(underlyingSource, strategy)`（支援 default 與 `type: "bytes"`；其他非 `undefined` 值依規範拋 `TypeError`）、`ReadableStreamDefaultReader(stream)` 與 `ReadableStreamDefaultController`（`desiredSize`、`enqueue(chunk)`、`close()`、`error(e)`）。
- Default `ReadableStreamTee`（含兩分支 `canceled1`/`canceled2`、`reading`/`readAgain` 重入旗標與共用 `cancelPromise`）。
- `ReadableStream.prototype.values(options)` 與 `[Symbol.asyncIterator]`（指向同一函式物件，回傳繼承自 `%AsyncIteratorPrototype%` 的 async iterator，支援 `next()`、`return(value)` 與 `preventCancel`，並遵守規範的 `ongoingPromise` 序列化與 release lock 時機）。
- `ReadableStream.from(asyncIterable)`（支援 `[Symbol.asyncIterator]` 優先回退 `[Symbol.iterator]`、sync-to-async wrapper、pull／cancel 轉發與 `return()` 呼叫）。

### 2. 第 2 段：`WritableStream` 與 `TransformStream`

- `WritableStream(underlyingSink, strategy)`（拒絕非 `undefined` 的 `type` 鍵值，拋 `RangeError` 依規範）、`WritableStreamDefaultWriter(stream)`（`closed`、`desiredSize`、`ready`、`abort(reason)`、`close()`、`releaseLock()`、`write(chunk)`）與 `WritableStreamDefaultController`（`signal`、`error(e)`）。
- 完整實作 `writable` 四態狀態機（`writable`／`closed`／`erroring`／`errored`）、`inFlightWriteRequest`、`inFlightCloseRequest`、`pendingAbortRequest`、`backpressure` 轉換，以及 `readyPromise`／`closedPromise` 的建立、替換與 `mark_as_handled()`。
- `WritableStreamDefaultController.signal` 直接透過 `dom` 既有 `create_abort_controller(context)` 建立並保存在 controller 的 internal field；執行 `WritableStreamDefaultControllerErrorIfNeeded`／`WritableStreamAbort` 依規範呼叫 `dom_api` 的 `signal_abort` 中止該 `AbortController` 並寫入對應 `reason`。
- `TransformStream(transformer, writableStrategy, readableStrategy)`（拒絕非 `undefined` 的 `writableType`／`readableType`，拋 `RangeError`）與 `TransformStreamDefaultController`（`desiredSize`、`enqueue(chunk)`、`error(reason)`、`terminate()`），完整處理 `startPromise`、`backpressure`／`backpressureChangePromise`、`transform()`、`flush()` 與 `cancel()`（含 WHATWG 規範新增的 transformer `cancel(reason)` callback）。

### 3. 第 3 段：`AbortAlgorithm` 內部 hook 與 `pipeTo()`／`pipeThrough()`

- 依 `0-4A` 修改 [crates/dom/src/abort.rs](../../crates/dom/src/abort.rs)、[crates/dom_api/src/abort.rs](../../crates/dom_api/src/abort.rs) 與 `ScriptHost`：
  - `AbortAlgorithm` 新增 `callback_id: u64` 與 `callback: elise::JsEdge`（不新增 `GcObject` 型別）。
  - `Cx` 新增 `add_callback_abort_algorithm(signal, id) -> Gc<AbortAlgorithm>`（回傳物件供 `dom_js` 以 `set_strong` 填入 callback 並呼叫 `update_kept`）與 `remove_callback_abort_algorithm(signal, id)`（依 `callback_id` 移除並更新 `update_kept`）。
  - `Cx::run_abort_algorithms` 改回傳 `Vec<AbortAction>`（`Fetch(Gc<FetchRecord>)` | `Callback(Gc<AbortAlgorithm>)`），保留原始註冊順序；`dom_api::abort::signal_abort` 於 `fire_event("abort")` 之前逐筆分派 `abort_fetch` 或 `host.run_abort_callback(&alg)`（`dom_wasm` 實作為空並註解無 JS abort callback）。
- 實作 `ReadableStreamPipeTo(source, dest, preventClose, preventAbort, preventCancel, signal)`：
  - 入口參數驗證失敗（非 `ReadableStream`／`WritableStream`、任一側 `locked`、`signal` 非 `undefined` 且非 `AbortSignal`）一律回傳 rejected `Promise` 而非同步擲錯。
  - 若 `signal` 已 `aborted` 立即走 `abortAlgorithm`（依 `preventAbort`／`preventCancel` 並行觸發 `WritableStreamAbort` 與 `ReadableStreamCancel`）；否則註冊內部 callback `AbortAlgorithm`。
  - 嚴格實作 `currentWrite` 追蹤、`shuttingDown` 防重入、背壓等待 `dest` `readyPromise`、forward／backward 錯誤與關閉傳播、`shutdownWithAction`／`shutdown` 與 `finalize(isError, error)`（清除 abort algorithm 並釋放兩側 reader／writer lock）。
- 實作 `ReadableStream.prototype.pipeThrough(transform, options)`：同步檢查 `this` brand、讀取 `transform.readable`／`transform.writable`（驗證兩者型別與未鎖定）與 `options`（`preventClose`／`preventAbort`／`preventCancel`／`signal`），啟動 `ReadableStreamPipeTo` 並將其回傳 promise 呼叫 `mark_as_handled()` 後回傳 `transform.readable`。

### 4. 第 4 段：Readable Byte Streams（BYOB）、`idlharness`、WPT 納管與文件收尾

- 實作 `ReadableByteStreamController`（`byobRequest`、`desiredSize`、`close()`、`enqueue(chunk)`、`error(e)`）、`ReadableStreamBYOBReader(stream)`（`closed`、`read(view, options)`、`releaseLock()`、`cancel(reason)`）與 `ReadableStreamBYOBRequest`（`view`、`respond(bytesWritten)`、`respondWithNewView(view)`）。
- 依 `0-3A` 實作 `TransferArrayBuffer`（零複製 `BackingStore` 轉移）、`CanTransferArrayBuffer`（拒絕 `SharedArrayBuffer`、resizable `ArrayBuffer`、已 detached 與 `!is_detachable()`）、view 建構子還原（`Int8Array`..`BigUint64Array`、`Float16Array` 若 V8 暴露、`Float32Array`、`Float64Array`、`DataView`，保留原始 TypedArray 種類與 `elementSize`）。
- 實作 `pendingPullIntos` 佇列、`queue`／`queueTotalSize`、`autoAllocateChunkSize`（`[EnforceRange] unsigned long long`，`0` 拋 `TypeError`）、`read(view, { min = 1 })` 跨 pull 累積至 `minimumFill`、`respond()` 與 `respondWithNewView()`（含在 `close()` 後對已清空 pull-into 執行 `respond(0)`）、`byobRequest` 惰性建立與失效化，以及 `ReadableByteStreamTee`（含 `pullWithDefaultReader`／`pullWithBYOBReader`、`CloneAsUint8Array` 與雙分支 cancel 協調）。
- `ReadableStream.prototype.getReader(options)` 依 `options.mode` 分派 `undefined`（`DefaultReader`）與 `"byob"`（非 byte stream 拋 `TypeError`；其他字串拋 `TypeError`）。
- 正式於 [tests/wpt/include.txt](../../tests/wpt/include.txt) 納管本 RFC 涵蓋之 `streams/` 測試（`serviceworker` 變體照慣例於 `.ini` 停用），刪除暫存的 `mutate-stage1..4.toml`，並更新現況文件。

### 測試

- **第 1 段**：`dom_js`／`shell` 整合測試（queuing strategies、default read／enqueue／pull／cancel、backpressure、重入 strategy、default `tee()`、`for await`／`values({ preventCancel })`、`ReadableStream.from()`、cross-realm `TypeError`），第 1 段突變測試，以及定向執行 WPT `streams/queuing-strategies.any.js`、`streams/queuing-strategies-size-function-per-global.window.js` 與 `streams/readable-streams/`（19 份標準主測）。
- **第 2 段**：`dom_js`／`shell` 整合測試（`WritableStream` 四態切換、abort 與 `controller.signal` 連動 `AbortSignal.any()`、backpressure、`TransformStream` `transform`/`flush`/`cancel`/`terminate`），第 2 段突變測試，以及定向執行 WPT `streams/writable-streams/`（15 份）與 `streams/transform-streams/`（11 份）。
- **第 3 段**：`dom_js`／`shell` 整合測試（`AbortAlgorithm` 執行早於 `"abort"` listener 且不受 `stopImmediatePropagation()` 影響、`finalize()` 移除 algorithm 釋放 `must_be_kept`、`pipeTo` 選項與雙向傳播、`pipeThrough` 標記 promise handled），第 3 段突變測試，以及定向執行 WPT `streams/piping/`（13 份）。
- **第 4 段**：`dom_js`／`shell` 整合測試（BYOB 零複製轉移 detach 原 buffer、`SharedArrayBuffer`／resizable／Wasm memory 拒絕、`autoAllocateChunkSize`、`read(view, { min })`、`respondWithNewView`、byte `tee()`、worker 執行環境），第 4 段突變測試，定向執行 WPT `streams/readable-byte-streams/`（10 份）與 `streams/idlharness.any.js`，以及全 workspace 測試、`cargo fmt --check`、clippy 與 `scripts/sanity.py` 全項。
- **GC 驗證**：第 3 段會在既有 `dom::AbortAlgorithm` 增加 1 條 `elise::JsEdge`；整份 RFC merge 回 `main` 後依慣例手動觸發一次 `gc.yml`（matrix／fuzz）。
- **無視覺變動**：屬純 JS Web API，不另新增 `about:demo` 區塊或視覺情境測試。

### 分階段

1. **第 1 段**：`streams` 基礎設施、`ByteLengthQueuingStrategy`／`CountQueuingStrategy`、default `ReadableStream`／reader／controller、default `tee()`、`values()`／`[Symbol.asyncIterator]` 與 `ReadableStream.from()`。
2. **第 2 段**：`WritableStream`／writer／controller（含 `controller.signal` 內嵌 `dom::AbortController`）與 `TransformStream`／controller。
3. **第 3 段**：`dom::AbortAlgorithm` 內部 callback hook（`0-4A`）、`pipeTo()` 與 `pipeThrough()`。
4. **第 4 段**：Readable Byte Streams（`ReadableByteStreamController`、`ReadableStreamBYOBReader`、`ReadableStreamBYOBRequest`，含 `read(view, { min })` 與 byte `tee()`）、`idlharness`、WPT 納管、清理暫存 mutate spec 與文件定稿。

## 缺點

- **WebIDL descriptor 手動維護**：不經由 `dom_api` 的 `declare!` 巨集產生 13 個介面的 prototype，須透過共用 helper 維護並依賴 `streams/idlharness.any.js` 驗證細節（`name`、`length`、property attributes、constructor checks）。
- **V8 專屬實作**：狀態機與 V8 C++ API 緊密結合，僅服務 `dom_js`（但 `dom_wasm` 屬 WASI 0.3，未來直接對接 `ipc::data_pipe` 與 WIT 原生 `stream<u8>`，不受影響）。
- **規範微任務細節密度高**：WHATWG Streams 的 `pipeTo()`、`tee()` 與 BYOB pull-into 佇列對 Promise 建立次數與微任務排程極度敏感，實作時必須逐條對照規範演算法編號撰寫。

## 理由和其他做法

- **為什麼納入完整 13 個介面含 BYOB（`0-1A`）而非僅 10 個 default 介面（`0-1B`）或連同 Fetch／Blob／Encoding 一次接完（`0-1C`）？**：`0-1B` 雖少 1 段，但後續接 `Blob.stream()` 與 Fetch `Response.body`（皆為 readable byte stream）時必須回頭修改 `ReadableStream` 內部架構；`0-1C` 把 Fetch body 的 `disturbed`/clone/redirect/range 互動全綁進同一份 RFC 導致範圍過大。`0-1A` 剛好將核心 Streams 引擎一次收斂完整，後續各消費者 RFC 可平行或獨立疊加。
- **為什麼將內部狀態放進 V8 heap（`0-2A`）而非新增 `elise` `GcObject` 跨三層切分（`0-2B`）或內嵌自寫 JS bootstrap（`0-2C`）？**：Web Streams 幾乎全是 `any` chunk、JS callback 與 Promise reaction 鏈，`dom_api` 操作內不可配置 V8 物件或重入 script，`0-2B` 只會製造數十個轉接 hook 與十餘種含大量 `JsEdge` 的 `GcObject`，卻無法讓 `dom_wasm` 複用；`0-2C` 則面臨嚴重的 primordial 污染防護與 Rust 除錯／mutation test 維護負擔。`0-2A` 兼顧純 safe Rust、GC 安全與微任務熱路徑效能。
- **為什麼 BYOB 採零複製 `BackingStore` 轉移並含 `read(view, { min })`（`0-3A`）而非複製 bytes（`0-3B`）或暫略 `min`（`0-3C`）？**：`serialize.rs` 已證明 `get_backing_store()` → `detach(None)` → `with_backing_store()` 在現有 `rusty_v8` 上安全可靠，`0-3B` 平白引入 O(N) memcpy 違背 BYOB 初衷；`min` 僅多約 30–50 行 `minimumFill` 邏輯，省下 `0-3C` 留下整份失敗測試的技術債。
- **為什麼擴充 `dom::AbortAlgorithm` 加 `JsEdge`（`0-4A`）而非在 `dom_js::State` 放 `HashMap<u64, v8::Global>`（`0-4B`）或掛普通 `"abort"` listener（`0-4C`）？**：`0-4B` 在 `AbortController` 與懸掛 `pipeTo` 同時不可達時會造成永久強根洩漏；`0-4C` 晚於內部 abort algorithms 執行且易受 `stopImmediatePropagation()` 干擾，直接違反規範。`0-4A` 零洩漏且嚴格符合時序。
- **為什麼分 4 段（`0-5A`）而非 3 段（`0-5B`）或 5 段（`0-5C`）？**：`0-5B` 將 `Writable`/`Transform` 與 `AbortAlgorithm`/`pipeTo` 擠在單一逾 3,000 行階段難排查；`0-5C` 把高度耦合 `DefaultReader` 的 `tee()`／`asyncIterator`／`from()` 拆開只多增加整輪編譯測試時間。

## 先例

- **Chromium（Blink）**：早期以 V8 Extras（JS）實作，2019 年全面重寫為 `//third_party/blink/renderer/core/streams/` 的 C++ + Oilpan 實作，並與 `core/fetch/`、`core/fileapi/`、`modules/encoding/` 解耦；BYOB 採 `ArrayBufferContents` 零複製轉移並支援 `read(view, { min })`；`PipeToEngine` 直接註冊至 `AbortSignal::AddAlgorithm` 並於 finalize 移除；`WritableStreamDefaultController` 內嵌一組 `AbortController`。
- **Firefox（SpiderMonkey）**：同樣從自託管 JS 逐步重寫為引擎內 C++ 實作，與 JS GC 緊密整合以避免 primordial 污染與跨邊界開銷。
- **與 Chromium 刻意不同的地方**：`machopo` 沒有將 Streams 物件放進 `elise`（對應 Oilpan），而是直接寄宿於 V8 heap internal fields（`0-2A`），因為 `machopo` 的 `dom`/`elise` 與 V8 分離，Web Streams 幾乎無需與 layout/DOM 樹互動，留在 V8 heap 反而更貼近 Blink 在同一 GC graph 內零邊界追蹤的優勢。

## 已決定的事項

2026-12-10（使用者確認）：

1. **`0-1A`（功能範圍）**：納入 WHATWG Streams 全部 13 個核心介面（10 個 default 介面含 `ReadableStream.from()`、`values()`／`[Symbol.asyncIterator]`、`tee()`、`pipeTo()`／`pipeThrough()`，加上 3 個 Readable Byte Streams／BYOB 介面）；排除 Fetch／Blob／Encoding／Compression 接線、Transferable Streams、`type: "owning"` 實驗提案與 `dom_wasm` WIT 擴充。不選 `0-1B`（先排除 BYOB 造成後續接線返工）與 `0-1C`（將 Fetch／Blob／Encoding 混入導致單份 RFC 過大）。
2. **`0-2A`（實作層級與 GC 模型）**：純 safe Rust 實作於 `crates/dom_js/src/` 下的 `streams` 子模組，內部狀態與 Promise reaction 狀態物件全部寄宿於 V8 heap 的 internal fields + per-isolate `v8::Private::for_api` brand（沿用 `exception.rs` 慣例），零新增 `elise` `GcObject`、零長駐 `v8::Global` 表。不選 `0-2B`（新增十餘種 `elise` `GcObject` 與大量 `JsEdge`／trait 樣板且 `dom_wasm` 仍用不上）與 `0-2C`（內嵌自寫 JS bootstrap 的 primordial 污染與維護風險）。
3. **`0-3A`（BYOB buffer 轉移與 `read(view, { min })`）**：沿用 `serialize.rs` 的零複製 `BackingStore` 轉移（`get_backing_store()` → `detach(None)` → `v8::ArrayBuffer::with_backing_store()`），依 WebIDL 拒絕 `SharedArrayBuffer`、resizable `ArrayBuffer`、已 detached 與 `!is_detachable()` buffer，並完整支援 `reader.read(view, { min })`。不選 `0-3B`（複製 bytes 違反 BYOB 初衷）與 `0-3C`（暫略 `min` 卻犧牲 `read-min.any.js`）。
4. **`0-4A`（`AbortSignal` 整合方式）**：在既有 `dom::AbortAlgorithm` 新增 `callback_id: u64` 與 `callback: elise::JsEdge`，`Cx::run_abort_algorithms` 改回傳保序 `Vec<AbortAction>`，於 `ScriptHost` 新增 `run_abort_callback` 在 `fire_event("abort")` 前執行並隨 `pipeTo` `finalize()` 移除；`WritableStreamDefaultController.signal` 直接內嵌既有 `dom::AbortController` 並複用 `dom_api` 的 `signal_abort`。不選 `0-4B`（`dom_js::State` `HashMap<u64, v8::Global>` 造成強根洩漏）與 `0-4C`（普通 `"abort"` listener 違反規範順序）。
5. **`0-5A`（分階段切法）**：分 4 段落地（第 1 段底座 + Queuing Strategies + default `ReadableStream`；第 2 段 `WritableStream` + `TransformStream`；第 3 段 `AbortAlgorithm` callback hook + `pipeTo()`／`pipeThrough()`；第 4 段 Readable Byte Streams／BYOB + `idlharness` + WPT 納管與文件收尾）。不選 `0-5B`（3 段過重）與 `0-5C`（5 段拆過細）。

2026-12-11（使用者確認）：

6. **`4-1A`（第 4 段 `tests/wpt/include.txt` 納管範圍）**：正式納管 71 份標準主測、6 份僅依賴核心 Streams 的自足 `crashtests/`（`piping/crashtests/shutdown.html`、`readable-byte-streams/crashtests/tee-locked-stream.any.js`、`readable-byte-streams/crashtests/from-cross-realm.html`、`readable-streams/crashtests/garbage-collection.any.js`、`readable-streams/crashtests/strategy-worker-terminate.html`、`writable-streams/crashtests/garbage-collection.any.js`；其中 `from-cross-realm.html` 若實測僅因 `window.open()` 逾時再排除或加註），以及 `transform-streams/invalid-realm.tentative.window.js`；排除 4 份依賴範圍外 API（Transferable `WritableStream`、OPFS `navigator.storage.getDirectory()`、Fetch streaming `new Response(rs).text()`）的 `crashtests/`。不選 `4-1B`（漏掉現成 GC 與 detached-realm 回歸防護）與 `4-1C`（引入 4 份缺 API 的 `TIMEOUT` 或空殼 `.ini`）。

## 待決定

無。

## 之後的可能

- `Blob.stream()`、`Response.body`／`Request.body`／`new Response(readableStream)` 與串流 `fetch()`（直接橋接既有的 `ipc::data_pipe` 與 `BlobReaderManager`）。
- `TextDecoderStream` 與 `TextEncoderStream`（重用既有 `TextDecoder`／`TextEncoder` 編解碼核心）。
- `CompressionStream` 與 `DecompressionStream`（重用 workspace 既有的 `flate2` 等壓縮 crate）。
- Transferable Streams（於 `serialize.rs` 與既有 `MessageChannel`／`pipeTo()` 上實作 cross-thread／cross-process stream transfer，納管 `streams/transferable/`）。
- `dom_wasm` 側透過 WASI 0.3 原生 `stream<u8>` 直接橋接 `ipc::data_pipe`（不經 JS Web Streams）。

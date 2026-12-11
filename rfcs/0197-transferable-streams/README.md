# RFC 0197：Transferable Streams（`ReadableStream`、`WritableStream` 與 `TransformStream` 跨 realm／worker／行程轉移）

- 開始日期：2026-12-11
- 狀態：✅ 已完成：2026-12-11
- 細節：驗收與檢查紀錄見 [progress.md](./progress.md)

## 摘要

承接 [RFC 0190](../0190-web-streams/README.md) 的 Web Streams 核心與 machopo 既有的 `MessagePort` 跨執行緒／跨行程輸送管線，依 WHATWG Streams Standard（§3.6、§4.6、§5.5）為 `ReadableStream`、`WritableStream` 與 `TransformStream` 實作 `[Transferable]`，支援透過 `structuredClone(..., { transfer })`、`window.postMessage()`、`worker.postMessage()`、`MessagePort.postMessage()` 與跨站 `iframe`／`SharedWorker` 轉移（零新增 `unsafe`、零新增 `elise` `GcObject` 種類、零新增 `elise::JsEdge`、零新增外部 crate、零新增 IPC router、`dom_wasm` WIT 零擴張）：

- **複用既有 `PortEnd` 並以尾段計數隱藏（`0-1A`）**：使用者明確轉移的 `MessagePort` 維持排在 `ports[0..user_len]`，串流內部 `PortEnd`（`ReadableStream`／`WritableStream` 各 1 條、`TransformStream` 2 條）附加於既有 `ports` 尾端；僅在 `dom::SerializedMessage`、`dom_api::TransferableMessage` 與 `protocol::renderer::TransferableMessage` 新增 `internal_port_count: u32`（跨行程邊界嚴格驗證 `usize::try_from(internal_port_count) <= ports.len()`）。Browser 側 `browser::port_router` 與 `web_contents` 所有既有權限檢查、投遞與清理邏輯自動涵蓋串流隱藏 port，且建立 `MessageEvent.ports` 時僅暴露前 `user_len` 個。
- **隱藏 `dom::MessagePort`＋引擎回呼 hook（`0-2A`）**：複用 [crates/dom/src/message.rs](../../crates/dom/src/message.rs) 既有 `MessagePort`（不建 JS wrapper），於 `PortData` 新增 `stream_callback_id: Cell<u64>`（`0` 為一般使用者 port），沿用 `context.message_ports` 排程、跨執行緒 waker 與 HTML posted message task source FIFO 順序；訊息抵達且 `stream_callback_id != 0` 時跳過 `MessageEvent` 配置，直接呼叫 `dom_api::ScriptHost` 預設 no-op hook 派送至 `crates/dom_js/src/streams/` 的 `transfer.rs`。控制訊息（`pull`、`chunk`、`close`、`error`）於 [crates/dom_js/src/serialize.rs](../../crates/dom_js/src/serialize.rs) 以專屬內部 tag＋`kind` byte 包裹序列化值（免疫 `MessagePort.prototype`、`MessageEvent.prototype` 與 `Object.prototype` 竄改）。`StreamsCache` 維護開啟中端點的 `stream_ports: FxHashMap<u64, StreamPortEntry>`，於終止路徑（`close`／`error`／`cancel`／`abort`／`messageerror`）、執行環境銷毀與 `Caches::drop` 同步移除並關閉底層 port。
- **完整三介面同／跨行程＋14 支 WPT 納管（`0-3A`）**：一次涵蓋 `ReadableStream`、`WritableStream`、`TransformStream` 之同行程與跨行程轉移（`TextDecoderStream`／`TextEncoderStream`／`CompressionStream`／`DecompressionStream` 與 `serialize_for_storage`［IndexedDB／`history`］維持拋 `DataCloneError`）；於 [tests/wpt/include.txt](../../tests/wpt/include.txt) 納管 `streams/transferable/` 全部 11 支非 ServiceWorker 測試，並順手納管 3 支現已自足的 `streams/` crashtest（合計 14 支）。
- **分 2 階段實作（`0-4A`）**：第 1 階段完成跨層隱藏 port 承載與回呼底座（`protocol`、`dom`、`dom_api`、`renderer`、`browser`）；第 2 階段完成 `CrossRealmTransform` 狀態機、`serialize.rs` 轉移接線、測試、WPT 與文件收尾。

## 動機

1. **補齊 WHATWG Streams 正式標準核心缺口**：完成 [RFC 0190](../0190-web-streams/README.md) 與 [RFC 0195](../0195-encoding-and-compression-streams/README.md) 後，核心 `streams/` 目錄中正式定案且不依賴 Service Worker／OPFS 的剩餘缺口僅剩 `Transferable Streams`。
2. **高度複用既有基礎設施**：`MessagePort` 的跨執行緒 `PortEnd`、跨行程 [crates/renderer/src/port_bridge.rs](../../crates/renderer/src/port_bridge.rs)、集中權限控管 [crates/browser/src/port_router.rs](../../crates/browser/src/port_router.rs) 與 `ValueSerializer` 管線 [crates/dom_js/src/serialize.rs](../../crates/dom_js/src/serialize.rs) 皆已完備，無須新增外部 crate 或獨立 IPC 傳輸層。
3. **打通主執行緒與 worker 的零中間緩衝串流協作**：讓 `Window`、`DedicatedWorker` 與 `SharedWorker` 能直接轉移 `ReadableStream`／`WritableStream`／`TransformStream`，搭配既有背壓控制（`backpressurePromise`）逐筆送出任意可 structured-clone 的 JS 值。

### 目標

- `ReadableStream`、`WritableStream` 與 `TransformStream` 可透過 `structuredClone(val, { transfer })`、`window.postMessage`、`worker.postMessage`、`SharedWorker` `port.postMessage`、`MessagePort.postMessage` 與跨站 `iframe` 轉移。
- 未列入 `transfer` 清單、重複出現於 `transfer` 清單、已被鎖定（`locked === true`）、或同時包含 `TransformStream` 與其自身的 `readable`／`writable`（不論先後順序）時，於執行任何轉移步驟（鎖定任何串流、detach 任何 `ArrayBuffer`／`MessagePort`）前原子地拋出 `DataCloneError`。
- 轉移 `TransformStream` 時，若任一端已鎖定，另一端不得被意外鎖定。
- 隱藏串流 port 絕不出現在 `MessageEvent.ports` 中，且與使用者轉移的 `MessagePort` 以任意順序交錯（含 `data` 不含該串流或 `data` 順序不同）時，`MessageEvent.ports` 與還原物件索引皆完全正確。
- `CrossRealmTransformReadable` 與 `CrossRealmTransformWritable` 完整實作背壓（`backpressurePromise` 初始化為 `true`／`false`，依 `pull` 訊號解除）、`chunk`、`close`、`error`、傳送端序列化失敗（`DataCloneError` 同時 error 本端並通知對端關閉）與接收端反序列化失敗（`messageerror` 於接收端 realm 建立 `DataCloneError`、error 本端並通知對端關閉）。
- 對端 `worker.terminate()` 時維持 HTML `MessagePort` 語意，不對存活端偽造 error（僅清理已終止端自身的 `stream_ports`）；呼叫端轉移並啟動讀取後立即丟棄 JS 參照且觸發 GC 時，進行中的傳遞不會提前崩潰或失效。
- `TextDecoderStream`、`TextEncoderStream`、`CompressionStream`、`DecompressionStream` 維持非 `[Transferable]`；`serialize_for_storage`（IndexedDB、`history.pushState`／`replaceState`）對串流維持拋 `DataCloneError`。
- 納管 `streams/transferable/` 11 支非 ServiceWorker WPT 與 3 支自足 `streams/` crashtest。

### 明確不在範圍內

- `streams/transferable/service-worker.https.html`（machopo 尚未實作 Service Worker）。
- 依賴尚未實作之 OPFS `navigator.storage.getDirectory()` 的 2 支 crashtest（`streams/piping/crashtests/cross-piping2.https.html`、`streams/readable-streams/crashtests/from-cross-realm.https.html`）。
- 實驗性 `ReadableStream` `type: "owning"`（3 支 `.tentative.any.js`）。
- 跨網路 `fetch()` `ReadableStream` 上傳與 `WebSocketStream`（另案處理）。
- `TransformStream` 既有上游微任務順序爭議（`whatwg/streams#1296`）。
- `dom_wasm` WIT 擴張。

### 預計解決的 [docs/limitations.md](../../docs/limitations.md) 限制

- 「Bindings 和 DOM API」→ Web Streams：從尚未實作項目移除「Transferable Streams（`structuredClone`／`postMessage` 不可轉移）」，改為註明 `ReadableStream`、`WritableStream` 與 `TransformStream` 支援跨 realm／worker／行程轉移（僅對 JS 暴露，未擴充 `dom_wasm` WIT；`TextDecoderStream`／`TextEncoderStream`／`CompressionStream`／`DecompressionStream` 依規範不可轉移，且串流不可序列化至 IndexedDB／`history`）。

## 設計概要

以轉移 `ReadableStream` `rs` 為例：

```text
Sender realm / process                        Receiver realm / process
  orig rs                                       new rs2
    │ (pipeTo, preventCancel = false)             ▲ (CrossRealmTransformReadable)
    ▼                                             │
  CrossRealmTransformWritable                     │
    │ pack_and_post (chunk / close / error)       │ deliver_stream_port_message
    ▼                                             │
  hidden MessagePort (end1, cb_id_1) ══PortEnd══► hidden MessagePort (end2, cb_id_2)
    ▲                                             │
    │ deliver_stream_port_message                 │ pack_and_post (pull / error)
    └───────────────── (PortBridge / PortRouter) ─┘
```

- 轉移 `WritableStream` `ws` 時方向相反：傳送端建立 `(end1, end2)`，以 `CrossRealmTransformReadable(end1)` 透過內部 `pipeTo(ws)` 餵入原 `ws`，並把 `end2` 隨訊息送至接收端還原為 `CrossRealmTransformWritable(end2)`。
- 轉移 `TransformStream` `ts` 時依 WHATWG Streams §5.5 建立兩組 channel：分別轉移 `ts.readable`（`end_r2`）與 `ts.writable`（`end_w2`），接收端組裝為新的真 branded `TransformStream { readable, writable }`（不觸發可被覆寫的 global `TransformStream` constructor）。

## 詳細設計

### 1. 隱藏 port 承載與跨行程驗證（`0-1A`）

- **`dom::SerializedMessage`（[crates/dom/src/message.rs](../../crates/dom/src/message.rs)）**：新增 `pub internal_port_count: usize`（預設 `0`）。
  - 約定：`ports[0..user_len]` 為使用者明確轉移的 `MessagePort`，`ports[user_len..]` 為串流內部隱藏 `PortEnd`（`user_len = ports.len().saturating_sub(internal_port_count)`）。
  - `dom_api::MessageParam::ship()` 保留 `serialize_message()` 預先寫入 `payload.ports` 尾端的串流 `PortEnd`（使用者 port 置前、串流 port 接續其後，維持 `internal_port_count` 不變）。
  - 投遞 `MessageEvent` 時：`dom` 仍將全部 `payload.ports` 接收為屬於目標 `ExecutionContext` 的 `EventTargetImpl` 並傳入反序列化路徑（確保隱藏 port 立即取得正確的 `owner` 與 `Home`），但 `MessageEventData.ports` **僅**填入前 `user_len` 個使用者 port。
  - 若 `deserialize_message()` 失敗（例如 `locked_to_agent_cluster` 觸發 `messageerror`）或訊息內未引用部分隱藏 port（例如 `postMessage({}, "*", [stream])`），任何未被串流認領的隱藏 port 立即呼叫 `close_message_port()` 釋放，絕不暴露給腳本或遺留於 `context.message_ports`。
- **`dom_api::TransferableMessage` 與 `protocol::renderer::TransferableMessage`（[crates/protocol/src/renderer.rs](../../crates/protocol/src/renderer.rs)）**：各自新增 `pub internal_port_count: u32`（`Default` 為 `0`）。
  - `protocol::renderer::TransferableMessage::check()` 新增嚴格檢查：`usize::try_from(self.internal_port_count).is_ok_and(|n| n <= self.ports.len())`；越界時 Browser 拒收整筆訊息並依既有 `port_router` 路徑關閉所有 `ports`（不 panic、不 underflow）。
  - [crates/renderer/src/port_bridge.rs](../../crates/renderer/src/port_bridge.rs) 與 [crates/dom_js/src/serialize.rs](../../crates/dom_js/src/serialize.rs) 原樣轉發 `internal_port_count`（若訊息因超限降級為 `locked_to_agent_cluster = true`，保留合法 `internal_port_count <= ports.len()` 以避免 `messageerror` 的 `MessageEvent.ports` 洩漏尾段隱藏 port；若 `internal_port_count` 越界則於 `port_bridge::to_protocol` 降級並歸零以符合 `check()`）。
  - `browser::port_router` 與 `browser::web_contents` 既有針對 `message.ports` 的 `ships()`、`deliver_and_arrive()`、`close_all()`、`dropped()` 皆無須複製第二份清單即可覆蓋所有隱藏 port。

### 2. 隱藏 `MessagePort` 回呼與 `ScriptHost` 介面（`0-2A`）

- **`dom::MessagePort`（[crates/dom/src/message.rs](../../crates/dom/src/message.rs)）**：
  - 於內部 `MessagePort` GC 紀錄新增 `stream_callback_id: Cell<u64>`（預設 `0`，零新增 `GcObject` 或 `JsEdge`）。
  - 提供內部 helper：
    - `create_stream_port_pair(owner, local_callback_id) -> (Gc<'gc, EventTargetImpl>, PortEnd)`：建立配對 `(local_end, remote_end)`，為 `local_end` 建立隱藏 `MessagePort`、寫入 `stream_callback_id = local_callback_id`、立即啟用（加入 `owner.message_ports`，但不建立 JS wrapper），回傳 `(local_port, remote_end)`。
    - `attach_stream_port(port, callback_id)`：在接收端反序列化時，為從 `ports[user_len..]` 取出的隱藏 `MessagePort` 設定 `stream_callback_id` 並呼叫 `start_message_port(port)`。
    - `post_stream_port_message(port, payload)`：沿用既有 `post_port_message`（不經 JS wrapper，且若 `payload` 攜帶與 `port` 纏結之對端 port 則照 HTML doomed 規則安全丟棄）。
    - `close_stream_port(port)`：清零 `stream_callback_id` 並呼叫既有 `close_message_port(port)`＋自 `context.message_ports` 移出。
    - `drain_stream_port_callback_ids(context) -> Vec<u64>`（或於 `ExecutionContext` teardown／`forget_port` 時收集非零 `stream_callback_id`），讓宿主通知引擎回收 `StreamsCache::stream_ports`。
  - 當 `take_posted_message_numbered()` 取出的目標 port 帶有非零 `stream_callback_id` 時，`TakenMessage` 標記為內部串流控制訊息；排程端跳過 `MessageEvent` 配置與 DOM event dispatch，直接呼叫 `ScriptHost::deliver_stream_port_message(global, callback_id, payload)`。
- **`dom_api::ScriptHost`**：新增兩個預設 no-op 方法（`dom_wasm` 不實作、WIT 零擴張）：
  - `fn deliver_stream_port_message(&mut self, _global: &dom::GlobalRoot, _callback_id: u64, _payload: Option<dom::SerializedMessage>) {}`（`None` 供控制包意外夾帶 port 時直接轉入 `messageerror` 處理）
  - `fn drop_stream_port(&mut self, _callback_id: u64) {}`
- 移除子 frame 且未走 `unload_document` 時，[crates/dom_js/src/frames.rs](../../crates/dom_js/src/frames.rs) 的 `realms_gone()` 亦同步呼叫 `cx.drain_stream_ports(context)` 並通知 `drop_stream_port()`。

### 3. 控制訊息封裝與 `serialize.rs` 轉移流程（[crates/dom_js/src/serialize.rs](../../crates/dom_js/src/serialize.rs)）

- **Host object tag**：新增 3 個 tag（與既有 `PORT_TAG` 等不衝突）：
  - `READABLE_STREAM_TAG = b'r' as u32`（後接 `u32` port index，指向隱藏段 `ports[user_len..]` 的位置）。
  - `WRITABLE_STREAM_TAG = b'w' as u32`（後接 `u32` port index）。
  - `TRANSFORM_STREAM_TAG = b't' as u32`（後接 2 個 `u32` port index：`readable_port_index`、`writable_port_index`）。
- **原子 `transfer` 預檢（HTML `StructuredSerializeWithTransfer`）**：
  - 掃描 `transfer` 清單時，透過 `streams::common` 的 private brand 辨識 `ReadableStream`、`WritableStream`、`TransformStream`（不接受 `TextDecoderStream` 等 `GenericTransformStream` wrapper）。
  - 建立去重檢查：
    - 同一串流重複出現在 `transfer` → `DataCloneError`。
    - 若 `transfer` 含 `TransformStream` `ts`，同時展開記錄其內部 `ts.readable` 與 `ts.writable` 身份；若 `ts.readable` 或 `ts.writable` 也單獨出現在 `transfer`（不論在 `ts` 之前或之後，對齊 `transform-stream-members.any.js`）→ `DataCloneError`。
    - 依序走訪 `problems` 並檢查 `is_readable_stream_locked`／`is_writable_stream_locked`（`TransformStream` 兩端皆須未鎖定）；任一轉移項目（含同清單內的 `ArrayBuffer`、`MessagePort`、`ImageBitmap`、`OffscreenCanvas` 或 `write_value` 本身）失敗時立即拋出錯誤，**所有串流皆維持原本未鎖定狀態**，不建立任何 port。
  - `write_host_object` 遇到未列入 `transfer` 清單的串流物件（或位於 `serialize_for_storage`）時，直接拋 `DataCloneError`（`streams/` 物件具 V8 internal fields，`is_api_wrapper()`／`is_host_object()` 須確認能攔截所有帶 `WebStreamsBrand` 的物件，避免被 V8 當作一般 JS 物件淺層複製）。
  - 所有檢查與 `serializer.write_value()` 皆成功後，才進入轉移提交階段：逐一呼叫 `streams::transfer::transfer_readable`／`transfer_writable`／`transfer_transform`，把產生的 `remote_end: PortEnd` 依序收集進 `SerializedMessage.ports` 尾端並寫入 `internal_port_count`。
- **延後反序列化初始化**：V8 於 `ValueDeserializer::ReadHostObject` 期間啟用 `DisallowJavascriptExecutionScope`，因此當 `hidden_ports` 非空時先呼叫 `prewarm_transfer_interfaces()` 具現化 5 個介面 prototype，`read_host_object` 內僅配置未初始化的 branded 殼物件並推入 `pending_streams`，待 `drop(deserializer)` 後才呼叫 `finish_deserialize_readable`／`finish_deserialize_writable` 綁定隱藏 port 與建立內部 promise（對齊 HTML `StructuredDeserializeWithTransfer`）；未認領 port 或部分失敗皆主動關閉／`teardown_stream_port()`。
- **控制包序列化（`serialize_stream_control`／`deserialize_stream_control`）**：
  - `enum StreamControlKind: u8 { Pull = 1, Chunk = 2, Close = 3, Error = 4 }`。
  - 送出時於 `SerializedMessage.bytes` 寫入 V8 header＋`STREAM_CONTROL_TAG`（或 1-byte `kind` 前綴接在既有 `ValueSerializer` payload 之前）＋空 transfer list 的 `value` 序列化結果（`Pull` 與 `Close` 不帶額外值）；若 `value` 無法序列化（例如 `Symbol`、函式或未轉移物件），直接回傳 `Err` 並保留 `DataCloneError` 例外。
  - 接收時檢查 `agent_cluster` 與 `kind` 前綴；若 `agent_cluster` 不符、前綴非法或 V8 `ValueDeserializer` 失敗，交由 `transfer.rs` 走 `messageerror` 分支（於串流建立時的 realm 產生 `DOMException(..., "DataCloneError")`）。
  - 注意：`serialize_stream_control` 使用獨立封包格式，不建立 `{ type, value }` 普通 JS 物件，完全免疫 `Object.prototype` setter／getter 污染，並保留循環參照、`DOMException`、`Error` 等所有 V8 structured-clone 型別。

### 4. `CrossRealmTransform` 狀態機（`crates/dom_js/src/streams/` 新增 `transfer.rs`）

- **`StreamPorts` 側表（掛於 `StreamsCache`）**：
  - `next_id: u64`（`checked_add(1)` 防溢位）。
  - `entries: FxHashMap<u64, StreamPortEntry>`，保存：
    - `context: v8::Global<v8::Context>`（串流建立時的 realm）。
    - `port: Persistent<dom::EventTargetImpl>`（隱藏 `MessagePort` 的強參考，終止或 `drop_stream_port` 時釋放並呼叫 `close_stream_port`）。
    - `state: v8::Global<v8::Object>`（plain V8 internal-field record，欄位數 ≤ `MAX_RECORD_FIELDS = 14`，存 `controller`、`backpressure_promise`、`backpressure_resolver` 與 role tag `Readable`／`Writable`）。
  - `teardown_entry(scope, callback_id)`：自 `entries` 移出並呼叫 `cx.close_stream_port(port)`，於所有終止路徑（`Close`、`Error`、`messageerror`、`cancel`、`abort`）立刻執行；`drop_stream_port(callback_id)` 與 `Caches::drop`（`cancel_all_remote()`）亦移除對應項目。
- **`SetUpCrossRealmTransformReadable(scope, port)`（WHATWG Streams §3.6.3）**：
  - 初始 `backpressure_promise` 為未決原生 `%Promise%` pair（`backpressure` 等效於等待 `pull`）。
  - 建立 `ReadableStream`（`highWaterMark = 0`）：
    - `pull(controller)`：若當前 `backpressure_promise` 已存在且已解除則發送 `Pull` 並重設；依規範 §3.6.3 步驟 5 設 `backpressure_promise` 並在 `port` 送出 `Pull`，回傳 `backpressure_promise`。
    - `cancel(reason)`：依 §3.6.3 步驟 6 執行 `PackAndPostMessageHandlingError(port, Error, reason)`；`teardown_entry` 關閉 `port`；若序列化 `reason` 失敗則以該 `DataCloneError` reject，否則 resolve `undefined`。
  - 收到控制訊息：
    - `Chunk(value)`：`default_controller_enqueue(controller, value)`，並 resolve `backpressure_promise`（`undefined`）。
    - `Close`：`default_controller_close(controller)`，resolve `backpressure_promise`，`teardown_entry`。
    - `Error(reason)`：`default_controller_error(controller, reason)`，resolve `backpressure_promise`，`teardown_entry`。
    - `MessageError`：於串流 realm 建立 `DataCloneError` `DOMException`，發送 `Error(err)` 回對端（忽略二次失敗），`default_controller_error(controller, err)`，resolve `backpressure_promise`，`teardown_entry`。
- **`SetUpCrossRealmTransformWritable(scope, port)`（WHATWG Streams §3.6.4）**：
  - 初始 `backpressure_promise` 為未決原生 `%Promise%` pair（須等對端讀端送出 `Pull` 後才放行寫入）。
  - 建立 `WritableStream`（`highWaterMark = 1`）：
    - `write(chunk, controller)`：待 `backpressure_promise` resolve 後，重設 `backpressure_promise` 並呼叫 `PackAndPostMessageHandlingError(port, Chunk, chunk)`（序列化失敗時先送 `Error(err)` 給對端、`teardown_entry` 並 reject `err`；全程使用原生 `PerformPromiseThen` 不碰 `Promise.prototype.then`）。
    - `close()`：依 §3.6.4 不等待 `backpressure_promise`，直接送出 `Close` 並 `teardown_entry`（先前寫入已於 controller 推進前完成，且 port FIFO 順序確保 `Close` 排在最後一筆 `Chunk` 之後；若等待 `backpressure_promise` 會使來源提前關閉而接收端尚未 `read()` 的串流死鎖）。
    - `abort(reason)`：執行 `PackAndPostMessageHandlingError(port, Error, reason)`、`teardown_entry`，序列化失敗時以該 `DataCloneError` reject。
  - 收到控制訊息：
    - `Pull`：resolve `backpressure_promise`（`undefined`）。
    - `Error(reason)`：`wctrl_error_if_needed(controller, reason)`，resolve `backpressure_promise`，`teardown_entry`。
    - `MessageError`：於串流 realm 建立 `DataCloneError` `DOMException`，發送 `Error(err)` 回對端，`wctrl_error_if_needed(controller, err)`，resolve `backpressure_promise`，`teardown_entry`。
  - 傳送端 `transfer_readable(rs)` 透過內部 `pipe_to_internal(rs, writable)`（`prevent_close = prevent_abort = prevent_cancel = false`、`signal = None`）串接並將回傳的 promise 標記 handled（避免對端 cancel／error 時冒出 spurious `unhandledrejection`）；`transfer_writable(ws)` 同理。另修正 `pipe.rs` 的 `pipe_loop()`：當 `writer.ready` 已處於 `PromiseState::Fulfilled` 時直接呼叫 `pipe_read_next()`（對齊 Blink `PipeToEngine`），避免排在來源 `start` fulfillment microtask 之後誤設 `pullAgain = true` 而多觸發一次 `pull()`。
- **`TransformStream` 還原**：於 `crates/dom_js/src/streams/transform.rs` 補 `create_transform_stream_from_ends(scope, readable, writable)`，直接建立 `Brand::TransformStream` 實例並將反序列化得到的 `readable` 與 `writable` 寫入內部槽位（對齊 `transform-stream.html` 的 brand check）。

### 5. 測試

- **第 1 階段測試**：
  - `crates/protocol`：`TransferableMessage::check()` 接受 `internal_port_count == 0` 與 `== ports.len()`、拒絕 `internal_port_count > ports.len()`（含 `u32::MAX`）。
  - `crates/dom`：`create_stream_port_pair`／`attach_stream_port`／`post_stream_port_message`／`close_stream_port`、FIFO 順序、`MessageEvent.ports` 只暴露 `ports[0..user_len]`、隱藏 port 繞過 `MessageEvent`，以及 `ExecutionContext` 清理回傳待回收的 `stream_callback_id`。
  - `crates/renderer`（`port_bridge`）：`internal_port_count` 往返保留，以及超限／`placeholder` 降級時正確清零並交由關閉路徑處置。
  - 第 1 階段暫存 mutation spec，覆蓋 `check()` 上界、`MessageEvent.ports` 切片、隱藏 port 分流與 teardown 回收。
- **第 2 階段測試**：
  - `crates/dom_js/tests/it/streams.rs`：`structuredClone` 轉移 `ReadableStream`／`WritableStream`／`TransformStream`、未列 `transfer`／重複／已鎖定／`[ts, ts.readable]`／`[ts.writable, ts]` 原子 `DataCloneError`（驗證另一端保持未鎖定）、`TextDecoderStream`／`CompressionStream` 拒收與 `serialize_for_storage` 拒收、與 `MessagePort` 交錯順序不污染 `MessageEvent.ports`、背壓與循環參照／`Symbol` 失敗 `reason`、`Object.prototype`／`MessagePort.prototype`／`Promise.prototype.then` 竄改免疫、未被 `data` 引用的 transferred stream 立即釋放隱藏 port，以及終止／取消／error／context teardown 後 `active_stream_ports() == 0`。
  - `crates/shell/tests/it/`：跨行程（跨站 iframe）`ReadableStream`／`WritableStream`／`TransformStream` 傳輸（含傳送 `WebAssembly.Module` 觸發 `messageerror` 雙向報錯）、`DedicatedWorker`（含 `worker.terminate()` 不對存活端報錯）與 `SharedWorker` 端對端測試。
  - **WPT**：實際於 [tests/wpt/include.txt](../../tests/wpt/include.txt) 納管 12 支測試（零 `.ini`／零 `expected: FAIL`）：
    - `streams/transferable/`（11 支）：`deserialize-error.window.js`、`gc-crash.html`、`readable-stream.html`、`reason.html`、`shared-worker.html`、`transfer-with-messageport.window.js`、`transform-stream-members.any.js`、`transform-stream.html`、`window.html`、`worker.html`、`writable-stream.html`。
    - `streams/` 自足 crashtest（1 支）：`readable-streams/crashtests/exception-during-size-while-pulling.html`（原預計一併納管的 `piping/crashtests/cross-piping.html` 與 `readable-byte-streams/crashtests/from-cross-realm.html` 兩支皆因無手勢 `window.open()`／`self.open()` 在 wptrunner crashtest 模式逾時，維持排除並將 `cross-piping.html` 的跨 realm 已 abort `WritableStream` 轉移補測於 [crates/dom_js/tests/it/streams.rs](../../crates/dom_js/tests/it/streams.rs)）。
  - 第 2 階段暫存 mutation spec，覆蓋原子預檢、跨 `TransformStream` 成員衝突、非轉移／storage 拒絕、`CrossRealmTransform` 背壓與 `messageerror` 雙向報錯、`preventCancel`/`preventAbort`/`preventClose`、handled 標記與 `teardown_entry` 回收。

### 分階段（`0-4A`）

1. **第 1 階段：跨層隱藏 port 承載與內部控制回呼底座**
   - 修改 `protocol`、`dom`、`dom_api`、`renderer`（`port_bridge` 與排程投遞），加入 `internal_port_count` 及其驗證、`MessageEvent.ports` 前段切片、`MessagePort.stream_callback_id` 輔助 API 與 `ScriptHost::{deliver_stream_port_message, drop_stream_port}` 預設 no-op hook。
   - 補單元測試並跑第 1 階段 mutation test、`fmt`、`clippy`、`sanity.py` 與 `cargo test --workspace`。
2. **第 2 階段：V8 `CrossRealmTransform`、序列化接線、WPT 與收尾**
   - 於 `crates/dom_js/src/streams/` 新增 `transfer.rs`（`StreamPorts` 與 §3.6.3–§3.6.4 雙端實作），於 `serialize.rs` 加入 3 個 stream tag、控制包編解碼與原子 `transfer` 預檢，於 `listeners.rs`／`front.rs`／`engine.rs`／`worker.rs` 接通回呼與清理。
   - 補 `dom_js` 與 `shell` 跨行程／worker E2E 測試、納管上述 14 支 WPT、跑第 2 階段 mutation test、刪除暫存 spec，更新 [docs/limitations.md](../../docs/limitations.md)、[docs/architecture.md](../../docs/architecture.md)、`crates/dom/README.md`、`crates/dom_api/README.md`、`crates/dom_js/README.md` 與本 RFC 狀態／`progress.md`，完成最終 `fmt`、`clippy`、`sanity.py` 與 `cargo test --workspace`。

## 缺點

- **隱藏與公開 port 共用同一個 `Vec`（`0-1A`）**：依靠 `internal_port_count` 切分前段公開與後段隱藏 port，讀取與驗證端必須遵守約定並以飽和／checked 算術切分；但此舉換得 Browser `port_router` 零重複安全檢查。
- **未關閉且永不結束之同頁轉移端點隨文件存活（`0-2A`）**：與既有 `MessagePort` 的 `HasPendingActivity` 相同，雙方皆在活著的文件內且從未 `close`／`cancel`／`abort`／`error` 時，`stream_ports` 會保留至執行環境卸載（不構成跨頁洩漏）。
- **逐 chunk 走 structured clone 並經過任務佇列**：依 WHATWG Streams 規範與 `MessagePort` 語意，chunk 不隱含 detach `ArrayBuffer`，吞吐量受序列化與 task 往返影響（對齊瀏覽器標準行為）。

## 理由和其他做法

- **傳輸通道與隱藏 port 承載（`0-1A`）**：
  - 不選新增獨立 `stream_ports: Vec<PortEnd>`／`Vec<PortId>`（`0-1B`）：須在 `browser/src/port_router.rs` 與 `web_contents.rs` 全數 10 餘處路由／關閉點合併檢查兩份清單，並額外防禦同一 `PortId` 跨欄重複轉移，安全邊界維護面較大。
  - 不選另建 `StreamTransferRouter`＋`ipc::data_pipe`（`0-1C`）：Transferable Streams 傳遞的是任意可 structured-clone 的 JS 值而非純位元組，重寫 router 與跨行程 hand-off 成本與風險過高。
- **內部控制 port 掛載與生命週期（`0-2A`）**：
  - 不選加 `elise::JsEdge` 與原生 DOM listener 派發真實 `MessageEvent`（`0-2B`）：每個 chunk 多出 `Event`／`MessageEventData` 配置與事件分派成本，且新增 `JsEdge` 擴大統一 heap trace 範圍（開啟中 port 本就由 `context.message_ports` 釘住）。
  - 不選在 `renderer`／`dom_js` 另外管理裸 `PortEnd` 佇列（`0-2C`）：須於 `Window`、`DedicatedWorker`、`SharedWorker` 重複實作 waker、FIFO task 編號交錯排序與 teardown 清理。
- **範圍與 WPT 納管（`0-3A`）**：
  - 不選跳過 3 支自足 crashtest（`0-3B`）：成本近乎零，納入後 `streams/` 除 Service Worker、OPFS 與 tentative 外全數納管。
  - 不選先只做同行程（`0-3C`）：採 `0-1A` 後跨行程僅多數十行，拆開反留跨站缺口且無法納管 `deserialize-error.window.js` 與 `shared-worker.html`。
- **分階段（`0-4A`）**：
  - 不選 1 階段（`0-4B`）：跨 crate wire 邊界與 V8 串流狀態機混在一起不利審核與 mutation test。
  - 不選 3 階段（`0-4C`）：底座到位後跨行程隨階段 2 自動打通，多拆一段僅增加重編與驗證成本。

## 先例

- **WHATWG Streams Standard（§3.6、§4.6、§5.5）**：定義 `CrossRealmTransformReadable`、`CrossRealmTransformWritable`、`PackAndPostMessage` 與 `PackAndPostMessageHandlingError`，直接架設於隱藏 `MessageChannel`／`MessagePort` 之上。
- **Chromium（Blink）**：`third_party/blink/renderer/core/streams/transferable_streams.cc` 以隱藏 `MessagePort` 共用底層 Mojo `MessagePort` router 傳遞控制包，透過 `BlinkTransferableMessage.stream_channels` 避免污染 `MessageEvent.ports`，並藉由 `MessagePort::HasPendingActivity()` 維持進行中傳遞存活；`machopo` 在集中式 `PortRouter` 架構下採 `ports` 尾段＋`internal_port_count` 達成等價隔離，並沿用 `dom_js/src/streams/` 既有的 `StreamsCache` 側表慣例以零新增 `JsEdge` 實作。

## 已決定的事項

- **2026-12-11（`0-1A`）**：複用既有 `PortEnd`、`port_bridge` 與 `browser::port_router`，使用者轉移的 `MessagePort` 維持排在 `ports[0..user_len]`，串流內部隱藏 `PortEnd` 附加於 `ports` 尾端並以 `internal_port_count` 區隔（Browser `check()` 嚴格驗證 `internal_port_count <= ports.len()`，`MessageEvent.ports` 只暴露前段）。不選新增獨立 `stream_ports` `Vec`（`0-1B`）或另建 `StreamTransferRouter`／`ipc::data_pipe`（`0-1C`）。
- **2026-12-11（`0-2A`）**：複用隱藏 `dom::MessagePort`（不建 JS wrapper），於 `PortData` 新增 `stream_callback_id: Cell<u64>`，沿用既有 `context.message_ports` 排程與 FIFO 順序，透過 `dom_api::ScriptHost` 預設 no-op hook 派送至 `dom_js/src/streams/` 的 `transfer.rs`（跳過 `MessageEvent`、以 `serialize.rs` 內部控制包封裝 `pull`/`chunk`/`close`/`error` 免疫 prototype 竄改，端點存於 `StreamsCache::stream_ports` 並於終止／teardown／`Caches::drop` 同步關閉移除，零新增 `elise` `GcObject`／`JsEdge`／`unsafe`）。不選加 `JsEdge` 派發真實 `MessageEvent`（`0-2B`）或另管裸 `PortEnd` 佇列（`0-2C`）。
- **2026-12-11（`0-3A`）**：完整支援 `ReadableStream`、`WritableStream`、`TransformStream` 之同行程與跨行程轉移（`GenericTransformStream` 與 `serialize_for_storage` 維持拋 `DataCloneError`，`worker.terminate()` 不對存活端偽造 error），並納管 `streams/transferable/` 11 支非 ServiceWorker 測試＋3 支自足 `streams/` crashtest（共 14 支）。不選略過 3 支 crashtest（`0-3B`）或先限縮同行程（`0-3C`）。
- **2026-12-11（`0-4A`）**：分 2 階段實作（1. `protocol`／`dom`／`dom_api`／`renderer`／`browser` 隱藏 port 承載與回呼底座；2. `dom_js` `CrossRealmTransform`、`serialize.rs` 轉移接線、跨行程 E2E、14 支 WPT、刪除暫存 spec 與文件收尾）。不選 1 階段合併（`0-4B`）或強拆 3 階段（`0-4C`）。

## 待決定

無。

## 之後的可能

- 若 Service Worker 落地，補納 `streams/transferable/service-worker.https.html`。
- 若 OPFS（`navigator.storage.getDirectory()`）落地，補納 `streams/piping/crashtests/cross-piping2.https.html` 與 `streams/readable-streams/crashtests/from-cross-realm.https.html`。
- 跨網路 `fetch()` `ReadableStream` 上傳（補齊 `Fetch` 端最後一塊串流缺口）。
- 若 `ReadableStream` `type: "owning"` 草案定案，再於控制包封裝層評估支援 per-chunk transfer list。

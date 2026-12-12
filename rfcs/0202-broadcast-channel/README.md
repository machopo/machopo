# RFC 0202：`BroadcastChannel`

- 開始日期：2026-12-12
- 狀態：✅ 已完成：2026-12-12
- 細節：無

## 摘要

為 machopo 實作 WHATWG HTML §9.5 的 `BroadcastChannel` 介面，僅對 JavaScript 暴露於 `Window`、`DedicatedWorker` 與 `SharedWorker`（`[Exposed=(Window, Worker)]`，不限 `[SecureContext]`，不擴充 `dom_wasm` WIT），全程純 safe Rust、零新增 `unsafe` 與外部 crate、不動 `crates/ipc` 與 `crates/bindings`。核心設計採 Browser 端 `StoragePartition` 持有的 `BroadcastChannelService`（於 `IoThreadHost` 直接路由、不繞經 UI thread），以 3-tuple `site::StorageKey`（含第三方 storage partitioning 與 `Origin::Opaque` 唯一識別）及 `name` 分區並依註冊順序廣播；複用既有控制通道、`protocol::blob`（`ResolvedBlobs` + `LiveRendererGate::export_blobs_and_send` 1 對 N fan-out）與 `BigBuffer`（含跨進程 `ClonedImageBitmap` 支援），另於 renderer 進程內以 `LocalBroadcastAttachments` 側表搭配同 FIFO 通道 `ReleaseLocalAttachment` 保留不可跨進程的 `SharedArrayBuffer`／`WebAssembly.Module`（以及零拷貝 `ImageBitmap`／`BlobData`），確保同 `AgentCluster`（Window ↔ 同源 iframe ↔ DedicatedWorker）正確共享、跨 `AgentCluster`（跨分頁／SharedWorker）觸發 `messageerror`；同步修正 `Worker::for_child` 對非 `data:` opaque owner 的 origin 繼承、隔離借用父 loader 的沙盒初始 `about:blank`，並補上 `WorkerGlobalScope.close()` 的同步關閉旗標；GC 保活依 HTML §9.5 採條件式強參考（僅在未關閉且有 `message`／`messageerror` listener 時由 `ExecutionContext` 保活）。驗收與測試結果見 [progress.md](progress.md)，剩餘限制記於 [docs/limitations.md](../../docs/limitations.md)。

## 動機

`BroadcastChannel` 是現代網頁在同一瀏覽器設定檔、同一來源（與同一 storage 分區）下跨分頁、跨 iframe 與跨 worker（`DedicatedWorker`／`SharedWorker`）廣播狀態的標準機制，常見於多頁登入／登出同步、IndexedDB 變更通知、跨 worker 協作與 WPT 測試回報通道。目前 machopo 尚無 `BroadcastChannel`：

1. **多處已知限制待解**：[docs/limitations.md](../../docs/limitations.md) 在結構化複製（`postMessage`）、`MessageChannel`／`MessagePort` 等節均明列「沒有 `BroadcastChannel`」；[rfcs/0165-shared-workers/README.md](../0165-shared-workers/README.md) 亦將其預留為獨立小 RFC。
2. **連帶卡住 19 份既有 WPT metadata**：包含 `shared-array-buffers/broadcastchannel-success.https.html`、`broadcastchannel-success-and-failure.https.html`、`no-coop-coep.https.any.js`、7 份 COOP、4 份 COEP、`webstorage/storage_session_window_noopener.window.js`、`FileAPI/url/url-in-tags-revoke.window.js`、`workers/opaque-origin.html` 與 2 份 `workers/semantics/interface-objects/` 測試均因缺少 `BroadcastChannel` 而失敗或停用。
3. **跨進程與安全基礎設施已完備**：machopo 已有 `site::StorageKey`（3-tuple 第三方分區＋唯一 `OpaqueOrigin`）、`StoragePartition`、`IoThreadHost`、`LiveRendererGate::export_blobs_and_send`（1 對 N `ResolvedBlobs` fan-out）、`dom_js::serialize`（含 `Blob`/`File`/`CryptoKey`/`ImageBitmap`/`SharedArrayBuffer`/`WebAssembly.Module`/`AgentCluster`）與 `SharedWorker`／`DedicatedWorker` 執行緒路由。

### 目標

- 於 `Window`、`DedicatedWorker`、`SharedWorker` 僅對 JS 暴露符合 WHATWG HTML §9.5 的 `BroadcastChannel`（`constructor(name)`、`readonly attribute DOMString name`、`postMessage(any message)`、`close()`、`onmessage`、`onmessageerror`）。
- 完整實作無 transferables 的 `StructuredSerialize`／`StructuredDeserialize`（支援一般 JS 值、`DOMException`、`QuotaExceededError`、`CryptoKey`、`Blob`/`File`、`ImageBitmap`，以及同 `AgentCluster` 的 `SharedArrayBuffer`／`WebAssembly.Module`；跨 `AgentCluster` 或反序列化失敗時派發 `messageerror`）。
- 嚴格遵守同一 agent 內依建立順序遞送（`ordering.html`）、`close()` 立即抑制已排隊任務與後續送出（`InvalidStateError`）、非 fully active 文件（detached iframe）與已呼叫 `self.close()` 之 worker 的雙向靜默忽略（`detached-iframe.html`、`workers.html`）。
- 正確支援 `site::StorageKey` 第三方分區（含 A→B→A 跨站祖先）與 opaque origin 隔離（`data:` iframe 與其 `blob:` worker 互通且 `origin === "null"`，不同 `data:` iframe／worker 彼此隔離，沙盒初始 `about:blank` 不誤用父文件 tuple `StorageKey`）。
- 依 HTML §9.5 實作條件式強參考 GC 保活，使無 listener 的一次性 fire-and-forget 實例能被 GC 回收並釋放 Browser 訂閱。
- 納管上游 `webmessaging/broadcastchannel/` WPT（除尚未支援的 Service Worker 測試外），並收斂受影響的 19 份既有 `.ini`。

### 不在範圍內

- `dom_wasm` WIT 匯出（維持 JS-only，與 `MessagePort`、`WebSocket`、`EventSource` 一致）。
- Service Worker 內的 `BroadcastChannel`（machopo 尚未實作 Service Worker，對應 WPT 測試與子測設為停用／預期失敗）。
- Back/Forward Cache（machopo 無 bfcache，換頁直接 discard 舊文件並取消訂閱）。
- DevTools 專屬 BroadcastChannel 檢視面板或 CDP 事件。
- `FileList`、`ImageData`、`DOMRect` 等 `dom_js::serialize` 尚未支援之其他平台物件克隆（沿用既有結構化複製能力）。

### 預計解決的 `docs/limitations.md` 條目

完成時預計更新 [docs/limitations.md](../../docs/limitations.md)：

- 移除「Bindings 和 DOM API」與「事件」中兩處「沒有 `BroadcastChannel`」限制。
- 在「事件」補充 `BroadcastChannel` 支援範圍與剩餘限制（無 `dom_wasm` WIT、無 Service Worker 端、單則跨進程 payload `64 MiB`、`ClonedImageBitmap` `64 MiB`、每 renderer 活躍 channel `4_096` 與通道名 `64 KiB` 上限）。

## 設計概要

```js
const bc = new BroadcastChannel("auth");
bc.onmessage = (e) => {
  // e instanceof MessageEvent; e.origin 為發送端 serialized origin（opaque 為 "null"）
  // e.source === null; e.lastEventId === ""; e.ports.length === 0
  console.log(e.data);
};
bc.onmessageerror = () => {
  console.warn("failed to deserialize (e.g. SharedArrayBuffer across agent clusters)");
};
bc.postMessage({ type: "logout", blob: new Blob(["ok"]) });
bc.close();
```

- **建構子**：`new BroadcastChannel(name)` 將 `name` 轉為 `DOMString`（無參數拋 `TypeError`；`null` → `"null"`、`undefined` → `"undefined"`）。即使在 detached iframe 或已 `self.close()` 的 worker 中建構亦不拋錯，但該實例處於非活躍狀態、不向 Browser 註冊。
- **傳送**：`postMessage(message)` 先檢查 `closed`（若為真拋 `InvalidStateError`，優先於不可複製值檢查），再執行無 transfer list 的 `StructuredSerialize(message)`（不可複製如 `Symbol()` 拋 `DataCloneError`）。若所屬文件非 fully active 或 worker 已 `closing`，直接靜默返回；否則送交 Browser `BroadcastChannelService` 向同 `(StoragePartition, StorageKey, name)` 的所有其他活躍 `BroadcastChannel`（不含自己）依建立順序廣播。
- **接收**：目標 `BroadcastChannel` 收到訊息時，先檢查未關閉且所屬文件為 fully active（或 worker 未 `closing`），再於目標 realm 執行反序列化：成功則派發 `MessageEvent("message", { data, origin, lastEventId: "", source: null, ports: [] })`，失敗（含跨 `AgentCluster` 收到 `SharedArrayBuffer`／`WebAssembly.Module` 或跨進程 `ImageBitmap`／payload 超限）則派發 `MessageEvent("messageerror", { origin })`。
- **關閉與 GC 清理**：`close()` 具冪等性，立即標記 `closed = true`（同時抑制尚未執行之已排隊任務）、移出強參考保活清單並通知 Browser 取消訂閱；無 `message`／`messageerror` listener 且無腳本參照時可由 GC 回收並補送 `Unregister`；文件 discard／換頁、worker `self.close()`／結束或 renderer 斷線時自動清理所有對應訂閱。

## 詳細設計

### 架構概覽

```text
Window / DedicatedWorker / SharedWorker
  │
  ▼ (DOM: BroadcastChannelData + LocalBroadcastAttachments)
Renderer (BroadcastChannelManager / RendererBlobTransport)
  │ RendererHostMsg::BroadcastChannel::{Register, PostMessage, Unregister}
  ▼ (既有 control_channel，FIFO)
Browser IoThreadHost ──► StoragePartition::broadcast_channels (BroadcastChannelService)
  │                         - 權威 (StorageKey, name) 分區與建立順序清單
  │                         - resolve_serialized_blobs + LiveRendererGate::export_blobs_and_send
  │                         - 權威 origin = storage_key.origin().ascii_serialization()
  ▼ RendererMsg::BroadcastChannel { worker, event } (既有 control_channel，FIFO)
RendererSender::send (task_queue.rs)
  ├─ 若帶 local_token：在 receiver 端同步 clone Arc<LocalBroadcastAttachment> 附入信封
  ├─ ReleaseLocalAttachment(tok)：在同 FIFO 序列中所有本機 Deliver 後移除側表項目
  ├─ worker: Some(w) ──► try_post_to_worker（失敗立即 drop_unadopted_blobs）
  └─ worker: None    ──► RenderThread（非活躍或已關閉立即 drop_unadopted_blobs）
```

### 各層改動規劃

1. **`protocol::broadcast_channel`（新增模組）與 `crates/protocol/src/renderer.rs`**
   - 新增 `BroadcastChannelHostRequest`（`Register`、`PostMessage`、`Unregister`）與 `BroadcastChannelEvent`（`Deliver`、`ReleaseLocalAttachment`），以單一 variant 掛入 `RendererHostMsg::BroadcastChannel` 與 `RendererMsg::BroadcastChannel`。
   - 定義 `ClonedImageBitmap { width: u32, height: u32, premultiplied: bool, pixels: BigBuffer }`（複用 `MAX_TRANSFERRED_IMAGE_BITMAP_BYTES = 64 MiB`／`MAX_TRANSFERRED_IMAGE_BITMAP_SIDE`）與安全常數：`MAX_CHANNEL_NAME_BYTES = 64 KiB`、`MAX_BROADCAST_MESSAGE_BYTES = 64 MiB`、`MAX_CHANNELS_PER_RENDERER = 4_096`，提供嚴格 `check()` 供 Browser IO thread 驗證。
2. **`browser::broadcast_channel`（新增模組）、`crates/browser/src/render_process_host.rs`、`crates/browser/src/storage_partition.rs`、`crates/browser/src/bad_message.rs`**
   - 新增 `BadMessageReason::InvalidBroadcastChannelRequest`。
   - 在 `StoragePartition` 持有 `BroadcastChannelService`（`Arc<Mutex<State>>`，全程在 IO thread 執行、不繞經 UI thread，嚴格遵守 `BroadcastChannelService -> LiveRendererGate -> BlobStorageContext` 鎖序）。
   - 於 `IoThreadHost` 權威解析文件 `loader` 或 `WorkerToken` 的 `StorageKey`：
     - 修正 `Worker::for_child`：僅於 `is_data_url` 或 owner 為借用 tuple loader 的 opaque context 時才建立新 `Origin::new_opaque()`；若 `!is_data_url && !owner.origin.is_tuple()`（例如 `data:` iframe 建立的 `blob:` DedicatedWorker），繼承 owner 的同一個 `Origin::Opaque` 與 `StorageKey`。
     - 對借用父文件 tuple `loader` 的沙盒初始 `about:blank` iframe，以 `(renderer_id, opaque_scope)` 於 Browser 側配發並快取專屬的 `Origin::new_opaque()` `StorageKey`，絕不混用父 loader 的 tuple `StorageKey`。
     - `MessageEvent.origin` 一律由 Browser 權威填入 `storage_key.origin().ascii_serialization()`。
   - 同進程 fan-out 時，Browser 對與發送端同 `RendererId` 的收件者僅回帶 `local_token: Some(tok)`（省略重複 `data`／`blobs`／`image_bitmaps` 與 `export_to_renderer` 配額往返），並於 fan-out 結尾在同一 FIFO 通道送出 `ReleaseLocalAttachment(tok)`；對其他 renderer 則透過 `LiveRendererGate::export_blobs_and_send` 1 對 N 匯出 `ResolvedBlobs` 並附帶跨進程 `data`／`image_bitmaps` 與 `locked_to_agent_cluster`。
   - 接通全部清理點：`IoThreadHost::on_channel_closed`、`DedicatedWorkerGone`、`SharedWorkerScriptFailed | SharedWorkerGone`、`RenderProcessHost::unregister_shared_worker`、`StoragePartition::close` 與 `ForgetStorageAreas`。
3. **`dom::broadcast_channel`（新增模組）、`crates/dom/src/event.rs`、`crates/dom/src/execution_context.rs`、`crates/dom/src/window.rs`**
   - 新增 `BroadcastChannelData`（掛於 `EventTargetImpl::broadcast_channel`）與 `BroadcastChannelRef(WeakMember<EventTargetImpl>)`。
   - `ExecutionContext` 維護弱參考清單 `broadcast_channels`（自動 prune）與條件式強參考清單 `kept_broadcast_channels`，於 `push_listener`／`remove_listener` 透過 `broadcast_channel_listeners_changed` 即時更新（僅在 `!closed && (has_message_listener || has_messageerror_listener)` 時保活）；無 listener 且無 JS 參照遭 GC 回收時，於 `LocalExternal` `Drop` 透過不碰 GC heap 的輕量關閉鉤子送出 `Unregister`。
   - 更新 `Cx::target_context` 辨識 `broadcast_channel`，使 `event_target::dispatch` 自動攔截 non-fully-active 文件。
   - 新增 `ElementTaskKind::BroadcastChannel`（`BROADCAST_CHANNEL = 26`）與 `BroadcastChannelCommand`／`Dom::set_broadcast_channel_submitter`（含 per-renderer `Arc<AtomicSequenceNumber<u64>>` ID 來源，零全域 static）。
   - 於 `WorkerGlobalScope` 新增 `closing: Cell<bool>` 並在 `dom_api::worker::close` 設為 `true` 同時呼叫 `abort_context_broadcast_channels`；於 `discard_one_document` 與 top-level `set_frame_document` 呼叫 `abort_document_broadcast_channels`。
4. **`dom_api::broadcast_channel`（新增模組）、`crates/dom_api/src/interfaces.rs`、`crates/dom_api/src/typed.rs`、`crates/dom_api/src/engine.rs`**
   - 於 `interfaces.rs` 宣告 `#[exposed(Window, Worker)] interface BroadcastChannel : EventTarget`，複用 `handlers::port_handler`／`set_port_handler` 實作 `onmessage`／`onmessageerror`。
   - 新增 `BroadcastMessage` 參數型別（無 transfer list 之 `StructuredSerialize`）與可共享的 `dom_api::BroadcastPayload`。
   - 擴充 `WorkerEngine`（及 `V8WorkerEngine`）對稱支援 `set_broadcast_channel_id_counter`、`set_broadcast_channel_submitter`、`queue_broadcast_channel_message` 與 `abort_all_broadcast_channels`。
   - 更新 `crates/dom_wasm/tests/it/wit.rs` 的 JS-only 排除清單。
5. **`crates/dom_js/src/serialize.rs`、`crates/dom_js/src/front.rs`、`crates/dom_js/src/worker.rs`、`crates/renderer/`**
   - 在 `serialize.rs` 新增無 transfer list 的 `serialize_broadcast_message` 與支援共享借用 fan-out 的 `deserialize_broadcast_message`（`v8::CompiledWasmModule`、`v8::SharedRef<v8::BackingStore>`、`ImageBitmapData`、`BlobData` 皆可安全共享給多個同進程接收端；跨 `AgentCluster` 或超限回傳 `None` 派發 `messageerror`）。
   - 於 `renderer::broadcast_channel`（新增模組）實作 `LocalBroadcastAttachments`（與 `RendererBlobTransport` 同層級每 renderer 共享）與 main thread／worker thread 共用之 `BroadcastChannelManager`；於 `task_queue.rs` 的 `RendererSender::send` 同步提取 `Arc<LocalBroadcastAttachment>`、處理 `ReleaseLocalAttachment` 並於 worker 退出失敗時立即 `drop_unadopted_blobs`。

### 測試

- **單元與整合測試**：
  - `protocol`：`BroadcastChannelHostRequest::check` 邊界與上限驗證。
  - `browser`：`BroadcastChannelService` 的 `(StorageKey, name)` 隔離、建立順序 fan-out、排除發送端、opaque origin 隔離、`Worker::for_child` 繼承、`ResolvedBlobs` 1 對 N export refcount 守恆、`BadMessage` 與斷線／worker 清理。
  - `dom_api`／`dom_js`：建構子參數轉換、關閉後 `InvalidStateError`（優先於 `DataCloneError`）、`close()` 抑制已排隊任務、條件式 GC 回收與保活、`StructuredSerialize`（含 `Blob`/`File`/`CryptoKey`/`ImageBitmap`/`SharedArrayBuffer`/`WebAssembly.Module`）、跨 `AgentCluster` `messageerror`、detached iframe 與 worker `self.close()`。
  - `shell` 真跨行程整合測試：多 tab 跨行程廣播、DedicatedWorker／SharedWorker 跨行程廣播、`SharedArrayBuffer` 同 `AgentCluster` 成功＋跨 `AgentCluster` `messageerror`、跨行程大 `Blob`（`> 64 KiB`）與 `ImageBitmap`、第三方 storage partitioning（含 A→B→A）與 opaque origin（`data:` iframe + `blob:` worker）。
- **Mutation test**：針對 `protocol`、`browser`、`dom`、`dom_js`、`renderer` 關鍵不變式執行突變測試（結果記於 [progress.md](progress.md)，暫存 spec 已於收尾時移除）。
- **上游 WPT 與情境**：納管 `webmessaging/broadcastchannel/`、收斂受影響的既有 `.ini`，並補上 `about:demo` `#broadcast-channel-demo` 與 `broadcast-channel` 情境測試（含雙分頁跨視窗廣播）。

### 分階段

- **第 1 段：協議、Browser `BroadcastChannelService` 與 `dom`／`dom_api`／`dom_js`／`renderer` 端到端實作**
  - 完成全鏈路實作、`Worker::for_child` opaque 修正與 `protocol`/`browser`/`dom_api`/`dom_js`/`renderer`/`shell` 測試及 mutation test。
- **第 2 段：WPT 納管、既有 `.ini` 收斂、示範／情境與文件收尾**
  - 納管 `webmessaging/broadcastchannel/`、收斂 19 份既有 `.ini`、補上 `about:demo` 面板與 `broadcast-channel` 情境測試、移除暫存 mutation spec 並更新文件收尾。

## 缺點

- 所有 `postMessage`（含同進程）皆經 Browser `BroadcastChannelService` 轉發，相較於同進程本地直派多一次 control channel 往返（微秒級）；但這是保住跨執行緒／跨進程建立順序與消除 `whatwg/html#7267` 註冊競態的必要代價，且本機 payload 透過 `LocalBroadcastAttachments` 側表免去二次拷貝。
- 引入 2 個新 `GcObject`（`BroadcastChannelData`、`BroadcastChannelRef`）與 `EventTargetImpl`／`ExecutionContext`／`WorkerGlobalScope` 欄位；merge 回 `main` 後需於 CI 執行 `nightly.yml` 驗證 GC。

## 理由和其他做法

- **為何全程走 Browser 代理＋本機側表（1A），不選無側表（1B）或雙軌直派（1C）**：1B 會令同 `AgentCluster` 傳遞 `SharedArrayBuffer`／`WebAssembly.Module` 誤觸 `messageerror`（違反 HTML §9.5 並導致既有 SAB WPT 失敗）；1C 會打破同進程與跨執行緒／跨進程間的總序並踩中 `whatwg/html#7267` 註冊競態。1A 以 ~60 行純 safe Rust 側表與 FIFO `ReleaseLocalAttachment` 兼顧權威總序、同 `AgentCluster` 零拷貝共享與跨進程安全隔離。
- **為何採 `site::StorageKey`＋修正 `Worker::for_child`（2A），不選僅依 `Origin`（2B）**：2A 對齊 Chromium 預設第三方 storage partitioning 與 machopo 既有 `localStorage`／`IndexedDB`／`SharedWorker`，並確保 `data:` iframe 與其 `blob:` worker 共享同一個 `Origin::Opaque` 且沙盒初始 `about:blank` 不誤用父文件 tuple `StorageKey`。
- **為何採條件式強參考 GC 保活（3A），不選無條件強參考（3B）**：與長壽命連線 `WebSocket`／`EventSource` 不同，`BroadcastChannel` 常見一次性 fire-and-forget 寫法（無 listener、未呼 `close()`）；HTML §9.5 的保活條件極單純且完全在本地，3A 以 ~40 行複用既有 `WeakMember`＋`push_listener`／`remove_listener` 模式即可徹底杜絕這類洩漏。
- **為何跨進程支援 `ClonedImageBitmap` 與 Browser 防禦上限（4A），不選省略跨進程 `ImageBitmap`（4B）**：只需約 30 行即可讓所有現有 `[Serializable]` 型別跨分頁／`SharedWorker` 行為一致，同時以明確上限防止惡意 renderer 耗盡 Browser 記憶體。
- **為何 JS-only 並拆 2 段（5A），不選擴充 WIT 或合併單段（5B）**：`postMessage(any)` 仰賴 JS structured clone，WIT 難以無損對應；2 段拆分將實作／mutation test 與 WPT 納管／19 份 `.ini` 收斂切清，審查風險低。

## 先例

- **Chromium**：`StoragePartitionImpl` 持有 `content::BroadcastChannelService`，以 `blink::StorageKey`（含第三方分區與 opaque nonce）及 `name` 索引所有連線；每個 Blink `BroadcastChannel` 綁定 Mojo `BroadcastChannelClient`，透過 `BlinkCloneableMessage`（含 `sender_agent_cluster_id`、`locked_to_sender_agent_cluster`、`blobs`）經 Browser 依建立順序廣播，並由 `BroadcastChannel::HasPendingActivity()` 在 `!closed_ && HasEventListeners()` 時保活。machopo 延續相同 Browser 中心代理與 `StorageKey` 分區模型，但複用既有 control channel（零新增 Mojo/IPC handle）與 `LocalBroadcastAttachments` 側表（零 `unsafe` 保留同進程 `SharedArrayBuffer`／`WebAssembly.Module`）。
- **Firefox（Gecko）**：`BroadcastChannelService` 位於父進程，同樣以 origin attributes（分區）與 channel name 管理訂閱並由父進程排序派發；`BroadcastChannel` 於無 listener 且無強參照時由 cycle collector 回收並取消註冊。

## 已決定的事項

- **1A（2026-12-12）**：選用全程經 Browser `StoragePartition::BroadcastChannelService`（IO thread，不繞經 UI thread）依建立順序廣播，並於 renderer 進程內以 `LocalBroadcastAttachments` 側表＋同 FIFO 通道 `ReleaseLocalAttachment` 保留同進程 `SharedArrayBuffer`／`WebAssembly.Module` 與零拷貝 `bytes`/`BlobData`/`ImageBitmapData`。不選無側表（1B，破壞同 `AgentCluster` 共享）與雙軌直派（1C，破壞總序並踩中 `whatwg/html#7267` 註冊競態）。
- **2A（2026-12-12）**：選用 3-tuple `site::StorageKey`（含第三方分區與 `Origin::Opaque` 唯一識別）作為分區鍵；修正 `Worker::for_child` 使非 `data:` worker 繼承 opaque owner 的同一個 `Origin::Opaque`；借用父 loader 的沙盒初始 `about:blank` 由 Browser 依 `(renderer_id, opaque_scope)` 配發專屬 opaque `StorageKey`；`MessageEvent.origin` 一律由 Browser 權威填入。不選僅依 `url::Origin`（2B）。
- **3A（2026-12-12）**：依 HTML §9.5 與 Blink `HasPendingActivity()` 實作條件式強參考 GC 保活（`ExecutionContext` 弱參考清單＋僅在 `!closed && (has_message_listener || has_messageerror_listener)` 時加入強參考清單，被回收時透過 `LocalExternal` `Drop` 鉤子補送 `Unregister`）。不選無條件強參考（3B，會導致 fire-and-forget 單向廣播洩漏）。
- **4A（2026-12-12）**：跨進程支援 `ClonedImageBitmap`（`BigBuffer`，沿用 `64 MiB` 上限，超限降級 `messageerror`），並於 `protocol::broadcast_channel` 訂定 Browser 防禦上限（`MAX_CHANNEL_NAME_BYTES = 64 KiB`、`MAX_BROADCAST_MESSAGE_BYTES = 64 MiB`、`MAX_CHANNELS_PER_RENDERER = 4_096`、`blobs` 沿用 `serialized_blobs_valid`，惡意違反 wire `check()` 判 `BadMessageReason::InvalidBroadcastChannelRequest`）。不選省略跨進程 `ImageBitmap`（4B）。
- **5A（2026-12-12）**：僅對 JS 暴露於 `Window`、`DedicatedWorker`、`SharedWorker`（`dom_wasm` WIT 零擴張），拆分為第 1 段（協議＋Browser＋DOM／renderer 端到端實作、測試與 mutation test）與第 2 段（WPT 納管、19 份既有 `.ini` 收斂、`about:demo`／情境與文件收尾）。不選同步擴充 WIT 或合併單段（5B）。
- **1-1A（2026-12-12，第 1 段）**：所有合法 `postMessage` 均將可共享本機封包（`bytes`、`blobs`、`bitmaps`、`shared`、`wasm_modules`、`agent_cluster`）放入進程共用的 `LocalBroadcastAttachments` 側表並傳 `local_token: Some(tok)`；Browser 對與發送端同 `RendererId` 的收件者僅回帶 `local_token`（省略重複 `data`／`blobs`／`image_bitmaps` 與 `export_to_renderer` 配額往返），並於該次 fan-out 結尾在同一 FIFO 通道送出 `ReleaseLocalAttachment(tok)`。不選僅對 SAB／WasmModule 使用側表（1-1B）。
- **1-2A（2026-12-12，第 1 段）**：`BroadcastChannelState` 持有不碰 GC heap 的輕量 thread-safe 關閉鉤子（共用 `Arc`），於無 listener 實例遭 GC 回收執行 `LocalExternal` `Drop` 時，若 `registered && !unregistered` 直接同步送出 `Unregister`（已由 `close()` 或 `abort_context` 取消者跳過）。不選 `dead` 佇列延後沖刷（1-2B）。
- **2-1A（2026-12-12，第 2 段）**：在 `tests/wpt/include.txt` 整目錄納管 `webmessaging/broadcastchannel/`，對無 Service Worker 的 `.any.serviceworker.html` 與 `service-worker.https.html` 於 `tests/wpt/metadata/` 標 `disabled: service workers, which machopo doesn't have`；`cross-partition.https.tentative.html` 依實測決定（若第 5 子測於 iframe 內呼叫 `navigator.serviceWorker.register` 拋錯導致 long timeout 則標 `disabled`，前 4 種分區情境已由多行程整合測試守護），並實跑收斂所有既有受影響 `.ini`。不選放任 long timeout 空等（2-1B）或逐檔條列（2-1C）。
- **2-2A（2026-12-12，第 2 段）**：於 `resources/demo.html` 新增離線自足 `#broadcast-channel-demo` 面板，並新增 `tests/scenarios/pages/broadcast-channel.html` 與 `tests/scenarios/broadcast-channel.txt` 驗證真實雙分頁跨視窗廣播、`e.origin`、關分頁清理與 `about:demo` 離線面板；收尾時移除暫存 mutation spec 並更新 `docs/` 與相關 crate `README.md`。不選僅測單頁 `about:demo`（2-2B）。

## 待決定

無（設計決定 `1A`–`5A`、`1-1A`–`1-2A` 與 `2-1A`–`2-2A` 皆已確認並完成實作）。

## 之後的可能

- **Service Worker 接入**：未來實作 Service Worker 時，讓 `ServiceWorkerGlobalScope` 共用同一套 `BroadcastChannelService` 與 `StorageKey` 分區，即可啟用 `service-worker.https.html` 與 `cross-partition.https.tentative.html` 的最後一項子測。
- **更多 `[Serializable]` 平台物件**：未來補上 `FileList`、`ImageData`、`DOMPoint`/`DOMRect`/`DOMQuad`/`DOMMatrix` 結構化複製時，因 `BroadcastChannel` 共用 `dom_js::serialize`，將自動獲得支援。
- **DevTools 整合**：需要時可於 DevTools 補充 BroadcastChannel 活動檢視或追蹤事件。

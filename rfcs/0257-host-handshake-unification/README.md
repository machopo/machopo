# RFC 0257：統一 `dom`／`dom_api` 與 `renderer` 的宿主交握介面（即時推入與批次拉取的分界與整併）

- 開始日期：2026-12-21
- 狀態：✅ 已完成：2026-12-21（進度與驗收見 `progress.md`）
- 進度和驗收：`progress.md`
- 細節：無（現況盤點、比較選項、結構版面守衛與 Chromium 對照均收錄於本檔）

## 摘要

統一 `dom`、`dom_api`、`dom_js`、`dom_wasm` 與 `renderer` 之間的宿主交握模型，確立**即時推入（Immediate Push）**、**呼叫結尾橋接（Call-end Bridge）**與**Turn 結尾批次拉取（Turn-end Batch Pull）**三段明確分界，並整併分散在 11 個 `dom_api` Host／Sink trait 與 4 個 `Dom` Submitter 上的重複接線與清理路徑：

- `dom` 層將 4 個 Submitter（WebCrypto、WebSocket、EventSource、BroadcastChannel）與 `CanvasEncode`／`ImageBitmapJob` 收斂成單一 `dom::DomSink`（搭配 `dom::DomRuntimeConfig` 與測試用 `RecordingDomSink`），維持 `dom` 零 `protocol` 依賴與文件銷毀原子中止，同時縮小 `dom::Changes`。
- `dom_api` 層按作用域去重並收斂為正交窄 trait：Worker 直接共用 `IndexedDbSink`、`BlobReadSink`＋`FetchStreamSink` 合併為 `StreamSink`、`WorkerHost`／`WorkerGlobalHost` 移除重複 `port_waker`、`StorageHost` 升格為主執行緒級（與 `CookieHost` 同層，消除 `LocalRoot` 副本與 `calling_root` 猜測）、`InputMonitor` 改為 LocalRoot 建立時綁定一次並就地更新；`LoadSink` 與精簡後的 `WorkerGlobalHost` 則依真實差異維持各自自然簽名。
- `StorageChange` 與 `CookieWrite` 改由 `OpFront` 即時推入（`Microtasks::STORAGE` 縮為 `STORAGE_LISTENERS`），並補上 `Microtasks::SCRIPTS` bit 與移除正式路徑永遠為空的 `LocalRootData::requests`（`FrameRequest`）退路迴圈。
- `ScriptEngine`、`EngineLocalRoot`（含 `OpenedPage`）與 `WorkerEngine` 將 25 個以上零散 `set_*`／`abort_all_*` 收斂成 3 個強型別 Bundle 入口（`MainThreadHostBundle`、`LocalRootHostBundle`、`WorkerHostBundle`）與單一 `WorkerEngine::teardown()`；`dom_js::Caches` 內所有冷宿主收進單一 `Box<HostServices>` 守住熱路徑版面。
- 建立單一清理契約：`dom` 新增 `Cx::teardown_execution_context()`、`dom_api::destroy_local_root` 與 `frames_gone` 對齊（補齊 `ForgetScope`、stream ports、pending fullscreen／storage access promises 與 `blob_reads.pending` 取消，同時守衛 `swap_local_root_to_remote` 的 global proxy 交接順序）、`renderer` Worker 層抽出共用 `WorkerRuntime` 與 RAII teardown guard 消除 Dedicated／Shared 雙份接線與早退漏清，並安全清空 Worker 的 `PendingCspReport`。

全案維持 **100% 純 safe Rust**、**零新增 `unsafe`**、**零新增外部 crate**、**零新增 `GcObject`**、**不動跨行程 `protocol`／`ipc`／`browser`／`viz`／`compositor`／`net`／`shell`**、**`dom_wasm` WIT 零擴張**，與進行中的 GPU process（RFC 0250）100% 零衝突。

## 動機

### 現況與問題

RFC 0110 將渲染管線與框架狀態收斂為單一擁有者後，後續各 Web 平台功能（Web Storage、Cookie、Worker、IndexedDB、Remote Blob、Fetch Streaming、WebCrypto、WebSocket、EventSource、BroadcastChannel、OffscreenCanvas、Permissions Policy、Fullscreen、Storage Access、Reporting API）依開發時期不同各自加入交握管道，造成目前並存三種模式且分散於 15 個介面：

1. **三種交握模式混用且邊界模糊**：
   - **模式 1（Turn 結尾拉取）**：`dom::Changes` 累積佇列，由 [render_thread.rs](../../crates/renderer/src/render_thread.rs) 的 `after_task()` 與 [worker_thread.rs](../../crates/renderer/src/worker_thread.rs) 的 `run_worker_loop()` 抽走（例如 `canvas_encodes`、`image_bitmap_jobs`、`popup_requests`、`console_notes`、`pending_csp_reports`、`dom_changes`、`unwanted_loads`、`frame_requests`、`dirty_placeholders`）。其中與 `CryptoJob` 性質完全相同的 `CanvasEncode`／`ImageBitmapJob` 卻走拉取模式，迫使主執行緒在 `after_task`、`blob_read_event`、`fetch_stream_event` 三處加上 Worker 一處共 4 處手動呼叫 `start_canvas_encodes()`。
   - **模式 2（`dom` 暫存 → `dom_js` 呼叫結尾轉交 `dom_api` trait）**：`dom` 寫入暫存佇列並置位 [dom/src/lib.rs](../../crates/dom/src/lib.rs) 的 `Microtasks`，由 [dom_js/src/state.rs](../../crates/dom_js/src/state.rs) 的 `queue_microtasks` 取出轉交 `dom_api` trait。其中 `StorageChange`／`CookieWrite` 不需 V8 配置、不需 JS stack、不需重入腳本，卻仍走此路徑（每次寫入反而多開一個 `v8::HandleScope`，且 `send_storage_changes` 還得猜 `calling_root`）；同時 `send_all_script_fetches` 缺少專屬 dirty bit，只要任意 `Microtasks` bit 觸發就會無條件掃遍全部 local root。
   - **模式 3（即時推入）分裂成兩支**：4 個 `Box<dyn Fn>` Submitter 掛在 `dom::Changes` 上（`CryptoSubmitter`、`WebSocketSubmitter`、`EventSourceSubmitter`、`BroadcastChannelSubmitter`，各帶一份常駐測試 fallback `Cell<Vec<...>>`）；另有 11 個 `dom_api` Host／Sink trait（`LoadSink`、`FrameClient`、`StorageHost`、`InputMonitor`、`CookieHost`、`IndexedDbSink`、`BlobReadSink`、`FetchStreamSink`、`WorkerHost`、`WorkerGlobalHost`、`FontLoadingHost`）四散於 `Frames::LocalRootData`、`dom_js::State`、`dom_js::Caches` 與 `FrameLayout`。
2. **主執行緒、Worker 與多引擎重複接線**：
   - [worker_thread.rs](../../crates/renderer/src/worker_thread.rs) 的 `run_dedicated` 與 `run_shared` 逐行重複約 100 行宿主建構與接線（`blob_readers`、`websockets`、`event_sources`、`broadcast_channel`、`fetch_streams`、`workers` 與 10 個 `engine.set_*`）。
   - `WorkerGlobalHost` 重複實作 `IndexedDbSink::send`（`send_indexed_db`）與 `WorkerHost::port_waker`，迫使 [dom_api/src/indexed_db.rs](../../crates/dom_api/src/indexed_db.rs)、[dom_js/src/listeners.rs](../../crates/dom_js/src/listeners.rs) 與 [dom_js/src/indexed_db.rs](../../crates/dom_js/src/indexed_db.rs) 三處各自撰寫 `if worker_global_host ... else indexed_db.send` 分岔。
   - `WorkerEngine`（[dom_api/src/engine.rs](../../crates/dom_api/src/engine.rs)）因不暴露 `dom_mut()`，被迫對 4 個 `Dom` Submitter、ID 來源、close hook 與 3 個 `abort_all_*` 開出 11 個轉發方法，在 `V8WorkerEngine` 與每個測試 stub 重複實作。
   - 主執行緒 [devtools.rs](../../crates/renderer/src/render_thread/devtools.rs) 的 `make_engine` 對 `ScriptEngine` 呼叫 16 個零散 setter，在 `WasmEngine` 上其中 6 個被靜默丟棄、4 個 `Dom` Submitter 則白白安裝；`bind_local_root_on` 與 [render_thread.rs](../../crates/renderer/src/render_thread.rs) 的 `OpenedRootFactory::create_opened_page` 兩處各自組裝 per-LocalRoot 宿主；`InputMonitor` 在每次 `commit_navigation`／`show_initial_document` 都重新配置 `Box`。
3. **實際查出的 4 處清理路徑不一致與漏清**：
   - **`run_shared` 早期關閉漏清 `EventSource` 與 `BroadcastChannel`**：[worker_thread.rs](../../crates/renderer/src/worker_thread.rs) 頂層腳本呼叫 `self.close()` 時只中止 `websockets`，漏掉 `event_sources` 與 `broadcast_channels`；`shared.stopping()` 與 `run_dedicated` 腳本解析失敗早退亦跳過三者清理。
   - **`destroy_local_root` 與 `frames_gone` 不對稱**：[dom_api/src/frame_ops.rs](../../crates/dom_api/src/frame_ops.rs) 的 `frames_gone` 呼叫 `realms_gone` 清理 IndexedDB scope（送 `ForgetScope`）、`drain_stream_ports` 與待決 fullscreen／storage access promise；`destroy_local_root` 卻僅呼叫 `local_root_gone`（只清 `harness_results` 與 `realms_cleared`），多 local root 共行程時會造成跨頁殘留（含 `Persistent<ExecutionContext>`）。
   - **非串流遠端 Blob 讀取（`blob_reads.pending`）未隨 ExecutionContext 取消**：`realms_gone`／`destroy_local_root` 與 `Caches::drop` 均未取消該 context 進行中的 `FileReader`／`Blob.text()` 讀取。
   - **Worker 的 `PendingCspReport` 佇列永不清空**：[dom/src/csp.rs](../../crates/dom/src/csp.rs) 在 Worker 違規時推入 `PendingCspReport`，但僅主執行緒呼叫 `flush_pending_csp_reports`，Worker 迴圈從未 drain。

### 目標

1. 訂出並落實「即時推入／Call-end 橋接／Turn-end 批次拉取」三段可檢驗分界，讓未來新增任何 Web 平台 API 皆有唯一歸屬。
2. 將 `dom` 的 4 個 Submitter＋`CanvasEncode`／`ImageBitmapJob` 收斂成單一 `dom::DomSink`（配 `dom::DomRuntimeConfig` 與 `RecordingDomSink`）。
3. 整併 `dom_api` 宿主 trait 的重複項目：`IndexedDbSink` 跨 Main／Worker 合一、`BlobReadSink`＋`FetchStreamSink` 合一為 `StreamSink`、`StorageHost` 升格為主執行緒級、移除重複 `port_waker`、`InputMonitor` 就地更新。
4. 以 3 組強型別 Bundle（`MainThreadHostBundle`、`LocalRootHostBundle`、`WorkerHostBundle`）＋單一 `WorkerEngine::teardown()` 取代 25 個以上零散 `set_*`／`abort_all_*` 接線，讓 `dom_js`、`dom_wasm`、DedicatedWorker、SharedWorker 與 `window.open` 共享單一接線契約，同時守住 `dom_js::State`／`Caches` 熱路徑版面。
5. 建立單一清理管線（`Cx::teardown_execution_context`、`destroy_local_root` 併入 `realms_gone`、Worker 共用 `WorkerRuntime`＋RAII teardown guard 與 Worker `PendingCspReport` 安全 drain），徹底修復上述 4 處漏清。

### 明確不在範圍內

- **跨行程 IPC 協定與其他 process**：不動 `protocol`、`ipc`、`browser`、`viz`、`compositor`、`net`、`shell`（與 RFC 0250 GPU process 零衝突）。
- **獨立單一職責的宿主介面**：維持 `FrameLayout`（含經其提供的 `FontLoadingHost`）、`PortBridge`／`MessageCodec`（`Send + Sync` 跨行程 port 橋接 trait 本身維持獨立，其中 `port_bridge` 經 `MainThreadHostBundle::port_bridge` 統一注入）與 `DevToolsQueue`／`DevToolsPage`／`DevToolsObjects` 各自獨立，不強行合併介面。
- **Worker CSP 網路回報行為變更**：本 RFC 僅於 Worker 端安全 drain `PendingCspReport` 防止記憶體累積，不更動既有網路請求或瀏覽器端 `QueueReport` 授權行為。
- **`dom_wasm` WIT 擴張與新 Web 平台功能**：`machopo-dom.wit` 維持不變；不變更任何網頁可觀察規範行為（除了修復既有清理漏清）。

### 本 RFC 牽動的現況文件

本 RFC 為內部架構整併與清理修補，不對應既有 `docs/limitations.md` 中的平台限制項目；完成時須同步更新：

- [docs/architecture.md](../../docs/architecture.md)：「Process 和 thread」（`CryptoWorker`、`DedicatedWorker thread`、`SharedWorker thread`）與「Event loop：加新的工作時要跟著改的地方」改為對齊 `DomSink`、三段分界與 Bundle 接線。
- [docs/test-gaps.md](../../docs/test-gaps.md)：更新 `RendererIndexedDbSink` 相關文字引用（不再區分 worker 的 `send_indexed_db`）。
- [crates/dom/README.md](../../crates/dom/README.md)、[crates/dom_api/README.md](../../crates/dom_api/README.md)、[crates/dom_js/README.md](../../crates/dom_js/README.md)、[crates/dom_wasm/README.md](../../crates/dom_wasm/README.md)：同步 API 表格與接線說明。

## 設計概要

對未來在 `dom`／`dom_api`／`renderer` 新增功能或除錯的開發者而言，本 RFC 完成後只有三條清楚的規則：

### 1. 交付時機的三段分界規則

| 類別 | 何時選用 | 機制 | 代表項目 |
| --- | --- | --- | --- |
| **即時推入（Immediate Push）** | 不需 V8 配置、不需擷取 JS stack、不需重入腳本、不需跨 root 合併 | `dom::DomSink`（無 `protocol` 依賴的 DOM 命令）或 `dom_api` 窄 trait（含 `protocol`／同步查詢） | WebCrypto、WebSocket、EventSource、BroadcastChannel、CanvasEncode、ImageBitmapJob、IndexedDB、Streams（BlobRead／FetchStream）、Worker、Storage／Cookie 讀寫、`FrameClient`、`LoadSink` blob URL |
| **呼叫結尾橋接（Call-end Bridge）** | 必須脫離 `Dom::mutate`（需 V8 配置／抓 `StackTrace`／建 realm／跑腳本），但須於 binding 返回前或 microtask 完成 | `dom::Microtasks` 位元 → `dom_js::state::report()`／`dom_wasm::perform_microtask_checkpoint()` | 真 microtask（`MUTATIONS`、`REACTIONS`、`IMAGES`）；Post-op（`ELEMENTS`、`ANIMATIONS`、`PATTERNS`、`DOMAINS`、`STORAGE_LISTENERS`、`STACKS`、`FETCHES`、`SCRIPTS`） |
| **Turn 結尾拉取（Turn-end Batch Pull）** | 屬於渲染幀同步、跨 LocalRoot 協調、或需等 call-end 填完資訊後批次送出 | `RenderThread::after_task()`／`WorkerRuntime` turn 邊界 | `dirty_placeholders`、`update_title`、`forget_gone_frames`、`PopupRequest`、`WebDriver`/`Harness` 結果、DevTools `DOM`/`Log` 變更、`UnwantedLoads`、`BlobUrls::flush_revoked`、`PendingCspReport` |

### 2. 宿主介面與 Bundle 接線一覽

```text
Thread 級（Main / DedicatedWorker / SharedWorker 共用）
├─ CommonThreadHosts
│   ├─ dom::DomSink + dom::DomRuntimeConfig（無 protocol 依賴的 6 類即時命令 + ID / GC close hook）
│   ├─ task_waker / port_waker / platform_task_waker / console_sink
│   └─ dom_api 共用窄 trait：IndexedDbSink、StreamSink（BlobRead + FetchStream）、WorkerHost
├─ MainThreadHostBundle（ScriptEngine::bind_thread_hosts）
│   └─ CommonThreadHosts + StorageHost（升格）+ CookieHost + port_bridge + placeholder_waker + agent
└─ WorkerHostBundle（WorkerEngine::bind_hosts）
    └─ CommonThreadHosts + canvas_layout（WorkerGlobalHost 隨 create_global 傳入）

LocalRoot 級（僅主執行緒，bind_local_root_on 與 OpenedRootFactory 共用）
└─ LocalRootHostBundle（EngineLocalRoot::bind_hosts & OpenedPage）
    └─ FrameClient + LoadSink + InputMonitor（建立時綁一次、commit 就地更新）
```

### 3. 統一清理契約

任何 ExecutionContext 結束（文件 discard、換頁、iframe 移除、LocalRoot 銷毀、Worker 正常關閉或早退）都經由同一條 `dom::Cx::teardown_execution_context()` 與引擎／宿主單點收尾，不再由各退出點分別手寫 `abort_all_*`。

## 詳細設計

### 1. `dom` 層整併：`dom::DomSink`、`DomRuntimeConfig` 與 `teardown_execution_context`（`crates/dom`）

- **`dom::DomSink` trait**（新增於 `crates/dom/src/sink.rs` 並於 `crates/dom/src/lib.rs` re-export）：
  ```rust
  pub trait DomSink {
      fn submit_crypto(&self, _job: webcrypto::CryptoJob) {}
      fn submit_websocket(&self, _command: WebSocketCommand) {}
      fn submit_event_source(&self, _command: EventSourceCommand) {}
      fn submit_broadcast_channel(&self, _command: BroadcastChannelCommand) {}
      fn submit_canvas_encode(&self, _encode: CanvasEncode) {}
      fn submit_image_bitmap_job(&self, _job: ImageBitmapJob) {}
  }
  ```
  - 所有方法採 `&self`，實作端直接持有具體 manager handle（單層 vtable，零雙層 `Box<dyn>` 包裝）。
  - `dom::Changes` 移除原本 4 個 Submitter（`crypto_submitter`、`websocket_submitter`、`event_source_submitter`、`broadcast_channel_submitter`）、4 個常駐測試 fallback `Cell<Vec<...>>`（`crypto_jobs`、`websocket_commands`、`event_source_commands`、`broadcast_channel_commands`）以及 `canvas_encodes`、`image_bitmap_jobs` 共 10 個欄位，改於 `Changes` 尾端放 1 個 `sink: Option<Box<dyn DomSink>>`（遠離 `version`／`microtasks`／`collections` 等熱欄位）。
  - 提供內建測試用 `RecordingDomSink`（及 `Dom::install_recording_sink(&mut self) -> Rc<RecordingDomSink>` 便利方法），涵蓋全部 6 類命令紀錄，取代原本 6 個 `Dom::take_*` 方法。
- **`dom::DomRuntimeConfig`**：
  - 收斂跨執行緒／GC finalizer 設定：`websocket_ids: Option<WebSocketIds>`、`broadcast_channel_ids: Option<Arc<AtomicSequenceNumber<u64>>>`、`broadcast_channel_close_hook: Option<BroadcastChannelCloseHook>`，由 `Dom::configure_runtime(&mut self, config: DomRuntimeConfig)` 一次安裝（仍可各欄位按需為 `None`）。
- **`Storage` 與 `Cookie` 佇列移除**：
  - `Cx::storage_set` 回傳 `StorageSetResult`（`Changed(StorageChange)`、`Unchanged`、`QuotaExceeded`），`Cx::storage_remove`／`Cx::storage_clear` 回傳 `Option<StorageChange>`，移除 `dom::Changes` 內 `storage` 模組的 `changes` 暫存佇列與 `take_storage_changes`。
  - 移除 `CookieWrite`、`Cx::queue_cookie_write` 與 `Cx::take_cookie_writes`。
  - `dom::Microtasks::STORAGE` 更名為 `Microtasks::STORAGE_LISTENERS`（僅於 `window` 登記 `storage` listener 時置位）；新增 `Microtasks::SCRIPTS`（於 `Cx::queue_script`／`queue_module_script` 時置位）。
- **單點清理 `Cx::teardown_execution_context(&self, context: Gc<'gc, ExecutionContext>) -> ContextTeardown`**：
  - 一次執行：`abort_context_websockets(context)`、`abort_context_event_sources(context)`、`abort_context_broadcast_channels(context)`、`clear_execution_context_indexed_db(context)`、`drain_stream_ports(context)`，回傳 `ContextTeardown { idb_scope_id: Option<u64>, stream_port_callbacks: Vec<u64> }`。
  - `discard_one_document` 與 `set_frame_document`（主框換頁）改呼叫共用路徑；`ContextTeardown` 結果在 `dom_api`／`dom_js` 的 `realms_gone`／`realm_left`／`WorkerEngine::teardown` 消費，確保任何文件或 worker 結束時五類資源同歩撤銷。

### 2. `dom_api` 層窄 trait 去重與 Bundle 介面（`crates/dom_api`）

- **`StreamSink`（合併 `BlobReadSink` 與 `FetchStreamSink`）**：
  - 合併於單一 trait（含 `start_blob_read`、`start_blob_stream_read`、`pull_blob_read`、`cancel_blob_read`、`acquire_test_blob`、`pull_fetch_stream`、`cancel_fetch_stream`），沿用既有 `BlobPullResult`（`StreamPullResult`）。
- **`IndexedDbSink` 跨 Main／Worker 共用**：
  - Worker 改直接安裝並使用 `IndexedDbSink`；從 `WorkerGlobalHost` 刪除 `send_indexed_db`（保留 `worker_token` 標示來源）。
  - 刪除 [dom_api/src/indexed_db.rs](../../crates/dom_api/src/indexed_db.rs)、[dom_js/src/listeners.rs](../../crates/dom_js/src/listeners.rs) 與 [dom_js/src/indexed_db.rs](../../crates/dom_js/src/indexed_db.rs) 三處 `if worker_global_host ... else indexed_db` 分岔。
- **`StorageHost` 升格為主執行緒級**：
  - `StorageHost::open_storage_area(&self, local_root: LocalFrameToken, frame: LocalFrameToken, kind: StorageKind) -> Option<OpenedStorageArea>` 顯式接收 `local_root` 供 `sync_call_of` 使用；`storage_changed(&self, change: dom::StorageChange)` 直接走進程級通道。
  - 從 `Frames::LocalRootData`、`OpenedPage` 與 `EngineLocalRoot` 移除 `storage_host`。
- **`Storage` 與 `Cookie` 即時推入**：
  - `OpFront` 新增 `storage_changed(&mut self, change: dom::StorageChange)` 與 `set_cookie(&mut self, loader: u64, url: &str, line: &str)`；[dom_api/src/storage.rs](../../crates/dom_api/src/storage.rs) 的 `set_item`／`remove_item`／`clear` 與 [dom_api/src/cookie.rs](../../crates/dom_api/src/cookie.rs) 的 `set_document_cookie` 改標 `#[front]` 直接推送。
  - `open_for_listeners` 維持於操作外由 `Microtasks::STORAGE_LISTENERS` 觸發（因 `open_storage_area` 同步阻塞等待 Browser）。
- **`WorkerHost` 與 `WorkerGlobalHost` 精簡**：
  - 兩者皆移除 `port_waker()`（改由 `CommonThreadHosts::port_waker` 單點傳入 `Dom::set_port_waker`）。
  - `WorkerGlobalHost` 移除 `send_indexed_db` 與 `port_waker`，保留 worker 專屬控制（`post_to_owner`、`close`、`report_error`、`fetch_script`、`start_module_fetch`、`refuse_module_fetch`、`worker_token`）與 worker 自己的無-Frame `fetch`／`blob:` URL 方法。
- **`LoadSink` 清理**：
  - 維持 per-LocalRoot（帶 `FrameId`、`FetchOrigin`、回傳 `Option<u64>` 與圖片／script／sheet／`frame_gone`）。
  - 移除 `LocalRootData::requests: Vec<FrameRequest>` 與 `ScriptEngine::local_root_take_frame_requests`（無 `LoadSink` 的退路佇列；相關測試改裝輕量 mock `LoadSink`）。
- **`InputMonitor` 就地更新**：
  - `PendingUserInputMonitor` 內部改持 `DrawnDocumentSlot`（`Rc<Cell<Option<(DocumentId, dom::NodeId)>>>`），於 LocalRoot 建立時放入 `LocalRootHostBundle` 一次綁定，每次 `commit_navigation`／`show_initial_document` 只就地更新 `pending_input_drawn`，不再呼叫 `set_input_monitor` 或重配 `Box`。
- **3 組 Bundle 與 `WorkerEngine::teardown`**：
  - 定義 `CommonThreadHosts`、`MainThreadHostBundle`、`LocalRootHostBundle`（`OpenedPage` 直接攜帶）、`WorkerHostBundle`（皆實作 `Default` 方便單測以 `..Default::default()` 局部注入）。
  - `ScriptEngine` 收斂零散 setter 為 `bind_thread_hosts(&mut self, hosts: MainThreadHostBundle)` 與 `local_root_bind_hosts(&mut self, root: FrameId, hosts: LocalRootHostBundle)`（透過 `EngineLocalRoot::bind_hosts` 暴露）；保留具雙向回傳或階段依賴的 `set_devtools_queue`、`set_layout`、`set_stacks_wanted`。
  - `WorkerEngine` 收斂 15+ 個零散 `set_*`／`abort_all_*`／`take_canvas_*`／`take_image_bitmap_*` 為 `bind_hosts(&mut self, hosts: WorkerHostBundle)`、`drain_pending_csp_reports(&mut self)` 與 `teardown(&mut self)`。

### 3. `dom_js` 與 `dom_wasm` 引擎適配與快取版面守衛（`crates/dom_js`、`crates/dom_wasm`）

- **`dom_js::Caches` 熱路徑版面守衛**（[dom_js/src/state.rs](../../crates/dom_js/src/state.rs)）：
  - 鑑於先前 `State::layouts` 未包 `Box` 曾導致 `setAttribute` 微架構偏移退步（256 → 332 cycles），將所有冷宿主服務（`worker_host`、`worker_global_host`、`storage_host`、`cookie_host`、`indexed_db`、`blob_reads`、`stream_sink`、`streams`）收進單一 `Box<HostServices>` 掛在 `Caches` 尾端（遠離 `strings`、`names`、`name_slots`、`attribute_slots` 與 `State::reported`/`dom`），確保熱欄位更緊湊。
  - `State` 移出 `cookie_host`，不再散落兩處。
  - `queue_microtasks` 僅在 `microtasks.scripts()` 時呼叫 `send_all_script_fetches`，僅在 `microtasks.storage_listeners()` 時呼叫 `dom_api::open_for_listeners`。
- **`dom_wasm` 簡化**（[dom_wasm/src/engine.rs](../../crates/dom_wasm/src/engine.rs)）：
  - `WasmEngine::bind_thread_hosts` 僅取用 `task_waker`、`console_sink`、`user_agent`、`webdriver`（其餘 JS-only 欄位自然 drop）；`local_root_bind_hosts` 僅取用 `frame_client` 與 `load_sink`，移除 10+ 個空方法與無用的 `Dom` Submitter 安裝。
- **`destroy_local_root` 與 `frames_gone` 清理對齊**（[dom_api/src/frame_ops.rs](../../crates/dom_api/src/frame_ops.rs)、[dom_js/src/frames.rs](../../crates/dom_js/src/frames.rs)）：
  - `destroy_local_root` 與 `frames_gone` 共用 `settle_gone_promises` 清理屬於 `removed` 的待決 fullscreen／storage access promise，並呼叫 `host.realms_gone(&removed)` 透過 `Cx::teardown_execution_context` 取得各 frame 的 `ContextTeardown`，送出 `ForgetScope`、清 `stream_ports`、取消 `blob_reads.pending` 中屬於被銷毀 `ExecutionContext` 的讀取並呼叫 `StreamSink::cancel_blob_read`（同時移除對應 `when_defined` promise resolver）。
  - **`swap_local_root_to_remote` 順序不變式**：`realms_gone` 不呼叫 `detach_global`，而 `destroy_local_root` 在呼叫 `realms_gone(&removed)` 與 `local_root_gone(root, &data)` 後回傳 `Some(removed)`，讓 `swap_local_root_to_remote` 在丟棄 `removed` 前仍可安全取得舊 root 的 global proxy 交給 `make_remote_window_proxy`。
  - `HostServices::drop` 同步補齊取消所有剩餘 `blob_reads.pending`。

### 4. `renderer` 接線統一與 `WorkerRuntime` RAII Guard（`crates/renderer`）

- **主執行緒**（[devtools.rs](../../crates/renderer/src/render_thread/devtools.rs)、[render_thread.rs](../../crates/renderer/src/render_thread.rs)、[documents.rs](../../crates/renderer/src/render_thread/documents.rs)、[blob.rs](../../crates/renderer/src/blob.rs)）：
  - `RendererDomSink` 實作 `dom::DomSink`，直接持有 `crypto_worker`、`canvas_encoder`、`websockets`、`event_sources`、`broadcast_channel` 傳送端（單層 vtable）；`RendererIndexedDbSink::boxed` 與 `RendererStreamSink::boxed` 供主執行緒與 Worker 共用。
  - `make_engine` 建構單一 `MainThreadHostBundle`（`wasm == true` 時僅填入 wasm 所需欄位，不浪費配置 JS-only host）呼叫一次 `engine.bind_thread_hosts(...)`。
  - 抽出單一 `make_local_root_hosts(...) -> LocalRootHostBundle`，供 `bind_local_root_on` 與 `OpenedRootFactory::create_opened_page` 共用；`PendingUserInputMonitor` 透過 `DrawnDocumentSlot` 就地更新目前繪製文件。
  - 移除 `start_canvas_encodes()`（主執行緒 3 處）與 `handle_frame_requests()` 迴圈（`after_task` 直接呼叫 `active.forget_gone_frames()`）。
- **Worker 執行緒**（[worker_thread.rs](../../crates/renderer/src/worker_thread.rs)）：
  - 抽出 `WorkerRuntime` 結構體與 `WorkerRuntime::new(...)`：統一建立 `blob_readers`、`websockets`、`event_sources`、`fetch_streams`、`workers`、`WorkerDomSink`（實作 `dom::DomSink`）與 `WorkerHostBundle` 並一次呼叫 `engine.bind_hosts(...)`，徹底消除 `run_dedicated` 與 `run_shared` 約 100 行重複接線。
  - 由 `WorkerRuntime` 持有 `engine`、`begin_frame_sub` 與全部傳輸管理器並實作 `impl Drop for WorkerRuntime` 作為 RAII teardown guard：任何正常結束、頂層 `self.close()`、語法／模組解析失敗或 `shared.stopping()` 早退路徑一律依序執行 `engine.teardown()`、`engine.drain_pending_csp_reports()`、`websockets.abort_all()`＋`websockets.finish_worker()`、`event_sources.abort_all()`、`drop(begin_frame_sub)`、`workers.terminate_all()`。
  - `run_worker_loop` 每拍呼叫 `engine.drain_pending_csp_reports()` 安全清空 `PendingCspReport`（防記憶體累積），並移除原本的 `take_canvas_encodes`／`take_image_bitmap_jobs` 拉取迴圈。

### 測試

- **單元與整合測試**：
  - `crates/dom`：`RecordingDomSink` 覆蓋 6 類命令與 `DomRuntimeConfig`；`Cx::teardown_execution_context` 驗證一次中止 WS／ES／BC／IDB／stream ports；`storage_set`／`remove`／`clear` 直接回傳 `StorageChange`。
  - `crates/dom_api` 與 `crates/dom_js`：
    - `destroy_local_root` 必壞回歸測試（共行程兩個 local root 時，銷毀其一必須送出 `ForgetScope`、清空 `indexed_db.scopes`、取消該 context 的 `blob_reads.pending`、清 `stream_ports` 與 pending fullscreen／storage access promise，且不影響另一個存活 local root）。
    - `swap_local_root_to_remote` 順序不變式測試（換出為 proxy 後，既有跨 frame 參照仍握著同一個 `WindowProxy`，同時舊 root 的 IDB scope 與 blob read 已清理）。
    - `Storage`／`Cookie` 即時推入測試（寫後同呼叫立即送達 host，且 `addEventListener("storage", ...)` 仍於操作外透過 `STORAGE_LISTENERS` 開啟 area）。
    - Worker 透過共用 `IndexedDbSink` 與 `StreamSink` 運作、不再走 `WorkerGlobalHost`。
    - `WasmEngine` 透過 Bundle 接線且不啟動 JS-only host。
  - `crates/renderer`：
    - `run_shared` 頂層 `self.close()`、`shared.stopping()`、`run_dedicated` 解析錯誤早退必壞回歸測試：確認 `EventSource` 與 `BroadcastChannel` 皆收到 `Cancel`／`Unregister`、`WebSocket` 收到 `Abort`、`workers.terminate_all()` 必執行。
    - Worker 觸發含 `report-to`/`report-uri` 的 CSP 違規後，`PendingCspReport` 佇列於 turn 結尾清空不累積。
    - `CanvasEncode`／`ImageBitmapJob` 於主執行緒與 Worker 皆在呼叫當下立即送達 `CanvasEncoder`，不依賴 `after_task` 補抽。
- **效能微基準驗證**：
  - 改動 `dom::Changes` 與 `dom_js::State`／`Caches` 後必跑 `python3 scripts/bench.py calls` 驗證 DOM binding 熱路徑（`setAttribute`、`getAttribute`、`appendChild`、`createElement`）無回歸。
- **靜態與全量檢查**：
  - `python3 scripts/sanity.py deps`、`boundary`、`numerics`、`docs`、`tests`；各階段跑改動 crate 測試與 **mutation test**（針對新清理路徑、`DomSink` 派發、`Storage`/`Cookie` 即時推入、`Microtasks::SCRIPTS` 與 `WorkerRuntime` teardown）；全案收尾跑 `cargo test --workspace`、`cargo fmt --check`、`cargo clippy --workspace --all-targets` 與相關 WPT 目錄（`websockets/`、`eventsource/`、`webmessaging/broadcastchannel/`、`IndexedDB/`、`webstorage/`、`cookies/`、`FileAPI/`、`WebCryptoAPI/`、`workers/`）。

### 分階段

1. **第 1 階段：`dom` 層 `DomSink` 整併與 `teardown_execution_context` 底座**（`dom`、`dom_api`、`dom_js`、`renderer`）
   - 落地 `dom::DomSink`（收斂 4 個 Submitter ＋ 遷入 `CanvasEncode`／`ImageBitmapJob`）、`dom::DomRuntimeConfig`、`RecordingDomSink`。
   - 落地 `Cx::teardown_execution_context` 並接入 `discard_one_document`／`set_frame_document`。
   - 移除主執行緒 3 處＋Worker 1 處手動 `start_canvas_encodes` 與 `WorkerEngine::take_canvas_encodes`／`take_image_bitmap_jobs`。
   - 跑 `bench.py calls` 確認 `dom::Changes` 瘦身無退步，完成單元測試與 mutation test。
2. **第 2 階段：`dom_api` 窄 trait 去重、3 組 Bundle 接線與 `Storage`/`Cookie` 即時推入**（`dom`、`dom_api`、`dom_js`、`dom_wasm`、`renderer`）
   - 合併 `BlobReadSink`＋`FetchStreamSink` → `StreamSink`；Worker 改共用 `IndexedDbSink`（移除 `WorkerGlobalHost::send_indexed_db` 與 3 處分岔）；移除重複 `port_waker`；`StorageHost` 升格為主執行緒級；`InputMonitor` 改為就地更新。
   - `StorageChange`／`CookieWrite` 改由 `OpFront` 即時推入（`Microtasks::STORAGE` → `STORAGE_LISTENERS`）；補 `Microtasks::SCRIPTS` bit；移除 `LocalRootData::requests`（`FrameRequest`）退路。
   - 導入 `CommonThreadHosts`、`MainThreadHostBundle`、`LocalRootHostBundle`（`bind_local_root_on` 與 `OpenedRootFactory` 共用）、`WorkerHostBundle` 與 `dom_js::Caches` 單一 `Box<HostServices>`；簡化 `WasmEngine`。
   - 跑 `bench.py calls` 守住 `State`／`Caches` 熱路徑版面，完成單元測試與 mutation test。
3. **第 3 階段：清理路徑收斂、Worker `WorkerRuntime`＋RAII Guard 與收尾**（`dom_api`、`dom_js`、`dom_wasm`、`renderer`、`docs`）
   - 讓 `destroy_local_root` 併入 `realms_gone` 清理（`ForgetScope`、stream ports、pending fullscreen／storage access promises、`blob_reads.pending` 取消）並鎖死 `swap_local_root_to_remote` 順序測試；補齊 `Caches::drop` 取消剩餘 `blob_reads.pending`。
   - 抽出 `worker_thread.rs` 的 `WorkerRuntime` 與 RAII teardown guard，合併 `run_dedicated`／`run_shared` 重複接線、接入 `WorkerEngine::teardown()`、補齊 Worker `PendingCspReport` 安全 drain，補齊全套早退回歸測試與 mutation test。
   - 更新 `docs/architecture.md`、`docs/test-gaps.md` 與各 crate `README.md`，跑完所有靜態檢查與相關 WPT 目錄。

## 缺點

- **跨 5 個 crate 的介面重整**：`dom`、`dom_api`、`dom_js`、`dom_wasm`、`renderer` 及其單元測試 mock 均需配合更新簽名（尤其原本依賴 `dom.take_*` 測試方法的測例改用 `RecordingDomSink`）。
- **宿主介面仍維持 `dom` 與 `dom_api` 兩層**：為保持 `dom` 零 `protocol` 依賴與文件銷毀原子中止，不將 `DomSink` 強搬上 `dom_api`，開發者須依「是否需要 `protocol`／同步回傳／`FrameId`」判斷放哪一層。
- **保留 `dom_js/src/frames.rs` 4 處 Main／Worker fetch 分岔**：因尊重 `LoadSink`（per-LocalRoot、帶 `FetchOrigin` 與 `SentFetch`）與 `WorkerGlobalHost`（per-worker、無 DevTools `NetworkAgent`）的真實差異，未強行壓成同一個簽名。
- **`State`／`Caches` 版面敏感**：重組欄位時若未將冷宿主集中在單一 `Box<HostServices>`，可能引發微架構 cache-line 退步，須以 `bench.py calls` 把關。

## 理由和其他做法

- **決定 1（選 `1A`，不選 `1B`／`1C`）**：
  - 不選 `1B`（全部上移至 `dom_api`）：`discard_one_document`／`set_frame_document` 散佈於 `dom` 內部多條路徑，改成暫存或回傳待中止清單只會重新製造模式 2 與漏清風險，且 GC finalizer 的 `BroadcastChannelCloseHook` 本就無法上移。
  - 不選 `1C`（僅在 `renderer` 寫 helper）：`dom::Changes` 與 `WorkerEngine` 仍保留 4 組平行 Submitter 與 4 個空 fallback `Vec`，無法抑制未來持續膨脹。
- **決定 2（選 `2A`，不選 `2B`／`2C`）**：
  - 不選 `2B`（強行合併 `LoadSink` 與 `WorkerGlobalHost` 的 `fetch`/`blob URL`）：兩邊在 `FrameId`、`FetchOrigin`、`NetworkAgent` 與 `SentFetch` 所有權上有真實差異，硬合只會製造 `Option` 假欄位或擴大無關改動面。
  - 不選 `2C`（合併為 2 個 60+ 方法的 god trait）：迫使預設空實作失去漏接編譯期檢查、拉高單元測試 mock 成本，且 `&self`／`&mut self` 混用會逼出多餘 `RefCell`。
- **決定 3（選 `3A`，不選 `3B`／`3C`）**：
  - 不選 `3B`／`3C`（保留 `CanvasEncode`／`StorageChange`／`CookieWrite` 於舊模式）：`CanvasEncode` 與 `CryptoJob` 同質卻走兩套模式、`Storage`/`Cookie` 寫入不需 V8 配置卻每次多開 `v8::HandleScope`，留著例外會讓三段分界名存實亡。
- **決定 4（選 `4A`，不選 `4B`）**：
  - 不選 `4B`（僅逐點修補 4 處漏清）：無法防止後續新增退出路徑或 Web API 再次失同步。
- **決定 5（選 `5A`，不選 `5B`）**：
  - 不選 `5B`（對 `WorkerEngine` 暴露 `dom_mut()`）：會迫使 `worker_thread.rs` 的輕量 mock 全部配置真實 `elise::Heap`，且模糊引擎封裝邊界。

## 先例

- **Chromium／Blink**：
  - Blink 與 `content` 層之間採分作用域的窄介面：`LocalFrameClient`／`ResourceFetcher`（per-frame，掛 `ResourceLoadObserverForFrame`）、`WebWorkerFetchContext`（per-worker），以及由 `BrowserInterfaceBroker` 統一提供給 Window 與 Worker 共用的 Mojo 服務（`IDBFactory`、`BlobRegistry`、`WebSocketConnector`、`BroadcastChannelProvider`）。選項 `2A`＋`5A` 即對齊此分層。
  - 清理路徑上，Blink 透過 `ExecutionContext::NotifyContextDestroyed()` 單點廣播給所有 `ExecutionContextLifecycleObserver`，並由 `WorkerThread::PerformShutdownOnWorkerThread()` 單一收尾，對應本 RFC 的 `Cx::teardown_execution_context` 與 `WorkerRuntime` RAII guard（選項 `4A`）。
  - 刻意不照做的地方：Blink 靠 Oilpan 雙向 raw pointer 讓宿主回呼可重入執行腳本，machopo 維持 `Dom::mutate` 內零 V8 配置與不可重入的靜態借用安全，因此保留精簡的 Call-end 橋接層（僅限需 V8 stack／建 realm／跑腳本之步驟）。

## 已決定的事項

以下 5 項設計決定於 **2026-12-21** 確認：

1. **`1A`（`dom::DomSink` 整併）**：將 `dom` 上 4 個 Submitter 整併為單一 `dom::DomSink` trait（單層 vtable、`&self`），搭配 `dom::DomRuntimeConfig` 與測試用 `RecordingDomSink`，移除 4 個常駐 fallback `Vec`；維持 `dom` 零 `protocol` 依賴與文件銷毀原子中止。不選全部上移 `dom_api`（`1B`）或僅加外層 helper（`1C`）。
2. **`2A`（`dom_api` 正交窄 trait 去重與作用域重劃）**：Worker 改直接共用 `IndexedDbSink`（從 `WorkerGlobalHost` 刪除 `send_indexed_db`）、合併 `BlobReadSink`＋`FetchStreamSink` 為 `StreamSink`、移除 `WorkerHost`／`WorkerGlobalHost` 重複的 `port_waker`、`StorageHost` 升格為主執行緒級、`InputMonitor` 改為 LocalRoot 建立時綁定一次並就地更新、`FontLoadingHost` 留於 `FrameLayout`；`LoadSink` 與精簡 `WorkerGlobalHost` 維持各自自然簽名。不選硬合 `FetchSink`（`2B`）或 2 個巨型 god trait（`2C`）。
3. **`3A`（三段分界確立與遺留項目歸位）**：明確劃分即時推入／Call-end 橋接／Turn-end 批次拉取三段準則，將 `CanvasEncode`／`ImageBitmapJob` 併入 `DomSink` 即時推入、`StorageChange`／`CookieWrite` 改由 `OpFront` 即時推入（`Microtasks::STORAGE` 縮為 `STORAGE_LISTENERS`）、補上 `Microtasks::SCRIPTS` bit，並移除無 `LoadSink` 的 `LocalRootData::requests`（`FrameRequest`）退路。不選保留現況舊模式（`3B`／`3C`）。
4. **`4A`（統一生命週期清理契約與 RAII Guard）**：新增 `dom::Cx::teardown_execution_context()`、`destroy_local_root` 併入 `realms_gone`（補齊 `ForgetScope`、stream ports、pending fullscreen／storage access promise 與 `blob_reads.pending` 取消，守衛 `swap_local_root_to_remote` 順序）、`renderer` Worker 層抽出共用 `WorkerRuntime`＋RAII teardown guard 消除 Dedicated／Shared 重複與早退漏清，並安全 drain Worker `PendingCspReport`（不變更既有網路回報行為）。不選僅逐點零散修補（`4B`）。
5. **`5A`（三組強型別 Bundle 接線＋單一 `WorkerEngine::teardown()`）**：導入 `CommonThreadHosts`、`MainThreadHostBundle`、`LocalRootHostBundle`（`OpenedPage` 與 `bind_local_root_on` 共用）與 `WorkerHostBundle`，取代 25+ 個零散 `set_*`／`abort_all_*`；維持 `WorkerEngine` 不暴露 `dom_mut()`，讓 `WasmEngine` 僅取用其所需欄位，並於 `dom_js::Caches` 將冷宿主集中置於單一 `Box<HostServices>` 守住熱路徑版面。不選暴露 `WorkerEngine::dom_mut()`（`5B`）。

## 待決定

無（全案三階段實作與驗收均已完成，見 `progress.md`）。

## 之後的可能

- **Worker CSP 網路回報（`report-to`／`report-uri`）**：若日後需要補齊 Worker 端 CSP 違規網路上報，可直接在 `WorkerRuntime` 的 turn 結尾複用主執行緒的 `flush_pending_csp_reports` 邏輯並掛上 `worker: Some(worker_token)`（`protocol::renderer::RendererHostMsg::QueueReport` 與 `FetchResource` 已預留該欄位）。
- **Worker `FontFaceSet`（`self.fonts`）**：因 `FontLoadingHost` 維持經由 `FrameLayout::font_loading()` 提供，未來只需在 `WorkerCanvasLayout` 補上實作即可自然對齊，不需新增宿主接線入口。
- **更多背景工作型 Web API**（如 WebLocks、Cache API、WebTransport）：若無 `protocol` 依賴可直掛 `dom::DomSink`，需 `protocol`／跨行程授權者則以獨立窄 trait 加入 `CommonThreadHosts`（編譯期強制 Main／DedicatedWorker／SharedWorker 同步接線，並納入 `Cx::teardown_execution_context`）。

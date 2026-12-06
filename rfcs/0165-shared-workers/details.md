# RFC 0165 的細節：通用 worker 底座與 SharedWorker

這份是 `README.md` 的補充，記錄 2026-12-06 對 `browser`、`net`、`protocol`、`renderer`、`dom`、`dom_api_macros`、`dom_api`、`dom_js`、`dom_wasm`、`shell` 與既有 WPT 清單進行五個邊界盤點所得的程式碼現況、陷阱清單、鎖序規範與詳細修改點。結論與決定以 `README.md` 為準。

---

## 1. 邊界 A：Process 模型、`RenderProcessHosts`、`SiteInfo` 與 Shutdown 現況

### 1.1 存活與回收的兩處分頁綁定點
- `crates/browser/src/site_instance.rs`：
  - `Hosted`（`L107-116`）僅持有 `host`、`site_instances: Vec<Weak<SiteInstance>>`、`local_roots: Vec<HostedLocalRoot>`、`retired_roots: HashSet<LocalFrameToken>`。
  - `Hosted::in_use()`（`L119-121`）僅檢查 `site_instances.iter().any(|w| w.strong_count() > 0)`，且每次 `RenderProcessHosts::add()`（`L232`）開頭都執行 `self.hosts.retain(|_, hosted| hosted.in_use())`：沒有 `SiteInstance` 強引用的純 worker 行程會被立刻刪除並觸發 `Drop for RenderProcessHost` 關閉行程。
  - `release_local_root_swapping()`（`L521-546`）在 `local_roots` 變空時直接 `self.hosts.remove(&instance.renderer)` 並回傳 `Some(RenderProcessHost)`，由呼叫端 `WebContents` 執行 `unload()`／`shutdown()`。
  - `RenderProcessHosts::add()`（`L224-253`）是唯一登錄入口，強制要求 `BrowsingInstanceId`、`LocalFrameToken`、`TabId`、`FrameTreeNodeId`。

### 1.2 純 Worker 行程啟動開銷稽核（`crates/browser/src/render_process_host.rs` `L911-1106`）

| 元件 | Multi-process | `--single-process` | 強制／惰性 | 純 Worker 行程處理 |
| --- | --- | --- | --- | --- |
| `Compositor` thread | 首次 `CreateLocalRoot` 才建 | 同左 | **惰性** | 零開銷 |
| Viz `FrameSink` 註冊 | 建立 `LocalRoot` 時才註冊 | 同左 | **惰性** | 零開銷 |
| `StylePool`、`CanvasEncoder`、`Workers`、`ScriptEngine` | 用到才建 | 同左 | **惰性** | 零開銷 |
| GPU tile shm（16 × 256 KiB = 4 MiB）與 `ContextLostForwarder` | 傳 `gpu: Some` 時預配 | 傳 `gpu: Some` 時掛 observer | 依參數 | **傳 `gpu: None` 即零開銷** |
| `FontDataService` / `FontNames` / `TextContext` | 強制複製清單進 `ChildInit` | 同左 | 強制 | 輕量（第 1 段決定是否省略） |
| `CrRendererMain`（8 MiB stack）＋ `Chrome_ChildIOThread` | 強制 | `CrRendererMain`＋每 host 一條 `Chrome_IOThread` | 強制 | 保留作為行程控制面 |

### 1.3 無 `TabId` 行程的 `BadMessage`、`RendererGone`、`RevokeBlobUrl` 與 Shutdown 缺口
- **`BadMessage` 安全缺口**：`BrowserView::on_contents_event`（`crates/shell/src/browser_view.rs:2144-2154`）查 `self.hosts.tabs_of(renderer)` 後呼叫 `bad_message_on(tabs, ...)`（`L2248-2273`），而 `host.kill()` 是在 `WebContents::received_bad_message_from`（`crates/browser/src/web_contents.rs:8449-8451`）裡執行；`crates/shell/src/headless.rs:747-760` 亦以 `web_contents.has_renderer(renderer)` 為條件。純 worker 行程的 `tabs` 為空，`host.kill()` **永遠不會執行**。
- **`RendererGone` 不回收**：`Route::Renderer(hosted.tabs())` 回傳空 `Vec`，導致 `WebContents` 不會呼叫 `host.ended()`（子行程不 reap、`link.close()` 與 `child_gone` 不跑），該條目滯留在 `RenderProcessHosts`。
- **`RevokeBlobUrl` 被跳過**：`WebContents` 於 `web_contents.rs:8005-8007` 呼叫 `partition.network().forget_blob_url`，對純 worker 行程因 `tabs` 為空而被略過。
- **Graceful Shutdown 遺漏**：`BrowserView::shutdown()`（`crates/shell/src/browser_view.rs:2901-2914`）與 `crates/shell/src/headless.rs:841-855` 僅遍歷 `WebContents` 送 `Shutdown` 並等 `wait_for_shutdown`，不遍歷 `RenderProcessHosts`；且 `crates/shell/src/main.rs:836, 866-869` 最後直接 `terminate_current_process_immediately()`（不跑 `Drop`），使純 worker 行程在 `StoragePartition::close()` 寫盤期間仍存活。

### 1.4 `SiteInfo` 與 `ProcessLock` 規則
- `crates/browser/src/site_info.rs`：`allows_origin(None, tuple_origin)` 回傳 `false`（`L244`），未先鎖定 `site_info` 無法向 `register_loader()` 註冊 tuple origin loader。
- `crates/browser/src/render_process_host.rs:1291-1311`：`register_loader()` 同時驗證 `allows_origin(self.site_info, &params.origin)` 與 `self.site_info.is_none_or(|lock| lock.isolation() == params.isolation.as_ref())`。
- 因此 1A-1 獨立 worker 行程在 Browser 抓完主腳本算出最終 `PolicyContainer` 後，必須先 `set_site_info(SiteInfo::for_origin(origin) + isolation)`，再 `register_loader(params)`。

---

## 2. 邊界 B：免 Main-Thread 路由、`WorkerToken`、Per-Worker Loader 與三項底座債

### 2.1 免 Main-Thread 路由現況
- **Multi-process**：Browser IO thread／`NetworkService` thread 送出 `Routed { local_root: None, msg }` → 子行程 `Chrome_ChildIOThread`（`crates/renderer/src/child_process.rs:68-80`）呼叫 `to_main.send` → `RendererSender::send`（`crates/renderer/src/task_queue.rs:903-934`）直接攔截 `PortMessage`／`PortClosed`／`PortReleased`／`PortLane` 與帶 `worker: Some(...)` 的 `ReceivedRedirect`／`ResourceResponse`／`WorkerScript`，鎖獨立的 `worker_routes` 投進目標 `WorkerScheduler` 的 `WorkerQueue::Browser`，**完全不經過 `CrRendererMain`**。
- **In-process（`--single-process`）**：Browser IO thread／`NetworkService` thread 透過 `Way::Local(Arc<MainThreadScheduler>)` 執行同一段 `RendererSender::send` 分流，同樣不經過 `CrRendererMain`。

### 2.2 既有 Dedicated Worker 底座債實查結果
1. **巢狀 Dedicated Worker COEP 債（與 SharedWorker 100% 重疊）**：
   - `crates/protocol/src/renderer.rs:1580-1587` 的 `DedicatedWorkerCreated` 未帶 `parent_worker`，`crates/renderer/src/worker_thread.rs:443-458, 882` 沿用最頂層文件的 `loader: u64`，`crates/browser/src/render_process_host.rs:2124-2156` 固定讀 `loaders.params.get(&loader).policy_container`（最外層文件）而非父 worker 的 `Worker::embedder_policy`。
   - 改為每個 worker 獨立持有 `LoaderParams`（含 `StorageKey` 與 `PolicyContainer`）且 `DedicatedWorkerCreated` 帶 `parent_worker: Option<WorkerToken>` 後一次徹底解決。
2. **跨 context `revokeObjectURL` 與跨行程 `blob:` URL（SharedWorker 硬前置）**：
   - `crates/net/src/blob.rs:30-152` 的 `BlobUrlRegistry` 以 `owner: u64`（`renderer_id`）作為 `load`、`revoke`、`forget`、`revoke_all_of` 的唯一檢查鍵。
   - `crates/renderer/src/loader.rs:207-213`（`BlobUrls::revoke`）與 `crates/renderer/src/worker_thread.rs:698-704`（`GlobalHost::revoke_blob_url`）只在本地表找得到時才送 `RevokeBlobUrl`。
   - `crates/protocol/src/renderer.rs:1700-1702` 的 `RevokeBlobUrl { url }` 未帶 `loader`/`worker`，無法在 Browser 端依 `StorageKey`/origin 驗證撤銷權限。
3. **Worker 結束後的 `keepalive`（核心已實作，`docs/limitations.md` 過時）**：
   - `crates/browser/src/render_process_host.rs:2192` 的 `DedicatedWorkerGone` 已改為呼叫 `HeldLoad::client_gone()`（`L1971-1978, 2434-2435`）→ `LoadHandle::detach()`（`crates/net/src/lib.rs:239-245`），WPT `fetch/api/basic/keepalive.any.js` 的預期失敗檔亦已移除通過；唯 `docs/limitations.md` 的 `dedicated worker` 一條遺漏舊敘述，將於第 3 段清理。SharedWorker 結束時沿用同一條 `HeldLoad::client_gone()` 路徑即可支援 `keepalive`。

### 2.3 `crates/renderer/src/worker_thread.rs` 泛化切面
- **直接共用**：`WorkerQueue`、`WorkerSpec`、`WorkerScheduler`、`Shared`（`stopping`＋`terminator`）、`Agent`、`run()` 主迴圈、`GlobalHost`（`importScripts` 同步等待與 `put_back`、`fetch`、module fetch、blob URL、`port_waker`）與 `Workers` 巢狀子 worker 管理（SharedWorker 內部可建 nested dedicated worker）。
- **需抽象分離**：`Owner::{Main, Worker}` 與 `WorkerEvent` 回報改由生命週期配接器區分（Dedicated 回報同行程 `Owner`；Shared 改收 `WorkerTask::Connect(PortEnd)` 並直接向 Browser 回報 `ScriptFailed`／`WorkerGone`）；主執行緒另維護獨立於文件卸載的 process-level `SharedWorkers` 表（僅受 Browser 停機指令與 `RenderThread::drop` 整體終止）。

---

## 3. 邊界 C：DOM／`dom_api`／`dom_js` 多 Global 擴充清單與陷阱

### 3.1 `[Exposed]`、`GlobalKind` 與測試清單
- `crates/dom_api_macros/src/lib.rs`：
  - `GLOBALS`（`L124`）加入 `"SharedWorker"`；更新 `globals()` 錯誤訊息（`L480`）；`exposed_desc()`（`L953-966`）加入 `shared_worker`；`check()`（`L1294-1308`）令 `of == "Worker"` 接受 `"DedicatedWorker"` 與 `"SharedWorker"`；同步更新 proc-macro 單元測試（`L3003-3085`）。
- `crates/dom_api/src/declare.rs`（`L105-117`）：`Exposed` 新增 `pub shared_worker: bool` 與 `in_shared_worker(self) -> bool`。
- `crates/dom_js/src/templates.rs`（`L1458-1472`）：`GlobalKind` 新增 `SharedWorker` 與 `has()` 分支；`templates::install`（`L1487`）與 `Members::install_ordered` 已完全由 `desc.global` 與 `kind.has()` 驅動，自動建立 `self → SharedWorkerGlobalScope.prototype → WorkerGlobalScope.prototype → EventTarget.prototype`。
- 須同步更新之既有測試：`crates/dom_api/tests/it/table.rs`（`INTERFACES` 名稱順序、非 node 白名單、`not_in_windows`、成員暴露子集合斷言）、`crates/dom_js/tests/it/worker.rs`、`crates/dom_wasm/tests/it/wit.rs:74-150`。

### 3.2 關鍵陷阱核對清單
1. **`V8WorkerEngine::new()` 先裝 `DedicatedWorker` 的 `assert_eq!` panic**：`crates/dom_js/src/worker.rs:32-34` 呼叫 `state::install(data.isolate(), GlobalKind::DedicatedWorker)`，若 `create_worker_realm()` 再以 `GlobalKind::SharedWorker` 呼叫 `state::install` 會撞 `crates/dom_js/src/state.rs:246-250` 的 `assert_eq!`。改由 `V8WorkerEngine::new(settings, kind)` 於建置時即傳入 `WorkerKind`。
2. **`typed.rs::interface_of` 寫死 `DedicatedWorkerGlobalScope`**：`crates/dom_api/src/typed.rs:7480-7482` 須改為依 `cx.worker_global_kind(global)` 查表。
3. **未捕獲例外冒泡的兩處寫死點**：
   - `crates/dom_js/src/listeners.rs:1704-1714`（worker global 自身未取消錯誤呼叫 `host.report_error`）；
   - `crates/dom_api/src/worker.rs:213-216`（nested dedicated worker 冒泡到父 worker global 後再透過 `host.report_to_worker_owner` 往外冒）。
   兩處均須限縮為 `WorkerKind::Dedicated`。
4. **`connect` 事件 `MessageEvent.data` 必為空字串 `""`**：`MessageEvent.data` 宣告為 `AnyOrNull`（`crates/dom_api/src/interfaces.rs:190`），未設定 `JsEdge` 會回傳 `null` 而非 HTML 規範要求的 `""`，`dispatch_connect` 須顯式寫入 `v8::String::empty(scope)`。
5. **AgentCluster 與 COEP**：
   - `WorkerGlobalParams.agent_cluster` 傳入一次 `dom::AgentCluster::unique()` 並寫入 `ExecutionContext::agent_cluster`（不可依賴 `None` fallback，否則每次查詢產生不同 ID 會破壞與 nested dedicated worker 的同群組語意）。
   - `WorkerGlobalParams.cross_origin_isolated` 由 Browser 依 SharedWorker 自身主腳本回應的 `PolicyContainer`（`blob:` 依建立者、`data:` 恆為 `false`）計算後下發，不可沿用 `crates/renderer/src/worker_thread.rs:869` 繼承 owner 的公式；`crates/dom_js/src/conditional_features.rs` 與 `crates/dom/src/time_clamper.rs` 零改動直接生效。
6. **`crates/dom_js/src/modules.rs`**：已完全泛化（`Realm::Worker` 與 `WorkerRealm` 僅持 `Persistent<dom::WorkerGlobalScope>`），可直接重用於 module `SharedWorker` 與動態 `import()`；未來實作 `ServiceWorker` 時再於 `import_dynamically`（`L514-601`）攔截 reject `TypeError`。

---

## 4. 邊界 D：`PortRouter`、`PortBridge` 與 `StoragePartition` 鎖序規範

### 4.1 `PortRouter` 非同步暫管（`claim`）與邊界條件
- `crates/browser/src/port_router.rs` 目前 `Port` 在 `export(client, port, peer)` 後設 `port.carrier = Some(client)`。若等待 SharedWorker 非同步啟動期間未清掉 `carrier`，會出現三個漏洞：惡意 client 可對同一個 `port` 二次通過 `ships()`（double-ship）；可呼叫 `ClosePort` 關掉遠端 `port`；client 當掉時 `renderer_gone` 會因 `concerns(client)` 連同 `port.queue` 一併丟棄。
- 參照 `release_done`（`L428-433`）已有的 `(home: None, carrier: None, held: None)` 狀態，新增原子 `PortRouter::claim(client, &[port]) -> bool`：鎖內驗證 `ships(client, &[port])` 後清掉 `port.carrier = None` 由 Browser 暫管。
  - 啟動前 client 送訊息自動進 `port.queue`（受 64 MiB／256 MiB 上限保護），`deliver_and_arrive` 時按 FIFO `flush`；
  - 啟動失敗／options 不符／COEP 拒絕／Browser 關閉時，呼叫端必須對所有 pending `port_id` 呼叫 `ports.dropped(&[port_id])` 防記憶體洩漏並通知 client 端 `PortClosed`。

### 4.2 `PortBridge` 關鍵修補與保序接管
1. **立即設 `codec` 與修正啟動競態**：
   - `PortBridge::set_codec()` 目前只在 `crates/renderer/src/render_thread/devtools.rs:195-200` 呼叫；`crates/renderer/src/child_process.rs:134-169` 在 `scheduler.set_port_bridge()` 前就呼叫 `io_handle.serve` 啟動 `Chrome_ChildIOThread`。
   - 改為在建立 `PortBridge` 當下透過 `ScriptEngineFactory` 立刻注入無 isolate 相依的 `dom_js::serialize::Codec`，並在 `io_handle.serve` 之前完成綁定。
2. **`PortBridge::accept(id) -> PortEnd` 與 `PortClosed` 修正**：
   - 現行 `crates/renderer/src/port_bridge.rs:252` 在處理 `PortClosed` 時同時移除 `ports.arriving`，會丟棄先到達的緩衝訊息；修正為僅移除 `bridged`。
   - 對 `SharedWorkerConnect` 新增 `PortBridge::accept(id) -> PortEnd` 在 IO 側直接建 `(page, bridge)`、登錄 `bridged` 並回傳 `page: PortEnd`（不經 `arriving`）：即使目標 worker 已結束而丟棄該任務，`Drop for PortEnd` 亦會自動喚醒 `bridge` 清理 `bridged` 並送回 `ClosePort`。
   - 若 `SharedWorkerConnect` 到達 IO 側時 `worker_routes` 尚未註冊目標 `SharedWorkerToken`（剛送出 `CreateSharedWorker` 的啟動窗口），先在 IO 側完成 `accept(port_id) -> PortEnd`（守住與後續 `PortMessage` 的嚴格保序），再將 `PortEnd` 經 `TaskQueue::Browser` 排在 `CreateSharedWorker` 之後轉交目標 `WorkerScheduler`。
3. **快速 re-release 競態留意**：當某個跨行程 port 在 `PortReleaseDone` 完成前又立即收到 `ReleasePort`，現行 `crates/browser/src/port_router.rs:354` 會因 `found.held.is_some()` 回傳 `Action::Bad`，第 2 段實作連線與跨行程轉送測試時須一併核對防護。

### 4.3 無死鎖單向鎖序規範
所有 `StoragePartition` 跨分頁服務（`PortRouting`、`DomStorageContext`、`SharedWorkerService` 與未來的 `BroadcastChannelService`）必須嚴守以下單向鎖序，**嚴禁反向取得上層鎖**，且不可在任何鎖內等待 renderer 同步回應或 `join`：

```text
UI 執行緒獨佔狀態（RenderProcessHosts / WebContents / SharedWorkerService）
  └─▶ StoragePartition 共享服務鎖（若該服務跨執行緒存取）
        └─▶ PortRouting (Arc<Mutex<Routing>>)
              └─▶ RendererSender::send
                    ├─ Process 模式：ChannelLink::out() mutex（非阻塞入列）
                    └─ InProcess 模式：PortBridge::ports mutex ─▶ PortEnd::pipe mutex ─▶ Scheduler / to_browser
```

特別注意：`PortRouting::deliver_and_arrive(to, ports, deliver)` 在整個 `deliver()` 期間持有 `Routing` mutex，因此 `deliver` closure 內**僅可執行非阻塞的 `RendererSender::send`**。

---

## 5. 邊界 E：既有 WPT 清單盤點（2026-12-06）

目前 `tests/wpt/include.txt` 已納管、但於 `tests/wpt/metadata/` 中因缺 `SharedWorker` 而標註 `disabled`、`ERROR` 或 `FAIL` 的檔案合計 **213 份**（另有 18 份卡在 `BroadcastChannel`）：

| 目錄 | metadata 檔數 | 主要涵蓋內容 |
| --- | ---: | --- |
| `fetch/` | 112 | `.any.sharedworker.html`（`api/basic`、`cors`、`headers`、`redirect`、`request`、`http-cache` 等） |
| `workers/` | 64 | `SharedWorker-constructor`、`SharedWorker-simple`、`options-mismatch`、`partitioned`、`blobUrl`、`dataUrl`、`abrupt-completion`、`modules/shared-worker-*`、`interfaces/SharedWorkerGlobalScope/` 等 |
| `html/` | 31 | `cross-origin-embedder-policy/`（含 `credentialless/shared-worker`、`cross-origin-isolated-permission-worker`）、`safe-passing-of-structured-data/shared-array-buffers/`（`window-sharedworker-failure`、`nested-sharedworker-success`、`no-coop-coep`） |
| `FileAPI/`、`WebCryptoAPI/`、`hr-time/`、`performance-timeline/`、`user-timing/` | 6 | 各 API 的 `.any.sharedworker.html` variant |

*註：依 `docs/README.md` 規則，實際測試執行後的通過／失敗計數將於開始實作後記錄於 `progress.md`。*

---

## 參考資料

- WHATWG HTML Standard：Shared workers（`SharedWorker`、`SharedWorkerGlobalScope`、run a worker、agent clusters、COEP 與 cross-origin isolated capability）
- WHATWG Fetch Standard：`RequestDestination`（`sharedworker`）、`Sec-Fetch-Dest`、COEP／CORP
- W3C File API：Blob URL Store（依 environment / `StorageKey` 分區與 `revokeObjectURL`）
- Chromium：`content/browser/worker_host/shared_worker_service_impl.cc`、`shared_worker_host.cc`、`content/browser/site_instance_impl.cc`、`content/public/browser/render_process_host.h`（`IncrementWorkerRefCount`）、`third_party/blink/public/common/tokens/tokens.h`（`WorkerToken`）
- 相關既有 RFC：[RFC 0103](../0103-worker-global-scope/README.md)、[RFC 0107](../0107-storage-key-web-storage-cookies/README.md)、[RFC 0114](../0114-one-dom-task-order/README.md)、[RFC 0136](../0136-multi-local-root-foundation/README.md)、[RFC 0145](../0145-cross-origin-isolation/README.md)、[RFC 0147](../0147-cross-process-script/README.md)

# RFC 0165：通用 worker 底座與 SharedWorker

- 開始日期：2026-12-06
- 狀態：✅ 已完成：2026-12-07（第 1–3 段全數完成；Windows 11 x86_64 驗證結果見 `progress.md`）
- 進度：`progress.md`
- 細節：`details.md`

## 摘要

將 [RFC 0103](../0103-worker-global-scope/README.md) 建立的 dedicated worker 基礎設施泛化為可承載多種背景 worker（並為日後的 ServiceWorker 鋪路）的通用底座，並在其上實作 HTML 的 **`SharedWorker`**（含 classic 與 module script、跨分頁／跨行程共享、`StorageKey` 分區、`blob:`／`data:` URL、自身 COEP 與獨立 `AgentCluster`）。

設計上採用四項核心決定：
1. **獨立 worker 專用行程（1A-1）**：Browser 先抓取主腳本並算出其 `PolicyContainer`（COEP）與隔離狀態，再於同 `(StorageKey, isolation)` 共用的獨立 worker `RenderProcessHost`（啟動傳 `gpu: None`，不建 Compositor、不掛分頁 `BrowsingInstance`）執行，由 `RenderProcessHosts` 的 `worker_ref_count` 保活。
2. **Tagged 128-bit `WorkerToken`（2B）＋ per-worker 獨立 `LoaderParams`**：以 `Dedicated(DedicatedWorkerToken)`／`Shared(SharedWorkerToken)` 隔離 renderer 與 Browser 兩端命名空間，並讓每個 worker（含巢狀 dedicated worker）各自持有獨立的 `LoaderParams`（含 `StorageKey` 與 `PolicyContainer`），同步修正巢狀 dedicated worker 誤讀文件 COEP 的既有缺口。
3. **共用 `dom::WorkerGlobalScope` ＋ `WorkerKind`（3A／3.2-a）**：不拆出獨立 GC struct，於 `Exposed`／`GlobalKind`／`WorkerKind` 新增 `SharedWorker`（暫不放入無消費者的 `ServiceWorker` variant），避免半套未驗證的介面暴露表。
4. **單一 RFC 分三段落地（4A）**：第 1 段通用底座重構＋既有缺口修補（無分頁行程生命週期與安全修補、`WorkerToken` 與 per-worker loader、`BlobUrlRegistry` 改按 `StorageKey`/origin 分區並修跨 context `revokeObjectURL`、`PortBridge` 立即注入 codec）→ 第 2 段多 Global 泛化＋classic `SharedWorker` 端對端打通 → 第 3 段 module `SharedWorker`、自身 COEP／`crossOriginIsolated` 與既有 WPT 收尾。`BroadcastChannel` 另開獨立小 RFC。

## 動機

目前 machopo 只支援 dedicated worker（[RFC 0103](../0103-worker-global-scope/README.md)），並於 [RFC 0114](../0114-one-dom-task-order/README.md)、[RFC 0145](../0145-cross-origin-isolation/README.md)、[RFC 0147](../0147-cross-process-script/README.md) 陸續補上統一 scheduler、COEP／`SharedArrayBuffer` 與跨行程 `MessagePort`。2026-12-06 對程式碼的五個底座邊界盤點（見 `details.md`）發現，現行實作有四組只替 dedicated worker 寫死的架構假設，若不先打通，後續實作 `SharedWorker`、`ServiceWorker` 或 worker DevTools 都會反覆返工：

1. **`RenderProcessHosts` 與 Shell 假設每個 renderer 必有 `TabId`／`LocalRoot`**：
   - `crates/browser/src/site_instance.rs` 的 `Hosted::in_use()` 只看 `SiteInstance` 強引用，每次 `RenderProcessHosts::add()` 都會 `retain` 清除無 `SiteInstance` 條目；`release_local_root_swapping()` 在最後一個 `LocalRoot` 離開時直接移除行程並 `unload()`。
   - `crates/shell/src/browser_view.rs` 的 `bad_message_on` 與 `crates/shell/src/headless.rs` 以 `tabs` 迴圈處置壞訊息與崩潰：無 `TabId` 行程送出壞訊息時 `host.kill()` 不會被呼叫（安全缺口），崩潰時也不會呼叫 `host.ended()` 回收子行程，`RevokeBlobUrl` 亦會被跳過。
   - Graceful shutdown 只遍歷 `WebContents` 而非 `RenderProcessHosts`，且 `crates/shell/src/main.rs` 最後直接立即結束行程（不跑 `Drop`），無 `TabId` 行程收不到 `Shutdown` 且會在 `StoragePartition::close()` 寫盤期間持續存活。
2. **Worker ID、Loader 與 `BlobUrlRegistry` 綁死同行程 creator 文件**：
   - `worker_id` 是 renderer 端配發的裸 `u64`，無法安全容納 Browser 主動建立的 worker；`crates/browser/src/render_process_host.rs` 的 `IoThreadHost::workers` 沒有自己的 `LoaderParams`，只掛在 creator 文件的 `loader: u64` 下事後覆寫 `embedder_policy`，造成 SharedWorker 無 loader 可掛、巢狀 dedicated worker 也誤繼承最外層文件 COEP。
   - `crates/net/src/blob.rs` 的 `BlobUrlRegistry` 以 `renderer_id` 當作 `owner` 隔離，且 renderer 兩端（`crates/renderer/src/loader.rs`、`crates/renderer/src/worker_thread.rs`）各自只撤銷自己建立的 URL，導致跨行程 `new SharedWorker(blobUrl)` 與頁面↔worker 跨 context `revokeObjectURL()` 均無法運作。
3. **`PortBridge`／`PortRouter` 尚未支援無 `LocalRoot` 行程與非同步接管**：
   - `PortBridge::set_codec()` 只在 `RenderThread::ensure_engine()`（建立頁面 `V8Engine` 時）呼叫；沒有 `LocalRoot` 的純 worker 行程中 `codec` 永遠為 `None`，收到 `PortMessage` 會直接丟棄訊息並關閉附帶 port。
   - `crates/renderer/src/child_process.rs` 在 `scheduler.set_port_bridge()` 前就啟動了 `Chrome_ChildIOThread`，存在啟動窗口競態。
   - `crates/browser/src/port_router.rs` 目前只支援同步交棒（`ships` 後立刻 `deliver_and_arrive`），缺少非同步啟動期間清除 `carrier` 由 Browser 暫管的狀態轉換；`PortBridge::on_message(PortClosed)` 亦會在 `import()` 前誤刪 `arriving` 內的緩衝訊息。
4. **Worker 執行緒與 DOM／JS 綁定寫死 `DedicatedWorker`**：
   - `crates/renderer/src/worker_thread.rs` 假設每條 worker thread 必有同行程的 `Owner::{Main, Worker}`；`crates/dom_js/src/worker.rs` 的 `V8WorkerEngine::new()` 先寫死 `GlobalKind::DedicatedWorker`；`crates/dom_js/src/listeners.rs` 與 `crates/dom_api/src/worker.rs` 假設所有 `WorkerGlobal` 未捕獲例外皆向父層冒泡。
   - 目前已收錄進 `tests/wpt/include.txt` 的 WPT 清單中，有多達 213 份 metadata 檔案（涵蓋 `fetch/`、`workers/`、`html/` 等目錄）因缺少 `SharedWorker` 而停用或失敗。

**目標**：

1. 建立不依附 `TabId`／`LocalRoot`／`BrowsingInstance` 的 worker 行程生命週期、安全防護（`BadMessage` 必殺、`RendererGone` 回收）與兩階段優雅關閉底座，供 `SharedWorker` 與未來 `ServiceWorker` 共用。
2. 統一跨種類 worker 識別碼（Tagged 128-bit `WorkerToken`）、per-worker `LoaderParams`（含 `StorageKey` 與 `PolicyContainer`）與 `StorageKey`/origin 分區的 `BlobUrlRegistry`，並一併修補巢狀 dedicated worker COEP 與跨 context `revokeObjectURL()` 兩項既有缺口。
3. 泛化 `PortBridge`、`PortRouter`、`worker_thread.rs` 與 `dom`／`dom_api`／`dom_js` 的多 Global 支援，並完成 HTML `SharedWorker`（classic 與 module、`connect` 事件、`options` 不符回報、`blob:`／`data:` URL、`StorageKey` 分區、自身 COEP／`crossOriginIsolated`、獨立 `AgentCluster`），讓現有 WPT 的 `SharedWorker` 測項與 `.any.sharedworker.html` 變體轉綠。

**不在範圍內**：

- **`BroadcastChannel`**：不涉 worker 執行緒與行程生命週期，另開獨立小 RFC（掛於 `StoragePartition`）。
- **`ServiceWorker`、`Worklet`（`AudioWorklet`／CSS Paint Worklet）、`OffscreenCanvas`**。
- **實驗性 `SharedWorker` 選項**：`extendedLifetime` 與 `sameSiteCookies`（WPT 中對應測項暫維持預期狀態或停用）。
- **Worker 的 DevTools `Target` auto-attach 與 Network 面板整合**（另開獨立 RFC，可直接復用本 RFC 的 `WorkerToken` 與 Browser 端 host 模型）。
- **與分頁行程混住的 process reuse（選項 1B）**：列為「之後的可能」記憶體優化。
- **Wasm 文件的 `SharedWorker`**：worker 的腳本為 JS（同 RFC 0103）。

**要解決的 `docs/limitations.md` 限制**：

- 「事件」的 `dedicated worker` 一條：
  - 移除「頁面的 `URL.revokeObjectURL()` 撤銷不了 worker 建的網址，worker 也撤銷不了頁面建的」；
  - 移除「worker 裡建的 worker 的 owner 照建它的文件算（policy container 和 COEP 照那份文件的，不照建它的 worker 的）」；
  - 順手清理已過時的「worker 結束時（`close()`、`terminate()`）Browser 關掉它所有的載入，`keepalive` 的請求也一樣」（已於先前的 keepalive 實作修正，見 `details.md`）；
  - 將「沒有 shared worker、service worker」改為僅剩「沒有 service worker」，並依實測現況補充 `SharedWorker` 仍成立的限制（例如 `extendedLifetime`、`sameSiteCookies`、無 DevTools target）。

## 設計概要

對網頁作者而言，不同分頁、不同視窗或同源 iframe 只要在同一個 `StorageKey` 下，就可以透過 `SharedWorker` 與其 `MessagePort` 共用同一條背景執行緒與狀態，且任一分頁關閉不會中斷其他分頁的連線：

```js
// 分頁 A 與分頁 B（同 StorageKey）
const worker = new SharedWorker("shared.js", { name: "hub", type: "module" });
worker.port.onmessage = (e) => console.log(e.data);
worker.port.postMessage("hello");

// shared.js
const ports = [];
self.onconnect = (e) => {
  const port = e.ports[0];
  ports.push(port);
  port.onmessage = (msg) => {
    for (const p of ports) p.postMessage(msg.data);
  };
};
```

對維護 `browser`、`net`、`protocol`、`renderer`、`dom`、`dom_api`、`dom_js` 與 `shell` 的開發者而言：

- **無分頁行程與安全邊界**：`RenderProcessHosts` 可容納沒有 `LocalRoot` 的背景 worker 行程，由 `worker_ref_count` 決定存活；所有 `BadMessage`、`RendererGone`、`RevokeBlobUrl` 與 Graceful Shutdown 不再只經 `WebContents` 派發，純 worker 行程一律受同等級的監管與回收。
- **統一 `WorkerToken` 與獨立 `LoaderParams`**：Dedicated 與 Shared worker 共用同一個 `WorkerToken` enum、同一條免 main-thread 的 IO 路由與子資源管線、以及各自獨立的 `LoaderParams`（`StorageKey`＋`PolicyContainer`）；`BlobUrlRegistry` 以 `StorageKey`/origin 管制讀寫與撤銷、以 creator 生命週期管制自動回收。
- **統一的 `WorkerGlobalScope` 與 `PortRouter` 接管**：`dom::WorkerGlobalScope` 透過 `WorkerKind` 區分 Dedicated 與 Shared；`new SharedWorker()` 一律由 client 匯出 `MessagePort` 交給 Browser `PortRouter::claim`，待主腳本抓完且行程就緒後由 `PortRouter::deliver_and_arrive` 與 `PortBridge::accept` 保序轉交給目標 worker 執行緒觸發 `connect` 事件。

## 詳細設計

各邊界的現況行號稽核、陷阱清單與無死鎖鎖序規範詳見 `details.md`。以下按三個實作階段呈現設計骨幹；每一段開工前仍會就「待決定」中的細部項目逐項確認。

### 第 1 段：通用 Worker 底座與既有缺口修補（不暴露 `SharedWorker` API）

改動範圍：`crates/protocol`、`crates/net`、`crates/browser`、`crates/renderer`、`crates/shell`。本段不修改 `crates/dom_api/src/interfaces.rs` 與 `typed.rs`，頁面看不到新 Web API。

1. **無 `LocalRoot` 行程生命週期、安全防護與優雅關閉**（`crates/browser/src/site_instance.rs`、`render_process_host.rs`、`crates/shell/src/browser_view.rs`、`headless.rs`）：
   - `Hosted` 新增 `worker_ref_count: usize`（對應 Chromium `RenderProcessHost::IncrementWorkerRefCount` / `DecrementWorkerRefCount`）；`Hosted::in_use()` 改為「存在強引用 `SiteInstance` 或 `worker_ref_count > 0`」，`release_local_root_swapping()` 在 `local_roots` 清空但 `worker_ref_count > 0` 時保留行程不 `unload()`。
   - 新增無 `LocalRoot`／無 `BrowsingInstance` 的 worker 行程登錄與 refcount 增減介面，啟動 worker-only 行程時傳 `gpu: None` 與 `fonts: None`（現有 `Compositor`、`Viz FrameSink`、`StylePool`、`CanvasEncoder`、`ScriptEngine` 均為惰性，並將 `RenderThread` 的 `TextContext` 延後至首次 `CreateLocalRoot` 才建立，直接省去 4 MiB tile shm、`ContextLostForwarder` 與系統字型清單複製，且不誤觸 sandbox 內的 `FindHere` 掃描）。
   - `Route::Renderer(Vec<TabId>)` 與 `Route::Bad(Vec<TabId>, BadMessageReason)` 維持現有變體不擴充；`BrowserView` 與 `headless.rs` 處理 `BadMessage`、`RendererGone`、`RevokeBlobUrl` 時，改為**不論 `tabs` 是否為空皆一律先執行行程級動作**（`kill`、`ended`、`forget_blob_url`），再對 `tabs`（若有）與未來的 `SharedWorkerService` 通知，補齊純 worker 行程壞訊息不殺、崩潰不 reap 的安全缺口。
   - `RenderProcessHosts` 提供全表兩階段關閉（Phase 1 對表內全部存活行程平行送 `RendererMsg::Shutdown`，Phase 2 共用同一個 `deadline = asked + browser::shutdown::LIMIT` 等待剩餘行程結束或逾時回報 `shutdown::gave_up()`），接入 `BrowserView::shutdown()` 與 `headless.rs`，確保所有 worker 行程必於 `StoragePartition::close()` 前結束。

2. **Tagged 128-bit `WorkerToken` 與 Per-Worker 獨立 `LoaderParams`**（`crates/protocol/src/lib.rs`、`network.rs`、`renderer.rs`、`crates/net/src/sec_fetch.rs`、`crates/browser/src/render_process_host.rs`、`crates/renderer/src/task_queue.rs`、`worker_thread.rs`）：
   - 新增 `DedicatedWorkerToken([u8; 16])`、`SharedWorkerToken([u8; 16])` 與 `enum WorkerToken { Dedicated(DedicatedWorkerToken), Shared(SharedWorkerToken) }`（對應 Chromium `blink::WorkerToken`）。
   - `DedicatedWorkerCreated`／`DedicatedWorkerGone` 僅收 `DedicatedWorkerToken`（IO 側核對不可重複，重複為 `BadMessage`），型別層級徹底隔離 Browser 配發的 `SharedWorkerToken`；子資源訊息、redirect、`RegisterBlobUrl`、`worker_routes`、`IoThreadHost::workers` 與 `LoadKey::Resource` 統一以 `WorkerToken` 路由。
   - `IoThreadHost::workers` 為每個 worker 建立獨立 `LoaderParams`（含 `StorageKey`、`PolicyContainer`、`TrustedParams`），移除事後 `OnceLock<Coep>` 補丁；`DedicatedWorkerCreated` 帶上 `parent_worker: Option<WorkerToken>`，巢狀 dedicated worker 直接自父 worker 的 `LoaderParams` 繼承並驗 COEP。
   - `RequestDestination` 補上 `SharedWorker`（`Sec-Fetch-Dest: sharedworker`）。

3. **`BlobUrlRegistry` 按 `StorageKey`/origin 分區與跨 context `revokeObjectURL`**（`crates/net/src/blob.rs`、`crates/net/src/lib.rs`、`crates/protocol/src/renderer.rs`、`crates/browser/src/render_process_host.rs`、`crates/renderer/src/loader.rs`、`worker_thread.rs`）：
   - 將 `BlobUrlRegistry` 的授權隔離與生命週期回收解耦：自動回收記 `(owner_renderer, Option<WorkerToken>)`；授權對 tuple origin 使用 `StorageKey`（同 `StorageKey` 的頁面與 worker 跨行程皆可 `load` 與 `revoke`/`forget`），對 opaque origin 限同建立者環境（`(owner_renderer, owner_loader, Option<WorkerToken>)`，其中 `worker` 為根 `data:` worker token）；`load`／`is_revoked` 忽略 URL fragment，而 `revoke`/`forget` 依 W3C File API（`url-with-fetch` WPT）要求不含 `#fragment` 的完全比對。
   - `RendererHostMsg::RevokeBlobUrl` 帶上發起者的 `loader`／`worker` 供 Browser 驗證 `StorageKey`/origin 與 `ProcessLock`；移除 renderer 兩端 `BlobUrls` 與 `GlobalHost::blob_urls`「只撤銷自己所建 URL」的本地吞噬邏輯，使同 origin／`StorageKey` 的頁面與 worker（無論同行程或跨行程）皆可互相解析與撤銷 `blob:` URL。

4. **`PortBridge` 立即注入 `MessageCodec` 與 `PortClosed` 修正**（`crates/renderer/src/port_bridge.rs`、`child_process.rs`、`render_thread.rs`、`crates/renderer/src/render_thread/devtools.rs`）：
   - 透過 `ScriptEngineFactory` 直接提供無 isolate 相依的 `dom_js::serialize::Codec`，於建立 `PortBridge` 當下即呼叫 `set_codec()`；在 `run_child_process()` 啟動 `Chrome_ChildIOThread` 之前就把 `PortBridge` 掛到 `MainThreadScheduler`，消除純 worker 行程無 codec 與啟動競態。
   - 修正 `PortBridge::on_message(PortClosed)` 誤刪 `ports.arriving` 的問題（僅移除 `bridged`，讓尚在 `arriving` 內的 `PortEnd` 保留已到達的 `incoming` 訊息再看到對端關閉）。

### 第 2 段：多 Global 泛化與 Classic `SharedWorker` 端對端打通

改動範圍：`crates/dom`、`crates/dom_api_macros`、`crates/dom_api`、`crates/dom_js`、`crates/dom_wasm`（WIT 測試）、`crates/protocol`、`crates/browser`、`crates/renderer`、`crates/shell`。

1. **多 Global 與 DOM／JS 綁定**：
   - `crates/dom_api_macros/src/lib.rs`、`crates/dom_api/src/declare.rs`、`crates/dom_js/src/templates.rs` 新增 `SharedWorker`（暫不放無消費者的 `ServiceWorker`）；`Worker` 包含 `DedicatedWorker` 與 `SharedWorker`。
   - `crates/dom/src/worker_global.rs` 新增 `WorkerKind::{Dedicated, Shared}` 並掛進 `WorkerGlobalScope`；`crates/dom_api/src/typed.rs` 的 `interface_of` 依 `kind` 回傳 `DedicatedWorkerGlobalScope` 或 `SharedWorkerGlobalScope`。
   - `crates/dom_api/src/interfaces.rs` 新增 `SharedWorkerGlobalScope : WorkerGlobalScope`（`#[global]`、`#[exposed(SharedWorker)]`，具 `name`、`close()`、`onconnect`）與頁面端 `SharedWorker : EventTarget`（`[Exposed=Window]`，具建構子、`port`、`onerror`；DOM 層作為 `EventTargetImpl` 的一種）。
   - `V8WorkerEngine::new(settings, kind)` 於建置時接收 `WorkerKind`；`WorkerEngine` 新增 `dispatch_connect(&mut self, port: dom::PortEnd)`，以 `receive_message_ports` 建未啟用的 `MessagePort`、派發 trusted `MessageEvent("connect")`（顯式寫入 `data = ""`、`source = port`、`ports = [port]`）。
   - `crates/dom_js/src/listeners.rs` 與 `crates/dom_api/src/worker.rs` 將未捕獲例外往外層 `Worker` 冒泡的行為限縮至 `WorkerKind::Dedicated`。
   - SharedWorker 的 `WorkerGlobalParams.agent_cluster` 傳入一次 `dom::AgentCluster::unique()` 寫入 `ExecutionContext`，確保與所有 Window 及其他 SharedWorker 隔離、但與自身及 nested dedicated worker 共享。

2. **`PortRouter::claim()`、`PortBridge::accept()` 與 `SharedWorkerConnect` 保序接管**：
   - Client 呼叫 `new SharedWorker(url, options)` 時建立一對 `MessagePort`，由 `PortBridge::export` 送 `ExportPort`＋`ConnectSharedWorker { frame, url, name, kind, credentials, port_id }` 給 Browser。
   - Browser UI 端驗權後立刻呼叫新增的 `PortRouting::claim(client, &[port_id])` 清除 `carrier`（防惡意 client double-ship 或 `ClosePort` 誤關遠端 port）；啟動或比對失敗時呼叫 `ports.dropped(&[port_id])` 防洩漏並回覆 client 派發 `error` 事件。
   - 目標 worker 就緒（或命中既有實例）時，呼叫 `ports.deliver_and_arrive(target_renderer, &[port_id], || send(SharedWorkerConnect { worker, port: port_id }))`，保證 `SharedWorkerConnect` 嚴格排在所有緩衝 `PortMessage` 之前。
   - 目標 renderer 在 `RendererSender::send`（IO 側）攔截 `SharedWorkerConnect` 並呼叫新增的 `PortBridge::accept(port_id) -> PortEnd`（不經 `arriving` 直接接管 pipe），若 `worker_routes` 尚未註冊目標 token（與 `CreateSharedWorker` 的啟動窗口），改經 `TaskQueue::Browser` 保序轉交，其後全部 `PortMessage` 100% 繞過 `CrRendererMain`；並一併防護同行程或快速轉送 port 時的 `held` 競態。

3. **Browser 端 `SharedWorkerService`／`SharedWorkerHost` 與共用 `worker_thread.rs` 迴圈**：
   - 在 Browser UI 執行緒維護 `SharedWorkerService`（依 `StoragePartition` 隔離），依 HTML `#dom-sharedworker` 以 constructor `(StorageKey, url, name)` 去重（`data:` URL 亦比對建立者 `StorageKey`，使同 `StorageKey` 文件共用同一實例、跨源與 opaque 建立者不共用，同時 worker 自身 global origin 維持 opaque `"null"`；2026-12-07 依 WPT `workers/SharedWorker_dataUrl.html` 修正初版誤將 `data:` 全面排除去重的敘述）；若命中既有實例但 `type` 或 `credentials` 不符，不拋同步例外，釋放 port 並通知 client 派發 `error` 事件。
   - 新建實例時，**Browser 先透過 `NetworkService` 抓取主腳本**（帶 `RequestDestination::SharedWorker`、驗證 MIME 與 `PolicyContainer`），取得腳本回應與隔離狀態後，再依 `(StorageKey, isolation)` 查找或啟動 1A-1 獨立 worker `RenderProcessHost`（先 `set_site_info()` 再 `register_loader()`，傳 `gpu: None`、`worker_ref_count += 1`），送 `CreateSharedWorker` 啟動 worker 執行緒。
   - `crates/renderer/src/worker_thread.rs` 抽出共用執行緒迴圈（`WorkerScheduler`、`GlobalHost`、`Workers` 巢狀子 worker 管理），將 Dedicated 的 `Owner` 回報與 Shared 的 `WorkerTask::Connect(PortEnd)`／直接向 Browser 回報 `WorkerGone` 分離；主執行緒另持獨立於文件的 process-level `SharedWorkers` 表。
   - 生命週期收尾：`self.close()`、最後一個連入 client 斷線（或所有 `MessagePort` 關閉／所屬文件卸載）、worker 行程崩潰、或 Browser 關閉時，拆除 `SharedWorkerHost`、`worker_ref_count -= 1`（歸零且無 `LocalRoot` 時關閉該行程），並透過既有 `HeldLoad::client_gone()` 支援 `keepalive`。

### 第 3 段：Module `SharedWorker`、自身 COEP／`crossOriginIsolated` 與全量 WPT 收尾

1. **Module `SharedWorker`**：
   - `new SharedWorker(url, { type: "module", credentials })` 重用已解耦的 `crates/dom_js/src/modules.rs` 與 `crates/dom_api/src/module.rs`（`GraphFor::Worker`）；主腳本由 Browser 以 `RequestDestination::SharedWorker` 抓取，靜態 import 亦帶 `RequestDestination::SharedWorker`（outside settings），動態 `import()` 帶 `RequestDestination::Script`（inside settings）。
   - 依 HTML §10.2.5 "run a worker" 與 WPT `workers/modules/shared-worker-parse-error-failure.html`，主腳本或任一靜態 `import` 的網路／非 2xx／MIME／CORS／語法／specifier 解析失敗（`done.root.is_none() || done.parse_error.is_some()`）皆回報 `SharedWorkerScriptFailed`，對所有等待連線的 client `SharedWorker` 派發 plain trusted `Event("error")` 並釋放 port（修正初版草案誤將靜態 parse error 歸為僅觸發 global `onerror` 的敘述）；僅在整張靜態模組圖成功解析並開始求值後的執行期錯誤（top-level `throw`、rejected promise、動態 `import()` 失敗、`importScripts()` 丟 `TypeError`）留在 `SharedWorkerGlobalScope` 處理、不發 `SharedWorkerScriptFailed`。
   - `data:` module `SharedWorker` 的靜態 `import` 保留建立者的 `outside_origin` 作為 initiator（對齊 dedicated module worker）；靜態 `import` 帶 `RequestDestination::SharedWorker`（dedicated 帶 `RequestDestination::Worker`），動態 `import()` 帶 `RequestDestination::Script`。
2. **自身 COEP 與 `crossOriginIsolated`**：
   - 依 HTML `#check-a-global-object's-embedder-policy` 第 1 步（只檢查 `DedicatedWorkerGlobalScope`）與 WPT `credentialless/shared-worker.https.window.js`，client 與 `SharedWorker` 的 COEP 不互擋（`unsafe-none`、`require-corp`、`credentialless` 頁面與 `SharedWorker` 皆可互通，去重 key 維持 `(StoragePartitionId, StorageKey, url, name)`）。
   - Browser 依 SharedWorker 主腳本回應的 `PolicyContainer`（`blob:` 取 `createObjectURL()` 建立者快照，不隨 `owner set` 事後動態升級；`data:` 取連線文件之 COEP 且因 opaque 恆非 isolated）與 secure context 計算其 `cross_origin_isolated`（`!opaque && is_web_secure_context && embedder_policy.compatible_with_cross_origin_isolation()`，不繼承 client 文件的 COOP），連同該隔離維度決定 1A-1 行程的 `isolation` 鎖並傳入 `WorkerGlobalParams.cross_origin_isolated`。
   - SharedWorker 自身若為 `crossOriginIsolated == true`，其 realm 自動安裝 `SharedArrayBuffer` 並走 5 µs `TimeClamper`，可與自身建立的 nested dedicated worker 共用 `SharedArrayBuffer`，而與任何 Window 之間因獨立 `AgentCluster::unique()` 必觸發 `messageerror`。
3. **WPT、情境與文件收尾**：
   - 全面檢視並更新現有 213 份卡在缺 `SharedWorker` 的 WPT metadata（`workers/`、`fetch/`、`html/cross-origin-embedder-policy/`、`html/infrastructure/safe-passing-of-structured-data/shared-array-buffers/` 等），轉綠通過項目並為超出範圍者（如 `extendedLifetime`、XHR、Reporting）保留精確預期原因。
   - 於 `resources/demo.html` 與 `tests/scenarios/` 補充 SharedWorker 跨分頁／連線情境，更新 `docs/architecture.md`、`docs/limitations.md`、`docs/test-gaps.md` 與相關 crate README。

### 測試

- **單元與整合測試**（每個階段對應 crate，且同時覆蓋 multi-process 與 `--single-process` 雙模式）：
  - 第 1 段：`browser` 與 `shell` 測無 `LocalRoot` 行程在 `hosts.add()` 下不被誤清、送 `BadMessage` 必被 `kill()`、崩潰必 reap、`BrowserWindow::shutdown()` 在 `LIMIT` 內關閉並於 `StoragePartition::close()` 前結束；巢狀 dedicated worker 繼承父 worker COEP；跨 context 與跨行程 `blob:` URL 載入及 `revokeObjectURL()`；無 `LocalRoot` 行程的 `PortBridge` codec 可用性與 `PortClosed` 不丟緩衝訊息。
  - 第 2 段：`dom_api`（`table.rs`）、`dom_js`（`worker.rs`：驗證 `SharedWorkerGlobalScope` 暴露表與原型鏈、錯誤不冒泡、`connect` 的 `data === ""`）、`dom_wasm`（`wit.rs`）、`browser`（`PortRouter::claim` 防 double-ship 與 `ClosePort`、失敗時 `dropped` 不洩漏、`(StorageKey, url, name)` 去重與 `options` 不符）、`renderer` 與 `shell`（多頁共用同一 SharedWorker、creator 分頁關閉後存活、1A-1 同 `(StorageKey, isolation)` 共用一支 worker 行程與不同 partition 分開行程、`data:`/`blob:` URL、nested dedicated worker）。
  - 第 3 段：module `SharedWorker`、動態 `import()`、COEP 阻擋跨源子資源與自身 `crossOriginIsolated`（`SharedArrayBuffer` 與 nested worker 共享、與 Window 跨 agent cluster 收 `messageerror`）。
- **WPT**：跑相關目錄（`workers/`、`fetch/`、`html/cross-origin-embedder-policy/`、`html/infrastructure/safe-passing-of-structured-data/shared-array-buffers/`、`FileAPI/`、`WebCryptoAPI/`、`hr-time/`、`performance-timeline/`、`user-timing/`），完整套件由每日 CI 覆蓋。
- **情境測試與 Mutation test**：每段皆配獨立 mutation spec 驗證安全檢查、生命週期保活、路由與 COEP 邏輯；新增跨分頁 SharedWorker 情境測試。
- **只靠審查與鎖序驗證的部分**：`RenderProcessHosts` → `StoragePartition` 服務 → `PortRouting` → `RendererSender` → `PortBridge` 的單向鎖序（見 `details.md`），以及 worker isolate／heap／thread 的解構順序（沿用 `crates/bindings/soundness.md`）。

### 分階段

每段開始前只決定那一段「待決定」的細項；完成並通過工作區測試、mutation test 與 `scripts/sanity.py` 審核後，各段獨立 fast-forward merge 回 `main`：

1. **第 1 段**：通用 Worker 底座與既有缺口修補（無分頁行程生命週期／安全修補／Shutdown、`WorkerToken`＋per-worker `LoaderParams`＋修巢狀 COEP、`BlobUrlRegistry` `StorageKey`/origin 分區＋跨 context `revokeObjectURL`、`PortBridge` 立即設 codec 與 `PortClosed` 修正）。
2. **第 2 段**：多 Global 泛化與 Classic `SharedWorker`（`Exposed`/`GlobalKind`/`WorkerKind`、`SharedWorkerGlobalScope`／`SharedWorker`、`PortRouter::claim`/`PortBridge::accept`、`SharedWorkerService`/`Host`、`worker_thread.rs` 泛化與雙模式整合測試）。
3. **第 3 段**：Module `SharedWorker`、自身 COEP／`crossOriginIsolated`、既有 213 份 WPT metadata 收斂、情境測試與文件更新。

## 缺點

- **記憶體成本（1A-1）**：每個啟用 SharedWorker 的 `(StorageKey, isolation)` 會多出一支獨立 OS 行程（參考 RFC 0134 原型實測完整 renderer 約 23–26 MiB、冷啟動 ~5 ms；純 worker 行程不建 Compositor、不配 4 MiB GPU tile shm、不建 style／layout 資料結構會更輕，且同 `(StorageKey, isolation)` 多個 SharedWorker 共用一支只付一次底噪）。
- **通訊成本**：頁面與 SharedWorker 位於不同行程，所有 `MessagePort` 訊息皆經 Browser `PortRouter`（小訊息單程多數 µs；64 KiB 以上透過共用記憶體 lane 傳輸，Browser 不複製）。
- **重構面跨多個 crate**：第 1 段引入 `WorkerToken`、per-worker `LoaderParams` 與 `BlobUrlRegistry` 分區，會同步調整 `protocol`、`net`、`browser`、`renderer`、`shell` 的內部型別（但維持既有公開行為，且第 1 段不碰 `dom_api/src/interfaces.rs` 與 `typed.rs`）。
- **不涵蓋分頁複用與實驗特性**：在大量不同網站同時開啟 SharedWorker 時行程數較 1B 多；`extendedLifetime` 與 `sameSiteCookies` 需待後續 RFC。

## 理由和其他做法

完整逐項對照見 `details.md`：

- **行程配置為何選 1A-1、不選 1A-2 或 1B**：
  - 不選 **1B（優先複用既有分頁行程）**：就算複用分頁行程，最後一個分頁離開時仍退化成 0 `LocalRoot` 行程，所有無分頁底座一點都省不掉，卻立刻引入 per-BI `Origin-Agent-Cluster` 鎖定衝突、COOP top-level `isolation` vs SharedWorker 自身 COEP 不對齊、`ScriptEngineKind::Wasm` 互斥與分頁崩潰連坐；先以 1A-1 把無分頁模型做乾淨（且 100% 適用於未來 ServiceWorker），日後若需省記憶體再疊加 reuse 策略毫不返工。
  - 不選 **1A-2（每個 SharedWorker 一支行程）**：同一網站開啟多個不同名稱的 SharedWorker 時記憶體線性膨脹，1A-1 在相同 `(StorageKey, isolation)` 安全邊界內共用行程更平衡。
- **識別碼為何選 2B（Tagged 128-bit `WorkerToken`）、不選 2A（Tagged `u64`）**：2B 同時提供編譯期命名空間隔離與全 Browser 跨行程全域唯一性，對齊 Chromium `blink::WorkerToken` 與 machopo 既有 `LocalFrameToken`／`PortId`，日後接 DevTools worker target 或 ServiceWorker `Clients` API 無須第二套 ID。
- **DOM Global 為何選 3A＋3.2-a、不選 3B 或 3.2-b**：`DedicatedWorkerGlobalScope` 與 `SharedWorkerGlobalScope` 欄位完全重合，3A 省下逾 15 處 `TargetRef`／`ObjectRef` 與大量綁定重寫；3.2-a 避免在 `main` 上留下未經 WPT 驗證的半套 `ServiceWorker` 暴露標記。
- **範圍為何選 4A、不選 4B 或 4C**：`BlobUrlRegistry` 改造是跨行程 `blob:` SharedWorker 的硬前置，納入同 RFC 最合理；`BroadcastChannel` 軸線獨立，另開小 RFC 較清晰；採單一 RFC 分三段 merge（而非拆成兩份 RFC）讓底座有真實端對端消費者驗收。
- **不做會怎樣**：`new SharedWorker` 維持 `ReferenceError`，213 份已納管 WPT 無法執行，且無分頁 worker 行程與 Browser 主導 worker 啟動的缺口會一路阻塞日後的 `ServiceWorker` 與 worker DevTools。

## 先例

- **Chromium**（`content/browser/worker_host/shared_worker_service_impl.cc`、`shared_worker_host.cc`、`content/browser/site_instance_impl.cc`、`blink::WorkerToken`）：
  - **照做**：SharedWorker 跑在標準 `RenderProcessHost` 上（不另作獨立 worker binary），以獨立 `worker_ref_count`（`IncrementWorkerRefCount`／`DecrementWorkerRefCount`）保活，不掛在 creator 分頁的 `BrowsingInstance` 下；Browser UI 層 `SharedWorkerService` 掛在 `StoragePartition` 按 `(StorageKey, url, name)` 管理並先由 Browser 抓主腳本；每個 worker 各自擁有 `PolicyContainer`／`StorageKey` 與 subresource loader；`WorkerToken` 採 tagged 128-bit token；跨行程通訊走 Mojo `MessagePort`（machopo 對應 `PortRouter`＋共用記憶體 lane）。
  - **刻意優於／不同於 Chromium 處**：Chromium 因在抓主腳本前先建了 `SiteInstance`，在 SharedWorker 的 COEP／`crossOriginIsolated` 上有長期時序包袱；machopo 改採「Browser 先抓主腳本算出 COEP，再依 `(StorageKey, isolation)` 選／起行程」，一次鎖對 `ProcessLock` 隔離維度。另外 Chromium 會依 `ProcessReusePolicy` 在部分條件下複用分頁行程，machopo 先採純 1A-1 獨立 worker 行程，留待日後視需要疊加。
  - *註：本次起草時手邊無本地 Chromium 原始碼 checkout，上述對照依公開原始碼符號、架構文件與既知公開 issue 核對；各段實作若需逐行核對細節再補錄於 `details.md`。*

## 已決定的事項

2026-12-06：

1. **行程配置採 1A-1：獨立 worker 專用 `RenderProcessHost`，同 `(StorageKey, isolation)` 的 SharedWorker 共用一支，Browser 先抓主腳本算出 COEP 後再選／起行程，啟動傳 `gpu: None` 並由 `worker_ref_count` 保活**。不選 1B（優先複用分頁行程）：同樣得做全套 0-`LocalRoot` 底座，卻立即撞上 per-BI OAC、COOP top-level `isolation`、Wasm 行程互斥與分頁故障域耦合；不選 1A-2（每 worker 一行程）：同網站多 SharedWorker 記憶體膨脹。先抓腳本再配行程亦避開 Chromium 先建 `SiteInstance` 導致的 SharedWorker COEP 隔離時序問題；日後仍可疊加 1B 複用優化。
2. **跨種類 Worker 識別碼採 2B（Tagged 128-bit 隨機 `WorkerToken`：`Dedicated`／`Shared`），並為每個 worker 建立獨立 `LoaderParams`（含 `StorageKey`、`PolicyContainer` 與 `parent_worker`）**。不選 2A（Tagged `u64`）：無法全 Browser 跨行程唯一，日後接 DevTools target 與 ServiceWorker `Clients` 仍需另抽 128-bit token。per-worker `LoaderParams` 同時滿足 SharedWorker 無文件 loader 的需求與修補巢狀 dedicated worker 誤用文件 COEP 的既有債。
3. **DOM 層採 3A（共用 `dom::WorkerGlobalScope`＋`WorkerKind` enum），且採 3.2-a（本次 `Exposed`／`GlobalKind`／`WorkerKind` 只新增 `SharedWorker`，暫不預放無消費者的 `ServiceWorker` variant）**。不選 3B（拆獨立 GC struct）：兩者欄位 100% 重合，拆型別造成大面積無收益重寫；不選 3.2-b：避免在 `main` 留下未經 `service-workers/` WPT 驗證的半套暴露標記。頁面端 `SharedWorker` 照 `Worker` 作為 `EventTargetImpl` 的一種（`[Exposed=Window]`）。
4. **範圍與分階段採 4A：單一 RFC 分三段落地「通用 Worker 底座 ＋ `SharedWorker`」（含 `BlobUrlRegistry` 改為 `StorageKey`/origin 分區與修跨 context `revokeObjectURL`），`BroadcastChannel` 另開獨立小 RFC**。不選 4B（併入 `BroadcastChannel`）：避免單一 RFC 軸線過寬；不選 4C（拆兩份 RFC）：第一份底座完成時缺乏端對端消費者驗收。實驗性 `extendedLifetime`／`sameSiteCookies`、`ServiceWorker`、`Worklet`、`OffscreenCanvas` 與 Worker DevTools 均不在本 RFC 範圍內。
5. **第 1 段 1-a 採 1-a-1：純 worker 行程 `ChildInit.fonts` 傳 `None`，`RenderThread` 的 `TextContext` 延後至首次 `CreateLocalRoot` 才建立**。不選 1-a-2（沿用 `FontNames` 傳遞）：省去複製系統字型清單與建立 `TextContext` 的開銷，且避免在 sandbox 內誤觸 `FindHere` 掃描。
6. **第 1 段 1-b 採 1-b-1：`BlobUrlRegistry` 授權與回收解耦，回收記 `(owner_renderer, Option<WorkerToken>)`；授權對 tuple origin 用 `StorageKey`，對 opaque origin 限同建立者環境 `(owner_renderer, owner_loader, Option<WorkerToken>)`（`data:` worker 及其非 `data:` 子 worker 共享根 `data:` worker token）；`revoke`/`forget` 依 W3C File API 採完全比對（帶 `#fragment` 不撤銷，`load`/`is_revoked` 仍忽略 fragment）**。不選 1-b-2（只按 `url::Origin` 分區）：對齊 Chromium Storage Partitioning（opaque 帶獨立 nonce），避免破壞第三方儲存分區隔離。（2026-12-06 依 WPT `FileAPI/url/url-with-fetch.any.js` 修正初版草稿對 `revokeObjectURL` 去除 fragment 的誤記。）
7. **第 1 段 1-c 採 1-c-1：保留現有 `Route::Renderer(Vec<TabId>)`／`Route::Bad(Vec<TabId>, _)` 變體，在 `BrowserView` 與 `headless.rs` 一律先執行行程級動作（`kill`、`ended`、`forget_blob_url`），再對 `tabs`（若有）與 worker 服務通知**。不選 1-c-2（新增 `Route::WorkerOnly`）：避免 0 tab 與多 tab 形成兩條平行分支而日後漂移。
8. **第 2 段 2-a 採 2-a-1：`SharedWorkerService` 作為 UI thread 獨佔、無鎖 struct 內嵌於 `RenderProcessHosts` 內，並為 `StoragePartition` 配發遞增的 `StoragePartitionId(u64)` 作為分區 key**。不選 2-a-1b（embedder 並列手動同步）：避免各 embedder 與測試 harness 漏接行程崩潰／關閉清理；不選 2-a-2（`Arc<Mutex<SharedWorkerService>>` 掛 `StoragePartition`）：保留 Chromium「UI thread 獨佔無鎖＋行程結束必同步清理」的實質架構與單向鎖序。
9. **第 2 段 2-b-1 採 2-b-1-a：以 Document（`(RendererId, loader, client_id)`）作為 client owner（對齊 HTML owner set 與 Chromium `SharedWorkerClientHolder`），`port.close()` 不移 owner；文件卸載／frame detach／關頁／崩潰時移除並對 pending port 呼叫 `ports.dropped()`，最後一個 client 離開時立即終止**。不選 2-b-1-b（短暫延遲）與 2-b-1-c（`port.close()` 終止）：兩者皆違背無 `extendedLifetime` 之 HTML 規範與 Chrome 預設行為。
10. **第 2 段 2-b-2 採 2-b-2-a：`PortRouter` 以 `pending_releases: VecDeque<RendererId>`（附上限）排隊重疊的 `ReleasePort` 交棒**。`release()` 僅驗 `found.home == Some(renderer)`，前一手 `PortReleaseDone` 補回前段訊息後再依序推進下一手的 `Action::Released`，全部排空後才 `flush` 與建 lane；同時支援 `A → B → C` 與 `A → B → A` 迴力鏢連轉不誤殺。不選 2-b-2-b（拒絕迴力鏢）與 2-b-2-c（暫緩）。
11. **第 2 段 2-c 採 2-c-1：`WorkerEngine::run_classic_script` 改回傳具名 `ScriptRunOutcome::{Ran, ParseError}`，Browser 將 `pending_ports` 留於 `PortRouter::claim` 暫管，待 worker 回報 `SharedWorkerStarted` 再 `deliver_and_arrive` 送出 `SharedWorkerConnect`**。網路／非 2xx／MIME／COEP 錯誤於 Browser 攔下、頂層語法錯誤（含 classic 內靜態 `import`）回報 `SharedWorkerScriptFailed`，兩者皆對所有等待 client 派發 plain `Event("error")`（非 `ErrorEvent`）並 `ports.dropped()`；執行期例外（含 `eval()`／`JSON.parse()` 的 `SyntaxError`）僅於 `SharedWorkerGlobalScope` 觸發 `onerror` 與 console、不冒泡且 worker 繼續服務。不選 2-c-1b（不等 `Started` 先送 port）與 2-c-2（語法錯誤吞在 global）。

2026-12-07：

12. **第 3 段 3-a 採 3-a-1：Browser 抓 module `SharedWorker` 主腳本（依 `options.credentials`、嚴格 JS MIME、`RequestDestination::SharedWorker`），worker 執行緒沿用 `run_module_graph`／`module_fetched` 抓靜態子模組；`module_graph_done()` 回 `Some(false)`（`root.is_none() || parse_error.is_some()`）回報 `SharedWorkerScriptFailed`（所有 pending client 收 plain `Event("error")` 並 `ports.dropped()`），回 `Some(true)` 時若同步 `self.close()` 回報 `SharedWorkerGone`、否則回報 `SharedWorkerStarted` 放行 `connect`**。同步更正 RFC 第 143 行原將靜態 parse error 誤歸為 global `onerror` 的敘述（依 HTML §10.2.5 與 WPT `workers/modules/shared-worker-parse-error-failure.html`），並補齊 `start_module_fetch` 依 `outside` 與 `WorkerKind` 設定 `RequestDestination::{SharedWorker, Worker, Script}` 及 `data:` module `SharedWorker` 的 `outside_origin`。不選 3-a-2（`parse_error` 吞在 global：違反規範與 WPT）與 3-a-3（Browser 解析整張模組圖：違反 `browser` 不連 V8 邊界，Chromium 亦只在 Browser 抓 root）。
13. **第 3 段 3-b 採 3-b-1：移除第 2 段暫行的 client COEP 阻擋（對齊 HTML `#check-a-global-object's-embedder-policy` 第 1 步與 Chromium `SharedWorkerHost`），`SharedWorker` 的 `crossOriginIsolated` 改為 `!opaque && is_web_secure_context && embedder_policy.compatible_with_cross_origin_isolation()`（不繼承 client Window 的 COOP）並據此鎖定 1A-1 行程 `isolation`；`blob:`／`data:` COEP 維持建立時靜態拍板，不做 `owner set` 事後動態升級**。去重 key 維持 `(StoragePartitionId, StorageKey, url, name)`（且依 HTML `#dom-sharedworker` 與 WPT `workers/SharedWorker_dataUrl.html` 連同 `data:` URL 亦按建立者 `StorageKey` 去重，同時 worker 自身 global origin 維持 opaque `"null"`）；`blob:` 同時繼承 `blob_maker` 的 `PolicyContainer`（`embedder_policy` 與 `is_web_secure_context`）。不選 3-b-2（保留 client COEP 阻擋：違反 HTML 與 WPT `credentialless/shared-worker.https.window.js`）與 3-b-3（`owner set` 動態升級 `blob:` COEP：違背現行快照模型且與既有 1A-1 `ProcessLock` 衝突，Chrome 亦不實作）。
14. **第 3 段 3-c 採 3-c-1：全數收斂 8 個目錄的 216 份 `SharedWorker` 相關 WPT metadata（`fetch/` 111、`workers/` 67、`html/` 32、`FileAPI/` 2、`WebCryptoAPI/` 1、`hr-time/` 1、`performance-timeline/` 1、`user-timing/` 1），補上 `resources/demo.html` 示範與 `tests/scenarios/` 跨分頁情境及文件收尾；既有的跨行程 `TransferableMessage` resizable `ArrayBuffer`（遺失 `maxByteLength`）不綁入本 RFC，另案處理**。不選 3-c-2（順手改 `TransferableMessage`／可能牽動 `rusty_v8` fork，軸線外溢）與 3-c-3（延後 `fetch/` 111 份，留下過時停用標記）。

## 待決定

目前無待決定項目（第 1–3 段細部決定皆已確認）。

## 之後的可能

- **`BroadcastChannel`**：複用本 RFC 在 `StoragePartition` 建立的 `StorageKey` 分區、`ProcessLock` 驗證與 IO 直通廣播範式，另開獨立小 RFC（可解鎖現有 18 份 WPT metadata 與 `webmessaging/broadcastchannel/`）。
- **`ServiceWorker` 路線圖**：直接踩在本 RFC 的無分頁 `RenderProcessHost`、`worker_ref_count`、`WorkerToken`、per-worker `LoaderParams` 與多 Global 底座上，專注處理持久化註冊、Fetch／Navigation 攔截、`CacheStorage`、`Clients` API 與 `ReadableStream`。
- **Worker DevTools（`Target` auto-attach 與 `Network` 面板）**：直接以 `WorkerToken` 作為 target id，掛接 Dedicated 與 SharedWorker 的 V8 inspector 與網路事件。
- **SharedWorker 進階選項與記憶體優化**：視需要補上 `extendedLifetime`、`sameSiteCookies`，以及在安全條件全數吻合時複用分頁行程（1B）。
- **`OffscreenCanvas` 與 `Worklet`（`AudioWorklet` 等）**。

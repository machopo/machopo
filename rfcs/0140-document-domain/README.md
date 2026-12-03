# RFC 0140：`Origin-Agent-Cluster` 和 `document.domain`

- 開始日期：2026-11-30
- 狀態：✅ 已完成：2026-12-02（驗收結果見 `progress.md`）
- 細節：`details.md`

[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖的 **`G`**。大方向在 [RFC 0122](../0122-site-isolation/README.md) 的已決定的事項第 3 條定過：照 Chrome 現在的做法（D2），排在 process 照 site 分之後。2026-12-02 於 M4（OOPIF、COOP、COEP／`SharedArrayBuffer`、`window.open`）皆合入 `main` 後更新本 RFC，將原預留於 `SiteInfo::for_origin` 的顯式 `?1` 獨立行程、cross-origin isolated 整合、`dom::AgentCluster` 升級與 `WebAssembly.Module` structured clone 一併定案。

## 摘要

照 Chrome 桌面版：Browser 讀文件最後一個回應的 `Origin-Agent-Cluster`（structured header boolean，用 `net` 既有的 `sfv` crate 解析），在同一個 `BrowsingInstance` 內替每個 tuple origin 決定三態：`OriginKeyedProcess`（secure context 顯式 `?1`）、`OriginKeyedLogical`（secure context 無 header 預設，或 cross-origin isolated 未送 `?1`）、`SiteKeyed`（secure context 顯式 `?0`，或非 potentially trustworthy 的 `http:`）；opaque origin 不進表，一律邏輯上照 origin。同一個 `BrowsingInstance` 裡一個 origin 第一次定下來的之後照舊（HTML 的 historical agent cluster key map），且跨同組 `window.open` 分頁共用；COOP 或網址列跨站導覽換新 `BrowsingInstance` 時表重新起算。顯式 `?1`（`OriginKeyedProcess`）直接啟用已預留的 `SiteInfo::for_origin` 獨立 origin process（走既有 OOPIF 管線），無 header 預設維持 site-keyed process（對齊 Chrome `IsProcessIsolationForOriginAgentClusterEnabled` = true、`kOriginKeyedProcessesByDefault` = false）。結果由 `CommitNavigation` 帶給 renderer。

renderer 新增 `window.originAgentCluster` 和 `document.domain` 的 getter 與 setter，並升級 `dom::AgentCluster` 區分 origin-keyed、site-keyed 與 opaque。setter 照 Blink 的順序檢查，在 cross-origin isolated 或 origin-keyed agent cluster 裡寫對應的 console 警告、沒有效果；在 site-keyed 裡改 origin 的 domain，透過擴充後的 `Microtasks::DOMAINS` 在呼叫返回 V8 前同步將共享同一 `origin_document` 的活躍 realm 改用 V8 default security token。跨 window 檢查改為 HTML 的「same origin-domain」：`CrossOrigin::may_access` 透過 `v8::Context` slot 存純 `NodeId` 反查兩邊文件，和 `dom_api::same_origin_domain` 共用同一份定義。同時在 `dom_js` 的序列化補上 `WebAssembly.Module` structured clone（鎖在 `AgentCluster` 內），以完整驗證 `origin-keyed-agent-clusters/` WPT。

分兩段做：第 1 段做 header、Browser `BrowsingInstance` OAC 表、顯式 `?1` 獨立行程、`CommitNavigation`、`dom::AgentCluster` 與唯讀屬性；第 2 段做 `document.domain` setter、token 同步、`same_origin_domain` 全庫檢查、`WebAssembly.Module` 序列化與 WPT 驗收。

## 動機

現況（2026-12-02，`main` `8a48d44c`；完整盤點見 `details.md` 的「現況」）：

1. **沒有 `document.domain`**：讀它是 `undefined`，設定它只是在文件上多一個屬性。靠它讓同網站子網域互相存取的舊網站不能用（這些網站在 Chrome 送 `Origin-Agent-Cluster: ?0`）；而 cross-origin isolated 文件裡設 `document.domain` 也無法像規範一樣無條件忽略並寫出正確警告。已經納管的 WPT 裡有 17 份 `.ini` 檔因此失敗（含 `cross-origin-objects/`、`the-windowproxy-exotic-object/`、`history/the-location-interface/`、`navigating-across-documents/`、`windows/nested-browsing-contexts/`、`sandboxing/`、`FileAPI/url/` 與 `shared-array-buffers/window-domain-failure.https.sub.html`）。
2. **不讀 `Origin-Agent-Cluster`，也沒有 `window.originAgentCluster`**：`crates/browser/src/site_info.rs` 已預留 `SiteInfo::Web { site, origin, isolation }`、`SiteInfo::for_origin` 與 `allows_origin`，但尚未接上 OAC header。
3. **跨 window 的檢查仍只比 same origin**：V8 的 `CrossOrigin::may_access` 只比 security token，`dom_api::same_origin` 與 `dom_js` 的 `inherits_origin` 也都沒有處理 origin 的 domain。
4. **`dom::AgentCluster` 與 `WebAssembly.Module` 序列化尚未區分 site-keyed**：`dom::AgentCluster` 目前假設所有 window 皆為 `(group, origin)`（且對 opaque origin 每次建立新 nonce），`serialize.rs` 對 `WebAssembly.Module` 無條件同步拋 `DataCloneError`，導致 `origin-keyed-agent-clusters/` WPT 無法驗證跨／同 agent cluster 的 Wasm module 傳遞。

**目標**

1. Browser 讀文件最後一個回應的 `Origin-Agent-Cluster`（redirect 的不算，以 `sfv` 照 structured header Item boolean 解析；非 boolean 或重複標頭視為 `Absent`）。在決定目標 `BrowsingInstance` 之後，依下列順序決定文件的 `OriginAgentClusterState`：
   - opaque origin（含 `sandbox` 沒有 `allow-same-origin`、`data:`、錯誤頁等）：不進表，一律邏輯上 origin-keyed（`origin_agent_cluster = true`，`SiteInfo.origin = None`）。
   - cross-origin isolated 文件：一律照 origin（若未在表內鎖死且顯式送 `?1` 則 `OriginKeyedProcess`，否則 `OriginKeyedLogical`；優先於 `?0`）。
   - 非 potentially trustworthy 的 origin（例如對非 loopback 主機的 `http:`，沿用 `net::is_potentially_trustworthy`）：一律 `SiteKeyed`，不看 header。
   - 同一個 `BrowsingInstance` 裡這個 origin 已經有紀錄：沿用紀錄（HTML 的 historical agent cluster key map）。
   - 否則依本次 header：`?1` → `OriginKeyedProcess`、`?0` → `SiteKeyed`、`Absent` → `OriginKeyedLogical`（Chrome 的 `OriginAgentClusterDefaultEnabled`），並記進該 `BrowsingInstance` 的表。
   - 顯式 `?1`（`OriginKeyedProcess`）啟用 `SiteInfo::for_origin(origin).isolated(isolation)`，主 frame 與子 frame 皆走既有跨行程／OOPIF 管線；繼承 tuple origin 的 `about:blank` 與 `blob:https://…` 查同 `BrowsingInstance` 的表以對齊行程；結果的 `origin_agent_cluster: bool` 由 `CommitNavigation` 帶給 renderer。
2. `window.originAgentCluster`（只定義在 `Window`，不在 `WorkerGlobalScope`）。
3. `document.domain`：
   - getter：origin 的 effective domain；opaque origin 回空字串。
   - setter：照 Blink 的 `Document::setDomain` 順序檢查，不通過丟 `SecurityError`（含 `SandboxFlags::DOCUMENT_DOMAIN` 與含 private registries 的 PSL 檢查）；cross-origin isolated 與一般 origin-keyed 各自寫對應的 Blink console 警告原文、沒有效果；成功時改 `origin_document` 上的 domain，共用同一 `origin_document` 的文件一起變，並同步切換共享該 `origin_document` 的活躍 realm 為 V8 default security token。
4. **所有規範／Blink 採「same origin-domain」的檢查改為 `same_origin_domain`**：`CrossOrigin::may_access`（`Window`、`Location`）、`contentDocument`、`frameElement`、`javascript:` 導覽、跨源 fragment 補發 `load`、`isInputPending`、`IntersectionObserver` `rootBounds` 與初始 `about:blank` 沿用 window 的 `inherits_origin`（完整核對表見 `details.md` 的「要改的檢查」）。規範寫「same origin」的維持不變：`postMessage` 的 `targetOrigin`、user activation 往下傳、autofocus、cookie、storage、CORS、`Sec-Fetch-Site`。
5. **`dom::AgentCluster` 與 `WebAssembly.Module` structured clone**：升級 `dom::AgentCluster` 為 `OriginKeyed(Origin)`／`SiteKeyed(Site)`／`Opaque(NodeId)`；於 `dom_js` 的 `serialize.rs` 支援 `postMessage`／`MessagePort`／`structuredClone` 序列化 `WebAssembly.Module`（複用 `rusty_v8` 既有的 `CompiledWasmModule`，鎖在 `AgentCluster` 內；storage 如 `history.pushState` 維持丟 `DataCloneError`）。
6. **WPT**：
   - 納管 `html/browsers/origin/relaxing-the-same-origin-restriction/`（5 份）和 `html/browsers/origin/origin-keyed-agent-clusters/`（66 份，含 `popups/`）。
   - 更新現有 17 份受 `document.domain`／OAC 影響的 `.ini` 預期（包含 `shared-array-buffers/window-domain-failure.https.sub.html`）。

**不在範圍內**

- **無 header 預設拆 origin process**：Chrome 的 `kOriginKeyedProcessesByDefault` 目前預設關閉，避免一般網站暴增 process；本 RFC 僅對顯式 `?1` 啟用獨立 origin process。
- **worker 的獨立 OAC API**：規範讓 dedicated worker 歸屬 owner 的 agent cluster，沒有 `WorkerGlobalScope.originAgentCluster`；但因 `Cx::context_agent_cluster` 升級後 worker 會自動繼承正確的 site/origin-keyed `AgentCluster`。
- **跨 process 的 `document.domain`**：不需要。只有 site-keyed（`?0` 或非 secure `http:`）能設 `document.domain`，而同站且未送 `?1` 的文件一定在同一個 process；跨站或顯式 `?1` 文件在獨立 process 且走 `RemoteWindow`／`RemoteLocation`，本來就不可同步存取。
- **`dom_wasm` WIT 擴充**：WIT 已凍結，不新增 `originAgentCluster` 或 `document.domain` 到 WIT。

要解決的 `docs/limitations.md` 的限制：

- 「iframe」的 `sandbox` 那一條，把 `document.domain` 從「machopo 還沒有那些功能」的清單裡拿掉。
- 「連結導航和 hit testing」的 `Cross-Origin-Embedder-Policy` 那一條，刪掉「isolated 的群組裡 `document.domain` 照樣改 origin」的限制。
- 「連結導航和 hit testing」的 `history` 那一條維持註記 `WebAssembly.Module` 在 `history.pushState` 為 `DataCloneError`（不變）。

## 設計概要

網頁作者看到的和 Chrome 桌面版一致。回應沒有 `Origin-Agent-Cluster` 時（secure context 預設）：

```js
// https://a.example.com/（維持 site-keyed process，不拆新行程）
self.originAgentCluster          // true
document.domain                  // "a.example.com"
document.domain = "example.com"  // 沒有效果，console：document.domain mutation is ignored
                                 // because the surrounding agent cluster is origin-keyed.
document.domain = "other.test"   // SecurityError：不是自己的 domain 的後綴
```

回應有 `Origin-Agent-Cluster: ?1` 時（secure context 顯式 opt-in）：

```js
// https://a.example.com/ 嵌 https://sub.a.example.com/（送 ?1）
// sub.a.example.com 進入專屬 origin-keyed renderer process（OOPIF）
self.originAgentCluster          // true
```

回應有 `Origin-Agent-Cluster: ?0` 時（secure context 退出）：

```js
// https://a.example.com/，iframe 是 https://b.example.com/（兩邊都送 ?0）
self.originAgentCluster          // false
document.domain = "example.com"
// iframe 裡也設了 document.domain = "example.com" 之後：
frames[0].document.body          // 碰得到（原本是 SecurityError）
frames[0].postMessage(wasmMod, "*") // 同 site-keyed agent cluster，收到 message
```

同一個 `BrowsingInstance` 裡（含 `window.open` 開出的關聯分頁），一個 origin 第一次載入時定了三態中的哪一種，之後同 origin 的文件都照舊，不管它後來的 header：

- 先開送 `?0` 的 `https://a.example.com/`，之後沒有 header 或送 `?1` 的 `https://a.example.com/` 維持 `SiteKeyed`（`originAgentCluster` 是 `false`、不拆 process）。
- 先開沒有 header 的 `https://a.example.com/`，之後送 `?0` 或 `?1` 的 `https://a.example.com/` 維持 `OriginKeyedLogical`（`originAgentCluster` 是 `true`、不中途拆 process）。
- 先開送 `?1` 的 `https://a.example.com/`，之後沒有 header 或送 `?0` 的 `https://a.example.com/` 維持 `OriginKeyedProcess`（留在該 origin-keyed process、`originAgentCluster` 是 `true`）。
- COOP 換組或網址列跨站導覽建立新的 `BrowsingInstance` 時，新組從空表重新決定。

## 詳細設計

### Browser：讀 header、決定三態與啟用 `SiteInfo::for_origin`

- **`net` 解析 `Origin-Agent-Cluster`**（在 `crates/net/src/` 新增 `origin_agent_cluster` 模組）：沿用 `cross_origin_opener_policy.rs`／`cross_origin_embedder_policy.rs` 的 `sfv` 寫法，解析為 `OriginAgentClusterValue::{Absent, True, False}`（Chromium 的 `OriginAgentClusterValue`）。多個同名標頭以 `", "` 串接讓 `sfv::Item` 解析失敗退回 `Absent`；只認 bare item 為 boolean，忽略參數。
- **一個 `BrowsingInstance` 一張表，掛在 `RenderProcessHosts`**（已決定的事項第 4、6 條）：
  - `crates/browser/src/site_instance.rs` 的 `RenderProcessHosts` 維護 `origin_agent_clusters: HashMap<BrowsingInstanceId, HashMap<url::Origin, OriginAgentClusterState>>`，其中 `OriginAgentClusterState` 為 `OriginKeyedProcess | OriginKeyedLogical | SiteKeyed`。跨同組 `window.open` 分頁共享同一張表，無 `Rc<RefCell>`。
  - 回收：在 `RenderProcessHosts` 回收失效 `SiteInstance`／移除空 host 時，收集存活 `SiteInstance` 的 `BrowsingInstanceId` 並 `retain` 清除已消失的 BI（新 BI 會在 `add` 建立 `SiteInstance` 之後才參與清理，不會被誤刪）。
- **主 frame commit 時序**（`crates/browser/src/web_contents.rs`）：
  1. `commit_response` 讀最後一個回應的 `Origin-Agent-Cluster` header（`redirect` 的不算；`data:`／錯誤頁／`about:` 皆為 `Absent`），帶進 `CommitParams`。
  2. `prepare_main_frame_commit` 先以基礎 site-keyed `SiteInfo`（帶 `isolation`）呼叫 `browsing_instance_swap` 決定是否換新 `BrowsingInstanceId`（同站 `?1` 不觸發網址列跨站換 BI，對齊 Chrome `IsSameSite`）。
  3. 以目標 `browsing_instance`、最終 `origin`、`is_potentially_trustworthy`、`cross_origin_isolated` 與 header 呼叫 `hosts.resolve_origin_agent_cluster(...)` 取得 `OriginAgentClusterState`（若為 `about:blank` 帶 tuple origin 或 `blob:https://…`，則以唯讀查表或回退預設，不覆寫既有紀錄）。
  4. 若結果為 `OriginKeyedProcess`，將 `SiteInfo` 收窄為 `SiteInfo::for_origin(origin.origin.clone()).isolated(isolation)`（拿掉 `site_info.rs` 的 `dead_code` 標記）；其餘維持 site-keyed `SiteInfo`。再照既有流程跑 `hosts.instance_for`、`admits` 與 `swap_renderer`。
  5. `kept_site` 在 Reload／History traversal 時已保存含 `origin` 的 `SiteInfo`，並與 `BrowsingInstance` OAC 表保持一致。
- **子 frame commit 與 `window.open`**（`crates/browser/src/web_contents.rs`）：
  - `prepare_subframe_commit` 對 `http:`/`https:`/`blob:https://…` 與帶 tuple origin 的 `about:blank` 同樣在 `self.browsing_instance()` 查詢／記錄 OAC 狀態；若為 `OriginKeyedProcess` 則設 `SiteInfo::for_origin(origin).isolated(isolation)`，自然觸發既有跨行程 OOPIF（`CreateLocalRoot` + `RemoteFrame`）或留在既有同 origin 行程。
  - `about:srcdoc`、`data:`、`blob:null/…` 維持 `SiteInfo = None` 留在父行程；初始子 frame `about:blank` 與 `window.open` 初始 `about:blank` 繼承父／opener 的行程與 origin-keyed 狀態。
- **不信任 renderer，但不需要額外 Browser 檢查**：同站 site-keyed 行程本來就能互訪同站資料；顯式 `?1` 則由既有的 `site_info::allows_origin`（檢查 `locked_origin == origin`）在 `register_loader`、cookie、storage 與 popup 開窗時強制把關。

### Protocol

`crates/protocol/src/renderer.rs` 的 `RendererMsg::CommitNavigation` 加 `origin_agent_cluster: bool`（與 `cross_origin_isolated: bool` 並列），傳入 `renderer` 的 `NavigationCommit`、`ChildCommit` 與 `ScriptEngine::create_sandboxed_window`。

### Renderer：DOM、`dom_api` 與 `AgentCluster`

- **`crates/dom` 依賴 `site`**（無循環依賴，`site` 只依賴 `psl` 與 `url`）：
  - `DocumentData` 新增兩個欄位：
    - `origin_agent_cluster: Cell<bool>`：commit 時給的值；不經 Browser 的繼承 origin 文件（初始 `about:blank`、`srcdoc`、`javascript:`）透過 `origin_document` 繼承，與 `window.open` 初始 `about:blank` 一致。實作時發現 `<iframe src="javascript:...">` 的 `run_child_commit` 可能在 `ensure_child_document` 建立 renderer 側 `self.doc(frame)` 之前觸發，因此透過 `child_origin_agent_cluster(&owner)` 直接查詢 `cx.content_document(owner)` 確保初始 `about:blank` 轉 `javascript:` 不退回預設值。
    - `domain: LocalExternal<RefCell<Option<String>>>`：記在 `origin_document` 上，共用同一個 `origin_document` 的文件（如 `about:blank`、`srcdoc`）讀寫同步生效。初始子 frame（`create_child`、`swap_remote_to_local`）及 `about:`／`javascript:` 導覽在非 opaque 時皆寫入 `origin_source` 指向父文件，確保 `iframe.remove()` 清除 `frame_owner` 後仍保留真實 origin 與共用 `origin_document`。
  - `dom::AgentCluster`（`crates/dom/src/agent_cluster.rs`）升級為 `{ group: u64, key: AgentClusterKey }`（已決定的事項第 5 條）：
    - `AgentClusterKey::Opaque(NodeId)`：opaque origin，以 `origin_document` 的 `NodeId` 區分（同文件／共享 `origin_document` 的 `about:blank`／dedicated worker 相等，跨 opaque 文件不相等；跨行程 `locked_to_agent_cluster` 仍給永不相等的獨立鍵）。
    - `AgentClusterKey::Origin(url::Origin)`：tuple origin 且 `origin_agent_cluster == true`（含 COI、預設、`?1`）。
    - `AgentClusterKey::Site(site::Site)`：tuple origin 且 `origin_agent_cluster == false`（`?0` 或非 secure `http:`）。
  - `dom::Microtasks`（`crates/dom/src/lib.rs`）由 `u8` 擴充為 `u16`，新增 `DOMAINS: u16 = 1 << 8`（已決定的事項第 7 條）；`Changes` 新增 `domain_changes: RefCell<Vec<NodeId>>` 與 `take_domain_changes()`。
- **`dom_api` 新增 `same_origin_domain(cx, a, b)`**：
  - 取兩邊的 `origin_document`：若為同一份文件直接為真。
  - 任一邊為 opaque origin（`has_opaque_origin` 或非 tuple origin）為假。
  - 兩邊都沒設 domain：比較 tuple origin 相等。
  - 兩邊都設了 domain：比較 scheme 相等且 domain 相等（不看 host 與 port）。
  - 一邊設了、一邊沒設：為假。
- **getter、setter 與 console 警告**：
  - `Window.originAgentCluster`（`interfaces.rs`）：回傳 `cx.document_origin_agent_cluster(document)`。
  - `Document.domain`（`interfaces.rs`，普通 getter/setter，不標 `#[calls_script]`）：
    - getter：若為 opaque origin 回空字串，否則回傳已設的 domain 或 origin 的 host 序列化。
    - setter：照 Blink `Document::setDomain` 順序檢查（詳細步驟見 `details.md` 的「setter 的步驟」）：無 window、有 `SandboxFlags::DOCUMENT_DOMAIN`、opaque origin、host 解析失敗或空字串、非現有 host 後綴、為 public suffix（呼叫 `site::registrable_domain`，含 private registries）→ 丟 `SecurityError`。通過語法與權限檢查後，再判斷 COI（寫 `"document.domain mutation is ignored because the surrounding agent cluster is cross-origin isolated."`）與 origin-keyed（寫 `"document.domain mutation is ignored because the surrounding agent cluster is origin-keyed."`），皆呼叫 `cx.add_console_note_at_script` 並 return。否則寫入 `origin_document` 的 domain 並標記 `Microtasks::DOMAINS`。
- **更新全部 8 處 `same_origin` + `inherits_origin`**：詳見 `details.md` 的「要改的檢查」。

### Renderer：V8（`dom_js`）

- **Realm 與 `Document` 對應**（已決定的事項第 8 條）：
  - `create_window_realm` 在新建 `v8::Context` 時呼叫 `context.set_slot(Rc::new(RealmDocument(Cell::new(doc_id))))` 記錄當前 `Document` 的 `NodeId`。
  - `reuse_initial_window`／`reuse_initial_top_window` 在 `reuse_window` 換入新 `Document` 時更新 `slot.0.set(new_doc_id)`（且依 `inherits_origin` 改用 `same_origin_domain` 決定是否沿用）。
  - `detach_global()` 不動該 slot，已 detach 的舊 context 與舊 `Location` 依然指回原 `Document`，且 slot 不含 `v8::Global`（符合 `crates/bindings/soundness.md`）。
- **Token 同步切換**（已決定的事項第 1、7 條）：
  - 沒設 domain 的文件，token 照舊是 tuple origin 序列化或 `"opaque N"`；設過 domain 的來源在 `inherit_origin`／新建初始 `about:blank`／`open_window`／`swap_remote_to_local` 繼承時也需檢查來源 `origin_document` 是否已設 domain，若是則直接呼叫 `context.use_default_security_token()`。
  - `queue_microtasks`（呼叫返回 V8 前同步執行）檢查 `microtasks.domains()`：取出 `domain_changes`，遍歷 `State::frames` 中所有活躍 `Frame`，凡 `cx.origin_document(frame.document)` 命中者皆呼叫 `context.use_default_security_token()`。
  - 凡離開 `State::frames` 的 frame（導覽 `detach_global()`、`discard_child`、`discard_descendants`、`clear_children`、`swap_local_to_remote`）一併呼叫 `use_default_security_token()`（`reset_detached_tokens`），確保已移除的 `about:blank` 在父頁日後改設 `document.domain` 時不會因保留舊共用 token 而繞過 `same_origin_domain`。
- **`CrossOrigin::may_access`**：
  - `accessed.get_creation_context(scope)` 為 `None`（`RemoteWindow`／`RemoteLocation`）直接回 `false`。
  - 兩邊 security token `strict_equals` 相等時直接放行（未設 domain 的同源快路徑）。
  - token 不同時，分別從 `accessing` 與 `accessed_ctx` 讀取 `RealmDocument` slot → `cx.node_by_id` 取出兩份 `Document`，交由 `dom_api::same_origin_domain(cx, a_doc, b_doc)` 判定。
- **`WebAssembly.Module` structured clone**（已決定的事項第 5 條）：
  - 在 `crates/dom_js/src/serialize.rs` 的 `Transferred` 結構新增 `wasm_modules: Vec<v8::CompiledWasmModule>`（`Send + Sync`）。
  - `ForMessage::get_wasm_module_transfer_id`：若為 storage（`shared.is_none()`）維持丟 `DataCloneError`；否則以 `module.get_compiled_module()` 存入 `wasm_modules` 並回傳索引。
  - `serialize_message` 在 `!shared.is_empty() || !wasm_modules.is_empty()` 時寫入 `agent_cluster: Some(Box::new(agent_cluster_of(scope, context)))`。
  - `FromMessage::get_wasm_module_from_id` 以 `WasmModuleObject::from_compiled_module` 還原；跨 `AgentCluster` 或跨 process（`locked_to_agent_cluster: true`）在 `deserialize_message` 直接返回 `None` 觸發 `messageerror`。

### 測試

- **Rust 單元／整合測試**：
  - `net`：`Origin-Agent-Cluster` header 解析（`?1`、`?0`、帶參數、非法值、多筆重複）。
  - `browser`：三態決策（`OriginKeyedProcess`／`OriginKeyedLogical`／`SiteKeyed`）、COI 優先於 `?0`、非 secure `http:` 固定 `SiteKeyed`、同 BI 首次決定鎖定、COOP／網址列跨站換 BI 重置、跨分頁 `window.open` 共用表、空 BI prune 回收、`about:blank`/`blob:` 行程對齊、redirect header 不算。
  - `shell`（多行程測試）：同站 `?1` iframe 落在獨立 OS PID（OOPIF），無 header 同站 iframe 共用 PID；同 origin 內層無 header iframe 留在 `?1` 行程。
  - `dom` / `dom_api` / `dom_js`：`same_origin_domain` 各組合、setter 所有拒絕分支與兩句 console 警告、`RealmDocument` 在 `detach_global()` 與 `reuse_window` 下的存取安全性、`WebAssembly.Module` 在同／跨 agent cluster 與跨行程下的 `message`／`messageerror`／storage 拒絕。
- **WPT**：
  - 納管 `html/browsers/origin/relaxing-the-same-origin-restriction/`（5 份）與 `html/browsers/origin/origin-keyed-agent-clusters/`（66 份，含 `popups/`；其中預設無 header 期待 site-keyed 的測試照 Chrome 標為預期失敗）。
  - 更新既有 17 份受影響 `.ini` 預期。
- 新的行為皆跑 mutation test（依階段建立 `mutations-stage1.toml`、`mutations-stage2.toml`）。

### 分階段

1. **第 1 段（Browser OAC 決定、`?1` 獨立行程、`AgentCluster` 與唯讀屬性）**：`net` 解析 `Origin-Agent-Cluster`、`RenderProcessHosts` 三態 OAC 表與 prune、主／子 frame／`about:blank`/`blob:`/`window.open` 接入（含 COI 優先與顯式 `?1` 啟用 `SiteInfo::for_origin`）、`CommitNavigation` 帶 `origin_agent_cluster`、`dom` 依賴 `site` 並升級 `AgentCluster`、`window.originAgentCluster` 與 `document.domain` getter。
2. **第 2 段（`document.domain` setter、`same_origin_domain`、`WebAssembly.Module` 序列化與 WPT 驗收）**：`Document.domain` setter（含 `SandboxFlags::DOCUMENT_DOMAIN`、PSL 與 COI／origin-keyed 兩句 console 警告）、`Microtasks(u16)` + `DOMAINS` 同步切換 `use_default_security_token`、`RealmDocument` slot 與 `CrossOrigin::may_access`、全庫 8 處 `same_origin` + `inherits_origin` 切換、`WebAssembly.Module` structured clone、WPT 納管與既有 `.ini` 更新。

## 缺點

- **在執行中放寬同源政策，是安全敏感的程式**：V8 token 與 DOM 檢查必須維持單一事實來源（`same_origin_domain`），特別要靠測試守住 `detach_global()`、`reuse_window` 與 `about:blank` 繼承邊界。
- **照 Chrome 預設照 origin**：WPT `origin-keyed-agent-clusters/` 裡照規範預設 site-keyed 的測試會失敗，和 Chrome 一樣。
- **多一張 per-`BrowsingInstance` 表**：每個 `BrowsingInstance` 記住所有見過的 tuple origin（一個 origin 一個 enum），隨 `BrowsingInstance` 結束時 prune 回收。
- **`Microtasks` 由 `u8` 擴為 `u16`**：多佔 1 byte。

## 理由和其他做法

大方向在 RFC 0122 第 3 條：照 Chrome（D2），不選不支援 `document.domain`（D1）。這份另外選的在「已決定的事項」，各選項的完整比較在 `details.md` 的「選項」。

## 先例

**Chromium**（2026-11-30 與 2026-12-02 核對 main 原始碼，引文在 `details.md`）：

- **Browser**：
  - `NavigationRequest::IsOriginAgentClusterOptInRequested`／`IsOriginAgentClusterOptOutRequested` 只看最後回應。
  - `ChildProcessSecurityPolicyImpl::DetermineOriginAgentClusterIsolation` 依 `BrowsingInstance` 決定與保存狀態。
  - `kOriginAgentClusterDefaultEnabled` 預設開；`kOriginKeyedProcessesByDefault` 預設關；桌面版 `IsProcessIsolationForOriginAgentClusterEnabled()` 預設開（顯式 `?1` 給獨立 origin process）。
- **Blink**：
  - `Document::setDomain`、`LocalDOMWindow::originAgentCluster`。
  - `LocalWindowProxy::SetSecurityToken`：設過 domain 用 default token，強制 V8 問 `CanAccess()`。
  - `SecurityOrigin::CanAccess`：same origin-domain + 同 agent cluster；`LocalFrame::CanAccessEvent`、`DocumentLoader::DidFinishSameDocumentNavigation`（`crbug.com/1248444`）、`IntersectionObserver` 皆用 `CanAccess`。
  - `V8ScriptValueSerializer::GetWasmModuleTransferId` + `SerializedScriptValue::IsLockedToAgentCluster`。
- **HTML**：`document.domain` setter、「obtain a similar-origin window agent」、「initial `about:blank` window reuse」。

照做的：三態 OAC 規則（預設邏輯 origin-keyed、顯式 `?1` 拆獨立 origin process、`?0` 退出、COI 優先）、同 `BrowsingInstance` 首次決定勝出、setter 檢查順序與 console 原文、設過 domain 用 default token、`WebAssembly.Module` 鎖 agent cluster 序列化。不照做的：token 不另外串接 agent cluster id（同一個 `BrowsingInstance` 下同一個 origin 只有一種 keying，跨 `BrowsingInstance` 無同步存取路徑）；Chromium 靠走訪 session history 省 OAC 表記憶體，machopo 直接在 `RenderProcessHosts` 全記並在 BI 結束時 prune。

## 已決定的事項

1. **設過 `document.domain` 的文件的 security token 照 Blink（A）**（2026-11-30，使用者決定）：domain 設了之後，共用同一 `origin_document` 的活躍 realm 改用 V8 的 default token（`use_default_security_token`），V8 每次跨 realm 存取問 `CrossOrigin::may_access`；`may_access` 在 token 相同時放行，不同時從兩個 context 找到文件，用 `dom_api::same_origin_domain` 判斷。理由：安全敏感的放寬應只寫一套定義，避免 token 與 DOM 規則分歧，且與 Blink 一致。不選 domain token（B）。
2. **structured header 用 `sfv` crate parse（B）**（2026-11-30，使用者決定；2026-11-30 起已由 COOP／COEP 引入 `sfv = "0.16"`）：`net` 直接沿用既有的 `sfv` 解析 `Origin-Agent-Cluster` Item boolean，不另寫手刻 parser（A）。
3. **顯式 `Origin-Agent-Cluster: ?1` 直接啟用獨立 origin process，無 header 預設只做邏輯隔離（A）**（2026-12-02，使用者重審並改定；原 2026-11-30 因尚未實作 OOPIF 曾暫選只做邏輯隔離、留給 F1）：隨著 M4（OOPIF）全部完成且 `site_info.rs` 已預留 `SiteInfo::for_origin` 與 `allows_origin`，本 RFC 直接接上顯式 `?1` 的獨立 origin process，無 header 預設維持 site-keyed process，完全對齊 Chrome 桌面版（`IsProcessIsolationForOriginAgentClusterEnabled` = true、`kOriginKeyedProcessesByDefault` = false）。理由：一次補齊 `SiteInfo::for_origin` 並以現成 OOPIF 管線承接同站 `?1` iframe，不留半套與後續返工；非 `?1` 頁面零額外 process 成本。不選僅做邏輯隔離（B）。
4. **每個 origin 定下來的都記進 per-`BrowsingInstance` 表，照規範（A）**（2026-11-30，使用者決定）：同一個 `BrowsingInstance` 裡每個 tuple origin 第一次定下來的狀態（含無 header 預設）都記住，之後同 origin 文件照舊。理由：對齊 HTML historical agent cluster key map 與 Chrome 實際結果，O(1) 查詢免走訪 session history。不選只看存活文件（B）或重做 Chromium 三處補記（C）。
5. **升級 `dom::AgentCluster` 並一併補上 `WebAssembly.Module` structured clone（A）**（2026-12-02，使用者決定）：`dom::AgentCluster` 改為 `OriginKeyed(Origin)`／`SiteKeyed(Site)`／`Opaque(NodeId)` 三態鍵，並複用 `rusty_v8` 既有的 `CompiledWasmModule` 在 `dom_js/src/serialize.rs` 支援 `postMessage`／`MessagePort`／`structuredClone` 序列化 `WebAssembly.Module`（鎖在 `AgentCluster` 內；storage 仍丟 `DataCloneError`）。理由：WPT `origin-keyed-agent-clusters/` 66 份測試幾乎每份都以 `postMessage(new WebAssembly.Module(...))` 驗證 agent cluster 邊界，且零 fork 改動、零 `unsafe`、只需 ~40 行程式碼，同時修補 opaque origin 自身／worker 的 `AgentCluster` 比對。不選跳過 Wasm 序列化（B）。
6. **per-`BrowsingInstance` OAC 表掛在 `RenderProcessHosts` 並於釋放時 prune（A）**（2026-12-02，使用者決定）：以 `HashMap<BrowsingInstanceId, HashMap<url::Origin, OriginAgentClusterState>>` 存在 `RenderProcessHosts` 上（天然跨 `window.open` 同組分頁共享），並在回收空 host／失效 `SiteInstance` 時 prune 已無存活 `SiteInstance` 指向的 `BrowsingInstanceId`。理由：零 `Rc<RefCell>`、符合專案靜態擁有權約定、不需大改 `SiteInstance` 簽章。不選將 `BrowsingInstanceId` 升格為 `Rc<BrowsingInstance>` 加 `RefCell`（B）。
7. **`document.domain` setter 透過 `Microtasks(u16)` 的 `DOMAINS` bit 同步更新 token（B）**（2026-12-02，使用者決定）：將 `dom::Microtasks` 從 `u8` 擴成 `u16`，加 `DOMAINS = 1 << 8`，在 `queue_microtasks`（該次 DOM 呼叫返回 V8 前同步執行）把共享同一 `origin_document` 的活躍 realm 切為 `use_default_security_token()`。理由：與 `document.cookie`（`STORAGE`）、console 行號（`STACKS`）、`<iframe>`（`ELEMENTS`）走同一條既有返回前同步管線，`Document.domain` 維持普通 setter 不汙染 `ScriptHost`，熱路徑維持單一 `#[cold]` 位元檢查。不選 `#[calls_script]` + `ScriptHost` hook（A）或在 `dom_js` front 寫成員特例（C）。
8. **`CrossOrigin::may_access` 透過 `v8::Context` slot 存純 `Cell<dom::NodeId>` 反查 `Document`（A）**（2026-12-02，使用者決定）：在 `create_window_realm` 以 `context.set_slot(Rc::new(RealmDocument(Cell::new(doc_id))))` 存 `NodeId`（`reuse_window` 同步更新 `Cell`），`may_access` 以 `get_slot` + `cx.node_by_id`（`elise` slab 直接索引）取兩邊 `Document`。理由：零 `v8::Global`（守 `crates/bindings/soundness.md`）、不在建 realm 時提早建 `Document` JS wrapper、不受 `detach_global()` 影響且不強制拖住舊 `Document` 壽命。不選 `context.set_embedder_data` 存 `Document` wrapper（B）或依賴 `window_properties` private key（C）。

## 待決定

無（原待核對項目已於 2026-12-02 全數核對並併入「詳細設計」與「已決定的事項」）。

## 之後的可能

- `kOriginKeyedProcessesByDefault`：未來若要比照 Chromium 實驗讓所有無 header 頁面預設也進 origin-keyed process，只需在 `OriginAgentClusterState` 決策改預設選 `OriginKeyedProcess`（前提是先評估多子網域網站的記憶體開銷）。
- Chrome 在 `document.domain` 改了之後通知 `CrossOriginToNearestMainFrameChanged`，用在跨源 frame 節流與 scheduler 優先度調整；machopo 目前沒有按同源／跨源分級的 renderer scheduler，之後加入時再接上。

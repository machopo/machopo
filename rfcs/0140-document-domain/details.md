# RFC 0140 的細節

## 現況

2026-12-02，`main` `8a48d44c`。

- **跨源的 `Window` 和 `Location`**（`crates/dom_js/src/cross_origin.rs`）：
  - 規範允許的成員（`CrossOriginProperties`）由 interceptor 處理。
  - `CrossOrigin::may_access`（`L554-566`）呼叫 `accessed.get_creation_context(scope)`（`RemoteWindow`／`RemoteLocation` 為 `None` 直接回 `false`），再比較兩邊 context 的 security token（`strict_equals`）。
  - 這個檢查裝在 `Window` 和 `Location` 的 instance template 上（`templates.rs`）：依 `crates/bindings/src/isolate_state.rs` 說明，global proxy 只在兩邊 token 不同時問 `may_access`，`Location` 每次都問。
  - 導覽離開舊文件時會呼叫 `window_properties::detached`（`crates/dom_js/src/window_properties.rs:69-94`）並 `context.detach_global()`，同一 global proxy 重綁給新 realm；因此對已 detach 的舊 context 呼叫 `context.global()` 會讀到新 `Window`。
- **token 的值與全部 7 處設定點**（`crates/dom_js/src/frames.rs`、`crates/dom_js/src/engine.rs`）：
  - tuple origin：`ascii_serialization()` 的 internalized 字串；opaque origin：`"opaque N"`。
  - 設定點：一般新 window（`engine.rs:2603`）、sandbox opaque 覆寫（`engine.rs:1023-1025`）、`inherit_origin`（`engine.rs:1029-1068`）、新建 iframe 初始 `about:blank`（`frames.rs:908-919`）、`window.open` 初始 `about:blank`（`frames.rs:1169-1183`）、OOPIF 切回本地子 frame `swap_remote_to_local`（`frames.rs:2501-2515`）、輔助函式 `set_security_token`／`set_origin_token`（`frames.rs:2662-2702`）。
  - `reuse_initial_window`／`reuse_initial_top_window` 直接沿用舊 context 的 token；`inherits_origin`（`engine.rs:130-140`）目前只比對 tuple origin 相等，未看 domain。
  - `rusty_v8` 已原生提供 `Context::use_default_security_token`（`../third_party/rusty_v8/src/context.rs`）。
- **DOM 與 `AgentCluster`**：
  - `crates/dom/src/frame.rs`：`Cx::origin_document` 沿 `origin_source` 與 `about:`／`javascript:` 的 `frame_owner` 往上找（遇 `has_opaque_origin` 停）；`Cx::document_origin` 對 opaque 文件每次回傳新的 `url::Origin::new_opaque()`；`DocumentData` 尚未存 `origin_agent_cluster` 與 `domain`。
  - `crates/dom/src/agent_cluster.rs`：`AgentCluster` 目前固定為 `{ group: u64, origin: url::Origin }`（假設全 origin-keyed），由 `Cx::context_agent_cluster` 建構並給 `SharedArrayBuffer` 序列化與 dedicated worker 繼承。
  - `crates/dom/src/lib.rs`：`Microtasks(u8)` 的 8 個 bit（`MUTATIONS`..`STORAGE`）已全滿；`crates/dom_js/src/state.rs` 的 `queue_microtasks` 在每次 DOM `mutate` 呼叫返回 V8 前同步執行非 microtask 的旗標處理。
  - `crates/dom/src/console.rs`：已有 `Cx::add_console_note_at_script`（掛 `Microtasks::STACKS`，在 `queue_microtasks` 補上當前 JS 檔名與 0-based 行號，由 renderer 送進頁面 log）。
  - `crates/dom_js/src/serialize.rs`：`SharedArrayBuffer` 已綁 `agent_cluster` 與跨行程 `locked_to_agent_cluster`；`ForMessage::get_wasm_module_transfer_id`（`L337-344`）目前無條件丟 `DataCloneError`，但 `rusty_v8` 已原生提供 `WasmModuleObject::{get_compiled_module, from_compiled_module}`（`CompiledWasmModule: Send + Sync + Drop`）與 `ValueDeserializerImpl::get_wasm_module_from_id`。
  - `crates/dom_api/src/frame.rs:1610-1619`：`same_origin` 比較 `origin_document` 相等或 tuple origin 相等；全庫共 8 處呼叫點（加 `dom_js` 的 `inherits_origin`）。
  - `crates/dom` 與 `crates/dom_api` 尚未依賴 `site`（`crates/site` 只依賴 `psl` 與 `url`，無循環依賴）。
- **`net`、`site`、`protocol` 與 `browser`**：
  - `crates/net` 已引入 `sfv = "0.16"`（`cross_origin_opener_policy.rs`、`cross_origin_embedder_policy.rs`），已有 `net::is_potentially_trustworthy`（`cookies/cookie_util.rs`）與 `PolicyContainer`（含 `blob:` URL 繼承）。`ResponseHead.headers` 在 `WebContents::commit_response` 可讀。
  - `crates/site/src/lib.rs`：`registrable_domain` 使用 `psl::domain`，包含 private registries（`github.io`、`s3.amazonaws.com` 等）。
  - `crates/protocol/src/renderer.rs`：`RendererMsg::CommitNavigation` 已帶 `sandbox_flags`、`cross_origin_isolated`、`origin_source`，尚無 `origin_agent_cluster`；`SandboxFlags::DOCUMENT_DOMAIN` 已定義且任何 `allow-*` 均不解除。
  - `crates/browser/src/site_info.rs`：`SiteInfo::Web { site, origin: Option<url::Origin>, isolation: Option<url::Origin> }`、`SiteInfo::for_origin`（目前 `#[expect(dead_code)]`）與 `allows_origin` 已實作並通過單元測試，尚未接上 OAC `?1`。
  - `crates/browser/src/site_instance.rs`：`BrowsingInstanceId(u64)` 跨同組 `window.open` 分頁共用；`RenderProcessHosts` 目前尚無 per-BI 狀態表與 BI 清理邏輯。
  - `crates/browser/src/web_contents.rs`：`browsing_instance_swap` 已在 COOP 衝突與網址列跨站導覽時換新 `BrowsingInstanceId`；跨網站 iframe 預設走 OOPIF（`prepare_subframe_commit` 分支 3 的 `CreateLocalRoot`），`kept_site` 保存 history item 的 `SiteInfo`。
- **`dom_wasm`**：WIT 介面已凍結；`WasmEngine` 沿用 `ScriptEngine::create_sandboxed_window` 預設實作，不需改 WIT。
- **WPT**：
  - `tests/wpt/include.txt` 尚未納入 `html/browsers/origin/relaxing-the-same-origin-restriction/` 與 `html/browsers/origin/origin-keyed-agent-clusters/`。
  - 既有已納管目錄中受 `document.domain`／OAC 影響的 17 份 `.ini` 檔：
    - `html/browsers/origin/cross-origin-objects/`：`cross-origin-due-to-document-domain-only.html`、`cross-origin-objects-on-new-window.html`、`cross-origin-objects.html`（`(same-origin + document.domain)` 子測試）。
    - `html/browsers/the-windowproxy-exotic-object/`：`windowproxy-prototype-setting-cross-origin-domain.sub.html`、`windowproxy-prototype-setting-goes-cross-origin-domain.sub.html`。
    - `html/browsers/history/the-location-interface/`：`location-prototype-setting-{cross-origin,cross-origin-domain,goes-cross-origin-domain,same-origin-domain}.sub.html`、`allow_prototype_cycle_through_location.sub.html`。
    - `html/browsers/browsing-the-web/navigating-across-documents/`：`javascript-url-security-check-{failure,same-origin-domain,multi-globals}.sub.html`。
    - `html/browsers/windows/nested-browsing-contexts/frameElement-siblings.sub.html`。
    - `html/browsers/sandboxing/sandbox-inherited-from-initiator-{response,frame}.html`。
    - `FileAPI/url/multi-global-origin-serialization.sub.html`。
    - `html/infrastructure/safe-passing-of-structured-data/shared-array-buffers/window-domain-failure.https.sub.html`（COI 下 `document.domain` 應為 no-op）。
    - `webstorage/document-domain.html`（目前因無 setter 碰巧通過，加入 setter 後須確認仍通過）。

## Chromium

2026-11-30 與 2026-12-02 核對 main（`chromium.googlesource.com`），引文照原文。

### Blink 的 `Document::setDomain`

`third_party/blink/renderer/core/dom/document.cc`，依序：

1. `UseCounter::Count(*this, WebFeature::kDocumentSetDomain)`。
2. 沒有 `dom_window_`：`ThrowSecurityError("A browsing context is required to set a domain.")`。
3. `IsSandboxed(WebSandboxFlags::kDocumentDomain)`：`"Assignment is forbidden for sandboxed iframes."`。
4. `SchemeRegistry::IsDomainRelaxationForbiddenForURLScheme(protocol)`：`"Assignment is forbidden for the '<scheme>' scheme."`。
5. `SecurityOrigin::CanonicalizeHost` 失敗：`"'<raw>' could not be parsed properly."`。
6. 空的：`"'' is an empty domain."`。
7. 拿新的 domain 做一份 `OriginAccessEntry(..., kAllowSubdomains)`，底層以 `net::registry_controlled_domains`（含 `INCLUDE_PRIVATE_REGISTRIES`）和現在的 origin 比：
   - `kDoesNotMatchOrigin`：`"'<new>' is not a suffix of '<domain>'."`。
   - `kMatchesOriginButIsPublicSuffix`：`"'<new>' is a top-level domain."`。
8. `GetAgent()->IsCrossOriginIsolated()`：寫 console `"document.domain mutation is ignored because the surrounding agent cluster is cross-origin isolated."`，return。
9. `GetAgentClusterKey().IsOriginKeyed()`：寫 console `"document.domain mutation is ignored because the surrounding agent cluster is origin-keyed."`，return。
10. `GetMutableSecurityOrigin()->SetDomainFromDOM(new_domain)`。
11. 通知 frame 們「和 main frame、父 frame 是不是跨源」變了（`CrossOriginToNearestMainFrameChanged`、`CrossOriginToParentFrameChanged`）。
12. `GetScriptController().UpdateSecurityOrigin(...)`。

檢查在前、是否 COI／origin-keyed 在後，所以在 COI 或 origin-keyed 的 agent cluster 裡設不合法的值照樣丟例外，和規範一樣。

### security token

`third_party/blink/renderer/bindings/core/v8/local_window_proxy.cc` 的 `LocalWindowProxy::SetSecurityToken`：

> If two contexts have the same token, then the SecurityOrigins can access each other. Otherwise, v8 will fall back to a full CanAccess() check.

> If document.domain is set, a full CanAccess() check is required as two Documents are only same-origin if document.domain is set to the same value. Checking this can currently only be done in Blink, so require a full CanAccess() check.

```cpp
bool use_default_security_token =
    world_->IsMainWorld() &&
    (GetFrame()->GetDocument()->IsInitialEmptyDocument() ||
     origin->DomainWasSetInDOM());
if (origin && !use_default_security_token)
  token = origin->ToTokenForFastCheck();
...
if (token.IsNull()) {
  context->UseDefaultSecurityToken();
  return;
}
```

`third_party/blink/renderer/platform/weborigin/security_origin.cc`：

- `CanAccess()`：先看 `IsSameOriginDomainWith`，再要求兩邊的 `agent_cluster_id_` 相同。
- `IsSameOriginDomainWith()`：同一個物件時直接通過；opaque 的比 nonce；其他照規範。

### `originAgentCluster` 與三處額外 `CanAccess` 核對

- `third_party/blink/renderer/core/frame/local_dom_window.cc`：`LocalDOMWindow::originAgentCluster()` 回傳 `GetAgent()->GetAgentClusterKey().IsOriginKeyed()`。
- **跨源 fragment 導覽補發 `load`**（`third_party/blink/renderer/core/loader/document_loader.cc`，`crbug.com/1248444`）：`!initiator_origin->CanAccess(frame_->DomWindow()->GetSecurityOrigin())` → 使用 `CanAccess`（same origin-domain）。
- **`isInputPending`**（`third_party/blink/renderer/core/frame/local_frame.cc`）：`LocalFrame::CanAccessEvent` 呼叫 `SecurityOrigin::CanAccess` → same origin-domain。
- **`IntersectionObserver` `rootBounds`**（`IntersectionObservation`）：跨 origin 判斷採 same origin-domain（`CanAccess`）。

### Browser 的決定與 feature 預設

`content/browser/renderer_host/navigation_request.cc` 與 `content/browser/child_process_security_policy_impl.cc`：

- `IsOriginAgentClusterOptInRequested()`／`IsOriginAgentClusterOptOutRequested()` 只看最後回應，不看 redirect。
- `DetermineOriginAgentClusterIsolation`：先確認 origin 可要求照 origin（`IsValidOriginForOriginAgentClusterOptIn`：非 opaque、`http:` 或 `https:`、`IsOriginPotentiallyTrustworthy`）；該 `BrowsingInstance` 記過就沿用，否則依要求決定（`?1` → origin-keyed，桌面版加 process isolation；`?0` → site-keyed；無 header → 邏輯 origin-keyed、不拆 process）。
- `services/network/public/cpp/origin_agent_cluster_parser.cc`：`ParseItem` 驗 boolean，其他皆為 `kAbsent`。
- `kOriginAgentClusterDefaultEnabled` 預設開、`kOriginKeyedProcessesByDefault` 預設關；桌面版 strict site isolation 下 `IsProcessIsolationForOriginAgentClusterEnabled()` 恆為 true（顯式 `?1` 給獨立 origin process）。

## HTML

`document.domain` 的 setter（browsers.html）：

1. 沒有 browsing context：`SecurityError`。
2. sandbox 的 `document.domain` 旗標：`SecurityError`。
3. effective domain 是 null：`SecurityError`。
4. 給的值不是 effective domain 的 registrable domain suffix，也不相等：`SecurityError`（IP address 只能等於自己；public suffix 不行）。
5. surrounding agent 的 agent cluster 是 origin-keyed：return。
6. origin 的 domain 設成 parse 給的值的結果。

「obtain a similar-origin window agent」（webappapis.html）：

1. key 預設是 origin 的 site。
2. group 的 cross-origin isolation mode 不是 none：key 是 origin。
3. 否則 group 的 historical agent cluster key map 有這個 origin：用它記的。
4. 否則 requestsOAC 是 true 時 key 是 origin；不管是哪一個，都記進 map。

規範預設照 site，Chrome 預設照 origin（`?0` 為退出）。

## 要改的檢查

2026-12-02 逐一核對全庫 `same_origin` 與相關呼叫點：

| 地方 | 規範／Blink 用的 | 處理 |
| --- | --- | --- |
| `CrossOrigin::may_access`（`crates/dom_js/src/cross_origin.rs`） | IsPlatformObjectSameOrigin（same origin-domain） | 改 `same_origin_domain` |
| `contentDocument`（`crates/dom_api/src/frame.rs`） | same origin-domain | 改 `same_origin_domain` |
| `frameElement`（`crates/dom_api/src/frame.rs`） | same origin-domain | 改 `same_origin_domain` |
| `javascript:` 導覽 `may_navigate`（`crates/dom_api/src/history.rs`） | same origin-domain | 改 `same_origin_domain` |
| 子 frame 跨源 fragment 補發 `load`（`crates/dom_api/src/frame.rs`） | Blink `CanAccess`（`crbug.com/1248444`） | 改 `same_origin_domain` |
| `navigator.scheduling.isInputPending`（`crates/dom_api/src/navigator.rs`） | Blink `LocalFrame::CanAccessEvent`（`CanAccess`） | 改 `same_origin_domain` |
| `IntersectionObserver` `rootBounds`（`crates/renderer/src/render_thread/documents.rs`） | 規範／Blink `CanAccess` | 改 `same_origin_domain` |
| 初始 `about:blank` 沿用 window `inherits_origin`（`crates/dom_js/src/engine.rs`） | HTML same origin-domain（設過 domain 不沿用） | 改 `same_origin_domain` |
| user activation 往下傳 `notify_activation`（`crates/dom_api/src/frame.rs`） | same origin | 不變 |
| `autofocus_inserted`（`crates/dom_api/src/focus.rs`） | same origin | 不變 |
| `postMessage` `targetOrigin`（`crates/dom_api/src/message.rs`） | same origin | 不變 |
| cookie、storage、CORS、`Sec-Fetch-Site`、`createObjectURL`、Navigation Timing | same origin | 不變 |

## setter 的步驟

照 Blink `Document::setDomain` 順序對到 machopo：

1. 文件沒有 window（`cx.document_window(document)` 為 `None`）：丟 `SecurityError("A browsing context is required to set a domain.")`。
2. `dom_api::document_sandbox(cx, document).contains(SandboxFlags::DOCUMENT_DOMAIN)`：丟 `SecurityError("Assignment is forbidden for sandboxed iframes.")`。
3. origin 是 opaque（`cx.has_opaque_origin(origin_doc)` 或非 tuple origin；`about:`、`file:`、`data:` 皆為 opaque，不需另設禁止 scheme 表）：丟 `SecurityError`（scheme 禁止訊息）。
4. 用 `url::Host::parse` 解析輸入字串，失敗丟 `"'<raw>' could not be parsed properly."`，空字串丟 `"'' is an empty domain."`。
5. 不是目前 host（origin host 或已設的 effective domain；注意只能縮短不能拉回或跨網域）的相等或 `.` 隔開的後綴，丟 `"'<new>' is not a suffix of '<current>'."`；IP 位址只允許等於自己。
6. 若為域名且 `site::registrable_domain(&parsed_host).is_none()`（即 public suffix，含 private registries 如 `github.io`）：丟 `"'<new>' is a top-level domain."`。
7. 若 `dom_api::document_cross_origin_isolated(cx, document)`：呼叫 `cx.add_console_note_at_script` 寫 `"document.domain mutation is ignored because the surrounding agent cluster is cross-origin isolated."`，return。
8. 若 `cx.document_origin_agent_cluster(document)`：呼叫 `cx.add_console_note_at_script` 寫 `"document.domain mutation is ignored because the surrounding agent cluster is origin-keyed."`，return。
9. 在 `origin_document` 上寫入新的 domain，並透過 `Microtasks::DOMAINS` 記下該 `origin_document` 的 `NodeId`，由 `queue_microtasks` 在返回 V8 前同步切換所有共享該 `origin_document` 的活躍 realm 為 `context.use_default_security_token()`。

## 選項

### 1. 設過 `document.domain` 的文件的 security token

- **A（選用，2026-11-30）**：照 Blink，改用 `use_default_security_token()`，由 `CrossOrigin::may_access` 問 `dom_api::same_origin_domain`。單一定義、不與 DOM 分歧；僅設過 domain 的頁面與跨源存取進入 callback。
- **B（不選）**：自訂 `"domain <scheme> <domain>"` token，規則寫兩份有分歧風險。

### 2. structured header 怎麼 parse

- **A（不選）**：在 `net` 手寫 RFC 9651 Item parser。
- **B（選用，2026-11-30；已落實）**：使用 `sfv` crate（現已由 COOP／COEP 引入 `sfv = "0.16"`）。

### 3. 送 `?1` 的 origin 要不要有自己的 process

- **A（選用，2026-12-02 重審定案）**：**顯式 `?1` 啟用獨立 origin process，無 header 預設只做邏輯隔離**。
  - 背景變更：2026-11-30 因尚未實作 OOPIF 曾選「先不做，留給 F1」。2026-12-02 時 M4（OOPIF）已全數合入且 `site_info.rs` 已預留 `SiteInfo::for_origin` 與 `allows_origin`。
  - 細節：`browsing_instance_swap` 的 `cross_site` 只比基礎 site（不因同站 `?1` 誤換 BI）；決定目標 `browsing_instance` 後查寫 OAC 表，若為 `OriginKeyedProcess` 才收窄成 `SiteInfo::for_origin(origin).isolated(isolation)`；同站 `?1` iframe 直接走既有 OOPIF 管線；繼承 tuple origin 的 `about:blank` 與 `blob:https://…` 查同 BI 表以對齊行程；`kept_site` 自動保留 `origin`。
  - 優點：完全對齊 Chrome 桌面版、零 `dead_code`、無 header 網站零額外 process。
- **B（不選）**：本 RFC 只做邏輯隔離，留待日後另開 RFC 補 `SiteInfo::for_origin`。

### 4. 沒有 header 時的決定要不要記進表

- **A（選用，2026-11-30）**：全部記進 per-`BrowsingInstance` 表（HTML historical agent cluster key map）。註：2026-11-30 時 `BrowsingInstance` 還不會在網址列跨站導覽時換新，該限制已於 COOP 實作（`browsing_instance_swap`）後自動消除，現已完全對齊 Chrome 行為。
- **B（不選）**：只看存活文件，遺漏 session history 與已移除 iframe。
- **C（不選）**：重做 Chromium 三處補記，複雜度高但結果相同。

### 5. `dom::AgentCluster` 升級與 `WebAssembly.Module` structured clone

- **A（選用，2026-12-02）**：升級 `dom::AgentCluster` 為 `OriginKeyed(Origin)`／`SiteKeyed(Site)`／`Opaque(NodeId)` 三態鍵，並於 `crates/dom_js/src/serialize.rs` 複用 `rusty_v8` 既有的 `CompiledWasmModule` 與 `get_wasm_module_from_id` 支援 `WebAssembly.Module` 序列化（鎖在 `AgentCluster` 內；`history.pushState` 仍丟 `DataCloneError`）。
  - 優點：直接解鎖 66 份 `origin-keyed-agent-clusters/` WPT 裡的 `sendWasmModule` 驗證、零 fork 改動、零 `unsafe`、同步修補 opaque origin 自身／worker 的 `AgentCluster` 比對。
- **B（不選）**：跳過 Wasm 序列化，將 66 份 WPT 中約半數 subtest 記為預期失敗。

### 6. Browser 端 per-`BrowsingInstance` OAC 表存放與回收

- **A（選用，2026-12-02）**：掛在 `RenderProcessHosts` 的 `HashMap<BrowsingInstanceId, HashMap<url::Origin, OriginAgentClusterState>>`，在回收空 host／失效 `SiteInstance` 時 prune 已無存活 `SiteInstance` 的 `BrowsingInstanceId`。零 `Rc<RefCell>`、天然跨同組 `window.open` 分頁共用、不改 `SiteInstance` 公開簽章。
- **B（不選）**：將 `BrowsingInstanceId` 升格為 `Rc<BrowsingInstance>` 加 `RefCell`，引入執行期借用與較大簽章改動。

### 7. `document.domain` setter 通知 `dom_js` 更新 token 的方式

- **A（不選）**：標 `#[calls_script]` 加 `ScriptHost` hook（`document.domain` 不執行 JS，且失敗分支的 console 行號本就走 `Microtasks::STACKS`）。
- **B（選用，2026-12-02）**：將 `dom::Microtasks` 由 `u8` 擴為 `u16`，加 `DOMAINS = 1 << 8`，在 `queue_microtasks`（呼叫返回 V8 前同步執行）切換受影響 realm 的 `use_default_security_token()`。與 `document.cookie`（`STORAGE`）、console 行號（`STACKS`）、`<iframe>`（`ELEMENTS`）走同一套機制，熱路徑零額外分支。
- **C（不選）**：在 `dom_js` binding front 針對 `Document.domain` 寫成員特例，破壞宣告表統一生成原則。

### 8. `CrossOrigin::may_access` 從 V8 `Context` 反查 `Document` 的方式

- **A（選用，2026-12-02）**：在 `create_window_realm` 以 `context.set_slot(Rc::new(RealmDocument(Cell::new(doc_id))))` 存純 `dom::NodeId`（`reuse_window` 同步更新 `Cell`），`may_access` 以 `get_slot` + `cx.node_by_id`（`elise` slab 直接索引）取 `Document`。零 `v8::Global`（符合 `crates/bindings/soundness.md`）、不提早建 `Document` JS wrapper、不受 `detach_global()` 影響、不拖住舊 `Document` 壽命。
- **B（不選）**：用 `context.set_embedder_data` 存 `Document` JS wrapper，會讓每個新 realm 提早建立 wrapper 並將舊 `Document` 樹綁在 detached context 上。
- **C（不選）**：依賴 `window_properties` 的 `machopo:realm-document` private key 與 `context.global()` 回退，耦合重且每次跨源檢查都要查 V8 private property。

## WPT

- `html/browsers/origin/relaxing-the-same-origin-restriction/`（5 份）：
  - `document_domain.html`
  - `document_domain_setter.html`
  - `document_domain_setter_srcdoc.html`
  - `document_domain_access_details.sub.html`
  - `sandboxed-document_domain.html`
- `html/browsers/origin/origin-keyed-agent-clusters/`（66 份）：`1-iframe/`、`2-iframes/`、`iframe-navigation/`、`getter-special-cases/`、`popups/` 與最上層測試。
  - `html/browsers/origin/origin-keyed-agent-clusters/resources/helpers.mjs` 的 `testSameAgentCluster`、`testDifferentAgentClusters`、`testOpenedWindowIsInSameAgentCluster`、`testOpenedWindowIsInADifferentAgentCluster` 會同時驗證 `document.domain` 同步存取與 `postMessage(new WebAssembly.Module(...))`（已由決定 5 納入支援）。
  - 檔名含 `no` 者為無 header，HTML 規範期待 site-keyed（`originAgentCluster === false`），Chrome 預設照 origin 會失敗，預期對齊 Chrome 記錄。
  - `popups/` 現已具備完整 `window.open` 與跨站 `opener` 支援，直接納管驗收。
- 既已納管、預期會跟著更新的 17 份 `.ini` 檔見「現況」的 WPT 條目（含 `cross-origin-objects/`、`the-windowproxy-exotic-object/`、`history/the-location-interface/`、`navigating-across-documents/`、`windows/nested-browsing-contexts/`、`sandboxing/`、`FileAPI/url/` 與 `shared-array-buffers/window-domain-failure.https.sub.html`）。

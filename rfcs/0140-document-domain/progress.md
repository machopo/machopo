# RFC 0140 的進度：`Origin-Agent-Cluster` 和 `document.domain`

開始日期：2026-12-02；完成日期：2026-12-02（Windows 11 x86_64）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. Browser OAC 決定、`?1` 獨立行程、`AgentCluster` 與唯讀屬性 | 已完成 | 2026-12-02 |
| 2. `document.domain` setter、`same_origin_domain`、`WebAssembly.Module` structured clone 與 WPT 驗收 | 已完成 | 2026-12-02 |

## 驗收

| 領域與項目 | 怎麼驗證 |
| --- | --- |
| **`net` 標頭解析與 trustworthiness**：`Origin-Agent-Cluster` structured header boolean（`?1`、`?0`、忽略參數、拒非布林／非法／多標頭串接成 list），以及 `http:`/`https:` potentially trustworthy 判定（含 `localhost`、`127.0.0.1`、`[::1]`、`blob:https://…`） | `cargo test -p net --lib origin_agent_cluster` |
| **Browser OAC 三態決策、BI 表回收與 `?1` 獨立行程**：`SiteInfo::is_same_site`（跨同站 `?1` 不誤觸 `kSecuritySwap` 換 BI）、`SiteInfo::with_origin`、`RenderProcessHosts` 三態首次決定鎖定、COI 群組覆蓋 `?0`、非安全 `http:` 固定 `SiteKeyed`、空 BI prune 回收；雙模式（in-process + 多行程 OS PID）驗證同站 `?1` iframe 進獨立 OS 行程、無 header／`?0` 留父行程、同 origin 後續 iframe 共用 `?1` 行程、`window.open` 跨分頁共用 BI OAC 表、redirect 標頭不算、以及 `about:blank`／`javascript:`／`about:srcdoc`／`data:`／`sandbox` 特殊文件 | `cargo test -p browser --lib site_info`、`cargo test -p browser --lib site_instance`、`cargo test -p browser --test it origin_agent_cluster` |
| **`dom::AgentCluster`、`window.originAgentCluster` 與 `document.domain` getter**：`AgentCluster` 區分 `Origin`／`Site`／`Opaque(NodeId)`／`Unique`；`window.originAgentCluster` 僅暴露於 `Window`（不在 `WorkerGlobalScope`）、`iframe.remove()` 後保留原值、初始 `about:blank`／`window.open`／`swap_remote_to_local`／`inherit_origin`／`javascript:` 正確繼承、`SandboxFlags::ORIGIN` 恆為 `true`；`document.domain` getter 處理 tuple／IPv4／IPv6／去 port／opaque／`new Document()`／`createHTMLDocument()`／`createDocument()`／`DOMParser`／`<template>`／`parseHTMLUnsafe` | `cargo test -p dom --lib agent_cluster`、`cargo test -p dom_js --test it origin_agent_cluster` |
| **`document.domain` setter、同步 token 切換與 `same_origin_domain` 全庫檢查**：Blink `Document::setDomain` 檢查順序（無 window／已丟棄、`SandboxFlags::DOCUMENT_DOMAIN`、opaque／非 http(s)、空字串／無效 host、非後綴／反悔設回子網域、含 private registry 的 PSL 如 `github.io`/`co.uk`、IP 位址）；COI 與 origin-keyed 的 Blink 原文 console 警告且不改狀態；`Microtasks(u16)` `DOMAINS` 同步重設共享 `origin_document` 的活躍 realm 與離開 `frames` 的 `reset_detached_tokens`；`RealmDocument` `NodeId` slot 支援 `detach_global()` 舊 `Location` 與 `reuse_window`；全庫 8 處＋`inherits_origin`（`CrossOrigin::may_access`、`contentDocument`、`frameElement`、`javascript:` 導覽、跨源 fragment `OwnerLoad`、`isInputPending`、`IntersectionObserver` `rootBounds`、`inherits_origin` 視窗重用） | `cargo test -p dom_js --test it document_domain`、`cargo test -p browser --test it origin_agent_cluster::document_domain_wasm_module_and_intersection_observer_root_bounds` |
| **`WebAssembly.Module` structured clone**：複用 `rusty_v8::CompiledWasmModule`，支援同 agent cluster（含 site-keyed 同站子網域）內 `structuredClone`、`postMessage`、`MessageChannel` 並驗證實例化執行；跨 agent cluster（origin-keyed 子網域、origin-keyed vs site-keyed、sandboxed opaque、跨行程 OOPIF）觸發 `messageerror` 且 `TransferableMessage.locked_to_agent_cluster` 為 `true`；`history.pushState`（storage）丟 `DataCloneError` | `cargo test -p dom_js --test it document_domain::wasm_module_structured_clone_and_agent_cluster_isolation`、`cargo test -p dom_js --test it remote_message::wasm_module_posted_to_a_remote_window_is_locked_to_agent_cluster` |
| **WPT 納管與既有套件**：納管 `html/browsers/origin/relaxing-the-same-origin-restriction/`（5 份）與 `html/browsers/origin/origin-keyed-agent-clusters/`（67 份），並重跑所有受影響的既有目錄（`cross-origin-objects/`、`the-windowproxy-exotic-object/`、`the-location-interface/`、`navigating-across-documents/`、`nested-browsing-contexts/`、`sandboxing/`、`FileAPI/url/`、`shared-array-buffers/`、`webstorage/`、`is-input-pending/`） | `python scripts/test.py wpt html/browsers/origin/relaxing-the-same-origin-restriction html/browsers/origin/origin-keyed-agent-clusters` |

## 做過的檢查

### 新增測試（2026-12-02，Windows 11 x86_64）

- `net`（`crates/net/src/origin_agent_cluster.rs`，4 項）：header 布林／參數／重複串接與 trustworthiness 判定。
- `browser` 單元測試（4 項）：`site_info::tests`（`is_same_site`、`with_origin`）、`site_instance::tests`（OAC 三態鎖定、COI 覆蓋與空 BI prune）。
- `browser` 整合測試（`crates/browser/tests/it/origin_agent_cluster.rs`，7 項，含雙模式多行程 OS PID）：`?1` 同站獨立行程、非安全 HTTP 忽略 `?1`、BI 黏著／跨站換 BI／忽略 redirect、COI 覆蓋 `?0`、特殊文件與 `window.open` 共用 BI 表、端對端 `document.domain` + `WebAssembly.Module` + `IntersectionObserver.rootBounds` + OOPIF `messageerror`。
- `dom`（`crates/dom/src/agent_cluster.rs`，1 項）：`context_agent_cluster_distinguishes_origin_site_and_opaque_keys`。
- `dom_js`（10 項）：`origin_agent_cluster`（3 項）、`document_domain`（6 項涵蓋 setter 驗證、COI／origin-keyed 警告、跨子網域與跨 port 同步放寬／撤銷、共享 `origin_document` 與已移除／`detach_global()`／`inherits_origin` 邊界、`javascript:`／fragment `OwnerLoad`／`isInputPending`、`WebAssembly.Module` 同／跨 agent cluster 與 storage 拒絕）、`remote_message::wasm_module_posted_to_a_remote_window_is_locked_to_agent_cluster`（1 項）。

### WPT 結果（2026-12-02，Windows 11 x86_64）

- 綜合驗證 89 份測試（新納入 2 個目錄 72 份 + 既有受影響 17 份）、640 項檢查：**0 個意外結果**（637 expected，3 skipped）。
- `relaxing-the-same-origin-restriction/`（5 份，27 subtests）：24/27 通過；3 個失敗皆為既有已知限制（`document.open()`、`XMLHttpRequest`、CSP `sandbox` header）。
- `origin-keyed-agent-clusters/`（67 份）：所有 `?1`、`insecure-http`、`going-back`、`regression-1399759`、`document-domain`、`getter-special-cases` 與 `WebAssembly.Module` 傳遞測試均符合 Chrome 預期；35 份測試中對無 header／壞 header 預設期待 site-keyed 的子測試照 Chrome 預設 origin-keyed 記為預期失敗；`data-to-javascript-{no,yes}.https.html` 因 `javascript:` 回傳字串不取代文件標記 `disabled`；`popups-crash.https.html` 因 `window.open(..., "noopener")` 在單視窗分頁模型下隱藏原分頁而使 crashtest rAF 等待逾時標記 `disabled`（無 crash/panic）。
- 既有受影響目錄零迴歸，共 **9 份既有 `.ini` 因全面轉綠已刪除**（`cross-origin-due-to-document-domain-only.html`、`cross-origin-objects-on-new-window.html`、`location-prototype-setting-same-origin-domain.sub.html`、`frameElement-siblings.sub.html`、`popup-from-initial-empty-sandboxed-document.window.js`、`sandbox-inherited-from-initiator-{frame,response}.html`、`FileAPI/url/multi-global-origin-serialization.sub.html`、`shared-array-buffers/window-domain-failure.https.sub.html`），另有 6 份大幅收斂（含 `cross-origin-objects.html` 15 個 `(same-origin + document.domain)` 子測試全過）；`javascript-url-security-check-multi-globals.sub.html` 因 `document.domain` 生效後推進至 `location.href = "javascript:'test'"` 撞上既有的 `javascript:` 字串不取代文件限制，已註解並更新預期。

### Mutation test（合計 49/49 全數抓到，0 存活、0 編譯失敗）

- **第 1 段**（`rfcs/0140-document-domain/mutations-stage1.toml`，**24/24 caught**）：涵蓋 `net`（3）、`browser`（13）、`dom`/`dom_api`/`dom_js`/`renderer`（8）。
- **第 2 段**（`rfcs/0140-document-domain/mutations-stage2.toml`，**25/25 caught**）：涵蓋 `dom`（3）、`dom_api`（13）、`dom_js`（8）、`renderer`（1）。過程中抓出兩處測試缺口並即刻補齊：
  1. 原測試僅在父 frame 設 `document.domain` 而未由共享 `origin_document` 的 `about:blank` 子 frame 修改（導致 mutant #2 漏抓）→ 改由 `about:blank` 子 frame 呼叫並驗證父／子／同源兄弟三方同步。
  2. 跨行程 `locked_to_agent_cluster` mutant 因遠端 `wasm_modules` 為空同樣觸發 `messageerror` 而未間接抓出（mutant #23）→ 於 `crates/dom_js/tests/it/remote_message.rs` 補上直接斷言 `TransferableMessage.locked_to_agent_cluster == true` 的測試後即抓獲。

### 找到並修正的 bug

1. `<iframe src="javascript:void(0)">` 在 `ensure_child_document` 尚未建立 `self.doc(frame)` 前觸發 `run_child_commit`，原實作讀 `self.doc(frame)` 得到 `None` 誤退回 `origin_agent_cluster = true`；改由 `child_origin_agent_cluster(&owner)` 直接查詢 `cx.content_document(owner)` 修正（mutant 守住）。
2. `create_child` 與 `swap_remote_to_local` 建立初始 `about:blank` 時未寫入 `origin_source`（僅 `open_window` 有設），導致 `iframe.remove()` 清除 `frame_owner` 後該文件失去原繼承 origin；補齊 `origin_source` 並在所有離開 `State::frames` 路徑呼叫 `reset_detached_tokens` 一併堵住「已移除 `about:blank` 在父頁改 `document.domain` 後遺留舊共用 token」的邊界漏洞（mutant 守住）。

### 最終驗證（2026-12-02，Windows 11 x86_64）

- `cargo fmt --check`：通過。
- `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告）。
- `cargo test --workspace`：5819 passed、0 failed、2 ignored。
- `python scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過（505 docs）。

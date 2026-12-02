# RFC 0140 的進度：`Origin-Agent-Cluster` 和 `document.domain`

開始日期：2026-12-02（Windows 11 x86_64）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. Browser OAC 決定、`?1` 獨立行程、`AgentCluster` 與唯讀屬性：`net` 解析 `Origin-Agent-Cluster` 與 `is_potentially_trustworthy_origin`；`RenderProcessHosts` per-`BrowsingInstance` 三態 OAC 表（`OriginKeyedProcess`／`OriginKeyedLogical`／`SiteKeyed`）與 prune；`SiteInfo::is_same_site`／`with_origin` 與主／子 frame／`about:blank`/`about:srcdoc`/`blob:`/`window.open` 接入（含 COI 群組優先於 `?0` 與顯式 `?1` 啟用 `SiteInfo::for_origin`）；`CommitNavigation` 帶 `origin_agent_cluster` 貫穿 `protocol`／`renderer`／`dom_api`／`dom_js`；`dom` 依賴 `site` 並升級 `AgentCluster`（`Origin`／`Site`／`Opaque`／`Unique`）；新增 `window.originAgentCluster`（僅 `Window`）與 `document.domain` getter（含 `new Document()`／`createHTMLDocument()`／`createDocument()`／`DOMParser` 繼承 origin） | 已完成 | 2026-12-02 |
| 2. `document.domain` setter、`same_origin_domain`、`WebAssembly.Module` structured clone 與 WPT 驗收 | 待做 | — |

## 驗收

| 領域與項目 | 怎麼驗證 |
| --- | --- |
| **`net` 標頭解析與 trustworthiness**：`Origin-Agent-Cluster` structured header boolean（`?1`、`?0`、忽略參數、拒非布林／非法／多標頭串接成 list），以及 `http:`/`https:` potentially trustworthy 判定（含 `localhost`、`127.0.0.1`、`[::1]`、`blob:https://…`） | `cargo test -p net --lib origin_agent_cluster` |
| **Browser OAC 三態決策、BI 表回收與 `?1` 獨立行程**：`SiteInfo::is_same_site`（跨同站 `?1` 不誤觸 `kSecuritySwap` 換 BI）、`SiteInfo::with_origin`、`RenderProcessHosts` 三態首次決定鎖定、COI 群組覆蓋 `?0`、非安全 `http:` 固定 `SiteKeyed`、空 BI prune 回收；雙模式（in-process + 多行程 OS PID）驗證同站 `?1` iframe 進獨立 OS 行程、無 header／`?0` 留父行程、同 origin 後續 iframe 共用 `?1` 行程、`window.open` 跨分頁共用 BI OAC 表、redirect 標頭不算、以及 `about:blank`／`javascript:`／`about:srcdoc`／`data:`／`sandbox` 特殊文件 | `cargo test -p browser --lib site_info`、`cargo test -p browser --lib site_instance`、`cargo test -p browser --test it origin_agent_cluster` |
| **`dom::AgentCluster`、`window.originAgentCluster` 與 `document.domain` getter**：`AgentCluster` 區分 `Origin`／`Site`／`Opaque(NodeId)`／`Unique`；`window.originAgentCluster` 僅暴露於 `Window`（不在 `WorkerGlobalScope`）、`iframe.remove()` 後保留原值、初始 `about:blank`／`window.open`／`swap_remote_to_local`／`inherit_origin`／`javascript:` 正確繼承、`SandboxFlags::ORIGIN` 恆為 `true`；`document.domain` getter 處理 tuple／IPv4／IPv6／去 port／opaque／`new Document()`／`createHTMLDocument()`／`createDocument()`／`DOMParser`／`<template>`／`parseHTMLUnsafe` | `cargo test -p dom --lib agent_cluster`、`cargo test -p dom_js --test it origin_agent_cluster` |

## 做過的檢查

### 第 1 段（2026-12-02，Windows 11 x86_64）

- **新增測試**：
  - `net`（`crates/net/src/origin_agent_cluster.rs`，4 項）：`parses_boolean_items_and_ignores_parameters`、`rejects_non_boolean_malformed_and_duplicate_headers`、`ignores_unrelated_headers`、`trustworthiness_matches_http_https_secure_origins`。
  - `browser` 單元測試（4 項）：`site_info::tests::{is_same_site_ignores_origin_narrowing_but_keeps_site_and_isolation, with_origin_narrows_widens_and_ignores_opaque_or_non_web}`、`site_instance::tests::{oac_three_states_sticky_per_browsing_instance_and_isolated_overrides, oac_browsing_instance_tables_are_pruned_when_last_host_leaves}`。
  - `browser` 整合測試（`crates/browser/tests/it/origin_agent_cluster.rs`，6 項，含雙模式多行程 OS PID）：`explicit_opt_in_isolates_same_site_iframe_{in_process,multi_process}`、`insecure_http_ignores_opt_in_and_stays_site_keyed_in_same_process`、`browsing_instance_stickiness_same_site_preservation_reset_and_redirects`、`cross_origin_isolated_group_overrides_opt_out_for_top_and_subframe`、`special_documents_and_window_open_share_browsing_instance_oac_table`。
  - `dom`（`crates/dom/src/agent_cluster.rs`，1 項）：`context_agent_cluster_distinguishes_origin_site_and_opaque_keys`。
  - `dom_js`（`crates/dom_js/tests/it/origin_agent_cluster.rs`，3 項）：`window_origin_agent_cluster_reflects_commit_and_is_absent_on_worker`、`origin_agent_cluster_survives_iframe_removal_and_inherits_across_blank_popup_and_swap`、`document_domain_getter_covers_tuple_ip_opaque_and_windowless_documents`。
- **Mutation test（`rfcs/0140-document-domain/mutations-stage1.toml`，24/24 全數抓到，0 存活、0 編譯失敗，所有實作檔案均已確認還原）**：
  - `net`（3/3）：重複 header 串接、`?0` 映射 `False`、拒絕非 `http:`/`https:` scheme。
  - `browser`（13/13）：`SiteInfo::is_same_site`（忽略 `origin`、保留 `isolation`）、`SiteInfo::with_origin`（清舊 `origin`）、`RenderProcessHosts`（BI 黏著、COI 覆蓋 `?0`、拒非安全 HTTP `?1`、`?1` 拆行程、`add` 先插再 prune、`release_local_root_swapping` 觸發 prune）、`WebContents`（`browsing_instance_swap` 改用 `is_same_site`、主／子 frame 啟用 `SiteInfo::for_origin`、`commit_response` 解析 header）。
  - `dom`／`dom_api`／`dom_js`／`renderer`（8/8）：`AgentCluster` site-keyed 與 `Opaque(NodeId)`、`document_origin_agent_cluster` opaque 覆寫、`new Document()` 設 `origin_source`、初始 child `about:blank`／`window.open`／`swap_remote_to_local` 繼承 OAC、以及 `javascript:` URL commit 讀取 `child_origin_agent_cluster`。
- **找到並修正的問題**：
  1. 初跑 `special_documents_and_window_open_share_browsing_instance_oac_table` 時發現 `<iframe src="javascript:void(0)">` 在 `ensure_child_document` 尚未建立 `self.doc(frame)` 前即觸發 `run_child_commit`，原實作查詢 `self.doc(frame)` 拿到 `None` 而誤退回 `true`；已改為 `child_origin_agent_cluster(&owner)` 直接查詢 `cx.content_document(owner)`，修復初始 `about:blank` 轉 `javascript:` 的繼承（並以 mutant #24 守住）。
- **階段收斂驗證**：
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告）。
  - `cargo test --workspace`：全部通過（0 failed）。
  - `python scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過。

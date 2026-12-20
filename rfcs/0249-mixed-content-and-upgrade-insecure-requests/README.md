# RFC 0249：Mixed Content 補完、`upgrade-insecure-requests` 與 `block-all-mixed-content`

- 開始日期：2026-12-19
- 狀態：✅ 已完成：2026-12-20（已決定的事項第 1 到 16 條，驗收與測試結果見 `progress.md`，剩餘限制見 `docs/limitations.md`）
- 路線圖：RFC 0237 的 X（`../0237-csp-and-web-security-roadmap/roadmap.md`）
- 細節：`details.md`
- 進度：`progress.md`

## 摘要

補齊 W3C Mixed Content Level 2 與 Upgrade Insecure Requests，涵蓋所有子資源請求、轉址、子 frame 導覽、表單送出與 worker，並接通 CSP 的 `upgrade-insecure-requests`、`block-all-mixed-content` 與導覽請求標頭 `Upgrade-Insecure-Requests: 1`；完成本份即達成 RFC 0237 路線圖的里程碑 M2。

核心架構照 Chromium 分邊、共用 `crates/site/src/mixed_content.rs` 模組（已決定的事項第 1 到 16 條；純 safe Rust、零新外部 crate、零 `unsafe`、零新增 `legacy_unbounded`）：

1. **子資源與 `WebSocket` 在 renderer 依 Fetch §4.1 順序執行「升級 → CSP → Mixed Content 阻擋」**，讓 `upgrade-insecure-requests` 與 Mixed Content Level 2 §4.1／§5 圖片自動升級（一般 `<img>`［含 `crossorigin` 與 `block-all-mixed-content`］與 CSS `background-image`，排除原始 IP host、已可信目標與 `<picture>`／`<img srcset>` 的 `ResourceKind::ImageSet`）發生在共用快取與既有 renderer CSP 檢查之前；`ResourceRequest` 新增 1-byte `upgrade_if_insecure: bool`，`RedirectInfo` 新增 1-byte `insecure_scheme_was_upgraded: bool`，由 `net::url_loader` 在每一跳轉址（通知 `RedirectCheck`／`ReceivedRedirect` 之前）就地升級 `http:` → `https:`（`:80` 改為預設埠），同時覆蓋 renderer 跟與 Browser 跟的所有轉址，並於 `Report-Only` CSP 評估升級前 URL（W3C UIR §3.4）；遭 Mixed Content 阻擋且帶有 `block-all-mixed-content` 政策時，同步經 `site::csp::violations_of_block_all_mixed_content` 派送 CSP 違規報告。
2. **導覽（主 frame、`<iframe>`、表單送出、`window.open`）在 Browser（`WebContents`）執行升級與 Mixed Content 檢查**，並於 `net::url_loader` 為所有 `RequestMode::Navigate` 請求（HTTP cache 查詢前）附加 `Upgrade-Insecure-Requests: 1`。
3. **分離 `prohibits_mixed_security_contexts`（祖先鏈 OR，僅加密 scheme `https:`／`wss:` 本身啟用）與 `is_web_secure_context`（祖先鏈 AND）**，並將輕量 `InsecureRequestPolicy(u8)` 納入 `PolicyContainer`、`CommitNavigation`、`SharedWorkerInit`（連同 `owner_insecure_requests_policy`）與 `dom::ExecutionContext`，將有界 `(host, port)` `UpgradeInsecureNavigationsSet` 留於 Browser `PolicyContainer` 與 `net::LoadOptions`，解決三層嵌套（`http → https → srcdoc`）漏判與跨源 OOPIF／沙箱 iframe／worker 繼承 `upgrade-insecure-requests`／`block-all-mixed-content` 的需求。

## 動機

### 現況與問題

完整盤點見 `details.md` 的「machopo 現況盤點」。主要缺口如下：

1. **Mixed Content 只擋 `WebSocket` 與 `EventSource`**：`crates/net/src/security.rs` 的 `is_mixed_content` 全庫僅兩處呼叫點（`crates/net/src/websocket.rs` 與 `crates/net/src/url_loader.rs` 僅限 `request.event_source.is_some()`）。`https:` 頁面仍可直接載入 `http:` 的 `<script>`、`<link rel="stylesheet">`、`<img>`、CSS 背景圖、`@font-face`、`fetch()`、XHR、`sendBeacon()`、`<iframe>`、`Worker`／`SharedWorker`、`importScripts()` 與表單；圖片也不自動升級為 `https:`。
2. **既有 `is_mixed_content` 漏掉中間祖先層**：目前僅比對 `(origin, top_frame_origin)`（且 `top_frame_origin` 取自序列化的 `top_frame_site`），對 `http://a.test` → `https://b.test` → `about:srcdoc`（opaque）這類三層嵌套，無法從自身與頂層判斷中間有 potentially trustworthy 祖先。另 `DedicatedWorker` 的 `Worker::effective_policy_container()` 直接沿用建立者的 `is_web_secure_context`，尚未像 `SharedWorker` 依腳本最終 URL 重算。
3. **`upgrade-insecure-requests` 與 `block-all-mixed-content` 只解析不生效**：`crates/site/src/csp.rs` 已解析 `Directive::UpgradeInsecureRequests` 與 `Directive::BlockAllMixedContent`（含 Report-Only 忽略規則與非空值警告），但尚無任何查詢、跨源 `<iframe>` 繼承、URL 升級或嚴格阻擋邏輯，也沒有對導覽請求送出 `Upgrade-Insecure-Requests: 1` 標頭。
4. **DevTools 回報缺口**：`NetErrorCode::BlockedByClient` 同時供 loopback 埠與嵌入憑證封鎖使用，`NetError::devtools_blocked_reason` 回傳 `None`（未區分 `"mixed-content"`）；被 Mixed Content 擋下或自動升級的請求也沒有輸出 console 安全訊息。

### 目標

1. 依 W3C Mixed Content Level 2 攔截所有 blockable mixed content（`<script>`、module、`modulepreload`、`<link rel="stylesheet">`、`@font-face`/`FontFace`、`fetch()`、sync/async XHR、`sendBeacon()`、`EventSource`、`WebSocket`、`Worker`/`SharedWorker` 主腳本與靜態 import、`importScripts()`、子 `<iframe>` 導覽，以及上述所有請求的轉址）。
2. 依 Mixed Content Level 2 §4.1 與 §5 自動升級 upgradeable mixed content（machopo 目前為一般 `<img>`［含 `crossorigin` 與 `block-all-mixed-content` 頁面］與 CSS `background-image`，排除非 loopback 裸 IP host、已可信目標及 `<picture>`／`<img srcset>` 的 `ResourceKind::ImageSet`，含轉址），升級失敗不退回 HTTP；當文件或 worker 啟用 `block-all-mixed-content` 且請求／子框遭 Mixed Content 阻擋時，同步經既有 CSP 違規管線送出 `effective-directive: "block-all-mixed-content"` 報告（轉址報轉址前原始 URL、跨源子框裁減為 origin）。
3. 依 W3C Upgrade Insecure Requests 實作 `upgrade-insecure-requests`（header 與 `<meta>`）：子資源與子 `<iframe>` 導覽一律將 `http:`/`ws:` 升級為 `https:`/`wss:`（`:80` 轉預設埠，非 `80` 埠保留），頂層與新分頁導覽依 `upgrade_insecure_navigations_set` 升級，轉址每一跳亦升級，且跨源 OOPIF `<iframe>`、local scheme（`about:blank`/`srcdoc`/`blob:`/`data:`）、history entry 與 `DedicatedWorker` 正確繼承；所有 HTTP(S) 導覽請求送出 `Upgrade-Insecure-Requests: 1`。
4. 嚴格遵守 Fetch §4.1 檢查順序（`upgrade-insecure-requests` → Mixed Content 自動升級 → CSP → Mixed Content 阻擋），使既有的 `upgrade-insecure-requests-reporting.https.html` 與 `report-original-url-on-mixed-content-frame.https.sub.html` 預期失敗收斂，並輸出對齊 Chromium 的 console 安全訊息與 DevTools `Network.loadingFailed` `blockedReason: "mixed-content"`。
5. 納管並收斂 WPT `mixed-content/` 與 `upgrade-insecure-requests/` 兩個目錄。

### 不在範圍內

- **machopo 尚未實作的 Web 平台資源類型**：`<audio>`、`<video>`、`<object>`、`<embed>`、`<link rel="preload">`／`prefetch`／`icon`（favicon）、CSS `@import`、Service Worker、Worklet、WebTransport（待日後新增對應資源時直接掛入同一個檢查／升級表）。
- **瀏覽器互動式 Mixed Form 警告 UI**（類似 Chrome 攔截頁讓使用者點擊「仍要送出」）：頂層不安全表單照已決定的事項第 4 條僅記 console 安全警告，不實作表單阻擋互動頁。
- **DevTools `Audits.issueAdded`（`MixedContentIssueDetails`）與 `Network.requestWillBeSent` 的 `mixedContentType` 細分**：同 RFC 0238 第 8 條，DevTools 出口以 console（`Log.entryAdded`）與 `Network.loadingFailed` 的 `blockedReason` 為主；`Audits` 與 `mixedContentType` 列入「之後的可能」。
- **HSTS（`Strict-Transport-Security`）與 HTTPS-First Mode**：已由 RFC 0237 排在路線圖範圍外。
- **SRI（Subresource Integrity）**：屬於 RFC 0248（RFC 0237 路線圖的 I，已排程；P1–P4、R、F 均已完成於 `main`）。

### 要解決的 `docs/limitations.md` 限制

- 「網路」的「Mixed Content 只檢查 `WebSocket` 和 `EventSource`：… CSP 的 `upgrade-insecure-requests`、`block-all-mixed-content` 不算」整條刪除（若有剩餘邊角限制則改寫成現行行為）。
- 「DevTools」中 `Log` 的括號註解（「Chrome 還有 mixed content、deprecation、violation……」）：拿掉 mixed content。
- 「隔離」的 CSP 限制條目中若仍列出未執行的相關項目一併核對更新。

## 設計概要

- **對網頁作者**：
  - 在 `https://` 頁面中：
    - `fetch("http://example.test/api")`、`<script src="http://example.test/a.js">`、`<link rel="stylesheet" href="http://example.test/a.css">`、`<iframe src="http://example.test/">`、`<picture>`／`<img srcset>`、`@font-face` 與 `new Worker(...)` 皆會被 Mixed Content 阻擋，console 出現 Chromium 同文錯誤訊息，請求不會以明文送出；原本指向 `https://` 但 302 轉址至 `http://` 的請求亦在轉址點被阻擋；頁面帶有 `Content-Security-Policy: block-all-mixed-content` 時同步送出 `block-all-mixed-content` CSP 違規報告（轉址報轉址前原始 URL、跨源子框裁減為 origin）。
    - 一般 `<img src="http://example.test/pic.png">`（含 `crossorigin` 屬性與啟用 `block-all-mixed-content` 的頁面）與 CSS `background-image: url("http://example.test/bg.png")` 會自動升級為 `https://example.test/...`；若目標支援 HTTPS 則正常顯示，若不支援則以載入失敗結束，絕不退回明文 HTTP。
    - 送出 `Content-Security-Policy: upgrade-insecure-requests`（HTTP header 或 `<meta>`）時，頁面及其所有子 `<iframe>`（含跨源 OOPIF 與沙箱 iframe）、`DedicatedWorker` 與 `SharedWorker`（外部腳本／靜態 import）的 `http:`/`ws:` 子資源、子框導覽與轉址，以及連往同站／已登記 `(host, port)` 的導覽與表單，都會在進入 CSP 檢查與網路層前先靜默改寫為 `https:`/`wss:`；一般導覽請求皆自動攜帶 `Upgrade-Insecure-Requests: 1`。
    - 連向 `http://localhost`、`http://*.localhost`、`http://127.0.0.1`、`http://[::1]` 屬於 potentially trustworthy URL，不會被 Mixed Content 阻擋，也不會被 `upgrade-insecure-requests` 改寫；純 `http://localhost` 與頂層 `file:` 頁面本身不啟用發起端 Mixed Content 限制。
- **對後續維護者**：
  - Mixed Content 分類、祖先安全語意、URL 升級與 console 訊息格式化全部集中在 `crates/site/src/mixed_content.rs`，`block-all-mixed-content` 報告建構在 `crates/site/src/csp.rs`，renderer、Browser 與 `net` 共用同一份規則。
  - 新增一種子資源請求時，只需走既有的請求前檢查入口（`prepare_request_url` → CSP → `mixed_content_allows_request`），轉址升級由 `ResourceRequest::upgrade_if_insecure` 在 `net::url_loader` 自動處理。

## 詳細設計

完整現況盤點、W3C 演算法對照與未採用方案比較見 `details.md`。下列架構落實已決定的事項第 1 到 16 條（含第 3 階段以 `3-3A` 修訂原 `3A` 與新增 `3-4A`）。

### 1. 共用規則層（`crates/site/src/mixed_content.rs` 與 `crates/site/src/csp.rs`）

開啟與 `crates/site/src/csp.rs` 相同的無 panic clippy lint（`unwrap_used`、`expect_used`、`indexing_slicing`、`panic`、`unreachable`）。

- **`InsecureRequestPolicy(u8)`**（`#[derive(Copy, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]`，對應 Chromium `blink::mojom::InsecureRequestPolicy`）：
  - `LEAVE_INSECURE_REQUESTS_ALONE = 0`
  - `BLOCK_ALL_MIXED_CONTENT = 1 << 0`
  - `UPGRADE_INSECURE_REQUESTS = 1 << 1`
  - 支援位元聯集（`union`），在 `crates/site/src/csp.rs` 提供 `insecure_requests_policy_of(policies: &[Policy]) -> InsecureRequestPolicy`：僅統計 `Disposition::Enforce` 的 `Directive::UpgradeInsecureRequests` 與 `Directive::BlockAllMixedContent`；`violations_of_block_all_mixed_content` 則在 Mixed Content 阻擋時對所有帶 `block-all-mixed-content` 的 policy 產出 `effective-directive: "block-all-mixed-content"` 違規（轉址報轉址前原始 URL、跨源 frame 裁減為 origin，且 `message` 留空避免與 Mixed Content console 錯誤重複）。
- **`UpgradeInsecureNavigationHost` 與 `UpgradeInsecureNavigationsSet`**：
  - 表示 W3C Upgrade Insecure Requests §3.1 的 `(host, port)` tuple 集合（將 `http:` 的 `80` 與 `https:` 的 `443` 正規化為 `None`、保留非預設埠，自 `from_url` 與 `from_origin` 抽取，讓沙箱 opaque origin iframe 亦能記錄其文件 host/port）；集合上限 `MAX_UPGRADE_INSECURE_NAVIGATIONS = 256`（超出時停止新增），僅存於 Browser `PolicyContainer` 與 `net::LoadOptions`（零多餘跨行程線材）。
- **`ResourceKind` 與 URL 升級函式**：
  - `ResourceKind` 區分 `Image`（`is_upgradeable() == true`）與 `ImageSet`（`<picture>`／`<img srcset>`，`is_upgradeable() == false`，維持 blockable）及其他全部主動資源類型。
  - `upgrade_insecure_url(url: &Url) -> Option<Url>`：將 `http:` 改為 `https:`、`ws:` 改為 `wss:`；若原本顯式指定 port `80` 則設為 `None`（走 `443` 預設埠），非 `80` 埠原樣保留（對齊 W3C Upgrade Insecure Requests §4.1 與 WPT `upgrade-insecure-requests/` 行為）；其他 scheme 或無法重寫時回傳 `None`；`downgrade_https_url_to_http` 供轉址後依 W3C UIR §3.4 重建 `Report-Only` 升級前 URL。
  - `should_autoupgrade_mixed_content(prohibits_mixed_security_contexts, kind, url)`：依 W3C Mixed Content Level 2 §4.1 與 §5（已決定的事項第 15 條 `3-3A`），在 `prohibits_mixed_security_contexts`、`kind.is_upgradeable()`、`url.scheme() == "http"`、`!is_potentially_trustworthy_url(url)` 且 `!is_ip_address_host(url)`（`Host::Ipv4`／`Host::Ipv6`）時回傳 `true`（涵蓋 `<img crossorigin>` 與 `block-all-mixed-content` 文件內的一般 `<img>`；原本第 1 階段採 `3A` 的 `no-cors` 與 `!blocks_all_mixed_content()` 限制，於第 3 階段對照規範與 12 份 `mixed-content/gen/*/*/img-tag.https.html` 實測改為現行規則）。
  - `should_upgrade_insecure_request(policy, url)` 與 `should_upgrade_top_level_navigation(set, url)`：均跳過 potentially trustworthy URL（`localhost`、`*.localhost`、`127.0.0.0/8`、`[::1]`）；前者升級子資源／`WebSocket`／子 frame 導覽，後者查 `navigations_set` 是否包含目標的 `(host, port)`。
- **Mixed Content 阻擋判定與訊息**：
  - `is_blocked_mixed_content(prohibits_mixed_security_contexts: bool, url: &Url) -> bool`：當 `prohibits_mixed_security_contexts` 且 `!site::is_potentially_trustworthy_url(url)` 時，一律阻擋（包含非 loopback 裸 IP 圖片與 `<picture>`／`<img srcset>` 因跳過自動升級後落入未升級的非可信資源，以及 `RequestDestination::Report` 的 `report-uri` POST；已決定的事項第 7、8、15 條）。
  - `prohibits_mixed_security_contexts_for_url(url: &Url) -> bool` 與 `prohibits_mixed_security_contexts_for_origin(origin: &url::Origin) -> bool`：比照 Chromium `DoesOriginSchemeRestrictMixedContent`／Blink `SchemeRegistry::ShouldTreatURLSchemeAsRestrictingMixedContent`、Firefox 與 Safari（`w3c/webappsec-mixed-content#73`），僅加密 scheme（`https:`／`wss:`）的文件或 origin 本身啟用 Mixed Content 限制；純 `http://localhost`／`http://127.0.0.1` 與頂層 `file:` 頁回傳 `false`（原本初版以 `is_potentially_trustworthy_origin` 實作，於 `browser::cross_origin_isolation::secure_context_propagates_across_ancestor_chain_sandbox_local_schemes_and_workers` 實測時發現 `http://a.localhost` 內嵌 `http://insecure.test` iframe 會被誤擋，而三家瀏覽器與 WPT `secure-contexts/` 皆僅對 `https:` 限制 Mixed Content；`http://localhost`／loopback 作為目標端仍由 `is_blocked_mixed_content` 豁免）。
  - Console 訊息格式化函式對齊 Chromium `MixedContentChecker` 原文（區分 blocked、auto-upgraded 與 mixed form warning）。

### 2. 安全狀態儲存與跨行程繼承

- **`net::PolicyContainer`**（`crates/net/src/policy_container.rs`）新增三個小型欄位：
  - `prohibits_mixed_security_contexts: bool`
  - `insecure_requests_policy: InsecureRequestPolicy`
  - `upgrade_insecure_navigations_set: Arc<[UpgradeInsecureNavigationHost]>`（空集合零配置，與 `content_security_policies: Arc<[Policy]>` 同一共享模式，不讓 `PolicyContainer` 複製昂貴）
- **Browser 端計算與繼承（`crates/browser/src/frame_tree.rs`、`web_contents.rs`、`navigation_controller.rs`）**：
  - **`prohibits_mixed_security_contexts`（祖先鏈 OR）**：
    - 在 `WebContents::commit` 中與 `is_web_secure_context` 並排計算：
      - 一般文件（非錯誤頁、非 local scheme）：`site::mixed_content::prohibits_mixed_security_contexts_for_url(&url) || parent_prohibits_mixed`（僅 `https:`／`wss:` 本身為 `true`，純 `http://localhost`／`http://127.0.0.1` 與頂層 `file:` 為 `false`）。
      - local scheme（`about:blank`/`srcdoc`/`blob:`/`data:`）：`inherited.prohibits_mixed_security_contexts || parent_prohibits_mixed`。
      - 錯誤頁：`parent_prohibits_mixed`。
    - 因為每層皆 OR `parent_prohibits_mixed`，任意深度（含 `http → https → srcdoc`）都精確反映「自己或任一祖先為加密來源（`https:`／`wss:`）」。
  - **`insecure_requests_policy` 與 `upgrade_insecure_navigations_set`（含跨源 OOPIF 繼承）**：
    - 子 `<iframe>` commit（**不論同源或跨源**）：先繼承父 frame 的 `insecure_requests_policy` 與 `upgrade_insecure_navigations_set`，再疊加自身回應 CSP（或 local scheme 繼承的 CSP）；若自身 CSP 啟用 `UPGRADE_INSECURE_REQUESTS`，自文件 URL 抽取正規化 `(host, port)`（`UpgradeInsecureNavigationHost::from_url`，故 `sandbox` opaque origin iframe 亦能正確記錄）加入集合。
    - 頂層頁與 `window.open`：不從 opener 繼承 HTTP(S) 新文件的 `upgrade-insecure-requests`（初始 `about:blank` 與 local scheme 仍隨 `PolicyContainer` 繼承）。
    - `<meta>` 動態新增 CSP（`DidAddContentSecurityPolicies`）：Browser 在 `FrameTree::add_content_security_policies` 解析完新 policy 後，同步聯集更新 `node.policy_container.insecure_requests_policy`（以及若新增 `UPGRADE_INSECURE_REQUESTS` 則自 `node.url` 抽取 `(host, port)` 加入 `upgrade_insecure_navigations_set`），並同步推入 `LoaderParams`（不新增 IPC 訊息）。
  - **Worker**：
    - `DedicatedWorker`：`Worker::for_child` 繼承建立者 `PolicyContainer` 的 `prohibits_mixed_security_contexts` 與 `insecure_requests_policy`；在 `WorkerScriptCheck::check_head` 解析完腳本回應頭後，將回應的 `insecure_requests_policy` 聯集進去，並修正 `is_web_secure_context`／`prohibits_mixed_security_contexts` 納入腳本最終 URL（`blob:` 取 `blob_maker`）。
    - `SharedWorker`：`on_script_fetched` 對 network scheme 僅套用腳本自身回應的 `insecure_requests_policy`（local scheme 用 `blob_maker`/`owner`），`prohibits_mixed_security_contexts` 依自身 URL（或 `blob_maker`/`owner`）決定，透過 `SharedWorkerInit` 傳給 worker renderer。
- **IPC 擴充（`crates/protocol/src/network.rs`、`crates/protocol/src/renderer.rs`，全有界、零 `legacy_unbounded`）**：
  - `ResourceRequest` 新增 `pub upgrade_if_insecure: bool`；`RedirectInfo` 新增 `pub insecure_scheme_was_upgraded: bool`（1 byte，對應 Chromium `net::RedirectInfo::insecure_scheme_was_upgraded`，供轉址後依 W3C UIR §3.4 重建 pre-upgrade URL 進行 `Report-Only` CSP 檢查）。
  - `NetErrorCode` 新增 `BlockedByMixedContent`（`name() => "ERR_BLOCKED_BY_CLIENT"`，`devtools_blocked_reason() => Some("mixed-content")`）。
  - `CommitNavigation` 新增 `prohibits_mixed_security_contexts: bool` 與 `insecure_requests_policy: InsecureRequestPolicy`（`upgrade_insecure_navigations_set` 僅存在 Browser `PolicyContainer` 與 `net::LoadOptions`：原規劃同步至 `CommitNavigation` 與 `DocumentData`，但實作時確認所有 HTTP(S) 導覽與 `CreateNewWindow` 皆在 Browser 端執行，且 `<meta>` 更新循 `DidAddContentSecurityPolicies` FIFO 送達 Browser，故不新增無用 IPC 欄位與 renderer 鏡像狀態）。
  - `SharedWorkerInit` 新增 `prohibits_mixed_security_contexts: bool`、`insecure_requests_policy: InsecureRequestPolicy` 與 `owner_insecure_requests_policy: InsecureRequestPolicy`（供 `OutsideCsp` 在抓取 module `SharedWorker` 靜態 import 時遵守建立者的 `upgrade-insecure-requests`）。
- **Renderer 端狀態（`crates/dom/src/lib.rs`、`execution_context.rs`、`worker_global.rs`、`dom_api/src/frame_ops.rs`、`renderer/src/render_thread/documents.rs`、`worker_thread.rs`）**：
  - `DocumentData`（文件）與 `WorkerGlobalScope`（worker）各自持有 `prohibits_mixed_security_contexts: Cell<bool>` 與 `insecure_requests_policy`（`Cell<InsecureRequestPolicy>`／`LocalExternal<Cell<InsecureRequestPolicy>>`），並透過 `ExecutionContext` 存取介面（`context_prohibits_mixed_security_contexts`、`context_insecure_requests_policy`）統一讀取。
  - 同行程初始 `about:blank`、Remote→Local swap、`window.open` 初始 `about:blank` 與 `javascript:` URL 均比照既有 `is_secure_context`／CSP 路徑繼承上述欄位；`<meta>` 在 `dom/src/csp.rs` 解析完即時更新文件自身的 `insecure_requests_policy`。

### 3. 請求、轉址與導覽的檢查與升級管線

#### 3.1 Renderer 端所有子資源與 `WebSocket` 出發點

在 `crates/dom/src/csp.rs` 提供統一的請求前入口（`prepare_request_url`、`csp_allows_request`、`mixed_content_allows_request`），照 Fetch §4.1 順序執行：

1. **`upgrade-insecure-requests` 升級**：若 `should_upgrade_insecure_request` 成立，改寫 URL（`http:`→`https:`、`ws:`→`wss:`）、記錄 `pre_upgrade_url` 並設 `upgrade_if_insecure = true`（即使目標原為 `https:` 仍立起 `upgrade_if_insecure = true`，確保後續轉址亦升級）。
2. **Mixed Content 自動升級**：若未於步驟 1 升級且 `should_autoupgrade_mixed_content` 成立（`ResourceKind::Image`，排除 `ResourceKind::ImageSet`），改寫 URL（`http:`→`https:`）、設 `upgrade_if_insecure = true`，寫入 `ConsoleNote`（`ConsoleSource::Security`, `ConsoleLevel::Warning`）。
3. **既有 CSP 檢查**：以**升級後的 URL**（與可選 `pre_upgrade_url` 供 `Report-Only` 評估）呼叫 `csp_allows_request`（確保 `img-src https:` 放行升級後的圖、`Report-Only` 報告升級前 URL）。
4. **Mixed Content 阻擋檢查**：以升級後的 URL 執行 `mixed_content_allows_request`；若阻擋則寫入 `ConsoleNote`（`ConsoleSource::Security`, `ConsoleLevel::Error`）、於政策含 `block-all-mixed-content` 時同步派送對應 CSP 違規報告（轉址報轉址前原始 URL），並拒絕請求走各資源既有之非同步／同步失敗路徑（`RefusalReason::MixedContent`／`BlockedByMixedContent`），**不查共用快取、不送 IPC**。

涵蓋 `details.md` 盤點出的全部出發點：
- `<img>`（`ResourceKind::Image`）、`<picture>`／`<img srcset>`（`ResourceKind::ImageSet`，含同步快取命中捷徑 `cached_image_for_kind` 與 microtask `fetch_request`）
- CSS `background-image` / `image-set()`（`FrameView::collect_style_background_images` → `background_image_with_policy`，在共用 image cache 之前）
- `<script>`（classic、wasm、module、靜態 `import`、動態 `import()`）與 `<link rel="modulepreload">`
- `<link rel="stylesheet">`
- `@font-face` 與 `new FontFace()`（在 `WebFontStore` 查詢共用快取前，依 `FrameView` 同步過來的 `prohibits_mixed_security_contexts` 與 `insecure_requests_policy` 升級／阻擋）
- `fetch()`、async／sync `XMLHttpRequest`、`navigator.sendBeacon()`、`report-uri`（視為 blockable）
- `EventSource`、`WebSocket`（`ws:`→`wss:` 在 CSP 檢查前升級；保留 `net::websocket` 的 Mixed Content 兜底檢查並改用 `prohibits_mixed_security_contexts`）
- `new Worker`、`new SharedWorker`、worker 內的 `importScripts()`、worker 內靜態/動態 module import（含 `SharedWorker` `OutsideCsp` 接收 `owner_insecure_requests_policy`）、worker 內 `fetch()`/XHR/`EventSource`/`WebSocket`/巢狀 `Worker`

#### 3.2 `net::url_loader` 與轉址每一跳

- **Browser `check_request`（`crates/browser/src/render_process_host.rs`）**：
  - 檢查 `params.policy_container.insecure_requests_policy.contains(UPGRADE_INSECURE_REQUESTS)`：若 Browser 端已啟用，強制將 `request.upgrade_if_insecure = true`（同時允許 renderer 因 `<meta>` 或圖片自動升級而傳來的 `true`，只加嚴不放寬）。
  - 把 `prohibits_mixed_security_contexts` 與 `insecure_requests_policy` 帶入 `LoadOptions`（行程內不跨 IPC）供 Browser 跟隨轉址檢查使用。
- **`net::url_loader::load`（`crates/net/src/url_loader.rs`）**：
  - **導覽標頭**：對 `request.mode == RequestMode::Navigate`（HTTP(S) 每個 hop），在 `http_cache::transaction::send` 之前（與 `Sec-Fetch-*` 並排）若未自訂則附加 `Upgrade-Insecure-Requests: 1`。
  - **轉址升級**：在 `redirect_target(&url, &raw)` 產出 `Some(next)` 後、呼叫 `cors.redirect`／`redirects.check(&next)`／`redirects.wait_at` **之前**，若 `request.upgrade_if_insecure` 且 `next.scheme() == "http"`，呼叫 `site::mixed_content::upgrade_insecure_url(&next)` 就地改寫 `next`（與 Chromium `URLRequestJob::IsRedirectResponse` 同位置）。
  - **轉址 Mixed Content 阻擋**：
    - Renderer 跟隨的轉址（`AtRedirects::Wait`）：`render_thread.rs`（`did_receive_redirect`）與 `worker_thread.rs`（`worker_redirect_received`／`load_with_timeout`）在現有 CSP redirect 檢查之後檢查 `is_blocked_mixed_content`；拒絕則送 `CancelResource` 並注入 `NetErrorCode::BlockedByMixedContent` + `ConsoleNote`。
    - Browser 自行跟隨的轉址（sync XHR、`EventSource`、worker 主腳本、detached keepalive）：`RedirectCheck` 負責 CSP（帶入 `pre_upgrade: Option<&Url>` 供 `Report-Only` 評估），Mixed Content 阻擋則統一於 `net::url_loader` 每跳迴圈頂端由 `is_mixed_content_for_context`（及 `EventSource` 的 `check_event_source_security`）執行，拒絕時一律回傳 `NetErrorCode::BlockedByMixedContent`。

#### 3.3 Browser 端導覽（`crates/browser/src/web_contents.rs`）

- **`WebContents::start_navigation` 與 `on_navigation_redirected`**：
  1. **導覽升級**（早於 `check_navigation_csp`）：
     - 子 `<iframe>` 導覽：依 parent（或目標 frame 繼承鏈）的 `insecure_requests_policy` 判斷 `UPGRADE_INSECURE_REQUESTS`；啟用時將目標 URL 升級並設 `request.upgrade_if_insecure = true`。
     - 頂層／新分頁導覽（含表單送出與 `CreateNewWindow`）：依發起者的 `upgrade_insecure_navigations_set` 判斷目標 `(host, port)` 是否在集合內；命中則升級（轉址每一跳亦重查 `upgrade_insecure_navigations_set`）。
  2. **既有導覽 CSP 檢查**（`frame-src`、`form-action`）：看到已升級的 URL。
  3. **導覽 Mixed Content 檢查**（對應 Chromium `MixedContentNavigationThrottle`）：
     - 子 `<iframe>` 導覽：若 `parent.policy_container.prohibits_mixed_security_contexts` 且目標 URL 非 potentially trustworthy（排除 `about:blank`/`about:srcdoc`/`data:`/`blob:https:` 等本身即 trustworthy 者），則以 `NetErrorCode::BlockedByMixedContent` 拒絕、送出 console 安全訊息並 commit 錯誤頁（同 `frame-ancestors`／`frame-src` 流程）。
     - 表單送出：照已決定的事項第 4 條（`4A`），送往子 `<iframe>` 由子框檢查擋下；頂層與新分頁送出安全 console warning 而不強制硬擋。
  - **回應階段**：因轉址已在 `net` 升級且 `on_navigation_redirected` 已檢過每一跳，不需在 `commit_response` 重複檢查（同 RFC 0239 第 11 條結論）。

### 測試

- **測試與驗收結果**：完整單元、整合、DevTools、WPT（`mixed-content/` 388 檔、`upgrade-insecure-requests/` 197 檔與既有 CSP／WebSocket／secure-contexts 套件）與三階段共 46/46 突變測試結果見 `progress.md`。

### 分階段

已決定的事項第 6 條（`5A`，分 3 階段推進）：

1. **第 1 階段 — 共用底座與 Mixed Content 補完（含圖片自動升級與 `block-all-mixed-content`）**：`site` 新增 `mixed_content` 模組、`prohibits_mixed_security_contexts`（祖先鏈 OR）與 `BLOCK_ALL_MIXED_CONTENT` 跨行程繼承、`ResourceRequest::upgrade_if_insecure` 與 `NetErrorCode::BlockedByMixedContent`、`net` 轉址升級與統一 Mixed Content 阻擋、renderer 全請求出發點與轉址檢查、Browser 子框導覽阻擋與頂層表單警告；單元／整合／DevTools 測試與 mutation test。
2. **第 2 階段 — `upgrade-insecure-requests` 完整實作**：`UpgradeInsecureNavigationsSet` 與跨源 OOPIF／`<meta>`／local scheme／history／worker 繼承、renderer 與 Browser 導覽升級（早於 CSP）、`Upgrade-Insecure-Requests: 1` 導覽請求標頭、既有 2 份 CSP WPT 轉綠、整合測試與 mutation test。
3. **第 3 階段 — WPT 整目錄納管（`mixed-content/`、`upgrade-insecure-requests/`）與收尾**：納管兩目錄並針對實測邊角修補、更新 `docs/` 與 crate README、完成 M2 里程碑收斂與 mutation test。

## 缺點

- **每個子資源請求出發點多一次安全上下文判斷**：無 `upgrade-insecure-requests` 且 `!prohibits_mixed_security_contexts` 的一般 `http:` 頁面僅讀一個 `bool` 與一個 `u8` 旗標即跳過（O(1)），幾乎零開銷；`https:` 頁面則多一次 URL scheme／trustworthy 檢查。
- **跨行程訊息略增**：`CommitNavigation` 多 `prohibits_mixed_security_contexts`（1 B）與 `insecure_requests_policy`（1 B）；`ResourceRequest` 多 `upgrade_if_insecure`（1 B）；`RedirectInfo` 多 `insecure_scheme_was_upgraded`（1 B）。`upgrade_insecure_navigations_set` 僅留於 Browser／`net` 端（絕大多數頁面為空、只佔空 `Arc` 切片，最多 256 筆有界），零額外 IPC 開銷。
- **圖片自動升級失敗不退回 HTTP**：HTTPS 頁面若內嵌僅支援 HTTP 的舊網站圖片會破圖（與 Chrome／Firefox／Safari 現行行為一致）。
- **尚未實作的資源類型留待後續**：`<audio>`／`<video>`／`<object>`／Service Worker 等在 WPT `mixed-content/` 中仍須保留最小 `.ini` 預期。

## 理由和其他做法

完整選項比較表見 `details.md` 的「設計選項完整比較」。核心取捨摘要：

- **不選全放 Browser／`net`（`1B`）**：子資源 CSP 已在 renderer 執行，若升級延到 Browser 才做，`upgrade-insecure-requests` 會被 renderer 的 CSP 先誤擋，且無法攔截 renderer 內的共用圖片／字型快取命中。
- **不選複用 `is_web_secure_context` 或現場掃 `content_security_policies`（`2B`）**：`is_web_secure_context` 是祖先鏈 AND（誤放 `http:` 主頁內 `https:` iframe 的 mixed content），且跨源 OOPIF 不能繼承父頁整份 CSP 清單，必須獨立攜帶 `insecure_requests_policy` 與 `upgrade_insecure_navigations_set`。
- **不選跳過圖片自動升級（`3B`）**：違背 Mixed Content Level 2、三家瀏覽器現行行為與 RFC 0237 路線圖目標，且 WPT `mixed-content/` 大量 `img-tag` 測試會失敗。
- **不選頂層 mixed form 硬擋（`4B`）或不送 `Upgrade-Insecure-Requests: 1`（`4D`）**：前者與三家預設行為不同，後者會讓 WPT 標頭測試失敗且實作成本僅數行。

## 先例

詳見 `details.md` 的「規範與瀏覽器對照」：

- **Chromium**：
  - `third_party/blink/renderer/core/loader/mixed_content_checker.cc`（`UpgradeInsecureRequest`、`ShouldAutoupgrade`、`ShouldBlockFetch`、`IsMixedFormAction`）：子資源在 Blink 先依 `InsecureRequestPolicy` 升級、再 autoupgrade（排除 IP host 與 `imageset`）、再 CSP、再阻擋。
  - `net/url_request/url_request.h` 與 `net/url_request/url_request_job.cc`（`upgrade_if_insecure_`、`IsRedirectResponse`）：在 network stack 轉址時依 `upgrade_if_insecure` 直接把 `http:` Location 升級成 `https:`。
  - `content/browser/renderer_host/navigation_request.cc` 與 `mixed_content_navigation_throttle.cc`：導覽自動附掛 `Upgrade-Insecure-Requests: 1`，在 Browser 端升級與攔截子 frame Mixed Content。
  - `PolicyContainerPolicies`／`FrameReplicationState` 跨行程同步 `insecure_request_policy` 與 `insecure_navigations_set`。
- **Firefox / WebKit**：
  - Firefox 以 `nsILoadInfo` 旗標在 channel 層處理升級與轉址升級；WebKit 在 WebContent 與 Network process 各做升級。三家皆實施 Mixed Content Level 2 圖片自動升級（失敗不退回 HTTP）、跨源 iframe 繼承 `upgrade-insecure-requests` 與導覽附掛 `Upgrade-Insecure-Requests: 1`。

## 已決定的事項

沿用 RFC 0237 已決定的事項第 2、3、4 條（範圍包含 Mixed Content 補完、`upgrade-insecure-requests`、`block-all-mixed-content`；子資源檢查在 renderer、導覽檢查在 Browser）。

以下於 **2026-12-19** 逐條確認：

1. **`1A` — 檢查與升級照 Chromium 分邊，並以 `ResourceRequest::upgrade_if_insecure` 讓 `net::url_loader` 統一對所有轉址升級**：
   - 子資源與 `WebSocket` 在 renderer 出發點（共用圖片／字型快取與既有 CSP 檢查之前）依 Fetch §4.1 順序執行「`upgrade-insecure-requests` 升級 → Mixed Content 自動升級 → CSP 檢查 → Mixed Content 阻擋」；`ResourceRequest` 新增 1-byte `upgrade_if_insecure: bool`（Browser 在 `check_request` 依 `PolicyContainer` 只加嚴不放寬），由 `net::url_loader` 在轉址通知 `RedirectCheck`／`ReceivedRedirect` 前就地升級 `http:` → `https:`（`:80` 改預設埠）；導覽升級與阻擋在 Browser（`WebContents`）；Browser 自行跟隨的轉址由 Browser／`net` 擋 Mixed Content；純判定與升級邏輯集中於 `site`。
   - 理由：嚴格遵守 Fetch §4.1 順序（避免 `upgrade-insecure-requests` 被既有 renderer CSP 提前誤擋）、攔截於 renderer 共用快取前、無政策頁面 O(1) 早退，且與 Chromium 架構一致。
   - 不選 `1B`（全放 Browser／`net`）：與既有 renderer CSP 順序衝突（WPT `upgrade-insecure-requests-reporting.https.html` 必敗），且漏過 renderer 共用圖片／字型快取。
2. **`2A` — `site` 新增 `mixed_content` 模組定義 `InsecureRequestPolicy(u8)` 與有界 `UpgradeInsecureNavigationsSet`，連同 `prohibits_mixed_security_contexts: bool` 納入 `PolicyContainer`、`CommitNavigation`、`SharedWorkerInit` 與 `dom`**（第 2 階段實作確認所有 HTTP(S) 導覽與 `CreateNewWindow` 皆在 Browser 執行，故 `UpgradeInsecureNavigationsSet` 僅留於 Browser `PolicyContainer` 與 `net::LoadOptions`，不於 `CommitNavigation` 新增多餘欄位）：
   - `prohibits_mixed_security_contexts` 為祖先鏈 OR（`self_trustworthy || parent_prohibits_mixed`），與祖先鏈 AND 的 `is_web_secure_context` 分離；`UpgradeInsecureNavigationsSet` 採顯式有界 `(host, port)` 集合（上限 256 筆、host 上限 255 bytes，`Arc` 共享、空集合零配置，跨行程實作 `MaxWireLen`、零 `legacy_unbounded`）；支援跨源 OOPIF 繼承與 `<meta>` 沿用既有 `DidAddContentSecurityPolicies` 同步更新（零新 IPC 訊息），並同步修正 `DedicatedWorker` 的 `Worker::effective_policy_container()` 納入主腳本最終 URL。
   - 理由：修正三層嵌套（`http → https → srcdoc`）漏判，且跨源 OOPIF 不能繼承父頁整份 CSP 清單，必須獨立攜帶 `insecure_requests_policy` 與 `upgrade_insecure_navigations_set`；顯式 `(host, port)` 較 Chromium 的 `u32` host hash 無雜湊碰撞並直接貼合 W3C 規範。
   - 不選 `2B`（沿用 `is_web_secure_context` 與現場掃描 `content_security_policies`）：誤放 `http → https` 嵌套，且無法讓跨源 OOPIF 繼承 `upgrade-insecure-requests`。
3. **`3A` — 完整實作 Mixed Content Level 2 圖片自動升級，並以 `block-all-mixed-content` 嚴格阻擋**：
   - 對 `prohibits_mixed_security_contexts == true`、`destination == Image && mode == NoCors`、目標為非 potentially trustworthy 的 `http:`、host 非 IP 位址且未設 `BLOCK_ALL_MIXED_CONTENT` 的請求自動升級為 `https:`（`:80` 轉預設埠、非 `80` 埠保留），立起 `upgrade_if_insecure = true`，失敗絕不退回 HTTP；`<img crossorigin>`（`Cors`）不自動升級直接阻擋；啟用 `block-all-mixed-content` 時關閉自動升級改為直接阻擋（若同時設 `upgrade-insecure-requests` 則前者優先）。
   - 理由：對齊 Mixed Content Level 2、Chrome／Firefox／Safari 現行行為與 RFC 0237 目標，覆蓋 WPT `mixed-content/` 的 `img-tag` autoupgrade 與 `opt-in-blocks` 測試。
   - 不選 `3B`（不做自動升級）：大批 `mixed-content/` WPT 失敗且與三家現行行為背離。
4. **`4A` — Mixed Form 有 `upgrade-insecure-requests` 時依導覽規則升級，送往子 `<iframe>` 由子框阻擋，頂層與新分頁僅記 console 安全警告不強制硬擋**：
   - 不實作瀏覽器互動式表單確認頁（列於「之後的可能」）。
   - 理由：對齊 Chromium（`MixedContentChecker::IsMixedFormAction`）、Firefox、WebKit 預設不無條件靜默硬擋頂層不安全表單的行為，避免破壞既有網站與自動化流程。
   - 不選 `4B`（頂層一律硬擋）：比三家預設更嚴，可能破壞既有網站與 WPT 預期。
5. **`4C` — 在 `net::url_loader` 對所有 HTTP(S) `RequestMode::Navigate` 請求（HTTP cache 查詢前）一律附加 `Upgrade-Insecure-Requests: 1`**：
   - 作者未自訂時附加；子資源與 CORS preflight 不附加；置於 cache 查詢前使 HTTP cache `Vary` 自動生效。
   - 理由：對齊 W3C Upgrade Insecure Requests §3.1 與 Chromium `navigation_request.cc`，僅數行程式即可通過 WPT 標頭測試。
   - 不選 `4D`（不送該標頭）：違反規範 §3.1，WPT 標頭測試失敗。
6. **`5A` — 新增 `NetErrorCode::BlockedByMixedContent`（`ERR_BLOCKED_BY_CLIENT` + DevTools `blockedReason: "mixed-content"`），並分 3 階段推進**：
   - 第 1 階段：底座＋Mixed Content 補完（含圖片自動升級與 `block-all-mixed-content`）；第 2 階段：`upgrade-insecure-requests` 完整實作與 `Upgrade-Insecure-Requests: 1`；第 3 階段：納管 `mixed-content/` 與 `upgrade-insecure-requests/` WPT 並收尾達成 M2。
   - 理由：獨立 `NetErrorCode` 變體可讓 DevTools 精確回報 `"mixed-content"` 而不誤標共用 `BlockedByClient` 的 loopback port／embedded credentials 封鎖且零欄位膨脹；分 3 階段使每段審查與 mutation test 範圍適中，且兩項功能到位後於第 3 階段一次納管 WPT 不必反覆修改暫時性 `.ini`。
   - 不選 `5B`（併為 2 階段）：第 1 階段同時跨 8 個 crate 與大量導覽／繼承邏輯，單次審查與突變範圍過大。

- **`1-1A`、`1-2A`、`1-3A`（2026-12-20，第 1 階段確認）**：
  7. **`1-1A` — 非 loopback 裸 IP 圖片不自動升級後直接阻擋，且僅加密 scheme（`https:`／`wss:`）啟用 `prohibits_mixed_security_contexts`**：對齊 Mixed Content Level 2 §4.2–4.3、Chromium `DoesOriginSchemeRestrictMixedContent`、Firefox 與 WebKit（`w3c/webappsec-mixed-content#73`）：本機 `file:` HTML 與純 `http://localhost`／`http://127.0.0.1` 頁面不阻擋內嵌 `http:` 資源，`https:` 頁面內的 `127.0.0.1`／`[::1]`／`localhost` 目標仍視為 potentially trustworthy 豁免（排除 `1-1B`）。
  8. **`1-2A` — `block-all-mixed-content` 僅於 Enforce policy 生效，且 `report-uri` POST 視為 blockable 受 Mixed Content 阻擋**（圖片自動升級部分於第 3 階段由第 15 條 `3-3A` 改為依 Mixed Content Level 2 §5 維持一般 `<img>` 自動升級，並由第 16 條 `3-4A` 補上 `block-all-mixed-content` CSP 違規回報）：Report-Only 的 `block-all-mixed-content` 維持解析不報錯、不阻擋；`report-uri`（`RequestDestination::Report`）在 `prohibits_mixed_security_contexts` 且目標非可信 `http:` 時阻擋（對齊 Fetch §4.1 與 Chromium；排除 `1-2B`）。
  9. **`1-3A` — `RendererMsg::AddMessageToConsole` 擴充 1-byte `ConsoleMessageSource`（`Other`／`Security`）**：Browser 側擋下子框 Mixed Content（送給 parent）與頂層 Mixed Form 警告（送給 initiator）傳 `Security`，既有 `X-Frame-Options` 等維持 `Other`（不破壞既有 `devtools_log` 預期），讓兩端 Mixed Content 在 DevTools `Log.entryAdded` 統一為 `"source": "security"`（排除 `1-3B`）。

- **`2-1A`、`2-2A`、`2-3A`（2026-12-20，第 2 階段確認）**：
  10. **`2-1A` — `upgrade-insecure-requests` 跳過 potentially trustworthy URL（`http://localhost`、`*.localhost`、`127.0.0.0/8`、`[::1]` 與對應 `ws:`）**：對齊 W3C Upgrade Insecure Requests §4.1 步驟 3 與 Chromium，避免本機無憑證開發伺服器遭強制升級（排除 `2-1B`）。
  11. **`2-2A` — `UpgradeInsecureNavigationsSet` 以 `(host: String, port: Option<u16>)` 儲存並將 `http:` 的 `80` 與 `https:` 的 `443` 一律正規化為 `None`**：對齊 W3C §3.1 `(host, port)` tuple，保留非預設埠（如 WPT `:8443`）避免不同埠誤配對，上限 256 筆（超出不再新增、不 panic；排除 `2-2B`）。
  12. **`2-3A` — 動態 `<meta http-equiv="Content-Security-Policy" content="upgrade-insecure-requests">` 僅作用於父頁本身與之後新建／新導覽的子 frame，不對已 commit 的既存跨源 OOPIF 回溯推播**：對齊 W3C §3.1、Chromium 與第 1 階段 `<meta> block-all-mixed-content` 做法，沿用既有 `DidAddContentSecurityPolicies` 零新 IPC（排除 `2-3B`）。

- **`3-1A`、`3-2A`、`3-3A`、`3-4A`（2026-12-20，第 3 階段確認）**：
  13. **`3-1A` — 整目錄納管 `mixed-content/` 與 `upgrade-insecure-requests/`，僅對尚未實作的平台功能保留最小 `.ini`／`__dir__.ini`**：於 `tests/wpt/include.txt` 整目錄加入兩者，針對實測發現的實作缺漏優先修補，對尚未實作元素／API（`<audio>`／`<video>`／`<object>`／`<embed>`／Service Worker／Worklet／`<link rel="prefetch">`／CSS `@import` 等）標註最小預期與原因，比照 `content-security-policy/` 慣例（排除 `3-1B`）。
  14. **`3-2A` — 第 3 階段修補完實測邊角後，一併完成 RFC 0249 收尾（刪暫存 `mutate-*.toml`、改寫 RFC 狀態為「已完成」、更新 `rfcs/README.md` 與 RFC 0237 路線圖）並交審核後再決定 merge**（排除 `3-2B`）。
  15. **`3-3A` — 調整圖片自動升級對齊 W3C Mixed Content Level 2 §4.1／§5 與 Chromium／Firefox 現行行為（修訂第 3 條 `3A`）**：移除 `should_autoupgrade_mixed_content` 的 `no-cors` 與 `!blocks_all_mixed_content()` 限制（讓 `<img crossorigin>` 與 `block-all-mixed-content` 頁面內一般 `<img>` 亦自動升級），並新增 `ResourceKind::ImageSet` 讓 `<picture>`／`<img srcset>` 維持 blockable 不自動升級；使全部 12 份 `mixed-content/gen/*/*/img-tag.https.html` 與 `mixed-content-cors.https.sub.html` 圖片 subtest 轉綠，僅 3 份上游舊測試 `upgrade-insecure-requests/gen/*/unset/img-tag.https.html` 比照 Chromium 留 `.ini`（排除 `3-3B`、`3-3C`）。
  16. **`3-4A` — 補齊 `block-all-mixed-content` 的 CSP 違規報告（`report-uri`／`report-to`／`securitypolicyviolation`）**：於 `site::csp` 新增 `violations_of_block_all_mixed_content`，在 Browser 子框與 renderer 子資源因 Mixed Content 遭阻擋且政策含 `block-all-mixed-content` 時，走既有 CSP 違規管線送出 `effective-directive: "block-all-mixed-content"` 報告（轉址時依 CSP3 報轉址前原始 URL），移除 `report-original-url-on-mixed-content-frame.https.sub.html.ini`（排除 `3-4B`）。

## 待決定

無（大設計選擇與三階段細部選擇皆已確認並實作完成，見「已決定的事項」第 1 到 16 條）。

## 之後的可能

- **新增媒體／嵌入元素後的升級與阻擋**：實作 `<audio>`、`<video>`、`<object>`、`<embed>`、`<link rel="preload">`／`prefetch`／favicon、CSS `@import`、Service Worker 時，直接加入 `site` 的 Mixed Content 目的地分類表。
- **DevTools `Audits.issueAdded`（`MixedContentIssueDetails`）與 `Network.requestWillBeSent` `mixedContentType`**：待 machopo 建立 `Audits` domain 時一併補上。
- **瀏覽器視窗的 Mixed Form 確認頁與安全鎖頭指示器**：於 `crates/shell` UI 顯示連線安全性與不安全表單提交提示。
- **HSTS（`Strict-Transport-Security`）與 HTTPS-First Mode**：獨立於 CSP 路線圖的網路層安全功能。

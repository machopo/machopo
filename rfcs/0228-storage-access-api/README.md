# RFC 0228：Storage Access API 與第三方 Cookie 授權例外

- 開始日期：2026-12-17
- 狀態：✅ 已完成：2026-12-17（驗收與實測結果見 [progress.md](progress.md)）
- 細節：無

## 摘要

實作 W3C Storage Access API（`Document.prototype.hasStorageAccess()` 與 `Document.prototype.requestStorageAccess()`，僅對 JS 暴露）與 Storage Access HTTP Headers（`Sec-Fetch-Storage-Access` 請求標頭：`none` / `inactive` / `active`，及 `Activate-Storage-Access` 回應標頭：`load` / `retry`），讓被預設第三方 Cookie 封鎖阻擋的跨站 SSO、嵌入登入、付款或留言 iframe 在經使用者明確同意後存取自身站台的未分區 `SameSite=None; Secure` Cookie。跨站首次授權透過網址列右側浮動權限氣泡（重用既有 popup blocker 氣泡架構，橫式／側邊欄與深淺色通用）明確詢問使用者「允許／拒絕」，不靜默自動放行陌生第三方；授權以雙 schemeful site 鍵 `(embedded_site, top_level_site)` 持久化於既有 `ContentSettings` SQLite（schema v2，允許帶 30 天效期、拒絕持久化至手動變更）。`net` 定義零依賴的唯讀 `StorageAccessPolicy` trait 由 `browser::ContentSettings` 實作注入，於每一請求跳（含 redirect）即時檢查並與 HTTP cache `Vary` 聯動；Browser 權威維護 per-document `has_storage_access`（涵蓋本文件同站請求與 `document.cookie`、同源自身導覽與新建 Dedicated Worker，兄弟／子 iframe 不自動繼承，`A → B → A` 維持第三方語意）。自動化層同步補齊 `Machopo.setStorageAccessPermission` 與 `machopodriver` 的標準 WebDriver `POST /session/{sessionId}/permissions`（支援 `"storage-access"`），直接納管 WPT `storage-access-api/` 核心測試集。

## 動機

現況（2026-12-17，`main`）：

- machopo 已具備完整的 Cookie 協定（[RFC 0107](../0107-storage-key-web-storage-cookies/README.md)、[RFC 0221](../0221-cookie-protocol-and-clear-site-data/README.md)）與作業系統金鑰庫靜態加密（[RFC 0226](../0226-cookie-encryption-os-crypt/README.md)），並照現代隱私模型預設封鎖所有未標 `Partitioned` 的第三方 Cookie（[docs/limitations.md](../../docs/limitations.md)「網路」→ Cookie）。
- 然而目前沒有任何跨站 Cookie 授權例外機制：凡是仰賴跨站 iframe 讀回登入狀態的網站（例如第三方 SSO、內嵌帳號登入元件、付款驗證頁與留言外掛），在 `document.hasStorageAccess()` / `document.requestStorageAccess()` 缺席的情況下均無法運作。
- 同時，Fetch Metadata 尚缺 `Sec-Fetch-Storage-Access`（[docs/limitations.md](../../docs/limitations.md)「網路」→ Fetch Metadata），導致支援 Storage Access Headers 的身分提供者無法在已有授權時直接透過 `Activate-Storage-Access: load` 或 `retry` 恢復登入態。
- machopo 已有良好的底層積木可直接複用：`protocol::sandbox::SandboxFlags::STORAGE_ACCESS_BY_USER_ACTIVATION` 已解析完成、`ContentSettings` 已有記憶體 `RwLock` 與背景 SQLite 執行緒、`shell` 已有 `Omnibox` 右側圖示與 `Position::Absolute` 浮動氣泡機制（[RFC 0149](../0149-popup-blocker-ui/README.md)）。

### 目標

1. **核心 W3C Storage Access API（僅對 JS 暴露）**：
   - 於 `Document.prototype` 新增 `hasStorageAccess(): Promise<boolean>` 與 `requestStorageAccess(): Promise<undefined>`（不擴充 `dom_wasm` WIT）。
   - 依 W3C 規範檢核 fully active、安全上下文（`isSecureContext`）、非 opaque tuple origin、sandbox 旗標（`allow-storage-access-by-user-activation`）與 transient user activation。
2. **Storage Access HTTP Headers**：
   - `net` 依每跳授權狀態對可信網址的第三方 `credentials: include` 請求附掛 `Sec-Fetch-Storage-Access: none | inactive | active`，並納入 HTTP cache `Vary` 比對；
   - 支援回應標頭 `Activate-Storage-Access: retry; allowed-origin="<origin>"`（或 `*`）於 `net` 內單次以 `active` 重試（跨站轉址清除），及 iframe 導覽的 `Activate-Storage-Access: load` 於 Browser commit 時自動啟用該文件的 `has_storage_access`。
3. **顯式權限氣泡與 `ContentSettings` v2 持久化**：
   - 擴充 `crates/browser/src/content_settings.rs` 至 schema v2（`storage_access_grants` 表，雙 schemeful site 鍵 `(embedded_site, top_level_site)`，Allow 30 天過期、Deny 持久化至手動變更），並實作 `net::StorageAccessPolicy` 注入 `NetworkContextParams`。
   - 於 `crates/shell` 新增網址列右側 Storage Access 圖示與浮動授權氣泡（橫式／側邊欄、Light／Dark），提供跨站首次請求的「允許／拒絕」提示與已決定站台的檢視／撤銷切換。
4. **Browser 權威狀態機與繼承語意**：
   - 零新增 `unsafe`、零新增外部 crate、零新增 `GcObject`、零新增 `#[wire_len(legacy_unbounded)]`。
   - Browser 權威維護 per-document `has_storage_access`（`FrameHost` ＋ `IoThreadHost` `LoaderParams`），涵蓋本文件同站請求與 `document.cookie`／`navigator.cookieEnabled`、同源自身導覽／重新整理與新建 Dedicated Worker；兄弟／子 iframe 不自動繼承；`A → B → A` 維持第三方語意且僅放行 `SameSite=None; Secure` 未分區 Cookie。
5. **自動化、WebDriver 與 WPT 納管**：
   - 新增 `Machopo.setStorageAccessPermission` 與 `machopodriver` 標準 WebDriver 路由 `POST /session/{sessionId}/permissions`（支援 `"storage-access"`），於 `wptrunner_machopo` 隨每則測試重置權限，並納管官方 WPT `storage-access-api/` 核心測試與新增視窗情境測試。

### 不在範圍內

- **Storage Access Beyond Cookies（`requestStorageAccess({ localStorage, indexedDB, broadcastChannel, ... })` 與 `StorageAccessHandle`）**：屬 Chromium 擴充，涉及跨分區 Storage／IDB／Blob 控制代碼，留待日後另開 RFC。
- **通用 `navigator.permissions`（Permissions API）**：包含 `navigator.permissions.query({ name: 'storage-access' })` 與 `PermissionStatus.onchange`，待日後建立統一 Permissions API 時另開 RFC（WPT `storage-access-api/` 中依賴 `navigator.permissions.query` 的少數子測試於 metadata `.ini` 明確註記）。
- **隱式自動放行（Implicit Grant，如 Chrome 早期前 5 站免問）或 Related Website Sets（First-Party Sets）**：本 RFC 採顯式使用者授權氣泡，不靜默對陌生第三方開洞。
- **全域「放行所有第三方 Cookie」模式與 `POST /session/{sessionId}/storage/access`**：machopo 維持預設封鎖第三方 Cookie（僅 CHIPS 與 Storage Access 例外放行），WPT 的 `MaybeSetStorageAccess` 已容許預設封鎖的瀏覽器省略該端點。

### 預計解決的 `docs/limitations.md` 條目

- 「網路」→ Cookie：
  - 更新「不送、也不收第三方的 cookie（請求的 site for cookies 不是它的網址的網站，或是 null），沒有開關可以打開」與「尚未支援 Storage Access API」，改述已支援 W3C Storage Access API（`hasStorageAccess()` / `requestStorageAccess()`）、`Sec-Fetch-Storage-Access` / `Activate-Storage-Access` 標頭與網址列雙站權限氣泡（允許 30 天效期、僅放行 `SameSite=None; Secure` 未分區 Cookie，仍不含無條件開啟全部第三方 Cookie 的全域開關、Storage Access Beyond Cookies 與 `CookieStore` API）。
- 「網路」→ Fetch Metadata：
  - 移除「未實作 `Sec-Fetch-Storage-Access`」，改述已依可信網址與第三方 `credentials: include` 脈絡送出 `Sec-Fetch-Storage-Access`（`none` / `inactive` / `active`）並納入 HTTP cache `Vary`。

## 設計概要

對網頁作者與 machopo 使用者而言：

1. **未授權的跨站 iframe**：
   - 頂層頁 `https://news.example` 內嵌 `<iframe src="https://idp.example/embed" sandbox="allow-scripts allow-same-origin allow-storage-access-by-user-activation">`。
   - `idp.example` 呼叫 `await document.hasStorageAccess()` 得到 `false`，此時 `document.cookie` 與 `fetch('https://idp.example/api', { credentials: 'include' })` 只看得見 `Partitioned` Cookie，看不到未分區的登入 Cookie；請求攜帶 `Sec-Fetch-Storage-Access: none`。
2. **使用者點擊觸發授權**：
   - 使用者點擊 iframe 內的「Sign in」按鈕（具 transient user activation），iframe 呼叫 `await document.requestStorageAccess()`。
   - machopo 網址列右側浮出權限氣泡：「允許 `https://idp.example` 在 `https://news.example` 上使用 Cookie？」，提供「允許」與「拒絕」。
   - 使用者點選「允許」後，Browser 將 `(https://idp.example, https://news.example) -> Allow (30 days)` 寫入 `ContentSettings`、打開該 iframe 文件的 `has_storage_access`，再讓 Promise resolve。
   - 隨後該 iframe 的 `document.cookie`、同站 `fetch()`／XHR／`WebSocket`／`EventSource`、同源登入跳頁與新建的 Dedicated Worker 皆可讀寫 `idp.example` 的未分區 `SameSite=None; Secure` Cookie，且請求改送 `Sec-Fetch-Storage-Access: active`。
3. **下次造訪與 Storage Access Headers**：
   - 30 天內使用者再次造訪 `https://news.example` 載入 `https://idp.example/embed`：
     - 初始導覽與未呼叫 `requestStorageAccess()` 前送出 `Sec-Fetch-Storage-Access: inactive`；
     - 若伺服器回傳 `Activate-Storage-Access: load`，iframe commit 當下即自動取得 `has_storage_access`；或子資源回傳 `Activate-Storage-Access: retry; allowed-origin="https://idp.example"` 時由網路層自動帶 Cookie 重試一次；
     - 若 iframe 直接呼叫 `document.requestStorageAccess()`，因已持有有效授權，無須使用者手勢也不必再彈出氣泡即刻 resolve。
   - 使用者隨時可點選網址列右側圖示檢視當前頁面的第三方 Cookie 授權清單並切回「封鎖」，下一筆網路請求與 `document.cookie` 立刻生效。

對改 machopo 程式的人而言：

- 依賴方向維持單向：`shell` → `browser` → (`net`, `protocol`, `dom_api`, ...)，`net` 僅透過 `StorageAccessPolicy` trait 唯讀查詢授權，不依賴 `browser`。
- 所有 Storage Access 判定與 `LoaderParams` 更新皆以 Browser 端為唯一權威，renderer 無法偽造 `TrustedParams::has_storage_access`。

## 詳細設計

### 1. `ContentSettings` SQLite schema v2 與 `net::StorageAccessPolicy`

#### `crates/net` 的唯讀查詢介面

於 `crates/net/src/cookies/` 定義並自 `net` 根匯出：

```rust
/// Read-only lookup for persisted Storage Access grants
/// (`ContentSettingsType::STORAGE_ACCESS`), injected by `browser` into
/// `NetworkContextParams`.
pub trait StorageAccessPolicy: Send + Sync {
    /// Returns whether `embedded_site` currently has an unexpired Allow grant
    /// under `top_frame_site`. Both sites must be non-opaque.
    fn is_storage_access_allowed(
        &self,
        embedded_site: &site::Site,
        top_frame_site: &site::Site,
    ) -> bool;
}
```

- `NetworkContextParams` 新增 `pub storage_access_policy: Option<Arc<dyn StorageAccessPolicy>>`（預設 `None`，視為全部未授權，fail-closed）。

#### `crates/browser/src/content_settings.rs` 升級至 schema v2

- 既有的 `content_settings` 表維持不動，於 `MIGRATIONS` 新增第 2 條：

```sql
CREATE TABLE storage_access_grants (
    embedded_site TEXT NOT NULL,
    top_level_site TEXT NOT NULL,
    decision INTEGER NOT NULL,
    expires_utc INTEGER,
    PRIMARY KEY (embedded_site, top_level_site)
) WITHOUT ROWID;
```

- `decision`：`1` = `Allow`、`2` = `Deny`。
- `expires_utc`：Unix epoch 微秒（`Allow` 設為 `now + 30 days`，`Deny` 為 `NULL` 持久化至手動修改或自動化重置）。
- `Shared` 新增 `storage_access: RwLock<HashMap<(String, String), StorageAccessEntry>>`：
  - 啟動載入時略過並背景清理已過期的 `Allow` 列；
  - 查詢時若發現 `Allow` 已過期，立即回傳未授權（並惰性安排清理）；
  - 暴露 `storage_access_decision(embedded: &Site, top: &Site) -> StorageAccessDecision`（`Prompt` / `Allow` / `Deny`）、`set_storage_access(embedded: &Site, top: &Site, decision: StorageAccessDecision)`、`clear_storage_access_grants()`（供測試與自動化重置）及 `storage_access_entries_for_top_site(top: &Site)`（供網址列氣泡顯示當前頂層站的所有第三方授權與撤銷）。
- `ContentSettings` 實作 `net::StorageAccessPolicy`，於 `StoragePartition::new` 注入 `NetworkContextParams::storage_access_policy`。

### 2. `net` 的第三方 Cookie 解鎖、`Sec-Fetch-Storage-Access` 與 `Activate-Storage-Access`

#### `crates/protocol/src/network.rs`

- `TrustedParams` 新增 `pub has_storage_access: bool`（預設 `false`；renderer 傳入 `trusted.is_some()` 依既有規則立即判 `BadMessage`）。
- `ResponseHead` 新增 `pub activate_storage_access_load: bool`（預設 `false`，僅於 iframe 導覽收到合法 `Activate-Storage-Access: load` 時設為 `true`）。

#### 狀態判定與 Cookie 解鎖（`crates/net/src/cookies/cookie_jar.rs`）

定義每跳的 Storage Access 狀態（對照 Chromium `net::cookie_util::StorageAccessStatus`）：

```rust
pub(crate) enum StorageAccessStatus {
    None,
    Inactive,
    Active,
}
```

對任一請求跳（或 script cookie 呼叫），給定 `url`、`trusted` 與 `policy`：

1. 若為第一方（`site_for_cookies.is_first_party_schemeless(url)`）或 `top_frame_site` 為空／opaque，不適用第三方解鎖（第一方本來就允許，也不送 `Sec-Fetch-Storage-Access`）。
2. 若為第三方（`!site_for_cookies.is_first_party_schemeless(url)` 且 `top_frame_site` 非 opaque）：
   - 計算 `hop_site = Site::of_url(url)`，查詢 `has_grant = hop_site == top_site || policy.is_some_and(|p| p.is_storage_access_allowed(&hop_site, &top_site))`（`A → B → A` 依 W3C §4.2 不需持久化授權即具 grant，但仍須先呼叫 `requestStorageAccess()` 啟用）；
   - 依請求跳類型 `StorageAccessHopKind` 計算 `caller_eligible`（對齊 WPT `requestStorageAccess-cross-origin-fetch`、`requestStorageAccess-cross-origin-iframe-navigation-relax` 與 `requestStorageAccess-web-socket`）：
     - `Subresource`：嚴格同源（`initiator_url.origin() == target_origin` 且整個 `url_chain` 維持同源）；
     - `Navigate`：信任 Browser 端驗證過的 `trusted.has_storage_access`（允許同站跨源父框架發起的同源子框架導覽保留啟用，跨站父框架導覽或轉址則由 Browser 清除）；
     - `WebSocket`：採跨 port 的 `(scheme, host)` 比對（符合 WPT 由 `https://host:8443` 開啟 `wss://host:8889` 的規格）；
     - 或是該跳正處於合法的 `Activate-Storage-Access: retry` 重試狀態；
   - 若 `!has_grant` → `StorageAccessStatus::None`；
   - 若 `has_grant && (retry_activated || (trusted.has_storage_access && caller_eligible && chain_same_origin))` → `StorageAccessStatus::Active`；
   - 其餘具授權情境 → `StorageAccessStatus::Inactive`。
3. `CookieJar::accessible(cookie, url, site_for_cookies, storage_access_active)`：
   - 回傳 `cookie.is_partitioned() || site_for_cookies.is_first_party_schemeless(url) || storage_access_active`。
   - **重要**：`SameSite` 規則完全不放寬（`context_for_request` / `context_for_response` / `context_for_script` 仍依 `site_for_cookies` 計算為 `CrossSite`），因此 `storage_access_active == true` 時只會收送 `SameSite=None; Secure` 未分區 Cookie，絕不外洩 `SameSite=Lax` 或 `SameSite=Strict` Cookie。
   - `cookies_enabled_for`（`navigator.cookieEnabled`）在第三方脈絡且 `storage_access_active == true` 時回傳 `true`（與 Chrome 一致）。

#### `Sec-Fetch-Storage-Access` 與 `Activate-Storage-Access`（`crates/net/src/sec_fetch.rs`、`url_loader.rs`、`http_cache/vary.rs`）

- **`Sec-Fetch-Storage-Access` 與 `Origin`**：
  - 僅於目標 URL 為 potentially trustworthy、非第一方（`!site_for_cookies.is_first_party_schemeless(target)`）、且 `request.credentials == CredentialsMode::Include` 時送出（CORS preflight `OPTIONS` 不帶 credentials 故不送；WebSocket 握手為帶 credentials 之請求亦照算）：
    - `StorageAccessStatus::None` → `"none"`
    - `StorageAccessStatus::Inactive` → `"inactive"`
    - `StorageAccessStatus::Active` → `"active"`
  - 依 W3C Storage Access Headers §3.1，凡送出 `Sec-Fetch-Storage-Access: inactive` 或 `active` 之請求（含 `no-cors` GET）均附掛 `Origin` 標頭，並於後續跨源轉址依 Fetch 規則污染為 `Origin: null`。
  - HTTP cache `Vary`：既有的 `http_cache/request_headers.rs` 與 `vary.rs` 直接比對請求標頭清單，確保附掛 `Sec-Fetch-Storage-Access` 發生於查 HTTP cache **之前**，即可自動遵守 `Vary: Sec-Fetch-Storage-Access`。
- **`Activate-Storage-Access` 回應標頭解析與處理**：
  - 僅在該跳送出 `Sec-Fetch-Storage-Access: inactive`（或經 `retry` 升格為 `active`，代表 `(hop_site, top_site)` 確實持有有效授權）時檢視回應的 `Activate-Storage-Access`（Structured Fields item，嚴格解析不 panic）：
    - **`load`**（僅適用於 `RequestDestination::Iframe` 導覽最終非 `204`/`205` 回應）：設 `ResponseHead::activate_storage_access_load = true`，Browser commit 時自動替該子 frame 文件設 `has_storage_access = true`。
    - **`retry; allowed-origin=<string|*>`**（適用於非 preflight 且尚未重試過的請求，含 subresource、`fetch`、XHR、iframe 導覽；每筆載入最多重試一次防止無限迴圈）：
      - 驗證 `allowed-origin` 參數等於未受轉址污染的 `request.trusted.initiator`（序列化 origin，省略時預設為目標自身 origin）或 token `*`；
      - 驗證通過時，丟棄本次無 Cookie 回應（不交給呼叫端、不重複觸發重定向計數），繞過 HTTP cache 以 `active` 狀態重送一次；同源 redirect 延續 `sa_retry_active`，跨源 redirect 立即清除 `sa_retry_active` 並重新依目標判定。
  - 當該跳送出的是 `none` 或第一方未送出該標頭時，完全忽略任何 `Activate-Storage-Access` 回應標頭。

### 3. 全有界 IPC、DOM API 與 Browser 權威狀態機

#### `crates/protocol/src/renderer.rs`（零 `legacy_unbounded`）

- `RendererHostMsg` 新增：
  - `HasStorageAccess { frame: LocalFrameToken, request_id: u64 }`
  - `RequestStorageAccess { frame: LocalFrameToken, request_id: u64, has_user_activation: bool }`
- `RendererMsg` 新增：
  - `StorageAccessResult { frame: LocalFrameToken, request_id: u64, granted: bool, consume_activation: bool }`
- （實作精簡：不額外在 `CommitNavigation` 加冗餘的 `has_storage_access` 欄位，因 `hasStorageAccess()`、`requestStorageAccess()`、`document.cookie`、`navigator.cookieEnabled` 與所有網路請求皆直接由 Browser 權威狀態判定，renderer 無需本地快取。）
- 上述欄位皆為固定長度純值，編譯期通過 `MaxWireLen` 與 `IS_FULLY_BOUNDED`。

#### `crates/dom_api`、`crates/dom_js`、`crates/renderer`

- 於 `crates/dom_api/src/interfaces.rs` 的 `Document` 新增兩個僅對 JS 暴露的 Promise 方法（`dom_wasm` 零 WIT 變動）：
  - `hasStorageAccess() -> Promise<bool>`
  - `requestStorageAccess() -> Promise<undefined>`
- `dom_api::Frames` 維護 `pending_storage_access_requests: BTreeMap<u64, PendingStorageAccessRequest>`（以遞增 `request_id: u64` 對應 Promise 編號，frame detach／commit／銷毀時自動 reject 並清除不洩漏）。
- **前置檢查（對齊 W3C Storage Access API §4 與官方 WPT）**：
  - `hasStorageAccess()`：
    - 非 fully active → 直接以 `InvalidStateError` reject（不發 IPC，對齊 WPT `hasStorageAccess-non-fully-active.sub.https.window.js`）；
    - opaque origin 或 `!is_secure_context` → 直接以 `false` resolve（不發 IPC）；
    - 否則發 `HasStorageAccess` 詢問 Browser（Browser 確認該 frame 屬發送 renderer、回傳「是否為第一方非 opaque 安全上下文，或 `has_storage_access && (frame_site == top_site || policy_still_allowed)`」）。
  - `requestStorageAccess()`：
    - 非 fully active → 直接以 `InvalidStateError` reject（先於非安全檢查，對齊 WPT）；
    - `!is_secure_context` 或 opaque origin → 直接以 `NotAllowedError` reject；
    - 子 frame 為 sandboxed 且未帶 `allow-storage-access-by-user-activation`（`SandboxFlags::STORAGE_ACCESS_BY_USER_ACTIVATION` 仍置位）→ 直接以 `NotAllowedError` reject（Browser 端同樣獨立重驗 `FrameTree::sandbox(node)`，不信任 renderer！）；
    - 否則讀取當前 window 的 `has_transient_user_activation`（不先消耗，避免已有授權時誤耗手勢）並送出 `RequestStorageAccess { frame, request_id, has_user_activation }`。
  - 收到 `StorageAccessResult { frame, request_id, granted, consume_activation }`：
    - 若 `consume_activation` 為真，呼叫該 window 的 `consume_transient_user_activation()`；
    - 依 `granted` resolve（`hasStorageAccess` 回傳布林；`requestStorageAccess` resolve `undefined` 或 reject `NotAllowedError`）。

#### `crates/browser` 權威狀態機與繼承（`frame_tree.rs`、`web_contents.rs`、`render_process_host.rs`）

- `FrameTreeNode`（及待 commit 之 `Committing`）新增 `has_storage_access: bool`（預設 `false`）。
- `RenderProcessHost` 暴露 `set_loader_storage_access(loader_id: u64, granted: bool)`，由 UI 執行緒於授權完成（或氣泡撤銷）時同步更新對應 `LoaderParams.trusted.has_storage_access`。
- **Browser 端處理 `HasStorageAccess`**：
  - 驗權 `frame` 屬於發送 renderer 與對應 local root（退休 token 靜默忽略；偽造或跨 local root 送 `BadMessageReason::InvalidStorageAccessRequest`）；
  - 若為非 opaque 安全上下文且第一方（`SiteForCookies` 為第一方）→ 回傳 `true`；
  - 若為第三方（含 `A → B → A`）→ 回傳 `frame_tree.has_storage_access(node) && (frame_site == top_site || content_settings.is_storage_access_allowed(&frame_site, &top_site))`。
- **Browser 端處理 `RequestStorageAccess`**：
  - 驗權 `frame`、非 opaque tuple origin、`is_secure_context`；
  - 若為頂層頁 → 直接回 `granted: true, consume_activation: false`；
  - 子 frame 獨立重驗 `!sandbox.contains(SandboxFlags::STORAGE_ACCESS_BY_USER_ACTIVATION)`，否則回 `granted: false, consume_activation: false`；
  - 若為第一方（`SiteForCookies` 為第一方，例如純同站 `A → A`）→ 直接回 `granted: true, consume_activation: false`（不需手勢、不跳提示）；
  - 若為 `A → B → A`（`frame_site == top_site` 但跨站祖先鏈使 `SiteForCookies` 為空）：依 W3C §4.2 不需手勢與持久化授權，直接啟用該文件 `has_storage_access = true` 並更新 `LoaderParams`，回 `granted: true, consume_activation: false`；
  - 否則（真正的跨站第三方 `B` 嵌於 `A`）：
    - 查詢 `ContentSettings::storage_access_decision(&frame_site, &top_site)`：
      - `Allow` → 立即開啟 `has_storage_access = true` 並同步更新 `LoaderParams`，回 `granted: true, consume_activation: false`（不消耗手勢、不跳提示）；
      - `Deny` → 直接回 `granted: false, consume_activation: false`（不消耗手勢、不再提示）；
      - `Prompt`（尚未決定）：
        - 若 `!has_user_activation` 或 `!storage_access_prompt_enabled`（無頭／自動化 fail-closed）→ 直接回 `granted: false, consume_activation: false`；
        - 若 `has_user_activation` 且互動提示啟用 → 記為該分頁待決請求（同 `(embedded_site, top_site)` 合併，上限 64 防洪水），發出 `ContentsEvent::StorageAccessPrompt { embedded_site, top_level_site }` 給 `shell`。使用者在氣泡點選「允許／封鎖／關閉（Dismiss）」時：Allow/Deny 寫入 `ContentSettings`（Dismiss 不寫入永久 Deny）、Allow 同步更新 `FrameTreeNode` 與 `LoaderParams`，並對所有待決請求回送 `StorageAccessResult { granted, consume_activation: true }`。
- **同源導覽與 Dedicated Worker 繼承**：
  - `NavigationRequest`：子 frame 自身發起的導覽，或同站父框架發起的子 frame 導覽（`initiator_frame == target_frame` 或 `Site::of(initiator_origin) == frame_site`，對齊 WPT `requestStorageAccess-cross-origin-iframe-navigation-relax`），若當前 `host.has_storage_access == true` 且導覽目標與原文件**同源**（含 `location.reload()`），於導覽請求的 `TrustedParams` 帶入 `has_storage_access = true`；每跳 redirect 若轉離原 origin 則立即清為 `false`；commit 時若最終同源保留或回應帶有 `ResponseHead::activate_storage_access_load == true`（且目標站仍具 `Allow` 授權），新 `FrameHost` 與新 `LoaderParams` 設 `has_storage_access = true`。跨站父框架發起的導覽一律清除 `has_storage_access`。
  - `DedicatedWorkerHost`：文件建立 Dedicated Worker 時，從該文件的 `LoaderParams` 繼承 `trusted.has_storage_access` 至 worker 的 `LoaderParams`（不回溯修改既有 worker）。
- **使用者於氣泡撤銷授權**：
  - `ContentSettings::set_storage_access(..., Deny / Prompt)` 立即生效於 `net::StorageAccessPolicy`，同時掃描該分頁 `FrameTree` 清除符合 `(embedded_site, top_level_site)` 之 `FrameHost.has_storage_access` 與 `LoaderParams`（使後續 `document.hasStorageAccess()` 與請求立刻反映撤銷）。

### 4. `shell` 網址列權限氣泡 UI 與自動化／WebDriver 整合

#### 網址列圖示與浮動氣泡（`crates/shell` 新增 `storage_access_bubble` 模組，`omnibox.rs`、`browser_view.rs`）

- 比照 `crates/shell/src/popup_bubble.rs`：
  - 當目前分頁存在待決的 `StorageAccessPrompt` 或已記錄過當前頂層站的第三方 Cookie 授權／拒絕決策時，於 `Omnibox` 右側顯示 `24×24` 鑰匙／Cookie 權限圖示（與 popup blocker 圖示並列排入 `trailing_inset`，Horizontal 與 Sidebar 雙版面及 Light／Dark 主題共用）。
  - 收到新的 `ContentsEvent::StorageAccessPrompt` 時自動展開浮動氣泡（`Position::Absolute` + `paints_to_layer`，疊於所有網頁 `Layer::Surface` 與浮出側邊欄之上，不搶走網頁焦點）：
    - 顯示請求的 `embedded_site` 與當前 `top_level_site`；
    - 待決模式：提供「Allow（允許 30 天）」與「Block（封鎖）」按鈕；
    - 管理模式（點圖示展開）：列出本頂層站曾授權／封鎖的第三方站台清單，提供即時切換或移除。
  - 按 `Esc`、點擊氣泡外區域、切換／關閉分頁、主框架跨文件導覽或子 frame detach／崩潰時自動關閉氣泡，若仍有未回覆的待決請求則回覆「當次拒絕但不寫入永久 `Deny`」。

#### 自動化、WebDriver 與 WPT（`crates/protocol/src/automation.rs`、`crates/shell/src/automation_session.rs`、`crates/driver/`、`tests/wpt/wptrunner_machopo/`）

- `protocol::automation` 新增 `Machopo.setStorageAccessPermission` 與 `Machopo.setStorageAccessPrompts`：
  - `Machopo.setStorageAccessPermission`：`{ frame?, embeddedSite?, topLevelSite?, state?: "granted" | "denied" | "prompt", reset?: bool }`。`reset: true` 清除全部持久化授權與所有存活分頁的 `has_storage_access`；否則支援顯式成對 `(embeddedSite, topLevelSite)` 或由目前 session／`frame` 自動推導站對並寫入 `ContentSettings`（設為非 `"granted"` 時同步撤銷所有存活分頁對應的 `has_storage_access`）；不合法 `state` 或只給半對站台均回 `INVALID_PARAMS`。
  - `Machopo.setStorageAccessPrompts`：`{ enabled: bool }`，供自動化情境透過 `window storage-access-prompts=on|off` 覆寫自動化預設的 fail-closed，驗證互動氣泡流程。
- `crates/driver`（`machopodriver`）實作標準 W3C WebDriver 端點 `POST /session/{sessionId}/permissions`（直接接用 `webdriver` crate 內建 `Route::SetPermission`／`WebDriverCommand::SetPermission`）與擴充端點 `POST /session/{sessionId}/machopo/permissions/reset`：
  - 驗證 `descriptor.name == "storage-access"`（其餘回 `invalid argument`），將 `"granted"` / `"denied"` / `"prompt"` 連同當前 browsing context `frame` 轉發至 `Machopo.setStorageAccessPermission`。
- `tests/wpt/wptrunner_machopo/wptrunner_machopo/executors.py`：於每支測試結束清 cookie 後緊接著呼叫 `POST machopo/permissions/reset` 防止授權狀態污染下一支測試。
- WPT 納管說明：19 份核心 `storage-access-api/` 測試（含 `storage-access-headers.tentative.https.sub.window.js`、`idlharness.window.js`、`requestStorageAccess-web-socket`、`requestStorageAccess-dedicated-worker`、`requestStorageAccess-cross-origin-fetch`、`requestStorageAccess-cross-origin-iframe-navigation*` 等）零 `.ini` 全數通過並納入 `tests/wpt/include.txt`；另 4 支跨站 OOPIF 測試（`requestStorageAccess-{cross-site-iframe,nested-cross-site-iframe,ABA,sandboxed-iframe-allow-storage-access}`）因跨行程新子 frame 於父端首拍 `BeginFrame` 送出 `SubframeGeometry` 前 viewport 為 `0×0` 導致 `test_driver.bless()` 觸發 `element click intercepted`（`--single-process` 下全過），故暫留 `browser` 整合測試直接涵蓋並記於 [docs/test-gaps.md](../../docs/test-gaps.md)。

### 測試

- **`crates/browser` 單元與整合測試**：
  - `content_settings`：schema v1 → v2 升級保留既有的 `popups` 設定、雙 schemeful site 讀寫與磁碟重開持久化、`Allow` 30 天過期清理、`Deny` 永久保存直到覆寫、opaque origin 一律拒絕。
  - `browser` 整合測試（多行程與跨站 OOPIF iframe）：`hasStorageAccess`／`requestStorageAccess` 在第一方、跨站 iframe、sandbox 有／無 `allow-storage-access-by-user-activation`、非安全上下文、缺手勢 vs 帶手勢、已有授權免手勢、兄弟／巢狀 iframe 不自動繼承、同源導覽／reload 繼承、跨源導覽清除、Dedicated Worker 繼承、`A → B → A`、撤銷即時生效，以及 `BadMessage`（偽造 `TrustedParams::has_storage_access`、非所屬 frame 的 `RequestStorageAccess`）。
- **`crates/net` 單元與整合測試**：
  - `CookieJar` 與 `url_loader`：`StorageAccessPolicy` 放行 `SameSite=None; Secure` 且嚴格維持封鎖 `SameSite=Lax`/`Strict`、`Sec-Fetch-Storage-Access` 三態（`none`/`inactive`/`active`）與 HTTP cache `Vary`、`Activate-Storage-Access: retry`（驗證 `allowed-origin` 匹配與 `*`、僅重試一次、跨站 redirect 清除、非 `inactive` 忽略）與 `Activate-Storage-Access: load` 標記回報、跨站 redirect 不外洩授權、`WebSocket` 握手帶入未分區 Cookie。
- **`crates/shell` 與 `crates/driver` 整合與情境測試**：
  - `storage_access_bubble` 單元／渲染整合測試（Horizontal／Sidebar、Light／Dark、點擊允許／拒絕／撤銷、Esc／換頁自動取消）；
  - 新增 `tests/scenarios/` 情境測試（headless 與 `--window` 真視窗驗證氣泡外觀與點擊授權後讀取跨站 Cookie），並於 `resources/demo.html` 視需要加入示範項目；
  - `driver` 測試驗證 `POST /session/{sessionId}/permissions` 的合法與非法參數；
  - 跑並納管官方 WPT `storage-access-api/` 核心測試（不含 `storage-access-beyond-cookies.*` 與依賴 `navigator.permissions.query` 的子測試）。
- **Mutation test**：三個階段各自針對關鍵安全與狀態機判斷跑 `python3 scripts/test.py mutate`，全數抓到後記錄於 `progress.md`。

### 分階段

1. **第 1 階段：`ContentSettings` v2 雙站授權、`net` 第三方 Cookie 解鎖與 Storage Access HTTP Headers**
   - 實作 `net::StorageAccessPolicy`、`ContentSettings` v2（30 天 Allow / 持久 Deny）、`TrustedParams::has_storage_access`、`ResponseHead::activate_storage_access_load`、`CookieJar` 解鎖（嚴守 `SameSite`）、`Sec-Fetch-Storage-Access`、`Activate-Storage-Access`（`load` / `retry`）與 HTTP cache `Vary`，補齊單元／整合測試與第 1 階段 mutation test。
2. **第 2 階段：DOM / IPC / Browser 權威狀態機與繼承（導覽、Worker、OOPIF）**
   - 實作全有界 IPC、`Document.prototype.{hasStorageAccess, requestStorageAccess}`（JS-only）、Browser 端 `FrameHost`/`IoThreadHost`/`NavigationRequest`/`DedicatedWorkerHost` 狀態機與 `ContentsEvent::StorageAccessPrompt`，補齊 `dom_api`/`dom_js`/`browser` 整合測試與第 2 階段 mutation test。
3. **第 3 階段：`shell` 網址列權限氣泡 UI、自動化／WebDriver 端點與 WPT 納管**
   - 實作 `storage_access_bubble.rs`、`Omnibox` 整合、`Machopo.setStorageAccessPermission`、`driver` `POST /session/{sessionId}/permissions`、`wptrunner_machopo` 重置、情境測試（headless 與 `--window`）、WPT `storage-access-api/` 納管、第 3 階段 mutation test 與現況文件更新。

## 缺點

- **首次跨站 SSO 會彈出一次權限氣泡**：相比 Chrome 早期前 5 站隱式放行，使用者第一次在某頂層站使用跨站嵌入式登入時須多點一次「允許」，但在 30 天內同一對站台不會再詢問。
- **`Activate-Storage-Access: retry` 增加一條網路重試路徑**：須嚴謹限制「僅限 `inactive` 且每載入最多重試一次、跨站轉址清除」，並透過 mutation test 守住防迴圈與 `allowed-origin` 檢核。
- **不含 `navigator.permissions` 與 Beyond Cookies**：若少數網站只查 `navigator.permissions.query({ name: 'storage-access' })` 而不直接叫 `document.hasStorageAccess()`，或仰賴 `requestStorageAccess({ localStorage: true })`，須待後續獨立 RFC 補齊。

## 理由和其他做法

- **為什麼納入 Storage Access HTTP Headers 但不做 Beyond Cookies（1A）**：`Sec-Fetch-Storage-Access` 與 `Activate-Storage-Access` 讓支援該標準的 SSO 伺服器在已有授權時能一步恢復登入 Cookie，也同步補齊 [docs/limitations.md](../../docs/limitations.md) 已列管的 `Sec-Fetch-Storage-Access` 缺口；相較之下 Beyond Cookies（1C）橫跨所有 Storage API 且非跨瀏覽器標準，不應綁進第一份 Storage Access RFC。
- **為什麼採顯式網址列氣泡、不做隱式靜默放行（2A）**：與 Safari、Firefox 的透明授權模型一致，使用者清楚知道哪個第三方取得 Cookie 權限且隨時可於網址列圖示撤銷；重用既有 `popup_bubble.rs` 架構即可用很小成本完成，優於無 UI 不可撤銷的 2B 與規則複雜的 2C。
- **為什麼雙 schemeful site 鍵存 `ContentSettings` v2 且 Allow 30 天過期（3A）**：符合 W3C 規範與三大瀏覽器共識（30 天自動收斂歷史授權），Deny 持久化避免重複騷擾，且複用既有 SQLite 檔案與背景執行緒不增加系統負擔，優於永久不過期（3B）與重開遺失（3C）。
- **為什麼用唯讀 `StorageAccessPolicy` trait 注入 `net`（4A）**：machopo 的 `NetworkService` 位於 Browser 行程內，直接透過 trait 讀取 `ContentSettings` 的 `Arc<RwLock<...>>` 具備與 Chrome 跨行程同步副本（4C）100% 相同的逐跳查詢與即時撤銷語意，同時零複製同步競態、未來拆分網路行程亦只需替換實作，遠優於無法正確處理 redirect 的靜態旗標（4B）。
- **為什麼完整實作同源導覽與新建 Dedicated Worker 繼承（5A）**：真實多步驟 SSO iframe 換頁與 worker 驗證仰賴這兩條繼承，且能直接通過 WPT 對應測試；兄弟 iframe 不自動套用則嚴守 W3C per-document 隔離（拒絕 5C）。
- **為什麼補齊 WebDriver `POST /session/{sessionId}/permissions`（6A）**：少量膠水程式碼即可直接執行並納管官方 WPT `storage-access-api/` 驗證複雜規範邊角，遠勝只寫自製測試（6B）或為測試強加全域放行第三方 Cookie 開關（6C）。

## 先例

- **Chromium（Blink `Document::hasStorageAccess`/`requestStorageAccess`、`StorageAccessGrantPermissionContext`、`services/network` Storage Access Headers）**：
  - **照做的部分**：雙 schemeful site 鍵與 30 天 Allow 效期、Browser 權威 per-document `has_storage_access` 與同源導覽／Dedicated Worker 繼承、`A → B → A` 維持第三方語意且嚴守 `SameSite=None; Secure`、`Sec-Fetch-Storage-Access`（`none`/`inactive`/`active`）＋`Activate-Storage-Access`（`load`/`retry`）＋`Vary`、網址列權限氣泡與撤銷、WebDriver `Set Permission`。
  - **刻意不同的部分**：
    - 不實作前 5 站隱式自動放行（Implicit Grant）與 Related Website Sets，一律以顯式氣泡取得使用者同意；
    - 因 `NetworkService` 在 Browser 行程內，以唯讀 `StorageAccessPolicy` trait 直接共享 `ContentSettings` 狀態，免除跨行程副本同步；
    - 暫不含 `requestStorageAccess({ ... })`（Storage Access Beyond Cookies）與 `navigator.permissions`。
- **Safari / Firefox**：同樣預設封鎖第三方 Cookie 並於跨站首次呼叫 `requestStorageAccess()` 時顯式提示使用者，授權採 30 天效期。

## 已決定的事項

2026-12-17 確認：

1. **決定 1（1A）**：涵蓋核心 W3C Storage Access API（`Document.prototype.hasStorageAccess()` / `requestStorageAccess()`，僅對 JS 暴露）與 Storage Access HTTP Headers（`Sec-Fetch-Storage-Access` / `Activate-Storage-Access`）；不含 Storage Access Beyond Cookies 與通用 `navigator.permissions`。
2. **決定 2（2A）**：跨站首次請求採顯式網址列浮動權限氣泡詢問「允許／拒絕」（重用既有 popup blocker 氣泡架構，支援檢視與撤銷），不做隱式自動放行；同站或已授權靜默放行；無頭自動化預設 fail-closed。
3. **決定 3（3A）**：以雙 schemeful site 鍵 `(embedded_site, top_level_site)` 存於既有 `ContentSettings` SQLite schema v2 新表 `storage_access_grants`；`Allow` 具 30 天效期，`Deny` 持久化至手動變更。
4. **決定 4（4A）**：`net` 定義唯讀 `StorageAccessPolicy` trait 由 `browser::ContentSettings` 實作注入 `NetworkContextParams`，搭配 `TrustedParams::has_storage_access` 每跳即時判定（嚴守 `SameSite=None; Secure`，支援 redirect、撤銷即時生效與 `Vary`）。
5. **決定 5（5A）**：Browser 權威維護 per-document `has_storage_access`（同步 `FrameHost` 與 `IoThreadHost` `LoaderParams`），涵蓋本文件同站請求與 `document.cookie`／`navigator.cookieEnabled`、同源自身導覽與新建 Dedicated Worker；兄弟／子 iframe 不自動繼承；`A → B → A` 維持第三方語意。
6. **決定 6（6A）**：新增 `Machopo.setStorageAccessPermission` 與 `machopodriver` 標準 WebDriver `POST /session/{sessionId}/permissions`（支援 `"storage-access"`），於 `wptrunner_machopo` 每則測試後重置並納管 WPT `storage-access-api/` 核心測試集。

## 待決定

無（核心設計已全數確認；各階段細節若於實作中調整，按流程更新正文並留理由）。

## 之後的可能

- **通用 Permissions API（`navigator.permissions.query` / `PermissionStatus`）**：建立後可直接接上 `"storage-access"` 查詢與變更事件，並進一步轉綠依賴它的 WPT 子測試。
- **Storage Access Beyond Cookies（`StorageAccessHandle`）**：日後若有真實網站需在跨站 iframe 存取未分區 `localStorage` / `IndexedDB` / `BroadcastChannel`，可基於本 RFC 的雙站授權擴充。
- **`CookieStore` API 與 `document.cookie` 共享記憶體版本號快取**：補齊現代非同步 Cookie API 並消除 `document.cookie` 同步讀取 IPC 成本。

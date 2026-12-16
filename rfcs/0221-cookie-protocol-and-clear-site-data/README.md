# RFC 0221：Cookie 協定補齊與 `Clear-Site-Data`（`Lax-allowing-unsafe`、`Priority` 與跨儲存清除）

- 開始日期：2026-12-16
- 狀態：✅ 已完成：2026-12-16（macOS Apple Silicon；驗收與測試結果見 [progress.md](progress.md)）
- 細節：無

## 摘要

在不新增外部 crate、不新增 `unsafe`、不新增 `GcObject`、不新增 `legacy_unbounded` 的前提下，補齊真實網站帳戶登入與登出流程在 Cookie 與網路儲存協定上的三塊核心缺口：（1）`SameSite` 未指定屬性 2 分鐘 `Lax-allowing-unsafe` 寬限期（對齊 Chromium 預設行為，使跨站 top-level `POST` SSO／SAML／OAuth 表單回跳可附帶剛建立的 cookie）；（2）Cookie `Priority` 屬性（`Low`／`Medium`／`High`）解析、`Cookies` SQLite schema v2 持久化、`CookieMonster` 單網域 6 輪優先權配額淘汰（保護 `Priority=High` 登入 cookie 不被低優先權 cookie 擠出）與 CDP `Network.Cookie`／`setCookie` 讀寫暴露；（3）W3C `Clear-Site-Data` HTTP 回應標頭（`"cookies"`、`"cache"`、`"storage"`、`"clientHints"`、`"*"`），於 `net::url_loader` 收到回應後、`Set-Cookie` 寫入之後、跟隨 redirect 或交付回應之前，透過輕量 `ClearSiteDataDelegate` 協調 `CookieJar`、`HttpCache`（含補齊 `A → B → A` 跨站祖先快取分區位元）、`AcceptChStore`、存活 renderer 記憶體快取（經全有界 `RendererMsg::ClearMemoryCache` 清 `ImageCache` 與 `FontResourceCache`）、`DomStorageContext`（`localStorage`＋`sessionStorage`）與 `IndexedDbHost` 完成遵守分區隔離的同步清除。

## 動機

現況（2026-12-16，`main`）：

- machopo 已具備成熟的 HTTP Cookie 實作（[RFC 0107](../0107-storage-key-web-storage-cookies/README.md)：RFC 6265bis 解析、`SameSite`、`__Secure-`/`__Host-`/`__Http-`/`__Host-Http-` 前綴、CHIPS `Partitioned`、SQLite `Cookies` 資料庫、單網域 180／全域 3,300 淘汰、CDP 與 WebDriver 介面），以及 HTTP cache（[RFC 0113](../0113-http-cache/README.md)）、`localStorage`/`sessionStorage`、IndexedDB（[RFC 0182](../0182-indexeddb/README.md)、[RFC 0188](../0188-blob-structured-clone-and-idb-storage/README.md)）與 User-Agent Client Hints `Accept-CH` 記憶體表（[RFC 0212](../0212-ua-client-hints-accept-language-204/README.md)）。
- 但在實際網站的帳戶登入、維持與登出流程中，仍存在三個明確的協定與儲存缺口：
  1. **缺少 `SameSite` 2 分鐘 `Lax-allowing-unsafe` 寬限期**：`crates/net/src/cookies/cookie_options.rs` 早已定義並由 `CookieJar::context_for_request` 算出 `SameSiteCookieContext::SameSiteLaxMethodUnsafe`，但 `CanonicalCookie::effective_same_site` 將未指定 `SameSite` 的 cookie 一律當作嚴格 `Lax`。許多既有的企業 SSO、SAML 2.0 HTTP-POST Binding 與 OAuth `form_post` 流程在跨站 top-level `POST` 回跳時依賴 Chrome 的 2 分鐘寬限期，目前會遺失 session／state cookie 導致登入循環失敗。
  2. **不認 `Priority` 屬性**：Google 等大型站點會替關鍵登入 cookie（如 `SID`、`__Secure-1PSID`、`__Secure-3PSID`）標註 `Priority=High`，並將追蹤／實驗 cookie 標為 `Priority=Low`。目前 `ParsedCookie` 忽略 `Priority`，`CookieMonster::garbage_collect` 將全部 cookie 視為 `Medium`；當同一個 eTLD+1 網域（如 `.google.com` 旗下多項服務共用同一組 180 顆上限）寫入超過 180 顆 cookie 時，關鍵登入 cookie 可能早於低優先權 cookie 被淘汰而無故登出。
  3. **未實作 `Clear-Site-Data` HTTP 回應標頭**：現代網站（含 Google 帳戶、GitHub、Microsoft 等）在登出或切換帳號時，常於導覽、redirect 或 `fetch('/logout')` 回應送出 `Clear-Site-Data: "cookies", "storage", "cache"` 或 `"*"`，要求瀏覽器在回應繼續前立刻清掉該來源的 cookie、HTTP cache、記憶體資源快取、`localStorage`、`sessionStorage`、IndexedDB 與 Client Hints `Accept-CH`。目前 machopo 完全忽略此標頭，登出或切換帳號後可能殘留舊 token、快取頁或本地資料庫狀態。
- 上述三項皆屬於純 safe Rust 網路與儲存協定能力，不涉入作業系統金鑰庫 FFI（`os_crypt`）、瀏覽器權限 UI（Storage Access API）或新 WebIDL／V8 綁定（`CookieStore` API），適合收斂為單一獨立 RFC 優先完成，其餘高耦合項目另以獨立 RFC 推進。

### 目標

1. 在 `crates/net/src/cookies/` 實作 `SameSite` 2 分鐘 `Lax-allowing-unsafe` 寬限期（`LAX_ALLOW_UNSAFE_MAX_AGE_SECS = 120`），僅對 `CookieSameSite::Unspecified` 且於 120 秒內建立的 cookie 在 `SameSiteLaxMethodUnsafe`（跨站 top-level 非安全方法導覽）放行；顯式 `SameSite=Lax`／`Strict`、跨站子資源與過期寬限期維持攔截。
2. 在 `crates/net/src/cookies/` 實作 `CookiePriority`（`Low = 0`、`Medium = 1`、`High = 2`）：`ParsedCookie` 大小寫不敏感解析最後一個 `Priority` 屬性、`CanonicalCookie` 攜帶 `priority`、`SqlitePersistentCookieStore` 升級 schema v2（`ALTER TABLE cookies ADD COLUMN priority INTEGER NOT NULL DEFAULT 1;`）、`CookieMonster::garbage_collect` 實作 Chromium 6 輪優先權配額淘汰（`30 / 50 / 70`），並於 CDP `automation_cookies.rs` 讀寫真實 `priority`。
3. 在 `crates/net` 實作 `Clear-Site-Data` 標頭解析（複用 `site::structured_headers::parse_list`）與安全閘控（僅可信網址 `is_potentially_trustworthy`、帶 `credentials` 且具備 `TrustedParams` 與 tuple origin 生效），於 `url_loader.rs` 每一跳（含 redirect 與 401 retry）在 `cookies.set_from_response` 之後、跟隨 redirect 或送出回應頭之前完成全部清除：
   - `"cookies"`：清除該 registrable domain（無則為 host）下符合分區隔離規則的 cookie（第一方清未分區＋當前同站分區；第三方僅清當前 `CookiePartitionKey` 分區，防止跨站登出 DoS），並連動清除該 origin 的 `Accept-CH`。
   - `"cache"`：於 `http_cache/key.rs` 補上 `A → B → A` 跨站祖先分區標記，清除 `HttpCache`（記憶體＋SQLite 磁碟＋進行中 `Recorder` 作廢）中匹配該 origin 與網路分區的項目；並透過 `ClearSiteDataDelegate` 與全有界 `RendererMsg::ClearMemoryCache` 廣播通知同 partition 存活 renderer 移除該 origin 已載入（`Loaded`）的 `dom::ImageCache` 與 `renderer::WebFontStore`（`FontResourceCache`）條目；同時連動清除該 origin 的 `Accept-CH`。
   - `"clientHints"`：僅於第一方上下文（`!storage_key.is_third_party()`，與 Chromium `ClearSiteDataHandler` 一致）清除 `AcceptChStore` 中該 origin 的項目，防止第三方 iframe 洗掉頂層來源的 Client Hints 偏好。
   - `"storage"`：透過 `ClearSiteDataDelegate` 通知 `StoragePartition` 並行清除該 `StorageKey` 的 `DomStorageContext`（`localStorage` 記憶體＋立即刪 SQLite 列＋取消待寫 batch，`sessionStorage` 全分頁記憶體，並無事件清空存活 renderer 快取）與 `IndexedDbHost`（強制中止活躍／排隊交易、關閉存活連線、清除 staging、撤銷對應 `blob_instances` 並立即刪除磁碟 `db-*.sqlite` 與既有 `.deleted-*.sqlite` 退休檔及 `Catalog` 列）。
   - `"*"`：同時清除上述全部支援類型。
4. 擴充 `crates/net`、`crates/indexed_db`、`crates/browser`、`crates/dom`、`crates/renderer`、`crates/shell` 單元與跨行程端對端測試（含 `mutation test`），並納管適用之 WPT `clear-site-data/` 測試與更新 `cookies/samesite/` 對應 metadata。

### 不在範圍內

- **作業系統金鑰庫與 `Cookies` DB 加密（`os_crypt`／`encrypted_value`）**：涉及 macOS Keychain、Windows DPAPI／App-Bound Encryption、Linux Secret Service 的平台 FFI 與 `unsafe` 邊界，另開獨立 RFC。
- **Storage Access API（`document.hasStorageAccess()`／`requestStorageAccess()`、`Sec-Fetch-Storage-Access`）與第三方 Cookie 站點例外 UI**：涉及新 WebIDL 介面、權限模型與工具列泡泡 UI，另開獨立 RFC。
- **`CookieStore` API（`window.cookieStore`、`CookieChangeEvent`）與 `document.cookie` 共用記憶體版本號快取**：涉及新 WebIDL／V8 綁定與跨行程共享記憶體同步，另開獨立 RFC。
- **`SameSite` 考量完整 redirect 鏈（Chromium `kCookieSameSiteConsidersRedirectChain`）**：Chromium 本身預設亦未啟用；本 RFC 維持現有 `context_for_request` 行為。
- **`Clear-Site-Data: "executionContexts"` 重載瀏覽上下文**：Chrome 與 Firefox 均未實作（規範已趨於棄用）；解析時辨識為已知項目但不重載分頁。
- **Service Worker、Cache Storage、File System API、Storage Buckets 的 `Clear-Site-Data` 整合**：machopo 尚未實作上述子系統。

### 預計解決的 `docs/limitations.md` 條目

- 「網路」→ Cookie：
  - 移除「沒有 Chrome 的 2 分鐘的 Lax-allowing-unsafe：剛設的 cookie 不跟著跨網站的 `POST` 導覽」，改述已實作 2 分鐘寬限期。
  - 移除「但不認 `Priority`（全部當 medium，Firefox、Safari 也不認）：帶 `Priority=High` 的 cookie 在超過一個網域 180 筆時可能比 Chrome 早被刪」，改述已實作 `Priority` 持久化與單網域 6 輪配額淘汰。
  - 補記 `Clear-Site-Data` 支援範圍與剩餘限制（不支援 `"executionContexts"`，不含未實作之 Service Worker／CacheStorage）。
- 「Bindings 和 DOM API」→ IndexedDB：
  - 從缺項清單移除「`Clear-Site-Data` 整合」。

## 設計概要

對網頁作者與使用者而言：

- **跨站 `POST` 登入回跳（`Lax-allowing-unsafe`）**：
  - 網站設定 `Set-Cookie: sid=abc; Path=/; Secure; HttpOnly`（未指定 `SameSite`）後 2 分鐘內，使用者在外部身分提供者（IdP）完成驗證並以 `<form method="POST">` 送回原站頂層頁面時，瀏覽器會附帶 `sid=abc`；超過 2 分鐘後、或 cookie 顯式標註 `SameSite=Lax` 時，則不再於跨站 `POST` 附帶。
- **重要登入 Cookie 不易被擠出（`Priority`）**：
  - 網站設定 `Set-Cookie: __Secure-1PSID=...; Secure; HttpOnly; Priority=High` 後，該屬性會隨持久 cookie 寫入 `Cookies` SQLite 資料庫並在重開後保留；當同一 registrable domain 超過 180 顆未分區 cookie 時，會先淘汰超額的 `Low`、再淘汰非 `Secure` 的 `Medium`／`High`，最後才動到 `Secure` 的 `Medium` 與 `High`。
  - DevTools／自動化透過 `Network.getCookies`／`getAllCookies` 讀回真實 `"Low"`／`"Medium"`／`"High"`，透過 `Network.setCookie` 亦可指定 `"priority"`。
- **登出立即清除站點資料（`Clear-Site-Data`）**：
  - 伺服器在可信來源（`https:` 或 `http://localhost`）且帶憑證的回應（不論主框架導覽、子框架、redirect 中間跳、`fetch()`、XHR 或 `<img>`）送出 `Clear-Site-Data: "cookies", "storage", "cache"` 或 `Clear-Site-Data: "*"` 時：
    - 同回應中的 `Set-Cookie` 不會殘留（無論標頭先後順序）；
    - 回應本身不會寫入 HTTP cache；
    - 清除完成後才會跟隨 redirect 或將回應交給頁面，因此下一跳請求與 `await fetch('/logout')` 之後的 JS 立即看見空白的 `document.cookie`、`localStorage`、`sessionStorage` 與 `indexedDB`，既有開啟中的 IndexedDB 連線會被強制關閉且磁碟不殘留檔案，SPA 不重整直接再插入同 URL 圖片或載入同 URL 字型亦會重新抓取。
    - 第三方跨站請求（如惡意頁面嵌入 `<img src="https://target.example/logout">`）受分區隔離約束，無法清掉第一方登入狀態或快取。

對改 machopo 的人而言：

- 所有 `SameSite` 與 `Priority` 規則留在 `crates/net/src/cookies/`；`Clear-Site-Data` 標頭解析與協調放在 `crates/net` 新增的 `clear_site_data` 模組，僅透過極窄的 `ClearSiteDataDelegate` trait 由 `browser::StoragePartition` 掛入，維持 `browser -> net` 單向依賴且不改動既有 `NetworkContext::load*` 呼叫端。
- `DomStorageContext` 複用既有的 `RendererMsg::StorageAreaChanged`（`StorageChange::Clear`、`changed: false`、`source: None`）清空存活 renderer 的 `localStorage` 與 `sessionStorage` 快取而不派發 `storage` 事件；記憶體資源快取清除透過單一全有界 `RendererMsg::ClearMemoryCache { origin: BoundedUrl }` 經 `LiveRendererGate` 廣播。兩者皆於 `done()` 前推入每 renderer FIFO `control_channel`，嚴格先於後續 `ResourceResponse` 抵達 renderer。

## 詳細設計

### 1. `SameSite` 2 分鐘 `Lax-allowing-unsafe` 寬限期（`crates/net/src/cookies/`）

- 常數（`canonical_cookie.rs`）：
  ```rust
  /// Chromium's `kLaxAllowUnsafeMaxAge`: two minutes in which a cookie without
  /// an explicit `SameSite` attribute is still sent on cross-site top-level
  /// unsafe navigations (e.g. POST).
  pub const LAX_ALLOW_UNSAFE_MAX_AGE_SECS: i64 = 120;
  ```
- `EffectiveSameSite` 新增變體：
  ```rust
  enum EffectiveSameSite {
      NoRestriction,
      LaxModeAllowUnsafe,
      LaxMode,
      StrictMode,
  }
  ```
- `CanonicalCookie::effective_same_site(&self, now: Time) -> EffectiveSameSite`：
  - `CookieSameSite::Unspecified`：若 `self.is_recently_created(now)` 則回傳 `EffectiveSameSite::LaxModeAllowUnsafe`，否則回傳 `EffectiveSameSite::LaxMode`。
  - `is_recently_created(&self, now: Time) -> bool`：
    - 檢查 `now >= self.creation` 且 `now.saturating_micros_since(self.creation) <= LAX_ALLOW_UNSAFE_MAX_AGE_SECS * 1_000_000`（`120_000_000` 微秒，不溢位；若系統時鐘回撥造成 `now < self.creation`，不給予永久寬限期）。
  - 其餘三種顯式 `SameSite`（`NoRestriction`、`LaxMode`、`StrictMode`）維持原映射，永遠不享寬限期。
- `CanonicalCookie::include_for_request_url(&self, url: &Url, options: &CookieOptions, now: Time)`：
  - 新增 `now: Time` 參數（呼叫端 `CookieMonster::cookie_list` 已有 `now`）。
  - `EffectiveSameSite::LaxModeAllowUnsafe` 要求 `context >= SameSiteCookieContext::SameSiteLaxMethodUnsafe`；若為 `CrossSite`，加入 `ExclusionReason::SameSiteUnspecifiedTreatedAsLax`。
  - `EffectiveSameSite::LaxMode` 維持要求 `context >= SameSiteCookieContext::SameSiteLax`；對 `Unspecified` 超過 120 秒者在 `SameSiteLaxMethodUnsafe` 加入 `ExclusionReason::SameSiteUnspecifiedTreatedAsLax`，對顯式 `Lax` 加入 `ExclusionReason::SameSiteLax`。
- `CanonicalCookie::is_set_permitted_in_context`：
  - 設定 cookie 仍要求 `context >= SameSiteCookieContext::SameSiteLax`（`context_for_response` 對主框架導覽已固定回傳 `SameSiteLax`，不受 HTTP 方法影響），不需改變。
- 同值替換行為：
  - `CookieMonster::set_canonical_cookie` 既有邏輯在替換同值 cookie 時保留 `old_creation`（異值則改為 `now`），因此重設同值 cookie 不會延長 2 分鐘寬限期，與 Chromium 一致。

### 2. Cookie `Priority` 解析、SQLite v2、6 輪淘汰與 CDP（`crates/net`、`crates/shell`）

- 型別（`crates/net/src/cookies/cookie_constants.rs`，re-export 於 `net::cookies` 與 `net`）：
  ```rust
  /// A cookie's eviction priority (`net::CookiePriority`).
  #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
  pub enum CookiePriority {
      Low = 0,
      #[default]
      Medium = 1,
      High = 2,
  }
  ```
  - `CookiePriority::from_attribute_value(value: &str) -> Self`：ASCII 大小寫不敏感比對 `"low"` → `Low`、`"medium"` → `Medium`、`"high"` → `High`，其他（含空字串）回傳 `Medium`（對齊 Chromium `StringToCookiePriority`）。
- `ParsedCookie`（`parsed_cookie.rs`）：
  - 新增 `priority: Option<usize>`，於 `SetupAttributes` 迴圈記錄最後一個 `"priority"` 屬性索引。
  - 新增 `pub fn priority(&self) -> CookiePriority`（無屬性或屬性值超長被丟棄時回傳 `CookiePriority::Medium`）。
- `CanonicalCookie`（`canonical_cookie.rs`）：
  - 新增 `priority: CookiePriority` 欄位與 `pub fn priority(&self) -> CookiePriority` getter。
  - `CanonicalCookie::create` 帶入 `parsed.priority()`。
  - `CanonicalCookie::from_storage` 與 `CanonicalCookie::create_sanitized` 接受 `priority: CookiePriority`。
- `SqlitePersistentCookieStore`（`sqlite_persistent_cookie_store.rs`）：
  - `MIGRATIONS` 新增第 2 版：
    ```sql
    ALTER TABLE cookies ADD COLUMN priority INTEGER NOT NULL DEFAULT 1;
    ```
  - `load()` `SELECT` 增加 `priority`，經 `priority_from_storage(i64) -> Option<CookiePriority>`（`0 => Low`, `1 => Medium`, `2 => High`，其餘 `None` 略過該列）。
  - `add()` `INSERT OR REPLACE` 寫入 `priority_to_storage(cookie.priority())`。
  - 既有 v1 資料庫開啟時由 `sql::Database::migrate` 自動升版，舊列預設為 `1`（`Medium`）。
- `CookieMonster::garbage_collect`（`cookie_monster.rs`）：
  - 新增常數（與 Chromium `cookie_monster.h` 一致）：
    ```rust
    pub const DOMAIN_COOKIES_QUOTA_LOW: usize = 30;
    pub const DOMAIN_COOKIES_QUOTA_MEDIUM: usize = 50;
    pub const DOMAIN_COOKIES_QUOTA_HIGH: usize = 70;
    ```
    不變式：`30 + 50 + 70 = 150 = DOMAIN_MAX_COOKIES - DOMAIN_PURGE_COOKIES`。
  - 當某 registrable domain 未分區 cookie 超過 `DOMAIN_MAX_COOKIES`（180）且清除過期後仍超過 180 時，計算 `remaining = count - 150`，依 Chromium `CookieMonster::GarbageCollect` 的 6 輪順序執行 `purge_least_recent_priority(key, priority, quota, remaining, protect_secure)`：
    1. `(Low, 30, protect_secure: true)`
    2. `(Low, 30, protect_secure: false)`
    3. `(Medium, 50, protect_secure: true)`
    4. `(High, 70, protect_secure: true)`
    5. `(Medium, 50, protect_secure: false)`
    6. `(High, 70, protect_secure: false)`
  - 每輪邏輯：
    - 統計該 `key` 中未分區且 `cookie.priority() == priority` 的總數 `tier_count`。
    - 若 `remaining == 0` 或 `tier_count <= quota`，該輪刪 0 顆。
    - 否則該輪配額上限為 `limit = remaining.min(tier_count.saturating_sub(quota))`，從同 `priority` 且符合 `!protect_secure || !cookie.is_secure()` 的候選中，依 `least_recently_used`（`last_access`, `creation`, `order`）刪除最多 `limit` 顆並從 `remaining` 扣除。
    - 數學保證：因 `(low - 30)^+ + (med - 50)^+ + (high - 70)^+ >= (low + med + high) - 150 = purge_goal`，6 輪結束時 `remaining` 必為 0，不會出現刪不滿目標或過度保護死鎖。
  - 全域 3,300 顆淘汰（`purge_jar`）與 CHIPS 分區淘汰（`garbage_collect_partitioned`）照 Chromium 維持不依 `Priority` 分層。
- CDP（`crates/shell/src/automation_cookies.rs`）：
  - `cookie_json` 將 `"priority"` 改由 `cookie.priority()` 映射為 `"Low"`／`"Medium"`／`"High"`。
  - `cookie_from_params` 讀取可選 `"priority"` 欄位（省略預設 `Medium`；給定非 `"Low"`／`"Medium"`／`"High"` 字串或非字串型別回 `INVALID_PARAMS`）。

### 3. `Clear-Site-Data` 解析、協調與各子系統清除

#### 3.1 標頭解析與安全閘控（`crates/net` 新增 `clear_site_data` 模組）

- 資料型別：
  ```rust
  #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
  pub(crate) struct ClearSiteDataTypes {
      pub(crate) cookies: bool,
      pub(crate) cache: bool,
      pub(crate) storage: bool,
      pub(crate) client_hints: bool,
  }
  ```
- 解析函式 `parse_clear_site_data(headers: &[(String, String)]) -> ClearSiteDataTypes`：
  - 收集所有 `name.eq_ignore_ascii_case("clear-site-data")` 的標頭值，以 `site::structured_headers::join_header_values`（`", "`）合併。
  - 呼叫既有無 panic 的 `site::structured_headers::parse_list` 解析為 RFC 8941 Structured List（若整條語法非法回 `None`，不清除任何資料）。
  - 遍歷成員：僅辨識 `Member::Item(ParameterizedItem { item: Item::String(s), .. })`（區分大小寫，符合 W3C Clear-Site-Data 規範與 RFC 8941）：
    - `"cookies"` → `cookies = true; client_hints = true;`
    - `"cache"` → `cache = true; client_hints = true;`
    - `"storage"` → `storage = true;`
    - `"clientHints"` → `client_hints = true;`
    - `"*"` → `cookies = true; cache = true; storage = true; client_hints = true;`
    - `"executionContexts"` 及其他未知字串／非字串 token → 靜默忽略（不影響同標頭其他合法項目）。
- 資格檢查（`url_loader.rs` 每一跳）：
  - 必須同時滿足：
    1. `credentials == true`（`credentials: 'omit'` 與 COEP `credentialless` 跳過）；
    2. `let Some(trusted) = request.trusted.as_ref()`（Browser 內部無 `TrustedParams` 請求跳過）；
    3. `crate::cookies::is_potentially_trustworthy(&wire_url)`（非可信 `http:` 跳過）；
    4. `wire_url.origin().is_tuple()`。
  - 執行時機：在 `cookies.set_from_response(&wire_url, request.trusted.as_ref(), &raw.headers)` **之後**（401 Basic challenge retry 前後各自執行，且 401 retry 重送前會剝除舊 `Cookie` 標頭並重新向 `CookieJar` 取值，避免殘留已清除的 cookie），且在跟隨 redirect 或組裝 `Response` 回交 `UrlLoaderClient` **之前** `.await` 至全部清除完成。
  - 因此：
    - 同回應中 `Set-Cookie` 與 `Clear-Site-Data: "cookies"`／`"*"` 不論先後順序，cookie 皆會被清掉（通過 WPT `set-cookie-before-clear-*` 與 `set-cookie-after-clear-*`）。
    - 同回應中 `Cache-Control: max-age=...` 與 `Clear-Site-Data: "cache"`／`"*"` 不會寫入 cache（進行中的 `Recorder` 被作廢，通過 WPT `clear-cache.https.html` 前兩項）。
    - Redirect 下一跳與 `await fetch()` 後的頁面 script 立即看到已清空的狀態。

#### 3.2 `net` 內子系統清除

- **`CookieJar::clear_site_data(&self, url: &Url, trusted: &TrustedParams)`**（`crates/net/src/cookies/cookie_jar.rs`）：
  - 呼叫前確保已 `wait_for_load().await`。
  - 計算 `hop = Hop::new(url, trusted)` 與目標網域鍵 `target_key = cookie_monster::key(host)`（即 `registrable_domain_of(host).unwrap_or(host)`）。
  - 遵守分區隔離：
    - 第一方上下文（`hop.site_for_cookies.is_first_party_schemeless(url)`）：刪除 `target_key` 下所有「未分區（`!cookie.is_partitioned()`）」或「屬於 `hop.partition_key`」的 cookie。
    - 第三方上下文（`!hop.site_for_cookies.is_first_party_schemeless(url)`）：僅刪除 `target_key` 下「屬於 `hop.partition_key`」的分區 cookie（若 `hop.partition_key` 為 `None` 則不刪任何 cookie），絕不動第一方未分區 cookie。
  - `CookieMonster` 刪除同時會透過 `PersistentCookieStore::delete_cookie` 排入 SQLite 批次刪除。
- **`HttpCache` 鍵格式升級與選擇性清除**（`crates/net/src/http_cache/`）：
  - 在 `http_cache/key.rs` 補上雙重分區（`A → B → A`）跨站祖先標記：
    - 當非主框架導覽（`request.destination != RequestDestination::Document`）且 `top == frame` 但 `trusted.site_for_cookies` 不匹配 `top`（即中間經過跨站祖先，如 `A → B → A`）時，在 `_dk_` 後插入 `x_` 標記：`{0|1}/0/_dk_{s_}{cn_}{x_}{top} {frame} {spec}`。
    - 主框架導覽與純第一方（`A → A`）鍵字串維持完全不變，既有測試零破壞。
    - 定義 `CachePartition { top_site: String, frame_site: String, cross_site_ancestor: bool }` 與 `partition_for(request, url)`（與 `cache_key` 共用完全一致的推導規則），以及 `key_matches(cache_key: &str, origin: &Origin, partition: &CachePartition) -> bool`：比對 `top`、`frame`、`cross_site_ancestor` 與 `Url::parse(spec).is_ok_and(|u| u.origin() == *origin)`，同時涵蓋 `0/` 與 `1/`、`s_` 與 `cn_` 變體，不影響子網域或其他網路分區。
  - `HttpCache::clear_for_origin_and_partition(&self, origin: &Origin, partition: &CachePartition, done)`：
    - 擴充 `State::writing` 使每個進行中寫入鍵追蹤個別 `doomed: bool`（或保存 per-key generation）；命中匹配條件的進行中寫入設為 `doomed = true`（磁碟後端亦於 `SqlStore` 放棄該 `writing` 列），使 `Recorder::finish` 放棄寫入，**且不誤殺其他無關 origin 的進行中寫入**。
    - `MemoryBackend::remove_matching(&mut self, predicate)`：同步移除 `entries` 與 `by_use` 並扣減 `size`。
    - `DiskBackend::remove_matching(&mut self, predicate, done)`：同步從記憶體 `index` 移除全部匹配鍵並扣減 `size`（後續 load 立刻 cache miss），送 `Op::RemoveKeys(keys, done)` 到 `SqlStore` 執行緒，在單一 SQLite transaction 內批次刪除 `blobs` 與 `resources`（含 matching `writing`），完成後呼叫 `done()`。
- **`AcceptChStore::clear_origin(&self, origin: &Origin)`**（`crates/net/src/client_hints.rs`）：
  - 鎖定 `inner` 執行 `self.entries.remove(origin)`；僅在 `!storage_key.is_third_party()`（第一方上下文）呼叫，避免第三方嵌入頁清除頂層來源的 `Accept-CH` 偏好。

#### 3.3 `net` ↔ `browser` 協調、`"storage"` 與記憶體資源快取清除

- **Delegate 介面（`crates/net` 新增 `clear_site_data` 模組與 `crates/net/src/lib.rs`）**：
  ```rust
  /// Browser-side hook invoked by `NetworkContext` when a response carries
  /// `Clear-Site-Data`.
  pub trait ClearSiteDataDelegate: Send + Sync {
      /// Clears DOM storage and IndexedDB for `storage_key` and invokes `done`
      /// once all storage backends have finished.
      fn clear_storage(&self, storage_key: site::StorageKey, done: Box<dyn FnOnce() + Send>);

      /// Notifies live renderers in this partition to evict loaded in-memory
      /// resource caches (`ImageCache`, `FontResourceCache`) for `origin`.
      /// Dispatched onto each renderer's FIFO control channel before the
      /// response continues so subsequent loads see the evicted state.
      fn clear_memory_cache(&self, origin: url::Origin);
  }
  ```
  - 透過 `NetworkContext::set_clear_site_data_delegate(&self, delegate: Arc<dyn ClearSiteDataDelegate>)`（底層由 `NetworkContext` 與 `NetworkService` 共用的 `Arc<std::sync::OnceLock<Arc<dyn ClearSiteDataDelegate>>>` 設定，零鎖、不須走 `Job` 排隊且無啟動順序循環依賴），在 `StoragePartition::new` 建好 `dom_storage`、`indexed_db` 與 `live_renderers` 後立刻註冊。
  - 計算該跳的 `StorageKey`：
    - 若 `trusted.is_main_frame_navigation`：`StorageKey::first_party(&wire_url.origin())`。
    - 否則：若 `top_site = top_frame_site_at(&wire_url, trusted)` 存在（非 opaque），則 `ancestor_chain_bit = if site_for_cookies.is_first_party_schemeless(&wire_url) { SameSite } else { CrossSite }`，並以 `StorageKey::from_parts(wire_url.origin(), top_site, ancestor_chain_bit)`（於 `crates/site` 補一個精簡建構子）建出；若為 opaque 頂層或 opaque origin 則跳過（無持久 storage）。
  - `StoragePartition` 的 delegate 實作：
    - `clear_storage`：使用 RAII `ClearStoragePermit`（內含 `Arc<ClearStorageBarrier>`，初值 `2` 搭配 `Mutex<Option<Box<dyn FnOnce() + Send>>>`），並行送出 `dom_storage.clear_for_storage_key(key.clone(), ...)` 與 `indexed_db.clear_for_storage_key(key, ...)`，兩者皆完畢或任何一端因關閉而釋放 permit 時保證呼叫外層 `done()` 一次且永不掛死；`DomStorageContext` 與 `IndexedDbContext` 亦於關閉路徑主動檢查 `closed` 並排空未處理的清除回呼。
    - `clear_memory_cache`：若 `origin.is_tuple()` 且可轉為 `BoundedUrl`，透過 `live_renderers.broadcast(|| RendererMsg::ClearMemoryCache { origin: origin.clone() })` 推入同 partition 每個存活 renderer 的 FIFO `control_channel`（`SendError` 照既有規則忽略已斷線對端並記錄）。
- **存活 Renderer 記憶體快取清除（`crates/protocol`、`crates/browser`、`crates/dom`、`crates/renderer`）**：
  - `crates/protocol/src/renderer.rs` 新增全有界訊息變體（附 `/// @boundary size=bounded(2MiB); auth=browser->renderer`，零 `legacy_unbounded`）並重跑 `scripts/protocol_overview.py` 更新 `crates/protocol/MESSAGES.md`：
    ```rust
    /// Clears loaded in-memory resource caches (`ImageCache`, `FontResourceCache`)
    /// for `origin` in response to `Clear-Site-Data: "cache"` / `"*"`.
    /// @boundary size=bounded(2MiB); auth=browser->renderer
    ClearMemoryCache { origin: crate::BoundedUrl },
    ```
  - `LiveRendererGate`（`crates/browser/src/storage_partition.rs`）：由 `HashSet<u64>` 改存 `HashMap<u64, RendererSender>`，於 `register(renderer_id, to_renderer)` 存入 sender，提供 `broadcast(&self, msg: RendererMsg)` 鎖外送出（複製 sender 列表後釋放讀鎖再逐一 `send(None, ...)`，不持鎖呼叫 IPC）。
  - `crates/dom/src/image.rs` 新增 `Cx::clear_loaded_images_for_origin(&self, origin: &url::Origin)`：移除 `ImageCache::entries` 中 `Url::parse(&key.url).is_ok_and(|u| u.origin() == *origin)` 且狀態為 `CacheEntry::Loaded(..)` 的項目並同步移除對應 `users` 紀錄（保留進行中 `CacheEntry::Loading` 與頁面上已繪製 `<img>` 元件自身持有的 `Image`）。
  - `crates/renderer/src/web_fonts.rs` 新增 `WebFontStore::clear_loaded_cache_for_origin(&mut self, origin: &url::Origin)`：移除 `FontResourceCache` 中 URL 屬於該 `origin` 且已完成載入的條目（保留進行中抓取與已掛入 `DocumentFontSet` 的 `Arc`）。
  - `crates/renderer/src/render_thread.rs` 收到 `RendererMsg::ClearMemoryCache { origin }` 時解析 origin 並呼叫上述兩者。
- **`DomStorageContext::clear_for_storage_key(&self, key: StorageKey, done: Box<dyn FnOnce() + Send>)`**（`crates/browser/src/dom_storage.rs`、`crates/dom/src/storage.rs`）：
  - 新增 `Task::ClearForStorageKey { key, done }` 於 `"LocalStorage"` 背景執行緒處理：
    1. `localStorage`（`namespace: None`）：
       - 清除記憶體 `self.areas` 中 `AreaKey { namespace: None, key }`（若存在）。
       - 若 `key.serialize()` 為 `Some(serialized)`：移除待寫 `self.batches.remove(&serialized)`，並**立即**對 SQLite 執行 `DELETE FROM items WHERE storage_key = ?1`（僅在資料庫已開啟或磁碟檔已存在時執行，避免清空從未用過 `localStorage` 的來源反而空建 SQLite 檔）。
    2. `sessionStorage`（`namespace: Some(_)`）：
       - 清空記憶體 `self.areas` 中所有 `place.key == key` 的分頁區域。
    3. 通知存活 renderer：
       - 遍歷 `self.renderers`，凡 `by_key` 含任何 `place.key == key`（無論 `namespace` 為 `None` 或 `Some(_)`）的 area，發送：
         ```rust
         RendererMsg::StorageAreaChanged {
             area: their_area,
             change: StorageChange::Clear,
             old_value: None,
             changed: false, // 清空本地快取但不派發 window `storage` 事件
             url: BoundedUrl::default(),
             source: None,
         }
         ```
       - 在 `crates/dom/src/storage.rs` 的 `storage_area_changed` 放寬：當 `mutation == StorageMutation::Clear && source.is_none() && !changed` 時，同步適用於 `StorageKind::Session` 與 `StorageKind::Local`（清空 `entry.items` 中非 pending key；`Session` 無 pending 故全部清空；且因 `!changed` 不派發 `storage` 事件）。
    4. 最後呼叫 `done()`（確保所有 `RendererMsg::StorageAreaChanged` 都已早於 `done()` 進入 renderer `control_channel`，嚴格先於 `ResourceResponse` 生效）。
- **`IndexedDbHost::clear_for_storage_key` 與 `IndexedDbEngine::delete_for_storage_key`**（`crates/indexed_db/`、`crates/browser/src/indexed_db.rs`）：
  - `InstanceLocation::Retired` 新增 `storage_key: String` 欄位，記錄退休資料庫所屬 `StorageKey`。
  - `IndexedDbContext` 新增 `Command::DeleteForStorageKey { storage_key, done }`。
  - `IndexedDbEngine::delete_for_storage_key(&mut self, storage_key: &StorageKey, out: &mut Vec<TargetedEvent<R>>)`：
    1. 若 `storage_key.serialize()` 為 `None`（opaque）直接返回。
    2. 蒐集所有屬於該 `sk` 的 `DbKey`：
       - 記憶體中 `self.dbs` 與 `self.evicted_live_instances` 裡所有 `db_key.storage_key == sk`。
       - 若 `self.dir` 存在且目錄已存在，透過 `ensure_catalog()` 列出 `catalog.list(&sk)` 中所有已提交資料庫。
    3. 對每個目標 `db_key` 強制關閉並立即刪除：
       - 若在 `self.dbs` 中：
         - 回滾並中止活躍的 `ActiveTx::Write`（不快照未提交 blob）與所有 `ActiveTx::ReadOnly`、排隊中的 `pending_txs`，對每筆交易發送 `IdbEvent::TransactionAbort { transaction_id, error: IdbError::Abort }` 並清除 `self.tx_index`。
         - 若有 `active_upgrade`，回答 `IdbEvent::OpenError { request_id, error: IdbError::Abort }`。
         - 對每個 `open_connections` 發送 `IdbEvent::ConnectionClosed { connection_id }` 並清除 `self.conn_index`（避免開啟中的連線阻塞清除造成死鎖）。
         - 對排隊中的 `connection_queue` 回答 `OpenError`／`DeleteError`（`IdbError::Abort`）。
         - 關閉並 `drop` `slot.store`（先釋放 Windows SQLite 檔案鎖）。
       - 立即撤銷該資料庫對應的 `blob_instances`（後續 `read_blob_chunk` 回 `BlobError::NotReadable`），並呼叫 `remove_db_files(dir, &filename)` 立即移除磁碟 `db-*.sqlite` 與 `-journal`。
    4. 掃描 `self.blob_instances` 中所有 `InstanceLocation::Retired { storage_key, filename, store }` 且 `storage_key == sk` 的條目：先 `drop(store)` 關閉 handle，移除該條目，並呼叫 `remove_db_files(dir, &fname)` 立即移除既有 `.deleted-*.sqlite` 退休檔。
    5. 透過 `Catalog::remove_for_storage_key(&sk)` 刪除該 `sk` 在 `Catalog` 的全部紀錄。
  - `IndexedDbHost` 收到 `ConnectionClosed`／`TransactionAbort` 後正常派發給 renderer 並清理對應 `staging` 佇列與 `router.version_changes`（全於 `done()` 之前推入 `control_channel`）。

### 測試

- **單元與模組測試**：
  - `crates/net`（cookies）：
    - `Lax-allowing-unsafe`：`creation + 0s`、`119s`、`120s` 放行跨站 top-level `POST`，`121s` 拒絕；`now < creation`（時鐘回撥）不放行；顯式 `SameSite=Lax`／`Strict` 於 `0s` 即拒絕；`CrossSite` 子資源於 `0s` 即拒絕；同值覆寫不重置 120 秒計時；異值覆寫重置計時。
    - `Priority`：`ParsedCookie` 解析各種大小寫、重複屬性最後者勝、未知值與超長值回退 `Medium`；`SqlitePersistentCookieStore` v1→v2 schema 遷移與 round-trip 讀寫；`CookieMonster::garbage_collect` 驗證全部 6 輪淘汰順序（含「非 `Secure` 的 `High` 早於 `Secure` 的 `Medium`」、配額 `30/50/70` 邊界、總數恆收斂至 150）。
    - `Clear-Site-Data`：RFC 8941 標頭解析（單項、多項、多行合併、`"*"`、未知字串忽略、未引號 token 忽略、非法語法拒收）；資格閘控（`http:` 非 localhost 忽略、`credentials: omit` 忽略、無 `TrustedParams` 忽略）；`Set-Cookie` 與 `Clear-Site-Data` 雙向順序皆清空；redirect 中間跳清除後下一跳不帶舊 cookie 也不命中舊 cache；`http_cache/key.rs` 的 `A → B → A` 跨站祖先標記；`HttpCache` 僅清同 origin＋同 partition（不動子網域、不動他站分區、不動 `A → B → A` 跨分區、作廢進行中 `Recorder`、不傷其他 origin 寫入）；`AcceptChStore` 隨 `"clientHints"`／`"cookies"`／`"cache"`／`"*"` 清除；`CookieJar` 第三方上下文僅清分區 cookie 不動第一方。
  - `crates/indexed_db`：`delete_for_storage_key` 於有開啟連線、進行中 `readwrite`/`readonly`/`versionchange` 交易、磁碟與記憶體雙模式、含活躍 `Blob` lease 與既有 `.deleted-*.sqlite` 退休檔時不死鎖、正確送出 `ConnectionClosed`／`TransactionAbort`、撤銷 lease（讀取回 `NotReadable`）、立即清光所有磁碟檔與 `Catalog`、不影響同 origin 不同分區或其他 origin。
  - `crates/dom` 與 `crates/renderer`：`Cx::clear_loaded_images_for_origin` 移除同 origin `Loaded` 條目並保留 `Loading` 與不同 origin；`WebFontStore::clear_loaded_cache_for_origin` 移除同 origin 已載入字型快取並保留其他 origin 與進行中抓取；`storage_area_changed` 允許無事件清空 `sessionStorage` 與 `localStorage`。
  - `crates/browser`：`DomStorageContext::clear_for_storage_key` 清空 `localStorage`（含取消待寫 batch 與立即刪 SQLite）與 `sessionStorage`、向存活 renderer 送出無事件清除訊息、不影響其他 `StorageKey`；`LiveRendererGate::broadcast` 送出 `ClearMemoryCache`；`StoragePartition` 整合驗證單一 HTTP 回應同步清除全部儲存面。
  - `crates/shell`：CDP `Network.getCookies`／`setCookie` 的 `priority` 讀寫與非法值拒絕；跨行程端對端測試（主頁 `fetch('/logout')` 與導覽觸發 `Clear-Site-Data: "*"` 後，同頁與分頁立即看到 `document.cookie`、`localStorage`、`sessionStorage`、`indexedDB`、HTTP cache、`ImageCache`、`FontResourceCache` 與 `Accept-CH` 全數清空且不派發 `storage` 事件）。
- **WPT**：
  - 本機執行 `cookies/` 全目錄（確認 `form-post-blank.https.html` 與 `form-post-blank-reload.https.html` 結果並更新 metadata）。
  - 本機執行 `clear-site-data/`（涵蓋 `clear-cache.https.html`、`clear-cache-partitioning.tentative.https.html`、`set-cookie-{before,after}-clear-{all,cookies}.https.html`、`navigation.https.html` 等）並納管適用檔案進 `tests/wpt/include.txt`。
- **Mutation Test**：
  - 每階段針對新寫／改動邏輯建立暫存 mutation spec，跑完後刪除暫存 spec 並於 `progress.md` 記錄結果。

### 分階段

1. **第 1 階段：`SameSite` `Lax-allowing-unsafe` 與 Cookie `Priority`（`crates/net`、`crates/shell`）**
   - 實作 2 分鐘 `Lax-allowing-unsafe` 寬限期、`CookiePriority` 解析／SQLite v2 遷移／6 輪配額淘汰、以及 CDP `priority` 讀寫。
   - 補齊 `net`／`shell` 單元與整合測試、跑 WPT `cookies/` 並更新 `.ini`、跑第 1 階段 mutation test。
2. **第 2 階段：`Clear-Site-Data` 標頭解析與 `net` 內子系統清除（`crates/net`）**
   - 實作 `clear_site_data` 模組（RFC 8941 解析、安全閘控、`ClearSiteDataDelegate` trait）、`CookieJar::clear_site_data`（分區隔離）、`http_cache/key.rs` 的 `A → B → A` 跨站祖先標記與 `HttpCache::clear_for_origin_and_partition`（記憶體＋SQLite 磁碟＋單鍵 `Recorder` 作廢）、`AcceptChStore::clear_origin`，並接線進 `url_loader.rs` 與 `NetworkContext`。
   - 補齊 `net` 整合測試（含 redirect、401 retry、`Set-Cookie` 雙向順序、分區隔離、磁碟與記憶體 cache 雙後端）與第 2 階段 mutation test。
3. **第 3 階段：`StoragePartition` `"storage"` 與存活 Renderer 記憶體快取清除、WPT 與收尾（`crates/site`、`crates/protocol`、`crates/dom`、`crates/renderer`、`crates/indexed_db`、`crates/browser`、`crates/shell`、`docs/`）**
   - 新增全有界 `RendererMsg::ClearMemoryCache`（同步更新 `crates/protocol/MESSAGES.md`），升級 `LiveRendererGate` 支援廣播，實作 `Cx::clear_loaded_images_for_origin`、`WebFontStore::clear_loaded_cache_for_origin`、`DomStorageContext::clear_for_storage_key`（含 `dom::storage` 無事件清空 `sessionStorage`）、`IndexedDbEngine::delete_for_storage_key`（撤銷 `blob_instances` 並立即刪所有磁碟檔與退休檔）與 `IndexedDbHost` 清理，於 `StoragePartition::new` 註冊 `ClearSiteDataDelegate`。
   - 補齊 `dom`／`renderer`／`indexed_db`／`browser`／`shell` 跨行程端對端測試、跑並納管適用之 WPT `clear-site-data/`、跑第 3 階段 mutation test、更新 `docs/limitations.md` 與相關 crate `README.md`。

## 缺點

- **WPT `cookies/samesite/form-post-blank*.https.html` 與規範嚴格端差異**：啟用 2 分鐘 `Lax-allowing-unsafe` 後，與 Chrome 預設行為一致，但在這兩支 WPT 中緊接建立後立刻發出的跨站 `POST` 會附帶 `samesite_unspecified`（需於 metadata 標記預期並註明理由，同 Chrome 預設）。
- **`Cookies` SQLite schema 升版至 v2**：新版本寫出的 `Cookies` 資料庫無法被未升級的舊版 machopo 開啟（`sql::Error::Newer`）；既有 v1 資料庫可自動無痛遷移至 v2。
- **HTTP cache 選擇性清除掃描記憶體索引**：`Clear-Site-Data: "cache"` 需線性掃描 `MemoryBackend::entries` 或 `DiskBackend::index`（全在記憶體，通常數千至數萬筆，微秒至亞毫秒級），對登出這類低頻事件成本極低，但比全清多了一次鍵值解析與 SQLite 批次刪除。
- **`Clear-Site-Data` 延遲單次回應交付**：收到帶有效 `Clear-Site-Data` 的回應時，該請求須等待磁碟 cache、`localStorage` SQLite 與 IndexedDB 清除完畢才繼續；不帶此標頭的一般請求零開銷（僅一次回應標頭掃描）。
- **IndexedDB 登出後既有未讀取 `Blob` 失效**：依決定 #5，頁面若在登出前從 IndexedDB 讀出 `Blob` 卻未消費內容，登出後讀取會失敗（`NotReadableError`），換取磁碟零殘留的隱私保證。

## 理由和其他做法

- **為什麼先切網路與儲存協定三項，把 `os_crypt`、Storage Access API 與 `CookieStore` API 拆開？**
  - 三者性質完全不同：本 RFC 全在安全 Rust 內補齊網路與儲存協定，改動集中、風險低、無平台 FFI 簽章／權限彈窗／新 WebIDL 表面；`os_crypt` 需要三平台金鑰庫 FFI 與 `unsafe` 審查，Storage Access API 需要權限架構與 UI 泡泡，`CookieStore` 需要新 V8 介面與跨行程事件／版本號同步。切開讓每一份 RFC 範圍清晰、易於審查與驗收。
- **`Clear-Site-Data: "cookies"` 為何遵守分區隔離而非全域清掉整個 registrable domain？**
  - machopo 預設封鎖未分區第三方 cookie（同 Safari），若允許第三方請求清掉第一方未分區 cookie，任何跨站頁面嵌一張 `<img src="https://target/logout">` 即可強制登出使用者或探測登入狀態；遵守分區隔離同時符合 CHIPS 語意與最小權限原則。
- **各項設計取捨與未選方案**：詳見下方「已決定的事項」。
- **不做會怎樣？**
  - 傳統 SSO／SAML 跨站 `POST` 登入持續失敗；Google 等多服務共用大網域在 cookie 數逼近 180 時隨機遺失登入 session；所有依賴 `Clear-Site-Data` 登出或切換帳號的網站會殘留舊 cookie、快取與本機儲存資料。

## 先例

- **Chromium**：
  - `net/cookies/canonical_cookie.cc`（`kLaxAllowUnsafeMaxAge = base::Minutes(2)`、`GetEffectiveSameSite`、`IsRecentlyCreated`）；預設開啟 2 分鐘寬限期，僅在 `--enable-features=SameSiteDefaultChecksMethodRigorously` 時關閉。
  - `net/cookies/cookie_monster.cc`（`CookiePriority` 0/1/2、`kDomainCookiesQuotaLow/Medium/High = 30/50/70`、6 輪淘汰順序：Low non-secure → Low secure → Medium non-secure → High non-secure → Medium secure → High secure；全域與 CHIPS 分區淘汰不看 `Priority`）。
  - `content/browser/browsing_data/clear_site_data_handler.cc`（僅可信來源＋帶憑證請求生效、RFC 8941 標頭解析、`"cookies"` 按 registrable domain 並尊重分區、`"cache"` 與 `"storage"` 按 origin／`StorageKey`、`"cookies"`/`"cache"`/`"*"` 連動清 Client Hints、`"executionContexts"` 未實作、IndexedDB 強制關連線並直接清除磁碟檔案、同步清 Blink `MemoryCache`、等待清除完成才繼續 redirect 或交付回應）。
- **Firefox / Safari**：
  - Firefox 與 Safari 均不實作 `Priority`（視為全部同等）；Firefox 實作了 2 分鐘 `Lax-allowing-unsafe` 與 `Clear-Site-Data`（`"cookies"`、`"cache"`、`"storage"`、`"*"`，不實作 `"executionContexts"`）；Safari 亦實作 `Clear-Site-Data`（不實作 `"executionContexts"`）。
- **與 Chromium 刻意不同的地方**：
  - 本 RFC 不實作 `Clear-Site-Data` 的 DevTools Console 警告訊息（標頭語法錯誤或非 HTTPS 來源靜默忽略，與目前 `Set-Cookie` 拒絕原因尚未串接 DevTools 一致）。

## 已決定的事項

2026-12-16 逐條確認：

1. **`SameSite` 2 分鐘 `Lax-allowing-unsafe` 寬限期（選 1A）**：一律啟用 120 秒寬限期（對齊真實 Chrome 預設行為），更新 `tests/wpt/metadata/cookies/samesite/form-post-blank*.https.html.ini` 標註對應 Chrome 預設 2 分鐘寬限期的預期結果，並於 `crates/net` 以可控 `Time` 完整覆蓋 119s／120s／121s 與全部邊角。不選 1B（測試專用關閉 flag）以免測試路徑偏離真實瀏覽器，不選 1C（不實作）以解決跨站 `POST` SSO／SAML 登入相容性。
2. **Cookie `Priority` CDP 暴露（選 2A）**：同步支援 CDP `Network.Cookie.priority` 輸出真實 `"Low"`／`"Medium"`／`"High"`，並於 `Network.setCookie`／`setCookies`／`Storage.setCookies` 接受可選 `"priority"`（省略預設 `"Medium"`，非法值回 `INVALID_PARAMS`）。不選 2B（CDP 寫死 `"Medium"`），以極小改動維持 DevTools 一致性與端對端可測性。
3. **`Clear-Site-Data` `net` ↔ `browser` 協調介面（選 3A）**：在 `crates/net` 定義窄 trait `ClearSiteDataDelegate`，由 `StoragePartition::new` 透過 `OnceLock` 注入 `NetworkContext`，於 `url_loader.rs` 單點攔截每一跳回應並等待清除完成。不選 3B（擴充 `UrlLoaderClient` 由各呼叫端各自暫停與清除），以避免重複接線及漏接 `AtRedirects::Follow`／同步 XHR／keepalive。
4. **`Clear-Site-Data` 標頭語法解析（選 4a-A）**：複用既有無 panic、帶成員上限的 `site::structured_headers::parse_list`（RFC 8941 Structured List），未知字串與未引號 token 忽略，語法損毀整條拒收。不選 4a-B（自寫寬鬆逗號解析器），避免維護第二份不可信標頭解析器並對齊現代 Chromium 與 W3C 規範。
5. **`Clear-Site-Data: "cache"` 存活 renderer 記憶體快取清除（選 4b-B）**：除清除 `HttpCache` 外，新增單一全有界 `Browser → Renderer` 訊息 `RendererMsg::ClearMemoryCache { origin: BoundedUrl }`（`MaxWireLen`，零 `legacy_unbounded`，與進行中的 [RFC 0219](../0219-renderer-to-browser-content/README.md) 零邏輯衝突），由 `StoragePartition` 經升級後的 `LiveRendererGate` 廣播通知存活 renderer 移除該 origin 已載入（`Loaded`）的 `dom::ImageCache` 與 `renderer::WebFontStore` 條目（不影響已繪製元素與進行中抓取）。不選 4b-A（僅清 `HttpCache`），一次收乾淨 SPA 不重載登出後重用同 URL 圖片／字型的缺口，避免日後返工。
6. **`http_cache/key.rs` 雙重分區（`A → B → A`）跨站祖先標記（選 4c-A）**：於 `crates/net/src/http_cache/key.rs` 補上跨站祖先位元（`x_`，約 15 行），修補 `A → B → A` 與第一方 `A` 的快取分區碰撞並完整通過 WPT `clear-cache-partitioning.tentative.https.html` 全部 10 項。不選 4c-B（維持舊格式並把 2 項 WPT 標為失敗）。
7. **IndexedDB `Clear-Site-Data: "storage"` 活躍 `Blob` lease 刪檔策略（選 5A）**：於 `InstanceLocation::Retired` 記錄 `storage_key`，強制清除時先關閉並 `drop` 全部存活與退休的 SQLite 連線，立即撤銷對應 `blob_instances`（後續讀取回 `NotReadable`）並立即從磁碟刪除所有 `db-*.sqlite` 與既有 `.deleted-*.sqlite` 退休檔。不選 5B（改名退休保留檔案），確保登出後磁碟零敏感殘留。

- **實作期間順帶修正的跨程序互動缺陷**：
  - `url_loader.rs` 401 Basic challenge retry 先前沿用初始 `sent` 的舊 `Cookie` 標頭，實作第 2 階段整合測試時抓出 401 回應帶 `Clear-Site-Data: "cookies"` 後重送仍帶舊 cookie，已修正為重送前剝除舊 `Cookie` 標頭並重新向 `CookieJar` 取值。
  - WPT `clear-site-data/clear-cache-partitioning.tentative.https.html` 第 6 個子測試揭露跨站 popup 連續呼叫 `window.opener.postMessage(...); window.close()` 時，因跨程序 `postMessage` 排進送出端任務佇列而 `window.close()` 立即送出 `RequestClose` 拆掉分頁導致訊息遺失。已在 `dom::CxMut::take_forwarded_window_messages` 與 `dom_api::history::flush_forwarded_window_messages` 於送出 `FrameNavigation::Close` 前無重入 JS 地沖刷佇列中的跨程序 `postMessage`（維持 `RouteMessageEvent` 嚴格先於 `RequestClose` 抵達 Browser），使該測試 10/10 全數通過（同時修復 OAuth popup 常見的 `opener.postMessage(...); window.close()` 流程）。

## 待決定

無。

## 之後的可能

- **`os_crypt` 與 `Cookies` DB `encrypted_value` 加密**：獨立 RFC，於 macOS（Keychain）、Windows（DPAPI）、Linux（Secret Service）提供系統金鑰加密持久化 cookie 值。
- **Storage Access API（`document.hasStorageAccess()`／`requestStorageAccess()`、`Sec-Fetch-Storage-Access`）與第三方 Cookie 站點例外 UI**：獨立 RFC，整合 `ContentSettings` 與工具列權限泡泡，解鎖少數依賴跨站 iframe 登入與第三方 cookie 的站點。
- **`CookieStore` API（`window.cookieStore`、`CookieChangeEvent`）與 `document.cookie` 共用記憶體版本號**：獨立 RFC，補齊非同步 Cookie API 與減少 `document.cookie` 讀取同步 IPC。
- **`Clear-Site-Data` 與未來儲存層整合**：未來實作 Service Worker、Cache Storage、File System API、Storage Buckets 時，直接掛入 `ClearSiteDataDelegate` 與 `StoragePartition`。
- **DevTools Console `Clear-Site-Data` 診斷訊息與 Cookie 排除原因上報**。

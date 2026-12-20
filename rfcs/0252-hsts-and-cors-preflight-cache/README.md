# RFC 0252：HSTS（`Strict-Transport-Security`）與 CORS Preflight Cache（`Access-Control-Max-Age`）

- 開始日期：2026-12-20
- 狀態：✅ 已完成：2026-12-20（兩階段全數完成於 Windows 11；驗收與突變測試結果見 `progress.md`，剩餘限制見 `docs/limitations.md`）
- 細節：`details.md`
- 進度：`progress.md`

## 摘要

補齊 machopo 網路層兩項在 [RFC 0237](../0237-csp-and-web-security-roadmap/README.md) 列於「之後的可能」的安全與效能機制：**HTTP Strict Transport Security（HSTS，RFC 6797）** 與 **CORS Preflight Cache（Fetch §4.9、`Access-Control-Max-Age`）**。

已確認的設計（已決定的事項第 1 到 5 條：`1A`、`2A`、`3A`、`4A`、`5A`）：

- **CORS Preflight Cache**（第 1 階段）：在 `net` 新增每 `NetworkContext` 有界純記憶體快取（上限 4,096 筆），沿用 `crates/net/src/http_cache/key.rs` 的三鍵網路分區（`CachePartition`）搭配 `(origin, url_without_fragment, credentials)` 為鍵，完整實作 `Access-Control-Max-Age`（預設 5 秒、上限 7,200 秒、`0` 與非法值不快取）、`Authorization` 不適用 `*` 萬用字元、tainted origin 隔離、`LoadFlags` 略過規則，以及 `Clear-Site-Data: "cache"` 與 `Network.clearBrowserCache` 清除。
- **HSTS**（第 2 階段）：在 `site` 新增無 panic 的 RFC 6797 `Strict-Transport-Security` 標頭解析與祖先網域匹配，在 `net` 新增動態 `TransportSecurityState`（於 `NetworkContextParams.data_directory` 以既有 `crates/sql` ＋ `DatabaseThread` 持久化為 `TransportSecurity` SQLite 資料庫，主機名以 SHA-256 雜湊儲存防明文歷史洩漏；不內建靜態 Preload List），採防跨站 supercookie 策略（頂層導覽與同站第一方讀寫、封鎖跨站第三方寫入與升級），於 `crates/net/src/url_loader.rs` 觸發合成 `307 Internal Redirect`（附 `Non-Authoritative-Reason: HSTS` 與 `Cross-Origin-Resource-Policy: cross-origin`），並於 `crates/net/src/websocket.rs` 同步升級 `ws:` → `wss:`。
- 全數變更收斂在 `site`、`net` 與極少處 `browser`（導覽錯誤頁 URL 更新），**零新外部 crate、零 `unsafe`、零 `protocol`／`viz`／`dom`／`bindings` 改動**，與 [RFC 0250（GPU process）](../0250-gpu-process/README.md) 完全零衝突。

## 動機

### 現況與問題

完整盤點見 `details.md` 的「machopo 現況盤點」：

1. **沒有 HSTS**：`crates/net/src/url_loader.rs` 完全不讀取 `Strict-Transport-Security` 回應標頭，也不記錄已宣告強制加密的網域。使用者再次造訪或頁面發起 `http://` 請求至曾宣告 HSTS 的網域時，machopo 仍會送出明文 HTTP 請求，暴露於降級與中間人攻擊。
2. **CORS Preflight 每次都重送 `OPTIONS`**：`crates/net/src/cors.rs` 與 `crates/net/src/url_loader.rs` 目前完全未解析 `Access-Control-Max-Age`、無快取層。現代 SPA 呼叫跨源 API（帶 `Authorization`、`Content-Type: application/json`、自訂標頭或 `PUT`/`DELETE`/`PATCH`）時，**每一次**請求都多耗一趟 `OPTIONS` RTT；同時 `cors-preflight-cache.any.js.ini` 與 `access-control-basic-allow-preflight-cache.any.js.ini` 仍掛著預期失敗。

### 目標

1. 實作符合 Fetch §4.9 與 Chromium `PreflightCache`／`PreflightController` 語意的 CORS Preflight Cache，解除既有 WPT `.ini` 並納管 `cors/preflight-cache.htm` 與 `cors/preflight-cache-partitioning.sub.window.js`。
2. 實作符合 RFC 6797 的動態 HSTS 標頭解析、記憶體查表與磁碟 SQLite 持久化（SHA-256 主機雜湊）、跨站 supercookie 防護、HTTP(S) 合成 `307 Internal Redirect`（保留 `POST` 與 `UploadBody`、與 COEP／CORP／Referrer／CSP／DevTools 協同正確）及 WebSocket `ws:` → `wss:` 升級。
3. 維持 `protocol` 零擴張與 `site`/`net` 不可信輸入零 panic 約束。

### 不在範圍內

- **靜態 HSTS Preload List**（如 Chromium 的 `transport_security_state_static.json` 與建置期壓縮表）：留於「之後的可能」（見已決定的事項第 1 條）。
- **HPKP（`Public-Key-Pins`）與 Expect-CT**：三家皆已廢除，不做。
- **HTTPS-First Mode / 自動 HTTPS 升級**：屬瀏覽器 UX 升級策略，與 HSTS 不同，不做。
- **DevTools 專屬 HSTS 檢視頁（`chrome://net-internals/#hsts`）或獨立的 CORS Preflight Network 面板列**：前者不在範圍內，後者屬 DevTools Network 面板既有已知限制。
- **`dom_wasm` WIT 與 renderer 端改動**：HSTS 與 CORS Preflight Cache 完全在 `site`／`net`（與 `browser` 錯誤頁微調）完成，與 script engine 無關。

### 要解決的 `docs/limitations.md` 限制

完成時同步更新 `docs/limitations.md` 的「網路」一節：

- 改寫「沒有 HSTS：`Strict-Transport-Security` 不讀、不記，沒有 preload 的清單，`http:` 的網址不因為它改成 `https:`。」→ 記載動態 HSTS 已支援（含持久化、supercookie 防護、合成 307 與 WebSocket 升級），並保留「尚未內建靜態 Preload List」等剩餘限制。
- 更新 CORS 條目中的「preflight 不快取：不是 simple 的跨源請求每次都先送 `OPTIONS`（Chrome 照 `Access-Control-Max-Age` 快取，預設 5 秒）。」→ 記載已支援依網路分區的 CORS preflight cache（預設 5 秒、上限 7,200 秒、4,096 筆有界容量）與其剩餘細節。

## 設計概要

做完之後，從網頁作者與使用者的角度：

- **CORS Preflight Cache**：
  ```http
  HTTP/1.1 204 No Content
  Access-Control-Allow-Origin: https://app.example
  Access-Control-Allow-Methods: PUT, DELETE
  Access-Control-Allow-Headers: authorization, x-trace-id
  Access-Control-Max-Age: 600
  ```
  - 同一站點分區下相同 `(origin, url, credentials)` 在 600 秒內後續相容方法／標頭請求直接跳過 `OPTIONS` 送出實際請求；超時、`max-age=0`／負值、帶未核准的新方法或新標頭、`fetch({ cache: "reload" | "no-store" | "no-cache" })` 或 DevTools 停用快取時重新送出 preflight。
  - 不同頂層站點（跨站內嵌 iframe）與跨源轉址污染的 `Origin: null` 彼此隔離，不共用快取；`Access-Control-Allow-Headers: *` 決不覆蓋 `Authorization`。
  - `Clear-Site-Data: "cache"`／`"*"` 與 `Network.clearBrowserCache` 同步清除快取。

- **HSTS**：
  ```http
  HTTP/1.1 200 OK
  Strict-Transport-Security: max-age=31536000; includeSubDomains
  ```
  - 透過有效 TLS 驗證之 HTTPS 非快取回應收到合法 `Strict-Transport-Security` 後（主機名非原始 IP），記錄該主機（及 `includeSubDomains` 旗標）與到期時間並非同步寫入 profile 的 `TransportSecurity` 資料庫（以主機名 SHA-256 雜湊儲存）。
  - 後續發往該主機（或其子網域）的 `http://` 請求於送出網路前直接產生合成 `307 Internal Redirect` 轉往 `https://`（`:80` 改預設 `443`，自訂埠保留；保留 `POST` 與 body；DevTools 可見 `307 Internal Redirect` 與 `Non-Authoritative-Reason: HSTS`）；`ws://` 連線則直接升級為 `wss://`。
  - 收到 `max-age=0` 時立即移除該主機的 HSTS 紀錄；`Clear-Site-Data` 與 `Network.clearBrowserCache` 不清除 HSTS。

## 詳細設計

完整規範細節、現況接點與逐項對照見 `details.md`。下列設計落實已決定的事項第 1 到 5 條（`1A`、`2A`、`3A`、`4A`、`5A`）。

### 1. CORS Preflight Cache（`crates/net`）

- **新增模組**：於 `crates/net/src/` 新增 `cors_preflight_cache.rs`，由 `NetworkService` 持有 `CorsPreflightCache`（`Arc<Mutex<...>>`），並傳入 `url_loader::load`、`clear_site_data::apply` 與 `Job::ClearHttpCache`。
- **快取鍵（`PreflightCacheKey`）**：
  - `partition: CachePartition`：直接複用 `crates/net/src/http_cache/key.rs` 的 `partition_for(request, &wire_url)`；若回傳 `None`（無 `TrustedParams` 或 opaque 站點），不讀也不寫快取（對齊 HTTP cache 與 Chromium transient `NetworkIsolationKey`）。
  - `origin: String`：取 `cors.request_origin()`（未污染時為發起 origin，跨源轉址污染後為 `"null"`）。
  - `url: String`：自 `wire_url` 去除 fragment（`wire_url` 已去除 userinfo）。
  - `credentials: bool`：`request.credentials == CredentialsMode::Include`。
- **快取項目（`PreflightCacheEntry`）**：
  - `methods: HashSet<String>`（區分大小寫）、`allow_all_methods: bool`（僅 `!credentials` 且含 `*`）。
  - `headers: HashSet<String>`（小寫）、`allow_all_headers: bool`（僅 `!credentials` 且含 `*`）。
  - `expiry: Instant`、`last_used: u64`（LRU 計數）。
  - 命中判定：`now < expiry`，且方法（safelisted 或在 `methods` 中或 `allow_all_methods`）、`Authorization`（若有，必須顯式存在於 `headers`）、其餘全部 `cors_unsafe_request_header_names`（在 `headers` 中或 `allow_all_headers`）皆符合。
- **`Access-Control-Max-Age` 解析**：
  - 單一來源函式置於 `crates/net/src/cors.rs`（或 `cors_preflight_cache.rs`）：缺失或 trim 後全空 → `Duration::from_secs(5)`；全 ASCII 數字解析為 `u64` → 若 `0` 回傳 `None`（不快取並刪除舊鍵），否則 `Duration::from_secs(secs.min(7_200))`；含負號或非數字／非法多值 → `None`（不快取，對齊 Chromium 與 `cors/preflight-cache.htm`）。
- **寫入與合併語意**：
  - 成功完成 preflight 且 `!request.load_flags.disable_cache` 時，若解析出有效 `Duration` 則更新或插入條目（Fetch §4.9 同一 `(origin, url, credentials)` 的單一請求只對應一次最新 preflight 回應，Chromium `PreflightCache::AppendEntry` 直接以新 `PreflightResult` 覆寫同鍵條目；若 `max-age=0` 則移除既有條目）。
  - 當實際請求的 `OPTIONS` preflight 失敗時，移除對應鍵以避免殘留過期或不一致狀態。
  - 上限 `MAX_PREFLIGHT_CACHE_ENTRIES = 4_096`；超限時先清除所有 `expiry <= now` 條目，仍滿再逐出 `last_used` 最舊條目。
- **`LoadFlags` 與清除**：
  - 查詢條件：`!(request.load_flags.validate_cache || request.load_flags.bypass_cache || request.load_flags.disable_cache)`（對齊 Chromium `PreflightController::RetrieveCacheFlags`）。
  - `clear_site_data::apply` 於 `types.cache` 觸發時，移除 `CorsPreflightCache` 中與該 `origin` 及 `partition` 相符（目標 URL origin 符合清除 origin 且分區相符）的條目；`Job::ClearHttpCache` 清空全表。

### 2. HSTS 解析與網域匹配（`crates/site`）

- **新增模組**：於 `crates/site/src/` 新增 `hsts.rs`（遵循不可信輸入零 panic 規則），零新增 crate 依賴：
  - `HstsDirective { max_age: u64, include_sub_domains: bool }`
  - `parse_strict_transport_security(headers: &[(String, String)]) -> Option<HstsDirective>`：
    - 依 RFC 6797 §8.1：若回應帶有多個 `Strict-Transport-Security` 標頭，**只處理第一個**（忽略其餘）。
    - 依 RFC 6797 §6.1 解析 `;` 分隔指令：指令名稱 ASCII 不分大小寫；`max-age` 必選且僅能出現一次，支援 `delta-seconds`（全 ASCII 數字，溢位飽和至 `u64::MAX`，可加雙引號且引號內亦為純數字）；`includeSubDomains` 無值且最多出現一次；未知指令（如 `preload`）依 RFC 6797 §6.1 忽略其值語法合法者；任何語法錯誤、重複指令、或缺少 `max-age` 一律回傳 `None`（忽略整個標頭）。
  - `canonicalize_hsts_host(url: &Url) -> Option<String>`：拒絕原始 IPv4／IPv6（複用 `site::mixed_content::is_ip_address_host`）、空 host 或無效 host，轉 ASCII 小寫並去除單一尾端 `.`。
  - `hsts_host_ancestors(host: &str)`：依序迭代精確主機與逐層父網域（如 `a.b.example` → `b.example` → `example`），供查表先查精確主機、再查父網域是否設 `include_sub_domains`。

### 3. HSTS 狀態、持久化與請求升級（`crates/net`、`crates/browser`）

- **新增模組**：於 `crates/net/src/` 新增 `transport_security.rs`：
  - `TransportSecurityState`（對應 Chromium `net::TransportSecurityState`）：
    - 記憶體表 `HashMap<[u8; 32], DynamicStsEntry>`（key 為 `SHA-256(canonical_host)`，`DynamicStsEntry { expiry_us: i64, include_sub_domains: bool, last_observed_us: i64 }`，時間沿用 `crate::cookies::Time` UTC 微秒，上限 `MAX_DYNAMIC_STS_ENTRIES = 16_384`）。
    - 預留 `static_sts` 查詢點（目前為空，日後接入 Preload List 不必改動呼叫端）。
    - `TransportSecurityStore`（對應 Chromium `net::TransportSecurityPersister`）：當 `NetworkContextParams.data_directory` 為 `Some(dir)` 時，透過既有 `crates/sql` ＋ `crates/net/src/database_thread.rs` 管理 `TransportSecurity` SQLite 資料庫（schema v1：`sts_entries(host_hash BLOB PRIMARY KEY, expiry_us INTEGER NOT NULL, include_sub_domains INTEGER NOT NULL, last_observed_us INTEGER NOT NULL)`）。啟動時採惰性策略（`2-1A`）：若磁碟尚無 `TransportSecurity` 檔則不開 SQLite、不 spawn 背景執行緒（零啟動成本），待首次收到有效 `Strict-Transport-Security` 標頭要落盤時才惰性 spawn 背景 `DatabaseThread`；若已有檔案則於背景執行緒非同步載入未過期條目，僅明文 `http:`／`ws:` 請求在查詢前 `wait_for_load()`（`https:`／`wss:` 與記憶體 profile 零等待）。寫入採非同步落盤、`NetworkContext::close()`／`closed_by()` 限時 flush。`data_directory == None` 時純記憶體零磁碟 I/O。
- **標頭寫入點（`crates/net/src/url_loader.rs`）**：
  - 於三處取得 `RawResponse`（主請求、Storage Access retry、401 Basic retry）後，若 `wire_url.scheme() == "https"` 且 `!raw.from_cache`（且依決策 3 符合允許寫入之上下文，如頂層導覽或第一方同站請求），解析 `Strict-Transport-Security` 並更新 `TransportSecurityState`（`max_age == 0` 立即刪除；否則以 `now + min(max_age, MAX_STS_MAX_AGE)` 寫入）。
  - machopo 的 `HttpTransport` 與 `WebSocket` 不提供憑證錯誤覆寫，凡成功回傳 `Ok` 的 HTTPS 回應皆已通過嚴格 TLS 驗證，滿足 RFC 6797 §8.1 前提。
- **升級攔截點（`crates/net/src/url_loader.rs` 與 `crates/net/src/websocket.rs`）**：
  - 在 `url_loader.rs` 的 `for hops in 0..=MAX_REDIRECTS` 迴圈中：
    1. 維持 `strip_credentials` → `is_blocked_port` → `is_mixed_content_for_context` → `check_event_source_security` → `blocks_url_host` 在前（確保 Mixed Content 仍先於 HSTS 封鎖，且 bad port／blocked loopback 無法繞過）。
    2. **在覆寫 `current_referrer` 之前**（且在 HTTP cache、cookies、CORS preflight 之前）：若 `wire_url.scheme() == "http"`、上下文符合已決定的事項第 3 條的升級範圍、且 `transport_security.should_upgrade(&wire_url)` 為 `true`，以 `site::mixed_content::upgrade_insecure_url(&wire_url)` 產出目標 `https:` URL（`:80` → 預設 443，保留自訂埠與 path／query／fragment，並維持 `wire_url` 去 credentials 避免憑證洩漏至合成 `Location`／DevTools），建構合成 `RawResponse`（`status: 307`、`status_text: "Internal Redirect"`、`headers`: `location`、`non-authoritative-reason: HSTS`、`cross-origin-resource-policy: cross-origin`、`from_cache: false`），跳過合成 307 本身的 `cors.check` 與 `cors.redirect` origin tainting（不讓第一方跨源 CORS 請求誤污染為 `Origin: null`），其餘走既有 redirect 分支（含 `RedirectMode::{Follow, Error, Manual}`、保留 `POST` 與 `UploadBody`、`redirects.check`、`redirects.wait_at`、`url_chain.push` 與 `cors.start(&next)`）。
    3. 因為未進入 `determine_referrer` 覆寫 `current_referrer`，升級後的 `https:` 跳仍保有原本的 `Referer`（不會因經過 `http:` 跳被提前降級剝光）。
  - 在 `crates/net/src/websocket.rs`：傳入 `TransportSecurityState`，於 `run_connection` 檢查 `is_blocked_port` 與 `is_mixed_content` 之後（且上下文符合決策 3 升級範圍時），若 `ws:` 命中 HSTS 則直接升級為 `wss:`（`:80` → 預設 443，保留自訂埠）。
- **Browser 錯誤頁小修補（`crates/browser/src/web_contents.rs`、`crates/browser/src/navigation_request.rs`）**：
  - 於 `NavigationRequest` 另記 `current_url`（僅於 `on_navigation_redirected` 通過 COEP／COOP／CSP／Mixed Content 檢查並實際跟隨 redirect 時更新），當 HSTS 升級成 `https://` 後發生 TLS／網路失敗而無回應時，錯誤頁顯示最後一跳的 `https://` URL，不誤顯示舊的 `http://` URL（既有 `navigation.url` 維持初始 URL 供 CORP／CSP `asked` 使用，被拒絕的轉址亦不誤改錯誤頁網址）。

### 測試

- **單元與整合測試**：
  - `site`：RFC 6797 標頭解析（大小寫、引號、多餘分號、未知指令、`preload`、重複指令、缺 `max-age`、多個標頭只看第一個、溢位飽和、原始 IP 排除、尾端點正規化、祖先網域遍歷）。
  - `net`（`cors_preflight_cache` 與 `transport_security` 模組＋整合測試）：
    - CORS preflight cache：命中省掉 `OPTIONS`、空白／省略預設 5s、`max-age=0`／`-1`／非數字不快取、超過 7,200s 夾限、過期重送、新方法／新標頭觸發重送、`*` 不匹配 `Authorization`、credentials 隔離、tainted `Origin: null` 隔離、三鍵分區隔離、4,096 容量淘汰、`LoadFlags`（`bypass_cache`/`disable_cache`/`validate_cache`）略過與不寫回、`Clear-Site-Data: "cache"` 與 `clear_http_cache` 清除。
    - HSTS：有效 HTTPS 寫入、`includeSubDomains` 匹配與子域繼承、`max-age=0` 清除、HTTP 回應忽略、快取回應（`from_cache`）不重複刷新／寫入、IP host 忽略、合成 `307 Internal Redirect` 保留 `POST` body 與 `Referer`、COEP `require-corp` 子框／子資源不被合成 307 誤擋、跨站第三方寫入與升級封鎖（依決策 3）、`ws:` → `wss:` 升級、SQLite 持久化重啟保留與 SHA-256 磁碟無明文網域驗證、`Clear-Site-Data` 不清 HSTS。
  - `browser` 與 `shell`：導覽 HSTS `307 Internal Redirect` 網址列更新、TLS 失敗錯誤頁顯示 `https://` URL、DevTools `Network.requestWillBeSent` 的 `redirectResponse`（`307` + `Non-Authoritative-Reason: HSTS`）與 `Network.clearBrowserCache` 清空 preflight cache。
- **WPT**：
  - 重跑整個 `fetch/api/cors/` 與 `xhr/`，移除 `cors-preflight-cache.any.js.ini` 與 `access-control-basic-allow-preflight-cache.any.js.ini`。
  - 納管 `cors/preflight-cache.htm`、`cors/preflight-cache-partitioning.sub.window.js` 與 `hsts/third-party-subframe-hsts-upgrade.tentative.sub.html`（依決策 3）。
- **Mutation test**：兩階段各寫對應 mutation spec，驗證每一條核心規則與邊界條件都由測試守住。

### 分階段

1. **第 1 階段：CORS Preflight Cache**
   - 實作 `net::cors_preflight_cache`、`Access-Control-Max-Age` 解析、`url_loader` 查寫與 `LoadFlags` 整合、`Clear-Site-Data: "cache"` 與 `Network.clearBrowserCache` 清除。
   - 跑完 `fetch/api/cors/`、`xhr/`、納管 `cors/preflight-cache*.{htm,window.js}`、刪除 2 份 `.ini`、完成階段 1 突變測試。
2. **第 2 階段：HSTS（`Strict-Transport-Security`）與收尾**
   - 實作 `site::hsts`、`net::transport_security`（記憶體＋SQLite 持久化）、`url_loader` 合成 `307 Internal Redirect`、`websocket` `ws:`→`wss:` 升級與 `web_contents` 錯誤頁 URL 修補。
   - 補齊 `site`/`net`/`browser`/`shell` 測試、納管 HSTS WPT、完成階段 2 突變測試、更新 `docs/limitations.md` 與 crate／WPT README 並收尾。

## 缺點

- **無靜態 Preload List（採 1A 時）**：從未造訪過的網站首次 `http://` 請求仍無法在第一跳升級（TOFU 限制）。
- **磁碟多一個 SQLite 檔（採 2A 時）**：磁碟 profile 增加 `TransportSecurity` 資料庫與背景 `DatabaseThread`（記憶體 profile 無此開銷；HSTS 條目通常數十至數百筆，記憶體與磁碟佔用皆小於數十 KiB）。
- **每請求多一次記憶體 HashMap 查表**：CORS 請求於發送 `OPTIONS` 前多查一次 `CorsPreflightCache`（鎖內常數時間），命中時直接省下一整趟網路 RTT（淨效能大幅提升）；`http:` 請求多查一次 `TransportSecurityState`（SHA-256 計算僅發生於明文 `http:`/`ws:` 請求，`https:` 請求完全跳過、零成本）。
- **防跨站 Supercookie（採 3A／3B 時）**：在極少數「純 HTTP 頁面嵌跨站第三方已知 HSTS 資源」場景下不再自動升級該第三方子資源，這是與 Chromium／WebKit 一致的隱私取捨。

## 理由和其他做法

完整選項比較見 `details.md` 的「設計選項比較」：

- **為何合併 HSTS 與 CORS Preflight Cache 為同一份 RFC**：兩者皆是 [RFC 0237](../0237-csp-and-web-security-roadmap/README.md) 留下的網路層補完項，都集中在 `crates/net/src/url_loader.rs` 與 `NetworkContext` 的同一個生命週期／清除管線內，規模各屬 S，合併成兩階段 S–M RFC 剛好能統一審查與共用網路層測試脈絡。
- **不選的做法摘要**：不選在草稿階段直接內建十萬筆靜態 Preload List（維護與 binary 膨脹成本高）；不選純記憶體 HSTS（重開瀏覽器即失效，失去 HSTS 核心安全保證）；不選靜默改寫 `http:` → `https:` 跳過 307（破壞 Fetch／Chromium／DevTools／Browser 導覽一致性）；不選不分區的 CORS Preflight Cache（會引入跨站側通道並讓 WPT 分區測試失敗）。

## 先例

詳見 `details.md` 的「三家對照」：

- **Chromium**：
  - CORS Preflight Cache：`services/network/public/cpp/cors/preflight_cache.cc`（`kMaxCacheEntries = 4096`，以 `NetworkIsolationKey` 分區）、`preflight_result.cc`（預設 5s、上限 7,200s、非法／負值視同 0、`Authorization` 不吃 `*`）、`preflight_controller.cc`（`RetrieveCacheFlags` 檢視 `LOAD_VALIDATE_CACHE | LOAD_BYPASS_CACHE | LOAD_DISABLE_CACHE`）。**全數照做**。
  - HSTS：`net/http/transport_security_state.cc`（SHA-256 host key、合成 `307 Internal Redirect` 附 `Non-Authoritative-Reason: HSTS` 與 `Cross-Origin-Resource-Policy: cross-origin`、`Clear-Site-Data` 不清 HSTS）與 `kHstsTopLevelNavigationsOnly` 防 supercookie 策略。**核心語意照做**，持久化容器改用 machopo 統一的 `crates/sql`（非 JSON 檔），靜態 Preload List 暫列之後的可能。
- **Firefox**：Preflight cache 上限 86,400s（24 小時）；HSTS 存於 `SiteSecurityServiceState.bin`，隨「Forget This Site」清除；不跟進 Chromium 2 小時夾限以外之處照 Chromium。
- **WebKit / Safari**：Preflight cache 上限 600s（10 分鐘）；HSTS 限制至 eTLD+1 並忽略第三方子資源升級以防 supercookie。

## 已決定的事項

2026-12-20，使用者決定：

1. **`1A` — HSTS Preload List 的範圍：僅實作動態 HSTS（RFC 6797），預留靜態查表介面，不內建 Preload List**。理由：零外部大型清單同步負擔、執行檔不膨脹（省 ~500 KiB）、不干擾本地／離線／測試網域（`.dev`/`.app`），且查表層已為日後掛入 preload 留好切口。不選 `1B`（僅內建強制 HSTS TLD，語意半套且仍可能影響本地測試網域）與 `1C`（完整匯入 Chromium 壓縮表，維護與清單過期機制成本遠超本 RFC 範圍）。
2. **`2A` — HSTS 持久化與磁碟隱私模型：於 `NetworkContextParams.data_directory` 新增獨立 SQLite 資料庫 `TransportSecurity`（複用 `crates/sql` ＋ `DatabaseThread`），key 採主機名 SHA-256 雜湊，記憶體上限 16,384 筆；記憶體 profile 純記憶體；不受 `Clear-Site-Data`／`Network.clearBrowserCache` 清除**。理由：跨重啟保留 HSTS 安全防線、與 repo 其餘資料庫基礎設施統一且零新依賴、磁碟不留明文網域歷史、寫入非同步批次落盤不阻塞 `NetworkService`。不選 `2B`（JSON 整檔原子重寫，Windows 鎖檔風險較高且破壞 `crates/sql` 一致性）與 `2C`（純記憶體，重啟即失防降級意義）。
3. **`3A` — HSTS 防跨站 Supercookie 追蹤策略：頂層導覽與第一方同站請求可讀寫 HSTS，跨站第三方子資源與跨站子框架不寫入也不觸發動態升級**。理由：同時封死跨站第三方寫入與讀取 supercookie 通道、通過 WPT `hsts/third-party-subframe-hsts-upgrade.tentative.sub.html`，並保留第一方同站子資源與 `ws:`→`wss:` 的 HSTS 保護。不選 `3B`（僅主框架頂層導覽，會放棄純 HTTP 頁面同站子資源／WebSocket 保護）與 `3C`（經典 RFC 6797 全域讀寫，開放跨站 supercookie 追蹤）。
4. **`4A` — HSTS 升級機制：HTTP(S) 於 `url_loader` 產出合成 `307 Internal Redirect`（於覆寫 `current_referrer` 前執行，帶 `Non-Authoritative-Reason: HSTS` 與 `Cross-Origin-Resource-Policy: cross-origin`，零新 IPC），WebSocket 於 `websocket.rs` 直接 `ws:`→`wss:`，並修補 `web_contents.rs` 導覽錯誤頁 URL**。理由：完全對齊 Chromium `URLRequestHttpJob` 與 Fetch §4.1，保留 `POST`／`UploadBody` 並自然接通 Browser CSP、COOP、NavigationTiming、網址列與 DevTools `redirectResponse`。不選 `4B`（靜默改寫 URL，導致 Browser 導覽狀態、DevTools 與 `RedirectMode` 行為脫節）。
5. **`5A` — CORS Preflight Cache 設計：對齊 Chromium `PreflightCache` 與 `PreflightController`（純記憶體上限 4,096 筆、三鍵 `CachePartition` + `(origin, url_without_fragment, credentials)`、預設 5s／上限 7,200s／`0` 與非法值不快取並清舊鍵、`Authorization` 不適用 `*`、`LoadFlags` 略過與不寫回、`Clear-Site-Data: "cache"` 與 `Network.clearBrowserCache` 清除）**。理由：零跨站側通道、複用既有 `partition_for` 與 `LoadFlags`、完整覆蓋既有與新納管 WPT。不選 `5B`（不分區且不接 `LoadFlags`，會引入跨站側通道且無法通過分區 WPT）。
6. **`1-1A` — 第 1 階段同鍵寫入策略：同一 `(partition, origin, url, credentials)` 鍵保留單一 `PreflightResult`，新 preflight 成功時直接覆寫（對齊 Chromium `PreflightCache::AppendEntry`），`max-age=0`／非法值或 preflight 失敗時移除舊鍵**。理由：記憶體精確受限於 4,096 筆、無內部 map 膨脹、行為完全對齊 Chromium 且全部既有與新納管 WPT 皆通過。不選 `1-1B`（同鍵內逐 method／header 各自記 expiry 合併，結構較重且須額外限單鍵條目數）。
7. **`2-1A` — 第 2 階段啟動載入與惰性執行緒策略：磁碟 profile 啟動時先檢查 `TransportSecurity` 檔是否存在，無檔時不開 SQLite、不 spawn 背景執行緒（待首次寫入 HSTS 時才惰性啟動），已有檔案時背景非同步載入並僅於明文 `http:`／`ws:` 查詢前 `wait_for_load()`（`https:`／`wss:` 與記憶體 profile 零等待）**。理由：消除全新 profile 啟動時的執行緒 spawn 與空庫 I/O 成本，同時保證既有 profile 啟動瞬間的首批 `http:`／`ws:` 請求不會在資料庫讀完前漏送明文。不選 `2-1B`（不等待載入，剛啟動時可能漏送一次明文請求）與併入 `CookieStore` 執行緒（避免被 `os_crypt` 金鑰庫拖慢或受其 fail-closed 影響）。
8. **`2-2A` — 第 2 階段 HSTS `max-age` 上限與自訂埠規則：`max-age` 夾限為 1 年（`31_536_000` 秒，對齊 Chromium `kMaxHSTSAgeSecs`），host key 依 RFC 6797 §8.1 不含埠號，升級複用 `site::mixed_content::upgrade_insecure_url`（顯式 `:80` 改預設 `443`，其他自訂埠保留）**。理由：防止超長期限或時間溢位並與 Chromium 與既有升級邏輯完全一致。不選 `2-2B`（不設 1 年上限）。

## 待決定

無（全部設計決定已確認）。

## 之後的可能

- 內建靜態 HSTS Preload List（自動化更新 Chromium `hstspreload.org` 壓縮 trie 或先導入強制 HSTS TLD 清單，並加入清單過期機制）。
- HSTS 檢視／清除介面（例如 `about:` 內部頁或瀏覽資料清除 UI 中的站點安全資料選項）。
- DevTools Network 面板將 CORS preflight `OPTIONS` 顯示為獨立請求列。
- 視需求擴充 HTTP Cache 的 `Range`／`206` 區段快取與 `stale-while-revalidate` 背景驗證。

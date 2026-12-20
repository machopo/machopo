# RFC 0252 細節：HSTS 與 CORS Preflight Cache 盤點、選項分析與規範對照

本文件補充 [README.md](README.md) 的原始碼盤點、三家實作對照、各設計選項細節分析與 WPT 測試清單。

---

## machopo 現況盤點

### 1. CORS Preflight 現行路徑

- **`crates/net/src/cors.rs`**：
  - `Cors<'r>` 持有 `request: &'r ResourceRequest`、`origin: &'r str`、`tainted: bool`、`tainting: ResponseTainting`。
  - `Cors::request_origin(&self)`：未污染時回傳發起端序列化 origin，跨源二次轉址（`Cors::redirect`）將 `tainted = true` 後回傳 `"null"`。
  - `Cors::preflight(&self, method, headers)`：僅在 `tainting == ResponseTainting::Cors` 且非 `( !use_cors_preflight && is_cors_safelisted_method(method) && unsafe_names.is_empty() )` 時組裝 `OPTIONS` 標頭。
  - `Cors::check_preflight(&self, url, raw, method, headers)`：已實作 `200..=299` 檢查、CORS check、`Access-Control-Allow-Methods`（區分大小寫）、`Access-Control-Allow-Headers`（ASCII 不分大小寫）、`Authorization` 必須顯式列出（不可靠 `*` 放行），但尚未解析 `Access-Control-Max-Age`。
- **`crates/net/src/url_loader.rs`**：
  - 於 `for hops in 0..=MAX_REDIRECTS` 迴圈內呼叫 `cors.preflight` → `transport.send("OPTIONS", ...)` → `cors.check_preflight`；preflight 繞過 `http_cache`、不帶 cookie、不讀 body，且尚未檢視 `request.load_flags`。
- **分區與 `LoadFlags` 既有基礎**：
  - `crates/net/src/http_cache/key.rs`：`partition_for(request, url) -> Option<CachePartition>` 已自 `TrustedParams` 算出 `{ top_site, frame_site, cross_site_ancestor }`（含 `A → B → A` 雙重分區位元；無 `TrustedParams` 或 opaque 站點回 `None`）。
  - `crates/protocol/src/network.rs`：`LoadFlags` 已含 `validate_cache`、`bypass_cache`、`disable_cache`；`crates/renderer/src/loader.rs` 已將 `fetch({ cache: "no-store" | "reload" | "no-cache" })` 與 DevTools `Network.setCacheDisabled` 映射至這些旗標。
  - `crates/net/src/clear_site_data.rs`：`apply()` 在 `"cache"`／`"*"` 時操作 `HttpCache`，並透過 `ClearSiteDataDelegate` 通知 Browser。
  - `crates/net/src/lib.rs`：`Job::ClearHttpCache` 對應 CDP `Network.clearBrowserCache`。

### 2. HSTS 現行接點與已識別之關鍵交互風險

- **`crates/site/src/mixed_content.rs` 與 `crates/site/src/lib.rs`**：
  - 已有 `is_ip_address_host(&Url)`（區分 IPv4/IPv6 與域名）與 `upgrade_insecure_url(&Url)`（`http:`→`https:`、`ws:`→`wss:`、顯式 `:80` 清除改預設 443、保留其他自訂埠），可直接共用。
  - 已有 `Site::of_url`、`StorageKey` 與 `psl`（eTLD+1）。
- **`crates/net/src/http.rs` 與 `crates/net/src/websocket.rs`**：
  - 全 repo 均無 `danger_accept_invalid_certs` 或憑證錯誤忽略路徑；測試自簽憑證一律經 `additional_trust_anchors` 加入 trust store 做完整驗證。因此任何成功回傳的 `https:`／`wss:` 回應皆滿足 RFC 6797 §8.1「無 TLS 錯誤」前提。
  - `crates/net/src/http_cache/headers.rs` 已將 `"strict-transport-security"` 列入 `NON_COALESCING`。
  - `crates/net/src/websocket.rs` 獨立於 `url_loader.rs`，由 `NetworkService` 派發 `Job::WebSocket`，可比照 `CookieJar` 傳入 `TransportSecurityState` handle。
- **磁碟持久化底座**：
  - `StoragePartition::new`（`crates/browser/src/storage_partition.rs`）已將 `profile.dir()` 傳入 `NetworkContextParams.data_directory`（記憶體 profile 為 `None`）。
  - `crates/sql/src/lib.rs` 與 `crates/net/src/database_thread.rs` 已提供獨立背景執行緒 SQLite、schema migration、`.corrupt` 復原與 `StoragePartition::close()` 限時刷寫；`crates/net/Cargo.toml` 已依賴 `sha2` 與 `sql`。
- **實作前盤點抓出的四個關鍵邊角**：
  1. **`Referrer` 過早剝除風險**：`crates/net/src/url_loader.rs` 會在每跳發送前計算 `hop_referer` 並覆寫 `current_referrer`。若在 HSTS 檢查前先對 `http://` 跳計算 `hop_referer`，預設 `strict-origin-when-cross-origin` 會因降級把 `https://` 來源的 `current_referrer` 清空成 `None`。因此 HSTS 合成 `307` 必須在覆寫 `current_referrer` 之前執行。
  2. **`COEP: require-corp` 誤擋合成 307 風險**：`crates/browser/src/web_contents.rs` 的 `on_navigation_redirected` 每跳呼叫 `check_child_navigation_corp`，`url_loader.rs` 亦對 `no-cors` 檢查 `corp::blocks`。若合成 `307 Internal Redirect` 未帶 `cross-origin-resource-policy: cross-origin`，將被預設當成 `same-origin` 而遭 COEP 封鎖。
  3. **三處回應取得點皆須解析 STS（且跳過 `from_cache`）**：`url_loader.rs` 除主請求外，尚有 `Activate-Storage-Access: retry` 與 `401 Basic` 重試會覆寫 `raw`；三處皆須在 `wire_url.scheme() == "https" && !raw.from_cache` 時處理 `Strict-Transport-Security`。
  4. **導覽錯誤頁 URL**：`WebContents` 的 `navigation.url` 在 redirect 時保留初始 URL（供 CORP／CSP `asked` 使用）；若 HSTS 轉往 `https://` 後 TLS 失敗而無回應，需另記 `current_url` 才不會讓錯誤頁顯示舊的 `http://` 網址。

---

## 三家對照

### CORS Preflight Cache

| 面向 | Chromium | Firefox | WebKit / Safari | machopo（已確認 5A） |
| --- | --- | --- | --- | --- |
| 預設 `max-age`（省略或空白） | 5 秒 | 5 秒 | 5 秒 | 5 秒 |
| `max-age` 上限 | 7,200 秒（2 小時） | 86,400 秒（24 小時） | 600 秒（10 分鐘） | 7,200 秒（對齊 Chromium） |
| `max-age=0` 或負值／非法值 | 0（不快取） | 不快取 | 0（不快取） | 不快取並清舊鍵 |
| 分區鍵 | `NetworkIsolationKey` + origin + url + credentials | Partitioned（OriginAttributes） | Partitioned | `CachePartition` + origin + url + credentials |
| `Authorization` 與 `*` | `*` 不匹配 `Authorization` | `*` 不匹配 `Authorization` | `*` 不匹配 `Authorization` | `*` 不匹配 `Authorization` |
| 容量上限 | `kMaxCacheEntries = 4096`（純記憶體） | 有界記憶體表 | 有界記憶體表 | 4,096 筆（純記憶體，過期優先＋LRU 淘汰） |
| `LoadFlags` 略過 | `LOAD_VALIDATE_CACHE \| LOAD_BYPASS_CACHE \| LOAD_DISABLE_CACHE` 不查；`LOAD_DISABLE_CACHE` 不寫 | reload／disable cache 略過 | reload／disable cache 略過 | 對齊 Chromium `RetrieveCacheFlags` |
| `Clear-Site-Data: "cache"` | 清除 | 清除 | 清除 | 清除對應 origin／partition；`clearBrowserCache` 全清 |

### HSTS（`Strict-Transport-Security`）

| 面向 | Chromium | Firefox | WebKit / Safari | machopo（已確認 1A/2A/3A/4A） |
| --- | --- | --- | --- | --- |
| 動態 HSTS（RFC 6797） | 支援 | 支援 | 支援 | 支援 |
| 靜態 Preload List | 編入壓縮 trie（~500 KiB） | 同步 Chromium 清單 | 同步 Chromium 清單 | 本 RFC 暫不內建，預留查表層（1A） |
| 磁碟持久化與隱私 | `TransportSecurity` JSON 檔，主機名 SHA-256 雜湊 | `SiteSecurityServiceState.bin` | SQLite / plist | `TransportSecurity` SQLite 檔，主機名 SHA-256 雜湊（2A） |
| 防跨站 Supercookie | `HstsTopLevelNavigationsOnly` 限制頂層導覽 | 歷史／分區策略 | 限 eTLD+1 並忽略第三方子資源升級 | 頂層導覽＋第一方同站讀寫，封鎖跨站第三方寫入與升級（3A） |
| HTTP 升級方式 | 合成 `307 Internal Redirect`（帶 `Non-Authoritative-Reason: HSTS`、`CORP: cross-origin`） | 內部重導向至 `https:` | 內部升級至 `https:` | 合成 `307 Internal Redirect`（對齊 Chromium，4A） |
| WebSocket | `ws:` → `wss:` | `ws:` → `wss:` | `ws:` → `wss:` | `ws:` → `wss:`（`:80`→443，保留自訂埠） |
| `Clear-Site-Data` | 不清除 HSTS（僅 `max-age=0` 移除） | 不清除 HSTS | 不清除 HSTS | 不清除 HSTS |

---

## 設計選項比較

### 決策 1：HSTS Preload List

| 選項 | 優點 | 缺點 | 效能與維護成本 |
| --- | --- | --- | --- |
| **1A（推薦）**：僅動態 HSTS，預留靜態查表層 | 零外部大型資料表維護、binary 不膨脹、不干擾本地／離線／測試用 `.dev`/`.app` 網域、架構已為日後接 preload 留好切口 | 首次明文造訪未知網域無 TOFU 防護 | 零 binary 膨脹、零上游同步負擔 |
| **1B**：僅內建 ~45 個強制 HSTS TLD | 體積 <1 KiB、覆蓋 `.dev`/`.app`/`.page` 等新 TLD | 半套（不含大站網域），且仍會影響使用 `.dev`/`.app` 的本地測試 | 低，但邊界語意不完整 |
| **1C**：完整匯入 Chromium `transport_security_state_static.json` | 首次造訪即與 Chrome 完全一致 | binary 增 ~500 KiB、需新增上游抓取＋壓縮工具與過期淘汰邏輯 | 維護與審計成本高，遠超本 RFC 範疇 |

### 決策 2：HSTS 持久化方式

| 選項 | 優點 | 缺點 | 效能與成本 |
| --- | --- | --- | --- |
| **2A（推薦）**：`TransportSecurity` SQLite 資料庫＋SHA-256 host key | 跨重啟有效、完全復用 `crates/sql` ＋ `DatabaseThread` ＋ `.corrupt` 復原、零新依賴、磁碟不留明文瀏覽網域、記憶體 profile 零 I/O | 啟動時背景讀入一次（通常 <1 ms）；多一個 SQLite 檔 | 寫入批次走背景執行緒，不阻塞 `NetworkService`；查詢全在記憶體 `HashMap` |
| **2B**：JSON 檔（照 Chromium 原本格式） | 與 Chromium 檔案格式一致 | 每次異動需整檔原子重寫，Windows 上 rename／防毒鎖檔風險較高，且與 repo 其餘全走 `crates/sql` 的持久化慣例不一致 | 每次寫入 O(N) 序列化整表 |
| **2C**：純記憶體 | 實作最短、零磁碟 I/O | 重啟瀏覽器即忘記全部 HSTS，大幅削弱 RFC 6797 長效防降級意義 | 最低，但安全完整度不足 |

### 決策 3：HSTS 防跨站 Supercookie 策略

| 選項 | 優點 | 缺點 | 安全與相容性 |
| --- | --- | --- | --- |
| **3A（推薦）**：頂層導覽＋第一方同站可讀寫；跨站第三方子資源／子框不寫也不升級 | 同時封死第三方寫入與讀取 supercookie 通道（含 popup 寫入後跨站讀回）、通過 `hsts/third-party-subframe-hsts-upgrade.tentative.sub.html`，且保留第一方同站 HTTP→HTTPS 子資源與 `ws:`→`wss:` 保護 | 需在 `url_loader`／`websocket` 檢查 first-party 條件（可複用既有 `TrustedParams::site_for_cookies` 與 `top_frame_site`） | 兼顧現代隱私防線與第一方同站體驗 |
| **3B**：嚴格僅主框架頂層導覽讀寫（同 Chromium `kHstsTopLevelNavigationsOnly`） | 條件最單純（只看 `is_main_frame_navigation`）、完全對應 Chromium 實驗旗標 | 在純 HTTP 頁面載入同站子域的已知 HSTS API 或 `ws:` 時不會升級（HTTPS 頁面本身已有 Mixed Content 擋下） | 隱私最嚴格、實作最簡單 |
| **3C**：經典 RFC 6797 全域讀寫 | 完全符合 2012 年 RFC 6797 原文 | 開放跨站 HSTS supercookie 追蹤，WPT `hsts/third-party-subframe-hsts-upgrade.tentative.sub.html` 失敗 | 不符合現代瀏覽器隱私方向 |

### 決策 4：HSTS 升級機制

| 選項 | 優點 | 缺點 | 成本與風險 |
| --- | --- | --- | --- |
| **4A（推薦）**：HTTP(S) 走合成 `307 Internal Redirect` ＋ WebSocket 直接 `ws:`→`wss:` | 完全對齊 Chromium 與 Fetch §4.1；保留 `POST`／`UploadBody`；Browser 導覽 CSP、COOP、網址列、DevTools `redirectResponse`、NavigationTiming 全自動接上，零新 IPC | 需注意 `Referrer` 順序、`CORP: cross-origin` 與 `RedirectMode::{Manual, Error}` 互動 | 改動集中在 `url_loader.rs` 單一位置，風險可控 |
| **4B**：`url_loader` 靜默改寫 URL | 不觸發 redirect 管線，程式碼略短 | Browser 不知導覽已轉 `https:`（CSP／COOP／網址列／DevTools 行為錯亂），不符 Chromium 與 Fetch 規範 | 風險高、相容性差 |

### 決策 5：CORS Preflight Cache 設計

| 選項 | 優點 | 缺點 | 效能與成本 |
| --- | --- | --- | --- |
| **5A（推薦）**：三鍵 `CachePartition` 分區、4,096 筆上限、預設 5s／上限 7,200s、接 `LoadFlags` 與 `Clear-Site-Data`／`clearBrowserCache` | 零跨站側通道、全數對齊 Chromium `PreflightCache`／`PreflightController` 與 Fetch §4.9、全過 6 份以上 WPT preflight cache 測試 | 比無分區版多呼叫一次既有的 `http_cache::key::partition_for`（常數時間） | 每次命中省下一整趟 `OPTIONS` RTT；記憶體上限受 4,096 筆保護 |
| **5B**：不分區快取且不接 `LoadFlags` | 略少幾行程式碼 | 跨站內嵌 iframe 洩漏快取狀態、`cors/preflight-cache-partitioning.sub.window.js` 失敗、DevTools 停用快取失效 | 既已有 `partition_for` 與 `LoadFlags`，無簡化必要 |

---

## 相關 WPT 測試清單

### 既有已納管、將由預期失敗轉綠（刪除 `.ini`）

- `fetch/api/cors/cors-preflight-cache.any.js`（移除 `tests/wpt/metadata/fetch/api/cors/cors-preflight-cache.any.js.ini`）
- `xhr/access-control-basic-allow-preflight-cache.any.js`（移除 `tests/wpt/metadata/xhr/access-control-basic-allow-preflight-cache.any.js.ini`）

### 既有已納管、啟用快取後必須維持全綠的迴歸目錄

- `fetch/api/cors/`（含 `cors-preflight-cache-tainted.any.js`、`cors-preflight-star.any.js`、`cors-preflight.any.js`、`cors-redirect-preflight.any.js`）
- `xhr/`（含 `access-control-basic-allow-preflight-cache-timeout.any.js`、`access-control-basic-allow-preflight-cache-invalidation-by-header.any.js`、`access-control-basic-allow-preflight-cache-invalidation-by-method.any.js`）

### 規劃新納管之 WPT

- `cors/preflight-cache.htm`（驗證空白 `max-age` 預設快取、`max-age=0`／`-1` 不快取、`max-age=1` 過期重送）
- `cors/preflight-cache-partitioning.sub.window.js`（驗證不同頂層站點下的三鍵分區隔離）
- `hsts/third-party-subframe-hsts-upgrade.tentative.sub.html`（若採 `3A` 或 `3B`，驗證跨站第三方子資源寫入與子框不觸發 HSTS 升級）

---

## 規範與參考資料

- RFC 6797：HTTP Strict Transport Security (HSTS)（§6.1 標頭語法、§7.2 持久化、§8.1 處理回應、§8.3 URI 解析與升級）
- WHATWG Fetch Standard：§4.1 Main fetch（upgrade-insecure-requests → Mixed Content → HSTS 順序）、§4.9 CORS-preflight cache
- Chromium 原始碼對照：`services/network/public/cpp/cors/preflight_cache.{h,cc}`、`preflight_result.{h,cc}`、`services/network/cors/preflight_controller.cc`、`net/http/transport_security_state.{h,cc}`、`net/http/transport_security_persister.{h,cc}`、`net/url_request/url_request_http_job.cc`

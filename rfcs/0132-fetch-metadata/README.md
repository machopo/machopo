# RFC 0132：Fetch Metadata（`Sec-Fetch-Site`、`Sec-Fetch-Mode`、`Sec-Fetch-Dest`、`Sec-Fetch-User`）

- 開始日期：2026-11-29
- 狀態：🚧 已排程：2026-11-29
- 進度和驗收：`progress.md`
- 細節：`details.md`

RFC 0122 路線圖的 FM（RFC 0127 的已決定的事項第 5 條）。

## 摘要

machopo 送出的 HTTP(S) 請求還沒有 Fetch Metadata header（`Sec-Fetch-Site`、`Sec-Fetch-Mode`、`Sec-Fetch-Dest`、`Sec-Fetch-User`）：伺服器無法照請求的來源關係、模式、目的地和是否由使用者啟動來擋 CSRF 或實作資源隔離政策。這份在 `net`（network service）照 W3C Fetch Metadata 規範和 Chromium 的 `services/network/sec_header_helpers.cc` 替所有送到可信網址（`https:` 與 `localhost` / loopback）的導覽、子資源和 CORS preflight 請求附上這四個 header：

- **`RequestMode::Navigate`**（已決定的事項第 1 條）：`protocol::network::RequestMode` 新增 `Navigate`，Browser 建導覽請求時設它，IO thread 拒絕 renderer 送 `RequestMode::Navigate` 當壞訊息。
- **`Sec-Fetch-Site`、`Sec-Fetch-Mode`、`Sec-Fetch-Dest`**：在 `net` 每個 hop 送進 HTTP cache 之前計算並寫進送出的 header（`Vary: Sec-Fetch-Site` 等自動生效），只在可信網址送出（共用 `net` 裡既有的 `is_cryptographic` 與 `is_localhost`，已決定的事項第 3 條）；redirect 時走完發起者與整條 `url_chain` 取最差值；CORS preflight 的 `OPTIONS` 一併附上（已決定的事項第 4 條）。
- **`Sec-Fetch-User`**：`TrustedParams` 新增 `has_user_activation`，Browser 自己發起的導覽設 `true`，頁面發起的導覽由 `BeginNavigation`、`OpenUrl`、`GoToEntryAtOffset` 帶入發起 frame 的 transient user activation，只在 `RequestMode::Navigate` 附上 `?1`（已決定的事項第 2 條）。

## 動機

- **伺服器端的 CSRF 與跨站資源防護**：現代網站（包括許多登入、表單、API 端點）用 `Sec-Fetch-Site`、`Sec-Fetch-Mode`、`Sec-Fetch-Dest`、`Sec-Fetch-User` 實作 Resource Isolation Policy，拒絕意料之外的跨站請求。machopo 不送這些 header 時，嚴格驗證 Fetch Metadata 的伺服器會拒收請求，或退回較弱的檢查。
- **前置條件已就緒**：RFC 0127 和 RFC 0128 已經確保每個 renderer 請求都帶發起者並經過 Browser 驗證（`TrustedParams::initiator`），`site::Site` 已經是 schemeful site 且保留尾端句點，`net` 也有 `is_cryptographic` / `is_localhost` 和 `Vary` 的 HTTP cache，只剩最後一段接上。
- **WPT**：`fetch/metadata/` 底下大量測試（導覽、`fetch`、preflight、redirect 升降級、iframe、img、script、module import、dedicated worker、`trailing-dot`）目前完全未納入。

**目標**

- 送到可信網址（`https:`、`http://localhost` / `*.localhost` / loopback）的導覽、子資源與 CORS preflight 請求，照規範與 Chromium 附上 `Sec-Fetch-Site`、`Sec-Fetch-Mode`、`Sec-Fetch-Dest`、`Sec-Fetch-User`。
- 送到非可信 `http:` 網址（包含 `https:` 降級 redirect）時四個 header 全不送；再升級回可信網址時重新附上，且 `Sec-Fetch-Site` 反映中間每一跳的最差關係。
- renderer 送 `RequestMode::Navigate` 或 `Sec-*` header 一律擋下。
- `Vary: Sec-Fetch-*` 在 HTTP cache 正常運作。
- WPT 的 `fetch/metadata/` 裡 machopo 具備對應功能的測試全數納入 `tests/wpt/include.txt`，逐項與 Chrome 比對。

**不在範圍內**

- **`Sec-Fetch-Storage-Access`**：machopo 沒有 Storage Access API。
- **machopo 尚未實作的 destination 與功能**：`audio`、`video`、`track`、`embed`、`object`、`font`（沒有 `@font-face`）、`audioworklet`、`paintworklet`、`serviceworker`、`sharedworker`、`report`、`manifest`、`websocket`、`link rel=preload/prefetch/icon`、`<form>` 送出、`meta`/`header` refresh，以及 `window.open`（由 RFC 0131 實作）。
- **session history entry 記住原本的 `initiator_origin`**：Chrome 152 實測在「頁面自己導覽後按 Browser 重新整理」時會沿用該筆 entry 當時的 `initiator_origin`（見 `details.md` 的「Chrome 實測」）；machopo 的 history entry 目前不存 `initiator_origin`，Browser 的重新整理與上一頁／下一頁一律為 `Sec-Fetch-Site: none`，列為已知限制。
- **DevTools `Network.requestWillBeSentExtraInfo`**：`net` 事後附加的 header（`Cookie`、`Origin`、`Sec-Fetch-*`）目前都不顯示在 `Network.requestWillBeSent`，留待之後處理。

要解決的 `docs/test-gaps.md` 項目：「等價、不用處理的 mutation」裡「browser 載入子 frame 的文件時用 `RequestDestination::Iframe`」那一條（加上 `Sec-Fetch-Dest` 後不再等價，直接由測試守住並刪掉）。`docs/limitations.md` 目前沒有寫 Fetch Metadata 的限制；做完時補記上面「不在範圍內」的已知差異（session history 不存 `initiator_origin`、`Sec-Fetch-Storage-Access` 未實作）。

## 設計概要

給使用網頁的人和伺服器：

- 從網址列打開 `https://a.example/`：伺服器收到 `Sec-Fetch-Site: none`、`Sec-Fetch-Mode: navigate`、`Sec-Fetch-Dest: document`、`Sec-Fetch-User: ?1`。
- 頁面裡的 `<iframe src="https://b.example/">`：自動載入時收到 `Sec-Fetch-Site: cross-site`、`Sec-Fetch-Mode: navigate`、`Sec-Fetch-Dest: iframe`（沒有 `Sec-Fetch-User`）；在使用者手勢內由 script 改 `iframe.src` 時多出 `Sec-Fetch-User: ?1`。
- 頁面裡的 `fetch()`、`<img>`、`<script>`、`<link rel=stylesheet>`、`new Worker()` 和 CORS preflight `OPTIONS`：依各自模式與目的地附上對應的 `Sec-Fetch-Site`、`Sec-Fetch-Mode`、`Sec-Fetch-Dest`（永遠不帶 `Sec-Fetch-User`）。
- 連往非可信 `http://example.com` 或從 `https:` 降級跳轉到 `http://example.com`：不送任何 `Sec-Fetch-*` header。

給改 machopo 的人：

- `protocol::network::RequestMode` 多一個 `Navigate` variant；`TrustedParams` 多一個 `has_user_activation: bool`。
- `net` 新增一個 `sec_fetch` 模組，在 `url_loader` 的每一跳（主請求進 `http_cache::transaction::send` 之前，以及 preflight `OPTIONS` 進 `transport.send` 之前）計算並附加 `Sec-Fetch-*` header；可信網址判斷抽成 `net` 內部共用函式供 `cookies` 與 `sec_fetch` 共用。
- `browser` 建導覽請求時設 `RequestMode::Navigate` 並填入 `trusted.has_user_activation`；IO thread 的 `check_request`（同時涵蓋 `FetchResource` 與 `DedicatedWorkerCreated`）擋下 renderer 送出的 `RequestMode::Navigate`。
- `dom_api`（`NavigationAsked`、`ChildNavigationAsked`）與 `protocol::renderer`（`BeginNavigation`、`OpenUrl`、`GoToEntryAtOffset`）多傳一個 `has_user_activation: bool`（由發起 frame 的 `has_transient_activation` 取得，只讀不消費）。

## 詳細設計

開始時的盤點、Chrome 152 實測結果、Chromium 對照與 WPT `fetch/metadata/` 的檔案清單都在 `details.md`。

### 1. `RequestMode::Navigate` 與邊界檢查（已決定的事項第 1 條）

- `crates/protocol/src/network.rs` 的 `RequestMode` 新增 `Navigate`。
- `crates/browser/src/web_contents.rs` 的 `start_navigation` 建導覽 `ResourceRequest` 時設 `request.mode = RequestMode::Navigate`。
- `crates/browser/src/render_process_host.rs`：renderer 送來的請求（`FetchResource` 和 `DedicatedWorkerCreated`）若 `request.mode == RequestMode::Navigate` 或 `destination` 是 `Document | Iframe`，一律當壞訊息結束 renderer（沿用 `BadMessageReason::DocumentRequest`，更新註解涵蓋 `RequestMode::Navigate`）。
- `crates/net/src/cors.rs` 的 `Cors::start`（只跑在帶 `request.initiator` 的子資源請求上）遇 `RequestMode::Navigate` 保守回傳 `Err(blocked(...))` 作為防禦深度。

### 2. 可信網址判斷（已決定的事項第 3 條）

- 將 `crates/net/src/cookies/cookie_util.rs` 裡既有的 `is_cryptographic`（`https:` / `wss:`）和 `is_localhost`（`127.0.0.0/8`、`[::1]`、`localhost`、`*.localhost`，去尾端 `.`）抽成 `net` 內部共用函式 `is_potentially_trustworthy(url: &Url) -> bool`，由 `cookies` 與 `sec_fetch` 共用。
- 每個 hop 送出前都對當下目標 `url` 檢查：不是可信網址時，**四個 `Sec-Fetch-*` header 全不加入**（但該 hop 的 URL 仍要放進 `url_chain`，供後續若跳回可信網址時判斷）。

### 3. 四個 Header 的計算規則（`net` 的 `sec_fetch` 模組）

只在 `is_potentially_trustworthy(url)` 為真時附上：

- **`Sec-Fetch-Dest`**（照 `request.destination`）：
  - `Document` → `"document"`、`Iframe` → `"iframe"`、`Style` → `"style"`、`Image` → `"image"`、`Script` → `"script"`、`Worker` → `"worker"`、`Empty` → `"empty"`。
- **`Sec-Fetch-Mode`**（照 `request.mode`）：
  - `Cors` → `"cors"`、`NoCors` → `"no-cors"`、`SameOrigin` → `"same-origin"`、`Navigate` → `"navigate"`。
- **`Sec-Fetch-Site`**：
  - 發起者取 `request.trusted.as_ref().and_then(|t| t.initiator.as_deref()).or(request.initiator.as_deref())`：
    - Browser 建的請求一律有 `trusted`（Browser 自發導覽時 `trusted.initiator` 和 `request.initiator` 都是 `None`）；
    - renderer 的請求在 IO thread 一定填好 `trusted.initiator`（包括 opaque context 的 `Some("null")`）；
    - 只有 `net` 自己不經 Browser 的單元測試沒填 `trusted`，退回 `request.initiator`。
  - 發起者為 `None`（Browser 自發導覽）→ **`"none"`**，即使經過跨站或非可信 redirect 仍維持 `"none"`（已由 Chrome 152 實測確認，`details.md` 的「Chrome 實測」）。
  - 發起者為 `Some(origin_str)`：
    - 解析發起者 origin（合法的 tuple origin 保留，`"null"` 或不可解析的一律為 `Origin::new_opaque()`）。
    - 起始為 `SameOrigin`，依序拿**發起者 origin** 和 **`url_chain` 裡每個先前 hop 的 origin** 與**目前這跳目標 `url.origin()`** 比對：
      - `candidate == target`（opaque origin 永不相等）→ 不降級；
      - `site::Site::of(&candidate) == site::Site::of(&target)`（schemeful、保留尾端 `.`、IP 位址同 scheme 不同 port 同站）→ 至多為 `SameSite`；
      - 否則 → `CrossSite`（提前結束）。
- **`Sec-Fetch-User`**：
  - 只在 `request.mode == RequestMode::Navigate` 且 `request.trusted.as_ref().is_some_and(|t| t.has_user_activation)` 為真時附上 `?1`；其他情況省略。
  - redirect 期間維持同一個 `request.trusted.has_user_activation`，所以跨 redirect 保留 `?1`（若跳到非可信網址則隨其他 `Sec-Fetch-*` 一起省略）。

### 4. CORS preflight `OPTIONS` 與 HTTP cache（已決定的事項第 4 條）

- `crates/net/src/url_loader.rs` 每一跳維護 `url_chain: Vec<Url>`（放先前訪問過的 hop URL，不含當下目標 `url`）。
- **CORS preflight `OPTIONS`**：在 `transport.send("OPTIONS", &url, "*/*", &preflight, None)` 前，若 `is_potentially_trustworthy(&url)` 為真，附上：
  - `Sec-Fetch-Dest: empty`
  - `Sec-Fetch-Mode: cors`
  - `Sec-Fetch-Site`：照發起者與 `url_chain` 對 `url` 計算（CORS origin taint 只影響 `Origin: null`，不強制覆蓋 `Sec-Fetch-Site`；不含 `Sec-Fetch-User`）。
- **主請求**：在 `crate::http_cache::transaction::send` 之前把四個 header 寫進 `sent`；`transaction::send` 會把 `sent` 交給 `VaryData`，因此回應帶 `Vary: Sec-Fetch-Site` 等時快取自動區分。
- 跳到下一跳前把原本的 `url` push 進 `url_chain`。

### 5. `has_user_activation` 的傳遞（已決定的事項第 2 條）

- **Browser 自發導覽**：`WebContents` 的 `navigate`、`navigate_initial`、`reload`、`reload_bypassing_cache`、`go_back` / `go_forward`（Browser 端呼叫 `go_to_offset`）預設 `has_user_activation = true`。
- **頁面發起導覽**：
  - `dom_api` 建構 `NavigationAsked`（含 `<a>` 點擊、`location` 設值、`location.reload()`、`history.back()`/`forward()`/`go()`、`<a target=_blank>`）和 `ChildNavigationAsked`（`<iframe src>` 設定／插入）時，讀取發起文件的 `cx.has_transient_activation(window)`（**只讀不消費**）放進 `has_user_activation: bool`；parser 插入的 `<iframe>` 或沒有 window 時為 `false`。
  - `renderer` 把它放進 `RendererHostMsg::BeginNavigation`、`OpenUrl`、`GoToEntryAtOffset`。
  - `browser` 的 `Asked` 與 `OpenUrlParams` 接住它，在 `start_navigation` 寫入 `trusted.has_user_activation`。

### 測試

- **`net` 單元與整合測試**：
  - 四個 header 在全部 7 種 destination、4 種 mode 下的值；
  - `Sec-Fetch-Site`：`same-origin`、`same-site`（子網域、IP 不同 port）、`cross-site`（不同站、opaque `"null"`、尾端 `.`、scheme 升降級）、`none`（Browser 自發，含跨站與非可信 redirect）；
  - redirect 鏈：`Same-Origin → Cross-Site → Same-Origin`、`Same-Site → Same-Origin`、`https → http` 降級不送、`http → https` 升級、`https → http → https` 降級再升級；
  - `is_potentially_trustworthy`：`https:`、`http://localhost`、`http://sub.localhost`、`http://127.0.0.1`、`http://[::1]` 送出，非可信 `http://a.example` 不送；
  - CORS preflight `OPTIONS` 帶 `Sec-Fetch-Mode: cors`、`Sec-Fetch-Dest: empty`、`Sec-Fetch-Site`（且非可信網址不送）；
  - `Sec-Fetch-User: ?1` 只出現在 `Navigate` 且 `has_user_activation = true`，跨 redirect 保留，子資源就算 `trusted.has_user_activation` 為真也不送；
  - `Vary: Sec-Fetch-Site` 的 HTTP cache 命中與不命中。
- **`browser` 測試**：
  - renderer 送 `RequestMode::Navigate`（`FetchResource` 和 `DedicatedWorkerCreated`）是壞訊息、結束 renderer；
  - Browser 導覽帶 `RequestMode::Navigate` 與 `Sec-Fetch-Site: none` / `Sec-Fetch-User: ?1`；
  - 頁面有無 user activation 時導覽與子 frame 的 `Sec-Fetch-User` 正確傳遞（含 `iframe.src` 與連結點擊）。
- **WPT**：把 `fetch/metadata/` 裡不依賴缺席功能的檔案加進 `tests/wpt/include.txt`，跑 `python3 scripts/test.py wpt fetch/metadata/` 並逐項與 Chrome 152 對照。
- **Mutation test**：針對 `net` 的 `sec_fetch` / `url_loader`、`browser` 的 `RequestMode::Navigate` 檢查與 `has_user_activation` 傳遞各寫 `mutants.toml`，逐一確認抓到。

### 分階段

分兩段（已決定的事項第 2 條），每段完成皆可獨立驗證並 merge 回 `main`：

1. **第 1 段：`net` 的 Fetch Metadata 引擎與 Browser 接入**
   - `protocol::network` 加 `RequestMode::Navigate`、`TrustedParams::has_user_activation`；
   - `net` 抽出 `is_potentially_trustworthy`、實作 `sec_fetch` 模組，接入 `url_loader`（主請求、redirect 鏈、preflight `OPTIONS`、HTTP cache `Vary`）與 `cors`；
   - `browser` 導覽設 `RequestMode::Navigate` 與 Browser 自發的 `has_user_activation = true`，IO thread 擋下 renderer 送 `RequestMode::Navigate`；
   - 完整 `net`、`browser` 測試與第 1 段 mutation test。
2. **第 2 段：頁面端 `has_user_activation` 與 WPT `fetch/metadata/`**
   - `dom_api`、`renderer`、`protocol::renderer`、`browser` 串起 `BeginNavigation` / `OpenUrl` / `GoToEntryAtOffset` 的 `has_user_activation`；
   - 納入 WPT `fetch/metadata/` 測試並逐項與 Chrome 比對；
   - 第 2 段 mutation test、清理 `docs/test-gaps.md` 既有等價項目、更新 `docs/limitations.md` 與收尾。

## 缺點

- 每個送往可信網址的 HTTP 請求多出 3–4 個小 header（約 70–100 bytes）和一次 origin/site 比對，對效能影響可忽略；對回應帶 `Vary: Sec-Fetch-Site` 的資源，不同來源關係會各自存一份 cache entry（合乎規範）。
- 第 2 段會小幅改動 `BeginNavigation`、`OpenUrl` 和 `web_contents.rs` 的導覽參數；與同步開發的 RFC 0131 可能有少數行重疊，採分兩段與最小欄位設計把 rebase 成本壓到最低。

## 理由和其他做法

各題選項比較與不選的理由見「已決定的事項」與 `details.md`。不做的話，依賴 Fetch Metadata 防護的網站無法正常運作，且 WPT `fetch/metadata/` 無法通過。

## 先例

對照 W3C Fetch Metadata Request Headers 規範與 Chromium 的 `services/network/sec_header_helpers.cc`、`services/network/cors/preflight_controller.cc`、`content/browser/renderer_host/navigation_request.cc`，並以本機 Chrome for Testing 152 實測確認細節（見 `details.md`）。

## 已決定的事項

1. **`protocol::network::RequestMode` 新增 `Navigate`，IO thread 拒絕 renderer 送它（1A）**（2026-11-29，使用者決定）：Browser 建導覽請求設 `RequestMode::Navigate`，IO thread 的檢查（`FetchResource` 與 `DedicatedWorkerCreated`）拒絕 renderer 送出 `RequestMode::Navigate` 當壞訊息，`Cors::start` 亦保守拒絕。理由：與 Fetch 規範及 Chromium `network::mojom::RequestMode::kNavigate` 1:1 對齊，`sec_fetch` 直接 match `request.mode` 零隱含特例，日後加其他 navigate destination 不易遺漏。不選靠 `destination` 反推（1B）：讓導覽繼續標成 `NoCors` 語意失真，且與 Chromium 分歧。
2. **完整實作 `Sec-Fetch-User`，拆成兩段推進（2A）**（2026-11-29，使用者決定）：第 1 段先做 `net` 引擎、`TrustedParams::has_user_activation` 與 Browser 自發導覽（設 `true`）；第 2 段再補 `NavigationAsked` / `ChildNavigationAsked` → `BeginNavigation` / `OpenUrl` / `GoToEntryAtOffset` 傳遞發起 frame 的 `has_transient_activation`（只讀不消費）並匯入 WPT `fetch/metadata/`。理由：FM 一次完整落地、WPT `element-iframe` 的 user activation 子測試直接通過，且第 1 段幾乎不碰 RFC 0131 正在改的檔案。不選暫不做頁面端（2B）：會留下半套行為與已知失敗的 WPT。
3. **共用 `net` 既有的 `is_cryptographic` 與 `is_localhost` 判斷可信網址（3A）**（2026-11-29，使用者決定）：抽成 `net` 內部共用的 `is_potentially_trustworthy`，`https:` 與 `http://localhost` / `*.localhost` / loopback 才送 `Sec-Fetch-*`，非可信 `http:` 省略全部四個 header。理由：與 Chromium `IsUrlPotentiallyTrustworthy` 和規範一致，且與 `cookies` 共用同一份實作。不選只認 `https:`（3B）：違反規範且讓本機測試與開發行為不符。
4. **CORS preflight `OPTIONS` 一併附上 `Sec-Fetch-*`，明確排除未實作功能（4A）**（2026-11-29，使用者決定）：preflight `OPTIONS` 送 `Sec-Fetch-Mode: cors`、`Sec-Fetch-Dest: empty` 與對應 `Sec-Fetch-Site`（只在可信網址、無 `Sec-Fetch-User`）；明確排除 `Sec-Fetch-Storage-Access`、尚未實作的 destination／元素／`window.open` 和 DevTools `requestWillBeSentExtraInfo`。理由：符合規範與 WPT `fetch-preflight.https.sub.any.js`，且邊界清楚不膨脹範圍。

## 待決定

無（第 1、2 段設計均已確認）。

## 之後的可能

- `window.open` 完成後，補跑 WPT `fetch/metadata/window-open.https.sub.html`、`generated/element-a.*`、`generated/window-location.*`、`generated/window-history.*` 和 `redirect/*`。
- 日後新增 `<video>`、`<audio>`、`@font-face`、`<form>` 送出、`WebSocket`、`SharedWorker`、`ServiceWorker` 時，只需在 `RequestDestination`（與 `RequestMode::Websocket`）補上對應 variant，`sec_fetch` 的 match 會強制補齊字串對應。
- session history entry 記住 `initiator_origin`（讓 Browser 重新整理／歷史瀏覽在頁面發起的 entry 上與 Chrome 一致）。
- DevTools 的 `Network.requestWillBeSentExtraInfo`（讓 Network 面板看得到 `net` 附加的 `Cookie`、`Origin`、`Sec-Fetch-*`）。

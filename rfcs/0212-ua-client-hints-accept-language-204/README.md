# RFC 0212：User-Agent Client Hints、`Accept-Language`、HTTP `204`／`205` 導覽與 `MouseEvent.screenX/Y`

- 開始日期：2026-12-14
- 狀態：✅ 已完成：2026-12-14
- 細節：無

## 摘要

在 [RFC 0210](../0210-permissions-policy/README.md) 的 RFC 8941 Structured Headers 與 Permissions Policy 底座上，以純 safe Rust、零新外部 crate、零新增 `legacy_unbounded` 補齊現代網站（含 Google 帳戶登入等）與規範依賴的四塊基礎能力：（1）完整的 User-Agent Client Hints——HTTP 低熵／高熵 `Sec-CH-UA*` 標頭、`NetworkContext` 有界記憶體 `Accept-CH` 表、透過 `PermissionsPolicyFeature` 註冊 11 個 HTTP `ch-ua*` 與 JS 端 `ch-ua-high-entropy-values`（共 12 個）實現原生 HTTP `Permissions-Policy` 與 `<iframe allow>` 跨源委派，以及 `[SecureContext]` 僅對 JS 暴露的 `navigator.userAgentData`（`Window`、`DedicatedWorker`、`SharedWorker`）；（2）HTTP `Accept-Language` 請求標頭與 `navigator.language(s)` 單一來源對齊；（3）HTTP `204`／`205` 導覽保留原文件與歷史紀錄、複用既有 `RendererMsg::NavigationDropped` 與 `RemoteFrameLoading(false)` 不卡住父文件 `load` 與自動化等待；（4）以 `UpdateScreenRects.view_screen_rect` 純 safe 修正 `MouseEvent`／`PointerEvent`／`WheelEvent` 的 `screenX`／`screenY`。

## 動機

現況（2026-12-14，`main`）：

- `crates/browser/src/user_agent.rs` 送出 Chrome reduced UA（`Chrome/152.0.0.0`），但 `crates/net` 尚未送出任何 `Sec-CH-UA*` 標頭，JS 端亦無 `navigator.userAgentData`（`Window` 與 `WorkerNavigator` 皆缺），也尚未記住伺服器送出的 `Accept-CH`。實測 `accounts.google.com` 等現代網站首頁會回傳 `Accept-CH` 與 `Permissions-Policy: ch-ua-*=*`，要求同源與跨源子請求（如 `accounts.youtube.com`、`www.gstatic.com`）攜帶高熵 UA Client Hints。
- `crates/dom_api/src/navigator.rs` 回傳 `navigator.language == "en-US"` 與 `navigator.languages == ["en-US", "en"]`，但 `crates/net` 送出的 HTTP 請求未附帶 `Accept-Language`，造成 HTTP 與 JS 語系不一致。
- `crates/browser/src/web_contents.rs` 收到 HTTP `204 No Content`／`205 Reset Content` 導覽回應時，仍照一般導覽 commit 一份空白文件（並推進歷史紀錄），違反 HTML §7.4.2.2，亦會破壞依賴 204 導覽或 204 `<iframe>` 而不換頁的站點。
- `crates/dom_api/src/input.rs` 建構滑鼠／指標／滾輪事件時直接以 viewport 座標充當 `screenX`／`screenY`，未加上網頁視圖在螢幕上的原點偏移（`docs/limitations.md` 亦記錄 `screenX`/`screenY` 未反映視窗螢幕位置）。
- [RFC 0210](../0210-permissions-policy/README.md) 已於 `crates/site` 備妥 RFC 8941 解析器、`PermissionsPolicy` 引擎（`MAX_POLICY_DECLARATIONS = 32`、`u64` 位元遮罩）與 Browser `FrameTree` 權威繼承，將 11 個 `ch-ua*` 掛入現有底座幾乎零結構開銷，且與 [RFC 0211](../0211-request-results-and-budgets/README.md)（A1）改動面互不衝突。

### 目標

1. 在 `crates/site` 建立單一來源的 `user_agent` 模組（Chrome 里程碑常數、`UserAgentMetadata`、Chromium GREASE `GenerateBrandVersionList`、11 個 UA Client Hint 標頭定義與 RFC 8941 序列化／`Accept-CH` 解析、`Accept-Language` q-value 格式化器），並在 `PermissionsPolicyFeature` 註冊 11 個 HTTP `ch-ua*`（3 低熵預設 `*`、8 高熵預設 `self`）與 JS 閘控 `ch-ua-high-entropy-values`（預設 `*`）。
2. 在 `crates/net` 新增有界記憶體 `AcceptChStore`（`MAX_ACCEPT_CH_ORIGINS = 1_024` LRU，`u16` 位元遮罩），由 Browser 透過內部 `LoaderParams` 與 `net::LoadOptions` 傳遞 `ClientHintContext`（零改動 `protocol::network`、零新增 IPC wire 欄位），於 `url_loader.rs` 逐跳（含 redirect）附掛 `Accept-Language` 與符合可信網址／`Accept-CH`／`PermissionsPolicy` 規則的 `Sec-CH-UA*` 標頭，不觸發 CORS preflight 並自動支援 HTTP Cache `Vary`。
3. 在 `crates/dom`、`crates/dom_api`、`crates/dom_js` 實作 `[SecureContext]` 僅對 JS 暴露的 `NavigatorUAData`（`Window`、`DedicatedWorker`、`SharedWorker`，不擴充 `dom_wasm` WIT），提供 `brands`、`mobile`、`platform`、`toJSON()` 與受 `ch-ua-high-entropy-values` 閘控之 `getHighEntropyValues(hints)`。
4. 在 `crates/browser`、`crates/renderer`、`crates/shell` 實作完整的 HTTP `204`／`205` 導覽不 commit 語義（保留原文件與歷史紀錄、還原 `visible_url()`、複用既有 `RendererMsg::NavigationDropped` 解除同行程子 frame 與主框架 pending 導覽並解除父頁 `load` 阻塞、跨行程同步 `RemoteFrameLoading(false)`、自動化 `Page.navigate`／`Machopo.waitForLoad` 正常結束，零新增 IPC 訊息變體）。
5. 擴充 `RendererMsg::UpdateScreenRects` 帶入固定 16-byte `view_screen_rect: RectF`（對齊 Chromium `Widget::UpdateScreenRects`），由 `shell` 計算網頁內容區螢幕座標，於 `dom_api::input` 輸出真實 `MouseEvent`／`PointerEvent`／`WheelEvent` 的 `screenX`／`screenY`。

### 不在範圍內

- `Critical-CH` 回應標頭與首跳導覽自動重送。
- `Accept-CH` SQLite 磁碟持久化（跨重開瀏覽器保留）。
- `<meta http-equiv="accept-ch">` 與 `<meta http-equiv="delegate-ch">` HTML 委派。
- 非 UA 類 Client Hints（`DPR`、`Viewport-Width`、`Width`、`Device-Memory`、`Save-Data`、`Sec-CH-Prefers-Color-Scheme`、`Sec-CH-Prefers-Reduced-Motion` 等）。
- 讀取作業系統真實語系／OS 小版號（維持純 safe Rust、無 `unsafe` FFI 與無新外部 crate）與 `--lang`／CDP `Emulation.setUserAgentOverride` 指令（預留結構欄位以便日後擴充）。
- `dom_wasm` WIT 擴充（`NavigatorUAData` 僅對 JS 暴露）。

### 解決的 `docs/limitations.md` 條目

- 「網路」：移除「沒有 `Accept-Language`」；補充 UA Client Hints 僅支援記憶體 `Accept-CH` 與 11 個 `Sec-CH-UA*`（不含 `Critical-CH`、磁碟持久化、`<meta http-equiv="accept-ch">`／`<meta http-equiv="delegate-ch">` 與非 UA hints），剩餘限制維持記錄於 `docs/limitations.md`。
- 「Bindings 和 DOM API」／「事件」：補記 `navigator.userAgentData` 並從 `WorkerNavigator` 缺項清單移除 `userAgentData`；更新滑鼠／指標／滾輪事件 `screenX`、`screenY` 條目（依主視窗內容區螢幕座標 `view_screen_rect` 計算，另註明子 `<iframe>` 尚無父頁內偏移）。
- 「iframe」：移除「回應是 204、205 的導覽照樣 commit 一份空的文件（子 frame 和 main frame 都是）」條目。

## 設計概要

對網頁作者而言：

- 可信來源（`https:`、`localhost`、loopback）的 HTTP 請求預設攜帶 `Sec-CH-UA`、`Sec-CH-UA-Mobile`、`Sec-CH-UA-Platform`，且所有非 preflight HTTP 請求預設攜帶 `Accept-Language: en-US,en;q=0.9`（若 `fetch()`／XHR 已自行指定 `Accept-Language` 則不覆蓋）。
- 主框架可信來源回應送出 `Accept-CH: Sec-CH-UA-Arch, Sec-CH-UA-Platform-Version, ...` 後，同一工作階段內後續該來源的請求即附掛對應高熵標頭；若該文件同時送出 `Permissions-Policy: ch-ua-platform-version=*` 或在子框架加上 `<iframe allow="ch-ua-platform-version *">`，跨源子資源與跨源 `<iframe>` 亦會收到授權的高熵標頭。
- 在安全環境（`isSecureContext === true`）的 `Window`、`DedicatedWorker`、`SharedWorker` 上，`navigator.userAgentData` 提供 `brands`、`mobile`、`platform`、`toJSON()` 及非同步 `getHighEntropyValues([...])`。
- 導覽（含主頁連結、表單送出與 `<iframe src>`）收到 HTTP `204`／`205` 回應時，原文件與 session history 維持原狀、網址列還原、`<iframe src="/204">` 不會觸發 `iframe.onload` 亦不會卡住父頁 `window.onload`。
- 滑鼠、指標與滾輪事件的 `screenX`／`screenY` 反映網頁內容區在螢幕上的真實座標。

對改 machopo 的人而言：

- `site::user_agent` 為全專案唯一的 Chrome 里程碑、`UserAgent` 字串、`UserAgentMetadata`（含 GREASE 與高熵值）、`ClientHint` 標頭編解碼與 `Accept-Language` 格式化來源，不再分散在 `browser`、`net`、`dom_api`。
- 12 個 UA Client Hints feature（11 個 HTTP `ch-ua*` 與 JS 端 `ch-ua-high-entropy-values`）直接註冊在 `site::permissions_policy::PermissionsPolicyFeature` 中（`u8` discriminant `4..=15`，總計 16 個 feature，仍在 `MAX_POLICY_DECLARATIONS = 32` 與 `u64` 位元遮罩內），既有的 `<iframe allow>`、`document.permissionsPolicy` 與跨站 OOPIF 繼承全部自動支援。
- `AcceptChStore` 與 `PermissionsPolicy` 委派全在 Browser／`net` 側透過 `net::LoadOptions` 完成，不經 renderer 宣稱、零新增 `ResourceRequest`／`TrustedParams` wire 欄位。

## 詳細設計

### 1. 單一來源 UA Metadata 與 12 個 UA-CH Permissions Policy Feature（`crates/site`）

- 於 `crates/site` 新增 `user_agent` 模組（非測試碼開啟 panic lint）：
  - `CHROME_MAJOR: u32 = 152`（既有測試持續核對 `Cargo.toml` 的 `v8` 主版號）。
  - `BrandVersion { brand: String, version: String }` 與 `UserAgentMetadata`：`brands`、`full_version_list`、`full_version`（`"{major}.0.0.0"`）、`platform`（`"Windows"` / `"macOS"` / `"Linux"`）、`platform_version`（Windows `"15.0.0"`、macOS `"15.0.0"`、Linux `""`）、`architecture`（`"x86"` / `"arm"`）、`bitness`（`"64"` / `"32"`）、`model`（`""`）、`mobile`（`false`）、`wow64`（`false`）、`form_factors`（`vec!["Desktop"]`）。
  - `generate_brand_version_list(seed: u32, product_brand: &str, version: &str, full_version: bool)`：實作 Chromium `GenerateBrandVersionList` 正式 GREASE 演算法（11 字元表 `[' ', '(', ':', '-', '.', '/', ')', ';', '=', '?', '_']`、3 個 GREASE 版號 `["8", "99", "24"]`、6 種排列順序），產生 `"Chromium"`、`"Google Chrome"` 與 GREASE 三品牌清單。
  - `ClientHint`（11 變體，對應 11-bit `ClientHintMask(u16)`）：
    - 低熵（3）：`Ua`（`sec-ch-ua` / `ch-ua`）、`UaMobile`（`sec-ch-ua-mobile` / `ch-ua-mobile`）、`UaPlatform`（`sec-ch-ua-platform` / `ch-ua-platform`）。
    - 高熵（8）：`UaArch`、`UaBitness`、`UaFullVersion`、`UaFullVersionList`、`UaModel`、`UaPlatformVersion`、`UaWow64`、`UaFormFactors`。
  - `parse_accept_ch(header_values: &[&str]) -> ClientHintMask`：合併同名標頭後呼叫 `site::structured_headers::parse_list`，以 ASCII 大小寫不敏感比對 Token 至 11 個支援的 `ClientHint`（未知 token 靜默忽略；空標頭回傳空遮罩）。
  - `format_accept_language(languages: &[&str]) -> String`：依 Chromium `HttpUtil::GenerateAcceptLanguageHeader` 產生 q-value 字串（預設 `["en-US", "en"]` → `"en-US,en;q=0.9"`）。
  - `UserAgentMetadata::format_header(hint: ClientHint) -> String`：輸出符合 RFC 8941 語法的標頭值（如 `"\"Chromium\";v=\"152\", ..."`、`?0`、`"Windows"`、`"Desktop"`）。
- 擴充 `crates/site/src/permissions_policy.rs`：
  - 於 `PermissionsPolicyFeature` 新增 `ChUa = 4` 至 `ChUaFormFactors = 14`（11 個 HTTP Client Hints；`ChUa`/`ChUaMobile`/`ChUaPlatform` 為 `DefaultAllowlist::All`，其餘 8 個高熵為 `DefaultAllowlist::SelfOnly`），以及第 2 階段連同 `NavigatorUAData` 註冊的 `ChUaHighEntropyValues = 15`（`"ch-ua-high-entropy-values"`，`DefaultAllowlist::All`），總計 16 個 feature（`ALL_BITS = 0xFFFF`），同步更新 `ALL`、`ALL_BITS`、`name()`、`from_name()`、`from_ascii_case_insensitive()`、`from_u8()`、`default_allowlist()`。

### 2. 有界 `AcceptChStore`、Per-Hop 附掛與 Browser 委派接線（`crates/net`、`crates/browser`）

- 於 `crates/net` 新增 `client_hints` 模組：
  - `AcceptChStore`（包在 `Mutex` 內，每個 `NetworkContext` 一份，不跨 `StoragePartition` 共用）：
    - 容量上限 `MAX_ACCEPT_CH_ORIGINS: usize = 1_024`（LRU 淘汰；每筆只存 `(url::Origin, ClientHintMask)`，總記憶體 < 128 KiB）。
    - `update_from_response(url: &Url, headers: &[(String, String)])`：僅於 `is_potentially_trustworthy(url)` 且 `url.origin().is_tuple()` 且回應含至少一個 `accept-ch` 標頭時生效；解析為 `ClientHintMask` 覆寫該 origin（空遮罩即移除該條目）。
    - `hints_for_origin(origin: &url::Origin) -> ClientHintMask`：命中時更新 LRU 順序並回傳遮罩。
  - `ClientHintContext`（Browser 側設定在 `LoaderParams` 並透過 `net::LoadOptions` 傳給 `NetworkContext`，**完全不動 `protocol::network::TrustedParams`、不經 IPC 序列化**）：
    - `top_level_origin: Option<url::Origin>`（主框架與其所有子 frame、dedicated／shared worker 皆攜帶其所屬頂層文件 origin）。
    - `policy: ClientHintPolicy`（`TopLevel`、`Document(Arc<PermissionsPolicy>)` 或 `ChildNavigation { parent, container, opaque_origin }`；後者同時結合父文件標頭與 `<iframe allow>` 快照，在 `container` 未指定該 feature 時允許父頁明確標頭如 `ch-ua-platform-version=*` 對該導覽請求放行；當子 frame 帶有 `SandboxFlags::ORIGIN`（不含 `allow-same-origin`）時 `opaque_origin = true`，改以 `&Origin::new_opaque()` 評估，使預設 `*` 的低熵標頭照送、預設 `self` 的高熵標頭即便同源 URL 亦被抑制——此邊界由第 3 階段 WPT `client-hints/sandbox/iframe.https.html` 揪出並修正）。
  - `add_headers(...)` 於 `crates/net/src/url_loader.rs` 每個 hop（`cors.preflight` 之後、`http_cache::transaction::send` 之前）執行：
    1. `Accept-Language`：若 `network_params.accept_language` 非空且請求標頭中尚無 `accept-language`（大小寫不敏感），附掛 `("accept-language", ...)`；CORS preflight `OPTIONS` 不附掛。
    2. `Sec-CH-UA*`：若 `!is_potentially_trustworthy(&wire_url)` 則直接略過。否則：
       - 若為**主框架導覽**（`RequestMode::Navigate` 且 `RequestDestination::Document`）：附掛全部 3 個低熵標頭，以及 `accept_ch.hints_for_origin(&wire_url.origin())` 中的高熵標頭。
       - 若為**子框架導覽、子資源或 worker 請求**：
         - 低熵 3 項：以 `permissions_policy` 呼叫 `is_feature_enabled_for_origin(feature, &target_origin)`（預設 `*`；無政策時放行）。
         - 高熵 8 項：查詢 `top_level_origin`（若無則退回 `target_origin`）在 `AcceptChStore` 中的 opt-in 遮罩，且要求 `permissions_policy.is_feature_enabled_for_origin(feature, &target_origin)` 為真才附掛。
    3. 所有 `Sec-CH-UA*` 於 CORS preflight 計算之後附掛，不觸發 preflight 且不送在 preflight `OPTIONS` 上；因位於 HTTP cache 之前，既有 `http_cache` 的 `Vary` 比對自動生效。
  - 寫入時機：`url_loader.rs` 或 `WebContents` 於**主框架非 204/205 可信導覽回應**時呼叫 `AcceptChStore::update_from_response`（子資源與 `<iframe>` 的 `Accept-CH` 忽略，防止第三方子資源污染主頁 opt-in）。
  - `crates/protocol/src/network.rs`：核對 `is_forbidden_request_header` 已封鎖 `sec-*` 前綴（含 `sec-ch-*`），且 `is_cors_safelisted_request_header` 維持現有 `accept-language` 規則。
- `crates/browser`：
  - `user_agent.rs` 委派至 `site::user_agent` 並提供 `user_agent_metadata()`。
  - `LoaderParams`（`render_process_host.rs`）與子框架／worker 導覽建立 `ClientHintContext`（含 `Arc<site::PermissionsPolicy>`、`top_level_origin` 與 sandbox `opaque_origin`），經 `net::LoadOptions` 傳給 `NetworkContext`（不改動 `protocol::network::TrustedParams`）。

### 3. JS `navigator.userAgentData`（`crates/dom`、`crates/dom_api`、`crates/dom_js`）

- `crates/dom/src/navigator.rs` 新增輕量 GC 物件 `NavigatorUAData`（`GcObject`，掛於 `Navigator` 的惰性 `Option<Member<NavigatorUAData>>` 欄位，提供 `[SameObject]` 語義）。
- `crates/dom_api/src/navigator.rs`／`interfaces.rs`／`typed.rs`：
  - 僅對 JS 暴露（`#[js_only]`，不改 `crates/dom_wasm/wit/machopo-dom.wit`），加 `[SecureContext]` 保護，同時暴露於 `Window`、`DedicatedWorker`、`SharedWorker` 的 `Navigator` / `WorkerNavigator`（`navigator.userAgentData`）。
  - 介面 `NavigatorUAData`（無建構子）：
    - `readonly attribute FrozenArray<NavigatorUABrandVersion> brands`（每次呼叫依規範回傳凍結陣列複本或快取凍結陣列，成員為 `{ brand, version }` 普通物件）。
    - `readonly attribute boolean mobile`
    - `readonly attribute DOMString platform`
    - `toJSON()`：回傳 `{ brands, mobile, platform }`。
    - `getHighEntropyValues(sequence<DOMString> hints) -> Promise<UADataValues>`：立即回傳已 resolve 的 Promise，結果物件必定包含低熵三欄（`brands`、`mobile`、`platform`），並於 `Window` 端依 `ch-ua-high-entropy-values` Permissions Policy 放行（遭禁用時僅回低熵三欄）後，依 `hints` 中出現的合法鍵填入對應高熵欄位（`architecture`、`bitness`、`formFactors`、`fullVersionList`、`model`、`platformVersion`、`uaFullVersion`、`wow64`；未知鍵依規範忽略）。
  - 元資料從 `site::user_agent::UserAgentMetadata::default_for_platform()` 取得（或由 `Dom::user_agent_metadata` 注入，與 HTTP 標頭完全同源）。

### 4. HTTP `204`／`205` 導覽保留原文件（`crates/browser`、`crates/renderer`、`crates/shell`）

- 複用既有固定 25-byte `RendererMsg::NavigationDropped { frame: FrameToken, id: u64 }`（零新增 `protocol` 訊息變體）。
- `crates/browser/src/web_contents.rs`：
  - 於 `on_navigation_response_started_with` 收到 `matches!(head.status, 204 | 205)` 時：
    - 取出 `NavigationRequest` 並丟棄 `body` pipe（不呼叫 `read_body_start`／`commit_response`，且 `url_loader.rs` 不寫入 `Accept-CH`）；移除 `NavigationRequest` 後 `visible_url()` 即自動回退至 `committed_url`（第 2 階段 mutation test 揪出額外清除 `shown_navigation` 為冗餘分支並已刪除）。
    - 呼叫 `self.controller.did_stop(navigation_id)` 撤回 pending entry 並還原 `visible_url()`。
    - 若 `navigation.begin` 為 `Some(begin)`，呼叫既有的 `self.dropped(&begin)` 送出 `RendererMsg::NavigationDropped { frame: begin.frame, id: begin.id }`；若為跨行程子 frame，呼叫 `sync_remote_frame_loading(hosts, frame)` 讓父行程 proxy 收到 `RemoteFrameLoading { loading: false }`（不發 `DispatchLoadEventForFrameOwner`）。
    - 發出 `ContentsEvent::NavigationAbortedNoContent { frame, devtools_frame, navigation_id }` 通知外層 embedder。
- `crates/renderer/src/render_thread/documents.rs`：
  - 將既有 `navigation_dropped(token, id)` 的查表由 `child_of_token(token)` 擴大為 `frame_of_token(token)`，使主框架與同行程子 frame 皆能清除符合 `id` 的 pending navigation，並在有父文件時呼叫 `self.finish_load(parent)`（解除父頁 `window.onload` 阻塞、不發 `iframe.onload`）。
- `crates/shell/src/automation_session.rs`：
  - 收到 `ContentsEvent::NavigationAbortedNoContent` 時：若為主框架，呼叫 `self.navigation_ready(tab, navigation_id, Some("net::ERR_ABORTED".to_owned()))`（對齊 Chrome DevTools `Page.navigate`），並結束等待該 `(tab, navigation_id)` 的 `self.loads`（讓 `Machopo.waitForLoad` 與 WebDriver `Navigate To` 立即返回 `Ok` 而不逾時）。

### 5. `MouseEvent`／`PointerEvent`／`WheelEvent` 的 `screenX`／`screenY`（`crates/protocol`、`crates/shell`、`crates/renderer`、`crates/dom_api`）

- `crates/protocol/src/renderer.rs`：`RendererMsg::UpdateScreenRects` 新增固定 16-byte `view_screen_rect: RectF`（對齊 Chromium `Widget::UpdateScreenRects(view_screen_rect, window_screen_rect)`；`MaxWireLen` 維持固定大小）。
- `crates/shell`（`browser_window.rs`／`browser_view.rs`／`headless.rs`）：送出 `UpdateScreenRects` 時填入網頁內容區在螢幕座標系下的矩形 `view_screen_rect`（視窗模式為 `window_screen_rect.origin + web_view_origin_in_window`；無頭模式同 `window_screen_rect`）。
- `crates/renderer`（`frame_view.rs`／`render_thread.rs`）與 `crates/dom_api`（`layout.rs`、`input.rs`）：`FrameLayout` 暴露 `view_screen_rect(&self) -> Option<RectF>`；`input.rs` 建構滑鼠／指標／滾輪事件的 `MouseEventInfo` 時以 `view_screen_rect.map_or(0.0, |r| f64::from(r.x)) + f64::from(input.point.x)` 與 `y` 計算 `screen_x`／`screen_y`（保留既有 trusted 非 pointer 整數 `floor` 規則）。

### 測試

- **單元與整合測試**：
  - `crates/site`：GREASE 三品牌排列與字元表、11 個 `ClientHint` 標頭序列化、`parse_accept_ch`（多標頭合併、大小寫、空值、畸形輸入無 panic）、`format_accept_language`、11 個 `ch-ua*` Permissions Policy 預設 allowlist 與繼承。
  - `crates/net`：可信 vs 不可信 URL 閘門、`AcceptChStore` LRU 1,024 上限與空 `Accept-CH` 清除、主框架寫入 vs 子資源／iframe 忽略、跨源委派（top-level `Accept-CH` + `PermissionsPolicy`）、跨源 redirect 逐跳重算、CORS preflight 不觸發且不附掛、HTTP Cache `Vary: Sec-CH-UA*` 與 `Vary: Accept-Language`、作者自訂 `Accept-Language` 不被覆蓋。
  - `crates/browser`：HTTP `204`／`205` 主框架與子 frame 導覽保留原文件與歷史紀錄、`visible_url()` 還原、Cookies 寫入、不污染 `Accept-CH`、跨行程 OOPIF `RemoteFrameLoading(false)` 解除父頁 `load` 阻塞且不發 `iframe.onload`。
  - `crates/dom_js`：`navigator.userAgentData`（`Window`、`DedicatedWorker`、`SharedWorker`；`[SecureContext]` 隱藏於非安全環境；`brands`/`mobile`/`platform`/`toJSON()`/`getHighEntropyValues()` 含未知 hint 忽略與 `--expose-gc` 保活）；`dom_api` 介面表與 `dom_wasm` WIT 凍結零擴張。
  - `crates/shell`：跨行程 OOPIF 端對端測試（`a.test` 送 `Accept-CH` + `Permissions-Policy: ch-ua-platform-version=*`，驗證 `b.test` 子資源與跨站 `<iframe>` 皆收到高熵標頭，且未授權之高熵標頭不送）、`204`/`205` 導覽與 `Page.navigate`／WebDriver 不卡住、`<iframe src="/204">` 父頁 `window.onload` 正常觸發、`MouseEvent.screenX/Y` 隨 `view_screen_rect` 偏移。
- **WPT**：跑上游 `ua-client-hints/`、`client-hints/`（UA 相關）、`fetch/`、`xhr/`、`html/browsers/browsing-the-web/navigating-across-documents/` 的 204/205 測試與 `permissions-policy/`（因新增 11 個 feature，同步驗證 `permissions-policy/idlharness.window.js` 等既有測試），納管全過檔案並清理既有 `.ini`。
- **測試與驗收結果**：完整單元／整合測試、跨行程 OOPIF 測試、WPT 收斂、`about:demo` 與情境測試及 mutation test 結果見 [progress.md](progress.md)。因新增 `dom::NavigatorUAData` GC 物件，merge 回 `main` 後於 GitHub Actions 觸發 `nightly.yml`（`gc`）。

### 分階段

1. **第 1 階段**：`crates/site` 單一來源 UA Metadata／11 個 HTTP `ch-ua*` feature、`crates/net` `AcceptChStore` 與 Per-Hop 標頭附掛、`crates/browser` 委派接線。
2. **第 2 階段**：`ch-ua-high-entropy-values` 與 `NavigatorUAData` JS 介面、HTTP `204`／`205` 導覽保留原文件（複用 `RendererMsg::NavigationDropped` 與自動化收尾）、`UpdateScreenRects.view_screen_rect` 與 `MouseEvent.screenX/Y`。
3. **第 3 階段**：雙模式跨行程 OOPIF 端對端測試、WPT 收斂（含修正 sandboxed iframe opaque origin 抑制高熵提示）、`about:demo` 與情境、全 workspace 與 mutation test 收尾、更新 `docs/limitations.md` 與相關 README。

## 缺點

- `PermissionsPolicyFeature` 從 4 個擴充至 16 個，`document.permissionsPolicy.features()` 輸出增加 12 項（11 個 HTTP `ch-ua*` 與 `ch-ua-high-entropy-values`，與 Chrome 一致），但 `WireContainerPolicy` 上限維持 32、`inherited_bits` 維持 8-byte `u64`，零線材結構膨脹。
- `AcceptChStore` 為純記憶體表，重開瀏覽器第一次進站時需等首頁回應後才帶高熵標頭；且 `platformVersion` 為固定平台常數（`"15.0.0"` / `""`），不讀真實 OS 小版號（剩餘限制見 `docs/limitations.md`）。
- 零新增 IPC 訊息變體（204／205 複用既有固定 25-byte `RendererMsg::NavigationDropped`），僅於 `RendererMsg::UpdateScreenRects` 擴充固定 16-byte `view_screen_rect` 欄位，維持全線材編譯期有界與零新增 `legacy_unbounded`。

## 理由和其他做法

- **為什麼選 1A（掛入 RFC 0210 Permissions Policy）而非 1C（僅同源）或 1B（含 `Critical-CH` 與 SQLite 持久化）**：RFC 0210 已完成，將 11 個 `ch-ua*` 註冊為標準 feature 成本極低且能立刻支援 `Permissions-Policy: ch-ua-*=*` 跨源委派（如 `accounts.google.com`）；省略 `Critical-CH` 重送狀態機與磁碟 schema 可避免與 [RFC 0211](../0211-request-results-and-budgets/README.md) 交錯並保持範圍精準。
- **為什麼選 2A（`Chromium` + `Google Chrome` + GREASE，`{major}.0.0.0`）而非 2B／2C**：與既有 `User-Agent`（`Chrome/152.0.0.0`）與 `navigator.vendor`（`"Google Inc."`）一致；Brave 等瀏覽器雖於 `Sec-CH-UA` 放入自家名字，但對全新無市佔的 `"machopo"` 而言，保持與 UA 一致最能避免網站相容性與風控誤判，且僅為單一常數，未來可輕易切換。
- **為什麼選 3A（純 safe 平台常數）而非 3B／3C**：遵守 `unsafe` 僅限 `bindings`／`ipc` 約定且不引入新外部 crate，同時避免 Windows 回空字串被判異常。
- **為什麼選 4A（單一來源 `en-US,en;q=0.9`）而非 4B**：免去 Windows OS 語系 FFI／新 crate，確保跨機與 CI 測試 100% 一致，並維持 HTTP 與 `navigator.languages` 單一來源。
- **為什麼選 5A（Browser 側 `AcceptChStore` + `top_level_origin` + `PermissionsPolicy`）而非 5B／5C**：只有查頂層文件 opt-in 搭配發起文件 `PermissionsPolicy` 才能正確委派給從未作為主頁載入的跨源子資源網域（如 `www.gstatic.com`），且不信任 renderer 宣稱。
- **為什麼選 6A + 2-1A（複用既有固定 25-byte `RendererMsg::NavigationDropped`）而非 6B 或新增 `AbortNavigation`**：若不通知 renderer 清除同行程 `<iframe src="/204">` 的 `pending_navigation`，父頁 `window.onload` 會永久阻塞；既有 `NavigationDropped` 已具備相同線材形狀與語義，將 `documents.rs::navigation_dropped` 查表擴大至 `frame_of_token` 即可一併涵蓋主框架且零新增 IPC 變體。

## 先例

- **Chromium**：
  - `components/embedder_support/user_agent_utils.cc`（`GetUserAgentBrandList`、`GenerateBrandVersionList`、Win11 `15.0.0`／Linux `""` 平台版本規則）；
  - `services/network/public/cpp/permissions_policy/` 與 `content/browser/client_hints/`（`PermissionsPolicyFeature::kClientHintUA*`、`ParseAndPersistAcceptCHForNavigation`、頂層 `Accept-CH` + 文件 `PermissionsPolicy` 跨源委派）；
  - `net/http/http_util.cc`（`GenerateAcceptLanguageHeader`）；
  - `content/browser/renderer_host/navigation_request.cc`（`OnResponseStarted` 遇 204/205 以 `net::ERR_ABORTED` 中止不 commit、還原 visible entry、不觸發 `iframe.onload`、解除父頁 load 阻塞）；
  - `blink.mojom.Widget::UpdateScreenRects(view_screen_rect, window_screen_rect)`。
- **Brave**：傳統 `User-Agent` 偽裝成標準 reduced Chrome UA，高熵 `fullVersion` 歸零為 `{major}.0.0.0` 防細粒度指紋（本 RFC 採相同歸零版號策略）。
- **Firefox／WebKit**：尚未支援 `navigator.userAgentData` 與 `Sec-CH-UA*`；兩者皆支援 `Accept-Language` 與 HTML §7.4.2.2 的 HTTP `204`/`205` 不 commit 語義。

## 已決定的事項

以下 6 項設計決定於 2026-12-14 逐條確認：

1. **整體範圍與深度（`1A`）**：實作 HTTP 低／高熵 UA Client Hints、`Accept-CH` 記憶體記憶、將全部 11 個 `ch-ua*` 接進 Permissions Policy 支援跨源委派、JS-only `[SecureContext] navigator.userAgentData`（`Window`/`DedicatedWorker`/`SharedWorker`）、HTTP `Accept-Language`、HTTP `204`/`205` 導覽保留原頁，以及純 safe 修正 `MouseEvent.screenX/Y`；不做 `Critical-CH` 重送、磁碟持久化、`<meta http-equiv="delegate-ch">` 與非 UA hints（不選 1B／1C）。
2. **`Sec-CH-UA` Brand 與版本號（`2A`）**：送 3 品牌 `"Chromium"` + `"Google Chrome"` + Chromium 正式 GREASE 演算法（以 `CHROME_MAJOR` 為種子），完整版號採 `"{CHROME_MAJOR}.0.0.0"`，抽至 `site::user_agent` 作全專案單一來源（不選 2B／2C）。
3. **高熵 `platformVersion` 來源（`3A`）**：採純 safe 固定平台常數（Windows `"15.0.0"`、macOS `"15.0.0"`、Linux `""`），零 `unsafe`、零新 crate，欄位保留由 Browser 注入（不選 3B／3C）。
4. **`Accept-Language` 來源（`4A`）**：與 `navigator.language(s)` 共用單一來源預設 `["en-US", "en"]` → `Accept-Language: en-US,en;q=0.9`，僅於請求未自訂 `Accept-Language` 且非 CORS preflight 時附掛，`NetworkContextParams` 預留 `accept_language` 擴充欄位（不選 4B）。
5. **`Accept-CH` 儲存與委派接線（`5A`）**：於 `NetworkContext` 維護 `MAX_ACCEPT_CH_ORIGINS = 1_024` 有界 LRU 記憶體表（僅主框架可信回應寫入、空值清除），由 Browser 內部 `LoaderParams`／`net::LoadOptions` 攜帶 `ClientHintContext`（含 `Arc<PermissionsPolicy>`、`top_level_origin` 與 sandbox `opaque_origin`，不修改 `TrustedParams`、零新 wire 欄位），於 `url_loader.rs` 逐跳在 CORS preflight 之後、HTTP cache 之前附掛（不選 5B／5C）。
6. **HTTP `204`／`205` 導覽收尾（`6A` + `2-1A`）**：Browser 不 commit、丟棄導覽並還原 `visible_url()` 與歷史狀態，複用既有固定 25-byte `RendererMsg::NavigationDropped { frame, id }`（並將 `documents.rs::navigation_dropped` 擴大至 `frame_of_token` 以涵蓋主框架；零新增 IPC 訊息變體），跨行程同步 `RemoteFrameLoading(false)`（皆不發 `iframe.onload`），並由 `automation_session` 以 `net::ERR_ABORTED` 完成 `Page.navigate` 並解除 `Machopo.waitForLoad`（不選 6B／2-1B）。
7. **第 1 階段細部定案（2026-12-14 確認維持）**：
   - `ClientHintContext` 經 Browser 內部 `net::LoadOptions` 傳遞（與 `UploadBody` 並列），完全不修改 `protocol::network::TrustedParams`；
   - `NetworkContextParams::default()` 預設啟用 `user_agent_metadata` 與 `accept_language: "en-US,en;q=0.9"`（`user_agent` 維持空字串，呼叫端可明確關閉）；
   - `url_loader.rs` 於主框架導覽重導 hop 與最終非 `204`/`205` 回應即時更新 `AcceptChStore`，混合空／非空或畸形 `Accept-CH` 清空快取，且 `ClientHintPolicy::ChildNavigation` 結合父頁標頭與 `<iframe allow>` 快照。
8. **第 2 階段細部決定（2026-12-14 逐條確認）**：
   - **`2-1A`**：HTTP `204`/`205` 複用既有 `RendererMsg::NavigationDropped`（零新 IPC 變體，不選 2-1B）。
   - **`2-2A`**：註冊第 12 個 UA-CH feature `ch-ua-high-entropy-values`（`PermissionsPolicyFeature::ChUaHighEntropyValues = 15`，預設 `*`，總計 16 項），於 `Window` 端 `getHighEntropyValues()` 強制執行以對齊 Chromium 與 6 支 WPT（不選 2-2B）。
   - **`2-3A`**：以標準 `dom::NavigatorUAData`（`GcObject`，掛於 `dom::Navigator` 惰性 `Member`）＋ `dom_api/src/interfaces.rs` `#[exposed(Window, Worker)] #[secure_context]` ＋ `dom_js` V8 封裝實作（`dom_wasm` WIT 零擴張，merge 後觸發 `nightly.yml` `gc`；不選 2-3B）。
   - **`2-4A`**：於 `RendererMsg::UpdateScreenRects` 新增固定 16-byte `view_screen_rect: RectF`（對齊 Chromium `Widget::UpdateScreenRects`），由 `BrowserView` 填入 `window_origin + web_view.bounds.origin`，供 `dom_api::input` 換算真實 `screenX`/`screenY`（不選 2-4B）。

## 待決定

無（核心設計已全數確認；各階段實作細節若有跨模組取捨再於該階段開始前確認）。

## 之後的可能

- `Critical-CH` 導覽首跳重送與 `<meta http-equiv="accept-ch">`／`<meta http-equiv="delegate-ch">`。
- `Accept-CH` SQLite 磁碟持久化（隨 `Profile` 清除站點資料一併清除）。
- 非 UA Client Hints（`Sec-CH-Prefers-Color-Scheme`、`Sec-CH-Prefers-Reduced-Motion`、`DPR`、`Viewport-Width`、`Device-Memory`）。
- 瀏覽器語系設定／`--lang` 旗標與 CDP `Emulation.setUserAgentOverride` 整合。

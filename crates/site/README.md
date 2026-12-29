# site

對應 Chromium 的 `//net/base` 和 `blink/public/common` 裡 browser 和 renderer 兩邊都連結的那一部分：一份資料是「哪個網站的」。Browser、network service 和 renderer 都能用它；public suffix list（`psl` crate）只在這裡。

## `registrable_domain`

host 的 registrable domain（public suffix 加一個 label，eTLD+1），照 Chromium 的 `GetDomainAndRegistry` 加 `INCLUDE_PRIVATE_REGISTRIES`：

```rust
use url::Host;
site::registrable_domain(&Host::Domain("a.b.example.co.uk")); // Some("example.co.uk")
site::registrable_domain(&Host::Domain("x.alice.github.io")); // Some("alice.github.io")
site::registrable_domain(&Host::Domain("a.b.test"));          // Some("b.test")
site::registrable_domain(&Host::Domain("co.uk"));             // None
```

- 清單的 private 那一段也算（`github.io` 底下每個使用者各一個）；清單不認得的頂層網域照樣當後綴。
- 沒有的：IP 位址、public suffix 本身、只有一個 label 的名稱（`localhost`）、有空的 label 的名稱。名稱最後的點留著。
- host 要是網址裡的樣子：小寫的 ASCII，國際化的名稱是 punycode。`psl` 不轉小寫，也會把 IP 位址的數字當成 label，所以收 `url::Host`。
- 更新清單：`cargo update -p psl`（清單一變它就發版）。

## `Site`

HTML 的「obtain a site」，Chromium 的 `net::SchemefulSite`：「same site」比的東西。

```rust
let site = site::Site::of(&url.origin()); // 或 Site::of_url(&url)
site.serialize();                         // "https://example.com"，opaque 的是 "null"
```

- tuple origin 的網站是 scheme 加 registrable domain；沒有 registrable domain 的（IP 位址、`localhost`、public suffix 本身）是 scheme 加 host。不看 port。
- opaque 的 origin 的網站就是那個 origin：只和自己相等。`serialize()` 分不出兩個 opaque 的網站，不能拿來比。
- `url` crate 只給 http、https、ftp、ws、wss 的網址 tuple origin，正好是 Chromium 會查 registrable domain 的那幾種 scheme；`file:` 的 origin 是 opaque 的。`ws`、`wss` 在算網站之前先摺疊成 `http`、`https`（與 Chromium 的 `net::SchemefulSite` 一致）。

## `StorageKey`

一個 frame 的儲存照什麼分（Storage Standard 的 storage key，Chromium 開著第三方儲存分區的 `blink::StorageKey`，現在是預設）：文件的 origin、最上層 frame 的網站，和 ancestor chain bit（`AncestorChainBit`：這個 frame 和它所在的每個 frame 都是最上層的網站時是 `SameSite`）。

```rust
// 這個 frame 的 origin，和它所在的 frame 的 origin：parent 的在前，最上層的在最後。
let key = site::StorageKey::of_frame(&origin, [&parent, &top]);
key.is_third_party(); // 不是最上層的網站、中間隔著別的網站的 frame，或是 opaque 的
```

- 照 `RenderFrameHostImpl::CalculateStorageKey` 算：`a.example` 嵌在 `b.example` 裡、`b.example` 又嵌在 `a.example` 裡，內層的那個也是第三方（`b.example` 控制得了它）。
- 沒有 nonce（machopo 沒有 credentialless 的 iframe）。
- 由 Browser 的 frame 樹算（`FrameTree::storage_key`），renderer 不自己算。

## `ReferrerPolicy`

W3C Referrer Policy 的 1-byte `#[repr(u8)]` 列舉（`Default`、`NoReferrer`、`NoReferrerWhenDowngrade`、`SameOrigin`、`Origin`、`StrictOrigin`、`OriginWhenCrossOrigin`、`StrictOriginWhenCrossOrigin`、`UnsafeUrl`），對應 Chromium 的 `network::mojom::ReferrerPolicy`，附帶 `serde` 序列化與 `parse_token`、`parse_exact`、`parse_header`、`parse_meta_token`、`as_str`、`effective`、`or_fallback`。`protocol::network::ReferrerPolicy` 與 `dom::ReferrerPolicy` 直接 re-export 同一型別，`css::UrlContext` 與 `computed_style::ImageUrl` 也直接持有它，全 workspace 不留鏡像列舉或 `u8` 編碼。

## `sandbox`

HTML 的 sandboxing flag set 與解析器（對應 Chromium 的 `network::mojom::WebSandboxFlags` 與 `network::ParseWebSandboxPolicy`；非測試碼開啟不可信輸入 panic lint），由 `site::csp`、`protocol::sandbox`（完整 re-export 並實作 `MaxWireLen`）、`browser`、`dom_api` 與 `renderer` 共用：

- `SandboxFlags`：19 個位元旗標（`NONE`、`ALL`、`from_bits`、`bits`、`contains`、`is_empty`、`union`／`|`）。
- `parse`／`ParsedSandbox`／`is_token`：依 ASCII 空白切分 15 個 HTML `allow-*` token（不分大小寫）自 `SandboxFlags::ALL` 扣除，不重複保序輸出 Chromium 原文無效 token 錯誤訊息。

## `structured_headers` 與 `permissions_policy`

- `structured_headers`：無 panic、純 safe Rust 的 RFC 8941 Structured Field Values 子集解析器（Dictionary、List、Inner List、Token、String、Boolean、Integer 與 Parameters），供 `Permissions-Policy` 與 Client Hints 共用；非測試碼開啟不可信輸入 panic lint。
- `permissions_policy`：W3C Permissions Policy 核心引擎（對應 Chromium 的 `//services/network/public/cpp/permissions_policy/`），包含 `PermissionsPolicyFeature`（目前註冊 `geolocation`、`screen-wake-lock`、`cross-origin-isolated`、`sync-xhr`、11 個 HTTP `ch-ua*`、JS 端 `ch-ua-high-entropy-values`、`fullscreen`、`autoplay`、`clipboard-read` 與 `clipboard-write` 共 20 個 feature）、`OriginWithPossibleWildcards`（HTTP 標頭子網域萬用字元；`<iframe allow>` 拒收）、四欄 `Allowlist`（`matches_all`、`matches_opaque_src`、`self_if_matches`、`allowed_origins`）、`parse_header`／`parse_header_value`、`parse_allow_attribute` 與 §7.3 繼承／查詢／`iframe.permissionsPolicy` 計算演算法；非測試碼同樣開啟不可信輸入 panic lint。

## `permissions`

Permissions API 的權限裡背後真的有功能的那幾個（`PermissionName`：`storage-access`、`screen-wake-lock`、`clipboard-read`、`clipboard-write`）和它的三種 `PermissionState`（對應 Chromium 的 `blink::PermissionType`、`blink::mojom::PermissionStatus`），由 `protocol`、`browser`、`shell`、`driver`、`dom` 與 `dom_api` 共用。`query()` 認得的其他名字在 `dom_api`；某個功能做了，在這裡加一個，自動化的 `Machopo.setPermission` 和 WebDriver 的 Set Permission 就跟著收。

## `user_agent`

全專案單一來源的 User-Agent、UA Client Hints 與語系定義（對應 Chromium 的 `//components/embedder_support/user_agent_utils.cc`、`//services/network/public/cpp/client_hints.cc` 與 `//net/http/http_util.cc`；非測試碼開啟不可信輸入 panic lint）：

- `PRODUCT_BRAND`、`PRODUCT_VERSION`、`CHROME_MAJOR`、`user_agent()`：混合式 reduced UA 字串（在標準 `AppleWebKit`/`Chrome`/`Safari` 相容 token 前帶入 `Machopo/<版本>`，`Chrome` 主版號和連結的 V8 同步，`dom_js` 的測試拿 V8 自己說的版本比）。
- `DEFAULT_LANGUAGES`、`format_accept_language`、`default_accept_language()`：HTTP `Accept-Language` q-value 格式化與 `navigator.language(s)` 共用來源。
- `BrandVersion`、`UserAgentMetadata`、`generate_brand_version_list`：Chromium 正式 GREASE 演算法三品牌（`"Chromium"`、`"Machopo"`、GREASE）、`{major}.0.0.0` 與固定平台常數 `platform_version`。
- `ClientHint`、`ClientHintMask`、`parse_accept_ch_value`、`parse_accept_ch_response`：11 個 UA Client Hints 標頭與對應 `PermissionsPolicyFeature` 的對應、RFC 8941 序列化與 `Accept-CH` 標頭解析。

## `sri`

W3C Subresource Integrity 解析、最強演算法篩選、digest 比對與 Chromium 風格 console 錯誤訊息格式化（對應 Blink 的 `third_party/blink/renderer/platform/loader/subresource_integrity.cc`；非測試碼開啟不可信輸入 panic lint）。不引入密碼學依賴，實際雜湊由呼叫端以 `webcrypto::digest` 計算；`site::csp` 直接共用這裡的 `HashAlgorithm`（`Sha256 < Sha384 < Sha512`）、`Hash` 與 base64／base64url 解碼設定：

- `parse_metadata`／`has_valid_metadata`：依 ASCII 空白切 token、於第一個 `?` 截斷選項、ASCII 不分大小寫匹配 `sha256-`／`sha384-`／`sha512-`（不含 CSP 專用的 `sha-256-` 連字號形式），支援標準 base64／base64url 與省略 padding，忽略未知演算法與非 base64 token，並保留語法合法但長度 `1 mod 4` 的 token（以空 digest 參與最強演算法選取而確保驗證失敗）。
- `strongest_algorithm`、`verify_digest`、`check_integrity`、`IntegrityFailure`、`console_error_message`：空有效集合直接放行且不呼叫雜湊函式，`opaque` 回應回傳 `IntegrityFailure::Ineligible`，其餘僅對最強演算法算一次雜湊並比對同強度任一項目。

## `csp`

Content Security Policy 的型別、parser 和「URL 合不合來源清單」（對應 Chromium 的 `//services/network/public/cpp/content_security_policy/`），Browser 和 renderer 用同一份；非測試碼開啟不可信輸入 panic lint。和規範不一樣的地方照 Chromium 的 parser 和比對。

- `parse`（一個 header 的值或一個 `<meta>` 的內容，逗號分開的每一份）、`of_response`（一個回應的 `Content-Security-Policy` 和 `-Report-Only`，先 enforce 的、再 report-only 的）產出 `Policy`：原文（`text`）、`Disposition`、`Delivery`（header 或 `<meta>`）、`'self'`（`SelfSource`：回應的 URL 的 scheme、host、port，policy 被繼承之後不變）、認得的 directive（`Directive`，24 個；不認得的、重複的、值裡有不是可印 ASCII 的、report-only 或 `<meta>` 不收的都丟掉）和解析時的訊息（`errors`，照 Chromium 的文字）。
- `SourceList`：`'self'`、`*`、scheme 和 host 的來源（`*.` 的萬用、port、`:*`、path）、nonce、hash（sha256／384／512，base64 和 base64url）、`'unsafe-inline'`、`'unsafe-eval'`、`'wasm-unsafe-eval'`、`'strict-dynamic'`、`'unsafe-hashes'`、`'report-sample'`。`frame-ancestors` 只收地方的來源。來源沒有 IPv6 的 host（規範的文法沒有）。
- 上限：`MAX_POLICY_TEXT_BYTES`（一份 policy 的原文，64 KiB）、`MAX_POLICIES`（一份文件或 worker 的 policy，32 份）。`fit` 把解析出來的 policy 收進上限裡：enforce 的超過是 `Err`（漏掉它等於准了它不准的，呼叫的人要拒絕整個回應），report-only 的超過就丟掉、留一則訊息；`deny_all` 是什麼都不准的 policy，給沒辦法拒絕回應的地方用。Browser 留著的 policy 不帶解析時的訊息（`Policy::without_errors`）：renderer 拿原文再解析一次（`Policy::parse`），訊息由它說。
- `Policy::governing`：一個 directive 由誰管（自己，或 fallback 的鏈上 policy 有的第一個：`img-src` 到 `default-src`、`worker-src` 到 `child-src` 到 `script-src` 到 `default-src`……）；`Policy::refuses_url`：哪個 directive 不准這個 URL。擋不擋由呼叫的人看 `disposition`。`Policy::sandbox_flags` 與 `sandbox_flags_of`：取得 header enforce policy 的 `sandbox` 旗標（複用 `sandbox::parse`，無效 token 併入 `errors` 以 Chromium 原文報錯；report-only 與 `<meta>` 維持 `SandboxFlags::NONE`）；`insecure_requests_policy_of`：將 enforce policy（header 與 `<meta>`，不含 report-only）中的 `block-all-mixed-content` 與 `upgrade-insecure-requests` 摺疊為 `mixed_content::InsecureRequestPolicy`。
- `SourceList::allows_url`：scheme 相同或升級（`http` 到 `https`、`ws` 到 `wss`，要和 port 的 80 到 443 一起）、host、port、path（以 `/` 結尾的是前綴，否則完全相等，兩邊都先解碼；轉過址的不看 path）；`*` 收 `http`、`https`、`ws`、`wss` 和 policy 自己的 scheme；`'self'` 照 CSP3 給它的規則（Blink 的 `CSPSourceMatchesAsSelf`）：同 origin，或同 host、同 port（或兩邊都是 scheme 的預設）而且 URL 是 `https`、`wss` 或 policy 自己是 `http`，所以 `https` 的頁面的 `'self'` 也收同 host 的 `wss`。`SourceList::allows_nonce`：元素的 nonce（去掉前後空白、不是空的）是清單裡的一個。
- `violations_of_request`／`violations_of_request_with_pre_upgrade`：一個請求（`RequestDestination`：`Media` 對 `media-src`、`Empty` 對 `connect-src`、`Font` 對 `font-src`、`Image` 對 `img-src`、`Script` 對 `script-src-elem`、`Style` 對 `style-src-elem`、`Worker` 對 `worker-src`；和它帶的 `FetchMetadata`，含外部 script 解析後的 SRI `integrity` hash 清單）對一份文件的每份 policy，不准的各一筆 `Violation`（帶入 `pre_upgrade_url` 時依 W3C Upgrade Insecure Requests §3.4 讓 `Report` policy 評估升級前 URL、`Enforce` policy 評估升級後 URL；script 和 stylesheet 的元素的 nonce 在清單裡就准；`script-src-elem` 的外部 script 若 `integrity` 非空且全部 hash 皆在清單內也准，優先於 `'strict-dynamic'` 與網址比對；script 遇到 `'strict-dynamic'` 時不看 URL，不是 parser 插入的就准，是的就不准，URL 合清單時訊息多一句說明）：管它的 directive、policy 的原文、disposition、轉址之前的 URL、console 的訊息（Chromium 的 `ReportViolationForCheckSource` 的文字，URL 超過 1024 字元時中間省略），以及該 policy 的 `report_to` 與 `effective_report_uris`（同 policy 有 `report-to` 時依 CSP3 §5.5.2 覆蓋 `report-uri`）；`Violation::blocks` 是它擋不擋（enforce 的）。`strip_url_for_report`：事件和報告裡的 URL（`http`、`https`、`ws`、`wss` 以外的只留 scheme，其餘去掉 fragment 和帳號密碼）；`strip_blocked_url_for_report` 再把別的 origin 的 frame 和 object 的砍到只剩 origin（Blink 的 `StripURLForUseInReport`）。`CspViolationReportFields` 統一產生 Reporting API `CSPViolationReportBody`（`to_reporting_api_json`）與傳統 `application/csp-report`（`to_legacy_csp_report_json`）JSON 負載。
- `violations_of_inline`：inline 的內容（`InlineCheck`：`InlineType` 是 `Script` 和 `Navigation`（`javascript:` URL）對 `script-src-elem`、`ScriptAttribute`（事件屬性）對 `script-src-attr`、`Style` 對 `style-src-elem`、`StyleAttribute` 對 `style-src-attr`，元素的 nonce、是不是 parser 插入的、內容的 digest、原文）對每份 policy 的違規：digest 在清單的 hash 裡（三種屬性和 URL 的要清單有 `'unsafe-hashes'`）、nonce 在清單裡（只有 `Script` 和 `Style`）、不是 parser 插入的 script 遇到 `'strict-dynamic'` 就准，`'unsafe-inline'` 只在清單沒有 nonce 和 hash（script 的三種還要沒有 `'strict-dynamic'`）時算。`Violation::blocked` 是 `Blocked::Inline`；`sample` 在有 `'report-sample'` 時是去掉前後空白的前 `MAX_SAMPLE_CHARS` 個字；console 的字照 Chromium 的 `CheckInlineAndReportViolation`，要的 SHA-256 由呼叫的人給（最多算一次；事件屬性和 URL 的訊息不說 hash，不算）。`inline_hash_algorithms` 是要算哪幾種 digest（管它的清單的 hash 用到的）。
- `violations_of_eval`：字串編譯成的 script 或 WebAssembly 的編譯（`EvalKind` 的 `Script`、`Wasm`）對每份 policy 的違規：管 `script-src` 的清單（fallback 到 `default-src`；不看 `-elem`、`-attr`）有 `'unsafe-eval'` 就准，WebAssembly 的 `'wasm-unsafe-eval'` 也准。`Violation::blocked` 是 `Blocked::Eval` 或 `Blocked::WasmEval`，effective directive 是 `script-src`，`sample` 和 inline 的一樣；console 的字照 Chromium 的 `CheckEvalAndReportViolation`、`CheckWasmEvalAndReportViolation`（字串的在結尾那句之前換行，WebAssembly 的不換）。`refuses_eval`：有沒有任何一份（report-only 的也算）不准，engine 照它決定 realm 要不要每次問。
- `violations_of_navigation`／`violations_of_navigation_with_pre_upgrade`：一個導覽（`NavigationCheck`：`Frame` 對 parent 的 `frame-src`、`FormSubmission` 對發起者的 `form-action`）對一份文件的每份 policy 的違規，Browser 在導覽開始和每一跳轉址時用（Chromium 的 `NavigationRequest::CheckCSPDirectives`；帶入 `pre_upgrade_url` 時 `Report` policy 評估升級前 URL、`Enforce` 評估升級後 URL）。被擋的 URL：表單的是轉址前的，frame 的是現在的、和收違規的文件不同源時只留 origin（`SanitizeDataForUseInCspViolation`）；console 的字照 Chromium 的 network service（`Framing`、`Sending form data to`）。`violations_of_form_action` 給不經過 Browser 的 `javascript:` 的 action，用 Blink 的字；`violations_of_base_url` 給文件的 `<base>`（只看 `base-uri`，沒有 fallback；被擋的 URL 是整個 URL，console 的字照 Blink 的 `AllowBaseURI`）；`violations_of_block_all_mixed_content` 則在 Mixed Content 阻擋時對所有含 `block-all-mixed-content` 的 policy 產出 `effective-directive: "block-all-mixed-content"` 違規報告（轉址報轉址前原始 URL、跨源 frame 裁減為 origin，console `message` 留空以避免與 Mixed Content 安全錯誤重複）。
- `<meta>` 的 policy：`SelfSource::of_document` 是文件的 `'self'`（URL 的；`about:`、`blob:`、`data:` 的文件用 origin 的，opaque 的沒有、什麼都不合）；`added_by_meta` 是一份文件多了一個 `<meta>` 之後要加的（放得下就是它給的，放不下就是 `deny_all`，只加一次：`deny_all_once`）。renderer 和 Browser 都用這兩個算，兩邊的清單才會一樣。
- 新增一個 directive：加進 `Directive`（`ALL`、`name`、`fallback`，和它在 report-only、`<meta>` 裡算不算）；抓資源的再加一列 `RequestDestination`（`directive` 和 console 訊息開頭的字 `loading_what`），在送出那種請求的地方呼叫 `dom` 的 `csp_allows_request`、轉址時呼叫 `csp_allows_redirect`；不是抓資源的呼叫 `refuses_url`（URL 的）或讀 `governing` 的 `SourceList`（inline、`eval` 的）。

## `mixed_content`

Mixed Content Level 2 與 Upgrade Insecure Requests 的共用策略底座（對應 Chromium 的 `blink::mojom::InsecureRequestPolicy` 與 `MixedContentChecker`；非測試碼開啟不可信輸入 panic lint），由 `browser`、`net`、`protocol`、`dom`、`dom_api` 與 `renderer` 共用：

- `InsecureRequestPolicy`：1-byte 位元旗標（`LEAVE_INSECURE_REQUESTS_ALONE`、`BLOCK_ALL_MIXED_CONTENT`、`UPGRADE_INSECURE_REQUESTS`），附 `bits`、`from_bits_truncate`、`contains`、`union`／`|` 與 `MaxWireLen`（1 byte）。
- `UpgradeInsecureNavigationHost`、`merge_upgrade_insecure_navigations` 與 `navigations_set_contains_url`：有界 `(host, port)` 項目（host 上限 `MAX_UPGRADE_INSECURE_NAVIGATION_HOST_BYTES = 255`，集合上限 `MAX_UPGRADE_INSECURE_NAVIGATIONS = 256`），將 `http:80` 與 `https:443` 正規化為 `None` 並保留非預設埠，由 `from_url`（確保沙箱 opaque origin iframe 也能紀錄其文件 URL 的 host/port）與 `from_origin` 建立。
- `ResourceKind`：資源分類與 Chromium 風格 console 訊息名詞對照（`is_upgradeable` 涵蓋 `Image` 和 `Audio`，並將 `<picture>`／`<img srcset>` 分為 `ImageSet` 維持 blockable 不自動升級）。
- `prohibits_mixed_security_contexts_for_url`／`prohibits_mixed_security_contexts_for_origin`：比照 Chromium `DoesOriginSchemeRestrictMixedContent`、Firefox 與 Safari，僅加密 scheme（`https:`／`wss:`）的文件或 origin 本身啟用 Mixed Content 限制（純 `http://localhost`／`http://127.0.0.1` 與 `file:` 回傳 `false`，`http://localhost`／loopback 目標則由 `is_blocked_mixed_content` 豁免）。
- `is_ip_address_host`、`upgrade_insecure_url`（`http:` → `https:`、`ws:` → `wss:`，僅消除顯式 `:80` 並保留自訂 port）、`downgrade_https_url_to_http`（重建轉址升級前 `http:` URL 供 `Report-Only` CSP 檢查）、`should_upgrade_insecure_request`（跳過 potentially trustworthy URL）、`should_upgrade_top_level_navigation`、`should_autoupgrade_mixed_content`（依 Mixed Content Level 2 §4.1／§5 升級 `is_upgradeable()` 且非 IP host／非可信目標的 `http:` URL）、`is_blocked_mixed_content`，以及 `blocked_message`、`autoupgraded_message`、`mixed_form_warning_message` console 訊息格式化函式。

## `hsts`

RFC 6797 HTTP Strict Transport Security（HSTS）標頭解析與網域匹配（對應 Chromium 的 `net::ParseHSTSHeader` 與 `TransportSecurityState` 主機正規化；非測試碼開啟不可信輸入 panic lint），由 `net::transport_security` 使用：

- `HstsDirective`、`parse_strict_transport_security` 與 `parse_hsts_header_value`：依 RFC 6797 §8.1 僅處理回應中首個 `Strict-Transport-Security` 標頭，以 RFC 6797 §6.1 引號感知掃描器解析 `;` 分隔指令（名稱不分大小寫；必選唯一純數字 `max-age` 並飽和至 `u64::MAX`；可選唯一無值 `includeSubDomains`；語法合法之未知指令如 `preload` 予以忽略；重複指令、缺 `max-age` 或語法錯誤一律回傳 `None`）。
- `canonicalize_hsts_host` 與 `hsts_host_ancestors`：拒絕原始 IPv4／IPv6 位址（複用 `mixed_content::is_ip_address_host`）、空 host 與空 label，移除單一尾端 `.` 並轉為 ASCII 小寫；依序迭代精確主機與各層父網域供 `includeSubDomains` 查表使用。

## `image_mime`

全專案單一來源的支援圖片 MIME 與副檔名對照表（對應 Chromium 的 `net::IsSupportedImageMimeType`、`blink::MIMETypeRegistry::IsSupportedImageResourceMIMEType` 與 `net::GetMimeTypeFromFile`），由 `net`、`computed_style`（CSS `image-set(type())`）與 `dom_api`（`<picture><source type>`）共用：

- `SUPPORTED_RASTER_IMAGE_MIMES`、`is_supported_raster_image_mime`：ASCII 不分大小寫比對 machopo 可解碼之點陣圖片 MIME 與標準別名（PNG／APNG／`image/x-png`、JPEG／`image/jpg`／`image/pjpeg`、GIF、WebP、AVIF、BMP／`image/x-ms-bmp`、ICO／`image/x-icon`／`image/vnd.microsoft.icon`）。
- `is_supported_image_resource_mime`：上述點陣圖片加上 `image/svg+xml`。
- `image_mime_for_extension`：副檔名（不含前導點，ASCII 不分大小寫）對應標準圖片 MIME。

## `mime`

全專案單一來源的 Fetch / MIME Sniffing 標頭解析器（對應 Chromium 的 `//net/http/http_util.cc` 與 `//services/network/public/cpp/header_util.cc`；非測試碼開啟不可信輸入 panic lint），由 `net`、`dom_api` 與 `renderer` 共用：

- `split_header_values`、`get_decode_and_split`：實作 Fetch §2.2.2「get, decode, and split」（以 `", "` 合併同名標頭、引號感知逗號切分、僅移除 HTTP tab/space `0x09`/`0x20`）。
- `is_nosniff`：實作 Fetch §4.9「determine nosniff」，檢查首個切分值是否為 `"nosniff"`（不區分大小寫，拒絕引號、參數與 `\x0B`/`\x0C`/Unicode 空白）。
- `ParsedMimeType`、`parse_mime_type`、`extract_mime_type`、`extract_mime_type_from_headers`：實作 MIME Sniffing §4.4 / §4.6 與 Fetch §2.2.5「extract a MIME type」（驗證 HTTP token 與 quoted-string token、正確處理引號內 `;` 與 `\` 轉義、略過 `*/*`、最後一個有效值勝出並跨相同本質型別保留 `charset`）。
- `is_javascript_mime_type`：實作 MIME Sniffing §4.3 全部 16 種 JavaScript MIME essence 不分大小寫比對（`dom_api::script` 直接 re-export，`net::orb` 與 `renderer` 共用）。
- `is_json_mime_type`：實作 MIME Sniffing §4.3 JSON MIME essence 判定（`application/json`、`text/json` 或合法 HTTP token `type/subtype` 且 `subtype` 以 `+json` 結尾，ASCII 不分大小寫），供 JSON module script 驗證使用。
- `is_xml_mime_type`：實作 MIME Sniffing §4.3 XML MIME essence 判定（`text/xml`、`application/xml` 或合法 HTTP token `type/subtype` 且 `subtype` 以 `+xml` 結尾，ASCII 不分大小寫），供 XML 文件導覽與 `Content-Type` 判斷使用。

## `reporting`

W3C Reporting API v1 `Reporting-Endpoints` 標頭解析與報告 URL 去敏（對應 Chromium 的 `//net/reporting/reporting_header_parser.cc` 與 `//services/network/public/cpp/reporting_api_endpoint_reporter.cc`；非測試碼開啟不可信輸入 panic lint），由 `browser`、`net` 與 `protocol` 共用：

- `parse_reporting_endpoints`：以 `structured_headers::parse_dictionary` 解析 HTTP(S) potentially trustworthy origin 回應的 `Reporting-Endpoints` 字典（重複名稱依 RFC 8941 後者覆寫前者），支援絕對網址與單斜線 path-absolute URL（拒絕 `//`、`/\` 與其他相對路徑），並套用每源端點數量、名稱與網址長度上限。
- `strip_url_for_reporting` 與 `sanitize_coep_blocked_url`／`sanitize_coep_blocked_url_str`：前者依 W3C Reporting API §3.2 去除 HTTP(S) 網址的 fragment、username 與 password 且非 HTTP(S) 網址僅保留 scheme；後者對應 Chromium `CrossOriginEmbedderPolicyReporter::SanitizeURLForReport`，去除 credentials 與 fragment 並保留 `about:blank`、`data:` 與 `blob:` 等本地 scheme。
- `ReportDisposition`、`CoepReportType`／`CoepReportFields` 與 `CoopReportType`／`CoopNavigationReportFields`：統一產生 COEP（`corp`／`navigation`／`worker initialization`）與 COOP（`navigation-from-response`／`navigation-to-response`）的 `application/reports+json` body 序列化。
- `push_json_string`：純 safe、無 panic 的 RFC 8259 JSON 字串跳脫寫入器，供 `site::csp`、`site::reporting` 與 `net::reporting` 共用。
- 上限常數（`MAX_REPORTING_ENDPOINTS`、`MAX_ENDPOINT_NAME_BYTES`、`MAX_ENDPOINT_URL_BYTES`、`MAX_REPORT_TYPE_BYTES`、`MAX_REPORT_URL_BYTES`、`MAX_REPORT_BODY_JSON_BYTES`）供 `protocol::reporting` 的 wire bound 共用單一來源。

## `server_timing`

`Server-Timing` 標頭的解析（對應 Chromium 的 `ParseServerTimingHeader`），由 `renderer` 在做 `performance` 的 entry 時用：`parse` 給每個 `Metric`（名稱、`dur`、`desc`）。照 Chrome 比標頭的文法寬：值後面多出來的字跳過，碰到沒有名稱的就停在那裡，前面的留著。

## 測試

`cargo test -p site`：registrable domain（萬用字元和例外、punycode、private 的後綴、不認得的頂層網域、不是名稱的），網站（同一個 registrable domain 的 host、scheme、port、沒有 registrable domain 的 host、opaque 的 origin），storage key（最上層的、同一個網站的、別的網站的、中間隔著別的網站的、opaque 的），`sandbox` 的旗標解析、15 個 token、無效 token 錯誤與聯集，RFC 8941 Structured Headers 解析，Permissions Policy 標頭／`allow` 屬性解析、wildcard 邊界、§7 繼承矩陣與 `ch-ua*`／`ch-ua-high-entropy-values` 預設 allowlist，`user_agent` 的 V8 里程碑一致、GREASE 品牌表、11 個 Client Hints 序列化、`Accept-CH` 解析與 `Accept-Language` 格式化，`image_mime` 的 MIME 比對與副檔名查表，`hsts` 的 RFC 6797 標頭解析（大小寫、引號跳脫、分號、未知指令、重複／非法指令拒絕、僅取首個標頭、飽和溢位）、主機正規化（拒絕 IP 與空 label）與祖先網域迭代，`mime` 的 `is_nosniff`、`is_json_mime_type`、`is_xml_mime_type`、`parse_mime_type` 與 `extract_mime_type` 邊界案例，`reporting` 的 `Reporting-Endpoints` 解析、重複覆寫、trustworthy 檢查、URL 去敏（含 COEP `blockedURL` 本地 scheme 保留）、COEP／COOP 報告 JSON 序列化與上限測試，`sri` 的演算法解析、base64url／省略 padding、`?options`、`1 mod 4` 保留、最強演算法選取、opaque 阻擋與 console 錯誤訊息測試，`mixed_content` 的 `InsecureRequestPolicy`、`UpgradeInsecureNavigationHost` 正規化與上限、僅加密 scheme 限制、`ResourceKind`（含 `ImageSet`）、URL 升級與降級還原、`should_upgrade_*`／`should_autoupgrade_mixed_content`／`is_blocked_mixed_content` 與 console 訊息，以及 `csp` 的解析（policy、directive、來源、nonce、hash、關鍵字和每一條訊息）、fallback 的鏈和 URL 的比對（Chromium 的 `csp_source_unittest.cc` 的 scheme、host、port、path、轉址的案例），每種請求、導覽與 `block-all-mixed-content` 的違規（被擋的 URL、console 的字、報告的 URL，含 `script-src-elem` 外部 script SRI hash 放行與轉址保留及 `Report-Only` 升級前 URL），inline 的內容和字串編譯成的 script、WebAssembly 的違規（管它的清單、console 的字、`sample`）。

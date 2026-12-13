# RFC 0210：Permissions Policy 與 RFC 8941 Structured Headers 底座

- 開始日期：2026-12-13
- 狀態：👍 已接受：2026-12-13
- 細節：無

## 摘要

以純 safe Rust、零新外部 crate、零新增 `legacy_unbounded` 實作 W3C Permissions Policy 核心底座，同時在 `crates/site` 建立可重複使用的 RFC 8941 Structured Field Values 解析器（供本 RFC 的 `Permissions-Policy` 與後續 Client Hints 共用）。核心模型採 Chromium 的四欄 `Allowlist`（含標頭子網域萬用字元 `OriginWithPossibleWildcards` 與 `matches_opaque_src`），由父 renderer 解析 `<iframe allow>` 成有界 `WireContainerPolicy` 併入既有 `DidCreateChildFrame`／`DidChangeFramePolicy`，由 Browser 在 `FrameTree` 權威計算並於 `CommitNavigation` 下發只含繼承布林位元遮罩與該文件自身標頭政策的有界 `WirePermissionsPolicy`（嚴守 [RFC 0203](../0203-process-boundary-roadmap/README.md) 規則 1、4、8、9）。首批接入 machopo 已實作的 4 項功能——`geolocation`、`screen-wake-lock`、`cross-origin-isolated` 與 `sync-xhr`——並僅對 JS 暴露 `HTMLIFrameElement.allow`、`document.permissionsPolicy` 與 `iframe.permissionsPolicy`（不擴充 `dom_wasm` WIT）。

## 動機

現況（2026-12-13，`main`）：

- machopo 尚未實作 Permissions Policy，也尚未實作 `<iframe allow>` 屬性；`docs/limitations.md` 中已有 4 處直接受限：
  - `geolocation`：在缺少 `allow="geolocation"` 的跨 origin `<iframe>` 裡，Chrome 以 Permissions Policy 訊息拒絕，machopo 仍照一般使用者拒絕回答。
  - `screen-wake-lock`：在缺少 `allow="screen-wake-lock"` 的跨 origin `<iframe>` 裡，Chrome 以 `NotAllowedError` 拒絕，machopo 照樣核發。
  - `cross-origin-isolated`：`crates/browser/src/web_contents.rs` 目前寫死預設 allowlist `self`（要求所有祖先與自身同源），無法處理 `Permissions-Policy: cross-origin-isolated=()` 或跨 origin `<iframe allow="cross-origin-isolated">`。
  - `sync-xhr`：已實作的同步 `XMLHttpRequest` 尚不受 `Permissions-Policy: sync-xhr=()` 控管，WPT `xhr/` 中 2 支 `sync-xhr` 政策測試無法收斂。
- 後續的 User-Agent Client Hints（`Permissions-Policy: ch-ua-*=*` 跨源委派）、Async Clipboard API（`clipboard-read`／`clipboard-write`）、WebAuthn（`publickey-credentials-*`）、Fullscreen 與 Storage Access 全都依賴 Permissions Policy 作為整棵 frame 樹（含跨站 OOPIF）的權限委派底座；先建好標準底座與 RFC 8941 解析器，之後新增功能只需擴充 `PermissionsPolicyFeature` enum 即可無痛接線，避免為 Client Hints 寫一次性過渡解析器。

**目標**

1. 在 `crates/site` 實作無 panic、純 safe Rust 的 RFC 8941 Structured Field Values 子集解析器（Dictionary、List、Inner List、Token、String、Boolean、Parameters）與 Permissions Policy 核心引擎（`PermissionsPolicyFeature`、`OriginWithPossibleWildcards`、`Allowlist`、`ParsedPermissionsPolicyDeclaration`、`PermissionsPolicy`、HTTP `Permissions-Policy` 標頭解析、`<iframe allow>` 容器政策解析與 W3C §7 繼承／查詢演算法）。
2. 在 `crates/protocol` 新增全有界的 `permissions_policy` 線材模組（`#[derive(MaxWireLen)]`，零新增 `legacy_unbounded`），將有界 `WireContainerPolicy` 併入既有的 `DidCreateChildFrame` 與 `DidChangeFramePolicy`（一般無 `allow` 頁面零額外 IPC 訊息），並在 `CommitNavigation` 下發 `WirePermissionsPolicy`（僅含繼承位元遮罩與該文件自身的標頭政策，零跨源 allowlist 外洩）。
3. 由 Browser 的 `FrameTree` 權威持有每個 frame 的 `pending_container_policy` 與已 commit 的 `PermissionsPolicy`，並對 `about:blank`（含初始空文件）、`about:srcdoc`、`data:`、`blob:`、`sandbox`（含 `matches_opaque_src`）、popup（不繼承 opener）與 error page 落實標準繼承規則。
4. 首批接入 4 項既有功能：`geolocation`、`screen-wake-lock`、`cross-origin-isolated` 與 `sync-xhr`（僅註冊真正實作的 4 項 feature，不假報未實作功能）。
5. 僅對 JS 暴露 `HTMLIFrameElement.allow`（含 `[CEReactions]` 屬性反射）與 `PermissionsPolicy` 介面（`document.permissionsPolicy`、`iframe.permissionsPolicy`，含 `allowsFeature()`、`features()`、`allowedFeatures()`、`getAllowlistForFeature()`），不擴充 `dom_wasm` WIT。

**不在範圍內**

- 已棄用的舊版 `Feature-Policy` HTTP 標頭與 `document.featurePolicy`／`iframe.featurePolicy` 舊別名。
- `Permissions-Policy-Report-Only` 標頭與違規回報（依賴尚未實作的 Reporting API）。
- `<iframe allowfullscreen>`／`<iframe allowpaymentrequest>` 等尚未實作功能之特化布林屬性，以及未實作功能之 feature token（未知 feature 依規範靜默忽略）。
- Client Hints（`ch-ua-*` 與 `Accept-CH`）接線：留待下一份獨立 RFC 直接掛入本 RFC 的 `PermissionsPolicyFeature` 與 `site::structured_headers`。
- `dom_wasm` WIT 擴充與 worker 端 `PermissionsPolicy` 暴露（W3C 規範中 `PermissionsPolicy` 僅掛在 `Document` 與 `HTMLIFrameElement`）。

**要解決的 `docs/limitations.md` 裡的限制**

- 「Bindings 和 DOM API」`navigator` 條目中 `geolocation` 與 `wakeLock` 關於缺少 Permissions Policy 的兩段敘述，以及獨立條目「沒有 permissions policy（跨 origin 的 iframe 的 `allow`）」改寫為僅保留「權限提示仍為模擬、無使用者授權對話框」。
- 「iframe」條目：`loading`、`allow` 都還沒有 → 移除 `allow`（僅保留 `loading` 尚未實作）。
- 「連結導航和 hit testing」`Cross-Origin-Embedder-Policy` 條目：移除「`cross-origin-isolated` 照預設 allowlist（`self`）、iframe 的 `allow` 和 `Permissions-Policy` header 不看：沒有 Permissions Policy」（改為完整依 Permissions Policy 判斷，保留 `data:` iframe 行為核對結果）。

## 設計概要

對網頁作者而言：

- 伺服器可送出 `Permissions-Policy` HTTP 回應標頭限制或委派功能，例如 `Permissions-Policy: geolocation=(self "https://*.example.com"), sync-xhr=(), screen-wake-lock=*`。
- 父頁面可透過 `<iframe allow="geolocation; screen-wake-lock *; cross-origin-isolated">` 在自身已獲允許的前提下將功能委派給同源或跨站（OOPIF）子 frame（含 `<iframe sandbox allow="geolocation">` 與 `data:` URL）；`allow` 屬性變動於該 `<iframe>` 下一次導覽生效。
- JS 可同步讀取 `document.permissionsPolicy` 與 `iframe.permissionsPolicy` 的 `allowsFeature(feature, origin?)`、`features()`、`allowedFeatures()` 與 `getAllowlistForFeature(feature)`；四個首批受控功能在被政策禁止時分別依規範拒絕（`geolocation` 回報權限政策拒絕訊息、`screen-wake-lock` reject `NotAllowedError`、`cross-origin-isolated` 降為 `false`、`sync-xhr` 在 `send()` 拋出 `NetworkError`）。

對改 machopo 的人而言：

- `site::structured_headers` 提供無 panic 的 RFC 8941 基礎解析器，後續 `Accept-CH`、`Sec-CH-UA*` 等標頭直接複用。
- `site::permissions_policy` 集中定義 `PermissionsPolicyFeature`、解析器與 §7 繼承查詢演算法；日後新增受控功能只需在 `PermissionsPolicyFeature` 新增變體並設定其預設 allowlist（`All` 或 `SelfOnly`），整棵跨行程 frame 樹繼承與 JS 反射自動生效。
- Browser 的 `FrameTree` 是全站唯一的 `PermissionsPolicy` 權威來源，任何 Browser／`net` 端元件（例如下一份 Client Hints）皆可直接查 `FrameTree::permissions_policy(frame)`，不需向 renderer 查詢或信任 renderer 宣稱。

## 詳細設計

### 1. RFC 8941 Structured Headers 與 Permissions Policy 核心（`crates/site`）

在 `crates/site/src/` 新增 `structured_headers.rs` 與 `permissions_policy.rs`（兩支模組對非測試碼皆開啟 `unwrap_used`、`expect_used`、`indexing_slicing`、`panic`、`unreachable` lint，與 `BROWSER_SIDE` 不可信輸入標準一致）：

- **RFC 8941 Structured Field Values 子集（`site::structured_headers`）**：
  - 支援解析 Dictionary（`parse_dictionary`）與 List（`parse_list`，預留供後續 `Accept-CH` 使用），成員型別支援 Inner List、Token、String（含 `\\` 與 `\"` 跳脫及合法 ASCII 可印字元驗證）、Boolean（`?0`/`?1`）與 Integer，並略過／保留 Parameters（`;key=val`）。
  - 嚴格遵守 RFC 8941 語法：重複 dictionary key 後者覆蓋前者；遇非法字元或截斷字串立即回 `None`（不 panic）；多個同名 HTTP 標頭先以 `", "` 合併再解析（符合 RFC 9110 §5.3 與 RFC 8941）。
- **`PermissionsPolicyFeature`（`#[repr(u8)]`）**：
  - 首批 4 個變體：`Geolocation`（`"geolocation"`, `DefaultAllowlist::SelfOnly`）、`ScreenWakeLock`（`"screen-wake-lock"`, `DefaultAllowlist::SelfOnly`）、`CrossOriginIsolated`（`"cross-origin-isolated"`, `DefaultAllowlist::SelfOnly`）、`SyncXhr`（`"sync-xhr"`, `DefaultAllowlist::All`）。
  - 提供 `ALL` 常數切片、`name()`、`from_name()`、`default_allowlist()`、`bit()`（供 `u64` 位元遮罩使用，目前僅用 4 bits，可擴充至 64 個 feature 而線材維持 8 bytes 固定大小）。
- **`OriginWithPossibleWildcards` 與 `Allowlist`**：
  - `OriginWithPossibleWildcards`：表示單一 tuple origin 或標頭子網域萬用字元（例如 `"https://*.example.com:8443"`），記錄 `scheme`、`host`、`port` 與 `has_subdomain_wildcard: bool`。
    - 依 W3C Permissions Policy / Chromium `OriginWithPossibleWildcards::Parse`：只允許 HTTP 標頭（`allow_wildcard = true`）出現 `scheme://*.registrable-or-subdomain[:port]`，拒絕無主機、`*` 單獨作主機、IP 位址加 wildcard、多餘路徑／query／fragment、非標準 scheme 或畸形 port；`<iframe allow>`（`allow_wildcard = false`）一律拒絕含 wildcard 的 origin。
    - `matches(&url::Origin)`：無 wildcard 時比對 tuple origin 相等；有 wildcard 時比對 `scheme`、`port` 相等且目標 host 為 `*.<host>` 的嚴格子網域（不匹配裸 `<host>` 本身，與 Chromium 及 WPT `permissions-policy-header-policy-allowed-for-wildcard.https.sub.html` 一致）。
    - `serialize()`：無 wildcard 序列化為標準 origin（`https://example.com`），有 wildcard 序列化為 `https://*.example.com`（若為預設 port 省略 port）。
  - `Allowlist`（四欄，對齊 Chromium `ParsedPermissionsPolicyDeclaration`）：
    - `matches_all: bool`（`*`）
    - `matches_opaque_src: bool`（僅 container policy：`<iframe allow="feature">` 省略 origin 清單且目標為 opaque origin 時置位）
    - `self_if_matches: Option<url::Origin>`（`self`／`'self'` 綁定所屬文件的 origin；opaque origin 寫 `self` 時以唯一 opaque origin 比對，只匹配自己、不匹配其他 opaque origin）
    - `allowed_origins: Vec<OriginWithPossibleWildcards>`（依序去重）
- **兩套解析器**：
  - **HTTP `Permissions-Policy` 標頭解析（`parse_header`）**：呼叫 `structured_headers::parse_dictionary`，對每個已註冊 feature token 處理其值：
    - Token `*` → `matches_all = true`
    - Token `self` → `self_if_matches = Some(document_origin.clone())`
    - Inner List `(...)` → 逐項解析：遇 `*` 整條轉為 `matches_all = true`（若同一 inner list 含無效項目則忽略該無效項目，不影響合法項目）；遇 `self` 設 `self_if_matches`；遇 String 呼叫 `OriginWithPossibleWildcards::parse(s, /*allow_wildcard=*/true)`；空 list `()` 產生空 allowlist（全部禁用）。
    - 不認得的 feature 名稱、或值既非 `*`/`self` Token 亦非 Inner List 時，依規範略過該條目。
  - **`<iframe allow="...">` 容器政策解析（`parse_allow_attribute`）**：依 W3C §6.4 照分號 `;` 切項，每項依 ASCII 空白切分為 `feature_name` 與可選的 `allowlist_tokens`（大小寫不敏感比對 feature 與 `'self'`/`'src'`/`'none'`）：
    - 省略 `allowlist_tokens`（例如 `allow="geolocation"`）：等同 `'src'`——若 `container_origin` 為 tuple origin 則加入 `container_origin`，若為 opaque（`data:` 或無 `allow-same-origin` 之 `sandbox`）則設 `matches_opaque_src = true`。
    - 顯式列出 tokens：遇 `*` 設 `matches_all = true`；遇 `'none'` 僅在清單中無其他合法來源時視同空 allowlist；遇 `'self'` 加入父文件 `parent_origin`（若為 tuple origin）；遇 `'src'` 同省略規則；其餘字串以 `OriginWithPossibleWildcards::parse(s, /*allow_wildcard=*/false)` 解析（拒絕 wildcard）。
    - 同一 feature 在 `allow` 中重複出現時，依規範**保留第一次出現**（先到勝出，與 HTTP 標頭後覆蓋前不同）。
- **W3C §7 繼承與查詢演算法（`PermissionsPolicy`）**：
  - `PermissionsPolicy { origin: url::Origin, inherited_bits: u64, header_policy: Vec<ParsedDeclaration> }`。
  - `create_from_parent(parent: Option<&PermissionsPolicy>, container_policy: &[ParsedDeclaration], header_policy: Vec<ParsedDeclaration>, origin: url::Origin) -> PermissionsPolicy`：
    - 對每個 `feature` 計算 `inherited_for_feature`：
      - 無 `parent`（頂層文件／popup）→ `true`。
      - 有 `parent`：先檢查 `parent.is_feature_enabled_for_origin(feature, &parent.origin)` 為假時直接 `false`（父本身被禁，子絕不可擴權）。
      - 再看 `container_policy` 中有無該 `feature`：
        - 有宣告 `decl`：若 `!decl.matches(&origin)` 則 `false`；否則若 `origin` 為 opaque（因 `matches_opaque_src` 或 `*` 通過），看父端是否對該 feature 允許 `*` 或父自身允許（符合 Chromium `CreateFromParentPolicy`：若 `decl.matches_opaque_src` 成立且父本身啟用該 feature，則允許；若 `origin` 為 tuple origin 則看 `parent.is_feature_enabled_for_origin(feature, &origin)`）。
        - 無宣告：若 `origin == parent.origin`（同源）看 `parent.is_feature_enabled_for_origin(feature, &origin)`；若跨源（含 opaque），僅在 `feature.default_allowlist() == DefaultAllowlist::All` 且 `parent.is_feature_enabled_for_origin(feature, &origin)` 時為 `true`（`SelfOnly` 跨源預設 `false`）。
  - `is_feature_enabled(feature) -> bool`：等同 `is_feature_enabled_for_origin(feature, &self.origin)`。
  - `is_feature_enabled_for_origin(feature, target_origin) -> bool`：
    - 若 `inherited_bits` 對應位元為 `0` → `false`。
    - 若 `header_policy` 中有該 `feature` 的宣告 `decl` → `decl.matches(target_origin)`。
    - 否則看 `feature.default_allowlist()`：`All` → `true`；`SelfOnly` → `target_origin == &self.origin`。
  - `allowed_origins_for_feature(feature) -> AllowlistResult`（供 `getAllowlistForFeature()`）：若 `inherited_bits` 為 `0` 回空；若標頭宣告了 `matches_all` 或無標頭且預設 `All` 回 `["*"]`；若無標頭且預設 `SelfOnly` 回 `[self.origin]`（opaque 時回空）；若有標頭宣告則回傳 `self_if_matches`（非 opaque）聯集 `allowed_origins` 的序列化清單。
  - **Container 端查詢（`iframe.permissionsPolicy`）**：`PermissionsPolicy::for_iframe(parent_policy, container_policy, container_origin)` 用空 `header_policy` 套用上述同一公式，同步計算該 `<iframe>` 的容器政策而不依賴子文件是否已載入，與 WPT `permissions-policy-frame-policy-*.https.sub.html` 完全對齊。

### 2. 有界 IPC 線材與規則 1 / 4 / 8 / 9 防線（`crates/protocol`、`crates/browser`）

- **新增 `crates/protocol/src/` 的 `permissions_policy.rs`**（全型別 `#[derive(MaxWireLen)]`，零新增 `legacy_unbounded`）：
  - 常數上限：
    - `MAX_POLICY_DECLARATIONS: usize = 32`（足敷目前 4 個與未來數十個 feature）
    - `MAX_ALLOWLIST_ORIGINS: usize = 64`（單一 feature allowlist 上限；超限時送端截斷或於解析期截斷，守規矩 renderer 永不觸發 `BadMessage`）
    - `MAX_ORIGIN_PATTERN_BYTES: usize = 256`（單一 origin 序列化字串上限）
  - `WireOriginPattern { pattern: BoundedString<MAX_ORIGIN_PATTERN_BYTES> }`（或結構化 `scheme`/`host`/`port`/`has_subdomain_wildcard`，送收兩端均以 `OriginWithPossibleWildcards::parse` 驗證，不信任非法字串）
  - `WirePolicyDeclaration { feature: u8, matches_all: bool, matches_opaque_src: bool, include_self: bool, origins: BoundedVec<WireOriginPattern, MAX_ALLOWLIST_ORIGINS> }`
  - `WireContainerPolicy { declarations: BoundedVec<WirePolicyDeclaration, MAX_POLICY_DECLARATIONS> }`
  - `WirePermissionsPolicy { inherited_bits: u64, header_declarations: BoundedVec<WirePolicyDeclaration, MAX_POLICY_DECLARATIONS> }`
    - 嚴格遵守規則 9（[RFC 0206](../0206-cross-origin-data-filtering/README.md)）：`CommitNavigation` 下發給子 renderer 的 `WirePermissionsPolicy` 僅含 `inherited_bits`（布林位元）與該文件自己的 `header_declarations`，絕不包含任何父／祖先 frame 的 allowlist origin。
- **既有 IPC 訊息擴充（零新增訊息種類、零新增通道）**：
  - `RendererHostMsg::DidCreateChildFrame` 新增 `container_policy: WireContainerPolicy`。
  - `RendererHostMsg::DidChangeFramePolicy` 新增 `container_policy: WireContainerPolicy`。
  - `RendererMsg::CommitNavigation`（`CommitParams`）新增 `permissions_policy: WirePermissionsPolicy`。
  - `BadMessageReason` 新增 `InvalidFramePolicy`（收端檢查未知 `feature` 編號、重複 `feature`、非法 `WireOriginPattern`、或 `container_policy` 中夾帶 wildcard origin），並於 `crates/browser/src/bad_message.rs` 的 `sender_guard()` 窮舉表登記送端預檢函式與反面測試。
- **Browser `FrameTree` 與 `WebContents` 整合**：
  - `crates/browser/src/frame_tree.rs` 的每個 `FrameNode` 新增 `pending_container_policy: Vec<ParsedDeclaration>`、`permissions_policy: PermissionsPolicy`，以及 `Committing` 內暫存 `permissions_policy: PermissionsPolicy`（commit 回報後生效）。
  - 初始 `about:blank` 子 frame（`add_child`）與初始 popup（`set_initial_origin`）：子 frame 依 `(parent_policy, initial_container_policy, empty, initial_origin)` 立即計算；popup 以 `parent = None` 計算（不繼承 opener）。
  - 導覽 commit（`WebContents::commit_response` 與本地 scheme `about:blank`／`about:srcdoc`／`data:`／`blob:`／error page）：
    - HTTP(S) 回應呼叫 `site::permissions_policy::parse_header(&head.headers, &origin.origin)`（`is_local_scheme` 或 error page 一律為空 `header_policy`）；
    - 呼叫 `PermissionsPolicy::create_from_parent(parent_policy, node.pending_container_policy, header_policy, origin.origin)` 產生該文件權威 `PermissionsPolicy`；
    - `params.set_cross_origin_isolated(loader_params.isolation.is_some() && policy.is_feature_enabled(CrossOriginIsolated))` 取代原本寫死的祖先同源比對；
    - 同時將 `WirePermissionsPolicy::from_policy(&policy)` 寫入 `CommitParams`。
  - `did_commit` 時更新 `node.permissions_policy`；`javascript:` `RENDERER_COMMIT` 沿用 `node.permissions_policy`（同 `sandbox` 與 `policy_container`）。

### 3. DOM、JS 介面與 4 項首批功能接線（`crates/dom`、`crates/dom_api`、`crates/dom_js`、`crates/renderer`）

- **`crates/dom`**：
  - 在 `crates/dom/build.rs` 確認 `allow` 為固定屬性 atom（`local::ALLOW`）。
  - `DocumentData`（`crates/dom/src/lib.rs`）新增 `permissions_policy: RefCell<site::PermissionsPolicy>`（不放熱路徑，僅在 commit 與查詢權限政策時讀取）與惰性 `permissions_policy_object: Option<Member<PermissionsPolicyObject>>`。
  - 新增小型 GC 物件 `dom::PermissionsPolicyObject`（持有來源參照：`Document(Member<Node>)` 或 `IFrame(Member<Node>)`，零額外 heap 樹拷貝；僅對 JS 暴露，不擴充 `dom_wasm` WIT）。
  - 記錄 `HTMLIFrameElement` 上一次送給 Browser 的 `WireContainerPolicy` 雜湊／快照，確保只在 `allow`、`src`、`srcdoc` 或 `sandbox` 改變且實際解析結果異動時才發送 `DidChangeFramePolicy`。
- **`crates/dom_api` 與 `crates/dom_js`**：
  - `HTMLIFrameElement` 新增 `#[ce_reactions] attribute allow: DomString`（標準字串屬性反射）與 `[SameObject] readonly attribute permissionsPolicy: PermissionsPolicy`（JS-only）。
  - `Document` 新增 `[SameObject] readonly attribute permissionsPolicy: PermissionsPolicy`（JS-only）。
  - `interface PermissionsPolicy`（JS-only，依 W3C WebIDL）：
    - `boolean allowsFeature(DOMString feature, optional DOMString origin)`（若提供 `origin` 且為無效 URL 拋 `TypeError`；未知 `feature` 回 `false`）
    - `sequence<DOMString> features()`（回傳已註冊的 4 個 feature 名稱）
    - `sequence<DOMString> allowedFeatures()`（回傳對該文件／容器目前允許的 feature 名稱）
    - `sequence<DOMString> getAllowlistForFeature(DOMString feature)`（未知 feature 回空陣列）
  - **4 項功能接線**：
    1. **`geolocation`**（`crates/dom_api/src/geolocation.rs`）：保留現有非安全上下文檢查優先；在安全上下文中檢查 `document.permissions_policy.is_feature_enabled(Geolocation)`，若為 `false` 則忽略 `hidden` 與 `timeout: 0`，立即排 task 回 `PERMISSION_DENIED` 與 Chrome 原文 `"Geolocation has been disabled in this document by permissions policy."`。
    2. **`screen-wake-lock`**（`crates/dom_api/src/wake_lock.rs`）：`request()` 在驗證參數與文件狀態後檢查 `is_feature_enabled(ScreenWakeLock)`，為 `false` 時立即 reject `NotAllowedError`（`"Access to Screen Wake Lock features is disallowed by permissions policy"`）。
    3. **`cross-origin-isolated`**（`crates/browser/src/web_contents.rs`）：於 Browser 端 `CommitNavigation` 改由 `policy.is_feature_enabled(CrossOriginIsolated)` 決定，renderer 沿用 `CommitNavigation.cross_origin_isolated`（同時子 frame 初始同步 `about:blank` 亦同步依父端計算）。
    4. **`sync-xhr`**（`crates/dom_api/src/xhr.rs`）：在 `Window` 文件環境中執行 `xhr.send()` 且 `synchronous == true` 時（不影響 worker 與非同步 XHR），檢查 `is_feature_enabled(SyncXhr)`，為 `false` 時拋出 `NetworkError` `DOMException`（`open(..., false)` 照常進入 `OPENED`）。
- **renderer 端（`crates/renderer/src/render_thread/documents.rs`）**：
  - 建立／commit 文件時將 `CommitParams.permissions_policy` 轉回 `site::PermissionsPolicy` 寫入 `DocumentData`；同行程初始 `about:blank` 子 frame 建立時同步由父文件計算初始 `PermissionsPolicy`，並於 `DidCreateChildFrame` 與 `DidChangeFramePolicy` 將預先截斷／驗證後的 `WireContainerPolicy` 送往 Browser。

### 測試

- **單元與屬性測試**：
  - `crates/site`：RFC 8941 解析（合法／畸形／跳脫／重複鍵／多標頭合併）、`OriginWithPossibleWildcards`（合法與畸形 wildcard、`<iframe allow>` 拒收 wildcard）、`parse_header`、`parse_allow_attribute`（重複 feature 先到勝出、`'self'`/`'src'`/`'none'`/`*`）、§7 繼承矩陣（同源、跨源、多層巢狀、`sandbox`、`data:`、`srcdoc`、`blob:`、opaque `matches_opaque_src`）。
  - `crates/protocol`：`WirePermissionsPolicy`／`WireContainerPolicy` `MaxWireLen` 編譯期斷言、往返序列化與上限邊界測試。
  - `crates/browser`：`FrameTree` 跨站 OOPIF 繼承、規則 8 反面測試（假 renderer 送非法 `WireContainerPolicy`／wildcard／超限觸發 `BadMessageReason::InvalidFramePolicy`、被攻破子 renderer 無法擴權）、規則 9 斷言（下發給子 renderer 的 `CommitNavigation` 不含父端 allowlist origin）。
  - `crates/dom_js`：`document.permissionsPolicy` 與 `iframe.permissionsPolicy` 全部 4 個方法、`HTMLIFrameElement.allow` 反射、4 項受控功能的允許／拒絕與錯誤型別。
  - `crates/shell`：跨行程 OOPIF 真網路端對端測試（`Permissions-Policy` HTTP header + 跨站 `<iframe allow>` 委派 `geolocation` / `screen-wake-lock` / `cross-origin-isolated` / `sync-xhr`、重導後驗證、`about:srcdoc` 與 `data:` iframe）。
- **WPT**：
  - 收斂既有 `screen-wake-lock/`（6 支 `wakelock-*-permissions-policy*`）、`xhr/`（2 支 `sync-xhr`）與 `html/cross-origin-embedder-policy/` `.ini`；
  - 納管 `permissions-policy/idlharness.window.js`、`permissions-policy/historical*.html` 與 `geolocation/*permissions-policy*.https.sub.html`。
- **Demo 與情境測試**：在 `resources/demo.html` 加入 `#permissions-policy-demo` 展示區，並於 `tests/scenarios/` 新增 `permissions-policy.txt`（驗證 `document.permissionsPolicy`、同源與 `srcdoc` `<iframe>` `allow` 委派與 `sync-xhr` 阻擋）。
- **Mutation test**：三階段各跑針對性 mutation test（涵蓋解析器、繼承單調不擴權、線材檢查、`BadMessage`、以及 4 項功能的政策檢查）；因新增 `dom::PermissionsPolicyObject` GC 物件，merge 回 `main` 後於 CI 手動觸發 `nightly.yml` 驗證 GC。

### 分階段

1. **第 1 階段：`crates/site` RFC 8941 解析器與 Permissions Policy 核心引擎**
   - 落地 `site::structured_headers`、`site::permissions_policy`（`PermissionsPolicyFeature`、`OriginWithPossibleWildcards`、`Allowlist`、`parse_header`、`parse_allow_attribute`、`PermissionsPolicy` §7 繼承與查詢演算法）、完整單元測試與 mutation test。
2. **第 2 階段：有界 IPC 線材、Browser `FrameTree` 權威繼承與 `cross-origin-isolated` 接線**
   - 落地 `protocol::permissions_policy`（`MaxWireLen`、零 `legacy_unbounded`）、擴充 `DidCreateChildFrame`／`DidChangeFramePolicy`／`CommitNavigation`、`BadMessageReason::InvalidFramePolicy` + `sender_guard()`、Browser `FrameTree` + `WebContents` 計算與 `cross-origin-isolated` 接線、renderer 端儲存與同步、`browser`／`protocol` 測試與 mutation test。
3. **第 3 階段：`HTMLIFrameElement.allow`、JS `PermissionsPolicy` 介面與 `geolocation`／`screen-wake-lock`／`sync-xhr` 接線與收尾**
   - 落地 `dom::PermissionsPolicyObject`、`HTMLIFrameElement.allow`（含動態更新觸發 `DidChangeFramePolicy`）、JS-only `document.permissionsPolicy` 與 `iframe.permissionsPolicy`、接上 `geolocation`／`screen-wake-lock`／`sync-xhr`、`dom_js`／`shell`（含跨行程 OOPIF）測試、WPT 納管與 `.ini` 收斂、`about:demo` 與 `permissions-policy` 情境測試、文件更新與 mutation test。

## 缺點

- 新增一個小型 GC 物件型別 `dom::PermissionsPolicyObject`（僅於腳本存取 `.permissionsPolicy` 時惰性建立，對未存取的頁面零記憶體開銷）。
- `DidCreateChildFrame`、`DidChangeFramePolicy` 與 `CommitNavigation` 線材略微增大（無宣告時各只多 1 個 0 長度 `BoundedVec`／8-byte `u64`）。
- 由於首批僅註冊真正實作的 4 個 feature，WPT `permissions-policy/` 裡以尚未實作的 `fullscreen`／`camera`／`payment`／`bluetooth` 作為受測 feature 的檔案目前無法直接納管，其核心語義改由 `site`／`browser`／`dom_js`／`shell` 單元與跨行程整合測試及已實作 4 項功能的 WPT 覆蓋。
- 尚未支援 `Permissions-Policy-Report-Only`、`<iframe allowfullscreen>` 舊布林屬性與已廢棄的 `Feature-Policy` 舊語法。

## 理由和其他做法

- **為什麼選 `1B`（含 JS `document.permissionsPolicy` 與 `iframe.permissionsPolicy`，不含舊 `Feature-Policy` 與 `Report-Only`）**：
  - 不選 `1A`（不做 JS 介面）：WPT `permissions-policy/idlharness.window.js`、`xhr/sync-xhr-supported-by-permissions-policy.tentative.html` 與 `screen-wake-lock/wakelock-supported-by-permissions-policy.html` 都需要 `document.permissionsPolicy`，且僅增一個惰性薄包裝物件成本很低。
  - 不選 `1C`（連同舊版 `Feature-Policy` 標頭與 `document.featurePolicy`）：`Feature-Policy` 已被標準廢棄，維護兩套完全不同的標頭解析語法負擔高且非未來方向。
- **為什麼選 `2A`（核心放 `crates/site`，線材放 `crates/protocol`）**：
  - 不選 `2B`（放 `crates/protocol`）：`dom` 不依賴 `protocol`，強放會打破分層或把狀態塞進 `dom_api` 側表。
  - 不選 `2C`（新建 workspace crate）：為 ~600 行無外部依賴邏輯多開 crate 不符合既有 `site::ReferrerPolicy` 先例。
- **為什麼選 `3A`（父 renderer 解析 `allow` 併入既有 `FramePolicy` IPC、Browser 權威計算並僅下發 `inherited_bits` + 自身標頭）**：
  - 不選 `3B`（傳原始 `allow` 字串給 Browser 解析）：需處理 `<base>` URL 與 `src`/`srcdoc` 同步時序，且把無界原始字串解析成本移到 Browser UI thread。
  - 不選 `3C`（純 renderer 側複製計算）：違反 [RFC 0203](../0203-process-boundary-roadmap/README.md) 規則 8 與規則 9，且 Browser／`net` 層（後續 Client Hints）無法直接讀取。
- **為什麼選 `4A`（完整四欄 `Allowlist` 含 `matches_opaque_src`）**：
  - 不選 `4B`（opaque 只認 `*`）：`<iframe sandbox allow="geolocation">` 與 `<iframe src="data:..." allow="geolocation">` 常見簡寫會與 W3C 及 Chrome 行為不符。
- **為什麼選 `5A`（只註冊 4 個實際實作 feature，並支援標頭 `OriginWithPossibleWildcards`）**：
  - 不假報未實作功能，避免網站 feature detection 誤判；標頭子網域 wildcard 成本僅 ~50 行且為真實網站常見寫法（不選 `5B`）。

## 先例

- **Chromium**：RFC 8941 在 `//net/http/structured_headers.h`，Permissions Policy 核心（`PermissionsPolicy`、`ParsedPermissionsPolicyDeclaration`、`OriginWithPossibleWildcards`）在 `//services/network/public/cpp/permissions_policy/`；父 Blink `HTMLIFrameElement::UpdateContainerPolicy()` 解析 `allow` 透過 `blink.mojom.FramePolicy` 交給 `RenderFrameHostImpl`；Browser 權威呼叫 `PermissionsPolicy::CreateFromParentPolicy()` 計算，子端只收到 `inherited_policies_` 與自身 `header_policy`。本 RFC 的 `2A`/`3A`/`4A`/`5A` 完整對齊此分層；差異在於 Chromium 穩定版對外暴露的是舊名 `document.featurePolicy`（`permissionsPolicy` 置於 flag 後面）且另有 `Report-Only` 與完整 40+ 個 feature，machopo 只暴露標準名 `permissionsPolicy` 與實際已實作的 4 個 feature。
- **WebKit / Gecko**：皆實作 `<iframe allow>` 與核心政策繼承，尚未暴露 `document.permissionsPolicy` JS 介面；兩者皆只針對實際實作的功能註冊 feature token。

## 已決定的事項

2026-12-13 確認：

1. **`1B`（範圍與 JS 反射）**：實作 Permissions Policy 核心引擎（HTTP `Permissions-Policy` 標頭 + `<iframe allow>` + 跨行程繼承）、接上 4 項既有功能（`geolocation`、`screen-wake-lock`、`cross-origin-isolated`、`sync-xhr`），並僅對 JS 暴露 `document.permissionsPolicy` 與 `iframe.permissionsPolicy`（不擴充 `dom_wasm` WIT）；不實作已棄用的 `Feature-Policy` 舊語法、`document.featurePolicy` 舊別名與 `Permissions-Policy-Report-Only`。
2. **`2A`（模組分層）**：RFC 8941 Structured Headers 子集與 Permissions Policy 核心型別／解析／繼承演算法放在 `crates/site`（對非測試碼開啟不可信輸入 panic lint）；`crates/protocol` 提供全有界 `MaxWireLen` 線材包裝與轉換（零新增 `legacy_unbounded`）。
3. **`3A`（跨行程權威與線材邊界）**：父 renderer 解析 `<iframe allow>` 成有界 `WireContainerPolicy` 併入既有 `DidCreateChildFrame`／`DidChangeFramePolicy`（僅變動時送，無 `allow` 頁面零額外 IPC）；Browser 在 `FrameTree` 權威計算並於 `CommitNavigation` 下發只含 `inherited_bits` 與該文件自身標頭政策的 `WirePermissionsPolicy`（嚴守規則 8 與規則 9）；違規線材判 `BadMessageReason::InvalidFramePolicy` 並登記進 `sender_guard()`。
4. **`4A`（特殊文件與 Opaque Origin）**：採完整四欄 `Allowlist`（`matches_all`、`matches_opaque_src`、`self_if_matches`、`allowed_origins`），完整支援 `about:blank`、`about:srcdoc`、`data:`、`blob:`、`sandbox`（含簡寫 `allow="feature"` 對 opaque target 生效）與 popup（不繼承 opener）。
5. **`5A`（Feature 清單與標頭 Wildcard）**：僅註冊實際實作的 4 項 feature（`geolocation`、`screen-wake-lock`、`cross-origin-isolated`、`sync-xhr`），支援 HTTP 標頭子網域萬用字元 `OriginWithPossibleWildcards`（`<iframe allow>` 依規範拒絕 wildcard）。

## 待決定

無（核心設計已於 2026-12-13 全數確認；各階段實作時若遇細節分歧再行確認）。

## 之後的可能

- **User-Agent Client Hints（`Sec-CH-UA*`、`Accept-CH`、`navigator.userAgentData`）、`Accept-Language` 與 HTTP `204`/`205` 導覽保留原文件**：下一份 RFC 直接複用本 RFC 的 `site::structured_headers` 與 `PermissionsPolicy`（新增 `ch-ua-*` feature 變體），支援 `Permissions-Policy: ch-ua-*=*` 跨源委派。
- **後續功能接線**：Async Clipboard API（`clipboard-read`/`clipboard-write`）、WebAuthn（`publickey-credentials-get`/`create`）、Fullscreen（`fullscreen` 與 `<iframe allowfullscreen>`）、Storage Access（`storage-access`）與 FedCM（`identity-credentials-get`）。
- **Reporting API 與 `Permissions-Policy-Report-Only`**：待 Reporting API 實作後補齊違規回報與 report-only 模式。

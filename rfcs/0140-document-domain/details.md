# RFC 0140 的細節

## 現況

2026-11-30，`main` `1476906b`。

- **跨源的 `Window` 和 `Location`**（`crates/dom_js/src/cross_origin.rs`）：
  - 規範允許的成員（`CrossOriginProperties`）由 interceptor 處理。
  - `CrossOrigin::may_access` 比較兩個 context 的 security token（`strict_equals`）。
  - 這個檢查裝在 `Window` 和 `Location` 的 instance template 上（`templates.rs`）。
  - 依 `bindings::StateAccessCheck` 的說明：global proxy 只在兩邊 token 不同時才問 `may_access`，`Location` 每次都問。
- **token 的值**（`crates/dom_js/src/frames.rs` 的 `set_security_token`、`set_origin_token`）：
  - tuple origin：`ascii_serialization()` 的 internalized 字串。
  - opaque origin：`"opaque N"`，每次一個新的 N。
  - 有父 frame 的 `about:` 網址：拿父 frame 的 token。
  - 每個 realm 設一次，設的地方：commit 時建 realm（`engine.rs` 的 `create_window_realm` 之後）、iframe 的初始 `about:blank`、`inherit_origin`、sandbox 的 `give_opaque_token`。
- **DOM 這一側**：`crates/dom_api/src/frame.rs` 的 `same_origin`。兩邊的 origin 所屬的文件（`origin_document`）是同一份，或兩邊都是 tuple origin 且相等，就算同源。
- **origin 的表示**：用 `url` crate 的 `url::Origin`。DOM 不存 origin，每次從網址算：
  - `dom::Cx::origin_document` 沿著 `origin_source` 往上找，`about:` 和 `javascript:` 網址找到 iframe 所在的文件。
  - sandbox 的文件每次拿到新的 opaque origin。
  - 沒有「domain」。
- **Browser**：
  - `CommittedOrigin` 是從網址算的（`render_process_host.rs`）。
  - `CommitNavigation` 不帶 origin，也不帶 header。
  - 回應的 header 在 `WebContents::commit_response` 讀，現在只讀 `Content-Language` 和 `Content-Encoding`。`frame-ancestors` 和 `X-Frame-Options` 在 `net` 裡，是自己寫的 parser。
  - 沒有 structured header 的 parser。
- **site 和 process**：
  - `site::Site` 是 scheme 加 registrable domain（psl，含 private registries），不看 port。
  - `SiteInfo::of_document` 決定文件的 site；`RenderProcessHost` 的鎖設了就不變。
  - `RenderProcessHosts::instance_for` 照 `BrowsingInstanceId`、site 和 script engine 找 `SiteInstance`。
  - 子 frame（跨網站的也一樣）在父 frame 的 renderer 裡 commit。
  - 沒有 agent 和 agent cluster 的型別。
- **renderer**：
  - 一個 process 一個 V8 isolate，一個 browsing context 一個 realm。
  - 跨源和跨網站的 iframe 共用 isolate，只靠 token 隔開。
  - dedicated worker 有自己的 isolate。
- **sandbox**：`protocol::sandbox::SandboxFlags::DOCUMENT_DOMAIN` 有解析，但沒有地方讀。
- **WPT**：`tests/wpt/include.txt` 沒有 `html/browsers/origin/`。已經納管、和 `document.domain` 有關的預期：
  - `history/the-location-interface/`：
    - `location-prototype-setting-cross-origin-domain.sub.html`：3 個 FAIL。
    - `location-prototype-setting-same-origin-domain.sub.html`：`ERROR`，註解寫「需要 `document.domain`」。
    - `location-prototype-setting-goes-cross-origin-domain.sub.html`：9 個 FAIL。
    - `allow_prototype_cycle_through_location.sub.html`：3 個 FAIL。
  - `navigating-across-documents/` 的 `javascript-url-security-check-{failure,same-origin-domain,multi-globals}.sub.html`。
  - `windows/nested-browsing-contexts/frameElement-siblings.sub.html`（「same origin domain」那個失敗）。
  - `sandboxing/sandbox-inherited-from-initiator-{response,frame}.html`。
  - `FileAPI/url/multi-global-origin-serialization.sub.html`。
  - `webstorage/document-domain.html` 現在通過：沒有 setter，設定只是多一個屬性。有了 setter，結果可能會變。

## Chromium

2026-11-30 讀的 main（`chromium.googlesource.com`），引文照原文。

### Blink 的 `Document::setDomain`

`third_party/blink/renderer/core/dom/document.cc`，依序：

1. `UseCounter::Count(*this, WebFeature::kDocumentSetDomain)`。
2. 沒有 `dom_window_`：`ThrowSecurityError("A browsing context is required to set a domain.")`。
3. `IsSandboxed(WebSandboxFlags::kDocumentDomain)`：`"Assignment is forbidden for sandboxed iframes."`（fenced frame 是另一句）。
4. `SchemeRegistry::IsDomainRelaxationForbiddenForURLScheme(protocol)`：`"Assignment is forbidden for the '<scheme>' scheme."`。
5. `SecurityOrigin::CanonicalizeHost` 失敗：`"'<raw>' could not be parsed properly."`。
6. 空的：`"'' is an empty domain."`。
7. 拿新的 domain 做一份 `OriginAccessEntry(..., kAllowSubdomains)`，和現在的 origin 比：
   - `kDoesNotMatchOrigin`：`"'<new>' is not a suffix of '<domain>'."`。
   - `kMatchesOriginButIsPublicSuffix`：`"'<new>' is a top-level domain."`。
8. `GetAgent()->IsCrossOriginIsolated()`：寫 console `"document.domain mutation is ignored because the surrounding agent cluster is cross-origin isolated."`，return。
9. `GetAgentClusterKey().IsOriginKeyed()`：寫 console `"document.domain mutation is ignored because the surrounding agent cluster is origin-keyed."`，return。
10. `GetMutableSecurityOrigin()->SetDomainFromDOM(new_domain)`。
11. 通知 frame 們「和 main frame、父 frame 是不是跨源」變了（`CrossOriginToNearestMainFrameChanged`、`CrossOriginToParentFrameChanged`，scheduler 的 `SetCrossOriginToNearestMainFrame`）。
12. `GetScriptController().UpdateSecurityOrigin(...)`。

檢查在前、是否 origin-keyed 在後，所以在照 origin 的 agent cluster 裡設不合法的值照樣丟例外，和規範一樣。

### security token

`third_party/blink/renderer/bindings/core/v8/local_window_proxy.cc` 的 `LocalWindowProxy::SetSecurityToken`：

> If two contexts have the same token, then the SecurityOrigins can access each other. Otherwise, v8 will fall back to a full CanAccess() check.

> If document.domain is set, a full CanAccess() check is required as two Documents are only same-origin if document.domain is set to the same value. Checking this can currently only be done in Blink, so require a full CanAccess() check.

```cpp
bool use_default_security_token =
    world_->IsMainWorld() &&
    (GetFrame()->GetDocument()->IsInitialEmptyDocument() ||
     origin->DomainWasSetInDOM());
if (origin && !use_default_security_token)
  token = origin->ToTokenForFastCheck();
...
if (token.IsNull()) {
  context->UseDefaultSecurityToken();
  return;
}
```

`third_party/blink/renderer/platform/weborigin/security_origin.cc`：

- `ToTokenForFastCheck()`：origin 的字串加上 agent cluster 的 id（「to prevent access from two contexts that have the same origin but are in different agent clusters」）；opaque 的是 null（用 default token）。
- `CanAccess()`：先看 `IsSameOriginDomainWith`，再要求兩邊的 `agent_cluster_id_` 相同。
- `IsSameOriginDomainWith()`：同一個物件時直接通過；opaque 的比 nonce；其他照規範。

### `originAgentCluster`

`third_party/blink/renderer/core/frame/local_dom_window.cc`：

```cpp
bool LocalDOMWindow::originAgentCluster() const {
  return GetAgent()->GetAgentClusterKey().IsOriginKeyed();
}
```

### Browser 的決定

`content/browser/renderer_host/navigation_request.cc`：

- `IsOriginAgentClusterOptInRequested()`：只看最後的回應（「We explicitly do not honor Origin-Agent-Cluster headers in redirects」），值是 `kTrue`。
- `IsOriginAgentClusterOptOutRequested()`：OAC 預設開的時候才有作用，值是 `kFalse`。
- `IsIsolationImplied()`：預設開，且沒有回應或 header 是 `kAbsent`。
- `AddOriginAgentClusterStateIfNecessary()`：只記 header 要求的狀態（「We never register isolation state for default states」），交給 `ChildProcessSecurityPolicyImpl::AddOriginAgentClusterStateForBrowsingInstance`。這個 origin 在這個 `BrowsingInstance` 已經有狀態時，這次的呼叫什麼都不做。
- 預設照 origin、沒有記的 origin，靠下面三處補記，結果和全部記一樣：
  - 一個 origin 在整個 profile 第一次送 header 時（`ChildProcessSecurityPolicyImpl::RecordOriginAgentClusterRequestIfNew` 回 true），`NavigationRequest::MaybeRegisterExistingOriginAsHavingDefaultIsolation` 做「a global walk of session history to find any existing instances of |origin|」，`NavigationControllerImpl::RegisterExistingOriginAsHavingDefaultIsolation` 走過每一筆 entry（`GetEntryCount()`）。
  - `navigation_entry_impl.cc` 拿掉 session history 的一筆 frame entry 時記下它的 origin：「If we remove a frame_entry, its origin won't be available to any future global walk if the same origin later wants to opt-in. So we add it to the non-opt-in list here to be spec compliant」。script 建的 iframe 拿掉時，它的 frame entry 跟著拿掉（`FrameTreeNode::MaybeRemoveFromLastCommittedEntry`）。
  - `RecordDefaultOriginAgentClusterOriginIfNew`：「Commits of origins that have ever sent the OriginAgentCluster header in this BrowserContext are tracked in every BrowsingInstance in this BrowserContext, to avoid having to do multiple global walks」。
- `DetermineOriginAgentClusterIsolation`：origin 不能要求照 origin 時一律照 site（`CreateNonIsolatedByDefault()`）；這個 `BrowsingInstance` 記過這個 origin 就照記的，否則照這次要求的。
- 能要求照 origin 的 origin（`content/browser/isolated_origin_util.cc` 的 `IsValidOriginForOriginAgentClusterOptIn`）：「Per https://html.spec.whatwg.org/C/#initialise-the-document-object, non-secure contexts cannot be isolated via opt-in origin isolation」，要不是 opaque、是 `http:` 或 `https:`（IP address 也可以），而且 `network::IsOriginPotentiallyTrustworthy`。WPT 的 `origin-keyed-agent-clusters/insecure-http.sub.html` 也期望 `http:` 的兩邊都照 site。

`services/network/public/cpp/origin_agent_cluster_parser.cc`：

```cpp
const auto item = net::structured_headers::ParseItem(*header_value);
const bool* boolean = item ? item->item.GetIfBoolean() : nullptr;
if (!boolean) {
  return mojom::OriginAgentClusterValue::kAbsent;
}
return *boolean ? mojom::OriginAgentClusterValue::kTrue
                : mojom::OriginAgentClusterValue::kFalse;
```

### feature 的預設

- `third_party/blink/common/features.cc`：`kOriginAgentClusterDefaultEnabled` 是 `FEATURE_ENABLED_BY_DEFAULT`。
- `content/public/common/content_features.cc`：
  - `kOriginIsolationHeader`（讀 header 本身）：`FEATURE_ENABLED_BY_DEFAULT`。
  - `kOriginKeyedProcessesByDefault`：`FEATURE_DISABLED_BY_DEFAULT`（「Enables origin-keyed processes by default, unless origins opt out using Origin-Agent-Cluster: ?0」）。
- `content/public/browser/site_isolation_policy.cc` 的 `IsProcessIsolationForOriginAgentClusterEnabled()`：「If strict site isolation is in use (either by default on desktop or via a user opt-in on Android), unconditionally enable opt-in origin isolation.」也就是說，桌面版上送 `?1` 的 origin 有自己的 process，預設照 origin 的沒有。

## HTML

`document.domain` 的 setter（browsers.html）：

1. 沒有 browsing context：`SecurityError`。
2. sandbox 的 `document.domain` 旗標：`SecurityError`。
3. effective domain 是 null：`SecurityError`。
4. 給的值不是 effective domain 的 registrable domain suffix，也不相等：`SecurityError`（IP address 只能等於自己；public suffix 不行）。
5. surrounding agent 的 agent cluster 是 origin-keyed：return。
6. origin 的 domain 設成 parse 給的值的結果。

「obtain a similar-origin window agent」（webappapis.html）：

1. key 預設是 origin 的 site。
2. group 的 cross-origin isolation mode 不是 none：key 是 origin。
3. 否則 group 的 historical agent cluster key map 有這個 origin：用它記的。
4. 否則 requestsOAC 是 true 時 key 是 origin；不管是哪一個，都記進 map。

規範的預設照 site（「Without web developer action to achieve origin-keyed agent clusters, it will be a site」），Chrome 預設照 origin。header 不是 `?1` 的都忽略（「values that are not the structured header boolean true value (i.e., `?1`) will be ignored」），所以規範裡 `?0` 和沒有 header 一樣；Chrome 的 `?0` 才是退出。

## 要改的檢查

| 地方 | 規範用的 | 改成 |
| --- | --- | --- |
| `CrossOrigin::may_access`（跨源的 `Window`、`Location`） | IsPlatformObjectSameOrigin：same origin-domain | same origin-domain |
| `contentDocument`（`frame.rs`） | same origin-domain | same origin-domain |
| `frameElement`（`frame.rs`） | same origin-domain | same origin-domain |
| `javascript:` 網址的導覽（`history.rs` 的 `may_navigate`） | same origin-domain | same origin-domain |
| 子 frame 跨源的 fragment 導覽補發 `load`（`navigate_child_to_fragment`） | Chromium 的行為，Blink 用 `CanAccess` | same origin-domain（要核對） |
| user activation 往下傳（`notify_activation`） | same origin | 不變 |
| autofocus（`focus.rs`） | same origin | 不變 |
| `navigator.scheduling.isInputPending`（`navigator.rs`） | Chromium 的行為 | 要核對 |
| IntersectionObserver 的 `rootBounds`（renderer 的 `documents.rs`） | 要核對 | 要核對 |
| `postMessage` 的 `targetOrigin`（`message.rs`） | same origin | 不變 |

## setter 的步驟

照 Blink 的順序（上面的「Blink 的 `Document::setDomain`」），對到 machopo：

1. 文件沒有 window：`SecurityError`。
2. 文件的 sandbox 有 `DOCUMENT_DOMAIN`：`SecurityError`。
3. origin 是 opaque 的：`SecurityError`。machopo 自己的頁面（`about:`）、`file:`、`data:` 都是 opaque 的，所以不需要另一張「不能放寬的 scheme」表。
4. 用 `url` crate 的 host parser 解析，失敗或空的：`SecurityError`。
5. 不是現在的 host 的後綴（以 `.` 隔開），也不相等：`SecurityError`。IP address 只能等於自己。
6. 是 public suffix：`SecurityError`。用 `site` crate 的 psl；它含 private registries，Chromium 的 `OriginAccessEntry` 是否也含要核對。
7. 照 origin 的 agent cluster：照 Blink 的原文寫 console，return。
8. 在 origin 所屬的文件上設 domain，更新共用這個 origin 的每個 realm 的 token。

錯誤訊息照 Blink 的原文。

## 選項

### 1. 設過 `document.domain` 的文件的 security token

**A. 照 Blink：default token，存取檢查照 DOM 算**

- domain 設了之後，共用這個 origin 的每個 realm 都改用 V8 的 default token（rusty_v8 fork 的 `use_default_security_token`）。default token 是 global object 本身，不會和別的 realm 相等，所以 V8 每次存取都會呼叫 `may_access`。
- `may_access` 的邏輯：token 相等就放行；不相等時從兩個 context 找到各自的文件，用 `dom_api` 的 `same_origin_domain` 判斷。
- 優點：
  - V8 和 DOM 這一側用同一個定義，不會不一致。
  - 和 Blink 一樣。
- 代價：
  - 設了 domain 的頁面，跨 realm 的每次存取都要經過 callback。只有設了 domain 的頁面才付這個代價，而這種頁面很少。
  - 沒設 domain 但 token 不同的存取（一般的跨源）原本比一下 token 就結束，現在多一次 DOM 的查詢。
  - `may_access` 要能從 context 找到文件。

**B. domain 的 token**

- domain 設了之後，token 改成 `"domain <scheme> <domain>"`。中間有空格，和 tuple origin 的序列化不會相同，和 opaque 的做法一樣。
- same origin-domain 對 tuple origin 是等價關係，這個 token 剛好表示它：
  - 都沒設：照 origin 比。
  - 都設了：照 scheme 和 domain 比。
  - 一邊設、一邊沒設：一定不同。
- 優點：V8 的快速路徑照樣有用，`may_access` 照舊只比 token。
- 代價：
  - 定義寫兩次（token 的字串和 `dom_api`），要靠測試保證一致。
  - 和 Blink 不同。

**兩個做法都要的**：

- domain 改了之後，共用這個 origin 的每個 realm 都要更新 token，例如 `about:blank` 的 iframe：規範裡它們的 origin 是同一個物件，domain 一起變。Blink 的 setter 只更新設定的那個 window 的 context（`ScriptController::UpdateSecurityOrigin`）；共用同一個 `SecurityOrigin` 的別的 window 怎麼處理，沒有核對。
- 不需要在 token 裡加 agent cluster 的 id：同一個 group 裡同一個 origin 只有一種 keying，不同的 `BrowsingInstance` 之間現在沒有 script 碰得到的路。`window.open` 的 `noopener` 開出的新 `BrowsingInstance` 也拿不到 window。

**決定：A**（2026-11-30，`README.md` 的已決定的事項第 1 條）。這是安全敏感的放寬，一個定義比快速路徑重要；代價只在少數頁面。

### 2. structured header 怎麼 parse

**A. 自己寫在 `net` 裡**

- 只做 RFC 9651 的 Item：bare item 和 parameters，不做 List 和 Dictionary。約 200 行。
- 優點：
  - 在 `net` 的 no-panic lint 底下。
  - 路線圖的 `W2`（COOP 是 token 加 `report-to` 參數）和 `X`（COEP）也是 Item，夠用。
  - Chromium 也是自己的：`net/http/structured_headers`，從 quiche 來。
- 代價：
  - 要自己維護文法。
  - 之後遇到 List 或 Dictionary 的 header（`Permissions-Policy`、`Document-Policy`、client hints）要再擴充。

**B. `sfv` crate**

- 0.16.1（2026-11-09），完整的 RFC 9651。依賴 `base64`、`ref-cast`，`indexmap`、`arbitrary` 是選用的。
- 優點：
  - 不用自己維護文法。
  - List 和 Dictionary 之後也用得到。
- 代價：
  - 多一個依賴。
  - 它裡面的程式不在 machopo 的 no-panic lint 底下。不過 Browser 已經用 `url`、`psl` 這類 crate 解析不可信的輸入。

`net` 自己寫的 `frame-ancestors`、`X-Frame-Options` 不是 structured header，不算先例。

**決定：B**（2026-11-30，`README.md` 的已決定的事項第 2 條）。這是規範定義好的文法，machopo 解析標準格式一向用現成的 crate（`url`、`cssparser`、`html5ever`）。

### 3. 送 `?1` 的 origin 要不要有自己的 process

**A. 不要，只在邏輯上照 origin**

- process 照舊照 site 鎖，和 Chrome 對預設照 origin 的文件做的一樣。
- 優點：OOPIF 之前 iframe 本來就搬不出父 frame 的 process，只給主 frame 自己的 process 只做了一半。
- 代價：和 Chrome 桌面版不同，記進 `docs/limitations.md`。

**B. 要，主 frame 先做**

- `SiteInfo` 加上 origin 的維度，同網站不同 origin 的主 frame 導覽時換 process。
- 代價：
  - iframe 還在父 frame 的 process，前後不一致。
  - `X` 也要在 `SiteInfo` 加隔離的維度，兩份會各改一次。

**決定：A**（2026-11-30，`README.md` 的已決定的事項第 3 條），交給路線圖的 F1，和 OOPIF 一起做。

### 4. 沒有 header 時的決定要不要記進表

先知道的：

- machopo 的 `BrowsingInstance` 只在開分頁時建（`WebContents` 建立時的 `BrowsingInstanceId::new()`），活到分頁關掉。Chromium 在 Browser 發起的跨網站導覽（網址列）時換新的 `BrowsingInstance`。
- Chromium 的表只記 header 要求的，但靠走 session history、拿掉時補記、送過 header 的 origin 每次 commit 都記（上面的「Browser 的決定」），結果和全部記一樣。

**A. 全部記，照規範的 historical agent cluster key map**

- 每個 origin 第一次定下來的都記，包括沒有 header 時預設照 origin 的。
- 優點：結果和 Chrome 一樣；一張表，查和記都是 O(1)，不用走訪。
- 代價：`BrowsingInstance` 活到分頁關掉，在網址列輸入別的網站之後，先前沒有 header 的同 origin 文件還是讓之後的 `?0` 沒有效果，Chrome 這時換了新的 `BrowsingInstance`。這是 process 模型的差別，不是表的。

**B. 只記 header 要求的，預設的只看還在的文件**

- 帶 header 的回應來、表裡沒有這個 origin 時，看 `BrowsingInstance` 裡還在的文件，有同 origin 的就記成照 origin。
- 代價：比 Chrome 寬鬆，忘了 session history 裡的頁面和拿掉的 iframe；要走每個分頁的 frame tree。

**C. 完整照 Chromium 的實作**

- 表只記 header 要求的，另外在三個地方補記：一個 origin 第一次送 header 時走過 session history 的每一筆；session history 拿掉一筆、拿掉 iframe 時；送過 header 的 origin 之後每次 commit（整個 profile 一份的清單）。
- 代價：結果和 A 幾乎一樣，為了省記憶體多掛三個地方。

同一個分頁裡的例子：

| 情況 | A | B | C、Chrome |
| --- | --- | --- | --- |
| 頁面裡有一個沒有 header 的 `a.example.com` iframe，再插入一個送 `?0` 的同 origin iframe | 照 origin | 照 origin | 照 origin |
| 先開沒有 header 的 `a.example.com`，點連結到送 `?0` 的同 origin 頁面（第一頁還在 session history 裡） | 照 origin | 照 site | 照 origin |
| script 建的、沒有 header 的 `a.example.com` iframe 拿掉之後，再插入一個送 `?0` 的同 origin iframe | 照 origin | 照 site | 照 origin |
| 先開 `a.example.com`，在網址列輸入 `other.test`，再輸入送 `?0` 的 `a.example.com/legacy` | 照 origin | 照 site | 照 site（換了新的 `BrowsingInstance`） |

**決定：A**（2026-11-30，`README.md` 的已決定的事項第 4 條）。同一天先選了 B：那時以為 Chromium 只看還在的文件，讀了 `MaybeRegisterExistingOriginAsHavingDefaultIsolation` 和 `navigation_entry_impl.cc` 之後知道它走 session history、拿掉時也記，改成 A。

## WPT

- `html/browsers/origin/relaxing-the-same-origin-restriction/`：5 份。
  - `document_domain.html`
  - `document_domain_setter.html`
  - `document_domain_setter_srcdoc.html`
  - `document_domain_access_details.sub.html`
  - `sandboxed-document_domain.html`
- `html/browsers/origin/origin-keyed-agent-clusters/`：66 份。`1-iframe/`、`2-iframes/`、`iframe-navigation/`、`getter-special-cases/`、`popups/` 和最上層幾份。
  - 判斷兩個 frame 是不是同一個 agent cluster，靠兩邊都設 `document.domain` 之後能不能同步存取（`../third_party/wpt/html/browsers/origin/origin-keyed-agent-clusters/resources/helpers.mjs` 的 `testSameAgentCluster`、`testDifferentAgentClusters`），不需要 `SharedArrayBuffer`。
  - 檔名的 `no` 是沒有 header，照規範是 site-keyed（例如 `1-iframe/parent-no-child-yes-subdomain` 期望 parent 的 `originAgentCluster` 是 `false`），Chrome 預設照 origin 會失敗。
  - `popups/` 要 `window.open`。
- `html/browsers/origin/cross-origin-objects/`：
  - `cross-origin-due-to-document-domain-only.html`
  - `win-documentdomain.sub.html`
- 已經納管、預期會變的：「現況」的 WPT 那幾份。

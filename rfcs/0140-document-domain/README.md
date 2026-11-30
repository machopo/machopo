# RFC 0140：`Origin-Agent-Cluster` 和 `document.domain`

- 開始日期：2026-11-30
- 狀態：👍 已接受：2026-11-30
- 細節：`details.md`

[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖的 **`G`**。大方向在 [RFC 0122](../0122-site-isolation/README.md) 的已決定的事項第 3 條定過：照 Chrome 現在的做法（D2），排在 process 照 site 分之後。

## 摘要

照 Chrome：Browser 讀文件的回應的 `Origin-Agent-Cluster`，決定文件的 agent cluster 照 origin 還是照 site。預設和 `?1` 照 origin，`?0` 照 site，opaque 的 origin 一律照 origin。同一個 `BrowsingInstance` 裡，一個 origin 第一次定下來的之後照舊（HTML 的 historical agent cluster key map，Chrome 實際的結果也是）。結果由 `CommitNavigation` 帶給 renderer。

renderer 新增 `window.originAgentCluster` 和 `document.domain` 的 getter 與 setter。setter 照 Blink 的順序檢查，只在照 site 的 agent cluster 裡生效；照 origin 的寫 console、沒有效果。跨 window 的檢查從「同 origin」改成 HTML 的「same origin-domain」，V8 的 security token 和 DOM 這一側的檢查兩處都改：設過 domain 的文件照 Blink 改用 V8 的 default token，存取檢查照 DOM 算。

process 照舊照 site 鎖。分兩段做：先做 header、keying 和 getter，再做 setter 和檢查。

## 動機

現況（2026-11-30，`main` `1476906b`；盤點見 `details.md` 的「現況」）：

1. **沒有 `document.domain`**：讀它是 `undefined`，設定它只是在文件上多一個屬性。靠它讓同網站的子網域互相存取的舊網站不能用；這些網站在 Chrome 上送 `Origin-Agent-Cluster: ?0`。已經納管的 WPT 有幾份因此失敗：
   - `history/the-location-interface/` 的 `location-prototype-setting-*-domain` 和 `allow_prototype_cycle_through_location`
   - `navigating-across-documents/` 的 `javascript-url-security-check-*`
   - `windows/nested-browsing-contexts/frameElement-siblings`
   - `FileAPI/url/multi-global-origin-serialization`
2. **不讀 `Origin-Agent-Cluster`**，也沒有 `window.originAgentCluster`。
3. **跨 window 的檢查有兩處，都只比 origin 的 tuple**，都沒有 origin 的 domain：
   - V8 的 security token：值是文件 origin 的序列化（`dom_js` 的 `set_security_token`），存取檢查的 callback 比的就是 token。
   - DOM 這一側：`dom_api::frame::same_origin`，用在 `contentDocument`、`frameElement`、`javascript:` 網址的導覽等地方。
4. **時機到了**：RFC 0122 第 3 條把它排在 process 照 site 分之後，讓放寬的範圍被 process 的邊界框住。這件事已經做完：process 照 site 鎖，同網站的文件一定在同一個 process（iframe 現在本來就和父 frame 同一個 process）。

**目標**

1. Browser 讀文件最後一個回應的 `Origin-Agent-Cluster`，redirect 的不算。它是 structured header 的 boolean；Chromium 對應的是 `ParseOriginAgentCluster`。依下列順序決定文件的 agent cluster：
   - opaque 的 origin 一律照 origin。
   - 不是 secure context 的 `http:`、`https:` 以外的 origin（例如 `http:` 到別台機器），一律照 site，不看 header（Chromium 的 `IsolatedOriginUtil::IsValidOriginForOriginAgentClusterOptIn`；HTML 只讓 secure context 的回應要求照 origin）。`http://localhost` 這類 potentially trustworthy 的算 secure context。
   - 同一個 `BrowsingInstance` 裡這個 origin 定過的，照舊（HTML 的 historical agent cluster key map），沒有 header 時照預設定下來的也算。
   - `?0` 照 site。
   - `?1` 和沒有 header 照 origin（Chrome 的 `OriginAgentClusterDefaultEnable`）。

   每一次定下來的都記住。

   結果由 `CommitNavigation` 帶給 renderer。
2. `window.originAgentCluster`。
3. `document.domain`：
   - getter：origin 的 effective domain；opaque 的 origin 是空字串。
   - setter：照 Blink 的 `Document::setDomain` 的順序檢查，不通過丟 `SecurityError`。照 origin 的 agent cluster 寫 console、沒有效果。成功時改 origin 的 domain，共用這個 origin 的文件一起變。
   - iframe 的 `sandbox` 的 `document.domain` 旗標開始有作用。
4. **規範寫「same origin-domain」的檢查照規範改**：跨源的 `Window` 和 `Location`（V8 的 token 和存取檢查）、`contentDocument`、`frameElement`、`javascript:` 網址的導覽等，和規範的對照在 `details.md` 的「要改的檢查」。規範寫「same origin」的不變：`postMessage` 的 `targetOrigin`、cookie、storage、CORS、`Sec-Fetch-Site`。
5. **WPT**：
   - 納管 `html/browsers/origin/relaxing-the-same-origin-restriction/`（5 份）和 `origin-keyed-agent-clusters/`（66 份）。
   - 納管 `cross-origin-objects/` 裡和 `document.domain` 有關的兩份。
   - 更新上面第 1 點那幾份的預期。

**不在範圍內**

- **照 origin 分的 process**：Chrome 在桌面上給送 `?1` 的 origin 自己的 process。這份不做，交給路線圖的 F1，和 OOPIF 一起做（已決定的事項第 3 條）。
- **cross-origin isolated**：COEP、`crossOriginIsolated`、`SharedArrayBuffer`，是路線圖的 `X`。在 cross-origin isolated 的文件裡，agent cluster 一律照 origin，到時候接上這份的判斷。
- `SharedArrayBuffer`、`WebAssembly.Memory` 在同一個 agent cluster 裡共用：machopo 沒有。
- **worker 的 agent cluster**：規範讓每個 worker 自己一個 agent cluster，一律照 origin，API 看不到。
- **跨 process 的 `document.domain`**：不需要。process 照 site 鎖，設了 domain 之後能互相存取的文件一定在同一個 process。OOPIF（路線圖的 M4）之後也一樣，跨 process 的只有跨網站的文件。

要解決的 `docs/limitations.md` 的限制：

- 「iframe」的 `sandbox` 那一條，把 `document.domain` 從「machopo 還沒有那些功能」的清單裡拿掉。

## 設計概要

網頁的作者看到的和 Chrome 一樣。回應沒有 `Origin-Agent-Cluster` 時（預設）：

```js
// https://a.example.com/
self.originAgentCluster          // true
document.domain                  // "a.example.com"
document.domain = "example.com"  // 沒有效果，console：document.domain mutation is ignored
                                 // because the surrounding agent cluster is origin-keyed.
document.domain = "other.test"   // SecurityError：不是自己的 domain 的後綴
```

回應有 `Origin-Agent-Cluster: ?0` 時：

```js
// https://a.example.com/，iframe 是 https://b.example.com/（也送 ?0）
self.originAgentCluster          // false
document.domain = "example.com"
// iframe 裡也設了 document.domain = "example.com" 之後：
frames[0].document.body          // 碰得到（現在是 SecurityError）
```

同一個 `BrowsingInstance` 裡（現在是同一個分頁），一個 origin 第一次載入時定了照什麼，之後同一個 origin 的文件都照舊，不管它的 header：

- 先開送 `?0` 的 `https://a.example.com/`，之後沒有 header 的 `https://a.example.com/` 也照 site，`originAgentCluster` 是 `false`。
- 先開沒有 header 的 `https://a.example.com/`，之後送 `?0` 的 `https://a.example.com/` 還是照 origin，`originAgentCluster` 是 `true`。第一份文件離開了、iframe 拿掉了也一樣，和 Chrome 一樣：Chrome 看 session history 和拿掉的 frame。
- 和 Chrome 不同的一種：Chrome 在網址列輸入別的網站時換一個新的 `BrowsingInstance`，表跟著重來；machopo 一個分頁從頭到尾一個 `BrowsingInstance`，所以中間輸入過別的網站，先前的 `https://a.example.com/` 還是算。

process 不變，照 site 鎖。

## 詳細設計

### Browser：讀 header、決定照什麼

- `net` 解析 `Origin-Agent-Cluster`，結果是 `Absent`、`True` 或 `False`（Chromium 的 `OriginAgentClusterValue`）。parse 不了或不是 boolean 都當成 `Absent`。structured header 用 `sfv` crate parse（已決定的事項第 2 條）：`Origin-Agent-Cluster` 是一個 Item，值要是 boolean，參數不看，和 Chromium 的 `ParseOriginAgentCluster` 一樣。
- **一個 `BrowsingInstance` 一張表**（已決定的事項第 4 條）：從 origin 對到「是不是照 origin」，每一次定下來的都記，包括沒有 header 時照預設的。對應 Chromium 的 `ChildProcessSecurityPolicyImpl` 照 `BrowsingInstance` 記的 OAC 狀態：Chromium 只記 header 要求的，其他的在需要時走 session history 補記，結果一樣。
  - `WebContents::commit()` 照目標第 1 點的順序決定，表裡沒有就記下。表放在 `RenderProcessHosts` 旁邊，它也是照 `BrowsingInstanceId` 找 `SiteInstance`；查和記都在 `commit()` 裡，同時載入的兩個 iframe 照 commit 的先後決定。
  - `BrowsingInstance` 不在了（它的 `SiteInstance` 都不在了）時，拿掉它的表。
  - 主 frame 和子 frame 都經過 `commit()`，走同一條路。
- **不經過 Browser 的文件**：初始的 `about:blank`、`srcdoc`、`javascript:` 網址的結果。它們的 origin 是繼承的，keying 也跟著那個 origin 的文件。規範保證同一個 group 裡同一個 origin 只有一種 keying，所以這樣是對的。經過 Browser 的 `about:blank`（導覽到 `about:blank`）照它繼承的 origin 查表：那個 origin 的文件 commit 時已經記下了。
- **不信任 renderer，但不需要 Browser 另外檢查**：被攻破的 renderer 可以假裝照 site、設 `document.domain`，但碰得到的只有同一個 process 裡同網站的文件。這和現在被攻破的 renderer 拿得到的一樣，因為 process 照 site 鎖。cookie、storage 和 loader 照 origin，不看 domain。Chromium 也一樣，它的說法是 OAC 是「hint, not a security guarantee」。

### Protocol

`RendererMsg::CommitNavigation` 加 `origin_agent_cluster: bool`，表示文件的 agent cluster 是不是照 origin。

### Renderer：DOM

- **`dom` 的文件記兩件事**：
  - `origin_keyed: bool`：commit 時給的值。繼承 origin 的文件照它的 origin 的那份文件。
  - origin 的 `domain: Option<String>`：記在 origin 所屬的那份文件上（`origin_document`）。共用一個 origin 的文件（例如 `about:blank` 和 `srcdoc` 的 iframe）因此一起變。這照規範：它們的 origin 是同一個物件。
- **`dom_api` 新增 `same_origin_domain(a, b)`**，即 HTML 的 same origin-domain：
  - opaque 的 origin 只和自己（同一份 origin 的文件）same origin-domain。
  - 兩邊都是 tuple、domain 都沒設：照 origin 比。
  - 兩邊都設了 domain：scheme 一樣、domain 一樣就是，不看 host 和 port。
  - 一邊設了、一邊沒設：不是。
- **getter 和 setter**：照規範和 Blink，步驟和 Blink 的順序在 `details.md` 的「setter 的步驟」。
  - setter 遇到下列情況丟 `SecurityError`：沒有 browsing context、sandbox 的旗標、不能放寬的 scheme、host parse 不了、空的、不是後綴、是 public suffix。
  - 照 origin 的 agent cluster：寫 console、沒有效果。
  - 其他情況：設 domain，更新 V8 的 token。
  - public suffix 用 `site` crate 的 psl。Chromium 的 `OriginAccessEntry` 含不含 private registries 要核對。

### Renderer：V8

- 沒設 domain 的文件，token 照舊是 origin 的序列化。
- 設了 domain 的文件照 Blink（已決定的事項第 1 條）：共用這個 origin 的每個 realm 都改用 V8 的 default token（rusty_v8 fork 的 `use_default_security_token`）。default token 是 global object 本身，不和別的 realm 相等，所以 V8 每次跨 realm 的存取都問 `may_access`。
- `CrossOrigin::may_access`：token 相同就放行；不同時從兩個 context 找到各自的文件，用 `dom_api` 的 `same_origin_domain` 判斷。V8 和 DOM 這一側因此用同一個定義。
- 不需要在 token 裡加 agent cluster 的 id（Blink 的 `ToTokenForFastCheck` 有加）：同一個 group 裡同一個 origin 只有一種 keying，不同的 `BrowsingInstance` 之間現在沒有 script 碰得到的路。

### 測試

- **Rust 的測試**：
  - `net`：header 的 parse（`?1`、`?0`、帶參數、壞的、有多個值）。
  - `browser`：同一個 `BrowsingInstance` 裡第一次定下來的勝出，沒有 header 時照預設的也算；不同的 `BrowsingInstance` 各自決定；opaque 的一律照 origin；redirect 的 header 不算。
  - `dom_api`：same origin-domain 的每一種情況；setter 的每一種拒絕。
- **WPT**：目標第 5 點的目錄。有兩類先記成預期的失敗：
  - `origin-keyed-agent-clusters/` 裡照規範預設照 site 的測試（沒有 header 的 `parent-no-*` 等）。Chrome 預設照 origin，這些在 Chrome 上也失敗，照 Chrome 記。
  - `popups/` 要 `window.open`（W1），先記成預期的失敗。
- 新的行為都跑 mutation test。

### 分階段

1. header、表、`CommitNavigation`、`originAgentCluster`、`document.domain` 的 getter（只讀，還不放寬）。
2. setter、same origin-domain 的檢查、token、sandbox 的旗標、WPT。

## 缺點

- **在執行中放寬同源政策，是安全敏感的程式**：V8 的 token 和 DOM 這一側的檢查不一致，就是多給了存取的洞，所以兩邊都要有測試。
- **照 Chrome 預設照 origin**：WPT 裡照規範預設照 site 的測試會失敗，和 Chrome 一樣。
- **多一張要一直留著的表**：每個 `BrowsingInstance` 一張，只增不減，到 `BrowsingInstance` 結束才拿掉。Chromium 只記 header 要求的來省記憶體，machopo 不省：一個 origin 一個 bool。
- **`BrowsingInstance` 活到分頁關掉**：在網址列輸入別的網站之後，先前沒有 header 的同 origin 文件還是讓之後的 `?0` 沒有效果；Chrome 在這時換新的 `BrowsingInstance`，`?0` 有效果。

## 理由和其他做法

大方向在 RFC 0122 第 3 條：照 Chrome（D2），不選不支援 `document.domain`（D1）。這份另外選的在「已決定的事項」，各選項的比較在 `details.md` 的「選項」。

## 先例

**Chromium**（2026-11-30 讀的 main 的原始碼，引文在 `details.md`）：

- **Browser**：
  - `NavigationRequest::IsOriginAgentClusterOptInRequested` 和 `IsOriginAgentClusterOptOutRequested` 只看最後的回應。
  - 決定在 `DetermineAgentClusterKeyForCommit` 和 `AddOriginAgentClusterStateIfNecessary`，由 `ChildProcessSecurityPolicyImpl` 照 `BrowsingInstance` 記。
  - `kOriginAgentClusterDefaultEnabled` 預設開。
  - `kOriginKeyedProcessesByDefault` 預設關；但在每個 site 都有自己 process 的桌面版上，送 `?1` 的有自己的 process（`IsProcessIsolationForOriginAgentClusterEnabled`）。
- **Blink**：
  - `Document::setDomain`、`LocalDOMWindow::originAgentCluster`。
  - `LocalWindowProxy::SetSecurityToken`：設過 domain 的用 default token，逼 V8 每次都呼叫完整的 `CanAccess()`。
  - `SecurityOrigin::CanAccess`：same origin-domain，加上必須是同一個 agent cluster。
  - `SecurityOrigin::ToTokenForFastCheck`：origin 加上 agent cluster 的 id。
- **HTML**：`document.domain` 的 setter；「obtain a similar-origin window agent」。規範的預設照 site。

照做的：keying 照 Chrome（預設照 origin；同一個 `BrowsingInstance` 裡記住每個 origin 定下來的，和 Chrome 的結果一樣）、setter 檢查的順序、console 的原文、設過 domain 的用 default token。不照做的：送 `?1` 的 origin 這份不給自己的 process（已決定的事項第 3 條）；token 不加 agent cluster 的 id（「Renderer：V8」）；domain 改了之後，共用這個 origin 的每個 realm 都更新 token。

## 已決定的事項

1. **設過 `document.domain` 的文件的 security token 照 Blink（A）**（2026-11-30，使用者決定）：domain 設了之後，共用這個 origin 的每個 realm 改用 V8 的 default token，V8 每次跨 realm 的存取都問 `may_access`；`may_access` 在 token 相同時放行，不同時從兩個 context 找到文件，用 `dom_api` 的 `same_origin_domain` 判斷。理由：這是在執行中放寬同源政策，V8 和 DOM 這一側用同一個定義就不會不一致；和 Blink 的 `LocalWindowProxy::SetSecurityToken` 一樣。代價是設了 domain 的頁面每次跨 realm 的存取都經過 callback（這種頁面很少），一般跨源的存取多一次 DOM 的查詢。不選 domain 的 token（B：設了之後 token 改成 `"domain <scheme> <domain>"`，V8 的快速路徑照樣有用，但同一個規則寫在 token 和 `dom_api` 兩處，要靠測試保證一致，也和 Blink 不同）。
2. **structured header 用 `sfv` crate parse（B）**（2026-11-30，使用者決定）：`net` 依賴 `sfv`（RFC 9651 的完整實作），`Origin-Agent-Cluster` 照 Item parse。理由：這是規範定好的文法，machopo 解析標準格式一向用現成的 crate（`url`、`cssparser`、`html5ever`），`net` 本來就用外部的 crate 解析不可信的輸入（`hyper`、`reqwest`、`data-url`、`brotli-decompressor`、`flate2`）；路線圖之後的 COOP、COEP 是 Item，`Permissions-Policy`、`Document-Policy`、client hints 是 List 或 Dictionary，也都用得到。代價是多一個依賴，它的程式不在 machopo 的 no-panic lint 底下。不選自己寫在 `net` 裡（A：只做 Item，約 200 行，在 no-panic lint 底下，Chromium 也有自己的 `net/http/structured_headers`；但文法要自己維護，遇到 List 和 Dictionary 要再擴充）。
3. **送 `?1` 的 origin 這份不給自己的 process，交給路線圖的 F1（A）**（2026-11-30，使用者決定）：這份只在邏輯上照 origin（`originAgentCluster` 和 setter），process 照舊照 site 鎖。F1 讓 `ProcessLock` 改查 frame 的 site 時，給 lock 的 key 加 origin 的維度，送 `?1` 的 origin 的主 frame 和 iframe 一起有自己的 process（Chrome 桌面版的 `IsProcessIsolationForOriginAgentClusterEnabled`），在 `--site-per-process` 底下，M4b 可用、M4 成為預設；路線圖 [`roadmap.md`](../0135-oopif-roadmap/roadmap.md) 的「每一份開始時要定的（先記下來）」的 F1 和 `X` 記著。理由：OOPIF 之前 iframe 搬不出父 frame 的 process（跨網站的 iframe 現在也和頁面同一個 process），只給主 frame 自己的 process 只做了一半，多得的安全有限；process 的鎖由 F1 一次改好，不用 G 先改、F1 或 `X` 再改。代價：M3 到 M4b 之間，送 `?1` 的網站拿不到 Chrome 桌面版給的 process，這份做完時記進 `docs/limitations.md`，F1 做完時拿掉。不選這份先做主 frame 的部分（B：`SiteInfo` 加 origin 的維度，同網站不同 origin 的主 frame 之間有一邊送 `?1` 就換 process）。
4. **每個 origin 定下來的都記進表，照規範（A）**（2026-11-30，使用者決定；同一天先選了 B，發現依據錯了之後改的）：同一個 `BrowsingInstance` 裡，每個 origin 第一次定下來的都記，包括沒有 header 時照預設照 origin 的，之後同 origin 的文件照舊。理由：這是 HTML 的 historical agent cluster key map，也是 Chrome 實際的結果。Chromium 的表只記 header 要求的，但一個 origin 第一次送 header 時走過每一筆 session history（`NavigationControllerImpl::RegisterExistingOriginAsHavingDefaultIsolation`），session history 拿掉一筆、拿掉 script 建的 iframe 時記下它的 origin（`navigation_entry_impl.cc`：「to be spec compliant」），送過 header 的 origin 之後每次 commit 都記，只是為了省記憶體。只用一張表，不用走訪 session history 和別的分頁的 frame tree。代價：machopo 的 `BrowsingInstance` 活到分頁關掉（Chromium 在 Browser 發起的跨網站導覽時換新的），在網址列輸入別的網站之後，先前沒有 header 的同 origin 文件還是讓之後的 `?0` 沒有效果；這份做完時記進 `docs/limitations.md`，machopo 也換 `BrowsingInstance` 時消失。不選只記 header 要求的、預設的只看還在的文件（B：比 Chrome 寬鬆，忘了 session history 裡的頁面和拿掉的 iframe；先前以為 Chrome 是這樣做的，是錯的）。不選完整照 Chromium 的實作（C：結果和 A 幾乎一樣，為了省記憶體要多掛 session history、拿掉的時候和整個 profile 一份的清單三個地方）。

## 待決定

實作時核對，不影響已決定的部分：

1. `details.md` 的「要改的檢查」裡標「要核對」的：子 frame 跨源的 fragment 導覽補發 `load`、`isInputPending`、IntersectionObserver 的 `rootBounds`，規範或 Chromium 用的是 same origin 還是 same origin-domain。
2. setter 判斷 public suffix 時，Chromium 的 `OriginAccessEntry` 含不含 private registries（`site` crate 的 psl 含）。

## 之後的可能

- 送 `?1` 的 origin 有自己的 process：路線圖的 F1 給 `ProcessLock` 的 key 加 origin 的維度，主 frame 和 iframe 一起做（已決定的事項第 3 條）。
- `X`：cross-origin isolated 的文件一律照 origin。
- Chrome 在 `document.domain` 改了之後通知 `CrossOriginToNearestMainFrameChanged`，用在 throttle 和 scheduler。machopo 現在沒有對應的東西，有了 throttle 跨源 frame 之後要接上。

# RFC 0238：CSP 的底座

- 開始日期：2026-12-18
- 狀態：✅ 已完成：2026-12-19（驗收和做過的檢查在 [`progress.md`](progress.md)）
- 路線圖：RFC 0237 的 P1（`../0237-csp-and-web-security-roadmap/roadmap.md`）

## 摘要

CSP 的 parser 和型別搬到 renderer 和 Browser 都能用的地方、補完整（對 URL 的比對、所有的關鍵字、fallback 的鏈）；一份文件的 policy 進 policy 容器，隨 commit 送給 renderer，繼承給 local scheme 的文件和 worker；收 `<meta>`、算 Report-Only；違規有 console 的訊息、DevTools 的訊息和 `securitypolicyviolation` 事件。`frame-ancestors` 搬到新的型別上，行為不變。為了讓這條路從頭到尾驗得到，這份帶一個抓資源的 directive：`img-src`（和 `default-src` 的 fallback）。其他的 directive 是 P2、P3。

兩個 process 之間傳 policy 的原文，兩邊用同一份 parser；parser 放 `site`。

## 動機

RFC 0237 的「動機」。這份解決的是它列的前兩點的底：renderer 沒有任何 CSP 的狀態、parser 只有 Browser 用而且比的是 origin、policy 容器不帶 CSP。

目標：

1. CSP 的 parser 只有一份，兩邊都用；CSP3 的來源清單解析和「URL 合不合來源清單」（含轉址之後不看 path）照規範。
2. 一份文件或 worker 的 policy 在 Browser 的 policy 容器裡，renderer 有同一份。
3. `about:blank`、`about:srcdoc`、`data:`、`blob:` 的文件、history 回去的 local scheme 文件、dedicated 和 shared worker 照 HTML 拿到該繼承的 policy。
4. `<meta http-equiv="Content-Security-Policy">` 算；Report-Only 的 policy 只報不擋。
5. 違規的出口：console（DevTools 的 `Log` 跟著看得到）和 `SecurityPolicyViolationEvent`。
6. `img-src` 和 `default-src` 對圖片有作用（請求之前和轉址的每一跳）。

**不在範圍內**：

- `img-src` 以外的抓資源的 directive、`frame-src`、`form-action`（P2）。
- inline、nonce 和 hash 的檢查、`eval`、`base-uri`（P3）。nonce 和 hash 的來源在這份只解析。
- `sandbox` 的 directive（P4）；`report-uri`、`report-to` 的送出（R），這份只解析它們的值。
- Browser 查到的違規交給 renderer 發事件（P2 的 `frame-src` 才用得到）。

解決的 `docs/limitations.md` 裡的限制：「隔離」的「CSP 只有 `frame-ancestors`」那一條改寫了（`<meta>`、Report-Only、`securitypolicyviolation` 有了，directive 多了 `img-src`、`default-src`）；整條要到 P2、P3、P4、R 做完才刪。這份留下的限制也在那一條底下。

## 設計概要

做完之後：

```
Content-Security-Policy: default-src 'self'
```

- 這份文件裡別的 origin 的 `<img>`、CSS 的背景圖不載入；同源的圖片轉址到別的 origin 也不載入。
- 每一張被擋的圖：console 一條訊息（照 Chromium 的文字），document 上一個 `securitypolicyviolation` 事件（冒泡到 window）。
- 同一份 policy 放在 `<meta>` 裡，從那個 `<meta>` 之後開始算。
- 用 `Content-Security-Policy-Report-Only` 送時，圖片照樣載入，訊息和事件照發。
- 這份文件的 `about:blank`、`srcdoc` 的 iframe、它做的 `blob:` 文件裡的圖片照同一份 policy。
- 其他的 directive（`script-src`……）解析了、帶著走，還沒有人查。

從改程式的人的角度：

- 要查一個請求合不合 CSP：拿文件（或 worker）的 policy，問「這個 directive、這個 URL、轉過址沒有」，得到每一份不准的 policy；擋不擋看它是不是 Report-Only。P2、P3 的每個 directive 都是這個形狀。

## 詳細設計

### parser 和比對（第 1 段）

從 `net` 的 `csp.rs` 搬到 `crates/site/src/csp.rs`、補完整。對應 Chromium 的 `services/network/public/cpp/content_security_policy/`（`content_security_policy.cc`、`csp_source.cc`、`csp_source_list.cc`、`csp_context.cc`）。

- **directive 的名字是固定的一組**（24 個：RFC 0237 的 `details.md` 列的三家共同的 26 個，扣掉路線圖不做的 Trusted Types 的兩個，它們算不認得的）：不認得的丟掉、重複的留第一個。所以一份 policy 的 directive 數有天然的上限。
- **來源清單**：現有的（`'self'`、`*`、`'none'`、scheme、host）加上 nonce、hash（sha256／384／512，base64 和 base64url）、`'unsafe-inline'`、`'unsafe-eval'`、`'wasm-unsafe-eval'`、`'strict-dynamic'`、`'unsafe-hashes'`、`'report-sample'`。來源沒有 IPv6 的 host：規範的文法（`host-part`）沒有，Chromium 的 `ParseHost` 也不收；IPv6 的 URL 只合 `*`、scheme 的來源和 `'self'`。
- **URL 合不合來源**（CSP3 的「Does url match source list in origin with redirect count」）：
  - path：以 `/` 結尾的是前綴，否則完全相等；轉過址的不看 path。
  - scheme：`http` 的來源也收 `https`，`ws` 的收 `wss`（Chromium 的 `MatchScheme`；現有的程式已經是這樣）。scheme 升級了，port 也要是升級的（80 到 443）或沒寫的，反過來也是（`CheckCSPSource`）。
  - **比對只有一份，照 Chromium 的 network service 那一份**（`csp_source.cc`、`csp_source_list.cc`），不是 Blink 的（`core/frame/csp/csp_source.cc`）：Chromium 自己有兩份，邊緣不一樣（Blink 的 `'self'` 收 `ws`／`wss`，port 的規則也不同），machopo 兩邊要同一個答案，選 Browser 也在用的那一份。`'self'` 對 `ws`／`wss` 留給 P2 做 `connect-src` 時對 WPT 再定：這份沒有會問它的 directive。
  - `*` 收 `http`、`https` 和文件自己的 scheme（Chromium 的 `CheckCSPSourceList`），不收 `data:`、`blob:`、`filesystem:`；`ws`／`wss` 也收（Chromium 是另一個結果 `AllowedOnlyIfWildcardMatchesWs`，效果是准，只多記一筆用量）。
- **fallback 的鏈**：`img-src` 沒有就看 `default-src`；`script-src-elem` 到 `script-src` 到 `default-src`；`worker-src` 到 `child-src` 到 `script-src` 到 `default-src`；`frame-src` 到 `child-src` 到 `default-src`……照 CSP3 的表。
- **其他 directive 的值**：`sandbox`、`report-uri`、`report-to` 留原文（`Policy::value`），`upgrade-insecure-requests` 和 `block-all-mixed-content` 看有無。`sandbox` 的旗標不在這裡解析：解析它的是 `protocol::sandbox`，`site` 在 `protocol` 底下，不能反過來依賴；用的人（P4）拿原文去解析。`report-uri` 的 URL 要對文件的 URL 解析，留給 R。
- **`frame-ancestors`**：`net` 的 `frame_ancestors.rs` 改用新的型別，測試不變。祖先用它的 origin 寫成的 URL 去比（Chromium 的 `url::Origin::GetURL`），opaque 的什麼都不合；path 要算，所以帶 path 的來源不合任何祖先（規範的 redirect count 是 0；Chromium 傳的是這次導覽有沒有轉過址，轉過就不看 path，不照它）。
- **一個回應的 policy 的順序**：先 enforce 的 header、再 report-only 的（Chromium 的 `AddContentSecurityPolicyFromHeaders` 的順序），不是 header 出現的順序；只影響訊息的先後。
- **解析時的訊息照 Chromium 的文字**，留在 `Policy::errors`，由 renderer 送到 console（下面「違規」的最後一條）。
- 這一段是 Browser 解析網路來的輸入：開 panic 類的 lint，照 `site::permissions_policy` 的寫法。

### policy 帶著走（第 2 段）

- **Browser**：commit 時從最後的回應解析 CSP（解析一次，`frame-ancestors` 的檢查和文件的 policy 容器兩處用），放進文件的 policy 容器。local scheme 的文件照現有的規則繼承：`about:blank` 和 `data:` 拿發起者的、`about:srcdoc` 拿 parent 的、`blob:` 拿做它的文件的、history 回去的用那一筆存的。這些現在 COEP 和 referrer policy 已經在走，CSP 跟著同一個容器。
- **`CommitNavigation`** 帶這份文件的 policy；shared worker 的啟動訊息（`SharedWorkerInit`）帶 worker 的（network scheme 的 worker 用它自己的回應的，local scheme 的用 owner 的，照 Chromium）。
- **dedicated worker 沒有啟動訊息可以帶**（做的時候改的）：它的腳本是 renderer 透過 Browser 的 loader 抓的，回應的 header 本來就到 renderer，Browser 沒有另外送一則「開始」。所以 renderer 照 `Referrer-Policy` 現在的做法自己算：network scheme 的腳本用同一個 parser 解析回應的 header、套同一個上限，local scheme 的拿 owner 的；Browser 在腳本的回應的 head 到的時候算同一份，記在 worker 的 loader 上（`WorkerScriptCheck::check_head`，和 COEP、`Referrer-Policy` 一起），超過上限時讓載入失敗。兩邊對同一份 header 跑同一段程式，結果一樣；不一樣的只有 `blob:` URL 的腳本（Browser 用做出 URL 的文件的，renderer 手上只有 owner 的），記在 `docs/limitations.md`。要兩邊完全一致得加一則訊息或讓腳本的回應帶著 Browser 算好的 policy，等 `worker-src` 那一份（P2）需要時一起看。
- **renderer**：文件和 worker 的 global 各有一份；查的時候從這裡拿。renderer 自己做的文件（子 frame 和 `window.open` 的初始 `about:blank`、`javascript:` URL 的文件）拿做出它的文件的同一份清單。
- **線上的型別**（`protocol::content_security_policy`）：每份 policy 是原文（`BoundedString`，上限是第 4 條的 64 KiB）、是不是 report-only、是不是 `<meta>` 來的、`'self'` 的 scheme、host、port；一份文件的是 `BoundedVec`（32 份）加一個旗標 `and_deny_all`。轉換不會失敗：Browser 已經把文件的 policy 收進上限裡，萬一有一份 enforce 的帶不過去（原文太長、份數太多、`'self'` 的 host 超過 255 bytes），不是漏掉它，而是立起旗標，收的那一側補一份什麼都不准的 policy。不選讓轉換回 `Result`：呼叫的地方（commit、worker 啟動）在上限檢查之後，那個錯誤分支走不到、也測不到；旗標讓「帶不過去」在型別裡有一個安全的結果。
- **解析時的訊息誰說**：Browser 留著的 policy 不帶訊息（`Policy::without_errors`），renderer 再解析一次時有，由它說到 console。理由：訊息的長度沒有上限的保證（一份 64 KiB 的 policy 可以有上千則），Browser 留著要算進每個 frame、loader、history 的記憶體，而它自己不說。
- **`'self'` 是誰**：繼承來的 policy 的 `'self'` 是原本那份文件的 origin（Chromium 的 `self_origin` 存在每一份 policy 上），不是繼承它的文件的。

線上傳每份 policy 的原文（已決定的事項第 2 條）；上限和超過時怎麼辦是第 4 條，誰擁有是第 5 條。

### `<meta>`、Report-Only、`img-src` 和違規（第 3 段）

- **`<meta>`**：
  - 有 `<head>` 祖先（任何一層；三家都是看祖先，不是看是不是 `<head>` 的子節點）、連進文件時算一次，連著的時候 `http-equiv` 或 `content` 改了再算一次（照 `<meta name=referrer>` 的路）。policy 只會加：改了 `content` 是多加一份，原本那份留著（Blink 的 `HttpEquiv::Process` 也是）。shadow tree 裡的、沒有視窗的文件的（`DOMParser`、`<template>`）不算。`Report-Only` 的和 `<head>` 外面的不算，各說一條 console 訊息（Chromium 的文字）；`<meta>` 的 policy 裡的 `frame-ancestors`、`sandbox`、`report-uri` 不算（CSP3）。
  - renderer 自己加進文件的 policy，再告訴 Browser（`DidAddContentSecurityPolicies`，照 `DidUpdateReferrerPolicy`）：Browser 加進那個 frame 的 policy 容器和 loader，之後的繼承（子 frame、`blob:` URL、worker）和 P2 的導覽檢查才看得到。訊息只帶每份 policy 的原文（最多 32 份、每份 64 KiB）和一個「超過了」的旗標；是 enforce、是 `<meta>` 來的、`'self'` 是誰，Browser 照它 commit 的那份文件自己說，renderer 沒有辦法說一份 policy 只是 report-only。原文裡有逗號（不是 parser 切出來的一份）、frame 不是這個 renderer 的，是 bad message。它仍然是 renderer 的宣稱：只能加，加了只會更嚴。
  - **`'self'`**：文件的 URL 的；URL 是 `about:`、`blob:`、`data:` 的文件用它的 origin（Chromium 的 `ParseContentSecurityPolicies` 拿 security origin）。origin 是 opaque 的話沒有 `'self'`，什麼都不合。和另外兩家不一樣的地方：Chromium 對 opaque 的 origin 拿它的 precursor，WebKit 拿 owner 文件的 origin（`Document::initSecurityContext` 的 `updateSourceSelf`），所以 sandboxed 的 `srcdoc` 文件的 `<meta>` 的 `'self'` 在它們是 parent 的 origin，在 machopo 什麼都不合。machopo 的 opaque origin 不記它從哪裡來；不合比合錯安全。WPT 的 `meta/sandbox-iframe.html` 因此不過，記在 `docs/limitations.md`。
  - **超過上限**（已決定的事項第 4 條）：那個 `<meta>` 給的全部不算，換成一份「全部不准」的，一份文件只加一次；renderer 的清單因此最多 33 份。兩邊用同一個函式算（`site::csp::added_by_meta`），清單才會一樣。
- **`img-src`**：
  - **查的地方是文件「要」這個 URL 的時候，在各文件共用的東西之前**（補已決定的事項第 6 條的「送出請求的地方」）：同一個 DOM 的文件共用一份 available images 的清單，只在真的送請求時查的話，另一份文件載過的圖這份文件不用送請求就拿得到。Blink 也是每個 fetcher 在 memory cache 之前查（`ResourceFetcher::RequestResource` 先 `CanRequest`）。所以有三個點、同一個函式：`<img>` 的請求（microtask 裡）、「update the image data」的兩條同步捷徑（清單裡已經有的當場拿、正在載入的當場等：先不出聲地問一次，不准的改走 microtask，在那裡查、說、失敗）、CSS 的背景（style 列出 URL、`FrameView` 向 DOM 要的時候；被拒絕的 `FrameView` 記著，同一份文件同一個 URL 只說一次）。
  - 被擋的圖片：不送請求，和載入失敗一樣是壞掉的圖、發 `error`。DevTools 的 Network 沒有它的紀錄（請求沒有發生）。
  - **轉址**：renderer 收到 `ReceivedRedirect` 時對新的 URL 再查一次（轉過址、不看 path），不准就不送 `FollowRedirect`、送 `CancelResource`，請求以新的 `NetErrorCode::BlockedByCsp`（`ERR_BLOCKED_BY_CSP`）結束：DevTools 的 `Network.loadingFailed` 的 `blockedReason` 是 `csp`，console 不另外寫一條「Failed to load resource」（違規的訊息已經說了）。只對送出請求的那份文件查：同一個 DOM 裡另一份同 origin 的文件在等同一個快取項目時，它的 policy 只查過原本的 URL（`docs/limitations.md`）。
- **違規**：
  - console：照 Chromium 的 `ReportViolationForCheckSource` 的文字（「Loading the image '…' violates the following Content Security Policy directive: "…". The action has been blocked.」，加上 fallback 和 `*` 的兩種附註；超過 1024 字元的 URL 中間省略），enforce 的是 error、report-only 的是 info，來源是 security，走現有的 console 的路，DevTools 的 `Log.entryAdded` 跟著看得到（已決定的事項第 8 條：不做 `Audits.issueAdded`）。轉址被擋時訊息裡的 URL 是轉到的那個（Chromium 也是），只有 DevTools 看得到；頁面看得到的 `blockedURI` 是轉址之前的。
  - 事件：`SecurityPolicyViolationEvent`（`documentURI`、`referrer`、`blockedURI`、`effectiveDirective`、`violatedDirective`、`originalPolicy`、`disposition`、`statusCode`、`sourceFile`、`lineNumber`、`columnNumber`、`sample`），目標是 document（已決定的事項第 7 條：URL 的違規沒有元素；發在元素上的是 inline 的違規，P3），冒泡、composed、不可取消，在自己的 task 裡（排在那張圖的 `error` 前面）。`documentURI` 和 `blockedURI` 照 Chromium 的 `StripURLForUseInReport`：`http`、`https`、`ws`、`wss` 以外的只留 scheme，其餘去掉 fragment 和帳號密碼。`statusCode` 是文件的回應的。
  - **`sourceFile`、`lineNumber`、`columnNumber` 對 URL 的違規是空的和 0**：請求是在 microtask 或算 style 時發出的，那時沒有在跑的 script（Blink 只在有在跑的 script 時填）。WPT 的四個 `securitypolicyviolation-block-*image*` 要的是設 `src` 的那一行 script；wpt.fyi 上（2026-12-19 查）Firefox 過，Chrome、Edge、Safari 不過。要過得在設 `src` 時記下位置、帶到 microtask，放「之後的可能」。
  - worker 裡事件發在它的 global：這一段沒有會在 worker 裡查的請求（worker 不載圖），P2 加 `connect-src` 等的時候接。
  - `originalPolicy` 是那份 policy 的原文，所以原文要留著（不管線上傳什麼）。
  - **解析時的訊息**（`Policy::errors`）：文件 commit 時和 `<meta>` 加 policy 時各說一次，說的是拿到 policy 的那份文件的 renderer（Browser 的那份不留訊息）。

### 測試

- **第 1 段**：`site` 的單元測試（解析、比對、fallback；Chromium 的 `csp_source_unittest.cc`、`csp_source_list_unittest.cc` 的案例照搬）；`frame_ancestors.rs` 現有的測試和 WPT 的 `content-security-policy/frame-ancestors/` 不變。
- **第 2 段**：Browser 的整合測試（真的 renderer）看 frame tree 上每一種繼承的 policy 對不對（`about:blank`、`srcdoc`、`data:`、`blob:`、`javascript:`、history），和超過上限的回應被拒絕；Browser 的單元測試看 commit 的訊息和 shared worker 的啟動訊息帶的 policy、worker 的三種腳本；`protocol` 的上限和來回的測試；renderer、`dom_api`、`dom_js` 的測試看文件和 worker 的 global 拿到的；`shell` 的端到端看 console 的訊息和錯誤頁；`sanity.py boundary`。
- **第 3 段**：`site` 的單元測試（一個請求對每份 policy 的違規、訊息的文字、報告用的 URL、`<meta>` 加的 policy 和上限）；`dom` 的整合測試（共用的清單之前查、兩條捷徑、背景、轉址、違規的每個欄位、沒有視窗的文件）；`dom_js`（`<meta>` 的每一條規則、被擋的圖片沒有送出請求、事件的欄位和目標、report-only、建構子）；`protocol`（`<meta>` 的訊息型別、`BlockedByCsp`）；`renderer`（被擋的背景）；Browser 的整合測試（真的 renderer：`<meta>` 的 policy 到 Browser 的容器和它之後的繼承、轉址不跟、`javascript:` URL 的文件、三種 bad message）；`shell` 的端到端（console 的訊息、`Network.loadingFailed`）；WPT 的 `content-security-policy/` 的 `parsing/`、`meta/`、`inheritance/`、`generic/`、`securitypolicyviolation/`、`img-src/`、`blob/`（只用得到 `img-src` 和 `default-src` 的那些會過，其餘記成預期失敗，P2、P3 再收）。
- 每一段：mutation test。

### 分階段

1. **parser 和比對**：搬出 `net`、補完整；`frame-ancestors` 改用它。行為不變。
2. **policy 帶著走**：policy 容器、`CommitNavigation` 和 worker、繼承、renderer 這一側存起來。還沒有人查，行為不變。
3. **`<meta>`、Report-Only、`img-src`、違規的出口**；收 WPT。

前兩段不改行為，第 3 段做完才看得到 CSP 多了作用。三段都做完了（`progress.md`）。

## 缺點

- 其他的 directive 解析了、帶著走，還沒有人查：到 P2、P3 之前，一份寫了 `script-src` 的 policy 只擋得住圖片。
- 這份留下四處和三家不一樣的行為（`docs/limitations.md`）：header 的值有控制字元時整份 policy 不算（比三家鬆，原因在 HTTP 的 library）；opaque origin 的 `<meta>` 的 `'self'` 什麼都不合、`about:srcdoc` 回上一頁時拿 parent 現在的 policy（都比三家嚴）；URL 的違規沒有來源位置（和 Chrome、Safari 一樣）。
- policy 容器帶了 CSP 之後不是 `Copy`：Browser 裡用到它的地方約 260 處（`web_contents.rs`、`render_process_host.rs`、`frame_tree.rs`、`net` 的 `blob.rs`……）都要看一次。
- `<meta>` 的 policy 在 renderer 和 Browser 各有一份，中間隔一則訊息。

## 理由和其他做法

各條的選項和不選的理由在「已決定的事項」。

## 先例

RFC 0237 的 `details.md` 的「三家的做法」。這份另外讀的（Chromium `a1d1fbe9b7`）：

- **線上的結構**（`services/network/public/mojom/content_security_policy.mojom`）：`ContentSecurityPolicy` 帶 `self_origin`、`raw_directives`（每個 directive 的原文）、`directives`（解析過的來源清單）、`sandbox`、`header`（整份的原文 `header_value`、是不是 report-only、來自 header 還是 `<meta>`）、回報的端點、解析的錯誤。原文和解析過的都傳。
- **`<meta>`**（`core/loader/http_equiv.cc`）：renderer 解析，加進 window 的 CSP，再用 `PolicyContainer::AddContentSecurityPolicies` 告訴 Browser；Browser 那邊就是接在清單後面（`policy_container_host.cc`），不驗證內容。Report-Only 的 `<meta>` 只發訊息。
- **Browser 查到的違規**（`render_frame_host_csp_context.cc`）：`frame-src` 的 `blocked_url` 和來源位置跨源時只留 origin，「to avoid leaking information between potentially separate renderers」。這份用不到，P2 要。

## 已決定的事項

2026-12-18，使用者決定。

1. **這份帶 `img-src` 和 `default-src` 的 fallback**：RFC 0237 的路線圖原本寫 P1 不加新的 directive。理由：歸 P1 的 WPT 目錄大多靠 `img-src` 驗（出現的次數：`parsing/` 54、`generic/` 31、`inheritance/` 24、`securitypolicyviolation/` 23、`meta/` 9），沒有 directive 的話這份的 WPT 跑不出結果，違規的三個出口也沒有人呼叫；圖片的出發點只有一個（`dom_api` 的 `image.rs`，含 CSS 的圖片），轉址 renderer 每一跳都看得到，沒有 nonce 和 inline 的問題。不選不帶：`<meta>`、繼承、事件接錯了要到 P2 才知道。不選再帶 `script-src` 的網址部分：那幾個目錄的 `script-src` 大多是 inline 和 nonce 的（P3），而且 script 有四個出發點。
2. **線上傳原文，兩邊用同一份 parser 各解析一次**：每份 policy 是一個有上限的字串，加上它是 header 還是 `<meta>` 來的、是不是 Report-Only、`'self'` 的 origin。改了 RFC 0237 的第 3 條裡「傳解析過的結構」那一句，其餘不變（parser 只有一份，檢查在哪一邊）。理由：事件的 `originalPolicy` 和報告要整份的原文，原文不管怎樣都要傳（Chromium 的結構是原文和解析過的都帶）；解析過的結構有四層（policy、directive、來源、字串），每一層都要一個上限和「超過了怎麼辦」，原文只有一層；`<meta>` 是 renderer 送給 Browser 的，送結構的話 Browser 要驗它是不是 parser 產得出來的，送原文的話 Browser 自己 parse。Firefox 和 WebKit 也傳原文。代價：renderer 每次 commit 多解析一次；量到的是中位數大小的 policy 0.37 µs、第 90 百分位大小的 1.9 µs、64 KiB 的 0.34 ms（`progress.md` 的「量測」）。不選傳解析過的結構加原文（Chromium）：多一組線上的型別、兩個方向的轉換和一套驗證；Chromium 這樣做的理由推測是它的 parser 在 network service、Blink 用另一套字串型別（推測，原始碼裡沒有讀到寫明的），machopo 都沒有。不選只傳解析過的：`originalPolicy` 做不出來。
3. **型別和 parser 放 `site` 的新模組 `csp`**：Permissions Policy 和 Referrer Policy 的 parser 已經在 `site`，`net`、`browser`、`protocol`、`dom`、`dom_api`、`renderer` 都已經依賴它；照它的 Permissions Policy 模組開 panic 類的 lint。hash 來源解 base64 用 workspace 已經有的 `base64`。不選新的 crate：多一個 crate 要加進依賴的圖和 lint 的清單，同類的 policy 分兩個地方放。不選放 `protocol`：它是線上的型別，不放 parser 和比對。
4. **上限：每份 policy 的原文 64 KiB，一份文件最多 32 份（header 和 `<meta>` 合計）；超過時收緊，不放寬**（第 2 段開始時）：
   - header 來的 enforce 的 policy 超過（太長，或份數超過）：導覽失敗、顯示錯誤頁，和 `frame-ancestors` 擋回應是同一個地方；worker 的 script 的回應也一樣，當成載入失敗。
   - `<meta>` 來的超過：那一份換成「全部不准」的 policy（第 3 段）。
   - Report-Only 的超過：丟掉、console 一條訊息，它本來就不擋東西。
   - 依據：三家的 CSP 程式裡都沒有自己的上限（讀過的檔案裡找不到），header 的由 HTTP 的 header 上限擋著（machopo 用 hyper 的預設：HTTP/1 整個 head 8192 + 4096 × 100 bytes，HTTP/2 的 header list 16 KiB），`<meta>` 的三家都沒有；machopo 跨 process 的每個欄位都要有上限。HTTP Archive 的 Web Almanac 2021 的 Security 一章：CSP 的 header 中位數 75 bytes、第 90 百分位 389 bytes（desktop）、最長的 43,488 bytes，所以 64 KiB；32 份沒有數據，是估的（一個 commit 最壞多帶 2 MiB）。
   - 不選一律換成「全部不准」：一條規則，但 P2、P3 做完之前它只擋得住圖片，頁面壞掉又沒有錯誤頁說明。不選靠 HTTP library 的上限：上限綁在別人的預設值上，`<meta>` 還是要另外定。
5. **policy 容器裡放不可變的共用清單（`Arc<[Policy]>`）**（第 2 段開始時）：`PolicyContainer` 不再是 `Copy`；複製只加計數，`<meta>` 加一份時換一個新的清單。用 `Arc` 的理由：沒有單一的擁有者（frame 的節點、它的每個 loader、`blob:` URL、history 的一筆、worker 都拿著，`blob:` URL 和 history 活得比文件久），loader 的表和 `blob:` 的登記表 IO thread 也讀。不選每次深複製（Chromium 的 `mojo::Clone`；Firefox 的 `InitFromOther` 和 WebKit 的 `copyStateFrom` 是拿原文重新解析，也是各自一份）：每個 loader、每個 `blob:` URL 都複製一份原文和解析的結果。不選容器維持 `Copy`、只放編號、policy 放 Browser 的表：什麼時候釋放要自己管，等於手寫計數，IO thread 讀表要鎖。
6. **抓資源的檢查放在 renderer 送出請求的那一個地方，照請求的 destination 查表**（2026-12-19，第 3 段開始時）：這一段的表只有 `Image` 對 `img-src`，P2 加列；轉址在收到 `ReceivedRedirect` 時再查，不准就取消。三家都是一個地方加轉址再查一次（讀原始碼）：Chromium 的 `BaseFetchContext::CanRequestInternal` 和 `ResourceLoader` 的轉址、Firefox 的 `CSPService::ShouldLoad` 和 `ConsultCSPForRedirect`、WebKit 的 `CachedResourceLoader::allowedByContentSecurityPolicy` 和 `canRequestAfterRedirection`。不選每種元素各自查（`<img>`、CSS 的圖片各寫一次）：出發點一多就會漏，P2 的每個 directive 都要再找一遍。
7. **URL 的違規的事件發在 document**（2026-12-19）：更正這份原本寫的「發在 `<img>` 上」。CSP3 的「create a violation object for request」不設元素，「report a violation」在 target 是 null 時用 global 的 Document；Chromium 的 `csp_directive_list.cc` 對 URL 的違規傳 `element = nullptr`，`ExecutionContextCSPDelegate::DispatchViolationEventInternal` 就發在 document。發在元素上的是 inline 的違規（P3）。Firefox 和 WebKit 這一點沒有讀；WPT 的 `securitypolicyviolation/` 是共同的依據。不選發在元素上：不合規範，WPT 的 `targeting.html` 會不過。
8. **DevTools 的出口只有 console 的訊息**（2026-12-19）：走現有的 `AddMessageToConsole`，`Log.entryAdded` 跟著有。不選另外發 `Audits.issueAdded`（Chromium 兩個都發，`AuditsIssue::CreateContentSecurityPolicyIssue`）：machopo 還沒有 Issues 這條路，為了 CSP 一種開它不值得，放「之後的可能」。

## 待決定

- 沒有。線上的 `'self'` 是 scheme、host、port 三個欄位（parser 吃的那三個）；`report-uri` 的相對 URL 對什麼解析留給 R。

## 之後的可能

- 路線圖的 P2、P3、P4、R。
- DevTools 的 Issues（`Audits.issueAdded` 的 `ContentSecurityPolicyIssueDetails`）：Chromium 每個違規除了 console 的訊息還發一個 issue。
- URL 的違規的來源位置（`sourceFile`、`lineNumber`、`columnNumber`）：在 script 設 `src` 時記下位置，帶到送請求的 microtask。WPT 的四個 `securitypolicyviolation-block-*image*` 靠它，目前只有 Firefox 過。
- opaque origin 記它從哪裡來（Chromium 的 precursor）：sandboxed 的 `srcdoc` 文件的 `<meta>` 的 `'self'` 才能是 parent 的 origin。P4 做 `sandbox` 時一起看。
- 背景圖在 `<meta>` 加 policy 之後重新查：`FrameView` 已經拿到的背景圖，之後的 `<meta>` 不准它了，新套用同一個 URL 的元素仍然畫得出來（`<img>` 每次都查）。
- 值裡有控制字元的 policy header：hyper 把那一行整個丟掉，文件少一份 policy（三個引擎只丟那個 directive）。要 HTTP 的 library 把這種 header 留下來，或至少說出它丟了哪一個，才能照規範或改成「全部不准」；F（`nosniff` 那一份）動 `net` 的回應時一起看。
- `about:srcdoc` 的文件的 policy 記在 history entry 裡：上一頁回去時拿回那時候的，不是 parent 現在的（WPT 的 `inheritance/iframe-srcdoc-history-inheritance.html`）。
- `javascript:` URL 當 iframe 的 `src` 時執行、結果是字串時取代文件（`window.open` 的也是）：`inheritance/` 有十來個 subtest 用它寫出要測的文件，和 CSP 無關。

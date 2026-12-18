# RFC 0238：CSP 的底座

- 開始日期：2026-12-18
- 狀態：👍 已接受：2026-12-18（已決定的事項第 1 到 3 條）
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
5. 違規的三個出口：console、DevTools、`SecurityPolicyViolationEvent`。
6. `img-src` 和 `default-src` 對圖片有作用（請求之前和轉址的每一跳）。

**不在範圍內**：

- `img-src` 以外的抓資源的 directive、`frame-src`、`form-action`（P2）。
- inline、nonce 和 hash 的檢查、`eval`、`base-uri`（P3）。nonce 和 hash 的來源在這份只解析。
- `sandbox` 的 directive（P4）；`report-uri`、`report-to` 的送出（R），這份只解析它們的值。
- Browser 查到的違規交給 renderer 發事件（P2 的 `frame-src` 才用得到）。

要解決的 `docs/limitations.md` 裡的限制：「隔離」的「CSP 只有 `frame-ancestors`」那一條改寫（`<meta>`、Report-Only、`securitypolicyviolation` 有了，directive 多了 `img-src`、`default-src`）；整條要到 P2、P3、P4、R 做完才刪。

## 設計概要

做完之後：

```
Content-Security-Policy: default-src 'self'
```

- 這份文件裡別的 origin 的 `<img>`、CSS 的背景圖不載入；同源的圖片轉址到別的 origin 也不載入。
- 每一張被擋的圖：console 一條訊息（照 Chromium 的文字），`<img>` 上一個 `securitypolicyviolation` 事件（冒泡到 document 和 window）。
- 同一份 policy 放在 `<meta>` 裡，從那個 `<meta>` 之後開始算。
- 用 `Content-Security-Policy-Report-Only` 送時，圖片照樣載入，訊息和事件照發。
- 這份文件的 `about:blank`、`srcdoc` 的 iframe、它做的 `blob:` 文件裡的圖片照同一份 policy。
- 其他的 directive（`script-src`……）解析了、帶著走，還沒有人查。

從改程式的人的角度：

- 要查一個請求合不合 CSP：拿文件（或 worker）的 policy，問「這個 directive、這個 URL、轉過址沒有」，得到每一份不准的 policy；擋不擋看它是不是 Report-Only。P2、P3 的每個 directive 都是這個形狀。

## 詳細設計

### parser 和比對（第 1 段）

從 `crates/net/src/csp.rs` 搬出來、補完整。對應 Chromium 的 `services/network/public/cpp/content_security_policy/`（`content_security_policy.cc`、`csp_source.cc`、`csp_source_list.cc`、`csp_context.cc`）。

- **directive 的名字是固定的一組**（三家共同的 26 個，RFC 0237 的 `details.md`）：不認得的丟掉、重複的留第一個。所以一份 policy 的 directive 數有天然的上限。
- **來源清單**：現有的（`'self'`、`*`、`'none'`、scheme、host）加上 nonce、hash（sha256／384／512，base64 和 base64url）、`'unsafe-inline'`、`'unsafe-eval'`、`'wasm-unsafe-eval'`、`'strict-dynamic'`、`'unsafe-hashes'`、`'report-sample'`；IPv6 的 host。
- **URL 合不合來源**（CSP3 的「Does url match source list in origin with redirect count」）：
  - path：以 `/` 結尾的是前綴，否則完全相等；轉過址的不看 path。
  - scheme：`http` 的來源也收 `https`，`ws` 的收 `wss`（Chromium 的 `MatchScheme`；現有的程式已經是這樣）。`'self'` 對 `ws`／`wss` 的規則、scheme 和 port 要一起升級的規則，第 1 段照規範和 Blink 的 `csp_source.cc` 逐條對。
  - `*` 收 `http`、`https` 和文件自己的 scheme（Chromium 的 `CheckCSPSourceList`），不收 `data:`、`blob:`、`filesystem:`；`ws`／`wss` 在 Chromium 是另一個結果（`AllowedOnlyIfWildcardMatchesWs`），第 1 段對規範和 WPT 的 `connect-src/` 再定。
- **fallback 的鏈**：`img-src` 沒有就看 `default-src`；`script-src-elem` 到 `script-src` 到 `default-src`；`worker-src` 到 `child-src` 到 `script-src` 到 `default-src`；`frame-src` 到 `child-src` 到 `default-src`……照 CSP3 的表。
- **其他 directive 的值**：`sandbox` 的旗標（用現有的 `protocol::sandbox` 的解析）、`report-uri` 的 URL、`report-to` 的名字、`upgrade-insecure-requests` 和 `block-all-mixed-content` 的有無。只解析。
- **`frame-ancestors`**：`net` 的 `frame_ancestors.rs` 改用新的型別。它比的是 origin，沿用現在的規則（規範對它另有一節），測試不變。
- 這一段是 Browser 解析網路來的輸入：開 panic 類的 lint，照 `site::permissions_policy` 的寫法。

### policy 帶著走（第 2 段）

- **Browser**：commit 時從最後的回應解析 CSP（現在 `frame-ancestors` 已經在同一個地方解析，改成解析一次、兩處用），放進文件的 policy 容器。local scheme 的文件照現有的規則繼承：`about:blank` 和 `data:` 拿發起者的、`about:srcdoc` 拿 parent 的、`blob:` 拿做它的文件的、history 回去的用那一筆存的。這些現在 COEP 和 referrer policy 已經在走，CSP 跟著同一個容器。
- **`CommitNavigation`** 帶這份文件的 policy；worker 的建立訊息帶 worker 的（network scheme 的 worker 用它自己的回應的，local scheme 的用 owner 的，照 Chromium）。
- **renderer**：文件和 worker 的 global 各有一份；查的時候從這裡拿。
- **`'self'` 是誰**：繼承來的 policy 的 `'self'` 是原本那份文件的 origin（Chromium 的 `self_origin` 存在每一份 policy 上），不是繼承它的文件的。

線上傳每份 policy 的原文（已決定的事項第 2 條）。超過上限怎麼辦、policy 容器不再是 `Copy` 之後誰擁有，在第 2 段開始時定。

### `<meta>`、Report-Only、`img-src` 和違規（第 3 段）

- **`<meta>`**：在 `<head>` 裡、連進文件時算一次（照 `<meta name=referrer>` 的路：`dom` 記下、`dom_api` 處理）。`Report-Only` 的 `<meta>` 不算（console 一條訊息）；`<meta>` 的 policy 裡的 `frame-ancestors`、`sandbox`、`report-uri` 不算（CSP3）。renderer 自己加進文件的 policy，再告訴 Browser（新訊息，照 `DidUpdateReferrerPolicy`）：Browser 加進那個 frame 的 policy 容器和 loader，之後的繼承和 P2 的導覽檢查才看得到。它是 renderer 的宣稱；只能加 policy，加了只會更嚴。
- **`img-src`**：`<img>` 和 CSS 的圖片在請求送出之前查；renderer 收到 `ReceivedRedirect` 時對新的 URL 再查一次（轉過址、不看 path），不准就不跟、當成載入失敗。
- **違規**：
  - console：照 Chromium 的文字（「Refused to load the image '…' because it violates the following Content Security Policy directive: …」），走現有的 `AddMessageToConsole`，DevTools 跟著看得到。
  - 事件：`SecurityPolicyViolationEvent`（`documentURI`、`referrer`、`blockedURI`、`effectiveDirective`、`violatedDirective`、`originalPolicy`、`disposition`、`statusCode`、`sourceFile`、`lineNumber`、`columnNumber`、`sample`），目標是那個元素（還連在文件上時），否則 document；冒泡、composed。`blockedURI` 是轉址之前的 URL（renderer 本來就知道的那個）。
  - `originalPolicy` 是那份 policy 的原文，所以原文要留著（不管線上傳什麼）。

### 測試

- **第 1 段**：`site` 的單元測試（解析、比對、fallback；Chromium 的 `csp_source_unittest.cc`、`csp_source_list_unittest.cc` 的案例照搬）；`frame_ancestors.rs` 現有的測試和 WPT 的 `content-security-policy/frame-ancestors/` 不變。
- **第 2 段**：Browser 加假的 renderer：每一種繼承（`about:blank`、`srcdoc`、`data:`、`blob:`、history、兩種 worker）commit 時帶的 policy 對不對；`protocol` 的上限的測試；`sanity.py boundary`。
- **第 3 段**：`dom_api`、`dom_js` 對假的 `LoadSink`（被擋的圖片沒有送出請求、轉址不跟、事件的每個欄位）；端到端的 console 訊息；WPT 的 `content-security-policy/` 的 `parsing/`、`meta/`、`inheritance/`、`generic/`、`securitypolicyviolation/`、`img-src/`、`blob/`（只用得到 `img-src` 和 `default-src` 的那些會過，其餘記成預期失敗，P2、P3 再收）。
- 每一段：mutation test。

### 分階段

1. **parser 和比對**：搬出 `net`、補完整；`frame-ancestors` 改用它。行為不變。
2. **policy 帶著走**：policy 容器、`CommitNavigation` 和 worker、繼承、renderer 這一側存起來。還沒有人查，行為不變。
3. **`<meta>`、Report-Only、`img-src`、違規的三個出口**；收 WPT。

每一段可以單獨 merge：前兩段不改行為，第 3 段做完 `main` 上才看得到 CSP 多了作用。

## 缺點

- 前兩段做完時 `main` 上多了一批沒有人用的型別和欄位（到第 3 段才有呼叫的人）。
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
2. **線上傳原文，兩邊用同一份 parser 各解析一次**：每份 policy 是一個有上限的字串，加上它是 header 還是 `<meta>` 來的、是不是 Report-Only、`'self'` 的 origin。改了 RFC 0237 的第 3 條裡「傳解析過的結構」那一句，其餘不變（parser 只有一份，檢查在哪一邊）。理由：事件的 `originalPolicy` 和報告要整份的原文，原文不管怎樣都要傳（Chromium 的結構是原文和解析過的都帶）；解析過的結構有四層（policy、directive、來源、字串），每一層都要一個上限和「超過了怎麼辦」，原文只有一層；`<meta>` 是 renderer 送給 Browser 的，送結構的話 Browser 要驗它是不是 parser 產得出來的，送原文的話 Browser 自己 parse。Firefox 和 WebKit 也傳原文。代價：renderer 每次 commit 多解析一次，第 2 段量。不選傳解析過的結構加原文（Chromium）：多一組線上的型別、兩個方向的轉換和一套驗證；Chromium 這樣做的理由推測是它的 parser 在 network service、Blink 用另一套字串型別（推測，原始碼裡沒有讀到寫明的），machopo 都沒有。不選只傳解析過的：`originalPolicy` 做不出來。
3. **型別和 parser 放 `site` 的新模組 `csp`**：Permissions Policy 和 Referrer Policy 的 parser 已經在 `site`，`net`、`browser`、`protocol`、`dom`、`dom_api`、`renderer` 都已經依賴它；照它的 Permissions Policy 模組開 panic 類的 lint。hash 來源解 base64 用 workspace 已經有的 `base64`。不選新的 crate：多一個 crate 要加進依賴的圖和 lint 的清單，同類的 policy 分兩個地方放。不選放 `protocol`：它是線上的型別，不放 parser 和比對。

## 待決定

- 第 2 段開始時：policy 的份數和每份的長度的上限、超過時怎麼辦（丟掉一份 policy 等於放寬，不行）；policy 容器不再是 `Copy` 之後誰擁有。
- 第 1 段沒有要先定的：和規範不一樣的地方照 Chromium（`frame-ancestors` 那時的做法），逐條寫進這份。

## 之後的可能

- 路線圖的 P2、P3、P4、R。
- CSP 的解析錯誤的 console 訊息做到和 Chromium 逐條一樣（這份只做不認得的 directive 和來源、`<meta>` 裡不算的那幾個）。

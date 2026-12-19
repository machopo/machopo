# RFC 0239：CSP 抓資源的 directive

- 開始日期：2026-12-19
- 狀態：✅ 已完成：2026-12-19（已決定的事項第 1 到 11 條；四段都完成）
- 進度：[`progress.md`](progress.md)
- 路線圖：RFC 0237 的 P2（`../0237-csp-and-web-security-roadmap/roadmap.md`）
- 細節：[`details.md`](details.md)（每一種請求從哪裡送出、轉址誰跟、三家的做法和讀了哪些檔案、WPT）

## 摘要

RFC 0238 做完時，一份文件的 CSP 只擋得住圖片。這份把其餘抓資源的 directive 接上：`script-src`（`-elem`）、`style-src`（`-elem`）、`font-src`、`connect-src`、`worker-src`，文件裡的和 worker 裡的請求都算，請求之前和轉址的每一跳都查；以及 Browser 查的 `frame-src`、`child-src`、`form-action`。`media-src`、`object-src`、`manifest-src` 只解析（沒有對應的元素）。

renderer 在請求送出之前查，轉址它自己跟的也由它查；轉址是 Browser 自己跟的（同步 XHR、`EventSource`、worker 的主腳本、放手之後的 keepalive）和導覽由 Browser 用它那一份 policy 查，查到的違規送回 renderer 發事件。（已決定第 2 條。）

## 動機

RFC 0237 的「動機」。RFC 0238 留下的狀態：policy 解析了、帶著走、繼承都對，但只有 `img-src` 和 `frame-ancestors` 有人查；一份寫了 `script-src 'self'` 的 policy 什麼 script 都擋不住。

目標：

1. 文件送出的每一種子資源請求在送出之前照它的 directive 查：script（classic、module 和它 import 的、`modulepreload`）、stylesheet、字型、`fetch()`、XHR、`sendBeacon`、`EventSource`、`WebSocket`。
2. worker 裡的請求照 worker 自己的 policy 查：`importScripts`、`import()`、`fetch()`、XHR、`EventSource`、`WebSocket`、巢狀的 worker；違規的事件發在 worker 的 global。module worker 的靜態 import 照建立者的 `worker-src` 查，違規回建立者（已決定第 6 條；原本寫成「module 的 import 照 worker 自己的」，第 3 段開始時照規範和 WPT 改）。
3. `new Worker`、`new SharedWorker` 照建立者的 `worker-src` 查。
4. 轉址的每一跳都查，不准的不跟：不管那一跳是 renderer 跟的還是 Browser 跟的。
5. 子 frame 的導覽照 parent 的 `frame-src`（fallback 到 `child-src`、`default-src`）查，表單的送出照發起者的 `form-action` 查：開始和轉址的每一跳（已決定第 11 條：回應不再查）。
6. 每個違規都有 RFC 0238 的兩個出口（console、`securitypolicyviolation`），Browser 查到的也有。

**不在範圍內**：

- inline 的 script 和 style、事件屬性、`javascript:` URL、`eval`、hash、`'unsafe-hashes'`、nonce 的隱藏、`base-uri`（P3）。
- `sandbox`（P4）、送出去的報告（R）、`upgrade-insecure-requests`（X）、SRI（I；所以 `script-src` 用 `integrity` 的 hash 放行外部 script 的那一條也不在這份）。
- service worker（machopo 沒有）、`<link rel=preload>`／`prefetch`（沒有）、`@import`（`css` 丟掉）、favicon（Browser 自己抓，不經過文件）。

要解決的 `docs/limitations.md` 裡的限制：「隔離」的「CSP 只有 `frame-ancestors`、`img-src` 和 `default-src` 對圖片的 fallback」那一條改寫（directive 多了這份的；剩下 inline、`eval`、`sandbox`、報告）；它底下「轉址後的 URL 只對送出請求的那份文件的 policy 查」和「worker 裡沒有這個事件」兩個子項，後者刪掉。

## 設計概要

做完之後：

```
Content-Security-Policy: default-src 'self'; connect-src https://api.example
```

- 別的 origin 的 `<script src>`、`<link rel=stylesheet>`、`@font-face` 的字型不載入；`fetch()`、XHR、`EventSource`、`WebSocket`、`sendBeacon` 只能連 `https://api.example`。
- 同源的請求轉址到不准的地方：不跟，請求失敗。
- 這份文件開的 worker 的腳本要合 `worker-src`（這裡 fallback 到 `default-src`）；worker 裡的 `fetch()`、`importScripts` 照 worker 自己的 policy（network 的腳本用它的回應的，local scheme 的用建立者的）。
- `<iframe src>` 指到別的 origin：不載入，iframe 裡是錯誤頁。表單送到不准的地方：不送。
- 每一個被擋的請求：console 一條訊息、文件（或 worker 的 global）上一個 `securitypolicyviolation`。

從改程式的人的角度：

- 新增一種請求時，在它送出的地方問一次「這個 context、這種請求、這個 URL」，表在 `site::csp`（一列一種請求對一個 directive）。轉址不用另外接：renderer 跟的走 `ReceivedRedirect` 的同一個檢查，Browser 跟的走 Browser 的同一個檢查。

## 詳細設計

### 一個請求問哪個 directive

`site::csp::RequestDestination`（RFC 0238 只有 `Image`）一列一種請求，導覽是另一個型別 `NavigationCheck`（`frame-src`、`form-action`），對應 CSP3 的「Get the effective directive for request」：

| 請求 | directive（之後的 fallback 照 CSP3 的鏈） |
| --- | --- |
| `<script src>`、module 和它 import 的、`modulepreload`、`importScripts` | `script-src-elem` |
| `<link rel=stylesheet>` | `style-src-elem` |
| `@font-face` 的字型 | `font-src` |
| `fetch()`、XHR、`sendBeacon`、`EventSource`、`WebSocket` | `connect-src` |
| `new Worker`、`new SharedWorker` 的腳本、module worker 的靜態 import | `worker-src` |
| 子 frame 的導覽 | `frame-src` |
| 表單的送出 | `form-action`（沒有 fallback） |
| 圖片（已有） | `img-src` |

`protocol::network::RequestDestination` 不加新的種類：沒有 media、`<object>`、manifest 的請求。`media-src`、`object-src`、`manifest-src` 解析了、帶著走，沒有人問。

### renderer：請求送出之前

照 RFC 0238 的第 6 條和它第 3 段補的那一句：查的地方是 context「要」這個 URL 的時候，在幾份文件共用的東西（圖片清單、同 origin 的文件共用的字型快取）之前。module map 一個 realm 一份，照規範在它之後查（Chromium 也是）：map 裡已經有的 module 不再查，沒有的送出之前查，被擋的和其他抓不到的一樣離開 map。一個函式（`dom` 的 `csp_allows_request`），每種請求在它送出的地方呼叫一次；清單在 `details.md` 的「每一種請求從哪裡送出」。它吃一個 `CspContext`：文件或 worker 的 global（兩者都有一份 policy 清單和一個發事件的目標）。

被擋的請求照各自的規範失敗，和網路錯誤一樣：script 和 stylesheet 的元素發 `error`；字型那一個 `src` 當成載入失敗、試下一個；`fetch()` 的 promise 以 `TypeError` reject；XHR 是網路錯誤；`EventSource` 發 `error` 並關閉、不重連；`WebSocket` 發 `error` 和 `close`（1006）；`sendBeacon` 不送、回傳 `true`（Chromium 的 `SendBeaconCommon`：當成網路失敗）。

失敗都走那一種請求原本的失敗的路，在另一個 task 裡（和 Blink 一樣是非同步的）：script 和 stylesheet 照樣拿一個請求的編號、記成送出了（`SentScript`、`SentSheet`），renderer 在那個編號上排一個 `ERR_BLOCKED_BY_CSP` 的回應（`LoadSink::refuse_subresource`）；`fetch()`、XHR、beacon 在 DOM 的佇列裡排成 `FetchHostRequest::Refused`，renderer 回網路錯誤；`EventSource`、`WebSocket` 各一個 `Refused` 的命令；同步的 XHR 在等之前查，不准的直接是網路錯誤。

字型在 layout 和 canvas 裡挑 face 的時候才知道要哪個 URL，那裡沒有 `Cx`：renderer 的字型的 store 記著每份文件的 policy（view 每次 style 時更新），在查同 origin 的文件共用的快取之前查，違規留著，renderer 在送出字型的請求時交給文件。

`'self'` 照 CSP3 給它的規則比（Blink 的 `CSPSourceMatchesAsSelf`），不再當成一個普通的來源（network service 的 `CheckCSPSource`）：RFC 0238 選了 network service 的比對，把 `'self'` 對 `ws`、`wss` 留給這份對 WPT 再定。兩者只在 `ws`、`wss` 和 `http`、`https` 交叉時不一樣，`http` 的頁面的 `connect-src 'self'` 要收同 host、同 port 的 `ws` 和 `wss`（WPT 的 `connect-src-websocket-self.sub.html`），`https` 的也收 `wss`。其他來源照舊是 network service 的比對。Browser 比的都是文件的 origin 和導覽的 URL，碰不到 socket，同一個函式兩邊都對。

classic script 的 `import()` 帶的 nonce 和 parser 的標記放在它的 host-defined options 裡（Blink 的 `ReferrerScriptInfo`），在那個 script 開始跑時從元素讀（規範是 prepare 時的 fetch options；兩者之間改了 `nonce` 屬性才有差別，記在 `docs/limitations.md`）。

**nonce 和 `'strict-dynamic'`**（已決定第 1 條）：`script-src`、`style-src` 對外部的 script 和 stylesheet 的檢查不只是 URL：元素的 `nonce` 合 policy 的 nonce 就准；`'strict-dynamic'` 在的時候 host 和 scheme 的來源不算，不是 parser 插入的 script 就准。

### 轉址

- **renderer 跟的**（文件和 worker 的非同步請求，每一跳收到 `ReceivedRedirect`）：RFC 0238 的 `did_receive_redirect` 只認圖片，這份改成照請求送出時記下的種類和 context 查。worker thread 的三個自己回 `FollowRedirect` 的地方接同一個檢查。
- **Browser 跟的**（已決定第 2 條）：main thread 的同步 XHR、`EventSource`、dedicated 和 shared worker 的主腳本、client 走了之後的 keepalive。Browser 在跟之前用那個請求的 context 的 policy 查（文件的在 loader 的 policy 容器，RFC 0238 已經讓它跟著 `<meta>` 更新；worker 的 Browser 也有一份），不准就讓載入以 `ERR_BLOCKED_BY_CSP` 結束。

### Browser 查的導覽

- `frame-src`：子 frame 的導覽，對 parent 的 policy（導覽開始時的那一份，Chromium 的 `NavigationPolicyContainerBuilder` 也是開始時複製）；同一份文件裡的不查，Browser 自己做的頁面（`about:blank`、`about:srcdoc`，頁面能導覽到的 `about:` 只有這兩個）也不查（Chromium 不查 `about:`）。兩個點：開始和每一跳轉址（已決定第 11 條）。不准的以 `ERR_BLOCKED_BY_CSP` 失敗、commit 錯誤頁，iframe 照樣發 `load`。
- `form-action`：對發起者的 policy（導覽開始時的那一份；別的分頁的發起者的從 `InitiatorState`）；開始和每一跳轉址（已決定第 7 條）。不准的導覽停下，不 commit 錯誤頁（Chromium 用 `ERR_ABORTED`）：和 204、205 同一條路（`abort_navigation`，embedder 收到 `ContentsEvent::NavigationAborted`）。兩者都不准時 `frame-src` 的贏（Chromium 的順序）。Browser 從 `BeginNavigation` 和 `CreateNewWindow` 的 `form_submission` 知道「這是表單送出的」（已決定第 8 條）。action 是 `javascript:` 的不會到 Browser，renderer 在送出表單之前查。
- 兩者在導覽開始時算好（`NavigationRequest` 的 `csp`：哪個檢查、policy 的 `Arc`、收違規的文件的 origin、告訴誰），轉址時用同一份。

### Browser 查到的違規

送回 renderer，由它寫 console、發事件（Chromium 的 `RenderFrameHostCSPContext`）。已決定第 4、5 條：Browser 用同一個函式做出整個違規，跟著那個請求自己的訊息送回發出它的那一方：同步 XHR 的在它的回答裡，renderer 在呼叫回傳之前說；非同步的是一則照 `request_id` 送的載入的訊息，排在載入失敗之前，請求已經不在就丟。report-only 的：同步的跟著回答，非同步的在轉址的當下，載入照樣繼續。console 寫轉址到的 URL，事件的 `blockedURI` 是第一個請求的 URL。導覽的違規（已決定第 9、10 條）以 frame 為對象送給 parent 或發起者的 renderer（`RendererMsg::FrameContentSecurityPolicyViolations`），那份文件已經換掉就不送（frame tree 的節點記著第幾份文件，每次 commit 加一）；`frame-src` 的被擋的 URL 是轉址後的，和 parent 不同源時只留 origin，事件的 `blockedURI` 照 Blink 的 `StripURLForUseInReport` 是 origin 的序列化（沒有結尾的 `/`）。

### 測試

- `site`：表的每一列、nonce 和 `'strict-dynamic'`。
- `dom`、`dom_js`：每一種請求被擋時沒有送出、照各自的方式失敗、事件的欄位；worker 裡的事件發在 global。
- `renderer`：轉址的檢查照請求的種類；worker thread 的三條路。
- `browser`：Browser 跟的轉址、`frame-src` 的兩個點、`form-action`（GET、POST、別的 process 的 frame、新分頁）、違規送回 renderer 和文件換過時不送（真的 renderer 的端到端和單元測試）；renderer 多送的欄位和訊息跑 `python3 scripts/test.py browser fuzz`。
- `shell` 的端到端：console 的訊息、DevTools 的 `Network.loadingFailed`。
- WPT：`content-security-policy/` 的 `connect-src/`、`font-src/`、`default-src/`、`worker-src/`、`child-src/`、`frame-src/`、`form-action/`、`navigation/`、`inside-worker/`、`gen/`、`svg/`、`resource-hints/`、`media-src/`、`object-src/`，和 `script-src/`、`style-src/` 裡只靠 URL 和 nonce 的；RFC 0238 收的七個目錄裡預期失敗的重新看一次。
- 每一段：mutation test。

### 分階段

已決定第 3 條。

1. **文件裡的子資源**：表、`script-src-elem`（含 nonce 和 `'strict-dynamic'`）、`style-src-elem`、`font-src`、`connect-src`，請求之前和 renderer 跟的轉址。
2. **Browser 跟的轉址，和違規送回 renderer**：Browser 的檢查和違規的訊息；文件的同步 XHR、`EventSource`、放手的 keepalive。
3. **worker**：`worker-src`（請求之前在建立者那邊，主腳本的轉址在 Browser）、worker 裡的請求（worker thread 跟的轉址，和 worker 裡 `EventSource` 的、Browser 跟的）、事件發在 worker 的 global（Browser 送回來的也是）。
4. **導覽**：`frame-src`、`child-src`、`form-action`；收 WPT；收尾。

## 缺點

- Browser 多一個地方要懂「哪種請求問哪個 directive」（同一張表，在 `site`）。
- P3 之前，`script-src` 擋得住外部的 script，擋不住 inline 的和 `eval`：一份 `script-src 'self'` 的 policy 看起來有作用，其實 inline 還是能跑。

## 理由和其他做法

定了的在「已決定的事項」（選了什麼、不選什麼、為什麼）；每一段開始前要定的列在「待決定」。

## 先例

`details.md` 的「三家的做法」。和這份的決定有關的：

- **nonce 和 URL 是同一個函式**：三家都把 nonce（Blink 和 Firefox 還有「是不是 parser 插入的」）當成檢查一個請求的參數，不是另一道檢查。
- **轉址誰查**：Chromium 的 renderer 每一跳都看得到（同步的載入也是，等著的那條 thread 自己處理轉址），只有 renderer 走了之後的 keepalive 由 Browser 查 `connect-src`、不回報；worker 的主腳本的轉址不查 CSP。Firefox 的轉址都回到 content process 查，parent 只查文件的載入。WebKit 的 Network process 用 WebContent 送來的 policy 的 header 對一部分種類（worker、`importScripts`、空 destination）的請求和轉址查，違規送回 WebContent。
- **導覽**：Chromium 的 `frame-src` 和 `form-action` 在 Browser（`javascript:` 的 `form-action` 在 Blink），開始、轉址、回應三個點（回應只查 `frame-src`）；Firefox 的 `frame-src` 在 parent（`DocumentLoadListener` 的 channel，違規照 inner window id 送回嵌入它的文件），`form-action` 在 content process、只在送出前查；WebKit 都在 WebContent，開始和轉址。

## 已決定的事項

沿用的：RFC 0237 的第 3 條（子資源的檢查在 renderer，`frame-src`、`child-src`、`form-action` 在 Browser）；RFC 0238 的第 6 條（照請求的種類查一張表，查在請求送出的地方）、第 7 條（URL 的違規發在文件）、第 8 條（DevTools 的出口只有 console）。

1. **外部 script 和 stylesheet 的 nonce 和 `'strict-dynamic'` 在這份做**（2026-12-19）。元素的 `nonce` 和「是不是 parser 插入的」跟著請求一起問；inline、hash、`'unsafe-hashes'`、nonce 的隱藏留在 P3（`nonce` 這份讀 content attribute，P3 改成讀內部的 slot）。
   - 為什麼：CSP3 的「script directives pre-request check」是一個函式，依序是 nonce 合就准、`integrity` 的 hash 合就准、有 `'strict-dynamic'` 時不是 parser 插入的就准（而且 host 和 scheme 的來源不算）、最後才比 URL；三家也都是一個函式吃 URL 和 nonce（Blink 的 `CSPDirectiveListAllowFromSource`、Firefox 的 `permitsInternal`、WebKit 的 `allowScriptFromSource`）。路線圖把「網址的部分」歸 P2、nonce 歸 P3，切在這個函式的中間。
   - 不選「只比 URL，nonce 和 `'strict-dynamic'` 當成不存在」（路線圖原本的切法）：P3 之前兩種錯都有。`script-src 'nonce-x'` 擋掉所有外部 script（太嚴）；`script-src 'nonce-x' 'strict-dynamic' https:` 放行所有 `https:` 的 script（太鬆）。
   - 不選「`script-src` 和 `style-src` 整個搬到 P3」：這份做完時 script 還是完全不擋；`worker-src` 的 fallback 鏈和 `importScripts` 都要 `script-src`，切不乾淨。

2. **Browser 自己跟的轉址由 Browser 查，違規送回 renderer**（2026-12-19）：誰跟誰查。四種請求的轉址 renderer 看不到每一跳（`details.md` 的「轉址誰跟」）：main thread 的同步 XHR、`EventSource`、dedicated 和 shared worker 的主腳本、client 走了之後的 keepalive。Browser 在跟之前用那個請求的 context 的 policy 查（`site::csp` 的同一張表，用到 `connect-src` 和 `worker-src` 兩列）；`EventSource` 和 worker 的主腳本現在是 `net` 自己跟、不告訴任何人，改成跟之前問得到；放手的 keepalive 的 policy 在放手時交給 `net`，它的違規沒有對象可以回報，不報（Chromium 也不報）。
   - 為什麼：規則一句話（renderer 查請求和它跟的轉址，Browser 查它跟的轉址），四種走同一個函式，載入的流程不動。放手的 keepalive 和 shared worker 的主腳本（抓的時候還沒有 worker thread，建立者可能在別的 process）本來就只能在 Browser 查；違規送回 renderer 的訊息 `frame-src` 本來就要。policy Browser 都已經有。WebKit 的 Network process 是這個做法（`NetworkLoadChecker`，違規用 `enqueueSecurityPolicyViolationEvent` 送回 WebContent）。
   - 不選「盡量改成 renderer 每一跳都看得到」（Chromium 和 Firefox 的方向：同步 XHR 改成一跳一次 sync call，`EventSource` 等 renderer 回 `FollowRedirect`，dedicated worker 的主腳本由等著它的 worker thread 用建立者的 policy 查）：Browser 的檢查和違規的訊息一樣都要有，另外三種各要改一條載入的路，規則變成兩句。好處只有違規在 renderer 當場就有。
   - 和 Chromium 不一樣的地方：worker 的主腳本的轉址會查（照規範；Chromium 在 Browser 抓的那條路上不查；WPT 的 `worker-src/` 沒有測這個）。
   - WPT 的 `connect-src/` 裡同步 XHR 和 `EventSource` 的 `redirect-to-blocked` 會等 `securitypolicyviolation`：違規要回得到文件。

3. **分四段，順序是文件的子資源、Browser 跟的轉址、worker、導覽**（2026-12-19；「分階段」）。每一段做完 `main` 上的行為都是完整的一塊；違規送回 renderer 的訊息在第 2 段先給文件用，第 3 段加上 worker 這個對象，第 4 段的導覽另有以 frame 為對象的一則（第 9 條）。
   - 不選「導覽提到第 2 段」：違規的訊息的形狀要先照 `frame-src` 定（它有跨源時把 URL 砍到只剩 origin 的規則），再回頭給轉址用。
   - 不選「三段，Browser 跟的轉址併進第 1 段」：第 1 段會同時動 renderer 的每個請求的出發點和 Browser 的載入，還加一則跨 process 的訊息，審核和 mutation test 的範圍大。

4. **Browser 查到的違規整個做好，跟著那個請求自己的訊息送回發出它的那一方**（2026-12-19；第 2 段開始時，同一天改了送法）。Browser 用 `site::csp::violations_of_request` 做出每一個 `Violation`（effective directive、policy 的文字、disposition、第一個請求的 URL、console 的字）。同步 XHR 的放在它唯一的回答（`SyncResourceResponse`）裡，renderer 在呼叫回傳之前說；非同步的（`EventSource`，第 3 段 worker 的載入）是一則載入的訊息，照 `request_id`（和 `worker`）和 `ReceivedRedirect` 走同一條路，排在載入失敗之前，renderer 交給發出請求的那一方，它再交給 `Dom::report_csp_violations`（第 1 段給字型做的），寫 console、發 `securitypolicyviolation`；請求已經不在就丟。report-only 的：同步的跟著回答，非同步的在轉址的當下，載入照樣繼續。
   - 為什麼：兩邊用同一個函式，字和欄位不會不一樣；違規只落在發出請求的那一方（規範把違規報在請求的 client 上；Chromium 綁在那份文件的 context 上：`OutsideContextCSPViolationReporter::ReportCSPViolation` 的 `CSPViolation` 裡有 Browser 做好的 console 訊息、被擋的 URL、policy 的文字和 disposition）。同步 XHR 的違規在拋出 `NetworkError` 之前說，console 的順序和 Chrome 一樣。WebKit 的 Network process 對 frame 送 `AddConsoleMessage`（字在 Network process 做好）和 `EnqueueSecurityPolicyViolationEvent`（整個事件的 init）。Firefox 的轉址都在 content process 查，沒有這則訊息。
   - 原本定的是「一則訊息帶著請求的文件的 loader 編號，renderer 照 loader 找文件」：實作前發現 loader 編號不是一份文件一個。Browser 沒有 commit 的文件借用別人的（renderer 的 `loader_of`）：子 frame 一開始的 `about:blank` 用 parent 的（兩份同時都在，違規會發到 parent），`javascript:` URL 的文件用同一個 frame 前一份的。照請求送，renderer 一定找得到發出它的人，也不用另外判斷文件換了沒有；同步 XHR 原本要記成限制的 console 順序也沒有了。
   - 第 4 段的導覽不是 parent 發出的載入，送法是第 9 條（以 frame 為對象，parent 的 loader 一樣是共用的）。
   - 不選「只送第幾個 policy、哪個 directive、轉址到哪，renderer 用自己的 policy 重算」：訊息小、policy 的文字不過界，但 renderer 要找得到請求的 metadata（同步 XHR 沒有記在 `sent_request`），renderer 的 policy 可能比 Browser 的新（`<meta>` 剛加的），兩邊算出來的可能不一樣；第 3、4 段的對象也要再想一次。
   - 還在的差異：Browser 用 loader 的 policy 查（第 2 條），借用 loader 的文件查的是借出的那份的；子 frame 的 `about:blank` 繼承了一份一樣的，之後任何一邊用 `<meta>` 再加才會不同。`<meta>` 剛加的 policy 由 UI thread 更新 Browser 那一份，請求在 IO thread 上開始，第 2 段實作時發現兩者沒有先後：在那之前就到了轉址的請求查不到它。要完全一樣得讓 renderer 把文件的 policy 跟著請求送上來（改第 2 條、每個請求多帶一份；WebKit 的 Network process 是這樣拿到的），不做；兩者都記成限制。

5. **console 寫轉址到的 URL，事件的 `blockedURI` 是第一個請求的 URL**（2026-12-19；第 2 段開始時）。`blockedURI` 照 CSP3 的「create a violation object for request」用 request 的 url，不用 current url（第 1 段也是）。console 的字和第 1 段 renderer 跟的轉址一樣，寫轉址到的那個。
   - 為什麼：同一種請求不因為是誰跟的就說得不一樣，也和 Chrome 的字一樣（Chrome 的 renderer 自己跟這些轉址，每一跳都看得到）。renderer 本來看不到的只有 `EventSource` 的中間的那幾跳；同步 XHR 的每一跳本來就跟著回答回來。
   - 不選「console 也寫第一個請求的 URL」：比較保守，但和 renderer 跟的轉址、和 Chrome 都不一樣，擋的又是同一個 process 本來就看得到（Chromium 的 renderer 也看得到）的東西。
   - `frame-src` 跨源時只留 origin（Chromium 的 `SanitizeDataForUseInCspViolation`）是對另一個文件的 URL，見第 10 條。

6. **module worker 的靜態 import 照建立者的 policy 的 `worker-src` 查，違規都回建立者**（2026-12-19；第 3 段做到一半時）。dedicated worker：worker thread 帶著建立者的 policy，請求之前和它跟的每一跳都用它查，違規和主腳本的轉址的走同一條路回建立者（建立者是 worker 的話，回它的 thread）。shared worker：`SharedWorkerInit` 多帶建立者的 policy（Browser 有，建立者的 loader 的），worker 的 renderer 照樣查，違規送一則新的訊息給 Browser，Browser 確認送的是 host 那個 worker 的 renderer 之後，轉給還在等連線的建立者（和主腳本的轉址同一則 `SharedWorkerContentSecurityPolicyViolations`）。`import()` 和它的 graph 照 worker 自己的 policy 的 `script-src-elem`。
   - 為什麼：規範的「fetch a module worker script graph」用 outside settings（建立者的）抓 graph 裡的每一個 module，destination 是 `worker`／`sharedworker`。WPT 的 `workers/modules/dedicated-worker-import-csp.html` 和 `shared-worker-import-csp.html` 把 static 的 policy 設在 window 上（dynamic 的設在 worker 的腳本上）。Chromium 的 dedicated worker 從原始碼確認是這樣：`DedicatedWorker::CreateGlobalScopeCreationParams` 把建立者的 policy 當成 outside 的，`CreateOutsideSettingsFetcher` 用它查，`OutsideSettingsCSPDelegate` 的 console 寫在 worker、違規交給綁在建立者上的 `OutsideSettingsCSPViolationReporter`。shared worker 的 `WebSharedWorkerImpl` 也傳一份 outside 的 policy（呼叫端給的是誰的沒有讀到）。WebKit（`WorkerModuleScriptLoader::load` 照 destination 選 `worker-src` 或 `script-src`，用的是哪個 context 的 policy 沒有讀到）和 Firefox（`TYPE_INTERNAL_WORKER_STATIC_MODULE`，查誰的 CSP 在讀到的檔案之外）沒有確認。
   - 不選「shared worker 的違規只印在 worker 的 console」：少一則跨 process 的訊息，但建立者收不到 `securitypolicyviolation`；WPT 只看擋了沒有，兩者通過的一樣。
   - 不選「照 worker 自己的 policy」：不用帶建立者的，但 WPT 的 static 測試照規範會失敗，和規範、Chromium 都不同。

7. **`form-action` 由 Browser 在導覽開始和每一跳轉址時查，`javascript:` 的 action 由 renderer 在送出表單之前查**（2026-12-19；第 4 段開始時）。Browser 用發起者在導覽開始時的 policy（同一個分頁的在 frame tree，別的分頁的在 `InitiatorState`）；被擋的導覽取消、不 commit 錯誤頁。`javascript:` 的導覽不經過 Browser。
   - 為什麼：和第 2 條「導覽由 Browser 查」同一句話；轉址不管表單送到哪個 frame 都查得到（WPT 的 `form-action-src-redirect-blocked`）。Chromium 一樣：`NavigationRequest::CheckCSPDirectives` 在 `is_form_submission` 時對發起者的 policy 查，開始和轉址，不准是 `ERR_ABORTED`（`MaybeCancelFailedNavigation` 不 commit）；Blink 的 `HTMLFormElement::ScheduleFormSubmission` 只查 `javascript:` 的（註解：其他的 scheme 在 Browser 查）。
   - 不選「renderer 在送出前查第一個 URL，Browser 只查轉址」：被擋時違規就在本地，但同一個 directive 分兩個地方查，Browser 照樣要有標記和送回違規的路。Firefox（`HTMLFormSubmission::GetFromForm`）和 WebKit（`FrameLoader::submitForm`）在 renderer 那一側查送出前的。
   - 不選「只在 renderer 查，不查轉址」（Firefox 讀到的程式裡轉址不查 `form-action`）：和規範不同，WPT 的 `redirect-blocked` 失敗。

8. **`BeginNavigation` 和 `CreateNewWindow` 帶 `form_submission`（Chromium 的 `is_form_submission`），GET 和 POST 的表單都設**（2026-12-19；第 4 段開始時）。`dom::FrameNavigation::To` 也帶，讓 GET 的表單一路帶到 Browser。它是 renderer 的宣稱：說謊只會讓它自己的文件的 `form-action` 不被查，而能說謊的 renderer 本來就能不經過表單直接導覽。
   - 為什麼：Chromium 的 `BeginNavigationParams::is_form_submission` 和 `CreateNewWindowParams::is_form_submission`，Blink 的 `FormSubmission::Create` 對 GET 和 POST 都 `SetFormSubmission(true)`，往 remote frame 的 `RemoteFrame::Navigate` 也照表單設。
   - 不選「照有沒有 `post_data` 判斷」：GET 的表單漏掉，WPT 的 `form-action-src-get-blocked` 失敗。
   - 不選「新的 `BeginNavigationKind::Form`」：型別上分得清楚，但 `To` 在 Browser 的導覽裡到處用到、`CreateNewWindow` 還是要另外加，和 Chromium 的欄位也對不上。
   - 還在的差異：Browser 自己發起的重新載入、上一頁和下一頁重送 `POST` 時不查（使用者的動作，不是頁面送出的表單）；Chromium 對 renderer 發起的重送設標記，Browser 發起的沒有讀到。

9. **導覽的違規以 frame 為對象送給 parent 或發起者的 renderer，交給那個 frame 現在的文件，文件換過就不送**（2026-12-19；第 4 段開始時）。一則新的訊息帶 frame 的 token 和違規，renderer 交給那個 frame 的文件的 `Dom::report_csp_violations`。Browser 的 frame tree 每個節點記「第幾份文件」（每次 commit 加一，renderer 自己 commit 的也算；`last_committed_navigation_id` 不算 renderer 自己 commit 的），導覽開始時記下 parent 和發起者的，送的時候不一樣就不送（照樣擋）。發起者在別的分頁的（`target=_blank` 的表單），照它的 renderer 和 frame 送，不比文件。
   - 為什麼：`frame-src` 的 parent 和 `form-action` 的發起者都不一定是發出 `BeginNavigation` 的那一方：子 frame 自己導覽、上一頁和下一頁（沒有 `BeginNavigation`）、跨 process 的 parent、送到別的 frame 的表單。Chromium 的 `RenderFrameHostCSPContext` 送 `ReportCSPViolation` 給那個 frame，發起的文件用 `DocumentToken` 找，走了就不報（註解：不要在錯的文件發事件）；Firefox 的 parent 照 inner window id 送 `SendDispatchSecurityPolicyViolation`。
   - 不選「只跟著導覽的回覆送給發出 `BeginNavigation` 的那一方」：上面那幾種收不到事件。
   - 不選「只寫 console，不發事件」（`frame-ancestors` 現在的做法）：WPT 的 `frame-src-blocked` 和 `form-action/` 等事件。
   - 還在的差異：和 Chromium 一樣，Browser 送出 commit、還沒聽到它 commit 的期間，Browser 還當舊的文件在，違規會到新的文件；別的分頁的發起者不比文件（要經過 embedder 找那個分頁）。

10. **`frame-src` 的被擋的 URL 是轉址後的，和 parent 不同源時只留 origin；`form-action` 的是轉址前的、整個**（2026-12-19；第 4 段開始時）。其他照第 5 條。
    - 為什麼：轉址後的 URL 是 parent 本來不知道的，送進它的 process 只留 origin（Chromium 的 `SanitizeDataForUseInCspViolation` 只砍 `frame-src`，理由是被攻陷的 process 之間不洩漏，crbug.com/633306）；`form-action` 轉址前的 URL 發起者本來就知道。Chromium 的 `ReportViolation` 只有 `frame-src` 傳現在的 URL，其他傳 `url_before_redirects`。WPT 的 `frame-src-redirect.html`（轉址那一則的 origin 是轉址到的）和 `form-action-src-redirect-blocked`（轉址前的整個 URL）都照這個。
    - 不選「都用轉址前的，跨源的 `frame-src` 只留 origin」（Firefox 的 `GatherSecurityPolicyViolationEventData`）：和第 5 條同一句，但 `frame-src-redirect.html` 失敗。
    - 不選「都不砍」：`frame-src` 的違規把 parent 本來不知道的跨源 URL（query 裡的 token）送進它的 process。
    - console 的字照 Chromium 由 Browser 做的（`content_security_policy.cc` 的 `ErrorMessage`：`Framing '…'`、`Sending form data to '…'`，`The request has been blocked.`），URL 和 `blockedURI` 是同一個（砍過的、轉址前的），和第 5 條子資源的不同：Chromium 也是這樣分（子資源的字是 Blink 做的）。

11. **`frame-src` 只在開始和每一跳轉址時查，回應不再查**（2026-12-19；第 4 段開始時；原本寫三個點）。
    - 為什麼：回應的 URL 就是最後一跳的，policy 也是開始時的那一份，在 machopo 再查一定一樣；會讓兩者不同的（service worker 的回應、升級成 HTTPS 的 URL）machopo 沒有，HTTPS 升級在 X 時再看。Firefox（`nsContentSecurityManager`、`AsyncOnChannelRedirect`）和 WebKit（`checkNavigationPolicy`）也只查這兩個點。
    - 不選「照 Chromium 回應時也查」（`SelectFrameHostForOnResponseStarted` 的 `is_response_check`，讀到的程式沒有說為什麼）：多一個呼叫的地方，結果一定是放行。

## 待決定

開始之前要定的都定了。

## 之後的可能

- 路線圖的 P3、P4、R、X、I、F。
- `<link rel=preload>`、`prefetch`、`@import`、media、`<object>` 有了之後各加一列。
- RFC 0238 的「之後的可能」留著的幾條（URL 的違規的來源位置、opaque origin 的 precursor、值裡有控制字元的 header、DevTools 的 Issues）。

# RFC 0237：CSP 和相關安全功能的路線圖

- 開始日期：2026-12-18
- 狀態：✅ 已完成：2026-12-20（八份子 RFC 與三個里程碑 M1–M3 全數完成，見 `roadmap.md`；已決定的事項第 1 到 4 條；未涵蓋項目見「之後的可能」）
- 路線圖：`roadmap.md`
- 細節：`details.md`

## 摘要

Content Security Policy 現在只有 `frame-ancestors` 有作用：header 解析了，其他的 directive 都不執行，`<meta>` 不收，Report-Only 不算，沒有違規的報告。這份是路線圖，不直接實作：把「CSP Level 3 完整做完，加上它依賴的和共用機制的安全功能」拆成八份 RFC、排順序、估規模，每一份開始時再各自決定設計。分三個里程碑：(1) 一般網站的 CSP 有作用（底座、抓資源的 directive、inline 和 `eval`）；(2) `sandbox`、回報、`upgrade-insecure-requests` 和 Mixed Content 補完；(3) SRI 和 Fetch 的檢查補完（`nosniff`、bad port、ORB 的缺口）。規模以 renderer 拆 process 那份為 1，合計約 4（`roadmap.md`）。

檢查照 Chromium 分在兩邊：子資源、inline、`eval` 在 renderer，導覽的（`frame-src`、`child-src`、`form-action`、`sandbox`、`frame-ancestors`）在 Browser。parser 只有一份，兩邊都用；policy 有大小上限，隨 commit 送給 renderer。

## 動機

現況（`details.md` 的「machopo 的現況：CSP」和「machopo 的現況：相關的安全功能」）：

- **CSP 幾乎沒有作用**：送了 `script-src 'self'` 的網站，在 machopo 上注入的 script 照樣跑。靠 CSP 擋 XSS 的網站在 machopo 上少一層。
- **parser 只有 Browser 用**，比對的是 origin、不是 URL；renderer 沒有任何 CSP 的狀態，policy 容器不帶 CSP，所以 `about:blank`、`srcdoc`、`blob:` 的文件和 worker 也繼承不到。
- **相關的功能缺了幾塊**：沒有 SRI；Mixed Content 只管 `WebSocket` 和 `EventSource`，`https:` 的頁面照樣載入 `http:` 的 script；沒有 Reporting API，所以 CSP、COOP、COEP 都沒有回報；classic script 和 stylesheet 不讀 `nosniff`；bad port 只擋兩種請求；ORB 有缺口。

目標：

1. CSP Level 3 裡三家（Chromium、Firefox、WebKit）都有的 directive，machopo 做得到的都做：抓資源的、inline 和 `eval`、文件和導覽的、回報、`upgrade-insecure-requests`、`block-all-mixed-content`。
2. header、`<meta>`、Report-Only 三種送法；繼承給 local scheme 的文件和 worker。
3. 一起做依賴它或和它共用機制的：SRI、Mixed Content、Reporting API、`nosniff` 和 MIME 檢查、bad port、ORB 的缺口。
4. 驗收照 WPT 的目錄（`details.md` 的「WPT」）。

**不在範圍內**（已決定的事項第 2 條）：

- Trusted Types（`require-trusted-types-for`、`trusted-types`）：自成一套 API。
- HSTS：要存狀態的 store 和 preload 的清單，屬於網路層。
- Private Network Access、Document Policy、CORS 的 preflight 快取。
- `<iframe csp>`（CSP Embedded Enforcement，只有 Chromium 有）。
- `media-src`、`object-src`、`manifest-src` 的執行：machopo 沒有對應的元素，只解析。
- Browser 對子資源重查一次（第 3 條）。

要解決的 `docs/limitations.md` 裡的限制（做完的那一份照這裡刪或改）：

- 「隔離」的「CSP 只有 `frame-ancestors`」整條：P1、P2、P3、P4、R。
- 「隔離」的「被攻破的 renderer 做得到、Browser 沒有擋的」裡，ORB 認不出內容和沒有 `Content-Type` 的那一句：F（只改到 F 補了的部分）。
- 「網路」的「`fetch()` 與 `XMLHttpRequest` 尚未擋 Fetch 的 bad port」：F。
- `<link>` 的「`integrity` 只有 reflection（SRI 沒有）」：I。
- `Cross-Origin-Opener-Policy`、`Cross-Origin-Embedder-Policy` 兩條裡「沒有回報」的部分：R。
- 這份草稿同時補進「網路」的三條（盤點時找到、原本沒記的）：Mixed Content 只管 `WebSocket` 和 `EventSource`、沒有 `upgrade-insecure-requests`（X）；classic script 和 stylesheet 不讀 `nosniff`、quirks 的 stylesheet 什麼 MIME 都收（F）；沒有 HSTS（不在範圍內，留著）。

## 設計概要

做完之後，從網頁作者的角度：

```
Content-Security-Policy: default-src 'self'; script-src 'nonce-abc' 'strict-dynamic'; report-to csp
Reporting-Endpoints: csp="https://example.test/reports"
```

- 沒有 `nonce="abc"` 的 `<script>`（inline 的或外部的）不跑；帶 nonce 的 script 自己再插入的 script 可以跑。
- 別的 origin 的圖片、字型、`fetch()`、`WebSocket`、iframe 不載入。
- `eval("…")` 丟 `EvalError`。
- 每一次違規：console 有一條訊息（DevTools 也看得到），文件上有 `securitypolicyviolation` 事件，報告送到 `https://example.test/reports`。
- 同一份 policy 用 `Content-Security-Policy-Report-Only` 送時，什麼都不擋，只有訊息、事件和報告。
- 這份文件開的 `about:blank`、`srcdoc` 的 iframe 和 `blob:` 的 worker 用同一份 policy。
- `<script integrity="sha384-…">` 的內容不合 hash 時不跑。
- `https:` 的頁面裡 `http:` 的 script 不載入，`http:` 的圖片改用 `https:` 抓。

從之後改這部分程式的人的角度：

- CSP 的型別和 parser 在 renderer 和 Browser 都能用的 crate，只有一份。
- 一份文件的 policy 在 policy 容器裡，和 COEP、referrer policy 一起走同一條繼承的路。
- 新加一種請求或一個會執行字串的 API 時，在 renderer 的出發點問一次 policy。

## 詳細設計

路線圖層級的設計只有三件，都定了；每一份自己的設計在它開始時定（`roadmap.md` 的「每一份開始時要定的（先記下來）」）。

### 範圍

CSP Level 3 完整，加上依賴它的或共用機制的（已決定的事項第 2 條）：

| 一起做的 | 為什麼 |
| --- | --- |
| SRI | 和 CSP 的 hash 來源共用 hash 的解析和比對 |
| Mixed Content 補完、`upgrade-insecure-requests` | 後者是 CSP 的 directive，升級之後才做 Mixed Content 的檢查，兩個分不開 |
| Reporting API | `report-to` 要它；COOP、COEP 的回報順便補上 |
| `nosniff` 和 script、stylesheet 的 MIME 檢查 | 和 CSP 的檢查在載入的同一個點上 |
| bad port、ORB 的缺口 | 同一批 Fetch 的檢查 |

### 檢查放在哪個 process

照 Chromium（已決定的事項第 3 條）：

| 檢查 | 在哪裡 | 為什麼 |
| --- | --- | --- |
| 抓資源的 directive（子資源、`WebSocket`、worker） | renderer：請求之前，和轉址的每一跳 | nonce、「是不是 parser 插入的」只有 renderer 知道；每個請求只查一次 |
| inline 的 script 和 style、事件屬性、`javascript:`、`eval`、wasm、`base-uri` | renderer | 只有它看得到 |
| `frame-src`、`child-src`、`form-action` | Browser：導覽開始、每一跳轉址、最後的回應 | 導覽的轉址只有 Browser 看得到 |
| `frame-ancestors`、`sandbox` | Browser：最後的回應、commit 之前 | 回應是新文件的，還沒有 renderer 拿到它 |

- **parser 只有一份**，搬出 `net`（renderer 不能依賴 `net`）。Browser 解析 header，policy 隨 commit 送給 renderer（傳原文、renderer 用同一份 parser 再解析，RFC 0238 的第 2 條）：線上的型別有大小的上限（process 邊界的規則，`sanity.py boundary`）。`<meta>` 的由 renderer 解析、告訴 Browser；那是 renderer 的宣稱，只能讓 policy 更嚴。
- **policy 容器帶 CSP**：繼承走現有的那條路（COEP、referrer policy 已經在走）。
- **Browser 查到的違規**（`frame-src`、`form-action`）要回到 renderer 發事件和報告：URL 先清理，轉址之後的跨源 URL 不給。
- **CSP 不是防被攻破的 renderer 的**：它保護頁面不被注入的內容利用。被攻破的 renderer 可以不理自己頁面的 policy，但拿不到別的網站的東西：那是 process 的鎖、ORB、CORP 擋的，不變。

### 順序

`roadmap.md` 的「相依和可以同時做的」。P1 是關鍵路徑；P2、P3 做完是 M1；R、X、P4 彼此不相依；F 不依賴 CSP。

### 每個里程碑怎麼驗

- **M1**：WPT 的 `content-security-policy/` 裡 P1、P2、P3 的目錄（`details.md` 的「WPT」）；renderer 這一側對假的 `LoadSink` 的測試（被擋的請求沒有送出）；Browser 加假的 renderer 的測試（`frame-src`、`form-action`、繼承）；端到端的 DevTools 訊息。
- **M2**：`content-security-policy/sandbox/`、`reporting/`、`reporting-api/`，最上層的 `reporting/`、`mixed-content/`、`upgrade-insecure-requests/`。
- **M3**：`subresource-integrity/`、`fetch/nosniff/`、`fetch/security/`、`fetch/orb/`、bad port 的那幾支。
- 每份 RFC：mutation test；動到 `protocol` 的跑 `sanity.py boundary`，動到邊界情境會碰到的路時跑相關的邊界壓力測試。

### 測試

路線圖本身沒有程式。每份子 RFC 的測試照上面。

### 分階段

路線圖本身：

0. 盤點和三家的對照（2026-12-18，`details.md`）。
1. 定路線圖層級的事（已決定的事項第 1 到 3 條，2026-12-18）。
2. 確認切法和順序（第 4 條，2026-12-18）。
3. 照 `roadmap.md` 一份一份開 RFC，代號換成編號和連結、做完寫上日期，里程碑寫上達成的日期。

## 缺點

- **量大**：約 4，八份 RFC；WPT 相關的目錄超過 2,000 個檔。
- **每個請求多一次比對**：在 renderer 的出發點，沒有 CSP 的文件要是一次判斷就過。P2 開始時量。
- **被攻破的 renderer 不受 CSP 約束**：三家都一樣，但它是和「Browser 查 renderer 的宣稱」不同的一類，要寫清楚。
- **policy 容器不再是 `Copy`**：帶了 CSP 之後複製有成本，誰擁有要重新設計（P1）。
- **兩邊各有一份 policy**：`<meta>` 後加時，renderer 和 Browser 有一段時間不一致；規則要定成不一致時不會有守規矩的 renderer 被當成壞訊息（P1）。
- **`media-src`、`object-src`、`manifest-src` 解析了但沒有作用**，等那些元素有了才補。

## 理由和其他做法

- **不做的話**：靠 CSP 擋 XSS 的網站在 machopo 上少一層；`report-to`、SRI、Mixed Content 這些也一直缺。
- **一份 RFC 分很多階段**（第 1 條不選的）：範圍從 parser、V8 的 hook 到 Reporting API，一份太大，中途不好調整，也不能分給別的機器。
- **只做 CSP3**（第 2 條不選的）：`upgrade-insecure-requests` 和 `report-to` 做不完整，SRI 之後還要再接一次 hash。
- **連 Trusted Types、HSTS、Private Network Access 一起做**（第 2 條不選的）：規模約再多一半，這三樣彼此獨立、也不依賴 CSP 的其他部分。
- **Browser 對子資源重查**（第 3 條不選的）：比三家多一層，但只防了一半（inline 和 `eval` Browser 看不到），`<meta>` 的 policy 是 renderer 自己說的、Browser 無從驗證，每個請求在熱路徑上多一次比對，而且 `<meta>` 後加時兩邊的時序差會讓守規矩的 renderer 的請求被擋。
- **全放 Browser**：inline 和 `eval` 做不到。

## 先例

`details.md` 的「三家的做法」：

- **三家一致**：parser 只有一份；子資源、inline、`eval` 的檢查在 content process，Browser 或 network process 不重查；nonce 只在 header 送來的 policy 時隱藏；`report-uri` 由 content process 送；都支援 `report-to`。
- **Chromium**：跨 process 傳解析過的結構；`frame-src`、`form-action`、`sandbox`、`frame-ancestors` 在 Browser；policy 在 `PolicyContainerHost`。**照做**。
- **Firefox、WebKit**：跨 process 傳原文、收到再 parse；`form-action`、`sandbox` 在 content process。**不照做**：傳原文的話兩邊各 parse 一次，上限也只能定在字串上；導覽的轉址 machopo 只有 Browser 看得到。

## 已決定的事項

2026-12-18，使用者決定。

1. **一份路線圖加幾份子 RFC**：這份定範圍、切法和順序，每份子 RFC 開始時定自己的做法。理由：每一份審得完、可以一份一份 merge，不依賴 CSP 的可以交給別台機器。不選一份 RFC 分很多階段：範圍太大，中途不好調整。
2. **範圍：CSP Level 3 完整，加上它依賴的或共用機制的**：SRI、Mixed Content 補完和 `upgrade-insecure-requests`、Reporting API（連 COOP、COEP 的回報）、`nosniff` 和 MIME 檢查、bad port、ORB 的缺口。不做、列進「之後的可能」：Trusted Types、HSTS、Private Network Access、Document Policy、CORS 的 preflight 快取。不選只做 CSP3：`upgrade-insecure-requests` 和 `report-to` 做不完整，SRI 之後要再接一次 hash。不選全部都做：約再多一半，那三樣彼此獨立。
3. **檢查照 Chromium 分在兩邊**（線上傳什麼由 RFC 0238 的第 2 條改成傳原文、兩邊各解析一次）：子資源、inline、`eval` 在 renderer；`frame-src`、`child-src`、`form-action`、`sandbox`、`frame-ancestors` 在 Browser。parser 只有一份，在兩邊都能用的 crate；Browser 解析 header，把解析過、有大小上限的結構隨 commit 送給 renderer；`<meta>` 由 renderer 解析再告訴 Browser。理由：和三家一致（CSP 保護頁面不被注入的內容利用，不是防被攻破的 renderer）；每個請求只查一次；nonce、hash、「是不是 parser 插入的」只在 renderer。不選 Browser 對子資源再查一次：熱路徑上多一次比對，只防了一半，`<meta>` 的時序差會擋到守規矩的 renderer。不選全放 Browser：inline 和 `eval` 做不到。

4. **切成八份，照 `roadmap.md` 的順序**：P1、P2、P3、P4、R、X、I、F；先 P1，再 P2、P3，之後 R、X、P4，I 和 F 最後。F 不依賴 CSP，可以提前或交給別台機器。不選併成六份（P4 併進 P2、I 併進 P3）：P4 有一個還沒解決的前提（最上層的文件被 sandbox 時 process 的鎖），I 動的是另一條路（收完 body 之後驗內容）。

## 待決定

無（已決定的事項第 1 到 4 條）。每一份開始時才定的，列在 `roadmap.md` 的「每一份開始時要定的（先記下來）」。

## 之後的可能

- Trusted Types（三家的 `main` 都已經啟用；WPT 的 `trusted-types/` 有 343 個檔）。
- HSTS（store、preload 的清單）。
- Private Network Access（規範的狀態沒有查，照記憶還在變動）。
- Document Policy；CORS 的 preflight 快取；`<iframe csp>`。
- 完整的 ORB（最後用 JS 的 parser 判斷）。
- `media-src`、`object-src`、`manifest-src` 的執行，等有了那些元素。
- Browser 對子資源的 CSP 再查一次，如果之後有理由把它當成防線。

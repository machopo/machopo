# RFC 0237 的路線圖：要開哪些 RFC、誰先誰後

這份放「CSP 和相關的安全功能要切成哪些 RFC、順序、相依和規模」。為什麼這樣切、路線圖層級的選項在 `README.md`；現況的盤點和三家的做法在 `details.md`，這裡不重複。

**狀態**：2026-12-18 確認（`README.md` 的已決定的事項第 4 條）。

## 要開的 RFC

代號只在這份裡用，編號建立時再取。規模以 renderer 拆 process 那份（RFC 0004）為 1：S 是 0.25 以下，M 約 0.5，L 約 1。合計約 4：M1 約 2（P1、P2、P3），M2 約 1.25（P4、R、X），M3 約 0.75（I、F）。

| 代號 | RFC | 範圍 | 規模 | 依賴 | 主要動到 | 里程碑 |
| --- | --- | --- | --- | --- | --- | --- |
| P1：[RFC 0238](../0238-csp-foundation/README.md) | CSP 的底座 | parser 和型別搬到兩邊都能用的 crate，加上對 URL 的比對（path、轉址之後不看 path、`ws`／`wss`）和所有的關鍵字、fallback 的鏈；policy 有大小上限、隨 commit 送給 renderer（傳原文，兩邊各解析一次）；policy 容器帶 CSP，繼承給 `about:blank`、`srcdoc`、`blob:`、`data:`、history 和 worker；`<meta>`；Report-Only；違規的通報（console、DevTools、`SecurityPolicyViolationEvent`）；`frame-ancestors` 搬到新的型別上，行為不變；帶 `img-src` 和 `default-src` 當第一個 directive，讓 WPT 驗得到（RFC 0238 的第 1 條） | M–L | — | `site`、`protocol`、`net`、`browser`、`renderer`、`dom`、`dom_api` | M1 |
| P2：[RFC 0239](../0239-csp-fetch-directives/README.md) | 抓資源的 directive | `script-src`（`-elem`）、`style-src`（`-elem`）、`font-src`、`connect-src`（`fetch()`、XHR、`sendBeacon`、`EventSource`、`WebSocket`）、`worker-src` 和 `importScripts`，請求之前和轉址的每一跳（renderer）；`frame-src`、`child-src`、`form-action`（Browser：開始、轉址、最後的回應）；`media-src`、`object-src`、`manifest-src` 只解析（沒有對應的元素） | M | P1 | `dom_api`、`renderer`、`browser`、`protocol` | M1 |
| P3：[RFC 0243](../0243-csp-inline-and-eval/README.md) | inline 和 `eval` | `nonce` 屬性和隱藏、hash（sha256／384／512）、`'unsafe-inline'`、`'strict-dynamic'`、`'unsafe-hashes'`；inline 的 `<script>`、事件屬性（`script-src-attr`）、`javascript:`、inline 的 `<style>`、`style` 屬性（`style-src-attr`）；`eval`、`new Function`、`setTimeout(字串)` 和 wasm 的 V8 hook（`'unsafe-eval'`、`'wasm-unsafe-eval'`）；`base-uri` | M–L | P1 | `dom`、`dom_api`、`dom_js`、`bindings`、`html` | M1 |
| P4：[RFC 0244](../0244-csp-sandbox/README.md) | `sandbox` 的 directive | header 送來的 sandbox 旗標和 iframe 屬性的合在一起；最上層的文件被 sandbox（opaque origin）時 process 的鎖怎麼辦，要先定（RFC 0130 留下的） | S–M | P1 | `site`、`protocol`、`browser`、`renderer`、`dom_api`、`dom_js` | M2 |
| R：[RFC 0242](../0242-reporting-api/README.md) | Reporting API | `Reporting-Endpoints`、`report-to`、`ReportingObserver`、報告的排隊和送出；`report-uri`；COOP、COEP 的 report-only 和回報 | M | P1 | `site`、`protocol`、`net`、`browser`、`dom`、`dom_api`、`dom_js`、`renderer`、`driver`、`shell` | M2 |
| X：[RFC 0249](../0249-mixed-content-and-upgrade-insecure-requests/README.md) | Mixed Content 補完 | 所有種類的請求（`fetch()`、XHR、script、stylesheet、圖片、字型、iframe、worker、表單）照 Mixed Content 擋或升級（圖片等的自動升級）；`upgrade-insecure-requests`、`block-all-mixed-content` | M | directive 的部分要 P1 | `site`、`protocol`、`net`、`browser`、`dom`、`dom_api`、`dom_js`、`renderer` | M2 |
| I：[RFC 0248](../0248-subresource-integrity/README.md) | SRI | script、stylesheet、modulepreload、`fetch()` 收完 body 之後在 renderer 驗（零 `protocol` 改動，RFC 0248 第 1 條）；與 P3 共用 hash 解析與比對，並補上 CSP `script-src-elem` 外部 script SRI hash 放行 | S–M | P3 的 hash | `site`、`dom`、`style`、`dom_api`、`dom_js`、`renderer` | M3 |
| F：[RFC 0240](../0240-fetch-security-checks/README.md) | Fetch 的檢查補完 | classic script 和 stylesheet 的 `nosniff` 和 MIME 檢查（含 quirks 的 stylesheet 只收同源的）；bad port 蓋到所有的請求；ORB 的缺口（沒有 `Content-Type` 的、認不出種類的） | S–M | — | `site`、`protocol`、`net`、`browser`、`dom`、`dom_api`、`renderer` | M3 |

### 每一份開始時要定的（先記下來）

- **P1**：
  - 型別放哪個 crate（`site` 加 `protocol` 的線上型別，照 Permissions Policy；或新的 crate）。
  - 線上的上限：一份文件幾份 policy、一份多大；超過時怎麼辦（丟掉那一份 policy 等於放寬，不行；要看 Chromium 怎麼做，header 本身已經有大小的上限）。
  - `<meta>` 的 policy 怎麼告訴 Browser（`frame-src`、`form-action` 和繼承都要它）；它是 renderer 的宣稱，只能加嚴。告訴 Browser 之前就開始的導覽怎麼算。
  - Browser 查到的違規怎麼交給 renderer 發事件：URL 先清理（Chromium 的 `RenderFrameHostCSPContext`），照「只給該看的」的規則。
  - policy 容器現在是 `Copy`，帶了 CSP 之後不是：誰擁有、哪些地方複製。
  - history 導覽到 local scheme 的文件用哪一份（Chromium 用 history 存的）。
  - `self` 的 origin 在繼承來的 policy 上是誰的。
- **P2**：
  - 同步的 XHR 和放手的 keepalive 的轉址是 Browser 自己跟的，renderer 看不到每一跳：轉址之後的檢查放哪裡（Browser 替它查，或讓 renderer 看得到）。
  - worker 的主 script 由 Browser 抓：`worker-src` 請求之前在 renderer 查（Chromium），轉址之後的在哪裡。
  - `form-action`：`BeginNavigation` 加「是表單送出的」。它是 renderer 的宣稱（Chromium 也是）。
  - `RequestDestination` 要不要加新的種類（CSP 照 destination 選 directive）。
  - CSS 的 `url()`、`@font-face`、DevTools 重抓 stylesheet、favicon 各算哪個 directive。
  - `media-src`、`object-src`、`manifest-src`：只解析、不報「不認得的 directive」。
- **P3**：
  - V8 的 callback 放 `bindings` 的哪一層，context 怎麼找到它的 policy（照 `set_shared_array_buffer_check` 的先例）；report-only 時照 Chromium 也先關掉 `eval`、由 callback 放行。
  - hash 用哪個 crate（workspace 已經有 `sha2`、`base64`），inline 的內容在哪個時間點算。
  - nonce 的隱藏：只在 header 送來的 policy 時（三家一致）。
  - `'strict-dynamic'` 要的「不是 parser 插入的」已經有；`document.write` 插入的怎麼算。
  - CSSOM（`insertRule`、`cssText`、`replace`）照規範和 WPT 要不要擋，開始時對規範。
  - `javascript:` 的導覽在哪一側查（Chromium 的表單只在 Blink 查 `javascript:`）。
- **P4**：最上層的文件被 sandbox 之後是 opaque origin：process 的鎖、storage、cookie 各怎麼辦；和 iframe 屬性的旗標怎麼合（取聯集）。
- **R**：
  - 誰送報告：`report-uri` 三家都由 content process 用 keepalive 的請求送；`report-to` Chromium 交給 Browser 排隊、送出。
  - 端點存在哪裡、照什麼分開（origin、分區）；報告的排隊有上限，照 process 邊界的規則。
  - 報告的內容照「只給該看的」：轉址之後的跨源 URL 不給。
  - `ReportingObserver` 要不要在這份；COOP 的回報要另一個 window 的資訊，範圍要不要縮。
- **X**：
  - 查在哪一側：現在 `WebSocket` 和 `EventSource` 的在 `net`；Chromium 子資源的在 renderer、導覽的在 Browser【照記憶，開始時讀原始碼】。
  - `upgrade-insecure-requests`：renderer 改 URL、`net` 對轉址升級（Chromium），旗標放在請求上。
  - 自動升級的種類（圖片、音訊、影片；machopo 只有圖片）和升級失敗時怎麼辦。
  - 可信網址的判斷已經有一份（`site::is_potentially_trustworthy_origin`），共用。
- **I**：
  - 在哪裡驗：renderer 收完 body 之後（Chromium 的 `SubresourceIntegrity`），要整個 body 的載入已經是串流進來的，hash 能不能邊收邊算。
  - `fetch()` 的 `integrity`、不透明的回應一律不合、多個 hash 取最強的演算法。
  - 簽章的 SRI（`ed25519`）不做。
- **F**：
  - ORB 照規範做到哪裡：完整的 ORB 最後要用 JS 的 parser 判斷，Chromium 的 v0.1 沒有（RFC 0128 當時的結論）；這份只補不用 JS parser 的。
  - bad port 放在 `net` 的哪一層，讓所有的請求都過。
  - `nosniff` 對 script 和 stylesheet 照 Fetch 的「should response be blocked due to nosniff」，worker 的已經有。

## 里程碑

| 里程碑 | 做完之後 | 要的 RFC | 達成 |
| --- | --- | --- | --- |
| M1 | 一般網站的 CSP 有作用：header 和 `<meta>` 的 policy 擋下不准的 script、style、圖片、連線、frame，nonce、hash、`'strict-dynamic'`、`eval` 都算，違規有 console 訊息和事件 | P1、P2、P3 | 2026-12-19（RFC 0238、0239、0243） |
| M2 | 三家共同的 directive 裡 machopo 做得到的都做了：`sandbox`、`report-uri`、`report-to`、`upgrade-insecure-requests`；Mixed Content 蓋到所有的請求；COOP、COEP 有回報 | P4、R、X | 2026-12-20（RFC 0244、0242、0249） |
| M3 | 相關的檢查補齊：SRI、`nosniff`、bad port、ORB 的缺口 | I、F | 2026-12-19（RFC 0240、0248） |

## 相依和可以同時做的

```
P1 ──► P2 ─┐
   ├─► P3 ─┼─ M1
   │    └──► I ─┐
   ├─► P4 ─┐    │
   ├─► R  ─┼─ M2│
   └─► X  ─┘    │
F ──────────────┴─ M3
```

- P1 是關鍵路徑，其他的 CSP 都等它。
- P2 和 P3 都在 P1 之後，動的檔案大多不同（P2 是每種請求的出發點和 Browser 的導覽，P3 是 `dom` 的 inline 和 `bindings` 的 hook），可以在不同的機器上同時做；兩份都動 `dom_api` 的 `script.rs`，要協調。
- R、X、P4 彼此不相依。X 的 Mixed Content 那一半不依賴 CSP，可以先做，`upgrade-insecure-requests` 等 P1。
- F 完全不依賴 CSP，隨時可以做，也可以交給別台機器。
- I 等 P3 的 hash；想提早的話把 hash 的解析和比對放進 I，P3 再用。

## 每個里程碑之後還沒有的

寫給之後更新 `docs/limitations.md` 的人：

- **M1 之後**：沒有 `sandbox` 的 directive；違規不送報告（`report-uri`、`report-to` 不看）；`upgrade-insecure-requests` 不算；`media-src`、`object-src`、`manifest-src` 沒有東西可以擋。
- **M2 之後**：沒有 SRI；`nosniff`、bad port、ORB 還是現在的樣子。
- **M3 之後**：沒有 Trusted Types（`require-trusted-types-for`、`trusted-types` 不算）、HSTS、Private Network Access、Document Policy、`<iframe csp>`（CSP Embedded Enforcement）；CORS 的 preflight 不快取；完整的 ORB（用 JS 的 parser 判斷）沒有。
- 每一個里程碑都成立的：子資源、inline、`eval` 的檢查在 renderer，被攻破的 renderer 可以不理自己頁面的 CSP（三家都一樣，`README.md` 的已決定的事項第 3 條）。

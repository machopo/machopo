# RFC 0279：Resource Timing

- 開始日期：2026-12-28
- 狀態：👍 已接受：2026-12-28
- 細節：`details.md`

[RFC 0278](../0278-html-css-dom-roadmap/README.md) 路線圖的 D1，也是它的第一份。

## 摘要

讓網頁用 `performance` 查得到每個子資源（圖片、script、樣式表、字型、`fetch()`、iframe……）什麼時候開始、花多久、多大：`resource` 的 entry、存放它們的 buffer 和 buffer 滿的事件、`Timing-Allow-Origin` 和 `Server-Timing`。時間 `net` 大多已經量了，也已經送到 renderer（給 DevTools 用），這份主要是把它們變成網頁看得到的 entry，再照規範把跨源的藏起來；另外補量兩個現在用別的時刻代替的（送出請求和 TLS 開始）。

## 動機

現況：`PerformanceResourceTiming` 這個 interface 有，但只有文件自己的 `navigation` 那一筆用它；子資源沒有 entry，`clearResourceTimings()` 和 `setResourceTimingBufferSize()` 根本不存在。

- **網站會壞**：GitHub 的 script 呼叫 `performance.clearResourceTimings()`，丟出 `TypeError`，點資料夾因此不會換頁。
- **用得多**：Chrome 載入的頁面有 51% 讀過 `resource` 的 entry，44% 用 `PerformanceObserver` 觀察它（chromestatus，2026-12-26）。大多是監測效能的 script，少了它們就沒有資料。
- **測試靠它**：WPT 的 `resource-timing/` 有 153 個測試檔，2026-12-27 只有 7 個檔全過；`preload/`、`loading/`、`fetch/` 裡也有測試用它確認資源有沒有被抓。

目標：

1. window 和 worker 的子資源都有 `resource` 的 entry，每個成員的意思和 Chrome 一樣。
2. buffer 的行為照規範：預設 250 筆，滿了發 `resourcetimingbufferfull`，`clearResourceTimings()`、`setResourceTimingBufferSize()`，`PerformanceObserver` 的 `resource` 和 `buffered`。
3. 跨源的資源沒有用 `Timing-Allow-Origin` 同意時，網頁只看得到開始和結束。
4. `Server-Timing` 解析成 `serverTiming`，`navigation` 的 entry 也有。
5. entry 有 `toJSON()`，`Performance` 也有。
6. `requestStart` 和 `secureConnectionStart` 是真的時刻，`navigation` 的 entry 和 DevTools 的 Network 面板也是。

**不在範圍內**：

- paint timing、LCP、Event Timing、long task：路線圖的 D4，接在這份的 timeline 後面。
- 要先有別的功能才有 entry 的：`<link rel="preload">` 和 `prefetch`（D5）、`@import`（C8）、`<object>`、`<embed>`、`<frameset>`、service worker 的欄位（一律是 0 或空字串，和現在一樣）、web bundle。
- Chrome 還在試驗的 `initiatorUrl`。
- 把 no-cors 回應的 status 和 header 也擋在 renderer 外面：RFC 0206 已經排除、要另案設計，這份不處理（見「已決定的事項」第 1 條）。

要解決的 `docs/limitations.md` 裡的限制（完成後更新或移除）：

- 「Bindings 和 DOM API」的 `Performance`：沒有 Resource Timing（連同 GitHub 的那一句）；沒有 `toJSON()`；`supportedEntryTypes` 多了 `resource`；`droppedEntriesCount` 一律是 0；`serverTiming` 一律是空的。
- 同一節：量不到送出請求的那一刻，也分不開 TLS。
- 「事件」的 worker：`performance` 沒有 `resource` 的 entry。

## 設計概要

對網頁的作者：

```js
for (const entry of performance.getEntriesByType("resource")) {
  console.log(entry.name, entry.initiatorType, entry.duration, entry.transferSize);
}
// https://a.test/app.js   script  42.1  18230
// https://a.test/logo.png img      3.0      0   ← 從快取來的
// https://cdn.test/x.js   script  80.5      0   ← 跨源，沒有同意：只有開始和結束

new PerformanceObserver((list) => report(list.getEntries()))
  .observe({ type: "resource", buffered: true });

performance.setResourceTimingBufferSize(500);
performance.onresourcetimingbufferfull = () => performance.clearResourceTimings();
```

伺服器送 `Timing-Allow-Origin: *`，或列出頁面的 origin，頁面就看得到完整的時間、大小和 `serverTiming`。

什麼會有 entry，照 Chrome：

| 情況 | 有沒有 entry |
| --- | --- |
| `http:`、`https:` 的子資源，不管 status 是多少 | 有 |
| 失敗的（DNS、CORS、ORB、Mixed Content、CSP 擋下的） | 有，只有開始和結束 |
| 從 HTTP 快取來的 | 有，`transferSize` 是 0，`deliveryType` 是 `"cache"`；問過伺服器還能用的（304）是 300 |
| renderer 的圖片快取裡已經有的 | 每份文件第一次用到時一筆，之後沒有 |
| `data:`、`blob:` | 沒有 |
| 跨源、沒有 CORS 的樣式表裡抓的字型和圖片 | 沒有 |
| iframe 的文件 | 有，算父文件的 |

## 詳細設計

### 1. `net`：同不同意、怎麼從快取來的、兩個時刻

`ResponseHead` 多兩個欄位（`crates/protocol/src/network.rs`）：

- `timing_allow_passed: bool`：Fetch 的 TAO check 過了沒有。`net` 的 `Cors`（`crates/net/src/cors.rs`）本來就一跳一跳跟著轉址算 tainting，在同一個地方算：只要有一跳沒過就是沒過；`Timing-Allow-Origin` 有 `*` 或請求的 origin 就過，沒有這個 header 時 tainting 是 `Basic` 才過。origin 在跨源轉址之後變成 opaque 的，只有 `*` 能過。
- `was_fetched_via_cache: bool` 換成三種的 `CacheState`（沒有用快取、直接用、驗證過）：現在直接用的和 304 之後用的都是 `true`，`transferSize` 分不出 0 和 300。DevTools 的 `fromDiskCache` 照舊從它算。

`LoadTiming` 也多兩個時刻（「已決定的事項」第 3 條）：輪到這個請求的那一刻（`RequestGroups::acquire` 回來時），和 TLS 開始。TLS 開始由包住 rustls 的 session 儲存的那一層記進 `CONNECTING`，和現在記 DNS、連線的方法一樣（第 4 條）；儲存還是每個 `NetworkContext` 一份、最多 256 個主機。Navigation Timing 的 `requestStart`、`secureConnectionStart`，還有 DevTools 的 `sendStart`、`sslStart`、`sslEnd`（後兩個現在是 -1）都改用它們。

解析 `Timing-Allow-Origin` 的程式現在在 `browser::origin_bound`，只給導覽的轉址用；搬成 `net` 和 Browser 共用的一個函式，不寫第二份。

### 2. renderer：把一個請求的開始和結束湊成一筆

主執行緒的請求送出時都記在 `RequestUrls`（`crates/renderer/src/loader.rs`），多記四樣：送出的時刻（`startTime`，Chrome 也是 renderer 開始抓的時刻，不是 `net` 的）、`initiatorType`、哪一份文件、是不是擋住畫面。轉址時（`did_receive_redirect`）再記下最後一次轉址結束的時刻。

請求結束的那幾條路（整份收完的、XHR 和 `fetch()` 串流的、媒體的、同步 XHR 的、失敗的）現在都會告訴 DevTools 的 `NetworkAgent::did_finish`。在同樣那幾個地方湊成一筆 `ResourceTiming` 交給 DOM。window 的同步 XHR 不經過 `RequestUrls`，自己記開始的時刻；`EventSource` 也不經過，放到第 2 段。

順序照 Blink：先加 entry，再讓元素拿到結果。所以 `load` 和 `error` 的 listener 裡已經查得到那一筆。

`initiatorType` 只有開口要的那一端知道（同樣是圖片，可能是 `img`、`input`、`css` 或 SVG 的 `image`），所以由 DOM 送請求時帶著，不從 `RequestDestination` 猜。對照表在 `details.md`。

沒過 TAO 的，在這裡就把時間、大小、協定清掉，DOM 拿不到。

### 3. DOM：entry 和 buffer

- `dom::NavigationTiming` 拆成兩塊：網路的部分成為 `ResourceTiming`，`navigation` 的 entry 是它加上文件自己的時刻。現有的 getter 改讀 `ResourceTiming`，兩種 entry 共用，和 Blink 的 `PerformanceNavigationTiming` 繼承 `PerformanceResourceTiming` 一樣。算「沒有開連線時用哪個時刻」的 `network_timing` 也兩邊共用。
- `resource` 的 entry 自己帶著 `ResourceTiming`（文件的還是在 window 上，因為它的時刻會一直補）。
- buffer 照規範分成主要的和次要的：主要的滿了，新的進次要的，排一個 task 發 `resourcetimingbufferfull`；發完還放不下就丟掉。`droppedEntriesCount` 照 Chrome，從進次要的那一刻算起。`resource` 的和 `mark`、`measure` 分開數，不互相佔位子。
- 第一個子資源結束時就建 `performance` 的資料，和 Blink 一樣。script 通常在很多子資源之後才第一次讀它。

### 4. worker

worker 的請求走自己的表（`worker_thread.rs` 的 `fetches`），欄位和湊的方法一樣，entry 進 worker 自己的 `performance`。同步的 XHR 和 `importScripts()` 也算。worker 的主腳本算在開它的那一方。

### 5. iframe

父文件要看到的是子 frame 的導覽，而子 frame 可能在別的 process。Browser 有全部的資料（回應、轉址鏈、結束的時刻），由它照父文件的 origin 過濾：過了 TAO 的才告訴父文件的 renderer，跨源的再去掉 `responseStatus` 這些不看 TAO 的成員。沒過的和載入失敗的不送，父文件在 iframe 的 `load` 事件前自己補一筆只有開始和結束的，照 Blink 的 fallback。只有父文件引起的那一次算（`src` 改變），子文件自己換頁不算。

### 6. `Server-Timing` 和 `toJSON()`

`Server-Timing` 的解析（名稱、`dur`、`desc`，含引號的字串）放在 `site`，renderer 做 entry 時才解析，沒過 TAO 的不解析。`PerformanceServerTiming` 從現在的空殼變成有 `name`、`duration`、`description` 的物件。

`toJSON()` 給 `Performance`、`PerformanceEntry` 和它的子類別、`PerformanceServerTiming`、舊的 `PerformanceTiming` 和 `PerformanceNavigation`，成員的順序照 Chrome。

### 測試

- `net` 的兩個時刻：伺服器收到連線後故意慢慢握手，TLS 開始要在它之前；新連線接回上次的 session 時也記得到，重用的連線不記；同一個主機排隊的請求，排隊不算在 `requestStart` 之後。
- 單元測試：TAO check（同源、`*`、列出 origin、逗號分隔、轉址中有一跳沒過、opaque）、三種 `CacheState`、`Server-Timing` 的解析、buffer（滿、在事件裡加大或清掉、次要的放不下時丟掉）、`network_timing` 的補值。
- 整合測試：每一種 `initiatorType` 一筆；`load` 的 listener 裡查得到；失敗的有 entry、`data:` 沒有；跨源沒同意時每個成員都是 0 或空字串，而開始和結束有值。
- **每條結束的路各一個測試**，少接一條時測試要抓得到（mutation test 把每一條拿掉各跑一次）。
- Browser 的測試：父子不同網站時，沒有同意的不送訊息，同意的訊息裡沒有 `responseStatus` 這些成員。
- WPT：`resource-timing/`、`server-timing/` 加進清單，和 `navigation-timing/`、`performance-timeline/`、`preload/modulepreload.html` 一起跑。過不了的要能說出是缺哪個功能。
- 效能：第 1 段前後各量一次載入很多子資源的頁面（時間和 renderer 的記憶體）。每個子資源多一筆紀錄和一個 GC 物件，buffer 有 250 筆的上限，預期量不出差別【推論】。
- 手動：在 GitHub 點資料夾會換頁。

### 分階段

1. **window 的子資源**：第 1 到 3 節，和兩個 buffer 的方法。順序是兩個 buffer 的方法、`net` 的兩個時刻（Navigation Timing 和 DevTools 馬上用得到）、entry。做完 GitHub 的 `TypeError` 就沒有了，監測效能的 script 也有大部分的資料，可以先 merge。
2. **worker、`Server-Timing`、`toJSON()`**：第 4、6 節，加上 `EventSource`（它的請求走另一條路）。
3. **iframe**：第 5 節，唯一要多一則 Browser 到 renderer 的訊息的一段。先做父文件自己補開始和結束（不用訊息），再加上 Browser 送來的完整的；最後是整個目錄的 WPT 和文件的收尾。

## 缺點

- 每種元素送請求時都要說出自己的 `initiatorType`，之後加新的載入種類時會多一件要記得的事。漏了的會是 `other`，不會壞，但網頁看到的是錯的。
- 每份文件最多多留 250 筆 entry（頁面可以自己調高），文件活著就留著，和 Chrome 一樣。
- 跨源的時間還是會進 renderer 的記憶體，只是網頁的 script 拿不到（「已決定的事項」第 1 條）。
- HTTP 的 TLS 設定從 reqwest 替我們做，變成 `net` 自己負責（「已決定的事項」第 4 條）；reqwest 之後改預設值時不會自動跟上。

## 理由和其他做法

- **只補 `clearResourceTimings()` 和 `setResourceTimingBufferSize()` 兩個空的方法**：很快，GitHub 的 `TypeError` 也會不見。但 51% 的頁面讀的是 entry，空的方法讓它們以為支援、卻永遠沒有資料，也擋住 D4。第 1 段的第一個 commit 會先有這兩個方法，不另外開一份。
- **由 `NetworkAgent` 產生 entry**：它已經有每個請求的開始和結束，但只在 DevTools 打開時才記，而且不知道 `initiatorType`。
- **由 Browser 產生所有的 entry，送成一則新的訊息**：每個子資源多一則訊息，而且和回應的順序要另外保證（`load` 的 listener 裡要查得到）。只有 iframe 值得，因為父文件的 renderer 本來就不知道那次導覽。

各成員在沒有值時的補法、`initiatorType` 的對照表、和 Chrome 不同的地方在 `details.md`。

## 先例

Chromium 的 `main`（2026-12-28 讀的原始碼）：

- TAO check 在 network service 的 `CorsURLLoader`，結果是回應上的 `timing_allow_passed`；藏起來的動作在 renderer（`CreateResourceTimingInfo` 和 `PerformanceResourceTiming` 的 getter）。
- 一筆的開始記在 `ResourceFetcher`，結束時先加 entry 再叫資源完成。
- iframe 的由子 frame 的 `DocumentLoader` 經過 frame 的 owner 告訴父文件，只有過了 TAO check 才說；其他的和失敗的由父文件自己補開始和結束。machopo 改由 Browser 送（第 5 節）：過濾只有一個地方，也不靠子 frame 的 renderer 說實話。
- buffer 是 250 筆，另有次要的 buffer。

Firefox 和 WebKit 的 `main`（同一天讀的）藏跨源時間的地方和 Chromium 一樣：完整的時間都送進網頁的 process，由 entry 的 getter 看旗標決定給不給。不同的只有誰判斷同不同意：WebKit 在 network process，Firefox 在網頁的 process 自己看 header。比較在 `details.md`。

[RFC 0084](../0084-remaining-speedometer-apis/README.md) 做了 `PerformanceObserver` 和 Navigation Timing，這份接在它後面；[RFC 0206](../0206-cross-origin-data-filtering/README.md) 定了導覽的轉址時間在 Browser 過濾。

## 已決定的事項

2026-12-28，使用者決定。

1. **跨源、沒有同意的時間由 renderer 藏**：`net` 判斷同不同意，在 `ResponseHead` 上給一個 `timing_allow_passed`；renderer 照它把時間、大小和協定清掉，才交給 DOM。理由：Chromium、Firefox、WebKit 都在網頁的 process 裡藏；renderer 裡的 DevTools 靠完整的時間畫 Network 面板；no-cors 回應的 status 和 header 現在就原樣送到 renderer（RFC 0206 排除、留給另案的那一塊），只清時間擋不住什麼，開始和結束的時刻被攻破的 renderer 自己也量得到。不選「Browser 送出之前就清掉」：要替 DevTools 另開一條路。不選「DevTools 打開時才送完整的」：同一個頁面有兩種行為，測試要跑兩遍。代價是被攻破的 renderer 看得到跨源資源的連線細節；等 no-cors 的回應要過濾時，時間和 header 一起處理。RFC 0278 的路線圖原本傾向放在 Browser，那時沒看到 DevTools 在 renderer 裡用它。
2. **iframe 的 entry 放在第 3 段，由 Browser 送完整的**：Browser 照父文件的 origin 過濾好再送，多一則訊息；沒有同意的和載入失敗的由父文件自己補開始和結束。理由：回應、轉址和結束的時刻 Browser 都有，不必相信子 frame 的 renderer；過濾只有一個地方，也有 `RedirectChain` 的前例。不選「只給開始和結束」：同源的 iframe 少了連線的時間和大小。不選「這份不做」：要另開一份，而監測效能的 script 和 WPT 都會看它。代價是多一則 Browser 到 renderer 的訊息，照只給該看的規則要有雙網站的測試。
3. **`requestStart` 和 TLS 開始都量真的**：現在兩個都是代替的，`requestStart` 是連線結束（重用連線時是 `fetchStart`），`secureConnectionStart` 是連線開始；Chromium、Firefox、WebKit 都量真正的。`requestStart` 改成重用連線時是輪到它的那一刻：`net` 對同一個主機的 HTTP/1.1 請求一次最多 6 個，其他的排隊（`RequestGroups`），而 `request_start` 在排隊之前就取了，所以現在排隊會被算成在等伺服器。不選「只補排隊」、「都不補」：TLS 的時間還是代替的。
4. **TLS 開始掛在 rustls 的 session 儲存上量**：rustls 每次開始握手都先向 `ClientSessionStore` 要上次的 session，TCP 一連上就要。`net` 自己做 `ClientConfig`，把預設的儲存包一層，被問到時記下時刻，再照樣轉給裡面的；用 `tls_backend_preconfigured` 交給 reqwest。TLS 的設定（憑證驗證、ALPN）和 WebSocket 的 `build_websocket_tls_config` 共用一份。理由：不改任何第三方的程式，小程式也量過（`details.md` 的「量 TLS 開始」）。不選「換掉 reqwest」（直接用 hyper-util 和自己的 connector）：還量得到請求真正拿到連線的那一刻，但 reqwest 現在替 `net` 做的事都要自己接。不選「fork reqwest」：多一個要跟著上游更新的 fork。代價是「一開始握手就會問」是 rustls 現在的寫法，不是它保證的，所以要有測試守著，沒記到時退回連線開始。

## 待決定

無。

## 之後的可能

- D4：LCP、paint timing、Event Timing 用同一個 timeline 和 buffer 的規則。
- 103 Early Hints 的時刻。
- D5 的 `preload`、`prefetch` 加上自己的 `initiatorType` 和 `renderBlockingStatus`。
- no-cors 回應的 header、status 和時間一起在 Browser 過濾。

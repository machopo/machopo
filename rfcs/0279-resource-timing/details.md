# RFC 0279 的細節：Resource Timing

這份是 `README.md` 的補充：現況、每個成員從哪裡來、`initiatorType` 的對照、問 Chrome 的結果。結論和決定以 `README.md` 為準。Chromium 的部分是 2026-12-28 讀 `main` 的原始碼，標【照記憶】的沒有讀到。

## 現在的時間從哪裡來、到哪裡去

| 地方 | 做這份之前有什麼 |
| --- | --- |
| `net`（`crates/net/src/http.rs`、`url_loader.rs`） | 每個請求的 `LoadTiming`：開始（在排隊等連線之前取的）、DNS、連線（含 TLS）、收到 header、結束。沒有送出請求的時刻，也分不出 TLS（要補，`README.md` 的「已決定的事項」第 3 條） |
| `ResponseHead`（`crates/protocol/src/network.rs`） | 帶著 `timing`、`protocol`、`encoded_headers_length`、`was_fetched_via_cache`、所有的 header，原樣送到 renderer。過濾在 renderer 做，讓 DevTools 看得到原本的回應（`Cors::apply_tainting` 的註解） |
| 轉址（`RendererMsg::ReceivedRedirect`） | 每一跳的回應，也帶 `timing` |
| 結束（`CompletionStatus`） | 壓縮的大小和結束的時刻 |
| `RequestUrls`（`crates/renderer/src/loader.rs`） | 主執行緒每個還沒結束的請求，但沒有記什麼時候送出、誰要的 |
| 導覽 | 走另一條路：Browser 把轉址過濾成 `RedirectSummary`，`navigation_timing.rs` 算出時間，放在 window 的 `NavigationTiming` |

所以這份要多量的只有那兩個時刻，要多送的訊息只有 iframe 的。

`was_fetched_via_cache` 在驗證過（304）之後也是 `true`：`http_cache/transaction.rs` 的 `answer` 兩種情況都走 `from_cache`。所以換成三種的 `CacheState`。

## 每個成員從哪裡來

「藏」是沒過 TAO check 時的值。

| 成員 | 來源 | 藏 |
| --- | --- | --- |
| `name` | 一開始要的網址，不是轉址後的 | 照給 |
| `startTime` | renderer 送出請求的時刻 | 照給 |
| `duration`、`responseEnd` | 整個 body 收完；失敗的是失敗的時刻 | 照給 |
| `initiatorType`、`renderBlockingStatus` | 要的那一端給的 | 照給 |
| `redirectStart` | 有轉址時是 `startTime` | 0 |
| `redirectEnd` | 最後一次轉址收到 header 的時刻 | 0 |
| `fetchStart` | 有轉址時是最後一個請求的開始，否則是 `startTime` | `startTime` |
| `domainLookup*`、`connect*` | `LoadTiming` 的 `dns`、`connect`；沒開連線的用前一個時刻補 | 0 |
| `secureConnectionStart` | HTTPS 才有，是 TLS 開始（重用連線時是 `fetchStart`） | 0 |
| `requestStart` | 連線結束；重用的是輪到它的那一刻 | 0 |
| `responseStart`、`finalResponseHeadersStart` | 收到 header 的時刻 | 0 |
| `firstInterimResponseStart` | 0（沒有量 103） | 0 |
| `nextHopProtocol` | `ResponseHead::protocol`；用了快取的是空字串 | 空字串 |
| `transferSize` | 沒用快取：壓縮的大小加 300；直接用快取：0；驗證過：300 | 0 |
| `encodedBodySize`、`decodedBodySize` | `encoded_body_length`；整份交來的看它的長度，分段的是 `decoded_body_length` | 0 |
| `deliveryType` | 用了快取（含驗證過的）是 `cache`，否則空字串 | 空字串 |
| `serverTiming` | 解析 `Server-Timing` | 空的 |
| `responseStatus`、`contentType`、`contentEncoding` | 回應的 | 看的是 tainting，不是 TAO：`Opaque` 的是 0 或空字串 |

Chromium 有一個讓大小也看 tainting 的改動（`ResourceTimingUseCORSForBodySizes`），還是 `test`，沒有打開；這裡照打開之前的，看 TAO。三家在這一點不一樣：Firefox 的 `encodedBodySize`、`decodedBodySize` 已經看 tainting，WebKit 更嚴，跨源的一律是 0。

從快取來的，`encodedBodySize` 要是存著的那份的大小：`ResourceResponse::encoded_body_length` 在沒有經過網路時是 0，所以 `CacheState` 帶著存的長度。

## `initiatorType`

照 WPT 的 `resource-timing/initiator-type/` 和 Blink 的清單，並且問過 Chrome；清單外的一律是 `other`。machopo 還不會載入的（SVG 的 `<image>`、`<input type=image>`、`<track>`、背景以外的 `url()`、`@import`、manifest；`<a ping>` 不送請求）名稱先留著，會載入時就對。

| 誰要的 | 值 |
| --- | --- |
| `<img>`、`srcset`、`<picture>` | `img` |
| SVG 的 `<image>` | `image` |
| `<input type=image>` | `input` |
| `<body background>` | `body`（`<table>`、`<tr>`、`<td>` 的 `background` 是 `css`） |
| CSS 的 `url()`：背景、游標、`list-style-image`、`@font-face` | `css` |
| `<script>`、它 `import` 的 module | `script` |
| `<link rel=stylesheet>`、manifest | `link` |
| `modulepreload` | `script` |
| `fetch()`、XHR、`sendBeacon()` | `fetch`、`xmlhttprequest`、`beacon` |
| `<a ping>` | `ping` |
| `<video>`（含 `poster`）、`<audio>`、`<track>` | `video`、`audio`、`track` |
| `EventSource`、worker 的主腳本（classic 和 module 都是）、SVG 的 `<use>` | `other` |
| `<iframe>` | `iframe` |

## buffer 的步驟

照 Blink 的 `Performance::AddResourceTiming` 和 `FireResourceTimingBufferFull`：

1. 先給觀察 `resource` 的 observer，不管 buffer 滿了沒有。
2. 主要的還有位子，而且沒有排著 buffer 滿的事件：放進主要的，結束。
3. 否則放進次要的，`droppedEntriesCount` 加一；還沒排事件的話排一個 task。
4. 那個 task：次要的不是空的就重複：主要的滿了就發 `resourcetimingbufferfull`，再把放得下的搬過去；次要的一筆都沒有變少就全部丟掉，停下來。

`clearResourceTimings()` 只清主要的；`setResourceTimingBufferSize()` 只改上限，已經超過的不丟。

## 圖片和字型的快取

renderer 的圖片和字型有自己的快取（`crates/dom/src/image.rs` 的 `ImageCache`、`crates/renderer/src/web_fonts.rs` 的 `WebFontStore`），script 和樣式表每次都經過 Browser，所以一定有 entry。圖片快取已經記著每一張圖有哪些文件在用（`users`）：文件第一次用到、而且不是它自己載入的那一刻，加一筆時間都是現在、`transferSize` 是 0、`deliveryType` 是 `cache` 的；還在載入的等它結束再加，開始是這份文件要的時刻。字型一樣，`initiatorType` 是 `css`。要做到這件事，快取記著回應裡網頁可以知道的部分（`response_of`）。WPT 的 `cached-image-gets-single-entry.html` 查同一份文件第二次用不會多一筆。

## 藏時間的三個做法

| | (A) `net` 判斷、renderer 藏 | (B) Browser 清掉 | (C) DevTools 打開時才送完整的 |
| --- | --- | --- | --- |
| 網頁的 script 看得到跨源的細節 | 不會 | 不會 | 不會 |
| 被攻破的 renderer 看得到 | 會（header 和 status 本來就會） | 連線的細節不會；header 還是會 | 平常不會 |
| DevTools 的 Network 面板 | 不變 | 要另開一條路，不然跨源的沒有時間軸 | 不變；打開之前載入的沒有 |
| 要改的 | 一個 `bool` | 一條 Browser 到 DevTools 的路、`NetworkAgent` 要等兩邊的資料 | Browser 要知道哪個 frame 開著 DevTools，兩種行為各測一遍 |
| 每個請求的成本 | 沒有感覺 | 沒有感覺 | 沒有感覺 |
| Chromium | 這個 | — | 有些 header 只在另外的 `ExtraInfo` 事件送給 DevTools【照記憶】 |

三家瀏覽器都是 (A) 這一類（2026-12-28 讀各家的 `main`）：

| | 誰判斷同不同意 | 送進網頁的 process 的 | 在哪裡藏 |
| --- | --- | --- | --- |
| Chromium | network service（`CorsURLLoader::PassesTimingAllowOriginCheck`） | 完整的時間加 `timing_allow_passed` | renderer：`CreateResourceTimingInfo` 不填，getter 再擋一次 |
| WebKit | network process（`NetworkLoadChecker::checkTAO`） | 完整的 `NetworkLoadMetrics` 加 `failsTAOCheck` | web process：`PerformanceResourceTiming` 的 getter |
| Firefox | 網頁的 process（`HttpBaseChannel::TimingAllowCheck` 看回應的 header；轉址的結果跟著 channel 累積） | 完整的時間（`ResourceTimingStructArgs`） | 同一個 process：getter 問 `TimingAllowedForCaller` |

WebKit 另有一組只在打開 Web Inspector 時才收集的（對方的位址、TLS、送出的 header），像 (C)，但時間不在裡面，平常就會送。

導覽的轉址在 Browser 過濾，不是同一種情況：那些資料在 renderer 裡沒有別人用，DevTools 也不用。

選了 (A)（`README.md` 的「已決定的事項」第 1 條）。

## iframe 的三個做法

父文件看到的是子 frame 的導覽，兩份文件可能在不同的 process。三家的做法（2026-12-28 讀各家的 `main`）：

| | 誰告訴父文件 | 跨 process 的 | 沒有同意的 |
| --- | --- | --- | --- |
| Chromium | 子文件的 `DocumentLoader` 經過 frame 的 owner | 有，經過 Browser 轉（`ForwardResourceTimingToParent`） | 子文件不說，父文件自己補開始和結束 |
| Firefox | 子文件的 process（`HttpBaseChannel::MaybeReportTimingData`） | 有，經過 parent process 轉給父文件的 process，中間不過濾 | 完整的時間照送，getter 藏 |
| WebKit | 子文件的 process，直接加進父文件的 `performance` | 沒有：父 frame 不在同一個 process 時不加（`ResourceTimingInformation::addResourceTiming`） | getter 藏 |

三家都只算父文件引起的導覽，不算子文件自己換頁的。

machopo 跨網站的 iframe 在別的 process，所以照 WebKit 的話，廣告、影片這類跨網站的 iframe 都不會有。照 Chromium 和 Firefox 的話，要相信子 frame 的 renderer 報的時間；Browser 自己就有回應、轉址鏈和結束的時刻，不必問它，所以由 Browser 送（`README.md` 的「已決定的事項」第 2 條）。

## 量 TLS 開始

`README.md` 的「已決定的事項」第 4 條。2026-12-28 用一個 repo 外的小程式試過（Windows；reqwest 0.13.5、rustls 0.23.47，和 `Cargo.lock` 一樣；DNS 故意等 40 ms，伺服器收到連線後故意等 60 ms 才握手）：

| 情況 | 記到幾次 | DNS 結束 | TLS 開始 | 全部結束 |
| --- | --- | --- | --- | --- |
| TLS 1.3，第一次 | 1 | 52.1 ms | 54.4 ms | 224.3 ms |
| TLS 1.3，新連線、接回上次的 session | 1 | 46.2 ms | 47.4 ms | 125.2 ms |
| TLS 1.2，第一次 | 1 | 50.2 ms | 51.0 ms | 130.3 ms |
| TLS 1.2，新連線、接回上次的 session | 1 | 42.7 ms | 43.3 ms | 115.0 ms |
| 重用連線（1.2 和 1.3） | 0 | 沒有 | 沒有 | 不到 1 ms |
| 主機寫成 IP（1.2 和 1.3） | 1 | 沒有 | 0.6 ms | 75、81 ms |

兩個請求同時連不同的伺服器也不會記錯，因為握手在發請求的 task 裡做，和現在記 DNS、連線的方法一樣（task-local 的 `CONNECTING`）。

- 問的地方是 `take_tls13_ticket`：rustls 建 `ClientHello` 時先要 TLS 1.3 的 ticket，沒有才要 1.2 的，所以伺服器只會 1.2 時也問得到。
- reqwest 把 `Request` 的 extensions 丟掉，所以 hyper-util 的 `capture_connection`（請求拿到連線時通知）用不了；`requestStart` 只能是算出來的。
- `tls_backend_preconfigured` 不保證 semver：rustls 的版本和 reqwest 的對不上時，client 建不起來，每個請求都會失敗，升級時馬上看得到。

## 問 Chrome 的結果

2026-12-28 在 Windows 上用 Chrome 159.0.8154.113（headless）問的，兩個 origin 各一個本機的伺服器。

| 情況 | Chrome 159 |
| --- | --- |
| 中途取消，還沒收到 header（`AbortController`、XHR 的 `abort()` 和逾時、換掉或拿掉 `src`、`window.stop()`） | 有 entry，只有開始和結束，結束是取消的時刻 |
| 中途取消，已經收到 header（`fetch()` 的 body、媒體的 404） | 有 entry，時間和協定照給，`transferSize` 是 300，body 的大小、`responseStatus`、`contentType` 是 0 或空字串 |
| body 收到一半斷掉、比 `Content-Length` 短、解不開壓縮（`fetch()`、XHR、`<img>`、`<script>`） | 和成功的一樣，`responseStatus`、`contentType`、`contentEncoding` 都給；大小是收到的，解不開的 `decodedBodySize` 是 0 |
| iframe 移掉或換頁時還在路上的 | 在它原來的 `performance`（script 還拿著時）有 entry，只有開始和結束；移掉的當下就有，換頁的稍後 |
| signal 本來就 abort 了的 `fetch()` | 沒有 |
| `redirect: "manual"` 碰到轉址 | 有 entry，只有開始和結束 |
| 跨源的 `no-cors` 的 `fetch()` | 和下一列「一直不讀 body」的一樣：有，但 `no-store` 的沒有（script 永遠讀不到它的 body） |
| CSP 擋下的 `<img>`、`<script>`、module、樣式表、XHR、字型、背景圖 | 有 entry，開始和結束是同一刻 |
| CSP 擋下的 `fetch()`、`sendBeacon()`、`<video>` | 沒有 |
| 轉址之後才被 CSP 擋下的 | 有 entry，只有開始和結束，`fetch()` 也有 |
| `<script>`、`<link>` 載入中從文件拿掉 | 載入照樣完成，有完整的 entry |
| `fetch()` 收到 header 但一直不讀 body | 有：header 到了約 50 ms 後 Chrome 自己開始收，收完就有，大小（100 B 到 30 MB）、分段、跨源、404 都一樣；沒有 body 的馬上有。`Cache-Control: no-store` 的（和帶 `integrity` 的）不自己收，讀完或取消才有 |
| 媒體 | 一個請求一筆；3 MB 的 WAV 一次收完，之後 seek 不多要，所以只有一筆，`responseStatus` 是 206 |
| 沒過 TAO、CORS 失敗、連不上、找不到主機、不准連的 port、ORB 擋下的 | `fetchStart` 等於 `startTime`，其他時間都是 0 |
| 404、500（`fetch()`、`<img>`）、SRI 不合的 script | 和成功的一樣，`responseStatus` 照給 |
| 跨源、沒有 CORS 的樣式表裡的圖片和字型 | 沒有；樣式表自己過了 TAO 也一樣 |
| 有 CORS 的跨源樣式表、`<style>`、constructable、`style` 屬性裡的 | 有，`css` |
| 從 HTTP 快取來的（直接用、驗證過） | `nextHopProtocol` 是空字串，`transferSize` 是 0、300 |
| 別的文件已經載入過的圖片 | 開始和結束同一刻，`transferSize` 是 0，`encodedBodySize`、`responseStatus` 照給 |
| 同一份文件再用同一張圖 | 沒有第二筆，`clearResourceTimings()` 之後也沒有 |
| `modulepreload` | `script`（WPT 的清單也收） |
| SharedWorker 的主腳本 | 沒有 |
| `name` | 留著 `#fragment` |
| `droppedEntriesCount` | 照觀察的種類算：只觀察 `mark` 的是 0 |
| `load` 的 listener、XHR 的 `readyState` 4、`text()` 之後 | 都已經查得到 |

第一次問「不讀 body」時伺服器對每個回應都送 `no-store`，得到的是「讀完或取消才有」，照著做的第一版被 WPT 的 `resource-timing/` 抓出來（同一天）；伺服器改成不送之後重問，才是上面這樣。Chromium 的原因在 `BufferingBytesConsumer`：`no-store` 的 body 不多留一份。

第一次連一個 HTTP/2 的主機時，後面的請求會改走別的請求開好的連線（`Connecting::on_connection`）。它輪到的時刻比那條連線開好的早，等連線的時間還是會算成在等伺服器【推論】；要的話，用連線的本機位址記住每條連線什麼時候開好。

第 2 段的，2026-12-29 問的，同一個 Chrome：

| 情況 | Chrome 159 |
| --- | --- |
| worker 裡的 `fetch()`、XHR（同步的也是）、`import()` | 和 window 的一樣，算 worker 自己的，`fetch`、`xmlhttprequest`、`script` |
| `importScripts()` | `other`，返回時就查得到；404、連線斷掉的也有 |
| worker 裡取消的、XHR 逾時的 | 有，但當下還查不到，要到之後的 task；同步 XHR 逾時的返回時就有 |
| 跨源 `no-cors` 的 `fetch()` | 有，過了 TAO 的有大小，解開壓縮之後的也有（window 的也是） |
| dedicated worker 的主腳本 | 算開它的那一方的，`other`；第一個 `message` 之後查得到。`duration` 是負的（Chrome 的錯，machopo 照實際的時間）。轉址過的 `redirectStart` 也是 0 |
| 主腳本 404、連線斷掉、轉址到跨源，或載入中 `terminate()` | 沒有 |
| module worker 靜態 `import` 的 module 和 JSON | 算開它的那一方的，`script`；404 的也有 |
| 巢狀的 worker | 主腳本算外層 worker 的 |
| SharedWorker 的主腳本和靜態 `import` 的 | 沒有，兩邊都沒有 |
| worker 的 buffer | 自己的上限和 `resourcetimingbufferfull` |
| `EventSource` | `other`；每次連線結束時一筆，伺服器關掉的在 `error` 的 listener 裡查得到。開著的沒有，`close()` 之後一筆取消的 |
| `EventSource` 被 CSP 擋下 | 有，開始和結束是同一刻，`error` 的 listener 裡查得到；和 XHR 一樣，`fetch()` 則沒有 |
| `EventSource` 的 404、204、型別不對 | 有，和收到 header 之後取消的一樣（`responseStatus` 是 0）；`error` 的 listener 裡還查不到 |
| `serverTiming` | 每次讀都是新的陣列，裡面的物件一樣；不是 secure context 也有。沒過 TAO 的是空的，過了的 `no-cors` 也有；轉址的只看最後一個回應；從快取來的、收到 header 之後取消的、`navigation` 的也有 |
| `Server-Timing` 的 `dur` | 寫成引號裡的、`1e2`、`-1`、`+3`、`.5` 都算，`1e999` 是無限大；`1x`、`0x10`、`Infinity`、空的是 0；引號裡數字前面可以有空白，後面不行；重複的看第一個，參數的名稱不分大小寫 |
| `Server-Timing` 的格式 | 名稱和參數的值後面多出來的字跳過（`a b;dur=1` 是 `a`、1；`desc=b c` 是 `b`）；碰到沒有名稱的就停在那裡（`a,,b` 只有 `a`）；連續兩個 `;` 之後的參數不算 |
| `toJSON()` 的成員 | `Performance`：`timeOrigin`、`timing`、`navigation`，worker 只有 `timeOrigin`。entry：`name`、`entryType`、`startTime`、`duration`、`navigationId`，`mark` 和 `measure` 沒有 `detail`；`resource`、`navigation` 的接著列自己的，順序和 interface 的不同。拿 `PerformanceEntry.prototype.toJSON` 對 `resource` 的呼叫，也是全部的成員 |
| `toJSON()` 裡的物件 | `serverTiming` 是新的陣列，裡面是同樣的 `PerformanceServerTiming`；`confidence` 是 `PerformanceTimingConfidence` |
| `navigationId` | 同一份文件的每筆都一樣，是一個隨機的整數；iframe 有自己的，重新載入後換一個；worker 的是 0。`new PerformanceMark()` 的也是它那個 realm 的 |

第 3 段的，2026-12-29 問的，同一個 Chrome。「只有開始和結束」的，開始是設 `src` 的當下，結束是 iframe 的 `load`；其他成員是 0 或空字串：

| 情況 | Chrome 159 |
| --- | --- |
| 同源 | 完整的一筆，算父文件的，`iframe`、`non-blocking`，`name` 是要的網址（留著 `#fragment`）。404、500、沒有 `Location` 的 302、204、205 也是；204、205 沒有 `load`，照樣有 |
| 什麼時候查得到 | iframe 的 `load` 之前。結束是 body 收完，不等子文件的子資源和它裡面的 iframe |
| 跨源，沒有 `Timing-Allow-Origin` | 只有開始和結束；204 沒有 `load`，所以沒有 |
| 跨源，有 `Timing-Allow-Origin` | 時間、大小、協定、`serverTiming` 都給；`responseStatus` 是 0，`contentType`、`contentEncoding` 是空的，加上 CORS 的 header 也一樣 |
| 連不上、連線斷掉、不准連的 port、`X-Frame-Options`、`frame-ancestors`、父文件的 CSP 擋下（轉址之後才擋的也是） | 只有開始和結束 |
| 轉址，都是同源 | 完整的一筆，有轉址的時間。兩次以上的只有開始和結束 |
| 轉址，經過或到了別的 origin | 從離開父文件的 origin 起，每一個回應都要同意，父文件自己的伺服器也要；從別的 origin 再轉走之後，只有 `*` 和 `null` 算同意。`responseStatus`、`contentType` 不給 |
| 從 HTTP 快取來的 | `transferSize` 是 0，`deliveryType` 是 `cache`，沒有協定 |
| 沒有 `src`、`about:blank`、`data:`、`blob:`、`javascript:`、`srcdoc` | 沒有 |
| 子文件自己換頁、父文件設 `contentWindow.location` 或叫它 `reload()`、`target` 指到它的連結、`document.open()` | 沒有 |
| 下載、它顯示不了的型別 | 沒有，也沒有 `load` |
| 還在路上或 body 收到一半時換 `src` | 只有新的那一筆 |
| 還在路上或 body 收到一半時移掉 iframe、`window.stop()`；body 收到一半斷掉 | 沒有 |
| 在樹裡搬到別的地方 | 一筆，重新載入的那一次 |
| `src` 設成一樣的值 | 又一筆 |
| `src` 只換 fragment | 同源的沒有；別的 origin 的文件有一筆只有開始和結束的，網頁分不出它沒有載入 |

machopo 有幾種刻意和它不同，都是 Chrome 把先前那一次留到後來不相干的 `load` 才補，或者沒有照規範給：

- 還在路上時拿掉 `src` 或改給 `srcdoc`：Chrome 在新文件的 `load` 補一筆先前那個網址的，machopo 沒有。規範裡新的導覽會蓋掉還沒報告的開始時刻。跨源的 204 之後再設成 `about:blank`、同源的只換 fragment 之後再 `reload()`，也一樣。
- 兩次以上的同源轉址：machopo 給完整的（規範也是，每一跳都過得了 TAO）。
- `loading=lazy` 的 iframe：Chrome 只有開始和結束，machopo 和一般的一樣。
- 204 的 `contentType`：Chrome 是空的，machopo 照 header 給（規範也是）。

## WPT

2026-12-27 的全量量測（machopo `c8058b4b`，WPT `0f195499`）：`resource-timing/` 7／169，`server-timing/` 2／10（同一個檔在 window 和 worker 各算一次，所以比檔案數多）。

磁碟上 153 個測試檔，照檔名和內容的字面分（會重複）：

| 提到 | 檔數 | 哪一段 |
| --- | --- | --- |
| iframe、frame、`<object>`、`<embed>` | 48 | 第 3 段；`<object>`、`<embed>`、`<frameset>` 的留著不過 |
| `Timing-Allow-Origin` | 28 | 第 1 段 |
| worker | 22 | 第 2 段 |
| buffer 的方法 | 18 | 第 1 段 |
| preload、prefetch、web bundle | 4 | 不在範圍內 |

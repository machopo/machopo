# RFC 0279 的細節：Resource Timing

這份是 `README.md` 的補充：現況、每個成員從哪裡來、`initiatorType` 的對照、和 Chrome 不同的地方。結論和決定以 `README.md` 為準。Chromium 的部分是 2026-12-28 讀 `main` 的原始碼，標【照記憶】的沒有讀到。

## 現在的時間從哪裡來、到哪裡去

| 地方 | 現在有什麼 |
| --- | --- |
| `net`（`crates/net/src/http.rs`、`url_loader.rs`） | 每個請求的 `LoadTiming`：開始（在排隊等連線之前取的）、DNS、連線（含 TLS）、收到 header、結束。沒有送出請求的時刻，也分不出 TLS（要補，`README.md` 的「已決定的事項」第 3 條） |
| `ResponseHead`（`crates/protocol/src/network.rs`） | 帶著 `timing`、`protocol`、`encoded_headers_length`、`was_fetched_via_cache`、所有的 header，原樣送到 renderer。過濾在 renderer 做，讓 DevTools 看得到原本的回應（`Cors::apply_tainting` 的註解） |
| 轉址（`RendererMsg::ReceivedRedirect`） | 每一跳的回應，也帶 `timing` |
| 結束（`CompletionStatus`） | 壓縮的大小和結束的時刻 |
| `RequestUrls`（`crates/renderer/src/loader.rs`） | 主執行緒每個還沒結束的請求，但沒有記什麼時候送出、誰要的 |
| 導覽 | 走另一條路：Browser 把轉址過濾成 `RedirectSummary`，`navigation_timing.rs` 算出時間，放在 window 的 `NavigationTiming` |

所以這份要多量的只有那兩個時刻，要多送的訊息只有 iframe 的。

`was_fetched_via_cache` 現在在驗證過（304）之後也是 `true`：`http_cache/transaction.rs` 的 `answer` 兩種情況都走 `from_cache`。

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
| `nextHopProtocol` | `ResponseHead::protocol` | 空字串 |
| `transferSize` | 沒用快取：壓縮的大小加 300；直接用快取：0；驗證過：300 | 0 |
| `encodedBodySize`、`decodedBodySize` | `encoded_body_length`、收到的長度 | 0 |
| `deliveryType` | 用了快取（含驗證過的）是 `cache`，否則空字串 | 空字串 |
| `serverTiming` | 解析 `Server-Timing` | 空的 |
| `responseStatus`、`contentType`、`contentEncoding` | 回應的 | 看的是 tainting，不是 TAO：`Opaque` 的是 0 或空字串 |

Chromium 有一個讓大小也看 tainting 的改動（`ResourceTimingUseCORSForBodySizes`），還是 `test`，沒有打開；這裡照打開之前的，看 TAO。三家在這一點不一樣：Firefox 的 `encodedBodySize`、`decodedBodySize` 已經看 tainting，WebKit 更嚴，跨源的一律是 0。

從快取來的，`encodedBodySize` 要是存著的那份的大小：`ResourceResponse::encoded_body_length` 在沒有經過網路時是 0，要另外拿得到存的長度。

## `initiatorType`

照 WPT 的 `resource-timing/initiator-type/` 和 Blink 的清單；清單外的一律是 `other`。

| 誰要的 | 值 |
| --- | --- |
| `<img>`、`srcset`、`<picture>` | `img` |
| SVG 的 `<image>` | `image` |
| `<input type=image>` | `input` |
| `<body background>` | `body` |
| CSS 的 `url()`：背景、游標、`list-style-image`、`@font-face` | `css` |
| `<script>`、它 `import` 的 module、module worker | `script` |
| `<link rel=stylesheet>`、manifest | `link` |
| `modulepreload` | `other`（WPT 這樣寫） |
| `fetch()`、XHR、`sendBeacon()` | `fetch`、`xmlhttprequest`、`beacon` |
| `<a ping>` | `ping` |
| `<video>`（含 `poster`）、`<audio>`、`<track>` | `video`、`audio`、`track` |
| `EventSource`、classic worker、SVG 的 `<use>` | `other` |
| `<iframe>` | `iframe` |

## buffer 的步驟

照 Blink 的 `Performance::AddResourceTiming` 和 `FireResourceTimingBufferFull`：

1. 先給觀察 `resource` 的 observer，不管 buffer 滿了沒有。
2. 主要的還有位子，而且沒有排著 buffer 滿的事件：放進主要的，結束。
3. 否則放進次要的，`droppedEntriesCount` 加一；還沒排事件的話排一個 task。
4. 那個 task：次要的不是空的就重複：主要的滿了就發 `resourcetimingbufferfull`，再把放得下的搬過去；次要的一筆都沒有變少就全部丟掉，停下來。

`clearResourceTimings()` 只清主要的；`setResourceTimingBufferSize()` 只改上限，已經超過的不丟。

## 圖片快取

renderer 只有圖片有自己的快取（`crates/dom/src/image.rs` 的 `ImageCache`），script 和樣式表每次都經過 Browser，所以一定有 entry。圖片快取已經記著每一張圖有哪些文件在用（`users`）：文件第一次用到、而且不是它自己載入的那一刻，加一筆時間都是現在、`transferSize` 是 0、`deliveryType` 是 `cache` 的。WPT 的 `cached-image-gets-single-entry.html` 查同一份文件第二次用不會多一筆。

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

## 開始時要先探測的

用 Chrome for Testing 問，照結果做（最後一條看 `net` 自己）：

- 中途取消的（`AbortController`、換掉 `src`、文件離開）有沒有 entry。
- 媒體分好幾次要（`Range`）的檔案有幾筆。
- 跨源、沒有 CORS 的樣式表裡的字型和圖片：WPT 說沒有，Blink 的 `IsFromOriginDirtyStyleSheet` 也這樣做；要確認 constructable 和 `<style>` 的。
- 沒過 TAO 的失敗請求，`fetchStart` 是不是等於 `startTime`。
- 第一次連一個 HTTP/2 的主機時，後面的請求會改走別的請求開好的連線（`Connecting::on_connection`）。它輪到的時刻比那條連線開好的早，等連線的時間還是會算成在等伺服器【推論】；要的話，用連線的本機位址記住每條連線什麼時候開好。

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

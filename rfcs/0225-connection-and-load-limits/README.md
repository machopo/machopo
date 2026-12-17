# RFC 0225：連線數和載入數的上限

- 開始日期：2026-12-17
- 狀態：✅ 已完成：2026-12-17（驗收和做過的檢查在 [`progress.md`](progress.md)）
- 路線圖：[RFC 0203](../0203-process-boundary-roadmap/README.md) 的 C2 縮小後留下的「每個 renderer 沒完成的載入數」，加上當初移出路線圖的 `net` 連線數上限（RFC 0203 的「已決定的事項」第 4 條、第 22 條）。
- 細節：無（當時的程式和三家的做法都在這份裡）

## 摘要

做這份之前，machopo 對同一個 host 同時開的連線、所有連線的總數、一個 renderer 同時發的載入都沒有上限：頁面發幾千個請求，Browser 就開幾千條連線。這份做了正常的頁面碰得到的三件：

- **每個 host 同時最多 6 個 HTTP/1.1 的請求**，使用中的連線因此最多 6 條（Chromium、Firefox、WebKit 都是每個 host 6 條）：`HttpTransport::send` 進 reqwest 之前拿名額，名額跟著回應的 body 走。握手時知道說 HTTP/2 的 host 不數，HTTP/2 不受影響。
- **每個 renderer 同時最多 2,700 個載入**（Chromium 的數字）：超過的立刻以 `ERR_INSUFFICIENT_RESOURCES` 失敗，頁面看到的和 Chrome 一樣。
- **不設全部連線的總數上限，改成照 Chromium 把 Browser 的 fd 上限調高**：另外三家的總數上限都搭配「滿了先關閒置的連線」，reqwest 的連線池做不到；只設上限、不關閒置的，會讓正常的多分頁瀏覽卡住（「理由和其他做法」）。

## 動機

做這份之前的情況：

- `crates/net/src/http.rs` 的 reqwest client 只設了 30 秒的連線逾時。它底下 hyper-util 的連線池不限同時進行中的連線數，閒置的連線留 90 秒。
- 每個 renderer 的載入在 Browser 裡是一張表（`crates/browser/src/render_process_host.rs` 的 `Loads`），放進去之前不查有幾筆。
- Browser 不調 fd 的上限，用啟動它的環境給的 soft limit：常見的是 1,024（這台 Fedora 的終端機給 1,048,576），macOS 是 256（Chromium 的 `IncreaseFdLimit` 的註解）。

寫路線圖時（2026-12-12，`../0203-process-boundary-roadmap/details.md` 的「個數沒有上限」）量到的：

| 頁面 | machopo | Chrome |
| --- | --- | --- |
| 3,000 個連到不回應的伺服器的 `fetch()` | Browser 開了 3,000 條連線（fd 23 → 3,029） | 同時 6 條 |
| 10,000 個小的 `fetch()` 同時發 | 同時 10,000 條連線，全部成功；Browser 133 → 646 MiB | 超過每個 process 上限的被拒絕 |
| 同上，Browser 的 fd 上限設成 1,024 | 約三分之二拿不到連線 | — |
| 1,000 個不讀的 `fetch()`（每個 8 MiB） | 1,000 個都拿到回應的開頭；Browser 140 → 1,603 MiB | 同時 6 個 |

這些情境在 K2 的壓力測試裡記成預期失敗（理由是 `docs/limitations.md` 的「網路」），這份做完都通過：

- `fetches-to-a-silent-server`：`browser-files`；
- `small-fetches-at-once`：`browser-memory` 和 `browser-files`；
- `fetches-unread-at-once`：`browser-memory`（Windows 另外 `browser-files`）。

正常的頁面也碰得到：一頁同時要幾十個子資源時，machopo 對同一個 HTTP/1.1 的伺服器一次開幾十條 TCP 連線。listen backlog 小的伺服器可能觸發 SYN 重傳（Linux 預設等 1 秒）或限流。

### 目標

1. 對同一組（scheme、host、port）同時最多 6 個 HTTP/1.1 的請求在跑，使用中的連線因此最多 6 條；閒置的連線每組最多留 6 條。第 7 個請求等前面的做完，和 Chrome 一樣。
2. 說 HTTP/2 的組不受影響：TLS 握手時知道是 HTTP/2，等著的請求立刻放行。
3. 等名額的時間不算進連線逾時（30 秒）和等回應開頭的逾時（60 秒）：名額在進 reqwest 之前拿。
4. 每個 renderer 同時最多 2,700 個載入，超過的立刻失敗，renderer 不被結束。
5. Browser 啟動時照 Chromium 調高 fd 的 soft limit。
6. K2 的三個情境（`fetches-to-a-silent-server`、`small-fetches-at-once`、`fetches-unread-at-once`）轉成通過。
7. 子資源多的頁面從 HTTP/1.1 的伺服器載入，不比今天慢太多（每個 host 6 條是 Chrome 的速度；「分階段」的第 3 步量）：伺服器不延遲時和今天的差在雜訊裡；每個回應延遲 50 ms 時以 Chrome 為準，`loadEventEnd` 的中位數不比 Chrome 慢超過 10%（第 8 條）。

### 不在範圍內

- **所有連線的總數上限**：要能在滿的時候關閒置的連線，等自己的連線池（「之後的可能」）。
- **連線池照網站分區**（Chromium 的 `NetworkAnonymizationKey`）：今天的連線池不分區，這份照舊。
- **請求的優先序**（Chromium 的 `ResourceScheduler`、WebKit 的 `NetworkLoadScheduler`）：等連線的請求照先來後到。
- **WebSocket**：它的連線不經過 reqwest 的連線池，已經有每個 renderer 255 條的上限。
- **`keepalive` 的配額**（規範的每個 fetch group 64 KiB）：文件還在時算進第 4 條的上限；文件離開之後，還在跑的 `keepalive` 請求離開 renderer 的表、自己跑完，照舊沒有上限（第 2 步實作時查到：取消的訊息帶著 `client_gone` 時，表裡的那一筆先拿掉）。
- C2 其他的項目（Browser 裡的佇列、frame、worker、port 的個數等）：延後（RFC 0203 的第 22 條）。

### 更新的 `docs/limitations.md` 條目

- 「網路」的「HTTP/1.1 沒有每個 host 同時最多 6 條連線的上限……」那一條：改寫成每個 host 6 個 HTTP/1.1 的請求、每個 renderer 2,700 個載入，留下沒有總數上限、不分區、沒有優先序（等著的請求照先來後到）、`keepalive` 在文件離開之後不算。
- 「網路」的「同時對同一個 HTTPS 伺服器發出的請求，在第一條連線由 ALPN 確認是 HTTP/2 之前各開一條連線……」那一條：改成最多 6 條。
- 「網路」的沒有 body 的回應後面多送 byte 的那一條：加上 GET 這類安全的方法換一條重送（第 5 條）；不再取消的子資源那一條：加上它們佔著名額。
- 「Script」加上 `fetch()` 的 body 在 `read()` 之後才到時不算進了 script（第 1 步跑 WPT 時查到，做這份之前就有，在這份之外修）。
- K2 的三個情境的 `[expected]` 拿掉（Windows 那一行也是，第 9 條）。

## 設計概要

頁面看到的：

- 對同一個 HTTP/1.1 的 host 同時發 10 個請求，前 6 個馬上出去，後 4 個等前面的完成、連線還回來再出去。HTTP/2 的 host 10 個都在同一條連線上馬上出去。
- 一個 HTTP/1.1 的 host 開了 6 個 `EventSource`（或 6 個不讀完的串流 `fetch()`），第 7 個請求等到其中一個關掉。Chrome 和 Firefox 也是這樣；HTTP/2 沒有這個問題。
- 一個 renderer 同時有 2,700 個沒完成的載入時，下一個 `fetch()` 以 `TypeError` 失敗，`<img>` 收到 `error`，同步 XHR 丟 `NetworkError`，dedicated worker 的 script 收到 `error`。前面的完成之後，新的照常成功。

改 `net` 的人看到的：

- 上限在 `HttpTransport::send`：拿到名額才把請求交給 reqwest，名額放在回應的 body（`HttpBody`）裡，和 reqwest 的 `Response` 一起丟掉。
- connector 多一層（`LearnHttp2`，疊在量連線時間的 `ConnectTiming` 上）在握手完成時記下這組是不是 HTTP/2。組的表和名額在 `request_groups.rs`。

## 詳細設計

### 1. 每組 6 個請求

- **組**：請求的 URL 的 scheme、host、port。`url` 已經正規化過，和 hyper-util 的連線池的 key 一樣分。
- **名額**：每組一個 tokio 的 `Semaphore`，6 個名額，照先來後到。組的表（`HashMap`，在 `HttpTransport` 共用的狀態裡，上鎖）在一組沒有人拿著、也沒有人在等時拿掉那組，大小跟著進行中的請求走。名額要跟著回應的 body 走出 `send`，所以用 `Arc<Semaphore>` 的 owned permit；一個請求拿一次，不在熱路徑上。
- **拿名額**：`send` 在進 reqwest 之前拿，在等回應開頭的 60 秒逾時外面，reqwest 的 30 秒連線逾時也不受影響。keep-alive 的連線被伺服器關掉、重送的（`send` 裡的迴圈）用同一個名額。
- **還名額**：名額放在 `HttpBody` 的 `source` 裡，和 reqwest 的 `Response` 在一起：
  - 讀完、讀到錯誤、讀逾時：今天的程式就是把 `source` 設成 `None`，名額跟著還；
  - 頁面取消、文件離開、renderer 結束：`HttpBody` 被丟掉，名額跟著還；
  - 回應的開頭之前失敗或被取消：名額還在 `send` 的 future 裡，跟著還；
  - HTTP cache 回的 body 不經過 `send`，不拿名額。

  HTTP/1.1 的連線在 hyper 那邊也正好忙到這一刻（讀完放回連線池，讀到一半丟掉就關掉），所以名額佔著的時間，就是這一側佔著那條連線的時間。這是 drop 保證的，不靠哪裡記得呼叫「還」。
- **晚還的一種**：頁面不讀 body 時 `net` 不讀 hyper 的 body。伺服器這時關了連線，下一次讀才知道，這段期間名額佔著，到頁面讀、取消、離開或 renderer 結束為止。Chromium 也是：它也不讀 socket，那條 socket 照樣算在 6 條裡。
- **轉址**：每一跳是一次 `send`、一個名額；轉址的 body 不讀，丟掉就還。等 renderer 回答轉址之前就丟掉那一跳的 body（第 1 步查到原本留著，連線和名額跟著佔著）。
- **連線上多出來的 byte**：伺服器在沒有 body 的回應（304、204、HEAD 的回應）後面多送了 byte 時，hyper 要等連線閒著才發現、關掉它。等名額的請求在連線還回來的那一刻就拿去用，會讀到那些 byte、讀不懂回應的開頭。這時安全的方法照重送的規則重送（伺服器收到第二次），其他方法失敗。「請求是不是自己開的連線」看它實際走的那條：hyper-util 讓請求開的連線和連線池賽跑，開的那條 connector 做完、handshake 還沒做完時，還回來的那條先到，請求走那一條；比對兩條的本機位址（`HttpInfo`）。Chromium 不重用多出 byte 的連線（`HttpStreamParser::CanReuseConnection`），Firefox 讀下一個回應時跳過它們（`nsHttpTransaction::ParseHead`，最多 128 KiB）。第 1 步跑 WPT 時發現（第 5 條）。
- **閒置的連線**：不佔名額。reqwest 的 `pool_max_idle_per_host` 設 6，每組最多留 6 條閒置的。一組的連線平常最多 6 條。最壞是使用中 6 條加閒置 6 條：請求拿到別人還回來的連線時，它自己開到一半的連線在背景開完、放進池子（hyper-util 的 `one_connection_for`）。

### 2. HTTP/2 不數

- **握手時記**：connector 多一層 `LearnHttp2`（疊在 `ConnectTiming` 上）在連線開好時看 `connected().is_negotiated_h2()`（reqwest 的 `Conn` 實作了 hyper-util 的 `Connection`）。reqwest 給這一層的請求型別（`Unnameable`）看不到 URL，所以組從 task-local 讀：`send` 在 `CONNECTING` 旁邊多設一個 `GROUP`（組和組的表），這一層在 `call` 裡讀，在連線開好時記。這靠的是 hyper-util 在請求自己的 task 裡開始開連線，`ConnectTiming` 已經靠這一點。讀不到時不記，靠下一點。
- **回應時記**：`send` 拿到回應時，版本是 HTTP/2 就記成 HTTP/2，是 HTTP/1.x 就記成 HTTP/1.1。
- **記成 HTTP/2 之後**：把這組的 `Semaphore` 關掉（`close`），正在等的立刻醒來、不拿名額就出去，之後的請求也不拿。
- **記回 HTTP/1.1**：每開一條新連線、每個回應都更新。伺服器從 HTTP/2 換成 HTTP/1.1 時，這組換一個新的 `Semaphore`，恢復上限；換的那一刻已經放出去的請求，會在上限外多開幾條。
- **紀錄的上限**：記著「是 HTTP/2」的組最多 1,024 組，滿了丟最久沒用的。丟掉的組回到上限，下一個握手或回應再記上。WebKit 記最多 128 個 HTTP/1.x 的 origin（`NetworkLoadScheduler`）。
- **第一次連 HTTP/2 的 host**：ALPN 確認之前，前 6 個請求出去，第 7 個以後等第一個握手完成。今天它們每個都各開一條連線、各自握手（`docs/limitations.md` 的「網路」），不會比較快。

### 3. 每個 renderer 2,700 個載入

`fetch_for_renderer` 把載入放進 `Loads` 之前，在同一次上鎖裡查表裡有幾筆：

- 已經 2,700 筆時，立刻回 `NetErrorCode::InsufficientResources`（`ERR_INSUFFICIENT_RESOURCES`），和 `file:` 被擋的時候一樣用 `answer_at_once`，記 `debug`（第 6 條）。
- 算的是表裡的每一筆：非同步的 `FetchResource`（main thread 和 worker 的）、同步 XHR、dedicated worker 的主 script；`blob:`、`data:`、`file:` 的也算。Chromium 只算經過 `NetworkContext` 的（blob 的不算）。這裡要擋的是 Browser 替一個 renderer 做的事，全部算比較簡單。
- 不算：導覽（Browser 自己發的，Chromium 也不算）、WebSocket（有自己的上限）。
- 2,700 是 Chromium 的 `kMaxOutstandingRequestsPerProcess`。Chrome 在 `small-fetches-at-once` 裡長了 136 MiB、在 `fetches-to-a-silent-server` 裡長了 151 MiB（K2 的情境檔的註解）；machopo 一個等著的載入在 Browser 裡約 10 KiB，同樣的兩個情境長了 42 MiB 和 27 MiB（`progress.md`）。
- renderer 這一側不先查：Browser 回的是一般的網路錯誤，不是壞訊息，所以規則 4（「兩邊都檢查」）不適用。

### 4. fd 的上限

`shell` 在 Browser 啟動的最前面調高 `RLIMIT_NOFILE` 的 soft limit，照 Chromium 的 `BrowserMainLoop::IncreaseFdLimit`：

- Linux：調到 hard limit；
- macOS：調到 8,192（超過 hard limit 時用 hard limit）；
- Windows：沒有這個上限，不做。

用 `rustix::process::setrlimit`（安全的 API，`rustix` 已經是 workspace 的依賴）。調不上去時記 `warn`，照常啟動。renderer 的 process 由它的 sandbox 自己設，不受影響。

### 測試

- **`net` 的整合測試**（`crates/net/tests/it/`），用 `test_server`：
  - 10 個請求到 keep-alive 伺服器上一個先不回答的 route：伺服器同時只收到 6 個請求、6 條連線；放行之後 10 個都完成。
  - 不同 host（`url_for_host`）的請求不互相佔名額。
  - 每一種還名額的路各一個測試，確認這組進行中的請求回到 0（測試用的查詢）：讀完、讀到一半伺服器斷線、讀逾時、讀到一半丟掉、轉址、開頭之前失敗、keep-alive 斷掉重送。
  - HTTP/2：`test_server` 加一個 HTTPS、ALPN h2 的伺服器（hyper 的 HTTP/2 server，已經跟著 reqwest 編進來）。同時發 20 個請求，伺服器同時收到 20 個、連線不超過 6 條。先記成 HTTP/2 的組換成只說 HTTP/1.1 的伺服器之後，恢復上限。
- **`browser` 的測試**：一個 renderer 第 2,701 個載入回 `InsufficientResources`、renderer 沒被結束；完成一個之後，下一個成功。
- **`shell` 的整合測試**：頁面裡 2,700 個連到不回答的伺服器的 `fetch()`，再一個是 `TypeError`；拿掉一個（`AbortController`）之後，下一個不是。
- **fd**：`shell` 的測試讀 Browser 的 soft limit，在 Linux 上等於 hard limit。
- **K2**：三個情境的 `[expected]` 拿掉，Windows 的那一行（`fetches-unread-at-once` 的 `browser-files`）也一起拿掉（第 9 條），`test.py boundary` 在 Linux 上跑；Windows 上的結果另外確認。
- **WPT**：本機跑 `fetch/api/`、`eventsource/`、`xhr/`。這些頁面同時開的連線多，Chrome 有每個 host 6 條的上限也過，所以預期不變。第 3 步另外跑 `resource-timing/`、`navigation-timing/`、`preload/`、`html/semantics/embedded-content/the-img-element/`，和 `main` 逐個測試比結果（第 10 條）。
- 每一步跑 mutation test。

### 分階段

1. **`net` 的上限**：第 1、2 節，加上 `net` 的測試和 `test_server` 的 HTTP/2；第 4 節的 fd 上限。
2. **每個 renderer 的載入數**：第 3 節，加上 `browser` 和 `shell` 的測試；量 2,700 個等著的載入在 Browser 裡多少錢。
3. **量和收尾**：
   - K2 的三個情境；
   - 子資源多的頁面（`tests/sites/` 裡的幾頁，從本機的 HTTP/1.1 伺服器）載入的時間，改前改後（第 7、8 條）；
   - 多跑的 WPT 目錄，和 `main` 比（第 10 條）；
   - `docs/limitations.md`、`docs/architecture.md` 的 `net`。

## 缺點

- **對 HTTP/1.1 的 host 同時開很多長的請求的頁面會變慢**：第 7 個以後的要等。Chrome、Firefox、WebKit 都是這樣，網頁應該已經照這個寫，但以前在 machopo 上能動、依賴更多連線的頁面會變慢。子資源多的頁面在有來回時間時也變慢：每個回應延遲 50 ms 時，`tests/sites/` 的 gutenberg（37 張圖）從 176 ms 變成 428 ms，Chrome 是 466 ms；不延遲時沒有變慢（94 ms 變成 86 ms，`progress.md`）。
- **等著的請求照先來後到，不看優先順序**：Chromium 每組等著的請求照優先順序排、同一個優先順序先來先出（`TransportClientSocketPool` 的 `unbound_requests_` 是 `PriorityQueue`），machopo 的請求沒有帶優先順序到 `net`，`Semaphore` 照先來後到：頁面先發的大量圖片會擋住之後的 script 和 stylesheet。要照優先順序，得先讓請求帶著它（2026-12-17 第 1 步實作時查到，記在 `docs/limitations.md`）。
- **數的是請求，不是連線**：一組最壞 12 條連線（使用中 6 條、閒置 6 條），Chromium 是閒置的也算、合計 6 條。
- **HTTP/2 的紀錄會過時**：伺服器從 HTTP/2 換成 HTTP/1.1 的那一刻，已經放出去的請求會在上限外多開幾條。task-local 讀不到時（hyper-util 改了開連線的地方），要等第一個回應才知道是 HTTP/2，這段期間 HTTP/2 也只有 6 個請求在跑；第 2 節的測試會發現。
- **沒有總數上限**：頁面碰很多個 host 時（每個 host 6 條、每個 renderer 2,700 個載入），連線數照舊沒有上限。這份靠調高 fd 的上限讓它少出事，真正的上限等自己的連線池。
- **2,700 個以後的請求失敗，不排隊**：同時發超過 2,700 個請求的頁面會壞，和 Chrome 一樣。Firefox 和 WebKit 沒有這個上限，在那兩家能動。

## 理由和其他做法

**每個 host 的上限放在哪裡**：

| 做法 | 優點 | 缺點 |
| --- | --- | --- |
| A. connector 的 layer 數連線（2026-12-17 先確認，同一天改掉） | 數的是連線，閒置的也算，和三家一樣 | **做不到**：reqwest 要這一層原樣回傳它自己的 `Conn`，`Conn` 沒有公開的建構方式，名額掛不上連線；hyper 什麼時候丟掉連線，這一層也看不到 |
| **B. `HttpTransport::send` 數請求，HTTP/2 的組不數（採用）** | 名額跟著拿著連線的 `Response` 走；等名額在進 reqwest 之前，逾時和背景開的連線都不受影響 | 數的不是連線，一組最壞 12 條；要記哪些組是 HTTP/2 |
| C. 拿掉 reqwest，直接用 hyper-util 加自己的 connector | connector 看得到 URL、能包連線，可以照 A 數連線 | 規模 M：TLS、ALPN、錯誤對應都要重寫；hyper-util 的連線池一樣不能關閒置的連線，總數上限還是做不了，換到的只有閒置的也算進 6 條 |
| D. 換掉連線池，自己做（Chromium 的 `ClientSocketPool`） | 什麼都能做：總數、關閒置的、優先序、分區 | 規模 L：TLS、ALPN、HTTP/2 的共用、重試都要自己接；這份要的只是兩個數字 |

**總數上限**：

| 做法 | 結果 |
| --- | --- |
| **A. 不設，調高 fd 的上限（採用）** | 正常的瀏覽不會卡；fd 用完的機會小很多。頁面碰很多個 host 時連線數照舊沒有上限 |
| B. 256 條，閒置的也算，滿了等 | reqwest 的連線池不能叫它關閒置的連線，其他 host 的閒置連線要 90 秒才關。開很多分頁時，新的 host 可能卡到 90 秒。另外三家都會先關閒置的，這是 machopo 才有的卡 |
| C. 256 個，只算 HTTP/1.1 上進行中的請求 | 數得出來（第 1 節的名額），但 HTTP/2 的連線和閒置的都不算，fd 一樣沒有上限；Firefox 也只算使用中的，但它同時會關閒置的 |
| D. 自己的連線池 | 同上表的 D |

**2,700 個之後失敗還是排隊**：失敗是 Chromium 的做法，Browser 什麼都不用留；排隊的話 Browser 要替 renderer 留排著的請求（含 body），等於沒有上限。Firefox、WebKit 沒有這個上限（「先例」）。

**數字**：每個 host 6 條三家都一樣；2,700 是 Chromium 的；fd 照 Chromium。

## 先例

這次讀的原始碼（2026-12-17，各專案的 `main`）：

- **Chromium**：
  - `net/socket/client_socket_pool_manager.cc`：每個 group 6 條（WebSocket 255 條）、每個 pool 的 soft cap 256 條、每個 proxy 128 條。group 包含 scheme、host、port、privacy mode 和網路分區。
  - `net/socket/transport_client_socket_pool.cc`：總數滿時先關別的 group 的一條閒置連線（`CloseOneIdleSocketExceptInGroup`）。閒置的不算「卡住」（`IsStalled`）。
  - `net/socket/socket_pool_additional_capacity.h`、`net/base/features.cc`：256 之上再加一段隨機的容量（`kTcpSocketPoolLimitRandomization`，預設開），擋跨網站用「連線池滿了沒」來追蹤。
  - `net/socket/client_socket_pool.cc`：用過的閒置連線留 5 分鐘。
  - `services/network/network_context.{h,cc}`、`url_loader_factory.cc`：每個 process 沒完成的請求最多 2,700 個（`kMaxOutstandingRequestsPerProcess`），超過的立刻以 `ERR_INSUFFICIENT_RESOURCES` 完成。`keepalive` 另有上限。
  - `content/browser/browser_main_loop.cc`：`IncreaseFdLimit`，Linux 調到 hard limit，其他調到 8,192。
  - `services/network/resource_scheduler/resource_scheduler.cc`：頁面載入時延後低優先的請求，每個 host 6 個。這份不做。
- **Firefox**：
  - `modules/libpref/init/all.js`：總數 900 條（Android 128）、每個 server 6 條、`urgent-start` 的請求每個 host 可以多開 3 條、閒置的連線留 115 秒。
  - `netwerk/protocol/http/nsHttpConnectionMgr.cpp`：總數只算使用中的；快滿時先關閒置的；總數再依 socket 的上限往下調。
  - `netwerk/ipc/NeckoParent.cpp`、`netwerk/protocol/http/HttpChannelParent.cpp`：沒看到每個 content process 的請求上限。
- **WebKit**：
  - `Source/WebCore/platform/network/soup/SoupNetworkSession.cpp`（Linux 的 libsoup）：`max-conns` 256、`max-conns-per-host` 6。
  - `Source/WebKit/NetworkProcess/cocoa/NetworkSessionCocoa.mm`：沒有設每個 host 的上限，用 CFNetwork 的預設（Apple 的文件寫 macOS 6 條，沒讀到原始碼）。
  - `Source/WebKit/NetworkProcess/NetworkLoadScheduler.cpp`：頁面載入時低優先的同時最多 2 個。
  - `Source/WebKit/NetworkProcess/NetworkConnectionToWebProcess.cpp`：沒看到每個 web process 的請求上限。
- **reqwest 0.13.5、hyper-util 0.1.21**（`~/.cargo/registry` 裡的原始碼）：`connect_timeout` 是最外層；閒置的先到時，開到一半的連線在背景開完（`one_connection_for`）。

照做的：每個 host 6 條（三家）、每個 process 2,700 個（Chromium）、fd 的上限（Chromium）。不照做的：總數上限和關閒置的連線、分區、優先序（「之後的可能」）。

## 已決定的事項

2026-12-17：

1. **每個 host 的上限數的是 HTTP/1.1 上進行中的請求，在 `HttpTransport::send`**（第 1、2 節）：每個 scheme、host、port 6 個，名額跟著回應的 body；握手的 ALPN 或回應的版本是 HTTP/2 的組不數。同一天先確認的是「在 reqwest 的 connector 外面包一層數連線」，查測試的寫法時發現做不到：reqwest 要那一層原樣回傳它自己的 `Conn`，沒有公開的建構方式，名額掛不上連線，也看不到 hyper 什麼時候丟掉連線；改成這個做法，重新確認。不選拿掉 reqwest、直接用 hyper-util：規模 M，總數上限一樣做不了，換到的只有閒置的也算進 6 條。不選自己做連線池：規模 L，這份要的只是兩個數字。
2. **不設所有連線的總數上限，改成照 Chromium 調高 Browser 的 fd 上限**（第 4 節）：另外三家的總數上限都搭配「滿了先關閒置的連線」，reqwest 的連線池做不到；只設上限不關閒置的，開很多分頁時新的 host 可能卡到 90 秒，比今天差。只算使用中的做不到：這一層看不出連線有沒有在用。總數上限等自己的連線池（「之後的可能」）。
3. **每個 renderer 同時最多 2,700 個載入，超過的立刻以 `ERR_INSUFFICIENT_RESOURCES` 失敗**（第 3 節）：照 Chromium 的 `kMaxOutstandingRequestsPerProcess`；算 `Loads` 裡的每一筆（`blob:`、`data:`、`file:`、同步 XHR、dedicated worker 的主 script 也算），不算導覽和 WebSocket。不選排隊：Browser 要替 renderer 留排著的請求和 body，等於沒有上限。

4. **HTTP/2 用 `test_server` 加的 HTTPS、ALPN h2 伺服器測**（「測試」）：HTTP/2 被誤限成 6 個請求是第 1 條最大的風險，要在 `cargo test` 裡守著。不選只靠 WPT：machopo 的 WPT runner 沒有開 h2，WPT 也只在本機跑。

5. **重用的連線上讀不懂回應的開頭時，安全的方法（GET、HEAD、OPTIONS、TRACE）重送**（第 1 節的「連線上多出來的 byte」）：第 1 步跑 WPT 時發現，等名額的請求在連線還回來的那一刻就拿去用，hyper 還沒發現前一個回應後面多出來的 byte（伺服器給 304 送了 body），下一個請求讀到它們、失敗（`xhr/send-redirect.htm`）。沿用重送的規則：重送到請求自己開了連線為止。伺服器會收到第二次，安全的方法重送無害；其他方法照舊失敗（記在 `docs/limitations.md`）。同時修掉判斷「自己開的連線」的一個漏洞：請求開的連線在 connector 做完之後、handshake 之前，連線池先還回一條，請求就走那一條，卻被記成自己開的（不重送，`LoadTiming` 也報了那條沒用到的連線的時間）；有了每組 6 個之後等名額的請求常碰到。改成比對請求實際走的連線（回應和錯誤帶著的 `HttpInfo` 的本機位址）和開的那條。不選 fork hyper、照 Chromium 不重用多出 byte 的連線（`HttpStreamParser::CanReuseConnection`）或照 Firefox 跳過它們（`nsHttpTransaction::ParseHead`）：根本的解法、其他方法也對，但 hyper 今天不是 fork，規模 M。不選不修：這種伺服器真的有，加上排隊之後 GET 會壞。
6. **超過 2,700 個時只記 `debug`**（第 3 節）：第 2 步實作時提出，原本寫的是記 `warn`。頁面的 console 已經為每個失敗的載入印出錯誤碼和網址；Chromium 在這條路什麼都不記（`url_loader_factory.cc`）；Firefox、WebKit 沒有這個上限。不選每個都記 `warn`：一個頁面一次發 10,000 個就有約 7,300 行，頁面可以用它灌爆 Browser 的 log。不選每個 renderer 碰到上限時記一次 `warn`：要多一個狀態。
7. **載入時間用一次性的腳本量**（「分階段」的第 3 步）：`tests/sites/` 的 `gutenberg-28885`（HTML 和 37 張圖，同一個 host 38 個請求）和 `todomvc`（10 個請求），另外兩頁的子資源不到 6 個，量不出差別。伺服器是 HTTP/1.1 keep-alive，每個回應延遲 0 ms 和 50 ms 各量一次：本機的連線沒有來回的時間，只量 0 ms 看不出等名額要花的時間。改前改後是 `main` 和這個 branch 的 `release` build，加上 `bench.py` 用的 Chrome for Testing；每個組合 20 次、每次新開的 browser，比 `loadEventEnd` 的中位數。不選做成 `bench.py` 的一個指令：多一個要維護的工具，這份只量一次。
8. **「不比今天慢太多」以 Chrome 為準**（目標 7）：延遲 50 ms 時 gutenberg 的 37 張圖要分約 7 輪，估計比今天慢幾倍，這是第 1 條照 Chrome 每組 6 個本來就接受的。所以不延遲時和今天比（差在雜訊裡），延遲 50 ms 時和 Chrome 比（中位數慢不超過 10%）；超過的先查原因，不直接改上限。不選以今天為準：有延遲時一定過不了，等於不設上限。
9. **K2 的 `fetches-unread-at-once` 在 Windows 那一行也拿掉**（「測試」）：Windows 多預期的 `browser-files` 是因為 200 個 socket 和 data pipe 超過 256 個 handle，現在同時只有 6 條連線。Linux 上確認不了，`progress.md` 記成 Windows 未確認，在 Windows 上跑 `test.py boundary fetches-unread-at-once`。不選留著：Windows 上會變成意外通過。
10. **多跑 4 個 WPT 目錄，和 `main` 比**（「測試」）：`resource-timing/`、`navigation-timing/`、`preload/`、`html/semantics/embedded-content/the-img-element/`。這些頁面同時對同一個 host 發很多子資源，最可能受排隊影響（逾時、先後、timing 的數字）；大多不在 `tests/wpt/include.txt` 裡、沒有預期的結果，所以兩邊各跑 2 輪，逐個測試比結果。第 1 步時提出，第 3 步開始時確認。
11. **等名額等很久的請求不記 log**：第 1 步時提出（請求等名額超過 30 秒時記一行），第 3 步開始時決定不做。頁面讓名額一直被佔著（body 不讀）時，等著的每個請求都會記一次，只能像第 6 條一樣記 `debug`，用處就小了，還要多一個 timer；名額有沒有漏還，由每一條還名額的路各一個測試守著。Chromium 只有 NetLog 的事件（憑記憶，沒有讀原始碼）。

## 待決定

沒有。

## 之後的可能

- 自己的連線池（Chromium 的 `ClientSocketPool`）：總數上限、滿了關閒置的、隨機的額外容量、照網站分區、優先序。
- 請求的優先序（Chromium 的 `ResourceScheduler`）。
- `keepalive` 的配額（規範的每個 fetch group 64 KiB，Chromium 另有每個 top-level frame 的上限）。
- C2 延後的項目（RFC 0203 的 `roadmap.md`）。

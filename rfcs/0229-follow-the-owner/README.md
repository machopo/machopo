# RFC 0229：跟著主人結束

- 開始日期：2026-12-17
- 狀態：✅ 已完成：2026-12-17（驗收和做過的檢查在 [`progress.md`](progress.md)）
- 路線圖：[RFC 0203](../0203-process-boundary-roadmap/README.md) 的 A3（規則 5「跟著主人」）。
- 細節：[`details.md`](details.md)（七項的現況，三家的做法和讀了哪些檔案）

## 摘要

載入、連線、port 和 blob 的授權都有一個主人：文件、元素、worker、renderer。主人不在了，它們要收掉。路線圖列的七項，A1、B1 做完之後還有四項半沒收：

- 文件離開之後，它不走串流的子資源（script、stylesheet、圖片、字型）照樣下載完；
- WebSocket 中止時連線不一定當場關掉；
- 主 renderer 結束之後，主 frame 的 frame sink 留在 Viz；
- 送不出去的訊息帶著的 port 和 blob 授權收不回來；
- `keepalive` 在 Browser 這一側沒有配額，文件不在之後也沒有期限。

決定照 Chromium 做（「已決定的事項」第 1 到 5 條；第 6、7 條是清哪些紀錄和怎麼驗證）：

- renderer 在「沒有人在等」的時候取消一個載入（文件離開、`src` 換掉），Browser 不另外按文件取消；
- WebSocket 中止就丟掉連線；
- 主 renderer 結束時讓 Viz 忘掉主 frame 的 sink；
- 送不出去的訊息帶著的 port 關掉、授權收回；
- `keepalive` 照 Chromium 的數字加上限，文件不在之後最多再跑 30 秒。

## 動機

[RFC 0203](../0203-process-boundary-roadmap/README.md) 的盤點（它的 `details.md` 的第 5 種問題，不跟著主人結束）列了七項。之後 A1（RFC 0211）、B1（RFC 0215）做完，其中三項已經修好：

- `blob:` URL 的載入可以取消；
- 啟動送不出去的 shared worker 會失敗，不再停在啟動中；
- 晚到的同步回答不再留在表裡。

剩下的影響正常的頁面：

- **子資源**：換頁時，上一頁還在下載的圖片和 script 照樣下載完。HTTP/1.1 的這段期間佔著那個 host 的 6 個名額（RFC 0225），新的頁面對同一個 host 的請求要等；也佔著每個 renderer 2,700 個載入的名額。`fetch()`、XHR 和網頁字型在文件離開時已經會取消，不走串流的其他載入不會。
- **WebSocket**：頁面關掉 WebSocket（或離開）時，如果對方不讀，`net` 的 task 卡在寫，看不到中止，連線和 fd 一直留著，而 Browser 已經把名額還回去：可以一直重複。
- **frame sink**：主 renderer 結束之後，主 frame 的 sink 和它最後一個 frame 一直留在 Viz，直到重新載入或關分頁。
- **port 和授權**：送一則帶 port 或 blob 的訊息時，Browser 先把 port 記成送到了、先發授權，送不出去（`Refused`）時兩者都不收回：port 另一端永遠等不到關閉，授權留到收的 renderer 結束為止。
- **`keepalive`**：renderer 只檢查 body 合計 64 KiB；Browser 不數個數。文件不在之後，`keepalive` 的載入跑到 `net` 自己的逾時為止，而且不算在 2,700 裡。

### 目標

1. 文件離開之後，它的不走串流的子資源沒有別人在等時，連線在 Browser 這一側當場關掉（測試從伺服器那一側看到連線關掉）；換掉 `<img>` 的 `src`、移除 stylesheet 的 `<link>`，那個載入沒有別人在等時也取消。
2. WebSocket 中止（`close()` 之外：文件離開、worker 結束、renderer 結束）時，連線當場關掉，對方不讀也一樣；`close()` 的期限從呼叫時算起。
3. 主 renderer 結束時，Viz 忘掉主 frame 的 sink；下一個 renderer 照常畫。
4. 送不出去的訊息帶著的 port 關掉（另一端看到它關了），為它發的 blob 授權收回。
5. 每個 dedicated worker 在 Browser 的紀錄在它結束後清掉。
6. `keepalive` 的載入有個數的上限，文件不在之後有期限。

### 不在範圍內

- **元素從 DOM 移除時取消它的圖片**：三家都不取消（圖片離開文件照樣載入，`load` 和 `error` 照發），machopo 也不。
- **Browser 按文件取消載入**：三家都沒有（`details.md` 的「三家的做法」），「已決定的事項」第 1 條。
- **停在 redirect 等 renderer 回答的載入沒有期限**：三家都沒有；renderer 結束時一起收掉，個數由 2,700 限住。
- **Browser 替每份文件建的 loader 在 renderer 結束前都留著**：不是載入、port 或授權，「已決定的事項」第 6 條。
- **放不進一則訊息的 `postMessage`**：B4 的範圍。

### 預計解決的 `docs/limitations.md` 條目

- 「網路」的「文件離開、或 `<img>` 之類的元素移除之後，不走串流的子資源 Browser 照樣下載完……」：拿掉（原本打算改寫，第 1 步做完時看過沒有剩下的）。元素移除不取消是三家都一樣的行為，不是限制；那一條說「三家都會取消」和「`blob:` 的載入取消不了」都不對了（後者 RFC 0215 已經修好）；`<link>` 換 `href` 不取消，是「`<link>` 只處理一次」那一條的一部分。

## 設計概要

做完之後，從網頁和伺服器看得到的變化：

- 頁面 A 有 100 張還在下載的大圖片，使用者點連結到頁面 B：A 的圖片的連線當場關掉，B 對同一個 host 的請求不用等 A 的圖片下載完。A 和 B 用同一張圖（同一個網址、同一種 CORS）時，那一張照樣下載，給 B 用。
- `img.src = 'b.png'` 換掉還在下載的 `a.png`，沒有別的元素在等 `a.png`：`a.png` 的載入取消。`img.remove()` 不取消，`load` 照樣發。
- 頁面送 `fetch(url, {keepalive: true})` 之後離開：請求照樣送完，最多再 30 秒。一份最上層的文件（連同它的 frame 和 dedicated worker）同時有 256 個 `keepalive` 請求時，之後的請求是網路錯誤（Chromium 的 `ERR_INSUFFICIENT_RESOURCES`）；換頁之後新的文件另算。
- 頁面開了 WebSocket、伺服器不讀，頁面離開：伺服器看到連線關掉，不用等它讀完。
- renderer 當掉：主 frame 的最後一個畫面從 Viz 拿掉，記憶體收回；重新載入照常。
- 頁面把一個 port 放在超過上限、送不出去的訊息裡：另一端的 port 看到它關了。

## 詳細設計

各段的細節決定在「已決定的事項」的各步。

### 1. 沒有人在等的子資源取消（renderer）

照 Blink 的 `Resource::DidRemoveClientOrObserver`：一個還在載入的資源，最後一個使用者走了就排一個取消（Blink 用 0 秒的 timer，`ResourceLoader::ScheduleCancel`，同一個 task 裡又有人要它就不取消）。

- 使用者是「在等這個載入的東西」：`<img>` 的請求、用它當背景的 stylesheet、`<link>` 的 sheet、`<script>`、`@font-face`。DOM 已經記著圖片的使用者（`ImageCache` 的 `users` 和 `Loading` 的元素），文件離開時放掉（`release_document_images`）；script、sheet 照同樣的方式記。
- 文件離開時，它的使用者全部放掉；沒有別的文件在等的載入取消。這一條取代「文件離開時取消它發的」的做法，因為圖片在同一個 renderer 裡按網址跨文件共用。
- 取消走現有的 `CancelResource`（`client_gone: false`：沒有人要了，不是 `keepalive`）。

### 2. `keepalive` 的個數和期限（`net`）

照 Chromium 的 `URLLoaderFactory`、`KeepaliveStatisticsRecorder` 和 `KeepAliveURLLoader`：

- `net` 數，每個 `NetworkContext` 一份：載入的 task 開始時記、結束時放（讀完、失敗、取消、期限到了）；合計 2,048 個、每份最上層的文件 256 個，超過的在開始時當場是網路錯誤（`InsufficientResources`）。renderer 照舊檢查 body 合計 64 KiB。
- 算在哪一份底下由 Browser 給（loader 帶的 `net::TopFrameId`）：主 frame commit 一份文件時給一個新的，子 frame 用主 frame 現在的文件的，dedicated worker 用它的文件的，shared worker 每個自己一個。
- 文件不在之後（`client_gone`），`LoadHandle::detach` 帶著期限：載入最多再跑 30 秒，到了照取消停下，名額跟著放掉。
- 從 2,700 的表裡拿掉的 `keepalive` 由這個數目限住。

### 3. WebSocket 中止當場關掉（`net`）

- `net` 的 task 寫的時候也看中止：寫等對方的時候，中止的命令照樣讀得到（`select`），讀到就丟掉 stream，不等關閉的握手，也不 `shutdown().await`（Chromium 在 renderer 的 pipe 斷了時直接 `Disconnect`）。
- `close()` 的 5 秒期限從收到 `Close` 時算起，不是寫完關閉的 frame 之後。

### 4. 主 renderer 結束時，Viz 忘掉主 frame 的 sink（Browser）

`WebContents::renderer_gone` 照子 frame 的做法對主 frame 的 sink 送 `InvalidateFrameSinkId`；下一個 renderer commit 時照常登記。Chromium 的 `RenderWidgetHostViewAura::RenderProcessGone` 毀掉 view，`DelegatedFrameHost` 跟著 invalidate；Firefox 和 WebKit 也都放掉那一頁的 layer tree。sad tab 由 Browser 畫，不靠那個 sink。

### 5. 送不出去的訊息帶著的 port 和授權（Browser）

讀送的結果。`PortMessage`、跨 process 的 `postMessage`、SharedWorker 的 connect、`BroadcastChannel` 送不出去（`Refused`，或 `Gone`：收件的 renderer 已經不在）時：

- 訊息帶著的 port 照「主人不在」關掉：另一端收到 `PortClosed`；
- 為這則訊息發的 blob 授權收回。

帶著的 port 在送出成功之後才算到了收件的 renderer；送不出去的照「被 claim 了、還沒到」的那一條（`dropped`）關掉。`Gone` 不能只交給 renderer 結束時的清理：IO thread 清完那個 renderer 的 port 之後，UI thread 才轉送的訊息（`deliver_and_arrive`）會把 port 記到已經不在的 renderer 上，沒有人再關它（第 2 步讀程式碼時發現，見「已決定的事項」的 2-3）。

Chromium 的訊息被丟掉時，ipcz 的 `Parcel` 關掉帶著的每一個 handle（port 另一端看到斷線，blob 的參照放掉）；Firefox 的 structured clone 沒送到時 `ForceClose` 它的 port；WebKit 收回 blob URL，port 從程式看會漏（`details.md`）。

### 6. 每個 worker 的紀錄

`Loaders::worker_partitions` 在 UI thread 處理完那個 worker 的 blob URL 之後拿掉。

### 測試

- **伺服器看到連線關掉**：`net` 的 test server 記下連線什麼時候關，整合測試照它判斷，不靠時間：
  - 換頁時上一頁的圖片、script、stylesheet；`src` 換掉的圖片；兩份文件共用的圖片不取消；`img.remove()` 不取消、`load` 照發；
  - WebSocket 中止時伺服器不讀；
  - `keepalive` 文件不在之後 30 秒（測試用短的期限）。
- **`keepalive` 的個數**：第 257 個是網路錯誤（`net` 的整合測試；`shell` 的頁面，連同子 frame 和 worker）；合計的上限用 `net` 的單元測試。
- **frame sink**：renderer 結束之後 Viz 沒有那個 sink；重新載入照常畫。
- **port 和授權**：送不出去的訊息裡的 port 另一端收到關閉；授權收回之後讀不到那個 blob。
- **port 的模型**：`protocol` 的 `tla` 目錄加一個 TLA+ 的模型，描述 port router 關掉被拒的訊息帶著的 port（「已決定的事項」第 7 條），`test.py tla` 在本機跑，連同拿掉每一部分的 mutation；它的不變式也寫成 debug build 的斷言。
- **K2 的壓力測試**：子資源的兩個情境的說明改成 renderer 取消；沒有用 `keepalive` 的情境。
- **WPT**：`fetch/api/`、`beacon/`、`websockets/`、`webmessaging/`、`html/semantics/embedded-content/the-img-element/`。
- 每一段的新行為跑 mutation test。

### 分階段

1. **子資源**（第 1 節）：renderer 的使用者計數和取消；`docs/limitations.md` 的那一條拿掉（見「預計解決的 `docs/limitations.md` 條目」）。
2. **WebSocket、frame sink、port 和授權、worker 的紀錄**（第 3 到 6 節）：各自小，互不相關；port 的模型在這一段。
3. **`keepalive`**（第 2 節）。

## 缺點

- 圖片以外的子資源要多記使用者；記錯的話，還有人在等的載入被取消（頁面上缺圖、缺樣式）。測試要涵蓋共用的情況。
- 不做 Browser 這一側按文件取消：renderer 漏送取消的路徑，Browser 不會補；名額仍由 6 個和 2,700 個限住。
- `keepalive` 的上限讓送很多 beacon 的頁面有請求失敗（Chromium 同樣的數字）。

## 理由和其他做法

每一條選了什麼、不選什麼和理由在「已決定的事項」，三家完整的做法在 `details.md`。

## 先例

三家的做法（`details.md` 的「三家的做法」，2026-12-17 讀上游的 `main`）：

| | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| 文件離開時的子資源 | renderer 取消（`ResourceFetcher::StopFetching`） | 子 process 取消 load group | WebContent 取消，逐個告訴 network process |
| Browser／network 這一側按文件取消 | 沒有 | 沒有 | 沒有 |
| `<img>` 移除 | 不取消 | 不取消 | 不取消 |
| 換掉 `src` | 沒有其他使用者就取消 | 最後一個 observer 走了就取消 | 不取消 |
| `keepalive` 個數 | 2,048、每個最上層的 frame 256 | 2,048、每個 origin 256 | 沒有 |
| `keepalive` body | renderer 64 KiB | 64 KiB | 64 KiB |
| 文件不在之後的 `keepalive` | 最多 30 秒 | 沒有期限 | 沒有期限 |
| 文件離開時的 WebSocket | 直接斷線 | 送關閉，20 秒期限 | 送關閉，沒有期限 |
| renderer 當掉時的畫面 | view 毀掉，sink invalidate | layer tree 放掉 | drawing area 放掉 |
| 送不出去的 port | handle 關掉 | `ForceClose` | 看起來會漏 |

## 已決定的事項

2026-12-17 確認（三家的做法在 `details.md`；第 1 到 5 條一起確認，第 6、7 條逐條確認）：

1. **子資源由 renderer 在沒有人在等時取消（1A）**：還在載入、最後一個使用者走了就取消（文件離開、`src` 換掉、`<link>` 移除），照 Blink 的 `Resource::DidRemoveClientOrObserver`；元素移除本身不取消（三家都不）；Browser 不按文件取消。不選 Browser 的保底（B）：三家都沒有，擋不住讓文件一直活著的 renderer，名額已經由每個 host 6 個和每個 renderer 2,700 個限住。不選只在文件離開時取消（C）：`src` 換掉的載入佔著名額，文件共用的圖片要另外判斷。
2. **`keepalive` 照 Chromium（2A）**：Browser 合計 2,048 個、每個最上層的 frame 256 個，超過的是網路錯誤；文件不在之後最多再跑 30 秒。不選 Firefox 的每個 origin 256 個、沒有期限（B），也不選只加個數（C）：沒有期限時，不回答的伺服器一直佔著名額。
3. **WebSocket 中止就斷線（3A）**：文件離開、worker 或 renderer 結束時丟掉連線，不做關閉的握手；寫等對方時也看得到中止；`close()` 的 5 秒期限從呼叫時算起。不選 Firefox 的送關閉、20 秒（B）：對方不讀時，關閉的 frame 排在寫不出去的資料後面，還是卡住。
4. **主 renderer 結束時，主 frame 的 sink 當場 invalidate（4A）**：下一個 renderer commit 時照常登記；sad tab 是 Browser 自己的 layer，不靠那個 sink。三家都放掉當掉的那一頁的畫面。
5. **送不出去的訊息帶著的 port 關掉、授權收回（5A）**：`Refused` 時照「主人不在」關掉訊息帶著的 port（另一端收到關閉），收回為這則訊息發的 blob 授權。Chromium 和 Firefox 都收回。原本寫「`Gone` 的交給 renderer 結束時的清理」，2026-12-17 改成 `Gone` 也一樣處理（第 2 步的 2-3）。

6. **只清每個 worker 的紀錄（6A）**：`Loaders::worker_partitions` 在 UI thread 收回那個 worker 的 blob URL 之後拿掉（dedicated 和 shared 都是）；每份文件的 loader（`Loaders::params`）照舊留到 renderer 結束，留在 `docs/limitations.md`。不選讓 loader 在文件離開時退役（B）：loader 是一筆設定，不是載入、連線或授權，留著不佔名額；退役要先定 Browser 什麼時候確定一份文件不再發請求，晚到的請求要另外處理，比清 worker 的紀錄大得多。代價是這一點上比 Chromium 多留記憶體（它的每份文件的 `URLLoaderFactory` 在 pipe 放掉、載入都結束時刪掉，`CorsURLLoaderFactory::DeleteIfNeeded`）。

7. **只給送不出去的訊息帶著的 port 做模型，其他靠測試（7C）**：port router 關掉一個被拒的 port 時，兩段的 release、退役的編號和確認、在路上的另一端怎麼交錯都要對：另一端最後收到關閉、不送給已經關掉的 port、守規矩的 renderer 不被當成壞訊息。模型照 A4 的 `Frames.tla`（描述 `browser` 的 `frame_lifecycle.rs`）放在 `protocol` 的 `tla` 目錄，用它現有的 `check.py`；不變式也寫成 debug build 的斷言。其他各段（renderer 裡的使用者計數、`keepalive` 的計數和期限、WebSocket 的 task、frame sink）只在一個 thread 或一個 task 裡，靠從伺服器那一側看結果的測試、單元和整合測試、K2。這是路線圖（RFC 0203 的 `roadmap.md`「哪幾份需要模型或證明」）給 A3 排的「生命週期的模型」縮小之後的樣子。不選照路線圖做抽象的生命週期模型（B）：各段的問題是某條路徑漏了一個呼叫，抽象的模型抽掉的正是那個呼叫。不選只靠測試（A）：port 那一塊有測試排不完的順序。路線圖的 B4 之後要做 port router 的模型，可以從這個延伸。

第 1 步（2026-12-17 確認）：

- **1-1A：用 DOM 現有的、每一類自己的紀錄**：圖片看 `ImageCache` 裡在等的元素和用它當背景的文件，stylesheet 看 `sent_sheets` 的 `<link>`，script 看 `sent_scripts` 的文件；元素的請求換到別的圖片時從舊的那一筆拿掉。DOM 把沒有人在等的請求排進一個佇列，renderer 在 task 之後拿走、送 `CancelResource`（網頁字型的 orphan cancels 已經是這樣）。不選照 Blink 的 `Resource` 在 renderer 的 `loader` 裡另記一份 client 數（B）：DOM 已經有每一類的紀錄，回應也照它們送回去，另一份要和它們保持一致。
- **1-2A：task 之後再看一次，還是沒有人在等才取消**：照 Blink 的 `ResourceLoader::ScheduleCancel`（0 秒的 timer，`CancelTimerFired` 只在還在載入、還是沒有 client 時才取消）；同一個 task 裡 `img.src` 換走又換回來的不取消。不選當場取消（B）。
- 各類「最後一個走了」照第 1 條展開：`<img>` 的請求換到別的圖片（`src`、`srcset`、`crossorigin` 改了，`src` 拿掉）或文件離開，只移除不算；CSS 的背景圖在文件離開時；`<link rel=stylesheet>` 移除、不再是 stylesheet（`rel`、`disabled`、拿掉 `href`）或文件離開，取消之後不再擋 `load`、parser 的 script 和畫面，也不發事件；`<script>` 和 module script 只在文件離開時（移除的 script 照 HTML 照樣執行）。`href` 換掉不算：machopo 的 `<link>` 只處理一次，不抓新的網址（`docs/limitations.md` 的 `modulepreload` 那一條），舊的 sheet 照樣用，所以照樣載完；Blink 抓新的、舊的沒有 client 了才取消。另一份文件還在用的圖片不取消；Blink 在這裡不同：另一份文件可以用還在載入的 resource（`RevalidationPolicy::kUse`），文件離開時 `StopFetchingInternal` 卻照樣取消那份文件發的 loader。

第 2 步（2026-12-17 確認）：

- **2-1A：WebSocket 寫的時候用另一個訊號看中止和 `close()`**：`close()`、`abort()` 照舊送命令，另外設一個只記最新狀態的訊號（沒事、要關閉和它的時間、中止）；`run_connection` 每一處寫都同時等寫完、訊號和期限：中止當場丟掉 stream，`close()` 的 5 秒從呼叫時算起；命令照舊依序處理。不選把 stream 拆成兩半、寫入變成迴圈的一個狀態（B）：最像 Chromium 的 `WebSocketChannel`，但整個迴圈和送出的回壓要重寫，對決定的行為結果一樣。不選中止時 abort 整個 task（C）：`close()` 的期限還是要訊號，兩套機制，`aborted()` 要靠 drop guard。
- **2-2A：帶著的 port 送出成功之後才算到了**：路由器不在發出 `Message` 時當場記 `arrived`，改由 `Routing::act` 送出之後記（同一把鎖裡，順序不變）；送不出去的走現有的 `dropped`（被 claim、還沒到的 port 照「主人不在」關掉）。Chromium 的 ipcz 和 Firefox 都把沒送到的當成沒到。不選先記到了、被拒時再從收件的 renderer 那裡關（B）：同一批裡排給它的後續訊息、它為不認識的 port 送的 `ClosePort`（沒退役會被當成壞訊息）都要另外處理。
- **2-3A：`Gone` 也走 `dropped`（改第 5 條）**：`deliver_and_arrive`（跨 process 的 `postMessage`、SharedWorker 的 connect）不看收件的 renderer 在不在；IO thread 已經清完它的 port 之後才轉送、沒有 blob 的訊息，port 記到不在的 renderer 上，另一端永遠等不到關閉，送給它的訊息排到 64 MiB 的上限。送的結果是 `Gone`、或收件的 renderer 已經在 `gone_renderers` 裡時，也照 `dropped` 關掉。不選只處理 `Refused`、這一條記進 `docs/limitations.md`（B）：它正是「跟著主人結束」要收的。

第 3 步（2026-12-17 確認）：

- **3-1A：`net` 數，每個 `NetworkContext` 一份**：載入的 task 開始時記、結束時放（讀完、失敗、取消、期限到了）；超過的在開始時當場是 `InsufficientResources`；Browser 告訴 `net` 這個載入算在哪個最上層的 frame。Chromium 也在 network service 數（`URLLoaderFactory` 開始時檢查、回 `ERR_INSUFFICIENT_RESOURCES`，`URLLoader` 建立時記、毀掉時放），它整個 network service 一份；machopo 一個 Browser 一個 partition，一樣。不選 Browser 的 IO thread 數（B）：client 不在之後 Browser 已經放掉那一筆，看不到它什麼時候結束，要 `net` 回報，等於 A 多一段。
- **3-2A：「最上層的 frame」是最上層的文件**：主 frame commit 一份文件時給一個新的編號，它的子 frame 和它們建的 dedicated worker 用同一個；shared worker 沒有最上層的 frame，每個自己一份。換頁之後新的文件有自己的 256 個，上一頁留下的只佔合計。Chromium 的文件用 `GetTopFrameToken()`，worker 的 factory（`CreateForWorker`）不給、每個拿一個隨機的鍵；這裡 dedicated worker 和它的文件共用，頁面不能開 worker 把額度乘上去。Firefox 是每個 origin。不選每個分頁（B）：上一頁留下的 keepalive 在 30 秒內佔著下一頁的額度。
- **3-3A：30 秒的期限在 `net`**：`detach` 帶期限，task 到了自己停，連同計數放掉。Chromium 的在 browser 的 `KeepAliveURLLoader`（`disconnected_loader_timer_`），因為它的 loader 在那裡；machopo 的 client 不在之後只有 `net` 的 task 拿著它。不選 Browser 的 IO thread 留一張表和計時器（B）：IO thread 沒有計時器，要另外加。

## 待決定

無。

## 之後的可能

- Browser 按文件取消的保底（「已決定的事項」第 1 條不選的 (B)），如果之後發現 renderer 有漏送的路徑。
- loader 在文件離開時退役（「已決定的事項」第 6 條不選的 (B)）。
- `fetchLater()`：Chromium 和 WebKit 的配額另外算。

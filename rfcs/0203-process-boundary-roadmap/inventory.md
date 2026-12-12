# RFC 0203 的訊息清單

這份是 `details.md` 的附表：`crates/protocol` 裡每一種訊息各一列，2026-12-12 逐一讀送和收兩邊的程式得到的。「判定」是它違反 `README.md` 的規則 1 到 7 的哪幾條（數字是規則的編號），「可」是沒有發現問題。「授權」是另一輪盤點的結果，問的是「假設送的 renderer 已經被攻破，這則訊息能不能讓它碰到不屬於它的網站的東西；Browser 送的有沒有帶這個 renderer 不該看到的資料」：8、9 是違反的規則，「可」是有檢查，「可（沒有測試）」是有檢查但沒找到違反它時會失敗的測試，「—」是不涉及；帶「？」的是後果很小或要有別的條件，「（已知）」是 `docs/limitations.md` 已經列的。沒有另外標的都是讀程式得到的，標「推」的是從程式推論、沒有驗證，標「測」的是實測過的（情況和數字在 `details.md`）。帶「→」的是巢狀的訊息裡的一種。

## renderer 送給 Browser 的（`RendererHostMsg`）

| 訊息 | 做什麼 | 大小誰決定 | 上限和誰檢查 | 判定 | 授權 | 說明 |
| --- | --- | --- | --- | --- | --- | --- |
| `RendererReady` | main thread 起來了 | 固定 | 不需要 | 可 | — |  |
| `DidCommitNavigation` | frame 做完 commit | Browser、頁面的 script | 沒有（只核對 URL 和 Browser 送的相同） | 1、3、6 | 可 | `javascript:` 的 URL 沒有長度上限，Browser 留三份；每次 commit 都把 `window.name` 再扇出給每個有 proxy 的 renderer。 |
| `DidCommitSameDocumentNavigation` | `pushState`、`replaceState`、fragment | 頁面的 script | URL 和 state 沒有；blob 4,096 項、64 MiB，兩邊 | 1、3、7 | 8 | URL 和 state 不算進任何預算，次數沒有上限；超過一則訊息的上限被丟掉，兩邊的歷史不一致（推） 授權：帶的導覽編號沒有檢查屬於這個 frame，可以拿掉分頁裡別的導覽紀錄、移動目前的歷史位置。 |
| `DidOpenDocumentInputStream` | `document.open()` 改了 URL | 頁面的 script | 沒有 | 1、3 | 可 | URL 沒有長度上限，Browser 留三處；超過一則訊息的上限被丟掉。 |
| `SameDocumentNavigationFailed` | 做不到同文件的 traversal | 固定 | 不需要 | 可 | 8 | 授權：導覽編號沒有檢查是誰的，可以拿掉同一個分頁裡任何一筆進行中的導覽紀錄。 |
| `GoToEntryAtOffset` | `history.go`、`back`、`forward` | 固定 | 不需要 | 7 | 8？ | 次數沒有上限，每次 Browser 都把那一項的 URL、state、blob 整份送回 renderer。 授權：`has_user_activation` 是 renderer 說的，用在 `Sec-Fetch-User`。 |
| `NavigationCancellationWindowEnded` | 開始導覽的 task 結束了 | 固定 | 沒有 | 2 | 可 | Browser 扣住 commit 等這則訊息，沒有逾時（推） |
| `ExportPort` | port 的一端離開 process | 固定 | 數量沒有；id 重複被結束 | 5、7？ | 可 | router 的項目數沒有上限；帶這個 port 的訊息被丟掉時，port 一直停在傳送途中（推） |
| `PostPortMessage` | 經跨 process 的 port 送訊息 | 頁面的 script | 可變大小的 buffer、bitmap 各 64 MiB，兩邊；`data` 沒有；router 的佇列每個 port 64 MiB、每個 renderer 256 MiB，只有 Browser | 1、2、4、6 | 可 | 太大被丟掉，兩邊都沒有事件（測）；超過 router 的上限只關掉 port，之後送的人被結束（測）；收的 renderer 的佇列沒有預算（推） |
| `ReleasePort` | 別的 process 來的 port 再離開 | 固定 | 排隊的 64 個，只有 Browser | 4 | 可 | 超過上限時被結束的是再放出 port 的 renderer，不是還沒回答的持有者（推） |
| `PortLaneLeft` | 回答 `PortLane`：不再寫那條 lane | 固定 | 沒有 | 2 | 可 | Browser 等這個回答，沒有逾時；沒收到就不送 `PortReleased`。 |
| `PortReleaseDone` | 交還 port 時送回已收到的訊息 | 頁面的 script | 只有每則訊息的檢查；router 的佇列的上限在這裡不套用 | 1、2、3 | 可 | Browser 等這個回答，沒有逾時；排進 router 的訊息不受上限限制；太大被丟掉時 port 永遠卡住（推） |
| `ClosePort` | port 的一端關了 | 固定 | 不需要 | 可 | 可 |  |
| `DidChangeOpener` | `window.opener = null` | 固定 | 不需要 | 可 | 可（沒有測試） |  |
| `RouteCloseEvent` | script 關別的 process 的視窗 | 固定 | 不需要 | 可 | 8（已知） | 授權：script 能不能關掉那個分頁由送的 renderer 決定。 |
| `FocusPage` | 對別的 process 的視窗 `focus()` | 固定 | 不需要 | 可 | 8？ | 授權：不檢查送的是不是 opener、有沒有 user activation，就把另一個分頁帶到前面。 |
| `DidFocusRemoteFrame` | 讓別的 process 的視窗取得焦點 | 固定 | 不需要 | 可 | 8？（已知） | 授權：沒有 user activation 的限制就把焦點移到別的網站的 frame。 |
| `DidChangeName` | 設定 `window.name` | 頁面的 script | 沒有 | 1、3、6、7 | 可 | 名字沒有長度上限，整份扇出給每個有 proxy 的 renderer，之後每次 commit 再送一次；太大被丟掉時 Browser 留著舊名字。 |
| `UpdateState` | `history.scrollRestoration` | 固定 | 不需要 | 可 | 可 |  |
| `StopLoading` | `window.stop()` | 固定 | 不需要 | 可 | 可（沒有測試） |  |
| `BeginNavigation` | 頁面要求導覽一個 frame | 頁面的 script | URL 沒有；POST 的 body 64 MiB、content type 256 bytes，兩邊 | 1、2、3、7 | 8（已知） | URL 沒有長度上限，次數和 frame 的數量沒有上限；太大被丟掉時 renderer 等不到 `NavigationDropped`（推） 授權：sandbox 的 frame 能不能導覽只在 renderer 檢查；`has_user_activation` 是 renderer 說的。 |
| `OpenUrl` | 在新分頁開連結 | 頁面的 script | 沒有 | 1、7 | 8 | Browser 不檢查 user activation 也不限頻率，被攻破的 renderer 可以開無限個分頁。 授權：Browser 不檢查使用者的輸入和 popup blocker 就開分頁；`new_window` 是 false 時不看 sandbox。 |
| `CreateNewWindow` | `window.open`，同步 | 頁面的 script | URL 和名字沒有；POST 的 body 64 MiB，兩邊 | 1、2、3、7 | 8 | 太大被丟掉時 main thread 永遠等回答；被擋下的彈出視窗每個分頁最多留 25 份整份的 POST body（推） 授權：popup blocker 信的是 renderer 說的 `user_gesture`。 |
| `RequestClose` | `window.close()` | 固定 | 不需要 | 可 | 可 |  |
| `RequestFocus` | `window.focus()` | 固定 | 不需要 | 可 | 8？ | 授權：不檢查 user activation 就把自己的分頁帶到前面。 |
| `DidCreateChildFrame` | 插入了 iframe | 頁面的 script | 名字沒有；frame 的數量沒有 | 1、3、6、7 | 可 | 名字和 frame 的數量沒有上限，每個 frame 在其他 renderer 各有一個 proxy；太大被丟掉後，再提到這個 frame 的訊息讓 renderer 被結束（測） |
| `DidChangeFramePolicy` | iframe 的 `sandbox` 改了 | 固定 | 不需要 | 可 | 可 |  |
| `DidUpdateReferrerPolicy` | `<meta name=referrer>` | 固定 | 不需要 | 可 | 可 |  |
| `DidChangeSrcDoc` | iframe 的 `srcdoc` 整份內容 | 頁面的 script | 沒有 | 1、3 | 可 | 每個 frame 留一份整份的 `srcdoc`，沒有預算；太大被丟掉時 frame commit 的是舊內容（推） |
| `RouteMessageEvent` | 對別的 process 的視窗 `postMessage` | 頁面的 script | 可變大小的 buffer、bitmap 各 64 MiB，兩邊；`data` 沒有 | 1、2、4、6 | 可 | 太大被丟掉，兩邊都沒有事件（測）；連續幾則大的讓送的 renderer 自己結束（測）；帶著 router 已經關掉的 port 時送的人被結束。 |
| `DidDetachFrame` | 移除了 iframe | 固定 | 不需要 | 可 | 可 |  |
| `SetCursor` | 游標的形狀 | 固定 | 不需要 | 可 | — |  |
| `ShowPopupMenu` | `<select>` 的選項清單 | 頁面的 script | 沒有 | 1、2、3 | 8？ | 選項的數量和長度沒有上限，UI thread 複製整份；太大被丟掉時 renderer 一直等 `PopupMenuClosed`（推） 授權：選單的位置沒有限制在自己的 frame 裡，還會取消別的 frame 開著的選單。 |
| `HidePopupMenu` | `<select>` 不見了 | 固定 | 不需要 | 可 | 可（沒有測試） |  |
| `TakeFocus` | Tab 走過頁面最後一個元素 | 固定 | 不需要 | 可 | 8？ | 授權：不檢查是不是真的有 Tab 鍵的焦點移動在進行。 |
| `DidFocusFrame` | 本地的 frame 取得焦點 | 固定 | 不需要 | 可 | 可 |  |
| `FocusRemoteFrame` | 上層讓遠端的 iframe 取得焦點 | 固定 | 不需要 | 可 | 可 |  |
| `AdvanceFocusIntoRemote` | Tab 走到遠端的 iframe | 固定 | 轉手 64 次，只有 Browser | 2 | 可 | Browser 送出 `AdvanceFocus` 之後等回答，沒有逾時，這段時間分頁的輸入都排在佇列裡。 |
| `DidAdvanceFocus` | 回答 `AdvanceFocus` | 固定 | 不需要 | 2 | 可 | 這個回答沒來時 Browser 一直等，沒有逾時，輸入在佇列裡沒有上限地累積。 |
| `InputEventAck` | 處理完一個輸入事件 | 固定 | 不需要 | 可 | 可 |  |
| `ScrollRectToVisibleInParent` | 要上層把子 frame 捲進畫面 | 固定 | 不需要 | 可 | 可（沒有測試） |  |
| `UpdateUserActivationState` | 通知或消耗 user activation | 固定 | 不需要 | 可 | 8？（已知） | 授權：「使用者點了」是 renderer 說的，Browser 不對照實際送出的輸入就轉給別的 frame。 |
| `DidReceiveUserActivation` | 最上層文件有過 user activation | 固定 | 不需要 | 可 | 8？ | 授權：「使用者點了」是 renderer 說的；只影響自己的分頁。 |
| `UpdateTitle` | `document.title` | 頁面的 script | 4,096 字，只有 Browser（截短） | 1、7？ | 可 | renderer 每次送整個字串，只有 Browser 截短。讀程式時推論連續幾個很大的標題會排滿佇列，實測連續 5 個 100 MiB 沒有發生。 |
| `FetchResource` | 子資源、`fetch()`、XHR、worker 的載入 | 頁面的 script | referrer 64 KiB，只有 Browser；inline 的 body 64 MiB、`last_event_id` 64 KiB，兩邊；URL、header、body 沒有 | 1、2、3、4、5、7 | 8？ | 上傳的 body 太大被丟掉，請求永遠不結束；整個回應留在 Browser；載入、連線和位元組都沒有預算；referrer 太長時被結束。 授權：referrer 的 URL 只在目的地是空的請求檢查來源。 |
| `CancelResource` | 關掉一個載入 | 固定 | 不需要 | 可 | — |  |
| `FollowRedirect` | 停在轉址的載入繼續 | 固定 | 不需要 | 2 | — | Browser 停住的載入等這個回答，沒有逾時。 |
| `FetchResourceSync` | main thread 的同步 XHR | 頁面的 script | 和 `FetchResource` 相同 | 1、2、3、4 | 8？ | 請求或回答超過一則訊息的上限被丟掉，main thread 永遠等回答；整個 body 留在 Browser。 授權：referrer 的 URL 只在目的地是空的請求檢查來源。 |
| `CancelSyncResource` | 等回答的 main thread 放棄了 | 固定 | 不需要 | 可 | — |  |
| `DedicatedWorkerCreated` | `new Worker()`：登記並載入 script | 頁面的 script | 和 `FetchResource` 相同；worker 的數量沒有 | 1、2、3、4？、7 | 可 | worker 的數量沒有上限，每個在 Browser 留一筆不移除的資料；URL 太大被丟掉時 worker 拿不到 script（推） |
| `DedicatedWorkerGone` | worker 結束了 | 固定 | 不需要 | 可 | — |  |
| `ConnectSharedWorker` | `new SharedWorker(url, name)` | 頁面的 script | 大小和數量都沒有 | 1、2、3、7 | 可 | URL 和名字沒有長度上限，Browser 各留好幾份；worker 和 client 的數量沒有上限；太大被丟掉時沒有 `error`（推） |
| `SharedWorkerStarted` | worker 跑完主要的 script | 固定 | 不需要 | 可 | 可（沒有測試） |  |
| `SharedWorkerScriptFailed` | 主要的 script 編譯失敗 | 固定 | 不需要 | 可 | 可（沒有測試） |  |
| `SharedWorkerGone` | worker 裡呼叫 `self.close()` | 固定 | 不需要 | 可 | 可（沒有測試） |  |
| `RegisterBlobUrl` | `URL.createObjectURL` | 頁面的 script | 沒有 | 1、2、3、7 | 可 | 整個 blob 留在 Browser，不算進 blob 的預算；超過一則訊息的上限被丟掉，之後 `fetch(blob:)` 失敗或導覽不 commit。 |
| `OpenStorageArea` | 第一次用 `localStorage`、`sessionStorage` | 固定 | 不需要 | 3 | 可 | `localStorage` 的內容一直留在 Browser 的記憶體，storage key 的數量沒有上限。 |
| `GetCookies` | 讀 `document.cookie` | 頁面的 script | URL 沒有 | 1、2？ | 可 | URL 沒有長度上限；超過一則訊息的上限被丟掉時 main thread 永遠等回答（推） |
| `SetCookie` | 寫 `document.cookie` | 頁面的 script | 訊息上沒有；`net` 解析完整行才拒絕超過 4,096 bytes 的 | 1、7？ | 可 | 整個字串原樣送出。讀程式時推論連續幾個很大的會排滿佇列，實測連續 5 個 100 MiB 沒有發生。 |
| `CookiesEnabled` | `navigator.cookieEnabled` | 頁面的 script | URL 沒有 | 1、2？ | 可（沒有測試） | URL 沒有長度上限；超過一則訊息的上限被丟掉時 main thread 永遠等回答（推） |
| `GetFontFamily` | 系統字型家族的 face | 固定 | 編號要在範圍內，只有 Browser | 可 | 可 |  |
| `GetFontFallback` | 某種文字的 fallback 字型 | 固定 | ASCII 字母，只有 Browser | 可 | 可 |  |
| `GetFontFiles` | 打開字型檔 | 固定 | 16 個，兩邊 | 可 | 可 |  |
| `GetFontUniqueName` | `@font-face` 的 `local()` | 頁面的 script | 256 bytes，兩邊 | 可 | 可 |  |
| `ChangeStorage` | `setItem`、`removeItem`、`clear` | 頁面的 script | key 加 value 10 MiB，兩邊；URL 沒有 | 1、3、6、7 | 8？ | URL 沒有長度上限；每次改動帶新舊的值和 URL 扇出給每個有這個 storage 的 renderer，沒有預算，也不合併。 授權：`url` 是 renderer 說的，原樣送給同一個 storage key 的其他 renderer。 |
| `ForgetStorageAreas` | renderer 放掉全部的 storage | 固定 | 不需要 | 可 | — |  |
| `IndexedDb` | 包著 `IdbHostRequest` | 見下面各列 | 見下面各列 | 見下面各列 | 可 |  |
| `IndexedDb` → `Databases` | `indexedDB.databases()` | 固定 | 不需要 | 2 | 可 | 回答列出全部資料庫的名字，沒有總量的上限；回答超過一則訊息的上限被丟掉，promise 永遠不結束（推） |
| `IndexedDb` → `Open` | `indexedDB.open()` | 頁面的 script | 名字 32 M 個 UTF-16 單位，只有 Browser | 1、2、3、7 | 可 | 開著的資料庫和連線的數量沒有上限；名字超過一則訊息的上限被丟掉，請求沒有任何事件（推） |
| `IndexedDb` → `DeleteDatabase` | `deleteDatabase()` | 頁面的 script | 名字 32 M 個 UTF-16 單位，只有 Browser | 1、2 | 可 | 名字超過一則訊息的上限被丟掉，請求沒有任何事件（推） |
| `IndexedDb` → `AckVersionChange` | `versionchange` 送到了 | 固定 | 不需要 | 可 | 可（沒有測試） |  |
| `IndexedDb` → `CloseConnection` | `db.close()` | 固定 | 不需要 | 可 | 可（沒有測試） |  |
| `IndexedDb` → `BeginTransaction` | `db.transaction()` | 頁面的 script | 100,000 個 store，只有 Browser | 可 | 8 | 授權：transaction 的編號是 renderer 選的，整個 profile 共用一張表：兩個網站同時用時，其中一個的 transaction 被中止（測） |
| `IndexedDb` → `SubmitOp` | store、index、cursor 的一個操作 | 頁面的 script | value 64 MiB、inline 的 blob 64 MiB，兩邊；名字和 key range 只有 Browser 或沒有 | 1、2、3、7 | 可 | 操作的佇列和磁碟沒有預算；超過一則訊息的上限被丟掉時請求不結束，transaction 也不 commit（推） |
| `IndexedDb` → `CommitTransaction` | commit 一個 transaction | 固定 | 不需要 | 可 | 可（沒有測試） |  |
| `IndexedDb` → `AbortTransaction` | `tx.abort()` | 固定 | 錯誤的文字 512 bytes，只有 Browser（截短） | 可 | 可（沒有測試） |  |
| `IndexedDb` → `ForgetScope` | 文件卸載，忘掉它的 client | 固定 | 不需要 | 可 | — |  |
| `Blob` | 包著 `BlobHostRequest` | 見下面各列 | 見下面各列 | 見下面各列 | 可 |  |
| `Blob` → `Register` | 用 inline 的位元組和切片組 blob | 頁面的 script | inline 64 MiB，兩邊；4,096 項，只有 Browser | 可 | 可 |  |
| `Blob` → `Read` | 用 data pipe 讀 blob 的一段 | 固定 | 同時 64 個讀取，只有 Browser | 可 | 可 |  |
| `Blob` → `Drop` | 放掉一個 blob | 固定 | 不需要 | 可 | 可 |  |
| `Blob` → `AcquireTestBlob` | 測試用的 blob | 頁面的 script | 沒有（只在 web tests 接受） | 可 | 可 |  |
| `WebSocket` | 包著 `WebSocketHostRequest` | 見下面各列 | 見下面各列 | 見下面各列 | 可 |  |
| `WebSocket` → `Open` | `new WebSocket()` | 頁面的 script | protocol 64 KiB，兩邊；每個 renderer 255 條，只有 Browser；URL 沒有 | 1、2、4 | 可 | URL 太大被丟掉，socket 永遠停在 `CONNECTING`；之後 `close()` 或卸載送的訊息讓 renderer 被結束（推） |
| `WebSocket` → `SendChunk` | 送出的訊息的一段 | 頁面的 script | 一段 256 KiB、一則 64 MiB、window 2 MiB，兩邊 | 7？ | 可 | 長度 0 的訊息不佔 window，對方不讀時 `net` 的佇列沒有上限地累積（推） |
| `WebSocket` → `Close` | `ws.close()` | 頁面的 script | reason 123 bytes，兩邊 | 可 | 可 |  |
| `WebSocket` → `AddReceiveQuota` | 還回收到的額度 | 固定 | 不超過已送到的量，只有 Browser | 可 | 可 |  |
| `WebSocket` → `Abort` | 立刻丟掉 socket | 固定 | 不需要 | 5 | 可 | 對方不讀時，`net` 的 task 和 fd 可能留得比 socket 久（推） |
| `BroadcastChannel` | 包著 `BroadcastChannelHostRequest` | 見下面各列 | 見下面各列 | 見下面各列 | 可 |  |
| `BroadcastChannel` → `Register` | `new BroadcastChannel()` | 頁面的 script | 名字 64 KiB，兩邊；每個 renderer 4,096 個，只有 Browser | 2 | 可 | 超過 4,096 個或名字太長時不登記也不報錯，之後這個物件收不到，訊息也送不出去。 |
| `BroadcastChannel` → `PostMessage` | `bc.postMessage()` | 頁面的 script | `data`、inline 的 blob、bitmap 各 64 MiB，兩邊；三者的總和沒有 | 1、2、6、7 | 可 | 每個收的 channel 各一份整份的複本，沒有預算，次數沒有上限；總和超過一則訊息的上限被丟掉，沒有人收到事件（推） |
| `BroadcastChannel` → `Unregister` | `close()` 或 GC | 固定 | 不需要 | 可 | — |  |
| `RevokeBlobUrl` | `URL.revokeObjectURL` | 頁面的 script | 沒有 | 1？、7？ | 可 | 同 origin 的任何 `blob:` 字串都原樣轉送，長度和個數沒有上限；太大被丟掉。 |
| `DidFinishLoad` | 文件載入完成 | 頁面的 script | 沒有 | 1、2 | 8？ | 失敗的子資源 URL 清單沒有上限；超過一則訊息的上限被丟掉時 Browser 不標記載入完成，上層 iframe 的 `load` 不觸發（推） 授權：自動化的 session 直接用 renderer 給的導覽編號，等載入的指令可以被提早結束（推） |
| `ReftestWaitEnded` | `reftest-wait` 拿掉了 | 固定 | 不需要 | 可 | — |  |
| `TestharnessResults` | 測試結果的文字 | 頁面的 script | 沒有 | 1 | — | 只有測試用；太大被丟掉，測試跑到自己的期限為止。 |
| `HitTestResult` | 回答 `HitTestAt` | 固定 | 不需要 | 可 | 8？ | 授權：回答裡的座標照單全收（frame 本身有檢查是送的人的子 frame）。 |
| `IdleFrameReady` | 回答 `RequestIdleFrame` | 固定 | 不需要 | 可 | — |  |
| `VisualStateReady` | 回答 `RequestVisualState` | 固定 | 不需要 | 可 | 可（沒有測試） |  |
| `WebDriverReply` | 回答 WebDriver 的指令 | 頁面的 script | 巢狀 128 層，只有 Browser；大小沒有 | 1、2、4 | 可 | 巢狀太深時解碼失敗，renderer 被結束；值超過一則訊息的上限被丟掉，指令永遠不結束（推） |
| `DevToolsMessage` | CDP 的回答或事件 | 頁面的 script | 256 MiB，只有 Browser（碰不到，一則訊息的上限先擋下） | 1、2、7 | 8？ | 事件的數量沒有上限；超過一則訊息的上限被丟掉，CDP 的指令永遠沒有回答（推） 授權：main frame 的 renderer 可以用同一個分頁裡別的 frame 的 session 送，假造給 DevTools client 的回答和事件。 |
| `DevToolsSessionState` | DevTools session 的狀態 | 外部的 client | 1 MiB，只有 Browser | 3、4 | 8 | 送的一邊不檢查，超過時 renderer 被結束；1 MiB 只算字串的長度、不算筆數。 授權：不檢查送的 renderer 是不是那個 session 接著的；下一個接手的 renderer 會照著它執行（推） |
| `SynchronizeChildVisualProperties` | 回報子 frame 的大小和可見性 | 固定 | 不需要 | 可 | 可（沒有測試） |  |
| `RendererGone` | IO thread 回報 channel 關了 | 固定 | 不需要 | 可 | — |  |

## Browser 送給 renderer 的（`RendererMsg`）

| 訊息 | 做什麼 | 大小誰決定 | 上限和誰檢查 | 判定 | 授權 | 說明 |
| --- | --- | --- | --- | --- | --- | --- |
| `CreateLocalRoot` | 在這個 process 建 local root | 固定、別的 renderer | 名字沒有 | 1、2、6 | 9？ | 帶著別的 renderer 設的 frame 名字，沒有長度上限；太大被丟掉時 frame 永遠不 commit（推） 授權：新網站的 renderer 拿到前一份文件的來源和 `window.name`，換 browsing instance 時也是。 |
| `DestroyLocalRoot` | 銷毀 local root | 固定、別的 renderer | 名字沒有 | 1、6 | 可 | 帶著的 frame 名字沒有長度上限；太大被丟掉時 local root 還留在 renderer 裡（推） |
| `CreateRemoteFrame` | 替別的 process 的 frame 建 proxy | 固定、別的 renderer | 名字沒有；frame 的數量沒有 | 1、6、7 | 9？ | 名字和數量都由別的 renderer 決定，沒有上限；太大被丟掉時這個 renderer 少一個 proxy（推） 授權：別的網站的 frame 的 `window.name` 和完整的來源送給同一棵樹上的每個 renderer。 |
| `SwapLocalToRemote` | 本地的子 frame 變成 proxy | 固定、頁面的 script | 名字沒有 | 1 | 9？ | 帶著的 frame 名字沒有長度上限；太大被丟掉時 frame 在這裡還是本地的（推） 授權：和 `CreateRemoteFrame` 相同。 |
| `SwapRemoteToLocal` | proxy 變成本地的子 frame | 固定 | 不需要 | 可 | 可 |  |
| `PortMessage` | 別的 process 經 port 送來的訊息 | 別的 renderer | 可變大小的 buffer、bitmap、inline 的 blob 各 64 MiB，送的 renderer 和 Browser；`data` 沒有 | 1、2、6、7 | 可 | 太大被丟掉，兩邊都沒有事件；次數由別的 renderer 決定，收的一邊沒有預算；被丟掉的訊息帶的 blob 不會放掉（推） |
| `PortClosed` | 對面那一端關了 | 固定 | 不需要 | 可 | 可 |  |
| `PortReleased` | router 不再送給交還中的 port | 固定 | 不需要 | 可 | — |  |
| `PortLane` | port 用哪一條 lane | 固定 | 不需要 | 可 | 可 |  |
| `UpdateOpener` | main frame 的 opener 改了 | 固定 | 不需要 | 可 | 可 |  |
| `RemoteMainFrameState` | 遠端 main frame 的歷史長度 | 固定 | 不需要 | 7？ | 可 | 別的 renderer 每次 `pushState` 都送一則給每個有 main frame 的 proxy 的 renderer，沒有頻率的上限。 |
| `DeleteRemoteFrame` | 移除 proxy | 固定 | 不需要 | 可 | — |  |
| `DidUpdateReplicationState` | proxy 的名字、origin、sandbox 更新 | 別的 renderer | 沒有 | 1、6、7 | 9？ | 別的 renderer 每次改 `window.name` 都整份扇出給每個有 proxy 的 renderer，長度和次數沒有上限。 授權：和 `CreateRemoteFrame` 相同。 |
| `ChildFrameCrashed` | 別的 process 的子 frame 當掉 | 固定 | 不需要 | 可 | 可 |  |
| `PostMessageEvent` | 跨 process 的 `window.postMessage` | 別的 renderer | 和 `PortMessage` 相同；`data` 沒有 | 1、2、6、7 | 可（沒有測試） | 太大被丟掉，沒有 `message` 也沒有 `messageerror`；次數由別的 renderer 決定，收的一邊沒有預算。 |
| `RemoteFrameLoading` | 別的 process 的子 frame 開始或停止載入 | 固定 | 不需要 | 可 | 可 |  |
| `DispatchLoadEventForFrameOwner` | 觸發 `<iframe>` 的 `load` | 固定 | 不需要 | 可 | 可 |  |
| `SetRemoteFrameSurface` | 子 frame 在 Viz 的 surface | 固定 | 不需要 | 可 | 可 |  |
| `CommitNavigation` | commit 一份文件 | 頁面的 script、別的 renderer、伺服器 | URL、名字、state、`blob:` 的 body 都沒有；轉址 20 次 | 1、2、3、6 | 9 | URL、名字、state 加起來可以超過一則訊息的上限，名字可能來自別的網站；被丟掉後 Browser 一直等 `DidCommitNavigation`（推） 授權：那筆歷史紀錄的 `history.state` 和 blob 送給最後 commit 的 renderer，文件被轉址到別的網站時也送（測）；每一次轉址的完整 URL 也送。 |
| `NavigationLoadCompleted` | 文件的 body 載入結束 | 固定、Browser | 不需要 | 可 | 可 |  |
| `NavigationDropped` | renderer 要求的導覽不會 commit | 固定 | 不需要 | 可 | — |  |
| `AddMessageToConsole` | Browser 給 console 的訊息 | Browser、伺服器 | 自己沒有（受 header 的大小限制） | 可 | 可 |  |
| `ReportCspViolation` | 告訴上層 `frame-ancestors` 違規 | 伺服器 | 自己沒有（受 header 的大小限制） | 可 | 9？ | 授權：上一層的 renderer 知道被擋的回應最後的來源和它的 `frame-ancestors`。 |
| `CommitSameDocumentNavigation` | 文件內的歷史 traversal | 頁面的 script | 沒有 | 2、3 | 可 | Browser 每一項歷史的 state 沒有預算；被丟掉時 Browser 一直等回答，沒有逾時（推） |
| `SetHistoryOffsetAndLength` | session history 的位置和長度 | 固定 | 不需要 | 可 | 可 |  |
| `ReceivedRedirect` | 載入停在轉址 | 伺服器 | 自己沒有（靠函式庫的 header 上限）；每個請求轉址 20 次 | 可 | 9？ | 授權：`no-cors` 的請求跨來源轉址的 URL 和標頭送到 renderer。 |
| `ResourceResponse` | 整個 body 的回答 | 伺服器 | 沒有 | 1、2、3、5 | 9？ | 太大被丟掉，`load` 和 `error` 都不觸發，worker 的 `importScripts` 永遠等；Browser 收下整個 body。 授權：不透明的回應的狀態、URL 和 `Set-Cookie` 以外的標頭都送到 renderer；內容只擋認得出是 HTML、XML、JSON 的，沒有 `Content-Type` 的不檢查。 |
| `ResourceResponseHead` | 串流載入的 head 和 data pipe | 伺服器、頁面的 script | data pipe 512 KiB；`blob:` 的 body 沒有 | 1 | 9？ | `blob:` 的整個 body 放在這則訊息裡，太大時 head 被丟掉，`fetch` 失敗。 授權：和 `ResourceResponse` 相同。 |
| `ResourceComplete` | 串流載入結束 | 固定 | 不需要 | 可 | 可 |  |
| `IndexedDb` | 轉送 `IdbClientEvent` | 見下面各列 | 見下面各列 | 見下面各列 | 可 |  |
| `IndexedDb` → `DatabasesResult` | 回答 `indexedDB.databases()` | 頁面的 script | 每個名字 32 M 個 UTF-16 單位；總量沒有 | 1、2 | 可 | 全部名字的總量沒有上限，超過一則訊息的上限被丟掉，promise 永遠不結束。 |
| `IndexedDb` → `VersionChange` | 別的連線要升級或刪除 | 固定 | 不需要 | 可 | 可 |  |
| `IndexedDb` → `Blocked` | open 或 delete 被擋住 | 固定 | 不需要 | 可 | 可 |  |
| `IndexedDb` → `UpgradeNeeded` | 升級開始，帶整份 schema | 頁面的 script | 每個名字和 key path 32 M 個 UTF-16 單位；整份 schema 沒有 | 1、2 | 可 | 整份 schema 沒有總量的上限；被丟掉時 `open()` 沒有任何事件，升級的 transaction 一直開著（推） |
| `IndexedDb` → `OpenSuccess` | open 完成，帶整份 schema | 頁面的 script | 和 `UpgradeNeeded` 相同 | 1、2 | 可 | 被丟掉時 `open()` 永遠不結束；schema 在磁碟上，之後每次 open 都一樣。 |
| `IndexedDb` → `OpenError` | open 失敗 | Browser | 不需要 | 可 | 可 |  |
| `IndexedDb` → `DeleteSuccess` | delete 完成 | 固定 | 不需要 | 可 | 可 |  |
| `IndexedDb` → `DeleteError` | delete 失敗 | Browser | 不需要 | 可 | 可 |  |
| `IndexedDb` → `OpResult` | 一個請求的結果 | 頁面的 script | 每個結果 64 MiB，只有 Browser | 7 | 可（沒有測試） | 結果一產生就送，沒有 window；幾個並行的大 `get()` 可以超過佇列的上限，renderer 被結束（推） |
| `IndexedDb` → `TransactionComplete` | transaction commit 了 | 固定 | 不需要 | 可 | 可 |  |
| `IndexedDb` → `TransactionAbort` | transaction 中止了 | 固定、Browser | 不需要 | 可 | 可 |  |
| `IndexedDb` → `ConnectionClosed` | 連線被強制關掉 | 固定 | 不需要 | 可 | 可 |  |
| `Blob` | 讀取開始，帶 data pipe | 固定 | 每個 renderer 同時 64 個讀取，只有 Browser | 可 | 可 |  |
| `WebSocket` | 轉送 `WebSocketClientEvent` | 見下面各列 | 每條連線 2 MiB 的額度；每個 renderer 255 條 | 7 | 可 | 255 條各 2 MiB，加起來 510 MiB，超過佇列的上限（推） |
| `WebSocket` → `Opened` | handshake 完成 | 頁面的 script | protocol 64 KiB | 可 | 可 |  |
| `WebSocket` → `MessageChunk` | 收到的訊息的一段 | 伺服器 | 一段 256 KiB、額度 2 MiB、一則 64 MiB，兩邊 | 可 | 可 |  |
| `WebSocket` → `SendAck` | 已經寫進 socket 的量 | 固定 | 不需要 | 可 | — |  |
| `WebSocket` → `Closing` | 對方送了 Close | 伺服器 | reason 123 bytes | 可 | 可 |  |
| `WebSocket` → `Closed` | 連線結束 | 伺服器 | reason 123 bytes | 可 | 可 |  |
| `BroadcastChannel` | 送達廣播的訊息 | 別的 renderer | `data`、bitmap、inline 的 blob 各 64 MiB，送的 renderer 和 Browser | 2、6、7 | 可 | 每個跨 process 的訂閱者各一份，沒有預算，次數由別的分頁決定，收的分頁會被結束；被丟掉時送的人不知道。 |
| `SyncResourceResponse` | 回答 main thread 的同步 XHR | 伺服器 | 沒有 | 1、2、3 | 9？ | 太大被丟掉，main thread 永遠卡住；Browser 收下整個 body 和全部轉址的 head。 授權：和 `ReceivedRedirect`、`ResourceResponse` 相同。 |
| `DedicatedWorkerScript` | dedicated worker 的主要 script | 伺服器 | 沒有 | 1、2、3 | 9？ | 太大被丟掉，worker 的 thread 永遠等，擁有者沒有 `error`；Browser 收下整個 body。 授權：和 `no-cors` 的請求相同：模式和目的地是 renderer 選的。 |
| `CreateSharedWorker` | 啟動 shared worker，帶 script | 伺服器、別的 renderer | 沒有 | 1、2、3、5、6？ | 可 | Browser 留著整個 body、URL 和名字；被丟掉時 worker 一直停在啟動中，client 沒有 `connect` 也沒有 `error`。 |
| `SharedWorkerConnect` | 把新 client 的 port 交給 worker | 固定 | 不需要 | 7？ | 可 | 同一個 key 的任何 client 每次 `new SharedWorker()` 送一則，數量沒有上限。 |
| `TerminateSharedWorker` | 停掉沒有擁有者的 worker | 固定 | 不需要 | 可 | 可 |  |
| `SharedWorkerError` | 在 client 觸發 `error` | 固定 | 不需要 | 可 | 可 |  |
| `StorageAreaOpened` | 同步的回答：全部的項目 | 別的 renderer、頁面的 script | 每個 storage 10 MiB，寫入時 Browser 檢查 | 可 | 可 |  |
| `NewWindowCreated` | 同步回答 `window.open` | 固定 | 不需要 | 可 | 可 |  |
| `NewWindowCreated` → `Blocked` | 沒有開視窗 | 固定 | 不需要 | 可 | — |  |
| `NewWindowCreated` → `Ignored` | 在別處開了，回傳 null | 固定 | 不需要 | 可 | — |  |
| `NewWindowCreated` → `Created` | 新頁面的 token 和視窗屬性 | 固定 | 不需要 | 可 | 可（沒有測試） |  |
| `Cookies` | 同步的回答：cookie 字串 | 伺服器、頁面的 script | 每個網域 180 個、每個 4,096 bytes，`net` 在寫入時檢查 | 可 | 可 |  |
| `CookiesEnabled` | 同步的回答：布林值 | 固定 | 不需要 | 可 | 可 |  |
| `FontFamily` | 同步的回答：字型家族的 face | Browser | 沒有明訂（受系統的字型限制） | 可 | 9？ | 授權：字型檔的編號是整個 Browser 共用、照第一次被要的順序給的，看得出別的 renderer 要過哪些字型（推） |
| `FontFallback` | 同步的回答：fallback 的家族 | Browser | 受字型家族的數量限制 | 可 | 可 |  |
| `FontFiles` | 同步的回答：最多 16 個字型檔 | 固定 | 16 個，Browser 檢查請求 | 3？ | 可 | 被攻破的 renderer 一直要求卻不讀時，fd 堆在 Browser 的佇列裡，佇列的上限只算位元組（推） |
| `FontUniqueName` | 同步的回答：檔案和索引 | 固定 | 不需要 | 可 | 9？ | 授權：和 `FontFamily` 相同（推） |
| `StorageAreaChanged` | `localStorage` 的一次改動 | 別的 renderer | `Set` 受 10 MiB 的配額限制，只有 Browser；URL 和 `Remove` 的 key 沒有 | 1、6、7 | 8？ | 每次改動送給每個有這個 storage 的 renderer，不合併，收的一邊沒有預算；被丟掉時那個 renderer 的複本從此不一致。 授權：`url` 是寫的那個 renderer 說的。 |
| `StorageAreaChangeFailed` | Browser 拒絕這個 renderer 的改動 | 頁面的 script | 10 MiB 的配額 | 可 | 可 |  |
| `UpdateVisualProperties` | viewport 的大小、比例、surface | 固定 | 不需要 | 可 | 可（沒有測試） |  |
| `StopFrameLoading` | 上層呼叫了 `window.stop()` | 固定 | 不需要 | 7？ | 可（沒有測試） | 上層的 renderer 每次 `window.stop()` 對每個下層的 local root 各送一則。 |
| `UpdateScreenRects` | 視窗在螢幕上的位置和大小 | 固定 | 不需要 | 可 | 可 |  |
| `RequestVisualState` | 目前的 frame 到 Viz 時通知 | 固定 | 不需要 | 可 | — |  |
| `RequestIdleFrame` | 閒置後出一個 frame（測試用） | 固定 | 不需要 | 可 | — |  |
| `WebDriver` | 在 frame 裡做 WebDriver 的工作 | 外部的 client | 進 Browser 時 64 MiB；這一段沒有 | 2、3 | 可 | Browser 等 `WebDriverReply` 沒有逾時；被丟掉時 Browser 一直留著整份指令的複本，client 永遠沒有回答。 |
| `WebDriver` → `ExecuteScript` | 帶參數執行函式 | 外部的 client | JSON 64 MiB，進 Browser 時；巢狀 128 層，只有 renderer | 1、2、4、5 | 可 | 參數編碼後可以超過一則訊息的上限，被丟掉後永遠沒有回答；巢狀太深時 renderer 拒絕這則訊息後結束（推） |
| `WebDriver` → `FindElements` | 用 CSS 或標籤名找元素 | 外部的 client | 64 MiB，進 Browser 時 | 可 | 可 |  |
| `WebDriver` → `ElementRect` | 元素的矩形 | 外部的 client | 64 MiB，進 Browser 時 | 可 | 可 |  |
| `WebDriver` → `ElementTagName` | 元素的標籤名 | 外部的 client | 64 MiB，進 Browser 時 | 可 | 可 |  |
| `WebDriver` → `ElementAttribute` | 元素的 attribute | 外部的 client | 64 MiB，進 Browser 時 | 可 | 可 |  |
| `WebDriver` → `ElementProperty` | 元素的 property | 外部的 client | 64 MiB，進 Browser 時 | 可 | 可 |  |
| `WebDriver` → `SwitchToFrame` | 找出子 frame | 外部的 client | 64 MiB，進 Browser 時 | 可 | 可 |  |
| `WebDriver` → `ElementClickPoint` | 捲進畫面，給點擊的位置 | 外部的 client | 64 MiB，進 Browser 時 | 可 | 可 |  |
| `WebDriver` → `ElementScreenshotRect` | 元素看得到的矩形 | 外部的 client | 64 MiB，進 Browser 時 | 可 | 可 |  |
| `WebDriver` → `FrameViewport` | frame 的 viewport 矩形 | 固定 | 不需要 | 可 | 可 |  |
| `WebDriver` → `ElementSendKeys` | 準備對元素打字 | 外部的 client | 64 MiB，進 Browser 時 | 可 | 可 |  |
| `WebDriver` → `Probe` | 第一個符合 selector 的元素 | 外部的 client | 64 MiB，進 Browser 時 | 可 | 可 |  |
| `WebDriver` → `ScrollIntoViewIfNeeded` | 把第一個符合的元素捲進畫面 | 外部的 client | 64 MiB，進 Browser 時 | 可 | 可 |  |
| `WebDriver` → `RemoteFrameViewport` | Browser 問子 frame 的 proxy 在哪裡 | 固定 | 不需要 | 可 | 可 |  |
| `WebDriver` → `ElementClear` | 清空可編輯的元素 | 外部的 client | 64 MiB，進 Browser 時 | 可 | 可 |  |
| `DevToolsAttach` | 接上 DevTools 的 session | 固定、別的 renderer | state 1 MiB，只有 Browser，不算項目數 | 3、4 | 8 | 1 MiB 只算字串的位元組，被攻破的 renderer 用大量的空項目可以通過；Browser 留著，再複製給下一個 renderer。 授權：帶的 state 可能是別的 renderer 寫的，收的 renderer 照著執行裡面的指令（推） |
| `DevToolsDetach` | session 結束 | 固定 | 不需要 | 可 | 可 |  |
| `DevToolsMessage` | 一個 CDP 指令 | 外部的 client | 64 MiB，進 Browser 時 | 3、7 | 可 | shell 留著每一則還沒回答的訊息，個數和位元組都沒有預算；指令的數量沒有上限，等回答沒有逾時。 |
| `WasHidden` | 分頁藏起來 | 固定 | 不需要 | 可 | 可 |  |
| `WasShown` | 分頁顯示出來 | 固定 | 不需要 | 可 | 可 |  |
| `SetFocus` | 頁面得到或失去系統的焦點 | 固定 | 不需要 | 可 | 可 |  |
| `ScrollRectToVisible` | 別的 renderer 的子 frame 要捲進畫面 | 固定 | 不需要 | 可 | 可 |  |
| `UpdateUserActivationState` | 別的 renderer 的 user activation | 固定 | 不需要 | 可 | 8（已知） | 授權：轉來的「使用者點了」沒有對照過 Browser 實際送出的輸入。 |
| `SetFocusedFrame` | 分頁的焦點在哪個 frame | 固定 | 不需要 | 7？ | 可 | 別的 renderer 每回報一次焦點改變就送一則。 |
| `AdvanceFocus` | Tab 走進這個 local root | 固定 | 不需要 | 2、3 | 可 | Browser 等回答沒有逾時，這段時間分頁全部的輸入事件排在沒有上限的佇列裡。 |
| `PopupMenuClosed` | `<select>` 的選單關了 | 固定 | 不需要 | 可 | 可 |  |
| `HitTestAt` | 要 main thread 做 hit test | 固定 | 不需要 | 可 | 可 |  |
| `Shutdown` | 結束 main thread | 固定 | 不需要 | 可 | — |  |
| `Unload` | 卸載文件後結束 | 固定 | 不需要 | 可 | — |  |
| `Crash` | `chrome://crash` | 固定 | 不需要 | 可 | — |  |

## Browser／Viz 送給 renderer 的 compositor 的（`CompositorMsg`）

| 訊息 | 做什麼 | 大小誰決定 | 上限和誰檢查 | 判定 | 授權 | 說明 |
| --- | --- | --- | --- | --- | --- | --- |
| `SharedImagePixelsReturned` | Viz 不再拿著 pixel 的 buffer | 固定 | 不需要 | 可 | — |  |
| `BeginFrame` | 該出一個 frame 了 | 固定 | 不需要 | 2 | 9？ | Viz 等這個 sink 的回答，沒有逾時；1 秒後只警告一次，之後這個 sink 不再收到 `BeginFrame`。 授權：`sequence` 是整個 display 共用的計數，看得出別的 client 有沒有在出畫面（推） |
| `HandleInputEvent` | 給 compositor thread 的輸入 | 見下面各列 | 沒有 | 可 | 可 |  |
| `HandleInputEvent` → `MouseMove` | 滑鼠移動 | 固定 | 不需要 | 可 | 可 |  |
| `HandleInputEvent` → `MouseDown` | 按下按鍵 | 固定 | 不需要 | 可 | 可 |  |
| `HandleInputEvent` → `MouseUp` | 放開按鍵 | 固定 | 不需要 | 可 | 可 |  |
| `HandleInputEvent` → `MouseWheel` | 滾輪或觸控板 | 固定 | 不需要 | 可 | 可 |  |
| `HandleInputEvent` → `BubbledScroll` | 子 local root 沒用掉的捲動量 | 固定 | Browser 把捲動量夾在它記的範圍內 | 可 | 可 |  |
| `HandleInputEvent` → `MouseLeave` | 滑鼠離開這個 local root | 固定 | 不需要 | 可 | — |  |
| `HandleInputEvent` → `Key` | 鍵盤按下或放開 | 使用者、外部的 client | 沒有 | 1、2 | 可 | 字串超過一則訊息的上限被丟掉，但等 `InputEventAck` 的項目已經記下，永遠不會清掉。 |
| `HandleInputEvent` → `BubbledKeyScroll` | 子 local root 沒用掉的按鍵捲動 | 固定 | 不需要 | 可 | 可 |  |
| `ContextLost` | GPU 的裝置遺失 | 固定 | 不需要 | 可 | — |  |

## renderer 送給 Viz 的（`CompositorFrameSinkMsg`）

| 訊息 | 做什麼 | 大小誰決定 | 上限和誰檢查 | 判定 | 授權 | 說明 |
| --- | --- | --- | --- | --- | --- | --- |
| `SubmitCompositorFrame` | 送出一個 frame | 頁面的 script | render pass 1,024、quad 262,144、filter 32、hit test 的區域 1,024、texture 每邊 8,192，只有 Browser；`resource_list` 沒有 | 1、2、3、4、6 | 可 | render pass 的數量只有 Browser 檢查，超過時被結束（測）；太大被丟掉後 sink 從此停住；Viz 留著的 frame 沒有位元組的預算。 |
| `SetNeedsBeginFrame` | 訂閱或取消 `BeginFrame` | 固定 | 不需要 | 可 | 可 |  |
| `DidNotProduceFrame` | 回答 `BeginFrame`：沒有 frame | 固定 | 不需要 | 可 | 可 |  |
| `CreateSharedImage` | 把 RGBA 的 pixel 放上 GPU | 頁面的 script | 每邊 8,192（最多 256 MiB），只有 Browser；Viz 另有每個 client 的位元組、個數和全部的總量 | 2、4？、5、6 | 可 | 超過 Viz 的上限時不建立，client 不知道，畫出來是空的；pixel 超過一則訊息的上限被丟掉（測）；一個 frame 裡幾張大的超過佇列的上限，renderer 自己結束（測） |
| `DestroySharedImage` | client 不用這個 mailbox 了 | 固定 | 不需要 | 可 | 可 |  |

## Browser 和 Viz 之間的（`VizMsg`、`DisplayMsg`，不過 process）

`VizMsg`：

| 訊息 | 做什麼 | 大小誰決定 | 上限和誰檢查 | 判定 | 授權 | 說明 |
| --- | --- | --- | --- | --- | --- | --- |
| `FrameSink` | 放進 Viz 佇列的包裝 | 見下面各列 | 沒有 | 7 | 可 | Viz 的佇列沒有上限，也沒有頻率的限制，renderer 排 frame 可以比 Viz 處理得快。 |
| `FrameSink` → `SubmitCompositorFrame` | 送出一個 frame | 頁面的 script | 和 `CompositorFrameSinkMsg` 的同名訊息相同 | 1、2、3、4、6 | 可 | 和 `CompositorFrameSinkMsg` 的 `SubmitCompositorFrame` 相同。 |
| `FrameSink` → `SetNeedsBeginFrame` | 訂閱或取消 `BeginFrame` | 固定 | 不需要 | 可 | 可 |  |
| `FrameSink` → `DidNotProduceFrame` | 回答 `BeginFrame`：沒有 frame | 固定 | 不需要 | 可 | 可 |  |
| `FrameSink` → `CreateSharedImage` | 把 RGBA 的 pixel 放上 GPU | 頁面的 script | 和 `CompositorFrameSinkMsg` 的同名訊息相同 | 2、4？、5、6 | 可 | 和 `CompositorFrameSinkMsg` 的 `CreateSharedImage` 相同（推） |
| `FrameSink` → `DestroySharedImage` | client 不用這個 mailbox 了 | 固定 | 不需要 | 可 | 可 |  |
| `Display` | Browser 的 UI 控制 Viz 的顯示 | 見下面各列 | 不需要 | 可 | — |  |
| `Display` → `Resize` | 輸出的大小 | 使用者 | Viz 沒有；自動化夾到 8,192 | 可 | — |  |
| `Display` → `SetBackgroundColor` | 背景的顏色 | 固定 | 不需要 | 可 | — |  |
| `Display` → `ForceRedraw` | 再畫一次 | 固定 | 不需要 | 可 | — |  |
| `Display` → `LoseContext` | 讓 GPU 的裝置遺失 | 固定 | 不需要 | 可 | 可 |  |
| `Display` → `RequestCopyOfOutput` | 複製下一個畫出來的 frame | Browser | 沒有 | 2 | 可 | 自動化的回答等在 closure 裡，沒有逾時；視窗沒有畫的時候請求一直重排。 |
| `Display` → `Shutdown` | 結束 Viz | 固定 | 不需要 | 可 | — |  |
| `RegisterFrameSinkId` | 登記新的 client | 固定 | 不需要 | 可 | 可 |  |
| `InvalidateFrameSinkId` | client 走了，丟掉它的 surface | 固定 | 不需要 | 5 | 8？ | main renderer 結束時沒有替 main sink 送這則訊息，它的 surface 和 shared image 一直留在 Viz。 授權：換網站而且留著舊畫面時，舊網站的 sink 到新的第一個畫面出來之前都還能改分頁顯示的內容，沒有逾時（推） |
| `RegisterFrameSinkHierarchy` | 上層可以嵌入下層 | 固定 | 不需要 | 可 | 可 |  |
| `UnregisterFrameSinkHierarchy` | 撤銷嵌入 | 固定 | 不需要 | 可 | 可 |  |

`DisplayMsg`（和上面 `Display` → 的六列是同一批訊息）：

| 訊息 | 做什麼 | 大小誰決定 | 上限和誰檢查 | 判定 | 授權 | 說明 |
| --- | --- | --- | --- | --- | --- | --- |
| `Resize` | 輸出的大小 | 使用者 | Viz 沒有；自動化夾到 8,192 | 可 | — |  |
| `SetBackgroundColor` | 背景的顏色 | 固定 | 不需要 | 可 | — |  |
| `ForceRedraw` | 再畫一次 | 固定 | 不需要 | 可 | — |  |
| `LoseContext` | 讓 GPU 的裝置遺失 | 固定 | 不需要 | 可 | 可 |  |
| `RequestCopyOfOutput` | 複製下一個畫出來的 frame | Browser | 沒有 | 2 | 可 | 和上面的 `Display` → `RequestCopyOfOutput` 相同。 |
| `Shutdown` | 結束 Viz | 固定 | 不需要 | 可 | — |  |

## 統計

下面的數字是從上面各表數出來的。一列可以算在好幾條規則裡，帶「？」的也算在那一條；「見下面各列」的列不算進規則 1 到 7 的任何一條。`VizMsg` 的 `FrameSink` → 五列和 `DisplayMsg` 的六列是別處同一批訊息的重複。

規則 1 到 7：

| 訊息 | 列數 | 可 | 見下面各列 | 規則 1 | 規則 2 | 規則 3 | 規則 4 | 規則 5 | 規則 6 | 規則 7 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `RendererHostMsg` | 104 | 53 | 4 | 33 | 28 | 20 | 9 | 3 | 7 | 21 |
| `RendererMsg` | 105 | 73 | 1 | 18 | 16 | 11 | 2 | 3 | 10 | 13 |
| `CompositorMsg` | 12 | 10 | 0 | 1 | 2 | 0 | 0 | 0 | 0 | 0 |
| `CompositorFrameSinkMsg` | 5 | 3 | 0 | 1 | 2 | 1 | 2 | 1 | 2 | 0 |
| `VizMsg` | 17 | 12 | 0 | 1 | 3 | 1 | 2 | 2 | 2 | 1 |
| `DisplayMsg` | 6 | 5 | 0 | 0 | 1 | 0 | 0 | 0 | 0 | 0 |
| 合計 | 249 | 156 | 5 | 54 | 52 | 33 | 15 | 9 | 21 | 35 |

授權（規則 8、9）：

| 訊息 | 列數 | 不涉及 | 可 | 可（沒有測試） | 規則 8 | 規則 9 |
| --- | --- | --- | --- | --- | --- | --- |
| `RendererHostMsg` | 104 | 13 | 55 | 14 | 22 | 0 |
| `RendererMsg` | 105 | 11 | 73 | 5 | 3 | 13 |
| `CompositorMsg` | 12 | 3 | 8 | 0 | 0 | 1 |
| `CompositorFrameSinkMsg` | 5 | 0 | 5 | 0 | 0 | 0 |
| `VizMsg` | 17 | 5 | 11 | 0 | 1 | 0 |
| `DisplayMsg` | 6 | 4 | 2 | 0 | 0 | 0 |
| 合計 | 249 | 36 | 154 | 19 | 26 | 14 |

違反規則 8、9 的 40 列裡，27 列帶「？」，5 列是 `docs/limitations.md` 已經列的，剩下 8 列：`DidCommitSameDocumentNavigation`、`SameDocumentNavigationFailed`、`OpenUrl`、`CreateNewWindow`、`IndexedDb` → `BeginTransaction`、`DevToolsSessionState`、`DevToolsAttach`、`CommitNavigation`。

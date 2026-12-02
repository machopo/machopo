# RFC 0150：跨網站的 iframe 預設放在自己的 process（WebDriver 和 DevTools 的多 process、切換預設、清掉舊的路徑）

- 開始日期：2026-12-02
- 狀態：✅ 已完成：2026-12-02
- 進度和驗收：`progress.md`
- 細節：`details.md`

[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖的 **`T1`**，M4 的最後一份。它前面的每一份都在 `main` 了：`F1`（[RFC 0142](../0142-oopif-frame-tree/README.md)，frame tree）、`F2`（[RFC 0144](../0144-oopif-compositing/README.md)，畫面）、`I1`（[RFC 0146](../0146-oopif-hit-test-and-input/README.md)，hit test 和輸入）、`I2`（[RFC 0148](../0148-oopif-focus-and-keyboard/README.md)，focus 和鍵盤）、`S1`（[RFC 0147](../0147-cross-process-script/README.md)，script）。

## 摘要

把 `--site-per-process` 的行為變成唯一的做法：跨網站的 `<iframe>` 有自己的 renderer（multi process 下是它的網站自己的 process，single process 下是自己的一組 renderer thread），旗標和只為「關」存在的程式拿掉。**先切換**，再補上原本完全看不到別的 renderer 的 frame 的兩塊工具（WebDriver 切進去、在裡面找元素和執行 script；DevTools 把它當成一個自己的 target）和只在這個做法下才有的網頁行為缺口。

做完的樣子：WebDriver 和情境測試在跨網站的 iframe 裡和在頁面裡一樣用；DevTools 裡它是一個 `iframe` target；切換時量到會變差的 18 項 WPT 剩 1 項（決定不補的）。留下的差別在 `docs/limitations.md`。

## 動機

開始之前的情況（2026-12-02 盤點，數字和出處在 `details.md` 的「現況」）：

- **網頁的行為已經很接近**。整套 WPT（309,477 項）用同樣的跑法在兩種模式下各跑一次，結果相減：只在 `--site-per-process` 下才有的差異是 42 項，其中 24 項是變好（預設模式下跨網站的 iframe 開的視窗沒有 `opener`、分區的 storage），18 項是變差，分布在 9 個測試、4 個原因：`IntersectionObserver` 在別的 process 的 iframe 裡（6 個測試）、頁面卸載時的 keepalive `fetch`（1 個）、testdriver 切不進別的 process 的 frame（1 個）、帶 `SharedArrayBuffer` 的訊息經過跨 process 的 port（1 個，已知的限制）。reftest 168 個兩種模式結果相同。wdspec（3,073 項）只在旗標下失敗的有 7 項，全部是跨源 iframe 的（`switch_to_frame/cross_origin.py`、`get_current_url` 和 `get_title` 的 `iframe.py`、`perform_actions/wheel_frame.py`）。
- **工具完全看不到別的 process 的 frame**。WebDriver 和 DevTools 的每個指令都只送到分頁的主 renderer（`WebContents::webdriver`、`devtools_attach`、`devtools_message` 都是 `main_handle()`）：
  - WebDriver 的 `Switch To Frame` 對文件在別的 process 的 iframe 是 `no such frame`，所以裡面的 `Find Element`、`Execute Script`、`Element Click` 都做不了。WPT 的 testdriver 靠「逐一切進每個 frame、執行 script 比對編號」找 window，所以在別的 process 的 frame 裡用 `test_driver` 的測試會出錯。
  - DevTools 的 `Page.getFrameTree` 沒有那個 frame，`DOM.getDocument` 裡它的 `<iframe>` 沒有 `frameId` 和內容文件，`Runtime.evaluate` 到不了。`Target.setAutoAttach` 回成功但什麼都不接。截圖和 `Input.dispatch*` 是通的（它們經過 Browser 和 Viz）。
  - 情境測試的指令（找元素、等文字、點擊）走同一條路，看不進跨網站的 iframe。
- **兩條路徑並存**。旗標在五六處分流，都是「process 的鎖比對什麼」（關：最上層的網站；開：frame 自己的 origin），加上 headless 的兩處。每個動到這幾處的改動都要顧兩邊，`browser` 和 `shell` 的 `site_per_process` 測試多半是 in-process 和多 process、開和關的組合。
- **切換之後才會被所有人遇到的缺口**（現在只有加旗標的人遇到）：上面 WPT 的那幾項之外，還有 user activation 不跨 process 同步、別的 process 的 iframe 裡的 `<select>` 下拉選單、對別的 process 的子 frame 的 window 呼叫 `focus()` 不換 focused frame、遠端 parent 的子 window 的順序。哪些在這份補、哪些記成限制：「已決定的事項」第 7 條。

目標：

1. WebDriver 對文件在別的 process 的 frame 和對本地的一樣：`Switch To Frame`（用元素、用編號）、`Switch To Parent Frame`、在裡面 `Find Element`、`Execute Script`、元素的指令、`Element Click`（座標換算到最上層）、`Element Send Keys`，元素參照過期和 frame 不在了時回對的錯誤。情境測試的指令跟著通。
2. DevTools 看得到別的 process 的 frame：照 Chromium 的 target 模型，做到 `Runtime`、`Page`、`DOM` 能用（「已決定的事項」第 8 條）。
3. 補上決定要補的網頁行為缺口（「已決定的事項」第 7 條）。
4. `--site-per-process` 的行為變成唯一的做法（第 1 段就做）；拿掉旗標、`WebContents` 的那個狀態、只為「關」存在的分支和測試；`test.py`、wptrunner 的 product、CI、量測工具跟著改。
5. 文件：`docs/limitations.md` 裡只在「關」的時候成立的限制刪掉，只在「開」的時候成立而決定不補的寫成一般的限制；`docs/architecture.md` 的 process 模型；`docs/test-gaps.md` 裡「一個分頁只有一個 renderer」這類前提。

要解決的 `docs/limitations.md` 的限制：

- 「iframe」的「跨網站的 iframe 在預設模式下和頁面在同一個 renderer，只靠 security token 擋住互相存取…」整條（括號裡「WebDriver 跨行程支援尚未完成，因此該旗標目前預設關閉」跟著消失）；
- 「跨源的 window…」那一條裡「跨網站 `<iframe>` 在預設模式下呼叫 `window.open`…回傳 `null`」；
- 「名稱表和屬性值的表在同一個 renderer 裡共用」「timer 的 handle 計數器」「子資源的 blob URL 照登記它的 renderer 找」這三條裡關於跨網站 iframe 的部分（同網站、不同 origin 的 iframe 還在同一個 renderer，那一半留著）；
- 「WebDriver 和自動化」的 `Target.setAutoAttach` 那一條。

不在範圍內：

- **Resize 時畫面的同步**（路線圖的 `G3`）：獨立的一份，不擋這份（路線圖的決定 6）。
- **把 WPT 的預期全部修到照預期**：WPT 在這裡是看覆蓋率的工具（「已決定的事項」第 1 條）。這份只負責「切換造成的差異都有解釋」。
- **`main` 上現有的 CI 失敗**（盤點時每天的 Nightly 是紅的，`details.md` 的「盤點時 `main` 的狀態」）：和這份無關，另外處理。
- **process 的數量上限、跨 `BrowsingInstance` 重用 process**：路線圖留到量到記憶體壓力之後。
- **同網站、不同 origin 的 iframe 分開**（Chromium 的 origin isolation、`Origin-Agent-Cluster`）：這份的單位是網站。
- **shared worker、service worker、`BroadcastChannel`**：machopo 沒有。

## 設計概要

給網頁的作者和使用者：不用加任何參數，嵌在頁面裡的別的網站的 iframe 就在另一個 process。看得到的差別應該只有變好的那幾樣（跨網站的 iframe 開的視窗有 `opener`；一個網站的 renderer 當掉或被攻破，碰不到嵌它的頁面）。模式只剩兩種：multi process（預設），和 `--single-process`：那時跨網站的 iframe 是同一個 process 裡自己的一組 renderer thread，行為一樣，但沒有隔離（同一個位址空間）。

給寫測試和用自動化的人：

```python
# WebDriver：和以前一樣寫，iframe 在不在別的 process 不用管
driver.switch_to.frame(driver.find_element(By.CSS_SELECTOR, "iframe"))  # 別的網站的
driver.find_element(By.ID, "pay").click()
driver.switch_to.parent_frame()
```

情境測試的 `frame <selector>`、`wait-text`、`click`、`scroll-to` 對跨網站的 iframe 也能用。`test.py` 的 `--site-per-process` 和 `MACHOPO_SITE_PER_PROCESS` 拿掉（沒有另一種模式了）。

給用 DevTools 協定的人：和 Chrome 一樣，別的 process 的 frame 是一個自己的 target（`type: "iframe"`），`Target.setAutoAttach` 之後收到 `Target.attachedToTarget`，用它的 `sessionId` 對那個 frame 下指令。

給改 machopo 的人：`WebContents` 沒有 `site_per_process` 了，`site_info::allows`（照最上層網站比對鎖）沒有了，鎖一律照 frame 的 origin。自動化的指令不再假設「分頁只有一個 renderer」：Browser 照 frame 找到它現在在哪個 renderer 再送。

## 詳細設計

每一塊開始前的情況（檔案和行號）、Chromium 的對應在 `details.md`。下面是做成的樣子；現在的行為的說明在 `docs/architecture.md` 的「Process 的邊界」前後那幾段。

### WebDriver 進別的 process 的 frame

- **frame 的編號是 Browser 認得的**：每個 frame 在 Browser 的 `FrameTreeNode` 上的 `DevToolsFrameToken`。它跟著 frame 走，文件換 process 時不變（Chromium 的 frame id 也是這個）。
- **Browser 照 frame 送**（`browser` 的 `webdriver_router`、`WebContents::webdriver`）：用編號找到節點、它現在的 renderer 和 local root，指令送過去。renderer 那邊照舊用自己的名字（local root 沒有 id、底下的 frame 是 `LocalFrameToken`、文件在別處的子 frame 是 proxy 的 `RemoteFrameToken`），來回由 Browser 換。回覆只認被問的那個 renderer 的；別人的、晚到的丟掉（被換掉的 renderer 晚到的回覆是正常的，所以不當壞訊息）。
- **frame 的文件離開被問的 renderer 時**，還沒回覆的指令交還給 embedder，照 main frame 換 renderer 的規則：會改頁面的回錯誤，其他的重送到 frame 現在的地方。
- **元素參照**照舊是發它的 renderer 的：文件換了 process 之後是 `stale element reference`。
- **位置**：renderer 回的是它自己 local root 的 viewport 裡的。Browser 往上一層層問嵌著它的 frame 的 renderer「這個子 frame 在你的 viewport 的哪裡」（`WebDriverCommand::RemoteFrameViewport`，當場排版），加起來。原本打算用 Viz 的 hit test 資料，做了才發現頁面剛載入、iframe 還沒畫出來時沒有資料（wdspec 的 `wheel_frame.py` 因此失敗）；chromedriver 也是把各層的位移加起來。
- **Viz 還沒畫出來的 frame 靠問 renderer 找**：同一個原因，滑鼠和滾輪事件會落到外面那一層。`InputRouter` 在「上層說這個 iframe 有框、在可見範圍（或還沒說），而 Viz 的資料裡沒有它」時改問 renderer（既有的 `HitTestAt`，Chromium 的 slow path）。這一項不只影響 WebDriver，使用者的輸入也走它。
- **捲進可見範圍**跨 renderer 接力（第 3 段做的），WebDriver 的指令在回覆之前先送，Browser 問位置時上層已經捲好了。
- **情境測試的指令走同一條路**（「已決定的事項」第 6 條）：`Probe` 和 `ScrollIntoViewIfNeeded` 兩個 renderer 原生的 WebDriver 指令取代原本的兩條訊息；執行器每次查詢前用「找元素」加 Switch To Frame 找 frame。

Chromium 的 chromedriver 走的是 DevTools：對每個別的 process 的 frame 的 target 開一個扁平的 session。不選的理由在「已決定的事項」第 5 條。

### DevTools 的 target

- 文件在自己的 renderer 裡的 frame（不是 main frame 的 local root）是一個 target：`type: "iframe"`，`targetId` 是它的 `DevToolsFrameToken`，`parentFrameId` 是它上一層的 frame。`Target.getTargets` 列出來，`Target.targetCreated`／`targetDestroyed` 跟著 frame tree。
- `Target.setAutoAttach { autoAttach, flatten: true }`：設在一個 session 上，它的 target 正下面一層的 `iframe` target（現有的和之後的）各接上一個 session，在這個 session 上發 `Target.attachedToTarget`。巢狀的 frame 由它上一層的 session 接。`Target.attachToTarget` 也接得上。
- session 的指令送到那個 frame 的 local root 的 renderer。renderer 這一側的 session 本來就掛在 local root 上，agent 的結構沒有改；改了兩處（`Page` agent 的 top frame 的 origin 用文件的；`DOM` agent 給遠端的 `<iframe>` 節點 `frameId`）。Browser 自己回答的、屬於分頁的方法在 frame 的 session 上是 `method not found`。
- frame 的文件換到別的 renderer 而仍然是 target 時，session 帶著狀態接過去；不再是 target 時 session 結束（`Target.detachedFromTarget`）。
- 沒做的（`docs/limitations.md`）：`waitForDebuggerOnStart`、`Target.targetInfoChanged`、分頁的方法在 frame 的 session 上。

### 只在這個做法才有的網頁行為缺口

補了五項（「已決定的事項」第 7 條），每一項都是「renderer 告訴 Browser、Browser 轉給別的 renderer」：

- **`IntersectionObserver`**：沒有指定 root 時，root 是嵌它的一方說露出的那一塊（上層本來就在送，`SynchronizeChildVisualProperties`）。被捲出去的 frame 不出畫面，觀察另外排 task 算；露出的範圍一變當場算。
- **keepalive 的請求**：旗標跟著請求到 Browser；renderer 放掉請求時說明是 script 中止的還是文件走了；文件、worker 或 renderer 走了時 Browser 讓它跑完、自己跟轉址。
- **user activation**：啟動時（分派事件之前）和用掉時告訴 Browser，Browser 通知上面每一層、用掉時通知整頁。
- **`focus()`**：對別的 renderer 的 frame 的 window 呼叫時，Browser 設 focused frame、通知每個 renderer。
- **捲進可見範圍**：frame 樹的根捲完之後，請嵌它的 renderer 把 iframe 的那一塊捲進來，再往上。

做的時候另外修了一個切換造成、盤點沒列到的：別的網站的 frame 把另一個 frame 導覽到 `about:blank`，那份文件搬到發起者的 renderer 時 origin 是不透明的。Browser 在 commit 時告訴 renderer 是哪個 frame 發起的（`CommitNavigation` 的 `origin_source`）。

`document.referrer` 原本列在這裡，做的時候拿掉：machopo 沒有這個屬性，不是切換造成的。

### 切換和清理

- `WebContents` 不再有 `site_per_process`：`prepare_subframe_commit` 一律走；`register_loader`、`open_storage_area`、彈出視窗的鎖一律用 `allows_origin`；`site_info::allows` 和它的測試拿掉。headless 的兩個分支（輸入之後多等一次所有 local root 的畫面、`reftest-wait` 結束時再要一次畫面）留「開」的那一支。
- 命令列：`--site-per-process` 拿掉，沒有關掉的開關（「已決定的事項」第 2 條）。`--single-process` 還在：renderer 是 thread，跨網站的 iframe 一樣有自己的一組。
- `test.py`、wptrunner 的 product、`shell` 的 `scenario`：拿掉開關和 `MACHOPO_SITE_PER_PROCESS`。
- 測試：`browser` 和 `shell` 裡「關」的那一半拿掉或改寫（`site_per_process_flag_switches_storage_area_lock_to_frame_origin`、`run_a_to_b_isolation` 的關的那一半、`*_in_default_mode` 那一組變成唯一的模式）。
- 完整的清單（盤點到的每一處）在 `details.md` 的「旗標分流的地方」；路線圖要的「舊路徑清理清單」就是它。

### 測試

- **WebDriver**：`driver` 的整合測試（對真的 machopo）加跨網站 iframe 的每個指令；wdspec 裡切 frame 的測試兩種 iframe 都跑。testdriver 的那個 WPT 不再出錯。
- **DevTools**：`shell` 的 pipe 測試：target 的清單和事件、auto-attach、child session 的 `Runtime.evaluate`、`DOM.getDocument`、`Page.getFrameTree`，frame 換 process 時 session 的結束。
- **網頁行為**：補的每一項有 WPT（`intersection-observer/` 的 6 個測試、`fetch/api/basic/keepalive.any.html`）加 `shell` 的 `site_per_process` 測試。
- **切換的驗收是相對的**（「已決定的事項」第 1 條）：切換造成的差異是盤點時兩種模式用同樣的跑法相減得到的那一份（WPT 42 項、wdspec 7 項、reftest 沒有；`details.md`）。切換之後舊的做法不在了，沒有東西可以再對照，所以第 1 段把這一份記進預期結果，之後各段把自己補好的那幾項改回通過；收尾時每一項要嘛修了、要嘛寫明是哪個決定不補的缺口。
- **mutation test**：新的核對（frame 編號的歸屬、child session 的歸屬、鎖）；RFC 0147 留下的六份過期的清單在這份改寫、重跑（`docs/test-gaps.md`）。每一段收尾時把前面各段的清單一起重跑。
- **Browser 處理 renderer 訊息的 fuzz**：新的訊息加進去。
- **量測工具**：`bench.py` 的各項在新的預設下各跑一次自己的測試（它們檢查每個 renderer 都寫出 trace、census），確認數字沒有因為多出 process 而變。

### 分階段

先切換，再補（「已決定的事項」第 3 條）：

1. **切換和清理**：別的 renderer 的 iframe 裡 `<select>` 的下拉選單（「已決定的事項」第 4 條）；`WebContents` 的旗標、`site_info::allows`、每一處「關」的分支、命令列的 `--site-per-process`、`test.py` 和 wptrunner 的開關、情境的 `site-per-process=`；測試裡「關」的那一半；切換造成的已知差異（盤點的 WPT 42 項、wdspec 7 項）記進預期結果和 `docs/limitations.md`。`cargo test --workspace`、reftest、情境要過。
2. **WebDriver 進別的 renderer 的 frame**，連同情境測試的指令。
3. **網頁行為的缺口**：決定要補的那幾項。
4. **DevTools 的 target**。
5. **收尾**：RFC 0147 留下的過期 mutation 清單連同這份各段的一起重跑、量測工具、文件。

五段在同一個 branch 上做完，一起 merge。

## 缺點

- **每個跨網站的 iframe 多一個 process**（同一個 `BrowsingInstance` 裡同網站的共用）：記憶體和啟動時間。廣告多的頁面會多出很多 process；沒有上限（路線圖留到之後）。
- **工具變複雜**：WebDriver 的每個指令多一步「這個 frame 現在在哪」；DevTools 的 client 要處理多個 session 和自己拼 frame tree（和對 Chrome 一樣，但現在對 machopo 不用）。
- **測試變慢**：跨網站 iframe 的測試都要多起 process。
- **沒有退路**：舊路徑清掉之後，切換造成的問題只能往前修（「已決定的事項」第 2 條）。
- **決定不補的缺口變成所有人的限制**。

## 理由和其他做法

- **不做**：兩條路徑一直並存，跨網站的 iframe 和頁面一直在同一個 process（只靠 security token 擋），`F1` 到 `S1` 做的東西沒有人用到。
- **工具都補好再切換**（路線圖原本的順序）：`main` 上沒有退步的期間。不選（「已決定的事項」第 3 條）：那樣剩下的每一段都要在旗標後面做、兩邊都測，還要先替 `wdspec` 和情境加之後就拿掉的開關。
- **WebDriver 走 DevTools 的 session**（chromedriver 的做法）：等於 WebDriver 依賴 DevTools 那一段，而 machopodriver 的指令本來就不是 CDP 的。

完整的比較在 `details.md`。

## 先例

- **Chromium**：桌面版從 Chrome 67 起預設 site isolation。`--site-per-process` 還在（強制每個網站一個 process），另有關掉的開關（`--disable-site-isolation-trials`）和記憶體少的 Android 上的部分隔離。DevTools：別的 process 的 frame 是 `iframe` target，`Target.setAutoAttach` 接上 child session，每個 session 的 frame tree 只有本地的。chromedriver 對每個這樣的 target 開一個 session。`IntersectionObserver`：父 frame 把 viewport 的交集送給子 frame。user activation：Browser 的 `FrameTreeNode` 記一份、複製到 proxy。
- **Firefox（Fission）**：2021 年起桌面版預設。WebDriver（Marionette）在 parent process 照 `BrowsingContext` 把指令送到對的 content process（JSWindowActor），不經過 DevTools：和這裡 WebDriver 的看法同一個形狀。
- **WebDriver 規範**：frame 的切換是「目前的 browsing context」，沒有 process 的概念；元素參照屬於發它的 browsing context 的文件。

## 已決定的事項

2026-12-02：

1. **WPT 是看覆蓋率的工具，切換的驗收用「兩種模式同樣的跑法相減」，不要求整套照預期，也不先把 `main` 的基準修綠**（使用者決定）：盤點時 `main` 的預設模式整套跑一次有 225 項和記下的預期不同（幾乎都在 `cookies/`，和旗標無關：兩種模式都有；每天的 Nightly 從 2026-12-01 起是紅的），而 `cookies/` 的結果會跟著跑法變（單獨跑、整個目錄跑、分四塊跑各不相同）。相減之後旗標造成的差異是 42 項，分得出來。不選先修基準：那是另一件事，量很大，而這份要的只是分得出哪些差異是切換造成的。預期結果整套要不要重記、什麼時候記，不綁在這份；這份只把切換造成的那幾十項記進去（第 1 段），之後各段把補好的改回來。

2. **這份之後只有兩種模式：multi process（預設）和 single process；兩種都讓跨網站的 iframe 有自己的 renderer，不留舊的路徑，也不留關掉的開關**（使用者決定，原本「待決定」的第 3 條）：現在是兩個獨立的開關（renderer 是 process 還是 thread；跨網站的 iframe 有沒有自己的 renderer）乘出四種跑法。之後「跨網站的 iframe 有自己的 renderer」不是一種模式，是唯一的做法：multi process 下是它的網站自己的 process，single process 下是同一個 process 裡自己的一組 renderer thread（現在 `--single-process --site-per-process` 的樣子，這條路線圖每個跨 process 的測試的 in-process 版本跑的就是它）。Browser 的 frame tree、proxy、訊息的轉送兩種模式是同一套；所以 WebDriver 和 DevTools 的路由只要是「Browser 照 frame 找到它的 renderer 再送」，兩種模式都通，不分別做。不選留一個關掉的開關（Chromium 的 `--disable-site-isolation-trials`）：留著就是兩條路徑繼續並存；Chromium 留著是因為有記憶體少的裝置和企業的相容性要顧，machopo 沒有。single process 下跨網站的 iframe 和頁面還是同一個位址空間，沒有安全上的隔離、一個當掉全部都掉：那是 single process 本來的性質，文件要寫明。

3. **先切換，工具和缺口之後補**（使用者決定；和路線圖的順序不同）：路線圖（[RFC 0135](../0135-oopif-roadmap/README.md) 的「已決定的事項」第 4 條，2026-11-29）寫的是「跑通全量 WPT、情境、wdspec 後切換預設」，理由是 `main` 不要有退步的期間。現在的情況不同：WPT 是看覆蓋率的（第 1 條），沒有要顧的既有使用者，而切換會多出什麼已經量出來了（WPT 18 項變差、wdspec 7 項、DevTools 看不到跨網站 iframe 的內容、那個 frame 裡的 `<select>` 下拉選單），是一份看得完的清單。先切換的好處：剩下的每一段只在一種做法下開發和測試，不用替 `wdspec` 和情境加馬上要拿掉的開關，兩條路徑並存的時間最短，沒有測試守著的缺口早一點在日常使用裡露出來。代價：第 1 段 merge 之後到工具補上之前，`main` 上 WebDriver 和 DevTools 對跨網站的 iframe 是退步的（寫進 `docs/limitations.md`）；舊的做法清掉之後沒有東西可以再對照，所以對照用的數字以盤點時的為準（`details.md`）；切換後才發現的大問題只能往前修。不選路線圖原本的順序。路線圖是完成的 RFC，不回頭改，以這一條為準。

4. **別的 renderer 的 iframe 裡 `<select>` 的下拉選單在切換的同一段修**（A，2026-12-02，第 1 段開始前）：讀程式的結果是現在打不開（`shell` 的 `BrowserView` 只處理主 renderer 的 `ShowPopupMenu`，`WebContents::popup_menu_closed` 只回主 renderer）。切換之後每個嵌在別的網站的 iframe 裡的表單都會遇到，而沒有測試守著。選：任何 renderer 的 local root 來的請求都收，位置從那個 frame 的 viewport 換算到最上層，選完之後回給送的那個 local root（Chromium 是每個 frame 的 widget 自己開 popup，位置經過 `RenderWidgetHostViewChildFrame` 換算，同一個形狀）。不選先切換、記成限制、第 3 段再修：WebDriver 和 DevTools 的退步是工具的，這個是網頁本身的功能壞掉。第 1 段另外兩件照慣例做：切換造成的已知差異（盤點的 WPT 42 項、wdspec 7 項）記進 `.ini`，之後各段把補好的改回通過；`--site-per-process` 直接拿掉（之後傳它是不認得的選項），repo 裡用到的腳本一起改。

5. **WebDriver 的 frame 編號是 Browser 認得的那個代號，由 Browser 照 frame 把指令送到對的 renderer**（A，2026-12-02，第 2 段開始前）：編號是 `FrameTreeNode` 上的 `DevToolsFrameToken`（跟著 frame，不跟著 process：切進去之後 frame 導覽到別的網站還是同一個，規範要的；Chromium 的 frame id 也是它；第 4 段 DevTools 的 `targetId` 也用它）。Browser 用它在 frame tree 找到 frame 現在的 renderer 和 local root，指令送過去，回覆只認被問的那個 renderer 的。「frame 在哪個 renderer」只有 Browser 的 frame tree 這一份，誰知道就由誰送。不選編號加 renderer 的前綴（frame 的文件一換 process 舊編號就失效）。不選 chromedriver 的做法（每個別的 process 的 frame 一個 DevTools target，driver 對它開 session）：chromedriver 的指令是 driver 拼 CDP 做的，瀏覽器不認得 WebDriver，session 是它唯一的路；machopodriver 的指令是 Browser 和 renderer 原生認得的（`Machopo.*`），走 session 等於 driver 靠 target 的事件維護一份「frame 在哪」的副本，Browser 收到之後還是得用自己那份對回去，副本在 frame 換 process 的瞬間一定落後。Firefox 的 Marionette 是這裡選的形狀。代價：Browser 多一條 WebDriver 的路由，和第 4 段 session 的路由平行；兩條共用同一個查找（代號到 frame tree）。照慣例做的：座標由 Browser 加上那個 frame 在頁面裡的位置（第 1 段替下拉選單寫的換算）；元素參照照舊是發它的 renderer 的，文件換了 process 就是 `stale element reference`；`Element Send Keys` 先 focus 再照 `I2` 的路由；情境測試的指令走同一條路。

6. **情境測試在頁面裡找元素改走 WebDriver 的指令**（B，2026-12-02）：`frame <selector>` 用「找元素」加 Switch To Frame 拿 frame id，`wait-text`、`click`、`scroll-to` 帶著 frame id，由第 5 項的路由送到對的 renderer、位置用同一套往上加。讀元素的位置和文字、捲進可見範圍加成兩個 renderer 原生做的 WebDriver 指令（情境也跑在 wasm 的文件上，那裡不執行 WebDriver 的 script）。`QueryElement` 和 `ScrollIntoViewIfNeeded` 這兩條訊息和「用選擇器一路往下進 frame」的程式拿掉：「在頁面裡找元素、進 frame」只剩一條路。不選照 WebDriver 的路由再做一份給 `QueryElement`（兩條平行的路，這一段只修到一條就是這樣來的）。不選先不做（之後幾段補的缺口要在視窗裡看得到）。情境執行器其餘的指令是視窗層的（對整個視窗的輸入、網址列、游標、視窗的截圖），不動。iframe 被換掉重建時執行器重新用選擇器找一次，保持現有情境的行為。

7. **第 3 段補六個缺口，兩個記成限制**（2026-12-02，照當時列的建議）。補：`IntersectionObserver` 在別的 renderer 的 iframe 裡用上層說的露出範圍；keepalive 的請求在 renderer 收掉之後由 Browser 送完（查到的原因：`keepalive` 只在 DOM 的 `Request` 裡，沒傳給 Browser，請求都跟著 renderer 結束；頂層頁面跨網站導覽換 renderer 時一樣）；user activation 由 Browser 記一份、通知上層的 frame；對別的 renderer 的子 frame 的 window 呼叫 `focus()`；`document.referrer` 在別的 renderer 的 iframe 裡（這一段開始前試出來是 `null`）；把別的 renderer 的 iframe 本身捲進可見範圍（第 2 段留下的）。每一項照 Chromium 的做法。做的時候拿掉一項：`document.referrer` 不是切換造成的，machopo 沒有這個屬性（頂層頁面也是 `undefined`；開始前只在 iframe 裡試就當成缺口，錯了），是沒做的 DOM API，不在這份的範圍，記進 `docs/limitations.md`。不補：遠端 parent 的子 window 的順序（只有 `frames[i]` 的編號在少數情況不同）；`SharedArrayBuffer` 經過跨 renderer 的 port（量大，要 cross-origin isolated 的頁面才遇得到）。

8. **DevTools 照 Chromium 的模型做到 `Runtime`、`Page`、`DOM` 能用**（A，2026-12-02，第 4 段開始前）：每個文件在別的 renderer 的 frame 是一個 `iframe` target，auto-attach 給它一個 child session，指令照 session 送到那個 renderer 的 agent。其他 agent（`CSS`、`Overlay`、`Network`、`Log`）跟著 session 接上，各看一次，不對的記成限制。不選每個 agent 都做對（highlight 跨 renderer 的座標、網路請求歸到對的 frame：量大，多半是各 agent 的細節，之後分開做）。不選另開一份（第 1 段忽略的兩個 DevTools 測試要靠它恢復，照 CDP 寫的工具也要它才能用）。

路線圖已經定、這份照做的（[RFC 0135](../0135-oopif-roadmap/README.md) 的「已決定的事項」）：切換之後清掉舊的分支（第 4 條的後半）；`G3` 不擋 `T1`（第 6 條）。

## 待決定

沒有了。各段開始前決定的事都在「已決定的事項」（第 4 到 8 條）。

## 之後的可能

- `G3`：resize 時畫面的同步。
- process 的上限和重用；記憶體的量測。
- DevTools：`waitForDebuggerOnStart`（frame 一開始的事件）、`Target.targetInfoChanged`、分頁的方法（導覽、截圖、輸入）在 `iframe` 的 session 上、其餘 agent 在多 process 下逐項驗證。
- user activation：同 origin、隔著別的網站的子孫 frame；Browser 自己記一份狀態（現在只轉送）。
- keepalive：Fetch 的 64 KiB 上限、逾時、`redirect` 不是 `follow` 的請求。
- `document.referrer`（沒有這個屬性）。
- 遠端 parent 的子 window 的順序；`SharedArrayBuffer` 經過跨 process 的 port。
- origin 層級的隔離（`Origin-Agent-Cluster`）。
- 做的時候遇到、和這份無關的不穩定測試（`progress.md` 的「不穩定的測試」）。
- RFC 0147 留下的：region 額度的回收、window 的 `postMessage` 用通道、port router 的 fuzz。

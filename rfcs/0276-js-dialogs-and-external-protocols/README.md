# RFC 0276：`alert`、`confirm`、`prompt` 和交給系統開的網址

- 開始日期：2026-12-27
- 狀態：🚧 已排程：2026-12-27
- 細節：`details.md`；進度：`progress.md`

## 摘要

補兩個小缺口：網頁的 `alert()`、`confirm()`、`prompt()` 顯示對話框、等使用者回答；`mailto:`、`slack:`、`msteams:` 這類網址問過使用者之後交給作業系統，開對應的程式。兩件事共用同一種對話框，規則照 Chromium。

## 動機

現況（2026-12-27，`main` 的 `421a2cdb`）：

- **`window` 上沒有 `alert`、`confirm`、`prompt`**，呼叫就丟例外，後面的 script 不跑。頁面在「確定要刪除嗎？」這一步停住，看起來像按鈕壞了。
- **點 `mailto:` 或 `slack:` 的連結沒有反應**，只在 machopo 自己的 log 寫一行。
- **桌面程式用瀏覽器登入時走不完**。這種登入的最後一步是登入的網站把瀏覽器轉址到程式自己的 scheme（例如 `slack://…`，RFC 8252 的 private-use URI scheme），machopo 的 network service 把它當成不安全的轉址，顯示 `ERR_UNSAFE_REDIRECT` 的錯誤頁。
- **自動化看不到對話框**：machopodriver 沒有 user prompt 的四個指令，`unhandledPromptBehavior` 收了但沒有作用。

使用率（chromestatus，2026-12-25，載入的頁面的百分比）：`alert` 0.24%、`confirm` 0.21%、`prompt` 0.006%。數字不高，但用到的地方多半是刪除、送出這種非按不可的步驟。

目標：

1. 三個對話框在 macOS、Linux、Windows 都能用，頁面照規格停下來等，拿到使用者的回答。
2. 網頁不能用對話框困住使用者：一直開著對話框的頁面，分頁照樣切得走、關得掉。
3. 看得出對話框是哪個網站開的，內嵌的別的網站不能假冒它。
4. 連結、`location`、開新視窗和轉址到外部的 scheme 時，問過使用者才開程式；危險的 scheme 一律不開。
5. CDP 和 WebDriver 看得到、關得掉對話框；自動化和測試**絕不會**真的開啟別的程式。

**不在範圍內**：

- **`beforeunload`（「要離開網站嗎？」）**：要讓導覽、重新整理和關分頁都停下來等頁面，是導覽的改動，不是對話框的。這份的對話框會留得下它。它其實更常用（2026-12-25 有 0.19% 的頁面載入顯示過這個對話框），值得接著做。
- **`print()`**：要有列印。
- **`registerProtocolHandler`**（網站登記自己處理 `mailto:`）和 **machopo 登記成某個 scheme 的程式**（例如預設瀏覽器）。
- **在網址列輸入外部的網址**：網址列現在把不認得的 scheme 當成主機名稱，要改的是網址列的判斷。
- **列出所有「一律允許」的設定頁**：machopo 還沒有設定頁。和目前這一頁有關的，在網址列就能收回（決定 4）。
- **登入的其他缺口**：passkey、FedCM、HTTP 認證、企業登入、密碼管理。

要解決的 `docs/limitations.md` 裡的限制：

- 「iframe」的「iframe 與文件的 `sandbox`」那一條裡，`alert` 這類 modal 還沒有。
- 「連結導航和 hit testing」的「沒有 image map」那一條裡，`mailto:` 之類交給系統的 scheme 不開、只記 log。
- 「WebDriver 和自動化」裡三處沒有 user prompt：指令的那一條、wdspec 失敗原因的那一條、一次一個 session 的那一條。

## 設計概要

**對話框**：`confirm('刪除這個檔案？')` 在分頁上顯示一張卡片：

```text
┌──────────────────────────────────────┐
│ files.example says                   │
│ 刪除這個檔案？                        │
│                      [Cancel]  [ OK ]│
└──────────────────────────────────────┘
```

- 標題是網站，由 Browser 照它記的 origin 寫，頁面改不了；再長也換行全部顯示，截短了可能看成別的網站。`prompt` 多一個文字框。
- `Enter` 是 OK，`Esc` 是 Cancel，`Tab` 在卡片裡的文字框和按鈕之間走。焦點在 Cancel 上時按 `Enter`，照 Chromium 分平台：macOS 上仍然是 OK，Windows 和 Linux 上是 Cancel。
- 只擋這個分頁：網址列、其他分頁、關分頁都照常。關掉分頁或導覽到別處，對話框跟著消失，頁面拿到「取消」。

**外部的網址**：點 `slack://channel?id=1`：

```text
┌──────────────────────────────────────────────────┐
│ Open Slack?                                      │
│ https://team.example wants to open this          │
│ application.                                     │
│ [ ] Always allow team.example to open links of   │
│     this type in the associated app              │
│                         [ Cancel ]  [Open Slack] │
└──────────────────────────────────────────────────┘
```

- 預設的按鈕是 Cancel；卡片剛出現的一小段時間不收點擊，免得使用者正要點網頁時誤按。
- `mailto:` 不問，直接開郵件程式（和 Chromium 一樣）。
- 勾選框只有可信的網站（`https` 等）才有。勾了之後，網址列會有一個圖示，點開可以收回；細節見「記住和收回」。
- 系統裡沒有程式認得這個 scheme 時不問，在頁面的 console 說明。

UI 的字先用英文，和現有的氣泡一樣。

## 詳細設計

### 對話框的路

1. **renderer**（`dom_api`、`renderer`）：`Window` 加三個方法。文件沒有 frame、被 sandbox 擋下（沒有 `allow-modals`）、或正在分派 `pagehide`／`unload` 時不問，直接回「取消」的值（`confirm` 是 `false`，`prompt` 是 `null`）；sandbox 的情況照 Chromium 的原文寫 console。
2. **等**：main thread 用現有的 `sync_call_of` 送一則 `RunModalDialog`，等 `ModalDialogClosed`，和 `window.open` 同一條路。Chromium 也是一則 `[Sync]` 的訊息。等的期間其他 task 照順序留著；同一個 renderer 的其他分頁也停住，Chromium 也是。
3. **Browser**（`WebContents`）：記著目前的對話框（一個分頁最多一個，新的先把舊的當成取消），決定要不要顯示。embedder 先打開 `set_javascript_dialogs_enabled`，之後收到同一個事件 `JavaScriptDialogChanged` 就來看現在有沒有對話框、照著顯示或收掉；使用者的回答帶著對話框的編號，晚到的、已經換掉的不算。沒有打開的 embedder（還沒接上卡片的、只跑測試的）立刻當成取消，頁面不會停在沒有人看得到的對話框上。
4. **shell**：畫卡片、收鍵盤和滑鼠，切分頁時收起來。

要一起處理的：

- **hang monitor**：對話框開著時頁面本來就不會回答，不能標成「沒有回應」。
- **commit**：script 停在對話框裡時，這個分頁裡在它之前就開始的導覽等它關了才 commit。最上層的導覽是使用者發起的（網址列、上一頁，或帶著使用者的手勢）就不等：先關掉對話框再 commit，因為停在對話框裡的 renderer 收不到 commit。發起導覽的 task 還沒結束時照舊等它，所以 `location = '/next'; alert('存好了')` 的訊息看得完。`alert` 在背景等著顯示時 script 沒有停住，不用等。
- **輸入**：對話框開著時不把滑鼠、滾輪和鍵盤交給這一頁；出現時讓指標離開頁面、放掉拖曳，收掉 `<select>` 的選單和讀剪貼簿的「Paste」，開著時「Paste」也不再出現。
- **全螢幕**：先退出網頁的全螢幕，網址列才看得到；開著時也不准再進去。
- **長度**：訊息和預設值在 renderer 截到上限才送；Browser 收到超過的當成 bad message。

### 元件放在哪裡

照現有的界線（決定 1）：`ui` 是不知道瀏覽器的框架和通用元件，`shell` 是用它做出來的瀏覽器 UI。

- **`ui` 新增**：文字框（`prompt` 用；編輯狀態是現有的 `SingleLineEditor`）、按鈕、勾選框，和用 `Tab` 走訪焦點。文字框和網址列共用同一份編輯的程式（`TextInput`：鍵盤、滑鼠、剪貼簿、輸入法、捲動、畫）。
- **`ui` 收進來**：兩個氣泡各寫了一份的標題、關閉鈕和分隔線，併成一份，兩個氣泡改用它。看起來和按起來都不變。
- **`shell` 新增**：對話框的卡片：哪個網站說的、按鈕的文字、什麼時候顯示和關掉。

`ui` 不知道瀏覽器的主題和訊息，所以：

- **按下時送什麼**由 `shell` 從 Props 傳進去。
- **顏色**由元件在畫的時候問主題：`ui` 的 `ControlTheme` 列出元件要哪幾種顏色，`shell` 的 `BrowserTheme` 回答（Chromium 的元件也是拿 `ColorId` 問 `ColorProvider`）。草稿原本要連顏色也放在 Props，不行：切換深淺色時只換主題、重畫，不重新描述 UI，放在 Props 的顏色會留在舊的主題。

### 什麼時候不顯示

照 Chromium（決定 2）：

| 情況 | `alert` | `confirm`、`prompt` |
| --- | --- | --- |
| 分頁不在前景 | 頁面立刻繼續；對話框等切回來才顯示 | 當成取消，寫 console |
| 顯示時切到別的分頁 | 頁面繼續，對話框留著 | 關掉，當成取消 |
| 最上層開始導覽、分頁關掉 | 關掉 | 關掉，當成取消 |

有 DevTools 在除錯這個分頁時，前兩列不套用。

和最上層不同 origin 的 iframe 照樣顯示，標題寫明是內嵌的哪個網站。它在別的 renderer 時，外層的頁面不會停：外層移除它、換掉它，或它的 renderer 當掉時，對話框跟著關掉；外層要它換頁時，等對話框關了才換。

「不在前景」只看是不是目前的分頁：machopo 只有一個視窗，縮到最小或切到別的程式都不算。Chromium 縮到最小時也算切走。

### 外部網址的路

`WebContents::page_may_navigate_to` 是頁面能不能導覽到某個 scheme 的唯一一處，現在對不認得的 scheme 回「不行」。改成三種回答：自己載入、交給系統、不行。「交給系統」的走新的 `ExternalProtocolHandler`（和 Chromium 同名），照順序檢查：

1. **一律不開的**：Chromium 的擋單（`file`、`javascript`、`vbscript`、`shell`、`ms-help`… 共 17 個）、只有一個字母的 scheme（Windows 的 `C:`）、`local+` 開頭的。
2. **sandbox**：被 sandbox 的 iframe 要有 `allow-popups`、`allow-top-navigation`、`allow-top-navigation-to-custom-protocols` 其中之一，或 `allow-top-navigation-by-user-activation` 加上使用者的啟動。
3. **防洪**：開過一次之後，要有下一個使用者的手勢才會再開或再問，否則寫 console。
4. **有沒有程式**：問系統哪個程式認得它；沒有就寫 console、不問。
5. **問**：`mailto:` 和記過「一律允許」的 (origin, scheme) 直接開，其他的顯示卡片。

**記住和收回**（決定 4）：

- 記的是 (發起的網站的 origin, scheme)，放在 profile 的 `ContentSettings`。勾了勾選框、按下開啟才記；按取消不記，勾選框有沒有勾都一樣。
- 只有 potentially trustworthy 的 origin 能記。`http` 的網站別人可以在半路上改內容，記住了等於讓任何人開那個程式。
- 記住只省掉問的那一步，擋單、sandbox、防洪照樣檢查。
- 網址列的圖示在兩種情況出現：目前這一頁或它的 iframe 的網站記過；或這一頁剛才有網址沒問就直接開了。只看第一種會漏掉轉址：記住的是登入的網站，頁面卻還留在原來的網站。
- 點圖示開一個氣泡，列出網站和 scheme，每一項都可以收回。收回之後，下一次照樣問。

不管結果是什麼，導覽都不會開始，頁面留在原地（和 Chromium 差在哪裡見 `details.md` 的「實作時的選擇」）。console 只寫 scheme，不寫整個網址：登入的轉址裡會有授權碼。

**開新視窗**（決定 5）：

- **網頁拿不到新視窗的**（`target=_blank` 的連結、`noopener`、`noreferrer`）：不開分頁，在原來的頁面上走上面的檢查，發起的是那份文件。
- **網頁拿得到的**（其他的 `window.open`、`rel=opener` 的連結）：照常開分頁，由它自己導覽時檢查，卡片顯示在新分頁上。
- 處理完就關掉那個分頁，不管是開了、取消、沒有程式還是被擋下。三種情況不關：已經載入過別的東西、網頁在上面寫過東西，或它是最後一個分頁。
- 網頁開的新分頁先連到網站、再被轉址到外部網址時（`target=_blank` 的登入連結），它也還是空白的，照同一條規則關掉。使用者自己開的分頁不關。
- 彈出視窗的封鎖在這之前：沒有使用者的手勢就先擋下，記在氣泡裡，使用者按了才走上面的檢查。

**轉址**（決定 6）：network service 現在把轉到 `http`、`https` 以外的都當成 `ERR_UNSAFE_REDIRECT`。改成：**導覽**的轉址遇到不認得的 scheme 時停下來，把網址交給 Browser 走上面的檢查；`file:`、`data:` 這些照舊是錯誤，圖片、`fetch` 等子資源也照舊。詢問時顯示的網站是轉址的那一個，不是一開始點連結的。

**開程式**由一個可以換掉的介面做（`ExternalProtocolDelegate`）。自動化、情境和單元測試一律用只記下網址的那一個；真的會開程式的只在使用者直接開的視窗裡接上。

### 測試

- **單元測試**：擋單和順序；防洪；(origin, scheme) 的記住和重開；對話框的每一種關法；訊息超過上限；轉址只有導覽放行。每一條都跑 mutation test。
- **情境**：三個對話框的滑鼠和鍵盤、切分頁、關分頁、導覽；外部網址的詢問、取消、記住、收回、開新視窗、轉址。headless 和真的視窗都跑。
- **合併氣泡**：現有的 `popup-blocker` 和 `storage-access` 情境不改就要通過，合併前後的截圖一樣；搬進 `ui` 的元件在 `ui` 有自己的單元測試。
- **WPT**：`iframe_sandbox_block_modals-1` 到 `-4`；用到對話框的目錄改之前和之後各跑一次，因為以前丟例外的測試現在可能停在對話框上。
- **wdspec**：加上 `accept_alert`、`dismiss_alert`、`get_alert_text`、`send_alert_text` 四個目錄，和其他指令已經在跑的 `user_prompts.py`。
- **手動**：真的開郵件程式和一個有自己 scheme 的程式，三個平台各一次；macOS 用輸入法在 `prompt` 打中文。

### 分階段

每一階段開始前只決定那一階段的事（「待決定」的編號）。

1. **對話框**：先合併兩個氣泡的重複元件（只搬動，不改行為），再做 `ui` 的文字框、按鈕、勾選框和焦點，然後是三個方法、同步的訊息、Browser 的規則、卡片、hang monitor。決定 1、2（都已確認）。
2. **自動化**，分兩步，決定 3（已確認）：
   - 2a：CDP 的事件和命令，和 machopodriver 的 `unhandledPromptBehavior`。要同一步做完，理由見決定 3 的代價。
   - 2b：machopodriver 的四個指令，和情境的指令。
3. **外部網址**，先接 macOS；Linux 和 Windows 在第 4 階段之前當成沒有程式認得，只寫 console。分三步，決定 4、5、6、7（都已確認）：
   - 3a：檢查、詢問的卡片、macOS 開程式。
   - 3b：記住和收回。
   - 3c：開新視窗和轉址。
4. **Windows 和 Linux**：開程式和查程式的名稱，在實機上跑。分兩步：
   - 4a：Windows，決定 7、8（都已確認）。
   - 4b：Linux，決定 7、9（都已確認）。

第 2 階段放在外部網址之前，是因為它的卡片也要靠自動化來測。

## 缺點

- **頁面又能擋住自己的 main thread 了**：對話框開著時，同一個 renderer 的其他分頁也停住。這是規格的行為，Chromium 也一樣。
- **對話框是自己畫的**，所以沒有系統對話框的螢幕報讀支援；machopo 的 UI 目前整個都沒有。
- **會動到已經做好的兩個氣泡**，和對話框本身無關。所以放在最前面單獨做，出問題時分得出是哪一步。
- **多一個讓網頁碰到 machopo 以外的程式的入口**。收到網址的程式可能有漏洞，擋單、詢問和防洪都是為了這個，之後要跟著 Chromium 的擋單更新。
- **跑 WPT 可能變慢**：呼叫對話框的測試以前立刻失敗，現在可能等到逾時。

## 理由和其他做法

- **不做會怎樣**：用到 `confirm` 的頁面在那一步壞掉；用瀏覽器登入的桌面程式不能用 machopo 登入。
- **等的方式**：也可以在 renderer 跑巢狀的事件迴圈，像 DevTools 的中斷點那樣。沒有必要：對話框開著時本來就不該跑頁面的 task，同步的訊息已經有了，也已經處理好分頁關掉時放棄等待。
- **不讓頁面停下來**（立刻回「取消」）：最省事，但 `confirm` 永遠是 `false`，等於不能用。
- 對話框畫在哪裡的比較在 `details.md`；怎麼交給系統的在決定 7 和 `details.md`。

## 先例

Chromium 的規則照做，console 的文字也照抄（連同它附的 chromestatus 連結），搜尋得到同樣的說明。逐項的對照在 `details.md`。

外部網址有兩項和 Chromium 不同：「一律允許」可以在網址列收回（決定 4）；用新視窗開時，網頁拿不到新視窗就不開分頁，開了的按取消也關掉（決定 5）。

## 已決定的事項

2026-12-27 確認：

1. **對話框由 machopo 自己畫在分頁上；通用的元件放 `ui`，卡片放 `shell`，並合併兩個氣泡重複的元件。**
   - 為什麼：和 Chromium 一樣只擋一個分頁；三個平台同一份程式；情境和 WebDriver 按得到。文字框、按鈕、勾選框和瀏覽器無關，之後的設定頁也用得到。
   - 不選系統的對話框：三個平台各寫一份、要 `unsafe`，會擋住整個視窗，自動化按不到。
   - 不選網址列的氣泡：看起來像可以不理的提示，而且點外面就收掉，對話框不能這樣。
   - 不把元件全放在 `shell`：兩個氣泡就是這樣各寫了一份標題、關閉鈕和分隔線，再加對話框會有第三份。
2. **背景分頁的對話框擋，跨 origin 的 iframe 的照樣顯示，照 Chromium。** 每種情況見「什麼時候不顯示」。原本決定兩種都擋；做 2a 時和 Chrome 比對，發現它不擋 iframe 的，同一天改成顯示。
   - 為什麼擋背景分頁：幾個分頁可能共用一個 renderer，背景分頁停下來等回答時，正在看的分頁也會跟著停，而且看不出原因。
   - 為什麼不擋 iframe：現在沒有主要的瀏覽器擋。Chrome 和 Safari 在 2021 年都試過，Salesforce 等網站壞掉才收回，HTML 規格也把這一條刪了（`details.md`）。擋下的 `confirm` 等於按了取消，使用者看不出原因。
   - 代價：切走之後頁面才問的 `confirm` 當成取消，只在 console 說明。內嵌的廣告跳得出對話框；標題寫明是內嵌的哪個網站，外面的網站可以用 `sandbox` 不准。
   - 不選背景分頁等切回來才顯示：不會漏掉背景的 `confirm`，但頁面要一直停著，拖住同一個 renderer 的其他分頁。
   - 不選使用者操作過 iframe 才顯示：擋得掉自己跳出來的廣告，但沒有瀏覽器這樣做，一載入就問的頁面還是會壞。
3. **自動化時，有開 `Page` 的 CDP 連線才等它回答，沒有就立刻當成取消。** 照 Chromium 的 headless shell，卡片不畫；細節見 `details.md` 的「自動化」。
   - 為什麼：開了 `Page` 表示有工具在聽。Playwright、Puppeteer 這類工具不用改就能用；沒在聽的工具不會停在對話框；CDP 的名字相同，行為就要相同。
   - 代價：machopodriver 對每個分頁都開 `Page`，所以 `unhandledPromptBehavior` 要和 CDP 的事件、命令同一步做完，否則 WPT 裡開對話框的頁面會停住。開了 `Page` 卻不回答的工具也會停住，Chrome 一樣。
   - 不選自動化也一律顯示卡片（Chrome 的一般視窗）：自動化沒有人在看視窗，沒有處理對話框的工具會一直停著。
   - 不選維持一律取消、要用的工具用 `Machopo` 的命令打開：現成的工具不認得這個命令，等於不能用。
4. **外部網址照 Chromium 問和記住，另外在網址列加收回的地方。** `mailto:` 不問；其他的每次問，可以勾「一律允許」。規則見「外部網址的路」，和其他瀏覽器的比較見 `details.md`。
   - 為什麼記住：Slack、Teams 這類登入每天都會用到，每次多按一下，使用者會變成看都不看就按。
   - 為什麼要能收回：這個詢問是網站和本機的程式之間唯一的一道關卡。Chromium 77 因此拿掉過勾選框，後來才改成照網站記、加回來。machopo 沒有設定頁，不另外做的話，勾錯了在畫面上改不回來。
   - 代價：`ContentSettings` 多一張表；網址列多一個圖示和氣泡，元件沿用現有的兩個氣泡的。
   - 不選每次都問（Safari 的做法）：最安全、最簡單，但常用的登入每次都要多按。
   - 不選完全照 Chromium：少做一個氣泡，但要等到有設定頁才收得回。
5. **用新視窗開外部網址時，網頁拿不到新視窗就不開分頁，拿得到才開，問完關掉。** 規則見「開新視窗」，和 Chromium、Firefox 的比較見 `details.md` 的「開新視窗」。
   - 為什麼：不開分頁的那些情況，`window.open` 本來就回 `null`（或是連結，沒有回傳值），網頁分不出來；使用者不會看到分頁閃一下，也看得到是哪一頁在問。
   - 代價：兩條路都要做和測。按取消也關掉空白分頁，和 Chromium 不同。
   - 不選一律先開（Chromium 的做法）：點一般的連結也會閃一下分頁，按取消之後留下一個空白分頁要自己關。
   - 不選一律不開：`window.open` 回 `null`，網頁通常當成彈出視窗被擋，會叫使用者去改設定。
6. **導覽轉址到外部的 scheme 要支援，照 Chromium。** 和點連結走一樣的檢查、一樣會問；發起的是轉址的那個網站，「一律允許」也記在它上面。規則見「轉址」，和 Chromium、Firefox 的比較見 `details.md` 的「轉址」。
   - 為什麼：桌面程式用瀏覽器登入，最後一步就是這種轉址。
   - 代價：網頁可以一載入就轉址，自己跳出詢問。預設的按鈕是取消，而且問過一次之後要等使用者再操作才會再問。
   - 不選要有使用者的手勢才支援：擋得掉上面那一種，但登入的網站用 script 走最後一步時會壞掉（這是判斷，沒有量過有多少網站這樣做）。
   - 不選不支援：登入停在錯誤頁。
7. **交給系統時，macOS 用 `NSWorkspace`，Linux 跑 `xdg-open`，Windows 自己呼叫 `ShellExecuteW`，都和 Chromium 一樣。** 比較見 `details.md` 的「交給系統的比較」。Windows 原本決定用 `opener` 這個 crate、不加 `unsafe`；2026-12-28 在實機上試過，改成自己呼叫。
   - 為什麼：macOS 用同一套 API 就查得到程式的名稱。Windows 上 `opener` 開的程式會佔住 machopo 所在的資料夾，那個程式開著時就不能刪掉或換成新版；查名稱（決定 8）也已經要 `unsafe`。
   - 代價：三個平台各寫一小段；`viz_platform` 多一處 `unsafe`。
   - 不選三個平台都用 `opener`：它在 macOS 是跑 `open` 指令，查名稱還是要另外寫。

2026-12-28 確認：

8. **Windows 上用 `AssocQueryString` 查程式的名稱，和 Chromium 一樣；查不到就當成沒有程式。** 查之前先確認登錄檔裡那個 scheme 有 `URL Protocol`。實測的結果見 `details.md` 的「Windows 上查名稱」。
   - 為什麼：能開網址的程式幾乎都查得到，名稱是使用者認得的。
   - 為什麼查不到就不問：原本的看法是照樣問、標題改寫 scheme。實測時有登記開啟方式卻查不到名稱的，程式多半已經不在了，問了也打不開。Chromium 這時改從登錄檔讀執行檔的檔名，照樣問。
   - 代價：`viz_platform` 多一處 `unsafe`。
   - 不選只看有沒有登記：不用 `unsafe`，但卡片說不出會開什麼。
   - 不選 WinRT 的 `Launcher::FindUriSchemeHandlersAsync`：不用 `unsafe`，但只查得到打包的應用程式，Discord、Steam、VS Code 都沒有。

2026-12-31 確認：

9. **Linux 上跑 `xdg-mime query default` 問是哪個程式，再從它的 `.desktop` 檔讀名稱。** Chromium 也是，只是它先問 `xdg-settings`，不行才問 `xdg-mime`。實測的結果見 `details.md` 的「Linux 上查名稱」。
   - 為什麼：開程式用的是 `xdg-open`（決定 7），兩個在同一個套件裡，問到的和開起來的最不容易對不上；沒有裝時兩個一起沒有，就當成沒有程式。
   - 代價：每次約 45 ms，在自己的 thread 上，慢的只有點下去到卡片出現那一段。
   - 名稱用使用者的語言（macOS 和 Firefox 也是；Chromium 只用沒有翻譯的那一個）。`.desktop` 檔沒有寫名稱時照樣問，標題改寫 scheme。
   - 不選自己照規範讀設定檔：最快，也不用跑別的程式，但規則要自己寫和維護，寫錯就會問甲開乙。查過的瀏覽器都不這樣做。
   - 不選 GIO（Firefox）：多一個系統函式庫的依賴，編譯時也要有它的開發套件。

## 待決定

沒有了。

## 之後的可能

- `beforeunload` 的離開確認，用同一種卡片。
- 網址列接受外部的 scheme。
- machopo 登記成預設瀏覽器，讓別的程式把登入的網址交給它。
- 設定頁管理「一律允許」的清單。

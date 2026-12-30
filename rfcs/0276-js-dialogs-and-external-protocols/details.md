# RFC 0276 的細節：`alert`、`confirm`、`prompt` 和交給系統開的網址

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

Chromium 的行為是 2026-12-27 讀 `main` 分支的原始碼整理的，沒有另外在 Chrome 裡操作確認。

## 現況盤點

`main` 的 `421a2cdb`：

| 部分 | 現在 | 在哪裡 |
| --- | --- | --- |
| `Window` 的介面 | 沒有 `alert`、`confirm`、`prompt`、`print`（實測 `'alert' in window` 是 `false`） | `crates/dom_api/src/interfaces.rs` |
| 同步等 Browser | `sync_call_of`；要關閉或 local root 被拿掉時立刻放棄 | `crates/renderer/src/task_queue.rs` |
| 可以照抄的例子 | `create_new_window`：等 UI thread 回答，失敗當成被擋 | `crates/renderer/src/render_thread/documents.rs` |
| sandbox 的旗標 | `MODALS`、`TOP_NAVIGATION_TO_CUSTOM_PROTOCOLS` 已經解析、記在文件上，沒有人讀 | `crates/site/src/sandbox.rs` |
| scheme 的檢查 | `page_may_navigate_to`，四個呼叫的地方：頁面發起的導覽、開新分頁、`window.open`、記下被擋的彈出視窗 | `crates/browser/src/web_contents.rs` |
| 轉址的檢查 | 只准 `http`、`https`，其他是 `UnsafeRedirect` | `crates/net/src/url_loader.rs` |
| Browser 寫頁面的 console | `RendererMsg::AddMessageToConsole` 已經有 | `crates/protocol/src/renderer.rs` |
| 記住網站的設定 | `ContentSettings` 的 SQLite，已經有兩版 migration | `crates/browser/src/content_settings.rs` |
| 沒有回應的判斷 | 輸入 15 秒、commit 30 秒沒有回答；停在 DevTools 的中斷點時不算 | `crates/browser/src/hang_monitor.rs` |
| 浮在網頁上的 UI | 兩個氣泡（彈出視窗、Storage Access），有陰影、`Esc`、切分頁收合；重複的元件見「兩個氣泡重複的元件」 | `crates/shell/src/popup_bubble.rs`、`storage_access_bubble.rs` |
| 文字編輯 | `SingleLineEditor` 有游標、選取和 IME；畫它、把鍵盤接上的部分寫在網址列裡 | `crates/ui/src/text_editor.rs`、`crates/shell/src/omnibox.rs` |
| 焦點 | 樹有焦點，但沒有用 `Tab` 走訪；工具列的按鈕拿不到焦點 | `crates/ui/README.md` 的「還沒有的」 |
| WebDriver | `webdriver` crate 已經有四個指令和 `no such alert`、`unexpected alert open`；machopodriver 沒有接 | `crates/driver/src/session.rs` |

## Chromium 的對話框

| 項目 | 做法 | 原始碼 |
| --- | --- | --- |
| renderer 的檢查 | 沒有 frame 就回；sandbox 沒有 `allow-modals` 時寫 console 再回 | `local_dom_window.cc` |
| 文件要離開時 | `beforeunload`、`pagehide`、`unload` 分派中不開 | `chrome_client.cc` |
| 等 | 三則 `[Sync]` 的 mojo 訊息；`ScopedPagePauser` 停住頁面 | `frame.mojom`、`chrome_client.cc` |
| Browser | 對話框開著時延後 commit；先強制畫出新頁面的第一個畫面；退出全螢幕；換行正規化 | `web_contents_impl.cc` |
| 不同 origin 的 iframe | 照樣顯示。有擋的程式（和最上層不同、而且不是 opaque 的就擋，寫 console），但預設關著 | `web_contents_impl.cc`；`content_features.cc` 的 `kSuppressDifferentOriginSubframeJSDialogs` |
| 分頁 | 一個分頁一個；新的先關掉舊的；背景分頁和切換分頁的規則見 README 的表 | `tab_modal_dialog_manager.cc` |
| 文字的上限 | 顯示 24 行、每行 80 個字；`prompt` 的預設值 2,000 個字 | `tab_modal_dialog_manager.cc` |
| 標題 | 「`<網站>` says」；iframe 是「An embedded page at `<網站>` says」；沒有像樣的網址時是「This page says」 | `javascript_dialogs_strings.grdp` |
| 不要再顯示 | 分頁層級的對話框沒有這個勾選框：使用者可以直接關分頁 | `tab_modal_dialog_manager.cc` |
| DevTools | `Page.javascriptDialogOpening`、`Page.handleJavaScriptDialog`；沒有對話框時後者回「No dialog is showing」 | `devtools_javascript_dialog_manager.cc`；細節見「自動化」 |

**不同 origin 的 iframe 為什麼不擋**（2026-12-27 查證）：Chromium 的 `kSuppressDifferentOriginSubframeJSDialogs` 在 152 版和 main 都是 `FEATURE_DISABLED_BY_DEFAULT`，chromestatus 寫「No longer pursuing」。拿 Chrome 152 試，跨網站的 iframe 的 `confirm()` 會送 `Page.javascriptDialogOpening` 並等回答，用 `--enable-features` 打開之後才擋。

別的瀏覽器也不擋（2026-12-27 看 main 的原始碼，沒有實際跑）：WebKit 在 2021-02 加了、2021-09 因為 Salesforce 壞掉拿掉（`008eb05401`），Firefox 的 `nsGlobalWindowOuter::AreDialogsEnabled` 沒有看 origin。HTML 規格在 2021-02 寫進這一條，2026-08-18 刪掉，理由是相容性的問題讓它從來沒有真的推出（`40814ebfef`）。

沒有 `allow-same-origin`、有 `allow-modals` 的 sandbox iframe 也能開。標題這時不能寫 origin，用「An embedded page on this page says」。

### 要另外小心的情況

- **`while (true) alert()`**：關掉分頁後 `sync_call_of` 會立刻放棄，迴圈就變成不停地空轉，讀不到「結束」的訊息。關分頁時 Browser 本來就會打斷或結束不回答的 renderer，這種頁面也一樣（`a_page_that_never_stops_asking_ends_with_its_tab`）。
- **先導覽再 `alert`**：`location = '/next'; alert('存好了')` 很常見。machopo 的導覽本來就等發起它的 task 結束才 commit，所以同一個 task 裡的不用另外處理；更早開始的導覽才要延後。使用者發起、比對話框早開始的導覽，Chromium 直接 commit，新頁面在同一個 process 時要等對話框關了才收得到（它的 `JavaScriptDialogCommitDeferringCondition` 的註解有寫）；machopo 先關掉對話框，使用者要去的頁面當場就來。
- **對話框開著時 renderer 當掉**：對話框收掉，顯示 sad tab。
- **畫面**：第一個畫面還沒出來就 `alert` 的頁面，卡片後面可能還是上一頁的內容。標題寫的是新的網站，兩個對不上會誤導人，所以這時把後面清空：Browser 忘掉為了過渡留著的舊畫面（`forget_fallback`）。只有最上層的 local root 開的對話框要這樣做。
- **仿冒**：網頁畫得出一張一模一樣的卡片。卡片的上緣往上多 4 CSS px，蓋到網頁畫不到的工具列，看得出是瀏覽器的；側邊欄的版面沒有上面的工具列，蓋到的是網頁四周的間隙（8 px）的一半。
- **文字框的長度**：`prompt` 的預設值不另外截到 2,000 字。它在 renderer 已經截到 10,240 個 UTF-16 單位，文字框會捲動，放得下；Chromium 從中間截掉，使用者直接按 OK 會送回一段改過的文字。使用者打的超過同一個上限時截掉後面的。
- **按著不放的鍵**：`while (confirm())` 或連續兩個 `alert` 時，`Enter` 按著不放會把後面的也一起回答掉。從之前就按著的（`repeat`）不算回答。
- **停住的頁面改了大小**：Viz 等網頁畫出新的大小，最多等 4 個 frame 就先畫瀏覽器的 UI，所以卡片照樣跟著視窗移動。

## 對話框畫在哪裡的比較

| | A. 自己畫在分頁上 | B. 系統的對話框 | C. 網址列的氣泡 |
| --- | --- | --- | --- |
| 擋住什麼 | 一個分頁 | 整個視窗，看平台 | 一個分頁 |
| 平台的程式 | 一份 | 三份，Linux 還要看桌面環境 | 一份 |
| `unsafe` | 沒有 | 有 | 沒有 |
| 情境和 WebDriver | 按得到 | 按不到，要另外一條假的路 | 按得到 |
| 螢幕報讀 | 沒有 | 有 | 沒有 |
| 要新做的 | 文字框、按鈕的焦點 | 三個平台的呼叫、和 winit 的事件迴圈接起來 | 文字框、按鈕的焦點、不能點外面收掉的模式 |
| 給 `beforeunload` 和外部網址用 | 可以 | 可以 | 勉強 |
| 執行的成本 | 開著時多一個 layer | 沒有 | 開著時多一個 layer |

三種都只在對話框開著時才有成本。Chromium 是 A。

## 兩個氣泡重複的元件

2026-12-27 逐行比對 `crates/shell/src/popup_bubble.rs` 和 `storage_access_bubble.rs`：

| 元件 | 每一份的行數 | 差別 |
| --- | --- | --- |
| `BubbleTitle` | 43 | 沒有 |
| `BubbleCloseButton` | 73 | 只有一行：按下時送出的訊息（`ClosePopupBubble`、`CloseStorageAccessBubble`） |
| `BubbleSeparator` | 25 | 沒有 |

所以合併時只有關閉鈕要多一個 Props：按下時送什麼。合併後的三個元件是 `crates/ui/src/controls.rs` 的 `Title`、`CloseButton`、`Separator`。

這次不合併的：其他同名的小函式（`fixed_row_style`、`paint_faded_label`），和 Storage Access 氣泡自己的按鈕（`PromptActionButton` 等）。後者可以之後換成 `ui` 的按鈕，但外觀要先對過。

## 元件的鍵盤和焦點，和 Chromium 比

2026-12-27 讀 `main` 分支的 `ui/views`：

| 項目 | Chromium | 我們的 `ui` | 原始碼 |
| --- | --- | --- | --- |
| 有焦點的按鈕按 `Enter` | macOS 上是對話框的預設動作，其他平台按那個按鈕 | 一樣 | `platform_style.h` 的 `kReturnClicksFocusedControl` |
| 有焦點的按鈕按空白鍵 | macOS 上按下時算，其他平台放開時算 | 都是按下時算，按住不放只算一次 | `platform_style.h` 的 `kKeyClickActionOnSpace` |
| 有焦點的勾選框按 `Enter` | macOS 以外會打勾 | 都留給對話框，和系統的對話框、網頁的勾選框一樣 | `checkbox.cc` 沒有另外處理，照 `button.cc` |
| 點按鈕 | 預設不拿走焦點 | 一樣 | `button.cc` 的 `RequestFocusFromEvent` |
| 文字框失去焦點時還在組字 | 組到一半的字留下來 | 一樣 | `textfield.cc` 的 `OnBlur` |

空白鍵不照平台分：放開時才算，要把放開的鍵也送進 UI，換來的只是按下後還能反悔。

## Chromium 的外部網址

| 項目 | 做法 | 原始碼 |
| --- | --- | --- |
| 擋單 | `afp`、`applescript`、`data`、`disk`、`disks`、`file`、`hcp`、`ie.http`、`javascript`、`mk`、`ms-help`、`nntp`、`res`、`shell`、`vbscript`、`view-source`、`vnd.ms.radio` | `external_protocol_handler.cc` |
| 其他擋的 | 一個字母的 scheme、`local+` 開頭的 | 同上 |
| 不問的 | `mailto` | 同上 |
| 防洪 | 開一次就關掉，下一個使用者的手勢才重開；整個瀏覽器共用一個 | 同上 |
| 記住 | 照 (origin, scheme)，只有 potentially trustworthy 的 origin | 同上 |
| 送出前 | 網址先跳脫一次；預設的程式就是自己時不理；查名稱的期間發起的文件換了就放棄 | 同上 |
| 卡片 | 標題「Open `<程式>`?」，名稱最多 32 個字；預設按鈕 Cancel；剛出現時不收點擊 | `external_protocol_dialog.cc` |
| 不收點擊的時間 | 系統的雙擊間隔 | `input_event_activation_protector.cc` |
| sandbox | 見 README 的「外部網址的路」 | `chrome_content_browser_client.cc` |
| 轉址 | 不認得的 scheme 當成安全的轉址，再走一樣的檢查；詢問時算是轉址的那個網站發起的 | `url_request_job_factory.cc`、`url_utils.cc`、`navigation_url_loader_impl.cc` |
| 導覽的結果 | 有處理是 `ERR_ABORTED`，沒有是 `ERR_UNKNOWN_URL_SCHEME` | `navigation_url_loader_impl.cc` |

console 的三句：`Launched external handler for 'x:'.`、`Failed to launch 'x:' because the scheme does not have a registered handler.`、`Not allowed to launch 'x:' because a user gesture is required.`。

### 實作時的選擇

和 Chromium 不同的：

| 項目 | machopo | Chromium | 為什麼 |
| --- | --- | --- | --- |
| 在哪裡交出去 | 導覽開始之前（`WebContents::begin_initiated_navigation`） | 導覽已經開始，要連線時才發現（`navigation_url_loader_impl.cc`） | 不用造一個一定會失敗的導覽再取消 |
| 那個 frame 正在走的導覽 | 不動 | 被新的導覽取代 | Firefox 也不動。`location = 'slack:…'` 之後頁面多半還要去下一頁 |
| `frame-src` 不准 | 那個 frame 留著原樣 | 顯示錯誤頁 | 同上，沒有導覽可以失敗 |
| 卡片開著時再來一個 | 不准，寫 console | 防洪已經擋下大部分，沒擋下的再開一張 | 換掉使用者正在看的卡片，點擊就可能落在別的問題上 |
| 查程式名稱時再來一個 | 後來的取代前一個 | 兩個都問 | 一個分頁一次一張 |
| 防洪的「手勢」 | Browser 自己轉送的滑鼠按下和按鍵按下 | 一樣，另外算上觸控 | machopo 還沒有觸控 |

- **順序**：CSP 先，再來是擋單和「已經有一張卡片」，然後 sandbox、防洪。前面擋下的不會用掉防洪的那一次。
- **看不到 origin 的文件**（被 sandbox 的 iframe）：用它的文件網址的網站；連網址都推不出來時寫「A website」。
- **什麼時候收掉卡片**：最上層 commit 到不同的網站（registrable domain）、renderer 當掉、分頁關掉。同一個網站的下一頁留著：登入和會議的頁面常常一邊開程式、一邊換到「正在開啟…」的頁面。
- **剛出現時不收點擊**：真的視窗用系統的雙擊間隔；切回視窗時重新算，連續點擊時一直往後延。自動化的視窗是 0，因為程式點的就是它要點的。
- **沒有做**：Chromium 在「預設的程式就是自己」時不理，machopo 沒有登記成任何 scheme 的程式，碰不到。

### 記在哪裡

`ContentSettings` 加一張表，欄位是 origin 和 scheme（多一版 migration），和 Storage Access 的一樣另外在記憶體放一份，檢查時不讀資料庫。

不放進現有的 (origin, setting) 表、把 setting 寫成 `external-protocol:slack`：不用 migration，但網頁給的字串變成設定名稱的一部分，氣泡列出清單時要拆字串。

做 3b 時定的細節：

- **誰能記**：文件自己的 origin，而且可信（Chromium 的 `MayRememberAllowDecisionsForThisOrigin`）。被 sandbox 的 iframe 沒有自己的 origin，卡片寫的是它的網址的網站，但不能記：沙盒裡的內容不該拿到那個網站的允許。
- **圖示什麼時候出現**：目前這一頁每個 frame 的 origin，加上這一頁載入之後開過程式的網站，其中有記過的就出現。後者包含按卡片開的，不只「沒問就開」的：剛勾了一律允許，就看得到在哪裡收回。
- **勾選框不受「剛出現時不收點擊」管**：只有按鈕受管，和 Chromium 一樣。勾了還要再按開啟才有作用。
- **氣泡的文字**：Chromium 沒有對應的畫面，文字是自己寫的。標題「Opened in other apps without asking」，每一項「<origin> can open <scheme>: links」和「Remove」。

### 其他瀏覽器怎麼記

2026-12-27 看的，Chromium 和 Firefox 是 `main` 的原始碼：

| | 記住 | 收回 |
| --- | --- | --- |
| Chromium | 照 (origin, scheme)，只記允許 | 清除瀏覽資料時一次清掉全部（`chrome_browsing_data_remover_delegate.cc`）；沒有找到一項一項收回的畫面 |
| Edge | 同上 | 86 起設定頁列得出來、可以一項一項刪 |
| Firefox | 照 (網站, scheme) | 沒有查 |
| Safari | 不記，每次都問（使用者的回報，不是 Apple 的文件） | 不需要 |

Chromium 的勾選框原本不分網站，77 拿掉，之後改成照網站記、加回來。從 84 開始是從 Edge 開發者的文章推的，沒有找到 Chromium 自己的說明。

### 開新視窗

`window.open('slack:…')` 和 `target=_blank` 的連結（2026-12-27 看的原始碼）：

| | `window.open` | `target=_blank` 的連結 | 開好的空白分頁 |
| --- | --- | --- | --- |
| Chromium | 先開分頁，在它上面問 | 一樣 | 交給系統之後關掉（還沒載入過東西、而且不是最後一個分頁）；按取消、沒有程式、被防洪擋下時留著（`external_protocol_handler.cc`、`external_protocol_dialog.cc`） |
| Firefox | 先開 | 不開，直接交給外部網址的處理（`nsDocShell::OnLinkClickSync`） | 沒有查 |

- `window.open` 回 `null` 時，網頁通常當成被彈出視窗的封鎖擋下，會叫使用者去改設定。
- `noopener` 時 `window.open` 本來就回 `null`，連結沒有回傳值，所以不開分頁網頁也分不出來。`target=_blank` 的連結預設就是 `noopener`。
- machopo 在開分頁之前就檢查 `noopener` 的網址（`create_new_window`、`open_url`），拿得到視窗的由新視窗自己導覽時才檢查，剛好是同一條界線。
- 空白的分頁被網頁寫過東西（`document.write`）時，Browser 會收到 `DidOpenDocumentInputStream`，就不算空白。

做 3c 時定的細節：

- **CSP 和 sandbox 照開得出分頁時算**：新分頁不是頁面裡的 frame，所以不查 `frame-src`，表單的 `form-action` 照查；sandbox 看發起的那個 frame 的，和它自己導覽過去一樣。
- **Cmd 或 Ctrl 加點擊**當成一般的點擊，不開分頁：網頁拿不到那個分頁。
- **`javascript:` 不算外部網址**，雖然它在 Chromium 的擋單裡：它是文件自己執行的。算進去的話，`window.open('javascript:…')` 開的分頁會被關掉，被封鎖時氣泡會列出一個沒有人能開的項目。
- **`window.open` 加上 `noopener`** 的回答和開了分頁時一樣（`null`），所以網頁不會當成被封鎖。
- **被封鎖的彈出視窗**在氣泡裡列出外部網址本身，以前寫的是 `about:blank`。使用者按了算一次手勢；發起的 frame 不在了照樣問，只是沒有 console 可寫。
- **什麼時候關**：取消、沒有程式、被擋下也關（決定 5），Chromium 只在開了程式時關。分頁裡還有導覽在走時不關。
- **關掉的代價**：有的網頁開了程式的網址之後等一下，再把同一個視窗帶到下載頁。沒有程式或按了取消時，Chromium 的分頁還在，下載頁出得來；machopo 的已經關了，出不來。網頁在關掉之前就換網址的不受影響。
- **看不到的**：網頁不經過 `document.open()`、直接改空白分頁的 DOM，Browser 不知道，會照樣關掉。Chromium 也不看這個。

### 轉址

2026-12-27 看的原始碼：

- **Chromium**：`about:`、`file:`、`filesystem:`、`blob:`、`data:` 和 WebUI 的 scheme 是 `ERR_UNSAFE_REDIRECT`（`url_utils.cc` 的 `IsSafeRedirectTarget`），其他不認得的都交給外部網址的檢查。發起的網站是轉址鏈上倒數第二個網址的 origin（`navigation_url_loader_impl.cc`）。不另外要求使用者的手勢，只有防洪那一條。
- **Firefox**：也支援，詢問時算是最後一個轉址的網站（`nsExternalProtocolHandler.cpp` 的 `redirectPrincipal`）。
- **machopo**：導覽的載入已經會在每次轉址停下來，等 Browser 回答（`AtRedirects::Wait`、`WebContents::on_navigation_redirected`）。要改的是 `net` 的 `redirect_target` 對導覽放行不認得的 scheme，Browser 收到時不叫它繼續，交給 `ExternalProtocolHandler`，再用現有的 `abort_navigation` 讓頁面留在原地。
- 轉址的回應帶的 cookie 照樣存，`form-action` 等 CSP 的檢查也照樣先做：兩者都在這之前。

做 3c 時定的細節：

- **`net` 不會連過去**：它只在轉址停下來告訴 Browser。Browser 沒有結束載入、或叫它繼續，都是 `ERR_UNSAFE_REDIRECT`。
- **DevTools 看到的**：那個請求以 `Network.loadingFailed` 的 `net::ERR_ABORTED`、`canceled` 結束，`Page.navigate` 回 `net::ERR_ABORTED`，和 Chrome 一樣。
- **轉到擋單裡的 scheme**（`vbscript:`、`view-source:`…）：頁面留在原地、console 說不准，以前是錯誤頁。`file:`、`data:`、`javascript:` 這些照舊是錯誤頁。
- **不查混合內容**：和直接導覽到外部網址一樣，沒有東西會載進頁面。
- **`frame-src` 不准的轉址**照舊是錯誤頁：導覽已經開始了，不像直接導覽時沒有導覽可以失敗。
- **在網址列輸入的網址被轉址**也走一樣的檢查，沒有文件發起，所以 console 沒有訊息。

## 交給系統的比較

| | macOS | Linux | Windows |
| --- | --- | --- | --- |
| Chromium | `NSWorkspace` 的 `openURL:configuration:completionHandler:` | `xdg-open`；在 Flatpak、Snap 裡用 portal | `ShellExecute`，在自己的 thread 上，工作目錄設成 `system32` |
| 查名稱（Chromium） | `URLForApplicationToOpenURL:` 加 `displayNameAtPath:` | `xdg-settings`，不行再用 `xdg-mime query default` | `AssocQueryString` |
| machopo 自己寫要 `unsafe` 嗎 | 不用：在 `forbid(unsafe_code)` 的小程式裡編得過、查得到名稱（2026-12-27）。套件都已經在 `Cargo.lock` 裡，只要多開 feature | 不用：跑指令 | 要 |
| `opener` 0.9.0 | 跑 `open` | 跑 `xdg-open`，沒有時用它自己帶的一份 | `ShellExecuteW`，`unsafe` 在它裡面 |
| `open` 5.4.5 | 沒有查 | 沒有查 | 跑 PowerShell，不行再跑 `explorer.exe` |

- `opener` 是 MIT／Apache-2.0，`open` 是 MIT（crates.io，2026-12-27）。Windows 上不選 `open`：為了開一個網址啟動 PowerShell 又慢又多一層要跳脫的字串。
- `opener` 在 Windows 上和 Chromium 有三個不同，第一個有影響，所以改成在 `viz_platform` 自己呼叫 `ShellExecuteW`：
  - 工作目錄沒有換成 `system32`。2026-12-28 實測：用它開的程式，工作目錄就是呼叫它的程式的。Chromium 換掉有兩個理由（`platform_util_win.cc`）：開起來的程式會一直佔著那個目錄，和怕它從那裡載入別人放的 DLL（要那個程式關掉了 Windows 預設的保護）。
  - 網址沒有加引號，Chromium 有。
  - 失敗時會把網址當成檔案路徑再試一次。
- 呼叫 `ShellExecuteW` 之前，在那條 thread 上把 COM 初始化成 apartment：Microsoft 的文件這樣要求，有的程式是經過 COM 啟動的。Chromium 用的也是這種 thread。
- 不放在 UI thread：`xdg-open` 要等另一個程式。macOS 的 `openURL:configuration:completionHandler:` 不等，但查名稱第一次要 11 ms，之後不到 0.5 ms（2026-12-27，在 M 系列的 Mac 上量一次；在別的 thread 上也能查）。
- 傳給指令的網址一定以 scheme 和 `:` 開頭，不會被當成選項；直接給參數、不經過 shell。

### Windows 上查名稱

2026-12-28 在一台 Windows 11（10.0.26300）上，把登錄檔裡有 `URL Protocol` 的 238 種 scheme 全部查過一遍，只查不開：

| 方法 | 有名稱的 | 查不到的例子 |
| --- | --- | --- |
| `AssocQueryString`（`ASSOCSTR_FRIENDLYAPPNAME`） | 225 | 下面第二條 |
| WinRT 的 `Launcher::FindUriSchemeHandlersAsync` | 108 | Discord、Steam、VS Code：不是打包的應用程式 |

- **速度**：平均 13 ms，第一次 14 ms。
- **登記了開啟方式、卻查不到名稱的有 4 種**：3 種的執行檔已經不在了，1 種是 Windows 自己的 `ms-windows-search`。其他 9 種 Windows 自己也說沒有程式能開（`Launcher::QueryUriSupportAsync`）。
- **沒有人選過預設、又有好幾個程式能開的**（例如 `tel:`）：名稱是 Windows 的選單「挑選應用程式」。Chromium 用同一個查詢，照樣。
- **為什麼要先看 `URL Protocol`**：檔案的類別和 scheme 登記在同一個地方，`AssocQueryString` 不分。那台機器上有 753 個不是 scheme 的類別也查得到名稱，例如 `regfile` 是「登錄編輯程式」。Chromium 的 `IsValidCustomScheme` 擋的就是這個。
- **`shlwapi.dll` 延遲載入**（`crates/shell/build.rs`）：只有 Browser 會叫它，renderer 不用帶著它。

### Linux 上查名稱

2026-12-31 在一台 Fedora 45（GNOME，xdg-utils 1.2.1）上，把設定檔裡提到的 50 種 scheme 加上 `slack` 和一個編的，共 52 種全部查過一遍，只查不開：

| 方法 | 每次 | 誰這樣做 |
| --- | --- | --- |
| `xdg-mime query default x-scheme-handler/<scheme>` | 44 ms | Chromium，`xdg-settings` 不行時 |
| `xdg-settings get default-url-scheme-handler <scheme>` | 48 ms | Chromium 先用這個 |
| GIO（用 `gio mime` 指令試的） | 4 ms | Firefox，經過函式庫 |
| 自己讀 `mimeapps.list` 和 `mimeinfo.cache` | 0.3 ms | 沒有找到 |

- **問到的程式**：四種方法 52 種 scheme 的答案都一樣，43 種有程式。`mailto` 和 `tel` 在設定檔裡有提到，但沒有裝能開的程式。
- **為什麼不先問 `xdg-settings`**：它在有的桌面上沒有做這一項（Chromium 的 `shell_integration_linux.cc` 舉 Xfce 和 Deepin），所以 Chromium 後面還要接 `xdg-mime`。只問 `xdg-mime` 就夠了。
- **`xdg-mime` 只說 `.desktop` 檔的名字**，名稱要自己找到那個檔案來讀：先看使用者的資料夾再看系統的，照 `LC_ALL`、`LC_MESSAGES`、`LANG` 挑語言。寫完之後用中文和英文各查一遍，和檔案裡寫的都一樣。
- **檔案不在了就當成沒有程式**，和 Windows 查不到名稱時一樣。Chromium 這時用「xdg-open」當名稱照樣問。
- **`MM_NOTTTY=1`**：開程式時照 Chromium 設，告訴 `xdg-open` 後面沒有終端機。
- **沒有交 Wayland 的憑證**：Chromium 會交一張，說明使用者剛才在哪個視窗按了什麼，讓開起來的視窗可以跳到最前面。`winit` 0.30 拿到的憑證沒有附上那一次按下，GNOME 的合成器 Mutter 不認（`meta-wayland-activation.c` 的 `token_can_activate`），所以不做。手動試時，新開起來的視窗沒有憑證也跳到最前面；程式本來就開著時沒有試。

## 自動化

Chromium 看兩件事：最上層的 target 有沒有開了 `Page` 的連線（`DevToolsJavaScriptDialogManager::HasEnabledPageHandlers`），和瀏覽器自己會不會顯示（`WebContentsDelegate::GetJavaScriptDialogManager`）。

| | 有連線開 `Page` | 沒有 |
| --- | --- | --- |
| 瀏覽器不顯示（headless shell；machopo 的自動化） | 送 `Page.javascriptDialogOpening`（`hasBrowserHandler: false`），頁面停到 `Page.handleJavaScriptDialog` | 立刻當成取消 |
| 瀏覽器會顯示（一般的視窗；情境的 `javascript-dialogs=on`） | 送事件（`hasBrowserHandler: true`）也顯示，先回答的算 | 只顯示 |

- **連線斷掉或關掉 `Page`**：沒有別的連線在聽、瀏覽器也不顯示時，當成取消。最上層開始導覽時一樣。
- **關掉之後**：每個開了 `Page` 的連線都收到 `Page.javascriptDialogClosed`，不管是誰回答的。
- **別的 renderer 的 iframe 的對話框**：告訴分頁的 session，不告訴 iframe 自己的；`frameId` 是那個 iframe。
- **WebDriver 的難處是「正在等的指令」**：`execute_script("alert('x')")` 送出去的 `Machopo.executeScript` 要等對話框關了才會回答，但規格要這個指令在對話框出現時就先回答。所以 machopodriver 等回答時要一起聽 `Page.javascriptDialogOpening`。
  - 規格只對執行 script 的指令這樣寫。chromedriver 對每個指令都一樣：回答成功、值是 `null`，截圖例外（`unexpected alert open`）。machopodriver 照 chromedriver，因為點擊、按鍵、等載入也會卡在同一個地方。
  - 點擊的「按下」讓對話框出現時，「放開」照樣送出去，不等回答。不送的話，網頁繼續之後按鈕還按著。
  - 舊頁面在離開的路上打開對話框時，Navigate To 可能在新頁面來之前就回答（chromedriver 一樣），導覽照樣進行。想過忽略那個對話框、繼續等，但導覽如果又被取代，它就一直開著而 machopodriver 以為沒有，下一個指令會等不到回答。
- **先確認視窗還在，再處理對話框**：規格的順序。machopodriver 為此多一次 `Target.getTargetInfo`，由 Browser 回答，頁面停在對話框裡也不影響；它的回答來的時候，在那之前發生的對話框事件也都到了。
- **輸入**：瀏覽器不顯示時，沒有東西蓋著網頁，輸入照樣交給它，script 繼續之後才收到。瀏覽器會顯示時照舊擋下。
- **`unhandledPromptBehavior`**：收到下一個指令時對話框還開著，就照設定關掉它，需要通知的回 `unexpected alert open`。預設值現在就是規格的 `dismiss and notify`。
- **WebDriver 的四個指令**：打進 `prompt` 的字由 machopodriver 記著，接受時經過 `Page.handleJavaScriptDialog` 的 `promptText` 一次給（chromedriver 一樣）。
- **情境**：`wait-dialog "<文字>"`、`wait-dialog none`、`click-dialog ok`、`click-dialog cancel`、`click-dialog checkbox`。
  - 問的是使用者在視窗上看到的那一個（`Machopo.getDialog`），不是 CDP 的事件：情境要測的是卡片。外部網址的卡片也是同一個指令。只問 DevTools、沒有畫出來的不算。
  - 點的是按鈕的位置，和使用者一樣經過視窗。打字用原有的 `type`，因為文字框一出現就有焦點。
  - 對話框開著時網頁回答不了，所以 `click-dialog` 之後不能接 `wait-change`（它要先問點之前的樣子）。
- **情境的外部網址**：`register-application <scheme> "<名稱>"` 說有哪個程式，`wait-launched "<網址>"` 等它收到這個網址（`Machopo.registerApplication`、`Machopo.getLaunchedUrl`）。程式都是假的，只記下網址；自動化的分頁沒有登記時就是沒有程式認得，所以不可能開到真的。
- **WPT 會受影響的範圍**：`html/`、`dom/`、`css/`、`content-security-policy/` 裡有 38 個檔案的文字像是呼叫這三個函式（只用文字比對，含不會真的執行到的）。

## 使用率

chromestatus 的 feature popularity，2026-12-25，載入的頁面的百分比：

| 計數器 | 百分比 |
| --- | --- |
| `V8Window_Alert_Method` | 0.2435% |
| `V8Window_Confirm_Method` | 0.2076% |
| `BeforeUnloadShowedDialog` | 0.1939% |
| `V8Window_Print_Method` | 0.0804% |
| `During_Microtask_Alert` | 0.0307% |
| `During_Microtask_Confirm` | 0.0198% |
| `SameOriginIframeWindowAlert` | 0.0141% |
| `SameOriginIframeWindowConfirm` | 0.0111% |
| `V8Window_Prompt_Method` | 0.0061% |

外部網址沒有找到公開的計數器。`During_Microtask_*` 說明在 microtask 裡開對話框的頁面不少，測試要包含這個情況。

## 參考資料

- HTML 規格的「Simple dialogs」：<https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#simple-dialogs>
- HTML 規格的「Hand-off to external software」：<https://html.spec.whatwg.org/multipage/browsing-the-web.html#hand-off-to-external-software>
- WebDriver 的「User prompts」：<https://w3c.github.io/webdriver/#user-prompts>
- RFC 8252「OAuth 2.0 for Native Apps」，7.1 節是 private-use URI scheme：<https://www.rfc-editor.org/rfc/rfc8252#section-7.1>
- 不讓不同 origin 的 iframe 開對話框的提案，Chrome 已經不再推動：<https://www.chromestatus.com/feature/5148698084376576>
- Chromium 77 為什麼拿掉「一律允許」、Edge 怎麼加回來：<https://textslashplain.com/2020/02/20/bypassing-appprotocol-prompts/>
- Safari 每次都問：<https://discussions.apple.com/thread/255072427>
- DevTools protocol 的 `Page`：<https://chromedevtools.github.io/devtools-protocol/tot/Page/>

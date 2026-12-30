# RFC 0276 的進度：`alert`、`confirm`、`prompt` 和交給系統開的網址

開始日期：2026-12-27

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a. 兩個氣泡重複的元件併進 `ui` | ✅ | 2026-12-27 |
| 1b. `ui` 的文字框、按鈕、勾選框，和用 `Tab` 走訪焦點 | ✅ | 2026-12-27 |
| 1c. 三個方法、同步的訊息、Browser 的規則、hang monitor | ✅ | 2026-12-27 |
| 1d. 對話框的卡片，情境，整段的檢查 | ✅ | 2026-12-27 |
| 2a. CDP 的事件和命令，machopodriver 的 `unhandledPromptBehavior` | ✅ | 2026-12-27 |
| 2b. WebDriver 的四個指令，情境的指令 | ✅ | 2026-12-27 |
| 3a. 外部網址的檢查、詢問的卡片、macOS 開程式 | ✅ | 2026-12-27 |
| 3b. 記住和收回 | ✅ | 2026-12-28 |
| 3c. 開新視窗和轉址 | ✅ | 2026-12-28 |
| 4a. 外部網址的 Windows | ✅ | 2026-12-28 |
| 4b. 外部網址的 Linux | | |

## 4b 怎麼接手（Linux 的實機）

macOS 和 Windows 都做完了。Linux 現在當成沒有程式認得，只寫 console。

- **要寫的只有一處**：`crates/shell/src/external_protocols.rs` 的 `SystemApplications`，不是 macOS 也不是 Windows 的那一份（`application_name` 查名稱，`open` 開程式）。兩個都在自己的 thread 上呼叫，可以等別的程式。檢查、卡片、記住和收回、新分頁、轉址都和平台無關。
- **開程式的方法已經決定**（決定 7）：跑 `xdg-open`。
- **先做決定 9，再寫程式**：在實機上試怎麼查程式的名稱，列出選項和建議，確認之後記進 `README.md`。Chromium 的做法在 `details.md` 的「交給系統的比較」。
- **測試不會真的開程式**，所以最後要手動試，步驟照「做過的檢查」最後兩節的表。`about:demo` 的 `facetime:` 和 `ms-settings:` 在 Linux 沒有程式，要用那台機器上有的 scheme。
- **做完要跟著改的**：`docs/limitations.md` 說 Linux 不會開程式的那一條、`docs/architecture.md` 和 `crates/shell/README.md` 說 Linux 還沒有的地方、`docs/test-gaps.md` 裡 `SystemApplications::open` 那一列、`about:demo` 說 Linux 還不找程式的那一句。

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 併進 `ui` 的標題、關閉鈕、分隔線：顏色跟著主題、點擊、滑過的樣子 | `cargo test -p ui controls::` |
| 兩個氣泡用起來和以前一樣，兩種主題的顏色都對 | `cargo test -p shell --lib bubble`；`python3 scripts/test.py scenarios popup-blocker storage-access` |
| `Tab` 在對話框裡走訪：順序、繞回去、隱藏的、巢狀的、沒有地方停、帶修飾鍵的 | `cargo test -p ui tab` |
| 按鈕、勾選框、文字框：樣子、點擊、兩種平台的按鍵、剪貼簿、輸入法、捲動 | `cargo test -p ui controls::` |
| 網址列改用共用的編輯之後和以前一樣 | `cargo test -p shell --lib omnibox`；`python3 scripts/test.py scenarios navigation tabs oopif-focus-and-tab sidebar-collapse` |
| 元件的顏色在兩種主題都看得清楚 | `cargo test -p shell --lib theme` |
| 三個方法：問什麼、回什麼、參數、上限、sandbox、頁面正在離開、沒有 frame、microtask | `cargo test -p dom_js --test it simple_dialogs` |
| Browser 的規則：背景、切換分頁、DevTools、iframe、每一種關掉、全螢幕、輸入、選單、延後 commit | `cargo test -p browser --test it javascript_dialogs`；`cargo test -p browser --lib dialog` |
| 被攻破的 renderer 開不了別人的對話框，也不會因為別人的關掉而被放行 | `cargo test -p browser --test it authorization` |
| 停在對話框裡不算沒有回應 | `cargo test -p browser --lib hang_monitor`；`cargo test -p browser --test it javascript_dialogs` |
| 訊息的上限、拒絕時的回答 | `cargo test -p protocol` |
| 文字斷行：字和字之間、字裡面、`\n`、從右邊開始的 | `cargo test -p ui`（`text::`、`paragraph::`） |
| 卡片：標題的每一種、訊息截到 24 行、位置、窄的和矮的視窗、按鈕和鍵盤、焦點、換下一個對話框 | `cargo test -p shell --lib dialog` |
| 接進視窗：疊放順序、點擊、輸入法、網址列、切分頁、選單、側邊欄和氣泡在上面、每一種開分頁的方法、自動化時不顯示 | `cargo test -p shell --test it browser_view::`；`cargo test -p shell --lib browser_window` |
| 使用者看到的整條路：三個對話框的滑鼠和鍵盤、切分頁、背景的、導覽、關分頁、兩種版面 | `python3 scripts/test.py scenarios javascript-dialogs`；加 `--window` 是真的視窗 |
| CDP：誰聽得到、每一種回答、先回答的算、沒有人聽時取消（`Page.disable`、detach、斷線）、和視窗一起問的、輸入、導覽、別的分頁和別的 process 的 iframe 的 session | `cargo test -p shell --test it javascript_dialogs::`；`cargo test -p browser --test it javascript_dialogs`；`cargo test -p protocol --test it automation` |
| CDP 的對話框和 Chrome 一樣 | `python3 scripts/test.py cdp dialogs` |
| machopodriver 的 `unhandledPromptBehavior`、指令進行中出現的對話框、四個對話框指令 | `cargo test -p shell --test it webdriver::a_`；`cargo test -p driver` |
| 四個對話框指令和 `unhandledPromptBehavior` 照規範 | `python3 scripts/test.py wdspec webdriver/tests/classic/accept_alert`（`dismiss_alert`、`get_alert_text`、`send_alert_text`，和每個目錄的 `user_prompts.py`） |
| 情境的 `wait-dialog`、`click-dialog`（按鈕和勾選框） | `cargo test -p shell --lib -- automation:: scenario::`；`cargo test -p shell --test it javascript_dialogs::the_dialog_shown` |
| 外部網址的檢查：擋單、CSP、sandbox、防洪、有沒有程式、一次一張卡片，和 console 的文字 | `cargo test -p browser --lib external_protocol`；`cargo test -p browser --test it external_protocols` |
| 詢問的卡片：寫什麼、預設是 Cancel、剛出現時不收點擊、和網頁自己的對話框誰在上面、每個分頁各自的 | `cargo test -p shell --lib -- dialog input_event`；`cargo test -p shell --test it browser_view::` |
| macOS 查得到程式的名稱；自動化的分頁不會碰到系統 | `cargo test -p shell --lib -- external_protocols browser_window` |
| 使用者看到的整條路：連結、`mailto:`、連續好幾個、別的網站的 iframe、切分頁、換頁、側邊欄、本機的檔案 | `python3 scripts/test.py scenarios external-protocols`；加 `--window` 是真的視窗 |
| 記住和收回：誰能記、只有按了開啟才記、寫進磁碟再讀回來、這一頁列出哪些 | `cargo test -p browser --lib external_protocol`；`cargo test -p browser --test it external_protocols` |
| 三個氣泡共用的外框、位置、圖示按鈕；外部程式的圖示和氣泡 | `cargo test -p shell --lib bubble`；`cargo test -p shell --test it browser_view::` |
| 勾選框的文字換行 | `cargo test -p ui controls::` |
| 使用者看到的整條路：勾選、取消、不再問、iframe 的網站、收回、側邊欄、`http` 的網站沒有勾選框 | `python3 scripts/test.py scenarios external-protocol-permissions`；加 `--window` 是真的視窗 |
| 開新視窗：不開分頁的每一種、CSP 和 sandbox、被封鎖的彈出視窗、什麼時候算空的 | `cargo test -p browser --test it external_protocols`；`cargo test -p shell --test it browser_view::a_` |
| 轉址：只有導覽能轉過去、`net` 不會連過去、發起的網站、頁面留在原地、CDP 看到的 | `cargo test -p net --test it redirect`；`cargo test -p browser --test it external_protocols`；`cargo test -p shell --test it -- a_request_sent_on a_navigation_with_no_document` |
| 使用者看到的整條路：不開分頁的、開了又關的、寫過東西的留著、轉址、新分頁裡的轉址、被封鎖的 | `python3 scripts/test.py scenarios external-protocol-tabs`；加 `--window` 是真的視窗 |
| 真的開程式（macOS） | 手動，2026-12-28 做過（「做過的檢查」最後一節有步驟） |
| sandbox 沒有 `allow-modals` 的 iframe 不開對話框 | `python3 scripts/test.py wpt html/semantics/embedded-content/the-iframe-element/iframe_sandbox_block_modals-1.html`（`-2`、`-3` 一樣；`-4` 測的是 `print()`，還沒有） |

## 做過的檢查

### 1a（2026-12-27，macOS，Apple M4）

- **合併前後畫的東西一樣**：把兩個氣泡的繪圖指令整份印出來比對，深色、淺色、指標在關閉鈕上和不在，完全相同（比對用的測試沒有留下來）。情境的 14 張截圖只差網址裡的 port，其他像素都一樣。
- **新的測試**：`ui` 的三個元件 8 個（`controls.rs`）；`shell` 一個，兩種主題下標題、分隔線、關閉鈕和它後面的底色各是哪個 token。以前沒有測試看這些顏色。
- **弄壞程式**（`mutants-1a.toml`）：20 條都抓到。`ui` 的 14 條：標題的粗體、置中、裁切、換字和重畫，標題和分隔線不該被點到，關閉鈕的訊息、按鍵、在外面放開、按下的狀態、滑過的樣子。`shell` 的 6 條：兩個關閉鈕的訊息對調，四種顏色各換成別的 token。
- **測試數字**：`cargo test -p ui -p shell` 1,397 個過、2 個平常不跑；兩個氣泡的情境 4 次都過；clippy、`cargo fmt --check` 和 `sanity.py` 的八項過。

### 1b（2026-12-27，macOS，Apple M4）

- **網址列畫的東西一樣**：編輯的程式搬進 `ui` 的前後，把 212 個狀態（兩種平台的按鍵、剪貼簿、組字、點和拖曳、兩種主題）的文字、選取、輸入法的位置和繪圖指令整份印出來比對，完全相同（比對用的測試沒有留下來）。原有的測試只改了取用欄位的名字。
- **照 Chromium 的原始碼核對過按鍵和焦點**，兩處刻意不同：空白鍵都是按下時算；勾選框的 `Enter` 都留給對話框（`details.md` 的「元件的鍵盤和焦點，和 Chromium 比」）。
- **顏色**：兩種主題下，文字和它後面的底色對比至少 4.5，焦點的框、勾選框的邊至少 3。
- **弄壞程式**：
  - `mutants-1b.toml` 的 133 條都抓到。第一輪漏了 9 條，都補了測試：不同平台的 `Cmd`、捲動之後拖曳選取和候選字視窗的位置、輸入法在組字裡選的範圍、失去焦點時選取不顯示、留下組字後游標的位置、換過一次內容再換回來、`Esc` 之後全選。
  - `mutants-1a.toml` 的 20 條照搬家後的程式改過，重跑一次都抓到：關閉鈕、按鈕、勾選框現在共用「按下、放開才算」那一段。
- **還沒有人用到新的三個元件**：真的畫出來的樣子等 1d 的卡片，用情境的截圖看。
- **測試數字**：`cargo test -p ui -p shell` 1,433 個過、2 個平常不跑；情境 14 次都過（上面驗收列的，加上兩個氣泡的）；clippy、`cargo fmt --check` 和 `sanity.py` 的八項過。其中 `a_signal_ends_machopo_as_closing_it_does` 第一次失敗，因為那次把測試放在 shell 的背景工作（`&`）裡跑，背景工作忽略 `SIGINT`；不放背景就過，和這次的改動無關。

### 1c（2026-12-27，macOS，Apple M4）

- **畫面上還看不到**：`shell` 還沒有打開 `set_javascript_dialogs_enabled`，三個方法都立刻當成取消。1d 接上卡片時才打開。
- **照 Chromium 的原始碼核對過規則和 console 的文字**。一處刻意不同：使用者發起、比對話框早開始的導覽要 commit 時，先關掉對話框（`details.md` 的「要另外小心的情況」）。
- **mutation test 找到的問題**：上面那種導覽原本會卡住。新頁面在同一個 renderer 時，它停在對話框裡收不到 commit，要使用者回答了才換頁。原本的測試用替身直接回答「已經 commit」，真的 renderer 做不到，所以沒有發現。改好之後加了一個用真的 renderer 的測試（`the_page_the_user_asked_for_comes_in_over_a_dialog`）。
- **弄壞程式**（`mutants-1c.toml`）：102 條都抓到（`browser` 85、`dom_js` 13、`protocol` 3、`renderer` 1）。
  - 第一輪漏了 8 條。七條補了測試：對話框改變時通知分頁（測試的替身現在只看通知）、出現時就放掉滑鼠的拖曳、頁面 commit 時關掉別的 frame 開的、瀏覽器自己做的頁面（`about:blank`）也要等、發起導覽的 task 還沒結束時不 commit、別的 renderer 照樣算「沒有回應」、子 frame 開的說的是子 frame。
  - 剩下一條弄壞的是多餘的檢查，拿掉了。
- **WPT**：`iframe_sandbox_block_modals-1` 到 `-3` 通過，預期更新。`-4` 測 `print()`，照舊逾時。`content-security-policy/` 的 `inheritance`、`reporting`、`securitypolicyviolation` 和其他文字裡用到這三個方法的目錄，沒有因為這一步改變的結果。
- **跑 WPT 時看到的兩個舊問題**：拿沒有這一步的 `3f1d668c` 另外編一份，都重現得出來，這一步沒有修。
  - `content-security-policy/inheritance/inheritance-from-initiator.sub.html?scheme=blob` 有時候 5 項失敗（`3f1d668c` 上四次有一次）。失敗時 blob 的文件沒有擋下任何圖片。照程式看，原因是 `<meta>` 加的 CSP 由 UI thread 記下，`RegisterBlobUrl` 在 IO thread 當場查：頁面剛加完就建 blob 網址時，會拿到沒有那條 CSP 的 policy。還沒有另外寫測試證實。
  - `content-security-policy/inheritance/history.sub.html` 逾時，而且幾個彈出視窗共用的跨站 renderer 因為 `UnknownLocalRoot` 被結束，頁面並沒有做錯什麼。
- **測試數字**：`protocol`、`dom`、`dom_api`、`dom_js`、`dom_wasm`、`renderer`、`browser`、`shell` 共 5,116 個過；WPT 1,463 項沒有非預期的結果；workspace 的 clippy、`cargo fmt --check` 和 `sanity.py` 的八項過。
- **一個測試整套一起跑時失敗**：`browser` 的 `a_renderers_video_is_decoded_in_the_gpu_process`，單獨跑六次都過，同時只跑 4 個或 8 個測試也過。它用真的顯示卡解碼，VideoToolbox 10 秒內沒交出畫面就當成解碼器沒了（`viz` 的 `video_toolbox_video_decoder.rs` 的 `NEVER`）。和這一步無關：同一天稍早整套是過的，後來拿開始做這份 RFC 之前編的測試執行檔跑三次，也是同一個失敗。原因後來找到了，寫在最下面第 2 階段整段的檢查。

### 1d（2026-12-27，macOS，Apple M4）

- **接上了**：使用者開的視窗裡，三個方法會在分頁上顯示卡片。自動化時照舊立刻當成取消；情境用 `window javascript-dialogs=on` 打開。
- **第一次畫出來看到的兩件事**（情境的截圖），都改了：
  - 卡片的位置算到整個視窗，不是網頁那一塊。
  - 側邊欄版面的網頁四周只有 8 px 的間隙。原本往上多 8 px 會貼到視窗的邊，改成 4 px。
- **弄壞程式**（`mutants-1d.toml`）：102 條都抓到（`ui`、`shell`、`protocol` 和情境，五個測試指令）。
  - 第一輪漏了 8 條。七條補了測試：寬度變了要重新斷行、對話框關掉時不搶走網址列的焦點、對話框開著時網頁沒有焦點（`alert` 在背景等過的那種，頁面還在跑）、`Tab` 不改變網頁裡的焦點、組字中候選字視窗的位置、不是使用者關掉的也馬上收掉、按鈕有焦點時不開輸入法。
  - 剩下一條弄壞的是多餘的重畫，拿掉了。
- **情境一開始不穩定**：測「切走之後 `confirm` 當成取消」時，情境切走就馬上切回來。機器忙的時候，頁面的 `confirm` 到 Browser 時分頁已經回到前景，照規則真的顯示了，之後的步驟都等不到。程式沒有錯。改成由前面的分頁聽到後面的頁面說「繼續了」（`BroadcastChannel`）才切回去，四個並行共跑 80 次都過。
- **`about:demo`** 加了 `alert()`、`confirm()`、`prompt()` 三個按鈕。
- **跑情境時看到的舊問題**：`demo-script` 排在最前面跑時一定失敗（等不到時鐘的「1 s」），開始做這份 RFC 之前編的執行檔也一樣。cargo 每次執行完都重新放一次 `target/debug/machopo`，macOS 第一次啟動它要重新檢查，約 2.5 秒；GPU process 就是它，第一張截圖要等它起來，那時示範頁的時鐘已經走過了。改成先拍一張小頁面，再開示範頁。
- **刻意和 Chromium 不同**：`prompt` 的預設值不從中間截到 2,000 字（`details.md` 的「要另外小心的情況」）。
- **截圖看過**：真的視窗的橫式和側邊欄（淺色），和深色的 `prompt`。macOS 的輸入法在 `prompt` 的文字框打中文還沒有人試過，要手動確認。

### 第 1 階段整段（2026-12-27，macOS，Apple M4）

- `cargo test --workspace`：10,696 個過，1 個失敗，就是 1c 寫的 `a_renderers_video_is_decoded_in_the_gpu_process`；`browser` 用 `--test-threads 4` 再跑一次，547 個都過。
- clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` 過。
- `test.py boundary`：84 個都和預期一樣；`--explore 20` 的 20 個新 seed 都過。
- 情境：`javascript-dialogs`、上面驗收列的和用到 `about:demo` 的都過；`--window` 128 輪都過。
- WPT（`the-iframe-element/`、`html/browsers/history/`、`the-dialog-element/`、`html/webappapis/`）：578 個測試，26 項和預期不同。挑出這些測試，拿開始做這份 RFC 之前編的執行檔跑，結果一樣，所以不是這一階段造成的，預期沒有改：
  - `the-dialog-element/inertness-with-modal-dialogs-and-iframes.html` 7 項失敗：`<dialog>` 用 `showModal()` 打開後，選取它裡面的文字，`toString()` 是空字串。
  - `iframe_sandbox_navigation_download_allow_downloads.sub.tentative.html` 的 `<object>` 那一項逾時（預期是失敗）。
  - 其餘是預期寫失敗、現在會過的：sandbox 的下載、彈出視窗和 CSP。

### 2a（2026-12-27，macOS，Apple M4）

- **接上了**：自動化時，有開了 `Page` 的連線，頁面就停在對話框裡等它回答；machopodriver 照 `unhandledPromptBehavior` 處理沒有回答的對話框。
- **和 Chrome 152 比**（`test.py cdp dialogs`）：每種對話框、每種回答、子 frame 的、導覽關掉的、沒有對話框時的錯誤。剩下 14 處不同，都在清單裡附了理由：10 處是 `hasBrowserHandler`（拿來比的 Chrome 會顯示對話框，machopo 的自動化不會），取消時的 `userInput` 和缺參數時的錯誤文字各 2 處。
- **比的時候發現決定 2 的前提不對**：Chrome 不擋不同 origin 的 iframe 的對話框。決定 2 因此改了，程式見下面的 2b。
- **弄壞程式**（`mutants-2a.toml`）：64 條都抓到。
  - 第一輪 67 條漏了 11 條。九條補了測試，主要是別的分頁、別的 process 的 iframe、沒開 `Page` 的 session 不能插手，和最後一個在聽的連線用三種方式離開。
  - 兩條弄壞的是多餘的程式，拿掉了。補測試之後還漏的兩條，一條也是多餘的程式（子 frame 的 session 本來就不會記成開了 `Page`），另一條是 spec 跑錯了測試指令。
  - 改完之後重跑了受影響的 34 條，其餘 30 條之前就抓到了，它們的程式後來沒有再改。
- **一個測試不穩定**：`a_command_ends_as_a_dialog_opens` 在機器很忙時 40 次失敗 1 次。滑鼠按下時打開對話框，指令就先回答，「放開」照樣送出去但沒有人等它；測試馬上讀頁面的記錄，可能比「放開」早到。改成等到記錄出現，6 個並行共跑 60 次都過。
- **WPT**：文字裡用到這三個方法的檔案、`html/webappapis/timers/` 和 `iframe_sandbox_block_modals-1` 到 `-3`，184 項沒有非預期的結果。
- **wdspec**：跑了 8 個目錄，948 項裡 11 項非預期，都是 `user_prompts.py` 的 `test_ignore`，從 FAIL 變成 ERROR。前一項用 `ignore` 留著對話框，收掉它要用 2b 的指令，下一項的準備就失敗了。2b 做完後都通過。
- **測試數字**：`protocol`、`driver`、`browser` 1,135 個過（`browser` 用 `--test-threads 4`），`shell` 1,365 個過；情境 `javascript-dialogs`、`popup-blocker` 過；clippy、`cargo fmt --check` 和 `sanity.py` 的八項過。

### 2b（2026-12-27，macOS，Apple M4）

- **先照改過的決定 2 改程式**：跨 origin 的 iframe 的對話框照樣顯示，標題寫「An embedded page at … says」。
  - Browser 只拿掉一個檢查。iframe 被移除、換頁、renderer 結束時關掉對話框的程式本來就有，補了測試。
  - 情境加了一段：別的網站的 iframe 問問題，外面的頁面照常畫。
  - `mutants-1c.toml` 拿掉 5 條、加 4 條、改 1 條，現在 101 條；新的和改過的 5 條都抓到。
  - `test.py cdp dialogs` 加了跨網站 iframe 的，現在 15 處不同，都附了理由（11 處是 `hasBrowserHandler`）。
- **machopodriver 的四個指令**：Accept Alert、Dismiss Alert、Get Alert Text、Send Alert Text。
- **情境的指令**：`wait-dialog`、`click-dialog`（`details.md` 的「自動化」）。`javascript-dialogs.txt` 不再寫死按鈕的座標，也不用靠比截圖知道對話框出現了沒有；每一種卡片仍然各比一次。
- **wdspec**：四個目錄 48 項全部通過，加進了清單。有對話框的另外 39 個檔案 763 項裡，659 項從預期失敗變成通過，36 份預期檔整份刪掉。剩下的 30 項和對話框無關，理由寫在預期檔裡：
  - `element_click` 的 18 項用 Get Active Element 看結果，machopodriver 還沒有。
  - `fullscreen_window` 的 6 項看非標準的 `window.fullScreen`。
  - `get_all_cookies` 的 6 項要 `sameSite` 是 `None`，machopodriver 照 chromedriver 回答 `Lax`。
- **弄壞程式**（`mutants-2b.toml`）：34 條都抓到。
- **做到一半改的一處**：`click-dialog` 原本算「給了輸入」，後面接 `wait-change` 時會在點之前先問網頁，而對話框開著時網頁答不了，會等到逾時。改成不算。
- **自己寫的一個測試不穩定**：`the_page_goes_on_under_another_sites_dialog` 100 次失敗 9 次，換了更快的跑法才看到。
  - iframe 的 script 在對話框關掉後送 `postMessage`，但等著的導覽同時 commit，舊文件排好的訊息就跟著不見（多等 2 秒也不會來）。
  - 送給別的 process 的視窗，訊息本來就是送出者的一個 task，文件換掉就沒有了，所以不是程式錯。
  - 測試不再看那個訊息。改完跑 400 次都過，相關的 2 條 mutation 重跑也都抓到。

### 第 2 階段整段（2026-12-27，macOS，Apple M4）

- `cargo test --workspace`：10,719 個過，2 個測試失敗，都不是這一階段造成的：`browser` 的 `a_renderers_video_is_decoded_in_the_gpu_process` 和 `net` 的 `wss_handshake_uses_additional_trust_anchor_host_mapping_and_sec_fetch_headers`。
  - **原因**：抽樣看到，macOS 第一次驗證憑證時會列出執行檔所在的目錄（`CFBundleGetMainBundle`）。測試的執行檔在 `target/debug/deps`，開發機上那裡有 66 萬個檔案。
  - **同一個執行檔放到空的目錄**：`net` 的從 1.2 秒變成 0.03 秒，影像解碼的從 3.8 秒變成 0.07 秒（這個只量了時間，沒有抽樣），`browser` 整套從 106 秒變成 14 秒、全部通過。
  - 平常一起跑時大家都在讀那個目錄，就超過測試的期限。`cargo clean` 之後會好。
- clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` 過。
- `test.py boundary`：84 個都和預期一樣；`--explore 20` 的 20 個新 seed 都過。
- 情境：`javascript-dialogs`、`popup-blocker`、`storage-access` 都過；前兩個加 `--window` 也過。
- WPT：`iframe_sandbox_block_modals-1` 到 `-3` 和 `html/webappapis/timers/`，68 項沒有非預期的結果。

### 3a（2026-12-27，macOS，Apple M4）

- **接上了**：頁面的連結和 `location` 到 `mailto:` 直接開程式，到 `slack:` 這類先問，按了才開。真的會開程式的只有 macOS 上使用者自己開的視窗。
- **還沒做的，現在怎麼樣**：
  - 卡片沒有「一律允許」（3b）。
  - `target=_blank` 和 `noopener` 的只開出一個空白分頁，不問；其他 `window.open` 的在新分頁上問，按了會開，但空白分頁留著。被封鎖的彈出視窗也一樣，按了只開空白分頁（3c）。
  - 轉址到外部的 scheme 照舊是 `ERR_UNSAFE_REDIRECT`（3c）。
  - Windows 和 Linux 當成沒有程式認得，只寫 console（第 4 階段）。
- **照 Chromium 的原始碼核對過規則、順序和 console 的文字**，不同的地方和理由在 `details.md` 的「實作時的選擇」。
- **寫測試時找到的問題**：主 renderer 當掉時卡片沒有收掉，按「Open」還會開程式。收掉的程式放錯了函式，改了。
- **弄壞程式**（`mutants-3a.toml`）：91 條都抓到（`browser` 的規則和分頁、`shell` 的卡片、輸入保護、自動化）。
  - 第一輪 97 條漏了 13 條。七條補了測試：送出去的網址有跳脫、晚到的回答不算在後來的請求上、`about:blank` 說不出網站、sandbox 的訊息寫在最上層的 console、兩種卡片不共用元件、卡片一有就畫、網頁自己的對話框在上面。
  - 五條弄壞的是多餘的程式，拿掉了：最上層的 sandbox（只有 `allow-popups` 開得出來，本來就准）、當掉的分頁另外檢查一次、輸入保護在卡片換掉和收掉時的重設。
  - 一條怎麼弄壞結果都一樣（沒有路徑的網址本來就查不到名稱），拿掉了。
  - 另外發現一個測試等錯了東西，第二個請求會蓋掉第一個，所以什麼都沒測到。改成數分頁聽到幾次回答。
  - 卡片搬到共用的 `dialog.rs`，`mutants-1d.toml`、`2a`、`2b` 有 35 條跟著改，重跑都抓到。
- **情境**：新的 `external-protocols`；`javascript-dialogs`、`popup-blocker`、`storage-access`、`demo-` 開頭的，共 16 輪都過；前兩份加 `--window` 也過。截圖看過橫式、側邊欄、別的網站的 iframe（淺色）。
- **WPT**：`navigating-across-documents/` 和 `iframe_sandbox_block_modals-1`，394 項沒有非預期的結果。
- **測試數字**：`shell` 1,383 個過；`browser` 959 個過；`protocol`、`ui`、`driver` 都過；五個 crate 的 clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` 過，`browser` 的 fuzz 目標編得過。
  - `browser` 的整合測試第一次有 4 個失敗，都是啟動 GPU process 的（影片解碼、換一個 GPU process）。原因和第 2 階段整段的一樣，`target/debug/deps` 現在有 76 萬個檔案；同一個執行檔放到空的目錄跑，567 個都過，27 秒。
- **真的把程式開起來**：測試不能做，第 3 階段做完之後手動試過（最後一節）。

### 3b（2026-12-28，macOS，Apple M4）

- **接上了**：卡片有「Always allow …」的勾選框，記在 profile；網址列的圖示和氣泡可以一項一項收回。`target=_blank`、`window.open` 和轉址照舊（3c）。
- **三個氣泡的外框、位置和圖示按鈕併成一份**（`shell` 的 `bubble.rs`），原本兩個氣泡各寫了一份，再加一個會有第三份。`BrowserView` 改成只記「哪一個開著」，原本是每個氣泡各記一份、要關時逐個關。現有兩個氣泡的情境不改就過。
- **弄壞程式**（`mutants-3b.toml`）：86 條都抓到。第一輪 87 條漏了 7 條：
  - 六條補了測試：開過程式之後才當掉的頁面、勾選框換了文字、短的文字旁邊按了不算、氣泡的空白處不會按到底下的東西、清單太長時捲得到最後、氣泡對齊它的圖示。
  - 一條弄壞的是多餘的程式：按圖示關掉氣泡在滑鼠的處理裡就做完了，圖示的訊息只需要打開。拿掉了，訊息改名成 `Open…Bubble`。
  - 舊的 `mutants-1a.toml`、`1b`、`1d`、`2b`、`3a` 有 14 條跟著改，重跑都抓到；`1d`、`3a` 另外有 9 條這次的已經有，從舊的拿掉。
- **修了一個不穩定的測試**：`browser_view::a_prompts_field_takes_what_is_typed_and_composed`（1d 的）在整套一起跑時失敗一次。它點了網頁的欄位之後等頁面寫 `ready`，但那是載入時就有的字，什麼都沒等到。改成等輸入法的位置出現。
- **情境**：新的 `external-protocol-permissions`；加上 `external-protocols`、`javascript-dialogs`、`popup-blocker`、`storage-access`、`demo-` 開頭的，共 18 輪都過；前五份加 `--window` 也過。截圖看過橫式和側邊欄（淺色）。
- **WPT**：`navigating-across-documents/` 和 `iframe_sandbox_block_modals-1`，394 項沒有非預期的結果。
- **測試數字**：`shell` 1,395 個過；`browser` 967 個過；`protocol` 164 個、`ui` 114 個都過；四個 crate 的 clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` 過，`browser` 的 fuzz 目標編得過。
- **勾了一律允許之後真的不問就開程式**：也是手動試過（最後一節）。`about:demo` 沒有勾選框（它沒有網站），要用 `localhost` 或 `https:` 的頁面。

### 3c（2026-12-28，macOS，Apple M4）

- **接上了**：`target=_blank`、`noopener` 的連結和視窗不開分頁，在原頁上問；拿得到的 `window.open` 在新分頁上問，處理完就關掉；被封鎖的彈出視窗按了才問；導覽被轉址到外部網址時停下來問。做的時候定的細節在 `details.md` 的「開新視窗」和「轉址」。
- **弄壞程式**（`mutants-3c.toml`）：50 條都抓到（`net`、`browser`、`shell`，五個測試指令）。第一輪 49 條漏了 2 條，都是測試沒寫好：一條只數查了幾次、沒看是哪個網址，一條在事件處理完之前就檢查分頁還在不在。舊的 `mutants-3a.toml`、`3b` 有 17 條跟著改，重跑都抓到；`3a` 有一條說的是舊的行為（不為外部網址開分頁），拿掉了。
- **舊的測試找到的問題**：`popup_blocker` 的測試發現 `javascript:` 被當成外部網址。那樣 `window.open('javascript:…')` 開的分頁會被關掉，被封鎖時氣泡會列出一個沒有人能開的項目。改成算瀏覽器自己的 scheme。
- **順手對齊的**：DevTools 的 `Network.loadingFailed` 在 `net::ERR_ABORTED` 時帶 `canceled: true`，和 Chrome 一樣，以前一律是 `false`。
- **情境**：新的 `external-protocol-tabs`。`navigate-site` 的伺服器多認得一種檔案，`*.redirect` 的內容是要轉去的網址。
- **`about:demo`** 多一個「in a new tab」，在新分頁上問；`demo-script` 的按鈕清單跟著改。
- **修了一個不穩定的測試**：`site_per_process::oopif_input_fast_path_click_…_multi_process` 失敗一次。它等點擊送出的 `fetch`，但瀏覽器在點擊處理完就收掉，請求可能還沒送出去。把 `fetch` 延後 50 ms 就一定失敗，證實是這個原因。改成同步的請求。
- **從新分頁和轉址真的把程式開起來**：也是手動試過（最後一節）。

### 第 3 階段整段（2026-12-28，macOS，Apple M4）

- `cargo test --workspace`：10,791 個過，1 個失敗，就是上面 `popup_blocker` 找到的問題。改好之後重跑動到的三個 crate：`net` 641 個、`browser` 977 個、`shell` 1,400 個都過。
- clippy（整個 workspace）、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` 過，`browser` 的 fuzz 目標編得過。
- `test.py boundary`：84 個都和預期一樣；`--explore 20` 的 20 個新 seed 都過。
- 情境：名稱有 `external-protocol` 的三份、`javascript-dialogs`、`popup-blocker`、`storage-access`、`link-tabs`、`demo-` 開頭的，共 22 輪都過（`demo-script` 改了清單之後）；前七份加 `--window` 也過。截圖看過（淺色、橫式）。
- WPT（`navigating-across-documents/`、`the-window-object/`、`unsafe-hashes/`、`form-action/`、`fetch/api/redirect/`、`iframe_sandbox_block_modals-1`）：1,514 項，2 項和預期不同，都不是這一階段造成的，沒有改：
  - `redirect-keepalive.https.any.html` 的「[iframe][load] mixed content redirect」預期寫失敗，現在每次都過：預期是 2026-12-11 寫的，混合內容的檢查是 12-20 做的。
  - `javascript-url-global-scope.html` 出錯一次，另外跑四次都過。wptrunner 列出視窗之後、關掉它之前，那個視窗自己關了。machopodriver 這時回 `unknown error`，規範是 `no such window`（wptrunner 會略過後者）：`driver` 的 `close_window` 沒有像 `switch_to_window` 那樣把找不到的分頁換成它。那次的 log 裡，在這之前沒有任何外部網址的請求，所以不是這一階段關掉的。

### 4a（2026-12-28，Windows 11，RX 7900 XTX）

- **接上了**：查名稱（決定 8）和開程式（決定 7）都在 `viz_platform` 的 `scheme_handlers.rs`，`shell` 先確認它登記成 scheme。`about:demo` 多一個 Windows 有的 `ms-settings:` 連結。
- **弄壞程式**（`mutants-4a.toml`，要設 `MACHOPO_WINDOW_TESTS=1`）：7 條都抓到。第一輪只有查名稱的 6 條，漏了 2 條：
  - 沒有名稱的程式：補了測試，轉換名稱的部分拆成自己的函式。
  - 拿掉 `ASSOCF_IS_PROTOCOL`：那台機器上 238 種 scheme 的結果都一樣，測不出差別，從清單拿掉。旗標照 Microsoft 的文件和 Chromium 留著。
- **開程式的測試只開自己的小程式**：確認它從 `system32` 啟動、開不起來時回錯誤。會閃一下 console，所以設了 `MACHOPO_WINDOW_TESTS` 才跑（`test.py scenarios --window` 會設）。測不到的是網址外面的引號（跳脫過的網址裡沒有空白，有沒有都一樣）和先初始化 COM，只靠審查。
- **順便發現**：名稱太長時系統回錯誤，不是截斷。原本的註解寫錯了，改了。
- **測試數字**：`shell` 1,406 個過；`browser` 973 個過、1 個失敗；`viz_platform` 45 個過。
  - 失敗的是 `gpu_process::viz_in_a_gpu_process_draws_a_clients_frames`：好幾套測試同時跑時，Windows 和驅動要超過 2 秒才結束 GPU process。單獨跑 3 次都過，不是這一步造成的。
- **情境**：名稱有 `external-protocol` 的三份、`javascript-dialogs`、`popup-blocker`、`storage-access`、`link-tabs`、`demo-` 開頭的，共 22 輪都過；`--window` 只跑了新加的 `platform`。
- **真的把程式開起來**：手動試過（最後一節）。

### 接到新的 `main`（2026-12-30，Windows 11，RX 7900 XTX）

第 1 到 4a 步的 8 個 commit 從 `7d6611a2b` 移到 `5ad991d8a`（中間 119 個 commit：WebGL、Resource Timing、權限和剪貼簿、繪圖的小件）。

- **衝突 22 個檔案**，多半是兩邊在同一處各加一段，都留下。要照新的 `main` 改寫的三處：
  - Storage Access 的回答現在會告訴其他 frame 權限變了，合併後的氣泡照著呼叫（`dismiss_storage_access_prompt`、`decide_storage_access`）。
  - 開「Paste」選單時收掉氣泡，改用這份的 `dismiss_bubble`。
  - `Clipboard::write` 會回報有沒有寫進去，測試用的三份剪貼簿跟著改。改在加進它們的 commit 裡。
- **「Paste」選單和對話框不會同時出現**：兩個都蓋在頁面上，也都收按鍵，兩條 branch 各自看不到對方。原本擔心網頁先叫出「Paste」再 `confirm()`，使用者要給對話框的按鍵會把剪貼簿交出去。查過不會：對話框拿走焦點，頁面失去焦點時等著的讀取就被拒絕。沒有改程式，補了測試 `the_menu_is_never_over_a_dialog`。
- **弄壞程式**：`mutants-merge.toml` 的 2 條都抓到。之前的清單沒有重跑，只確認每一條還對得到程式；`mutants-3a.toml` 有一條因為 4a 多了一樣的一行而對到兩處，改成只對到原本那處。
- **測試數字**：整個 workspace 11,873 個過，0 個失敗。clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` 過。
- **情境**：名稱有 `external-protocol` 的三份、`javascript-dialogs`、`popup-blocker`、`storage-access`、`link-tabs`、`clipboard`、`permissions`、`demo-` 開頭的，共 27 輪都過；`external-protocol` 到 `clipboard` 的 8 輪加 `--window` 也過，截圖看過。`demo-script` 第一次失敗：它列的按鈕少了 `main` 上先加的五個，`main` 自己也過不了，補上了。
- **WPT**：`the-iframe-element/`、`unsafe-hashes/`、`form-action/`、`clipboard-apis/`、`navigating-across-documents/`、`the-window-object/` 都和預期一樣；`fetch/api/redirect/` 多過一項，就是第 3 階段記的 `redirect-keepalive`。wdspec 的 `dismiss_alert`、`accept_alert`、`get_alert_text`、`send_alert_text` 都過。
- **`test.py boundary`**：84 個裡 83 個和預期一樣，`--explore 20` 的 20 個新 seed 都過。`filtered-elements` 預期不過、現在會過（3 秒，連跑三次都是）：`main` 的 `6d40951c4` 升級 Vello 之後，小的 filter 快了幾十倍，和這份無關。預期改成過。
- **沒有做的**：移過來之後沒有在 macOS 上編過或跑過；`crates/shell/Cargo.toml` 的 macOS 依賴是兩邊合起來的，要在那裡確認。

### merge 做完的部分之前（2026-12-30，Windows 11，RX 7900 XTX）

10 個 commit 再移到 `549663911`（中間 15 個 commit：CSS 的 `@import`、有內容的元素的百分比高度、Viz 佇列的上限），沒有衝突，程式沒有改。

- **第 4 階段還差 4b 就 merge**，是流程的例外（只有整個階段做完才 merge），使用者決定的：4b 要 Linux 的實機，不知道什麼時候有；介面的翻譯要改同樣的兩個氣泡，等它會讓兩邊都停下來。`main` 上的行為和文件是一致的：Linux 當成沒有程式認得，`docs/limitations.md` 寫了。
- **測試**：整個 workspace 11,980 個過，0 個失敗。clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` 過。
- **情境**：上一節的那些加上 `css-imports` 和名稱有 `iframe` 的，30 輪都過；`external-protocol` 到 `clipboard` 的加 `--window`，7 輪都過，截圖看過兩張。
- **WPT**：上一節的七個目錄加上 `css/css-cascade/`、`css/cssom/`，7,605 項，只有 `redirect-keepalive` 那一項不同（多過的）。wdspec 的四個目錄都過。
- **`test.py boundary`**：84 個都和預期一樣，`--explore 20` 的 20 個新 seed 都過。
- **沒有做的**：還是沒有在 macOS 上編過；CI 只跑 Linux。mutation test 沒有重跑，程式和上一次一樣。

### 手動試：macOS 上真的把程式開起來（2026-12-28，Apple M4）

使用者在真的視窗裡試，五步都和預期一樣，沒有改程式。用的是另外一份 profile（`--user-data-dir`）。前三步在 `about:demo#ask-alert`；後兩步要有網站，用本機一個小 server 的頁面（`http://localhost:8276/`）。

| 做什麼 | 結果 |
| --- | --- |
| 點「A mailto: link」 | 不問，「郵件」直接打開 |
| 點「a facetime: one」 | 先問，卡片沒有勾選框；按「Cancel」不開，按「Open FaceTime」才開 |
| 按「in a new tab」 | 在新分頁上問；按「Cancel」或「Open FaceTime」之後，新分頁都關掉 |
| `localhost` 的 `facetime:` 連結，勾「Always allow」 | 第一次問，第二次不問就開；從網址列的氣泡收回之後又會問 |
| 連結到 `http://127.0.0.1:8276/sign-in`，它 302 到 `facetime:` | 頁面留在 `localhost`，卡片寫的是 `127.0.0.1`；按「Open FaceTime」就開。在新分頁裡的一樣，按「Cancel」之後分頁關掉 |

machopo 的紀錄也對得上：`facetime:` 一共交給系統 5 次，按「Cancel」的都沒有。

### 手動試：Windows 上真的把程式開起來（2026-12-28，Windows 11）

使用者在真的視窗裡試，七步都和預期一樣，沒有改程式。用的是另外一份 profile。前三步在 `about:demo#ask-alert`；後四步用本機一個小 server 的頁面（`http://localhost:8276/`）。

| 做什麼 | 結果 |
| --- | --- |
| 點「A mailto: link」 | 不問，Outlook 直接打開 |
| 點「an ms-settings: one」 | 先問；按「Cancel」不開，按「Open」才打開 Windows 的設定 |
| 按「in a new tab」 | 在新分頁上問，回答之後新分頁關掉 |
| `localhost` 的 `ms-settings:` 連結，勾「Always allow」 | 第一次問，第二次不問就開；從網址列的氣泡收回之後又會問 |
| 連結到 `http://127.0.0.1:8276/sign-in`，它 302 到 `ms-settings:` | 頁面留在 `localhost`，卡片寫的是 `127.0.0.1`；按「Open」才開 |
| 同一個連結開在新分頁 | 在新分頁上問，回答之後新分頁關掉 |
| `slack:` 連結，那台機器沒有裝 | 不問，只寫 console |

machopo 的紀錄也對得上，沒有警告或錯誤。

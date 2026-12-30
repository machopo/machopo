# RFC 0276 的進度：`alert`、`confirm`、`prompt` 和交給系統開的網址

開始日期：2026-12-27
完成日期：2026-12-31（macOS，M4；Windows 11，i9-13900K、RX 7900 XTX；Fedora 45，Ryzen AI 9 HX 370）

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
| 4b. 外部網址的 Linux | ✅ | 2026-12-31 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 元件 | 標題、關閉鈕、分隔線、按鈕、勾選框、文字框：樣子、點擊、兩種平台的按鍵、剪貼簿、輸入法、捲動、換行 | `cargo test -p ui controls::` |
| | `Tab` 在對話框裡走訪：順序、繞回去、隱藏的、巢狀的、沒有地方停、帶修飾鍵的 | `cargo test -p ui tab` |
| | 文字斷行：字和字之間、字裡面、`\n`、從右邊開始的 | `cargo test -p ui`（`text::`、`paragraph::`） |
| | 顏色在兩種主題都看得清楚 | `cargo test -p shell --lib theme` |
| | 三個氣泡共用的外框、位置、圖示按鈕；網址列改用共用的編輯之後和以前一樣 | `cargo test -p shell --lib -- bubble omnibox`；`python3 scripts/test.py scenarios popup-blocker storage-access navigation tabs oopif-focus-and-tab sidebar-collapse` |
| 對話框 | 三個方法：問什麼、回什麼、參數、上限、sandbox、頁面正在離開、沒有 frame、microtask | `cargo test -p dom_js --test it simple_dialogs`；`cargo test -p protocol` |
| | Browser 的規則：背景、切換分頁、DevTools、iframe、每一種關掉、全螢幕、輸入、選單、延後 commit | `cargo test -p browser --test it javascript_dialogs`；`cargo test -p browser --lib dialog` |
| | 被攻破的 renderer 開不了別人的對話框，也不會因為別人的關掉而被放行 | `cargo test -p browser --test it authorization` |
| | 停在對話框裡不算沒有回應 | `cargo test -p browser --lib hang_monitor`；`cargo test -p browser --test it javascript_dialogs` |
| | 卡片：標題的每一種、訊息截到 24 行、位置、窄的和矮的視窗、按鈕和鍵盤、焦點、換下一個、疊放順序、輸入法 | `cargo test -p shell --lib dialog`；`cargo test -p shell --test it browser_view::` |
| | 使用者看到的整條路 | `python3 scripts/test.py scenarios javascript-dialogs`；加 `--window` 是真的視窗 |
| | sandbox 沒有 `allow-modals` 的 iframe 不開對話框 | `python3 scripts/test.py wpt html/semantics/embedded-content/the-iframe-element/iframe_sandbox_block_modals-1.html`（`-2`、`-3` 一樣；`-4` 測的是 `print()`，還沒有） |
| 自動化 | CDP：誰聽得到、每一種回答、先回答的算、沒有人聽時取消、別的分頁和別的 process 的 iframe 的 session | `cargo test -p shell --test it javascript_dialogs::`；`cargo test -p protocol --test it automation` |
| | CDP 的對話框和 Chrome 一樣 | `python3 scripts/test.py cdp dialogs` |
| | machopodriver 的 `unhandledPromptBehavior`、指令進行中出現的對話框、四個對話框指令 | `cargo test -p shell --test it webdriver::a_`；`cargo test -p driver`；`python3 scripts/test.py wdspec webdriver/tests/classic/accept_alert`（`dismiss_alert`、`get_alert_text`、`send_alert_text`，和每個目錄的 `user_prompts.py`） |
| | 情境的 `wait-dialog`、`click-dialog` | `cargo test -p shell --lib -- automation:: scenario::` |
| 外部網址 | 檢查：擋單、CSP、sandbox、防洪、有沒有程式、一次一張卡片，和 console 的文字 | `cargo test -p browser --lib external_protocol`；`cargo test -p browser --test it external_protocols` |
| | 卡片：寫什麼、預設是 Cancel、剛出現時不收點擊、和網頁自己的對話框誰在上面 | `cargo test -p shell --lib -- dialog input_event`；`cargo test -p shell --test it browser_view::` |
| | 記住和收回：誰能記、只有按了開啟才記、寫進磁碟再讀回來、這一頁列出哪些 | `cargo test -p browser --test it external_protocols` |
| | 開新視窗：不開分頁的每一種、被封鎖的彈出視窗、什麼時候算空的 | `cargo test -p browser --test it external_protocols`；`cargo test -p shell --test it browser_view::a_` |
| | 轉址：只有導覽能轉過去、`net` 不會連過去、發起的網站、頁面留在原地、CDP 看到的 | `cargo test -p net --test it redirect`；`cargo test -p shell --test it -- a_request_sent_on a_navigation_with_no_document` |
| | 使用者看到的整條路 | `python3 scripts/test.py scenarios external-protocols external-protocol-permissions external-protocol-tabs`；加 `--window` 是真的視窗 |
| 系統 | 三個平台查得到程式的名稱（只問不開）；自動化的分頁不會碰到系統 | `cargo test -p shell --lib -- external_protocols desktop_entry browser_window`；Windows 另外有 `cargo test -p viz_platform --lib scheme_handlers` |
| | 真的把程式開起來 | 手動，三個平台都做過（最後一節） |

## 做過的檢查

### 弄壞程式

一共 705 條，都抓到：元件和氣泡 153、對話框 202、自動化 98、外部網址 218、Windows 7、Linux 25、移到新的 `main` 時 2。清單做完就刪了，在 git 的歷史裡（`mutants-*.toml`）。

- 第一輪漏掉的多半是少了測試，補上了。有十幾條弄壞的是多餘的程式，那些程式拿掉了。
- **找到的一個真的 bug**：使用者自己要的導覽在對話框開著時會卡住。新頁面在同一個 renderer 時，它停在對話框裡收不到 commit。原本的測試用替身直接回答「已經 commit」，真的 renderer 做不到，所以沒有發現；改好之後加了用真的 renderer 的測試（`the_page_the_user_asked_for_comes_in_over_a_dialog`）。
- 寫測試時也找到兩個：主 renderer 當掉時外部網址的卡片沒有收掉，按了還會開程式；`javascript:` 被當成外部網址。都改了。
- Windows 上拿掉 `ASSOCF_IS_PROTOCOL` 測不出差別（那台機器上 238 種 scheme 的結果都一樣），旗標照 Microsoft 的文件和 Chromium 留著。

### 和以前、和別人比

- **合併兩個氣泡的前後畫的東西一樣**：繪圖指令整份比對，完全相同；網址列的編輯搬進 `ui` 的前後，212 個狀態也是。
- **規則、順序和 console 的文字照 Chromium 的原始碼核對過**；刻意不同的地方和理由在 `details.md`。
- **CDP 和 Chrome 152 比**：剩下 15 處不同，都在 `test.py cdp dialogs` 的清單裡附了理由，11 處是 `hasBrowserHandler`。
- **wdspec**：四個對話框指令的 48 項全部通過；有對話框的另外 763 項裡，659 項從預期失敗變成通過，剩下的 30 項和對話框無關，理由寫在預期檔裡。

### 各平台的測試

| 平台和日期 | 整個 workspace | 其他 |
| --- | --- | --- |
| macOS，2026-12-27 到 28（第 1 到 3 階段各跑一次） | 10,791 個過 | 情境和加 `--window` 的都過；`test.py boundary` 的 84 個都和預期一樣，`--explore 20` 都過 |
| Windows 11，2026-12-30（移到新的 `main` 兩次） | 11,980 個過 | 情境 30 輪、加 `--window` 7 輪都過；`test.py boundary` 同上；WPT 7,605 項只多過一項；wdspec 的四個目錄都過 |
| Fedora 45，2026-12-31（第 4 階段做完） | 12,030 個過 | 情境 24 輪、加 `--window` 7 輪都過；沒有跑 `test.py boundary` 和 WPT，這一步沒有動到 renderer 和 Browser 之間的東西 |

- 三台都跑過 clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check`。
- **移到新的 `main` 之後沒有在 macOS 上編過**（2026-12-30 起）。只有 macOS 才編的部分沒有跟著改，下次在 macOS 上時確認。

### 找到的不穩定的測試

都修了，原因各不相同：

- 情境切走分頁就馬上切回來，機器忙時頁面的 `confirm` 還沒到 Browser。改成由後面的頁面說「繼續了」才切回去。
- 點了欄位之後等頁面寫 `ready`，但那是載入時就有的字；等點擊送出的 `fetch`，但瀏覽器先收掉了；讀記錄時「放開」還沒到。都改成等真的會發生的事。
- iframe 在對話框關掉後送的 `postMessage` 可能跟著舊文件不見：訊息本來就是送出者的一個 task，不是程式錯，測試不再看它。
- **macOS 上 `target/debug/deps` 有幾十萬個檔案時，第一次驗證憑證和第一次解影片要好幾秒**（`CFBundleGetMainBundle` 會列出執行檔所在的目錄），整套一起跑就超過期限。`cargo clean` 之後就好。

### 看到但和這份無關、沒有修的

- `content-security-policy/inheritance/inheritance-from-initiator.sub.html?scheme=blob` 有時候 5 項失敗：頁面剛用 `<meta>` 加 CSP 就建 blob 網址時，`RegisterBlobUrl` 在 IO thread 查到的是還沒有那條 CSP 的 policy（照程式看的，沒有寫測試證實）。
- `content-security-policy/inheritance/history.sub.html` 逾時：幾個彈出視窗共用的跨站 renderer 因為 `UnknownLocalRoot` 被結束，頁面沒有做錯什麼。
- `the-dialog-element/inertness-with-modal-dialogs-and-iframes.html` 7 項失敗：`showModal()` 打開之後，選取它裡面的文字，`toString()` 是空字串。
- `javascript-url-global-scope.html` 偶爾出錯：`driver` 的 `close_window` 在視窗自己關掉之後回 `unknown error`，規範是 `no such window`。

### 手動試：真的把程式開起來

使用者在真的視窗裡試，用另外一份 profile（`--user-data-dir`）。前三步在 `about:demo#ask-alert`；其他的要有網站，用本機一個小 server 的頁面（`http://localhost:8276/`）。

| 做什麼 | macOS（2026-12-28） | Windows 11（2026-12-28） | Fedora 45，GNOME（2026-12-31） |
| --- | --- | --- | --- |
| `mailto:` 連結 | 不問，「郵件」直接打開 | 不問，Outlook 直接打開 | 那台沒有裝郵件程式 |
| 那台機器有的 scheme：`facetime:`、`ms-settings:`、`help:` | 先問；按「Cancel」不開，按「Open FaceTime」才開 | 先問；按「Cancel」不開，按「Open」才開 | 先問；按「Cancel」不開，按「Open」才開 |
| 在新分頁上問 | 按「Cancel」或「Open」之後新分頁都關掉 | 一樣 | 按「Open」之後新分頁關掉；按「Cancel」的由情境守住 |
| `localhost` 的連結，勾「Always allow」 | 第一次問，第二次不問就開；從網址列的氣泡收回之後又會問 | 一樣 | 一樣 |
| 連結到 `http://127.0.0.1:8276/sign-in`，它 302 到那個 scheme | 頁面留在 `localhost`，卡片寫的是 `127.0.0.1` | 一樣 | 一樣 |
| `slack:` 連結，沒有裝 | 沒有試 | 不問，只寫 console | 不問，只寫 console |

- 每一步都和預期一樣，沒有因此改程式；machopo 的紀錄也對得上，沒有開程式失敗的警告。
- Linux 上另外用 `appstream:` 開了「軟體」。開起來的視窗都跳到最前面。

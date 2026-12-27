# RFC 0276 的進度：`alert`、`confirm`、`prompt` 和交給系統開的網址

開始日期：2026-12-27

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a. 兩個氣泡重複的元件併進 `ui` | ✅ | 2026-12-27 |
| 1b. `ui` 的文字框、按鈕、勾選框，和用 `Tab` 走訪焦點 | ✅ | 2026-12-27 |
| 1c. 三個方法、同步的訊息、Browser 的規則、hang monitor | ✅ | 2026-12-27 |
| 1d. 對話框的卡片，情境，整段的檢查 | ✅ | 2026-12-27 |
| 2. 自動化和 WebDriver | | |
| 3. 外部網址（先接 macOS） | | |
| 4. 外部網址的 Windows 和 Linux | | |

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
| 卡片：標題的每一種、訊息截到 24 行、位置、窄的和矮的視窗、按鈕和鍵盤、焦點、換下一個對話框 | `cargo test -p shell --lib javascript_dialog` |
| 接進視窗：疊放順序、點擊、輸入法、網址列、切分頁、選單、側邊欄和氣泡在上面、每一種開分頁的方法、自動化時不顯示 | `cargo test -p shell --test it browser_view::`；`cargo test -p shell --lib browser_window` |
| 使用者看到的整條路：三個對話框的滑鼠和鍵盤、切分頁、背景的、導覽、關分頁、兩種版面 | `python3 scripts/test.py scenarios javascript-dialogs`；加 `--window` 是真的視窗 |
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
- **一個測試整套一起跑時失敗**：`browser` 的 `a_renderers_video_is_decoded_in_the_gpu_process`，單獨跑六次都過，同時只跑 4 個或 8 個測試也過。它用真的顯示卡解碼，VideoToolbox 10 秒內沒交出畫面就當成解碼器沒了（`viz` 的 `video_toolbox_video_decoder.rs` 的 `NEVER`）。和這一步無關：同一天稍早整套是過的，後來拿開始做這份 RFC 之前編的測試執行檔跑三次，也是同一個失敗。為什麼那時解碼變慢還不知道。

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

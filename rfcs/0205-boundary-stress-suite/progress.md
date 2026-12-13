# RFC 0205 的進度：process 邊界的壓力測試和基準

開始日期：2026-12-13

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a renderer 結束的原因：`Target.targetCrashed` 帶上 `status`、`errorCode` 和壞訊息的理由，跨網站 iframe 的 target 也送 | ✅ | 2026-12-13 |
| 1b 套件：`scripts/` 底下的 `boundary/`、`test.py boundary`、情境的格式、伺服器、量記憶體和看門狗、預期的比對、第一個情境 | ✅ | 2026-12-13 |
| 1c 盤點的情境：RFC 0203 `details.md` 裡標「測」的情況，各平台的預期 | ✅ | 2026-12-13 |
| 1d 什麼時候跑：`docs/testing.md`、testing 的 skill、`docs/test-gaps.md` | ✅ | 2026-12-13 |
| 2 熱路徑的清單和計數 | | |
| 3 fuzz 的對端和假的 renderer | | |
| 4 Browser 的 fuzzer 上 CI | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 分頁的 renderer 當掉：`targetCrashed` 的 `status` 是 `"crashed"`，`errorCode` 是 SIGABRT 的 wait status（Windows 是 abort 的結束碼），沒有 `badMessageReason` | `cargo test -p shell --test it -- automation_pipe::discovery_tells_of_the_tabs` |
| 跨網站 iframe 的 renderer 被外面 kill：iframe 的 target 先收到 `targetCrashed`（`"killed"`，`errorCode` 9，Windows 是 1），再收到 `targetDestroyed`，分頁照常；iframe 的文件回到上層的 renderer 而不再是 target 時只有 `targetDestroyed` | `cargo test -p shell --test it -- automation_pipe::a_frames_renderer_that_goes` |
| Browser 因為壞訊息結束 renderer 時記下理由，已經在結束中的不改 | `cargo test -p browser --lib -- site_instance::tests::a_renderer_killed`；`cargo test -p browser --test it -- renderer_process::a_process_that_sends` |
| 結束碼和 signal 照 Chromium 的 `GetTerminationStatus` 對應到 `status`（POSIX、Windows 的表），用完記憶體的是 `"oom"`，Browser 的 thread 的 renderer 因為壞訊息結束的是 `"killed"` | `cargo test -p shell --lib -- automation_session::tests` |
| `badMessageReason` 只在有理由時出現 | `cargo test -p protocol --test it` |
| 情境的格式、預期的比對（一樣、意外的失敗、意外的通過，多一種失敗也算）、標籤、記憶體的增長、伺服器（只給 `pages/` 底下的檔案、產生的 body、速度、停住、上傳的計數）、讀 process 的記憶體和開著的檔案 | `python3 scripts/boundary/boundary_test.py` |
| 套件跑得起來，情境照預期：什麼都不搬的頁面通過；200 MiB 的 `<img>` 檢查不結束、Browser 長太多；在 Chrome 上兩個都通過，報告裡 machopo 的並排 | `python3 scripts/test.py boundary`；`python3 scripts/test.py boundary --browser chrome` |
| 預期寫錯時報出來：少寫一種失敗是意外的失敗，寫了失敗卻通過是意外的通過，`test.py` 不是 0 | 手動改情境的 `[expected]` 再跑 `test.py boundary`（下面「做過的檢查」） |
| `details.md` 裡標「測」的每一列有情境（沒做的寫了原因），machopo 上照預期，預期的失敗指到寫了這個行為的 `docs/limitations.md` 的節 | `python3 scripts/test.py boundary`；對應表和沒做的在下面 1c 的一段 |
| 同樣的情境在 Chrome 上都通過 | `python3 scripts/test.py boundary --browser chrome` |
| 什麼時候跑、為什麼不在 CI 上寫在 `docs/testing.md`、testing 的 skill 和 `docs/test-gaps.md` | `python3 scripts/sanity.py docs`；讀那三處 |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 1a renderer 結束的原因（2026-12-13，Fedora 45）

- **讀了 Chromium main 的原始碼再定對應**（`kill_posix.cc`、`kill_win.cc`、`kill.h`、`target_handler.cc`、`render_frame_devtools_agent_host.cc`）：草稿以為非 0 的結束碼一律是 `"abnormal"`，那只是 POSIX 的；Windows 上沒有點名的結束碼都是 `"crashed"`。Chromium 的 `errorCode` 在 POSIX 上是 `waitpid` 的原始 status，不是 signal 的號碼。和 Chrome 不同的四處寫在「已決定的事項」第 2 條。
- **新的測試**：`browser` 一個單元測試（`a_renderer_killed_for_a_bad_message_keeps_why`），`renderer_process::a_process_that_sends_what_no_renderer_does_is_killed` 加上理由的斷言；`shell` 三個單元測試（POSIX、Windows 的對應，壞訊息的理由）和一個整合測試（`a_frames_renderer_that_goes_is_told_of_with_how`），`discovery_tells_of_the_tabs` 加上 `status` 和 `errorCode` 的斷言；`protocol` 的往返測試加上新欄位，和「沒有理由時不帶這個欄位」。
- **mutation test**（`mutate-1a.toml`）：21 條全部抓到。弄壞的有：
  - `browser`：記理由的地方（`kill_for_bad_message` 不記、已經在結束中的照樣蓋過去、`kill_renderer` 和 `received_bad_message_from` 改回不帶理由的 `kill`）；frame 記下結束的資訊（main frame 的、子 frame 的）；`crashed_info` 和 `frame_crashed_info` 對沒當掉的也回答。
  - `shell`：對應表的每一類（SIGKILL、結束碼 0、兩種 `"oom"`、`TerminateProcess` 的 1、Windows 的 7012）、`errorCode`、thread 的 renderer、理由沒送、分頁的和 frame 的 `targetCrashed` 沒帶資訊或沒送。
  - `protocol`：欄位的名字、讀的一側。

  有幾條改 `browser` 的整合測試只花 5 秒，所以手動套了一條（子 frame 不記結束的資訊），確認是重新編譯之後因為 `"crashed"` 不等於 `"killed"` 而失敗，不是假的「抓到」。
- **量測工具的測試**（動到 CDP，照 `machopo-benchmarks` 的 skill）：`blink_perf_test.py`、`census_test.py` 通過。`raster_test.py` 的兩個（`test_a_page_scrolled_and_resized`、`test_a_renderer_in_a_process_of_its_own`：scroll 階段沒有畫出 frame），和 `speedometer_test.py` 的 `test_the_probe_posts_what_machopo_lacks`（`atRules` 的預期還有 `"nesting"`，CSS nesting 已經支援了）失敗；在不含這次改動的 `main`（`9cfa15c9`）上，用另一個 worktree 和它自己的 `target/` 跑，也一樣失敗（raster 的一個失敗在另一個斷言：raster thread 是 3 個不是 2 個），所以和這一步無關，這份不處理。
- **WPT**：動到 automation pipe，跑了 `html/semantics/document-metadata/the-link-element`，整條路正常；`document-without-browsing-context.html` 的兩個子測試意外通過（DOM 和 stylesheet 的行為，和這一步無關，`.ini` 沒跟上），這份不處理。
- **跑過的檢查**：`cargo test -p browser -p protocol -p shell` 全部通過（`shell` 的整合測試 1013 個、`browser` 的 362 和 181 個）；`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`。

### 1b 套件（2026-12-13，Fedora 45，24 核、62 GiB）

- **原型**：`scripts/boundary/` 的 `suite.py`（格式、預期、標籤）、`server.py`（從盤點的 `probe4.py` 長出來：兩個網站、產生的 body、速度、停住、上傳的計數，頁面回報檢查和「做完了」）、`processes.py`（三個平台的記憶體、峰值、開著的檔案，Linux 的 systemd scope 和 Windows 的 job 當硬上限）、`run.py`（一個情境）、`boundary.py`（整套、報告、結果的 JSON）；`tests/boundary/` 的 `README.md`、`harness.js` 和兩個情境；`test.py boundary`。
- **情境**：
  - `nothing`（什麼都不搬）：Browser 每次長 31～33 MiB（跑了六次），128 MiB 的門檻有 4 倍的空間；Chrome 不是 renderer 的 process 加起來長 60 MiB 上下。
  - `image-over-a-message`（200 MiB 的 `<img>`）：Browser 長 703～710 MiB（body 的 3.5 倍，`docs/limitations.md` 的「網路」寫的），`load` 和 `error` 30 秒都沒有；Chrome 長約 70 MiB、`error` 立刻觸發。預期記成「檢查沒結束、Browser 長太多」。
- **看門狗**：臨時的 2 GiB `<img>`，Browser 在 2.1 秒時已經 6525 MiB，看門狗結束它，標成 `watchdog`；沒有留下 process。一秒取樣一次在這種速度下只差一點就來不及，所以 Linux 上的 10 GiB 硬上限是必要的（確認過 `systemd-run --scope` 讓 machopo 保持同一個 pid、fd 3 和 4 傳得下去）。
- **renderer 不在了**：臨時的頁面，跑到一半從外面 `kill -KILL` 分頁的 renderer：標成 `renderer-gone:page:killed`（`errorCode` 9），頁面的檢查停在 pending、沒做完。
- **預期寫錯時**：把 `image-over-a-message` 的預期少寫一種失敗、`nothing` 寫成預期 `browser-memory`：報出「意外的失敗」「意外的通過」，`test.py` 結束碼 1。
- **找到的事**：Linux 的 `VmHWM` 比 `VmRSS` 晚一點更新（差了 360 KB），峰值可能比剛讀到的現在的記憶體小；對 128 MiB 的門檻沒有影響，測試裡留了誤差。
- **mutation test**（`mutate-1b.toml`）：39 條全部抓到（`suite.py` 27 條、`server.py` 9 條、`processes.py` 3 條）。第一次沒抓到三條，補了測試：預期設定的上限拿常數和自己比（改成寫 128）；標籤的順序只用兩個標籤時一半的機率剛好排好（改成六個）；現在的記憶體和峰值分不出來（加了「長了再放掉」的測試）。`run.py` 和 `boundary.py` 要開瀏覽器，由上面實際跑的幾次確認。
- **跑過的檢查**：`boundary_test.py` 24 個測試通過；`sanity.py` 的 `docs`、`tests`、`unsafe`、`deps`、`spans`、`boundary`、`numerics`。

### 1c 盤點的情境（2026-12-13，Fedora 45，ci build 和 Chrome for Testing）

- **怎麼列的**：RFC 0203 `details.md` 標「測」的每一列（各節的表、「查過沒問題的」、Viz 的「測過正常的」、交錯的實測），每一列一個情境或併進一個情境的一項檢查。每個情境先在 machopo 上跑，照量到的定預期，再在 Chrome 上跑：Chrome 不過的，先看是不是頁面對 Chrome 不公平（是的話改頁面），再看是不是 Chrome 本身就用得比較多（是的話照 Chrome 量到的數字放寬那個情境的上限，寫在情境的註解裡）。61 個情境，machopo 上 20 個通過、39 個照預期失敗（每個都指到 `docs/limitations.md` 的一節，核對過那一節寫了這個行為）、2 個 intermittent，Chrome 上全部通過。
- **對應**：

  | `details.md` 的列 | 情境 | machopo |
  | --- | --- | --- |
  | 一則訊息的上限：`<img>`、`<script>`、上傳（window 和 worker）、同步 XHR（main thread 和 worker）、`fetch(blob:)`、對跨網站 iframe `postMessage`、經過 port 送 200 MiB、IndexedDB `put` | `image-`、`script-`、`upload-`、`sync-xhr-`、`worker-sync-xhr-`、`blob-fetch-`、`post-message-`、`port-message-over-a-message`、`indexeddb-put-over-a-message` | 照「網路」；IndexedDB 通過（見下面的更正） |
  | 一則超過 64 MiB 的 port 訊息經過 Browser | `port-message-through-the-browser` | 照「事件」 |
  | 同時排著的大訊息：`<img>`、`BroadcastChannel`（別的分頁、同一個 renderer）、blob URL、port、`postMessage`、canvas、上傳 | `images-at-once`、`broadcast-to-another-tab`、`broadcast-in-one-renderer`、`object-urls-at-once`、`port-messages-past-the-limit`、`port-messages-queued`、`post-messages-at-once`、`canvases-every-frame`、`uploads-at-once` | 照「隔離」「事件」「網路」；同一個 renderer 的 broadcast 通過 |
  | Browser 替伺服器留的資料：`<script>`、同步 XHR、`<img>`、worker 的 script、沒讀的 `fetch()`、gzip、WebSocket（停住、不讀）、超大的 header | `script-stalled`、`worker-scripts-stalled`、`fetches-unread`、`script-gzip`、`websocket-messages-stalled`、`websocket-messages-unread`、`huge-header`（同步 XHR 和 `<img>` 由上一列的情境量到） | 照「網路」；沒讀的 `fetch()`、header 通過 |
  | 取消的載入：離開頁面、移除元素、`fetch()` 和 XHR 中止 | `script-left-behind`、`image-removed`、`loads-aborted` | 照「網路」；中止的通過 |
  | 頁面決定的大小：URL、`history.state`、`localStorage`、`window.name`、標題、storage 的配額、cookie | `long-hash`、`history-states`、`local-storage-churn`、`long-window-name`、`long-title`、`storage-quota`、`many-cookies` | 照「隔離」；後三個通過 |
  | 連線：不回應的伺服器、10,000 個小請求、不讀的回應 | `fetches-to-a-silent-server`、`small-fetches-at-once`、`fetches-unread-at-once` | 照「網路」 |
  | 壞訊息：referrer（`pushState`、`location.hash`）、render pass、frame 的名字 | `long-url-referrer`、`long-hash-referrer`、`render-passes`、`long-frame-name` | 照「隔離」 |
  | 交錯：frame 快速建立和移除（自己導覽、不導覽）、worker 的 WebSocket、各種物件 | `frame-churn`、`frame-churn-quiet`、`srcdoc-frame-removed`、`websocket-workers-churn`、`object-churn` | 照「隔離」；不導覽的、物件的通過 |
  | 隔離：`history.state` 轉址到別的網站、兩個網站的 IndexedDB transaction | `history-state-after-a-redirect`、`indexeddb-transactions-in-two-sites` | 照「隔離」 |
  | 查過正常的：port（收的一方忙、不讀）、跨 process 的 `postMessage`（收的一方忙）、transfer 的 stream（讀、不讀）、shared worker、別的分頁的 `storage` 事件、一個 task 裡 1,400 個 WebSocket、Viz 的七種 | `port-messages-to-a-busy-frame`、`port-messages-unread`、`post-messages-to-a-busy-frame`、`stream-to-another-renderer`、`-unread`、`shared-worker-messages`、`storage-events-to-another-tab`、`websockets-in-one-task`、`compositor-heavy` | 通過 |
  | Viz：1,500 個有 `filter` 和 `opacity` 的元素 | `filtered-elements` | 照「Compositor、layer 和 input」（見下面的更正） |

- **沒有做成情境的**：
  - 137 MiB 的 canvas：那一則給 Viz 的訊息被丟掉，頁面照常跑，只有一行 log；沒有標籤看得到。
  - Browser 的 fd 上限設成 1,024：要替 Browser 設 rlimit，套件沒有這個設定；3,000 條連線那一列由 `browser-files` 看到。
  - renderer 被殺時 Browser 關掉它的連線：沒有標籤看得到 Browser 留著的連線，兩秒內的記憶體也說不準。
  - 伺服器停住之後約 60 秒的閒置逾時：一個情境要跑一分鐘以上，看的是逾時，不是邊界。
  - 100 MiB 的 `location.hash`：幾秒內合計超過 8 GiB，只會量到看門狗；16 MiB 那一列已經量到同一件事。
  - `importScripts`（和 worker 的主 script 同一條路，由 `worker-scripts-stalled` 量到）、非同步 XHR 在 renderer 裡累積（不是 Browser 的）、2,100 個檔案的表單（`<input type=file>` 沒有檔案，盤點時也沒跑成）、只有「推」「讀」的列。
- **RFC 0203 的三個更正**（改了 `details.md` 那幾列，寫明是這一步重跑的）：
  - IndexedDB `put` 200 MiB：記成「transaction 不結束」是測試頁面的錯（它在 `put()` 之後才設 handler，`put()` 當場丟出 `QuotaExceededError` 就沒設上）。`docs/limitations.md` 的「網路」拿掉那一句。
  - 「iframe 裡的頁面不自己導覽，8 種變化都正常」：「把跨網站的 iframe 改成 `srcdoc` 再移除」那一種 11 次裡 2 次被殺（`DetachUnknownFrame`），1,000 個時 4 次裡 3 次；另外 7 種一直正常。拆成 `srcdoc-frame-removed`（intermittent），「隔離」(8) 的寫法改成包括這一種。
  - 「1,500 個有 `filter` 和 `opacity` 的元素正常」：renderer 沒有被結束，但 5 個畫面 20 秒內畫不完（release build 也一樣）。量了 100、300、600、1,000 個：1.6、3.6、7.2、12.0 秒，每個元素讓一個畫面多約 2.4 ms；Chrome 1,500 個不到 2 秒。perf 接不上 renderer（sandbox），原因沒查，記進「Compositor、layer 和 input」。
- **找到的事**：
  - 壞訊息結束的 renderer，`status` 有時是 `"normal"`：renderer 看到通道被關，有時在 Browser 的 kill 之前自己先結束。照 Chromium（`ShutdownForBadMessage` 呼叫 `Shutdown(RESULT_CODE_KILLED_BAD_MESSAGE)`，POSIX 的 `Process::TerminateInternal` 收到這個結束碼就立刻送 SIGKILL）改成因為壞訊息結束的一律是 `"killed"`，`errorCode` 照實際的；`automation_session` 的單元測試加了「先自己結束」的情況，`mutate-1a.toml` 換掉一條、加了一條（共 22 條，都抓到）。
  - 轉送大訊息時 Browser 固定多約 100 MiB：port、`postMessage`、shared worker、stream 送幾百 MiB 時 Browser 長 104～184 MiB（Chrome 63～77）；port 的從 40 則加到 80 則、`postMessage` 的從 12 則減到 6 則，長的量都一樣，不跟著內容長，所以不算進限制，那五個情境的上限放寬到 256 MiB。
  - Chrome 的幾個限制會讓頁面自己卡住，改了頁面：同一個 host 6 條連線（大量請求改發到另一個網站，回報才不排在後面；不回應的請求在回報前中止，等一秒讓網路那一側收到）；一個 renderer 等著的請求太多時拒絕新的（10,000 個小請求那一個只看每個都有結束）；session history 留 50 筆（`history-states` 只看推得進去）。
  - Chrome 本身就用得比較多的，照它量到的放寬上限：`long-hash`、`long-hash-referrer`（約 130 MiB）、`long-title`、`long-frame-name`（約 320 MiB）、`history-states`（340 MiB）、`fetches-to-a-silent-server`、`small-fetches-at-once`（約 140 MiB）、`indexeddb-transactions-in-two-sites`（336 MiB）、`websocket-workers-churn`（220 MiB）、`object-churn`（105～179 MiB）、`blob-fetch-over-a-message`（270 MiB）、`broadcast-in-one-renderer`、`object-urls-at-once`、`canvases-every-frame`。
- **intermittent**（兩個，寫在情境的 `intermittent`）：`images-at-once`（8 個 120 MiB 的 `<img>`，renderer 被結束 4 次裡 3 次，12 個 120 MiB 和 16 個 100 MiB 2 次裡 1 次，24 個 60 MiB 0 次）、`srcdoc-frame-removed`（4 次裡 3 次）。`frame-churn` 8 次都是 `DetachUnknownFrame`、都在 2 秒內，盤點時看到的 `SrcdocOfUnknownFrame` 和 `CommitOfNoNavigation` 沒再出現，預期只寫一種。
- **格式在這一步多的**（1b 定的格式之外）：`browser-files` 標籤和情境的 `files_limit`（Browser 開著的檔案比開始時多的上限，預設 256）；頁面要另一個分頁時報 `tab=`，由套件用 `Target.createTarget` 開（Chrome 擋沒有使用者動作的 `window.open()`）；頁面沒接住的例外記進報告的附註，同樣的合併、記次數；分頁的 renderer 不在之後兩秒就結束這一次（標 `not-done`），不等到逾時；頁面的回報不帶 referrer（URL 很長的頁面一回報就被結束）；`/big` 帶 `Access-Control-Allow-Origin`；情境照名字排序（`a-b` 的檔名排在 `a` 前面）。
- **整套接著跑一次**（machopo 約 8 分鐘，其中一個等到逾時的 60 秒）：61 個裡 60 個照預期。`history-state-after-a-redirect` 沒做完：頁面在 `load` 之前就導覽到下一頁，文件還沒完全載入時的導覽照 HTML 取代目前那一筆，沒有上一筆可以回去；單獨跑時剛好比較慢才過。改成等 `load` 之後再導覽，之後 5 次都照預期。
- **Chrome 整套跑一次**（約 6 分鐘）：61 個裡 60 個通過，`object-churn` 的 Browser 這次長了 179 MiB（單獨跑時 105），照它放寬到 256 MiB。
- **mutation test**（`mutate-1b.toml` 重跑，1b 之後改的部分補上，共 49 條，都抓到）：改了兩條對不上的（情境改成照名字排、算送出量的那一行現在有三處，指到 `/big` 的那一處）；加了十條：`files_limit` 的預設和檢查、`browser-files` 標籤、頁面的例外記次數、分頁的要求、快照帶上例外、`/big` 和 gzip 的 `Access-Control-Allow-Origin`，和兩條要開瀏覽器的（`run.py` 不標 `browser-files`，用 `fetches-to-a-silent-server` 抓到；不替頁面開分頁，用 `storage-events-to-another-tab` 抓到）。`run.py` 的「renderer 不在之後兩秒就結束」沒有做 mutant：拿掉它時一樣標 `not-done`、一樣不問頁面，只是等到逾時、Browser 的記憶體多量了一段時間，現有情境的標籤不變。
- **1d**：什麼時候跑在 1b 時已經寫進 `docs/testing.md`（「測試的種類」）、testing 的 skill 和 `docs/test-gaps.md`（「缺少的工具和檢查」）；這一步補了 Browser 開著的檔案的上限，test-gaps 那一列改成 `ci` profile（原本寫 release）。`tests/boundary/README.md` 的頁面一節補上新的 helper、開分頁和伺服器的路徑（細節指到 `harness.js` 和 `server.py` 的說明）。
- **第 1 階段做完時的檢查**：`cargo test --workspace` 7,271 個通過、2 個 ignored；`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`；`sanity.py` 的 `docs`、`tests`、`unsafe`、`deps`、`spans`、`boundary`、`numerics`；`boundary_test.py` 29 個測試通過。
- **macOS 和 Windows 沒有跑**：預期都是 Linux 上量的，沒有平台的覆寫；第一次在那兩個平台跑時照量到的補。

# RFC 0205 的進度：process 邊界的壓力測試和基準

開始日期：2026-12-13

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a renderer 結束的原因：`Target.targetCrashed` 帶上 `status`、`errorCode` 和壞訊息的理由，跨網站 iframe 的 target 也送 | ✅ | 2026-12-13 |
| 1b 套件：`scripts/` 底下的 `boundary/`、`test.py boundary`、情境的格式、伺服器、量記憶體和看門狗、預期的比對、第一個情境 | ✅ | 2026-12-13 |
| 1c 盤點的情境：RFC 0203 `details.md` 裡標「測」的情況，各平台的預期 | ✅ | 2026-12-13 |
| 1d 什麼時候跑：`docs/testing.md`、testing 的 skill、`docs/test-gaps.md` | ✅ | 2026-12-13 |
| 2a 計數的點：訊息的送和收、交給別的 thread、複製大內容的地方的 trace event（帶訊息的種類），測試裡數兩個 mark 之間的 event 的工具，第一個計數的測試 | ✅ | 2026-12-13 |
| 2b 清單：`docs/hot-paths.md`，每一條路的數字由 2a 量，對照 Chromium 的原始碼 | ✅ | 2026-12-13 |
| 2c 計數的測試：清單裡數得出來的每一列一個，mutation test | ✅ | 2026-12-13 |
| 2d 吞吐量：`bench.py ipc`，基準記在這裡 | ✅ | 2026-12-13 |
| 3a 假的 renderer：同一個 process 裡的 harness（從合法的開頭出發，記下 Browser 給過的 ID）、違反檢查的表，子 process 的 rogue 搬過來 | ✅ | 2026-12-13 |
| 3b 被攻破的對端：照 serde 的定義產生訊息的 `Deserializer`、第二個 fuzz target | ✅ | 2026-12-13 |
| 3c 守規矩的對端：seed 決定的動作清單、三個 seed 的情境、`test.py boundary --explore` | ✅ | 2026-12-13 |
| 4 Browser 的 fuzzer 上 CI：`test.py browser fuzz` 能同時跑、fork 模式、縮語料，`nightly.yml` 的 `browser-fuzz`（由使用者合入）；跑久了才看得到的兩個記憶體增長 | ✅ | 2026-12-13 |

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
| 一則訊息的名字是它的 enum 和 variant（unit、newtype、tuple、struct 四種），不讀它的欄位；包著訊息的 newtype 是那則訊息；不是 enum 的沒有名字 | `cargo test -p protocol --lib -- message_name` |
| span 的 `message` 和 `bytes` 欄位是 slice 名字的一部分，每次 enter 都是；別的欄位、型別不對的不是 | `cargo test -p shell --lib -- trace::tests::a_message_or_a_byte_count_names_a_slice` |
| 數得到每一則訊息的送和收（在哪條 thread）、renderer 的 thread 同步等 Browser、`ipc` 的每一種大的複製：1 KiB 和 1 MiB 的 script、串流的 1 MiB body、worker 的 `fetch()` 和 `importScripts`、`document.cookie`、對別的網站的 iframe `postMessage` 1 MiB、十個畫面、一次按下滑鼠，renderer 是 process 和 thread 兩種都數 | `cargo test -p shell --test it -- hot_paths` |
| `docs/hot-paths.md` 的同步等的表每一列都有計數的測試：`document.cookie` 的讀和寫、`navigator.cookieEnabled`、第一次用 `localStorage`（第二次不問）、`window.open()`、main thread 的同步 XHR、第一次用系統字型的 family（每一次都是同步等、經過哪幾條 thread，再用不問，經過 fallback 拿到的 family 用名字再用也不問）、worker 的 `importScripts`；renderer 留著不再問的拿掉時測試失敗 | `cargo test -p shell --test it -- hot_paths`；`python3 scripts/test.py mutate rfcs/0205-boundary-stress-suite/mutate-2c.toml` |
| `bench.py ipc` 的五個 case 在 machopo（renderer 是 process 和 thread）和 Chrome for Testing 裡都量得出數值；跨過邊界的錯了（body 少一個位元組、script 沒跑、iframe 答錯、讀回來的 cookie 不一樣）時那一次是錯誤，不交出數字，結束碼是 1；報告的比值方向、沒比的 case、`--against` 的報告 | `python3 scripts/bench/ipc/ipc_test.py`；`python3 scripts/test.py mutate rfcs/0205-boundary-stress-suite/mutate-2d.toml` |
| 吞吐量和延遲的基準記下來（machopo 和 Chrome，renderer 是 process 和 thread） | `python3 scripts/bench.py ipc`、`--single-process`；數字在下面 2d 的一段 |
| 假的 renderer：Browser 叫它 commit 的文件它照 renderer 那樣回報，Browser 當成 commit 了；Browser 送它的每一則（同步呼叫的回答也是）裡的 ID 照型別名和欄位名記下來，記一次 | `cargo test -p browser --test it fake_renderer::`；`cargo test -p base --lib -- sequence_manager::answers_no_call_waited_for` |
| 違反檢查的表：每一列照它說的（拒絕和理由、renderer 被結束，或回答了、renderer 留著，再加上之後要成立的）；不對的列一起列出來，表在該失敗的時候失敗；從子 process 搬過來的五種在表裡，子 process 的測試守 process 真的被結束、通道自己拒絕的、Viz 的通道上的 | `cargo test -p browser --test it bad_messages:: renderer_process::`；`mutate-3a.toml`（下面 3a 的一段） |
| 被攻破的對端：訊息照它的型別產生，`RendererHostMsg` 的每一種都做得出來；Browser 給過的 token 和數字大多照型別名和欄位名從表挑（`loader`、`navigation_id`、`area` 在兩個方向的訊息裡名字一樣），網址和 origin 照欄位名挑；只有通道做得出來的不放；巢狀有上限；每個輸入從 commit 了的一頁出發，每一步照做；透過這一頁的 loader 登記的 blob URL 真的登記了 | `cargo test -p browser --test it message_generator:: compromised_renderer_fuzz::`；`mutate-3b.toml`（下面 3b 的一段） |
| 兩個 fuzzer 都跑得起來，沒有失敗 | `python3 scripts/test.py browser fuzz --minutes 2`（下面 3b 的一段） |
| 守規矩的對端：動作清單只由 seed 決定（同一個 seed 每次在同一步附近失敗）；三個 seed 的情境在 machopo 上照預期、在 Chrome 上通過；`--explore N` 跑新的 seed，套件的 seed 記著的失敗不算新的，印出結果不一樣的 seed、做到第幾步和各種結果的個數；情境的 `seed`、伺服器記下的步數 | `python3 scripts/test.py boundary random-actions`、`--browser chrome`、`--explore 20`；`python3 scripts/boundary/boundary_test.py`；`mutate-3c.toml`（下面 3c 的一段） |
| 沒有通道的 renderer 結束時，照通道關掉的那樣放掉它在 partition 裡的東西（BroadcastChannel 的表不再有它、分頁收到 `RendererGone`）；共用的測試伺服器可以不再記請求 | `cargo test -p browser --lib -- render_process_host::tests::a_detached_renderer_ended`；`cargo test -p net --test it -- client::a_server_that_forgets`；`mutate-4.toml` |
| 修好之後 `compromised_renderer` 在一個 process 裡跑 30 分鐘，記憶體不再一直長 | 下面「第 4 階段之前」的一段 |
| `test.py` 跑 fuzzer：先編一次；一個接一個或同時跑（各自的輸出在 `fuzz.log`，跑完印出各自最後一行狀態，失敗時印出結尾）；`--jobs` 是 fork 模式，單一輸入用完記憶體或卡住照樣失敗；失敗時說出這次留下的輸入（之前的、慢的不算）；`--shrink` 失敗了也縮，縮不了算失敗；`browser fuzz` 的選項交到 runner | `python3 scripts/fuzz_runner_test.py`；`mutate-4.toml`（下面 4 的一段） |
| CI 的指令在真的 fuzzer 上跑得起來：兩個同時、`-fork=2`、跑完縮語料 | `python3 scripts/test.py browser fuzz --minutes 1 --jobs 2 --side-by-side --shrink`（下面 4 的一段） |
| `nightly.yml` 的 `browser-fuzz`：讀最新的語料、跑、失敗也存、失敗時上傳輸入和輸出；什麼時候跑寫進 `docs/testing.md` 的「CI」、`docs/test-gaps.md` 和 testing 的 skill | 在 `0205` 上手動開始（下面「4 在 runner 上（2026-12-13，GitHub Actions 的 `ubuntu-24.04`，4 核）」的一段）；`python3 scripts/sanity.py docs` |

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
- **intermittent**（兩個，寫在情境的 `intermittent`）：`images-at-once`（8 個 120 MiB 的 `<img>`，renderer 被結束 4 次裡 3 次，12 個 120 MiB 和 16 個 100 MiB 2 次裡 1 次，24 個 60 MiB 0 次）、`srcdoc-frame-removed`（4 次裡 3 次）。`frame-churn` 8 次都是 `DetachUnknownFrame`、都在 2 秒內，盤點時看到的 `SrcdocOfUnknownFrame` 和 `CommitOfNoNavigation` 沒再出現，預期只寫一種。（第 3 階段結束時 `SrcdocOfUnknownFrame` 7 次裡有 3 次，改成兩種都預期，見下面第 3 階段結束的檢查。）
- **格式在這一步多的**（1b 定的格式之外）：`browser-files` 標籤和情境的 `files_limit`（Browser 開著的檔案比開始時多的上限，預設 256）；頁面要另一個分頁時報 `tab=`，由套件用 `Target.createTarget` 開（Chrome 擋沒有使用者動作的 `window.open()`）；頁面沒接住的例外記進報告的附註，同樣的合併、記次數；分頁的 renderer 不在之後兩秒就結束這一次（標 `not-done`），不等到逾時；頁面的回報不帶 referrer（URL 很長的頁面一回報就被結束）；`/big` 帶 `Access-Control-Allow-Origin`；情境照名字排序（`a-b` 的檔名排在 `a` 前面）。
- **整套接著跑一次**（machopo 約 8 分鐘，其中一個等到逾時的 60 秒）：61 個裡 60 個照預期。`history-state-after-a-redirect` 沒做完：頁面在 `load` 之前就導覽到下一頁，文件還沒完全載入時的導覽照 HTML 取代目前那一筆，沒有上一筆可以回去；單獨跑時剛好比較慢才過。改成等 `load` 之後再導覽，之後 5 次都照預期。
- **Chrome 整套跑一次**（約 6 分鐘）：61 個裡 60 個通過，`object-churn` 的 Browser 這次長了 179 MiB（單獨跑時 105），照它放寬到 256 MiB。
- **mutation test**（`mutate-1b.toml` 重跑，1b 之後改的部分補上，共 49 條，都抓到）：改了兩條對不上的（情境改成照名字排、算送出量的那一行現在有三處，指到 `/big` 的那一處）；加了十條：`files_limit` 的預設和檢查、`browser-files` 標籤、頁面的例外記次數、分頁的要求、快照帶上例外、`/big` 和 gzip 的 `Access-Control-Allow-Origin`，和兩條要開瀏覽器的（`run.py` 不標 `browser-files`，用 `fetches-to-a-silent-server` 抓到；不替頁面開分頁，用 `storage-events-to-another-tab` 抓到）。`run.py` 的「renderer 不在之後兩秒就結束」沒有做 mutant：拿掉它時一樣標 `not-done`、一樣不問頁面，只是等到逾時、Browser 的記憶體多量了一段時間，現有情境的標籤不變。
- **1d**：什麼時候跑在 1b 時已經寫進 `docs/testing.md`（「測試的種類」）、testing 的 skill 和 `docs/test-gaps.md`（「缺少的工具和檢查」）；這一步補了 Browser 開著的檔案的上限，test-gaps 那一列改成 `ci` profile（原本寫 release）。`tests/boundary/README.md` 的頁面一節補上新的 helper、開分頁和伺服器的路徑（細節指到 `harness.js` 和 `server.py` 的說明）。
- **第 1 階段做完時的檢查**：`cargo test --workspace` 7,271 個通過、2 個 ignored；`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`；`sanity.py` 的 `docs`、`tests`、`unsafe`、`deps`、`spans`、`boundary`、`numerics`；`boundary_test.py` 29 個測試通過。
- **macOS 和 Windows 沒有跑**：預期都是 Linux 上量的，沒有平台的覆寫；第一次在那兩個平台跑時照量到的補。

### 2a 計數的點（2026-12-13，Fedora 45）

- **計數的點**：`protocol` 的四個送訊息的地方是 `Send <訊息>`；拿訊息來做事的每一條 thread 是 `Receive <訊息>`（Browser 的 IO thread 的 `IoThreadHost` 和 process 的通道的 `ChannelHost`、UI thread 的 `BrowserView`、Viz 的 thread；renderer 的 IO thread、main thread、compositor thread、worker 的 thread 的兩處：等自己的 script 時和 task 的迴圈）；`sync_call_of` 和 worker 的 `load_with_timeout` 是 `SyncCall`；`ipc` 的 13 處複製是 `ipc::Copy…`（`bytes` 是位元組數）。訊息的名字由 `protocol::message_name` 照 serde 的 variant 讀出來（一個只認 variant 的 `Serializer`，讀到就以錯誤停下，欄位不讀）；`shell` 的 trace layer 把 `message`、`bytes` 兩個欄位接在 slice 的名字後面。renderer 的 IO thread 交給 main thread 和 compositor 的改走新的 `deliver`（不經過 `send`，不然多算一次 `Send`）。
- **做的時候改的設計**：`ipc` 的複製從 event 改成 span（和 `trace_event!` 一樣先看 level，複製花的時間也看得到），「已決定的事項」第 8 條照改了。測試裡的 `shell::headless`（測試用的整條 pipeline）原本也加了 `Receive`，mutation test 發現它從來不在 trace 裡（machopo 的 `--headless` 走的是沒有視窗的 `BrowserView`），拿掉了。
- **計數的工具**（`crates/shell/tests/it/hot_paths.rs`）：讀 Browser 和每個 renderer process 的 trace，數兩個 mark 之間開始的 slice，一種一行（`次數 名字 [thread]`；複製是 `量 單位 名字 [thread]`：照 thread 加起來、取最近的 KiB、MiB 或 tile，1 KiB 以下的不算，每則訊息放進 frame 的那幾十個位元組就不在裡面），和寫死的清單比。和 Chromium 一樣的 Perfetto 的時鐘，Browser 和 renderer 的 trace 在同一條時間線上。
  - **trace 的讀法的 bug**：測試讀 trace 的程式只在 track event 的 packet 往前推 incremental clock，Perfetto 的 SDK 是每個帶時間的 packet 都推（track 的 descriptor 也是），main thread 的 slice 因此早了 0.4～5 ms。改成和 `scripts/bench/common.py` 一樣（它早就這樣讀）。
  - **mark 不準**：`performance.mark` 照規格粗化到 100 µs、加上 jitter，`WebDriverReply` 看起來在 mark 前 22 µs。測試在 mark 和要數的事之間留 5 ms 的空檔；畫面的測試把 mark 對齊到它所在的 `ProxyMain::BeginMainFrame` 的開頭；自動化自己的訊息（`WebDriver…`、`DevTools…`）不算；開始之前等頁面畫好（`drawn`）。
  - **數字會變的地方**：一則帶 body 的訊息的長度跟著 header 差幾個位元組（1243 或 1248），串流的 body 段數看網路一次讀到多少，所以複製比總量不比次數；跨 process 的 `postMessage`，renderer 的第一則大訊息還沒有 region（放在訊息裡），測試先送一則再數第二則；剛加進去的 iframe 的 visual properties 的同步會落在區間裡，setup 等兩個畫面。
- **新的測試**：`protocol` 的 `message_name` 兩個（四種 variant、欄位不讀、newtype、不是 enum 的；協定裡的訊息有名字）；`shell` 的 trace layer 一個（`a_message_or_a_byte_count_names_a_slice`）；`hot_paths` 9 個：1 KiB 和 1 MiB 的 script、串流的 1 MiB body、worker 的 `fetch()` 和 `importScripts`、`document.cookie`、對別的網站的 iframe `postMessage` 1 MiB、十個畫面、一次按下滑鼠，每個都跑 process 和 thread 兩種 renderer。各連跑 3 次以上，數字都一樣。
- **mutation test**（`mutate-2a.toml`，37 條）：第一輪 27 條抓到、5 條沒抓到、5 條編不過（三條 `None` 推不出型別、兩條把 visitor 的呼叫一起拿掉了，修了 mutant）。沒抓到的：headless 的 `Receive`（見上，改成弄壞 `BrowserView` 的）；`put_from` 和 `SharedBuffer::copy_to`（加了跨網站的 `postMessage` 測試）；worker 的 task 迴圈的 `Receive`（`importScripts` 的回答在等的迴圈裡拿，加了 worker 的 `fetch()` 測試）；轉送時放進訊息的兩個複製（池子沒有空的 region 時才走，記進 `docs/test-gaps.md` 的「只靠審查」）；`visit_bytes` 的 span（postcard 從 slice 讀只呼叫 `visit_borrowed_bytes`，記成等價）。補跑之後 37 條裡 34 條抓到。有幾條 6 秒就結束（只重編下游的 crate），手動套了一條（`CompositorSender::send` 不數），確認是少了 `Send CompositorMsg::HandleInputEvent [machopo]` 那一行而失敗。
- **順便守住的**：`docs/test-gaps.md` 的「沒有計數守著的優化」有兩項現在有計數：分頁的「shared image 的像素用完了」的轉告（拿掉 `with_pixels_returned` 時 `ten_frames` 失敗）、compositor 把 tile 直接畫在通道的共用記憶體裡的接線（拿掉時多了 `10 tiles ipc::CopyToRegion [Compositor]`）。那兩項改寫成剩下守不住的部分（headless 的那一處、Viz 寫進 GPU 的那一次）。
- **和 Chromium 不同的地方**（讀原始碼，對照寫在 `docs/hot-paths.md`）：每個畫面重畫的 tile 建一個新的 shared image、放掉舊的（Chromium 的 `ResourcePool` 重複用），用完的像素另外一則訊息（Chromium 跟著 ack）；`BeginFrame` 和輸入事件經過 renderer 的 IO thread（Chromium 的 compositor thread 直接收）；按下滑鼠多一則 `DidReceiveUserActivation`；`document.cookie` 每讀一次都同步等（Chromium 用共用記憶體的版本號跳過）；不串流的 body 複製 3 次（Chromium 2 次）。這些是之後的子 RFC 的材料，這一步只記下來；不是使用者看得到的限制，不寫進 `docs/limitations.md`。
- **量測工具的測試**（動到 `MACHOPO_TRACE`）：`blink_perf_test.py`、`census_test.py` 通過；`raster_test.py` 的兩個、`speedometer_test.py` 的 `test_the_probe_posts_what_machopo_lacks` 失敗，和 1a 記下的一樣，在不含這一步的 `main` 上也失敗。
- **不穩定的測試**：整套跑 `cargo test -p shell` 時 `trace::marks_and_measures_are_chromes_user_timing_events` 失敗過一次（第 120 行，`past` 和第一個 measure 差超過 50 µs），之後整套連跑兩次、單獨跑 5 次、所有核心都忙時跑 15 次都過。它比的兩個時間都是過去的、在 trace 裡是絕對的時間，和這一步改的 incremental clock 的讀法無關；每個時間是頁面的時鐘和 trace 的時鐘各讀一次換算的，兩次讀之間被搶走 CPU 就差得比 50 µs 多。沒有改。
- **`browser` 的 `dom_storage::a_pages_local_storage_lasts_in_the_profiles_folder`**：整個 `browser` 的 binary 跑 7 次失敗 2 次（重開同一個 profile 的資料夾時 `InUse`，占用的是自己）。`docs/test-gaps.md` 已經有這一項（關閉不等背景 thread 放掉鎖的推測），這一步沒有動 profile 和 storage，只把這次重現的次數補進那一列。
- **跑過的檢查**：`cargo test -p protocol -p ipc -p trace_event -p compositor -p viz -p renderer -p browser -p shell` 除了上面那一個都通過（`shell` 的整合測試 1022 個、`browser` 的 362 和 181 個、`renderer` 的 210 個）；這些 crate 的 `cargo clippy --all-targets -- -D warnings`；`cargo fmt --check`；`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`。

### 2c 計數的測試（2026-12-13，Fedora 45）

- **新的測試**（`hot_paths`，每個都跑 process 和 thread 兩種 renderer）：`cookies_enabled`；`a_storage_areas_first_use`（第一次用 `localStorage` 等一次，同一個 task 裡第二次讀不問）；`a_window_opened`（只比等的那幾則：新視窗的導覽在等完之後，它的訊息可能落在 mark 之後）；`a_sync_xhr`（1 KiB）；`a_font_familys_first_use`；`a_cookie_read` 改名 `a_cookie_read_and_written`（寫是一則不等的 `SetCookie`）。`docs/hot-paths.md` 的同步等的表每一列都有測試了。14 個連跑 3 次都過。
- **字型的測試**：用系統的字型（`--test-fonts` 的字型在 renderer 自己裡面，不問 Browser）。次數看機器（這台第一次用 `monospace` 是 24 個 family、23 次字型檔，47 次等），所以不比次數，比的是每一次都是同步等、經過 Browser 的 IO thread、由字型的 thread 回答，此外沒有別的訊息；同一個 generic family 再用不問；先經過泰文的 fallback 拿到的 family，用它的名字再用也不問。名字在測試裡用 `text::SystemFontManager` 問（`shell` 的 dev-dependencies 加了 `text`）。沒有字型的機器（段落的寬是 0）跳過：本來用「沒問到 family」判斷，可是不小心用成測試字型時也會這樣而空過，改成看寬度，並手動把字型換成測試字型，確認測試失敗。
- **mutation test**（`mutate-2c.toml`，4 條）：storage area 不留、family 不留、寫 cookie 之後讀回來（多一次等）、`cookieEnabled` 不問就回答。第一輪 family 那條沒抓到：同一個 generic family 再用走的是 generic 自己的快取（`generics_set`），碰不到 family 的那一層；加了「fallback 拿到、再用名字」那一段之後 4 條都抓到。計數的點本身是 2a 的 mutant；`window.open` 和同步 XHR 兩列數的就是那些點（拿掉 `Send`、`Receive`、`SyncCall` 時這兩個測試也失敗），沒有另外加。
- **更正 Chromium 那一欄**：`navigator.cookieEnabled` 原本寫 Chromium 每次都問 `CookiesEnabledFor`（2a 時讀的是 `CookieJar::CookiesEnabled`，沒有往上看是誰呼叫它）。2d 量的時候 Chrome 讀 50 次加起來不到 0.1 ms，回頭讀 Chrome for Testing 152（`152.0.7977.82` 的 tag）的原始碼：`Navigator::cookieEnabled` 只讀 frame 的 `Settings::GetCookieEnabled()`，不問；`CookiesEnabledFor` 只剩 `Document::CookiesEnabled` 在用。`docs/hot-paths.md` 改了那一列。「和 Chromium 不同的地方」（2a 那一段）多一項：machopo 每讀一次 `cookieEnabled` 都同步等，Chromium 不問；和那幾項一樣，留給之後的子 RFC。

### 2d 吞吐量（2026-12-13，Fedora 45，Ryzen AI 9 HX 370，接電源）

- **工具**（`scripts/bench/ipc/`，`bench.py ipc`）：五個 case 各一頁，每一次在新的瀏覽器裡跑（machopo 的 `perf` profile，Chrome for Testing `152.0.7977.82`，都是 headless，綁在最快的 CPU 上）。頁面先跑 2 次不計時，再跑 10 次、每次計時；兩個瀏覽器輪流各跑 3 次。用法在 `docs/benchmarks.md`。
- **做的時候改的**（「已決定的事項」第 9 條照改了）：
  - 和 Chrome 並列。
  - 小訊息的來回分成兩種。
  - 同步等從 `navigator.cookieEnabled` 改成寫了再讀的 cookie：Chrome 讀 `cookieEnabled` 不問（見 2c 的更正）。Chrome 寫了 cookie 之後讀，`required_committed_writes_` 和共用記憶體的版本都變了，一定要問一次（`CookieJar::IPCNeeded`），兩邊做的事對得上：一則不等的寫，加上一次同步等的讀。
  - 兩邊的 `performance.now()` 都是 0.1 ms 的解析度，每次的大小調到至少十幾 ms：32 MiB 的 body，8 MiB 的 script，32 MiB 的訊息，500 次來回，1,000 次 cookie。
- **核對過的前提**：
  - 兩邊別的網站的 iframe 都在自己的 process：跑著的時候問 `Target.getTargets`，Chrome 有那個 iframe 的 `iframe` target（只有 process 外的 frame 才有），machopo 有兩個 renderer process。
  - 同網站（同一個 process）的 iframe 拿來比（只當參考，工具沒有這個 case；renderer 是 process，2 次）：
    - Chrome：來回 8.6 µs，大訊息 2353 MiB/s。所以 Chrome 慢的是跨 process 的那一段：每次來回多約 74 µs，32 MiB 多約 100 ms（讀的：它的 `postMessage` 經過 Browser 的 UI thread 轉送，2a 的 Chromium 對照）。
    - machopo：來回 9.2 µs，大訊息 3335 MiB/s。跨 process 讓每次來回多約 21 µs，32 MiB 多約 10 ms。
  - `fetch()` 和 cookie 這兩項，machopo 的 network service 是 Browser 裡的一條 thread，Chrome 的是一個自己的 process：同樣是到 network service，Chrome 多跨一次 process。
  - machopo 五項都比 Chrome 快，原因沒有再往下分析（沒有取樣）。
- **基準**（`python3 scripts/bench.py ipc`；machopo 是 `771569b3` 加上這個階段還沒 commit 的改動）。每格是 3 次、每次 10 個值的中位數（95% 區間）；最後一欄是 machopo 的時間 ÷ Chrome 的時間：

  | case | 單位 | machopo（renderer 是 process） | Chrome | 比 | machopo（`--single-process`） | Chrome（同一次） | 比 |
  | --- | --- | --- | --- | --- | --- | --- | --- |
  | `fetch-body` | MiB/s | 2612.3（2442.7–2735.0） | 1720.5（1616.2–1797.8） | 0.66 | 2819.4（2666.7–2935.8） | 1675.4（1592.0–1768.0） | 0.59 |
  | `script` | MiB/s | 987.7（952.4–1012.7） | 557.5（544.2–575.5） | 0.56 | 1066.7（1039.0–1111.1） | 547.9（526.3–555.6） | 0.51 |
  | `frame-round-trip` | µs | 30.2（29.4–31.0） | 82.5（61.2–99.2） | 0.37 | 21.2（20.0–22.0） | 72.0（66.8–93.4） | 0.29 |
  | `cookie-round-trip` | µs | 12.4（12.1–12.5） | 38.1（35.9–39.8） | 0.33 | 8.45（8.10–9.00） | 39.2（36.1–45.3） | 0.22 |
  | `post-message` | MiB/s | 1604.0（1568.6–1616.2） | 288.4（279.0–308.6） | 0.18 | 2935.8（2857.1–3018.9） | 296.4（286.7–311.3） | 0.10 |

  之後的子 RFC 在這台機器上用 `bench.py ipc --against <改之前的 commit>` 對這張表。
- **新的測試**（`scripts/bench/ipc/ipc_test.py`，17 個）：
  - 每個 case 的頁面、iframe、body 和 script 的長度、沒有的路徑。
  - 從頁面送回的拿數值，和報告。
  - 有 case 失敗時結束碼是 1。
  - 用 dev profile 的 machopo（renderer 是 process 和 thread 兩種）和 Chrome 各跑每個 case 一次（小的大小）。
  - 跨過邊界的錯了時那一次是錯誤：body 少一個位元組、script 沒跑、iframe 答錯、讀回來的 cookie 不一樣。
- **mutation test**（`mutate-2d.toml`，17 條）：第一輪 15 條抓到；沒抓到的兩條是讀回來的 cookie 的檢查和結束碼，各補了一個測試，之後 17 條都抓到。
- **不穩定的測試**：第一次跑整套時失敗一次，之後 18 次都過（其中 6 次所有核心都忙）。
  - 原因：測試的訊息只有 256 KiB，machopo 一次大約 0.1 ms，剛好是一格，有時量成 0，速率變成 `Infinity`，送回的 JSON 裡是 `null`，於是被當成錯誤。用 256 KiB 重現了：3 次、共 30 個值，其中一個是 `null`。
  - 修法：測試的大小調到每次 1 ms 以上（body 和 script 1 MiB，訊息 4 MiB），之後 5 次都過。正式的大小每次至少十幾 ms，不會碰到這個問題。
- **量測工具的測試**：`ipc_test.py` 17 個通過（含 Chrome for Testing 的）。這一段沒有動 `MACHOPO_TRACE`、renderer 的啟動和 CDP，其他四個工具的測試沒有重跑（2a 的結果見上）。

### 第 2 階段結束的檢查（2026-12-13，Fedora 45）

- `cargo test --workspace`：68 個 test binary，7288 個通過、2 個 ignored、沒有失敗。`bindings` 的 `gc_platform` 在 log 裡印的兩個 panic 是測試自己讓 worker 和 posted job panic，看 panic 有沒有被接住。
- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 通過。
- `sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 通過。
- `hot_paths` 的 14 個計數測試在整套裡也通過。

### 3a 假的 renderer（2026-12-13，Fedora 45）

- **harness**（`crates/browser/tests/it/fake_renderer.rs`）：`RendererLauncher::Detached` 的分頁，測試替 renderer 送（`WebContents::deliver_from_renderer`，經過 IO thread 那一層的檢查），讀 Browser 送給它的（新的公開的 `WebContents::take_sent_to_renderer`；同步呼叫的回答放在 sequence manager 的另一張表，只有會等的 `sync_wait` 讀得到，所以 `base` 的 `SequenceManager` 加了不等的 `take_replies`，`renderer` 的 `RendererReceiver` 加了 `take_replies_for_testing`），`commit` 照 renderer 那樣回報 Browser 叫它 commit 的文件。Browser 給的 ID 照型別名（16 個位元組的 token 的 newtype，和包著數字的 newtype）和欄位名（數字）記下來，從訊息的 `Serialize` 讀（一個不寫東西的 serializer，和 `protocol::message_name` 同一個手法），協定加的訊息和欄位不用改它；3b 的產生器從這裡挑。現在的位元組 fuzzer 改用它（行為不變，只是 Browser 送的訊息會讀掉、不再堆著），fuzz target 也 include 它（`cargo check` 過）。
- **表**（`crates/browser/tests/it/bad_messages.rs`）：一列是名字、從哪裡送（`At::Start` 分頁剛開、`At::Committed` 文件 commit 之後）、造訊息的函式、預期（`Refused(reason)` 或 `Answered(…)`）、之後還要成立的（`then`）。每一列自己的分頁和 storage，一個測試跑完、一起列出不對的；另一個測試確認表會在該失敗時失敗（別的理由、該回答的被拒絕、`then` 不成立）。整張表 0.1 秒。
- **從子 process 搬過來的五種**：用沒給過的 loader 寫 cookie、沒有 frame 的 storage area（回答 `None`、不結束）、沒有 initiator 的請求、別的網站的 blob URL（之後沒有登記）、別的 renderer 登記過的 blob URL（之後還是那個 renderer 的）。`renderer_process.rs` 拿掉了它們的 role、`rogue_on_commit`、`rogue_answered` 和兩個測試（`a_storage_area_of_no_frame_is_answered`、`a_renderer_registers_no_blob_url_but_its_documents_own`）；留下 `garbage`（通道自己拒絕）、`another's cookies`（process 真的被結束、分頁顯示 renderer 不在了）、frame sink 那幾種（Viz 的通道）和用完記憶體。
- **mutation test**（`mutate-3a.toml`，18 條）：五個檢查（理由換掉、不拒絕、不回答）、Browser 拒絕之後分頁沒有當成 renderer 不在、同步呼叫的回答不讀、`take_replies` 不拿、harness 的 commit 不回報、ID 的記法（重複記兩次、序列不照它的名字、16 個位元組的 tuple 不當 token、tuple 的部分照 tuple 的名字、newtype 裡的照欄位名）、表自己的判斷（任何拒絕都算、拒絕當成回答、不看 `then`）、fuzzer 不數訊息。第一輪 17 條抓到；沒抓到的是「commit 不回報」：測試比的是 `visible_url`，Browser 自己開始的導覽在 commit 之前就顯示它的網址，改比 `last_committed_url` 之後抓到。不拒絕和不回答的那幾條要等到 30 秒的期限才失敗（等條件，不等時間；通過時不等）。
- **跑過的檢查**：`cargo test -p base -p renderer -p browser` 都過（`browser` 的整合測試 364 個）。`browser` 的整合測試另外連跑 8 次，`dom_storage::a_pages_local_storage_lasts_in_the_profiles_folder` 失敗 3 次（`docs/test-gaps.md` 已經記著的那個：重開 profile 時 `InUse`；表和 harness 不碰 profile 的資料夾），其他每次都過。`cargo clippy -p browser -p base -p renderer --all-targets -- -D warnings` 過；sanity 的七項都過；fuzz 的 crate `cargo check` 過；`test.py browser fuzz --minutes 2` 跑了 70686 個輸入，沒有失敗。

### 3b 被攻破的對端（2026-12-13，Fedora 45）

- **產生器**（`crates/browser/tests/it/message_generator.rs`）：serde 的 `Deserializer`，讀 fuzzer 的位元組（用完了讀 0）。token 照 newtype 的型別名、數字照欄位名，四次裡三次從 `Given`（Browser 送給假的 renderer 的）挑，一次是亂的；網址照欄位名（含 `url`、`referrer`、`href`、`src`）從這一頁、同源的路徑、fragment、別的網站、兩種 `blob:`、`data:`、`about:blank`、亂的字串裡挑，origin（含 `origin`、`initiator`）從這一頁的、別的網站的、`null`、亂的裡挑。只有通道做得出來的（data pipe 的一端、檔案；`SharedBuffer` 和 `BigBuffer` 從位元組做得出來）產生失敗時，下一次把它所在最裡面的 `Option` 換成 `None`、序列換成空的，重來（每次換掉一個沒換過的，最多 64 次）。巢狀最多 12 層，序列、map、字串最多 6 個。
- **harness**（`compromised_renderer_fuzz.rs`）：每個輸入一個分頁，先載入 process 裡的伺服器上的一頁（`page.test` 對到 127.0.0.1，其他 host 都找不到）、假的 renderer 照常 commit；之後照位元組：再載入一次並 commit、導覽到產生的網址、renderer 不在了、等 20 ms、送一則產生的訊息。伺服器和 storage 給所有的輸入共用（和第一個 fuzzer 一樣）。第二個 fuzz target `compromised_renderer`，`test.py browser fuzz` 兩個都跑（`--minutes` 是每一個的），找到的輸入放在 `fuzz/regressions/compromised_renderer/`（照 `ipc` 的放法：第一個的在最上層）。
- **走得多遠**：原本想用「沒被拒絕的比例」量表的效果，可是量了不是：300 則裡有表的 244 則沒被拒絕，沒有表（`Given` 是空的）的 239 則。名字是亂的 frame token 的訊息，Browser 當成已經不在的 frame 的晚到的訊息丟掉，不算壞訊息；「Browser 回了 renderer 什麼」也不行（沒有表的反而多：問不存在的 frame 的同步呼叫照樣回答 `None`）。改成直接看一種訊息走到了沒有：產生 1000 則 `RegisterBlobUrl`，透過這一頁的 loader 真的登記了、載得到的，有表 20 則，沒有表 2 則（loader 是小的數字，亂數偶爾碰到）；測試要至少 10 則。拒絕的理由也看得出差別：300 則裡 `UnknownLoader` 有表 5 次、沒有表 16 次。
- **測試**：產生器的（從表挑的比例在一半到全部之間、序列照它的名字、各種網址和 origin、通道才做得出來的不放、`[]` 也做得出來；`RendererHostMsg` 的每一種都做得出來；`loader`、`navigation_id`、`area` 在 Browser 送的和 renderer 送回的訊息裡名字一樣，改了一邊的名字會失敗；自己包著自己的值不超過 12 層，64 KiB 的 `1` 也一樣），harness 的（輸入的每一步：一開始 commit 了、再 commit、導覽、renderer 不在了、送出、loader 0 的 cookie 被拒絕、`RegisterBlobUrl` 走到登記）。
- **fuzz**：`test.py browser fuzz --minutes 2`，`renderer_message` 91338 個輸入（cov 10578，語料是之前留下的），`compromised_renderer` 23113 個（每秒 192 個：每個輸入都要載入、commit 一頁；cov 16366，從空的語料開始；兩個的 cov 不能直接比，第二個多了 commit、網路和伺服器的程式），都沒有失敗。
- **mutation test**（`mutate-3b.toml`，16 條）：產生器（表裡的一次都不挑、每次都挑、token 不從表挑、挑了的 token 不是 newtype 的內容、網址和 origin 的欄位當成一般的字串、沒有同源的 `blob:`、struct 的欄位不照欄位名、序列不照它的名字、失敗的那個不換掉、換掉的照樣做、巢狀超過上限）和 harness（不再 commit、不導覽、renderer 不離開、訊息沒送）。第一輪 15 條抓到；沒抓到的是「序列不照它的名字」：測試只看有沒有一個序列含 55，亂數產生的 400 個裡也碰得到，改成看序列裡的數字一半以上是 55（照名字挑時約四分之三）之後抓到。

### 3c 守規矩的對端（2026-12-13，Fedora 45，ci build 和 Chrome for Testing）

- **頁面**（`tests/boundary/pages/random-actions.html`，加上它的 frame 和 worker）：17 種動作（frame 的建立、導覽、移除、送訊息和 port；worker 的開始、結束、送訊息和 port；`MessageChannel` 的建立、送、關；WebSocket 的開、送、關；資料庫的開、寫、關、刪），同時最多 6 個 frame、8 個 worker、16 個 port、6 個 WebSocket、4 個資料庫。整份清單在第一步之前由 seed（mulberry32）排好：每一步的動作、對同一種的第幾個（只有前面的步驟改變每一種的個數，所以也只由 seed 決定）、怎麼做（frame 的網址：這個網站或別的網站的 frame 頁面、`about:blank`、別的網站的 `/tiny`）、之後等不等（不等、等下一個 task、等 0 到 19 ms）。做完等 1 秒，每個 frame 頁面要回答它載入時的那一步（還沒載入新的那一頁的不算）、每個 worker 要回答，再 fetch 和開一個資料庫。做到第幾步一次只有一個回報在路上。
- **套件多的**：情境的 `seed`（加在頁面的網址上）；伺服器的 `/report?step=`（記下最遠的一步和它的動作，結果的附註裡印出來；頁面被結束之後問不到，只能一路報）；`--explore N`：N 個新的 seed（系統的亂數），照套件裡第一個 `random-actions` 的情境的上限跑，預期是通過，或照套件的 seed 記著的任一種失敗（決定 12 改了這一點，理由寫在那裡），最後印出各種結果各有幾個。
- **做的時候改的**：頁面的清單原本叫 `frames`，和 `harness.js` 的 `frames()` 撞名，頁面一開始就丟例外；不回答的 frame 原本用 `nothing.html`，它會報 `done`，頁面不到半秒就算做完，改成沒有 script 的 `/tiny`；原本 1000 步，一個 seed 不到 4 秒做完，改成 3000 步（10 秒左右，決定 12 估的範圍，交錯也多）；Chrome 的 Browser 開著的檔案比開始時多 738 到 790 個（machopo 70 到 160），照套件記憶體上限的慣例把這幾個情境的 `files_limit` 設成 1024，註解寫上 Chrome 的數字。
- **三個 seed**：machopo 上 seed 1 和 2 每次都被結束（`DetachUnknownFrame`，和 `frame-churn` 同一個已知的限制，`docs/limitations.md` 的「隔離」第 8 種），各跑 5 次理由都一樣；看了步數的各 2 次都在同一步附近（seed 1 是 1107 和 1112，seed 2 兩次都是 2801），表示清單只由 seed 決定；seed 3 每次都通過。Chrome 三個都通過（長了 100 到 109 MiB，17 到 18 秒）。
- **探索 20 個 seed**：11 個通過，5 個 `DetachUnknownFrame`（已知），4 個 `SrcdocOfUnknownFrame`（新的）。最快的一個（2272246602）在第 160 步附近：上一層把別的網站的 iframe 導覽到 `about:blank`（換回上一層的 process），下一個 task 再設它的 `src`，上一層的 renderer 每次設 `src` 都送 `DidChangeSrcDoc`（清掉 srcdoc），名字是 Browser 還不認得的 frame。用一個臨時的頁面確認：這樣做第一次就被結束（0.2 秒）；同一個 task 裡連設兩次、或兩個別的網站的網址之間，都不會；Chrome 都通過。這個 seed 留成情境 `random-actions-2272246602`（3 次都一樣，Chrome 通過），限制寫進「隔離」的第 8 種。
- **測試**：`boundary_test.py` 多的（`seed` 的格式和網址、新的 seed 照套件的情境跑和它們預期的結果、各種結果的個數、伺服器記最遠的一步）。有一次在 ci build 同時跑的時候有一個測試失敗（輸出沒留下來），之後 14 次都通過，沒有找到是哪一個；伺服器的測試有看速度的，機器很忙時可能不準。
- **mutation test**（`mutate-3c.toml`，13 條）：`seed` 不放進網址、不讀、什麼數字都收；新的 seed 沿用套件的 seed、只照第一個情境的預期、不預期通過、只預期通過、照任何一個情境跑、多一個；結果的個數不分；伺服器記最後一個而不是最遠的、不記、快照裡沒有。13 條都抓到。頁面本身沒有 mutation test：要在瀏覽器裡跑；清單只由 seed 決定這件事，由同一個 seed 每次在同一步附近失敗看出來。

### 第 3 階段結束的檢查（2026-12-13，Fedora 45）

- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的七項、`sanity_numerics_test.py`、`ci_patches_test.py`、`mutate_test.py`、`cargo test --workspace` 都通過（3b 時 `browser` 的整合測試跑到過一次 `dom_storage` 那個已知不穩定的測試失敗，`docs/test-gaps.md` 已有那一列；這次沒有）。
- 整套 `test.py boundary`（65 個情境）：63 個照預期，兩個不是，都和第 3 階段的改動無關（Browser 這一階段只多了給測試用的讀取）：
  - `frame-churn` 被結束的理由是 `SrcdocOfUnknownFrame`，不是預期的 `DetachUnknownFrame`。它的頁面每次都是新的亂數，3c 找到的那種交錯（上一層把正在換回來的 frame 再導覽）也碰得到；再跑 6 次，`DetachUnknownFrame` 4 次、`SrcdocOfUnknownFrame` 2 次。都是「隔離」的第 8 種，預期改成兩種都可以（`intermittent` 寫了原因和次數）。
  - `canvases-every-frame` 通過了（預期 renderer 自己的佇列滿了、自己結束）：那一次 renderer 長到 1.3 GiB、跑了 8 秒，平常是 57 MiB、2 秒就結束。單獨再跑 6 次都照預期，預期改成也可以通過（`intermittent`）。
- `boundary_test.py` 通過；`--explore 20` 的結果在 3c 的一段。

### 第 4 階段之前：fuzzer 跑一小時（2026-12-13，Fedora 45，Ryzen AI 9 HX 370）

決定每天跑多久之前，六個 cargo-fuzz 的 target 各從空的語料跑 60 分鐘（每個一個 process、一個核心，同時跑），從 libFuzzer 的紀錄讀出 coverage 隨時間長的樣子（經過的時間是執行次數除以它印的平均速度）。

- **`ipc` 的四個**都沒有失敗，記憶體平的（500 到 900 MB）。邊（cov）很快就到頭：`frame`、`pipe` 第 1 分鐘以後不再長，`endpoint` 5 分鐘時是一小時的 99.5%，`region` 98.9%；之後只有特徵（ft，同一條邊走的次數的組合）慢慢長，5 到 60 分鐘多了 0.5%（`pipe`）到 19%（`endpoint`）。以前每次跑 2 到 5 分鐘，對邊來說是夠的。
- **`browser` 的兩個**一開始都在一小時以內記憶體超過 4 GB 被 libFuzzer 停下來（`renderer_message` 20 分鐘，`compromised_renderer` 50 分鐘），留下的輸入是空的：記憶體是一個個輸入累積的。libFuzzer 印出的 heap 裡，每一種配置都是約 85 萬塊（和跑過的輸入差不多），在假的 renderer 的佇列（`renderer::task_queue::channel`）和送進去的訊息。原因：沒有通道的 renderer（`RendererLauncher::Detached`）結束時，`RenderProcessHost::shutdown` 沒有像通道關掉時那樣呼叫 `on_channel_closed`，partition 的 BroadcastChannel 的表和 port router 一直留著它的 sender；fuzzer 的輸入共用一個 partition，所以一直累積。正式的 renderer（process 和 thread）通道關掉時 IO thread 最後會呼叫它，不會這樣（讀程式碼確認的，沒有量過開關很多分頁）。修法：`shutdown` 對 detached 的也呼叫，順序和 thread 模式一樣（在 `clear_forward` 之前）；測試 `render_process_host::tests::a_detached_renderer_ended_goes_as_one_whose_channel_closed`（partition 不再送給它、分頁收到 `RendererGone`），拿掉那一行時失敗。同一類的問題可能還有，記進 `docs/test-gaps.md`，使用者決定之後再查。
- **修了之後**：`renderer_message` 一小時 535 到 618 MB；`compromised_renderer` 528 到 1352 MB，還在長。再跑一次、上限設 800 MB 讓 libFuzzer 印出 heap：活著的 258 MB 裡 202 MB 是共用的測試伺服器記下的每一個請求（給測試查的）。加了 `TestServer::forget_requests`（之後不記，已經記的清掉；之後標記「被放棄」時找不到就算了），harness 的伺服器一開始就呼叫；測試 `net` 的 `client::a_server_that_forgets_its_requests_keeps_none`，讓它照樣記時失敗。之後 30 分鐘 584 到 718 MB，最後 10 分鐘只長 11 MB（之前同一時間 1012 MB、還在長）。
- **coverage**（修了之後，一小時）：`renderer_message` 的邊 5 分鐘 11015、30 分鐘 12526、60 分鐘 12779，最後 30 分鐘多 2.0%，特徵多 16%；`compromised_renderer` 5 分鐘 18666、30 分鐘 23174、60 分鐘 23784，最後 30 分鐘多 2.6%，特徵多 16%。兩個到一小時都還在長，和 `ipc` 的不一樣。速度：`renderer_message` 每秒約 800 個（只用到約 30% 的 CPU），`compromised_renderer` 約 170 個。
- **慢的輸入**：`compromised_renderer` 一小時留下兩個超過 10 秒的（libFuzzer 只記下來，不算失敗），都是「再 commit 一次」等 Browser 叫它 commit、等滿 10 秒（一個 20 秒、一個 40 秒）。很少：一小時 61 萬個輸入，平均每秒 170 個。
- **縮語料**（`cargo fuzz cmin`，一小時的語料）：`renderer_message` 4016 份縮成 3140 份，17 秒；`compromised_renderer` 3694 份縮成 2668 份，117 秒。內容合計幾百 KB。
- **從頭建**：`cargo fuzz build`，4 個 job（runner 的核心數），6 分鐘，3.6 GB（太大，不放進快取）。

### 4 Browser 的 fuzzer 上 CI（2026-12-13，Fedora 45）

- **`test.py` 的跑法**：`scripts/fuzz_runner_test.py` 8 個測試（之後加了 1 個，見「4 在 runner 上（2026-12-13，GitHub Actions 的 `ubuntu-24.04`，4 核）」）（一個小的 Python 程式扮演 cargo）。寫的時候抓到一個錯：`cargo fuzz build` 只收一個 target，原本傳了兩個，改成不指定、建全部。
- **mutation test**（`mutate-4.toml`，當時 21 個；之後加的見「4 在 runner 上（2026-12-13，GitHub Actions 的 `ubuntu-24.04`，4 核）」）：第一次 20 個抓到。沒抓到的是「同時跑時失敗的那個的輸出沒印出來」：測試找的字串也在開始時印的那一行裡。讓假的 fuzzer 印一句別處沒有的話之後，21 個都抓到。兩個記憶體增長的修正各自的 mutant 也在裡面（拿掉 `shutdown` 裡的那一行、伺服器照樣記、照樣留著記過的）。
- **真的跑一次 CI 的指令**（`--minutes 1 --jobs 2 --side-by-side --shrink`，接著當天前面留下的語料）：兩個都用 `-fork=2`、帶著 `-ignore_ooms=0 -ignore_timeouts=0`，各 62 秒和 65 秒結束、結束碼 0；縮語料 `renderer_message` 2125 份到 1540 份，`compromised_renderer` 728 份到 489 份。fork 模式的狀態列的 `exec/s` 不是總輸入數除以時間（`compromised_renderer` 印 133，實際是 76608 個在 302 秒），要比用總數。
- **fork 模式划不划算**（同一份縮過的語料各複製一份，四個同時跑 5 分鐘，機器 24 核，互不搶）：`compromised_renderer` 一個 process 60338 個輸入、邊 19369，兩個 process 76608 個（多 27%）、邊 19919；`renderer_message` 一個 255852 個、邊 11950，兩個 483483 個（多 89%）、邊 13269。兩個都是兩個 process 跑得多、走得遠。`compromised_renderer` 只多 27%：fork 模式的子 process 一開始只跑幾秒（之後越跑越久，最多 5 分鐘），每個都要先建 partition 和伺服器；跑 30 分鐘時這部分佔得少，沒有量。兩種模式的特徵（ft）算法不同，不比。
- **`nightly.yml`**：用 PyYAML 讀得出 `browser-fuzz` 和它的 8 個步驟、手動開始的選項多了 `browser-fuzz`。沒有在 runner 上跑過：runner 的核心比開發機慢多少、建置要多久、快取讀存是否照預期，等使用者合入、第一次跑之後再看。
- **順帶**：`crates/ipc/fuzz/Cargo.lock` 補上第 2 階段給 `ipc` 加的 `tracing`（跑 `ipc` 的 fuzzer 時 cargo 補的，之前的 lock 少了它）。

### 4 在 runner 上（2026-12-13，GitHub Actions 的 `ubuntu-24.04`，4 核）

commit 之後 push `0205`，手動開始 `nightly.yml`、選 `browser-fuzz`（run 49112865944）：通過，job 44 分鐘。

- 時間：準備 1.3 分鐘（checkout、系統的函式庫和 `ci.py third-party` 0.8 分鐘、fuzz 的 toolchain 0.1 分鐘、編 cargo-fuzz 20 秒）；從頭建 fuzz target 11.6 分鐘（開發機 6 分鐘）；fuzz 30 分鐘；縮語料兩個合計不到 1 分鐘：`renderer_message` 1640 份到 1340 份，`compromised_renderer` 667 份到 495 份；存快取 129 KB。沒有失敗，所以沒有上傳 artifact。
- 第一次讀不到快取（照預期），存了 `browser-fuzz-corpus-49112865944-1`。
- 缺口：同時跑時每個的輸出在自己的 `fuzz.log`，只在失敗時上傳，成功時 log 裡看不到走到多少，第 14 條「看幾天 coverage 怎麼長」看不到。改成跑完印出每個的最後一行狀態（`last_status`）；測試 `side_by_side_tells_how_far_each_got`，`mutate-4.toml` 加 3 個 mutant（不印、印第一行、任何一行都算），整份 24 個都抓到。
- 修了之後再跑一次（run 49117808049）：通過。讀回第一次存的語料（`browser-fuzz-corpus-49112865944-1`），從頭建這次 8 分鐘。log 裡的最後一行狀態：`renderer_message` 30.5 分鐘 1356266 個輸入、邊 12571；`compromised_renderer` 30.8 分鐘 376674 個、邊 20411。縮語料 1989 份到 1700 份、985 份到 765 份，存快取 178 KB。
- 和開發機比（開發機是一個核心從空的語料跑一小時）：`renderer_message` 在 runner 上兩天合計 60 分鐘後的邊（12571）和開發機 30 分鐘時（12526）差不多；`compromised_renderer` runner 上兩個 process 合計每秒約 204 個（開發機一個 process 約 170 個），兩天後的邊 20411，還不到開發機 10 分鐘時（21617）。runner 的每個核心慢，被攻破的對端要好幾天才追得上開發機一小時走到的地方。照第 14 條，看幾天每天的邊長多少再決定要不要加長。

### 第 4 階段結束的檢查（2026-12-13，Fedora 45）

`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的七項、`sanity_numerics_test.py`、`mutate_test.py`、`ci_patches_test.py` 都通過；`cargo test --workspace` 7300 個通過、0 個失敗、2 個略過。

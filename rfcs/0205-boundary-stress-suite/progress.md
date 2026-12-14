# RFC 0205 的進度：process 邊界的壓力測試和基準

- 開始日期：2026-12-13
- 完成日期：2026-12-13
- 驗證平台：Linux（Fedora 45，Ryzen AI 9 HX 370，24 核、62 GiB）；Browser 的 fuzzer 另外在 GitHub Actions 的 `ubuntu-24.04`（4 核）上跑過兩次；對照用 Chrome for Testing `152.0.7977.82`

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a renderer 結束的原因：`Target.targetCrashed` 帶上 `status`、`errorCode` 和壞訊息的理由，跨網站 iframe 的 target 也送 | ✅ | 2026-12-13 |
| 1b 套件：`scripts/` 底下的 `boundary/`、`test.py boundary`、情境的格式、伺服器、量記憶體和看門狗、預期的比對、第一個情境 | ✅ | 2026-12-13 |
| 1c 盤點的情境：RFC 0203 `details.md` 裡標「測」的情況，各平台的預期 | ✅ | 2026-12-13 |
| 1d 什麼時候跑：`docs/testing.md`、testing 的 skill、`docs/test-gaps.md` | ✅ | 2026-12-13 |
| 2a 計數的點：訊息的送和收、交給別的 thread、複製大內容的地方的 trace event（帶訊息的種類），測試裡數兩個 mark 之間的 event 的工具，第一個計數的測試 | ✅ | 2026-12-13 |
| 2b 清單：`docs/hot-paths.md`，每一條路的數字由 2a 量，對照 Chromium 的原始碼 | ✅ | 2026-12-13 |
| 2c 計數的測試：清單裡數得出來的每一列一個 | ✅ | 2026-12-13 |
| 2d 吞吐量：`bench.py ipc`，基準記在這裡 | ✅ | 2026-12-13 |
| 3a 假的 renderer：同一個 process 裡的 harness（從合法的開頭出發，記下 Browser 給過的 ID）、違反檢查的表，子 process 的 rogue 搬過來 | ✅ | 2026-12-13 |
| 3b 被攻破的對端：照 serde 的定義產生訊息的 `Deserializer`、第二個 fuzz target | ✅ | 2026-12-13 |
| 3c 守規矩的對端：seed 決定的動作清單、三個 seed 的情境、`test.py boundary --explore` | ✅ | 2026-12-13 |
| 4 Browser 的 fuzzer 上 CI：`test.py browser fuzz` 能同時跑、fork 模式、縮語料，`nightly.yml` 的 `browser-fuzz`；跑久了才看得到的兩個記憶體增長 | ✅ | 2026-12-13 |

## 驗收

mutation test 的結果在下面「做過的檢查」各段；spec 已刪，要看的話在 git 的歷史裡。

### renderer 結束的原因

| 項目 | 怎麼驗證 |
| --- | --- |
| 分頁的 renderer 當掉：`targetCrashed` 的 `status` 是 `"crashed"`，`errorCode` 是 SIGABRT 的 wait status（Windows 是 abort 的結束碼），沒有 `badMessageReason` | `cargo test -p shell --test it -- automation_pipe::discovery_tells_of_the_tabs` |
| 跨網站 iframe 的 renderer 被外面 kill：iframe 的 target 先收到 `targetCrashed`（`"killed"`，`errorCode` 9，Windows 是 1），再收到 `targetDestroyed`，分頁照常；iframe 的文件回到上層的 renderer 而不再是 target 時只有 `targetDestroyed` | `cargo test -p shell --test it -- automation_pipe::a_frames_renderer_that_goes` |
| Browser 因為壞訊息結束 renderer 時記下理由，已經在結束中的不改 | `cargo test -p browser --lib -- site_instance::tests::a_renderer_killed`；`cargo test -p browser --test it -- renderer_process::a_process_that_sends` |
| 結束碼和 signal 照 Chromium 的 `GetTerminationStatus` 對應到 `status`（POSIX、Windows 的表），用完記憶體的是 `"oom"`，因為壞訊息結束的一律是 `"killed"`（renderer 先自己結束的也是） | `cargo test -p shell --lib -- automation_session::tests` |
| `badMessageReason` 只在有理由時出現 | `cargo test -p protocol --test it` |

### 壓力測試的套件

| 項目 | 怎麼驗證 |
| --- | --- |
| 情境的格式、預期的比對（一樣、意外的失敗、意外的通過，多一種失敗也算）、標籤、記憶體的增長、伺服器（只給 `pages/` 底下的檔案、產生的 body、速度、停住、上傳的計數、最遠的一步）、讀 process 的記憶體和開著的檔案、`seed`、`--explore` 的預期 | `python3 scripts/boundary/boundary_test.py` |
| 預期寫錯時報出來：少寫一種失敗是意外的失敗，寫了失敗卻通過是意外的通過，`test.py` 不是 0 | 手動改情境的 `[expected]` 再跑（下面 1b） |
| 看門狗：Browser 一直長時在上限被結束、標成 `watchdog`，不留 process | 臨時的 2 GiB `<img>`（下面 1b） |
| `details.md` 裡標「測」的每一列有情境（沒做的寫了原因），machopo 上照預期，預期的失敗指到寫了這個行為的 `docs/limitations.md` 的節；在 Chrome 上都通過 | `python3 scripts/test.py boundary`；`--browser chrome`；對應表在下面 1c |
| 守規矩的對端：動作清單只由 seed 決定（同一個 seed 每次在同一步附近失敗）；四個 seed 的情境照預期、在 Chrome 上通過；`--explore N` 跑新的 seed，套件的 seed 記著的失敗不算新的 | `python3 scripts/test.py boundary random-actions`、`--browser chrome`、`--explore 20` |
| 什麼時候跑、為什麼不在 CI 上寫在 `docs/testing.md`、testing 的 skill 和 `docs/test-gaps.md` | `python3 scripts/sanity.py docs`；讀那三處 |

### 熱路徑和吞吐量

| 項目 | 怎麼驗證 |
| --- | --- |
| 一則訊息的名字是它的 enum 和 variant（unit、newtype、tuple、struct 四種），不讀它的欄位；包著訊息的 newtype 是那則訊息；不是 enum 的沒有名字 | `cargo test -p protocol --lib -- message_name` |
| span 的 `message` 和 `bytes` 欄位是 slice 名字的一部分，每次 enter 都是；別的欄位、型別不對的不是 | `cargo test -p shell --lib -- trace::tests::a_message_or_a_byte_count_names_a_slice` |
| 數得到每一則訊息的送和收（在哪條 thread）、renderer 的 thread 同步等 Browser、`ipc` 的每一種大的複製：1 KiB 和 1 MiB 的 script、串流的 1 MiB body、worker 的 `fetch()` 和 `importScripts`、`document.cookie`、對別的網站的 iframe `postMessage` 1 MiB、十個畫面、一次按下滑鼠，renderer 是 process 和 thread 兩種都數 | `cargo test -p shell --test it -- hot_paths` |
| `docs/hot-paths.md` 的同步等的表每一列都有計數的測試：`document.cookie` 的讀和寫、`navigator.cookieEnabled`、第一次用 `localStorage`、`window.open()`、main thread 的同步 XHR、第一次用系統字型的 family、worker 的 `importScripts`；renderer 留著不再問的拿掉時測試失敗 | `cargo test -p shell --test it -- hot_paths` |
| `bench.py ipc` 的五個 case 在 machopo（renderer 是 process 和 thread）和 Chrome 裡都量得出數值；跨過邊界的錯了時那一次是錯誤，結束碼是 1；報告的比值方向、沒比的 case、`--against` 的報告 | `python3 scripts/bench/ipc/ipc_test.py` |
| 吞吐量和延遲的基準記下來 | `python3 scripts/bench.py ipc`、`--single-process`；表在下面 2d |

### 假的 renderer 和被攻破的對端

| 項目 | 怎麼驗證 |
| --- | --- |
| 假的 renderer：Browser 叫它 commit 的文件它照 renderer 那樣回報；Browser 送它的每一則（同步呼叫的回答也是）裡的 ID 照型別名和欄位名記下來，記一次 | `cargo test -p browser --test it fake_renderer::`；`cargo test -p base --lib -- sequence_manager::answers_no_call_waited_for` |
| 違反檢查的表：每一列照它說的（拒絕和理由、renderer 被結束，或回答了、renderer 留著，再加上之後要成立的）；不對的列一起列出來，表在該失敗的時候失敗；子 process 的測試守 process 真的被結束、通道自己拒絕的、Viz 的通道上的 | `cargo test -p browser --test it -- bad_messages:: renderer_process::` |
| 被攻破的對端：訊息照型別產生，`RendererHostMsg` 的每一種都做得出來；Browser 給過的 token 和數字大多照型別名和欄位名從表挑，網址和 origin 照欄位名挑；只有通道做得出來的不放；巢狀有上限；每個輸入從 commit 了的一頁出發；透過這一頁的 loader 登記的 blob URL 真的登記了 | `cargo test -p browser --test it -- message_generator:: compromised_renderer_fuzz::` |
| 沒有通道的 renderer 結束時，照通道關掉的那樣放掉它在 partition 裡的東西；共用的測試伺服器可以不再記請求 | `cargo test -p browser --lib -- render_process_host::tests::a_detached_renderer_ended`；`cargo test -p net --test it -- client::a_server_that_forgets` |

### Browser 的 fuzzer 上 CI

| 項目 | 怎麼驗證 |
| --- | --- |
| `test.py` 跑 fuzzer：先編一次；一個接一個或同時跑（各自的輸出在 `fuzz.log`，跑完印出各自最後一行狀態，失敗時印出結尾）；`--jobs` 是 fork 模式，單一輸入用完記憶體或卡住照樣失敗；失敗時說出這次留下的輸入（之前的、慢的不算）；`--shrink` 失敗了也縮，縮不了算失敗；`browser fuzz` 的選項交到 runner | `python3 scripts/fuzz_runner_test.py` |
| 兩個 fuzzer 跑久了記憶體不再一直長 | 一個 process 跑 30 分鐘（下面 4） |
| `nightly.yml` 的 `browser-fuzz`：從頭建、兩個同時跑 30 分鐘、縮語料、存快取，下一次讀回最新的一份；log 裡有每個走到多少 | 在 `0205` 上手動開始兩次（下面 4） |

## 做過的檢查（2026-12-13，Fedora 45）

### 第 1 階段：renderer 結束的原因、套件、盤點的情境

- **`status` 的對應讀了 Chromium main 的原始碼**（`kill_posix.cc`、`kill_win.cc`、`kill.h`、`target_handler.cc`、`render_frame_devtools_agent_host.cc`）：草稿以為非 0 的結束碼一律是 `"abnormal"`，那只是 POSIX 的，Windows 上沒有點名的都是 `"crashed"`；`errorCode` 在 POSIX 上是 `waitpid` 的原始 status。和 Chrome 不同的四處寫在「已決定的事項」第 2 條。
- **跑整套時找到的**：壞訊息結束的 renderer，`status` 有時是 `"normal"`（renderer 看到通道被關，先自己結束）。照 Chromium（`ShutdownForBadMessage` 以 `RESULT_CODE_KILLED_BAD_MESSAGE` 結束，POSIX 收到這個結束碼就送 SIGKILL）改成因為壞訊息結束的一律是 `"killed"`。
- **套件的工具**：Linux 的 `VmHWM` 比 `VmRSS` 晚一點更新（差 360 KB），測試留了誤差；看門狗用臨時的 2 GiB `<img>` 試過，Browser 2.1 秒已經 6525 MiB，一秒取樣只差一點就來不及，所以 Linux 上的 10 GiB 硬上限是必要的（`systemd-run --scope` 保持同一個 pid、fd 3 和 4 傳得下去）；從外面 `kill -KILL` 分頁的 renderer 標成 `renderer-gone:page:killed`。預期少寫一種失敗、寫成會失敗卻通過時，都報出來、結束碼 1。
- **盤點的情境**：`details.md` 標「測」的每一列一個情境或一項檢查。每個先在 machopo 上跑、照量到的定預期，再在 Chrome 上跑：Chrome 不過的，先看頁面對 Chrome 公不公平（同一個 host 6 條連線、一個 renderer 等著的請求太多、session history 留 50 筆，改了頁面），再看 Chrome 是不是本身就用得多（照它量到的放寬那個情境的上限，寫在情境的註解裡）。轉送大訊息時 Browser 固定多約 100 MiB、不跟著內容長（Chrome 63～77 MiB），不算限制，那五個情境的上限放寬到 256 MiB。

  | `details.md` 的列 | 情境 | machopo |
  | --- | --- | --- |
  | 一則訊息的上限：`<img>`、`<script>`、上傳（window 和 worker）、同步 XHR（main thread 和 worker）、`fetch(blob:)`、對跨網站 iframe `postMessage`、經過 port 送 200 MiB、IndexedDB `put` | `image-`、`script-`、`upload-`、`sync-xhr-`、`worker-sync-xhr-`、`blob-fetch-`、`post-message-`、`port-message-over-a-message`、`indexeddb-put-over-a-message` | 照「網路」；IndexedDB 通過 |
  | 一則超過 64 MiB 的 port 訊息經過 Browser | `port-message-through-the-browser` | 照「事件」 |
  | 同時排著的大訊息 | `images-at-once`、`broadcast-to-another-tab`、`broadcast-in-one-renderer`、`object-urls-at-once`、`port-messages-past-the-limit`、`port-messages-queued`、`post-messages-at-once`、`canvases-every-frame`、`uploads-at-once` | 照「隔離」「事件」「網路」；同一個 renderer 的 broadcast 通過 |
  | Browser 替伺服器留的資料 | `script-stalled`、`worker-scripts-stalled`、`fetches-unread`、`script-gzip`、`websocket-messages-stalled`、`websocket-messages-unread`、`huge-header` | 照「網路」；沒讀的 `fetch()`、header 通過 |
  | 取消的載入 | `script-left-behind`、`image-removed`、`loads-aborted` | 照「網路」；中止的通過 |
  | 頁面決定的大小 | `long-hash`、`history-states`、`local-storage-churn`、`long-window-name`、`long-title`、`storage-quota`、`many-cookies` | 照「隔離」；後三個通過 |
  | 連線 | `fetches-to-a-silent-server`、`small-fetches-at-once`、`fetches-unread-at-once` | 照「網路」 |
  | 壞訊息 | `long-url-referrer`、`long-hash-referrer`、`render-passes`、`long-frame-name` | 照「隔離」 |
  | 交錯 | `frame-churn`、`frame-churn-quiet`、`srcdoc-frame-removed`、`websocket-workers-churn`、`object-churn` | 照「隔離」；不導覽的、物件的通過 |
  | 隔離 | `history-state-after-a-redirect`、`indexeddb-transactions-in-two-sites` | 照「隔離」 |
  | 查過正常的 | `port-messages-to-a-busy-frame`、`port-messages-unread`、`post-messages-to-a-busy-frame`、`stream-to-another-renderer`、`-unread`、`shared-worker-messages`、`storage-events-to-another-tab`、`websockets-in-one-task`、`compositor-heavy` | 通過 |
  | Viz：1,500 個有 `filter` 和 `opacity` 的元素 | `filtered-elements` | 照「Compositor、layer 和 input」 |

  沒做成情境的：137 MiB 的 canvas（只有一行 log，沒有標籤看得到）、Browser 的 fd 上限設成 1,024（套件不設 rlimit）、renderer 被殺時 Browser 關掉它的連線（看不到）、約 60 秒的閒置逾時（看的是逾時）、100 MiB 的 `location.hash`（只會量到看門狗，16 MiB 的量到同一件事）、`importScripts`、非同步 XHR、2,100 個檔案的表單、只有「推」「讀」的列。
- **RFC 0203 的三個更正**（改了 `details.md` 那幾列）：IndexedDB `put` 200 MiB 的「transaction 不結束」是頁面的錯（`put()` 當場丟出 `QuotaExceededError`，handler 沒設上），`docs/limitations.md` 拿掉那一句；把跨網站的 iframe 改成 `srcdoc` 再移除會被結束（`DetachUnknownFrame`），拆成 `srcdoc-frame-removed`；1,500 個有 `filter` 的元素畫面 20 秒內畫不完（每個元素約 2.4 ms，Chrome 不到 2 秒），記進「Compositor、layer 和 input」。
- **intermittent**（寫在情境的 `intermittent`，附原因和次數）：`images-at-once`、`srcdoc-frame-removed`、`frame-churn`（`DetachUnknownFrame` 或 `SrcdocOfUnknownFrame`，第 3 階段之後兩種都會碰到）、`canvases-every-frame`（偶爾 renderer 長到 1.3 GiB 而沒結束）。
- **結果**：盤點的 61 個情境在第 1 階段結束時，machopo 上 20 個通過、39 個照預期失敗（每個指到 `docs/limitations.md` 的一節，核對過那一節寫了這個行為）、2 個 intermittent；加上第 3 階段的 4 個 seed 共 65 個，第 3 階段結束時整套照預期（兩個改成 intermittent，見上），Chrome 上全部通過。整套 machopo 約 8 分鐘、Chrome 約 6 分鐘。macOS 和 Windows 沒有跑：預期是 Linux 上量的，第一次在那兩個平台跑時照量到的補。
- **mutation test**：1a 22 條（`browser` 記理由、frame 記下結束的資訊；`shell` 對應表的每一類、`errorCode`、iframe 的 `targetCrashed`；`protocol` 的欄位），1b 49 條（`suite.py`、`server.py`、`processes.py`，和兩條要開瀏覽器的），都抓到。第一次沒抓到的三條補了測試（上限拿常數和自己比、標籤的順序兩個時一半機率剛好對、現在的記憶體和峰值分不出來）。
- **量測工具的測試**（動到 CDP 和 `MACHOPO_TRACE`）：`blink_perf_test.py`、`census_test.py` 通過；`raster_test.py` 的兩個和 `speedometer_test.py` 的一個失敗，在不含這份的 `main`（`9cfa15c9`）上也一樣失敗，和這份無關。

### 第 2 階段：熱路徑和吞吐量

- **計數的點**：`protocol` 送訊息的四個地方是 `Send <訊息>`，拿訊息做事的每一條 thread 是 `Receive <訊息>`，`sync_call_of` 和 worker 的 `load_with_timeout` 是 `SyncCall`，`ipc` 的 13 處複製是 `ipc::Copy…`（span，帶位元組數）。訊息的名字由 `protocol::message_name` 照 serde 的 variant 讀。
- **計數的工具找到的**：讀 trace 的程式只在 track event 推 incremental clock，Perfetto 是每個帶時間的 packet 都推，main thread 的 slice 早了 0.4～5 ms，改了；`performance.mark` 照規格粗化到 100 µs，測試在 mark 和要數的事之間留 5 ms；一則帶 body 的訊息的長度和串流的段數會變，複製比總量不比次數。
- **字型的測試**：次數看機器，比的是每一次都是同步等、經過 Browser 的 IO thread、由字型的 thread 回答；沒有系統字型的機器跳過（看段落的寬，不看有沒有問到 family：用成測試字型時那樣會空過）。merge 回 `main` 之後在 CI 的 runner 上失敗：原本量的是頁面有了文字之後第一次用 `monospace`，可是 fontconfig 的 `FcFontSort` 帶 trim，字型少的機器上每個 generic family 代表的是同一組 family，頁面載入時已經都問過，第一次用 `monospace` 就什麼都不問。只給 fontconfig 一個字型（`FONTCONFIG_FILE`）時在本機重現。改成頁面在 mark 之前沒有文字，第一段文字就是第一次用，多數到 script 的 fallback（`GetFontFallback`）。在本機的字型、只給一個、兩個、Liberation 三套下都整個跑完並通過；mutation test 3 條（family 沒記住、拉丁文的 fallback 沒記住、每個 script 的 fallback 都沒記住），本機的字型和只給一個字型時都抓到。
- **和 Chromium 不同的地方**（讀原始碼，對照寫在 `docs/hot-paths.md`，留給之後的子 RFC）：每個畫面的 tile 建新的 shared image（Chromium 重複用）；`BeginFrame` 和輸入事件經過 renderer 的 IO thread；按下滑鼠多一則 `DidReceiveUserActivation`；`document.cookie` 和 `navigator.cookieEnabled` 每次都同步等（Chromium 用共用記憶體的版本號跳過、`cookieEnabled` 讀 frame 的設定）；不串流的 body 複製 3 次（Chromium 2 次）。`cookieEnabled` 那一列原本寫 Chromium 每次都問，2d 量了之後讀 `152.0.7977.82` 的原始碼更正。
- **順便守住的**：`docs/test-gaps.md` 的「沒有計數守著的優化」有兩項現在有計數（分頁轉告 shared image 的像素用完了、compositor 把 tile 直接畫在通道的共用記憶體裡）。
- **基準**（`python3 scripts/bench.py ipc`；machopo 是 `771569b3` 加上第 2 階段的改動，Chrome for Testing `152.0.7977.82`，都是 headless、綁在最快的 CPU 上，接電源）。每格是 3 次、每次 10 個值的中位數（95% 區間）；比是 machopo 的時間 ÷ Chrome 的時間。兩邊別的網站的 iframe 都在自己的 process（跑著時用 `Target.getTargets` 確認）；machopo 的 network service 是 Browser 裡的 thread，Chrome 的是自己的 process；machopo 五項都快，原因沒有往下分析。之後的子 RFC 在這台機器上用 `bench.py ipc --against <改之前的 commit>` 對這張表。

  | case | 單位 | machopo（renderer 是 process） | Chrome | 比 | machopo（`--single-process`） | Chrome（同一次） | 比 |
  | --- | --- | --- | --- | --- | --- | --- | --- |
  | `fetch-body` | MiB/s | 2612.3（2442.7–2735.0） | 1720.5（1616.2–1797.8） | 0.66 | 2819.4（2666.7–2935.8） | 1675.4（1592.0–1768.0） | 0.59 |
  | `script` | MiB/s | 987.7（952.4–1012.7） | 557.5（544.2–575.5） | 0.56 | 1066.7（1039.0–1111.1） | 547.9（526.3–555.6） | 0.51 |
  | `frame-round-trip` | µs | 30.2（29.4–31.0） | 82.5（61.2–99.2） | 0.37 | 21.2（20.0–22.0） | 72.0（66.8–93.4） | 0.29 |
  | `cookie-round-trip` | µs | 12.4（12.1–12.5） | 38.1（35.9–39.8） | 0.33 | 8.45（8.10–9.00） | 39.2（36.1–45.3） | 0.22 |
  | `post-message` | MiB/s | 1604.0（1568.6–1616.2） | 288.4（279.0–308.6） | 0.18 | 2935.8（2857.1–3018.9） | 296.4（286.7–311.3） | 0.10 |

  同網站（同一個 process）的 iframe 當參考：Chrome 來回 8.6 µs、大訊息 2353 MiB/s，machopo 9.2 µs、3335 MiB/s；跨 process 讓 Chrome 每次來回多約 74 µs、machopo 多約 21 µs。
- **mutation test**：2a 37 條，34 條抓到；沒抓到的兩條是轉送時放進訊息的複製（池子沒有空的 region 時才走，記進 `docs/test-gaps.md`），一條是 postcard 從 slice 讀不呼叫的 `visit_bytes`（等價）。第一輪另外沒抓到的補了測試（跨網站的 `postMessage`、worker 的 `fetch()`），headless 的 `Receive` 從來不在 trace 裡、拿掉了。2c 4 條（family 那條要「fallback 拿到、再用名字」才抓到），2d 17 條（補了讀回來的 cookie 和結束碼的測試），都抓到。
- **不穩定的測試**：`ipc_test.py` 的訊息原本 256 KiB，machopo 一次約 0.1 ms、剛好一格，偶爾量成 0、速率 `Infinity`，改成每次 1 ms 以上。`shell` 的 `trace::marks_and_measures_are_chromes_user_timing_events` 失敗過一次（兩個時鐘各讀一次，中間被搶走 CPU），和這份無關，沒有改。`browser` 的 `dom_storage::a_pages_local_storage_lasts_in_the_profiles_folder` 偶爾 `InUse`，`docs/test-gaps.md` 已有那一列，補了次數。

### 第 3 階段：假的 renderer、兩種對端

- **假的 renderer**（`crates/browser/tests/it/fake_renderer.rs`）：`RendererLauncher::Detached` 的分頁，訊息走 `WebContents::deliver_from_renderer`；Browser 送的從新的 `take_sent_to_renderer` 讀，同步呼叫的回答從 `SequenceManager::take_replies` 讀。ID 從訊息的 `Serialize` 讀（和 `message_name` 同一個手法），協定加訊息不用改它。表（`bad_messages.rs`）整張 0.1 秒；子 process 的 rogue 裡不需要真的 process 的五種搬了過來。
- **被攻破的對端**（`message_generator.rs`、`compromised_renderer_fuzz.rs`）：「沒被拒絕的比例」量不出表的效果（有表、沒表差不多：名字亂的 frame token 被當成已經不在的 frame 的晚到訊息丟掉），改成看一種訊息走到了沒有：1000 則 `RegisterBlobUrl` 真的登記了的，有表 20 則、沒有表 2 則，測試要至少 10 則。
- **守規矩的對端**（`tests/boundary/pages/random-actions.html`）：17 種動作、3000 步，清單由 seed 排好。seed 1 和 2 每次在同一步附近被結束（`DetachUnknownFrame`，已知的「隔離」第 8 種），seed 3 通過，Chrome 都通過。`--explore 20` 找到新的一種：上一層把別的網站的 iframe 導覽到 `about:blank`、下一個 task 再設 `src`，上一層的 renderer 送 `DidChangeSrcDoc` 給 Browser 還不認得的 frame（`SrcdocOfUnknownFrame`），臨時的頁面第一次就重現，Chrome 通過；留成情境 `random-actions-2272246602`，寫進「隔離」第 8 種。Chrome 的 Browser 開著的檔案比開始時多 738 到 790 個，這幾個情境的 `files_limit` 設成 1024。
- **mutation test**：3a 18 條（「commit 不回報」要改比 `last_committed_url` 才抓到）、3b 16 條（「序列不照它的名字」要看一半以上是 55 才抓到）、3c 13 條，都抓到。頁面本身沒有 mutation test，清單只由 seed 決定這件事由同一個 seed 每次在同一步附近失敗看出來。

### 第 4 階段：Browser 的 fuzzer 上 CI

- **一小時的 fuzz**（定每天跑多久之前；六個 cargo-fuzz 的 target 各一個核心、從空的語料）：`ipc` 的四個沒有失敗、記憶體平的，邊幾分鐘就到頭（`frame`、`pipe` 第 1 分鐘，`endpoint`、`region` 5 分鐘時到一小時的 99%）。`browser` 的兩個到一小時邊都還在長：`renderer_message` 5、30、60 分鐘 11015、12526、12779，`compromised_renderer` 18666、23174、23784（最後 30 分鐘多 2.0% 和 2.6%）；每秒約 800 個和 170 個。
- **找到的兩個記憶體增長**：`browser` 的兩個起初都在一小時內超過 4 GB（留下的輸入是空的：一個個輸入累積的）。
  - libFuzzer 的 heap 報告裡每種配置約 85 萬塊，在假的 renderer 的佇列：沒有通道的 renderer 結束時，`RenderProcessHost::shutdown` 沒有像通道關掉時那樣呼叫 `on_channel_closed`，partition 的 BroadcastChannel 的表和 port router 一直留著它的 sender。正式的 renderer 由 IO thread 呼叫，不會這樣（讀程式碼確認的）。修了，順序和 thread 模式一樣；同一類的問題可能還有，記進 `docs/test-gaps.md`，之後再查。
  - 修了之後 `compromised_renderer` 還在長：上限設 800 MB 讓 libFuzzer 印 heap，活著的 258 MB 裡 202 MB 是共用的測試伺服器記下的每一個請求。加了 `TestServer::forget_requests`；之後同一個 process 跑 30 分鐘 584 到 718 MB，最後 10 分鐘只長 11 MB。
- **慢的輸入**：`compromised_renderer` 一小時（61 萬個輸入）留下兩個超過 10 秒的，都是「再 commit 一次」等滿 10 秒的期限，libFuzzer 只記下來。
- **fork 模式划不划算**（同一份語料，四個同時跑 5 分鐘，互不搶）：`compromised_renderer` 一個 process 60338 個輸入、邊 19369，兩個 process 76608 個、邊 19919；`renderer_message` 255852 個、11950，兩個 483483 個、13269。fork 模式的子 process 一開始只跑幾秒、每個都要先建 partition 和伺服器，所以 `compromised_renderer` 只多 27%。fork 模式狀態列的 `exec/s` 不是總數除以時間，要比總數；兩種模式的特徵（ft）算法不同，不比。
- **`test.py`**：寫測試時抓到 `cargo fuzz build` 只收一個 target（原本傳了兩個）。
- **在 runner 上**（GitHub Actions 的 `ubuntu-24.04`，在 `0205` 上手動開始兩次）：
  - 第一次（run 49112865944）44 分鐘：準備 1.3 分鐘（編 cargo-fuzz 20 秒）、從頭建 11.6 分鐘（開發機 6 分鐘）、fuzz 30 分鐘、縮語料不到 1 分鐘（1640 份到 1340 份、667 份到 495 份）、存快取 129 KB。讀不到快取（照預期）。成功時 log 裡看不到走到多少，改成跑完印出每個的最後一行狀態。
  - 第二次（run 49117808049）約 40 分鐘：讀回第一次的語料，建 8 分鐘；`renderer_message` 1356266 個輸入、邊 12571，`compromised_renderer` 376674 個、邊 20411；存快取 178 KB。
  - runner 的每個核心慢：`compromised_renderer` 兩個 process 合計每秒約 204 個（開發機一個 process 約 170 個），兩天後的邊還不到開發機 10 分鐘時（21617）。照「已決定的事項」第 14 條，看幾天每天的邊長多少再決定要不要加長。
- **mutation test**：24 條（`test.py` 的跑法、兩個記憶體增長的修正），都抓到；第一次沒抓到的是「同時跑時失敗的那個的輸出沒印出來」（測試找的字串也在開始時印的那一行），讓假的 fuzzer 印一句別處沒有的話之後抓到。
- **順帶**：`crates/ipc/fuzz/Cargo.lock` 補上第 2 階段給 `ipc` 加的 `tracing`。

### 每個階段結束的檢查

每個階段做完時都跑了 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的七項、`cargo test --workspace`，都通過；最後一次（第 4 階段）7300 個通過、0 個失敗、2 個略過，另外 `sanity_numerics_test.py`、`mutate_test.py`、`ci_patches_test.py`、`fuzz_runner_test.py`、`boundary_test.py` 通過。

### merge 回 `main` 時（2026-12-14）

- rebase 到 `main` 之後，`main` 上對 boundary 的 crate 打開的 lint 抓到這份加的兩處用索引的地方（`targetCrashed` 的 `badMessageReason`、`automation_session.rs` 找 client），改成不會 panic 的寫法；`crash()` 裡只在 Linux 編的那一行丟掉了 `set_dumpable_behavior` 的結果，`main` 的 lint 原本就因它失敗，改成失敗時記一行警告，再照樣 abort。rebase 後 `cargo test --workspace` 7420 個通過、0 個失敗、2 個略過；`browser` 的 fuzz crate 也編過。
- CI 上 `hot_paths::a_font_familys_first_use` 失敗（第 2 階段的「字型的測試」）。`0205` 推上去時 CI 就已經失敗，當時只看了 nightly 的 `browser-fuzz`，沒有看到。

### macOS 跨平台補驗（2026-12-14，Apple M4）

- **`shell` 整合測試與 IPC bench 工具**：`cargo test -p shell --test it -- hot_paths:: automation_pipe::` 82 個通過、0 個失敗（含 `a_font_familys_first_use` 與跨平台 thread 名稱正規化）；`python3 scripts/bench/ipc/ipc_test.py` 17 個通過（1 個因本機未下載 Chrome for Testing 略過）。
- **macOS harness 修正**：
  - macOS 預設軟上限 `RLIMIT_NOFILE` 為 256，導致 `fetches-to-a-silent-server` 等連線壓力測試既打爆共用 `Server` 的 fd，又讓 Browser 無法超過 `files_limit`（256 / 1024）；`processes.py` 新增 `raise_open_file_limit(10240)` 並於 `boundary.py` 啟動伺服器前呼叫，同時補上 `libproc` 呼叫的 `argtypes`／`restype`。
  - `server.py` 的 `wait_closed` 原本每條等待連線開一個 kqueue fd，改用 blocking `recv` 省掉額外 fd；`_serve` 遇到 `EMFILE`／`ENFILE` 改為暫停重試而不結束 accept 迴圈。
  - `boundary_test.py` 的 `test_memory_now_is_not_the_peak` 改以匿名 `mmap` 配置再關閉（macOS `malloc` 釋放 64 MiB `bytes` 不會立即自 `ri_phys_footprint` 退還）；`suite.py` 修正平台表覆寫 `result` 時不再誤繼承預設的 `intermittent`；`run.py` 的 `folded_notes` 折疊重複的 server 事件（macOS 上 `small-fetches-at-once` 撞到約 4,096 的 per-process pthread 上限時不再印出 3,860 行重複訊息）。
- **補齊 8 份 `[expected.mac]`**（各重跑 5 次驗證，外加 7 個時序敏感情境與 `frame-churn-quiet` 3 輪重跑全數符合預期）：
  - Mach IPC／排程消費較快，送端或收端通道未累積到 256 MiB 上限：`broadcast-to-another-tab`（5/5 `browser-memory`，~310 MiB）、`post-messages-at-once`（5/5 `browser-memory`，~370 MiB）、`port-messages-queued`（5/5 先撞 Browser 64 MiB port 佇列上限而以 `InvalidPortMessage` 結束，~82 MiB）。
  - Apple Silicon 統一記憶體／Metal 的 GPU texture 計入 Browser `ri_phys_footprint`：`canvases-every-frame`（5/5 `browser-memory`，~1,850 MiB）、`render-passes`（5/5 `browser-memory` 與畫面逾時，~355 MiB，與 Windows DX12 相同）。
  - macOS 唯讀映射 renderer 建立的 Mach 共用記憶體 region 不計入 Browser `ri_phys_footprint`，加上 warm-up 排除啟動開銷後低於預設 128 MiB：`local-storage-churn`（5/5 通過，116–119 MiB）、`long-window-name`（5/5 通過，75–77 MiB）。
  - `shared-worker-messages`（4/5 失敗、1/5 通過）：主頁緊湊迴圈在新的 shared worker process 領走 port 前就塞滿 Browser 64 MiB in-transit port 佇列上限而關閉 pipe（記為 `intermittent`，`limitation = "事件"`）。
- **結果**：`python3 scripts/boundary/boundary_test.py` 35 個通過（含三平台解析全部 65 份情境）；`caffeinate -i python3 scripts/test.py boundary --no-build` 65 個情境跑完、0 個非預期（約 9 分鐘）。harness 改動的 4 條 mutation test 全部抓到（第一輪 `wait_closed` 提前回傳未抓到，於 `test_a_silent_server_answers_nothing` 補上 `TimeoutError` 斷言區分超時與提早 EOF 後全抓到）。

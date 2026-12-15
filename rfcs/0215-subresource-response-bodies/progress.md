# RFC 0215 的進度：子資源的回應

開始日期：2026-12-15

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a 模型；`net` 的「讀到結尾或門檻」（`net` 的部分 1c 拿掉） | ✅ | 2026-12-15 |
| 1b 協定、Browser、renderer 的 IO thread 收齊和上限（非同步的載入，和 worker 的同步 XHR、`importScripts`） | ✅ | 2026-12-15 |
| 1c `bench.py ipc` 的 `small-scripts`、`medium-scripts`，量門檻；量完改成一律開 pipe | ✅ | 2026-12-15 |
| 2a main thread 的同步 XHR | ✅ | 2026-12-15 |
| 2b worker 的主 script（dedicated、shared） | ✅ | 2026-12-15 |
| 3a `blob:` | ✅ | 2026-12-15 |
| 3b beacon | ✅ | 2026-12-15 |
| 3c 兩個分頁的基準 case 和驗收 | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 模型成立，每一部分拿掉都找得到反例 | `python3 scripts/test.py tla --crate protocol` |
| renderer 收齊的一方：pipe 的結尾和好的結束都到了才交出一則 `ResourceResponse`（哪一個先到都一樣；main thread 的同步 XHR 交出一則帶著轉址的 `SyncResourceResponse`，直接給等著的 main thread、不排 task）；壞的結束、`RequestFailed` 當場交出失敗、放掉 pipe；別的載入的結束照舊交出去；超過上限（測試裡調小）或配置失敗是網路錯誤、放掉 pipe，那一筆留到結束來了再拿掉（好的結束先到的當場拿掉）；`Content-Length` 先配好（不超過上限）；renderer 結束（`Shutdown`、main thread 走了）時放掉每一個、之後的也不收；dedicated worker 的主 script 收齊才交出一則 `DedicatedWorkerScript` 給 worker 的 thread，shared worker 的 `CreateSharedWorker` 收齊才交給 main thread（失敗的、整個來的當場交），之前收到結束那個 worker 的 `TerminateSharedWorker` 時放掉它和 pipe、別的 worker 的不動；shared worker 的 thread 檢查和解碼 script（status、MIME、nosniff，classic 的 `data:`、`blob:` 不限），不過的告訴 Browser script 失敗、不建 engine | `cargo test -p renderer --lib -- body_collector task_queue::tests::a_ worker_thread::tests::a_` |
| Browser：已經送出要收齊的開頭的載入被取消、client 走了、送開頭時同時被取消，都送失敗（同步的載入也是）；不串流的載入的 body 不論長短都經過 pipe 整個交給 renderer，不記在預算上；沒有回應的交出一則失敗；串流的照舊（開頭和結束交給發出請求的 thread）；同步的載入由 Browser 跟著轉址（在 handle 存好之前到的也是）、記下來和開頭一起送，沒有回應的失敗也帶著；worker 的主 script 照開頭檢查 COEP、記下 worker 的政策，body 經過 pipe（經過轉址、長的也是），開頭送出後被取消時送失敗；shared worker 的主 script 的開頭和 pipe 隨 `CreateSharedWorker` 交給 worker 的 renderer、結束隨後轉給它，沒有回應的、client 沒結束就被放掉的是失敗；MIME type 不對的也交給 worker 的 renderer 去擋；`blob:` URL 的（子資源、同步的、worker 的主 script、串流的、shared worker 的主 script）也一樣經過 pipe，不在請求的一方的 partition 裡的、不在了的是失敗；Browser 沒有 `bodies` 這個預算 | `cargo test -p browser --lib -- render_process_host::tests::a_ shared_worker::tests::` |
| `net` 的 `blob:` URL 的載入：開頭（有時間）、pipe、結束，在記憶體裡的（比 pipe 長的）和在 blob storage 裡的都是；storage 給的比 blob 長或短是失敗（訊息帶網址）；不在的沒有開頭；子資源只載入自己的 partition 的、撤銷之後不載入，導覽和 UI thread 排的（shared worker 的主 script）到 UI thread 忘掉之前都載入 | `cargo test -p net --test it blob_loads`、`cargo test -p net --lib blob_source` |
| 導覽到 `blob:` URL：文件有做它的文件的 policy container（top-level 的 COOP 照它比）；被 sandbox 的 popup 照樣載入做它的文件有 COOP 的 blob（回應本身沒有 COOP） | `cargo test -p browser --test it cross_origin_opener_policy:: cross_origin_embedder_policy::a_blob` |
| 1 KiB 和 1 MiB 的 script、worker 自己的 script 和 `importScripts`、main thread 的同步 XHR 的訊息和複製（開頭、pipe、結束；main 或 worker 只收到一則，同步的只醒一次） | `cargo test -p shell --test it hot_paths::` |
| 200 MiB 的 `<script>`、`<img>`、main thread 和 worker 的同步 XHR、`blob:` URL 的 `fetch()` 成功，8 個 120 MiB 的 `<img>` 同時載入不結束 renderer，1100 MiB 的 `<img>` 在 renderer 的上限停下、renderer 照常；dedicated 和 shared worker 的 200 MiB 的主 script 跑得起來，停住時 Browser 只留 pipe 的量 | `python3 scripts/test.py boundary script image sync-xhr worker shared-worker blob` |
| 很多個小的子資源、幾個中的子資源的載入時間（和 Chrome，或 `--against` 別的版本） | `python3 scripts/bench.py ipc --cases small-scripts,medium-scripts` |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 1a（2026-12-15，Linux：Fedora 45，Ryzen AI 9 HX 370，24 核、62 GiB，Rust 1.99.0）

做了什麼：
- `net`：`NetworkContext::load_buffered` 和 `BufferedLoaderClient`（`on_receive_redirect`、`on_whole`、`on_receive_response(head, first, rest)`、`on_complete`）。讀 body 的是新的 `buffered.rs`：`fill` 讀到結尾或超過 `BODY_PIPE_CAPACITY`，超過的那一段在容量的地方切開（`Bytes::split_off`，不複製），所以 Browser 留的剛好不超過容量；`pump` 是原本 `stream_body` 寫 pipe 的迴圈，搬過來兩條路共用。讀到的開頭照 `fetch_with_options` 記在預算上：整個的交出去之後還，開頭交出去就還，pipe 裡的和串流的載入一樣不記。還沒有人用它，頁面看到的行為不變。
- 模型：`crates/protocol/tla/Bodies.tla`，`check.py` 加上它的兩個規模和九個 mutation。開頭記著 `net` 的 `buffered.rs`；Browser 和 renderer 收齊的檔案 1b 寫好時加上。
- 模型找到一個設計上要改的地方，寫進 `README.md` 的第 1 段的「Browser」：已經送出開頭的載入被取消時，Browser 照 A1 的規則什麼都不說，IO thread 表裡那一筆會一直等。改成送失敗（1b 做）。

模型（`test.py tla --crate protocol`）：
- 不拿掉任何部分：一個載入、門檻 1、body 最長 4、pipe 容量 1、上限 2 時 506 個狀態，兩個載入、body 最長 3 時 120,527 個，都成立；另外用兩個載入、門檻 2、body 最長 4、容量 2、上限 3 跑了一次（178,394 個狀態，2 秒），也成立，這個規模沒有放進 `check.py`（`limit_keeps_pipe` 在它上面找不到反例：body 剛好寫完，寫不會卡住）。
- 九個 mutation 在兩個規模上都給出預期的反例（`limit_keeps_pipe` 的第二個規模用 body 最長 4）。看過 `forget_started` 的反例：送出請求、放棄、Browser 讀滿門檻送出開頭、收到取消（什麼都不說、pipe 結束）、開頭到了 IO thread，之後沒有東西會讓那一筆離開。

新的測試：`net` 的 `tests/it/buffered.rs` 15 個。

mutation test（`mutants-1a.toml`，12 條，都抓到；`test.py mutate` 只報 `buffered::` 有測試失敗，括號裡是針對那一條寫的測試，沒有逐條確認失敗的是哪一個）：超過的那一段沒有切開（`a_body_past_a_pipe_comes_as_its_first_part_and_a_pipe`）；多留一個 byte 才交出（同上）；剛好等於容量也當成超過（`a_body_of_a_whole_pipe_comes_whole`）；容量以內的失敗當成結尾（`a_short_body_that_fails_fails_whole`）；超過預算照樣讀（`a_body_past_its_budget_fails_whole`）；沒記在預算上（`a_body_within_a_pipe_is_charged_until_it_is_told`）；整個的回應沒有設 `response_end`（第一次沒抓到：`a_body_within_a_pipe_comes_whole_and_nothing_more` 只比 `response_end >= receive_headers_end`，`http` 先把 `response_end` 設成 head 到的時間，所以照樣成立；補了 `a_whole_body_is_timed_to_its_end`，body 比 head 晚 150 ms）；本機的 scheme 沒有把 head 的時間設成結尾（`a_local_scheme_is_timed_whole`，同時補的）；超過的那一段沒寫進 pipe（`a_body_past_a_pipe_comes_as_its_first_part_and_a_pipe`）；整個的在交出之前就還預算（`a_body_within_a_pipe_is_charged_until_it_is_told`）；開頭的預算留到 pipe 寫完（`a_long_body_is_charged_its_first_part_until_it_is_told`，等滿 30 秒）；轉址不等（`a_load_that_waits_at_a_redirect_goes_on_when_told`）。

跑過的檢查：`cargo test -p net`（224 個整合測試、190 個單元測試）；`cargo clippy -p net --all-targets -- -D warnings`；`cargo fmt --check`；`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`、`tla`。

### 1b（2026-12-15，Linux：Fedora 45，Ryzen AI 9 HX 370，24 核、62 GiB，Rust 1.99.0）

做了什麼：
- 協定：`ResourceResponseHead` 加上 `collect`：Browser 讀滿 pipe 的容量時送它，`body` 是讀到的開頭（512 KiB），帶 pipe；結束照舊是 `ResourceComplete`。原本定的是一則新的訊息，做的時候改（`README.md` 第 6 條寫了理由：新的訊息要多兩個 `legacy_unbounded`，`sanity.py boundary` 不准）。
- Browser：不走串流的非同步載入（`LoadKey::Resource`，`stream_response` 是 false）改用 `load_buffered`，`BufferedResourceClient` 把讀到結尾的照舊用 `ResourceResponse` 交出、讀滿的送 `collect` 的開頭。`HeldLoad` 記著開頭送出了沒有（`body_started`）：送出之後被取消、client 走了、送開頭的同時被取消，都送 `RequestFailed`（`end_unanswered`），原本是什麼都不說。
- renderer：IO thread 的 `body_collector.rs`（`BodyCollector`，記在 `MainThreadScheduler` 上），`deliver_locally` 先經過它。pipe 的結尾和好的結束都到了才交出一則 `ResourceResponse`，`response_end` 和 `encoded_body_length` 照結束的；上限 1 GiB，超過或配置失敗是 `ERR_INSUFFICIENT_RESOURCES`。表加了一把鎖（`README.md` 的第 1 段的「renderer」寫了理由：`--single-process` 時寫 pipe 的 network service 的 thread 也會呼叫它）。
- worker 的同步 XHR 和 `importScripts` 也走 `FetchResource`，這一步就跟著改了（原本排在第 2 段；`README.md` 第 1 段的「Browser」）。
- 模型：`Bodies.tla` 的開頭加上 `body_collector.rs`；Browser 的 `HeldLoad` 在 `render_process_host.rs`，那個檔案常為了別的事改，不記指紋，由它的測試守。

注意到的：
- 長的本機 scheme 的 body（超過 512 KiB 的 `data:`、`file:`）`receive_headers_end` 是開頭讀滿的時間，不是結尾（整個的那條路兩個一樣，1a 的 `a_local_scheme_is_timed_whole`）。看得到的只有 DevTools 的 Network 的時間（子資源沒有 Resource Timing），沒有改。
- Chrome 的 renderer 在 `image-past-the-renderers-limit` 只到約 200 MiB：零不是圖，它在結尾之前就放棄了；machopo 收到上限才停（約 1.1 GiB）。

新的測試：
- `renderer` 的 `body_collector.rs` 16 個、`task_queue.rs` 2 個（pipe 的 body 整個交給 main thread，結束先到、後到各一次；`Shutdown` 和 main thread 走了之後不收）。
- `browser` 的 `render_process_host.rs` 2 個（`a_load_whose_body_started_tells_the_renderer_it_failed_as_it_stops`；`a_long_body_comes_by_its_pipe_and_is_handed_over_whole`：1.5 MiB 經過真的 network service，預算的最高點不超過容量、最後歸零）。
- `shell` 的 `hot_paths::a_large_script` 改成新的路（main thread 只收到一則 `ResourceResponse`，複製的只有開頭的 512 KiB）。
- 壓力測試：`image-past-the-renderers-limit`（1100 MiB 的 `<img>`，machopo 和 Chrome for Testing 152 都通過）。

壓力測試（`test.py boundary script image sync-xhr worker`，`ci` profile）：`script-over-a-message`、`script-gzip`、`script-stalled`、`script-left-behind`、`image-over-a-message`、`image-removed`、`images-at-once`、`worker-sync-xhr-over-a-message` 從 `browser-memory`（或結束 renderer）變成通過，預期拿掉；每一個 renderer 的 body 預算最多 0.5 MiB（`images-at-once` 2.3 MiB：8 個同時，各一個開頭），原本到 128 MiB。`images-at-once` 原本時有時無地結束 renderer（佇列滿），這次連跑 4 次都通過，renderer 約 1,060 MiB。`sync-xhr-over-a-message`（main thread）和 `worker-scripts-stalled` 照舊是 `browser-memory`，第 2 段做。

mutation test（`mutants-1b.toml`，28 條，都抓到；`test.py mutate` 只報哪一組測試有失敗，括號裡是針對那一條寫的測試，沒有逐條確認失敗的是哪一個）：
- 收齊的一方（`body_collector.rs`，21 條）：pipe 的結尾就交出、不等結束（`an_end_that_comes_first_waits_for_the_pipes`）；結束就交出、不等 pipe（`a_body_read_to_its_end_is_handed_over_as_its_end_comes`）；壞的結束也等 pipe（`a_bad_end_fails_the_load_at_once`）；拿走別的載入的結束（`what_ends_another_load_goes_on`）；`RequestFailed` 不查表、或查到了不交出去（`a_failure_ends_the_load_and_goes_on`）；失敗過的那一筆的結束照樣交出去（`a_body_past_the_limit_fails_and_its_end_is_swallowed`）；沒有上限、剛好等於上限也算超過（`a_body_past_the_limit_fails_and_its_end_is_swallowed`、`a_body_of_the_limit_is_kept`）；超過上限時好的結束已經到了的留著、沒到的拿掉（`past_the_limit_after_a_good_end_nothing_is_kept`、`a_failure_after_the_limit_is_swallowed`）；開頭就超過時照樣收（`a_first_part_past_the_limit_fails_at_once`）；配置失敗不算失敗（`no_memory_for_the_body_fails_it`）；不照 `Content-Length` 先配、配到超過上限、不讀 `Content-Length`（`room_is_made_as_the_content_length_says`）；開始時不讀 pipe（`a_pipe_readable_at_once_is_read`）；`response_end`、`encoded_body_length` 不照結束的（`a_body_read_to_its_end_is_handed_over_as_its_end_comes`）；關閉之後照樣收、關閉時不清表（`closing_lets_go_of_every_body_and_each_to_come`）。
- 接線（`task_queue.rs`，3 條）：pipe 的通知讀到了不交出去（`a_body_that_comes_by_its_pipe_is_handed_over_whole`）；`Shutdown`、main thread 走了之後照樣收（`a_renderer_that_ends_collects_no_body`）。
- Browser（`render_process_host.rs`，4 條）：開頭送出之後被停下什麼都不說、不記開頭送出了、送開頭的同時被取消什麼都不說、認不出開頭（`a_load_whose_body_started_tells_the_renderer_it_failed_as_it_stops`）。
- 第一次跑是 29 條，沒抓到「超過上限時 pipe 在鎖裡放掉」：被換掉的那一筆連同 pipe 本來就會放掉，只差拿著鎖的時間，是等價的。順便看出那裡只把 pipe 拿到鎖外面，收到的 body 反而在鎖裡放掉，改成整筆拿出來（和檔案的其他地方一樣），等價的那條拿掉、記進 `docs/test-gaps.md`；排版改了的兩條（超過上限時那一筆留著或拿掉）重跑，都抓到。

跑過的檢查：`cargo test -p renderer`（274 個單元測試）、`-p browser`（231 個單元測試、387 個整合測試）、`-p protocol`（72、19、6 個）；`cargo test -p shell --test it hot_paths::`（15 個）；`cargo clippy -p renderer -p browser -p protocol -p shell --all-targets -- -D warnings`；`cargo fmt --check`；`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`、`tla`；`protocol_overview.py --check`；`test.py tla --crate protocol`（模型和九個 mutation 都照預期）；壓力測試同上。

### 1c（2026-12-15，Linux：Fedora 45，Ryzen AI 9 HX 370，24 核、62 GiB，Rust 1.99.0）

做了什麼：
- `bench.py ipc` 加 `small-scripts`（一次加進 200 個 2 KiB 的 `<script>`，等每個都 `load`，每個 script 幾 µs）和 `medium-scripts`（一次 48 個 256 KiB 的，MiB/s），`ipc_test.py` 跟著加（頁面的大小、一起加的 script 有沒跑的是錯誤；17 個測試）。`medium-scripts` 原本定一次 16 個，對 Chrome 先跑一次時 machopo 一次只要約 5 ms，不到工具要的 10 ms，改成 48 個（`README.md` 第 9 條）。
- 先對 Chrome for Testing 152 跑了一次（`--runs 1`，`medium-scripts` 還是 16 個）：`small-scripts` machopo 每個 script 204.8 µs、Chrome 612.0 µs；`medium-scripts` 778.5 MiB/s、Chrome 277.1 MiB/s；`script`（8 MiB）846.6 MiB/s、Chrome 544.2 MiB/s。
- 量門檻：`bench.py ipc --against 0215-threshold-0 --runs 5`。`0215-threshold-0`（`9f603133`）是在 1b 的 commit 上只改 `net` 的 `buffered.rs` 一行（門檻 0，每個 body 都走 pipe）的暫時 commit，只在本機，量完刪掉；`../machopo-against` 停在它上面。

| case | 單位 | 一律開 pipe（門檻 0） | 留門檻（512 KiB） | 留門檻的時間 ÷ 一律開 pipe 的 |
| --- | --- | --- | --- | --- |
| `fetch-body` | MiB/s | 2782.6（2644.6–2909.1） | 2819.4（2689.1–2963.0） | 0.99 |
| `script` | MiB/s | 1045.8（1012.7–1066.7） | 1059.6（1025.6–1066.7） | 0.99 |
| `small-scripts` | µs | 177.0（175.0–180.5） | 181.7（174.5–192.5） | 1.03 |
| `medium-scripts` | MiB/s | 912.6（888.9–944.9） | 1000.0（930.2–1025.6） | 0.91 |
| `frame-round-trip` | µs | 31.2（30.8–31.8） | 30.7（30.0–31.4） | 0.98 |
| `cookie-round-trip` | µs | 12.1（11.9–12.2） | 12.3（12.0–12.6） | 1.02 |
| `post-message` | MiB/s | 1608.0（1584.2–1624.4） | 1596.0（1576.4–1616.2） | 1.01 |

  中位數（95% 區間），5 次、每次 10 個值。`medium-scripts` 每一次的中位數：一律開 pipe 805.4、948.6、926.7、909.1、960.0，留門檻 839.2、1043.5、1021.3、1012.7、869.6。
- 判斷：照第 9 條的規則（一律開 pipe 在任一個 case 比較慢、而且區間不重疊才留門檻），兩個新的 case 的區間都重疊，要改成一律開 pipe。它和目標 5 的「訊息數和複製次數不比今天多」衝突，問了使用者，確認照規則（2026-12-15；`README.md` 第 1 條和目標 5 改寫）。
- 改成一律開 pipe：`net` 退回 1a 之前（拿掉 `buffered.rs`、`load_buffered`、`BufferedLoaderClient` 和它的 15 個測試）；Browser 的 `BufferedResourceClient` 和串流的 `StreamingResourceClient` 併成 `ResourceClient`（`collect`；要收齊的載入沒有回應時交出一則失敗的 `ResourceResponse`，因為等的一方等的是它；串流的照舊只送 `ResourceComplete`）；模型拿掉門檻（`Threshold`、`kept`、`ReadEnd`、不變式 `BrowserWithinThreshold`、mutation `keep_past_threshold`），Browser 拿到回應就送開頭（`Respond`），開頭記的檔案只剩 `body_collector.rs`。
- 跟著改的測試：`hot_paths` 的 `a_small_script`、`a_workers_imported_script`（`ResourceResponse` 換成 `ResourceResponseHead` 和 `ResourceComplete`，複製的三個 span 從 network service 的 thread 移到 Browser 的 IO thread，main 或 worker 一樣只收到一則）和 `a_large_script`（1 MiB 都在 pipe 裡，沒有 region）；Browser 的 `what_a_renderer_has_kept_is_charged_to_it` 拿掉子資源的那一個（不記了，由下面的測試守著 `peak() == 0`）；`renderer_process` 的 `what_the_browser_sends_a_renderer_process_that_is_large_goes_by_shared_memory` 原本用 300 KiB 的 script，script 不再整個送，改成 IndexedDB 存一個 300 KiB 的字串再讀回來（不受這份 RFC 影響）。`shell` 的 `automation_pipe::what_each_renderer_has_kept_is_read` 原本拿一個 100 KB 的 script 證明 body 記在 renderer 的預算上，改成 main thread 的同步 XHR（第 2 段會再改）。

注意到的：
- 1b 記的本機 scheme 的時間：現在每個不串流的 `data:`、`file:` 子資源的 `receive_headers_end` 都是回應的開頭做好的時間（串流的載入本來就這樣記，`fetch()` 也是），不只長的；1a 的 `a_local_scheme_is_timed_whole` 跟著 `net` 的那部分拿掉了。一樣只有 DevTools 的 Network 看得到，沒有改。

模型（`test.py tla --crate protocol`）：不拿掉任何部分時，一個載入 765 個狀態、兩個載入 347,591 個，都成立；八個 mutation 在兩個規模上都給出預期的反例。

新的測試：
- `browser` 的 `render_process_host.rs`：`a_body_comes_by_its_pipe_and_is_handed_over_whole`（1b 的 `a_long_body_comes_by_its_pipe_and_is_handed_over_whole` 改名，加上短的 body 和連不上的網址）、`a_streaming_load_is_told_as_it_goes`（新的：串流的載入的開頭和結束交給發出請求的 thread，連不上的只收到結束）。

mutation test（`mutants-1c.toml`，6 條，都抓到）：要收齊的載入沒標 `collect`、串流的載入標了 `collect`、開頭沒照 `self.collect` 標（`a_body_comes_by_its_pipe_and_is_handed_over_whole`）；開頭送出了沒記（同上，好的載入被當成沒有回應）；串流的載入沒有回應也交出 `ResourceResponse`、要收齊的載入沒有回應只送結束（`a_streaming_load_is_told_as_it_goes`、`a_body_comes_by_its_pipe_and_is_handed_over_whole`；串流的那兩條等滿 30 秒才失敗）。

壓力測試（`ci` profile）：`test.py boundary script image sync-xhr worker` 13 個都照預期，每一個 renderer 的 body 預算最多 0（1b 是 0.5 MiB，`images-at-once` 2.3 MiB）；`sync-xhr-over-a-message`（main thread）和 `worker-scripts-stalled` 照舊是 `browser-memory`，第 2 段做。整套 66 個，`long-window-name` 以外都照預期：它非預期地通過（Browser 長了 122 MiB，上限 128 MiB），和 RFC 0211 從第 2a 段起記的一樣，不是這裡改的。`--explore 20` 20 個都照預期（8 個 `DetachUnknownFrame`、7 個 `SrcdocOfUnknownFrame`、5 個通過）。

跑過的檢查：`cargo test --workspace --no-fail-fast`（70 個 binary、7,659 個測試通過、2 個 ignored）；之前一次沒有 `--no-fail-fast` 的在 `shell` 停下：`automation_pipe::what_each_renderer_has_kept_is_read`（上面改了）和 `blob_registry::indexed_db_blobs_persist_across_reopen_self_copy_delete_and_keypaths`（`open profile 2: InUse`，`docs/test-gaps.md` 記著的那個，單獨跑和整個 `shell` 的 binary 再跑兩次都過；那一列的次數更新了）。`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`；`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`、`tla`；`protocol_overview.py --check`；`test.py tla --crate protocol`（上面）；`scripts/bench/ipc/ipc_test.py`（17 個）。

WPT（`test.py wpt fetch/ xhr/ workers/ html/semantics/scripting-1/ css/css-fonts/`，清單裡的 1,847 個測試、18,240 個子測試；1b 沒有跑，第 1 段結束時一起跑）：
- 非預期地失敗只有 `xhr/send-content-type-string.htm` 的「Content-Type 2」（「Content-Type 1」非預期地通過）：RFC 0211 的 `progress.md` 記過的那個，兩個 iframe 哪一個先 `load` 決定子測試的編號，在 RFC 0211 之前的 `f7daec02` 上也一樣，沒有改 `.ini`。
- 非預期地通過 7 個，再跑 3 次都一樣，照跑到的改了 `.ini`（拿掉 5 個檔案、2 個檔案各拿掉一個子測試）：`html/semantics/scripting-1/` 的 `module/instantiation-error-8.html`、`moving-between-documents-during-evaluation.html`、`template-for/template-for-reverse.html`；`workers/semantics/` 的 `encodings/003.html`、`xhr/005.html`、`structured-clone/dedicated.html` 和 `shared.html` 的「A subclass instance will be received as its closest transferable superclass」。沒有確認是不是這一段造成的：WPT 從 2026-12-11 起不在每天的 CI 上，這幾個 `.ini` 是 11 月或 12-10 寫的，之間別的 RFC 可能已經讓它們通過；要確認得在 0215 之前的版本上建一份再跑，沒有做。後兩個是 structured clone，`template-for` 是 HTML 的 partial update，看起來和載入無關。
- `fetch/api/cors/cors-keepalive.any.html` 和 `workers/baseurl/alpha/xhr-in-moduleworker.html` 是 `.ini` 列著的 known intermittent。

### 2a（2026-12-15，Linux：Fedora 45，Ryzen AI 9 HX 370，24 核、62 GiB，Rust 1.99.0）

做了什麼：
- 協定：`SyncResourceResponse` 加上 `body_pipe`（第 10 條）：有 pipe 時 `result` 是回應的開頭、`body` 是空的，之後一則 `ResourceComplete`；沒有回應的照舊一則失敗、沒有 pipe。`@boundary` 改成 `legacy-unbounded+pipe`，`ResourceComplete` 也是 `FetchResourceSync` 的回答。
- Browser：同步的載入改走和其他不串流的載入同一個 `ResourceClient`（`AtRedirects::Wait`）。轉址照舊由 Browser 自己跟：`ResourceClient` 記下來（`followed`），收到回應時和開頭一起放進 `SyncResourceResponse`，沒有回應的失敗也帶著；跟轉址的 `follow_redirect` 是原本 `SyncResource` 那個 closure 裡的程式搬出來的（handle 還沒存好時記 `follow_when_started`）。`LoadKey` 加 `request_id()` 和 `start()`（照種類做開頭的訊息）；帶 pipe 的 `SyncResourceResponse` 也算開頭送出了（`body_started`），之後被取消時送 `RequestFailed`。不記在預算上了。
- renderer：收齊的一方的表多記一項「收完交出哪一種」（`Answer::Resource`、`Answer::Sync(redirects)`），`whole`、`failed` 照它做 `ResourceResponse` 或 `SyncResourceResponse`；`deliver_locally` 認得帶 pipe 的 `SyncResourceResponse`，和 `collect` 的開頭走同一個 `collect`。收完的 `SyncResourceResponse` 照舊經過 `route_locally` 的 `post_reply` 交給等著的 main thread，它只醒一次、不排 task。`RequestFailed` 照第 6 條原樣交出去，同步的等待本來就收它（`NetworkError`）。
- 模型：`Bodies.tla` 只改開頭的說明（加上同步 XHR：它的開頭就是模型裡的「part」，協定的結構沒變），指紋更新。
- `net` 的 `fetch_with_redirects`、`fetch_with_redirects_and_body`、`fetch_with_redirects_and_options` 在 `net` 外面沒有人用了（只剩 `net` 的 `tests/it/redirects.rs`）。沒有拿掉：2b 之後 `fetch_with_options`（`Listener::Whole`）在 `net` 外面也沒有人用，到時候連同收齊和預算一起拿掉，`redirects.rs` 換成 client 的 API。

跟著改的測試：
- `browser` 的 `what_a_renderer_has_kept_is_charged_to_it` 拿掉同步 XHR 的那一個（不記了），剩 dedicated worker 的 script（2b 再改）。
- `shell` 的 `automation_pipe::what_each_renderer_has_kept_is_read`：1c 改成同步 XHR，現在它不記在預算上了。先試 100 KB 的 `blob:`（在記憶體裡的 blob 直接整個交出，不記）、頁面留著的 `Blob`（只在 renderer 裡，不向 Browser 登記），都讀不到；改成 `BroadcastChannel` 送一個 100 KB 的 `Blob`：Browser 收到時記在 `blobs` 上、交出去就還，讀 `peak`。這條路 2b 和第 3 段都不動。
- `hot_paths::a_sync_xhr`：多一則 `ResourceComplete`，複製的三個 span 從 network service 的 thread 移到 Browser 的 IO thread（和 `a_small_script` 一樣），main thread 照舊一次 `SyncCall`。
- 壓力測試 `sync-xhr-over-a-message` 拿掉預期，說明改成和 worker 的那個一樣。

新的測試：
- `browser` 的 `render_process_host.rs`：`a_sync_loads_body_comes_by_its_pipe_and_answers_its_wait_once`（經過真的 network service：1.5 MiB 經過一次轉址、短的、連不上的、轉址到連不上的，各只收到一則 `SyncResourceResponse`，轉址數對、body 對，main thread 的佇列是空的，預算的最高點是 0）；`a_sync_loads_redirect_before_its_handle_is_followed_as_it_comes`；`a_load_whose_body_started_tells_the_renderer_it_failed_as_it_stops` 加上同步的載入（等著的呼叫收到 `RequestFailed`）。
- `renderer`：`body_collector.rs` 的 `a_sync_loads_body_or_failure_is_its_answer`（結束先到、pipe 先到各一次，壞的結束，超過上限）；`task_queue.rs` 的 `a_sync_loads_wait_is_answered_once_its_body_is_whole`（body 收齊之前等的呼叫拿不到東西，之後一則，不排 task）。

mutation test（`mutants-2a.toml`，15 條，都抓到）：
- Browser（7 條，`a_sync_loads_*`、`a_load_whose_body_started_*`）：同步的開頭沒帶 pipe；轉址沒記；轉址沒跟（等滿 30 秒）；轉址告訴 renderer 而不是自己跟；handle 存好之前到的轉址沒記 `follow_when_started`；帶 pipe 的 `SyncResourceResponse` 不算開頭送出了；沒有回應的失敗沒帶轉址。
- renderer 的接線（3 條，同一組 Browser 的測試，它們用同一個 process 裡的 renderer）：帶 pipe 的 `SyncResourceResponse` 沒交給收齊的一方；收成 `Answer::Resource`（等滿 30 秒）；轉址在收齊的一方弄丟。
- 收齊的一方（5 條，`body_collector::tests::a_sync`，最後一條加上 `task_queue::tests::a_sync`）：pipe 後到、結束後到、超過上限、壞的結束各自交出 `ResourceResponse` 而不是 `SyncResourceResponse`；`answered` 把同步的做成 `ResourceResponse`。

壓力測試（`ci` profile）：`test.py boundary script image sync-xhr worker` 13 個都照預期；`sync-xhr-over-a-message` 通過（Browser 長了 19 MiB，原本到 128 MiB 就失敗；renderer 496 MiB），每一個 renderer 的 body 預算最多 0。`worker-scripts-stalled` 照舊是 `browser-memory`，2b 做。

WPT（`test.py wpt xhr/`，434 個測試、2,279 個子測試）：非預期的只有 `xhr/send-content-type-string.htm` 的兩個 iframe 先後互換（1c 記的那個），沒有改 `.ini`。

注意到的：`shell` 的整個 `it` 用 `MACHOPO_SINGLE_PROCESS=1` 跑時，`automation_pipe::discovery_tells_of_the_tabs` 和 `a_frames_renderer_that_goes_is_told_of_with_how` 失敗：兩個都要 renderer 是自己的 process（讀 pid、讓它 abort、從外面殺掉），單一 process 時沒有 pid，和這一步無關；其他 1,052 個通過。

跑過的檢查：`cargo test -p renderer`（276 個單元測試）、`-p browser`（234 個單元測試、387 個整合測試）、`-p protocol`（72、19、6 個）、`-p net`（190 個單元測試、209 個整合測試）；`cargo test -p shell --test it`（1,054 個）；`cargo clippy -p renderer -p browser -p protocol -p shell --all-targets -- -D warnings`；`cargo fmt --check`；`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`、`tla`；`protocol_overview.py --check`；`test.py tla --crate protocol`（模型和八個 mutation 都照預期）；壓力測試和 WPT 同上。

### 2b（2026-12-15，Linux：Fedora 45，Ryzen AI 9 HX 370，24 核、62 GiB，Rust 1.99.0）

做了什麼：
- 協定：`DedicatedWorkerScript` 加上 `body_pipe`（第 10 條，和 2a 的 `SyncResourceResponse` 一樣）。`SharedWorkerInit` 的 `url` 和 `source` 換成 `result`（回應的開頭；`blob:` 的帶整個 body）和 `body_pipe`（第 12 條），worker 的網址是回應的網址（轉址之後的）；它帶 pipe，所以不再 `Clone`、`PartialEq`。兩則的 `@boundary` 改成 `legacy-unbounded+pipe`；`ResourceComplete` 也是 `DedicatedWorkerCreated` 的、`CreateSharedWorker` 的（它的 `browser_request_id`、worker 的 token）回答。
- Browser，dedicated worker：主 script 改走 `ResourceClient`（`for_worker_script`，`AtRedirects::Follow`，轉址照舊由 `net` 跟）。COEP 的檢查從收齊之後改成開頭到的時候（`WorkerScriptCheck::check_head`，Chromium 的 `DedicatedWorkerHost::CheckCOEP` 也是看開頭）：擋下的回答失敗、放掉 pipe（載入停下）；過的記下 worker 的 COEP 和 referrer policy。`LoadKey::start` 做帶 pipe 的 `DedicatedWorkerScript`，它也算開頭送出了，之後被取消時送 `RequestFailed`。`blob:` 的照舊整個收、照舊檢查。
- Browser，shared worker：`SharedWorkerService` 用 `load_with_options` 載入主 script，新的 `SharedWorkerScriptClient` 在 network service 的 thread 上依序告訴 UI thread：回應的開頭和 pipe（`ContentsEvent::SharedWorkerScriptFetched` 多一個 `body_pipe`），或沒有回應的失敗；之後是結束（新的 `ContentsEvent::SharedWorkerScriptEnded`）；沒有結束就被放掉（載入的 task 沒了）時補一個失敗，因為收 body 的 renderer 等著結束。UI thread 照舊只從開頭決定 COEP、referrer policy、process，不再呼叫 renderer 的 `decode_*_worker_script`，把開頭和 pipe 放進 `CreateSharedWorker`，記下那個 worker 的「結束要送到哪個 renderer、哪個請求的」（`script_ends`），結束來了就送 `ResourceComplete`（`request_id` 是 `browser_request_id`，`worker` 是它的 token）；worker 在那之前不在了也照送，renderer 那邊收齊的一方等著它。不記在 client 的預算上了（`blob:` 的照舊記）。結束經過 UI thread 轉送，是因為開頭到了 UI thread 才挑 process：兩則都由 UI thread 照順序送，先後不會亂。`web_contents.rs`、`shell` 的 `browser_view.rs` 和 `automation_session.rs` 處理新的事件，`site_instance.rs` 多一個 `on_shared_worker_script_ended`。
- renderer：收齊的一方的「收完交出哪一種」多兩種：`Answer::DedicatedWorkerScript(worker)`、`Answer::SharedWorker(init)`（收完把 `result` 換成整個 body、拿掉 pipe）。`deliver_locally` 認得帶 pipe 的 `DedicatedWorkerScript`（交給 worker 的 thread）和 `CreateSharedWorker`（交給 main thread；失敗的、沒有 pipe 的照舊直接交）。shared worker 的 thread 在建 engine 之前用 `decode_classic_worker_script`、`decode_module_worker_script` 檢查和解碼（原本 Browser 呼叫的那兩個，改成 `pub(crate)`），不過的照語法錯誤的路回報 `SharedWorkerScriptFailed`（Chromium 也是在 worker thread 上查 status、MIME 和解碼）。
- 做的時候發現的：`CreateSharedWorker` 在 IO thread 等 script 的時候，Browser 若結束那個 worker（client 都走了）送 `TerminateSharedWorker`，它不經過收齊的一方、先到 main thread，main thread 那時沒有這個 worker、什麼都不做；script 收齊之後 `CreateSharedWorker` 才到，建出一個沒有人要的 worker。改成收齊的一方看到 `TerminateSharedWorker` 時放掉那個 worker 正在收的（連同 pipe，Browser 的載入因此停下），`TerminateSharedWorker` 照舊交出去，之後到的 `ResourceComplete` 沒有去處、丟掉（Chromium 結束 worker 時也取消它的主 script 的載入）。這是第 12 條的做法帶出來的順序問題，不是設計改變，沒有改 RFC 正文。
- `shared_worker.rs` 的 `HostState::FetchingScript` 的註解說「丟掉 `_load` 會取消載入」，但 `net` 的 `LoadHandle` 被丟掉時載入繼續跑；照現在的行為改寫：沒有 worker 收的回應連同 pipe 被丟掉，載入在那裡停下。
- `net`：照 2a 記的，拿掉在 `net` 外面已經沒有人用的整個 body 的 API：`fetch`、`fetch_with_body`、`fetch_with_options`、`fetch_with_redirects`、`fetch_with_redirects_and_body`、`fetch_with_redirects_and_options`、`Listener::Whole`（`Listener` 只剩 client，改成 struct）和 `collect`；`url_loader::Response` 的 `local` 跟著拿掉（只有 `collect` 讀它，1c 記的本機 scheme 的時間）。`charge_whole_body`、`MAX_WHOLE_BODY_BYTES` 留給 `blob:`（第 3 段）。`net` 的整合測試改用新的 `tests/it/whole.rs`：用 client 的 API 載入、在自己的 thread 上把 pipe 讀到結尾，交回和原本 `fetch` 一樣的 `LoadResult`（`response_end` 照 renderer 收齊的一方記成結束的時間）；`whole_bodies.rs` 拿掉只測被拿掉的行為的三個（網路的 body 記在預算上、超過預算、超過一則訊息），留 `blob:` 的；`timing.rs` 的 `a_local_scheme_is_timed_as_a_whole_and_named` 改成 `a_local_scheme_is_timed_without_a_connection_and_named`，不再要開頭和結束同一個時間。
- 模型：`Bodies.tla` 改開頭的說明（加上 worker 的主 script；shared worker 的開頭和結束由 UI thread 送；worker 在 script 收齊之前結束時放掉那一筆和 pipe，沒有放進模型，由收齊的一方和 IO thread 的測試守），指紋更新。

跟著改的測試：
- `browser` 的 `what_a_renderer_has_kept_is_charged_to_it`：dedicated worker 的 script 不記了，改成 renderer 登記的 `blob:` URL 的 body（Browser 從 blob 的 pipe 收齊、記在預算上）。
- `browser` 的 `shared_worker.rs`：`a_workers_script_is_charged_to_the_client_that_asked` 改成 `a_workers_script_comes_by_its_pipe_to_the_workers_renderer`；`module_worker_preserves_request_url_and_rejects_non_js_mime_on_data` 改成 `..._leaves_its_mime_type_to_its_renderer`（`text/plain` 的 `data:` module 照樣送 `CreateSharedWorker`，worker 的 renderer 回報失敗時 client 收到 `error`）；呼叫 `on_shared_worker_script_fetched` 的都多一個 `body_pipe`。
- `renderer` 的 `a_shared_workers_start_is_answered_once` 的 `SharedWorkerInit` 改用 `result`。
- `hot_paths::a_workers_imported_script`：worker 自己的 script 也多一則 `ResourceComplete`（`Receive`、`Send` 各兩則）。
- `shell` 的 `workers::shared_worker_module_graph_destinations_credentials_data_and_errors`：`text/plain` 的 `blob:` module 的內容從 `export const z = 1;` 改成 classic、module 都能跑的 script：原本的內容當 classic 跑也是語法錯誤，module 被當成 classic 解碼時結果一樣是 `err`，測試看不出來（寫 mutation test 的時候看到的）。
- 壓力測試 `worker-scripts-stalled` 拿掉預期，頁面多一個主 script 停住的 shared worker。
- 新的壓力測試 `worker-script-over-a-message`：dedicated 和 shared worker 的主 script 各 200 MiB、跑得起來（分階段的表裡 2b 做完時看得到的）。原本的 `/big` 只有零，載入成功之後也是語法錯誤，頁面分不出載入失敗；`scripts/boundary/server.py` 的 `/big` 加上 `js`：前面是空白、最後一行 script 告訴頁面它跑了（`boundary_test.py` 加 `test_a_script_body_is_spaces_then_its_script`）。

新的測試：
- `browser` 的 `render_process_host.rs`：`a_workers_script_comes_by_its_pipe_and_its_head_is_checked`（經過真的 network service：1.5 MiB 經過一次轉址的交給 worker 的 thread 一則、body 對、worker 的 COEP 和 referrer policy 記下了；owner 要 `require-corp` 而回應沒有的，失敗是 `CoepFrameResourceNeedsCoepHeader`；連不上的；main thread 的佇列是空的，預算的最高點是 0）；`a_load_whose_body_started_tells_the_renderer_it_failed_as_it_stops` 加上 worker 的 script（worker 的 thread 收到 `RequestFailed`）。
- `browser` 的 `shared_worker.rs`：`a_workers_script_comes_by_its_pipe_to_the_workers_renderer`（經過真的 network service，3 倍 pipe 容量的 script 經過一次轉址：事件帶開頭和 pipe、body 是空的；worker 的 renderer（同一個 process 裡的）在結束之前什麼都沒交出，結束送到之後交出一則 `CreateSharedWorker`、body 對、沒有 pipe；client 的預算最高點是 0；回應沒來的是失敗、client 收到 `error`）；`a_blob_urls_script_is_charged_to_the_client_that_asked`（`BlobSource` 的 blob，整個交、沒有 pipe、記在 client 上）；`a_script_client_let_go_of_tells_a_failure`。
- `renderer`：`body_collector.rs` 的 `a_workers_script_or_failure_is_its_answer`、`a_shared_workers_start_comes_with_its_script_or_goes_with_the_worker`（收齊、失敗，`TerminateSharedWorker` 放掉那個 worker 的、不動別的 worker 的，之後的結束照原樣交出）；`task_queue.rs` 的 `a_workers_script_is_handed_to_its_thread_once_whole`、`a_shared_workers_start_is_handed_over_with_its_script`（收齊之前 main thread 拿不到；整個來的、失敗的當場交；結束 worker 之後 main thread 只收到 `TerminateSharedWorker`，pipe 被關掉）；`worker_thread.rs` 的 `a_workers_script_is_checked_and_decoded_on_its_thread`（status、MIME、失敗、`data:` 的 classic 和 module、BOM、網址是回應的），`a_shared_workers_start_is_answered_once` 加上 thread 擋下 script 的（回報失敗、不建 engine）。

mutation test（`mutants-2b.toml`，26 條，都抓到）：
- Browser，dedicated worker（6 條，`a_workers_script*`、`a_load_whose_body_started_*`）：開頭沒帶 pipe；開頭沒檢查；`for_worker_script` 沒留下檢查；worker 的 COEP 沒記下；轉址停下來等（等滿 30 秒）；帶 pipe 的 `DedicatedWorkerScript` 不算開頭送出了。
- Browser，shared worker（9 條，`shared_worker::tests::a_`）：client 送的開頭沒帶 pipe；沒記回應來了；沒有回應的當成結束；沒有結束就被放掉時什麼都不說；結束之後被放掉又說一次失敗；轉址停下來等；結束沒記要送給哪個 renderer；結束的請求編號錯；`blob:` 的沒記在 client 上。
- renderer 的接線（4 條，`task_queue::tests::a_workers_script`、`a_shared`）：帶 pipe 的 `DedicatedWorkerScript`、`CreateSharedWorker` 沒交給收齊的一方；失敗的 `CreateSharedWorker` 被丟掉；收齊的那一筆記成 window 的。
- 收齊的一方（5 條，`body_collector::tests::a_workers`、`a_shared`）：dedicated worker 的回答沒有它的 token；收完的 `CreateSharedWorker` 沒放進 body；`TerminateSharedWorker` 什麼都不放掉、把別的 worker 的也放掉、自己被吞掉。
- shared worker 的 thread（2 條）：擋下 script 時沒回報失敗（`worker_thread::tests::a_shared`）；module 的 script 用 classic 的規則解碼（`shell` 的 `workers::shared_worker_module_graph_*`，改了 `blob:` 的內容之後才抓得到，見上面）。

模型（`test.py tla --crate protocol`）：不拿掉任何部分時，一個載入 765 個狀態、兩個載入 347,591 個，都成立；八個 mutation 在兩個規模上都給出預期的反例。

跑完 mutation test 之後改的：`sanity.py boundary` 擋下 `on_script_ended` 新加的 `let _ =`（`#[expect(clippy::let_underscore_must_use)]`，不准多新的），改用 `WorkerHostPool::send_process`（送不出去時記 log，和結束 worker 的 `TerminateSharedWorker` 一樣）；`SharedWorkerInit` 拿掉兩個、加一個 `legacy_unbounded` 欄位，`PROTOCOL_LEGACY_UNBOUNDED` 的 `renderer.rs` 從 135 降成 134。規格裡「結束的請求編號錯」那一條的 `from` 跟著改，用 `--only` 再跑一次，抓到。

跑過的檢查（第 2 段做完）：`cargo test --workspace --no-fail-fast`（70 個 binary、7,668 個測試通過、2 個 ignored）；`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`（`net` 的測試裡改用 helper 之後多出來的 `&network` 用 `clippy --fix` 拿掉）；`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`、`tla`；`protocol_overview.py --check`；`test.py tla --crate protocol`（上面）。

壓力測試（`ci` profile）：整套 66 個，`long-window-name` 以外都照預期：它非預期地通過，和 1c 記的一樣，不是這裡改的。`worker-scripts-stalled` 通過（Browser 長了 34 MiB；shared worker 的 renderer 是 renderer 2），`sync-xhr-over-a-message`、`worker-sync-xhr-over-a-message` 照舊通過，每一個 renderer 的 body 預算最多 0。之後加的 `worker-script-over-a-message` 通過（Browser 長了 16 MiB，renderer 最多 702 MiB）；`--browser chrome`（Chrome for Testing 152.0.7977.82）也通過（長了 32 MiB）。`python3 scripts/boundary/boundary_test.py` 39 個通過。

WPT（`test.py wpt workers/ xhr/`，770 個測試、3,812 個子測試）：非預期的只有 `xhr/send-content-type-string.htm` 的兩個 iframe 先後互換（1c 記的那個），沒有改 `.ini`；`workers/baseurl/alpha/xhr-in-moduleworker.html` 是 `.ini` 列著的 known intermittent。

### 3a（2026-12-15，Linux：Fedora 45，Ryzen AI 9 HX 370，24 核、62 GiB，Rust 1.99.0）

做了什麼：
- `net`：`blob:` 的載入只剩一個入口（第 14 條）：`NetworkContext::load_blob_url(request, requester, client)` 和 shared worker 的主 script 用的 `load_blob_url_ui_ordered`，在呼叫的 thread 上當場查表（和 revoke 的先後照舊），之後在 network 的 thread 上用 `stream_body` 寫進一條新的 pipe（容量 `BODY_PIPE_CAPACITY`），和網路的載入一樣告訴 `UrlLoaderClient`；開頭的時間照本機的 scheme 記。在記憶體裡的 blob 是 `url_loader::Body::whole`，blob storage 的是新的 `Source::Blob`（`blob_source::BlobSourceBody`：讀 storage 給的 pipe，比 blob 長或短是 `NotReadable`，變成帶網址的 `Failed`）。拿掉 `load_blob_url_async`、`load_blob_url_ui_ordered_async`、同步的 `load_blob_url_ui_ordered`、`open_blob_url`、`drain_consumer_exact`、`relay_consumer_exact`、`charge_whole_body`、`MAX_WHOLE_BODY_BYTES`；只讀在記憶體裡的 blob 的同步的那一個改名 `read_blob_url`（只剩測試用）。
- Browser：`fetch_for_renderer` 的兩個 `blob:` 分支拿掉，`blob:` 的也用同一個 `ResourceClient`，只差呼叫 `load_blob_url`（帶 renderer 的 blob partition）；`answer_at_once` 只剩回答錯誤。shared worker 的 `blob:` 主 script 用 `SharedWorkerScriptClient`（`HostState::FetchingScript` 的 `_load` 不再是 `Option`）。導覽到 `blob:` URL 用 `NavigationClient`，照網路的導覽走 `NavigationResponseStarted`、`commit_response`：拿掉 `ContentsEvent::NavigationBlobLoaded`、`HeldCommit::Blob`、`on_navigation_blob_loaded*`；blob 的 policy container 和 top-level 的 COOP 的比較搬進 `commit_response`。`bodies` 的預算拿掉（第 15 條：`BudgetItem::Bodies`、`RendererBudget::bodies`、`bodies_budget`、`WorkerScriptCheck::check`）。
- 協定：`ResourceResponseHead` 拿掉 `body`（`legacy_unbounded` 少一個，`sanity.py` 的 `renderer.rs` 從 134 降成 133），`body_pipe` 不再是 `Option`。
- renderer：`EventSource`、`fetch()`、XHR 收到開頭時一定有 pipe，拿掉開頭帶著的那一段 body 的處理；`fetch()` 的沒有 body 的 status（101、103、204、205、304）照舊不登記串流。收齊的一方的 `start` 拿掉 `first`，pipe 不再是 `Option`（每一條路都帶 pipe）；`Content-Length` 先配好照舊。
- `shell` 的 `automation_session.rs`：`blob:` 的導覽現在也有結束，DevTools 的 Network 收到 `loadingFinished`（原本只有 `responseReceived`，和網路的導覽一樣了）。
- 文件：`limitations.md` 的「網路」拿掉 Browser 收齊 `blob:` 的 body 的那段和「隔離」的 (1) 的兩個 `blob:` 的例子；`architecture.md`、`test-gaps.md`、`shell` 的 `README.md`、`tests/boundary/README.md`、`boundary_test.py` 跟著拿掉 `bodies`。模型：`Bodies.tla` 讀過，開頭的部分本來就是 0 個位元組、整個的只有失敗，不用改，指紋更新。

做的時候發現的：
- 照網路的導覽走之後，被 sandbox 的 popup 導覽到「做它的文件有 COOP」的 blob 會被擋（`CoopSandboxedIframeCannotNavigateToCoopPage`）：blob 的文件的 COOP 是做它的文件的，原本的 `blob:` 的路不擋。Chromium 的 `SanitizeResponse` 只看回應本身的 header（記得的，這次沒有讀），blob 的回應沒有 COOP，不擋。改成 blob 的不擋，`cross_origin_opener_policy::documents_and_popups_have_their_opener_policy_and_a_sandboxed_popup_none` 加上這一種。
- 壓力測試 `blob-fetch-over-a-message` 照第 3 段的測試計畫拿掉預期之後還是失敗：失敗的地方不是載入，是登記。頁面在記憶體裡做的 200 MiB 的 blob，`createObjectURL` 時 renderer 把整個 blob 放在 `RegisterBlobUrl` 裡，超過一則訊息、送不出去（renderer 記一行 `a message the channel refused was dropped`），網址不存在，`fetch()` 是 `ERR_FILE_NOT_FOUND`。原本的預期說的「Browser 整個交回放不進一則訊息」也不是它失敗的原因（讀程式：`main` 的 renderer 一樣整個放進 `RegisterBlobUrl`）。預期放回去，說明改成登記；`limitations.md` 的「網路」記上這一項（三家的做法照讀到的原始碼：Chromium 的 `PublicURLManager::RegisterUrl` 只送 blob 的參照，位元組在 `BlobBytesProvider` 後面由 Browser 要；Firefox 的 `BroadcastBlobURLRegistration` 送 `IPCBlob` 的 stream；WebKit 建 `Blob` 時 `RegisterInternalBlobURL` 送部分，`createObjectURL` 只送兩個網址）。`createObjectURL()` 的登記在 `README.md` 的「不在範圍內」（B2），所以分階段的表、測試計畫和「預計解決的條目」裡的這一項照它改，留了理由。

新的測試：
- `net`：`tests/it/blob_loads.rs`（拿掉的 `whole_bodies.rs` 換成它）5 個：在記憶體裡的、比 pipe 長的 blob 經過 pipe（開頭有時間、protocol 是 `blob`）；blob storage 的；storage 給的比 blob 長或短是失敗、訊息帶網址；不在的沒有開頭（`FileNotFound`）；子資源只載入自己的 partition 的、撤銷之後不載入，導覽和 UI thread 排的到 UI thread 忘掉之前都載入。`blob_source.rs` 2 個（剛好 blob 的長度、不多不少；storage 還沒寫時等它，等不到 10 秒失敗）。
- `browser`：`render_process_host.rs` 的 `a_body_comes_by_its_pipe_and_is_handed_over_whole` 加上在記憶體裡的、blob storage 的、不在的、別的 partition 的 `blob:` URL；`a_sync_loads_body_comes_by_its_pipe_and_answers_its_wait_once`、`a_workers_script_comes_by_its_pipe_and_its_head_is_checked`、`a_streaming_load_is_told_as_it_goes` 各加上 `blob:` 的；`shared_worker.rs` 的 `a_blob_urls_script_is_charged_to_the_client_that_asked` 改成 `a_blob_urls_script_comes_by_its_pipe_as_any_other`（fixture 加 `started_worker`：等開頭和結束、交出 worker 的開始）；`cross_origin_opener_policy` 上面那一種。

跟著改的測試：
- `browser` 的 `what_a_renderer_has_kept_is_charged_to_it` 只剩 blob；`blob_url_ui_ordered_survives_io_revoke_until_ui_forget`、`shared_worker_rejects_mismatched_secure_context_and_propagates_flag`、`nested_worker_inherits_parent_worker_coep_and_opaque_blob_partition` 改成等 network 的 thread 的回答（原本同步拿到）。`bad_messages.rs`、`compromised_renderer_fuzz.rs` 和 `render_process_host.rs` 讀 blob 的地方改叫 `read_blob_url`。
- `renderer` 的 `body_collector.rs`：測試的 `started` 把開頭寫進 pipe；`a_first_part_past_the_limit_fails_at_once` 改名 `a_body_past_the_limit_as_it_starts_fails_at_once`；拿掉 `a_body_without_a_pipe_is_whole_as_its_end_comes`（沒有不帶 pipe 的了）。`task_queue.rs`、`eventsource.rs` 的測試跟著新的型別。
- `shell` 的 `automation_pipe::what_each_renderer_has_kept_is_read` 拿掉 `bodies`；`boundary_test.py` 的三個 fixture 改成 `blobs`。

mutation test（`mutants-3a.toml`，跑的時候 21 條，18 條抓到）：
- `net`（9 條，`blob_loads`、`blob_source`）：子資源的載入不看撤銷；UI thread 排的看撤銷；開頭沒有時間；沒告訴結束；讀失敗的訊息沒有網址；在記憶體裡的 body 少一半；比 blob 長的照收；比 blob 短的當成讀完；storage 寫了不叫醒（等滿 10 秒）。
- Browser（8 條）：renderer 的 `blob:` 載入送給網路、不帶 partition（`a_body_comes_by_its_pipe`）；shared worker 的 `blob:` 主 script 看撤銷、送給網路（`shared_worker::tests::a_blob_urls_script`、`blob_url_ui_ordered`）；導覽送給網路、sandbox 的 popup 擋 blob、blob 的文件的 COOP 照回應的、policy container 不是做它的文件的（`cross_origin_opener_policy::`、`cross_origin_embedder_policy::a_blob`）。
- 收齊的一方（1 條）：不照 `Content-Length` 先配（`no_memory_for_the_body_fails_it`）。
- 沒抓到 3 條：
  - `EventSource` 接上 pipe 之後自己再排一次讀：拿掉也一樣，`Consumer::watch` 在 pipe 已經能讀（或已經結束）時當場叫一次。等價，是 3a 之前就有的多一次，拿掉了，清單裡也拿掉（所以清單現在是 20 條）。
  - main thread 和 worker 的 `fetch()` 收到沒有 body 的 status 時不登記串流：頁面看不出來（`dom_api` 照 status 把 body 設成 null），拿掉時串流表裡留一筆沒人讀、也不會拿掉的；測試摸不到 renderer 的串流表。3a 之前就有、這裡只是重排，記進 `docs/test-gaps.md` 的「能補、還沒補的測試空缺」。

壓力測試（`ci` profile，`test.py boundary blob object`）：`object-churn`、`object-urls-at-once` 照預期；`blob-fetch-over-a-message` 照（放回去的）預期，見上面。每一個 renderer 的 `blobs` 最多 0。

WPT（`test.py wpt FileAPI/ fetch/api/basic/ fetch/range/blob.any.js fetch/orb/ fetch/corb/ html/cross-origin-opener-policy/ html/cross-origin-embedder-policy/ html/browsers/browsing-the-web/navigating-across-documents/ workers/ eventsource/`，1,104 個測試、5,725 個子測試）：沒有非預期的失敗；非預期地通過 4 個子測試，再跑 3 次都一樣，拿掉三個 `.ini`：`FileAPI/url/url-lifetime.html`（「Terminating worker revokes its URLs」「Removing an iframe revokes its URLs」）、`navigating-across-documents/abort-document-load.html`、`redirect-to-unparseable-url.html`。沒有確認是不是這一段造成的（`.ini` 是 11 月寫的，要確認得在之前的版本上建一份再跑，沒有做）；`url-lifetime` 的兩個和 `blob:` 的載入有關，可能是這一段。`replace-before-load/iframe-src.html`、`workers/baseurl/alpha/xhr-in-moduleworker.html` 是 `.ini` 列著的 known intermittent。

不穩定的測試：`browser` 的 `dom_storage::a_pages_local_storage_lasts_in_the_profiles_folder` 在整個 `browser` 的測試裡失敗一次（`docs/test-gaps.md` 記著的 `InUse`），整個 `it` 再跑 3 次都過。

跑過的檢查：`cargo test -p net`（191 個單元測試、209 個整合測試）、`-p browser`（237、387 個）、`-p renderer`（280 個）、`-p protocol`（72、19、6 個）、`-p shell`（120、14、1,054 個）；`cargo clippy -p net -p browser -p renderer -p protocol -p shell --all-targets -- -D warnings`；`cargo fmt --check`；`sanity.py` 的 `unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`、`tla`；`protocol_overview.py --check`；`test.py tla --crate protocol`（模型和八個 mutation 都照預期）；`boundary_test.py`（39 個）；壓力測試和 WPT 同上。

### 3b（2026-12-15，同上的機器）

做了什麼：照第 16 條，beacon 的回應照今天由 renderer 收齊再丟，程式的行為不變。`renderer` 的 `loader.rs` 說 beacon「用一則訊息、不開 pipe」的註解改成今天的樣子（不串流，和其他不串流的載入一樣經過 pipe 由 IO thread 收齊，main thread 丟掉、還 keepalive 的額度；Blink 的 `SendBeaconCommon` 也讓沒有 client 的 `RawResource` 讀 body），`documents.rs` 丟掉它的地方加一行為什麼。`limitations.md` 的「網路」記上 beacon 的回應沒有人讀也收齊再丟（Chromium 也讀；Firefox 收到開頭就停）。

新的測試：`shell` 的 `fetch::a_beacons_response_is_read_and_its_quota_given_back`：用掉整個 64 KiB 的額度的 beacon，回應的 body 2 MiB（比 pipe 的容量大）；回應來之前第二個 beacon 被拒絕、沒有送出，之後整個額度的 beacon 送得出去。原本沒有測試守著 beacon 的額度在回應之後還回來。

mutation test（`mutants-3b.toml`，2 條，都抓到）：
- 回應來時不還 beacon 的額度：新的測試（頁面等不到，30 秒逾時）。
- beacon 改成串流：頁面看不出來（串流的回應沒有人讀，Response 丟掉時取消載入，額度在那時還），所以新的測試抓不到；看得出來的只有伺服器（回應被切斷）和 DevTools。`loader.rs` 原本的 `beacon_fetch_resource_request_disables_streaming` 抓到。

WPT（`test.py wpt beacon/`，16 個測試、96 個子測試）：都照預期。

跑過的檢查：`cargo test -p renderer`（280 個）、`-p shell`（120、14、1,055 個）；`cargo clippy -p renderer -p shell --all-targets -- -D warnings`；`cargo fmt --check`；`sanity.py` 的 `boundary`、`tests`、`numerics`、`docs`。

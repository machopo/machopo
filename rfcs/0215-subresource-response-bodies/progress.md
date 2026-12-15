# RFC 0215 的進度：子資源的回應

開始日期：2026-12-15

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a 模型；`net` 的「讀到結尾或門檻」（`net` 的部分 1c 拿掉） | ✅ | 2026-12-15 |
| 1b 協定、Browser、renderer 的 IO thread 收齊和上限（非同步的載入，和 worker 的同步 XHR、`importScripts`） | ✅ | 2026-12-15 |
| 1c `bench.py ipc` 的 `small-scripts`、`medium-scripts`，量門檻；量完改成一律開 pipe | ✅ | 2026-12-15 |
| 2a main thread 的同步 XHR | ✅ | 2026-12-15 |
| 2b worker 的主 script（dedicated、shared） | 還沒開始 | |
| 3 `blob:`、beacon、兩個分頁的基準 case 和驗收 | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 模型成立，每一部分拿掉都找得到反例 | `python3 scripts/test.py tla --crate protocol` |
| renderer 收齊的一方：pipe 的結尾和好的結束都到了才交出一則 `ResourceResponse`（哪一個先到都一樣；main thread 的同步 XHR 交出一則帶著轉址的 `SyncResourceResponse`，直接給等著的 main thread、不排 task）；壞的結束、`RequestFailed` 當場交出失敗、放掉 pipe；別的載入的結束照舊交出去；超過上限（測試裡調小）或配置失敗是網路錯誤、放掉 pipe，那一筆留到結束來了再拿掉（好的結束先到的當場拿掉）；`Content-Length` 先配好（不超過上限）；renderer 結束（`Shutdown`、main thread 走了）時放掉每一個、之後的也不收 | `cargo test -p renderer --lib -- body_collector task_queue::tests::a_` |
| Browser：已經送出要收齊的開頭的載入被取消、client 走了、送開頭時同時被取消，都送失敗（同步的載入也是）；不串流的載入的 body 不論長短都經過 pipe 整個交給 renderer，不記在預算上；沒有回應的交出一則失敗；串流的照舊（開頭和結束交給發出請求的 thread）；同步的載入由 Browser 跟著轉址（在 handle 存好之前到的也是）、記下來和開頭一起送，沒有回應的失敗也帶著 | `cargo test -p browser --lib -- render_process_host::tests::a_` |
| 1 KiB 和 1 MiB 的 script、worker 的 `importScripts`、main thread 的同步 XHR 的訊息和複製（開頭、pipe、結束；main 或 worker 只收到一則，同步的只醒一次） | `cargo test -p shell --test it hot_paths::` |
| 200 MiB 的 `<script>`、`<img>`、main thread 和 worker 的同步 XHR 成功，8 個 120 MiB 的 `<img>` 同時載入不結束 renderer，1100 MiB 的 `<img>` 在 renderer 的上限停下、renderer 照常 | `python3 scripts/test.py boundary script image sync-xhr worker` |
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

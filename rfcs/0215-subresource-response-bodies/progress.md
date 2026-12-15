# RFC 0215 的進度：子資源的回應

開始日期：2026-12-15

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a 模型；`net` 的「讀到結尾或門檻」 | ✅ | 2026-12-15 |
| 1b 協定、Browser、renderer 的 IO thread 收齊和上限（非同步的載入，和 worker 的同步 XHR、`importScripts`） | ✅ | 2026-12-15 |
| 1c `bench.py ipc` 的 `small-scripts`、`medium-scripts`，量門檻 | 還沒開始 | |
| 2 main thread 的同步 XHR、worker 的主 script | 還沒開始 | |
| 3 `blob:`、beacon、兩個分頁的基準 case 和驗收 | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 模型成立，每一部分拿掉都找得到反例 | `python3 scripts/test.py tla --crate protocol` |
| renderer 收齊的一方：pipe 的結尾和好的結束都到了才交出一則 `ResourceResponse`（哪一個先到都一樣）；壞的結束、`RequestFailed` 當場交出失敗、放掉 pipe；別的載入的結束照舊交出去；超過上限（測試裡調小）或配置失敗是網路錯誤、放掉 pipe，那一筆留到結束來了再拿掉（好的結束先到的當場拿掉）；`Content-Length` 先配好（不超過上限）；renderer 結束（`Shutdown`、main thread 走了）時放掉每一個、之後的也不收 | `cargo test -p renderer --lib -- body_collector task_queue::tests::a_` |
| Browser：已經送出要收齊的開頭的載入被取消、client 走了、送開頭時同時被取消，都送失敗；超過 pipe 容量的 body 經過 pipe 整個交給 renderer，Browser 留的不超過容量 | `cargo test -p browser --lib -- render_process_host::tests::a_l` |
| 1 MiB 的 script 的訊息和複製（開頭、pipe、結束；main 只收到一則） | `cargo test -p shell --test it hot_paths::a_large_script` |
| 200 MiB 的 `<script>`、`<img>`、worker 的同步 XHR 成功，8 個 120 MiB 的 `<img>` 同時載入不結束 renderer，1100 MiB 的 `<img>` 在 renderer 的上限停下、renderer 照常 | `python3 scripts/test.py boundary script image sync-xhr worker` |
| `net` 的「讀到結尾或門檻」：pipe 的容量以內整個交出、之後什麼都不說；剛好等於容量也整個交出；多一個 byte 就交出剛好容量的開頭和 pipe；其餘的沒人讀就在 network service 等著；容量以內的整個 body、超過的只有開頭記在預算上，交出去就還；超過預算、沒有回應、容量以內就失敗的都整個交出失敗；開頭之後才失敗的在結束裡說；放掉 pipe、取消、在轉址等 | `cargo test -p net --test it buffered::` |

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

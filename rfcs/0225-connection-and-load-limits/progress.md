# RFC 0225 的進度：連線數和載入數的上限

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

- 開始日期：2026-12-17

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 `net` 的上限：每組 6 個 HTTP/1.1 的請求、HTTP/2 不數、`test_server` 的 HTTP/2；Browser 的 fd 上限 | ✅ | 2026-12-17 |
| 2 每個 renderer 2,700 個載入 | ✅ | 2026-12-17 |
| 3 量和收尾 | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 第 1 步（2026-12-17，Linux x86_64）

- 新的測試：
  - `net` 的單元測試 9 個：
    - `request_groups` 6 個（第 7 個請求等名額；不等了的還位置；說 HTTP/2 的組放行等著的、不再限；不再說 HTTP/2 的組恢復上限；說 HTTP/2 的紀錄最多 1,024 組、丟最久沒用的，握手和請求都算用過；組是 scheme、host、port）；
    - `http` 3 個：讀 body 逾時時還名額（逾時是 60 秒，整合測試等不了，用 reqwest 的 `Response::from` 做一個不回的 body）；請求只在走的是自己開的那條時才算開了連線；回應和錯誤都帶著它們走的連線的本機位址（第二個請求走第一個的連線、讀到殘留的 byte）。
  - `net` 的整合測試 12 個（`request_groups`）：
    - HTTP/1.1 的 keep-alive 伺服器同時只收到 6 個請求、6 條連線，放行之後 10 個都完成；
    - 別的 host 不佔名額；
    - 還名額的每一條路：讀完、伺服器提早結束 body、讀 body 時取消、收到開頭之前取消、連不上、等在轉址時、keep-alive 斷掉重送；
    - HTTP/2：20 個請求同時到伺服器、連線不超過 6 條；忘掉之後，回應的版本記回 HTTP/2（沒有握手）；伺服器換成 HTTP/1.1 之後恢復上限。
  - `net` 的整合測試 2 個（`resend`）：沒有 body 的回答之後留在連線上的 byte，讓下一個 GET 讀不了開頭時，換一條重送；POST 照舊失敗、不重送。
  - `shell`：`fd_limit` 的單元測試 1 個（各種 soft、hard 的組合要設的值）；整合測試 `open_files` 1 個（Linux：用 `ulimit -S -n 512` 啟動的 Browser，soft limit 等於 hard limit）。這台機器的 soft limit 本來就等於 hard limit，只在測試 process 裡調、再讀自己的，什麼都證明不了，所以改成整合測試。
- `test_server` 加的：先不回答、等測試放行的 route（`Gate`）；HTTP/2 的伺服器（hyper，ALPN `h2`），可以換成說 HTTP/1.1，換的時候關掉 HTTP/2 的連線（`GOAWAY`）；在重用的連線上，回答前先寫一段多出來的 byte 的 route。
- 找到的：等 renderer 回答轉址的期間，那一跳的 body 一直留著，連線也跟著佔著。改成等之前先丟掉（`url_loader.rs`），`a_redirect_waited_at_holds_no_turn` 守住。
- HTTP/2 第一次連線：讀 hyper-util 0.1.21 的 `connect_to`。等著的請求被放行時，HTTP/2 的連線已經在連線池裡：handshake 只寫、`SendRequest` 的 ready 不等，和 `LearnHttp2` 記下在同一次 poll，network thread 是 current-thread 的 runtime，所以不會各開一條連線。驗證：
  - HTTP/2 的兩個測試重複跑 300 次；
  - 8 份同時跑 `request_groups` 的 13 個測試，各 50 次（負載下）；

  都是 0 次失敗。
- 本機的 WPT（`fetch/api/`、`eventsource/`、`xhr/`，debug build；對照是 `main` 的 build）：
  - 退步：`xhr/send-redirect.htm` 的 309 那一項每次都失敗（有 sandbox 6/6、`--no-sandbox` 6/6；`main` 0/3）。原因：wptserve 的 304 帶著 body，hyper 照規定當它沒有 body，byte 留在連線上；hyper 要等連線閒著時才發現、關掉。沒有上限時，在那之前不會有請求來拿這條連線；有了每組 6 個，等名額的請求在回答一結束就拿走它，把那段 byte 當成開頭讀（`invalid HTTP version parsed`）。修法是這份 RFC 的第 5 條決定。暫時的重現（6 個帶 body 的 304，加 6 個等著的請求）：修之前 3 輪有 2 輪失敗，修之後 40 輪 0 次；留下的是 `resend` 的兩個測試。
  - 修了之後的 26 輪，`send-redirect` 又失敗 2 次。暫時加 log 看到：失敗的請求被當成自己開了連線（有 `connect` 的記錄），卻讀到殘留的 byte。hyper-util 讓請求開的連線和連線池賽跑，connector 做完、連線還沒準備好（`tx.ready()`）時，還回來的連線先到，請求走那一條，開的那條在背景做完。改成比對請求實際走的連線和開的那條的本機位址（`HttpInfo`）。再加一次暫時的 log：每輪 WPT 有 2–4 個請求是這種情況（3 輪），大多成功，只是之前會把沒用到的連線的時間報進 `LoadTiming`，遇到殘留的 byte 也不重送。之後 12 輪，`send-redirect` 0 次失敗。
  - 不是這一步造成的（`main` 上就有）：
    - renderer 的 debug 斷言「a DOM member is called from script that the engine didn't count as entered」讓 `fetch/api/response/response-body-read-task-handling.html` 變成 CRASH：分支上 62 輪 6 次，`main` 11 輪 0 次。原因在 `dom_js`：`fetch_stream_event` 和 `blob_read_event`（window 和 worker 的都是）完成 pull 時沒有 `enter_script`，resolve 時跑到的 script（這個測試的 `then` getter）不算進了 script。只有 body 在 `read()` 之後才到時才走這條路，所以看時間。做一個 body 晚 0.5 秒才到的頁面，`main` 和分支的 build 都每次斷言。release 沒有這個斷言；照斷言旁的註解，會在 HTML 沒有的地方跑 microtask checkpoint（沒有在 release 上跑過）。2026-12-17 決定在這份 RFC 之外另外修，先記在 `docs/limitations.md` 的「Script」。
    - `--single-process` 時偶爾有 renderer thread 結束不了、Browser 不再回應（WPT 的 external timeout）：分支 4 輪 1 次（`fetch/api/redirect/redirect-referrer.any.html`），`main` 8 輪裡 3 輪有 thread 留下、1 輪 external timeout（`fetch/api/request/request-cache-default-conditional.any.sharedworker.html`）。是 `docs/limitations.md` 的「結束」記的那件事。
- 不穩定的測試：`net` 的 `http_cache::disk` 的 `a_folders_size_goes_by_its_disk`（`main` 上就有）。暫存目錄的磁碟剩 20 GiB 以上時，cache 的大小是剩餘空間的 1/100，同一個 binary 裡平行跑的測試寫了 `/tmp` 就對不上；清出 `/tmp` 的空間之後，6 輪出現 2 次。改成接受剩餘空間前後 1 GiB 算出的範圍（`preferred_size` 對剩餘空間不減），40 輪 0 次。
- `/tmp` 的配額：`net` 和 `shell` 的測試每跑一次都留下暫存目錄（`cargo test -p net` 一次 30 個），累積到 14,045 個、19 GB 時用完了 `/tmp` 的配額。測試寫不進暫存檔就會失敗，看起來像抓到了 mutant，所以清掉之後整份 spec 重跑。測試留下暫存目錄是 `main` 上就有的，2026-12-17 決定在這份 RFC 之外另外修。
- Chromium 每組等著的請求照優先順序排，同一個優先順序先來先出（`transport_client_socket_pool.h` 的 `unbound_requests_` 是 `PriorityQueue`）；machopo 的請求沒有帶優先順序，照先來後到。記在 `docs/limitations.md` 的「網路」和這份 RFC 的缺點。
- mutation test（`mutate-1.toml`）：33 個，抓到 32 個。
  - 沒抓到的：「請求走了別條連線，卻當成自己開的」（拿掉 `send` 裡比對連線的那一步）。這個時間點測試排不出來，記在 `docs/test-gaps.md` 的「只靠審查」；靠的是上面 WPT 那次暫時的 log。
  - 「沒有請求的組不記成 HTTP/2」第一次是 hung（900 秒）：單元測試 `.await` 一個應該馬上拿到的名額，被弄壞時永遠等。改成只 poll 一次、拿不到就失敗之後，3 秒失敗。
  - 「`send` 不拿名額」「每個回應都說 HTTP/2」「握手不說 HTTP/2」由 `wait_until` 的 30 秒上限抓到（35 秒）。
  - `pool_max_idle_per_host(6)` 沒有 mutant：多出來的閒置連線只在背景開完的連線放進池子時出現，測試做不出來，記在 `docs/test-gaps.md` 的「只靠審查」。
- 跑過的檢查：
  - `cargo test -p net`：單元 224、整合 234，全部通過；
  - `shell` 的 `fd_limit`、`open_files` 通過；
  - `cargo test --workspace`：7,954 個通過，2 個 ignored；
  - `sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs 通過；
  - clippy（`--workspace --all-targets`）和 fmt 都沒有問題。

### 第 2 步（2026-12-17，Linux x86_64）

- 新的測試：
  - `browser` 的單元測試 1 個：表裡已經有 2,700 個載入時，下一個當場以 `InsufficientResources` 回答、沒有送出去、renderer 沒有做錯事；拿掉一個之後，下一個放進表裡、送出去。數字寫 2,700，不寫常數：常數改了測試也跟著改，「少 1 個」的 mutant 抓不到。
  - `shell` 的整合測試 1 個（`fetch`）：頁面發 2,700 個連到不回答的伺服器的 `fetch()`，下一個是 `TypeError`，前 2,700 個沒有一個先失敗；中止一個之後，下一個成功。
  - 新的兩個測試重複跑：`shell` 的單獨 50 次、8 份同時各 10 次，`browser` 的 20 次，都是 0 次失敗。
- 查到的：取消的訊息帶著 `client_gone` 時（文件離開），`keepalive` 的請求先離開表、自己跑完，所以文件離開之後不算進上限。改了 RFC 的「不在範圍內」，記在 `docs/limitations.md` 的「網路」。
- 量（`test.py boundary`，`ci` profile）：K2 的三個情境都通過了（`[expected]` 第 3 步拿掉）。
  - `fetches-to-a-silent-server`（3,000 個）：Browser 長了 27 MiB，最多開 35 個檔案。2,700 個在表裡（6 個送出去、其他的等名額），300 個當場失敗：一個等著的載入在 Browser 裡約 10 KiB。Chrome 長了 151 MiB。
  - `small-fetches-at-once`（10,000 個）：長了 42 MiB（Chrome 136 MiB）。
  - `fetches-unread-at-once`（1,000 個，每個 8 MiB）：長了 16 MiB。
- mutation test（`mutate-2.toml`）：4 個，全部抓到。第一次「上限少 1 個」沒抓到：`browser` 的測試用常數本身填表，`shell` 的測試沒有看前 2,700 個有沒有先失敗。兩個都補上之後，兩個測試各自都抓得到（`shell` 的單獨確認過：`failed before: 1`）。
- 本機的 WPT（`fetch/api/`、`eventsource/`、`xhr/`，debug build）3 輪，沒有非預期的結果。
- 不是這一步造成的（`main` 上就有）：
  - `cargo test --workspace` 第一次卡住 30 分鐘：`shell` 的 `workers::shared_worker_connect_options_data_blob_and_errors` 裡，一條結束中的 renderer main thread 自己等自己。`base` 的 `SequenceManager::close` 拿著鎖清掉排著的 task，被清掉的 task 裡有最後一個 `PortEpochBarrier`，它的 `Drop` 往同一個 `SequenceManager` post（`PortBridge::finish_retire_barrier`），再拿同一把鎖；`browser` 的一條 IO thread 拿著 `PortRouting` 的鎖等它，另一條 IO thread 等 `PortRouting`。這次之前沒有記錄過。`--single-process` 的 WPT 偶爾有 renderer thread 結束不了、Browser 不再回應（第 1 步），症狀一樣（`main` 那次是 `sharedworker` 的測試），可能是同一件事，沒有驗證。
  - 同一次跑的 `shell` 的 `blob_registry::indexed_db_blobs_persist_across_reopen_self_copy_delete_and_keypaths` 失敗一次：停掉卡住的 binary 時，失敗的訊息還沒印出來。單獨跑 10 次、8 份同時各 5 次、整個 workspace 再跑一次，都通過；原因不知道。
- 跑過的檢查：
  - `cargo test -p browser`：單元 271、整合 401，全部通過；
  - `cargo test --workspace`（`--no-fail-fast`，第二次）：7,956 個通過，2 個 ignored；
  - `sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs 通過；
  - clippy（`--workspace --all-targets`）和 fmt 都沒有問題。

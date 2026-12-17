# RFC 0225 的進度：連線數和載入數的上限

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

- 開始日期：2026-12-17
- 完成日期：2026-12-17
- 驗證平台：Linux（Fedora 45，Ryzen AI 9 HX 370，24 核、62 GiB），Rust 1.99.0；macOS 和 Windows 沒有跑（K2 的 `fetches-unread-at-once` 在 Windows 上的結果未確認，見「驗收」）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 `net` 的上限：每組 6 個 HTTP/1.1 的請求、HTTP/2 不數、`test_server` 的 HTTP/2；Browser 的 fd 上限 | ✅ | 2026-12-17 |
| 2 每個 renderer 2,700 個載入 | ✅ | 2026-12-17 |
| 3 量和收尾 | ✅ | 2026-12-17 |

## 驗收

mutation test 的結果在下面「做過的檢查」；spec 已刪，要看的話在 git 的歷史裡。

### 每組 6 個請求（`net`）

| 項目 | 怎麼驗證 |
| --- | --- |
| HTTP/1.1 的 keep-alive 伺服器同時只收到 6 個請求、6 條連線，放行之後 10 個都完成；別的 host 不佔名額 | `cargo test -p net --test it -- request_groups::` |
| 第 7 個請求等名額；不等了的還位置；組是 scheme、host、port | `cargo test -p net --lib -- request_groups::` |
| 名額的每一條還法：讀完、伺服器提早結束 body、讀 body 時取消、收到開頭之前取消、連不上、等在轉址時（等之前先丟掉 body）、keep-alive 斷掉重送、讀 body 逾時 | `cargo test -p net --test it -- request_groups::`；`cargo test -p net --lib -- http::tests` |

### HTTP/2

| 項目 | 怎麼驗證 |
| --- | --- |
| 握手說 HTTP/2 的組放行等著的、不再限：20 個請求同時到伺服器、連線不超過 6 條；忘掉之後由回應的版本記回；伺服器換成只說 HTTP/1.1 之後恢復上限；記著的最多 1,024 組、丟最久沒用的 | `cargo test -p net --test it -- request_groups::`；`cargo test -p net --lib -- request_groups::` |

### 連線上多出來的 byte、請求開的連線

| 項目 | 怎麼驗證 |
| --- | --- |
| 沒有 body 的回答之後留在連線上的 byte 讓下一個 GET 讀不了開頭時，換一條重送；POST 照舊失敗 | `cargo test -p net --test it -- resend::` |
| 請求只在走的是自己開的連線時才算開了連線（比對本機位址）；回應和錯誤帶著它們走的連線的本機位址；走了別條時，請求要連的 port 留著 | `cargo test -p net --lib -- http::tests::a_request_opened_only_the_connection_it_went_out_on http::tests::a_connection_is_known_by_its_local_address`；賽跑的時間點只靠審查（`docs/test-gaps.md`） |

### 每個 renderer 2,700 個載入

| 項目 | 怎麼驗證 |
| --- | --- |
| 表裡已經有 2,700 個載入時，下一個當場以 `InsufficientResources` 回答、不送出去、renderer 沒有做錯事；拿掉一個之後下一個放進表裡、送出去 | `cargo test -p browser --lib -- a_load_past_the_most_a_renderer_may_have_fails_at_once` |
| 頁面發 2,700 個連到不回答的伺服器的 `fetch()`，下一個是 `TypeError`、前 2,700 個沒有一個先失敗；中止一個之後下一個成功 | `cargo test -p shell --test it -- fetch::a_fetch_past_the_most_a_renderer_may_have_in_flight` |

### fd 的上限

| 項目 | 怎麼驗證 |
| --- | --- |
| 各種 soft、hard 的組合要設的值（Linux 到 hard limit，macOS 8,192） | `cargo test -p shell --lib -- fd_limit` |
| Linux 上用 `ulimit -S -n 512` 啟動的 Browser，soft limit 等於 hard limit | `cargo test -p shell --test it -- open_files::` |

### 頁面和負載

| 項目 | 怎麼驗證 |
| --- | --- |
| K2 的三個情境通過（Linux）；`fetches-unread-at-once` 在 Windows 上沒有確認 | `python3 scripts/test.py boundary fetches-to-a-silent-server small-fetches-at-once fetches-unread-at-once` |
| 子資源多的頁面的載入時間（目標 7） | 一次性的腳本，沒有進 repo（第 7 條）；數字在下面「做過的檢查」 |
| WPT 的結果不變 | `python3 scripts/test.py wpt fetch/api/ eventsource/ xhr/`；`resource-timing/`、`navigation-timing/`、`preload/`、`html/semantics/embedded-content/the-img-element/` 用 `--all` 跑，和 `main` 的 build 逐個比 |

## 做過的檢查

2026-12-17，Linux x86_64。

- 新的測試：
  - `net`：單元測試 9 個（`request_groups` 6 個、`http` 3 個；讀 body 逾時的那個用 reqwest 的 `Response::from` 做一個不回的 body，整合測試等不了 60 秒）；整合測試 14 個（`request_groups` 12 個、`resend` 2 個）。`test_server` 加了先不回答、等測試放行的 route（`Gate`），HTTP/2 的伺服器（hyper，ALPN `h2`，可以換成說 HTTP/1.1，換的時候 `GOAWAY`），和在重用的連線上先寫一段多出來的 byte 的 route。
  - `browser`：單元測試 1 個。數字寫 2,700，不寫常數：常數改了測試也跟著改，「少 1 個」的 mutant 抓不到。
  - `shell`：`fd_limit` 的單元測試 1 個；整合測試 `open_files` 1 個（這台機器的 soft limit 本來就等於 hard limit，只在測試 process 裡調、再讀自己的，什麼都證明不了，所以用 `ulimit -S -n 512` 啟動 Browser）、`fetch` 1 個。
  - 重複跑：HTTP/2 的兩個測試 300 次；8 份同時跑 `request_groups` 的 13 個測試，各 50 次；`shell` 的 `fetch` 單獨 50 次、8 份同時各 10 次；`browser` 的 20 次：都是 0 次失敗。
- mutation test：
  - 第 1 步（33 個）：抓到 32 個。沒抓到的是「請求走了別條連線，卻當成自己開的」（拿掉 `send` 裡比對連線的那一步）：時間點測試排不出來，記在 `docs/test-gaps.md` 的「只靠審查」，靠的是下面 WPT 那次暫時的 log。「沒有請求的組不記成 HTTP/2」第一次 hung：單元測試 `.await` 一個應該馬上拿到的名額，改成只 poll 一次。「`send` 不拿名額」「每個回應都說 HTTP/2」「握手不說 HTTP/2」由 `wait_until` 的 30 秒上限抓到。`pool_max_idle_per_host(6)` 沒有 mutant：多出來的閒置連線只在背景開完的連線放進池子時出現，記在 `docs/test-gaps.md` 的「只靠審查」。
  - 第 2 步（4 個）：全部抓到。第一次「上限少 1 個」沒抓到：`browser` 的測試用常數本身填表，`shell` 的測試沒有看前 2,700 個有沒有先失敗；兩個都補上之後，兩個測試各自都抓得到。
  - rebase 到 `main` 時的合併（1 個，「走了別條連線時忘了要連的 port」）：抓到。
- 找到的：
  - 等 renderer 回答轉址的期間，那一跳的 body 一直留著，連線和名額跟著佔著：改成等之前先丟掉（`url_loader.rs`），`a_redirect_waited_at_holds_no_turn` 守住。
  - 第 1 步的 WPT 退步：`xhr/send-redirect.htm` 的 309 那一項每次都失敗（`main` 0/3）。wptserve 的 304 帶著 body，hyper 照規定當它沒有 body，byte 留在連線上，等連線閒著才發現、關掉；有了每組 6 個，等名額的請求在回答一結束就拿走它，把那段 byte 當成開頭讀。修法是第 5 條決定。暫時的重現（6 個帶 body 的 304 加 6 個等著的請求）：修之前 3 輪 2 輪失敗，修之後 40 輪 0 次；留下的是 `resend` 的兩個測試。
  - 修了之後 26 輪又失敗 2 次：失敗的請求被當成自己開了連線。hyper-util 讓請求開的連線和連線池賽跑，connector 做完、`tx.ready()` 之前，還回來的連線先到，請求走那一條，開的那條在背景做完。改成比對兩條的本機位址（`HttpInfo`）。暫時的 log：每輪 WPT 有 2–4 個請求是這種情況（3 輪），大多成功，只是之前把沒用到的連線的時間報進 `LoadTiming`、遇到殘留的 byte 也不重送。之後 12 輪 0 次失敗。
  - `keepalive`：取消的訊息帶著 `client_gone` 時（文件離開），請求先離開表、自己跑完，所以文件離開之後不算進上限。改了 RFC 的「不在範圍內」，記在 `docs/limitations.md`。
  - HTTP/2 第一次連線：讀 hyper-util 0.1.21 的 `connect_to`。等著的請求被放行時，HTTP/2 的連線已經在連線池裡（handshake 只寫、`SendRequest` 的 ready 不等，和 `LearnHttp2` 記下在同一次 poll，network thread 是 current-thread 的 runtime），所以不會各開一條連線。
  - Chromium 每組等著的請求照優先順序排（`transport_client_socket_pool.h` 的 `unbound_requests_` 是 `PriorityQueue`），machopo 的請求沒有帶優先順序：記在 `docs/limitations.md` 和 RFC 的缺點。
- rebase 到 `main`（第 2 步之後，`main` 進來 7 個 commit）：loopback 的 port 封鎖讓 `Connecting` 多了 `target_port`（DNS 解析時用來擋 loopback 上封鎖的 port）。請求走的不是自己開的連線時，`on_connection` 留下它、只清掉連線的時間和位址：port 是請求的。它回的是一份複本，只拿來算時間和判斷重送、不寫回 task-local，所以不留也不會漏擋；留著是讓它和函式的意思一致。merge 之前再 rebase 到 cookie 加密之後的 `main`：只有 `docs/architecture.md` 的 `net` 那一列和 `rfcs/README.md` 衝突，兩邊改的段落不重疊。
- K2（`test.py boundary`，`ci` profile）：
  - 第 2 步：`fetches-to-a-silent-server`（3,000 個）Browser 長了 27 MiB、最多開 35 個檔案：2,700 個在表裡（6 個送出去、其他的等名額）、300 個當場失敗，一個等著的載入在 Browser 裡約 10 KiB（Chrome 長了 151 MiB）；`small-fetches-at-once`（10,000 個）長了 42 MiB（Chrome 136 MiB）；`fetches-unread-at-once`（200 個，每個 8 MiB）長了 16 MiB。
  - 第 3 步，拿掉 `[expected]` 之後（rebase 之後的 build）：3 個都照預期通過。`fetches-to-a-silent-server` 長了 26 MiB、`small-fetches-at-once` 40 MiB、`fetches-unread-at-once` 18 MiB，都最多開 35 個檔案。
- 載入時間（目標 7；第 7、8 條）：`release` build 的 `main`（`9c351bfc`）和這個 branch（`65a6ab56`），Chrome for Testing 152，本機的 HTTP/1.1 keep-alive 伺服器，每個組合 20 次、每次新開的 browser，`loadEventEnd` 的中位數（ms）：

  | 頁面 | 每個回應延遲 | `main` | 這個 branch | Chrome |
  | --- | --- | --- | --- | --- |
  | gutenberg（38 個請求） | 0 ms | 94 | 86 | 108 |
  | todomvc（10 個請求） | 0 ms | 47 | 46 | 69 |
  | gutenberg | 50 ms | 176 | 428 | 466 |
  | todomvc | 50 ms | 430 | 438 | 205 |

  - 三邊收到的請求數一樣、解出的圖片一樣（42/42）；這個 branch 和 Chrome 同時最多 6 個請求、6 條連線，`main` 37 條。
  - 照第 8 條：不延遲時和 `main` 一樣（gutenberg 快 8 ms，大概是重用連線、不開新的，沒有查）；延遲 50 ms 時 gutenberg 比 Chrome 快 8%。todomvc 延遲 50 ms 時比 Chrome 慢一倍，`main` 也一樣：machopo 同時只發 3 個請求，Chrome 6 個，是 `docs/limitations.md` 的「Parser 和載入」記的沒有 preload scanner，碰不到這份的上限。
  - 第一次量的伺服器（Python 的 `http.server`）開著 Nagle：它把回應的開頭和 body 分兩次寫，重用的連線上 body 要等 client 延遲的 ACK。新的連線一開始會立刻回 ACK，所以每個請求開新連線的 `main` 不受影響、重用連線的這個 branch 和 Chrome 被拖慢（gutenberg 不延遲時 `main` 116、這個 branch 185、Chrome 216）。關掉 Nagle（`disable_nagle_algorithm`）之後重量，是上面的表。`bench.py` 的伺服器是 HTTP/1.0、每個請求一條連線，不受影響。
- 本機的 WPT：
  - `fetch/api/`、`eventsource/`、`xhr/`（debug build）：第 1 步修好之後 12 輪、第 2 步 3 輪、rebase 之後 3 輪，沒有這份造成的非預期結果。
  - `resource-timing/`、`navigation-timing/`、`preload/`、`html/semantics/embedded-content/the-img-element/`（`--all`，debug build，第 10 條）：這個 branch 和 `main` 各 2 輪，455 個測試、4,339 個 subtest。兩邊各自 2 輪一樣、兩邊卻不同的：0 個。同一邊 2 輪不一樣的 3 個 subtest（`navigation-timing/redirect-tao.html` 2 個、`test-timing-attributes-dependent-on-document-load.html` 1 個），`main` 上也不穩定。
- 不是這份造成的（`main` 上就有）：
  - renderer 的 debug 斷言「a DOM member is called from script that the engine didn't count as entered」讓 `fetch/api/response/response-body-read-task-handling.html` 變成 CRASH：這個 branch 62 輪 6 次、rebase 之後 3 輪 1 次，`main` 11 輪 0 次。原因在 `dom_js`：`fetch_stream_event` 和 `blob_read_event`（window 和 worker 的都是）完成 pull 時沒有 `enter_script`，只有 body 在 `read()` 之後才到時才走這條路。做一個 body 晚 0.5 秒才到的頁面，`main` 和這個 branch 的 build 都每次斷言。決定在這份之外修，記在 `docs/limitations.md` 的「Script」。
  - `base` 的 `SequenceManager::close` 的 deadlock：`cargo test --workspace` 第一次卡住 30 分鐘（`shell` 的 `workers::shared_worker_connect_options_data_blob_and_errors`）。`close` 拿著鎖清掉排著的 task，被清掉的 task 裡有最後一個 `PortEpochBarrier`，它的 `Drop` 往同一個 `SequenceManager` post、再拿同一把鎖；`browser` 的 IO thread 拿著 `PortRouting` 的鎖等它。第 1 步看到的 `--single-process` 的 WPT 偶爾有 renderer thread 結束不了、Browser 不再回應（`main` 8 輪 4 輪有事）也是它。在 `main` 上修好（`9c351bfc`，在這份之外）：`close` 在鎖裡把排著的 task 和還沒人拿的回答搬出來，放開鎖之後才丟掉；之後 `--single-process` 8 輪都沒有 thread 留下。
  - `shell` 的 `blob_registry::indexed_db_blobs_persist_across_reopen_self_copy_delete_and_keypaths` 在卡住的那一次失敗一次（停掉卡住的 binary 時訊息還沒印出來）；單獨 10 次、8 份同時各 5 次、整個 workspace 兩次都通過，原因不知道。
  - `net` 的 `http_cache::disk` 的 `a_folders_size_goes_by_its_disk` 不穩定：暫存目錄的磁碟剩 20 GiB 以上時，cache 的大小是剩餘空間的 1/100，同一個 binary 裡平行跑的測試寫了 `/tmp` 就對不上（6 輪 2 次）。改成接受剩餘空間前後 1 GiB 算出的範圍（`preferred_size` 對剩餘空間不減），40 輪 0 次。
  - `/tmp` 的配額：`net` 和 `shell` 的測試每跑一次都留下暫存目錄，累積到 14,045 個、19 GB 時用完了配額，測試寫不進暫存檔就失敗、看起來像抓到了 mutant，清掉之後第 1 步的 spec 整份重跑。決定在這份之外修。
- 跑過的檢查（merge 之前、最後一次 rebase 之後）：
  - `cargo test --workspace`（`--no-fail-fast`）：8,033 個通過，2 個 ignored；
  - 本機的 WPT（`fetch/api/`、`eventsource/`、`xhr/`）：沒有非預期的結果；
  - `sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs 通過；
  - clippy（`--workspace --all-targets`）和 fmt 都沒有問題。

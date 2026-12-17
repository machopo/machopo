# RFC 0229 的進度：跟著主人結束

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

- 開始日期：2026-12-17
- 完成日期：2026-12-17
- 驗證平台：Linux（Fedora 45，Ryzen AI 9 HX 370，24 核、62 GiB），Rust 1.99.0；macOS 和 Windows 沒有跑

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 子資源：沒有人在等的由 renderer 取消 | ✅ | 2026-12-17 |
| 2 WebSocket、frame sink、port 和授權（附模型）、每個 worker 的紀錄 | ✅ | 2026-12-17 |
| 3 `keepalive` 的個數和期限 | ✅ | 2026-12-17 |

## 驗收

mutation test 的結果在下面「做過的檢查」；spec 已刪，要看的話在 git 的歷史裡。

### 沒有人在等的子資源

| 項目 | 怎麼驗證 |
| --- | --- |
| 換頁時上一頁還在載入的圖片、script、stylesheet，伺服器在頁面結束之前看到被放棄 | `cargo test -p shell --test it -- unwanted_loads::a_document_left_takes_its_loads_with_it` |
| `<img>` 換 `src` 時舊的圖片、拿掉的 `<link>` 的 sheet 被放棄；移出文件的 `<img>` 照樣載完、發 `load` | `cargo test -p shell --test it -- unwanted_loads::an_img_given_another_src_and_a_link_taken_out_cancel_theirs` |
| 另一份文件還在等的圖片不取消 | `cargo test -p shell --test it -- unwanted_loads::an_image_another_document_waits_for_loads_on` |
| 拿掉的 `<link>` 不再擋 `load`；擋 parser 的 script 的，parser 接著跑 | `cargo test -p shell --test it -- unwanted_loads::a_link_taken_out_delays_load_no_more network::a_removed_links_sheet_stops_blocking_the_parsers_scripts documents::a_child_frames_script_goes_on_once_its_blocking_sheet_is_gone` |
| 同一個 renderer 的另一個 local root 送的載入，由它自己取消（A→B→A 的 frame） | `cargo test -p shell --test it -- unwanted_loads::a_load_is_cancelled_by_the_local_root_that_sent_it` |
| DOM 的判斷：同一個 task 裡又要回來的不算；pending request、背景圖、adopt 過去的元素、lazy 的 request；`<link>` 離開文件、到別的文件、不再是 stylesheet、文件 discard；script 只在文件不在時；每個呼叫的一方只拿自己的 | `cargo test -p dom --test it -- unwanted_loads::` |

### WebSocket

| 項目 | 怎麼驗證 |
| --- | --- |
| 伺服器不讀、送資料的寫入卡著時，頁面 abort 讓連線當場結束，`close()` 的期限到了也結束 | `cargo test -p net --lib -- websocket::tests::ws_a_write_the_other_end_holds_up_is_given_up` |

### 主 frame 的 sink

| 項目 | 怎麼驗證 |
| --- | --- |
| 主 renderer 結束時主 frame 的 sink 當場從 Viz 拿掉；換 renderer 時登記新的 sink，沒有舊的畫面頂著 | `cargo test -p browser --lib -- web_contents::tests::a_main_renderer_gone_takes_its_sink_from_viz_at_once` |

### port 和授權

| 項目 | 怎麼驗證 |
| --- | --- |
| 帶著 port 的訊息送不出去（通道拒絕、renderer 不在）時 port 關掉、另一端收到關閉，同一批排著的訊息只關它自己帶的；交給已經清掉的 renderer 的也關掉 | `cargo test -p browser --lib -- port_router::` |
| window 的 `postMessage`、SharedWorker 的連線送不出去時，帶著的 port 關掉、之後照常送得出去 | `cargo test -p browser --lib -- web_contents::tests::the_ports_of_a_window_message_not_sent_are_closed shared_worker::tests::a_connection_not_sent_to_the_worker_closes_its_port` |
| 送不出去的訊息的 blob 授權收回（port 的訊息、`BroadcastChannel`） | `cargo test -p browser --lib -- port_router::tests::a_message_to_a_renderer_whose_channel_has_gone_closes_its_ports_and_grants broadcast_channel::tests::a_message_not_sent_takes_back_its_grants` |
| port 的協定：都安靜下來時 pipe 不是接著就是兩端都關了、不送給告知過關了的那一端、照規則走的 renderer 不被當成壞訊息、退休的都回收；每一部分拿掉都找得到反例 | `python3 scripts/test.py tla --crate protocol`（`Ports.tla`） |

### 每個 worker 的紀錄

| 項目 | 怎麼驗證 |
| --- | --- |
| 每個 worker 的 partition 在 UI thread 收回它的 blob URL 之後拿掉（dedicated worker 的結束經 IO thread 轉給 UI thread，shared worker 在 UI thread 結束它時） | `cargo test -p browser --lib -- site_instance::tests::a_workers_partition_goes_after_its_revokes render_process_host::tests::the_io_thread_hosts_blob_urls` |

### `keepalive` 的個數和期限

| 項目 | 怎麼驗證 |
| --- | --- |
| 同時最多 2,048 個 keepalive 的載入、每份最上層的文件 256 個；結束的讓出它在兩邊的名額 | `cargo test -p net --lib -- keepalive::` |
| 第 257 個當場是 `InsufficientResources`；不是 keepalive 的不算、別的文件的另算；讀完之後名額回來 | `cargo test -p net --test it -- keepalive::a_keepalive_request_past_256_under_a_top_level_document_fails_at_once` |
| 放手的載入在期限到了時停下、伺服器看到被放棄、名額回來；取消的也讓出名額 | `cargo test -p net --test it -- keepalive::a_detached_keepalive_load_stops_once_its_time_is_up` |
| 子 frame 和 dedicated worker 的算在最上層的文件底下，shared worker 自己一份；頁面上第 257 個是網路錯誤 | `cargo test -p shell --test it -- keepalive::a_frames_and_a_workers_keepalive_requests_count_with_their_top_level_documents` |
| 主 frame commit 新的文件時另算一份 | `cargo test -p shell --test it -- keepalive::a_new_top_level_document_counts_its_keepalive_requests_anew` |
| 文件走了之後的 keepalive 請求，期限到了被放棄 | `cargo test -p shell --test it -- keepalive::a_keepalive_request_a_document_left_is_given_up_once_its_time_is_up` |

### WPT

| 項目 | 怎麼驗證 |
| --- | --- |
| 結果不變 | `python3 scripts/test.py wpt` 跑 `include.txt` 裡的 `html/semantics/document-metadata/`、`html/semantics/scripting-1/the-script-element/`、`html/semantics/embedded-content/`、`css/cssom/`、`html/browsers/browsing-the-web/`、`html/webappapis/scripting/`、`webmessaging/`、`workers/`、`FileAPI/url/`、`fetch/api/`、`beacon/`；`html/semantics/embedded-content/the-img-element/`、`html/semantics/document-metadata/the-link-element/`、`websockets/` 用 `--all` 跑 |

## 做過的檢查

2026-12-17，Linux x86_64（Fedora 45）。

- 新的測試：
  - 子資源：`dom` 的 `unwanted_loads` 12 個（`src` 換掉的圖片拿一次、再要時重新抓；同一個 task 裡又要回來的不算，排著還沒送的不送；移出文件的 `<img>` 照樣要；pending request 在等的算；lazy、deferred 的 request 不算在等，取消之後不替它留 pending image；文件 shutdown 時拿它用的，另一份文件的元素還在等的不拿；背景圖在它的文件還在時要；adopt 到別的文件的 `<img>` 不因舊文件 shutdown 被拿；每個呼叫的一方只拿自己的；`<link>` 移出、放回、`disabled`、到別的文件，取消之後不再擋 `load` 和 render；discard 的文件的 sheet 和 script）；`shell` 的 `unwanted_loads` 5 個，從伺服器那一側看，頁面等伺服器看到請求到了、被放棄了才往下走，不等時間。`net` 的 `test_server` 的 `Gate` 擋著的請求，用戶端放棄時當場記成 `abandoned`（以前要等 gate 打開）。
  - WebSocket、frame sink、port、worker：`net` 1 個（伺服器不讀時 abort 當場結束連線，`close()` 的期限到了也結束）；`browser` 的 frame sink、worker 的 partition、port router 4 個、window 的 `postMessage`、SharedWorker 的連線、`BroadcastChannel` 各 1 個。測試的工具：`RendererSender::refusing_for_testing`（每則都拒的通道）、`RenderProcessHost::close_detached_channel_for_testing`。在 thread 的 renderer 的 port 訊息、`BroadcastChannel`、SharedWorker 的連線由送的那條 thread 直接轉交（`route_locally`），main thread 不在了也回 `Ok`，所以 `BroadcastChannel` 的測試用拒絕的通道。
  - `keepalive`：`net` 的單元測試 1 個、整合測試 2 個（期限用 `NetworkContextParams::detached_load_timeout` 設成 200 ms）；`shell` 3 個（期限設成 300 ms，等的是伺服器看到的事，不等時間）。
- 模型 `crates/protocol/tla/Ports.tla`（描述 `port_router.rs` 和 `port_bridge.rs`），TLC 1.7.4，22 項都照預期：

  | 檢查 | MaxPosts 1 | MaxPosts 2 |
  | --- | --- | --- |
  | 原樣，port 帶過去 | 成立，15,857 個狀態 | 成立，84,662 |
  | 原樣，window 的 `postMessage` 帶過去 | 成立，15,985 | 成立，84,930 |
  | 沒送出也算到了（`arrive_unsent`，port、window） | `PipesWholeOrClosed` 的反例 | 同左 |
  | 送之前就算到了（`arrive_before_send`，port、window） | `NothingToClosedPort` 的反例 | 同左 |
  | 交給已經不在的 renderer 也算到了（`arrive_at_gone`，window） | `PipesWholeOrClosed` 的反例 | 同左 |
  | 丟掉不告訴另一端（`drop_untold`，port） | `PipesWholeOrClosed` 的反例 | 同左 |
  | 告訴關了卻沒退休（`close_unretired`，port） | `NoFalseBadMessage` 的反例 | 同左 |

  走得到的情況另外用一份暫時的副本確認（加上的不變式都被違反，表示走得到）：交還和拒絕同時發生、`PortReleaseDone` 被吸收、排著的訊息被丟掉、拿著的那一端因為 renderer 不在而關掉、pending 的訊息被還回、renderer 不在之後才 claim window 的訊息。
  - 模型第一版要求「送訊息時那一端還在、記在收件的 renderer 名下」，原樣就有反例：`flush` 先送排著的訊息、另一端已經關了時再拿掉這一端並送關閉，這是對的。改成「告訴一個 renderer 那一端關了之後，不再送訊息給它」（`NothingToClosedPort`），Rust 的 debug 斷言也照這一條。
- mutation test（65 個）：全部抓到。
  - 子資源（31 個）：第一輪沒抓到兩個。「`wait_for` 把 deferred 的 request 算成在等」接不到：`wait_for` 和 `waited` 各寫了一份同樣的條件，改成從 `waited` 推出來，這個 mutant 跟著不見。「`waited` 把 deferred 的 request 算成在等」接得到：補了 `a_lazy_request_waits_for_nothing`。另外先補了測試才放進 spec 的：「`forget_fetch` 拿掉」、「取消之後不 `finish_loads`」（`a_link_taken_out_delays_load_no_more`）、「local root 拿別人的」（A→B→A 的測試）。
  - WebSocket、frame sink、port 和授權、worker（19 個）：frame sink 的 2 個在送給 Viz 改成讀結果之後重跑，也抓到。沒放進 spec 的：router 自己送給 renderer 的路（`send`）把不在表裡的 renderer 當成送出了，等價，記在 `docs/test-gaps.md` 的「等價、不用處理的 mutation」；WebSocket 其他等待中的寫入（pong、close frame、回覆伺服器的 close、codec 錯誤時的 close、`shutdown`）和「期限從 `close()` 呼叫時算」做不出決定性的測試，記在 `docs/test-gaps.md` 的「只靠審查」。
  - `keepalive`（15 個）：`net` 的上限、計數和期限，Browser 給每個 loader 的最上層的文件（子 frame、新的文件、dedicated worker、shared worker）。
- 找到的：
  - 擋 parser 的 script 的 `<link>` 被拿掉時，parser 停住（`shell` 現有的 `network::a_removed_links_sheet_stops_blocking_the_parsers_scripts`、`documents::a_child_frames_script_goes_on_once_its_blocking_sheet_is_gone` 失敗）：`RetryBlockedScripts` 只看還有擋 script 的 sheet 在載入的 frame，取消把那一筆拿掉了，就沒有人排重試。改成 DOM 說取消的 sheet 裡有擋 script 的（`UnwantedLoads::scripts_unblocked`），renderer 排一次重試，重試時看每個 parser 或 deferred script 在等的 frame（Blink 的 `Document::DidLoadAllScriptBlockingResources` 也是排一個 task）。
  - 載入中被 adopt 到別的文件的 `<img>`，新的文件不在那張圖的使用者裡，舊文件 shutdown 時會被取消：`image_adopted` 讓新的文件也用它等的圖。
  - 取消的 script 不會再有回應，`ScriptFetches::fetching` 的那一筆永遠不清：`forget_fetch`。
  - `deliver_and_arrive` 不看收件的 renderer 在不在，IO thread 清完它的 port 之後才轉送的訊息把 port 記到不在的 renderer 上（讀程式碼時發現，「已決定的事項」的 2-3）。
  - 寫測試時：`net` 的 `keepalive` 整合測試一開始送出之後馬上看個數，少了最後送的那一個：工作照順序交給 NetworkService thread，看的時候它還沒拿到。改成接著送一個會失敗的請求、等它的回答（之前送的都已經開始了）再看。
- `sanity.py boundary` 的 `let_underscore_must_use` 舊債：`broadcast_channel.rs`、`shared_worker.rs` 各少一個（送的結果現在有讀），`web_contents.rs` 新加的送給 Viz 的讀結果、不加舊債。`port_router.rs` 照舊留一個：`PortClosed`、`PortReleased`、`PortLane` 的結果不讀（固定大小，不會被拒；`Gone` 由 `renderer_gone` 收）；`PortReleased`、`PortLane` 是 router 的請求，送不出去時照規則該當場照失敗處理（`request_failed`），不在這份 RFC 的範圍。
- 引擎的比較另外讀了原始碼：ipcz 的 `Parcel::~Parcel` 關掉還帶著的 object；Firefox 的 `~UniqueMessagePortId` 對沒被拿走的 id 呼叫 `ForceClose`（`MessagePort.h`）。Firefox 的 `MessagePort` 清掉排著的訊息（`mMessages.Clear()`）、忽略送不出的 `postMessage` 時沒有逐一關 port，這幾條路上 port 最後是不是經 `~UniqueMessagePortId` 關掉沒有讀到；Mojo core 的 `user_message_impl.cc` 讀不到（404）。`keepalive` 的 Chromium 的 `URLLoaderFactory` 開始時的檢查、`URLLoader` 建立時的記錄、`kDefaultDisconnectedKeepAliveURLLoaderTimeout` 讀了原始碼；`URLLoader` 毀掉時放掉的那一處只看了摘要。
- 和 Chromium 不同的地方（記在 `docs/limitations.md`）：Chromium 的 worker 的 factory 各自一個 `top_frame_id`，dedicated worker 也是；machopo 的 dedicated worker 算在它的文件底下（「已決定的事項」的 3-2）。Chromium 另限每個最上層的 frame 的網址和 header 合計 512 KiB，machopo 沒有。
- 不穩定的測試：`shell` 的 `lazy_images::which_lazy_images_load` 在第 1 步整套跑的第一輪失敗一次（`assert_no_dom_task_lost`），之後兩輪整套都過；`docs/test-gaps.md` 已經記著，`main` 上也會。
- WPT：
  - 子資源：`include.txt` 裡 `html/semantics/document-metadata/`、`html/semantics/scripting-1/the-script-element/`、`html/semantics/embedded-content/`、`css/cssom/`、`html/browsers/browsing-the-web/`、`html/webappapis/scripting/` 的 1,144 個測試：9 個不照預期。其中 8 個（`css/cssom/property-accessors.html`、`history-traversal/api-availability.html`、`the-link-element/document-without-browsing-context.html`、`the-iframe-element/` 的 4 個 sandbox 下載和 `sandbox-inherit-to-blank-document-unsandboxed-frame.html`）在拿掉 `after_task` 裡取消那一行的 build 上一樣（各 2 輪），不是這份 RFC 造成的。第 9 個 `the-img-element/decode/image-decode-iframe.html` 的第一項偶爾通過（之後的第二項逾時）：和別的測試一起跑時，有取消的 3 輪 2 次、沒有的 2 輪 0 次；單獨跑兩邊各 6 輪都是 0 次；下面 `--all` 的 4 輪也都照預期。通過是對的結果，它看 iframe 的 srcdoc 先 commit 還是圖片先載完。`the-img-element/`、`the-link-element/` 用 `--all` 跑，有取消、拿掉取消各 2 輪：178 個測試、1,987 個 subtest，4 輪完全一樣。
  - port、worker、WebSocket：`webmessaging/`、`workers/`、`FileAPI/url/` 的 488 個測試、1,871 個 subtest 照預期（`workers/baseurl/alpha/xhr-in-moduleworker.html` 是記著的 known intermittent，這次 OK）；`websockets/` 用 `--all` 跑，803 個測試、1,528 個 subtest 照預期（273 個 skip）。
  - `keepalive`：`fetch/api/`、`beacon/` 的 494 個測試、5,807 個 subtest 照預期。`fetch/api/cors/cors-keepalive.any.js.ini` 的 30 個 subtest 記成 known intermittent（`[FAIL, PASS]`），這次全部通過；它的註解說 `keepalive` 在 machopo 沒有作用、iframe 卸載時請求被取消，已經不對了，這份 RFC 沒有改它。
- K2：`python3 scripts/test.py boundary image-removed script-left-behind` 照預期通過（兩個情境的說明改成 renderer 取消；量的是記憶體：Browser 多 9 MiB、8 MiB）。沒有用 `keepalive` 的情境，不用改預期。
- 跑過的檢查（做完時）：`cargo test --workspace`（71 個測試執行檔，8,071 個通過、2 個 ignored，情境跳過）；`cargo clippy --workspace --all-targets -- -D warnings`；`cargo fmt --check`；`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`tla`、`docs`；`python3 scripts/test.py tla --crate protocol`（第 2 步）。rebase 到 RFC 0228 之後的 `main` 重跑 `cargo test --workspace`（8,099 個通過、2 個 ignored）、clippy、`cargo fmt --check` 和 `sanity.py` 的八項，都通過。

# RFC 0219 的進度：renderer 送給 Browser 的大內容

- 開始日期：2026-12-16
- 驗證平台：Linux（Fedora 45，Ryzen AI 9 HX 370，24 核、62 GiB），Rust 1.99.0；macOS 和 Windows 沒有跑

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 0 `bench.py ipc` 加三個 case（`upload-body`、`small-uploads`、`object-url-fetch`），量今天的 machopo 和 Chrome | ✅ | 2026-12-16 |
| 1a `ipc` 的兩個放大：一則訊息提到同一塊 region 兩次是壞訊息；還沒 `Mapped` 的 lane 的 region 每條通道最多 16 塊 | ✅ | 2026-12-16 |
| 1b 把手、renderer 寫的 ring 的池子（Verus）、訊息、IO thread 寫、放掉；TLA+、Miri、fuzz、`soundness.md` | ✅ | 2026-12-16 |
| 1c 量 IO thread 每一輪掃 pipe 的成本；有差才改 | ✅ | 2026-12-16 |
| 2a 上傳走把手 | ✅ | 2026-12-16 |
| 2b `createObjectURL()` 走把手 | | |
| 2c 量和驗收、收尾 | | |

## 驗收

### `ipc` 的兩個放大

| 項目 | 怎麼驗證 |
| --- | --- |
| 一則訊息裡同一塊 region 提到第二次是壞訊息（`RegionNamedTwice`），不管兩次的長度、隔多遠，複製出來的和交出去的都在那之前停；下一則訊息不受上一則影響；老實的一端寫的照常 | `cargo test -p ipc --test it -- codec::a_message_names_a_region_once`（複製出來的那條路）、`shared_buffer::a_message_names_a_region_once`（`SharedBuffer` 拿著的那條路，假的 child 對真的 host） |
| 寫的對端還沒說 map 好的 lane 的 region，加上要了、還沒做的，每條通道最多 16 塊：一次讀進來 20 個 `LaneWanted` 只做 16 塊，下一輪再要也不做；每回一個 `Mapped`（讀的對端拿到那一塊）多做一塊；通道不斷 | `cargo test -p ipc --test it -- lanes::a_writer_has_no_more_than_sixteen_regions_it_hasnt_said_it_mapped`（假的寫的對端，20 則 `LaneWanted` 在同一個 packet 裡，照 socket 一次讀到的樣子） |

### 把手和 renderer 寫的 ring

上層還沒用：這一段只有 `ipc` 的測試和證明。

| 項目 | 怎麼驗證 |
| --- | --- |
| child 送的把手由 host 建的 ring 拉過來，內容一樣；同一個把手再拉一次用同一塊 ring；拉一段、拉尾巴 | `cargo test -p ipc --test it -- getter::a_getters_bytes_are_pulled_through_a_ring_the_host_makes getter::a_getter_is_pulled_again_in_the_same_ring_and_in_parts` |
| 真的 child process：700 KiB 拉兩次、拉一段，ring 用的是平台的「對方寫」的共用記憶體，每次讀完都回到池子；host 放掉把手之後 child 不再留著位元組 | `getter::process::a_childs_getter_is_pulled_through_a_ring_the_child_writes`（Linux） |
| host 放掉最後一個把手時告訴 child；沒送出去的訊息的把手、解碼時沒被拿走的把手（冒用名字的型別）當場放掉 | `getter::a_getter_let_go_at_the_host_is_let_go_at_the_child`、`getter::a_message_that_isnt_sent_lets_its_getters_go`、`getter::a_getter_a_value_doesnt_take_is_let_go` |
| 讀的一端走了拉取就停，ring 在 child 說寫完之後給下一次拉取 | `getter::a_reader_that_goes_stops_the_pull_and_its_ring_is_the_next_pulls` |
| 同時拉的各有一塊 ring，到上限的拉不了（`Refused`），空著的留到 spare | `getter::pulls_at_once_each_have_a_ring_up_to_the_limit_and_free_ones_are_kept_up_to_the_spare` |
| 只有 child 送把手，對方的把手不能再送出去；只有 codec 序列化得了 | `getter::only_the_child_sends_getters_and_a_getter_of_the_peers_isnt_sent_on`、`cargo test -p ipc --lib getter::` |
| 通道在拉取途中結束時（child 回了一部分、或還沒回），讀到的是短的結尾，不卡住 | `getter::a_pull_the_channel_ends_under_reads_short` |
| 不照規則的 child（重複或倒退的編號、`RingGranted`、`GetterRead`、`GetterReleased`、寫超過額度、寫沒拉過的管道）和不照規則的 host（送把手、沒有的把手或 ring、範圍在外面、被用著的 ring、重開的管道、放掉兩次、收回被用著的 ring、長度不對或超過上限的 ring）都是壞訊息 | `getter::whatever_a_child_sends_of_getters_that_ours_wouldnt_closes_the_channel`、`getter::a_child_that_writes_past_a_pulls_room_or_a_pull_never_made_closes_the_channel`、`getter::a_child_keeps_to_what_its_host_may_send_of_pulls` |
| 拉的範圍在把手裡面 | Verus：`core/getter.rs` 的 `part` |
| 協定：寫的一方不可信、ring 是讀的一方的；把手的生命週期 | TLA+：`Pipe.tla`（`Owner`、`Hostile`）、`Getter.tla` |

### 上傳走把手

| 項目 | 怎麼驗證 |
| --- | --- |
| 64 KiB 以上的 body 留在 renderer，Browser 每一次送出時拉：1 MiB 的上傳、307 轉址之後再拉一次、worker 的、同步 XHR 的、`FormData` 帶 `File` 和 Browser 的 blob 的；伺服器收到的都一樣 | `cargo test -p shell --test it -- fetch::an_upload_larger_than_its_message_is_pulled_from_the_renderer_each_attempt`（renderer 是 process） |
| 訊息裡的位元組合計最多 64 KiB：剛好 64 KiB 的在訊息裡，再多一個位元組的那一段是把手；空的段不送；各段只帶長度，長度加起來和那一塊不一樣的解不出來；型別的上限是 64 KiB 加 4,096 段，不是 4,096 塊 | `cargo test -p protocol --lib -- request_body_tests` |
| keepalive 和 `sendBeacon()` 的 body 一定整個在訊息裡，renderer 走了還送得出去：keepalive 的額度放得進訊息（編譯期檢查），剛好額度的在訊息裡；frame 拿掉之後的 beacon 307 轉址再送一次 | `cargo test -p renderer --lib -- blob::tests::a_body_s_bytes_go_in_the_message_up_to_a_keepalive_s_and_past_that_are_pulled`、`cargo test -p shell --test it -- fetch::send_beacon_all_body_types_and_iframe_removal_with_redirect` |
| DevTools 的 `postData`：renderer 那一側的把手是自己的，位元組拿得到；70 KiB 的也照樣給 | `cargo test -p renderer --lib -- network_agent`、`cargo test -p ipc --lib -- getter::` |
| worker 的腳本的請求不帶 body：renderer 送的，Browser 收到就放掉，不跟著載入留著 | `cargo test -p browser --lib -- a_worker_scripts_request_goes_with_no_body` |
| 表單的 `POST` 導覽照舊（Browser 留著 body，重新載入、上一頁時再送） | `cargo test -p browser --test it -- post_data_replay_and_redirect_clear` |
| Browser 的記憶體：200 MiB 的上傳（頁面、worker、同步 XHR）、同時三個 100 MiB 的，Browser 多 2–3 MiB；同時 140 個停住的 8 MiB 上傳，ring 用完之後的是網路錯誤，伺服器讀了之後其餘的送完、下一個照常 | `python3 scripts/test.py boundary upload-over-a-message uploads-at-once sync-xhr-upload-over-a-message uploads-past-the-ring-limit` |
| 熱路徑：`fetch()` 上傳 1 MiB 的訊息數、複製次數、ring | `cargo test -p shell --test it -- hot_paths::an_upload` |

## 做過的檢查（2026-12-16 起，Fedora 45）

### 0：三個新的 case

- **新的 case**（`scripts/bench/ipc/ipc.py`）：
  - `upload-body`：一個 64 MiB 的 `fetch()` 上傳（`Uint8Array`），MiB/s；
  - `small-uploads`：50 個 256 KiB 的上傳，一個接一個，µs 一個；
  - `object-url-fetch`：頁面做的 64 MiB blob，`createObjectURL()` 之後 `fetch()` 整個讀完再撤銷，MiB/s。
- **伺服器收上傳**（`common.Server.sinks`）：上傳送到 `/sink`，伺服器一段一段讀完、不留，回答收到幾個位元組，頁面檢查長度。其他路徑的 POST 照舊是頁面的報告。
- **量測工具自己的測試**（`python3 scripts/bench/ipc/ipc_test.py`，20 個，都通過；Chrome 那一個在下載 Chrome for Testing 之後另外跑過）：
  - 新的 case 的頁面和大小；
  - sink 回答長度、不當成報告；
  - 三個新的 case 在 machopo 裡跑（Browser 和 renderer 是 process、是 thread 兩種）和在 Chrome 裡跑；
  - 少一個位元組的上傳和 blob 是錯誤，不交出數字。
- **順手修的**：`common.Server.close()` 沒有關 listening socket（只有 `shutdown()`），整組測試一起跑時 GC 印出 `ResourceWarning`。這是原本就有的，加上 `server_close()`。
- **基準**（`python3 scripts/bench.py ipc --cases upload-body,small-uploads,object-url-fetch`，3 次輪流，Chrome for Testing 152.0.7977.82）：
  - 量的是 `fe47835e` 加上工作目錄裡第 0 段和第 1a 段的改動（第 1a 段只在訊息提到 region 時多一次搜尋）。
  - 今天的 machopo 三個都比 Chrome 快：上傳的 body 整個放在一則訊息裡過去，blob 的內容也是。代價是 Browser 拿著整份（`details.md` 的「今天的程式」）。
  - 第 2c 段的驗收用 `--against` 和第 0 段的 commit 一起 build、輪流跑，不直接比這裡的數字。

  | Case | 單位 | machopo | Chrome | machopo 的時間 ÷ Chrome 的 |
  | --- | --- | --- | --- | --- |
  | `upload-body` | MiB/s | 1715.8（1702.1–1743.9） | 692.3（677.2–711.9） | 0.40 |
  | `small-uploads` | µs | 376.0（350.0–390.0） | 1149.0（1118.0–1162.0） | 0.33 |
  | `object-url-fetch` | MiB/s | 1679.8（1662.3–1706.7） | 855.6（842.1–869.6） | 0.51 |

### 1a：`ipc` 的兩個放大

- **做法和 RFC 原本寫的不同的地方**：lane 的上限只在收到 `LaneWanted` 時擋一次，算還沒回 `Mapped` 的，加上 `wanted` 裡排著的。理由寫在 `README.md` 的「`ipc` 的兩個放大」。
- **老實的一端不會一則訊息提兩次**：`Pool::put` 一段放一塊；轉交時同一塊已經有訊息在讀（`Relay::kept`），第二次就複製（`Placing::relay`、`place_from`）。
- **mutation test**（`mutants-1a.toml`，測試指令 `cargo test -p ipc --test it -- codec:: shared_buffer:: lanes::`）：8 條全部抓到。
  - `codec`：不擋、不記、只擋複製出來的、只擋拿著的。
  - lane：不設上限、多一塊、不算這一輪排著的、map 好的也算。
- `cargo test -p ipc`：全部通過。
- **fuzz**（`python3 scripts/test.py ipc fuzz`，四個各 5 分鐘，開 ASan）：都沒有失敗。`region` 跑了 766,955 次，另外三個的次數被我過濾輸出時丟掉了，沒有記下來。
- **Miri**（`python3 scripts/test.py ipc miri`，`-Zmiri-strict-provenance`）：核心的單元測試 73 個（1 個照設計跳過）、端點的整合測試 37 個，都通過。
- **其他檢查**：
  - `cargo fmt --check`；
  - `cargo clippy -p ipc --all-targets -- -D warnings`；
  - `sanity.py` 的 `unsafe`、`numerics`、`tests`、`boundary`、`spans`、`deps`、`tla`、`docs`。

  `cargo test --workspace` 和整個 workspace 的 clippy 在第 1 階段做完時跑。

### 1b：把手和 renderer 寫的 ring

- **做法和 RFC 原本寫的不同的地方**（理由都寫進 `README.md` 原本的段落）：
  - 把手在自己的模組 `ipc::getter`，不在 `ipc::data_pipe`。
  - 新的 ring 的 handle 用自己的一則 `RingGranted` 給，不是 `Granted` 多一種；和 `Granted` 一樣不另外檢查是哪一端收到。
  - `pipe` fuzzer 不加不可信的寫的一方，`endpoint` 和 `region` 兩個加。
- **實作時測試找到、修好的**：通道結束時沒有清掉讀的一側的管道，拉取讀不到結尾、一直等（`a_pull_the_channel_ends_under_reads_short` 卡住）。`over()` 現在連讀的一側一起放掉。
- **測試**：
  - `cargo test -p ipc`：lib 110 個、整合測試 146 個，都通過。
  - 新的：`getter` 的 14 個（一個是跨 process 的）、`core::getter` 和 `getter` 的單元測試、`core::control` 的三則新訊息。
  - `endpoint` fuzzer 加上把手：child 送把手，host 照輸入拉任何一段、放掉或讀，每一步檢查拉取的 ring 合計不超過上限、空著的不超過 spare、一次拉取讀到的不比要的多；種子加一組照我們的 child 那樣被拉兩次的，和在它中間插入 child 不會送的七種訊息（每個位元組各改一次）。
  - `region` fuzzer 的 ring 加上照編號拿（`take_number`）和收回（`remove`）。
- **Verus**（`python3 scripts/test.py ipc verus`）：29 個都證明。新的 `core/getter.rs` 的 `part` 把後置條件改成 `end < len` 時證明不過（28 個、1 個錯），確認它真的有檢查。
- **TLA+**（`python3 scripts/test.py ipc tla`）：142 項，結果都和預期一樣。
  - `Pipe` 95 項：
    - ring 是寫的一端的、讀的一端不被信任的那幾組，狀態數和改之前一樣（Capacity 6、Total 10 時 16,095,312 個）。
    - ring 是讀的一端的、寫的一端不被信任時，6×10 是 503,039 個狀態。不被信任的寫的一端最多送 `Min(Total, 4)` 則：沒有上限時跑了 11 分鐘還沒完，我把它停掉了。
    - 新的五個 mutation 各被它列出的不變式找到。
  - `Getter` 16 項：
    - 守規矩的兩組各 1,662,378 和 690,340 個狀態；
    - 送的一端不被信任的兩組各 3,050 和 77,183 個；
    - 六個 mutation 都被找到。
- **fuzz**（`python3 scripts/test.py ipc fuzz`，四個各 5 分鐘，開 ASan）：都沒有失敗。
  - endpoint 892,471 次；
  - frame 11,417,215 次；
  - pipe 555,650 次；
  - region 476,982 次。
  - 這一輪 region fuzzer 還沒有新的兩個操作，加上之後單獨再跑 5 分鐘：436,661 次，沒有失敗。
- **Miri**（`python3 scripts/test.py ipc miri`，`-Zmiri-strict-provenance`；端點的清單加上 getter 的測試，跨 process 的除外）：都通過，沒有洩漏。
  - 核心和 `data_pipe` 的單元測試：74 個（1 個照設計跳過），820 秒。
  - 端點的整合測試：48 個（getter 的 11 個在內），8,639 秒。同時跑著 fuzz 和 mutation test。
  - 跑的是 mutation test 之前的程式。之後改的三處都不碰 `unsafe`，所以沒有重跑：
    - `take_number` 不標成「被拿著」；
    - `PipeEnded` 一律交給 `drain_pulls`；
    - 三段新的測試。
- **mutation test**（`mutants-1b.toml`，測試指令 `cargo test -p ipc --lib --test it -- getter endpoint control core::pipe core::region region_fuzz data_pipe`）：43 條全部抓到。
  - 第一次跑時沒抓到四條，處理如下：
    - **解碼之後沒清掉交接用的 thread-local**：補了冒用把手名字的型別的測試（`a_getter_a_value_doesnt_take_is_let_go`）。
    - **child 收下把手**：補了不照規則的 host 送把手的一段。
    - **通道結束時沒放掉對方還沒回的拉取**：補了 child 還沒回、host 就關掉的一段。
    - **照編號拿的 ring 標成「被拿著」**：等價。「被拿著」只對 `lend` 和 `released` 有用，ring 兩個都不經過。我拿掉那一行，在說明裡寫為什麼。
  - 另外有一條等價：讀的一端已經放掉時，`PipeEnded` 當場還 ring、或交給同一輪的 `drain_pulls` 還，結果一樣。我拿掉當場還的那個分支，一律交給 `drain_pulls`。
  - 涵蓋的範圍：
    - 把手：放掉、範圍、長度 0、交接的 thread-local、送不出去時放掉；
    - 編號：不往上、重複、最後一個；
    - 哪一端送、哪一端收；
    - 拉取：ring 的大小和重用、ring 建成對方寫的（只有跨 process 的測試抓得到）、`RingGranted`、管道的編號、預期的長度；
    - 讀的一端放掉：叫醒 IO thread、不取消、還 ring 的時機；
    - 通道結束時的拉取；
    - child 那一側：寫進哪個池子、`PipeClosed` 之後說寫完、還 ring、收回、範圍、ring 的檢查、寫、放掉。
- **留給 2a**：收的一端沒有解出那則訊息的值時（handler 不認得它、提早回錯誤），把手的位元組留在 renderer，直到通道結束（`crates/ipc/README.md` 的「getter」）。接上傳時確認 Browser 收到的每一條路都解出把手，做不到的記進 `docs/limitations.md`。
- **其他檢查**：
  - `cargo fmt`；
  - `cargo clippy -p ipc -p protocol --all-targets -- -D warnings`；
  - `sanity.py` 的 `unsafe`、`numerics`、`tests`、`boundary`、`spans`、`deps`、`tla`、`docs`。

### 1c：IO thread 每一輪掃 pipe 的成本

- **怎麼量**：獨立的 microbenchmark，量完就刪了，沒有放進 repo。
  - 兩個端點接在一對真的通道上（Linux 的 `Channel::pair`），各有一個 `IoLoop`、各在一條 thread 上，`perf` profile。
  - host 先開 N 條閒著的管道：來源沒有資料，child 拿著讀的一端不讀，每條的 ring 64 KiB。
  - 之後量兩件事：
    - 5,000 次一來一回的小訊息（每一則讓兩端的 IO thread 各轉一輪），取中位數；
    - 一條 256 MiB 的下載：寫的一端一次 64 KiB，讀的一端用 `read_into`。
  - 每個 N 輪流跑 7 次，取中位數，括號是最小和最大。
- **結果**：開著的管道的額度原本是線性搜尋，IO thread 每一輪是「在餵的條數 × 開著的條數」。量到有差（第 4 條），改成照編號找。
  - 改法是二分搜尋：開著的管道本來就照編號遞增加進去，只要關掉時保持其餘的順序（`Vec::remove`，不用 `swap_remove`），沒有多一個要維護的索引。
  - 一來一回的時間在 1,000 條時多出約 123 µs，3,000 條時是它的 8.5 倍，是平方的。改了之後是線性的，每條閒著的管道每一輪約 15 ns。

  | 閒著的管道 | 下載，改之前（MiB/s） | 下載，改之後 | 一來一回，改之前（µs） | 一來一回，改之後 |
  | --- | --- | --- | --- | --- |
  | 0 | 18,713.5（10,123.2–19,697.5） | 18,099.7（11,520.9–19,841.0） | 5.5（5.1–10.3） | 4.8（4.1–11.0） |
  | 100 | 15,806.6（11,247.8–17,591.5） | 17,823.7（12,554.4–18,789.3） | 6.6（6.1–9.1） | 5.7（5.0–11.6） |
  | 300 | 10,767.9（8,445.1–11,953.5） | 15,417.6（10,223.6–16,765.3） | 19.8（19.5–27.4） | 9.1（8.4–10.1） |
  | 1,000 | 2,914.4（2,637.6–2,987.5） | 11,086.7（7,337.8–11,455.1） | 128.8（127.8–163.0） | 19.5（19.2–42.7） |
  | 3,000 | 417.3（403.7–424.7） | 5,880.2（5,434.6–6,061.8） | 1,050.1（1,039.6–1,062.2） | 54.4（54.0–55.1） |

  0 條的那一列只開著下載的那一條，兩種找法做的事一樣，前後的差是每次量之間的差。
- **剩下的不改**：每一輪對每一條在餵的管道讀一次來源（拿一次它的鎖）、找一次額度。
  - 要拿掉這一段，得改成只餵有動靜的管道（Mojo 的做法：每條管道一個 watcher），是一個新的機制。
  - 一個 renderer 開著的管道受 ring 的上限限制：256 MiB，每條至少 64 KiB，最多 4,096 條。1,000 條時每一輪多 15 µs。
- **mutation test**（`mutants-1c.toml`，測試指令 `cargo test -p ipc --lib --test it -- core::pipe pipe_fuzz endpoint getter pipe_in_message data_pipe`）：5 條全部抓到。
  - 三處關掉時打亂順序（`swap_remove`）：新的 `a_pipe_is_found_by_its_number_whichever_went_before_it`；
  - 沒空間時把管道從在餵的拿掉、關掉的管道繼續餵：端點的測試。
- `cargo test -p ipc`：lib 111 個、整合測試 146 個，都通過。
- **fuzz**：`pipe`、`endpoint` 各 5 分鐘（開 ASan），都沒有失敗，`pipe` 373,991 次、`endpoint` 408,754 次。這一段沒有 `unsafe` 的改動，沒有跑 Miri。
- **第 1 階段做完的檢查**：
  - `cargo test --workspace`：70 個測試 binary，7,776 個通過，2 個照設計跳過；
  - `cargo fmt --check`；
  - `cargo clippy --workspace --all-targets -- -D warnings`；
  - `sanity.py` 的 `unsafe`、`numerics`、`tests`、`boundary`、`spans`、`deps`、`tla`、`docs`。
- **rebase 到 A4 做完的 `main`（`a2e25ba3`）之後**：
  - 衝突只有 `rfcs/README.md` 的索引表。`crates/ipc/tla/check.py` 兩邊改的是不同段，自動合併；A4 在 `ipc` 只改了這個檔案。
  - 整個 workspace 的 clippy、sanity 的八項通過。
  - `cargo test --workspace` 第一次在 `shell` 的整合測試失敗 3 個，之後整個 `shell` 的 binary 連跑 6 次都通過，`--no-fail-fast` 再跑一次整個 workspace 也通過（70 個 binary，7,821 個通過，2 個照設計跳過）。三個都是機器忙時才出現、和 `ipc` 無關：
    - `lazy_images::which_lazy_images_load`：renderer 的 debug 檢查說有一個 DOM 的 task 過期、scheduler 裡沒有東西會跑它。已經記在 `docs/test-gaps.md`，`main` 上也會失敗。
    - `devtools::what_a_task_leaves_for_the_browser_goes_as_it_ends`：`("blob", 3)` 和 `("/doc", 3)` 同樣的計數，排序對調。RFC 0190 記過同一個失敗。
    - `site_per_process::oopif_popup_disowns_its_opener_multi_process`：`before` 是 `false`。測試的頁面靠時間差：`/landed` 送出 `postMessage` 之後 100 ms 就把 `opener` 設成 `null`，top 要在這 100 ms 內處理那則 `message` 才看得到 `true`。輸出裡沒有壞訊息，也沒有 renderer 被結束。修法是讓 `/landed` 等 top 回覆之後才放掉 `opener`，不在這份做。

### 2a：上傳走把手

- **做的**：照「已決定的事項」第 9、10 條。
  - `ResourceRequest` 的 body 只剩一種：`RequestBody`，訊息裡的位元組合計最多 64 KiB，其餘的是把手。
  - Browser 把它做成 `net::UploadBody`，`net` 只有一條路；單一段位元組交給 reqwest 不複製。
  - 表單的 `POST` 導覽也走 `UploadBody`，表單的 `PostData` 照舊。
- **`protocol` 的 API 用 `BigBuffer`**：`sanity.py boundary` 不讓 `protocol` 裡出現 `Bytes`，`BigBuffer` 包著 `Bytes`，互換不複製。所以 `Upload`、`BodyPart` 的位元組叫 `Data`，和 `RequestBodyPart::Data` 一樣。
- **1b 留下的「Browser 收到的每一條路都解出把手」**：照 `protocol` 列出來，帶把手的只有 `RequestBody`，在三種 renderer 送給 Browser 的訊息裡（`FetchResource`、`FetchResourceSync`、`DedicatedWorkerCreated`），Browser 送給 renderer 的訊息沒有。
  - 三種都在 IO thread 解出整個值，被擋下的連值一起放掉。
  - `FetchResource`、`FetchResourceSync` 的 body 交給載入。
  - `DedicatedWorkerCreated` 的 body 原本沒人讀、跟著載入留到結束，現在收到就放掉（Chromium 的 worker 主腳本是 Browser 自己發的 `GET`），加了一個測試。
- **Browser 的記憶體**：除了 ring，hyper 每條連線還握著還沒寫出去的 body，收到 408 KiB 才停止要下一塊（hyper 1.11.1 的 `DEFAULT_MAX_BUFFER_SIZE`）。`net` 一塊 64 KiB，所以一條約 470 KiB。
  - 140 個停住的上傳的情境量到 124 MiB：ring 64 MiB，其餘的是這個。
  - reqwest 0.13.5 沒有開放這個上限。今天的串流上傳也是這樣，不在這份改。
  - 那個情境的記憶體上限設成 192 MiB，記進 `docs/limitations.md`。
- **壓力測試**（`python3 scripts/test.py boundary`）：
  - 改成預期通過的兩個：`upload-over-a-message` 之前是 `TypeError`，現在通過、Browser 多 2 MiB；`uploads-at-once` 之前 Browser 多約 700 MiB，現在多 2 MiB。
  - 新的兩個都通過：`sync-xhr-upload-over-a-message`（Browser 多 3 MiB）、`uploads-past-the-ring-limit`（124 MiB，上面那一條）。
  - 計畫裡的另外兩個改了做法，理由寫在正文的「測試」：ring 的上限用真的；keepalive 用編譯期檢查和單元測試。
  - 伺服器的 `/sink` 加了 `stall`，`python3 scripts/boundary/boundary_test.py` 40 個通過。
- **mutation test**（`mutants-2a.toml`，每個 mutant 用會抓到它的那幾個測試）：20 個，19 個抓到、1 個等價。
  - 第一次跑沒抓到兩個，補了測試：
    - `parts()` 裡超出那一塊的段是 `Broken`：從公開的 API 走不到，是不讓 Browser panic 的防禦（`Bytes::slice` 超出範圍會 panic），新的 `a_part_past_a_bodys_bytes_is_broken`；
    - Browser 略過壞掉的段：fetch 上傳帶壞掉的 blob 沒有測試，新的 `a_request_body_is_uploaded_as_its_parts_are`。
  - 一個 mutant 寫錯了編不過，改寫之後抓到。
  - 等價的：單一段位元組改走串流，送出去的長度和內容一樣。
  - getter 拉不到的兩種錯誤（`OutOfRange`、`Refused`）對到 `net` 的哪一種不列 mutant：上傳都失敗，頁面只看到網路錯誤，看不出差別。
- **測試**：
  - `cargo test -p ipc -p protocol -p net -p browser -p renderer` 都通過；
  - `cargo test -p shell --test it -- fetch:: hot_paths:: xhr:: blob_registry::` 55 個通過；
  - **fuzz**（`python3 scripts/test.py browser fuzz`，各 5 分鐘）：都沒有失敗，`renderer_message` 240,743 次、`compromised_renderer` 67,364 次；
  - **WPT**（`python3 scripts/test.py wpt fetch/ xhr/ FileAPI/ beacon/`）：1,179 個測試、11,012 個 subtest，沒有意外的結果。間歇的兩個原本就標在預期結果裡：`fetch/api/cors/cors-keepalive.any.html`（unload 時的 keepalive）、`xhr/send-content-type-string.htm`；
  - `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`；
  - `sanity.py` 的八項；
  - `python3 scripts/protocol_overview.py --check`。

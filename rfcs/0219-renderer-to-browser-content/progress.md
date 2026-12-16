# RFC 0219 的進度：renderer 送給 Browser 的大內容

- 開始日期：2026-12-16
- 驗證平台：Linux（Fedora 45，Ryzen AI 9 HX 370，24 核、62 GiB），Rust 1.99.0；macOS 和 Windows 沒有跑

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 0 `bench.py ipc` 加三個 case（`upload-body`、`small-uploads`、`object-url-fetch`），量今天的 machopo 和 Chrome | ✅ | 2026-12-16 |
| 1a `ipc` 的兩個放大：一則訊息提到同一塊 region 兩次是壞訊息；還沒 `Mapped` 的 lane 的 region 每條通道最多 16 塊 | ✅ | 2026-12-16 |
| 1b 把手、renderer 寫的 ring 的池子（Verus）、訊息、IO thread 寫、放掉；TLA+、Miri、fuzz、`soundness.md` | ✅ | 2026-12-16 |
| 1c 量 IO thread 每一輪掃 pipe 的成本；有差才改 | | |
| 2a 上傳走把手 | | |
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

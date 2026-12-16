# RFC 0219 的進度：renderer 送給 Browser 的大內容

- 開始日期：2026-12-16
- 完成日期：2026-12-16
- 驗證平台：Linux（Fedora 45，Ryzen AI 9 HX 370，24 核、62 GiB），Rust 1.99.0；macOS 和 Windows 沒有跑

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 0 `bench.py ipc` 加三個 case（`upload-body`、`small-uploads`、`object-url-fetch`），量今天的 machopo 和 Chrome | ✅ | 2026-12-16 |
| 1a `ipc` 的兩個放大：一則訊息提到同一塊 region 兩次是壞訊息；還沒 `Mapped` 的 lane 的 region 每條通道最多 16 塊 | ✅ | 2026-12-16 |
| 1b 把手、renderer 寫的 ring 的池子（Verus）、訊息、IO thread 寫、放掉；TLA+、Miri、fuzz、`soundness.md` | ✅ | 2026-12-16 |
| 1c 量 IO thread 每一輪掃 pipe 的成本；有差才改 | ✅ | 2026-12-16 |
| 2a 上傳走把手 | ✅ | 2026-12-16 |
| 2b `createObjectURL()` 走把手 | ✅ | 2026-12-16 |
| 2c 量和驗收、收尾 | ✅ | 2026-12-16 |

## 驗收

### `ipc` 的兩個放大

| 項目 | 怎麼驗證 |
| --- | --- |
| 一則訊息裡同一塊 region 提到第二次是壞訊息（`RegionNamedTwice`），不管兩次的長度、隔多遠，複製出來的和交出去的都在那之前停；下一則訊息不受上一則影響；老實的一端寫的照常 | `cargo test -p ipc --test it -- codec::a_message_names_a_region_once`（複製出來的那條路）、`shared_buffer::a_message_names_a_region_once`（`SharedBuffer` 拿著的那條路，假的 child 對真的 host） |
| 寫的對端還沒說 map 好的 lane 的 region，加上要了、還沒做的，每條通道最多 16 塊：一次讀進來 20 個 `LaneWanted` 只做 16 塊，下一輪再要也不做；每回一個 `Mapped`（讀的對端拿到那一塊）多做一塊；通道不斷 | `cargo test -p ipc --test it -- lanes::a_writer_has_no_more_than_sixteen_regions_it_hasnt_said_it_mapped`（假的寫的對端，20 則 `LaneWanted` 在同一個 packet 裡，照 socket 一次讀到的樣子） |

### 把手和 renderer 寫的 ring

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

### `createObjectURL()` 走把手

| 項目 | 怎麼驗證 |
| --- | --- |
| 記憶體裡的 blob 登記時帶把手，不帶位元組；送不出去（Browser 不在了）的網址不記成在 | `cargo test -p renderer --lib -- loader::tests::blob_urls_are_registered_and_revoked loader::tests::a_blob_url_not_sent_is_not_live` |
| Browser 照長度先扣 renderer 和 partition 的預算，扣不到的不拉；收齊之後扣的跟著 blob，少了、多了、拉到一半放手、關掉之後都退回 | `cargo test -p blob_storage --test it -- room_for_a_blob_still_to_come_is_charged_before_it_comes` |
| 拉進 blob storage、讀得到，記在 renderer 的 blob 預算上，網址沒了才退回；超過預算的網址是壞掉的（網路錯誤）、不扣；空的不拉 | `cargo test -p browser --lib -- a_blob_urls_blob_is_pulled_charged_to_its_renderer` |
| 還在拉的四種交錯：拉到一半有載入（等拉完）、拉到一半撤銷（撤銷之前的載入照樣讀完、之後的讀不到）、拉到一半 renderer 結束或網址被忘掉（沒有載入在等時停止拉）、拉失敗（在等的和之後的都是網路錯誤） | `cargo test -p net --test it -- blob_loads` |
| Browser 的記憶體：200 MiB 的 blob 網址讀得到；十個 100 MiB 的網址，兩個放得進 renderer 的預算、其餘壞掉（頁面檢查第一個讀得到、第十個讀不到），renderer 照常；Browser 都多 203 MiB | `python3 scripts/test.py boundary object-urls-at-once blob-fetch-over-a-message` |
| 熱路徑：登記並讀 1 MiB 的 blob 網址的訊息數、複製次數、ring | `cargo test -p shell --test it -- hot_paths::a_blob_url_registered_and_read` |

### 吞吐量（第 6 條）

`python3 scripts/bench.py ipc --against <commit> --runs 5`：兩個版本輪流各 5 次，每個 case 在新開的 machopo 裡先跑 2 次不計時、再計時 10 次；數字是一個版本所有的值的中位數（95% 區間）。

- **三個新的 case 和第 0 段（`546e6954`）比**：都沒有變差。`small-uploads` 的區間重疊，門檻維持 64 KiB（第 2 條）。

  | Case | 單位 | 第 0 段 | 現在 | 現在的時間 ÷ 第 0 段的 |
  | --- | --- | --- | --- | --- |
  | `upload-body` | MiB/s | 1725.1（1636.8–1743.9） | 3248.7（3122.0–3516.5） | 0.53 |
  | `small-uploads` | µs | 358.0（346.0–380.0） | 340.0（334.0–366.0） | 0.95 |
  | `object-url-fetch` | MiB/s | 1695.4（1666.7–1706.7） | 2233.9（2169.5–2285.7） | 0.76 |

  - `upload-body` 快了將近一倍：body 不再整個複製進 `BigBuffer`、經過通道、在 Browser 收齊，而是從 renderer 的 `Bytes` 寫進 ring、Browser 從 ring 讀一次給 reqwest。
  - `object-url-fetch` 快了約三成：登記時拉進一次配置好的一塊（`fill_from`），讀的時候從 blob storage 寫進下載的 ring。
  - 和 Chrome 的數字（只記錄）是第 0 段量的，在「0：三個新的 case」：做之前的 machopo 三個都已經比 Chrome 快。
- **其他 case 和 `7c689b9d` 比**：除了 `frame-round-trip`，區間都重疊。

  | Case | 單位 | `7c689b9d` | 現在 | 現在的時間 ÷ `7c689b9d` 的 |
  | --- | --- | --- | --- | --- |
  | `fetch-body` | MiB/s | 3555.6（3265.3–3678.2） | 3516.5（3404.3–3678.2） | 1.01 |
  | `script` | MiB/s | 1126.8（1111.1–1159.4） | 1126.8（1095.9–1159.4） | 1.00 |
  | `small-scripts` | µs | 178.8（177.0–182.5） | 179.0（175.0–182.5） | 1.00 |
  | `medium-scripts` | MiB/s | 971.7（937.5–1000.0） | 995.9（967.7–1016.9） | 0.98 |
  | `frame-round-trip` | µs | 30.5（30.0–30.8） | 31.6（31.2–32.0） | 1.04 |
  | `cookie-round-trip` | µs | 12.2（12.1–12.4） | 12.4（12.2–12.6） | 1.01 |
  | `cookie-round-trip-while-loading` | µs | 13.5（13.2–14.3） | 14.2（13.5–14.8） | 1.05 |
  | `post-message` | MiB/s | 1600.0（1584.2–1608.0） | 1580.3（1561.0–1592.0） | 1.01 |

- **`frame-round-trip` 和第 0 段比**：`7c689b9d` 和第 0 段之間有 A4 的四個 commit（其中一個改 Browser 轉 frame 訊息經過的 `frame_tree.rs`、`web_contents.rs`），所以再和第 0 段比一次。區間重疊，照第 13 條算通過。

  | Case | 單位 | 第 0 段 | 現在 | 現在的時間 ÷ 第 0 段的 |
  | --- | --- | --- | --- | --- |
  | `frame-round-trip` | µs | 31.0（30.4–31.4） | 31.7（30.8–32.2） | 1.02 |

  - 和 `7c689b9d` 差的那約 1 µs 裡，`7c689b9d` 到第 0 段（A4）的那一段沒有直接量（兩個 commit 沒有一起 build、輪流跑過）；兩次量的第 0 段和 `7c689b9d` 分別是 31.0 和 30.5。
  - 讀程式：這份在每則訊息上多的只有解碼時一個空的 `Vec`（不配置）和 newtype 的名字多比一次；frame 的訊息不帶 region、把手和 pipe，第 1c 段的找法和 ring 的池子不經過。

## 做過的檢查（2026-12-16，Fedora 45）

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

### 2a：上傳走把手

- **做的**：照「已決定的事項」第 9、10 條。
  - `ResourceRequest` 的 body 只剩一種：`RequestBody`，訊息裡的位元組合計最多 64 KiB，其餘的是把手。
  - Browser 把它做成 `net::UploadBody`，`net` 只有一條路；單一段位元組交給 reqwest 不複製。
  - 表單的 `POST` 導覽也走 `UploadBody`，表單的 `PostData` 照舊。
- **`protocol` 的 API 用 `BigBuffer`**：`sanity.py boundary` 不讓 `protocol` 裡出現 `Bytes`，`BigBuffer` 包著 `Bytes`，互換不複製。所以 `Upload`、`BodyPart` 的位元組叫 `Data`，和 `RequestBodyPart::Data` 一樣。
- **Browser 收到的每一條路都解出把手**（收的一端沒有解出那則訊息的值時，把手的位元組留在 renderer 直到通道結束，`crates/ipc/README.md` 的「getter」）：照 `protocol` 列出來，帶把手的只有 `RequestBody`，在三種 renderer 送給 Browser 的訊息裡（`FetchResource`、`FetchResourceSync`、`DedicatedWorkerCreated`），Browser 送給 renderer 的訊息沒有。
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

### 2b：`createObjectURL()` 走把手

- **先扣、之後填入**：`blob_storage` 加了 `reserve_bytes_for`（照長度扣 renderer 和 partition 的預算）和 `BytesReservation::fill_from`（把 pipe 讀進一次配置好的一塊，剛好是預留的長度時變成 blob，扣的跟著它）。原本的 `register_bytes_for` 要位元組已經在手上，拉之前扣不到。
- **「還在拉」的狀態**：`net` 的網址項目放一個 `tokio::sync::watch` 的接收端，載入在開始時（呼叫的 thread 上查表時）複製一個，在 network thread 上等它有值；拉的 task 同時等「沒有接收端了」（`Sender::closed`），先到的是它就停止拉、退回預算（第 12 條）。
  - 原本同步的 `open` 和 `load` 只剩 `net` 自己的單元測試用，搬進測試模組。
  - 只有測試在用的 `read_blob_url` 改成在 network thread 上等、讀完整個 body 再交給呼叫的 thread：拉進 blob storage 的 blob 以前它讀不到。
- **送的結果**：renderer 的兩處 `RegisterBlobUrl`（document 和 worker）送不出去時不把網址記成在，`LET_UNDERSCORE_EXPECT_ALLOWED` 的 `loader.rs` 3 → 2、`worker_thread.rs` 9 → 8；`RegisterBlobUrl` 的 `data` 不再是 `legacy_unbounded`（`protocol/src/renderer.rs` 93 → 92）。`mime_type` 還是，所以 `MESSAGES.md` 的大小欄不變。
- **假的 renderer 做的訊息**：`browser` 的訊息產生器做不出 getter（只有通道做得出），`RegisterBlobUrl` 選到 `Getter` 時整則做不出來。改成 enum 的 variant 也能略過（換下一個），和 `Option`、序列一樣。
  - `messages_made_reach_what_takes_the_pages_loader` 算「登記到了」原本靠讀得到內容；現在做得出的只有 `Blob`（編的 id 被擋）和 `Broken`，改成算查得到的（壞掉的也算），seed 從 1,000 個加到 3,000 個：登記到 28 個，loader 都是編的時候 3 個（暫時讓產生器不選 Browser 給的量到），門檻 14。
- **熱路徑**：登記並讀 1 MiB 的 blob 網址，renderer 是 process 時 4 則訊息、複製 4 次（拉進來、讀出去各寫進 ring、讀出來一次）、兩塊 512 KiB 的 ring；thread 模式拉進 blob storage 時複製一次（不經過 ring，不在數裡）。thread 模式少這一次要多一條「整塊在手上就直接拿」的路，只有 `--single-process` 用得到，不做。
- **壓力測試**（`python3 scripts/test.py boundary`）：
  - `blob-fetch-over-a-message` 之前登記送不出去、讀不到，現在通過，Browser 多 203 MiB；
  - `object-urls-at-once` 之前 Browser 多到超過 768 MiB，現在通過，Browser 多 203 MiB：兩個 100 MiB 放得進 renderer 的 256 MiB，其餘壞掉；
  - 兩個的記憶體上限都設成 320 MiB（renderer 的 blob 預算 256 MiB 加拉取的 ring 64 MiB），預期改成通過；
  - 超過預算的網址讀不到由 browser 的單元測試檢查；頁面的兩項檢查在第 2c 段加。
- **mutation test**（`mutants-2b.toml`，每個 mutant 用會抓到它的那幾個測試）：16 個，16 個抓到。
  - 沒列 mutant 的：拉的時候不等 pipe 有資料（`notified.await` 拿掉）只是空轉，結果一樣；空的網址不經過預留，經過的話扣 0，結果一樣。
  - Browser 把拉失敗（`fill_from` 回錯）登記成 `Broken` 的那一個 `map_or` 沒有單元測試：測試裡的 getter 是 Browser 自己的，拉不會失敗。拉失敗之後網址怎麼樣由 `net` 的 `a_blob_whose_pull_failed_is_broken` 測，這一個對應靠審查。
- **測試**：
  - `cargo test -p protocol -p blob_storage -p net -p browser -p renderer` 1,490 個通過；
  - `cargo test -p shell --test it -- blob fetch:: xhr:: hot_paths::` 68 個通過；
  - **fuzz**（`python3 scripts/test.py browser fuzz`，各 5 分鐘）：都沒有失敗，`renderer_message` 245,191 次、`compromised_renderer` 61,740 次。fuzz 的 binary 也編訊息產生器，那裡的 `BTreeSet` 只剩測試用，編出一個沒用到的 import 的 warning，改成測試裡寫完整路徑；
  - **WPT**（`python3 scripts/test.py wpt FileAPI/ fetch/ xhr/ workers/`）：1,499 個測試、12,449 個 subtest，沒有意外的結果。間歇的三個原本就標在預期結果裡：`fetch/api/cors/cors-keepalive.any.html`、`xhr/send-content-type-string.htm`、`workers/baseurl/alpha/xhr-in-moduleworker.html`；
  - 改到的 crate 的 clippy（`-D warnings`）、`cargo fmt --check`；
  - `sanity.py` 的八項；
  - `python3 scripts/protocol_overview.py --check`。

### 2c：量和驗收、收尾

- **`object-urls-at-once` 的頁面加兩項檢查**（不另加情境，2026-12-16 確認）：第一個網址讀得到、是 100 MiB；第十個讀不到（網路錯誤）。
  - machopo：預期的通過，Browser 多 203 MiB，blob 用了 256 MiB 裡的 200 MiB；
  - Chrome（`--browser chrome`）：頁面的兩項都通過（它的第十個也讀不到），Browser 多 539 MiB，超過 320 MiB 的上限，所以 Chrome 在這個情境是失敗。它的上限是整個 profile 一份（64 位元桌面版固定 2 GiB，`blob_memory_controller.cc` 的 `CalculateBlobStorageLimitsImpl`），不是每個 renderer；上限不改。
- **吞吐量**：照第 6 條和第 0 段、和 `7c689b9d` 比，`frame-round-trip` 再和第 0 段比一次（第 13 條）；結果在上面的「吞吐量（第 6 條）」。三次都是 `python3 scripts/bench.py ipc --against <commit> --cases <case> --runs 5`，兩個版本輪流各 5 次。
- **只靠審查的一處**記進 `docs/test-gaps.md`：Browser 把拉失敗的網址登記成壞掉的那一支（第 2b 段的 mutation test 那一條）。

### 每個階段結束的檢查

- **第 1 階段**：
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
- **第 2 階段**：
  - `cargo test --workspace --no-fail-fast`：70 個測試 binary，7,839 個通過，2 個照設計跳過，1 個失敗：`browser` 的 `dom_storage::a_pages_local_storage_lasts_in_the_profiles_folder`，重開同一個 profile 的資料夾時 `InUse`，占用的是測試自己的 process。`docs/test-gaps.md` 已經記著同樣的失敗（關閉不等 partition 的背景 thread 放掉資料夾的鎖）；這個測試不碰上傳和 blob，沒有重跑；
  - `cargo fmt --check`；
  - `cargo clippy --workspace --all-targets -- -D warnings`。
  - `python3 scripts/test.py boundary`：71 個情境，沒有意外的結果；這份的四個都是預期的通過（`upload-over-a-message`、`uploads-at-once` Browser 多 3 MiB，`blob-fetch-over-a-message`、`object-urls-at-once` 多 203 MiB、blob 用了 256 MiB 裡的 200 MiB）；
  - `python3 scripts/test.py boundary --explore 20`：20 個 seed 都通過。
- **merge 前的 rebase**：rebase 到 `main` 的 `32c48876`（多了 `dom_js` 的 streams 測試和一個情境的修正、RFC 0220 和 0221 的草稿）。衝突只有 `rfcs/README.md` 的索引（第 0 段和第 2c 段各一次，新的兩列都留）。上游沒有改這份動到的程式，所以沒有重跑整個 workspace 的測試；`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test -p dom_js --test it -- streams`（39 個）和 `sanity.py` 的八項都通過。路線圖的 B2 連到這份。

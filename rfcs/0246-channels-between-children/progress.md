# RFC 0246 的進度：child 之間的通道

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

- 開始日期：2026-12-19
- 驗證平台：每個階段各自寫明在哪台機器上跑過（已決定的事項第 3 條）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 核心和 Linux | ✅ | 2026-12-19 |
| 2 macOS | | |
| 3 Windows | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| host 建一對、兩個 child 直接講話（訊息、region、管道，兩個方向） | `crates/ipc/tests/it/ends_between_children.rs` 的 `two_children_talk_over_the_channel_their_host_gave_them`（真的 process）；`end_in_message.rs` 的 `a_host_has_two_children_talk_without_it_one_attaching_as_a_host_does`（`local`，兩個方向的 region） |
| 只有能附的一端建得出、送得出一端；一端只送一次 | `end_in_message.rs` 的 `only_a_host_makes_ends_and_a_child_sends_none`、`only_the_codec_sends_an_end_once_and_only_from_an_end_that_attaches` |
| 收的一端的檢查（不是這則訊息的、交過的、不是一端的 handle） | `end_in_message.rs` 的 `handles_that_arent_…`、`a_handle_two_ends_name_is_one_ends_…`；`linux_channel.rs` 的 `an_end_that_crosses_is_one_unix_stream_socket` |
| 一端在路上的每個時候沒了，另一端聽到（K4） | `ends_between_children.rs` 的 `an_end_never_sent_is_its_peer_gone`、`an_end_that_a_child_never_read_is_its_peer_gone`、`a_child_killed_is_heard_by_the_other_whose_host_channel_goes_on`；`end_in_message.rs` 的 `an_end_still_in_its_hosts_queue_goes_with_the_channel` |
| 拿不能附的一端的 child 不被信任的地方照舊（附 handle 是壞訊息、只關那一條；region map 不成可寫） | `ends_between_children.rs` 的 `a_handle_from_the_child_that_may_not_attach_closes_that_channel_alone`、`a_child_cant_map_to_write_what_the_other_sends_it` |
| 現有的路沒有變慢 | `bench.py ipc --against` |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 1：核心和 Linux（2026-12-19，Linux）

- **新的測試**：`crates/ipc/tests/it/end_in_message.rs`（10 個，`local`，也在 Miri 的清單裡）、`ends_between_children.rs`（7 個，host 加兩個真的 child，現在只在 Linux 編）、`linux_channel.rs` 的 `an_end_that_crosses_is_one_unix_stream_socket`；`endpoint` fuzzer 的 child 附的 handle 一半是通道的一端。`cargo test -p ipc`：114 + 183 個都通過。
- **測試放在哪**：跨 process 的測試原本打算放在 `process_channel.rs`，改成另一個檔案（README 的「測試」寫了理由）；用 `process_channel.rs` 的 `Host`、`command`、`Alone`。
- **看測試是不是空過**：把 child 的回答改壞（`echo` 換成 `echx`），`two_children_talk_…` 失敗；把拿不能附的一端的 child 改成 map 成唯讀，`a_child_cant_map_to_write_…` 失敗（唯讀 map 得成）。
- **Mutation test**（`mutants.toml`，15 條）：13 條第一次就抓到。沒抓到的兩條：
  - `Link::channel_ends` 只看另一條通道能不能附：沒有「這條不能附、另一條能附」的測試，補在 `only_a_host_makes_ends_and_a_child_sends_none`，重跑兩條都抓到。
  - 拿掉 `Placing::end` 開頭的 `may_attach`：等價。核心的 `Sender::send` 在不能附的一端看到 handle 就拒絕，端點回一樣的 `Refused`，記進 `docs/test-gaps.md` 的「等價、不用處理的 mutation」。
  - 先補的三個測試（寫 spec 時看出來可能抓不到的）：一則訊息帶兩個一端（handle 的起點）、經過端點把同一個 handle 提兩次、冒用名字的型別沒拿走的一端。
  - 一條沒列：codec 寫的個數固定成 1。現在的平台（Linux、`local`）一端都剛好一個 handle，在這兩個平台上是等價的；macOS 的一端是兩個 right，那個階段再列。
- **fuzz**：`endpoint` 10 分鐘，2,676,864 次，沒有失敗。
- **Miri**：`test.py ipc miri` 整組通過（核心和 `data_pipe` 77 個、端點的 67 個）；`end_in_message::` 10 個另外跑也都通過（214 秒，`-Zmiri-strict-provenance`），清單加上它。
- **整個 workspace**：`cargo test --workspace` 8,555 個通過、0 個失敗；`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs 都通過。
- **型別檢查**：`cargo check -p ipc --tests` 在 `x86_64-pc-windows-msvc` 和 `aarch64-apple-darwin` 都過（那兩個平台的 `End` 是 `Infallible`，`ends` 回 `None`）。
- **`bench.py ipc --against 52cc468e`**（AMD Ryzen AI 9 HX 370，接電源，每邊 3 次輪流；量的時候 Miri 在另一個核心上跑）：15 個 case 的 95% 區間都和改之前重疊。最大的兩個差：`cookie-round-trip-while-loading` 17.7 對 18.8 µs（17.2–18.2 對 17.7–19.2）、`fetch-body` 3168 對 3333 MiB/s（快了）。
- **直連和經過 host 轉送**（`latency/`，`cargo run --release`；同一台機器，Miri 跑完、沒有別的工作時，兩次不固定核心、兩次固定在 0-3、12-15 號核心，每次三輪，共 12 對）：`a` 對 `b` 一則一則送小訊息、每則等回答，再送 512 則 1 MiB、最多 8 則沒回答。直連是 host 給的那條通道（`a` 能附）；轉送是兩個 child 各自和 host 的通道，host 的 IO thread 解碼之後照樣送給另一個（大的位元組在 host 複製出來、再複製進給另一個的 region：`protocol` 的 `RelayBuffer` 不這樣複製，所以吞吐量的差比實際轉送的大）。

  | | 直連 | 轉送 | 轉送 ÷ 直連（每一對的中位數，範圍） |
  | --- | --- | --- | --- |
  | 來回一趟的中位數 | 6.9 µs（4.7–10.6） | 13.1 µs（8.7–19.7） | 1.86（1.24–3.03） |
  | 來回一趟的 p99 | 10.5 µs | 21.5 µs | |
  | 1 MiB 的訊息 | 33,100 MiB/s（24,700–43,000） | 13,200 MiB/s（11,200–14,200） | 吞吐量是直連的 1/2.44（1/2.06–1/3.06） |

  每次 run 之間的絕對值差到兩倍（固定核心也是），同一次 run 裡的比例穩定。補的是 RFC 0245 第 3 條當時沒有的數字，不改那一條的決定。

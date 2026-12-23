# RFC 0262 的進度：GPU process 不拿 renderer 的 process handle

<!-- 設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-23

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 `ipc`：兩端都不能附的通道、Browser 建的共用記憶體 | 🚧 程式、測試和文件都好了，在 Windows 上過；macOS 和 Linux 只檢查過編得過，還沒跑過 | |
| 2 換過去 | 等 RFC 0260 的第 1 段 merge | |

第 1 段先留在 branch 上，和第 2 段一樣等 RFC 0260 的第 1 段進了 `main` 再 rebase、merge（`README.md` 的「分階段」）。

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 直接通道 | 一個 child 寫、另一個讀，host 除了給共用記憶體什麼都沒經手；兩個真的 process 之間也是 | `cargo test -p ipc --test it direct_` |
| | 讀的一端拿到的 handle map 不成可寫 | `cargo test -p ipc --test it a_child_cant_map_to_write_what_it_is_only_to_read` |
| 互不信任 | 任一端附 handle、說只有 host 才說的話、提到沒給過的一塊，都只關那一條通道 | `cargo test -p ipc --test it direct_channel::` 的 `neither_peer_*`、`what_a_peer_says_*`；跨 process 的 `a_handle_from_either_child_closes_the_channel_between_them_alone` |
| | Windows：內容長得像表頭也只是內容，不會變成 handle | `cargo test -p ipc --lib on_a_direct_channel_what_looks_like_a_header_is_bytes` |
| | 任一端亂送時不 panic、不讀到外面，host 和另一個 child 的通道照常 | `python3 scripts/test.py ipc fuzz` 的 `direct`；`cargo test -p ipc --test it direct_fuzz::` |
| host 的帳 | 超過上限的不給；沒給過的、說兩次的是壞訊息；還沒 map 的最多 32 塊，影片的大塊另外算 | `cargo test -p ipc --lib core::direct::`、`cargo test -p ipc --test it direct_channel::` |
| 順序 | 提到的一塊讀的一端一定已經有了；寫的一端 map 好之後才變成唯讀；等的一方不會一直等不到 | `python3 scripts/test.py ipc tla` 的 `Direct`；`a_region_is_the_writers_to_use_only_once_the_reader_has_it`、`a_region_not_made_for_too_many_yet_to_be_mapped_is_asked_for_again` |
| 結束 | 任何一條通道、任何一端結束時，另外的聽得到，帳和信箱都清掉，等的一方醒來 | `cargo test -p ipc --test it direct_channel::`、`a_child_killed_is_heard_by_the_other_whose_host_channel_goes_on` |

## 做過的檢查

### 第 1 段

2026-12-23，Windows 11。

**測試**

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test -p ipc` | 單元測試 147 個、整合測試 227 個通過（1 個照設計跳過）。新的：`core::direct`、`endpoint::direct` 和 Windows 通道的單元測試，`direct_channel` 22 個、`direct_between_children` 4 個、`direct_fuzz` 2 個 |
| `cargo test --workspace` | 9,124 個通過、1 個失敗、4 個照設計跳過。失敗的是 `style_resolver` 的 `merge_hot_from_promotes_reused_entries_and_skips_one_shots`，和這次的改動無關（下面的「不穩定的測試」） |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項 | 都過 |
| `python3 scripts/test.py ipc tla` | 六個模型都過；`Direct.tla` 最大的 264,004 個狀態，拿掉的 8 個部分各在兩種大小都找得到預期的反例 |
| fuzz（五個 target） | 沒有失敗。`direct` 約 46 萬次（8 個 process、各 5 分鐘），`endpoint` 157,215 次、`frame` 1,652,129 次、`pipe` 107,011 次、`region` 98,053 次（各 150 秒） |
| Miri（`scripts/test.py ipc miri` 的那些，拆成幾組同時跑） | 核心、`data_pipe`、`endpoint::direct` 的單元測試 86 個，端點的整合測試 80 個，`direct_channel` 22 個，都通過。整組 `direct_channel` 要半小時以上，所以指令只列資料量小的（`a_`、`an_`、`neither_` 開頭的） |
| `python3 scripts/test.py ipc models` | loom 3 個、shuttle 2 個通過 |
| 新的測試重複跑 | `direct_channel` 的 18 個 200 次、之後加的 `a_region_long_enough_and_not_read_yet_is_waited_for_and_not_asked_for_again` 和 `direct_fuzz` 100 次，沒有失敗 |

**Linux 和 macOS 只編過、沒跑過**：在這台機器上用 Miri 的 `--target x86_64-unknown-linux-gnu` 和 `aarch64-apple-darwin` 檢查型別（`cargo miri test --target <平台> -p ipc --lib --test it --no-run`），程式和測試都過。真的跑：Linux 靠 CI，macOS 要在那台機器上跑 `cargo test -p ipc`。

沒有跑：Verus（這台沒有裝；它證明的 `core/fit.rs`、`credit.rs`、`ring.rs`、`getter.rs` 都沒有改）；`boundary`、`browser fuzz`、`bench.py`（還沒有人用新的這一套，第 2 段跑）。

**Mutation test**（`mutations-1.toml`，56 條）：抓到 55 條。沒抓到的 1 條是等價的：讀的一端結束時也告訴 host，只多一則 host 不理的訊息（`docs/test-gaps.md` 的「等價、不用處理的 mutation」）。

- 弄壞的地方：一端只交給對的人、讀的先、編號不重複、結束只說一次；信箱（host 不在了、叫醒、關掉之後不收）；host 的帳（讀的一端不在了、編號一樣大的通道、map 好之前給讀的一端、上限、大塊分開算）；直接通道上只准 `Released`；等的人要幾次；Windows 的端寫不寫、解不解表頭，收下的是不是一個 pipe。
- 第一次跑有 3 條沒抓到、1 條卡到時限：等的人在已經有夠長的一塊時又要一次，補了測試（弄壞時 40 次都失敗）；一條寫錯了，改了等於沒改，重寫；卡住的那條是測試自己沒有時限，加了。

**找到、改掉的**：都在寫的時候。`direct` 的 fuzzer 第一次跑時的 panic 是檢查寫得太嚴（child 本來就可以送 getter 給 host），不是 `ipc` 的錯。

**不穩定的測試**（不是這次改的，沒有動它）：`style_resolver` 的 `cascade::tests::merge_hot_from_promotes_reused_entries_and_skips_one_shots`，單獨跑 100 次失敗 5 次。快取的 hash 用 rule 的位址算（`cascade.rs` 的 `Arc::as_ptr`），20 筆放進 64 組，位址剛好讓第 0 或第 1 筆那一組滿了時，它被擠掉，之後就不算「又用到一次」。

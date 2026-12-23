# RFC 0263 的進度：HTTP cache 存檔案的一部分

<!-- 設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-23

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a 長的檔案不再讓別人等 | ✅ | 2026-12-23 |
| 1b 從 cache 一段一段讀 | ✅ | 2026-12-23 |
| 1c 從完整的 entry 回答 `Range` | ✅ | 2026-12-23 |
| 2 存一部分 | | |
| 3 `<audio>` 改帶 `Range: bytes=0-` | | |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 同時的請求 | 長的檔案（超過 2 MiB，先說了多長或收了才知道）停在一半時，別的請求照樣拿得到，也存得下來；小的只向 server 要一次 | `cargo test -p net --test it http_cache`（`a_large_file_being_loaded_keeps_no_other_load_waiting`、`loads_at_once_for_one_key_reach_the_server_once`） |
| | 帶 `Range` 的請求收到整份時，再小也不讓別人等 | 同上（`a_small_answer_to_a_range_keeps_no_other_load_waiting`） |
| | 等超過期限（平常 20 秒）就不經過 cache | 同上（`a_load_kept_waiting_too_long_goes_past_the_cache`） |
| | 兩個同時寫同一個檔案不會混在一起，後來的那份留下；清掉之後，寫到一半的不會又出現 | `cargo test -p net --lib http_cache`（`two_writes_of_a_key_dont_mix`、`of_two_written_at_once_the_later_loads_is_kept`、`a_dropped_entry_takes_what_is_being_written_of_it`） |
| 一段一段讀 | 整份和任意一段都讀得對；手上最多兩段；小的檔案 store 只走一趟 | 同上（`a_body_or_a_part_of_it_is_read_a_piece_at_a_time`、`a_body_whose_rows_went_fails`、`a_small_body_is_read_in_one_trip`） |
| | 讀到一半被換掉、刪掉、清掉都讀得完，讀完才從磁碟刪；沒讀完就放棄的也刪；當掉留下的下次啟動刪 | 同上（`one_replaced_or_cleared_as_it_is_read_is_read_to_its_end`、`one_given_up_on_lets_its_entry_go`、`a_doomed_entry_is_read_and_goes_when_told_or_at_the_next_start`） |
| | 留著的合計最多 cache 的 1/4，最舊的先刪，讀它的以錯誤結束；淘汰時沒人讀的先走 | 同上（`those_doomed_take_a_quarter_at_most_the_oldest_going`、`those_being_read_are_evicted_last`） |
| | 開啟時第一個請求被取消，存著的照樣讀得到，新的 entry 不會用到它們的號碼 | 同上（`a_load_cancelled_as_it_waits_leaves_the_index_to_the_next`） |
| | `304` 只更新它問的那個 entry | 同上（`a_304_for_another_entry_changes_nothing`） |
| | 寫入、讀到一半、換掉、刪掉、清掉、重新啟動照隨機的順序穿插，每次讀到的都是同一版 | 同上（`in_any_order_what_is_read_is_one_version`、`a_new_start_finds_what_was_stored_and_no_more`） |
| 回答 `Range` | 從存著的完整 `200` 切一段，回 `206`；不新鮮的先驗證；做不到的範圍回整份 | `cargo test -p net --test it http_cache`（`a_part_is_answered_from_a_whole_stored_response`、`a_part_of_a_stale_one_is_answered_once_validated`） |
| | 收到的一段是別的版本時丟掉存著的，同一版的留著 | 同上（`a_part_of_another_version_drops_what_is_stored`） |
| | 網頁平台的行為 | `python3 scripts/test.py wpt fetch/http-cache/ fetch/range/` |

## 做過的檢查

### 第 1 段

2026-12-23，Windows 11（開發機）。

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test -p net --lib http_cache`、`--test it http_cache` | 103 個、54 個通過 |
| `cargo test --workspace` | 9,590 個通過、1 個失敗、4 個照設計跳過；失敗的是 `media` 的不穩定的測試，見下面 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項 | 都過 |
| `python3 scripts/test.py wpt fetch/http-cache/ fetch/range/` | 54 個測試、485 個 subtest。`partial.any.js` 的「complete response and serves smaller ranges」四個從失敗變通過（三種執行環境都是；Chrome 過三個）；新加的 `cache-revalidate-construct-range-response.html` 通過；其他都和預期一樣 |
| `python3 scripts/test.py boundary`，再 `--explore 20` | 84 個情境、20 個新的 seed，都和預期一樣 |
| 改到的測試重複跑 | 單元測試 298 次沒有失敗；整合測試 168 次，166 次都過，另外 2 次是跑太快把 Windows 的暫時連接埠用完（錯誤 10048），其中一次測試的 server 收尾時叫不醒自己、卡住；`a_cache_on_disk_keeps_to_its_size` 在連接埠空著時單獨再跑 500 次，沒有失敗 |

**mutation test**（`mutants-1.toml`，82 條）：都抓得到，其中一條（等別人的期限拿掉）是測試卡住才發現。第一次跑有 11 條沒抓到：

- 9 條補了測試或改了測試：放行之後又放一次、存著的讀失敗看起來像讀完、讀不到的那個 entry 刪成後來的、資料庫重來時留著舊的、刪掉的還繼續寫、帶驗證的 `Range`、存著的自己有 `Content-Range`、回答 `Range` 的整份佔著 key、存著的是同樣長的錯誤頁。
- 1 條沒有測試，從清單拿掉：寫一段 body 失敗、接著刪它的列也失敗時，那個 entry 不能算完整。要 SQLite 連續出錯兩次才走得到，記在 `docs/test-gaps.md`。
- 1 條等價，從清單拿掉：沒有人在等的讀取照樣去讀，只是多讀一次磁碟，看不出差別。

**跑完之後重看程式找到的一個錯**：請求在等磁碟的索引讀進來時被取消，索引就跟著丟掉。原本只是這次開啟期間 cache 看起來是空的；1b 之後號碼會從頭數，新的 entry 撞到磁碟上別的網址的號碼，可能給出別的網址的內容。改成留給下一個請求，測試和 mutation 都補了。cookie 和 HSTS 的讀取是一樣的寫法（在這份之前就有），沒有動。

**`<audio>` 的兩個測試在 Windows 上失敗**（`what_is_far_on_in_a_file_is_asked_for`、`a_long_file_is_asked_for_again_as_it_is_played`），不是這份造成的：0260 的第 3 段那時只在 Linux 上測過。它們看 server 寫 body 時連線斷了沒有，但 Windows 的一次 `send` 會把整個檔案收下（21 MiB 9 ms 就回來），server 看不到 client 後來放棄。`test_server` 改成一次寫 64 KiB，和 Linux 上一樣會停下來等。

**`media` 的 `as_much_is_read_ahead_as_there_is_use_for` 不穩定**，也不是這份造成的（`media` 不用 `net`）。整個 workspace 一起跑兩次，失敗一次；單獨跑 `player::` 41 輪沒有失敗。測試一口氣播 13 個十分之一秒，再看讀到哪裡，要求 33 到 38；播放的 thread 剛好在中間醒來時，從那裡往前補，只到 32。在每次播放之間等 100 ms 就一定失敗，數字一樣。程式沒有錯，是測試的範圍太窄；`media` 還在 0260 裡做，沒有動它。

跑 mutation 的時候有一條讓 body 永遠讀不完，測試把開發機的記憶體用光。讀 body 的測試工具現在超過說好的長度就失敗。

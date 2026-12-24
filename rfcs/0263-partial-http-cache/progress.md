# RFC 0263 的進度：HTTP cache 存檔案的一部分

<!-- 設計理由寫在 README.md，支撐決定的量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-23
完成日期：2026-12-24（Windows 11、macOS arm64、Linux x86-64 的 CI）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 讀：長的檔案不再讓別人等、從 cache 一段一段讀、從完整的 entry 回答 `Range` | ✅ | 2026-12-23 |
| 2 存：記得有哪幾段、存 `206` 和下載中斷的 `200`、接下去、超過上限時丟最遠的 | ✅ | 2026-12-24 |
| 3 `<audio>` 改帶 `Range: bytes=0-`，整個檔案的 `206` 當成 `200` 存 | ✅ | 2026-12-24 |

## 驗收

指令的簡寫：**單元**是 `cargo test -p net --lib http_cache`，**整合**是 `cargo test -p net --test it http_cache`，**`<audio>`** 是 `browser` 的整合測試 `audio_element`（`cargo test --workspace` 會跑到）。

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 同時的請求 | 長的檔案（超過 2 MiB，先說了多長或收了才知道）停在一半時，別的請求照樣拿得到，也存得下來；小的只向 server 要一次 | 整合：`a_large_file_being_loaded_keeps_no_other_load_waiting`、`loads_at_once_for_one_key_reach_the_server_once` |
| | 只要一部分的請求，再小也不讓別人等，存了一部分的也是 | 整合：`a_small_answer_to_who_wants_a_part_keeps_no_other_load_waiting`、`who_reads_a_part_of_a_short_one_keeps_nobody_waiting` |
| | 兩個、三個同時播同一個長檔案，誰也不等誰，各自寫的進同一個 entry；接下去的也一樣，小的才等 | 整合：`two_that_play_a_file_at_once_dont_wait_and_keep_all_of_it`、`the_rest_of_a_long_one_isnt_waited_for`、`the_rest_of_a_short_one_is_waited_for` |
| | 接不下去的檔案同時收兩份時，後來的那份留下；清掉之後，寫到一半的不會又出現 | 單元：`of_two_written_at_once_the_later_loads_is_kept`、`a_dropped_entry_takes_what_is_being_written_of_it` |
| | 等超過期限（平常 20 秒）就不經過 cache | 整合：`a_load_kept_waiting_too_long_goes_past_the_cache` |
| 一段一段讀 | 整份和任意一段都讀得對；手上最多兩段（100 MiB 的 entry 也是，一段最多 1 MiB）；小的檔案 store 只走一趟 | 單元：`a_body_or_a_part_of_it_is_read_a_piece_at_a_time`、`a_long_body_on_disk_is_held_a_piece_or_two_at_a_time`、`a_body_whose_rows_went_fails`、`a_small_body_is_read_in_one_trip` |
| | 讀到一半被換掉、刪掉、清掉都讀得完，讀完才從磁碟刪；沒讀完就放棄的也刪；當掉留下的下次啟動刪 | 單元：`one_replaced_or_cleared_as_it_is_read_is_read_to_its_end`、`one_given_up_on_lets_its_entry_go`、`a_doomed_entry_is_read_and_goes_when_told_or_at_the_next_start` |
| | 留著的合計最多 cache 的 1/4，最舊的先刪，讀它的以錯誤結束；淘汰時沒人讀的先走 | 單元：`those_doomed_take_a_quarter_at_most_the_oldest_going`、`those_being_read_are_evicted_last` |
| | 開啟時第一個請求被取消，存著的照樣讀得到，新的 entry 不會用到它們的號碼 | 單元：`a_load_cancelled_as_it_waits_leaves_the_index_to_the_next` |
| | `304` 只更新它問的那個 entry | 單元：`a_304_for_another_entry_changes_nothing` |
| | 寫入、讀到一半、換掉、刪掉、清掉、重新啟動照隨機的順序穿插，每次讀到的都是同一版 | 單元：`in_any_order_what_is_read_is_one_version`、`a_new_start_finds_what_was_stored_and_no_more` |
| 回答 `Range` | 從存著的完整 `200` 切一段，回 `206`；不新鮮的先驗證；做不到的範圍回整份 | 整合：`a_part_is_answered_from_a_whole_stored_response`、`a_part_of_a_stale_one_is_answered_once_validated` |
| | 收到的一段是別的版本時丟掉存著的，同一版的留著 | 整合：`a_part_of_another_version_drops_what_is_stored` |
| | 網頁平台的行為 | `python3 scripts/test.py wpt fetch/http-cache/ fetch/range/` |
| 存一部分 | 播到一半的檔案，下次只問一次、只下載缺的，重新啟動後也一樣；之後整份都在 | 整合：`a_file_played_halfway_goes_on_where_it_stopped`、`a_file_goes_on_after_a_restart` |
| | 要過的範圍不再下載，缺的才要，每個請求要的範圍和驗證都對 | 整合：`what_was_asked_for_before_isnt_again` |
| | 下載中斷的小檔案留下收到的，不到 512 KiB 的不留 | 整合：`a_small_one_cut_short_goes_on_too_unless_too_little_of_it_came` |
| | 之後接不下去的（弱的驗證、沒有驗證、`Accept-Ranges: none`、`Vary: Range`）不存；`206` 給的不是要的那一段時不存 | 整合：`a_part_is_kept_only_if_the_rest_can_be_had`、`a_part_that_isnt_what_was_asked_for_isnt_kept` |
| | 長的檔案留最近讀的；整份下載的長檔案不存 | 整合：`a_long_file_keeps_what_was_read_last` |
| | 別的版本的資料庫清掉重來，同版的留著 | `cargo test -p sql`：`a_schema_of_another_version_is_started_over` |
| 用 `Range` 要整份 | 短的檔案，幾個同時用 `bytes=0-` 要、之後再要，server 只收到一次：`ETag` 強的、弱的、沒有的，不支援 `Range` 的、沒說多長的都是 | 整合：`a_short_file_is_loaded_once_by_who_asks_for_all_of_it_by_a_range`、`all_of_a_short_one_that_comes_again_is_waited_for` |
| | 只有真的是整個檔案、body 也說了多長的 `206` 才當成整份 | 整合：`a_206_is_all_of_the_file_only_if_it_says_so_and_is` |
| | 長的、接不下去的檔案，全部收到就存，途中不讓別人等 | 整合：`a_long_file_whose_rest_cant_be_had_is_kept_if_all_of_it_came` |
| 絕不混兩版 | server 在兩次之間換了檔案：重新下載，舊的一點都不留 | 整合：`a_file_that_changed_is_loaded_anew`、`an_odd_answer_for_the_first_part_sends_the_request_again`、`one_etag_of_two_files_isnt_believed_past_their_lengths` |
| | 讀到一半才換：以錯誤結束，給過的都是舊的那一版 | 整合：`a_file_that_changes_as_it_is_read_fails_and_isnt_mixed` |
| | 整份和某一段、最多三個同時、讀到一半放棄、server 換檔案（有的不理 `If-Range`）、清空、淘汰、重新啟動，照隨機的順序穿插 90 輪：每次拿到的都是某一版，一個位元組都不差；檔案沒換時都不會失敗 | 整合：`in_any_order_no_two_versions_come_as_one`、`nor_in_another`、`nor_in_yet_another` |
| 意外 | server 不再支援 `Range`、給的比說的或要的多、比說的少、中途 `503`、讀到一半存著的被清掉、下載途中 entry 被淘汰 | 整合：`a_server_that_stops_having_ranges_sends_it_from_the_start`、`a_part_longer_or_shorter_than_it_says`、`more_than_was_asked_for_is_none_of_the_answer`、`an_error_for_the_missing_part_ends_the_body_and_keeps_the_rest`、`what_went_from_disk_as_it_was_read_is_had_again`、`what_comes_for_one_evicted_meanwhile_starts_a_new_one` |
| `<audio>` | 第一個請求帶 `Range: bytes=0-`，之後的從缺的地方要 | `<audio>`：`the_request_for_an_elements_file`、`what_is_far_on_in_a_file_is_asked_for`；`cargo test -p renderer --lib media_player` |
| | 載入到一半換頁，下一頁從 cache 接下去 | `<audio>`：`a_file_loaded_halfway_goes_on_in_the_next_page` |
| | 同一頁五個元素載入同一個短音效，之後再一個，server 只收到一次 | `<audio>`：`a_short_sound_is_loaded_once` |

## 做過的檢查

2026-12-23 和 24。Windows 11 是開發機；macOS 是 MacBook Air（M4，macOS 26.7.3）；Linux 是 CI（`ubuntu-24.04`）。沒寫平台的是 Windows。

**測試**（最後的程式，`5f47db11`）

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | Windows 9,837 個通過、0 個失敗、4 個照設計跳過；macOS 9,852 個、0 個、3 個；Linux 9,854 個、0 個、3 個 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項 | 三個平台上都過 |
| `python3 scripts/test.py wpt` 的 `fetch/http-cache/`、`fetch/range/`、`fetch/orb/`、`media-elements/`、`the-audio-element/`、`mimesniff/media/`、`content-security-policy/media-src/` | Windows 和 macOS：137 個測試、1,045 個 subtest 都和預期一樣 |
| `python3 scripts/test.py scenarios audio` | Windows 和 macOS 都過 |
| `python3 scripts/test.py boundary`，再 `--explore 20` | 每一段做完各跑一次：84 個情境、20 個新的 seed，都和預期一樣。只在 Windows 上 |
| 重複跑 | 都沒有失敗，除了下面寫的連接埠。Windows：單元 298 次（第 1 段的程式）、整合 25 次（第 2 段的），`<audio>` 的 16 個 100 次、第 3 段新的和改到的 7 個 60 次；macOS：單元 60 次、整合 18 次、`<audio>` 的 16 個 60 次 |

**`net` 的 `--test it http_cache` 重複跑時要注意**

- 不能同時跑兩份：存在磁碟的測試用固定的資料夾，會互相刪掉。
- Windows 上連著跑 8 到 10 次，暫時的連接埠就用完了（錯誤 10048），有幾個測試失敗或卡住：跑一次大約用掉 2,000 個，兩分鐘後才空出來。上面的次數是等空出來再跑的。

**mutation test**：三段的清單合計 267 條，都抓得到，各在那一段的程式上跑。第 3 段改到 `transaction.rs`，所以第 2 段弄壞它和 `recorder.rs` 的 57 條在最後的程式上又跑一次。只在 Windows 上。有兩條是測試卡住才發現的：等別人的期限拿掉、讀過的不往前算。

第一次跑沒抓到、補了測試或改了測試的 26 條：

- 第 1 段 9 條：放行之後又放一次、存著的讀失敗看起來像讀完、讀不到的那個 entry 刪成後來的、資料庫重來時留著舊的、刪掉的還繼續寫、帶驗證的 `Range`、存著的自己有 `Content-Range`、回答 `Range` 的整份佔著 key、存著的是同樣長的錯誤頁。
- 第 2 段 14 條：head 不算進 entry 的上限（兩種 cache）、變大時不淘汰別人、開著的不算在用、只在寫的算成在讀、還沒收到一段就取代舊的、丟掉舊的那一版時連新的一起丟、給得比要的多、完整的又整份收到時留著舊的、server 說不再支援 `Range` 還接著存、途中被淘汰的整份回應、`206` 從別的地方開始、長的檔案接下去時讓別人等、比上限大的檔案用 `Range` 接下去的部分。
- 第 3 段 3 條：檔案已經存了一部分時，該不該讓別人等。

從清單拿掉的：

- 沒有測試的 1 條：寫一段 body 失敗、接著刪它的列也失敗時，那個 entry 不能算完整。要 SQLite 連續出錯兩次才走得到，記在 `docs/test-gaps.md`。
- 等價的 1 條：沒有人在等的讀取照樣去讀，只是多讀一次磁碟，看不出差別。
- 多餘的條件：別的條件已經保證了，所以連條件一起拿掉（第 2 段 2 個、第 3 段 3 個）。

**找到、改掉的**

- **請求在等磁碟的索引讀進來時被取消，索引就跟著丟掉**。本來只是這次開啟期間 cache 看起來是空的；一段一段讀之後，新的 entry 會撞到磁碟上別的網址的號碼，可能給出別的網址的內容。改成留給下一個請求。cookie 和 HSTS 的讀取是一樣的寫法（在這份之前就有），沒有動。
- **下載途中 entry 剛好被淘汰時，收到的那一段跟著丟掉**。改成當成新的 entry 存。
- 跑 mutation 時有一條讓 body 永遠讀不完，把開發機的記憶體用光。讀 body 的測試工具現在超過說好的長度就失敗。

**不穩定的測試**（不是這次造成的，沒有動它）：`media` 的 `as_much_is_read_ahead_as_there_is_use_for`，整個 workspace 一起跑兩次，失敗一次；單獨跑 `player::` 41 輪沒有失敗。測試一口氣播 13 個十分之一秒，再看讀到哪裡，要求 33 到 38；播放的 thread 剛好在中間醒來時，從那裡往前補，只到 32。在每次播放之間等 100 ms 就一定失敗，數字一樣。程式沒有錯，是測試的範圍太窄。

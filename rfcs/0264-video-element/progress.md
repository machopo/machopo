# RFC 0264 的進度：`<video>`

<!-- 設計理由寫在 README.md，支撐決定的量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-24

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a `media`：拆 MP4 的影像；兩條軌的封包照檔案裡的順序拿 | ✅ | 2026-12-24 |
| 1b `media`：下載先準備 10 秒；快取同時留著兩個位置附近的資料 | ✅ | 2026-12-24 |
| 1c `media`：影像的解碼器用問的，給硬體解碼留的六件；FFmpeg 的 thread 數和色彩；行為像硬體的假解碼器。做完先 push，RFC 0265 那邊對一次 | ✅ | 2026-12-24 |
| 1d `media`：player 播影像：影像的 thread、對時、拖曳、`loop`、改速度、解不過來的時候 | | |
| 1e `renderer`：把畫面交給 Viz；元素要知道的事件 | | |
| 1f `HTMLVideoElement`：大小、`object-fit`、`Layer::Video`、`resize`、旋轉 | | |
| 1g 請求的 destination `video`、換下一個 `<source>`、`canPlayType`、靜音的自動播放 | | |
| 1h WPT、情境、`about:demo`、整段的檢查 | | |
| 2 WebM，和省著用 | | |
| 3 控制列、`poster`、全螢幕 | | |
| 4 script 拿得到畫面 | | |

## 驗收

指令的簡寫：**拆**是 `cargo test -p media --test it mp4_pictures`，**下載**是 `cargo test -p media --test it download`，**解**是 `cargo test -p media --test it video_decoder`，**單元**是 `cargo test -p media --lib`。

| 步驟 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 1a | 兩條軌照檔案裡的順序出來，檔案從頭讀到尾一次；差超過 1 秒時先出時間早的，來源不能跳時還是照順序 | 拆：`both_come_as_the_file_has_them`、`tracks_that_are_far_apart_take_turns` |
| | 分段的出來一樣：一段一張、幾張、好幾個 key frame，前面有一段不分段的，有沒有寫時間，索引在前、在後、沒有 | 拆：`in_fragments_it_is_the_same` |
| | 跳到任何位置，從前面最近的 key frame 開始；超過結尾是最後一張 | 拆：`any_moment_is_found`、`any_moment_is_found_in_fragments`、`a_picture_is_there_from_the_moment_it_starts` |
| | 跳的時候讀多少：有索引的不讀其他的部分；沒有的兩條軌合起來走一次；一張一段、key frame 在一千張之前也不超過檔案的 4 倍 | 拆：`an_index_leads_to_a_picture`、`what_is_looked_at_for_the_one_is_known_of_the_other`、`a_key_far_back_is_found_in_a_few_steps` |
| | edit list 說的才顯示，其他的照樣交給解碼器：從一張的中間開始、好幾段、往回接、開頭空一段 | 拆：`only_what_its_edits_say_is_shown` |
| | 最後一張沒有長度也顯示 | 拆：`a_last_picture_of_no_length_is_shown` |
| | 多長：檔案說的、索引在前、在後的都準；沒有的才猜；別的檔案的、壞掉的索引不信 | 拆：`how_long_the_pictures_are` |
| | 大小、像素的形狀、旋轉、色彩 | 拆：`it_says_how_its_pictures_are_shown`；單元：`colors_are_as_h273_numbers_them` |
| | 影像不會解的檔案整個不支援，只要聲音時照樣播；聲音不會解的只有畫面 | 拆：`what_of_a_file_can_be_played`；單元：`h264`；WebM 的在 `webm.rs` 的 `of_several_tracks_the_first_that_can_be_played_is` |
| | 聲音是什麼要到第一包才知道時，之前的畫面不會少 | 拆：`pictures_may_come_long_before_the_first_sound` |
| | `ffmpeg` 做的檔案；讀不到、被打斷、壞掉的檔案 | 拆：`files_of_ffmpeg`、`a_source_that_fails_is_not_taken_for_the_file`、`what_was_interrupted_is_found_all_the_same`、`one_that_is_damaged_does_no_harm` |
| 1b | 先下載 10 秒份，最少 2 MiB、最多 50 MiB；player 在播或 `preload` 是 `auto` 時才說一秒要讀多少 | 下載：`what_is_played_in_ten_seconds_is_downloaded`；`cargo test -p media --test it its_file_is_told` |
| | 長的檔案從頭讀到尾，每個部分只下載一次 | 下載：`a_long_file_comes_once` |
| | 輪流讀兩個位置：附近的都留著，請求不跟著每一包換，每個部分也只下載一次 | 下載：`a_file_that_is_read_in_two_places`、`two_places_that_are_read_in_turns_come_once`、`what_is_kept_is_around_where_it_is_read`、`where_it_is_read_again_is_kept` |
| | 檔案的結尾已經有了就不再下載，連線讓得出來 | 下載：`at_the_end_nothing_is_downloaded`、`it_ends_where_its_head_says` |
| | 這台電腦裡的檔案：25 MiB 以下一個請求拿完，更長的只要後面那一段；`file:` 看得懂 `Range` | 下載：`a_short_file_takes_one_request`、`what_is_far_on_in_a_long_file_is_asked_for`；`cargo test -p net --test it parts_of_a_file` |
| 1c | 畫面照顯示的順序出來，內容和時間對；沒有時間的不出來，但是別張照樣用得到它 | 解：`pictures_come_as_they_are_shown`、`those_that_are_not_shown_do_not_come` |
| | 清空之後從 key frame 接，之前的不會跑出來 | 解：`it_starts_anew_at_a_key` |
| | 沒收下的可以再交一次；畫面可以留著，解碼器先關掉也一樣 | 解：`a_packet_that_is_not_taken_can_be_sent_again`、`a_picture_may_be_kept` |
| | 大小、像素的形狀、色彩照串流和檔案說的；中途換大小；畫得出來的大小都解，更大的是不支援 | 解：`a_picture_is_what_its_stream_says`、`a_picture_may_be_of_another_size_than_the_last`、`what_can_be_drawn_can_be_decoded`；單元：`video_frame` |
| | FFmpeg 開幾條 thread 照畫面的大小 | 解：`larger_pictures_have_more_threads`；單元：`larger_pictures_are_decoded_by_more_threads` |
| | 壞的檔案、不支援的檔案分得開 | 解：`a_file_may_be_one_that_no_decoder_makes_anything_of` |
| | 給硬體解碼留的六件：由外面建、晚一點才回、收不下、隨時不行了、只在 GPU 上、最多給人拿著幾張 | 解：`hardware_answers_later`、`hardware_has_only_so_many_pictures`、`hardware_can_be_lost_at_any_time`；前三列的五個測試也在假的硬體解碼器上跑 |

## 做過的檢查

2026-12-24，Linux（Fedora 45，x86-64）。

**1a**

- `cargo test -p media`：49 個單元測試、289 個整合測試都過。
- **和 `ffprobe`（9.0.3）逐包比**：WPT 裡全部 65 個 `.mp4`、`.mov`，和三段影片用 `ffmpeg` 重新包成的 91 個（索引在前、在後、分段的各種寫法、有沒有 `sidx`、`mfra`、`tfdt`、聲音早或晚、剪過的、轉過的、QuickTime 的）。每一包的內容、時間、長度、是不是 key frame 都一樣，差的都查過，照標準是我們的對：
  - 一段從一張的中間開始時，我們從那一段的開頭就顯示那一張，FFmpeg 不顯示；最後一張沒有長度的也一樣（WPT 的 `400x300-red-resize-200x150-green.mp4`）。
  - 分段的檔案裡時間差（`trun` 的 offset）是負的時，FFmpeg 把全部的時間往後推兩張，我們從 0 開始。
  - 聲音說的時間和上一包的結尾差不到 50 ms 時當成接著它（`<audio>` 本來就這樣）。
- **不支援的 20 個都是預期的**：HEVC、AV1、VP9、4:4:4、MPEG-4 Part 2、IAMF、加密的、壞的、沒有 `moov` 的。
- **跳**：上面的每個檔案跳到 40 個位置，和每張畫面的開始、前一刻、後一刻（一個檔案 40 到 157 個位置）：接著來的都是從該有的 key frame 起、一直到那一張，和從頭讀的一樣。四個 WPT 檔案（`test-av-*-10kfr.mp4`）各有 3 個位置和工具說的不一樣，是工具錯了：它把畫面開始的時間捨到整數微秒，換成 44,100 Hz 的 sample 就早了一個。
- **沒有索引的分段檔猜多長**：30.1 秒的影片猜成 62.8 秒（開頭複雜得多），6 秒的 6.4，3 秒的 `.ismv` 5.3；只看第一段時是 332 秒。只有聲音的差 2% 到 18%。有 `mfra` 或 `sidx` 的都準。
- mutation test：弄壞 159 個地方，抓到 158 個，剩下一個是等價的（`docs/test-gaps.md` 的「等價、不用處理的 mutation」）。過程中補了 13 個測試的檔案，也因此簡化了三處程式。

**1b**

- `cargo test -p media -p net`：`media` 49 個單元測試、297 個整合測試，`net` 314 和 326 個，都過。`renderer` 的 `media_player` 26 個、`browser` 的 `audio_element` 16 個也過。`download` 的測試六個一起跑、共重複 120 次，player 的新測試重複 200 次，都沒有失敗。
- **模擬的網路**：真的 player 播一個假的伺服器給的檔案，伺服器有自己的速度和來回時間。檔案是 1080p、30 fps、65.6 MB、199 秒（平均 2.6 Mbps，開頭 20 秒約 3.5 Mbps），全部的影像放在全部的聲音前面，每一包都要換位置。播 20 秒：

  | 網路（速度、來回） | 原本的請求 | 原本停下來 | 現在的請求 | 現在停下來 |
  | --- | --- | --- | --- | --- |
  | 3 Mbps、50 ms | 761 | 57 次，40.7 秒 | 5 | 10 次，3.3 秒 |
  | 3 Mbps、200 ms | 762 | 78 次，144.4 秒 | 5 | 10 次，3.6 秒 |
  | 4 Mbps、100 ms | 684 | 67 次，64.5 秒 | 5 | 沒有 |
  | 8 Mbps、50 ms | 679 | 47 次，23.4 秒 | 5 | 沒有 |
  | 8 Mbps、200 ms | 649 | 76 次，108.1 秒 | 5 | 沒有 |
  | 30 Mbps、50 ms | 414 | 12 次，2.8 秒 | 5 | 沒有 |
  | 30 Mbps、200 ms | 350 | 54 次，45.4 秒 | 5 | 沒有 |
  | 100 Mbps、50 ms | 484 | 沒有 | 5 | 沒有 |

  同樣的內容照一般的方式排（影像和聲音交錯）時都是 1 個請求，只有 3 Mbps 的停下來（10 次，2.4 秒）：網路比影片慢。播 60 秒時，現在的是 5 到 9 個請求。
- **來回的兩個位置至少拿 256 KiB 才換**：什麼都沒有就換的話，慢的網路上一秒還是有 32 到 36 個請求。也試過 64 和 128 KiB（播 60 秒，3 Mbps、200 ms：22 個請求停 8.4 秒，11 個停 6.6 秒；256 KiB 是 9 個停 7.4 秒），差不多，用和「差多少以內就等」一樣的數字。
- 模擬也找到一個錯：先下載的量不是 64 KiB 的整數倍時，剛下載的一塊馬上被丟掉、再要一次（一般的檔案一分鐘 10 到 12 個請求）。改成整塊整塊算。
- **這台電腦裡的大檔案**：1.5 GB 的一段一段要，從頭讀到尾 0.25 到 0.31 秒（release，都在一個 process 裡）。
- mutation test：弄壞 67 個地方（`media` 57 個、`net` 10 個），都抓到，其中 20 個是測試一直等不到（算抓到）。過程中補了 4 個測試，也因此簡化了一處，順便修好一個錯：檔案的結尾已經有了時，之前開的連線還留著。

**1c**

- `cargo test -p media -p media_ffmpeg`：`media` 53 個單元測試、310 個整合測試，`media_ffmpeg` 14 和 44 個，都過。
- **解碼器的測試六個一起跑、共重複 360 次**，沒有失敗。第一次這樣跑時，硬體不行了換軟體接著解的那個測試 360 次失敗 15 次，少了上一組的最後一張：假的硬體已經收下後面的 key frame，前面的畫面還沒交出來，軟體的從那個 key frame 接就跳過了它。測試改成固定停在這種地方，也寫進 README 的「解碼」：RFC 0265 換軟體時會碰到同一件事。
- **色彩和大小的規則對過 Chromium 的原始碼**，和原本寫的差兩點，照它改了：寫著 GBR 的 4:2:0 一律是 limited range；只說了用全部範圍的是 BT.601。
- mutation test：弄壞 53 個地方，都抓到。第一輪漏了一個（FFmpeg 開幾條 thread 沒有照大小），補了測試。

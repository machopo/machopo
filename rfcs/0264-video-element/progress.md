# RFC 0264 的進度：`<video>`

<!-- 設計理由寫在 README.md，支撐決定的量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-24

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a `media`：拆 MP4 的影像；兩條軌的封包照檔案裡的順序拿 | ✅ | 2026-12-24 |
| 1b `media`：下載先準備 10 秒；快取同時留著兩個位置附近的資料 | | |
| 1c `media`：影像的解碼器用問的，給硬體解碼留的六件；FFmpeg 的 thread 數和色彩；行為像硬體的假解碼器。做完先 push，RFC 0265 那邊對一次 | | |
| 1d `media`：player 播影像：影像的 thread、對時、拖曳、`loop`、改速度、解不過來的時候 | | |
| 1e `renderer`：把畫面交給 Viz；元素要知道的事件 | | |
| 1f `HTMLVideoElement`：大小、`object-fit`、`Layer::Video`、`resize`、旋轉 | | |
| 1g 請求的 destination `video`、換下一個 `<source>`、`canPlayType`、靜音的自動播放 | | |
| 1h WPT、情境、`about:demo`、整段的檢查 | | |
| 2 WebM，和省著用 | | |
| 3 控制列、`poster`、全螢幕 | | |
| 4 script 拿得到畫面 | | |

## 驗收

指令的簡寫：**拆**是 `cargo test -p media --test it mp4_pictures`，**單元**是 `cargo test -p media --lib`。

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

## 做過的檢查

2026-12-24，Linux（Fedora 45，x86-64）。

**1a**

- `cargo test -p media`：49 個單元測試、289 個整合測試都過。
- **和 `ffprobe`（9.0.3）逐包比**：WPT 裡全部 65 個 `.mp4`、`.mov`，和三段影片用 `ffmpeg` 重新包成的 91 個（索引在前、在後、分段的各種寫法、有沒有 `sidx`、`mfra`、`tfdt`、聲音早或晚、剪過的、轉過的、QuickTime 的）。每一包的內容、時間、長度、是不是 key frame 都一樣，差的都查過，照標準是我們的對：
  - 一段從一張的中間開始時，我們從那一段的開頭就顯示那一張，FFmpeg 不顯示；最後一張沒有長度的也一樣（WPT 的 `400x300-red-resize-200x150-green.mp4`）。
  - 分段的檔案裡時間差（`trun` 的 offset）是負的時，FFmpeg 把全部的時間往後推兩張，我們從 0 開始。
  - 聲音說的時間和上一包的結尾差不到 50 ms 時當成接著它（`<audio>` 本來就這樣）。
- **不支援的 20 個都是預期的**：HEVC、AV1、VP9、4:4:4、MPEG-4 Part 2、IAMF、加密的、壞的、沒有 `moov` 的。
- **跳**：上面的每個檔案跳到 40 個位置，和每張畫面的開始、前一刻、後一刻（一個檔案 40 到 157 個位置）：接著來的都是從該有的 key frame 起、一直到那一張，和從頭讀的一樣。四個 WPT 檔案（`test-av-*-10kfr.mp4`）各有 3 個位置差在比對的工具自己四捨五入。
- **沒有索引的分段檔猜多長**：30.1 秒的影片猜成 62.8 秒（開頭複雜得多），6 秒的 6.4，3 秒的 `.ismv` 5.3；只看第一段時是 332 秒。只有聲音的差 2% 到 18%。有 `mfra` 或 `sidx` 的都準。
- mutation test：弄壞 159 個地方，抓到 158 個，剩下一個是等價的（`docs/test-gaps.md` 的「等價、不用處理的 mutation」）。過程中補了 13 個測試的檔案，也因此簡化了三處程式。

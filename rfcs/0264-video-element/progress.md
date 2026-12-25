# RFC 0264 的進度：`<video>`

<!-- 設計理由寫在 README.md，支撐決定的量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-24

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a `media`：拆 MP4 的影像；兩條軌的封包照檔案裡的順序拿 | ✅ | 2026-12-24 |
| 1b `media`：下載先準備 10 秒；快取同時留著兩個位置附近的資料 | ✅ | 2026-12-24 |
| 1c `media`：影像的解碼器用問的，給硬體解碼留的六件；FFmpeg 的 thread 數和色彩；行為像硬體的假解碼器。做完先 push，RFC 0265 那邊對一次 | ✅ | 2026-12-24 |
| 1d `media`：player 播影像：影像的 thread、對時、拖曳、`loop`、改速度、解不過來的時候 | ✅ | 2026-12-24 |
| 1e `renderer`：把畫面交給 Viz；元素要知道的事件 | ✅ | 2026-12-24 |
| 1f `HTMLVideoElement`：大小、`object-fit`、`Layer::Video`、`resize`、旋轉 | ✅ | 2026-12-24 |
| 1g 請求的 destination `video`、換下一個 `<source>`、`canPlayType`、靜音的自動播放 | ✅ | 2026-12-24 |
| 1h WPT、情境、`about:demo`、整段的檢查 | ✅ | 2026-12-24 |
| 2a WebM 和 MP4 裡的 VP9 | ✅ | 2026-12-24 |
| 2b 沒有人看時不解碼；解碼器 10 秒沒有用到就放掉 | ✅ | 2026-12-25 |
| 2c 沒有聲音的影片在背景分頁裡暫停 | ✅ | 2026-12-25 |
| 2d 用真的 `<video>` 量 1080p 60 fps；Wayland 上照螢幕真正的更新時刻挑圖；整段的檢查 | ✅ | 2026-12-25 |
| 3a `poster`：載入、顯示到第一次播、大小 | ✅ | 2026-12-25 |
| 3b 控制列的樣子：兩排、漸層，太窄時收進「⋮」；等資料時轉圈 | ✅ | 2026-12-25 |
| 3c 播放中 2.5 秒沒有動就藏起來，連同游標；點影片播放或暫停；鍵盤 | ✅ | 2026-12-25 |
| 3d 全螢幕：按鈕、點兩下、沒有 `controls` 時給控制列 | ✅ | 2026-12-25 |
| 3e WPT、情境、`about:demo`、整段的檢查 | ✅ | 2026-12-25 |
| 4a `media`：照時鐘的現在這一張；有人要拿時就算有人看；YUV 轉成 RGBA | ✅ | 2026-12-25 |
| 4b `drawImage`、`createPattern`、`createImageBitmap`：在 canvas 的 thread 上轉、tainted | ✅ | 2026-12-25 |
| 4c `requestVideoFrameCallback()`、`cancelVideoFrameCallback()` | ✅ | 2026-12-25 |
| 4d `getVideoPlaybackQuality()` | ✅ | 2026-12-25 |
| 4e WPT、情境、`about:demo`、量大量 `drawImage`、整段的檢查 | ✅ | 2026-12-25 |

## 驗收

指令的簡寫：**拆**是 `cargo test -p media --test it mp4_pictures`，**WebM** 是 `cargo test -p media --test it webm_pictures`，**下載**是 `cargo test -p media --test it download`，**解**是 `cargo test -p media --test it video_decoder`，**單元**是 `cargo test -p media --lib`，**播**是 `cargo test -p media --test it player_video`，**沒人看**是 `cargo test -p media --test it player_unwatched`（真的等 10 秒，共約 20 秒），**交**是 `cargo test -p renderer --lib video_output`，**元素**是 `cargo test -p renderer --lib media_player`，**DOM** 是 `cargo test -p dom --test it media`。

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
| | `ffmpeg` 做的檔案；讀不到、被打斷、壞掉的檔案 | 拆：`files_of_ffmpeg`；`cargo test -p media --test it broken_pictures` |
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
| 1d | 還沒播就看得到第一張；之後每一刻看到的都是那時聽到的那一張，內容和檔案的一樣；下一張的時間先說好 | 播：`the_first_picture_is_seen_before_it_plays`、`each_picture_is_seen_as_its_sound_is_heard`、`what_is_seen_is_what_the_file_has`、`it_is_told_when_the_next_ones_are_seen` |
| | 暫停、拖曳（往前、往後、還沒到又拖一次）、`loop`（中途打開、關掉）、改速度 | 播：`paused_the_picture_stays_with_which_its_sound_stops`、`sent_elsewhere_the_picture_that_is_there_is_seen`、`sent_elsewhere_it_waits_for_its_picture`、`pictures_go_round_with_the_sound`、`which_ones_follow_the_last_may_change`、`at_another_speed_they_are_seen_at_other_times`、`paused_the_pictures_go_on_as_long_as_the_sound`、`paused_none_follows_of_what_nobody_hears`、`sent_elsewhere_nothing_follows_from_before`、`what_comes_from_where_it_was_is_not_seen` |
| | 解不過來時聲音不停，先不解沒有別張用到的，再不行從下一個 key frame 接 | 播：`sound_does_not_wait_for_a_slow_decoder`；單元：`video_renderer_algorithm`、`h264` |
| | 聲音比影像短、比較長、沒有、沒有人聽得到；第一張晚一點才開始、一張都沒有 | 播：`the_sound_may_be_shorter_or_longer`、`pictures_alone_go_by_the_clock_of_the_computer`、`what_nobody_hears_is_seen_all_the_same`、`the_first_picture_may_start_later`、`there_may_be_no_picture`、`a_picture_may_be_seen_for_days`、`pictures_may_be_seconds_apart` |
| | 檔案來得慢時兩個一起等；影像太大放不下時當檔案到那裡為止 | 播：`both_wait_for_the_file`、`pictures_wait_for_their_sound`、`what_nobody_hears_waits_for_the_file`、`each_round_waits_for_the_file`、`sound_that_comes_early_is_kept_as_the_file_has_it`、`so_many_pictures_are_kept_at_most` |
| | 硬體的解碼器隨時不行了換軟體的；GPU process 重開後畫面再交一次，只在 GPU 上的再解一次 | 播：`a_decoder_may_be_lost_at_any_moment`、`there_may_be_no_hardware_that_does_it`、`a_screen_that_has_lost_its_pictures_gets_them_again`、`the_screen_and_the_decoder_may_be_lost_at_once` |
| | 解碼器卡住時別人不等它；thread 不夠時正在播的先；關掉之後什麼都不留 | 播：`nobody_waits_for_a_decoder`、`one_that_plays_goes_before_those_that_do_not`、`dropped_it_leaves_nothing` |
| | 任意的動作排在一起，之後看到的還是對的 | 播：`it_comes_through_anything` |
| 1e | 每張畫面只複製一次，時間變了不用再複製；過去了的把記憶體讓出來；player 關掉時全部放掉 | 交：`each_picture_is_copied_once`、`those_that_are_over_make_room` |
| | 交給 Viz 的是解出來的那一張：大小、色彩、內容 | 交：`what_is_copied_is_what_the_picture_has` |
| | GPU process 重開後全部再做一次，只做一次；只在 GPU 上的畫不出來時，後面的不搶先出現 | 交：`what_the_gpu_has_lost_is_made_again`、`one_that_is_only_on_the_gpu_ends_what_is_shown` |
| | 沒有螢幕、影片太多時沒有畫面，聲音照播；`<audio>` 不解影像 | 交：`there_may_be_no_way_to_the_screen`；元素：`the_pictures_of_a_video_go_to_its_page` |
| | 元素知道畫面多大、換了大小；所有影片共用一份 GPU 的記憶體 | 元素：`the_pictures_of_a_video_go_to_its_page`、`what_a_player_says_is_told_to_its_element`、`all_videos_have_one_share_of_the_gpu` |
| 1f | 網頁裡的 `<video>` 看得到畫面：原本的大小、照檔案寫的方向轉、留邊、裁掉、被外面的東西切掉、頁面自己再轉 | 頁：`v1-pictures.html`；瀏覽器：`a_page_shows_its_video` |
| | 影片來了，頁面沒有別的事也會畫出來 | 瀏覽器：`a_video_that_comes_is_drawn` |
| | 還不知道多大時是 300 × 150；知道之後照畫面的大小和比例；`object-fit`、`object-position`；換檔案時回到不知道 | 版面：`a_video_takes_the_size_of_its_pictures` |
| | 有比例沒有大小時撐滿寬度（寫了 `width`、`height` 屬性，CSS 又設成 `auto`） | 版面：`a_ratio_without_a_size_fills_the_width` |
| | `resize` 在 `durationchange` 之後、`loadedmetadata` 之前，中途換了大小再發一次；`videoWidth`、`videoHeight` | `cargo test -p dom --test it -- a_video_has_the_size_of_its_pictures`、`cargo test -p dom_js --test it -- how_large_a_video_is` |
| | 影片是自己的一層，在它前後的東西之間；看不到、沒有大小、沒有東西在顯示時沒有 | `cargo test -p paint --test it -- a_video` |
| | 換了 stream 或方向還是同一層，不重畫別的 | `cargo test -p renderer --lib what_shows_a_video_is_a_layer_of_its_page` |
| | 轉四個方向，被切掉時切對的那一邊 | `cargo test -p compositor --lib a_video_layer`、`cargo test -p gfx --lib a_picture_is_turned_to_fill_its_place` |
| 1g | 請求的 destination 是 `video`：`Sec-Fetch-Dest`、CSP 的 `media-src`、`https:` 頁面裡的 `http:` 自動升級、不要壓縮 | `cargo test -p renderer --lib a_media_elements_file_is_asked_for`、`cargo test -p net --test it mixed_content`、`cargo test -p net --test it sound_and_pictures_ask_for_no_coding`、`cargo test -p site` |
| | 影像播不了就換下一個 `<source>`；Ogg 裡有影像的也算播不了，`<audio>` 照樣播 | 瀏覽器：`a_video_has_another_source`；`cargo test -p media --test it ogg_with_pictures` |
| | `canPlayType()` 說播得了的都播得了；H.264 看 profile 和 level | 單元：`what_a_types_parameter_names`；`cargo test -p media --test it the_types_it_says_it_plays_it_plays`、`cargo test -p dom_api --test it can_play_type` |
| | 使用者還沒碰過網頁時，靜音的 `<video>` 看得到才播、看不到就停、回來接著播；script 說過 `play()`、`pause()`、`load()` 就不再管 | 瀏覽器：`a_muted_video_plays_by_itself_where_it_is_seen`；`cargo test -p dom --test it muted_video`、`cargo test -p dom --test it what_waits_to_be_seen`、`cargo test -p dom_api --test it a_muted_video_plays_as_its_observer_sees_it` |
| | 沒碰過網頁時取消靜音，先暫停才出聲，console 有一條警告 | `cargo test -p dom --test it a_muted_video_isnt_heard_before_the_user_acts` |
| 1h | `about:demo` 的影片自己播、捲走就停、拖曳、換 `object-fit`、打開聲音、播到最後 | `python3 scripts/test.py scenarios video` |
| | 事件、狀態、拖曳、換檔案、`canPlayType()`、大小、CSP 和 mixed content，照 WPT | `python3 scripts/test.py wpt html/semantics/embedded-content/media-elements/ html/semantics/embedded-content/the-video-element/ mixed-content/` |
| | 影音對得上：檔案裡同一刻的閃光和嗶聲，畫面交給 Viz 的時間和音效裝置播出的時間一樣；網頁在 Browser 的 process 或自己的都一樣 | `cargo test -p browser --test it a_flash_is_seen_as_its_beep_is_heard` |
| | 等著的 `<source>` 載入到一半被拿掉，照樣收到 `error` | `cargo test -p dom --test it a_source` |
| 2a | 兩條軌照檔案的順序出來，檔案從頭讀到尾一次：索引在前、在後、沒有，cluster 長短，說不說長度，聲音早一點、晚一點，旗標寫錯 | WebM：`both_come_as_the_file_has_them` |
| | 跳到任何位置，從前面最近的 key frame 開始，聲音夠解碼器用；索引只有聲音的、沒有索引的也一樣 | WebM：`any_moment_is_found`、`the_first_moment_is_found_as_any_other`、`pictures_may_be_seconds_apart` |
| | 跳的時候讀多少：有索引的不讀其他的部分，沒有的只看每一塊的開頭，近的不去拿索引 | WebM：`an_index_leads_to_a_picture` |
| | 一條軌先沒有、晚開始、只有影像、從中間剪下來的；不顯示的畫面；多長 | WebM：`it_says_from_when_on_there_may_be_more`、`sound_may_start_later_than_the_pictures`、`pictures_may_come_alone`、`it_starts_with_a_picture_that_is_made_from_no_other`、`some_pictures_are_not_shown`、`how_long_the_pictures_are` |
| | 大小、像素的形狀、色彩；不會解的檔案整個不支援，只要聲音時照樣播 | WebM：`it_says_how_its_pictures_are_shown`、`what_of_a_file_can_be_played` |
| | MP4 裡的 VP9 | 拆：`they_may_be_vp9`、`what_of_a_file_can_be_played` |
| | 解出來的和 FFmpeg 直接解的一樣，播的時候每一刻看到的也是那一張 | 解：1c 前三列的五個測試也跑 VP9；播：`what_is_seen_is_what_the_file_has` |
| | 讀不到、被打斷、壞掉的檔案 | `cargo test -p media --test it broken_pictures` |
| | `canPlayType()` 對 `video/webm` 和 `vp09` | 單元：`what_a_types_parameter_names` |
| | WebM 的影音對得上；`about:demo` 換成 WebM 照樣播、拖曳 | `cargo test -p browser --test it a_flash_is_seen_as_its_beep_is_heard`、`python3 scripts/test.py scenarios video` |
| 2b | 暫停、播完、從沒播過、播不下去的，10 秒後放掉解碼器，看得到的那一張留著；再播時接得上，一張都不少 | 沒人看：`one_that_never_played`、`one_that_is_paused`、`one_that_has_ended`、`one_that_has_failed`、`one_that_is_at_its_last_picture` |
| | 在播但看不到的也一樣，聲音和時間照走；回來時從最後一個 key frame 解起，不快轉中間的；10 秒以內回來的不受影響 | 沒人看：`one_that_nobody_sees`、`one_that_nobody_sees_or_hears`、`one_that_is_seen_now_and_then`；單元：`it_goes_on_after_a_rest` |
| | 看不到時按播放、拖曳、畫面來得慢 | 沒人看：`one_that_is_played_unseen`、`one_whose_pictures_are_late` |
| | 要趕超過 300 張、封包太多時照樣解，到下一個 key frame 再停；過去的封包會丟掉 | 沒人看：`one_whose_keys_are_far_apart`、`one_that_is_paused_far_from_a_key`、`one_without_sound`；單元：`it_may_be_too_far_to_go_back` |
| | 很多部一起停著只有一條 thread 在等，不擋別的，先到的先放；關掉 player 不用等到那時 | 沒人看：`many_at_once`、`one_that_comes_while_another_rests`、`the_first_goes_first`、`one_that_is_dropped`；單元：`those_that_wait_have_their_turn_when_it_is_time` |
| | 只在 GPU 上的畫面不見了，放掉解碼器之後也拿得回來 | 沒人看：`one_whose_picture_is_lost` |
| | 捲出畫面、分頁到背景傳得到播放器 | 交：`it_hears_whether_it_is_on_the_screen` |
| | Linux 上放掉的記憶體還給系統 | `cargo test -p media_ffmpeg --test it memory` |
| 2c | 靜音的、檔案沒有聲音的 `<video>` 在分頁藏起來時暫停，切回來從停的地方接著播；有聲音的、`<audio>`、本來就沒在播的不受影響 | DOM：`a_silent_video_rests_while_its_page_is_hidden`、`what_rests_while_its_page_is_hidden`；`python3 scripts/test.py scenarios video` |
| | 正要播的 `play()` 失敗，訊息和 Chrome 一樣；檔案有沒有聲音後來才知道時也會停 | DOM：`a_video_that_was_about_to_play_as_its_page_is_hidden` |
| | 之後 script 做的事說了算；取消靜音就接著播，還不准出聲音的不播 | DOM：`a_video_of_a_hidden_page_does_what_script_says`、`a_video_of_a_hidden_page_that_is_heard` |
| | 靠 `autoplay` 播的，藏著時不會自己又播，回來之後捲出畫面照樣暫停 | DOM：`an_autoplaying_video_of_a_hidden_page` |
| | 網頁的 `visibilitychange` 跑完才暫停、才接著播 | `cargo test -p dom_js --test it media_elements`：`a_silent_video_while_the_page_is_hidden` |
| | 播放器說得出檔案有沒有聲音 | 播：`pictures_alone_go_by_the_clock_of_the_computer`；元素：`what_a_player_says_is_told_to_its_element` |
| 2d | 真的 `<video>` 播 1080p 60 fps，幾張沒有人看到、哪裡停住、花多少 CPU | `python3 scripts/bench.py video --files 檔案… --window`；工具自己的測試：`python3 scripts/bench/video/video_test.py` |
| | Wayland 的每拍帶著螢幕上一次真正的更新，不管通知什麼時候來；閒置之後還認得；沒有回報、別的時鐘的不用 | `cargo test -p viz_platform --lib vsync`：`a_callbacks_tick_has_the_outputs_last_refresh`、`a_time_of_another_clock_is_none`；真的視窗：`MACHOPO_WINDOW_TESTS=1 cargo test -p viz_platform --lib a_window_is_shown` |
| | 它送得到 GPU process；圖照它挑，等網頁一起畫的期限照通知的時刻 | `cargo test -p browser --lib gpu_host`、`cargo test -p viz --lib -- viz_main video_streams display_scheduler` |
| 3a | 照 `<img>` 的方式載入，`window` 的 `load` 等它，自己不觸發事件；拿掉、空的、不是網址的馬上不見；搬到別的文件重新載入 | `cargo test -p dom --test it poster`：`a_poster_is_loaded_and_nothing_tells`、`a_poster_goes`、`a_poster_is_no_img` |
| | 顯示到第一次播或拖曳、而且有畫面為止；重新載入又顯示；沒有畫面的檔案一直顯示 | 同上：`a_video_shows_its_poster_till_it_plays`、`a_video_without_a_poster_isnt_laid_out_as_it_plays` |
| | 大小是 `poster` 的，還沒到或載入失敗時是影片的；`object-fit` 用得到，SVG 也是 | `cargo test -p layout --test it poster` |
| | 整個瀏覽器裡看得到，拖曳之後換成影片 | `cargo test -p shell --test it a_poster_is_drawn_until_the_video_is_used`；`python3 scripts/test.py wpt html/semantics/embedded-content/the-video-element/` |
| 3b | `controls` 加上、拿掉、影片換檔案和載入到哪裡，控制列都跟著；沒有聲音的靜音不能按；等資料時轉圈 | `cargo test -p dom --test it media_controls`：`a_videos_tree`、`a_videos_controls_come_and_go`、`a_video_from_nothing_to_enough`、`a_silent_video`、`what_turns_while_a_video_waits` |
| | 太窄、太矮時藏哪些照 Chrome；放不下的靜音進「⋮」，按了有用，選的速度不變；選單開著時不動它 | 同上：`what_there_is_no_room_for_over_a_video`、`the_menu_of_a_narrow_video`、`an_open_menu_keeps_what_it_has`；`cargo test -p dom_api --test it media_controls`：`the_menu_of_a_narrow_video`、`how_high_it_is` |
| | 控制列和影片的內容框一樣大，不影響影片的大小；`display`、`float`、flex 都一樣；`controls` 加上拿掉時只動它 | `cargo test -p layout --test it video`：`a_video_with_controls`、`a_videos_controls_come_and_go` |
| | 蓋住影片的也蓋住控制列，點得到的也是；裡面的疊放順序不影響外面 | `cargo test -p paint --test it videos_controls`；`python3 scripts/test.py wpt css/CSS2/normal-flow/video-controls-paint-order.html html/rendering/replaced-elements/embedded-content/` |
| | 整個瀏覽器裡疊在畫面上，下緣有漸層 | `cargo test -p shell --test it a_videos_controls_are_over_its_picture` |
| | 圓角、四邊不同顏色的框，顏色在圓弧上接起來 | `cargo test -p paint --test it the_sides_of_a_rounded_border`；`python3 scripts/test.py reftest backgrounds/r4-rounded-sides.html` |
| 3c | 播放時 2.5 秒沒動就藏，離開影片馬上藏；指標在按鈕或進度條上、選單開著、有焦點框時不藏；暫停、跳到別處、重新載入時出來，`loop` 自己重來時不出來 | `cargo test -p dom --test it media_controls`：`a_videos_controls_hide_while_it_plays`、`a_videos_controls_hide_as_it_goes_on`、`what_brings_a_videos_controls_back`、`what_keeps_a_videos_controls`、`what_does_not_keep_a_videos_controls`、`a_video_that_loops_keeps_its_controls_hidden` |
| | 不管指標動幾次都只有一個計時器；沒在播、沒有控制列、`<audio>` 都沒有 | 同上：`the_wait_of_a_videos_controls` |
| | 真的指標來去、按鍵調滑桿時一樣；點影片馬上暫停，或等 300 ms 後播，點兩下和沒點一樣；頁面取消了就不算 | `cargo test -p dom_api --test it media_controls`：`the_pointer_over_a_video`、`a_key_on_a_videos_slider`、`a_click_on_a_video` |
| | 1 秒淡出、0.25 秒回來；藏著時沒有游標 | `cargo test -p style --test it a_videos_controls_out_of_sight` |
| 3d | 按鈕、鍵盤、「⋮」裡的那一項和點兩下影片都進出全螢幕，點兩下時播放或暫停和原本一樣；選單開再久都有用 | `cargo test -p dom_api --test it media_controls`：`a_video_that_fills_the_screen`、`the_menu_of_a_narrow_video` |
| | 沒有畫面、外面的頁面不准、`controlslist=nofullscreen` 時不能按；已經在全螢幕時一定能離開 | `cargo test -p dom --test it media_controls`：`what_a_video_fills_the_screen_with` |
| | 沒有 `controls` 的影片在全螢幕時有控制列，也會藏，離開或拿掉就沒有；`<audio>` 不會 | 同上：`a_video_that_fills_the_screen_has_controls`、`the_controls_of_a_video_that_fills_the_screen_hide`；`dom_api`：`a_video_without_controls_that_fills_the_screen` |
| | 太窄時先收時間，再收全螢幕，再收靜音，寬度和 Chrome 一樣 | `cargo test -p dom --lib media_controls`、`cargo test -p dom --test it media_controls`：`what_there_is_no_room_for_over_a_video` |
| 3e | `about:demo` 的影片：點一下播放，播放中控制列和游標藏起來，點兩下進全螢幕、Escape 離開；沒有 `controls` 時在全螢幕裡一樣能暫停、用鍵盤走到按鈕離開；重新載入時顯示封面 | `python3 scripts/test.py scenarios video-controls`（真的視窗加 `--window`） |
| | 有東西在全螢幕時，底下的頁面不能捲，也看不到它的捲軸；`<body>` 自己在全螢幕時捲得動 | `cargo test -p layout --test it fills_the_screen` |
| 4a | 問的時候拿到照時鐘該出現的那一張，稍後的時間、改過速度、播完之後都對；還沒解好、沒有畫面的檔案是沒有 | 播：`whoever_asks_has_the_picture_that_is_due`、`what_is_due_after_a_change_of_speed`、`a_file_without_pictures_has_none_to_ask_for` |
| | 有人在拿就一直解碼，不在螢幕上也是；放掉解碼器之後再問，馬上換一個接著解；暫停時不解 | 沒人看：`one_whose_pictures_are_asked_for` |
| | 每個亮度、四種色彩的 RGB 和算出來的差不到一個 byte 的 0.6；四個方向都轉正，寬高是奇數、比一次做的還窄的也對 | 單元：`video_image` |
| | 同一張問幾次都是同一張圖片，不同張不同；只在 GPU 上的沒有 | 解：`a_picture_in_memory_is_an_image` |
| | 每張圖片的像素只做一次，沒有人拿著就丟掉 | `cargo test -p raster --lib generated_pixels_are_made_once`、`cargo test -p gfx --lib pixels_are_made_or_those_that_are_there` |
| 4b | 整個瀏覽器裡：`drawImage`（整張、一部分、`willReadFrequently`）、`createPattern`、`createImageBitmap`，轉過的檔案也對 | `cargo test -p shell --test it a_canvas_draws_the_picture_of_a_video` |
| | 還沒有畫面時 `drawImage` 不畫、`createPattern` 是 `null`、`createImageBitmap` 被拒絕，錯誤的字和 Chrome 一樣 | `cargo test -p dom_js --test it draw_a_video`、`an_image_bitmap_of_a_video_without_a_picture` |
| | 別的網站的影片讓 canvas 變成 tainted；過了 CORS 的不會 | 同上：`draw_a_video_of_another_origin`；元素：`whether_a_page_may_read_a_picture` |
| | 像素不是正方形的影片拉成顯示的大小；`ImageBitmap` 的像素是自己的，影片接著播也不變 | `cargo test -p dom_js --test it draw_a_video`、`cargo test -p renderer --lib canvas_encoder` |
| 4c | 整個瀏覽器裡：不在頁面上的影片，播的時候每張說一次，最後一張也說到；callback 裡和同一次更新的 `requestAnimationFrame()` 裡畫的是同一張 | `cargo test -p shell --test it script_is_told_of_the_pictures_of_a_video` |
| | 說的每一項（時間、大小、第幾張、解了多久）、每張只說一次、換檔案後接著等、沒有新的一張時不要 frame、只有聲音的檔案不要 | `cargo test -p dom_js --test it media_elements`：`a_callback_is_told_of_each_picture`、`when_a_picture_is_seen` |
| | 先後（在 `requestAnimationFrame()` 前面）、取消、丟例外、callback 裡再要的等下一次 | 同上：`what_callbacks_do`、`callbacks_come_before_animation_frames`；`cargo test -p dom_api --test it a_videos_callbacks` |
| | 做一個 frame 時不管問幾次都是同一張，是那個 frame 到螢幕上時該出現的 | 元素：`a_frame_has_one_picture` |
| | 循環時的時間是在檔案裡的；同一個時刻的兩張只算一張 | 播：`pictures_go_round_with_the_sound`、`the_last_of_a_round_is_seen_in_that`；單元：`each_has_the_next_number` |
| | 有 callback 在等的影片沒有人拿著也不會被 GC | DOM：`what_keeps_an_element_no_one_holds` |
| 4d | 整個瀏覽器裡：張數比螢幕更新的次數多時，沒有人看到的有算到 | `cargo test -p shell --test it how_many_pictures_nobody_has_seen` |
| | 兩次回報之間跳過的算漏；跳了、停止循環、不在螢幕上時的不算；解碼器太慢而不解的算，趕路時不解的不算 | 單元：`those_the_screen_leaves_out_are_missing`、`those_before_it_was_sent_elsewhere_are_not_missing`、`those_a_slow_decoder_does_not_get_are_missing`、`those_that_were_there_before_the_decoder_was_lost_are_not_missing`；播：`how_many_there_were_and_nobody_has_seen` |
| | Viz 說的圖片換回第幾張 | 交：`it_hears_which_are_on_the_screen` |
| | 給的是當時的張數，之後不變；還沒有檔案時是 0；沒有 window 的文件的時間是 0 | `cargo test -p dom_js --test it how_many_pictures_there_were` |
| 4e | `about:demo` 的影片把每一張左右相反抄到 canvas 上，說是第幾秒的、有幾張沒有人看到 | `python3 scripts/test.py scenarios video` |
| | 納管的 WPT：`video-rvfc/`、`media-playback-quality/`、`html/canvas/element/video/`、`canvas-createImageBitmap-video-resize.html` | `python3 scripts/test.py wpt video-rvfc media-playback-quality html/canvas/element/video` |
| | 只在 GPU 上的畫面，像素只從一個地方拿，幾條 thread 同時要也只要一次，拿不到的不再要 | 單元：`one_on_the_gpu_is_copied_once` |
| | 沒播過的檔案，播放器說了一秒多大之後才讓出連線：不會先放掉又馬上再要 | 元素：`a_connection_is_kept_till_it_is_known_what_enough_is`、`a_connection_is_kept_till_as_much_has_come_as_is_downloaded_ahead`；`cargo test -p browser --test it a_long_file_is_asked_for_again` |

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

**1d**

- `cargo test -p media`：84 個單元測試、351 個整合測試都過；`cargo test -p renderer --lib` 416 個也過（頁面還沒有用到影像）。
- **亂數的測試跑了 63,000 個不同的種子**（14 個 process，記憶體限制在 6 GB 裡），mutation test 之後改過的程式又跑了 28,000 個，沒有失敗；平常跑 60 個。每一個種子是一串任意的動作（播、暫停、拖曳、改速度、`loop`、弄丟解碼器或螢幕），之後拖到一個地方看是不是那一張、播到完、關掉後檔案和畫面都要放掉。`player_video` 另外在很忙的機器上重複 330 次、`video_decoder` 120 次，也沒有失敗。
- 這些測試找到、修好的錯：
  - 關掉 `loop` 又打開時，影像的 thread 以為沒有下一輪了，要等到下一張的時間才醒。
  - 關掉 `loop` 時已經交給解碼器的下一輪，會被當成再打開之後那一輪的畫面。
  - GPU process 剛重開時，硬體正要交出來的那一張其實已經不見了，還是被拿去顯示。
  - 同一刻有兩張時，看到的是前面那一張。
  - player 關掉之後，只要還有人拿著它的聲音來源，畫面就一直留著。
  - MP4 把同一段放兩次時，「接下來的畫面最早從什麼時候開始」晚說了一個刻度。
- **第一次用很多種子跑時把整台機器的記憶體用完了**：24 個 process、沒有設上限，測試的假喇叭又讓每一輪的 player 都放不掉（一輪 1.2 MB）。player 自己沒有漏。測試改成每輪都確認檔案放掉了；跑 1,600 個種子，記憶體停在 24 MiB。
- **接受的**：
  - 斷音的那一刻，最多有 3 張可能早一點出現、再換回來：接下來的時間是用「聲音會接著走」推的，Chromium 也這樣推。
  - 網路停下來又接上時，可能少顯示幾張沒有別張用到的。
  - 分段的檔案聲音先沒有、伺服器又給不了檔案的一段時，要讀到檔案的最後才知道後面沒有聲音，在那之前會停下來等。
- 這時還沒有 `<video>`，看得出來的限制在 1f 寫進 `docs/limitations.md`。
- mutation test：弄壞 189 個地方，第一輪漏了 53 個。10 個是用不到的程式（例如已經有別人會叫醒的再叫一次、時間到了結尾另外算一次），拿掉了；其他補了測試，連新的地方共 52 個再跑一輪，漏了 4 個，又補了測試，都抓到。補的時候找到上面那個晚一個刻度的錯，還有一個：在最後一刻暫停，剩下的聲音照樣放完，畫面卻停住，現在一起放完。

**1e**

- `cargo test` 的 `renderer`（424 個）、`compositor`（264）、`dom`（518）、`dom_api`（398）、`dom_js`（1,081）都過。`renderer` 新的測試六個 process 一起跑、共重複 17,149 次，沒有失敗。
- **畫面不經過 main thread 和 compositor thread**：影像的 thread 自己複製、自己告訴 Viz。main thread 只知道是哪一個 stream，1f 放進 `Layer::Video`。
- 頁面的 compositor 從哪裡來（請求的頭回來時從那個 local root 的 `LayerTreeHost` 拿），這一步沒有測試守著，1f 的補上了。
- mutation test：弄壞 19 個地方，都抓到。

**1f**

- `cargo test` 的 `gfx`（45 個）、`media`（435）、`style`（703）、`layout`（660）、`paint`（423）、`dom`（520）、`dom_api`（398）、`dom_js`（1,082）、`dom_wasm`（98）、`compositor`（265）、`renderer`（426）都過，`shell` 的 `video_element`（3）也是。
- `test.py reftest video/`：1 個頁面、9 個檢查都過，截圖也看過：原本的大小、檔案寫的 90 度、`contain` 留邊、`cover` 裁掉、被外面的圓角切掉、頁面自己再轉 180 度。兩個樣本是 `ffmpeg` 的 `libopenh264` 編的四塊顏色，各 1 KB，第二個用 `-display_rotation` 寫上方向。
- **旋轉在 compositor 做**，把那個 quad 的矩陣轉過去（和 Chromium 一樣）：`protocol` 和 Viz 的 shader 都不用改。
- **WPT 找到版面的一個錯，和 `<iframe>` 是同一個**：寫了 `width`、`height` 屬性，CSS 又把兩個都設成 `auto` 時，影片還沒來就要照那個比例撐滿寬度（Blink 的 `ComputeReplacedSize`）。原來只有 `viewBox` 的 SVG 會撐滿；現在只要 replaced element 只有比例、沒有大小就會，`<iframe>` 也對了。表單控制項和載不到的圖片不算。
- WPT 納管的七個目錄（`css-sizing`、`css-flexbox`、`css-images`、`css-contain`、`css-grid`、`html/rendering`、`embedded-content`）共 22,959 個檢查，非預期沒過的 4 個都不是這一步造成的：`networkState_during_progress.html` 的影片那一半和 `<audio>` 的一樣（Chrome 也沒過）；`iframe_sandbox_allow_top_navigation_by_user_activation_with_user_gesture.html` 和 `iframe_sandbox_navigation_download_allow_downloads.sub.tentative.html` 逾時，`input-type-button-clip.html` 是按鈕的長字沒有變成刪節號，這三個把這一步拿掉再跑也一樣沒過。影片的測試在 1h 納管。
- **兩個新的 `shell` 測試不穩定，大約每 1,000 次壞 1 次**，原因在測試用的 headless 迴圈（`shell::headless`）：它為了換影片的下一張畫面醒來，頁面剛好還沒載入完，就把這次醒來當成「30 秒沒有動靜」。原來每種醒來的理由各寫一個例外，影片的漏了；現在併成一條：真的 30 秒沒動靜才算失敗。瀏覽器本身沒有這個問題。新的測試 `a_video_changes_before_its_page_is_loaded` 在舊的程式上每次都失敗；改好之後，三個測試在 12 個 process 裡共重複 3,144 輪，沒有失敗。
- mutation test：弄壞 76 個地方，第一輪漏了 13 個。6 個弄壞的是有沒有都一樣的程式（共 5 處，例如大小是 0 的影片，解碼器那裡就擋下來了），拿掉了；1 個由 `shell` 的測試抓到；6 個補了測試，重跑都抓到。

**1g**

- `cargo test` 的 `media`（437 個）、`net`（640）、`site`（156）、`protocol`（160）、`dom`（527）、`dom_api`（399）、`renderer`（426）、`dom_js`（1,082）、`dom_wasm`（98）都過，`shell` 的 `video_element`（5）也是；這 5 個在 12 個 process 裡共重複 1,800 輪，沒有失敗。
- **第 8 條也適用 Ogg**：裡面有影像（Theora、VP8、Dirac、OGM）的，`<video>` 當成不支援，看每條軌的第一頁就知道。原本只會播出聲音。
- **`canPlayType()` 的 H.264** 對照 Chromium 的 `ParseAVCCodecId` 和 `IsValidH264Level` 寫。10 bit、4:2:2、4:4:4 的回答不一樣（空字串），因為真的播不了，網頁才會換別的來源。
- **自動播放和 Chromium 不同的兩處**：播完的捲回來時不再「播」一次（Chromium 會再發 `play`）；拿掉 `muted` 屬性也當成取消靜音，因為這裡的 player 照那個屬性決定出不出聲。取消靜音時先暫停才告訴 player 音量，不會漏出一點聲音。
- 三種 observer（script 的、lazy 圖片的、自動播放的）的分別原本是一個 `bool`，改成建立時就定好的 `IntersectionObserverPurpose`。
- mutation test：弄壞 84 個地方，第一輪漏了 15 個。4 個弄壞的是有沒有都一樣的條件，拿掉了；10 個補了測試，重跑都抓到；剩下 1 個是找元素的 observer 時不看是哪一種（只有圖片在等 lazy 的，所以現在找到的一定是對的），留著是因為 `<video>` 之後也會有 `loading=lazy`。

**1h**

- **WPT 納管多了 115 個檔案**：`media-elements/` 的 `loading-the-media-resource/`、`location-of-the-media-resource/`、`mime-types/`、`offsets-into-the-media-resource/`、`playing-the-media-resource/`、`seeking/` 整個目錄，`the-video-element/` 裡不等 `poster`、`loading=lazy`、控制列的，和散在 CSS、`editing`、CSP、`fetch` 裡有 `<video>` 的。原本因為沒有 `<video>` 預期失敗的，59 份 `.ini` 整份拿掉；`mixed-content` 的 12 個 `video-tag` 原本整個停用，現在全過。
- **跑的範圍**：納管的檔案裡有 `<video>` 或 `<audio>` 的、媒體元素的請求檢查、`intersection-observer/`，共 430 個測試、2,473 項檢查，都和預期一樣（7 個停用）。版面相關的七個目錄在 1f 跑過。
- **`media-elements/` 和 `the-video-element/` 納管的 134 個檔案，120 個整個過**。沒過的 14 個：六個要 `moveBefore()`，一個要 `MediaSource`，兩個要 WebM 的影像，兩個 Chrome 也沒過（`networkState_during_progress.html`、`currentSrc.html`），一個三家都沒過（`play-in-detached-document.html`），另外兩個是 `TextTrackCue` 和 `preservesPitch`，和影片無關。
- **沒有納管的**：`video_initially_paused.html`（拿影片的一張和圖片比，三家都沒過），和要 `poster`、`<track>`、`loading=lazy`、`srcObject`、WebM 影像的。
- **WPT 找到的一個錯**：`<source>` 的檔案載入到一半，元素被拿掉時，原本不告訴它失敗了。HTML 要告訴它，Chrome 和 Safari 也會（`resource-selection-candidate-moved.html` 等三個），已改。mutation test 弄壞 5 個地方，漏了一個，補了測試（`a_source_tried_before_taken_away`）後都抓到。
- 兩項沒過的和這份 RFC 無關，在 `fcb60aee`（這個 branch 開始前的 `main`）上另外建一份跑過，一樣沒過：`intersection-observer/cross-origin-iframe.sub.html` 的 `First rAF`、`element-img.https.sub.html` 的 `HTTPS downgrade-upgrade`。
- 情境整套 166 次都過，`video` 的截圖看過：測試畫面是第 2 秒的那一張，蓋滿它的框。
- **影音對得上**：真的網頁播一個有閃光和嗶聲的檔案，記下畫面預定出現的時間，和音效裝置播出嗶聲的時間。4 次都差 0.04 毫秒，是嗶聲的第一個波還不夠大的那 2 個 sample；差 1 毫秒以上測試就失敗。比的是預定的時間，螢幕照那個時間換畫面另外有測試（RFC 0261）。喇叭自己晚多少不在裡面（已決定的事項第 1 條）。12 個 process 裡共重複 300 次都過；畫面早 5 毫秒、晚 5 毫秒、一交出去就顯示，三種弄壞的都抓到。
- `test.py boundary`：84 個情境都和預期一樣；`--explore 20` 的 20 個新 seed 都過。
- 整段：`cargo test --workspace` 10,018 個過（3 個 ignored）、`clippy`、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check`、`test.py reftest video/` 都過。之後才加的影音對得上的測試，和 `browser` 的全部（888 個）再跑過一次。

**2a**

- `cargo test` 的 `media`（459 個）、`browser`（888）、`dom`（528）、`dom_api`（399）、`dom_js`（1,082）、`renderer`（426）都過，`clippy`、`cargo fmt --check` 和八個 `sanity.py` 也是。`about:demo` 換成 WebM 播放、拖曳的情境過。
- **和 `ffprobe` 對照**：用 `ffmpeg` 做 12 個 WebM（索引在前、在後、沒有，直播和 pipe 寫出來的，短的和小的 cluster，聲音或影像晚開始，從中間剪下來的，Vorbis）和 2 個 VP9 的 MP4，加上測試的兩個檔案和 WPT 的 16 個。每一包的資料、時間、是不是 key frame 都一樣，長度差不到 0.67 毫秒；每個檔案跳 86 到 440 個位置，開始的 key frame 都對。VP8、VP9 profile 1 和 2 的檔案照決定不支援。
- 對照時找到一個錯：聲音比影像晚開始的檔案，一打開就跳到前面，會聽到編碼器在開頭補的那一小段（312 個 sample，約 6 毫秒）。已改，加了測試。
- mutation test：弄壞 104 個地方，漏了 12 個。4 個弄壞的是多餘的程式（找 key frame 時分開看聲音、記著索引裡有沒有影像），拿掉了；7 個補了測試，重跑都抓到；剩下 1 個等價（`docs/test-gaps.md`）。
- **WPT 納管多了 4 個檔案**（`media-src-7_1.html`、`media-src-redir-bug.sub.html`、`clip-path-scaled-video.html`、`video-loading-eager.html`），各重複 5 次都過。原本預期失敗的 10 項現在過了：`canPlayType.html` 的 7 項，`mixed-content` 的兩份 `.ini` 整份拿掉。跑的範圍是納管的檔案裡有 `<video>`、`<audio>` 或 WebM 的。
- **變成沒過的兩個**：`video-aspect-ratio.html`、`video_loop_base.html`。它們問會不會播 VP9，會的話就拿 `2x2-green.webm`，那個檔案裡面卻是 VP8，照決定不支援。原因寫在各自的 `.ini`。

**2b**

2026-12-25，同一台。

- `cargo test`：`media` 480、`media_ffmpeg` 59、`renderer` 427、`browser` 888，全過；clippy、`cargo fmt --check` 和 `sanity.py` 的八項也是。
- **300 張要趕多久**：1080p 0.46 到 0.71 秒，4K 0.86 到 0.91 秒（`details.md` 的「同時很多部」）。決定時估 0.6 秒，數字不改。
- **記憶體**：20 部 1080p 各解 30 張後停著是 835 MB，放掉解碼器後剩 40 MB（沒有改 glibc 的設定時剩 626 MB）；4 部 4K 從 1,343 MB 剩 41 MB（沒有改時 1,263 MB）。
- 新的測試一次跑 16 到 24 份找不穩定的，途中找到三個實作的錯，都改了：
  - key frame 隔很遠的影片在背景趕路時，丟掉的那幾張沒算進「還差幾張」，以為夠近了，解碼器開了馬上又關。
  - 換新的解碼器之前就記成「來不及了」，趕上之後多丟一張。
  - 放掉解碼器時沒有重說現在這一張，看的人手上可能還排著之後的。
- mutation test：弄壞 82 個地方，漏了 18 個。6 個弄壞的是多餘的程式，拿掉了；9 個補了測試，重跑都抓到；剩下 3 個看不出或做不出來（`docs/test-gaps.md`）。

**2c**

2026-12-25，同一台。

- `cargo test`：`dom` 534、`dom_api` 399、`dom_js` 1,083、`media` 480、`renderer` 427，全過；clippy、`cargo fmt --check`、`sanity.py` 的八項和 `scenarios video` 也是。
- 上游的 WPT 沒有測這件事的（`page-visibility/` 和 `media-elements/` 都沒有），所以寫在 `dom`、`dom_js` 的測試和情境裡。
- mutation test：弄壞 32 個地方，漏了 3 個。2 個補了測試，重跑都抓到（播完之後切走再切回來不會又從頭播；分頁看得到時，知道檔案有沒有聲音那一刻不會停）；另一個是等價的（`docs/test-gaps.md`）。

**2d**

2026-12-25，同一台（AMD Ryzen AI、Radeon 890M，GNOME 的 Wayland，60 Hz），`perf` profile。

- **`bench.py video --files`**：`ffmpeg` 剪的三個檔案，都有聲音、靜音播。CPU 是所有 process 加起來，100% 是一顆。

| 檔案 | 張數 | 真的視窗 5 次：沒有人看到的，中位數（最多） | headless 2 次 | CPU |
| --- | ---: | ---: | ---: | ---: |
| H.264 1080p 60 fps，20 秒 | 1,208 | 1（2） | 0 | 37% |
| VP9 1080p 60 fps，20 秒 | 1,200 | 0（2） | 0 | 41% |
| H.264 4K 60 fps，16 秒 | 976，檔案結尾自己少 4 張 | 6（7） | 4 | 78% |

- 視窗裡漏的：開頭最多 1 張，其他是 GNOME 自己跳過一次更新、沒有通知我們的時候（用 `WAYLAND_DEBUG` 的紀錄對過 6 次，漏的張數等於跳過的次數加 1 或 2）。
- **量的時候找到一個錯，已改**：我們把 GNOME 通知「可以畫了」的時刻當成螢幕更新的時刻，但是通知在更新之後 1 到 16 毫秒來，每次不一樣。圖片的時間剛好落在邊上時，會有的停兩次更新、有的看不到：同樣的檔案，有幾次一次漏 24 到 30 張。現在用 `wp_presentation` 回報的更新時刻，20 秒只差 0.04 毫秒；Chromium 也用它校正。第一版把「比收到的時候還晚一點點」的回報當成別的時鐘丟掉，所以只好了一半，也已改（驅動說的是第一行開始掃描的時刻，會比通知晚不到 1 毫秒）。
- 一張圖實際出現在螢幕上，比 Viz 算的固定晚一次更新（GNOME 在下一次合成才拿我們畫的）；不另外算，和 Chromium 一樣。
- **Windows 和 macOS 最後量的時候要看的**：兩邊的每一拍還是用收到的時刻。`bench.py video --files … --window` 漏得多時，macOS 可以改用 display link 自己說的時刻（`timestamp`）。macOS 量過，一張都沒有漏（下面的「macOS」）。
- mutation test：弄壞 22 個地方，漏了 1 個（等網頁一起畫的期限從哪個時刻算），測試裡兩個時刻剛好一樣，改了之後抓到。
- **整段**：`cargo test --workspace` 10,074 個過（3 個 ignored）、clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` 都過。WPT 跑 `media-elements/`、`the-video-element/`、CSP 的 `media-src/`、`mixed-content` 裡有影片的、`screen-wake-lock/` 和三個版面的：165 個測試、593 項檢查，都和預期一樣（5 個停用）。真視窗的情境 `video` 過，截圖看過。
- 沒有跑 `test.py boundary`：這一段沒有動到 Browser 和 renderer 之間的東西（只有 Browser 送給 GPU process 的那一拍多一個時刻）。

**3a**

2026-12-25，同一台。

- `cargo test`：`dom` 539、`dom_api` 399、`layout` 586，`shell` 的 `video_element` 6，全過；clippy、`cargo fmt --check` 和 `sanity.py` 的八項也是。
- **WPT 納管多了 53 個檔案**：`css/css-images` 裡用 `poster` 的 44 個、`the-video-element/` 5 個、`css-sizing/aspect-ratio` 2 個、`fetch/metadata` 2 個。`reflection-embedded.html` 裡 `<video>` 的屬性除了 `loading` 都過了。
- **變成沒過的一個**：`content-visibility-video.html`。machopo 沒有 `content-visibility`，原本會過只是因為 `poster` 從來沒有畫出來。
- **沒有納管的**：要 `<embed>`、`<object>`、`corner-shape`、圖片自己寫的密度、Resource Timing、`loading=lazy` 的。
- WPT 跑 `the-video-element/`、`media-elements/`、`the-img-element/`、`css-contain/`、`css-sizing/aspect-ratio/` 和上面那些：831 個測試、13,223 項檢查，3 個原本預期失敗的過了（`contain-paint-clip-002.html` 和兩份 `animated-*-update.tentative.html`），裡面沒有 `<video>`，和這一步無關，沒有改它們的預期。
- mutation test：弄壞 35 個地方，漏了 5 個。4 個補了測試，重跑都抓到；剩下 1 個是等價的（`docs/test-gaps.md`）。

**3b**

2026-12-25，同一台。

- `cargo test`：`dom` 548、`dom_api` 402、`layout` 666、`paint` 427、`style` 704、`style_resolver` 96，`shell` 的 `video_element` 7，全過；clippy、`cargo fmt --check` 和 `sanity.py` 的八項也是。
- **和 Chrome 152 比**：同一頁開在兩邊，寬 160 到 1,500 px、有沒有聲音、等資料、`poster`、`controlslist` 都比過截圖。寬 198 到 233 px 時 Chrome 放全螢幕按鈕的地方，這裡還是時間（3d 才有那個按鈕）。
- **WPT 納管多了 7 個檔案**：`video-controls-*` 5 個、`video-transparent-controls.html`、`the-label-element/clicking-interactive-content.html`（裡面 `<img usemap>` 的一項沒過）。跑 `css/css-backgrounds/`、所有用到 `<video>` 或 `<audio>` 的和 `the-label-element/`：662 個測試，沒有非預期的結果。
- **WPT 找到的一個錯**：控制列裡有定位的部分原本和外面的元素一起排先後，蓋在影片上的東西反而在它們下面（`video-controls-paint-order.html`、`video-controls-stacking.html`）。改成控制列自己是一個 stacking context，畫在影片的位置。
- **UA stylesheet 不能用 `+` 和 `~`**：有一條的話，頁面上每次改 class 或屬性都要往後看一個元素，`style` 的兩個測試因此沒過。時間軸改用自己的 class 認。
- **順便修的**：四邊顏色不同的圓角邊框，兩種顏色的交界在轉角裡面少了一塊（`paint` 的 `side_polygons`；轉圈的那個就是這樣畫的）。原本就有的錯，和控制列分開 commit，reftest 是 `backgrounds/r4-rounded-sides.html`。
- mutation test：弄壞 94 個地方，漏了 20 個。18 個補了測試，重跑都抓到；剩下 2 個是等價的（`docs/test-gaps.md`）。

**3c**

2026-12-25，同一台。

- `cargo test`：`dom` 562、`dom_api` 405、`style` 705、`style_resolver` 96，`shell` 的 `video_element` 7，全過；clippy、`cargo fmt --check` 和 `sanity.py` 的八項也是。
- **和 Chrome 152 比**：同一頁、同樣的滑鼠動作開在兩邊，截圖和事件都比過：3 秒沒動時淡出，動了就回來，離開影片馬上淡出，停在按鈕那一排不藏，暫停時一直都在；點一下和點兩下影片收到的 `play`、`pause`、`click`、`dblclick` 也一樣。
- **游標**：在整個瀏覽器裡用臨時的測試看過，最後一次動之後 2.55 秒沒有游標，再動就回來。
- **找到的錯**（都有測試）：很短的影片設了 `loop` 時，每次重來都當成跳到別處，控制列永遠不藏；播到一半換檔案時，新的檔案停著，控制列卻還藏著。
- **WPT**：`the-video-element/`、`media-elements/`、`the-audio-element/`、`css/CSS2/normal-flow/`、`html/rendering/replaced-elements/embedded-content/`、`the-label-element/`，271 個測試，沒有非預期的結果。
- mutation test：弄壞 81 個地方，漏了 19 個。3 個是多餘的檢查，拿掉了；14 個補了測試，連同改過的地方重跑都抓到；剩下 2 個是等價的（`docs/test-gaps.md`）。

**3d**

2026-12-25，同一台。

- `cargo test`：`dom` 566、`dom_api` 407、`style` 705、`style_resolver` 96，`shell` 的 `video_element` 7，全過；clippy、`cargo fmt --check` 和 `sanity.py` 的八項也是。
- **和 Chrome 152 比**：同一頁、同樣的動作開在兩邊：按按鈕進全螢幕，點兩下離開再進去，拿掉 `controls` 之後點影片播放、再點暫停，3 秒後，最後由網頁離開。每一步的截圖，和 `document.fullscreenElement`、有沒有在播、收到的事件都一樣。不准全螢幕的 `<iframe>`、`controlslist=nofullscreen`、寬 1,500 px 的也比過截圖。
- **時間估得寬了 1 px**：比 26 種寬度時發現，`0:00` 在 Chrome 估成 27 px，這裡是 28 px，所以剛好在那 1 px 的寬度藏得比 Chrome 早（`<audio>` 也是）。照 Chromium 的數字改了（冒號 3 px，斜線和空格一共 9 px），`<video>` 的 26 種和 Chrome 都一樣。窄於 118 px 的 `<audio>` 還是不同：Chrome 第一次排的時候把還沒顯示的按鈕當成 48 px，所以先收靜音。
- **WPT**：`fullscreen/`、`css/selectors/` 和 3c 那幾個目錄，485 個測試，沒有退步。
- mutation test：弄壞 70 個地方，漏了 12 個。1 個是多餘的檢查，拿掉了；10 個補了測試，重跑都抓到；剩下 1 個是等價的（`docs/test-gaps.md`）。

**3e**

2026-12-25，同一台。

- **真視窗找到的一個錯，已改**：影片在全螢幕時，頁面的捲軸還會出現在它上面，滾輪也還會捲底下的頁面。Chrome、Firefox、Safari 都不讓 viewport 在這時候捲（根元素自己進全螢幕的除外），現在一樣（`layout` 的 `document_boxes`，照 Firefox 的做法）。順便修了 `<body>` 自己進全螢幕時捲不動：它的 `overflow` 那時留給自己。和 Chrome 152 開同三頁比過，滾輪、script 的捲動都一樣；一個地方比 Chrome 好：`overflow` 寫在 `<body>` 上的頁面，影片進全螢幕再離開，Chrome 會跳回最上面，這裡留在原處。單獨 commit；弄壞 4 個地方都抓到。
- **WPT**：沒有新的可以收。用到 `controls`、`poster`、全螢幕而還沒納管的 49 個檔案試了一遍：沒過的是還沒做的功能（`<track>`、`loading=lazy`、`<embed>`、`:buffering`、`focusgroup`、Paint Timing……），會過的 8 個只是剛好（測的是 `loading=lazy`、`<track>` 或別的東西）。
- **整段**：`cargo test --workspace` 10,127 個過、1 個沒過（3 個 ignored），clippy、`cargo fmt --check`、八個 `sanity.py` 都過。WPT 跑 `fullscreen/`、`css-backgrounds/`、`the-select-element/`、`the-label-element/` 和所有納管的裡面用到 `<audio>` 或 `<video>` 的：1,021 個測試、8,233 項檢查，都和預期一樣（12 個停用）；reftest 170 個、情境 168 次都過。真視窗的 `video`、`video-controls`、`fullscreen` 過，截圖看過。改了捲動之後，`layout`、`paint`、`renderer`、`shell` 的測試、`fullscreen/`、`the-video-element/`、`css-overflow/`、`css-contain/`、`popovers/` 和這三份情境重跑過，沒有退步。
- **沒過的那 1 個是 `net` 的測試自己的問題**，和影片無關：`the_response_ends_once_its_body_has_come` 從收到 header 算伺服器等了多久，但是伺服器送出 header 就開始等，client 忙的時候晚一點才讀到，量到的就不到 150 ms（這次差 4 微秒）。改成從送出請求算，單獨 commit；把結束的時刻弄壞還是抓得到，重跑 60 次都過。
- 沒有跑 `test.py boundary`：這一段沒有動到 Browser 和 renderer 之間的東西。

**4a、4b**

2026-12-25，同一台。

- `cargo test`：`media` 488 個、`dom`、`dom_api`、`layout` 1,641 個、`dom_js` 1,086 個、`gfx`、`raster`、`canvas`、`protocol`、`viz` 615 個、`renderer` 430 個、`shell` 裡和影片、canvas 有關的 37 個都過。
- **轉一張要多久**（一條 thread，release）：720p 1.2 ms、1080p 2.7 ms，轉 90 度的 1080p 2.9 ms。
- **跨瀏覽器的測試**：`createImageBitmap-flipY.html`、`createImageBitmap-drawImage.html` 裡的 `<video>` 那幾項，machopo 和 Chrome、Edge、Firefox 一樣沒過（255，要的是 247：沒有把 BT.601 的三原色換成 sRGB 的），只有 Safari 過（wpt.fyi 2026-12-25 的結果），不改。
- mutation test：弄壞 68 個地方，第一次漏了 14 個。4 個是程式可以簡單一點（加法不會溢位，不用 `saturating_add`；四捨五入多加的一點拿掉），改了；8 個補了測試，和改過的地方一起重跑都抓到；剩下 2 個是等價的（`docs/test-gaps.md`）。

**4c**

2026-12-25，同一台。

- `cargo test`：`media` 490 個、`dom`、`dom_api`、`layout` 1,567 個、`dom_js` 1,078 個、`renderer` 431 個、`shell` 裡和影片、canvas、動畫有關的 64 個都過。
- **WPT**：`video-rvfc` 的 `idlharness.window.js`、`request-video-frame-callback.html`、`-dom`、`-parallel`、`-repeating` 五個檔案、30 項都過。
- **新的測試在很忙的機器上重複跑**（多開 30 個一直算的 process）：`shell` 和 `renderer` 的各 10 次都過。`shell` 的第一版會失敗，是測試的寫法不對：它用的跑法在頁面還沒說好時最多等 600 個 frame，而影片等下一張時，不接螢幕的瀏覽器不到 1 毫秒就做一個空的 frame。改成頁面自己回報結果的跑法，沒有這個上限。
- mutation test：弄壞 52 個地方，第一次漏了 7 個。6 個補了測試（循環的最後一張、同一個時刻的兩張、做完 frame 之後、已經出現的那一張從什麼時候起、只有聲音的檔案、frame 的間隔），都抓到；剩下 1 個是弄壞的方式沒有意義，換成「取消一個就不叫後面的」，也抓到。沒有等價的。
- **順便修了一個不穩定的測試**：`shell` 的 `transitions_and_animations` 在機器忙時會失敗，和影片無關。動畫從載入時開始、只有 50 毫秒，transition 晚兩個 frame 才開始，忙的時候動畫先結束，順序就反了。現在兩個從同一個 frame 開始。

**4d**

2026-12-25，同一台。

- `cargo test`：`media` 495 個、`dom`、`dom_api`、`layout` 1,567 個、`dom_js` 1,079 個、`renderer` 432 個、`dom_wasm` 98 個、`shell` 裡和影片、canvas、動畫有關的 65 個都過。
- **WPT**：`media-playback-quality/idlharness.window.js` 18 項都過。
- **一個 48 張的檔案用 16 倍速播**（每秒 384 張，螢幕每秒 60 次）：說有 48 張，沒有人看到 32 到 35 張；原速時 48 張都看到，0 張漏。
- 新的 `shell` 測試在很忙的機器上重複 15 次都過。
- mutation test：弄壞 33 個地方，第一次漏了 2 個，都補了測試，抓到。沒有等價的。

**4e**

2026-12-25，同一台。

- **每一張都抄到 canvas 上**：1080p 60 fps 的 H.264，不接螢幕，播 4 秒（240 張），在 `requestVideoFrameCallback()` 裡抄，和 Chrome 152（用 GPU）比。CPU 是所有 process 的，100% 是一個 CPU。影片自己都是 240 張全到，只有 Chrome 同時播三部時 720 張漏 67 張。

  | 網頁做的 | machopo 漏掉的 callback | CPU | Chrome 漏掉的 callback | CPU |
  | --- | ---: | ---: | ---: | ---: |
  | 只播 | — | 29% | — | 44% |
  | 整張抄到 1920×1080 | 0 | 78% | 12 | 55% |
  | 縮成 640×360 | 0 | 57% | 16 | 56% |
  | 切成 100 塊各抄一次 | 1 | 88% | 31 | 69% |
  | 抄到 8 個 640×360 | 0 | 100% | 0 | 58% |
  | 先 `createImageBitmap()` 再畫 | 0 | 88% | 2 | 56% |
  | 三部影片各縮成 640×360 | 0 | 178% | 160 | 123% |
  | 在 `requestAnimationFrame()` 裡抄整張 | 0 | 79% | 0 | 55% |
  | 縮成 640×360 再讀回像素 | 0 | 59% | 0 | 91% |
  | 整張讀回像素（下一項改之前） | 120 | 93% | | |
  | 整張讀回像素（改之後） | 0 | 86% | 43 | 115% |

  machopo 的 canvas 用 CPU 畫，所以抄整張比 Chrome 多用一點 CPU，但是跟得上，script 一次只等 0.01 到 0.04 毫秒（Chrome 0.3 到 1.2 毫秒）。
- **量到的一個慢的地方，已改**：`getImageData()` 每個像素各自查一次位置、用浮點數除一次 alpha，1080p 要 12 毫秒，所以每張都整張讀回來的網頁只有一半的張數。改成一列一列抄，不透明的不算，其他的用整數除（四捨五入的結果一樣）：連同前面的抄從 18 毫秒變成 5.4 毫秒，每張都跟得上。單獨 commit；弄壞 12 個地方，漏了 1 個，補了測試，抓到。
- **WPT**：`video-rvfc/` 有 3 個檔案停用（要 WebXR 或 WebRTC）。`canvas-createImageBitmap-video-resize.html` 沒過：`resizeQuality: "low"` 縮小時平均的像素比 `drawImage()` 多，原因寫在 `.ini` 裡。沒有收的：`pattern-from-video-cross-origin-taint` 的影片是 VP8；`createImageBitmap-*` 裡用到 `<video>` 的幾個等 `SVGImageElement` 等到逾時（影片的那幾項見上面 4a、4b）；`wide-gamut-canvas/` 的要 Display P3 和 10 bit。
- **長音檔多要一次的問題，已改**：RFC 0264 把先下載的量從 2 MiB 改成 10 秒之後，`browser` 的 `a_long_file_is_asked_for_again_as_it_is_played` 偶爾沒過（機器忙時 15 次有 4 次）。有兩個原因。一是真的多要了一次：前 2 MiB 到齊時播放器還沒說一秒多大，就把連線讓出去，之後才知道要 10 秒份；現在和 Chromium 一樣，等播放器說夠了才讓。二是測試的假設不成立了：10 秒份之後只剩 6 MiB，全塞得進 socket 的緩衝區，伺服器不會發現對方不要了；檔案改長。單獨 commit；很忙的機器上重複 20 次都過。弄壞 5 個地方，漏了 2 個：1 個是多餘的檢查，拿掉了，1 個補了測試，抓到。
- **硬體解的畫面給 script 的接點**（RFC 0265 的第 3 段接上）：弄壞 8 個地方都抓到。
- **兩個不穩定的測試**，都和影片無關，原因是機器忙：
  - `shell` 的 `a_draw_asks_for_a_frame` 數載入後畫了幾次，要求畫圖的計時器晚於載入那一次的更新。改成等畫完之後的那一次更新，不再數；把 canvas 要求更新的地方弄壞抓得到，很忙的機器上重複 20 次都過。單獨 commit。
  - WPT 的 `toBlob-cross-realm-callback-report-exception.html` 只給 25 毫秒（它自己寫著會不穩定），編 PNG 在別的 thread 上，忙的時候來不及。標成 known intermittent，原因寫在 `.ini` 裡。
- **整段**：`cargo test --workspace`、clippy、`cargo fmt --check`、八個 `sanity.py` 都過。WPT 跑納管的 canvas、`<audio>`、`<video>`、`video-rvfc/`、`media-playback-quality/`、`imagebitmap-renderingcontext/`、`animation-frames/`、`update-rendering/`：1,724 個測試、4,181 項檢查，都和預期一樣（4 個停用）；reftest 的 `canvas`、`video`、`images` 23 個、情境 168 次都過。真視窗的 `video`、`video-controls` 過，截圖看過。
- 沒有跑 `test.py boundary`：這一段沒有動到 Browser 和 renderer 之間的東西。

**macOS**

2026-12-25，`658e3a99`，MacBook Air（M4，macOS 26.7.3，內建的 60 Hz 螢幕，接電源）。

- **`cargo test --workspace`**：10,162 個過、0 個失敗、3 個照設計跳過。
- **WPT** 跑 `video-rvfc/`、`media-playback-quality/`、`the-video-element/`、`media-elements/`：150 個測試、567 項檢查，都和預期一樣（3 個停用）。
- **`bench.py video --files … --window`**：H.264 1080p 60 fps，`ffmpeg` 的 `testsrc2` 加 `sine`，`perf` profile。20 秒的（1,200 張）5 次、6 秒的（360 張）10 次，沒有人看到的都是 0 張，也沒有一張停得比該停的久一半以上。多跑 6 秒的是為了讓每次從螢幕更新的不同時刻開始。所以每一拍還是用收到的時刻，不改用 display link 的 `timestamp`；RFC 0261 用計時器量時偶爾頓一下的，這 15 次沒有出現。
- **`cpal` 漏算的延遲**（`kAudioStreamPropertyLatency`，設成輸出裝置時問系統的，48 kHz）。不 fork `cpal`。這是系統說的，沒有用麥克風量實際晚多少。

  | 輸出 | `cpal` 說的（buffer、safety offset、裝置的延遲） | 漏算的 |
  | --- | ---: | ---: |
  | 內建喇叭 | 12.9 ms | 11.6 ms |
  | HDMI（DELL G3223Q） | 19.2 ms | 0 |
  | AirPods Pro | 170.7 ms | 0 |

- **播到一半換輸出裝置，延遲跟著換**：直接讀 `cpal` 給 callback 的時間，內建喇叭 → AirPods → 內建喇叭 → AirPods，每次都在約 0.2 秒內從 12.9 變成 170.7 ms 或反過來。macOS 上是 `cpal` 自己跟著系統換，machopo 不重開輸出。
- **真的視窗裡看和聽 `about:demo` 的影片**（使用者）：數字和音同時、拖曳、改速度、循環、WebM、控制列和游標一起消失、點兩下進出全螢幕、捲走和切分頁再回來接著播、抄到 canvas 上的左右相反，都正常；除了下面寫的，離開全螢幕之後頁面會捲走。數字和音在內建喇叭、HDMI 和 AirPods Pro 上都聽起來同時，HDMI 和 AirPods 是播到一半換過去的。
- **真視窗的情境**：`video`、`video-controls`、`fullscreen` 過，截圖看過。`video-controls` 第一次沒過，找到下一項的錯，改了之後過。
- **真視窗找到的一個錯，已改**：影片離開全螢幕之後，頁面捲到別的地方，影片不在視窗裡。是 Fullscreen API 本來就有的錯，和 `<video>` 無關，不開視窗時進出全螢幕不改視窗的大小，所以看不到。
  - **原因**：離開時馬上還原進去之前的捲動位置（`dom_api` 的 `restore_scroll_if_exited`），那時視窗還是全螢幕的寬度，文字換行比較少、頁面比較短，同一個數字是別的地方；捲得到就當成還原好了，視窗縮回來時不會再還原一次。只有捲不到的時候才會等。
  - **改法**：進全螢幕時連視窗的大小一起記，離開後等視窗回到那個大小才還原。
  - **和 Chrome 152 比**，影片離視窗頂端多遠，進去之前 → 離開之後。Chrome 離開時不還原，只靠 scroll anchoring：

    | 頁面 | Chrome | machopo 改之前 | 改之後 |
    | --- | ---: | ---: | ---: |
    | `about:demo` | 192 → 192 px | 267 → −617 px | 267 → 267 px |
    | 影片在中間 | 192 → 192 px | 267 → −213 px | 267 → 267 px |
    | 影片在中間，`overflow-anchor: none` | 192 → 192 px | 267 → 267 px | 267 → 267 px |
    | 影片在頁面的最後 | 353 → 600 px | 504 → 504 px | 504 → 504 px |

  - 新的測試：`dom_js` 的 `a_viewport_is_scrolled_back_once_it_has_its_size_again`、`shell` 的 `the_page_is_where_it_was_once_the_window_is_back`（整個瀏覽器，視窗在離開之後才縮回來），改之前都沒過。弄壞 10 個地方都抓到。改了之後 `cargo test --workspace` 10,164 個過、0 個失敗、3 個跳過；WPT 的 `fullscreen/`、`the-video-element/` 116 個測試、255 項檢查，都和預期一樣（5 個停用）；clippy、`cargo fmt --check`、八個 `sanity.py` 都過。

**Windows**

2026-12-25，`43537b4b`，Windows 11（i9-13900K、RX 7900 XTX，螢幕 3840 × 2160、59.94 Hz）。影片由 CPU 解碼。

- **`cargo test --workspace`**：第一次 10,148 個過、1 個失敗、4 個照設計跳過。失敗的是 `shell` 的 `how_many_pictures_nobody_has_seen`，改了測試（下面）之後 10,149 個都過。
- **WPT** 跑 `video-rvfc/`、`media-playback-quality/`、`the-video-element/`、`media-elements/`：150 個測試、567 項檢查，都和預期一樣（3 個停用）。
- **真視窗的情境**：`video`、`video-controls`、`fullscreen` 過，截圖看過。
- **真的視窗裡看和聽 `about:demo` 的影片**（使用者）：數字和音同時、拖曳、改速度、循環、WebM、控制列和游標一起消失、點兩下進出全螢幕之後影片留在原位、捲走和切分頁再回來接著播、抄到 canvas 上的左右相反，都正常。
- **離開全螢幕之後影片留在原位**，另外用數字確認：真的視窗，`about:demo`，在影片上點兩下進去、再點兩下離開，兩次都是離頁面頂端 267 → 267 px。
- **`bench.py video --files … --window`**：上面 macOS 的那種影片，20 秒（1,200 張），`perf` profile，12 次。沒有人看到的中位數是 2 張，11 次是 1 到 3 張，1 次 7 張。螢幕每秒更新 59.94 次，影片每秒 60 張，20 秒本來就會少 1 到 2 張。7 張的那次在第 3 到 4 秒之間停了三下，最久 51 ms；之後 6 次沒有再出現，原因沒有查（量的時候瀏覽器和 Discord 開著）。
- **改了一個不穩定的測試**，程式沒有錯：`how_many_pictures_nobody_has_seen` 用 4 倍速播 2 秒的影片，半秒就播完。沒有人看到的張數，是 Viz 說畫了的兩張之間少掉的；機器很忙、半秒裡只畫了一張時就是 0。16 份同時跑，64 次有 1 次。改成還是 0 時再播一次，最多 20 次；16 份和 32 份同時跑，384 次都過，弄壞兩種算法也都抓到。

# RFC 0264 的進度：`<video>`

<!-- 設計理由寫在 README.md，支撐決定的量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-24
完成日期：2026-12-25（Linux：Fedora 45；macOS 26；Windows 11）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 MP4 播得出來：拆影像、解碼器的介面、對時、交給 Viz、`HTMLVideoElement`、靜音的自動播放 | ✅ | 2026-12-24 |
| 2 WebM，和省著用：VP9、沒有人看時不解碼、背景分頁裡暫停、量 1080p 60 fps | ✅ | 2026-12-25 |
| 3 控制列、`poster`、全螢幕 | ✅ | 2026-12-25 |
| 4 script 拿得到畫面：`drawImage`、`createPattern`、`createImageBitmap`、`requestVideoFrameCallback()`、`getVideoPlaybackQuality()` | ✅ | 2026-12-25 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 拆檔案 | MP4：兩條軌照檔案的順序、分段的、edit list、跳到任何位置、跳的時候讀多少、多長、大小和旋轉和色彩、哪些不支援 | `cargo test -p media --test it mp4_pictures` |
| | WebM：同上；索引只有聲音的或沒有、cluster 長短、旗標寫錯、一條軌晚開始 | `cargo test -p media --test it webm_pictures` |
| | 讀不到、被打斷、壞掉的檔案；Ogg 裡有影像的 | `cargo test -p media --test it -- broken_pictures ogg_with_pictures` |
| | `canPlayType()` 說播得了的都播得了；H.264 看 profile 和 level | `cargo test -p media --test it the_types_it_says_it_plays_it_plays`；`cargo test -p media --lib what_a_types_parameter_names`；`cargo test -p dom_api --test it can_play_type` |
| 下載 | 先下載 10 秒份；輪流讀兩個位置時每個部分只下載一次；這台電腦裡的大檔案一段一段要 | `cargo test -p media --test it -- download its_file_is_told`；`cargo test -p net --test it parts_of_a_file` |
| | 播放器說了一秒多大之後才讓出連線，不會放掉又馬上再要 | `cargo test -p renderer --lib a_connection_is_kept_till`；`cargo test -p browser --test it a_long_file_is_asked_for_again` |
| 解碼 | 照顯示的順序、內容和時間、清空、中途換大小、FFmpeg 開幾條 thread、壞的和不支援的分得開 | `cargo test -p media --test it video_decoder`；`cargo test -p media --lib -- video_frame larger_pictures` |
| | 給硬體解碼留的六件，用假的硬體解碼器 | `cargo test -p media --test it hardware` |
| | Linux 上放掉的記憶體還給系統 | `cargo test -p media_ffmpeg --test it memory` |
| 播放 | 每一刻看到的是那時聽到的那一張：播、暫停、拖曳、`loop`、改速度、聲音長短不一或沒有、檔案來得慢；解不過來時聲音不停；解碼器或螢幕隨時不見；任意的動作排在一起 | `cargo test -p media --test it player_video`；`cargo test -p media --lib -- video_renderer_algorithm h264` |
| | 沒有人看 10 秒後放掉解碼器，回來從最後一個 key frame 接；太遠的照樣解（真的等 10 秒，共約 20 秒） | `cargo test -p media --test it player_unwatched` |
| | 影音對得上：檔案裡同一刻的閃光和嗶聲，MP4 和 WebM，網頁在 Browser 的 process 或自己的 | `cargo test -p browser --test it a_flash_is_seen_as_its_beep_is_heard` |
| 到螢幕上 | 每張只複製一次、過去的讓出記憶體、GPU process 重開後再做一次、看不看得到、沒有螢幕時聲音照播 | `cargo test -p renderer --lib -- video_output media_player` |
| | 自己的一層、和頁面其他東西的先後、四個方向、被切掉時 | `cargo test -p paint --test it a_video`；`cargo test -p compositor --lib a_video_layer`；`cargo test -p renderer --lib what_shows_a_video_is_a_layer_of_its_page`；`python3 scripts/test.py reftest video` |
| | Wayland 上照螢幕真正的更新時刻挑圖 | `cargo test -p viz_platform --lib vsync`；`cargo test -p viz --lib -- viz_main video_streams display_scheduler`；真的視窗：`MACHOPO_WINDOW_TESTS=1 cargo test -p viz_platform --lib a_window_is_shown` |
| | 真的 `<video>` 播 1080p 60 fps，幾張沒有人看到、花多少 CPU | `python3 scripts/bench.py video --files 檔案… --window`；工具自己的測試：`python3 scripts/bench/video/video_test.py` |
| 元素和頁面 | 大小、比例、`object-fit`、`poster` 的大小、控制列的框、全螢幕時底下的頁面不能捲 | `cargo test -p layout --test it -- video poster fills_the_screen a_ratio_without_a_size` |
| | 事件和狀態、`resize`、靜音的自動播放、背景分頁裡暫停、`<source>` 載入到一半被拿掉、不被回收 | `cargo test -p dom --test it media`；`cargo test -p dom_js --test it media_elements` |
| | `poster`：載入、什麼時候顯示、什麼時候不見 | `cargo test -p dom --test it poster` |
| | 整個瀏覽器裡：看得到畫面、換下一個 `<source>`、看得到才自動播放、控制列、`poster` | `cargo test -p shell --test it video_element` |
| | 請求：`Sec-Fetch-Dest: video`、CSP 的 `media-src`、升級成 `https:`、不壓縮 | `cargo test -p renderer --lib a_media_elements_file_is_asked_for`；`cargo test -p net --test it -- mixed_content sound_and_pictures_ask_for_no_coding`；`cargo test -p site` |
| 控制列和全螢幕 | 有哪些、太窄時收進「⋮」、什麼時候藏、點一下和點兩下、鍵盤、進出全螢幕、沒有 `controls` 時 | `cargo test -p dom -- media_controls`；`cargo test -p dom_api --test it media_controls`；`cargo test -p style --test it a_videos_controls_out_of_sight`；`cargo test -p paint --test it videos_controls` |
| | 離開全螢幕之後頁面在原來的地方 | `cargo test -p dom_js --test it a_viewport_is_scrolled_back_once_it_has_its_size_again`；`cargo test -p shell --test it the_page_is_where_it_was_once_the_window_is_back` |
| script 拿畫面 | 拿到照時鐘該出現的那一張；轉成 RGBA 的顏色和方向；同一張只做一次；只在 GPU 上的只要一次 | `cargo test -p media --lib -- video_image one_on_the_gpu_is_copied_once`；`cargo test -p media --test it -- whoever_asks_has_the_picture_that_is_due a_picture_in_memory_is_an_image`；`cargo test -p raster --lib generated_pixels_are_made_once` |
| | 整個瀏覽器裡的 `drawImage`、`createPattern`、`createImageBitmap`；別的網站的影片讓 canvas 變成 tainted | `cargo test -p shell --test it a_canvas_draws_the_picture_of_a_video`；`cargo test -p dom_js --test it -- draw_a_video an_image_bitmap_of_a_video` |
| | `requestVideoFrameCallback()`：每張說一次、說的每一項、先後、取消；和同一次更新裡的 `drawImage` 是同一張 | `cargo test -p shell --test it script_is_told_of_the_pictures_of_a_video`；`cargo test -p dom_api --test it a_videos_callbacks`；`cargo test -p renderer --lib a_frame_has_one_picture` |
| | `getVideoPlaybackQuality()`：哪些算沒有出現 | `cargo test -p shell --test it how_many_pictures_nobody_has_seen`；`cargo test -p media --lib are_missing`；`cargo test -p media --lib are_not_missing`；`cargo test -p dom_js --test it how_many_pictures_there_were` |
| 整條路 | `about:demo` 的影片：自己播、捲走就停、拖曳、換 `object-fit` 和檔案、背景分頁、抄到 canvas；控制列藏起來、進出全螢幕、封面 | `python3 scripts/test.py scenarios video`（真的視窗加 `--window`） |
| | 上游的 WPT | `python3 scripts/test.py wpt html/semantics/embedded-content/media-elements html/semantics/embedded-content/the-video-element video-rvfc media-playback-quality html/canvas/element/video mixed-content fullscreen` |

## 做過的檢查

機器：Linux 是筆電（Ryzen AI 9 HX 370，24 條邏輯核心，Radeon 890M，Fedora 45，GNOME 的 Wayland，60 Hz）；macOS 是 MacBook Air（M4，macOS 26.7.3，內建的 60 Hz 螢幕）；Windows 是桌機（i9-13900K，RX 7900 XTX，Windows 11，3840 × 2160、59.94 Hz）。沒寫平台的是 Linux。影片都由 CPU 解碼。

**測試**

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace`（Linux，`5684c6cc`） | 10,170 個通過、0 個失敗、跳過 3 個 |
| `cargo test --workspace`（macOS，`293af5d9`） | 10,164 個通過、0 個失敗、跳過 3 個 |
| `cargo test --workspace`（Windows，`43537b4b`） | 10,149 個通過、0 個失敗、跳過 4 個；第一次有 1 個失敗，是測試的問題（見「不穩定的測試」） |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的各項、`protocol_overview.py --check` | 都過 |
| WPT：每一段跑納管的裡面用到 `<audio>`、`<video>` 的和改到的目錄；做完後再跑驗收表的那幾個，640 個測試、3,646 項檢查 | 照預期（20 個停用）。沒過的原因寫在各自的 `.ini` |
| WPT 的 `video-rvfc/`、`media-playback-quality/`、`the-video-element/`、`media-elements/`（macOS、Windows） | 150 個測試、567 項檢查，照預期（3 個停用） |
| reftest 170 個、情境 168 次 | 都過 |
| 真視窗的情境 `video`、`video-controls`、`fullscreen` | 三個平台都過，截圖看過 |
| `test.py boundary` 的 84 個情境和 `--explore 20` | 第 1 段跑過，照預期。之後的沒有動到 Browser 和 renderer 之間的東西，沒有再跑 |

- 納管的 WPT 多了約 190 個檔案。沒有納管的要 `<track>`、`loading=lazy`、`<embed>`、`SVGImageElement`、VP8、10 bit、Display P3、WebXR 或 WebRTC 這些 machopo 沒有的。
- 沒過、也不打算改的：`createImageBitmap-flipY.html` 和 `createImageBitmap-drawImage.html` 的 `<video>` 那幾項，Chrome、Edge、Firefox 一樣沒過，只有 Safari 過（wpt.fyi 2026-12-25 的結果）；`canvas-createImageBitmap-video-resize.html`，`resizeQuality: "low"` 縮小時平均的像素比 `drawImage()` 多。

**真的視窗裡看和聽**（使用者，macOS 和 Windows）

- `about:demo` 的影片：數字和音同時、拖曳、改速度、循環、WebM、控制列和游標一起消失、點兩下進出全螢幕、捲走和切分頁再回來接著播、抄到 canvas 上的左右相反，都正常。
- macOS 上數字和音在內建喇叭、HDMI 和 AirPods Pro 上都聽起來同時，HDMI 和 AirPods 是播到一半換過去的。

**1080p 60 fps 順不順**（`bench.py video --files … --window`，`perf` profile）

| 平台 | 檔案 | 次數 | 沒有人看到的，中位數（最多） |
| --- | --- | ---: | ---: |
| Linux | H.264 1080p，1,208 張 | 5 | 1（2） |
| | VP9 1080p，1,200 張 | 5 | 0（2） |
| | H.264 4K，976 張，檔案結尾自己少 4 張 | 5 | 6（7） |
| macOS | H.264 1080p，1,200 張和 360 張 | 5 和 10 | 0（0） |
| Windows | H.264 1080p，1,200 張 | 12 | 2（7） |

- Linux 上漏的是開頭最多 1 張，和 GNOME 自己跳過一次更新的時候。CPU（所有 process，100% 是一個核心）：1080p 37%（H.264）、41%（VP9），4K 78%。
- Windows 的螢幕每秒更新 59.94 次，20 秒本來就會少 1 到 2 張。漏 7 張的那次停了三下，最久 51 ms，之後 6 次沒有再出現，原因沒有查。
- macOS 上每一拍用收到的時刻就夠了，不用 display link 自己說的 `timestamp`；RFC 0261 用計時器量時偶爾頓一下的，沒有出現。

**影音對得上**：真的網頁播一個有閃光和嗶聲的檔案，畫面預定出現的時間和音效裝置播出嗶聲的時間差 0.04 ms；喇叭自己晚多少不在裡面。macOS 上 `cpal` 漏算的（`kAudioStreamPropertyLatency`，問系統的）：內建喇叭 11.6 ms，HDMI（DELL G3223Q）和 AirPods Pro 都是 0。播到一半換輸出裝置，延遲約 0.2 秒內跟著換。

**拆得對不對**

- MP4 和 `ffprobe`（9.0.3）逐包比：WPT 的 65 個，和 `ffmpeg` 重新包成的 91 個（索引在前、在後、分段的各種寫法、剪過的、轉過的）。內容、時間、長度、是不是 key frame 都一樣，差的都查過，照標準是我們的對：FFmpeg 不顯示 edit list 從中間開始的那一張，也不顯示沒有長度的最後一張；分段的檔案裡時間差是負的時，它把全部往後推兩張。
- WebM 和 MP4 裡的 VP9：32 個檔案，一樣，長度差不到 0.67 ms。
- 每個檔案跳到 40 到 440 個位置，都從該有的 key frame 開始。
- 沒有索引的分段檔只能猜多長：30.1 秒的影片猜成 62.8 秒（開頭複雜得多），6 秒的 6.4 秒。

**效能**

| 什麼 | 結果 |
| --- | --- |
| 一般的檔案、網路比影片快 | 1 個請求 |
| 影像全部放在聲音前面的 65.6 MB（要在兩個地方來回），播 20 秒：3、8、30 Mbps，來回 200 ms | 5 個請求，停 3.6、0、0 秒（只留一個位置時 762、649、350 個，停 144、108、45 秒） |
| 放掉解碼器省下的：20 部停著的 1080p；4 部 4K | 835 → 40 MB；1,343 → 41 MB |
| 回來時趕 300 張（最多要趕的） | 1080p 0.46 到 0.71 秒，4K 0.86 到 0.91 秒 |
| 轉一張成 RGBA（一條 thread） | 720p 1.2 ms、1080p 2.7 ms，轉 90 度的 1080p 2.9 ms |

每一張都抄到 canvas 上（1080p 60 fps 的 H.264，headless，4 秒 240 張，在 `requestVideoFrameCallback()` 裡抄），和 Chrome 152（用 GPU）比：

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
| 整張讀回像素 | 0 | 86% | 43 | 115% |

machopo 的 canvas 用 CPU 畫，所以抄整張比 Chrome 多用一點 CPU，但是跟得上，script 一次只等 0.01 到 0.04 ms（Chrome 0.3 到 1.2 ms）。

**和 Chrome 152 比樣子和行為**：同一頁、同樣的動作開在兩邊，比截圖和事件。控制列寬 160 到 1,500 px（26 種寬度藏哪些都一樣）、什麼時候藏、點一下和點兩下、進出全螢幕、不准全螢幕的 `<iframe>`、`controlslist`、`poster`。不一樣的寫在 `docs/limitations.md`。

**找到、改掉的**（留下對之後有用的）

- **換解碼器時會少幾張**：舊的已經收下後面的 key frame，前面的畫面還沒交出來。要從最後一個時間已經到了的 key frame 接（`README.md` 的「解碼」）。
- **Wayland 說「可以畫了」的時刻不是螢幕更新的時刻**：通知在更新之後 1 到 16 ms 來，每次不一樣，圖片的時間剛好落在邊上時一次漏 24 到 30 張。改用 `wp_presentation` 回報的時刻。驅動說的可能比通知晚不到 1 ms，不能當成別的時鐘丟掉。
- **網頁自己記著「藏起來時在不在播」**：分頁到背景時要等它的 `visibilitychange` 跑完才暫停（「沒有人看的時候」）。
- **`getImageData()` 很慢**：每個像素各自查位置、用浮點數除 alpha，每張都整張讀回來的網頁只有一半的張數。改成一列一列抄，連同前面的抄從 18 ms 變成 5.4 ms。
- **離開全螢幕之後頁面捲到別的地方**（macOS 的真視窗找到的，Fullscreen API 本來就有）：還原捲動位置時視窗還沒縮回來，同一個數字是別的地方。改成連視窗的大小一起記，回到那個大小才還原。影片離視窗頂端多遠，進去之前 → 離開之後：

  | | 改之前 | 改之後 | Chrome |
  | --- | ---: | ---: | ---: |
  | macOS，`about:demo` | 267 → −617 px | 267 → 267 px | 192 → 192 px |
  | macOS，影片在頁面的最後 | 504 → 504 px | 504 → 504 px | 353 → 600 px |
  | Windows，`about:demo`，2 次 | — | 267 → 267 px | — |
  | Linux（放大 1.33 倍），`about:demo`，影片在視窗中間、頂端、底端，共 5 次 | — | 每次都和之前一樣 | — |

- **原本就有的**：影片在全螢幕時底下的頁面還能捲；四邊顏色不同的圓角邊框在轉角少一塊；replaced element 只有比例、沒有大小時沒有撐滿寬度（`<iframe>` 也是）；`<source>` 載入到一半被拿掉時沒有收到 `error`。

**不穩定的測試**，都找到原因、改好了：

- `media` 的亂數測試（一串任意的動作之後看是不是那一張）跑了 91,000 個種子，找到 6 個播放流程的錯，都改了。第一次跑時沒有設記憶體的上限，把整台機器的用完了。
- `browser` 的 `a_long_file_is_asked_for_again_as_it_is_played`：真的多要了一次（前 2 MiB 到齊時還不知道 10 秒份是多少，就把連線讓出去），測試的檔案也太短。都改了，很忙時重複 20 次都過。
- `shell` 的 headless 迴圈把影片叫醒它的那次當成「30 秒沒有動靜」；`a_draw_asks_for_a_frame` 數畫了幾次；`transitions_and_animations` 的兩個動畫不是從同一個 frame 開始；`how_many_pictures_nobody_has_seen` 在很忙的機器上半秒只畫一張，就沒有漏掉的（Windows 上 64 次有 1 次，改成再播一次，384 次都過）。
- `net` 的 `the_response_ends_once_its_body_has_come` 從收到 header 算伺服器等了多久，改成從送出請求算。
- WPT 的 `toBlob-cross-realm-callback-report-exception.html` 只等 25 ms，標成 known intermittent。

**mutation test**

最後除了等價的和測不到的（`docs/test-gaps.md`）都抓得到。第一次沒抓到的，多半補了測試；弄壞的是多餘的程式時，把那段程式拿掉。

| 弄壞的 | 條數 | 第一次漏的 |
| --- | ---: | ---: |
| 拆 MP4 和 WebM、下載 | 335 | 至少 14（第 1 段的沒有記數，補了 17 個測試） |
| 解碼器、播放流程、沒有人看的時候 | 324 | 72 |
| 交給 Viz、螢幕更新的時刻 | 41 | 1 |
| 元素、版面、請求、自動播放、`poster` | 232 | 37 |
| 控制列、全螢幕 | 259 | 51 |
| script 拿畫面、`getImageData()` | 173 | 24 |

**沒有試的**

- 比 60 Hz 快的螢幕，和同時接著更新頻率不同的兩個螢幕。
- 同時超過三部真的 `<video>`（更多部的只量過解碼器，`details.md` 的「同時很多部」）。
- Linux 上沒有人用眼睛和耳朵看過，只有自動測試、量測和截圖。
- 其他的藍牙和 HDMI 裝置漏算多少延遲。

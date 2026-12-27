# RFC 0274 的進度：H.264 和 AAC 用系統的解碼器

<!-- 設計理由寫在 README.md，支撐決定的查證和量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-27
完成日期：2026-12-27（macOS 26、M4；Windows 11，RX 7900 XTX；Fedora 45，Radeon 890M。各平台自己的段落在自己的電腦上跑過；之後改到的，macOS 在 2026-12-28 補跑過，Windows 上沒有再跑，見「沒有試的」）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a macOS 的 AAC：`media_platform`，接進 `media` 和 renderer 的 sandbox | ✅ | 2026-12-27 |
| 1b macOS 的 H.264：小影片也交給 VideoToolbox，硬體不行時用它的軟體解碼器 | ✅ | 2026-12-27 |
| 1c `canPlayType()` 照有沒有解碼器回答 | ✅ | 2026-12-27 |
| 1d macOS 的 machopo 不再用 FFmpeg 的 H.264 | ✅ | 2026-12-27 |
| 2 Windows，動手之前：三個原型（AAC、只用 CPU 的 H.264、用顯示卡的 H.264） | ✅ 位置和做法定了（「已決定的事項」第 4、10、11 條） | 2026-12-27 |
| 2a Windows 的 AAC：`media_platform` 的 Media Foundation，接進 `media` 和 renderer 的 sandbox | ✅ | 2026-12-27 |
| 2b Windows 的 H.264，用 CPU：`media_platform` 的 Media Foundation，接進 `media` 和 renderer 的 sandbox | ✅ | 2026-12-27 |
| 2c Windows 的 H.264，用顯示卡：Media Foundation 配 D3D11，接進 `viz` | ✅ | 2026-12-27 |
| 3 Linux，動手之前：系統的 `libavcodec` 的原型 | ✅ 由誰解、放在哪裡都定了（「已決定的事項」第 13 到 15 條） | 2026-12-27 |
| 3a Linux 的 AAC，和用 CPU 解的 H.264：系統的 `libavcodec`，接進 `media` 和 renderer 的 sandbox | ✅ | 2026-12-27 |
| 3b Linux 的 H.264，用顯示卡：系統的 `libavcodec` 配 VA-API，接進 `viz` | ✅ | 2026-12-27 |
| 4 收尾：`grempreg` 只編 VP9 和 Opus，測試不再靠它的 H.264 和 AAC；換到 `machopo-v9.1-5` | ✅ | 2026-12-27 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| macOS 的 AAC | LC、HE-AAC 兩版和 FFmpeg 解出來的一樣（LC 裡只說是雜音的部分除外） | `cargo test -p media_platform`，`decode.rs` |
| | 3 到 8 個聲道，每個在對的位置 | 同上，`channels.rs` |
| | 檔案沒說自己是 HE-AAC 時看得出來，5.1 的也是 | 同上，`a_packet_shows_what_it_is` |
| | 改壞的封包：是錯誤，或一樣長、都是有限的數的聲音；之後照樣解 | 同上，`bad_data.rs` |
| | 解碼器只寫它該寫的那麼多 | 同上，`nothing_is_written_but_what_was_said` |
| | MP4、`.aac` 裡的 AAC 播得了，拖曳、開頭和結尾要丟掉的都和以前一樣 | `cargo test -p media` |
| | 在 renderer 的 sandbox 裡解得了，sandbox 的設定沒有改 | `cargo test -p shell --test it a_sound_is_decoded_in_the_sandbox` |
| Windows 的 AAC | LC、HE-AAC 兩版和 FFmpeg 解出來的一樣（LC 裡只說是雜音的部分除外） | `cargo test -p media_platform`，`decode.rs` |
| | 3 到 6 個聲道，每個在對的位置；取樣率低的 LC 不會被當成 HE-AAC | 同上，`channels.rs` |
| | 聲音是哪一包的、結尾、拖曳；壞封包之後像沒有壞過，或像從那裡重新開始 | 同上，`late.rs` |
| | 改壞的封包：是錯誤，或一樣長、不太大聲的聲音 | 同上，`bad_data.rs` |
| | 解碼器只寫它說的那麼多 | 同上，`nothing_is_written_but_what_is_said` |
| | 晚一包的聲音不會變成靜音，也不會在還有後續時就收尾；換設定時前一種的最後一段不漏 | `cargo test -p media --lib late_sound`、`sound_may_come_a_packet_late` |
| | MP4、`.aac` 裡的 AAC 播得了，拖曳、開頭和結尾要丟掉的都和以前一樣 | `cargo test -p media` |
| | 在 renderer 的 sandbox 裡解得了，sandbox 的設定沒有改 | `cargo test -p shell --test it a_sound_is_decoded_in_the_sandbox` |
| macOS 的 H.264，不用硬體 | 每一張和 FFmpeg 解的逐 byte 相同：從頭、從中間的 key frame、留著 8 張、中途換大小和範圍、前幾張不顯示、32 部同時解；小的、裁切的、交錯的也是 | `cargo test -p viz --lib by_the_systems_software` |
| | 改壞的封包都有回答，不卡住 | `cargo test -p viz --lib video_toolbox_video_decoder` |
| | 真的沒有用到硬體 | `cargo test -p viz_platform the_systems_software_uses_no_hardware` |
| | 和硬體的分開算：名額、卡住、顯示卡出過錯、Browser 說不要用顯示卡 | `cargo test -p viz --lib video_decoders`、`viz_main` |
| | player 照順序試，換的時候一張不少 | `cargo test -p media --test it whoever_is_next` |
| | 網頁上看到的和 renderer 自己解的一樣，GPU process 沒了之後接著播 | `cargo test -p browser --test it video_element` |
| | 在 GPU process 的 sandbox 裡解得了 | `cargo test -p shell --test it the_systems_software_decodes_a_video` |
| | 裁切後不滿 16 的；一份檔案有好幾組參數時，每張照自己說的那一組 | `cargo test -p viz --lib by_the_systems_software`、`h264_stream`，`cargo test -p media_base h264` |
| macOS 的 H.264，GPU process 沒了 | player 等新的、從上一個 key frame 接著解、一張不少；聲音照放；連著第 3 次是錯誤，解出一張就重新算；不會再有時馬上是錯誤；自己解得了的不等 | `cargo test -p media --test it player_waits` |
| | 隨便什麼時候沒了、又來了，同時在拖曳、暫停，最後的畫面都對 | `cargo test -p media --test it comes_through` |
| | renderer 這一側：新的通道接上時叫醒等的人，沒有人會來時也是；剛死、還沒聽說的那一個不算 | `cargo test -p renderer --lib video_decoder` |
| | 整條路：GPU process 沒了、換新的，網頁上接著播；每次都弄掉它的影片、沒有新的會來，都是 `MediaError` | `cargo test -p browser --test it gpu_process` |
| macOS 的 H.264，用硬體 | 64 × 64 起的，和以前收的，都和 FFmpeg 解的一樣 | 手動，要顯示卡：`docs/testing.md` 的「測試的種類」裡顯示卡的解碼器那一列 |
| Windows 的 H.264，用 CPU | 每一張和 FFmpeg 解的逐 byte 相同：1 條和 3 條 thread、小的、裁切的、交錯的、黑白的、中途換大小、重新開始、留著畫面 | `cargo test -p media_platform`，`h264.rs` |
| | 畫面是哪一包的；有了就給，最多壓著兩張；太小、太大、別種的都說不行 | 同上 |
| | 改壞的封包：是錯誤，或完整的畫面 | 同上，`nothing_comes_of_broken_packets_but_pictures_or_an_error` |
| | 解碼器只寫那張畫面那麼多，空間不夠時不寫 | 同上，`nothing_is_written_but_the_picture`、`nothing_is_written_where_there_is_no_room` |
| | 播放流程拿到的（時間、大小、比例、顏色、裁切）和 FFmpeg 的一樣；不顯示的不出現；沒有畫面的封包是錯誤 | `cargo test -p media --test it video_decoder` |
| | 逐包讀參數的那一份，macOS 和 Windows 的規則各自照自己的 | `cargo test -p media_base h264_stream`、`cargo test -p viz --lib h264_stream` |
| | 在 renderer 的 sandbox 裡解得了，sandbox 的設定沒有改 | `cargo test -p shell --test it a_video_is_decoded_by_the_system_in_the_sandbox` |
| Windows 的 H.264，用顯示卡 | 每張複製到 Viz 的 device 也打得開的 texture，每個 byte 都對；還有人在看的不會被蓋掉，解碼器放掉之後也在 | `cargo test -p media_platform --lib d3d11`（CPU 的 device） |
| | 不是畫面的 texture、太大的、別張顯示卡的不收；不解影片的 device 會報錯、不卡住 | 同上 |
| | 換了一組參數就換一個解碼器：前一個先收完、交出去、放掉，才建下一個 | `cargo test -p viz --lib h264_pictures`（假的解碼器；Linux 用同一段） |
| | 沒有那個 device 時說沒有，有的時候最多 8 個；那個 device 壞了之後不再給任何東西 | `cargo test -p viz --lib d3d_video`、`loses_its_own` |
| | 像素、時間、大小和色彩都和 CPU 解的一樣；換大小、從中間開始、8 個同時 | 手動，一次一個：`cargo test -p viz --lib by_the_gpu -- --ignored` 的四個有 H.264 的 |
| | 真的 `machopo`，解碼在 sandbox 裡的 GPU process | 手動：`cargo test -p shell --test it accelerated_video -- --ignored` |
| Linux 的 AAC | LC、HE-AAC 兩版和 `ffmpeg` 解出來的一樣；取樣率、聲道、開頭和結尾要丟掉的都和以前一樣 | `cargo test -p media_ffmpeg`、`cargo test -p media` |
| Linux 的 H.264，用 CPU | 每一張和 FFmpeg 解的一樣（OpenH264 解有 B-frame 的，平均差不到 0.25 / 255） | `cargo test -p media_ffmpeg`，`system_h264.rs`；`cargo test -p media --test it video_decoder` |
| | 中途換大小、換參數，拖曳，結尾：留著的都交出來，之前的不再出現 | `cargo test -p media --test it video_decoder` |
| | 改壞的封包：是錯誤，或完整的畫面；交出去的之後不變 | `cargo test -p media_ffmpeg broken_packets` |
| Linux 的 H.264，用顯示卡 | 建解碼器、選格式、檢查畫面，一直到驅動之前；壞的、太大的封包在驅動看到之前就是錯誤 | `cargo test -p media_ffmpeg --lib system::vaapi` |
| | 像素、時間、大小和色彩都和 CPU 解的一樣；換大小、從中間開始、32 個同時 | 手動，一次一個：`cargo test -p viz --lib by_the_gpu -- --ignored`，四個大版本各一次 |
| | 驅動或系統的 `libavcodec` 沒有 H.264 時，一開始就說沒有 | 同上，用 Fedora 沒有 H.264 的那兩份 |
| | 真的 `machopo`，解碼在 sandbox 裡的 GPU process | 手動：`cargo test -p shell --test it accelerated_video -- --ignored`、`python3 scripts/test.py players --gpu-decode` |
| Linux 的兩種 | 在 renderer 的 sandbox 裡解得了，sandbox 的設定沒有改 | `cargo test -p shell --test it renderer_sandbox` |
| | 沒裝 `libavcodec` 時網頁問得到播不了，VP9 照播 | `cargo test -p shell --test it without_the_systems_ffmpeg` |
| | 四個大版本都能用 | 手動，換版本用 `LD_LIBRARY_PATH`（下面的「每一版系統的 `libavcodec`」） |
| 執行檔裡沒有 FFmpeg 的 H.264 和 AAC | 連結的 FFmpeg 找不到這兩種解碼器 | `cargo test -p media_ffmpeg --lib it_has_no_decoder`；`grempreg` 的 `machopo/smoke.rs` |
| | 每個平台自己的 H.264 解碼器和存下來的畫面比，不用另一個 H.264 解碼器 | `cargo test -p media_ffmpeg --test it system_h264`、`cargo test -p media --test it decoder`、`cargo test -p viz --lib decoded` |
| 網頁問播不播得了 | 22 種寫法，各在三種情形（都有、沒有 AAC、沒有 H.264）下的回答 | `cargo test -p media --lib mime` |
| | `canPlayType()`、`<source type>`、`isTypeSupported()`、`addSourceBuffer()`、`changeType()` 都照 host 說的，每次重新問 | `cargo test -p dom_api --test it decoders` |
| | 自己的和 GPU process 的合起來；GPU process 換新的途中照樣算有，退回 Browser 的 process 就沒有 | `cargo test -p renderer --lib decoder`、`cargo test -p protocol --lib frame_sink_channel` |
| | 真的 `machopo`：有 GPU process、`--in-process-gpu`、`--single-process` 時的回答 | `cargo test -p shell --test it what_can_be_played` |

## 做過的檢查

都是 2026-12-27。macOS 26（M4）、Windows 11（build 26300，RX 7900 XTX）、Fedora 45（Radeon 890M，Mesa 26.3.2）。

**測試**（每一段最後的程式）

| 哪一段 | 跑了什麼 | 結果 |
| --- | --- | --- |
| 1，macOS | `cargo test --workspace` | 10,609 個通過；失敗的 21 個是測試自己的問題（「找到的問題」），改好之後重跑那幾個 crate 都過 |
| | `test.py scenarios`，和真的視窗的 4 份影音情境 | 都過 |
| | `test.py wpt`，影音的兩個目錄和其他用到 MP4 的 13 個 | 只有 3 項和預期不同，都是和影片無關的 `css/css-overflow`，這份之前的執行檔也一樣 |
| 2，Windows | `cargo test --workspace` | 10,691 個通過，1 個失敗：`gl_angle` 的 `a_draw_beyond_the_buffers_end_sees_nothing_of_anothers`，是 RFC 0273 的，動手之前就這樣；那份做完時在同一台上過了 |
| 3，Linux | `cargo test --workspace` | 10,720 個通過，1 個失敗：OpenH264 只能從 IDR 開始（「找到的問題」），改了那個測試之後 `browser` 和 `media_ffmpeg` 重跑都過 |
| 4，Linux，接到 `main` 後面，用 `machopo-v9.1-5` | `cargo test --workspace` | 10,714 個通過，13 個略過，沒有失敗 |
| | `test.py media_ffmpeg fuzz --minutes 1`，兩個 fuzzer | 都過；找到的輸入再用平常的那一份跑一次也過 |
| | `media`、`media_ffmpeg`、`media_base`、`media_platform`、`viz`、`viz_platform`、`gl_angle` 給 macOS、Windows 編的部分（`cargo clippy --target`，連測試） | 都過 |
| 三個平台，各在自己那一段 | `test.py players`（不用顯示卡解） | 21 種都過 |
| | `test.py wpt html/semantics/embedded-content/media-elements media-source` | 1,411 項都和預期一樣，其中 1 項標成偶爾失敗（「找到的問題」） |
| 每一段 | `cargo clippy --workspace --all-targets`、`cargo fmt --check`、`sanity.py` 的八項 | 都過 |

macOS 的那一段另外跑過 `test.py browser fuzz --minutes 1`，五個都沒有失敗。

**每一版系統的 `libavcodec`**（從發行版的套件拆出來，不安裝；細節在 `details.md` 的「系統的 `libavcodec`：每個版本」）

第 4 段的 `media_ffmpeg`（91 個）和 `media`（675 個），用 Fedora 預設的（OpenH264）、FFmpeg 6.1.1、7.1.5、8.0.1、9.0.3 各跑一次，都過。`browser` 和 `shell` 有影片、聲音、sandbox 的用完整的 9.0.3 另外跑一次，也都過；只有 OpenH264 時，比對畫面的那一個會跳過 H.264。

**在顯示卡上跑的**（手動，一次一個）

| 平台 | `viz` 的 `by_the_gpu` | `shell` 的 `accelerated_video` | `test.py players --gpu-decode` |
| --- | --- | --- | --- |
| macOS（第 1 段） | 4 個都過，和 `video_toolbox_video_decoder` 的 3 個 | 過 | 21 種都過，都由顯示卡解 |
| Windows（第 2 段，經過電腦的主人同意，每次之後都看影片引擎和系統的事件記錄，沒有出錯） | 有 H.264 的 4 個都過：8 個 H.264 同時，之後 32 個 VP9 同時 | 過 | 21 種都過，20 種由顯示卡解；`videojs-live` 播的是 320×180，本來就由 CPU 解 |
| Linux（第 3 段用 FFmpeg 6.1.1、7.1.5、8.0.1、9.0.3 各一次；第 4 段用 9.0.3） | 8 個都過，每個 byte 都和 CPU 解的一樣 | 過 | 21 種都過，都由顯示卡解 |

- Fedora 自己的 `libavcodec` 和它沒有 H.264 的驅動：H.264 跳過，VP9 照過。
- 真的 `machopo` 播到一半時結束它的 GPU process（macOS，7 個不同的時刻）：都接著播到完，畫面停 94 到 99 ms（系統用 CPU 解的；平常最長的間隔 37 ms）。
- Windows 上啟動 6 次，沒有影片：每次都在降權之前開好解 H.264 的 device，41 到 44 ms。
- 進 sandbox 之後解 HE-AACv2 的 macOS renderer，連到的系統服務和沒有解碼的一樣（在 `renderer-sandbox-probe` 裡攔下 `xpc` 和 `bootstrap` 的呼叫看的）。

**執行檔和 release 裡真的沒有**

- `machopo-v9.1-5`（fork 的 commit `a7fa2edc26`）：下載下來的四份（三個平台和 fuzzer 用的）解碼器只有 `ff_vp9_decoder` 和 `ff_opus_decoder`，沒有 `h264` 或 `aac` 的 object；用顯示卡的只有 VP9 的。Linux 的壓縮檔從 2.18 MB 變成 1.43 MB。
- machopo 的執行檔（release，Linux）：和這兩種有關的符號只剩 `ff_h264_profiles`、`ff_aac_profiles`、`ff_hevc_profiles`，是 profile 名稱的表。
- `master` 上 12 月 23 日之後和 VP9 有關的三個修正沒有帶進來，`release/9.1` 也還沒有：`df5b32256b`（換解碼器之前等 VA-API 的最後一張）只有用多條執行緒時才需要，我們交給顯示卡的只用一條；`bc3004a256`（解完之後回報的格式是舊的）我們不看那個值，倒回去一定從關鍵畫面開始；`ff2139650f` 是我們沒用的選項。

**mutation test**：466 條。沒抓到的都補了測試、拿掉多餘的程式，或記在 `docs/test-gaps.md`（等價的、要真的顯示卡或特別的影片才看得出來的）。

| 哪裡 | 條數 | 第一次沒抓到、後來補上的 |
| --- | ---: | --- |
| macOS 的 AAC（`media_platform`、`media`、`shell`） | 56 | 聲音突然開始的樣本 `starts.packets`；一包裡播哪一段 |
| macOS 的 H.264，連同 GPU process 沒了時接著播 | 100 | 中途的參數照硬體的規則看；大小一樣、號碼不同的兩組參數；剛要等時通道就來了；哪一種錯誤說給 player |
| `canPlayType()` 那一整條 | 27 | 都抓到 |
| Windows 的 AAC | 57 | 取樣率低的 LC（樣本 `slow.packets`）；太大聲的值；換設定 |
| Windows 的 H.264，用 CPU | 71 | 不滿 16 的大小；沒寫滿的畫面；重新開始之後不出現之前的畫面 |
| Windows 的 H.264，用顯示卡 | 33 | 都抓到。叫解碼器的順序沒有弄壞來試：弄壞了可能要重新開機 |
| Linux 的 AAC 和用 CPU 解的 H.264 | 60 | 不照編碼器的名字丟掉開頭；晚一點才說的錯誤；最後一包剛好換大小 |
| Linux 的 H.264，用顯示卡 | 24 | 驅動不會 H.264 也說有；遇到壞的東西繼續解 |
| 收尾之後的 `media_ffmpeg`、`media`、`viz` | 38 | VP9 的色彩和範圍照影片寫的（`vp9s_colors_are_its_streams`；以前由 H.264 的測試守著） |

**找到的問題**

macOS：

- **系統的 `AudioFileStream` 在 sandbox 裡用不了**：原本用它看封包是不是 HE-AAC，原型裡可以，真的 renderer 裡它要連的服務被擋下。`a_sound_is_decoded_in_the_sandbox` 抓到的，改成自己看封包（`details.md` 的「從封包看出是不是 HE-AAC」）。
- **同樣的 AAC 封包解兩次，不一定每個 bit 相同**：最後一位的捨入跟著呼叫時堆疊的位置變。測試改成差 0.00001 以內。
- **全範圍的 H.264 整張的值都錯**：系統的軟體解碼器不看影片自己寫的範圍，要在格式的描述裡說（`details.md` 的「VideoToolbox 的軟體解碼器」）。
- **裁切後不滿 16 的，系統不是不會解，是不會裁**：拿掉參數裡的裁切就好。
- **剛死的 GPU process 會被當成好幾次**：renderer 的 IO thread 還沒聽說它沒了時，馬上又送到同一條斷掉的通道，三次一下子就用完。現在送不出去的那條通道不再試，等下一條。
- **沒有視窗的情境播不了 H.264**：執行器的 renderer 是測試的 process 裡的 thread，GPU process 卻是分開的，真的 machopo 沒有這種組合。改成 renderer 也是自己的 process。
- `dom_api` 和 `dom_js` 的 21 個測試只問這個 process 有哪些解碼器：改成由測試的 host 說兩種都有。跑整個 workspace 才看到，因為程式沒有改到這兩個 crate。
- **影片比以前晚約 55 ms 開始**：多半是系統建一個解碼器的時間。所以 WPT 的 `mediasource-getvideoplaybackquality.html` 偶爾失敗（22 次有 2 次）：播完的時刻剛好碰上每 250 ms 一次的 `timeupdate`。行為照規格，標成已知偶爾失敗。

Windows：

- **解碼前要先把輸出的 buffer 說成是空的**（`SetCurrentLength(0)`）：不然 AAC 解碼器說「還沒有東西」，什麼聲音都沒有。
- **取樣率低的 LC 差點沒有人顧**：24,000 Hz 以下的，解碼器打開時先說自己是兩倍的取樣率，解了第一包才改回來。
- **AAC 封包剛好 65,536 個 byte 時系統的解碼器一直不回來**：上限改成 8,192，規格裡 6 個聲道最多 4,608。
- **壞掉的 AAC 封包，聲音會算到隔壁那一包**：再單獨解一次確認。
- **剛好最大的 H.264 差點播不了**：解碼器要的空間比它寫的多（每個 pixel 2 個 byte，只寫 1.5 個）。
- **沒有畫面的 H.264 封包它不說**：自己看出來，當成錯誤。壞封包之後緊接著的那一張有時算成壞封包的時間：早一點出現，看不出來，沒有處理。
- **原型讓影片引擎當掉過兩次**，都要重新開機，都是 Media Foundation 配 D3D12：一次是換大小前沒有先收完，一次是弄壞的封包，那時保護都在。所以改用 D3D11（`details.md` 的「Media Foundation 的 H.264，用顯示卡，D3D11」）。

Linux：

- **OpenH264 中途換大小時，留著的幾張會不見**，FFmpeg 7.1 的又沒有 `flush`：換大小和拖曳時都換一個解碼器。
- **OpenH264 只能從 IDR 開始**：open GOP 的檔案拖曳之後可能變成播放錯誤。外面改不了，記在 `docs/limitations.md`，`media_ffmpeg` 有一個測試看著。
- **Fedora 有一個空殼的 OpenH264**，載入得了，什麼都解不了：有沒有 H.264，要真的開一次才知道。
- **FFmpeg 看到 AAC 說自己是 `libfaac` 做的，會多丟 1,024 個 sample**：要丟多少由我們自己算，所以叫它不要丟。
- **9.1 之前的 FFmpeg 補空缺時會告訴驅動錯的順序**，從中間的 key 開始時後面的畫面都是壞的：改成 key 之前的畫面也給它（`details.md` 的「系統的 `libavcodec` 用顯示卡解」）。
- `viz` 裡代替顯示卡的 H.264 解碼器沒有測試比對過畫面：補了 `a_stand_in_decodes_what_the_tracks_have`。
- `scripts/fuzz_runner_test.py` 還在找四個 fuzzer：它不在 `cargo test` 裡，CI 才跑。

**不穩定的測試**（都是這份之前就有的，程式沒有錯，機器很忙時才出現）

- `blob_storage` 的 `reader_item_streams_slices_composites_errors_and_releases_lease_before_closed_by`：讀完最後一段就檢查租約放掉了沒，背景的讀取工作還差一步才放。要改成等它（同一個檔案的 `wait_dropped`）。
- `shell` 的 `event_loop::a_parser_parses_on_while_responses_keep_coming`：單獨跑 5 秒，CPU 被搶到五倍時 23 秒，那一次超過 30 秒的期限。

## 沒有試的

- **macOS 和 Windows，最後的程式**：使用者 2026-12-27 決定不等這兩台，直接收尾（「已決定的事項」第 16 條）。它們自己的那一段在自己的電腦上跑過，之後改到的只查過編得過：
  - FFmpeg 換成 `machopo-v9.1-5`。
  - 測試的標準答案換成存好的畫面（`.pictures`），代替顯示卡的解碼器換成系統的；`media` 的測試在 macOS 上改用 VP9 的檔案。
  - `media` 的 `platform_video_decoder` 拆成每個平台一個檔案；逐包讀參數的程式搬到 `media_base`（macOS 也用）。
  - Windows 換一組參數就換解碼器的那一段搬到 `h264_pictures.rs`，和 Linux 共用。
  - `shell` 的 `renderer_sandbox_macos.rs`、`renderer_sandbox_windows.rs` 改用共用的樣本：在 Linux 上連編都編不了，只用眼睛對過。

  要補跑時，下面的都應該過：`cargo test --workspace`；`python3 scripts/test.py media_ffmpeg fuzz`；用顯示卡的，一次一個、沒有別的影片在播的時候，`cargo test -p viz --lib by_the_gpu -- --ignored --test-threads=1`、`cargo test -p shell --test it accelerated_video -- --ignored`。

  **macOS 補跑過了**（2026-12-28，M4，macOS 26.7.3，在 RFC 0275 的 branch 上），都過：`cargo test --workspace` 10,689 項，0 失敗；`media_ffmpeg fuzz --minutes 1`，VP9 約 8 萬次、Opus 約 32 萬次；`by_the_gpu` 5 個，32 個解碼器同時的那個也是；`accelerated_video` 1 個。Windows 還沒有。
- **別的顯示卡**：Windows 上的 NVIDIA 和 Intel（正式發布前各試一次），Linux 上的 Intel 和別張 AMD，Intel 的 Mac。
- **別的系統版本**：macOS 26 和 Windows 11 以外的，沒有 Media Foundation 的 N 版，試過的四個之外的 Linux 發行版。
- 播好幾個小時、Viz 自己畫得很重時；在視窗裡用耳朵聽；只有 2 到 4 個核心的電腦（Windows 用 CPU 解的比以前多用 1.5 到 2 倍）。
- 改壞的 H.264 用 Windows 正式的程式在顯示卡上解：驅動可能因此出錯，只有原型試過。
- macOS 上兩個 field 分開編的交錯影片（PAFF），和真的有好幾組參數的影片檔（用自己組的參數試過）。

# RFC 0274 的進度：H.264 和 AAC 用系統的解碼器

<!-- 設計理由寫在 README.md，支撐決定的查證和量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-27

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
| 4a 收尾，Linux：`grempreg` 只編 VP9 和 Opus，測試不再靠它的 H.264 和 AAC；換到 `machopo-v9.1-5` | ✅ | 2026-12-27 |
| 4b 收尾，Windows 和 macOS 上跑一次（「做過的檢查」的「4：收尾」） | | |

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
| | 四個大版本都能用 | 手動，換版本用 `LD_LIBRARY_PATH`（下面「3a」） |
| 執行檔裡沒有 FFmpeg 的 H.264 和 AAC | 連結的 FFmpeg 找不到這兩種解碼器 | `cargo test -p media_ffmpeg --lib it_has_no_decoder`；`grempreg` 的 `machopo/smoke.rs` |
| | 每個平台自己的 H.264 解碼器和存下來的畫面比，不用另一個 H.264 解碼器 | `cargo test -p media_ffmpeg --test it system_h264`、`cargo test -p media --test it decoder`、`cargo test -p viz --lib decoded` |
| 網頁問播不播得了 | 22 種寫法，各在三種情形（都有、沒有 AAC、沒有 H.264）下的回答 | `cargo test -p media --lib mime` |
| | `canPlayType()`、`<source type>`、`isTypeSupported()`、`addSourceBuffer()`、`changeType()` 都照 host 說的，每次重新問 | `cargo test -p dom_api --test it decoders` |
| | 自己的和 GPU process 的合起來；GPU process 換新的途中照樣算有，退回 Browser 的 process 就沒有 | `cargo test -p renderer --lib decoder`、`cargo test -p protocol --lib frame_sink_channel` |
| | 真的 `machopo`：有 GPU process、`--in-process-gpu`、`--single-process` 時的回答 | `cargo test -p shell --test it what_can_be_played` |

## 做過的檢查

### 1a：macOS 的 AAC

2026-12-27，macOS 26、M4。

**測試**（最後的程式）

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test -p media_platform` | 單元 6 個、整合 13 個，都過 |
| `cargo test -p media` | 單元 240 個（新的 4 個）、整合 414 個，都過 |
| `cargo test -p shell --test it renderer_sandbox` | 15 個（新的 1 個），都過 |
| `python3 scripts/test.py players` | 21 種都過，裡面的聲音多半是 AAC |
| `media` 和 `media_platform` 給其他平台編的部分：把 `macos` 的條件暫時換掉，跑 clippy 和 AAC 的測試 | 都過。沒有在 Linux 和 Windows 上跑 |
| `cargo clippy`（三個 crate，連測試）、`cargo fmt --check`、`sanity.py` 的七項 | 都過 |

`cargo test --workspace` 等第 1 段做完再跑。

**mutation test**：56 條，加上一條編不過的（空間說小了，編譯時就擋下）。

| 在哪裡 | 幾條 | 沒抓到的 |
| --- | --- | --- |
| `media_platform`：呼叫解碼器、聲道的順序、從封包看出 HE-AAC | 39 | 第一次 6 條沒抓到。補了樣本 `starts.packets`（聲音突然開始）和一個測試；兩條是多餘的檢查，拿掉；兩條是等價的（`docs/test-gaps.md` 的「等價、不用處理的 mutation」） |
| `media`：設定怎麼變成解碼器要的、一包裡播哪一段 | 16 | 第一次 7 條沒抓到，補了 4 個測試之後都抓到 |
| `shell`：進 sandbox 之前載入 | 1 | 抓到：`a_sound_is_decoded_in_the_sandbox` |

**找到的問題**

- **系統的 `AudioFileStream` 在 sandbox 裡用不了**：原本用它看封包是不是 HE-AAC，原型裡可以，真的 renderer 裡它要連的服務被擋下，HE-AAC 就播不了。是 `a_sound_is_decoded_in_the_sandbox` 抓到的，改成自己看封包（`details.md` 的「從封包看出是不是 HE-AAC」）。
- **同樣的封包解兩次，不一定每個 bit 相同**：最後一位的捨入跟著呼叫時堆疊的位置變，最多約 0.0000003。`media` 原本要求兩次一模一樣的測試，AAC 的改成差 0.00001 以內。
- **系統的解碼器不看要幾個 frame**，照那一種的長度寫。`soundness.md` 的 A6 原本寫成照要求的，是 mutation test 看出來的；空間本來就給到最大，沒有寫出去。

**手動確認**

- 進 sandbox 之後解 HE-AACv2 的 renderer，連到的系統服務和沒有解碼的一樣：`com.apple.logd` 和 `com.apple.system.notification_center`，都是 `sandbox_init` 自己連的（在 `renderer-sandbox-probe` 裡攔下 `xpc` 和 `bootstrap` 的呼叫看的）。

**沒有試的**

- macOS 26 以外的版本，和 Intel 的 Mac。
- 在視窗裡用耳朵聽。

### 1b：macOS 的 H.264

2026-12-27，macOS 26、M4。

**測試**（最後的程式）

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test`，改到的七個 crate（`protocol`、`viz_platform`、`viz`、`media`、`renderer`、`browser`、`shell`） | 3,895 個過，10 個是要手動跑的。第一次有 1 個失敗：`protocol` 查上限的測試自己畫了一份訊息，少了新的 `by`；補上，並加查 `by` 不在範圍內時不收，重跑過 |
| `python3 scripts/test.py players`（不用顯示卡，所以 H.264 是系統用 CPU 解的） | 21 個都過 |
| `ASAN_OPTIONS=symbolize=0 python3 scripts/test.py browser fuzz --minutes 1 --side-by-side`，從空的語料開始 | 五個都沒有失敗，各跑 1.4 萬到 14.6 萬次 |
| 其他平台的規則：把 `macos` 的執行期判斷暫時關掉，跑 `protocol`、`renderer`、`viz` 和影片有關的 | 都過。沒有在 Linux 和 Windows 上編過 |
| `cargo clippy`（七個 crate，連測試）、`cargo fmt --check`、`sanity.py` 的八項 | 都過 |

**在顯示卡上跑的**（手動，一次一個）

| 跑了什麼 | 結果 |
| --- | --- |
| `viz` 的 `by_the_gpu`：和 FFmpeg 解的逐點比，換成另一部接著解，從 key 之後才開始顯示 | 3 個都過。裡面有全範圍的，所以格式的描述多說範圍之後硬體照樣對 |
| 同一個檔案的 `the_gpu_decodes_small_pictures`（新的）：178 × 146，和下限的 64 × 64 | 過 |
| `viz` 的 `video_toolbox_video_decoder`：壞掉的封包、VP9 不是 key 就換大小 | 3 個都過 |
| `shell` 的 `a_video_looks_the_same_whatever_decodes_it`：真的 `machopo`，GPU process 在 sandbox 裡 | 過。第一次視窗的比對失敗，是測試的錯：兩次各開一個伺服器，網址列的 port 不同；改成共用一個 |
| `python3 scripts/test.py players --gpu-decode` | 21 個都過，影片都是顯示卡解的 |

**mutation test**：35 條，最後都抓到（一條是一直重試、卡住）。

| 在哪裡 | 幾條 | 沒抓到的 |
| --- | --- | --- |
| `protocol`：誰收多大的 | 6 | |
| `viz`：兩種解碼器分開算、格式的描述、丟掉太晚的 | 20 | 第一次 2 條沒抓到：一條是那次沒有跑到 `h264_stream` 的測試，加跑就抓到；另一條（中途的參數照硬體的規則看）補了一個測試 |
| `renderer`、`media`：依序試 | 8 | |
| `shell`：真的 `machopo` 有沒有接上 | 1 | |

沒有跑「軟體的改成用硬體」這種：跑起來會用顯示卡解碼。

**找到的問題**

- **全範圍的 H.264 整張的值都錯**：系統的軟體解碼器不看影片自己寫的範圍，要在格式的描述裡說（`details.md` 的「VideoToolbox 的軟體解碼器」）。是 `it_decodes_what_this_programs_does` 抓到的。

**沒有試的**

- 硬體的 32 部同時解（`by_the_gpu` 的 `as_many_decoders_as_there_may_be_decode_at_once`）：以前 32 部同時解用光過記憶體。這次沒有改到那一段；系統的軟體解碼器的同一個測試平常就跑。
- 兩個 field 分開編的交錯影片（PAFF）。
- `<video>` 裡的耗電；macOS 26 以外的版本，和 Intel 的 Mac。

### 1c：網頁問播不播得了

2026-12-27，macOS 26、M4。FFmpeg 還有兩種，所以網頁現在看到的回答和以前一樣，1d 之後才會不同。

**測試**（最後的程式）

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test`，改到的七個 crate（`media`、`media_ffmpeg`、`protocol`、`dom`、`dom_api`、`renderer`、`shell`），和用到它們的 `dom_js`、`dom_wasm`、`layout`、`browser` | 都過。沒有跑要用顯示卡的 2 個 |
| 暫時讓 FFmpeg 說自己沒有 H.264，跑 `shell` 的 `what_can_be_played_goes_by_where_it_is_decoded` | 過：有 GPU process 時播得了，`--in-process-gpu` 和 `--single-process` 時播不了 |
| `python3 scripts/test.py wpt html/semantics/embedded-content/media-elements media-source` | 1,411 項都和預期一樣 |
| `python3 scripts/test.py players` | 21 個都過 |
| `ASAN_OPTIONS=symbolize=0 python3 scripts/test.py media_ffmpeg fuzz --minutes 1 --side-by-side` | 四個都沒有失敗，各跑 11 萬到 42 萬次 |
| `cargo clippy`（改到的七個 crate，連測試）、`cargo fmt --check`、`sanity.py` 的八項 | 都過 |

**mutation test**：27 條，都抓到。

| 在哪裡 | 幾條 |
| --- | --- |
| `media`：哪種寫法要哪個解碼器、這個 process 有哪些 | 11 |
| `media_ffmpeg`：FFmpeg 有沒有 | 2 |
| `dom`、`dom_api`：每個問的地方都照 host 說的 | 4 |
| `renderer`、`protocol`：GPU process 的算不算 | 8 |
| `renderer`：真的接上了沒有（engine 問的是這個，沒有 GPU process 時不當成還在等） | 2 |

最後 2 條要在「FFmpeg 說自己沒有 H.264」的程式上跑才看得出來：現在自己的 FFmpeg 都有，接錯了回答也一樣。1d 之後平常的測試就抓得到。

**沒有試的**

- 沒有 AAC 解碼器的 macOS（系統的載入失敗）：真的 `machopo` 裡做不出來，只有各段自己的測試。
- Linux 和 Windows 上沒有編過。

### 1d：macOS 不再用 FFmpeg 的 H.264

2026-12-27，macOS 26、M4。

**測試**（最後的程式）

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 10,609 個通過；失敗的 21 個是測試自己的問題（下面），改好之後重跑那幾個 crate（`dom_api`、`dom_js`、`renderer`、`viz`、`browser`）都過 |
| `cargo test -p media --test it player_waits`，同時 10 份、重複 5 次 | 都過 |
| `python3 scripts/test.py wpt html/semantics/embedded-content/media-elements media-source` | 1,411 項都和預期一樣，其中 1 項標成偶爾失敗（下面） |
| `python3 scripts/test.py wpt`，清單裡其他用到 MP4 的 13 個目錄 | 1,013 項，3 項和預期不同，都是和影片無關的 `css/css-overflow/text-overflow-012`、`020`、`022`：這份 RFC 之前的執行檔也一樣 |
| `python3 scripts/test.py reftest video/v1-pictures` | 8 項都過 |
| `python3 scripts/test.py scenarios` | 169 次都過。第一次有 5 次失敗（下面） |
| `python3 scripts/test.py scenarios --window video media-source audio`（真的視窗） | 4 份都過 |
| `python3 scripts/test.py players` | 21 個都過 |
| 真的 `machopo` 播到一半時結束它的 GPU process，在 7 個不同的時刻 | 都接著播到完，畫面停 94 到 99 ms（系統用 CPU 解的；平常最長的間隔 37 ms） |
| `ASAN_OPTIONS=symbolize=0 python3 scripts/test.py browser fuzz --minutes 1 --side-by-side` | 五個都沒有失敗，各跑 2 萬到 14 萬次 |
| `cargo clippy --workspace --all-targets`、`cargo fmt --check`、`sanity.py` 的八項 | 都過 |

**在顯示卡上跑的**（手動，一次一個；沒有跑 32 部同時解）

| 跑了什麼 | 結果 |
| --- | --- |
| `viz` 的 `by_the_gpu`（4 個）和 `video_toolbox_video_decoder`（3 個） | 都過，和 FFmpeg 解的逐 byte 相同 |
| `shell` 的 `a_video_looks_the_same_whatever_decodes_it` | 過 |
| `python3 scripts/test.py players --gpu-decode` | 21 個都過，影片都是顯示卡解的 |

**mutation test**：65 條。第一次 11 條沒抓到，補了測試之後剩 1 條，是等價的。

| 在哪裡 | 幾條 | 沒抓到的 |
| --- | --- | --- |
| `viz` 的 `h264_stream`、`media_base` 的 `h264`、`protocol`：哪一組參數、拿掉裁切、誰收多大的 | 31 | 1 條：兩組參數大小一樣、號碼不同時也要換解碼器 |
| `media`：player 等、換、放棄 | 14 | 2 條：自己解得了時還去試新的 process；等的時候一直重問（畫面都對，只是白用 CPU，改成數問了幾次） |
| `renderer`：等通道、錯誤是哪一種、對 player 說什麼 | 14 | 6 條：剛要等時通道就來了；太大的訊息不是 process 沒了；先發生的那個原因才算；說給 player 的是哪一種；硬體的不說一定行；大小超過時不說行 |
| 接線：新的通道接上、不會再有時叫醒；macOS 不用 FFmpeg 的 | 3 | 2 條叫醒的：換 GPU process 時，每部影片（不在頁面上的也是）都要重新送畫面，順便就再試了一次，從網頁看不出來。新的通道接上那一條改在 `gpu_to_renderer_fuzz.rs` 直接看，抓得到；不會再有那一條一定跟著同樣的事，是等價的（`docs/test-gaps.md`） |
| `shell`：情境的 renderer 是不是照說的那樣啟動 | 3 | |

**找到的問題**

- **沒有視窗的情境播不了 H.264**（`video`、`video-controls`、`media-source`，1d commit 之後才跑到）：執行器的 renderer 是測試的 process 裡的 thread，GPU process 卻是分開的，machopo 自己不會有這種組合，那裡的 renderer 也拿不到 GPU process 的解碼器。改成 renderer 也是自己的 process，和視窗一樣；頁面和情境都沒有改。真的 `machopo` 沒有這個問題。
- **剛死的 GPU process 會被當成好幾次**：renderer 的 IO thread 還沒聽說它沒了時，馬上再建一個解碼器，又送到同一條斷掉的通道，三次一下子就用完。現在送不出去的那條通道不再試，等下一條。是寫 `a_video_goes_on_with_the_next_gpu_process` 時想到的。
- **裁切後不滿 16 的，系統不是不會解，是不會裁**：拿掉參數裡的裁切就好，原本打算寫成限制。
- **一份檔案有好幾組參數時**，原本只要不一樣就說不行（之前後面有 FFmpeg）。現在照每張畫面指的那一組。
- `dom_api` 和 `dom_js` 的測試（`canPlayType()`、`MediaSource`，21 個）只問這個 process 有哪些解碼器，macOS 上就失敗了：改成由測試的 host 說兩種都有，和真的瀏覽器一樣。跑整個 workspace 才看到，因為程式沒有改到這兩個 crate。
- **影片比以前晚約 55 ms 開始**：同一支 6.5 秒的小影片，能播的時間從約 13 ms 變成約 67 ms，多半是系統建一個解碼器的時間（`details.md`）。所以 WPT 的 `mediasource-getvideoplaybackquality.html` 偶爾失敗（22 次有 2 次，之前的執行檔 15 次都過）：播完的時刻剛好碰上每 250 ms 一次的 `timeupdate`，兩次事件在同一個 0.1 ms。行為照規格，標成已知偶爾失敗。
- 兩個新的測試寫錯：以為一開始播聲音就會馬上出來（畫面還沒好時聲音會等）、以為暫停時一定還要再解（夠了就不解）。機器忙的時候才卡住，改成等得到的條件，同時跑 10 份、重複 5 次都過。
- 編到一半停掉 `rustc`，會弄壞增量編譯的暫存，之後連結時少符號：刪掉那一份暫存重編就好，不是程式的錯。

**測試影片換掉的**：在自己的 process 裡解的測試改用 VP9 的檔案（每一點都和原來的一樣），H.264 的留給有 GPU process 的測試。

**沒有試的**

- Linux 和 Windows 上沒有編過；改到的 `media`、`renderer`、`viz` 三個平台都用。
- 用顯示卡解時，GPU process 當掉後畫面停多久。
- 改過的情境執行器在 Linux 上（每天的 CI 在那裡跑情境）。
- 真的有好幾組參數的影片檔：手邊沒有，用自己組的參數試的。

**限制**：沒有 GPU process 就播不了、同時最多 64 部、參數寫壞的播不了，寫在 `docs/limitations.md`。

### 2：Windows，動手之前

2026-12-27，Windows 11（build 26300），RX 7900 XTX。

**第 1 段的 branch 在 Windows 上**（`d9d41fcf`）

- `cargo test --workspace`：10,613 個通過，1 個失敗，12 個略過。失敗的是 `gl_angle` 的 `a_draw_beyond_the_buffers_end_sees_nothing_of_anothers`（`GL_CONTEXT_LOST`，單獨跑 3 次都一樣），是 RFC 0273 的，這份沒有動到，記在那邊。
- `test.py scenarios` 169 次都過；`cargo fmt --check`、clippy 和 `sanity.py` 都過。
- Linux 編不過：`crates/browser/tests/it/gpu_process.rs` 只有 Linux 才編的一段少了參數。改了，還沒有在 Linux 上編過。

**原型**（`prototype/windows/`；結果在 `details.md` 的「Media Foundation 的 AAC」和「Media Foundation 的 H.264，只用 CPU」）

- 兩個都沒有碰顯示卡：沒有給解碼器 device，process 裡也沒有載入顯示卡的 DLL。
- 查過的疑點：
  - 3 到 6 個聲道的 AAC 整段比起來差很多，分段看只有第一段不同。
  - 兩部左邊、上面有裁切的 H.264，每次解出來不完全一樣：先把輸出的空間填滿固定的值，看到它只寫裁切後那麼大的一塊，其餘沒有寫。
  - 一部多個 slice 的 H.264 改壞之後，十幾次裡有一次差 199 個 byte。都在兩個 slice 的交界，差一點點，是它自己平行處理的先後，不是記憶體裡留下的東西。
- 用顯示卡解的，D3D12（`mfgpu --api=12`，當時叫 `mf12`，經過電腦的主人同意）：跑了 57 次，一次一個，56 次之後影片引擎都是好的，最後一次換大小時當掉（12:36，`LiveKernelEvent` 141）：原型漏了 Ladybird 換大小前先收完的那一步，當掉之後對照它的程式才發現。重新開機、補上之後，再經過同意跑了 15 次，10,500 張，換大小 374 次，全部正常，事件記錄沒有新的（12:42 之後的三筆是重開機之前 12:40 那次的報告，重開機後才送出）。
  - 中途以為順序錯了，是原型自己把最後幾張交錯了，改好就對。
  - 同一天再經過同意，試好幾個解碼器同時（`--many`）：12 次，2 到 32 個，換大小 495 次，每次之後影片引擎都是好的，事件記錄沒有新的。比過的 31,140 張都和 CPU 解的相同。
  - 弄壞的封包，也經過同意：影片引擎又當掉一次（15:34，`LiveKernelEvent` 141），重新開機才好。那時保護都在。
  - 沒叫 `MFStartup` 會卡住：一開始只解 5 張看不出來，以為是偶爾才有；改成 60 張、兩種交錯各跑 10 次才確定。
- 用顯示卡解的，D3D11（`mfgpu --api=11`，經過電腦的主人同意，16:46 到 16:52）：35 次，一次一個，每次之後影片引擎都是好的，事件記錄沒有新的。完整的影片比過 15,480 張，都和 CPU 解的相同，換大小約 550 次。弄壞的封包 3,651 個，沒有當掉。
  - 弄壞的影片裡有幾張和預期的不同：同一串封包改給 CPU 解就對，所以不是比的方法錯。還沒有查完。

### 2a：Windows 的 AAC

2026-12-27，Windows 11（build 26300）。不碰顯示卡。

**測試**（最後的程式）

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace`（顯示卡解碼的照平常略過） | 10,633 個通過，1 個失敗，12 個略過。失敗的是 `gl_angle` 的那一個，動手之前就這樣（上面） |
| 其中 `media_platform` | 單元 4 個、整合 18 個；整合的連跑 30 次都過 |
| 其中 `media` | 單元 247 個（新的 6 個）、整合 425 個 |
| `python3 scripts/test.py players`（不用顯示卡解） | 21 個都過，裡面的聲音多半是 AAC |
| `python3 scripts/test.py wpt html/semantics/embedded-content/media-elements media-source` | 1,411 項都和預期一樣 |
| `python3 scripts/test.py scenarios video video-controls media-source audio` | 7 次都過 |
| 用 `ffmpeg` 做的 LC，8,000 到 48,000 Hz、一個和兩個聲道，14 種 | 都看成 LC，長度和響度都對 |
| `cargo clippy --workspace --all-targets`、`cargo fmt --check`、`sanity.py` 的八項 | 都過 |
| `media_platform` 和 `media` 給 macOS、Linux 編的部分（`cargo clippy --target`，連測試） | 都過。沒有在那裡跑 |

**mutation test**：57 條。6 條是等價的，2 條改寫之後就沒有了，其他的最後都抓到（其中兩條是卡住：封包太長時系統的解碼器不回來）。

| 在哪裡 | 幾條 | 沒抓到的 |
| --- | --- | --- |
| `media_platform`：呼叫解碼器、晚的那一包、壞封包、是哪一種 | 32 | 第一次 11 條沒抓到：兩條補了樣本 `slow.packets`（取樣率低的 LC）；一條補了檢查（太大聲的值）；兩條是多餘的，改寫後就沒有了；六條是等價的（`docs/test-gaps.md` 的「等價、不用處理的 mutation」） |
| `media`：什麼時候說後面沒有了、換設定、靜音、哪一段要播 | 24 | 第一次 2 條沒抓到：一條補了測試，另一條是那次沒有跑整合測試，加跑就抓到 |
| `shell`：降權之前載入 | 1 | 抓到：`a_sound_is_decoded_in_the_sandbox` |

**找到的問題**

- **解碼前要先把輸出的 buffer 說成是空的**（`SetCurrentLength(0)`）：不然它說「還沒有東西」，什麼聲音都沒有。
- **取樣率低的 LC 差點沒有人顧**：24,000 Hz 以下的，解碼器打開時先說自己是兩倍的取樣率，解了第一包才改回來。程式有照著改，但是沒有測試，是 mutation test 看出來的。
- **封包的上限原本太高**：設成 65,536 個 byte，剛好那麼長的會讓系統的解碼器一直不回來。改成 8,192，規格裡 6 個聲道最多 4,608。也是 mutation test 看出來的。
- **壞掉的封包，聲音會算到隔壁那一包**：叫它吐出留著的那一段時，那可能是壞封包後面那一包的。改成再單獨解一次確認。

**沒有試的**

- Windows 11 以外的版本，和沒有 Media Foundation 的 N 版。
- 在視窗裡用耳朵聽。
- 在 macOS 和 Linux 上跑。`media` 的播放流程多了「晚一包」的部分，那兩個平台也走得到，但是它們的解碼器不留東西。

### 2b：Windows 的 H.264，用 CPU

2026-12-27，Windows 11（build 26300）。不碰顯示卡。

**測試**（最後的程式）

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace`（顯示卡解碼的照平常略過） | 10,673 個通過，1 個失敗，12 個略過。失敗的是 `gl_angle` 的那一個，動手之前就這樣（上面） |
| 其中 `media_platform` | 單元 8 個、整合 29 個 |
| 其中 `media` | 單元 251 個、整合 429 個 |
| `python3 scripts/test.py players`（不用顯示卡解） | 21 個都過，裡面的影像多半是 H.264 |
| `python3 scripts/test.py wpt html/semantics/embedded-content/media-elements media-source` | 1,411 項都和預期一樣 |
| `python3 scripts/test.py scenarios video video-controls media-source audio` | 7 次都過 |
| `cargo clippy --workspace --all-targets`、`cargo fmt --check`、`sanity.py` 的八項 | 都過 |
| `viz`、`media_base`、`media_platform`、`media` 給 macOS、Linux 編的部分（`cargo clippy --target`，連測試） | 都過。沒有在那裡跑 |

**mutation test**：71 條。8 條是等價的，其他的最後都抓到。

| 在哪裡 | 幾條 | 沒抓到的 |
| --- | --- | --- |
| `media_base`：逐包讀參數、Annex B | 9 | 都抓到 |
| `media_platform`：呼叫解碼器、畫面的記憶體 | 26 | 第一次 7 條：兩條補了測試（不滿 16 的大小、沒寫滿的畫面）；五條是等價的（`docs/test-gaps.md` 的「等價、不用處理的 mutation」） |
| `media`：哪些收、畫面是哪一包的、重新開始、裁切 | 30 | 第一次 5 條：兩條補了測試（重新開始之後不出現之前的畫面，或要靠之前的才解得出來的）；三條是等價的 |
| `viz`：VideoToolbox 的規則 | 5 | 第一次 1 條，是改得太少：下限 16 改成 15，但是寬高只會是雙數。改成 14 就抓到 |
| `shell`：降權之前載入 | 1 | 抓到：`a_video_is_decoded_by_the_system_in_the_sandbox` |

**找到的問題**

- **剛好最大的影片差點播不了**：解碼器要的空間比它寫的多（每個 pixel 2 個 byte，只寫 1.5 個），照寫的大小當上限就被拒絕。
- **沒有畫面的封包它不說**：自己看出來，當成錯誤，和 FFmpeg 一樣。
- **壞封包之後，緊接著的那一張有時算成第一個壞封包的時間**：一點都沒解出來的壞封包，它當成還沒開始，下一張就接在那個時間上。再後面的都對；壞的連著超過 64 個時少那一張。沒有處理：那一張早一點出現，看不出來。
- **裁切放錯位置，只有要 NV12 時才會**：原型用的是 NV12，所以以為一定要先拿掉裁切。是 mutation test 看出來的：不拿掉也抓不到，查了才知道 I420 是對的。照樣拿掉（`details.md`）。

**沒有試的**

- Windows 11 以外的版本，和沒有 Media Foundation 的 N 版。
- 真的網站上的影片，和只有 2 到 4 個核心的電腦（多花的 CPU 在那裡比較有感覺）。
- 在 macOS 和 Linux 上跑。macOS 逐包讀參數的程式搬到了 `media_base`，規則沒有改；下次在 macOS 上跑 `cargo test -p viz --lib by_the_systems_software` 確認。

### 2c：Windows 的 H.264，用顯示卡

2026-12-27，Windows 11（build 26300）、RX 7900 XTX。

**測試**（最後的程式，不碰影片引擎）

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace`（顯示卡解碼的照平常略過） | 10,691 個通過，1 個失敗，12 個略過。失敗的是 `gl_angle` 的那一個，動手之前就這樣（上面） |
| 其中 `media_platform` | 單元 16 個（新的 8 個）、整合 29 個 |
| `python3 scripts/test.py wpt html/semantics/embedded-content/media-elements media-source` | 1,411 項都和預期一樣 |
| `python3 scripts/test.py scenarios video media-source audio` | 7 次都過 |
| 真的 `machopo` 啟動 6 次，沒有影片 | 每次都在降權之前開好解 H.264 的 device，41 到 44 ms，之後照常進 sandbox |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項 | 都過 |
| `viz`、`media_base`、`media_platform` 給 macOS、Linux 編的部分（`cargo clippy --target`，連測試） | 都過。沒有在那裡跑。第一次抓到兩個：macOS 的測試少一個 `use`，Linux 上多一個 |

**在顯示卡上跑的**（手動，經過電腦的主人同意，17:46 到 17:54，一次一個，都是完整的影片）

| 跑了什麼 | 結果 |
| --- | --- |
| `viz` 的 `the_gpu_decodes_what_the_cpu_does`、`a_stream_goes_on_as_another`、`what_is_shown_may_start_after_a_key` | 都過，和 FFmpeg 解的逐 byte 相同 |
| `viz` 的 `as_many_decoders_as_there_may_be_decode_at_once` | 過：H.264 8 個同時，之後 VP9（D3D12，照舊的路）32 個同時 |
| `shell` 的 `a_video_looks_the_same_whatever_decodes_it` | 過，解碼在 sandbox 裡的 GPU process |
| `python3 scripts/test.py players --gpu-decode` | 21 種都過，20 種由顯示卡解；`videojs-live` 播的是 320×180，本來就由 CPU 解（在 Chrome 上也停在這個大小） |

每一個（播放器是每一種）之後都看系統的事件記錄，再用另外裝的 `ffmpeg` 比顯示卡和 CPU 解的五張：影片引擎每次都是好的，沒有新的事件。

**mutation test**：33 條，都抓到（兩條第一次寫得編不過，改寫後重跑）。

| 在哪裡 | 幾條 |
| --- | --- |
| `media_platform`：複製哪一張、哪些不收、texture 重複用、等顯示卡 | 15 |
| `media_base`：畫面是哪一包的、換了參數能不能接著解 | 5 |
| `viz`：換解碼器的順序、給系統的參數、畫面的大小、最多幾個、device 壞了 | 12 |
| `media`：畫面是哪一包的（改成用共用的那一份） | 1 |

叫解碼器的順序（低延遲、前一張做完才給下一包、丟掉之前先收完）沒有弄壞來試：要真的顯示卡，弄壞了可能要重新開機（`docs/test-gaps.md`）。

**沒有試的**

- `by_the_gpu` 只有 VP9 的兩個（`another_size_without_a_key_is_an_error`、`what_the_stream_says_is_too_small_is_refused`）：VP9 的解法沒有改。
- 改壞的封包用正式的程式解：驅動可能因此出錯。原型試過（`details.md`）。
- NVIDIA 和 Intel：正式發布前各試一次。
- 播好幾個小時、Viz 自己畫得很重時。

### 3：Linux，動手之前

2026-12-27，Fedora 45、Radeon 890M。

- **1、2 兩段的程式在 Linux 上**（`6839e6b1`；那兩段只用 `cargo clippy --target` 看過 Linux 的部分）：`cargo test --workspace` 10,686 個通過，0 個失敗，13 個略過。沒有要修的。
- 系統的 `libavcodec` 的原型：`details.md` 的「系統的 `libavcodec`：原型」。

### 3a：Linux 的 AAC，和用 CPU 解的 H.264

2026-12-27，同一台。不碰顯示卡。

**測試**（最後的程式；`libavcodec` 是 Fedora 預設的 9.0.3，H.264 由 OpenH264 2.6.0 解）

| 跑了什麼 | 結果 |
| --- | --- |
| `media_ffmpeg` | 單元 39 個、整合 55 個 |
| `media` | 單元 243 個、整合 431 個 |
| `shell` | 單元 138 個、整合 1,185 個，略過 2 個 |
| `python3 scripts/test.py players`（不用顯示卡解） | 21 種都過 |
| `python3 scripts/test.py wpt html/semantics/embedded-content/media-elements media-source` | 1,411 項都和預期一樣 |
| `python3 scripts/test.py scenarios video video-controls media-source audio` | 7 次都過 |
| `cargo clippy`（這三個 crate，連測試）、`cargo fmt --check`、`sanity.py` 的八項 | 都過 |
| `media`、`media_ffmpeg` 給 macOS、Windows 編的部分（`cargo clippy --target`，連測試） | 都過。沒有在那裡跑。第一次抓到一個：macOS 的測試少一個 `use` |

`cargo test --workspace` 在 3b 做完時跑（下面）。

**別的版本**（從發行版的套件拆出來，不安裝；細節在 `details.md` 的「系統的 `libavcodec`：每個版本」）

| | `media_ffmpeg` | `media` 的 `video_decoder` | `shell` 的 sandbox 和影片的 |
| --- | --- | --- | --- |
| Fedora 45，RPM Fusion 的 9.0.3 | 都過 | 都過，WPT 和情境也是 | 40 個都過 |
| Ubuntu 26.04 的 8.0.1 | 都過 | 都過 | 35 個過 34 個 |
| Debian 13 的 7.1.5 | 都過 | 都過 | 35 個過 34 個 |
| Ubuntu 24.04 的 6.1.1 | 都過 | 都過 | 不用顯示卡的才算 |

`shell` 沒過的是測法造成的：`LD_LIBRARY_PATH` 連測試用的 `mount` 和 Mesa 的函式庫都換掉了。

**mutation test**：60 條，第一輪 45 條，補了測試、拿掉多餘的程式之後再跑 12 條，加上 `shell` 3 條。

| 在哪裡 | 沒抓到的，最後怎麼處理 |
| --- | --- |
| `media_ffmpeg`：找函式庫、選解碼器、設選項、檢查畫面和聲音 | 補測試：不照編碼器的名字丟掉開頭（`+skip_manual`）、晚一點才說的錯誤。拿掉：`extradata` 的種類，每個版本都不看。樣本做不出來：超過 8 個聲道（`docs/test-gaps.md`）。當時分不出來：AAC 改用我們自己的 FFmpeg；第 4 段從 `grempreg` 拿掉它之後抓到 |
| `media`：換解碼器、留著的畫面、哪些收 | 補測試：最後一包剛好換大小、收完又重新開始。拿掉：一條多餘的規則和一個多餘的條件。等價的：重新開始時不丟掉還在等的那一包（`docs/test-gaps.md` 的「等價、不用處理的 mutation」） |
| `shell`：降權之前載入；播不播得了 | 都抓到 |

**找到的問題**

- **OpenH264 中途換大小時，留著的幾張會不見**：換大小就換一個解碼器，舊的先收完。只換參數、大小一樣時不會。
- **FFmpeg 7.1 的 OpenH264 沒有 `flush`**，拖曳之後會出現之前的畫面：拖曳時也換一個。
- **Fedora 有一個空殼的 OpenH264**，載入得了，什麼都解不了：有沒有 H.264，要真的開一次才知道。
- **FFmpeg 看到 AAC 說自己是 `libfaac` 做的，會多丟 1,024 個 sample**：要丟多少由我們自己算，所以叫它不要丟。
- **OpenH264 不認得 5.2 以上的 level**：測試自己組的影片原本都寫 6.2，改成照大小寫。

**沒有試的**

- 別的發行版，和使用者自己編的 FFmpeg。版本認不得時當作沒裝。
- 電視錄影那種交錯的影片，在 Fedora 預設的上面播不了（`docs/limitations.md`）；完整的試過。
- 在 macOS 和 Windows 上跑。`media` 的 `platform_video_decoder` 拆成每個平台一個檔案，Windows 的規則沒有改；`shell` 的 `renderer_sandbox_macos.rs`、`renderer_sandbox_windows.rs` 改用共用的樣本，這裡連編都編不了（有依賴要那個平台的 C 編譯器），只用眼睛對過。下次在那兩個平台上跑 `cargo test -p media`、`cargo test -p shell --test it renderer_sandbox` 確認。

### 3b：Linux 的 H.264，用顯示卡

2026-12-27，同一台（Radeon 890M，Mesa 26.3.2 的 `mesa-va-drivers-freeworld`）。RPM Fusion 的 `libavcodec-freeworld` 拆出來用，沒有安裝。

**測試**（最後的程式）

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 10,720 個過，13 個略過，1 個失敗：`browser` 的，3a 就有了，那時沒有跑到（下面的「只能從 IDR 開始」） |
| 修好之後的 `browser` 和 `media_ffmpeg` 的整合測試 | 522 個、56 個，都過；`browser` 的用 Fedora 預設的和完整的 `libavcodec` 各跑一次 |
| `media_ffmpeg` 的單元測試，五份 `libavcodec` | 每份 45 個都過 |
| `viz` 的 `by_the_gpu`，用顯示卡，一次一個 | FFmpeg 6.1.1、7.1.5、8.0.1、9.0.3 各 8 個都過，每個 byte 都和 CPU 解的一樣 |
| 同上，Fedora 自己的 `libavcodec`（只有 OpenH264），和它沒有 H.264 的驅動 | H.264 的部分跳過，VP9 照過 |
| `shell` 的 `accelerated_video`，連平常不跑的那一個 | 都過 |
| `python3 scripts/test.py players --gpu-decode` | 21 種都過，都由顯示卡解，322 秒 |
| `cargo clippy --workspace`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 都過 |
| `viz`、`media_ffmpeg`、`media_base` 給 macOS、Windows 編的部分（`cargo clippy --target`，連測試） | 都過。沒有在那裡跑 |

核心的記錄裡沒有顯示卡的錯誤。

**mutation test**：24 條，抓到 17 條。

| 沒抓到的 | 最後怎麼處理 |
| --- | --- |
| 驅動不會 H.264 也說有；遇到壞的東西繼續解 | 補測試，都抓到了（前一條要用沒有 H.264 的驅動） |
| 只用一條 thread | 拿掉：每一版的預設就是 1 |
| surface 不多要；說用的人一張都不拿 | 要一部真的參考 16 張、中間又有沒人參考的畫面的影片，樣本沒有。另外寫了一部手動試：6.1 不多要就解不了，多要就過；7.1 起自己會加 |
| 做 device 失敗時不管 | 拿到的 display 都有驅動，做不出失敗的；審查 |
| 不等顯示卡做完 | 本來就看不出（`docs/test-gaps.md`） |

**找到的問題**

- **9.1 之前的 FFmpeg 補空缺時會告訴驅動錯的順序**，從中間的 key 開始時後面的畫面都是壞的：我們自己的是 9.1，所以以前沒有看到。改成 key 之前的畫面也給它（`details.md` 的「系統的 `libavcodec` 用顯示卡解」）。
- 沒有解碼器時，原本先給一個、第一包才說不行：改成一開始就說。
- **OpenH264 只能從 IDR 開始**（3a 漏掉的）：open GOP 的檔案，拖曳之後要從別種 key frame 開始，會變成播放錯誤。外面改不了，Firefox 也沒有處理；記在 `docs/limitations.md`，`media_ffmpeg` 有一個測試看著，`browser` 比對畫面的那一個在只有 OpenH264 的電腦上跳過 H.264。完整的 `libavcodec` 沒有這個問題，CI 的 Ubuntu 就是。

**和以前不同的**

- 交錯的 H.264 不再給顯示卡，由 CPU 解，和 macOS、Windows、Chromium 的 `H264Decoder` 一樣。
- 只裝了有 H.264 的驅動、沒有裝完整的 `libavcodec` 的 Fedora，H.264 從顯示卡解變成 CPU 解（`docs/limitations.md`）。

**沒有試的**

- Intel 的顯示卡，和別的 AMD 顯示卡。
- 在 Windows 上跑：換一組參數就換解碼器的那一段從 `media_foundation_video_decoder.rs` 搬到 `h264_pictures.rs`，和 Linux 共用，Windows 的規則沒有改。下次在那裡跑 `cargo test -p viz --lib` 和 `by_the_gpu` 確認。

### 4：收尾

2026-12-27，同一台。下面的測試先用本機編的 `grempreg` 跑過（`GREMPREG_DIR`），發了 `machopo-v9.1-5` 之後的在「換到 release 之後」。

**`grempreg`**：`DECODERS` 只剩 VP9 和 Opus，硬體的只剩 VP9 的。兩種（平常的和 fuzzer 用的）都編好、樣本都解得對。Linux 的壓縮檔從 2.18 MB 變成 1.43 MB。

**machopo 的執行檔**（release，Linux）：和這兩種有關的符號只剩 `ff_h264_profiles`、`ff_aac_profiles`、`ff_hevc_profiles`，是 profile 名稱的表。以前測試用的「我們自己的 H.264」都不在了。

**測試怎麼改的**

- H.264 該解出什麼，存成無損的 VP9（`.pictures`，八份，共 0.86 MB）。做的時候比過：和 `ffmpeg` 解的每個 byte 都一樣，雜湊也和 `expected.txt` 原本的一樣。
- `viz` 的測試代替顯示卡的那個解碼器，H.264 改由系統的解：Linux 是裝著的 `libavcodec`，Windows 是 Media Foundation，macOS 是 VideoToolbox 的軟體解碼器。
- `media` 的測試要一個有影像的檔案時，用這個 process 解得了的：Linux 和 Windows 是 H.264 的，macOS 是 VP9 的。在 Linux 上把它改成 macOS 的樣子跑過一次，找到五個只適合 H.264 那份檔案的測試，都改好了。
- fuzzer 從四個變兩個：系統的解碼器不是我們編的，沒有 AddressSanitizer。

**測試**（最後的程式）

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 10,714 個過，13 個略過，沒有失敗 |
| `media_ffmpeg`、`media`，五份 `libavcodec`（Fedora 預設的 OpenH264、FFmpeg 6.1.1、7.1.5、8.0.1、9.0.3） | 每份都過：91 個、675 個 |
| `browser` 和 `shell` 有影片、聲音、sandbox 的，完整的 `libavcodec` | 都過，和影片比畫面的這次沒有跳過 |
| `viz` 的 `by_the_gpu`，用顯示卡，一次一個，完整的 `libavcodec` | 8 個都過，H.264 和 `.pictures` 每個 byte 都一樣 |
| `python3 scripts/test.py media_ffmpeg fuzz --minutes 1` | 兩個都過；找到的輸入再用平常的那一份跑一次也過 |
| `cargo clippy --workspace`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check`、`scripts/` 的 `fuzz_runner_test.py`、`ci_ffmpeg_test.py` | 都過 |
| `viz`、`media`、`media_ffmpeg`、`media_base`、`media_platform` 給 macOS、Windows 編的部分（`cargo clippy --target`，連測試） | 都過。沒有在那裡跑 |
| 系統的 FFmpeg 會把另一半畫進交出去的畫面的那個 bug（`crates/media_ffmpeg/soundness.md`） | 四個大版本都還有 |

**換到 release 之後**（`machopo-v9.1-5`，fork 的 commit `a7fa2edc26`；三個平台和 fuzzer 用的，fork 的 CI 都編好、解過樣本）

- 下載下來的四份都查過：解碼器只有 `ff_vp9_decoder` 和 `ff_opus_decoder`，沒有 `h264` 或 `aac` 的 object；用顯示卡的只有 VP9 的（Windows 的 D3D12、Linux 的 VA-API）。
- 上表用它重跑一次，結果一樣。`media` 和 `media_ffmpeg` 只跑了系統的和 9.0.3 的 `libavcodec`，最後一列沒有重跑：那兩項看的是系統的 FFmpeg。
- `master` 上 12 月 23 日之後和 VP9 有關的三個修正沒有帶進來，`release/9.1` 也還沒有：`df5b32256b`（換解碼器之前等 VA-API 的最後一張）只有用多條執行緒時才需要，我們交給顯示卡的只用一條；`bc3004a256`（解完之後回報的格式是舊的）我們不看那個值，倒回去一定從關鍵畫面開始；`ff2139650f` 是我們沒用的選項。

**接到 `main` 後面**（2026-12-27，`main` 多了 RFC 0273 的 macOS 和 Windows）

- 先合進 `main`，Windows 和 macOS 之後在 `main` 上測（使用者決定的）。八個檔案有衝突，都是兩邊各加了東西；比對過前後的改動，沒有少。
- 整個專案 10,714 個通過（單元和整合測試 10,701 個、文件測試 13 個），13 個略過，沒有失敗；clippy、`sanity.py` 的八項、給 macOS 和 Windows 編的部分也過（多了 `viz_platform` 和 `gl_angle`）。完整的 `libavcodec` 和顯示卡的那幾列重跑過，一樣。
- 五個測試程式同時跑的那一次，有兩個偶發的失敗，單獨跑 60 次和 30 次都過，都是 `main` 上本來就有的，程式沒有錯：
  - `blob_storage` 的 `reader_item_streams_slices_composites_errors_and_releases_lease_before_closed_by`：讀完最後一段就檢查租約放掉了沒，背景的讀取工作還差一步才放。要改成等它（同一個檔案的 `wait_dropped`）。
  - `shell` 的 `event_loop::a_parser_parses_on_while_responses_keep_coming`：單獨跑 5 秒，CPU 被搶到五倍時 23 秒，那一次超過 30 秒的期限。

**mutation test**：38 條，抓到 35 條，補了一個測試之後都抓到。

| 在哪裡 | 沒抓到的，最後怎麼處理 |
| --- | --- |
| `media_ffmpeg` 自己的解碼器（15 條），和 3a 分不出來的那一條（AAC 改用我們自己的 FFmpeg） | 都抓到 |
| `media` 的兩種解碼器（14 條；兩條是測試卡住） | VP9 的色彩和範圍不照影片寫的：以前由 H.264 的測試守著，補了 `vp9s_colors_are_its_streams` |
| `viz` 的顯示卡和代替它的解碼器（6 條） | 代替的那個位置裁錯：另外加的 `a_stand_in_decodes_what_the_tracks_have` 抓到，第一次跑的範圍沒有包含它 |
| `media` 說有沒有解碼器（2 條，由 `shell` 測） | 都抓到 |

**找到的問題**

- `viz` 裡代替顯示卡的 H.264 解碼器沒有測試比對過畫面：`browser` 的那一個比了，但是在只有 OpenH264 的電腦上會跳過。補了一個 `viz` 自己的。
- `scripts/fuzz_runner_test.py` 還在找四個 fuzzer。它不在 `cargo test` 裡，CI 才跑；這次有跑到。

**Windows 和 macOS 要測的**（在 `main` 上，各跑一次；3a、3b 沒有試的也在裡面）

- 兩個平台：`cargo test --workspace`。特別看 `media`、`media_ffmpeg`、`viz` 和 `shell` 的 `renderer_sandbox`：標準答案換成了 `.pictures`，代替顯示卡的解碼器換成了系統的，`shell` 的那幾個檔案在 Linux 上編不了。
- 兩個平台，用顯示卡，一次一個、沒有別的影片在播的時候：`cargo test -p viz --lib by_the_gpu -- --ignored --test-threads=1`、`cargo test -p shell --test it accelerated_video -- --ignored`。
- Windows：`h264_pictures.rs` 是 3b 從 Windows 的程式搬出來和 Linux 共用的，上面兩項都會用到。

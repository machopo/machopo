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
| 2 Windows | | |
| 3 Linux | | |
| 4 收尾：`grempreg` 一次拿掉三個平台的 H.264 和 AAC | | |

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

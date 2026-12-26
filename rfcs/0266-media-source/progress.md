# RFC 0266 的進度：Media Source Extensions

<!-- 設計理由寫在 README.md，支撐決定的量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-25

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a `media`：player 不直接認得檔案的位元組；資料還沒有時收工，有了再被叫回來 | ✅ | 2026-12-25 |
| 1b `media`：推進來的 MP4，切在哪裡都接得下去 | ✅ | 2026-12-25 |
| 1c `media`：一條軌的資料放在記憶體裡：插入、蓋掉、`remove()`、`buffered`、照規範算時間 | ✅ | 2026-12-25 |
| 1d `media`：player 播推進來的：缺口、拖曳、`endOfStream()`、之後又有資料 | ✅ | 2026-12-25 |
| 1e `MediaSource`、`SourceBuffer`、`SourceBufferList`、object URL、事件；接上元素 | ✅ | 2026-12-25 |
| 1f WPT、情境、`about:demo`、整段的檢查 | ✅ | 2026-12-25 |
| 2a 記憶體的上限：滿了先丟哪些，`QuotaExceededError` | ✅ | 2026-12-26 |
| 2b 播到一半換設定：影像、聲音 | ✅ | 2026-12-26 |
| 2c `changeType()` | ✅ | 2026-12-26 |
| 2d 推進來的 WebM | ✅ | 2026-12-26 |
| 2e 直播：`setLiveSeekableRange()` | ✅ | 2026-12-26 |
| 2f WPT、情境、`about:demo`、整段的檢查 | ✅ | 2026-12-26 |
| 3a 拿真的播放器和網站試，找出擋住它們的 | ✅ | 2026-12-26 |
| 3b 字幕的軌的介面 | ✅ | 2026-12-26 |
| 3c 一個指令跑真的播放器 | ✅ | 2026-12-26 |
| 3d 沒寫色彩的影片 | ✅ | 2026-12-26 |
| 3e 整段的檢查 | ✅ | 2026-12-26 |
| 3f Windows 和 macOS 的驗證 | ✅ | 2026-12-26 |

## 驗收

| 步驟 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 1a | 資料還沒有時不佔著 thread、不當成播完；有了就接著播；拖曳之後重新要；剛好在這時候來的不會漏掉 | `cargo test -p media --lib -- what_a_page_gives what_comes_ where_it_is_sent_there what_is_not_there_yet`；`cargo test -p media --lib track_reader` |
| | 檔案的行為不變：多長、量一次就好、回得去哪裡、留幾個位置 | `cargo test -p media --test it player`；`cargo test -p media --lib a_few_places` |
| 1b | 分段的 MP4 切成 1、2、7、100、1,000 個位元組或整份給，結果都一樣，也和開檔案的一樣；一張到齊了就出來，不要的不留著 | `cargo test -p media --lib mp4_stream_parser`；`cargo test -p media --lib stream_parser` |
| | 不是 MP4、不支援的、寫錯的當場說；任意弄壞的不會 panic | `cargo test -p media --lib -- what_is_not_as_it_should_be what_is_broken` |
| | 還沒有聲音就知道取樣率和聲道數（AAC 的 SBR、PS，MP3）；H.264 從哪一張解得起 | `cargo test -p media --lib -- aac mp3_is whether_a_decoder_can_start`；`cargo test -p media --test it one_channel` |
| 1c | 時間照 `timestampOffset`、`sequence`、append window 算；缺口之後要從 key 開始；聲音剪在 window 的邊上，剪掉的那一點留給解碼器 | `cargo test -p media --lib frame_processor` |
| | 新的蓋掉舊的、`remove()`、靠它解的一起拿掉；正在讀的被換掉時從新的 key 重新拿，播過的標成不顯示；隨機的操作和一個簡單的對照版一樣 | `cargo test -p media --lib source_buffer_stream` |
| 1d | 一段一段給的和播整個檔案一樣；缺口停住、有了自己接著播；播到底之後又有、快到底時又有，都接得下去；跳到還沒有的地方；拿走一個 `SourceBuffer` | `cargo test -p media --test it chunks` |
| | 網頁會做的各種事隨機做一輪（80 個 seed）：聽到的每一個 frame 都對，不會卡住 | `cargo test -p media --test it it_comes_through_all_that_a_page_does` |
| | 每一個都說了自己有什麼才知道要播什麼；`duration`、`buffered`、`timestampOffset`、一次只拆 1 MB、出錯之後重來 | `cargo test -p media --lib chunk_demuxer` |
| | 剛好在播完、睡著、讀到一半時給的不會漏掉 | `cargo test -p media --lib -- a_page_ it_waits_where what_a_page_gives what_comes_ it_reads_on` |
| | `isTypeSupported()` 的答案 | `cargo test -p media --lib a_type_that_a_page_gives` |
| 1e | 網頁看到的：屬性、方法、錯誤訊息、事件的順序；`abort()`、`remove()`、`endOfStream()`、`duration`；一次只拆一點，中間可以做別的 | `cargo test -p dom_js --test it media_source`；`cargo test -p dom_api --test it media_source` |
| | 元素播 URL 代表的 `MediaSource`：撤銷了的、被別的元素拿走的、放掉的、文件或 frame 不在了的；沒有人拿著時什麼留著它 | `cargo test -p dom_js --test it media_source`；`cargo test -p dom --test it media_source` |
| | 真的播得出來：開始之前或之後給的、等更多、播到底之後又有、可以跳到哪裡、每個 `SourceBuffer` 各自放在哪裡、錯誤 | `cargo test -p renderer --lib media_source` |
| 1f | WPT 的 42 份（只給 MP4 的；清單在 `tests/wpt/include.txt`） | `python3 scripts/test.py wpt media-source` |
| | 視窗裡看得到的：一段一段給、等著、自己接著播、先給後面的、拿走一段、說播完了 | `python3 scripts/test.py scenarios media-source`；`about:demo` 的「Piece by piece」 |
| 2a | 滿了先丟播過的，再從最後面丟；正在讀的、要跳去的、最後給的不丟；丟完讀到的和沒丟一樣；大小算到每一張的那些資料 | `cargo test -p media --lib source_buffer_stream` |
| | 影像 150 MiB、聲音 12 MiB；兩條軌照各自現有的分；沒有人讀的軌也有上限 | `cargo test -p media --lib chunk_demuxer` |
| | 滿了丟 `QuotaExceededError`，不發事件、不變成 `updating` | `cargo test -p dom_js --test it a_buffer_that_is_full`；`python3 scripts/test.py wpt media-source/mediasource-appendbuffer-quota-exceeded.html` |
| 2b | 讀的時候先說換成什麼，拖曳之後再說一次；蓋掉一部分的，每一段都照自己的設定，蓋的地方不算缺；換過去的從前一段的結尾接，不管那邊的時鐘 | `cargo test -p media --lib -- chunk_demuxer source_buffer_stream packet_times` |
| | 聲音一律兩個聲道、一個取樣率：在該在的時刻、不管一次給多少；換的地方一個 frame 都不缺，最後一點也聽得到 | `cargo test -p media --lib -- audio_converter track_reader` |
| | 影像換大小、聲音換設定，播起來一張不缺、一個 frame 不差，也說了新的大小；一次只有一個解碼器；畫面弄丟了重解、跳回去都照各自的設定；隨機的操作裡也換 | `cargo test -p media --test it chunks` |
| | 真的 H.264 和 AAC 中途換大小、張數、位元率 | `python3 scripts/test.py wpt media-source` |
| 2c | 換了型別就從頭拆，要先說自己有什麼；軌的種類不能變，編碼可以；不能播的型別什麼都不變 | `cargo test -p media --lib of_another_type`；`cargo test -p media --test it of_another_type` |
| | 丟的錯和順序；結束了的又打開；`mode`、`timestampOffset`、append window 留著 | `cargo test -p dom_js --test it a_buffer_of_another_type`；`python3 scripts/test.py wpt media-source/mediasource-changetype.html media-source/mediasource-changetype-play.html` |
| 2d | 切成 1、2、7、100、1,000 個位元組或整份給，結果都一樣，也和開檔案的一樣；每一張多長從哪裡知道、不知道時怎麼猜；cluster 沒寫多長的；寫錯的和不支援的當場說，任意弄壞的不會 panic | `cargo test -p media --lib webm_stream_parser` |
| | 猜的長度不會蓋掉後面已經有的 | `cargo test -p media --lib a_guess_takes_nothing_out` |
| | 播起來和檔案一樣：每一張、聲音的每一個 sample；Vorbis 在 block 說的時刻聽到；隨機的操作裡 MP4 和 WebM 用 `changeType()` 換來換去 | `cargo test -p media --test it chunks` |
| | 哪些型別收 | `cargo test -p media --lib mime`；`python3 scripts/test.py wpt media-source` |
| 2e | 長度無限時，`seekable` 是網頁說的範圍和現有資料合起來從最前到最後；什麼資料都還沒有時也有；換一個元素播還在 | `cargo test -p renderer --lib where_it_can_be_sent`；`cargo test -p dom_js --test it media_source`；`python3 scripts/test.py wpt media-source/mediasource-liveseekable.html` |
| | 時間從 1970 年算起、播過的一直拿掉、長度無限：每一張和每一個 frame 都在 | `cargo test -p media --test it it_goes_on_for_ever` |
| 2f | WPT 的 56 份（清單在 `tests/wpt/include.txt`） | `python3 scripts/test.py wpt media-source` |
| | 視窗裡看得到的：播到一半換成小的、另一種格式的，不停頓，再換回來 | `python3 scripts/test.py scenarios media-source`；`about:demo` 的「Piece by piece」 |
| 3a | hls.js、dash.js、Shaka Player、video.js 播 HLS、DASH 和直播；YouTube 和各播放器的示範頁 | 手動（下面的「3a」） |
| | 網頁用 `timestampOffset` 移到 0 的那一張就在 0，剛好在 append window 邊上的不會丟 | `cargo test -p media --lib -- a_picture_is_just_where_the_page_says times_are_cut` |
| 3b | `<track>`、`addTextTrack()`、清單的順序、模式、事件；要用到的檔案說失敗，不發請求；自動選哪一條 | `cargo test -p dom_js --test it text_tracks`；`cargo test -p dom_api --test it text_track` |
| | WPT 的 `interfaces/` 和 `track/` 裡不用讀 WebVTT、不用 `VTTCue` 的 | `python3 scripts/test.py wpt html/semantics/embedded-content/media-elements html/dom/reflection-embedded.html` |
| | 有字幕的串流播得出來 | `python3 scripts/test.py players subtitles dash-mp4` |
| 3c | 四個播放器播 HLS、DASH 和直播，21 種 | `python3 scripts/test.py players` |
| | 那個工具自己的 | `python3 scripts/players/players_test.py` |
| 3d | 推進來的影片沒寫色彩時，多高都是 BT.709；寫了的照它；開檔案的照舊看高度 | `cargo test -p media --lib -- its_colors_are_what_is_said it_is_what_the_file_is` |

## 做過的檢查

2026-12-25 起，Linux（Fedora 45，x86-64）。

**1a**：

- `cargo test -p media`：單元 110 個、整合 396 個都過；`clippy`（`media`、`renderer`）和 `sanity.py` 都過。
- mutation test 29 個都抓到，其中 12 個是測試卡住、到時限才算。第一輪漏了三個，都補了測試：記住的位置越來越多（兩個），還有量過了還是不知道多長的檔案會一直重量、永遠不播。後面這個旗標本來就在，只是沒有測試守著。

**1b**：

- `cargo test -p media`：單元 133 個、整合 397 個都過；`clippy` 和 `sanity.py` 都過。整合測試有一個在 1b 的 commit 裡是失敗的（`a_decoder_of_something_else_says_so`：它要一聲道的 MP3 說成兩聲道時是錯誤，這正是 1b 改掉的；改了之後沒有再跑整套），下一個 commit 才改用三聲道。
- mutation test 79 個都抓到。第一輪漏了 10 個：三個是把不要的位元組白留著，五個是測試檔案裡沒有的情況（跨過兩個盒子的樣本、空的樣本、聲音說自己不是 key、先空一段的 edit list、說自己在檔案哪裡的 fragment），都補了測試；兩個的測試在另一個 binary，那一輪沒有跑到。
- Chromium 的 MSE 不收 MP4 裡的 MP3，這裡收：沒有 `audio/mpeg` 時 hls.js 就是這樣包的。

**1c**：

- `cargo test -p media`：單元 160 個、整合 397 個都過；`clippy`（`media`、`renderer`）和 `sanity.py` 都過。
- 和對照版比的隨機測試（300 輪，每輪 60 個操作）找到一個規範沒管到的情況：新的 key 落在舊的一組中間時，舊的那組裡先解、但更晚才播的會留下來，兩組的時間交錯。照 Chromium，舊的那組從新的起點之後全部截斷。
- mutation test 111 個都抓到（一個是卡住到時限）。第一輪漏了 18 個：多數補了測試；四個是照現在的排法到不了的分支，拿掉了；一個是真的漏洞：拖曳之後正在讀的那組被截短，會卡在那裡，不去看後來蓋住目標時間的那組。
- `sequence` 和 append window 本來排在第 2 段，和 `segments` 是同一個演算法，一起寫了；第 2 段剩下網頁看得到的部分和 WPT。
- 量測：聲音滿 12 MiB（14 分鐘、4 萬張）時，插入一張 0.5 µs、讀一張 0.15 µs；`buffered` 全部算一次 0.8 ms，所以算好留著，有變才重算。

**1d**：

- `cargo test -p media`：單元 191 個、整合 405 個都過；`clippy`（`media`、`renderer`）和 `sanity.py` 都過。
- 隨機的測試另外跑了 3,400 個新的 seed，都過。
- mutation test 133 個（卡住到時限的也算抓到）。第一輪漏了 16 個：12 個補了測試（其中一個是播檔案的測試本來就守著，那一輪沒跑到）；四個是多餘的程式，拿掉了。其他的都抓到。
- 測試找到三個錯：
  - 一個 `SourceBuffer` 說了兩次自己有什麼、中間另一個被拿走時，player 一直不開始。
  - 喇叭說播到底時，網頁已經給了更多、又說了新的結尾：當成播完，後面的不播。
  - player 在等資料時手上已經有一半以上，再來的就不讀了：沒有在播的話永遠說不出 `Ready::Enough`，`canplaythrough` 不來，`autoplay` 也不會開始。只有機器很忙時才碰得到，是 mutation test 同時跑好幾組時碰到的。
- 同時也找到三個在忙的機器上不穩定的新測試，都是測試的問題（等 `Future`，但是可能直接就 `Enough`；解碼落後時沒人用到的圖本來就會略過；測試自己的收尾和斷言搶先後），改了之後同時跑 40 個、共 1,000 多次都過。

**1e**：

- `cargo test`：`media` 單元 196 個、整合 405 個；`dom` 45、523；`dom_api` 90、320；`dom_js` 11、1,101（一個 `bench` 略過）；`dom_wasm` 14、84；`renderer` 441，都過。`clippy` 和 `sanity.py` 都過。
- `mode`、`timestampOffset`、`appendWindowStart`、`appendWindowEnd` 本來要到第 2 段網頁才看得到，1c 已經有了，這裡一起接上。
- `endOfStream()` 時什麼都沒有的話，`duration` 是 0：照規範和 Firefox、WebKit；Chromium 留著原來的。
- 一片裡的 frame 照解碼的時間先後放進去，不是照檔案裡的先後（Chromium 的 `MergeBufferQueues`）：`sequence` 的位置由最先放的那一張決定，照檔案的先後就會看檔案怎麼排。
- 一個從來沒說自己有什麼的 `SourceBuffer` 被拿走時，player 原來會一直等它，不開始：寫 `renderer` 的測試時找到的。
- mutation test 119 個。第一輪漏了 21 個：13 個補了測試；七個是多餘的程式，拿掉了，多數是「文件不在了就不發事件」的檢查：那時候它的 task 本來就不會跑；一個是 mutant 自己寫錯，等於沒改。重跑之後都抓到，另外又找到一個重複的呼叫，也拿掉了。

**1f**（第 1 段整段的檢查）：

- `cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`protocol_overview.py --check` 和八個 `sanity.py` 都過；情境 `media-source`、`audio`、`video`、`video-controls` 都過。
- WPT：`media-source/` 裡不是 WebM、也不在 worker 裡的 53 份都試過，收了 42 份；沒收的是還沒做的（`changeType()` 和中途換設定、`setLiveSeekableRange()`、額度、`audioTracks` 那一類）和要用 `AudioContext` 聽的。五份有標成預期的失敗，理由在各自的 `.ini`；其中 `mediasource-append-buffer.html` 和 `mediasource-sequencemode-append-buffer.html` 和 Chromium 自己記的失敗一樣。
- `mediasource-endofstream.html` 標成已知不穩定：測試在 `updateend` 之後隔一個 `setTimeout(0)` 才開始聽 `canplaythrough`，機器忙時播放的 thread 可能已經說過了。閒的機器上 25 次都過，忙的時候 20 次有一次。
- WPT 的 `html/semantics/embedded-content/media-elements`、`FileAPI/url`、`url`（`createObjectURL()` 有改）：和預期一樣，跑 20 次都是。`html/dom/idlharness.https.html` 不在清單裡，沒有預期可以比；單獨看，影音元素的介面少的都是還沒做的（`srcObject`、`textTracks`、`audioTracks`、`videoTracks`、`loading` 那一類）。
- 跑這幾組時 `FileAPI/url/url-format` 偶爾會讓 renderer 結束（20 次有 5 次），是 `ipc` 原本就有的錯，和 MSE 無關，另外一個 commit 修了：Browser 讀完 renderer 的一段資料時，先標成關掉、再送 `PipeClosed`，IO thread 剛好在這中間醒來就先把那塊共用記憶體收回，renderer 當成壞訊息而結束。TLA+ 的模型本來就有這個反例（`close_after_free`），是程式沒有照做。新的測試在修之前第一輪就失敗；同樣的壓力（同時 24 個瀏覽器，各做 40 次）修之前一輪有 19 個結束，修之後三輪都沒有。`cargo test -p ipc`、fuzz（五組各 3 分鐘）和 process 邊界的壓力測試裡相關的 7 個（整套沒有跑）都過，mutation test 5 個都抓到；協定和模型沒有改。
- `sanity.py docs` 找 RFC 編號時不看很長的 base64：示範用的檔案裡碰巧有一個像階段代號的。
- rebase 到有硬體解碼的 `main` 之後：位元的讀法改用 `media_base` 的 `BitReader`，自己的那一份拿掉；整個 workspace 的測試、clippy、八個 `sanity.py`、上面的 WPT 和情境都重跑過，都過。
- MSE 的 player 和檔案的用同一套解碼器，在 Windows 和 macOS 上會由硬體解；這台 Linux 上沒有硬體解碼，第 3 段在那兩個平台上驗證過（下面的「3f」）。

**2a**：

- 丟的順序照 Chromium 的 `SourceBufferStream::GarbageCollectIfNeeded`。和 1c 的對照版一起跑的隨機測試多了「騰出空間」這個操作：丟完之後，下一張要讀的還是同一張，最後給的那一組還在。它找到一個錯：跳到一組的 key 前面一點點、那裡還沒有人讀時，剛好要用的那一組會被丟掉。
- 沒有人讀的軌（例如 `<audio>` 播有影像的）照元素現在的時間丟，不然上限到了就再也餵不進去。
- 量測：聲音滿 12 MiB（4 萬張）時，算一次大小 0.2 到 1 ms，一次 `appendBuffer()` 算一次，所以不另外留著計數。
- mutation test 45 個。第一輪漏了三個：兩個補了測試（只有一條軌太多、兩個 `SourceBuffer` 都有聲音時沒在播的那一個），一個是多餘的條件，拿掉了。重跑之後都抓到。
- `cargo test -p media`、`dom`、`dom_api`、`dom_js`、`renderer`、它們的 clippy 和八個 `sanity.py` 都過；WPT `media-source/` 的 43 份和預期一樣。

**2b**：

- `cargo test -p media`：單元 217 個、整合 410 個都過；`audio` 42、`media_base` 30、`renderer` 460 也過。clippy、`cargo fmt --check`、八個 `sanity.py` 和情境 `media-source`、`audio`、`video`、`video-controls` 都過。
- WPT `media-source/` 收了 `mediasource-config-change-mp4-` 剩下的三份，共 46 份，和預期一樣。
- `mediasource-config-change-mp4-v-framerate.html` 找到一個錯：新的一段從舊的一組中間開始時，舊的那組裡解碼順序在後、播的時間卻比較早的幾張 B-frame 也得丟掉，留下 0.1 秒的洞；原來當成缺資料，播到那裡就一直等。照 Chromium（`SourceBufferRange::FindHighestBufferedTimestampAtOrBefore`），被新的一段自己蓋掉的不算缺，上一張多顯示一下；網頁自己 `remove()` 的才算。
- 測試另外找到的：
  - 聲音先播完、影像還有時，轉換取樣率留著的最後 32 個 frame 在安靜之後才出來。
  - 解碼落後、略過來不及的圖時，會略過到另一種設定的那邊去。
  - 播過的聲音被換掉、再讀一次時，和前面差不到 1/20 秒的會被當成接著的；忙的機器上才碰得到。
- 隨機的測試也中途換設定：player 的另外跑了 600 個新的 seed，和對照版比的跑了 12,000 輪；`chunks` 的測試同時跑四份、共 32 次，都過。
- mutation test 93 個。第一輪漏了 11 個：八個補了測試；一個由整合測試守著，那一輪沒有跑到；兩個是等價的（同樣的設定再說一次時不重開解碼器，只是省事；另一個只換了先後，結果一樣）。重跑之後，除了那兩個都抓到。

**2c**：

- `cargo test`：`media` 單元 219 個、整合 411 個；`dom` 45、523；`dom_api` 90、320；`dom_js` 11、1,102；`renderer` 460，都過。clippy、`cargo fmt --check` 和八個 `sanity.py` 也過。
- WPT：五份 `mediasource-changetype*.html` 都試過，收了兩份，`media-source/` 共 48 份，和預期一樣。`mediasource-changetype.html` 有一個失敗：要 `audio/aac` 或 `audio/mpeg`，Firefox 也沒過。`-play.html` 有一個要兩種以上的型別，等 2d 的 WebM；另外三份考的型別和順序看支援哪些而定，也等 2d 再看要不要收。
- 不寫 `codecs` 和不叫 `changeType()` 就換編碼都是錯誤，照 Chromium；Firefox 和 Safari 收（wpt.fyi 2026-12-25 的結果：`-play-without-codecs-parameter.html` Chrome 過 2 個、它們全過）。
- mutation test 16 個。第一輪漏了一個（換型別時沒有從頭來過），補了測試，也替 `renderer` 那一層加了一個；都抓到。

**2d**：

- `cargo test`：`media` 單元 234 個、整合 413 個；`dom` 45、523；`dom_api` 90、320；`dom_js` 11、1,102；`renderer` 460，都過。clippy、`cargo fmt --check` 和八個 `sanity.py` 也過。
- 對照三家讀到的（`WebMClusterParser`、`WebMDemuxer.cpp` 和 `ContainerParser.cpp`、`SourceBufferParserWebM.cpp`）：
  - Opus 開頭編碼器要的那一段（`CodecDelay`）：WebKit 把時間往前移，Chromium 和 Firefox 解出來之後剪掉，聽到的一樣。這裡往前移，和開檔案的一樣，0 之前的由 append window 剪掉。
  - 不知道多長的一張：Chromium 用猜的（cluster 裡最長的，都不知道時聲音 23 ms、影像 63 ms），也標成是猜的，不蓋掉後面的。這裡照做。
  - Chromium 要求一個 cluster 裡所有軌的時間都不往回走，Firefox 不要求。FFmpeg 做的檔案就不照（例如聲音在 1,961 ms 之後是影像的 1,960 ms），所以這裡只看同一條軌的。
- WPT `media-source/` 多收四份，共 52 份、360 項，和預期一樣：`invalid-third-block.html`、`mediasource-config-change-webm-a-bitrate.html`（Vorbis）、`mediasource-changetype-play-implicit.html`、`-negative.html`。後兩份失敗的是不寫 `codecs` 的（Chrome 也是），和一個要兩種以上同一種格式的影像。原來標成失敗的 7 個現在過了。
- 沒收的：其他六份 `config-change-webm-*` 要 VP8；`-play-without-codecs-parameter.html` 9 個裡 8 個是不寫 `codecs` 的；`last-frame-dimensions.html` 時過時不過（8 次過 1 次）：它的圖一張只有 2 微秒，播完的通知可能比最後一張換了尺寸的先到，Chrome 和 Safari 也不過，正常長度的影片碰不到。
- mutation test 71 個。第一輪漏了三個（往回找同一條軌的上一張時找成第一張、時鐘的單位寫 0、取樣率寫 0），都補了測試，重跑都抓到。

**2e**：

- `cargo test`：`media` 單元 234 個、整合 414 個；`dom` 45、523；`dom_api` 90、320；`dom_js` 11、1,104；`renderer` 460，都過。clippy、`cargo fmt --check` 和八個 `sanity.py` 也過。
- 三家都照規範，沒有要選的：範圍記在 `MediaSource` 上，關掉、換一個元素播都還在，只有 `clearLiveSeekableRange()` 會拿掉。
- WPT 在什麼資料都還沒有（`readyState` 是 0）時就要看得到這個範圍，所以 `seekable` 不再先看 `readyState`，由 player 回答：播檔案的在知道長度之前是空的。那時候跳轉照規範只記下位置，原來是靠 `seekable` 是空的擋住，現在寫明。
- WPT：`media-source/` 53 份、371 項（多了 `mediasource-liveseekable.html`，全過）；`html/semantics/embedded-content/media-elements` 126 份、619 項，都和預期一樣。
- 直播的測試把時間從 1970 年算起（約 18 億秒），邊給邊拿掉播過的：99 張和每一個 frame 都在。這個測試在忙的機器上先是會停住，原因是測試等的那一張可能已經略過；改成等後面幾張也解好了再往下，同時跑 32 個、共 400 次都過。
- 2c 的 `it_may_be_said_to_be_of_another_type` 在忙的機器上會少幾張圖：網頁蓋掉正在解碼的那一段時，還沒讀到、但是比讀過的早播的 B-frame 當成看過了。測試改成先給完再開始讀；這個行為記在 `docs/limitations.md`。
- mutation test 22 個，都抓到。

**2f**（第 2 段整段的檢查）：

- `cargo test --workspace`（10,479 個）、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`protocol_overview.py --check` 和八個 `sanity.py` 都過；情境 `media-source`、`audio`、`video`、`video-controls` 都過，`media-source` 同時跑 8 個、共 32 次也都過。
- WPT：多收 `idlharness.any.js`、`mediasource-activesourcebuffers.html`（8 個過 6 個，和 Chrome 一樣）、`mediasource-addsourcebuffer-mode.html`（2 個過 1 個，和 Firefox 一樣），現在 56 份、628 項，和預期一樣；失敗的理由在各自的 `.ini`。
- 頁面上的還沒收的 18 份：要 VP8 的 7 份（`config-change-webm-*` 六份、`mediasource-invalid-codec.html`）；只試 VP8 和不寫 `codecs` 的 MP4 的 4 份（`SourceBuffer-abort*.html`）；不寫 `codecs` 的 `-play-without-codecs-parameter.html`；要 `AudioContext` 的 2 份；要 `audio/aac` 或 `audio/mpeg`、`audioTracks` 那一類、IAMF 的各 1 份；時過時不過的 `last-frame-dimensions.html`。
- `about:demo` 的小檔案是同一張測試卡縮成 40 × 30、VP9 和 Opus，每一秒一個 cluster，從 key 開始。
- 隨機的測試換一批 seed 再跑：player 的 3,000 個都過。和對照版比的 48,000 輪裡有 4 次對不上，錯的是對照版：跳過去之後正在讀的那組被截短、要去的時間由後來的另一組蓋住時，程式會接到那一組（1c 修的，有自己的測試），對照版還停在原地。對照版改了之後 600,000 輪都一樣。
- `chunks` 的測試同時跑 6 份、共 60 次都過。
- rebase 到有 VP9 硬體解碼（Windows）的 `main` 之後：整個 workspace 的測試、clippy、八個 `sanity.py`、`media-source` 和 `html/semantics/embedded-content/media-elements` 的 WPT（1,247 項）、四個情境都重跑過，都過。

**3a**（2026-12-26，Linux，debug build，和同一台的 Chrome for Testing 152 對照）：

- 用 `ffmpeg` 做 40 秒、三種畫質（1280 × 720、640 × 360、320 × 180）的串流，每一個都做：播放、換到最低和最高畫質、往後和往前跳、暫停、播完、重播。

  | | hls.js 1.7.5 | dash.js 5.3.0 | Shaka Player 5.4.0 | video.js 8.24.1 |
  | --- | --- | --- | --- | --- |
  | HLS（TS、fMP4、聲音分開） | ✅ | | ✅ | ✅ |
  | DASH（MP4、WebM、一個檔案、有索引的） | | ✅ | ✅ | ✅（沒有試 WebM 和一個檔案的） |
  | 直播（TS、fMP4、DASH），38 秒 | ✅ | ✅ | ✅ | ✅ |
  | 有字幕的 | 播得出來，沒有字幕 | **播不出來** | 播得出來，沒有字幕 | 播得出來 |

- 網站：YouTube（一般的影片、直播）、hls.js、dash.js、Shaka Player、http-streaming 的示範頁、Vimeo 都播得出來。Vimeo 上加密的影片不行（EME 不在這份）。
- 播不出來的只有兩個，都是因為沒有字幕的介面：dash.js 播有字幕的串流時要 `textTracks` 和 `addTextTrack()`；videojs.org 的播放器（video.js 10）要 `<track>` 的 `track`。塞一份只有介面、不畫字的進去，兩個都播得出來（3b 做的就是它）。
- 找到一個錯，已經修好：網頁用 `timestampOffset` 把第一張移到 0 時，那一張可能算成 -1 微秒，被 append window 丟掉，整組就沒了（videojs.org 的開頭 4 秒）。檔案的時間是往下捨，網頁給的秒數是四捨五入，兩邊對不上；`appendWindowStart` 剛好是某一張的時間時也會丟掉那一張。現在網頁給的也往 0 捨，和 Chromium 一樣；離整數不到 1 奈秒的當成那個整數，因為大部分的小數 `f64` 都寫不準。Firefox 用分數算；WebKit 把 offset 換到那條軌的時鐘，留 1 微秒的餘裕。mutation test 8 個都抓到。
- 修好之後：`media` 單元 236 個、整合 414 個，`renderer` 460 個，`media-source` 和 `html/semantics/embedded-content/media-elements` 的 WPT 1,247 項，clippy、`cargo fmt --check` 和八個 `sanity.py`，都過。
- 路上找到、和這份無關的一個：hls.js 的示範頁用 canvas 畫 `rgba(0, 0, 255, 0.9)`，兩條解析顏色的路算出來的透明度差 1，debug build 會停在那裡。另外 commit。

**3b**：

- 真的播放器（Linux，debug build，不再塞替代的介面）：hls.js、dash.js、Shaka Player、video.js 8 播有字幕的 HLS 和 DASH 共 7 種，3a 做過的事都再做一次，都過，之前播不出來的 dash.js 也是。videojs.org 的首頁和 dash.js 的示範頁和同一台的 Chrome 152 一樣：同樣的長度、同樣多的資料、播到同樣的地方。
- html5ever 對一般的結束標籤不呼叫 `TreeSink::pop`，所以 parser 不知道 `</video>` 到了。原來打算在那裡當場選軌（Chromium 的做法），改成一律用 task 選（README 第 7 條）：結果一樣，parser 不用改。
- WPT：`html/semantics/embedded-content/media-elements` 的 `interfaces/` 和 `track/` 175 份都試過，收了 43 份。剩下的都要讀 WebVTT 或 `VTTCue`；另外 4 份雖然過，但是只因為什麼都沒做，沒有收（`cors/009.html`、`track-css-cue-pseudo-class.html`、畫字幕的兩份 reftest）。`html/dom/reflection-embedded.html` 多過 254 項。
- mutation test 53 個。第一輪漏了六個，都是測試不夠：說失敗、說 `change` 各有兩道防重複，拿掉一道只差在先後；`<div>` 裡的 `<track>`；沒有人碰過 `textTracks` 的元素換文件；改 `src` 以外的屬性；`TrackEvent` 的三個旗標分開給。補了測試，都抓到。
- `cargo test`：`dom` 45、523；`dom_api` 90、321；`dom_js` 11、1,119；`dom_wasm` 14、84；`renderer` 460，都過。clippy、`cargo fmt --check` 和八個 `sanity.py` 也過。

**3c**：

- 3a 時 YouTube 有一次 main thread 停了約 4 秒，是 debug build。用 release build 開同一部影片三次，最長各停 0.76、0.88、1.29 秒，都在開頁面的前 4 秒，同一台的 Chrome 152 是 0.34 到 0.36 秒；影片在 1.2 到 1.4 秒開始播（Chrome 0.9 到 1.3 秒），284 張一張都沒掉。`MACHOPO_TRACE` 裡停最久的幾個 task 是網頁自己的 script，和它一邊改 DOM 一邊讀 layout（一個 task 裡重算 style 318 次，共 0.33 秒），不是 `MediaSource`，不在這份處理。
- `test.py players`（Linux，debug build）：21 種在 machopo 和 Chrome for Testing 152 上都過，machopo 連跑四輪都過，一輪約 40 秒（12 個同時）。
- 它抓得到：拿掉 `addTextTrack()`，只有 dash.js 播有字幕的失敗，就是 3b 之前的樣子；不理 `timestampOffset`，三個直播都失敗。工具自己的 mutation test 33 個都抓到。
- 寫的時候在 Chrome 上先失敗、是檢查寫錯的兩個：hls.js 的直播 `duration` 不是無限大；video.js 換畫質時不丟已經下載的，要等播到後面才看得到，所以把它往前存的減到 4 秒。
- 對照截圖時看到：影片沒寫色彩、高度不到 720 時，顏色和 Chrome 不同（純綠和偏暗的綠）。Chromium 自己去讀的檔案才照高度猜，MSE 的 MP4 和 WebM 沒寫時一律 BT.709（`mp4_stream_parser.cc`、`webm_video_client.cc`）；Firefox 兩種都照高度猜（`DefaultColorSpace`）；WebKit 不填，交給系統。3d 決定。

**3d**：

- 同一部影片（綠色、沒寫色彩）在 Chrome for Testing 152 和 machopo（Linux，debug build，CPU 解碼）裡畫到 canvas，讀綠色那一格的 G：216 是照 BT.709 換算的，255 是 BT.601。

  | | Chrome，MSE | Chrome，檔案 | machopo，MSE | machopo，檔案 |
  | --- | --- | --- | --- | --- |
  | MP4，320×180 | 216 | 255 | 216（原來是 255） | 255 |
  | MP4，1280×720 | 216 | 216 | 216 | 216 |
  | WebM，640×360 | 255 | 255 | 216 | 255 |
  | WebM，1280×720 | 255 | 255 | 216 | 216 |
  | WebM 拿掉色彩標記，640×360 | 216 | 255 | 216 | 255 |
  | WebM 拿掉色彩標記，1280×720 | 216 | 255 | 216 | 216 |

- 所以 3c 寫的「Chromium 的 WebM 沒寫時一律 BT.709」只對沒有色彩標記（`Colour`）的成立。`ffmpeg` 做的有標記，裡面只有範圍、沒有矩陣：Chromium 看到標記就照它的，等於沒說，最後照 Skia 的預設，是 BT.601。
- `cargo test`：`media` 單元 236 個、整合 414 個，`renderer` 460 個，都過；這兩個的 clippy 也過。`test.py players` 21 種都過。
- mutation test 8 個都抓到。

**3e**（第 3 段整段的檢查，Linux）：

- `cargo test --workspace` 10,501 個都過（4 個手動跑的略過：三個量測、一個讀 WPT 的字型）；`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`protocol_overview.py --check` 和八個 `sanity.py` 都過。
- WPT 的 `media-source`、`html/semantics/embedded-content/media-elements`、`html/semantics/interfaces.html`、`html/dom/reflection-embedded.html`、`dom/nodes/Node-cloneNode.html`：229 份、11,416 項，都和預期一樣。
- 情境 `media-source`、`audio`、`video`、`video-controls` 都過；`test.py players` 21 種都過。

**3f** 在 Windows 和 macOS 上各做了（`ffmpeg` 要在 `PATH` 裡）：

- `python3 scripts/test.py players`，再加 `--gpu-decode` 跑一次：都要過，加了的那次每一行寫的是不是 `(GPU)`。
- `python3 scripts/test.py wpt media-source`。
- 開視窗：`about:demo` 的「Piece by piece」，和 YouTube 的一部影片。看播到一半換畫質時停不停、顏色跳不跳，影音對不對得上。

**3f，macOS 的**（2026-12-26，macOS 26.7.3，Apple M4，`5c1a7f76`，`ffmpeg` 9.0.2 的 `libx264`；沒有修東西，程式沒有改）：

- `cargo test --workspace` 10,502 個都過，12 個照設計跳過。跳過的裡面，用硬體解碼的 8 個另外一次一個跑，都過。情境 `media-source`、`audio`、`video`、`video-controls` 也都過。
- `test.py players`：21 種都過。加 `--gpu-decode` 也都過，20 種寫 `(GPU)`，沒有掉畫面；`videojs-live` 是 `(CPU)`：直播的那一項不選畫質，video.js 自己一直停在 320 × 180，比由硬體解的下限（高 360）小，本來就由 CPU 解。
- `test.py wpt media-source`：57 份、628 項都和預期一樣。
- 換畫質時停不停（`perf`，沒有視窗，本機的串流，每秒 30 張）：hls.js 的 MP4、dash.js 的 WebM、Shaka Player 的 MP4，640 × 360 和 1280 × 720 之間各換三、四次，兩張之間最久 56 毫秒（一張該停 33 毫秒），由硬體或 CPU 解都是，一張都沒掉。
- 顏色：
  - 本機的串流，同一個時刻三種大小（WebM 兩種）畫到 canvas，硬體和 CPU 解的每個值都一樣；不同大小之間大片單色的地方差 0，只有邊緣不同。這些串流沒寫色彩，所以 3d 的規則由硬體解時也對。
  - YouTube 的一部影片，同一個時刻從 360p 到 2160p 五種畫質，畫面平均的綠色是 104.2 到 104.9。
- YouTube（`perf`，沒有視窗，aqz-KE-bpKQ）：給的是 VP9，由硬體解，換了五種畫質一張都沒掉。手動換畫質時停 0.2 到 0.7 秒，同一台的 Chrome for Testing 是 0.05 到 0.2 秒（給它的是 AV1）；由 CPU 解也一樣久。YouTube 這時先丟掉已經有的，再要新的；多出來的時間在要之前：它自己的 script 佔著 main thread 約 150 毫秒，Chrome 約 10 毫秒。資料來了之後，拆開、解碼到畫出第一張是 25 到 65 毫秒。和 3c 查到的一樣，不是 `MediaSource`。
- 跑測試時碰到、和這份無關的兩個：
  - `style_resolver` 的 `merge_hot_from_promotes_reused_entries_and_skips_one_shots` 單獨跑也有約一成失敗（600 次有 67 次）：快取用規則的記憶體位址決定放哪一格，兩條別的規則剛好在同一格時，測試要留的那一筆被擠掉。2026-12-06 就在了，是測試的問題，還沒修。
  - `shell` 的 `a_signal_ends_machopo_as_closing_it_does` 放在 shell 的背景工作（`&`）裡跑一定失敗：shell 讓背景工作忽略 SIGINT，machopo 繼承了就照設計不理它。在前景跑都過。
- 真的視窗（`perf`）：
  - 情境 `media-source` 過。示範頁的影片是 160 × 120，由 CPU 解。
  - YouTube 的同一部，換了五種畫質，停 0.2 到 0.4 秒；每種畫質的平均顏色和沒有視窗時一樣，由硬體解。
  - 播不到約 5 秒就換畫質會從頭播，是 YouTube 自己的：它不跳回原來的位置。Chrome 也一樣，兩邊收到的事件順序相同；播了 6 秒、14 秒再換，兩邊都接在原來的地方。
  - 使用者在自己開的視窗裡看過、聽過示範頁和 YouTube 的同一部：都正常。

**3f，Windows**（2026-12-26，`5c1a7f76`；Windows 11、i9-13900K、RX 7900 XTX、螢幕 59.94 Hz；沒寫的是 debug build）：`MediaSource` 沒有找到錯，改的只有 `test.py players` 自己。

- **`test.py players`**：第一輪 21 種都過，但是四輪裡有兩輪各失敗一種，都是 dash.js 的「播完」。用 Chrome 跑 dash.js 的三種各 20 次也會，而且比較多：machopo 60 次失敗 4 次，Chrome 12 次。原因在 dash.js：它每 200 ms 看一次到了清單說的結尾沒有，影片的聲音比清單說的多 7 到 10 ms，剛好在那中間看時，它就自己暫停、退回半秒，影片不會 `ended`。改了檢查（下面的「改了什麼」）之後兩個瀏覽器都是 60 次全過，整套 machopo 連跑四輪、Chrome 一輪也都過，一輪約 40 秒。
- **`test.py players --gpu-decode`**：21 種都過，一次一種，319 秒。20 種是 `(GPU)`，沒有中途換成軟體，每一種最多掉一張，截圖和 CPU 解的一樣，系統也沒有顯示卡出錯的紀錄。只有 `videojs-live` 是 `(CPU)`：直播的那種不換畫質，video.js 照播放器的框選最小的 320 × 180（Chrome 裡也是），高度不到 360 的本來就不交給顯示卡。
- **`test.py wpt media-source`**：57 份、628 項，都和預期一樣。
- **`about:demo` 的「Piece by piece」**（視窗，CPU 和顯示卡各一次；影片都小於 128 × 360，所以都是 CPU 解的）：大換小、小換大時，下一張隔 83 到 100 ms，和影片自己的（每秒 10 張）一樣；平的地方顏色沒有變；一次給一秒時停下來等，給了就接著播。`test.py scenarios --window media-source` 也過。
- **自己做的影片**（hls.js 播 TS，Shaka Player 播 MP4 和 WebM；60 fps，每一張有編號，每秒閃一次、同時嗶一聲）：在視窗裡播 27 秒，1280 → 320 → 1280 → 320 → 1920 換四次，兩次平順地換、兩次當場換，錄下視窗和 machopo 的聲音。

  | | 一張最久停 | 色條 | 嗶聲減閃光的中位數 |
  | --- | --- | --- | --- |
  | machopo，CPU（七次） | 33 到 67 ms | 沒有變 | −15 到 −2 ms |
  | machopo，顯示卡（三次） | 50 到 67 ms | 沒有變 | −12 到 −11 ms |
  | Chrome 152（三次） | 934 到 1,969 ms（當場換時） | 沒有比 | −49 到 −21 ms |

  - 平順地換，兩個瀏覽器都不停。顯示卡和 CPU 之間換（320 的由 CPU 解）看不出來。
  - 當場換時，聲音有時小聲 20 到 30 ms，Chrome 也會。
- **YouTube**（[影音對時的影片](https://www.youtube.com/watch?v=M3aLeoGOiFU)，每秒紅一次、同時嗶一聲；VP9 和 Opus，60 fps）：720p → 240p → 1080p → 144p → 720p，在視窗裡錄。
  - 影音對得上：嗶聲減閃光的中位數 −21 到 −3 ms，Chrome −20 和 8 ms；換完之後也一樣。畫到 canvas 上的綠色在四種畫質都一樣，也和 Chrome 的一樣；視窗裡也沒有變（Chrome 的視窗在換過去的前 0.1 到 0.2 秒綠色不同）。最佳化的 build 一張都沒掉。
  - **手動換畫質時會停，影片變白一下**，兩個瀏覽器都是：YouTube 不是接著餵，是拆掉舊的 `MediaSource`、換一個新的，再退回 0.1 到 0.2 秒接著播。我們白得比較久：

    | 影片變白多久（四次換） | 播放器的 API 換 | 在設定選單裡點 |
    | --- | --- | --- |
    | machopo，`perf` build | 234 到 450 ms | 684 到 918 ms |
    | machopo，debug build | 517 到 884 ms | 沒有量 |
    | Chrome 152 | 50 到 134 ms | 最多約 150 ms |

  - 多出來的時間在 YouTube 自己的 script，不在 `MediaSource`。在選單裡點了之後，到舊的影片說它沒了，machopo 是 634 到 657 ms，Chrome 是 13 到 16 ms；之後新的開始播，machopo 74 到 392 ms，Chrome 20 到 186 ms，差得不多。前面那一段是一個 560 到 577 ms 的 task，網頁在裡面一邊改 DOM 一邊讀 layout 244 次，其中約 58 次要重算，每次約 6 ms 的 style 和 3 ms 的 layout。
  - 每次都這麼久，是因為 YouTube 的樣式表有 50 條 `:has()`：有它時，任何改動都整份重算（`docs/limitations.md` 的「Invalidation」）。在頁面上把那 50 條刪掉再換一次，從點選單到舊的拿掉是 21 ms、新的開始播是 91 ms，同樣量法的 Chrome 是 21 和 97 ms；沒刪時是 660 和 777 ms。不在這份處理。
  - YouTube 自己換畫質（沒有手動選）沒有特別試。
- **改了什麼**（都在 `scripts/players/`）：
  - dash.js 的「播完」多認一種：它自己停在最後 0.6 秒裡、也不在跳。只看停在哪裡不夠：它跳完之前不理網頁的跳轉，接著的「從頭再播」就會失敗。
  - `Tab.until` 等 0 秒時至少問一次、只問一次：Windows 的 `time.monotonic()` 約 15 ms 才走一格，原來會多問一次，工具自己的測試因此在 Windows 上失敗。
  - 工具的測試寫清單時一律用 LF（原來在 Windows 上寫成 CRLF，也失敗）。這兩個改了之後 15 個測試都過。

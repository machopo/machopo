# RFC 0266 的進度：Media Source Extensions

<!-- 設計理由寫在 README.md，支撐決定的量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-25
完成日期：2026-12-26（Linux：Fedora 45；macOS 26；Windows 11）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 MP4 播得出來：推進來的 MP4、照規範插入和蓋掉、斷料和補上、`MediaSource` 和它的事件 | ✅ | 2026-12-25 |
| 2 真的在串流時要的：記憶體的上限、中途換設定、`changeType()`、WebM、直播 | ✅ | 2026-12-26 |
| 3 真的播放器：字幕的軌的介面、`test.py players`、沒寫色彩的影片；三個平台的驗證 | ✅ | 2026-12-26 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 拆開 | MP4 和 WebM 切成 1、2、7、100、1,000 個位元組或整份給，結果都一樣，也和開檔案的一樣；一張到齊了就出來，不要的不留著；寫錯的和不支援的當場說，任意弄壞的不會 panic | `cargo test -p media --lib -- mp4_stream_parser webm_stream_parser stream_parser` |
| | 還沒有聲音就知道取樣率和聲道數（AAC 的 SBR、PS，MP3）；H.264 從哪一張解得起 | `cargo test -p media --lib -- aac mp3_is whether_a_decoder_can_start`；`cargo test -p media --test it one_channel` |
| | 哪些型別收 | `cargo test -p media --lib mime` |
| | 沒寫色彩的多高都是 BT.709，寫了的照它；開檔案的照舊看高度 | `cargo test -p media --lib -- its_colors_are_what_is_said it_is_what_the_file_is` |
| 排進軌 | 時間照 `timestampOffset`、`sequence`、append window 算；缺口之後要從 key 開始；聲音剪在 window 的邊上；網頁移到 0 的那一張就在 0 | `cargo test -p media --lib -- frame_processor a_picture_is_just_where_the_page_says times_are_cut` |
| | 新的蓋掉舊的、`remove()`、靠它解的一起拿掉；正在讀的被換掉時從新的 key 重新拿；隨機的操作和一個簡單的對照版一樣；猜的長度不會蓋掉後面已經有的 | `cargo test -p media --lib source_buffer_stream` |
| | 滿了先丟播過的，再從最後面丟；正在讀的、要跳去的、最後給的不丟；影像 150 MiB、聲音 12 MiB，沒有人讀的軌也有上限 | `cargo test -p media --lib -- source_buffer_stream chunk_demuxer` |
| | 換了型別就從頭拆，軌的種類不能變，編碼可以；不能播的型別什麼都不變 | `cargo test -p media --lib of_another_type`；`cargo test -p media --test it of_another_type` |
| 播放 | 資料還沒有時不佔著 thread、不當成播完；剛好在播完、睡著、讀到一半時給的不會漏掉 | `cargo test -p media --lib -- what_a_page_gives what_comes_ where_it_is_sent_there what_is_not_there_yet a_page_ it_waits_where it_reads_on track_reader` |
| | 一段一段給的和播整個檔案一樣，每一張、每一個 frame；缺口停住、有了接著播；播到底之後又有；跳到還沒有的地方；拿走一個 `SourceBuffer`；中途換大小、換聲音的設定、換容器；從 1970 年算起、長度無限的直播；網頁會做的各種事隨機做一輪 | `cargo test -p media --test it chunks` |
| | 聲音一律兩個聲道、一個取樣率，換的地方一個 frame 都不缺 | `cargo test -p media --lib -- audio_converter track_reader packet_times` |
| | 檔案的行為不變 | `cargo test -p media --test it player`；`cargo test -p media --lib a_few_places` |
| 網頁看到的 | 屬性、方法、丟的錯和順序、事件的順序；`abort()`、`remove()`、`endOfStream()`、`duration`、`changeType()`、`setLiveSeekableRange()`；滿了是 `QuotaExceededError`；一次只拆一點，中間可以做別的 | `cargo test -p dom_js --test it media_source`；`cargo test -p dom_api --test it media_source` |
| | URL 撤銷了的、被別的元素拿走的、放掉的、文件或 frame 不在了的；沒有人拿著時什麼留著它 | `cargo test -p dom_js --test it media_source`；`cargo test -p dom --test it media_source` |
| | 元素和 player 接起來：開始之前或之後給的、可以跳到哪裡、每個 `SourceBuffer` 各自放在哪裡、錯誤 | `cargo test -p renderer --lib -- media_source where_it_can_be_sent` |
| 字幕的軌 | `<track>`、`addTextTrack()`、清單的順序、模式、事件；要用到的檔案說失敗，不發請求；自動選哪一條 | `cargo test -p dom_js --test it text_tracks`；`cargo test -p dom_api --test it text_track` |
| 整條路 | 四個播放器播 HLS、DASH 和直播，21 種 | `python3 scripts/test.py players`；工具自己的測試：`python3 scripts/players/players_test.py` |
| | 視窗裡看得到的：一段一段給、等著、自己接著播、先給後面的、拿走一段、換成小的和另一種格式的、說播完了 | `python3 scripts/test.py scenarios media-source`；`about:demo` 的「Piece by piece」 |
| | 上游的 WPT | `python3 scripts/test.py wpt media-source html/semantics/embedded-content/media-elements html/dom/reflection-embedded.html` |

## 做過的檢查

機器：Linux 是筆電（Ryzen AI 9 HX 370，Radeon 890M，Fedora 45），影片由 CPU 解；macOS 是 MacBook Air（M4，macOS 26.7.3）；Windows 是桌機（i9-13900K，RX 7900 XTX，Windows 11，59.94 Hz）。沒寫平台的是 Linux。

**測試**

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace`（Linux，`2f8c5441`，併進 Windows 的結果後再跑一次） | 兩次都是 10,501 個通過、0 個失敗、跳過 4 個（手動跑的） |
| `cargo test --workspace`（macOS，`5c1a7f76`） | 10,502 個通過、0 個失敗、跳過 12 個；其中用硬體解碼的 8 個另外一次一個跑，都過 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 都過 |
| WPT 的 `media-source`、`html/semantics/embedded-content/media-elements`、`html/semantics/interfaces.html`、`html/dom/reflection-embedded.html`、`dom/nodes/Node-cloneNode.html` | 229 個測試、11,416 項檢查，照預期 |
| WPT 的 `media-source`（macOS、Windows） | 57 個測試、628 項檢查，照預期 |
| 情境 `media-source`、`audio`、`video`、`video-controls`（Linux、macOS） | 都過；`media-source` 在 macOS 和 Windows 上也用真的視窗跑過 |
| `test.py players`（三個平台；Linux 和 Windows 上也用 Chrome 152 跑過） | 21 種都過；Linux 和 Windows 上連跑四輪都過，一輪約 40 秒 |
| `test.py players --gpu-decode`（macOS、Windows） | 21 種都過，20 種由硬體解，沒有中途換成軟體；macOS 上沒有掉畫面，Windows 上每一種最多掉一張。`videojs-live` 由 CPU 解：直播的那種不換畫質，video.js 一直停在 320 × 180（Chrome 裡也是），比由硬體解的下限（高 360）小 |

**WPT**

- 失敗的理由在各自的 `.ini`；`mediasource-append-buffer.html`、`mediasource-sequencemode-append-buffer.html`、`mediasource-activesourcebuffers.html` 和 Chrome 失敗的一樣。
- `mediasource-endofstream.html` 標成已知不穩定：測試在 `updateend` 之後隔一個 `setTimeout(0)` 才開始聽 `canplaythrough`，機器忙時播放的 thread 可能已經說過了（忙的時候 20 次有一次）。
- `media-source/` 裡頁面上的、沒有收的 18 份：要 VP8 的 7 份（`config-change-webm-*` 六份、`mediasource-invalid-codec.html`）；只試 VP8 和不寫 `codecs` 的 MP4 的 4 份（`SourceBuffer-abort*.html`）；不寫 `codecs` 的 `-play-without-codecs-parameter.html`；要 `AudioContext` 的 2 份；要 `audio/aac` 或 `audio/mpeg`、`audioTracks` 那一類、IAMF 的各 1 份；時過時不過的 `last-frame-dimensions.html`（Chrome 和 Safari 也不過：一張圖只有 2 微秒，播完的通知可能比最後一張換了尺寸的先到）。
- 字幕的軌（`media-elements` 的 `interfaces/` 和 `track/`）試了 175 份，收了 43 份。剩下的都要讀 WebVTT 或 `VTTCue`；另外 4 份雖然過，但是只因為什麼都沒做，沒有收。

**真的播放器和網站**

`ffmpeg` 做的 40 秒、三種畫質（1280 × 720、640 × 360、320 × 180）的串流，每一個都做：播放、換到最低和最高畫質、往後和往前跳、暫停、播完、重播。

| | hls.js 1.7.5 | dash.js 5.3.0 | Shaka Player 5.4.0 | video.js 8.24.1 |
| --- | --- | --- | --- | --- |
| HLS（TS、fMP4、聲音分開） | ✅ | | ✅ | ✅ |
| DASH（MP4、WebM、一個檔案、有索引的） | | ✅ | ✅ | ✅（沒有試 WebM 和一個檔案的） |
| 直播（TS、fMP4、DASH），38 秒 | ✅ | ✅ | ✅ | ✅ |
| 有字幕的（字幕不顯示） | ✅ | ✅ | ✅ | ✅ |

- 網站：YouTube（一般的影片、直播）、hls.js、dash.js、Shaka Player、http-streaming 的示範頁、videojs.org 的首頁、Vimeo 都播得出來。Vimeo 上加密的影片不行（EME 不在這份）。
- 一開始播不出來的只有兩個，都是因為沒有字幕的介面：dash.js 播有字幕的串流時要 `textTracks` 和 `addTextTrack()`，videojs.org 的播放器（video.js 10）要 `<track>` 的 `track`。
- `test.py players` 抓得到這種錯：拿掉 `addTextTrack()`，只有 dash.js 播有字幕的失敗；不理 `timestampOffset`，三個直播都失敗。

**換畫質時停不停**

- Windows，本機的串流（hls.js 播 TS，Shaka Player 播 MP4 和 WebM；60 fps，每一張有編號，每秒閃一次、同時嗶一聲）：在視窗裡播 27 秒，1280 → 320 → 1280 → 320 → 1920 換四次，兩次平順地換、兩次當場換，錄下視窗和 machopo 的聲音。

  | | 一張最久停 | 色條 | 嗶聲減閃光的中位數 |
  | --- | --- | --- | --- |
  | machopo，CPU（七次） | 33 到 67 ms | 沒有變 | −15 到 −2 ms |
  | machopo，顯示卡（三次） | 50 到 67 ms | 沒有變 | −12 到 −11 ms |
  | Chrome 152（三次） | 934 到 1,969 ms（當場換時） | 沒有比 | −49 到 −21 ms |

  顯示卡和 CPU 之間換（320 的由 CPU 解）看不出來。當場換時，聲音有時小聲 20 到 30 ms，Chrome 也會。
- macOS（`perf`），本機的串流，每秒 30 張：hls.js 的 MP4、dash.js 的 WebM、Shaka Player 的 MP4，640 × 360 和 1280 × 720 之間各換三、四次，兩張之間最久 56 毫秒（一張該停 33 毫秒），由硬體或 CPU 解都是，一張都沒掉。
- **在 YouTube 手動換畫質時，影片會變白一下**，不是 `MediaSource`：它拆掉舊的 `MediaSource`、換一個新的，中間它的 script 一邊改 DOM 一邊讀 layout。它的樣式表有 50 條 `:has()`，有它時 machopo 任何改動都整份重算（`docs/limitations.md` 的「影音」和「Invalidation」），所以比 Chrome 久。不在這份處理。

  | 變白或停住多久 | machopo | Chrome 152 |
  | --- | --- | --- |
  | Windows，在設定選單裡點 | 684 到 918 ms | 最多約 150 ms |
  | Windows，用播放器的 API 換 | 234 到 450 ms | 50 到 134 ms |
  | macOS，沒有視窗 | 200 到 700 ms | 50 到 200 ms |
  | macOS，視窗 | 200 到 400 ms | — |

  - 從點選單到舊的影片拿掉、到新的開始播：Windows 上是 660 和 777 ms；在頁面上把那 50 條刪掉之後是 21 和 91 ms，Chrome 是 21 和 97 ms。
  - 資料來了之後，拆開、解碼到畫出第一張是 25 到 65 ms（macOS）。一張都沒掉，由 CPU 解也一樣久。
  - 影音對得上（Windows，錄視窗和聲音）：嗶聲減閃光的中位數 −21 到 −3 ms，Chrome −20 和 8 ms，換完之後也一樣。
  - YouTube 自己換畫質（沒有手動選）沒有特別試。
- YouTube 播不到約 5 秒就換畫質會從頭播，Chrome 也一樣，兩邊收到的事件順序相同（macOS）。
- 開 YouTube 的頁面時（Linux，release），main thread 最久停 0.76 到 1.29 秒，都在前 4 秒，同一台的 Chrome 是 0.34 到 0.36 秒；影片在 1.2 到 1.4 秒開始播（Chrome 0.9 到 1.3 秒），284 張一張都沒掉。停最久的是網頁自己的 script，和它一邊改 DOM 一邊讀 layout（一個 task 裡重算 style 318 次，共 0.33 秒），不是 `MediaSource`，不在這份處理。

**顏色**

同一部影片（綠色、沒寫色彩）畫到 canvas，讀綠色那一格的 G：216 是照 BT.709 換算的，255 是 BT.601。

| | Chrome 152，MSE | Chrome 152，檔案 | machopo，MSE | machopo，檔案 |
| --- | --- | --- | --- | --- |
| MP4，320×180 | 216 | 255 | 216 | 255 |
| MP4，1280×720 | 216 | 216 | 216 | 216 |
| WebM，640×360 | 255 | 255 | 216 | 255 |
| WebM，1280×720 | 255 | 255 | 216 | 216 |
| WebM 拿掉色彩標記，640×360 | 216 | 255 | 216 | 255 |
| WebM 拿掉色彩標記，1280×720 | 216 | 255 | 216 | 216 |

- `ffmpeg` 做的 WebM 有色彩標記（`Colour`），裡面只有範圍、沒有矩陣：Chromium 看到標記就照它的，等於沒說，最後照 Skia 的預設，是 BT.601。
- macOS 上由硬體解時也對：同一個時刻三種大小的每個值，硬體和 CPU 解的都一樣，不同大小之間大片單色的地方差 0。YouTube 的一部影片從 360p 到 2160p 五種畫質，畫面平均的綠色是 104.2 到 104.9。
- Windows 上由顯示卡解時，換畫質前後的顏色也一樣；YouTube 的另一部影片在四種畫質都一樣，也和 Chrome 的一樣。

**看和聽**（使用者，macOS）：`about:demo` 的「Piece by piece」和 YouTube 的一部影片，都正常。Windows 上是錄下視窗和聲音量的。

**效能**：聲音滿 12 MiB（14 分鐘、4 萬張）時，插入一張 0.5 µs、讀一張 0.15 µs，算一次大小 0.2 到 1 ms（一次 `appendBuffer()` 算一次）。`buffered` 全部算一次 0.8 ms，所以算好留著，有變才重算。拆一段要多久在 `details.md`。

**找到、改掉的**（留下對之後有用的）

- **網頁移到 0 的那一張變成 -1 微秒**，被 append window 丟掉，整組就沒了（videojs.org 的開頭 4 秒）：檔案的時間往下捨，網頁給的秒數四捨五入，兩邊對不上。現在都往 0 捨，和 Chromium 一樣；離整數不到 1 奈秒的當成那個整數，因為大部分的小數 `f64` 都寫不準。
- **新的一段從舊的一組中間開始時，留下 0.1 秒的洞**：解碼順序在後、播的時間卻比較早的幾張 B-frame 也得丟掉，原來當成缺資料，播到那裡就一直等。被新的一段自己蓋掉的不算缺，網頁 `remove()` 的才算。
- **新的 key 落在舊的一組中間、舊的那組裡先解但更晚才播的會留下來**，兩組的時間交錯（隨機的測試找到的，規範沒管到）：舊的那組從新的起點之後全部截斷。
- **player 手上已經有一半以上時，再來的就不讀了**：沒有在播的話永遠說不出 `Ready::Enough`，`canplaythrough` 不來，`autoplay` 也不會開始。只有機器很忙時才碰得到。
- **拖曳之後正在讀的那組被截短，會卡在那裡**，不去看後來蓋住目標時間的那組（mutation test 找到的）。
- **WebM 的一個 cluster 裡，不同的軌之間時間可能往回走**：FFmpeg 做的檔案就這樣（聲音在 1,961 ms 之後是影像的 1,960 ms）。Chromium 不收；這裡和 Firefox 一樣，只看同一條軌的。
- **一片裡的 frame 要照解碼的時間先後放進去**，不是照檔案裡的先後：`sequence` 的位置由最先放的那一張決定。
- **html5ever 對一般的結束標籤不呼叫 `TreeSink::pop`**，parser 不知道 `</video>` 到了，所以 `<track>` 的自動選擇一律用 task（`README.md` 第 7 條）。

- **`test.py players` 裡 dash.js 的「播完」有時不算**（Windows 上找到的）：它每 200 ms 看一次到了清單說的結尾沒有，影片的聲音比清單說的多 7 到 10 ms，剛好在那中間看時，它就自己暫停、退回半秒，影片不會 `ended`。machopo 60 次有 4 次，Chrome 有 12 次。它自己停在最後 0.6 秒裡、也不在跳，現在也算播完，兩邊都是 60 次全過。

**路上找到、和這份無關的**，都另外 commit：

- `ipc`：Browser 讀完 renderer 的一段資料時，先標成關掉、再送 `PipeClosed`，IO thread 剛好在這中間醒來就先收回那塊共用記憶體，renderer 當成壞訊息而結束。WPT 的 `FileAPI/url/url-format` 20 次有 5 次。TLA+ 的模型本來就有這個反例（`close_after_free`），是程式沒有照做。
- canvas 的 `rgba(0, 0, 255, 0.9)`：兩條解析顏色的路算出來的透明度差 1，debug build 會停在那裡。
- `style_resolver` 的 `merge_hot_from_promotes_reused_entries_and_skips_one_shots` 在 macOS 上約一成失敗，Linux 的 CI 上也失敗過：快取用規則的記憶體位址決定放哪一格，測試要留的那一筆可能被擠掉。改成用最後放進去的兩筆。
- `browser` 的 `a_picture_is_read_whatever_else_is_said` 在 CI 上失敗過一次：測試送出一個沒有人要的回答，沒有等它被讀到，機器忙時接著的第一次讀取會拿它當自己的回答。改成等它被讀到：同時跑 24 個、只給 3 個核心時，修之前 12,389 次失敗 1,645 次，修之後 11,708 次都過。
- `shell` 的 `a_signal_ends_machopo_as_closing_it_does` 放在 shell 的背景工作（`&`）裡跑一定失敗，沒有改：背景工作忽略 SIGINT，machopo 繼承了就照設計不理它。

**不穩定的測試**，都找到原因、改好了：

- 隨機的測試換 seed 另外跑：player 的 7,000 個都過；和對照版比的 48,000 輪有 4 次對不上，錯的是對照版，改了之後 600,000 輪都一樣。
- 新測試在忙的機器上不穩定的五個，都是測試的問題：等 `Future`，但是可能直接就 `Enough`；解碼落後時沒人用到的圖本來就會略過（兩個）；測試自己的收尾和斷言搶先後；一邊給一邊讀，還沒讀到的 B-frame 當成看過了（`docs/limitations.md`）。前四個改了之後同時跑 32 或 40 個，共 400 次和 1,000 多次都過。

**mutation test**

最後除了兩個等價的（同樣的設定再說一次時不重開解碼器；換了先後、結果一樣的）都抓得到，有的是測試卡住、到時限才算。第一次沒抓到的，多半補了測試；弄壞的是多餘的程式時，把那段程式拿掉。

| 弄壞的 | 條數 | 第一次漏的 |
| --- | ---: | ---: |
| 拆 MP4 和 WebM | 150 | 13 |
| 排進軌、記憶體的上限、時間的捨法 | 164 | 21 |
| 播放流程、中途換設定、色彩 | 263 | 30 |
| `MediaSource` 和它的事件、`changeType()`、直播的範圍 | 157 | 22 |
| 字幕的軌 | 53 | 6 |
| `test.py players` 自己、`ipc` 的修正 | 38 | 0 |

**沒有試的**

- Windows 上沒有跑 `cargo test --workspace`：那裡跑的是上面寫了 Windows 的那幾項。
- Linux 和 Windows 上沒有人用眼睛和耳朵看過，只有自動測試、量測、錄影和截圖。
- 硬體解碼的 4K 換畫質，除了 YouTube 的那一部。
- 播幾個小時的直播：最久 38 秒，另外有時間從 1970 年算起、一直拿掉播過的測試。

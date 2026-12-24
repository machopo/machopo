# RFC 0260 的進度：`<audio>` 和播放流程

開始日期：2026-12-22

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a `cpal` 的原型：macOS | 完成：能用；內建喇叭晚約 12 ms，是 `cpal` 少算的 `stream latency`，`<video>` 之前再處理 | 2026-12-22 |
| 1b `cpal` 的原型：Linux | 完成：能用，要指定 buffer，睡眠之後要重開；內建喇叭晚約 2 到 3 ms | 2026-12-22 |
| 1c `cpal` 的原型：Windows | 完成：能用，換裝置時一定要重開；喇叭晚多少看裝置：DELL 螢幕的耳機孔約 5 到 12 ms，Realtek 的耳機孔約 32 到 39 ms，系統沒有給可以補的數字 | 2026-12-23 |
| 1d 「要了才給」的原型 | 完成，40 ms 一段：Linux 來得及；macOS 來得及，核心剛好佔滿時餘裕很少；Windows 最忙時來不及，提高優先權就來得及。已決定的事項第 6 條因此改成 Windows 和 macOS 在第 1 段就提高 | 2026-12-23 |
| 1e `ipc`：Browser 和它自己的 child 之間再開一條通道（三個平台） | 完成（`Link::channel_to_peer`） | 2026-12-23 |
| 1f `protocol` 的訊息；`audio` crate：混音、聲道、取樣率、假的裝置、時鐘 | 完成 | 2026-12-23 |
| 1g `audio` 的 `cpal` 裝置：重開、換裝置、睡眠 | 完成，三個平台 | 2026-12-23 |
| 1h 接起來：renderer 的聲音的 thread、`browser`、上限、`--disable-audio-output`、提高優先權（Windows、macOS） | 完成（提高優先權之後，忙的 thread 是核心的三倍時也來得及：Windows 96 條、macOS 30 條） | 2026-12-23 |
| 2a `media` crate：資料來源、拆檔案和解碼的介面、Symphonia 的 MP3 和 WAV、`canPlayType` 的表 | 完成 | 2026-12-23 |
| 2b `media` 的 player：`Media` thread（上限、排隊、收掉）、解好的先放著、交給聲音輸出、時鐘、播完 | 完成 | 2026-12-23 |
| 2c 請求：`audio` 的 destination、CSP 的 `media-src`、Mixed Content、不壓縮、`Sec-Fetch-Dest` | 完成（元素送請求時去問的那一邊在 2d、2e） | 2026-12-23 |
| 2d 元素（`dom`、`dom_api`）：選 `src`、狀態、事件、`play()`、`pause()`、音量、不被回收 | 完成 | 2026-12-23 |
| 2e 接起來（`renderer`）：發請求、元素和 player 之間、文件不在了時關掉 | 完成 | 2026-12-23 |
| 2f autoplay：規則、Permissions Policy、同一個網站換頁、`--autoplay-policy` | 完成 | 2026-12-23 |
| 2g WPT、情境、整段的檢查 | 完成 | 2026-12-23 |
| 3a ORB 記住媒體的網址，從中間要才放行 | 完成 | 2026-12-23 |
| 3b `media`：自己拆 MP3，和 Symphonia 逐個 packet 比對；拆檔案的跳 | 完成 | 2026-12-23 |
| 3c `media`：player 的跳；FLAC、Ogg Vorbis | 完成 | 2026-12-23 |
| 3d 請求：快取、停下來和用 `Range` 接下去、同一個檔案的檢查 | 完成 | 2026-12-23 |
| 3e 元素：`currentTime`、`fastSeek()`、`seekable`、`buffered`、`seeking` 和 `seeked` | 完成 | 2026-12-23 |
| 3f `loop`，無縫 | 完成 | 2026-12-23 |
| 3g WPT、情境、整段的檢查 | 完成 | 2026-12-23 |
| 4a 滑桿：用滑鼠拖，由左到右和由右到左 | 完成 | 2026-12-23 |
| 4b 改速度的聲音：WSOLA、重新取樣、時鐘 | 完成 | 2026-12-24 |
| 4c `playbackRate`、`defaultPlaybackRate`、`preservesPitch`、`controls`、`controlsList` | 完成 | 2026-12-24 |
| 4d 控制列 | 完成 | 2026-12-24 |
| 4e WPT、情境、整段的檢查 | 完成 | 2026-12-24 |
| 5a `media`：FFmpeg 的解碼器；Ogg 裡的 Opus | 完成 | 2026-12-24 |
| 5b `media`：自己拆 MP4，連同分段的；AAC | 完成 | 2026-12-24 |
| 5c `media`：自己拆 WebM（Opus、Vorbis） | 完成 | 2026-12-24 |
| 5d `media`：`.aac`（ADTS） | 完成 | 2026-12-24 |
| 5e WPT、情境、整段的檢查 | 完成 | 2026-12-24 |

**第 3 段起，Windows 和 macOS 等整份做完再一次測**（2026-12-23）。第 3 段沒有動到 `audio`、`ipc` 這些碰系統的 crate，第 4 段只把 `audio` 的重新取樣搬進 `media_base`；兩段都沒有平台專屬的程式。期間每一步照樣在 Linux 上跑 `media` 在這兩個 target 的 clippy。CI 只有 Linux，所以在那之前這兩個平台上沒有東西會抓到問題。2026-12-24 兩個平台都做完了，都正常（「第 3 到 5 段在 macOS 上」和「第 3 到 5 段在 Windows 上」）。各跑了：

- `cargo test --workspace`、`python3 scripts/test.py scenarios audio`。
- 人聽 `about:demo` 的 `<audio>`：播、拖曳、勾「Again and again」之後接回開頭有沒有空隙；用它自己的控制列播、拖進度和音量、從「⋮」換速度；「File」換成 AAC 和 Opus 各播一次（FFmpeg 的解碼器在這兩個平台上第一次用在頁面裡）。這兩個聽得到一點和 WAV 不同的雜音是正常的：檔案壓縮時就有。

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| renderer 的聲音：要通道、答 Browser 要的、拖曳、音量、沒有人聽得到時 | `cargo test -p renderer --lib -- audio_output sound` |
| Browser：接上 renderer、它結束、壞的請求、名額、要第二次 | `cargo test -p browser --lib -- audio_service sound a_renderer_in_this_process_plays a_renderer_there_is budgets` |
| 真的 renderer process 播的聲音從 Browser 的裝置出來 | `cargo test -p browser --test it audio_output` |
| 拆檔案和解碼：和 `ffmpeg` 解出來的一樣、長度、標籤、一次只來一點、斷線、壞的檔案、`canPlayType` 的表 | `cargo test -p media` |
| FLAC、Ogg：解出來的和 `ffmpeg` 一樣；拖到每一種位置；接在一起的、有兩條聲音的、對照表是錯的、讀到一半被打斷的 | `cargo test -p media --test it -- flac ogg broken` |
| Opus：開頭和結尾不播的、解碼器留著的、聲道的順序、跳到每一種位置、壞掉的一包 | `cargo test -p media --test it opus`；`cargo test -p media --lib opus` |
| MP4：目錄在前或在後、同一件事的各種寫法、edit list、iTunes 的長度、分段的（有沒有 `sidx`、長度）、跳到每一種位置、不準的時間；AAC 的三種 | `cargo test -p media --test it -- mp4 aac broken`；`cargo test -p media --lib` |
| WebM：索引在前、在後、沒有，說不說長度，一個 block 有好幾包，開頭和結尾不播的，聲音比畫面晚開始，不準的時間，跳到每一種位置，沒寫長度的什麼時候知道 | `cargo test -p media --test it -- webm broken of_a_webm`；`cargo test -p media --lib -- ebml vorbis` |
| `.aac`：和同一段聲音在 MP4 裡時一樣，HE-AAC 的兩種，有沒有檢查碼，長度，跳到每一種位置，不一樣的 frame；跳了之後沒有留下前面的聲音 | `cargo test -p media --test it -- adts mp3_seek broken`；`cargo test -p media --lib -- adts` |
| AAC 和 Opus 在頁面裡播得出來、和 WAV 一樣長 | `python3 scripts/test.py scenarios audio`；`python3 scripts/test.py wpt mimesniff/media/` |
| 下載：留多少、停下來、從中間接下去、沒有 `Range` 或不知道長度的伺服器、斷線、檔案換了、轉址到別的地方 | `cargo test -p media --test it download`；`cargo test -p renderer --lib -- media`；`cargo test -p browser --test it -- audio_element` |
| player 的跳：暫停中、播放中、沒有人聽得到時、還在等資料時、連跳好幾次、跳到最後、估的位置；全部下載完才知道的長度 | `cargo test -p media --test it player_seek` |
| `loop`：每一輪逐個 sample 相同（WAV、MP3、FLAC、Ogg）、接縫的時間、半路打開和關掉、暫停、沒有人聽得到、開頭來得晚或要不回來；事件的順序；從裝置出來的聲音沒有空隙 | `cargo test -p media --test it player_loop`；`cargo test -p dom --test it -- media`；`cargo test -p renderer --lib -- media_player`；`cargo test -p browser --test it -- a_sound_that_loops_has_no_gaps`；`python3 scripts/test.py scenarios audio` |
| 元素的拖曳：事件和狀態照 Chrome 的順序；檔案的資訊還沒來時設的、連設好幾次、拖到最後、播完再播、拖曳中斷線；`seekable`、`played`；不知道長度的檔案 | `cargo test -p dom --test it -- media`；`cargo test -p dom_api --test it -- media`；`cargo test -p renderer --lib -- media_player`；`cargo test -p browser --test it -- where_a_page_sends_its_sound`；`python3 scripts/test.py scenarios audio` |
| MP3：和 Symphonia 拆的一樣；拖曳到讀過的地方是準的，沒讀過的估得多準；WAV 的拖曳 | `cargo test -p media --test it -- mp3 wav broken`；`cargo test -p media --lib` |
| player：播、暫停、接著播、聲音不夠時等、播完、沒有人聽得到、排隊和上限、關掉時全部放手 | `cargo test -p media --test it player`；`cargo test -p media --lib` |
| 請求：`Sec-Fetch-Dest: audio`、不壓縮、轉址升級成 `https:`、問 `media-src`、網址裡的帳號密碼、DevTools 的類型 | `cargo test -p net -p site -p protocol`；`cargo test -p browser --lib -- credentials`；`cargo test -p renderer --lib -- network_agent` |
| 元素：選來源、狀態、事件的順序、`play()` 的 promise、音量、離開文件、不被回收 | `cargo test -p dom --test it -- media`；`cargo test -p dom_api --test it -- media`；`cargo test -p dom_js --test it -- media_elements a_window_gone` |
| autoplay：這個 frame 和祖先的操作、`allow=autoplay`、剛開的視窗、同一個網站換頁、別的網站和網址列、`--autoplay-policy` | `cargo test -p dom --test it -- media`；`cargo test -p browser --test it -- autoplay`；`cargo test -p browser --lib -- a_user_acts_in users_acting a_page_is_held`；`cargo test -p shell --bin machopo -- when_pages`；`python3 scripts/test.py scenarios audio` |
| `<audio>` 從伺服器的檔案到裝置：播完、請求的標頭、播不了的檔案、斷線、`<source>`、CSP、`blob:`、離開頁面 | `cargo test -p browser --test it -- audio_element`；`cargo test -p renderer --lib -- media_player media_elements_file` |
| ORB：從中間要一個檔案，從頭看過的那個文件才放行 | `cargo test -p net -- orb media_urls`；`cargo test -p browser --lib -- media_urls the_middle_of` |
| 改速度的聲音：純音的音調和雜音、長度、換速度時沒有「啪」、聽到哪裡、要先解多少、暫停、跳、循環、沒有人聽得到時 | `cargo test -p media --lib`；`cargo test -p media --test it player_rate`；`cargo test -p media_base` |
| `playbackRate`、`defaultPlaybackRate`、`preservesPitch`、`controls`、`controlsList` | `cargo test -p dom -p dom_api -p dom_js -p renderer media`；WPT 的 `volumechange-ratechange-queue-task.html`、`controlsList.tentative.html`、`preserves-pitch.html`；情境 `audio` |
| 控制列：有哪些、跟著元素的狀態、太窄時藏哪些；滑鼠和按鍵；頁面收到哪些事件；樣子和大小 | `cargo test -p dom -- media_controls`；`cargo test -p dom_api --test it media_controls`；`cargo test -p style --test it parts`；`cargo test -p layout --test it an_audio_with_controls`；`python3 scripts/test.py wpt html/rendering/`；`python3 scripts/test.py scenarios audio` |
| 滑桿：按、拖、放開、在外面放開、拖的時候被停用；由左到右和由右到左；事件的順序；方向鍵；把手和軌道跟著值動 | `cargo test -p dom_api -- controls slider`；`cargo test -p dom --test it ua_shadow`；`cargo test -p layout --test it a_ranges_thumb`；`cargo test -p paint --test it range`；`python3 scripts/test.py scenarios demo-forms`；`python3 scripts/test.py wpt pointerevents/` |
| DevTools 看到的聲音的請求 | `cargo test -p shell --test it -- a_sound_files_request_is_told` |
| 原型的四個條件 | `prototype/README.md` 的指令，三個平台 |
| 混音、每一種聲道數、轉取樣率、暫停、拖曳、音量、答得太晚、名額、壞的請求 | `cargo test -p audio`；`cargo test -p protocol --lib audio` |
| 真的裝置：開、時間、換裝置、沒有裝置、伺服器斷線、睡眠 | `cargo run -p audio --example play -- 60 0.02`，三個平台；邊放邊換預設的裝置、拔耳機、睡眠（`crates/audio/README.md` 的「測試」） |
| 混音的 thread 和 callback 之間的記憶體順序 | `CARGO_TARGET_DIR=target/miri cargo +nightly-2026-10-01 miri test -p audio --lib -- two_threads` |
| Browser 要了，renderer 40 ms 之內答得出來 | `pull-prototype/README.md` 的指令，三個平台；1h 之後在 Windows 和 macOS 上用 machopo 自己再量（有 sandbox、真的解碼、優先權提高） |

## 做過的檢查

### 1a `cpal` 的原型：macOS

2026-12-22，MacBook Air（Apple Silicon）、macOS 26.7.3，內建喇叭 48 kHz。

- **條件 1（不改裝置）過了**：`play` 播之前、播的時候、之後，`macos_format.swift` 問到的取樣率、physical format、buffer 都一樣。只試過裝置在 48 kHz 時。
- callback 每次 512 個 frame（10.7 ms），4 秒裡最長的間隔也是 10.7 ms；`cpal` 說的延遲固定是 12.9 ms。
- **`cpal` 少算 `stream latency`**：喇叭 556 個 frame（11.6 ms）、麥克風 2,399 個（50 ms），數字是 `macos_format.swift` 問 Core Audio 的。
- **callback 拿鎖會卡死**：原型第一版的主 thread 拿著統計的鎖去問 Core Audio 預設的裝置，callback 在等那把鎖，Core Audio 在等 callback，約 2 秒就整個停住（`sample` 看到兩條 thread 互等）。改成問完才拿鎖。
- **條件 2（時間準、不漂）過了：內建喇叭比說的晚 12.2 ms，幾乎全是 `cpal` 沒算的 `stream latency`**。用有線的 USB 麥克風 AT2020USB-X 錄（它的 `stream latency` 是 0），照 RFC 的算法（callback 當下加 `cpal` 的延遲）：

  | 錄音的 | 幾聲 | 晚多少（中位數，全部的範圍） |
  | --- | --- | --- |
  | AT2020 | 45 | 12.16 ms，12.12 到 12.19 |
  | AT2020，對照：故意晚 30 ms 播 | 19 | 42.15 ms，42.11 到 42.19 |
  | 內建麥克風 | 25 | 42.26 ms，42.20 到 42.38 |

  - 12.16 ms 是喇叭、AT2020 兩邊的誤差和聲音走過去的時間加起來，所以喇叭這一邊在 20 ms 以內。減掉喇叭的 `stream latency`（11.58 ms，Chromium 有加）剩 0.6 ms：補上這一項就準了，系統給的這個數字是對的。
  - **內建麥克風不能拿來量喇叭**：它比 AT2020 晚 30.1 ms，自己卻報 50 ms。所以只有它的時候分不出喇叭晚多少；那時用按鍵聲估的（喇叭約 31 ms 減鍵盤自己的延遲）是上限，和這次的不衝突。
  - **30 分鐘不漂**（用內建麥克風錄的）：每 10 秒一聲，180 聲都錄到，1,790 秒差 0.06 ms；一聲和一聲之間 42.14 到 42.41 ms。中間沒有斷音，callback 的時間離直線最多 0.26 ms（喇叭）。跑完裝置的設定也沒變。
- **`cpal` 自己的 `playback` 比 RFC 的算法晚 11.65 ms**，正好是一個 buffer 加 safety offset：它把 Core Audio 給的「這段要出去的時間」當成現在，又加了一次。用它自己的時刻會多算。
- **條件 3（換裝置、睡眠再醒來）過了**，都不用自己重開 stream。
  - 選了「睡眠」、但 2 秒後就被觸控板叫醒，系統沒有真的睡著（`pmset -g log` 只有螢幕關和開，沒有 `Sleep`）：聲音停 2.4 秒後自己回來，`cpal` 回報一次 `Xrun`，沒有 `DeviceChanged`，不用重開 stream，之後 118 秒都正常。
  - **真的睡著再醒來：過了**。闔上螢幕，聲音馬上停，5 秒後系統睡著（`Clamshell Sleep`，18 秒），打開之後 1 秒內自己回來，不用重開 stream，`cpal` 說的延遲還是 12.92 ms。這次 `cpal` **什麼都沒有回報**（沒有 `Xrun`、沒有 `DeviceChanged`），所以要知道「聲音停了」只能看 callback 有沒有來。
  - 睡著的時間不算在 `Instant` 裡（系統睡 18 秒，前後兩行只差 1 秒），和 CoreAudio 的 `mHostTime` 是同一個時鐘，醒來之後兩邊還是對得上。
  - **換預設的裝置：過了**。播的時候在 AirPods Pro 和內建喇叭之間換了 5 次，最後一次耳機真的斷線（系統的裝置清單裡沒有它了）：每次斷 331 到 427 ms 就自己接到新的裝置，耳朵聽到的也是跟著換。`cpal` 每次回報一個 `DeviceChanged`。
  - 換的時候延遲從 170.7 ms（AirPods）跳到 12.9 ms（喇叭）或反過來，所以延遲要每次 callback 重新拿，不能只在開的時候記一次。AirPods 報的 170.7 ms 準不準沒有量。

### 1b `cpal` 的原型：Linux

2026-12-22，Framework Laptop 13（AMD Ryzen AI 300）、Fedora 45、Linux 7.3.9，音效服務是 `PulseAudio (on PipeWire 1.6.12)`，內建喇叭 48 kHz。

- **建置只要 ALSA 的開發套件**：沒有裝 `libpulse` 的，編得過，預設的 host 就是 PulseAudio。執行檔只連結 `libasound`。
- **一定要自己指定 buffer**：用 `BufferSize::Default` 時延遲是 2,000 ms（PipeWire 的 `pulse.default.tlength`）。指定之後（播無聲的，各 6 秒）：

  | 一次 callback 幾個 frame | `cpal` 說的延遲 | callback 最長的間隔 |
  | --- | --- | --- |
  | 256 | 約 16 ms | 6.3 ms |
  | 512 | 約 33 ms | 11.7 ms |
  | 1,024 | 約 64 ms | 22.1 ms |

- **第一個 callback 說的延遲是 0**：`cpal` 還沒問過 server。開始播之後的第一個時間不能用。
- **條件 2（時間穩、不漂）過了，喇叭實際晚多少也量到了：約 2 到 3 ms**（都是 `--buffer 512`，內建喇叭，用有線的 USB 麥克風 AT2020USB-X 錄）。
  - **30 分鐘不漂**：每 10 秒一聲，180 聲都錄到，1,790 秒差 0.03 ms，每分鐘的中位數在 2.05 到 2.71 ms。
  - **比說的晚 2.28 ms**（中間九成 1.74 到 2.85，全部 1.00 到 10.46），喇叭和麥克風兩邊的誤差、聲音走過去的時間都在裡面，所以在 20 ms 以內，沒有看到 `cpal` 漏算的。另外短的兩次是 3.29 和 1.97 ms，故意晚 30 ms 的對照是 32.55 ms。
  - 不經過喇叭和麥克風（錄喇叭的 monitor，送去喇叭的數位訊號）差 0.04 ms，對照 29.87 ms。
  - 上面是照那一次 callback 說的延遲算的。照整段的直線算，同樣的 180 聲差到 9.94 ms；喇叭那一邊 callback 的時間離直線最多 19.45 ms，原因沒有查。所以要用每次 callback 說的，不能從開始播的時間推算。
  - 無線耳機的麥克風（Sony INZONE Buds，2.4 GHz）量到約 97 ms，多半是它自己傳輸的延遲，不能拿來量喇叭。
- **原型的量法修了一個錯**：錄音原本從播「嗒」的那個 callback 才開始留，之前都是 0。麥克風的值有固定的偏移時，從 0 跳上去的那一下被當成「嗒」，算出 -49.5 ms，故意晚 30 ms 也不變：是對照看出來的。改成提早就開始留，比對時扣掉偏移。macOS 的對照過了，那邊的數字不受影響。
- **漂移改成不受少數認錯的影響**：第一次的 5 分鐘有幾聲認錯，最多差 250 ms，用最小平方算出 5.82 ms。改成兩兩之間斜率的中位數，另外列出差 10 ms 以上的有哪些和每分鐘的中位數，真的跳一下時看得到。
- **條件 3（換裝置、睡眠再醒來）過了**，睡眠之後要自己重開 stream。
  - **換預設的裝置**：播的時候拔掉無線耳機的接收器、插回去、在系統設定改成喇叭、再改回耳機，四次都由 PipeWire 自己改接，stream 不用重開，callback 最長的間隔是 79、26、72、37 ms，耳朵聽到的也是跟著換。`cpal` **什麼都沒有回報**。`cpal` 說的延遲跟著變（耳機約 38 ms，喇叭約 32 ms）。
  - **睡著再醒來**：闔上螢幕，系統睡了 9 秒（`PM: suspend entry` 到 `suspend exit`），醒來之後 `cpal` 回報 `StreamInvalidated`（PulseAudio disconnected），stream 不會自己回來；原型下一次檢查時（每秒一次）重開，就有聲音了。之後約 10 秒裡每秒少了幾個 callback（86 到 91 個，平常 94 個），可能有很短的斷音，沒有特別聽。
  - 原因是 `pulseaudio` 0.3.2 的 reactor：`poll` 被打斷時（`EINTR`）直接結束，不重試（`client/reactor.rs` 的 `run`）。把原型 `SIGSTOP` 再 `SIGCONT` 會看到一樣的結果，所以不只是睡眠。這時 `Host` 也壞了，問預設的裝置得到「沒有」，要連 `Host` 一起重建。
- **條件 4（和別的程式同時出聲）過了**：放歌的同時播，兩邊都接在同一個裝置上，耳朵兩邊都聽得到。
- **`Host` 丟掉之後連線不會關**：每個 `cpal::default_host()` 是一條到 PulseAudio 的連線和一條 thread，丟掉之後都還在。原型原本每秒建一個，約 70 秒後 server 說「too many client application connections」，那時別的程式也連不上。改成整個程式用一個，連線數就不再增加。
- 系統的音量設定裡，這條 stream 的名字是 `cpal-pulseaudio-` 加 process 的編號，`cpal` 不能改：使用者看到的不是 machopo，系統也記不住它的音量【推論】。

### 1c `cpal` 的原型：Windows

2026-12-22，Intel NUC 13 Extreme（NUC13RNGi9）、Windows 11 Home 26H2（26300.10251），host 是 WASAPI，裝置都是 48 kHz。預設的喇叭和麥克風是 2.4 GHz 無線耳機（Sony INZONE Buds）；有線的麥克風是 AT2020USB-X。

- **不用自己指定 buffer**：每次 480 個 frame（10 ms），延遲約 32 ms，三個真的裝置（INZONE、AT2020 的耳機孔、DELL 螢幕）、重開都一樣。`--buffer` 256 到 1,024 沒有差別，2,048 變成約 52 ms。callback 最長的間隔 14.9 ms（沒有換裝置、沒有睡眠時）。
- **第一個 callback 說的延遲是 0**，和 Linux 一樣：開始播之後的第一個時間不能用。
- **沒有找到 `cpal` 漏算的**（macOS 的那一項）：它有加上 `GetStreamLatency`，只是這幾個裝置都回 0（第一個 callback 的延遲正好是 0 看得出來）。32 ms 裡約 12 ms 是 buffer 裡還沒播的（1,056 個 frame，每次空出 480 個），其他約 20 ms 是 buffer 之後的，系統回報的播放位置已經算進去。再後面的（USB、DAC、喇叭自己的處理）有沒有算、差多少，要用麥克風量才知道。
- **輸出這一邊，RFC 的算法和 `cpal` 自己的 `playback` 一樣**（中位數差 0.00 ms，最多 0.45）。輸入那一邊 `cpal` 說的「現在」是舊的，最多差一個週期（10 ms），所以 Windows 上 `latency` 要看 `cpal's timestamps` 那一行。
- **條件 2（時間穩、不漂）過了；喇叭實際晚多少看裝置，Realtek 的耳機孔超過 20 ms**（下面的「喇叭實際晚多少」）。
  - 錄 DELL 螢幕這個輸出裝置自己的數位訊號（WASAPI 的 loopback），20 聲都錄到，差 0.79 ms；對照，故意晚 30 ms，變成 30.87 ms。這不含喇叭硬體的延遲。
  - **30 分鐘不漂**，同樣是錄裝置自己的數位訊號，每 10 秒一聲，兩個裝置同時各跑一份，各 180 聲都錄到，都沒有差 10 ms 以上的：

    | 輸出裝置 | 1,790 秒差 | 晚多少（中位數，全部的範圍） |
    | --- | --- | --- |
    | DELL 螢幕 | 0.01 ms | 0.87 ms，0.85 到 0.90 |
    | AT2020 的耳機孔（USB） | -0.02 ms | 1.34 ms，0.51 到 2.15 |
  - 沒有用 Steam 的虛擬音效裝置當對照：它的延遲每次開不一樣（42 或 51 ms），真正的卻沒變（從 callback 到錄到都是約 55.6 ms），故意晚 30 ms 只多出 21 ms。真的裝置沒有這個問題。
- **喇叭實際晚多少**（2026-12-23，有線耳機貼著 AT2020USB-X 的麥克風，每秒一聲，看 `cpal's timestamps` 那一行）：

  | | DELL 螢幕的耳機孔（AMD 的驅動） | 電腦的耳機孔（Realtek USB Audio，Realtek 自己的驅動） |
  | --- | --- | --- |
  | 只看送去裝置的數位訊號（loopback） | 0.60 ms | 16.69 到 16.82 ms（重開四次） |
  | 耳機加麥克風 | 34.48 ms，中間九成 34.46 到 34.51（46 聲） | 61.24 ms，中間九成 61.19 到 61.29（61 聲） |
  | 對照，故意晚 30 ms | 64.48 ms | 91.17 ms |
  | 減掉麥克風的，**耳機孔晚多少** | **約 5 到 12 ms** | **約 32 到 39 ms** |

  - **麥克風自己晚約 22 到 30 ms**，所以要分開量：錄滑鼠按鍵的聲音，和系統收到按下的時間（QPC）比，不經過任何喇叭。25 下都錄到，21.5 ms，全部在 20.5 到 22.5；再加上滑鼠自己傳過來的時間，沒有量，當成 1 到 8 ms【推論】。同一個量法拿來量耳機的「嗒」是 62.5 ms，`latency` 說 61.1 ms，對得上（「嗒」是漸漸變大聲的，按「開始」算會晚一點）。
  - **Realtek 的超過 20 ms，不靠麥克風和滑鼠的數字也成立**：兩個耳機孔用同一副耳機、同一支麥克風，差 26.8 ms，而 DELL 的不會比說的早，所以 Realtek 的至少晚 26.8 ms。
  - 多出來的 26.8 ms 裡，約 16 ms 在數位訊號就看得到，約 11 ms 在那之後的驅動或硬體。登錄檔裡沒有看到這個裝置掛了音效處理（APO）。沒有換成 Windows 內建的驅動試過。
  - **系統沒有說**：兩個裝置的 `GetStreamLatency` 都回 0，播放的位置（`IAudioClock`）也沒有算進去。Chromium（`audio_low_latency_output_win.cc`）和 Firefox（`cubeb_wasapi.cpp`）都是「寫了多少」減「播放的位置」，和 `cpal` 一樣，沒有另外補，所以在這個裝置上也會晚這麼多【推論，沒有量】。
  - DELL 那邊另外錄的 21 聲裡有 2 聲差了 100 ms 以上：前後有錄得很小聲的，多半是認成了別的聲音【推論】。上表的 46 聲沒有。
- **條件 3（換裝置、睡眠再醒來）過了**，換裝置時要自己重開 stream。耳朵聽到的都有回來，沒有雜音。
  - **換預設的裝置，不重開（`--keep`）：聲音會自己接過去，但是 `cpal` 說的延遲從此不對，而且越換越多**。在 INZONE 和 DELL 之間切換、拔掉再插回 INZONE 的接收器，斷 25 到 67 ms 就接上，每次回報一個 `StreamInvalidated`。說的延遲依序是 32、60、90、1,933、1,967 ms。這條 stream 的 buffer 是 1,056 個 frame（22 ms），不可能真的晚那麼多：`cpal` 拿「寫了多少」減「裝置播了多少」，改接時少掉的從此算在裡面【推論】。
  - **重開就對了**：換過去、換回來兩次，重開之後都回到 32 ms，callback 最長的間隔是 106 和 53 ms。原型每秒才檢查一次，重開之前聲音已經由系統接過去了。
  - **睡著再醒來**：系統進了 Modern Standby 14 秒（事件記錄的 506 到 507），醒來之後 1 秒內自己回來，不用重開，延遲還是 32 ms，只有醒來後有一次 callback 說 0。`cpal` **什麼都沒有回報**，和 macOS 一樣。睡著的時間**算**在 `Instant` 裡（前後兩行差 15 秒），和 macOS 不同。
  - 沒有試過：睡得更久、休眠、所有輸出裝置都不見。

### 1d 「要了才給」的原型

#### Linux

2026-12-22，同 1b 的 Framework Laptop 13（Ryzen AI 9 HX 370，24 條邏輯核心），接電源。`pull-prototype --seconds 20`，`--busy` 24 和 72：那麼多條不停的 thread，一半在複製記憶體。每一列是從「該要的時間」算到 PCM 在 Browser 手上，下一次要之前沒到的算來不及；共用的和第二條的，原本那條通道同時每秒收約 1 GiB 的別的訊息。同一次裡每一種同時跑。

| 怎麼走 | 優先權 | 一段 | 24 條：來不及，最慢 | 72 條：來不及，最慢 |
| --- | --- | --- | --- | --- |
| 共用現有的通道 | 一般 | 10 ms | 180 / 2,000，30.8 ms | 301 / 2,000，27.6 ms |
| 共用現有的通道 | 一般 | 40 ms | 0 / 500，18.0 ms | 5 / 500，55.7 ms |
| 第二條通道 | 一般 | 10 ms | 0 / 2,000，8.6 ms | 47 / 2,000，17.6 ms |
| **第二條通道** | **一般** | **40 ms** | **0 / 500，7.4 ms** | **0 / 500，17.1 ms** |
| 第二條通道 | nice -11 | 10 ms | 0 / 2,000，3.2 ms | 0 / 2,000，8.5 ms |
| 第二條通道 | 即時 | 10 ms | 0 / 2,000，0.6 ms | 0 / 2,000，0.8 ms |
| `SyncSocket` 那一種 | 即時 | 10 ms | 0 / 2,000，0.5 ms | 0 / 2,000，0.6 ms |

- **共用的那一種每次差很多**：之前兩次草稿的 72 條、10 ms 是 1,096 和 1,062 次來不及。第二條通道的（一般、10 ms）是 85 次。電腦閒著時每一種都在 2.5 ms 以內。
- **只提高聲音的 thread 沒有用**：草稿裡共用通道、兩邊聲音的 thread 都是即時的，72 條時還是有 770 次來不及，讀通道的 thread 沒有提高。
- **自己一個 process、只有一條通道**的（`own process`，別的平台開不了第二條時用它代替）和第二條通道差不多：一般、40 ms 是 0 次，最慢 7.3 和 15.4 ms。
- **`rtkit` 會拒絕**：20 秒內要太多次時回 `Access denied`，那條 thread 就留在原本的優先權。原型會印出來。
- 沒有量的：sandbox 裡的 renderer、真的解碼和出聲、從 renderer 送大的訊息給 Browser 時、睡眠再醒來。

#### macOS

2026-12-23，MacBook Air（M4，4 個 P-core 加 6 個 E-core）、macOS 26.7.3，接電源。`pull-prototype --seconds 20`，沒有 `--busy`、`--busy` 10 和 30。40 ms 的一次 500 段，10 ms 的 2,000 段；每一格是來不及的和最慢的。

| 怎麼走 | 一段 | 閒著 | 10 條 | 30 條 |
| --- | --- | --- | --- | --- |
| 共用現有的通道 | 10 ms | 0，7.5 ms | 81，43.2 ms | 0，7.0 ms |
| 共用現有的通道 | 40 ms | 0，7.5 ms | 0，18.0 ms | 0，7.4 ms |
| 自己一個 process | 10 ms | 0，6.0 ms | 91，17.1 ms | 0，4.5 ms |
| **自己一個 process** | **40 ms** | **0，5.3 ms** | **0，16.8 ms** | **0，6.4 ms** |

- **過了，但是忙的 thread 剛好和核心一樣多時餘裕很少**。`--busy 10` 一共跑了 8 次（4 次用電池、4 次接電源，兩種差不多）：自己一個 process、40 ms 的 4,000 段都來得及，每次最慢的在 16.8 到 39.8 ms；共用通道的有 1 段來不及（61.1 ms）。10 ms 一段的每次都有 58 到 149 段來不及。
- **剛好佔滿才慢，更忙反而沒事**。每種 8 秒，自己一個 process、10 ms 一段的 800 段裡來不及的：

  | 忙的 thread | 4 | 6 | 8 | 9 | 10 | 11 | 12 | 16 | 20 |
  | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
  | 來不及 | 0 | 0 | 1 | 2 | 14 | 0 | 0 | 0 | 0 |

  不是 P-core 用完（4 條時沒事）。比核心多時，一直在忙的 thread 會被系統降優先權，剛好一樣多時不會，醒來的 thread 就要等【推論】。這種情況不少見：編譯程式預設就是一個核心一條。
- **提高優先權：QoS 沒有用，即時的有用**。暫時改過的原型（沒有留下），兩邊問和答的 thread、讀通道的 thread 都改，`--busy 10` 跑 3 次：

  | 優先權 | 10 ms：來不及（共 6,000 段），最慢 | 40 ms：來不及（共 1,500 段），最慢 |
  | --- | --- | --- |
  | 一般 | 397，32.5 ms | 0，32.0 ms |
  | QoS `user-interactive` | 370，32.5 ms | 0，23.7 ms |
  | 即時（`THREAD_TIME_CONSTRAINT_POLICY`，10 ms 裡用 1 ms、3 ms 內做完） | 0，0.08 ms | 0，0.11 ms |

  即時的不用權限，也不會像 `rtkit` 那樣拒絕。sandbox 裡的 process 能不能設沒有試。原型是從命令列跑的，不是前景的 app，QoS 在真的 machopo 裡可能不一樣【推論】。
- 閒著時中位數 2 到 5 ms，比 Linux 慢：`sleep` 醒得晚，系統會把時間相近的合在一起叫醒【推論】。

#### Windows

2026-12-23，Windows 11 Home 10.0.26300，桌機（NUC13RNGi9，i9-13900K，32 條邏輯核心），電源配置「平衡」，開始前 CPU 用了 3%。`pull-prototype --seconds 20`，`--busy` 0、32、96 各跑一、二、五次。Windows 開不了第二條通道，看 `own process`。

40 ms 一段（每次 500 段），來不及的次數和最慢的：

| 優先權 | 閒著 | 32 條，兩次 | 96 條，五次 |
| --- | --- | --- | --- |
| **一般** | 0，1.1 ms | 0，19.3 ms；0，14.4 ms | **130，91.8 ms；0，39.4 ms；243，67.6 ms；251，82.4 ms；249，162.4 ms** |
| `HIGHEST` | 0，0.9 ms | 0，1.2 ms；0，4.3 ms | 都是 0，最慢 3.0 ms |
| `TIME_CRITICAL` | 0，3.2 ms | 0，1.2 ms；0，1.1 ms | 都是 0，最慢 3.4 ms |

- **一般優先權過不了**：96 條時五次裡有四次來不及，26% 到 50%；沒有來不及的那一次，最慢的離 40 ms 只差 0.6 ms。Linux 同樣是核心的三倍時最慢 15.4 ms。
- **不是被別的程式干擾**：後三次同時記了別的程式用的 CPU，22 秒裡共 15.5 到 30.3 秒，是 32 條核心的 2% 到 4%。前兩次沒有記，那時電腦有人在用。
- **晚的是 Browser 要的那條 thread，不是 renderer 答得慢**：`own process` 一般優先權的 `host late` 和 `worst` 幾乎一樣（第一次是 91.67 和 91.83 ms；五次裡只有最後一次差很多，97.9 和 162.4 ms）。所以一般優先權時，混音的 thread 自己就會晚這麼多，callback 前面那條 40 ms 的 ring 也擋不住。
- **提高優先權之後 10 ms 一段也來得及**：兩種都是 0 次，最慢 5.5 ms（前兩次的）。提高的是兩個 process 各兩條（要或答的、讀通道的），用 `SetThreadPriority`，不用權限。只提高其中一邊夠不夠沒有量。
- `cpal` 的 callback 在 Windows 上預設是一般優先權，打開它的 `realtime` feature 才會提高（`host/wasapi/stream.rs`）。Chromium 的聲音 thread 是 `TIME_CRITICAL`（`platform_thread_win.cc`）。
- **原型修了一個錯**：晚了的時候它呼叫 `thread::sleep(0)`，Linux 上等於沒做事，Windows 上是 `Sleep(0)`，把執行權讓給別人，晚了一次就越來越晚。修之前 96 條的每一段都來不及，最慢 10.7 秒（40 ms）和 18.2 秒（10 ms）；閒著和 32 條的 40 ms 都是 0 次，和修之後一樣。Linux 和 macOS 的數字不受影響（那裡睡 0 秒等於沒做事）。
- 沒有量的：和 Linux 的一樣，另外還有程式在前景時（Windows 會給前景的程式多一點時間）、只提高一邊。

第一次的三種，印出來的整段：

```text
20 s, 0 busy threads; ms from the tick a piece is asked for at
way          priority  piece   median     99%   worst     not in time  host late
shared       normal    10 ms    0.383   2.203   3.818      0 of  2000      3.706
shared       normal    40 ms    0.404   2.107   2.495      0 of   500      1.573
own process  normal    10 ms    0.287   0.752   4.846      0 of  2000      4.774
own process  normal    40 ms    0.307   0.806   1.110      0 of   500      0.968
own process  highest   10 ms    0.287   0.750   4.449      0 of  2000      4.353
own process  highest   40 ms    0.314   0.586   0.935      0 of   500      0.886
own process  critical  10 ms    0.299   0.594   4.451      0 of  2000      4.389
own process  critical  40 ms    0.284   0.731   3.244      0 of   500      3.135

20 s, 32 busy threads; ms from the tick a piece is asked for at
way          priority  piece   median     99%   worst     not in time  host late
shared       normal    10 ms    0.979  12.327  22.685     60 of  2000     22.367
shared       normal    40 ms    5.418  20.207  22.127      0 of   500     20.913
own process  normal    10 ms    3.311  15.605  23.329    173 of  2000     23.216
own process  normal    40 ms    3.857  15.998  19.338      0 of   500     19.068
own process  highest   10 ms    0.487   0.945   1.291      0 of  2000      0.825
own process  highest   40 ms    0.556   0.916   1.229      0 of   500      0.650
own process  critical  10 ms    0.485   0.922   5.544      0 of  2000      0.639
own process  critical  40 ms    0.555   1.078   1.221      0 of   500      0.662

20 s, 96 busy threads; ms from the tick a piece is asked for at
way          priority  piece   median     99%   worst     not in time  host late
shared       normal    10 ms    2.580  74.187 129.654    570 of  2000     87.109
shared       normal    40 ms   37.432 123.306 160.791    234 of   500    118.316
own process  normal    10 ms   25.310  81.510 105.033   1602 of  2000    104.815
own process  normal    40 ms   35.239  86.123  91.830    130 of   500     91.674
own process  highest   10 ms    0.514   0.968   2.620      0 of  2000      0.736
own process  highest   40 ms    0.540   0.975   1.508      0 of   500      0.718
own process  critical  10 ms    0.522   0.992   3.996      0 of  2000      3.865
own process  critical  40 ms    0.516   1.124   3.362      0 of   500      3.201
```

### 1e `ipc` 的第二條通道

2026-12-23，Linux。

- 三個平台建一對通道的函式本來就收得下「兩邊是同一個 child」，所以平台層沒有改，也沒有新的 `unsafe`。`Link::channel_to_peer` 只是把能附 handle 的那一端留給自己。
- 測試：`end_in_message.rs` 一個（同一個 process 裡），`ends_between_children.rs` 三個（真的 child）。`cargo test -p ipc` 過，clippy 三個平台的 target 都過。Windows 上跑過（2026-12-23，`ipc` 的 338 個都過），macOS 上也過（同一天，見「1e 到 1h 在 macOS 上」）。
- Miri 只跑了 `end_in_message` 那一組（11 個，都過）：整套在 10 分鐘的上限內沒跑完，到那裡為止都過。fuzz 沒有跑：收訊息的檢查沒有改。
- mutation：child 也開得了、給對方的是另一條通道的一端，都抓到。兩端對調在 Linux 上抓不到，是等價的（兩端都是一樣的 socket）；Windows 上能附的那一端多帶一個 process handle，才分得出來：2026-12-23 在 Windows 上跑，抓到。
- **修了一個早就不穩定的測試**：Linux 的 `a_child_has_its_end_and_nothing_else_of_its_hosts`。同一個檔案的另一個測試暫時讓 fd 可以被繼承，剛好那時啟動的 child 會多拿到一個。只挑名字有 `end` 的測試重複跑，改之前 1,500 次有 28 次失敗（還沒有這一步的程式），改之後 3,000 次都過，整套另外跑 300 次也都過。`ipc` 本身沒有問題：它是 fork 之後在 child 裡才讓 fd 可以繼承。

### 1f 訊息和 `audio` crate

2026-12-23，Linux。

- `cargo test -p audio` 33 個、`cargo test -p protocol` 都過；整套 `audio` 的測試 40 份同時跑、共 1,000 次，沒有失敗。clippy 在三個平台的 target 都過，macOS 和 Windows 上還沒有跑測試（程式裡沒有平台專屬的部分，1g 時一起跑）。
- **轉取樣率的品質**：純音，8 到 192 kHz 的八種來源轉成 48、44.1、16 kHz，強度差不到 0.05 dB，多出來的都低於 −95 dB；輸出放不下的頻率低於 −80 dB。
- **成本**（真的混音 thread、假的裝置，輸出 48 kHz，Linux 的筆電，每種量 6 秒，都沒有斷音）：

  | 同時播的 | 混音的 thread 用掉一個核心的 |
  | --- | --- |
  | 1 條，44.1 kHz | 1.2% |
  | 256 條，48 kHz（不用轉） | 12% |
  | 256 條，44.1 kHz | 52% |
  | 256 條，44.1 kHz，5.1 | 53% |
  | 256 條，192 kHz | 80% |

- mutation：74 條，抓到 73 條（其中兩條是測試卡住）。沒抓到的一條是等價的：等名額的 stream 也算「有東西在播」；有 stream 在等時，一定有別的在播。第一次跑漏掉 7 條：5 條補了測試（關掉時淡出、混完馬上要、`Play` 叫醒 thread、裝置停了再開、轉取樣率的緩衝不會一直長），2 條是多餘的程式，刪掉了（權重每一列再正規化、停裝置之前看淡出的尾巴）。
- 寫測試時找到的：斷音之後只多要了一段而不是兩段，因為轉取樣率留著等後面的那 32 個 frame 被當成還有一段。改成只算不用等也放得出來的。

### 1g `audio` 的 `cpal` 裝置

2026-12-23，Linux（Fedora 45，PipeWire 1.6.12）。

- `cargo test -p audio` 49 個都過；整套 40 份同時跑、共 1,000 次，沒有失敗。clippy 在三個平台的 target 都過。
- **內建喇叭**（`play`，44.1 kHz 的長音轉成 48 kHz）：開起來約 40 ms 後出聲，60 秒沒有斷音，也沒有一次時間的更正（差超過 5 ms 才更正）。
- **裝置出事時**：另開一組自己的 PipeWire，只有虛擬的喇叭，不動桌面的。

  | 做了什麼 | 結果 |
  | --- | --- |
  | 換預設的裝置（48 換 44.1 kHz）、拿掉它、全部拿掉、再加一個 96 kHz 的 | 伺服器自己改接，沒有斷音；時間更正幾次，5 到 10 ms |
  | 伺服器結束，約 4 秒後再開 | 換成沒有人聽得到的，每秒再試，1 秒內接回來，沒有再斷 |
  | buffer 改成 8,192 個 frame（170 ms），再改回 1,024 | 沒有斷音；時間跟著改，改回之後恢復 |
  | 把 process 暫停 3 秒、7 秒（`SIGSTOP`） | 3 秒的連線還在，直接接著播；7 秒的重開 |

- 試的時候找到的，都改了、補了測試（`Host` 的那一條只能手動試）：
  - 接回來之後 50 ms 又斷一次。一次把裝置要的都混完，超過 stream 手上最少的一段，renderer 來不及答。改成照時間慢慢補，混 20 ms 就先停 2 ms。
  - 伺服器斷線時 `cpal` 退到 ALSA，伺服器回來了也不接回去。改成有過伺服器就只等它。
  - 換裝置時，正在淡出的聲音在新的裝置上冒出來；開超過 5 秒的裝置一開好就當成壞了；播久了之後，只要一次 callback 說「馬上出聲」就信。這三條是重讀程式時看到的。
- mutation：54 條都抓到，其中 2 條是記憶體順序的，用 Miri 跑（還沒寫好就先讀到，在 x86 上看不出來）。第一次跑漏掉 10 條：9 條補了測試（多半是換到別的取樣率之後），1 條是多餘的判斷，刪掉了（取樣率一樣時不重新接）。補不了的記在 `docs/test-gaps.md`：callback 說「讀掉了」的順序，還有真的裝置。
- **真的耳機和睡眠**（同一台筆電，`play` 放 300 秒，人在旁邊聽，同時每半秒記一次聲音送到哪裡）：

  | 做什麼 | 結果 |
  | --- | --- |
  | 插上 USB 耳機（Razer Hammerhead V3） | 系統的預設還是喇叭，聲音留在喇叭 |
  | 在系統設定改成耳機 | 半秒內換過去，不用重開；更正時間 3 次（25、5、5 ms） |
  | 拔掉耳機 | 約 1 秒內回到喇叭，不用重開 |
  | 插上、拔掉無線耳機的接收器（INZONE），沒有改設定 | 一直在喇叭 |
  | 睡眠 15 秒（s2idle） | 醒來時 `cpal` 說 `PulseAudio disconnected`，26 ms 後重開好，從原來的地方接著播 |

  - 人聽到的：每一步之後聲音都有回來，沒有別的不正常。
  - **插上時不會自己換是系統的設定，不是 machopo 的**：WirePlumber 記得人選過的裝置，之前選的是喇叭，就不換到新插上的。
  - **醒來 8 秒後，3.2 秒裡更正了 45 次時間，都是晚 5 到 8 ms，加起來 272 ms，之後就沒有了**：聲音沒有斷，變的是 `CLOCK_MONOTONIC`。醒來後 `chronyd` 在同一秒重新對時，它用調快時鐘的方式補，最快 8.3%，補 272 ms 正好要 3.3 秒【推論】。更正之後 `currentTime` 還是對得上聽到的。

### 1h 接起來

2026-12-23，Linux。

- renderer 第一次有東西要播時要一條通道，之後的聲音都走那一條。真的 renderer process 播 96 kHz、八聲道的（一段比一塊共用記憶體大），從 Browser 的假裝置聽到最後一段；`--single-process` 的走同一段程式。
- 測試：`renderer` 13 個、`browser` 10 個，`ipc`、`audio`、`shell` 各補了幾個。這些測試重複跑（`browser` 和 `renderer` 各 500 次、兩個 process 的 60 次），沒有失敗。clippy 在 Linux 上整個 workspace 過；`ipc`、`audio`、`protocol` 在 Windows 和 macOS 的 target 也過，`browser` 和 `renderer` 在這台編不了那兩個 target（C 的依賴），沒有檢查。
- mutation：75 條，74 條抓到（有些是測試卡住），1 條等價，記在 `docs/test-gaps.md`。第一次跑漏掉 5 條，等價的那條以外都補了測試：同一條 stream 同時要來源給兩次、最後一段給太長、沒有新的聲音卻一直問、壞的請求之後還繼續讀。
- 第 1 段做完的整套：`cargo test --workspace` 9,063 個都過；`test.py boundary` 84 個情境和 `--explore 20` 都照預期，`test.py browser fuzz` 四個各 5 分鐘沒有找到問題。網頁還播不了聲音，所以邊界的情境裡聲音的帳都是 0。
- `sanity.py boundary` 的清單多登記兩個建立通道的地方（`audio_service.rs`、`audio_output.rs`），就是聲音的那一條。
- 拿掉提高優先權的呼叫，沒有測試會失敗：在 Windows 和 macOS 上手動量過（下面兩節）。

### 1e 到 1h 在 Windows 上

2026-12-23，和 1d 同一台桌機（i9-13900K，32 條邏輯核心，Windows 11 Home 10.0.26300），輸出是 INZONE Buds（2.4 GHz 無線耳機）。

- **有五個測試在 Windows 上跑不完，是測試的問題，改好了**：`audio_service` 的三個、`a_renderers_sound_that_is_wrong_is_a_bad_message`（這四個一直空轉），和 `a_renderer_whose_sound_is_no_renderers_is_ended`（30 秒逾時）。它們當 renderer 的那一端沒有交給 `IoLoop`；Windows 的通道在交給它之前不寫，訊息留在佇列，Browser 一直收不到。Linux 的 socket 當場就寫，所以看不出來。改成那一端也有自己的 IO thread，和真的 renderer 一樣；產品的程式沒有改。
- 改完之後聲音的 11 個（`browser` 的 9 個和真的 renderer process 的 2 個）重複跑 50 次，沒有失敗。改到的六個 crate 整套都過，clippy 也過（`browser` 和 `renderer` 第一次在 Windows 上檢查）。`cargo test --workspace` 9,043 個都過，跳過 3 個。
- **真的裝置**（`play`，44.1 kHz 轉 48 kHz）：放 30 秒沒有斷音。在編譯的同時放 6 次 7 秒的，也沒有。這 7 次裡有 6 次，開始 20 ms 之後更正一次時間，晚 10 ms，之後就不再更正：正好是裝置的一個週期，多半是前幾次 callback 說的延遲少算一個【推論】。
- **提高優先權之後，40 ms 答得及**。真的 renderer process，在 renderer 用的那種 sandbox 裡，經 `AudioService` 和真的裝置播無聲的 9 秒，旁邊開忙的 thread（在 Browser 的 process 裡，一般優先權）：

  | 三條聲音的 thread | 忙的 thread | 來不及（`Starved`） | 要了幾段 | 說了幾次時間 |
  | --- | --- | --- | --- | --- |
  | 提高（現在的） | 0 | 0 | 226 | 2 |
  | 提高 | 32 | 0 | 228 | 2 |
  | 提高 | 96，兩次 | 0，0 | 227，228 | 1，2 |
  | 一般（量的時候調回來的） | 96，兩次 | 0，0 | 106，118 | 148，139 |

  - **一般優先權時聲音是壞的**：9 秒該要約 225 段，只要了一半，時間更正了一百多次。`Starved` 是 0，因為晚的是 Browser 混音的 thread 自己，裝置那裡先空了，renderer 沒有答得慢：只看 `Starved` 看不出這種斷音。
  - sandbox 裡的 renderer 提得上去：三條 thread 讀回來的優先權都是 `TIME_CRITICAL`。`cpal` 的 callback 是 13，由它的 `realtime` 提高的。
  - 沒有量的：真的解碼（還沒有；第 2 段做完之後量了，見「第 2 段在 Windows 上」），只提高一部分。
- **換預設的裝置：過了**。`play` 放著時在 INZONE 和 DELL 螢幕之間切換，每次 `StreamInvalidated` 之後 16 到 103 ms 就在新的裝置上重開。
- **拔掉再插回耳機的接收器：原本沒過，改了之後過了**。改之前試了兩次，一次拔掉之後就沒有聲音，一次拔掉時 1 秒後換到 DELL、插回去之後沒有聲音。每秒都有再開，每次都失敗，到程式結束為止（52 秒和 19 秒）；另外開一個 process 馬上就開得起來。
  - 失敗的是 `RPC_E_CHANGED_MODE`（0x80010106）。`cpal` 0.18.2（現在最新的）收到系統說有裝置不見時，在那個通知裡問預設的裝置是哪一個（`wasapi/stream.rs` 的 `OnDeviceStateChanged`、`OnDeviceRemoved`），順便把那條 thread 設成 STA，不還原。那是系統的 thread pool 的 thread；之後 `cpal` 開預設的裝置（`ActivateAudioInterfaceAsync`）也要用 thread pool，用到它就失敗。
  - 不拔裝置也重現得出來：把 thread pool 的 thread 設成 STA 之後，用 `default_output_device()` 開，6 次都是同樣的錯誤，換一條 thread 開也一樣；從 `output_devices()` 找出同一個裝置來開，5 次都成功。通知用的是同一個 thread pool，是從這兩件事推的【推論】。
  - 上游沒有找到有人回報（只用搜尋引擎找過）。
  - 重試的錯誤只記第一次的，後面的看不到，所以從 log 看不出一直在失敗。改成每次都記（`debug`）。
  - **改成直接開現在的預設裝置**，另外一條 thread 每秒問預設換了沒有（已決定的事項第 12 條）。用 `AudioOutputDevice` 比：先開一次，把 thread pool 的 21 到 24 條 thread 設成 STA，再開一次。改之前的每秒試一次、4 次都是同樣的錯誤，改之後的一次就開起來。先弄壞再開第一次的話，改之前的也開得起來，所以順序要照這樣。
  - 問一次的成本（各幾百到幾千次）：中位數約 2 ms，最慢 9 ms；`cpal` 的 `Device::id` 每次漏約 150 bytes。
  - mutation：5 條都抓到（別的裝置當成一樣、沒有裝置當成一樣、裝置關了還繼續問、不等就問、換了不說）。第一次「不等就問」沒抓到，測試改成量至少過了多久。`audio` 的 51 個測試重複跑 200 次，沒有失敗。
- **改了之後再走一遍，都過了，耳朵聽到的也都有回來**：
  - 拔掉接收器：19 ms 後在系統選的下一個裝置上重開（Steam 的虛擬喇叭）；插回去、系統把耳機設回預設之後，每秒的那一問看到了，回到耳機。
  - 換到 DELL 螢幕再換回來：看到之後約 40 ms 重開。
  - 睡眠 15 秒（Modern Standby，事件記錄的 506 到 507）：醒來時裝置已經 5 秒以上沒有 callback，當成壞了重開，不到 1 秒就接著播。睡著時沒有播的從原來的地方接下去，沒有跳過。
- **沒有試的**：睡得更久、休眠、所有輸出裝置都不見。

### 1e 到 1h 在 macOS 上

2026-12-23，和 1d 同一台 MacBook Air（M4，4 個 P-core 加 6 個 E-core，macOS 26.7.3），用電池，輸出是內建喇叭（48 kHz）。程式是 `a317bb0c`。

- `cargo test --workspace` 9,063 個都過，跳過 2 個；整個 workspace 的 clippy 也過（`browser` 和 `renderer` 的聲音第一次在 macOS 上檢查）。聲音的測試重複跑 50 次，沒有失敗：`audio` 51 個、`browser` 8 個、真的 renderer process 的 2 個、`renderer` 12 個。
- **真的喇叭**（`play`，44.1 kHz 轉 48 kHz）：放 30 秒，沒有斷音，也沒有一次時間的更正。
- **提高優先權之後，40 ms 答得及**。量法照 Windows 的：真的 renderer process 進了 renderer 的 sandbox，經 `AudioService` 和真的喇叭播無聲的，旁邊開忙的 thread（在 Browser 的 process 裡，一般優先權，一半在複製記憶體）。每次 20 秒、約 500 段，每一格三次，從 Browser 要到答案在它手上：

  | 三條聲音的 thread | 忙的 thread | 中位數 | 最慢，三次 | 超過 40 ms 的 | 裝置缺了幾個 frame，三次 |
  | --- | --- | --- | --- | --- | --- |
  | 提高（現在的） | 10 | 0.07 ms | 0.10、0.18、0.11 ms | 0 | 0、0、0 |
  | 提高 | 30 | 0.07 ms | 0.12、0.10、0.11 ms | 0 | 0、0、0 |
  | 一般（量的時候調回來的） | 10 | 1.7 ms | 8.67、7.61、8.74 ms | 0 | 0、0、0 |
  | 一般 | 30 | 0.08 ms | 41.15、41.22、50.40 ms | 每次 1 段 | 224、736、1,280 |

  - **一般優先權時，30 條忙的 thread 三次都斷了一次音**（5 到 27 ms），提高之後一次都沒有。1d 的原型是 10 條時最慢，30 條時反而沒事；原型的 renderer 和 Browser 不出聲、量的時間也從該要的時間算起，和這裡不同，原因沒有查。
  - sandbox 裡的 renderer 提得上去：三條 thread 讀回來都是即時的，期限 3 ms、每 10 ms 一次。要用的時間讀回來是 1.5 ms，我們設的是 1 ms，是系統改的。
  - 沒有量的：真的解碼（還沒有；第 2 段做完之後量了，見「第 2 段在 macOS 上」）。
- **重複跑時碰到一個早就不穩定的測試，不是這份 RFC 的**：`ipc` 的 `inherited_pipe::children_started_at_once_each_have_their_own_ends_alone`，60 秒後 `BrokenPipe`。同樣的跑法（6 份同時跑），`main`（`31e8cc37`）800 次卡住 17 次，這個 branch 800 次卡住 13 次。原因：macOS 沒有 `pipe2`，標準函式庫的 `io::pipe` 先開、再設 close-on-exec；另一條 thread 剛好在中間啟動 child，那個 child 就多拿到一端，兩個 child 互等到自己的 60 秒上限【從標準函式庫的程式和卡住的樣子推的，沒有直接看到多出來的那一端】。`spawn_with_pipe` 在 macOS 上因此守不住「別的 child 沒有它的兩端」。還沒修。
- **換預設的裝置、耳機斷線：過了**，耳朵聽到的三次都有接回來。`play` 放著時從 AirPods Pro 換到喇叭、換回 AirPods、再把耳機放回盒子。都是系統自己接過去的，沒有重開；`cpal` 每次都說 `default output device changed`。沒有 `Starved`，每次更正一次時間，之後就不再更正：

  | 做了什麼 | 聲音晚了多少 | 換之前和之後的延遲 |
  | --- | --- | --- |
  | AirPods 換到喇叭 | 168 ms | 175 到 53 ms |
  | 喇叭換到 AirPods | 388 ms | 53 到 211 ms |
  | 耳機放回盒子，系統換到喇叭 | 1,556 ms | 211 到 53 ms |

  延遲是 `Playing` 說的，混好放著的約 40 ms 也在裡面（第一次開的那個少一點）。放回盒子的那次最久：約 1.5 秒裝置都沒有來拿聲音（那一秒向 renderer 要了 0 段），系統換好才繼續，從停下的地方接著播，沒有跳過。
- **睡著再醒來：過了**，耳朵聽到的有回來。闔上螢幕，聲音馬上停，約 4 秒後系統睡著（`Clamshell Sleep`，14:28:27 到 14:28:30），打開之後不到 1 秒就接著播，沒有跳過。`cpal` 什麼都沒有說；是裝置 5 秒以上沒有 callback，我們當成壞了重開的（1a 的原型不重開也會自己回來）。
  - **醒來之後的十幾秒，時間慢慢往後移**：重開後約 3、7、11 秒各更正一次，每次晚 5 ms，間隔越來越長；約第 17 秒停掉長音，之後還會不會有不知道。聲音沒有斷，renderer 也都收到新的時間。不是重開造成的：把 process 暫停 7 秒（`SIGSTOP`）也會重開，之後 25 秒沒有再更正。原因沒有查；`<audio>` 用不到這麼準，`<video>` 對時間之前再看。
- **沒有試的**：取樣率不是 48 kHz 的裝置、睡得更久、所有輸出裝置都不見。

### 2a `media` crate

2026-12-23，Linux。

- `cargo test -p media` 26 個都過，重複 20 次沒有失敗；clippy 在三個平台的 target 都過。
- **和 `ffmpeg` 比**：WPT 的 23 個 MP3 和 WAV（七種 PCM、1 到 6 個聲道），加上自己做的 5 分鐘的兩個，frame 數一樣，每個 sample 差不到 0.000002。
- **速度**（release，Linux 的筆電）：5 分鐘、44.1 kHz、立體聲的 MP3 解 0.19 秒（約 1,500 倍），WAV 0.04 秒；打開一個檔案約 20 微秒。
- **壞的檔案**：改掉幾個位元組的 72 萬個檔案（release），直接給解碼器的 3,300 萬包（開著溢位檢查），沒有卡住，解碼器沒有 panic。開著溢位檢查時，WAV 的聲道數很大會讓 Symphonia 的乘法 panic，接住了；release 裡沒有。
- mutation：51 條，49 條抓到（1 條是測試卡住）。1 條等價，1 條測不到，都記在 `docs/test-gaps.md`。第一次跑漏掉 17 條：4 條是多餘的程式，刪掉了（播完時再看一次來源有沒有失敗、失敗後不再問來源、關掉 Symphonia 自己的裁剪），其餘除了上面那兩條都補了測試。

### 2b `media` 的 player

2026-12-23，Linux。

- `cargo test -p media` 64 個都過；player 的 32 個同時跑 24 份、共 240 次，沒有失敗。clippy 在三個平台的 target 都過。Windows 和 macOS 上也跑過（見「第 2 段在 Windows 上」和「第 2 段在 macOS 上」）。
- **`AudioSource`、`AudioEvent`、`Rendered` 從 `renderer` 搬到 `media`**，加上 `AudioSink` 和 `AudioSinkFactory`；`renderer` 的 `AudioOutput`、`AudioStream` 實作它們。`render` 多說一個「是第幾次清掉之後的」：答到一半被清掉時，來源不會把舊的聲音當成新的給。
- **測試找到的兩個錯**，都改了：
  - 輸出說的時間多半還沒到（要經過裝置的延遲），原來把那個 frame 當成現在就在播，更正時位置會提早跳過去、再停著等。改成也能往前推。
  - 沒有人聽得到、檔案又停下來等網路時，沒有人發現聲音用完了，資料來了之後位置會跳過那段時間。改成問位置和讀完一段時都檢查。
- mutation：136 條全部抓到（40 條是測試卡住）。第一次跑 134 條漏掉 44 條：有幾處是多餘的程式，刪掉了（叫醒在算時間的 thread、重複的狀態檢查），其餘補了測試。
- 測試自己的競態修了三個：問位置時別的 thread 可能剛算過更晚的、排隊的順序要等第一個真的在讀了才算、比較時間時小數的誤差。

### 2c 請求

2026-12-23，Linux。

- `RequestDestination::Audio`（`protocol`、`site` 的 CSP）和 `ResourceKind::Audio`。console 的字、DevTools 的類型（`Media`）和優先順序（`Low`）照 Chromium 的 `mixed_content_checker.cc`、`resource_fetcher.cc`。
- **HTTP cache 的 `Vary` 現在也看 `Accept-Encoding`**：以前每個請求送的都一樣，不用看；聲音的不一樣了，server 說 `Vary: Accept-Encoding` 時，`fetch()` 存的不能拿來給 `<audio>`（Chromium 也是這樣比）。
- mutation：14 條全部抓到。

### 2d 元素

2026-12-23，Linux。

- `cargo test` 都過：`dom`（41 + 440）、`dom_api`（87 + 289）、`dom_js`（11 + 1,068 + 1）、`style`（18 + 684）、`style_resolver`（30 + 66）、`dom_wasm`（14 + 84）。
- **事件的順序照規範，不照 Blink 的兩個地方**（WPT 也看）：
  - `readyState` 到了 `HAVE_ENOUGH_DATA` 時，`canplaythrough` 排在 `autoplay` 的 `play`、`playing` 前面。Blink、WebKit、Gecko 的 `canplaythrough` 都在最後。
  - 資料變少時，本來夠（`HAVE_FUTURE_DATA` 以上）的才發 `waiting`；一直不夠的不重複發。`play()` 時不夠也發一次。
- **還在等的 `play()` 的 promise 另外記在文件上**：文件不在了時要從 JS 那邊的表裡放掉，元素先被回收的那些從元素找不到。
- **元素換到另一份文件時重新載入、接著播**（規範沒有說要做什麼）：player 是舊文件的，請求的來源、CSP 都跟著它，所以照 Blink 重來。
- mutation：218 條。第一輪漏掉 35 條：5 條是多餘的程式，刪掉了（`buffered` 自己再問一次狀態、`media=""` 另外判斷、`played` 取比較大的、不定時的 `timeupdate` 重設計時器、列進名單時再看有沒有 player），1 條是等價的（已經暫停的元素沒有等著的 promise，再清一次沒有差別），其餘補了測試，第二輪全部抓到。

### 2e 接起來

2026-12-23，Linux。

- `cargo test` 都過：`renderer`（407）、`browser`（374+489）、`shell` 的 `devtools`（164）。
- 頁面的 `<audio>` 從測試的伺服器到（假的）裝置都通，同一個 process 和自己的 process 的 renderer 各一次：事件的順序、聽到的長度和音量、播完時的位置。
- **「不再下載了」要晚一點說**：檔案常常在 player 認出它之前就下載完了。照實說的話，元素先變成 `NETWORK_IDLE`，沒有人拿著的 `new Audio(url)` 在 `loadedmetadata` 之前就可能被回收。所以等到該有的都有了（`HAVE_ENOUGH_DATA`）才說。
- **不是 2xx 的回應當成沒有檔案**，不去看它的內容；DevTools 和 console 照其他請求一樣說。
- 還沒播到的滿 2 MiB 就停止下載。Chromium 會取消請求、之後用 `Range` 接下去，那是第 3 段的；現在連線一直留著（`docs/limitations.md`）。
- mutation：第一輪 65 條，漏掉 12 條，都補了測試（1 條是兩個地方寫了一樣的程式，合成一個）；第二輪加上 `browser` 和 DevTools 的測試，31 條，漏掉 3 條，也都補了測試，重跑都抓到。補的時候確認的一件事：最後一個 `<source>` 的 `error` 事件發生時，`networkState` 已經是 `NETWORK_NO_SOURCE`（和規範、Chrome 一樣），所以告訴元素之後要當場做一次 microtask checkpoint。

### 2f autoplay

2026-12-23，Linux。

- `cargo test` 都過：`site`（139+17）、`dom`（41+444）、`dom_api`（87+290）、`protocol`（129+25+8）、`browser`（378+495）、`renderer`（407）、`dom_js`（1,069）、`dom_wasm`（14+84）、`shell`（137+20+1,159）。情境 `audio`（新的）、`permissions-policy`、`popup-blocker` 也過。
- **renderer 告訴 Browser 使用者動作過的訊息改成說是哪個 frame**（`UpdateUserActivationState`），Browser 記著每個 frame 的、複製給其他 renderer。原本另外有一則只給 main frame 的（`DidReceiveUserActivation`），拿掉了：Browser 從同一份記錄看得出來。
- 順便消掉一個記著的差別：A 嵌 B 嵌 A 時，在外層的 A 動作，裡層的 A 現在也算被啟動（同一個 origin，規範和 Chromium 都是這樣）。Browser 記著整棵樹之後，多告訴它一聲就好。
- 順便修的：在空白的地方按下去關掉 popover 或 dialog 時，自己的 window 有記成使用者動作過，Browser 和祖先沒有被告知。
- Browser 查「這個訊息說的 frame 是不是送的人的」原本有兩份一樣的程式（全螢幕、storage access），這次要第三份，合成一個（`WebContents::resolve_sender_frame`）。
- **一個新測試在電腦很忙時會失敗，修了**：點一下網頁，馬上用 DevTools 叫它執行 script；DevTools 的指令可能比滑鼠事件先到 main thread。48 份同時跑時 48 次失敗 41 次；改成先等 Browser 知道使用者動作過，同樣的條件 960 次沒有失敗。
- **mutation test**：66 個，全部抓到：`dom` 的規則 20（設定、沒有 frame、自己和祖先、`autoplay` 有沒有給下去、開它的視窗、已經在播的）、`dom_api` 5（新的和已有的 proxy、關掉 popover 的那一下）、`site` 1、Browser 的記錄和換頁 19（往上、往下、換文件、同一個網站的比法）、Browser 到 renderer 17（誰問的、網址列、沒動作過、別的 local root、不認得的 frame）、paint holding 2、命令列 2。第一次跑漏了 3 個：
  - 「不看 frame 自己」：補了只在 iframe 裡動作的測試。
  - 「paint holding 看的是上一頁的動作」：補了 `a_page_is_held_for_what_the_user_did_on_it`。
  - 「錯誤頁不記得誰問的」：錯誤頁沒有東西會播，那一行是多餘的，拿掉了。
- **WPT**：`permissions-policy`、`client-hints/permissions-policy`、`html/user-activation`、`content-security-policy/sandbox` 照預期；`the-iframe-element` 有 8 個和預期不同（彈出視窗和下載的 sandbox，7 個是原本標失敗、現在過了），用第 1 階段結束時的程式跑也是同樣這 8 個，是預期結果過期，和這一步無關。
- `shell` 的 `a_signal_ends_machopo_as_closing_it_does` 在 `sh` 的背景工作（`( … ) &`）裡跑一定失敗：shell 讓背景工作忽略 SIGINT，而 machopo 啟動時就忽略的訊號照樣忽略。在前景跑就過。

### 2g WPT、情境、整段的檢查

2026-12-23，Linux。

- **WPT 找到一個要改的**：預設的 `preload`（`metadata`）時，player 有了第一段聲音就停，元素停在 `HAVE_CURRENT_DATA`，`canplay`、`canplaythrough` 一直不發生。等它們才 `play()` 的頁面就永遠不會播。改成「本來就只要準備這麼多」時算 `HAVE_ENOUGH_DATA`。Chromium 也特地這樣做（`WebMediaPlayerImpl::OnPipelineSeeked`，讀到 metadata 就先停的時候），用 Fedora 的 Chromium 159 跑過，事件和順序一樣；Gecko 停止下載時也進到 `HAVE_ENOUGH_DATA`。`renderer` 裡為了兩種 `preload` 分開判斷的程式因此可以拿掉。
- WPT 加了 64 個檔案（`tests/wpt/include.txt`），另外打開 13 個因為沒有 `<audio>` 停掉的 `mixed-content`（全過）。`<audio>` 自己的部分沒過、又不是等後面的段落的只有這幾個，Chromium 159 也一樣：
  - `networkState_during_progress.html`：檔案一下就下載完時，`progress` 發生時已經是 `NETWORK_IDLE`。
  - `currentSrc.html` 的 `<source src="data:,">`：照類型就跳過的 `<source>` 不算正在載入的。
  - `getter.html`（`innerText`）的 `<audio style="display:block">abc`：沒有 `controls` 的 `<audio>` 照規範一律不顯示，`innerText` 就是 `textContent`。`layout` 有一個測試寫的是以前的樣子，2d 時沒跑到，這次改了。
- 連跑 3 次結果一樣。`mixed-content`、`upgrade-insecure-requests`、`fetch`、`html/dom`、`resource-timing`、`html/rendering`、`selection`、`focus`、`compat`、`trusted-types`、`mimesniff` 也跑了，其他和預期不同的用第 1 階段結束時的程式跑也一樣，和 `<audio>` 無關。
- 真的視窗的情境：`popup-blocker`、`permissions-policy` 過。`audio` 會出聲，留給人聽。
- mutation：6 個（第一段聲音算不算夠、在播的要多少才夠、什麼時候說「不再下載了」），全部抓到，其中 4 個是測試等不到該有的狀態。
- `test.py boundary` 84 個情境都照預期；`--explore 20` 的 20 個 seed 都過。
- `test.py browser fuzz` 四個各 5 分鐘，沒有找到問題。
- 第 2 段做完的整套（接在 1e 到 1h 在 Windows 上的改動之後）：`cargo test --workspace` 9,247 個都過，跳過 2 個；clippy、`media`、`ipc`、`audio`、`protocol` 在 macOS 和 Windows 的 target 上的 clippy、`sanity.py` 的各項、情境 `audio`、`permissions-policy`、`popup-blocker` 都過。
- **不穩定的測試**：`site_per_process::a_renderer_process_tells_viz_the_epoch_it_acknowledged` 在很忙時偶爾失敗（24 個同時各跑 20 次，480 次有 3 次）。是假的 Viz 在 GPU process 重開時多送一個 `BeginFrame`，和聲音無關；`main` 上已經修好（`5ff56024`、`098b1b92`）。
- 聲音的 thread 提高優先權之後，真的在解碼時 40 ms 答得及不及，之後在 Windows 和 macOS 上都量了，都答得及（見「第 2 段在 Windows 上」和「第 2 段在 macOS 上」）。

### 第 1、2 段 merge 回 `main`

2026-12-23，Linux。接在 `d2803613` 後面（RFC 0259、0261 都在裡面了）。

- 衝突都是兩邊改了相鄰的行。git 看不出來的一處：`ipc` 的 `Config` 多了 `large_regions`，聲音的通道填 `None`。
- `cargo test --workspace` 9,372 個都過，跳過 3 個；clippy、`media`、`ipc`、`audio`、`protocol` 在 macOS 和 Windows 的 target 上的 clippy、`sanity.py` 的各項、情境 `audio`、`permissions-policy`、`popup-blocker` 都過。
- `test.py boundary` 84 個情境和 `--explore 20` 都照預期；`test.py browser fuzz` 四個各 5 分鐘沒有找到問題。
- WPT：`media-elements`、`mimesniff/media`、`fetch/metadata/generated`、`mixed-content/tentative`、`media-src` 997 項，和預期不同的只有 `element-img.https.sub.html` 的 `HTTPS downgrade-upgrade`（`<img>` 的，第 1 段結束時的程式也一樣）。

### 第 2 段在 Windows 上

2026-12-23，i9-13900K（32 條邏輯核心）、Windows 11，程式是 `6c7d4545`，輸出是 DELL 螢幕（48 kHz）。都沒問題，程式沒有改。

- 測試都過：`media` 64 個、`renderer` 的 `media_player` 18 個、`browser` 的 `audio_element` 和 `autoplay` 15 個。重複跑沒有失敗：`media` 的整合測試和 `media_player` 各 200 次，`browser` 的 100 次。
- **電腦很忙時用 `<audio>` 播 MP3，40 ms 都答得及**。44.1 kHz、雙聲道、192 kbps；真的 renderer process、有 sandbox、真的裝置：

  | 優先權 | 忙的 thread | 次數 | 結果 |
  | --- | --- | --- | --- |
  | 提高（現在的程式） | 0 | 1 | 最慢 0.69 ms |
  | 提高 | 32 | 1 | 最慢 0.69 ms |
  | 提高 | 96 | 4 | 最慢 5.23 ms |
  | 一般（對照組） | 96 | 2 | 6 秒的檔案播了 11.8 和 15.4 秒，裝置缺了 5.3 和 8.8 秒的聲音 |

  - 提高的那三種，沒有一段超過 40 ms，裝置沒有缺聲音，頁面除了一開始也沒有收到 `waiting`。
  - 對照組的 `Starved` 是 0：晚的是 Browser 混音的 thread，不是 renderer。之後再量時要直接數裝置那裡缺多少，只看 `Starved` 看不出來。
  - **沒有查的**：96 條時，從 `play()` 到 `ended` 比檔案長，15 秒的多 3.4 到 3.6 秒，6 秒的多 0.6 秒，中間沒有斷。
  - 沒有量的：同時播好幾個、播更久、其他取樣率。
- `about:demo` 用耳朵聽過，正常。音量的拉桿不能用滑鼠拖；用方向鍵時音量的值會變，沒有特別用耳朵比大小聲。

### 第 2 段在 macOS 上

2026-12-23，和 1e 到 1h 同一台 MacBook Air（M4，10 個核心，macOS 26.7.3），用電池，輸出是內建喇叭。程式是 `6c7d4545`（merge 進 `main` 的那一個）。

- `cargo test --workspace` 9,370 個都過，跳過 3 個。單獨跑的：`media` 64 個、`renderer` 的 `media_player` 18 個、`browser` 的 `audio_element` 和 `autoplay` 15 個，都過。
- **人聽過，正常**：在真的視窗裡開 `about:demo#audio-demo`，按 Play，旋律從內建喇叭出來。紀錄裡裝置只開了一次，沒有警告。
- **很忙時播 MP3 不會斷音**。量法和 1e 到 1h 的一樣，差別是真的網頁用 `<audio>` 從測試的伺服器播 MP3（320 kbps、44.1 kHz、立體聲），renderer process 在 renderer 的 sandbox 裡，播了 1 秒之後才開忙的 thread。每次 20 秒、約 500 段，每一格三次：

  | 三條聲音的 thread | 忙的 thread | 中位數 | 最慢，三次 | 超過 40 ms 的，三次 | 裝置缺了幾個 frame，三次 |
  | --- | --- | --- | --- | --- | --- |
  | 提高（現在的） | 10 | 0.07 ms | 0.18、0.18、0.17 ms | 0、0、0 | 0、0、0 |
  | 提高 | 30 | 0.07 ms | 0.15、0.17、0.19 ms | 0、0、0 | 0、0、0 |
  | 一般（量的時候調回來的） | 10 | 1.3 到 1.8 ms | 10.68、8.79、8.05 ms | 0、0、0 | 0、0、0 |
  | 一般 | 30 | 0.07 ms | 35.09、36.59、45.26 ms | 0、0、1 | 128、672、800 |

  - 和沒有解碼時差不多：聲音的 thread 只拿先解好的（在播時留 2 秒）。解碼的 `Media` thread 沒有提高優先權，30 條時也跟得上：元素沒有再發 `waiting`，也沒有 `Starved`。
  - 一般優先權、30 條時三次都斷了一下（3 到 17 ms），提高之後一次都沒有。
  - 沒有量的：同時播很多個、renderer 的 main thread 也很忙時、release 的程式（這是測試用的 profile，解碼的套件有最佳化）。

### 第 3 段的決定之前量的

2026-12-23，Linux，HTTP/1.1，本機的 server。一頁 8 個 10 MB 的 MP3，過一陣子再向同一個 server 要一個小檔案，看它拿不拿得到、大檔案的請求什麼時候斷掉。

| | machopo（`6c7d4545`） | Chromium | Firefox 162 |
| --- | --- | --- | --- |
| 沒按播放，預設的 `preload` | 到結束（5 秒）都拿不到 | 馬上取消，拿得到 | 馬上取消，拿得到 |
| 沒按播放，`preload="auto"` | 到結束（5 秒）都拿不到 | 約 15 秒後取消 | 44 秒都沒有取消 |
| 播 1.5 秒再暫停 | 到結束（5 秒）都拿不到 | 約 15 秒後取消 | 43 秒都沒有取消 |

- 停著的連線，server 送出了 3.4 到 5.1 MiB，machopo 只收 2 MiB：其餘的在 socket 的 buffer 裡，取消時丟掉。
- Firefox 要等它啟動完再放 `<audio>`：啟動後大約第一秒內的請求走舊的建立連線的方式，之後的走 Happy Eyeballs，兩種各算 6 條，混在一起時小檔案拿得到。

`<audio>` 的網址先轉到第二個網站，拖到還沒下載的地方：

| 第二個網站對拖曳的請求 | Chromium | Firefox 162 |
| --- | --- | --- |
| 照樣回 `206` | 直接向第二個網站要，跳過去了 | 同左 |
| 轉到第三個網站 | `error`，沒有連到第三個 | 連到第三個之後 `error` |
| 回 `403` | `error` | `error` |

拖到 10 分鐘的 MP3 的 8 個位置（60 到 570 秒），聽到的和 `currentTime` 差幾秒。檔案的音高跟著時間升高，用 Web Audio 量音高：

| | Chromium | Firefox 162 | 照比例算（計算的，200 個位置） | 照對照表算（計算的，200 個位置） |
| --- | --- | --- | --- | --- |
| 固定位元率 | 0.1 以內 | 0.7 以內 | 0.03 以內 | 沒有對照表 |
| 變動位元率，內容平均 | 0.7 到 1.8 | 1.0 到 7.1（4 個位置沒錄到聲音，不算） | 最多 21，平均 8 | 最多 5.8，平均 1.6 |
| 變動位元率，前半安靜、後半很吵 | 0.5 到 4.7 | 19 到 147 | 最多 153，平均 79 | 最多 5.4，平均 1.8 |

同樣的變動位元率的檔案沒有 Xing 時，600 秒的 `duration`：前半安靜的 Chromium 1232 秒、Firefox 1202 秒；內容平均的 407 秒、397 秒。

server 說得比較少時，600 秒的固定位元率的 MP3（沒有 Xing），播 1.5 秒後拖到 300 秒：

| server | Chromium | Firefox 162 |
| --- | --- | --- |
| 支援 `Range`，沒寫 `Accept-Ranges` | 和有寫的一樣 | 同左 |
| 不支援 `Range`，有長度 | `seekable` 是 0 到 0，跳回 0 秒 | `seekable` 是下載過的，停在下載到的最後 |
| 沒有長度（chunked），下載得完 | `duration` 一直是 `Infinity`，`seekable` 是 0 到 `Infinity`，跳過去了 | 下載完之後 `duration` 變成 600，跳過去了 |
| 沒有長度，照播放的速度送（直播） | `duration` 是 `Infinity`，`seekable` 是 0 到 `Infinity`，等了 4 秒沒有 `seeked` | `duration` 是 `Infinity`，`seekable` 是下載過的，停在下載到的最後 |

`loop` 接回開頭時的空隙，2 秒的單音循環 5 次，用 Web Audio 量（WAV、MP3、FLAC 都一樣）：Chromium 5.6 到 8.5 ms，Firefox 162 沒有。兩家每次都有 `seeking`、`seeked`，沒有 `ended`。

### 3a ORB 記住媒體的網址

2026-12-23，Linux。

- `cargo test` 都過：`net`（248+276）、`browser`（381+496）。
- **標成 `audio/*`、`video/*` 的，ORB 本來就不檢查**，從中間要也放行，Chromium 一樣。所以要記的只有沒有標、或標錯的（`application/octet-stream`）：第 27 條的代價原本寫得太重，改了。
- 只有文件有這份紀錄，worker 沒有：worker 裡沒有媒體元素。文件換掉、frame 拿掉、分頁關掉時清掉。
- **mutation test**：19 個，全部抓到：紀錄本身 7（滿了丟哪一個、再用到一次、`#` 之後的不算）、ORB 6（誰的都放行、都不放行、記轉過去之前的網址、圖片也記）、Browser 6（每個文件各一份、worker 沒有、不在了就清掉）。
- **WPT**：`fetch/orb` 有 3 個檔案的預期結果過期，是第 2 段做出 `<audio>` 之後的事，那時漏了這個目錄：`<audio>` 的現在會過，換成停在 `<video>` 的。更新了。`fetch/corb` 照預期。

### 3b 自己拆 MP3

2026-12-23，Linux。`mp3_demuxer`、`mp3_frame`、`id3`、`bytes` 一共約 700 行（不算測試），比決定時估的 400 行多：多的是自己讀 VBRI、跳過 ID3、直接看檔案裡位元組的 `Bytes`。

- `cargo test` 都過：`media`（11+80）、`renderer` 的 `media_player`（18）。
- **和 Symphonia 從頭拆的比**：三種版本、各三種取樣率、一或兩個聲道、有沒有 checksum、14 種位元率、Xing、LAME、VBRI，每個 packet 的內容、時間、頭尾不播的都一樣；剪短的檔案也一樣。改壞的檔案（標頭改一個 bit、少幾個位元組、中間多一段別的）1,500 份，留下的好的 frame 每一份都不比它少，八成以上完全一樣，其他的差在壞掉之後怎麼找下一個。
- **拖曳**：讀過的地方、已經下載好的地方，解出來的每個 sample 和從頭解的一樣。沒讀過的，用「第 3 段的決定之前量的」那些 10 分鐘的檔案，各拖 199 個位置，開始讀的地方差幾秒：

  | 檔案 | 平均 | 最多 |
  | --- | --- | --- |
  | 固定位元率，沒有 Xing | 0.01 | 0.03 |
  | 固定位元率，有 Xing | 0.4 到 0.6 | 1.8 到 2.0 |
  | 變動位元率，有 Xing | 0.7 到 0.8 | 2.5 到 3.1 |
  | 變動位元率，沒有 Xing（長度也是猜的） | 60 到 139 | 119 到 402 |

  最後一種很少見（編碼器都會寫 Xing），三家也都不準；下載好的部分照樣是準的。10 分鐘的檔案都下載好時，拖到九成的地方要 0.6 到 1.6 ms。
- Xing 的對照表是一百分之一的時間在檔案的 256 分之幾，取那一格的中間，差的比取開頭的約少一半。
- 認不得的檔案不再進 Symphonia，它在 log 裡寫的「probe reached EOF」跟著不見。
- **mutation test**：82 個，80 個抓到。剩下兩個：拖曳時沒有加上編碼器在開頭補的那段是等價的（記在 `docs/test-gaps.md`）；`seek` 裡接住 panic 的那一層要有拖曳時會讀檔案的格式才測得到，3c 加了 FLAC 之後抓得到。

### 3c player 的跳；FLAC、Ogg Vorbis

2026-12-23，Linux。頁面還拖不了：元素的 `currentTime` 是 3e，下載那一邊還不能跳（3d），所以 FLAC 和 Ogg 現在都從頭順著讀。

- `cargo test` 都過：`media`（14+124）、`renderer` 的聲音和 `media_player`（32）、`dom_api` 的 `media`（13）、`browser` 的 `audio_element`、`autoplay`、`audio_output`（17）；`scenarios audio`。clippy 在 Linux 上，`media` 的也在 Windows 和 macOS 的 target 上。
- **`media` 的測試在很忙時重複跑**：24 份同時、`player` 的 25 輪，加上 12 份整套的 5 輪，沒有失敗。
- **Symphonia 0.6.1 的錯，碰到的四個**。先用 0.6.1 做完，再換成上游的 `main`（`a0fded45`，已決定的事項第 28 條）：

  | 什麼 | 上游的 `main` | 這裡怎麼做 |
  | --- | --- | --- |
  | 三個聲道以上的 Vorbis 聲音是錯的（把合在一起的聲道拆開時，順序反了） | 修好了（#604） | 有 5.1 的測試，在 0.6.1 上會失敗 |
  | Ogg 裡有兩條認得的聲音時，拖曳會無限迴圈 | 修好了（#548） | 原本順著讀繞過，換了之後拿掉。測試在 0.6.1 上會卡住 |
  | FLAC 往回拖到正好是一包的開頭時，後面的會不見 | 還沒（#564） | 往回時重新打開檔案 |
  | 壞的檔案讓它 panic：打開、拆、找位置、建立解碼器、解碼時都有 | 建立 Vorbis 解碼器的 `assert` 修好了（#589），其他的還在 | 全部接住，當成檔案壞掉。建立解碼器的那一處是這次才發現漏了，現在留著防之後的 |

  換的時候測試調整了三個：兩個是和 Symphonia 比對 MP3 的（它把一包剩多長算對了，測試裡繞過舊算法的那一行要改），一個是上面的 `assert`。
- 沒有修、也沒有繞的還有一個：上游知道 Vorbis 的設定可以讓解碼器配很多記憶體（#652）。在 renderer 裡，影響的是那個頁面。
- **找壞資料**：用 `main` 解弄壞的封包 1,980 萬個，會 panic 的有三個地方（FLAC 兩個，是加法溢位，release 不會；Vorbis 的除以零，release 也會，變成測試）；弄壞的解碼器設定 7,700 萬份，沒有（記在 `docs/test-gaps.md`）。
- **對照表是錯的 FLAC** 在 release 會讓 Symphonia 一直找下去（debug 是溢位的 panic），所以一次拖曳最多跳 128 次，之後改成順著讀。
- **WPT**：`mimesniff/media` 多過 12 個（FLAC、Ogg，各種標錯的 `Content-Type`），`content-security-policy/media-src/media-src-7_2.html`（Ogg）會過了，加進清單；`html/semantics/embedded-content/media-elements` 和 `content-security-policy/media-src` 其他的照預期。
- **mutation test**：換成 `main` 之後 93 個，全部抓到。另外三個測不到，記在 `docs/test-gaps.md`：拆 FLAC 和 Ogg 時加上「這一包開頭不播的」（兩個，現在的格式都沒有這種），和建立解碼器時接住 panic。第一輪（0.6.1）沒抓到 20 個：兩個是多餘的程式，拿掉了；其他的補了測試。

### 3d 下載：停下來、接下去

2026-12-23，Linux。頁面還拖不了（元素的 `currentTime` 是 3e），但拆檔案時已經會跳：FLAC 和 Ogg 找位置、跳過很長的標籤和用不到的區塊。

- `cargo test` 都過：`media`（14+147）、`renderer --lib`（411）、`net`（248+276）、`browser`（381+499）、`dom_api`（290）、`shell` 的 `a_sound_files_request_is_told`；`scenarios audio`。clippy 在 Linux 上，`media` 的也在 Windows 和 macOS 的 target 上。
- **`media` 的測試在很忙時重複跑**（24 個核心）：`download` 的 24 份同時、6 輪，加上 8 份整套的 4 輪，沒有失敗。
- **伺服器等多久就斷**：Apache 2.4.72，預設的 `Timeout`（60 秒），20 MB 的檔案。讀 2 MiB 之後停 5 秒再讀，全部拿得到；停 90 秒，只拿到 5,051,390 個 byte，然後不聲不響地斷了。nginx 的 `send_timeout` 預設也是 60 秒。128 kbps 的檔案，2 MiB 的一半要播 65 秒，所以開著的連線每讀掉 256 KiB 就補一次；斷了的用 `Range` 接下去。
- **打開和跳各要幾個請求、多久**：10.6 MB 的 FLAC 和 12 MB 的 Ogg，測試用的伺服器加上延遲和頻寬（臨時的測試，沒有留下）。依序跳到 50、51、25、99、10%；每一格是「請求數，毫秒」：

  | 網路 | 檔案 | 打開 | 50% | 51% | 25% | 99% | 10% |
  | --- | --- | --- | --- | --- | --- | --- | --- |
  | 20 ms、100 Mbit/s | FLAC，沒有對照表 | 1，20 | 5，149 | 6，147 | 3，96 | 3，99 | 2，58 |
  | | FLAC，有對照表 | 1，20 | 1，25 | 0，9 | 1，24 | 1，27 | 1，29 |
  | | Ogg | 2，48 | 4，191 | 1，0 | 2，107 | 3，160 | 2，69 |
  | 50 ms、20 Mbit/s | FLAC，沒有對照表 | 1，50 | 5，481 | 6，412 | 3，312 | 3，314 | 2，182 |
  | | FLAC，有對照表 | 1，50 | 1，76 | 0，44 | 1，70 | 1，86 | 1，87 |
  | | Ogg | 2，146 | 4，744 | 0，0 | 3，372 | 3，616 | 1，189 |
  | 100 ms、10 Mbit/s | FLAC，沒有對照表 | 1，100 | 5，957 | 6，820 | 3，617 | 3，623 | 2，363 |
  | | FLAC，有對照表 | 1，100 | 1，152 | 0，89 | 1，140 | 1，172 | 1，174 |
  | | Ogg | 2，286 | 4，1471 | 0，0 | 3，742 | 3，1235 | 1，379 |

  沒有對照表的 FLAC 和 Ogg 是用二分法找的，每找一次就是一個請求；`flac` 編出來的檔案預設有對照表。
- **WPT**：`html/semantics/embedded-content/media-elements`、`content-security-policy/media-src`、`mimesniff/media`、`fetch/range`、`fetch/metadata` 照預期，除了和影音無關、本來就會失敗的一個（`fetch/metadata/generated/element-img.https.sub.html` 的 HTTPS downgrade-upgrade）。
- **mutation test**：142 個，第一輪沒抓到 19 個：16 個補了測試之後抓到；一個是多餘的程式（回應結束說了兩次時留第一次的，其實只說一次），改簡單了；兩個是等價的，記在 `docs/test-gaps.md`。

### 3e 元素的拖曳

2026-12-23，Linux。

- `cargo test` 都過：`media`（14+152）、`dom`（41+453）、`dom_api`（87+290）、`dom_js`（11+1069+1）、`renderer --lib`（413）、`browser`（381+500）；`scenarios audio`。clippy 在 Linux 上，`media` 的也在 Windows 和 macOS 的 target 上。
- **Chrome 和 Firefox 的事件順序**：Chrome for Testing 152.0.7977.82 和 Firefox，headless，2 秒的 WAV。machopo 照 Chrome 的，`dom` 的測試就是這張表。

  | 做什麼 | Chrome 發的事件 |
  | --- | --- |
  | 暫停時跳到 1 秒（或跳到現在的位置） | `seeking`、`timeupdate`、`seeked`、`canplay`、`canplaythrough` |
  | 暫停時跳到最後 | 一樣；`ended` 變成 true，但是不發 `ended` |
  | 接著 `play()` | `seeking`、`play`、`waiting`、`timeupdate`、`seeked`、`canplay`、`playing`、`canplaythrough`，從 0 開始 |
  | 播放中跳到 1 秒 | `seeking`、`waiting`、`timeupdate`、`seeked`、`canplay`、`playing`、`canplaythrough` |
  | 播放中連跳兩次 | `seeking`、`waiting`、`seeking`、`timeupdate`、`seeked`、`canplay`、`playing`、`canplaythrough` |
  | 播放中跳了馬上暫停 | `seeking`、`waiting`、`timeupdate`、`pause`、`timeupdate`、`seeked`、`canplay`、`canplaythrough` |
  | 播放中跳到最後 | `seeking`、`waiting`、`timeupdate`、`seeked`、`canplay`、`playing`、`canplaythrough`、`timeupdate`、`pause`、`ended` |
  | 檔案的資訊還沒來時設 | `durationchange`、`loadedmetadata`、`seeking`、`timeupdate`、`seeked`、`loadeddata`、`canplay`、`canplaythrough` |

  設完馬上讀：`currentTime` 是新的位置、`seeking` 是 true、`readyState` 是 1。Firefox 不同的地方：`readyState` 晚一點才降、暫停時跳到最後也發 `ended`、有 `fastSeek()`（Chrome 沒有）。
- **player 的「跳到了」拿掉了**：跳了之後第一個 `Ready` 就是到了，兩件事說的是同一件。
- **WPT**：`html/semantics/embedded-content/media-elements`、`content-security-policy/media-src` 和 `fetch/range` 照預期，沒有新的過。`seeking/`、`offsets-into-the-media-resource/`、`played-loop.html`、`loop-from-ended.tentative.html` 和 `play-in-detached-document.html` 用的都是 `<video>`，過不了（9 個裡只過了不必播的 `duration.html`）。它們查的事（跳到現在的位置、`Number.MAX_VALUE`、負的、檔案的資訊來之前設）在 `dom` 的測試裡用 `<audio>` 查。
- **`dom_js` 的 `however_it_is_made` 從 3c 起就是壞的**：它拿 `audio/ogg` 當播不了的類型，Ogg 播得了之後沒有跟著改；3c 時沒有跑 `dom_js` 的測試。改成一個沒有的類型。
- **mutation test**：92 個，第一輪沒抓到 17 個：7 個弄壞的是多餘的程式，拿掉了（正在跳的時候另外算位置、已經做過的檢查）；7 個補了測試之後抓到；3 個是等價的，記在 `docs/test-gaps.md`。

### 3f `loop`，無縫

2026-12-23，Linux。

- `cargo test` 都過：`media`（14+168）、`dom`（41+457）、`dom_api`（87+290）、`dom_js`（11+1069+1）、`renderer --lib`（414）、`browser`（381+501）；`scenarios audio`。clippy 在 Linux 上，`media` 的也在 Windows 和 macOS 的 target 上。`player_loop` 40 份同時跑，共 480 次都過。
- **Chrome 和 Firefox 的事件順序**：同 3e 的版本，2 秒的 WAV。接縫照 Firefox 的（它也是無縫的），其他照 Chrome 的。

  | 做什麼 | Chrome（播完跳回去） | Firefox（無縫） |
  | --- | --- | --- |
  | 播到結尾 | `seeking`、`waiting`、`timeupdate`、`seeked`、`canplay`、`playing`、`canplaythrough`；`readyState` 降到 1 再回來 | `seeking`、`timeupdate`、`seeked`；`readyState` 一直是 4 |
  | 播放中跳到最後 | 跳的那一串，接著上面那一串 | 跳的那一串，接著上面的三個 |
  | 播到 1.8 秒才設 `loop` | 會循環 | 一樣 |
  | 播到 1.9 秒拿掉 `loop` | 到 2 秒時 `timeupdate`、`pause`、`ended` | 一樣 |
  | 暫停時跳到最後 | 停在那裡，`ended` 是 false；`play()` 從 0 開始 | 一樣 |
  | 播完之後才設 `loop` | `ended` 變成 false，還是暫停；`play()` 從 0 開始 | `ended` 還是 true |

  兩家在接縫之後 `played` 都是播過的每一段，到結尾和從 0 開始各一段。
- **從裝置出來的聲音**（`a_sound_that_loops_has_no_gaps`）：檔案從頭到尾越來越大聲，每次從最大聲接到最小聲都在 3 ms 以內（轉取樣率的過渡），中間沒有靜音。
- **開頭來得晚時會漏掉一次通知**：重看程式時發現的，先寫了會失敗的測試。原本聲音到了結尾就算進了下一輪，開頭要重新下載、還沒來的時候，之後接上了也不會再說。改成下一輪有聲音出來才算。
- **`audio_element` 有兩個測試不穩定**（3d 和 3e 寫的），機器忙時失敗過，都不是播放的錯：
  - `seeked` 之後馬上 `play()`，那時可能只有一點點聲音，照規範會多一個 `waiting`。改成等到 `canplay`。
  - 測試伺服器要到寫不出去時才知道請求被取消了，6 MiB 的檔案有時整個塞得進兩邊的 socket 緩衝區，它就一直不知道（等 30 秒也沒用，重複 96 次有 2 次）。檔案改成 20 MiB，再等到伺服器知道。改了之後 12 份同時跑，共 192 次都過。
- **WPT**：`audio_loop_base.html` 過。`audio_loop_seek_to_eos.html` 看先後：`wptserve` 沒被要求 `Range` 時不說檔案多大，Ogg 的長度又寫在最後，打開時檔案還沒下載完的話 `duration` 是 `Infinity`。標成 known intermittent，`docs/limitations.md` 補了這種檔案；它查的事在 `dom` 的測試裡查。其他照預期。
- **mutation test**：75 個都抓到。做的途中沒抓到 14 個：6 個弄壞的是多餘的程式或可以更簡單，拿掉或簡化了（重複對時、播完和出錯之後的特例、`started_again` 自己設位置）；8 個補了測試之後抓到（一次越過好幾輪、`reach`、關掉循環時放開等著的 thread、那次讀取不算錯誤、斷掉時關掉也會播完、`StartsAgain` 到了那個時間才說、回應來之前設的 `loop`，兩個）。`一律循環` 的那個會讓測試一直收集聲音、把記憶體吃光，整組跟著被關掉，看起來像跑完了：跑測試的指令加上 `ulimit -v`，並確認每一組的紀錄都有最後的總數。

### 3g WPT、情境、整段的檢查

2026-12-23，Linux。

- **對照決定時找到 3e 漏的一件事**：第 25 條說不知道總長度的檔案下載完就改成真的長度，做出來的是讀到最後才改。伺服器不說多大、MP3 也沒寫長度時，全部下載完了 `duration` 還是 `Infinity`，跳到 300 秒停在 5 秒。改成下載完時 `Media` thread 再看一次檔案的開頭，和一開始就知道多大的檔案說一樣的長度。Ogg 也是，因此全部在手上的檔案一律當成能跳著讀，不管伺服器給不給得了一段。用真的伺服器（chunked）和沒有 Xing 的 MP3 量：

  | | 什麼時候知道長度 |
  | --- | --- |
  | machopo，1 MB | 一載入就知道（69 秒），跳得到 60 秒 |
  | machopo，2.5 MB，播放中 | 播到 47.8 秒，還剩 1.8 MB 時（172.7 秒） |
  | machopo，60 MB，沒按播放 | 前面有 2 MiB 就停，一直是 `Infinity` |
  | Firefox 162，60 MB，沒按播放 | 0.2 秒，整個下載完時 |
  | Chrome 152，60 MB，沒按播放 | 一直是 `Infinity`，也停下載 |

- **8 個長檔案不再擋住同一個伺服器的其他請求**（和「第 3 段的決定之前量的」同一頁）：

  | | 大檔案的請求什麼時候斷掉 | 之後的小檔案 |
  | --- | --- | --- |
  | 沒按播放，預設的 `preload` | 馬上 | 7 ms |
  | 沒按播放，`preload="auto"` | 馬上（Chromium 約 15 秒，Firefox 不斷） | 6 ms |
  | 播 1.5 秒再暫停 | 暫停後約 15 秒，排隊的第 7、8 個接著拿到 | 8 ms |

- `cargo test --workspace`：9,528 個都過，跳過 3 個。整個 workspace 的 clippy、`media` 在 Windows 和 macOS 的 target 上的 clippy、`sanity.py` 的各項都過。
- **WPT**：`media-elements`、`content-security-policy/media-src`、`fetch/range`、`fetch/orb`、`mimesniff` 共 685 個檔案，都照預期。
- 情境 `audio`、`popup-blocker`、`permissions-policy` 過；真的視窗的 `popup-blocker`、`permissions-policy` 也過。真的視窗的 `audio` 會出聲，留給人聽。
- `test.py boundary` 84 個情境都照預期；`--explore 20` 的 20 個 seed 都過。`test.py browser fuzz` 四個各 5 分鐘，沒有找到問題（它的 `Cargo.lock` 跟上了 3c 換的 Symphonia）。這兩項和 8 個長檔案的是在改長度之前跑的，之後的改動只在 renderer 的 `media` 和 `media_player.rs`；其他各項跑的是最後的程式。
- **mutation test**（下載完再看長度的部分）：15 個，14 個抓到，1 個等價（`docs/test-gaps.md`）。一開始沒抓到的另外 3 個：1 個弄壞的是多餘的程式，拿掉了；2 個補了測試。
- **3e 的 `of_a_station_it_goes_back_as_far_as_is_there` 不穩定**（40 份同時跑，240 次有 3 次）：測試拿早一點量到的「讀到哪裡」去算，那時還在往前讀。改成等它停下來再量，之後 player 的測試 40 份同時跑，共 800 次都過。

### 第 3 段 merge 回 `main`

2026-12-23，Linux。檢查是接在 `384320eb`（RFC 0262 在裡面了）後面時跑的，沒有衝突，每個 commit 的內容都沒變；merge 前 `main` 又多了 RFC 0263 的草稿，只有文件，再接到它後面，程式一樣。

- `cargo test --workspace` 9,562 個都過，跳過 3 個；clippy、`media`、`ipc`、`audio`、`protocol` 在 macOS 和 Windows 的 target 上的 clippy、`sanity.py` 的各項、情境 `audio`、`permissions-policy`、`popup-blocker` 都過。
- WPT：和 3g 同樣的目錄，685 個檔案都照預期。
- `test.py boundary` 84 個情境和 `--explore 20` 都照預期；`test.py browser fuzz` 五個各 5 分鐘沒有找到問題。

### 4a 滑桿

2026-12-23，Linux。

- **直立的滑桿沒有做**：決定時說四個方向都做，開始做才發現 machopo 完全沒有 `writing-mode`，直立的滑桿排不出來。滑鼠的位置和方向鍵對每一種書寫方向都算好了，也有單元測試，等有了 `writing-mode` 就能用；第 29 條照這樣改了。
- **和 Chrome 152 對照**（用 CDP 送一樣的滑鼠動作，記下頁面收到的事件）：順序一樣，兩處不同。`lostpointercapture` 在 machopo 排在 `mouseup` 前面，照規格；停用的滑桿在 Chrome 收不到 `mousedown`、`mouseup`，machopo 收得到，是原本就有的限制（`docs/limitations.md`）。
- **找到兩個原本就有的錯**，拖的時候截圖才看出來：只有值變的時候，把手留在原來的地方（layout 不知道要重排），軌道的藍色部分也不重畫（paint 的快取沒有比它）。script 設 `value` 也一樣。兩個都修了，各有測試。
- 停用的滑桿裡面的把手和軌道被點到時，原本還是會送 `click`，也改了。
- **測試**：`computed_style`、`dom`、`dom_api`、`dom_js`、`layout`、`paint`、`style`、`renderer` 都過；這些 crate 的 clippy、`sanity.py` 的各項都過；情境 `demo-forms`、`audio` 過。
- **WPT**：新加五個檔案。`pointerevent_range_input.html` 的 5 個 subtest 過 3 個，另外 2 個是直立的。`the-input-element`、`pointerevents`、`html/rendering/widgets`、`css-writing-modes/forms`、`css-ui` 共 404 個測試，只有 `html/rendering/widgets` 的 3 個和預期不同（`shadow-dom.html`、`input-text-overflow-ellipsis-focused.html` 是非預期的通過，`input-type-button-clip.html` 失敗）；用改動之前的程式跑，結果一樣，和滑桿無關。
- **mutation test**：41 個都抓到。一開始沒抓到的：3 個補了測試（沒有空間可以拖、值對齊到 `step`、停用之後放掉指標），1 個弄壞的是多餘的檢查，拿掉了，1 個是弄壞的寫法本身沒有作用，改寫後抓到。
- **`timers_through_the_windows_members` 不穩定**（`dom_api`，和滑桿無關）：它拿真的時間算兩次呼叫之間過了多久，機器忙的時候就超過。改成離現在很遠的時間，不再受影響。

### 4b 改速度的聲音

2026-12-24，Linux。只有 `media` 的 player，元素還沒有接上（4c）。

- **做了什麼**：`media` 的 `audio_renderer_algorithm`（WSOLA 和重新取樣）、`AudioTimeline`（輸出的第幾個 frame 是檔案的哪裡），和 `Player::set_playback_rate`。重新取樣的比重從 `audio` 搬到新的 crate `media_base`，兩邊共用。
- **速度**（release，48 kHz 雙聲道的音樂，一個核心）：

  | 倍速 | 0.25 | 0.5 | 0.9 | 1.25 | 1.5 | 2 | 4 | 16 |
  | --- | --- | --- | --- | --- | --- | --- | --- | --- |
  | 決定之前的雛形 | 0.39% | 0.32% | 0.10% | 0.21% | 0.34% | 0.49% | 0.75% | 0.73% |
  | 現在 | 0.22% | 0.18% | 0.05% | 0.11% | 0.21% | 0.30% | 0.48% | 0.48% |

  少掉的是找位置時先每 5 個比一次、再比附近的，不算每一個。
- **440 Hz 的純音，雜音比它低多少**：中間的都是 78.6 dB（雛形是 37 到 79 dB）；最差的 100 ms 是檔案的最後，0.25 倍時 31 dB。那是後面沒有東西可以接的 50 ms。頻率和取樣率湊不整的純音差一些（310 Hz 是 24 到 37 dB）：只能挪整數個 frame，Chromium 也是。
- **少做 Chromium 的一步**：找到的那一塊先和原本會接下去的混一次。兩種純音、像人聲的（110 Hz 和它的 11 個倍頻）、兩個不合的音、和弦，各六種速度，中位數最多差 1.4 dB，有好有壞，所以拿掉。
- **Browser 轉取樣率沒有變慢**：搬過去之後一個 frame 21 ns 變 26 ns，原因是寫了 `#[inline]`；拿掉之後 20 ns。
- **測試**：`media` 218 個、`media_base` 3 個、`audio` 51 個都過；這三個加上 `renderer`、`browser` 的 clippy、前三個在 Windows 和 macOS 的 target 上的 clippy、`sanity.py` 的各項都過。`player_rate` 的測試 40 份同時跑，共 800 次都過。
- **mutation test**：90 個都抓到（其中 7 個是測試等不到，40 秒後停掉），另有 1 個等價（`docs/test-gaps.md`）。第一次沒抓到的 19 個：3 個弄壞的是多餘的程式，拿掉了（上面 Chromium 的那一步是其中之一），14 個補了測試，1 個是跑錯了測試，1 個是等價的那個。
- **`paused_and_played_at_once_it_keeps_its_sink` 不穩定**（4,000 次有 1 次，之前就有）：player 的 thread 讀到最後時會問現在播到哪裡，測試沒有等它讀完。等它停下來再往下走，之後 60,000 次都過。
- **`as_much_is_read_ahead_as_there_is_use_for` 也不穩定**（16,000 次有 5 次，之前就有）：先解 2 秒是從 player 的 thread 醒來時播到的地方算，測試當成一定是要完五段之後才醒。放寬到早醒的也算，之後 16,000 次都過。

### 4c 元素的屬性

2026-12-24，Linux。

- **做了什麼**：`playbackRate`、`defaultPlaybackRate`、`preservesPitch` 接到 4b 的 player；`controls` 和 `controlsList` 只反映屬性，控制列是 4d。速度是 0 時 player 停著，但是 `paused` 還是 false（和 Chrome 一樣）。`about:demo` 能選速度，和要不要維持音調。
- **測試**：`dom`、`dom_api`、`dom_js`、`renderer` 和 `<audio>` 有關的都過，情境 `audio`（兩種鍵盤）過。
- **WPT**：`media-elements/` 387 項，沒有非預期的。加了 2 份：`controlsList.tentative.html`（`<audio>` 的過，`<video>` 的不過）、`preserves-pitch.html`（前 2 項過，其他的要 `AudioContext`）；`volumechange-ratechange-queue-task.html` 原本等到逾時，現在全過。
- **沒有加的 WPT**：`playbackRate.html` 全部是 `<video>`。`user-interface/muted-playbackrate.tentative.html` 要 `playbackRate` 是 16 或 0.0625 時 `muted` 是 true，和第 31 條（照 Chrome，都有聲音）相反。
- **mutation test**：32 個都抓到。第一次沒抓到的 1 個（`defaultPlaybackRate` 收下不支援的速度）補了測試；1 個是編譯超過時限，放寬之後抓到。

### 4d 控制列

2026-12-24，Linux。

- **做了什麼**：`<audio controls>` 的控制列（`dom` 和 `dom_api` 的 `media_controls`，樣子在 `html.css`），由一般的按鈕、滑桿和 `<select>` 組成。`about:demo` 的 `<audio>` 用它自己的控制列，頁面原本的按鈕也留著，兩邊互相跟著。
- **和 Chrome 152 對照**（同一個頁面，用 CDP 送一樣的滑鼠和按鍵，比大小、事件、`activeElement` 和截圖）：大小、放不下時藏的順序、頁面收到的事件、Tab 的順序、網頁改 part 的樣式的結果都一樣。刻意不同的寫在 `docs/limitations.md`。
- **對照時找到的錯**，都修了，各有測試：
  - 沒有東西可播時，播放和靜音的按鈕沒有變淡：一般按鈕停用時的規則蓋過了控制列的。
  - 靜音的按鈕有焦點時，外框被裁掉一半，也被旁邊的音量滑桿蓋住。
  - 元素的 `tabIndex` 是 -1。
  - 焦點在控制列裡面時，元素的 `blur()` 沒有作用。這不只是 `<audio>`：任何焦點在自己的 shadow tree 裡的元素都是。
  - 控制列放在 `<label>` 裡時，點它的空白處會去按 `<label>` 的控制項。
- **測試**：`dom`（44 個單元測試、474 個整合測試，下同）、`dom_api`（90、308）、`dom_js`（11、1,069）、`layout`（75、582）、`paint`（14、405）、`renderer`（416）、`style`（18、685）、`style_resolver`（30、66）都過；這些 crate 的 clippy、`sanity.py` 的各項都過。
- **情境** `audio` 加了用滑鼠和按鍵操作控制列的一段，兩種鍵盤都過。select 的選單開著時按下頁面，在它關上之前的幾毫秒按的鍵還是給選單，情境因此先點一個按鈕再等；這是 `<select>` 原本就有的，和控制列無關。
- **WPT**：加了 4 個檔案（控制列的大小和位置、`shadow-dom.html`；後者預期不過的兩項早就過了，拿掉）。`html/rendering`、`media-elements`、`the-audio-element`、label、select、input、focus、`resize-observer`、`pointerevents`、`uievents`、`css-ui`、`shadow-dom` 共 1,077 個測試，5 個和預期不同，都和控制列無關：`input-type-button-clip.html` 失敗、`input-text-overflow-ellipsis-focused.html` 通過（4a 時就是）、`shadow-dom/` 的 3 個通過。
- **mutation test**：110 個都抓到。第一次沒抓到的有 10 個：2 個弄壞的是多餘的檢查，拿掉了（不算在 110 個裡）；8 個補了測試（只有媒體元素有控制列、`<source>` 都試過之後、還沒載入就設的位置、播的時候走到哪裡、不在清單裡的速度、再加一次 `controls` 時不重新觀察、和圖片的 resize observer 分開、平行算 style 時也看得到 `pseudo` 屬性的規則）。

### 4e WPT、情境、整段的檢查

2026-12-24，Linux。

- `cargo test --workspace`：9,642 個都過，跳過 3 個。整個 workspace 的 clippy、`media`、`media_base`、`audio`、`protocol`、`ipc` 在 Windows 和 macOS 的 target 上的 clippy、`sanity.py` 的各項都過。
- **WPT**：`media-elements`、`html/rendering/replaced-elements`、`content-security-policy/media-src`、`fetch/range`、`fetch/orb`、`mimesniff`、`html/dom`。`reflection-embedded.html` 有 76 項從預期不過變成過（`<audio>` 的 `loop` 和 `controls` 屬性，各 38 項；`loop` 是第 3 段做的，那時沒有跑到 `html/dom`），預期改了。另外 `dir_auto-pre-N-between-Rs.html` 和 `dir_auto-pre-mixed.html` 也變成過，是 `dir=auto` 的，這一段沒有動到，沒有改它們的預期。
- 情境 `audio`、`demo-forms`、`focus-ring`、`popup-blocker`、`permissions-policy` 過；真的視窗的 `demo-forms`、`focus-ring` 也過。真的視窗的 `audio` 會出聲，留給人聽。
- `test.py boundary` 84 個情境和 `--explore 20` 都照預期；`test.py browser fuzz` 四個各 5 分鐘，沒有找到問題（它的 `Cargo.lock` 跟上了 `media_base`）。
- 人聲和音樂在其他速度的聲音（第 31 條）之後用耳朵聽過，正常（2026-12-24）：Linux（release，內建喇叭），和 macOS（「第 3 到 5 段在 macOS 上」）。

### 5a FFmpeg 的解碼器；Ogg 裡的 Opus

2026-12-24，Linux。`media` 接上 `media_ffmpeg`（`FfmpegDecoder`），Ogg 裡的 Opus 播得出來；AAC 的檔案在 5b。

- **低位元率的 Opus 不是一包對一包**：8 kbps 的人聲（SILK 的 8 kHz）第一包少 24 個 frame，最後才補上；12 kbps 以上的沒有。照一包一段算的話，開頭和每次跳轉之後會多 0.5 ms 靜音。最後那 24 個只在檔案的結尾沒有任何要丟的時候才聽得到，沒有另外去要。
- **跳轉之前多解多少**：和從頭解的比，純音的檔案（48 kHz、24 kbps，振幅 0.7）在規範的 80 ms 之後還差 0.09 到 0.16，160 ms 差 0.01，320 ms 差 0.00004。所以用現有的 16,384 個 frame（0.34 秒）。SILK 的純音更久（中位數 80 ms 0.10、160 ms 0.01），少數會突然很大聲；`libopus` 一樣，人聲不會（從中間開始解馬上就和原本的一樣）。
- `test-gaps.md` 裡「`symphonia_demuxer` 算開頭不播的那些看不出來」拿掉了：Opus 看得出來。
- **測試**：`media` 32 個單元測試、196 個整合測試都過；`media` 在三個 target 的 clippy、`sanity.py` 的各項都過。
- **mutation test**：24 個都抓到。第一次沒抓到的 4 個：3 個補了測試（跳轉時忘掉留著的、取樣率和聲道和說的不同），1 個弄壞的是多餘的計算，拿掉了（不算在 24 個裡）。

### 5b 自己拆 MP4；AAC

2026-12-24，Linux。

- **和 `ffmpeg` 比**（自己做的 8 個、WPT 的 9 個有聲音的 MP4）：聲音逐個 sample 相同，跳到中間和快結尾的地方也是，一次跳讀 0 到 98 KB；打開約 1 ms（建立 FFmpeg 的 AAC 解碼器）。長度不同的都說得出原因：開頭的空白 `ffmpeg` 的命令列不放、兩段 edit 的接縫它沒有先多解一點、沒有 edit list 的分段檔案它少了第一包（Chrome 說的長度和我們的一樣）。
- **edit list 照 Chrome 全部照順序播**（量過 Chrome 152：一段 4 秒的、兩段共 3 秒的、從後面開始的，長度都對）。不同的一點：長度寫 0（到結尾）的，Chrome 說長度是無限、沒有聲音，我們播到結尾。
- **AAC 的取樣率和聲道靠解一包看**：FFmpeg 的解碼器對 HE-AAC 從第一包就是 48 kHz、2,048 個 frame，檔案沒說是 HE-AAC 時也是。HE-AAC v2 還原上半部的資料只在第一包有，跳過去之後沒有它的話差 0.4（滿的是 1），所以多解 1 秒。
- **錄音的時間會跳動**：Chrome 152 的 `MediaRecorder` 錄的 3 秒，每一包（60 ms）的時間和接著算的差 −6 到 12 ms，MP4 和 WebM 都是。原本照檔案說的，會補 5,621 個 frame 的靜音；改成差不到 50 ms 就接著上一包（`packet_times`；Chromium 從 50 ms 起才警告），解出來的和 `ffmpeg` 相同。
- **沒有目錄的分段檔案，長度是猜的**：90 秒的差 0.6%，8 秒的差 1.5%。Chrome 打開時走過全部的分段，是準的。
- **弄壞的檔案**（把各種欄位改掉、剪短，10 條 thread）：不解碼的 40 秒 316,340 份、打開 128,624 份，沒有 panic，沒有超過 0.7 秒的；最多用 63 MB（分段裡說有很多個一樣的 sample，上限 1,048,576 個）。連同解碼的 25 秒 4,182 份也沒有。
- **5a 漏了一個測試**：`dom_api` 的 `can_play_type` 還寫著 Ogg 的 Opus 播不了，5a 那時沒有跑 `dom_api`，這一步改了。
- **測試**：`media` 34 個單元測試、239 個整合測試，`dom` 474 個、`dom_api` 308 個、`dom_js` 1,069 個、`renderer` 416 個都過；三個 target 的 clippy、`sanity.py` 的各項都過。
- **mutation test**：103 個都抓到，其中 3 個是測試停住（一個讓打開檔案的迴圈不前進，兩個讓檔案打不開、測試等不到聲音）。第一次沒抓到的有 44 個：41 個補了測試；1 個弄壞的是多餘的檢查，拿掉了；2 個是等價的（跳到兩行表格的交界時從哪一行起、從前一段 edit 開始多解），不算在 103 個裡。

### 5c 自己拆 WebM（Opus、Vorbis）

2026-12-24，Linux。

- **和 `ffmpeg` 比**（自己做的 4 個、Chrome 152 錄的 4 個、WPT 的 `media/` 裡 7 個有聲音的）：聲音逐個 sample 相同，連同 Chrome 分段拿的錄音（不說整個檔案和每個 cluster 多長）。
- **時間照整個檔案的起點算**：影片裡聲音比畫面晚開始時，前面是靜音，開頭要丟的那一小段也不會被播出來。第一版從聲音的第一包算起，寫測試時改的。
- **沒寫長度的檔案走一遍**：90 秒的 0.6 ms，一小時的（62 MB，已經在記憶體裡）16 ms。原本只要知道檔案多大，player 就會重新打開一次去量；改成全部都來了才量，免得去等還沒下載的部分。
- **拿掉一個捷徑**：沒有索引、但是每個 cluster 有寫長度的檔案，第一版跳的時候只看每個 cluster 的開頭。一般的走法本來就照長度略過不要的，多這一個只省幾次讀取，這種檔案又少見，所以不留。
- **三個寫好之後讀程式找到、改掉的**：讀到 cluster 的開頭、還沒讀到它的時間就被打斷時，記下的「這個時間在哪裡」會錯一個 cluster；時鐘的刻度寫 0 時每一包都在同一個時間；一個 block 說自己有幾 TB 時，沒有長度的來源會一直讀進記憶體（現在超過 16 MiB 的跳過）。
- **一個不穩定的測試**：新的「電台的 WebM 能往回跳到哪裡」大約三次失敗一次。跳到的時間看當時讀到多遠；秒換回 frame 時 player 是捨去，測試用四捨五入，有些時間差一個 frame。MP4 和 MP3 的那兩個測試是同樣的寫法，三個都改了；整套在很忙時跑 12 次、那三個單獨跑 200 次都過。
- **弄壞的檔案**（7 個檔案，10 條 thread，不解碼的和解碼的各 45 秒）：168,913 份、打開 123,959 份，我們的程式沒有 panic；連同解碼的 56,097 份裡，Symphonia 的 Vorbis 解碼器有一種會除以 0，本來就會接住，也有測試。改完之後不解碼的再跑 40 秒 230,489 份，沒有 panic。
- **測試**：`media` 42 個單元測試、261 個整合測試，`dom` 474 個、`dom_api` 308 個、`dom_js` 1,069 個、`renderer` 416 個都過；三個 target 的 clippy、`sanity.py` 的各項都過。
- **mutation test**：145 個都抓到，其中 2 個是測試停住（一直重新打開檔案量長度、跳的時候從已經丟掉的開頭讀）。第一次沒抓到的有 46 個：40 個補了測試，多半是 Vorbis 一包多長（時間會接著算，錯了也聽不出來，改成直接測）；6 個弄壞的是多餘的程式，拿掉了（再看一次檔頭、遇到接在後面的檔案就停、讀過前面的索引就不讀後面的、超過 8 個位元組的數字、同一個時間的兩個位置挑哪一個、`CodecDelay` 有寫時不看第一包）。

### 5d `.aac`（ADTS）

2026-12-24，Linux。

- **和 MP3 共用一個 demuxer**（`mpeg_audio_demuxer`，原本的 `mp3_demuxer`）：兩種都是一個 frame 接一個，沒寫時間。不同的只有 frame 的開頭怎麼讀，和猜長度時看幾個。
- **和 `ffmpeg` 比**（自己用 `ffmpeg` 編的 7 個，和 WPT 的 `webcodecs/sfx.adts`）：聲音逐個 sample 相同。
- **猜長度看 128 個 frame**：MP3 的 16 個不夠，AAC 的 frame 很少一樣大，量過的 8 個裡有 7 個最多差 12%；看 128 個時這 7 個都在 0.5% 以內。另一個開頭 3 秒很安靜（8 秒），猜成 16 秒。Chrome 152 照位元率猜：90 秒的說 91.04 秒，那個 8 秒的說 156.8 秒，播完也不改。
- **FFmpeg 的解碼器跳了之後留著 HE-AAC 的聲音**：`avcodec_flush_buffers` 清掉 AAC 的，沒清掉它上半部（SBR）的。回到檔案開頭時，第一包（43 ms，本來是靜音）有前面放過的聲音，最大到 0.53，和原本的差不多大。Chrome 用的是同一個函式。改成重開一個解碼器（約 0.09 ms，只在跳的時候），之後跳到開頭和第一次播一個 sample 都不差。
- **MP3 中途換取樣率或聲道的部分**：原本照樣交給解碼器，它不解，於是空一段；改成和 `.aac` 一樣跳過，兩種同一條規則。
- **弄壞的檔案**（6 個檔案，10 條 thread，不解碼的和解碼的各 25 秒）：323,483 份，沒有 panic。
- **測試**：`media` 43 個單元測試、268 個整合測試，`dom` 474 個、`dom_api` 308 個、`dom_js` 1,069 個、`renderer` 416 個都過；三個 target 的 clippy、`sanity.py` 的各項都過。
- **mutation test**：35 個都抓到。第一次沒抓到的有 9 個：5 個補了測試（標頭的每一個欄位、交給解碼器的不含標頭、還沒下載的部分不去等）；4 個是多餘的程式，拿掉了（取樣率和聲道數不對時解碼器本來就打不開，佔 3 個；MP3 不一樣的 frame 的特例）。

### 5e WPT、情境、整段的檢查

2026-12-24，Linux。

- `cargo test --workspace`：9,735 個都過，跳過 3 個。整個 workspace 的 clippy、`media` 在 Windows 和 macOS 的 target 上的 clippy、`sanity.py` 的各項都過。
- **WPT**：`media-elements`、`the-audio-element`、`mimesniff/media`、`content-security-policy/media-src`、`html/rendering/replaced-elements`、`fetch/orb`、`fetch/range` 和 `element-audio` 的兩個。`media-sniff` 的 MP4 和 WebM 有 12 項從預期不過變成過，它的 `.ini` 拿掉了。沒有別的可以加進清單：其他用 MP4 或 WebM 的都要 `<video>`。
- **`about:demo`** 的曲子多了 AAC（MP4）和 Opus（WebM）的檔案，情境 `audio` 換成這兩個各播到最後。
- **情境裡一個先後的問題**（不是瀏覽器的）：按鍵不等選單在視窗裡打開，太早到的方向鍵進了頁面，直接換了選項，選單才打開並留著。第 4 段寫情境時看過這個樣子，那時以為是選單關得慢。改成先等選單打開，和 `demo-forms` 一樣。
- 這一段只動了 `media`，沒有動到 Browser 和 renderer 之間的東西，所以沒有跑 `test.py boundary` 和 `browser fuzz`（第 4 段做完時跑過）。
- **用耳朵聽過**（release，真的視窗，內建喇叭）：`about:demo` 的 Sound 那一段，連同 AAC 和 Opus，正常。
- Windows 和 macOS 之後做完了（「第 3 到 5 段在 macOS 上」和「第 3 到 5 段在 Windows 上」）。

### 第 3 到 5 段在 macOS 上

2026-12-24，和前面同一台 MacBook Air（M4，10 個核心，macOS 26.7.3），輸出是內建喇叭。程式是 `11296e40`。

- `cargo test --workspace` 9,733 個都過，跳過 3 個；整個 workspace 的 clippy、情境 `audio` 也過。
- 聲音的測試重複跑（同時 6 份），沒有失敗：`audio` 51 個、`browser` 的 `audio_element`、`autoplay`、`audio_output` 22 個、`renderer` 的聲音和 `media_player` 39 個各 200 次，`media` 268 個 40 次。
- **人聽過 `about:demo#audio-demo`，都正常**：播、拖曳；勾「Again and again」之後接回開頭；它自己的控制列（播、拖進度和音量、從「⋮」換速度）；「File」換成 AAC 和 Opus。
- **人聽過人聲和音樂變速（第 31 條），正常**：自己做的一頁，請人聽的是 `<audio>` 用 0.5、0.75、1.5、2 倍播的。人聲是 macOS 的 `say` 說的中文（AAC，160 kbps），音樂是合成的撥弦加鼓（Opus，128 kbps）。沒有聽真人的錄音和真的歌曲。
- **AAC 和 Opus 聽得到一點和 WAV 不同的雜音，是檔案壓縮時就有的**：那兩個檔案只有約 20 和 17 kbps。每個音底下的雜音，WAV 是 -92 dB，AAC 是 -17 到 -31 dB，Opus 是 -29 到 -42 dB。`media` 在這台上解出來的和 `ffmpeg` 的命令列一樣長，差最多 0.0000001（AAC）和 0.00002（Opus）。

### 第 3 到 5 段在 Windows 上

2026-12-24，i9-13900K（32 條邏輯核心）、Windows 11，程式是 `11296e40`，輸出是 INZONE Buds（2.4 GHz 無線耳機，48 kHz）。播放的程式沒有改。

- `cargo test --workspace`：9,716 個過，跳過 4 個，2 個失敗：`browser` 的 `what_is_far_on_in_a_file_is_asked_for` 和 `a_long_file_is_asked_for_again_as_it_is_played`。
- **那兩個是測試用的 server 的問題，改好了**：它們等 server 發現 client 放棄了 body。Windows 的一次 `send` 不管多長都整個收下（21 MiB 9 ms 就回來），server 寫完了，看不到後來的放棄。`net` 的 `test_server` 改成一次寫 64 KiB。改完重跑用到它的三個 crate，`net`（248+276）、`browser`（381+500）、`shell`（139+1,145）都過；`audio_element` 的 14 個重複跑 40 次沒有失敗。整個 workspace 沒有再跑一次。
- 情境 `audio` 兩種鍵盤都過。
- `about:demo` 用耳朵聽過，都正常：播放、用滑鼠拖進度和音量、換速度、「Again and again」接回開頭、AAC 和 Opus 的檔案。
- 沒有做的：人聲和音樂在其他速度的聲音（第 31 條；demo 只有單音的曲子）。

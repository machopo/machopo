# RFC 0260 的進度：`<audio>` 和播放流程

<!-- 設計理由寫在 README.md，支撐決定的量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-22
完成日期：2026-12-24（Linux：Fedora 45；macOS 26；Windows 11）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 聲音輸出：`cpal` 和「要了才給」的原型、聲音自己的通道、`audio` crate、接上 renderer | ✅ | 2026-12-23 |
| 2 播得出來：`media` crate、MP3 和 WAV、元素、請求和安全檢查、autoplay | ✅ | 2026-12-23 |
| 3 拖曳和更多格式：自己拆 MP3、FLAC、Ogg Vorbis、下載停下來和接下去、ORB、`loop` | ✅ | 2026-12-23 |
| 4 控制列和速度：能用滑鼠拖的滑桿、改速度的聲音、`playbackRate`、控制列 | ✅ | 2026-12-24 |
| 5 AAC、Opus：接上 FFmpeg 的解碼器，自己拆 MP4、WebM、`.aac` | ✅ | 2026-12-24 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 聲音輸出 | 混音、每一種聲道數、轉取樣率、暫停、拖曳、音量、答得太晚、名額、壞的請求 | `cargo test -p audio`；`cargo test -p protocol --lib audio` |
| | 混音的 thread 和 callback 之間的記憶體順序 | `CARGO_TARGET_DIR=target/miri cargo +nightly-2026-10-01 miri test -p audio --lib -- two_threads` |
| | 真的裝置：開、時間、換裝置、沒有裝置、伺服器斷線、睡眠 | `cargo run -p audio --example play -- 60 0.02`，三個平台；邊放邊換預設的裝置、拔耳機、睡眠（`crates/audio/README.md` 的「測試」） |
| | Browser：接上 renderer、它結束、壞的請求、名額、要第二次 | `cargo test -p browser --lib -- audio_service sound a_renderer_in_this_process_plays a_renderer_there_is budgets` |
| | renderer 的聲音：要通道、答 Browser 要的、拖曳、音量、沒有人聽得到時 | `cargo test -p renderer --lib -- audio_output sound` |
| | 真的 renderer process 播的聲音從 Browser 的裝置出來 | `cargo test -p browser --test it audio_output` |
| 拆檔案和解碼 | 和 `ffmpeg` 解出來的一樣、長度、標籤、一次只來一點、斷線、壞的檔案、`canPlayType` 的表 | `cargo test -p media` |
| | MP3：和 Symphonia 拆的一樣；拖曳到讀過的地方是準的，沒讀過的估得多準；WAV 的拖曳 | `cargo test -p media --test it -- mp3 wav broken`；`cargo test -p media --lib` |
| | FLAC、Ogg：解出來的和 `ffmpeg` 一樣；拖到每一種位置；接在一起的、有兩條聲音的、對照表是錯的、讀到一半被打斷的 | `cargo test -p media --test it -- flac ogg broken` |
| | MP4：目錄在前或在後、同一件事的各種寫法、edit list、iTunes 的長度、分段的（有沒有 `sidx`、長度）、跳到每一種位置、不準的時間；AAC 的三種 | `cargo test -p media --test it -- mp4 aac broken`；`cargo test -p media --lib` |
| | WebM：索引在前、在後、沒有，說不說長度，一個 block 有好幾包，開頭和結尾不播的，聲音比畫面晚開始，不準的時間，跳到每一種位置，沒寫長度的什麼時候知道 | `cargo test -p media --test it -- webm broken of_a_webm`；`cargo test -p media --lib -- ebml vorbis` |
| | `.aac`：和同一段聲音在 MP4 裡時一樣，HE-AAC 的兩種，有沒有檢查碼，長度，跳到每一種位置，不一樣的 frame；跳了之後沒有留下前面的聲音 | `cargo test -p media --test it -- adts mp3_seek broken`；`cargo test -p media --lib -- adts` |
| | Opus：開頭和結尾不播的、解碼器留著的、聲道的順序、跳到每一種位置、壞掉的一包 | `cargo test -p media --test it opus`；`cargo test -p media --lib opus` |
| 播放流程 | player：播、暫停、接著播、聲音不夠時等、播完、沒有人聽得到、排隊和上限、關掉時全部放手 | `cargo test -p media --test it player`；`cargo test -p media --lib` |
| | player 的跳：暫停中、播放中、沒有人聽得到時、還在等資料時、連跳好幾次、跳到最後、估的位置；全部下載完才知道的長度 | `cargo test -p media --test it player_seek` |
| | 下載：留多少、停下來、從中間接下去、沒有 `Range` 或不知道長度的伺服器、斷線、檔案換了、轉址到別的地方 | `cargo test -p media --test it download`；`cargo test -p renderer --lib -- media`；`cargo test -p browser --test it -- audio_element` |
| | `loop`：每一輪逐個 sample 相同（WAV、MP3、FLAC、Ogg）、接縫的時間、半路打開和關掉、暫停、沒有人聽得到、開頭來得晚或要不回來；事件的順序；從裝置出來的聲音沒有空隙 | `cargo test -p media --test it player_loop`；`cargo test -p dom --test it -- media`；`cargo test -p renderer --lib -- media_player`；`cargo test -p browser --test it -- a_sound_that_loops_has_no_gaps`；`python3 scripts/test.py scenarios audio` |
| | 改速度的聲音：純音的音調和雜音、長度、換速度時沒有「啪」、聽到哪裡、要先解多少、暫停、跳、循環、沒有人聽得到時 | `cargo test -p media --lib`；`cargo test -p media --test it player_rate`；`cargo test -p media_base` |
| 元素 | 選來源、狀態、事件的順序、`play()` 的 promise、音量、離開文件、不被回收 | `cargo test -p dom --test it -- media`；`cargo test -p dom_api --test it -- media`；`cargo test -p dom_js --test it -- media_elements a_window_gone` |
| | 元素的拖曳：事件和狀態照 Chrome 的順序；檔案的資訊還沒來時設的、連設好幾次、拖到最後、播完再播、拖曳中斷線；`seekable`、`played`；不知道長度的檔案 | `cargo test -p dom --test it -- media`；`cargo test -p dom_api --test it -- media`；`cargo test -p renderer --lib -- media_player`；`cargo test -p browser --test it -- where_a_page_sends_its_sound`；`python3 scripts/test.py scenarios audio` |
| | `playbackRate`、`defaultPlaybackRate`、`preservesPitch`、`controls`、`controlsList` | `cargo test -p dom -p dom_api -p dom_js -p renderer media`；WPT 的 `volumechange-ratechange-queue-task.html`、`controlsList.tentative.html`、`preserves-pitch.html`；情境 `audio` |
| | autoplay：這個 frame 和祖先的操作、`allow=autoplay`、剛開的視窗、同一個網站換頁、別的網站和網址列、`--autoplay-policy` | `cargo test -p dom --test it -- media`；`cargo test -p browser --test it -- autoplay`；`cargo test -p browser --lib -- a_user_acts_in users_acting a_page_is_held`；`cargo test -p shell --bin machopo -- when_pages`；`python3 scripts/test.py scenarios audio` |
| | `<audio>` 從伺服器的檔案到裝置：播完、請求的標頭、播不了的檔案、斷線、`<source>`、CSP、`blob:`、離開頁面 | `cargo test -p browser --test it -- audio_element`；`cargo test -p renderer --lib -- media_player media_elements_file` |
| | AAC 和 Opus 在頁面裡播得出來、和 WAV 一樣長 | `python3 scripts/test.py scenarios audio`；`python3 scripts/test.py wpt mimesniff/media/` |
| 請求和邊界 | 請求：`Sec-Fetch-Dest: audio`、不壓縮、轉址升級成 `https:`、問 `media-src`、網址裡的帳號密碼、DevTools 的類型 | `cargo test -p net -p site -p protocol`；`cargo test -p browser --lib -- credentials`；`cargo test -p renderer --lib -- network_agent` |
| | ORB：從中間要一個檔案，從頭看過的那個文件才放行 | `cargo test -p net -- orb media_urls`；`cargo test -p browser --lib -- media_urls the_middle_of` |
| | DevTools 看到的聲音的請求 | `cargo test -p shell --test it -- a_sound_files_request_is_told` |
| 控制列 | 有哪些、跟著元素的狀態、太窄時藏哪些；滑鼠和按鍵；頁面收到哪些事件；樣子和大小 | `cargo test -p dom -- media_controls`；`cargo test -p dom_api --test it media_controls`；`cargo test -p style --test it parts`；`cargo test -p layout --test it an_audio_with_controls`；`python3 scripts/test.py wpt html/rendering/`；`python3 scripts/test.py scenarios audio` |
| | 滑桿：按、拖、放開、在外面放開、拖的時候被停用；由左到右和由右到左；事件的順序；方向鍵；把手和軌道跟著值動 | `cargo test -p dom_api -- controls slider`；`cargo test -p dom --test it ua_shadow`；`cargo test -p layout --test it a_ranges_thumb`；`cargo test -p paint --test it range`；`python3 scripts/test.py scenarios demo-forms`；`python3 scripts/test.py wpt pointerevents/` |

## 做過的檢查

機器：Linux 是 Framework Laptop 13（Ryzen AI 9 HX 370，24 條邏輯核心，Fedora 45，PipeWire 1.6.12）；macOS 是 MacBook Air（M4，10 個核心，macOS 26.7.3）；Windows 是桌機（i9-13900K，32 條邏輯核心，Windows 11）。沒寫平台的是 Linux。

**測試**

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace`（Linux） | 9,735 個通過、0 個失敗、跳過 3 個 |
| `cargo test --workspace`（macOS，`11296e40`） | 9,733 個通過、0 個失敗、跳過 3 個 |
| `cargo test --workspace`（Windows，`11296e40`） | 9,716 個通過、2 個失敗、跳過 4 個。失敗的是測試用的 server 的問題（見「不穩定的測試」），修好之後重跑用到它的 `net`、`browser`、`shell` 都過，整個 workspace 沒有再跑一次 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的各項、`protocol_overview.py --check` | 都過。clippy 在 Linux 和 macOS 上跑的是最後的程式；Windows 上只跑過第 1 段的，之後的在 Linux 上對 Windows 的 target 跑 `media`、`media_base`、`audio`、`protocol`、`ipc` |
| 聲音的測試重複跑 | macOS：同時 6 份，`audio`、`browser`、`renderer` 的各 200 次，`media` 40 次；Windows：`media` 和 `media_player` 各 200 次，`browser` 的 100 次，`audio_element` 再 40 次；Linux：每一步都在很忙時重複跑過。最後都沒有失敗 |
| WPT：`media-elements`、`the-audio-element`、`mimesniff/media`、`content-security-policy/media-src`、`html/rendering/replaced-elements`、`fetch/orb`、`fetch/range`，每一段另外跑改到的目錄 | 照預期。和預期不同的都查過：不是這份的（用改動之前的程式跑也一樣），或是變成會過、改了預期 |
| 情境 `audio`（兩種鍵盤）、`demo-forms`、`focus-ring`、`popup-blocker`、`permissions-policy` | 都過；`audio` 在三個平台上都過。真的視窗的跑過 `audio` 以外的四個 |
| `test.py boundary` 的 84 個情境和 `--explore 20`、`test.py browser fuzz`（各 5 分鐘） | 第 1 到 4 段各跑一次，照預期、沒有找到問題。第 5 段只動了 `media`，沒有再跑 |
| Miri：`audio` 的 `two_threads`、`ipc` 的 `end_in_message` | 過 |

**用耳朵聽**（真的視窗；macOS 和 Linux 是內建喇叭，Windows 是 2.4 GHz 無線耳機）

- `about:demo` 的 `<audio>` 在三個平台上都正常：播、拖曳、用滑鼠拖進度和音量、換速度、「Again and again」接回開頭、AAC 和 Opus 的檔案。
- 人聲和音樂用別的速度播（0.5 到 2 倍），macOS 和 Linux 上正常。macOS 的是電腦合成的中文和撥弦加鼓，Linux 的是一段英文和一段吉他。Windows 上沒有聽。
- `about:demo` 的 AAC 和 Opus 聽得到一點雜音，是檔案壓縮時就有的（約 20 和 17 kbps）：`media` 解出來的和 `ffmpeg` 的命令列差最多 0.0000001 和 0.00002。

**真的裝置**（`audio` 的 `play` 和真的 renderer process）

| | Linux | macOS | Windows |
| --- | --- | --- | --- |
| 放 30 到 60 秒 | 沒有斷音，沒有更正時間 | 同左 | 沒有斷音，開始時更正一次（10 ms） |
| 換預設的裝置 | 半秒內換過去，不用重開 | 系統自己接，不用重開；晚 168 到 388 ms | 每秒看一次，看到之後約 40 ms 重開 |
| 拔掉耳機、放回盒子 | 約 1 秒內回到喇叭 | 1.6 秒，接著播 | 19 ms 後在下一個裝置上重開；插回去也接得回來 |
| 睡眠 | 26 ms 後重開，接著播 | 不到 1 秒，接著播 | 不到 1 秒，接著播 |
| 聲音伺服器結束再開 | 1 秒內接回來 | — | — |

- 醒來之後時間會更正一陣子，聲音沒有斷：Linux 上 3.2 秒裡 45 次、共 272 ms，是 `chronyd` 用調快時鐘的方式補時間【推論】；macOS 上約 3、7、11 秒各一次、每次 5 ms，原因沒有查，`<video>` 對時間之前再看。
- Linux 上插上耳機不會自己換過去，是系統記得之前選的喇叭，不是 machopo 的。

**電腦很忙時答得及不及**（真的 renderer process 在 sandbox 裡用 `<audio>` 播 MP3，真的裝置；一段 40 ms）

| | 忙的 thread | 聲音的 thread 提高優先權（現在的） | 一般優先權（對照） |
| --- | --- | --- | --- |
| macOS，20 秒，各 3 次 | 10 | 最慢 0.18 ms，沒有斷音 | 最慢 10.68 ms，沒有斷音 |
| | 30 | 最慢 0.19 ms，沒有斷音 | 最慢 45.26 ms，每次都斷 3 到 17 ms |
| Windows，6 或 15 秒 | 32 | 最慢 0.69 ms，沒有斷音（1 次） | 沒有量 |
| | 96 | 最慢 5.23 ms，沒有斷音（4 次） | 6 秒的檔案播了 11.8 和 15.4 秒 |

- Windows 上看 `Starved` 看不出斷音：晚的是 Browser 混音的 thread 自己，不是 renderer。要數裝置那裡缺多少。
- 沒有查的：Windows 上 96 條時，從 `play()` 到 `ended` 比檔案長（15 秒的多約 3.5 秒），中間沒有斷。沒有量的：同時播很多個、renderer 的 main thread 也很忙時。

**解出來的對不對**

- 和 `ffmpeg` 逐個 sample 比：25 個 MP3 和 WAV 差不到 0.000002；17 個 MP4、15 個 WebM（連同 Chrome 152 錄的）、8 個 `.aac` 相同，跳到中間和快結尾的地方也是。長度不同的都說得出原因。FLAC 和 Ogg 的比對在 `media` 的測試裡。
- 自己拆的 MP3 和 Symphonia 逐個 packet 比：三種版本、各三種取樣率、一或兩個聲道、14 種位元率、Xing、LAME、VBRI 都一樣。
- 拖曳到 MP3 沒讀過的地方（10 分鐘的檔案，199 個位置）：固定位元率平均差 0.01 秒；有 Xing 的平均 0.4 到 0.8 秒、最多 3.1 秒；變動位元率又沒有 Xing 的 60 到 139 秒，很少見，下載好的部分照樣是準的。
- **弄壞的檔案**，都沒有卡住，我們的程式沒有 panic，Symphonia 的接得住：MP3 和 WAV 72 萬個；MP4 不解碼的 316,340 個、解碼的 4,182 個；WebM 230,489 個；`.aac` 323,483 個；直接給 Symphonia 的封包 1,980 萬個、解碼器的設定 7,700 萬份。
- 轉取樣率（8 到 192 kHz 轉成 48、44.1、16 kHz）：純音的強度差不到 0.05 dB，多出來的都低於 −95 dB。

**效能**（release，一個核心的百分比）

| 什麼 | 結果 |
| --- | --- |
| 解 5 分鐘的 MP3、WAV | 0.19 秒、0.04 秒 |
| 混音：1 條 44.1 kHz；256 條 48 kHz、44.1 kHz、192 kHz | 1.2%；12%、52%、80%，都沒有斷音 |
| 改速度（48 kHz 雙聲道）：0.5、1.5、2、16 倍 | 0.18%、0.21%、0.30%、0.48% |
| 打開檔案：MP3、MP4（連同建立 AAC 解碼器）；量一小時、沒寫長度的 WebM | 約 20 微秒、約 1 ms；16 ms |

一頁 8 個長檔案不再擋住同一個伺服器的其他請求：沒按播放的馬上放開連線，小檔案 6 到 8 ms 拿到（之前到結束都拿不到）；播了再暫停的約 15 秒後放開。

拖曳要幾個請求、多久（100 ms、10 Mbit/s 的網路，10 MB 上下的檔案，跳到五個位置）：有對照表的 FLAC 每次最多 1 個、89 到 174 ms；沒有對照表的 FLAC 2 到 6 個、363 到 957 ms；Ogg 最多 4 個、1.5 秒。

**找到、改掉的**（留下對之後有用的）

- **只有真的裝置才看得到的**：一次把裝置要的都混完，renderer 來不及答，接回來之後 50 ms 又斷一次，改成照時間慢慢補；Linux 的聲音伺服器斷線時 `cpal` 退到 ALSA、伺服器回來也不接回去；Windows 拔掉裝置之後聲音再也回不來（已決定的事項第 12 條）。
- **`preload="metadata"` 時 `canplay` 一直不發生**（WPT 找到的）：等它才 `play()` 的頁面永遠不會播。改成「本來就只要準備這麼多」時算 `HAVE_ENOUGH_DATA`，Chromium 也這樣做。
- **不知道總長度的檔案，下載完了 `duration` 還是 `Infinity`**：做出來的是讀到最後才改，和第 25 條不一樣。對照決定時找到的。
- **FFmpeg 的 `avcodec_flush_buffers` 留著 HE-AAC 上半部的聲音**：跳回開頭時有前面放過的，最大到 0.53。Chrome 用的是同一個函式。改成重開一個解碼器（約 0.09 ms）。
- **Chrome 的 `MediaRecorder` 錄的檔案時間會跳動**（−6 到 12 ms）：照檔案說的會補進靜音，改成差不到 50 ms 就接著上一包。
- **原本就有的**：滑桿只有值變時，把手和軌道的藍色不跟著動；焦點在元素自己的 shadow tree 裡時 `blur()` 沒有作用；A 嵌 B 嵌 A 時，在外層動作裡層沒有算；在空白的地方按下去關掉 popover 時，Browser 沒有被告知使用者動作過。
- **漏跑測試的兩次**：3c 加了 Ogg、5a 加了 Opus，`dom_js` 和 `dom_api` 拿它們當「播不了的類型」的測試壞了，後面的步驟才發現。加新的格式時，`dom_api`、`dom_js` 的也要跑。

**不穩定的測試**，都找到原因、改好了：

- 測試用的 server 要到寫不出去才知道 client 放棄了，而整個 body 可能都進了緩衝區：檔案改大；Windows 的一次 `send` 不管多長都整個收下，改成一次寫 64 KiB。
- `browser` 有五個在 Windows 上跑不完：當 renderer 的那一端沒有交給 `IoLoop`，Windows 的通道在那之前不寫。改成和真的 renderer 一樣有自己的 IO thread。
- `ipc` 的 `a_child_has_its_end_and_nothing_else_of_its_hosts`（Linux，之前就有）：同一個檔案的另一個測試暫時讓 fd 可以被繼承，剛好那時啟動的 child 多拿到一個。
- 其他的都是測試猜時間或先後：`seeked` 之後馬上 `play()` 會多一個 `waiting`、電台還在往前讀時就量「讀到哪裡」、秒換回 frame 時捨去和四捨五入差一個、`paused_and_played_at_once_it_keeps_its_sink`、`as_much_is_read_ahead_as_there_is_use_for`、`timers_through_the_windows_members`、情境裡按鍵不等選單打開。
- **沒有修的**：`ipc` 的 `inherited_pipe::children_started_at_once_each_have_their_own_ends_alone` 在 macOS 上偶爾失敗（`main` 上也是，800 次有 17 次）：macOS 沒有 `pipe2`，另一條 thread 剛好在中間啟動 child 時，那個 child 多拿到一端【從標準函式庫的程式推的】。

**mutation test**

最後除了等價的和測不到的（`docs/test-gaps.md`）都抓得到；有些是測試等不到、到時間才停，也算抓到。第一次沒抓到的，多半補了測試；弄壞的是多餘的程式時，把那段程式拿掉。

| 弄壞的 | 條數 | 第一次漏的 |
| --- | ---: | ---: |
| 混音、時鐘、裝置（`audio`），接上 renderer（`renderer`、`browser`、`ipc`） | 208 | 23 |
| `media` 的解碼和 player | 187 | 61 |
| 請求、元素、接起來、autoplay（`dom`、`dom_api`、`renderer`、`browser`） | 400 | 53 |
| ORB、自己拆 MP3、player 的跳、FLAC 和 Ogg | 194 | 至少 22 |
| 下載、元素的拖曳、`loop` | 324 | 54 |
| 滑桿、改速度、速度的屬性、控制列 | 273 | 35 |
| FFmpeg 的解碼器、MP4、WebM、`.aac` | 307 | 103 |

**沒有試的**

- 睡得更久、休眠、所有輸出裝置都不見；取樣率不是 48 kHz 的真的裝置（Linux 上用虛擬的喇叭試過 44.1 和 96 kHz）。
- 聲音的通道上任意先後的壞訊息（`docs/test-gaps.md`）。

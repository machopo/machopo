# RFC 0260 的細節：`<audio>` 和播放流程

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

**這些事實怎麼來的**（2026-12-22）：

- 做之前的 machopo 是讀程式和 grep 出來的。
- Chromium、Firefox、WebKit 的是當天的 `main`，從原始碼讀的；`cpal` 是 v0.18.2 的原始碼；`cubeb` 是 0.39.0 的 `Cargo.toml`、build script 和 API。
- 寫的時候還沒有編譯、沒有放過聲音。之後量的各自寫著日期和機器：「原型量到的」、「拖曳、下載和 `loop`：量三家」、「事件的順序」、「拆 MP4 和 WebM」。標【推論】的是從讀到的東西推出來的，標【照記憶】的沒有查。
- Firefox 和 WebKit 的播放流程，除了各條決定寫到的，沒有讀。

## 做之前的 machopo

已經有、用得上的：

| 什麼 | 在哪裡 | 怎麼用 |
| --- | --- | --- |
| 串流的 body、有背壓的 data pipe | `renderer` 的 `fetch_stream.rs`，`ipc::data_pipe::Consumer` | 不讀就自然停下來；`Consumer` 交給 `Media` thread |
| `Range` 請求和 `206` | `net` 的 `http.rs`（送 `Accept-Encoding: identity`）、`blob.rs` | 拖曳、停下來之後接下去 |
| 再開一條通道 | `ipc` 的 `Link::channel_ends`（兩個 child 之間：網頁到 GPU process 的那一條）、`Link::channel_to_peer`（Browser 和它自己的 child 之間，1e 加的） | 聲音的通道 |
| 共用的時鐘 | `ipc::TimeTicks`（Linux、macOS 是 `CLOCK_MONOTONIC`，Windows 是 QPC） | 「第幾個 frame 在什麼時間出喇叭」 |
| DOM 往宿主的命令 | `dom_api` 的 `LoadSink` | 元素要一個 player；之後的命令直接給 player（`dom` 的 `MediaPlayer`） |
| 進行中的工作讓物件不被回收 | `ExecutionContext` 的 `xhrs`、`websockets` | 播放中的元素 |
| user activation | `dom` 的 `window.rs`（`has_sticky_activation`、`has_transient_activation`） | autoplay |
| user agent 的 shadow tree | `dom` 的 `ua_shadow.rs`（range 的 slider） | 控制列 |
| 惰性的背景 thread | `renderer` 的 `canvas_encoder.rs`、`font_decoder.rs`，結果用 `MainThreadTask` 排回 | `Media` thread |
| 每個 renderer 的額度 | `browser` 的 `renderer_budget.rs` | stream 的數量和 PCM 的量 |

那時缺的、要改的：

- `audio`、`video` 只是認得的標籤名（`dom_api` 的 `html.rs`、`declare.rs`），interface 是 `HTMLElement`。
- `protocol` 的 `RequestDestination` 沒有 `audio`、`video`。CSP 的 `media-src` 已經解析，沒有請求對應到它；`mixed_content.rs` 的可升級的一類只有圖片。
- `net` 的 `orb.rs` 的 `range_from_the_middle` 擋掉每一個從中間開始的 `206`，註解寫的理由就是還沒有媒體元素。
- 帶 `Range` 的請求完全不進 HTTP cache（`http_cache/request_headers.rs`）。
- `PermissionsPolicyFeature` 沒有 `autoplay`；`site::sandbox` 已經有自動的功能的旗標。
- `ipc` 的 data pipe 只能由 Browser 開給 renderer；renderer 往 Browser 沒有一般的 pipe。
- CI 的系統套件只有 `libfontconfig1-dev`（`.github/actions/setup/action.yml`）。

## `cpal` 的原始碼

### 三個平台用什麼

| 平台 | `cpal` 0.18.2 | Chromium |
| --- | --- | --- |
| macOS | CoreAudio 的 Audio Unit | 同（`audio_auhal.cc`） |
| Windows | WASAPI shared mode，`AUTOCONVERTPCM`；開的是「預設裝置」這個虛擬的裝置，換了由系統改接；`cpal` 同時回報 `StreamInvalidated`，叫你重開 | WASAPI shared mode（`audio_low_latency_output_win.cc`） |
| Linux | 預設只有 ALSA；PipeWire、PulseAudio 是 feature（0.18.0，2026-06），打開後依序試 PipeWire、PulseAudio、ALSA | 先 PulseAudio，連不上時 ALSA |

授權是 Apache-2.0。2026-12-22 看的時候 4,067 個 star、127 個開著的 issue，最後一次 push 是 2026-12-19。

### 要避開的

- **macOS 上開輸出會改硬體**：`build_output_stream_raw` 先呼叫 `set_physical_format`，失敗時退到 `set_sample_rate`，兩個設的都是裝置，不是這條 stream。所以一律用 `default_output_config` 回的（裝置現在的）開，取樣率自己轉。`BufferSize::Fixed` 改的也是整個裝置的屬性，macOS 上用 `Default`。Chromium 的 AUHAL 照 `HardwareSampleRate` 開，也不改裝置。
- **三個平台的時刻不能互相比**：macOS 是 host time，Windows 是 QPC，PulseAudio 的是從 stream 建起來那一刻算的 `Instant`。所以只用 `playback - callback` 這個差，加上進 callback 時自己取的 `TimeTicks`。
- **macOS 上 `cpal` 的 `playback` 多算一個 buffer 和 safety offset**（內建喇叭上量到 11.65 ms）：它把 callback 的 `mHostTime` 當成「現在」，再加裝置的 buffer、safety offset 和延遲。Chromium 把同一個值當成「這些 frame 要出去的時間」，只加硬體的延遲（`AUHALStream::GetPlayoutTime`）。照上一條的做法（自己取的現在加上差）會剛好避開，原型量過。
- **macOS 上 `cpal` 沒算 `kAudioStreamPropertyLatency`**：它只加 buffer、safety offset 和裝置的延遲。這台 MacBook Air 的內建喇叭這一項是 556 個 frame（11.6 ms），內建麥克風是 2,399 個（50 ms）。Chromium 有加（`core_audio_util_mac.cc` 的 `GetHardwareLatency`）。原型用有線的 USB 麥克風量的結果：不補晚 12.2 ms，補了剩 0.6 ms。`<video>` 之前處理。
- **聲音停了不一定有通知**：macOS 和 Windows 睡眠再醒來時 `cpal` 什麼都沒有回報，只是 callback 不來、醒來之後又來。所以「還在播」要看 callback 有沒有來，不能只等錯誤。
- **WASAPI 換裝置之後一定要重開 stream**：系統會自己改接，聲音聽起來正常，但是 `cpal` 說的延遲從此多出一截，換幾次就到 2 秒（原型量過），`currentTime` 會跟著錯。收到 `StreamInvalidated` 就重開，重開之後是對的。
- **PulseAudio 上 `Host` 只建一個**：每個是一條連線和一條 thread，丟掉之後不會關，而 server 給所有程式的連線有上限；每次要問預設的裝置就建一個，約一分鐘就會讓別的程式也連不上（原型碰到過）。
- **PulseAudio 的連線會因為 process 被暫停而斷**（睡眠再醒來、`SIGSTOP`）：`cpal` 回報 `StreamInvalidated`，要連 `Host` 一起重建。這是 `pulseaudio` 的 reactor 遇到 `EINTR` 就結束。
- **PulseAudio 上要用 `BufferSize::Fixed`**：`Default` 由 server 決定，PipeWire 是 2 秒（原型量過）。
- **PulseAudio 的延遲是另一條 thread 輪詢來的**，兩次之間用推算的：原型量過，用每次 callback 說的就準。
- **WASAPI 的程式有幾個 `.expect`**（例如 `QueryPerformanceCounter`）：失敗時 panic 在 `cpal` 的 thread 上。這個函式在 Windows XP 之後不會失敗【照記憶】。
- **ALSA 是必要的依賴**：只用 PulseAudio 也要編 `alsa-sys`，所以一定要 `libasound2-dev`。PulseAudio 的後端用 `pulseaudio` 0.3.2（MIT，用 Rust 寫的協定），依賴裡沒有 `libpulse`；它的 README 寫要 `libpulse-dev`，實際不需要（原型編過）。

### 原型量到的

2026-12-22 到 12-23，用兩個不合併的原型（`prototype/`、`pull-prototype/`，做完之後刪掉了，在 `36c800fe` 找得到，連同怎麼跑）。機器：MacBook Air（Apple Silicon，macOS 26.7.3，內建喇叭）；Framework Laptop 13（AMD Ryzen AI 300，Fedora 45，PipeWire 1.6.12，內建喇叭）；桌機 NUC13RNGi9（i9-13900K，Windows 11，2.4 GHz 無線耳機、DELL 螢幕、USB 麥克風 AT2020USB-X）。裝置都是 48 kHz。

**`cpal` 能不能用**

| | macOS | Linux | Windows |
| --- | --- | --- | --- |
| 開輸出會不會改到裝置 | 不會：取樣率、格式、buffer 播之前、播的時候、之後都一樣 | — | — |
| 一次 callback 和說的延遲 | 512 個 frame，12.9 ms | 要自己指定：512 個 frame 是約 33 ms，不指定是 2,000 ms | 480 個 frame，約 32 ms，不用指定 |
| 30 分鐘差多少（每 10 秒一聲，180 聲都錄到） | 0.06 ms | 0.03 ms | 0.01 和 −0.02 ms（兩個裝置） |
| 實際比說的晚多少 | 12.16 ms；補上 `cpal` 沒算的 `stream latency`（11.58 ms）剩 0.6 ms | 2.28 ms | 看裝置，見下面 |
| 換預設的裝置 | 自己接過去，斷 331 到 427 ms，回報 `DeviceChanged` | PipeWire 自己改接，callback 最長的間隔 26 到 79 ms，什麼都不回報 | 自己接過去，斷 25 到 67 ms，回報 `StreamInvalidated`；不重開的話說的延遲越換越多（32、60、90、1,933、1,967 ms），重開就對 |
| 睡眠再醒來 | 1 秒內自己回來，什麼都不回報 | 回報 `StreamInvalidated`，要連 `Host` 一起重建 | 1 秒內自己回來，什麼都不回報 |
| 和別的程式同時出聲 | 沒有另外試 | 兩邊都聽得到 | 沒有另外試 |

- **Linux 和 Windows 的第一個 callback 說的延遲是 0**，開始播之後的第一個時間不能用。
- **延遲要每次 callback 重新拿**：macOS 上換裝置時從 170.7 ms（AirPods）跳到 12.9 ms；Linux 上照整段的直線推算，同樣的 180 聲差到 9.94 ms。
- **callback 裡不能拿鎖**：原型的主 thread 拿著鎖去問 Core Audio 預設的裝置，callback 等那把鎖，Core Audio 等 callback，約 2 秒就整個停住。
- **睡著的時間**在 Windows 上算在 `Instant` 裡，在 macOS 上不算。
- Linux 上只要 ALSA 的開發套件就編得過，執行檔只連結 `libasound`。

**Windows 的喇叭實際晚多少**（2026-12-23，有線耳機貼著麥克風，每秒一聲）：

| | DELL 螢幕的耳機孔（AMD 的驅動） | 電腦的耳機孔（Realtek USB Audio，Realtek 自己的驅動） |
| --- | --- | --- |
| 只看送去裝置的數位訊號（loopback） | 0.60 ms | 16.69 到 16.82 ms（重開四次） |
| 耳機加麥克風 | 34.48 ms，中間九成 34.46 到 34.51（46 聲） | 61.24 ms，中間九成 61.19 到 61.29（61 聲） |
| 對照，故意晚 30 ms | 64.48 ms | 91.17 ms |
| 減掉麥克風的，**耳機孔晚多少** | **約 5 到 12 ms** | **約 32 到 39 ms** |

- 麥克風自己晚約 22 到 30 ms：錄滑鼠按鍵的聲音，和系統收到按下的時間比，25 下在 20.5 到 22.5 ms；再加上滑鼠傳過來的時間，沒有量，當成 1 到 8 ms【推論】。
- **Realtek 的超過 20 ms，不靠麥克風的數字也成立**：兩個耳機孔用同一副耳機、同一支麥克風，差 26.8 ms，而 DELL 的不會比說的早。多出來的裡面約 16 ms 在數位訊號就看得到，約 11 ms 在那之後。沒有換成 Windows 內建的驅動試過。
- **系統沒有說**：兩個裝置的 `GetStreamLatency` 都回 0，播放的位置（`IAudioClock`）也沒有算進去。Chromium（`audio_low_latency_output_win.cc`）和 Firefox（`cubeb_wasapi.cpp`）都是「寫了多少」減「播放的位置」，沒有另外補，所以在這個裝置上也會晚這麼多【推論，沒有量】。
- 內建的和無線的麥克風不能拿來量喇叭：MacBook Air 的比 AT2020 晚 30.1 ms，自己卻報 50 ms；無線耳機的約 97 ms。

**Browser 要了，renderer 來不來得及答**（用 `ipc` 真的通道和兩個 process，不出聲、不解碼；忙的 thread 一半在複製記憶體；每次 20 秒，40 ms 一段是 500 段）。每一格是來不及的段數和最慢的：

| 40 ms 一段 | 閒著 | 忙的 thread 和核心一樣多 | 核心的三倍 |
| --- | --- | --- | --- |
| Linux（24 條邏輯核心），共用現有的通道 | 2.5 ms 以內 | 0，18.0 ms | 5，55.7 ms |
| Linux，第二條通道 | 2.5 ms 以內 | 0，7.4 ms | 0，17.1 ms |
| macOS（10 個核心），只有聲音的通道 | 0，5.3 ms | 8 次都是 0，16.8 到 39.8 ms | 0，6.4 ms |
| macOS，提高成即時的 | 沒有量 | 0，0.11 ms（3 次） | 沒有量 |
| Windows（32 條邏輯核心），只有聲音的通道 | 0，1.1 ms | 0，19.3 ms（2 次） | 5 次裡 4 次來不及，130 到 251 段，最慢 162.4 ms |
| Windows，提高成 `TIME_CRITICAL` | 0，3.2 ms | 0，1.2 ms（2 次） | 0，3.4 ms（5 次） |

- **10 ms 一段**（Web Audio 會用的）：一般的優先權在三個平台上忙的時候都來不及。Linux 的第二條通道，72 條忙的 thread 時 2,000 段裡 47 段；nice −11 最慢 8.5 ms，即時的 0.8 ms，`SyncSocket` 那一種加即時的 0.6 ms。macOS 即時的 0.08 ms，Windows 提高之後最慢 5.5 ms。
- **只提高聲音的 thread、讀通道的不提高，沒有用**：Linux 上共用通道時還是有 770 次來不及。
- **Windows 上晚的是 Browser 要的那條 thread，不是 renderer 答得慢**：callback 前面那條 40 ms 的 ring 也擋不住，所以兩邊都要提高。
- **macOS 剛好佔滿時最慢，更忙反而沒事**（10 ms 一段，4、6、11、12、16、20 條忙的 thread 時都來得及，10 條時來不及的最多）：比核心多時，一直在忙的 thread 會被系統降優先權【推論】。編譯程式預設就是一個核心一條。QoS `user-interactive` 沒有用。
- `rtkit` 對次數有上限，20 秒內要太多次會回 `Access denied`。

### 和 `cubeb`、自己寫的比較

| | `cpal` | `cubeb` 0.39.0 | 自己寫 |
| --- | --- | --- | --- |
| 誰在用 | 沒有找到瀏覽器 | Firefox | Chromium |
| 語言 | Rust | C 的 API；WASAPI 是 C++，macOS 和 PulseAudio 是 Rust | Rust 加系統的 API |
| 建置 | Linux 要 `libasound2-dev` | CMake；Rust 的後端由 build script 另外跑一次 Cargo 編，不在 crates.io 上 | 看怎麼綁 |
| 播到哪裡 | 每次 callback 給時刻 | `position`、`latency` 隨時可以問 | 自己算 |
| 裝置換掉 | macOS 自動改接，回報 `DeviceChanged`（原型試過）；Linux 由 PipeWire 自動改接，什麼都不回報（原型試過）；Windows 自動改接，回報 `StreamInvalidated`，一定要重開（原型試過） | 有 callback 通知 | 自己做 |
| 授權 | Apache-2.0 | ISC | — |
| machopo 要多的 `unsafe` | 無 | 包好的 crate 裡，machopo 無 | 新的 crate，三個後端 |

Chromium 自己寫的量：macOS `audio_auhal.cc` 675 行（加上 `audio_manager_mac.cc` 1,497 行）；Windows `audio_low_latency_output_win.cc` 1,593 行、`core_audio_util_win.cc` 1,591 行；PulseAudio `pulse_output.cc` 376 行、`pulse_util.cc` 775 行。錄音和裝置清單也在裡面，所以是上限。

## Chromium 怎麼做

### 聲音輸出

- 桌面版的 audio service 是自己的 utility process。renderer 的 `AudioOutputDevice` 和它共用一塊記憶體，用 `SyncSocket` 叫醒對方；service 等 renderer 寫好，最多等 buffer 時間的 95%（macOS 50%），來不及算一次 glitch（`services/audio/sync_reader.cc`）。
- service 用掉一段就要下一段，所以一次只提前一段。一般的播放和 Web Audio 走同一條，只差一段多長（`audio_latency.cc`、`audio_device_factory.cc`）：一般的播放是 20 ms，macOS、Linux 進位到 2 的次方（48 kHz 是 1,024 個 frame，21 ms），ChromeOS 是 80 ms；Web Audio 接近硬體的 buffer。
- renderer 裡設定相同的 stream 先混在一起（`AudioRendererMixerManager`）。取樣率在 renderer 或 service 轉（`AudioOutputResampler`）。
- `--disable-audio-output` 時用 `FakeAudioManager`。

### 三家怎麼把聲音交過去

| | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| `<audio>` 在哪裡解碼 | renderer | content process | GPU process：整個播放流程都在那裡，網頁的 process 只送網址、播放、暫停、拖曳（`MediaPlayerPrivateRemote.cpp`） |
| 誰決定什麼時候送 | audio service 來要 | 系統的 callback 來要 | `<audio>` 不用送；Web Audio 由 GPU process 的 callback 來要 |
| PCM 放在哪裡 | 共用記憶體 | 共用記憶體 | Web Audio：共用記憶體裡的 ring（2 秒長） |
| 怎麼通知 | 每條 stream 一對 `SyncSocket`，不經過 IO thread | 每個 content process 一條聲音專用的連線（`CreateAudioIPCConnection`），一問一答（`CallbackReq::Data`） | Web Audio：semaphore，加上共用記憶體裡的計數 |
| `<audio>` 和 Web Audio | 同一套，一段的長度不同 | 同一套（`AudioStream.cpp`、`GraphDriver.cpp` 都用 `cubeb`），要的延遲不同：一般的播放預設 100 ms | 兩套 |
| 來不及時 | 等到期限，放靜音，記一次 glitch | callback 在等回答 | 從最後一個 sample 淡出到靜音，免得有「啪」的一聲 |

**聲音的 thread 的優先權**（2026-12-23 讀的）：

| | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| 網頁那一側 | `AudioOutputDevice` 的 thread 是 `kRealtimeAudio` | 讀聲音的連線的 thread（`audioipc2-client` 的 `promote_thread`） | Web Audio 的 thread 是即時的，一個 process 最多 3 條（`RealtimeAudioThread.cpp`）；`<audio>` 用系統的播放器 |
| 播放那一側 | WASAPI 的 thread 是 `kRealtimeAudio`，再登記成「Pro Audio」 | 讀聲音的連線的 thread，和 `cubeb` 的 WASAPI thread | 沒有查 |
| Windows | `THREAD_PRIORITY_TIME_CRITICAL` | 登記成「Audio」（MMCSS） | 沒有查 |
| macOS | `THREAD_TIME_CONSTRAINT_POLICY` | 同左 | 即時，加上時間的限制 |
| Linux | `SCHED_RR`，不行就 nice -10；網頁那一側請主 process 代為設（`ThreadTypeSwitcher`）。讀到的檔案裡沒有用 `rtkit` | 主 process 請 `rtkit`（`PromoteThreadToRealTime`，會檢查 process 的編號） | 讀到的檔案裡只有 Apple 的平台是即時的 |
| 拿不到時 | 照原本的優先權 | 記一筆，照原本的優先權 | 照原本的優先權 |

`rtkit` 的預設（`rtkit-daemon.c`）：一個使用者最多 15 個 process、25 條 thread，20 秒內最多 25 次；即時的要先設 `RLIMIT_RTTIME`，不超過 200 ms，nice 的不用，最多到 -15。

**最多幾個**：

| | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| 上限 | 一個 frame 1,000 個播放器（`media_factory.cc`，註解說只有聲音的很多個是正常的）；整個瀏覽器 50 條輸出（macOS、Windows、PulseAudio 的 `audio_manager_*.cc`），同一個 frame 裡設定相同的先混成一條 | `audioipc2` 的 server 裡沒有找到 | `RemoteMediaPlayerManagerProxy.cpp` 裡沒有找到；有的情況下一次只准播一個（`ConcurrentPlaybackNotPermitted`，哪些情況沒有查） |
| 超過時 | 播放器：載入失敗；輸出：換成 `NullAudioSink`，時間照走 | 開不了輸出時照系統的時鐘走，之後再試（`AudioSinkWrapper.cpp`） | 暫停其他的 |

**在哪裡混**：

| | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| 誰混 | 同一個 frame 設定相同的在 renderer 先混（`AudioRendererMixerManager`），其他的每條 stream 一條輸出（`audio_output_dispatcher_impl.cc`），系統混。另外有 `OutputDeviceMixer`，什麼時候用沒有查 | 每條 stream 一條 `cubeb` 的輸出，系統混 | Web Audio 每個一條輸出；`<audio>` 的沒有查 |
| 系統的 callback | 等 renderer，有期限 | 等 content 回答 | 不等，從 ring 拿，不夠就淡出 |
| Linux 上顯示的名字 | 都是 `Playback`（`pulse_util.cc`） | `<audio>` 都是 `AudioStream` | 沒有查 |
| Windows | 一般的都用同一個 session，合成一項（`audio_low_latency_output_win.cc`） | 沒有查 | — |

**幾個聲道**：

- Chromium 送檔案的和裝置的裡面多的那個，免得太早混掉，裝置之後變了就回不來（`audio_renderer_impl.cc` 的註解，crbug 379288）；比裝置多時由播放的那一邊混。取樣率則是裝置的。
- Firefox 送檔案的（`VideoUtils.cpp` 的 `DecideAudioPlaybackChannels`），`cubeb` 混成裝置的。另外有無障礙的「單聲道」設定。
- WebKit 的 `<audio>` 用系統的播放器，沒有查。

**沒有裝置和 headless**：

- Chromium 開不起來或超過上限時換成 `NullAudioSink`；`--disable-audio-output` 用假的 stream，`--mute-audio` 送靜音給裝置（`media_switches.cc`）。`headless/` 裡讀到的檔案沒有特別處理聲音，Puppeteer 和 Playwright 在 headless 時自己加 `--mute-audio`。
- Firefox 照系統的時鐘走，之後再試（`AudioSinkWrapper.cpp`）。
- WebKit 沒有查。

machopo 的（README 已決定的事項第 6 條）最像 Firefox：聲音專用的連線、一問一答；PCM 放在回答裡，不另外放共用記憶體。

### 播放時間要多準

- Chromium 選影片的畫面時，容許的誤差是半個畫面的時間，最少 16.7 ms、最多 125 ms；還不知道畫面多長時先用 15 ms，註解寫的根據是 ATSC IS/191（`video_renderer_algorithm.cc`）。24 fps 的半個畫面是 20.8 ms。
- 聲音的時鐘的誤差會加在這上面，所以它自己要在這個量級以內。
- **怎麼量**：原型每秒放一個短的「嗒」，同一台機器用麥克風錄回來，比「回報的出喇叭時間」和「錄到的時間」。量到的是輸出加輸入兩邊的誤差；兩邊少報延遲時會往同一個方向加，所以總和過了，輸出這一邊就過了。總和沒過時才要另外分開量：錄滑鼠按鍵的聲音，和系統收到按下的時間比，就是麥克風那一邊（Windows 這樣量的，「原型量到的」）。沒有麥克風的機器用線把輸出接回輸入。
- **藍牙不算在條件裡**：它的延遲看耳機自己報多少，只記下來。

### 一段 PCM 要多少

48 kHz、雙聲道、f32 是每秒 384,000 byte。40 ms 是 15,360 byte，5.1 的是 46,080，都不到一塊最小的 region（64 KiB），所以直接放在訊息裡。最大的（192 kHz、8 個聲道）是 245,760，很少見，一樣放在訊息裡。

### 抓資料

- `resource_multi_buffer_data_provider.cc`：送 `Range: bytes=N-`（右邊不設限），核對 `Content-Range`，第一個請求也接受 `200`，處理 `416`，失敗時從 250 ms 起重試。
- `multi_buffer_data_source.cc`：照 bitrate 預載，最少 2 MB、最多 50 MB；播放位置後面留的量同樣的範圍；小於 25 MB 的檔案整個留著；`preload="metadata"` 時預載的量除以 64。`cancel_on_defer_` 時停下來就把請求取消。
- `url_index.cc`：下載過的區塊同一個網址的元素共用，區塊 32 KB，網址的對應留 300 秒。machopo 的不共用：第一個請求進 HTTP cache，第二個元素從那裡拿。
- `blocking_url_protocol.cc`：FFmpeg 在自己的 task runner 上讀，資料沒到就等 `read_complete_` 或 `aborted_` 其中一個。

### 請求的第一個要不要帶 `Range`

決定不帶（`README.md` 的「已決定的事項」第 17 條）。

| | 不帶 | 帶 `bytes=0-`（Chromium、Firefox） |
| --- | --- | --- |
| 進 machopo 的 HTTP cache | 會 | 不會，每次重新下載 |
| 知道 server 支不支援 `Range` | 看 `Accept-Ranges`，沒寫時拖曳的那一次才知道 | 第一個回應就知道 |
| 和 Chrome 送的一樣 | 不一樣 | 一樣 |

HTML 的規範兩種都寫了：`byteRange` 可以是「entire resource」。只有 HTTP cache 存得了部分的內容之後，帶 `Range` 才沒有這個代價。

server 沒寫 `Accept-Ranges` 時 `seekable` 也是全部，拖曳那次收到 `200` 就從頭讀到那個位置（已決定的事項第 24 條）。

### 元素

- `timeupdate` 最多 250 ms 一次，`progress` 350 ms 一次。
- `playbackRate` 是 0 或 0.0625 到 16，其他的丟 `NotSupportedError`。
- `HasPendingActivity`：有等著的 `play()`、延遲 load 事件、正在載入、資料夠就會播、正在拖曳、有排著的事件，任何一個成立就不回收。
- `audio:not([controls])` 是 `display: none !important`；`audio` 是 300 × 54。

### 改速度

`audio_renderer_algorithm.cc`：`preservesPitch` 時用 WSOLA（一段 20 ms，在 30 ms 的範圍裡找最像的地方接），否則直接重新取樣；緩衝從 200 ms 起，最多 3 秒。

### autoplay

`autoplay_policy.cc`：

- 文件可以播：這個 frame 有過使用者操作（或導覽前的同網站的頁面有過）；或者 Permissions Policy 的 `autoplay` 允許時，祖先有過。最上層的 frame 另外看 Media Engagement。
- `play()`：文件不可以播時以 `NotAllowedError` 拒絕；有 transient activation 時放行（自己的 frame 有的話文件本來就可以播，所以差別只在 opener 的）。記住「這個元素可以播」的只有手機版的規則。
- `autoplay` 屬性：不可以播時不播，也不報錯。
- 靜音就能自動播放只給 `<video>`；`<audio>` 沒有。

### ORB

`services/network/public/cpp/orb/`：每個 `URLLoaderFactory` 一個 `PerFactoryState`，是一組網址。回應的開頭看出是聲音或影像時把網址加進去；從中間開始的 `206`，網址在裡面才放行。這一組沒有上限；machopo 的放在 Browser，要有。

## 拖曳、下載和 `loop`：量三家

第 3 段的決定（已決定的事項第 20 到 28 條）之前量的。2026-12-23，Linux，HTTP/1.1，本機的 server。一頁 8 個 10 MB 的 MP3，過一陣子再向同一個 server 要一個小檔案，看它拿不拿得到、大檔案的請求什麼時候斷掉。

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

**伺服器等多久就斷**：Apache 2.4.72，預設的 `Timeout`（60 秒），20 MB 的檔案。讀 2 MiB 之後停 5 秒再讀，全部拿得到；停 90 秒，只拿到 5,051,390 個 byte，然後不聲不響地斷了。nginx 的 `send_timeout` 預設也是 60 秒。128 kbps 的檔案，2 MiB 的一半要播 65 秒。

## 事件的順序

2026-12-23，Linux，Chrome for Testing 152.0.7977.82 和 Firefox，headless，2 秒的 WAV。machopo 的拖曳照 Chrome 的，`loop` 的接縫照 Firefox 的（它也是無縫的），`dom` 的測試就是這兩張表。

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

| 做什麼 | Chrome（播完跳回去） | Firefox（無縫） |
| --- | --- | --- |
| 播到結尾 | `seeking`、`waiting`、`timeupdate`、`seeked`、`canplay`、`playing`、`canplaythrough`；`readyState` 降到 1 再回來 | `seeking`、`timeupdate`、`seeked`；`readyState` 一直是 4 |
| 播放中跳到最後 | 跳的那一串，接著上面那一串 | 跳的那一串，接著上面的三個 |
| 播到 1.8 秒才設 `loop` | 會循環 | 一樣 |
| 播到 1.9 秒拿掉 `loop` | 到 2 秒時 `timeupdate`、`pause`、`ended` | 一樣 |
| 暫停時跳到最後 | 停在那裡，`ended` 是 false；`play()` 從 0 開始 | 一樣 |
| 播完之後才設 `loop` | `ended` 變成 false，還是暫停；`play()` 從 0 開始 | `ended` 還是 true |

兩家在接縫之後 `played` 都是播過的每一段，到結尾和從 0 開始各一段。

## 拆 MP4 和 WebM

第 5 段的決定（已決定的事項第 32 條）之前量的，2026-12-24，Linux。用 `ffmpeg` 9.0.3 做了 11 個 90 秒的檔案（MP4 目錄在前、在後、分段、分段加 `sidx`，ADTS，Opus 在 Ogg、WebM、MP4，Vorbis 在 WebM，兩個帶影片的 WebM 和 44.1 kHz 的 MP4）和三個一小時的，逐包和 `ffprobe` 比；壞檔案是把 8 秒的檔案的前 6,000 個位元組改掉、插入、刪掉幾個，每種 45 秒。

| | 正常的檔案 | 跳 | 壞檔案 |
| --- | --- | --- | --- |
| Symphonia `a0fded45`，MP4 | 每一包的大小都對；時間差一個固定的值，因為不看 edit list（AAC 1,024 個 frame，Opus 312 個） | 有目錄的準，只讀那一段；分段的從現在的地方一路讀過去 | 360 萬個（目錄在前）沒有問題；36 萬個分段的有 43 個 panic，一個 128 KB 的檔案打開後要 1.8 秒才結束 |
| Symphonia，WebM | 大小都對，時間差 1 ms 以內；開頭丟多少已經從時間裡扣掉，結尾的（`DiscardPadding`）沒有交出來 | 跳到 10 秒落在 14.975 秒：把 cue 的時間當成奈秒（上游的 #568、#662、#690，還沒合併） | 142 萬個沒有問題 |
| Symphonia，Ogg 的 Opus | 大小和時間都對，開頭 312、結尾 648 個 frame 都有 | 準 | 之前試過（3c） |
| Symphonia，ADTS | 大小和時間都對 | 從現在的地方一路讀過去；打開時讀 259 KB 來估長度 | 沒有試 |
| `re_mp4` 0.6.0 | 沒有量 | 沒有量 | 一次要 3.7 GB 以上，配置不到就中止 |
| `mp4parse` 0.17.0 | 沒有量；不認得 `moof` | 沒有這個功能 | 386 萬個沒有 panic；有一個要約 480 GB，要不到時回錯誤 |
| `matroska-demuxer` 0.8.3 | 大小都對；結尾要丟多少沒有交出來 | 準，差 1 ms | 280 萬個沒有問題；打開一小時的檔案要在裡面跳 16,127 次，走到最後 |

拆 90 秒的檔案都在 5 ms 左右，不是選擇的理由。

三家（讀原始碼，2026-12-24 的主線）：

| | 一般播放 | MSE |
| --- | --- | --- |
| Chromium | FFmpeg 的 `libavformat`（`ffmpeg_demuxer.cc`）；另有一個用 Symphonia、只拆聲音的，還在實驗（`symphonia_demuxer.h`） | 自己寫的（`mp4_stream_parser.cc`、`webm_stream_parser.cc`） |
| Firefox | MP4 的 `moov` 是自己的 `mp4parse`，`moof` 是自己的 C++（`MoofParser.cpp`）；WebM 是 `nestegg` | 和一般播放同一份（`TrackBuffersManager.cpp` 裡用 `MP4Demuxer`、`WebMDemuxer`） |
| WebKit | Apple 平台的 MP4 交給 AVFoundation，WebM 是 `libwebm`；Linux 是 GStreamer | WebM 和一般播放同一份（`SourceBufferParserWebM`） |

開頭和結尾：Chromium 照 FFmpeg 給的丟（MP4 的 edit list、Ogg 和 WebM 的 Opus；edit 有好幾段時照順序播，量過 Chrome 152）；Firefox 照 edit list 的 `media_time` 平移時間，負的丟掉，結尾照長度丟；WebKit 的 WebM 用 `CodecDelay`。

## 請求和邊界

`no-cors` 的請求裡的 `Range`：

- Fetch 的規範把 `Range` 放在「privileged no-CORS request-header」：網頁的 `fetch(url, { mode: "no-cors", headers: { Range } })` 會在 renderer 被拿掉，瀏覽器自己的（媒體、下載）留著。`cors` 和 `same-origin` 的請求可以自己帶。
- Browser 不檢查 destination（`README.md` 的「已決定的事項」第 15 條）：那是 renderer 自己說的。守住的是 ORB。
- Service Worker 把媒體的請求原樣再 `fetch()` 一次時，destination 是空的、`Range` 還在。machopo 現在沒有 Service Worker。

接下去的請求和第一個不同 origin 時當成錯誤：不然一個網站可以讓前半段是自己的、後半段轉到別的網站，從長度或能不能解出來推出那邊的內容。

被攻破的 renderer 能做的：

| 它做什麼 | Browser 怎麼辦 |
| --- | --- |
| 開很多條 stream | 開著的最多 128 條，再開是壞訊息；同時在播的有名額，超過的靜音 |
| 沒有要就送 PCM，或長度、順序不對 | 壞訊息：Browser 要了才給，每條最多兩段沒答 |
| 寫 NaN、無限大、很大的值 | 當 0；混音之後夾在 -1 到 1 |
| 用別的 renderer 的 stream 編號 | 編號照 renderer 分開，沒有開著的是壞訊息 |
| 沒有使用者操作就出聲 | 攔不住：autoplay 是 renderer 判斷的，Chromium 也是 |

## WPT

`html/semantics/embedded-content/media-elements` 裡不是 manual、不在 `resources/` 的 HTML，2026-12-22 用 grep 粗分（看檔案裡有沒有出現 audio 或 video 的寫法，沒有跑過）：

| 用到 | 檔案數 |
| --- | --- |
| 只有 audio | 12 |
| audio 和 video | 45 |
| 只有 video | 172 |
| 都沒有 | 99 |

- 45 個的 video 那一半這份做完時還是失敗，大部分會逾時：audio 的那一半過了之後一直等 video 的事件。
- `track/` 有 153 個檔案，不在範圍內。
- 第 2 段列進 `tests/wpt/include.txt` 的是這個目錄裡 audio 的部分至少過一項的 51 個。第 3 段加上 `loop` 的 `audio_loop_base.html` 和 `audio_loop_seek_to_eos.html`。第 4 段加上 `controlsList.tentative.html` 和 `preserves-pitch.html`，還有 `html/rendering/` 裡控制列的 4 個。沒有列的，和各要等什麼：`playbackRate.html`（全部是 `<video>`）；`user-interface/muted-playbackrate.tentative.html`（要最快和最慢時靜音，已決定的事項第 31 條照 Chrome，都有聲音）；`MediaSource`、`srcObject`（不在範圍內）；`moveBefore()`（machopo 沒有）；`the-audio-element/audio-loading-*.html` 的 `loading=lazy`（沒有做）。
- 測試用的聲音檔大多是 `/media/` 的 MP3 和 Ogg 各一份，先問 `canPlayType('audio/ogg')`，不支援就用 MP3。`mimesniff/media/media-sniff.window.js` 有 FLAC、Ogg、MP4、WebM、MP3、WAV，第 5 段做完之後全部會過。其他用 MP4 或 WebM 的都要 `<video>`。

## 參考資料

- HTML 的「Media elements」：<https://html.spec.whatwg.org/multipage/media.html>
- Chromium（main，2026-12-22）：
  - 輸出：`media/audio/apple/audio_auhal.cc`、`media/audio/mac/audio_manager_mac.cc`、`media/audio/win/audio_low_latency_output_win.cc`、`media/audio/pulse/pulse_output.cc`、`services/audio/sync_reader.cc`、`third_party/blink/renderer/modules/media/audio/audio_renderer_mixer_manager.h`
  - 播放：`third_party/blink/renderer/core/html/media/` 的 `html_media_element.cc`、`autoplay_policy.cc`，`third_party/blink/renderer/platform/media/` 的 `multi_buffer_data_source.cc`、`resource_multi_buffer_data_provider.cc`、`url_index.cc`，`media/filters/` 的 `blocking_url_protocol.cc`、`ffmpeg_demuxer.cc`、`audio_renderer_algorithm.cc`、`video_renderer_algorithm.cc`
  - ORB：`services/network/public/cpp/orb/` 的 `orb_api.h`、`orb_impl.cc`
- `cpal` v0.18.2：<https://github.com/RustAudio/cpal>（`src/host/` 的 `coreaudio/macos/device.rs`、`wasapi/`、`pulseaudio/`）
- `cubeb`：<https://github.com/mozilla/cubeb>、<https://github.com/mozilla/cubeb-rs>
- Symphonia v0.6.1：<https://github.com/pdeljanov/Symphonia>（`symphonia-core/src/io/mod.rs`、README 的格式表）
- [RFC 0258 的細節](../0258-media-roadmap/details.md)：格式、解碼器、位置的比較

# RFC 0266 的細節

這份是 `README.md` 的補充，放支撐它的細節；做完之後量的和試的在 `progress.md`。

查的是 2026-12-25 的原始碼：Chromium `73ff6cb7`、Firefox `5ddebe99`、WebKit `68717c46`；規範是 W3C 的 Editor's Draft（2026-11-09）。標【推論】的沒有讀到直接的證據。

## 播放器用到的 API

讀原始碼，看有沒有用到（● 用到，○ 有就用、沒有也行，空白是沒有）。YouTube 是搜尋它公開的 `base.js`（player `e03ac44d`），壓縮過的，只看得出名字有沒有出現。

| API | hls.js 1.7.5 | dash.js 5.3.0 | Shaka 5.4.0 | video.js 的 http-streaming 3.17.6 | YouTube |
| --- | --- | --- | --- | --- | --- |
| `isTypeSupported()`、`addSourceBuffer()`、`appendBuffer()`、`remove()`、`abort()`、`buffered`、`updating`、`updateend` | ● | ● | ● | ● | ● |
| `duration`、`readyState`、`endOfStream()` | ● | ● | ● | ● | ● |
| `removeSourceBuffer()` | ● | ● | ● | ● | ● |
| `timestampOffset` | ● | ● | ● | ● | ● |
| `appendWindowStart`、`appendWindowEnd` | | ● | ● | | ● |
| `mode`（`sequence`） | | | ● | | |
| `changeType()` | ○ | ○ | ○ | ○ | ○ |
| `setLiveSeekableRange()` | ○ | ○ | ○ | | |
| `QuotaExceededError` 之後重試 | ● | ● | ● | ● | 看不出來 |
| `ManagedMediaSource` | ○ | ○ | ○ | ○ | ○ |
| worker 裡的 `MediaSource` | | | | | ○ |
| `navigator.mediaCapabilities` | ○ | ○ | 自己補 | | ○ |
| `getVideoPlaybackQuality()`（已經有） | ● | ● | ● | ● | ● |
| `textTracks`、`addTextTrack()` | ○ | 有字幕時 | ○ | video.js 自己補 | |

- hls.js 把 TS 轉成 MP4 再餵；轉換在它自己的 worker 裡，不用 `MediaSource` 在 worker 裡。`isTypeSupported("audio/mpeg")` 是 `false` 時，MP3 包成 MP4。
- hls.js 沒有 `MediaSource` 才用 `ManagedMediaSource`（預設的設定），兩個都沒有就當成不支援。
- dash.js 每次更新時間都會走過 `textTracks`，沒有時的錯誤它自己接住了，不影響播放。
- 播放器都自己處理缺口：hls.js 卡住時往前推 0.1 秒，dash.js 跳過 1.5 秒以內的。瀏覽器照規範停下來等就好。

## 三家怎麼做

| | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| 哪裡有 `MediaSource` | 頁面、dedicated worker | 頁面 | 頁面、dedicated worker |
| `ManagedMediaSource` | 沒有 | 沒有 | 有 |
| 收的容器 | WebM、MP4、`audio/mpeg`、`audio/aac`；`video/mp2t` 看怎麼編的 | WebM、MP4；`audio/mpeg`、`audio/aac` 只有 nightly | WebM、MP4 等，看平台 |
| 拆在哪裡 | main thread（在 worker 裡就是 worker 的），一個 task 最多 128 KiB | demuxer 的 `TaskQueue`，不在 main thread | 平台決定；macOS、iOS 在自己的 `WorkQueue`（`SourceBufferPrivateAVFObjC` 的 `m_appendQueue`），不在 main thread |
| 怎麼拆 | 自己的 `StreamParser`，推的 | `ContainerParser` 找段落的邊界，再用一般的 demuxer 讀那一段 | 平台的 parser，推的 |
| 放在哪裡 | `SourceBufferStream`：一段一段的 `SourceBufferRange`，每段照 GOP 索引 | `TrackBuffersManager`：一段一個陣列 | `TrackBuffer` 的 `SampleMap` |
| 額度 | 每條軌：影像 150 MiB、聲音 12 MiB；低階的機器 30、2 | 每個 `SourceBuffer`：有影像的 150 MiB、只有聲音的 20 MiB | 每個 `SourceBuffer` 約 304 MB（設定的說明寫的；平台可以自己訂），只有聲音的是它的一成 |
| 滿了丟哪些 | 剛餵的和現在之間的、播過的（照 GOP），再從最後面往回 | 播過的，再丟後面的；算是在別的 thread 做，這一次可能先失敗 | 播過的，再丟後面的，一次一段時間 |
| 聲音中途換設定 | 用 `AudioBufferConverter` 轉成喇叭的取樣率、影片和喇叭之中較多的聲道；ChromeOS、Android、Fuchsia 用第一段的取樣率（至少 44.1 kHz） | `AudioConverter` 轉成第一段的聲道和取樣率（低於 44.1 kHz 時用裝置偏好的） | 交給系統的元件【推論】 |
| `SourceBuffer.audioTracks` 等 | 在開關後面 | 沒有 | 有 |
| `changeType()` | 有 | 有 | 有，GStreamer 的預設關掉 |

讀的檔案：Chromium 的 `media/filters/{chunk_demuxer,source_buffer_state,source_buffer_stream,source_buffer_range,frame_processor,stream_parser_factory}.cc`、`media/base/{stream_parser,demuxer_memory_limit}.h`、`media/formats/`、`modules/mediasource/`；Firefox 的 `dom/media/mediasource/`、`dom/webidl/`；WebKit 的 `Modules/mediasource/`、`platform/graphics/{SourceBufferPrivate,TrackBuffer}.cpp`、`page/Settings.yaml`。

Chromium 的大小（`.cc` 的行數）：`chunk_demuxer` 1,689、`source_buffer_state` 951、`source_buffer_stream` 2,072、`source_buffer_range` 995、`frame_processor` 1,216、`mp4_stream_parser` 1,371、WebM 的兩個 1,140，合計約 9,400；Blink 的 `media_source` 和 `source_buffer` 約 3,900，為了 worker 另外的 `cross_thread_media_source_attachment` 1,068。

## 做之前的程式哪些能用

| 要的 | 那時候有的 |
| --- | --- |
| MP4 的設定 | `mp4_track.rs` 的 `Movie`、`Track`，只吃位元組：直接用 |
| 一段的索引 | `mp4_samples.rs` 的 `Fragment::read`，只吃位元組：直接用 |
| WebM 的設定、block | `ebml.rs`、`webm_track.rs` 直接用；`webm_demuxer.rs` 的 `Blocks` 是自己去讀的，block 的那幾個函式要拆出來 |
| 走過整個檔案 | `Mp4File`、`Walk`、`Blocks`：自己去讀，換成推的那一份 |
| `isTypeSupported()` | `mime.rs`，拿掉 `audio/mpeg` 這些不收的容器 |
| 播放、對時、解碼 | `Player`。它用 `DataSource` 的地方：`interrupt`、`abort`（MSE 也要）；`byte_len`、`kept_from`、`available`、`set_byte_rate`（只對檔案有意義） |
| 影像換設定 | RFC 0264：另外建一個解碼器 |

## 拆一段要多久

2026-12-25 量的，Ryzen AI 9 HX 370，release。檔案整個在記憶體裡，用現有的 `Demuxer` 拆，每一張複製成自己的一塊、照時間放進 `BTreeMap`；跑 15 次取中間的。「複製」是 `appendBuffer()` 回來之前一定要做的那一次（之後 script 可能會改那塊資料），寫進沒有用過的記憶體。慢的那一列綁在這台最慢的核心上。

| 影片 | 大小 | 複製 | 拆 |
| --- | --- | --- | --- |
| 1080p60 H.264，20 秒，分段的 MP4 | 12.6 MB | 約 3 ms | 4.4 ms |
| 4K60 H.264，16 秒，分段的 MP4 | 22.7 MB | 5.5 ms | 3.5 ms |
| 同上，最慢的核心 | 22.7 MB | 6.9 ms | 9.3 ms |
| 1080p60 VP9，20 秒，WebM | 16.0 MB | 約 4 ms | 2.3 ms |

- 花多久看有幾張，不看多大：一張 1 到 2 µs，慢的核心 5 µs，其中包含把那一張複製成自己的一塊。
- 播放器一次餵 2 到 10 秒：4K60 餵 5 秒，拆約 1 ms，慢的核心約 3 ms。

## 聲音轉兩次

2026-12-25 用 `media_base` 的 `SincKernel` 量的（純音量，兩秒，取中間一半）。「轉兩次」是 48 → 44.1 → 48 kHz：第一段是 44.1 kHz、後來換成 48 kHz、喇叭是 48 kHz 時會遇到。

| 音高 | 轉一次（44.1 → 48）的音量 | 轉兩次的音量 | 轉兩次多出來的雜訊，和聲音比 |
| --- | --- | --- | --- |
| 100 Hz 到 18 kHz | 0.00 dB | 0.00 dB | −133 到 −104 dB |
| 19 kHz | −0.17 dB | −0.32 dB | −102 dB |
| 20 kHz | −2.5 dB | −5.0 dB | −100 dB |
| 21 kHz | −11.7 dB | −23.7 dB | −86 dB |

轉一次一秒的聲音約 1.1 ms（Ryzen AI 9 HX 370，release）。

## WPT

`media-source/` 有 74 個測試檔案，另外 `dedicated-worker/` 6 個。共用的 `mediasource-util.js` 先試 MP4（H.264 加 AAC），再試 WebM（VP8 加 Vorbis），所以沒有 VP8 也跑得了。過不了的：`mediasource-config-change-webm-*` 有影像的 6 個只有 VP8 的版本，`mediasource-iamf-playback.html` 是 IAMF，`mediasource-avtracks.html` 要 `audioTracks`；MP4 的 config-change 有一樣的 7 個，照樣守得住換設定。做完時收了哪些、沒收的為什麼，在 `progress.md` 的「WPT」。

## 沒選的做法

- **讀一個會變長的假檔案**：`appendBuffer()` 把資料接在一個 `DataSource` 後面，用現有的 `Demuxer` 讀。省掉推的那一層。但是現有的 demuxer 讀不到就停著等，占一條 thread；`updateend` 要等「這次給的都拆完了」；`abort()` 丟掉拆到一半的；中間可以再來一份設定；時間要能往回。Firefox 就是這樣長出 `ContainerParser`、`SourceBufferResource`、`ResourceQueue` 和一套訊息。
- **FFmpeg 的 `libavformat`**：RFC 0258 的「拆容器」不用它的理由都還在；三家的 MSE 也都不用它。
- **連 worker 一起做**：Chromium 為它另外寫了一套跨 thread 的鎖和快取（上面的 1,068 行），`dom` 的物件在 worker 的 thread、元素在 main thread。現有的播放器只有 YouTube 會用，也有不用它的路。之後要加時，`media` 的那一半已經能從任何 thread 餵。

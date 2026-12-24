# RFC 0264 的細節：`<video>`

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

**這些事實怎麼來的**（2026-12-24）：

- machopo 的現況是讀程式和 grep 出來的（`e16d1463`）。
- 三家瀏覽器是當天從原始碼讀的：Chromium 的 `main`（`ca2a7079`，後來補讀的檔案是 `c6618abc`）、Firefox 的 `ea99c8e5`、WebKit 的 `5462582d1e`。沒有開起來實測。標【推論】的是從讀到的東西推出來的。
- 還沒有寫任何程式，也沒有播過影片。解碼和複製的速度是之前的 RFC 量的，各自寫著出處。
- 還沒讀的：Chrome 的 `<video>` 控制列（第 3 段開始時讀）；macOS 上的 WebKit 把播放交給系統（AVFoundation），原始碼看不到。

## machopo 的現況

已經有、用得上的：

| 什麼 | 在哪裡 | 怎麼用 |
| --- | --- | --- |
| 元素的狀態、事件、`play()`、拖曳、`loop`、速度 | `dom` 的 `media.rs`、`dom_api` 的 `media_element.rs` | `is_media` 現在只認得 `<audio>`，加上 `<video>` 就共用 |
| 抓資料：`Range`、快取、放掉連線再接回來 | `media` 的 `Download`、`renderer` 的 `render_thread/media_player.rs` | 只跟著一個讀的位置；領先 2 MiB 就停；25 MiB 以上的只留附近 4 MiB |
| 拆 MP4 和 WebM | `media` 的 `mp4_*.rs`、`webm_*.rs` | 只拿聲音那一條軌；`stss`、`ctts`、影像的設定都沒有讀 |
| 聲音的時鐘 | `media` 的 `audio_clock.rs` | `frame_at(位置)` 加 `time_of(frame)` 就是一張畫面該出現的時刻 |
| 沒有人聽得到時時間照走 | `media` 的 `player.rs`（`be_silent`、`keep_time`） | 沒有聲音的檔案 |
| 一個元素一條 `Media` thread，最多 128 條 | `media` 的 `media_threads.rs` | 影像的 thread 照同一種做法 |
| H.264、VP9 的解碼器 | `media_ffmpeg` 的 `video.rs` | `send`、`receive`、`finish`、`flush`；大小的上限和 thread 的數量由用的人給 |
| 把畫面交給 Viz | `compositor` 的 `SharedImages::create_video`、`open_video`、`VideoStream::set_frames` | `create_video` 沒有空的共用記憶體時會等，不能在還有別的事的 thread 上叫 |
| 頁面上的位置 | `compositor` 的 `Layer::Video`（`picture_rect`、裁切、圓角、`opacity`） | 和別的 process 的 `<iframe>` 的 `Layer::Surface` 走同一條路 |
| 看不看得到、顯示了哪一張、GPU 沒了 | `VideoEvent` | 停止解碼、算掉了幾張、重新交 |

缺的、要改的：

- `player.rs` 的狀態整個建立在一條聲音上：取樣率、播到第幾個 frame、播完沒有，都從聲音算。要改成時間自己一份，聲音和影像各是一條可以沒有的軌。
- `Demuxer` 只說得出一條聲音軌，封包的時間是聲音的 frame。
- `RequestDestination` 沒有 `video`；`mime.rs` 對 `video/*` 一律回答不行。
- `layout` 的 `is_replaced` 沒有 `<video>`；`style_resolver` 的 `hints.rs` 沒有它的 `width`、`height`；UA 的 stylesheet 只有 `overflow: clip`，沒有 `object-fit: contain`。
- `VideoLayer` 沒有旋轉。
- `may_autoplay`、`may_play` 沒有靜音的影片的規則。
- `CanvasImageSource`、`ImageBitmapSource` 沒有 `HTMLVideoElement`。

## 三家怎麼做

### 讀和拆

| | 誰讀 | 先準備多少 |
| --- | --- | --- |
| Chromium | 一個 `FFmpegDemuxer`，在一條可以停下來等的 thread 上照檔案的順序讀，封包放進每條軌自己的佇列 | 每條軌 2 秒的封包；合計最多聲音 12 MiB 加影像 150 MiB。檔案先下載 10 秒，2 到 50 MiB，再加已經下載的一成 |
| Firefox | 每條軌一個讀的人，底下共用一份照區塊存的快取（桌面版 500 MiB）；WebM 開兩個 `nestegg`，一個讀影像、一個讀聲音 | 下載領先 60 秒就停，剩 30 秒再接 |
| WebKit | macOS 交給系統；GStreamer 由它自己的 element 讀 | 沒有讀 |

- 「照檔案的順序」是 FFmpeg 的 `mov_find_next_sample`：每次從各條軌的下一個 sample 挑一個，時間差在 1 秒以內挑檔案裡比較前面的，超過就挑時間比較早的。
- Chromium 只要有一條軌還不到 2 秒就繼續讀，另一條可能因此留得更多（兩條軌放得很開時），所以才要有位元組的上限。

### 解碼

| | 在哪裡解 | 開幾條 thread | 解好的排幾張 |
| --- | --- | --- | --- |
| Chromium | H.264 用 FFmpeg，在 media thread 上叫它，真的解的是它自己開的 thread；VP9 用 libvpx，畫面大的移到 thread pool（`OffloadingVideoDecoder`） | H.264 照像素：1080p 3 條、1440p 5 條、4K 12 條，至少 2、不超過 CPU 的數量 | 從 4 張開始，每次斷掉加 1，最多 8；不管怎樣不超過 24 |
| Firefox | 每個解碼器一條 task queue，在 thread pool 上 | FFmpeg 照寬度：2048 以上 8 條、1024 以上 4 條、320 以上 2 條，不超過 CPU 減 1 | 軟體 10 張、硬體 3 張，全部先交給合成的一方 |

- Chromium 的 `VideoDecoder` 是非同步的：`Initialize` 帶著輸出的 callback，`Decode(buffer, callback)`、`Reset(callback)`，`GetMaxDecodeRequests()` 說同時可以有幾包在路上（預設 1），最後送一個「沒有了」的 buffer 把剩下的逼出來。
- 兩家的 FFmpeg 都換掉 `get_buffer2`：Chromium 解進自己 process 裡的池子，之後再複製；Firefox 直接解進共用記憶體。

### 對時，和來不及的時候

| | 時鐘 | 來不及時 |
| --- | --- | --- |
| Chromium | 聲音的輸出；沒有聲音時是系統的（`WallClockTimeSource`） | 挑畫面的 `VideoRendererAlgorithm` 跳過過期的。整個佇列空了、聲音還夠時，先等 1,000 ms；還是沒有就兩個一起停，回到緩衝 |
| Firefox | 聲音的輸出；沒有聲音時是系統的【照記憶】 | `VideoSink` 丟掉結束時間已經過了的，至少留一張。下一個 key frame 的時間已經過了，或影像連續晚了 2.5 秒時，丟掉解好的、跳到那個 key frame；聲音不停 |

- Chromium 挑畫面時容許的誤差：一開始 15 ms（註解寫的依據是 ATSC IS/191），之後是半張畫面的時間，最少 1/60 秒、最多 1/8 秒。

### 沒有人看的時候

| | 什麼時候 | 做什麼 | 例外 |
| --- | --- | --- | --- |
| Chromium | 分頁在背景 | 沒有聲音（或一直是靜音）的：整個暫停，發 `pause`，還沒兌現的 `play()` 失敗。有聲音的：10 秒之後關掉影像那條軌，而且只有整部或 key frame 的平均間隔短於 5.5 秒的才關；回來要 seek，註解寫可能要半秒 | 子母畫面、正在被 capture、串流 |
| Chromium | 只是捲出畫面 | 照樣解；每 250 ms 往前走一次。靠 `autoplay` 播的靜音影片會暫停，捲回來再接 | 正在被 capture |
| Firefox | 元素看不到（捲出去、分頁在背景）超過 10 秒 | 不解影像，聲音照播；回來時影像自己 seek 一次 | 不能 seek 的、畫進過 canvas 的、不在文件裡的、前景時有等著的 `requestVideoFrameCallback()` 的 |
| WebKit | GStreamer 的 port：靜音而且不在 viewport 裡 | 整個 pipeline 暫停，回來再接 | — |

`README.md` 的看法（封包從最後一個 key frame 起留著）三家都沒有這樣做。代價是記憶體：key frame 隔 10 秒、8 Mbps 的影片最多留 10 MB；好處是不用等 10 秒才停、回來也不用重新讀檔案。回來要從 key frame 解到現在，1080p、10 秒、30 fps 是 300 張，照下面的速度單執行緒約 1 秒，開 3 條更短【推論】，做的時候要量。

### 自動播放

| | 靜音就可以播的 | 看不看得到 | 之後取消靜音 |
| --- | --- | --- | --- |
| Chromium | 只有 `<video>`（`muted`，或音量是 0） | 靠 `autoplay` 屬性的用 `IntersectionObserver` 看，看得到才播、捲出去就暫停；script 叫 `play()` 的不看 | 使用者沒碰過網頁的話失敗，影片暫停 |
| Firefox | `<audio>`、`<video>` 都可以，沒有聲音的檔案也算 | 分頁第一次到前景之前不播 | 沒有讀完 |
| WebKit（Safari 在 macOS 上的預設只擋有聲音的【照記憶】） | 靜音的 `<audio>`、`<video>`，沒有聲音的 `<video>` | 有「看不到時不准自動播放」的設定，預設值沒有查 | 沒有讀完 |

### 色彩、旋轉、大小

- **沒寫明的色彩**：Chromium 在拆檔案時猜，高度不到 720 是 BT.601，其他的 BT.709，VP9 和 AV1 不猜；Firefox 在解碼器猜，同樣以 720 為界，不分格式。4:2:0 的 H.264 卻寫著 GBR 的矩陣時，Chromium 當成 BT.709（有這種檔案）。
- **旋轉**：Chromium 從 MP4 的矩陣算出 0、90、180、270 度和有沒有左右翻轉；Firefox 只有四種角度。都是畫的時候轉。
- **像素的形狀**：Chromium 先看容器寫的，再看編碼裡寫的。
- **元素的大小**：正在顯示 `poster` 時是 `poster` 的自然大小，否則是影片的；都沒有時沒有自然大小，用 300 × 150（Chromium 的 `LayoutVideo::GetNaturalDimensions`，和 HTML 寫的一樣）。

### 搬到別的文件

Chromium 重新載入（`HTMLMediaElement::DidMoveToNewDocument`，註解說是暫時的做法），Firefox 和 WebKit 接著播【推論：它們那一段沒有重新載入的程式】。machopo 的 `<audio>` 已經照 Chromium（`media_adopted`）。

## 聲音晚多少看得出來

| 出處 | 聲音早 | 聲音晚 |
| --- | --- | --- |
| ATSC IS/191（美國的數位電視，節目送到接收端時） | 15 ms 以內 | 45 ms 以內 |
| ITU-R BT.1359-1，一般人開始注意到 | 45 ms | 125 ms |
| ITU-R BT.1359-1，一般人不能接受 | 90 ms | 185 ms |

- ATSC 的數字是從 TV Technology 的文章和 Wikipedia 讀到的，沒有讀原文。
- 大家對聲音晚比較寬容：遠的東西本來就是先看到、後聽到。喇叭漏算的都是讓聲音變晚。
- 我們自己量到的（`../0260-audio-element/details.md` 的「原型量到的」）最多 39 ms。藍牙的耳機自己會說延遲，machopo 照它說的算；它和 HDMI 還漏了多少沒有量過。
- Chromium 在 macOS 上加了裝置和 stream 的延遲（`core_audio_util_mac.cc` 的 `GetHardwareLatency`），Firefox 也是（`cubeb-coreaudio-rs` 的 `get_fixed_latency`）；在 Windows 上兩家都沒有補。WebKit 交給系統的播放器，沒有讀。

## 沒選的做法

`README.md` 的「理由和其他做法」的完整版。都是 2026-12-24 的看法，在各段開始時確認。

### 兩條軌各讀各的

| | 一個讀的人（Chromium） | 每條軌一個（Firefox） |
| --- | --- | --- |
| 抓資料 | `Download` 照現在的樣子 | 要改成同時服務好幾個位置：哪一段先下載、留哪幾段、什麼時候放掉連線都要重想 |
| 放得很開的檔案 | 兩條軌差超過 1 秒時來回跳；留著的 4 MiB 不夠時會重發請求 | 一樣要兩個位置的資料，但是各自往前走，不來回 |
| MSE（S） | 不影響：資料是推進來的，兩條軌本來就分開 | 一樣 |

放得很開的檔案少見（邊拍邊寫、或故意不交錯的），一般的工具大約每 0.5 到 1 秒交錯一次【照記憶】。

### 影像在 `Media` thread 上解

少一條 thread，兩條軌不用跨 thread 交東西。但是那條 thread 有兩個會停下來的地方：讀檔案等網路，`create_video` 等共用記憶體。停在前者時，已經下載的影像也不解；停在後者時，聲音也不解。分成兩條之後各停各的。

### 直接解進共用記憶體

| | 複製一次 | 直接解進去（Firefox） |
| --- | --- | --- |
| 每張多花 | 1080p 約 0.1 ms，4K 約 0.6 ms（`../0261-video-frames/details.md` 的「複製要多久」）；解一張 1080p 約 3 ms（`../0258-media-roadmap/details.md` 的「解碼的速度」，高階桌機、單執行緒） | 0 |
| 共用記憶體 | 3 塊 16 MiB，一個 renderer 的影片輪流用 | 解碼器當參考的（H.264 最多 16 張）加排隊的，全部都要在共用記憶體裡，每部影片各一份 |
| 給出去之後 | 隨便解碼器怎麼改 | 還在當參考的那一塊，GPU process 讀完之前不能重用；H.264 有一種串流會再寫已經交出來的畫面（RFC 0259 第 14 條） |
| `unsafe` | 不加 | `media_ffmpeg` 要實作 `get_buffer2`：對齊、行距、生命週期都是新的論證 |

硬體解碼的畫面本來就在 GPU 上，不走這條路，所以省下來的只有軟體解碼。

### 畫面晚了就兩個一起停

Chromium 的做法適合「偶爾慢一下」：停一下把佇列補滿再走。機器本來就解不過來的時候，補滿之後很快又空，變成停停走走，聲音也跟著斷。跳到下一個 key frame 則是畫面跳一下、聲音照樣。代價是 key frame 隔很遠的檔案（10 秒），畫面會停很久才跳；這時少解幾張（FFmpeg 可以跳過沒有人參考的畫面）能多撐一些，第 2 段量了再看。

### 補喇叭的延遲

| | 不補（選了這個） | macOS 上 fork `cpal`，加上 `kAudioStreamPropertyLatency` | 在 `audio` 裡自己問系統 |
| --- | --- | --- | --- |
| macOS 內建喇叭還差 | 約 12 ms | 約 0.6 ms | 一樣 |
| Windows 的 Realtek 耳機孔 | 32 到 39 ms | 一樣，系統沒有說 | 一樣 |
| 要維護的 | 沒有 | 多一個 fork | `audio` 多一塊 `unsafe` 和它的安全論證 |

`cpal` 0.18.2 是 2026-12-24 時最新的，它的 `master` 也還沒有加。

## WPT

`../third_party/wpt`，`0f195499f`。用 grep 找提到 `<video>`、`createElement("video")` 或 `HTMLVideoElement` 的檔案：

| 目錄 | 檔案 | 說明 |
| --- | ---: | --- |
| `html/semantics/embedded-content/media-elements` | 229 | 其中 `track/` 86 個，要字幕，不在範圍內 |
| `html/semantics/embedded-content/the-video-element` | 36 | 一半是 `video-loading-*`（`loading=lazy`），不在範圍內 |
| `css/css-images` | 56 | 幾乎都是 `object-fit`、`object-position` 配 `poster`，第 3 段 |
| `css` 的其他目錄 | 84 | `css-contain`、`css-sizing`、`selectors`（`:playing`、`:muted` 這些）、`css-image-animation` 等 |
| `html/canvas` | 13 | 第 4 段 |
| `html/rendering/replaced-elements` | 10 | 大小和 `width`、`height` |
| `content-security-policy`、`fetch` | 24 | 請求的檢查，第 1 段 |
| `mixed-content` | — | 元素由共用的 script 建，grep 找不到；`video-tag` 的現在在 `tests/wpt/metadata/mixed-content/` 標成預期失敗，第 1 段 |
| `video-rvfc`、`media-playback-quality` | 9 | 第 4 段；其中 3 個要 WebXR 或 WebRTC |
| `webvtt` | 317 | 字幕，不在範圍內 |

測試用的檔案（`media/`，用 `ffprobe` 看的）：

- MP4 都是 H.264、8 bit、4:2:0：`movie_5`、`movie_300`、`A4`、`test`（Main，有 B-frame）、`test-1s`、`white`（High，沒有聲音）、`green-at-15`（沒有聲音）、`2x2-green`（配 MP3）、`400x300-red-resize-200x150-green`（中途換大小）。例外是 `counting.mp4`，它是 MPEG-4 Part 2，Chromium 也沒有編進這個解碼器。
- WebM 有 VP9 的（`A4`、`counting`、`green-at-15`、`movie_300`、`movie_5`、`test`、`test-1s`、`video`），也有 VP8 的（`2x2-green`、`400x300-red-resize-200x150-green`、`rgb100`、`white`、`test-av-*`、`test-v-*`）。
- **`common/media.js` 的 `getVideoURI` 在 `canPlayType('video/webm; codecs="vp9, opus"')` 有回答時一律挑 `.webm`**。第 1 段只有 MP4 時測試用 `.mp4`；第 2 段之後換成 `.webm`。所以用 `counting` 的（`css/selectors/media` 的 `:playing`、`:muted`，`video-rvfc` 的一個，`createImageBitmap` 的一個）要到第 2 段才播得了，用 `2x2-green` 的兩個（`video-aspect-ratio.html`、`video_loop_base.html`）到了第 2 段反而變成 VP8，播不了。

## 參考資料

讀的原始碼：

- Chromium：`media/filters/ffmpeg_demuxer.cc`、`ffmpeg_video_decoder.cc`、`offloading_video_decoder.h`、`media/renderers/video_renderer_impl.cc`、`renderer_impl.{h,cc}`、`default_decoder_factory.cc`、`media/base/video_decoder.h`、`demuxer_memory_limit.h`、`limits.h`、`video_transformation.cc`、`media/ffmpeg/ffmpeg_common.cc`、`third_party/blink/renderer/platform/media/web_media_player_impl.{h,cc}`、`video_frame_compositor.cc`、`multi_buffer_data_source.cc`、`core/html/media/html_media_element.cc`、`html_video_element.cc`、`autoplay_policy.cc`、`core/layout/layout_video.cc`、`modules/video_rvfc/video_frame_callback_requester_impl.cc`。
- Firefox：`dom/media/MediaDecoder.cpp`、`MediaFormatReader.cpp`、`VideoUtils.{h,cpp}`、`mediasink/VideoSink.cpp`、`mp4/MP4Demuxer.cpp`、`webm/WebMDemuxer.cpp`、`platforms/ffmpeg/FFmpegVideoDecoder.cpp`、`autoplay/AutoplayPolicy.cpp`、`mediaelement/HTMLMediaElement.cpp`、`HTMLVideoElement.cpp`、`modules/libpref/init/StaticPrefList.yaml`。
- WebKit：`Source/WebCore/html/HTMLMediaElement.cpp`、`MediaElementSession.cpp`、`platform/graphics/gstreamer/MediaPlayerPrivateGStreamer.cpp`。
- FFmpeg 的 `libavformat/mov.c`（`mov_find_next_sample`）。

規範和其他：

- [HTML：The video element](https://html.spec.whatwg.org/multipage/media.html#the-video-element)、[HTMLVideoElement.requestVideoFrameCallback()](https://wicg.github.io/video-rvfc/)、[Media Playback Quality](https://w3c.github.io/media-playback-quality/)（這份只知道有，沒有讀）。
- [ITU-R BT.1359-1](https://www.itu.int/dms_pubrec/itu-r/rec/bt/R-REC-BT.1359-1-199811-I!!PDF-E.pdf)、[TV Technology：ATSC Recommends A/V Sync Rules](https://tvtechnology.com/opinions/atsc-recommends-av-sync-rules)。

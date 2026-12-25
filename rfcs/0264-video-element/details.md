# RFC 0264 的細節：`<video>`

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

**這些事實怎麼來的**（2026-12-24）：

- 做之前的 machopo 是讀程式和 grep 出來的（`e16d1463`）。
- 三家瀏覽器是當天從原始碼讀的：Chromium 的 `main`（`ca2a7079`，後來補讀的檔案是 `c6618abc`）、Firefox 的 `ea99c8e5`、WebKit 的 `5462582d1e`。沒有開起來實測。標【推論】的是從讀到的東西推出來的。
- 開始做之前只看程式，沒有播過影片；之後補上的量測各自寫著日期。做完之後量的在 `progress.md`。
- Chrome 的控制列是第 3 段開始時讀的（2026-12-25），外觀是開 Chrome 152 一張一張比的。
- 還沒讀的：macOS 上的 WebKit 把播放交給系統（AVFoundation），原始碼看不到。

## 做之前的 machopo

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
- Chromium 只要有一條軌還不到 2 秒就繼續讀，另一條可能因此留得更多（兩條軌放得很開時），所以才要有位元組的上限；到了上限就當成檔案到那裡結束（`ffmpeg_demuxer.cc` 的 `IsMaxMemoryUsageReached`）。

### 解碼

| | 在哪裡解 | 開幾條 thread | 解好的排幾張 |
| --- | --- | --- | --- |
| Chromium | H.264 用 FFmpeg，在 media thread 上叫它，真的解的是它自己開的 thread；VP9 用 libvpx，寬 1024 以上的移到 thread pool（`OffloadingVideoDecoder`；註解寫的理由是高解析度的一張可能超過 100 ms，聲音會斷） | H.264 照像素：1080p 3 條、1440p 5 條、4K 12 條；VP9 照寬度：1280 以上 4 條、2560 以上 8 條、3840 以上 16 條。都是至少 2、不超過 CPU 的數量 | 從 4 張開始，每次斷掉加 1，最多 8；不管怎樣不超過 24 |
| Firefox | 每個解碼器一條 task queue，全部在同一組 4 條的 thread pool 上（`GetMediaThreadPool`） | FFmpeg 照寬度：2048 以上 8 條、1024 以上 4 條、320 以上 2 條，不超過 CPU 減 1 | 軟體 10 張、硬體 3 張，全部先交給合成的一方 |

- WebKit 的 GStreamer port 是一條軌一條 thread（`multiqueue` 替每一條軌開一條，解碼器跑在上面）。播放器也這樣做：VLC 一個解碼器一條，FFmpeg 的 `ffplay` 讀檔案一條、每條軌各一條。
- 軟體和硬體在 Chromium 和 Firefox 都是同一個介面，由同一條 thread（或 task queue）推動。高度不到 360 的影片 Chromium 優先用軟體（`decoder_selector.cc`）。
- 硬體失敗時：Chromium 只在還沒解出第一張時換一個解碼器，把封包重新餵一次（`decoder_stream.cc` 的 `fallback_buffers_`）；解出過之後就是播放的錯誤，GPU 沒了的例外，整條流程重來一次。Firefox 播到一半也會換（Linux 上連普通的解碼錯誤都算），內部 seek 回那個位置接著解。
- Chromium 的 `VideoDecoder` 是非同步的：`Initialize` 帶著輸出的 callback，`Decode(buffer, callback)`、`Reset(callback)`，`GetMaxDecodeRequests()` 說同時可以有幾包在路上（預設 1），最後送一個「沒有了」的 buffer 把剩下的逼出來。
- 兩家的 FFmpeg 都換掉 `get_buffer2`：Chromium 解進自己 process 裡的池子，之後再複製；Firefox 直接解進共用記憶體。

### 對時，和來不及的時候

| | 時鐘 | 來不及時 |
| --- | --- | --- |
| Chromium | 聲音的輸出；沒有聲音時是系統的（`WallClockTimeSource`） | 挑畫面的 `VideoRendererAlgorithm` 跳過過期的。整個佇列空了、聲音還夠時，先等 1,000 ms；還是沒有就兩個一起停，回到緩衝 |
| Firefox | 聲音的輸出；沒有聲音時是系統的【照記憶】 | `VideoSink` 丟掉結束時間已經過了的，至少留一張；留下的那張也晚了的話，晚幾秒就要先丟掉幾秒的畫面才放一張。下一個 key frame 的時間已經過了，或影像連續晚了 2.5 秒時，丟掉解好的，跳到現在之後的第一個 key frame，畫面停在原地等它；聲音不停 |
| ExoPlayer（Google 在 Android 上的播放器，Media3 1.11.2） | 聲音的輸出【照記憶】 | 影像的資料還有就不停，聲音照播。預計會晚 15 ms 以上時，沒有別張會用到的封包不交給解碼器（1.9.0 起預設開，2025-12-17）；晚 30 ms 以上的不顯示，但是每 100 ms 至少放一張；晚超過 0.5 秒時，從現在之前最近的 key frame 接 |

- Chromium 挑畫面時容許的誤差：一開始 15 ms（註解寫的依據是 ATSC IS/191），之後是半張畫面的時間，最少 1/60 秒、最多 1/8 秒。

### 沒有人看的時候

| | 什麼時候 | 做什麼 | 例外 |
| --- | --- | --- | --- |
| Chromium | 分頁在背景 | 沒有聲音（或一直是靜音）的：整個暫停，發 `pause`，還沒兌現的 `play()` 失敗。有聲音的：10 秒之後關掉影像那條軌，而且只有整部或 key frame 的平均間隔短於 5.5 秒的才關；回來要 seek，註解寫可能要半秒 | 子母畫面、正在被 capture、串流 |
| Chromium | 只是捲出畫面 | 照樣解；每 250 ms 往前走一次。靠 `autoplay` 播的靜音影片會暫停，捲回來再接 | 正在被 capture |
| Firefox | 元素看不到（捲出去、分頁在背景）超過 10 秒 | 不解影像，聲音照播；回來時影像自己 seek 一次 | 不能 seek 的、畫進過 canvas 的、不在文件裡的、前景時有等著的 `requestVideoFrameCallback()` 的 |
| WebKit | GStreamer 的 port：靜音而且不在 viewport 裡 | 整個 pipeline 暫停，回來再接 | — |

封包從最後一個 key frame 起留著，三家瀏覽器都沒有這樣做，ExoPlayer 是：沒有地方顯示時不建解碼器，`MediaCodecRenderer.render`（2026-12-24 的 `main`）每次只叫 `skipSource`，把封包丟到現在的位置之前的最後一個 key frame 為止（`SampleQueue.getSkipCount`）。代價是記憶體：key frame 隔 10 秒、8 Mbps 的影片最多留 10 MB；好處是回來不用重新讀檔案。回來要從 key frame 解到現在，照下面的速度（1080p H.264 開 3 條，每秒 491 張），250 張約 0.5 秒【推論】；做的時候量到的在下面的「同時很多部」。

Chromium 只關 key frame 隔得近的（整部短於 5.5 秒，或平均間隔短於 5.5 秒），其他的在背景照樣解：重新讀檔案也要從 key frame 解起，隔得久的一樣要趕很久。

### 自動播放

| | 靜音就可以播的 | 看不看得到 | 之後取消靜音 |
| --- | --- | --- | --- |
| Chromium | 只有 `<video>`（`muted`，或音量是 0） | 靠 `autoplay` 屬性的用 `IntersectionObserver` 看，看得到才播、捲出去就暫停；script 叫 `play()` 的不看 | 使用者沒碰過網頁的話失敗，影片暫停 |
| Firefox | `<audio>`、`<video>` 都可以，沒有聲音的檔案也算（設定讀出來之後才知道） | 捲到哪裡都播；分頁第一次到前景之前不播 | 一樣，暫停（`PauseIfShouldNotBePlaying`） |
| WebKit（Safari 在 macOS 上的預設只擋有聲音的【照記憶】） | 靜音的 `<audio>`、`<video>`，沒有聲音的 `<video>` | 設定 `InvisibleAutoplayNotPermitted`：iOS 預設開（看得到才播，和 Chromium 一樣只管 `autoplay` 屬性），macOS 預設關；Safari 自己有沒有改沒有查 | 一樣，暫停（`updateShouldPlay`） |

### 色彩、旋轉、大小

- **沒寫明的色彩**：Chromium 在拆檔案時猜，高度不到 720 是 BT.601，其他的 BT.709，VP9 和 AV1 不猜；Firefox 在解碼器猜，同樣以 720 為界，不分格式。Chromium 的 VP9 檔案和串流都沒寫時，`VpxVideoDecoder` 給的是沒有矩陣的色彩，畫的時候一律當成 BT.601（`skia_output_surface_impl.cc` 和 `VideoFrame::GetVisibleSkYUVAPixmaps`；前者的 TODO 寫應該改成 BT.709）【只讀了軟體解碼的】。`ffmpeg` 用 `libvpx-vp9` 編、沒有另外指定色彩的檔案就是沒寫的（量過）。4:2:0 的 H.264 卻寫著 GBR 的矩陣時，Chromium 當成 BT.709（有這種檔案）。
- **旋轉**：Chromium 從 MP4 的矩陣算出 0、90、180、270 度和有沒有左右翻轉；Firefox 只有四種角度。都是畫的時候轉。
- **像素的形狀**：Chromium 先看容器寫的，再看編碼裡寫的。
- **元素的大小**：正在顯示 `poster` 時是 `poster` 的自然大小，否則是影片的；都沒有時沒有自然大小，用 300 × 150（Chromium 的 `LayoutVideo::GetNaturalDimensions`，和 HTML 寫的一樣）。
- **`poster` 什麼時候顯示**：從開始載入到第一次播或拖曳；播了但是還沒有畫面時也繼續顯示，免得閃一下空的（Chromium 的 `HasAvailableVideoFrame`、Firefox 的 `ShouldDisplayPoster`【只讀了程式】）。重新載入時又顯示。它延遲 `window` 的 `load`，自己不觸發 `load`、`error`（2026-12-25 用 Chrome 152 試過）。
- **`poster` 還沒到，或載入失敗**：Chrome 還沒到時是 0 × 0，載入失敗時 300 × 150、播之前一片空白（同一次試的）。machopo 照 HTML 和 Firefox：還沒到時是影片的大小，失敗時當作沒有 `poster`，顯示第一張畫面。

### 控制列

2026-12-25 讀 Chromium 的 `media_controls_impl.cc` 和 `mediaControls.css`、Firefox 的 `videocontrols.js`、WebKit 的 `media-controls`：

| | Chrome | Firefox | Safari |
| --- | --- | --- | --- |
| 太窄時 | 照順序（播放、靜音、全螢幕、時間）放到放不下為止，其他的進「⋮」 | 直接藏掉 | 進「⋯」，用系統的選單 |
| 多久沒動就藏 | 2.5 秒，1 秒淡出 | 2 秒 | 4 秒 |
| 滑鼠離開影片 | 馬上淡出 | 馬上淡出 | 馬上淡出 |
| 全螢幕但是沒有 `controls` | 自動給 | 不給 | 自動給 |
| 等資料時 | 影片中間轉圈（`loading`、`play` 的狀態都算，暫停著載入 metadata 時也是） | 轉圈 | 時間的地方換成說明狀態的字 |

Chrome 的按鈕是 48 px，寬 1,441 px 以上的影片是 64 px；左右一共留 26 px。「⋮」沒有自己的位置時，最後一個放得下的讓給它。

### 搬到別的文件

Chromium 重新載入（`HTMLMediaElement::DidMoveToNewDocument`，註解說是暫時的做法），Firefox 和 WebKit 接著播【推論：它們那一段沒有重新載入的程式】。machopo 的 `<audio>` 已經照 Chromium（`media_adopted`）。

## 兩條軌放得多開、先下載多少

2026-12-24 用 `ffprobe` 列出每一包的位置和時間算的。檔案：Big Buck Bunny 三份（1080p 30 和 60 fps、4K 60 fps，各取前面 160 到 200 秒）、WPT 的 `media/` 九份。

- 照檔案的順序讀時，兩條軌最多差 0.03 到 0.78 秒，照「超過 1 秒才跳」的規則一次都沒跳。唯一的例外是 WPT 的 `movie_300.mp4`，最多差 21.8 秒，照規則往回跳 4,065 次；它只有 2.8 MB，整個留在記憶體裡。
- 先下載的資料還能播幾秒（整個檔案裡最少的一處）：

| 檔案 | 平均位元率 | 先下載 2 MiB | 先下載 10 秒（照平均） |
| --- | ---: | ---: | ---: |
| 1080p 30 fps | 3.0 Mbps | 2.4 秒 | 4.5 秒（3.5 MiB） |
| 1080p 60 fps | 3.9 Mbps | 1.7 秒 | 4.2 秒（4.6 MiB） |
| 4K 60 fps | 7.4 Mbps | 0.5 秒 | 3.7 秒（8.9 MiB） |

## 一部影片要幾條 thread

2026-12-24 量的。筆電：Ryzen AI 9 HX 370（12 核心、24 執行緒），插電，Fedora 45。影片：Blender 的 Big Buck Bunny（x264 編的，有 B-frame，一張只有一個 slice，key frame 最多隔 4.2 秒），取位元率最高的一段，1080p 平均 5.4 Mbps、4K 10.6 Mbps，都是 60 fps；VP9 的是用 `libvpx` 從它編的，6.3 和 24.6 Mbps。用 `media_ffmpeg` 解，沒有複製、沒有畫。

盡快解，每秒幾張：

| FFmpeg 的 thread | H.264 1080p | VP9 1080p | H.264 4K | VP9 4K | H.264 4K 的記憶體 |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 306 | 382 | 95 | 93 | 64 MB |
| 2 | 443 | 521 | 150 | 143 | 83 MB |
| 3 | 491 | 631 | 192 | 189 | 113 MB |
| 4 | 599 | 711 | 200 | 219 | 144 MB |
| 8 | 862 | 860 | 302 | 288 | 245 MB |
| 12 | 920 | 968 | 380 | 322 | 324 MB |
| 16 | 1100 | 902 | 417 | 362 | 409 MB |

照 60 fps 播，解好的最多留 4 張（1、3、4、12 條的量了兩次，結果差不多）：

| 影片 | FFmpeg 的 thread | 晚了（2 ms 以上） | 最晚 | 佔一個核心的 |
| --- | ---: | ---: | ---: | ---: |
| H.264 1080p，381 張 | 1 | 3 張 | 27 ms | 33% |
| | 2 | 1 張 | 9 ms | 34% |
| | 3 | 0 | — | 35 到 36% |
| H.264 4K，481 張 | 1 | 50、58 張 | 73 ms | 66% |
| | 2 | 4 張 | 31 ms | 70% |
| | 4 | 0 | — | 70% |
| | 12 | 0 | — | 71% |

- 盡快解的時候，送一包、拿畫面最久佔住叫它的 thread 18 到 67 ms（1080p）、53 到 82 ms（4K），開幾條都差不多：key frame 只能由一條解，其他的要等它。照 60 fps 播時，1080p 開 3 條、4K 開 4 條以上的，最久 14 ms。
- 開 N 條時，H.264 要送 N + 2 包才拿得到第一張（這部影片的顯示順序差 2 張），VP9 要 N 包。
- 這台不算慢。單核慢 3 倍的機器解 4K 60 fps，4 條剛好打平，要 8 到 12 條才有餘裕【推論】。

### 同時很多部

2026-12-24 在同一台筆電上量的，同樣的影片。每部自己一條 thread、一個解碼器，照影片的速度播 4 秒，解好的留 4 張，晚 5 ms 以上算晚。

| 影片 | 部數 | FFmpeg 的 thread（每部） | 晚了 | 用掉的核心 | 記憶體 |
| --- | ---: | ---: | ---: | ---: | ---: |
| H.264 1080p 30 fps | 48 | 1 | 0 | 9.9 | 1.4 GB |
| | | 2 | 0 | 10.5 | 1.7 GB |
| | | 3 | 0.02% | 11.0 | 2.2 GB |
| 同上，只給 4 個執行緒（2 核心） | 18 | 1、2、3 | 0.8%、0.2%、1.1% | 3.1 到 3.3 | 0.5 到 0.8 GB |
| | 24 | 1、2、3 | 86%、96%、93% | 4.0 | 0.7 到 1.1 GB |
| H.264 4K 60 fps | 6 | 2、4、12 | 0、0、0.07% | 6.0 到 6.6 | 0.8、1.1、2.2 GB |
| | 12 | 2、4、12 | 85%、75%、61% | 20 到 22 | 1.6、2.3、4.4 GB |

- 部數多的時候，每部開幾條對來不來得及幾乎沒有影響：夠快時都不晚，不夠快時都晚。差的是記憶體。
- 解碼器不用時也佔著記憶體：1080p 開 3 條，解第一張之後一部 24 MB，解了 125 張之後 42 MB；4K 開 12 條是 265 和 350 MB。
- 放掉之後重新開，從 key frame 解回原來的位置：1080p 125 張 0.28 秒、250 張 0.51 秒，4K 200 張 0.46 到 0.50 秒；停在第一張的 0.03 到 0.05 秒。
- 300 張要解多久（2026-12-25，每部照它的大小開 thread）：H.264 的 1080p 0.70 到 0.71 秒、4K 0.86 秒，VP9 的 1080p 0.46 秒、4K 0.91 秒。實際趕的時候沒有別張用到的不解，會再快一點。
- Linux 上只放掉解碼器，記憶體不會還給系統（20 部 1080p 的 841 MB 剩 315 MB，4 部 4K 的 1,402 MB 剩 1,260 MB）：glibc 釋放過大塊的之後，會把用 `mmap` 的門檻往上調，之後的畫面就放在 heap 裡。`malloc_trim` 對 4K 沒有用（還剩 829 MB）；用 `mallopt` 把 `M_MMAP_THRESHOLD` 固定在 128 KiB，剩 58 和 57 MB，1080p 的解碼速度一樣（每秒 624 到 634 張，不固定的 613 到 634 張）。

各家（2026-12-24 的原始碼）：Chromium 每部照大小開，不看有幾部；一個 frame 最多 1,000 個播放器（`media_factory.cc`）。暫停 15 秒以上的整個停下來、放掉解碼器，每 5 秒看一次，閒著的超過 8 部時不等 15 秒（`renderer_web_media_player_delegate.cc`）。Firefox 每部照寬度開 1、2、4 或 8 條，也不看有幾部；暫停 5 秒後放掉解碼器（`media.dormant-on-pause-timeout-ms`），再播時 seek 回去。

## 解不過來的時候

2026-12-24 在同一台筆電上模擬的：用 CPU 的配額把解碼壓慢，播 12 秒的 4K 60 fps（上一節的影片，key frame 約 4 秒一張），看聽到和看到的。規則照各家的原始碼寫，不是在那些瀏覽器裡量的。H.264 的 Chromium 和 Firefox 跑了兩次。

「丟封包」是：晚到的照樣顯示；晚了就先丟掉沒有別張會用到的畫面的封包；下一個 key frame 的時間到了還沒追上，就從它接。

| 影片 | 解碼的速度 | 做法 | 聲音斷了 | 每秒看到 | 同一張最久停 | 畫面比聲音晚（平均、最多） |
| --- | ---: | --- | ---: | ---: | ---: | ---: |
| H.264 | 0.7 倍 | Chromium | 7 次，3.1 到 3.3 秒 | 45 張 | 0.2 秒 | 0.1、0.4 秒 |
| | | Firefox | 0 | 14 張 | 1.2 到 1.8 秒 | 0.5、2.2 秒 |
| | | 丟封包 | 0 | 41 張 | 0.1 秒 | 0.01、0.05 秒 |
| H.264 | 0.4 倍 | Chromium | 9 次，12 到 14 秒 | 27 到 30 張 | 0.3 秒 | 0.2、0.7 秒 |
| | | Firefox | 0 | 5 張 | 3.5 到 3.9 秒 | 1.6、3.9 秒 |
| | | 丟封包 | 0 | 20 張 | 0.3 秒 | 0.6、1.5 秒 |
| VP9 | 0.7 倍 | Chromium | 7 次，3.1 秒 | 44 張 | 0.3 秒 | 0.1、0.3 秒 |
| | | Firefox | 0 | 13 張 | 4.0 秒 | 1.1、4.6 秒 |
| | | 丟封包 | 0 | 40 張 | 0.2 秒 | 0.6、1.2 秒 |
| VP9 | 0.4 倍 | Chromium | 9 次，18 秒 | 23 張 | 0.4 秒 | 0.3、0.7 秒 |
| | | Firefox | 0 | 5 張 | 3.8 秒 | 1.6、3.8 秒 |
| | | 丟封包 | 0 | 24 張 | 0.3 秒 | 1.3、2.8 秒 |

- **沒有別張會用到的畫面**：x264 編的這三部有 57 到 66%，只佔 8 到 10% 的位元組；H.264 看第一個 slice 的 `nal_ref_idc` 就知道。`libvpx` 編的 VP9 一張都沒有，所以 VP9 只剩「從 key frame 接」。
- 丟掉這些封包之後，三部各取 600 張，留下的 717 張和全部都解時一個位元組都不差。改成請 FFmpeg 跳過（`skip_frame`）效果差不多（0.7 倍時每秒 37 和 40 張，0.4 倍時 19 和 18 張）；自己丟的話換成硬體解碼也能用。
- 只從 key frame 接、不丟封包的話，H.264 在 0.7 倍時平均晚 0.6 秒、最多 1.3 秒。
- 本來夠快、只是中途卡住 1.5 秒的，三種都一樣：畫面停 1.5 到 1.7 秒，之後追上。
- **排幾張**：CPU 被一段一段搶走時，1080p 30 fps 只排 3 張比較差（381 張裡晚了 40 和 59 張，4 張時是 13 和 9 張）；4 到 10 張看不出差別，同樣的張數跑兩次的差別更大。一張 1080p 是 3.1 MB，4K 是 12.4 MB。
- **別人也這樣做**：ExoPlayer 兩條規則都有（「對時，和來不及的時候」），GStreamer 的 FFmpeg 解碼器有跳過畫面的那一條（`gstavviddec.c` 的 `gst_ffmpegviddec_do_qos`）。Chromium 和 Firefox 都沒有用 FFmpeg 的 `skip_frame`，為什麼不用沒有查到。mpv 預設不這樣做，它的說明寫解碼器丟畫面不好控制；自己丟封包知道丟了哪幾張。

24 fps 的影片在一樣慢的電腦上比較卡，因為每一張要解得更久。下面是 15 秒的對話（Blender 的 Tears of Steel），解碼 0.7 倍，key frame 約 5 秒一張。這是照量到的每一包的時間算的，沒有即時跑；同一個算法算 4K 60 fps 時和即時跑的對得上。

| 影片 | 做法 | 聲音斷了 | 每秒看到 | 同一張最久停 | 畫面比聲音晚（平均、最多） |
| --- | --- | ---: | ---: | ---: | ---: |
| H.264 | Chromium | 7 次，5.7 秒 | 17 張 | 0.5 秒 | 0.1、0.5 秒 |
| | Firefox | 0 | 7 張 | 1.9 秒 | 0.7、2.4 秒 |
| | 丟封包 | 0 | 13 張 | 0.5 秒 | 0.1、0.5 秒 |
| VP9 | Chromium | 6 次，5.8 秒 | 17 張 | 0.5 秒 | 0.2、0.7 秒 |
| | Firefox | 0 | 5 張 | 2.1 秒 | 0.8、2.7 秒 |
| | 丟封包 | 0 | 17 張 | 0.4 秒 | 0.9、1.9 秒 |

VP9 的對話是「丟封包」最差的情況：沒有封包可以丟，嘴型會越差越多，到下一個 key frame 才對回來。

## 聲音晚多少看得出來

| 出處 | 聲音早 | 聲音晚 |
| --- | --- | --- |
| ATSC IS/191（美國的數位電視，節目送到接收端時） | 15 ms 以內 | 45 ms 以內 |
| ITU-R BT.1359-1，一般人開始注意到 | 45 ms | 125 ms |
| ITU-R BT.1359-1，一般人不能接受 | 90 ms | 185 ms |

- ATSC 的數字是從 TV Technology 的文章和 Wikipedia 讀到的，沒有讀原文。
- 大家對聲音晚比較寬容：遠的東西本來就是先看到、後聽到。喇叭漏算的都是讓聲音變晚。
- 我們自己量到的（`../0260-audio-element/details.md` 的「原型量到的」）最多 39 ms。藍牙的耳機自己會說延遲，machopo 照它說的算；AirPods Pro 和一台 HDMI 螢幕在 macOS 上沒有漏（`progress.md` 的「影音對得上」）。
- Chromium 在 macOS 上加了裝置和 stream 的延遲（`core_audio_util_mac.cc` 的 `GetHardwareLatency`），Firefox 也是（`cubeb-coreaudio-rs` 的 `get_fixed_latency`）；在 Windows 上兩家都沒有補。WebKit 交給系統的播放器，沒有讀。

## 沒選的做法

`README.md` 的「理由和其他做法」的完整版。

### 兩條軌各讀各的

| | 一個讀的人（Chromium） | 每條軌一個（Firefox） |
| --- | --- | --- |
| 抓資料 | `Download` 照現在的樣子 | 要改成同時服務好幾個位置：哪一段先下載、留哪幾段、什麼時候放掉連線都要重想 |
| 放得很開的檔案 | 兩條軌差超過 1 秒時來回跳；留著的 4 MiB 不夠時會重發請求 | 一樣要兩個位置的資料，但是各自往前走，不來回 |
| MSE（S） | 不影響：資料是推進來的，兩條軌本來就分開 | 一樣 |

放得很開的檔案少見，見「兩條軌放得多開、先下載多少」。
- **有一條軌不支援時**：Chromium 跳過不支援的，剩下有一條能播就播，影像不支援時只有聲音（`ffmpeg_demuxer.cc`）。Firefox 影像不支援時整個檔案失敗，聲音不支援時照播影像（`MediaFormatReader::OnDemuxerInitDone`）。WebKit 的 GStreamer 版缺任何一個解碼器都算失敗。Safari 沒有查。

### 影像在哪條 thread 上

| | 軟體解碼時 | 硬體解碼時（H） | 播到一半從硬體換成軟體 |
| --- | --- | --- | --- |
| 每部影片自己一條（選了這個） | 這一條自己解 | 同一條改成送封包、等結果，大部分時間在睡 | 同一條換一個解碼器，從留著的封包接著解 |
| 在 `Media` thread 上 | 等網路時已經下載的影像也不解；等共用記憶體時聲音也不解 | 一樣：等網路時既送不出封包，也收不到畫面 | 同上 |
| 所有影片共用一組 | 在共用的 thread 上解；每個要等的地方都得拆開 | 那一組幾乎沒事做 | 工作搬到另一組 thread |
| Tokio 的 task | 解碼還是要另外開 thread | 合適，只剩下等 | 兩種寫法之間切換 |

- 軟體解碼不會因為有了硬體而消失：驅動不支援的格式（2026-12-24 問過一台 Fedora 45、Radeon 890M 的筆電，Mesa 26.3.2 的 VA-API 解得了 VP9、AV1 和 JPEG，沒有 H.264）、很小的影片、硬體中途失敗、沒有 GPU 的 CI。
- FFmpeg 的 thread 換不成 `rayon`：同時解好幾張的那一種是它自己用 `pthread_create` 開的（`pthread_frame.c`）。可以換掉的只有一張裡面分塊的那一種（`execute`），x264 編的影片一張只有一塊，分不開。
- Tokio 的 `spawn_blocking` 底下也是一個工作一條 thread，它的文件寫明長時間的工作要用專屬的 thread。

### 直接解進共用記憶體

| | 複製一次 | 直接解進去（Firefox） |
| --- | --- | --- |
| 每張多花 | 1080p 0.19 ms，4K 1.1 ms；60 fps 時是一個核心的 1.2% 和 7%（解碼本身約 35% 和 70%） | 0 |
| 共用記憶體 | 3 塊 16 MiB，一個 renderer 的影片輪流用 | 解碼器當參考的（x264 預設約 4 張，H.264 最多 16 張）、FFmpeg 每條 thread 正在解的、排隊的，全部都要在共用記憶體裡，每部影片各一份：1080p 約 12 塊，4K 開 12 條 thread 時約 20 到 33 塊 |
| 給出去之後 | 隨便解碼器怎麼改 | 還在當參考的那一塊，GPU process 讀完之前不能重用；H.264 有一種串流會再寫已經交出來的畫面（RFC 0259 第 14 條） |
| `unsafe` | 不加 | `media_ffmpeg` 要實作 `get_buffer2`：對齊、行距、生命週期都是新的論證 |

複製的時間是 2026-12-24 在「一部影片要幾條 thread」的筆電上量的：FFmpeg 解出來的畫面一行一行複製到共用記憶體（3 塊輪流），同時盡快解碼，取中位數，量了兩次。

硬體解碼的畫面本來就在 GPU 上，不走這條路，所以省下來的只有軟體解碼。

### 畫面晚了就兩個一起停

Chromium 的做法適合「偶爾慢一下」：停一下把佇列補滿再走。機器本來就解不過來的時候，補滿之後很快又空，變成停停走走，聲音也跟著斷。跳到下一個 key frame 則是畫面跳一下、聲音照樣。數字在「解不過來的時候」。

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

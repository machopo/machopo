# RFC 0258：影音的路線圖（`<audio>`、`<video>`、MSE、硬體解碼和 OS layer）

- 開始日期：2026-12-22
- 狀態：✅ 已完成：2026-12-26（M1 到 M4 達成，十份子 RFC 都做完；M5，也就是 L3「影片直接交給作業系統當一層」沒有做，延後，草稿在 [RFC 0272](../0272-fullscreen-video-layer/README.md)（已決定的事項第 10 條））
- 路線圖：`roadmap.md`
- 細節：`details.md`
- L3 的原型，三個平台量到的：`os-layer-questions.md`

承接 [RFC 0245](../0245-gpu-process-roadmap/README.md) 路線圖的 L（OS buffer 的 shared image、多層的 OS layer、overlay）：它的用處要等影片播得出來才看得到，所以搬到這裡，和影片一起排（第 8 條）。

## 摘要

這份開始時，`<audio>`、`<video>` 是沒有行為的 `HTMLElement`：沒有解碼、沒有聲音輸出，Viz 也收不下影片的畫面。這份是路線圖，不直接實作：把「網頁播得出聲音和影片、串流網站要的 MSE、硬體解碼」拆成十份 RFC（`roadmap.md`），2026-12-26 都做完，設計在各自的 RFC。原本還有最後一段，影片直接交給作業系統合成（OS layer）：三個平台都做了原型，量過之後延後（第 10 條）。

分工照 Chromium：純計算的（拆容器、軟體解碼、影音對時）在 renderer 的 sandbox 裡，要碰裝置的才在別的 process（聲音輸出在 Browser，硬體解碼在 GPU process）。軟體解碼用 FFmpeg 和 Symphonia，先做；硬體解碼後做，和軟體的用同一個解碼器介面。順序是 `<audio>` → `<video>`（軟體解碼）→ MSE → 硬體解碼。

## 動機

開始時的樣子（2026-12-22，`details.md` 的「machopo 的現況」）：

- **網頁沒有聲音和影片**：`<audio>`、`<video>` 的方法和屬性都沒有，`canPlayType` 也沒有；沒有任何解碼器和聲音輸出。
- **影片的畫面沒有地方放**：shared image 只有 RGBA8、一張最多 256 KiB（一塊 tile），quad 只有純色、texture、surface、render pass，compositor 的 layer 只有 picture 和 surface。
- **每個平台只有一層內容**：[RFC 0156](../0156-platform-compositing/README.md) 留了擴展點，[RFC 0245](../0245-gpu-process-roadmap/README.md) 的 L 打算擴成多層；沒有影片時，沒有東西會用到它。

目標：

1. 網頁用 `<audio>`、`<video>` 播得了檔案（第 1、2 條的格式），播放、暫停、拖曳、音量、速度、事件照 HTML 的規範，影音對得上。
2. MSE（`MediaSource`、`SourceBuffer`）：JS 一段一段餵資料的網站播得了。
3. 三個平台都用系統的硬體解碼，不行時退回軟體。
4. 影片的壞資料最多讓它所在的 renderer 結束，不會帶走 Browser 或別的網站的分頁。

**不在範圍內**（第 1、2、10 條；列在「之後的可能」）：

- 影片直接交給作業系統當一層：原本是第五個目標，量過之後延後。
- Web Audio、WebRTC、麥克風和攝影機、錄製（`MediaRecorder`）、WebCodecs。
- DRM（EME）：要 Widevine 這類有授權的模組。
- VP8、AV1、HEVC、HDR 的輸出。
- GPU raster、WebGPU、WebGL：不靠影音，但 L2 的 shared image 要讓它們之後接得上。

解決的 `docs/limitations.md` 裡的限制（各份做完時刪掉或改過）：

- 「machopo 沒有行為的 HTML 元素」裡的影音：A（`<audio>`）、V（`<video>`）。`<track>` 不在這份。
- 「`URL.createObjectURL` 只收 `Blob`（沒有 `MediaSource`）」：S。
- 「Windows 上 GPU process……擋不住的：(1) 被攻破的 GPU process 能完全控制每個 renderer」：K。

## 設計概要

從使用者的角度，依里程碑：

- **M1**：`<audio controls src="music.mp3">` 有控制列、播得出聲音，拖得了進度；分頁在背景時照樣播。
- **M2**：`<video src="movie.mp4">` 播得出影片，三個平台的格式和行為一樣。
- **M3**：用 MSE 的播放器（hls.js、dash.js、Shaka Player 這類）動得了。
- **M4**：同一部影片 CPU 用得少很多，4K 播得順。

從之後寫功能的人的角度：

- 播放流程（`HTMLMediaElement`、拆容器、排隊、對時）只有一份，在 renderer，不知道畫面是誰解的：解碼器的介面是「給一包壓縮的資料，拿回一張畫面」，畫面是一張 shared image 的號碼。軟體和硬體是同一個介面的兩種實作。
- 影片是 compositor 的一種 layer，每張新的畫面不經過 main thread 的 style、layout、paint。

## 詳細設計

路線圖層級只定分工和共用的介面，每一份的設計在它自己的 RFC。

### 什麼在哪裡

| 在哪裡 | 做什麼 |
| --- | --- |
| renderer | `HTMLMediaElement` 的狀態、抓資料（照現有的請求的路，`Range`）、拆容器、軟體解碼（自己的 thread，不佔 main thread 和 compositor thread）、影音對時、把畫面交給 Viz |
| Browser | 聲音輸出：一條輸出的 thread 向每個 renderer 要 PCM、混在一起交給系統，要的時候說什麼時候出喇叭（第 6 條） |
| GPU process | 收影片的畫面、合成；硬體解碼（第 5 條） |

拆容器：MP4 和 WebM 自己拆，`<audio>`、`<video>`、MSE 用同一份（RFC 0260 已決定的事項第 32 條）；MP3 和 `.aac` 也自己拆，WAV、FLAC、Ogg 用 Symphonia。

### 整條路共用的三樣東西

1. **解碼器的介面**（V 定，F 和 H 實作）：送進去的是一包壓縮的資料和它的時間，回來的是「一張畫面的號碼、大小、色彩、時間」。非同步；拖曳時能清空。硬體解碼失敗時換成軟體，從前一張完整的畫面重新解（H 做的）。
2. **聲音的時鐘**（A 定）：Browser 回報「第幾個 sample 在什麼時間出喇叭」（`ipc::TimeTicks`），影片照它決定現在顯示哪一張；沒有聲音軌時用系統的時鐘。
3. **shared image 有「背後是什麼」**（L1、L2 定）：共用記憶體上傳的（現在的，加上 YUV）、硬體解碼器的畫面（三個平台各一種）；之後 GPU raster 和 WebGPU 的是 GPU process 自己的 texture。大小的上限和記憶體的額度照種類分開，影片不擠掉 tile；同步用的 fence 跟著 shared image 走。

### 安全

照 Chromium 的「三選二」（`details.md` 的「三家的做法」）：不可信的輸入、不安全的語言、高的權限，最多佔兩個。

- **FFmpeg 佔了前兩個，所以只在 renderer 的 sandbox 裡跑**，不進 Browser，也不進 GPU process（第 5 條）。它只收拆好的壓縮資料，不解析檔案的結構。**例外是 Windows 和 Linux 的硬體解碼**：FFmpeg 解析的部分在 GPU process 裡跑，解像素的是顯示卡（2026-12-24，[RFC 0265](../0265-hardware-decoding-windows/README.md) 第 2 條；2026-12-26，[RFC 0270](../0270-hardware-decoding-linux/README.md) 第 2 條）。
- **Browser 只收固定格式的 PCM**：長度要和它要的一樣，內容怎麼樣都只是聲音。
- FFmpeg 的 FFI 在自己的 crate，有自己的 `soundness.md`；餵壞資料的 fuzz 每天在 CI 上跑。

### 測試

每一份自己定。路線圖層級的要求：

- **CI 沒有 GPU，也沒有音效裝置**：軟體解碼的整條路在 CI 上測得到；聲音輸出要有一個假的裝置（照真的時間吃資料、記下收到的 PCM），`<audio>` 的測試和 WPT 都用它。硬體解碼只能在開發機上測，寫在 `docs/test-gaps.md`。
- 解碼的正確性和 `ffmpeg` 執行檔的輸出比：影像逐位元組（H.264 和 VP9 的規範要求每個解碼器的輸出都一樣），聲音比誤差。
- WPT：`html/semantics/embedded-content/media-elements`（346 個測試檔）、`media-source`（84 個）。測試檔照支援的格式挑檔案，有 MP4 和 WebM 就跑得了大部分（`details.md` 的「WPT 要的格式」）。

### 分階段

見 `roadmap.md`：要開的 RFC、里程碑、相依。

## 缺點

- **多一個解析網頁資料的 C 函式庫**：在現有的 C、C++ 依賴（V8、aws-lc、SQLite、zstd 等）之外再加一個，格式又複雜。它的記憶體錯誤只能靠 sandbox 擋，出安全更新時要重編 fork；多一個 fork 要維護（第 3 條）。
- **授權**：FFmpeg 是 LGPL 2.1，靜態連結時要讓拿到的人能換掉它重新連結；H.264 和 AAC 有專利。發布編好的 machopo 時要處理，在 [RFC 0271](../0271-nightly-builds/README.md)：專利定了（2026-12-26，發佈的版本不帶 H.264 和 AAC，自己編的照舊有，那份的第 2 條），LGPL 的做法在那份的「授權」，還是草稿。只發布原始碼時，預先編好的函式庫放在 fork 的 release，也要附上授權和原始碼的位置。
- **硬體解不了的比較耗電**：1080p 的軟體解碼跑得動，4K 多半不行。
- **軟體解碼的畫面要多搬一次**：1080p 一張約 3 MB，每秒 30 張約 93 MB，從 renderer 經共用記憶體到 GPU process。
- **聲音輸出在 Browser**：系統的音效程式或驅動當掉會帶走整個瀏覽器（第 6 條）。
- **`--single-process` 時 FFmpeg 在 Browser 的 process 裡**：和那個模式下的 V8 一樣，沒有 sandbox。
- **硬體解碼三個平台各一套**，CI 都測不到，而且每個平台只在一種顯示卡上試過。

## 理由和其他做法

- **純 Rust 的解碼器**（`rust_h264`、`rusty_vp9`、`opus-decoder`）：前兩個量過，1080p 跑得動、輸出和 FFmpeg 逐位元組相同（`opus-decoder` 沒有試）。不選（第 3 條）：都還很新，速度是 FFmpeg 的三到六成。
- **只用系統的硬體解碼，不要軟體**：CI 沒有 GPU，整條路測不到；沒有硬體支援的機器播不了；三個平台要先各寫一套才看得到第一部影片。
- **軟體解碼放 GPU process，或自己的 process**：見第 5 條和 `details.md` 的「軟體解碼放在哪裡」。
- **留在 RFC 0245 做 L**：沒有東西產生影片的畫面，只有測試用的來源，做完也看不到用處，設計也沒有真的使用者可以對照。
- **不做**：有影片或聲音的網頁都是空的。

完整的比較在 `details.md`。

## 先例

`details.md` 的「三家的做法」。照做的主要是 Chromium 的分工（播放流程和軟體解碼在 renderer、同一個解碼器介面、FFmpeg 只編要用的解碼器、聲音由輸出的那一邊來要）；聲音輸出在 Browser 照 Firefox（它的在 parent process）。不照做的：Chromium 用 FFmpeg 拆容器，machopo 用 Rust 自己拆；Chromium 的 VP9 和 Opus 是 libvpx 和 libopus，machopo 用 FFmpeg 的，少兩個 C 函式庫。

## 已決定的事項

2026-12-22 確認：

1. **範圍是 `<audio>`、`<video>` 播放檔案，加上 MSE**。不選只播檔案：YouTube 這類串流網站都要 MSE，而且拆容器一開始就要知道資料會從兩個方向來（自己去拉、JS 推進來；Chromium 的 `FFmpegDemuxer` 和 `ChunkDemuxer`）。不選再加上 Web Audio、WebRTC 或 DRM：各是一條大的路線，DRM 還要別人授權的模組。
2. **格式是 MP4（H.264、AAC、MP3）加 WebM（VP9、Opus），先做 MP4 再做 WebM**；順便收 WAV、FLAC、Vorbis 的聲音（Symphonia 本來就會解）。不選只做 MP4：YouTube 的主力是 VP9 加 Opus，超過 1080p 的沒有 H.264。VP8、AV1、HEVC 之後再說。`canPlayType()` 和 `MediaSource.isTypeSupported()` 照這台機器真的解得動的回答，不寫死。代價：H.264 和 AAC 有專利（「缺點」的授權）。
3. **解碼用 FFmpeg 和 Symphonia**：FFmpeg 解 H.264、VP9、AAC、Opus，Symphonia 解 MP3、FLAC、Vorbis、WAV。
   - **FFmpeg 是自己的 fork，CI 先編好三個平台的靜態函式庫**，和 rusty_v8 的 prebuilt 同一種做法；只編這四個解碼器和它們要的 `libavcodec`、`libavutil`、`libswresample`（Opus 的解碼器要最後這個），不開 GPL 的部分，不用它拆容器（`libavformat`）。
   - 為什麼是 FFmpeg：最成熟（Chromium 的 H.264、AAC 和 Firefox 的 VP9 都用它），比純 Rust 的快（`details.md` 的「解碼的速度」），AAC 不只 LC。
   - [RFC 0230](../0230-modern-image-formats/README.md) 的圖片解碼不用 C 函式庫和 `nasm`，影音的解碼不照那一條；那份的 AVIF 不變。`nasm` 只有編 fork 的 CI 要，開發的機器不用裝。
   - 不選純 Rust 的解碼器：見「理由和其他做法」。不選每台機器自己從原始碼編：Windows 上要另外裝 `make`、`nasm`。不選連結系統裝的 FFmpeg：Windows 的 renderer 只載入 Microsoft 簽章的 DLL，Linux 各發行版的版本不同。
4. **軟體解碼先做，硬體解碼後做，兩個都在這份路線圖裡**。硬體做好之後優先用硬體，不行時退回軟體。不選硬體先：CI 測不到、三個平台各一套，第一部影片會晚很多。1080p 的軟體解碼撐得住（`details.md` 的「解碼的速度」；只在一台高階的 CPU 上量過）。
5. **軟體解碼在 renderer，和硬體的用同一個解碼器介面**（Chromium 的做法）。硬體解碼在 GPU process，軟體解碼不跟著搬；這件事原本留到 H 開始時，2026-12-24 定的（[RFC 0265](../0265-hardware-decoding-windows/README.md) 第 1 條）。
   - 不選放 GPU process：它最近第 3 次當掉時退回 Browser 的 process（[RFC 0250](../0250-gpu-process/README.md) 第 41 條），惡意的影片連續弄當它，FFmpeg 就在沒有 sandbox 的地方解析它的資料；Windows 上被攻破的 GPU process 能完全控制每個 renderer（RFC 0250 第 96 條）；一部壞的影片讓所有分頁都要重畫。退回之後和 `--in-process-gpu` 時還是要有另一條路，聲音也仍然在 renderer 解，所以沒有真的只剩一條。
   - 現在不選專用的解碼 process：單看安全它最好（被攻破時裡面沒有網頁的資料），但三個平台都要做啟動、sandbox、當掉重開，第一部影片會晚很多。
   - 代價：解碼器被攻破時，拿得到那個 renderer 裡的資料（renderer 照網站分，所以主要是那個網站自己的）。
6. **聲音輸出在 Browser 的 process，用 `cpal`**：輸出的 thread 向 renderer 要解好的 PCM，走聲音自己的通道，不經過 UI thread，來不及時放靜音；要的時候說這一段什麼時候出喇叭，給影片對時（原本打算由 renderer 先寫進共用記憶體，2026-12-22 改，理由在 RFC 0260 第 6 條）。介面只有那條通道上的幾個訊息，之後搬到自己的 audio process 時 renderer 不用改；做麥克風或 Web Audio 時重新評估。Linux 打開 `cpal` 的 PulseAudio 後端，ALSA 當退路（Chromium 的順序）。
   - 不選一開始就用獨立的 audio process（Chromium 桌面版）：多一種 process，三個平台都要做啟動、sandbox、重開；Browser 收的只是固定格式的數值，要防的主要是穩定，不是安全。
   - 不選 renderer 直接輸出：要替每個 renderer 的 sandbox 開音效裝置。
   - 不選 GPU process：三個平台的 sandbox 都要開洞（進了 sandbox 之後連不了 PulseAudio、載入不了 DLL），換裝置要在播放中重新開；GPU 當掉或卡住時聲音跟著斷；退回 thread 模式時還是要有 Browser 的那一份。
   - 代價：系統的音效程式出錯會帶走 Browser。`cpal` 這時只讀過文件，A 開始時先做了原型。
7. **順序是 `<audio>` → `<video>` → MSE → 硬體解碼 → 多層的 OS layer**（`roadmap.md` 的里程碑）。`<audio>` 先：播放、暫停、拖曳、對時影片全都要用，先只用聲音做對。MSE 排在硬體解碼前面：讓更多網站能用，三個平台共用一套、CI 測得到。兩者互不依賴。最後一項沒有做（第 10 條）。
8. **RFC 0245 的 L 搬到這份，分成三段**：L1 是影片的畫面進得了 Viz（YUV、影片的 layer，照樣用共用記憶體上傳），在 `<video>` 之前；L2 是背後為 OS buffer 的 shared image，和硬體解碼一起設計；L3 是多層的 OS layer，最後做（後來延後，第 10 條）。原本 L 是一份，拆開是因為軟體解碼先做之後，第一部影片用不到 OS buffer。RFC 0245 以 M1 收尾。
9. **Linux 的 L3 先不做，全螢幕時換 modifier 也先不做**（2026-12-26；量到的在 `os-layer-questions.md` 的「Linux（Wayland）」）。
   - **影片自己一層**：GNOME 上視窗裡的影片還是由 GNOME 合成，等於沒省。全螢幕時可以直接交給螢幕，但是影片底下只能是純黑，控制列一出現就要退回來。Browser 還要多檢查多個 plane 的 dmabuf，漏掉的錯誤會斷掉整條連線。代價：全螢幕播影片時，Viz 畫的那一次省不掉（那台的 4K 60 fps 約 10.5% 的顯示卡時間）。
   - **換 modifier**（圖片在記憶體裡的排法；顏色格式不變）：現在挑的排法螢幕硬體讀不了，全螢幕時 GNOME 每張多合成一次，照它給那個 surface 的 dmabuf feedback 換掉就不用。它不需要 L3，所有全螢幕的網頁都有用。不做是因為確定的好處太少：只在一張 AMD 的內顯上量過，那一次合成約 7.5% 的顯示卡時間，整台的耗電看不出變少；Intel 多半不用換，NVIDIA 和 KDE 不知道。為了它，Browser 和 GPU process 之間要多一則訊息，也多一種換圖片的時機。畫面現在是對的，不做沒有壞處。
   - 什麼時候再考慮，在「之後的可能」。
10. **L3 延後，路線圖以 M4 收尾**（2026-12-26）：影片照現在由 Viz 合成，列在「之後的可能」。
   - 三個平台都做了原型（`os-layer-questions.md`）。值得做的只有一種情況：macOS 上全螢幕、影片後面全黑、上面沒有東西，整台筆電省約 0.35 W，一成。Windows 省的和雜訊差不多；Linux 見第 9 條。
   - 不做不會少功能：影片照樣由顯示卡解碼，畫面是對的。做的話多一條只有 macOS 走的路，兩種畫法互換時可能會閃（Chromium 說它因此關掉同樣的功能，我們沒有試過）。
   - 同一天先決定過「只做全螢幕的影片，macOS 先做」，寫了 [RFC 0272](../0272-fullscreen-video-layer/README.md) 的草稿，看過之後改成延後。設計、第 1 段要試什麼、什麼時候再考慮都留在那份。

## 待決定

無。

## 之後的可能

- **影片直接交給作業系統當一層（L3）**：[RFC 0272](../0272-fullscreen-video-layer/README.md)，延後（第 10 條）。先做 macOS 上全螢幕的；Windows 要先在筆電上量到省電。
- AV1（dav1d 或 FFmpeg 的硬體解碼）、VP8、HEVC；HDR 的影片。
- 獨立的 audio process；專用的解碼 process。
- Web Audio、WebCodecs、`MediaRecorder`、麥克風和攝影機、WebRTC。
- EME：要能用的 CDM，先確認授權。
- `<track>` 和字幕（WebVTT）、子母畫面（Picture-in-Picture）、Media Session、`setSinkId`。
- WebGPU 的輸出、GPU raster 的 tile 用 L2 的 shared image（RFC 0245 的「路線圖之後的功能」）。
- Linux 上影片自己一層（已決定的事項第 9 條不做）：GNOME 支援視窗裡的 overlay（mutter 的 !2660、!5204，2026-12-26 都還是草稿），或在 KDE 上量到明顯的差別時。
- Linux 上全螢幕時換 modifier（第 9 條不做）：有人回報全螢幕時掉畫面、很燙或很耗電；每種畫法量幾分鐘，看得出整台省電（原型現成的，不用寫新程式）；或要做上一項時，它是前一步。推翻的是 RFC 0250 第 67 條，要做時自己一份 RFC。

# RFC 0260：`<audio>` 和播放流程

- 開始日期：2026-12-22
- 狀態：✅ 已完成：2026-12-24
- 細節：`details.md`；進度和驗收：`progress.md`

## 摘要

[RFC 0258](../0258-media-roadmap/README.md) 路線圖的 A。網頁用 `<audio>` 和 `new Audio()` 播得出聲音檔：播放、暫停、拖曳、音量、速度、事件、控制列照 HTML 的規範。

播得了 MP3、WAV、FLAC、Ogg（Vorbis、Opus、FLAC）、MP4（AAC、MP3、Opus、FLAC）、WebM（Opus、Vorbis）和 `.aac`，三個平台都是。

renderer 抓資料、拆檔案、解碼（AAC 和 Opus 用 FFmpeg，[RFC 0259](../0259-ffmpeg-decoders/README.md)，其他的用 Symphonia），解好的 PCM 等 Browser 來要；Browser 一條輸出的 thread 向每個 renderer 要聲音、混在一起，用 `cpal` 交給系統，要的時候說什麼時候出喇叭。`<video>` 之後用同一套播放流程和時鐘。

## 動機

做之前（`details.md` 的「做之前的 machopo」）：

- `<audio>` 是沒有行為的 `HTMLElement`：沒有 `play()`、`canPlayType()`，也不藏起來，裡面的替代內容照樣顯示。
- 沒有解碼器、沒有聲音輸出，Browser 沒有任何碰音效裝置的程式。
- 播放、暫停、拖曳、對時這些流程影片全都要用（RFC 0258 第 7 條），所以先只用聲音做對。

目標：

1. `<audio src>`、`<source>`、`new Audio(url)` 播得了 MP3、WAV、FLAC、Vorbis、AAC、Opus；三個平台。
2. `HTMLMediaElement` 的狀態、方法、屬性、事件的順序照規範；`currentTime` 對得上喇叭實際放出來的位置。
3. 拖得了，大的檔案不用先整個下載，也不整個留在記憶體。
4. 沒有音效裝置的機器（CI）測得到整條路。
5. 聲音不斷：main thread 忙的時候照樣播，分頁在背景時也是。
6. 播放流程不知道畫面和解碼器是誰的：`<video>`（路線圖的 V）和 FFmpeg（F）接上來時不用改它。

**不在範圍內**：

- `<video>`：在 V 做，它還是沒有行為的 `HTMLElement`。
- `<track>`、`audioTracks`、`textTracks`、`setSinkId`、`captureStream`、`srcObject`、Media Session。
- MSE（路線圖的 S）、Web Audio、錄音。
- HTTP cache 存部分的內容（Chromium 的 `PartialData`）：[RFC 0263](../0263-partial-http-cache/README.md)。
- wasm script 用這些 API（`dom_wasm` 的 WIT 不加）。

解決的 `docs/limitations.md` 裡的限制：「machopo 沒有行為的 HTML 元素」裡的 `<audio>`（留下 `<video>`）。`<audio>` 自己還有的限制寫在那裡。

## 設計概要

網頁的作者看到的：

```html
<audio controls src="music.mp3"></audio>
<script>
  const ding = new Audio("ding.wav");
  button.onclick = () => ding.play();
</script>
```

- 有 `controls` 時是一條 300 × 54 的控制列：播放、時間、進度、靜音、音量，和選速度的「⋮」。沒有時不佔位置（`display: none`）。
- `ding` 不在文件裡也播得出來，播完之前不會被回收。
- 使用者還沒碰過網頁時，`play()` 回的 promise 以 `NotAllowedError` 失敗，`autoplay` 沒有作用（Chrome 桌面版的預設）。

machopo 的使用者看到的：分頁切到背景照樣播；換預設的喇叭時跟著換；關掉分頁時馬上停。

之後改這部分程式的人看到的：

- 一個元素一個 player（renderer）。它問資料來源要位元組，拆成一包一包，問解碼器要 PCM，把 PCM 交給一個「輸出」，照輸出的時鐘說現在播到哪裡。來源、拆、解、輸出都是介面：F 換的是解碼器，V、S 之後各換掉其中一樣。
- 聲音輸出有兩種：`cpal` 的和假的。假的照真的時間吃資料、記下收到的 PCM，headless 和測試用它。

## 詳細設計

### 什麼在哪裡

| crate | 對應的 Chromium | 放什麼 |
| --- | --- | --- |
| `dom`、`dom_api` | `core/html/media` | `HTMLMediaElement`、`HTMLAudioElement` 的狀態和演算法、`TimeRanges`、`MediaError`、autoplay 的規則、控制列的 shadow tree |
| `media`（新，renderer 這一側） | `//media` 的 `filters`、`renderers`，`blink/renderer/platform/media` | player、資料來源和它的快取、拆檔案、解碼器的介面和它的兩種實作（Symphonia、FFmpeg）、時鐘、改速度。不依賴 `dom`、`renderer`，單獨測得到 |
| `media_base`（新，兩側都用） | `//media/base` | 重新取樣的比重（`SincKernel`）：`media` 改速度、`audio` 轉取樣率用同一份 |
| `renderer` | `WebMediaPlayerImpl` 和外面接的那一段 | 元素和 player 之間的接線：發請求、把 player 的事件排成 main thread 的 task、輸出的訊息 |
| `protocol` | `media/mojo/mojom` 的 `AudioOutputStream` 那幾個 | renderer 和 Browser 之間的聲音的訊息 |
| `audio`（新，Browser 這一側） | `//media/audio`、`//services/audio` | 混音、輸出的 thread、`cpal` 的和假的裝置。`browser` 之外的 crate，之後搬到自己的 process 時整個拿走（RFC 0258 第 6 條） |

新的 thread：

| Thread | 在哪裡 | 做什麼 |
| --- | --- | --- |
| `Media` | renderer，有事做的元素一條，最多 128 條 | 讀資料（可以停下來等網路）、拆檔案、解碼，解好的先放著。暫停中、前面夠了、播完時收掉（已決定的事項第 16 條）。沒有人聽得到的（輸出沒有位置）在播的時候留著，由它算時間 |
| `AudioDeviceThread` | renderer，整個一條，有人要播時才建 | 讀聲音的通道，Browser 要時當場從解好的 PCM 拿一段給它。不碰 main thread，JS 卡住時照樣答 |
| `AudioOutputDevice` | Browser，整個一條，有人要播時才建 | 時間到了就向每條 stream 要 PCM、轉取樣率、混音，寫進給系統的 ring |
| `AudioIOThread` | Browser，整個一條，同時建 | 檢查 renderer 答的，放到那條 stream |
| `AudioDeviceListener` | Browser，只有 Windows，裝置開著時一條 | 每秒問一次預設的裝置換了沒有，換了就重開（已決定的事項第 12 條）；一般的優先權 |
| 系統的 callback | Browser，`cpal` 或系統建的 | 只從 ring 複製出去，不拿鎖、不配置記憶體 |

Windows 和 macOS 上，`Media` 以外的這幾條都提高優先權，拿不到就記一筆、照一般的播（已決定的事項第 6 條）。所以它們只做很短的事：解碼留在 `Media`，讀聲音的通道不能用讀別的訊息的那條 IO thread（`Chrome_IOThread`、`Chrome_ChildIOThread`）。

renderer 的聲音的 thread 只等 Browser 來要，所以讀通道和答是同一條。Browser 的分成兩條：混音的要準時醒來，而 `ipc` 的迴圈只能等訊息，不能等到某個時間。合成一條要改三個平台的 `ipc`，只省下整個 Browser 的一條 thread。

### 一個檔案從頭到尾

1. 元素跑 HTML 的 resource selection：`src`，或依序試 `<source>`；`canPlayType` 說不行的 `<source>` 跳過。
2. main thread 照現有的路發請求（destination 是 `audio`），回應的開頭到了之後，把 body 的 data pipe 交給 `Media` thread：之後的位元組不經過 main thread。
3. `Media` thread 認出格式（看內容，不看 `Content-Type`）、讀出長度和取樣率，回報 main thread：`loadedmetadata`、`duration`。
4. 解出來的 PCM 留在 renderer。Browser 快要用到時要下一段（40 ms），聲音的 thread 馬上給。
5. Browser 混音、交給系統。要的時候順便說「這一段會在什麼時間出喇叭」。
6. renderer 知道那一段是媒體的哪裡，換算成媒體的時間，main thread 讀 `currentTime` 時照它推算。
7. 最後一個 frame 真的出了喇叭，才是播完（`ended`）。`loop` 時不會播完：讀到結尾就接著讀開頭（已決定的事項第 26 條）。

### 元素（`dom`、`dom_api`）

- 演算法照 HTML 的「Media elements」一步一步寫，非同步的步驟用現有的 element task（media element 自己的 task source）；「等 script 做完」的步驟是一個 microtask，和 `<img>` 的一樣。
- **元素拿著它的 player**（`dom` 的 `MediaPlayer`，一個介面）：選好來源之後經過 `LoadSink::create_media_player` 向 `renderer` 要，之後元素直接叫它播、停、換音量，它的事件由 `renderer` 排回 main thread。`dom` 因此不依賴 `media`。
- **不讓它被回收**：在播、在載入、擋著 `load` 事件的元素掛在 `ExecutionContext` 上，排著的事件自己拿著元素（和進行中的 `XMLHttpRequest`、`WebSocket` 同一種做法；Blink 的 `HTMLMediaElement::HasPendingActivity`）。
- 離開文件時暫停（規範：下一個穩定狀態還沒放回去的話）；文件不在了時 player 丟掉、請求取消、stream 關掉。
- 官方的播放位置在一次 script 執行裡不變（規範的 official playback position）：第一次讀時問 player，下一個 microtask 之後才再問，沒有人讀就不用問。
- `timeupdate` 每 250 ms 一次、`progress` 每 350 ms 一次（Blink 的）。
- 解碼時的 panic 接住，當成 `MEDIA_ERR_DECODE`：壞的檔案不讓整個 renderer 結束。

### 抓資料

- **第一個請求不帶 `Range`**，拖到還沒下載的地方時才帶。HTML 的規範兩種都可以。Chromium 一律帶 `Range: bytes=0-`，但是它的 HTTP cache 存得了部分的內容，machopo 的不行：帶 `Range` 的請求完全不進 HTTP cache，`new Audio("ding.wav")` 每次都會重新下載（已決定的事項第 17 條）。
- **媒體的請求都請 server 不要壓縮**（`Accept-Encoding: identity`，`net` 照 destination 送）：壓縮過的 `Content-Length` 不是檔案的長度，算不出總長度。
- **快取**：每個 player 留著已經下載的位元組。25 MiB 以下的檔案整個留著（重播、`loop`、往回拖不用再抓），更大的留播放位置前後各 2 MiB；一個 renderer 合計 128 MiB（已決定的事項第 20 條）。`buffered` 從它算。
- **夠了就停**：`preload="metadata"`、暫停中、或前面留夠了（2 MiB）時不再讀 body。HTTP/1 的一個 server 同時最多 6 個請求，body 沒讀完的一直佔著一個，所以六個暫停的 `<audio>` 會讓那個 server 的其他請求全部等著：沒播過的馬上取消請求，播了再暫停的 15 秒後取消，要用時再用 `Range` 接下去（Chromium 的 `cancel_on_defer`）；播放中的讓連線開著（已決定的事項第 21 條）。取消過的，剩一半時才再要；server 沒有說它支援 `Range` 時不取消。
- **斷掉了就接下去**：server 會自己斷開很久沒讀的連線（Apache 和 nginx 預設都是 60 秒）。所以播放中每讀掉 256 KiB 就再拿一點，不等到剩一半；還是斷了的話，從斷掉的地方用 `Range` 再要。每一次都要多拿到至少一個位元組，不然就是網路錯誤，不會一直要。
- **要讀的地方前面還沒來時**：差 256 KiB 以內就等，更遠的才另外要。2 MiB 以下的檔案、這台電腦裡的（`blob:`、`data:`、`file:`）和不支援 `Range` 的都是等，所以短的音效一定只有一個請求，進得了 HTTP cache。
- **接下去的要是同一個檔案**：總長度、`ETag` 或 `Last-Modified` 變了就當成網路錯誤，不把兩個檔案接在一起。
- `blob:`、`data:`、`file:` 走同一條路。

### 拆檔案和解碼（`media`）

- 拆檔案的自己去讀。資料還沒下載到時，讀的人在 `Media` thread 上停下來等，拖曳、換 `src` 或關掉時叫醒它、讓它回錯誤。Chromium 的 FFmpeg demuxer 也是這樣（`BlockingUrlProtocol`）。
- 解碼器的介面：給一包壓縮的資料和時間，拿回 PCM。Symphonia 是一種實作，F 的 FFmpeg 是另一種；拆檔案的和解碼的分開，同一個容器裡的聲音可以換解碼器。
- WAV、FLAC、Ogg 由 Symphonia 拆，MP3、AAC（ADTS）、MP4、WebM 自己拆（已決定的事項第 32 條）。Symphonia 只打開要用的格式（`mp3`、`wav`、`pcm`、`flac`、`ogg`、`vorbis`）；`canPlayType` 的表和打開的格式在同一個 crate，測試核對兩者。
- **ID3v2（MP3 開頭的標題和封面）自己跳過**，不打開 Symphonia 的：裡面的東西用不到，給它讀的話圖片整張留在記憶體，也多一個讀不可信資料的地方。
- **不跟 Symphonia 說來源能跳著讀**：能的話它一打開就先去檔案的最後找標題，多一個請求。例外是 FLAC 和 Ogg，來源能跳、也知道多長時：這兩種拖曳時要在檔案裡找，而且 Ogg 的長度寫在最後一頁，不去讀就不知道。
- **沒寫長度的 MP3 和 `.aac`**：照開頭幾個 frame 的平均大小猜（MP3 看 16 個，`.aac` 看 128 個），讀到最後改成真的。
- **MP4 和 WebM 照檔案說的丟掉開頭和結尾**（edit list、`CodecDelay`、`DiscardPadding`），edit 有好幾段時照順序播。檔案寫的時間和接著算的差不到 50 ms 時接著上一包：錄音的時間會跳動，照著它會補進靜音。
- **FFmpeg 的解碼器，跳的時候重開一個**（約 0.09 ms）：它自己的清除會留下 HE-AAC 上半部的聲音。
- **Symphonia 的 panic 在呼叫它的地方接住**，當成檔案壞掉；和 `raster` 的圖片一樣。
- 聲道不在這裡混：檔案有幾個就交出幾個（最多 8 個），由 Browser 配合裝置（已決定的事項第 10 條）。

### 聲音輸出（`protocol`、`audio`）

**Browser 要了才給，走聲音自己的通道**（已決定的事項第 6 條）。那是 Browser 和 renderer 之間的第二條通道，renderer 第一次要出聲時才開。上面的訊息（`protocol::audio`，都帶 stream 的編號，照邊界的規則寫）：

- renderer → Browser：開（取樣率、幾個聲道）、播、停、清掉（拖曳：連 Browser 手上還沒播的一起丟掉）、音量、答（第幾段、PCM、是不是最後一段）、關。
- Browser → renderer：
  - 要：第幾段、幾個 frame。
  - 出聲：第幾個 frame 在什麼時候出喇叭（`ipc::TimeTicks`）。開始時說一次，之後照取樣率推算，差超過 5 ms 才再說。原本打算放在「要」裡面；改成分開，因為要的時候還不知道那一段會不會斷音，而且從暫停或斷音恢復時不一定正好有一段要。
  - 停了：停在第幾個 frame、什麼時候，和為什麼（暫停、斷音、播完）。
  - 沒有名額、有名額了（第 7 條）。
- 「出聲」和「停了」都帶著**清掉過幾次**，frame 從最後那一次算起。拖曳的那一刻，Browser 說的舊的事可能還在路上：沒有這個數字，剛好播完時往回拖，分不出「播完」是拖之前的還是之後的。
- 原本有「這條 stream 不能用了」，拿掉了：太多條時是沒有名額，沒有裝置時用假的，通道斷了 renderer 自己知道，沒有剩下的情況。

做法：

- **一次提前一段**：Browser 手上有一段在播，同時要下一段。一段 40 ms，是 stream 的設定，不寫死；之後的 Web Audio 用短的。
- **PCM 直接放在答的訊息裡**，f32、交錯，取樣率和聲道數是檔案的。48 kHz 雙聲道的一段是 15 KiB，5.1 的是 45 KiB，不用共用記憶體：一塊最小 64 KiB，還要借和還。
- **拖曳、改速度不用另外做**：還沒播的都在 renderer，下一次要的時候照新的位置和速度給。
- **取樣率和聲道都在 Browser 配合裝置**，換裝置時 renderer 不用知道。先混成雙聲道、再轉取樣率，所以 5.1 的不會多花三倍。裝置有更多聲道時，現在只有左右兩個有聲音。
- **混音在 `AudioOutputDevice` thread**，不在系統的 callback 裡：要向 renderer 要，還要拿通道的鎖，callback 裡不能等。混好的放進 callback 前面一條短的 ring（`std` 的 atomic，不用 `unsafe`），留約 40 ms：電腦非常忙時，這條 thread 在 Linux 上晚過 18 ms，在 Windows 上提高優先權之後不到 5 ms（不提高的晚過 98 ms；`details.md` 的「原型量到的」）。以後的 Web Audio 再縮短。
- **照「組」混，一組一條輸出**，現在整個 machopo 是一組（已決定的事項第 8 條）。
- **暫停、音量在 Browser 生效**，不用等手上那一段播完：只剩已經混好的那約 40 ms 改不了。
- **來不及時淡出、放靜音**（直接停會有「啪」的一聲，WebKit 也是淡出），stream 的位置不前進，回報斷音（元素的 `waiting`）。晚到的那一段接著用，不丟。淡出是最後 5 ms，在那之內來了就再轉大聲，不算斷音。暫停、拖曳、關掉也一樣淡出，再出聲時淡入；新開的 stream 不淡入，短的音效可能一開頭就是它的全部。
- **沒有裝置，或裝置開不起來**：換成假的裝置，網頁的時間照樣走；每秒再試一次，有裝置了再換回來。
- **callback 一次拿走的照時間慢慢補，不一次補滿**：有的裝置一次拿 170 ms，renderer 手上只有 40 到 80 ms，一次混完它來不及答。同樣的理由，混 20 ms 就先停 2 ms。
- 沒有 stream 在播了 5 秒之後停掉裝置（和 Chromium 一樣），不佔著音效、不耗電。

**`cpal` 的用法**（`details.md` 的「`cpal` 的原始碼」）：

- 一律用裝置現在的格式開。`cpal` 在 macOS 上開輸出時會把**硬體**設成你要的格式和取樣率，要別的取樣率會影響其他正在播的程式。
- Linux 打開 `pulseaudio` 的 feature，連不上時用 ALSA。連上過的，斷線之後只等伺服器回來，不退到 ALSA：ALSA 可能就是硬體，佔住了伺服器反而拿不到。
- 裝置壞了由我們重開：`cpal` 說壞了（Windows 換裝置、Linux 伺服器斷線），或 5 秒沒有 callback（睡眠時它什麼都不說）。macOS 和 Linux 換預設的裝置時系統自己會改接，不用重開。
- 時間用 callback 給的「還要多久出喇叭」加上當下的 `TimeTicks`，不直接用 `cpal` 的時刻：它在每個平台用的時鐘不一樣，macOS 上還會多算一個 buffer 和 safety offset。

### 什麼時候可以出聲

照 Chromium 桌面版的預設，不做 Media Engagement：

- 這個 frame 或它的祖先被使用者操作過（sticky activation）才可以，否則 `play()` 以 `NotAllowedError` 失敗、`autoplay` 不動作；操作過之後不會補播。
- 之前的網頁被操作過、又由同一個網站的網頁帶到這裡，也算（已決定的事項第 18 條）。前後兩頁不一定在同一個 renderer，所以由 Browser 記著每個 frame 有沒有被操作過，commit 時告訴新的文件，也複製給有它的 proxy 的 renderer：祖先可能在別的 process。
- 剛由使用者的操作開出來的視窗，`play()` 可以（看開它的那一頁當下的 transient activation），`autoplay` 不行。
- 祖先的只有 Permissions Policy 的 `autoplay` 允許時才算（`site` 的清單加這個 feature，預設 `self`）；`sandbox` 沒有放行自動的功能時不行。
- `--autoplay-policy=no-user-gesture-required`（Chromium 的同名選項）：WPT 和自動化用。

### 控制列

user agent 的 shadow tree（Blink 的 `MediaControlsImpl`），由一般的控制項組成：播放和靜音是 `<button>`，進度和音量是 `<input type=range>`（已決定的事項第 29 條），「⋮」是 `<select>`。和文字欄位、滑桿的 shadow tree 放在一起、同樣的時機建。內容和樣子：已決定的事項第 30 條。

- **單向**：元素變了（要發事件時）整條重新對一次，只改不一樣的；使用者做的事走一般控制項的路，最後才變成元素的動作（播放、跳、改音量），再從元素回來。控制列自己不記任何狀態。
- **樣子在 UA stylesheet**（圖示的形狀和滑桿填到哪裡由程式給），用 Chrome 的 part 的名稱（`::-webkit-media-controls-play-button` 等），網頁改得了的和 Chrome 一樣。
- **放不放得下**照元素的寬度算，寬度由內部的 resize observer 說，和 `<img sizes=auto>` 的同一種（不呼叫 script）。
- **使用者在控制列上的按下、點擊、按鍵不讓頁面看到**（Blink 的 `KeepEventInNode`）；`input`、滑鼠移過、控制列的空白處看得到，和 Chrome 一樣。

### 安全和邊界

- **每個請求照現有的檢查走**：CSP 的 `media-src`、Mixed Content（`<audio>` 是可以升級成 `https:` 的一類）、CORP、COEP、`crossorigin`、`referrerpolicy`、`Sec-Fetch-Dest: audio`。
- **ORB**：`Content-Type` 是 `audio/*` 或 `video/*` 的不檢查，從中間要也一樣。其他的（沒有標、標成 `application/octet-stream` 之類），從中間開始的 `206` 要擋：照 Chromium 的 `PerFactoryState`，記住「開頭看過、是聲音或影像」的 URL，同一個文件之後從中間要它才放行，最多記 1024 個（已決定的事項第 27 條）。
- **網頁不能在 `no-cors` 的請求加 `Range`**：renderer 照規範拿掉（已經有了）。Browser 不另外檢查（已決定的事項第 15 條），別的網站的內容由 ORB 擋。
- **不混兩個網站的資料**：接下去的請求被轉到別的 origin 時當成錯誤，不把別的網站的位元組接在自己的後面。
- **Browser 收到的 PCM 只是數字**：訊息的長度從型別算得出來，PCM 的長度和要的 frame 的數量要相符，不是有限值的當 0，取樣率、聲道數不在範圍裡的是壞訊息。
- **每個 renderer 的額度**進 `RendererBudget`：同時在播的 stream 最多 64 條，整個瀏覽器合計 256 條；超過的靜音、時間照走，有空位時再出聲（已決定的事項第 7 條），renderer 不結束。混音的時間跟著數量走，所以它也守著那條 thread。沒有要就送來的 PCM、編號或長度不對的是壞訊息，所以每條 stream 在 Browser 最多兩段；開著的（含暫停的）每個 renderer 最多 128 條。
- **`audio` 不 panic**：它收 renderer 給的東西，和 `browser` 一樣打開 clippy 的 `unwrap_used` 那幾條，`sanity.py` 列為 Browser 這一側；`media` 列為 renderer 這一側。
- **跟著主人**：stream 屬於開它的文件，renderer 或文件不在了就關掉。

### 和 F 的接口

F（[RFC 0259](../0259-ffmpeg-decoders/README.md)）的 `media_ffmpeg` 只做「一包壓縮的資料進去、PCM 出來」（影像是畫面），不依賴 `media`；`media` 的 `FfmpegDecoder` 把它包成自己的解碼器，解 AAC 和 Opus。影像和硬體的解碼器介面由 V 加。F 帶進來的 `libswresample` 沒有用：Browser 這一側的轉換要在 Browser 裡，而 FFmpeg 不進 Browser（RFC 0258 第 5 條）。

### 測試

- **`media`**：每種格式的小檔案解出來的 PCM，和 `ffmpeg` 事先解好的比；壞掉的、截斷的檔案不 panic；資料慢慢來、一次一個位元組、中途取消；拖到每一種位置。
- **`audio`**：混音、每一種聲道數混成雙聲道、轉取樣率、暫停、拖曳、答得太晚和不答、換裝置，都用假的裝置和手動往前走的時鐘，不等真的時間。
- **元素**：事件的順序和狀態用 `dom_api` 的測試；整條路（元素到假的裝置收到的 PCM）用 `browser` 的整合測試，多 process 的也跑。
- **邊界**：`bad_messages` 加上每一種新的壞訊息；額度的壓力測試；`net` 的 ORB。
- **WPT**：`html/semantics/embedded-content/media-elements` 裡用到 `<audio>` 的檔案，加上 `content-security-policy/media-src`、`mixed-content`、`fetch/metadata`、`mimesniff/media` 裡相關的（`details.md` 的「WPT」）。
- **手動**：真的出聲、換裝置、拔耳機、睡眠再醒來，三個平台各一次（`docs/test-gaps.md`）。
- 情境和 `about:demo`：控制列、播放、拖曳。
- 不排 Speedometer：沒有媒體元素的頁面不經過任何新的程式。

### 分階段

五段，各自 merge，結果在 `progress.md`：

1. **聲音輸出**：先做兩個不合併的原型（`cpal` 能不能用、「要了才給」來不來得及，量到的在 `details.md`），再做通道、`audio` crate、混音、假的裝置、時鐘。
2. **播得出來**：`media` crate，MP3 和 WAV；元素的狀態、事件、`play()`、`pause()`、音量；抓資料連同全部的安全檢查；autoplay 的規則。
3. **拖曳和更多格式**：自己拆 MP3、快取、停下來和接下去、ORB、`seekable`、無縫的 `loop`；FLAC、Ogg Vorbis。
4. **控制列和速度**：能用滑鼠拖的滑桿、`playbackRate`、`preservesPitch`、`controls`。
5. **AAC、Opus**：接上 F，自己拆 MP4、WebM 和 `.aac`。

## 缺點

- **Browser 多了會碰系統音效程式的依賴**：它當掉會帶走整個瀏覽器（RFC 0258 第 6 條已經接受的代價）。
- **`cpal` 的 PulseAudio 後端很新**（2026-06），也沒有找到瀏覽器在用它。所以先用原型在三個平台上試過，也包在自己的介面後面。Windows 上拔掉裝置之後開不起來（第 12 條），是原型之後才碰到的。
- **Linux 多一個建置的依賴**：ALSA 的開發套件（`libasound2-dev`），CI 和每台 Linux 開發機都要裝。
- **多三個 crate，每個在播的元素多一條 thread**。
- **MP3、`.aac`、MP4、WebM 的拆解要自己維護**：少見的檔案要慢慢補（還不能播的在 `docs/limitations.md`）。
- **Symphonia 釘在上游還沒發行的 commit**（第 28 條）。
- **renderer 要準時答**：晚了 40 ms 就斷音。先送 0.5 秒過去的話，電腦再忙也不會。
- **有聲音的 renderer 多一條通道、一條 thread**，每秒被叫醒 25 次；Browser 多兩條 thread，有聲音時才有。
- **第一個請求不帶 `Range`**，和 Chrome 送的不一樣；有的 server 可能對兩者的回應不同。HTTP cache 存得了部分的內容之後改成和 Chrome 一樣。

## 理由和其他做法

完整的比較在 `details.md`。

- **`cubeb`**（Firefox 的）、**自己接三個平台的 API**（Chromium 的）：第 1 條。
- **renderer 先送約 0.5 秒過去、整個播放流程放進別的 process**（WebKit 的 `<audio>`）、**直接叫醒對方的 socket**（Chromium 的）：第 6 條。
- **renderer 照裝置的取樣率送**（Chromium 的做法）：少一次 Browser 裡的計算，但是換裝置時要通知 renderer。
- **renderer 自己把每個元素先混好再送**（Chromium 的 `AudioRendererMixer`）：stream 少，但是要在 renderer 裡再做一次混音。同時播很多個 `<audio>` 的頁面少見。
- **`ipc` 加一條反方向的 data pipe**（renderer 寫、Browser 讀）：它是先送過去的那一種，拖曳時要另外標出新舊的分界，還要改核心、它的證明和 fuzzer。
- **把 `Media` thread 換成共用的一組**：讀資料時會停下來等網路，幾個慢的檔案就會佔滿，讓其他元素也播不了。
- **不做**：路線圖的其他幾份都要用它。

## 先例

`details.md` 的「Chromium 怎麼做」。照做的：player 和元素分開、拆檔案的 thread 停下來等資料、資料快取前後各留一段、停下來時取消請求、ORB 記住媒體的 URL、autoplay 的規則、控制列用 shadow tree。聲音由播放的那一邊來要，三家都是（`details.md` 的「三家怎麼把聲音交過去」）。不照做的：PCM 和通知都走 `ipc` 的通道，不用共用記憶體加 `SyncSocket`、取樣率在 Browser 轉、第一個請求不帶 `Range`、沒有獨立的 audio process（RFC 0258 第 6 條）。

## 已決定的事項

2026-12-22 確認：

1. **聲音輸出用 `cpal`，原型沒過再換**（RFC 0258 第 6 條選了它，那時只讀過文件；這次讀了原始碼）。它包在 `audio` crate 自己的介面後面，某個平台的原型沒過時只換那個平台的後端，renderer、訊息和混音不動。原型看四件事：macOS 上不改到裝置的設定、回報的時間穩（第 3 條）、換裝置和睡眠之後接得回來、Linux 上和其他程式同時出聲不衝突。三個平台都過了（`details.md` 的「原型量到的」）。
   - 為什麼：純 Rust 的 API，三個平台底層用的和 Chromium 一樣（macOS 的 Audio Unit、Windows 的 WASAPI、Linux 的 PulseAudio 和 ALSA），每次 callback 都說這一段什麼時候出喇叭，還在積極維護。machopo 只要播放，不要錄音和極低的延遲。
   - 不選 `cubeb`：它是 Firefox 在用的，為影音對時設計，最可靠；但是帶 C++，每台開發機和 CI 都要裝 CMake，build script 裡還會另外跑一次 Cargo。要換掉 `cpal` 時先考慮它。
   - 不選自己寫（Chromium 的做法）：Chromium 光是輸出，macOS 一份約 700 行、Windows 約 1,600 行，要多一個能用 `unsafe` 的 crate 和它的安全論證，三個平台的裝置問題都要自己踩過。
2. **範圍和分五段照這份寫的**：目標和「不在範圍內」在「動機」，五段在「分階段」。每段各自能 merge，只有第 5 段要等 F。代價是第 1 段做完時網頁上看不到差別。其他的設計在每一段開始時定。
3. **播放時間要在 20 ms 以內，連續播 30 分鐘不越差越多**：原本兩個都是原型的條件，第 4 條把 20 ms 以內移到 `<video>` 之前。內建喇叭和有線的；藍牙只記下來，它的延遲看耳機自己報多少。怎麼量在 `details.md` 的「播放時間要多準」。
   - 為什麼：20 ms 大約是 24 fps 的半個畫面，和 Chromium 選影片畫面時容許的誤差（半個畫面，最少 16.7 ms）同一個量級，聲音時鐘的誤差還會加在那上面。
   - 不選 40 ms（一整個畫面）：比較容易過，加上選畫面的誤差之後可能看得出來。
   - 不選只看穩不穩：不用錄音，但是做到 `<video>` 才發現不準時要回頭換後端。
4. **喇叭的延遲先不補，`<video>` 開始之前量清楚，再用一個做法處理三個平台**（量到的在 `details.md` 的「原型量到的」）。
   - 為什麼：只有聲音時沒有畫面可以對，差一、二十 ms 看不出來。決定時知道的也不夠：macOS 有一項 `cpal` 漏算的（`stream latency`，內建喇叭 11.6 ms），Windows 和 Linux 沒有找到漏算的，三個平台的喇叭實際晚多少都還沒有量。之後都量到了：Linux 的內建喇叭約 2 到 3 ms；macOS 的 12.2 ms，補上漏算的那一項剩 0.6 ms；Windows 看裝置，DELL 螢幕的耳機孔約 5 到 12 ms，Realtek 的耳機孔約 32 到 39 ms。
   - 不選先補 macOS 的：做法還沒看過，等另外兩個平台量完可能要重做。
   - 不選一直不管：決定時估計 macOS 多半超過 20 ms。量到的是 12.2 ms，在範圍裡，但是照系統給的數字補就幾乎沒有誤差。
   - 代價：這段期間 `currentTime` 和 `ended` 會比聽到的早，這台 MacBook Air 的內建喇叭上約 12 ms。播完停掉裝置時要多等一下，免得最後一點聲音被切掉【推論】。
   - 不在這條裡、第 1 段就要做的：換裝置時重開（Windows）、指定 buffer（Linux）、不用第一個 callback 說的時間。這些不做會差很多。
5. **取樣率在 Browser 轉一次，轉的程式自己寫**（2026-12-22）。
   - 為什麼在 Browser：換到別的取樣率的裝置時 renderer 不用知道，只轉一次。不選在 renderer 轉（Chromium 平常這樣，裝置換了再由 audio service 轉一次）：要把裝置的取樣率告訴網頁那一側，換裝置時還要再轉一次或通知它。代價是 CPU 算在 Browser，而且要限制 renderer 給的取樣率的範圍。
   - 為什麼自己寫：Browser 裡少一份別人的 `unsafe`，不加依賴，演算法不大（Chromium 的 `SincResampler` 那一種：64 點的 sinc，兩格之間拉直線），用純音就驗得出來。44.1 轉 48 kHz、雙聲道的試寫（256 格）：一條佔一個核心的 0.13%，18 kHz 以下音量不變，雜訊在訊號以下 105 dB；Chromium 的 32 格在 15 kHz 是 74 dB。
   - 不選 `rubato` 5.1.1：128 點的是 0.27%、126 dB 以上，多 7 個依賴，裡面有 SIMD 的 `unsafe`。音質兩個都夠。
   - 做好之後量的：8 到 192 kHz 的八種來源轉成 48、44.1、16 kHz，強度差不到 0.05 dB，多出來的都低於 −95 dB。
6. **PCM 由 Browser 來要，走聲音自己的第二條通道，一段 40 ms；聲音的 thread 在 Windows 和 macOS 上提高優先權，Linux 等 Web Audio 再做**（2026-12-22；優先權 2026-12-23 改的）。
   - 原本打算由 renderer 先送約 0.5 秒過去，走現有的通道和共用記憶體。它播得對，也最不怕電腦忙；改掉是因為要一次做乾淨：還沒播的聲音會分在兩邊，拖曳要清空、分辨新舊，改速度要重做，Web Audio 還要另外一套。
   - 為什麼來要：喇叭才知道什麼時候需要聲音。還沒播的都在 renderer，`<audio>`、`<video>`、Web Audio 用同一套，只差一段多長。Chromium、Firefox 的兩種聲音和 WebKit 的 Web Audio 都是由播放的那一邊來要。
   - 為什麼第二條通道：現在只有一條，聲音的通知會排在大的下載後面。原型裡電腦非常忙時，共用的那一條連 40 ms 一段都有來不及的，第二條沒有。Chromium 和 Firefox 的聲音也有自己的連線。
   - 為什麼 40 ms：Linux 上最忙的時候最慢 17 ms，還有一倍的餘裕，不用高優先權。Chromium 放音樂時是 20 ms 左右，它有高優先權的 thread。
   - 為什麼 Windows 和 macOS 要提高優先權：原本三個平台都要等 Web Audio，那時只在 Linux 上量過。Windows 上忙的 thread 是核心的三倍時，5 次裡有 4 次來不及（26% 到 50% 的段）；macOS 上忙的 thread 剛好和核心一樣多時都來得及，但是最慢的到 39.8 ms，編譯程式時就是這樣。提高之後最慢 3.4 ms（Windows）和 0.11 ms（macOS），兩個都不用權限。Chromium 和 Firefox 一般的播放也提高，兩邊的 thread 都是（`details.md` 的「三家怎麼把聲音交過去」）。
   - 提高哪些：Browser 混音的和讀聲音的通道的、renderer 的聲音的 thread（原型裡讀和答是兩條，做的時候合成一條）。只提高要和答的不夠，Linux 上量過。Windows 上再打開 `cpal` 的 `realtime`，它的 callback 預設是一般的優先權。
   - 用什麼提高（2026-12-23）：我們自己寫，放在 `ipc::platform`（`raise_thread_for_audio`），照原型量過的設：macOS 是 `THREAD_TIME_CONSTRAINT_POLICY`（每 10 ms 用 1 ms、3 ms 內做完），Windows 是 `SetThreadPriority` 的 `TIME_CRITICAL`，Chromium 在 Windows 上也是這個。兩個平台合起來三處 `unsafe`。原本想用 Firefox 的 `audio_thread_priority`，看過它的程式之後不用：在 macOS 上它把期限設成一整段、要一半的 CPU，不是量過的那一種；在 Windows 上它要載入 `avrt.dll`、向系統登記成「Audio」，sandbox 裡的 renderer 不一定做得到。`cpal` 的 `realtime` 在 Windows 上還是帶著它，只給 `cpal` 的 callback 用。
   - Linux 為什麼等 Web Audio：40 ms 一段不需要，10 ms 的才需要。sandbox 裡的 renderer 不能自己提高，要由 Browser 請 `rtkit`；`rtkit` 對每個使用者有名額，會拒絕（原型碰到過），所以做了也不能靠它。那時先試 nice -11（10 ms 一段最忙時最慢 8.5 ms）：即時的要先替整個 process 設 CPU 時間的上限，超過時系統會結束那個 process。
   - 接起來之後在 Windows 和 macOS 上再量過（有 sandbox、用 `<audio>` 播 MP3，忙的 thread 是核心的一倍和三倍）：都來得及，sandbox 裡的 renderer 也提得上去（`progress.md`）。
   - 不選 Chromium 的 `SyncSocket`（兩邊的 thread 直接叫醒對方）：快不到 1 ms，要另外寫三個平台的原語和 `unsafe`。
   - 不選 WebKit 的 `<audio>` 的做法（下載、解碼、播放整個在 GPU process，只送播放和暫停過去）：machopo 沒有放得了解碼器的 process，不可信的檔案不能在 Browser 裡解。
   - 代價：第 1 段的工作變多；電腦非常忙時比先送 0.5 秒的容易斷音。拿不到高優先權時，Windows 上電腦非常忙就會斷音。
7. **同時在播的最多每個 renderer 64 條、整個瀏覽器 256 條，超過的靜音但時間照走，有空位時再出聲**（2026-12-23）。沒在播的元素不算。
   - 為什麼：擋住同時播幾千個的網頁，又不讓一般的網頁壞掉。一般的只有幾個，遊戲的音效可能十幾個。超過時和 Chromium 的輸出、Firefox 開不了輸出時一樣。
   - 為什麼還要合計的：只限每個 renderer 的話，塞很多不同網站的 iframe 就繞過了。
   - 不選讓 `play()` 失敗：很多網頁沒有處理。Chromium 只有一個 frame 超過 1,000 個播放器時才這樣。
   - 不選不設上限：Firefox 和 WebKit 讀到的檔案裡沒有找到數量的上限，但是 machopo 的混音是 Browser 的一條 thread。
   - 數字原本照轉取樣率的成本估（64 條一個核心的約 8%，256 條約 33%）。做好之後量（2026-12-23，Linux 的筆電）比估的多：44.1 kHz 的 256 條 52%，最貴的 192 kHz 的 256 條 80%，都沒有斷音；一個 renderer 的 64 條約是它的四分之一。先不調低：256 條要四個 renderer 都播滿才到得了，慢一半的電腦那時才會斷音。取樣率高的最多貴兩倍，所以也不照取樣率算名額。
8. **我們自己混好，整個 machopo 一條輸出；混音在自己的 thread，照「組」來做**（2026-12-23）。組現在只有一個，以後可以一個分頁或一個裝置一組，混音的程式不用重寫。
   - 為什麼：系統的 callback 只從 ring 拿，永遠不用等。一個 renderer 答得慢，只有它自己沒有聲音。
   - 不選在 callback 裡要、混：一條輸出時，等一個慢的 renderer 全部都會斷。
   - 不選每個聲音一條輸出、讓系統混（Chromium、Firefox）：聲音一多就很耗資源，`cpal` 的 PulseAudio 後端每條輸出還有自己的幾條 thread；每次播都要重新開輸出。它們因此可以在 callback 裡等，慢的只影響自己。
   - 不現在就做每個分頁一條輸出：對使用者最好，但是 `cpal` 不能改名字，Linux 的音量設定裡每一項都叫 `cpal-pulseaudio-` 加 process 的編號，分不出是哪個分頁。
   - 代價：Linux 上使用者在系統的音量設定裡只能調整個 machopo，不能分開調，也不能把某一個聲音接到別的裝置。Windows 照程式分組，本來就只有一項。多約 40 ms 的延遲，回報的時間會算進去。
9. **聲音輸出是自己的 crate `audio`，在 Browser 的 process 裡**（2026-12-23）。
   - 為什麼：和 `net`、`viz`、`indexed_db` 一樣；單獨用假的裝置測，不用編整個 `browser`；之後搬到自己的 process 時整個拿走。Firefox 也是自己的套件（`cubeb`、`audioipc2`），跑在主 process。
   - 不選放進 `browser`：之後要先拆出來。
   - 不現在就做自己的 process（Chromium 桌面版）：好處是音效程式當掉只有聲音斷，但是要做啟動、重啟和 sandbox。RFC 0258 第 6 條已經定了先在 Browser。
10. **PCM 是 f32，檔案有幾個聲道就送幾個（1 到 8），由 Browser 混成雙聲道播出**（2026-12-23）。
   - 原本打算在 renderer 先混，一律送雙聲道。改掉是因為配合裝置應該都在 Browser（和第 5 條的取樣率一樣）：之後要支援環繞的喇叭時只改 Browser，訊息和 renderer 不用動。混的程式一樣多，只是換地方寫。Chromium、Firefox 送的也是檔案的聲道數，太多時由播放的那一邊混。
   - 不選由 Browser 告訴 renderer 裝置有幾個聲道、在 renderer 混：換裝置時要通知它，還要把裝置的資訊給網頁那一側。
   - 代價：5.1 的檔案送三倍的資料。接環繞喇叭的人現在只有左右兩個有聲音（在 renderer 混也一樣）。
11. **沒有裝置、裝置開不起來、headless 時都用假的裝置：不出聲，網頁的時間照走；加 `--disable-audio-output`**（2026-12-23）。有裝置了再換回來。
   - 為什麼：網頁在哪裡跑都一樣，只差有沒有聲音；測試和 CI 不用喇叭，還可以檢查假的裝置收到的 PCM。沒有裝置時 Chromium 和 Firefox 的時間也照走。
   - `--disable-audio-output` 和 Chromium 的同名、同樣意思：有視窗、不想出聲的時候用。`--single-process` 不影響，看有沒有視窗。
   - 不選沒有裝置時回報錯誤：等聲音播完才往下走的網頁會卡住。
   - 先不加 `--mute-audio`（裝置照開，送靜音過去）：headless 本來就不出聲。Puppeteer 和 Playwright 在 headless 時會自己帶它，`machopo` 不認得的選項是錯誤；要讓它們直接啟動 `machopo` 時再加。
12. **Windows 上自己找出預設的裝置直接開，每秒看一次預設換了沒有**（2026-12-23）。其他平台照舊開 `cpal` 的預設裝置。
   - 為什麼：拔掉裝置之後聲音再也回不來。`cpal` 0.18.2 收到有裝置不見的通知時，把系統的 thread pool 的一條 thread 設成 STA，之後它開預設的裝置就一直失敗（用同一個錯誤重現過：把 thread pool 的 thread 設成 STA 之後就開不起來）。直接開那個裝置不經過那一段，`cpal` 也不會去登記通知。Chromium 也是開裝置本身，預設換了由系統通知它（`AudioDeviceListenerWin`）。
   - 不選 fork `cpal`：改的只有幾行，換裝置也由系統馬上通知，但是每次升級都要跟著維護。
   - 在另一條 thread 上問：問一次要 2 ms 左右，最慢 9 ms，而且是在等系統的另一個 process，混音的 thread 等不起。
   - 代價：換預設的裝置時最多晚約 1 秒；`cpal` 每問一次漏約 150 bytes（`docs/limitations.md` 的「平台和建置」）。
13. **播放流程整個放在新的 `media` crate**，`renderer` 只負責 thread 和接線（第 2 段，2026-12-23）。它不依賴 `dom` 和 `renderer`，和外面接的是介面：要資料、出聲音，之後加上畫面。
   - 為什麼：最容易出錯的是拖曳、快取、斷線接回，這樣不用頁面，給假的檔案和假的輸出就測得到；對壞檔案做 fuzz 只編這一塊；`<video>` 和 MSE 直接接上來。`webcrypto` 和 `canvas` 也是這樣分的。編譯時間不是理由：改一行重編測試，小的 crate 0.3 秒，`renderer` 1.8 秒。
   - 不選寫在 `renderer` 裡：介面少寫一點，但是不碰 DOM 只能靠自律。三家的元素和 player 之間都有一層介面，省不掉。
   - 不選分兩半（拆檔案和解碼在 `media`，流程和快取在 `renderer`；最像 Chromium）：Chromium 的快取放在 Blink，是因為直接用 Blink 的載入器；我們的資料從管道讀進來，player 只要能說「從第幾個位元組開始」。分兩半時，最容易錯的正好在難測的那一半。
   - 和 RFC 0261 不重疊：它做的是畫面交出去之後怎麼顯示。`media` 不認識 `compositor`，由 `renderer` 在中間接。兩邊說時間要用同一個時鐘（聲音用的是 `ipc::TimeTicks`），那份第 2 段定時鐘時要一起看。
14. **「拆」和「解」是 `media` 自己定的兩個介面，Symphonia 是其中一種實作；這份只定聲音的**（第 2 段，2026-12-23）。拆：給下一包、換位置。解：送一包、把解好的全部拿出來、拖曳時清掉，和 `media_ffmpeg` 的 `AudioDecoder` 一樣，直接回結果，不用 callback。
   - 為什麼：之後「拆」有三種（聲音檔、影片、MSE），「解」有兩種（Symphonia、FFmpeg），播放流程只看得到這兩個介面。Chromium 和 Firefox 也分成這兩個；Chromium 的 MP3、PCM、FLAC、Vorbis 就是 Symphonia 解的，也是包在自己的 `AudioDecoder` 後面（拆檔案還是 FFmpeg，換成 Symphonia 的還在做）。
   - 為什麼直接回：Chromium 和 Firefox 的解碼器可能在別的 thread 或 process，所以是非同步的；這裡的聲音都在播放流程自己的 thread 解。影片的解碼器由 V 另外定一個，硬體解碼才需要非同步。
   - 不選直接用 Symphonia 的介面：只有聲音時可行，也最省事（它讓別人加解碼器）。但是影片用不上：0.6.1 的 `VideoDecoder` 在實驗的開關後面，還沒有解一包的函式；一包不說是不是完整的畫面；MP4 的影像時間是錯的（RFC 0258 的 `details.md`）；它自己去讀，MSE 是推進來的。那時還是要自己定，聲音的流程也要跟著改。它 0.5 到 0.6 換過解碼器的介面，選這個時播放流程要跟著改。
   - 不選只有一個「檔案進去、PCM 出來」的介面：接 FFmpeg 和影片時要重做。
   - 代價：多一層薄的轉換，之後多一個影片的介面。
15. **`no-cors` 的請求帶 `Range` 時，Browser 不檢查 destination 是不是媒體的**（第 2 段，2026-12-23）。擋別的網站的內容靠 ORB：它看內容和網址，不看 renderer 說自己是什麼。
   - 原本打算當成壞訊息。改掉是因為擋不住：被攻破的 renderer 說自己是 `audio` 就過了。剩下的用處只有抓到我們自己漏拿掉 `Range`；之後有了 Service Worker，它轉送媒體的請求時 destination 是空的，還會誤殺。
   - 不選由 Browser 拿掉 `Range`：一樣擋不住，還會把我們自己的錯藏起來。
   - Chromium（`cors_url_loader_factory.cc`、`cors_url_loader.cc`）、Firefox（`HttpChannelParent.cpp`）、WebKit（`NetworkLoadChecker.cpp`、`NetworkConnectionToWebProcess.cpp`）讀到的檔案裡都沒有這項檢查；三家都在 renderer 那邊照規範拿掉。
16. **有事做的元素各一條 `Media` thread，用 `std::thread`；一個 renderer 最多 128 條，超過的排隊，按了播放的先做**（第 2 段，2026-12-23）。暫停中、前面留夠了、播完的元素把 thread 收掉，狀態留著，要用時再開。
   - 為什麼：Symphonia 自己去讀檔案，資料還沒到時那條 thread 就停在那裡，讀到一半放不了手。各一條時，慢的檔案只有自己等。只在等的空 thread 一條約 8 KiB、開一條約 15 到 30 微秒（Linux，16 到 256 條；真的解碼時多用多少還沒量）。
   - 為什麼 128：和一個 renderer 最多開幾條 stream 一樣，是能同時出聲的 64 條的兩倍。
   - 不選固定幾條共用（Firefox：讀和解碼各最多 4 條）或全部一條：慢的檔案佔住它，正在播的跟著斷。Chromium 解碼只用一條 `Media`，但是讀檔案另外排在可以等的共用 thread 上，一個檔案一份。
   - 不用 `rayon`、`threadpool`：thread 數固定，適合不用等的計算。不用 Tokio 的 `spawn_blocking`：底下也是一個工作一條；它的文件寫明長時間會等的工作要用專屬的 thread；已經開始的取消不了，也沒有先後順序。
   - 之後自己寫的拆檔案（MP4、MSE）可以做成資料不夠時先放手，那時再看要不要共用；第 14 條的介面不擋。
   - 代價：128 個一直在播的時候，第 129 個載入不了（Chromium 是一個 frame 1,000 個，超過就失敗）。
17. **第一個請求不帶 `Range`；HTTP cache 存部分的內容另外開一份 RFC，在 `<video>` 開始之前做，做好之後改成和 Chrome 一樣帶 `bytes=0-`**（第 2 段，2026-12-23）。媒體的請求都請 server 不要壓縮。
   - 為什麼：不帶的就是普通的下載，現在的 HTTP cache 直接能用，短的音效播第二次不用重新下載。長的檔案下載到一半取消時不存，要等部分的內容做好。
   - 代價：server 沒寫 `Accept-Ranges` 時，拖曳的那一次才知道它支不支援。試過的三個放音檔的網站（MDN、Wikimedia、Freesound）都有寫。
   - 不選現在就帶：machopo 的 HTTP cache 跳過帶 `Range` 的請求，每次播都重新下載。
   - 不選帶了再讓 HTTP cache 只認得 `bytes=0-`（Firefox）：部分的內容做好之後那條規則要拆掉。
   - 不在這份 RFC 裡做部分的內容（Chromium）：要接起不同時候下載的幾段，確認檔案沒有換過，處理同時的讀寫；全部網頁的請求都經過它，要自己測清楚。`<audio>` 沒有它也能播。
   - WebKit：Linux 版的第一個請求不帶，macOS 版由系統的播放器決定；HTTP cache 只認得範圍一模一樣的請求。
18. **autoplay 照 Chromium 桌面版的規則，同一個網站的網頁自己換頁之後，之前的操作也算；不做 Media Engagement**（第 2 段，2026-12-23）。
   - 換頁的條件照 `navigation_request.cc` 的 `ShouldPropagateUserActivation`：前後都是 `http:` 或 `https:`，host 或 registrable domain 一樣，而且是網頁發起的（在網址列打的不算）。Browser 記住，commit 時告訴新的文件；一路換下去一直算。
   - 為什麼：網頁照 Chrome 的行為寫，音樂網站點連結、下一頁自動播很常見。
   - 不選換頁就重來（Firefox：讀到的檔案裡沒有會延續的程式）：那種網頁要再點一次。不選每次播放都要剛操作過（WebKit：看 transient activation，擋不擋由嵌入的程式設定）：為 Chrome 寫的網頁壞得多。
   - 不做 Media Engagement：要長期記錄使用者在哪些網站聽聲音，沒有它最多是多點一下。
   - 靜音的 `<audio>` 一樣擋（Chromium；Firefox 會放行），靜音就放行的只有 `<video>`。
   - `--autoplay-policy=no-user-gesture-required` 把限制關掉，WPT 和自動化用（wptrunner 跑 Chrome 時也加這個）。
19. **假的裝置照真的時間走，不加快轉**（第 2 段，2026-12-23）。
   - 原本擔心 WPT 會慢。查過之後不會：相關目錄裡用到聲音的 100 個檔案（用 grep 找的），提到播完、循環或播放進度的 7 個看過，沒有一個要把 5 秒的檔案播完；循環的用不到 0.1 秒的檔案。
   - 不選快轉：聲音變快、網頁的 `setTimeout` 沒有，事件的先後會和真的不一樣。不選讓測試控制時間：要連網頁的時間一起控制。
   - Chromium 的 `FakeAudioWorker` 照真的時間走；Firefox 沒有輸出時用系統的時鐘；WebKit 沒有找到快轉。
20. **下載過的：25 MiB 以下的檔案整個留著，更大的留播放位置前後各 2 MiB；一個 renderer 合計 128 MiB**（第 3 段，2026-12-23）。合計滿了之後，新的檔案只留前後 2 MiB，已經留著的不動。
   - 為什麼：往回拖、重播、`loop` 時手上有就不用重新下載。25 MiB 是 320 kbps 的 11 分鐘、128 kbps 的 27 分鐘，一般的歌都在裡面；2 MiB 是 50 秒到 2 分鐘。兩個數字都是 Chromium 的。
   - 為什麼要合計的上限：Chromium 的檔案裡沒有找到，但是一頁有很多首歌、每首都播過時會一直長。128 MiB 大約是 16 首 8 MB 的歌。Firefox 的是 512 MB 或實體記憶體的 5%。
   - 不選一律只留前後一段：最省記憶體，但是重播和循環每次都要重新下載。
   - 不選大的存到磁碟（Firefox）：renderer 不能寫檔，要由 Browser 做；HTTP cache 存得了部分的內容之後（第 17 條）自然會在磁碟上，現在做等於做兩次。
   - 代價：很長的檔案往回拖超過 2 MiB 要重新下載；滿了之後不去擠掉別的 `<audio>` 留著的，所以先來的先佔。
21. **前面夠了時：播放中讓連線開著；沒播過的馬上取消請求；播了再暫停的 15 秒後取消**（第 3 段，2026-12-23）。之後用 `Range` 從斷掉的地方接下去。server 不支援 `Range` 時一直開著。
   - 為什麼：HTTP/1.1 對同一個 server 同時最多 6 個請求，停著的連線佔一個。第 2 段做完時，一頁有 6 個以上的長 `<audio>`，沒有人按播放也會擋住那個 server 的其他請求（量的結果在 `details.md` 的「拖曳、下載和 `loop`：量三家」）。
   - 15 秒和 Chromium 一樣：暫停一下馬上再播很常見，不用重新連線，也不丟掉已經送到這台電腦、還沒讀的資料。`preload="auto"` 沒播過的比 Chromium 早（它也是 15 秒）：頁面剛載入時最需要名額。
   - 開著的連線每讀掉 256 KiB 就補一次，取消過的才等到剩一半（做的時候定的）：都等到剩一半的話，128 kbps 的檔案要停 65 秒，Apache 和 nginx 預設停 60 秒就斷（量的結果在同一節）。
   - 不選夠了就取消、播放中也一樣（WebKit 的 Linux 版）：一小時的 podcast 大約 55 個請求，沒有換到什麼。
   - 不選一直開著：就是上面的問題。Firefox 只有預設的 `preload` 又沒播過時取消。
   - 代價：同時播 6 個長檔案、或剛暫停的 15 秒內合起來有 6 個時還是會擋住；取消過的檔案進不了 HTTP cache，下次開頁面要重新下載，要等它存得了部分的內容（第 17 條）；暫停很久、網址過期了時再播會出錯。
22. **接下去和拖曳時，向第一次轉過去之後的網址要；這次又被轉到別的 origin 就當成錯誤**（第 3 段，2026-12-23）。轉到同一個 origin 的別的網址可以，檔案的長度和 `ETag`（或 `Last-Modified`）要一樣。
   - 為什麼：不會把兩個網站的內容接成一個檔案；每次拖曳少一次轉址；每次轉到不同 CDN 的網站不受影響；ORB 記的也是轉過去之後的網址。Chromium 和 Firefox 都是這樣（量的結果在 `details.md` 的「拖曳、下載和 `loop`：量三家」）。
   - 不選向原本的網址要、轉到哪裡都接著播（WebKit 的 Linux 版）：前半和後半可以來自不同的網站。
   - 不選向原本的網址要、origin 不同就當成錯誤：每次轉到不同 CDN 的網站會壞掉。
   - 代價：轉過去的網址有期限、過期了時，拖曳會出錯；Chromium 和 Firefox 也是。
23. **MP3 自己拆（切成一個一個 frame、讀開頭的 Xing、VBRI、LAME），解碼還是用 Symphonia；拖曳時知道位置的找到準，不知道的用估的**（第 3 段，2026-12-23）。估的時候：變動位元率、有對照表（TOC）的用對照表，其他的照比例。WAV、FLAC、Ogg 用 Symphonia 的，本來就準。
   - 為什麼：MP3 的檔案沒有寫時間。固定位元率的照比例就準；變動位元率的照比例，10 分鐘的檔案最多差 153 秒，用對照表差幾秒（量的結果在 `details.md` 的「拖曳、下載和 `loop`：量三家」）。Symphonia 讀了對照表但是不用。
   - 每讀到大約一秒的聲音記下它在檔案的哪裡，一小時約 58 KB，最多 1 MB（18 小時，更長的隔一個丟一個）。從檔案開頭連續讀到的部分是準的。跳過去之後的那一段，時間從估的開始算：可能一直差幾秒，但是往回拖時，同一個時間還是同一個聲音。
   - 播到結尾時把時間對到總長。
   - 不選照比例算（Symphonia 現成的）：變動位元率的可能差兩分多鐘。
   - 不選一律找到準（Symphonia 的 `Accurate`）：拖到還沒下載的地方要先下載中間的全部。
   - 不選只用對照表估（Chromium）：主要的工作（自己拆）一樣要做，而且每次重新估，往回拖可能不是剛才的聲音。
   - 代價：約 400 行自己維護的程式，Symphonia 之後在拆 MP3 上修的錯不會自動拿到。要和 Symphonia 從頭拆的逐個 packet 比對，加上各種版本、截斷、改壞的檔案。
24. **知道總長度的檔案，server 不支援 `Range` 時也是哪裡都能拖（`seekable` 是全部），還沒下載到的就等**（第 3 段，2026-12-23）。往前拖時接著下載；往回拖到已經丟掉的部分時從頭要一次，讀到那個位置。
   - 為什麼：拖到哪裡就播哪裡，結果一定是對的。第一個請求不帶 `Range`（第 17 條），server 沒寫 `Accept-Ranges` 時要到拖曳那次才知道；那次收到 `200` 本來就要從頭讀到那個位置，這裡是同一套做法。
   - 不選只能拖到下載過的（Firefox）：會停在別的地方，`seekable` 還要跟著下載一直變。
   - 不選完全不能拖（Chromium，`seekable` 只有 0）：拖到哪裡都跳回開頭重播。
   - WebKit 的 Linux 版在 server 沒有明說不行時當成可以，收到 `200` 就當成錯誤。
   - 代價：很長的檔案要等中間的全部下載完，也多用流量。
25. **不知道總長度的（server 和檔案都沒說，例如直播）：`duration` 是 `Infinity`，`seekable` 是手上還留著的部分；下載完、知道真的長度時改過來，發出 `durationchange`**（第 3 段，2026-12-23）。檔案自己寫了總長度的照它的，和第 24 條一樣。
   - 收到的在 25 MiB 以內時全部留著，超過之後只留前後 2 MiB（第 20 條）：128 kbps 的電台，前 27 分鐘都能往回聽。
   - 超過之後只有自己拆的格式能往回：`Media` thread 記著留著的每一塊從第幾個 frame 開始，從那裡就讀得懂。FLAC、Ogg 和 WAV 開頭丟掉之後不能跳，`seekable` 是空的（做的時候定的）：電台多半是 MP3 或 AAC，不為它們另外做。
   - 為什麼：和 Firefox 一樣。直播裡還沒發生的時間等不到，不能像第 24 條那樣等。
   - 不選哪裡都能拖（Chromium，`seekable` 到 `Infinity`）：直播往前拖時聲音停住，等了 4 秒都沒有反應。
   - 不選完全不能拖：連剛剛聽過的都不能再聽。
   - server 說了多大、MP3 沒寫總長度的：先估一個，讀到結尾時改成真的。
   - 下載完時和一開始就知道多大的檔案說一樣的長度，MP3 沒寫的也是先估。前面有 2 MiB 就停下載（第 21 條）對這種檔案也算，所以長的要播到剩不到 2 MiB 才下載完；Firefox 對這種檔案不停，60 MB 也一次下載完。
26. **`loop` 無縫：讀到結尾時直接接著讀開頭，排進同一條隊伍**（第 3 段，2026-12-23）。事件和跳回開頭的一樣：`seeking`、`seeked`，沒有 `ended`。
   - 為什麼：連續的聲音（背景音樂、環境音）接回開頭時斷幾毫秒聽得出來，machopo 還沒有 Web Audio，網頁沒有別的辦法避開。接在 `Media` thread 上做，網頁的主執行緒再忙也不會斷。Firefox 是這樣（`media.seamless-looping`），量不到空隙。
   - 播到一半把 `loop` 拿掉時，丟掉已經接好的開頭；開頭已經不在手上的大檔案要提早重新要。
   - 不選播完再拖到 0 秒（Chromium、WebKit）：在很閒的本機上 Chromium 每次空 5.6 到 8.5 ms，主執行緒忙時會更長。
27. **ORB 每個文件各記各的「開頭看過、是聲音或影像」的網址，最多 1024 個，滿了丟掉最久沒用到的**（第 3 段，2026-12-23）。記的是轉過去之後的網址（第 22 條）的 32 位元組的指紋，一個文件最多 32 KB。
   - 為什麼：拖曳的請求一定是載入它的那個文件發的，不需要和別的頁面共用；文件不在了就一起清掉。Chromium 是這樣（`PerFactoryState`），但是沒有上限；紀錄在 Browser process，網頁可以一直加，網址最長 2 MB，所以存指紋、有上限。
   - 不選同一個網站的文件共用（Firefox）：要多一份共用的，沒有換到什麼。
   - 不選整個瀏覽器共用：一個網頁看過的，別的網頁也能從中間要；而且不知道什麼時候清。
   - 代價：一個文件有超過 1024 個別的網站的、沒有標成聲音的檔案時，最久沒用到的拖到還沒下載的地方會出錯。標成 `audio/*` 的本來就不檢查，不受影響。
28. **Symphonia 釘上游 `main` 的一個 commit（`a0fded45`，2026-12-05），有包含這些修正的發行版時改回去**（第 3 段，2026-12-23）。
   - 為什麼：最新的發行版 0.6.1（2026-08-13）解三個聲道以上的 Vorbis 是錯的，還有三個 MP3 解碼的錯、一個讓 Ogg 拖曳時無限迴圈的錯，`main` 都修好了。換上去時程式不用改，只有測試要調整。
   - 不選留在 0.6.1：那些錯要留到下一版，不知道什麼時候出。
   - 不選自己開 fork：可以只挑要的修正，也能修上游還沒修的（FLAC 往回拖，現在繞得過），但是要多維護一個 repo。Chromium 接近這種：發行的 0.6 加上自己的 6 個 patch，裡面沒有 Vorbis 聲道的那個修正。Firefox 和 WebKit 不用 Symphonia。
   - 代價：第一個直接依賴別人的 repo 的 git 依賴，用的是還沒發行的程式（比 0.6.1 多 15 個 commit）。
29. **`<input type=range>` 能用滑鼠拖，由左到右和由右到左都做；直的等 `writing-mode`**（第 4 段，2026-12-23）。點軌道時把手跳過去、可以接著拖；按在把手上不動，移動了才跟；拖到外面照樣跟到放開。細節和事件的順序照 Chrome。
   - 為什麼：控制列的進度和音量都用它（三家也是），原本只有鍵盤能動。拖曳本來就要算滑鼠在軌道的哪裡，每種方向一起算，不用之後回來改同一段。
   - 連同當時不對的：由右到左的藍色填錯邊、← → 相反。
   - 直的：原本也要做（Chromium、WebKit、Firefox 都有），動手時才發現 machopo 整個沒有 `writing-mode`（[RFC 0105](../0105-layout-coordinates-fragmentation/README.md) 留給另一份），直的滑桿不會出現。滑鼠的位置和方向鍵照每一種書寫方向算，用單元測試測，之後有 `writing-mode` 時只剩大小和畫法。
   - 不選只做由左到右：控制列夠用，但是由右到左的會往反方向跑。
   - 不做觸控：machopo 沒有觸控事件，要先做整套，另外算。
   - 不做 Firefox 有的「拖到一半按 Esc 回到原來的值」：Chromium 和 WebKit 都沒有。
30. **控制列照 Chrome 的樣子，連同「⋮」，裡面先只有播放速度**（第 4 段，2026-12-23）。300 × 54 的淺灰色圓角長條：播放、時間、進度、靜音、⋮；音量的滑桿在滑鼠移到喇叭時才滑出來；太窄時照 Chrome 的順序藏掉一些。
   - 為什麼：大小和 Chrome 一樣，網頁的版面不會跑掉。machopo 的右鍵沒有選單，「⋮」是使用者唯一能調速度的地方。
   - 選單用 `<select>` 現在的彈出選單，直接列出 0.25 到 2 倍的 8 種速度；Chrome 先經過「Playback speed」那一層，等有別的項目時再加。「下載」先不放。
   - 不選沒有「⋮」的：使用者調不了速度，之後加的時候整條的排法要再改。
   - 不選照 Firefox（深色，300 × 40，音量一直都在，速度在右鍵選單）：高度和 Chrome 不同，也調不了速度。
   - 不選自己設計：窄的時候藏什麼、停用和按下的樣子都要自己想，沒有東西可以對照。
31. **改速度不變調自己寫，照 Chromium 的 WSOLA；速度的範圍也照 Chrome**（第 4 段，2026-12-23）。`playbackRate` 是 0 或 0.0625 到 16，其他的丟 `NotSupportedError`，範圍裡都有聲音。`preservesPitch` 是 false 時直接重新取樣，和 Browser 轉取樣率用同一份程式。
   - 為什麼：跑在所有聲音共用的 thread 上，慢了會拖到別的聲音。照 Chromium 寫的雛形（187 行，沒有 `unsafe`）在開發機上，48 kHz 雙聲道用一個核心的 0.3% 到 0.6%，做 10 ms 的聲音最慢 0.27 ms；5.1 是 0.8% 到 1.9%，最慢 0.83 ms。
   - 比 Chromium 少一步：它找到接得最像的一塊之後，先和「原本會接下去的那一塊」混一次再疊上去。五種聲音、六種速度量過，有沒有那一步雜音差 1 dB 上下，有好有壞，所以不做。
   - 不選 `wsola` 0.3.0：約 6.5%，因為每個位置都比；速度只支援 0.25 到 4 倍。它接 440 Hz 的純音多半比較乾淨（雜音低 52 到 79 dB，雛形是 37 到 79 dB）；人聲和音樂做好之後聽過，正常（2026-12-24，Linux 和 macOS，見 `progress.md`）；沒有和它比著聽。
   - 不選 SoundTouch（Firefox 用的，關在沙箱裡）：C++，多一處 `unsafe`，LGPL。
   - Chrome 152 和 Firefox 162 量過：Chrome 在 0.0625 到 16 倍都有聲音，音調不變；Firefox 16 倍和 0.0625 倍時沒有聲音（原始碼是超過 8 倍或低於 1/8 倍就靜音）。WebKit 用系統的，不檢查範圍。
32. **MP4 和 WebM 自己拆**（第 5 段，2026-12-24）。解析的函式只吃位元組，不管資料是自己去拿的還是推進來的，`<video>`（V）和 MSE（S）之後用同一份；這一段只寫聲音要的部分。Ogg 裡的 Opus 用 Symphonia（量過，開頭、結尾和跳轉都對）；`.aac` 沒有目錄，和 MP3 是同一類，照自己拆 MP3 的做法。
   - 為什麼：開頭和結尾丟多少、跳到哪裡都能做準；目錄留著原本的位元組來查，檔案謊報大小時不會多要記憶體；之後不用重寫。代價是現在要寫的最多，少見的檔案要自己慢慢補。
   - 不選都用 Symphonia：MP4 不看 edit list（開頭多約 21 ms 靜音，`loop` 有縫）、影片的時間是錯的；WebM 跳到 10 秒會落在 14.975 秒，結尾要丟多少沒有交出來。上游都有人回報，還沒合併，要用就得自己維護一個 fork；MSE 的資料是推進來的，它不適合。
   - 不選 MP4 自己寫、WebM 用 Symphonia：一樣要 fork，WebM 到 MSE 時多半還要再寫一次。
   - 不選 FFmpeg 的 `libavformat`：用 C 解析不可信的檔案結構最容易出記憶體錯誤，MSE 還是要另寫。
   - 不選別的 crate：`re_mp4` 遇到壞檔案會一次要 3.7 GB 以上的記憶體，process 直接中止；`mp4parse` 不支援分段的 MP4；`matroska-demuxer` 打開檔案時要走完整個檔案。
   - 量法和三家的做法在 `details.md` 的「拆 MP4 和 WebM」。

## 待決定

無。

## 之後的可能

- 路線圖的 V、S：用這份的 player、時鐘、元素和拆 MP4、WebM 的程式。拆出來的時間夠不夠影像和 MSE 用，到時候看。
- Symphonia 有包含那些修正的發行版時，改回 crates.io 的版本（第 28 條）。
- 獨立的 audio process：`audio` crate 整個搬過去。
- **補喇叭的延遲，`<video>` 開始之前要做**（已決定的事項第 4 條）：三個平台都量過了（`details.md` 的「原型量到的」），要怎麼補還沒決定。2026-12-23 的看法：
  - macOS：每次開裝置時問 `stream latency`，加進去。系統給的數字是準的，Chromium 也加。
  - Linux：不補，沒有漏算的。
  - Windows：不補。Realtek 的耳機孔約晚 32 到 39 ms，超過第 3 條的 20 ms，但是系統沒有給數字；寫死一個值，在別的裝置（DELL 螢幕約 5 到 12 ms）上就補過頭。Chromium 和 Firefox 也沒有補。這一種裝置要記成已知的限制，並先查清楚聲音晚 40 ms 看不看得出來。
- Web Audio：同一條通道，一段縮短到約 10 ms，Linux 也提高優先權（已決定的事項第 6 條）。
- 環繞的喇叭：只改 `audio`，要先知道裝置的每個聲道是哪個喇叭。
- 分頁上的「正在出聲」、音量和靜音；Media Session；`setSinkId`（一個裝置一組）。
- 一個分頁一組、一條輸出，用分頁的標題當名字：要先能替 `cpal` 的輸出取名字。
- **HTTP cache 存部分的內容**（已決定的事項第 17 條）：[RFC 0263](../0263-partial-http-cache/README.md)，期限在它的第 7 條放寬成 `<video>` 做完之前。做好之後第一個請求改成帶 `Range: bytes=0-`。

# RFC 0260：`<audio>` 和播放流程

- 開始日期：2026-12-22
- 狀態：🚧 已排程：2026-12-22（已決定的事項第 1 到 4 條）
- 進度：`progress.md`
- 細節：`details.md`

## 摘要

[RFC 0258](../0258-media-roadmap/README.md) 路線圖的 A。網頁用 `<audio>` 和 `new Audio()` 播得出聲音檔：播放、暫停、拖曳、音量、速度、事件、控制列照 HTML 的規範。

renderer 抓資料、拆檔案、解碼（Symphonia：MP3、WAV、FLAC、Vorbis），把 PCM 經共用記憶體交給 Browser；Browser 一條輸出的 thread 把每個 renderer 的聲音混在一起，用 `cpal` 交給系統，並回報播到哪裡。`<video>` 之後用同一套播放流程和時鐘。AAC、Opus 在最後一段接上路線圖的 F（[RFC 0259](../0259-ffmpeg-decoders/README.md)，FFmpeg）。

## 動機

現況（`details.md` 的「machopo 的現況」）：

- `<audio>` 是沒有行為的 `HTMLElement`：沒有 `play()`、`canPlayType()`，也不藏起來，裡面的替代內容照樣顯示。
- 沒有解碼器、沒有聲音輸出，Browser 沒有任何碰音效裝置的程式。
- 播放、暫停、拖曳、對時這些流程影片全都要用（RFC 0258 第 7 條），先只用聲音做對。

目標：

1. `<audio src>`、`<source>`、`new Audio(url)` 播得了 MP3、WAV、FLAC、Ogg Vorbis，最後一段加上 AAC、Opus；三個平台。
2. `HTMLMediaElement` 的狀態、方法、屬性、事件的順序照規範；`currentTime` 對得上喇叭實際放出來的位置。
3. 拖得了，大的檔案不用先整個下載，也不整個留在記憶體。
4. 沒有音效裝置的機器（CI）測得到整條路。
5. 聲音不斷：main thread 忙的時候照樣播，分頁在背景時也是。
6. 播放流程不知道畫面和解碼器是誰的：`<video>`（路線圖的 V）和 FFmpeg（F）接上來時不用改它。

**不在範圍內**：

- `<video>`：在 V 做，這份做完時它還是沒有行為的 `HTMLElement`。
- `<track>`、`audioTracks`、`textTracks`、`setSinkId`、`captureStream`、`srcObject`、Media Session。
- MSE（路線圖的 S）、Web Audio、錄音。
- HTTP cache 存部分的內容（Chromium 的 `PartialData`）。
- wasm script 用這些 API（`dom_wasm` 的 WIT 不加）。

要解決的 `docs/limitations.md` 裡的限制：

- 「machopo 沒有行為的 HTML 元素」裡的影音：拿掉 `<audio>`，留下 `<video>`。

## 設計概要

網頁的作者看到的：

```html
<audio controls src="music.mp3"></audio>
<script>
  const ding = new Audio("ding.wav");
  button.onclick = () => ding.play();
</script>
```

- 有 `controls` 時是一條 300 × 54 的控制列：播放、進度、時間、靜音、音量。沒有時不佔位置（`display: none`）。
- `ding` 不在文件裡也播得出來，播完之前不會被回收。
- 使用者還沒碰過網頁時，`play()` 回的 promise 以 `NotAllowedError` 失敗，`autoplay` 沒有作用（Chrome 桌面版的預設）。

machopo 的使用者看到的：分頁切到背景照樣播；換預設的喇叭時跟著換；關掉分頁時馬上停。

之後改這部分程式的人看到的：

- 一個元素一個 player（renderer）。它問資料來源要位元組，問解碼器要 PCM，把 PCM 交給一個「輸出」，照輸出的時鐘說現在播到哪裡。四樣都是介面，V、S、F 各換掉其中一樣。
- 聲音輸出有兩種：`cpal` 的和假的。假的照真的時間吃資料、記下收到的 PCM，headless 和測試用它。

## 詳細設計

型別的名字是暫定的。沒有寫進「已決定的事項」的都是 2026-12-22 的看法，每一段開始時確認（「待決定」）。

### 什麼在哪裡

| crate | 對應的 Chromium | 放什麼 |
| --- | --- | --- |
| `dom`、`dom_api` | `core/html/media` | `HTMLMediaElement`、`HTMLAudioElement` 的狀態和演算法、`TimeRanges`、`MediaError`、autoplay 的規則、控制列的 shadow tree |
| `media`（新，renderer 這一側） | `//media` 的 `filters`、`renderers`，`blink/renderer/platform/media` | player、資料來源和它的快取、拆檔案、解碼器的介面和 Symphonia 的實作、時鐘、改速度。不依賴 `dom`、`renderer`，單獨測得到 |
| `renderer` | `WebMediaPlayerImpl` 和外面接的那一段 | 元素和 player 之間的接線：發請求、把 player 的事件排成 main thread 的 task、輸出的訊息 |
| `protocol` | `media/mojo/mojom` 的 `AudioOutputStream` 那幾個 | renderer 和 Browser 之間的聲音的訊息 |
| `audio`（新，Browser 這一側） | `//media/audio`、`//services/audio` | 混音、輸出的 thread、`cpal` 的和假的裝置。`browser` 之外的 crate，之後搬到自己的 process 時整個拿走（RFC 0258 第 6 條） |

新的 thread：

| Thread | 在哪裡 | 做什麼 |
| --- | --- | --- |
| `Media` | renderer，一個在載入或播放的元素一條 | 讀資料（可以停下來等網路）、拆檔案、解碼、交出 PCM |
| `AudioOutputDevice` | Browser，整個一條，有人要播時才建 | 從每條 stream 拿 PCM、轉取樣率、混音，寫進給系統的 ring |
| 系統的 callback | Browser，`cpal` 或系統建的 | 只從 ring 複製出去，不拿鎖、不配置記憶體 |

### 一個檔案從頭到尾

1. 元素跑 HTML 的 resource selection：`src`，或依序試 `<source>`；`canPlayType` 說不行的 `<source>` 跳過。
2. main thread 照現有的路發請求（destination 是 `audio`），回應的開頭到了之後，把 body 的 data pipe 交給 `Media` thread：之後的位元組不經過 main thread。
3. `Media` thread 認出格式（看內容，不看 `Content-Type`）、讀出長度和取樣率，回報 main thread：`loadedmetadata`、`duration`。
4. 解出來的 PCM 一段一段（約 100 ms）寫進共用記憶體送給 Browser，在路上的大約 0.5 秒，播掉多少補多少。
5. Browser 混音、交給系統，回報「這條 stream 的第幾個 frame 在什麼時間出喇叭」。
6. `Media` thread 把它換算成媒體的時間，main thread 讀 `currentTime` 時照它推算。
7. 最後一個 frame 真的出了喇叭，才是播完（`ended`，或 `loop` 時從頭）。

### 元素（`dom`、`dom_api`）

- 演算法照 HTML 的「Media elements」一步一步寫，非同步的步驟用現有的 element task（media element 自己的 task source）。
- **不讓它被回收**：在播、在載入、有等著的事件或 promise 的元素掛在 `ExecutionContext` 上（和進行中的 `XMLHttpRequest`、`WebSocket` 同一種做法；Blink 的 `HTMLMediaElement::HasPendingActivity`）。
- 離開文件時暫停（規範：下一個穩定狀態還沒放回去的話）；文件不在了時 player 丟掉、請求取消、stream 關掉。
- 官方的播放位置在一次 script 執行裡不變（規範的 official playback position）：進 script 之前取一次。
- `timeupdate` 每 250 ms 一次、`progress` 每 350 ms 一次（Blink 的）。
- 解碼的 thread panic 時接住，當成 `MEDIA_ERR_DECODE`：壞的檔案不讓整個 renderer 結束。

### 抓資料

- **第一個請求不帶 `Range`**，拖到還沒下載的地方時才帶。HTML 的規範兩種都可以。Chromium 一律帶 `Range: bytes=0-`，但是它的 HTTP cache 存得了部分的內容，machopo 的不行：帶 `Range` 的請求完全不進 HTTP cache，`new Audio("ding.wav")` 每次都會重新下載。
- **快取**：每個 player 留一段已經下載的位元組，播放位置前後各一段，小的檔案整個留著（重播、`loop`、往回拖不用再抓）。`buffered` 從它算。
- **夠了就停**：`preload="metadata"`、暫停中、或前面留夠了時不再讀 body。HTTP/1 的一個 server 同時最多 6 個請求，body 沒讀完的一直佔著一個，所以六個暫停的 `<audio>` 會讓那個 server 的其他請求全部等著：停下來時把請求取消，要用時再用 `Range` 接下去（Chromium 的 `cancel_on_defer`）。server 不支援 `Range` 時不取消。
- **接下去的要是同一個檔案**：總長度、`ETag` 或 `Last-Modified` 變了就當成網路錯誤，不把兩個檔案接在一起。
- `blob:`、`data:`、`file:` 走同一條路。

### 拆檔案和解碼（`media`）

- Symphonia 自己去讀（`Read` 加 `Seek`）。資料還沒下載到時，`read` 在 `Media` thread 上停下來等，拖曳、換 `src` 或關掉時叫醒它、讓它回錯誤。Chromium 的 FFmpeg demuxer 也是這樣（`BlockingUrlProtocol`）。
- 解碼器的介面：給一包壓縮的資料和時間，拿回 PCM。Symphonia 是一種實作，F 的 FFmpeg 是另一種；拆檔案的和解碼的分開，同一個容器裡的聲音可以換解碼器。
- 只打開要用的格式（`mp3`、`wav`、`pcm`、`flac`、`ogg`、`vorbis`、ID3v2）；`canPlayType` 的表和打開的格式在同一個地方，測試核對兩者。
- 超過雙聲道的在 renderer 先混成雙聲道。

### 聲音輸出（`protocol`、`audio`）

訊息（都帶 stream 的編號，照邊界的規則寫）：

- renderer → Browser：開（取樣率）、一段 PCM、播、停、清空（拖曳）、音量、資料送完了、關。
- Browser → renderer：播到第幾個 frame（帶 `ipc::TimeTicks`）、斷音、這條 stream 不能用了。

做法：

- **PCM 用現有的 `SharedBuffer` 一段一段送**，格式固定：f32、雙聲道、交錯，取樣率是檔案的。renderer 寫好一塊共用記憶體、送一則訊息，Browser 直接從那塊讀、讀完還回去。不加新的 `unsafe`。不照 Chromium 用兩邊同時讀寫的一塊記憶體：`ipc` 刻意不讓兩端都寫同一份狀態，那樣要加新的原語和安全論證；只有低延遲（之後的 Web Audio）才需要。
- **取樣率在 Browser 轉一次**，轉成裝置現在的。換裝置時 renderer 不用知道，已經送出去的資料也還能用。
- **混音在 `AudioOutputDevice` thread**，不在系統的 callback 裡：還共用記憶體要拿通道的鎖，callback 裡不能等。callback 前面有一條短的 ring（`std` 的 atomic，不用 `unsafe`）。
- **暫停、音量在 Browser 生效**，不用等路上的 0.5 秒播完。
- **來不及時放靜音**，stream 的位置不前進，回報斷音（元素的 `waiting`）。
- **沒有裝置，或裝置開不起來**：換成假的裝置，網頁的時間照樣走；有裝置了再換回來。
- 沒有 stream 在播時停掉裝置，不佔著音效、不耗電。

**`cpal` 的用法**（`details.md` 的「`cpal` 的原始碼」）：

- 一律用裝置現在的格式開。`cpal` 在 macOS 上開輸出時會把**硬體**設成你要的格式和取樣率，要別的取樣率會影響其他正在播的程式。
- Linux 打開 `pulseaudio` 的 feature，連不上時用 ALSA。
- 時間用 callback 給的「還要多久出喇叭」加上當下的 `TimeTicks`，不直接用 `cpal` 的時刻：它在每個平台用的時鐘不一樣，macOS 上還會多算一個 buffer 和 safety offset。

### 什麼時候可以出聲

照 Chromium 桌面版的預設，不做 Media Engagement：

- 這個 frame 或它的祖先被使用者操作過（sticky activation）才可以，否則 `play()` 以 `NotAllowedError` 失敗、`autoplay` 不動作；操作過之後不會補播。
- 祖先的只有 Permissions Policy 的 `autoplay` 允許時才算（`site` 的清單加這個 feature，預設 `self`）；`sandbox` 沒有放行自動的功能時不行。
- `--autoplay-policy=no-user-gesture-required`（Chromium 的同名選項）：WPT 和自動化用。

### 控制列

user agent 的 shadow tree（Blink 的 `MediaControlsImpl`），用現有的 `<input type=range>` 和按鈕組成，和文字欄位、滑桿的 shadow tree 放在一起。內容：播放和暫停、進度、現在的時間和長度、靜音、音量。

### 安全和邊界

- **每個請求照現有的檢查走**：CSP 的 `media-src`、Mixed Content（`<audio>` 是可以升級成 `https:` 的一類）、CORP、COEP、`crossorigin`、`referrerpolicy`、`Sec-Fetch-Dest: audio`。和第一個請求在同一段做：分段 merge 時 `main` 上不能有沒檢查的請求。
- **ORB**：`206` 從中間開始的，現在一律擋（`crates/net/src/orb.rs`）。照 Chromium 的 `PerFactoryState`，記住「開頭看過、是聲音或影像」的 URL，同一個 loader 之後從中間要它才放行。記的數量有上限。
- **`Range` 只有媒體的請求能帶**：`no-cors` 的請求帶 `Range` 而 destination 不是媒體的，Browser 當成壞訊息；規範裡它是只有瀏覽器能設的 header。
- **不混兩個網站的資料**：接下去的請求被轉到別的 origin 時當成錯誤，不把別的網站的位元組接在自己的後面。
- **Browser 收到的 PCM 只是數字**：訊息的長度從型別算得出來，region 的長度和 frame 的數量要相符，不是有限值的當 0，取樣率不在範圍裡的是壞訊息。renderer 隨時改得了那塊記憶體，最多讓它自己的聲音不對。
- **每個 renderer 的額度**進 `RendererBudget`：stream 的數量超過時那一條開不了（元素照沒有裝置時處理），renderer 不結束；混音的時間跟著數量走，所以它也守著那條 thread。還沒播的 PCM 超過上限是壞訊息，正常的 renderer 照回報的位置送，不會超過。
- **`audio` 不 panic**：它收 renderer 給的東西，和 `browser` 一樣打開 clippy 的 `unwrap_used` 那幾條，`sanity.py` 列為 Browser 這一側；`media` 列為 renderer 這一側。
- **跟著主人**：stream 屬於開它的文件，renderer 或文件不在了就關掉。

### 和 F 的接口

F（[RFC 0259](../0259-ffmpeg-decoders/README.md)）的 crate 只做「一包壓縮的資料進去、PCM 出來」（影像是畫面），不依賴 `media`；把它包成 `media` 的解碼器在這份的最後一段做。所以兩份互相不用等，除了最後一段：它要 F 的第 2 步（crate）做完。解碼器的介面，這份只定聲音要的，影像和硬體的由 V 加。F 帶進來的 `libswresample` 這份不用：Browser 這一側的轉換要在 Browser 裡，而 FFmpeg 不進 Browser（RFC 0258 第 5 條）。

### 測試

- **`media`**：每種格式的小檔案解出來的 PCM，和 `ffmpeg` 事先解好的比（無損的逐 sample，MP3、Vorbis 比誤差）；壞掉的、截斷的檔案不 panic；資料慢慢來、一次一個位元組、中途取消；拖到每一種位置。
- **`audio`**：混音、轉取樣率、暫停、清空、斷音、換裝置，都用假的裝置和手動往前走的時鐘，不等真的時間。
- **元素**：事件的順序和狀態用 `dom_api` 的測試；整條路（元素到假的裝置收到的 PCM）用 `browser` 的整合測試，多 process 的也跑。
- **邊界**：`bad_messages` 加上每一種新的壞訊息；額度的壓力測試；`net` 的 ORB。
- **WPT**：`html/semantics/embedded-content/media-elements` 裡用到 `<audio>` 的約 57 個檔案（2026-12-22 用 grep 數的，`details.md` 的「WPT」），加上 `content-security-policy/media-src`、`mixed-content`、`fetch/orb` 裡相關的。
- **手動**：真的出聲、換裝置、拔耳機、睡眠再醒來，三個平台各一次；記進 `docs/test-gaps.md`。
- 情境和 `about:demo`：控制列、播放、拖曳。
- 不排 Speedometer：沒有媒體元素的頁面不經過任何新的程式。

### 分階段

每一段可以各自 merge。

1. **聲音輸出**。先做 `cpal` 的原型（不合併），再做 `audio` crate、訊息、混音、假的裝置、時鐘。做完網頁還看不到差別。原型在三台機器上都要過：
   1. macOS 上不會改到裝置的取樣率和格式。
   2. 回報的播放時間穩：和送給裝置的訊號對得上，30 分鐘不漂（已決定的事項第 3 條）。喇叭實際晚多少只記下來，`<video>` 之前再處理（第 4 條）。
   3. 換預設的裝置、拔掉耳機、睡眠再醒來之後能繼續播，或能重新開。
   4. Linux 桌面上和其他程式同時出聲不衝突；PulseAudio 的 feature 要不要另外裝套件。
2. **播得出來**：`media` crate，MP3 和 WAV；元素的狀態、事件、`play()`、`pause()`、音量；抓資料連同全部的安全檢查；autoplay 的規則。這一段 `seekable` 是空的，設 `currentTime` 沒有作用（規範對不能拖的資源就是這樣）。
3. **拖曳和更多格式**：`Range`、快取、停下來和接下去、ORB、`seekable`、`loop`；FLAC、Ogg Vorbis。
4. **控制列和速度**：`controls`、`playbackRate`、`preservesPitch`。
5. **AAC、Opus**：接上 F。

第 1 段和其他的動的地方不同；第 5 段要等 F。

## 缺點

- **Browser 多了會碰系統音效程式的依賴**：它當掉會帶走整個瀏覽器（RFC 0258 第 6 條已經接受的代價）。
- **`cpal` 的 PulseAudio 後端很新**（2026-06），也沒有找到瀏覽器在用它。所以才有原型的四個條件和自己的介面。
- **Linux 多一個建置的依賴**：ALSA 的開發套件（`libasound2-dev`），CI 和每台 Linux 開發機都要裝。
- **多兩個 crate，每個在播的元素多一條 thread**。
- **約 0.5 秒的緩衝**：改速度時要清空重來；之後的 Web Audio 用不了這條路，要另外做低延遲的。
- **每段 PCM 佔一整塊共用記憶體**（最小 64 KiB，一段約 100 ms 只用一半左右）：一個在播的元素約 320 KiB。
- **第一個請求不帶 `Range`**，和 Chrome 送的不一樣；有的 server 可能對兩者的回應不同。

## 理由和其他做法

完整的比較在 `details.md`。

- **`cubeb`**（Firefox 的）、**自己接三個平台的 API**（Chromium 的）：第 1 條。
- **renderer 照裝置的取樣率送**（Chromium 的做法）：少一次 Browser 裡的計算，但是換裝置時要通知 renderer、丟掉路上的資料、重新解。
- **renderer 自己把每個元素先混好再送**（Chromium 的 `AudioRendererMixer`）：stream 少，但是暫停和音量要等緩衝播完，或另外縮短緩衝。同時播很多個 `<audio>` 的頁面少見。
- **`ipc` 加一條反方向的 data pipe**（renderer 寫、Browser 讀）：介面最合適，但是要改核心、它的證明和 fuzzer；一秒十則的小訊息用不著。
- **把 `Media` thread 換成共用的一組**：讀資料時會停下來等網路，幾個慢的檔案就會佔滿，讓其他元素也播不了。
- **不做**：路線圖的其他幾份都等它。

## 先例

`details.md` 的「Chromium 怎麼做」。照做的：player 和元素分開、拆檔案的 thread 停下來等資料、資料快取前後各留一段、停下來時取消請求、ORB 記住媒體的 URL、autoplay 的規則、控制列用 shadow tree。不照做的：聲音不走兩邊同時讀寫的共用記憶體、取樣率在 Browser 轉、第一個請求不帶 `Range`、沒有獨立的 audio process（RFC 0258 第 6 條）。

## 已決定的事項

2026-12-22 確認：

1. **聲音輸出用 `cpal`，原型沒過再換**（RFC 0258 第 6 條選了它，那時只讀過文件；這次讀了原始碼）。它包在 `audio` crate 自己的介面後面，某個平台的原型沒過時只換那個平台的後端，renderer、訊息和混音不動。原型的條件在「分階段」第 1 段。
   - 為什麼：純 Rust 的 API，三個平台底層用的和 Chromium 一樣（macOS 的 Audio Unit、Windows 的 WASAPI、Linux 的 PulseAudio 和 ALSA），每次 callback 都說這一段什麼時候出喇叭，還在積極維護。machopo 只要播放，不要錄音和極低的延遲。
   - 不選 `cubeb`：它是 Firefox 在用的，為影音對時設計，最可靠；但是帶 C++，每台開發機和 CI 都要裝 CMake，build script 裡還會另外跑一次 Cargo。`cpal` 的原型不過時先考慮它。
   - 不選自己寫（Chromium 的做法）：Chromium 光是輸出，macOS 一份約 700 行、Windows 約 1,600 行，要多一個能用 `unsafe` 的 crate 和它的安全論證，三個平台的裝置問題都要自己踩過。
2. **範圍和分五段照這份寫的**：目標和「不在範圍內」在「動機」，五段在「分階段」。每段各自能 merge，只有第 5 段要等 F。代價是第 1 段做完時網頁上看不到差別。其他的設計仍然是看法，每一段開始時定。
3. **播放時間要在 20 ms 以內，連續播 30 分鐘不越差越多**：原本兩個都是原型的條件，第 4 條把 20 ms 以內移到 `<video>` 之前。內建喇叭和有線的；藍牙只記下來，它的延遲看耳機自己報多少。怎麼量在 `details.md` 的「播放時間要多準」。
   - 為什麼：20 ms 大約是 24 fps 的半個畫面，和 Chromium 選影片畫面時容許的誤差（半個畫面，最少 16.7 ms）同一個量級，聲音時鐘的誤差還會加在那上面。
   - 不選 40 ms（一整個畫面）：比較容易過，加上選畫面的誤差之後可能看得出來。
   - 不選只看穩不穩：不用錄音，但是做到 `<video>` 才發現不準時要回頭換後端。
4. **喇叭的延遲先不補，`<video>` 開始之前量清楚，再用一個做法處理三個平台**（量到的在 `progress.md` 的 1a 到 1c）。
   - 為什麼：只有聲音時沒有畫面可以對，差一、二十 ms 看不出來。決定時知道的也不夠：macOS 有一項 `cpal` 漏算的（`stream latency`，內建喇叭 11.6 ms），Windows 和 Linux 沒有找到漏算的，三個平台的喇叭實際晚多少都還沒有量。之後量到兩個：Linux 的內建喇叭約 2 到 3 ms，macOS 的 12.2 ms，補上漏算的那一項剩 0.6 ms。只剩 Windows 沒有量。
   - 不選先補 macOS 的：做法還沒看過，等另外兩個平台量完可能要重做。
   - 不選一直不管：決定時估計 macOS 多半超過 20 ms。量到的是 12.2 ms，在範圍裡，但是照系統給的數字補就幾乎沒有誤差。
   - 代價：這段期間 `currentTime` 和 `ended` 會比聽到的早，這台 MacBook Air 的內建喇叭上約 12 ms。播完停掉裝置時要多等一下，免得最後一點聲音被切掉【推論】。
   - 不在這條裡、第 1 段就要做的：換裝置時重開（Windows）、指定 buffer（Linux）、不用第一個 callback 說的時間。這些不做會差很多。

## 待決定

每一段開始時只定那一段的。括號裡是 2026-12-22 的看法。

第 1 段：

- 取樣率在哪一側轉（Browser，轉一次）；用現成的 crate 或自己寫（先看現成的）。
- PCM 怎麼過去（`SharedBuffer` 一段一段）；一段多長、在路上多少（約 100 ms、約 0.5 秒）。
- 混音和 callback 之間要不要隔一條 thread（要）；`audio` 是自己的 crate 或 `browser` 的模組（自己的 crate）。
- stream 的上限（每個 renderer 幾條）。
- PCM 的格式固定成雙聲道的 f32，更多聲道在 renderer 先混（是）。
- 沒有裝置時網頁的時間照走，或回報錯誤（照走，換成假的裝置）。
- headless、`--single-process` 用真的還是假的裝置（headless 用假的；要不要有 `--disable-audio-output`、`--mute-audio`）。

第 2 段：

- 播放流程放新的 `media` crate，或放在 `renderer` 裡（新的 crate）。
- `media` 的介面，尤其解碼器的：先只定聲音要的，V 和 H 之後加得上去。
- 不是媒體的 `no-cors` 請求帶 `Range` 時，Browser 當成壞訊息或只拿掉 header（壞訊息）。
- 一個元素一條 thread 夠不夠好，同時最多幾條（超過的排隊）。
- 第一個請求帶不帶 `Range`（不帶）。
- autoplay 的規則照不照 Chromium 桌面版（照，不做 Media Engagement）；同一個網站導覽之後，之前的操作算不算。
- WPT 用照真的時間走的假裝置會慢，要不要能快轉。

第 3 段：

- 快取前後各留多少、多大的檔案整個留著、一個 renderer 合計多少。
- 資料夠了時取消請求、之後用 `Range` 接下去，或讓連線停著（取消）；接下去時被轉到別的 origin 怎麼辦（當成錯誤）。
- ORB 記住的 URL 的範圍和上限。
- 沒有長度的檔案（沒有 Xing 的 MP3、直播）的 `duration` 和拖曳。

第 4 段：

- 改速度不變調用什麼（Chromium 是 WSOLA，自己寫的）；支援的速度的範圍。
- 控制列的外觀。

第 5 段：

- MP4 裡的 AAC、WebM 裡的 Opus 用什麼拆（和 V 一起看）。

## 之後的可能

- 路線圖的 V、S：用這份的 player、時鐘和元素。
- 獨立的 audio process：`audio` crate 整個搬過去。
- **補喇叭的延遲，`<video>` 開始之前要做**（已決定的事項第 4 條）：先用有線的喇叭或耳機和麥克風量完 Windows（Linux 的內建喇叭量過，不用補；macOS 的量過，照系統給的 `stream latency` 補就準），再看 Windows 要不要補、用什麼補。
- Web Audio：低延遲的共用記憶體、更短的緩衝。
- 分頁上的「正在出聲」和靜音；Media Session；`setSinkId`。
- HTTP cache 存部分的內容。

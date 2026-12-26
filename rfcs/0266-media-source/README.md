# RFC 0266：Media Source Extensions（MSE）

- 開始日期：2026-12-25
- 狀態：✅ 已完成：2026-12-26
- 細節：`details.md`；進度和驗收：`progress.md`

## 摘要

[RFC 0258](../0258-media-roadmap/README.md) 路線圖的 S。網頁用 JS 一段一段把影片餵給 `<video>`、`<audio>`（`MediaSource`、`SourceBuffer`），YouTube 和 hls.js、dash.js、Shaka Player 這類播放器都靠它，現在都播得了。這是路線圖的 M3。

播放、對時、解碼、控制列都用 `<video>`（[RFC 0264](../0264-video-element/README.md)）現有的，這份只換資料的來源：推進來的 MP4 和 WebM 拆成一張一張，照規範的規則插入、蓋掉、丟掉，放在記憶體裡，播放流程從那裡拿。全部在 renderer 裡，不加新的 process 通道、外部依賴或 `unsafe`。

## 動機

做之前：

- 沒有 `MediaSource`，`URL.createObjectURL()` 只收 `Blob`。hls.js 的 `Hls.isSupported()` 是 `false`，串流網站會說瀏覽器不支援。
- 拆 MP4（連同分段的）和 WebM 的程式有了，但是它們自己去讀檔案，還沒來就停下來等。JS 推進來的資料方向相反，要從斷掉的地方接下去。

目標：

1. 網頁用 `MediaSource`、`SourceBuffer` 播得了 MP4（H.264、VP9，配 AAC、MP3、Opus、FLAC）和 WebM（VP9，配 Opus、Vorbis）；三個平台一樣。聲音和影像可以分開餵，也可以在同一個 `SourceBuffer`。
2. 播到一半換畫質：大小、位元率、編碼、聲音的取樣率或聲道數變了，接著播。
3. 直播：長度是無限的、`setLiveSeekableRange()`、邊播邊丟掉舊的。
4. 資料還沒到就停下來等，補上之後自己接著播；拖到還沒有的地方也一樣。
5. 記憶體有上限：滿了先丟播過的，還是不夠才是 `QuotaExceededError`。
6. hls.js、dash.js、Shaka Player、video.js 和 YouTube 都實際播得了。

**不在範圍內**：

- **在 worker 裡用 `MediaSource`**（`MediaSourceHandle`、`canConstructInDedicatedWorker`）：Chromium 和 Safari 有，Firefox 沒有，網站因此都有不用它的路（YouTube 先問 `canConstructInDedicatedWorker`；hls.js、dash.js、Shaka 不用它）。
- **`ManagedMediaSource`**：只有 Safari 有，為了 iPhone 省電。
- **`audio/mpeg`、`audio/aac`、`video/mp2t` 直接餵**：hls.js 沒有它們時會改包成 MP4。Firefox 的正式版也沒有前兩個。
- VP8、AV1、HEVC、10 bit（RFC 0258 第 2 條）；EME（DRM）。
- `SourceBuffer` 的 `audioTracks`、`videoTracks`、`textTracks`（Chromium 在開關後面，Firefox 沒有）；完整的字幕自己一份，這裡只有軌的介面（「已決定的事項」第 7 條）。
- `srcObject`；`appendEncodedChunks()`（WebCodecs 的）；`navigator.mediaCapabilities`（四個播放器沒有它都能退回 `isTypeSupported()`，或自己補）。
- wasm script 用這些 API（`dom_wasm` 的 WIT 不加）。

解決的 `docs/limitations.md` 裡的限制：

- 「`URL` 和 `URLSearchParams`」：「`URL.createObjectURL` 只收 `Blob`（沒有 `MediaSource`）」。
- 「影音」：沒有 `textTracks`、`addTextTrack()`，`<track>` 是沒有行為的 `HTMLElement`。字幕本身還是沒有。

`MediaSource` 自己還有的限制寫在那裡的「影音」。

## 設計概要

網頁的作者看到的，和別的瀏覽器一樣：

```js
const source = new MediaSource();
video.src = URL.createObjectURL(source);
source.addEventListener("sourceopen", async () => {
  const buffer = source.addSourceBuffer('video/mp4; codecs="avc1.64001f, mp4a.40.2"');
  for (const url of segments) {
    buffer.appendBuffer(await (await fetch(url)).arrayBuffer());
    await new Promise(done => buffer.addEventListener("updateend", done, { once: true }));
  }
  source.endOfStream();
});
```

machopo 的使用者看到的：串流網站播得了，播放器換畫質時不中斷，長的直播不會把記憶體吃光。

之後改這部分程式的人看到的：

- 播放流程還是只認得 `Demuxer`（給我下一包、跳到這裡）。多一個實作，背後不是檔案，是幾條已經拆好、放在記憶體裡的軌；多一種回答：還沒有。
- 認得格式的函式照舊只吃位元組，檔案和推進來的共用；走過整份資料的那一層是兩份，推進來的那一份從斷掉的地方接下去。

## 詳細設計

為什麼這樣選在「已決定的事項」，三家瀏覽器怎麼做在 `details.md` 的「三家怎麼做」。

### 什麼在哪裡

| crate | 對應的 Chromium | 放什麼 |
| --- | --- | --- |
| `media` | `ChunkDemuxer`、`SourceBufferState`、`FrameProcessor`、`SourceBufferStream`、`MP4StreamParser`、`WebMStreamParser` | 接著拆推進來的位元組（`Mp4StreamParser`、`WebmStreamParser`）；規範的 coded frame processing、removal（`FrameProcessor`）；一條軌放著的資料和 eviction（`SourceBufferStream`）；給播放流程的 `Demuxer`（`ChunkDemuxer`）；聲音中途換格式時的轉換（`AudioConverter`） |
| `dom` | `modules/mediasource`、`core/html/track` | `MediaSource`、`SourceBuffer`、`SourceBufferList` 的狀態和事件；object URL 對到 `MediaSource` 的表；字幕的軌（不含字幕） |
| `dom_api`、`dom_js` | `*.idl` | 宣告和規範的檢查；`HTMLMediaElement` 只多 `textTracks` 和 `addTextTrack()` |
| `renderer` | `WebMediaSourceImpl` | `PagePlayer`：把 `MediaSource` 和元素的 player 接起來，不發請求 |

不加新的 crate、thread、process 通道或 `unsafe`。

### 一段資料從頭到尾

1. `video.src` 是 `MediaSource` 的網址：不發請求，直接建 player，`MediaSource` 變成 `open`，發 `sourceopen`。CSP 的 `media-src blob:` 照樣檢查。
2. `addSourceBuffer(type)`：播得了的才有，標準和 `canPlayType()` 是同一張表。
3. `appendBuffer(data)`：當場把資料複製走、檢查狀態、騰出空間，然後回來；發 `updatestart`。
4. 拆，在 main thread 的 task 裡，一次約 1 MB：設定（`moov`、`Tracks`）變成軌的設定，`moof` 加 `mdat`、`Cluster` 變成一張一張。切在哪個位元組都要接得下去。H.264 能不能從這一張解起，看它自己說的（IDR、recovery point），不看檔案說的：有的檔案說每一張都是（Chromium、Firefox 也這樣）。
5. 每一張照規範算出時間（`timestampOffset`、`mode`、append window），插進那條軌；時間重疊的舊資料拿掉，靠它解的也一起拿掉。
6. 發 `update`、`updateend`。每個 `SourceBuffer` 都有設定之後，元素 `loadedmetadata`。
7. player 的 `Media` thread 從軌裡拿，和檔案一樣解碼、對時、交給 Viz（硬體解碼也是同一條路）。拿到缺口就等，`readyState` 降下來，發 `waiting`。
8. `endOfStream()` 之後，走到最後才是播完。

### 播放流程

- **資料還沒有時 player 收工，不等**（「已決定的事項」第 4 條）：有新的資料、說結束了、又打開了、少了一個 `SourceBuffer`，都要叫它再來看一次。`ChunkDemuxer` 在一把鎖後面，頁面放進去一張、player 拿走一包，各拿著它幾微秒；拆位元組時不拿著。兩條軌各有各的位置，給 player 的順序照時間先後排，像一個排得很整齊的檔案。
- **只跟檔案有關的事在檔案那一側**：打斷正在等的 thread、一秒要多少位元組、不知道多長的檔案丟到哪裡了、全部來了之後再量一次多長。
- **缺口**：檔案裡聲音斷了一段是無聲；MSE 裡是還沒來，要停下來等（三家都是）。相鄰的兩段差不到兩張的長度算接著（Chromium）；開頭晚不到 1 秒的當成從那裡開始（Chromium）。新的一段從舊的一組中間開始時，會連帶蓋掉幾張比它早播、但是解碼順序在後的 B-frame：那不算缺，上一張多顯示一下（Chromium）。
- **長度歸 `MediaSource` 管**，會變，也可能是無限的；player 不猜。什麼都沒有就 `endOfStream()` 時是 0（規範、Firefox、WebKit；Chromium 留著原來的）。
- **正在讀的那一組畫面被蓋掉或拿掉時**，從新的那一組的 key frame 重新拿，已經播過的解了不顯示。Chromium 是把舊的剩下幾張另外留著接完；這裡不用多一份狀態，代價是少見的情況下多解一組，還可能少顯示幾張（`docs/limitations.md`）。
- **中途換設定**：讀到換的地方時先說換成什麼，舊的解碼器把手上的都交出來，再建新的。每一組記得自己是哪一份設定的，所以蓋掉一部分、跳回去都對。聲音一律先轉成固定的兩聲道、固定的取樣率再進 player（「已決定的事項」第 6 條），時間的單位也是它。
- **時間都往 0 捨**，檔案的和網頁給的（`timestampOffset`、append window）一樣（Chromium）：兩邊的捨法不同時，網頁移到 0 的那一張會變成 -1 微秒，被 append window 丟掉，整組就沒了。

### 記憶體

- 每條軌一個上限：影像 150 MiB、聲音 12 MiB，每一張的管理資料也算（「已決定的事項」第 5 條）。1080p 8 Mbps 的影像約 2.5 分鐘，4K 20 Mbps 約 1 分鐘，40 Mbps 約 30 秒。
- `appendBuffer()` 要超過時先丟：播過的（留著現在這一組畫面，從 key frame 起算），再從最後面往回丟。正在讀的、要跳去的、最後給的那一組不丟。還是不夠就 `QuotaExceededError`；hls.js、dash.js、Shaka 收到都會自己再丟一些、重試。
- 算的是拆好的；給了、還沒拆完的（例如一個盒子只來了一半）不算，Chromium 也是。

### 安全和邊界

- 推進來的都是不可信的，壞的是 `MEDIA_ERR_DECODE`，不 panic。裡面寫的大小只拿來比對，東西到齊了才用，不會照它配置記憶體，所以佔的不會比網頁給的多。例外是 `trun` 說每一張都一樣大時，不用位元組就說得出很多張，所以一個最多約 100 萬張，超過是錯誤。
- 什麼都不過 process：Browser 和 GPU process 不知道 `MediaSource`。它的網址只在自己的文件裡有效，不登記到 Browser。

### 測試

- **`media`**：同一份資料整份給、切成 1、2、7、100、1,000 個位元組給，結果都一樣；和現有的 `Demuxer` 拆同一個檔案比。coded frame 的規則每一條一個測試：重疊、缺口、`sequence`、append window、`remove`、丟哪些。隨機的操作順序，和一個簡單但慢的對照版比結果。
- **播放**：假的輸出和手動的時鐘，看斷料、補上、拖到還沒有的地方、換大小、換取樣率、換容器；網頁會做的各種事隨機做一輪，看每一張和每一個 frame 都對。
- **WPT**：`media-source/` 裡頁面上用得到的 57 份（清單在 `tests/wpt/include.txt`；沒有收的在 `progress.md`），和 `html/semantics/embedded-content/media-elements` 的字幕的軌。
- **真的播放器**：`python3 scripts/test.py players`，固定版本的 hls.js、dash.js、Shaka Player、video.js 播 `ffmpeg` 做的 HLS 和 DASH，手動跑（「已決定的事項」第 8 條）。
- **看得到的**：`about:demo` 的「Piece by piece」和情境 `media-source`。
- **手動**：YouTube、各播放器的示範頁。

### 分階段

每一段各自 merge。Windows 和 macOS 的驗證留到最後一起做。

1. **MP4 播得出來**：`MediaSource`、`SourceBuffer`、`SourceBufferList`、object URL、事件；推進來的 MP4；插入、蓋掉、`remove()`、`abort()`、`buffered`、`duration`、`endOfStream()`；斷料、補上、拖曳。這一段最大，`media` 裡不用頁面的部分先做。`sequence` 和 append window 原本排在第 2 段，和其他的是同一個演算法，一起做了。
2. **真的在串流時要的**：額度和丟掉舊的；換畫質（中途換設定、`changeType()`）；WebM；直播。
3. **真的播放器**：hls.js、dash.js、Shaka Player、video.js、YouTube 實測，把擋住它們的補上（字幕的軌的介面、時間的捨法、沒寫的色彩）；三個平台的驗證。

結果在 `progress.md`。

## 缺點

- **規則又多又細**：Chromium 這一塊（不算 Blink 的介面）約 9,400 行。大部分是邊界情況，錯了的樣子是「某個網站偶爾卡住」。
- **拆檔案有兩條路**：自己去讀的和推進來的。讀設定和索引的函式共用，走檔案的那一層是兩份。
- **player 又多一種來源**：改到的是 `<audio>`、`<video>` 也在用的程式。
- **記憶體**：一部影片最多多 162 MiB。
- **網頁一次給很多時，main thread 要拆它**：4K60 的 5 秒約 1 ms，慢的核心約 3 ms（`details.md` 的「拆一段要多久」）。
- **在 YouTube 手動換畫質時，影片會變白將近一秒**（Chrome 約 0.1 秒）：慢的是它的 script 和 `:has()` 的重算範圍，不在這份（`docs/limitations.md` 的「影音」）。
- **Linux 上還是軟體解碼**：YouTube 的 4K 在一般的筆電上播不順，要等 H 的 Linux 那一份。

## 理由和其他做法

完整的比較在 `details.md` 的「沒選的做法」。

- **用現有的 `Demuxer` 讀一個會變長的假檔案**（Firefox 接近這樣）：不用寫新的拆檔案的程式；但是「這一段拆完了沒有」「中途 `abort()`」「換一份設定」都不是檔案的概念，每一樣都要繞。
- **不做**：串流網站都播不了，路線圖停在 M2。

## 先例

`details.md` 的「三家怎麼做」。大致照 Chromium：自己的推進來的解析器、軌放在記憶體、播放流程看到的介面不變、額度、在 main thread 拆。照 Firefox 的：聲音中途換格式時轉成第一段的取樣率、範圍不含 worker、`<track>` 自動選哪一條在 task 裡做。

## 已決定的事項

2026-12-25 確認：

1. **範圍和分三段照這份寫的**：只有頁面上的 `MediaSource`，收 MP4 和 WebM；目標和「不在範圍內」在「動機」，三段在「分階段」。其他的設計每一段開始時定，在下面。
   - 為什麼：hls.js、dash.js、Shaka Player、video.js 用到的都在裡面，YouTube 也有不用 worker 的路（`details.md` 的「播放器用到的 API」）。Firefox 就是這個範圍。
   - 不選連 worker 一起做（Chromium、Safari）：頁面忙的時候照樣能繼續餵，但是要處理跨 thread 的問題，Chromium 為它多寫了約 1,000 行，查過的播放器裡只有 YouTube 可能會用。之後要加時，拆資料的那一半可以直接用。
   - 不選只做 MP4：最快做完，但是 YouTube 的 VP9 是 WebM，只剩最高 1080p 的 H.264，之後還要再開一份。

第 1 段（2026-12-25 確認）：

2. **在 main thread 拆，一次一小塊**（約 1 MB，塊和塊之間讓頁面做別的事；Chromium 也是，一塊 128 KiB）。
   - 為什麼：4K60 餵 5 秒，拆約 1 ms，最慢的核心約 3 ms，比 `appendBuffer()` 一定要在 main thread 做的那一次複製還便宜（`details.md` 的「拆一段要多久」）。`abort()`、`remove()`、讀 `buffered` 時拆到哪裡都是確定的，不多一條 thread。
   - 不選另一條 thread（Firefox、macOS 和 iOS 的 Safari）：省不到一半，`abort()` 要先等那條 thread 停好，每次餵都要來回傳訊息；頁面忙的時候也不會比較快，`updateend` 還是要回 main thread 發。
3. **每一張壓縮的資料各自一塊記憶體**，不共用整段的（Chromium 也是）：多的那次複製已經算在上面的時間裡，而且丟掉哪一張就馬上還哪一張的。
4. **資料還沒來時不等，回答「還沒有」**：`Media` thread 收工去做別的，網頁餵了資料再叫它回來（Chromium 和 Firefox 也是）。檔案才有的事（多長、下載到哪、一秒要多少位元組）從 player 移到檔案那一側；播檔案照樣停著等下載。
   - 為什麼：什麼時候有下一段是網頁決定的，可能永遠不來。推進來的都在記憶體裡，隨時問得出有沒有，沒有事做就不占 thread，拖曳時也不必先打斷誰。
   - 不選假裝成一個很慢的檔案：改得最少，但是每個在等的影片占住一條 thread（上限 128 條），檔案才有的問題都要給假的答案，之後改 player 時要一直記得有兩種情況。

三家都一樣、照做的：播到缺口就停下來等，補上之後自己接著播；拖到還沒有的地方也一樣等；`endOfStream()` 之後播到最後才算播完。

第 2 段（2026-12-25 確認）：

5. **記憶體的上限每條軌各自一個：影像 150 MiB、聲音 12 MiB**（Chromium 桌面版的數字），一個 renderer 沒有總上限。
   - 為什麼：網站實際在用的就是這兩個數字，影像和聲音不會互相擠掉。上限平常就會碰到：hls.js 預設從不自己丟播過的，又往前存 30 秒，再小的話高畫質的 4K 會一直餵不進去。
   - 不選每個 `SourceBuffer` 一個（Firefox、Safari）：影像和聲音放在同一個時共用一份，大的影像會擠掉聲音的。
   - 不選再加一個總上限（沒有人這樣做）：一頁很多部影片時記憶體有底，但是一部會因為別部而餵不進去，網頁看不出原因。也擋不住惡意的網頁：`ArrayBuffer` 能占一樣多，而且都在它自己的 renderer 裡。之後真的遇到再加，不用重做。

6. **聲音中途換格式時，轉成兩聲道，取樣率用第一段的，低於 44.1 kHz 時用 48 kHz**。只有 MSE 這樣；檔案不會中途換，照舊。
   - 為什麼：接縫不停頓，一直沒換取樣率的影片不多轉，開頭是單聲道的廣告也不會拖累後面。Browser 收到聲音本來就先混成兩聲道、再轉成喇叭的取樣率，所以先混成兩聲道聽起來一樣。換過取樣率的那一段會轉兩次，差別聽不出來（`details.md` 的「聲音轉兩次」）。
   - 不選轉成喇叭的格式（Chromium 的桌面版）：換喇叭時它也過期，一樣要在 Browser 再轉；renderer 不知道喇叭，要另外做「不開喇叭就問出格式」、三個平台各一份，解碼之前還要等回答，沒有喇叭時仍然要退回這裡的規則。Chromium 在後面有系統會轉的平台（ChromeOS、Android、Fuchsia）也是用第一段的。之後支援兩個以上的喇叭時，要改的只有「兩聲道」。
   - 不選完全照第一段的（Firefox 的聲道數）：開頭是單聲道時，後面都變成單聲道。
   - 不選換格式時另開一條 stream（沒有看到誰這樣做）：兩條要剛好接上，播放的時間也要跟著換算。

三家都一樣、照做的：分頁在背景、影片暫停時不提早丟。Chromium 和 Firefox 都是：換設定時先讓舊的解碼器解完。

第 3 段（2026-12-26 確認）：

7. **字幕只做軌的介面，不畫字，也不提供 `VTTCue`**：`textTracks`、`addTextTrack()`、`TextTrack`、`TextTrackList`、`TextTrackCueList`（一直是空的）、`TrackEvent`、`HTMLTrackElement`。完整的字幕（WebVTT、排版、選單）之後自己一份 RFC，從這裡往上加。
   - 為什麼：拿真的播放器試，擋住播放的只有這些介面：dash.js 播有字幕的串流、videojs.org 的播放器沒有它們就播不出來（`progress.md`）。軌、模式、事件、`default` 怎麼選都照規範，不是假的。
   - `VTTCue` 和 `TextTrackCue` 都不提供，`TextTrack` 也沒有 `addCue()`、`removeCue()`：播放器靠它們判斷瀏覽器能不能顯示字幕。Shaka 沒有 `VTTCue` 就自己關掉字幕；hls.js 只看到其中一個就會去用，然後出錯。
   - `<track>` 的檔案當成「格式不支援」：照規範是 `error` 事件和 `readyState` 3，不發請求。網頁馬上知道不行，不會一直等。
   - 自動選哪一條照三家：每條軌只選一次（Firefox 是每個元素一次），`chapters` 的也是 `showing`（規範是 `hidden`）。一律在 task 裡選（Firefox 也是）；規範和 Chromium 在 parser 做完 `<video>` 時當場選，差別是緊接在 `</video>` 後面的 script 看到的還是 `disabled`。結果一樣：沒有使用者的偏好時，一律是樹的順序的第一條 `default`。
   - 不選在這一份做完整的字幕（Chromium、Firefox、WebKit、Servo 都有）：Chromium 光這一塊約 35 萬位元組，相關的 WPT 四百多份，會把這一份拖很久。
   - 不選不處理：上面兩個繼續播不出來。
8. **真的播放器不放進 repo，寫成一個手動跑的指令**：`python3 scripts/test.py players` 下載固定版本的四個播放器（核對 SHA-256），用 `ffmpeg` 做影片，自動播放、換畫質、跳、播完；`--browser chrome` 在 Chrome 上跑同樣的當參考。
   - 為什麼：播放器的版本是固定的，只有我們改到播放的程式才會壞，那時再跑就夠了。四個都測得到，repo 和 CI 都不變大；Windows 和 macOS 最後驗證時也跑同一個指令。
   - 不選只把 hls.js 放進 repo、每天在 CI 跑：3a 找到的三個問題出在 dash.js 和 videojs.org，hls.js 一個都沒碰到。
   - 不選四個都放進 repo：約 3 MB 別人的程式，要管授權和更新，CI 變慢。
   - 不選都不做：下次改到這裡時要重新寫一遍。
9. **影片沒寫色彩時，MSE 的一律當成 BT.709**，直接開檔案的照舊看高度（不到 720 當成 BT.601）。只說了用全部範圍的照舊是 JPEG 的（BT.601）；檔案或串流寫了什麼就照它。
   - 為什麼：播放器會自己換畫質，看高度的話，從 720p 換到 360p 時顏色會跳（量到的：同一個綠色從 216 變成 255）。小的那幾種多半是從高清縮小的，本來就該用 BT.709。
   - 和 Chromium 不完全一樣（2026-12-26 量的，`progress.md` 的「顏色」）：它的 MP4，和沒有色彩標記的 WebM，一律是 BT.709。WebM 有標記、裡面卻沒寫是哪一種時（`ffmpeg` 做的都這樣），它不管多高都當成 BT.601，高清的會偏色。這裡不分。
   - 不選兩種都看高度（Firefox）：只有一個規則，真的標清、又沒寫的影片猜得對；但是換畫質時顏色會跳。
   - 不選連檔案也一律 BT.709（沒有看到誰這樣做；Chromium 的註解說之後想拿掉看高度的猜法）：標清的檔案會和 Chrome、Firefox 都不同，要推翻 RFC 0264 的第 15 條。

## 待決定

無。

## 之後的可能

- 完整的字幕（WebVTT、`VTTCue`、排版、選單）：自己一份 RFC，從第 7 條的介面往上加。
- worker 裡的 `MediaSource`；`navigator.mediaCapabilities`。
- `:has()` 只重算可能受影響的元素：做了之後 YouTube 手動換畫質就和 Chrome 一樣快（量過，`progress.md` 的「換畫質時停不停」）。
- `ManagedMediaSource`：規範已經收了，Chromium 或 Firefox 也做的時候再看。

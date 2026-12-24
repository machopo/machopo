# RFC 0264：`<video>`

- 開始日期：2026-12-24
- 狀態：🚧 已排程：2026-12-24（已決定的事項第 1 到 10 條，第 1 段的都定了）
- 進度：`progress.md`
- 細節：`details.md`

## 摘要

[RFC 0258](../0258-media-roadmap/README.md) 路線圖的 V。網頁的 `<video>` 播得出 MP4（H.264）和 WebM（VP9），影音對得上，三個平台一樣。播放、拖曳、速度、事件和 `<audio>`（[RFC 0260](../0260-audio-element/README.md)）是同一套，這份加上畫面：大小和 `object-fit`、`poster`、控制列、全螢幕，和 script 拿得到畫面的 `drawImage`、`requestVideoFrameCallback`。

`media` 從同一個檔案拆出聲音和影像；影像在自己的一條 thread 上用 FFmpeg（[RFC 0259](../0259-ffmpeg-decoders/README.md)）解，照聲音的時鐘算出每一張該出現的時間，直接交給 Viz（[RFC 0261](../0261-video-frames/README.md)）。做完就到了路線圖的 M2；MSE（S）和硬體解碼（H）接在它後面。

## 動機

現況（`details.md` 的「machopo 的現況」）：

- `<video>` 是沒有行為的 `HTMLElement`：不佔位置，裡面的替代內容照樣顯示，方法和屬性都沒有。
- 要用的都做好了，只是沒有接起來：播放流程和時鐘只認得聲音，影像的解碼器只有自己的測試在用，Viz 收得下影片的畫面，但是只有測試和量測的程式在交。

目標：

1. `<video src>`、`<source>` 播得了 MP4（H.264，配 AAC、MP3、Opus、FLAC，或沒有聲音）和 WebM（VP9，配 Opus、Vorbis，或沒有聲音）；三個平台的格式和行為一樣。
2. 影音對得上：每一張出現在聲音的時鐘說的那次螢幕更新。喇叭自己晚的不算（已決定的事項第 1 條）。
3. main thread 忙的時候照樣播。
4. 解不過來的時候（4K、慢的 CPU）掉畫面，聲音不斷。
5. 沒有人看的影片（捲出畫面、分頁在背景）不解碼，聲音照樣播；回來時馬上有畫面。
6. 靜音的影片，使用者還沒碰過網頁也能自動播放。
7. `controls`、`poster`、全螢幕照 Chrome 的樣子。
8. script 拿得到畫面：`drawImage`、`createPattern`、`createImageBitmap`、`requestVideoFrameCallback()`、`getVideoPlaybackQuality()`。
9. 播放流程不知道畫面是誰解的、資料從哪裡來：H 只換解碼器，S 只換來源。

**不在範圍內**：

- 硬體解碼（H）、MSE（S）、把影片交給作業系統當一層（L3）。
- VP8、AV1、HEVC、10 bit、HDR、有透明度的影片（RFC 0258 第 2 條）。
- 子母畫面（picture-in-picture）、`<track>` 和字幕、`videoTracks`、`captureStream()`、`srcObject`、EME。
- `loading=lazy`、網址裡的 `#t=`：`<audio>` 也還沒有。
- 看影片時不讓螢幕變暗：三個平台各要接一個系統的 API，`navigator.wakeLock` 現在也只是模擬的。
- WebCodecs，和把影片畫進 WebGL、WebGPU：machopo 還沒有它們。
- wasm script 用這些 API（`dom_wasm` 的 WIT 不加）。

要解決的 `docs/limitations.md` 裡的限制：

- 「影音」：「`<video>`、`<track>` 是沒有行為的 `HTMLElement`」拿掉 `<video>`；`<audio>` 的 MP4「裡面有影像時，`duration` 是聲音的長度」。
- 「machopo 沒有行為的 HTML 元素」：拿掉 `<video>`。
- `<canvas>`：圖片和圖案的來源沒有 `<video>`。

## 設計概要

網頁的作者看到的：

```html
<video src="movie.mp4" controls poster="cover.jpg" width="640" height="360"></video>

<!-- 當背景或動圖用：靜音的不用等使用者碰過網頁 -->
<video src="loop.webm" autoplay muted loop playsinline></video>

<script>
  const video = document.querySelector("video");
  video.requestVideoFrameCallback(function draw(now, frame) {
    context.drawImage(video, 0, 0); // 剛剛出現的那一張
    video.requestVideoFrameCallback(draw);
  });
</script>
```

- 大小照 `width`、`height` 或 CSS；都沒有時是影片自己的大小，還不知道之前是 300 × 150。畫面保持比例放在裡面（`object-fit: contain`），空的地方透明。
- 還沒播之前顯示 `poster`，沒有的話是第一張畫面。

machopo 的使用者看到的：有 `controls` 的影片下面有一條控制列，可以拖、可以全螢幕；分頁切到背景時聲音照樣播，切回來畫面接著走；電腦太慢時畫面會跳，聲音不會斷。

之後改這部分程式的人看到的：

- 一個元素還是一個 player。一個檔案最多一條聲音、一條影像；時間只有一個，是聲音的時鐘。沒有聲音的檔案當成一直是靜音，走同一個時鐘。
- 影像多兩個介面：**解碼器**（一包壓縮的資料進去，一張畫面出來；現在是 FFmpeg，之後是硬體）和**畫面往哪裡去**（接下來是哪幾張、各在什麼時間；現在是 Viz，測試用假的）。`media` 因此照樣不依賴 `compositor` 和 `renderer`，不用頁面就測得到。

## 詳細設計

型別的名字是暫定的。沒有寫進「已決定的事項」的都是 2026-12-24 的看法，每一段開始時確認（「待決定」）。三家瀏覽器怎麼做在 `details.md` 的「三家怎麼做」。

### 什麼在哪裡

| crate | 對應的 Chromium | 放什麼 |
| --- | --- | --- |
| `media` | `media/filters`、`media/renderers` | MP4 和 WebM 的影像；影像的解碼器介面和 FFmpeg 的實作；解好的排隊、照時鐘給時間、丟掉來不及的 |
| `dom`、`dom_api`、`dom_js` | `core/html/media`、`modules/video_rvfc`、`modules/media_controls` | `HTMLVideoElement`；靜音的自動播放；`resize`；`requestVideoFrameCallback()`；控制列 |
| `style_resolver`、`layout`、`paint` | `html.css`、`layout_video.cc`、`video_painter.cc` | 元素的大小、`object-fit`、`poster`；影片在頁面上的位置 |
| `renderer` | `WebMediaPlayerImpl`、`VideoFrameCompositor` | 元素和 player 的接線；把 `media` 的畫面交給 `compositor` 的 `VideoStream`；有沒有人在看 |
| `compositor` | `cc::VideoLayer` | 只加旋轉；`protocol` 和 `viz` 不用改 |
| `canvas` | `modules/canvas` | 圖片的來源多一種：影片現在這一張 |
| `site`、`net`、`protocol` | — | 請求的 destination 多一種：`video` |

不加新的 crate 和外部依賴，不加 `unsafe`。renderer 的 thread：

| Thread | 什麼時候有 | 做什麼 |
| --- | --- | --- |
| `Media`（已經有） | 一個在載入或播放的元素一條 | 讀資料、拆檔案、解聲音；影像只拆不解 |
| `VideoDecoder`（新） | 一個在解影像的元素一條 | 推動影像：解、複製進共用記憶體、告訴 Viz 接下來是哪幾張；硬體解碼時（H）改成送封包、收畫面 |
| FFmpeg 的 | 解碼器自己開 | 同時解好幾張，或一張的好幾塊 |

### 一個檔案從頭到尾

1. 元素選來源、發請求，和 `<audio>` 一樣，只是 destination 是 `video`。
2. `Media` thread 認出格式，讀出兩條軌的設定、畫面的大小、長度（兩條裡長的那條）：`durationchange`、`resize`、`loadedmetadata`。
3. 照檔案裡的順序一包一包讀。聲音的當場解；影像的放進佇列。兩邊各先準備約 2 秒。
4. 影像的 thread 解出第一張，交給 Viz、停在那一張：`loadeddata`。
5. 開始播：聲音交出去，喇叭說「第幾個 frame 在什麼時間出來」，每一張畫面的時間就從它換算，連同號碼一起告訴 Viz。
6. Viz 照時間換畫面，回報換到了哪一張；player 照回報算掉了幾張，再解下一張。
7. 時鐘有變時（斷音、系統更正、改速度、拖曳、`loop` 接回開頭）重說一次還沒到的幾張的時間。
8. 兩條軌都到了最後才是播完：聲音先沒有的話，後面補靜音到影像結束。

### 讀和拆

- **一個讀的人，照檔案的順序拿兩條軌的封包**（已決定的事項第 5 條）。一般的檔案從頭讀到尾，一個連線。
- 檔案把兩條軌放得很開時（先放完影像才放聲音），一直照順序讀要把整條影像留在記憶體。照 FFmpeg 的規則：兩條軌的時間差在 1 秒以內照檔案的順序，超過就先讀時間比較早的，這時才會跳。超過 25 MiB 的檔案只留讀的地方附近的資料，所以跳的時候要連原本那個位置附近的一起留著，不然每次都要重新下載。請求也不能跟著每一包換位置：替一個位置拿夠了才換，另一個位置什麼都沒有時至少拿到 256 KiB 才換（量的結果在 `progress.md` 的「做過的檢查」）。
- **MP4 補上**：影像的軌（`avcC`、大小、`pasp` 的像素形狀、`tkhd` 的旋轉、`colr` 的色彩）、哪幾張是 key frame（`stss`，分段的看 `trun` 的旗標）、顯示的時間和解碼的順序不同（`ctts`）、影像的 edit list。
- **分段的 MP4 多長**：檔案沒說（`mehd`、`sidx`）時看最後面的目錄（`mfra`，`ffmpeg` 和 Chrome 的 `MediaRecorder` 都會寫），從它說的最後一段讀出結尾；`mfra` 說的位置跳的時候也用。都沒有才猜，照開頭 2 秒的大小：影像的第一張特別大，照第一段猜會差到十倍（30 秒的猜成 332 秒）。Chromium 不猜，打開時把全部的分段走過一次；網路上的長檔案那樣要發很多個請求。
- **WebM 補上**：影像的軌（`PixelWidth`、`DisplayWidth`、`Colour`）、block 的 key frame 旗標、照 `Cues` 找影像的 key frame。
- 解析的函式照舊只吃位元組，不管資料是自己去拿的還是推進來的（S）。
- 影像的佇列照時間（2 秒）和位元組（150 MiB）兩個上限停。
- **先下載多少跟著位元率**：領先 10 秒，最少 2 MiB、最多 50 MiB。一律領先 2 MiB（`<audio>` 原本的做法）聲音夠用，影片複雜的地方只有 0.5 到 1.7 秒（`details.md` 的「兩條軌放得多開、先下載多少」）。只要 metadata、還沒播的只拿 2 MiB：可能一直不播。
- **這台電腦裡的檔案**（`file:`、`blob:`）超過 25 MiB 時也只要後面那一段（三家都是），`file:` 因此看得懂 `Range`。25 MiB 以下的整個留著，一個請求拿完：頁面可能很快就把 `blob:` 的網址收回。

### 解碼

- **介面是用問的**（已決定的事項第 4 條）：交一包（帶顯示的時間）、問有沒有畫面、說沒有了、清空。`media_ffmpeg` 的 `VideoDecoder` 本來就是這四個。問的回答有三種：有一張、還要一包、還在做（做好了叫醒那條 thread；只有硬體會這樣回）。
- **一張畫面帶著**時間、大小、顯示時多大、色彩，和像素在哪裡：現在是記憶體裡的三個 plane，H 多一種只在 GPU 上的。後面那一種沒有 CPU 的像素，用到像素的地方都要能碰到「沒有」。
- **怎麼顯示的規則只寫在一個地方**（`VideoFrame::new`）：解碼器只說串流寫了什麼（大小、像素的形狀、矩陣、範圍），多大、什麼色彩由它決定，軟體和硬體解的看起來才會一樣。
- **給硬體解碼留的**（已決定的事項第 10 條）：建解碼器的方法由外面交給 player；交一包可以回「現在收不下」；「這個解碼器不行了」和「檔案壞了」是兩種錯誤；解碼器說得出最多給人拿著幾張。
- **換一個解碼器接著解時，不能從最後交給舊的那個 key frame 開始**：舊的可能已經收下它，前面的畫面還沒交出來，那幾張就不見了（寫 1c 的測試時碰到）。從最後一個時間已經到了的 key frame 開始就不會。
- **FFmpeg 開幾條 thread 照畫面的大小**（Chromium 對 H.264 的算法：1080p 開 3 條、4K 開 12 條、更小的 2 條，不超過 CPU 的數量）。同時播很多部時每部要不要少開幾條，第 2 段定。
- **解好再複製一次到共用記憶體**（已決定的事項第 7 條），用 RFC 0261 做好的 3 塊輪流。
- **中途換設定**：寫在串流裡的（畫面的大小、編碼的參數）解碼器自己處理，不用換一個。MP4 的目錄裡有第二種設定的（`stsd` 不只一種）播到換的地方為止，和 `<audio>` 一樣；Chromium 也沒有處理（它的 demuxer 不看 FFmpeg 給的新設定）。S 換畫質時才要建新的解碼器，到時做。
- **影像不會解的檔案整個當成不支援**，換下一個 `<source>`（已決定的事項第 8 條）：不認得的編碼、畫面太大的（一張超過 4096 × 2304 個像素，或一邊超過 8192，RFC 0261 第 8 條）、FFmpeg 說不支援的。聲音不會解、影像會解的照播，沒有聲音。

### 對時

- 一張畫面的時間從聲音的時鐘換算：這張在檔案裡的位置對應到送出去的第幾個 frame、那個 frame 什麼時候出喇叭。`audio_clock.rs` 現在就算得出來，改速度、接回開頭也包含在內。
- **聲音比影像短、中間缺一段、晚一點才開始的，都補靜音，時鐘從頭到尾是同一個**。原本寫的是聲音沒有了就換成系統的時鐘；換的那一刻兩個時鐘差的要補，拖曳、`loop`、改速度又要各做一次，補靜音就都不用。
- 整個檔案都沒有聲音時不開輸出，照系統的時鐘走，用 player 現在「沒有輸出」時的那一條路。
- **player 手上的狀態和解碼器、Viz 分開**：有哪幾張、現在是哪一張在 player 的鎖後面，解碼器和往 Viz 的那一頭只有影像的 thread 碰，等它們時不拿著鎖。解碼器卡住時，聲音、頁面、關掉元素都不受影響。
- **兩邊都夠了才開始走**：聲音有 200 ms，影像有第一張（後面 200 ms 內還有的也要解好）。開始走之後，時間就不等影像了（「來不及的時候」）。
- 告訴 Viz 的每次都是全部：現在這一張和後面排著的，換掉之前說的。時間還算不出來的（聲音還沒讀到那裡）先不說。
- 還沒播就先顯示第一張（`readyState` 要到 `HAVE_CURRENT_DATA` 就要有它），所以 GPU process 第一次畫影片要做的準備（可能超過一個 frame，RFC 0261 的 `progress.md`）多半在播之前就做完了。原本打算等 Viz 說第一張真的出現了才開始播；先不做，第 2 段量 1080p 60 fps 時看開頭有沒有漏再說。
- 拖到哪裡就準確地停在哪一張：從前面的 key frame 解起，中間的不顯示。

### 來不及的時候

- 解好的固定排 4 張（解碼器說它最多給人拿著幾張時，比那少一張，最少 2 張）。解好時，時間已經過了、後面又有更新的一張：不複製、不交，算掉了一張；沒有更新的就照樣顯示。
- **解碼慢，聲音不等**（已決定的事項第 6 條）。排著的都過期了，就先不把沒有別張會用到的畫面交給解碼器（H.264 看 `nal_ref_idc`），排回 2 張再恢復。拖曳時也一樣：到目的地之前、沒有別張用到的不解。
- 下一個 key frame 的時間到了還沒追上：中間的封包丟掉、解碼器清空，從那個 key frame 接。
- 資料沒到（網路慢）就兩個一起等，發 `waiting`，和 `<audio>` 現在一樣。

### 沒有人看的時候

- compositor 已經會告訴播放流程看不看得到（`VideoEvent::Visible`）。看不到時不解影像，聲音和時間照走。
- 壓縮的封包從最後一個時間已經到了的 key frame 起留著，回來時從它解到現在的位置，不用重新讀檔案（Chromium 和 Firefox 回來時要 seek 一次）。1d 已經做了一半：解碼器可能中途不行的（[RFC 0265](../0265-hardware-decoding-windows/README.md) 的硬體）才留，換成軟體時從那裡接；GPU process 重開、只在 GPU 上的畫面不見了時也是。FFmpeg 的不留，第 2 段要用時再改成都留。
- script 正在拿它的畫面時照樣解：最近畫進過 canvas、有等著的 `requestVideoFrameCallback()`。
- 分頁在背景、又沒有聲音的影片要不要整個暫停（Chromium 會，連 `pause` 事件都發；Firefox 只停止解碼），第 2 段開始時定。

### 元素和頁面

- **`HTMLVideoElement`**：`width`、`height`、`videoWidth`、`videoHeight`、`poster`、`playsInline`、`getVideoPlaybackQuality()`、`requestVideoFrameCallback()`、`cancelVideoFrameCallback()`；`resize` 事件。其他的都在 `HTMLMediaElement`，已經有。
- **大小**：replaced 元素，和 `<img>`、`<iframe>` 走同一條路。`videoWidth`、`videoHeight` 是旋轉和像素的形狀都算進去之後的；中途換大小時發 `resize`、重新 layout。
- **畫面**：`paint` 只留一個位置，合成時變成 `Layer::Video`，和別的 process 的 `<iframe>` 同一種做法。layer 的範圍就是 `object-fit` 算出來的位置，超出元素的部分由元素自己的 clip 切掉（Chromium 的 `VideoPainter`），所以 `VideoLayer` 不用另外帶畫面在哪裡。換一張畫面不經過 style、layout、paint。
- **旋轉**（手機拍的 MP4）：`VideoLayer` 多一個欄位，compositor 把 quad 的矩陣轉過去（Chromium 的 `VideoLayerImpl::AppendQuads`），像素不動。原本打算 Viz 畫的時候轉；那樣 `protocol` 要多帶一個值，Viz 也多一種畫法，而 quad 本來就帶著矩陣。
- **色彩**先聽串流的，再聽檔案的；像素的形狀反過來（Chromium 都是這個順序）。H.264 兩邊都沒寫時，高度不到 720 當成 BT.601，其他的 BT.709（Chromium 和 Firefox 都是）；只說了用全部的範圍，是 JPEG 的（BT.601）；寫著 GBR 的 4:2:0 當成 BT.709 的 limited range，不管它說什麼範圍。8 bit 的 BT.2020 很少見，Viz 只有前面兩種，先當成 BT.709 畫，寫成限制。
- **自動播放**照 Chromium（已決定的事項第 9 條）：靜音的 `<video>` 不用使用者碰過網頁；靠 `autoplay` 屬性開始的，看得到才播、捲出去就停；沒碰過網頁時 script 取消靜音，影片會暫停。看不看得到用引擎自己的 `IntersectionObserver`，和 `loading=lazy` 的圖片一樣。
- 搬到別的文件時從頭載入，和 `<audio>` 現在一樣（Chromium 也是）。

### script 拿畫面

- `drawImage(video)` 畫的是現在該顯示的那一張。軟體解的，player 本來就要留著它的像素（GPU process 重開時要重新交），要的時候才在 CPU 上換成 RGBA。硬體解的沒有像素，怎麼拿由 RFC 0265 的第 3 段定。
- 別的網站的影片（沒有過 CORS）讓 canvas 變成 tainted，規則和圖片一樣。
- `requestVideoFrameCallback()` 照 Viz 的回報：有新的一張出現之後，在下一次更新畫面時、`requestAnimationFrame` 的前面叫。

### 安全和邊界

- 請求的檢查和 `<audio>` 走同一段程式：CSP 的 `media-src`、Mixed Content、CORP、COEP、ORB。只有 `Sec-Fetch-Dest` 不同。
- 解碼在 renderer 的 sandbox 裡（RFC 0258 第 5 條）；壞的封包是 `MEDIA_ERR_DECODE`，不讓 renderer 結束。
- 上限：畫面的大小、佇列的位元組、thread 的總數；GPU 記憶體和影片的數量 RFC 0261 已經有。
- renderer 送給別的 process 的東西，新的只有 destination。

### 測試

- **`media`**：每種檔案拆出來的封包、時間、key frame 和 `ffprobe` 說的比；解出來的順序和時間；拖到每一張；兩條軌長短不一、放得很開、中途換大小；壞掉和截斷的檔案不 panic。
- **對時**：假的輸出、手動走的時鐘、解得很慢的假解碼器，看交出去的每一張和它的時間：正常、斷音、改速度、拖曳、`loop`、落後時跳到哪裡。不等真的時間。
- **整條路**：同一個時間點有閃光和嗶聲的檔案，比 Viz 說那一張出現的時間和假的音效裝置收到嗶聲的時間。`browser` 的整合測試，多 process 的也跑。
- **WPT**：`html/semantics/embedded-content/the-video-element`、`media-elements` 裡用 `<video>` 的、`video-rvfc`、`media-playback-quality`、`css/css-images` 的 `object-fit`，和 CSP、Mixed Content、`fetch` 裡相關的（`details.md` 的「WPT」）。
- **順不順**：`bench.py video` 加上播真的 `<video>`，1080p 60 fps 在三個平台的真視窗裡不掉畫面。它現在用的假播放器（`crates/shell/tests/it/videos.rs`）留著：RFC 0265 的前兩段靠它交畫面。
- **手動**：真的看一部有人說話的影片，三個平台各一次。
- 情境和 `about:demo`：控制列、全螢幕、捲出去再回來。

### 分階段

每一段可以各自 merge，做完都有網頁看得到的差別。Windows 和 macOS 的驗證留到最後一起做。

1. **MP4 播得出來**：兩條軌、影像的解碼器和它的 thread、對時、拖曳、`loop`；`HTMLVideoElement`、大小、`object-fit`、`Layer::Video`；請求的 destination；靜音的自動播放。這一段最大，做的時候再切成小步，`media` 裡不用頁面的部分先做。
2. **WebM，和省著用**：VP9；沒有人看時不解碼、同時很多部；量 1080p 60 fps 和 HTTP cache 夠不夠。
3. **控制列、`poster`、全螢幕**。
4. **script 拿得到畫面**：`drawImage`、`createPattern`、`createImageBitmap`、`requestVideoFrameCallback()`、`getVideoPlaybackQuality()`。

全部做完之後在 Windows 和 macOS 上要看的：影音對得上、1080p 60 fps 順不順（macOS 上 RFC 0261 用計時器當螢幕量時偶爾頓一下，原因沒有找到）；macOS 上再量 AirPods 和 HDMI 漏算多少（已決定的事項第 1 條）。

## 缺點

- **只有軟體解碼**：比 Chrome 耗電，4K 在一般的筆電上多半不順，要等 H。
- **每個在播的影片多一條 thread**，再加上 FFmpeg 的 2 到 12 條。
- **每一張在 CPU 上複製兩次**：解碼器到共用記憶體、共用記憶體到 GPU 的上傳區。
- **player 變複雜**：現在整個建立在「有一條聲音」上，要改成時間和聲音分開、最多兩條軌。動到的是 `<audio>` 正在用的程式。
- **聲音會比畫面晚一點**：看裝置，2 到 39 ms（已決定的事項第 1 條）。
- 旋轉是為了手機拍的影片，在 compositor 多出來的一個矩陣。

## 理由和其他做法

完整的比較在 `details.md` 的「沒選的做法」。

- **兩條軌各讀各的**（Firefox）：每一條的程式簡單，檔案把它們放得很開也不怕；但是要先有一個能同時服務好幾個位置的快取。
- **影像在 `Media` thread 上解**：少一條 thread；但是讀資料會停下來等網路，等的時候已經下載的影像也不解。
- **所有影片共用一組 thread**（Firefox）：影片很多時每部省一條，要先有一套可以停下來等的 thread pool。
- **直接解進共用記憶體**（Firefox）：省一次複製，要改共用記憶體的分法，加 `unsafe`。
- **畫面晚了就兩個一起停**（Chromium）：每一張都看得到，但是聲音會斷。
- **畫面晚了就等下一個還沒到的 key frame**（Firefox）：聲音不斷，接上之後對得準，但是畫面會停住好幾秒。
- **不做**：M2、S、H、L3 都等它；網頁上的影片現在一部都播不了。

## 先例

`details.md` 的「三家怎麼做」。照 Chromium 的：一個讀的人照檔案的順序、時鐘跟著聲音、thread 的數量、自動播放的規則、`<video>` 搬到別的文件從頭載入。照 Firefox 的：把接下來的幾張和時間直接交給合成的一方（RFC 0261 第 2 條）。照 ExoPlayer（Android）的：解不過來時丟掉沒有別張會用到的封包，再不行就從剛過的 key frame 接。都不照的：沒有人看時封包留著，回來不用 seek。

## 已決定的事項

2026-12-24 確認：

1. **喇叭自己晚的不補，三個平台都一樣，寫成已知的限制**。聲音實際出來的時間比 machopo 以為的晚：Linux 內建喇叭約 2 ms，macOS 內建喇叭約 12 ms，Windows 上 DELL 螢幕的耳機孔 5 到 12 ms、Realtek 的耳機孔 32 到 39 ms（`../0260-audio-element/details.md` 的「原型量到的」）。畫面因此比聲音早這麼多。
   - 為什麼：聲音晚的時候不容易發現，廣播的建議是晚 45 ms 以內，一般人要晚到約 125 ms 才注意到（`details.md` 的「聲音晚多少看得出來」）；量到的都在裡面。
   - 不選在 macOS 上向系統問漏掉的那一段（Chromium 和 Firefox 的做法）：`cpal` 0.18.2 和它的 `master` 都沒有算，要 fork 它，或在不能有 `unsafe` 的 `audio` 裡自己呼叫系統，換到的只是看不出來的 12 ms。RFC 0260 的「之後的可能」原本打算這樣補，查了之後改掉。
   - 不選在 Windows 上寫死一個數字：系統沒有說晚多少，在別的裝置上就會補過頭。Chromium 和 Firefox 在 Windows 上也沒有補。
   - 之後要補很容易：這個延遲只從 `crates/audio/src/cpal_device.rs` 的一個地方進來，播放流程和 `<video>` 不用改。這份最後在 macOS 上驗證時順便量 AirPods 和 HDMI，漏得多就做。
2. **範圍和分四段照這份寫的**：目標和「不在範圍內」在「動機」，四段在「分階段」：MP4 播得出來；WebM 和省著用；控制列、`poster`、全螢幕；script 拿得到畫面。每一段各自能 merge，其他的設計仍然是看法，每一段開始時定。
   - 為什麼：做完時一般網頁的影片都能用，而且每一段都有網頁看得到的差別。
   - 不選只做前兩段：最快到 S（MSE），但是 `<video controls>` 沒有按鈕可以按，之後還要再開一份。
   - 不選連字幕、子母畫面、看影片時不讓螢幕變暗一起做（三家都有）：工作多很多，S 和 H 跟著延後；它們不影響影片播不播得出來，之後可以各自做。
3. **每部影片一條自己的 thread 推動影像**（第 1 段）。`Media` thread 照舊讀檔案、拆、解聲音，把影像的封包交給它；解碼器是它一個人的，別的 thread 碰不到。FFmpeg 內部開幾條照 Chromium 對 H.264 的算法，VP9 也用同一張表：1080p 3 條、1440p 5 條、4K 12 條，至少 2 條，不超過 CPU 的數量。
   - 為什麼：`Media` thread 會停下來等網路，追進度時一張很慢的畫面會佔住叫解碼器的那一條，最久量到 82 ms（4K）。分開之後，等網路時已經下載的畫面照樣解，解得慢也拖不到聲音。S 只換讀的那一邊，H 只換解的那一邊；硬體中途失敗時，同一條 thread 換一個解碼器接著解。和 `<audio>` 的每個元素一條 `Media` thread 是同一種做法。
   - 為什麼開這麼多條：照 60 fps 播時多開幾乎不多花 CPU，少開會來不及（`details.md` 的「一部影片要幾條 thread」）。花的是記憶體：4K 開 12 條約 320 MB，開 4 條約 140 MB。
   - 不選在 `Media` thread 上一起解（Chromium 的 H.264；它讀檔案在另一條）：等網路時畫面會先停住。硬體解碼時也一樣，等的時候既送不出封包，也收不到畫面。
   - 不選所有影片共用一組（Firefox；Chromium 寬 1024 以上的 VP9）：它們本來就有可以停下來等的 thread pool，machopo 沒有。省下的只有每部一條，FFmpeg 自己的 2 到 12 條照樣每部各一份；換成硬體之後那一組幾乎沒事做。
   - 不用 `rayon`：平行的部分在 FFmpeg 裡，它自己開 thread，沒有地方可以換掉；外面這一條常常要停下來等。不用 Tokio：解一張 3 到 80 ms，會卡住同一條上的其他工作。只剩硬體解碼時 Tokio 才合適，但是軟體解碼一直都在（`details.md` 的「影像在哪條 thread 上」），會變成兩種寫法。
   - 代價：每部在播的影片多一條 thread，硬體解碼時大多在睡（Linux 上一條約 8 KiB）。
4. **影像的解碼器用問的**（第 1 段）：送一包，再問有沒有畫面；回答是「有一張」「還要一包」或「還在做，好了會叫醒你」。中途換設定時，舊的解完再另外建一個。第 1 段就寫一個行為像硬體的假解碼器來測：晚一點才回、同時好幾張在路上。
   - 為什麼：軟體是當場解完，硬體是晚一點才從別的 process 回來，兩種都能用同一套流程。解碼器只屬於那一條 thread，不用鎖，程式照順序讀下來；和 `ipc::data_pipe` 是同一種寫法（讀到「還沒有」就睡，有了再叫醒）。FFmpeg 自己和 Windows 的 Media Foundation 也是這樣。
   - 不選解好時通知（Chromium 的 callback、Firefox 的 promise、WebKit 兩種都用）：它們推動解碼的 thread 是 event loop，收通知很自然；第 3 條選的是一條直直跑的 thread，要多加鎖或改成 event loop，拖曳和關掉之後才到的通知還要另外擋。
   - 不選先照聲音的（沒有「還在做」）：做硬體解碼時介面和流程都要改，違反 RFC 0258「播放流程不知道是誰解的」。
   - H 要加的只剩「失敗就換成軟體」：從留著的封包重新餵。播到一半也換（RFC 0265；Firefox 也是，Chromium 只在還沒解出第一張時換）。
5. **`Media` thread 照檔案裡的順序拿兩條軌的封包，差超過 1 秒時先拿比較早的那條；先準備多少照 Chromium**（第 1 段）。兩條軌各先準備 2 秒；影像還沒解的封包最多 150 MiB，超過就當成檔案到那裡結束。檔案先下載 10 秒：平均位元率乘上播放的速度（不到 1 倍的照 1 倍），最少 2 MiB、最多 50 MiB。
   - 為什麼：一般的檔案兩條軌最多差 0.8 秒，照順序讀完全不用跳；WebM 本來就只能照順序拆。播放流程只看得到兩個佇列，S 推進來的封包放進同樣的佇列。
   - 放得很開的大檔案要在兩個地方來回，快取同時留著兩個位置附近的資料，不重複下載。
   - 不選兩條軌各一個讀的人（Firefox）：放得很開的檔案比較順，但是下載要同時服務兩個位置，WebM 同一段要拆兩次，還多一條會停下來等網路的 thread。
   - 不選先下載 60 秒（Firefox）：它存在硬碟上，我們存在記憶體裡，8 Mbps 的影片 60 秒就是 60 MB。
   - 代價：位元率照整個檔案平均，複雜的地方撐不到 10 秒（量到最少 3.7 秒）。
6. **電腦解不過來時聲音不停**（第 1 段）：晚到的畫面照樣顯示；晚了就先不解沒有別張會用到的；下一個 key frame 的時間到了還沒追上，就從它接。解好的固定排 4 張。
   - 為什麼：聲音斷掉最明顯。模擬慢的電腦播 12 秒的 4K 60 fps（解碼 0.7 倍），聲音沒有斷、每秒看得到 41 張、同一張最多停 0.1 秒（`details.md` 的「解不過來的時候」）。Google 在 Android 上的 ExoPlayer 也是這兩條規則。
   - 兩條規則都只是哪些封包不交給解碼器，解碼器不用知道，換成硬體解碼、接上 S 都照用。
   - 不選畫面斷了 1 秒就兩個一起停（Chromium）：一直太慢的電腦停停走走，同樣的 12 秒聲音斷了 7 次。
   - 不選等下一個還沒到的 key frame（Firefox）：畫面最久停 1.8 秒，慢很多時停 3.9 秒。
   - 為什麼排 4 張：量過 4 到 10 張看不出差別，4K 一張要 12.4 MB。Chromium 也從 4 張開始；它加到 8 張是為了停下來緩衝時多存一些，這裡不停，所以不加。Firefox 軟體解碼時排 10 張。
   - 代價：`libvpx` 編的 VP9 沒有可以丟的畫面，慢的電腦播對話時嘴型最多差 1.9 秒，到下一個 key frame 才對回來。
7. **解好的畫面複製一次到共用記憶體**（Chromium 的做法；第 1 段）：FFmpeg 解在自己的記憶體裡，複製到 RFC 0261 的 3 塊之一，再交給 Viz。
   - 為什麼：60 fps 時複製只多用一個核心的 1.2%（1080p）和 7%（4K），解碼本身是 35% 和 70%。不加 `unsafe`，解碼器和 GPU process 互不影響。
   - 不選直接解進共用記憶體（Firefox）：解碼器要留著前面的畫面當參考，1080p 一部約要 12 塊、4K 約 20 到 33 塊，共用記憶體的分法要重做，還要新的 `unsafe`（`details.md` 的「直接解進共用記憶體」）。省得到的是 4K，但 4K 真正的解法是硬體解碼，那時畫面本來就在 GPU 上。
   - 之後要改只動解碼器拿記憶體的方式和共用記憶體的分法，播放流程不變。
8. **`<video>` 的檔案影像不會解時，整個當成不支援**（Firefox 和 WebKit 的 GStreamer 版的做法；第 1 段）：換下一個 `<source>`，沒有下一個就是錯誤。
   - 為什麼：網頁常放好幾個檔案讓瀏覽器挑，沒在 `type` 寫明編碼的要下載了才知道會不會解。整個當成不支援才換得到下一個，網頁也收得到錯誤。這裡只有 H.264 和 VP9，比 Chrome 更容易碰到。
   - 不選只播聲音（Chromium）：停在第一個檔案，後面明明有能播的卻沒有畫面，網頁也不知道。
   - 代價：只放一個檔案的網頁連聲音都沒有。
   - 反過來，影像會解、聲音不會解（AC-3 這些）的照播畫面、沒有聲音，Chromium 和 Firefox 都是。`<audio>` 放影片檔時不看影像會不會解，和現在一樣。
9. **自動播放照 Chromium**（第 1 段）：使用者還沒碰過網頁時，只有靜音的 `<video>`（`muted`，或音量是 0）可以自己播。寫 `autoplay` 的看得到才播，捲出去就暫停，捲回來從停的地方接著播；script 叫 `play()` 的不看位置。沒碰過網頁時 script 取消靜音，影片會暫停。命令列允許自動播放時（WPT 用的）都不管。
   - 為什麼：看不到的不解碼，也不再下載，一頁有很多部影片時差別最明顯。能不能播看標記就知道，不用等檔案載入。
   - 取消靜音會暫停，三家都一樣。
   - 不選 Firefox 的（靜音或沒有聲音的 `<video>`、`<audio>` 都可以，捲到哪裡都播）：看不到的照樣下載、讀檔案；有沒有聲音要等設定讀出來才知道，同一個 `play()` 早叫晚叫答案不同。
   - 代價：沒有聲音的檔案忘了標 `muted` 不會自己播；捲動時網頁收得到 `pause`、`play`。
10. **解碼器的介面給硬體解碼留六件**（第 1 段）。[RFC 0265](../0265-hardware-decoding-windows/README.md) 同時在做，它的第 3 段把硬體解碼器接到這個介面上：
   - 建解碼器的方法由外面交給播放流程，和 `AudioSinkFactory` 一樣。`media` 只帶 FFmpeg 的那一種；硬體的在 `renderer`，`media` 建不出來。
   - 拿不到畫面時分得出「還要一包」和「還在做」，做好了叫醒影像的 thread（第 4 條）。
   - 交一包時可以回答「現在收不下，等一下再交」。硬體在路上的包有上限，滿了的時候影像的 thread 不能停在那裡等，不然暫停和拖曳也跟著等。
   - 解碼器隨時可以說「這個解碼器不行了」，剛建好、一張都沒解出來時也可以。它和「檔案壞了」是兩種錯誤：前者換軟體的接著播，後者才是 `MEDIA_ERR_DECODE`。
   - 一張畫面可以只在 GPU 上，丟掉它就是還給解碼器。GPU process 重開時重新交畫面、`drawImage`，都不能假設一定有像素。
   - 解碼器說得出最多給人拿著幾張，播放流程不等比它多的。硬體的打算最多 8 張；這裡固定排 4 張（第 6 條）。
   - 為什麼：少留一件，硬體解碼接上時就要回頭改播放流程，違反 RFC 0258「播放流程不知道是誰解的」。第 1 段的假解碼器照這六件測。
   - 介面寫好（1c）就先 push `0264`，不等 merge，RFC 0265 那邊對一次。

## 待決定

每一段開始時只定那一段的。括號裡是 2026-12-24 的看法。

第 2 段：

- VP9 沒寫明的色彩：Firefox 一樣以 720 為界，Chromium 不猜，最後畫成什麼沒有查。
- 背景分頁裡沒有聲音的影片：暫停，或只是不解碼。
- 沒有人看時留封包，或照 Chromium 和 Firefox 過一段時間才停、回來時 seek（留封包）；最多留多少。
- 同時很多部時 thread 怎麼分。
- HTTP cache 夠不夠：一個檔案最多留 cache 的 1/8，Windows 上是 40 MiB，約 1 分鐘的 1080p。不夠的話要不要給影音另外一份。

第 3 段：

- 控制列照 Chrome 哪些部分、什麼時候藏起來；全螢幕時怎麼擺。

第 4 段：

- `drawImage` 拿時鐘說的那一張，或 Viz 回報的那一張（時鐘說的）。
- 大量用 `drawImage` 的頁面要不要在 GPU 上轉（先在 CPU，量過再說）。

## 之後的可能

- 路線圖的 S（MSE）、H（硬體解碼）、L2、L3。
- `<track>` 和字幕（WebVTT）：自己一份 RFC。
- 子母畫面；看影片時不讓螢幕變暗，連同 `navigator.wakeLock` 一起做成真的。
- `loading=lazy`、`#t=`：和 `<audio>` 一起做。
- 解碼器直接解進共用記憶體：等 S 或 H 要改共用記憶體的分法時再看。
- 喇叭晚的補償（已決定的事項第 1 條）。

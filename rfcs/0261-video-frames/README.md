# RFC 0261：影片的畫面進得了 Viz

- 開始日期：2026-12-22
- 狀態：✅ 已完成：2026-12-23
- 細節：`details.md`；進度和驗收：`progress.md`

## 摘要

[RFC 0258](../0258-media-roadmap/README.md) 路線圖的 L1。軟體解碼出來的畫面（YUV，8 bit 的 4:2:0）經過重複使用的共用記憶體上傳到 GPU process，成為一張 shared image。頁面只留一個影片的位置（compositor 的一種新 layer）；接下來要顯示哪幾張、各在什麼時間，由播放流程直接告訴 Viz，不經過 main thread 和 compositor thread。Viz 每個 frame 照時間挑一張，畫的時候把 YUV 換成 RGB。

網頁上還看不到影片：`<video>` 是路線圖的 V。這份用測試的畫面和假的播放流程驗證。

## 動機

做之前（`details.md` 的「做之前的 machopo」）：

- shared image 只有 RGBA8，從 renderer 來的一張最多 256 KiB（一塊 tile）。1080p 的一張 4:2:0 是 3.1 MB。
- compositor 的 layer 只有 `Picture` 和 `Surface`，都要 main thread commit 才換內容。
- Viz 的 quad 只取樣一張 RGBA 的 texture，沒有 YUV。

目標：

1. renderer 的任何一條 thread 能把一張 YUV 的畫面交給 Viz，顯示在頁面留的位置。
2. main thread 或 compositor thread 忙的時候，影片照樣換畫面。
3. 影片用的共用記憶體和 GPU 記憶體有自己的上限，不擠掉 tile。
4. 顏色對：BT.601、BT.709，full 和 limited range。
5. 截圖、`CopyOutput`、圓角、`opacity`、transform、`filter` 對影片 layer 都和對其他 layer 一樣。
6. 硬體解碼（路線圖的 H、L2）接上來時，layer、quad 和換畫面的規則不用改：它只多一種 shared image 的來源。

**不在範圍內**：

- `<video>` 元素、解碼、影音對時（算出每一張該在什麼時間顯示）、`drawImage(video)`：V。
- 背後是作業系統 buffer 的 shared image、NV12、fence：L2。
- 影片交給作業系統當一層：L3。
- 10 bit、4:2:2、4:4:4、有透明度的影片、HDR、BT.2020。
- 色彩管理：machopo 整個畫面都還沒有，影片照樣當成 sRGB 顯示。
- Windows 上 GPU process 拿著 renderer 的 process handle（路線圖的 K）：這份照現在的方式給共用記憶體。

要解決的 `docs/limitations.md` 裡的限制：無。那裡沒有寫影片的畫面（它只寫 `<video>` 沒有行為，由 V 拿掉）。

## 設計概要

之後做 V 的人看到的（`compositor`）：

```rust
// 解碼的 thread：解好一張就上傳，拿回一張 shared image。沒有空的
// 共用記憶體就等。memory 是這個 process 的影片共用的額度，滿了是
// Err(NoVideoImage::NoMemory)，不等。
let image = images.create_video(&memory, size, color_space, planes)?;

// 播放流程：開一部影片，聽它顯示了哪一張、看不看得到、GPU 沒了。
// 聽的可能在別的 thread 上，只能轉交。
let stream = images.open_video(move |event: VideoEvent| { /* … */ })?;
// 接下來的幾張和各自的時間，取代上次說的；空的就停在現在這一張。
stream.set_frames(&[(image, show_at), /* … */]);

// main thread：頁面上的位置，只在位置、大小這些改了時 commit。
Layer::Video(VideoLayer { stream: stream.id(), .. })
```

- 換畫面不用 commit，compositor 也不用為它要 `BeginFrame`、重送頁面的 frame。
- 影片在畫面外或分頁隱藏時，compositor 告訴播放流程，它可以不再上傳。
- Viz 換了一張時回報是哪一張、什麼時候：V 用它算丟了幾張，做 `requestVideoFrameCallback`。
- GPU process 重開之後，播放流程把現在這一張重新交一次，暫停的影片不會變成空白。

## 詳細設計

### 什麼在哪裡

| crate | 對應的 Chromium | 改什麼 |
| --- | --- | --- |
| `protocol` | `viz::SharedImageFormat`、`TextureDrawQuad`；影片的 stream 沒有對應的（Firefox 的 `ImageBridge`） | shared image 的格式、每個 plane 的位置和行距、色彩；stream 的編號、「接下來的幾張」和回報的訊息；影片的 quad；大小和額度的上限；給影片的 region |
| `viz` | `SkiaRenderer` 取樣 YUV 的那一段；挑哪一張沒有對應的（Firefox 的 `WebRenderImageHost`） | 三張 `R8Unorm` 的 texture、換成 RGB 的 shader、影片自己的額度；每個 stream 的幾張、照時間挑、回報 |
| `compositor` | `cc::VideoLayer`；播放流程的介面沒有對應的（Firefox 的 `ImageContainer`） | `Layer::Video`；`VideoStream`：收影片的畫面和時間，把顯示了哪一張、看不看得到、GPU 沒了告訴播放流程 |
| `viz_platform` | `viz::DelayBasedTimeSource` | 軟體的 vsync 的 tick 帶著它該到的時間，不是被叫醒的時間 |
| `browser` | `GetGpuMemoryPolicy` | 影片的額度（`gpu_memory`），和現在的上限一起放進 `VizInit` |

不加新的 crate、thread 和外部依賴，不加 `unsafe`。`compositor` 直接依賴 `ipc`（之前經過 `protocol`）：播放流程說的時間是它的 `TimeTicks`。

### 一張畫面從頭到尾

1. 解碼的 thread 向 `SharedImages` 要一塊影片的 region，沒有空的就等：Viz 落後時解碼跟著慢，在路上的像素不會多過 region。
2. 把 Y、U、V 一行一行複製進去，送 `CreateSharedImage`（號碼、大小、格式、三個 plane 的位置和行距），拿回 `ClientSharedImage`。號碼、銷毀、和 frame 的先後都和 tile 一樣（同一條通道，不用同步的 token）。
3. Viz 檢查、把每個 plane 放進 GPU 的上傳區、還回 region。畫面還沒顯示，像素已經在 GPU 上。
4. 播放流程送「這個 stream 接下來是這幾張、各在什麼時間」（`VideoStream::set_frames`），只帶號碼。時間變了（聲音的時鐘有偏差、改速度、拖曳）就再送一次，整份取代；暫停送空的，畫面停在現在這一張。
5. 每個 vsync，Viz 替畫面上的每個 stream 挑一張：時間到了的裡面最後的一張。和上一個 frame 不同才重畫。
6. 頁面的 frame 裡，影片的 quad 只寫 stream 的編號。Viz 取樣挑到的那一張的三個 plane、換成 RGB，再照其他 quad 一樣套圓角、不透明度和混合。
7. Viz 告訴播放流程換到了哪一張、大約什麼時候出現在螢幕上。
8. `VideoStream` 放掉這張（什麼時候可以放，見「已決定的事項」第 12 條）、播放流程自己也不拿著、畫著它的 frame 也畫完之後，texture 還給 Viz 的池子。

一張畫面大約 4 則訊息（建立、接下來的幾張、銷毀、回報），和重畫一塊 tile 差不多（`docs/hot-paths.md` 的表裡重畫一塊 tile 的那一列），但是沒有一則要等 main thread 或 compositor thread。像素在 CPU 上複製兩次：解碼器到 region、region 到上傳區。

### shared image 的格式（`protocol`）

- `CreateSharedImage` 多一個 `SharedImageFormat`：`Rgba8Premul`，或帶著三個 plane 和色彩（矩陣和範圍）的 `I420`。不加進 `ResourceFormat`：那是 frame 裡的 resource 的格式，影片的畫面不是 frame 的 resource，由 stream 顯示。L2 再加 `NV12`。
- `CreateSharedImage` 帶每個 plane 的**位置和行距**，不假設像素緊密排列：FFmpeg 解出來的每一行後面有空白，GPU 的上傳要 256 的倍數。這樣之後讓解碼器直接解進 region（V 評估）時，格式不用改。`I420Layout::for_size` 是 machopo 自己寫的那種：每一行補到 256 的倍數，放不下 16 MiB 時（又高又窄的）緊密排列。
- **一張 shared image 三個 plane**，不是三張：一個號碼、一份額度、一起成功或一起失敗。
- 奇數的長寬照 4:2:0 的規則，色度的兩邊除以 2 進位（和 F 的 `VideoFrame` 一樣）。
- 檢查（`check_shared_image`，兩邊共用，不 panic）：長寬不是 0、不超過影片的上限；行距不小於那個 plane 的寬；三個 plane 都在給的位元組裡、互不重疊。不對的是壞訊息。

### 共用記憶體和額度

region 有三個現成的行為要小心（`details.md` 的「region 的三件事」）：選塊是「放得下的最短的一塊」、tile 和影片會用同一個池子；GPU process 給出去的 region 不會收回；到了上限還要一塊更大的，會一直等下去。所以：

- **影片的 region 一律 16 MiB，一個 renderer 最多 3 塊**，第一次有影片時才要。16 MiB 放得下 4096 × 2304 的 4:2:0，畫面變大變小都用同一塊，不會因為換畫質而用完。沒寫過的部分不佔實體記憶體：1080p 的影片三塊合計約 9.5 MB（Windows 上 commit 照整塊算，48 MiB；`details.md` 的「region 的三件事」）。
- **上限和 tile 的分開算**：tile 的 64 MiB 不變，影片另外 48 MiB。tile 要不到影片的那一份，影片也不會因為 tile 多要了幾塊就等不到。
- 大塊只給放不進別的 region 的資料：tile 不會拿走一塊空的影片 region。compositor 要 region 時一律說 16 MiB，不說畫面實際多長，所以小的畫面也不會拿 tile 的。
- 兩條通道都有：renderer 直接到 GPU process 的，和到 Browser 的控制通道（Viz 是 Browser 的 thread 時走這條）。**代價**：renderer 送給 Browser 的內容超過 16 MiB 時不再有放得下的 region（之前是 64 MiB），8 到 16 MiB 的和影片共用那 3 塊。放不進去的，要轉交給別的 renderer 的（window 的 `postMessage`、`BroadcastChannel`、還沒有專用通道的 `MessagePort`）留在送的一方，由 Browser 經 data pipe 拉過去，拉完之前送的 renderer 當掉就沒了；給 Browser 自己的放在訊息裡。32 MiB 的 `postMessage` 慢約 4%（`progress.md`）。Browser 送給 renderer 的、兩個 renderer 之間專用的通道不受影響。
- 上傳區收走像素之後 region 就空了，所以 3 塊夠同一個 renderer 裡的幾部影片輪流用。
- **GPU 的記憶體**：`SharedImageLimits` 多影片的一份，每個 renderer 512 MiB；renderer 自己最多用一半，超過時不交那一張（畫面停在前一張），守規矩的 renderer 不會走到壞訊息。和 tile 一樣，Viz 對超過的當成壞訊息。renderer 這一半記在 `VideoMemory`，一個 process 一份、所有 local root 合用；Viz 收到銷毀之後才還，所以接著建的一定排在後面。張數和 tile 的一起算在 65,536 張裡，renderer 自己影片最多四分之一、tile 一半。
- renderer 是 Browser 的 thread 時沒有 region，用 `SharedImages` 的池子：最多 64 塊、合計 64 MiB，超過時丟掉最早還回來的。留最早的話，影片換了大小或結束之後，舊的會擋住新的和 tile 的。

### 影片的 stream（`protocol`、`viz`）

- **編號由 renderer 配，只在它的 frame sink 裡有意義**，和 shared image 的號碼一樣：別的 renderer 說不出這一個，所以不用 Browser 授權，也不用登記。sink 沒了，它的 stream 一起沒了。
- **`SetVideoFrames` 說那部影片接下來是哪幾張、各在什麼時間**（「已決定的事項」第 12 條），`RemoveVideo` 是整部拿掉。說了一張它沒有的、或不是影片的畫面時，跳過那一張，不是壞訊息。
- **stream 不讓畫面活著**：那張被銷毀，或 GPU 做不出來，那部影片就什麼都不顯示（還沒到時間的就跳過）。所以先說下一張，再放掉前一張；`VideoStream` 自己守這個順序。這樣 GPU 記憶體在銷毀的當下就還了，兩邊算的額度才會一樣。
- **和 shared image 走同一條通道**，先建立、後使用的順序不用另外保證。播放流程的 thread 直接送，不經過 compositor thread。
- **Viz 挑**（時鐘見「已決定的事項」第 10 條）：這個 frame 大約什麼時候出現在螢幕上，就挑時間不晚於它的最後一張；還沒有一張到時間時，留著現在這一張。挑的規則給時間和清單就有答案（`video_streams` 的 `Stream::pick`、`Bias`），不讀時鐘，好測。同一次螢幕更新只挑一次，畫幾次都一樣。
- **排程**：畫面上的 stream 還有沒到時間的畫面時，Viz 讓 vsync 繼續走；沒有換就不畫，24 fps 的影片在 60 Hz 的螢幕上不會多畫。只在 tick 的時候看要不要換。
- **頁面也在畫時一起畫**：這個 tick 有 client 收到 `BeginFrame`、還沒交時，換影片等它的 frame，最多等到間隔的三分之二（Chromium 的 display 也是留三分之一來畫）。各畫各的話，一次螢幕更新交兩次 swap，頁面會因此慢一個 frame。只等上一則 `BeginFrame` 還沒回答的：停住的頁面只耽誤第一個 frame，之後就不等了。這段等待在 Windows 上每 1 ms 看一次有沒有訊息（`wait_for_event_until`）：在 channel 上等，最多會晚醒 15.6 ms，那次螢幕更新就錯過了；`thread::sleep` 用的計時器細得多。Chromium 是把整個 process 的系統計時器調細（`timeBeginPeriod`），那要 `unsafe`，也比較耗電，這裡用不到。
- **上限和回報**：「已決定的事項」第 11 條。回報的訊息最長約 20 KiB（1,024 部都換），所以 GPU process 送給 renderer 的佇列上限多留 600 則這麼長的（60 fps 十秒）；只有一部影片時它和 `BeginFrame` 差不多長。一個 frame 的影片 quad 也最多 1,024 個。號碼對不上任何一張 shared image 的那一張跳過，和 tile 一樣。
- 影片換了時 Viz 整個視窗重畫，和現在每個 frame 一樣（Viz 還沒有只重畫一部分）。

### 影片 layer（`compositor`）

- `Layer::Video(VideoLayer)`：編號、大小、property tree 裡的位置和其他 layer 一樣，加上 stream 的編號和整張畫面在 layer 裡的位置（`object-fit`、`object-position` 由 V 算；超出 layer 的切掉）。它只產生一個 quad，不 raster。一個 frame 超過 1,024 個影片的 quad 時，最後面的不畫。
- **`VideoStream`**（`SharedImages::open_video`）是播放流程的介面，任何一條 thread 都能用：`set_frames` 說接下來的幾張；丟掉它就是整部拿掉。它拿著每一張 Viz 還可能顯示的畫面，照第 12 條的規則自己放掉，播放流程不用記。滿 1,024 部時開不出來。
- 播放流程聽到三件事（`VideoEvent`）：顯示了哪一張、什麼時候（`Shown`）；頁面交出去的最後一個 frame 裡有沒有它（`Visible`）；GPU 沒了（`ContextLost`）。都可能在別的 thread 上（IO thread、Viz 的 thread、compositor thread），只能轉交給自己的 thread。
- **`Shown` 不經過 compositor thread**：訊息到 renderer 的 IO thread 時，在放進 compositor thread 的佇列之前就照 local root 或 frame sink 找到那一組 `SharedImages`，直接交出去（`proxy_main` 的 `VideoRoutes`）。compositor thread 停住時，播放流程照樣知道換到哪裡，才排得進新的畫面。
- 看不看得到變了時才告訴播放流程：捲出畫面、頁面拿掉它、分頁隱藏都算看不到。V 決定怎麼做（停止解碼影像，或只留最新的一張）。
- 還沒有第一張時什麼都不畫（`poster` 和黑色背景由 V 的 `Picture` layer 畫在下面）。
- **GPU 沒了**（`ContextLost`）：以前交的 shared image 都不在了。`VideoStream` 先放掉它拿著的，再告訴播放流程，由它把手上這一張重新交。Viz 告訴一個 renderer GPU 沒了之後，等它把**當時**的 image 都銷毀，才會再告訴它下一次；之前要等到它一張都沒有，有影片時（tile 和每部影片各在自己的 thread 上重做）可能一直等不到。所以播放流程要留著現在這一張的像素（1080p 是 3.1 MB）；排在後面、還沒顯示的可以丟掉重解或重交。
- 影片不影響 hit test：`<video>` 的盒子照樣由 main thread 找。

### 畫（`viz`）

- quad 的 `Material` 多一種 `Video`：stream 的編號、取樣的範圍（整張的幾分之幾，不是幾個 texel：下一張可能是別的大小，照樣顯示在同一個地方）。色彩跟著 shared image 走，不在 quad 裡。
- 三張 `R8Unorm` 的 texture，亮度和色度都用線性的取樣；色度的位置當成在四個亮度的中間（Chromium 也是）。取樣的範圍往內縮半個像素，邊緣不會混到範圍外面的。沒有 mipmap，縮得很小時會有鋸齒（Chromium 影片的 quad 也是線性取樣）。
- 影片有自己的 fragment shader（`viz` 的 `video`），先算出 RGB，後面的圓角、邊緣、不透明度和現在的共用同一段。三列的矩陣在 CPU 上照色彩算好，shader 不分種類；算出來超過 0 到 1 的夾回去。
- 影片的 texture 有自己的池子，和 tile 的一樣最多留 32 MB。一組三張一起進出。

### 安全和邊界

- renderer 送的每個數字都不可信：上面的檢查在 GPU process 的 IO thread 做，和現在的 tile 一樣；`protocol`、`viz` 照舊不 panic。
- 像素的內容怎麼樣都只是顏色。renderer 送出去之後改 region 的內容，最多是自己的畫面不對：Viz 只從裡面複製出來，不當成 slice。
- 不多給 renderer 任何權限，也不改 `ipc` 裡誰能附 handle。

### 測試

- **顏色**：已知的 YUV 顏色（兩種矩陣、兩種範圍、奇數的長寬、有空白的行距），畫出來讀回，和 CPU 算的比，每個 channel 差 2 以內；內插出來的差 4 以內（llvmpipe 內插的結果是整數，三個 plane 各差 1，換成 RGB 最多差 3.3）。CI 的 Linux 是軟體繪圖（llvmpipe）；DX12、Metal 各在開發機跑同一份測試。有真的顯示卡的 Linux 沒有跑過。
- **合成**：圓角、`opacity`、旋轉、縮放、`filter`、在 `<iframe>` 裡、`CopyOutput`。
- **邊界**：每一種不合法的格式都是壞訊息；超過額度、stream 和張數的上限；真的 renderer process 送來時結束它。Browser 和 GPU process 的四個 fuzzer 照訊息的型別產生內容，新的訊息自動包含在內。
- **挑哪一張**：給時間和清單就有答案的測試（早了、晚了好幾張、時間相同、清單整份換掉、空的清單）；沒換不畫、還有下一張時 vsync 繼續走、main thread 和 compositor thread 停住時照樣換、回報的張數對。
- **region**：tile 用滿時影片照樣拿得到，反過來也是；一直換大小不會卡住。
- **GPU process 結束**：重開之後，暫停的那一張還在。
- **量**：`bench.py video`，假的播放流程播 1080p 60 fps 和 4K 30 fps，記 CPU、錯過的 frame，和頁面同時在捲動、main thread 或 compositor thread 停住 3 秒時的。數字在 `progress.md`。
- WPT、reftest、情境、`about:demo`、在視窗裡順不順：網頁上看不到，等 V。

### 分階段

兩段，結果在 `progress.md`：

1. **Viz 畫得出 YUV**：格式和檢查、region 和額度、三個 plane 的上傳、quad、shader。
2. **照時間換畫面**：接下來的幾張、Viz 挑和回報、影片 layer、看不看得到、GPU 沒了、量測。main thread 和 compositor thread 各停住 3 秒時，假的 1080p 60 fps 和 4K 30 fps 影片都不掉 frame。

## 缺點

- **Viz 多記一種狀態**：每個 stream 的幾張和時間。它在 GPU process 裡，所有分頁共用。
- **和 Chromium 的架構不同**：看 Chromium 的程式時對不起來，對照的是 Firefox。
- **位置和畫面不在同一個 frame 裡**：影片中途換長寬時，新的畫面可能比頁面的新排版早到一、兩個 frame，那時照舊的框縮放。
- 在播影片的 renderer 多最多 48 MiB 的共用記憶體，影片停了也不收回，到 renderer 結束為止。
- renderer 送給 Browser 超過 16 MiB 的內容不再放進共用記憶體，沒有影片時也一樣（「共用記憶體和額度」）。
- 播放流程要多留一張像素，給 GPU process 重開時用。
- 排隊的幾張都在 GPU 上；最後沒顯示的（來不及、拖曳），那次上傳就白做了。
- 做完看不到成果，要等 V。

## 理由和其他做法

完整的比較在 `details.md` 的「沒選的做法」。

- **頁面的 compositor 交**（Chromium 以前的 `VideoLayer`），或**每部影片自己有一個 frame sink**（Chromium 現在的做法）：第 2 條。
- **要顯示時才交出像素**（Chromium）：第 2 條。
- **data pipe**：第 1 條。
- **上傳時就換成 RGBA**：第 3 條。
- **把畫面切成 256 KiB 一條一條送**，或**照畫面的大小配、不合的還回去**（Chromium、Firefox）：第 4 條。
- **畫到那一張時才上傳到 GPU**（Firefox）：第 5 條。
- **不做**：V、L2、L3 都等它。

## 先例

`details.md` 的「Chromium 怎麼做」和「其他瀏覽器怎麼做」。照 Chromium 做的：軟體解碼的畫面經過共用記憶體上傳、一張 shared image 多個 plane、畫的時候才換成 RGB。照 Firefox 做的：頁面只留位置、播放流程把接下來的幾張和時間直接交給合成的一方、由它挑。兩家都不同的：沒有色彩管理。

## 已決定的事項

2026-12-22 確認：

1. **畫面經過現有的共用記憶體傳，一塊放一整張、重複使用**，訊息只說第幾塊。
   - 為什麼：和 tile 同一條路，不用新的安全論證；Chromium 的軟體解碼也是。粗量 1080p 複製一次約 0.1 ms，4K 約 0.6 ms（`details.md` 的「複製要多久」），傳輸不是瓶頸。
   - 不選 data pipe：它照順序讀完才空得出來，來不及時舊的畫面擋在前面；一張畫面可能在 ring 的尾端被切成兩段，之後不能讓解碼器直接解進去。底下一樣是共用記憶體，也不會比較快。
   - 不選在 GPU process 解碼：RFC 0258 第 5 條已經定了軟體解碼在 renderer。
   - 不選讓 GPU 直接讀那塊共用記憶體，或讓 renderer 直接寫 GPU 的 buffer：三個平台各一套，前者只省一次複製、後者要多開 renderer 的權限；L2 再看。
2. **頁面只留影片的位置，播放流程把接下來的幾張和各自的時間直接交給 Viz，Viz 照時間挑**（Firefox 的做法）。
   - 為什麼：頁面在 raster 時影片不受影響（machopo 的 tile 在 compositor thread 上同步 raster）；影片的編號和 shared image 的號碼一樣檢查，不用 Browser 授權。Chrome、Firefox 和 Safari 換畫面都不經過頁面的 compositor（`details.md` 的「其他瀏覽器怎麼做」）。
   - 跟著定的：Viz 只能從已經有的裡面挑，所以**解好就把像素交給 GPU process**，不是要顯示時才交。到了之後什麼時候上傳到 GPU，見第 5 條。
   - 不選頁面的 compositor 交（一種影片 layer，每個 `BeginFrame` 問播放流程）：最簡單，但是頁面忙著 raster 時影片跟著卡；之後要換的話 V 也要改。
   - 不選每部影片一個 frame sink（Chromium 現在的做法）：每部影片都要 Browser 登記、授權、收回，GPU process 重開時要重來，換到的好處和選的這個一樣。
3. **畫的時候才把 YUV 換成 RGB**，Viz 的 shader 直接取樣三個 plane（Chromium、Firefox 也是）。
   - 為什麼：1080p 一張 3.1 MB，換成 RGBA 是 8.3 MB；沒顯示到的不用換；硬體解碼的畫面（NV12）只是多一種取樣，不用多複製一次。
   - 不選上傳時先畫成一張 RGBA：`viz` 改得少（quad 和 shader 都不變），但是每張多一個整張的 pass，接硬體解碼時多半要改回來。
4. **影片的共用記憶體另外算，一律 16 MiB 一塊，一個 renderer process 最多 3 塊**，裡面的影片輪流用，不隨影片的數量增加。
   - 為什麼：給出去的 region 收不回來，要一塊更大的又要不到時會一直等（`details.md` 的「region 的三件事」）；大小都一樣就不會碰到。影片和 tile 各有各的上限，不會互相搶。16 MiB 放得下 4096 × 2304，再大的等硬體解碼。
   - 不選切成 256 KiB 一條一條、和 tile 共用：1080p 一張要約 13 則訊息，和 tile 互相搶，之後不能讓解碼器直接解進去。
   - 不選照大小配、不合的還回去（Chromium 的一條路和 Firefox 的做法）：要先改 `ipc` 的核心和它的安全論證，和路線圖的 K 動到同一段。之後讓解碼器直接解進 region 時再評估，那時 3 塊也不夠。

2026-12-23 確認：

5. **畫面到了 GPU process 就上傳到 GPU**，不等到要顯示那一張，和 tile 同一條路。
   - 為什麼：上傳完共用記憶體就空出來，第 4 條的 3 塊才夠輪流用；硬體解碼的畫面交過來時也已經在 GPU 上，之後的路都一樣。
   - 代價：排隊的幾張都佔 GPU 記憶體（1080p 一張 3.1 MB），沒顯示到的白上傳。
   - 不選畫到那一張時才上傳（Firefox）：排隊的每一張佔一塊共用記憶體，3 塊只排得了 3 張；畫那個 frame 時多一次複製；上傳和歸還都要另外寫。
6. **範圍和分兩段照「動機」和「分階段」寫的**：只做 8 bit 的 4:2:0，先讓 Viz 畫得出 YUV，再照時間換畫面。
   - 為什麼：顏色和記憶體先單獨驗證，再加上時間，出錯時比較好找；8 bit 的 4:2:0 就是 F 的解碼器交出來的格式。
   - 兩段都做完，網頁上還是看不到影片，要等 V。
7. **影片和 tile 的共用記憶體上限在 `ipc` 分開算**（第 1 段）：通道的 `Config` 多一種「大塊」，寫明一塊多長、最多幾塊，和原本的上限分開，兩端都照它算；tile 不拿大塊。沒有影片的通道填「沒有大塊」。
   - 為什麼：哪一塊給了、空了只有 `ipc` 知道；GPU process 也守得住兩邊各自的上限，不只是總數。
   - 代價：大塊也是最長的一種 region，所以控制通道上超過 16 MiB 的內容沒有 region 可以放（「共用記憶體和額度」）。
   - 不選 `protocol` 的 `VizChannel` 自己記：只有 renderer 那一端守，而且還是要改 `ipc`，讓它說出哪一塊給了、空了。
8. **一張畫面最大 4096 × 2304 個像素，一邊不超過 8192；GPU 的額度 Viz 每個 renderer 512 MiB，renderer 自己最多用一半**（第 1 段）。量的時候排 10 張，1080p 和 4K 都沒有碰到額度，所以照用。
   - 為什麼：第 4 條的 16 MiB 放得下的就是這麼大，4K 和直的影片都可以。一半是 256 MiB，1080p 約 86 張、4K 約 21 張；用完時新的畫面不交，影片停在前一張。
   - 不選放寬到 8K（8192 × 4608，Firefox 的上限）：共用記憶體要改成 64 MiB 一塊、一個 renderer 192 MiB，而軟體解碼 8K 多半跑不順（沒有量過）。再大的等硬體解碼。
9. **色彩由播放流程決定**（第 1 段）：交給 Viz 的一定是 BT.601 或 BT.709，加上 full 或 limited range；其他的是壞訊息。沒寫明的怎麼猜、BT.2020 怎麼辦，V 開始時定。
   - 為什麼：播放流程知道檔案和編碼的格式、原始的大小，換畫質時也能固定用同一種；`drawImage(video)` 可以用同一個答案。Chromium 在拆檔案時猜，Firefox 在解碼器猜（`details.md` 的「Chromium 怎麼做」）。
   - 不選 Viz 自己猜：它只看得到畫面的大小，換畫質時可能從一種跳到另一種。
10. **Viz 照整台機器共用的真實時間（`ipc::TimeTicks`）挑，和這次畫的東西大約何時出現在螢幕上比**（第 2 段）：最後一個 tick 起整數個間隔、第一個晚於現在的時刻。headless 也用真的時間。
    - 為什麼：播放流程（之後跟著聲音的時鐘走）和 Viz 在不同的 process，這個時鐘兩邊讀起來一樣，Browser 傳螢幕的 tick 給 GPU process 時用的也是它。Chromium 也是拿 `BeginFrame` 的時間加一個間隔來比。
    - 跟著定的：離得很近（1.5 ms 內）時，下一次把影片的時間偏 1 ms（Firefox 的做法），60 fps 的影片在 60 Hz 的螢幕上才不會因為一點誤差就重複或跳過一張。挑的函式收時間當參數，測試不用假的時鐘。
    - 代價：headless 截圖時，播放中的影片每次可能截到不同的一張；暫停的不會。
    - 不選拿開始畫的那一刻比（Firefox）：最多晚一次螢幕更新，而且開始畫的時刻會抖。
    - 不選用 `BeginFrameArgs::frame_time`：headless 的是照 frame 數算的，和聲音的時鐘對不上；這個值現在也沒有人用（renderer 的動畫和 `requestAnimationFrame` 都讀真的時間）。
    - 不選 Chromium 那樣算每一張該顯示幾次（cadence）：複雜很多，量過不夠再說。
11. **一個 frame sink 最多 1,024 個 stream，一個 stream 一次最多說 32 張；Viz 一個 frame 回報一則，列出這個 frame 換了畫面的每個 stream**（第 2 段）：哪個 stream、哪一張、大約何時出現在螢幕上。沒有換的 frame 不送；超過上限是壞訊息。
    - 為什麼 32：60 fps 時約半秒。Chromium 最多排 24 張，Firefox 軟體解碼的目標是 10 張。這只是上限，實際排幾張由播放流程定；畫面的 GPU 記憶體另外有額度（第 8 條）。
    - 為什麼一個 frame 一則：影片多的時候訊息不會跟著變多（50 部 60 fps 是每秒 60 則，不是 3,000 則），只有一部時和每換一張一則一樣。Firefox 也是合成一次、一個 process 一則。
    - 回報直接交給播放流程，不經過 main thread 和 compositor thread。沒有回報到就被後面的蓋過去的，播放流程當成丟掉的。
    - 不選不回報、播放流程自己照時間猜：Viz 晚了或沒有畫時它不知道，算不準丟了幾張。
12. **清單只說「接下來的」，整份取代上一份；Viz 自己留著現在這一張，直到新清單裡有一張到了時間**（第 2 段）。暫停就是送空的清單。整部影片拿掉是另一則訊息。收到新清單時，Viz 先照舊清單走到當時該顯示的那一張，再換清單。
    - 為什麼：播放流程不確定 Viz 剛剛換到哪一張，由它說「停在這一張」可能會往回跳一張。Viz 自己留著就不會；Chromium 停止之後也是留著目前這一張。
    - 舊的不會再出現：訊息照順序到，收到新清單之後，舊清單裡還沒顯示的就不會被挑到。在那之前最多可能再換一、兩張，哪一種做法都一樣。
    - **播放流程什麼時候可以放掉舊的畫面**：回報說換到比它新的一張了，或新清單裡已經有一張到了時間。暫停時不放掉排隊的，繼續播放時還要用。所以不用 Viz 另外確認。代價：拖曳時，舊的幾張在 GPU 上多留到新的畫面出來。
    - 為什麼先照舊清單走（做的時候補的）：頁面不在畫面上時 Viz 不畫，沒有這一步的話，它留著的會是很久以前的一張，播放流程也不知道哪些可以放掉。
    - 不選清單從現在這一張開始（Firefox）：它要特別跳過時間已過的，註解寫是為了暫停時不會回到比較早的一張。
    - 不選每份清單編號、Viz 回答收到了：每份多一則訊息，換到的只是早一點放掉舊的。
13. **stream 綁在一個 frame sink，不搬；影片元素換到另一個 frame sink 時，播放流程在那裡開新的 stream，把現在這一張重新上傳**（第 2 段）。
    - 什麼時候會：script 把元素搬到另一個 local root 的文件（自己開的同網站視窗；夾在別的網站的 `<iframe>` 裡的同網站 `<iframe>`）。在同一份文件裡搬不會。
    - 為什麼：GPU process 重開時本來就要重新交，走同一段程式，`viz` 不用改。代價是每搬一次多上傳一張，新的位置可能空白一、兩個 frame。
    - 搬到別的文件時要接著播，還是像 Chromium 從頭載入，V 決定；兩種都做得到。
    - 不選讓同一個 renderer 的 frame sink 共用畫面：「這張是誰的」、額度和銷毀的規則都要改，tile 也受影響，為了很少發生的事不划算。

## 待決定

無。

## 之後的可能

- V：`<video>` 接上 stream；解碼器直接解進 region，少一次複製。
- L2：shared image 多一種來源（作業系統的 buffer）和 NV12。
- 軟體解碼的畫面也放進作業系統的 buffer（Chromium 的第二條路，`details.md` 的「Chromium 怎麼做」），L3 才能把它們也交給系統當一層。路線圖沒有列，L2、L3 都有了再看值不值得。
- L3：交給作業系統當一層時，Viz 已經知道哪個 quad 是影片、現在是哪一張，換畫面可以只換那一層。
- Viz 只重畫有變的部分：影片在播、頁面沒動時，現在還是整個視窗重畫。
- WebGPU 的 external texture、`<canvas>` 自己的 layer 用同樣的路。

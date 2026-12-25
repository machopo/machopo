# RFC 0267：硬體解碼，macOS 的 H.264 和 VP9

- 開始日期：2026-12-25
- 狀態：✅ 已完成：2026-12-25
- 細節：`details.md`；進度和驗收：`progress.md`

## 摘要

[RFC 0258](../0258-media-roadmap/README.md) 路線圖的 H 和 L2 在 macOS 的那一份。`<video>` 的 H.264 和 VP9 由 VideoToolbox（macOS 的硬體解碼）解，解好的畫面是一塊 IOSurface，Viz 不複製、直接取樣。訊息、上限、壞了換軟體、`drawImage`，都用 [RFC 0265](../0265-hardware-decoding-windows/README.md) 做好的共用部分，這份只做「怎麼解」和「畫面怎麼給 Viz」。

GPU process 直接呼叫 VideoToolbox，不經過 FFmpeg（「已決定的事項」第 1 條）。壓縮的資料由系統另外開的 process 解析和解碼，我們只用 Rust 讀一小段參數：H.264 的 SPS（大小、裁切、順序要等幾張）、VP9 每張開頭的幾個欄位（大小、色彩）。

## 動機

- **macOS 上原本只有軟體解碼**。試的那部 1080p 60 fps，一張要約 11.4 ms 的 CPU；同一部由 VideoToolbox 解，所有 process 加起來約 0.4 ms；VP9 是約 3.2 ms 對 0.7 ms（`details.md` 的「要多久」）。做好後在 `<video>` 裡量 1080p 的 CPU 耗電，H.264 從約 1,830 mW 降到 22 mW，VP9 從約 930 mW 降到 20 mW（`progress.md`）。這台是筆電，差的就是電池和溫度。
- 像素也不用再經過 CPU、共用記憶體和上傳。

目標：

1. macOS 上 H.264 和 VP9 的 `<video>` 預設用硬體解碼，看到的和軟體解的一樣。
2. 解好的畫面不複製。
3. 出錯、卡住、不支援時換成軟體，影片接著播（RFC 0265 的規則）。
4. GPU process 的 sandbox 只多開解碼一定要的。

**不在範圍內**：

- Windows 的 VP9：[RFC 0268](../0268-vp9-hardware-decoding-windows/README.md) 做。Linux；10 bit、4:2:2、HEVC、AV1、HDR；影片直接交給作業系統當一層（路線圖的 L3）：和 RFC 0265 一樣。
- Windows 照舊只有 H.264 由顯示卡解。建解碼器的訊息說得出「哪一種格式」是 RFC 0268 的第 1 段做的，這份直接用。renderer 不看是哪個系統，兩種格式都先問 GPU process：Windows 的還不會 VP9 時說不行，換軟體，只多問一次。

解決的 `docs/limitations.md` 裡的限制：「`<video>` 只有 Windows 上的 H.264 會由顯示卡解碼」裡 macOS 的部分。還有的限制（只在一台 M4 上解過、順序照檔案的時間、系統的 process 沒了時停約 9 秒）也寫在那裡。

## 設計概要

使用者看到的是影片比較省電，`--disable-accelerated-video-decode` 關掉它。一張畫面怎麼走：

```
renderer            GPU process                          系統的解碼 process
一包壓縮的資料 ──►  解碼的 thread：讀參數、排順序
                    VTDecompressionSessionDecodeFrame ─► 解析、交給硬體解
                    callback ◄── 一塊 IOSurface ────────
第 17 張好了   ◄──  輪到它顯示的時候
第 17 張是 123 號►  Viz：兩個 plane 各一張 Metal texture，直接取樣
```

和 Windows 不同的只有中間這一段：解析在系統的 process，不在我們的；解碼器不碰 Viz 的 Metal device，所以解碼出事不會讓 Viz 重畫所有分頁。

## 詳細設計

量到的數字和每個選擇的比較在 `details.md`。

### 什麼在哪裡

| 哪裡 | 對應的 Chromium | 放什麼 |
| --- | --- | --- |
| `media_base` 的 `h264`、`vp9` | `media::H264Parser`、`media::Vp9Parser` | 讀 SPS、VP9 每張的開頭。原本在 `media` 的那一部分搬過來共用 |
| `viz_platform` 的 `macos` | `VideoToolboxDecompressionSession`、`IOSurfaceImageBacking` | 呼叫 VideoToolbox；IOSurface 變成 wgpu 的 texture。新的 `unsafe` 都在這裡 |
| `viz` 的 `VideoToolboxDecoders` | `VideoToolboxVideoDecoder` | RFC 0265 的 `PictureDecoderFactory` 的 macOS 實作。哪些不送、什麼時候重建、什麼時候說不行在 `h264_stream` 和 `vp9_stream`，排順序在 `video_toolbox_output_queue`：這三個不碰 VideoToolbox，每個平台都編、都測 |
| `shell` 的 `gpu_sandbox` | `gpu.sb` | 多兩條（「安全」） |

新的依賴是 `objc2-video-toolbox`、`objc2-core-media`、`objc2-core-video`，和 workspace 現有的 `objc2` 系列同一組；`objc2-metal`、`objc2-io-surface` 本來就在 `Cargo.lock` 裡。FFmpeg 的 fork 不動。

### 建解碼器

- 收到第一包才建，在那個解碼器自己的 thread 上。整個 process 第一次約 50 到 80 ms，之後約 1 ms。啟動不變慢。
- 只要硬體的（`RequireHardwareAcceleratedVideoDecoder`）：沒有硬體時系統說不行，由 renderer 的 FFmpeg 解，不會默默用系統的軟體解碼器。
- **格式照 SPS 寫的編碼大小建，不讓 CoreMedia 自己算**：VideoToolbox 照影片寫的裁切時，大小對、位置錯，左邊和上面的裁切當成 0。寫編碼的大小，它就給整張，裁切由 Viz 取樣時做（RFC 0265 的 `PictureArea`，Windows 也這樣）。
- 輸出格式照 SPS 說的範圍選（video range 或 full range）。選錯時系統會換算數值，和軟體解的就不一樣。
- 這些先擋掉，用軟體：交錯的、不是 8 bit 的 4:2:0（系統會收下 10 bit，然後默默轉成 8 bit）、SPS 讀不懂的。大小照 RFC 0265 的下限和上限。

### 照顯示的順序交出來

VideoToolbox 照解碼的順序給。解碼器自己排：

- 手上還沒交出去的超過「要等幾張」時，交出時間最早的那一張。封包進來時就知道時間，所以不用等它解完才排。
- 「要等幾張」照 SPS：寫了 `max_num_reorder_frames` 就用它；沒寫就用這個 level 和大小最多能留的張數（Chromium 的算法）。
- 要交的那一張比上一張交出去的還早（SPS 寫錯了，或檔案的時間是亂的）：說不行，換軟體。
- 沒有時間的封包照樣解，不要它的畫面。

### 從 open GOP 的 key 開始

拖曳會從一個不是 IDR 的 key 開始，跟在它後面、顯示在它前面的幾張參考的是更早的畫面。交給 VideoToolbox 的話，它從那幾張錯起，後面全部跟著錯。**所以時間比起點的 key 早的封包不送**。它們本來就在拖曳的目標之前，不會顯示。

這幾張也可能沒有時間：檔案的 edit list 從那裡切開時，切掉的照樣交出來。所以起點之後、第一個時間比起點晚的封包之前，沒有時間的也不送。過了那裡，沒有時間的都是後面的畫面要參考的，照樣解。起點自己沒有時間時看不出哪幾張是，全部都送，錯了就換軟體。

### 中途換參數

封包裡可能帶著新的 SPS 和 PPS。每一包都看有沒有：

- 大小和範圍不變（最常見的是把同樣的再寫一次）：照樣解，VideoToolbox 自己會換；裁切、色彩和「要等幾張」跟著新的。
- 編碼的大小或範圍變了：大小變了，舊的 session 從那一張起全部報錯；範圍變了，輸出格式就選錯了。所以送進去之前先看，變了就重建（第 3 條）：手上還沒交的照原本的順序接著交，照新的大小和範圍建一個新的 session，H.264 用那一包裡的 SPS 和 PPS 組一份新的 `avcC`。舊的 session 留到它的畫面都解完（每一張還沒解完的都拿著它），不用停下來等。新的大小照樣要過下限和上限，不行就換軟體。

`<video>` 自己知道的換設定（檔案的另一段有另一份 `avcC`）不走這裡：播放流程解完舊的，再建新的解碼器（RFC 0264）。

### VP9

比 H.264 少很多事：畫面照顯示的順序出來，不用排；沒有裁切；沒有 open GOP。要另外做的：

- **先向系統登記**：VP9 的解碼器要呼叫 `VTRegisterSupplementalVideoDecoderIfAvailable` 才有，一個 process 一次。沒有硬體的 Mac 之後說不行，用軟體。
- **`vpcC` 自己組**：VideoToolbox 要它，WebM 沒有。裡面只有範圍那一位有差別：和輸出格式說的不一樣時，系統會換算數值，所以兩個都照 key 的開頭寫。level 和色彩寫什麼都一樣（`details.md` 的「VP9」），所以寫固定的，色彩寫「沒說」，由 Viz 照 key 說的換算。
- **每個 key 的開頭都看大小和範圍**，變了就建新的 session，和 H.264 的 SPS 一樣處理。
- **不是 key 就換大小的換軟體**：參考的畫面要跟著縮放，VideoToolbox 做不到，從那一張起報錯，不會默默解錯，所以不用先看。Windows 也換軟體（RFC 0268）。
- **封包原樣送，不拆也不合併**：一包可能有好幾張，其中一張顯示，其他的只給別張參考。VideoToolbox 自己拆，一包給一張。不顯示的那幾張單獨一包時它也給一張，那一包沒有時間，所以不會交出去。
- 這些用軟體：不是 profile 0（8 bit 的 4:2:0）的，`media` 本來就擋掉；讀不懂的；一包裡有兩張以上要顯示的（系統只給一張）；不是 key 卻不參考別張的（intra-only，它會重新說色彩是什麼，手邊的編碼器做不出來，沒有試過）。

### 畫面怎麼到 Viz

- 一張是一個 `CVPixelBuffer`，底下是 IOSurface。Y 和 UV 兩個 plane 各建一張 Metal texture（`R8Unorm`、`Rg8Unorm`），包成 wgpu 的，交給 Viz 現有的 `DecodedPlanes::Apart`。wgpu 的 NV12 在 Metal 上沒有，不需要它。
- callback 來了就是解完了，GPU 不用再等什麼。
- Viz 拿著 `CVPixelBuffer` 到 GPU 讀完為止，系統才會把那塊記憶體拿去寫下一張。

### 壞了怎麼辦

照 RFC 0265 的表，macOS 的差別：

| 什麼事 | 怎麼知道 |
| --- | --- |
| 資料壞了 | callback 說錯。之後到下一個 IDR 都會錯，所以第一個錯就說不行 |
| 系統的解碼 process 沒了 | 呼叫停約 8 秒後說錯，或那一張永遠不回來。在 `<video>` 裡畫面停約 9 秒。renderer 數 10 秒就換軟體；**解碼的 thread 自己也只等 10 秒**，不然它一直佔著，之後的影片都不能用硬體 |
| 解碼弄壞 Viz 的 device | 不會：解碼不經過它 |

### 安全

- **網頁的壓縮資料在我們的 process 裡只被 Rust 讀**：NAL 的長度和 SPS，VP9 每張開頭的幾個欄位。其餘由系統的 `VTDecoderXPCService` 解析，它是另一個 process。RFC 0258「FFmpeg 只在 renderer 的 sandbox 裡跑」在 macOS 上不用開例外。
- **GPU process 的 sandbox 多兩條**，少一條都解不了，Chromium 也開這兩條：連到 `com.apple.coremedia.videodecoder` 這個 XPC 服務，和讀 `/System/Library/Video/Plug-Ins`。VP9 不用再多開（Chromium 還為它開了 `trustd`，在試的這台上用不到）。
- 送給 VideoToolbox 的 `avcC` 和封包，長度上限照 RFC 0265。

### 測試

- **不用硬體的**，CI 上跑：SPS 和 VP9 開頭的讀法（和 FFmpeg 對同一批樣本說的比，亂的位元組不 panic）；排順序、丟掉 leading、換參數的規則。
- **真的硬體**，自己指定才跑：RFC 0265 的兩個測試改成兩個平台共用（和軟體解的逐像素比；32 個同時解），加上四邊都裁的、full range、中途換參數和換大小的，和 VP9 的；macOS 的另外輪流弄壞每一個封包。跑 32 個之前先算記憶體。
- **sandbox**：`gpu_sandbox_macos` 加一項，看得到系統有哪些解碼器、看不到旁邊的。真的 profile 裡解不解得出畫面，由真的 `machopo` 播兩種格式的 `<video>` 看（`accelerated_video`，自己指定才跑）。
- **量**：真的 `<video>` 的 CPU，硬體和軟體比。`bench.py video` 在 macOS 上不量 CPU，用臨時的腳本量的（`progress.md`）。

### 分階段

同一個 branch，前兩段先 merge：

1. **H.264 的解碼器**：讀 SPS、呼叫 VideoToolbox、排順序、給 Viz 取樣。
2. **接上 `<video>`**：sandbox、期限、預設打開；在真的 `machopo` 上確認；量。
3. **VP9**：先做解碼器，RFC 0268 的第 1 段把訊息改好之後再接上 `<video>`，MP4 和 WebM 都有。沒有等 MSE：直接放 WebM 的 `<video>` 就用得到，MSE（[RFC 0266](../0266-media-source/README.md)）做好時 YouTube 的 VP9 也會用到。

寫了約 4,300 行，包括測試；開始前粗估 2,500 行。讀 SPS 的比想的多。

## 缺點

- **排順序和讀 SPS 是自己寫的**，和 FFmpeg 的不是同一份：讀錯時順序會不對，檔案的時間和影片寫的順序不一致時也是。前者靠和軟體解的比對守著。VP9 沒有這個問題。
- **看不到 VideoToolbox 裡面**：錯誤只有一個號碼，行為跟著 macOS 的版本變。只有一台 M4、macOS 26.7.3 可以試，Intel 的 Mac 沒有試過。
- **CI 測不到真的解碼**，和 Windows 一樣。
- 畫面的記憶體算在系統的解碼 process 上，看 machopo 自己的用量看不到；故意做得很大的影片可以用掉很多（第 4 條）。

## 理由和其他做法

- **FFmpeg 解析、呼叫 VideoToolbox**（和 Windows 同一種接法）：見「已決定的事項」第 1 條。
- **自己完整解析 H.264，再呼叫 VideoToolbox**（Chromium）：順序照規範算，不靠檔案的時間。但是要寫約 2,000 行【粗估】，而 VideoToolbox 還是會自己再解析一次。之後發現時間靠不住的影片多時可以換過去，只動解碼器。
- **`AVSampleBufferDisplayLayer`**（把壓縮的資料交給系統，連顯示一起做）：最省電，但是畫面不經過 Viz，濾鏡、`drawImage`、圓角都要另外處理。L3 也只需要解好的 IOSurface。
- **專用的解碼 process**（Firefox）：RFC 0265 第 1 條比過；在 macOS 上更沒有必要，解析和解碼本來就在系統的另一個 process。

## 先例

`details.md` 的「其他瀏覽器怎麼做」。照兩家的：直接呼叫 VideoToolbox、IOSurface 不複製。照 Firefox 的：不自己解析，照時間排順序，照編碼的大小寫格式。照 Chromium 的：在 GPU process、「要等幾張」的算法、sandbox 的兩條。

## 已決定的事項

2026-12-25 確認：

1. **GPU process 直接呼叫 VideoToolbox，不經過 FFmpeg**。
   - 為什麼：網頁的資料不用在 GPU process 裡給 C 的程式解析，系統本來就在另一個 process 解析；CPU 每張約 0.4 ms，經過 FFmpeg 約 0.7 ms；可以兩張同時解；不用改 fork、重發 release。Chromium、Firefox、Safari 都直接呼叫。
   - 代價：順序、裁切、open GOP 要自己處理；和軟體解碼、Windows 的硬體解碼是兩套程式。
   - 不選經過 FFmpeg：和 Windows 同一種接法，順序由它給。但是它解析一次、VideoToolbox 又解析一次；從 open GOP 的 key 開始時一張都解不出來；左邊和上面的裁切也是錯的。這兩件都要改 fork 才行。
2. **範圍是 H.264 和 VP9，分三段**：H.264 的解碼器、接上 `<video>`、VP9。
   - 為什麼：VP9 在 M4 上試過，和軟體解的一樣，sandbox 不用多開，要多寫的不多。解碼器剛寫好時接著做最省事；MSE 一做好，YouTube 就用得到。
   - 代價：這份多一段，共用的訊息也要多「哪一種格式」（由 RFC 0268 先做，兩邊都用）。
   - 不選只做 H.264（先建議過，那時還沒有試 VP9）：比較快結束，之後可以和 Windows 的 VP9 一起做；但是中間 VP9 都用 CPU。
3. **封包裡的參數換了大小時，重建解碼器**。
   - 為什麼：影片一直用硬體。兩種格式都試過，和軟體解的一樣；Windows 上 FFmpeg 也是這樣做。
   - 代價：多寫一小段，VP9 只要換大小，H.264 要組新的 `avcC`。
   - 不選換軟體（先建議過，那時還沒有試過重建）：不用多寫，但是那部影片之後都用 CPU。H.264 這樣的檔案很少，VP9 的大小只寫在畫面裡，比較可能碰到。
4. **解碼器的記憶體不另外限**，照 RFC 0265 第 7 條只限 32 個。
   - 為什麼：退回軟體並不省。一部 4K，硬體約 170 MB，軟體的解碼器自己就要 108 到 190 MB，還不算交給 Viz 的畫面。Chromium 和 Firefox 也只限個數。
   - 代價：Mac 的顯示卡和 CPU 共用記憶體，所以惡意的網頁塞滿的是整台電腦的，不只是顯示卡的（`details.md` 的「記憶體」）。
   - 不選照每個解碼器最多會用多少加起來，超過電腦記憶體的四分之一就說不行：那些影片改用軟體，一樣用掉很多，擋不住。
5. **SPS 和 VP9 每張的開頭由 GPU process 讀**，程式和 renderer 共用（`media_base`）。
   - 為什麼：封包中途帶的它自己就看得到，共用的訊息只多「哪一種格式」。用安全的 Rust 讀，讀到亂的資料最多是說不行、換軟體。Chromium 也在 GPU process 讀，而且用 C++ 解析全部。
   - 代價：GPU process 會讀一點網頁給的資料。
   - 不選 renderer 讀好、放在訊息裡：GPU process 完全不讀網頁的資料，但是共用的訊息要改得更多，封包中途帶的也要另外通知；被攻破的 renderer 會說假的，收到的數字一樣要檢查。

## 待決定

無。

## 之後的可能

- AV1：這台的 VideoToolbox 說有硬體；軟體的解碼器還沒有（RFC 0258 第 2 條）。
- L3：解好的 IOSurface 直接當一層 `CALayer`，不經過 Viz 合成，全螢幕時最省電。

# RFC 0268：Windows 的 VP9 硬體解碼

- 開始日期：2026-12-25
- 狀態：🚧 已排程：2026-12-25
- 細節：`details.md`

## 摘要

[RFC 0258](../0258-media-roadmap/README.md) 路線圖的 H 在 Windows 的第二份。Windows 上 `<video>` 的 VP9（WebM 和 MP4 裡的）也交給顯示卡解。路是 [RFC 0265](../0265-hardware-decoding-windows/README.md) 做好的：renderer 把壓縮的封包送給 GPU process，FFmpeg 解析，顯示卡經過 Direct3D 12 解像素，Viz 直接取樣，不行時換成軟體。這份讓它多收一種格式，處理 VP9 和 H.264 不一樣的地方，並且讓建解碼器的訊息說得出是哪一種格式，之後 macOS 和 Linux 也用它。

## 動機

現況：

- 只有 H.264 由顯示卡解，VP9 都由 CPU 解。1080p 60 fps 播起來，RFC 0264 在 Linux 的筆電上量的是一個 CPU 核心的 41%，和 H.264 的 37% 差不多。RFC 0265 在開發機上把 H.264 從 39% 降到 18%，4K 從 75% 降到 19%；VP9 預期差不多，還沒有量。
- 顯示卡解 VP9 的 FFmpeg 元件已經在 `machopo-v9.1-2` 裡，沒有接上。RFC 0265 的原型用它解過一部 1080p 60 fps 的 300 張，和軟體解的每個像素都一樣。
- 建解碼器的訊息（`VideoDecoderMsg::Create`）沒有說是哪一種格式，收的人一律當成 H.264。

目標：

1. Windows 上 VP9 的 `<video>` 預設用硬體解碼，看到的和軟體解的一樣。
2. 硬體做不到的（格式、大小、驅動，和不是 key frame 就換大小的）換成軟體，影片接著播，規則和 H.264 的一樣。
3. 顯示卡只拿得到說得通的資料：FFmpeg 沒有檢查的，我們擋下來。
4. 訊息說得出格式。這一段先做、先 merge，macOS 那一份（[RFC 0267](../0267-hardware-decoding-macos/README.md)）的 VP9 直接用。

**不在範圍內**：

- 10 bit、4:4:4 的 VP9（profile 1 到 3）和 HDR：軟體也還不解（RFC 0258 第 2 條）。
- AV1、HEVC。
- macOS（RFC 0267）和 Linux 的硬體解碼：各自一份。
- MSE（[RFC 0266](../0266-media-source/README.md)）。

要解決的 `docs/limitations.md` 裡的限制：「影音」的「`<video>` 只有 Windows 上的 H.264 會由顯示卡解碼」，做完時加上 VP9。

## 設計概要

網頁的作者不用做什麼。使用者看到的是 VP9 的影片比較省電，4K 播得順；`--disable-accelerated-video-decode` 照樣關掉全部。

用得到的：網頁直接放的 WebM，例如 Wikimedia Commons（2026-12-25 查過一部，480p 和 1080p 都是 `vp9, opus`）；[RFC 0266](../0266-media-source/README.md) 做完之後，還有 YouTube 這種用 MSE 的串流網站。

## 詳細設計

### 沿用 RFC 0265 的

它的「已決定的事項」都照用：在 GPU process、FFmpeg 解析、和 Viz 共用 D3D12 的 device、不複製、一個解碼器一條 thread、整個 GPU process 32 個、最多兩張同時在解、renderer 數 10 秒、不自我檢查、`drawImage` 讀一張回來、寬 128 和高 360 以上才用。這些都不看格式，程式不用改。

### 要改的

| 哪裡 | 現在 | 改成 |
| --- | --- | --- |
| `protocol` 的 `VideoDecoderConfig` | `avcC` 和大小 | 多一個格式：H.264 或 VP9。VP9 沒有 `extra_data` |
| `renderer` 的 `GpuVideoDecoders` | VP9 一律不試 | 把格式放進 `Create` |
| `viz` 的 `PictureDecoderFactory` | 照顯示卡回答能有幾個解碼器 | 照顯示卡和格式回答；這種格式會出錯的是 0 個。數的是全部格式的解碼器：舊的 Intel 兩個一起解會當掉，不管各是哪一種格式 |
| `viz` 的 `D3d12VideoDecoders` | 寫死 H.264 | 照 `Create` 說的 |
| `viz` 的 `gpu_driver_bug_list` | H.264 的 | 加 VP9 的（「擋哪些顯示卡和驅動」） |
| `media_ffmpeg` 的 `D3d12VideoDecoder` | 換大小、奇數的大小都交給 FFmpeg | 換大小的 VP9 先擋下來，並且說得出是因為換了大小（「中途換大小」）；奇數的由 fork 加大（「奇數的寬高」） |
| `viz` 的 `video_decoders` | 出錯就說 `Lost` | 因為換了大小時，建新的解碼器再送一次 |

格式是 `protocol` 自己的 enum。一個平台的解碼器不會的格式，工廠回答不行，renderer 就用軟體，和現在「大小不行」走同一條路；所以多一種格式時，其他平台只要說不收。

### 中途換大小

VP9 可以在任何一張換大小，不一定是 key frame：新的一張可以從大小不同的舊畫面放大、縮小來解。FFmpeg 的 D3D12 做不到，**而且不會說**：換大小時它整個重建硬體的解碼器，新的那個不認得舊的畫面，就在 log 寫一行警告，把「參考的是第幾張」填成 0，也就是正在寫的那一張，照樣交給驅動。解出來是錯的，驅動會怎樣也不知道。上游到 2026-12-25 還是這樣。

**大小一變就建新的解碼器，把那一包再送一次**（第 3 條）。

1. FFmpeg 換大小時一定會先問要用什麼格式（`get_format`）。VP9 的第二次問，就回答「都不行」，記下是因為換了大小；驅動還沒有聽到新的大小。
2. `viz` 解碼的 thread 先把已經解的幾張交出去，丟掉解碼器，建一個新的，同一包再送一次。和拖曳（`Reset`）之後做的是同一件事。
3. 那一包是 key frame：不用舊的畫面，接著用硬體。
4. 不是：新的解碼器沒有它要參考的畫面，FFmpeg 會說錯，照原本的換成軟體，播得對。

一包最多再送一次：新的解碼器第一次問一定不算換大小。其他做法在 `details.md` 的「中途換大小的三種做法」。

- 碰得到的檔案：影片自己換了大小的，例如用 Chrome 的 `MediaRecorder` 錄分頁或視窗，錄到一半視窗的大小變了。它會重開編碼器，所以新的大小從 key frame 開始【推論】。不是 key frame 就換的，主要是視訊通話那種即時編碼【照記憶】。
- **MSE 換畫質不受影響**：每一種畫質帶著自己的設定，播放流程本來就會為新的設定建新的解碼器（RFC 0264），新的又從硬體開始。
- H.264 照舊：它換大小一定從不參考舊畫面的那一張開始，FFmpeg 處理得對。

### 奇數的寬高

顯示卡的 NV12 texture 寬高都要是偶數。FFmpeg 照影片的大小建，所以奇數的 VP9 一定建不起來。H.264 沒有這個問題：它解碼的大小都是 16 的倍數。

在 fork 裡讓 FFmpeg 把 texture 的寬高往上湊成偶數（`ff_d3d12va_common_frame_params` 的兩行），發一次 release（第 4 條）。建 texture、建解碼器、問顯示卡支不支援都讀這兩個值；畫面的大小 FFmpeg 另外記，不變，Viz 本來就只畫影片說的那一塊。比較在 `details.md` 的「奇數的寬高」。

### 擋哪些顯示卡和驅動

照 Chromium 為 Windows 的 VP9 關掉的抄 Intel 的四條（第 2 條）：Broadwell、Cherry Trail、Skylake 的內顯（一部分用一般的運算單元解 VP9，太慢），和幾版會停住、當掉、不收資料的舊驅動。舊的 AMD 那條不抄，理由和清單在 `details.md` 的「Chromium 為 VP9 關掉的」。H.264 的清單對 VP9 也都算數。

沒有 VP9 硬體的顯示卡不用列：驅動自己會說不支援，FFmpeg 建解碼器時就說錯。

### 不用另外處理的

- **不顯示的畫面**（只給別張參考）：和前後的一張放在同一個封包裡，或自己一個沒有時間的封包。FFmpeg 會拆開，不顯示的不交出來；沒有時間的封包 RFC 0265 已經收。
- **把舊的一張再放一次**（`show_existing_frame`）：FFmpeg 交出同一張 texture，renderer 那邊是另一張畫面，兩張都還了才會被重寫。
- **色彩**：檔案寫的優先，沒寫看串流，再沒有看高度，和軟體解的走同一個地方（RFC 0264 第 15 條）。

### 安全

GPU process 裡讀網頁資料的 C 多約 2,800 行：VP9 的檔頭、機率表、拆封包，和填給驅動的參數。RFC 0265 的理由（它的第 2 條和「安全」）同樣成立。這些程式軟體解碼也用，fuzzer 每天在 Linux 上跑得到；跑不到的是填給驅動參數的那一段（約 300 行）。

### 測試

- **不用顯示卡的**（CI 上跑）：
  - 訊息：兩種格式、`protocol` 的長度上限、`browser fuzz` 裡會說解碼器訊息的兩個 fuzzer 也說 VP9。
  - 假的硬體解碼器用 FFmpeg 的軟體解 VP9，走完整條路：WebM 的 `<video>` 由 GPU process 解；播到一半不行時換軟體；工廠不收 VP9 時一開始就用軟體。
  - `get_format` 的回答：第一次可以，VP9 的第二次不行，H.264 的第二次可以；奇數的可以。
  - 換大小（假的解碼器說換了大小）：之前的幾張照樣交出去，建新的，同一包再送一次，只送一次；又不行時說 `Lost`。
  - 擋驅動的清單。
- **真的顯示卡**（手動，一次一個，每次先問過）：RFC 0265 的兩個測試加上 VP9，每個像素和軟體解的比。樣本要有不顯示的畫面、再放一次的、從中間的 key frame 開始的；另外看在 key frame 換大小的和寬高是奇數的，都用硬體、像素還是一樣；不是 key frame 就換大小的真的說不行，device 還在。
- **量**：`python3 scripts/bench.py video --window --files 影片.webm`，1080p 60 fps 和 4K 60 fps，和加上 `--on-cpu` 的比。
- 測不到的和 RFC 0265 一樣：NVIDIA 和 Intel 的驅動；自動測試不用顯示卡解碼。

### 分階段

branch 是 `0268`。程式約 200 行，測試約 400 行【粗估】。

1. **訊息說得出格式**：`Create` 帶格式；工廠和擋驅動的清單照格式回答。VP9 還是由 renderer 自己解，看得到的行為不變；被攻破的 renderer 送來的，`D3d12VideoDecoders` 也不收，到第 2 段擋得下換大小為止：在那之前，驅動會拿到大小對不上的參考畫面（「中途換大小」）。macOS 的 `VideoToolboxDecoders` 一樣先說不收，到 RFC 0267 的第 3 段。這一段做完先 merge，RFC 0267 的第 3 段（macOS 的 VP9）接著用。
2. **接上 VP9**：fork 的 release（奇數的寬高）；中途換大小；renderer 開始送；測試的樣本；在顯示卡上比像素、量 CPU；收尾。

## 缺點

- **又多一份 C 的解析在 GPU process 裡**（「安全」）。
- **MSE 做好之前，用到的網站不多**：YouTube 要等 RFC 0266。
- **只有一張 AMD 的卡可以試**。NVIDIA 和 Intel 上的 VP9 靠清單和換軟體擋，解錯了驅動又不說的，看不出來。正式發布前兩家各試一次時（RFC 0265 第 15 條），VP9 也要一起試。
- **不是 key frame 就換大小的影片用不到硬體**，雖然顯示卡做得到。
- **要再發一次 fork 的 release**，每個平台的 FFmpeg 都換新，雖然只有 Windows 的那一段改了。

## 理由和其他做法

- **等 MSE 做好再做**（原本排的順序）：見第 1 條。
- **中途換大小就換成軟體**（草稿原本的看法），或**改 fork**：比較在 `details.md` 的「中途換大小的三種做法」。
- **Media Foundation**：要另外裝 Microsoft 的 VP9 擴充，不是每台都有（RFC 0265 的 `details.md`）。
- **不做**：Windows 上的 WebM 一直用 CPU 解；MSE 做好之後，YouTube 的 4K 在一般的筆電上播不順。

## 先例

`details.md` 的「其他瀏覽器怎麼做」。在 key frame 換大小時建新的解碼器、接著用硬體，和 Chromium、Firefox 一樣。不是 key frame 的不一樣：Chromium 丟掉畫面等下一個 key frame，我們換成軟體，不會少畫面。

## 已決定的事項

2026-12-25 確認：

1. **現在做，不等 MSE**，和 MSE（另一台機器）、macOS 的硬體解碼（Mac）同時進行。
   - 為什麼：技術上不用等。`<video>` 已經播得了 WebM 和 MP4 裡的 VP9，元件也已經編好；MSE 只換資料的來源，不動解碼器。先把訊息的格式定下來，macOS 不用自己加一次。
   - 代價：YouTube 要等 MSE，在那之前好處只有直接放 WebM 的網站看得到；同時審三份。
   - 不選等 MSE 做完（RFC 0265 第 4 條和路線圖原本排的）：那是照「誰用得到」排的順序，不是缺什麼。等的話，MSE 做好時 YouTube 的 4K 還是用 CPU 解。
2. **擋顯示卡和驅動的清單，為 VP9 加上 Chromium 的四條 Intel 的**（第 1 段；每一條在 `details.md` 的「Chromium 為 VP9 關掉的」）：Broadwell、Cherry Trail、Skylake 的內顯；21.20.16.4542 之前的驅動；`0x591B` 配 26.20.100.6998；23.20.16.4974 到 5044 的驅動。H.264 的清單對 VP9 也都算數。
   - 為什麼：停住、當掉、太慢，驅動自己不會說，我們又沒有舊的 Intel 可以試。程式自己發現得慢：停住要等 10 秒才換軟體，太慢的一直掉畫面、不會換。
   - 代價：第 5、6 代 Intel 內顯的 VP9 用 CPU 解，和 Chrome 一樣。清單是 Chromium 為 D3D11 整理的，在 D3D12 上可能擋了不用擋的。
   - 不選連舊的 AMD 也抄（草稿原本的看法，「有 D3D12 的都抄」）：那 314 種只有 10 種有 D3D12，都沒有解 VP9 的硬體，驅動自己會說【推論】。
   - 不選都不抄、只靠驅動回答（Firefox 和 Ladybird 沒有找到只為 VP9 擋的型號）：不用寫，但是上面三種問題驅動都不會說。
3. **影片中途換大小時，建新的解碼器，把那一包再送一次**（第 2 段；怎麼做在「中途換大小」，比較在 `details.md` 的「中途換大小的三種做法」）。在 key frame 換的接著用硬體；不是 key frame 的，新的解碼器沒有參考的畫面，換成軟體。
   - 為什麼：有硬體就用硬體。Chrome 錄下來的影片真的會中途換大小。Chromium 和 Firefox 在 key frame 換大小時也是重建。走的是拖曳之後已經有的那條路，CI 上用假的解碼器就測得到。
   - 代價：換大小的那一刻重建一次解碼器，和拖曳一次差不多。
   - 不選換成軟體（草稿原本的看法）：只要寫幾行，但是換過一次大小之後就一直用 CPU。
   - 不選改 fork、讓 FFmpeg 找不到參考時說錯：要再發一次 release，改的那一段沒有顯示卡測不到。
4. **寬或高是奇數的也用硬體：fork 改兩行，現在就發一次 release**（第 2 段；怎麼改在「奇數的寬高」，比較在 `details.md` 的「奇數的寬高」）。
   - 為什麼：有硬體就用硬體，這份做完時就沒有這個例外。
   - 代價：這種影片很少，單獨為它發一次 release；三個平台的 hash 都要換，另外兩台機器也要重新下載。
   - 同一次也放上游的一個修正（`0caba94885`，2026-12-24）：CPU 解 VP9 時，在 x86-64 上會讀到參考畫面的記憶體後面。只改四行，單獨放要再發一次 release。
   - 不選先用軟體、下次 fork 為別的事發 release 時順便改（草稿的看法）：省一次 release，但是在那之前奇數的影片都用 CPU 解。
   - 不選一直用軟體：顯示卡明明解得了。

## 待決定

無。

## 之後的可能

- 10 bit 的 VP9（profile 2，HDR）：軟體解碼、Viz 的色彩和 P010 的 texture 都要一起做。
- AV1：元件也在 FFmpeg 裡，要另外發 release；AMD 上同時解兩部會出錯（`../0265-hardware-decoding-windows/details.md` 的「別人碰過的驅動問題」）。

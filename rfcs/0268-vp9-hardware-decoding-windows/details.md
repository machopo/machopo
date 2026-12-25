# RFC 0268 的細節

2026-12-25 查的原始碼：我們的 FFmpeg（`grempreg` 的 `6f19a8a8cc`，就是 `machopo-v9.1-2`）、FFmpeg 的 `master`、Chromium `65b9e8130b`、Firefox 和 Ladybird 當天的主線。標【推論】的是從讀到的東西推出來的，標【照記憶】的沒有查。沒有在顯示卡上試新的東西。

## VP9 和 H.264 不一樣的地方

FFmpeg 的 VP9 硬體解碼是 `libavcodec/d3d12va_vp9.c`（171 行），填給驅動的參數和 D3D11 共用（`dxva2_vp9.c`），交給驅動的那一段和 H.264 共用（`d3d12va_decode.c`）。

| 什麼 | H.264 | VP9 | 對我們 |
| --- | --- | --- | --- |
| 檔案另外給的設定 | `avcC` | 沒有，每一張自己說 | `extra_data` 是空的 |
| 顯示的順序 | 有 B-frame，晚一兩張才交出來 | 解的順序就是顯示的順序，送一包最多來一張 | 追進度時「先交下一張」（RFC 0265 第 12 條）比較有用【推論】 |
| 不顯示的畫面 | 沒有 | 有，常和下一張放在同一個封包 | FFmpeg 自己拆（`vp9_superframe_split`）；同時在解的可能不只兩張【推論】 |
| 再放一次舊的 | 沒有 | 有，那一包只有檔頭 | 交出來的是同一張 texture |
| 最多參考幾張 | 照 level，FFmpeg 一律配 17 張 | 8 張，配 9 張 | 顯示卡的記憶體比 H.264 少（量了：4K 409 對 520 MiB，整個 `machopo`，見 `progress.md`） |
| texture 的大小 | 16 的倍數，比畫面大 | 就是畫面的大小 | 奇數時建不起來 |
| 中途換大小 | 從不參考舊畫面的那一張開始 | 任何一張都可以 | 下一節 |
| 送壓縮資料的 buffer | 照每一包的大小配（上游的 `9997fd0606`） | 同左 | 一包比畫面大也不會寫過頭。上游在那之前補過 VP9 的檢查（`a633df56a4`），舊的版本沒有；我們的已經是新的 |

GPU process 裡會跑到、讀網頁資料的 C，照函式的行數加起來約 2,800 行：`vp9.c` 約 1,200（檔頭、機率表、換大小、管參考的畫面）、`cbs_vp9.c` 和它的語法表 1,100、拆封包 170、讀機率的 50、填參數和交給驅動的約 300。

## 中途換大小的三種做法

FFmpeg 現在怎麼做（`vp9.c` 的 `update_size`、`d3d12va_decode.c` 的 `ff_d3d12va_get_surface_index`）：

1. 讀到新的大小，問 `get_format` 要用什麼格式。問之前先拆掉舊的硬體解碼器，回答 D3D12 就建一個新的。
2. 新的解碼器有一張空的表，記著哪一張 texture 是第幾張參考。
3. 填參數時照 8 張參考去表裡找。舊的大小的都找不到：寫一行 `Could not get surface index. Using 0 instead.`，回 0。
4. 正在解的這一張也拿到 0。
   - 這一張是 key frame：不看參考，填 0 沒有關係，所以在 key frame 換大小解得對【推論】。
   - 不是：驅動以為參考的就是正在寫的那一張。沒有錯誤。

D3D12 本身做得到：每一張參考可以帶自己的 decoder heap（`D3D12_VIDEO_DECODE_REFERENCE_FRAMES` 的 `ppHeaps`）。FFmpeg 沒有填。

| | A：建新的解碼器，同一包再送一次 | B：換大小就換軟體 | C：改 fork，參考的找不到就說錯 |
| --- | --- | --- | --- |
| 在 key frame 換大小 | 硬體 | 軟體，直到影片結束 | 硬體 |
| 不是 key frame | 新的解碼器沒有參考的畫面，FFmpeg 說錯，軟體 | 軟體 | 軟體 |
| 要寫的【粗估】 | 約 30 行：`get_format` 裡幾行，和 `viz` 的「丟掉、重建、再送」 | `get_format` 裡幾行 | FFmpeg 裡約 10 行，要發一次 release |
| 沒有顯示卡測得到嗎 | 測得到：`get_format` 可以單獨叫，再送一次的那段用假的解碼器 | 測得到 | 測不到：建得起硬體的解碼器才走得到 |
| 驅動會不會看到對不上的參考 | 不會 | 不會 | 不會；但是在 key frame 上，用不到的舊參考都填成 0，驅動理不理沒有試過 |

- 選了 A（`README.md` 的第 3 條），做好的也是它：不是 key frame 時，新的解碼器對那一包說的是資料壞了，在顯示卡上試過，之後同一個 device 照樣解。草稿先寫的是 B，理由是會碰到的檔案少、A 要約 40 行；查過之後兩點都不成立：
  - Chrome 錄下來的影片真的會中途換大小（它的 `MediaRecorder` 在大小變了時重開編碼器）。選 B，那些影片換過一次大小之後就一直用 CPU。
  - `viz` 的解碼 thread 本來就會丟掉解碼器、需要時再建（拖曳之後），借出去的畫面照樣有效；A 只是在換大小時也走那條路。
- 網頁可以故意每一張都換大小，讓解碼器一直重建。和一直拖曳一樣：都在那部影片自己的 thread 上，只有它變慢。
- 認得出「第二次問」：第一次回答 D3D12 之後，FFmpeg 的 `pix_fmt` 就一直是它，問第二次時還在，所以不用另外記。H.264 也會問第二次，照舊回答可以，所以要看是哪一種格式。
- 回答不行之後，FFmpeg 把大小改回舊的，這一包說錯，舊的那個解碼器就不能再用。

## 奇數的寬高

- **有多少**：2026-12-25 用 Wikimedia Commons 的 API 看了 500 部影片（463 部是 WebM）的大小，和其中 113 個轉成 VP9 的版本，一個奇數的都沒有。Chrome 錄分頁和錄螢幕時，自己會把寬高修成偶數。做得出來的是用 `libvpx` 直接轉檔、沒有指定偶數的。
- **奇數的建不起來**：2026-12-25 在 WARP（CPU 的 D3D12）上建 NV12 的 texture，853×481、853×480、854×481 都是 `E_INVALIDARG`，854×480 和 854×482 建得起來。
- **怎麼用得到硬體**：把 texture 的寬高加大到偶數，多出來的一行、一列不畫。兩個地方可以做，都要發一次 fork 的 release；選了第一個（`README.md` 的第 4 條）：
  - FFmpeg 的 `ff_d3d12va_common_frame_params` 加兩個 `FFALIGN`。D3D11 的同一段本來就會對齊到 16。
  - 我們的 `get_format` 自己做這件事（Ladybird 這樣做，用的是公開的 API，不改 FFmpeg）：要的函式和型別（`avcodec_get_hw_frames_parameters`、`av_hwframe_ctx_init`、`AVHWFramesContext`）不在現在的 release 產生的綁定裡；還要多幾處 `unsafe`。
- **改了之後解得對**：2026-12-25 在 RX 7900 XTX（驅動 32.0.32031.5009）上，用本機編的 fork 解 854×480、853×480、854×481、853×481 各 48 張（有不顯示的畫面，也有再放一次的），每個像素都和軟體解的一樣；texture 的寬高是湊成偶數的，看得見的範圍是原本的大小。
- 發一次 release 在 fork 的 CI 上要 4 到 13 分鐘（前四次），再換掉 `grempreg.txt` 裡每個平台的 hash。macOS 的硬體解碼不經過 FFmpeg（RFC 0267），不會為它發，所以沒有別的 release 可以搭。
- **發到哪裡**：`machopo-v9.1-3`，2026-12-25 發布；四個平台都編好了，macOS 的到第三次才分到機器。

## Chromium 為 VP9 關掉的

`gpu/config/gpu_driver_bug_list.json` 裡，Windows 上有 `disable_accelerated_vp9_decode` 的。對 H.264 也關掉的五條（328、352、353、354、465）已經在我們的清單上，它們關的是整個解碼器。

| 編號 | 哪些 | 理由 | 抄不抄（`README.md` 的第 2 條） |
| --- | --- | --- | --- |
| 224 | Windows 10 15063 之前 | 支援得不好 | 不抄：D3D12 的解碼要更新的 Windows【照記憶】 |
| 225 | Intel 的 Broadwell（`0x16xx`）、Cherry Trail（`0x22xx`）、Skylake（`0x19xx`） | 太慢：Skylake 的 VP9 一部分在 CPU 和一般的運算單元上解，下一代 Kaby Lake 才整個由專用的電路解 | 抄 |
| 226 | Intel 的驅動，21.20.16.4542 之前 | 有的影片會停住 | 抄。Haswell、Broadwell 的驅動停在 20.19，都在裡面【推論】 |
| 387 | 314 種舊的 AMD | 沒有解 VP9 的硬體。清單原本是為了別的：驅動在建大於 1920 × 1088 的解碼器時會當掉 | 不抄：有 D3D12 的只有 10 種（`0x130f 0x6798 0x67b1 0x6821 0x683d 0x9830 0x983d 0x9850 0x9851 0x9874`），FFmpeg 建解碼器之前先問，驅動會說沒有【推論】 |
| 388 | 14 種舊的 Intel（Sandy Bridge 到 Haswell） | 同上，連問大於 1920 × 1088 行不行都會出錯 | 不用另外抄：它們的驅動都比 226 說的舊【推論】 |
| 397 | Intel `0x591B`，驅動 26.20.100.6998 | 當掉 | 抄 |
| 406 | Intel 的驅動，23.20.16.4974 到 5044 | 不收送進去的資料 | 抄 |
| 426 | Intel 以外的 | 一個封包裡有好幾層大小的 VP9（視訊會議用的） | 不抄：`<video>` 沒有這種資料 |

NVIDIA 沒有 VP9 專屬的，只有大小：Chromium 和 Firefox 都不讓它解小於 128 的，我們本來就要寬 128、高 360 以上。

這份清單是給 D3D11 的。D3D12 的 VP9 沒有人公開整理過；別人碰到的在 `../0265-hardware-decoding-windows/details.md` 的「別人碰過的驅動問題」，和 VP9 有關的（Arc 140T 的顏色、NVIDIA 太小的）都已經避開。

## 其他瀏覽器怎麼做

| | Chromium | Firefox | Ladybird |
| --- | --- | --- | --- |
| 誰解析 VP9 | 自己的 C++（`Vp9Parser`、`VP9Decoder`） | Nightly 和 Developer Edition 是 FFmpeg；其他的是 Media Foundation | FFmpeg |
| 走哪個 API | D3D11；D3D12 的還關著 | D3D11 | D3D12，2026-12-05 起 |
| 在 key frame 換大小 | 丟掉所有參考的畫面，重建解碼器，接著用硬體 | 解碼器前面有一層讀每一包的檔頭，大小變了就建新的解碼器（`VPXChangeMonitor`） | FFmpeg 重建 |
| 不是 key frame 時換大小 | 不解那一張，等下一個 key frame；超過 75 次就說錯 | 那一層只看 key frame，註解說其他的不合法；照樣送進解碼器 | 沒有看到處理，會走到上面說的「填 0」【推論】 |
| 奇數的寬高 | 照畫面的大小建 texture，建不起來就說錯【推論】 | 用 FFmpeg 的 D3D11 那條路，texture 對齊到 16【推論】 | texture 加大到偶數（2026-12-06，`5d8e276e78`） |
| 太小的 | NVIDIA 128 以下、其他的 64 以下 | NVIDIA 128 以下 | 128 以下 |

## 來源

- FFmpeg：`libavcodec/vp9.c`、`d3d12va_vp9.c`、`d3d12va_decode.c`、`dxva2_vp9.c`、`decode.c`（`ff_get_format`）。
- Chromium：`media/gpu/vp9_decoder.cc`、`media/gpu/accelerated_video_decoder.h`、`media/gpu/windows/supported_profile_helpers.cc`、`d3d12_video_decoder_backend.cc`；`gpu/config/gpu_driver_bug_list.json`、`gpu_util.cc`（Intel 的世代和裝置編號）。
- Chromium 錄影時換大小：`third_party/blink/renderer/modules/mediarecorder/media_recorder_encoder_wrapper.cc`（`Reconfigure`）。
- Firefox：`dom/media/platforms/wrappers/MediaChangeMonitor.cpp`、`dom/media/platforms/ffmpeg/FFmpegVideoDecoder.cpp`、`dom/media/platforms/wmf/DXVA2Manager.cpp`。
- Chromium 舊的那兩份清單為了什麼：80.0.3987.87 的 `supported_profile_helpers.cc` 的註解。
- Skylake 和 Kaby Lake 怎麼解 VP9：https://www.anandtech.com/show/10610/intel-announces-7th-gen-kaby-lake-14nm-plus-six-notebook-skus-desktop-coming-in-january/3
- Ladybird：`Libraries/LibMediaCodecs/FFmpeg/FFmpegD3D12VAVideoDecoder.cpp`。
- Wikimedia Commons 有哪些格式：它的 API（`prop=videoinfo&viprop=derivatives`），看了 `File:Big_Buck_Bunny_4K.webm`。

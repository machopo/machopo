# RFC 0265 的細節：硬體解碼，共用的部分和 Windows 的 H.264

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

**這些事實怎麼來的**（2026-12-24）：

- machopo 的現況是讀程式得到的（`eba556b7`）。
- Chromium 和 Firefox 是當天從原始碼讀的（Chromium 的 `main` 約 `668d4c04`，Firefox 約 `a98a0a57`），沒有開起來實測。
- 「實測紀錄」是一個原型量的，不是 machopo：程式和怎麼跑在 `prototype/`。
- 標【推論】的是從讀到的東西推出來的，標【照記憶】的沒有查，標【粗估】的沒有根據可以算。

## 實測紀錄

2026-12-24，Windows 11 Home build 26300、i9-13900K、AMD Radeon RX 7900 XTX（驅動 32.0.32031.5009）、3840 × 2160。沒有 NVIDIA 和 Intel 的顯示卡可以試。

原型先照 machopo 的 GPU process 開 wgpu 的 D3D12 device（`sunaba` 的 policy、降權的順序都一樣），再用五種方式解同一串封包，把畫面用這個 wgpu device 取樣出來：FFmpeg 的軟體解碼、FFmpeg 的 D3D12VA 和 D3D11VA、Media Foundation 配 D3D12 和 D3D11。FFmpeg 是我們的 fork（9.1），多編了 `h264_d3d11va`、`h264_d3d11va2`、`h264_d3d12va` 和 VP9 的三個；Windows 的壓縮檔從 2,712,196 變成 2,884,653 個位元組。

### 像素對不對

把畫出來的每一張讀回 CPU，算整部影片的雜湊，和軟體解的比。

| 影片 | FFmpeg D3D11，複製一次 | FFmpeg D3D12，原樣 | Media Foundation D3D11，複製一次 | Media Foundation D3D12，原樣 |
| --- | --- | --- | --- | --- |
| 320 × 240，240 張 | 相同 | 相同 | 相同 | 相同 |
| 1080p 60 fps，300 張 | 相同 | 相同 | 相同 | 相同 |
| 4K 60 fps，180 張 | 相同 | 相同 | 沒比 | 沒比 |
| WPT 的 `movie_300.mp4`，7,200 張 | 沒比 | 相同 | 沒比 | 沒比 |
| VP9 的 1080p 60 fps，300 張 | 相同 | 相同 | — | — |

這些也都相同：96 × 80、178 × 146、1366 × 768、608 × 1080，64 × 64（只試過 D3D12）；720 × 576 交錯（MBAFF）；720p 一張 8 個 slice、CAVLC、8 張參考、B-frame 當參考；解到一半清空再從頭解（只試過 D3D12）；一直拿著 16 張和 40 張不還（只試過 D3D12）。

- **16 × 16**：驅動說支援，解出來每一張都是 0，沒有錯誤，D3D12 的除錯層也沒有話說。
- **High 10 和 4:2:2**：第一包就說不行（`-1094995529`），不會當掉。
- **沒有 GPU 時（WARP）**：D3D12 沒有 `ID3D12VideoDevice`（`0x80004002`），FFmpeg 開解碼器時就失敗。
- 原型沒有開 FFmpeg 的 `AV_EF_EXPLODE`。沒開時，把一個 slice 交給驅動失敗只寫 log（`h264dec.c`），整張交出去失敗才會回報。

### 要多久

全速解完，畫到一張 texture、不讀回來，機器閒著，各跑 3 次取中位數。CPU 時間用 `GetProcessTimes` 量，它一格是 15.6 ms，所以只看得出大概；準的在後面「照播放的速度」。

| | 1080p 60 fps，300 張：全部 | 每張的 CPU | 第一張 | private | GPU 記憶體 | 4K 60 fps，180 張：全部 | 每張的 CPU | 第一張 | private | GPU 記憶體 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 軟體（FFmpeg） | 107 ms | 2.6 ms | 19 ms | +123 MiB | 0 | 169 ms | 7.6 ms | 57 ms | +418 MiB | 0 |
| FFmpeg D3D11，複製一次 | 304 ms | 0.4 ms | 34 ms | +168 MiB | +115 MiB | 407 ms | 0.35 ms | 40 ms | +376 MiB | +257 MiB |
| FFmpeg D3D12，原樣 | 294 ms | 0.2 ms | 10 ms | +99 MiB | +80 MiB | 433 ms | 0.3 ms | 11 ms | +236 MiB | +211 MiB |
| Media Foundation D3D11，複製一次 | 307 ms | 0.5 ms | 37 ms | +165 MiB | +124 MiB | 417 ms | 0.5 ms | 59 ms | +374 MiB | +300 MiB |
| Media Foundation D3D12，原樣 | 349 ms | 0.3 ms | 24 ms | +46 MiB | +105 MiB | 460 ms（一次 2,944 ms） | 0.4 到 1.0 ms | 30 ms | +112 MiB | +289 MiB |

- `README.md` 的百分比不是這張表的，是後面「照播放的速度」的：全速時軟體在很多核上同時解，算出來的偏高。
- 「換成軟體要多久接上」：key frame 在 10 秒前是 600 張，照軟體全速的 0.36 ms（1080p）和 0.94 ms（4K）一張算。
- **4K 那部軟體解起來比真的影片輕**：它是 x264 的 `ultrafast` 編的，沒有 CABAC、deblocking 和 B-frame。真的 4K 影片軟體解會更慢。
- 顯示卡一張約 1 ms（1080p）和 2.3 ms（4K）；軟體在 24 核上同時解好幾張，所以全速反而快。要緊的是 CPU 的時間，不是全速多快。
- D3D11 的第一張含建它的 device（約 26 ms），之後才開的影片不用再等。

照播放的速度（60 fps），重開機之後量的。CPU 用 `QueryProcessCycleTime` 算；硬體的含畫到一張 texture，軟體的只有解碼：

| | 一張的 CPU | 佔一個 CPU | 一張解好之後還要等多久：中位數、99% | 主記憶體 | 顯示卡記憶體 |
| --- | --- | --- | --- | --- | --- |
| 軟體，1080p | 2.2 ms | 13% | — | +123 MiB | 0 |
| 軟體，4K | 3.8 ms | 23% | — | +417 MiB | 0 |
| D3D11，1080p | 0.40 ms | 2.4% | 3.1、4.8 ms | +107 MiB | +98 MiB |
| D3D11，4K | 0.49 ms | 2.9% | 8.9、9.5 ms | +335 MiB | +281 MiB |
| D3D12，1080p | 0.61 ms | 3.7% | 0、0 ms | +84 MiB | +73 MiB |
| D3D12，4K | 0.63 ms | 3.8% | 8.5、9.0 ms | +214 MiB | +196 MiB |
| D3D11，8 部 1080p | 0.31 ms | 合起來 15% | 6.1、8.0 ms | +720 MiB | +776 MiB |
| D3D12，8 部 1080p | 0.53 ms | 合起來 25% | 0、0 ms | +674 MiB | +579 MiB |

- 「還要等多久」是從 FFmpeg 交出一張，到顯示卡真的做完（D3D11 的含複製）。1080p 的影片有 B-frame，FFmpeg 晚一兩張才交出來，所以 D3D12 的早就好了；4K 的沒有，8.5 ms 幾乎就是解一張的時間（顯示卡閒著時會降速，全速時是 1.3 ms）。

### 在 sandbox 裡

和 machopo 的 GPU process 同一份 policy，建好 D3D12 的 device 之後降權。

| | 降權之前要做的 | 結果 |
| --- | --- | --- |
| FFmpeg D3D12 | 沒有 | 降了之後直接能用。先暖機一次（19.6 ms）只是讓第一張快一點 |
| FFmpeg D3D11 | 建好 D3D11 的 device，一直留著 | 降了之後開得了新的解碼器，像素相同 |
| Media Foundation D3D11 | 同上，再加 `MFStartup`，真的開一個解碼器解過（共 84 到 94 ms） | 能用，像素相同 |
| Media Foundation D3D12 | `MFStartup`，真的解過（11 到 37 ms） | 能用，像素相同 |

- **D3D11 的 device 降權之後建不出來**（`0x887A0004`）。只先載入 DLL，或建過再丟掉，都不行。它載入 `amdxx64.dll`、`atidxx64.dll`、`apphelp.dll` 和 `amdenc64.dll`。原型順便印的時間是 sandbox 裡 65 到 83 ms、外面 26 到 72 ms；單獨量的短一些（下一節），差在哪裡沒有查，以那邊的為準。
- Media Foundation 降權之後不能用 `CoCreateInstance` 建解碼器，要從 `msmpeg2vdec.dll` 的 `DllGetClassObject` 拿。

### 多建一個 device 要多久

2026-12-24，打算用 D3D11 時量的；改用 Viz 的 D3D12 device 之後不用多建了。只建 device，不解碼。照 GPU process 的順序進同一份 policy 的 sandbox，從 process 的 `main` 算到兩個 device 都好了、降完權。輪流跑，取中位數：不限制核心的每種 20 次，限制的每種 12 次。

| 怎麼建 D3D11 的 | 不限制核心 | 只給 4 條硬體執行緒 | 只給 2 條 |
| --- | --- | --- | --- |
| 不建（現在） | 87 ms | 107 ms | 106 ms |
| Viz 的 D3D12 好了再建 | 129 ms | 155 ms | 156 ms |
| 先建它，再建 D3D12 的 | 131 ms | — | — |
| 另一條 thread，等 Viz 挑好顯示卡才開始 | 115 ms | 150 ms | 152 ms |
| 另一條 thread，一開始就開始 | 88 ms | 138 ms，12 次有 2 次失敗 | 141 ms |

- 記憶體和怎麼建無關：private 從 270 變成 300 MiB，顯示卡的從 169 變成 180 MiB。
- 每一種建出來的，降權之後都能用：它畫一張 1280 × 720 的 NV12，Viz 那邊的 device 開得了，取樣讀回來每個像素都對。
- 整個瀏覽器從啟動到第一個畫面是 208 ms（headless，`perf` 的 build，放在快的核心上；不指定核心時 361 ms）。renderer 在 GPU process 開始之後 14 ms 就起來了，GPU process 要 107 ms 才降完權，大家都在等它。所以它慢多少，第一個畫面就晚多少【推論】：多 42 ms 是一到兩成。
- 沒有量的：開機後第一次啟動（DLL 要從磁碟讀），NVIDIA 和 Intel 的驅動。

### 兩個 device 同時建，偶爾會找不到顯示卡

最後兩種要兩條 thread 同時拿著一開始的 token。`sunaba` 0.1.4 做不到，量的時候用的是本機改過的一份，沒有發。

- 只給 4 條硬體執行緒時，頭 72 次有 4 次，D3D11 還在建，wgpu 就說沒有這張顯示卡。之後再跑 535 次（261 次故意錯開兩邊開始的時間）沒有再發生，所以它很少見，要剛好撞上。照順序建的約 200 次都沒有。
- **原因是 Windows 載入 DLL 的方式**【推論，下一點是證據】：一條 thread 在載入 DLL 時，別的 thread 如果正在等 loader（每條 thread 開始時都會），會順手替它做事，包括打開還缺的 DLL。降權之前只有建 device 的 thread 有一開始的 token，幫忙的那條沒有，就打不開。驅動建 device 時會開自己的 thread，兩個 device 同時建就會撞上。
- 不用顯示卡就試得出來：在同一個 sandbox 裡反覆載入六個系統的 DLL，沒有別的 thread 在開始時 7,698 次全部成功；有一條 thread 一直在開新的 thread 時，7,566 次有 69 次失敗，`0x80070005`（存取被拒）和 `0x8007007e`（找不到模組）都有。`sunaba` 已經讓 loader 不開自己的 thread（`LoaderThreads`），擋不到這種；新的 thread 一開始就把 token 借給它也沒有用，那時已經等過了。
- 現在的 GPU process 建 Viz 的 device 時，理論上也碰得到，但是很少：`main` 的 build 啟動 281 次，每次都找到了顯示卡。

### 解碼器的 texture 能不能原樣給 Viz

- D3D12 解出來的本來就在 Viz 的 device 上，直接取樣，除錯層沒有抱怨（有沒有標成可以同時存取都一樣）。
- D3D11 解出來的在 D3D11 的 device 上，要讓 D3D12 開它：
  - FFmpeg：把 texture array 標成可以共用，D3D12 開它的時候 D3D12 的 device 沒了（`0x887A0005`）。machopo 裡這就是 Viz 的 device。1080p 和 320 × 240 各試一次都是。
  - Media Foundation：不讓開（`0x80070057`）。
  - 複製到我們自己的單張 texture（D3D11 建，`D3D11_RESOURCE_MISC_SHARED | D3D11_RESOURCE_MISC_SHARED_NTHANDLE`），D3D12 開得了，像素相同。

### 兩個 device 之間等一張要多久

2026-12-24，打算用 D3D11 時量的。只量複製和等，不解碼：D3D11 的 device 把一張 NV12 複製進兩個 device 都開得了的 texture，Viz 那邊的 device 取樣它，畫到一張 4K 的 texture。一秒 60 張，每種 150 張、兩輪，取中位數。來源是普通的 texture，不是解碼器的，沒有用到影片引擎。

| | 解碼的 thread 在 CPU 上等 | Viz 的 GPU 自己等 |
| --- | --- | --- |
| 從開始複製到 Viz 畫完，1080p | 1.2 ms | 1.1 ms |
| 從開始複製到 Viz 畫完，4K | 1.1 ms | 0.9 ms |
| 解碼的 thread 一張用的 CPU | 35 到 60 µs | 33 到 49 µs |
| 有一張故意晚 500 ms 才做完 | Viz 的下一個 frame 照樣 0.6 ms 畫完 | Viz 的下一個 frame 晚了 500 ms，它畫的是別的東西也一樣 |

- 最後一列和幾個 device 無關：Viz 的 queue 只有一條，等一個 fence 時，排在後面的全部跟著等。
- 在 CPU 上等過的 160 張（1080p 120 張、4K 40 張），Viz 讀到的像素都對。
- **Viz 自己畫得很重時，複製要排在它後面**：Viz 每個 frame 用 GPU 8 ms 時，一張要等 6.6 到 8.3 ms（中位數），最多 16 ms；用 14 ms 時是 10 到 11 ms，最多也是 16 ms。複製和 Viz 的畫圖用同一個引擎，所以誰等都一樣【推論】。影片提早解好 4 張，60 fps 時是 67 ms，夠用。把解碼的 device 的 GPU 優先權調到最高（`SetGPUThreadPriority(7)`）沒有差別。
- 全速複製，一次只有一張在路上：GPU 閒著時一秒 8,000 張以上；Viz 每個 frame 用 14 ms 時，4K 剩 480 張，同時兩張在路上是 686 張。

### 多小的不用硬體

2026-12-25 在開發機上量軟體解小影片的 CPU（`testsrc2` 加雜訊，30 fps，High，B-frame，400 kbps 到 6 Mbps；scoop 的 FFmpeg，兩條 thread，只在快的核心上，各跑 5 次取中位數，每次 3,000 張）。交給 Viz 要複製一次，用第 1 段量的 1080p 照像素算；硬體的用上面 D3D12 的 1080p 和 4K，它幾乎和大小無關，小的沒有量【推論】。

| 高度 | 軟體解一張 | 加上複製 | 硬體一張 |
| --- | --- | --- | --- |
| 240 | 0.26 ms（0.24 到 0.32） | 約 0.3 ms | 約 0.6 ms |
| 360 | 0.47 ms（0.44 到 0.55） | 約 0.6 ms | 約 0.6 ms |
| 480 | 0.88 ms（0.84 到 1.00） | 約 1.1 ms | 約 0.6 ms |
| 720 | 1.65 ms（1.55 到 1.91） | 約 2.2 ms | 約 0.6 ms |
| 1080 | 3.17 ms（3.14 到 3.76） | — | 0.61 ms |

- 1080p 的比「照播放的速度」那張表的 2.2 ms 多：影片不一樣，這裡只拿來比大小。
- Chromium 的桌面版寫的是 720，2024-09-20 改成每個平台都是 360（`07147aba6a`）；2025-03-29 才對一般的影片檔打開（`a808cad79e`），MSE 的不看高度：它的數據說一般的影片檔第一張比較快出來、比較少停下來等資料，MSE 的沒有比較好。
- Firefox 的 132 × 132 是它檢查顯示卡用的影片的大小（`WMFVideoMFTManager.cpp`）；Ladybird 的 128 × 128 是因為 NVIDIA 的驅動（下面的「別人碰過的驅動問題」）。

### 驅動說支援什麼

問 `D3D12_FEATURE_VIDEO_DECODE_SUPPORT`，一種格式 21 個大小約 0.05 ms：

| 格式 | 從 | 到 |
| --- | --- | --- |
| H.264（8 bit 4:2:0） | 16 × 16 | 4096 × 4096（7680 × 4320 不行） |
| VP9、AV1、HEVC | 16 × 16 | 8192 × 4352 |
| VP8 | 沒有 | |

都要求 `REFERENCE_ONLY_ALLOCATIONS_REQUIRED`：畫面和參考要分開放。

### 一個解碼器要多少顯示卡記憶體

2026-12-24 問驅動的（原型的 `sizes`，沒有解碼）：texture 用 `GetResourceAllocationInfo`，工作記憶體（decoder heap）用 `D3D12_FEATURE_VIDEO_DECODER_HEAP_SIZE`。

| | 一張畫面 | 一張參考 | 工作記憶體，照 17 張參考 | 照影片要的張數 |
| --- | --- | --- | --- | --- |
| 1920 × 1088 | 3.75 MiB | 3.19 MiB | 26.9 MiB | 9.0 MiB（5 張） |
| 2560 × 1440 | 5.62 MiB | 5.44 MiB | 47.5 MiB | 23.7 MiB（8 張） |
| 3840 × 2160 | 12.94 MiB | 12.00 MiB | 106.8 MiB | 41.5 MiB（6 張） |
| 4096 × 4096 | 24.00 MiB | 24.00 MiB | 216.0 MiB | 216.0 MiB（17 張） |

- **FFmpeg 對 H.264 一律照 17 張配**工作記憶體（`d3d12va_h264.c` 的 `max_num_ref`），影片只參考 1 張也一樣。在 fork 裡改成照影片的 SPS，一部 4K 可以省 65 MiB、1080p 省 18 MiB；沒有試。
- **最多要多少**＝工作記憶體＋（參考的張數＋1）張參考＋（參考的張數＋等著照順序出來的＋正在解的 2 張＋renderer 拿著的 8 張）張畫面。照影片的 level 最多可以參考幾張、等著出來的 2 張算：1080p（4 張）103 MiB、1440p（7 張）198 MiB、4K（5 張）399 MiB。平常播用得比較少，量到的是 73 MiB（1080p）和 196 MiB（4K，那部只參考 1 張），對得上。
- **故意做得最大的**（4096 × 4096、參考 16 張；FFmpeg 不看 level，照收）：約 1.2 GiB 一部。

### 顯示卡當掉的經過

2026-12-24 13:43 起，Windows 的錯誤報告記了七次 `LiveKernelEvent` 141（顯示卡的一個引擎逾時）：13:43、13:46、13:47、13:48、13:49、14:01、14:02。之前 14 天一次都沒有。

1. **13:43:53**：量 4K 的時間，只有一個程式、一個解碼器，Media Foundation 的 D3D12 有一次停了 2,944 ms（另外兩次約 460 ms）。之後單獨跑的 FFmpeg D3D12 都對。
2. **13:46:32**：第一次讓好幾個程式同時用 FFmpeg 的 D3D12 解，其中兩個的 device 沒了（`0x887A0006`）。單獨再跑都對。
3. **13:47:27 到 13:47:49**：六個程式同時解不同的影片，三輪。第一輪壞 1 個，第二輪 2 個，第三輪 6 個全壞。
4. **13:48:03 起**：改用 D3D11，六個同時跑三輪，沒有錯誤，但是每一張都是 0。接著單獨跑之前對的影片，也都是 0。
5. **13:49**：用現成的 `ffmpeg` 指令確認：`d3d11va`、`d3d12va` 出錯，`dxva2` 的內容不對；1080p、4K、VP9 都一樣。裝置管理員說顯示卡正常，畫面和其他 3D 的東西看起來也正常。
6. **14:01、14:02**：又兩次。這時原型已經停了十幾分鐘，是電腦上別的程式碰到的【推論】。
7. **16:07**：又一次。電腦還沒重新開機，試驗的程式都沒有在跑，也是別的程式【推論】。兩個小時後，影片引擎還是壞的。

看得出來的：

- 影片引擎壞了之後不會自己好，而且**D3D11 不會說錯，只是給全 0 的畫面**。D3D12 會：一解 device 就沒了。
- 第 4 步的「D3D11 同時很多個沒事」不算數：那時引擎已經壞了。
- **不是「好幾個程式同時用 D3D12」的錯，至少不是單獨的原因**：重開機之後照第 2、3 步再做一遍，還加倍，完全沒有事（下一節）。
- 剩下的懷疑是第 1 步（Media Foundation 的 D3D12，第一次當掉就是它，那時引擎還是好的）和 16 × 16 的影片（第 2 步是第一次跑它）。兩種我們都不會用，沒有再試。是驅動的問題還是用法的問題也不知道。

### 重開機之後，兩種各試一輪

2026-12-24 16:44 到 16:58，照打算的做法：和 GPU process 一樣的 sandbox，解碼器都在降權之後才開，每個自己一條 thread，在 CPU 上等一張做完，再由 Viz 那邊的 device 取樣。一次只跑一個，每做完一項就看 Windows 的錯誤報告，再用現成的 `ffmpeg` 核對影片引擎還好。

| 試什麼 | D3D11，複製一次 | D3D12，原樣 |
| --- | --- | --- |
| 1 個，1080p 和 4K | 對 | 對 |
| 同時 2、4、8 個 1080p，4、8 個 4K | 對 | 對 |
| 　全速時一秒幾張：8 個 1080p、4 個 4K、8 個 4K | 1,326、453、515 | 2,030、765、803 |
| 8 個同時，每個的影片大小都不同（96 × 80 到 4K） | 對 | 對 |
| 中途換大小：一個解碼器輪流解這 8 部，最多 4 個同時 | 對 | 對 |
| 反覆開關：每個只解 12 包就丟掉，8 條 thread 同時 | 662 個，對 | 1,104 個，對 |
| 6 個程式同時，各 1 個 | 2 輪，對 | 3 輪，對 |
| 6 個程式同時，各 2 個、一直換大小 | 對 | 對；三個用 D3D11、三個用 D3D12 也對 |
| 照播放的速度，4 個、20 秒 | 沒有一張晚 | 沒有一張晚 |
| 弄壞的資料：改幾個 bit、截斷、蓋掉一段、整包丟掉 | 2,235 張，device 還在，之後正常的影片都對 | 2,781 張，一樣 |
| 逐張比過像素的 | 74,275 張，0 張錯 | 109,416 張，0 張錯 |

- **`LiveKernelEvent` 從重開機到做完一次都沒有**，每次核對引擎都是好的。所以在引擎正常時，兩種在這張卡上都穩。
- 弄壞的資料解得比較慢（一張最多 243 ms），FFmpeg 只在少數幾包說錯，其他的照樣給出畫面：壞掉的畫面不會被當成錯誤。
- D3D11 只配影片的 level 要的張數（1080p 6 張、4K 7 張）也都對，但是記憶體和配 23 張一樣，一點都沒有少：這個驅動應該是用到才真的配【推論】。

### 沒有試到的

- NVIDIA 和 Intel 的顯示卡。開發機的 CPU（i9-13900K）自己有一個 Intel 的內顯（UHD 770），現在 Windows 看不到它，多半是 BIOS 關著【推論】；打開的話就有一張舊的 Intel 可以試。
- 播好幾個小時。
- Viz 自己畫得很重時真的解碼（量過的只有複製，「兩個 device 之間等一張要多久」）。
- 影片引擎已經壞了的電腦上，開硬體解碼會怎樣。下午那次 FFmpeg 的 D3D12 是 device 沒了（`0x887A0006`），D3D11 是給全 0 的畫面、不說錯。

## 選項的比較

### 1. 解碼器在哪個 process

| | GPU process（選的；Chromium 在 Windows、macOS、Linux 上，Firefox 在 Windows 上） | 專用的解碼 process（Firefox 在 macOS、Linux 上的 RDD process；Chromium 在 ChromeOS 上的 utility process） |
| --- | --- | --- |
| 畫面給 Viz | 同一個 process、同一個 device，原樣取樣 | 跨 process：texture 的 handle 要由 Browser 轉交。RFC 0262 的規則是 Browser 不收 child 交來的 handle，要開例外 |
| 解碼器或驅動當掉，或把 device 弄壞 | GPU process 一起結束，所有分頁重畫（約 0.2 秒），算一次當掉。靠「結束時正在解碼，就不再開」只發生一次 | 只影響影片 |
| 卡住 | Viz 不等它（第 4 點），到 Windows 收走 device 為止（約 2 秒）；device 也是 Viz 的，接著就和上一列一樣 | 只影響影片 |
| 被網頁攻破時 | 看得到、改得了所有分頁的畫面 | 只看得到影片 |
| 沒有影片時 | 沒有代價 | 沒有代價：第一次用到才開 |
| 第一部影片 | 直接開始 | 要等 process 啟動和建 device【推論：200 到 300 ms】 |
| 要做的 | process、sandbox、重開、watchdog 都有了 | 三個平台各一套；多兩種通道 |
| RFC 0258 的「FFmpeg 不進 GPU process」 | 由 FFmpeg 解析就要開例外 | 守得住 |
| 規模 | `README.md` 的「分階段」 | 再多 2 到 3 個 commit【粗估】 |

選了 GPU process（2026-12-24；改用 D3D12 之後重看過，維持：啟動的代價沒有了，但是解碼弄壞 device 時 Viz 的也沒了）。安全和穩定是專用的好，Chromium 在 ChromeOS 上就是為了這兩件事搬出去的；但是代價在三個平台上都要付，而它擋掉的兩件事各有別的辦法：當掉只會發生一次，攻破之後碰不到畫面以外的東西。之後要搬出去時，訊息和播放流程都不用改，改的是畫面怎麼到 Viz。

**軟體解碼為什麼不跟著進來**。RFC 0258 第 5 條當時的理由，現在是這樣：

| 當時的理由 | 軟體解碼放進來的話 | 硬體解碼 |
| --- | --- | --- |
| 連續弄當它，就會退回 Browser 的 process，在沒有 sandbox 的地方解析 | 還是會 | 不會：當掉一次就不再開，退回之後也不用 |
| Windows 上被攻破的 GPU process 能完全控制每個 renderer | RFC 0262 收回了 handle，不成立了 | 一樣 |
| 一部壞的影片讓所有分頁都要重畫 | 會，再播一次還會再當 | 最多一次，之後由 renderer 的軟體解碼接手 |
| 退回之後和 `--in-process-gpu` 時還是要在 renderer 有一份，聲音也在那裡解 | 所以不會真的只剩一條路 | 那一份就是它的退路 |

還有兩件。軟體解碼要跑的程式多得多：硬體只跑解析（約 10,200 行），軟體還要解像素（H.264 專用的約 23,700 行，含組合語言），2024 年以來兩個寫到 buffer 外面的錯都在解像素的部分（下一項）。它吃的 CPU 也會和所有分頁的合成擠在同一個 process。

硬體解碼沒有得選：renderer 的 sandbox 碰不到顯示卡。所以軟體留在最嚴的 sandbox、硬體進 GPU process，出事時前者接手。

**不管誰解析，壓縮的資料最後都要交給顯示卡的驅動**，它是別人的原生程式，就載入在 GPU process 裡。所以硬體解碼本身就是「三選二」的例外，下一項選的是例外有多大。

### 2. 誰解析 H.264

解像素的都是顯示卡，三個選項最後都經過 Windows 的 Direct3D。這裡說的是它之前的：參數、每一塊的開頭、哪幾張是參考、照什麼順序出來。Media Foundation 是 Direct3D 上面的一層，替你解析；另外兩個直接用 Direct3D。

| | FFmpeg（選的） | Media Foundation | 用 Rust 解析，自己呼叫 D3D12 |
| --- | --- | --- | --- |
| 誰用 | Firefox 的 VP9 和 AV1（Nightly 和 Developer Edition）；影片播放器（mpv、Kodi、LAV Filters【照記憶】）。瀏覽器裡沒有人用它的 D3D11VA 解 H.264，也沒有人用它的 D3D12VA；Firefox 在 Linux 上的 H.264 由系統裝的 FFmpeg 解析，走 VA-API | Firefox 的 H.264（它自己帶的 FFmpeg 沒有編 H.264）；Chromium 到 2023 年 | Chromium（它的是 C++） |
| 網頁的資料由誰解析 | FFmpeg，C | Windows 的元件，C++【照記憶】 | 我們的，Rust |
| 安全更新 | 我們重編 fork、發新版 | Windows Update | 我們 |
| 要寫的 | 少：開 device、拿 texture（原型約 130 行） | 中：開解碼器、餵、排空、中途換大小（原型約 170 行，沒有換大小） | 多，見下面 |
| 和軟體解碼 | 同一份解析，順序、時間、什麼算錯都一樣 | 兩套 | 兩套 |
| 降權之前 | 不用做什麼 | 真的解一次（配 D3D12 是 11 到 37 ms） | 不用做什麼【推論】 |
| 會默默改用軟體解嗎 | 不會，只收 D3D12 的格式 | 會（Firefox 的註解），要另外查 | 不會 |
| 各家驅動的怪癖 | FFmpeg 處理過的照用；D3D12 的比較新，處理過的比 D3D11 少 | 系統處理一部分；Firefox 還是要自己擋（例如舊的 AMD 驅動），而且能繞的辦法不多 | 自己碰到才知道，而我們只有一張 AMD |
| 在這台上 | 重開機之後試的都過 | 配 D3D12 就是第一次讓影片引擎當掉的那一種 | 沒有做 |
| VP9 | 多編一個元件（試過，像素相同） | 要有 Microsoft 的 VP9 Video Extensions：這台 Windows 11 家用版內建，但不是每台都有（Firefox 有人回報找不到） | 再寫一套 |
| macOS、Linux | 同一種介面（VideoToolbox、VA-API、Vulkan） | 沒有 | macOS 由系統解析；Linux 同一套 |
| RFC 0258 的「FFmpeg 不進 GPU process」 | 開一個例外 | 字面上守得住，但一樣是不安全的語言在解析 | 守得住 |

選了 FFmpeg（2026-12-24；改用 D3D12 之後重看過，維持）：要寫的最少，兩條路的行為一定一樣，換成軟體時接得上。它最大的缺點是把 C 的解析器放進 GPU process。

**兩家都在離開 Media Foundation**（2026-12-24 查的）：

- Chromium 以前也用它解 H.264。2016 年 12 月開始做直接呼叫 Direct3D 11 的，寫的理由是「可能比較省電，出問題時也比較好查，中間不隔一個 Media Foundation 的元件」；舊的從 M112 關掉，2023-06-02 刪掉 5,165 行（`51f418c2a3`）。
- Firefox 的 VP9 和 AV1 正在換成 FFmpeg 的 D3D11VA：Nightly 2025-03-21 打開，Developer Edition 2026-12-10，Beta 和正式版還沒有。他們的工程師 2024 年寫的理由（bug 1893427）：Media Foundation 這條路沒有直接用 Direct3D 的測得多，Chromium 收到的回報也幫不到 Firefox；出問題時因為它包得太高層，能繞的辦法不夠；它不支援 D3D11 的 fence 和 D3D12（D3D12 現在可以了，原型在這台的 Windows 11 上用過）。同一個 bug 裡也有人提醒：驅動自己的問題，換成 FFmpeg 還是會碰到。

它在我們這裡能用：原型在 GPU process 的 sandbox 裡解過，像素和軟體解的相同，時間和記憶體也和 FFmpeg 的差不多。

**這個 C 的解析器有多大、出過什麼錯**（fork 的 `3ac2f082e0`）：硬體這條路會跑到的檔案（`h264dec.c`、`h264_ps.c`、`h264_slice.c`、`h264_refs.c`、`h2645_sei.c` 等 13 個）約 10,200 行，含一部分只有軟體解碼才用到的；D3D12VA 的部分約 2,700 行（`dxva2_h264.c`、`d3d12va_h264.c`、`d3d12va_decode.c`、`hwcontext_d3d12va.c`），D3D11VA 的約 3,500 行。Chromium 做同一件事的 C++ 約 4,900 行，不支援交錯。2024 年以來這些檔案修過的記憶體錯誤，fork 都有了：

- 硬體這條路走不到的：兩個會寫到 buffer 外面（`39e1969303`、`c79dfd29e6`）、一個空指標（`1772386392`），都是解像素時才發生。
- 兩條路都會跑到的：SEI 的資料放掉之後才寫（`f435ce22e1`）、SEI 的一個欄位沒初始化就用（`e22a1ed712`）、參考清單的尾端留著舊的指標（`1886c3269d`）。
- 只有 D3D12VA 的，都是 2026 年：封包比固定大小的 buffer 大時會寫到外面，先是加了檢查（`19e81f9260`），之後改成照實際大小配（`9997fd0606`）；參考用的 texture 越用越少、最後解不下去（`bcd2c69e08`）；照編碼的大小配，不是照顯示的（`2e92077e22`）。12 月 21 日還有一個 device 少放掉一次的（`6c3b7c053c`），fork 沒有：所有解碼器共用一個 FFmpeg 的 device 的話，只差一次。

解析的部分和 renderer 裡的軟體解碼是同一份程式，它的 fuzzer 也跑得到；跑不到的是 D3D12VA 的部分。那一段 2023-12 才有（D3D11VA 是 2015-05，`d8039ef8d2`），瀏覽器裡只有 Ladybird 在用，只解 VP9 和 AV1（2026-12-05 起；H.264 它交給 Media Foundation）。

Chromium 自己的規則（`rule-of-2.md`）把 GPU process 算成高權限，不該在裡面用不安全的語言解析網頁的資料；它的 H.264 解析器還是 C++，同一個資料夾裡的 JPEG 解析器已經換成 Rust。

**用 Rust 要寫多少**：ChromeOS 的 `cros-codecs`（BSD-3，crates.io 上 0.0.6）不開任何 feature 時只有解析器和 H.264 的 DPB，依賴只有 `log`，看起來 Windows 上也編得過【推論，沒有編】。它的 H.264 解析器約 2,650 行、DPB 約 1,240 行、共用的約 960 行，不含測試；DPB 沒有測試。我們要寫的：

- 一張一張的順序（照 Chromium 的 `h264_decoder.cc`，2,042 行；`cros-codecs` 有自己的 1,350 行，但是綁著 Linux 的 feature）。
- 填給驅動的參數（Chromium 的 `d3d_h264_accelerator.cc`，409 行）。
- 自己呼叫 D3D12 的解碼（原型沒有做）。要自己管的比 D3D11 多：command list、fence、參考和畫面分開放。

合計約 2,000 行，再加測試【粗估】。Chromium 遇到交錯的影片就說不支援、換軟體，所以這一塊可以不做。

**第四個選項，在 renderer 解析、只把參數送過去**：GPU process 不用碰壓縮資料的結構。但是參數照樣是網頁說了算，要一個一個檢查；FFmpeg 也沒有「只解析、把參數交出來」的介面，要在 fork 裡寫一個假的硬體。不選。

### 3. D3D11 或 D3D12，用哪個 device

| | D3D12，Viz 的 device（選的） | D3D12，另外建一個獨立的 | D3D11，自己的 device |
| --- | --- | --- | --- |
| 給 Viz | 原樣取樣 | 原樣取樣 | 在 GPU 上複製一次 |
| 啟動，每次都要，不管有沒有影片 | 不用 | 慢 33 ms；主記憶體 26 MiB | 慢 42 ms；主記憶體 30 MiB、顯示卡的 10 MiB |
| 解碼弄壞 device | Viz 的也沒了，整個 GPU process 換新：所有分頁重畫約 0.2 秒，算一次當掉，之後這次執行不再用硬體 | 只壞解碼的 | 只壞解碼的 |
| 一張的 CPU，60 fps | 1080p 0.61 ms、4K 0.63 ms | 沒量 | 0.40 ms、0.49 ms |
| 全速，8 個 1080p 同時 | 一秒 2,030 張 | 沒量 | 一秒 1,326 張 |
| 播一部的記憶體 | 1080p：主記憶體 84 MiB、顯示卡的 73 MiB；4K：214、196 MiB | 沒量 | 107、98 MiB；335、281 MiB |
| Viz 自己畫得很重時 | 解碼在影片引擎上，不用排【推論】 | 同左 | 複製要排在它後面，最多等 16 ms |
| 要多寫的 | 沒有 | 降權之前建好、兩個 device 都開得了的 texture | 再加上 texture 的池子和複製 |
| 在這台上 | 重開機之後試的都過 | 沒有試過解碼 | 重開機之後試的都過 |
| 比較舊的顯示卡 | 驅動沒有 D3D12 的解碼時只能用軟體【推論：多半是舊的內顯，沒有查到清單】 | 同左，還要驅動支援獨立的 device | 多半有 |
| 別人的回報 | 「別人碰過的驅動問題」 | 同左 | 沒有特別找 |
| 誰在用 | Chromium 有，2026-12 還在改寫，`kD3D12VideoDecoder` 預設關著，註解說還沒處理這張卡要求的 `REFERENCE_ONLY_ALLOCATIONS_REQUIRED`；它的 D3D12 影片編碼已經預設打開（`kD3D12VideoEncodeAccelerator`）；Firefox 沒有；Ladybird 2026-12-05 起預設用 | 沒有看到 | Chromium 和 Firefox 都是，和合成同一個 device |
| 之後的 L3 | 沒查做不做得到 | 同左 | Chromium 把影片直接交給作業系統當一層時，swap chain 用的是 D3D11 的 device（`swap_chain_presenter.cc`） |

選了 D3D12、Viz 的 device（2026-12-24）。同一天先選的是 D3D11，說好兩種都好好試過之後，D3D12 穩就改用它，又當掉才維持。當時不選 D3D12 的三個理由，現在是這樣：

- **在這台上讓影片引擎當過**：重開機之後照樣做一遍沒有事，不是它單獨的錯（「顯示卡當掉的經過」）。
- **解碼弄壞 device 時 Viz 也沒了**：還成立，但是一次執行最多發生一次。
- **沒有瀏覽器預設用它解碼，所以各家的驅動被測得少**：漏算了 Ladybird，它 2026-12-05 起預設用。但是才三個星期，就碰到兩個驅動的問題（「別人碰過的驅動問題」），所以「被測得少」還成立；我們又沒有 NVIDIA 和 Intel 的機器，只能靠清單和換軟體擋。

自己的 D3D11 device 的代價每一件都不大（上表的啟動、記憶體、複製、排隊），但是都是一直要付的。獨立的 D3D12 device 只換到一件事，就是解碼弄壞 device 時 Viz 照樣畫；每次啟動都慢 33 ms 來換一次執行最多發生一次的事，不划算。

**獨立的 D3D12 device 怎麼建**：平常的 `D3D12CreateDevice` 在一個 process、一張卡上只給一個 device，新的 Windows 可以用 `ID3D12DeviceFactory` 另外建（微軟的 `IndependentDevices.md`；驅動也要支援）。在這台上，照 GPU process 的 sandbox 試過，沒有解碼：

- 它的 NV12 texture 建成可以共用的，Viz 的 device 直接開來取樣，不用複製，像素都對。
- 故意讓它壞掉（`RemoveDevice()`），Viz 的照樣能用。
- 降權之後一樣建不出來（`0x887A0004`）。降權之前建要 33 ms，主記憶體多 26 MiB。

**為什麼合成和解碼不能像 Chromium 那樣共用一個 D3D11 的 device**：Viz 用 wgpu 畫，而 wgpu 在 Windows 上只有 D3D12、Vulkan 和 GL；D3D11 的後端 0.19（2024-01）拿掉了，更新紀錄說它本來就沒有做完。Chromium 的 ANGLE 和 Dawn 都有 D3D11 的後端，Windows 上預設也用它。要共用，只能是解碼跟著 Viz 用 D3D12（選的），或替 wgpu 補一個後端。微軟的 D3D11On12（把 D3D11 疊在 D3D12 的 device 上）也解得了碼，但是它底下叫的就是 D3D12 的解碼（`VideoDecode.cpp`）。

**D3D12 的 texture 是用到才建**：FFmpeg 每張畫面一個 `ID3D12Resource`，沒有上限，所以張數跟著影片參考幾張和外面拿著幾張走。顯示卡要求畫面和參考分開放時，它另外建參考用的，最多是參考的張數加一（`get_reference_only_resource`）。中途換大小時，它丟掉舊的硬體解碼器、再問一次要用什麼格式（`get_format`），舊的畫面還有人拿著就留著：試過 8 種大小輪流，像素都對。

**回頭用 D3D11 的話**，這些是查過的：

- 解碼器的 texture 要一開始就配好一大張 array，FFmpeg 一律配 17 張。可以在 `get_format` 裡改成影片的 level 要的張數加 2（1080p 6 張、4K 7 張），試過都對，但是在這台上不省記憶體。
- 不複製要解碼器的每張畫面各自一張 texture，驅動才可能讓它共用。Firefox 替自己的 FFmpeg 加了這個（`d3d11va-separate-textures.patch`），只給 VP9 和 AV1；Chromium 也有，但是對 AMD 整個關掉：「Shared-handle D3D11 video decoder output textures cause visual corruption on top rows on AMD GPUs」（`gpu_driver_bug_list.json` 第 507 條）。
- device 要在降權之前建好。Viz 的好了再建最簡單，選過這種：啟動慢 42 ms，建不出來也只是這次沒有硬體解碼。和 Viz 的同時建量不出時間差別，但是 Viz 偶爾會找不到顯示卡（「兩個 device 同時建，偶爾會找不到顯示卡」），`sunaba` 也要多發一版。先畫出視窗的 UI 再建，UI 不變慢，網頁的內容照樣晚 42 ms【推論】。

### 4. 誰等一張做完

FFmpeg 把一張交出來時，顯示卡可能還在解它，Viz 要等它做完才能讀。D3D11 在同一個 device 上會自己排好先後；D3D12 不會，要自己寫明。

| | 解碼的 thread 在 CPU 上等（選的） | Viz 的 GPU 自己等 |
| --- | --- | --- |
| 怎麼做 | fence 加一個 event，做完了才告訴 renderer 有這一張 | 馬上告訴 renderer；這一張帶著 fence，Viz 畫它之前叫自己的 queue 等（wgpu-hal 的 `add_wait_fence`，原型用過） |
| 一張多久能用 | 等它解完：4K 8.5 ms；有 B-frame 的 1080p 是 0，FFmpeg 本來就晚一兩張才交出來 | 馬上 |
| 看得出來嗎 | 影片先解好 4 張（60 fps 時是 67 ms），平常看不出來；開始播和拖曳之後的第一張 4K 晚 8.5 ms，不到一個 frame | 不會 |
| 某一張很慢（弄壞的影片一張最多 243 ms） | 只有那部影片頓一下 | 來不及時整個視窗跟著頓，Viz 畫的是別的東西也一樣（故意讓一張晚 500 ms 試過，「兩個 device 之間等一張要多久」） |
| 解碼卡住 | 頁面照樣畫，到 Windows 判定逾時、收走 device 為止（約 2 秒） | 整個視窗停到那時候 |
| 即時的影像（視訊通話） | 每張都晚解碼的時間 | 沒有這個代價 |
| thread | 等的時候那條 thread 不能做別的，所以一個解碼器一條（第 7 項） | 一條就夠 |
| 要寫的 | 少：Viz 只會拿到做好的畫面 | 每張畫面帶著 fence 經過 shared image 到 Viz，只有 Windows 這樣；`viz_platform` 多一處 `unsafe` |

其他瀏覽器（2026-12-24 讀的）：

| | 誰等 |
| --- | --- |
| Chromium，Windows 的 D3D11（預設） | GPU。合成和解碼是同一個 device，D3D11 自己排；不是同一個時用 fence（`D3DSharedFence`） |
| Chromium，Windows 的 D3D12（預設關著） | GPU。交給顯示卡之前就把 fence 和值交給那一張（`SetFenceAndValue`） |
| Firefox，Windows 的 D3D11 | GPU，和 Chromium 一樣（`gfx.direct3d11.reuse-decoder-device` 預設打開；不是同一個時用 `FenceD3D11`） |
| Firefox，Linux | VA-API 是 CPU：每張都叫 `vaSyncSurface`。Vulkan 是 GPU：畫面帶著 semaphore |
| Chromium，Linux 的 VA-API | 解完一張之後沒有看到明確的等；註解說 `vaEndPicture` 照理不會等，但是看起來會等到做完 |
| Chromium、Firefox、Safari，macOS | VideoToolbox 解完才叫回來，等於解碼那邊等，沒得選 |

選了 CPU 上等（2026-12-24），和兩家在 Windows 上的不一樣：

- 它們在 Windows 上幾乎是免費的：同一個 D3D11 device 自己會排。我們的 D3D12 沒有這種，兩種都要自己寫，CPU 等的寫得少。Firefox 那樣排也付過代價：NVIDIA 上合成有 18.5% 的時間卡在等解碼，texture 分開之後是 2.3%（`2c155106b0`）。
- 它們有視訊通話，每張早幾毫秒看得出來；machopo 還沒有。
- macOS 只能是「做好了才說」。Windows 也這樣的話，「有這一張」在三個平台上是同一個意思。
- 之後要改成 GPU 等，只動 Windows 的解碼器和 `viz`，訊息和播放流程不用改。

另外兩種做法：

- **畫面先交出去，Viz 畫之前看一眼 fence，還沒好就畫上一張**：解碼的 thread 不用等，但是要另外有人在它好了的時候叫醒 Viz（暫停時換一張，之後沒有下一個 frame）。多一條路，省下的只有那條 thread 的等待，先不做。
- **等的時候先把下一張交給顯示卡**，也能少等，而且不影響介面。先照一次一張寫（2026-12-24），真的解碼器接上之後量了，選了它，最多 2 張同時在解（2026-12-25，`README.md` 的第 12 條）：
  - 別人：Chromium 的 D3D12 解碼器最多 4 張同時在做（`GetMaxDecodeRequests()`），GStreamer 4 張（`ASYNC_DEPTH`），Ladybird 2 張（`MAX_FRAMES_DECODING`；和我們一樣在 CPU 上等，最接近）。Firefox 在 Windows 上交了就往下做，不等。macOS 上三家都用 VideoToolbox 的非同步（`kVTDecodeFrame_EnableAsynchronousDecompression`），也是先交下一張。只有 Firefox 在 Linux 上用 VA-API 時每張都等完（`vaSyncSurface`）。
  - 照播放的速度沒有差：有 B-frame 的影片，FFmpeg 晚一兩張才交出來，那時早就解完，不用等；沒有 B-frame 的 4K 60 fps，一張等 8.5 ms，來得及。
  - 拖曳之後追進度時，只有**沒有 B-frame 的影片**會慢；有 B-frame 的沒有差別，因為 FFmpeg 晚一兩張才交出來，等的時候後面的早就交給顯示卡了：

    | 影片（60 fps） | 一次一張 | 先交 1 張 | 先交 3 張 | 追 10 秒（600 張）差多少 |
    | --- | ---: | ---: | ---: | ---: |
    | 1080p，有 B-frame，300 張 | 309 ms | 310 ms | 311 ms | 沒有差 |
    | 1080p，沒有，300 張 | 427 ms | 307 ms | 309 ms | 0.24 秒（0.86 → 0.61） |
    | 4K，有 B-frame，180 張 | 469 ms | 468 ms | 467 ms | 沒有差 |
    | 4K，沒有，180 張 | 640 ms | 457 ms | 457 ms | 0.61 秒（2.13 → 1.52） |

    先交 1 張就到顯示卡的極限，3 張沒有更快。
  - 怎麼量的：RX 7900 XTX，在 repo 的暫存副本裡加一個開關，走和 GPU process 裡一樣的解碼 thread，最多 4 包在路上，畫面一到就還；不含 process 之間的訊息。一部影片從建解碼器到最後一張，三種輪流，第一輪不算，再跑 5 輪取中位數。影片是 `testsrc2` 加雜訊，兩部是原型的，另外兩部只改 `-bf`（4K 有 B-frame 的用 `veryfast`）。副本沒有留。
  - 做好之後再量一次（同一天，同樣的影片和量法，程式是做好的那一份，只多一個改張數的開關）：

    | 影片（60 fps） | 一次一張 | 兩張同時（現在的） | 追 10 秒（600 張）差多少 |
    | --- | ---: | ---: | ---: |
    | 1080p，有 B-frame，300 張 | 311 ms | 306 ms | 沒有差 |
    | 1080p，沒有，300 張 | 412 ms | 306 ms | 0.21 秒（0.82 → 0.61） |
    | 4K，有 B-frame，180 張 | 468 ms | 467 ms | 沒有差 |
    | 4K，沒有，180 張 | 535 ms | 456 ms | 0.26 秒（1.78 → 1.52） |

    兩張同時的和上面量的一樣，都到了極限。4K 省下的比上面少，因為這次一次一張的比較快（535 ms，上面是 640 ms），為什麼沒有查。

### 5. 畫面的號碼誰配

- **解碼器自己數「第幾張」，renderer 要用時再配 shared image 的號碼**（看法）：shared image 的號碼照舊只有 renderer 會配，建立、銷毀、額度的規則都不變；不要的那幾張不佔號碼。多一則很短的訊息，軟體解碼時本來就有這一則。
- renderer 先給一串號碼，解碼器照順序用：少一則訊息，但是一包不一定剛好一張畫面，順序也不同，沒用到的號碼要記著還回去。
- GPU process 配（Chromium 的畫面帶著它自己的 mailbox）：shared image 的號碼變成兩邊都會配，要分開範圍。

### 6. 自我檢查

解一小段已知的影片，和正確的像素比：

| | 每次執行，第一次要用硬體時 | 換了驅動或更新過才做，結果記下來 | 不檢查（選的） | 每部影片的第一張，軟體也解一次來比 |
| --- | --- | --- | --- | --- |
| 抓得到 | 引擎壞了、驅動整個不行、顏色不對 | 同左 | 抓不到，使用者自己看到 | 再加上「只有這個大小不行」 |
| 代價 | 第一部影片多約 40 ms【推論】 | 平常沒有 | 沒有 | 每部多解一張、讀回一張：4K 約 60 ms；軟體解像素的程式要進 GPU process，或把畫面傳回 renderer |
| 壞處 | 影片引擎本來就壞的電腦上，每次執行所有分頁都會重畫一次 | 一次沒過，就算重開機已經好了，也要等下次更新才再試；要寫存檔和過期的規則 | 只能靠清單，而 D3D12 的沒有現成的 | 拖曳之後才壞的還是抓不到 |
| 誰 | 沒有看到 | Firefox | Chromium（靠清單）、Ladybird（Windows 上連清單都沒有） | 沒有看到 |

選了不檢查（2026-12-24），先建議過的是第一個。下面是當時查到的，之後要加的時候用得上。

- **解錯而不說錯，真的會發生**：
  - Intel Arc 140T（「別人碰過的驅動問題」）：和我們一樣是 FFmpeg 的 D3D12VA、直接取樣，亮度對、顏色全壞，沒有錯誤。Ladybird 用一段 160 × 120 的純藍色影片就看得出來。
  - Firefox 自己的統計（2026-12-24 的，過去 14 天、抽 1%）：389,808 次檢查裡，影片的畫面不對 2,179 次（0.56%），途中當掉 1,034 次（0.27%），超過時間 8,946 次（2.3%）。不全是解碼的錯：它看的是畫到視窗裡的顏色，沒有硬體解碼的機器也算在內。另外有 22.7% 是影片以外的那一塊先不對，沒有看到影片。
  - 我們自己的：引擎壞掉之後，D3D11 每一張都是 0（「顯示卡當掉的經過」）。
- **要走真的影片那條路**：解碼、由 Viz 取樣、讀回來，每個像素都比。Ladybird 那個只看有沒有錯誤、或只看亮度都抓不到。檢查用的影片至少 128 × 128（NVIDIA）。
- **抓不到的**：只有某些大小才壞、拖曳之後才壞、解到後面才壞。
- **Firefox 怎麼做**：螢幕外的視窗播一段 132 × 132 的影片，看四個角的顏色，每個 channel 差 64 以內就算對，最多 20 秒。不對或途中當掉就記下來，不再用硬體解碼；超過時間的不算。
- **不問驅動每一張解得好不好**（`D3D12_QUERY_DATA_VIDEO_DECODE_STATISTICS`）：文件說它講的是資料有沒有問題，不是驅動自己有沒有解對。Chromium、FFmpeg、GStreamer 的 D3D12 解碼器都沒有用。

影片引擎已經壞掉的電腦上，D3D12 是一解 device 就沒了（`0x887A0006`），Viz 的也是：不管檢不檢查，第一次解都會碰到：所有分頁重畫一次，之後這次執行不再用硬體。所以不檢查也不會漏掉這一種，漏掉的是驅動自己解錯的。

### 7. 解碼的 thread 怎麼分

| | 一個解碼器一條（選的） | 全部共用一條 |
| --- | --- | --- |
| 一部解得慢或卡住 | 只有那部停 | 全部的影片都停 |
| 幾部一起播 | 互不等待。原型這樣試過 8 部同時，像素都對 | 輪流等。照單獨播一部時量到的，4K 一張要等 8.5 ms，兩部 4K 60 fps 一秒就要等 1,020 ms，排不下【推論：沒有真的這樣跑；忙的時候顯示卡會升速，一張會快一些】 |
| 對驅動 | 同時交好幾部給它 | 一次只解一部，最保守 |
| 代價 | 一條 thread 約 170 KiB（2026-12-24 量的：閒著、stack 用過 128 KiB），和一部 1080p 的 84 MiB 比可以不計 | 一條 |

選了一個解碼器一條（2026-12-24）。其他瀏覽器（同一天讀的）：

| | 解碼用哪條 thread |
| --- | --- |
| Chromium，Windows | GPU process 的主 thread，和其他 GPU 的工作同一條；另開一條的 `kDedicatedMediaServiceThread` 在 Windows 上預設關著 |
| Chromium，macOS | 所有解碼器共用一條（同一個開關，預設打開） |
| Chromium，Linux 的 VA-API | 一個解碼器一條（`VideoDecoderPipeline` 的 `GetDecoderTaskRunner`，`DEDICATED`） |
| Firefox | 每個解碼器各自排隊（`TaskQueue`），全部共用最多 4 條（`MediaPDecoder`） |
| Safari | 送出去的共用一條（`WebCoreDecompressionSession` 的 `queueSingleton`），真的解碼在 VideoToolbox 自己的 thread 上 |

Chromium 在 Windows 上能和別的工作共用，是因為它把一張交給顯示卡就走；我們的 thread 會等（第 4 項）。

### 8. 上限

| | 只限個數（選的） | 每個 renderer 一個記憶體額度，開的時候照最多會用的先扣 | 一樣的額度，用到才扣 |
| --- | --- | --- | --- |
| 什麼時候退回軟體 | 已經有 32 個，或顯示卡真的建不出 texture | 額度不夠時，就算顯示卡還很空。1 GiB 放得下兩部 4K | 同左，但是播到一半才發現，頓 0.2 到 0.6 秒，可能是早就在播的那部 |
| 惡意的網頁 | 可以塞滿顯示卡：8 部最大的約 10 GiB，32 部約 38 GiB | 一個 renderer 最多 1 GiB，但是分頁的 tile 一樣塞得滿 | 同左 |
| 要寫的 | 一個計數 | 照 SPS 算張數、問驅動大小、扣和還，另外和 shared image 的總數合起來看 | 替 FFmpeg 配 texture，一張一張算 |
| 誰 | Chromium（`MojoVideoDecoderService`，128 個）、Firefox（8 個） | 沒有看到 | 沒有看到 |

選了只限個數（2026-12-24）。先建議過第二個，理由是「解碼和 Viz 共用 device，塞滿會影響所有分頁」，重看之後不成立：兩家在 Windows 上預設也共用；而且現在所有 shared image 合起來的上限是電腦記憶體的一半（開發機是 31.8 GiB），本來就可以比顯示卡的（24 GiB）多。

- **記憶體不夠時會怎樣**：微軟的文件說，process 超過系統給的預算時會不時被停住，或建東西失敗。之後真的碰到的話，可以先問系統還剩多少（`QueryVideoMemoryInfo`），快滿了才不開。
- **Chromium 的 128 個**的註解：同時太多可能讓系統不穩；2026-02 的統計，99% 的使用者在所有平台上不超過 24 個，需要的話可以再降。Firefox 的 8 個的註解：很吃顯示卡的資源。兩家超過時都換下一個解碼器，也就是軟體。
- **所有解碼器共用一兩個 command queue** 的話（GStreamer 的做法），NVIDIA 的 51 個就碰不到，個數還可以再放寬；要在 fork 裡讓 FFmpeg 用外面給的 queue。Chromium 的 D3D12 解碼器也有一個 TODO 說要共用。

### 9. 多久算卡住

| | GPU process 不數，等 Windows；renderer 數 10 秒（選的） | GPU process 數 1 秒，renderer 數 2 秒（草稿的） | 都不數，只靠 Windows 和 watchdog |
| --- | --- | --- | --- |
| 顯示卡卡住時，影片停多久 | 約 3 秒【推論】：Windows 收走 device，GPU process 換新，影片換軟體 | 1 秒換軟體；接著 Windows 照樣收走 device，所有分頁重畫 | 同第一個 |
| 卡在驅動的呼叫裡，或 Windows 的時限被調長了 | 10 秒 | 1 到 2 秒 | 30 到 60 秒，接著所有分頁重畫 |
| 誤判時 | 只有那部影片改用軟體 | 這次執行所有影片都不用硬體 | 不會誤判 |
| 要寫的 | renderer 一個計時；GPU process 記下每條 thread 從什麼時候開始等 | 兩邊各一個計時 | 解碼的 thread 也給 watchdog 看 |
| 誰 | Ladybird 也是由要畫面的那一邊數 10 秒，到了結束解碼的 process | 沒有看到 | Chromium；Firefox 差不多 |

選了第一個（2026-12-24）。

- **Windows 自己會數**（微軟的文件）：顯示卡的一件工作做太久，Windows 先叫它讓開，2 秒讓不開就收走 device，所有的 fence 都會被叫醒。所以在等的 thread 一定會回來，除非卡在驅動的呼叫裡。影片引擎逾時的話只重設那個引擎，但是那個 process 不能再用顯示卡。
- 我們碰過的那次（「顯示卡當掉的經過」的第 1 步）停了 2,944 ms，平常約 460 ms，所以 Windows 前後約 2.5 秒。這台電腦用的是預設的時限。
- **時限可以調長**（`TdrDelay`）：Adobe 的 Substance 3D Painter 的說明就叫使用者改成 60 秒。所以不能只靠 Windows。
- **GPU process 自己數容易誤判**：它數的含排隊，Windows 的不含。原型量過（2026-12-24）：D3D12，8 部同時全速解，一張最久等 88 ms；資料弄壞的是 243 ms。部數更多、顯示卡更慢時就可能碰到 1 秒【推論】。早 1 秒發現也沒有用，Windows 接著照樣收走 device。
- **renderer 數的是「輪到解碼器做事，而它沒有做」**：有包在路上，手上又不到 8 張。暫停的影片拿著 8 張時，解碼本來就停著，不算。收到這個解碼器的任何回答就重新數。
  - 怎麼數：整個 renderer 一條 thread，每秒看一次每個輪到它做事的解碼器，連續第 11 次看到它還沒有回答才算，所以是 10 到 11 秒。沒有解碼器輪到做事時，那條 thread 自己結束：暫停的影片不會一直叫醒電腦。
  - 數的是看了幾次，不是時鐘：電腦睡著、process 被停住時沒有人在看，中途到的回答在下一次看之前也已經讀了。原本打算看不算睡眠的時鐘（`LiveTicks`），時間到了再看通道裡有沒有還沒讀的，但是 `ipc` 的 IO thread 沒有計時，也問不出還有沒有沒讀的。
- **為什麼是 10 秒**：Ladybird 的數字，是 Windows 的約 2.5 秒的四倍，一般的卡住由 Windows 先發現。先建議過 5 秒，理由是 Ladybird 到了要結束整個 process，我們只換一部影片；10 秒更不容易誤判，只有 Windows 沒發現的時候多停 5 秒。
- **renderer 放棄之後**，那個解碼器還卡著，算在 32 個裡。有 thread 超過 5 秒沒有回來時，GPU process 不收新的，之後的影片直接用軟體，不用每部都先等 10 秒。它比 renderer 的 10 秒短，所以 renderer 放棄時一定已經成立；誤判的話，只是新的影片用軟體。不為了它結束 GPU process：換新的也不會再用硬體，只多重畫一次。Viz 也一起卡住的話，原本的 watchdog 會結束它。

其他瀏覽器在 Windows 上（2026-12-24 讀的）：

| | 解碼卡住時 |
| --- | --- |
| Chromium | 解碼沒有自己的計時。它在 GPU process 的主 thread 上叫驅動，一件工作超過 30 秒，watchdog 就結束 GPU process。D3D12 的解碼器在 CPU 上等 fence，沒有期限 |
| Firefox | 解碼沒有自己的計時。等一張 texture 的鎖最多 2 秒，等解碼和合成之間的鎖最多 10 到 20 秒。主 process 等 GPU process 回答，10 秒沒有就結束它（有的等到 20 秒） |
| Ladybird | 10 秒沒有進展就結束解碼的 process |

FFmpeg 的 D3D12 解碼自己等 fence 時也沒有期限，靠 Windows 叫醒。

### 10. 擋哪些顯示卡和驅動

不自我檢查（第 6 項），所以「解出來是錯的，沒有錯誤」只有這張清單擋得到。會說錯、會當掉的，另外有換軟體接著。根據在「Chromium 擋掉的驅動」和「別人碰過的驅動問題」。

| | 已知會壞的先用軟體（選的） | 同左，但是 Meteor Lake 和 Arrow Lake 多複製一次，照樣用硬體 | 只照 Chromium 的五條 | 只在試過的卡（AMD）上用 |
| --- | --- | --- | --- | --- |
| Meteor Lake、Arrow Lake 的內顯 | 軟體 | 硬體，每張先在顯示卡上複製到普通的 texture | 硬體，顏色會壞 | 軟體 |
| 舊的 Intel 內顯（名字有 HD，含 UHD） | 同時只有一個解碼器用硬體，其他的用軟體 | 同左 | 都用硬體；第一次同時解兩部時當掉，所有分頁重畫，之後這次執行都用軟體 | 軟體 |
| Chromium 的五條 | 軟體 | 軟體 | 軟體 | 軟體 |
| 其他的 NVIDIA、Intel | 硬體 | 硬體 | 硬體 | 軟體 |
| 其他的 AMD | 硬體 | 硬體 | 硬體 | 硬體 |
| 要寫的 | 一張表；解碼器個數的上限看顯示卡 | 再加一條複製的路：每張多一個 texture、多等一次，`viz_platform` 多幾處 `unsafe` | 一張表 | 一個判斷 |
| 測得到嗎 | 表對不對，用假的顯示卡資料測得到 | 複製對不對在 AMD 上測得到；有沒有真的修好，沒有機器可以看 | 同第一個 | 測得到 |
| 誰 | 沒有完全一樣的。GStreamer 在舊的 Intel 上是所有解碼器共用一個 queue | Veyra 的那個回報：H.264 和 HEVC 複製之後都對 | Chromium（它預設是 D3D11）；Ladybird 連這五條都沒有 | 沒有看到 |

選了第一個（2026-12-24）。

- **Meteor Lake 和 Arrow Lake 一定要處理**：我們要做的就是「直接取樣 FFmpeg 解出來的 texture」，兩個不相干的程式在 Arc 140T（Arrow Lake）上這樣做，顏色都壞了，H.264 也是。Meteor Lake 沒有人回報過 D3D12 的，是照 Chromium 的 450、467 和 Firefox 的 1933755 推的：它們都把這兩代放在一起【推論】。
- **改回 D3D11 也躲不掉**：第 3 項的 D3D11 是解完複製到共用的 NV12、給 Viz 的 D3D12 開，而 Chromium 的 467 說的就是這兩代這樣做畫面會花。所以不影響第 3 項的選擇。
- **為什麼不多複製一次**：這兩代的電腦用得到硬體，最合「有硬體就用硬體」。但是沒有機器可以看有沒有修好，沒修好的話使用者看到的是壞掉的顏色，比用軟體差。之後有人能試時再加。那時先試不用複製的：Ladybird 那台上，Media Foundation 配的 texture 直接取樣是對的，所以差別可能在怎麼配。FFmpeg 平常配的沒有帶 resource flag；我們會請它配成可以同時存取的（「真的解碼器要接上的」），也許這樣就好【推論】。
- **舊的 Intel 只讓一個用硬體**：上限本來就要數（第 8 項），這裡只是把 32 換成 1。前一個的 command queue 真的放掉了，才算空出來。讓所有解碼器共用一個 queue 可以不用限，但是要改 fork。
- **怎麼認**：wgpu 就給廠商、裝置、名字和驅動版本（`AdapterInfo`）。Meteor Lake 和 Arrow Lake 照 Chromium 的裝置編號（`0x7D` 和 `0xB6` 開頭）；舊的 Intel 只看名字：有「HD」的，或有「Iris」、沒有「Xe」的。這樣也會算到比較新的桌上型內顯，例如 UHD 770，寧可多擋。
  - GStreamer 的條件是內顯，加上 feature level 12_0 以下或名字有「HD」；它要的是第 11 代以前的（函式就叫 `is_intel_gen11_or_older`）。不照抄：wgpu 沒有給 feature level；而第 9 到 11 代叫 Iris 的（例如 Iris Plus）是 12_1，它也漏掉了【推論】。
  - 驅動的版本是 `AdapterInfo` 的 `driver`，Windows 的四段數字。NVIDIA 自己的版本是後兩段的最後五位：27.21.14.5148 是 451.48。Windows 沒有說版本時不擋。
- **清單上沒有的照樣不知道**：能靠的是 `--disable-accelerated-video-decode`，和有人回報之後加一條。

### script 要一張畫面

2026-12-25 在開發機上量的（RX 7900 XTX，wgpu 的 D3D12，和 Viz 一樣的 device）：一張 NV12 的 texture 分兩個 plane 畫到普通的 texture，複製到 CPU 讀得到的 buffer，等顯示卡做完，再複製出來。texture 是從記憶體填的，沒有解碼；讀回來每個 byte 都對。各 120 次，跑兩輪：

| | 中位數 | 90% | 最多 |
| --- | --- | --- | --- |
| 1080p，一張接一張 | 1.31、1.30 ms | 1.55、2.97 ms | 2.90、12.41 ms |
| 1080p，每張隔 16 ms | 2.86、2.41 ms | 3.75、3.87 ms | 4.86、4.73 ms |
| 4K，一張接一張 | 3.70、3.68 ms | 4.26、4.61 ms | 10.31、8.25 ms |
| 4K，每張隔 16 ms | 4.98、4.98 ms | 7.46、8.17 ms | 9.16、11.64 ms |

- 不含傳回 renderer 的（下面），也不含換成 RGBA 的（軟體解的一樣要換）。
- 畫一次再讀，不直接複製解碼器的 texture：用 COPY 的 queue 複製 NV12，這張 AMD 的卡會錯（「別人碰過的驅動問題」），而且畫一次就把要裁掉的邊也去掉了。

| | `drawImage(video)` 怎麼做 |
| --- | --- |
| Firefox | 同步的訊息向 GPU process 要那一張，放在共用記憶體裡回來（`PRemoteMediaManager.ipdl` 的 `Readback`、`ReadbackYCbCr`）；同一張的結果還有人用時不再要（`GPUVideoImage`） |
| Chromium | 用 GPU 合成時，在顯示卡上畫成 canvas 用的圖片，不讀回來（`video_frame_image_util.cc`）；不是的時候畫到記憶體裡的 surface。兩種都是網頁一拿就做好（`HTMLVideoElement::GetSourceImageForCanvas`），不拿著解碼器的畫面 |
| Ladybird | canvas 由合成的 process 畫，只告訴它畫哪一張（`canvas_draw_image.rs`） |
| Safari | 沒有查到底 |

三家都不會因為 `drawImage` 就改用軟體解。

做好之後，在 renderer 和 GPU process 各是自己的 process 時量的（同一台電腦，`perf` profile，`browser` 的 `how_long_a_picture_takes_to_read`）：從 renderer 要，到每個 byte 都在它的記憶體裡。畫面不是解出來的。各 120 次，跑兩輪：

| | 中位數 | 90% | 最多 |
| --- | --- | --- | --- |
| 1080p，一張接一張 | 6.36、4.83 ms | 8.46、8.70 ms | 48.88、21.85 ms |
| 1080p，每張隔 16 ms | 6.16、5.52 ms | 9.13、10.25 ms | 13.55、18.16 ms |
| 4K，一張接一張 | 15.42、18.16 ms | 24.76、25.15 ms | 28.82、31.48 ms |
| 4K，每張隔 16 ms | 18.29、20.52 ms | 29.15、27.27 ms | 35.64、34.11 ms |

- 比上面的表多出來的（1080p 約 3 ms、4K 約 13 ms）是傳回來：像素放在訊息裡，一次 64 KiB 經過 pipe，兩邊合起來複製五六次。
- **為什麼放在訊息裡**：這條通道的共用記憶體只有 renderer 寫得進去，GPU process 只能讀，所以 GPU process 被攻破也動不了 renderer 的記憶體（「安全」）。反過來的那一種還沒有，為了每張省幾 ms 先不做（`README.md` 的「之後的可能」）。Firefox 放在共用記憶體裡。
- **自己一條 thread、讀完就結束**：要等顯示卡，IO thread 和 Viz 都不能等；讀的時候少，不留著。
- **不用 wgpu 的等**：`Device::poll` 等的時候拿著一把鎖，Viz 要顯示下一個 frame 也要它。改成每 200 µs 看一次好了沒。
- **一個 renderer process 一次一張**：這樣 GPU process 替一個 renderer 拿著的，最多一張的像素。renderer 裡會要的不只 main thread：每個 canvas 有自己的 thread，影像的 thread 也會（`README.md` 的「和 RFC 0264 同時做」），所以在 renderer 這一側排隊。
- **做成 image 之後也讀得到**：網頁要畫的通常就是正在顯示的那一張。所以 Viz 記著那個 image，它不在了才算沒有。

## 其他瀏覽器怎麼做

Windows 上的：

| | Chromium | Firefox | 這份的看法 |
| --- | --- | --- | --- |
| 哪個 process | GPU process | GPU process | GPU process |
| 解析 | 自己的 C++（`H264Decoder`，不支援交錯） | H.264 是 Media Foundation；VP9、AV1 是 FFmpeg（Nightly 和 Developer Edition） | FFmpeg |
| API | D3D11；D3D12 有，預設關 | D3D11 | D3D12 |
| device | 和 ANGLE、Skia 同一個 D3D11 device，所以不用複製 | 預設和 WebRender 同一個 D3D11 device；擋掉時每個解碼器自己一個，用共用的 texture 和 fence | 和 Viz 同一個 D3D12 device |
| 誰等一張做完 | GPU | GPU | CPU（第 4 點） |
| 解碼的 thread | GPU process 的主 thread | 全部共用最多 4 條 | 一個解碼器一條（第 7 點） |
| 複製 | 盡量不複製；不行時 `CopyingTexture2DWrapper` | 盡量不複製；合成那邊拿著太多張時改成複製 | 不複製 |
| 解碼器的 texture 幾張 | 影片說的 DPB 加 6 | Media Foundation 自己配；不複製時請它在參考的張數之外多配 11 張 | 用到才建 |
| 在路上的包 | 4 | 沒查 | 4 |
| 同時幾個 | 128 | 8（`media.wmf.dxva.max-videos`） | 32（第 8 點） |
| 太小的 | 高度 360 以下軟體優先；硬體最小 64 × 64（註解說太低） | 小於 132 × 132 用軟體 | 高度 360 以下用軟體 |
| 選擇的順序 | 硬體 → libvpx → dav1d → FFmpeg，第一個開得起來的 | 硬體，不行換下一個 | 硬體 → FFmpeg |
| 第一張之前出錯 | 換下一個解碼器，留著的包重播（`DecoderStream`） | 關掉硬體、重建 | 換軟體 |
| 之後出錯 | 顯示卡的 device 沒了：整個播放重新開始（`ScheduleRestart`）；其他的是錯誤 | GPU process 當掉：重建，連續最多 2 次 | 換軟體，從留著的 key frame 接 |
| 擋壞的驅動 | 清單 | 清單加自我檢查 | 清單（第 6、10 點） |

兩家在別的平台上：

- macOS：都用 VideoToolbox。Firefox 在 RDD process，畫面是 IOSurface，自己照時間排順序。Chromium 在 GPU process。
- Linux：Chromium 在 GPU process，用 VA-API【照記憶】。Firefox 在 RDD process，依序試 Vulkan、VA-API、V4L2。
- ChromeOS：Chromium 放在 utility process，`media/media_options.gni` 的註解說是為了穩定和安全（`enable_oop_video_decoder`，只有 ChromeOS 打開）。

Ladybird 在 Windows 上（2026-12-24 讀的，2026-12-05 起預設打開）：

- 用 D3D12，合成也是。H.264、HEVC 由 Media Foundation 解析，VP9、AV1 由 FFmpeg。
- 解碼在專用的 process，texture 用共用的 handle 交給合成的 process。在 CPU 上等一張做完才交出去；最多兩張同時在顯示卡上，外面最多拿著 8 張。
- 10 秒沒有進展就當成卡住，結束那個 process。丟掉一個就加一，每 45 秒減一，到 3 就先用軟體。沒有自我檢查，也沒有擋 D3D12 的清單。

Chromium 的訊息（`video_decoder.mojom`），`README.md` 的那張表照著它：`Construct`、`Initialize(config) => (status, max_decode_requests, …)`、`Decode(buffer) => (status)`（結尾也是一包，等於「把剩下的交出來」）、`Reset() => ()`；client 收 `OnVideoFrameDecoded(frame, can_read_without_stalling, release_token?)`。還畫面的 `VideoFrameHandleReleaser` 和解碼器分開，所以解碼器關掉之後畫面還能用。

### Chromium 擋掉的驅動

硬體解 H.264 會碰到的，2026-12-24 讀的。

`gpu/config/gpu_driver_bug_list.json` 的 `disable_d3d11_video_decoder`：

| 哪一家 | 條件 | 條目 |
| --- | --- | --- |
| NVIDIA | 驅動 451.48 以前 | 328 |
| Intel | 裝置 `0x0166` | 352 |
| Intel | 裝置 `0x8a56`，驅動 26 到 27 | 353 |
| AMD | 裝置 `0x98e4`，驅動 24 到 27 | 354 |
| Intel | 裝置 `0x9a49`、`0x9a78`，驅動 27.20.100.8439 | 465 |

`gpu/config/software_rendering_list.json` 的 `accelerated_video_decode` 還有八條，都是 2009 到 2013 年左右的驅動（NVIDIA、Intel、AMD），加上 AMD 可切換顯示卡的獨立那一張。那些驅動多半給不出 machopo 要的 D3D12【推論】。

沒有哪一條關掉 D3D12 的解碼，只有五條關掉 D3D12 的編碼（`disable_d3d12_video_encoder`）。

另外有三條和解碼有關，不是關掉，是換個做法：

| 條目 | 哪一家 | 說什麼 | Chromium 怎麼避開 |
| --- | --- | --- | --- |
| 450 | Intel 的 Meteor Lake、Arrow Lake，驅動 32.0.101.6079 到 32.0.101.6971 | 解到 texture array 裡，畫面會花 | 一張一個 texture |
| 467 | Intel 的 Meteor Lake、Arrow Lake，不看驅動 | NV12 從 D3D11 給 D3D12，畫面會花 | 不這樣給 |
| 510 | Intel 全部 | D3D12 的驅動在 unmap 送影片資料的 buffer 時有問題（沒有公開是什麼） | buffer 一直 map 著，放掉之前把開頭 16 byte 清成 0；它的 D3D12 解碼器和編碼器都這樣（`0853b2872831`，2026-11-17，Intel 的人送的） |

Firefox 在 Windows 上關掉硬體解碼的（`GfxInfo.cpp`），從它們的 bug 看都是 2015 到 2019 年的事：AMD 驅動 15.200 到 16.300、Intel 9.17.10、NVIDIA 8800 GTS 的一版、Qualcomm 25.18.10440 以前。另外在 Intel 第 12 代、Meteor Lake、Arrow Lake 和獨立的 Arc（Alchemist）上，不讓解碼和合成用同一個 device（`FEATURE_REUSE_DECODER_DEVICE`），理由是越播越慢，或畫面會壞（Bugzilla 的 1896823、1933755、2086938）。都是 D3D11 的。

### 別人碰過的驅動問題

用 D3D12 或 FFmpeg 的硬體解碼時碰到的，到 2026-12-24。除了 AMD 的，我們都沒有卡可以試。

| 哪一家 | 什麼事 | 誰碰到的 | 我們 |
| --- | --- | --- | --- |
| NVIDIA | 驅動說小的畫面可以，但是一照它建 decoder heap，連問要多少記憶體都算，device 就沒了。VP9、AV1 是小於 128，HEVC 小於 144，H.264 要更小 | Ladybird，2026-12-17（`664e8b7453`） | 寬 128、高 360 以上才用 |
| NVIDIA | 一個 process 建到第 51 個解碼的 command queue，device 就沒了（RTX 5080）；AMD 的建 200 個沒事 | NVIDIA 的論壇，2026-11 | FFmpeg 每個解碼器建一個，最多 32 個。放掉的算不算在內，摘要沒有說 |
| NVIDIA | 換大小時重用解碼器和 command list 會當掉 | GStreamer，2025-05（`4d87ffb8f3`） | FFmpeg 換大小時整個重建，碰不到 |
| Intel，HD 和 UHD 系列 | 同時有好幾個解碼的 command queue 會當掉。GStreamer 讓所有解碼器共用一個，一次只解一個；別的機器也只用兩個 | GStreamer，2024-06（`a2df44da7d`），現在還在 | 同時只讓一個解碼器用硬體（第 10 項） |
| Intel，全部 | 驅動在 unmap 送影片資料的 buffer 時有問題（上面的 510） | Chromium，2026-11 | FFmpeg 每張都 map 和 unmap 一次，沒有處理。照 Chromium 的做，要在 fork 裡改十幾行【推論】 |
| Intel | 反覆建和丟解碼器，驅動會漏記憶體 | GStreamer，2026-09（`751c504966`） | 沒有處理：瀏覽器結束就還了【推論】。清空時重建解碼器（下面的 AMD）會讓它漏得快一點 |
| Intel Arc 140T（Arrow Lake，裝置 `0x7D51`） | 直接取樣 FFmpeg 的 D3D12VA 解出來的 texture，亮度對，顏色是一條一條的綠色和洋紅色，沒有錯誤；H.264、HEVC、VP9、AV1 都會。解碼本身是對的：同一張讀回來沒有錯，先在顯示卡上複製到普通的 texture 再取樣也沒有錯（24 張，每個 byte 都一樣）。Ladybird 那台直接取樣 Media Foundation 解的也是對的 | Veyra 的 598（2026-12-07，驅動 32.0.101.8831，H.264 和 HEVC）；Ladybird 的 18444（2026-12-14，驅動 32.0.101.9175，VP9 和 AV1）。都還沒修 | 我們就是直接取樣，一定會碰到，所以先用軟體（第 10 項） |
| AMD | 拖曳之後畫面壞掉（open GOP 的 H.264）。FFmpeg 2025-12-05 起清空時不再重建硬體的解碼器（`d3953237d1`），我們的 fork 也是 | mpv 的 17136、FFmpeg 的 21290，還沒修 | 清空時整個重建 |
| AMD Vega 8 | D3D12 的解碼器開不起來；NVIDIA GTX 950、Intel UHD 750 可以 | FFmpeg trac 的 10759，2024-01 | 用軟體 |
| AMD RX 7800 XT，驅動 32.0.32031.5009（開發機也是這一版） | 同時解兩個 AV1 時，其中一個一直重複放過的那幾張，沒有錯誤；D3D11 也一樣。H.264、VP9 兩個同時是對的 | yt-browser 的 626，2026-12-22 | 這次沒有 AV1，之後做的時候要看 |
| 同上 | 用 COPY 的 queue 把 NV12 複製到另一張 texture，寬不是 256 的倍數時（1920 就是）約一半的顏色是錯的，沒有錯誤；DIRECT 的 queue 是對的 | yt-browser 的 611，2026-12-21 | 不複製。之後要複製時用 DIRECT 的 |
| 都一樣 | 一張超過 32 個 slice 的 H.264，FFmpeg 的硬體解碼不收 | moonlight-qt-deps 的 84，2026-11 | FFmpeg 說錯，換軟體 |

反過來，有人比過是對的（FFmpeg 的 D3D12VA 解 H.264）：

- NVIDIA GTX 1650 和 Intel UHD 630 各 27 張、AMD 214 張，和軟體解的每個 byte 都一樣（moonlight-qt-deps 的 84）；NVIDIA RTX 3080 Ti 的最後一張和 Media Foundation 解的一樣（plugcam 的 71）。
- 這些都是讀回來比的，讀回來對不表示直接取樣也對（上面的 Arc 140T）。直接取樣的，Veyra 在 NVIDIA 上就是這樣用，沒有查到顏色壞掉的回報。

## machopo 已經有、用得上的

| 什麼 | 在哪裡 |
| --- | --- |
| renderer 和 GPU process 的直接通道、共用記憶體、兩個方向的目的地 | `protocol` 的 `frame_sink_channel.rs`（RFC 0262） |
| 大的資料走共用記憶體，沒有空的就放在訊息裡 | `protocol` 的 `BoundedBigBuffer` |
| 影片的號碼、排哪幾張、照時間挑、回報、GPU 沒了 | `compositor` 的 `VideoStream`、`viz` 的 `video_streams`（RFC 0261） |
| 每個 renderer 512 MiB 的影片額度 | `protocol` 的 `SharedImageLimits`、`browser` 的 `gpu_memory` |
| 降權之前和之後各做什麼 | `shell` 的 `gpu_sandbox::windows::before_device`、`viz` 的 `viz_main.rs` |
| 從外面拿來的 texture 給 wgpu 用 | `viz_platform` 的 Linux dmabuf 已經這樣做 |
| device 沒了就換一個 GPU process；當掉幾次的計數 | `viz` 的 `make_no_device_again`、`browser` 的 `gpu_host.rs` |
| 卡住就結束 GPU process（Windows 30 秒） | `viz` 的 `gpu_watchdog.rs`，只看 `VizCompositorThread` 和 `CrGpuMain` |
| 不用 `<video>` 也能餵 Viz | `crates/shell/tests/it/videos.rs`、`scripts/bench.py video` |

## 真的解碼器要接上的

第 1 段和第 2 段的 2a 到 2c（2026-12-24）用假的解碼器做完了 Viz、訊息和 renderer 那一側（假的用 FFmpeg 在 CPU 上解，畫面放在和 D3D12 的解碼器一樣的 texture 裡）。換成真的（FFmpeg 的 D3D12VA）時要接上這些，2026-12-25 都接上了（2d）：

- **換大小時再看一次**：FFmpeg 讀到新的 SPS、問要用什麼格式的時候，新的大小照 `is_for_gpu` 和顯示卡說的再看一次，不行就說錯（`README.md` 的「什麼時候用硬體」）。
- **能有幾個**：工廠的 `most` 回 `gpu_driver_bug_list::most_decoders` 說的；沒有 `TEXTURE_FORMAT_NV12` 的顯示卡沒有硬體解碼。
- **給 FFmpeg 的是 D3D12 原本的 device**：從 `viz_platform` 的 `d3d12_device` 拿。FFmpeg 9.1 拿了不還：它只放掉自己建的 device，別人給的每次都多留一個參考。上游 2026-12-21 修了（`6c3b7c053c`），在 `machopo-v9.1-2` 裡。
- **texture 標成可以同時存取**（`D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS`，經過 `AVD3D12VADeviceContext` 的 `resource_flags`）：Viz 正在畫的那一張，解碼器可能同時拿它當下一張的參考。兩條 queue 同時讀同一張 texture、又各自換它的狀態，D3D12 規定要有這個旗標。原型看不出來：這張 AMD 的卡要求參考和畫面分開放，兩邊碰不到同一張，標不標結果都一樣；不要求的卡就會碰到。Chromium（`d3d12_video_decoder_backend.cc`）和 GStreamer（`gstd3d12decoder.cpp`）的解碼器都標。
- **Tier 1 的顯示卡用軟體**：它要求參考都放在同一個 texture array 裡，FFmpeg 沒有做，建解碼器時就說錯，和「格式不行」走同一條路。
- **texture 的大小是解碼的大小，比畫面大**（1920 × 1080 的是 1920 × 1088）：`DecodingDevice::picture` 收「畫面在哪裡」，左上角不在 (0, 0) 也可以。FFmpeg 只說要裁掉多少（`crop_left`、`crop_top`……），由用的人算。
- **還畫面是在 `CrGpuMain` 上叫 `held` 的 drop**（誰先發現顯示卡讀完了就是誰，Viz 是 Browser 的 thread 時可能是別的視窗的 `CrGpuMain`），而且可能正要畫下一個 frame：裡面只能做很快的事，例如放進 channel 告訴解碼的 thread，不能等。
- **一次只建一個解碼器**：device 裡解碼的那一半（`ID3D12VideoDevice`）第一次有人要時才建，建的時候別的 thread 也來要，會說沒有（`E_NOINTERFACE`）。2026-12-25 在開發機上，32 條 thread 同時要，沒有鎖時跑 10 次都有人要不到（細看的 5 次都只有 1 條要得到）；一頁有兩部影片同時開始，其中一部就會無故用 CPU 解。所以建解碼器時拿一把鎖，32 條都要得到。是 Windows 還是驅動這樣，沒有查。

### fork 的 `machopo-v9.1-2`

2026-12-25 確認內容（`README.md` 的第 11 條）、試編、發 release（fork 的 `6f19a8a8cc`）。三個平台和 fuzzer 用的那一份，四種格式的樣本都和 `ffmpeg` 解的一樣。發之前先用內容完全一樣的暫存副本，在開發機的顯示卡上解過（`progress.md` 的「2d 的草稿在顯示卡上試」）。

| 放什麼 | 為什麼 | 不放的話 |
| --- | --- | --- |
| H.264 和 VP9 的 D3D12VA，只有 Windows；綁定多了 `AVHWDeviceContext` 那幾個型別和函式 | 第 2 條、第 4 條 | 沒有硬體解碼 |
| 上游的 `622fa044e3`、`c8e73da218`、`6c3b7c053c` | 壞掉的 H.264 讓硬體解碼的那條路**用到已經放掉的記憶體**；讀到 null；device 的參考不還 | 網頁的影片可以在 GPU process 裡弄壞記憶體 |
| 上游的另外 14 條（下表） | 我們編進去的解碼器的越界、卡死 | 現在的 `<audio>` 和之後軟體解的 `<video>` 都碰得到，在 renderer 的 sandbox 裡 |
| 我們自己的：送影片資料的 buffer 一直 map 著（`d3d12va_decode.c`，三十幾行） | Chromium 的 510：Intel 的驅動在 unmap 時有問題，它對所有 Intel 都這樣避開 | Intel 上可能出事，不知道會怎樣。**放了也沒有 Intel 的機器可以確認** |
| `link.txt` 不列 `atomic`，綁定加 `AV_CODEC_FLAG_UNALIGNED` | `crates/media_ffmpeg/README.md` 記著的兩件 | 照舊自己補 |

上游的 14 條，都是 9.1 出了（2026-11-19）之後在 `master` 上修的。`release/9.1` 到 2026-12-24 一條都沒有，所以等 9.1.1 也不一定有；`ci.py ffmpeg --check` 只看出了的版本，不會說。

| 哪裡 | commit | 修什麼 |
| --- | --- | --- |
| AAC（`<audio>` 已經在用） | `32436feb17` | x86 的組合語言**越界寫入** |
| | `2ae0be4642`、`e7d776b16d`、`4ed0aaec95` | 越界讀取（最後一條上游說不是安全問題） |
| | `15e2ce76b4`、`38e3ad8a39` | 一小段資料解好幾分鐘 |
| | `88fde4b874` | xHE-AAC 的立體聲有很大的爆音 |
| Opus（`<audio>` 已經在用） | `9897ff07bb` | 越界讀取 |
| H.264（軟體解碼） | `a08f7b803e`、`dd3c3e3f61` | 好幾條執行緒時互相等，永遠不動；單獨的一半（field）和一條執行緒時不一樣 |
| VP9（軟體解碼） | `3a943f7135`、`35acaadc37`、`b30365ce8a`、`a6b0efc094` | 記憶體不夠時的**越界寫入**和 null |

不拿的：

- `921877e766` 和修它的 `bd3471a190`、`04b291b801`：擋「同一塊畫面重複解很多次」（會很慢，不會越界）。前後修了三次，最後兩條是 2026-12-23 的，等它穩定。
- `adf4e8ed2c`：清空之後換 SPS 時的順序；我們清空時重建解碼器。
- `5352a97abf`：只有開 `AV_CODEC_FLAG2_CHUNKS` 才碰得到，我們不開。
- 其他的是最佳化，或我們沒有編的格式。

## 參考資料

讀的原始碼：

- Chromium：`media/base/video_decoder.h`、`media/renderers/video_renderer_impl.cc`；`media/gpu/windows/` 的 `d3d_video_decoder.{h,cc}`、`d3d11_video_decoder_wrapper`、`d3d12_video_decoder_backend.cc`、`d3d_texture_wrapper.cc`、`d3d11_copying_texture_wrapper.cc`、`d3d_h264_accelerator.cc`、`supported_profile_helpers.cc`、`d3d12_video_decoder_wrapper.cc`、`d3d_picture_buffer.cc`；`media/gpu/vaapi/` 的 `vaapi_wrapper.cc`、`vaapi_video_decoder.cc`；`media/gpu/mac/video_toolbox_decompression_session.cc`；`media/gpu/h264_decoder.{h,cc}`、`h264_dpb.cc`；`media/parsers/h264_parser.cc`；`media/mojo/mojom/video_decoder.mojom`；`media/mojo/services/mojo_video_decoder_service.cc`、`media/mojo/clients/mojo_video_decoder.cc`；`media/filters/decoder_stream.cc`、`decoder_selector.cc`；`media/renderers/default_decoder_factory.cc`；`third_party/blink/renderer/platform/media/web_media_player_impl.cc`；`content/gpu/gpu_main.cc`、`content/gpu/gpu_service_factory.cc`、`gpu/ipc/service/gpu_init.cc`；`media/mojo/services/` 的 `gpu_mojo_media_client_{win,mac,linux}.cc`、`media/gpu/chromeos/video_decoder_pipeline.cc`；`gpu/config/gpu_driver_bug_list.json`、`software_rendering_list.json`、`gpu_util.cc`（Intel 的裝置編號）；`media/gpu/windows/d3d12_helpers.{h,cc}` 和 commit `0853b2872831`；`media/base/media_switches.cc`；`ui/gfx/win/d3d_shared_fence.cc`、`gpu/command_buffer/service/shared_image/d3d_image_backing.cc`、`gpu/command_buffer/service/dawn_context_provider.cc`；`media/media_options.gni`；`media/parsers/jpeg_parser.cc`；安全的規則 `rule-of-2.md`；`ui/gl/swap_chain_presenter.cc`；刪掉 Media Foundation 解碼器的 `51f418c2a3`、第一個 D3D11 解碼器的審查（codereview.chromium.org 的 2534313004）。
- Firefox：`dom/media/platforms/wmf/WMFVideoMFTManager.cpp`、`DXVA2Manager.cpp`；`gfx/thebes/DeviceManagerDx.cpp`；`gfx/layers/d3d11/FenceD3D11.cpp`、`gfx/webrender_bindings/RenderD3D11TextureHost.cpp`；`dom/media/platforms/ffmpeg/FFmpegVideoDecoder.cpp`、`dom/media/platforms/apple/AppleVTDecoder.cpp`；`dom/media/MediaFormatReader.cpp`、`dom/media/ipc/RemoteMediaManagerParent.cpp`、`dom/media/VideoUtils.cpp`；`toolkit/components/gfx/SanityTest.sys.mjs`、`SanityTestChecks.sys.mjs`；`media/ffvpx/config_override.h`、`d3d11va-separate-textures.patch`；`modules/libpref/init/StaticPrefList.yaml`；`widget/windows/GfxInfo.cpp`；Bugzilla 的 1893427（為什麼換掉 Media Foundation）、1764200（找不到 VP9 的元件）、1896823、1933755、2086938（Intel 上不共用 device）；commit `3a31026d2e`、`0403c7748d`、`2c155106b0`。
- WebKit 的 `WebCoreDecompressionSession.mm`；macOS SDK 的 `VTDecompressionSession.h`（「callback invoked when frame decompression is complete」）。
- FFmpeg 9.1：`libavcodec/decode.c`、`dxva2.c`、`dxva2_h264.c`、`h264dec.c`、`h264_slice.c`、`h264_refs.c`、`h264_picture.c`、`libavutil/hwcontext_d3d11va.c`、`hwcontext_d3d12va.c`。
- FFmpeg 的 D3D12 解碼器的歷史：`libavcodec/d3d12va_decode.c`、`d3d12va_h264.c`、`libavutil/hwcontext_d3d12va.c` 的 commit（到 2026-12-24）。
- Ladybird（`master`，2026-12-24）：`Libraries/LibMediaCodecs/` 的 `FFmpeg/FFmpegD3D12VAVideoDecoder.cpp`、`Direct3D12/D3D12VideoDevice.cpp`；`Libraries/LibWebView/` 的 `PlatformFeatureDecisions.cpp`、`HelperProcess.cpp`；`Services/MediaServer/Rust/src/remote_video_decoder.rs`；`Libraries/LibMedia/Rust/src/limits.rs`；commit `12ca237fa8`、`fb092d8545`、`256e1bdba1`。
- Firefox 的自我檢查的統計：它的[圖形資料網頁](https://firefoxgraphics.github.io/telemetry/)用的 `sanity-test-statistics.json`（2026-12-24 的）。
- D3D12 解碼的回報：Veyra 的 [598](https://github.com/Likely7/Veyra-NRVideo/issues/598)（和它的 `src/pipeline/EnhanceGraph.cpp`）；yt-browser 的 [611](https://github.com/Tkg-tamagohan/yt-browser/issues/611)、[626](https://github.com/Tkg-tamagohan/yt-browser/issues/626)；[plugcam 的 71](https://github.com/Qwinty/plugcam/issues/71)；Ladybird 的 [18444](https://github.com/LadybirdBrowser/ladybird/issues/18444) 和 [`664e8b7453`](https://github.com/LadybirdBrowser/ladybird/commit/664e8b7453a8)；mpv 的 [17136](https://github.com/mpv-player/mpv/issues/17136)、FFmpeg 的 [21290](https://code.ffmpeg.org/FFmpeg/FFmpeg/issues/21290)；[moonlight-qt-deps 的 84](https://github.com/moonlight-stream/moonlight-qt-deps/pull/84)；GStreamer 的 [`4d87ffb8f3`](https://github.com/GStreamer/gstreamer/commit/4d87ffb8f3da)、[`751c504966`](https://github.com/GStreamer/gstreamer/commit/751c504966e5)；FFmpeg trac 的 [10759](https://trac.ffmpeg.org/ticket/10759)、[NVIDIA 的論壇](https://forums.developer.nvidia.com/t/d3d12-creating-the-51st-video-decode-command-queue-in-a-process-removes-the-device-dxgi-error-driver-internal-error/390288)（只看得到搜尋的摘要）；GStreamer 的 [`a2df44da7d`](https://github.com/GStreamer/gstreamer/commit/a2df44da7d88c55e1c3dec9b0291b027646ec22b) 和現在的 `gstd3d12device.cpp`。
- 顯示卡記憶體不夠時會怎樣：微軟的 [Residency](https://learn.microsoft.com/windows/win32/direct3d12/residency)（超過系統給的預算，process 會不時被停住，或建東西失敗）。
- 卡住：微軟的 [TDR](https://learn.microsoft.com/windows-hardware/drivers/display/timeout-detection-and-recovery)、[它的設定](https://learn.microsoft.com/windows-hardware/drivers/display/tdr-registry-keys)和 [`RemoveDevice`](https://learn.microsoft.com/windows/win32/api/d3d12/nf-d3d12-id3d12device5-removedevice)（device 沒了時所有的 fence 都會被叫醒）；Adobe 的 [Substance 3D Painter 的說明](https://experienceleague.adobe.com/en/docs/substance-3d-painter/using/technical-support/technical-issues/gpu-issues/gpu-drivers-crash-with-long-computations-tdr-crash)；Chromium 的 `gpu/ipc/common/gpu_watchdog_timeout.h`、`media/gpu/windows/d3d12_fence.cc`；Firefox 的 `gfx/layers/d3d11/TextureD3D11.cpp`、`gfx/layers/ipc/CompositorManagerChild.cpp`。
- `cros-codecs`（`a050c6cd`）：`Cargo.toml`、`src/lib.rs`、`src/codec/h264/`、`src/decoder/stateless/h264.rs`。
- wgpu-hal 30.0.1 的 `dx12`；wgpu 的 `CHANGELOG.md`（0.19 拿掉 D3D11 的後端）；微軟的 `D3D11On12`（`src/VideoDecode.cpp`）、`D3D12TranslationLayer`，和 `DirectX-Specs` 的 `d3d/IndependentDevices.md`。

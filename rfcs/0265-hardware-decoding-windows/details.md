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

### 驅動說支援什麼

問 `D3D12_FEATURE_VIDEO_DECODE_SUPPORT`，一種格式 21 個大小約 0.05 ms：

| 格式 | 從 | 到 |
| --- | --- | --- |
| H.264（8 bit 4:2:0） | 16 × 16 | 4096 × 4096（7680 × 4320 不行） |
| VP9、AV1、HEVC | 16 × 16 | 8192 × 4352 |
| VP8 | 沒有 | |

都要求 `REFERENCE_ONLY_ALLOCATIONS_REQUIRED`：畫面和參考要分開放。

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

- 影片引擎壞了之後不會自己好，而且**D3D11 不會說錯，只是給全 0 的畫面**。所以要有自我檢查。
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

- NVIDIA 和 Intel 的顯示卡。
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

解析的部分和 renderer 裡的軟體解碼是同一份程式，它的 fuzzer 也跑得到；跑不到的是 D3D12VA 的部分。那一段 2023-12 才有（D3D11VA 是 2015-05，`d8039ef8d2`），沒有瀏覽器在用。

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
| 別人的回報 | FFmpeg 的在 AMD Vega 8 上開不起來，NVIDIA GTX 950 和 Intel UHD 750 可以（trac 的 10759，2024-01）。NVIDIA RTX 5080 上，一個 process 建第 51 個解碼的 command queue，整個 device 就沒了（NVIDIA 的論壇，2026-11）；FFmpeg 每個解碼器建一個，我們的上限是 8 個，碰不到 | 同左 | 沒有特別找 |
| 誰在用 | Chromium 有，2026-12 還在改寫，`kD3D12VideoDecoder` 預設關著，註解說還沒處理這張卡要求的 `REFERENCE_ONLY_ALLOCATIONS_REQUIRED`；它的 D3D12 影片編碼已經預設打開（`kD3D12VideoEncodeAccelerator`）；Firefox 沒有 | 沒有看到 | Chromium 和 Firefox 都是，和合成同一個 device |
| 之後的 L3 | 沒查做不做得到 | 同左 | Chromium 把影片直接交給作業系統當一層時，swap chain 用的是 D3D11 的 device（`swap_chain_presenter.cc`） |

選了 D3D12、Viz 的 device（2026-12-24）。同一天先選的是 D3D11，說好兩種都好好試過之後，D3D12 穩就改用它，又當掉才維持。當時不選 D3D12 的三個理由，現在是這樣：

- **在這台上讓影片引擎當過**：重開機之後照樣做一遍沒有事，不是它單獨的錯（「顯示卡當掉的經過」）。
- **解碼弄壞 device 時 Viz 也沒了**：還成立，但是一次執行最多發生一次。
- **沒有瀏覽器預設用它解碼，所以各家的驅動被測得少**：還成立，而且我們沒有 NVIDIA 和 Intel 的機器，只能靠自我檢查和換軟體擋。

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
| thread | 等的時候那條 thread 不能做別的，所以一個解碼器一條比較好 | 一條就夠 |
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
- **等的時候先把下一張交給顯示卡**，也能少等，而且不影響介面。第 2 段連解碼一起量了再定。

### 5. 畫面的號碼誰配

- **解碼器自己數「第幾張」，renderer 要用時再配 shared image 的號碼**（看法）：shared image 的號碼照舊只有 renderer 會配，建立、銷毀、額度的規則都不變；不要的那幾張不佔號碼。多一則很短的訊息，軟體解碼時本來就有這一則。
- renderer 先給一串號碼，解碼器照順序用：少一則訊息，但是一包不一定剛好一張畫面，順序也不同，沒用到的號碼要記著還回去。
- GPU process 配（Chromium 的畫面帶著它自己的 mailbox）：shared image 的號碼變成兩邊都會配，要分開範圍。

### 6. 自我檢查

| | 第一次用之前，解一小段已知的影片 | 每部影片的第一張，軟體也解一次來比 | 不檢查 |
| --- | --- | --- | --- |
| 抓得到 | 引擎壞了、驅動整個不行 | 再加上「這個大小不行」 | — |
| 代價 | 第一部影片多約 40 ms【推論】 | 每部多解一張、讀回一張：4K 約 60 ms | 畫面可能全黑，machopo 不知道 |
| 誰 | Firefox（更新過或換了驅動才做，記在設定裡；螢幕外的視窗播一段 132 × 132 的影片，看四個角的顏色，最多 20 秒；失敗或途中當掉就記下來，不再用硬體解碼） | — | Chromium，靠一份驅動的清單 |

看法是第一個，每個 GPU process 第一次用時做一次，不記到下次：不用決定記在哪裡、什麼時候過期。

它擋得到的是「驅動給錯的畫面，不說錯」。影片引擎已經壞掉的電腦上，D3D12 是一解 device 就沒了（`0x887A0006`），Viz 的也是：檢查本身就會讓所有分頁重畫一次，之後這次執行不再用硬體。

## 其他瀏覽器怎麼做

Windows 上的：

| | Chromium | Firefox | 這份的看法 |
| --- | --- | --- | --- |
| 哪個 process | GPU process | GPU process | GPU process |
| 解析 | 自己的 C++（`H264Decoder`，不支援交錯） | H.264 是 Media Foundation；VP9、AV1 是 FFmpeg（Nightly 和 Developer Edition） | FFmpeg |
| API | D3D11；D3D12 有，預設關 | D3D11 | D3D12 |
| device | 和 ANGLE、Skia 同一個 D3D11 device，所以不用複製 | 預設和 WebRender 同一個 D3D11 device；擋掉時每個解碼器自己一個，用共用的 texture 和 fence | 和 Viz 同一個 D3D12 device |
| 誰等一張做完 | GPU | GPU | CPU（第 4 點） |
| 複製 | 盡量不複製；不行時 `CopyingTexture2DWrapper` | 盡量不複製；合成那邊拿著太多張時改成複製 | 不複製 |
| 解碼器的 texture 幾張 | 影片說的 DPB 加 6 | Media Foundation 自己配；不複製時請它在參考的張數之外多配 11 張 | 用到才建 |
| 在路上的包 | 4 | 沒查 | 4 |
| 同時幾個 | 128 | 8（`media.wmf.dxva.max-videos`） | 8 |
| 太小的 | 高度 360 以下軟體優先；硬體最小 64 × 64（註解說太低） | 小於 132 × 132 用軟體 | 高度 360 以下用軟體 |
| 選擇的順序 | 硬體 → libvpx → dav1d → FFmpeg，第一個開得起來的 | 硬體，不行換下一個 | 硬體 → FFmpeg |
| 第一張之前出錯 | 換下一個解碼器，留著的包重播（`DecoderStream`） | 關掉硬體、重建 | 換軟體 |
| 之後出錯 | 顯示卡的 device 沒了：整個播放重新開始（`ScheduleRestart`）；其他的是錯誤 | GPU process 當掉：重建，連續最多 2 次 | 換軟體，從留著的 key frame 接 |
| 擋壞的驅動 | 清單 | 清單加自我檢查 | 清單加自我檢查 |

兩家在別的平台上：

- macOS：都用 VideoToolbox。Firefox 在 RDD process，畫面是 IOSurface，自己照時間排順序。Chromium 在 GPU process。
- Linux：Chromium 在 GPU process，用 VA-API【照記憶】。Firefox 在 RDD process，依序試 Vulkan、VA-API、V4L2。
- ChromeOS：Chromium 放在 utility process，`media/media_options.gni` 的註解說是為了穩定和安全（`enable_oop_video_decoder`，只有 ChromeOS 打開）。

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

這兩份都沒有提 D3D12 的解碼，只有五條關掉 D3D12 的編碼（`disable_d3d12_video_encoder`）。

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

## 第 1 段留給第 2 段的

第 1 段（2026-12-24）做的是 Viz 那一側，解碼器用假的代替。第 2 段要接上的：

- **解碼器和 Viz 要拿到同一個 `GpuSharedImages`**：解碼器跟它要 device（`decoding_device`）、把解好的畫面放進去（`add_decoded_picture`）。現在 GPU process 的每一種輸出（`viz_main.rs`）各自在裡面建一個，要改成在外面建好，兩邊都給。
- **解碼器關掉時，把它放進去、renderer 還沒拿的畫面拿掉**：現在只有被拿走、或被同號的換掉時才會不見。要多一個方法；renderer 的 process 結束時也用它。
- **device 沒了的時候解碼器要自己放手**：`DecodingDevice` 留著 device，解碼器不放，舊的 device 就一直在。sandbox 裡的 GPU process 這時整個結束，不用管；沒有 sandbox 的（開發時用）才會碰到。
- **給 FFmpeg 的是 D3D12 原本的 device**：`viz_platform` 裡有一個拿得出來的函式（`d3d12_device`），現在只給自己用。
- **texture 的大小是解碼的大小，比畫面大**（1920 × 1080 的是 1920 × 1088）：`DecodingDevice::picture` 收「畫面在哪裡」，左上角不在 (0, 0) 也可以。FFmpeg 只說要裁掉多少（`crop_left`、`crop_top`……），由用的人算。
- **還畫面是在 `CrGpuMain` 上叫 `held` 的 drop**（誰先發現顯示卡讀完了就是誰，Viz 是 Browser 的 thread 時可能是別的視窗的 `CrGpuMain`），而且可能正要畫下一個 frame：裡面只能做很快的事，例如放進 channel 告訴解碼的 thread，不能等。

## 參考資料

讀的原始碼：

- Chromium：`media/base/video_decoder.h`、`media/renderers/video_renderer_impl.cc`；`media/gpu/windows/` 的 `d3d_video_decoder.{h,cc}`、`d3d11_video_decoder_wrapper`、`d3d12_video_decoder_backend.cc`、`d3d_texture_wrapper.cc`、`d3d11_copying_texture_wrapper.cc`、`d3d_h264_accelerator.cc`、`supported_profile_helpers.cc`、`d3d12_video_decoder_wrapper.cc`、`d3d_picture_buffer.cc`；`media/gpu/vaapi/` 的 `vaapi_wrapper.cc`、`vaapi_video_decoder.cc`；`media/gpu/mac/video_toolbox_decompression_session.cc`；`media/gpu/h264_decoder.{h,cc}`、`h264_dpb.cc`；`media/parsers/h264_parser.cc`；`media/mojo/mojom/video_decoder.mojom`；`media/mojo/services/mojo_video_decoder_service.cc`、`media/mojo/clients/mojo_video_decoder.cc`；`media/filters/decoder_stream.cc`、`decoder_selector.cc`；`media/renderers/default_decoder_factory.cc`；`third_party/blink/renderer/platform/media/web_media_player_impl.cc`；`content/gpu/gpu_main.cc`、`gpu/ipc/service/gpu_init.cc`；`gpu/config/gpu_driver_bug_list.json`、`software_rendering_list.json`；`media/base/media_switches.cc`；`ui/gfx/win/d3d_shared_fence.cc`、`gpu/command_buffer/service/shared_image/d3d_image_backing.cc`、`gpu/command_buffer/service/dawn_context_provider.cc`；`media/media_options.gni`；`media/parsers/jpeg_parser.cc`；安全的規則 `rule-of-2.md`；`ui/gl/swap_chain_presenter.cc`；刪掉 Media Foundation 解碼器的 `51f418c2a3`、第一個 D3D11 解碼器的審查（codereview.chromium.org 的 2534313004）。
- Firefox：`dom/media/platforms/wmf/WMFVideoMFTManager.cpp`、`DXVA2Manager.cpp`；`gfx/thebes/DeviceManagerDx.cpp`；`gfx/layers/d3d11/FenceD3D11.cpp`、`gfx/webrender_bindings/RenderD3D11TextureHost.cpp`；`dom/media/platforms/ffmpeg/FFmpegVideoDecoder.cpp`、`dom/media/platforms/apple/AppleVTDecoder.cpp`；`dom/media/MediaFormatReader.cpp`；`toolkit/components/gfx/SanityTest.sys.mjs`、`SanityTestChecks.sys.mjs`；`media/ffvpx/config_override.h`、`d3d11va-separate-textures.patch`；`modules/libpref/init/StaticPrefList.yaml`；Bugzilla 的 1893427（為什麼換掉 Media Foundation）、1764200（找不到 VP9 的元件）；commit `3a31026d2e`、`0403c7748d`、`2c155106b0`。
- WebKit 的 `WebCoreDecompressionSession.mm`；macOS SDK 的 `VTDecompressionSession.h`（「callback invoked when frame decompression is complete」）。
- FFmpeg 9.1：`libavcodec/decode.c`、`dxva2.c`、`dxva2_h264.c`、`h264dec.c`、`h264_slice.c`、`h264_refs.c`、`h264_picture.c`、`libavutil/hwcontext_d3d11va.c`、`hwcontext_d3d12va.c`。
- FFmpeg 的 D3D12 解碼器的歷史：`libavcodec/d3d12va_decode.c`、`d3d12va_h264.c`、`libavutil/hwcontext_d3d12va.c` 的 commit（到 2026-12-24）。
- D3D12 解碼的回報：FFmpeg trac 的 [10759](https://trac.ffmpeg.org/ticket/10759)、[NVIDIA 的論壇](https://forums.developer.nvidia.com/t/d3d12-creating-the-51st-video-decode-command-queue-in-a-process-removes-the-device-dxgi-error-driver-internal-error/390288)。
- `cros-codecs`（`a050c6cd`）：`Cargo.toml`、`src/lib.rs`、`src/codec/h264/`、`src/decoder/stateless/h264.rs`。
- wgpu-hal 30.0.1 的 `dx12`；wgpu 的 `CHANGELOG.md`（0.19 拿掉 D3D11 的後端）；微軟的 `D3D11On12`（`src/VideoDecode.cpp`）、`D3D12TranslationLayer`，和 `DirectX-Specs` 的 `d3d/IndependentDevices.md`。

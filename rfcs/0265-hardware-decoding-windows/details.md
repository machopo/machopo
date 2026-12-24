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
| 4K 60 fps，180 張 | 沒比 | 相同 | 沒比 | 沒比 |
| WPT 的 `movie_300.mp4`，7,200 張 | 沒比 | 相同 | 沒比 | 沒比 |
| VP9 的 1080p 60 fps，300 張 | 相同 | 相同 | — | — |

D3D12 還比過這些，都相同：64 × 64、96 × 80、178 × 146、1366 × 768、608 × 1080；720 × 576 交錯（MBAFF）；720p 一張 8 個 slice、CAVLC、8 張參考、B-frame 當參考；解到一半清空再從頭解；一直拿著 16 張和 40 張不還。

- **16 × 16**：驅動說支援，解出來每一張都是 0，沒有錯誤，D3D12 的除錯層也沒有話說。
- **High 10 和 4:2:2**：第一包就說不行（`-1094995529`），不會當掉。
- **沒有 GPU 時（WARP）**：D3D12 沒有 `ID3D12VideoDevice`（`0x80004002`），FFmpeg 開解碼器時就失敗。
- 原型沒有開 FFmpeg 的 `AV_EF_EXPLODE`。沒開時，把一個 slice 交給驅動失敗只寫 log（`h264dec.c`），整張交出去失敗才會回報。

### 要多久

全速解完，畫到一張 texture、不讀回來，機器閒著，各跑 3 次取中位數。CPU 時間用 `GetProcessTimes` 量，它一格是 15.6 ms，所以只看得出大概（原型後來改用 `QueryProcessCycleTime`，還沒有用它重量）。

| | 1080p 60 fps，300 張：全部 | 每張的 CPU | 第一張 | private | GPU 記憶體 | 4K 60 fps，180 張：全部 | 每張的 CPU | 第一張 | private | GPU 記憶體 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 軟體（FFmpeg） | 107 ms | 2.6 ms | 19 ms | +123 MiB | 0 | 169 ms | 7.6 ms | 57 ms | +418 MiB | 0 |
| FFmpeg D3D11，複製一次 | 304 ms | 0.4 ms | 34 ms | +168 MiB | +115 MiB | 407 ms | 0.35 ms | 40 ms | +376 MiB | +257 MiB |
| FFmpeg D3D12，原樣 | 294 ms | 0.2 ms | 10 ms | +99 MiB | +80 MiB | 433 ms | 0.3 ms | 11 ms | +236 MiB | +211 MiB |
| Media Foundation D3D11，複製一次 | 307 ms | 0.5 ms | 37 ms | +165 MiB | +124 MiB | 417 ms | 0.5 ms | 59 ms | +374 MiB | +300 MiB |
| Media Foundation D3D12，原樣 | 349 ms | 0.3 ms | 24 ms | +46 MiB | +105 MiB | 460 ms（一次 2,944 ms） | 0.4 到 1.0 ms | 30 ms | +112 MiB | +289 MiB |

- `README.md` 的百分比是這樣算的：1080p 60 fps 一秒 60 張 × 2.6 ms ＝ 156 ms，約 16% 個 CPU；4K 60 fps 一秒 60 張 × 7.6 ms ＝ 456 ms，約 45%；D3D11 是 60 × 0.35 到 0.4 ms，約 2%。
- 「換成軟體要多久接上」：key frame 在 10 秒前是 600 張，照軟體全速的 0.36 ms（1080p）和 0.94 ms（4K）一張算。
- **4K 那部軟體解起來比真的影片輕**：它是 x264 的 `ultrafast` 編的，沒有 CABAC、deblocking 和 B-frame。真的 4K 影片軟體解會更慢。
- 顯示卡一張約 1 ms（1080p）和 2.3 ms（4K）；軟體在 24 核上同時解好幾張，所以全速反而快。要緊的是 CPU 的時間，不是全速多快。
- D3D11 的第一張含建它的 device（約 26 ms），之後才開的影片不用再等。

### 在 sandbox 裡

和 machopo 的 GPU process 同一份 policy，建好 D3D12 的 device 之後降權。

| | 降權之前要做的 | 結果 |
| --- | --- | --- |
| FFmpeg D3D12 | 沒有 | 降了之後直接能用。先暖機一次（19.6 ms）只是讓第一張快一點 |
| FFmpeg D3D11 | 建好 D3D11 的 device，一直留著 | 降了之後開得了新的解碼器、拿得到畫面。**這時的像素沒有比過** |
| Media Foundation D3D11 | 同上，再加 `MFStartup`，真的開一個解碼器解過（共 84 到 94 ms） | 能用，像素相同 |
| Media Foundation D3D12 | `MFStartup`，真的解過（11 到 37 ms） | 能用，像素相同 |

- **D3D11 的 device 降權之後建不出來**（`0x887A0004`）。只先載入 DLL，或建過再丟掉，都不行。它載入 `amdxx64.dll`、`atidxx64.dll`、`apphelp.dll` 和 `amdenc64.dll`；在 sandbox 裡建要 65 到 83 ms，在外面 26 到 72 ms。
- Media Foundation 降權之後不能用 `CoCreateInstance` 建解碼器，要從 `msmpeg2vdec.dll` 的 `DllGetClassObject` 拿。

### 解碼器的 texture 能不能原樣給 Viz

- D3D12 解出來的本來就在 Viz 的 device 上，直接取樣，除錯層沒有抱怨（有沒有標成可以同時存取都一樣）。
- D3D11 解出來的在 D3D11 的 device 上，要讓 D3D12 開它：
  - FFmpeg：把 texture array 標成可以共用，D3D12 開它的時候 D3D12 的 device 沒了（`0x887A0005`）。machopo 裡這就是 Viz 的 device。1080p 和 320 × 240 各試一次都是。
  - Media Foundation：不讓開（`0x80070057`）。
  - 複製到我們自己的單張 texture（D3D11 建，`D3D11_RESOURCE_MISC_SHARED | D3D11_RESOURCE_MISC_SHARED_NTHANDLE`），D3D12 開得了，像素相同。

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

看得出來的：

- 影片引擎壞了之後不會自己好，而且**D3D11 不會說錯，只是給全 0 的畫面**。所以要有自我檢查。
- 分不出是哪一件觸發的：同時很多個、16 × 16 的影片，或前一次當掉留下的。是驅動的問題還是用法的問題也不知道。
- **「D3D11 同時很多個沒事」這個結論不成立**：試的時候引擎已經壞了。

### 沒有試到的

因為顯示卡壞了，這些要等重新開機之後才能試（第 2 段開始前）：

- 一個程式裡同時好幾個解碼器；好幾個程式同時用 D3D11。
- 照播放的速度跑時的 CPU（上面是全速）。
- 解碼的 thread 在 CPU 上等每一張做完的代價。原型是讓 Viz 的 queue 等兩個 device 共用的 fence。
- 把壞掉的資料交給驅動會怎樣。
- FFmpeg 的 D3D11 在 sandbox 裡的像素；4K 的像素。
- 只建 D3D11 的 device 要多少記憶體。

## 選項的比較

### 1. 解碼器在哪個 process

| | GPU process（選的；Chromium 在 Windows、macOS、Linux 上，Firefox 在 Windows 上） | 專用的解碼 process（Firefox 在 macOS、Linux 上的 RDD process；Chromium 在 ChromeOS 上的 utility process） |
| --- | --- | --- |
| 畫面給 Viz | 同一個 process，只跨 device | 跨 process：texture 的 handle 要由 Browser 轉交。RFC 0262 的規則是 Browser 不收 child 交來的 handle，要開例外 |
| 解碼器或驅動當掉 | GPU process 一起結束，所有分頁重畫（約 0.2 秒），算一次當掉。靠「結束時正在解碼，就不再開」只發生一次 | 只影響影片 |
| 卡住 | 只壞解碼的 device；Viz 不等它 | 一樣 |
| 被網頁攻破時 | 看得到、改得了所有分頁的畫面 | 只看得到影片 |
| 沒有影片時 | 每次啟動多 65 到 83 ms，記憶體多一個 device 的 | 沒有代價：第一次用到才開 |
| 第一部影片 | 直接開始 | 要等 process 啟動和建 device【推論：200 到 300 ms】 |
| 要做的 | process、sandbox、重開、watchdog 都有了 | 三個平台各一套；多兩種通道 |
| RFC 0258 的「FFmpeg 不進 GPU process」 | 由 FFmpeg 解析就要開例外 | 守得住 |
| 規模 | `README.md` 的「分階段」 | 再多 2 到 3 個 commit【粗估】 |

選了 GPU process（2026-12-24）。安全和穩定是專用的好，Chromium 在 ChromeOS 上就是為了這兩件事搬出去的；但是代價在三個平台上都要付，而它擋掉的兩件事各有別的辦法：當掉只會發生一次，攻破之後碰不到畫面以外的東西。之後要搬出去時，訊息和播放流程都不用改，改的是畫面怎麼到 Viz。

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

解像素的都是顯示卡，三個選項最後都經過 Windows 的 Direct3D 11。這裡說的是它之前的：參數、每一塊的開頭、哪幾張是參考、照什麼順序出來。Media Foundation 是 Direct3D 上面的一層，替你解析；另外兩個直接用 Direct3D。

| | FFmpeg（選的） | Media Foundation | 用 Rust 解析，自己呼叫 D3D11 |
| --- | --- | --- | --- |
| 誰用 | Firefox 的 VP9 和 AV1（Nightly 和 Developer Edition）；影片播放器（mpv、Kodi、LAV Filters【照記憶】）。瀏覽器裡沒有人用它的 D3D11VA 解 H.264；Firefox 在 Linux 上的 H.264 由系統裝的 FFmpeg 解析，走 VA-API | Firefox 的 H.264（它自己帶的 FFmpeg 沒有編 H.264）；Chromium 到 2023 年 | Chromium（它的是 C++） |
| 網頁的資料由誰解析 | FFmpeg，C | Windows 的元件，C++【照記憶】 | 我們的，Rust |
| 安全更新 | 我們重編 fork、發新版 | Windows Update | 我們 |
| 要寫的 | 少：開 device、拿 texture（原型約 130 行） | 中：開解碼器、餵、排空、中途換大小（原型約 170 行，沒有換大小） | 多，見下面 |
| 和軟體解碼 | 同一份解析，順序、時間、什麼算錯都一樣 | 兩套 | 兩套 |
| 降權之前 | 建 D3D11 的 device | 再加上真的解一次，共 84 到 94 ms | 建 D3D11 的 device |
| 會默默改用軟體解嗎 | 不會，只收 D3D11 的格式 | 會（Firefox 的註解），要另外查 | 不會 |
| 各家驅動的怪癖 | FFmpeg 處理過的照用 | 系統處理一部分；Firefox 還是要自己擋（例如舊的 AMD 驅動），而且能繞的辦法不多 | 自己碰到才知道，而我們只有一張 AMD |
| VP9 | 多編一個元件（試過，像素相同） | 要有 Microsoft 的 VP9 Video Extensions：這台 Windows 11 家用版內建，但不是每台都有（Firefox 有人回報找不到） | 再寫一套 |
| macOS、Linux | 同一種介面（VideoToolbox、VA-API、Vulkan） | 沒有 | macOS 由系統解析；Linux 同一套 |
| RFC 0258 的「FFmpeg 不進 GPU process」 | 開一個例外 | 字面上守得住，但一樣是不安全的語言在解析 | 守得住 |

選了 FFmpeg（2026-12-24）：要寫的最少，兩條路的行為一定一樣，換成軟體時接得上。它最大的缺點是把 C 的解析器放進 GPU process。

**兩家都在離開 Media Foundation**（2026-12-24 查的）：

- Chromium 以前也用它解 H.264。2016 年 12 月開始做直接呼叫 Direct3D 11 的，寫的理由是「可能比較省電，出問題時也比較好查，中間不隔一個 Media Foundation 的元件」；舊的從 M112 關掉，2023-06-02 刪掉 5,165 行（`51f418c2a3`）。
- Firefox 的 VP9 和 AV1 正在換成 FFmpeg 的 D3D11VA：Nightly 2025-03-21 打開，Developer Edition 2026-12-10，Beta 和正式版還沒有。他們的工程師 2024 年寫的理由（bug 1893427）：Media Foundation 這條路沒有直接用 Direct3D 的測得多，Chromium 收到的回報也幫不到 Firefox；出問題時因為它包得太高層，能繞的辦法不夠；它不支援 D3D11 的 fence 和 D3D12（D3D12 現在可以了，原型在這台的 Windows 11 上用過）。同一個 bug 裡也有人提醒：驅動自己的問題，換成 FFmpeg 還是會碰到。

它在我們這裡能用：原型在 GPU process 的 sandbox 裡解過，像素和軟體解的相同，時間和記憶體也和 FFmpeg 的 D3D11VA 差不多。

**這個 C 的解析器有多大、出過什麼錯**（fork 的 `3ac2f082e0`）：硬體這條路會跑到的檔案（`h264dec.c`、`h264_ps.c`、`h264_slice.c`、`h264_refs.c`、`h2645_sei.c` 等 13 個）約 10,200 行，含一部分只有軟體解碼才用到的；D3D11VA 的部分約 3,500 行。Chromium 做同一件事的 C++ 約 4,900 行，不支援交錯。2024 年以來這些檔案修過的記憶體錯誤，fork 都有了：

- 硬體這條路走不到的：兩個會寫到 buffer 外面（`39e1969303`、`c79dfd29e6`）、一個空指標（`1772386392`），都是解像素時才發生。
- 兩條路都會跑到的：SEI 的資料放掉之後才寫（`f435ce22e1`）、SEI 的一個欄位沒初始化就用（`e22a1ed712`）、參考清單的尾端留著舊的指標（`1886c3269d`）。
- 只有 D3D11VA 的：四個沒初始化的變數（2024 年 5 月）、多條 thread 同時動一張畫面（`538d10d187`；我們只開一條）。

解析的部分和 renderer 裡的軟體解碼是同一份程式，它的 fuzzer 也跑得到；跑不到的是 D3D11VA 的部分。

Chromium 自己的規則（`rule-of-2.md`）把 GPU process 算成高權限，不該在裡面用不安全的語言解析網頁的資料；它的 H.264 解析器還是 C++，同一個資料夾裡的 JPEG 解析器已經換成 Rust。

**用 Rust 要寫多少**：ChromeOS 的 `cros-codecs`（BSD-3，crates.io 上 0.0.6）不開任何 feature 時只有解析器和 H.264 的 DPB，依賴只有 `log`，看起來 Windows 上也編得過【推論，沒有編】。它的 H.264 解析器約 2,650 行、DPB 約 1,240 行、共用的約 960 行，不含測試；DPB 沒有測試。我們要寫的：

- 一張一張的順序（照 Chromium 的 `h264_decoder.cc`，2,042 行；`cros-codecs` 有自己的 1,350 行，但是綁著 Linux 的 feature）。
- 填給驅動的參數（Chromium 的 `d3d_h264_accelerator.cc`，409 行）。
- 自己呼叫 D3D11 的解碼（原型沒有做）。

合計約 2,000 行，再加測試【粗估】。Chromium 遇到交錯的影片就說不支援、換軟體，所以這一塊可以不做。

**第四個選項，在 renderer 解析、只把參數送過去**：GPU process 不用碰壓縮資料的結構。但是參數照樣是網頁說了算，要一個一個檢查；FFmpeg 也沒有「只解析、把參數交出來」的介面，要在 fork 裡寫一個假的硬體。不選。

### 3. D3D11 或 D3D12

| | D3D11，自己的 device（選的） | D3D12，Viz 的 device |
| --- | --- | --- |
| 給 Viz | 在 GPU 上複製一次 | 原樣取樣 |
| 時間 | 差不多（「要多久」） | |
| 啟動 | 多建一個 device | 不用 |
| 記憶體（1080p） | private +168 MiB、GPU +115 MiB | +99 MiB、+80 MiB |
| 解碼弄壞 device | 只壞解碼的 | Viz 的也沒了：一個 process 在一張卡上只有一個 D3D12 的 device。整個 GPU process 換新，算一次當掉 |
| 在這台上 | 單獨跑都對；同時好幾個的結果不算數 | 兩種用法都讓影片引擎逾時過 |
| 別人的回報 | 沒有特別找 | FFmpeg 的在 AMD Vega 8 上開不起來，NVIDIA GTX 950 和 Intel UHD 750 可以（trac 的 10759，2024-01）。NVIDIA RTX 5080 上，一個 process 建第 51 個解碼的 command queue，整個 device 就沒了（NVIDIA 的論壇，2026-11）；FFmpeg 每個解碼器建一個，我們的上限是 8 個，碰不到 |
| 誰在用 | Chromium 和 Firefox 都是 | Chromium 有，2026-12 還在改寫，`kD3D12VideoDecoder` 預設關著，註解說還沒處理這張卡要求的 `REFERENCE_ONLY_ALLOCATIONS_REQUIRED`；Firefox 沒有 |
| 之後的 L3 | Chromium 把影片直接交給作業系統當一層時，swap chain 用的是 D3D11 的 device（`swap_chain_presenter.cc`） | 沒查做不做得到 |

選了 D3D11（2026-12-24）。

**能不能 D3D11 又不複製**：解碼器的輸出不是 texture array、每張各自一張 texture 時，驅動可能讓它共用。Firefox 替自己的 FFmpeg 加了這個（`d3d11va-separate-textures.patch`），只在驅動說可以時用（`ConfigDecoderSpecific` 的第 14 個 bit），只給 VP9 和 AV1；理由是合成和解碼用同一個 device 時，讀 texture array 的一層要等其他層解完，NVIDIA 上合成因此有 18.5% 的時間卡著，分開之後是 2.3%（`2c155106b0`）。我們的 Viz 在另一個 device 上讀複製好的，不會這樣等【推論】。Chromium 也有，但是對 AMD 整個關掉：「Shared-handle D3D11 video decoder output textures cause visual corruption on top rows on AMD GPUs」（`gpu_driver_bug_list.json` 第 507 條）。先不做。

**解碼器的 texture 要幾張**：D3D11 的解碼器要一開始就配好一大張 texture array。H.264 最多參考幾張由影片的 level 和大小決定（規範的表 A-1，上限 16 張）：1080p 的 level 4 是 4 張，4K 的 level 5.1 是 5 張。

| | FFmpeg 預設（17 張） | 照 level 加 2 張 |
| --- | --- | --- |
| 1080p（一張 3 MiB，高補到 1088） | 51 MiB | 6 張，18 MiB |
| 4K（一張 11.9 MiB） | 202 MiB | 7 張，83 MiB |

加的兩張：一張正在解，一張等著複製。FFmpeg 讓外面自己配（`get_format` 裡用 `avcodec_get_hw_frames_parameters`，改張數再初始化；Firefox 為了別的原因也這樣做），原型沒有試。影片用得比它的 level 說的多時，FFmpeg 拿不到 texture、說錯，照「一包解不了」換軟體。

### 4. 兩個 device 之間怎麼等

| | 兩邊都在 CPU 上等 | 共用的 fence，由 GPU 自己等 |
| --- | --- | --- |
| 解碼卡住時 | Viz 不知道有這一張，照樣畫別的 | 送出去的 frame 停在 GPU 上等，整個視窗停住 |
| 一張多久才能顯示 | 多等到 GPU 做完：1080p 約 1 ms，4K 約 2.3 ms | 不用等 |
| 要的東西 | 都有：D3D11 的 fence 加一個 event；Viz 的 `on_submitted_work_done` | wgpu-hal 的 `add_wait_fence`（原型用過） |

看法是 CPU 上等。畫面都是提早解好的，晚 1 到 2 ms 看不出來；換到的是 Viz 永遠不會被解碼拖住。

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

## 其他瀏覽器怎麼做

Windows 上的：

| | Chromium | Firefox | 這份的看法 |
| --- | --- | --- | --- |
| 哪個 process | GPU process | GPU process | GPU process |
| 解析 | 自己的 C++（`H264Decoder`，不支援交錯） | H.264 是 Media Foundation；VP9、AV1 是 FFmpeg（Nightly 和 Developer Edition） | FFmpeg |
| API | D3D11；D3D12 有，預設關 | D3D11 | D3D11 |
| device | 和 ANGLE、Skia 同一個 D3D11 device，所以不用複製 | 預設和 WebRender 同一個 D3D11 device；擋掉時每個解碼器自己一個，用共用的 texture 和 fence | 自己的 D3D11 device：我們的 Viz 是 D3D12 |
| 複製 | 盡量不複製；不行時 `CopyingTexture2DWrapper` | 盡量不複製；Viz 那邊拿著太多張時改成複製 | 一律複製 |
| 解碼器的 texture 幾張 | 影片說的 DPB 加 6 | Media Foundation 自己配；不複製時請它在參考的張數之外多配 11 張 | 影片說的 DPB 加 2（「解碼器的 texture 要幾張」） |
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

## 參考資料

讀的原始碼：

- Chromium：`media/base/video_decoder.h`、`media/renderers/video_renderer_impl.cc`；`media/gpu/windows/` 的 `d3d_video_decoder.{h,cc}`、`d3d11_video_decoder_wrapper`、`d3d12_video_decoder_backend.cc`、`d3d_texture_wrapper.cc`、`d3d11_copying_texture_wrapper.cc`、`d3d_h264_accelerator.cc`、`supported_profile_helpers.cc`；`media/gpu/h264_decoder.{h,cc}`、`h264_dpb.cc`；`media/parsers/h264_parser.cc`；`media/mojo/mojom/video_decoder.mojom`；`media/mojo/services/mojo_video_decoder_service.cc`、`media/mojo/clients/mojo_video_decoder.cc`；`media/filters/decoder_stream.cc`、`decoder_selector.cc`；`media/renderers/default_decoder_factory.cc`；`third_party/blink/renderer/platform/media/web_media_player_impl.cc`；`content/gpu/gpu_main.cc`；`gpu/config/gpu_driver_bug_list.json`、`software_rendering_list.json`；`media/media_options.gni`；`media/parsers/jpeg_parser.cc`；安全的規則 `rule-of-2.md`；`ui/gl/swap_chain_presenter.cc`；刪掉 Media Foundation 解碼器的 `51f418c2a3`、第一個 D3D11 解碼器的審查（codereview.chromium.org 的 2534313004）。
- Firefox：`dom/media/platforms/wmf/WMFVideoMFTManager.cpp`、`DXVA2Manager.cpp`；`dom/media/platforms/ffmpeg/FFmpegVideoDecoder.cpp`；`dom/media/MediaFormatReader.cpp`；`toolkit/components/gfx/SanityTest.sys.mjs`、`SanityTestChecks.sys.mjs`；`media/ffvpx/config_override.h`、`d3d11va-separate-textures.patch`；`modules/libpref/init/StaticPrefList.yaml`；Bugzilla 的 1893427（為什麼換掉 Media Foundation）、1764200（找不到 VP9 的元件）；commit `3a31026d2e`、`0403c7748d`、`2c155106b0`。
- FFmpeg 9.1：`libavcodec/dxva2.c`、`dxva2_h264.c`、`h264dec.c`、`h264_slice.c`、`h264_refs.c`、`h264_picture.c`、`libavutil/hwcontext_d3d11va.c`、`hwcontext_d3d12va.c`。
- D3D12 解碼的回報：FFmpeg trac 的 [10759](https://trac.ffmpeg.org/ticket/10759)、[NVIDIA 的論壇](https://forums.developer.nvidia.com/t/d3d12-creating-the-51st-video-decode-command-queue-in-a-process-removes-the-device-dxgi-error-driver-internal-error/390288)。
- `cros-codecs`（`a050c6cd`）：`Cargo.toml`、`src/lib.rs`、`src/codec/h264/`、`src/decoder/stateless/h264.rs`。
- wgpu-hal 30.0.1 的 `dx12`。

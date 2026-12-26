# RFC 0270：硬體解碼，Linux 的 H.264 和 VP9

- 開始日期：2026-12-26
- 狀態：✅ 已完成：2026-12-26
- 細節：`details.md`；進度和驗收：`progress.md`

## 摘要

[RFC 0258](../0258-media-roadmap/README.md) 路線圖的 H 和 L2 在 Linux 的那一份，也是 H 的最後一份。`<video>` 的 H.264 和 VP9 交給顯示卡解，解好的畫面是一塊 dmabuf，Viz 不複製、直接取樣。訊息、上限、壞了換軟體、`drawImage`，都用 [RFC 0265](../0265-hardware-decoding-windows/README.md) 做好的共用部分，這份只做「怎麼解」和「畫面怎麼給 Viz」。

FFmpeg 解析，顯示卡經過 VA-API 解像素（「已決定的事項」第 1、2 條）。

畫面和軟體解的一樣，每個像素都是；1080p 60 fps 的 CPU，H.264 從 42% 降到 9%，VP9 從 44% 降到 9%（`progress.md`）。只試過一張 AMD 的內顯；這份也改到 Windows 和 macOS 用的程式，沒有在那兩個平台上跑過（`progress.md` 的「沒有試的」）。

## 動機

做之前：

- **Linux 上只有軟體解碼**，Windows 和 macOS 都已經預設用硬體。路線圖的 M4（硬體解碼是預設，4K 播得順）只差它，L3（影片直接交給作業系統當一層）要等三個平台都有。
- 同一部 1080p 60 fps 的 VP9，只算解碼，CPU 要的時間約是硬體的 7 倍（`details.md` 的「實測紀錄」）；像素還要再經過共用記憶體和上傳。

目標：

1. Linux 上 H.264 和 VP9 的 `<video>` 預設用硬體解碼，看到的和軟體解的一樣。
2. 解好的畫面不複製。
3. 沒有驅動、驅動不會這種格式、出錯、卡住時換成軟體，影片接著播（RFC 0265 的規則）。沒有裝 libva 的電腦照樣打得開 `machopo`。
4. GPU process 的 sandbox 只多開解碼一定要的。做完之後是什麼都沒有多開。

**不在範圍內**：

- NVIDIA 的顯示卡：照舊軟體解碼（「擋哪些驅動」）。
- 10 bit、4:2:2、HEVC、AV1、HDR，和影片直接交給作業系統當一層：和 RFC 0265 一樣。
- ARM 開發板那類由 V4L2 解碼的。
- X11。

解決的 `docs/limitations.md` 裡的限制：「`<video>` 只有 Windows 和 macOS 上會由硬體解碼」。還有的寫在那裡的「影音」。

## 設計概要

網頁的作者不用做什麼。使用者看到的是影片比較省電，4K 播得順；`--disable-accelerated-video-decode` 照樣關掉。

H.264 要看發行版：Fedora 這類因為專利把它從 Mesa 拿掉了，要另外裝驅動（Fedora 是 RPM Fusion 的 `mesa-va-drivers-freeworld`）。沒裝時 H.264 由 CPU 解，VP9 不受影響。

一張畫面怎麼走，和 Windows 不同的只有中間：

```
renderer ── 一包壓縮的資料 ─► GPU process，解碼的 thread：
                               FFmpeg 解析 → VA-API → 顯示卡解進 VA 的 surface
                               等它做完，拿出它的 dmabuf
                             Viz：把 dmabuf 當成兩張 texture（Y、UV）取樣
```

## 詳細設計

### 沿用 RFC 0265 和 RFC 0268 的

訊息、上限、個數、一個解碼器一條 thread、最多兩張同時在解、renderer 數 10 秒、換軟體、寬 128 和高 360 以上才用、中途換大小時建新的解碼器、`drawImage` 讀一張回來。這些都不看平台。共用的程式只多了一步：進 sandbox 之前打開驅動，只有 Linux 有要打開的。

### 什麼在哪裡

| 哪裡 | 放什麼 |
| --- | --- |
| `media_ffmpeg` | FFmpeg 的 VA-API 解碼器（`vaapi.rs`）；執行時才載入 libva（`libva.rs`）；和 Windows 的 D3D12 一樣的部分搬到 `hardware.rs`，兩邊共用 |
| `viz_platform` 的 `linux` | 把 dmabuf 匯入成 wgpu 的 texture（`nv12.rs`） |
| `viz` | 解碼器的介面在 Linux 上的實作，打開驅動、問它會什麼（`vaapi_video_decoder.rs`）；擋驅動的清單（`gpu_driver_bug_list.rs`）；什麼時候打開（`viz_main.rs`） |
| `browser` | 打開驅動時弄掉 GPU process，換一個不打開的（`gpu_host.rs`） |
| fork `grempreg` | Linux 的版本多編 H.264 和 VP9 的 VA-API（`machopo-v9.1-4`） |

新的 `unsafe` 在 `media_ffmpeg` 和 `viz_platform`。不加新的 crate 和 process。

### 打開驅動

- **執行時才載入 libva**（`dlopen`）：直接連結的話，沒有裝它的電腦連 `machopo` 都打不開。Chromium 和 Firefox 都這樣做。FFmpeg 自己會叫 libva 的函式，所以要給它一份同名的轉接：找得到就轉過去，找不到就說錯（Firefox 的 `mozva`，451 行）。
- **進 sandbox 之前打開**：驅動是檔案，進去之後就讀不到了。Chromium 也是先打開。不管有沒有影片，每次啟動都要打開：3 ms，第一張畫面晚約 1 ms，記憶體多約 1 MiB（`progress.md`）。原本打算和 Vulkan 的 device 同時打開，量過之後不值得：單獨量的 16 到 22 ms 大多是載入 Mesa 和 LLVM，而 Viz 挑顯示卡時（Vulkan 和 GL 都問）已經載入了。
- **一定是 Viz 用的那張顯示卡**：筆電常有兩張。別張解好的 dmabuf 不一定讀得到，讀得到也慢。用 PCI 位址比對，對不上就不用硬體解碼。
- **只收知道可以從好幾條 thread 叫的驅動**：Mesa 的和 Intel 的 `iHD`。一個解碼器一條 thread，畫面在 Viz 的 thread 上放掉。Chromium 對其他的加一把鎖；我們不收，照舊用軟體。少掉的是 Intel 舊的 `i965`：2013 年的 Haswell 和更早的只有它。
- 打開之後，解碼要的系統呼叫 sandbox 本來就都允許。

### 畫面怎麼到 Viz

- VA 的 surface 拿得出 dmabuf，Y 和 UV 各是一層。各匯入成一張 texture（`R8Unorm`、`Rg8Unorm`），就是 Viz 為 macOS 做的那一種（`DecodedPlanes::Apart`）。wgpu-hal 的匯入只支援單一 plane，剛好夠用。
- **每一張都重新匯入**，不記住哪個 surface 對哪張 texture。原本打算一個 surface 只匯入一次，量過之後不值得：匯入一張 40 到 75 µs（`details.md` 的「實測紀錄」），60 fps 時不到一個核心的 0.5%。重新匯入時第一次用的 barrier 自然會丟掉顯示卡 cache 裡舊的內容，不用另外處理。那時只量了匯入，沒有量拿掉：拿掉時要等還沒做完的解碼，有 B-frame 的 4K 60 fps H.264 因此掉畫面（「缺點」），要改成留著（「之後的可能」）。
- 一個 plane 要剛好是一層、一塊。Intel 的驅動可能多附一份壓縮的資訊，Vulkan 沒有驅動讀得懂，這種不收（`details.md` 的「Intel 的畫面」）。
- 解碼的 thread 在 CPU 上等一張做完，才說有這一張。先問驅動（`vaSyncSurface`），再問核心那塊 dmabuf 還有沒有人在寫：26.3 以前的 Mesa 在中途換大小時會忘掉還在解的畫面（`details.md` 的「Mesa 關掉解碼器時忘掉還在解的畫面」）；Viz 讀完才還給解碼器。和 RFC 0265 第 5 條一樣。
- VA-API 用自己的 context，不是 Viz 的 Vulkan device：解碼弄壞它時，Viz 的可能沒事【推論】。還是照 RFC 0265 的規則，看到 device 沒了就整個重開。

### 擋哪些驅動

照 Chromium 和 Firefox 已經有的（清單在 `details.md`）：

- NVIDIA 全部：連驅動都不載入。
- Mesa 25.0.5 之前的，和讀不出版本的（第 4 條）：載入之後看它說的名字。
- `r600` 不用另外擋：它的顯示卡沒有 Vulkan 的驅動，Viz 本來就不用。

有一個驅動一打開就讓 GPU process 結束時，換一個新的，那一個不再打開它：打開的時候也算「在解碼」（RFC 0265 的規則）。

### 安全

和 RFC 0265 的「安全」一樣：GPU process 裡由 C 的 FFmpeg 解析網頁的資料，再交給驅動。VA-API 的驅動是另外一套（AMD 是 `radeonsi`，不是 Viz 用的 `radv`），GPU process 裡多載入一份原生程式。解析的部分有每天的 fuzzer；填參數給驅動的那一段（VP9 187 行、H.264 412 行，加共用的 778 行）跑不到。

### 測試

- **不用顯示卡的**（CI 上跑）：假的解碼器走完整條路，RFC 0265 和 0268 已經有；沒有 libva、沒有驅動、顯示卡對不上時換軟體；dmabuf 匯入（CI 的 llvmpipe 做得出 dmabuf）。
- **真的顯示卡**（手動，一次一個）：和軟體解的逐像素比、在真的 sandbox 裡、`test.py players --gpu-decode`、在視窗裡看。
- 沒有測到的：Intel 的驅動，只有一台 AMD 的筆電。

### 分階段

1. **解得出來，Viz 畫得到**：`grempreg` 的 release；載入 libva；解碼器；dmabuf 匯入；在 sandbox 裡和軟體解的逐像素比。
2. **接上 `<video>`**：進 sandbox 之前打開、挑顯示卡、擋驅動、換軟體；量；預設打開。

## 缺點

- **GPU process 裡多一份驅動**，每次啟動都要打開，不管有沒有影片。
- **NVIDIA 的使用者用不到**。
- **發行版不一樣，結果就不一樣**：同一張顯示卡，有的解得了 H.264，有的不行。
- **只有一張 AMD 的內顯可以試**。Intel 的靠兩家的清單和換軟體。
- **又發一次 fork 的 release**，三個平台都要換。
- **有 B-frame 的 4K 60 fps H.264 會掉畫面**，在視窗裡掉 8% 到 18%，同一台的 Chrome 幾乎不掉。原因是每張畫面都重新匯入、用完就拿掉（`details.md` 的「有 B-frame 的 4K 60 fps H.264」）。

## 理由和其他做法

完整的比較在 `details.md`。

- **Vulkan 解碼**，或兩個都做：見第 1 條。
- **用 Rust 解析**，自己寫或用 ChromeOS 的 `cros-codecs`：見第 2 條。
- **GStreamer**：又大又要看電腦裝了什麼，底下一樣是 VA-API。
- **不做**：Linux 上 4K 一直靠 CPU，L3 開始不了。
- **把先解好的張數加多**，蓋過上面掉的畫面：沒有碰到原因，每多一張 4K 多佔 12 MB。

## 先例

`details.md` 的「其他瀏覽器怎麼做」。

## 已決定的事項

2026-12-26 確認：

1. **用 VA-API**，Vulkan 留到之後。
   - 為什麼：Intel 是 Linux 上最多的（筆電約六成，`details.md` 的「用哪個介面」），而它的驅動只有 VA-API 預設打開。Chromium、Firefox、GStreamer 都優先用 VA-API，驅動的問題多半有人碰過了。要寫的也比較少。
   - 代價：GPU process 裡多載入一套驅動，每次啟動都要打開；NVIDIA 用不到；畫面要經過 dmabuf，不是和 Viz 同一個 device。
   - 不選 Vulkan：最乾淨，和 Viz 同一個 device 和驅動，接法和 Windows 一樣，NVIDIA 也有。但是 Intel 的驅動預設關著，連還沒發布的 Mesa 27 也是；瀏覽器裡沒有人預設用它。
   - 不選兩個都做：多出來的只有 NVIDIA 用得到，而我們沒有 NVIDIA 的電腦可以試；Ladybird 的 Vulkan 那份約是 VA-API 的兩倍大。之後要加，VA-API 寫好的都留著。
2. **由 FFmpeg 解析**（比較在 `details.md` 的「誰解析」）。
   - 為什麼：和 Windows 的硬體解碼、所有平台的軟體解碼是同一份解析，順序、時間、什麼算錯都一樣，中途換軟體時接得上；要寫的最少。
   - 代價：GPU process 裡由 C 讀網頁的資料，和 Windows 一樣（RFC 0265 第 2 條）；要發一次 `grempreg` 的 release；要替 FFmpeg 轉接 libva。
   - 不選 `cros-codecs`：Rust、兩種格式都有，但是 2025-03 之後幾乎沒有人維護，沒裝 libva 的電腦會打不開 `machopo`，要 fork 來改。
   - 不選自己用 Rust 寫：最安全，但是照 Chromium 的大小約 7,400 行，各家驅動的怪癖要自己碰到才知道。解析完還是要交給驅動的 C。之後想收緊時可以只換這一塊。
3. **H.264 和 VP9 一起做，分兩段**（「分階段」）。每一段先做 VP9，走得通再加 H.264。
   - 為什麼：很多網站是 H.264，只做 VP9 的話 M4 還不算完成；解析和填參數都是 FFmpeg 做，多一種格式要寫的很少；`grempreg` 只發一次 release。
   - 代價：第 1 段要在這台裝 RPM Fusion 的驅動才驗證得到 H.264。
   - 不選先只做 VP9：不用裝東西就能驗證，但是 H.264 照舊用 CPU 解。Windows 分兩份，是因為當時還沒有 MSE，用得到 VP9 的網站很少。

4. **Mesa 從 25.0.5 起才用**，和 Chromium 一樣。
   - 為什麼：更舊的在一張的 slice 太多時會寫過陣列的結尾，有幾個由影片決定（`details.md` 的「25.0.5 修了什麼」）。不擋的話，網頁的影片可以弄壞 GPU process 的記憶體。
   - 代價：24.2 到 25.0.4 解得對，也不用了。現在的發行版沒有停在那中間的：Ubuntu 24.04 和 Debian 13 更新後都在 25.0.5 以上，Ubuntu 22.04 和 Debian 12 比 24.2 還舊。
   - 不選 Firefox 和 Ladybird 的界線（AMD 24.2、其他 21.0）：只擋解錯的，上面的洞還在。
   - 不選不擋（WebKitGTK 交給 GStreamer，讀過的檔案裡沒有看到界線）：洞還在，舊的 AMD 還會解錯。

## 待決定

沒有。

## 之後的可能

- **一個 surface 只匯入一次，留到解碼器關掉**：修好上面掉的畫面，實驗裡 600 張只掉 0 到 1 張。要另外處理顯示卡 cache 裡舊的內容。怎麼做還沒有定。
- **Vulkan 解碼**：NVIDIA 用得到；Intel 的驅動預設打開之後，可以整個換過去，少載入一套驅動。要有一台 NVIDIA 的電腦可以試。
- L3 的 Wayland 部分：dmabuf 直接當成影片自己的 subsurface。
- 10 bit 的 VP9、AV1：這台的驅動都有。

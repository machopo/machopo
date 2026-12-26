# RFC 0270 的細節

2026-12-26 查的原始碼：Chromium `73ff6cb72e`、Firefox `5ddebe9946`、Ladybird、GStreamer、FFmpeg 當天的主線、Mesa 26.3.2 和當天的主線（27.0.0-devel）。標【推論】的是從讀到的東西推出來的，標【照記憶】的沒有查。

## 用哪個介面

兩個都只解像素，參數要先替它解析好；兩個都不必經過 FFmpeg。

| | VA-API（選的） | Vulkan | 兩個都做 |
| --- | --- | --- | --- |
| AMD | 有（Mesa） | 有；比較舊的卡（GFX6 到 9）要開實驗的開關 | 有 |
| Intel | 有 | **預設關著**，要設 `ANV_DEBUG=video-decode`；Mesa 的主線也是 | 有 |
| NVIDIA | 官方的驅動沒有，Chromium 和 Firefox 都擋掉 | 官方的驅動有；開源的 NVK 主線剛有 H.264 | 有 |
| 驅動 | 另外一套，進 sandbox 之前要先打開 | 就是 Viz 用的那一個 | 兩種 |
| 每次啟動 | 單獨量約 16 到 22 ms、主記憶體約 5 MiB；在 `machopo` 裡 3 ms、1 MiB | 建 device 時多要一條 queue【推論：幾乎沒有】 | 同 VA-API |
| 畫面給 Viz | 匯入 dmabuf | 同一個 device，直接用 | 兩種接法 |
| 解碼弄壞 device | Viz 的可能沒事【推論】 | Viz 的也沒了，所有分頁重畫 | 看哪一個 |
| H.264 | 看發行版 | 看發行版 | 看發行版 |
| 測得到的 | 這台的 AMD | 這台的 AMD | 兩條都是這台的 AMD，NVIDIA 測不到 |
| 誰這樣做 | Chromium（預設）；Firefox（預設）；WebKit 在 Linux 上經過 GStreamer，它優先挑 VA-API 的 | 沒有人預設。Firefox 只在 Nightly、NVIDIA 580.76.05 以上；GStreamer 有，但是不會自己挑到（`GST_RANK_NONE`） | Ladybird（VA-API 先，Vulkan 後；2026-12-01 加上 VA-API） |

Linux 的電腦用哪一家的 GPU（linux-hardware.org，2026-11，自願上傳的，所以不是抽樣；一台有兩顆的怎麼算沒有查）：

| | Intel | AMD | NVIDIA | VA-API 用得到（Intel 加 AMD） | Vulkan 用得到（AMD 加 NVIDIA） |
| --- | --- | --- | --- | --- | --- |
| 全部 | 44.4% | 27.2% | 26.1% | 約 72% | 約 53% |
| 筆電 | 58.3% | 21.1% | 20.5% | 約 79% | 約 42% |

用得到的是上限：驅動太舊、發行版拿掉格式的也算在裡面。

選了 VA-API（2026-12-26）。Vulkan 等 Intel 預設打開，或有 NVIDIA 的電腦可以試時再說，到時候只動解碼器。

## 誰解析

| | FFmpeg（選的） | `cros-codecs`（ChromeOS 的，Rust） | 自己用 Rust |
| --- | --- | --- | --- |
| 和 Windows、和軟體解碼 | 同一份解析，順序、時間、什麼算錯都一樣 | 另一套 | 另一套 |
| 網頁的資料由誰解析 | C，在 GPU process 裡 | Rust | Rust |
| 要寫的 | 解碼器的包裝（Windows 的 716 行，含測試）、轉接 libva 的約 35 個函式 | 接到我們的解碼器介面，加上要改的（下面） | H.264：Chromium 的解析、順序和填參數約 4,600 行；VP9 約 2,800 行 |
| 維護 | 上游很活躍；修正由我們重編 | 2025-03-10 之後只有一個 commit（改一個依賴的設定） | 我們 |
| fork | `grempreg` 發一次 release | 多一個 fork | 不用 |
| 誰這樣做 | Firefox、Ladybird；我們的 Windows | ChromeOS；瀏覽器沒有找到 | Chromium（C++）、GStreamer（C） |

`cros-codecs`（`main`，2026-10-21）的 VA-API 那一條：H.264 約 6,900 行、VP9 約 2,600 行，都含測試，另外有共用的。要改的：它經過 `cros-libva` 直接連結 libva，沒有裝的電腦會打不開 `machopo`；打開 VA-API 就一定連 `gbm`、`drm` 幾個依賴一起帶進來；fuzzer 只有 H.264 和 VP8 的，沒有 VP9。

## 其他瀏覽器怎麼做

- **Chromium**：在 GPU process。Linux 的 x86、x64、arm64 都編進 VA-API，`AcceleratedVideoDecoder` 預設打開（它的 `vaapi.md` 還寫著「不支援、可以用開關打開」，沒有跟上）。進 sandbox 之前 `VADisplayStateSingleton::PreSandboxInitialization` 先打開顯示卡。拿 dmabuf 時每個 plane 一層（`VA_EXPORT_SURFACE_SEPARATE_LAYERS`），之前先 `vaSyncSurface`。`media` 的開關裡沒有 Vulkan 的解碼。
- **Firefox**：在 RDD process，用系統的 FFmpeg（H.264）或自己帶的（VP9、AV1）。啟動時另外開一個 process 去試驅動，當掉了就不用。拿 dmabuf 的方式和 Chromium 一樣。
- **WebKit**：GStreamer 的 `va` 外掛，優先順序比一般的高一級（`GST_RANK_PRIMARY + 1`）。
- **Ladybird**：獨立的解碼 process。VA-API 和 Vulkan 都經過 FFmpeg，最多 2 張同時在解；一個 surface 只拿一次 dmabuf。

**從好幾條 thread 叫**：libva 的說明（`va.h` 的「Multithreading Guide」）要求每個驅動都可以，實際上不是。Chromium 的 `IsThreadSafeDriver` 只認 Mesa 的和 Intel 的 `iHD`，其他的（舊的 `i965`）加一把鎖。

擋掉的驅動：

| 擋什麼 | 誰 | 為什麼 |
| --- | --- | --- |
| NVIDIA 全部 | Chromium、Firefox、Ladybird | 官方的驅動沒有 VA-API，別人做的不穩 |
| Mesa 25.0.5 之前（`radeonsi` 這一類） | Chromium | 一張的 slice 超過上限時寫過陣列的結尾，算安全問題（下面） |
| AMD 上 Mesa 24.2 之前 | Firefox、Ladybird | 解出來會錯（bug 1837140） |
| Mesa 21.0 之前 | Firefox、Ladybird | 太舊 |
| `r600` | Firefox | 畫面有雜塊（bug 1824307） |

**25.0.5 修了什麼**（比過 25.0.4 和 25.0.5 的 `frontends/va/picture_h264.c`、`picture_vp9.c`）：驅動把每個 slice 的位置和長度記在固定大小的陣列裡，之前只有 `assert` 擋著，發行版編的沒有 `assert`。一張 H.264 要幾個 slice 由影片決定，FFmpeg 的 `vaapi_decode.c` 有幾個就送幾個，不數。所以碰到太多 slice 的影片，舊的驅動會在 GPU process 裡寫過陣列的結尾，內容也有一部分由影片決定。25.0.5 起多的不收。

## Intel 的畫面

沒有 Intel 的電腦可以試，讀原始碼的結論（Mesa 26.3.2 的 `isl_drm.c`、`anv_formats.c`，Intel 的 media-driver 當天的主線）：

- 驅動可以把畫面壓縮著存，那時匯出的每一層有兩個 plane（像素和壓縮的資訊），modifier 是 `*_MC_CCS`。Mesa 的 Vulkan 不取樣這些。
- 但是解碼用的 surface 預設不壓縮：每一代的 `FtrCompressibleSurfaceDefault` 都是 0。所以平常一層一個 plane，匯入得了。
- 真的碰到壓縮的就不收，換軟體。

## Mesa 關掉解碼器時忘掉還在解的畫面

26.2 以前（查了 24.2.8 到 26.2.0 的八版），`vaDestroyContext` 把那個 context 還在解的畫面的 fence 一起丟掉，之後的 `vaSyncSurface` 馬上回來，沒有真的等。26.3 起改成畫面自己留著。

FFmpeg 在影片中途換大小時會關掉舊的 context，那時最多有一張還沒等。

有沒有影響，2026-12-26 在 26.3.2 上試：把 `vaSyncSurface` 整個拿掉，等於舊版的情況，用一部 4K 的 VP9 和 CPU 解的比。

| | 結果 |
| --- | --- |
| 不等就畫 | 第一張就是壞的（兩次都是，差 1,400 萬個 byte 以上）。核心**不會**替 Viz 的繪製排先後 |
| 改成 `poll` 那塊 dmabuf，等到沒有人在寫 | 4K 30 張、1080p 90 張都一樣，三次都是 |

所以兩個都等：Intel 的驅動靠 `vaSyncSurface`，舊的 Mesa 靠核心。每張多一個系統呼叫，已經做完時馬上回來。

## 實測紀錄

2026-12-26，Ryzen AI 9 HX 370、Radeon 890M、Fedora 45、Mesa 26.3.2、核心 7.3.9，系統的 `ffmpeg` 9.0.3。影片是 1080p 60 fps 的 VP9。

- **驅動會什麼**：VA-API 和 Vulkan 都有 VP9 和 AV1，都沒有 H.264（那時還沒裝下面的「H.264 的驅動」）。
- **像素**：前 60 張，VA-API、Vulkan 和 CPU 解的一模一樣。
- **CPU 的時間**（300 張，畫面留在顯示卡上，整個 `ffmpeg` process，各一次）：CPU 解 1.38 秒，VA-API 0.18 秒，Vulkan 0.20 秒。
- **打開 VA-API**（載入 libva 到 `vaInitialize` 做完，三次）：22、16、20 ms；自己的記憶體多 4.7 MiB，連同共用的函式庫多 41.5 MiB。這是單獨一個程式；在 `machopo` 的 GPU process 裡少很多（`progress.md` 的「量到的」）。
- **打開之後的系統呼叫**（`strace` 看 `ffmpeg` 解 120 張）：對照 GPU process 的 sandbox，清單上沒有的只有 `clone3`（建 thread，另外有規則）和 `getrusage`；`ioctl` 都是 DRM 的和問是不是終端機的。讀的檔案有 Mesa 的 shader cache 和 CPU 的資訊（`/sys/devices/system/cpu`），分不出是驅動還是 `ffmpeg` 自己讀的；在真的 sandbox 裡不用多開什麼（`progress.md`）。

## 有 B-frame 的 4K 60 fps H.264

這份 RFC 做完時會掉畫面，在視窗裡掉得多。2026-12-26 查的，原因在我們怎麼匯入畫面，同一天在 merge 之後修好（`progress.md` 的「merge 之後修的」）。這裡是修之前的，沒有人看到的張數，各播幾次；最後兩欄是把匯入的一直留著的實驗：

| | 視窗 | headless | Chrome 152，視窗 | 視窗，匯入的留著 | headless，匯入的留著 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 每兩張參考的之間 2 張 B-frame，600 張 | 50 到 88 | 0 到 14 | 0 到 1 | 0 到 1 | 0 |
| 同一個內容和編碼器，沒有 B-frame，600 張 | 6 到 11 | 0 | 沒有量 | 2 | 沒有量 |
| 另一部有 B-frame 的，976 張 | 134 到 170 | 4 到 32 | 0 到 2 | 1 到 3 | 0 |

976 張的那一部，檔案的最後兩張之間本來就空了 4 張的時間。`bench.py` 用長度乘每秒幾張算應該有幾張，會把它們當成沒有人看到的；這裡和 `progress.md` 的都已經扣掉。Chrome 的是它自己數的，沒有這個問題。

Chrome 用的是同一個 VA-API 驅動，所以不是驅動或 VA-API 做不到。核心的程式讀的是 7.0 的，這台是 7.3.9。Firefox 162 在這台是 CPU 解的，沒得比。

- **拿掉一塊匯入的記憶體，要等這個 process 裡所有還沒做完的 GPU 工作**：Vulkan 和 VA-API 的驅動在同一個 process 裡共用一個 DRM 的用戶端（`fdinfo` 的 `drm-client-id` 一樣），也就共用一份 GPU 的位址表。核心從位址表拿掉東西之前，要等這個用戶端送出的全部做完，排著隊的解碼也算（`amdgpu_vm_clear_freed` 的 `AMDGPU_SYNC_EQ_OWNER`）；下一次畫又要等位址表改完（`amdgpu_cs.c` 的 `vm->last_update`）。
- **我們每張畫面都匯入一次、用完就拿掉**，所以每次畫都可能等到解碼的全部做完。顯示卡畫一次的中位數是 1.4 ms，最多 55 ms；匯入的留著時最多 7.7 ms。同時跑的另一個程式用顯示卡，最多只等 4 ms，所以不是顯示卡忙。
- **視窗裡掉得多**：畫晚了，Wayland 的 compositor 叫我們畫下一張的 callback 也跟著晚，那幾次更新就沒有新的畫面。headless 沒有人等它畫完。
- **有 B-frame 的才明顯**：它的解碼一陣一陣的，等一張的 p99 是 33 到 42 ms，沒有 B-frame 的是 11 到 19 ms，畫的時候要等的就長。等超過 25 ms 的幾乎都在記憶體的匯流排（`pp_dpm_fclk`）在最低的 500 MHz 時。這只說明解碼為什麼慢，不是掉畫面的原因：Chrome 播的時候也有這種時候。
- 修之前試過把同時交給顯示卡的從 2 張加到 3 或 4 張，headless 各播兩次，976 張的那一部掉 2 到 5 張，2 張時是 7 和 9 張。

別家不是每張匯入一次：Chromium 一張 frame 只做一次 shared image，解碼器再用到它時重用（`MailboxVideoFrameConverter` 的 `shared_images_`）；Firefox 一個 surface 對一個 `DMABufSurface`，註解說是為了讓畫的那個 process 重用（`VideoFramePool`）。WebKit 的沒有查。

## H.264 的驅動

RPM Fusion 的 `mesa-va-drivers-freeworld`（26.3.2，和系統的 Mesa 同一版）裝在自己的資料夾 `/usr/lib64/dri-freeworld/`，系統的那份留著。libva 會先找它。它也加一個 `/etc/ld.so.conf.d` 的設定，讓別的程式找得到裡面的 `libgallium`。

## 參考資料

- Chromium：`media/gpu/vaapi/` 的 `vaapi_wrapper.cc`、`vaapi_video_decoder.cc`；`media/base/media_switches.cc`；`media/gpu/args.gni`；`content/common/gpu_pre_sandbox_hook_linux.cc`。
- Firefox：`dom/media/platforms/ffmpeg/FFmpegVideoDecoder.cpp`；`widget/gtk/GfxInfo.cpp`；`media/mozva/mozva.c`；`modules/libpref/init/StaticPrefList.yaml`。
- Ladybird：`Libraries/LibMediaCodecs/`；`Libraries/LibWebView/PlatformFeatureDecisions.cpp`。
- GStreamer：`gst-plugins-bad` 的 `sys/va/plugin.c`、`ext/vulkan/gstvulkan.c`。
- 各家 GPU 的比例：<https://linux-hardware.org/?view=gpu_vendor>，筆電的加上 `&formfactor=notebook`。
- `cros-codecs`：<https://github.com/chromeos/cros-codecs>；`cros-libva` 的 `lib/build.rs`。
- Mesa：`src/amd/vulkan/radv_video.c`；`src/intel/vulkan/anv_physical_device.c`；`src/nouveau/vulkan/nvk_physical_device.c`。
- FFmpeg：`libavcodec/vaapi_decode.c`、`vaapi_h264.c`、`vaapi_vp9.c`；`libavutil/hwcontext_vaapi.c`。

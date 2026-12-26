# RFC 0270 的進度：Linux 的 H.264 和 VP9 硬體解碼

<!-- 設計理由寫在 README.md，支撐決定的查證和量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-26
完成日期：2026-12-26（Fedora 45，Radeon 890M；Windows 同一天補跑過，見「在 Windows 上補跑」；別的顯示卡和 macOS 沒有跑過，見「沒有試的」）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a `grempreg` 編進 VA-API，發 release（`machopo-v9.1-4`） | ✅ | 2026-12-26 |
| 1b 執行時載入 libva；`media_ffmpeg` 的解碼器 | ✅ | 2026-12-26 |
| 1c `viz_platform` 匯入 dmabuf | ✅ | 2026-12-26 |
| 1d `viz` 的解碼器，VP9：和 CPU 解的逐像素比，在真的 sandbox 裡試 | ✅ | 2026-12-26 |
| 1e H.264：裝有它的驅動，跑同樣的測試 | ✅ | 2026-12-26 |
| 2a 進 sandbox 之前打開驅動，擋驅動，預設打開；打開時弄掉 GPU process 就換一個不打開的；量啟動和播放的 CPU | ✅ | 2026-12-26 |
| 2b 現成的播放器用 H.264 再跑一次；在視窗裡看 | ✅ | 2026-12-26 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 沒有的時候 | 沒有 libva、缺函式、不是顯示卡的檔案：是錯誤，`machopo` 照樣打得開 | `cargo test -p media_ffmpeg --lib libva` |
| | 沒有 PCI 位址的、找不到的顯示卡沒有解碼器 | `cargo test -p viz --lib vaapi` |
| 驅動說的 | 匯出的不是兩個 plane 的 NV12（10 bit、壓縮過、少一層）就不收，描述符都關掉 | `cargo test -p media_ffmpeg --lib vaapi` |
| | 等到沒有人在寫才算解完 | 同上，`writers_are_waited_for` |
| 誰放掉 | 驅動在最後一個解碼器和畫面都沒有之後才關 | 同上，`a_display_is_let_go_of` |
| 給 Viz 畫 | 別人寫進 dmabuf 的兩個 plane 照樣讀得到，寫三次都是新的；寫的人沒了還在；驅動沒說收的不給它 | `cargo test -p viz_platform nv12`（有顯示卡時也用它，不然用 llvmpipe） |
| 真的顯示卡 | 和 CPU 解的逐像素比、中途換大小、32 個同時解、影片說的大小太小時不解；驅動只給它自己那張顯示卡解 | 手動、一次一個：`cargo test -p viz --lib -- --ignored --test-threads 1 by_the_gpu` |
| | 整個 `machopo`，解碼在 sandbox 裡的 GPU process：script 看到的和視窗裡的都和 CPU 解的一樣 | 手動：`cargo test -p shell --test it accelerated_video -- --ignored` |
| 擋驅動 | Mesa 25.0.5 起才用，還沒發布的和讀不出版本的不用；NVIDIA 的不載入 | `cargo test -p viz --lib gpu_driver_bug_list`、`vaapi` |
| 打開驅動 | 進 sandbox 之前打開；瀏覽器說不解碼時不打開 | `cargo test -p browser --test it a_driver_is_open_before_the_sandbox` |
| | 一打開就弄掉 GPU process 時，換一個不打開的 | 同上，`a_driver_that_ends_the_gpu_process_is_opened_once`；`cargo test -p browser --lib gpu_host` |

## 做過的檢查

2026-12-26，Fedora 45（GNOME，Wayland），Ryzen AI 9 HX 370、Radeon 890M，Mesa 26.3.2，核心 7.3.9。系統的驅動只有 VP9（發行版拿掉了 H.264），1e 起裝了 RPM Fusion 的 `mesa-va-drivers-freeworld` 26.3.2，兩種都有。

**測試**（最後的程式）

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 10,530 個通過、0 個失敗、12 個照設計跳過 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 都過 |
| 只有 CPU 的 Vulkan 時（CI 那樣）：`viz`、`viz_platform` | 都過 |
| Windows x86-64 和 macOS arm64 的型別，在 Linux 上查的（`cargo clippy --target`；`media_ffmpeg`、`viz_platform`、`viz`，連測試） | 都過。`browser`、`shell` 要那個平台的編譯器，沒有查 |
| `python3 scripts/test.py media_ffmpeg fuzz --minutes 1 --side-by-side`，連同用 machopo 連結的 FFmpeg 重放 | 四個都沒有失敗；帶檢查的 FFmpeg 也編得進 VA-API |

**在顯示卡上**（一次一個；核心的紀錄裡沒有顯示卡出錯）

- **只有解碼器**：`by_the_gpu.rs` 的七個都過，H.264 和 VP9 都有。另外用自己做的兩部 VP9 比，1080p 60 fps 的 90 張、4K 的 30 張，和 CPU 解的每個 byte 都一樣。
- **真的 `machopo`**：`accelerated_video` 過，解碼在 sandbox 裡的 GPU process，沒有換軟體。驅動沒有 H.264 時也過，H.264 換成 CPU。
- **sandbox 什麼都沒有多開**。`strace` 看到被擋下的種類，和另一個載入了驅動、但是沒有解碼的 GPU process 完全一樣：`clone3`（glibc 會改用 `clone`）、改 thread 的優先順序、Mesa 的 shader 快取、一種 `DRM_IOCTL_AMDGPU_CTX`。
- Vulkan 的 validation layer（連同 synchronization）沒有說匯入和繪製有錯。
- **現成的播放器**：`python3 scripts/test.py players --gpu-decode`，21 種都過，20 種由顯示卡解；`videojs-live` 播的是 320×180，本來就由 CPU 解。
- **在視窗裡**，使用者看的：H.264 和 VP9，各有 1080p 60 fps 和 4K 60 fps。播放、拖進度條、暫停再播、全螢幕、拉視窗大小、兩部一起播，都沒有問題。其中 H.264 的 4K 後來量到會掉畫面（「找到的問題」），那時沒有看出來。

**mutation test**：79 條。

| 哪裡 | 條數 | 結果 |
| --- | ---: | --- |
| `media_ffmpeg`：libva 的函式、驅動說的、描述符、等待、誰放掉、不讓 CPU 解 | 27 | 都抓到（1 條是卡住） |
| `viz_platform`：找顯示卡、問驅動、匯入 | 12 | 抓到 10 條。「多於一個 plane 的排法」第一次漏掉，補了測試。剩下 2 條在 `docs/test-gaps.md` |
| `viz`，用顯示卡跑的：解碼器 | 12 | 都抓到。「大小沒有問」第一次漏掉，補了測試；裁切和最後幾張要有 H.264 才測得到 |
| 擋驅動的清單、NVIDIA 不載入、沒打開時沒有解碼器、打開前後說在解碼 | 16 | 都抓到 |
| 顯示卡還沒讀完就把畫面還給解碼器 | 1 | 抓到（`viz_platform` 的 `HeldQueue` 讓 Vulkan 的 queue 停住，以前 Linux 上沒有這個測試） |
| 什麼時候打開、瀏覽器說不解碼、打開時弄掉 GPU process | 7 | 都抓到 |
| 用顯示卡跑的：別張顯示卡、驅動有的格式、Linux 有沒有接上；`LIBVA_` 的環境變數（不用顯示卡） | 4 | 都抓到 |

載入之後才擋的太舊的 Mesa 要有那種電腦才測得到，記在 `docs/test-gaps.md`。

## 量到的

**播放**（`python3 scripts/bench.py video --files …`，headless；CPU 是所有 process 佔一個核心的多少，「少看到」是沒有人看到的張數）

| 影片 | 顯示卡解 | `--on-cpu` |
| --- | ---: | ---: |
| H.264 1080p 60 fps，20 秒 | 9% | 42% |
| VP9 1080p 60 fps，20 秒 | 9% | 44% |
| VP9 4K 60 fps，10 秒 | 10% | 104% |
| H.264 4K 60 fps，沒有 B-frame，10 秒 | 8% | 沒有量 |
| H.264 4K 60 fps，有 B-frame，16 秒 | 9%，少看到 4 到 32 張 | 79% |

其他的每一張都看到。在視窗裡，最後一列少看到 134 到 170 張（共 976 張）；VP9 4K 1 張，H.264 1080p 2 張。原因在 `details.md` 的「有 B-frame 的 4K 60 fps H.264」。

**啟動**（`perf`，headless，`about:blank`，有打開和沒打開輪流各 24 次；GPU process 畫第一張的中位數）

| 驅動 | 打開 | `--disable-accelerated-video-decode` | 記憶體多用（Pss） |
| --- | ---: | ---: | ---: |
| 系統的 Mesa | 58.8 ms | 58.0 ms | 0.9 MiB |
| `freeworld`（自帶一份 56 MB 的 Mesa） | 60.2 ms | 57.2 ms | 0.6 MiB |

打開本身是 2 到 3 ms。不值得為它多開一條 thread。

## 找到的問題

**這份 RFC 的**：有 B-frame 的 4K 60 fps H.264 會掉畫面，在視窗裡 8% 到 17%。原因找到了（`details.md` 的「有 B-frame 的 4K 60 fps H.264」），使用者 2026-12-26 決定先收尾，修正另外做（「merge 之後修的」）。

不是這份 RFC 的，各自 commit：

- `media_ffmpeg` 的 `large_blocks_are_the_systems_again` 不穩定：它看大塊的記憶體是不是向系統要的，但是 glibc 會先用同一個 heap 裡別的測試留下的空位。和別的一起跑時 60 次失敗 7 次，只用一條 thread 時 47 次。改成在自己的 process 裡跑，兩種各 60 次都過；拿掉實作時抓得到。
- Linux 上開著 `MACHOPO_TRACE` 時，GPU process 結束前要 `fdatasync` 它的 trace，sandbox 沒有放行，所以是被核心結束的。加進清單；拿掉時測試抓得到。

## merge 之後修的

**有 B-frame 的 4K 60 fps H.264 掉畫面**（2026-12-26，在自己的 branch 上；`viz`、`viz_platform`、`media_ffmpeg` 裡只有 Linux 的部分）：一個 surface 的兩個 plane 只匯入一次，留到解碼器換一批 surface 或關掉。每張畫面在同一個 image 上另外包一張 texture，第一次用的 barrier 照舊。認 surface 用「哪一批」加「編號」：只看編號時，H.264 中途換大小之後編號會重複，畫出來的是舊的那一塊（`a_stream_goes_on_as_another` 抓得到）。

沒有人看到的張數，`perf`，在視窗裡：

| 影片 | 修之前 | 修之後 |
| --- | ---: | ---: |
| H.264 4K 60 fps，每兩張參考的之間 2 張 B-frame，600 張 | 50 到 88 | 1、1 |
| H.264 4K 60 fps，另一部有 B-frame 的，976 張 | 134 到 170 | 播 9 次，1 到 6，中位數 1 |
| H.264 4K 60 fps，沒有 B-frame，600 張 | 6 到 11 | 0 |
| VP9 4K 60 fps，600 張 | 1 | 0 |
| H.264 1080p 60 fps，1208 張 | 2 | 0 |

- headless：第一部兩次都是 0，976 張的那一部五次是 0、0、0、1、3。
- 976 張的那一部剩下的：在視窗裡另外看了 5 次，停太久的有 10 處，5 處是連著兩三張各解了 50 到 60 ms（先解好的最多 4 張，只夠 67 ms），3 處是剛開始播的第一張，2 處沒有看出原因。Chromium 也是從 4 張開始，但是不夠用時一次加一張，最多到 8 張。沒有跟著做：多半只掉 1 張，和 Chrome 差不多，而它要改三個平台共用的程式，4K 的一張又是 12 MB。
- 記憶體沒有變多：播第一部時，GPU process 的顯示卡記憶體（`fdinfo` 的 `drm-total-vram`，兩個用戶端加起來）從 412 MiB 變成 399 MiB，Pss 都是 147 MiB。
- `cargo test --workspace` 10,533 個都過，13 個略過。`shell` 的和其他的同時跑時有 8 個失敗（都和影片無關，機器太忙），單獨整套重跑都過。
- 用顯示卡跑的 `by_the_gpu` 8 個（多的一個是 `a_surface_is_imported_once`）和 `accelerated_video` 都過；`python3 scripts/test.py players --gpu-decode` 21 個都過。
- mutation test 25 條，有 3 條一開始漏掉：2 條補緊了測試；「不叫 GPU 丟掉 cache」在試過的驅動上看不出來，在 `docs/test-gaps.md`。

## 在 Windows 上補跑

2026-12-26，`accadd02`，Windows 11，RX 7900 XTX，都過，沒有要修的：

- `cargo test --workspace`：10,549 個都過，12 個略過。
- 用顯示卡解碼的，一次一個：`by_the_gpu` 6 個（連同新的 `what_the_stream_says_is_too_small_is_refused`）和 `accelerated_video`。
- `python3 scripts/test.py players --gpu-decode`：21 種都過，20 種由顯示卡解；`videojs-live` 播的是 320×180，由 CPU 解，和 Linux 上一樣。
- 開始之前、`machopo` 的測試之後和每一組播放器之後，都用 `ffmpeg` 比過 CPU 和 `d3d11va` 解出來的，H.264 和 VP9 都一樣；事件記錄裡沒有新的顯示卡錯誤。

## 沒有試的

- **macOS**：使用者 2026-12-26 決定不等 Windows 和 macOS 的驗證，直接收尾；Windows 後來補跑了。CI 只在 Linux 上跑。改到這兩個平台的有：
  - FFmpeg 換成 `machopo-v9.1-4`（三個平台；原始碼沒有變，只多了 Linux 的編譯設定，fork 的 CI 三個平台都過）。
  - Windows 的解碼器裡和 Linux 一樣的部分搬出來共用（`media_ffmpeg` 的 `d3d12.rs` 到 `hardware.rs`；測試 NV12 的部分到 `viz_platform` 的 `test_planes.rs`）。
  - 進 sandbox 之前打開驅動的那一步（`video_decoders.rs`、`viz_main.rs`）：那兩個平台沒有要打開的，什麼都不做。
  - GPU process 在打開驅動時就沒了，下一個不解碼（`browser` 的 `gpu_host.rs`）。

  要補跑時，下面的都應該過：`cargo test --workspace`；`cargo test -p viz --lib -- --ignored --test-threads 1 by_the_gpu`（只有 Windows 和 Linux 有）；`cargo test -p shell --test it accelerated_video -- --ignored`；`python3 scripts/test.py players --gpu-decode`。
- **Intel 的顯示卡，和別張 AMD 的**：沒有電腦。靠其他瀏覽器的清單和換軟體。

# RFC 0270 的進度：Linux 的 H.264 和 VP9 硬體解碼

<!-- 設計理由寫在 README.md，支撐決定的查證和量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-26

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
| Windows 和 macOS 一起驗證（下面的「Windows 和 macOS 要跑的」） | | |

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

## Windows 和 macOS 要跑的

這份改到了三個平台共用的，和 Windows 的解碼器：

- FFmpeg 換成 `machopo-v9.1-4`（三個平台；原始碼沒有變，只多了 Linux 的編譯設定）。
- Windows 的解碼器裡和 Linux 一樣的部分搬出來共用（`media_ffmpeg` 的 `d3d12.rs` 到 `hardware.rs`；`viz_platform` 測試 NV12 的部分到 `test_planes.rs`）。
- 進 sandbox 之前打開驅動的那一步（`video_decoders.rs`、`viz_main.rs`）：Windows 和 macOS 沒有要打開的，應該什麼都不做。
- 還沒開始跑就沒了的 GPU process，要是那時正在打開驅動，下一個就不解碼（`gpu_host.rs`）。

| 跑什麼 | 應該看到 |
| --- | --- |
| `cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings` | 都過 |
| `cargo test -p viz --lib -- --ignored --test-threads 1 by_the_gpu`（一次一個） | 都過；Windows 多一個 `what_the_stream_says_is_too_small_is_refused` |
| `cargo test -p shell --test it accelerated_video -- --ignored` | 過，沒有換成軟體 |
| `python3 scripts/test.py players --gpu-decode` | 21 種都過；`videojs-live` 由 CPU 解（320×180） |
| 開視窗播一部 H.264 和一部 VP9 | 和之前一樣 |

## 做過的檢查

### 2b，2026-12-26

使用者在 GNOME 的 Wayland 視窗裡看過四部，都由顯示卡解、有聲音：H.264 和 VP9，各有 1080p 60 fps 和 4K 60 fps。播放、拖進度條、暫停再播、全螢幕、拉視窗大小、兩部一起播，都沒有問題。紀錄裡沒有警告，沒有換成 CPU，核心也沒有說顯示卡出錯。

現成的播放器在「1e，2026-12-26」。

### 1e，2026-12-26

同一台電腦，裝了 RPM Fusion 的 `mesa-va-drivers-freeworld` 26.3.2。程式沒有改。

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test -p viz --lib -- --ignored --test-threads 1 by_the_gpu` | 七個都過，H.264 沒有跳過 |
| `cargo test -p shell --test it accelerated_video -- --ignored` | 過，H.264 由 sandbox 裡的 GPU process 解 |
| 1d 剩下的 2 條 mutation：不裁切、最後幾張不拿 | 都抓到。1d 的 12 條全部抓到了 |

核心的紀錄裡沒有顯示卡出錯。

**啟動**：這個驅動自帶一份 Mesa（56 MB），所以重量一次。打開 2.2 到 3.3 ms；畫第一張的中位數 60.2 ms，不打開 57.2 ms（各 24 次）；記憶體多 0.6 MiB。

**播放**（量法和「2a，2026-12-26」一樣）

| 影片 | 顯示卡解 | `--on-cpu` |
| --- | ---: | ---: |
| H.264 1080p 60 fps，20 秒 | 9% | 42% |
| H.264 4K 60 fps，有 B-frame，16 秒 | 9%，少看到 8 到 36 張 | 79%，少看到 4 張 |
| H.264 4K 60 fps，沒有 B-frame，10 秒 | 8%，每一張都看到 | 沒有量 |

少看到的是驅動的省電造成的：`details.md` 的「實測紀錄」。

**現成的播放器**：`python3 scripts/test.py players --gpu-decode`，21 種都過，20 種由顯示卡解。`videojs-live` 播的是 320×180，本來就由 CPU 解。

**整個 workspace**：`cargo test --workspace` 過 10,529 個，失敗 1 個；`cargo clippy`、`cargo fmt --check` 和 `sanity.py` 的八項都過。失敗的和順便看到的都不是這份 RFC 的，各自 commit：

- `media_ffmpeg` 的 `large_blocks_are_the_systems_again` 不穩定：它看大塊的記憶體是不是向系統要的，但是 glibc 會先用同一個 heap 裡別的測試留下的空位。和別的一起跑時 60 次失敗 7 次，只用一條 thread 時 47 次。改成在自己的 process 裡跑，兩種各 60 次都過；拿掉實作時抓得到。
- Linux 上開著 `MACHOPO_TRACE` 時，GPU process 結束前要 `fdatasync` 它的 trace，sandbox 沒有放行，所以是被核心結束的。加進清單；拿掉時測試抓得到。

### 2a，2026-12-26

同一台電腦。

**啟動**（`perf` profile，headless，`about:blank`，有打開和沒打開輪流各 24 次）

| | 打開驅動 | `--disable-accelerated-video-decode` |
| --- | ---: | ---: |
| GPU process 畫第一張，中位數（四分位） | 58.8 ms（56.7 到 60.4） | 58.0 ms（55.7 到 59.3） |
| GPU process 的記憶體（Pss，5 次的中位數） | 87.9 MiB | 87.0 MiB |

打開本身是 3 ms。不值得為它多開一條 thread。

**播放**（`python3 scripts/bench.py video --files …`，headless，各播一次；CPU 是所有 process 佔一個核心的多少）

| 影片 | 顯示卡解 | `--on-cpu` |
| --- | ---: | ---: |
| VP9 1080p 60 fps，20 秒 | 9% | 44% |
| VP9 4K 60 fps，10 秒 | 10% | 104% |

四次都是每一張都有人看到，沒有停住。

**在顯示卡上**（VP9；一次一個，核心的紀錄裡沒有顯示卡出錯）

- `by_the_gpu.rs` 的七個，和 `accelerated_video`：都過。`accelerated_video` 的 H.264 換成 CPU，結果也一樣。
- `python3 scripts/test.py players --gpu-decode`：21 種都過，WebM 的 2 種由顯示卡解，其他是 H.264，換成 CPU。

**改到的 crate 的測試**：`viz` 319 個、`viz_platform` 61 個、`protocol` 8 個和 26 個、`browser` 383 個和 519 個、`shell` 138 個、21 個和 1178 個，都過。只有 CPU 的 Vulkan 時（CI 那樣），`viz` 和 `viz_platform` 也都過。

**mutation test**：28 條都抓到。

| 哪裡 | 條數 |
| --- | ---: |
| 擋驅動的清單、NVIDIA 不載入、沒打開時沒有解碼器、打開前後說在解碼 | 16 |
| 顯示卡還沒讀完就把畫面還給解碼器 | 1 |
| 什麼時候打開、瀏覽器說不解碼、打開時弄掉 GPU process | 7 |
| 用顯示卡跑的：別張顯示卡、驅動有的格式、Linux 有沒有接上；`LIBVA_` 的環境變數（不用顯示卡） | 4 |

載入之後才擋的太舊的 Mesa 要有那種電腦才測得到，記在 `docs/test-gaps.md`。

**補了一個以前欠的**：顯示卡還沒讀完時不把畫面還給解碼器，Linux 上現在也有測試。`viz_platform` 的 `HeldQueue` 讓 Vulkan 的 queue 停住；只能擋住下一次送出的工作，再多一次 Mesa 會讓送的那條 thread 等。

### 1b 到 1d，2026-12-26

Fedora 45，Ryzen AI 9 HX 370，Radeon 890M，Mesa 26.3.2。這台的驅動有 VP9，沒有 H.264（發行版拿掉的）。FFmpeg 用本機編的 `grempreg`（`GREMPREG_DIR`），release 發了之後再跑過一次（下面的 1a）。

**開始前**：`main` 的 CI 在 `eee6d6fd` 過了，裡面有 RFC 0265、0267、0268。每天的 CI 最近一次（2026-12-25）還沒有它們，要看下一次的。

**在顯示卡上**（VP9；一次一個，跑完核心的紀錄裡沒有顯示卡出錯）

- `by_the_gpu.rs` 的六個都過，H.264 的部分跳過。
- 另外用自己做的兩部比：1080p60 的 90 張、4K 的 30 張，和 CPU 解的每個 byte 都一樣。
- **真的 `machopo`，解碼在 sandbox 裡的 GPU process**：`shell` 的 `accelerated_video` 暫時改成 Linux 也跑（只留 VP9，進 sandbox 之前打開驅動），過了，沒有換軟體。sandbox 什麼都沒有多開。`strace` 看到被擋下的種類，和另一個載入了驅動、但是沒有解碼的 GPU process 完全一樣：`clone3`（glibc 會改用 `clone`）、改 thread 的優先順序、Mesa 的 shader 快取、一種 `DRM_IOCTL_AMDGPU_CTX`。這些改動沒有留下，第 2 段再接。
- Vulkan 的 validation layer（連同 synchronization）沒有說匯入和繪製有錯。
- 不等解完會怎樣、匯入要多久：`details.md` 的「實測紀錄」和「Mesa 關掉解碼器時忘掉還在解的畫面」。

**mutation test**：51 條。

| 哪裡 | 條數 | 結果 |
| --- | ---: | --- |
| `media_ffmpeg`：libva 的函式、驅動說的、描述符、等待、誰放掉、不讓 CPU 解 | 27 | 都抓到（1 條是卡住） |
| `viz_platform`：找顯示卡、問驅動、匯入 | 12 | 抓到 10 條。「多於一個 plane 的排法」第一次漏掉，補了測試。剩下 2 條在 `docs/test-gaps.md` |
| `viz`：用顯示卡跑的 | 12 | 抓到 10 條。「大小沒有問」第一次漏掉，補了測試。剩下 2 條是裁切和最後幾張，VP9 都用不到，等 1e 有 H.264 時再跑 |

**fuzz**：帶檢查的 FFmpeg 也編得進 VA-API。`python3 scripts/test.py media_ffmpeg fuzz --minutes 1 --side-by-side` 四個都沒有失敗。

### 1a，2026-12-26

`grempreg` 只多了編譯設定、綁定和說明，FFmpeg 的原始碼和 `machopo-v9.1-3` 一樣，所以 `soundness.md` 的「相信 FFmpeg 的」不用重看。先手動跑一次它的 CI，三個平台都過了才打 tag。編的時候用 Ubuntu 22.04 的 libva 2.14，舊的系統也有它的每個函式。

換成 `machopo-v9.1-4` 之後，在同一台電腦上：

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test -p media_ffmpeg -p viz_platform -p viz` | 都過：31、51、61、315 個 |
| `cargo test -p viz --lib -- --ignored --test-threads 1 by_the_gpu`，用顯示卡，VP9 | 六個都過 |
| `cargo test -p shell --test it renderer_sandbox` | 21 個都過 |
| `python3 scripts/test.py media_ffmpeg fuzz --minutes 1 --side-by-side`，連同用 machopo 連結的 FFmpeg 重放 | 沒有失敗 |

Windows 和 macOS 上，等整份做完再一起跑（「Windows 和 macOS 要跑的」）。

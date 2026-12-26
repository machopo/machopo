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
| 1e H.264：裝有它的驅動，跑同樣的測試 | | |
| 2 接上 `<video>`：進 sandbox 之前打開、挑顯示卡、擋驅動、換軟體；量；預設打開 | | |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 沒有的時候 | 沒有 libva、缺函式、不是顯示卡的檔案：是錯誤，`machopo` 照樣打得開 | `cargo test -p media_ffmpeg --lib libva` |
| | 沒有 PCI 位址的、找不到的顯示卡沒有解碼器 | `cargo test -p viz --lib vaapi` |
| 驅動說的 | 匯出的不是兩個 plane 的 NV12（10 bit、壓縮過、少一層）就不收，描述符都關掉 | `cargo test -p media_ffmpeg --lib vaapi` |
| | 等到沒有人在寫才算解完 | 同上，`writers_are_waited_for` |
| 誰放掉 | 驅動在最後一個解碼器和畫面都沒有之後才關 | 同上，`a_display_is_let_go_of` |
| 給 Viz 畫 | 別人寫進 dmabuf 的兩個 plane 照樣讀得到，寫三次都是新的；寫的人沒了還在；驅動沒說收的不給它 | `cargo test -p viz_platform nv12`（有顯示卡時也用它，不然用 llvmpipe） |
| 真的顯示卡 | 和 CPU 解的逐像素比、中途換大小、32 個同時解、影片說的大小太小時不解 | 手動、一次一個：`cargo test -p viz --lib -- --ignored --test-threads 1 by_the_gpu` |

## 做過的檢查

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

Windows 和 macOS 上，等整份做完再一起跑。

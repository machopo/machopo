# RFC 0267 的進度：硬體解碼，macOS 的 H.264 和 VP9

<!-- 設計理由寫在 README.md，支撐決定的量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-25

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 H.264 的解碼器：讀 SPS、呼叫 VideoToolbox、排順序、給 Viz 取樣 | ✅ | 2026-12-25 |
| 2 接上 `<video>`：sandbox、期限、預設打開；在真的 machopo 上確認；量；文件 | ✅ | 2026-12-25 |
| 3a VP9 的解碼器：讀開頭、`vpcC`、登記，和軟體解的比 | ✅ | 2026-12-25 |
| 3b VP9 接上 `<video>`，MP4 和 WebM 都有；在真的 machopo 上確認；量；文件 | ✅ | 2026-12-25 |

`machopo` 在 macOS 上播 H.264 和 VP9 的 `<video>` 預設用硬體解。三段都做完了，還沒有收尾。

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 讀 SPS | 大小、裁切（4:2:0、4:2:2、4:4:4、沒有顏色、交錯）、寬的像素、色彩、範圍、scaling list、三種寫順序的方式、VUI 的每一段；截斷的、改掉幾個 byte 的 20 萬份不 panic | `cargo test -p media_base` |
| | 「要等幾張」：19 個 level 和大小、level 1b、只有 intra 的、寫得比上限多的 | 同上 |
| | 七部樣本的大小、像素、色彩、範圍和 FFmpeg 說的一樣；「要等幾張」不比實際需要的少；重新組的 `avcC` FFmpeg 照樣解 | `cargo test -p media_ffmpeg --test it h264_parser::` |
| | `media` 改用共用的之後，收不收一部影片沒有變 | `cargo test -p media --lib h264` |
| 照顯示的順序 | 等夠了才交；同時間的照先來後到；比上一張早的報錯；中途改「要等幾張」 | `cargo test -p viz --lib video_toolbox_output_queue` |
| 哪些封包不送、什麼時候重建 | 從 open GOP 的 key 開始，前面那幾張有時間、沒有時間都不送；只有編碼的大小或範圍變了才重建，各自單獨變；換了又換回來；`avcC` 裡沒有 SPS | `cargo test -p viz --lib h264_stream` |
| | 10 bit、交錯、太小、太大（看得到的和編碼的分開）、讀不懂、SPS 互相矛盾的都說不行 | 同上 |
| 畫面給 Viz | IOSurface 的兩個 plane 經過 wgpu 畫出來：畫面在裡面的什麼位置、放大、只取一部分、讀回來、和別的畫面在同一個 frame 裡 | `cargo test -p viz --lib decoded` |
| | 別的像素格式、比 device 的上限大的不收 | `cargo test -p viz_platform --lib macos::io_surface` |
| 出錯 | 沒有回答、報錯、包被丟掉各是一種錯；不對的 `avcC` 建不起來 | `cargo test -p viz_platform --lib macos::video_toolbox` |
| 真的硬體 | 三部影片（四邊都裁、B-frame、full range）從頭，一部從 open GOP 的 key：每個像素、時間、大小、色彩都和軟體解的一樣；拿著 8 張、解碼器先關掉也是 | 手動、一次一個：`cargo test -p viz --lib -- --ignored --test-threads 1 by_the_gpu` |
| | 一條 stream 中途換三次：大小一樣換 SPS、換大小又換範圍、再換回來 | 同上 |
| | 前 7 張不顯示的照樣解；32 個同時解 | 同上 |
| | 24 個封包輪流弄壞一個，每次都報錯，不會卡住 | 手動：`cargo test -p viz --lib what_is_no_h264_is_an_error -- --ignored` |
| VP9 的開頭 | 是不是 key、顯不顯示、profile、大小、色彩、範圍；一包有好幾張；截斷的、亂的位元組不 panic | `cargo test -p media_base --lib vp9` |
| | 三部樣本的每一張，大小、色彩、範圍和 FFmpeg 說的一樣，一包剛好顯示一張 | `cargo test -p media_ffmpeg --test it vp9_parser::` |
| | `media` 改用共用的之後，收不收、顯不顯示沒有變 | `cargo test -p media --lib vp9` |
| VP9 什麼時候重建、什麼不收 | 只有大小或範圍變了才重建，各自單獨變，key 不顯示時也是；別的 profile、太小、太大、讀不懂、沒有 key、intra-only、一包顯示兩張的都說不行 | `cargo test -p viz --lib vp9_stream` |
| 真的硬體，VP9 | 兩部（有不顯示的和再放一次的；奇數寬高加 full range）從頭，一部從中間的 key；中途換大小又換範圍、再換回來；32 個同時解：每個像素、時間、大小、色彩都和軟體解的一樣 | 手動、一次一個：`cargo test -p viz --lib -- --ignored --test-threads 1 by_the_gpu` |
| | 每一包輪流弄壞、不是 key 就換大小：在那一包報錯，之前的都對，不會卡住 | 手動：`cargo test -p viz --lib is_an_error -- --ignored --test-threads 1` |
| 接上 `<video>` | 真的 `machopo`，解碼在 sandbox 裡的 GPU process，H.264 用 MP4、VP9 用 WebM：跳到 8 個位置，畫到 canvas 上的和視窗的都和軟體解的一樣，沒有悄悄換成軟體 | 手動：`cargo test -p shell --test it accelerated_video -- --ignored` |
| | 兩種格式都向 GPU process 要，說的格式是對的 | `cargo test -p renderer --lib video_decoder` |
| | 預設打開，`--disable-accelerated-video-decode` 關掉 | `cargo test -p shell --test it a_gpu_may_decode_videos` |
| sandbox | 看得到系統有哪些解碼器，看不到旁邊的 | `cargo test -p shell --test it gpu_sandbox_macos` |
| GPU 還在用時 | 還沒讀完的畫面不還給解碼器；讀回來的途中 device 沒了，不會一直等 | `cargo test -p viz --lib -- a_decoder_has_its_textures a_lost_device_isnt_waited_for` |

## 做過的檢查

2026-12-25，MacBook Air（M4，24 GB，macOS 26.7.3）。

### 第 1 段

**測試**（最後的程式）

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 10,277 個通過、0 個失敗、9 個照設計跳過 |
| 跳過的裡面，真的硬體的 5 個手動跑 | 都過 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項 | 都過 |
| `viz` 拿掉只有 macOS 才編的部分再跑 clippy，像 Linux 那樣 | 過 |

**32 個同時解的記憶體**：先用 4 個、12 個試，再跑 32 個。測試的 process 最高 217、244、268 MB（640 × 368，每個留一張）；整台的可用記憶體沒有變。

**第一個解碼器要多久**：一般的資料夾裡 45 到 58 ms，和原型一樣。從 `target/debug/deps` 跑測試時是 0.7 秒：系統會看執行檔所在的資料夾，那裡有 15.8 萬個檔案。`machopo` 不受影響。

**關掉還在解的 session**：macOS 26.7.3 會等手上的解完，畫面都拿得到（1080p 和 4K，各 1、4、12 張）。文件沒有這樣寫，所以沒解完的畫面自己拿著 session，不靠這件事。

**找到的問題**

- 拿來比的 FFmpeg 不全對：影片沒寫色彩的矩陣、下一段寫了的，FFmpeg 交出前一段最後幾張時會填下一段的。測試改成每一段各自用軟體解，再接起來比。
- `media` 改用共用的 `Samples` 時，沒有顏色的影片（FFmpeg 解得出來）一度變成不收，`media` 原本的測試抓到，已改回。GPU 還是只收 4:2:0。

**mutation test**（`mutations-1a.toml` 59 條、`mutations-1b.toml` 41 條）：

- 讀 SPS 的 59 條全部抓到。第一次有一條沒抓到（不是 baseline 的 profile 也當成有 level 1b），補了測試。
- 解碼器的 41 條抓到 39 條，其中一條（等不到時一直等）是卡住。第一次有四條沒抓到：編碼的大小、看得到的大小、只變大小、只變範圍。原本的樣本兩件事一起變，看不出是哪一個，改用自己寫的 SPS 各自測。另一條沒抓到的是重建時先把手上的畫面交出來：不交也會照順序來，只是晚幾包，所以拿掉了那一行。
- 沒抓到的 2 條是等價的，寫在 `docs/test-gaps.md`：沒解完的畫面拿著 session；先看錯誤的號碼再看有沒有畫面。

**沒有試的**：Windows 上重跑改成共用的那幾個測試（`by_the_gpu.rs` 現在兩個平台共用，封包的時間改成照顯示的順序，多了兩個測試）；Intel 的 Mac、兩張顯示卡的 Mac。

### 第 2 段

**測試**（最後的程式）

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 10,279 個通過、0 個失敗、10 個照設計跳過 |
| 跳過的裡面，真的硬體的 6 個手動跑 | 都過 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項 | 都過 |
| `viz` 拿掉只有 macOS 才編的部分再跑 clippy，像 Linux 那樣 | 過 |

**在真的 `machopo` 上確認**（硬體和 `--disable-accelerated-video-decode` 各開一次）

| 做了什麼 | 結果 |
| --- | --- |
| 10 部 `is_for_gpu` 的影片各跳 8 個位置，畫到 canvas 上比：四邊都裁、full range、open GOP、SPS 和 PPS 在封包裡、一張好幾個 slice、寬 608、1080p | 每個像素都一樣 |
| 交錯的 | 解碼器說不行，換軟體，畫面一樣 |
| 中途從 1280 × 720 換成 640 × 480、再換成 full range、再換回來 | 硬體的每一段都對；軟體的有幾張錯（下面） |
| 真的視窗，兩部各停在三個位置 | 視窗的內容一樣 |
| 播到一半把替它解碼的系統 process 結束掉 | 畫面停 9 秒，換軟體，播到最後；`machopo` 沒有東西結束 |

**播放時的 CPU**（`perf` profile，插電，60 fps，視窗 10 秒、沒有視窗 12 秒，系統的 `proc_pid_rusage`；包括系統的解碼 process，不包括 WindowServer）

| 影片 | 怎麼解 | 一張的指令數 | CPU 的耗電 | 一個核心的 |
| --- | --- | ---: | ---: | ---: |
| 1080p，視窗 | 硬體 | 5.3 M | 22 mW | 24% |
| | 軟體 | 76.7 M | 1,830 mW | 57% |
| 4K，視窗 | 硬體 | 6.9 M | 22 mW | 27% |
| | 軟體 | 115.8 M | 2,303 mW | 79% |
| 1080p，沒有視窗 | 硬體 | 3.7 M | 15 mW | 18% |
| | 軟體 | 75.3 M | 2,138 mW | 49% |
| 4K，沒有視窗 | 硬體 | 5.4 M | 21 mW | 21% |
| | 軟體 | 115.1 M | 2,626 mW | 60% |

- 「一個核心的」不能直接比：硬體解時 CPU 沒事做，跑在約 1.2 GHz，軟體解時約 3.5 GHz 以上。指令數和耗電才看得出差多少。
- 耗電只算 CPU 的，不算解碼的硬體和 GPU。
- 掉的張數：視窗的都是 0。沒有視窗的 4K 硬體有一次掉 4 張，重跑三次都是 0。

**找到的問題**

- **檔案的時間和影片自己寫的順序不一致時，硬體解的會前後顛倒**：試的那一部是把有 B-frame 的 `.h264` 直接裝進 MP4，每一包的時間就是解碼的順序。軟體照影片寫的排，是對的。這是第 1 條決定時就知道的代價（順序靠檔案的時間），寫進 `docs/limitations.md`。
- **軟體解碼的顏色**（不是這份造成的，沒有改）：影片中途從 full range 換到沒寫範圍的一段，再往回跳，FFmpeg 會把前面沒寫的也當成 full range，顏色偏淡。
- 新的測試把整個 process 共用的 device 弄丟，結束時沒有換掉，下一個測試有時畫在壞掉的 device 上。改成照旁邊的測試收尾，重複 100 次都過。

**mutation test**（`mutations-2.toml`）：6 條全部抓到。第一次漏了「讀回來時不問 device 在不在」：Metal 約 7 秒後自己取消等太久的工作，所以拿掉檢查也只是變慢。測試改成也看那時 GPU 是不是還停著。

**沒有試的**：Windows 上重跑 `accelerated_video`（兩個平台共用）；影片在別的 app 也在用硬體解碼時。

### 第 3 段：VP9 的解碼器（3a）

**測試**（3a 最後的程式）

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test -p media_base -p media -p media_ffmpeg -p viz_platform -p viz` | 932 個通過、0 個失敗、7 個照設計跳過 |
| 跳過的 7 個（真的硬體）手動跑 | 都過 |
| `cargo test -p shell -p browser --test it -- video`，和手動的 `accelerated_video` | 都過 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項 | 都過 |
| `viz` 拿掉只有 macOS 才編的部分再跑 clippy，像 Linux 那樣 | 過 |

**mutation test**（`mutations-3.toml`）：32 條抓到 31 條。

- 第一次漏了「不看 superframe 的記號」，補了測試。
- 沒抓到的是等價的，寫在 `docs/test-gaps.md`：一律跟系統說 VP9 是 video range。`vpcC` 和要的輸出格式說的一樣時，系統不換算。

**新的樣本**：`vp9_hidden`、`vp9_full_range`，都夠大、硬體會收，`make.py` 做的。不是 key 就換大小的沒有存檔：`ffmpeg` 做不出來，測試把 `vp9_hidden` 的一張改成矮 8 個像素，軟體解得了，硬體要報錯。

**沒有試的**：intra-only 的畫面；沒有 VP9 硬體的 Mac；Windows 上 `by_the_gpu.rs` 改過之後能不能編（那裡的 VP9 由 RFC 0268 加）。

### 第 3 段：VP9 接上 `<video>`（3b）

先 rebase 到有 RFC 0268 第 1 段的 `main`：建解碼器的訊息和測試用的解碼器都用那一份的，這份自己加的拿掉。

**測試**（最後的程式）

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 10,293 個通過、0 個失敗、12 個照設計跳過 |
| 跳過的裡面，真的硬體的 8 個手動跑 | 都過 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項 | 都過 |
| `viz` 拿掉只有 macOS 才編的部分再跑 clippy，像 Linux 那樣 | 過 |

**在真的 `machopo` 上確認**（硬體和 `--disable-accelerated-video-decode` 各開一次，沒有視窗）

| 做了什麼 | 結果 |
| --- | --- |
| 10 個檔案各跳 8 個位置，畫到 canvas 上比：有不顯示的和再放一次的、full range、奇數寬高（MP4 和 WebM 都試），1080p（MP4），不顯示的那幾張單獨一包（WebM，兩部） | 每個像素都一樣，都沒有換軟體 |
| 在 key 換大小，變小和變大各一部（WebM） | 每個像素都一樣，沒有換軟體；從頭播到最後，張數對，一張都沒掉 |
| 真的視窗，三部各停在三個位置 | 視窗的內容一樣，都沒有換軟體 |
| 人看真的視窗：1080p 60 fps、每秒閃一次白方塊同時嗶一聲的，拖曳、全螢幕、拉視窗大小；另一部在 key 換大小 | 順，聲音對得上，沒有黑掉、閃或停；紀錄裡沒有換軟體 |
| 不是 key 就換大小，三部 | 從那一張換軟體，每個像素都一樣；從頭播到最後，張數對，一張都沒掉 |
| 播到一半把替它解碼的系統 process 結束掉 | 畫面停 9 秒，換軟體，接著播 |

**播放時的 CPU**（`perf` profile，60 fps，算法和第 2 段一樣；視窗的 10 秒、用電池，沒有視窗的 12 秒、插電）

| 影片 | 怎麼解 | 一張的指令數 | CPU 的耗電 | 一個核心的 |
| --- | --- | ---: | ---: | ---: |
| 1080p，視窗 | 硬體 | 5.3 M | 20 mW | 27% |
| | 軟體 | 52.7 M | 928 mW | 49% |
| 4K，視窗 | 硬體 | 7.1 M | 24 mW | 31% |
| | 軟體 | 111.7 M | 2,921 mW | 79% |
| 1080p，沒有視窗 | 硬體 | 3.6 M | 13 mW | 15% |
| | 軟體 | 50.9 M | 1,111 mW | 42% |
| 4K，沒有視窗 | 硬體 | 5.6 M | 26 mW | 18% |
| | 軟體 | 109.0 M | 2,900 mW | 70% |

視窗的都沒有掉張。

**看過、沒有問題的**：量沒有視窗的時候，硬體的每次都掉一張。掉的地方是把影片接成兩遍的接縫，那裡的時間比前一張該有的早 1 ms。H.264 用同樣的時間也掉，沒有接縫的檔案不掉。影片和螢幕一樣是 60 fps，量到硬體播的時候每一張該出現的時刻離螢幕更新不到 1 ms，軟體的約 4 ms：早 1 ms 時前者會跨過去、後者不會【推論】。

**mutation test**（`mutations-3.toml` 加了 renderer 的 2 條，全部重跑）：34 條抓到 33 條，沒抓到的是 3a 說的那條等價的。

**沒有試的**：Windows 上播 VP9 時先問一次、再換軟體。

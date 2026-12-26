# RFC 0268 的進度：Windows 的 VP9 硬體解碼

<!-- 設計理由寫在 README.md，支撐決定的查證和量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-25
完成日期：2026-12-26（Windows 11，Radeon RX 7900 XTX；別的顯示卡沒有試過，見「沒有試的」）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 訊息說得出格式：`Create` 帶格式，工廠和擋驅動的清單照格式回答 | ✅ | 2026-12-25 |
| 2 接上 VP9：fork 的 release、中途換大小、解碼器收下 VP9、走完整條路的測試、在顯示卡上試 | ✅ | 2026-12-26 |

renderer 開始送 VP9、VP9 的兩部樣本和 `Track` 是 RFC 0267 的第 3 段做的，這裡接著用。

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 訊息 | 兩種格式的 `Create` 都送得過去，不認得的格式收不進來 | `cargo test -p protocol --test it boundary::` |
| | renderer 說的是那部影片的格式；解碼器只聽自己那條通道的 GPU process | `cargo test -p renderer --lib video_decoder` |
| 哪些顯示卡 | 顯示卡只對一種格式會出錯時，另一種照樣用；上限數的是兩種格式的解碼器 | `cargo test -p viz --lib video_decoders` |
| | Intel 的四條，每個範圍的兩端和外面一個；別家同樣的編號不算；H.264 會出錯的，VP9 也不用 | `cargo test -p viz --lib gpu_driver` |
| 中途換大小 | VP9 的第二種大小驅動聽不到，奇數的大小可以，H.264 換幾次都可以；換了之後，那個解碼器什麼都不再做，新的從同一包接得下去 | `cargo test -p media_ffmpeg --lib d3d12` |
| | 之前的幾張先交出去，建新的，同一包只再送一次，又不行就 `Lost`；已經沒有人要的不建 | `cargo test -p viz --lib video_decoders` |
| 整條路，不用顯示卡 | 真的網頁、renderer 和 GPU process，H.264 用 MP4、VP9 用 WebM：GPU process 解的（假的解碼器），看到的和 renderer 自己解的一樣；中途 GPU process 沒了，換成自己解；GPU process 沒有 VP9 的解碼器時只問一次，之後都自己解 | `cargo test -p browser --test it a_video_looks_the_same_whichever_process_decodes_it` |
| | 測試用的解碼器兩種格式都解得出來 | `cargo test -p viz --lib test_decoder` |
| 真的顯示卡 | 從頭、從中間的 key frame、奇數寬高加 full range、在 key frame 換大小又換範圍、32 個同時解：每個像素、時間、大小、色彩都和 CPU 解的一樣；不是 key frame 就換大小時報錯，不給錯的畫面，之後同一個 device 照樣解 | 手動、一次一個：`cargo test -p viz --lib -- --ignored --test-threads 1 by_the_gpu` |
| | 真的 `machopo`，解碼在 sandbox 裡的 GPU process：跳到 8 個位置，畫到 canvas 上的和視窗的都和軟體解的一樣，沒有悄悄換成軟體 | 手動：`cargo test -p shell --test it accelerated_video -- --ignored` |

## 做過的檢查

2026-12-25 到 2026-12-26，Windows 11，i9-13900K、RX 7900 XTX（驅動 32.0.32031.5009）。

**測試**（最後的程式，接在 `fac518bb` 上）

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` 的每個執行檔，三個同時（兩個 proc macro 的 crate 和 doc test 另外用 cargo 跑） | 10,390 個通過、0 個失敗、11 個照設計跳過；另外的 38 個通過 |
| 跳過的裡面，用顯示卡解碼的 6 個手動跑 | 都過（「在顯示卡上」） |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 都過 |
| macOS arm64 和 Linux x86-64 的型別，在 Windows 上查的（`cargo clippy --target`；`viz`，連測試；第 1 段也查了 `protocol`） | 都過。`renderer`、`browser`、`shell` 要那個平台的編譯器，沒有查 |
| `python3 scripts/test.py boundary`，再 `--explore 20`（第 1 段；第 2 段沒有動到它看的東西） | 84 個情境和 20 個新的 seed 都和預期一樣 |
| `python3 scripts/test.py browser fuzz --side-by-side`，五個各 5 分鐘，兩段各一次 | 第 1 段沒有失敗。第 2 段 `gpu_to_renderer` 找到一個問題（「找到的問題」），修好之後那一個再跑 10 分鐘，204,291 次沒有失敗；另外四個沒有失敗，31,027 到 147,383 次 |
| macOS（26.7.3，M4，2026-12-26，`5c1a7f76`） | 都過，沒有要改的。`cargo test --workspace` 10,502 個通過、12 個照設計跳過；手動跑的：`viz` 用顯示卡解碼的 7 個（`by_the_gpu` 4 個、`is_an_error` 3 個）、`shell` 的 `accelerated_video`（H.264 和 VP9）；`test.py media_ffmpeg fuzz` 連結 `machopo-v9.1-3`，四個各 5 分鐘：h264 607,928 次、vp9 495,032 次、aac 311,984 次、opus 1,023,116 次，沒有失敗 |
| `python3 scripts/test.py media_ffmpeg fuzz --minutes 5 --side-by-side`，連結 `machopo-v9.1-3` | 沒有失敗：h264 150,261 次、vp9 447,705 次、aac 70,315 次、opus 210,250 次。Windows 上的 FFmpeg 不帶檢查，只看得到當掉 |
| 走完整條路的測試，單獨跑 20 次 | 都過 |

**在顯示卡上**（使用者同意之後才跑，一次一個，沒有別的程式在用影片引擎；跑完系統的紀錄裡沒有顯示卡出錯）

- **只有解碼器**：`by_the_gpu.rs` 的五個都過，H.264 和 VP9 都有。
- **真的 `machopo`**（headless）：`accelerated_video` 過。另外播兩部自己做的，每個位置和播完的截圖都和 CPU 解的一樣：
  - 1280×720、640×360、852×480、1280×720 各 2 秒，在 key 換：顯示卡從頭解到尾，沒有換軟體，一張都沒少。
  - `moving.webm` 的第 3 包改成矮 8 個像素、不是 key：GPU process 說那一包是壞的，renderer 換軟體，一張都沒少。
- **播放時的 CPU**：`python3 scripts/bench.py video`（`perf`），`ffmpeg` 的 `testsrc2`，每秒 60 張、15 秒，1080p 約 8.5 Mbps、4K 約 28 Mbps。各 3 次，取中間的一次，括號裡是最多的一次。「出現」是 900 張裡 Viz 畫出來的，「停住」是一張停得比該停的久一半以上的次數；CPU 以一個核心計，是所有 process 的。

  | 影片 | 誰解 | 視窗裡：出現 | 停住 | CPU | headless：出現 | 停住 | CPU |
  | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
  | 1080p60 | 顯示卡 | 899 | 0（1） | 17% | 899 | 98（103） | 16% |
  | 1080p60 | CPU | 899 | 0（1） | 42% | 898 | 37（42） | 43% |
  | 4K60 | 顯示卡 | 899 | 0（1） | 22% | 898 | 66（71） | 16% |
  | 4K60 | CPU | 898 | 1（1） | 78% | 900 | 19（32） | 74% |

  headless 停住的比較多，最久 35.1 ms，沒有少掉畫面；H.264 也這樣（RFC 0265 的 `progress.md`）。
- **顯示卡的記憶體**：同一段內容在視窗裡播一次，看 `machopo` 所有 process 合起來最多用多少（Windows 的 `GPU Process Memory`）：1080p 是 VP9 266 MiB、H.264 283 MiB，4K 是 409 和 520 MiB。

**第 2 段做好之前的樣子也試過**：renderer 已經會要 VP9、`D3d12VideoDecoders` 還不收時（`88e29afe`），真的 `machopo` 播 `moving.webm`，GPU process 說一次不行，renderer 換軟體，8 個位置畫到 canvas 上的和視窗的都和只用軟體解的一樣。還沒有硬體解碼的 Linux 走的就是這條路。

**找到的問題**

- **畫面還到斷掉的通道**（RFC 0265 的程式，和 VP9 無關，`gpu_to_renderer` 的 fuzzer 找到）：GPU process 換了一個之後，新的那個說「某個解碼器有一張畫面」，而那個解碼器是上一個 GPU process 的，renderer 還留著。renderer 照編號找到它，把畫面照它自己的通道還，那條已經斷了，新的 GPU process 就收不回那一張。解碼器的編號不重用，所以只有被攻破或寫錯的 GPU process 會這樣說，少的也是它自己的畫面。現在 renderer 先看那句話是從哪條通道來的（`GpuVideoDecoders::received`）。fuzzer 在 Windows 上當掉時沒有留下輸入，同樣的幾步寫成了測試：`a_video_is_played_whatever_its_decoder_says` 和 renderer 的 `decoders_go_with_their_gpu_process`。
- **`a_stream_goes_on_as_another` 在 Windows 上預期的不對**，在 H.264 的那一半。它是 RFC 0267 加的，預期的是每一段各自用 CPU 解。一段沒寫色彩時，FFmpeg 會說成前一段的，還沒交出來的最後幾張會說成後一段的，而 Windows 的顯示卡解碼也由 FFmpeg 讀封包，所以說的一樣。CPU 解整串也是這樣，像素沒有不同。測試在 Windows 上改成和 CPU 解整串的比；看得到的影響寫在 `docs/limitations.md`，沒有改。

**mutation test**

兩段的清單是 27 條和 24 條，都抓到。清單在這兩段的 commit 裡。

| 弄壞的 | 條數 |
| --- | ---: |
| 第 1 段：擋驅動的清單，每個範圍的兩端各少一個、各多一個，換成別家的卡，VP9 和 H.264 的清單互相拿錯；工廠和上限不看格式；測試用的解碼器把 VP9 當成 H.264；renderer 說錯格式 | 27 |
| 第 2 段：`get_format` 第幾次問、哪一種格式；換大小之後那個解碼器還做事；換大小時不交出之前的、不建新的、一直再送；`D3d12VideoDecoders` 說錯格式、不說是換了大小；renderer 不要 VP9 或說成 H.264；解碼器聽下一個 GPU process 的 | 24 |

第一次漏了 1 條：換大小之後 `send` 不擋。補上「把前面的畫面再放一次」的封包，它不說大小，FFmpeg 不會再問。

**不穩定的測試**：`shell` 的 `script::child_frames_go_in_the_tree_order_of_their_iframes`，得到空的記錄。它要了三個 `requestAnimationFrame` 之後，100 ms 就交出記錄，電腦忙的時候那個 frame 還沒有畫。單獨跑 30 次都過；64 份同時各跑 6 次，384 次有 221 次失敗，其中 219 次是一樣的空記錄，2 次是等不到結果。和這份無關，`main` 上就是這樣，沒有改：要改成三個都記下了才交。

**沒有試的**

- NVIDIA 和 Intel 的顯示卡：正式發布前各試一次（RFC 0265 第 15 條）。
- 顯示卡解碼時弄壞每一個封包（macOS 的有試）：驅動可能因此出錯，整台電腦的影片要重開機才會好。
- 看的人：視窗裡只量了出現的張數和停住的次數，沒有請人看順不順。

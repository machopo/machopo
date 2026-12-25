# RFC 0268 的進度：Windows 的 VP9 硬體解碼

<!-- 設計理由寫在 README.md，支撐決定的查證和量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-25

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 訊息說得出格式：`Create` 帶格式，工廠和擋驅動的清單照格式回答 | ✅ | 2026-12-25 |
| 2 接上 VP9：fork 的 release、中途換大小、renderer 開始送、樣本、在顯示卡上試、收尾 | 🚧 | |

第 2 段做好的：FFmpeg 換成 `grempreg` 的 `machopo-v9.1-3`（2026-12-25 發布）、中途換大小、`D3d12VideoDecoders` 收下 VP9、走完整條路的測試、在顯示卡上試。還沒做的：收尾。renderer 開始送 VP9、VP9 的兩部樣本和 `Track` 是 RFC 0267 的第 3 段做的，等它進了 `main`（`88e29afe`）才接著做。

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 兩種格式的 `Create` 都送得過去，不認得的格式收不進來 | `cargo test -p protocol --test it boundary::` |
| renderer 說的是那部影片的格式；VP9 還不試 | `cargo test -p renderer --lib video_decoder` |
| 顯示卡只對一種格式會出錯時，另一種照樣用；上限數的是兩種格式的解碼器 | `cargo test -p viz --lib video_decoders` |
| Intel 的四條，每個範圍的兩端和外面一個；別家同樣的編號不算；H.264 會出錯的，VP9 也不用 | `cargo test -p viz --lib gpu_driver` |
| macOS 真的解碼器還不收 VP9 | macOS 上 `cargo test -p viz --lib video_toolbox_video_decoder` |
| VP9 的第二種大小驅動聽不到，奇數的大小可以，H.264 換幾次都可以；換了之後，那個解碼器什麼都不再做，新的從同一包接得下去 | `cargo test -p media_ffmpeg --lib d3d12` |
| 換大小時：之前的幾張先交出去，建新的，同一包只再送一次，又不行就 `Lost`；已經沒有人要的不建 | `cargo test -p viz --lib video_decoders` |
| 測試用的解碼器兩種格式都解得出來 | `cargo test -p viz --lib test_decoder` |
| 真的網頁、renderer 和 GPU process，H.264 用 MP4、VP9 用 WebM：GPU process 解的（假的解碼器），看到的和 renderer 自己解的一樣；中途 GPU process 沒了，換成自己解；GPU process 沒有 VP9 的解碼器時只問一次，之後都自己解 | `cargo test -p browser --test it a_video_looks_the_same_whichever_process_decodes_it` |
| 真的顯示卡，VP9：從頭、從中間的 key frame、奇數寬高加 full range、在 key frame 換大小又換範圍、32 個同時解：每個像素、時間、大小、色彩都和 CPU 解的一樣；不是 key frame 就換大小時報錯，不給錯的畫面，之後同一個 device 照樣解 | 手動、一次一個：`cargo test -p viz --lib -- --ignored --test-threads 1 by_the_gpu` |
| 真的 `machopo`，解碼在 sandbox 裡的 GPU process，H.264 用 MP4、VP9 用 WebM：跳到 8 個位置，畫到 canvas 上的和視窗的都和軟體解的一樣，沒有悄悄換成軟體 | 手動：`cargo test -p shell --test it accelerated_video -- --ignored` |

## 做過的檢查

### 第 1 段（2026-12-25，Windows 11）

都沒有用顯示卡解碼：播放的行為沒有變，VP9 還到不了解碼器。做到一半時 RFC 0267 的第 1、2 段進了 `main`，接到 `6bc29bbd` 上之後，它的 `VideoToolboxDecoders` 也照格式回答（VP9 先說不收），測試再全部跑一次。

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` 的每個執行檔，三個同時（兩個 proc macro 的 crate 和 doc test 另外用 cargo 跑） | 10,236 個通過、0 個失敗、10 個照設計跳過；另外的 38 個通過。接到新的 `main` 之前的那次有 1 個失敗（「不穩定的測試」） |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 都過 |
| macOS arm64 和 Linux x86-64 的型別，在 Windows 上查的（`cargo clippy --target`；`protocol`、`viz`，連測試） | 都過；`renderer`、`browser`、`shell` 要那個平台的編譯器，沒有查。macOS 的 `there_are_no_decoders_of_vp9` 只編過，沒有跑過 |
| `python3 scripts/test.py browser fuzz --side-by-side`，五個各 5 分鐘 | 沒有失敗：`renderer_message` 86,787 次、`compromised_renderer` 31,333 次、`gpu_message` 137,532 次、`renderer_to_gpu` 154,287 次、`gpu_to_renderer` 100,096 次 |
| `python3 scripts/test.py boundary`，再 `--explore 20` | 84 個情境和 20 個新的 seed 都和預期一樣（接到新的 `main` 之前；fuzz 也是） |
| `python3 scripts/test.py mutate rfcs/0268-vp9-hardware-decoding-windows/mutations-1.toml` | 27 條都抓到；接到新的 `main` 之後，`viz` 裡解碼器的 4 條再跑一次，也都抓到 |

**mutation test 弄壞的**：清單的四條，每個範圍的兩端各少一個、各多一個，換成別家的卡也算；VP9 的清單拿去擋 H.264、整份不算、或 H.264 的清單對 VP9 不算（`gpu_driver_bug_list` 的兩個表）；真的解碼器問清單時一律說 H.264、收下 VP9（`d3d12_video_decoder`）；`Create` 說 VP9 卻照 H.264 問還有沒有位子（`a_driver_may_go_wrong_with_one_codec_alone`）；測試用的解碼器把 VP9 當成 H.264（`tracks_of_either_codec_are_decoded`）；renderer 送的一律是 H.264、`<video>` 的 H.264 說成 VP9、VP9 也去試（renderer 的 `video_decoder` 的測試）。

**不穩定的測試**：`shell` 的 `script::child_frames_go_in_the_tree_order_of_their_iframes`，得到空的記錄。它要了三個 `requestAnimationFrame` 之後，100 ms 就交出記錄，電腦忙的時候那個 frame 還沒有畫。單獨跑 30 次都過；64 份同時各跑 6 次，384 次有 221 次失敗，其中 219 次是一樣的空記錄，2 次是等不到結果。和這一段無關，`main` 上就是這樣，沒有改：要改成三個都記下了才交。

### 第 2 段（2026-12-25 到 2026-12-26，Windows 11，還沒收尾）

「在顯示卡上試的」以外，都沒有用顯示卡解碼。

**接上之前先試 `main`**（`88e29afe` 原樣）：RFC 0267 改過的 `by_the_gpu.rs` 和 `accelerated_video.rs` 在 Windows 上編得過。那時 renderer 已經會要 VP9，`D3d12VideoDecoders` 還不收：真的 `machopo` 播 `moving.webm`，GPU process 說一次不行，renderer 換軟體；跳到 8 個位置，畫到 canvas 上的和視窗的都和 `--disable-accelerated-video-decode` 的一樣。

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` 的每個執行檔，三個同時（兩個 proc macro 的 crate 和 doc test 另外用 cargo 跑） | 10,253 個通過、0 個失敗、11 個照設計跳過；另外的 38 個通過。RFC 0266 的第 1 段進了 `main`，接到 `fac518bb` 上之後再跑一次：10,390 個通過、0 個失敗、11 個照設計跳過 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 都過 |
| macOS arm64 和 Linux x86-64 的型別，在 Windows 上查的（`viz`，連測試） | 都過。macOS 的 `video_toolbox_video_decoder.rs` 和 `by_the_gpu.rs` 的測試改過（做壞封包的那個函式搬到 `test_decoder`、換大小時重建），在 macOS 上還沒有跑過 |
| 新的走完整條路的測試，單獨跑 20 次 | 都過 |
| `python3 scripts/test.py media_ffmpeg fuzz --minutes 5 --side-by-side`，連結 `machopo-v9.1-3` | 沒有失敗：h264 150,261 次、vp9 447,705 次、aac 70,315 次、opus 210,250 次。Windows 上的 FFmpeg 不帶檢查，只看得到當掉 |
| `python3 scripts/test.py browser fuzz --minutes 5 --side-by-side` | `gpu_to_renderer` 找到一個問題（下面），修好之後那一個再跑 10 分鐘，204,291 次沒有失敗。另外四個沒有失敗：`renderer_message` 89,475 次、`compromised_renderer` 31,027 次、`gpu_message` 144,201 次、`renderer_to_gpu` 147,383 次 |
| `python3 scripts/test.py mutate rfcs/0268-vp9-hardware-decoding-windows/mutations-2.toml` | 24 條都抓到（最後一條是上面那個問題的，單獨跑）。第一次漏了 1 條（換大小之後 `send` 不擋）：補上「把前面的畫面再放一次」的封包，它不說大小，FFmpeg 不會再問 |

**fuzzer 找到的**：GPU process 換了一個之後，新的那個說「某個解碼器有一張畫面」，而那個解碼器是上一個 GPU process 的，renderer 還留著。renderer 照編號找到它，把畫面照它自己的通道還，那條已經斷了，新的 GPU process 就收不回那一張。解碼器的編號不重用，守規矩的 GPU process 不會說別人的編號，所以只有被攻破或寫錯的才會碰到，少的也是它自己的畫面。RFC 0265 做硬體解碼時就是這樣，和 VP9 無關。現在 renderer 先看那句話是從哪條通道來的（`GpuVideoDecoders::received`）。fuzzer 在 Windows 上當掉時沒有留下輸入，所以同樣的幾步寫成測試：`a_video_is_played_whatever_its_decoder_says` 和 renderer 的 `decoders_go_with_their_gpu_process`。

**在顯示卡上試的**（2026-12-26，RX 7900 XTX，驅動 32.0.32031.5009；使用者同意之後才跑，一次一個，沒有別的程式在用影片引擎；跑完系統的紀錄裡沒有顯示卡出錯）

- **只有解碼器**（`by_the_gpu.rs` 的五個）：都過。H.264 和 VP9 每一張由 Viz 畫出來的每個 byte、時間、大小、色彩都和 CPU 解的一樣：從頭、從中間的 key、奇數寬高加 full range、留著 8 張、在 key 換大小又換範圍、32 個同時解。不是 key 就換大小的：前兩張對，那一包說錯，之後同一個 device 解完整部還是對的。
- 其中一個（`a_stream_goes_on_as_another`）第一次沒過，錯的是測試，在 H.264 的那一半。它是 RFC 0267 加的，沒有在 Windows 上跑過；預期的是每一段各自用 CPU 解。一段沒寫色彩時，FFmpeg 會說成前一段的，還沒交出來的最後幾張會說成後一段的，而 Windows 的顯示卡解碼也由 FFmpeg 讀封包，所以說的一樣。CPU 解整串也是這樣，像素沒有不同。測試在 Windows 上改成和 CPU 解整串的比。看得到的影響寫在 `docs/limitations.md`。
- **真的 `machopo`**（headless，GPU process 在 sandbox 裡）：`accelerated_video` 過。另外播兩部自己做的，每個位置和播完的截圖都和 CPU 解的一樣：
  - 1280×720、640×360、852×480、1280×720 各 2 秒，在 key 換：顯示卡從頭解到尾，沒有換軟體，一張都沒少。
  - `moving.webm` 的第 3 包改成矮 8 個像素、不是 key：GPU process 說那一包是壞的，renderer 換軟體，一張都沒少。
- **播放時的 CPU**：`python3 scripts/bench.py video`（`perf`），`ffmpeg` 的 `testsrc2`，每秒 60 張、15 秒，1080p 約 8.5 Mbps、4K 約 28 Mbps。各 3 次，取中間的一次，括號裡是最多的一次。「停住」是一張停得比該停的久一半以上的次數；CPU 以一個核心計，是所有 process 的。

  | 影片 | 誰解 | 視窗裡：出現 | 停住 | CPU | headless：出現 | 停住 | CPU |
  | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
  | 1080p60 | 顯示卡 | 899 | 0（1） | 17% | 899 | 98（103） | 16% |
  | 1080p60 | CPU | 899 | 0（1） | 42% | 898 | 37（42） | 43% |
  | 4K60 | 顯示卡 | 899 | 0（1） | 22% | 898 | 66（71） | 16% |
  | 4K60 | CPU | 898 | 1（1） | 78% | 900 | 19（32） | 74% |

  headless 停住的比較多，最久 35.1 ms，沒有少掉畫面；H.264 也這樣（RFC 0265 的 `progress.md`）。
- **顯示卡的記憶體**：同一段內容在視窗裡播一次，看 `machopo` 所有 process 合起來最多用多少（Windows 的 `GPU Process Memory`）：1080p 是 VP9 266 MiB、H.264 283 MiB，4K 是 409 和 520 MiB。

`mutations-1.toml` 的「d3d12: there are decoders of VP9」這一段做完就不成立了：VP9 現在收，`mutations-2.toml` 反過來弄壞它。

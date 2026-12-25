# RFC 0265 的進度：硬體解碼，共用的部分和 Windows 的 H.264

<!-- 設計理由寫在 README.md，支撐決定的量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-24
完成日期：2026-12-25（Windows 11；macOS 和 Linux 上要驗證的延後了，見「沒有試的」）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 Viz 收得下已經在 GPU 上的畫面：取樣 NV12、把 D3D12 的 texture 包成 wgpu 的、讀完才還、`CreateDecodedImage` | ✅ | 2026-12-24 |
| 2 解碼器放進 GPU process：訊息和上限、一個一條 thread、renderer 那一側、擋驅動的清單、`grempreg` 的 `machopo-v9.1-2`、真的解碼器 | ✅ | 2026-12-25 |
| 3 接上 `<video>`：先試硬體、不行換軟體、讀一張回來給 `drawImage`、在顯示卡上播、預設打開 | ✅ | 2026-12-25 |

## 驗收

除了標明在顯示卡上的，解碼器都是假的：FFmpeg 在 CPU 上解，把畫面寫進和 D3D12 的解碼器一樣的 texture（`viz` 的 `test_decoder`），其他都是真的。測上限和出錯時換成更假的，照封包裡寫的做（交幾張、等著不回來、失敗、弄掉 device）。

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| Viz 取樣解碼器的畫面 | 兩種 texture（Y 和 UV 各一張；Windows 的一張 NV12）：畫面在 texture 裡的什麼位置、左上角和長寬是奇數、放大、只取一部分，和 CPU 算的比，每個 channel 差 2 以內（內插的 4）；四種色彩 | `cargo test -p viz --lib wgpu_renderer::drawing_tests::video`、`cargo test -p viz --lib video::` |
| | 圓角、`opacity`、旋轉、縮放、`filter`、嵌在別的 surface 裡，和同樣顏色的 tile 一樣；同一個 frame 裡有上傳的也有解碼器的 | 同上 |
| | 包 D3D12 的 texture：每個樣本都一樣，寫上新的再讀也是；不能取樣的、別的 device 的都不收；真的顯示卡和 WARP 都跑 | `cargo test -p viz_platform --lib nv12` |
| | GPU 讀完才還，之後什麼都不畫也會還；正在顯示的不還；沒畫過的馬上還；device 沒了時全部都還 | `cargo test -p viz --lib decoded`、`cargo test -p viz --lib thread::tests::the_gpu_is_looked_at` |
| | renderer 只拿得到自己的解碼器留下的，一張只能拿一次；拿不到的不是壞訊息，張數超過才是 | `cargo test -p viz --lib -- display:: thread::`、`cargo test -p compositor --lib shared_image::`、`cargo test -p browser --test it gpu_process::` |
| GPU process 裡的解碼器 | 時間跟著封包；滿 8 張時等；清空之後什麼舊的都不來；沒有了之後交出留著的；不行了只說一次；Browser 知道有沒有在解 | `cargo test -p viz --lib video_decoders` |
| | 等一張時下一張已經交給顯示卡，不會有第三張；沒有下一包就馬上等；一包的畫面都給了才說它做完了；清空、關掉時還在解的丟掉，出錯時之前的照樣給 | 同上，和 `cargo test -p media_ffmpeg --lib d3d12::` |
| | 32 個、清單說的 1 個和 0 個；驅動 5 秒沒回來時不收新的；device 沒了、renderer 走了，什麼都不留；驅動弄掉 device 之後不再解 | 同上 |
| | 超過 4 包或 16 MiB、沒有了之後又送、同一個編號：告訴 Browser，結束那個 renderer；通道在 device 建好、進了 sandbox 之後才讀 | 同上，和 `cargo test -p viz --lib viz_main` |
| renderer 那一側 | 放不下就晚一點送；每張都還；拖曳前的不給；GPU process 換過之後，舊的解碼器和畫面都不算數；說不通的回答不會讓它卡住 | `cargo test -p renderer --lib video_decoder` |
| | 連續 10 次沒有回答才算不行，手上滿 8 張時不數；沒有人要看時，看的那條 thread 自己結束 | 同上 |
| 整條路 | 兩個 process：renderer 送 H.264 的封包，Viz 畫出解好的那一張，顏色對；GPU process 沒了，renderer 的解碼器就是 `Lost` | `cargo test -p browser --test it video_decoder::` |
| | 照時鐘顯示的 30 張每張都看得到；main thread 和 compositor thread 停住時照樣播；GPU 沒了之後換成記憶體裡的接著看得到 | `cargo test -p shell --test it videos::` |
| | 三部影片同時各做 3,000 件隨機的事（送、拿、拖曳、結束、放掉、丟掉解碼器、會失敗的封包、讀一張回來）：每張剛好來一次、剛好還一次、順序對，最後什麼都不剩 | `cargo test -p shell --test it video_decoders::` |
| 什麼時候用硬體 | 33 種顯示卡和驅動；`machopo` 預設用，`--disable-accelerated-video-decode` 關掉；測試裡起的瀏覽器都不用 | `cargo test -p viz --lib gpu_driver`、`cargo test -p shell --lib decode_videos`、`cargo test -p shell --bin machopo`、`cargo test -p shell --test it a_gpu_may_decode` |
| | GPU process 在解碼時結束過一次，這次執行之後的都不解；解完才結束的不算 | `cargo test -p browser --lib gpu_host`、`cargo test -p browser --test it gpu_process::` |
| `<video>` | H.264、夠大的給 GPU process 解；GPU process 不解、或它不收的（VP9），renderer 自己解，照樣看得到 | `cargo test -p browser --test it video_element::`、`cargo test -p renderer --lib video` |
| | 播到一半 GPU process 沒了：同一部影片換軟體，停著時那一張也再出現，接著播到最後 | 同上 |
| | 一張只做一次 image，停下來再播也一樣；player 不要了、Viz 還可能在顯示時不還給解碼器 | 同上 |
| 讀一張回來 | 每個樣本都對：畫面在 texture 裡的什麼位置、長寬是奇數、做成 image 之前和之後 | `cargo test -p viz --lib decoded`、`cargo test -p browser --test it video_decoder::` |
| | 只讀得到自己的；一次一張，多的是壞訊息；讀的時候解碼器照樣解，那一張讀完才還；畫面不在了、device 沒了、renderer 走了都不會卡住 | `cargo test -p viz --lib video_decoders` |
| | renderer 等到有回答；GPU process 沒了馬上知道，沒有回答最多等 10 秒；好幾條 thread 同時要時排隊，每條都拿得到 | `cargo test -p renderer --lib video_decoder` |
| script 畫影片 | 同一張只抄一次；抄完就不再拿著 GPU 上的畫面，馬上還給解碼器 | `cargo test -p media --lib video_image`、`cargo test -p renderer --lib script_has_its_pixels` |
| | 網頁每一張都留著，或拖到 16 個地方各留一張：影片照播，先抄最舊的，每張的像素都對；只留 3 張時一張都不先抄 | `cargo test -p media --test it script_may_keep` |
| | 兩個 process：拖到 20 個地方，`drawImage`、`createPattern`、`willReadFrequently`、`createImageBitmap` 都是 GPU process 解的那一張 | `cargo test -p browser --test it script_keeps_the_pictures` |
| 被攻破的一邊 | 第四個 fuzzer 的 renderer、第五個的 GPU process 也說解碼器的訊息；第五個還看每張畫面剛好還一次 | `cargo test -p browser --test it fuzz`、`python3 scripts/test.py browser fuzz` |
| 在顯示卡上 | 一個解碼器從頭和從中間的 key frame 解，每個 byte、時間、大小、色彩都和 CPU 解的一樣；32 個同時解 | 手動、一次一個：`cargo test -p viz --lib the_gpu_decodes_what_the_cpu_does -- --ignored`，再跑 `as_many_decoders_as_there_may_be_decode_at_once` |
| | `machopo` 自己播：張數和 CPU 解的一樣、CPU 低很多 | 手動：`python3 scripts/bench.py video --window --files 影片.mp4`，和加上 `--on-cpu` 的比 |

## 做過的檢查

2026-12-24 和 25，都在 Windows 11 的開發機上（i9-13900K、RX 7900 XTX，驅動 32.0.32031.5009，3840 × 2160、60 Hz）。

**測試**（最後的程式）

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` 的每個執行檔，三個同時（兩個 proc macro 的 crate 和 doc test 另外用 cargo 跑） | 10,206 個通過、0 個失敗、7 個照設計跳過；另外的 38 個通過 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 都過 |
| macOS arm64 和 Linux x86-64 的型別，在 Windows 上查的（`cargo clippy --target`；`media_ffmpeg`、`protocol`、`compositor`、`viz_platform`、`viz`、`media`，連測試） | 都過；`renderer`、`browser`、`shell` 要那個平台的編譯器，沒有查 |
| `python3 scripts/test.py scenarios --window` | 126 個都過；pipe 和視窗像素的檢查都過 |
| `python3 scripts/test.py wpt`，影片和 canvas 的六個目錄（`media-elements/`、`the-video-element/`、`video-rvfc`、`media-playback-quality`、`html/canvas/element/video`、`html/canvas/element/manual/imagebitmap`） | 161 個測試、618 個 subtest：第一次有一個和預期不一樣（「不穩定的測試」），之後兩次都和預期一樣 |
| `python3 scripts/test.py boundary`，再 `--explore 20` | 三段做完各跑一次：84 個情境和 20 個新的 seed 都和預期一樣 |
| `python3 scripts/test.py browser fuzz --side-by-side` | 沒有失敗。第 1 段和第 2 段的訊息做好時五個各 5 分鐘（第 2 段的：`renderer_message` 70,110 次、`compromised_renderer` 25,431 次、`gpu_message` 113,220 次、`renderer_to_gpu` 119,952 次、`gpu_to_renderer` 85,726 次），之後改到程式或訊息時各 1 分鐘 |
| `python3 scripts/test.py media_ffmpeg fuzz --side-by-side`（`machopo-v9.1-2`，四個，各 5 分鐘） | 沒有失敗：`h264` 86,796 次、`vp9` 244,231 次、`aac` 41,934 次、`opus` 112,954 次；留下的輸入再跑一次也都過。Windows 上的 FFmpeg 沒有帶檢查，只看得到當掉 |
| 和順序有關的重複跑 | `viz` 的 `video_decoders` 12 份同時共 132 次、`renderer` 的 `video_decoder` 和 `browser` 的端到端各 40 次、`video_decoders::` 換 960 組 seed、`script_keeps_the_pictures` 30 次，都過 |

測完之後 rebase 到 `6184d841`，中間只有文件，`crates`、`scripts`、`tests` 沒有差別。

**FFmpeg 換成 `machopo-v9.1-2`**：fork 的 CI 的四份都過（試編 [51628659858](https://github.com/machopo/grempreg/actions/runs/51628659858)，發出來的 [51666701957](https://github.com/machopo/grempreg/actions/runs/51666701957)）。照 `crates/media_ffmpeg/soundness.md` 的「升級時」對著兩個 release 的差別看過：用到的標頭檔、`libavutil/buffer.c`、`get_buffer.c`、`pthread_frame.c` 一行都沒改；`h264_slice.c` 多告訴別的 thread 做到哪裡，「已經交出去、不能再畫」的判斷沒變，已知的例外還在。

**在顯示卡上**：一次跑一個，每次之後看 Windows 的事件，從頭到尾沒有顯示卡的錯誤。

- **只有解碼器**（驗收表的兩個手動測試）：640 × 368、四個 slice、B-frame、有裁切的影片，每張由 Viz 畫出來的每個 byte 都和 CPU 解的一樣；32 個同時解，每個的最後一張也一樣。
- **真的 `<video>`**：`perf` profile 的 `machopo`，GPU process 在 sandbox 裡。影片是 `ffmpeg` 的 `testsrc2`，H.264、60 fps、15 秒、有 B-frame：1080p 12 Mbps，4K 40 Mbps。「出現」是 900 張裡 Viz 畫出來的，「停住」是一張停得比該停的久一半以上的次數；都是中位數，括號裡是最多的一次。CPU 以一個核心計，是所有 process 的。

  | 影片 | 誰解 | 視窗裡（顯示卡 3 次、CPU 2 次）：出現 | 停住 | CPU | headless（3 次）：出現 | 停住 | CPU |
  | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
  | 1080p60 | 顯示卡 | 899 | 0（0） | 18% | 899 | 23（126） | 15% |
  | 1080p60 | CPU | 899 | 0（0） | 39% | 899 | 24（26） | 50% |
  | 4K60 | 顯示卡 | 899 | 0（0） | 19% | 899 | 103（118） | 17% |
  | 4K60 | CPU | 898.5 | 0.5（1） | 75% | 900 | 18（29） | 73% |

  - 開頭、跳到 3.01 秒、跳到 9.51 秒、播完，四個地方停下來的截圖，兩部影片都和 CPU 解的一樣，每個像素都是。
  - headless 停住的比較多，最久 33.7 ms，沒有少掉畫面：它沒有螢幕的更新可以對，看起來是這個原因，沒有再查。
- **播到一半結束 GPU process**（視窗裡，1080p，一次）：停了 0.25 秒，新的起來，renderer 改用軟體接著播到最後；之後的畫面和從頭就用 CPU 解的一樣。Browser 記得它走的時候在解碼，新的那個不解。
- **`drawImage`**（視窗裡，同樣兩部，從本機的 HTTP server 給）：

  | 影片 | 誰解 | 停在 4 個時間，畫到 canvas 再讀出來 | 拖到 30 個地方、各留一張圖案，最後才畫 | 邊播邊把每張畫到 canvas：畫到幾張 |
  | --- | --- | --- | --- | ---: |
  | 1080p60 | 顯示卡 | 和 CPU 解的每個像素一樣 | 30 張都和 CPU 解的一樣；1.57 秒 | 891 |
  | 1080p60 | CPU | | 1.13 秒 | 898 |
  | 4K60 | 顯示卡 | 和 CPU 解的每個像素一樣 | 同上；3.72 秒 | 357 |
  | 4K60 | CPU | | 2.34 秒 | 302 |

  - 讀一張回來，邊播邊畫時在 canvas 的 thread 上：1080p 中位數 3.2 ms、最多 28 ms（894 次），4K 7.4 ms、最多 36 ms（360 次）。比單獨量的（`details.md` 的「script 要一張畫面」）快，原因沒有查。
  - 網頁的 main thread 不等：播的時候 `drawImage` 一次最多 0.1 ms。
  - 留著 30 張圖案時，影像的 thread 先抄了 26 張（30 張減掉可以留著的 3 張和正在顯示的 1 張），影片沒有停住。
  - 4K 兩種解法都畫不滿 900 張：canvas 在 CPU 上畫，3840 × 2160 的來不及。

**不含解碼，畫面怎麼到 Viz**（`python3 scripts/bench.py video --runs 3`，`perf`，頁面不動，每個 5 秒；封包是假的，不管是什麼都交同一張灰的）：

| 影片 | CPU：複製進 GPU（排 10 張） | CPU：已經在 GPU 上（排 4 張） |
| --- | ---: | ---: |
| 1080p 60 fps | 14.4% | 6.6% |
| 4K 30 fps | 17.8% | 4.7% |

兩種都沒有晚了或沒人看到的。在 GPU 上的那一種，三次之間最多差 6 個百分點。

**找到、改掉的**（留下對之後有用的）

- **暫停的影片，最後那幾張一直不還給解碼器**：wgpu 只在下一次 submit 或有人問的時候才看 GPU 做完了沒，畫面不動時兩件都不會發生。改成還有東西等著還時，Viz 的 GPU thread 沒事就每 20 ms 看一次。
- **放掉一張畫面時，可能和別的視窗重建 swapchain 撞在一起**：wgpu 的 `on_submitted_work_done` 會先把還沒送的寫入 submit 出去，而別的 thread 正在 `Surface::configure` 時 submit 會讓它失敗。放掉時也拿 Viz submit 用的那個鎖。看程式找到的，沒有測試（`docs/test-gaps.md`）。
- **renderer 的第一部影片可能以為沒有顯示卡**：macOS、`--no-sandbox` 和測試裡，GPU process 在 device 建好之前就開始讀 renderer 的通道。改成每個平台都等 device 建好才讀。
- **好幾個解碼器同時建時，有的會說沒有硬體解碼**：一次只建一個（`details.md` 的「接 FFmpeg 的 D3D12VA 要顧到的」）。
- **停下來再播，同一張會向 Viz 要第二次 image**，而第二次沒有，畫面就不見了。改成 player 拿著那張時一直留著它的 image。
- **device 沒了之後，wgpu 對接著的呼叫報 validation error**，原本會讓 GPU process panic。改成 device 沒了之後的不算。
- 看到、沒有改的：GPU process 重開之後，Viz 回給 renderer 的訊息改成經過 Browser，不走直接的通道，因為每個 sink 重新登記時 renderer 的新通道還沒到（`viz` 的 `viz_main.rs`）。原本就是這樣，只多一次轉送。

**不穩定的測試**

這份的，都找到原因、改好了：

- `viz` 的 `a_driver_that_loses_the_device_is_given_nothing_more`：它看新的 device 建不建得在顯示卡上，而舊的還有人拿著時建不出來。`viz_main` 的兩個測試結束時沒有叫替身的 IO thread 停，一直拿著 device；解碼的 thread 說結束了，過一下才放掉；退到 CPU 的 device 之後一直留著。改完 12 份同時跑 132 次都過。
- `media_ffmpeg` 的 `a_device_that_decodes_no_video_is_an_error` 約 5% 沒過：它數 device 的參考，而同一個 process 裡 CPU 的 device 只有一個，別的測試同時在用。改成輪流用，400 次都過。
- `shell` 的 `whatever_a_renderer_does_…`：要三條 thread 一共讀到超過 50 張，而三條共用一個名額，讀到幾張靠運氣。改成至少一張。
- 弄掉 device 的測試，弄掉的是整個 process 共用的那個，同時跑的別的測試畫面跟著變白。放進自己的 process 跑。

和這份無關的：

- WPT 的 `resize-during-playback.html`，三次有一次沒過：影片播完了才發中途的 `resize`。那一次旁邊有別的在編譯，又有二十幾個 GPU process 同時在結束，驅動停了約 2 秒，而影片只有 1.96 秒。【推論】影像的 thread 要等 Viz 空出一塊共用記憶體才交得出下一張（`compositor` 的 `SharedImages::create_video`），等的時候不會說大小變了；沒有聲音的影片時間照走，`ended` 就先到。只讓 CPU 滿載重現不了。
- 好幾個執行檔同時跑才會沒過，單獨跑都過：`browser` 的 `viz_in_a_gpu_process_draws_a_clients_frames`（要 GPU process 在 2 秒內結束，量到 3.4 秒，幾乎都是 Windows 和驅動在收它）；`shell` 的 `a_session_with_a_hung_page_ends_in_time`（要 4 秒內，花了 4.45 秒）和 `discovery_tells_of_the_tabs`。
- 一連跑好幾輪整個 `shell` 和 `browser` 時，要網路的測試會失敗：剛關掉的連線兩分鐘內還佔著 port，Windows 只有 16,384 個，一輪就用完。隔幾分鐘再跑就好。

**mutation test**

最後的清單是 259 條，都抓得到，有些是測試卡到時限（180 秒）才發現的。各在那一步的程式上跑，後來的步驟改到的再跑。清單和原型一樣，在 `afd0c50a` 和它之前的歷史裡。

| 弄壞的 | 條數 |
| --- | ---: |
| 取樣，和包 D3D12 的 texture（`viz` 的 `video.rs`、`viz_platform` 的 `nv12.rs`） | 21 |
| 畫面是誰的、什麼時候還（`viz` 的 `decoded_pictures.rs`、`gpu_context.rs`、`display.rs`、`thread.rs`、`wgpu_renderer.rs`，`compositor` 的 `shared_image.rs`） | 47 |
| GPU process 裡的解碼器、讀一張回來（`viz` 的 `video_decoders.rs`、`d3d12_video_decoder.rs`、`picture_reader.rs`） | 72 |
| FFmpeg 的 D3D12VA（`media_ffmpeg` 的 `d3d12.rs`） | 17 |
| 擋驅動的清單、開關、出過事、通道什麼時候讀（`viz` 的 `gpu_driver_bug_list.rs`、`viz_main.rs`，`browser` 的 `gpu_host.rs`，`shell`） | 26 |
| renderer 那一側（`video_decoder.rs`、`video_output.rs`、`media_player.rs`、`child_process.rs`），`protocol` | 69 |
| 播放流程替 script 抄畫面（`media` 的 `video_renderer.rs`、`video_image.rs`） | 7 |

第一次沒抓到、補了測試的 11 條：

- 第 1 段 5 條：四種不能收的 texture（好幾層的、有較小的 mip 的、不是 2D 的、一個像素好幾個取樣的），和在鎖裡把畫面還給解碼器。
- 第 2 段 2 條：清空了一次、解碼的 thread 還在忙，又清空一次時，中間丟掉的包要等下一包才說；已經關掉的解碼器失敗了還說它不行了，而那個編號可能已經是下一個的。
- 第 3 段 4 條：還一張畫面時拿著鎖、GPU process 沒了沒有馬上知道、名額在 renderer 聽到之後才空出來、同一張要了第二次 image 之後讀不到。

從清單拿掉的 2 條，都是讀一張回來時問 device 在不在：讀完之後再問的那一次是多餘的，連程式一起拿掉；等的時候問的那一次在 D3D12 上看不出差別，留著，寫在 `docs/test-gaps.md`。只有顯示卡解的時候才看得出來的（交給 FFmpeg 的設定，例如 texture 可以同時存取）沒有放進清單。

**沒有試的**

- **merge 時，這份的程式在 macOS 和 Linux 上一次都沒有跑過**，只有上面的型別檢查。硬體解碼沒有編進那兩個平台；會影響它們的是新的 FFmpeg（軟體解碼）、Viz 畫影片的程式、renderer 的通道改成等 device 建好才讀。2026-12-25 決定不等它們就 merge，到各自的硬體解碼開始時先驗證（路線圖的 H 也記了）：
  - Linux 的 `cargo test --workspace` 在 `6c74a999` 的 CI 上跑過了（2026-12-25，run 51764278907）：10,252 個通過，1 個失敗。失敗的是測試自己的錯：`a_picture_is_the_same_image_whenever_it_is_shown` 拿「現在減一小時」當起點，而那台機器開機還不到一小時，時鐘減不下去。改成減一秒，還沒有在 CI 上重跑。`media_ffmpeg fuzz` 等每天的 CI。
  - macOS 的 2026-12-25 在 `6c74a999` 上跑過，`cargo test --workspace` 和 `media_ffmpeg fuzz` 都過（[RFC 0267](../0267-hardware-decoding-macos/README.md) 的 `details.md`）。
- **NVIDIA 和 Intel 的顯示卡**：正式發布給一般人用之前各試一次（`README.md` 的第 15 條）。
- 同時由顯示卡播好幾部真的 `<video>`，和播好幾個小時。同時很多個只試過解碼器（32 個）。
- 沒有請人用眼睛看過顯示卡解的影片，只比過截圖和讀出來的像素。

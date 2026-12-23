# RFC 0261 的進度：影片的畫面進得了 Viz

<!-- 設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-23
完成日期：2026-12-23（Windows 11、macOS arm64、Linux x86-64 的 CI）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 Viz 畫得出 YUV | ✅ | 2026-12-23 |
| 2 照時間換畫面 | ✅ | 2026-12-23 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 共用記憶體 | 影片的大塊和其他的分開算：一種用滿時，另一種照樣要得到；放得進別的 region 的不佔大塊；兩端都守 | `cargo test -p ipc`（`region_fuzz`、`shared_buffer` 的 `large_regions_are_apart_from_the_rest`、`a_large_region_is_for_what_fits_no_other`） |
| | renderer 的兩條通道都是這樣 | `cargo test -p protocol --lib a_renderers_tiles_and_videos_leave_each_other_their_regions` |
| 邊界 | 每一種不合法的格式、大小、plane 的位置都是壞訊息；影片的 quad 有上限 | `cargo test -p protocol --lib` 的 `viz::` |
| | 真的 renderer process 送來時結束它 | `cargo test -p browser --test it renderer_process::` |
| | 影片和 tile 的額度分開算；超過額度或 stream 太多是壞訊息 | `cargo test -p viz --lib display::` |
| 上傳的一方 | plane 複製得對、大小不對的不收、額度用完不交、放手之後還回來、池子照位元組丟最舊的 | `cargo test -p compositor --lib shared_image::` |
| 顏色 | BT.601、BT.709 × full、limited，和 CPU 算的比，每個 channel 差 2 以內（內插的 4）；奇數的長寬、有空白的行距、只取一部分時不混到外面的 | `cargo test -p viz --lib wgpu_renderer::drawing_tests::video`，三個平台各跑一次 |
| 合成 | 圓角、`opacity`、旋轉、縮放、`filter`、嵌在別的 surface 裡、`CopyOutput` | 同上 |
| 照時間換 | 每次螢幕更新挑時間到了的最後一張；還沒到的留著現在這一張；時間和螢幕更新差不多時不重複也不跳過；暫停、整部拿掉 | `cargo test -p viz --lib video_streams::` |
| | 不用新的 frame 就換；換了才重畫；畫面不在了就什麼都不顯示；每個 frame sink 的 stream 是自己的 | `cargo test -p viz --lib -- display:: surface_aggregator:: thread::` |
| | 畫面上的影片還有下一張時才要 vsync；和頁面的 frame 一起畫，最多等到間隔的三分之二，等待準時結束 | `cargo test -p viz --lib -- display_scheduler:: thread::` |
| | 顯示了哪一張，一個 frame 告訴一次；經過真的 GPU process 也換得了、收得到 | `cargo test -p viz --lib display::`、`cargo test -p browser --test it gpu_process::` |
| 不被頁面拖住 | compositor thread 停住、main thread 在等時，影片播到最後一張，播放流程也聽得到 | `cargo test -p shell --test it videos::` |
| | main thread、compositor thread 各停住 3 秒時，1080p 60 fps 和 4K 30 fps 都不掉 frame | `python3 scripts/bench.py video` |
| 播放流程的介面 | 哪些畫面可以放掉、什麼時候；看不看得到；GPU 沒了、暫停的影片重新出現；最多 1,024 部 | `cargo test -p compositor --lib video`、`cargo test -p shell --test it videos::` |
| 影片的 layer | 一個 quad、`object-fit` 的位置、裁切、damage | `cargo test -p compositor --lib video_layer` |

## 做過的檢查

都是 2026-12-23 做的；沒寫平台的是 Windows 11。

**測試**

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 9,086 個通過、0 個失敗、4 個照設計跳過（`94f9566d`）。之後只改了 `compositor` 的一處（`5ff56024`，見「找到、改掉的」）：`cargo test -p compositor -p renderer -p browser -p shell` 2,778 個通過、0 個失敗 |
| `cargo test --workspace`（Linux x86-64 的 CI） | `94f9566d`：9,105 個通過、1 個失敗，影片的都過（顏色是 llvmpipe 畫的）。失敗的在 `5ff56024` 修好：9,107 個通過、0 個失敗、3 個照設計跳過 |
| `cargo test --workspace`（macOS arm64，M4） | `70ea6156`：9,104 個通過、0 個失敗、3 個照設計跳過。影片的顏色和合成（`wgpu_renderer::drawing_tests::video`，10 個）是 Metal 畫的，照原本的容許差都過 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | Windows、macOS 都過 |
| `python3 scripts/test.py ipc fuzz`（四個，各約 90 秒）、`python3 scripts/test.py ipc miri` | 沒有失敗。fuzz 在 Windows 上要用 MSVC 的 `link.exe`（`docs/limitations.md` 的「平台和建置」） |
| `python3 scripts/test.py browser fuzz --side-by-side`（四個，各 5 分鐘） | 沒有失敗，兩段各跑一次；第 2 段：`renderer_message` 59,033 次、`compromised_renderer` 17,811 次、`gpu_message` 85,081 次、`renderer_to_gpu` 33,342 次 |
| `python3 scripts/test.py boundary`、再 `--explore 20` | 84 個情境都符合預期：82 個過，2 個（`filtered-elements`、`storage-events-near-the-quota`）本來就預期不過；20 個新的 seed 都過 |
| `python3 scripts/test.py scenarios --window` | 123 個都過；pipe 和視窗像素的檢查都過。電腦鎖定時 `text-editing` 和 `page-selection-and-contenteditable` 會失敗（打不開剪貼簿），要解鎖再跑 |
| `python3 scripts/test.py scenarios --window`（macOS，`94f9566d`） | 123 個都過，另外 1 個（`caret`）照設計跳過；pipe 的檢查也過 |
| `python3 scripts/bench.py ipc --against 833818a6`（這份 RFC 之前的 commit） | 15 個項目裡，13 個前後差 4% 以內、範圍重疊。另外兩個單獨再量 8 次：`upload-body`（64 MiB）慢 6%，範圍重疊；**`post-message`（32 MiB 的 `postMessage`）慢 4%，範圍不重疊**（1,963 → 1,882 MiB/s）。都改成 8 MiB 再量 8 次，兩個都一樣快：慢的是超過 16 MiB、不再放進 region 的（`README.md` 的「共用記憶體和額度」） |

沒有跑過的：有真的顯示卡的 Linux；真的 GPU process 加視窗時影片順不順（V 有了 `<video>` 之後量）。

**量測**（`python3 scripts/bench.py video --runs 3`，`perf` profile；每個 case 5 秒，中位數，括號裡是最多的一次；macOS 的是 MacBook Air（M4）、macOS 26.7.3、接電源、`94f9566d`）

| 影片 | 頁面 | 停住 3 秒的 | 畫面 | Windows：沒人看到 | 晚了 | CPU | macOS：沒人看到 | 晚了 | CPU |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1080p 60 fps | 不動 | 沒有 | 300 | 0 (0) | 0 (0) | 14.1% | 0 (0) | 0 (0) | 24.4% |
| 1080p 60 fps | 不動 | main thread | 300 | 0 (0) | 0 (0) | 18.1% | 0 (0) | 0 (0) | 25.1% |
| 1080p 60 fps | 不動 | Compositor thread | 300 | 0 (0) | 0 (0) | 26.6% | 0 (2) | 0 (0) | 28.2% |
| 1080p 60 fps | 捲 | 沒有 | 300 | 0 (0) | 0 (0) | 10.3% | 0 (0) | 0 (0) | 19.4% |
| 1080p 60 fps | 捲 | main thread | 300 | 0 (0) | 0 (0) | 17.5% | 0 (0) | 0 (0) | 22.9% |
| 1080p 60 fps | 捲 | Compositor thread | 300 | 0 (0) | 0 (0) | 26.9% | 0 (2) | 0 (0) | 28.1% |
| 4K 30 fps | 不動 | 沒有 | 150 | 0 (0) | 0 (0) | 21.2% | 0 (0) | 0 (0) | 29.5% |
| 4K 30 fps | 不動 | main thread | 150 | 0 (0) | 0 (0) | 20.9% | 0 (0) | 0 (0) | 29.5% |
| 4K 30 fps | 不動 | Compositor thread | 150 | 0 (0) | 0 (0) | 34.7% | 0 (0) | 0 (0) | 34.5% |
| 4K 30 fps | 捲 | 沒有 | 150 | 0 (0) | 0 (0) | 15.9% | 0 (0) | 0 (0) | 27.7% |
| 4K 30 fps | 捲 | main thread | 150 | 0 (0) | 0 (0) | 21.2% | 0 (0) | 0 (0) | 30.7% |
| 4K 30 fps | 捲 | Compositor thread | 150 | 0 (0) | 0 (0) | 36.9% | 0 (0) | 0 (0) | 32.5% |

- CPU 是一個 CPU 的百分比，減掉同一頁放著暫停的小影片時的；包含假的播放流程複製像素的部分，不包含解碼。Compositor thread 停住時比較高，只在這個量測裡：同一個 process 裡，像素的緩衝用完是經過 compositor thread 還的，它停住時每張都重新配置（看程式得出的，沒有另外量）；跨 process 時是共用記憶體，由 IO thread 還。
- 「捲」的頁面每次螢幕更新都交新的 frame；「停」是在 1.3 秒時停住 3 秒，Compositor thread 停住時 main thread 也停著。
- Viz 在同一個 process 裡，畫到一張 texture，螢幕是計時器；沒有經過真的 GPU process、視窗和顯示器的 vsync。
- **macOS 上 1080p 60 fps 偶爾頓一下，原因沒有找到**：上表的和另外重跑的合起來 83 次，3 次有沒人看到的畫面：連續 2 張、連續 2 張，和同一次裡的 2 張加 5 張。4K 30 fps 的 18 次都沒有。
  - 和停住沒有關係：前兩次在 Compositor thread 停住時，但那兩個 case 各重跑 10 次都沒有，第三次是頁面不動、什麼都沒停時（10 次有 1 次）。
  - 不是等頁面的 frame 的那一段：第三次的頁面不動，沒有 client 收到 `BeginFrame`，換影片不用等（看程式得出的）。
  - 加了紀錄再跑 35 次都沒有，所以不知道是 Viz、量測的螢幕還是系統頓了。那個螢幕是一條用 `sleep` 計時的 thread，在 macOS 上常常晚 5 到 8 ms 才醒，這 35 次最多晚 8.7 ms，還不到一次螢幕更新。V 有了 `<video>`、照真的螢幕更新量時再看。
- GPU process 第一次畫影片可能超過一個 frame（建 pipeline）：假的播放流程先停在第一張，看到了才開始播，真的 `<video>` 也是這樣。

**找到、改掉的**

- 捲動中 main thread 停住時，每次都漏停住的那個 frame 的一張：Viz 等頁面的 frame，而 Windows 上在 channel 上等最多會晚醒 15.6 ms。把系統計時器調細就不漏，確認是這個原因；改成這段等待每 1 ms 看一次（`README.md` 的「詳細設計」），之後這個 case 跑 6 次都沒漏。
- `a_gpu_process_started_again_is_told_the_tab_again_in_process` 在 CI 上失敗，**這份 RFC 之前就有的錯**，要剛好碰上：等 main frame 做完才畫的模式（網頁測試用）裡，GPU process 沒了的時候，compositor 還沒回答的 `BeginFrame` 一直掛著；新的 Viz 不知道有它，送來下一個，compositor thread 在 debug build 的檢查 panic。改成 frame sink 沒了的當下就回答（`ProxyImpl::did_lose_layer_tree_frame_sink`）。滿載重複 400 次都過，但改之前重複 40 次也沒碰到，所以守著它的是照順序排出來的 `a_begin_frame_waiting_for_the_main_frame_ends_with_the_frame_sink`，改之前會失敗。
  - 改了之後在 macOS 上八個一起重複 4,800 次，還是有 12 次停在同一個檢查（改之前 800 次有 8 次）：剩下的是**測試的問題**。測試裡重開前後的 Viz 是同一個假的，renderer 已經聽到 GPU 沒了，它還以重開前的身分送來一個 `BeginFrame`；真的 GPU process 那時早就結束了。改成假的 Viz 在 renderer 都聽到之前什麼都不送、重開前的 sink 也先忘掉（`OopifTab::start_gpu_process_again`），之後重複 4,800 次都過。
- 測試自己的錯：
  - 內插的顏色在 llvmpipe 上最多差 3.3（內插的結果是整數），那一部分容許差 4。
  - `what_viz_is_sent_that_cant_be_right_ends_its_renderer` 的壞例子把 U 往前移一個位元組，但 64 寬的畫面每行後面有空白，移過去還是合法的；改成和 Y 疊在一起。它原本只在 Unix 上跑，現在 Windows 也跑（結束的原因只在 Unix 看）。
  - `a_videos_picture_is_drawn_with_the_frame_its_page_makes_for_the_tick` 不穩定（單獨跑 40 次有 22 次失敗）：Viz 把 frame 交給 GPU thread 時就告訴 client「顯示了」，那時還沒畫好。改成等它畫好再比，之後相關的測試分 6 組同時跑共 360 次都過。

**mutation test**

最後都抓得到。有幾條是測試一直等、到時間才停，也算抓到；一條（影片的等待照系統計時器結束）只有在 Windows 上才有差別。

| 弄壞的 | 條數 | 第一次漏的，都補了測試 |
| --- | ---: | --- |
| 大塊的 region（`ipc`） | 29 | 5 條：比大塊還長的 region 照樣建；塊數是 0 時還是去等；Browser 轉送時把短的內容放進大塊；建 region 的一端自己也受大塊的規則限制；兩個 child 之間的通道拿到大塊 |
| 畫得出 YUV（`protocol`、`viz`、`compositor`、`browser`） | 96（照時間換畫面時改寫了 14 條弄壞的程式，剩 82 條，再跑過一次） | 6 條：Y 或 U 超出給的位元組；畫面太大但三個 plane 的位置都合理；影片用到 tile 的額度；超出 RGB 範圍的顏色沒有先夾回去就乘上不透明度；最後一行沒有補到 256 的倍數時整張不見；緩衝池丟的不是最舊的 |
| 照時間換畫面（`viz`、`viz_platform`、`protocol`、`compositor`、`browser`），和 frame sink 沒了時的 `BeginFrame` | 93 | 9 條：時間的偏移沒有放掉；同一次螢幕更新挑了兩次；拿到別的 client 同號碼的影片；沒有另外叫醒 Viz，要等到「client 一秒沒回答」的那次醒來才換；Viz thread 照的是一開始的 vsync，不是最後一個 tick 的；headless 的 `Display` 沒把回報留給 client；GPU process 給 renderer 的佇列上限沒算進影片的回報；重複說同一份清單時同一張一直加進去；Viz 是 Browser 的 thread 時回報沒有轉給 renderer process |

補不了測試的一項（headless 自己的 Viz 迴圈收到影片的訊息）在 `docs/test-gaps.md`。

# RFC 0261 的進度：影片的畫面進得了 Viz

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-23

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 Viz 畫得出 YUV | 🚧 Windows 上做完，macOS、Linux 還沒跑 | |
| 2 照時間換畫面 | 🚧 Windows 上做完，macOS、Linux 還沒跑 | |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 共用記憶體 | 影片的大塊和其他的分開算：一種用滿時，另一種照樣要得到；放得進別的 region 的不佔大塊；兩端都守 | `cargo test -p ipc`（`region_fuzz`、`shared_buffer` 的 `large_regions_are_apart_from_the_rest`、`a_large_region_is_for_what_fits_no_other`） |
| | renderer 的兩條通道都是這樣 | `cargo test -p protocol --lib a_renderers_tiles_and_videos_leave_each_other_their_regions` |
| 邊界 | 每一種不合法的格式、大小、plane 的位置都是壞訊息；影片的 quad 有上限 | `cargo test -p protocol --lib` 的 `viz::` |
| | 真的 renderer process 送來時結束它 | `cargo test -p browser --test it renderer_process::` |
| | 影片和 tile 的額度分開算；超過額度或 stream 太多是壞訊息 | `cargo test -p viz --lib display::` |
| 顏色 | BT.601、BT.709 × full、limited，和 CPU 算的比，每個 channel 差 2 以內（內插的 4）；奇數的長寬、有空白的行距、只取一部分時不混到外面的 | `cargo test -p viz --lib wgpu_renderer::drawing_tests::video`，三個平台各跑一次 |
| 合成 | 圓角、`opacity`、旋轉、縮放、`filter`、嵌在別的 surface 裡、`CopyOutput` | 同上 |
| 換畫面 | 不用新的 frame 就換；換了才重畫；畫面不在了就什麼都不顯示；每個 frame sink 的 stream 是自己的 | `cargo test -p viz --lib -- display:: surface_aggregator:: thread::` |
| | 經過真的 GPU process | `cargo test -p browser --test it gpu_process::` |
| 照時間換 | 每次螢幕更新挑時間到了的最後一張；還沒到的留著現在這一張；時間和螢幕更新差不多時不重複也不跳過；暫停、整部拿掉 | `cargo test -p viz --lib video_streams::` |
| | 畫面上的影片還有下一張時才要 vsync；和頁面的 frame 一起畫，最多等到間隔的三分之二，等待準時結束 | `cargo test -p viz --lib -- display_scheduler:: thread::` |
| | 顯示了哪一張，一個 frame 告訴一次，經過真的 GPU process 也收得到 | `cargo test -p viz --lib display::`、`cargo test -p browser --test it gpu_process::` |
| 不被頁面拖住 | compositor thread 停住、main thread 在等時，影片播到最後一張，播放流程也聽得到 | `cargo test -p shell --test it videos::` |
| | main thread、compositor thread 各停住 3 秒時，1080p 60 fps 和 4K 30 fps 都不掉 frame | `python3 scripts/bench.py video` |
| 播放流程的介面 | 哪些畫面可以放掉、什麼時候；看不看得到；GPU 沒了、暫停的影片重新出現；最多 1,024 部 | `cargo test -p compositor --lib video`、`cargo test -p shell --test it videos::` |
| 影片的 layer | 一個 quad、`object-fit` 的位置、裁切、damage | `cargo test -p compositor --lib video_layer` |
| 上傳的一方 | plane 複製得對、大小不對的不收、額度用完不交、放手之後還回來、池子照位元組丟最舊的 | `cargo test -p compositor --lib shared_image::` |

## 做過的檢查

### 第 1 步（2026-12-23，Windows 11）

**和草稿不同的地方**（`README.md` 的「詳細設計」已經照做完的寫）

- 影片的格式不放進 `ResourceFormat`，另外有 `SharedImageFormat`。
- stream 只記號碼，不讓畫面活著：播放流程先說下一張再放掉前一張。
- 控制通道（Viz 是 Browser 的 thread 時）也有影片的大塊。代價：renderer 送給 Browser 的內容超過 16 MiB 時不再用 region，改放在訊息裡；8 到 16 MiB 的和影片共用 3 塊。

**第 2 步要再看的**

- `MAX_VIDEO_STREAMS`（1,024）是第 1 步先給的數字；第 2 步照用（`README.md` 的第 11 條）。
- 影片的 texture 池和 tile 的分開，放完之後最多還留 32 MB，沒有閒置逾時。
- 還沒有人在 renderer 裡叫 `create_video`：`media_ffmpeg` 的畫面在 V 才接上。

**mutation test**

- `mutations.toml`（`protocol`、`viz`、`compositor`、`browser`）：96 條都抓得到。其中兩條（兩條通道各拿掉影片的大塊）是測試一直等、到時間才停，算抓到。第一次跑時漏了 6 條，都補了測試：
  - Y 或 U 超出給的位元組（原本的壞例子都是最後一個 plane 超出）。
  - 畫面太大，但三個 plane 的位置都合理（原本的例子三個 plane 互相重疊，先被那一項擋下）。
  - 影片用到 tile 的額度（兩個額度的數字太近，放得下的張數一樣）。
  - 超出 RGB 範圍的顏色沒有先夾回去就乘上不透明度。
  - 最後一行沒有補到 256 的倍數時，整張不見。
  - compositor 的緩衝池丟的不是最舊的。
- `mutations-ipc.toml`（`ipc` 的大塊）：29 條都抓得到，其中 2 條是測試一直等到時間到。第一次跑時漏了 5 條，都補了測試：
  - 比大塊還長的 region 照樣建、塊數是 0 時還是去等（`core::region` 的 `large_regions_are_counted_apart`）。
  - Browser 轉送時把短的內容放進大塊（`a_region_is_copied_to_one_of_another_pool_with_nothing_between` 的後半）。
  - 建 region 的一端自己也受大塊的規則限制（`large_regions_are_the_childs_alone`）。
  - 兩個 child 之間的通道拿到大塊（`a_writer_that_isnt_ours_gets_nothing_by_what_it_says` 的 host 改成有大塊）。

**測試**

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 9,054 個通過、0 個失敗、3 個照設計跳過 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 都過 |
| `python3 scripts/test.py ipc fuzz`（四個，各約 90 秒） | 沒有失敗。Windows 上要用 MSVC 的 `link.exe`（`docs/limitations.md` 的「平台和建置」） |
| `python3 scripts/test.py browser fuzz --side-by-side`（四個，各 5 分鐘） | 沒有失敗：`renderer_message` 82,460 次、`compromised_renderer` 29,680 次、`gpu_message` 143,413 次、`renderer_to_gpu` 65,009 次 |
| `python3 scripts/test.py ipc miri` | 核心和端點的測試都過；跑起來之後才加或改的 4 個（`core::region` 2 個、`shared_buffer` 和 `lanes` 各 1 個）單獨補跑，也過 |
| `python3 scripts/test.py scenarios --window` | 123 個都過，另外 1 個照設計跳過；pipe 和視窗像素的檢查都過。`text-editing` 和 `page-selection-and-contenteditable` 第一次沒過：那時電腦鎖定著，別的程式也打不開剪貼簿（`OpenClipboard` 的錯誤 5）；解鎖後重跑就過 |
| `python3 scripts/test.py boundary`、再 `--explore 20` | 84 個情境都符合預期：82 個過，2 個（`filtered-elements`、`storage-events-near-the-quota`）本來就預期不過；20 個新的 seed 都過 |

### 第 1 步在 Linux 的 CI 上（2026-12-23）

`37689ff9` 的 CI 有 2 個測試失敗，都在第 2 步的 commit 裡修好：

- `a_part_of_a_picture_is_drawn_alone_and_between_its_samples`：llvmpipe 內插出來的是整數，每個 plane 可以差 1，換成 RGB 最多差 3.3，超過測試的 2。內插的部分容許差 4，其他照舊是 2。
- `what_viz_is_sent_that_cant_be_right_ends_its_renderer` 等到時間到：**測試寫錯，不是檢查漏了**。壞例子把 U 往前移一個位元組，但 64 寬的畫面每行後面有空白，移過去的還是空白，所以是合法的畫面。改成和 Y 疊在一起。這個測試原本只在 Unix 上跑，第 1 步在 Windows 上做完時沒跑到；現在 Windows 也跑（只有結束的原因照舊只在 Unix 看）。

### 第 2 步（2026-12-23，Windows 11）

**做的時候定的**（`README.md` 的「詳細設計」已經照做完的寫）

- 收到新清單時，Viz 先照舊清單走到當時該顯示的那一張。
- 頁面也在畫時，換影片等它的 frame，最多等到間隔的三分之二。
- Viz 告訴 renderer GPU 沒了之後，等它把當時的 image 都銷毀就好，不用等到一張都沒有。
- 軟體 vsync 的 tick 帶著它該到的時間。
- 回報在送進 compositor thread 的佇列之前就交給播放流程。
- 畫面什麼時候可以放掉，由 `VideoStream` 自己管。

**量測**（`python3 scripts/bench.py video --runs 3`，`perf` profile；每個 case 5 秒，中位數，括號裡是最多的一次）

| 影片 | 頁面 | 停住 3 秒的 | 畫面 | 沒人看到 | 晚了 | CPU |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| 1080p 60 fps | 不動 | 沒有 | 300 | 0 (0) | 0 (0) | 14.1% |
| 1080p 60 fps | 不動 | main thread | 300 | 0 (0) | 0 (0) | 18.1% |
| 1080p 60 fps | 不動 | Compositor thread | 300 | 0 (0) | 0 (0) | 26.6% |
| 1080p 60 fps | 捲 | 沒有 | 300 | 0 (0) | 0 (0) | 10.3% |
| 1080p 60 fps | 捲 | main thread | 300 | 0 (0) | 0 (0) | 17.5% |
| 1080p 60 fps | 捲 | Compositor thread | 300 | 0 (0) | 0 (0) | 26.9% |
| 4K 30 fps | 不動 | 沒有 | 150 | 0 (0) | 0 (0) | 21.2% |
| 4K 30 fps | 不動 | main thread | 150 | 0 (0) | 0 (0) | 20.9% |
| 4K 30 fps | 不動 | Compositor thread | 150 | 0 (0) | 0 (0) | 34.7% |
| 4K 30 fps | 捲 | 沒有 | 150 | 0 (0) | 0 (0) | 15.9% |
| 4K 30 fps | 捲 | main thread | 150 | 0 (0) | 0 (0) | 21.2% |
| 4K 30 fps | 捲 | Compositor thread | 150 | 0 (0) | 0 (0) | 36.9% |

- CPU 是一個 CPU 的百分比，減掉同一頁放著暫停的小影片時的；包含假的播放流程複製像素的部分，不包含解碼。Compositor thread 停住時比較高，只在這個量測裡：同一個 process 裡，像素的緩衝用完是經過 compositor thread 還的，它停住時每張都重新配置（看程式得出的，沒有另外量）；跨 process 時是共用記憶體，由 IO thread 還。
- 「捲」的頁面每次螢幕更新都交新的 frame；「停」是在 1.3 秒時停住 3 秒，Compositor thread 停住時 main thread 也停著。
- **第一次量時，捲動中 main thread 停住的 case 每次都漏一張**（三次都是第 62 張，就是停住的那個 frame）：Viz 等頁面的 frame，而 Windows 上在 channel 上等最多會晚醒 15.6 ms，那次螢幕更新就錯過了。把系統計時器調細之後就不漏，確認是這個原因。改成這段等待在 Windows 上每 1 ms 看一次有沒有訊息（`thread::sleep` 用的計時器細得多），之後單獨跑這個 case 6 次都沒漏。
- **不含的**：Viz 在同一個 process 裡，畫到一張 texture，螢幕是計時器；沒有經過真的 GPU process、視窗和顯示器的 vsync。經過真的 GPU process 只驗了對不對（`gpu_process::`），沒有量順不順；V 有了 `<video>` 之後在視窗裡量。
- GPU process 第一次畫影片可能超過一個 frame（建 pipeline）：假的播放流程先停在第一張，看到了才開始播，真的 `<video>` 也是這樣。

**mutation test**

- `mutations-2.toml`（第 2 步的，`viz`、`viz_platform`、`protocol`、`compositor`、`browser`）：93 條都抓得到，其中 1 條（等待不會結束）是測試一直等到時間到，1 條（影片的等待照系統計時器結束）只有在 Windows 上才有差別。第一次跑時漏了 9 條，都補了測試：
  - 影片時間的偏移沒有放掉；同一次螢幕更新挑了兩次；拿到別的 client 同號碼的影片。
  - 沒有另外叫醒 Viz，影片要等到「client 一秒沒回答」的那次醒來才換。
  - Viz thread 照的是一開始的 vsync，不是最後一個 tick 的。
  - headless 的 `Display` 沒把回報留給 client。
  - GPU process 給 renderer 的佇列上限沒算進影片的回報。
  - 播放流程重複說同一份清單時，同一張一直加進去。
  - Viz 是 Browser 的 thread 時，回報沒有轉給 renderer process。
- `mutations.toml`（第 1 步的）：14 條弄壞的程式在第 2 步改寫了，拿掉（同樣的在 `mutations-2.toml`）；其他 82 條都抓得到，其中 2 條是測試一直等到時間到。有 1 條（上一個 frame 的影片還算在畫面上）第一次沒抓到：那時有一行多餘的清除，讓它沒有差別，拿掉那行就抓得到。
- **一個新測試不穩定**：`a_videos_picture_is_drawn_with_the_frame_its_page_makes_for_the_tick` 聽到「顯示了」就去看 GPU thread 畫了沒有，但 Viz 是把 frame 交給 GPU thread 時就告訴 client，單獨跑 40 次有 22 次失敗。改成等它畫好再比。它讓第一次的結果有幾條「抓到」只是碰巧，所以 `viz` 的全部重跑過一次。之後相關的測試分 6 組同時跑，共 360 次都過。

**測試**

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 9,086 個通過、0 個失敗、4 個照設計跳過 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 都過 |
| `python3 scripts/test.py browser fuzz --side-by-side`（四個，各 5 分鐘） | 沒有失敗：`renderer_message` 59,033 次、`compromised_renderer` 17,811 次、`gpu_message` 85,081 次、`renderer_to_gpu` 33,342 次（後半和壓力測試同時跑，所以比第 1 步少） |
| `python3 scripts/test.py boundary`、再 `--explore 20` | 84 個情境都符合預期：82 個過，2 個（`filtered-elements`、`storage-events-near-the-quota`）本來就預期不過；20 個新的 seed 都過 |
| `python3 scripts/test.py scenarios --window` | 123 個都過；pipe 和視窗像素的檢查都過 |
| `python3 scripts/bench.py ipc --against 833818a6`（這份 RFC 之前的 commit） | 15 個項目裡，13 個前後差 4% 以內、範圍重疊。另外兩個單獨再量 8 次：`upload-body`（64 MiB）慢 6%，範圍重疊；**`post-message`（32 MiB 的 `postMessage`）慢 4%，範圍不重疊**（1,963 → 1,882 MiB/s）。都改成 8 MiB 再量 8 次，兩個都一樣快，所以是第 1 步的取捨：renderer 送給 Browser 超過 16 MiB 的內容不再用 region |

### 第 2 步在 Linux 的 CI 上（2026-12-23）

`94f9566d` 的第一次在下載預編的 FFmpeg 時斷線，沒有跑到測試；重跑的 9,105 個通過、1 個失敗。第 1 步的 2 個失敗都過了，影片的測試（顏色是 llvmpipe 畫的）也都過。

- 失敗的是 `a_gpu_process_started_again_is_told_the_tab_again_in_process`，**這份 RFC 之前就有的錯**，要剛好碰上：等 main frame 做完才畫的模式（網頁測試用）裡，GPU process 沒了的時候，compositor 還沒回答的 `BeginFrame` 一直掛著；新的 Viz 不知道有它，送來下一個，compositor thread 在 debug build 的檢查 panic。平常的模式會把期限提前到當下，沒有這個問題。
- 改成 frame sink 沒了的當下就回答（`ProxyImpl::did_lose_layer_tree_frame_sink`）。那個測試在 Windows 上重複 40 次沒有碰到，所以照順序排出來的是單元測試 `a_begin_frame_waiting_for_the_main_frame_ends_with_the_frame_sink`，改之前會失敗；弄壞的 3 條在 `mutations-2.toml`。
- 改完之後，`cargo test -p compositor -p renderer -p browser -p shell`（Windows）2,778 個通過、0 個失敗，clippy 過。

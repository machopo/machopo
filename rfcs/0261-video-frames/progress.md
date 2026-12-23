# RFC 0261 的進度：影片的畫面進得了 Viz

<!-- 設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-23
完成日期：還沒，剩 macOS（下面的「在 macOS 上收尾」）。Windows 11 和 Linux x86-64 的 CI：2026-12-23

## 在 macOS 上收尾

程式、測試和文件都寫完了，只差在 macOS（Apple Silicon）上跑過。做完之後**刪掉這一節**。

1. 拿 `origin/0261`，依序跑（長的前面加 `caffeinate -i`）：

   | 跑什麼 | 看什麼 |
   | --- | --- |
   | `cargo test -p viz --lib wgpu_renderer::drawing_tests::video` | 顏色和合成第一次在 Metal 上畫。沒有內插的差 2 以內、內插的差 4 以內；超過的話先看是不是 Metal 取樣的精度，不要直接放寬 |
   | `cargo test --workspace` | 全部。影片的在 `ipc`、`protocol`、`viz`、`compositor`、`browser`、`shell`，見「驗收」 |
   | `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`python3 scripts/sanity.py` 的八項、`python3 scripts/protocol_overview.py --check` | 都過 |
   | `python3 scripts/bench.py video --runs 3` | 「沒人看到」和「晚了」都是 0。Windows 上等訊息的那一段（每 1 ms 看一次）在 macOS 上不編進去，直接在 channel 上等；有漏的話先看是不是這一段 |
   | `python3 scripts/test.py scenarios --window` | 改了 `WgpuRenderer` 和 Viz thread，所以真的視窗也跑一次；看 `target/automation-results/` 的截圖 |

   不用重做：fuzz、miri、`boundary`、`bench.py ipc`、mutation test（和平台無關，或結果已經在下面）。
2. 把結果填進「做過的檢查」的「測試」（多一列 macOS）和「量測」；有改程式的話，寫下找到什麼、怎麼改。
3. 改狀態，日期用那一天的：這份的「完成日期」和「步驟」、`README.md` 開頭的狀態（`✅ 已完成：<日期>`）和「測試」裡 Metal 的那一句、`rfcs/README.md` 的索引、`rfcs/0258-media-roadmap/roadmap.md` 的「L1」。跑 `python3 scripts/sanity.py docs`。
4. 給人審核；等人要求才 commit、push 和 merge：`git fetch origin`，本地的 `main` 和 `origin/main` 一致，`0261` rebase 到它上面，跑完檢查，`git merge --ff-only`，最後 `cargo clean`。RFC 0260 也改了 `ipc`：它先 merge 的話，rebase 之後 `cargo test -p ipc -p protocol -p browser` 要重跑。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 Viz 畫得出 YUV | 🚧 Windows、Linux 過，剩 macOS | |
| 2 照時間換畫面 | 🚧 Windows、Linux 過，剩 macOS | |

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
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 都過 |
| `python3 scripts/test.py ipc fuzz`（四個，各約 90 秒）、`python3 scripts/test.py ipc miri` | 沒有失敗。fuzz 在 Windows 上要用 MSVC 的 `link.exe`（`docs/limitations.md` 的「平台和建置」） |
| `python3 scripts/test.py browser fuzz --side-by-side`（四個，各 5 分鐘） | 沒有失敗，兩段各跑一次；第 2 段：`renderer_message` 59,033 次、`compromised_renderer` 17,811 次、`gpu_message` 85,081 次、`renderer_to_gpu` 33,342 次 |
| `python3 scripts/test.py boundary`、再 `--explore 20` | 84 個情境都符合預期：82 個過，2 個（`filtered-elements`、`storage-events-near-the-quota`）本來就預期不過；20 個新的 seed 都過 |
| `python3 scripts/test.py scenarios --window` | 123 個都過；pipe 和視窗像素的檢查都過。電腦鎖定時 `text-editing` 和 `page-selection-and-contenteditable` 會失敗（打不開剪貼簿），要解鎖再跑 |
| `python3 scripts/bench.py ipc --against 833818a6`（這份 RFC 之前的 commit） | 15 個項目裡，13 個前後差 4% 以內、範圍重疊。另外兩個單獨再量 8 次：`upload-body`（64 MiB）慢 6%，範圍重疊；**`post-message`（32 MiB 的 `postMessage`）慢 4%，範圍不重疊**（1,963 → 1,882 MiB/s）。都改成 8 MiB 再量 8 次，兩個都一樣快：慢的是超過 16 MiB、不再放進 region 的（`README.md` 的「共用記憶體和額度」） |

沒有跑過的：有真的顯示卡的 Linux；真的 GPU process 加視窗時影片順不順（V 有了 `<video>` 之後量）。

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
- Viz 在同一個 process 裡，畫到一張 texture，螢幕是計時器；沒有經過真的 GPU process、視窗和顯示器的 vsync。
- GPU process 第一次畫影片可能超過一個 frame（建 pipeline）：假的播放流程先停在第一張，看到了才開始播，真的 `<video>` 也是這樣。

**找到、改掉的**

- 捲動中 main thread 停住時，每次都漏停住的那個 frame 的一張：Viz 等頁面的 frame，而 Windows 上在 channel 上等最多會晚醒 15.6 ms。把系統計時器調細就不漏，確認是這個原因；改成這段等待每 1 ms 看一次（`README.md` 的「詳細設計」），之後這個 case 跑 6 次都沒漏。
- `a_gpu_process_started_again_is_told_the_tab_again_in_process` 在 CI 上失敗，**這份 RFC 之前就有的錯**，要剛好碰上：等 main frame 做完才畫的模式（網頁測試用）裡，GPU process 沒了的時候，compositor 還沒回答的 `BeginFrame` 一直掛著；新的 Viz 不知道有它，送來下一個，compositor thread 在 debug build 的檢查 panic。改成 frame sink 沒了的當下就回答（`ProxyImpl::did_lose_layer_tree_frame_sink`）。滿載重複 400 次都過，但改之前重複 40 次也沒碰到，所以守著它的是照順序排出來的 `a_begin_frame_waiting_for_the_main_frame_ends_with_the_frame_sink`，改之前會失敗。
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

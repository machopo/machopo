# RFC 0292 的進度：每個 process 的記憶體用在哪裡

<!-- 設計理由寫在 README.md，量到的數字寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2027-01-01
完成日期：2027-01-02（macOS 26.7：M4；Linux：Fedora 45，Radeon 890M；Windows 11：RX 7900 XTX）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 總量、大類和記帳的 allocator | ✅ | 2027-01-01 |
| 1a　`allocator`、`base::memory`，准許 `unsafe` 的 crate 從六個變七個 | ✅ | 2027-01-01 |
| 1b　總量和大類、收集的路、`about:memory`、`bench.py memory` | ✅ | 2027-01-01 |
| 1c　在 Linux 和 Windows 上跑 | ✅ | 2027-01-01 |
| 2 總帳的標，所有 process | ✅ | 2027-01-01 |
| 3 顯示卡和共用記憶體的種類 | ✅ | 2027-01-02 |
| 　第 2、3 段在 Linux 和 Windows 上跑；`wgpu` 要了還空著的自己一種 | ✅ | 2027-01-02 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 總帳 | 總帳和留著的每一塊加起來完全相等：幾條 thread 替不同的部分配置、改大小、互相交換、釋放、結束之後 | `cargo test -p allocator the_ledger_is_exact` |
| | 一塊算給要它的工作，長大縮小、換 thread 釋放都還是它的 | `cargo test -p allocator`，`cargo test -p base --lib memory` |
| | 內容、對齊、要零的都沒有被多的那個 byte 弄壞；太大的回失敗 | `cargo test -p allocator` |
| | 沒打開時，每一塊和 mimalloc 給的一樣大，也說得出「沒有記」；別的值不算打開 | 同上的 `without_a_ledger`、`another_value` |
| | thread 比份數多時照樣準 | `cargo test -p base --lib it_is_exact_with_more_threads` |
| | 每一處 `unsafe` 在兩種 aliasing 的模型下都成立 | `python3 scripts/test.py allocator miri` |
| | `machopo` 的 Rust 記憶體照舊都經過 mimalloc | `cargo test -p shell --bin machopo rusts_allocations` |
| 各部分 | 一條 thread 做的都算它的，裡面另外標的優先；標不准橫跨 `.await` | `cargo test -p base --lib a_thread_does_its_part`，clippy（`clippy.toml` 的 `await-holding-invalid-types`） |
| | 已知大小的東西算給它的部分；什麼都有一點的頁面上，每個 process 的「其他」不到百分之一 | `cargo test -p shell --test it memory_usage` |
| | 錄好的 YouTube 頁上，每個 process 的「其他」不到 Rust 在用的一成 | `bench.py memory`；三個平台最多 4.9% |
| 總量和大類 | 別的 process 的總量：多寫 64 MB 就多那麼多，放掉就下來，結束了就沒有 | `cargo test -p ipc --test it process_memory` |
| | 每一類配置一塊已知大小的，那一類就增加那麼多 | `cargo test -p allocator usage`，`cargo test -p bindings --lib -- memory_dump sandbox_allocator`，`cargo test -p viz --lib gpu_context` |
| | 錄好的 YouTube 頁上，每個 process 的「沒算到的」不到總量的一成，超過的說得出剩下的是什麼 | `bench.py memory`；見下面的「對不對得起來」 |
| 種類 | 每一塊共用記憶體算成它的種類：訊息、直接通道的、ring；兩端各算自己 map 的 | `cargo test -p ipc --test it -- a_host_and_a_child_talk direct_between` |
| | 每一種 texture 算成它的種類，放進池子、再拿出來跟著變；視窗的乘上它有幾張；解碼器的畫面算一次 | `cargo test -p viz --lib -- counted windows_pictures`，`cargo test -p viz_platform --lib what_is_made` |
| | 畫 tile 和 canvas 用的有多大，跟著它長大；圖片從來了算到放掉 | `cargo test -p viz --lib -- counted`；fork 的 `cargo test -p vello_tests --test tests remote_player_tells` |
| | `wgpu` 要了還空著的：表一開始就算，東西放進去就變少，device 走了就沒有；表真的有說的那麼大 | `cargo test -p viz --lib what_nothing_is_in`，`cargo test -p viz_platform --lib a_devices_table`（Windows） |
| | 真的 process 裡，頁面用到的種類都有，加起來不超過在用的 | `cargo test -p shell --test it the_gpus_and_shared` |
| | 驅動說不出在用多少時，各種類照樣列出來 | `cargo test -p browser --lib the_kinds_are_said`，`python3 scripts/bench/memory/memory_test.py` |
| | 錄好的幾頁上，顯示卡在用的裡說不出種類的不到兩成，超過的說得出剩下的是什麼 | `bench.py memory`；見下面的「顯示卡的種類」 |
| 收集 | 閒著的、跑不完的 script、走了的 isolate 各怎麼回答 | `cargo test -p bindings --lib memory_dump` |
| | 沒回答的標出來，走了的不等，時限到了就用已經收到的 | `cargo test -p base --lib memory_dump`，`cargo test -p browser --lib memory` |
| | 從 Browser 到 renderer 和 GPU process 整條路；renderer 在 `for (;;) {}` 裡照樣回答；各部分加起來等於 Rust 在用的 | `cargo test -p shell --test it what_each_process` |
| 邊界 | 沒問過就送來的回報是壞訊息；一個 process 回答了才再問 | `cargo test -p browser --lib memory` |
| | 網頁不能導覽到 `about:memory`，也放不進 iframe | `cargo test -p browser --test it built_in goes_nowhere about_memory` |
| 看的地方 | `bench.py memory` 怎麼加、怎麼取中位數、怎麼標沒回答的 | `python3 scripts/bench/memory/memory_test.py` |

## 做過的檢查

2027-01-01 和 01-02。macOS 是 MacBook Air（M4，24 GB；macOS 26.7），Linux 是 Framework 筆電（Ryzen AI 9 HX 370、Radeon 890M，Mesa 26.3.2；Fedora 45，kernel 7.3.9，glibc 2.44），Windows 是桌機（Radeon RX 7900 XTX；Windows 11 26300）。錄好的頁面每台各用自己錄的，所以平台之間只比大概。

**測試**

| 平台 | 跑了什麼 | 結果 |
| --- | --- | --- |
| macOS，最後的程式，接到 `main` 的 `ebddab585` 之後 | `cargo test --workspace` | 12,897 個過、1 個失敗、14 個略過；失敗的是 `ui` 的 `a_language_adds_a_font_of_its_own_if_any`，這台上本來就不過，這份沒有動 `ui` |
| Linux，第 2、3 段的程式 | `cargo test --workspace` | 第一次 12,953 個過、1 個失敗（下面的「找到的 bug」）、14 個略過；修好之後 `browser`、`viz`、`viz_platform`、`shell` 3,327 個過、1 個失敗，和這份無關（browser 印主控台的一行分三次寫，別的 process 的 log 插在中間），之後連跑 60 次都過 |
| Windows，最後的程式 | `cargo test --workspace`；`memory_usage` 再用軟體繪圖跑一次 | 12,937 個過、0 個失敗、13 個略過；都過 |
| Linux 的 CI（沒有顯示卡，用 llvmpipe 畫），Windows 改完之後的程式 | `cargo test --workspace` | 12,955 個過、1 個失敗、14 個略過；這份的都過，包括「要了還空著的」。失敗的是 `blob_storage` 的 `reader_item_streams_slices_composites_errors_and_releases_lease_before_closed_by`，偶爾失敗，這份沒有動那個 crate |
| 三個平台 | clippy、`cargo fmt --check`、八項 `sanity.py`、`protocol_overview.py --check`、`memory_test.py` | 都過 |
| macOS，第 1 段 | `python3 scripts/test.py boundary`，和 `--explore 20` | 84 個情境沒有非預期的；20 個新 seed 都過 |
| macOS，第 1 段 | Browser 的五個 fuzzer 各 1 分鐘 | 沒有找到問題 |
| macOS 和 Linux | `python3 scripts/test.py allocator miri`，Stacked Borrows 和 Tree Borrows | 都過。Windows 上跑不了：Miri 在那裡沒有 `getenv` |
| 三個平台 | `memory_usage` 連跑 12 次；macOS 一邊跑 clippy，Windows 另外在四份同時跑、佔著四分之三的 CPU 時各跑 40 次 | 都過 |
| fork（`vello`） | `wgpu_remote`，和 630 張圖改動前後各畫一次（直接畫、記錄下來再播放） | 12 個過；圖一模一樣 |

**對不對得起來**（YouTube，`perf` profile，headless；「沒算到的」佔總量多少）：

| | macOS | Linux | Windows |
| --- | --- | --- | --- |
| 空白頁，browser | 3% | 3% | 5% |
| 空白頁，GPU | 1% | 4% | **25%** |
| 空白頁，renderer | 3% | 9% | **13%** |
| YouTube，browser | 1% | 1% | 2% |
| YouTube，GPU | 1% | 4% | **15%** |
| YouTube，renderer | 0% | 1% | 3% |
| YouTube 裡 google.com 的 renderer | 6% | **11%** | **13%** |

- Windows 的 GPU process 剩 43 MB，幾乎都是顯示卡的驅動的：20 MB 是它自己開的 C heap，22 MB 是它直接向系統要的。換成軟體繪圖就沒有。
- Windows 的小 renderer 剩 4.8 MB：V8 的唯讀 heap 和表格約 2 MB，kernel 替它記的約 1 MB，其餘沒有查。
- Linux 的是負的：總量只算寫過的頁，而 V8、DOM 的 heap 和 glibc 說的握著是要了的，每個 process 差 1 到 4 MB。
- mimalloc 剛好在讀兩個數字之間歸還時，那一秒會差一大塊（看過 17%），下一秒就對了。

**顯示卡的種類**（七頁的表在 `details.md` 的「錄好的七頁」）：

- **macOS**：「其他」是 4% 到 13%。第一次量時六頁是 25% 到 49%，補上 Vello 自己的、圖片和 canvas 才過。
- **Linux**：AMD 的驅動說不出在用多少，所以沒有「其他」；每一種和 macOS 的差不多。
- **Windows**：「其他」是 29% 到 49%，第一次量時是 71% 到 81%。把那時的逐塊拆開，光是驅動自己的就有六頁超過兩成，所以加了「要了還空著的」一種、改了驗收（`README.md` 第 16 項決定）：

| 佔多少 MB | 空白頁 | Hacker News | GitHub | MDN | Wikipedia | YouTube | Stripe | CNN |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 驅動說在用的 | 71.4 | 98.3 | 118.2 | 116.3 | 134.1 | 131.5 | 210.7 | 217.7 |
| 說得出種類的 | 3.4 | 19.1 | 28.0 | 30.0 | 32.1 | 32.1 | 57.0 | 68.2 |
| `wgpu` 的 descriptor 表 | 30.3 | 30.3 | 30.3 | 30.3 | 30.3 | 30.3 | 30.3 | 30.3 |
| `wgpu` 要了還空著的 | 6.9 | 12.2 | 13.5 | 5.8 | 10.8 | 10.6 | 47.9 | 55.2 |
| 我們配的，沒有標 | 1.7 | 4.7 | 10.5 | 8.2 | 9.1 | 9.3 | 11.0 | 22.5 |
| 驅動自己的（減出來的） | 29.1 | 32.0 | 35.9 | 42.0 | 51.8 | 49.2 | 64.5 | 41.5 |

  - 「我們配的，沒有標」是上傳用的緩衝區、每個 bind group 一塊 64 KiB 的索引、`wgpu` 填零用的。
  - 驅動自己的，空白頁的 29 MB 裡：還沒建立 device 就有 9.5，第一批 shader 在編的時候多了約 14，送出第一個 frame 時多 2.4。

**問一次要多久**（每一次、每個 process 都有回答；中位數／最慢，毫秒）：

| | macOS | Linux | Windows |
| --- | --- | --- | --- |
| YouTube，60 秒 | 33／37 | 8／11 | 3／7 |
| 一直重新排版的頁面（`busy.html`），60 秒 | 52／75 | 58／108 | 33／95 |

macOS 上接連著問時中位數是 7 到 12 ms，最慢 109；Linux 上 CNN 的 28 個 process 最慢 203。

**總帳的成本**（macOS，`perf` profile，renderer 的 CPU 時間和總量，6 到 8 次的中位數；「之前」是 `0328806c0`）：

| 頁面 | | 之前 | 關 | 開 |
| --- | --- | --- | --- | --- |
| 一直配置的測試頁 | CPU（ms） | 1859 | 1865 | 1962（+5.5%） |
| | 記憶體（MB） | 303 | 303 | 321 |
| YouTube | CPU | 1168 | 1166 | 1176（+0.7%） |
| | 記憶體 | 358 | 361 | 373 |
| Wikipedia | CPU | 1578 | 1592 | 1615（+2.3%） |
| | 記憶體 | 85 | 84 | 88 |

78 處的標在總帳關著時也量不出差別：YouTube 有標 1162 ms、把標改成什麼都不做 1172。

**YouTube 的 renderer 裡 Rust 在用的 77.4 MB**（macOS）：樣式表 24.3、樣式 17.2、排版 8.9、DOM 8.7、畫圖的清單 5.9、DevTools 3.8、字 3.4、合成 2.4、IPC 1.1、字型 0.9、其他 0.8、script 0.1。DevTools 的那一份只有接著的時候才有，量的工具自己就接著。

**真的視窗**：

- macOS 和 Linux 由使用者操作：`about:memory` 的頁面、說明和重新整理，`bench.py memory --watch` 的視窗收得到滑鼠和鍵盤，都正常；關掉視窗後有 `watch.md`。macOS 的是第 1 段時做的。
- 改視窗的大小時，「視窗」跟著大小和張數變。Linux 上每張 5.3 MB（1365 × 1024）、兩張 10.7、三張 16.0；Windows 上由程式改，四種大小都正好是像素 × 4 bytes × 3 張。
- 關掉分頁之後，「tile」在 Linux 上從 68.3 降到 28.9 MB，Windows 上從 68.8 降到 26.2。畫 tile 用的，切到別的分頁時就放掉。
- Windows 上來回改大小時，「其他」慢慢長，30 次約多 8 MB，會不會停沒有看出來，也沒有查。

**mutation test**：每一段弄壞實作，一共 235 個，全部抓到：allocator 22、總量到看的地方 81、標 27、種類 54、只有 Linux 的 26、只有 Windows 的 25。另外拿掉一個等價的：host 替直接通道建的那一塊標成訊息，它在這一端建好就放掉，標成什麼都沒有差。標的 27 個是先用一個暫時的開關把 78 處一處一處關掉、測試會失敗的那些，清單跑了其中 5 個確認；其他 52 處變動比門檻小（`docs/test-gaps.md`）。

**找到的 bug**，都修好了：

- **總帳**：釋放一個 `Box` 時讀最後那個 byte，照 Stacked Borrows 是 undefined behavior，因為 Rust 交回來的指標只管得到它要的大小。一般的測試都過，是 Miri 找到的（`crates/allocator/soundness.md`）。
- **總量和大類**：
  - 只有一個 process 在用的共用檔案，macOS 說它是私有的，被當成程式自己的資料。
  - Windows 上結束了的 process 還說得出 77 KB：有人拿著它的 handle 時還打得開。
  - Linux 的 kernel 不記名字時（Fedora），renderer 和 GPU process 一被問就被 seccomp 結束：mimalloc 算 `committed` 時叫 `getrusage`。
  - Linux 上 `--remote-debugging-pipe` 沒有給 pipe 時說錯了原因：`main` 先打開的 `smaps` 拿走了 3 號。
- **種類**：
  - 硬體解碼器留著的畫面沒有算進「影片」，而且 Metal 把一張的兩個平面各算成整塊，說的是實際的兩倍。CNN 上「其他」因此佔 77%。
  - 圖片一直顯示不到 0.1 MB：只留下 view 時，記帳的那個當場就放掉，而 view 會讓那塊記憶體繼續在。
  - 給 WebGL 的影片的平面算了兩次。
  - 驅動說不出用了多少時，「GPU」整列都不見，底下的種類也跟著不見，所以在 AMD 的 Linux 上一種都看不到。
  - Linux 上沒有顯示卡時，Mesa 的 llvmpipe 說的「在用」是整台電腦的（26.3 起是這個 process 的整個 C heap）。CI 找到的；改成當成說不出來。
- **看的地方**：
  - 經過 CDP 導覽到 `about:memory` 一直等不到回答。
  - `bench.py memory --watch` 的視窗不收人的滑鼠和鍵盤。
  - `about:memory` 的說明在最下面，第一次看的人沒有看到；顯示卡的「Other」是什麼，在 Vello 自己的改算成「Raster」之後沒有跟著改，也沒有說明「Reserved」。

**沒有驗證的**：

- Windows 上顯示卡解碼的影片有沒有算對：CNN 是關掉它量的，因為驅動出錯時整台電腦可能要重開機。
- 驅動說得出用了多少的 Linux 顯示卡（Intel、NVIDIA），和別的 Windows 顯示卡。
- `bench.py memory --against` 沒有真的比過兩個版本，只有測試：要有一個已經能回答的 commit 才比得了。
- macOS 上「視窗」這一種在真的視窗裡有沒有跟著變：只有單元測試和 headless 的。
- Windows 上視窗有幾張（`windows/dcomp.rs` 的 `buffers`）沒有自動測試，只在真的視窗裡看過。

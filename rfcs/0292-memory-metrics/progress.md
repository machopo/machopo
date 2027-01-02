# RFC 0292 的進度：每個 process 的記憶體用在哪裡

<!-- 設計理由寫在 README.md，原型量的數字寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2027-01-01

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a. 記帳的 allocator：`allocator`、`base::memory`，准許 `unsafe` 的 crate 從六個變七個 | ✅ macOS | 2027-01-01 |
| 1b. 總量和大類、收集的路、`about:memory`、`bench.py memory` | ✅ macOS | 2027-01-01 |
| 1c. 第 1 段在另外兩個平台上跑，照「1c」的步驟 | ✅ | 2027-01-01 |
| 　1c-1 Linux | ✅ | 2027-01-01 |
| 　1c-2 Windows | ✅ | 2027-01-01 |
| 2. 總帳的標，所有 process | ✅ macOS | 2027-01-01 |
| 3. 顯示卡和共用記憶體的種類 | ✅ macOS | 2027-01-02 |
| 第 2、3 段在另外兩個平台上跑，照「2 和 3，Linux 和 Windows」的步驟 | ✅ | 2027-01-02 |
| 　Linux | ✅ | 2027-01-02 |
| 　Windows | ✅ | 2027-01-02 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 總帳和留著的每一塊加起來完全相等：幾條 thread 替不同的部分配置、改大小、互相交換、釋放、結束之後 | `cargo test -p allocator the_ledger_is_exact` |
| 一塊算給要它的工作，長大縮小、換 thread 釋放都還是它的 | `cargo test -p allocator`，`cargo test -p base --lib memory` |
| 內容、對齊、要零的都沒有被多的那個 byte 弄壞；太大的回失敗 | `cargo test -p allocator` |
| 沒打開時，每一塊和 mimalloc 給的一樣大，也說得出「沒有記」；別的值不算打開 | 同上的 `without_a_ledger`、`another_value` |
| thread 比份數多時照樣準 | `cargo test -p base --lib it_is_exact_with_more_threads` |
| 一條 thread 做的都算它的，裡面另外標的優先；標不准橫跨 `.await` | `cargo test -p base --lib a_thread_does_its_part`，clippy（`clippy.toml` 的 `await-holding-invalid-types`） |
| 每一處 `unsafe` 在兩種 aliasing 的模型下都成立 | `python3 scripts/test.py allocator miri` |
| `machopo` 的 Rust 記憶體照舊都經過 mimalloc | `cargo test -p shell --bin machopo rusts_allocations` |
| 別的 process 的總量：多寫 64 MB 就多那麼多，放掉就下來，結束了就沒有 | `cargo test -p ipc --test it process_memory` |
| 每一類配置一塊已知大小的，那一類就增加那麼多 | `cargo test -p allocator usage`，`cargo test -p bindings --lib -- memory_dump sandbox_allocator`，`cargo test -p viz --lib gpu_context` |
| 閒著的、跑不完的 script、走了的 isolate 各怎麼回答 | `cargo test -p bindings --lib memory_dump` |
| 沒回答的標出來，走了的不等，時限到了就用已經收到的 | `cargo test -p base --lib memory_dump`，`cargo test -p browser --lib memory` |
| 沒問過就送來的回報是壞訊息；一個 process 回答了才再問 | `cargo test -p browser --lib memory` |
| 從 Browser 到 renderer 和 GPU process 整條路；renderer 在 `for (;;) {}` 裡照樣回答；各部分加起來等於 Rust 在用的 | `cargo test -p shell --test it what_each_process` |
| 網頁不能導覽到 `about:memory`，也放不進 iframe | `cargo test -p browser --test it built_in goes_nowhere about_memory` |
| `bench.py memory` 怎麼加、怎麼取中位數、怎麼標沒回答的 | `python3 scripts/bench/memory/memory_test.py` |
| 已知大小的東西算給它的部分；什麼都有一點的頁面上，每個 process 的「其他」不到百分之一 | `cargo test -p shell --test it memory_usage` |
| 錄好的 YouTube 頁上，每個 process 的「其他」不到 Rust 在用的一成 | `bench.py memory`；macOS 見下面第 2 段的 |
| 錄好的 YouTube 頁上，每個 process 的「沒算到的」不到總量的一成，超過的說得出剩下的是什麼 | `about:memory` 或 `bench.py memory`；macOS 見下面，Linux 和 Windows 在 1c |
| 每一塊共用記憶體算成它的種類：訊息、直接通道的、ring；兩端各算自己 map 的 | `cargo test -p ipc --test it -- a_host_and_a_child_talk direct_between` |
| 每一種 texture 算成它的種類，放進池子、再拿出來跟著變；視窗的乘上它有幾張；解碼器的畫面算一次 | `cargo test -p viz --lib -- counted windows_pictures`，`cargo test -p viz_platform --lib what_is_made` |
| 畫 tile 和 canvas 用的有多大，跟著它長大；圖片從來了算到放掉 | `cargo test -p viz --lib -- counted`；fork 的 `cargo test -p vello_tests --test tests remote_player_tells` |
| 真的 process 裡，頁面用到的種類都有，加起來不超過在用的 | `cargo test -p shell --test it the_gpus_and_shared` |
| `wgpu` 要了還空著的算成一種：表一開始就算，東西放進去就變少，device 走了就沒有；表真的有說的那麼大 | `cargo test -p viz --lib what_nothing_is_in`，`cargo test -p viz_platform --lib a_devices_table`（Windows） |
| 錄好的幾頁上，顯示卡在用的裡說不出種類的不到兩成，超過的說得出剩下的是什麼 | `bench.py memory`；macOS 七頁是 4% 到 13%，見下面第 3 段的；Windows 是 29% 到 49%，見「2 和 3，Linux 和 Windows」 |

## 做過的檢查

### 1a，2027-01-01，macOS 26.7，Apple M4

**在真的瀏覽器裡**（錄好的頁面，`perf` profile；暫時加上原型的 39 處標和每 2 秒印一次的記錄，量完拿掉）。「之前」是 `0328806c0`：

| 頁面 | | 之前 | 關 | 開 |
| --- | --- | --- | --- | --- |
| 一直配置的測試頁，6 次 | renderer 的 CPU（ms） | 1859 | 1865 | 1962（+5.5%） |
| | renderer 的記憶體（MB） | 303 | 303 | 321 |
| YouTube，8 次 | renderer 的 CPU | 1168 | 1166 | 1176（+0.7%） |
| | renderer 的記憶體 | 358 | 361 | 373 |
| | browser 的記憶體 | 59 | 58 | 79 |
| Wikipedia，8 次 | renderer 的 CPU | 1578 | 1592 | 1615（+2.3%） |
| | renderer 的記憶體 | 85 | 84 | 88 |

- 關著時和之前的差距在每次跑的差異以內；開著時和原型一樣，browser 多的 21 MB 也是（原因在 `details.md`）。
- 總量和每個部分都和原型的最後一版一樣：YouTube 的 renderer 76.7 對 77.0 MB，樣式 16.0 對 15.9，樣式表都是 23.2，排版都是 8.5。

**mutation test**：`python3 scripts/test.py mutate rfcs/0292-memory-metrics/mutants-1a.toml`，22 個。20 個測試失敗；「不留那個 byte 的位置」讓測試卡住，到時間被結束，也算抓到。1 個第一次沒抓到：「不認得的號碼算給別的部分」，測試用的兩個量一加一減抵銷了，改成同方向之後抓到。

**Miri**：`python3 scripts/test.py allocator miri`，Stacked Borrows 和 Tree Borrows 各 5 個測試都過，一共不到 4 分鐘。

**其他**：`cargo test -p base -p allocator` 都過，`allocator` 的打開總帳再跑一次也過；`cargo test -p shell` 1,578 個通過、2 個略過、沒有失敗；整個 workspace 的 clippy、`cargo fmt --check`、`sanity.py` 的八項都過。`cargo test --workspace` 等整個第 1 段做完再跑。

**找到的 bug**，都在原型變成正式版的時候：

- 釋放一個 `Box` 時讀最後那個 byte，照 Stacked Borrows 是 undefined behavior：Rust 交回來的指標只管得到它要的大小。Miri 找到的；改成配置時公開整塊的權限、釋放時拿回來（`crates/allocator/soundness.md`）。機器上一直讀得到，所以一般的測試都過。

**沒有驗證的**：

- Linux 和 Windows 沒有編過、跑過（1c）。

**留給第 2 段的**：原型的 39 處標沒有進這一段。

### 1b，2027-01-01，macOS 26.7，Apple M4

**和系統的總量對**（release build，錄好的頁面；「沒算到的」是總量減掉所有大類，負的是數字不是同一瞬間讀的）：

| | 總量（MB） | 沒算到的 |
| --- | --- | --- |
| 空白頁，browser | 27.1 | 0.9（3%） |
| 空白頁，GPU | 54.5 | 0.6（1%） |
| 空白頁，renderer | 22.5 | −0.6（3%） |
| YouTube，browser | 95.4 | 1.2（1%） |
| YouTube，GPU | 160.0 | 0.8（1%） |
| YouTube，renderer | 381.9 | −1.9（0%） |
| YouTube 裡 google.com 的 renderer | 22.2 | −1.3（6%） |

第一次對的時候有 10% 到 41% 沒算到，少的是這幾樣，都補上了：

- 執行檔和函式庫寫過的資料、thread 的 stack：每個 process 約 10 MB，加了「程式自己的」這一類。
- 顯示卡：`currentAllocatedSize` 不含驅動自己的，改問系統替這個 process 記了多少。
- 共用記憶體：map 了多少會多算，改問真的碰過多少。

**問一次要多久**（`Machopo.getMemory`，release build，毫秒）：

| 情形 | 次數 | 中位數 | 95% | 99% | 最慢 |
| --- | --- | --- | --- | --- | --- |
| YouTube 載入和播放 | 245 | 11 | 14 | 31 | 83 |
| Wikipedia 載入 | 260 | 10 | 12 | 14 | 23 |
| 一直重新排版的頁面 | 176 | 12 | 45 | 88 | 109 |
| 跑不完的 script | 280 | 7 | 8 | 8 | 15 |

每一次、每一個來源都有回答。

**`bench.py memory`** 走過 YouTube（15 秒）：全部的 process 從 102 MB 到 570 MB，最高 773 MB，回到空白頁還有 554 MB，其中 renderer 一直停在約 370 MB。原因沒有查，不在這份 RFC 的範圍，記著給之後省記憶體的工作。

**mutation test**：`python3 scripts/test.py mutate rfcs/0292-memory-metrics/mutants-1b.toml`，81 個，全部抓到。第一次有 5 個沒抓到：共用檔案的那一個找到下面的 bug；共用記憶體的那一個是測試剛好用了一樣的大小，改成不同的；`about:memory` 在對話框關掉時提早出現，時限每個來源各算一次，和 `--watch` 的瀏覽器已經結束卻等到時限，各補了一個測試。

**其他**：整套測試：`base`、`allocator`、`bindings`、`protocol`、`viz_platform` 435 個，`browser` 1,049 個，`shell` 1,581 個，`renderer` 522 個，`dom_js` 1,342 個，`viz` 514 個，`ipc` 381 個，都過。整個 workspace 的 clippy、`cargo fmt --check`、`sanity.py` 的八項、Miri（兩種模型）都過。Browser 的五個 fuzzer 各跑 1 分鐘，沒有找到問題。量測工具的九份測試有一個失敗，和這份無關：`speedometer_test.py` 的 `test_the_probe_posts_what_machopo_lacks` 還以為 machopo 沒有 `<details>`，它已經有了。`test.py boundary` 和 `cargo test --workspace` 等整個第 1 段做完再跑。

**在真的視窗裡看過**（2027-01-01，使用者操作）：`about:memory` 的頁面、說明和重新整理，和 `bench.py memory --watch` 的視窗收得到滑鼠和鍵盤，都正常。那一次開 YouTube，113 秒都有記到；關掉前每一類 process「沒算到的」不到 3%。

**找到的 bug**：

- 只有一個 process 在用的共用檔案（`MAP_SHARED`），macOS 說它是私有的，所以它寫過的頁被當成程式自己的資料。補 mutation test 沒抓到的那一條時找到的；改成看它是不是一份複本（`shadow_depth`）。
- 經過 CDP 導覽到 `about:memory` 一直等不到回答：它等每個 process 回報才 commit，而回答是跟著下載的回應送的，它沒有下載。自己操作視窗時碰到的；改成收齊回報時回答。
- `bench.py memory --watch` 的視窗不收人的滑鼠和鍵盤：它經過 pipe 驅動，那種視窗故意不理會平台的輸入。之前只確認了它開得起來、每秒有數字，沒有真的去按。改成一般的視窗，從 `--remote-debugging-port` 問。
- `about:memory` 的說明放在最下面、寫成一段，第一次看的人沒有看到。移到最上面、縮短，每一列旁邊寫它是什麼。

**沒有驗證的**：

- Linux 和 Windows 沒有編過、跑過（1c）。
- `bench.py memory --against` 沒有真的跑過，只有測試：要有一個已經能回答的 commit 才比得了。

### 1c，Linux 和 Windows

2027-01-01 把 branch 接到 `main` 的 `7e8ceece2`，讓兩台可以開始。**這兩個平台專用的程式沒有編過**，第一步可能就要修。兩台各做下面的步驟，結果寫在這一節，各平台一段，格式照 1b；找到的錯和修法也寫在這裡，一件事一個改動。作法有得選的，先列選項問過再做。

只有這兩個平台會編的程式：`crates/allocator/src/usage.rs`、`crates/ipc/src/platform/process_memory.rs`、`crates/ipc/src/platform/{linux,windows}/memory.rs`、`crates/viz_platform/src/linux/{vulkan,shared_texture}.rs`、`crates/viz_platform/src/windows/adapters.rs`。

1. **編得過**：`cargo clippy --workspace --all-targets -- -D warnings`。
2. **測試**：`cargo test --workspace`，再打開總帳跑一次 `cargo test -p allocator`（環境變數 `MACHOPO_MEMORY_PARTS=1`）。先看這幾個，失敗時是平台的程式錯了，還是測試假設的不成立，要分清楚：
   - `ipc` 的 `another_process_memory_is_told_as_it_goes_up_and_down`。Windows 上最後一行可能不成立：測試還拿著結束了的 process 的 handle，那時 `OpenProcess` 可能還打得開。
   - `allocator` 的 `usage` 的測試：每一類配置一塊已知大小的。
   - `viz_platform` 的 `what_is_made_is_in_use`：驅動說的有沒有跟著增加。
   - `shell` 的 `what_each_process_uses_memory_for_is_read`：從 sandbox 裡的 process 也問得到。
3. **對不對得起來**：`python3 scripts/bench.py memory youtube`。錄檔不在 repo 裡，從 macOS 那台複製 `../third_party/recorded_pages/youtube.zip`，或用 `bench.py raster --record` 自己錄。
   - 每個 process 的「沒算到的」要不到總量的一成，超過的要說得出剩下的是什麼（「已決定的事項」第 9 項）。報告把 renderer 加在一起，一個一個的在 `about:memory` 或 `target/bench/memory/memory.json`。像 1b 那樣列空白頁和 YouTube 的表。
   - 超過時找出少了什麼，再決定補哪一類：Linux 看 `/proc/<pid>/smaps` 裡最大、沒有名字的；Windows 用 VMMap。Windows 本來就分不出程式自己的資料和 stack，先看空白頁差多少。
4. **「握著」的來源**（「已決定的事項」第 12 項）：
   - Linux：`grep -c anon:mimalloc /proc/<renderer 的 pid>/smaps` 不是 0，表示 kernel 記名字。是 0 時用的是 mimalloc 的 `committed`，它不會減少，寫下 kernel 的版本和發行版。
   - Linux：每個 process 都要有 Shared memory 和 Program 這兩列，sandbox 裡的 renderer 也要：`smaps` 是進 sandbox 之前打開的。顯示卡那一列有沒有，看驅動有沒有 `VK_EXT_memory_budget`。
   - Windows：每個 process 都要有總量（不能是「The system doesn't say how much it has」）。離開 YouTube 之後，Rust 握著的要下降，才表示 `committed` 可以用。
5. **問一次要多久**（「已決定的事項」第 11 項），機器空著、不要同時編譯：下面兩個各跑一次，記報告裡「Asked … times」那一行，和有沒有「Busy threads」那一行。
   - `python3 scripts/bench.py memory youtube --seconds 60`
   - `python3 scripts/bench.py memory --seconds 60 <busy.html 的 file:// 網址>`：`rfcs/0292-memory-metrics/busy.html` 一直重新排版，main thread 最忙。
6. **用手看**：`python3 scripts/bench.py memory --watch about:memory`，視窗收得到滑鼠和鍵盤，開一個網站，回來重新整理，數字合理；關掉視窗之後有 `watch.md`。

**macOS，接上新的 `main` 之後**（2027-01-01，給另外兩台對照）：

- `cargo test --workspace` 12,674 個過，1 個失敗：`ui` 的 `a_language_adds_a_font_of_its_own_if_any`，在 macOS 上本來就不過，這份沒有動 `ui`。clippy、`cargo fmt --check` 和 `sanity.py` 的八項都過。
- 第 5 步：YouTube 問了 71 次，中位數 33 ms，最慢 37 ms；`busy.html` 問了 70 次，中位數 52 ms，最慢 75 ms；沒有一次少了回答。一秒問一次比 1b 接連著問的慢，因為 process 都閒下來了。
- 第 3 步：每一秒、每個 process 的「沒算到的」最多 6%（google.com 的 renderer，22 MB 裡 −1.3 MB）。

**Windows**（2027-01-01，Windows 11 26300，Radeon RX 7900 XTX；YouTube 用這台 2026-12-31 自己錄的那一份，不是 macOS 的）。六步都做完了。

- **第 1 步**：clippy 沒有警告，平台的程式不用改就編得過。
- **第 2 步**：`cargo test --workspace` 12,710 個過、1 個失敗、13 個略過；打開總帳的 `allocator` 都過。失敗的是預先提醒的那一個，見下面「找到的 bug」，修好之後過了。
- **第 3 步，一開始沒過**（`perf`，MB；「沒算到的」裡的成分是同一瞬間用 `VirtualQueryEx` 從外面走一遍得到的）：

| | 總量 | 沒算到的 | 顯示卡的 | 程式的資料和 stack | 其他的 C heap | 剩下的 |
| --- | --- | --- | --- | --- | --- | --- |
| 空白頁，browser | 30 | 8 到 9（28%） | 0 | 5.1 | 0.1 | 2（8%） |
| 空白頁，GPU | 180 | 129（72%） | 76 | 10.1 | 20.1 | 23（14%） |
| 空白頁，renderer | 38 | 10（28%） | 0 | 4.9 | 0 | 5（12%） |
| YouTube，browser | 85 | 7（8%） | 0 | 5.3 | 0.1 | 2（2%） |
| YouTube，GPU | 288 | 214（74%） | 161 | 10.1 | 20.1 | 23（8%） |
| YouTube，renderer | 374 | 14（4%） | 0 | 5.5 | 0.1 | 8（2%） |
| YouTube 裡 google.com 的 renderer | 38 | 10（27%） | 0 | 4.9 | 0 | 5（13%） |

  - **顯示卡的記憶體在總量裡**，和原本的設計相反：private bytes 裡有 write-combined 的區段，在 `about:demo` 上是 151.5 MB，系統的計數器說驅動替這個 process 拿了 150.5 MB（顯示卡上 113.3，電腦的 37.2）。別的顯示卡沒有量。
  - **程式的資料和 stack 分得出來**，和原本的設計相反：`VirtualQuery` 說得出哪一段是執行檔的、可不可以寫；stack 有 guard page。執行檔要改寫的資料在每個 process 約 4 MB，還沒碰過的也算。
  - C 的 `malloc` 只問了 process 的那一個 heap；GPU process 還有十個，幾乎都是 AMD 的驅動開的：最大的兩個（8.8 和 3.7 MB）是它的 Direct3D 12 那一半 `amdxc64.dll` 的，2.2 MB 是 Direct3D 11 那一半 `amdxx64.dll` 的（看哪個 DLL 的變數存著那個 heap，或 heap 裡的指標指到哪個 DLL）。換成軟體繪圖時只剩四個，一共不到 0.1 MB。
  - GPU process 剩下的 23 MB，有 22 MB 是 AMD 的驅動自己保留 1 GB 位址、從裡面拿的：換成軟體繪圖（`MACHOPO_GPU_ADAPTER=cpu`）就沒有。
- **第 3 步，走一遍自己的區段之後**（第 8 項決定；同一份 YouTube，20 秒）：

| | 總量 | 沒算到的 | 之前 |
| --- | --- | --- | --- |
| 空白頁，browser | 29.1 | 1.3（5%） | 28% |
| 空白頁，GPU | 168.5 | 42.8（25%） | 72% |
| 空白頁，renderer | 37.6 | 4.8（13%） | 28% |
| YouTube，browser | 81.6 | 1.5（2%） | 8% |
| YouTube，GPU | 281.7 | 43.0（15%） | 74% |
| YouTube，renderer | 378.8 | 11.2（3%） | 4% |
| YouTube 裡 google.com 的 renderer | 38.0 | 4.8（13%） | 27% |

  - 還超過一成的有兩個，都說得出大部分是什麼，所以算過（第 9 項決定）。GPU process 的 43 MB 幾乎都是顯示卡的驅動的：20 MB 是它的 C heap，22 MB 是它直接向系統要的。小的 renderer 剩 4.8 MB：V8 的唯讀 heap 和表格約 2 MB，kernel 替它記的約 1 MB，其餘沒有查；頁面大了就不到一成。
  - 顯示卡握著的 157.3 MB，驅動說在用的 151.8。
- **第 4 步**：每個 process 每一次都有總量。mimalloc 的 `committed` 可以用：離開 YouTube 的下一秒從 196.9 降到 180.8 MB，總量一起從 365.6 降到 349.4，差額一直是 15.1；它和系統看到的 mimalloc 的區段也差不到 1 MB。歸還剛好落在讀兩個數字之間時，那一次會差一大塊，也會是負的，下一次就對了。
- **第 5 步**（「Busy threads」都沒有出現）：

| | 次數 | 中位數 | 95% | 最慢 |
| --- | --- | --- | --- | --- |
| YouTube | 73 | 3 ms | 5 ms | 7 ms |
| `busy.html` | 71 | 33 ms | 79 ms | 95 ms |

- **第 6 步**（使用者操作視窗，從 `about:memory` 開 YouTube 再回來，看到的都正常）：118 秒每秒都有記到，最慢 10 ms，關掉視窗後有 `watch.md`。關掉前沒算到的：browser 6%（115 MB），GPU process 11%（412 MB 裡 44.3），`about:memory` 的 renderer 7%，YouTube 的 5%，google.com 的 19%（39 MB 裡 7.3，比 headless 時多 2.5 MB，沒有查）。顯示卡在用的（278.5 MB）比握著的（264.9）多 14 MB：驅動說的有一部分不在 process 裡，headless 時沒有，也沒有查。
- **mutation test**：`python3 scripts/test.py mutate rfcs/0292-memory-metrics/mutants-1c-windows.toml`，14 個都抓到。1 個第一次編不過，是寫法錯了，改好之後也抓到。
- **改完之後**：clippy、`cargo fmt --check` 和 `sanity.py` 的八項都過；`cargo test --workspace` 12,713 個過、13 個略過，沒有失敗。
- **沒有驗證的**：別的顯示卡；`test.py allocator miri` 在 Windows 上跑不了（Miri 的 Windows 沒有 `getenv`），這次沒有改到它看得到的程式。
- **找到的 bug**，修好了：
  - 結束了的 process 還說得出 77 KB：有人拿著它的 handle 時，Windows 的 `OpenProcess` 還打得開它。約定是「不在了就是 `None`」，所以改成也看它結束了沒有。
  - 打開總帳跑 `cargo test -p allocator` 時，`a_block_is_its_parts_until_it_is_freed` 有時失敗（150 次裡 11 次），哪個平台都可能：從外面打開時，要總帳的測試不另外開 process，全部在同一個裡同時跑，讀到別的測試的配置。那條捷徑是給 Miri 的（它一次跑一個），改成只有 Miri 走；之後 400 次都過。只改了測試，Miri 那一邊走的路沒有變，但沒有重跑。
  - `bench.py memory` 說「問一次要多久」只會是 0 或 16 ms：Python 的 `time.monotonic()` 在 Windows 上一格就是 16 ms。改用 `perf_counter`。
  - 只說得出「在用」的那一類（Windows 的共用記憶體）在報告裡沒有自己的一列，它的「in use」看起來像是上一列的。

**Linux**（2027-01-01，Fedora 45，kernel 7.3.9-300.fc45，glibc 2.44，Ryzen AI 9 HX 370 的 Radeon 890M，Mesa 26.3.2；YouTube 用這台 2026-12-29 自己錄的那一份）。六步都做完了。

- **先修的**：`without_its_pipe_machopo_says_so`，見下面「找到的 bug」。
- **第 1 步**：clippy 沒有警告，平台的程式不用改就編得過。
- **第 2 步**：`cargo test --workspace` 第一次 12,730 個過、3 個失敗、13 個略過；失敗的三個是同一個原因，見下面「找到的 bug」，改好之後 12,733 個過、0 個失敗、13 個略過。打開總帳的 `allocator` 都過。
- **第 3 步**（`perf`，MB，20 秒；「沒算到的」是負的，表示有一類說得比總量裡的多）：

| | 總量 | 沒算到的 |
| --- | --- | --- |
| 空白頁，browser | 28.9 | −0.9（3%） |
| 空白頁，GPU | 45.0 | −1.9（4%） |
| 空白頁，renderer | 34.0 | −2.9（9%） |
| YouTube，browser | 64.7 | −0.5（1%） |
| YouTube，GPU | 54.2 | −2.1（4%） |
| YouTube，renderer | 394.9 | −3.2（1%） |
| YouTube 裡 google.com 的 renderer | 35.3 | −3.8（11%） |

  - 超過一成的只有 google.com 的 renderer，說得出大部分是什麼，所以算過（第 9 項決定）：DOM 的 heap 一開始就要 3 MB，這種幾乎空的頁面只寫過 0.05 MB（空白頁的 renderer 上從 `smaps` 看到的）。Linux 的總量只算寫過的頁，V8、DOM 的 heap 和 glibc 說的握著是要了的，所以小的 process 都差 1 到 4 MB，是負的；頁面大了就不到一成。
  - 60 秒的那兩次（第 5 步）每一秒也都看過：YouTube 上其他 process 最多 9%。`busy.html` 的 57 秒裡有一秒 renderer 差 −75.2 MB（434.7 的 17%），另一秒 GPU process 差 12%，是歸還剛好落在讀兩個數字之間，Windows 上也有：GPU process 那一次總量先降了 2.8 MB，Rust 握著的下一秒才降 3.0；renderer 那一次 Rust 在用的比前一秒少 84 MB，總量已經降了，握著的還沒有。下一秒都回到一成以內。
- **第 4 步**：
  - `grep -c anon:mimalloc` 是 0：Fedora 的 kernel 沒有開 `CONFIG_ANON_VMA_NAME`。原本這時用 mimalloc 的 `committed`，行不通，改成問 mimalloc 哪些區段是它的（第 10 項決定）。離開 YouTube 的兩秒後，renderer 的 Rust 從 178.2 降到 155.9 MB，總量一起從 394.9 降到 373.5。
  - 每個 process 都有 Shared memory 和 Program，sandbox 裡的 renderer 和 GPU process 也有。
  - 空白頁上 mimalloc 握著的 18 到 30 MB 大半是空的 huge page（在用的不到 2 MB），記在 `details.md` 的「已經看到的」。
  - 沒有顯示卡那一列。驅動有 `VK_EXT_memory_budget`，但 `wgpu-hal` 在 RADV 上把它藏起來（Mesa 的 issue 15725，匯入的 dmabuf 算錯）。不在總量裡，不影響上面的表；寫進 `docs/limitations.md`。
- **第 5 步**（「Busy threads」都沒有出現）：

| | 次數 | 中位數 | 95% | 最慢 |
| --- | --- | --- | --- | --- |
| YouTube | 73 | 8 ms | 10 ms | 11 ms |
| `busy.html` | 70 | 58 ms | 91 ms | 108 ms |

- **第 6 步**（使用者操作視窗，從 `about:memory` 開 YouTube 再回來，兩次，看到的都正常）：56 秒每秒都有記到，中位數 9 ms，最慢 70 ms，關掉視窗後有 `watch.md`。離開網站後它的 renderer 就不在了，總量從 542 MB 降到 184。沒算到的：browser 最多 8%，GPU process 4%，YouTube 的 renderer 2%，google.com 的 11%（和第 3 步一樣，差 3.9 MB），`about:memory` 的有一秒 11%（54.0 MB 裡差 5.9），其他時候不到一成。browser process 從 45 MB 漲到 102 MB 沒有降回來：Rust 握著 86.5 MB，在用的 7.5，是 `details.md` 已經記著的空頁沒有歸還。
- **mutation test**：`python3 scripts/test.py mutate rfcs/0292-memory-metrics/mutants-1c-linux.toml`，20 個都抓到。1b 的 mutant 有 5 個對不上現在的程式（2 個是 Windows 那一段改到的），更新之後和改到的那幾個一起重跑，9 個抓到 8 個；沒抓到的是「共用記憶體不在 macOS 的總量裡」，要在 macOS 上才有差別。
- **Miri**：`python3 scripts/test.py allocator miri`，兩種模型都過。
- **改完之後**：`cargo test --workspace`、clippy、`cargo fmt --check` 和 `sanity.py` 都過，測試裡也沒有 process 再被 seccomp 結束。
- **沒有驗證的**：記名字的 kernel（例如 Ubuntu 的）上只由 CI 跑測試，沒有量過；Intel 和 NVIDIA 的顯示卡。
- **找到的 bug**，修好了：
  - `--remote-debugging-pipe` 沒有給 pipe 時，說的是「3 號不是 pipe」而不是「沒有打開」：`main` 的第一行打開 `/proc/self/smaps`，拿到 3 號。改成 browser 拿走 pipe 之後才登記，子 process 各自在進 sandbox 之前登記。
  - kernel 不記名字時，renderer 和 GPU process 一被問就被 seccomp 結束：mimalloc 算 `committed` 時叫 `getrusage`，sandbox 不准。Ubuntu 的 kernel 記名字，所以 CI 走不到這裡。改了作法之後不再問它，有名字的 kernel 也走同一條路。
  - `allocator` 的 `what_is_held_follows_what_is_used` 偶爾失敗（600 次裡 1 次），哪個平台都可能：mimalloc 一次只准一條 thread 歸還，別的 thread 剛好在做時，這次的 `mi_collect` 什麼都不做。改成沒歸還就再要一次，之後 2,000 次都過。只改了測試。
  - `smaps` 整份讀進一個 `String`，讀的途中 mimalloc 自己就多佔了幾 MB。改成一行一行讀。

**macOS，兩台的修改都進來之後**（2027-01-01，接到 `main` 的 `5d8a62239`，整個第 1 段的結尾）：

- `cargo test --workspace` 12,679 個過、1 個失敗、13 個略過；失敗的是上面說過的 `ui` 的那一個，這份沒有動到。打開總帳的 `allocator`、`memory_test.py`、clippy、`cargo fmt --check`、`sanity.py` 的八項和 `protocol_overview.py --check` 都過。
- `python3 scripts/test.py boundary`：84 個情境，沒有非預期的；`--explore 20` 的 20 個新 seed 都過。
- **mutation test**：1b 的 mutant 裡，兩台改到的檔案的 46 個重跑，都抓到，包括 Linux 上沒有差別的「共用記憶體不在 macOS 的總量裡」。
- **YouTube**（`perf`，20 秒）：33 次、每個 process 都有回答，中位數 25 ms，最慢 28 ms。每一秒、每個 process 的「沒算到的」最多 6%（google.com 的 renderer，18.0 MB 裡 −1.1 MB），和兩台改之前一樣。
- **沒有驗證的**：`bench.py memory --against` 還是沒有真的比過兩個版本。這次的編譯到一半就停了。

### 2，2027-01-01，macOS 26.7，Apple M4

**「其他」佔 Rust 在用的多少**（`perf` profile，錄好的頁面，開 10 秒）：

| | YouTube | Wikipedia | GitHub |
| --- | --- | --- | --- |
| browser | 0.0%（6.3 MB） | 0.0%（6.5 MB） | 0.1%（4.4 MB） |
| GPU | 0.0%（2.3 MB） | 0.0%（2.1 MB） | 0.0%（2.9 MB） |
| 頁面的 renderer | 1.0%（77.4 MB） | 0.5%（33.8 MB） | 0.3%（62.0 MB） |
| google.com 的 renderer | 4.7%（1.9 MB） | | |

只標原型的 39 處和每條 thread 時，YouTube 的 renderer 是 13.8%、Wikipedia 是 14.0%。剩下的是誰，用一個暫時的取樣器找（記下「其他」的每一塊的呼叫堆疊，沒有留下）：替 DevTools 留著的樣式表原文、文件的原始碼、建立 script engine 時的表、IPC 的緩衝區、script 呼叫 DOM 時建的東西。

**YouTube 的 renderer 裡在用的 77.4 MB**：樣式表 24.3、樣式 17.2、排版 8.9、DOM 8.7、畫圖的清單 5.9、DevTools 3.8、字 3.4、合成 2.4、IPC 1.1、字型 0.9、其他 0.8、script 0.1。DevTools 的那一份只有接著的時候才有，量的工具自己就接著。

**標的成本**（`perf` profile，renderer 的 CPU，毫秒，中位數）。「沒有標」是把 `part` 和 `drop` 改成什麼都不做；同一個檔案跑兩份，看每次跑差多少：

| 頁面 | 有標 | 沒有標 | 沒有標，第二份 |
| --- | --- | --- | --- |
| 一直配置的測試頁，10 次，總帳關著 | 1861 | 1869 | 1868 |
| YouTube，8 次，總帳關著 | 1162 | 1172 | 1174 |

關著時看不出差別，記憶體也一樣。打開總帳時 YouTube 從 1169 變成 1177（+0.7%，6 次）。

**每一處標有沒有用**：暫時加一個環境變數，一次關掉一處，同一次編譯裡 78 處全部試過。

- 對著一個什麼都用到的頁面（文字、圖片、SVG、canvas、WebGL、影片、worker、IndexedDB、iframe），看每個部分變多少。拿掉了 10 處外層已經標了同一個部分的，`html` 的 7 處改成 renderer 的一處。
- 對著 `memory_usage` 的兩個測試：26 處關掉時測試失敗。其他 52 處只有幾 KB，或是改算給外層的部分，變動比門檻小（`docs/test-gaps.md`）。

**mutation test**：`rfcs/0292-memory-metrics/mutants-2.toml`，27 個：上面那 26 處和 `thread_is`。26 處在上面的開關裡都試過，清單只跑了 5 個確認（base 的那一個、browser 的 main thread、pipe 的 thread、`localStorage`、Viz 的 thread），都抓到。

**和設計不同的地方**（`README.md` 已經改了）：

- 交給 thread pool 的工作不用帶著交出它的人的標：每個 pool 都只做一種工作，標它的 thread 就夠。包住 future 的 `in_part` 也沒有人要用，拿掉了。
- 多了兩個部分：「Storage」（留給下次的資料）和「DevTools」。

**找到的錯誤**：

- 第 13 項決定原本寫 HTTP cache 的內容算在「網路」和「解壓縮」。寫測試時發現只有「網路」：存的是還沒解壓縮的。
- `memory_usage` 第一次寫的門檻是「剛好多那麼多」，偶爾失敗：GC 剛好在那時收掉之前的 DOM 物件。改成九成，兩個測試連跑 40 次都過。

**其他**：`cargo test --workspace` 12,681 個通過、1 個失敗、13 個略過；失敗的是 `ui` 的 `a_language_adds_a_font_of_its_own_if_any`，這台 macOS 上原本就失敗，和這一段無關。`allocator` 打開總帳再跑一次 14 個都過。整個 workspace 的 clippy、`cargo fmt --check`、`sanity.py` 的八項都過。量測工具的七份測試裡，六份都過；`speedometer_test.py` 有一個失敗（`test_the_probe_posts_what_machopo_lacks`），是原本就過時的。

**沒有驗證的**：

- Linux 和 Windows 沒有編過、跑過。`memory_usage` 的門檻在那裡也還沒有看過。

### 3，2027-01-02，macOS 26.7，Apple M4

**每一種有多少**：錄好的七頁的表在 `details.md` 的「錄好的七頁」，之後改了什麼就和它比。

**驗收**：顯示卡在用的裡說不出種類的，七頁都不到兩成，4% 到 13%。第一次量時只有 CNN 過，其他六頁是 25% 到 49%；接到 RFC 0290 進了的 `main` 之後，補上三樣才過：

- **Vello 自己的**，每頁 8 到 13 MB：fork 的 `Player` 說自己有多大（`gpu_bytes`）。一開始只加了 texture，Hacker News 還有 26%；剩下的一半是它上傳用的緩衝區，也一直留著，一起算。
- **圖片**，Stripe 一頁 10 MB：見下面的錯誤。
- **canvas** 自己一種：RFC 0290 之後 2D 的 canvas 也在顯示卡上。

**找到的錯誤和事實**：

- CNN 第一次量時，「其他」佔 77%（96 MB）。用 `vmmap` 看 GPU process 的每一塊，找到是首頁影片的解碼器留著的畫面。有兩個原因：解碼器的畫面沒有算進「影片」；Metal 把一張畫面的兩個平面各算成整塊，說的是實際的兩倍。兩個都改了。第 1 段起 macOS 上有影片的頁面，顯示卡的「在用」因此多報了一倍的影片；「握著」和總量不受影響。
- **圖片一直顯示不到 0.1 MB，是記錯了**：畫 tile 用的圖片只留下 view，帶著記帳的 `Texture` 當場就放掉，而 view 會讓那塊記憶體繼續在。原本以為是畫進 tile 之後就放掉。逐塊列出 Metal 裡還活著的才看到。
- 給 WebGL 的影片的平面算了兩次，「影片」和「WebGL」各一次。
- 設了 `willReadFrequently` 的 canvas 由 main thread 直接畫，它的點陣圖和給頁面看的那一份都沒有標，算在「其他」。原本的測試頁沒有這種 canvas；RFC 0290 之後一般的 canvas 改由顯示卡畫，測試頁要用它才有 renderer 這一側的 canvas，才看到。
- 視窗的 `CAMetalLayer` 的每一張也在驅動的數字裡，所以視窗算成一張乘上有幾張。

**和設計不同的地方**（`README.md` 已經改了）：

- `viz` 的 buffer 不算：只活一個畫面，放掉之後 GPU 還用幾毫秒，記下來的對不上驅動的。

**mutation test**：`rfcs/0292-memory-metrics/mutants-3.toml`，54 個，全部抓到（後來補的 canvas、圖片和 Vello 的是其中 25 個，有 12 個改的是 fork）。第一次跑漏了四個：

- Browser 那一端的 ring 標成訊息：測試只看了 child 那一端，補上。
- 影片除了第一個平面都不跟著變：測試只看了第一個平面，補上。
- Metal 說兩次的，放掉之後還一直扣：測試量的時候顯示卡上沒有別的東西，扣過頭也停在 0，看不出來。先留一塊再量。
- host 替直接通道建的那一塊標成訊息：等價，從清單拿掉。那一塊在這一端建好就放掉，標成什麼都沒有差。

**整段的檢查**（接到 RFC 0290 進了的 `main` 之前）：`cargo test --workspace` 12,690 個過，1 個失敗（`ui` 的 `a_language_adds_a_font_of_its_own_if_any`，這台上本來就失敗）；clippy、`cargo fmt --check`、八項 `sanity.py`、`protocol_overview.py --check` 都過；量測工具的測試只有 `speedometer_test.py` 的 `test_the_probe_posts_what_machopo_lacks` 失敗，也是本來就有的。新的 `the_gpus_and_shared_memory_are_of_kinds` 連跑 12 次都過。

補完上面三樣之後又跑了一次：`cargo test --workspace` 12,893 個過，只有 `ui` 的同一個失敗（`shell` 以外的是在 RFC 0290 的「一批最多八塊」進來之前跑的；接上之後重跑了 `base`、`protocol`、`compositor`、`viz`、`renderer`、`browser` 和 `shell`，4,450 個全過）；clippy、`cargo fmt --check`、八項 `sanity.py`、`protocol_overview.py --check`、`memory_test.py` 都過；`memory_usage` 的三個測試一邊跑 clippy 一邊連跑 12 次都過。fork 的 `wgpu_remote` 12 個過；它的 630 張圖改動前後一模一樣，直接畫和記錄下來再播放都是。

**沒有驗證的**：

- Linux 和 Windows 沒有編過、跑過：`ipc` 兩個平台的 `memory.rs` 和 `channel.rs`、`viz_platform` 的 `PlatformPresenter::buffers`。種類的基準數字也還沒有。
- 真的視窗沒有開過：表裡的都是 headless 的，視窗只有一張。

### 2 和 3，Linux 和 Windows

2027-01-02 把 branch 接到 `main` 的 `7cf96ff39`，讓兩台可以開始。**這兩段在這兩個平台上沒有編過**，第一步可能就要修。兩台各做下面的步驟，結果寫在這一節，各平台一段；找到的錯和修法也寫在這裡，一件事一個改動。作法有得選的，先列選項問過再做。

branch 重寫過歷史，本機有舊的要 `git fetch` 之後 `git reset --hard origin/0292`，先確認沒有自己未提交的東西。`vello` 的 fork 也換了 commit，Cargo 會自己抓。

**Linux 先修一個**：`viz_platform` 的 `linux::shared_texture::tests::what_is_made_is_in_use` 在 CI 上失敗（`0292` 每次 push 都是；第 1 段時沒發現，Fedora 上沒有碰到）。CI 沒有顯示卡，用的是 llvmpipe：它說在用 1,650 MB，多要了 128 MB 的 buffer 之後只多 0.4 MB。看起來它的 `VK_EXT_memory_budget` 說的是整台電腦用了多少，不是這個 process 的【推論，沒有看 Mesa 的原始碼】。這樣在沒有顯示卡的 Linux 上，GPU process 的「顯示卡在用」會是錯的。建議的修法：在 CPU 上畫的 adapter（`VK_PHYSICAL_DEVICE_TYPE_CPU`）當成說不出來，`gpu_memory_in_use` 回 `None`。先照 Mesa 的原始碼確認，再改；`docs/limitations.md` 說 Linux 的顯示卡記憶體的那一條也一起改。

只有這兩個平台會編、這兩段改過的程式：`crates/ipc/src/platform/{linux,windows}/{memory,channel}.rs`、`crates/ipc/tests/it/linux_channel.rs`、`crates/viz_platform/src/linux/{dmabuf,wayland}.rs`、`crates/viz_platform/src/windows/dcomp.rs`。

1. **編得過**：`cargo clippy --workspace --all-targets -- -D warnings`。
2. **測試**：`cargo test --workspace`。先看這幾個，失敗時是平台的程式錯了，還是門檻只適合 macOS，要分清楚：
   - `shell` 的 `memory_usage` 的三個：已知大小的東西算給它的部分，每個 process 的「其他」不到百分之一；顯示卡和共用記憶體的每一種都有。門檻是在 macOS 上定的。過了之後連跑 12 次：`cargo test -p shell --test it memory_usage`。
   - `viz` 的 `counted`：每一種 texture 算成它的種類。
   - `ipc` 的 `a_host_and_a_child_talk`、`direct_between`：共用記憶體的種類。
3. **Rust 的「其他」**（第 2 段的驗收）：`python3 scripts/bench.py memory youtube`，每個 process 的「其他」不到 Rust 在用的一成。一個一個 process 的在 `target/bench/memory/memory.json`。
4. **顯示卡的種類**（第 3 段的驗收），機器空著：`python3 scripts/bench.py memory hackernews --seconds 10`，再換成 `github`、`mdn`、`wikipedia`、`youtube`、`stripe`、`cnn` 各跑一次。每份報告（`target/bench/memory/memory.md`，下一次會蓋掉）都有一欄是空白頁的。錄檔不在 repo 裡，從 macOS 那台複製 `../third_party/recorded_pages/`，或用 `bench.py raster --record` 自己錄。像 `details.md` 的「錄好的七頁」那樣列表。
   - Windows：顯示卡在用的裡，「Other」要不到兩成。空白頁的也列：驅動自己要的比 macOS 多（第 1 段量到空白頁的 GPU process 就握著 76 MB），`wgpu` 在 D3D12 上又是一大塊一大塊要的，所以可能過不了。過不了時說得出剩下的是什麼，再決定要不要補、或改驗收。
   - Windows：`cnn` 有影片，看「Video」有沒有超過驅動說的，也就是「Other」是 0：macOS 上因為兩個數字不是同時讀的，偶爾差一張畫面；每次都是 0 就是算了兩次。
   - Linux：AMD 的驅動說不出在用多少，所以沒有「Other」，只看每一種合不合理，和 macOS 的差在哪裡。有別的顯示卡能說時，和 Windows 一樣看。
   - 兩台都看「Raster」：它是 `vello` 自己說的，每頁應該和 macOS 的差不多（8 到 13 MB）。
5. **真的視窗**：`python3 scripts/bench.py memory --watch about:memory`，開一個網站，改視窗的大小，回來重新整理。「Window」要跟著變，大約是視窗的像素 × 4 bytes × 張數；關掉分頁之後，「Tiles」和「Raster」要降下來。

**Linux**（2027-01-02，Fedora 45，kernel 7.3.9-300.fc45，Ryzen AI 9 HX 370 的 Radeon 890M，Mesa 26.3.2；錄檔用這台 2026-12-29 自己錄的那一份，不是 macOS 的）。五步都做完了。

- **先修的那一個**：照 Mesa 的原始碼確認了，推論是對的。llvmpipe 的 `VK_EXT_memory_budget` 說的「在用」，26.2 以前是整台電腦用了多少（總量減掉 `MemAvailable`；CI 的是 25.2.8），26.3 起改成這個 process 的整個 C heap（`mallinfo2`）加上它自己拿來當顯示記憶體的檔案，和「C 的 `malloc`」重複。兩種都不是顯示卡的，所以照建議的修法，在 CPU 上畫的 adapter 回 `None`。原本的測試只看有沒有增加，改成也確認這種 adapter 說不出來。
- **第 1 步**：clippy 沒有警告，平台的程式不用改就編得過。
- **第 2 步**：`cargo test --workspace` 第一次 12,953 個過、1 個失敗、14 個略過，失敗的是 `the_gpus_and_shared_memory_are_of_kinds`，見下面「找到的 bug」。修好之後 `memory_usage` 的三個連跑 12 次都過，門檻不用改。打開總帳的 `allocator` 都過。
- **第 3 步**：YouTube（20 秒），每一秒、每個 process 的「其他」都不到一成：

| | Rust 在用（MB） | 其他 |
| --- | --- | --- |
| browser | 5.4 | 0.0% |
| GPU | 2.3 | 0.0% |
| youtube.com 的 renderer | 78.6 | 1.7% |
| google.com 的 renderer | 1.9 | 4.7% |

  其他六頁也都不到一成，最多的是 CNN 的 renderer 6.7%（116.7 MB 裡 7.8），沒有查是誰的。

- **第 4 步**，`perf` profile，headless，打開總帳，10 秒，每頁一次。單位 MB，格式和 `details.md` 的「錄好的七頁」一樣：

| | Hacker News | GitHub | MDN | Wikipedia | YouTube | Stripe | CNN |
| --- | --- | --- | --- | --- | --- | --- | --- |
| process 有幾個 | 3 | 3 | 4 | 3 | 4 | 4 | 28 |
| 總量 | 115 | 310 | 318 | 233 | 544 | 433 | 1,496 |
| Rust | 68／14 | 203／66 | 210／64 | 157／43 | 274／88 | 231／66 | 597／190 |
| V8 | 5／3 | 44／23 | 35／22 | 20／13 | 125／82 | 80／62 | 332／168 |
| C 的 `malloc` | 21／13 | 38／21 | 38／23 | 33／20 | 109／38 | 63／29 | 348／295 |
| 程式自己的 | 24 | 24 | 32 | 24 | 32 | 32 | 214 |
| `ArrayBuffer` | 0 | 1／0 | 1／0 | 1／0 | 1／0 | 21／10 | 6／0 |
| DOM 的 heap | 4／0 | 7／2 | 14／6 | 6／3 | 13／5 | 11／2 | 98／5 |

顯示卡在用的，各種類（驅動說不出總共多少，所以沒有「其他」；不在總量裡）：

| | 空白頁 | Hacker News | GitHub | MDN | Wikipedia | YouTube | Stripe | CNN |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| tile | 0.8 | 4.5 | 5.7 | 9.8 | 8.2 | 10.2 | 13.4 | 6.6 |
| canvas | 0 | 0 | 0 | 0 | 0 | 0 | 8.9 | 0.1 |
| 畫它們用的（Vello 的） | 0 | 6.2 | 10.6 | 9.0 | 8.0 | 11.0 | 11.5 | 11.9 |
| 留著再用的 texture | 0.8 | 4.2 | 4.1 | 11.0 | 11.7 | 7.5 | 10.7 | 15.2 |
| 圖片 | 0 | 0 | 0.1 | 0 | 0.2 | 0.6 | 9.9 | 0 |
| render pass | 0 | 0 | 1.9 | 0 | 0 | 0 | 6.7 | 0 |
| 視窗（headless 只有一張） | 1.8 | 1.8 | 1.8 | 1.8 | 1.8 | 1.8 | 1.8 | 1.8 |
| 影片 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 40.4 |
| WebGL | 0 | 0 | 0 | 0 | 0 | 0 | 8.6 | 1.9 |
| 加起來 | 3.4 | 16.7 | 24.1 | 31.5 | 29.9 | 31.0 | 71.7 | 77.9 |

  - 每一種都和 macOS 的差不多。「Raster」6.2 到 11.9，Hacker News、GitHub 和 MDN 比 macOS 少約 1.5，其他四頁差不到 0.5。Stripe 的 WebGL 少 3.3，沒有查。
  - **CNN 的 C 的 `malloc` 在用 295 MB，macOS 是 68**。多的在 cnn.com 的 renderer（233 MB），是它的幾部 H.264 影片：這台用 CPU 解，Fedora 的 `libavcodec` 交給 OpenH264。用一個記下每一塊的呼叫堆疊的小工具看（關掉 sandbox 跑一次，沒有留下），那時還在的 222 MB 裡，OpenH264 自己的有 162（6 個解碼的 context，各留著自己的畫面），`libavcodec` 交出來的畫面 52。macOS 由系統在 GPU process 裡解，所以沒有。離開那一頁就放掉。
  - CNN 的直接通道 map 了 304 MB（兩端各算一次），比 macOS 的多：cnn.com 的 renderer 是 52 MB，其他 25 個各 4 MB。多的 48 MB 應該是 CPU 解出來的畫面送去 GPU process 用的【推論，沒有逐塊看】。
  - CNN 有 25 個小的 renderer「沒算到的」超過一成，都是負的 3 到 6 MB，看起來和第 1 段時 google.com 的那一個同一個原因。
- **第 5 步**（使用者操作視窗，從 `about:memory` 開 YouTube、改大小、最大化、再回來關掉它的分頁；螢幕 2256 × 1504，scale 1.33）：355 秒每秒都有記到，中位數 8 ms，最慢 66 ms，關掉視窗後有 `watch.md`。
  - **「Window」跟著大小和張數變**：一開始每張 5.3 MB（1365 × 1024），兩張時 10.7，三張時 16.0；最大化時兩張 24.4；改小之後三張 14.2。
  - **關掉 YouTube 的分頁之後，「Tiles」從 68.3 降到 28.9 MB，總量從 589 降到 222**。最後還有 24.7，比一開始的 12.0 多，是 `about:memory` 自己捲動過：headless 用錄好的 YouTube 照樣做一次，捲動讓它從 9.4 變成 15.1，關掉 YouTube 再重新整理就回到 9.4。
  - **「Raster」在關掉時沒有變，因為切到別的分頁那時就放掉了**：10.0 降到 6.2，剩下的是看得到的那一頁的。
  - 「留著再用的 texture」關掉之後還有 24 到 32 MB，不會隨時間變少，是已經知道的限制（`docs/limitations.md` 的「Viz、GPU 和記憶體」）。
  - 改過大小之後，沒算到的：browser 和 GPU process 最多 4%，YouTube 的 renderer 3%，google.com 的 13%（33 MB 裡 4.1），`about:memory` 的有一秒 16%，都是負的，原因和第 1 段一樣。剛開的 renderer 有幾秒「其他」是 19%，那時它的 Rust 一共只有 0.4 MB。
- **問一次要多久**：headless 的七頁，中位數 6 到 12 ms，最慢的一次是 CNN 的 203 ms，每一次都有回答。
- **mutation test**：`python3 scripts/test.py mutate rfcs/0292-memory-metrics/mutants-3-linux.toml`，6 個都抓到。dmabuf 的視窗「有幾張」原本沒有測試，補在 `a_gpu_processs_buffers_are_taken_by_the_compositor`。
- **找到的 bug**，修好了：
  - **驅動說不出用了多少時，「GPU」整列都不見，底下的種類也跟著不見**，所以第 3 段做的在 AMD 的 Linux 上一個都看不到。種類本來就有回報，是 `about:memory`、`Machopo.getMemory` 和 `bench.py memory` 各自看到總數沒有就略過。改成照樣列出來，總數是「–」，沒有「Other」。
  - `browser` 的 `the_kinds_are_under_the_gpus_and_shared_memory` 只適合 macOS：它找的那一列，在 Linux 上寫的是「GPU (not in the total)」。頁面是對的，只改了測試。CI 上和先修的那一個一起失敗，上面沒有寫到。
- **改完之後**：`browser`、`viz`、`viz_platform` 和 `shell` 3,327 個過、1 個失敗、12 個略過；clippy、`cargo fmt --check`、八項 `sanity.py`、`protocol_overview.py --check` 和 `memory_test.py` 都過。失敗的是 `shell` 的 `frame_ancestors_violation_replays_on_late_log_enable_and_clears`，和這份無關，第一次整套跑時是過的，之後連跑 60 次也都過：browser 印「[console] …」分三次寫進 stderr（`web_contents.rs` 的 `eprintln!`），GPU process 的一行 log 剛好插在文字和換行中間。沒有修。
- **沒有驗證的**：驅動說得出用了多少的 Linux 顯示卡（Intel、NVIDIA）。

**Windows**（2027-01-02，Windows 11 26300，Radeon RX 7900 XTX；頁面用這台 2026-12-31 自己錄的那一份）。五步都做了。第 4 步的兩成沒有過，也不可能靠補種類過，所以多加了一種、改了驗收（`README.md` 的第 16 項決定）。

- **第 1 步**：一開始編不過，改好之後沒有警告。`ipc` 的 `windows/channel.rs` 自己有一個叫 `Kind` 的型別（讀還是寫），和這一段加進來的同名；改叫 `Direction`。
- **第 2 步**：`memory_usage` 有兩個測試要改，都是測試假設的不成立，不是算錯。測試頁的 canvas 只在載入時畫一次，這裡的 GPU process 開得比較慢，那時還沒說它會畫 canvas，就留在 CPU 上。兩個都改成一直重畫。
  - `the_gpus_and_shared_memory_are_of_kinds` 每次都失敗，少了「canvas」那一種。
  - `little_is_nobodys` 只在電腦忙的時候失敗（整套跑的時候碰到一次；四份同時跑、旁邊佔著四分之三的 CPU 時，40 次裡 8 次），GPU process 的「Canvas」只有 288 bytes。中途才搬到顯示卡上的 canvas 用的也比較少（2.6 萬 bytes，一開始就在的是 9.6 萬），所以那一項的門檻從 4 萬降到 1.2 萬；故意把它標成「Raster」時照樣抓得到。
  - 改好之後，同樣的負載下兩個各 40 次都過，三個測試連跑 12 次都過。
  - 接上 Linux 那幾個 commit 之後，`cargo test --workspace` 12,934 個過、1 個失敗（就是 `little_is_nobodys`）、13 個略過。修好之後只重跑了 `shell`，1,592 個都過。clippy、`cargo fmt --check`、八項 `sanity.py`、`protocol_overview.py --check` 和 `memory_test.py` 都過。
- **第 3 步**：過。YouTube 上每個 process 的「其他」最多是 Rust 在用的 4.9%（google.com 的 renderer，1.8 MB 裡的），主要的 renderer 是 1.0%。七頁裡最多 6.2%（CNN 的小 renderer）。
- **第 4 步**：「Raster」是 6.3 到 11.9 MB，和 macOS 差不多。**「其他」第一次量是 71% 到 81%，空白頁 95%，沒有過**。用一份印出 `wgpu` 每一塊的臨時版本再跑一次，拆開來是（MB，那一次的總數和表裡的差一點）：

| | 空白頁 | Hacker News | GitHub | MDN | Wikipedia | YouTube | Stripe | CNN |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 驅動說在用的 | 71.4 | 98.3 | 118.2 | 116.3 | 134.1 | 131.5 | 210.7 | 217.7 |
| 說得出種類的 | 3.4 | 19.1 | 28.0 | 30.0 | 32.1 | 32.1 | 57.0 | 68.2 |
| `wgpu` 的 descriptor 表 | 30.3 | 30.3 | 30.3 | 30.3 | 30.3 | 30.3 | 30.3 | 30.3 |
| `wgpu` 要了還空著的 | 6.9 | 12.2 | 13.5 | 5.8 | 10.8 | 10.6 | 47.9 | 55.2 |
| 我們配的，沒有標 | 1.7 | 4.7 | 10.5 | 8.2 | 9.1 | 9.3 | 11.0 | 22.5 |
| 驅動自己的 | 29.1 | 32.0 | 35.9 | 42.0 | 51.8 | 49.2 | 64.5 | 41.5 |
| 驅動自己的佔在用的 | 41% | 33% | 30% | 36% | 39% | 37% | 31% | 19% |

  - 「驅動自己的」是減出來的。空白頁的 29 MB 照先後看：我們還沒建立 device 就有 9.5；第一批 shader 在編的時候多了約 14；送出第一個 frame 時多 2.4。
  - 「我們配的，沒有標」是上傳用的緩衝區、每個 bind group 一塊 64 KiB 的索引、`wgpu` 填零用的那些。
  - 就算前面三列都標出來，光是驅動自己的就有六頁超過兩成。
  - **加了「Reserved」**：表裡 descriptor 表和空著的那兩列合成的一種。被問到時才向 `wgpu` 讀；表的大小是格數乘上驅動說的一格多大，在這張顯示卡上用幾個 device 對過，真的有那麼大。軟體繪圖（WARP）的表驅動沒有算進來，所以說 0。
  - **重量之後「其他」是 29% 到 49%，空白頁 43%**（表在 `details.md` 的「錄好的七頁」）。空白頁的「Reserved」是 37.4 MB，「其他」從 68.0 降到 30.6，和上面拆開來的對得上。剩下的是驅動自己的，和我們配的、沒有標的那些；後者在七頁上佔在用的 5% 到 10%。
  - CNN 沒有照步驟做：它的影片會在顯示卡上解碼，驅動出錯時整台電腦可能要重開機，要先問過人才跑，所以先關掉了。六次的「其他」都是 164.6，沒有 0，但走的不是要驗的那條路：**解碼器的畫面有沒有算兩次，在 Windows 上還沒有驗證**。
- **第 5 步**：過。不是用手開 `about:memory`，是用程式開真的視窗、改大小、關分頁，讀同一份數字（`Machopo.getMemory`）；頁面是 Wikipedia 的一篇。「視窗」在每一種大小都正好是像素 × 4 bytes × 3 張：

| 視窗裡面的大小 | 1536×1152 | 1878×1144 | 1378×944 | 878×644 |
| --- | --- | --- | --- | --- |
| 「視窗」（MB） | 20.2 | 24.6 | 14.9 | 6.5 |

  - 關掉分頁後一秒，「tile」從 68.8 降到 26.2 MB，「Raster」從 9.1 降到 6.8。
  - 來回改大小 44 次時，「tile」從 33 長到 53 到 60 MB 就停住，視窗變小也不會降，要關掉分頁才降。「其他」後半慢慢長，30 次約多 8 MB，會不會停沒有看出來，也沒有查。
- **mutation test**：`rfcs/0292-memory-metrics/mutants-3-windows.toml`，`ipc` 在 Windows 上的共用記憶體和「Reserved」，11 個都抓到。改了名字的那一行讓 1b 的 `the driver isn't asked` 對不上，更新之後也抓到。1a 和 1b 還有 5 個更早就對不上現在的程式，沒有動。
- **加了「Reserved」之後再跑一次**：`cargo test --workspace` 12,937 個過、0 個失敗、13 個略過；`memory_usage` 用軟體繪圖（`MACHOPO_GPU_ADAPTER=cpu`）也過；clippy、`cargo fmt --check`、八項 `sanity.py`、`protocol_overview.py --check` 和 `memory_test.py` 都過。`base`、`ipc`、`viz_platform` 和 `viz` 在 Linux 和 macOS 上編得過（在這台上用 clippy 看的，沒有跑）。
- **沒有驗證的**：上面說的解碼器的畫面；別的顯示卡；「Reserved」在 Linux 和 macOS 上沒有跑過（Linux 上應該有空著的那一半，macOS 上應該沒有這一種）；視窗張數的那一行（`windows/dcomp.rs` 的 `buffers`）沒有自動測試，只有第 5 步看過。

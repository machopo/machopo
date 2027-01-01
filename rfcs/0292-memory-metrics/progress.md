# RFC 0292 的進度：每個 process 的記憶體用在哪裡

<!-- 設計理由寫在 README.md，原型量的數字寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2027-01-01

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a. 記帳的 allocator：`allocator`、`base::memory`，准許 `unsafe` 的 crate 從六個變七個 | ✅ macOS | 2027-01-01 |
| 1b. 總量和大類、收集的路、`about:memory`、`bench.py memory` | ✅ macOS | 2027-01-01 |
| 1c. 第 1 段在另外兩個平台上跑，照「1c」的步驟 | 🚧 | |
| 　1c-1 Linux | ⬜ | |
| 　1c-2 Windows | ✅ | 2027-01-01 |
| 2. 總帳的標，所有 process | ⬜ | |
| 3. 細查最大的幾個部分 | ⬜ | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 總帳和留著的每一塊加起來完全相等：幾條 thread 替不同的部分配置、改大小、互相交換、釋放、結束之後 | `cargo test -p allocator the_ledger_is_exact` |
| 一塊算給要它的工作，長大縮小、換 thread 釋放都還是它的 | `cargo test -p allocator`，`cargo test -p base --lib memory` |
| 內容、對齊、要零的都沒有被多的那個 byte 弄壞；太大的回失敗 | `cargo test -p allocator` |
| 沒打開時，每一塊和 mimalloc 給的一樣大，也說得出「沒有記」；別的值不算打開 | 同上的 `without_a_ledger`、`another_value` |
| thread 比份數多時照樣準 | `cargo test -p base --lib it_is_exact_with_more_threads` |
| async 的工作只有輪到它時才算它的；標不准橫跨 `.await` | `cargo test -p base --lib a_future_is_in_its_part`，clippy（`clippy.toml` 的 `await-holding-invalid-types`） |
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
| 錄好的 YouTube 頁上，每個 process 的「沒算到的」不到總量的一成，超過的說得出剩下的是什麼 | `about:memory` 或 `bench.py memory`；macOS 見下面，Linux 和 Windows 在 1c |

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
4. **「握著」的來源**（「待決定」第 2 條）：
   - Linux：`grep -c anon:mimalloc /proc/<renderer 的 pid>/smaps` 不是 0，表示 kernel 記名字。是 0 時用的是 mimalloc 的 `committed`，它不會減少，寫下 kernel 的版本和發行版。
   - Linux：每個 process 都要有 Shared memory 和 Program 這兩列，sandbox 裡的 renderer 也要：`smaps` 是進 sandbox 之前打開的。顯示卡那一列有沒有，看驅動有沒有 `VK_EXT_memory_budget`。
   - Windows：每個 process 都要有總量（不能是「The system doesn't say how much it has」）。離開 YouTube 之後，Rust 握著的要下降，才表示 `committed` 可以用。
5. **問一次要多久**（「待決定」第 1 條），機器空著、不要同時編譯：下面兩個各跑一次，記報告裡「Asked … times」那一行，和有沒有「Busy threads」那一行。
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

做完時更新這幾處：上面的步驟表，`docs/limitations.md` 裡 `about:memory` 和 `bench.py memory` 看不到的那幾條，`details.md` 的「各平台的資料從哪裡來」，和改了的 crate 的 README 和 `soundness.md`。

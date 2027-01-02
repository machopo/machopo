# allocator

`machopo` 執行檔裡 Rust 那一側的 allocator：mimalloc，需要時加上一本總帳，記著每個部分（排版、樣式、圖片……）各用了多少記憶體。對應 Chromium 的 `base/allocator`。

它是 `GlobalAlloc`，所以可以寫 `unsafe`，論證在 `soundness.md`。部分的名字、「這條 thread 正在做什麼」的標和總帳的數字在 `base` 的 `memory`，那裡不需要 `unsafe`；要標或要讀數字的 crate 只依賴 `base`。

## 用法

```rust
#[global_allocator]
static GLOBAL: allocator::Allocator = allocator::Allocator;
```

只有 `shell` 的 `machopo` 這樣寫。每個 process 另外登記兩件事：「握著」的數字（見「握著多少」；在 Linux 上它會打開一個檔案，所以子 process 在進 sandbox 之前登記，browser 在拿走 `--remote-debugging-pipe` 的 3 和 4 號 descriptor 之後），和閒著的 thread 怎麼把記憶體還回去（見「閒下來時還回去」）：

```rust
let _allocator = allocator::register_memory_dump_provider();
base::memory::set_collector(allocator::collect_thread);
```

其他 crate 的測試用平台的 allocator，總帳永遠是關的。

標和讀：

```rust
use base::memory::{self, Part};

let _part = memory::part(Part::Layout);     // 到這個範圍結束，這條 thread 要的都算排版的
memory::thread_is(Part::Raster);            // thread pool 的 thread：除非裡面另外標，都算它的
match memory::usage() {
    Some(usage) => usage.of(Part::Layout),  // bytes，照程式要的大小
    None => …,                              // 沒有記，不是 0
}
```

**什麼時候要標**：

- 開了新的 thread：第一行標它做的是什麼。
- main thread 上有了一種新的工作（不是現有的部分裡面的）：在它開始的地方標。
- 在別的部分裡面做、但要分開看的（排版裡排字、解析文件時解析樣式表）：在那個函式開始的地方標，裡面的優先。
- 外層已經是同一個部分的不用標。標不能跨過 `.await`：tokio 這種 thread 輪流跑很多工作的，用 `thread_is` 標它的 thread。

忘了標的會算到外層的部分，外層也沒有時算到「Other」。`shell` 的 `memory_usage` 測試有一個什麼都有一點的頁面，任何 process 的「Other」超過百分之一就失敗。

## 總帳

- **`MACHOPO_MEMORY_PARTS=1` 打開**，其他值和沒設都是關著。`MACHOPO_` 開頭的會傳給每個 process。第一次配置時讀一次，之後不變：一塊怎麼配置的，就要怎麼釋放。
- **開著時每一塊多要一個 byte**，寫在最後，說它是哪個部分的。釋放時 Rust 會給那一塊的大小，所以不用問 mimalloc 就找得到。
- **長大、縮小的留在原本的部分**，不管當時在做什麼。
- **關著時和直接用 mimalloc 一樣**，只多看一次開關。
- 每條 thread 記自己的，讀的時候加起來。讀的時候別的 thread 不會停，所以它們正在要和正在放的可能只算到一半；都停下來時一個 byte 都不差。前 127 條 thread 之後的共用一份，用 atomic 加，慢一點，一樣準。
- C++ 那一側（V8、Skia）不經過這裡。

## 握著多少

`usage.rs`：這個 process 的記憶體，系統分得出是誰的那幾類，交給 `base::memory_dump`。allocator 握著的比在用的多：放掉的會留一會，一頁裡只要有一塊還在，整頁都在。

| | macOS | Linux | Windows |
| --- | --- | --- | --- |
| Rust 握著的 | 名字（標籤）是 241 的區段裡寫過的頁 | `smaps` 裡沒有名字的區段中，mimalloc 說是它的（`mi_is_in_heap_region`） | mimalloc 的 `committed` |
| C 的 `malloc` 握著的 | 名字是它那幾個的區段 | `mallinfo2`（glibc） | `HeapSummary` |
| C 的 `malloc` 在用的 | `malloc_zone_statistics` | 同上 | 同上 |
| 顯示卡 | 系統記的 graphics、media 和 purgeable（`IOSurface` 是 purgeable） | 驅動說（`viz_platform`） | 自己的區段裡 write-combined 的 |
| 碰過的共用記憶體 | 沒有名字、和別人共用的區段 | `/memfd:` 的 | 沒有 |
| 程式自己的資料和 stack | 檔案裡寫過的頁，和 stack | 同左；thread 的 stack 要 glibc 取了名字、kernel 也記著才算得到 | 執行檔裡可以寫的頁，和有 guard page 的區段（stack） |

- **mimalloc 自己的 `committed` 在 macOS 和 Linux 上不會減少**：還給系統的它照樣算著，所以問系統。Linux 上也不能問它：算的時候會叫 `getrusage`，sandbox 裡的 process 會因此被結束。
- **Linux 不靠區段的名字認 mimalloc**：匿名記憶體的名字要 kernel 開了 `CONFIG_ANON_VMA_NAME` 才有，Fedora 的沒有開。mimalloc 一次向系統要 1 GiB，和別人的區段隔開，所以區段裡只要有一個位址是它的，整段都是它的。有名字的 kernel 上也這樣問，兩種走同一條路。
- `smaps` 一行一行讀：整份讀進來的話，讀的時候自己就多佔了 Rust 的記憶體。
- **標籤 241 是我們選的**：mimalloc 預設的 100 和顯示卡的驅動一樣，分不開。在第一次配置之前設好。
- **Windows 上 mimalloc 的頁用到哪裡、向系統要到哪裡**（`mi_option_page_commit_on_demand`；mimalloc 預設整頁先要足）：每條 thread 的每種大小各有自己的頁，放 84 到 512 KB 的一頁是 4 MB，而 Windows 把要了的都算進去，碰過沒有都一樣。另外兩個平台只算碰過的，不用設。`MIMALLOC_PAGE_COMMIT_ON_DEMAND=0` 改回整頁先要足。升級 mimalloc 時選項的號碼可能會變，變了就編不過（`PAGE_COMMIT_ON_DEMAND`）。
- **Linux 上不跟系統要 2 MB 的大頁**（mimalloc 的 `no_thp`；它預設會要）：要了的話，一頁裡只有幾個 byte 也佔 2 MB，空白頁的三個 process 因此多佔約 50 MB。Chromium、Firefox 和 WebKit 的 allocator 也不要。系統設成一律給的（`/sys/kernel/mm/transparent_hugepage/enabled` 是 `always`）照樣會給，那時用 `MIMALLOC_ALLOW_THP=0` 關掉。
- macOS 和 Windows 上走一遍所有區段，macOS 的 renderer 有上萬個，要幾毫秒，所以在收集的 thread 上做。
- **Windows 的區段沒有名字**，照它怎麼來的分。總量（private bytes）把要了的都算進去，寫過沒有都一樣，所以這裡也是。

## 閒下來時還回去

mimalloc 的每條 thread 有自己的頁。別的 thread 釋放它的東西時只記在那一頁上，等它下次要記憶體時才收；它去睡了就一直握著。這件事只有它自己能做，所以會睡著的 thread 在睡了 `base::memory::IDLE`（1 秒）之後叫一次 `base::memory::collect_thread()`，做完就一直睡到又有事做。大家放掉、還沒還給系統的頁，它也一起還：

- Chromium 的 thread pool 也這樣（`WorkerThread::Delegate::WaitForWork`，閒 1 秒叫 `ThreadCache::PurgeCurrentThread`），main thread 由 `MemoryReclaimer` 排 task。Chromium 開著的第一分鐘不做，我們沒有這一條。
- 做了的：renderer 的 main thread（`InternalTask::CollectMemory`）、`ipc` 的 `IoLoop` 的每一條（三種 process 的 IO thread，還有聲音的 `AudioIOThread` 和 `AudioDeviceThread`）、`NetworkService`（`net` 的 `idle_memory`）。
- 新的 thread 從別的 thread 拿大塊的東西、或把大塊的交出去，而且常常睡著時，才值得加。加的時候不能每秒醒來看：閒著的 process 不該用電。
- 沒有登記的執行檔（測試）叫了什麼都不做。在 trace 裡是 `CollectThreadMemory`。

## 測試

```sh
cargo test -p allocator
python3 scripts/test.py allocator miri   # 改了 `unsafe` 時：同一批測試在 Miri 底下，兩種 aliasing 的模型各一次
```

Miri 的那一項要在 macOS 或 Linux 上跑：Miri 的 Windows 沒有 `getenv`，第一次配置就停。`usage.rs` 只問系統，Miri 都不看。

要總帳的測試在自己的 process 裡跑（`with_ledger`）：開不開由第一次配置決定，而且別的測試的配置不能混進來。「握著多少」的測試共用一次登記：登記兩次，每個數字都會是兩倍。

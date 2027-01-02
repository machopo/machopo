# RFC 0292：每個 process 的記憶體用在哪裡

- 開始日期：2027-01-01
- 狀態：🚧 已排程：2027-01-01
- 細節：`details.md`；進度：`progress.md`

## 摘要

machopo 自己說得出每個 process 用了多少記憶體、用在哪裡，需要時才收集，分三層：process 的總量、大類（V8、`ArrayBuffer`、Rust、C 的 `malloc`、DOM 的 heap、顯示卡、共用記憶體、程式自己的，各分「在用」和「握著」）、各部分（樣式、排版、圖片、tile、HTTP cache……）。

各部分用一本**總帳**記：在每種工作的入口標「正在做什麼」，Rust 的每一塊記憶體都算給當時的工作，加起來就是 Rust 的總量。不是 Rust 的裡面，顯示卡和共用記憶體再拆成**種類**（tile、圖片、WebGL……）。對不起來的差額固定列成「沒算到的」。macOS、Linux 和 Windows 從第 1 段就一起做。

這份 RFC 只負責量，不負責省。

## 動機

2027-01-01 在 macOS 上量（`0328806c0`，`details.md` 的「量到的」）：剛開的 `about:blank` 合計 121 MB，Google 地圖約 1.09 GB，YouTube 最高 1.29 GB，離開之後回到空白頁還剩 302 MB。要回答「為什麼」，現在碰到三個問題：

- **只看得到大類**：YouTube 的 renderer 是 372 MB，分得出 V8 139 MB、Rust 136 MB、C++ 78 MB，再往下就沒有了。Rust 的那 136 MB 裡樣式、排版、圖片各佔多少，沒有工具答得出來。
- **分不出在用的和空著的**：離開 Google 地圖後，browser process 約 120 MB 裡真正在用的 Rust 記憶體只有約 10 MB。這是另外編了一個診斷用的版本才知道的。
- **查的工具只有 macOS 有**：`footprint`、`vmmap`、`heap`、`malloc_history` 都搬不到 Linux 和 Windows。`scripts/bench/common.py` 的 `peak_memory` 三個平台都能讀，但只有一個最高的總量。

目標：

1. 三個平台上，用同一個指令或同一頁看到每個 process 的總量和大類。
2. Rust 的記憶體加起來等於總量，九成以上說得出是哪個部分的。
3. 「在用」和「握著沒還」分開，看得出是需要這麼多，還是沒還給系統。
4. 沒有人要看的時候，不多花看得出來的時間和記憶體。
5. 每加一個功能，都看得出它多用了多少，而且多半不必為它另外寫什麼。

要解決的 `docs/limitations.md` 裡的限制：無。

**不在範圍內**：

- 減少用量。量到的拿去排之後的工作。
- 記每一次配置的呼叫堆疊（heap profiler）。用來追「其他」很好，但要特製版本，另外考慮。
- 給網頁的 API（`performance.measureUserAgentSpecificMemory()`）。
- 把數字傳到別的地方。全部只留在這台電腦。

## 設計概要

開發的人看到的樣子（數字是示意）：

```text
renderer  https://www.youtube.com            總量 372 MB（最高 372）
  V8                在用  59    握著 139
  Rust              在用 118    握著 136
    圖片                    41
    樣式                    28
    排版                    24
    字型和排好的字          16
    其他                     9
  C 的 malloc       在用  61    握著  70
  DOM 的 heap       在用   6    握著   8
  共用記憶體        在用  12    握著   4
    直接通道的訊息           8
    data pipe                4
  程式自己的                8
  沒算到的                  7
```

讀法：

- **總量**是作業系統說的，和 macOS 的「活動監視器」是同一種數字。
- **在用**是要了還沒放的，**握著**是它實際佔著系統多少。握著的多出來的，就是用完了沒還的；在用的比較多時，是要了還沒寫過的（共用記憶體和顯示卡常見）。
- **其他**是 Rust 裡沒有標到的：知道有這麼多，不知道是誰的。它變大，就是有入口沒標。
- **沒算到的**是總量減掉所有大類：系統、驅動和其他沒有來源可以問的。

不同平台的總量定義不同，不拿來互相比較；比的是同一個平台上改之前和改之後。

## 詳細設計

### 第一層：總量

由 Browser process 照 pid（Windows 是它手上的 handle）去讀，被 sandbox 關著的 process 不必自己讀。取法照 Chromium 的 `os_metrics_*.cc`：

| 平台 | 現在的量 | 最高 |
| --- | --- | --- |
| macOS | `proc_pid_rusage` 的 `ri_phys_footprint` | `ri_lifetime_max_phys_footprint` |
| Linux | `/proc/<pid>/status` 的 `RssAnon` + `VmSwap` | `VmHWM`（含共用和檔案的頁，所以比現在的量多算） |
| Windows | private bytes（`GetProcessMemoryInfo` 的 `PrivateUsage`） | `PeakPagefileUsage` |

平台的呼叫放在 `ipc::platform`：讀別的 process 的呼叫，machopo 本來就只在 `ipc` 裡做，`unsafe` 也准許放在那裡。

### 第二層：大類

每個 process 自己回報。

| 大類 | 怎麼取得 | 三個平台 |
| --- | --- | --- |
| V8 | `Isolate::GetHeapStatistics()`，每個 isolate（worker 也是） | 一樣 |
| `ArrayBuffer` | `bindings` 自己的配置器（`sandbox_allocator`）。它直接向系統要頁，不在 V8 的 heap，也不經過 mimalloc | 一樣 |
| Rust（mimalloc） | 握著的：macOS 問系統 mimalloc 標籤的區段，Windows 用它的 `committed`，Linux 看 `smaps` 裡哪些區段 mimalloc 說是它的（第 10 項決定）；在用的是第三層總帳的總和，總帳沒開時沒有這個數字 | 握著的各寫一份 |
| DOM 的 heap（elise） | `elise::Heap::stats()` 的 `used_bytes`、`committed_bytes`。它自己向系統要頁，不經過 mimalloc，所以是另一類 | 一樣 |
| C 的 `malloc`（C++ 也走它） | 在用的：macOS 的 `malloc_zone_statistics`、glibc 的 `mallinfo2`、Windows 的 `HeapSummary`。握著的：macOS 問系統，其餘兩個同一個呼叫就有 | 各寫一份 |
| 顯示卡 | macOS：握著的是系統替這個 process 記的（`task_info`），在用的是 `MTLDevice.currentAllocatedSize`。Windows：握著的是自己的區段裡 write-combined 的那些，在用的是 `IDXGIAdapter3::QueryVideoMemoryInfo`。Linux 的 `VK_EXT_memory_budget` 算握著的 | 各寫一份，驅動的放 `viz_platform`，和現有的 `gpu_memory` 一起 |
| 共用記憶體 | 在用的：這個 process map 了的。握著的：它真的碰過的頁（macOS 和 Linux 問系統，Windows 沒有） | 在用的一樣 |
| 程式自己的 | 執行檔和函式庫寫過的資料，和每條 thread 的 stack（都問系統；Windows 上可以寫的全部都算，寫過沒有分不出來，總量也是這樣算） | 各寫一份 |

- **每一類要說自己在不在總量裡**（`is_in_total`）：顯示卡和共用記憶體在 macOS 的總量裡；Windows 的總量有顯示卡、沒有共用記憶體；Linux 的兩個都沒有。不在總量裡的照樣列出來、標明，也不拿去減「沒算到的」。原本以為 Windows 的總量也沒有顯示卡的，在裝置上量到的相反（第 8 項決定）。
- **共用記憶體照系統的算法，兩邊都算**，不照 Chromium 只記在一個 process 上：macOS 的總量本來就把碰過的頁算給每一個碰的人，只記一邊的話另一邊會對不起來。所以各個 process 的共用記憶體不能直接相加當成佔了多少。
- **「程式自己的」是量了才加的**：macOS 上每個 process 有 10 MB 左右，空白的 renderer 有四成是它，沒有這一類就全落在「沒算到的」。

### 第三層：各部分

#### 總帳：標「正在做什麼」

```rust
let _part = memory::part(Part::Layout); // 排版的入口
```

從這一行到 `_part` 離開範圍，這條 thread 要的 Rust 記憶體都算在排版。

- **裡面的優先**：排版中去解一張圖片，就算給圖片；做完回到排版。
- **每一塊只屬於一個部分**：每一塊多要一個 byte，在最後面寫上它是哪個部分的。釋放時 Rust 會給那一塊的大小，所以找得到那個 byte，在別條 thread 上釋放也一樣。這樣不會重複算，外部的 Rust 函式庫要的也算得到。
- **數字每條 thread 記自己的**，要看時才加起來，所以 thread 之間不搶。
- **預設關著**，用環境變數 `MACHOPO_MEMORY_PARTS=1` 打開（和 `MACHOPO_TRACE` 一樣）。第一次配置時就要知道開不開，比解析命令列早，所以不做成命令列的參數；`MACHOPO_` 開頭的本來就會傳給每個 process。中途打不開，因為之前要的那些塊沒有記號。關著時標還是會設，只是沒有人記。
- **`Vec` 長大時留在原本的部分**，不跟著當時在做的事搬走。
- **新功能多半不用做什麼**：在現有的入口裡面加的，自動算進去。全新的部分在入口加一行；忘了會算到叫它的部分或「其他」，由測試抓（見「測試」）。
- **名字照網頁的概念取**（「圖片」「字型」），不照函式庫，換掉實作之後前後還能比。

| process | 部分 |
| --- | --- |
| renderer | DOM（script 叫它做的也算）、script（跑 script 要的；script 自己的物件在 V8）、樣式表、樣式、排版、畫圖的清單、排好的字、字型、圖片、canvas、合成、tile、媒體、IPC |
| GPU process | 組合畫面（Viz）、畫 tile、WebGL（算在 canvas）、媒體、IPC |
| browser process | 介面、網路、解壓縮、HTTP cache 的索引、留給下次的資料（cookie、`localStorage`、IndexedDB、網站的設定）、字型、IPC |
| 有人接上 DevTools 時，每個 process | 替它留著的 |

入口一共 78 處：一半是 thread 開始的地方，一半是 main thread 上每種工作開始的地方。**thread 和 async 的工作要特別處理**：

- **每條 thread 開始時標一次**（thread pool 用 `memory::thread_is`，因為它的工作沒有共同的範圍可以包）。原本想讓交給 pool 的工作帶著交出它的人的標，做的時候發現每個 pool 都只做一種工作，就不用帶。
- **標不能跨過 `.await`**，因為同一條 thread 會輪流跑別的工作。browser 的 tokio 也只跑網路一種，所以一樣標它的 thread。標不是 `Send`，寫錯的大多編不過；其餘由 clippy 的 `await-holding-invalid-types` 擋。
- **外層已經標了同一個部分的，裡面不再標**：多標不會算錯，只是多一處要看的。

`Part`、`memory::part` 和總帳的數字放在 `base`，其他 crate 只依賴它，不需要 `unsafe`。

記帳的 allocator 是新的 crate `allocator`（對應 Chromium 的 `base/allocator`）。只有 `shell` 依賴它。裡面只放要 `unsafe` 的：包住 mimalloc 的那一層、問系統這個 process 的記憶體各屬於哪一類。它有自己的 `README.md` 和 `soundness.md`。

#### 不是 Rust 的：顯示卡和共用記憶體的種類

GPU 的 texture、共用記憶體不經過 mimalloc，總帳看不到。建立它們時要說是哪一種（`base::memory_dump` 的 `Kind`），從建立算到放掉：

| 來源 | 種類 |
| --- | --- |
| 顯示卡 | tile、canvas、畫它們用的、留著再用的 texture、圖片、render pass、視窗、影片、WebGL、要了還空著的 |
| 共用記憶體 | 訊息、直接通道的訊息（renderer 和 GPU process 之間）、data pipe |

- **漏了就編不過**：`ipc` 的平台層多一個必填的參數；`viz` 只能經過會問種類的函式建 texture，直接叫 `wgpu` 的由 clippy 的 `disallowed-methods` 擋。
- **`viz` 的 buffer 不算**：每一塊只活一個畫面或一次上傳，`viz` 放掉之後 GPU 還用幾毫秒，記下來的數字對不上驅動有的。它們在「其他」。
- **大小照程式要的算**。顯示卡在用的總數另外問驅動，減掉各種類剩下的列成「其他」：驅動自己的、對齊多出來的、GPU 還沒用完的。
- **共用記憶體的各種類加起來就是 map 了多少**：每一塊只有一種。
- **「畫它們用的」是 Vello 自己的**：字的圖集、圖層、每一批的資料和上傳它們的緩衝區。每個 renderer 的 tile 和 canvas 各一份，每畫一批就再問一次它有多大（fork 的 `Player::gpu_bytes`）。
- **「要了還空著的」是 `wgpu` 先向驅動要、裡面還沒有東西的**：它一次要 8 到 16 MB，裡面空著的；和 Direct3D 上一建立 device 就配的 descriptor 表。沒有人在建立時說，是被問到時才向 `wgpu` 讀。Metal 上沒有。
- WebGL 的用它本來就用來限制用量的那份帳（`viz` 的 `webgl::memory`），不另外算。
- **硬體解碼器留在顯示卡上的影片畫面**從交出來算到還給解碼器，照取樣的大小算。Metal 把同一塊 `IOSurface` 的兩個平面各算成整塊，所以讀驅動的數字時先扣掉第二個，不然有影片的頁面會多報一倍。

### 怎麼收集

```text
要看的人 ──▶ Browser ──▶ 每個 process 的 IO thread ──▶ 那個 process 收集的 thread
                 │                                          │
                 └─ 讀每個 process 的總量                     ├─ 問系統和 allocator：自己做
                                                            └─ V8 和 DOM 的 heap：請每個 isolate 的 thread 回答
```

- **V8 和 DOM 的 heap 只有自己的 thread 讀得到**：閒著的叫醒它，正在跑 script 的用 V8 的 interrupt 打斷一下（`for (;;) {}` 也停得下來），先到的那一個回答。一定要等的只剩很久不回到 script 的工作，例如一次很大的排版。

- **忙的 process 不能卡住別人**：時間到了就用已經收到的，沒回答的標成「沒回答」，不當成 0。一個 process 等它的 thread 1 秒，Browser 等每個 process 1.5 秒（Chromium 是 15 秒；第 11 項決定）。
- **收集的人和資料放在 `base::memory_dump`**（`MemoryDumpProvider`、`ProcessMemoryDump`，對應 Chromium 同名的類別）：有東西要報的各自登記，其他 crate 只依賴它。Chromium 一筆一個名字的 `MemoryAllocatorDump` 換成列舉 `Source`。
- **Browser 的那一半**是 `browser` 的 `memory_instrumentation`（Chromium 的 `CoordinatorImpl`），在自己的 thread 上等，不擋 UI。

### 邊界

- 回報是 renderer 送給 Browser 的，不能相信。每個種類在固定的位置，剛好一筆，沒有字串，所以大小固定；數字是 `u64`，相加用飽和。
- 說謊的 renderer 只騙得到自己那一段；它的總量是作業系統說的。
- 一個 process 回答了才再問它，所以訊息不用編號；沒有問過就送來的回報，照現有的規則當成壞訊息。
- 新訊息照 `protocol` 的規則補 `MaxWireLen`、`@boundary` 和 `MESSAGES.md`。

### 從哪裡看

兩個地方，共用同一份資料（「已決定的事項」第 3 條）：

- **`about:memory`**：Browser 產生的一頁，打開時量一次，重新整理就再量一次。怎麼看寫在最上面，每一列旁邊寫它是什麼。頁面本身沒有 script，只有使用者自己開得到，網頁不能把它放進 iframe。總帳沒開時只有總量和大類，其中 Rust 只有「握著」，頁面上寫怎麼打開。
- **`python3 scripts/bench.py memory`**：固定走「空白頁 → 網頁 → 空白頁」，每秒記一次，交出一份表，可以用 `--against` 比兩個版本。`--watch` 開一個一般的視窗讓人自己操作，在旁邊記錄；它從 `--remote-debugging-port` 問，因為經過 pipe 驅動的視窗不收人的滑鼠和鍵盤，所以 `Machopo.getMemory` 在一般的視窗也能用（那一組方法裡只有它）。資料從 CDP 的 `Machopo.` 那一組方法拿。它開 machopo 時自己打開總帳；要量不受記帳影響的總量時，用 `--no-parts` 關掉。

### 測試

- **總量**：每個平台的單元測試，配置並寫滿 64 MB，讀到的要跟著增加；放掉之後要下來。
- **大類**：每一類配置一塊已知大小的，那一類的「在用」要增加差不多的量，其他類不變。
- **總帳**：幾條 thread 替不同的部分配置、互相交換、釋放、結束，最後總帳要和還留著的每一塊加起來完全相等。標的巢狀、提早離開、panic 之後的還原、整條 thread 的標各一個。沒開時，配置的大小和沒有這一層時一樣，回報裡「各部分」是「沒開」而不是 0。
- **各部分**：一個頁面做出已知大小的東西，那一個部分就增加那麼多，例如載入一張圖片，「圖片」增加它解開後的大小。不是每個入口一個測試：多數入口只有幾 KB，由「漏標的」那一個一起看。
- **種類**：每一種建一塊已知大小的，那一種就增加那麼多，放掉就下來；各種類不超過來源的總數。
- **漏標的**：repo 裡放一個固定的頁面，有文字、圖片、表格、canvas 和 script。任何 process 的「其他」超過百分之一就失敗，每個部分也都要有東西。每天的 CI 也跑，但它只有 Linux；macOS 和 Windows 在驗收時跑。
- **收集**：renderer 的 main thread 忙等時問，照樣在時限內拿到前兩層和總帳，它的 heap 標成沒回答；收集中 process 結束，也不卡住。
- **邊界**：沒問就送、數字接近 `u64::MAX`。種類不會重複，格式寫不出來。
- **守不住的**：標錯部分（算到叫它的那一個），總和還是對的，只能靠看數字發現。最外面的「沒算到的」隨驅動和系統改變，只記錄，不讓測試失敗。

### 分階段

1. **總量、大類和記帳的 allocator，三個平台**。先做原型，在真的瀏覽器上確定總帳行得通（macOS 上已經確定，`details.md` 的「瀏覽器裡的原型」），並定下收集的時限。再做第一、二層、收集的路、看的地方。`allocator` 加進來的同一個 commit 把准許 `unsafe` 的 crate 從六個改成七個：`CLAUDE.md`、`scripts/sanity.py` 的 `UNSAFE_ALLOWED`、`docs/architecture.md`，和 `machopo-soundness`、`machopo-testing` 兩份 skill。驗收：錄好的 YouTube 頁上，每個 process 的「沒算到的」不到總量的一成，超過的說得出剩下的是什麼（第 9 項決定），三個平台各量一次。Linux 和 Windows 在真的裝置上跑。
2. **總帳的標，所有 process**，加上固定頁面的測試。驗收：同一頁上，每個 process 的「其他」不到 Rust 在用的一成。
3. **顯示卡和共用記憶體的種類**。驗收：錄好的幾頁上，顯示卡在用的裡說不出種類的不到兩成，超過的說得出剩下的是什麼（第 16 項決定）。做完時用那幾頁留下三個平台的基準數字。

第 1 段做完，打開總帳就能回答「是真的需要，還是沒還」，可以單獨 merge。

## 缺點

- **平常看不到各部分，也看不到 Rust 在用多少**：總帳預設關著，發現用量不對時要重開 machopo 才看得到細節。
- **多佔一些記憶體**：記帳開著時，YouTube 和 Wikipedia 的 renderer 多 2% 到 5%（`details.md` 的「瀏覽器裡的原型」）。
- **變慢**：記帳開著時，同樣兩頁的 renderer 多用最多 3.5% 的 CPU 時間；配置最密集的頁 5% 到 7%。
- **總帳看的是誰要的，不是它是什麼**：漏標的會算到叫它的部分，數字不會少，但是名字會錯。
- **多一塊 `unsafe`**：自己包一層 allocator，准許 `unsafe` 的 crate 從六個變七個。每一塊 Rust 記憶體都經過它，寫錯的話影響整個瀏覽器。
- **看不到是哪個結構**：總帳說得出「排版 24 MB」，說不出是 fragment 還是 box（第 14 項決定）。
- **走訪要時間**：大的頁面上，「細」的那一次可能讓 main thread 停幾十毫秒。只在有人要看時發生。
- **數字不是同一瞬間的**：每個 process 回答的時間差一點點，加起來和總量會有小誤差。

## 理由和其他做法

要看到多細：

- **記到各部分（選這個）**：三層都有，三個平台共用大部分的程式。
- **只做總量和大類**：最快，就是這份的第 1 段。但是 Rust 的 136 MB 還是一個數字。
- **記每次配置的呼叫堆疊**：要特製版本、會變慢，看到的是函式，不是「圖片」這種分類；三個平台的工具也不同。
- **不做**：每次都要像 2027-01-01 那樣臨時寫腳本、編特製版本，而且只有 macOS 查得到。

各部分怎麼記：

- **標工作當總帳（選這個）**：加起來等於總量。看不到結構，要省某一個部分時再寫它的走訪。
- **只標工作**：最省事，但看不到是哪個結構。
- **標型別**（每個型別 derive 一個「我用了多少」，漏了編不過）：嚴格的是每個欄位都有人交代，不是加起來會對。共用的會重複算，外部函式庫的內部和 trait object 看不到，而且第一次要標約 1,500 個型別。
- **只手寫最大的幾個**：改得最少，但新的東西要靠人記得加。

記下「這一塊是誰的」：

- **寫在塊尾（選這個）**：三個平台一樣，記憶體多得少。
- **用位址查的另一張表**：一樣準、一樣快，只有指標也問得到。但它先保留一大片位址，在 Windows 上會算進我們要量的總量。
- **每個部分一個 mimalloc 的 heap**：各有自己沒用滿的頁，YouTube 的 renderer 多約 33 MB，而且和走訪對不齊。

比較的表在 `details.md` 的「三種做法」「各部分怎麼記」和「瀏覽器裡的原型」。

## 先例

- **Chromium**：memory-infra。各部分實作 `MemoryDumpProvider`，在自己的 thread 上交出有名字和大小的項目；協調者向所有 process 收集，15 秒沒回答就先結束。照做：三層、共用的只算一次、有時限。不照做：不靠各部分自己報來湊總量，由總帳保證；不寫進 trace，不做定期收集，名字用列舉不用路徑。
- **Firefox**：`about:memory`。每個 process 一段，沒人回報的列成「heap-unclassified」，平常是一到兩成。照做：「沒算到的」、給人看的頁面。不照做：它的底是各部分自己走訪、大小問 allocator，所以一直有那一到兩成；我們的底是總帳。
- **`tracking-allocator`**（Rust 的 crate）：標的作法和這裡一樣，離開範圍時還原成外面的那一個，標不是 `Send`，async 要自己離開再進去。2027-01-01 讀過它的程式（0.4 版），不直接用：關著時每一塊也多 8 bytes 以上；沒有實作 `realloc`，`Vec` 長大每次都搬，還會換成當時的部分；沒有實作 `alloc_zeroed`，要零的大塊會整塊寫過一遍。

細節和來源在 `details.md` 的「Chromium 和 Firefox 怎麼做」。

## 已決定的事項

2027-01-01：

1. **記到各部分**，不是只分大類，也不是記每次配置的呼叫堆疊。理由見「理由和其他做法」。
2. **macOS、Linux 和 Windows 從第 1 段就一起做**。平台的差異幾乎都在前兩層，先解決掉，之後各部分的記帳就是共用的。
3. **`about:memory` 和 `bench.py memory` 都做，共用同一份資料**。頁面讓人在任何平台上隨時看得到，工具才能自動量、比較兩個版本。不只做頁面：比不了版本。不只做工具：平常瀏覽時看不到。
4. **標工作當總帳，加上細查最大的幾個部分**。要的是最嚴謹、算得正確的做法：總帳的每一塊只屬於一個部分，加起來一定等於 Rust 的總量，細查再被總帳檢查。不標型別：要標約 1,500 個，加起來還是不一定對。不只標工作：看不到是哪個結構。原型在真的瀏覽器或三個平台上行不通時，重新討論。（2027-01-01 的原型在 macOS 上行得通；正式版的總帳在 Windows 和 Linux 上也對得起來。）
5. **每次配置和釋放都記一筆，「是誰的」寫在塊尾**。量過三種寫法，時間分不出差別，塊尾在三個平台上都一樣，也不會弄大要量的總量。不用另一張表：Windows 上要另外處理。不用分開的 heap：多佔最多。代價是細查時要連大小一起給，才問得到是誰的。
6. **總帳預設關著，啟動時用環境變數打開；`bench.py memory` 自己會打開**。開著時真的網頁上最多慢 3.5%、記憶體多 2% 到 5%，超過原本想的 2%；關著時量不出差別。不一直開著：平常瀏覽的人也要付這個成本，卻很少看。不讓 debug build 一直開著：debug build 慢多少沒有量，總帳由自己的測試打開來檢查。
7. **記帳的 allocator 放在新的小 crate `allocator`**，准許 `unsafe` 的 crate 從六個變七個。這段 `unsafe` 單獨一處，容易審。不放進 `ipc`：和訊息傳遞無關，會混進它的安全論證。不做成獨立專案：它和 machopo 的分類綁在一起，每次改都要先發版。
8. **Windows 上走一遍自己的記憶體區段來分類**（`VirtualQuery`）：write-combined 的是顯示卡的，算進總量；執行檔裡可以寫的和 stack 是程式自己的。這是 macOS 的做法，也是 Firefox 的 `about:memory` 在 Windows 上的做法；它看的是 process 裡真的有什麼，換顯示卡不用猜。不直接把驅動說的數字算進總量：別的顯示卡不一定把全部都放進 process 裡，那時會變成負的，程式自己的也還是分不出來。不維持原狀：YouTube 上 GPU process 有 74% 說不出用在哪裡。Chromium 在 Windows 上沒有這樣分，WebKit 走一遍只為了算總量。process 自己那個以外的 C heap 不算（第 9 項）。
9. **Windows 上 C 的 `malloc` 只算 process 自己的那一個 heap**。GPU process 裡另外有十個，共 20 MB，幾乎都是顯示卡的驅動開的，留在「沒算到的」。不算進去：別人的 heap 隨時可能被它的主人刪掉，那時去問它的大小，GPU process 可能當掉；Firefox 也因為這樣只算預設的那一個。這 20 MB 空白頁和 YouTube 上一樣大，我們也省不掉。所以「沒算到的」不到一成的驗收，改成超過時要說得出剩下的是什麼。
10. **Linux 上問 mimalloc 哪些區段是它的**（`mi_is_in_heap_region`），再加起 `smaps` 裡寫過的頁。原本看 `smaps` 裡的名字，kernel 不記名字時用 mimalloc 的 `committed`；Fedora 45 的 kernel 就不記，而 `committed` 不會減少（YouTube 的 browser process 說 103.9 MB，實際 55.8），算它時叫的 `getrusage` 還會讓 sandbox 裡的 process 被結束。不看區段有沒有 huge page 的標記：現在只有 mimalloc 有，但關掉 huge page 就認不出來。不留著 `committed` 讓 sandbox 准 `getrusage`：數字還是錯的。不在這種 kernel 上不說：空白頁的 browser 有一半以上沒算到。有名字的 kernel 也走同一條路，不然 Ubuntu 的 CI 測不到 Fedora 走的那一條。Chromium 和 Firefox 都用自己的 allocator 記的數字，mimalloc 的在 Linux 上不準，所以只問它位址是誰的；WebKit 在 Linux 上沒有分出這一類。
11. **收集的時限是 1 秒和 1.5 秒**：一個 process 等它的 thread 1 秒，Browser 等每個 process 1.5 秒。三個平台上最慢的一次是 109 ms（macOS）、108 ms（Linux）和 95 ms（Windows），每一次都有回答，所以留了九倍的餘地。不照 Chromium 等 15 秒：真的卡住時，打開 `about:memory` 的人要等那麼久。
12. **「握著」的來源，三個平台各用一種**。macOS 問系統，因為 mimalloc 的 `committed` 不會減少，問系統的和 `footprint` 說的一致。Linux 照第 10 項。Windows 用 `committed`：它會減少，和系統看到的差不到 1 MB。
13. **HTTP cache 留著的內容算給要它的人**，也就是「網路」：存的是網路上來的原樣，還沒有解壓縮，「解壓縮」只有正在解的時候才有。「HTTP cache」只有它自己的索引，在報告裡說明。不在存進 cache 時複製一份：每份內容多複製一次，網頁還在用時佔兩份，沒打開總帳的人也付。這只差在沒有 profile 時（headless），內容才留在記憶體，最多 50 MB；有 profile 的存在硬碟。事後改記做不到：`Bytes` 不說自己是哪一塊、多大。Chromium 的 cache 回報自己有多大，不管是誰要的。
14. **不寫 Rust 的細查，只把顯示卡和共用記憶體拆成種類**（2027-01-02，改了第 4 項的後半）。第 2 段量完之後看得到：最大的三個部分（樣式表、樣式、排版）只佔所有 process 總量的 3% 到 16%，再加 DOM 和畫圖的清單也只多 1% 到 3%；顯示卡在用的有 8% 到 13%，而且只有一個數字；最大的是握著沒在用的，佔三到六成，細查看不到。總和由總帳保證，不寫細查一樣正確。細查要走訪的型別很多（`computed_style` 一個檔案就有 193 個），結構改了要跟著改，所以等真的要省某一塊時，再寫那一塊的。不選：細查三個部分、細查五個部分。
15. **Vello 畫 tile 用的 texture 等 RFC 0290 進 `main` 再說出來**（2027-01-02）。做法是在 fork 的 `Player` 加一個方法，把它建的 texture 的大小加起來，算成一種。第 3 段的驗收在錄好的七頁裡只有 CNN 過，其他六頁剩下的主要就是它，每頁 7 到 12 MB；說出來之後估計七頁都過（最緊的 Hacker News 約 18%，照關掉在顯示卡上畫 tile 時少掉的估）。不選現在加：fork 的 `machopo` 分支正由 0290 在改，現在加要多釘一個 tag，之後兩邊再合一次。同一天 RFC 0290 進了 `main`，就加上了，連同 Vello 一直留著的上傳用的緩衝區；七頁都不到 13%。
16. **Windows 上把 `wgpu` 要了還空著的標成一種，驗收改成超過兩成時要說得出剩下的是什麼**（2027-01-02）。七頁的「其他」原本是 71% 到 81%。裡面有四到六成是 `wgpu` 的：它一開始就配的 30 MB descriptor 表，和它整塊要來、還空著的。這正是「要了還沒用」的，省記憶體時最先要看，所以值得自己一種。標出來之後還是過不了：光是驅動自己的，七頁裡就有六頁超過兩成，我們看不到裡面，也省不掉。和第 9 項一樣，改成說得出剩下的是什麼。不只改驗收：`about:memory` 上最大的一項會一直是「其他」。不同時把表縮小：這份只量，不省；一頁要用幾格也還沒有量。Firefox 只列驅動的總數，沒有分出空著的；Chromium 在 Vulkan 上分得出來，在 Direct3D 上沒有看到（`details.md` 的「Chromium 和 Firefox 怎麼做」）。WebKit 沒有看。

## 待決定

沒有。

## 之後的可能

- **細查某一個部分**：由擁有資料的 thread 從自己的資料結構往下加。走到的每一塊先問是誰的，不是這個部分的不算；共用的（`Arc`）只算一次；總和不能超過總帳，debug build 直接失敗；差額列成「其他結構」。
- 每天的全量量測也記錄好的頁面的記憶體，畫成走勢。
- 照量到的排省記憶體的工作。已經知道的幾項在 `details.md` 的「已經看到的」。
- 記憶體壓力的訊號：系統不夠用時，各部分照回報的大小決定先放掉什麼。
- 取樣的 heap profiler，用來追「其他」是哪裡來的。

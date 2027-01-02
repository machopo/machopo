# RFC 0292 的細節：每個 process 的記憶體用在哪裡

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 量到的

2027-01-01，`0328806c0`（`perf` profile），MacBook Air M4，24 GB，macOS 26.7。單位 MB，都是 phys footprint。

### 一個人操作的一次

真的視窗，同一個分頁依序開，最後開新分頁、關掉 YouTube 那一頁。每秒記一次。

| 頁面 | 合計 | GPU process | 網頁的 renderer | browser process |
| --- | --- | --- | --- | --- |
| 剛開的 `about:blank` | 121 | 68 | 16 | 36 |
| x.com，停著不動時 | 381 | 151 | 182（三個） | 48 |
| Google 地圖 | 約 1,090 | 529 | 494 | 64 |
| YouTube，最高 | 1,292 | 600 | 575（兩個） | 117 |
| 回到 `about:blank` | 302 | 188 | 16 | 98 |

### renderer 的大類

不開視窗，scale 2，載入 12 秒後。用 `footprint` 的標籤分的。

| | YouTube（一個頻道的影片頁） | Google 地圖 |
| --- | --- | --- |
| V8 | 139 | 120 |
| Rust（mimalloc） | 136 | 132 |
| C++ 的 malloc | 78 | 166 |
| 合計（含其他） | 372 | 437 |

- YouTube 上，`Runtime.getHeapUsage` 說 JavaScript 的 heap 要了 135 MB，用了 59 MB。
- 沒有標籤的記憶體約 10 MB。elise 的 heap 自己用 `mmap` 要頁，應該在這裡面，所以 Rust 的 136 MB 不包含 DOM 的 GC heap。

### browser process 留著的

診斷用的版本（開發組態）三次進出同一頁、回到空白頁之後，走訪 mimalloc 的每一頁：

| | YouTube | Google 地圖 |
| --- | --- | --- |
| browser process 的總量 | 86 | 121 |
| mimalloc 的頁合計 | 75.7 | 98.6 |
| 裡面在用的 | 9.7 | 9.7 |
| 強制歸還（`mi_collect`）之後的總量 | 86 | 71 |

- Google 地圖之後是還沒到時間、也沒有下一次配置來觸發的歸還。正式組態下把 `MIMALLOC_PURGE_DELAY` 設成 0，三次之後是 75 MB，預設的是 138 MB。
- YouTube 之後是大頁被少數還在用的卡住：放 64 到 512 KiB 的有 13 頁、共 43.6 MB，在用的 4.9 MB。
- 重複九次後不再增加（YouTube 約 115 MB，Wikipedia 42 MB），不是漏。

### GPU process

- 驅動畫東西時佔約 94 MB，最小的 Metal 程式也一樣；停 1 到 2 秒後放掉。一直有動畫的頁面不會放掉。
- 每一批還沒做完的工作，驅動另外配約 2 MB（一塊 1,024 KiB、一塊 768 KiB，加上許多小塊）。錄好的 YouTube 頁最多約 97 批、246 MB。
- texture 的池子最多留 32 MB，閒置時不放。

### 標工作的小程式

一個獨立的小程式，同一份 mimalloc（v3），每個部分一個 heap，輪流替各部分配置 16 到 415 bytes 的塊，留下三分之一。不是真的瀏覽器，只有 macOS。

多佔多少（一條 thread，留下的資料都是約 33 MB）：

| | phys footprint |
| --- | --- |
| 不分 | 45 MB |
| 1 個部分 | 46 MB |
| 4 個部分 | 50 MB |
| 12 個部分 | 54 MB |

一次配置（和多半跟著的釋放）要多久，兩次的範圍：

| | 一條 thread | 四條 thread |
| --- | --- | --- |
| 不分 | 10.5–10.7 ns | 16.8–17.6 ns |
| 分 12 個部分，不記帳 | 9.4–9.5 ns | 18.6–18.8 ns |
| 分 12 個部分，每次都記 | 20.7–21.3 ns | 34.5–36.1 ns |

對帳（四條 thread 互相交換、釋放，然後結束；留下 37,781,184 bytes，跑四輪）：

- 每次都記的，四輪都和逐塊問大小的總和完全相等。
- 走訪的最多多 13,088 bytes（0.03%），是別條 thread 釋放了、mimalloc 還沒收回的。

走訪是在所有 thread 結束之後做的。mimalloc 的標頭檔（`mi_heap_visit_blocks`）寫明走訪時別條 thread 不能在那個 heap 配置或釋放，所以真的瀏覽器上不能直接用。

### 瀏覽器裡的原型

2027-01-01，同一台機器，`77912a75d` 加上沒有 commit 的原型（`perf` profile；對帳和各部分的數字有些來自沒有 LTO 的組態）。錄好的頁，不開視窗，scale 2。只有 macOS。標了 39 處、24 個檔案，都是工作的入口。

**記得下「這一塊是誰的」的三種方式**（選的是塊尾），總帳本身一樣（每條 thread 各記各的，要看時加起來）：

| | 記在哪裡 | 放掉時怎麼問 |
| --- | --- | --- |
| heap | 每個部分一個 mimalloc 的 heap | 問 mimalloc 那一塊屬於哪個 heap |
| 表 | 另一張表，每 16 bytes 的位址一個 byte | 用位址查表 |
| 塊尾 | 每一塊多要一個 byte，寫在最後 | 讀最後一個 byte（釋放時 Rust 會給大小） |

**對帳**：YouTube 頁載入後停著時，表和塊尾在 renderer、GPU process 和 browser process 都和逐塊走訪的結果**差 0 byte**，20 個部分每個都是（renderer 約 210 萬次配置）。塊尾和表同時開著互相檢查，沒有一塊不一致。Wikipedia 的 renderer 走訪時頁面還在動，差 77 KB。heap 的方式對不齊：走訪比總帳多，renderer 多 6%、GPU process 23%、browser process 40%。推測是別條 thread 放掉、mimalloc 還沒收回的也被走到，沒有再查。

**時間**：renderer 的 CPU 時間，和沒有原型的版本比，輪流跑，每次 5 到 10 輪取中位數。一格裡有幾個數字的是分開量的幾次。

| | 表 | 塊尾 | heap |
| --- | --- | --- | --- |
| YouTube，載入 6 秒 | +1.6%、+1.6%、+0.5% | +1.0%、−4.5% | +1.4% |
| Wikipedia，載入 6 秒 | +3.1%、+3.5%、+2.1% | +1.2% | +0.7% |
| 一直重建 1,500 列再排版（配置最密集） | +7.0%、+4.8%、+7.3% | +6.8% | +5.3% |

同一個版本每輪的差距有 3% 到 12%，所以網頁上 1% 上下的差別分不出來（−4.5% 也是這樣來的），三種方式之間也分不出快慢。最後的版本編進去但關著時，和沒有原型的差 0.4% 以內。

**記憶體**：renderer 的總量。

| | 沒有原型 | 表 | 塊尾 | heap |
| --- | --- | --- | --- | --- |
| YouTube | 356–362 | 368–374 | 368–376 | 395 |
| Wikipedia | 85 | 88–89 | 88 | 95 |

- 表自己在 YouTube 的 renderer 佔 6.5 MB。
- **表在 Windows 上不適合**：它一次保留 256 MB 的位址，靠 macOS 和 Linux 用到才給頁；Windows 上 commit 了就算進 private bytes，也就是我們要量的總量。
- browser process 在 YouTube 上，記帳開著時多 16 到 27 MB，而且不會下來。那不是記帳佔的：在用的一直是 7 MB 左右，差別是 mimalloc 有沒有歸還空的頁。設成立刻歸還時（`MIMALLOC_PURGE_DELAY=0`）只多 3 MB。

**在用和握著**（MB；「在用」是程式要的大小）：

| | YouTube 在用 | YouTube 握著 | Wikipedia 在用 | Wikipedia 握著 |
| --- | --- | --- | --- | --- |
| renderer | 74 | 138 | 33 | 45 |
| browser process | 6.5 | 49 | 6.9 | 17 |
| GPU process | 2.6 | 5.7 | 2.2 | 4.5 |

記帳關著時握著的是 126、46、5.8 和 43、17、4.6，所以不是記帳造成的。

**YouTube 的 renderer 裡在用的 74 MB**：樣式表 31%、樣式 21%、其他 14%、排版 11%、畫圖的清單 8%、字 4%、script 4%、合成 4%、DOM 2%、字型 1%。

- HTTP cache 的內容在原型裡算在「網路」，因為是它要的，cache 只是留著（原本寫「或『解壓縮』」，第 2 段的測試發現不對：存的是還沒解壓縮的）。這是「看誰要的」的必然結果，交接時不改記（`README.md` 第 13 項決定）。

**macOS 的 `committed`**：不能用。獨立的小程式配置 100 MB 再放掉，重複三輪，總量從 100 回到 2.4 MB，`committed` 停在 118 MB。改問系統：走訪自己的記憶體區段，加起 mimalloc 標籤的那些（`mach_vm_region_recurse`），在小程式裡跟著總量上下，在瀏覽器的三個 process 裡和 `footprint` 說的一致（55、6.3、138 MB），sandbox 也沒有擋。問一次約 25 ms。

- mimalloc 預設的標籤（100）和顯示卡驅動的（`VM_MEMORY_IOACCELERATOR`）是同一個號碼，GPU process 的兩種會混在一起；要先換成自己的（`mi_option_os_tag`）。
- 讀 mimalloc 的程式，Linux 的正式組態也一樣不減少，Windows 會減少。三個平台都在裝置上看過，和程式寫的一樣。Windows 上離開 YouTube 的下一秒，`committed` 從 196.9 降到 180.8 MB，總量一起從 365.6 降到 349.4。Linux 上`/proc/<pid>/smaps` 裡區段的名字要核心開了 `CONFIG_ANON_VMA_NAME` 才有，所以改問 mimalloc 哪些區段是它的（`README.md` 第 10 項決定）。

### 錄好的七頁

2027-01-02，macOS 26.7，Apple M4，`perf` profile，headless，打開總帳，開頁面 10 秒後問一次（Hacker News 8 秒），每頁一次。單位 MB，兩個數字的是「握著／在用」，每個 process 加起來。

| | Hacker News | GitHub | MDN | Wikipedia | YouTube | Stripe | CNN |
| --- | --- | --- | --- | --- | --- | --- | --- |
| process 有幾個 | 3 | 3 | 4 | 3 | 4 | 4 | 27 |
| 總量 | 119 | 267 | 321 | 316 | 551 | 630 | 1,249 |
| Rust | 29／15 | 115／66 | 152／73 | 73／41 | 199／84 | 154／60 | 367／194 |
| V8 | 5／3 | 44／23 | 34／22 | 17／11 | 135／58 | 88／62 | 323／174 |
| 顯示卡 | 39／23 | 35／30 | 54／37 | 158／32 | 53／36 | 236／81 | 146／82 |
| C 的 `malloc` | 19／10 | 40／21 | 41／23 | 38／19 | 118／33 | 70／28 | 178／68 |
| 程式自己的 | 17 | 17 | 22 | 17 | 23 | 23 | 146 |
| `ArrayBuffer` | 0 | 1／0 | 1／0 | 1／0 | 1／0 | 25／13 | 6／0 |
| DOM 的 heap | 4／0 | 7／2 | 14／6 | 6／3 | 13／3 | 11／2 | 95／5 |

顯示卡在用的，各種類：

| | Hacker News | GitHub | MDN | Wikipedia | YouTube | Stripe | CNN |
| --- | --- | --- | --- | --- | --- | --- | --- |
| tile | 4.6 | 5.7 | 9.8 | 8.2 | 10.2 | 13.5 | 7.0 |
| canvas | 0 | 0 | 0 | 0 | 0 | 8.9 | 0.1 |
| 畫它們用的（Vello 的） | 7.7 | 12.0 | 10.7 | 8.0 | 11.0 | 11.9 | 12.2 |
| 留著再用的 texture | 5.7 | 5.3 | 10.7 | 11.3 | 8.2 | 9.6 | 9.2 |
| 圖片 | 0 | 0.1 | 0 | 0.2 | 0.6 | 9.9 | 1.4 |
| render pass | 0 | 1.9 | 0 | 0 | 0 | 6.7 | 0 |
| 視窗（headless 只有一張） | 1.8 | 1.8 | 1.8 | 1.8 | 1.8 | 1.8 | 1.8 |
| 影片 | 0 | 0 | 0 | 0 | 0 | 0 | 44.6 |
| WebGL | 0 | 0 | 0 | 0 | 0 | 11.9 | 1.9 |
| 其他 | 2.9 | 3.2 | 4.2 | 3.0 | 4.0 | 6.8 | 3.5 |
| 其他佔在用的 | 13% | 11% | 11% | 9% | 11% | 8% | 4% |

- 「圖片」是 tile 畫過、頁面上還在的，留著給下一次畫。Stripe 的一張就有 9 MB。
- 「其他」逐塊看過（用一個插進 GPU process 的小工具列出 Metal 裡還活著的每一塊）：`wgpu` 填零用的 0.5 MB、`viz` 自己上傳用的 buffer、每一塊對齊多出來的，和驅動自己的 1 到 2.5 MB。
- 影片每次差幾張，看解碼器當時留著幾張。各種類是問過驅動之後才讀的，影片在播時中間可能剛好換一張：CNN 量了六次，「其他」四次是 3.4 到 3.5，兩次少了一張畫面（約 3 MB），其中一次是 0。表裡的是前一種。

**Linux**：2027-01-02，Fedora 45，Radeon 890M，Mesa 26.3.2，做法和上面一樣，都開 10 秒。用的是這台 2026-12-29 自己錄的那一份，不是 macOS 的，所以只比大概。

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

- 每一種和 macOS 的差不多。Stripe 的 WebGL 少 3.3 MB，沒有查。
- CNN 的 C 的 `malloc` 在用 295 MB，macOS 是 68。多的是 cnn.com 的 renderer 裡的幾部 H.264 影片：這台用 CPU 解，Fedora 的 `libavcodec` 交給 OpenH264。用一個記下每一塊呼叫堆疊的小工具看，那時還在的 222 MB 裡，OpenH264 自己的有 162（6 個解碼的 context，各留著自己的畫面），`libavcodec` 交出來的畫面 52。離開那一頁就放掉。macOS 由系統在 GPU process 裡解，所以沒有。
- 「留著再用的 texture」關掉分頁之後還有 24 到 32 MB，不會隨時間變少（`docs/limitations.md` 的「Viz、GPU 和記憶體」）。

**Windows**：2027-01-02，Windows 11 26300，Radeon RX 7900 XTX，做法和上面一樣，都開 10 秒。用的是這台 2026-12-31 自己錄的那一份，不是 macOS 的，所以只比大概。CNN 關掉了在顯示卡上解碼（`--disable-accelerated-video-decode`）。「要了還空著的」加進來之後重量過，七頁分三組同時跑。

| | Hacker News | GitHub | MDN | Wikipedia | YouTube | Stripe | CNN |
| --- | --- | --- | --- | --- | --- | --- | --- |
| process 有幾個 | 3 | 3 | 4 | 3 | 4 | 4 | 27 |
| 總量 | 316 | 551 | 576 | 508 | 773 | 811 | 2,172 |
| Rust | 110／14 | 259／66 | 268／70 | 219／42 | 339／86 | 315／68 | 940／193 |
| V8 | 5／3 | 44／23 | 35／22 | 17／11 | 123／82 | 90／55 | 313／165 |
| 顯示卡 | 105／98 | 125／118 | 131／125 | 138／131 | 152／145 | 198／210 | 252／232 |
| C 的 `malloc` | 27／23 | 47／36 | 48／39 | 51／44 | 85／70 | 84／66 | 236／211 |
| 程式自己的 | 21 | 21 | 26 | 21 | 26 | 27 | 141 |
| `ArrayBuffer` | 0 | 1／0 | 1／0 | 1／0 | 1／0 | 25／13 | 6／0 |
| DOM 的 heap | 4／0 | 7／2 | 14／6 | 6／3 | 14／5 | 11／2 | 95／5 |

顯示卡在用的，各種類：

| | 空白頁 | Hacker News | GitHub | MDN | Wikipedia | YouTube | Stripe | CNN |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| tile | 0.8 | 4.6 | 5.7 | 9.8 | 9.9 | 10.2 | 13.4 | 6.4 |
| canvas | 0 | 0 | 0 | 0 | 0 | 0 | 8.9 | 0.1 |
| 畫它們用的（Vello 的） | 0 | 7.7 | 11.6 | 8.5 | 8.5 | 11.9 | 11.5 | 11.9 |
| 留著再用的 texture | 0.8 | 4.9 | 7.0 | 9.9 | 10.1 | 7.2 | 8.9 | 15.5 |
| 圖片 | 0 | 0 | 0.1 | 0 | 0.2 | 0.6 | 9.9 | 1.7 |
| render pass | 0 | 0 | 1.9 | 0 | 0 | 0 | 6.7 | 0 |
| 視窗（headless 只有一張） | 1.8 | 1.8 | 1.8 | 1.8 | 1.8 | 1.8 | 1.8 | 1.8 |
| 影片 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 28.5 |
| WebGL | 0 | 0 | 0 | 0 | 0 | 0 | 11.9 | 1.9 |
| 要了還空著的 | 37.4 | 42.7 | 43.7 | 44.8 | 43.2 | 42.7 | 60.5 | 96.0 |
| 其他 | 30.6 | 36.5 | 46.5 | 50.3 | 57.3 | 71.0 | 76.7 | 68.5 |
| 其他佔在用的 | 43% | 37% | 39% | 40% | 44% | 49% | 36% | 29% |
| 在用 | 71.4 | 98.3 | 118.2 | 125.1 | 130.9 | 145.3 | 210.2 | 232.4 |

- 說得出種類的和 macOS 的差不多，多的是「要了還空著的」和「其他」：前者空白頁就有 37.4 MB，其中 30.5 是 descriptor 表，Metal 上兩樣都沒有。「其他」是什麼見 `progress.md` 的「顯示卡的種類」。
- Stripe 的 canvas 不是每次都在顯示卡上：跑了六次，四次是 8.9 MB，圖片也跟著是 9.9 MB，都和 macOS 一樣（表裡的是這種）；兩次 canvas 是 0，圖片只有 1 MB。看起來是 GPU process 還沒說它會畫 canvas 之前就畫好、之後沒有再畫，就留在 CPU 上（測試頁上確定是這樣，Stripe 上沒有追）。

共用記憶體 map 的大多沒有碰過：CNN 各 process 加起來 map 了 228 MB，只佔 15 MB。最大的是直接通道，每個 renderer 一開始就各 map 4 MB，GPU process 再 map 同一塊，所以 CNN 的 25 個 renderer 是 200 MB。

Metal 怎麼算 `IOSurface`（小程式，10 張 2048 × 2048 的 NV12，各 6 MB）：每張先做 Y 的 texture，`currentAllocatedSize` 多 60.5 MB；再做 UV 的，又多 60.2 MB。process 的總量從頭到尾是 64 MB。同一個平面開兩次也一樣：4 張 2048 × 2048 的 BGRA（共 64 MB），第一次多 64 MB，第二次再多 64 MB。WebGL 給頁面看的圖不會這樣：ANGLE 和 wgpu 用的是同一個 `MTLTexture`。`CAMetalLayer` 的每一張也算在 `currentAllocatedSize` 裡。

## 已經看到的

沒有這份 RFC 也查出來的，記著給之後省記憶體的工作，不在這份做：

- 同時送給 GPU 的批次太多。
- mimalloc 空著的頁沒有歸還：YouTube 的 renderer 握著 138 MB，在用 74 MB；browser process 握著 49 MB，在用 6.5 MB（上面的「瀏覽器裡的原型」）。
- brotli 的解壓縮一次用到兩塊 16 MB 的緩衝區（`net` 的 `content_encoding`）。
- CNN 首頁的影片：解碼器在顯示卡上留著 39 MB 的畫面（1080p 一張 3 MB）。
- Linux 上用 CPU 解 H.264 時，解碼器自己留著的畫面比交出來的還多：CNN 首頁的幾部影片，OpenH264 留 162 MB、交出來的 52 MB（上面的「錄好的七頁」）。
- Vello 替每個在顯示卡上畫的 renderer 各留 8 到 13 MB，不會縮小：字的圖集一頁就是 4 MB，上傳用的緩衝區 0.5 到 3.5 MB。
- texture 的池子沒有閒置逾時，七頁各留 5 到 20 MB（`docs/limitations.md` 的「Viz、GPU 和記憶體」）。
- V8 的 heap 在 YouTube 上要的是用的兩倍多。
- `ipc` 送訊息用的緩衝區（`endpoint.rs` 的 `scratch`）留在送過的最大那一則的大小，直到通道結束：`localStorage` 存 3 MB 之後，兩邊的 process 各多留著約 4 MB。
- Linux 上 mimalloc 要 huge page（`MADV_HUGEPAGE`），碰到一個 byte 就佔 2 MB：空白頁的三個 process 各握著 20 到 30 MB，在用的不到 2 MB。關掉時（`MIMALLOC_ALLOW_THP=0`）三個 process 的總量從 113.7 降到 53.8 MB（2027-01-01，Fedora 45，`perf` profile，各量一次）。速度的影響還沒量。
- Windows 上 `wgpu` 一建立 device 就配一張一百萬格的 descriptor 表，30.5 MB，空白頁也有：一格 32 bytes，格數是 `max_non_sampler_bindings`，我們用的是它的預設值。改成一萬格時，空白頁在用的從 71.4 降到 41.2 MB，Hacker News 從 98.3 降到 68.0（2027-01-02，各量一次）。一頁真的要用幾格還沒有量，不夠時會畫不出來。
- Windows 上 `wgpu` 向驅動一次要 8 到 16 MB，裡面空著的在七頁上是 6 到 55 MB，Stripe 和 CNN 最多。
- Windows 上每個 process 一開始，Rust 就握著約 18 到 20 MB，在用的不到 2 MB。CNN 有 27 個 process，加起來握著 940 MB，在用 193。原因沒有查。

## 三種做法

| | 記到各部分 | 只做總量和大類 | 記每次配置的呼叫堆疊 |
| --- | --- | --- | --- |
| 看得到什麼 | 三層 | 前兩層 | 每個呼叫堆疊，分不出在用的是哪種東西 |
| 平常的成本 | 記帳開著時每次配置多一點（「瀏覽器裡的原型」） | 幾乎沒有 | 每次配置都記，要特製版本 |
| 要寫的程式 | 一個 allocator、入口各一行 | 最少 | 一份，但每個平台取堆疊的方式不同 |
| 會漏嗎 | Rust 的不會，沒標到的列成「其他」 | 細節全部沒有 | 不會 |
| 三個平台 | 前兩層各寫一份，第三層共用 | 各寫一份 | 各寫一份 |
| 誰這樣做 | Chromium、Firefox | 各系統的工作管理員 | Firefox 的 DMD、macOS 的 `malloc_history` |

## 各部分怎麼記

| | 標工作 | 標型別 | 手寫最大的幾個 |
| --- | --- | --- | --- |
| 怎麼算 | 在配置的地方記 | 從資料結構往下加 | 從資料結構往下加 |
| 加起來等於 Rust 的總量 | 是 | 不一定 | 否 |
| 重複算 | 不會 | 共用的要另外處理 | 共用的要另外處理 |
| 外部函式庫的內部 | 算得到 | 看不到 | 看不到 |
| 看得到是哪個結構 | 否 | 是 | 只有寫了的 |
| 第一次要改的 | 入口 78 處 | 約 1,500 個型別 | 一二十個結構 |
| 漏了會怎樣 | 算到叫它的部分或「其他」 | 編不過 | 落在「沒算到的」 |
| 平常的成本 | 有 | 沒有 | 沒有 |

標型別的數字是 2027-01-01 在 `0328806c0` 上用名字粗略比對的，會多算一些：26 個 crate 裡有 3,712 個型別，從網頁的資料往下走得到約 2,100 個，其中約 1,500 個自己或底下的欄位擁有記憶體。其中 17 個 crate 的欄位裡，約 1,100 個是 `Arc` 或 `Rc`，約 240 個是 trait object 或 closure。

選的是標工作。手寫最大的幾個等真的要省哪一塊時再寫（`README.md` 第 14 項決定）：那時走到的每一塊先問是誰的，加起來超過總帳就是算錯。

## Chromium 和 Firefox 怎麼做

2027-01-01 讀的。

**Chromium**：

- 一個部分實作 `MemoryDumpProvider::OnMemoryDump`，用 `ProcessMemoryDump::CreateAllocatorDump` 建一個有路徑名稱的項目，加上 `size`。它登記時給一個 task runner，之後就在那條 thread 上被叫（[Adding MemoryInfra Tracing](https://chromium.googlesource.com/chromium/src/+/HEAD/docs/memory-infra/adding_memory_infra_tracing.md)）。
- 一塊記憶體被兩邊看到時（PartitionAlloc 配給 Skia 的），用擁有者的邊表示，`effective_size` 只算在一邊，全部加起來才等於真的用量（[MemoryInfra](https://chromium.googlesource.com/chromium/src/+/HEAD/docs/memory-infra/README.md)）。我們的總帳裡每一塊只屬於一個部分，不需要這種邊。
- 匿名的共用記憶體每一塊只指定給一個 process，不照使用的人數平分（[Key Concepts](https://chromium.googlesource.com/chromium/src/+/HEAD/docs/memory/key_concepts.md)）。
- 細度有 background、light、detailed 三種；觸發有定期、明確要求、只要摘要三種（`base/trace_event/memory_dump_request_args.h`）。
- 協調者向每個登記的 process 要，15 秒逾時，用已經收到的結束；中途斷線的記成那樣（`services/resource_coordinator/memory_instrumentation/coordinator_impl.cc`）。
- 總量：Linux 是 `rss_anon` 加 `vm_swap`，macOS 是 `phys_footprint`，Windows 是 private bytes（同一個目錄的 `os_metrics_linux.cc`、`os_metrics_mac.cc`、`os_metrics_win.cc`）。

**Firefox**（`source.firefox.dev/docs/performance/memory/` 的 `about_colon_memory.html`、`memory_reporting.html`）：

- `about:memory` 每個 process 一段，「explicit」底下是一棵樹，節點是底下的和。
- 沒有人回報的是「heap-unclassified」，平常佔一到兩成；更高就代表要補回報的程式。DMD 找得出是哪些。
- 走訪的優先於計數的：錯比較少、不問就沒有成本。計數只用在改不了的程式。
- 大小問 allocator（`mallocSizeOf`），不用 `sizeof` 或公式算，因為公式漏掉 allocator 多給的部分。

**顯示卡配了還空著的、驅動自己的**（2027-01-02 讀的，只看 Windows）：

- Chromium：畫圖的那一層（Dawn）能說配了多少、用了多少，但只在 Vulkan 上回報；Direct3D 上只有它自己配過的東西的估計【程式只讀到一部分，這一點照摘要寫的】。驅動自己的沒有一項（`gpu/command_buffer/service/dawn_context_provider.cc`）。
- Firefox：向系統問這個 process 用了顯示卡多少（`D3DKMTQueryStatistics`），列成 `gpu-committed`、`gpu-dedicated`、`gpu-shared` 三行。沒有把空著的或驅動自己的分出來（`gfx/thebes/gfxWindowsPlatform.cpp`）。

## 各平台的資料從哪裡來

| | macOS | Linux | Windows |
| --- | --- | --- | --- |
| 總量 | `proc_pid_rusage` | `/proc/<pid>/status` | `GetProcessMemoryInfo` |
| 握著的：Rust、C 的 malloc、共用記憶體、程式自己的 | 走一遍自己的區段（`mach_vm_region_recurse`），照名字分，只算寫過的頁 | `/proc/self/smaps`，沒有名字的問 mimalloc 是不是它的；C 的 malloc 是 `mallinfo2` | Rust 是 mimalloc 的 `committed`，C 的 malloc 是 `HeapSummary`，程式自己的是走一遍自己的區段（`VirtualQuery`）；共用記憶體沒有 |
| C 的 malloc 在用的 | `malloc_zone_statistics` | `mallinfo2`（glibc 2.33 起） | `HeapSummary` |
| 顯示卡 | 握著的 `task_info`（`TASK_VM_INFO`）；在用的 `MTLDevice.currentAllocatedSize` | `VK_EXT_memory_budget`；沒有就不說，AMD 的 RADV 上 `wgpu-hal` 把它藏起來，也不說 | 握著的是同一次走訪裡 write-combined 的區段；在用的 `IDXGIAdapter3::QueryVideoMemoryInfo` |

- 總量的最高值，`scripts/bench/common.py` 的 `peak_memory` 已經在三個平台上讀。
- Windows 的區段沒有名字，只能看它怎麼來的：執行檔的（`MEM_IMAGE`）、保護是什麼、有沒有 guard page。write-combined 的頁只有要給顯示卡讀的才用得到。
- wgpu 的 `generate_allocator_report` 在 Vulkan 和 DirectX 12 有，在 Metal 沒有；它的計數（`counters` feature）在 Metal 也沒有實作。所以 macOS 要向 `MTLDevice` 問。
- macOS 的 malloc 裡也有 Metal 自己配的，例如每批工作的資源清單，GPU process 的那一類因此不只是我們的 C++。
- mimalloc 在 macOS 和 Linux 歸還之後 `committed` 不減少，要另外問系統（「瀏覽器裡的原型」）。
- macOS 的顯示卡要問兩個地方：`currentAllocatedSize` 只有我們向 Metal 要的，還沒寫過的也算，驅動自己的不算；總量裡算的是系統記的那一個。`about:demo` 上是 24.8 對 134.7 MB。
- macOS 的總量把共用記憶體碰過的頁算給每一個碰它的 process。map 了多少不能用：還沒碰的也在裡面。

## 參考資料

Chromium 的連結在上面各條。

- <https://source.firefox.dev/docs/performance/memory/about_colon_memory.html>
- <https://source.firefox.dev/docs/performance/memory/memory_reporting.html>
- <https://source.firefox.dev/docs/performance/memory/dmd.html>
- <https://docs.rs/tracking-allocator/latest/tracking_allocator/>
- <https://microsoft.github.io/mimalloc/group__analysis.html>

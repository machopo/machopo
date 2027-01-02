# `allocator` 的 soundness

這份文件說明 `allocator` 為什麼是 sound 的：要保證什麼、相信什麼、每一處 `unsafe` 靠什麼成立。用法見 `README.md`。

## 要保證的

**`Allocator` 守住 `GlobalAlloc` 的約定，只要叫它的人也守住自己那一半**（給的 layout 不是空的、釋放和改大小時給配置時的那個 layout、每一塊只釋放一次）。叫它的人是標準函式庫和其他 crate 的 `unsafe`，不在這裡的範圍。

machopo 的每一塊 Rust 記憶體都經過它，寫錯的話影響整個 process。

## 相信的

| | 假設 | 為什麼相信 |
| --- | --- | --- |
| A1 | `mimalloc::MiMalloc` 守住 `GlobalAlloc` 的約定 | 沒有這個 crate 時，machopo 直接用它；沒有改它 |
| E1 | 讀環境變數時沒有別的 thread 在改 | 讀在第一次配置。Rust 起一條 thread 要配置，所以到那時只有一條；C 的函式庫在那之前起的 thread 不改環境變數。之後的 thread 看得到已經讀好的結果，不會再讀：起 thread 本身就排了先後 |

## 我們守的

| | 不變式 | 怎麼守 |
| --- | --- | --- |
| I1 | 一個 process 裡，總帳不是從頭開到尾，就是從頭關到尾，所以有沒有多那一個 byte，配置和釋放時想的一樣 | `LEDGER` 只在第一次配置時從 `UNREAD` 改一次，沒有別的地方寫它 |
| I2 | 開著時，每一塊有 `layout.size() + 1` 個 byte，最後一個是寫過的 | 每一塊都由 `with_owner` 的 layout 配置，`owned` 和 `realloc` 在交出去之前寫它。叫的人只知道 `layout.size()` 個，碰不到它；寫過頭的人會蓋掉它，那時別的地方已經有 undefined behavior，這裡只是記錯帳（`base::memory` 不認得的號碼不記） |
| I3 | 釋放和改大小時算出來的 layout，就是配置時 `with_owner` 給的那一個，所以一定合法，加一也不會溢位 | 同樣的大小和對齊給同樣的結果；`with_owner` 給 `None` 的，那次配置回了 null，沒有東西可以釋放 |
| I4 | 不 unwind，也不會在配置裡又配置 | 裡面只有整數運算、atomic 和 thread-local 的 `Cell`。`LOCAL` 是 `const` 的、沒有東西要 drop，所以 thread 的第一次和最後一次配置都讀得到。總和溢位時 wrap，不 panic |
| I5 | 讀寫最後那個 byte 的指標管得到整塊 | 見下面 |

### 最後一個 byte 和指標的權限

Rust 交回來的指標不一定管得到整塊。`Box<T>` 的指標照 Stacked Borrows 只能碰 `T` 那麼多 byte，而我們的 byte 就在它後面。直接用那個指標讀是 undefined behavior，雖然機器上讀得到。

- 配置時把整塊的指標的權限公開（`expose_provenance`），釋放和改大小時用位址拿回來（`with_exposed_provenance_mut`）。兩個都不產生任何指令。
- 交回來的那個指標也公開：一個 `Box` 用傳值的方式進了函式、在裡面被丟掉時，只有它自己的權限可以結束那次借用，光有整塊的那個不行。

兩件事少了哪一件，`test.py allocator miri` 都會失敗。

## 每一處 `unsafe`

`src/lib.rs`：

| 在哪裡 | 為什麼成立 |
| --- | --- |
| `read_environment` | E1；名字是常數，帶著結尾的 NUL；null 先檢查 |
| `unsafe impl GlobalAlloc` | A1、I1 到 I4 |
| `ledger::alloc`、`alloc_zeroed` | A1；多了一個 byte，所以一定不是空的。要零的那種，叫的人看得到的每個 byte 都還是 0：只有最後一個被寫 |
| `ledger::owned` | I2：這一塊剛配置好，還沒有別人有 |
| `ledger::dealloc` | I1、I2、I3、I5。先讀再釋放 |
| `ledger::realloc` | I1、I2、I3、I5。先讀再改大小，因為縮小之後那個 byte 就不在了。失敗時原本的那一塊沒有動過，它的最後一個 byte 也還在 |
| `collect_thread` 的 `mi_collect` | 只整理叫它的那條 thread 自己的頁、已經結束的 thread 留下的，和大家都不用了的；哪條 thread 什麼時候叫都可以，不會在配置或釋放的中間叫到（那裡面不會回頭叫我們，I4）。還在用的每一塊都不動 |

`src/usage.rs` 只問系統有多少，不配置也不釋放任何一塊：

| 在哪裡 | 為什麼成立 |
| --- | --- |
| `set_options` 的 `mi_option_set`、`mi_option_set_default` | 各寫 mimalloc 的一個選項。在第一次配置裡、交給 mimalloc 之前叫一次，那時沒有別的 thread 在讀它（E1）。號碼超出範圍時 mimalloc 什麼都不寫 |
| `macos::of_mappings` 的 `sysconf` | 只回答 |
| `macos::of_mappings` 的 `mach_vm_region_recurse` | 五個指標都指著活到呼叫結束的區域變數，`count` 是 `info` 有幾個 word，kernel 不會寫超過；只讀這個 process 自己的 map |
| `macos::gpu` 的 `task_info` | 同上：`count` 是 `task_vm_info` 的長度。比較舊的系統少寫幾個 word，剩下的是 0 |
| `macos::malloc_in_use` 的 `malloc_zone_statistics` | 寫進活著的區域變數；zone 是 null 代表全部 |
| `windows::of_mappings` 的 `VirtualQuery` | 寫進活著的區域變數，長度照它給的；要問的位址只是一個數字，不從那裡讀。別的 thread 同時在改區段時，答案是那一刻的 |
| `linux::is_rusts` 的 `mi_is_in_heap_region` | 在 mimalloc 自己的表裡查這個位址，不從那裡讀，所以什麼位址都可以問。表只在 process 結束時才拆（還要打開 `destroy_on_exit`，我們沒有）；別的 thread 同時在配置時，答案是那一刻的 |
| `linux_malloc` 的 `mallinfo2` | 只回答，自己拿每個 arena 的鎖 |
| `windows_malloc` 的 `GetProcessHeap`、`HeapSummary` | process 的 heap 一直都在；結構活到呼叫結束，`cb` 是它的長度 |

## 怎麼查

| 查什麼的 | 守哪些 | 什麼時候跑 |
| --- | --- | --- |
| `cargo test -p allocator` | I2、I3：總帳和留著的每一塊加起來完全相等；內容、對齊和零沒有被弄壞；太大的回失敗 | CI 和本機 |
| `python3 scripts/test.py allocator miri` | I2、I3、I5，Stacked Borrows 和 Tree Borrows 各一次。Miri 跑不了 C，所以底下換成標準函式庫的 `System` | 改 `unsafe` 時在本機 |
| 審查 | E1、I1、I4，和 `usage.rs` 的每一處 | 改到時 |

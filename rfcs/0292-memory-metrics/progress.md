# RFC 0292 的進度：每個 process 的記憶體用在哪裡

<!-- 設計理由寫在 README.md，原型量的數字寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2027-01-01

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a. 記帳的 allocator：`allocator`、`base::memory`，准許 `unsafe` 的 crate 從六個變七個 | ✅ macOS | 2027-01-01 |
| 1b. 總量和大類、收集的路、`about:memory`、`bench.py memory` | ⬜ | |
| 1c. 第 1 段在 Linux 和 Windows 上跑 | ⬜ | |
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
- 總帳還沒有地方看：`about:memory` 和 `bench.py memory` 在 1b。在那之前 `machopo --help` 不列 `MACHOPO_MEMORY_PARTS`。

**留給第 2 段的**：原型的 39 處標沒有進這一段。

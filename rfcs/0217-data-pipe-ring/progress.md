# RFC 0217 的進度：data pipe 的位元組放進共用記憶體的 ring

- 開始日期：2026-12-15
- 驗證平台：Linux（Fedora 45，Ryzen AI 9 HX 370，24 核、62 GiB），Rust 1.99.0；macOS 和 Windows 沒有跑

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a `core::ring`（Verus）、ring 的池子（`Rings`）和放掉空著的（`Pool::trim`）、寫 ring 的 `unsafe` 和 `soundness.md` | ✅ | 2026-12-15 |
| 1b 訊息、`feed_pipes` 寫 ring、renderer 的 IO thread 從 ring 讀、長度、上限和失敗；兩個模型 | | |
| 1c 量 B-1、容量、備用的量 | | |
| 2a B-2 | | |
| 2b 量 B-2 和驗收、收尾 | | |

## 驗收

### 1a

| 項目 | 怎麼驗證 |
| --- | --- |
| 管道的第 `k` 個位元組在 ring 的 `k % L`；一段最多兩段、都在 ring 裡；接著寫的那幾段不和還沒讀的重疊（數字不是一條管道會有的、或放不下時回 `None`） | `python3 scripts/test.py ipc verus`（`core/ring.rs`）；`cargo test -p ipc --lib -- core::ring` |
| `Rings`：一塊 ring 從 `take` 到 `give_back` 是一條管道的；只有那段期間寫得進去，寫在 `write_runs` 說的地方，放不下時什麼都不寫；空著的超過備用的量時從最長的放掉，管道的不放；上限照 `Pool` | `cargo test -p ipc --lib -- core::region`；`region` fuzzer 和它的 seeds（`cargo test -p ipc --test it region_fuzz`） |
| `Pool::trim`：空著的從最長的拿走，到不超過要留的量；出去了的不拿 | `cargo test -p ipc --lib -- core::region::tests::free_regions_past` |
| 新的 `unsafe`（`Rings::write`）在 Miri 底下 | `python3 scripts/test.py ipc miri` |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 1a（2026-12-15，Linux）

- **Verus**：`python3 scripts/test.py ipc verus`，`ipc` 的證明從 19 個變成 28 個（`core/ring.rs` 的 9 個），0 個錯誤。把 `write_runs` 的「空的有多少」改大（`len - unread + unread / 2`）時 Verus 報後置條件和前置條件不成立，改回之後過。vstd 的 lemma 在 proof 裡寫完整路徑：一般的 build 拿掉 proof，`use` 會找不到。
- **fuzz**（`python3 scripts/test.py ipc fuzz`，各 5 分鐘，開 ASan）：`endpoint` 1,389,847 次、`frame` 12,916,252 次、`pipe` 4,474,740 次、`region` 848,819 次，都沒有失敗。`region` 多了 ring 的模型：每一步檢查每條 pipe 還沒讀的位元組沒變、讀到的是寫的、放掉的是空著的、最長的先、剩下的不超過備用的量。
- **Miri**（`python3 scripts/test.py ipc miri`，`-Zmiri-strict-provenance`）：核心的單元測試 66 個（1 個照設計在 Miri 底下跳過）、端點的整合測試 35 個，都通過，沒有洩漏；包括 `Rings::write` 的所有測試。共約 40 分鐘（核心的 735 秒）。
- **兩個訊息的 buffer 用完會縮：寫了、量過、拿掉**（RFC 的第 14 條）。編碼訊息的（`endpoint` 的 `Out.scratch`）照 `core::channel` 的 `SCRATCH_KEPT`，大的訊息之後不留；接收的（`core::frame` 的 `Decoder.partial`）先照同一條規則寫（讀完之後留下的不超過 64 KiB、容量超過就縮回 64 KiB）。
  - 被問到會不會變慢，先用一個獨立的 microbenchmark 量接收的：照 `feed_checked` 的結構複製 buffer 的處理，讓 256 MiB 的訊息流過，mimalloc（machopo 的執行檔用的），7 次的中位數。那條規則在有負載時幾乎每次讀都觸發（一次讀進來的 256 KiB 本身就超過 64 KiB；1,024 次讀縮了 1,020 次）：

    | 訊息 | 一次讀 | 一直留著（改之前） | 留下的不超過 64 KiB 就縮 | 清空了才放掉 |
    | --- | --- | --- | --- | --- |
    | 1 KiB | 256 KiB | 8.61 ms | 9.85 ms | 8.54 ms |
    | 64 KiB 又 33 bytes（今天的 `PipeData`） | 256 KiB | 8.45 ms | 9.64 ms | 8.28 ms |
    | 1 MiB | 64 KiB | 8.36 ms | 16.88 ms | 8.41 ms |

    glibc 底下三種一樣（縮和長都原地 realloc），所以寫的時候沒有看出來。改成清空了才放掉，`frame` fuzzer 用新的規則再跑 5 分鐘：10,705,602 次，沒有失敗。
  - 整條的路：`python3 scripts/bench.py ipc --against b00791b2 --runs 5`（AMD Ryzen AI 9 HX 370，接電源，每邊 5 次輪流，每次 10 個值；中位數（95% 區間））。其他 case 的區間都重疊，`post-message`（32 MiB 的 `ArrayBuffer`）慢了：

    | case | 單位 | `b00791b2` | 兩個 buffer 都會縮 | 時間比 |
    | --- | --- | --- | --- | --- |
    | `fetch-body` | MiB/s | 2770.6（2623.0–2935.8） | 2689.3（2601.6–2758.6） | 1.03 |
    | `script` | MiB/s | 1052.6（1012.7–1066.7） | 1081.1（1052.6–1111.1） | 0.97 |
    | `small-scripts` | µs | 178.0（175.0–179.5） | 180.0（177.0–184.0） | 1.01 |
    | `medium-scripts` | MiB/s | 956.2（930.2–991.7） | 952.4（923.1–983.6） | 1.00 |
    | `frame-round-trip` | µs | 30.5（29.8–31.0） | 29.8（29.4–30.6） | 0.98 |
    | `cookie-round-trip` | µs | 12.2（12.1–12.5） | 12.4（12.2–12.6） | 1.01 |
    | `cookie-round-trip-while-loading` | µs | 15.2（14.0–16.3） | 15.2（13.8–16.0） | 1.00 |
    | `post-message` | MiB/s | 1592.0（1568.6–1608.0） | 1311.5（1300.8–1333.3） | 1.21 |

    只量 `post-message`（`--cases post-message`，同樣 5 次），一次拿掉一個：

    | 工作目錄 | `b00791b2` | 工作目錄 | 時間比 |
    | --- | --- | --- | --- |
    | 只留接收的 | 1588.1（1568.6–1600.0） | 1388.3（1355.9–1403.5） | 1.14 |
    | 只留編碼的 | 1576.4（1553.4–1616.2） | 1467.9（1454.5–1488.4） | 1.07 |
    | 兩個都拿掉 | 1592.0（1576.4–1632.7） | 1596.0（1584.2–1616.2） | 1.00 |

    這個 case 沒有空的 region 時 32 MiB 放在訊息裡，放掉了的 buffer 每則都要從頭長一次。microbenchmark 的訊息一則接一則、buffer 沒有清空的時候，量不到這種。使用者決定中途加的都先拿掉，放進「之後的可能」：兩個 buffer 的程式和測試改回 `b00791b2` 的樣子，還沒寫的 Browser 寫的 region 池放掉空著的也不做。
- **mutation test**（`python3 scripts/test.py mutate rfcs/0217-data-pipe-ring/mutants-1a.toml`，測試指令 `cargo test -p ipc --lib -- core::ring core::region`）：拿掉兩個 buffer 之前 21 條（測試指令多了 `core::frame endpoint::tests`）全部抓到；拿掉之後兩個 buffer 的 4 條跟著拿掉，剩下的 17 條用上面的測試指令再跑一次，全部抓到。`core::ring`：位置差一、第一段超過 ring 的結尾、比 ring 長的一段、寫比空的多一個位元組、沒讀的比送的多或比 ring 長時照樣算（各一條）。`Rings`：寫空著的 ring、不管還沒讀的寫、第一段寫在開頭、第二段往後一個位元組、說的長度是要的不是 ring 的、還一塊不是 pipe 的 ring、不留備用。`Pool::trim`：留得比要的少、短的先放、放掉的不扣、出去了的也算空著。


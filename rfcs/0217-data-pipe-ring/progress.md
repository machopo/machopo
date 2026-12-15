# RFC 0217 的進度：data pipe 的位元組放進共用記憶體的 ring

- 開始日期：2026-12-15
- 驗證平台：Linux（Fedora 45，Ryzen AI 9 HX 370，24 核、62 GiB），Rust 1.99.0；macOS 和 Windows 沒有跑

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a `core::ring`（Verus）、ring 的池子（`Rings`）和放掉空著的（`Pool::trim`）、寫 ring 的 `unsafe` 和 `soundness.md` | ✅ | 2026-12-15 |
| 1b 訊息、`feed_pipes` 寫 ring、renderer 的 IO thread 從 ring 讀、長度、上限和失敗；`Pipe.tla` 加上 ring | ✅ | 2026-12-15 |
| 1c 量 B-1、容量、備用的量 | ✅ | 2026-12-16 |
| 2a B-2 | ✅ | 2026-12-16 |
| 2b 量 B-2 和驗收、收尾 | | |

## 驗收

### 1a

| 項目 | 怎麼驗證 |
| --- | --- |
| 管道的第 `k` 個位元組在 ring 的 `k % L`；一段最多兩段、都在 ring 裡；接著寫的那幾段不和還沒讀的重疊（數字不是一條管道會有的、或放不下時回 `None`） | `python3 scripts/test.py ipc verus`（`core/ring.rs`）；`cargo test -p ipc --lib -- core::ring` |
| `Rings`：一塊 ring 從 `take` 到 `give_back` 是一條管道的；只有那段期間寫得進去，寫在 `write_runs` 說的地方，放不下時什麼都不寫；空著的超過備用的量時從最長的放掉，管道的不放；上限照 `Pool` | `cargo test -p ipc --lib -- core::region`；`region` fuzzer 和它的 seeds（`cargo test -p ipc --test it region_fuzz`） |
| `Pool::trim`：空著的從最長的拿走，到不超過要留的量；出去了的不拿 | `cargo test -p ipc --lib -- core::region::tests::free_regions_past` |
| 新的 `unsafe`（`Rings::write`）在 Miri 底下 | `python3 scripts/test.py ipc miri` |

### 1b

| 項目 | 怎麼驗證 |
| --- | --- |
| pipe 的位元組不在訊息裡：寫進 ring、`PipeData` 只帶數量，renderer 的 IO thread 從 ring 複製出來；子資源的 body 複製 2 次 | `cargo test -p shell --test it -- hot_paths::`（`ipc::CopyToRing`、`ipc::CopyFromRing`，沒有 `CopyToMessage`）；`cargo test -p ipc --test it -- endpoint:: process_channel::` |
| ring 照 body 的長度：知道而且比容量短時是放得下它的大小，不然是容量；`net`（HTTP 沒有解碼的、整個在手上的、`blob:`）和 `blob_storage` 給長度 | `endpoint::a_pipes_ring_is_as_long_as_its_body_when_that_is_known_and_shorter`；`net` 的 `url_loader::tests`、`http::tests`；`blob_storage` 的每個讀（`drain_stream`）；`hot_paths` 的 `1 ipc::NewRing of 64 KiB` |
| 讀的一端放掉時送一次 `PipeClosed`，之後 ring 才給下一條 pipe；空著的超過 8 MiB 時從最長的放掉（`Withdrawn`）；同一個工作量的第二輪不建 ring | `endpoint::rings_are_made_as_pipes_need_them_up_to_the_limit_and_kept_up_to_the_spare`、`a_reader_that_goes_stops_the_pipes_source`、`a_ring_whose_reader_let_go_is_the_next_pipes_with_nothing_more_on_its_way`；`hot_paths` 的 `a_small_script` 第二次、`a_workers_imported_script`、`a_workers_fetch` |
| 不照規則的對端：關兩次、關沒開過的、一次說的比 ring 長、ring 被還開著的 pipe 拿著、不是 ring 的編號，都是壞訊息 | `endpoint::whatever_a_child_sends_that_ours_wouldnt_closes_the_channel`、`a_child_keeps_to_what_its_host_may_send_too`；`pipe`、`endpoint` fuzzer |
| ring 用完：子資源、同步 XHR、worker 的 script、讀 Browser 那一側的 blob、shared worker 的 script 照「失敗」的表失敗，導覽 commit `ERR_INSUFFICIENT_RESOURCES` 的錯誤頁；放掉之後載入得了 | `python3 scripts/test.py boundary pipes-past-the-ring-limit` |
| 協定：讀的一端還可能讀時，ring 不為別的 pipe 寫、不放掉；讀到結尾也送關掉 | `python3 scripts/test.py ipc tla`（`Pipe.tla` 的 `NoStrayRead`、`NoStrayWrite`、`CloseHeard`、`RingReturned`） |
| 新的 `unsafe`（`copy_out_of_ring`）在 Miri 底下 | `python3 scripts/test.py ipc miri` |

### 2a

| 項目 | 怎麼驗證 |
| --- | --- |
| renderer 那一側的 `Consumer` 背後是 ring：IO thread 收到 `PipeData` 只記寫了多少、叫醒讀的一方，讀的一方從 ring 複製（`read`），或直接接在自己的 buffer 後面（`read_into`）；照順序、不多讀、讀到結尾才 `Done`；說寫了的加上還沒讀的比 ring 長是壞訊息 | `cargo test -p ipc --lib -- data_pipe::`；`endpoint`、`pipe_in_message` 的測試；`endpoint::a_child_keeps_to_what_its_host_may_send_too` |
| 讀的一端放掉時，先標成關掉、才送 `PipeClosed`：IO thread 看到同一塊 ring 被下一條管道要時，知道前一條已經不讀了 | `data_pipe::tests::a_ring_is_the_pipes_no_more_before_its_reader_tells_it_let_go`；`endpoint::a_ring_whose_reader_let_go_is_the_next_pipes_with_nothing_more_on_its_way` |
| 收齊的 body 從 ring 直接讀到 body 的後面（`body_collector`），沒有另外接成一塊的那一次：每個位元組複製 2 次；串流的 body 由讀它的 thread 從 ring 複製（第 17 條） | `cargo test -p shell --test it -- hot_paths::`（`a_streamed_body` 的 `ipc::CopyFromRing [CrRendererMain]`、`a_workers_fetch` 的 `[DedicatedWorker thread]`；收齊的在 `Chrome_ChildIOThread`）；少的那一次複製不是 span，由 2b 的 `bench.py ipc` 量 |
| `body_collector` 照舊：照 `Content-Length` 先留空間、不超過上限、多一個位元組就失敗 | `cargo test -p renderer --lib -- body_collector` |
| 讀的一方從 ring 複製（`copy_out_of_ring` 接在呼叫的人的 `Vec` 後面）在 Miri 底下 | `python3 scripts/test.py ipc miri`（核心和 `data_pipe::` 的單元測試，和端點的測試） |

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


### 1b（2026-12-15，Linux）

- **新的測試**：
  - `ipc` 的端點：ring 照 body 的長度（`a_pipes_ring_is_as_long_as_its_body_when_that_is_known_and_shorter`，包括說的比 pipe 長、長度 0）；上限和備用（`rings_are_made_as_pipes_need_them_up_to_the_limit_and_kept_up_to_the_spare`）；讀的一端放掉、什麼都沒在路上時 ring 給下一條（`a_ring_whose_reader_let_go_is_the_next_pipes_with_nothing_more_on_its_way`）；child 開不了 pipe、第二次也一樣；通道結束之後 ring 都放掉、再開 pipe 不建；不照規則的 host 和 child（關兩次、關沒開過的、一次說的比 ring 長、`RingTaken`（包括放掉的那條讓出 ring 之後，下一條的 ring 被第三條要）、不是 ring 的編號）。`core::region` 的 `copy_out_of_ring`（繞過結尾、整個 ring、比 ring 長）；`core::pipe` 的關掉（一條關一次、結束的也等關掉才還 ring）。
  - `pipe` fuzzer 改成真的 ring（讀的一端從 ring 複製；關掉只送一次；ring 還回來之後不寫），`endpoint` fuzzer 加上 ring（每一步檢查空著的不超過備用、合計不超過上限，通道結束之後沒有 ring）。
  - `net`：`http::tests`（解碼的 body 不知道長度）、`url_loader::tests`（整個在手上的、`blob:`、丟掉的）；`blob_storage` 的每個讀檢查 pipe 說的長度。
  - `hot_paths`：數 `ipc::NewRing`、`ipc::DropRing`；第二個小 script、worker 的 `fetch()` 不建 ring。
  - `Pipe.tla`：見下面的模型。
  - 情境 `pipes-past-the-ring-limit`：一個接一個 520 個 1 KiB 的 gzip `fetch()` 不讀，之後同步 XHR、worker 的 script、讀 IndexedDB 的 blob、導覽、另一個 shared worker 的 script（第一個 shared worker 先把它那個 process 的 ring 用完）照「失敗」的表失敗，放掉之後導覽載入得了。
- **情境的第一版**：原本是 520 個 1 MiB 的 `fetch()`、記憶體上限 384 MiB，結果 Browser 多了 943 MiB。ring 用到 256 MiB 是對的，多的是 network service 那一側每個載入的 512 KiB data pipe（ring 滿了它也滿）和連線的緩衝區，每個載入約 1.8 MiB，和 `fetches-unread-at-once`（每個 1.85 MiB）一樣，是「沒有同時的載入數的上限」那條已知限制。改成 1 KiB 的 gzip：一樣每個拿 512 KiB 的 ring，Browser 寫到的只有 1 KiB，記憶體在預設的 128 MiB 以內（27 MiB）。另外兩件：頁面自己的文件讀完之後留下一塊空的 64 KiB ring，所以拿來測失敗的載入都要比 64 KiB 長（1 MiB 的 script、不知道長度的 gzip）；harness 回報用的 `fetch()` 的回應不讀，各拿著一塊 ring 到被 GC 為止，上限前剩下的空間只放得下約 7 個，改成回應一到就 cancel 它的 body（`tests/boundary/harness.js` 的 `report`）。
- **fuzz 找到的 bug**：`endpoint` fuzzer 在 5 分鐘裡找到一個 6 個位元組的輸入：child 送一則帶 handle 的 frame（壞訊息，通道結束、ring 都放掉），之後 Browser 送一則帶 pipe 的訊息，`make_ring` 先把新建的 ring 加進池子才送 `Granted`，送不出去回 `Gone`，那塊 ring 就留在已經結束的通道裡，到最後一個 `Link` 被丟掉為止。改成送出去了才加進池子；`open_pipe` 失敗時還回去的 ring 也照備用的量放掉（和 `PipeClosed` 用同一個 `give_back_ring`）。輸入放進 `crates/ipc/fuzz/regressions/endpoint/a-ring-made-for-a-pipe-after-the-channel-is-over.bin`。
- **mutation test**（`python3 scripts/test.py mutate rfcs/0217-data-pipe-ring/mutants-1b.toml`，31 條；`ipc` 的用 `cargo test -p ipc`，備用的量和 `net` 給 pipe 長度的用 `hot_paths`，`net` 算長度的用它的單元測試，`blob_storage` 用它的測試，Browser 的錯誤頁用 `test.py boundary pipes-past-the-ring-limit`）：最後全部抓到。第一輪 29 條（Browser 那條另外跑）抓到 26 條，沒抓到的 3 條補了測試：
  - 不能附 handle 的一端也建 ring：child 的通道本來就不讓它附 handle，第一次照樣是 `Refused`，但 ring 已經在池子裡，第二次帶 pipe 時會用到一塊對方不知道的 ring。測試補上第二次。
  - 讀的一端不記讀到 ring 的哪裡（每次從開頭複製）：測試的 `pattern` 每 256 個位元組重複，而每段都從 1 KiB 的倍數開始，讀錯地方讀到的位元組一樣。`pattern` 改成不以 2 的次方為週期。
  - 丟掉的 body 也說它的長度：單元測試丟掉的是整個在手上的 body，它丟掉之後本來就是 0。改成丟掉 `blob:` 的。
  - 修 fuzz 找到的 bug 之後，`PipeClosed` 的三條對回搬到 `give_back_ring` 的程式，加一條「沒告訴對方的 ring 也留著」：一開始沒抓到（`open_pipe` 失敗時也會照備用的量放掉，fuzzer 只檢查空著的不超過備用），fuzzer 加上「通道結束之後沒有 ring」、端點的測試加上通道結束之後 `rings() == (0, 0)` 之後抓到。
  - 照程式看是等價的、沒有列進清單（沒有跑）的兩處：`make_ring` 裡的 `admits`（`Pool::add` 也檢查，拿掉只是先建再丟）；`PipeData` 的「讀的一端已經放掉就不複製」（拿掉時照樣複製、`try_write` 回 `Closed`、一樣取消，只多一次複製）。
- **模型**（`python3 scripts/test.py ipc tla`）：四個模型都成立；`Pipe.tla` 的不變式 `NoStrayRead`、`NoStrayWrite`、`CloseHeard`、`RingReturned` 在五種大小（容量 1 到 6）成立，不照規則的讀的一端（hostile）底下 `NoStrayWrite` 也成立（最大的 22,271,256 個狀態，37 秒）；四個新的 mutation（關掉之後還寫、結束時就還 ring、讀到結尾不送關掉、關掉之前就放掉）在每種大小都有反例。
- **fuzz**（`python3 scripts/test.py ipc fuzz`，各 5 分鐘，開 ASan）：`frame` 9,878,940 次、`pipe` 648,718 次、`region` 635,131 次，沒有失敗；`endpoint` 找到上面的 bug，修好之後（加上通道結束之後沒有 ring 的檢查）再跑 5 分鐘 917,055 次，沒有失敗。
- **壓力測試**（`python3 scripts/test.py boundary`，修 fuzz 的 bug 之前）：68 個情境，`long-window-name` 意外通過（Browser 多 116 MiB，上限 128 MiB；使用者說它之前就常常這樣，沒有重跑），其他照預期。`pipes-past-the-ring-limit`：Browser 多 27 MiB、兩個 renderer 最多 168 MiB、開著的檔案 196 個；`fetches-unread-at-once` 多 350 MiB（照預期的 `browser-memory`）。修 fuzz 的 bug 之後再跑 `pipes-past-the-ring-limit`：通過，多 28 MiB、開著的檔案 230 個。
- **WPT**（`python3 scripts/test.py wpt fetch/ xhr/ workers/ html/semantics/scripting-1/ FileAPI/`，1,857 個測試、15,009 個 subtest）：一個不照預期，`xhr/send-content-type-string.htm` 的兩個 subtest 對調。查過：subtest 的編號照兩個 iframe 的 `load` 先後，XML 的那個（導覽還沒有 XML parser，當成 HTML）一定失敗，它先載入完是第 1 個、晚載入完是第 2 個，和 body 無關。在 `.ini` 把兩個都標成 known intermittent，寫上原因。
- **Miri**（`python3 scripts/test.py ipc miri`，`-Zmiri-strict-provenance`，修 fuzz 的 bug 之前編的；那個修正只動 safe 的程式）：核心的單元測試 67 個（1 個照設計在 Miri 底下跳過），包括 `copy_out_of_ring` 繞過 ring 的結尾的那個；端點的整合測試 35 個，包括 pipe 跟著訊息過去、不照規則的 host 和 child 的；都通過，沒有洩漏。核心的 760 秒，整合的約 2 小時（同時跑著 fuzz、WPT 和情境）。
- **其他**：`cargo test -p ipc`（lib 102、整合 129）、`-p net -p blob_storage -p protocol`、`-p browser`（239、390）、`-p shell --test it -- hot_paths::`（15）都通過；`cargo clippy -p ipc -p net -p blob_storage -p protocol -p browser -p shell --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`、`tla` 都通過。Verus 證明的三個檔案（`fit.rs`、`credit.rs`、`ring.rs`）這一步沒有動，沒有重跑。

### 1c（2026-12-15 到 16，Linux，AMD Ryzen AI 9 HX 370，接電源）

- **新建的 ring**（第 15 條）：每個 case 開 `MACHOPO_TRACE` 跑一次（`bench.py ipc --cases <case> --runs 1`，12 個 iteration），數 Browser 的 `ipc::NewRing`、`ipc::DropRing`。備用 8 MiB、容量 512 KiB：

  | case | 載入 | 新建 | 放掉 |
  | --- | --- | --- | --- |
  | `small-scripts`（200 個 2 KiB） | 2,400 | 84 塊 64 KiB | 0 |
  | `medium-scripts`（48 個 256 KiB） | 576 | 41 塊 256 KiB、1 塊 64 KiB | 10 塊 256 KiB |
  | `fetch-body` | 12 | 1 塊 512 KiB | 0 |
  | `script` | 12 | 1 塊 512 KiB、1 塊 64 KiB | 0 |
  | `cookie-round-trip-while-loading` | iframe 一直載入，不固定 | 1 塊 512 KiB、1 塊 64 KiB | 0 |

  64 KiB 的那一塊是頁面自己的文件的。`small-scripts` 的 200 個不會同時開著，最多約 84 個；只有 `medium-scripts` 重建，12 個 iteration 一共約 10 塊。開著 trace 會慢，同時開著的數目可能和不開時不同。
- **B-1 對 RFC 0215 做完時**（`python3 scripts/bench.py ipc --against b00791b2 --runs 5`，每邊 5 次輪流，每次 10 個值；中位數（95% 區間））：沒有變差的；`fetch-body`、`script`、`medium-scripts` 變快，區間不重疊。

  | case | 單位 | `b00791b2` | B-1 | 時間比 |
  | --- | --- | --- | --- | --- |
  | `fetch-body` | MiB/s | 2711.9（2560.0–2831.9） | 3232.3（3018.9–3368.4） | 0.84 |
  | `script` | MiB/s | 981.6（963.9–1012.7） | 1111.1（1081.1–1126.8） | 0.88 |
  | `small-scripts` | µs | 182.2（179.0–185.5） | 178.3（177.0–181.0） | 0.98 |
  | `medium-scripts` | MiB/s | 960.0（937.5–983.6） | 1025.6（991.7–1043.5） | 0.94 |
  | `frame-round-trip` | µs | 30.5（30.0–31.0） | 30.9（30.4–31.8） | 1.01 |
  | `cookie-round-trip` | µs | 12.0（11.7–12.3） | 12.5（12.2–12.6） | 1.04 |
  | `cookie-round-trip-while-loading` | µs | 15.5（14.2–16.8） | 14.2（13.6–14.4） | 0.92 |
  | `post-message` | MiB/s | 1564.8（1553.4–1584.2） | 1568.6（1538.5–1584.2） | 1.00 |
- **容量 2 MiB 對 512 KiB**（第 8 條；臨時把 `net` 和 `blob:` 的 pipe 容量改成 2 MiB，`python3 scripts/bench.py ipc --against 03948f8e --cases fetch-body,script,cookie-round-trip-while-loading --runs 5`，`03948f8e` 是 B-1；只有這三個 case 的 body 超過 512 KiB）：2 MiB 沒有比較快，`script` 慢了，區間不重疊。容量留 512 KiB。

  | case | 單位 | 512 KiB | 2 MiB | 時間比 |
  | --- | --- | --- | --- | --- |
  | `fetch-body` | MiB/s | 3091.9（2963.0–3299.0） | 3047.6（2963.0–3137.3） | 1.01 |
  | `script` | MiB/s | 1142.9（1126.8–1142.9） | 1088.5（1066.7–1111.1） | 1.05 |
  | `cookie-round-trip-while-loading` | µs | 14.2（13.6–14.5） | 14.0（13.5–14.7） | 0.99 |
- **備用：全部留著對 8 MiB**（第 15 條；臨時把 `RING_SPARE` 改成上限，`python3 scripts/bench.py ipc --against 03948f8e --cases medium-scripts --runs 5`）：1021.3（1000.0–1043.5）對 1008.4（967.7–1025.6）MiB/s，時間比 0.99，區間重疊。開 trace 跑一次：全部留著新建 37 塊 256 KiB、1 塊 64 KiB，不放。全部留著不比較快，所以不量 16 MiB，備用留 8 MiB。
- 三個臨時改動都已還原（`git diff` 只剩 `BODY_PIPE_CAPACITY` 的註解：寫明 512 KiB 是 Chromium 在 ChromeOS 和 32 位元上的、2 MiB 在這裡沒有比較快）。`../machopo-against` 留在 `03948f8e`。
- **第 1 段做完**（1c 的改動上，Linux）：`cargo test --workspace --no-fail-fast` 7,723 個通過、0 個失敗、2 個 ignored（70 個 binary）；`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py docs` 通過。

### 2a（2026-12-16，Linux）

- **新的測試**：`data_pipe` 的單元測試，背後是 ring 的那一種（ring 用 `Rings` 寫進一塊 `HeapMemory`）：照寫的位置讀、繞過 ring 的結尾、`read` 和 `read_into` 混著讀、每次讀都回報、結尾之前讀完剩下的；說寫了的加上還沒讀的比 ring 長是 `Full`，讀了才有空間；讀的一方放掉時，它的 `ReadObserver` 被 drop 之前已經標成關掉；沒東西讀之後有新的才叫醒、開始 watch 時可讀就當場叫、結尾也叫；同一個 process 的那一種的 `read_into`。`core::region` 的 `copy_out_of_ring` 接在呼叫的人的 `Vec` 後面、空間不夠就不複製。`body_collector` 照 `Content-Length` 留的空間改從 `start` 測（原本測的 `append` 拿掉了）。`hot_paths` 的 `a_streamed_body`、`a_workers_fetch` 改成在讀的 thread 上 `ipc::CopyFromRing`。
- **mutation test**（`python3 scripts/test.py mutate rfcs/0217-data-pipe-ring/mutants-2a.toml`，20 條；`ipc` 的用 `cargo test -p ipc`，`body_collector` 的用它的單元測試）：全部抓到。「寫了之後不叫醒讀的一方」第一次編譯不過（`None` 沒寫型別），改好單獨跑之後抓到。沒有列進清單、照程式看是等價的：同一個 process 的那一種 `read_into` 先 `try_reserve`（拿掉時 `extend_from_slice` 照樣長，只是沒有記憶體時 abort 而不是回錯誤，測不到）；`body_collector` 改回 `read` 加上接起來（行為一樣，多一次複製，不是 span：由 2b 的 `bench.py ipc` 量）。
- **Miri**（`python3 scripts/test.py ipc miri`，這一步起也跑 `data_pipe::` 的單元測試）：核心和 `data_pipe` 的單元測試 73 個（1 個照設計跳過），816 秒；端點的整合測試 35 個，約 2 小時（同時跑著 fuzz、壓力測試和 WPT）；都通過，沒有洩漏。
- **fuzz**（`python3 scripts/test.py ipc fuzz`，各 5 分鐘）：`endpoint` 847,119 次、`frame` 11,825,332 次、`pipe` 700,064 次、`region` 665,679 次，沒有失敗。
- **壓力測試**（`python3 scripts/test.py boundary pipes-past-the-ring-limit fetches-unread fetches-unread-at-once`）：照預期。`pipes-past-the-ring-limit` 通過（Browser 多 31 MiB、renderer 最多 146 MiB、開著的檔案 206 個）；`fetches-unread` 通過（29 MiB）；`fetches-unread-at-once` 是預期的 `browser-memory`（381 MiB）。
- **WPT**（`python3 scripts/test.py wpt fetch/ xhr/ workers/ html/semantics/scripting-1/ FileAPI/`）：16,866 個檢查，都照預期（33 個 known intermittent）。
- **其他**：`cargo test -p ipc -p renderer -p net -p blob_storage -p browser -p dom_js`、`-p shell --test it -- hot_paths::`（15）通過；`cargo clippy -p ipc -p renderer -p shell --all-targets -- -D warnings`、`cargo fmt`、`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 通過。協定的訊息沒有改，`Pipe.tla` 沒有重跑；Verus 證明的檔案沒有動。

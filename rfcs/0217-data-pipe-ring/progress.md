# RFC 0217 的進度：data pipe 的位元組放進共用記憶體的 ring

- 開始日期：2026-12-15
- 完成日期：2026-12-16
- 驗證平台：Linux（Fedora 45，Ryzen AI 9 HX 370，24 核、62 GiB），Rust 1.99.0；macOS 和 Windows 沒有跑

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a `core::ring`（Verus）、ring 的池子（`Rings`）和放掉空著的（`Pool::trim`）、寫 ring 的 `unsafe` 和 `soundness.md` | ✅ | 2026-12-15 |
| 1b 訊息、`feed_pipes` 寫 ring、renderer 的 IO thread 從 ring 讀（B-1）、長度、上限和失敗；`Pipe.tla` 加上 ring | ✅ | 2026-12-15 |
| 1c 量 B-1、容量、備用的量 | ✅ | 2026-12-16 |
| 2a B-2：背後是 ring 的 `Consumer`、直接接在 buffer 後面的讀法（`read_into`）、`body_collector` 用它 | ✅ | 2026-12-16 |
| 2b 量 B-2 和驗收、收尾 | ✅ | 2026-12-16 |

## 驗收

mutation test 的結果在下面「做過的檢查」各段；spec 已刪，要看的話在 git 的歷史裡。

### ring 的位置和池子（`ipc` 的核心）

| 項目 | 怎麼驗證 |
| --- | --- |
| 管道的第 `k` 個位元組在 ring 的 `k % L`；一段最多兩段、都在 ring 裡；接著寫的那幾段不和還沒讀的重疊（數字不是一條管道會有的、或放不下時回 `None`） | `python3 scripts/test.py ipc verus`（`core/ring.rs`）；`cargo test -p ipc --lib -- core::ring` |
| `Rings`：一塊 ring 從 `take` 到 `give_back` 是一條管道的；只有那段期間寫得進去，寫在 `write_runs` 說的地方，放不下時什麼都不寫；空著的超過備用的量時從最長的放掉（`Pool::trim`），管道的不放；上限照 `Pool` | `cargo test -p ipc --lib -- core::region`；`region` fuzzer 和它的 seeds（`cargo test -p ipc --test it region_fuzz`） |
| 從 ring 讀（`copy_out_of_ring`）：照寫的位置、繞過結尾，接在呼叫的人的 `Vec` 後面；ring 裡沒有那麼多、或留的空間不夠時不複製 | `cargo test -p ipc --lib -- core::region::tests::a_pipes_bytes_are_read_out_of_its_ring_where_they_were_written` |
| 寫 ring（`Rings::write`）和從 ring 讀（`copy_out_of_ring`）的 `unsafe` 在 Miri 底下 | `python3 scripts/test.py ipc miri`（核心和 `data_pipe::` 的單元測試，和端點的測試） |

### 通道上的 pipe（`ipc` 的端點和協定）

| 項目 | 怎麼驗證 |
| --- | --- |
| pipe 的位元組不在訊息裡：Browser 寫進 ring，`PipeData` 只帶數量 | `cargo test -p ipc --test it -- endpoint:: process_channel:: pipe_in_message::` |
| ring 照 body 的長度：知道而且比容量短時是放得下它的大小，不然是容量；`net`（HTTP 沒有解碼的、整個在手上的、`blob:`）和 `blob_storage` 給長度 | `endpoint::a_pipes_ring_is_as_long_as_its_body_when_that_is_known_and_shorter`；`net` 的 `url_loader::tests`、`http::tests`；`blob_storage` 的每個讀（`drain_stream`）；`hot_paths` 的 `1 ipc::NewRing of 64 KiB` |
| 讀的一端放掉時送一次 `PipeClosed`，之後 ring 才給下一條 pipe；空著的超過 8 MiB 時從最長的放掉（`Withdrawn`）；同一個工作量的第二輪不建 ring | `endpoint::rings_are_made_as_pipes_need_them_up_to_the_limit_and_kept_up_to_the_spare`、`a_reader_that_goes_stops_the_pipes_source`、`a_ring_whose_reader_let_go_is_the_next_pipes_with_nothing_more_on_its_way`；`hot_paths` 的 `a_small_script` 第二次、`a_workers_imported_script`、`a_workers_fetch` |
| 不照規則的對端：關兩次、關沒開過的、一次說的比 ring 長（或加上還沒讀的比 ring 長）、ring 被還開著的 pipe 拿著、不是 ring 的編號，都是壞訊息 | `endpoint::whatever_a_child_sends_that_ours_wouldnt_closes_the_channel`、`a_child_keeps_to_what_its_host_may_send_too`；`pipe`、`endpoint` fuzzer |
| 協定：讀的一端還可能讀時，ring 不為別的 pipe 寫、不放掉；讀到結尾也送關掉 | `python3 scripts/test.py ipc tla`（`Pipe.tla` 的 `NoStrayRead`、`NoStrayWrite`、`CloseHeard`、`RingReturned`） |

### renderer 讀的一端

| 項目 | 怎麼驗證 |
| --- | --- |
| `Consumer` 背後是 ring：IO thread 收到 `PipeData` 只記寫了多少、叫醒讀的一方；讀的一方從 ring 複製（`read`），或直接接在自己的 buffer 後面（`read_into`）；照順序、不多讀、讀到結尾才 `Done`；說寫了的加上還沒讀的比 ring 長是 `Full`，讀了才有空間 | `cargo test -p ipc --lib -- data_pipe::` |
| 讀的一端放掉時，先標成關掉、才送 `PipeClosed`：IO thread 看到同一塊 ring 被下一條 pipe 要時，前一條已經不讀了 | `data_pipe::tests::a_ring_is_the_pipes_no_more_before_its_reader_tells_it_let_go`；`endpoint::a_ring_whose_reader_let_go_is_the_next_pipes_with_nothing_more_on_its_way` |
| `body_collector` 從 ring 直接讀到 body 的後面：照 `Content-Length` 先留空間、不超過上限、多一個位元組就失敗 | `cargo test -p renderer --lib -- body_collector` |

### 頁面看得到的

| 項目 | 怎麼驗證 |
| --- | --- |
| 子資源的 body 複製 2 次（`ipc::CopyToRing` 和 renderer 的 IO thread 的 `ipc::CopyFromRing`），串流的 body 由讀它的 thread 從 ring 複製（main thread、worker 的 thread），沒有 `CopyToMessage` | `cargo test -p shell --test it -- hot_paths::` |
| ring 用完：子資源、同步 XHR、worker 的 script、讀 Browser 那一側的 blob、shared worker 的 script 照「失敗」的表失敗，導覽 commit `ERR_INSUFFICIENT_RESOURCES` 的錯誤頁；放掉之後載入得了；Browser 的記憶體在預設的 128 MiB 以內 | `python3 scripts/test.py boundary pipes-past-the-ring-limit` |

### 吞吐量（第 2、6 條）

| 項目 | 怎麼驗證 |
| --- | --- |
| `medium-scripts` 回到 RFC 0215 之前，其他 case 不比 RFC 0215 做完時差 | `python3 scripts/bench.py ipc --against 506a95fc --cases medium-scripts --runs 5`；`python3 scripts/bench.py ipc --against b00791b2 --runs 5` |
| B-2 對 B-1 | `python3 scripts/bench.py ipc --against c78d0910 --runs 5`（`c78d0910` 是 1b，B-1） |

## 做過的檢查（2026-12-15 到 16，Fedora 45）

### 1a：ring 的位置和池子

- **Verus**（`python3 scripts/test.py ipc verus`）：`ipc` 的證明從 19 個變成 28 個（`core/ring.rs` 的 9 個），0 個錯誤。把 `write_runs` 的「空的有多少」改大（`len - unread + unread / 2`）時 Verus 報後置條件和前置條件不成立。vstd 的 lemma 在 proof 裡寫完整路徑：一般的 build 拿掉 proof，`use` 會找不到。
- **兩個訊息的 buffer 用完會縮：寫了、量過、拿掉**（第 14 條）。編碼訊息的（`endpoint` 的 `Out.scratch`）照 `core::channel` 的 `SCRATCH_KEPT`，接收的（`core::frame` 的 `Decoder.partial`）先照同一條規則寫。獨立的 microbenchmark（照 `feed_checked` 的結構，256 MiB 的訊息流過，mimalloc，7 次的中位數）量到那條規則在有負載時幾乎每次讀都觸發（1,024 次讀縮了 1,020 次）：1 MiB 的訊息、一次讀 64 KiB，一直留著 8.36 ms、留下的不超過 64 KiB 就縮 16.88 ms、清空了才放掉 8.41 ms（glibc 底下三種一樣，縮和長都原地 realloc）。改成清空了才放掉之後，整條的路 `post-message` 還是慢了 21%（數字在下面的 `bench.py ipc`）：沒有空的 region 時 32 MiB 放在訊息裡，放掉了的 buffer 每則都要從頭長一次。使用者決定中途加的都先拿掉，放進「之後的可能」。
- **mutation test**（`mutants-1a.toml`，測試指令 `cargo test -p ipc --lib -- core::ring core::region`）：拿掉兩個 buffer 之前 21 條全部抓到；拿掉之後剩下的 17 條再跑一次，全部抓到。`core::ring`：位置差一、第一段超過 ring 的結尾、比 ring 長的一段、寫比空的多一個位元組、沒讀的比送的多或比 ring 長時照樣算。`Rings`：寫空著的 ring、不管還沒讀的寫、第一段寫在開頭、第二段往後一個位元組、說的長度是要的不是 ring 的、還一塊不是 pipe 的 ring、不留備用。`Pool::trim`：留得比要的少、短的先放、放掉的不扣、出去了的也算空著。
- **fuzz**（`python3 scripts/test.py ipc fuzz`，各 5 分鐘，開 ASan）：`endpoint` 1,389,847 次、`frame` 12,916,252 次、`pipe` 4,474,740 次、`region` 848,819 次，沒有失敗（`frame` 用清空了才放掉的規則再跑 5 分鐘，10,705,602 次）。`region` 多了 ring 的模型：每一步檢查每條 pipe 還沒讀的位元組沒變、讀到的是寫的、放掉的是空著的、最長的先、剩下的不超過備用的量。
- **Miri**（`python3 scripts/test.py ipc miri`，`-Zmiri-strict-provenance`）：核心的單元測試 66 個（1 個照設計跳過）、端點的整合測試 35 個，都通過，沒有洩漏。

### 1b：pipe 的位元組在 ring 裡（B-1）

- **新的測試**：`ipc` 的端點（ring 照 body 的長度，包括說的比 pipe 長、長度 0；上限和備用；讀的一端放掉、什麼都沒在路上時 ring 給下一條；child 開不了 pipe、第二次也一樣；通道結束之後 ring 都放掉；不照規則的 host 和 child）；`core::region` 的 `copy_out_of_ring`；`core::pipe` 的關掉；`pipe` fuzzer 改成真的 ring，`endpoint` fuzzer 加上 ring（每一步檢查空著的不超過備用、合計不超過上限，通道結束之後沒有 ring）；`net` 和 `blob_storage` 給的長度；`hot_paths` 數 `ipc::NewRing`、`ipc::DropRing`；`Pipe.tla`；情境 `pipes-past-the-ring-limit`。
- **情境的第一版**：原本是 520 個 1 MiB 的 `fetch()`，Browser 多了 943 MiB：ring 用到 256 MiB 是對的，多的是 network service 那一側每個載入的 512 KiB data pipe 和連線的緩衝區（每個載入約 1.8 MiB，和 `fetches-unread-at-once` 一樣，是「沒有同時的載入數的上限」那條已知限制）。改成 1 KiB 的 gzip：一樣每個拿 512 KiB 的 ring，Browser 寫到的只有 1 KiB。另外兩件：頁面自己的文件讀完之後留下一塊空的 64 KiB ring，所以拿來測失敗的載入都比 64 KiB 長；harness 回報用的 `fetch()` 的回應不讀，各拿著一塊 ring 到被 GC 為止，改成回應一到就 cancel 它的 body（`tests/boundary/harness.js` 的 `report`）。
- **fuzz 找到的 bug**：`endpoint` fuzzer 在 5 分鐘裡找到一個 6 個位元組的輸入：child 送一則帶 handle 的 frame（壞訊息，通道結束、ring 都放掉），之後 Browser 送一則帶 pipe 的訊息，`make_ring` 先把新建的 ring 加進池子才送 `Granted`，送不出去回 `Gone`，那塊 ring 留在已經結束的通道裡，到最後一個 `Link` 被丟掉為止。改成送出去了才加進池子；`open_pipe` 失敗時還回去的 ring 也照備用的量放掉。輸入放進 `crates/ipc/fuzz/regressions/endpoint/a-ring-made-for-a-pipe-after-the-channel-is-over.bin`。
- **mutation test**（`mutants-1b.toml`，31 條；`ipc` 的用 `cargo test -p ipc`，備用的量和 `net` 給長度的用 `hot_paths`，`net` 算長度的用它的單元測試，`blob_storage` 用它的測試，Browser 的錯誤頁用 `test.py boundary pipes-past-the-ring-limit`）：最後全部抓到。第一輪沒抓到、補了測試的 3 條：不能附 handle 的一端也建 ring（第一次照樣是 `Refused`，測試補上第二次）；讀的一端每次從 ring 的開頭複製（測試的 `pattern` 每 256 個位元組重複、每段從 1 KiB 的倍數開始，改成不以 2 的次方為週期）；丟掉的 body 也說它的長度（改成丟掉 `blob:` 的）。修 fuzz 的 bug 之後加的「沒告訴對方的 ring 也留著」一開始沒抓到，fuzzer 加上「通道結束之後沒有 ring」、端點的測試加上 `rings() == (0, 0)` 之後抓到。照程式看是等價的、沒有跑：`make_ring` 裡的 `admits`（`Pool::add` 也檢查）；`PipeData` 的「讀的一端已經放掉就不複製」（只多一次複製）。
- **模型**（`python3 scripts/test.py ipc tla`）：四個模型都成立；`Pipe.tla` 的不變式在五種大小（容量 1 到 6）成立，不照規則的讀的一端底下 `NoStrayWrite` 也成立（最大的 22,271,256 個狀態，37 秒）；四個新的 mutation（關掉之後還寫、結束時就還 ring、讀到結尾不送關掉、關掉之前就放掉）在每種大小都有反例。
- **fuzz**：`frame` 9,878,940 次、`pipe` 648,718 次、`region` 635,131 次，沒有失敗；`endpoint` 找到上面的 bug，修好之後 917,055 次，沒有失敗。
- **壓力測試**（`python3 scripts/test.py boundary`）：68 個情境，`long-window-name` 意外通過（見下一段），其他照預期。`pipes-past-the-ring-limit`（修 fuzz 的 bug 之後）通過，Browser 多 28 MiB、開著的檔案 230 個；`fetches-unread-at-once` 多 350 MiB（照預期的 `browser-memory`）。
- **WPT**（`python3 scripts/test.py wpt fetch/ xhr/ workers/ html/semantics/scripting-1/ FileAPI/`，1,857 個測試、15,009 個 subtest）：`xhr/send-content-type-string.htm` 的兩個 subtest 對調：subtest 的編號照兩個 iframe 的 `load` 先後，XML 的那個（導覽還沒有 XML parser）一定失敗，和 body 無關。在 `.ini` 把兩個都標成 known intermittent，寫上原因。
- **Miri**：核心的單元測試 67 個（1 個照設計跳過）、端點的整合測試 35 個，都通過，沒有洩漏。

### 1b 之後：`long-window-name`（不是這份的改動，merge 前拿掉）

從 RFC 0211 第 2a 段起每一次整套都非預期地通過（Browser 多 116 到 122 MiB，上限 128 MiB）：25 M 字元留下的剛好在上限之下。不標成 intermittent（那樣通過和失敗都算照預期，什麼都守不住）；使用者決定把名字加長到 50 M 字元：5 次都是 `browser-memory`，Browser 多 228 到 230 MiB。這個改動在這個 branch 上 commit 過；merge 前 rebase 到 `main` 時，`main` 已經有 RFC 0216：跨 process 的 frame 名字最多 64 KiB，Browser 不再留整個名字，這個情境改成預期通過。加長的理由不在了，那個 commit 在 rebase 時跳過，情境照 `main` 的。

### 1c：量 B-1、容量、備用的量

- **新建的 ring**（第 15 條）：每個 case 開 `MACHOPO_TRACE` 跑一次（`bench.py ipc --cases <case> --runs 1`，12 個 iteration），數 Browser 的 `ipc::NewRing`、`ipc::DropRing`。備用 8 MiB、容量 512 KiB：

  | case | 載入 | 新建 | 放掉 |
  | --- | --- | --- | --- |
  | `small-scripts`（200 個 2 KiB） | 2,400 | 84 塊 64 KiB | 0 |
  | `medium-scripts`（48 個 256 KiB） | 576 | 41 塊 256 KiB、1 塊 64 KiB | 10 塊 256 KiB |
  | `fetch-body` | 12 | 1 塊 512 KiB | 0 |
  | `script` | 12 | 1 塊 512 KiB、1 塊 64 KiB | 0 |
  | `cookie-round-trip-while-loading` | iframe 一直載入，不固定 | 1 塊 512 KiB、1 塊 64 KiB | 0 |

  64 KiB 的那一塊是頁面自己的文件的。只有 `medium-scripts` 重建，12 個 iteration 一共約 10 塊。開著 trace 會慢，同時開著的數目可能和不開時不同。
- **B-1 對 RFC 0215 做完時**：沒有變差的；`fetch-body`、`script`、`medium-scripts` 變快，區間不重疊（數字在下面的 `bench.py ipc`）。
- **容量 2 MiB 對 512 KiB**（第 8 條；臨時把 `net` 和 `blob:` 的 pipe 容量改成 2 MiB）：2 MiB 沒有比較快，`script` 慢了 5%，區間不重疊。容量留 512 KiB；`BODY_PIPE_CAPACITY` 的註解原本說 512 KiB 是 Chromium 的，改成寫明那是 Chromium 在 ChromeOS 和 32 位元上的。
- **備用：全部留著對 8 MiB**（第 15 條；臨時把 `RING_SPARE` 改成上限）：`medium-scripts` 區間重疊。開 trace 跑一次：全部留著新建 37 塊 256 KiB、1 塊 64 KiB，不放。不量 16 MiB，備用留 8 MiB。
- 三個臨時改動都已還原。

### 2a：讀的一方直接從 ring 讀（B-2）

- **新的測試**：`data_pipe` 的單元測試，背後是 ring 的那一種（ring 用 `Rings` 寫進一塊 `HeapMemory`）：照寫的位置讀、繞過 ring 的結尾、`read` 和 `read_into` 混著讀、每次讀都回報、結尾之前讀完剩下的；說寫了的加上還沒讀的比 ring 長是 `Full`，讀了才有空間；讀的一方放掉時，它的 `ReadObserver` 被 drop 之前已經標成關掉；沒東西讀之後有新的才叫醒、開始 watch 時可讀就當場叫、結尾也叫；同一個 process 的那一種的 `read_into`。`copy_out_of_ring` 接在呼叫的人的 `Vec` 後面、空間不夠就不複製。`body_collector` 照 `Content-Length` 留的空間改從 `start` 測。`hot_paths` 的 `a_streamed_body`、`a_workers_fetch` 改成在讀的 thread 上 `ipc::CopyFromRing`。
- **mutation test**（`mutants-2a.toml`，20 條；`ipc` 的用 `cargo test -p ipc`，`body_collector` 的用它的單元測試）：全部抓到。「寫了之後不叫醒讀的一方」第一次編譯不過（`None` 沒寫型別），改好單獨跑之後抓到。沒有列進清單、照程式看是等價的：同一個 process 的那一種 `read_into` 先 `try_reserve`（拿掉時 `extend_from_slice` 照樣長，只是沒有記憶體時 abort 而不是回錯誤，測不到）；`body_collector` 改回 `read` 加上接起來（行為一樣，多一次複製，不是 span；2b 量到的時間也看不出來，記進 `docs/test-gaps.md` 的「沒有計數守著的優化」）。
- **`sanity.py tla` 漏跑**：2a 改了 `body_collector.rs`，`protocol` 的 `Bodies.tla` 記著它對照過的那一版，這一步沒有跑 `tla` 這一項，merge 前才看到。重新對照：模型的 `Collect` 一個位元組一個位元組讀、超過 `Limit` 就失敗並放掉 pipe；`drain` 最多讀到上限為止，到了上限再讀 1 個位元組，讀到就失敗，和模型一樣，協定沒有改，模型不用改，用 `sanity.py tla --update` 更新它記的 hash。
- **Miri**（這一步起也跑 `data_pipe::` 的單元測試）：核心和 `data_pipe` 的單元測試 73 個（1 個照設計跳過），816 秒；端點的整合測試 35 個，約 2 小時（同時跑著 fuzz、壓力測試和 WPT）；都通過，沒有洩漏。
- **fuzz**（各 5 分鐘）：`endpoint` 847,119 次、`frame` 11,825,332 次、`pipe` 700,064 次、`region` 665,679 次，沒有失敗。
- **壓力測試**（`pipes-past-the-ring-limit fetches-unread fetches-unread-at-once`）：照預期。`pipes-past-the-ring-limit` 通過（Browser 多 31 MiB、renderer 最多 146 MiB、開著的檔案 206 個）；`fetches-unread` 通過（29 MiB）；`fetches-unread-at-once` 是預期的 `browser-memory`（381 MiB）。
- **WPT**（和 1b 同樣的五個目錄）：16,866 個檢查，都照預期（33 個 known intermittent）。

### 2b：量 B-2 和驗收

- **B-2 對 B-1**（第 2、17 條；`--against 03948f8e`）：`fetch-body` 快了 10%（時間比 0.90），區間不重疊；其他 7 個 case 區間重疊，收齊 body 的 `script`、`medium-scripts` 也是。照第 2 條留 B-2；第 17 條要的 `fetch-body` 不變差也成立。為什麼快沒有取樣：照程式，`fetch-body` 的 main thread 複製的次數不變（B-1 從 `Bytes`、B-2 從 ring），少的是 renderer 的 IO thread 每段（平均約 260 KiB）配置一塊、複製一次、交給 main thread 放掉。收齊的 body 少的那一次複製在時間上看不出來，記進 `docs/test-gaps.md`（見 2a）。
- **驗收**（第 6 條）：B-2 對 RFC 0215 做完時（`--against b00791b2`）沒有變差的，`fetch-body`（0.75）、`medium-scripts`（0.91）變快，區間不重疊。`script` 和 1c 不同，這次區間重疊：同一個 `b00791b2` 這次量到 1066.7，1c 是 981.6，版本之間的差小於每次量之間的差。`medium-scripts` 對 RFC 0215 之前（`--against 506a95fc --cases medium-scripts`）區間重疊，照第 6 條算是回來了；中位數還慢 3%（時間比 1.03；RFC 0215 驗收時兩次是 1.09、1.05）。
- **收尾**：`Producer::try_write` 的註解原本說它給跨 process 的管道收的那一側用，B-2 之後那裡不經過它，改成給知道有空間的寫的一端（今天只有測試，十幾個檔案、約一百處用它一次把管道寫好，所以留著）；`crates/ipc/README.md` 跟著改。`docs/limitations.md` 的「隔離」加上第 14 條的那些只長不縮的。三個 mutation spec 刪掉。`../machopo-against` 留在 `506a95fc`。

### merge 前的 rebase

- rebase 到 `main` 的 `7490920a`（多了 RFC 0216 的上限和 RFC 0218 的草稿）：衝突在 `rfcs/README.md` 的索引、`net` 的 `url_loader.rs` 的測試模組（兩邊各加了一個測試，都留），和 `long-window-name`（跳過，見上面）。`docs/limitations.md` 新加的那條原本寫「幾十 MiB 的 `history.state`」，`main` 已經給它 16 MiB 的上限，照上限改。
- 2a 漏跑的 `sanity.py tla` 在這裡看到（見 2a）。
- `python3 scripts/test.py boundary pipes-past-the-ring-limit long-window-name`：照預期。`pipes-past-the-ring-limit` 通過（Browser 多 25 MiB、renderer 最多 147 MiB、開著的檔案 202 個）；`long-window-name` 照 `main` 的預期通過（多 2 MiB）。

### `bench.py ipc`

AMD Ryzen AI 9 HX 370，接電源，每邊 5 次輪流，每次 10 個值；中位數（95% 區間）。比的版本在 `../machopo-against`（build 在 `target/against`）；`b00791b2` 是 RFC 0215 做完時，`506a95fc` 是 RFC 0215 之前，`03948f8e` 是 B-1：量的時候是 1b 加上 `long-window-name` 的改動，merge 前 rebase 到 `main` 之後不在 `main` 的歷史裡（那個改動跳過，見上面），B-1 的程式在 1b 的 commit `c78d0910`。B-2 是 rebase 之前的 2a（`9752b806`），也不在 `main` 的歷史裡。

1a 兩個 buffer 都會縮（`--against b00791b2`）：其他 case 的區間都重疊，`post-message`（32 MiB 的 `ArrayBuffer`）1592.0（1568.6–1608.0）對 1311.5（1300.8–1333.3），時間比 1.21。只量 `post-message`、一次拿掉一個：只留接收的 1588.1 對 1388.3（1.14），只留編碼的 1576.4 對 1467.9（1.07），兩個都拿掉 1592.0 對 1596.0（1.00）。

1c B-1 對 RFC 0215 做完時（`--against b00791b2`）：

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

1c 容量 2 MiB 對 512 KiB（`--against 03948f8e --cases fetch-body,script,cookie-round-trip-while-loading`；只有這三個 case 的 body 超過 512 KiB）：

| case | 單位 | 512 KiB | 2 MiB | 時間比 |
| --- | --- | --- | --- | --- |
| `fetch-body` | MiB/s | 3091.9（2963.0–3299.0） | 3047.6（2963.0–3137.3） | 1.01 |
| `script` | MiB/s | 1142.9（1126.8–1142.9） | 1088.5（1066.7–1111.1） | 1.05 |
| `cookie-round-trip-while-loading` | µs | 14.2（13.6–14.5） | 14.0（13.5–14.7） | 0.99 |

1c 備用全部留著對 8 MiB（`--against 03948f8e --cases medium-scripts`）：1021.3（1000.0–1043.5）對 1008.4（967.7–1025.6），時間比 0.99。

2b B-2 對 B-1（`--against 03948f8e`）和對 RFC 0215 做完時（`--against b00791b2`）：

| case | 單位 | B-1（`03948f8e`） | B-2 | 時間比 | `b00791b2` | B-2 | 時間比 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `fetch-body` | MiB/s | 3122.0（3018.9–3333.3） | 3478.3（3368.4–3555.6） | 0.90 | 2712.1（2601.6–2807.0） | 3636.4（3516.5–3720.9） | 0.75 |
| `script` | MiB/s | 1111.1（1081.1–1159.4） | 1126.8（1039.0–1142.9） | 0.99 | 1066.7（1039.0–1081.1） | 1095.9（1052.6–1126.8） | 0.97 |
| `small-scripts` | µs | 179.5（178.0–182.0） | 178.8（176.5–181.5） | 1.00 | 181.3（177.0–185.5） | 177.0（175.0–179.5） | 0.98 |
| `medium-scripts` | MiB/s | 983.6（960.0–1008.4） | 1000.0（967.7–1025.6） | 0.98 | 923.1（839.2–960.0） | 1016.9（1000.0–1025.6） | 0.91 |
| `frame-round-trip` | µs | 30.2（29.4–30.6） | 30.6（30.2–31.6） | 1.01 | 30.6（30.4–31.6） | 30.5（30.0–31.2） | 1.00 |
| `cookie-round-trip` | µs | 12.0（11.8–12.4） | 12.5（12.3–12.7） | 1.05 | 12.2（12.1–12.4） | 12.4（12.1–12.6） | 1.02 |
| `cookie-round-trip-while-loading` | µs | 13.8（13.5–14.8） | 14.5（13.3–14.8） | 1.05 | 15.0（13.3–15.9） | 14.0（13.2–14.6） | 0.93 |
| `post-message` | MiB/s | 1596.0（1576.4–1616.2） | 1584.2（1568.6–1600.0） | 1.01 | 1592.0（1576.4–1600.0） | 1576.4（1561.0–1600.0） | 1.01 |

2b `medium-scripts` 對 RFC 0215 之前（`--against 506a95fc --cases medium-scripts`）：1061.9（1043.5–1081.1）對 1034.5（1016.9–1061.9），時間比 1.03。

### 每個階段結束的檢查

每一步都跑了改到的 crate 的測試、clippy（`-D warnings`）、`cargo fmt --check`、`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`（1b 還有 `tla`）。Verus 證明的三個檔案（`fit.rs`、`credit.rs`、`ring.rs`）1a 之後沒有動；2a 沒有改協定的訊息，`Pipe.tla` 沒有重跑。每個階段做完時跑整個 workspace（`cargo test --workspace --no-fail-fast`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`），都通過：

| 階段 | `cargo test --workspace` |
| --- | --- |
| 1 | 70 個測試 binary，7,723 個通過、2 個 ignored |
| 2 | 70 個，7,728 個通過、2 個 ignored |
| merge 前（rebase 到 `main` 的 `7490920a` 之後） | 70 個，7,755 個通過、2 個 ignored；`sanity.py` 的每一項（包括 `tla`）和 `protocol_overview.py --check` 也通過 |

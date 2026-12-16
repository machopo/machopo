# RFC 0219 的進度：renderer 送給 Browser 的大內容

- 開始日期：2026-12-16
- 驗證平台：Linux（Fedora 45，Ryzen AI 9 HX 370，24 核、62 GiB），Rust 1.99.0；macOS 和 Windows 沒有跑

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 0 `bench.py ipc` 加三個 case（`upload-body`、`small-uploads`、`object-url-fetch`），量今天的 machopo 和 Chrome | ✅ | 2026-12-16 |
| 1a `ipc` 的兩個放大：一則訊息提到同一塊 region 兩次是壞訊息；還沒 `Mapped` 的 lane 的 region 每條通道最多 16 塊 | ✅ | 2026-12-16 |
| 1b 把手、renderer 寫的 ring 的池子（Verus）、訊息、IO thread 寫、放掉；TLA+、Miri、fuzz、`soundness.md` | | |
| 1c 量 IO thread 每一輪掃 pipe 的成本；有差才改 | | |
| 2a 上傳走把手 | | |
| 2b `createObjectURL()` 走把手 | | |
| 2c 量和驗收、收尾 | | |

## 驗收

### `ipc` 的兩個放大

| 項目 | 怎麼驗證 |
| --- | --- |
| 一則訊息裡同一塊 region 提到第二次是壞訊息（`RegionNamedTwice`），不管兩次的長度、隔多遠，複製出來的和交出去的都在那之前停；下一則訊息不受上一則影響；老實的一端寫的照常 | `cargo test -p ipc --test it -- codec::a_message_names_a_region_once`（複製出來的那條路）、`shared_buffer::a_message_names_a_region_once`（`SharedBuffer` 拿著的那條路，假的 child 對真的 host） |
| 寫的對端還沒說 map 好的 lane 的 region，加上要了、還沒做的，每條通道最多 16 塊：一次讀進來 20 個 `LaneWanted` 只做 16 塊，下一輪再要也不做；每回一個 `Mapped`（讀的對端拿到那一塊）多做一塊；通道不斷 | `cargo test -p ipc --test it -- lanes::a_writer_has_no_more_than_sixteen_regions_it_hasnt_said_it_mapped`（假的寫的對端，20 則 `LaneWanted` 在同一個 packet 裡，照 socket 一次讀到的樣子） |

## 做過的檢查（2026-12-16 起，Fedora 45）

### 0：三個新的 case

- **新的 case**（`scripts/bench/ipc/ipc.py`）：
  - `upload-body`：一個 64 MiB 的 `fetch()` 上傳（`Uint8Array`），MiB/s；
  - `small-uploads`：50 個 256 KiB 的上傳，一個接一個，µs 一個；
  - `object-url-fetch`：頁面做的 64 MiB blob，`createObjectURL()` 之後 `fetch()` 整個讀完再撤銷，MiB/s。
- **伺服器收上傳**（`common.Server.sinks`）：上傳送到 `/sink`，伺服器一段一段讀完、不留，回答收到幾個位元組，頁面檢查長度。其他路徑的 POST 照舊是頁面的報告。
- **量測工具自己的測試**（`python3 scripts/bench/ipc/ipc_test.py`，20 個，都通過；Chrome 那一個在下載 Chrome for Testing 之後另外跑過）：
  - 新的 case 的頁面和大小；
  - sink 回答長度、不當成報告；
  - 三個新的 case 在 machopo 裡跑（Browser 和 renderer 是 process、是 thread 兩種）和在 Chrome 裡跑；
  - 少一個位元組的上傳和 blob 是錯誤，不交出數字。
- **順手修的**：`common.Server.close()` 沒有關 listening socket（只有 `shutdown()`），整組測試一起跑時 GC 印出 `ResourceWarning`。這是原本就有的，加上 `server_close()`。
- **基準**（`python3 scripts/bench.py ipc --cases upload-body,small-uploads,object-url-fetch`，3 次輪流，Chrome for Testing 152.0.7977.82）：
  - 量的是 `fe47835e` 加上工作目錄裡第 0 段和第 1a 段的改動（第 1a 段只在訊息提到 region 時多一次搜尋）。
  - 今天的 machopo 三個都比 Chrome 快：上傳的 body 整個放在一則訊息裡過去，blob 的內容也是。代價是 Browser 拿著整份（`details.md` 的「今天的程式」）。
  - 第 2c 段的驗收用 `--against` 和第 0 段的 commit 一起 build、輪流跑，不直接比這裡的數字。

  | Case | 單位 | machopo | Chrome | machopo 的時間 ÷ Chrome 的 |
  | --- | --- | --- | --- | --- |
  | `upload-body` | MiB/s | 1715.8（1702.1–1743.9） | 692.3（677.2–711.9） | 0.40 |
  | `small-uploads` | µs | 376.0（350.0–390.0） | 1149.0（1118.0–1162.0） | 0.33 |
  | `object-url-fetch` | MiB/s | 1679.8（1662.3–1706.7） | 855.6（842.1–869.6） | 0.51 |

### 1a：`ipc` 的兩個放大

- **做法和 RFC 原本寫的不同的地方**：lane 的上限只在收到 `LaneWanted` 時擋一次，算還沒回 `Mapped` 的，加上 `wanted` 裡排著的。理由寫在 `README.md` 的「`ipc` 的兩個放大」。
- **老實的一端不會一則訊息提兩次**：`Pool::put` 一段放一塊；轉交時同一塊已經有訊息在讀（`Relay::kept`），第二次就複製（`Placing::relay`、`place_from`）。
- **mutation test**（`mutants-1a.toml`，測試指令 `cargo test -p ipc --test it -- codec:: shared_buffer:: lanes::`）：8 條全部抓到。
  - `codec`：不擋、不記、只擋複製出來的、只擋拿著的。
  - lane：不設上限、多一塊、不算這一輪排著的、map 好的也算。
- `cargo test -p ipc`：全部通過。
- **fuzz**（`python3 scripts/test.py ipc fuzz`，四個各 5 分鐘，開 ASan）：都沒有失敗。`region` 跑了 766,955 次，另外三個的次數被我過濾輸出時丟掉了，沒有記下來。
- **Miri**（`python3 scripts/test.py ipc miri`，`-Zmiri-strict-provenance`）：核心的單元測試 73 個（1 個照設計跳過）、端點的整合測試 37 個，都通過。
- **其他檢查**：
  - `cargo fmt --check`；
  - `cargo clippy -p ipc --all-targets -- -D warnings`；
  - `sanity.py` 的 `unsafe`、`numerics`、`tests`、`boundary`、`spans`、`deps`、`tla`、`docs`。

  `cargo test --workspace` 和整個 workspace 的 clippy 在第 1 階段做完時跑。

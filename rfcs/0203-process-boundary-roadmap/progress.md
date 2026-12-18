# RFC 0203 的進度：process 邊界的路線圖

<!-- 怎麼更新見 docs/README.md 的「一份 RFC 做完時」。路線圖本身沒有程式：每一份子 RFC 的驗收和檢查在它自己的 progress.md，這份只記收尾時對「做完的定義」的檢查。 -->

- 開始日期：2026-12-12
- 完成日期：2026-12-18
- 收尾的檢查的平台：Linux（Fedora 45，Ryzen AI 9 HX 370，24 核、62 GiB），Rust 1.99.0，`main` 的 `1271fbbc` 和 `0203` branch 的收尾（只改文件、K2 的情境和壓力測試的 harness）；macOS 和 Windows 沒有跑

## 子 RFC

| 代號 | RFC | 完成 |
| --- | --- | --- |
| K1 規則的檢查 | [0204](../0204-process-boundary-checks/README.md) | 2026-12-13 |
| K2 壓力測試和基準 | [0205](../0205-boundary-stress-suite/README.md) | 2026-12-13 |
| E3 只給該看的 | [0206](../0206-cross-origin-data-filtering/README.md) | 2026-12-13 |
| A1 送不出去的要有結果（含 E1 的 IndexedDB 編號） | [0211](../0211-request-results-and-budgets/README.md) | 2026-12-15 |
| B1 子資源的回應 | [0215](../0215-subresource-response-bodies/README.md) | 2026-12-15 |
| A2 頁面的狀態加上限 | [0216](../0216-page-state-limits/README.md) | 2026-12-15 |
| A4 壞訊息的理由逐一對過 | [0218](../0218-bad-message-guards-and-interleaving/README.md) | 2026-12-16 |
| B2 renderer 送給 Browser 的大內容 | [0219](../0219-renderer-to-browser-content/README.md) | 2026-12-16 |
| B3 WebSocket 收訊息 | [0220](../0220-websocket-receive-flow-control/README.md) | 2026-12-16 |
| B5 給 Viz 的像素 | [0222](../0222-pixels-to-viz/README.md) | 2026-12-17 |
| B6 IndexedDB 和 storage 的大值 | [0223](../0223-indexeddb-and-storage-limits/README.md) | 2026-12-17 |
| E1 編號和宣稱由 Browser 查 | [0224](../0224-browser-authorization-and-claims/README.md) | 2026-12-17 |
| C2（縮小）每個 renderer 沒完成的載入數 | [0225](../0225-connection-and-load-limits/README.md) | 2026-12-17；其餘延後（`README.md` 第 22 條） |
| A3 跟著主人結束 | [0229](../0229-follow-the-owner/README.md) | 2026-12-17 |
| B4 renderer 之間的訊息 | [0231](../0231-messages-between-renderers/README.md) | 2026-12-18 |

不在路線圖裡、做的時候另外開的：data pipe 的位元組放進共用記憶體的 ring（[0217](../0217-data-pipe-ring/README.md)，2026-12-16，B1 驗收時照它的基準決定另開）。

## 做完的定義（`README.md` 第 9 條）

| 項目 | 收尾時 |
| --- | --- |
| `sanity.py` 裡現有違反的清單是空的 | 沒有達到，第 23 條改成照實收尾（下一節的數字） |
| K2 的壓力測試和熱路徑的測試都過 | K2 整套見下面「K2 整套」；熱路徑的計數（`shell` 的 `hot_paths`）在 `cargo test --workspace` 裡，`1271fbbc` 上 8,259 個通過、2 個跳過（RFC 0231 收尾時跑的，之後沒有程式的改動） |
| 模型和證明在本機跑過 | `test.py tla`：11 個模型（`ipc` 的 Channel、Regions、Lanes、Pipe、Getter；`protocol` 的 Requests、Bodies、Frames、Retirement、Ports、Fanout）照原樣 42 組都成立，拿掉每一部分的 220 組都找到反例，262 組都和預期一樣。Verus 見下面。`ipc` 的 Miri、loom、shuttle 在 RFC 0231 跑過，之後 `ipc` 沒有改 |
| 非固定或帶狀態的訊息都有標註，總覽由程式產生 | 標註由 `sanity.py boundary` 檢查；`protocol_overview.py --check`：`crates/protocol/MESSAGES.md` 是最新的 |
| 這份列的 `docs/limitations.md` 項目都刪掉或更新了 | 「動機」列的都刪掉或改寫了；收尾時刪掉「隔離」的「頁面的內容能讓 Browser 的記憶體沒有上限地長」（只剩一句指到「網路」，而「網路」那一條已經有界），`docs/architecture.md` 規則 7 那一列寫預算表有位元組的兩項，改成只有 blob 一項（B1 拿掉了 `Bodies`） |

### 只能變短的清單

K1 上線時是 `07adedfe`（2026-12-13）的 `scripts/sanity.py`，收尾時是 `1271fbbc` 的：

| 清單 | K1 上線時 | 收尾時 |
| --- | --- | --- |
| `PROTOCOL_LEGACY_UNBOUNDED`（型別上沒有上限的欄位） | 322 | 135（`renderer.rs` 63、`network.rs` 29、`webdriver.rs` 26、`blob.rs` 9、`font.rs` 4、`input.rs` 4） |
| `LET_UNDERSCORE_EXPECT_ALLOWED`（丟掉送的結果） | 217 | 128（最多的是 renderer 的 `documents.rs` 41、Browser 的 `web_contents.rs` 15） |
| `BROWSER_UNBOUNDED_CHANNELS_ALLOWED`（Browser 裡沒有上限的佇列） | 30 | 28 |
| `BAD_MESSAGE_LEGACY_PENDING_ALLOWED`（還沒對過的壞訊息理由） | 37 | 0 |

### K2 整套

`test.py boundary`，`ci` profile：

- **第一次**（`0203` 上只拿掉了 `shared-worker-messages` 的 macOS 預期）：84 個，83 個照預期。`uploads-past-the-ring-limit` 不照預期：60 秒沒做完。
  - 原因：RFC 0225 讓每個 scheme、host、port 同時只送 6 個 HTTP/1.1 的請求。這個頁面 140 個停住的上傳都送給同一個 host，同時只有 6 個在送、只用 6 塊 ring，碰不到每個 renderer 64 MiB 的 ring 上限；那 6 個等回應的開頭，60 秒逾時（`ERR_TIMED_OUT`）。
  - 為什麼現在才看到：RFC 0225 收尾時只跑了它的三個情境，之後的 A3、B4 也只跑了自己碰到的（第 16 條的代價）。
  - 改法：壓力測試的兩個 browser 都把 `*.test` 解析到伺服器（`scripts/boundary/run.py` 的 `--host-resolver-rules`），頁面把上傳分給 24 個 host（每個 6 個，共 144 個名額）。改了之後單獨跑 3 次都通過，Browser 長 121–122 MiB（RFC 0219 加它時 124 MiB）。Chrome 照註解失敗（它沒有這個上限，上傳都不失敗），另外多開了約 420 個檔案（140 條連線同時開著），寫進情境的註解；`nothing` 在 Chrome 上照常通過。`scripts/boundary/boundary_test.py` 40 個通過。
- **第二次**（改了之後，`--no-build`）：84 個都照預期，82 個通過、2 個照預期失敗。`uploads-past-the-ring-limit` Browser 長 115 MiB，`shared-worker-messages` 53 MiB。
- 照預期失敗的（Linux）：`filtered-elements`（1,500 個帶 filter 和 opacity 的元素畫得太慢，「Compositor、layer 和 input」）、`storage-events-near-the-quota`（另一個分頁 10 秒內收不到 100 個 `storage` 事件，「Bindings 和 DOM API」）。只在別的平台的：`render-passes` 在 Windows 和 macOS 上 Browser 的記憶體。
- `shared-worker-messages` 拿掉 macOS 的預期：它寫的原因（頁面送得比 shared worker 接住 port 快，Browser 替在路上的 port 排的內容碰到 64 MiB）在 RFC 0231 第 2d 步之後不成立（只算 Browser 拿著的位元組，16 MiB 的內容在共用記憶體或留在送的一方）。Linux 上通過（Browser 長 54 MiB），macOS 沒有驗證。
- 看到的、沒有改的：有 `memory_limit_mib` 的 24 個情境裡，大部分現在在 Linux 上長得比預設的 128 MiB 少得多（例如 `stream-to-another-renderer` 5 MiB、`shared-worker-messages` 54 MiB，註解寫的是 116、124 MiB）。上限是照當時（有的是別的平台）量的，沒有逐一重量、收緊。

### Verus

`test.py ipc verus`：`ipc` 的 29 個都證明（`vstd` 的 2,060 個也是）。最後改 `ipc` 的 core 的是 RFC 0219 第 1c 步，之後沒有改。

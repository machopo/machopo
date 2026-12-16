# RFC 0220 的進度：WebSocket 收訊息串流與背壓（B3）

開始日期：2026-12-16
完成日期：2026-12-16（Windows 11）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 0 階段：`bench.py ipc` WebSocket 基準與改前基線量測 | 完成 | 2026-12-16 |
| 第 1 階段：`net` 純 safe Rust 串流 RFC 6455 codec 與最小 HTTP/1.1 `101` 握手 | 完成 | 2026-12-16 |
| 第 2 階段：`protocol` 清光 `legacy_unbounded`（8 → 0）與端對端 `ipc::data_pipe` 串流接線、`hot_paths` 計數測試 | 完成 | 2026-12-16 |
| 第 3 階段：`tests/boundary` 壓力情境、WPT、`bench.py ipc` 對照驗收與文件收尾 | 完成 | 2026-12-16 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `net` 純 safe Rust 串流 RFC 6455 codec 與最小 `101` 握手（固定 64 KiB 讀緩衝、增量 UTF-8、錯誤前沖刷前置批次） | `cargo test -p net websocket`（24/24 通過，全 `net` 418/418）：涵蓋單張 60 MiB 停頓／串流 frame、交錯 `Ping`/`Pong`/`Close`、16 種協議與 UTF-8 錯誤、1,024 連續空續片上限、`post-101 tail` 保留與 `events/018.html` 同封包錯誤前沖刷；突變測試 19/19 caught |
| `protocol` 清光 `websocket.rs` `legacy_unbounded`（8 → 0）與邊界檢查 | `cargo test -p protocol`（110/110，含 `IS_FULLY_BOUNDED` 編譯期斷言與 6 支 `compile_fail` doctest）、`python scripts/protocol_overview.py --check`、`python scripts/sanity.py boundary`（移除 `websocket.rs` 整筆白名單、縮減 `renderer.rs` 92 → 90 與 `renderer/src/websocket.rs` `let_underscore_must_use` 10 → 7）；突變測試 3/3 caught |
| 端對端 `ipc::data_pipe` 串流、renderer 1 GiB 上限、合併排程、雙水位線背壓與零 IPC `MessageDelivered` | `cargo test -p browser websocket`（7/7）、`cargo test -p dom_api websocket`、`cargo test -p dom_js --test it websocket::`（5/5）、`cargo test -p renderer websocket`（14/14）、`cargo test -p shell --test it -- websocket`（7/7，含 65 MiB 單訊息跨行程接收與 `hot_paths::a_websocket_message` 雙模式精確計數：控制通道 0 則 payload 訊息、跨行程 2 次 `ipc::Copy`、1 塊 256 KiB ring）；突變測試 19/19 caught |
| Browser 記憶體壓力情境轉綠與大訊息／空 frame 洪峰防護 | `python scripts/test.py boundary websocket` 6/6 全過（`websocket-messages-stalled` +7 MiB、`websocket-messages-unread` +8 MiB、`websocket-large-message` 100 MiB +8 MiB、`websocket-empty-flood` 4×50,000 空 frame +8 MiB、`websocket-workers-churn` +11 MiB、`websockets-in-one-task` +10 MiB，0 unexpected）；`python scripts/test.py boundary --explore 20` 20/20 全過 |
| WebSocket 規格相容性（本機 WPT `websockets/`） | `python scripts/test.py wpt websockets/`：2,331 項檢查（803 支測試、1,528 subtests），2,058 expected、273 skipped、**0 unexpected**（`OK`） |
| 跨行程吞吐量與小訊息延遲基準（`bench.py ipc`） | `python scripts/bench/ipc/ipc_test.py` 18/18 通過；`python scripts/bench.py ipc --cases websocket-receive,websocket-small-messages` 與 `--against 46636888` 雙報告均顯著超越改前基線與 Chrome 152（見下節表格） |
| 完整 workspace 建置、格式、Lint 與靜態規則 | `cargo test --workspace -- --test-threads=8`（70 suites、7,816 passed、0 failed、3 ignored）、`cargo clippy --workspace --all-targets -- -D warnings`（0 警告）、`cargo fmt --check`、`python scripts/sanity.py` 全套 8 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`tla`、`docs`）全部通過 |

## 做過的檢查

### 跨行程效能基準（2026-12-16，Windows 11，Intel CPUs 0–15，`perf` profile，3 runs × 10 timed iterations）

1. **改前基線 vs 改後最終版（各自對照 Chrome for Testing `152.0.7977.82`）**：

| Case | Unit | machopo 改前（`46636888`） | machopo 改後（RFC 0220） | Chrome 152 | 改後 machopo ÷ Chrome |
| --- | --- | --- | --- | --- | --- |
| `websocket-receive`（100 × 1 MiB） | MiB/s | `532.7 (447.2–644.7)` | **`2853.1 (1644.7–3154.6)`** | `1366.8 (1060.4–1497.0)` | **`0.48`** |
| `websocket-small-messages`（1,000 × 64 B） | µs | `5.95 (5.90–6.00)` | **`2.80 (2.70–2.90)`** | `6.90 (6.70–7.10)` | **`0.41`** |

2. **同機交錯 A/B 比對（`python scripts/bench.py ipc --cases websocket-receive,websocket-small-messages --against 46636888`）**：

| Case | Unit | against（`46636888a9cf`） | current（RFC 0220） | current ÷ against |
| --- | --- | --- | --- | --- |
| `websocket-receive` | MiB/s | `367.9 (335.7–432.3)` | **`2372.6 (1748.3–2976.2)`** | **`0.16`**（快 6.45×） |
| `websocket-small-messages` | µs | `6.10 (6.00–6.20)` | **`2.75 (2.70–2.90)`** | **`0.45`**（快 2.22×） |

- **效能除錯與微調紀錄**：
  - 初版 `128 KiB` ring（256 KiB／輪）實測 `websocket-small-messages` 立即進步 2.2×（`5.95 → 2.70 µs`），但 `websocket-receive` 為 `442.1 MiB/s`；以 `MACHOPO_TRACE` 追蹤發現單次複製吞吐量可達 `2,800+ MiB/s`，95% 時間耗於 240 次 10–15 ms 靜默間隔，追查證實源自 Windows 預設 `64 KiB` `SO_RCVBUF` 在 `data_pipe` 短暫背壓停讀 socket 時觸發 15.6 ms loopback／window-update 停頓（`512 KiB` `SO_RCVBUF` 仍小於 1 MiB 訊息偶發停頓）。
  - 最終將 `WEBSOCKET_DATA_PIPE_BYTES` 調為 `256 KiB`（每輪排空 `512 KiB`、大切片預留 `256 KiB` 雙緩衝四批 `64 KiB + 4 B`），並僅於 `#[cfg(windows)]` 對 `TcpSocket` 設 `SO_RCVBUF = 2 MiB`（Linux／macOS 保持核心自動調校），吞吐量躍升至 `2,372–2,853 MiB/s` 且 6 項壓力情境 Browser 記憶體成長均維持 `7–11 MiB`。

### 找到並修補的規格問題

- **WPT `websockets/interfaces/WebSocket/events/018.html`（`?default` 與 `?wss`）**：伺服器在同一封包內先送合法 Text frame `"test"` 再緊接無效 opcode 3 frame `"LOL"`；原實作在 `codec.rs` 遇到非法標頭時直接回傳 `Err(CodecError::Protocol)` 覆蓋掉同輪剛驗證好的 `batch`，且 renderer 在 `failed == true` 的 `Closed` 直接丟棄 `entry.pipe`。修補為 `FrameReader::pending_error` 先沖刷已驗證 `DataBatch`、renderer `PendingClosed { failed, ... }` 於 `entry.pipe.is_some()` 時亦會合 `ReadInto::Done` 先派送完整前置訊息再發 `error` + `close`（未完分片仍丟棄；主動 `Abort` 仍立即丟棄），複跑全套 `websockets/` WPT 轉為 0 unexpected。

### Mutation test 總結（合計 41/41 caught；暫存 TOML 已移除）

- **第 1 階段（`net/src/websocket/codec.rs` 與 `websocket.rs`，18 項）**：首輪 16/18 caught；`allow-obs-fold-header` 屬等價突變（`HeaderName::from_bytes` 已嚴格拒收空白，移除冗餘條件並改測 `allow-too-many-handshake-headers`）；`skip-utf8-finish-on-data-fin` 揭露缺少單張非空 `fin=1` 尾端截斷多 byte UTF-8 測試，補測後 2/2 caught，合計 **18/18 caught**。
- **第 2 階段（`protocol` 3、`net` 2、`browser` 2、`dom_api` 2、`renderer` 12，共 21 項）**：涵蓋 4-byte 標頭編解碼、有界協議驗證、`Opened` 被拒關 TCP、可取消 `PipeState::Writing`、Browser `RING_LIMIT` 退役、0-byte `MessageDelivered`、帶內解碼跨塊、1 GiB 超限單線 `1006`、雙水位線暫停與喚醒、EOF／`Closing`/`Closed` 雙向會合；**21/21 caught**。
- **第 3 階段（`018.html` 順序修補，2 項）**：`net-drop-valid-batch-before-codec-error`（由 `poll_next_pipe_or_control_flushes_valid_batch_before_following_protocol_error` 抓到）與 `renderer-drop-valid-messages-on-failed-closed`（由 `failed_closed_drains_preceding_messages_while_abort_discards_immediately` 抓到）；**2/2 caught**。

### 壓力情境、WPT 與全區回歸測試（2026-12-16，Windows 11）

- **`python scripts/test.py boundary websocket`**：6/6 expected（0 unexpected），`websocket-messages-stalled`（+7 MiB）、`websocket-messages-unread`（+8 MiB）、`websocket-large-message`（100 MiB，+8 MiB）、`websocket-empty-flood`（4×50,000 空 frame，+8 MiB）、`websocket-workers-churn`（+11 MiB）、`websockets-in-one-task`（+10 MiB）。Chrome 參考跑法驗證 `websocket-empty-flood` 通過（+8 MiB），`websocket-large-message` 通過 100 MiB 驗證與記憶體檢查（+4 MiB，Windows Chrome 啟動 handle 數偶發高於 256 門檻）。
- **`python scripts/test.py boundary --explore 20`**：20/20 通過（皆完成 3,000 步，Browser 成長 33–44 MiB）。
- **`python scripts/test.py wpt websockets/`**：2,331 項檢查（803 支測試、1,528 subtests），2,058 expected、273 skipped、0 unexpected（`OK`）。
- **`cargo test --workspace -- --test-threads=8`**：70 suites、7,816 passed、0 failed、3 ignored（全區 16 執行緒首輪曾出現兩支非 WebSocket 測試 `automation_pipe::discovery_tells_of_the_tabs` 與 `xhr::sync_xhr_worker_types_timeout_and_concurrent_async` 平行負載抖動，單獨複跑 2/2 通過且 8 執行緒全區 0 失敗）。
- **`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`python scripts/protocol_overview.py --check`、LF 換行檢查與 `python scripts/sanity.py` 全套 8 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`tla`、`docs`）**：全部通過。

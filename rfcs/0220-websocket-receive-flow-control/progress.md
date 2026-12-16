# RFC 0220 的進度：WebSocket 收訊息串流與背壓（B3）

開始日期：2026-12-16

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 0 階段：`bench.py ipc` WebSocket 基準與改前基線量測 | 完成 | 2026-12-16 |
| 第 1 階段：`net` 純 safe Rust 串流 RFC 6455 codec 與最小 HTTP/1.1 `101` 握手 | 完成 | 2026-12-16 |
| 第 2 階段：`protocol` 清光 `legacy_unbounded`（8 → 0）與端對端 `ipc::data_pipe` 串流接線、`hot_paths` 計數測試 | 未開始 | |
| 第 3 階段：`tests/boundary` 壓力情境、WPT、`bench.py ipc` 對照驗收與文件收尾 | 未開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 第 0 階段改前效能基線 | 已完成（2026-12-16，Windows 11）：`scripts/bench/ipc/ipc_test.py` 18/18 通過；`python scripts/bench.py ipc --cases websocket-receive,websocket-small-messages` 量得 machopo（`46636888`，`perf`）與 Chrome 152 基線並記錄於下節 |
| `net` 串流 RFC 6455 codec 固定 64 KiB 緩衝與協議合規 | 已完成（2026-12-16，Windows 11）：單元測試 22/22（`net` 合計 416/416）、`browser` 6/6、`shell` 5/5 通過；`mutants-stage1.toml` 18/18 caught；`clippy`、`fmt` 與全套 8 項 `sanity.py` 全過 |
| 下行改走 `ipc::data_pipe`（128 KiB ring）並清光 `websocket.rs` `legacy_unbounded`（8 → 0） | `scripts/sanity.py` 全數通過（`websocket.rs` 自 `PROTOCOL_LEGACY_UNBOUNDED` 移除）、`scripts/protocol_overview.py --check` 通過、`hot_paths` 驗證收 1 MiB 訊息時控制通道 `RendererMsg` = 0 且 `ipc::Copy` = 2 次 |
| renderer 1 GiB 單訊息上限、單一合併排程與雙水位線背壓 | 單元測試、雙模式跨行程整合測試與 mutation test 覆蓋 EOF/`Closing`/`Closed` 會合、`failed == true` 早棄、1 GiB 超限僅單線 `1006`、`RING_LIMIT` 滿載回失敗、雙水位線暫停與同執行緒 `MessageDelivered` 喚醒 |
| Browser 記憶體壓力情境轉綠與零回歸 | `tests/boundary/websocket-messages-stalled.toml`、`websocket-messages-unread.toml` 與新增情境通過 `scripts/test.py boundary`；`scripts/test.py wpt` 跑完既有 `websockets/` 零回歸；`bench.py ipc` 與第 0 階段基線比較於 95% 信賴區間無顯著退化；`cargo test --workspace`、`clippy`、`fmt` 與 `sanity.py` 全過 |

## 做過的檢查

### 第 0 階段（2026-12-16，Windows 11）

- **改動範圍**：
  - `scripts/bench/ipc/ipc.py` 新增本機 loopback WebSocket 測試伺服器（`TCP_NODELAY`、預建 frame／burst 零熱路徑配置）與兩項基準案例：`websocket-receive`（100 × 1 MiB binary `ArrayBuffer`，MiB/s）及 `websocket-small-messages`（1,000 × 64 B binary `ArrayBuffer` 突發，µs／則）。
  - `scripts/bench/ipc/ipc_test.py` 補齊頁面／參數檢查、雙模式（multi-process 與 `--single-process`）與 Chrome 執行測試，以及少送 1 byte 的錯誤偵測測試。
  - `docs/benchmarks.md` 同步更新 `bench.py ipc` 十項案例說明。
- **改前基準量測**（`python scripts/bench.py ipc --cases websocket-receive,websocket-small-messages`，3 runs × 10 timed iterations，machopo `46636888a9cf` `perf` profile vs Chrome for Testing `152.0.7977.82`，Windows 11 Intel CPUs 0–15，renderers in processes of their own）：

| Case | Unit | machopo（改前） | Chrome 152 | machopo ÷ Chrome |
| --- | --- | --- | --- | --- |
| `websocket-receive` | MiB/s | `532.7 (447.2–644.7)` | `1280.7 (1079.9–1529.1)` | `2.40` |
| `websocket-small-messages` | µs | `5.95 (5.90–6.00)` | `6.80 (6.70–7.00)` | `0.87` |

- **跑過的檢查**：
  - `python scripts/bench/ipc/ipc_test.py`：18/18 通過（涵蓋全部 10 項案例於 machopo multi-process、machopo `--single-process`、Chrome for Testing 及錯誤路徑）。
  - `python scripts/sanity.py docs`：通過。

### 第 1 階段（2026-12-16，Windows 11）

- **改動範圍**：
  - 新增 `crates/net/src/websocket/codec.rs`（純 safe Rust、零 `unsafe`、零 `Cargo.toml`/`Cargo.lock` 變動）：實作最小 HTTP/1.1 `101` 握手請求編碼與回應標頭解析（上限 `64 KiB`、最多 `256` 標頭、拒絕 HTTP/1.0 與 obs-fold、嚴格驗證單一 `Sec-WebSocket-Accept`、非 `101` 保留標頭供 `Set-Cookie`、完整保留 `\r\n\r\n` 後 `tail` 位元組）、固定 `64 KiB` 讀緩衝之可取消安全串流 `FrameReader`（不預留 frame 全長、RFC 6455 §5 標頭與最小長度檢查、交錯 `Ping`/`Pong`/`Close`、連續空續片 `1,024` 上限、RFC 6455 §8.1 3-byte 失敗即停 `IncrementalUtf8`），以及複用 `aws-lc-rs` CSPRNG 之固定 `64 KiB` 分塊遮罩 `FrameWriter`。
  - 重寫 `crates/net/src/websocket.rs` 連線主迴圈全面切換至 `codec.rs`（移除 `tokio-tungstenite` 生產資料層與 `PendingInbound` 整包緩衝，保留單槽 `pending_pong` ≤ 125 B 與過渡 `MessageChunk` 出口供第 2 階段平滑切換 `ipc::data_pipe`）。
- **新增測試**：
  - `codec.rs` 單元測試 11 支（跨 4-byte 拆分與 surrogate 失敗即停 UTF-8、HTTP `101`/非 `101`/畸形標頭/CRLF 注入、`post-101 tail` 保留、單張 60 MiB frame 固定 64 KiB 緩衝串流、逐 byte 餵入之交錯 `Ping`/`Pong` 與跨片 UTF-8、16 種協議／UTF-8／Close 違規、1,024 連續空續片上限、30 次跨緩衝壓縮、空 Close `1005`、全長度級距 client 遮罩編碼）。
  - `websocket.rs` 端對端新增 2 支（單張 10 MiB 未完成停頓 frame 立即串流首 256 KiB、分片途中交錯 `Ping` 回覆 `Pong` 與非法 UTF-8 失敗即停送 `Close(1007)`）。
- **Mutation test**（`rfcs/0220-websocket-receive-flow-control/mutants-stage1.toml`，18 項）：
  - 首輪 16/18 caught、2 missed：`allow-obs-fold-header` 屬等價突變（`HeaderName::from_bytes` 已嚴格拒收 `SP`/`HTAB`，遂移除冗餘條件並改為 `allow-too-many-handshake-headers`）；`skip-utf8-finish-on-data-fin` 揭露缺少單張非空 `fin=1` 文字 frame 尾端截斷多 byte UTF-8 測試，補測後複跑 2/2 caught，合計 **18/18 caught**，所有檔案均已還原。
- **跑過的檢查**：
  - `cargo test -p net`：207 unit + 209 it = 416/416 通過（含 `websocket` 22/22）。
  - `cargo test -p browser websocket`：6/6 通過。
  - `cargo test -p shell --test it -- websocket`：5/5 通過。
  - `cargo clippy -p net --all-targets -- -D warnings`：0 警告通過。
  - `cargo fmt --check`：通過。
  - `python scripts/sanity.py` 全套 8 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`、`tla`）：全部通過。

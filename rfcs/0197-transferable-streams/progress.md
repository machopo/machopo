# RFC 0197 的進度：Transferable Streams（`ReadableStream`、`WritableStream` 與 `TransformStream`）

- 開始日期：2026-12-11
- 完成日期：進行中（Windows 11，pinned Rust toolchain；第 1 階段零新增 `unsafe`、零新增 `elise` `GcObject`／`JsEdge`，`dom_wasm` WIT 未更動）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：跨層隱藏 port 承載與內部控制回呼底座 | 完成 | 2026-12-11 |
| 第 2 階段：V8 `CrossRealmTransform`、序列化接線、WPT 與收尾 | 未開始 | — |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 跨行程 wire 驗證（`protocol`） | 於 [renderer.rs](../../crates/protocol/src/renderer.rs) 的 `TransferableMessage` 新增 `pub internal_port_count: u32`，於 `TransferableMessage::check()` 驗證 `usize::try_from(self.internal_port_count)` 成功且 `internal_ports <= self.ports.len()`（Browser 側既有 `browser::port_router` 與 `web_contents` 入口皆已呼叫 `check()`） | `cargo test -p protocol --lib -- renderer::tests`（2／2）與第 1 階段 mutation test（`protocol_internal_port_count_bound`） |
| 隱藏 `MessagePort` 與回收（`dom`） | 於 [message.rs](../../crates/dom/src/message.rs) 的 `SerializedMessage` 新增 `pub internal_port_count: usize`，於 `MessagePort` 新增 `stream_callback_id: Cell<u64>`（預設 `0`、關閉時清零）；補上 `create_stream_port_pair`、`attach_stream_port`、`stream_port_callback_id`、`post_stream_port_message`、`close_stream_port` 與 `drain_stream_ports`；`TakenMessage` 新增 `stream_callback_id` 與 `stream_port_done`（於 `take_posted_message_numbered` 依 `done` 清零並標記）；`Cx::port_messages_arrived` 改回傳已完成隱藏 port 的 `Vec<u64>` callback ID | `cargo test -p dom --test it -- message_ports::`（9／9）與第 1 階段 mutation test（7／7） |
| 訊息投遞分流與 hook（`dom_api`） | 於 [engine.rs](../../crates/dom_api/src/engine.rs) 的 `TransferableMessage` 新增 `pub internal_port_count: u32`；於 [typed.rs](../../crates/dom_api/src/typed.rs) 的 `ScriptHost` 新增預設 no-op 方法 `deliver_stream_port_message(global, callback_id, payload: Option<dom::SerializedMessage>)` 與 `drop_stream_port(callback_id)`；[message.rs](../../crates/dom_api/src/message.rs) 的 `MessageParam::ship()` 與 [crypto.rs](../../crates/dom_api/src/crypto.rs) 的 `clone()` 保留 `payload.ports` 尾段隱藏 port；`run_posted_message()` 於 `stream_callback_id != 0` 時略過 `MessageEvent`（若控制包意外夾帶 port 則主動關閉並以 `None` 通知）、於 `stream_port_done` 時呼叫 `drop_stream_port`、於 `Worker` 已終止時關閉收到的 port、於一般訊息僅將 `ports[..user_port_count]` 放入 `MessageEventInit.ports` 並主動關閉 `ports[user_port_count..]` 中未認領（`stream_callback_id == 0`）的隱藏 port；[lifecycle.rs](../../crates/dom_api/src/lifecycle.rs) 的 `unload_document` 呼叫 `unload_document_stream_ports` | `cargo test -p dom_api --lib -- internal_stream_ports`（2／2）、`cargo test -p dom_api --test it -- worker::hidden_stream_port_`（1／1）與第 1 階段 mutation test（10／10） |
| 序列化傳遞與 bridge 降級（`dom_js`、`renderer`） | [serialize.rs](../../crates/dom_js/src/serialize.rs) 以 `clamp_wire_internal_port_count`／`clamp_local_internal_port_count` 在 `into_transferable`（含 `locked_message` 降級路徑）與 `from_transferable`（含 `locked_to_agent_cluster` 降級路徑）保留合法 `internal_port_count`（第 1 階段 `serialize_message` 與 `deserialize_stored` 維持 `0`）；[port_bridge.rs](../../crates/renderer/src/port_bridge.rs) 的 `to_protocol`（含 `degraded_internal_port_count`）在超限降級時保留有效 `internal_port_count <= ports.len()` 以避免 `messageerror` 洩漏隱藏 port，越界則降級並歸零以符合 `check()` | `cargo test -p renderer --lib -- port_bridge::tests::`（14／14）與第 1 階段 mutation test（2／2） |
| V8 `CrossRealmTransform`、WPT 與收尾 | `crates/dom_js/src/streams/` 控制狀態機、`serialize.rs` 轉移接線與原子預檢、`listeners.rs`／`front.rs`／`engine.rs`／`worker.rs` 回呼與清理、`dom_js`／`shell` 端對端測試、14 支 WPT 納管與文件更新（第 2 階段） | 待第 2 階段完成後補齊 |

## 做過的檢查（2026-12-11，Windows 11）

### 第 1 階段定向測試

- `cargo test -p protocol --lib -- renderer::tests`：2 passed / 0 failed（0.00s；`transferable_message_check_enforces_bitmap_and_offscreen_bounds` 新增 `(0,0)`、`(2,1)`、`(2,2)`、`(0,1)`、`(2,3)`、`(2,u32::MAX)` 6 組斷言）。
- `cargo test -p dom --test it -- message_ports::`：9 passed / 0 failed（0.01s；新增 `hidden_stream_port_lifecycle_fifo_and_drain`）。
- `cargo test -p dom_api --lib -- internal_stream_ports`：2 passed / 0 failed（0.00s；新增 `message::tests::ship_appends_trailing_internal_stream_ports_after_user_ports` 與 `crypto::tests::clone_appends_trailing_internal_stream_ports_after_user_ports`）。
- `cargo test -p dom_api --test it -- worker::hidden_stream_port_`：1 passed / 0 failed（0.00s；新增 `worker::hidden_stream_port_dispatch_slicing_and_unload`）。
- `cargo test -p renderer --lib -- port_bridge::tests::`：14 passed / 0 failed（0.00s；新增 `port_bridge::tests::internal_port_count_roundtrip_and_degraded_handling`）。
- 備註：本機無 `nasm.exe` 時，上述單 crate 指令暫以 `$env:AWS_LC_SYS_PREBUILT_NASM = '1'` 執行（根 [Cargo.toml](../../Cargo.toml) 第 304 行既有 `aws-lc-rs` 設定未啟用 `prebuilt-nasm`，`--workspace` 因 `rustls` feature unification 自動啟用而無此問題；本階段未修改 `Cargo.toml`）。

### 第 1 階段 Mutation test（20／20 一次全數抓到，22m32s；[mutate-stage1.toml](./mutate-stage1.toml) 暫留至第 2 階段收尾一併刪除）

- `protocol_internal_port_count_bound`（4s）、`dom_create_stream_port_pair_allows_zero`（26s）、`dom_attach_stream_port_allows_zero`（25s）、`dom_attach_stream_port_allows_shipped_or_closed`（25s）、`dom_attach_stream_port_allows_reattach`（25s）、`dom_take_posted_message_skips_stream_port_done`（25s）、`dom_port_messages_arrived_skips_dropped_id`（25s）、`dom_drain_stream_ports_closes_user_ports`（24s）、`dom_api_ship_drops_trailing_stream_ports`（13s）、`dom_api_clone_drops_trailing_stream_ports`（10s）、`dom_api_run_posted_message_skips_stream_hook`（185s）、`dom_api_run_posted_message_accepts_forged_stream_ports`（97s）、`dom_api_run_posted_message_leaves_forged_stream_port_open`（180s）、`dom_api_run_posted_message_skips_drop_on_done`（177s）、`dom_api_run_posted_message_exposes_hidden_ports`（92s）、`dom_api_run_posted_message_leaves_unclaimed_hidden_port_open`（94s）、`dom_api_run_posted_message_closes_claimed_hidden_port`（93s）、`dom_api_unload_document_skips_stream_ports`（179s）、`renderer_degraded_internal_port_count_zeroes_valid`（21s）、`renderer_to_protocol_skips_internal_port_count_check`（14s）。
- 跑完已確認 `target/mutate/originals` 不存在（原檔全數還原）。

### 第 1 階段細節微調

- `ScriptHost::deliver_stream_port_message` 的 `payload` 參數採用 `Option<dom::SerializedMessage>`，使串流控制包遇到意外夾帶 port（或底層無法投遞的 payload）時可直接關閉所有 port 並以 `None` 交由接收端走 `messageerror`。
- `dom_js::serialize`（`locked_message`／`from_transferable`）與 `renderer::port_bridge::to_protocol`（`degraded_internal_port_count`）於訊息因超限降級為 `locked_to_agent_cluster = true` 時保留合法 `internal_port_count`（`<= ports.len()`），避免 `messageerror` 的 `MessageEvent.ports` 暴露尾段隱藏 port；若 `internal_port_count` 越界則於 `port_bridge::to_protocol` 歸零以維持 `check()` 合法。

### 第 1 階段格式、靜態檢查與全區測試

- LF 檢查：0 CRLF 檔案。
- `cargo fmt --check`：通過。
- `cargo clippy --workspace --all-targets -- -D warnings`（2m59s）：通過，0 warnings。
- `python scripts/sanity.py`：7／7 通過（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）。
- `cargo test --workspace --no-fail-fast`（16m03s）：68 個 suite 共 **7119 passed / 1 failed / 3 ignored**。
  - 唯一失敗為 `shell --test it` 已知 Windows 平行負載時序抖動：`automation_pipe::a_client_not_reading_doesnt_hold_machopo_up`（`13.0511016s`，位於 `crates/shell/tests/it/automation_pipe.rs:3703`）。
  - 單獨重跑該項：**1 passed / 0 failed**（2.09s）。

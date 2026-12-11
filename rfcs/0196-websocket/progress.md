# RFC 0196 的進度：WebSocket（`WebSocket` 與 `CloseEvent`）

開始日期：2026-12-11

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：網路核心與 Browser／IPC 邊界 | ✅ 已完成 | 2026-12-11 |
| 第 2 段：DOM 介面、JS 繫結與 `renderer` 端到端整合 | ✅ 已完成 | 2026-12-11 |
| 第 3 段：WPT 納管、示範／情境與文件收尾 | ⏳ 未開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `site` 將 `ws:` → `http:`、`wss:` → `https:` 折疊於 `Site::of(origin)` | `crates/site/tests/it/site.rs` `ws_and_wss_normalize_to_http_and_https_sites`；突變測試 `site_does_not_fold_ws_to_http`、`site_does_not_fold_wss_to_https` |
| `protocol::websocket` 訊息定義、RFC 9110 subprotocol 列表與 client `close` 驗證 | `crates/protocol/src/websocket.rs` `subprotocol_and_close_validators_enforce_rfc_rules`；突變測試 4 項全數抓到 |
| `net::websocket` 非同步 RFC 6455 傳輸、83 個 Fetch §2.9 封鎖埠與 Mixed Content Level 2 非同步拒絕（`failed: true, was_clean: false, code: 1006`）、嚴格握手標頭驗證、`302` 拒絕並寫入 `Set-Cookie`、雙向 `2 MiB` 流量配額與 `256 KiB` 分塊背壓、惰性 `rustls-platform-verifier` TLS（含 `additional_trust_anchors` 與 `ALPN = ["http/1.1"]`）與 `Sec-Fetch-*` | `crates/net/src/websocket.rs` 7 項單元測試；突變測試 13 項全數抓到（含 `net_sec_fetch_ws_wrong_mode`） |
| `browser::websocket` 與 `RenderProcessHost`／`IoThreadHost` 授權、每 renderer 255 條連線上限（超限非同步回 `Closed(1006)` 不報 `BadMessage`）、跨 chunk 增量 UTF-8 驗證、`RecentlyClosed`（1,024 筆）競態吸收、協定位元／狀態違規報 `BadMessageReason::InvalidWebSocketRequest`，以及 worker 結束與 `IoThreadHost::drop` 中止清理 | `crates/browser/src/websocket.rs` `outbound_utf8_validator_handles_multibyte_splits_and_rejects_invalid_sequences`、`crates/browser/src/render_process_host.rs` `websocket_host_enforces_loader_authority_limits_utf8_and_bad_messages`；突變測試 9 項全數抓到 |
| 零新增外部 crate 版本、零新增 `unsafe`、不動 `crates/ipc` | `git diff --stat Cargo.lock` 僅新增 `net` 的 4 條既有依賴邊（`futures-util`、`rustls-platform-verifier`、`tokio-rustls`、`tokio-tungstenite`）；`python3 scripts/sanity.py unsafe` 通過 |
| `dom`／`dom_api`／`dom_js` JS-only `WebSocket` 與 `CloseEvent`（`[Exposed=(Window, Worker)]`，不限 `[SecureContext]`，不擴張 `dom_wasm` WIT）、URL 解析與 `http:`/`https:` → `ws:`/`wss:` 映射、WebIDL subprotocol union 單次讀取 `[Symbol.iterator]`、`[Clamp]` round-ties-to-even `close()` 驗證、`send()` 支援 `USVString`（含 lone surrogate 取代）／`ArrayBuffer`／view／`Blob` 並拒絕 `SharedArrayBuffer`、`bufferedAmount` 同步遞增與 `SendAck` 非同步扣減、派送當下依 `binaryType` 物化 `MessageEvent.data`、`error` 先於 `close` 且不重複、強參考 GC 保活，以及主文件換頁／discard 與 worker 結束中止 | `crates/dom_js/tests/it/websocket.rs` 5 項整合測試、`crates/dom_wasm/tests/it/wit.rs`（9/9）、`crates/dom_api/tests/it/table.rs`（250/250）；突變測試 19 項全數抓到 |
| `renderer::WebSocketManager` 即時推入 `WebSocketSubmitter`（`2-1A`）、每個 renderer 專屬 `Arc<AtomicSequenceNumber<u64>>`（零 `static`，通過 `sanity.py boundary`）、遠端 `Blob` pull-driven 串流 FIFO 上傳並立即釋放已完成 `RemoteBlob`（`2-2A`）、單則超大訊息 `(2 MiB, 64 MiB]` 防死鎖配額續拉（`2-3A`）、缺 loader 與 `BlobBacking::Broken` 本地失敗回 `Closed(1006)`，以及主執行緒與 `DedicatedWorker`／`SharedWorker` 跨行程往返與導覽中止 | `crates/renderer/src/websocket.rs` 3 項單元測試、`crates/shell/tests/it/websocket.rs` 3 項跨行程 sandboxed renderer 測試；突變測試 4 項全數抓到 |

## 做過的檢查

### 第 1 段（2026-12-11，macOS Apple Silicon，branch `0196`）

- 依賴邊界：`git diff --stat Cargo.lock` 為 `1 file changed, 4 insertions(+)`，未新增或更動任何外部套件版本。
- 目標測試：
  - `cargo test -p site`：2 passed（unit）+ 16 passed（integration），0 failed。
  - `cargo test -p protocol --lib websocket::`：1 passed，0 failed。
  - `cargo test -p net --lib websocket::`：7 passed，0 failed（初跑時 `ws_echo_headers_cookies_fragmented_utf8_and_clean_close` 的測試伺服器在收到 `Close` 後誤呼 `ws.close(frame).await`，因 `tungstenite 0.30.0` 已轉入 `ClosedByPeer` 而回傳 `SendAfterClosing` 未送出排隊中的 close reply，改為 `ws.flush().await` 後通過；另於 `ws_inbound_flow_control_chunks_at_256k_and_pauses_at_window` 補送緊接的第二則二進位訊息 `b"tail-msg"` 以覆蓋讀取配額閘門）。
  - `cargo test -p browser --lib websocket`：2 passed，0 failed（以 `WebSocketHandle::pending_for_test()` 與 `WebSockets::insert_pending_for_test()` 驗證 255 條上限，避開 shell `ulimit -n = 256` 的 FD 限制）。
- Mutation test（`rfcs/0196-websocket/mutants-1.toml`，共 28 項，跑完已確認 `target/mutate` 為空且所有原檔還原）：
  - 初輪 `python3 scripts/test.py mutate rfcs/0196-websocket/mutants-1.toml --keep-going`：26 caught、1 missed（`browser_utf8_accepts_dangling_tail_on_fin`）、1 build failed（`protocol_subprotocol_allows_duplicate`，移除 `seen.insert(...)` 後造成 `HashSet<_>` 無法推斷型別）。
  - 修正 `protocol_subprotocol_allows_duplicate` 的替換片段保留 `let _ = seen.insert(protocol.as_str());`，並於 `crates/browser/src/websocket.rs` 單元測試補上單一最終 chunk（`fin = true`）以殘缺 UTF-8 結尾的斷言（`b"ok\xE2\x82"`）；重跑 `--only protocol_subprotocol_allows_duplicate browser_utf8_accepts_dangling_tail_on_fin`：2/2 caught（合計 **28/28 caught**）。
  - `cargo fmt` 後同步更新 `mutants-1.toml` 內 `net_handshake_allows_unsolicited_extensions` 與 `net_handshake_matches_subprotocol_case_insensitively` 的換行片段，並驗證全部 28 項 `from` 皆唯一匹配。
- 格式與靜態檢查：
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：零警告通過（將 `crates/net/src/websocket.rs` 三處 `AtomicU32::fetch_add`／`fetch_sub` 改為 `try_update` 搭配 `saturating_add`／`saturating_sub` 以符合 `clippy::disallowed_methods`）。
  - `python3 scripts/sanity.py`：`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 全部通過。
- 全 workspace 測試：
  - `cargo test --workspace --no-fail-fast`：68 個測試套件、7,133 passed、0 failed、2 ignored、0 measured（在最後一次 `try_update` 改動之後執行，覆蓋全部新舊測試）。

### 第 2 段（2026-12-11，macOS Apple Silicon，branch `0196`，接續 `0f905d60`）

- 依賴邊界：未更動任何 `Cargo.toml`、`Cargo.lock`、`crates/ipc`、`crates/bindings` 或 `crates/dom_js/src/streams/`；零新增外部套件版本、零新增 `unsafe`。
- 目標測試：
  - `cargo test -p dom_wasm --test it wit`：9 passed，0 failed（調整 `crates/dom_wasm/tests/it/wit.rs` 跳過清單順序為 `"CloseEvent"` 在 `"WebSocket"` 之前以對齊宣告順序）。
  - `cargo test -p renderer --lib websocket::`：3 passed，0 failed（補上遠端 `Blob` 完成即釋放 `BlobHostRequest::Drop` 之斷言）。
  - `cargo test -p dom_js --test it websocket::`：5 passed，0 failed（過程中修補 `crates/dom/src/frame_tree.rs` 的 `set_frame_document` 在 `owner.is_none()` 的 top-level local root 換頁分支亦呼叫 `abort_document_websockets(old)`，並將 `SharedArrayBuffer` 拒絕子測之視窗開啟 `cross_origin_isolated = true`）。
  - `cargo test -p shell --test it websocket::`：3 passed，0 failed（真實跨行程 sandboxed renderer 端到端：`Window` subprotocol／`Origin`／Cookie 往返／UTF-8／`Blob`／`320 KiB` 跨分塊 `ArrayBuffer`／clean close、`DedicatedWorker` 與 `SharedWorker` 雙向往返、以及主文件導覽中止連線）。
- Mutation test（`rfcs/0196-websocket/mutants-2.toml`，共 23 項，跑完已確認 `target/mutate` 為空且所有原檔還原，且 `cargo fmt` 後 23/23 `from` 皆唯一匹配）：
  - 初輪 `python3 scripts/test.py mutate rfcs/0196-websocket/mutants-2.toml --keep-going`：21 caught、1 missed（`dom_ws_queue_ignores_closed_state`）、1 build failed（`dom_api_ws_send_allows_connecting`，`Ok(None)` 缺少型別推斷）。
  - `dom_ws_queue_ignores_closed_state`（`crates/dom/src/websocket.rs`）屬等價防禦守衛：連線轉為 `Closed` 後即自 `websockets_active` 移除，唯一短暫尚未移除的視窗為 `run_task` 同步派送 `onerror`／`onclose` 期間，而單執行緒 host 不會重入 `queue_websocket_event`。改以實際可達的重複關閉守衛 `dom_api_ws_closed_fires_duplicate`（`crates/dom_api/src/websocket.rs`）取代，並將 `dom_api_ws_send_allows_connecting` 補為 `Ok::<Option<u64>, ApiError>(None)`。
  - 重跑 `--only dom_api_ws_closed_fires_duplicate dom_api_ws_send_allows_connecting`：2/2 caught（合計 **23/23 caught**）。
- 格式與靜態檢查：
  - `python3 scripts/sanity.py boundary` 初輪抓出 `crates/dom/src/websocket.rs` 的 `static NEXT_WEBSOCKET_ID` 跨 renderer 共享；改為 `dom::websocket::WebSocketIdSource`（預設 `Dom` 獨立遞增，renderer 由 `RendererBlobTransport::websocket_ids()` 提供每 renderer 實例專屬的 `Arc<AtomicSequenceNumber<u64>>` 經 `set_websocket_id_counter` 共用於主執行緒與各 worker，零 `static`）後重跑通過。
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`（移除 `crates/renderer/src/websocket.rs` 測試中的 `type_complexity` 與 `AtomicUsize::fetch_add`）與 `python3 scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）皆零錯誤通過。
- 全 workspace 測試：
  - `cargo test --workspace --no-fail-fast`：68 個測試套件、7,142 passed、2 failed、2 ignored、0 measured；唯一 2 項失敗為 `crates/dom_api/tests/it/table.rs` 新增介面的既有快照斷言（`table::interfaces_are_exposed_in_their_globals` 與 `table::interfaces_have_their_parents_and_kinds_parents_first`）。
  - 於 `crates/dom_api/tests/it/table.rs` 補入 `"CloseEvent"` 與 `"WebSocket"`（`+6` 行）後重跑 `cargo test -p dom_api --test it`：250 passed、0 failed（僅改動該測試快照檔，其餘 67 個測試套件未變動且皆全過，合計 7,144 項測試通過、2 ignored）。

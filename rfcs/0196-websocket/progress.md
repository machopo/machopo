# RFC 0196 的進度：WebSocket（`WebSocket` 與 `CloseEvent`）

- 開始日期：2026-12-11
- 完成日期：2026-12-11
- 驗證平台：macOS Apple Silicon（branch `0196`）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：網路核心與 Browser／IPC 邊界 | ✅ 已完成 | 2026-12-11 |
| 第 2 段：DOM 介面、JS 繫結與 `renderer` 端到端整合 | ✅ 已完成 | 2026-12-11 |
| 第 3 段：WPT 納管、示範／情境與文件收尾 | ✅ 已完成 | 2026-12-11 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 站點與邊界 | `site` 於 `Site::of(origin)` 將 `ws:` → `http:`、`wss:` → `https:` 折疊 | `cargo test -p site`（`ws_and_wss_normalize_to_http_and_https_sites`）；突變測試 2 項抓到 |
| 站點與邊界 | 零新增外部 crate 版本、零新增 `unsafe`、不動 `crates/ipc` 與 `crates/dom_js/src/streams/` | `git diff --stat main -- Cargo.lock` 僅新增 `net` 的 4 條既有依賴邊（`futures-util`、`rustls-platform-verifier`、`tokio-rustls`、`tokio-tungstenite`）；`python3 scripts/sanity.py unsafe` 與 `deps` 通過 |
| 協定層 | `protocol::websocket` 訊息定義、RFC 9110 subprotocol 列表與 client `close` 驗證 | `cargo test -p protocol --lib websocket::`（`subprotocol_and_close_validators_enforce_rfc_rules`）；突變測試 4 項抓到 |
| 網路層 | `net::websocket` 非同步 RFC 6455 傳輸、per-`(host, port)` 可取消握手序列化（RFC 6455 §4.1）、83 個 Fetch §2.9 封鎖埠與 Mixed Content Level 2 非同步拒絕（`failed: true, was_clean: false, code: 1006`）、嚴格握手標頭驗證、`302` 拒絕並寫入 `Set-Cookie`、雙向 `2 MiB` 流量配額與 `256 KiB` 分塊背壓、惰性 `rustls-platform-verifier` TLS（含 `additional_trust_anchors` 與 `ALPN = ["http/1.1"]`）與 `Sec-Fetch-*` | `cargo test -p net --lib websocket::`（8 項單元測試，含 `ws_serializes_concurrent_handshakes_per_host`）；突變測試 14 項抓到 |
| Browser 邊界 | `browser::websocket` 與 `RenderProcessHost`／`IoThreadHost` 授權、每 renderer 255 條連線上限（超限非同步回 `Closed(1006)` 不報 `BadMessage`）、跨 chunk 增量 UTF-8 驗證、`RecentlyClosed`（1,024 筆）競態吸收、協定位元／狀態違規報 `BadMessageReason::InvalidWebSocketRequest`，以及 worker 結束與 `IoThreadHost::drop` 中止清理 | `cargo test -p browser --lib websocket`（`outbound_utf8_validator_handles_multibyte_splits_and_rejects_invalid_sequences`、`websocket_host_enforces_loader_authority_limits_utf8_and_bad_messages`）；突變測試 9 項抓到 |
| DOM 與 JS 繫結 | `dom`／`dom_api`／`dom_js` JS-only `WebSocket` 與 `CloseEvent`（`[Exposed=(Window, Worker)]`，不限 `[SecureContext]`，不擴張 `dom_wasm` WIT）、URL 解析與 `http:`/`https:` → `ws:`/`wss:` 映射、WebIDL subprotocol union 單次讀取 `[Symbol.iterator]`、`[Clamp]` round-ties-to-even `close()` 驗證、`send()` 支援 `USVString`（含 lone surrogate 取代）／`ArrayBuffer`／view／`Blob` 並拒絕 `SharedArrayBuffer`、`bufferedAmount` 同步遞增與 `SendAck` 非同步扣減、派送當下依 `binaryType` 物化 `MessageEvent.data`、`error` 先於 `close` 且不重複、強參考 GC 保活，以及主文件換頁／discard 與 worker 結束中止 | `cargo test -p dom_js --test it websocket::`（5 項）、`cargo test -p dom_wasm --test it wit`、`cargo test -p dom_api --test it`；突變測試 19 項抓到 |
| Renderer 與跨行程 | `renderer::WebSocketManager` 即時推入 `WebSocketSubmitter`、每 renderer 專屬 `Arc<AtomicSequenceNumber<u64>>`（零 `static`）、遠端 `Blob` pull-driven 串流 FIFO 上傳並立即釋放已完成 `RemoteBlob`、單則超大訊息 `(2 MiB, 64 MiB]` 防死鎖配額續拉、缺 loader 與 `BlobBacking::Broken` 本地失敗回 `Closed(1006)`，以及 `Window`／`DedicatedWorker`／`SharedWorker` 跨行程往返與導覽中止 | `cargo test -p renderer --lib websocket::`（3 項）、`cargo test -p shell --test it websocket::`（3 項）；`python3 scripts/sanity.py boundary`；突變測試 4 項抓到 |
| WPT | 納管 `websockets/`（以 metadata 停用 `stream/`、`?wpt_flags=h2` 與 `.serviceworker.html`，並為 28 項既有缺口或草稿保留具理由的預期檔），並收斂 8 份既有受影響測試的 metadata | `python3 scripts/test.py wpt --no-build --processes 8 websockets/` 與該 8 份既有路徑；0 unexpected |
| 示範與情境 | `resources/demo.html` 加入離線自檢與手動 `ws://`/`wss://` 連線面板 `#websocket-demo`，並補 `tests/scenarios/websocket.txt` | `python3 scripts/test.py scenarios websocket` 與 `python3 scripts/test.py scenarios demo-script` |

## 做過的檢查

均於 2026-12-11 在 macOS Apple Silicon（branch `0196`）執行：

- **依賴與檔案邊界**：全程僅於 `Cargo.lock` 為 `net` 增加 4 條既有依賴邊（`+4` 行，無新增或升級套件版本）；未更動 `crates/ipc`、`crates/bindings` 或 `crates/dom_js/src/streams/`；新建文字檔（`tests/scenarios/websocket.txt` 與 `tests/wpt/metadata/websockets/` 下全部檔案）皆為 LF（`CRLF: 0`）。
- **Mutation test（合計 52/52 caught）**：各輪執行後皆已確認 `target/mutate` 為空且原檔還原，收尾時已刪除 `mutants-1.toml`、`mutants-2.toml` 與 `mutants-3.toml`（可於 git 歷史查閱第 1、2 段規格）。
  - 第 1 段（28/28 caught）：初輪 26 caught、1 missed（`browser_utf8_accepts_dangling_tail_on_fin`）、1 build failed（`protocol_subprotocol_allows_duplicate`，移除 `seen.insert(...)` 導致 `HashSet<_>` 無法推斷型別）。修正替換片段保留 `let _ = seen.insert(protocol.as_str());`，並於 `crates/browser/src/websocket.rs` 補上單一最終 chunk（`fin = true`）殘缺 UTF-8 斷言（`b"ok\xE2\x82"`），`--only` 重跑 2/2 caught。
  - 第 2 段（23/23 caught）：初輪 21 caught、1 missed（`dom_ws_queue_ignores_closed_state`）、1 build failed（`dom_api_ws_send_allows_connecting`，缺少型別推斷）。`dom_ws_queue_ignores_closed_state` 為單執行緒 host 下不可重入的等價防禦守衛（已記入 `docs/test-gaps.md`），改以可達的重複關閉守衛 `dom_api_ws_closed_fires_duplicate` 取代，並將 `dom_api_ws_send_allows_connecting` 補為 `Ok::<Option<u64>, ApiError>(None)`，`--only` 重跑 2/2 caught。
  - 第 3 段（1/1 caught）：`net_ws_skips_per_host_handshake_lock` 初輪因測試伺服器循序等待 `release_first_rx` 未並行 `accept` 第二條連線而漏掉；將首條連線處理移入 `tokio::spawn` 後重跑 1/1 caught（4 s）。
- **過程中以測試抓到並修正的問題**：
  - `net` 單元測試伺服器收到 `Close` 後誤呼 `ws.close(frame).await`（`tokio-tungstenite 0.30.0` 已進入 `ClosedByPeer`），改為 `ws.flush().await`，並於流量控制測試補送第二則二進位訊息 `b"tail-msg"`。
  - `crates/dom_js/tests/it/websocket.rs` 抓出 `crates/dom/src/frame_tree.rs` 的 `set_frame_document` 在 `owner.is_none()` 的 top-level local root 換頁分支未呼叫 `abort_document_websockets(old)`，已補齊。
  - `crates/dom_api/tests/it/table.rs` 更新 `"CloseEvent"` 與 `"WebSocket"` 快照（`+6` 行），`crates/dom_wasm/tests/it/wit.rs` 跳過清單補上 `"CloseEvent"`、`"WebSocket"`。
  - `python3 scripts/sanity.py boundary` 抓出 `crates/dom/src/websocket.rs` 的 `static NEXT_WEBSOCKET_ID`，改為 `WebSocketIdSource` 由 `RendererBlobTransport::websocket_ids()` 提供每 renderer 實例專屬的 `Arc<AtomicSequenceNumber<u64>>`（零 `static`）。
  - 初輪 WPT 試跑中 `websockets/constructor/014.html`（`?default`、`?wss`）因同 host 並行握手失敗（500/530 通過）；於 `crates/net/src/websocket.rs` 補上 per-`(host, port)` 可取消 `handshake_locks` 後雙雙通過。
- **WPT**：`python3 scripts/test.py wpt --no-build --processes 8` 執行 `websockets/` 與 8 份既有受影響測試（26.45 s），共 **2,480 checks（1,669 subtests、811 tests）、Expected 2,207、Skipped 273、Unexpected 0**。其中 `/websockets/` 共 803 項展開測試：**502 通過**（502/530，94.7% 已執行經典測試）、**28 預期失敗／precondition failed**（4 項 case-insensitive subprotocol 重複、2 項 `cookies/007.html` 同步 XHR 期間即時可見 `101` `Set-Cookie`、2 項第三方 cookie、9 項 BFCache、3 項 HTTP 驗證、8 項草稿選項字典／`targetAddressSpace`）、**273 略過**（`stream/` 84、`?wpt_flags=h2` 183、`.serviceworker.html` 6），subtests **1,476 / 1,528（96.6%）**。既有 5 份 `.ini` 全過刪除（`set-from-ws.sub.html` 1/1、`set-from-wss.https.sub.html` 1/1、`schemeful-websockets.sub.tentative.html` 1/1、`abort.sub.window.js` 5/5、`credentialless/websocket.https.window.js` 3/3），3 份 `workers/` `.ini` 移除 `WebSocket` 與 `CloseEvent` 失敗項（`expected-self-properties.worker.js` 4/5、`001.worker.js` 59/63、`003.any.js` 58/62）。（此後 `crates/net/src/websocket.rs` 僅做測試伺服器與 `type HandshakeLockMap` 型別別名整理，未更動執行期行為。）
- **情境測試**：`python3 scripts/test.py scenarios websocket demo-script` 中 `websocket` 通過，`demo-script` 併跑時因負載第 14 行 `#clock` 跳至 `"12 s"`；單獨重跑 `python3 scripts/test.py scenarios demo-script` 通過（`1 runs, 0 failed`）。未更動視窗層，依約不跑 `--window`。
- **格式、靜態與文件檢查（於最終改動後通過）**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`（第 1 段將 3 處 `AtomicU32` 改為 `try_update`、第 2 段清理 `renderer` 測試告警、第 3 段於 `crates/net/src/websocket.rs` 抽出 `type HandshakeLockMap`）、`python3 scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）皆通過。
- **全 workspace 測試（於最終改動後通過）**：`cargo test --workspace --no-fail-fast` — **68 個測試套件全數 `ok`，7,145 passed、0 failed、2 ignored、0 measured**（2m34s）。
- **合併後待辦**：本 RFC 新增 GC 追蹤欄位（`EventTargetImpl::websocket`、`ExecutionContext::websockets`、`WebSocketData`、`CloseEventData`），merge 回 `main` 後建議手動觸發一次 CI 的 `nightly.yml` 補跑 `matrix`／`fuzz` 與 GC 檢查。

# RFC 0196 的進度：WebSocket（`WebSocket` 與 `CloseEvent`）

開始日期：2026-12-11

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：網路核心與 Browser／IPC 邊界 | ✅ 已完成 | 2026-12-11 |
| 第 2 段：DOM 介面、JS 繫結與 `renderer` 端到端整合 | ⏳ 未開始 | |
| 第 3 段：WPT 納管、示範／情境與文件收尾 | ⏳ 未開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `site` 將 `ws:` → `http:`、`wss:` → `https:` 折疊於 `Site::of(origin)` | `crates/site/tests/it/site.rs` `ws_and_wss_normalize_to_http_and_https_sites`；突變測試 `site_does_not_fold_ws_to_http`、`site_does_not_fold_wss_to_https` |
| `protocol::websocket` 訊息定義、RFC 9110 subprotocol 列表與 client `close` 驗證 | `crates/protocol/src/websocket.rs` `subprotocol_and_close_validators_enforce_rfc_rules`；突變測試 4 項全數抓到 |
| `net::websocket` 非同步 RFC 6455 傳輸、83 個 Fetch §2.9 封鎖埠與 Mixed Content Level 2 非同步拒絕（`failed: true, was_clean: false, code: 1006`）、嚴格握手標頭驗證、`302` 拒絕並寫入 `Set-Cookie`、雙向 `2 MiB` 流量配額與 `256 KiB` 分塊背壓、惰性 `rustls-platform-verifier` TLS（含 `additional_trust_anchors` 與 `ALPN = ["http/1.1"]`）與 `Sec-Fetch-*` | `crates/net/src/websocket.rs` 7 項單元測試；突變測試 13 項全數抓到（含 `net_sec_fetch_ws_wrong_mode`） |
| `browser::websocket` 與 `RenderProcessHost`／`IoThreadHost` 授權、每 renderer 255 條連線上限（超限非同步回 `Closed(1006)` 不報 `BadMessage`）、跨 chunk 增量 UTF-8 驗證、`RecentlyClosed`（1,024 筆）競態吸收、協定位元／狀態違規報 `BadMessageReason::InvalidWebSocketRequest`，以及 worker 結束與 `IoThreadHost::drop` 中止清理 | `crates/browser/src/websocket.rs` `outbound_utf8_validator_handles_multibyte_splits_and_rejects_invalid_sequences`、`crates/browser/src/render_process_host.rs` `websocket_host_enforces_loader_authority_limits_utf8_and_bad_messages`；突變測試 9 項全數抓到 |
| 零新增外部 crate 版本、零新增 `unsafe`、不動 `crates/ipc` | `git diff --stat Cargo.lock` 僅新增 `net` 的 4 條既有依賴邊（`futures-util`、`rustls-platform-verifier`、`tokio-rustls`、`tokio-tungstenite`）；`python3 scripts/sanity.py unsafe` 通過 |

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

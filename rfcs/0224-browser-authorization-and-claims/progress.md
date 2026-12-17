# RFC 0224 進度：編號和宣稱由 Browser 查（E1）

- Branch：`0224`
- 開始日期：2026-12-17
- 設計文件：[`README.md`](README.md)、[`details.md`](details.md)

## 第 1 階段：`Unverified<T>`、宣稱驗證、`navigation_id` 與 `local_root` 綁定（✅ 完成，2026-12-17）

- [x] 確認第 1 階段細部決定（`1-1A`、`1-2A`）
- [x] `crates/protocol` 新增零開銷透明 `Unverified<T>`（`crates/protocol/src/unverified.rs`，含 `compile_fail` doctest 與 `MaxWireLen` 推導）並套用至 E1 宣稱欄位；`RequestDestination::allows_cross_origin_referrer` 與 `TrustedParams::referrer` 分離已驗證／未驗證 referrer
- [x] `crates/browser` 新增集中宣稱驗證模組 `crates/browser/src/renderer_claim.rs`，實作 `ChangeStorage.url`、`ShowPopupMenu`、`UpdateTextInputState`、`ScrollRectToVisibleInParent`、`HitTestResult`（優先採信 Viz authoritative transform）、非跨源 destination `referrer` 與 `RouteMessageEvent.source_origin` 驗證與視口 clamp；`crates/net` 僅讀取 `TrustedParams::referrer`；`crates/shell` `PopupMenu::new` 與 `BrowserView::ime_area` 改為強制限縮於 web view 邊界
- [x] 補齊 `SentTraversal`（綁定 `(renderer, local_root, frame, local_token)` 與 `NavigationController::did_commit_history_same_document` 的 `pending.frame == frame` 檢查）、`DidFinishLoad`/`ReftestWaitEnded`（`FrameTree::mark_navigation_loaded` 加 `local_root` 檢查，`BrowserView` 與 `headless` 改以 `WebContents::is_verified_main_navigation` 把關）、`DidCommitNavigation`（檢查 `host_local_root_of`）、主框專屬訊息（`UpdateTitle`、`RequestClose`、`RequestFocus`、`DidReceiveUserActivation`）與 `TakeFocus`（僅限 `focused_local_root` 或 `pending_focus_advance.target_root`）之綁定
- [x] 補齊第 1 階段單元測試、整合測試、mutation test 與靜態檢查

### 做過的檢查（第 1 階段，2026-12-17）

- `cargo test -p protocol --doc`：8 passed（含 `Unverified<T>` 兩項 `compile_fail` doctest）
- `cargo test -p protocol -p net -p renderer -p browser --lib -- --test-threads=8`：`protocol` 93 passed、`net` 全數通過、`renderer` 309 passed、`browser` 282 passed（0 failed）
- `cargo test -p shell --lib -- --test-threads=8`：127 passed（0 failed）
- `cargo test -p net --test it referrer -- --test-threads=8`：7 passed（0 failed）
- `cargo test -p browser --test it -- --test-threads=8 bad_messages dom_storage renderer_message_fuzz a_message_routed`：31 passed（0 failed）
- `cargo test -p browser --test it -- --test-threads=8 site_per_process:: navigation::`：234 passed（0 failed）
- `cargo test -p shell --test it -- --test-threads=8 spoofed_load_events_dropped_and_ime_area_clamped_to_web_view a_selects_dropdown a_right_to_left_dropdown ime::`：7 passed（0 failed）
- `cargo test -p shell --test it -- --test-threads=8 windowless:: waiting_for_a_load_waits_for_the_shown_tabs tab_goes_between_the_address_field_and_the_page`：38 passed（0 failed）
- Mutation test（`scripts/test.py mutate`，共 21 個變異覆蓋 `protocol`、`renderer`、`net`、`browser`、`shell` 全部第 1 階段檢查）：首輪 19/21 caught，補上 `clamp_caret_to_slot` 單元測試並校正 2 項 `shell` 變異規格後 21/21 caught（100%），所有檔案已自動還原且 `target/mutate/originals` 已清除
- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、8 項 `scripts/sanity.py`（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`、`tla`）、`scripts/sanity_boundary_test.py`、`scripts/protocol_overview.py --check` 與 LF 行尾檢查全數通過

## 第 2 階段：DevTools 隔離、舊 `FrameSinkId` 撤銷與逾時、Loopback 管理 port 封鎖（✅ 完成，2026-12-17）

- [x] 確認第 2 階段細部決定（`2-1A`、`2-2A`、`2-3A`、`2-4A`）
- [x] `DevToolsSessionState`／`DevToolsMessage` 所有權與有界化、`ScriptPaused` 檢查、Browser 端 `Debugger.setBreakpointByUrl` 記帳
  - `crates/protocol/src/renderer.rs`：`DevToolsSessionState` 改以 `BoundedWire<DevToolsSessionStatePayload, MAX_DEVTOOLS_SESSION_STATE_WIRE_BYTES>` 封頂（`IS_FULLY_BOUNDED == true`、`MAX_BYTES = 1 MiB`、`MAX_AGENTS = 64`），移除 4 個 `#[wire_len(legacy_unbounded)]`（`crates/protocol/src/renderer.rs` 86 → 82），同步更新 `crates/protocol/MESSAGES.md` 與 `scripts/sanity.py`
  - `crates/bindings/src/devtools.rs`：移除 `UrlBreakpoints`、`parse_state` 與任意 JSON 指令重放，只保存／還原純 `V8InspectorSession::state()` 位元組
  - `crates/browser`：`DevToolsSessionState` 先驗大小與 agent 上限（違規報 `BadMessageReason::DevToolsSessionStateTooLarge`），再查 `devtools_session_is_at(session, renderer, local_root)`（不符靜默忽略）；`RenderProcessHost`/`RendererHandle` 新增 RAII `DevToolsSessionAttachment`（`count` + `detach_epoch` + `last_detached_at`），僅在有附著 DevTools session 時接受 `ScriptPaused { paused: true }`，最後一個 session 卸載時自動恢復掛起計時；`WebContents` 端新增 `BrowserUrlBreakpoints`（上限 256 條 saved、64 條 pending），跨 renderer 重附時以負數 call ID 重放並吞掉內部回覆
  - `crates/shell/src/browser_view.rs`：移除 `DevToolsMessage` 的 `is_main_root` 短路，所有 local root（含主框）一律須通過 `!take_last_devtools_message_swallowed() && devtools_session_is_at(session, renderer, Some(routed_root))`
- [x] `SinkAuth::owned` 接入 `RetiredSet<FrameSinkId>` 並為 `fallback_sink` 加 4 秒硬性逾時
  - `crates/browser/src/render_process_host.rs` & `crates/browser/src/site_instance.rs`：`SinkAuth` 維護 `local_root_sinks` 與 `retired_owned: RetiredSet<FrameSinkId>`；local root 退場（含進入 `fallback_sink` 與最後一個 local root 卸載）時立即將舊 sink 移出 `owned` 進入 `retired_owned`，IO thread 對在途幀回 `DropRetired` 靜默丟棄（不送 Viz、不誤殺），並在既有的 `AckFrameLifecycleEpoch(epoch)` 回收後以 `BadMessageReason::UnknownFrameSink` 拒絕任何後續偽造；同步將 `bad_message.rs` 的 `UnknownFrameSink` 升級為 `BadMessageGuard::SenderChecked`
  - `crates/browser/src/web_contents.rs`、`crates/shell/src/browser_view.rs` & `crates/shell/src/headless.rs`：`fallback_sink` 改為 `Option<(SurfaceId, Instant)>`（`FALLBACK_SINK_TIMEOUT = 4s`），新增 `next_fallback_deadline` 與 `tick_fallback_sink` 並接入 `BrowserView::{next_deadline, tick}` 與 `headless` 事件迴圈
- [x] `crates/net` `BlockedLoopbackPorts` 封鎖 `shell` DevTools 與 `machopodriver` 本機管理 port
  - `crates/net/src/blocked_loopback.rs`、`crates/net/src/{lib.rs,url_loader.rs,http.rs,websocket.rs}`：新增 `AtomicBool` 快速路徑 + `RwLock<HashSet<u16>>` 的 `BlockedLoopbackPorts`、`is_loopback_or_unspecified`（經 `ip.to_canonical()` 涵蓋 `127.0.0.0/8`、`::1`、`0.0.0.0`、`::`、`::ffff:127.0.0.1`、`::ffff:0.0.0.0`）與 `is_localhost_domain`；於 `url_loader`（HTTP cache 前，含每一跳 redirect）、`HttpTransport::send`（literal IP）、`MappedHostResolver::resolve`（DNS／`HostMappingRules` rebinding 任一解析結果命中即回 `NetErrorCode::BlockedByClient`）與 `websocket::connect_tcp` 全線把關
  - `crates/shell` & `crates/driver`：新增可重複 `--block-loopback-port PORT`（驗證 `1..=65535`、上限 64 個、列入 `--help`）；`window.rs` 與 `devtools_pipe_handler.rs` 於 `DevToolsHttpHandler::start` 成功後即時呼叫 `block_loopback_port(server.port())`；`crates/driver/src/lib.rs` 啟動 `machopo` 時自動附加 `--block-loopback-port <port>`

### 做過的檢查（第 2 階段，2026-12-17）

- `cargo test -p protocol --lib devtools_session_state_enforces_wire_and_agent_limits`：1 passed
- `cargo test -p bindings --test it devtools_attach_ignores_injected_commands_in_state_cookie`：1 passed
- `cargo test -p renderer --lib session_states_skips_oversized_state_and_keeps_last_valid_snapshot`：1 passed
- `cargo test -p net --lib blocked_loopback`：3 passed；`cargo test -p net --test it blocked_loopback`：2 passed（含直連 IPv4/IPv6/mapped IPv6/`0.0.0.0`/`localhost`/302 redirect/DNS rebinding/cache 繞過/WebSocket）
- `cargo test -p driver --lib`：13 passed（含 `appends_block_loopback_port_for_nonzero_driver_port`）
- `cargo test -p browser --lib`：287 passed（0 failed，含 `sink_auth_retires_owned_sink_drops_inflight_and_rejects_post_ack`、`devtools_session_state_requires_owning_local_root_and_agent_limit`、`script_paused_requires_live_devtools_session_and_resumes_on_detach`、`browser_url_breakpoints_replay_across_swap_and_swallow_replies`、`fallback_sink_expires_after_four_seconds_and_invalidates_viz_sink`）
- `cargo test -p browser --test it devtools_session`：7 passed；`bad_messages`：4 passed；`process_swap`：11 passed
- `cargo test -p shell --bin machopo`：16 passed（含 `block_loopback_port_cli_validation` 與 `help_mentions_every_option`）
- `cargo test -p shell --test it`：`main_root_cannot_spoof_devtools_message_and_fallback_sink_ticks_out`（1 passed）、`a_breakpoint_set_while_paused_goes_on_in_the_next_renderer`（1 passed）、`a_breakpoint_pauses_and_stepping_goes_on`（1 passed）、`the_pause_on_exceptions_goes_on_in_the_next_renderer`（1 passed）、`remote_debugging`（13 passed）
- Mutation test（`scripts/test.py mutate`，共 21 個變異覆蓋 `protocol`、`net`、`browser`、`shell`、`driver` 全部第 2 階段防線）：首輪 20/21 caught，強化 `script_paused_requires_live_devtools_session_and_resumes_on_detach` 對 `overdue.clear()` 與預先設暫停的斷言後重測該項通過，累計 21/21 caught（100%），所有檔案已自動還原且 `target/mutate/originals` 已清除
- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、8 項 `scripts/sanity.py`（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`、`tla`）、`scripts/sanity_boundary_test.py`、`scripts/protocol_overview.py --check` 與 LF 行尾檢查全數通過

## 第 3 階段：19 列 `可（沒有測試）`＋`Z5` 反面測試全量補齊與收尾（待開始）

- [ ] 於 `crates/browser/tests/it/` 新增 `authorization` 模組逐列覆蓋 19 列 `可（沒有測試）`、全部本次修復與剩餘 `Z5` 項目
- [ ] 補齊 `driver`/`net`/`shell` 反面測試、更新 `docs/limitations.md`、`docs/test-gaps.md` 與 crate README、全量收尾驗證

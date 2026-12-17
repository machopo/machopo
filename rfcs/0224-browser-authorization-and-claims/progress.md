# RFC 0224 進度：編號和宣稱由 Browser 查（E1）

- Branch：`0224`
- 開始日期：2026-12-17
- 完成日期：2026-12-17
- 驗證平台：Windows 11 x86-64（`rust-toolchain.toml` 釘住之 toolchain）
- 設計文件：[`README.md`](README.md)、[`details.md`](details.md)

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| `Unverified<T>` 與集中宣稱驗證 | `crates/protocol/src/unverified.rs` 零開銷透明包裝（無 `Deref`/裸 getter、含 `compile_fail` doctest 與 `MaxWireLen`）；`crates/browser/src/renderer_claim.rs` 集中驗證 `ChangeStorage.url`、`ShowPopupMenu.bounds`（含 `PopupMenu::new` 限縮於 web view）、`UpdateTextInputState.caret_rect`（含 `BrowserView::ime_area` 視口 clamp）、`ScrollRectToVisibleInParent.rect`、`HitTestResult::Remote.point`、非跨源 destination `referrer`（`RequestDestination::allows_cross_origin_referrer`＋`TrustedParams::referrer`）與 `RouteMessageEvent.source_origin` | `cargo test -p protocol --doc`、`cargo test -p browser --lib -- renderer_claim`、`cargo test -p net --test it referrer::`、`cargo test -p shell --test it browser_view::` |
| 導覽、主框歸屬與焦點綁定 | `SentTraversal` 綁定 `(renderer, local_root, frame, local_token)` 與 `NavigationController::did_commit_history_same_document` 核對 `pending.frame == frame`；`DidFinishLoad`／`ReftestWaitEnded` 經 `FrameTree::mark_navigation_loaded` 與 `WebContents::is_verified_main_navigation` 把關（`u64::MAX` 無法毒化 `Machopo.waitForLoad`）；`DidCommitNavigation` 核對 `host_local_root_of`；`UpdateTitle`、`RequestClose`、`RequestFocus`、`DidReceiveUserActivation` 驗證主框 `local_root`（防 `A→B→sub.A` 同行程子框冒充）；`TakeFocus` 僅限 `focused_local_root` 或 `pending_focus_advance.target_root` | `cargo test -p browser --test it authorization::`、`cargo test -p browser --test it bad_messages::`、`cargo test -p shell --test it browser_view::` |
| DevTools 隔離、有界化與 `ScriptPaused` | `DevToolsSessionState` 改由 `BoundedWire` 承載（上限 1 MiB／64 agents，`crates/protocol/src/renderer.rs` `legacy_unbounded` 86 → 82），先驗大小與筆數上限再查 `devtools_session_is_at`；拔除 `BrowserView` `DevToolsMessage` 的 `is_main_root` 短路；移除 `crates/bindings/src/devtools.rs` 任意 JSON `commands` 重播，改由 `WebContents::BrowserUrlBreakpoints` 記下 client 下行的 `Debugger.setBreakpointByUrl` 並於跨 renderer 重附後重放且吞掉內部回覆；`RenderProcessHost`／`RendererHandle` 以 RAII 計數僅在有附著 DevTools session 時接受 `ScriptPaused { paused: true }`，卸載歸零時自動恢復掛起計時 | `cargo test -p protocol --lib -- devtools_session_state`、`cargo test -p bindings --test it devtools_context_groups::`、`cargo test -p browser --test it devtools_session::`、`cargo test -p dom_js --test it devtools::`、`cargo test -p shell --test it windowless::` |
| 舊 `FrameSinkId` 撤銷與 `fallback_sink` 逾時 | `SinkAuth::owned` 接入 `RetiredSet<FrameSinkId>`（複用既有 `AckFrameLifecycleEpoch` 屏障回收），local root 退場與跨站換頁進入 `fallback_sink` 時立即撤銷舊 `owned`（在途幀安靜 `DropRetired` 不送 Viz 且不誤殺，回收後偽造報 `BadMessageReason::UnknownFrameSink` 並升為 `SenderChecked`）；`WebContents::fallback_sink` 補 4 秒硬性逾時並併入 `BrowserView` 與 `headless` 事件迴圈 | `cargo test -p browser --lib -- sink_auth`、`cargo test -p browser --lib -- fallback_sink`、`cargo test -p shell --test it browser_view::` |
| `net` 本機管理 port 封鎖與 `driver` HTTP 把關 | `BlockedLoopbackPorts`（`AtomicBool` 快路徑＋`ip.to_canonical()` 涵蓋 IPv4/IPv6/mapped IPv6/`0.0.0.0`/`::`/`localhost`）於 `url_loader`（快取前與每一跳重導向）、`HttpTransport::send`＋`MappedHostResolver::resolve`（含 DNS rebinding）與 `websocket::connect_tcp` 全線拒連；`shell` 啟動 `DevToolsHttpHandler` 後即時註冊封鎖並支援 `--block-loopback-port`（寫入 `--help`）；`machopodriver` 啟動 `machopo` 時自動附帶 `--block-loopback-port`，實測拒絕帶 `Origin`、壞 `Host` 與表單 `POST` 請求，並由真實頁面端對端驗證 `fetch`／`WebSocket` 無法存取 DevTools 與封鎖 port | `cargo test -p net --lib -- blocked_loopback`、`cargo test -p net --test it blocked_loopback::`、`cargo test -p driver --lib`、`cargo test -p shell --bin machopo`、`cargo test -p shell --test it remote_debugging::` |
| 19 列 `可（沒有測試）` 與剩餘 `Z5` 假 Renderer 反面測試 | `crates/browser/tests/it/authorization.rs` 17 項多 renderer `DetachedWorld` 整合測試經真實 `IoThreadHost` → `RenderProcessHosts` → `WebContents`／`SharedWorkerService`／`PortRouter`／`IdbContext` 完整管線，逐列覆蓋 `inventory.md` 全部 19 列 `可（沒有測試）`（含 `PostMessageEvent` `targetOrigin` 過濾，已自 `docs/test-gaps.md` 移除）與剩餘 Browser 端 `Z5` 項目 | `cargo test -p browser --test it authorization::`、`python scripts/test.py boundary`、`python scripts/test.py boundary --explore 20` |

## 做過的檢查

### 靜態檢查、格式化與全量測試（2026-12-17）

- `cargo fmt --check`：通過；全部修改與新增檔案均確認為 LF
- `cargo clippy --workspace --all-targets -- -D warnings`：零警告通過
- `cargo test --workspace -- --test-threads=8`：**70 suites、7,974 passed、0 failed、3 ignored**（註：Windows 上以預設 32 執行緒高併發跑 `shell --test it` 時，有 4 支既有真實子行程／DX12 計時測試 `discovery_tells_of_the_tabs`、`a_client_not_reading_doesnt_hold_machopo_up`、`hot_paths::ten_frames`、`webdriver::a_session_with_a_hung_page_ends_in_time` 因啟動競爭逾時；以 `--test-threads=4` 複跑全數於 3.86s 通過，全量以 `--test-threads=8` 一次全綠）
- `python scripts/sanity_boundary_test.py`：21 tests OK
- `python scripts/protocol_overview.py --check`：`crates/protocol/MESSAGES.md` up to date
- `python scripts/sanity.py` 全部 8 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`tla`、`docs`［695 docs］）：全數通過

### Mutation Test（累計 65/65 caught，100%，暫存 spec 已全數清除）

- **第 1 階段（21/21 caught）**：涵蓋 `protocol`、`renderer`、`net`、`browser`、`shell` 全部 `Unverified<T>` 宣稱驗證、`navigation_id`／`local_root` 綁定、視口 clamp 與非跨源 destination `referrer` 檢查；首輪 19/21 caught，補齊 `clamp_caret_to_slot` 單元測試並校正 2 項 `shell` 變異規格後 21/21 caught。
- **第 2 階段（21/21 caught）**：涵蓋 `DevToolsSessionState` 上限與 `devtools_session_is_at`、`BrowserView` `DevToolsMessage`、`ScriptPaused` 附著計數與解除、`BrowserUrlBreakpoints`、`SinkAuth::retired_owned` 退休與回收、`fallback_sink` 4 秒逾時、`BlockedLoopbackPorts` 三處攔截與 `driver`／`shell` CLI 參數；首輪 20/21 caught，強化 `script_paused_requires_live_devtools_session_and_resumes_on_detach` 對 `overdue.clear()` 與預先暫停之斷言後 21/21 caught。
- **第 3 階段（23/23 caught）**：涵蓋 `authorization.rs` 守衛的 19 列 `可（沒有測試）` 與剩餘 `Z5` 檢查（`browser/src/{web_contents,frame_tree,shared_worker,render_process_host,port_router}.rs`）、`indexed_db/src/engine.rs` `client_id` 隔離、`driver/src/http.rs` `Origin`／壞 `Host`／表單 `POST` 拒收與 `shell/src/devtools_pipe_handler.rs` 啟動即時封鎖 port；首輪 22/23 caught，漏捉 `FrameTree::remote_child_local_root` 係因 `hit_test_result_rejects_non_child_proxy_via_real_frame_tree` 僅查 `C` 未收到 `HitTestAt`，補設 `main_sink.child_count = 2` 並斷言 `A` ack 後 `input_in_flight() == 0` 後複測命中，累計 23/23 caught。

### 邊界壓力測試與探索測試（2026-12-17，Windows 11）

- `python scripts/test.py boundary`（`ci` profile）：**77 run、0 unexpected**（20m 10s，含建置 `ci` profile）。
- `python scripts/test.py boundary --no-build --explore 20`：**20 run、0 unexpected、20 pass**（5m 45s，20 組隨機 seed 全數無誤跑滿 3,000 步）。

### 實作期間同步更新的既有測試

- `crates/dom_js/tests/it/devtools.rs`（`a_session_goes_on_in_another_engine_from_its_state`）：第 2 階段自純 V8 engine state cookie 移除 renderer 回報的 `setBreakpointByUrl` 指令重播（改由 `WebContents::BrowserUrlBreakpoints` 記帳重送）後，更新為驗證純 V8 state 跨引擎保留 `Runtime` 與 `setPauseOnExceptions` 而不重播指令。
- `crates/shell/tests/it/windowless.rs`（`a_command_passed_to_the_renderer_is_answered_once`）：第 2 階段移除 `BrowserView` 的 `is_main_root` 短路後，已卸載／斷線 session 的 `DevToolsMessage` 不再被 `BrowserView` 轉發；更新為於 `BrowserView` 過濾前觀測 renderer 原始回覆，並明確斷言 `BrowserView` 丟棄已卸載／斷線 session 回覆、僅轉發存活 session 回覆。

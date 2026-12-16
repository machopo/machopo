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

## 第 2 階段：DevTools 隔離、舊 `FrameSinkId` 撤銷與逾時、Loopback 管理 port 封鎖（待開始）

- [ ] 確認第 2 階段細部決定
- [ ] `DevToolsSessionState`／`DevToolsMessage` 所有權與有界化、`ScriptPaused` 檢查、Browser 端 `Debugger.setBreakpointByUrl` 記帳
- [ ] `SinkAuth::owned` 接入 `RetiredSet<FrameSinkId>` 並為 `fallback_sink` 加 4 秒硬性逾時
- [ ] `crates/net` `BlockedLoopbackPorts` 封鎖 `shell` DevTools 與 `machopodriver` 本機管理 port

## 第 3 階段：19 列 `可（沒有測試）`＋`Z5` 反面測試全量補齊與收尾（待開始）

- [ ] 於 `crates/browser/tests/it/` 新增 `authorization` 模組逐列覆蓋 19 列 `可（沒有測試）`、全部本次修復與剩餘 `Z5` 項目
- [ ] 補齊 `driver`/`net`/`shell` 反面測試、更新 `docs/limitations.md`、`docs/test-gaps.md` 與 crate README、全量收尾驗證

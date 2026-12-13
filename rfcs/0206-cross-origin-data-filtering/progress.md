# RFC 0206 的進度：只給該看的——Browser 到 Renderer 跨來源資料過濾與隔離（E3）

開始日期：2026-12-13
完成日期：2026-12-13
驗證平台：Windows 11（x86_64）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：`OriginBound<T>`、`history.state`／`state_blobs` 三處漏洞修復與 `RedirectSummary` | 已完成 | 2026-12-13 |
| 第 2 段：`FrameReplicationState`、`BrowsingInstanceSwap` 清名、`ReportCspViolation` 移除與收尾 | 已完成 | 2026-12-13 |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| `OriginBound<T>` 與 `RedirectChain`（`1A`、`4A`） | 同源解包、跨源拒絕、不同不透明 origin 拒絕、同不透明 origin clone 通過、`into_for_lock` 拒絕不透明 origin；轉址摘要涵蓋無轉址、全同源、跨源無 TAO 歸零、跨源全 TAO `*`／精確 origin、不透明目的地拒絕字面 `"null"` TAO、以及 `no-referrer` 僅接受 `*` | `crates/browser/src/origin_bound.rs` 9 支單元測試 |
| `history.state`／`state_blobs`／`scrollRestoration` 三處連動防線（`2A`） | 跨源轉址後 `CommitNavigation` 不帶舊 state 且不匯出 Blob；`loaded_again` 清空舊 state 與更新權威 origin（防止二次重載同源化外洩）；`loaded_back` 不將舊文件兄弟項目接續至新文件（防止接著 `history.forward()` 走 `CommitSameDocumentNavigation` 外洩）；錯誤頁與新增 `sandbox` 移除 `allow-same-origin` 同樣清空 | `crates/browser/src/navigation_controller.rs` `cross_origin_redirect_on_back_and_reload_clears_state_and_splits_siblings`、`crates/browser/tests/it/navigation.rs` `error_page_and_newly_sandboxed_iframe_clear_history_state`、`crates/shell/tests/it/blob_registry.rs` `cross_origin_redirect_does_not_leak_history_state_or_blobs`（真實雙站雙行程 `127.0.0.1` vs `localhost`） |
| 導覽轉址摘要與 OOPIF `no-referrer` TAO（`4A`） | `NavigationLoad.redirects` 改為固定大小 4 欄 `RedirectSummary`、移除 `RedirectHop` 與 `renderer` 端 `child_no_referrer_of`；跨站 OOPIF 轉址於無 TAO、精確 origin TAO、`no-referrer` + 精確 origin TAO（拒）、`no-referrer` + `*`（通）四種情境皆正確計算 `redirectCount` 與 `redirectStart` | `crates/renderer/src/navigation_timing.rs` 單元測試、`crates/shell/tests/it/navigation_timing.rs` `cross_site_oopif_redirect_timing_respects_tao_and_no_referrer` |
| `FrameReplicationState` 精簡與 `BrowsingInstanceSwap` 清名（`3A+`） | `BrowsingInstanceSwap::Security` 與 `OpenerPolicy` 皆於 `swap_renderer` **之前**清除 `window.name`（`CreateLocalRoot` 不帶前群組舊名）；移除 `ReplicatedOrigin` 與 `FrameReplicationState.{origin, sandbox}` 僅留 `name: String`；同 `BrowsingInstance` 跨站 `window.open` 與 proxy 具名查找維持不變；遠端沙盒拒絕訊息不再洩漏目標 origin | `crates/browser/src/web_contents.rs` `create_local_root_clears_window_name_before_swap_on_browsing_instance_switch`、`crates/browser/tests/it/cross_origin_opener_policy.rs`（6 支）、`crates/shell/tests/it/window_open.rs`（22 支）、`crates/dom_js/tests/it/remote_*.rs` |
| `frame-ancestors` 改由 Browser 直發 DevTools（`5A`） | 移除 `RendererMsg::ReportCspViolation`；`WebContents::check_ancestors` 直接印 `[console]` 至 stderr 並發出 `ContentsEvent::CspViolation`；`AutomationSession` 僅對已開 `Log.enable` 的 session 派送 `Log.entryAdded`、每 target 緩衝最多 64 筆供事後 `Log.enable` 補送、並於 `Log.clear`／主框架 commit／target 關閉時清空 | `crates/shell/tests/it/devtools_log.rs`（3 支，含新增 `frame_ancestors_violation_replays_on_late_log_enable_and_clears`） |
| `protocol` 邊界與舊債削減 | `crates/protocol/src/renderer.rs` `legacy_unbounded` 由 142 降至 135（−7：3 處 `RedirectHop`/`NavigationLoad.redirects`、3 處 `ReplicatedOrigin`/`FrameReplicationState.origin`、1 處 `ReportCspViolation`）；`crates/protocol/MESSAGES.md` 同步更新 | `python3 scripts/sanity.py boundary`、`python3 scripts/protocol_overview.py --check`、`python3 scripts/sanity_boundary_test.py`、`crates/protocol/tests/it/boundary.rs` |
| 文件更新與低度側通道記錄（`6D`） | 刪除 `docs/limitations.md` `history.state` 外洩項、精確化 proxy `window.name` 與共用遞增計數器側通道、更新 COOP `#resetBCName`；更新 `docs/architecture.md`、`docs/test-gaps.md`、`crates/dom/README.md`、`crates/dom_js/README.md`、`crates/shell/README.md`、`rfcs/README.md` 與本 RFC | `python3 scripts/sanity.py docs` |

## 實作紀錄

- **測試時序發現（HR-Time coarsening）**：在執行第 1 段突變測試基準時，新加的 `cross_site_oopif_redirect_timing_respects_tao_and_no_referrer` 偶發於 `e.redirectStart > 0` 失敗。根因為 `PerformanceNavigationTiming.redirectStart` 是相對於 `timeOrigin` 並經 100 µs（0.1 ms）粗化的相對時間，本機 loopback 轉址在 100 µs 內開始時會向下取整為 `0`；改比對 Unix epoch 毫秒的 `performance.timing.redirectStart > 0`（與同檔既有用例一致）後即完全穩定。
- **HTML 導覽取代語意**：雙站整合測試 `cross_origin_redirect_does_not_leak_history_state_or_blobs` 初版在 `load` 事件前直接設 `location.href` 觸發 HTML replace 語意使 `history.length === 2`，導致 `history.go(-2)` 成為 no-op；改為於 `load` 後 `setTimeout` 發起導覽並顯式檢查 `history.length === 3` 後即穩定驗證雙行程隔離。

## 做過的檢查

### Mutation test（17 / 17 全數抓到）

- **第 1 段**（`python3 scripts/test.py mutate`）：**10 / 10 caught**
  - `origin_bound_into_for_origin_ignores_mismatch` — caught
  - `origin_bound_into_for_lock_allows_opaque` — caught
  - `redirect_chain_opaque_accepts_literal_null_tao` — caught
  - `redirect_chain_no_referrer_ignored` — caught
  - `redirect_chain_all_hops_tao_becomes_any` — caught
  - `redirect_chain_clears_cross_origin_flag_when_exposed` — caught
  - `loaded_back_rewrites_siblings_cross_origin` — caught
  - `loaded_again_keeps_saved_cross_origin` — caught
  - `commit_uses_previous_frame_origin_for_history_state` — caught
  - `commit_ignores_child_no_referrer_for_redirect_summary` — caught
- **第 2 段**（`python3 scripts/test.py mutate`）：**7 / 7 caught**
  - `security_swap_keeps_window_name` — caught
  - `clear_name_after_swap_renderer` — caught
  - `check_ancestors_drops_csp_violation_event` — caught
  - `check_ancestors_skips_stderr_console_log` — caught
  - `automation_session_skips_late_log_enable_replay` — caught
  - `automation_session_skips_log_clear` — caught
  - `automation_session_emits_csp_log_when_log_disabled` — caught

### 格式、靜態分析與全 workspace 測試（2026-12-13，Windows 11）

- `cargo fmt --check` — 通過
- `cargo clippy --workspace --all-targets -- -D warnings` — 通過（零警告）
- `cargo test --workspace --no-fail-fast` — 69/70 目標一次通過（6,285 passed、0 failed、3 ignored）；`-p shell --test it` 於全核心預設並發下有 2 支牆鐘時限測試逾時，改以 `cargo test -p shell --test it --no-fail-fast -- --test-threads=8` 執行全數通過（1,002 passed、0 failed，耗時 74.05s）；合計全 workspace **70 個目標、7,287 passed、0 failed、3 ignored**
- `python3 scripts/protocol_overview.py --check` — 通過（`crates/protocol/MESSAGES.md is up to date`）
- `python3 scripts/sanity_boundary_test.py` — 通過（18/18 tests OK）
- `python3 scripts/sanity.py unsafe` / `deps` / `spans` / `boundary` / `tests` / `numerics` / `docs`（645 docs） — 全數通過
- 所有更動檔案 LF 換行檢查 — 通過（0 個 CRLF）

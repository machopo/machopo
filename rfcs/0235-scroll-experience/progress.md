# RFC 0235 的進度：捲動體驗全面升級（歷史捲動位置還原、平滑捲動與 `scrollend`、Overlay 捲軸）

開始日期：2026-12-18

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：Session History 捲動位置還原（`protocol`、`browser`、`renderer`、`dom_api`、`dom_js`、`dom_wasm`） | 已完成 | 2026-12-18 |
| 第 2 階段：平滑捲動動畫與 `scrollend` 事件（`protocol`、`compositor`、`renderer`、`dom_api`、`dom_js`、`shell`） | 未開始 | |
| 第 3 階段：Compositor 原生 Overlay 捲軸與互動收尾（`paint`、`compositor`、`renderer`、`shell`、`resources/demo.html`、`tests/scenarios/`、`docs/`） | 未開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 第 1 階段：歷史捲動位置還原（同文件／跨文件／Reload／子 iframe／跨行程／`manual` 與 64 MiB 淘汰隔離） | `crates/browser`／`crates/renderer` 單元與端對端整合測試、`test.py wpt html/browsers/browsing-the-web/history-traversal/ css/css-scroll-anchoring/ css/cssom-view/scroll-behavior-smooth-navigation.html`、第 1 階段 18/18 mutation test、`sanity.py`、`protocol_overview.py --check`、`cargo test --workspace`、`cargo clippy` |
| 第 2 階段：平滑捲動動畫（Compositor＋非 composited 主執行緒退路）與 `scrollend` 事件 | `crates/compositor`／`crates/renderer`／`crates/dom_js` 測試、`test.py wpt css/cssom-view/ dom/events/scrolling/`、第 2 階段 mutation test、`sanity.py` |
| 第 3 階段：Compositor 原生 Overlay 捲軸（繪製、淡入淡出、hover、軌道點擊、thumb 拖曳與跨行程捕獲） | `crates/compositor`／`crates/renderer`／`crates/shell` 測試、`about:demo` 與 `tests/scenarios/`（headless＋`--window`）、真視窗實測、第 3 階段 mutation test、全量 `cargo test --workspace` 與 `sanity.py` |

## 做過的檢查

### 第 1 階段：Session History 捲動位置還原（2026-12-18，Windows 11）

- **實作摘要**：
  - 協定層（`crates/protocol/src/renderer.rs`、`crates/protocol/MESSAGES.md`）：`HistoryEntryParams` 新增固定長度 `scroll_offset: Option<gfx::PointF>`（零 `legacy_unbounded`）；擴充 `RendererHostMsg::UpdateState` 攜帶 `scroll_offset: Option<Unverified<gfx::PointF>>`（`1-1A`）。
  - Browser 層（`crates/browser/src/{renderer_claim,origin_bound,navigation_controller,render_process_host,web_contents,bad_message}.rs`）：
    - `verify_history_scroll_offset` 拒絕 NaN／±Inf 並夾緊至 `±10_000_000.0` CSS px（保留 RTL／vertical-rl 負位移並正規化 `-0.0`）。
    - `SavedHistoryState` 新增 `scroll_offset: Option<PointF>` 存於既有 `OriginBound` 維持 E3 跨源隔離；`AccountedBytes::evict_accounted_bytes` 讓 64 MiB 淘汰僅清除 `state`/`blobs` 而保留 `manual_scroll_restoration` 與 `scroll_offset`（`1-2A`）；`Reload` 與 `BackForward` 皆還原；`replaceState` 保留、`pushState` 隔離舊條目與新條目偏移；`UpdateState` 在 `scroll_offset: None` 時不覆寫既有偏移。
  - DOM 與 Renderer 層（`crates/dom/src/history.rs`、`crates/dom/src/frame.rs`、`crates/dom_api/src/{lib,layout,engine,frame_ops,history,document_loader,lifecycle}.rs`、`crates/dom_js/src/engine.rs`、`crates/dom_wasm/src/engine.rs`、`crates/renderer/src/{task_queue,frame_view,render_thread,render_thread/documents}.rs`）：
    - `ApiCx::request_navigation` 與 `navigate_child` 在呼叫當下即快照 `history_scroll_offset` 避免多次 `pushState` 或 `popstate` 竄改；`Host::navigate`/`navigate_child` 與同行程 `commit_document_navigation`/`commit_child`/`commit_same_document_traversal` 在送出導覽／commit 前即時 flush `UpdateState`（順帶將 `documents.rs` `let_underscore_must_use` 棘輪由 42 降至 41）。
    - 新增 `InternalTask::SyncScrollState` 500 ms 節流同步，確保跨行程主框架 `swap_renderer` 前 Browser 已保存捲動偏移。
    - `dom_api::traverse_within_document` 改於 `popstate` 後讀取最新 `window_manual_scroll_restoration`，並在排隊的 `hashchange` task 之前同步對最新 layout 還原偏移（或無保存偏移時捲向 `#fragment`）。
    - `FrameView` 落地多輪 layout `pending_history_scroll`（到達目標 0.5 px 內、`load` 後最終一輪 layout、或顯式使用者／script viewport 捲動／切 `"manual"` 即清除），`document_loader::content_loaded` 透過 `should_scroll_to_fragment` 避免 `"manual"` 與已保存偏移被 `#fragment` 覆寫。
- **新增測試**：
  - `crates/browser/src/renderer_claim.rs`：`verify_history_scroll_offset_validates_clamps_and_preserves_rtl_negative`。
  - `crates/browser/src/navigation_controller.rs`：`scroll_offset_persists_survives_state_budget_eviction_and_isolates_origins`。
  - `crates/renderer/src/frame_view.rs`：`history_scroll_restoration_retries_across_layouts_and_clears_after_load`、`history_scroll_restoration_cancelled_by_user_script_or_manual_mode`、`history_scroll_restoration_preserves_scroll_anchoring_after_reach`。
  - `crates/browser/tests/it/navigation.rs`：`history_scroll_restoration_same_doc_cross_doc_reload_and_manual_e2e`、`history_scroll_restoration_popstate_manual_subframe_and_cross_site_sync_e2e`（涵蓋同文件 `popstate`→還原→`hashchange`、`popstate` 切 `manual`、重新整理、跨文件回退、子 `<iframe>` 還原、跨站 `127.0.0.1`↔`localhost` 500 ms 節流同步回退）。
  - `crates/shell/tests/it/{documents,history}.rs`：更新兩支舊前還原時代測試（`history_through_the_browser`、`a_traversal_restores_scroll_position_unless_manual`），驗證 `"auto"` 還原先前捲動位置（`500`）而 `"manual"` 停於 `0`。
- **Mutation test**（`rfcs/0235-scroll-experience/mutants-stage1.toml`，18 項）：
  - **18/18 全部抓到（0 missed、0 hung）**：涵蓋非有限數拒絕、極端值 clamp、64 MiB 淘汰保留 `scroll_offset`／`manual`、`UpdateState(None)` 不覆寫、`pushState`/`replaceState` 隔離與保留、`CommitParams` 與同文件 traversal 傳遞、`popstate` 後重讀 `scrollRestoration`、跳過同文件還原、忽略 `should_scroll_to_fragment`、跳過 `Reload`、pending 期間誤報偏移、未達目標提早清除、script 捲動／切 `manual` 未取消 pending、跳過 500 ms 節流排程。
- **WPT 驗證**（`python3 scripts/test.py wpt html/browsers/browsing-the-web/history-traversal/ css/css-scroll-anchoring/ css/cssom-view/scroll-behavior-smooth-navigation.html`）：
  - 316 checks（143 tests / 173 subtests），**303 expected、13 skipped、0 unexpected**。
  - 移除 3 份全面通過之 `.ini`：`persisted-user-state-restoration/scroll-restoration-fragment-scrolling-cross-origin.html.ini`、`history-traversal/api-availability.html.ini`、`css-scroll-anchoring/contenteditable-insert-line-at-top.tentative.html.ini`；縮減 `cssom-view/scroll-behavior-smooth-navigation.html.ini`（`[Instant scrolling while doing history navigation.]` 轉綠）。
  - 確認 `scroll-restoration-order.html` 因無頭 800×600 視窗含 74 px chrome（內容高度 526 px、`200vh + 16px` 最大捲動 542 px）在 `window.scrollTo(555, 555)` 即被夾緊（尚未執行 `history.back()`），已更新 `.ini` 註解並由 `navigation.rs` 端對端測試覆蓋完整順序；`history-restore-anchors.html` 重載還原 `win.scrollY === 1000` 已過，僅餘 quirks mode 無單位 `ch.style.height = 100` 尚未支援（已更新 `.ini` 註解）。
- **靜態檢查與全量測試**：
  - `cargo test --workspace -- --test-threads=4`（含更新後 2 支 `shell` 測試）：55 suites，**6,887 passed、0 failed、2 ignored**。
  - `cargo clippy --workspace --all-targets -- -D warnings`：0 warnings。
  - `cargo fmt --check`、`python3 scripts/protocol_overview.py --check`、純 LF 檢查：全數通過。
  - `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`［719 docs］）：7/7 全部通過。

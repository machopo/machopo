# RFC 0235 的進度：捲動體驗全面升級（歷史捲動位置還原、平滑捲動與 `scrollend`、Overlay 捲軸）

開始日期：2026-12-18

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：Session History 捲動位置還原（`protocol`、`browser`、`renderer`、`dom_api`、`dom_js`、`dom_wasm`） | 已完成 | 2026-12-18 |
| 第 2 階段：平滑捲動動畫與 `scrollend` 事件（`protocol`、`compositor`、`renderer`、`dom_api`、`dom_js`、`shell`） | 已完成 | 2026-12-18 |
| 第 3 階段：Compositor 原生 Overlay 捲軸與互動收尾（`paint`、`compositor`、`renderer`、`shell`、`resources/demo.html`、`tests/scenarios/`、`docs/`） | 未開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 第 1 階段：歷史捲動位置還原（同文件／跨文件／Reload／子 iframe／跨行程／`manual` 與 64 MiB 淘汰隔離） | `crates/browser`／`crates/renderer` 單元與端對端整合測試、`test.py wpt html/browsers/browsing-the-web/history-traversal/ css/css-scroll-anchoring/ css/cssom-view/scroll-behavior-smooth-navigation.html`、第 1 階段 18/18 mutation test、`sanity.py`、`protocol_overview.py --check`、`cargo test --workspace`、`cargo clippy` |
| 第 2 階段：平滑捲動動畫（Compositor＋非 composited 主執行緒退路）與 `scrollend` 事件 | `crates/compositor`／`crates/renderer`／`crates/dom_js` 單元與整合測試、`test.py wpt css/cssom-view/ dom/events/scrolling/ css/css-scroll-anchoring/`、第 2 階段 20/20 mutation test、`sanity.py`、`protocol_overview.py --check`、`cargo test --workspace`、`cargo clippy` |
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

### 第 2 階段：平滑捲動動畫與 `scrollend` 事件（2026-12-18，Windows 11）

- **實作摘要**：
  - 協定與型別層（`crates/gfx/src/{element_box,lib}.rs`、`crates/protocol/src/{input,bounded}.rs`、`crates/protocol/MESSAGES.md`、`crates/shell/src/{window,browser_view,automation_session}.rs`、`crates/browser/src/{input_router,web_contents}.rs`）：
    - 新增 `gfx::ScrollBehaviorOption::{Auto, Instant, Smooth}` 並擴充 `ScrollIntoViewParams.behavior`（1 byte 固定有界）。
    - `InputEvent::MouseWheel` 新增固定 1-byte `phase: WheelPhase::{None, Started, Moved, Ended, Cancelled}`（零 `legacy_unbounded`），由 `shell/src/window.rs` 透傳 `winit::event::TouchPhase`（`2-2A`）。
  - Compositor 層（`crates/compositor/src/{scroll_curve,scroll_animator,synced_scroll_offset,layer_tree_host,layer_tree_host_impl,input_handler,proxy_impl,proxy_main}.rs`）：
    - 建立純 safe Rust `ScrollCurve`：`cubic-bezier(0.25, 0.1, 0.25, 1.0)`、距離自適應時長 `clamp(sqrt(dist) * 14 ms, 150 ms, 350 ms)` 與保留當下位置及一階速度導數的無過衝 `retarget`（`2-1A`），並在 `clamp_to` 夾至零距離時立即完結。
    - `ScrollAnimator` 管理 compositor 動畫、`WheelPhase` 手勢結束判斷（`Started` 不誤觸 100 ms 逾時、`Ended`/`Cancelled` 即時 flush、無 phase 平台走 100 ms `WHEEL_SCROLLEND_TIMEOUT`）與 `pending_scrollends`；`CommitState` 承載 `SmoothScrollCommand`（`Cancel` 同步呼叫 `SyncedScrollOffset::reset` 清掉未送出的動畫增量）；`CompositorRunner::run` 將 `scrollend_deadline` 併入既有 `recv_deadline` 迴圈；`ProxyImpl::can_prepaint` 在動畫進行中暫緩 prepaint。
  - DOM API 與引擎層（`crates/dom_api/src/{interfaces,engine,layout,scroll}.rs`、`crates/dom_js/src/engine.rs`、`crates/dom_wasm/src/engine.rs`）：
    - 補齊 `VisualViewport.onscrollend`（僅對 JS 暴露），新增 `ScriptEngine::fire_scrollend_event` 與 `FrameLayout::scroll_to_with_behavior`，解析並傳遞 `ScrollToOptions.behavior`／`ScrollIntoViewOptions.behavior`。
    - 統一 `fire_scroll_or_scrollend_event`：處理單行 `<input>` UA shadow `inner_editor` retarget 回 `<input>`、`is_connected` 斷線濾除、Document 冒泡至 Window 並於 `VisualViewport` 非冒泡派發、Element 不冒泡與 microtask checkpoint。
  - Renderer 層（`crates/renderer/src/{task_queue,scroll,frame_view,render_thread,render_thread/documents}.rs`）：
    - 僅於 `!automation && !web_tests` 啟用使用者手勢平滑（對齊 Chromium `content_shell` 與 WebDriver，顯式 CSS/JS `smooth` 在所有模式皆生效）；主執行緒 `FrameView` 共用 `ScrollCurve` 負責非 composited 容器（如 `overflow: hidden`）與子 frame 平滑退路，composited 目標在 commit 交棒 compositor 並於降層且已位移時補發 `scrollend`。
    - 實作 `root_scroll_behavior`（僅 `<html>`，不採 `<body>`）、巢狀 `scrollIntoView` 各自尊重 `scroll-behavior` 且 no-op 不中斷進行中平滑捲動（顯式 `instant` 則中斷）、layout clamp 排隊 `scrollend`、`take_ready_scrollends` 確保 re-entrant `scroll` 不被 `scrollend` 搶先，以及 `held_scroll_key` 按鍵連發抑制重複 `scrollend`（`keyup` 立即釋放、150 ms 備援逾時與失焦清理，`2-3A`）；`scrollend` 派發後隨即觸發 `sync_scroll_state(false)` flush 歷史捲動偏移。
- **新增測試**：
  - `crates/compositor/src/scroll_curve.rs`：`adaptive_duration_scales_with_distance_and_clamps`、`fresh_curve_is_monotone_and_lands_exactly_on_target`、`retarget_preserves_position_velocity_and_avoids_overshoot`、`retarget_reversal_moves_monotonically_without_overshoot`。
  - `crates/compositor/src/proxy_impl.rs`：`smooth_wheel_lines_animates_retargets_and_emits_scrollend_on_completion`、`touchpad_pixels_respects_wheel_phase_and_idle_timeout_for_scrollend`、`main_thread_smooth_scroll_command_animates_and_cancel_resets_synced_offset`。
  - `crates/dom_js/tests/it/scrolling.rs`：`scrollend_fires_on_document_window_visual_viewport_element_and_text_input`（並補齊 `the_forms_and_their_members` 對 `smooth`/`instant` 傳遞斷言）。
  - `crates/renderer/src/frame_view.rs`：`main_thread_smooth_scroll_overflow_hidden_and_instant_interruption`、`scroll_into_view_respects_nested_behavior_and_noop_does_not_interrupt`、`keyboard_scroll_hold_suppresses_scrollend_until_keyup_or_timeout`、`layout_clamping_queues_scrollend_and_reentrant_scroll_defers_scrollend`、`demoted_composited_smooth_scroll_emits_scrollend_when_clamped_to_zero`。
- **Mutation test**（`rfcs/0235-scroll-experience/mutants-stage2.toml`，20 項）：
  - **20/20 全部抓到（0 missed、0 hung）**：初輪即揭露 3 處測試空隙（`host-impl-cancel-skips-reset` 缺 in-flight unsent delta、`renderer-noop-scroll-into-view-cancels-smooth` 缺 viewport no-op 斷言、`renderer-clamp-skips-scrollend` 被後續 `scroll_to` 遮蔽），補強測試後 20/20 全數捕獲。
- **WPT 驗證**：
  - `css/cssom-view/`＋`dom/events/scrolling/`（304 tests / 2,584 checks）：重新啟用 8 份原標 `disabled` 之 `scrollend` 測試（含 `overflow-hidden-smooth-scroll-crash.html`、`scrollend-fires-to-text-input.html`、`scrollend-event-not-fired-after-removing-scroller.tentative.html` 等）全數轉綠；另跑 `css/css-scroll-anchoring/` 與第 1 階段歷史還原測試無回歸，並連帶讓 `ignore-adjustments-while-scrolling-to-anchor.tentative.html` 轉綠。
  - 共刪除 **34 份** 100% 通過之 `.ini` 預期檔，精簡 3 份（`idlharness.html.ini` 移除 2 項 `VisualViewport.onscrollend`、`scrollend-event-for-user-scroll.html.ini` 滑鼠滾輪轉綠、`element-scroll-promise-after-removal.html.ini` 由 `TIMEOUT` 轉 `OK`），並將 `scroll-behavior-smooth-navigation.html.ini` 收斂為確定性 `FAIL`（同文件歷史還原於 `hashchange` 前即時到位）。僅餘 2 支與捲動無關之既有基線差異（`MediaQueryList-addListener-handleEvent.html`、`elementsFromPoint-simple.html`）未更動。
- **文件、靜態檢查與全量測試**：
  - 同步更新 `docs/limitations.md`（移除 `scroll-behavior` 無效、`沒有 scrollend 事件`、`沒有捲動動畫` 與 `onscrollend` 過時條目）與 `crates/dom_api/README.md`。
  - `cargo test --workspace -- --test-threads=4`：71 suites，**8,200 passed、0 failed、3 ignored**。
  - `cargo clippy --workspace --all-targets -- -D warnings`：0 warnings。
  - `cargo fmt --check`、`python3 scripts/protocol_overview.py --check`、純 LF 檢查：全數通過。
  - `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`［719 docs］）：7/7 全部通過。

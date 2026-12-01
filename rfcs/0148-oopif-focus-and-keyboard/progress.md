# RFC 0148 的進度：OOPIF 跨行程 Focus、鍵盤路由、Tab 穿梭與選取

開始日期：2026-12-01。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. Browser 權威 `focused_frame`、三態 `FocusedFrameState` 同步與 `InputEvent::Key` 路由 | 完成 | 2026-12-01 |
| 2. 跨行程 Tab / Shift+Tab 順序焦點導覽與鍵盤捲動冒泡 | 還沒開始 | |
| 3. 選取／Caret 整合驗收、情境測試與文件收尾 | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 三態 `FocusedFrameState`（`Local`／`Remote`／`Elsewhere`）、`hasFocus()`、`activeElement`、OS `set_page_focused` 事件過濾、遠端 `iframe.focus()`（含已處於 `Remote` 時重送）、`focus_fixup`、`autofocus` 抑制與過時按鍵丟棄 | `cargo test -p dom_api --test it focus::focused_frame_three_state_remote_and_elsewhere` |
| `FrameView::update_selection_and_caret` 與 `update_document_selection` 改依 `page_focused && is_focused_frame_document` 決定 active／inactive 選取色與單一 caret（保留舊選取範圍） | `cargo test -p renderer --lib selection_active_and_caret_require_focused_frame_state_local` |
| `RenderThread` 首次 commit 前緩衝 `SetFocusedFrame`、A-B-A 同頁多 local root 於 `SetFocus` 同步重畫，以及導覽與無 caret 時清除 `next_caret_blink` 計時器 | `cargo test -p renderer --lib focused_frame_buffers_before_commit_syncs_a_b_a_repaints_and_clears_caret_blink` |
| Browser `FrameTree::focused_frame` 與 `focused_target_for_local_root` 在同行程子 frame、跨行程兄弟與 A-B-A 雙 local root 間精確區分三態與崩潰回退 | `cargo test -p browser --lib focused_frame_tracks_targets_across_a_b_a_and_crashes` |
| Browser `InputRouter` 將 `InputEvent::Key` 依 `focused_local_root()` 路由並追蹤 ack，目標崩潰後自動回退主框 | `cargo test -p browser --lib key_events_route_to_focused_local_root_and_fall_back_on_crash` |
| `DidFocusFrame`／`FocusRemoteFrame` 偽造與 `local_root` 錯配拒絕（`BadMessageReason::FocusUnknownFrame`）、`SwapLocalToRemote`／`SwapRemoteToLocal` 退休 token 競態寬容，以及對崩潰目標 `iframe.focus()` 恢復回父框 | `cargo test -p browser --test it site_per_process::oopif_focus_bad_messages_and_retired_token_races` |
| 生命週期焦點回退與重新同步：跨行程導覽（`b.test` → `d.test`）、`SwapRemoteToLocal`（`d.test` → `a.test`）、未聚焦兄弟崩潰不干擾、聚焦 OOPIF 崩潰回退父框、移除聚焦 `<iframe>` 回退父框 | `cargo test -p browser --test it site_per_process::oopif_focus_lifecycle_fallbacks_detach_crash_and_navigation` |
| 端對端（in-process 與真實多行程）：點擊父／OOPIF `<input>` 打字、父框 `change`＋`blur`、A-B-A 雙 local root 隔離、OS 視窗焦點切換事件範圍、`mousedown` `preventDefault()` 維持父焦點、`iframe.focus()` 與 CDP `automation_pipe` 點擊輸入 | `cargo test -p shell --test it -- site_per_process::oopif_focus_click_typing_blur_has_focus_prevent_default_and_os_focus site_per_process::oopif_focus_a_b_a_dual_local_root_multi_process site_per_process::oopif_automation_pipe_click_and_type_multi_process` |

## 做過的檢查

### 步驟 1（2026-12-01，Windows 11 x86-64）

- **新增測試（11 項）**：
  - `crates/dom_api/tests/it/focus.rs`：`focused_frame_three_state_remote_and_elsewhere`。
  - `crates/renderer/src/frame_view.rs`：`selection_active_and_caret_require_focused_frame_state_local`。
  - `crates/renderer/src/render_thread.rs`：`focused_frame_buffers_before_commit_syncs_a_b_a_repaints_and_clears_caret_blink`。
  - `crates/browser/src/frame_tree.rs`：`focused_frame_tracks_targets_across_a_b_a_and_crashes`。
  - `crates/browser/src/input_router.rs`：`key_events_route_to_focused_local_root_and_fall_back_on_crash`。
  - `crates/browser/tests/it/site_per_process.rs`：`oopif_focus_bad_messages_and_retired_token_races`、`oopif_focus_lifecycle_fallbacks_detach_crash_and_navigation`。
  - `crates/shell/tests/it/site_per_process.rs`：`oopif_focus_click_typing_blur_has_focus_prevent_default_and_os_focus_in_process`、`oopif_focus_click_typing_blur_has_focus_prevent_default_and_os_focus_multi_process`、`oopif_focus_a_b_a_dual_local_root_multi_process`、`oopif_automation_pipe_click_and_type_multi_process`。
- **實作期間抓到的 bug**：
  - WebIDL 呼叫（`el.focus()`、`iframe.focus()`、`window.focus()`）經由 `ScriptFront`／`FrontHost`／`InfoFront` 執行而非事件派發的 `listeners::Host`；`dom_api` 測試當場抓出遺漏轉送，已補齊 `ScriptFront::{did_focus_frame, focus_remote_frame}` 與 `dom_js::info_front::InfoFront` 實作並納入 mutation test。
- **Mutation test（`rfcs/0148-oopif-focus-and-keyboard/mutants-stage1.toml`，合計 25 / 25 捕獲，已確認 `target/mutate/originals/` 清空還原）**：
  - 首輪跑至第 19 項時捕獲 18 項（`browser` 9/9、`renderer` 5/5、`dom_js` 1/1、`dom_api` 3/4），唯獨 `dom_api: apply_focused_frame_local echoes DidFocusFrame when notify_browser is false` 漏網——揭露 `focused_frame_three_state_remote_and_elsewhere` 尚未直接驗證瀏覽器發起的 `dom_api::set_focused_frame_local` 不得回送 `DidFocusFrame`。於該測試補上 `set_focused_frame_local` 驗證後，以 `--only` 重跑該條與剩餘 6 項 `dom_api`／`dom` 突變，7 / 7 全數捕獲（總計 25 / 25 捕獲，無未抓到或等價突變）。
- **格式、lint 與靜態檢查**：
  - `cargo fmt --check`：通過（全數修改檔案皆為純 LF）。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告）。
  - `python scripts/sanity.py`（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：7 項全數通過。
- **Workspace 測試**：
  - `cargo test --workspace` 中除 `shell --test it` 外的全部 crate（含 `dom` 264、`dom_api` 250、`dom_js` 604、`dom_wasm` 65、`protocol` 44、`renderer` 143、`browser` 104 單元 + 310 整合、`shell` 121 單元，以及 `site` 15、`sql` 9、`style` 564、`style_resolver` 68、`trace_event` 1、`ui` 48、`viz` 120）100% 通過。
  - 預設 32-thread 滿載跑 `shell --test it` 時，兩項既有的 `< 4 s` 關閉牆鐘時限測試（`automation_pipe::hung_renderers_take_the_limit_once` 7.07 s、`automation_pipe::a_single_processs_hung_renderers_have_their_script_stopped` 8.36 s）因高並發搶 CPU 超時；改以 `cargo test -p shell --test it -- --test-threads=8` 執行全部 `shell` 整合測試，825 / 825（0 failed，47.48 s）全數通過。

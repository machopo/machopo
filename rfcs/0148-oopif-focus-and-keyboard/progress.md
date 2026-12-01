# RFC 0148 的進度：OOPIF 跨行程 Focus、鍵盤路由、Tab 穿梭與選取

開始日期：2026-12-01。完成日期：2026-12-01（Windows 11 x86-64）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. Browser 權威 `focused_frame`、三態 `FocusedFrameState` 同步與 `InputEvent::Key` 路由 | 完成 | 2026-12-01 |
| 2. 跨行程 Tab / Shift+Tab 順序焦點導覽與鍵盤捲動冒泡 | 完成 | 2026-12-01 |
| 3. 選取／Caret 整合驗收、情境測試與文件收尾 | 完成 | 2026-12-01 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 三態 `FocusedFrameState`（`Local`／`Remote`／`Elsewhere`）、`hasFocus()`、`activeElement`、OS `set_page_focused` 事件過濾、遠端 `iframe.focus()`（含已處於 `Remote` 時重送）、`focus_fixup`、`autofocus` 抑制與過時按鍵丟棄 | `cargo test -p dom_api --test it focus::focused_frame_three_state_remote_and_elsewhere` |
| 遠端 `<iframe>` 順序焦點導覽（正／負 `tabindex`、隱藏跳過、`AdvanceIntoRemote` 延遲 blur、`advance_focus_from_{parent,child}`）與未消耗／冒泡鍵盤捲動鏈（從遠端 owner 起步、不派發 DOM `keydown`） | `cargo test -p dom_api --test it focus::remote_iframe_tab_navigation_and_bubbled_key_scroll` |
| `FrameView::update_selection_and_caret` 與 `update_document_selection` 改依 `page_focused && is_focused_frame_document` 決定 active／inactive 選取色與單一 caret（保留舊選取範圍） | `cargo test -p renderer --lib selection_active_and_caret_require_focused_frame_state_local` |
| `RenderThread` 首次 commit 前緩衝 `SetFocusedFrame`、A-B-A 同頁多 local root 於 `SetFocus` 同步重畫，以及導覽與無 caret 時清除 `next_caret_blink` 計時器 | `cargo test -p renderer --lib focused_frame_buffers_before_commit_syncs_a_b_a_repaints_and_clears_caret_blink` |
| Browser `FrameTree::focused_frame` 與 `focused_target_for_local_root` 在同行程子 frame、跨行程兄弟與 A-B-A 雙 local root 間精確區分三態與崩潰回退 | `cargo test -p browser --lib focused_frame_tracks_targets_across_a_b_a_and_crashes` |
| Browser `InputRouter` 將 `InputEvent::Key` 依 `focused_local_root()` 路由並追蹤 ack（崩潰回退）、鍵盤捲動冒泡鍵值／修飾鍵驗證與跨行程 `AdvanceFocus` 期間的 ack 扣留／輸入排隊同步 | `cargo test -p browser --lib -- key_events_route_to_focused_local_root_and_fall_back_on_crash key_scroll_bubbling_validation_and_focus_advance_queue_synchronization` |
| `DidFocusFrame`／`FocusRemoteFrame`／`AdvanceFocusIntoRemote`／`DidAdvanceFocus` 安全邊界：偽造與 `local_root` 錯配殺違規子行程（`BadMessageReason::FocusUnknownFrame`）、`SwapLocalToRemote`／`SwapRemoteToLocal` 退休 token 競態寬容、崩潰目標恢復／sad frame 跳過、`DidAdvanceFocus` stale 忽略、進行中 `request_id: None` 拒收與 `MAX_FOCUS_ADVANCE_HOPS = 64` 迴圈保護 | `cargo test -p browser --test it -- site_per_process::oopif_focus_bad_messages_and_retired_token_races site_per_process::oopif_tab_security_hop_limit_and_crashed_skip` |
| 生命週期焦點回退與重新同步：跨行程導覽（`b.test` → `d.test`）、`SwapRemoteToLocal`（`d.test` → `a.test`）、未聚焦兄弟崩潰不干擾、聚焦 OOPIF 崩潰回退父框、移除聚焦 `<iframe>` 回退父框 | `cargo test -p browser --test it site_per_process::oopif_focus_lifecycle_fallbacks_detach_crash_and_navigation` |
| 端對端（in-process 與真實多行程）：點擊父／OOPIF `<input>` 打字、父框 `change`＋`blur`、A-B-A 雙 local root 隔離、OS 視窗焦點切換事件範圍、`mousedown` `preventDefault()` 維持父焦點、`iframe.focus()` 與 CDP `automation_pipe` 點擊輸入 | `cargo test -p shell --test it -- site_per_process::oopif_focus_click_typing_blur_has_focus_prevent_default_and_os_focus site_per_process::oopif_focus_a_b_a_dual_local_root_multi_process site_per_process::oopif_automation_pipe_click_and_type_multi_process` |
| 端對端（in-process 與真實多行程）跨行程 `Tab`／`Shift+Tab` 全鏈路：Omnibox ↔ 正 `tabindex` ↔ 空白 OOPIF 穿透 ↔ `tabindex=-1` OOPIF 跳過 ↔ A-B-A 三層巢狀 ↔ 末尾 OOPIF 穿回 Omnibox ↔ 崩潰 sad frame 跳過，以及 `Tab` 後立刻打字的確定性同步 | `cargo test -p shell --test it -- site_per_process::oopif_tab_traversal_omnibox_nested_empty_tabindex_crashed_and_a_b_a` |
| 端對端（in-process 與真實多行程）三層跨行程鍵盤捲動冒泡（`C → B → A`）：依序捲動外層 `overflow: auto` 容器再捲動父視口、祖先不收 DOM `keydown`、以及 `C` 中 `preventDefault()` 阻斷冒泡 | `cargo test -p shell --test it -- site_per_process::oopif_keyboard_scroll_bubbling_three_level_container_and_prevent_default` |
| 端對端（in-process 與真實多行程）`A → B → A` 同行程雙 local root 視覺（像素）驗證：僅當前聚焦 frame 繪製 active 藍選取與單一 caret，其餘 frame 保留 DOM `Selection` 並繪製 inactive 灰，OS 視窗失焦／Omnibox 聚焦清零 active 與 caret、復焦與導覽離開乾淨收斂 | `cargo test -p shell --test it -- site_per_process::oopif_selection_active_inactive_and_single_caret_across_a_b_a` |
| 情境測試支援 `window site-per-process=on|off` 並於 headless 與真視窗（`--window`）驗證跨站點擊聚焦打字、`PageDown`/`PageUp` 冒泡捲動與 `Tab`/`Shift+Tab` 進出 Omnibox | `cargo test -p shell --lib -- scenario::tests::window_settings windowless::tests::the_browser_window_a_scenario_asks_for`；`python scripts/test.py scenarios oopif-focus-and-tab`；`python scripts/test.py scenarios --window oopif-focus-and-tab pipe` |

## 做過的檢查

全部於 2026-12-01 在 Windows 11 x86-64（`rust-toolchain.toml` 釘住之 Rust toolchain，GPU 為 AMD Radeon RX 7900 XTX Dx12）完成：

- **新增自動化測試（20 項單元／整合／雙模式多行程測試 ＋ 1 份情境測試）**：涵蓋 `dom_api`（2）、`renderer`（2）、`browser`（2 單元＋3 整合）、`shell`（2 單元覆蓋擴充＋10 雙模式多行程整合含像素驗證），以及 `tests/scenarios/oopif-focus-and-tab.txt`（與 `pages/oopif-focus-{parent,child}.html`），同時通過既有 `windowless::tab_goes_between_the_address_field_and_the_page` 與相關焦點／游標情境回歸。
- **Mutation test（總計 57 / 57 全數捕獲，執行後均已確認 `target/mutate/originals/` 清空還原）**：
  - 步驟 1（`rfcs/0148-oopif-focus-and-keyboard/mutants-stage1.toml`）：25 / 25 捕獲（首輪抓出 `focused_frame_three_state_remote_and_elsewhere` 漏測 `set_focused_frame_local` 不得回送 `DidFocusFrame`，補上斷言後全數捕獲）。
  - 步驟 2（`rfcs/0148-oopif-focus-and-keyboard/mutants-stage2.toml`）：27 / 27 捕獲（首輪抓出端對端 Tab 測試漏測「末尾為 OOPIF 時按 Tab 穿過主頁空尾巴回到 Omnibox」，補上禁用 `#a_last` 測試段後全數捕獲）。
  - 步驟 3（`rfcs/0148-oopif-focus-and-keyboard/mutants-stage3.toml`）：5 / 5 捕獲（涵蓋 `scenario.rs`、`windowless.rs` 與 `frame_view.rs` 端對端 `A → B → A` 像素斷言）。
- **實作期間抓到並修復的問題**：
  - WebIDL 呼叫（`el.focus()`、`iframe.focus()`、`window.focus()`）經由 `ScriptFront`／`InfoFront` 執行而非事件派發的 `listeners::Host`；`dom_api` 測試當場抓出遺漏轉送，已補齊 `ScriptFront::{did_focus_frame, focus_remote_frame}` 與 `dom_js::info_front::InfoFront`。
  - 實作階段 2 時將遠端探測改為延遲 blur（避免穿過空／崩潰 OOPIF 產生無謂 `blur`/`focus` 彈跳），並為 `InputEvent::BubbledKeyScroll` 帶入 `source: RemoteFrameToken` 使父端先捲動包覆遠端 `<iframe>` 的 `overflow: auto` 容器再捲動父視口。
- **情境與真視窗確認（2026-12-01，Windows 11）**：
  - `python scripts/test.py scenarios oopif-focus-and-tab caret-inactive frame-input selection focus-ring`：10 / 10 通過（`mac` 與 `other` 兩套快捷鍵皆綠燈）。
  - `python scripts/test.py scenarios --window oopif-focus-and-tab caret-inactive frame-input pipe`：3 / 3 真視窗情境 ＋ `pipe --window` 全數通過。核對 `target/automation-results/oopif-focus-and-tab/{oopif-typed,omnibox-focused,oopif-reverse-tab}.png` 與 `machopo.log`：確認實際啟動兩支獨立 OS renderer 行程（雙雙 exit code 0）、點擊跨站輸入框後呈現綠底與單一 caret、按 `Tab` 進 Omnibox 後頁內零 caret、反向 `Shift+Tab` 進入 OOPIF 補打字呈現黃底與單一 caret。
- **格式、Lint、靜態檢查與最終 Workspace 測試**：
  - `cargo fmt --check`：通過（全數修改與新增檔案皆為純 LF）。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告）。
  - `python scripts/sanity.py`（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：7 項全數通過（495 docs 檢查通過）。
  - `cargo test --workspace -- --test-threads=8`：全 workspace **5,578 passed, 0 failed**（`shell --test it` 831/831 全過；備註：在 Windows 預設 32-thread 滿載跑 `shell --test it` 時，既有的兩項 `< 4 s` 關閉牆鐘時限測試偶因高並發搶 CPU 超時，於 `--test-threads=8` 下穩定 100% 通過）。

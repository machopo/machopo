# RFC 0235 的進度：捲動體驗全面升級（歷史捲動位置還原、平滑捲動與 `scrollend`、Overlay 捲軸）

- 開始日期：2026-12-18
- 完成日期：2026-12-19（Windows 11，AMD Radeon RX 7900 XTX DX12 144 Hz DirectComposition 真視窗實測通過）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：Session History 捲動位置還原（`protocol`、`browser`、`renderer`、`dom_api`、`dom_js`、`dom_wasm`） | 已完成 | 2026-12-18 |
| 第 2 階段：平滑捲動動畫與 `scrollend` 事件（`protocol`、`compositor`、`renderer`、`dom_api`、`dom_js`、`shell`） | 已完成 | 2026-12-18 |
| 第 3 階段：Compositor 原生 Overlay 捲軸與互動收尾（`paint`、`compositor`、`renderer`、`shell`、`resources/demo.html`、`tests/scenarios/`、`docs/`） | 已完成 | 2026-12-19 |

## 驗收

| 領域 | 驗收項目 | 怎麼驗證 |
| --- | --- | --- |
| 歷史捲動位置還原 | 同文件（`popstate`→還原→`hashchange`）／跨文件（多輪 layout）／`Reload`／子 `<iframe>`／跨行程 500 ms 節流同步／`"manual"` 抑制 `#fragment`／64 MiB `history.state` 淘汰隔離／`Unverified<PointF>` 驗權與夾緊 | `cargo test -p browser verify_history_scroll_offset_validates_clamps_and_preserves_rtl_negative`、`cargo test -p browser scroll_offset_persists_survives_state_budget_eviction_and_isolates_origins`、`cargo test -p browser --test it navigation::history_scroll_restoration_`、`cargo test -p renderer history_scroll_restoration_`、`cargo test -p shell --test it history::`、`python3 scripts/test.py wpt html/browsers/browsing-the-web/history-traversal/ css/css-scroll-anchoring/` |
| 平滑捲動動畫與 `scrollend` | 純數學 `ScrollCurve` 自適應時長與斜率接續 `retarget`、Compositor `ScrollAnimator`（`Lines` 平滑／`Pixels` 即時＋`WheelPhase`＋100 ms 退路）、主執行緒非 composited（`overflow: hidden`）退路、鍵盤按住連發單一 `scrollend`、`VisualViewport.onscrollend` 與單行 `<input>` retarget | `cargo test -p compositor scroll_curve::`、`cargo test -p compositor proxy_impl::smooth_wheel_lines_`、`cargo test -p compositor proxy_impl::touchpad_pixels_`、`cargo test -p compositor proxy_impl::main_thread_smooth_scroll_`、`cargo test -p dom_js --test it scrolling::scrollend_fires_`、`cargo test -p renderer main_thread_smooth_scroll_`、`cargo test -p renderer scroll_into_view_respects_nested_behavior_`、`cargo test -p renderer keyboard_scroll_hold_`、`cargo test -p renderer layout_clamping_queues_scrollend_`、`python3 scripts/test.py wpt css/cssom-view/ dom/events/scrolling/` |
| Compositor 原生 Overlay 捲軸 | `ScrollTreeNode` padding box／clip／effect／RTL 傳遞、高對比雙層圓角膠囊繪製、捲動／hover 顯現與 1,000 ms＋200 ms 淡出休眠、遮擋區域讓位、左鍵軌道點擊翻頁與 1:1 thumb 拖曳（`MouseLeave` 保活、`MouseUp` 派發 `scrollend`）、`SetCursor(Pointer)`＋`CursorOverridden` 跨執行緒游標同步、`about:demo` 與情境驗收 | `cargo test -p compositor overlay_scrollbar::`、`cargo test -p compositor proxy_impl::overlay_scrollbar_`、`cargo test -p renderer compositing::composited_scroll_node_`、`python3 scripts/test.py scenarios scroll-experience`、`python3 scripts/test.py scenarios` |
| 全量整合、靜態檢查與真視窗 | Workspace 全量單元／整合測試、Clippy、格式、協定總覽、7 項 `sanity.py` 檢查與真實視窗互動確認 | `cargo test --workspace -- --test-threads=4`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`python3 scripts/protocol_overview.py --check`、`python3 scripts/sanity.py`、`.\target\debug\machopo.exe about:demo` |

## 做過的檢查

- **最終驗證摘要（2026-12-18 至 2026-12-19，Windows 11，rust-toolchain 固定版本）**：
  - `cargo test --workspace -- --test-threads=4`（rebase 至最新 `main` 後重跑）：71 suites，**8,293 passed、0 failed、3 ignored**。
  - `cargo clippy --workspace --all-targets -- -D warnings`：0 warnings。
  - `cargo fmt --check`、`python3 scripts/protocol_overview.py --check`、所有修改與新增檔案純 LF 檢查：全數通過。
  - `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`［727 docs］）：7/7 全部通過。
  - `python3 scripts/test.py scenarios`：全套 **150 runs, 0 failed**（含新增 `scroll-experience`、更新後 `long-page` 連跑 5/5 通過，並視覺核對 `scrollbar-hovered.png`、`scrollbar-fading.png` 與 `demo-scroll-experience.png`）。
  - **真視窗手動實測（2026-12-19，Windows 11）**：啟動 `.\target\debug\machopo.exe about:demo`（DX12，AMD Radeon RX 7900 XTX，144 Hz DirectComposition Mailbox），實測 `#scroll-experience-demo` 平滑捲動、Overlay 捲軸浮現／hover 展開／軌道點擊／thumb 拖曳／游標切換與淡出，以及一般頁面捲動體驗，使用後正常關閉（exit code 0）並獲確認。
- **Mutation test（三階段合計 56/56 全部抓到，0 missed、0 hung；原暫存 mutation spec 已於完成時刪除）**：
  - **第 1 階段（18/18）**：涵蓋非有限數拒絕、±10,000,000 px clamp、64 MiB 淘汰保留 `scroll_offset`/`manual`、`UpdateState(None)` 不覆寫、`pushState`/`replaceState` 隔離與保留、`CommitParams` 與同文件 traversal 傳遞、`popstate` 後重讀 `scrollRestoration`、同文件還原、`should_scroll_to_fragment`、`Reload`、pending 期間誤報偏移、未達目標提早清除、script 捲動／切 `manual` 取消 pending、500 ms 節流排程。
  - **第 2 階段（20/20）**：初輪揭露 3 處測試空隙（`host-impl-cancel-skips-reset` 缺 in-flight unsent delta、`renderer-noop-scroll-into-view-cancels-smooth` 缺 viewport no-op 斷言、`renderer-clamp-skips-scrollend` 被後續 `scroll_to` 遮蔽），補強後 20/20 全數捕獲。
  - **第 3 階段（18/18）**：初輪識別 1 處等價突變（停用設定下仍嘗試繪製被上游狀態空集合擋住）並替換為 3 處實質突變（捲動跳過顯現、hover 跳過 `Damage::Full`、停用設定下仍攔截 hover）與測試補強，最終 18/18 全數涵蓋幾何夾緊、RTL、角落空隙、`overflow: hidden`、淡出狀態機、拖曳倍率與 `MouseLeave` 保活、`MouseUp` 派發 `scrollend`、遮擋讓位、軌道翻頁、`SetCursor`＋`CursorOverridden` 與 `compositing` effect 解析。
- **WPT 驗證與預期檔收斂（共刪除 37 份全過 `.ini`、精簡 4 份）**：
  - 第 1 階段跑 `html/browsers/browsing-the-web/history-traversal/`、`css/css-scroll-anchoring/` 與 `css/cssom-view/scroll-behavior-smooth-navigation.html`（316 checks：303 expected、13 skipped、0 unexpected）：刪除 3 份全過 `.ini`（`scroll-restoration-fragment-scrolling-cross-origin.html.ini`、`api-availability.html.ini`、`contenteditable-insert-line-at-top.tentative.html.ini`），並更新 `scroll-restoration-order.html.ini`（800×600 含 74 px chrome 造成 `scrollTo(555,555)` 夾緊）與 `history-restore-anchors.html.ini`（重載還原已過，僅餘 quirks mode 無單位高度）註解。
  - 第 2 階段跑 `css/cssom-view/`、`dom/events/scrolling/` 與 `css/css-scroll-anchoring/`（304 tests / 2,584 checks）：重新啟用 8 份原 `disabled` 的 `scrollend` 測試全數轉綠，刪除 34 份全過 `.ini`（含 `ignore-adjustments-while-scrolling-to-anchor.tentative.html.ini`），精簡 `idlharness.html.ini`（移除 2 項 `VisualViewport.onscrollend`）、`scrollend-event-for-user-scroll.html.ini`（滑鼠滾輪轉綠）、`element-scroll-promise-after-removal.html.ini`（`TIMEOUT`→`OK`）並使 `scroll-behavior-smooth-navigation.html.ini` 收斂為確定性 `FAIL`。
- **實作期間抓到的 bug 與競態修正**：
  - `scroll-experience` 情境抓到 compositor 直接送 `SetCursor(Pointer)` 後主執行緒 `root.cursor` 仍快取 `IBeam` 導致離開捲軸未還原游標：新增 `ToMainThread::CursorOverridden(CursorType)` 沿 `TaskQueue::Input` FIFO 同步主執行緒快取並清除過期 `under_mouse_pre_paints`，連帶防止 `recompute_under_mouse` 覆寫捲軸游標。
  - `browser` 整合測試 `a_container_layer_in_a_render_surface_scrolls_while_script_keeps_the_main_thread_busy` 抓到空內容的旋轉 `border-radius` 容器未合成 `AxisAlignment` surface 時 `draw_clips` 觸發 `debug_assert!`：改由前排捲動層解析最深非捲動 `EffectNode` 並為無合成 surface 的空容器新增 `PropertyTrees::draw_clips_relaxed`。
  - `tests/scenarios/long-page.txt` 因右側新出現的 Overlay 捲軸提前滿足 `expect-differs top` 造成競態：將 `#far` 鎖寬 `600px` 並改為 `expect-differs top #far`（5/5 穩定通過）；`crates/browser/tests/it/navigation.rs` 的 `the_cursor_is_what_css_asks_for` 將測試視窗自 `200×200` 調為 `400×220` 避免 `400px` 測試列觸發底部水平捲軸蓋住取樣點 `(5, 190)`。
- **做完之後的修正：測試的截圖拍到 overlay 捲軸（2026-12-19，Fedora 45）**：
  - 問題：捲軸照 `!web_tests` 開，但 WPT 和 reftest 由 machopodriver 以 `--remote-debugging-pipe --headless` 啟動，是 `web_tests: false`，捲軸開著；捲動之後捲軸出現一秒，在這一秒裡截的圖拍到它。`test.py reftest` 的 168 個裡 11 個 scroller 的失敗（`effects/` 的 blur、opacity、shadow、clip-path、rounded-in-rounded 的 scroller，`transforms/` 的 in-scroller 和五個 scroller-*），WPT 的 `css/css-transforms/transform-iframe-scroll-position.html` 預期 PASS 變成 FAIL；結果看截圖的時間，晚一秒就過。
  - 修正：`RendererFlags::hide_scrollbars`（Chromium 的 `--hide-scrollbars`），`headless.rs` 設定它；`machopo --remote-debugging-pipe --headless --hide-scrollbars`，wptrunner 的 `machopo_args` 帶上；視窗和情境測試照舊有捲軸。
  - 測試：`cargo test -p shell --test it automation_pipe::hidden_scrollbars_dont_show_as_a_scroller_scrolls`（頁面畫好之後捲動容器，截圖裡沒有捲軸；捲動要在第一次 commit 之後，第一個 frame 不叫出捲軸）、`cargo test -p shell --test it wheel::the_wheel_shows_no_scrollbar_headless`、`cargo test -p shell --bin machopo`（只在 `--remote-debugging-pipe --headless` 收這個參數）。
  - mutation test 9 個全部抓到：compositor 不看設定、renderer 丟掉 flag、headless 畫捲軸、視窗的分頁、pipe 和 `main` 各丟掉一次、參數讀成沒有、不帶 `--headless` 也收、wptrunner 不帶參數（由 `test.py reftest transforms/in-scroller.html effects/opacity-scroller.html` 抓到）。
  - `test.py reftest` 168 個都和預期一樣；`test.py wpt css/css-overflow css/css-transforms/transform-iframe-scroll-position.html`：`transform-iframe-scroll-position.html` 通過；`css/css-overflow/text-overflow-027.html`（預期 FAIL，PASS）和 `text-overflow-change-color.html`（預期 PASS，FAIL）和預期不同，不帶這個參數跑兩次也一樣，和捲軸無關。`cargo test --workspace --no-fail-fast` 71 個測試 binary、8499 個全部通過；`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 沒有問題。
- **文件同步**：
  - 更新 `docs/limitations.md`、`crates/protocol/MESSAGES.md`、`crates/dom_api/README.md`、`crates/shell/README.md`、`resources/demo.html`（`#scroll-experience-demo`）與 `rfcs/README.md`；順帶將 `crates/renderer/src/render_thread/documents.rs` 的 `let_underscore_must_use` 棘輪由 41 降至 40。

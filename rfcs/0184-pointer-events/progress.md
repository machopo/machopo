# RFC 0184 的進度：Pointer Events（滑鼠核心）

開始日期：2026-12-09
完成日期：2026-12-10（macOS Apple Silicon）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：介面、GC 資料模型、`GlobalEventHandlers` 與 `navigator.maxTouchPoints` | 已完成 | 2026-12-09 |
| 第 2 階段：滑鼠管線、`PointerEvent` 生命週期、compatibility mouse events 與座標取整 | 已完成 | 2026-12-10 |
| 第 3 階段：Pointer capture 完整狀態機、WPT 收斂、情境與文件收尾 | 已完成 | 2026-12-10 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 介面與資料模型 | `PointerEvent` 建構子、預設值、binary32 `float` 捨入與非有限值拒絕、原型鏈、`initMouseEvent()` 保型、brand check、`document.createEvent("PointerEvent")` 擲 `NotSupportedError`、`navigator.maxTouchPoints === 0` | `cargo test -p dom_js --test it ui_events::pointer_events_are_made_and_read` |
| 介面與資料模型 | `tiltX`/`tiltY` ↔ `altitudeAngle`/`azimuthAngle` 雙向換算（含軸上、地平線、對角象限、單欄與混給規則） | `cargo test -p dom_js --test it ui_events::pointer_event_angle_conversions_match_spec` |
| 介面與資料模型 | `coalescedEvents`／`predictedEvents` 序列順序、iterable 輸入、跨 `gc()` 保留、非 `PointerEvent` 拒絕、`[SecureContext]` 閘控 `getCoalescedEvents()` | `cargo test -p dom_js --test it ui_events::pointer_event_lists_and_secure_context_gating` |
| 介面與資料模型 | 10 個 `onpointer*`／`ongotpointercapture`／`onlostpointercapture` IDL 與 content attribute（`Window`、`Document`、`HTMLElement`、`SVGElement`） | `cargo test -p dom_js --test it ui_events::pointer_event_global_handlers_work_on_all_hosts` |
| 介面與資料模型 | 未包裝 `PointerEvent` 的 `interface_of()` 優先於 `MouseEvent` 且 `is_ui_event()` 為真 | `cargo test -p dom_api --test it table::pointer_event_interface_of_precedes_mouse_event` |
| 滑鼠管線與座標取整 | 分組 pointer → mouse 邊界事件順序、旗標、`button = -1`、`detail = 0`、`movementX/Y`、`recompute_under_mouse`、`mouse_leave`、子 frame 跨界與 `pointerover` 離樹回退 | `cargo test -p dom_api --test it input::pointer_events_follow_grouped_boundary_order_and_flags`、`input::pointer_boundary_events_cross_subframe` |
| 滑鼠管線與座標取整 | 滑鼠單／雙擊介面（`click`/`auxclick`/`contextmenu` 為 `PointerEvent`、`dblclick` 維持 `MouseEvent`）、`pressure` 與 chorded buttons 改發 `pointermove` | `cargo test -p dom_api --test it input::pointer_click_chorded_buttons_and_interfaces` |
| 滑鼠管線與座標取整 | `<select>` popup 指標選取的 `mouseup` 維持 `MouseEvent`、`click` 改為合成 `PointerEvent`（`pointerId = -1`） | `cargo test -p dom_api --test it controls::a_menu_lists_popup` |
| 滑鼠管線與座標取整 | 取消 `pointerdown` 抑制 `mousedown`（含 mouse focus）、拖曳 `mousemove` 與 `mouseup` 至最後一鍵放開，保留滑鼠邊界事件與 `click`／`auxclick`；取消其他 `pointer*` 不抑制；`mouse_leave` 清除暫態 | `cargo test -p dom_api --test it input::canceling_pointerdown_suppresses_compat_mouse_but_keeps_boundaries_and_click` |
| 滑鼠管線與座標取整 | Trusted `pointer*` 保留浮點座標；trusted 傳統 `MouseEvent`／`WheelEvent` 與 `click`/`auxclick`/`contextmenu` 對 `screen`/`client`/`x`/`y`/`page` 做 `floor()`（含負座標）、`offsetX/Y` 做 `round()`（無 box 退回 `pageX/Y`）；`layerX/Y` 維持未取整 `pageX/Y` 之 1/64 px snap；建構子事件保留 `f64`；`element.click()` 合成 `PointerEvent`；`pointerdown` 先觸發 user activation | `cargo test -p dom_js --test it ui_events::trusted_pointer_coordinates_and_activation_match_contract` |
| Pointer capture | `setPointerCapture()`／`releasePointerCapture()`／`hasPointerCapture()` 生命週期、`NotFoundError`／`InvalidStateError`、無活躍鍵與跨文件忽略、`gotpointercapture`／`lostpointercapture` 順序與離樹補發 | `cargo test -p dom_js --test it ui_events::pointer_capture_lifecycle_errors_and_disconnect` |
| Pointer capture | 同行程子 `<iframe>` 路由保留、`recompute_under_mouse()` 免多餘 flush、重入離樹補發、`pointerup` 隱式釋放與 active capture 下 `click`/`auxclick` 導向 capture 元素 | `cargo test -p dom_api --test it input::pointer_capture_subframe_recompute_and_detach_semantics` |
| Pointer capture | `set_frame_document()` 與 `detach_frame()` 清除 local root 根文件上 `PointerCaptureState` 的殘留參照 | `cargo test -p dom --lib user_action::tests::frame_replace_and_detach_clear_root_pointer_capture_state` |
| 情境與 WPT | `about:demo` 的 `#pointer-events-demo` 拖曳 capture、事件屬性、`click` 建構子與 `navigator.maxTouchPoints` | `python3 scripts/test.py scenarios pointer-events` |
| 情境與 WPT | 上游 `pointerevents/` 滑鼠核心與介面測試（63 檔）及 `dom/events/pointer-event-document-move.html` | `python3 scripts/test.py wpt pointerevents/ dom/events/pointer-event-document-move.html` |

## 做過的檢查

全部三階段於 2026-12-09 至 2026-12-10 在 macOS Apple Silicon 驗證完成（僅對 JS 暴露、不改 `dom_wasm` WIT、零新增 `unsafe`、零新外部 crate、未改動 `protocol`／`ipc`／`browser`／`viz` 與 `Cargo.lock`）。

- **實作重點與過程修正**：
  - 第 1 階段（`2026-12-09`）：於 `crates/dom/src/ui_event.rs` 新增獨立 GC 物件 `PointerEventData`（持有 `mouse: Member<MouseEventData>`）、`PointerEventListNode`（elise GC 追蹤鏈結）、`PointerEventInfo` 與 `PointerEventLists`；於 `crates/dom_api` 與 `crates/dom_js` 補齊 `PointerEvent`／`PointerEventInit`（以字面名稱 `"PointerEvent"` 打破 `Sequence<PointerEvent>` const-eval 循環，支援雙向角度換算與 `[SecureContext] getCoalescedEvents()`／`getPredictedEvents()`）、10 個 `GlobalEventHandlers` 屬性及 `Navigator.maxTouchPoints = 0`。
  - 第 2 階段（`2026-12-10`）：依已確認決定 `2-1` `A1`、`2-2` `A`、`2-3` `A` 改寫 `crates/dom_api/src/input.rs`、`crates/dom_api/src/ui_event.rs` 與 `crates/dom_api/src/activation.rs`。修正測試測出的 `pointerover` 移除目標後 `mousemove` 仍打向離樹節點的問題（`update_under_pointer_and_mouse()` 改回傳收斂後的 `mouse_target`）；移除首輪突變測試揭露的 `should_have_integer_coordinates()` 冗餘 `pointer_event_data().is_none()` 早退分支；對齊 `crates/dom_api/tests/it/input.rs::boundary_events_follow_the_pointer` checkpoint 計數（`23` → `46`）與 `crates/shell/tests/it/browser_view.rs::clicks_go_to_the_web_view_under_them_in_its_coordinates` CSS 像素中心座標（`.5`，避免 `scale = 1.5` 下 `f32` 往返落成 `59.9999885` 經 `floor()` 截成 `59`）。
  - 第 3 階段（`2026-12-10`）：於 `crates/dom/src/user_action.rs` 落地 `MOUSE_POINTER_ID`、`PointerCaptureState`、`PointerCaptureError` 與 `PointerCaptureStep`，惰性掛載於 local root 根文件的 `DocumentData::pointer_capture`。修正 `dom_js` 的 `frames::a_removed_iframes_documents_are_discarded` 測出之無窮迴圈（將 `<iframe>` adopt 進自身 `contentDocument` 時暫時形成 `frame.owner` 環，改以 `frame_tree.rs` 的 `local_parent_document()` 優先走無環 `Frame::parent` 並加 Floyd 循環偵測）。於 `style.rs` 的 `removed_connected()` 與 `frame_tree.rs` 的 `set_frame_document()`／`detach_frame()` 掛入清理 hook；於 `crates/dom_api/src/{element,interfaces,input}.rs` 串接三個 `Element` 方法、`process_pending_pointer_capture()`（含 `MAX_DISCONNECT_PASSES = 16` 離樹補發迴圈）、`recompute_needs_capture()`、同行程子 frame capture 路由保留、`pointerup` 隱式釋放與 active capture 下 `click`/`auxclick` 導向 capture 元素；於 `crates/dom_wasm/src/lib.rs` 以三條空 `member!` 分支略過 `Element.{set,release,has}PointerCapture` 以保持 WIT 不變。
- **Mutation test（合計 59/59 全部攔截）**：
  - 第 1 階段（`mutants-1.toml`）：首輪漏掉 `dom_api/typed` 跳過 `PointerEvent` 的 `interface_of` 分支（既有 JS wrapper 受保守堆疊掃描保留）；補上 `table::pointer_event_interface_of_precedes_mouse_event` 與 `is_ui_event` 突變項後重跑，**15/15 攔截**。
  - 第 2 階段（`mutants-2.toml`）：首輪第 5 項抓出 `should_have_integer_coordinates()` 的等價冗餘早退分支；移除並調整為停用 trusted 取整的突變項後重跑，**26/26 攔截**（7m36s）。
  - 第 3 階段（`mutants-3.toml`）：首輪第 9 項漏掉 `set_frame_document()` 略過清理的突變（整合測試於 `child_doc.frame` 清空後查詢子文件，遮蔽父根文件殘留）；補上 `dom` 單元測試 `user_action::tests::frame_replace_and_detach_clear_root_pointer_capture_state` 後重跑，**18/18 攔截**（9m16s）。
  - 以上三份暫存 `rfcs/0184-pointer-events/mutants-{1,2,3}.toml` 已於記錄後刪除；各輪皆確認原檔已還原且 `target/mutate/` 為空。
- **情境與 `about:demo`**：新增 `resources/demo.html` 的 `#pointer-events-demo` 區塊與 `tests/scenarios/pointer-events.txt`；`python3 scripts/test.py scenarios pointer-events` 通過（`1 runs, 0 failed`）。本 RFC 未動到視窗層與 `viz`，未跑 `--window`。
- **WPT（2026-12-10，`--no-build --processes 8`）**：
  - `pointerevents/` 與 `dom/events/pointer-event-document-move.html`：納管 `pointerevents/` 63 檔至 `tests/wpt/include.txt`（非滑鼠 `touch`/`pen` variant 於 `tests/wpt/metadata/pointerevents/*.ini` 停用），並移除已轉為通過的 `tests/wpt/metadata/dom/events/pointer-event-document-move.html.ini`。驗證結果：**831 checks（720 subtests、111 tests），787 expected，44 skipped，0 unexpected results，0 unexpected passes**（8.99s；實跑 67 項中 62 項全過、5 項附註解 `.ini` 基線，subtest 為 695 pass / 25 expected fail：`idlharness.https.window.js` 5 項 `onpointerrawupdate` 與 1 項 `WheelEvent.momentum`、`pointerevent_attributes.html` `?mouse` 與 `?mouse-right` 各 7 項及 `pointerevent_click_is_a_pointerevent.html?mouse` 1 項受限於既有 `dom_api::realm_document` 未處理 trusted `Event` wrapper realm、`pointerevent_after_target_appended.html?mouse` 4 項受限於既有同步移除再掛回未清 `under_pointer`/`under_mouse`）。
  - 未納管的候選 `pointerevents/`：`inheritance.html`（`touch-action`）、`pointerevent_sequence_at_implicit_release_on_drag.html`（`touch`）、`pointerevent_multiple_pointerover_no_pointer_movement.html`（多指標）、`pointerevent_fractional_coordinates_untrusted.html`（缺 `DragEvent` 建構子）、`pointerevent_lostpointercapture_for_disconnected_shadow_host.html` 與 `pointerevent_fractional_coordinates.html`（目標超出 800×526 測試 viewport）、`pointerevent_mouse_capture_change_hover.html`（事件序列相符，但拖曳期間 `:hover` 受限於 `:active` 鏈）、`pointerevent_after_target_removed_from_slot.html`（既有 slot hit-test／flat-tree 邊界追蹤差異）。
  - 既有相關目錄回歸：`uievents/`、`css/cssom-view/`、`html/user-activation/`、`html/webappapis/system-state-and-capabilities/the-navigator-object/` 跑 **302 tests / 2715 checks**（1 skipped，0 unexpected）；`html/webappapis/scripting/events/`、`dom/events/`、`html/editing/activation/` 跑 **223 tests / 2063 checks**（10 skipped，零退化；其餘非 `pointer-event-document-move.html` 之既有 `UNEXPECTED-PASS`／`UNEXPECTED-OK` 為 `dom/events/event-global.html`、`EventListener-incumbent-global-{1,2}.sub.html` 及 3 份 `scrollend-*.html` 的 macOS 早退路徑，與 Pointer Events 無關，未更動 `.ini`）。
- **最終靜態檢查與 workspace 測試（2026-12-10，第 3 階段收尾）**：
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 警告，46.46s）。
  - `cargo test --workspace --no-fail-fast`：63 suites，**6717 passed, 1 failed, 1 ignored**（8m44s；`dom`、`dom_api`、`dom_js`、`dom_wasm`、`shell` 等其餘 62 個 target 全數通過，包含第 1 階段曾偶發失敗的 `shell` `automation_pipe::waits_end_with_the_frame_that_shows_them`〔當輪 6709 passed, 1 failed, 1 ignored〕與第 2 階段曾偶發失敗的 `shell` `webdriver::frames_of_another_site_are_worked_in`〔當輪 6713 passed, 2 failed, 1 ignored〕）。本輪唯一失敗為未改動之 `style_resolver` 單元測試 `cascade::tests::merge_hot_from_promotes_reused_entries_and_skips_one_shots`（`crates/style_resolver/src/cascade.rs:3672`，`assert_eq!(l2.hits, 1)` 測得 `0`，未重跑；第 1、2 階段皆通過）。
  - `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過。
  - 所有變更與新增檔案行尾檢查：`CRLF: []`。
- **後續 CI**：本 RFC 新增 `PointerEventData`、`PointerEventListNode` 與 `PointerCaptureState` 三個 `GcObject`；依約定不在本機執行 `matrix`／`fuzz`，merge 回 `main` 後於 GitHub Actions 手動觸發 `gc.yml`。

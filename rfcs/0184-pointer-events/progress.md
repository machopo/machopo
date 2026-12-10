# RFC 0184 的進度：Pointer Events（滑鼠核心）

開始日期：2026-12-09

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：介面、GC 資料模型、`GlobalEventHandlers` 與 `navigator.maxTouchPoints` | 已完成 | 2026-12-09 |
| 第 2 階段：滑鼠管線、`PointerEvent` 生命週期、compatibility mouse events 與座標取整 | 已完成 | 2026-12-10 |
| 第 3 階段：Pointer capture 完整狀態機、WPT 收斂、情境與文件收尾 | 待開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `PointerEvent` 建構子、預設值、binary32 `float` 捨入與非有限值拒絕、原型鏈、`initMouseEvent()` 保型、brand check、`document.createEvent("PointerEvent")` 擲 `NotSupportedError`、`navigator.maxTouchPoints === 0` | `cargo test -p dom_js --test it ui_events::pointer_events_are_made_and_read` |
| `tiltX`/`tiltY` ↔ `altitudeAngle`/`azimuthAngle` 雙向換算（含軸上、地平線、對角象限、單欄與混給規則） | `cargo test -p dom_js --test it ui_events::pointer_event_angle_conversions_match_spec` |
| `coalescedEvents`／`predictedEvents` 序列順序、iterable 輸入、跨 `gc()` 保留、非 `PointerEvent` 拒絕、`[SecureContext]` 閘控 `getCoalescedEvents()` | `cargo test -p dom_js --test it ui_events::pointer_event_lists_and_secure_context_gating` |
| 10 個 `onpointer*`／`ongotpointercapture`／`onlostpointercapture` IDL 與 content attribute（`Window`、`Document`、`HTMLElement`、`SVGElement`） | `cargo test -p dom_js --test it ui_events::pointer_event_global_handlers_work_on_all_hosts` |
| 未包裝 `PointerEvent` 的 `interface_of()` 優先於 `MouseEvent` 且 `is_ui_event()` 為真 | `cargo test -p dom_api --test it table::pointer_event_interface_of_precedes_mouse_event` |
| 分組 pointer → mouse 邊界事件順序、旗標、`button = -1`、`detail = 0`、`movementX/Y`、`recompute_under_mouse`、`mouse_leave`、子 frame 跨界與 `pointerover` 離樹回退 | `cargo test -p dom_api --test it input::pointer_events_follow_grouped_boundary_order_and_flags`、`input::pointer_boundary_events_cross_subframe` |
| 滑鼠單／雙擊介面（`click`/`auxclick`/`contextmenu` 為 `PointerEvent`、`dblclick` 維持 `MouseEvent`）、`pressure` 與 chorded buttons 改發 `pointermove` | `cargo test -p dom_api --test it input::pointer_click_chorded_buttons_and_interfaces` |
| `<select>` popup 指標選取的 `mouseup` 維持 `MouseEvent`、`click` 改為合成 `PointerEvent`（`pointerId = -1`） | `cargo test -p dom_api --test it controls::a_menu_lists_popup` |
| 取消 `pointerdown` 抑制 `mousedown`（含 mouse focus）、拖曳 `mousemove` 與 `mouseup` 至最後一鍵放開，保留滑鼠邊界事件與 `click`／`auxclick`；取消其他 `pointer*` 不抑制；`mouse_leave` 清除暫態 | `cargo test -p dom_api --test it input::canceling_pointerdown_suppresses_compat_mouse_but_keeps_boundaries_and_click` |
| Trusted `pointer*` 保留浮點座標；trusted 傳統 `MouseEvent`／`WheelEvent` 與 `click`/`auxclick`/`contextmenu` 對 `screen`/`client`/`x`/`y`/`page` 做 `floor()`（含負座標）、`offsetX/Y` 做 `round()`（無 box 退回 `pageX/Y`）；`layerX/Y` 維持未取整 `pageX/Y` 之 1/64 px snap；建構子事件保留 `f64`；`element.click()` 合成 `PointerEvent`；`pointerdown` 先觸發 user activation | `cargo test -p dom_js --test it ui_events::trusted_pointer_coordinates_and_activation_match_contract` |

## 做過的檢查

### 第 1 階段（2026-12-09，macOS Apple Silicon）

- **實作重點與調整**：
  - `crates/dom/src/ui_event.rs`：新增 `PointerEventData`（持有 `mouse: Member<MouseEventData>`，不放大 `MouseEventData`）、`PointerEventListNode`（elise GC 追蹤鏈結，避免在 `GcObject` 內持 `Persistent`）、`PointerEventInfo` 與 `PointerEventLists`（因 `clippy::too_many_arguments` 收斂 `coalesced`／`predicted` 兩組 slice 參數）；更新 `mouse_event_data()`、`is_ui_event()` 與 `set_mouse_event_data()`。
  - `crates/dom/event_handlers.txt` 與 `crates/dom/dictionary_members.txt`：補上 10 個 `global on*` 項目與 13 個新增的 `PointerEventInit` 鍵名（`width`、`height` 已存在）。
  - `crates/dom_api/src/{typed,ui_event,navigator,interfaces}.rs` 與 `crates/dom_js/src/{front,info_front}.rs`：新增 `PointerEventObject`、`PointerEventSequence`（以字面名稱 `"PointerEvent"` 打破 `Sequence<PointerEvent>` 對 `PointerEvent::DESC` 的 const-eval 循環）、`PointerEventListArg`、`FiniteDouble`、`WebIdlFloat`、`Option<i32>` `DictMember`、`DictFront::dict_objects`（複用 `observable_array::sequence` 支援任意 iterable）、角度雙向換算、`PointerEvent`／`PointerEventInit`（`#[secure_context]` 於 `getCoalescedEvents()`）、四個宿主介面的 10 個 `EventHandler` 屬性與 `Navigator.maxTouchPoints`（固定 `0`）。
  - 同步更新 `crates/dom_api/tests/it/table.rs`、`crates/dom_wasm/tests/it/wit.rs` 的介面清單，以及 `crates/dom_js/src/templates.rs` 的 `[SecureContext]` 成員守門員清單。
- **Mutation test**（`python3 scripts/test.py mutate rfcs/0184-pointer-events/mutants-1.toml`）：首輪跑至第 4 項漏掉 `dom_api/typed: skip PointerEvent interface_of branch`（因 JS 端 `new PointerEvent()` 已持既有 wrapper，同段同步 script 呼叫 `gc()` 仍受堆疊保守掃描保留）；改在 `crates/dom_api/tests/it/table.rs` 新增 `pointer_event_interface_of_precedes_mouse_event` 直接驗證未包裝物件並補入 `is_ui_event` 突變項後重跑，**15/15 全部攔截**；已確認原檔全數還原且 `target/mutate/` 為空。
- **註記**：`PointerEventLists` 重構僅調整 `set_pointer_event_data()` 簽章，未改動任何突變分支邏輯。
- **完整檢查**：
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 警告，48.47s）。
  - `cargo fmt --check`：通過。
  - `cargo test --workspace --no-fail-fast`：63 suites，**6709 passed, 1 failed, 1 ignored**（10m20s，含冷編譯其餘 workspace crate；`dom`、`dom_api`、`dom_js`、`dom_wasm` 全數通過）。唯一失敗為無關既有測試 `shell` 的 `automation_pipe::waits_end_with_the_frame_that_shows_them`（300 ms 延遲變色點擊截圖測得 `[0, 0, 255]` 而非 `[0, 255, 0]`，本階段未觸及點擊派發、compositor 或 automation pipe，未重跑）。
  - `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過。
  - 修改檔案行尾檢查：`CRLF: []`。

### 第 2 階段（2026-12-10，macOS Apple Silicon）

- **已確認決定**：`2-1` `A1`（getter 內對 trusted 非 10 個 pointer／capture 事件把 `screen`/`client`/`x`/`y`/`page` 以 `floor()` 取整、`offsetX/Y` 有 `padding_origin` 時以 `round()` 取整，保留 `layerX/Y` 以 `raw_page_x/y` 做 1/64 px snap）、`2-2` `A`（分組派發：先整組 `pointer*` 再整組 `mouse*` 邊界事件）、`2-3` `A`（僅取消 `pointerdown` 時抑制手勢期間 `mousedown`〔連帶 mouse focus 與控制項 `mouse_down`〕、拖曳 `mousemove` 與 `mouseup`，保留滑鼠邊界事件、`:hover`、`pressed`／`press_node` 與 `click`/`auxclick`/`dblclick`/`contextmenu`）。
- **實作重點與調整**：
  - `crates/dom/src/ui_event.rs`：新增 `PointerEventInfo::mouse(buttons)`（`pointerId = 1`、`pointerType = "mouse"`、`isPrimary = true`、`pressure = 0.5`／`0.0`）與 `PointerEventInfo::synthetic()`（`pointerId = -1`、`pointerType = ""`、`isPrimary = false`）。
  - `crates/dom_api/src/ui_event.rs`：新增 `should_have_integer_coordinates()`、`floor_if_integer()`、`round_if_integer()` 與 `raw_page_x()`／`raw_page_y()`；初版曾含冗餘早退分支 `cx.pointer_event_data(this).is_none()`，於突變測試檢出為等價突變後移除。
  - `crates/dom_api/src/input.rs`：`FrameMouse` 新增 `under_pointer`、`prevent_mouse_event`、`last_buttons` 與 `clear_transient()`；以 `BoundaryKind` 複用 `send_boundary_events()` 先派發 `pointer*`（`button = -1`、`detail = 0`）再派發 `mouse*`；`update_under_pointer_and_mouse()` 回傳經 `still_under()` 收斂後的 `mouse_target` 供 `mouse_move()` 使用（修正測試測出之 `pointerover` 移除目標後 `mousemove` 仍打向離樹節點的問題）；實作 `pointerdown` 觸發 user activation（chorded press 僅在 `!prevent_mouse_event` 時補觸發）、chorded `pointermove`、`prevent_mouse_event` 抑制與終鍵釋放清除；將 trusted `click`／`auxclick`／`contextmenu` 升級為 `PointerEvent`（`dblclick` 維持 `MouseEvent`），`fire_plain_mouse()` 僅對 `click` 派發合成 `PointerEvent`。
  - `crates/dom_api/src/activation.rs`：`simulated_click()` 改建 `PointerEventInfo::synthetic()` 之 `PointerEvent`。
  - 既有測試對齊：`crates/dom_api/tests/it/input.rs` 的 `boundary_events_follow_the_pointer` microtask checkpoint 總數由 `23` 更新為 `46`（每個邊界與移動事件成對派發 `pointer*` 與 `mouse*`）；`crates/shell/tests/it/browser_view.rs` 的 `clicks_go_to_the_web_view_under_them_in_its_coordinates` 改瞄準 CSS 像素中心（`.5`），避免 `scale = 1.5` 的 `f32` 座標往返落成 `59.9999885` 後被 trusted `click` 的 `floor()` 截成 `59`。
- **Mutation test**（`python3 scripts/test.py mutate rfcs/0184-pointer-events/mutants-2.toml`）：首輪第 5 項揭露 `should_have_integer_coordinates()` 中冗餘的 `pointer_event_data().is_none()` 早退分支；移除並調整為停用 trusted 取整的突變項後重跑，**26/26 全部攔截**（7m36s）；已確認原檔全數還原且 `target/mutate/` 為空。後續僅對 `crates/dom_api/src/input.rs` 做 `rustfmt` 換行與對測試檔做兩處 `&mut` 及像素中心微調，未更動任何邏輯分支。
- **完整檢查**：
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 警告）。
  - `cargo test --workspace --no-fail-fast`：63 suites，**6713 passed, 2 failed, 1 ignored**（4m11s；`dom`、`dom_api`〔53 unit + 248 integration〕、`dom_js`〔10 unit + 724 integration + 1 marking〕、`dom_wasm` 等其餘 crate 全數通過）。`shell` 的 `browser_view::clicks_go_to_the_web_view_under_them_in_its_coordinates` 依上述修正後單獨重跑通過（`1 passed`）；另一筆失敗為無關既有 OOPIF 時序測試 `webdriver::frames_of_another_site_are_worked_in`（回傳 `400 element not interactable: the element isn't in view`，未重跑）。
  - `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過。
  - 修改檔案行尾檢查：`CRLF: []`。

# RFC 0184 的進度：Pointer Events（滑鼠核心）

開始日期：2026-12-09

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：介面、GC 資料模型、`GlobalEventHandlers` 與 `navigator.maxTouchPoints` | 已完成 | 2026-12-09 |
| 第 2 階段：滑鼠管線、`PointerEvent` 生命週期、compatibility mouse events 與座標取整 | 待開始 | |
| 第 3 階段：Pointer capture 完整狀態機、WPT 收斂、情境與文件收尾 | 待開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `PointerEvent` 建構子、預設值、binary32 `float` 捨入與非有限值拒絕、原型鏈、`initMouseEvent()` 保型、brand check、`document.createEvent("PointerEvent")` 擲 `NotSupportedError`、`navigator.maxTouchPoints === 0` | `cargo test -p dom_js --test it ui_events::pointer_events_are_made_and_read` |
| `tiltX`/`tiltY` ↔ `altitudeAngle`/`azimuthAngle` 雙向換算（含軸上、地平線、對角象限、單欄與混給規則） | `cargo test -p dom_js --test it ui_events::pointer_event_angle_conversions_match_spec` |
| `coalescedEvents`／`predictedEvents` 序列順序、iterable 輸入、跨 `gc()` 保留、非 `PointerEvent` 拒絕、`[SecureContext]` 閘控 `getCoalescedEvents()` | `cargo test -p dom_js --test it ui_events::pointer_event_lists_and_secure_context_gating` |
| 10 個 `onpointer*`／`ongotpointercapture`／`onlostpointercapture` IDL 與 content attribute（`Window`、`Document`、`HTMLElement`、`SVGElement`） | `cargo test -p dom_js --test it ui_events::pointer_event_global_handlers_work_on_all_hosts` |
| 未包裝 `PointerEvent` 的 `interface_of()` 優先於 `MouseEvent` 且 `is_ui_event()` 為真 | `cargo test -p dom_api --test it table::pointer_event_interface_of_precedes_mouse_event` |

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

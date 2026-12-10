# RFC 0184：Pointer Events（滑鼠核心）

- 開始日期：2026-12-09
- 狀態：✅ 已完成：2026-12-10
- 細節：無
- 進度：`progress.md`

## 摘要

在 `Window`（僅對 JS 暴露，不擴充 `dom_wasm` WIT）實作 W3C Pointer Events Level 3 的滑鼠核心（決定 `1A`–`5A`）：`PointerEvent` 介面與 `PointerEventInit`（含角度雙向換算、`persistentDeviceId`、`[SecureContext] getCoalescedEvents()` 與 `getPredictedEvents()`）、10 個核心事件型別及其 `GlobalEventHandlers` 屬性、`Element.setPointerCapture()`／`releasePointerCapture()`／`hasPointerCapture()`、完整 pointer capture 狀態機（含釋放與節點移除時補發 `lostpointercapture`）、滑鼠 chorded buttons 與 compatibility mouse events 取消規則、trusted `click`／`auxclick`／`contextmenu` 與合成 `click` 升級為 `PointerEvent`、`pointerdown` 觸發 transient user activation、`Navigator.maxTouchPoints`（固定回傳 `0`），以及 trusted `pointer*` 保留浮點 CSS px、trusted 傳統 `MouseEvent`／`WheelEvent` 與 `click`／`auxclick`／`contextmenu` 取整（`4A`）。全程純 safe Rust、零新增 `unsafe`、零新外部 crate，複用 Browser 既有的跨行程 `mouse_capture` 而不更動 `protocol`、`ipc`、`browser` 或 `viz`，分三個階段落地（`5A`）。

## 動機

現代網頁應用程式與 UI 框架（例如 Google 站台的元件層、Material 與主流拖曳／選單函式庫）普遍直接監聽 `pointerdown`／`pointermove`／`pointerup`、`pointerenter`／`pointerleave` 並依賴 `setPointerCapture()` 追蹤拖曳手勢，或以 `event instanceof PointerEvent` 分流 `click`／`auxclick`／`contextmenu`。

machopo 的現有輸入與事件底座已相當齊備：

- `crates/dom/src/ui_event.rs` 已建立事件子類別 GC 資料物件模式（`MouseEventData` 與指向它的 `WheelEventData`），且 `crates/dom/event_type_names.txt` 已內建全部 10 個 pointer 事件名稱常數。
- `crates/dom_api/src/input.rs` 已實作單頁與同行程子 frame 的 `EventHandler`、`FrameMouse`、`subframe` 按鍵鎖定與 `send_boundary_events()`。
- `crates/dom_api/src/typed.rs` 已提供 `Sequence<I>` 回傳型別、`interface_of()` 分派與 `MouseEvent` 繼承鏈。
- `crates/browser/src/input_router.rs` 的 `mouse_capture` 已在 `MouseDown` 時鎖定目標 local root 直到 `buttons == 0` 釋放（含即時與快取反矩陣），跨網站 `<iframe>` 拖曳時無須新增跨行程協議即可把後續移動與放開穩定送回同一個 local root。

本 RFC 預計解決或縮小 `docs/limitations.md` 中下列條目：

- 「Bindings 和 DOM API」的 `navigator` 條目：補上 `navigator.maxTouchPoints`（桌面無觸控，固定回傳 `0`）。
- 「事件」第 1 條：實作 `PointerEvent`（`CompositionEvent`、`TouchEvent`、`DragEvent` 維持未實作）。
- 「事件」的 `MouseEvent` 座標第 3 子項：trusted 傳統 `MouseEvent`、`WheelEvent` 與 `click`／`auxclick`／`contextmenu` 座標（`clientX`、`pageX`、`offsetX` 等）對齊 Chrome 與 WPT 取整，僅 trusted `pointer*` 事件保留浮點 CSS px（決定 `4A`）。
- 「事件」的 `user activation` 第 1 子項：trusted `pointerdown` 納入觸發來源（`touchend` 維持未實作）。
- 「事件」的滑鼠事件條目：`element.click()` 與鍵盤觸發的合成 `click`（以及 trusted `click`／`auxclick`／`contextmenu`）改為 `PointerEvent`。
- 「事件」的 `Event handler` 條目：`GlobalEventHandlers` 納入 Pointer Events 的 10 個事件屬性（不含 touch 與 `onpointerrawupdate`）。

### 目標

- 對齊 Pointer Events Level 3 的 `PointerEvent` WebIDL 契約（僅 JS，零 `unsafe`，零新外部 crate）。
- 正確派發滑鼠（`pointerId = 1`、`pointerType = "mouse"`、`isPrimary = true`）的 `pointerover`、`pointerenter`、`pointerdown`、`pointermove`、`pointerup`、`pointerout`、`pointerleave`、`gotpointercapture` 與 `lostpointercapture`（`pointercancel` 之事件名、`onpointercancel` 屬性與旗標表一併就位）。
- 完整實作 `setPointerCapture()`、`releasePointerCapture()`、`hasPointerCapture()` 與 `process pending pointer capture`，包含 `buttons` 與同 local root 文件檢查、pending／active 雙槽位、邊界事件同步切換、`pointerup` 後隱式釋放，以及 capture 目標離樹（disconnected）時向原 `ownerDocument` 補發 `lostpointercapture`。
- 正確處理 chorded buttons（已有按鍵按住時其他鍵按下或部分放開改發 `pointermove`，不重複發 `pointerdown`／`pointerup`）、`button = -1`（無按鍵狀態變化事件）、`pressure`（`0.5`／`0.0`），以及取消 `pointerdown` 對 compatibility mouse events（`mousedown`、後續拖曳 `mousemove`、`mouseup`）的抑制。
- 維持 `0181`（paint cull rect）零檔案重疊，並將與 `0182`（IndexedDB 核心）的交集壓在宣告表與名稱清單的獨立新增行。

### 不在範圍內

- **觸控（`touch`）與手寫筆（`pen`）平台輸入與 `TouchEvent`**：含 `crates/protocol/src/input.rs`、`crates/driver/src/actions.rs` 與視窗層多指管線；`navigator.maxTouchPoints` 固定回傳 `0`。
- **滑鼠 `X1`／`X2` 側鍵（`button = 3` / `4`）**：目前 `crates/protocol/src/input.rs` 的 `MouseButton` 僅傳遞左、中、右三鍵。
- **`pointerrawupdate` 事件與 `onpointerrawupdate`**：高頻未合併輸入管線不在本次範圍。
- **CSS `touch-action` 屬性與 compositor 手勢裁決**：目前無觸控捲動／縮放手勢。
- **平台端 `MouseMove` 歷史樣本收集與預測**：`getCoalescedEvents()` 與 `getPredictedEvents()` 支援 `new PointerEvent(type, { coalescedEvents, predictedEvents })` 傳入的序列與 trusted `pointermove` 的空／單一元素契約（依規範對齊），不從作業系統補採樣。
- **主動觸發系統級 `pointercancel`**：滑鼠在桌面模式下無手勢被捲動接管的路徑，本次保留 `pointercancel` 事件定義與 handler，不新增視窗中斷轉換。
- **非 pointer 的 `MouseEvent` 座標轉換缺口**：`offsetX`／`layerX` 對 transform、捲動容器與 inline 盒子的既有差異（`docs/limitations.md`「事件」）留待獨立修正。
- **`dom_wasm` 的 WIT 擴充**：維持僅對 JS 暴露。

## 設計概要

完成後，網頁腳本可直接使用標準 Pointer Events API：

- **建構與偵測**：`window.PointerEvent` 繼承自 `MouseEvent`，`"onpointerdown" in window`（及 `Document`、`HTMLElement`、`SVGElement`）為 `true`，`navigator.maxTouchPoints` 回傳 `0`。`new PointerEvent("pointermove", { tiltX: 30, tiltY: 45 })` 會自動換算 `altitudeAngle` 與 `azimuthAngle`（反之亦然）；`document.createEvent("PointerEvent")` 依規範維持擲 `NotSupportedError`。
- **事件順序（單鍵點擊）**：移入目標時派發 `pointerover` → `pointerenter` → `mouseover` → `mouseenter`；按下滑鼠時先觸發 transient user activation，再依序派發 `pointerdown`（若未取消才發 `mousedown` 與既有 focus／表單控制項處理）；移動時派發 `pointermove`（若 `pointerdown` 未被取消才發 `mousemove`）；放開最後一顆鍵時派發 `pointerup`（`lostpointercapture` 依隱式釋放規則緊隨其後），若 `pointerdown` 未被取消則發 `mouseup`，最後依共同祖先派發 `click`／`auxclick`（為 `PointerEvent`）、必要時發 `dblclick`（維持 `MouseEvent`）。`contextmenu` 亦為 `PointerEvent`。
- **Chorded buttons**：按住左鍵期間再按右鍵，只會派發 `pointermove`（`button = 2`、`buttons = 3`、`pressure = 0.5`）而非第二個 `pointerdown`，既有 `mousedown` 照常派發；先放右鍵時同理只派發 `pointermove`（`button = 2`、`buttons = 1`），待左鍵也放開（`buttons = 0`）才派發 `pointerup`（`button = 0`、`buttons = 0`、`pressure = 0.0`）。
- **Pointer capture**：在 `pointerdown`（或任何 `buttons != 0` 的 listener）中呼叫 `el.setPointerCapture(e.pointerId)`，`el.hasPointerCapture(e.pointerId)` 立即回傳 `true`；下一則 pointer event 派發前（或 `pointerup` 隱式釋放時），引擎執行 pending capture 切換，更新指標邊界事件並派發 `gotpointercapture`／`lostpointercapture`。若 `el` 在持有 capture 期間被移出文件，pending 狀態立即清除，並在下次處理 capture 時於原 `ownerDocument` 派發 `lostpointercapture`。
- **合成點擊**：`element.click()`、鍵盤 Enter／Space 與 `<select>` popup 補發的 `click` 皆改為 `PointerEvent`，帶 `pointerId = -1`、`pointerType = ""`、`width = 1`、`height = 1`、`pressure = 0`、`isPrimary = false`。

## 詳細設計

以下依據已確認決定 `1A`–`5A` 撰寫。

### 1. 事件資料與名稱（`crates/dom`）

- **GC 資料物件（`crates/dom/src/ui_event.rs`，仿照 `WheelEventData`）**：
  - 新增 `#[derive(GcObject)] pub struct PointerEventData`，持有：
    - `mouse: Member<MouseEventData>`
    - 純數值 `Cell` 欄位：`pointer_id: i32`、`width: f64`、`height: f64`、`pressure: f32`、`tangential_pressure: f32`、`tilt_x: i32`、`tilt_y: i32`、`twist: i32`、`altitude_angle: f64`、`azimuth_angle: f64`、`persistent_device_id: i32`、`is_primary: bool`。
    - `pointer_type: LocalExternal<DomString>`。
    - `coalesced: Member<PointerEventList>` 與 `predicted: Member<PointerEventList>`（惰性分配；僅在非空時建立由 elise 追蹤的單向或切片 GC 節點，避免在 `GcObject` 內存放 `Persistent<Event>` 帶來循環參照風險）。
  - 新增純值傳輸結構 `PointerEventInfo`（含 `Default` 對應 WebIDL 預設值，`mouse()` 對應 `pointerId = 1`、`pointerType = "mouse"`、`isPrimary = true`，以及 `synthetic()` 對應 `pointerId = -1`、`pointerType = ""`、`isPrimary = false`）。
  - `Cx::mouse_event_data()` 在檢查 `WheelEventData` 之後增加 `PointerEventData` 分支；`Cx::is_ui_event()` 一併納入；`Cx::set_mouse_event_data()` 若目標為 `PointerEventData` 僅置換其 `mouse` 欄位，確保 `initMouseEvent()` 後物件維持 `PointerEvent` 身分。
  - 一般 `Event` 與 `MouseEventData` 尺寸完全不變。
- **固定名稱與事件 handler 清單**：
  - `crates/dom/event_type_names.txt` 已收錄 `pointerover`、`pointerenter`、`pointerdown`、`pointermove`、`pointerup`、`pointercancel`、`pointerout`、`pointerleave`、`gotpointercapture` 與 `lostpointercapture`，直接重用 `dom::names::event::*`。
  - `crates/dom/event_handlers.txt` 新增上述 10 筆 `global on<type> <type>`。
  - `crates/dom/dictionary_members.txt` 補上 `PointerEventInit` 的 15 個專屬鍵名（`pointerId`、`width`、`height`、`pressure`、`tangentialPressure`、`tiltX`、`tiltY`、`twist`、`altitudeAngle`、`azimuthAngle`、`pointerType`、`isPrimary`、`coalescedEvents`、`predictedEvents`、`persistentDeviceId`，依實際是否已有同名鍵去重加入）。

### 2. WebIDL 介面、角度換算與座標精度（`crates/dom_api`）

- **`crates/dom_api/src/interfaces.rs` 與 `crates/dom_api/src/typed.rs`**：
  - 新增 `PointerEventObject`；`interface_of()` 中 `cx.pointer_event_data(event).is_some()` 必須置於 `cx.mouse_event_data(event).is_some()` 之前（與 `WheelEvent` 相同）。
  - 宣告 `interface PointerEvent : MouseEvent [type = PointerEventObject]`（具建構子、唯讀屬性、`[SecureContext] method getCoalescedEvents() -> Sequence<PointerEvent>` 與 `method getPredictedEvents() -> Sequence<PointerEvent>`）與 `dictionary PointerEventInit`（展開 `MouseEventInit` 欄位後接專屬欄位；`tiltX`、`tiltY`、`altitudeAngle`、`azimuthAngle` 採 `Option<...>` 以區分「未指定」與「顯式給 `0`」）。
  - 若 `interfaces.rs` 尚無「`PointerEvent` 物件序列作為 dictionary 成員」的解碼型別，在 `crates/dom_api/src/typed.rs` 補最小輔助型別以在 operation 前驗證陣列元素皆為 `PointerEvent`（非 `PointerEvent` 擲 `TypeError`）。
  - 在 `Window`、`Document`、`HTMLElement` 與 `SVGElement` 各自補上 10 個 `on*` `EventHandler` 屬性，複用既有 `handlers::*` 泛型存取子。
  - 在 `Element` 新增 `setPointerCapture(pointerId: i32)`、`releasePointerCapture(pointerId: i32)` 與 `hasPointerCapture(pointerId: i32) -> bool`。
  - 在 `Navigator` 新增 `attribute maxTouchPoints: i32`（實作於 `crates/dom_api/src/navigator.rs`，固定回傳 `0`）。
  - `crates/dom_api/src/document.rs` 的 `createEvent()` 不新增 `"pointerevent"` 分支，維持擲 `NotSupportedError`。
- **角度換算（Pointer Events Level 3 §4.1）**：
  - 若 `tiltX` 或 `tiltY` 有任一指定（且 `altitudeAngle` 與 `azimuthAngle` 皆未指定），先補齊另一者為 `0`，套用規範公式換算 `altitudeAngle`（弧度，值域 `[0, π / 2]`）與 `azimuthAngle`（弧度，值域 `[0, 2π)`）。
  - 否則若 `altitudeAngle` 或 `azimuthAngle` 有任一指定，補齊預設值（`altitudeAngle = π / 2`、`azimuthAngle = 0.0`），反向換算並四捨五入至整數 `tiltX`、`tiltY`（值域 `[-90, 90]`）。
  - 若兩組皆指定，各自保留呼叫端給定值（對齊規範與 Blink `PointerEvent::PointerEvent`）；若兩組皆未指定，採 `tiltX = 0`、`tiltY = 0`、`altitudeAngle = π / 2`、`azimuthAngle = 0.0`。
- **Trusted 座標精度（決定 `4A`）**：
  - CSSOM View 雖將座標 WebIDL 型別定為 `double`，但為維持舊網站相容性並對齊 Chrome 與上游 WPT（`pointerevents/pointerevent_fractional_coordinates.html` 明確斷言 `pointer*` 含小數而 `click` 不含小數），trusted `pointer*` 事件保留原始浮點 CSS px，trusted 的傳統 `MouseEvent`、`WheelEvent` 與 `click`／`auxclick`／`contextmenu` 於 `crates/dom_api/src/input.rs`／`crates/dom_api/src/ui_event.rs` 取整（`new MouseEvent(..., { clientX: 1.5 })` 等建構子是否保留 `double` 與捨入方向，於第 2 階段實作前核對 Chrome 行為與既有 WPT 預期）。
- **`fromElement`／`toElement` 與 activation**：
  - `fromElement`／`toElement` 的 `leaves()` 維持僅比對 `mouseout` 與 `mouseleave`，與 Blink `MouseEvent::fromElement()` 一致。
  - `crates/dom_api/src/activation.rs` 的 `is_activation_event()` 透過 `cx.mouse_event_data(event).is_some()` 判斷，`click` 升級為 `PointerEvent` 後無須特判即可沿用全部 activation behavior。
  - `activation::simulated_click()` 與 `input::fire_plain_mouse()` 中的 `click` 改建為 `PointerEventInfo::synthetic()` 的 `PointerEvent`（`fire_plain_mouse()` 的 `mouseup` 維持 `MouseEvent`）。

### 3. 事件旗標表與滑鼠派發整合（`crates/dom_api/src/input.rs`）

各 pointer 事件的 `EventFlags`（`trusted = true`）：

| 事件 | `bubbles` | `cancelable` | `composed` | 無按鍵變化時 `button` |
| --- | --- | --- | --- | --- |
| `pointerover`、`pointerout` | `true` | `true` | `true` | `-1` |
| `pointerenter`、`pointerleave` | `false` | `false` | `false` | `-1` |
| `pointerdown`、`pointerup` | `true` | `true` | `true` | 變化鍵（`0`／`1`／`2`） |
| `pointermove` | `true` | `true` | `true` | `-1`（chorded 鍵變化時為該鍵） |
| `pointercancel`、`gotpointercapture`、`lostpointercapture` | `true` | `false` | `true` | `-1` |
| `click`、`auxclick`、`contextmenu` | `true` | `true` | `true` | 變化鍵（`0`／`1`／`2`） |

`FrameMouse` 新增三個欄位：

- `under_pointer: Vec<NodeRoot>`：獨立於 `under_mouse`，追蹤指標邊界鏈（與 Blink `PointerEventManager::node_under_pointer_` 對應）。
- `prevent_mouse_event: bool`：記錄最近一次 `pointerdown` 是否被取消；於該次手勢最後一顆鍵放開且完成 `mouseup` 抑制判斷後重設為 `false`。
- `last_buttons: u16`：用以判定本次 `Down` 是否為第一顆按鍵（`last_buttons == 0` → `pointerdown`，否則 chorded `pointermove`）與本次 `Up` 是否為最後一顆按鍵（`input.buttons == 0` → `pointerup`，否則 chorded `pointermove`）。

派發要點：

- **一般移動與 `recompute_under_mouse()`**：先處理 pending pointer capture（決定有效 pointer target：若有 `active_capture` 則改導向之，否則用 hit-test `target`）；若有效目標變更，依決定 `2-2` `A` 先整組派發 `pointerout`／`pointerleave`／`pointerover`／`pointerenter`，再更新 `:hover` 與 `under_mouse` 並整組派發 `mouseout`／`mouseleave`／`mouseover`／`mouseenter`（依決定 `2-3` `A` 不受 `pointerdown` 取消抑制）。若 `moves == true`，派發 `pointermove`；若 `!prevent_mouse_event`，再派發 `mousemove` 與既有的 listbox／spin 處理。
- **按下（`mouse_down`）**：先更新 `:active` 與 pointer／mouse 邊界事件。若 `last_buttons == 0`：先呼叫 `notify_activation()`（HTML 規定 `pointerdown` 觸發 transient user activation），更新 local root 的 `active_buttons` 與 `active_document`，派發 `pointerdown`（`button = button.dom()`、`buttons = input.buttons`、`pressure = 0.5`、`detail = 0`），並把 `prevent_mouse_event = !not_canceled`；若 `last_buttons != 0`：更新 `active_buttons`，改派發 chorded `pointermove`（`button = button.dom()`、`buttons = input.buttons`、`pressure = 0.5`、`detail = 0`）。接著僅當 `!prevent_mouse_event` 時派發 `mousedown` 並執行既有 focus 與控制項處理（`self.pressed[button.index()]` 與 `self.press_node` 仍照常記錄，確保 `pointerdown` 取消後 `click`／`auxclick` 仍能正確計算共同祖先）。`contextmenu` 在平台對應時機派發為 `PointerEvent`。
- **放開（`mouse_up`）**：先處理 pending pointer capture，決定有效 `pointer_target`。若 `input.buttons == 0`，派發 `pointerup`（`button = button.dom()`、`buttons = 0`、`pressure = 0.0`、`detail = 0`），隨即清零 `active_buttons`、清除 pending capture 並執行隱式釋放（派發 `lostpointercapture` 並將 `under_pointer` 同步回真實 hit-test 目標）；若 `input.buttons != 0`，更新 `active_buttons` 並改派發 chorded `pointermove`（`button = button.dom()`、`buttons = input.buttons`、`pressure = 0.5`）。接著依 `!prevent_mouse_event` 決定是否派發 `mouseup`（當 `input.buttons == 0` 時在判斷後重設 `prevent_mouse_event = false`）。最後計算 `click`／`auxclick` 目標並派發為 `PointerEvent`（`detail = click_count`；若 `pointerup` 時有活躍 capture 且 `pressed` 存在，直接以該 capture 元素為目標，否則依既有共同祖先規則；Windows 放開時機的 `contextmenu` 亦改導向有效目標），`dblclick` 維持 `MouseEvent`。
- **離開視窗或離開同行程子 frame（`mouse_leave`／`pass_to_subframe`）**：同步清空 `under_pointer` 並派發 `pointerout`／`pointerleave`，再派發既有 `mouseout`／`mouseleave`。若同行程子 frame 中有 `subframe` 鎖定，既有 `steps` 路由已確保事件續送該子 frame 直到 `buttons == 0`。

### 4. Pointer capture 狀態與生命週期（`3A`）

因為 `EventHandler::handle_mouse()` 在呼叫 `dispatch(host, ...)` 執行 JS listener 期間正以 `&mut self` 借出，active pointer 與 capture override 不能存放在 `EventHandler` 內。本設計在 local root 根文件（`cx.pointer_capture_root(document)`；經 `local_parent_document()` 優先走無環的 `Frame::parent` 並於遠端 frame 止步、在無 `Frame` 的測試根文件才退回 `frame.owner` 的文件，外加 Floyd 龜兔循環偵測，避免將 `<iframe>` adopt 進自身 `contentDocument` 時在 `detach_frame()` 清空 `frame.owner` 前形成短暫循環——由 `dom_js` 的 `frames::a_removed_iframes_documents_are_discarded` 測出）的 `DocumentData` 掛載一個惰性 `Member<PointerCaptureState>`（對應 Blink 掛在 local root `EventHandler` 上的 `PointerEventManager`）：

- `active_buttons: Cell<u16>`（非 `0` 代表 `pointerId = 1` 處於 active pointer 且具 active buttons state）
- `mouse_known: Cell<bool>`（曾於此 local root 收到滑鼠事件且尚未 `mouse_leave`，用以區分「已知滑鼠但目前沒按鍵」與「未知 `pointerId`」）
- `active_document: Member<Node>`（`pointerId = 1` 當前所屬文件）
- `pending_target: Member<Node>`（`setPointerCapture` 寫入、`releasePointerCapture` 清除、`hasPointerCapture` 讀取）
- `active_target: Member<Node>`（已派發 `gotpointercapture` 的目前攔截目標）
- `lost_document: Member<Node>`（當 `active_target` 離樹時記下原 `ownerDocument`，供下次 `process_pending_pointer_capture()` 補發 `lostpointercapture`）

驗證與釋放規則（Pointer Events Level 3 §9–§10）：

1. **`setPointerCapture(pointerId)`**：
   - 若 `pointerId != 1` 或 local root 不處於 `mouse_known`（亦即非 active pointer），擲 `NotFoundError`。
   - 若 `this` 未 connected（`!cx.is_connected(this)`），擲 `InvalidStateError`。
   - 若 `this` 的 shadow-including root（即其 `ownerDocument`）不等於 `active_document`，直接返回不擲錯。
   - 若 `active_buttons == 0`（無活躍按鈕狀態），直接返回不擲錯。
   - 設 `pending_target = Some(this)`（若先前已有其他元素，直接覆寫）。
2. **`releasePointerCapture(pointerId)`**：
   - 若 `pointerId != 1` 或非 active pointer，擲 `NotFoundError`。
   - 若 `pending_target` 等於 `this`，設為 `None`。
3. **`hasPointerCapture(pointerId)`**：
   - 僅在 `pointerId == 1` 且 `pending_target` 等於 `this` 時回傳 `true`（不擲錯）。
4. **節點離樹與文件卸載**：
   - 在 `crates/dom/src/style.rs` 的 `removed_connected()` 清除 `CONNECTED` 後呼叫 `pointer_capture_subtree_removed(parent)`（先檢查 local root 根文件是否已有 `PointerCaptureState`，絕大多數無 capture 時僅一次 `Option` 檢查）；若 `pending_target` 不再 connected，清除為 `None`；若 `active_target` 不再 connected，清除 `active_target` 為 `None` 並將 `lost_document` 記為原文件（僅保留首個未派發紀錄）。
   - 在 `crates/dom/src/frame_tree.rs` 的 `set_frame_document()` 與 `detach_frame()` 解除連結前先取得 `pointer_capture_root`，呼叫 `pointer_capture_document_detached_on()` 直接清除該文件的 capture 紀錄。
5. **`process_pending_pointer_capture(info, hit_target)`**：
   - 於每個即將派發的 trusted pointer event 之前執行（`gotpointercapture`、`lostpointercapture`、`click`、`auxclick`、`contextmenu` 除外），並於 `pointerup` 完成後（先設 `pending_target = None`）與 `mouse_leave()` 執行；純 layout 觸發的 `recompute_under_mouse()` 透過 `recompute_needs_capture()` 在 hit target 未變且無待補發 `lost_document` 時略過 flush。
   - 同行程 `EventHandler::mouse()` 在 `cx.has_pointer_capture_in(at)` 為真時保留路由於 `at` 而不下潛至子 `<iframe>`。
   - 若 `active_target != pending_target` 或 `lost_document.is_some()`：
     - 先快照並送出 `lostpointercapture`（目標為原 `active_target`，若已離樹則為 `lost_document`；清掉 `lost_document`）。
     - 若 `pending_target` 仍存在且已離樹，先將其清為 `None`。
     - 將 `active_target` 設為 `pending_target`，並立即用新有效目標（`active_target.or(hit_target)`）更新 `under_pointer` 並派發指標邊界事件（對齊規範在 `lostpointercapture` 與 `gotpointercapture` 之間切換邊界）。
     - 若新 `active_target` 為 `Some(el)`，派發 `gotpointercapture` 至 `el`。
     - 由於 `gotpointercapture` listener 可能同步移除 capture 目標，外層以 `MAX_DISCONNECT_PASSES = 16` 的有界迴圈在 `has_lost_pointer_capture_in()` 為真時立即補發 `lostpointercapture` 至 `lost_document`；在 `gotpointercapture` 內顯式呼叫的 `setPointerCapture()`／`releasePointerCapture()` 則留待下一次 pointer event 前生效，避免無限遞迴。

### 測試

- **單元／整合測試**：
  - `crates/dom_api` 與 `crates/dom_js`：測試 `PointerEvent` 預設值、原型鏈（`instanceof MouseEvent`／`UIEvent`／`Event`）、`initMouseEvent()` 保型、`tiltX`/`tiltY` ↔ `altitudeAngle`/`azimuthAngle` 雙向換算與邊界值、`coalescedEvents`/`predictedEvents` 傳入驗證與 `[SecureContext]` 閘控、`GlobalEventHandlers` 的 10 個 IDL 與 content attribute、`document.createEvent("PointerEvent")` 擲 `NotSupportedError`、`navigator.maxTouchPoints === 0`，以及（決定 `4A`）trusted `pointer*` 與 `MouseEvent`／`click` 的座標精度差異。
  - `crates/dom_api`／`crates/shell`：測試滑鼠完整事件序列、chorded buttons、無鍵變化 `button = -1`、`pressure` 切換、`pointerdown` 取消抑制 `mousedown`/`mousemove`/`mouseup` 而不抑制 `click`、`pointerdown` 觸發 user activation、synthetic `click` 的 `PointerEvent` 欄位、`setPointerCapture`／`releasePointerCapture`／`hasPointerCapture` 錯誤碼與邊界切換、同源子 `<iframe>` 跨文件呼叫行為、`pointerup` 隱式釋放、capture 目標於拖曳中離樹補發 `lostpointercapture` 至原 `ownerDocument`，以及跨站 OOPIF 拖曳（沿用既有 `input_router.rs` 測試路徑）。
- **WPT**：納管上游 `pointerevents/` 中適用滑鼠與 WebIDL 介面的測試至 `tests/wpt/include.txt`（排除 touch／pen、`pointerrawupdate`、`touch-action` 與需手動操作的測試），並核對既有 `css/cssom-view/`、`uievents/` 與 `html/` 測試預期有無受 `click` 升級或座標取整影響。
- **情境與 `about:demo`**：在 `resources/demo.html` 新增英文的 Pointer Events 示範區塊（顯示最近事件型別、`pointerId`、`pointerType`、`button`/`buttons` 與拖曳 capture 狀態），並在 `tests/scenarios/` 補上一份對應的 `pointer-events` 情境測試（不動 `viz` 與視窗繪製層，跑 headless 情境即可）。
- **Mutation test 與靜態檢查**：每個階段完成前以 `python3 scripts/test.py mutate` 覆蓋新增與修改的邏輯分支，並跑 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 與 `python3 scripts/sanity.py`。
- **只能靠後續實作或審查守住的項目**：`pointercancel` 僅有事件結構與 handler，缺乏真實觸控／手勢取消來源；若 `process_pending_pointer_capture` 跨多層 nested shadow DOM 的微細順序有實作落差，以 WPT 驗證並更新 `docs/limitations.md`。

### 分階段

按決定 `5A` 拆為三個階段，每段皆可獨立通過測試與 mutation test：

1. **第 1 階段：介面、GC 資料模型、`GlobalEventHandlers` 與 `navigator.maxTouchPoints`**
   - 落地 `PointerEventData`／`PointerEventInfo`／`PointerEventListNode`／`PointerEventLists`、`crates/dom/event_handlers.txt` 與 `crates/dom/dictionary_members.txt`、`PointerEvent`／`PointerEventInit`（含角度換算與 `[SecureContext] getCoalescedEvents()`／`getPredictedEvents()`）、10 個 `on*` 屬性與 `Navigator.maxTouchPoints`。
2. **第 2 階段：滑鼠管線、`PointerEvent` 生命週期、compatibility mouse events 與座標取整**
   - 改寫 `crates/dom_api/src/input.rs` 派發 `pointer{over,enter,down,move,up,out,leave}`、chorded buttons、`button = -1`、`pressure`、`pointerdown` user activation 與 `prevent_mouse_event` 抑制規則；將 trusted `click`／`auxclick`／`contextmenu` 與 `activation::simulated_click()`／`fire_plain_mouse()` 的 `click` 升級為 `PointerEvent`；落地決定 `4A` 的 trusted 傳統 `MouseEvent`、`WheelEvent` 與 `click`／`auxclick`／`contextmenu` 座標取整（`pointer*` 維持浮點 CSS px）。
3. **第 3 階段：Pointer capture 完整狀態機、WPT 收斂、情境與文件收尾**
   - 落地 `PointerCaptureState`（於 local root 根文件 `DocumentData`）、節點離樹與文件卸載清理、`Element.{set,release,has}PointerCapture`（`crates/dom_wasm/src/lib.rs` 以空分支略過以維持 WIT 不變）與 `process_pending_pointer_capture()`（含 `pointerup` 隱式釋放）；補上 `about:demo` 區塊與情境測試、納管 `pointerevents/` WPT，並更新 `docs/limitations.md`、`crates/dom/README.md` 與 `crates/dom_api/README.md`。

## 缺點

- **滑鼠事件配置量上升**：每次滑鼠移動與按放會額外建立對應的 `PointerEvent`（及其 `PointerEventData` + `MouseEventData` 兩顆 GC 物件）並執行一次事件派發與 microtask checkpoint；這屬於 Pointer Events 規範本身的固有成本，且 `PointerEvent` 僅在使用者輸入時產生，不在 Speedometer 腳本熱路徑（除非測試顯式呼叫 `element.click()`，屆時多一顆小 GC 物件 `PointerEventData`）。
- **既有測試預期需審視**：將 `click` 升級為 `PointerEvent` 仍滿足 `event instanceof MouseEvent`，但若既有測試比對 `event.constructor.name === "MouseEvent"` 或在 `4A` 下比對小數 `MouseEvent.clientX`，須於對應階段同步核對。
- **與 `0182` 的小幅合併點**：`crates/dom_api/src/interfaces.rs`、`crates/dom_api/src/typed.rs` 與 `crates/dom/dictionary_members.txt` 為共用註冊檔，與並行的 `0182`（IndexedDB 核心）可能產生容易機械解決的鄰近行衝突；與 `0181`（paint cull rect）無重疊。
- **暫時僅覆蓋滑鼠**：頁面若以 `window.PointerEvent` 存在就假設支援觸控，仍可透過 `navigator.maxTouchPoints === 0` 與 `@media (pointer: fine)` 正確區分（與桌面無觸控螢幕的 Chrome 一致）。

## 理由和其他做法

- **為什麼不順便把觸控／手寫筆與 `touch-action` 一起做（`1A` vs `1B`）**：machopo 目前從視窗層到 `crates/protocol/src/input.rs` 與 `crates/driver/src/actions.rs` 都只有滑鼠輸入，缺少手勢辨識器；硬加 `touch-action` 會變成無實際手勢效果的空殼，而 `pointerrawupdate` 牽涉獨立高頻派發與 `[SecureContext]` 條件，兩者皆可等真實需求或觸控管線到來時再獨立補齊。
- **為什麼不把 `click` 升級與角度換算砍掉（`1A` vs `1C`）**：現代框架常在 `click` handler 讀 `event.pointerType` 區分滑鼠與鍵盤觸發（如 focus 樣式與選單開啟策略）；角度換算則是數十行純數學函式，一次做齊可避免納管 `pointerevents/` WPT 時留下大量零碎 `.ini` 例外。
- **為什麼 `PointerEventData` 獨立成物件而非併入 `MouseEventData`（`2A` vs `2B`）**：與既有 `WheelEventData` 設計一致，不讓 `MouseEvent` 與 `WheelEvent` 承擔額外欄位膨脹，也直接沿用 elise 的型別標籤分派 `interface_of()`，無須維護額外判別旗標。
- **為什麼 `PointerCaptureState` 掛在 local root 根文件而非每份 `DocumentData` 或 `EventHandler`（`3A` vs `3B`／`3C`）**：`EventHandler` 在 `dispatch()` 期間正被可變借用，若靠 thread-local 回借（`3C`）會製造隱性重入風險；若分散在每份 `DocumentData`（`3B`），跨同源子 `<iframe>` 呼叫 `setPointerCapture(1)` 時難以區分「未知 `pointerId`（擲 `NotFoundError`）」與「已知 active pointer 但 shadow-including root 不符（靜默返回）」。掛在 local root 根文件的 `DocumentData`（`3A`）在同行程多 frame 下語意精確，且在 `A → B → A` OOPIF 場景下兩個同站 `A` local root 亦互不干擾，由 GC 自動管理 `Member<Node>` 生命週期。
- **為什麼不把 `0184` 延後到有全站實測之後**：桌面無觸控 Chrome 的 Pointer Events 契約穩定且獨立，不依賴特定網站的私有行為，也是多數現代互動式網站共同仰賴的標準能力。

## 先例

- **Chromium / Blink**：在每個 local root 的 `EventHandler` 底下維護獨立的 `PointerEventManager`（持有 `node_under_pointer_`、`pointer_capture_target_`、`pending_pointer_capture_target_` 與 `prevent_mouse_event_for_pointer_type_`），`PointerEventFactory` 固定將滑鼠配置為 `kMouseId = 1`；Chrome 亦將 `click`、`auxclick` 與 `contextmenu` 派發為 `PointerEvent`（`dblclick` 維持 `MouseEvent`），桌面無觸控裝置 `navigator.maxTouchPoints` 為 `0`，且僅 `PointerEvent` 保留小數座標、非 `PointerEvent` `MouseEvent` 取整。本設計與之高度對齊，僅省略觸控／手寫筆多指標映射與歷史 coalesced 採樣。
- **Gecko / WebKit**：三家主流引擎均已實作 Pointer Events Level 3 滑鼠核心與 `setPointerCapture()` 延後生效（pending → active）模型，並在 `click`／`auxclick`／`contextmenu` 使用 `PointerEvent`。

## 已決定的事項

2026-12-09：

1. **`1A`（範圍與事件面）**：實作 Pointer Events Level 3 滑鼠核心——`PointerEvent`／`PointerEventInit`（含 `tiltX`/`tiltY` ↔ `altitudeAngle`/`azimuthAngle` 雙向換算、`persistentDeviceId`、`[SecureContext] getCoalescedEvents()` 與 `getPredictedEvents()`）、10 個事件與 `GlobalEventHandlers` 屬性（`Window`/`Document`/`HTMLElement`/`SVGElement`）、`Element.{set,release,has}PointerCapture`、trusted `click`／`auxclick`／`contextmenu` 與合成 `click` 升級為 `PointerEvent`、`pointerdown` 觸發 transient user activation、`Navigator.maxTouchPoints = 0`；僅對 JS 暴露（不擴充 `dom_wasm` WIT）、零新增 `unsafe`、零新外部 crate、不動 `protocol`/`ipc`/`browser`/`viz`。不選 `1B`（無觸控手勢與未合併高頻管線下加入 `touch-action` 與 `pointerrawupdate` 會形成空殼）與 `1C`（不升級 `click` 與省略角度換算會破現代框架對 `click.pointerType` 的依賴並留下零碎 WPT 例外）。
2. **`2A`（`PointerEventData` 資料佈局）**：仿照 `WheelEventData` 新增獨立 `#[derive(GcObject)] pub struct PointerEventData`，持有 `mouse: Member<MouseEventData>` 與惰性 GC 追蹤的 `coalesced`／`predicted` 清單節點（不放 `Persistent<Event>` 防循環參照）；`set_mouse_event_data()` 只置換 `mouse` 以確保 `initMouseEvent()` 後保型。不選 `2B`（直接併入 `MouseEventData` 會膨脹所有 `MouseEvent`／`WheelEvent` 並打破既有慣例）。
3. **`3A`（Active pointer 與 pointer capture 狀態擁有權）**：將 `active_buttons`、`mouse_known`、`active_document`、`pending_target`、`active_target` 與 `lost_document` 收進惰性 GC 物件 `PointerCaptureState`，掛在 local root 根文件（`cx.top_document(document)`）的 `DocumentData`；`under_pointer`、`prevent_mouse_event` 與 `last_buttons` 留在 `dom_api::input::FrameMouse`。不選 `3B`（分散在各 `DocumentData` 難以在跨同源 `<iframe>` 時直接區分 `NotFoundError` 與靜默忽略）與 `3C`（留在 `EventHandler` 配 thread-local 具重入風險）。
4. **`4A`（座標精度）**：雖 CSSOM View 將座標 WebIDL 型別定為 `double`，為對齊 Chrome 與上游 WPT（`pointerevents/pointerevent_fractional_coordinates.html` 斷言 `pointer*` 含小數而 `click` 不含小數），trusted `pointer*` 事件保留浮點 CSS px，trusted 傳統 `MouseEvent`、`WheelEvent` 與 `click`／`auxclick`／`contextmenu` 取整（安排於第 2 階段實作，並於動工前核對建構子是否保留 `double` 與捨入方向）。不選 `4B`（全部維持不取整會保留 `docs/limitations.md` 差異並讓該 WPT 失敗）。
5. **`5A`（分階段方式）**：分 3 個階段落地（第 1 段介面與 GC 資料模型 → 第 2 段滑鼠管線、compatibility mouse events 與 `4A` 座標取整 → 第 3 段 pointer capture 狀態機、WPT、情境與文件收尾）。不選 `5B`（兩階段會讓第 2 段 diff 與突變測試過重）。

2026-12-10：

6. **`2-1` `A1`（trusted 座標取整位置與方向）**：在 `crates/dom_api/src/ui_event.rs` 的 getter 裡，對 `isTrusted == true` 且非 10 個 pointer／capture 事件型別的 `MouseEvent`（含傳統 `MouseEvent`、`WheelEvent` 與 `click`／`auxclick`／`contextmenu`），將 `screenX/Y`、`clientX/Y`（含 `x/y`）、`pageX/Y` 以 `floor()` 取整，`offsetX/Y` 在目標具 `padding_origin` 時以 `round()` 取整（無 box 時沿用 `pageX/Y` 的 `floor()`）；trusted 的 10 個 pointer／capture `PointerEvent` 與 script 建構子事件皆保留完整 `f64`，`layerX/Y` 維持既有以未取整 `pageX/Y` 搭 1/64 px snap 後 `floor()` 轉 `i32` 的行為。對齊 repo 實測的 Chrome 行為且避免 `padding_origin`（`f32`）減法落於 `.9999999` 時被直接截低 1 px。不選 `A`（四組統一 `floor()`，`offsetX/Y` 會與 Chrome 差 1 px）、`B`（統一 `trunc()`）與 `C`（建立時僅對 `client`/`screen` 取整，`pageX/Y` 與 `offsetX/Y` 遇小數捲動或 box 仍會露出小數）。
7. **`2-2` `A`（pointer 與 mouse 邊界事件派發順序）**：採分組派發——先整組送出 `pointerout` → `pointerleave` → `pointerover` → `pointerenter`，再整組送出 `mouseout` → `mouseleave` → `mouseover` → `mouseenter`。對齊 Blink 的 `PointerEventBoundaryEventDispatcher` 與 `MouseEventManager::SetElementUnderMouse` 分離設計、符合 WPT `arePointerEventsBeforeCompatMouseEvents()`，且與第 3 階段 `under_pointer`／`under_mouse` 因 capture 分離時完全相容。不選 `B`（逐事件交錯派發，遇 DOM 異動或 pointer capture 脫鉤時仍得退回兩套路徑）。
8. **`2-3` `A`（取消 `pointerdown` 的影響）**：僅在首鍵按下（`last_buttons == 0`）派發的 `pointerdown` 被 `preventDefault()` 時設 `prevent_mouse_event = true`，於該次手勢最後一顆鍵放開（`input.buttons == 0`）完成 `mouseup` 判斷後重設為 `false`（取消其他 `pointer*` 事件不抑制任何滑鼠事件）。抑制期間略過 `mousedown`（連帶跳過掛在其後的 `focus::mouse_focus` 與表單控制項 `mouse_down`）、按鍵未全放期間的 `mousemove`（含 `list_box::mouse_moved`）與 `mouseup`（含 `list_box::mouse_up`）；不抑制 `:hover` 更新與 `mouseout`／`mouseleave`／`mouseover`／`mouseenter`、`pressed`／`press_node` 紀錄，以及 `click`／`auxclick`／`dblclick`／`contextmenu`。對齊 Blink 與上游 WPT `compat/pointerevent_mouse-pointer-preventdefault.html`。不選 `B`（連滑鼠邊界事件一併抑制，違反該 WPT）與 `C`（取消 `pointerdown` 仍執行 `mouse_focus`，違背 Chrome 與網頁慣例）。

## 待決定

無。

## 之後的可能

- **觸控與手寫筆輸入**：擴充 `crates/protocol/src/input.rs`、視窗層與 `crates/driver/src/actions.rs` 支援 `touch`／`pen` 多指標、`pointerId` 遞增分配、系統級 `pointercancel`、真實 `navigator.maxTouchPoints`，以及 CSS `touch-action` 與 compositor 手勢裁決。
- **高頻與預測樣本**：收集平台未合併指標移動事件以提供真正的 `getCoalescedEvents()`、`getPredictedEvents()` 與 `pointerrawupdate`。
- **滑鼠側鍵**：視瀏覽器歷史導覽與 `protocol` 需求擴充 `MouseButton` 支援 `X1`（`3`）／`X2`（`4`）。
- **使用者文字拖曳選取與 Drag and Drop**：可建立在本 RFC 的滑鼠／pointer 狀態機與 capture 語意之上。
- **Pointer Lock 整合**：未來若實作 `requestPointerLock()`，補上 `onpointerlockchange`／`onpointerlockerror` 與鎖定期間的 capture 拒絕條件。

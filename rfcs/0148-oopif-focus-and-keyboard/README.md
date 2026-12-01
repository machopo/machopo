# RFC 0148：OOPIF 跨行程 Focus、鍵盤路由、Tab 穿梭與選取

- 開始日期：2026-12-01
- 狀態：✅ 已完成：2026-12-01
- 細節：`details.md`
- 進度：`progress.md`

[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖的 **`I2`**（接續已完成的 `F1` [RFC 0142](../0142-oopif-frame-tree/README.md)、`F2` [RFC 0144](../0144-oopif-compositing/README.md) 與 `I1` [RFC 0146](../0146-oopif-hit-test-and-input/README.md)，並與平行軌道 `S1` [RFC 0147](../0147-cross-process-script/README.md) 銜接；以 `--site-per-process` 旗標保護、預設關閉）。

## 摘要

`I1`（[RFC 0146](../0146-oopif-hit-test-and-input/README.md)）已打通跨網站 `<iframe>` 的滑鼠與滾輪輸入分派，但分頁的焦點、鍵盤、Tab 順序焦點導覽與選取／游標歸屬仍全部假設單一 local root：Browser 僅有一個布林 `focused` 並廣播給所有 local root，`InputRouter` 將 `InputEvent::Key` 寫死送往主框架，點擊跨行程 `<iframe>` 不會讓父頁失焦也不會切走鍵盤目標，按 `Tab`／`Shift+Tab` 無法進出遠端 `<iframe>`，在同進程 `A → B → A` 多 local root 下甚至會同時出現兩個 active caret 與兩個 `:focus`。

本份在 `--site-per-process` 下建立完整的跨行程焦點協調與鍵盤輸入管線：在 Browser `FrameTree` 維護全樹唯一權威的 `focused_frame`，分離「分頁系統焦點（`page_focused`）」與「聚焦節點（`focused_frame`）」並在 renderer 以三態（`Local`／`Remote`／`Elsewhere`）表達；由 `InputRouter` 依 `focused_frame` 所在 local root 路由 `InputEvent::Key`；以按需交棒協定支援跨行程 `Tab`／`Shift+Tab` 進出遠端 `<iframe>`（含空 OOPIF 穿透、崩潰略過、迴圈上限與自動化 `input_in_flight` 同步）以及未消耗鍵盤捲動向上冒泡；並讓 active/inactive 選取高光與單一 caret 閃爍嚴格跟隨 `focused_frame`。

## 動機

現況盤點（2026-12-01，`main` `64beaf56`；逐檔盤點與陷阱見 `details.md` 的「現況盤點與關鍵盲點」）：

- **已有可直接複用的地基**：
  - `dom_api::focus`（`crates/dom_api/src/focus.rs`）已完整實作同行程跨 frame 的 `change_focused_frame`、`document.hasFocus()`、`document.activeElement`（指向祖先 `<iframe>`）、`editing::commit`（blur 前送 `change`）、`focus`/`blur`/`focusin`/`focusout` 事件順序與 `sequential_navigation`。
  - `FrameView::update_selection_and_caret`（`crates/renderer/src/frame_view.rs`）已照 Blink 的 `FrameSelection::FrameIsFocusedAndActive` 區分 active/inactive 選取色與單一 caret，且 `LocalRootWidget` 已按 `LocalFrameToken` 獨立排程 `InternalTask::CaretBlink`。
  - `browser::input_router::InputRouter`（`crates/browser/src/input_router.rs`）與 `FrameTree::parent_local_root`（`crates/browser/src/frame_tree.rs`）已建立多 local root 事件追蹤、`in_flight` ack 聚合、冒泡鏈結與 local root 崩潰清理機制。
- **`I2` 仍缺的 6 個關鍵環節**：
  1. **Page Focus 與 Focused Frame 混為一談**：`WebContents::set_focus` 與 `CreateLocalRoot` 將單一 `focused: bool` 廣播給全樹所有 local root；每個 local root 的 `DocumentData.focused_frame` 又預設指向自己，導致所有 OOPIF 同時認為自己 `document.hasFocus() == true`、同時套用 `:focus` 並閃爍 caret；在同進程 `A → B → A` 中，`Engine::set_page_focused` 更直接遍歷同一 `PageId` 下全部 local root，無法只聚焦其中一個。
  2. **鍵盤事件寫死送給主框架**：`InputRouter::route_event` 對 `InputEvent::Key(_)` 一律送往 `main_root`；點擊 OOPIF 內的 `<input>` 或按鈕後，打字、Backspace、Enter 與方向鍵仍全部落在主頁面。
  3. **點擊與腳本聚焦跨行程不協調**：點擊 OOPIF 時，舊焦點所在的父頁或兄弟 OOPIF 收不到 `blur`／`focusout`／`change`（`<input>` 編輯提交）與 `window` `blur`，父頁的 `document.activeElement` 也不會指向該 `<iframe>`；在父頁呼叫 `iframe.focus()` 時，`supports_focus` 未納入 `cx.is_remote_frame(element)`，會直接忽略無 `tabindex` 的遠端 `<iframe>`。此外，聚焦中的 OOPIF 遭 detach、崩潰或換行程時沒有焦點回退，會讓後續鍵盤掉進黑洞。
  4. **Tab / Shift+Tab 無法跨行程進出**：`navigation_order` 只展開 `cx.content_document(node)`、完全略過無 `tabindex` 的遠端 `<iframe>`（有 `tabindex >= 0` 則停在 `<iframe>` 本身）；`BrowserView::on_renderer_message_for_root` 又只接受主框架的 `TakeFocus`，OOPIF 走到頭尾無法把焦點交回父頁或 Omnibox，且跨行程 Tab 交棒期間若未鎖住 `input_in_flight`，自動化緊接的打字會搶先落到舊 frame。
  5. **選取、Caret 閃爍與鍵盤捲動在跨行程邊界失真**：多 local root 同時處於聚焦態會同時畫出多組 active 選取與多個 caret；`ActiveRoot::commit_document_navigation` 未清空 `next_caret_blink` 且 `blink_caret` 未檢 `has_caret()`，導覽後會殘留空轉計時；焦點在不可捲動或已捲到底的 OOPIF 內按方向鍵／Space／PageDown 時，捲動停在子 local root 邊界，不會像同行程 iframe 一樣接力捲動父頁。
  6. **與 `S1`（[RFC 0147](../0147-cross-process-script/README.md)）的介面銜接**：[RFC 0147](../0147-cross-process-script/README.md) 的「已決定的事項」第 8 條已約定 `S1` 負責遠端 `window.focus()` 的 `RouteFocus` 訊息與「將彈出視窗帶到前景」，而切換 `focused_frame` 留給 `I2`；本份需在 `WebContents` 留出單一權威入口供 `RouteFocus` 呼叫。

**目標**

1. 在 `--site-per-process` 開啟時，Browser `FrameTree` 維護全分頁唯一的 `focused_frame`，徹底分離分頁系統焦點（`page_focused`）與聚焦節點（`focused_frame`），在跨行程與同進程 `A → B → A` 多 local root 下都嚴格維持單一焦點元素、單一 active 選取與單一閃爍 caret。
2. 點擊 OOPIF（且 `mousedown` 未被 `preventDefault()`）、在 OOPIF 內呼叫 `element.focus()`／`window.focus()`／`autofocus`，或在父頁呼叫 `iframe.focus()` 時，正確在舊焦點進程觸發 `<input>` `change` commit、`blur`／`focusout`／`DOMFocusOut` 與 `window` `blur`，在新焦點進程觸發 `window` `focus` 與元素 `focus`／`focusin`／`DOMFocusIn`，並讓所有祖先 frame 的 `document.hasFocus()` 回傳 `true`、`document.activeElement` 指向通往焦點的 `<iframe>`。
3. 系統視窗失焦／復焦與 Omnibox 切入／切出只通知當前聚焦 frame 觸發 `window` 與元素 `focus`/`blur` 事件，同時更新全樹 `document.hasFocus()` 與 `:focus`／`:focus-within` 狀態。
4. `InputRouter` 將所有 `InputEvent::Key` 路由至 `focused_frame` 所屬的 live local root（含 `PendingAsk` 佇列保序）；在 OOPIF 內的文字輸入、表單操作、快捷鍵與未消耗鍵盤捲動冒泡皆與同行程 `<iframe>` 一致。
5. `Tab` 與 `Shift+Tab` 可流暢穿越任意深度的遠端 `<iframe>`（`Omnibox ↔ A ↔ B ↔ C`、含空 OOPIF、負 `tabindex` 排除、正 `tabindex` 排序、崩潰略過與 `A → B → A` 重入），且在自動化與情境測試中與後續輸入嚴格保序。
6. focused frame 被 detach、所在子行程崩潰、或祖先換行程清除其子樹時，Browser 自動將焦點回退到最近存活祖先（或主框架）並同步，不留過期焦點或掛死鍵盤；所有來自 renderer 的焦點／Tab 訊息均經 token 歸屬與跳數上限驗證。
7. `--site-per-process` 預設仍維持關閉，預設模式零回歸。

**不在範圍內**

- **網頁端 IME（`CompositionEvent`、`compositionstart`/`update`/`end`、`TextInputManager`）與網頁端剪貼簿（Ctrl/Cmd+C/V/X/A）**：machopo 目前連單行程主頁面都尚未實作網頁 IME 與剪貼簿（僅瀏覽器 Omnibox 有，見 `docs/limitations.md` 的「捲動」與「事件」）。比照 [RFC 0147](../0147-cross-process-script/README.md) 排除 `<iframe loading="lazy">` 的原則，本份不從零建立網頁 IME 與剪貼簿，待單行程補齊時直接接入本份建立的 `WebContents::focused_frame`。
- **滑鼠拖曳選取文字與跨 frame 選取清除（在點擊他 frame 時刪除舊 DOM `Selection` range）**：machopo 尚無滑鼠拖曳選取，且同行程點擊目前亦依 Blink `FrameIsFocusedAndActive` 保留舊 frame 的 inactive 選取；本份保持跨行程與同行程一致，日後實作滑鼠文字選取時再一併處理跨 frame 清除策略。
- **跨行程遠端 `window.focus()`（`iframe.contentWindow.focus()` / `opener.focus()`）與視窗帶到前景**：屬於 [RFC 0147](../0147-cross-process-script/README.md) 的 `S1`；本份在 `WebContents` 提供統一的 `set_focused_frame` 介面供 `S1` 落地時直接串接。
- **Shadow DOM 內的 `Tab` 順序導覽與 `delegatesFocus`**：目前單行程 `navigation_order` 本身只走 light DOM，屬於獨立的 DOM 功能缺口。
- **OOPIF 內 `<select>` 外部下拉選單（`ShowPopupMenu`）的跨行程座標換算與回傳路由**：目前 `BrowserView` 與 `WebContents::popup_menu_closed` 僅對主框架，另行處理或併入 `T1`。
- **WebDriver 跨行程 `SwitchToFrame`／`Element Send Keys` 路由與將 `--site-per-process` 切為預設**：屬於收官 `T1`。

要解決的 `docs/limitations.md` 項目：本份受 `--site-per-process` 旗標保護，不移除預設模式的已知限制；完成後更新 `docs/limitations.md` 的「iframe」中關於 `--site-per-process` 現況的說明、`docs/architecture.md` 的跨行程焦點與輸入管線說明及相關 crate README，並將僅靠審查的項目（若有）記進 `docs/test-gaps.md`。

## 設計概要

給使用者與測試者（開啟 `--site-per-process` 時）：

- 點擊跨網站 `<iframe>` 內的 `<input>`、`<textarea>` 或按鈕時，父頁面原本聚焦的輸入框立即失焦並提交 `change` 事件、游標（caret）與 `:focus` 外框消失，焦點與閃爍游標轉移至子 `<iframe>` 內，此時打字、Backspace、方向鍵、Enter 都直接送進該子行程；同時父頁面的 `document.hasFocus()` 維持 `true`、`document.activeElement` 指向該 `<iframe>`。
- 在瀏覽器網址列按 `Tab` 進入頁面後，持續按 `Tab`（或 `Shift+Tab`）會依文件與 `tabindex` 順序自然進入跨網站 `<iframe>`（含多層嵌套 `A → B → C` 與 `A → B → A`），穿過沒有可聚焦元素的空 `<iframe>` 或已崩潰的 sad frame，走到整頁最後一個元素時順利回到瀏覽器網址列。
- 焦點停在跨網站 `<iframe>` 時切換作業系統視窗或點到網址列，子頁的輸入框與 `window` 會收到 `blur`、caret 停止閃爍、選取轉為非作用中灰色，全樹 `document.hasFocus()` 變為 `false`；切回分頁時原聚焦的子頁恢復 `focus` 與 caret。
- 焦點在已捲到底（或不可捲動）的跨網站 `<iframe>` 內按方向鍵、`Space`、`PageDown` 時，未消耗的捲動自動接力捲動父頁面。
- 若聚焦中的跨網站 `<iframe>` 被父頁移除或子行程崩潰，焦點自動回退至父頁面或主框架，鍵盤操作與 `Tab` 繼續正常運作。

給改程式碼的人（主要改動邊界）：

- **`protocol::renderer` & `protocol::input`**：新增 `FocusedFrameTarget`、`RendererMsg::SetFocusedFrame`、`RendererHostMsg::DidFocusFrame`、`RendererHostMsg::FocusRemoteFrame`、`AdvanceFocusFrom`、`RendererMsg::AdvanceFocus`、`RendererHostMsg::AdvanceFocusIntoRemote`、`RendererHostMsg::DidAdvanceFocus`、`KeyScrollKey`、`InputEvent::BubbledKeyScroll` 與 `InputEventAck` 的 `KeyScrollBubble`；`CreateLocalRoot` 與 `CreateNewWindowReply::Created` 拆分 `page_focused` 與 `is_focused_frame`。
- **`dom` & `dom_api` & `dom_js` & `dom_wasm` & `renderer`**：將 `DocumentData.focused_frame` 升級為三態 `FocusedFrameState::{Local, Remote, Elsewhere}`；`focus.rs` 支援跨行程切換、遠端 `<iframe>` 的 `supports_focus`／`iframe.focus()`／`navigation_order`、`AdvanceFocus` 續走與未消耗鍵盤捲動回傳；`ScriptEngine` 與 `RenderThread` 改按 `LocalRootWidget` 套用 `SetFocusedFrame` 並修正導覽後 `next_caret_blink` 殘留。
- **`browser` & `shell`**：`FrameTree` 新增權威 `focused_frame: FrameTreeNodeId`；`WebContents` 統一協調 `set_focused_frame`、detach／crash／navigation 焦點回退、跨行程 Tab 交棒（含跳數上限與 `pending_focus_advance`）與鍵盤捲動冒泡；`InputRouter` 將 `InputEvent::Key` 導向 `focused_local_root` 並納入 `input_in_flight` 同步；`BrowserView` 僅在主框架走出整頁時接受 `TakeFocus` 回 Omnibox。

## 詳細設計

以下五項核心設計選擇皆已於 2026-12-01 定案（見「已決定的事項」第 1 至 5 條；完整選項比較、效能評估與訊息表見 `details.md`）。

### 1. Page Focus 與 Focused Frame 的分離模型（已決定的事項第 1 條）

採**方案 A**（對齊 Chromium `FocusController` + `FrameTree::SetFocusedFrame`）：

- Browser 區分 `WebContents::focused: bool`（分頁系統焦點）與 `FrameTree::focused_frame: FrameTreeNodeId`（全樹唯一聚焦節點，初始為 `root`）。
- `dom` 中每個 local root 頂層文件以三態 `FocusedFrameState` 表示全樹焦點相對於自己的位置：
  - `Local(Node)`：聚焦節點在本 local root 內的某份文件。
  - `Remote(Node)`：聚焦節點在本 local root 某個遠端 `<iframe>` 元素的子孫內；該 `<iframe>`（及其本機祖先 `<iframe>`）靜默設為所屬文件的 `focused_element`（`activeElement == iframe`、`:focus-within` 生效、不觸發 `<iframe>` 的 focus 事件），`document.hasFocus()` 對其祖先鏈回傳 `true`，本 local root 不畫 caret。
  - `Elsewhere`：聚焦節點在本 local root 子樹之外；`document.hasFocus()` 一律 `false`，無聚焦元素、無 caret、選取以 inactive 繪製。
- `RendererMsg::SetFocus(bool)` 維持廣播給全樹所有 live local root 更新 `window.page_focused`，但**只有處於 `FocusedFrameState::Local(doc)` 的那個 local root** 才派送 `window` 與聚焦元素的 `focus`/`blur`/`focusin`/`focusout` 事件；`CreateLocalRoot` 另帶 `is_focused_frame: bool`（新建 OOPIF 預設為 `false` → 起始即為 `Elsewhere`）。
- 在同進程 `A → B → A` 下，兩個 `LocalRootWidget` 共用 `PageState` 但各自獨立維護 `FocusedFrameState`，天然保證只有其中一個處於 `Local`，徹底根除雙 caret 與雙 `:focus`。

### 2. 跨行程焦點切換觸發與回退規則（已決定的事項第 2 條）

採**方案 A**（對齊 Chromium，以「Renderer 確認後上報 `DidFocusFrame`」搭配「遠端聚焦 `FocusRemoteFrame`」）：

- **本機觸發**（`MouseDown` 未被 `preventDefault()`、`element.focus()`、`autofocus`、同進程 `window.focus()`、編輯選取聚焦）：
  - 若該 local root 原為 `Elsewhere` 或 `Remote`，先在本機轉為 `Local(doc)`、派送 `window` 與目標元素的 focus 事件，隨即送出 `RendererHostMsg::DidFocusFrame { frame: LocalFrameToken }`。
  - `DidFocusFrame` 與 `InputEventAck` 走同一控制通道 FIFO，保證 `MouseDown` 的 `InputEventAck` 抵達前 Browser 已完成 `focused_frame` 切換。
  - Browser 透過 `FrameTree::lookup_local` 驗證歸屬（未知／偽造 token 視為 `BadMessage`、`Retired` 靜默忽略），更新 `FrameTree::focused_frame`，並向舊焦點進程送 `SetFocusedFrame(Elsewhere)`（若舊焦點恰好是新焦點的祖先，則直接送 `SetFocusedFrame(Remote(proxy))`，一次完成舊元素 blur 與 `activeElement = iframe` 設定）以及更新其他祖先鏈上的 proxy。
- **聚焦遠端 `<iframe>` 元素**（父頁呼叫 `iframe.focus()` 或點擊遠端 `<iframe>` 邊框）：
  - `supports_focus` 納入 `cx.is_remote_frame(element)`（`focus_fixup` 同步將其視為有效焦點容器，避免在下次渲染時誤清父頁 `activeElement`）。
  - `focusing_steps_with` 偵測到 `cx.is_remote_frame(element)` 時，送出 `RendererHostMsg::FocusRemoteFrame { target: RemoteFrameToken }`；Browser 透過 `FrameTree::node_of_remote` 驗證後切換 `focused_frame` 至該遠端節點並通知目標進程 `SetFocusedFrame(Local(target_local))` 與舊進程／祖先。
- **與 [RFC 0147](../0147-cross-process-script/README.md)（`S1`）銜接**：Browser 將上述協調收斂於單一方法 `WebContents::set_focused_frame(target_node, origin_local_root, resync_origin)`，日後 `S1` 的 `RouteFocus` 完成視窗啟用後直接呼叫此方法即可。
- **生命週期回退**：
  - `DidDetachFrame` 移除含 `focused_frame` 的子樹 → 回退至被移除子樹的父節點（若父亦不在則回 `root`）並同步。
  - `renderer_gone_for`（子行程崩潰）涵蓋 `focused_frame` → 回退至 `root`（或最近存活祖先）並同步，確保鍵盤立即可用。
  - `finish_speculative_promotion`（跨行程導覽 commit）：若 `focused_frame` 在被替換掉的舊子樹子孫內，回退至導覽中的節點；若就是該節點本身，維持 `focused_frame = node` 並對新 host 同步 `SetFocusedFrame(Local(new_token))`；主頁 `replace_renderer` 則重設為新 `root`。

### 3. 跨行程 Tab / Shift+Tab 順序焦點導覽協定（已決定的事項第 3 條）

採**方案 A**（對齊 Chromium `AdvanceFocusAcrossFrames` 按需交棒協定）：

- **排序**：`navigation_order` 將 `cx.is_remote_frame(node)` 與 `cx.content_document(node)` 同等視為 frame 項目（無 `tabindex` 預設為 `0`、負數排除、正數依值排序），由 `advance` 區分本機元素與遠端 `<iframe>` 並回傳 `AdvanceOutcome::{Landed, RemoteFrame(NodeId), Exited}`。
- **進入子 OOPIF**：`advance` 走到可見的 `RemoteFrame(iframe)` 時，暫不搶先 blur 本機舊元素，直接送出 `RendererHostMsg::AdvanceFocusIntoRemote { request_id, remote: RemoteFrameToken, reverse: bool }`（等焦點實際落地於他框送回 `SetFocusedFrame`、或走出主框架回 Omnibox 送回 `SetFocus(false)` 時才由單一路徑 blur；原先草稿曾規劃在交棒前即先 blur，但實作發現穿過空或崩潰 OOPIF 回到同一父框時會多出無謂的 `blur`/`focus` 彈跳）。Browser 驗證 `(renderer, remote)` 後：
  - 若目標子節點存活且未崩潰：向子 local root 送 `RendererMsg::AdvanceFocus { request_id, from: AdvanceFocusFrom::Parent, reverse }`。
  - 若目標已崩潰（sad frame）：不送給死行程，直接請父頁從 `from: Child(remote)` 往同方向續走。
- **走出 OOPIF**：子 local root 的 `advance` 找不到下一個可聚焦元素時，不預先 blur 最後元素，直接送出 `RendererHostMsg::TakeFocus { reverse }`（或於 `AdvanceFocus` 回覆 `DidAdvanceFocus { request_id, landed: false }`）。
  - `WebContents` 收到**非主框架**的退出訊號時，不交給 `BrowserView`，改查 `FrameTree::parent_local_root_and_proxy` 取得父 local root 與對應 `RemoteFrameToken`，向父 local root 送 `RendererMsg::AdvanceFocus { request_id, from: AdvanceFocusFrom::Child(remote), reverse }`，讓父頁緊接在該 `<iframe>` 之後（或之前）續走。
  - 唯有**主框架**走到頭尾退出（且非 Omnibox 剛進入之空頁 `set_initial_focus`）時，才由 `WebContents` 發出 `ContentsEvent::TakeFocus` 交給 `BrowserView::take_focus` 把焦點還給 Omnibox。
- **防迴圈與自動化決定性同步**：
  - Browser 維護 `PendingFocusAdvance { request_id, target_root, hops, from_initial, reverse }`，單次按鍵最多交棒 `MAX_FOCUS_ADVANCE_HOPS = 64` 跳（超過即強制終止並收斂，同時拒絕交棒進行中的未請求 `request_id: None` 防止惡意 renderer 重設 `hops`）。
  - `InputRouter`（與 `WebContents::input_in_flight()`）在 `focus_advance_active` 期間保持 non-zero、扣留已回 ack 並將期間抵達的後續輸入暫排於佇列尾端，直到某個 renderer 回報 `DidAdvanceFocus { landed: true }` 或走出主框架落回 Omnibox、或目標崩潰終止後才釋放 ack 並依最新 `focused_local_root()` 重播排隊事件。

### 4. 選取（Selection）、Caret 閃爍與 IME／剪貼簿邊界（已決定的事項第 4 條）

採**方案 A**：

- 選取與 caret 完全依附三態 `FocusedFrameState`：僅 `page_focused && FocusedFrameState::Local(doc)` 繪製 active 選取與 caret；切離至 `Remote` 或 `Elsewhere` 時立即觸發重繪使舊選取轉為 inactive 並清除 caret、停止 `next_caret_blink`（保留舊 frame 的 DOM `Selection` range，與同進程模式及 Chrome 程式化焦點／Tab 行為一致）。
- 順手修正兩處既有小缺口：
  1. `ActiveRoot::commit_document_navigation` 清空 `self.root.next_caret_blink`，且 `ActiveRoot::blink_caret` 在 `frame.view.has_caret()` 為 `false` 時不再重排 timer。
  2. `FrameView::update_selection_and_caret` 與 `update_document_selection` 讀取 `cx.is_focused_frame_document(doc)` 取代原本 `NodeRef::ptr_eq(cx.focused_frame(top), doc)`，讓同進程與跨進程共用同一套判斷。
- 明確將網頁 IME（`CompositionEvent`）與網頁剪貼簿（Ctrl+C/V/X/A）保留在「不在範圍內」，待單行程實作時再接入。

### 5. 跨行程鍵盤捲動冒泡（已決定的事項第 5 條）

採**方案 A**（比照 [RFC 0146](../0146-oopif-hit-test-and-input/README.md) 的跨行程滾輪冒泡）：

- `EventHandler::handle_key` 在觸發 `keyboard_scroll` 且本機 `layout.keyboard_scroll` 未捲動任何距離（`moved == false`）時，回傳 `KeyResult::UnconsumedScroll { key, shift }`。
- `RendererHostMsg::InputEventAck` 擴充攜帶未消耗鍵盤捲動資訊（`key_scroll: Option<KeyScrollBubble>`）；`InputRouter` 驗明 `in_flight` 佇列頭確為相符按鍵且來源為非主 local root 後，沿 `FrameTree::parent_local_root_and_proxy` 送出 `InputEvent::BubbledKeyScroll { source, key, shift }` 給父 local root（父端從 `source` 對應的遠端 `<iframe>` 沿祖先鏈先捲動外層 `overflow: auto` 容器再捲動父頁 viewport，完全跳過祖先 DOM `keydown`，與同行程 iframe 行為一致），並保持 `in_flight` 直到冒泡結束。

### 測試

- **單元測試**：
  - `dom`／`dom_api`：三態 `FocusedFrameState`（`Local` / `Remote` / `Elsewhere`）下的 `hasFocus()`、`activeElement`、`:focus`／`:focus-within`、`set_page_focused` 事件過濾、`iframe.focus()` 觸發遠端請求、`navigation_order` 包含 `RemoteFrame`（預設 `0`、正／負 `tabindex`、`from: Parent | Child` 續走）、`focus_fixup` 不誤清遠端 focused `<iframe>`。
  - `browser`（`FrameTree` + `InputRouter` + `WebContents`）：`focused_frame` 狀態機、跨行程切換訊息順序、detach／crash／navigation 自動回退、惡意偽造 token `BadMessage`、`Retired` token 靜默忽略、64 跳迴圈防護、`Key` 路由與 `PendingAsk`／`PendingFocusAdvance` 佇列保序、未消耗鍵盤捲動冒泡。
- **整合與真實多行程測試**：
  - `crates/browser/tests/it/site_per_process.rs` 與 `crates/shell/tests/it/site_per_process.rs`（in-process 與真實 multi-process 雙模式）：
    1. 點擊 OOPIF 輸入框打字、父頁 `blur`/`change` 觸發、`parent.document.activeElement === iframe`、`parent.document.hasFocus() === true`；子頁 `mousedown` `preventDefault()` 時父頁保留焦點。
    2. 系統視窗失焦／復焦與 Omnibox `Ctrl/Cmd+L` 進出只對聚焦中的 OOPIF 觸發 `window`/`element` `blur`/`focus`。
    3. `Tab` 與 `Shift+Tab` 完整穿梭 `Omnibox ↔ A ↔ B ↔ C`（含空 OOPIF、負 `tabindex`、正 `tabindex`、崩潰 sad frame 與 `A → B → A` 同行程雙 local root），確認 `key Tab` 後緊接 `type` 零競態。
    4. `A → B → A` 雙 local root 與跨行程選取／caret 驗證：同時僅有一個 active 選取與單一 caret，且導覽後不再殘留 `CaretBlink`。
    5. 聚焦中的 OOPIF 被 `iframe.remove()`、子行程 `about:crash` 或跨站重導覽後，焦點自動回退且鍵盤恢復作用。
    6. 焦點在短／捲到底的 OOPIF 內按 `ArrowDown`/`Space`/`PageDown` 冒泡捲動父頁面，子頁 `keydown` `preventDefault()` 時攔截不冒泡。
- **Mutation test**：每段完成均以 `python3 scripts/test.py mutate` 驗證上述邏輯與安全邊界（含 token 驗權、跳數上限、`preventDefault` 攔截、`A → B → A` 單一聚焦等）。
- **情境與真視窗確認**：於 `tests/scenarios/` 補上 `--site-per-process`（`window site-per-process=on`）下跨行程點擊聚焦打字、冒泡捲動與 `Tab`/`Shift+Tab` 進出 Omnibox 的情境（`tests/scenarios/oopif-focus-and-tab.txt`），並以 `test.py scenarios` 與 `test.py scenarios --window` 核對截圖。完整驗收項目與檢查結果見 `progress.md`。

### 分階段

分 3 段推進（均已完成，詳細驗收與檢查紀錄見 `progress.md`）：

1. **第 1 段：Browser 權威 `focused_frame`、三態同步與鍵盤路由**
   - `protocol::renderer`、`dom`、`dom_api`、`dom_js`、`dom_wasm`、`renderer`、`browser`（`FrameTree`、`WebContents`、`InputRouter`）。
   - 完成 `Local`/`Remote`/`Elsewhere` 三態、`DidFocusFrame`、`FocusRemoteFrame`、`SetFocusedFrame`、`InputEvent::Key` 路由、OS／Omnibox `SetFocus` 過濾、detach／crash／navigation 焦點回退與 caret blink 清理。
2. **第 2 段：跨行程 Tab / Shift+Tab 順序焦點導覽與鍵盤捲動冒泡**
   - `protocol::{input, renderer}`、`dom_api`、`renderer`、`browser`、`shell`（`BrowserView`）。
   - 完成 `navigation_order` 納管 `RemoteFrame`、`AdvanceFocusIntoRemote`／`AdvanceFocus`／`TakeFocus` 交棒、64 跳防護、`input_in_flight` 同步與跨行程鍵盤捲動冒泡。
3. **第 3 段：選取／Caret 整合驗收、情境測試與文件收尾**
   - `A → B → A` 與多行程選取／caret 像素與互動驗證、補齊情境測試與真視窗檢查、更新 `docs/limitations.md`、`docs/architecture.md` 與 `rfcs/0135-oopif-roadmap/roadmap.md`。

## 缺點

- **跨行程切換的最終一致性延遲**：點進 OOPIF 時，子頁先在本地派送 `focus` 再透過 Browser 通知舊頁 `blur`（與 Chromium 一致）；極端狀況下在舊頁尚未處理 `SetFocusedFrame(Elsewhere)` 的數百微秒內，兩邊短暫各自繪製一幀 `:focus`（隨後立即收斂）。
- **額外的跨行程控制訊息**：每次跨行程焦點切換約需 2–3 則輕量控制訊息（`DidFocusFrame` + 對舊焦點與祖先的 `SetFocusedFrame`）；跨行程 Tab 經過空 OOPIF 時每層多一趟 IPC 往返。
- **暫時維持 `--site-per-process` 保護**：直到 `T1` 切為預設前，`--site-per-process` 關閉時仍走單一 local root 路徑（但三態 `FocusedFrameState::Local` 與單機路徑完全重合，不額外分叉核心 `dom_api::focus` 邏輯）。

## 理由和其他做法

- 完整選項比較、效能與成本評估見 `details.md` 的「待決定事項的比較」。
- 核心原則：與 [RFC 0146](../0146-oopif-hit-test-and-input/README.md) 一樣，讓 Browser 持有跨行程的權威狀態（`FrameTree::focused_frame`），同時讓每個 renderer 局部保持對祖先與當前焦點的最小鏡像（`Local`/`Remote`/`Elsewhere`），使同步 DOM API（`document.hasFocus()`、`document.activeElement`）零 IPC 即可正確回答，又不需把整個 DOM 可聚焦樹同步到 Browser。
- 不做本份的話，`--site-per-process` 下的跨站登入表單、留言框與搜尋框全部無法輸入文字，且無法透過鍵盤與 `Tab` 操作，M4 無法進到 `T1` 切換預設。

## 先例

- **Chromium / Blink**：
  - `content::FrameTree::SetFocusedFrame` / `focused_frame_tree_node_id_`：Browser 持有全樹唯一權威焦點節點，切換時透過 `RenderFrameHostManager` 同步各相關 process。
  - `blink::FocusController::SetFocused`（page focus）vs `SetFocusedFrame`（frame focus，可為 `LocalFrame` 或 `RemoteFrame`）：嚴格分離系統焦點與樹內焦點；祖先 frame 透過將對應 `HTMLFrameOwnerElement` 設為 `focused_element` 來支撐 `document.activeElement` 與 `document.hasFocus()`。
  - `LocalFrameHost::DidFocusFrame`：由 Blink 在 `mousedown`（未取消）或 `element.focus()` 確認聚焦後上報 Browser。
  - `FocusController::AdvanceFocusInDocumentOrder` + `RemoteFrame::AdvanceFocus` / `LocalFrameHost::AdvanceFocusInForm` / `TakeFocus`：按需跨行程交棒 Tab 導覽。
  - `blink::FrameSelection::FrameIsFocusedAndActive`：焦點離去時切為 inactive 選取與隱藏 caret。
  - **刻意簡化處**：machopo 目前無網頁 IME（不實作 Chromium `TextInputManager`）、無網頁剪貼簿與滑鼠拖曳選取、無 Shadow DOM Tab 穿梭；且 Browser 端 Tab 交棒明確加入 `MAX_FOCUS_ADVANCE_HOPS` 防護與 `input_in_flight` 同步以利自動化無競態測試。

## 已決定的事項

草稿列的五項設計選擇已於 2026-12-01 逐條確認（完整選項比較見 `details.md` 的「待決定事項的比較」）：

1. **分離 `page_focused` 與三態 `FocusedFrameState::{Local, Remote, Elsewhere}`，由 Browser `FrameTree::focused_frame` 透過 `SetFocusedFrame` 同步**（方案 A，2026-12-01）：Browser 區分分頁系統焦點（`WebContents::focused`）與全樹唯一聚焦節點（`FrameTree::focused_frame`）；`CreateLocalRoot` 拆分 `page_focused` 與 `is_focused_frame`（新建 OOPIF 預設為 `false` → `Elsewhere`）；`SetFocus(bool)` 廣播更新各 local root 的 `page_focused` 位元，但僅處於 `Local(doc)` 的那個 local root 派送 `window`／元素 `focus`/`blur` 事件；祖先 local root 設為 `Remote(iframe)` 以同步提供 `document.hasFocus() == true`、`document.activeElement == iframe` 與 `:focus-within`，並天然解決 `A → B → A` 同進程雙 local root 搶焦點與雙 caret。不選僅對聚焦 local root 送 `SetFocus(true)` 的簡化模型（方案 B：破壞父頁 `hasFocus()` 與 `activeElement == iframe` 且混淆視窗失焦與 frame 切換）。
2. **本機聚焦確認後上報 `DidFocusFrame`、遠端 `<iframe>` 聚焦走 `FocusRemoteFrame`，搭配三條生命週期回退規則**（方案 A，2026-12-01）：未取消的 `MouseDown`、`element.focus()`、`autofocus`、`window.focus()` 與編輯選取聚焦由 renderer 確認後送 `DidFocusFrame`（與 `InputEventAck` 同通道 FIFO 保序）；`iframe.focus()` 與遠端 `<iframe>` 邊框點擊送 `FocusRemoteFrame`；Browser 統一於 `WebContents::set_focused_frame` 驗權並通知舊焦點進程與祖先（日後與 [RFC 0147](../0147-cross-process-script/README.md) 的 `RouteFocus` 共用），同時在 detach、子行程崩潰與跨行程導覽時自動回退焦點。不選 Browser 在派送 `MouseDown` 前搶先切換（方案 B：子頁 `mousedown` 呼叫 `preventDefault()` 時無法撤回已發出的舊頁 `blur`／`change` 事件）。
3. **跨行程 Tab / Shift+Tab 採 `AdvanceFocus` 按需交棒協定、64 跳防護與 `input_in_flight` 同步**（方案 A，2026-12-01）：`navigation_order` 納入 `RemoteFrame`；進入子 OOPIF 送 `AdvanceFocusIntoRemote`，走出 OOPIF 送 `TakeFocus`／`DidAdvanceFocus { landed: false }` 由 `WebContents` 攔截交棒給父頁 `AdvanceFocus { from: Child(remote) }`，僅主框架走出才交給 `BrowserView` 回 Omnibox；Browser 設 `MAX_FOCUS_ADVANCE_HOPS = 64` 並在交棒期間維持 `pending_focus_advance`／`input_in_flight` 與排隊後續 `Key`，確保自動化與情境測試零競態。不選 Browser 預先快取全樹可聚焦元素表（方案 B：每次 DOM／style 變動皆須同步且易過期）。
4. **選取與 Caret 依附 `FocusedFrameState` 切換 active/inactive 與單一 caret（不強清舊 DOM `Selection`），明確排除網頁 IME 與剪貼簿**（方案 A，2026-12-01）：對齊 Blink `FrameSelection::FrameIsFocusedAndActive` 與預設同進程模式，焦點離開時將舊選取切為 inactive 並隱藏／停止 caret，順修導覽後 `next_caret_blink` 空轉計時；網頁 IME 與剪貼簿因單行程主頁面尚未實作，不納入本份，待單行程補齊後再掛接 `focused_frame`。不選失焦時一律 `ClearSelection` 刪除舊 range（方案 B：與預設同進程模式及 Chrome 在 `Tab`／`focus()` 下的行為不一致）。
5. **一併實作跨行程鍵盤捲動冒泡**（方案 A，2026-12-01）：沿用 [RFC 0146](../0146-oopif-hit-test-and-input/README.md) 的 `InputEventAck` + `FrameTree::parent_local_root` 冒泡框架，OOPIF 未消耗的鍵盤捲動（`Arrow*`、`PageUp`/`PageDown`、`Space`、`Home`/`End`）轉送 `InputEvent::BubbledKeyScroll` 直接捲動父頁並跳過祖先 DOM `keydown`。不選省略冒泡（方案 B：在短／無捲軸 OOPIF 內按方向鍵或空白鍵捲不動外層主頁）。

## 待決定

草稿的五項頂層設計選擇皆已確認（見「已決定的事項」）；各階段實作前的細部項目（若有）將於該階段開始前確認。

## 之後的可能

- **`S1`（[RFC 0147](../0147-cross-process-script/README.md)）串接**：遠端 `window.focus()` 的 `RouteFocus` 直接呼叫本份的 `WebContents::set_focused_frame`。
- **`T1`**：WebDriver 跨行程 `SwitchToFrame` 與 `Element Send Keys` 路由至目標 OOPIF、DevTools OOPIF target、WPT 驗收與將 `--site-per-process` 切為預設。
- **網頁端 IME（`CompositionEvent`、`TextInputManager`）與網頁剪貼簿**：日後為單行程網頁補齊時，直接以本份的 `FrameTree::focused_frame` 作為 IME 與剪貼簿命令目標。
- **OOPIF 內 `<select>` 外部下拉選單（`ShowPopupMenu`）**：補齊子 local root 座標轉換與 `PopupMenuClosed` 路由。
- **Shadow DOM Tab 導覽與 `delegatesFocus`**：補齊 `navigation_order` 穿越 shadow tree 與跨行程 `delegatesFocus`。

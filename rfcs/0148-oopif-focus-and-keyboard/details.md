# RFC 0148 的細節：OOPIF 跨行程 Focus、鍵盤路由、Tab 穿梭與選取

這份放 [README.md](README.md) 背後的文件現況盤點、關鍵盲點、五項待決定事項的完整選項比較、IPC 訊息與狀態機設計，以及與 Chromium 的逐項對照。

## 現況盤點與關鍵盲點

以下盤點基於 2026-12-01 的 `main`（`64beaf56`）：

### 1. `dom` 與 `dom_api` 的焦點模型

- `crates/dom/src/lib.rs`：`DocumentData.focused` 存該文件聚焦元素；`DocumentData.focused_frame` 存於 top-level document 上（`None` 表示 top 自己）。
- `crates/dom/src/frame.rs`：`Cx::top_document` 沿 `frame_owner` 往上找最上層 local document，在 OOPIF local root 邊界會停住；`Cx::focused_frame(top)` 因此對任何 OOPIF local root 預設都回傳自己。
- `crates/dom/src/window.rs`：`Window.page_focused`（預設 `false`）控制 `:focus`／`:focus-within`／`:focus-visible` 位元（`crates/dom/src/user_action.rs` 的 `move_focus_chain`）與 `document.hasFocus()`。
- `crates/dom/src/style.rs`：`ElementData` 同時保有互斥的 `content_document: Member<Node>` 與 `remote_frame: Cell<bool>`（透過 `Cx::is_remote_frame` 查詢）。
- `crates/dom_api/src/focus.rs`：
  - `supports_focus` 僅檢查 `cx.content_document(element).is_some()`，**未納入 `cx.is_remote_frame(element)`**。
  - `change_focused_frame` 負責同行程跨 frame 切換：先在舊聚焦元素執行 `editing::commit`（`<input>` 發 `change`）、`did_blur`、`blur`/`focusout`/`DOMFocusOut`（`relatedTarget = None`），再靜默清除舊祖先 `<iframe>` 的 `focused_element`、靜默將新祖先 `<iframe>` 設為所屬文件的 `focused_element`（`visible = false`），最後若 `page_focused` 則對舊 `Window` 發 `blur`、對新 `Window` 發 `focus`。
  - `document.hasFocus()` 檢查 `page_focused` 後，從 `cx.focused_frame(top)` 沿 `frame_owner` 往上比對。
  - `navigation_order` 只走 light DOM，只展開 `cx.content_document`，未處理 `cx.is_remote_frame`；`advance` 走完回傳 `false` → `KeyResult::TakeFocus { reverse }`（注意退出前並未先 blur 舊元素）。
- `crates/dom_api/src/input.rs`：
  - `FrameMouse::mouse_down` 在 `mousedown` **未被取消**時呼叫 `focus::mouse_focus`，並記錄 `press_node` 作為無聚焦元素時的鍵盤捲動起點。
  - `EventHandler::handle_key` 取 `cx.focused_frame(top)` 派送 `keydown`/`keyup`/`keypress`、表單編輯與 `keyboard_scroll`（`keyboard_scroll` 沿 `frame_owner` 跨同行程 iframe 向上穿透，在 OOPIF 邊界停止）。

### 2. `renderer`、`dom_js`、`dom_wasm` 與 `compositor`

- `crates/renderer/src/render_thread.rs`：`PageState` 以 `PageToken` 為鍵供同進程同頁的多個 `LocalRootWidget` 共用，內含單一 `page_focused: bool`；`handle_create_local_root` 依 `is_main_frame || first_local_root` 呼叫 `active.set_focus(focused)`。
- `crates/dom_js/src/engine.rs` 與 `crates/dom_wasm/src/engine.rs`：`set_page_focused(page, focused)` 會遍歷 `frames.local_roots_of_page(page)` 的**全部** local root 並呼叫 `dom_api::set_page_focused`。因此同進程 `A → B → A` 下無法單獨聚焦其中一個 local root。
- `crates/renderer/src/frame_view.rs`：`update_selection_and_caret` 已照 Blink `FrameSelection::FrameIsFocusedAndActive` 以 `active = page && ptr_eq(focused_frame, document)` 切換選取色並決定是否顯示 caret；但 `ActiveRoot::commit_document_navigation`（`crates/renderer/src/render_thread/documents.rs`）未清空 `next_caret_blink`，`blink_caret` 也未檢查 `frame.view.has_caret()`，導覽後可能殘留空轉計時。
- `crates/compositor/src/input_handler.rs` 與 `crates/compositor/src/proxy_impl.rs`：`InputEvent::Key(_)` 一律回傳 `DidNotHandle { cancelable: true }` 並以 `InputAttribution::FocusedFrame` 排入主執行緒 `TaskQueue::Input`。

### 3. `browser`、`protocol` 與 `shell`

- `crates/browser/src/frame_tree.rs`：`FrameTree` 與 `FrameTreeNode` 目前無 `focused_frame`。
- `crates/browser/src/web_contents.rs`：
  - `WebContents::set_focus(focused)` 廣播 `RendererMsg::SetFocus(focused)` 給所有 `distinct_local_roots()`（包含 OOPIF 與 speculative local root）。
  - `replace_renderer`、`prepare_subframe_commit` 建立 local root 時一律帶入 `focused: self.focused`。
  - `DidDetachFrame`、`renderer_gone_for`、`finish_speculative_promotion` 皆無 focus 回退邏輯。
  - `WebContents::on_renderer_message_for_root` 對 `RendererHostMsg::TakeFocus` 目前為 no-op（直接留給 `BrowserView`）。
- `crates/browser/src/input_router.rs`：`route_event` 對 `InputEvent::Key(_)` 一律送往 `main_root`；`MouseDown` 命中 OOPIF 只更新 `hovered_target` 與 `mouse_capture`。
- `crates/shell/src/browser_view.rs`：
  - `sync_focus` 依 `window_focused && !omnibox_focused` 對各分頁呼叫 `contents.set_focus(...)`。
  - Omnibox 按 `Tab`/`Shift+Tab` 時先 `blur_omnibox()` + `update()`（觸發 `SetFocus(true)`）再呼叫 `contents.set_initial_focus(reverse)`（送 `SetInitialFocus` 給主框架）。
  - `on_renderer_message_for_root` 僅在 `is_main_renderer` 時接受 `RendererHostMsg::TakeFocus` 回到 Omnibox。
  - `ime_preedit` / `ime_commit` / `ime_area` 與剪貼簿（`crates/shell/src/omnibox.rs`）全部僅限 Omnibox 使用，網頁側無 IME 或剪貼簿管線。
- **與 [RFC 0147](../0147-cross-process-script/README.md)（`S1`）的現況邊界**：`0147` 預留 `RendererHostMsg::RouteFocus { source, target }` 處理遠端 `window.focus()` 的 opener 分頁啟用，將 focused frame 切換留給本份；本份的本機聚焦回報使用獨立名稱 `DidFocusFrame`（與遠端 `<iframe>` 元素的 `FocusRemoteFrame`），避免命名與語意衝突。

---

## 待決定事項的比較

### 決定 1：Page Focus 與 Focused Frame 的分離模型

| 選項 | 做法 | 優點 | 缺點 | 效能與成本 |
| --- | --- | --- | --- | --- |
| **A（建議）** | 分離 `page_focused`（全分頁系統焦點）與 `FrameTree::focused_frame`（全樹唯一節點）；每個 local root 在 `dom` 維護三態 `FocusedFrameState::{Local(Node), Remote(Node), Elsewhere}`，由 Browser 透過 `SetFocusedFrame` 同步受影響的 local root | `document.hasFocus()`、`document.activeElement == iframe`、`:focus-within` 完全合乎 HTML 規範與 Chrome；OS 視窗失焦與焦點換 frame 語意徹底分離；天然解決 `A → B → A` 同進程多 local root 搶焦點與雙 caret；不須破壞現有同進程 `focus.rs` 邏輯 | `dom` 新增三態與 `SetFocusedFrame` 同步路徑；跨行程切換時 Browser 需對舊焦點與祖先鏈發送控制訊息 | 僅跨行程換焦點時多 1–3 則數十 bytes 控制訊息，平常打字／滑鼠零額外開銷 |
| **B** | 不在 renderer 複製 `Remote` 焦點狀態；Browser 只對當前聚焦 local root 送 `SetFocus(true)`，其他（含祖先）一律送 `SetFocus(false)` | 協定訊息少 1 則 | OOPIF 聚焦時父頁 `document.hasFocus()` 誤報 `false`、`document.activeElement` 誤退回 `<body>`；系統視窗失焦與 frame 失焦混在一起，容易錯發或漏發祖先事件；`A → B → A` 仍要重構 `PageState.page_focused` | 省掉少數控制訊息，但違反規範且後續難修 |

**Chromium 對照**：Chromium 嚴格分離 `FocusController::SetFocused(bool)`（page 層級）與 `FrameTree::SetFocusedFrame` / `FocusController::SetFocusedFrame(Frame*)`（接受 `LocalFrame*` 或 `RemoteFrame*`）。當焦點進入 OOPIF 時，Browser 呼叫 `FrameTree::ReplicatePageFocus`／`SetFocusedFrame` 讓祖先進程把 `focused_frame_` 設為對應的 `RemoteFrame*`，從而自動讓父頁 `activeElement` 指向 `<iframe>` 且 `hasFocus()` 回傳 `true`。方案 A 與 Chromium 模型完全對齊。

### 決定 2：跨行程焦點切換的觸發與同步時序

| 選項 | 做法 | 優點 | 缺點 | 效能與成本 |
| --- | --- | --- | --- | --- |
| **A（建議）** | 本機事件（未取消的 `MouseDown`、`element.focus()`、`autofocus`、`window.focus()`）由 renderer 確認聚焦後上報 `DidFocusFrame { frame }`；父頁 `iframe.focus()` 走 `FocusRemoteFrame { target }`；Browser 統一在 `WebContents::set_focused_frame` 驗證並通知舊焦點進程與祖先 | 100% 尊重 `mousedown` 的 `preventDefault()`，絕不會在取消點擊時誤發舊頁 `blur`；所有本機聚焦來源（滑鼠、腳本、autofocus、選取）走單一路徑；`DidFocusFrame` 與 `InputEventAck` 在同一條 IPC 控制通道保序，自動化點完立刻打字無競態；與 `S1` 的 `RouteFocus` 乾淨對接 | 點擊 OOPIF 後，舊進程收到 `blur` 的時間比新進程本地 `focus` 晚一個 IPC 單程（跨源腳本無法同步觀察先後） | 每次跨行程切焦點 1 次上報 + 對受影響進程的同步，無額外同步等待 |
| **B** | Browser `InputRouter` 在派送 `MouseDown` 給 OOPIF 前，就先切換 `focused_frame` 並通知舊進程 `blur` | 舊進程 `blur` 略早開始 | 若子頁監聽 `mousedown` 呼叫 `preventDefault()`，舊頁已經觸發不可逆的 `blur`／`focusout`／`change` 事件，行為直接錯誤 | 還需額外補救回復邏輯，且無法還原已派送的 DOM 事件 |

**Chromium 對照**：Blink 在 `EventHandler::HandleMousePressEvent` 確認 `mousedown` 未被取消後才呼叫 `FocusController::SetFocusedFrame`，進而送出 `LocalFrameHost::DidFocusFrame` 給 Browser 的 `RenderFrameHostImpl::DidFocusFrame` → `FrameTree::SetFocusedFrame`，再非同步通知原本聚焦的 `RenderFrameHost` 清除焦點。方案 A 與 Chromium 一致。

### 決定 3：跨行程 Tab / Shift+Tab 順序焦點導覽協定

| 選項 | 做法 | 優點 | 缺點 | 效能與成本 |
| --- | --- | --- | --- | --- |
| **A（建議）** | `navigation_order` 納入 `RemoteFrame`；碰到遠端 `<iframe>` 送 `AdvanceFocusIntoRemote`，走出 local root 頭尾送 `TakeFocus`（OOPIF 由 `WebContents` 攔截並以 `AdvanceFocus { from: Child(remote) }` 請父頁續走；僅主框架才轉交 `BrowserView` 回 Omnibox）；Browser 設 `MAX_FOCUS_ADVANCE_HOPS = 64` 並在交棒期間維持 `input_in_flight` 與排隊後續 `Key` | 零常駐同步成本（平時 DOM／layout 改動完全不需通知 Browser）；天然支援任意深度巢狀 `A → B → C`、空 OOPIF 穿透、崩潰 sad frame 跳過與 `A → B → A`；`input_in_flight` 保護讓情境測試 `key Tab` 後緊接 `type` 100% 決定性 | 穿越多層空 OOPIF 時，每層多一次 Browser ↔ Renderer 來回（人類按 Tab 體感 < 1 ms） | 僅按 Tab 跨進程邊界時觸發，單次約數十微秒 |
| **B** | 每個 renderer 在 DOM／style／layout 變動時把可聚焦元素清單同步給 Browser，由 Browser 統一算下一個焦點 | 按 Tab 單次只需一次送達目標 | 每次 DOM／`tabindex`／`display`／`disabled` 變動皆要跨行程同步整份清單，容易過期且拖慢一般頁面渲染 | 常態性記憶體與 IPC 成本高 |

**Chromium 對照**：Chromium 採用方案 A（`FocusController::AdvanceFocusInDocumentOrder` 遇 `RemoteFrame` 呼叫 `RemoteFrame::AdvanceFocus` 通知 Browser 轉給子行程；子行程走到底透過 `LocalFrameHost::AdvanceFocusInForm`／`TakeFocus` 交回 Browser 通知父行程從該 `RemoteFrame` 繼續）。本份額外在 Browser 側加上跳數上限與 `input_in_flight` 同步以防惡意死迴圈與測試競態。

### 決定 4：跨行程選取（Selection）、Caret 與 IME／剪貼簿邊界

| 選項 | 做法 | 優點 | 缺點 | 效能與成本 |
| --- | --- | --- | --- | --- |
| **A（建議）** | 焦點離開時保留舊 frame 的 DOM `Selection` range，由三態 `FocusedFrameState` 自動將舊選取切為 inactive、隱藏並停止 caret 閃爍；同步修正 `commit_document_navigation`／`blink_caret` 殘留計時；網頁 IME 與剪貼簿留待單行程實作後再接入 | `--site-per-process` 開關兩種模式行為完全一致；符合 Blink `FrameSelection::FrameIsFocusedAndActive`（Tab 或程式化 `focus()` 不清舊 frame 的 `Selection`）；不把尚不存在的單行程大功能（IME／剪貼簿）塞進 OOPIF 路由 RFC | 未來補上滑鼠拖曳文字選取時，需另外補「開始新選取時清他 frame 舊選取」的跨行程訊息 | 零額外 IPC（直接搭 `SetFocusedFrame` 重繪） |
| **B** | 焦點每次跨行程離開舊 frame 時，一律送 `ClearSelection` 清空舊 frame 的 `Selection` range | 畫面上舊 frame 完全不留灰色選取 | 與同行程模式及 Chrome 在 `Tab` / `element.focus()` 下的行為不一致（破壞 `getSelection().rangeCount`） | 多一則清空與 `selectionchange` 派送成本 |

**Chromium 對照**：Blink 的 `FrameSelection::FrameIsFocusedAndActive` 在焦點切離 frame 時將選取轉為 inactive 並隱藏 caret，不會單因焦點切換就刪掉 `Selection` range；只有在滑鼠選取或顯式 clear 時才清除。且 machopo 單行程尚未實作網頁 IME（`CompositionEvent`）與網頁剪貼簿，待單行程補齊後再掛接 `focused_frame`（對齊 Chromium `TextInputManager`）最合理。

### 決定 5：跨行程鍵盤捲動冒泡

| 選項 | 做法 | 優點 | 缺點 | 效能與成本 |
| --- | --- | --- | --- | --- |
| **A（建議）** | 複用 [RFC 0146](../0146-oopif-hit-test-and-input/README.md) 的 `InputEventAck` + `FrameTree::parent_local_root` 冒泡框架：OOPIF 處理按鍵捲動未消耗時回報 `KeyScrollOutcome::Unconsumed { key, shift }`，Browser 轉送 `InputEvent::BubbledKeyScroll { key, shift }` 給父 local root 直接執行 `FrameView::keyboard_scroll`（跳過祖先 DOM `keydown`） | 消滅「點進短／無捲軸 OOPIF 後按空白鍵或方向鍵捲不動整頁」的體驗落差；行為與同行程 `EventHandler::keyboard_scroll` 完全一致；實作量小（複用既有冒泡鏈與 ack 追蹤） | `InputEvent` 與 `InputEventAck` 各多一個輕量欄位 | 僅在 OOPIF 內按捲動鍵且無法捲動時觸發 |
| **B** | 本份不做跨行程鍵盤捲動冒泡，記為已知限制 | 減少一個 `InputEvent` 變體與 ack 欄位 | 在跨站嵌入元件內按方向鍵／Space／PageDown 無法捲動主頁面，與同行程不一致 | 零，但體驗有缺口 |

**Chromium 對照**：Chromium 鍵盤捲動在目標 `RenderWidget` 未消耗時會透過 `InputRouter`／`RenderWidgetHostViewChildFrame` 交由父端繼續處理（與滾輪同屬未消耗捲動接力）。方案 A 在 machopo 中幾乎直接沿用滾輪冒泡的路徑，成本極低。

---

## 暫定協定與狀態機細節

### 1. `protocol` 訊息草案

- `protocol::renderer`：
  - `pub enum FocusedFrameTarget { Local(LocalFrameToken), Remote(RemoteFrameToken), Elsewhere }`
  - `RendererMsg::SetFocusedFrame { target: FocusedFrameTarget }`（送往指定 `local_root`）
  - `RendererMsg::CreateLocalRoot { ..., page_focused: bool, is_focused_frame: bool }`（取代原本模糊的 `focused: bool`）
  - `RendererHostMsg::DidFocusFrame { frame: LocalFrameToken }`（renderer 確認本機焦點落於 `frame` 時上報）
  - `RendererHostMsg::FocusRemoteFrame { target: RemoteFrameToken }`（父頁對遠端 `<iframe>` 呼叫 `focus()` 或點擊邊框時上報）
  - `pub enum AdvanceFocusFrom { Parent, Child(RemoteFrameToken) }`
  - `RendererMsg::AdvanceFocus { request_id: u64, from: AdvanceFocusFrom, reverse: bool }`（取代或擴充 `SetInitialFocus`，主框架初始進入即 `from: Parent`）
  - `RendererHostMsg::AdvanceFocusIntoRemote { request_id: Option<u64>, remote: RemoteFrameToken, reverse: bool }`
  - `RendererHostMsg::DidAdvanceFocus { request_id: u64, landed: bool }`（當 `AdvanceFocus` 成功聚焦元素時回 `landed: true`；走到底無元素時回 `landed: false`，由 Browser 續推父端或交給 Omnibox）
- `protocol::input`（若決定 5 採 A）：
  - `pub enum KeyScrollKey { ArrowUp, ArrowDown, ArrowLeft, ArrowRight, PageUp, PageDown, Space, Home, End }`
  - `InputEvent::BubbledKeyScroll { key: KeyScrollKey, shift: bool }`
  - `RendererHostMsg::InputEventAck` 擴充 `key_scroll: Option<KeyScrollBubble>`（或與 `wheel_outcome` 合併為 `ScrollBubbleOutcome`）。

### 2. Browser 端安全驗證規則

- `DidFocusFrame { frame }`：經 `FrameTree::lookup_local(renderer, frame)` 檢查；`Current(node)` 接受，`Retired` 靜默忽略，`Speculative` 或 `None` 視為 `BadMessageReason::FocusUnknownFrame` 結束 renderer。
- `FocusRemoteFrame { target }` 與 `AdvanceFocusIntoRemote { remote, .. }`：經 `FrameTree::node_of_remote(renderer, token)` 驗證該 proxy 確實屬於 `renderer` 且目標節點存活；否則視為 `BadMessage`（若目標剛被 detach 則對有效 proxy 靜默回退）。
- `DidAdvanceFocus { request_id, .. }`：僅接受與當前 `pending_focus_advance.request_id` 及 `target_root` 相符的回覆，忽略過期或重複回覆；單次交棒計數超過 `MAX_FOCUS_ADVANCE_HOPS = 64` 立即中止並釋放 `input_in_flight`。
- `KeyScrollBubble`：僅在 `in_flight` 佇列頭對應一筆 `InputEvent::Key` 或 `BubbledKeyScroll` 且來源為非主 local root 時才冒泡給 `parent_local_root`，防惡意 renderer 偽造冒泡。

### 3. `FocusedFrameState` 轉移矩陣（單一 `LocalRootWidget` 視角）

| 原本狀態 | 收到事件 / 訊息 | 新狀態 | 動作與事件 |
| --- | --- | --- | --- |
| `Local(old)` | `SetFocusedFrame(Elsewhere)` | `Elsewhere` | 若 `old` 有聚焦元素：執行 `editing::commit`、`did_blur`、清聚焦元素並（在 `page_focused` 時）發 `blur`/`focusout`/`DOMFocusOut`；清舊祖先 `<iframe>` `focused_element`；若 `page_focused` 對 `old` 的 `Window` 發 `blur`；重繪轉 inactive 選取並停 caret |
| `Local(old)` | `SetFocusedFrame(Remote(r))` | `Remote(iframe_r)` | 同上 blur `old` 的舊元素與 `Window`；靜默將 `iframe_r` 及其本機祖先 `<iframe>` 設為 `focused_element`（不發 focus 事件）；重繪轉 inactive 選取並停 caret |
| `Remote(old_r)` | `SetFocusedFrame(Elsewhere)` | `Elsewhere` | 靜默清除 `old_r` 及其本機祖先 `<iframe>` 的 `focused_element`（不發事件）；重繪更新 `:focus-within` |
| `Remote(old_r)` | `SetFocusedFrame(Remote(new_r))` | `Remote(new_r)` | 靜默清除舊鏈、設定新鏈 `<iframe>` 的 `focused_element`（不發事件）；重繪更新 `:focus-within` |
| `Elsewhere` / `Remote(old_r)` | `SetFocusedFrame(Local(doc))` | `Local(doc)` | 靜默清除舊 `Remote` 鏈、設定 `doc` 本機祖先 `<iframe>`；若 `page_focused` 對 `doc` 的 `Window` 發 `focus`（並於既有聚焦元素重發 `focus`/`focusin`/`DOMFocusIn`）；重繪啟用 active 選取與 caret |
| `Elsewhere` / `Remote(old_r)` | 本機 `MouseDown`（未取消）或 `element.focus()` 落在 `doc` | `Local(doc)` | 同上轉成 `Local(doc)`、聚焦元素並派送事件，送出 `DidFocusFrame { frame: doc_token }` 通知 Browser |
| `Local(doc)` | `SetFocus(focused)`（OS 視窗／Omnibox 切換） | `Local(doc)` | 更新本 local root 所有 window 的 `page_focused`；派送 `doc` 的 `Window` 與聚焦元素的 `focus`/`blur` 系列事件 |
| `Remote(_)` / `Elsewhere` | `SetFocus(focused)`（OS 視窗／Omnibox 切換） | 不變 | 僅更新本 local root 所有 window 的 `page_focused` 與 style 狀態位元，**不派送** `Window`／元素 focus/blur 事件 |

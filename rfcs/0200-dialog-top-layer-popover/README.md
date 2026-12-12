# RFC 0200：`<dialog>`、Top Layer、`::backdrop`、`inert` 與 Popover API

- 開始日期：2026-12-12
- 狀態：✅ 已完成：2026-12-12
- 細節：無

## 摘要

補齊現代網頁互動層（modal dialog、popover、覆蓋遮罩與惰性子樹）的核心基礎設施：在 `LayoutView` 下建立獨立於原 DOM 父盒與 `z-index` 排序的 **Top Layer** 渲染與 hit-test 管線；實作繼承 originating element、採延遲分桶且支援動畫的 **`::backdrop`** 偽元素（並修復 `position: fixed` 搭配 `backdrop-filter` 在捲動頁面時的座標補償）；以 `ComputedStyle` 既有 padding 內的 1-byte 繼承旗標搭配 `dom::Cx::is_inert()` 落地 **`inert`** 與 modal dialog 阻隔；實作 **`<dialog>`**（`HTMLDialogElement`、`<form method="dialog">`、`closedBy`、`Escape` 關閉、焦點與 `autofocus` 管理）與 **Popover API**（`popover="auto"`／`"manual"`、`showPopover()`／`hidePopover()`／`togglePopover()`、`popoverTargetElement`／`popoverTargetAction`、`ToggleEvent`、light dismiss）；並補齊 `:modal`／`:popover-open`／`:open` 偽類及 DevTools `DOM.getTopLayerElements`／`::backdrop` 檢視。所有新介面僅對 JS 暴露（`dom_wasm` WIT 零擴張），零新增 `unsafe`，零新增外部 crate，守住 `dom::Node == 56 B` 與 `ComputedStyle <= 176 B`，分三個階段實作。

## 動機

現代設計系統與應用程式（GitHub、Gmail、Radix、Tailwind、Shadcn 等）廣泛仰賴 `<dialog>`、`showModal()`、`::backdrop`、`popover` 與 `inert` 建構對話框、下拉選單、提示氣泡與抽屜面板。目前 machopo 存在下列缺口：

1. **無 Top Layer 與 `::backdrop`**：元素無法逃脫祖先的 `overflow: hidden`、`transform`、`filter`、`opacity`、`clip-path` 或 `z-index` 堆疊上下文；`::backdrop` 在 [crates/dom_api/src/computed_style.rs](../../crates/dom_api/src/computed_style.rs) 雖不丟 `SyntaxError` 但始終回傳空樣式，DevTools 的 `DOM.getTopLayerElements`（[crates/renderer/src/render_thread/dom_agent.rs](../../crates/renderer/src/render_thread/dom_agent.rs)）固定回傳空陣列。另外，盤點發現 [crates/compositor/src/layer_tree_host_impl.rs](../../crates/compositor/src/layer_tree_host_impl.rs) 對 `position: fixed` 元素套用 `backdrop-filter` 時，render surface 與 `backdrop_filter_bounds` 尚未套用 viewport scroll 補償，頁面捲動後開啟帶模糊背景的 `::backdrop` 會錯位。
2. **`inert` 僅有空殼反射**：[crates/dom_api/src/interfaces.rs](../../crates/dom_api/src/interfaces.rs) 雖已有 `HTMLElement.inert` 布林屬性反射，但 hit-test（含 `document.elementFromPoint()` 與 `Painter::push_hit`）、焦點管理、使用者事件與 `contenteditable` 皆尚未尊重 `inert` 與 modal dialog 阻隔。
3. **`<dialog>` 與 Popover 尚未實作**：`<dialog>` 目前只是普通 `HTMLElement`，呼叫 `showModal()`／`show()`／`close()` 會拋 `TypeError`；`<form method="dialog">` 在 [crates/dom_api/src/forms.rs](../../crates/dom_api/src/forms.rs) 直接 early return；`HTMLElement` 缺少 `popover` 與 `showPopover()`／`hidePopover()`／`togglePopover()`，`HTMLButtonElement`／`HTMLInputElement` 缺少 `popoverTargetElement`／`popoverTargetAction`，也尚未實作 `ToggleEvent`、light dismiss 與 `Escape` 關閉。

### 目標

- 建立文件級 Top Layer 堆疊與 `LayoutView` 獨立排版／繪製／反序 hit-test 管線，並修復 `position: fixed` + `backdrop-filter` 捲動錯位。
- 實作完整 `PseudoId::Backdrop`（含 `RuleIndex::backdrop` 延遲分桶、originating element 繼承、5-slot 動畫、`getComputedStyle` 與 DevTools 檢視）及 `:modal`／`:popover-open`／`:open` 偽類與 UA 樣式表規則。
- 落地 `inert` 屬性與 modal dialog 阻隔：在 hit-test（含 `document.elementFromPoint()`、偽元素與 SVG）像 `pointer-events: none` 穿透而不改變 `getComputedStyle`、`Painter::push_hit` 同步失效、阻擋焦點／`Tab`／`autofocus`／編輯與使用者輸入。
- 實作 `HTMLDialogElement`（`open`、`returnValue`、`closedBy`、`show()`、`showModal()`、`close(returnValue?)`、`requestClose(returnValue?)`）、`<form method="dialog">`、焦點與 `autofocus` 步驟、以及 `Escape`／`closedBy`（`closerequest`/`any`/`none`）觸發 `cancel` 後關閉。
- 實作 Popover API（`popover="auto"`／`"manual"`、`showPopover(options?)`、`hidePopover()`、`togglePopover(options?)`、`popoverTargetElement`、`popoverTargetAction`、`ToggleEvent`、ancestor popover 計算、light dismiss 與焦點還原）。
- 接通 DevTools `DOM.getTopLayerElements`、補上 `about:demo` 示範區塊與情境測試，並納管上游 `inert/`、`the-dialog-element/` 與 `popovers/` 適用 WPT。

### 不在範圍內

- CSS `overlay` 屬性、`@starting-style` 與 `transition-behavior: allow-discrete` 離散退場動畫（`display` 動畫與延遲移出 Top Layer 留待另案）。
- `popover="hint"` 與 `interestfor` 屬性。
- 暴露給腳本的 `window.CloseWatcher` 介面（本 RFC 先以規範等價的內部關閉堆疊處理 `<dialog>` 與 popover 的 `Escape`／`closedBy`／light dismiss）。
- Invoker Commands（`command`／`commandForElement`）與 CSS Anchor Positioning。
- 跨行程（OOPIF）子 frame 的 `inert` 傳遞（同行程 iframe 可查 `owner_element`；跨行程需擴充 `FrameReplicationState`，留待另案）。
- 擴充 `dom_wasm` 的 WIT 介面。

### 要解決或調整的 `docs/limitations.md` 條目

完成後更新 `docs/limitations.md` 中下列條目：

- `Bindings 和 DOM API`：
  - 移除 `<dialog>` 歸類於無行為 `HTMLElement`、`<form>` 沒有 `method="dialog"`、以及按鈕／輸入缺少 `popoverTargetAction`／`popoverTargetElement`、`HTMLElement` 沒有 `popover` 與 `inert` 不擋 focus 和點擊的描述；改記錄剩餘限制（無 `overlay` 離散退場動畫與 `@starting-style`、無 `popover="hint"`、無 `CloseWatcher` JS 介面、無跨行程 OOPIF `inert` 同步、僅對 JS 暴露未擴充 `dom_wasm` WIT）。
  - 順手修正既有的三處過時敘述（第 339 行「沒有 `clientInformation`」、第 404 行「也沒有 visual viewport 和它的 `scroll` 事件」、第 439 行「`ReadableStream` 放進 transfer list 是 `DataCloneError`」）。
- `Style`：補上 `:modal`、`:popover-open` 與 `::backdrop` 支援現況（排除 `overlay` 屬性與 `@starting-style`）。
- `WebDriver 和自動化`（DevTools 段落）：移除 `getTopLayerElements` 固定為空的限制，並於 `pseudo element` 清單補上 `::backdrop`。

## 設計概要

```html
<button popovertarget="menu" popovertargetaction="toggle">選單</button>
<div id="menu" popover="auto">
  點擊外部或按 Esc 會自動收合（light dismiss），且不受祖先 overflow: hidden 裁切。
</div>

<dialog id="confirm" closedby="any">
  <form method="dialog">
    <p>確定要送出嗎？</p>
    <input autofocus placeholder="自動取得焦點">
    <button value="cancel">取消</button>
    <button value="ok">確定</button>
  </form>
</dialog>

<style>
  dialog::backdrop {
    background: rgb(0 0 0 / 0.45);
    backdrop-filter: blur(4px);
  }
</style>
<script>
  const dialog = document.getElementById("confirm");
  dialog.addEventListener("close", () => console.log(dialog.returnValue));
  dialog.showModal(); // 進入 Top Layer，背景文件成為 inert；按 Esc 或點外部觸發 cancel 後關閉
</script>
```

當 `<dialog>` 透過 `showModal()` 開啟，或具有 `popover` 屬性的元素透過 `showPopover()`／invoker 按鈕開啟時：

1. 元素會依開啟順序進入文件的 Top Layer，永遠繪製在一般頁面（包含最高 `z-index`）之上，並脫離一切祖先裁切與濾鏡效果；`::backdrop` 緊貼繪製於其正後方。
2. Modal `<dialog>` 開啟期間，其子樹之外的所有節點（以及任何標記 `inert` 屬性的子樹）皆為 inert：滑鼠與指標點擊及 `elementFromPoint()` 直接穿透（不改變 `getComputedStyle(el).pointerEvents`），無法透過點擊、Tab 鍵或 `.focus()` 取得焦點，亦無法編輯。
3. 關閉 `<dialog>` 或 popover 時，依規範觸發對應事件（`beforetoggle`、`toggle`、`cancel`、`close`）並還原先前焦點。

## 詳細設計

### 1. DOM 狀態與生命週期（`crates/dom`）

- **守住 `Node == 56 bytes`**：不增加 `Node` 欄位；利用 `FormState::seen: Cell<u32>` 剩餘位元新增單調快取旗標 `INERT_SEEN`（與必要時之 `TOP_LAYER_SEEN`），讓無 `inert`／無 Top Layer 的頁面維持 O(1) 早退。
- **`DocumentData`（[crates/dom/src/lib.rs](../../crates/dom/src/lib.rs)、[crates/dom/src/window.rs](../../crates/dom/src/window.rs)）**：
  - `top_layer: HeapVector<Node>`、`top_layer_version: Cell<u64>` 與 `modal_dialog: Member<Node>`（依進入順序保存目前位於 Top Layer 的元素與最上層 modal `<dialog>`，並提供版本號供 `BoxTree` 與 DevTools 偵測）。
  - `auto_popover_list: HeapVector<Node>` 與 `popover_hide_depth: Cell<u32>`（追蹤開啟中的 `auto` popover 堆疊，供 ancestor popover、light dismiss 與關閉中重入保護判斷）。
  - `close_watchers: LocalExternal<RefCell<CloseWatcherStack>>`（實作 HTML §6.6.7 內部關閉堆疊與 user activation 防濫用，共用服務 `<dialog>` 與 `popover="auto"`）。
  - `sequential_focus_starting_point: Member<Node>`（實作 HTML §6.6.3 循序焦點導覽起點）。
- **`ElementData`（[crates/dom/src/style.rs](../../crates/dom/src/style.rs)、[crates/dom/src/top_layer.rs](../../crates/dom/src/top_layer.rs)）**：
  - 惰性掛載統一的 `TopLayerData`（整合 `<dialog>` 的 `is_modal`、`return_value`、`previously_focused`、合併 `toggle` 任務狀態、`close_watcher_id`、`requesting_close`，與 Popover 的 `PopoverState`、`invoker`、`popover_previously_focused`、獨立合併 `toggle` 任務［含 `DETACHED_TOGGLE_BIT` 保留聚焦期間移除 `popover` 屬性時的雙任務順序］與 `popover_target_element`），對未曾作為 dialog／popover／invoker 的元素零記憶體配置。
- **事件與狀態失效**：
  - `AttributeChanges::states: u32` 新增 `MODAL` 與 `POPOVER_OPEN` 位元；`open`／`popover`／`inert` 屬性與 Top Layer 狀態變更時同步透過既有 `state_changed`／`style.rs` 路徑標記失效。
  - 新增 `ToggleEventData`（`old_state`、`new_state`、`source: Member<Node>`）掛於 `Event::data`，並於 [crates/dom/dictionary_members.txt](../../crates/dom/dictionary_members.txt) 補上 `force`、`newState`、`oldState`（`source` 與 `onbeforetoggle`/`oncancel`/`onclose`/`ontoggle`、`beforetoggle`/`cancel`/`close`/`toggle` 事件名稱皆已存在）。
  - `ElementAnimationsData`（[crates/dom/src/animations.rs](../../crates/dom/src/animations.rs)）由 4-slot 擴充為 5-slot（`None`、`Before`、`After`、`Marker`、`Backdrop`）。
  - `Cx::is_inert(node)`：以 `INERT_SEEN` 與 `topmost_modal_dialog` 做 O(1) 早退，啟用時沿 inclusive flat-tree 祖先檢查 `inert` 屬性與是否位於 `topmost_modal_dialog` 子樹之外（並於同行程 `<iframe>` 檢查其 `owner_element`）。

### 2. CSS、ComputedStyle 與 Style 管線（`crates/css`、`crates/computed_style`、`crates/style_resolver`、`crates/style`）

- **`ComputedStyle` 1-byte inline 繼承 `inert` 旗標（0 bytes 成長）**：
  - 比照 [crates/computed_style/src/lib.rs](../../crates/computed_style/src/lib.rs) 既有的 `inside_blocking_wheel_event_handler: bool`，於其緊鄰的 1-byte padding 位置放入 `is_inert: bool`（由 `style/src/lib.rs` 與 `style/src/parallel.rs` 結合 DOM `[inert]` 屬性與 `modal_dialog` 狀態往下傳遞，使 `<div inert><dialog>` 在 `showModal()` 時仍正確維持 inert，而未受 `[inert]` 祖先包住的 `modal_dialog` 清除 modal 阻隔並向下繼承）。
  - 同步納入 `inherited!`、`PartialEq`、`from_inherited_and_non_inherited`、`hash_inherited_summary`（`word3` 尚有空位）、`StyleDifference::between`（歸類為 `Paint` 級，不觸發 layout 重排）以及 `style/src/parallel.rs` 的 `FlatTree` 快照；`getComputedStyle().pointerEvents` 與 `userSelect` 維持原值不變。
- **偽類與偽元素**：
  - 新增 `:modal` 與 `:popover-open`（同步更新 `css::selector::PseudoClass`、`style::matcher::SimplePseudoClass`、`StyleElement`、`DomMatchElement`、`FlatTree::pseudo_bits`［30/32 bits，仍落在 `u32` 內］、`invalidation.rs` 與 `dom/src/probe.rs`）。
  - 擴充 `:open` 讓開啟中的 `<dialog>` 與 `popover`（不限 `is_form_or_disclosure`）皆正確匹配。
  - 新增 `PseudoId::Backdrop`、`PseudoStyles::backdrop`、`StyleTarget::Backdrop` 與專用延遲 bucket `RuleIndex::backdrop`（僅當元素位於 Top Layer 時掃描與 cascade）。
  - 在 `style_resolver/src/cascade.rs`、`style/src/lib.rs`、`style/src/parallel.rs`、`dom_api/src/animation.rs`、`dom_api/src/computed_style.rs` 與 DevTools `dom_agent.rs`／`css_agent.rs` 同步放行 `PseudoId::Backdrop`（不要求 `content != None`、繼承 originating element、套用 ICB 語意 blockify）。
  - Top Layer 元素在 `StyleAdjuster` 依 CSS Position 4 強制 `float: none`、blockify、建立 stacking context，且若 `position` 非 `fixed`/`absolute` 則調整為 `absolute`。
- **UA Stylesheet（[crates/style_resolver/resources/html.css](../../crates/style_resolver/resources/html.css)）**：
  - 補上 HTML 規範的 `dialog:not([open]) { display: none; }`、`dialog` 預設邊框／padding／背景色、`dialog:modal`（`position: fixed; inset-block: 0; inset-inline: 0; max-width: calc(100% - 6px - 2em); max-height: calc(100% - 6px - 2em); overflow: auto; margin: auto;`）、`dialog::backdrop`（`background: rgb(0 0 0 / 0.1);`）、`[popover]`（`position: fixed; inset: 0; width: fit-content; height: fit-content; margin: auto; border: solid; padding: 0.25em; overflow: auto; color: CanvasText; background-color: Canvas;`）、`[popover]:not(:popover-open):not(dialog[open]) { display: none; }` 與 `::backdrop`（`position: fixed; inset: 0;`）。
  - 同步留意 [crates/style/src/rule_index.rs](../../crates/style/src/rule_index.rs) 的 UA subject attribute 單元測試（`ua_stylesheet_empties_other_and_uses_only_known_subject_attrs`），確保 `[popover]`／`[open]` 規則不破壞既有屬性 bloom 假設或同步更新已知集合。

### 3. Layout、Paint、Hit-test 與 Compositor（`crates/layout`、`crates/paint`、`crates/compositor`、`crates/renderer`）

- **`LAYOUT_VIEW` 獨立掛載 Top Layer（[crates/layout/src/tree_builder.rs](../../crates/layout/src/tree_builder.rs)、[crates/layout/src/lib.rs](../../crates/layout/src/lib.rs)）**：
  - 正常 DOM `collect` 遇到位於 `Document::top_layer` 的元素時直接跳過，不掛在 DOM 父盒下。
  - `LAYOUT_VIEW`（index 0）在 `RootElement`（index 0）之後，依文件 Top Layer 順序掛載每個可見 Top Layer 元素（檢查其 flat-tree 祖先皆非 `display: none`）：先建立其 `::backdrop` box（若樣式存在且非 `display: none`），再建立元素本體 box。
  - 增量更新 `BoxTree::update`：區分元素在 DOM 樹的 `flat_tree_parent` 與實際 `LayoutBox::parent == LAYOUT_VIEW`；當 Top Layer 清單變動、元素進出 Top Layer、其祖先 `display: none` 狀態改變或 `::backdrop` 樣式變動時，透過 `LAYOUT_VIEW` 的專用更新路徑重建／清理 Top Layer box（由 debug build 全量 `BoxTree` 對比交叉驗證）。
- **Paint 與 Hit-test（[crates/paint/src/lib.rs](../../crates/paint/src/lib.rs)、[crates/paint/src/hit_test.rs](../../crates/paint/src/hit_test.rs)）**：
  - `BoxFragment` 在 `LayoutView` 層記錄獨立的 Top Layer fragment 清單（不進入 `stacking_children` 的 `z-index` 排序，守住 `assert_stacking_children_as_walked` 斷言）。
  - `PrePaint` 以 root／viewport property tree 狀態走訪 Top Layer（不受原 DOM 祖先 `overflow`/`clip-path`/`transform`/`opacity`/`filter` 影響）。
  - `Painter::document` 先繪製完整 root stacking context，再依 Top Layer 順序繪製每個 `[::backdrop, element]`；`hit_test` 反序優先測 Top Layer 再測 root stacking context。
  - `hit_test::hittable(style)` 改為 `style.is_visible() && style.pointer_events != PointerEvents::None && !style.is_inert()`，且 `Painter::push_hit` 同步受 `hittable` 控制，使 `inert` 元素（含其偽元素與 SVG）在滑鼠／指標事件與 `document.elementFromPoint()` 中完全穿透、不污染 `getComputedStyle`。
- **Compositor 捲動修復（[crates/compositor/src/layer_tree_host_impl.rs](../../crates/compositor/src/layer_tree_host_impl.rs)）**：
  - 將 `fixed` 旗標（或 viewport scroll 補償）正確納入 render surface 與 `backdrop_filter_bounds` 計算，確保頁面捲動後開啟帶 `backdrop-filter` 的 `position: fixed` 元素與 `::backdrop` 準確對齊 viewport。
- **DevTools（[crates/renderer/src/render_thread/dom_agent.rs](../../crates/renderer/src/render_thread/dom_agent.rs)、[crates/renderer/src/render_thread/css_agent.rs](../../crates/renderer/src/render_thread/css_agent.rs)）**：
  - 接通 `DOM.getTopLayerElements` 回傳目前文件 Top Layer 的 `nodeIds`，並於 `DOM`/`CSS` agent 加入 `PseudoId::Backdrop` 檢視與動畫查詢。

### 4. `<dialog>`、Popover API、焦點與輸入（`crates/dom_api`、`crates/dom_js`、`crates/dom_wasm`）

- **`HTMLDialogElement`（[crates/dom_api/src/dialog.rs](../../crates/dom_api/src/dialog.rs)、[crates/dom_api/src/interfaces.rs](../../crates/dom_api/src/interfaces.rs)）**：
  - 實作 `open`、`returnValue`、`closedBy`（`"any"`／`"closerequest"`／`"none"`，預設自動對應 modal→`closerequest`、non-modal→`none`）、`show()`、`showModal()`、`close(returnValue?)`、`requestClose(returnValue?)`。
  - `show()` 與 `showModal()` 皆檢查連線與狀態條件，同步隱藏非祖先開啟中 `"auto"` popovers；`showModal()` 進入 Top Layer、設為 modal、派發 `beforetoggle`／排程合併 `toggle`、更新 inertness、註冊內部 `CloseWatcherStack` 並執行 dialog focusing steps（優先選 `<dialog>` 內第一個 `autofocus` 候選，否則選第一個可聚焦後代或 `<dialog>` 本身，支援 `delegatesFocus`；記錄原焦點元素供關閉時不捲動還原）。
  - `close()` 移出 Top Layer（若同時為開啟中 popover 則保留 Top Layer 直到 popover 關閉）、移除 `open` 屬性、還原 inertness、選擇性設定 `returnValue`、還原焦點、排程 `close` 事件與 `toggle` 事件；移除出 DOM 樹時同步退出 Top Layer 與清理狀態。
  - `requestClose()` 與 `Escape` 鍵／`closedBy="any"` 點擊外部（經 `paint::HitTestResult::hit_backdrop` 精準區分 `::backdrop` 與 `<dialog>` 本體／溢位子元素）先派發可取消的 `cancel` 事件（依 user activation 規則決定是否允許取消），未取消時呼叫 `close()`。
- **`<form method="dialog">`（[crates/dom_api/src/forms.rs](../../crates/dom_api/src/forms.rs)）**：
  - `submit_form` 在偵測 `method == "dialog"` 時，於 `host.mutate` 外找尋最近的祖先 `<dialog>`，依 submitter 取得 `returnValue`（按鈕 `value` 或 `<input type=image>` 座標／值）並執行關閉流程。
- **Popover API（[crates/dom_api/src/popover.rs](../../crates/dom_api/src/popover.rs)、`HTMLElement`、`HTMLButtonElement`、`HTMLInputElement`、`ToggleEvent`）**：
  - `HTMLElement.popover` 屬性反射（無屬性為 `null`；空字串與 `"auto"` 正規化為 `"auto"`；`"manual"` 為 `"manual"`；其餘無效值反映為 `"manual"`），`showPopover(options?)`、`hidePopover()`、`togglePopover(options?)`（支援 boolean 或 `TogglePopoverOptions { source, force }`）。
  - `popoverTargetElement`（element reference 反射，遵守 shadow tree scope 規則）與 `popoverTargetAction`（`"toggle"`／`"show"`／`"hide"`，預設 `"toggle"`）。
  - 放寬 [crates/dom/src/input.rs](../../crates/dom/src/input.rs) 與 [crates/dom_api/src/activation.rs](../../crates/dom_api/src/activation.rs)，讓具 `popovertarget` 的 `<button>` 與 `<input type="button|submit|reset|image">` 具備活化行為並觸發對應動作（同時阻止位於 invoker 按鈕內的巢狀 popover 再次觸發父按鈕）。
  - 依現代 HTML §6.12.2 順序執行開啟流程（`beforetoggle` → 重檢連線與狀態並防重入關閉中開啟 `"auto"` → 計算 topmost popover ancestor 並隱藏非祖先 `"auto"` popovers → 再次重檢 → 進入 Top Layer 與 `auto_popover_list`／`CloseWatcherStack` → `focus_popover` → 排程合併 `toggle` 並處理 `ToggleEvent.source` 的 legacy shadow retargeting）。
  - Light dismiss：於 [crates/dom_api/src/input.rs](../../crates/dom_api/src/input.rs) 的 `FrameMouse::mouse_down` 於 `pointerdown` 後記錄仍連線的點擊目標，於 `mouse_up` 的 `pointerup` 前依序執行 popover light dismiss 與 `<dialog closedby="any">` light dismiss；`Escape` 鍵統一由 `CloseWatcherStack` 處理最上層關閉目標。
- **焦點與 `autofocus`（[crates/dom_api/src/focus.rs](../../crates/dom_api/src/focus.rs)）**：
  - `is_focusable_area`、`focus()`、`mouse_focus`、`focus_fixup`（元素成為 inert 或 `visibility: hidden` 時自動失焦）皆尊重 `Cx::is_inert()`；`collect_focus_scope` 實作遞迴的 invoker-scoped popover 焦點導覽、shadow root／`<slot>` scope、`delegatesFocus` 與 `sequential_focus_starting_point`。
  - `autofocus_inserted` 排除位於 `<dialog>` 內的候選（交由 dialog 開啟時的 focusing steps 處理）。
- **`dom_wasm` 邊界**：
  - 所有新介面與成員僅對 JS 暴露，`machopo:dom` WIT 僅補齊 1 行型別別名 `type html-dialog-element = node;`（零新增 WIT 函式），於 [crates/dom_wasm/tests/it/wit.rs](../../crates/dom_wasm/tests/it/wit.rs) 按 `INTERFACES` 順序加入 `HTMLDialogElement` 與 `ToggleEvent`。

### 測試

- **單元與引擎測試**：
  - `dom`：`top_layer` 增刪排序、`Cx::is_inert()`（含 shadow DOM slot、`<div inert><dialog>` 巢狀、O(1) 早退）、`DocumentData` 狀態與 `Node == 56 B` 靜態斷言。
  - `computed_style` / `style`：`ComputedStyle <= 176 B`、`inert_flags` 繼承與 `hash_inherited_summary`、`PseudoId::Backdrop` 延遲分桶與繼承、`:modal`／`:popover-open`／`:open` 單執行緒與平行路徑交叉驗證。
  - `layout` / `paint` / `compositor`：Top Layer 掛載於 `LAYOUT_VIEW`（逃脫祖先 `overflow: hidden`/`transform`/`opacity`/`z-index`）、`BoxTree::update` 進出 Top Layer 增量對比、`::backdrop` 與 `<dialog>` 繪製順序與反序 hit-test、`inert` 穿透 hit-test 與 `elementFromPoint`、以及捲動頁面下 `position: fixed` + `backdrop-filter` 像素測試。
  - `dom_js` / `dom_api` / `shell`：`HTMLDialogElement` 完整 API、`<form method="dialog">`、`closedBy`／`Escape`／`cancel`／`close`、焦點還原與 `autofocus`、Popover `auto`/`manual` 堆疊、invoker 按鈕、light dismiss、DevTools `DOM.getTopLayerElements` 與 `CSS.getMatchedStylesForNode` `::backdrop`。
- **上游 WPT（本機跑 `scripts/test.py wpt` 並納管適用檔案）**：
  - 第 1 階段：`inert/`（31 支，排除依賴 `window.find()`／滑鼠選字／resize handle 的項目並註明）。
  - 第 2 階段：`html/semantics/interactive-elements/the-dialog-element/`（納管適用檔案，排除依賴 `overlay`／`CloseWatcher`／`anchor`／`popover="hint"` 的項目）並收斂既有 `.ini`（`interfaces.html`、`reflection-misc.html`、`autofocus-dialog.html`、`dialog-animation.html`、`dialog-backdrop-animation.html`、`inert-while-transitioning-to-display-none.html`）。
  - 第 3 階段：`html/semantics/popovers/`（納管適用檔案，排除依賴 `popover="hint"`／`interestfor`／`overlay`／`anchor`／`commandfor` 的項目）。
- **Demo 與情境測試**：
  - 第 3 階段於 [resources/demo.html](../../resources/demo.html) 新增 `#dialog-popover-demo` 區塊與 `dialog-popover` 情境測試（置於 `tests/scenarios/`），驗收真實繪製、開啟 modal dialog（含 `::backdrop` 模糊）、按 `Esc` 關閉與點擊外部 light dismiss popover。
- **Mutation test 與靜態檢查**：
  - 三個階段各自撰寫並執行暫存 mutation spec，完成全份 RFC 時將結果記於 `progress.md` 並刪除 spec；每段收尾執行 `cargo fmt --check`、`scripts/sanity.py`、`cargo clippy --workspace --all-targets -- -D warnings` 與 `cargo test --workspace --no-fail-fast`。因新增 GC 物件欄位與型別，merge 回 `main` 後於 CI 手動觸發 `nightly.yml` 驗證 GC。

### 分階段

1. **第 1 階段：Top Layer 渲染管線、`::backdrop`、`inert` 行為與 CSS 偽類／UA 樣式**
   - `dom` Top Layer 堆疊與 `Cx::is_inert()`、`ComputedStyle` 1-byte inline `inert_flags`、`PseudoId::Backdrop` + `RuleIndex::backdrop` + 5-slot 動畫表、`:modal`／`:popover-open`／`:open` 與 `html.css` UA 規則。
   - `LAYOUT_VIEW` 獨立掛載與增量 `BoxTree::update`、`PrePaint`／`Painter`／`hit_test` Top Layer 與 `inert` 穿透、修復 compositor `fixed` + `backdrop-filter` 捲動錯位、接通 DevTools `DOM.getTopLayerElements` 與 `::backdrop`。
   - `inert` 接線至 `focus.rs`／`input.rs`／`editing.rs`，納管 `inert/` WPT，完成第 1 階段單元測試與 mutation test。
2. **第 2 階段：`<dialog>`（`HTMLDialogElement`）、`<form method="dialog">`、`ToggleEvent`、`Escape`／`closedBy` 與焦點管理**
   - `HTMLDialogElement` 全套成員與 `ToggleEvent`、`<form method="dialog">`、dialog 焦點與 `autofocus` 步驟、`Escape` 與 `closedBy` 關閉流程、離樹清理。
   - 納管 `the-dialog-element/` 適用 WPT 並收斂既有 `.ini`，完成第 2 階段整合測試與 mutation test。
3. **第 3 階段：Popover API（`auto`／`manual`）、Light Dismiss、Invoker、`about:demo` 情境與文件收尾**
   - `HTMLElement` popover 成員與方法、`HTMLButtonElement`/`HTMLInputElement` invoker 反射與活化行為、ancestor popover 堆疊與 light dismiss、`ToggleEvent` 合併與 `source`、離樹清理與焦點還原。
   - 納管 `html/semantics/popovers/` 適用 WPT，補上 `about:demo` 與 `dialog-popover` 情境測試，刪除暫存 mutation spec，更新 `docs/limitations.md`、`docs/architecture.md` 與相關 crate README 完成收尾。

## 缺點

- `BoxTree::update` 需維護「DOM `flat_tree_parent` vs `LAYOUT_VIEW`」的雙父節點增量邏輯，增加 `tree_builder.rs` 的狀態邊界（但可由 debug build 全量對比檢查守住）。
- `PseudoId` 擴充為 5-slot 會同步修改 6 處固定長度陣列與 `dom::StyleTarget`。
- 開啟或關閉 modal `<dialog>` 時，因 `ComputedStyle` 攜帶繼承的 `inert_flags`，需重算文件 style（僅觸發 `Paint` 級差異、不重排 layout，且僅發生於彈窗開關瞬間）。
- 不含 `overlay` 屬性與 `@starting-style` 意味著依賴離散過渡做退場動畫的 `<dialog>`／`popover` 會立即消失（收錄於 `docs/limitations.md`）。

## 理由和其他做法

- **範圍（`0-1`）**：不選拆成兩份 RFC（`0-1B`）以免重複修改 Top Layer、`ToggleEvent`、`input.rs` 與 `activation.rs`；也不選納入 `overlay` 與 `CloseWatcher`（`0-1C`）以避免在缺乏 `display` 動畫與 `@starting-style` 的前提下過度膨脹範圍。
- **Top Layer 管線位置（`0-2`）**：不選留在原 DOM 父盒靠 Taffy OOF hoisting 抽出（`0-2B`），避免改動 Taffy 包含塊規則並破壞 `out_of_flow` 與 `assert_stacking_children_as_walked` 斷言；採 `LAYOUT_VIEW` 獨立掛載（`0-2A`）與 Blink LayoutNG 完全同構。
- **`::backdrop` 完整性（`0-3`）**：不選略過動畫支援的精簡版（`0-3B`），一次補齊 5-slot 即可直接通過既有 `dialog-backdrop-animation.html` WPT 且零非 Top Layer 熱路徑成本。
- **`inert` 計算位置（`0-4`）**：實測上游 WPT（`inert-computed-style.html`、`inert-svg-hittest.html`、`inert-pseudo-element-hittest.html`）確認 `inert` 必須讓 hit-test 與 `document.elementFromPoint()` 穿透而不改動 `pointer-events` 計算值；machopo 的 `hit_test` 與 `Painter::push_hit` 皆只讀 `ComputedStyle`，因此不選純 `dom` 查詢（`0-4A`），改採與既有 `inside_blocking_wheel_event_handler` 一致的 `ComputedStyle` 1-byte inline 繼承旗標（0 bytes 成長）搭配 `dom::Cx::is_inert()` 處理未 layout 情境（`0-4B`）。
- **分階段（`0-5`）**：不選拆成 4 段（`0-5B`），讓每一個階段都有完整端對端可驗證的視覺／WPT 里程碑。

## 先例

- **Chromium / Blink**：
  - `Document::top_layer_elements_` 維護 Top Layer 順序；LayoutNG 將 Top Layer 元素與 `LayoutBackdrop` 直接掛於 `LayoutView` 下排版，`PaintLayerStackingNode` 於 root stacking context 之後獨立繪製、hit-test 反序優先。
  - `kPseudoIdBackdrop`（Chrome 122+）繼承 originating element，支援 CSS 變數、`getComputedStyle` 與動畫。
  - `ComputedStyle::IsInert()` 為非 CSS 暴露的繼承內部旗標，讓 `LayoutObject::VisibleToHitTestRequest()` 穿透 inert 元素而不改變 `pointer-events` 計算值。
  - `HTMLDialogElement` 與 `PopoverData` 共用 Top Layer 與焦點還原機制。
- **差異**：machopo 尚未實作 CSS `overlay` 屬性、`@starting-style`、`popover="hint"`、`CloseWatcher` JS API、跨行程 OOPIF `inert` 傳遞與 `dom_wasm` WIT 匯出，皆將於完成後明載於 `docs/limitations.md`。

## 已決定的事項

以下皆於 **2026-12-12** 確認：

- **`0-1A`（功能範圍）**：納入 Top Layer、`::backdrop`、`inert`、`<dialog>`（含 `closedBy`、`requestClose()`、`<form method="dialog">`、`Escape` 關閉、焦點與 `autofocus`）、Popover API（`auto`/`manual`、invoker、`ToggleEvent`、light dismiss）、CSS `:modal`／`:popover-open`／`:open` 與 DevTools `DOM.getTopLayerElements`；排除 CSS `overlay`／`@starting-style`、`popover="hint"`、`CloseWatcher` JS 介面、Invoker Commands 與 Anchor Positioning。
- **`0-2A`（Top Layer 管線位置）**：在 `LAYOUT_VIEW` 下獨立掛載 Top Layer 與 `::backdrop`，與普通 DOM 子樹及 `stacking_children` 的 `z-index` 排序完全分離，並同步修復 compositor `position: fixed` + `backdrop-filter` 捲動補償。不選原 DOM 父盒 OOF hoisting（`0-2B`）。
- **`0-3A`（`::backdrop` 設計）**：實作完整 `PseudoId::Backdrop`、專用延遲 bucket `RuleIndex::backdrop`、originating element 繼承、5-slot 動畫表、`getComputedStyle` 與 DevTools 支援。不選無動畫精簡版（`0-3B`）。
- **`0-4B`（`inert` 架構）**：比照 `ComputedStyle::inside_blocking_wheel_event_handler`，在 `ComputedStyle` 既有 padding 內放 1-byte inline 繼承 `inert` 旗標（0 bytes 成本，區分 `[inert]` 屬性與 modal 阻隔），驅動 `hit_test::hittable`、`Painter::push_hit` 與 `StyleDifference::Paint`，並搭配 `dom::Cx::is_inert()` 供 `focus.rs`／`editing.rs` 在未 layout 或 `display: none` 時直接判斷。不選純 `dom` 查詢（`0-4A`），以避免破壞 `paint` 只讀 `ComputedStyle` 與 hit-test 穿透／快取失效的一致性。
- **`0-5A`（`dom_wasm` 與分階段）**：僅對 JS 暴露（`dom_wasm` WIT 零擴張），零新增 `unsafe` 與外部 crate，分 3 階段實作（1：Top Layer／`::backdrop`／`inert`／CSS／compositor／DevTools；2：`<dialog>`／`ToggleEvent`／`<form method="dialog">`／焦點；3：Popover API／light dismiss／invoker／demo 情境與收尾）。不選拆為 4 段（`0-5B`）。
- **`2-1A`（內部關閉堆疊與濫用防護）**：在 `dom::DocumentData` 實作精簡的內部關閉請求堆疊（HTML §6.6.7 的 groups 堆疊 + user activation 濫用防護，不對 JS 暴露 `window.CloseWatcher`），同時服務第 2 階段 `<dialog>`（含 non-modal `closedby` 與 `closedby="none"` 擋下層）與第 3 階段 Popover `auto`。不選無群組／無濫用防護的簡易清單（`2-1B`）。
- **`2-2A`（`closedBy="any"` 的 `::backdrop` 判定）**：在 `paint::HitTestResult`、`dom_api::Hit` 與 `renderer::Frame::hit_test` 加入 `hit_backdrop: bool`（對齊 Blink `HitTestResult::InnerPossiblyPseudoNode()->IsBackdropPseudoElement()`），精準區分點擊 `::backdrop` 與點擊 `<dialog>` 自身／突出子元素。不選用 `bounding_client_rect` 幾何反推（`2-2B`）。
- **`2-3A`（第 2 階段 WPT 納管範圍）**：本階段納管 `html/semantics/interactive-elements/the-dialog-element/` 中不依賴範圍外功能之行為測試與 top-layer／`::backdrop`／centering reftest，補納 `inert/inert-with-modal-dialog-001/002/003.html`，並收斂既有 `.ini`（`interfaces.html`、`reflection-misc.html`、`autofocus-dialog.html`、`dialog-animation.html`、`dialog-backdrop-animation.html`）；排除依賴 Popover API（第 3 階段）、`overlay`、`CloseWatcher` JS API、`commandfor`、`moveBefore` 與未實作元素之測試。不將 reftest 延至第 3 階段（`2-3B`）。
- **`3-1A`（Popover Invoker-Scoped 焦點導覽）**：將 `dom_api::focus::navigation_order` 重構為遞迴的焦點導覽 scope（對應 Blink `ScopedFocusNavigation::OwnedByPopoverInvoker`）：在原 DOM 位置略過由 invoker 開啟的 popover，走訪到 invoker 後立即展開該 popover 子 scope（支援巢狀、disabled invoker 佔位與防環狀），並一併補齊 shadow root／`<slot>` 焦點 scope；無 Top Layer 頁面採 O(1) 早退零額外成本。不選僅做 `[autofocus]`／焦點復原而維持平鋪 DOM 順序（`3-1B`）。
- **`3-2A`（`popover="auto"` 關閉堆疊與 Light Dismiss 整合）**：於 `dom::DocumentData` 維護 `auto_popover_list` 處理 `auto` popover 階層與共同祖先，同時讓每個開啟中的 `auto` popover 註冊 `CloseWatcherTarget::Popover` 進共用 `CloseWatcherStack`（`manual` 不註冊），並於 `FrameMouse` 統一協調 popover 與 `<dialog closedby="any">` 的 `Escape`／light dismiss；`showModal()` 同步呼叫 `hide_all_popovers_until(None)`。不選與 `CloseWatcherStack` 分離的獨立清單（`3-2B`）。
- **`3-3A`（第 3 階段 WPT、情境測試與文件收尾）**：納管 `html/semantics/popovers/` 適用行為測試與 reftest（排除 `popover="hint"`／`interestfor`、Anchor Positioning、`command`/`commandfor`、`overlay`、touch／`contextmenu` 與 ARIA `minimum-role`），並補納第 2 階段延後的 5 份 `<dialog>`+Popover 測試；於 `resources/demo.html` 加入 `#dialog-popover-demo` 並新增 `tests/scenarios/dialog-popover.txt` 實跑驗證；收尾移除暫存 `mutate-stage*.toml` 並同步更新 `docs/limitations.md`、`docs/architecture.md` 與相關 crate README。不選精簡納管並略過 reftest 與 demo 情境（`3-3B`）。

## 待決定

無。

## 之後的可能

- 補上 CSS `overlay` 屬性、`@starting-style` 與 `transition-behavior: allow-discrete`，支援 `<dialog>`／`popover` 進退場過渡動畫。
- 補上 `window.CloseWatcher`、`popover="hint"`、Invoker Commands（`command`／`commandForElement`）與 CSS Anchor Positioning。
- 透過 `FrameReplicationState` 將父文件 `inert` 狀態同步至跨行程 OOPIF 子 frame。
- 補上 `Element.moveBefore()` 保留 Top Layer modal dialog 與 popover 狀態（對齊既有 `moveBefore/` WPT metadata）。

# RFC 0227：一般網頁文字滑鼠選取、跨 Shadow 選取與 `contenteditable` 編輯

- 開始日期：2026-12-17
- 狀態：✅ 已完成：2026-12-17（驗收與各階段檢查見 [`progress.md`](progress.md)）
- 細節：無

## 摘要

本 RFC 在既有文字控制項編輯（[RFC 0208](../0208-text-control-editing/README.md)）、`Selection`/`Range`、`HTMLElement.innerText`（[RFC 0213](../0213-inner-text-send-beacon-navigator-plugins/README.md)）與既有繪製基礎之上，完整補齊一般網頁文字的滑鼠／鍵盤選取複製、跨 Shadow Boundary 選取與 `contenteditable` 核心互動編輯，全案維持純 safe Rust、零新增 `unsafe`、零新增外部 crate、零新增 `legacy_unbounded`、`dom_wasm` WIT 零擴張，且不動 `compositor`/`viz` 像素邏輯。

2026-12-17 逐條確認採用 **`1A`、`2A`、`3A`、`4A`、`5A`、`6C`**（分 5 個獨立階段實作）：

1. **編輯範圍邊界（`1A`）**：完整一般頁面文字選取 ＋ `contenteditable="true"` 與 `"plaintext-only"` 實用核心編輯（打字、NBSP 空白保護、Enter 拆段／`Shift+Enter` `<br>`、跨節點刪除與段落合併、視覺行鍵盤導覽、純文字剪貼簿、系統 IME、`InputEvent.getTargetRanges()` 與 `dataTransfer`、有界 DOM Undo/Redo）；延後已棄用的 `document.execCommand`、`document.designMode` 與 `text/html` 富文字剪貼簿。
2. **跨節點 Hit-Test、`user-select` 與 `selectstart`（`2A`）**：沿用 `paint::hit_test`＋`Geometry::content_point`＋`TextFragment::offset_for_x` 新增跨節點 `position_for_point`（支援行尾空白夾齊與 replaced 元素前後映射）；完整實作 `user-select`（`auto`/`text`/`none`/`all`）、可取消 `selectstart`、跨相鄰 inline 節點雙擊選詞、三擊選段與拖曳 I-beam 游標。
3. **排版感知 `Selection.toString()` 與 `Selection.modify()`（`3A`）**：複用 `crates/layout/src/inner_text.rs` 規則擴充範圍裁切序列化，供 `Selection.toString()` 與一般頁面 `Cmd/Ctrl+C` 共用（排除不可見與 `user-select: none`、折疊空白並輸出段落換行）；實作 `Selection.modify()` 複用同一套鍵盤游標移動引擎。
4. **跨 Frame／跨 OOPIF 單一活躍選取與 `TextInputState`（`4A`）**：新增 2 則固定 0-byte payload 有界 IPC 訊息（`SelectionFocusClaimed`、`ClearSelection`）維持每分頁單一活躍使用者選取；補齊同行程子 iframe 游標與 IME 底線繪製；擴充 `FrameView::text_input_state` 涵蓋 `contenteditable` editing host（複用既有 `UpdateTextInputState` 零改線材），自動接通系統 IME 與解除 macOS `Cmd+←/→` 衝突；打通一般頁面 `Cmd/Ctrl+A` 全選與 `Cmd/Ctrl+C` 複製（複用既有 `ClipboardToken` 零改剪貼簿 IPC）。
5. **`contenteditable` DOM 編輯引擎、空行高度與 DOM Undo/Redo（`5A`）**：採「外層管線共用、底層資料模型與 `<input>`/`<textarea>` 分離」架構；於 `crates/layout` 實作空 editing host／空段落單行高度（`HasLineIfEmpty`）；補齊 `InputEvent.getTargetRanges()` 與 `dataTransfer`；實作有界 DOM Undo/Redo 交易日誌；泛化 `CompositionState` 支援 `contenteditable` 系統 IME 與底線繪製。
6. **拖曳自動捲動與跨 Shadow Boundary 選取（`6C`）**：新增 `RenderThread` ~50 ms 拖曳自動捲動計時器（同時服務一般頁面與 `<textarea>`）；將 `dom::Selection` 升級為支援跨 Shadow Boundary 的雙軌表示並實作 `Selection.getComposedRanges()`，一次收斂 `selection/idlharness.window.js` 與 `selection/shadow-dom/` WPT。

## 動機

現況（2026-12-17，`main`）：

- **一般網頁文字無法滑鼠選取與複製**：`crates/dom_api/src/input.rs` 僅處理 `<input>`／`<textarea>` 的滑鼠選取，點擊或拖曳一般網頁段落完全不會產生 `Selection`，`Cmd/Ctrl+A` 與 `Cmd/Ctrl+C` 在一般頁面上亦不會全選或複製 `document.getSelection()`；`user-select` 僅影響 `cursor: auto` 的 I 形游標與反白繪製；`selectstart` 只註冊名稱未曾派發；`Selection.toString()` 直接輸出原始 DOM 字串，會夾帶 HTML 原始碼縮排空白、`display: none` 與 `user-select: none` 文字且段落無換行；跨 frame／跨 OOPIF 切換選取時不會清除原 frame 的選取。
- **跨 Shadow Boundary 選取與標準方法缺口**：`crates/dom_api/src/selection.rs` 的 `ordered()` 在端點跨 tree scope 時會直接收合選取，且缺少 `Selection.getComposedRanges()` 與 `Selection.modify()`（造成 `selection/idlharness.window.js` 與 `selection/shadow-dom/` 持續失敗）。
- **`contenteditable` 只能 focus 不能編輯**：`crates/dom/src/editing.rs` 已實作 `ContentEditable`、`:read-write`、`is_editing_host` 與 focus 定位，`crates/paint/src/lib.rs` 亦已能繪製一般 `::selection` 與收合 caret，但鍵盤打字／刪除／換行／剪下貼上／Undo-Redo、`UpdateTextInputState` 與系統 IME 全部綁死在 `is_text_editable`（`<input>`/`<textarea>`）；`InputEvent` 缺少現代富文字編輯器（ProseMirror／TipTap／CodeMirror 6／Lexical）必用的 `getTargetRanges()` 與 `dataTransfer`；空的 `<div contenteditable></div>` 高度為 0（缺少 `HasLineIfEmpty`）無法點擊與顯示游標；且 `crates/renderer/src/frame_view.rs` 尚未收集同行程子 iframe 內的游標與 IME 底線。

### 目標

1. 讓一般網頁文字具備與 Chrome 一致的滑鼠點擊／拖曳／Shift+點／雙擊／三擊選取、拖曳自動捲動、`user-select`、`selectstart`、`Cmd/Ctrl+A`/`C`、排版感知 `Selection.toString()` 與每分頁跨 OOPIF 單一活躍選取。
2. 完整支援跨 Shadow Boundary 選取與 `Selection.getComposedRanges()`，並實作 `Selection.modify()`，將 `selection/idlharness.window.js` 轉為全綠並大幅收斂 `selection/` WPT。
3. 讓 `contenteditable="true"` 與 `"plaintext-only"` 具備完整日常編輯能力（空行高度、跨節點視覺行導覽、打字與 NBSP 空白保護、Enter 拆段／`<br>`、跨節點刪除與段落合併、`contenteditable="false"` 原子保護、純文字剪貼簿、系統 IME、有界 DOM Undo/Redo，以及 `InputEvent.getTargetRanges()`／`dataTransfer`）。
4. 全程零新增 `unsafe`、零新增外部 crate、零新增 `legacy_unbounded`（新增 2 則固定 0-byte 跨行程選取訊息皆帶 `#[derive(MaxWireLen)]` 與 `/// @boundary`）、`dom_wasm` WIT 零擴張，且不動 `compositor`/`viz` 像素邏輯。

### 不在範圍內

- `document.execCommand()`、`queryCommand*()` 與 `document.designMode`。
- 富文字剪貼簿（`text/html` 序列化／消毒、圖片、`FileList`）、非同步 Clipboard API（`navigator.clipboard`）與拖放（Drag & Drop / `DragEvent`）。
- 拼字檢查（`spellcheck`）、右鍵選單（`contextmenu`）與 SVG `<text>` 選取反白繪製。
- `Range::getClientRects()` 既有 RTL／連字等分限制（除非於實作中順帶觸及，否則維持記於 `docs/limitations.md`）。

### 要解決的 `docs/limitations.md` 條目

- **「Style」**：更新 `user-select` 條目（移除「只解析、只影響游標」之舊限制，改記為支援 `auto`/`text`/`none`/`all` 選取與複製過濾，僅保留不支援 `contain`）。
- **「Paint 和 raster」**：更新「選取」（移除「一般頁面文字仍只有 script 選的、不能用滑鼠選」）與「游標」（移除「空的 contenteditable 沒有一行高度（無 `HasLineIfEmpty`）」）。
- **「捲動」**：更新文字編輯總述條目，移除「`InputEvent` 沒有 `dataTransfer`、`getTargetRanges()`」、「`contenteditable` 裡不能打字」、「一般頁面非控制項文字的滑鼠選取」限制。
- **「Bindings 和 DOM API」**：更新 `Selection`（移除無使用者選字、無 `modify()`／`getComposedRanges()`、無排版感知 `toString()` 限制，並刪除重複條目）與 `HTMLElement`（移除 `contentEditable` 無編輯功能限制，保留無 `designMode`／`execCommand`）。
- **「事件」**：更新 `InputEvent`（補齊 `dataTransfer` 與 `getTargetRanges()`）與滑鼠事件（移除「沒有一般頁面文字選取」）。
- **「連結導航和 hit testing」**：更新游標條目（移除「拖曳選取時不保持 I 形」與「還不能選取頁面的文字」）。

## 設計概要

**給使用者**：

- 在任意網頁上可直接以滑鼠拖曳選取文字、Shift+點延伸、雙擊選整個詞（跨 `<span>` 也不斷詞）、三擊選整段，拖出視窗或捲動框邊緣會自動持續捲動；按 `Cmd/Ctrl+A` 全選、`Cmd/Ctrl+C` 複製乾淨的排版後純文字（自動略過 `user-select: none` 與隱藏文字、正確保留段落換行）；跨 Shadow DOM 的 Web Components 頁面也可順暢拖選複製；同分頁點選跨站 iframe 文字時會自動清除主頁先前的選取。
- 點進任何 `contenteditable` 區域（含空的 `<div contenteditable></div>` 或現代網頁聊天／文章編輯框）即可看見閃爍游標，支援方向鍵／詞界／視覺行上下移、打字、換行拆段、跨節點刪除與合併、純文字剪下貼上、中／日／英文系統輸入法（候選窗跟隨游標與組字底線）與 `Cmd/Ctrl+Z` 復原／重做。

**給網頁作者與框架**：

- `selectstart`、`selectionchange`、`beforeinput`（附標準 `getTargetRanges()` `StaticRange` 陣列與 `dataTransfer`）、`input`、`copy`/`cut`/`paste`、`compositionstart`/`compositionupdate`/`compositionend` 完整運作。
- `Selection.toString()` 輸出排版感知純文字，`Selection.modify()` 與 `Selection.getComposedRanges({ shadowRoots })` 補齊標準介面。

**給後續維護者**：

- 沿用 Blink 分層哲學：**外層管線共用，底層狀態分離**。快捷鍵對映（`EditCommand`）、剪貼簿（`ClipboardToken`／`ClipboardEvent`）、IME（`UpdateTextInputState`／`CompositionEvent`）、`TextFragment::offset_for_x`、UAX #29 切詞與拖曳自動捲動由文字控制項與一般頁面／`contenteditable` 共用；但 `<input>`/`<textarea>` 仍維持單一扁平字串與獨立 `UndoStack`（不污染 `document.getSelection()`），`contenteditable` 則獨立操作多節點 DOM 樹、live `Selection` 與原子 DOM `UndoStack`。

## 詳細設計

### 1. 跨節點頁面文字 Hit-Test、`user-select`、`selectstart` 與拖曳自動捲動（`2A`、`6C`）

- **`crates/layout` 跨節點 `position_for_point`**：
  - 先經既有 `paint::hit_test`（完整支援 3D transform、scroll、clip、stacking context 與 flat tree）取得命中的 DOM 節點與其包含區塊，再以 `Geometry::content_point` 反投影進該區塊內容空間。
  - 在該區塊的 `LineFragment` 中選取垂直最近視覺行、水平最近 run，並呼叫既有 `TextFragment::offset_for_x` 取得 `(NodeId, u32, CaretAffinity)`（點在行首／行尾外自動夾齊，點在 replaced 元素如 `<img>`/`<br>` 依左半／右半映射到元素前／後邊界點）。
  - 透過 `dom_api::FrameLayout` 暴露查詢介面，平時 layout／paint 零常駐記憶體開銷。
- **`user-select` 規則（對齊 Chrome）**：
  - `user-select: none`（繼承自 `RareInheritedStyle::user_select`）不可作為滑鼠選取起點；拖曳跨越 `user-select: none` 子樹時調整選取端點略過不可選區域（繪製端 `crates/paint/src/lib.rs` 與 `toString()` 同步略過）；`user-select: all` 點擊任一處即選取整個該元素內容；JS 直接呼叫 `Selection` API 照規範不受 `user-select: none` 阻擋。
- **滑鼠選取互動與 `selectstart`（`crates/dom_api/src/input.rs`、`crates/dom_api/src/selection.rs`）**：
  - `FrameMouse` 在未命中 text control 且 `mousedown` 未被 `preventDefault()` 時處理一般頁面與 `contenteditable` 滑鼠互動：
    - 單擊（無 Shift）：點在 editing host 內將收合游標移至點擊處；點在一般文字或空白處清空／收合原選取並記錄待拖曳起點（真正拖動跨越起始點產生非空選取時派發 `selectstart`）；點在 `user-select: all` 派發 `selectstart` 後全選該元素。
    - `Shift+單擊`：派發 `selectstart` 後自既有 anchor 延伸至點擊處。
    - 雙擊：收集點擊處所屬同一邏輯行相鄰可選 inline 文字（跨 `<span>`/`<b>` 等不跨區塊與 `user-select: none`），以 UAX #29 `icu_segmenter` 切出詞界並派發 `selectstart`，以 `Word` 粒度進入拖曳。
    - 三擊：選取所屬邏輯段落／區塊（或 `<br>` 分隔段）並派發 `selectstart`，以 `Line`/`Paragraph` 粒度進入拖曳。
  - 拖曳選取文字期間 `select_cursor` 維持 I-beam 游標；放開左鍵或失焦結束拖曳。
- **拖曳定時自動捲動（`6C`）**：
  - 於 `crates/renderer/src/render_thread.rs` 新增週期性 ~50 ms `InternalTask::DragAutoscroll`（僅於滑鼠選取拖曳進行中且指標位於視口或內層捲動容器邊界外時排程，放開左鍵或取消拖曳即停止）。
  - 每次觸發依指標超出邊界距離計算捲動步長（套用至最近可捲動祖先或 `<textarea>`／`<input>` inner editor，再重跑拖曳延伸選取），同時惠及一般頁面、`contenteditable` 與 `<textarea>`。

### 2. 排版感知 `Selection.toString()` 與一般頁面全選／複製（`3A`、`4A`）

- **排版感知範圍純文字序列化（`crates/layout/src/inner_text.rs`）**：
  - 在既有 `rendered_text` 引擎上抽出範圍感知版本 `rendered_text_in_range(start, end, options)`，走 flat tree layout 樹：
    - 跳過 `display: none`、`visibility: hidden`、`inert`（視 modal 狀態）與 `user-select: none`；
    - 沿用排版後的空白摺疊與 `text-transform`，於首尾文字節點依 UTF-16 offset 精確裁切，並依區塊邊界與 `<br>` 輸出換行；
    - 若選取端點無 layout box（例如離樹或全不可見），安全退回既有範圍文字規則（對齊 Chrome）。
  - `Selection.toString()` 與一般頁面 `Cmd/Ctrl+C` 共用同一路徑；`Cmd/Ctrl+A` 在非 text control 焦點時於目前文件（若在 editing host 內則限於該 editing host 內容）派發 `selectstart` 後全選。

### 3. 跨 Frame／跨 OOPIF 單一活躍選取與 `TextInputState` 擴充（`4A`）

- **每分頁單一活躍選取（`crates/protocol/src/renderer.rs`、`crates/browser/src/web_contents.rs`）**：
  - 新增 2 則零可變長度的有界訊息（`#[derive(MaxWireLen)]`、`/// @boundary`、同步更新 `crates/protocol/MESSAGES.md`）：
    - `RendererHostMsg::SelectionFocusClaimed`（固定 0-byte payload）：當某 local root 的任一 frame 由使用者建立非空選取時回報給 Browser（驗證送訊 `(renderer, local_root)` 歸屬，非所屬靜默忽略）。
    - `RendererMsg::ClearSelection`（固定 0-byte payload）：由 `WebContents` 送給先前持有使用者選取的其他 local root，清除其下所有文件的選取並觸發 `selectionchange` 與重繪。
  - 同行程多 frame（主框架與同行程子 iframe）在 renderer 端切換使用者選取時，同步清除同分頁其他本地 frame 的選取。
- **同行程子 iframe 游標與 `TextInputState` 統一**：
  - 補齊 `crates/renderer/src/frame_view.rs` 的 `update_selection_and_caret`，使其對同行程子 iframe 同樣收集聚焦文字控制項或 `contenteditable` 的游標與組字底線。
  - 擴充 `FrameView::text_input_state`（複用既有 `RendererHostMsg::UpdateTextInputState`，零改線材）：當焦點位於 `contenteditable` editing host（含子 iframe 內）時回報 `editable: true, ime_enabled: true, caret_rect: Some(...)`，自動接通 `BrowserView::ime_area()`、winit IME 與 macOS `BrowserView::command_for` `in_field` 保護（解除 `Cmd+←/→` 衝突）。

### 4. 跨 Shadow Boundary 選取與 `Selection.getComposedRanges()`（`6C`）

- **`dom::Selection` 雙軌表示（`crates/dom/src/selection.rs`、`crates/dom_api/src/selection.rs`）**：
  - 同 tree scope 選取維持原本的單一 `range: Member<Range>` 快速路徑（零額外開銷）。
  - 當 `setBaseAndExtent`、`extend` 或使用者滑鼠拖曳的 anchor 與 focus 位於不同 tree scope（皆以 `root_node(node, true)` 隸屬同一 document）時，於 `Selection` 額外透過既有 `live_ranges` 機制追蹤 composed `anchor` 與 `focus` 兩個收合 live 端點（自動跟隨插入／移除／`splitText`／`normalize`／`adopt` 更新），並以 flat-tree 順序比較決定 `start`／`end` 與 `backward`（`direction`）。
  - **`Selection.getComposedRanges(optional GetComposedRangesOptions options = {})`**：
    - 於 `crates/dom_api/src/interfaces.rs` 與 `crates/dom_js` 暴露（接收 `shadowRoots: sequence<ShadowRoot>`，預設空陣列；回傳 `sequence<StaticRange>`）。
    - 依 W3C Selection API 演算法，若某端點落於未列入 `options.shadowRoots` 的 Shadow Root 內，沿 shadow host 向上 retarget 至外層樹中 host 之前／之後的邊界點，輸出不可變 `StaticRange`。
  - **繪製與序列化接通**：`crates/renderer/src/selection.rs` 的 `add_document`（本已走 `flat_tree_from`）與 `Selection.toString()` 改讀 composed `(start, end)`，天然支援跨 Shadow Boundary 反白與複製；傳統 `getRangeAt(0)`、`anchorNode`/`focusNode` 依規範與 Chrome 行為對跨 Shadow 狀態做相容裁切／回傳。

### 5. `contenteditable` 游標、空行高度與 `Selection.modify()`（`3A`、`5A`）

- **空 editing host／空段落最小行高（`HasLineIfEmpty`）**：
  - 於 `crates/layout` 在建立 block 內容時，若該區塊為空（無可見子盒或僅空 text）且為 editing host 或位於 editing host 內之空區塊元素，給予單行 `empty_line` 高度（依該區塊 font metrics），讓空的 `<div contenteditable></div>` 與 Enter 產生的空段有高度、可點擊並正確繪製 caret。
- **跨節點游標移動引擎與 `Selection.modify()`**：
  - 建立統一的跨節點游標移動模組（於 `crates/dom_api` 搭配 `crates/layout` 的跨節點視覺行查詢），支援：
    - 字元（UAX #29 grapheme）、字詞（UAX #29 word，跨相鄰 inline）、視覺行上下移（維持 `preferred_x` 與 `CaretAffinity`）、視覺行首／行尾（`lineboundary`）、段落首／尾（`paragraph`／`paragraphboundary`）、editing host 或文件頭／尾（`documentboundary`）；
    - `move`（收合移動）與 `extend`（保留 anchor 延伸）；
    - 自動避開 `editing_ignores_content` 與不可見節點，於 editing host 內編輯移動時邊界限制在當前 editing host 內（不跑出編輯區），並每次捲動 caret 進視野。
  - `contenteditable` 鍵盤導覽（方向鍵、`Shift`、`Option/Ctrl`、`Cmd+←/→/↑/↓`、`Home`/`End`、`PageUp`/`PageDown`）與 WebIDL `Selection.modify(alter, direction, granularity)` 共用此引擎。

### 6. `contenteditable` DOM 編輯引擎、`InputEvent`、系統 IME 與有界 DOM Undo/Redo（`1A`、`5A`）

- **DOM 編輯核心（`crates/dom_api` 新增 `content_editable` 模組）**：
  - **位置正規化**：將編輯操作點正規化至合法編輯邊界（優先落入相鄰 `#text`，將巢狀 `contenteditable="false"` 視為不可拆原子單位，所有編輯嚴格限制於所屬 `editing_host_of` 內部）。
  - **`plaintext-only` 模式**：打字與純文字貼上直接插入文字，Enter 插入 `\n`（不建立 `<div>`/`<p>`），Backspace／Delete 刪字或選取，不拆合區塊元素。
  - **`true` 模式**：
    - 打字：於游標處寫入 `#text`（必要時新建 `#text`），於段落首尾或連續空白處套用 NBSP（`\u{00A0}`）保護防 HTML 空白摺疊吃字；
    - 換行：`Enter` 派發 `beforeinput("insertParagraph")` → 拆分當前塊級段落（或直屬 host 時包段／插入佔位 `<br>`）；`Shift+Enter` 派發 `beforeinput("insertLineBreak")` → 插入 `<br>`（行尾補佔位 `<br>` 確保游標可落至新行）；
    - 刪除：`Backspace`/`Delete`（含詞界與行首尾刪除）對非空選取先刪跨節點範圍並合併兩端相容區塊；對收合游標依方向刪字素／詞／`<br>`／原子 `contenteditable="false"` 或將相鄰區塊合併入前一段落；段落清空時補佔位 `<br>`；
    - 剪貼簿：複用既有 `ClipboardToken` 與 `ClipboardEvent`，`Cut` 複製選取後走 `beforeinput("deleteByCut")` 刪除；`Paste` 走 `beforeinput("insertFromPaste", dataTransfer)` 依 `plaintext-only`／`true` 插入純文字與換行。
- **`InputEvent` Level 2 補齊（`crates/dom/src/ui_event.rs`、`crates/dom_api/src/ui_event.rs`、`crates/dom_api/src/interfaces.rs`）**：
  - `InputEventData` 新增可選 `data_transfer: Member<DataTransferData>` 與 `target_ranges: Member<StaticRangeListNode>`（比照 `PointerEventListNode` 鏈結結構，零 `Persistent`），`InputEventInit` 支援 `dataTransfer` 與 `targetRanges`，`beforeinput` 填入即將作用之靜態範圍（含 Shadow DOM 隱藏／retargeting），派發結束後與 `input`／文字控制項依規範回傳空陣列。
- **系統 IME 泛化**：
  - 於 `dom::DocumentData` 惰性掛載 `dom_composition: Member<DomComposition>`（平時 `None` 零開銷、零 `Persistent`，記錄 editing host、目標 `#text`、UTF-16 範圍、`preedit_cursor` 與組字前選取刪除交易，失焦／滑鼠按下／腳本突變時安全定稿或清除），並由 `FrameView::collect_selection_and_caret` 轉換為既有 `paint::CompositionUnderline` 繪製 1 px／2 px 組字底線（含同行程子 iframe），完整派發 `compositionstart`/`beforeinput`/`compositionupdate`/`input`/`compositionend` 與 `isComposing`。
- **有界 DOM Undo/Redo 堆疊（`crates/dom/src/dom_undo.rs`）**：
  - 於 `DocumentData` 惰性持有有界 `DomUndoHistory`（`MAX_DOM_UNDO_ENTRIES = 100` 且總字元與離樹子樹快照預算上限 `MAX_DOM_UNDO_BYTES = 4 MiB`，超限淘汰最舊一筆）。
  - 每筆交易（`DomUndoStep`）以 `nodes: Member<HeapVector<Node>>` 持有受影響與被刪離樹節點，並直接掛載於 `content_editable.rs` 的三個集中式原語（`ReplaceText`/`InsertNode`/`RemoveNode`）與編輯前後選取端點＋affinity，合併連續非換行打字與連續單步刪除；`Cmd/Ctrl+Z` 與 `Cmd+Shift+Z`/`Ctrl+Y` 派發可取消 `beforeinput("historyUndo"/"historyRedo")` → 檢查前置條件反轉交易並還原節點身分與選取 → `input(...)`。

### 測試

- **單元與整合測試**：
  - `layout`：`position_for_point`（LTR/RTL、連字、行尾空白夾齊、replaced 元素、transform／scroll 容器）、`HasLineIfEmpty` 空行高度、跨節點視覺行移動、範圍感知 `rendered_text_in_range`（`user-select: none`、`display: none`、`visibility: hidden`、區塊換行）。
  - `dom`／`dom_api`／`dom_js`：`user-select`（`none`/`all`/`text`/`auto`）、`selectstart` 取消、雙擊跨 inline 選詞、三擊選段、跨 Shadow Boundary 選取與 `Selection.getComposedRanges()`（含 DOM 突變與 retargeting）、`Selection.modify()`、`InputEvent.getTargetRanges()` & `dataTransfer`、`contenteditable="true"`／`"plaintext-only"` 全部打字／NBSP／拆段／合併／刪除／IME／有界 DOM Undo-Redo 測試。
  - `protocol`／`browser`／`shell`：`SelectionFocusClaimed`/`ClearSelection` 編譯期 `MaxWireLen` 與跨 OOPIF 單一活躍選取測試（含假 renderer 反面授權測試）、同行程子 iframe 游標與 IME 底線、拖曳 50 ms 自動捲動、`contenteditable` 跨行程剪貼簿與 IME 合成事件整合測試、macOS `Cmd+←/→` 不誤觸回上一頁。
- **WPT 與情境測試**：
  - 收斂既有 `tests/wpt/metadata/selection/`（目標 `idlharness.window.js.ini` 歸零並清理大量轉綠之 `shadow-dom/`、`modify*`、`toString-*`、`selectstart*` `.ini`）；檢視並依各階段適度納管 `input-events/`、`editing/`（非 `execCommand` 子集）與 `css/css-ui/user-select*` 行為測試。
  - 於 `resources/demo.html`（`about:demo`）新增一般網頁文字選取與 `contenteditable` 編輯示範區，補齊對應 `tests/scenarios/` 情境測試（若動到視窗層則補跑 `scripts/test.py scenarios --window`）。
- **Mutation test、靜態檢查與 GC 驗證**：
  - 每階段執行對應 mutation test（`scripts/test.py mutate`），全案收尾刪除暫存 spec 並跑完整 `cargo test --workspace`、`fmt`、`clippy`、全部 8 項 `scripts/sanity.py`、`protocol_overview.py --check`。
  - 因 `dom::Selection` 與 `dom::InputEventData` 新增 GC 欄位，merge 回 `main` 後於 CI 手動觸發一次 `nightly.yml` 驗證 GC matrix 與 fuzz。

### 分階段

拆成 5 個邊界清楚、每段可獨立測試與審核的階段（每段開工前再確認該段細部決定）：

1. **第 1 階段：一般頁面文字選取與複製**
   - `layout` 跨節點 `position_for_point`、排版感知範圍 `Selection.toString()`；
   - 滑鼠點擊／拖曳／Shift+點／雙擊跨 inline 選詞／三擊選段、`user-select`（`auto`/`text`/`none`/`all`）、`selectstart`、拖曳 I-beam 游標與 50 ms 拖曳自動捲動；
   - 一般頁面 `Cmd/Ctrl+A` 全選、`Cmd/Ctrl+C` 複製、跨 frame／跨 OOPIF 單一活躍選取（`SelectionFocusClaimed`/`ClearSelection`）；
   - 第 1 階段測試、mutation test 與 `selection/` WPT 檢查。
2. **第 2 階段：跨 Shadow Boundary 選取與 `Selection.getComposedRanges()`**
   - `dom::Selection` 雙軌表示與跨樹 live 端點追蹤、flat-tree 順序比較；
   - `Selection.getComposedRanges(options)` WebIDL 與 retargeting、跨 Shadow 滑鼠拖選／繪製／`toString()` 接通；
   - 收斂 `selection/shadow-dom/` WPT 與第 2 階段 mutation test。
3. **第 3 階段：`contenteditable` 導覽、游標、空行高度與 `Selection.modify()`**
   - `layout` 空 editing host／空段落單行高度（`HasLineIfEmpty`）與跨節點視覺行查詢；
   - 跨節點游標移動引擎（字元／詞界／視覺行上下移／行首尾／段首尾／全文頭尾）與 `Selection.modify()`（`selection/idlharness.window.js` 全綠）；
   - 同行程子 iframe 游標／IME 底線繪製修復與擴充 `FrameView::text_input_state`（自動解除 macOS `Cmd+←/→` 衝突）；
   - 第 3 階段測試與 mutation test。
4. **第 4 階段：`contenteditable` 核心文字與結構編輯**
   - `InputEvent.getTargetRanges()` 與 `dataTransfer`；
   - `plaintext-only` 與 `true` 打字、NBSP 空白保護、Enter 拆段／`Shift+Enter` `<br>`、跨節點 Backspace/Delete 與段落合併、`contenteditable="false"` 原子保護、純文字剪下與貼上；
   - 第 4 階段測試與 mutation test。
5. **第 5 階段：`contenteditable` 系統 IME、有界 DOM Undo/Redo 與全案收尾**
   - 泛化 `CompositionState` 支援 `contenteditable` 系統 IME（`CompositionEvent`、組字底線與候選窗追蹤）；
   - 實作有界 DOM Undo/Redo 交易日誌（連續打字／刪除合併與預算上限）；
   - 補齊 `about:demo` 互動示範與 `tests/scenarios/` 情境、WPT 收斂、更新 `docs/limitations.md` 與各 crate README、全量收尾檢查。

## 缺點

- `dom::Selection`（跨 Shadow 雙軌端點）與 `dom::InputEventData`（`data_transfer`、`target_ranges`）新增 GC 欄位，略微增加這些物件的大小（僅建立 Selection／InputEvent 時配置），且 merge 後須於 CI 跑一次 GC matrix 驗證。
- 控制通道新增 2 則固定 0-byte 跨行程選取同步訊息（`SelectionFocusClaimed`、`ClearSelection`）。
- 未包含 `document.execCommand`、`document.designMode` 與 `text/html` 富文字剪貼簿；依賴舊式 `execCommand` 的網站仍需待後續 RFC 補強。
- `contenteditable="true"` 跨各種嵌套 HTML 結構（如列表、表格、複雜 inline 套疊）的 DOM 拆合規則邊界繁多，首版聚焦於常見段落／inline／`<br>`／`contenteditable="false"` 結構，罕見 HTML 邊界需持續透過 WPT 收斂。

## 理由和其他做法

- **為什麼先不含 `execCommand` 與 `text/html` 剪貼簿（`1A` vs `1B`/`1C`）**：現代編輯器皆已轉向 Input Events Level 2（`beforeinput` + `getTargetRanges()`）；`execCommand` 樣式拆合與 HTML 剪貼簿消毒複雜度極高，留作獨立 RFC 可避免拖垮核心選取與編輯品質；而不選 `1B` 是因為缺乏 `getTargetRanges()` 與 DOM Undo 會讓 `contenteditable` 難以在現代網站實用。
- **為什麼採用與 `<input>`/`<textarea>` 外層共用、底層分離的架構（`5A`）**：表單文字控制項有獨立扁平字串、`maxlength`、`badInput`、`password` 限制且不可碰 `document.getSelection()`；`contenteditable` 則直接操作多節點 DOM 樹與 live `Selection`，外層共用剪貼簿／IME／快捷鍵／`offset_for_x`、底層各自簡潔最易維護。
- **為什麼把跨 Shadow Boundary 選取與 `getComposedRanges()` 納入第 2 階段（`6C` vs `6A`/`6B`）**：實查程式碼發現 `renderer/src/selection.rs` 已走 flat tree、`dom::Range` 已有 `live_ranges` 與 `StaticRange`，趁本 RFC 一次把 `dom::Selection` 結構定型並補齊 `getComposedRanges()`，只需約 1 個獨立階段（S–M），可避免日後重寫 `Selection` 並一次清光 `selection/idlharness.window.js`。
- **為什麼同時做跨 OOPIF 單一活躍選取與 `Selection.toString()` 排版序列化（`3A`、`4A` vs `3B`/`4B`）**：一般網頁複製文字若不排除隱藏元素與 `user-select: none` 或少了段落換行，實用度會大打折扣；跨 OOPIF 清除舊選取只需 2 則 0-byte 訊息即可對齊所有主流瀏覽器。

## 先例

- **Chromium / Blink**：`SelectionController`＋`LayoutObject::PositionForPoint`＋`NGInlineCursor` 負責滑鼠選取、`user-select` 與 `selectstart`；`PlainText`（`TextIterator`）驅動 `Selection.toString()` 與複製；`SelectionModifier` 統一服務鍵盤導覽與 `Selection.modify()`；`SelectionInFlatTree`＋`DOMSelection::getComposedRanges()` 處理跨 Shadow 選取；`AutoscrollController`（50 ms timer）驅動拖曳自動捲動；`LayoutBlockFlow::HasLineIfEmpty()` 撐開空編輯區；`WebContentsImpl`/`blink::mojom::Frame::ClearSelection` 維持同分頁跨 OOPIF 單一選取；`InputMethodController` 與 `UpdateTextInputState` 統一服務表單控制項與 `contenteditable`。
- **Firefox / Safari**：皆支援一般頁面拖選、`user-select`、`selectstart`、排版感知 `Selection.toString()`、`Selection.modify()`、`Selection.getComposedRanges()`、`contenteditable`（含 `plaintext-only`）與 `InputEvent.getTargetRanges()`。

## 已決定的事項

2026-12-17 確認（6 條頂層設計決定）：

1. **（`1A`）`contenteditable` 編輯範圍與 `execCommand`／`designMode` 邊界**：完整一般頁面文字選取 ＋ `contenteditable="true"` 與 `"plaintext-only"` 實用核心編輯（打字、NBSP 保護、Enter 拆段／`<br>`、跨節點刪除與段落合併、視覺行導覽、純文字剪貼簿、系統 IME、`InputEvent.getTargetRanges()` & `dataTransfer`、有界 DOM Undo/Redo）；延後 `document.execCommand`、`document.designMode` 與 `text/html` 富文字剪貼簿。不選僅純文字級 `contenteditable`（`1B`）或一次全包 `execCommand`（`1C`）。
2. **（`2A`）跨節點 Hit-Test、連點粒度與 `user-select`／`selectstart`**：沿用 `paint::hit_test`＋`Geometry::content_point`＋`TextFragment::offset_for_x` 新增跨節點 `position_for_point`（含行尾空白夾齊與 replaced 元素前後點）；完整實作 `user-select`（`auto`/`text`/`none`/`all`）、`selectstart`、跨相鄰 inline 雙擊選詞、三擊選段與拖曳 I-beam 游標。不選僅命中文字 run 才更新選取（`2B`）。
3. **（`3A`）`Selection.toString()` 排版感知序列化與 `Selection.modify()`**：擴充 `crates/layout/src/inner_text.rs` 支援範圍裁切，供 `Selection.toString()` 與一般頁面 `Cmd/Ctrl+C` 共用（排除不可見與 `user-select: none`、折疊空白並補段落換行）；實作 `Selection.modify()` 複用鍵盤導覽引擎。不選維持原始 DOM 字串且略過 `Selection.modify()`（`3B`）。
4. **（`4A`）跨 Frame／跨 OOPIF 單一活躍選取與 `TextInputState` 擴充**：新增 2 則 0-byte 有界訊息（`SelectionFocusClaimed`、`ClearSelection`）維持每分頁跨 OOPIF 單一活躍選取；補齊同行程子 iframe 游標與組字底線繪製；擴充 `FrameView::text_input_state` 涵蓋 `contenteditable`（複用既有 `UpdateTextInputState` 零改線材），打通一般頁面 `Cmd/Ctrl+A`/`C`。不選放任跨 OOPIF 雙重殘留選取（`4B`）。
5. **（`5A`）`contenteditable` DOM 編輯引擎、空行高度與 DOM Undo/Redo**：採外層管線共用、底層與 `<input>`/`<textarea>` 分離架構；實作 `HasLineIfEmpty` 空行高度、`InputEvent.getTargetRanges()` & `dataTransfer`、有界 DOM Undo/Redo 交易日誌與泛化 `CompositionState` 接通系統 IME。不選省略 DOM Undo/Redo 與空行高度（`5B`）。
6. **（`6C`）拖曳自動捲動與跨 Shadow Boundary 選取**：補上 `RenderThread` ~50 ms 拖曳自動捲動計時器（服務一般頁面與 `<textarea>`），並獨立列為第 2 階段實作 `dom::Selection` 跨 Shadow Boundary 雙軌表示與 `Selection.getComposedRanges()`。不選省略自動捲動（`6B`）或延後跨 Shadow 選取（`6A`）。

2026-12-17 確認（第 1 階段細部決定）：

7. **（`1-1A`）`position_for_point` 命中空白容器、`user-select: none` 與三擊段落界定**：單擊 `user-select: none` 不清空也不移動既有選取亦不起拖曳，拖曳跨越時略過並保留上一個合法可選端點；命中一般可選容器空白／padding／段落間隙時先於該容器及其子樹找垂直距離最近含文字行並夾至行首尾、無文字時向最近可選祖先回退，單擊落在非 `user-select: none` 處清除／收合既有選取並設定新拖曳起點；replaced 元素（`<img>`/`<br>` 等）依左半／右半映射元素前／後邊界點；三擊選取最近區塊／段落（`block`/`list-item`/`table-cell` 或 `<br>` 分隔段，editing host 內不跨出 host）。不選只查直接命中單一區塊並於點 `user-select: none` 清空選取（`1-1B`）。
8. **（`1-2A`）`Selection.toString()` 排版序列化細則**：擴充 `crates/layout/src/inner_text.rs` 支援 `(start, end)` Range 裁切，仍走進 `user-select: none` 容器子樹並僅跳過自身計算為 `UserSelect::None` 的文字與 `<br>`（使內層 `user-select: text` 正確納入）；跳過 `display: none`、`visibility: hidden`、`inert`，保留設為可見樣式之 `<script>`/`<style>`，全位於無 layout 區域時依 Chrome 回傳 `""`；聚焦於非 `password` 文字控制項且有選取時，`Selection.toString()` 回傳該控制項選取子字串（維持 `rangeCount`/`anchorNode` 與表單選取分離）。不選對 `user-select: none` 整棵子樹提前略過或省略聚焦文字控制項字串化（`1-2B`）。
9. **（`1-3A`）跨 Frame／OOPIF 單一活躍選取觸發時機與 50 ms 拖曳自動捲動**：僅於使用者互動（滑鼠起選／拖曳／連點／`Shift+點`／`Cmd/Ctrl+A`）建立或延伸新選取時清除同行程其他 frame 並送 `RendererHostMsg::SelectionFocusClaimed`，由 Browser `WebContents` 驗證 `(renderer, local_root)` 後僅對先前的其他 local root 送 `RendererMsg::ClearSelection`（JS 直接呼叫 `Selection` API 不互清他 frame）；`RenderThread` 新增 `InternalTask::DragAutoscroll`（50 ms 週期），僅於拖曳中指標超出捲動容器／視口邊界時排程，按超出距離捲動（每 tick 上限 32 CSS px）並重跑拖曳延伸，同時涵蓋一般頁面與 `<textarea>`／`<input>`。不選讓 JS API 跨 OOPIF 互清或自動捲動排除 `<textarea>`（`1-3B`）。

2026-12-17 確認（第 2 階段細部決定）：

10. **（`2-1A`）跨 Shadow Boundary 時傳統單樹 API 與 `liveRange` 反向更新**：同樹選取維持既有單一 `Range` 快速路徑（零額外 GC 配置）；跨 Shadow Boundary（`setBaseAndExtent`、`extend`、跨 Shadow 滑鼠拖選）時，composed 軌以 shadow-including tree order 記錄真實跨樹端點與 `direction`，傳統單樹 `range` 收合於 `composed_end`（使 `rangeCount === 1`、`isCollapsed === true`、`anchorNode === focusNode === composed_end.0`、`getRangeAt(0)` 回傳該收合 `Range`）。若腳本直接改動 `getRangeAt(0)` 之 `liveRange` 跨出原樹，`liveRange` 依 DOM 規範收合，同時保留 Selection 的 composed 跨樹範圍（僅新 `start` 落於舊 `end` 之後才雙軌收合）。不選隱藏跨樹傳統 Range 為 `rangeCount === 0`（`2-1B`）。
11. **（`2-2A`）移除 Shadow Host（或其祖先）時 `Selection` 雙軌更新策略**：移除 shadow-including 祖先時，原有交給 JS 的舊 `Range` 物件依 DOM 規範不動並切斷與 Selection 關聯；Selection 的 composed 端點依 Blink `SelectionEditor::NodeWillBeRemoved` 重設至被移除節點於父層的位置 `(parent, index)`，且若調整後兩端點回到同一樹則同步建立指向新端點的傳統單樹 `Range`（維持傳統 API 與 `getComposedRanges()` 一致）。不選將傳統軌清零而僅保留 composed 軌（`2-2B`）。
12. **（`2-3A`）跨 Shadow 滑鼠選取、繪製、`Selection.toString()`／複製與 `containsNode()` 邊界**：滑鼠拖曳／`Shift+點`／雙擊／三擊允許跨越一般 author open 與 closed shadow boundary（仍排除 UA shadow，editing host 內維持夾於該 host）；繪製（`renderer/src/selection.rs`）與排版感知 `Selection.toString()`／`Cmd/Ctrl+C`（`layout/src/inner_text.rs`）統一讀取 composed 端點並走 flat tree（`<slot>` 重排時自動按視覺順序排齊，而 `getComposedRanges()`／`direction` 嚴格遵守 shadow-including tree order）；同步修正 `Selection.containsNode()` 走 flat tree 排除未分配 host 子節點與未生效 slot fallback，並重新啟用驗證 `cross-shadow-boundary-6.html`。不選僅限 open shadow 跨選或維持 `containsNode()` 現狀（`2-3B`）。

2026-12-17 確認（第 3 階段細部決定）：

13. **（`3-1A`）空 `contenteditable` 行高（`HasLineIfEmpty`）適用範圍與 `empty_line` 拆分**：比照 Blink `LayoutBlock::HasLineIfEmpty()`，`LayoutBox::empty_line` 擴充適用於文字控制項 inner editor 與 block-container editing host（`is_editing_host`，auto height 且實測內容高小於 1 行時撐開為單行高）；獨立出 `is_inner_editor: bool` 專管表單控制項的 +1 CSS px 水平捲動保留，`line_after_final_break` 同時啟用於 inner editor 與 `white-space: pre / pre-wrap` 的 editing host；editing host 內的空子區塊（無 `<br>` 的 `<p></p>`／`<div></div>`）維持 0 高度；動態變更 `contenteditable` 屬性時重建對應 box。不選對所有內層空子區塊全面撐高（`3-1B`）。
14. **（`3-2A`）跨節點游標移動引擎、`Selection.modify()` 粒度與 Bidi／`CaretAffinity` 策略**：於 `dom::Selection` 新增 1-byte `Cell<CaretAffinity>`（零新增 GC 欄位）與垂直移動 `preferred_x` 記錄（同步由 `EventHandler` 鍵盤與 `Selection.modify` 共用），游標繪製依實際 affinity 區分軟換行尾／下行首；導覽引擎採 Layout 驅動（對應 Blink `SelectionModifier` ＋ `NGInlineCursor`），支援全部 9 種標準粒度（`character`、`word`、`sentence`、`line`、`paragraph`、`lineboundary`、`sentenceboundary`、`paragraphboundary`、`documentboundary`），跳過 CSS 摺疊空白與不可見節點，將 `<br>`、保留 `\n`、replaced 元素與 `contenteditable="false"` 視為原子停靠點，editing host 內嚴格夾界；視覺行與 `PageUp`/`PageDown` 依 `BoxFragment::lines` 與視口座標跨區塊（含 flex／grid 與空 editing host）移動；`forward`/`backward` 走邏輯序、`left`/`right` 依區塊方向與同行 Bidi 視覺 run 順序移動；無 layout 時安全退回 DOM 走訪。不選純邏輯序且不支援 Bidi／跨塊視覺行（`3-2B`）。
15. **（`3-3A`）同行程子 `<iframe>` 游標／組字繪製修復與 `FrameView::text_input_state` 擴充**：將 `FrameView::update_selection_and_caret` 改為遞迴收集 local root 與所有同行程子 `<iframe>` 的選區（涵蓋文字控制項與文件選區）並將唯一 `frame_focused` frame 的 `caret` 與 `composition` 匯總至 local root（共用單一 `PaintController` 與閃爍狀態）；擴充 `text_input_flags` 與 `text_input_state` 涵蓋連樹且非 `inert` 的 `contenteditable`（複用既有 `UpdateTextInputState`，零改線材），回報 `editable: true, ime_enabled: true` 與焦點端點 `caret_rect`（自動啟用系統 IME 候選窗定位與解除 macOS `Cmd+←/→` 衝突）；新增 `FrameLayout::scroll_selection_focus_into_view` 讓 `contenteditable` 非收合延伸選取同步捲入視野。不選僅處理主框架而忽略子 iframe 選取／非收合捲動（`3-3B`）。

2026-12-17 確認（第 4 階段細部決定）：

16. **（`4-1A`）`InputEvent` Level 2（`dataTransfer` 與 `getTargetRanges()`）資料模型與派發規則**：於 `dom::InputEventData` 新增 `data_transfer: Member<DataTransfer>` 與 `target_ranges: Member<StaticRangeListNode>`（比照既有 `PointerEventListNode` 鏈結結構，零新增 `Persistent`、零 `dom_wasm` WIT 擴張）；`InputEventInit` 支援 `dataTransfer` 與 `targetRanges: Sequence<StaticRange>`，`InputEvent` 補齊 `dataTransfer` 與 `getTargetRanges()`；`beforeinput` 在 `contenteditable` 上回傳精確即將作用的 `[StaticRange]`（非收合為選取範圍、收合刪除為即將被刪之字素／詞／行／`<br>`／原子節點範圍、收合插入為游標點），`input` 事件與 `<input>`/`<textarea>` 上回傳 `[]`，腳本建構之 `new InputEvent` 保留傳入陣列；`insertFromPaste` 依 Blink `IsRichlyEditablePosition` 規則，`contenteditable="true"` 之 `beforeinput` 設 `data = null` 與唯讀 `dataTransfer`（派發後轉 `Protected`），`plaintext-only` 與表單控制項設 `data = pastedText, dataTransfer = null`。不選簡化只回傳當前選取且一律填 `data`（`4-1B`）。
17. **（`4-2A`）`Enter`／`Shift+Enter` 換行拆段與空白 NBSP 平衡策略**：`plaintext-only` 換行比照 Blink `ShouldUseBreakElement`，依計算後 `white-space` 決定插入 `\n`（保留換行模式，行尾補尾隨 `\n`）或 `<br>`（預設摺疊模式，行尾補佔位 `<br>`）且不拆合區塊；`true` 模式按 `Enter`（`insertParagraph`）於 `<p>`/`<div>`/`<li>`/`<blockquote>` 內向上拆分內層 inline 並拆成兩個同類區塊（複製後半剝除 `id`，`<h1>`–`<h6>` 結尾建新 `<div>`，空 `<li>` 跳出清單轉 `<div>`，`<pre>` 內插 `\n`，空側補佔位 `<br>`），直屬 editing host 時依 Chrome 預設分隔符建 `<div>`；`Shift+Enter`（`insertLineBreak`）插 `<br>`（行尾補佔位 `<br>` 並於後續打字消去）；僅在會摺疊空白的 `white-space` 模式下於插入／刪除點執行 NBSP（`\u{00A0}`）平衡（段首尾轉 `\u{00A0}`、連續空白交錯 `\u{00A0}` 與 `' '`、後續輸入可見字元時自動還原前方的暫時 `\u{00A0}` 維持正常斷行）。不選一律插 `\n`／`<br>` 不拆段或全轉 NBSP（`4-2B`）。
18. **（`4-3A`）跨節點刪除／段落合併、`contenteditable="false"` 原子保護與純文字剪貼簿**：收合刪除複用第 3 階段 `selection_modify` 引擎計算待刪範圍（支援字素、詞界與行首尾刪除，分別派發 `deleteContent*`／`deleteWord*`／`deleteSoftLine*` 並帶入 `getTargetRanges()`），跨節點刪除與段首 Backspace／段尾 Delete 自動合併相容區塊、清除殘留佔位 `<br>` 並於區塊清空時補佔位 `<br>`；`contenteditable="false"` 視為不可拆原子單位（撞上整顆刪、包覆整顆移，絕不改動其內部），所有突變嚴格夾於 editing host 且每次 `beforeinput` 後重驗狀態防重入；複用 `ClipboardToken` 與 `ClipboardEvent` 打通 `Cut`（`cut` → `selected_text_for_copy` → `beforeinput("deleteByCut")` → 刪除合併 → `input`）與 `Paste`（`paste` → `beforeinput("insertFromPaste")` → `plaintext-only` 純文字換行插入／`true` 單行或拆段多行插入 → `input`）。不選僅單字素刪除、不合併區塊與扁平單行貼上（`4-3B`）。

2026-12-17 確認（第 5 階段細部決定）：

19. **（`5-1A`）`contenteditable` 系統 IME 狀態模型、組字底線與中途突變防禦**：於 `dom::DocumentData` 新增惰性 GC 物件 `dom_composition: Member<DomComposition>`（平時 `None` 零開銷、零 `Persistent`），記錄 `(editing_host, text_node, range_start, range_end, preedit_cursor)` 並內建與有界 DOM Undo 的掛鉤（組字前若有非空選取刪除先暫存於待合併交易，中間 `ImePreedit` 原地替換同一 `#text` 區間不推入 UndoStack，`ImeCommit`／`blur`／`mousedown` 定稿或 `cancel` 時才合併成單筆 Undo 交易）；完整派發 `compositionstart`、`beforeinput("insertCompositionText", isComposing = true, targetRanges)`、`compositionupdate`、`input`、`compositionend` 並令 `KeyboardEvent.isComposing` 同時涵蓋表單與 `contenteditable`（組字中不誤觸一般刪除／換行）；`FrameView::collect_selection_and_caret` 在非表單分支讀取 `cx.dom_composition_state(document)` 填入既有 `paint::CompositionUnderline`（1 px 細底線 + 2 px 粗底線，沿用同行程子 iframe 匯總、零改 `paint`/`compositor`/`viz`）；中途腳本破壞節點或失連時安全取消清除。不選省略 preedit／底線與 `CompositionEvent`（`5-1B`）。
20. **（`5-2A`）有界 DOM Undo/Redo 交易日誌模型、GC 持有與連續編輯合併**：於 `crates/dom` 新增 `dom_undo` 模組並於 `DocumentData` 惰性掛載 `dom_undo: Member<DomUndoHistory>`（平時 `None`、零 `Persistent`、零 `unsafe`）；每筆交易為 `#[derive(GcObject)] DomUndoStep`，以 `nodes: Member<HeapVector<Node>>` 持有所有受影響與被刪離樹節點（隨淘汰或文件 GC 自動回收）並於 `LocalExternal<RefCell<DomUndoStepMeta>>` 以 `nodes` 索引記錄 `ReplaceText`／`InsertNode`／`RemoveNode` 原語列與前後選取端點，直接掛入 `content_editable.rs` 的 3 個集中式變更原語，Undo 反向重放、Redo 正向重放並完整保留 DOM 節點物件身分、監聽器與 `contenteditable="false"` 子樹；上限 `MAX_DOM_UNDO_ENTRIES = 100`、`MAX_DOM_UNDO_BYTES = 4 MiB`（計入文字差量與保留／被刪離樹子樹估算，超限淘汰最舊一筆，新編輯清空 `redo`）；連續單字元非換行打字（`Insert`）與連續單步刪除（`DeleteBackward`/`DeleteForward`）在同 editing host 且游標連續未遭竄改時直接追加原語合併成單筆（不受編輯區外狀態更新干擾）；`Cmd/Ctrl+Z`（`historyUndo`）與 `Cmd+Shift+Z`/`Ctrl+Y`（`historyRedo`）派發可取消 `beforeinput` → 逐原語檢查前置條件重放並還原選取 → `input`，遭外部腳本徹底覆寫時安全中止不 panic。不選 `innerHTML` 整塊重 parse 快照（`5-2B`）。
21. **（`5-3A`）全案收尾範圍（WPT 納管、`about:demo` 情境與文件同步）**：重跑 `selection/`、`uievents/`、`html/editing/` 與 `css/css-ui/parsing/user-select*` 確認 0 unexpected，檢視並適度納管上游 `input-events/` 與 `editing/plaintext-only/` 可穩定通過的標準行為測試並更新 `tests/wpt/README.md`；於 `resources/demo.html` 新增一般網頁選取與 `contenteditable` 示範區並新增對應 `tests/scenarios/` 情境測試；依 `docs/README.md` 同步更新 `docs/limitations.md`、`docs/test-gaps.md`、相關 crate README、RFC 0227 正文與 `progress.md`，完成第 5 階段 mutation test 與全量檢查（依使用者指示不執行 `cargo clean`）。不選省略新 WPT 納管與 `about:demo` 情境（`5-3B`）。

## 待決定

無（全案 5 階段所有細部決定均已於 2026-12-17 確認並完成實作）。

## 之後的可能

- **富文字剪貼簿（`text/html`）與非同步 Clipboard API（`navigator.clipboard`）**：在權限模型建立後補上 HTML 剪貼簿序列化／安全消毒與檔案剪貼簿。
- **`document.execCommand()` 常用子集與 `document.designMode`**：疊加於本 RFC 建立的 DOM 編輯交易與 Undo 基礎上。
- **右鍵選單（`contextmenu`）與 Find-in-page**：利用本 RFC 的選取與剪貼簿能力提供右鍵複製／剪下／貼上與頁內搜尋高亮。
- **SVG `<text>` 選取繪製與 RTL `Range::getClientRects()` 完整度**：補齊 `crates/paint/src/lib.rs` 與 `crates/layout/src/fragment.rs` 之剩餘繪製／幾何缺口。

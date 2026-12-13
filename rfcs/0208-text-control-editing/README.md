# RFC 0208：文字控制項編輯（`<input>` 與 `<textarea>`）

- 開始日期：2026-12-13
- 狀態：✅ 已完成：2026-12-13（驗收與實測紀錄見 [progress.md](progress.md)）
- 細節：無

## 摘要

本 RFC 將 machopo 的文字控制項（`<input type=text|search|url|tel|password|email|number>` 與 `<textarea>`）從目前的最小編輯子集補齊為可日常填表、登入與中／日／英文輸入的完整編輯體驗。

2026-12-13 逐條確認採用 **`1A`、`2A`、`3A+`、`4A`、`5A`**，並於分段推進時確認實作細節 **`1B`、`2A`、`3A`**（見「已決定的事項」）：

1. **範圍邊界（`1A`）**：專注文字控制項編輯，不含 `contenteditable` 編輯、`document.execCommand` 與一般頁面文字拖曳選取；但底層 `TextFragment::offset_for_x`、剪貼簿通道與 IME 協議設計為通用介面，供後續 RFC 複用。
2. **`email` 與 `number` 可編輯與 `badInput`（`2A`）**：分離「可編輯與繪製游標（`is_text_editable`）」與 WebIDL `selection_applies`；在 `InputType` 保留惰性編輯中顯示字串（`editing_value`），讓 `email`/`url` 編輯中保留空白、`number` 保留中間輸入（如 `"-"`、`"1e"`）並在無效非空時正確回報 `.value === ""`、`:placeholder-shown` 為 `false` 與 `validity.badInput === true`。
3. **跨行程剪貼簿與 `ClipboardEvent`（`3A+`）**：採非同步一次性 `ClipboardToken`（綁定 `(RendererId, LocalFrameToken)`）加上 `InputRouter` 排隊保序（與既有 `focus_advance` 同構），兼顧安全邊界（頁面 `keydown.preventDefault()` 時剪貼簿不流出 Browser、無同步阻塞／死鎖、符合 `MaxWireLen` 零 `legacy_unbounded`）與事件順序（`keydown` → `paste` → `beforeinput` → `input` → `keyup` → 後續按鍵）；僅對 JS 暴露 `ClipboardEvent`（`copy`/`cut`/`paste`、`oncopy`/`oncut`/`onpaste`）與最小純文字 `DataTransfer`，`<input type="password">` 禁止複製／剪下。
4. **系統 IME 與 `CompositionEvent`（`4A`）**：renderer 回報固定大小 `UpdateTextInputState`（含 `editable`、`ime_enabled`［`password` 欄關閉 IME］與 `caret_rect`，同步解除 macOS `browser_view.rs` `Cmd+←/→` 衝突）；Browser 經 `InputRouter` 送出有界 `ImePreedit`/`ImeCommit`；僅對 JS 暴露 `CompositionEvent`（`compositionstart`/`compositionupdate`/`compositionend`）、`isComposing` 與 preedit 底線繪製。
5. **完整文字控制項互動（`5A`）**：修復 placeholder 顯示時游標不可見；實作 `<input>` inner editor 橫向捲動與編輯／移游標時的 `RevealSelection`；實作 `Cmd/Ctrl+A` 全選、字詞移動／刪除、Mac 編輯組合鍵、每控制項有界 Undo/Redo 堆疊；實作 `TextFragment::offset_for_x` 與視覺行查詢，打通滑鼠點擊定位、拖曳選取、Shift+點延伸、雙擊選詞、三擊選行／全選，以及 `<textarea>` 視覺折行 `↑`/`↓`（含 `preferred_x`）、`PageUp`/`PageDown` 與視覺 `Home`/`End`。

## 動機

目前 machopo 的文字控制項只實作了極小範圍的編輯（`Backspace`/`Delete`、`←`/`→`/`Home`/`End`、`Shift` 延伸與純字元輸入），在嘗試登入 Google 帳戶等真實網站時會接連撞上幾個直接卡點：

1. **`<input type="email">` 與 `<input type="number">` 無法打字**：`crates/dom/src/ua_shadow.rs` 已為兩者建好 inner editor，但 `crates/dom_api/src/editing.rs` 的 `is_text_field` 與 `crates/renderer/src/frame_view.rs` 直接綁定 `selection_applies`（HTML 規範對 `email`/`number` 不暴露 `selectionStart`），導致 Google 登入第一頁的 `<input type="email">` 與常見 2FA `<input type="number">` 完全打不進字、也沒有游標；且 `crates/dom/src/input.rs` 每次編輯立刻 `sanitize` 會吞掉 `number` 的中間輸入（`"-"`、`"1e"`）與 `email multiple` 的尾端空白。
2. **無法貼上密碼或全選**：`crates/dom_api/src/input.rs` 直接忽略所有帶 `Ctrl`/`Alt`/`Meta` 的按鍵；系統剪貼簿（`crates/shell/src/window.rs` 的 `SystemClipboard`）只接在網址列，sandboxed renderer 拿不到剪貼簿，也沒有 `Cmd/Ctrl+A/C/V/X` 與 `ClipboardEvent`。
3. **滑鼠點不到游標位置、看不見超長輸入與 placeholder 游標**：點擊文字框只移焦點，無法定位游標、拖曳反白或雙擊選詞；`<input>` 超出框寬直接裁切不橫向捲動；顯示 placeholder 時 `crates/layout/src/lib.rs` 讓 inner editor 高度歸 0，游標被裁掉看不見。
4. **進階鍵盤與輸入法缺失**：`<textarea>` 按 `↑`/`↓` 會捲頁而非移游標，無法 `Cmd/Ctrl+Z` 復原，`crates/shell/src/browser_view.rs` 在 macOS 會把網頁文字欄的 `Cmd+←/→` 攔截成上一頁／下一頁，且 `crates/shell/src/window.rs` 已接好的 winit `WindowEvent::Ime` 未連到網頁，無法打中文／日文。

**目標**

1. 讓全部文字類 `<input>`（含 `email`、`number`）與 `<textarea>` 具備與 Chrome 一致的日常鍵盤、滑鼠、捲動、Undo/Redo、剪貼簿與 IME 編輯能力。
2. 所有新增跨行程訊息皆以 `#[derive(MaxWireLen)]` 與有界容器（`BoundedString`／`BoundedBigBuffer`）實作，零新增 `legacy_unbounded`、零新增 `unsafe`、零新增外部 crate，且嚴守 Browser 邊界授權（一次性 `ClipboardToken`、不可信輸入 panic lint）。
3. 讓 `TextFragment::offset_for_x`、剪貼簿通道與 IME 協定保持通用設計，方便未來一般頁面文字選取與 `contenteditable` 複用。
4. 維持 `dom_wasm` WIT 零擴張（新增 DOM 介面 `ClipboardEvent`、`DataTransfer`、`CompositionEvent` 僅對 JS 暴露）。

**不在範圍內**

- `contenteditable` 編輯、`document.designMode` 與 `document.execCommand`。
- 一般頁面非控制項文字的滑鼠拖曳選取與複製（`user-select`、跨節點 Selection hit-test、`innerText` 級 `Selection.toString()`）。
- 富文字剪貼簿（`text/html`、圖片、`FileList`）、非同步 Clipboard API（`navigator.clipboard`）與拖放（Drag & Drop / `DragEvent`）。
- 日期與時間類 `<input>`（`date`/`time`/`month`/`week`/`datetime-local`）的分段編輯與原生選擇器。
- 右鍵操作選單（`contextmenu` 的剪下／複製／貼上選單）與拼字檢查（`spellcheck`）。
- Chromium 的 `BackspaceStateMachine` 單字元拆刪細則（維持 UAX #29 grapheme cluster 刪除）。

**要解決的 `docs/limitations.md` 項目**

- 「Paint 和 raster」的「游標」：移除 `email`/`number` 打不進字與沒有游標、以及顯示 placeholder 時不畫游標的限制。
- 「捲動」的「文字編輯只有文字控制項裡最小的一部分」與「打字時不把 caret 捲進視野」：更新為完整文字控制項編輯現狀，移除已實作的 `email`/`number`、剪貼簿、Ctrl+A、字詞移動／刪除、`<textarea>` `↑`/`↓` 與折行 `Home`/`End`、Undo/Redo、IME／`CompositionEvent`、Mac `Cmd+↑/↓` 與 `RevealSelection`／inner editor 橫向捲動等限制。
- 「Bindings 和 DOM API」的「`Selection`」（順手修正已過時的 `selectionchange` 敘述）、「`<input>` 的值／`badInput`」（`number` 的 `badInput` 已實作；並同步更新 `WebDriver` 的 `Element Clear`）、「表單控制項的行為」（文字框捲動與 `text-overflow: ellipsis`、滑鼠選取文字控制項範圍）。
- 「事件」的「UI Events 與 Pointer Events」（新增 `CompositionEvent`、`ClipboardEvent` 與最小純文字 `DataTransfer`）、「Event handler」（新增 `oncopy`/`oncut`/`onpaste`）與「編輯鍵加上 Ctrl、Alt、Cmd 時不編輯、不移動」。

## 設計概要

從使用者與網頁作者的角度看：

- 在 `<input type="email">`（例如 Google 登入頁）與 `<input type="number">` 中可以直接打字、看到游標並反白選取；輸入 `"-"` 或 `"1e"` 等尚未完成的數字時畫面保留不清空，`.value` 回傳 `""` 且 `validity.badInput === true`，提交表單會觸發 Chrome 同款驗證提示 `"Please enter a number."`。
- 點進帶 `placeholder` 的空白文字框即可看見游標閃爍在開頭；輸入超出 `<input>` 寬度的長 email 或密碼時，文字框自動橫向捲動跟隨游標，聚焦時不畫省略號。
- 用滑鼠點擊文字控制項會將游標放到對應字元（含連字平分與 `<textarea>` 多行位置）；拖曳可選取文字（拖出框外持續追蹤並自動捲動）、Shift+點擊可延伸選取、雙擊選詞、三擊選取整行（`<input>` 為全選）。
- `Cmd/Ctrl+A` 全選、`Ctrl`/`Option` + 方向鍵／`Backspace`/`Delete` 以字詞移動與刪除、`<textarea>` 可用 `↑`/`↓` 沿視覺折行上下移並記憶水平位置、`Home`/`End` 到視覺行首尾、`Cmd/Ctrl+Z` 與 `Cmd+Shift+Z`/`Ctrl+Y` 復原／重做；macOS 上在文字框內按 `Cmd+←/→` 移至行首尾而不再誤觸回上一頁。
- `Cmd/Ctrl+C/V/X` 讀寫系統剪貼簿並派發標準 `copy`/`cut`/`paste` `ClipboardEvent`（帶純文字 `clipboardData`），監聽 `onpaste` 的 2FA 驗證碼輸入框可直接運作；`<input type="password">` 禁止複製與剪下。
- 聚焦一般文字控制項時可直接使用作業系統輸入法（中文注音／拼音、日文等），候選字視窗跟隨游標位置、組合中文字畫底線並派發 `compositionstart`/`compositionupdate`/`compositionend`；聚焦 `<input type="password">` 時自動停用輸入法。

## 詳細設計

### 1. `<input type="email">`、`number` 與 `editing_value`／`badInput`（決定 `2A`）

- **`crates/dom/src/text_control.rs`**：
  - 新增 `is_text_editable(element) -> bool`：對 `<textarea>` 與 `<input type=text|search|url|tel|password|email|number>` 回傳 `true`；既有 `selection_applies(element)` 維持不變（僅 WebIDL `selectionStart`/`selectionEnd`/`selectionDirection`/`setSelectionRange`/`setRangeText` 使用，對 `email`/`number` 照 HTML 規範回 `null` 或丟 `InvalidStateError`）。
  - 內部編輯選取方法（`user_selection`、`set_user_selection`）對所有 `is_text_editable` 控制項皆可讀寫；`crates/dom_api/src/editing.rs` 與 `crates/renderer/src/frame_view.rs` 改用 `is_text_editable` 判斷可打字、可繪製游標與可繪製選取。
- **`crates/dom/src/input.rs`**：
  - `InputType` 新增惰性欄位 `editing_value: LocalExternal<Cell<Option<DomString>>>`（預設 `None`）。
  - 當使用者編輯 `email`/`url`/`number` 且原始輸入文字與 `sanitize()` 結果不同時（例如 `email multiple` 尾端空白、或 `number` 的 `"-"`／`"1e"`／`"abc"`），保留原始字串於 `editing_value`，同時將 sanitized 結果存入 `value`；當兩者相同、或 script 寫入 `.value`、`reset()`、`stepUp()`/`stepDown()`、或切換 `type` 屬性時，將 `editing_value` 清為 `None`。
  - 新增 `text_control_display_value(element) -> DomString`（優先回傳 `editing_value`，否則回傳 `text_control_value`）：供 `ua_shadow::sync_text`（繪製文字）、`:placeholder-shown`（`dom/src/form_state.rs`）、游標／選取 clamp 與編輯操作讀取；WebIDL `.value` 與表單送出維持回傳 sanitized `input_value()`。
- **`crates/dom/src/validity.rs`**：
  - `input_bad_input(element, kind)`：當 `kind == InputKind::Number` 且 `editing_value` 為 `Some(s)` 且 `!s.is_empty()`（代表使用者輸入了無法解析為合法浮點數的非空字串）時回傳 `true`；`validationMessage` 對 `bad_input` 回傳 `"Please enter a number."`（Chrome 英文原句）。
  - `crates/dom_api/src/webdriver.rs` 的 `Element Clear` 改檢 `text_control_display_value` 非空（涵蓋 `badInput` 的 `number` 欄位），清空時連同 `editing_value` 一併歸空。

### 2. Placeholder 游標、`<input>` 橫向捲動與 `RevealSelection`（決定 `5A`）

- **Placeholder 顯示時的游標**：
  - 目前 `crates/layout/src/lib.rs` 在父節點含有 `placeholder` 時略過 inner editor 的 `empty_line` 高度，使空的帶 placeholder 輸入框游標落於 placeholder 下方並被裁切。
  - 調整單行／多行文字控制項 placeholder 與 inner editor 的疊合排版（對齊 Blink `LayoutTextControlSingleLine` / `LayoutTextControlMultiLine`：placeholder 以不佔流高的方式疊於 inner editor 同一起點，讓 inner editor 維持 `empty_line` 一行高度；或空編輯器游標直接對齊內容盒第一行起點），同時確保既有 placeholder reftest 像素不退步、且聚焦時游標以控制項自身的 `caret-color`/`color` 繪製於 placeholder 起點之前。
- **`<input>` 橫向捲動與 `RevealSelection`**：
  - 單行 `<input>` 的 `::-internal-inner-editor` 已是 `overflow: hidden` 捲動容器；編輯、刪除、移動游標、延伸選取、貼上與 IME 更新後，皆呼叫 `FrameLayout::reveal_text_control_caret`：
    1. 更新至 layout 後取得游標矩形（相對於 inner editor 內容座標）；
    2. 單行 `<input>`：調整 inner editor 的 `scroll_x` 使游標維持在內容可見寬度內（保留 1 px 游標寬度與與 Chrome 一致的邊緣露出量），且失焦時僅在 `<input>` 套用 `text-overflow: ellipsis` 時重設 `scroll_x` 回 `0`（一般 `text-overflow: clip` 保留 `scrollLeft`，對齊 Chrome；決定 `1B`）；聚焦時暫停 `text-overflow: ellipsis` 裁切符號。
    3. `<textarea>`：調整 `<textarea>` 自身的 `scroll_x`/`scroll_y` 使游標落入可見 scrollport，並依 `scrollIntoView` 的 minimal scroll 讓控制項游標落入外層視口。
  - `crates/dom_api/src/geometry.rs` 與 `crates/dom_api/src/scroll.rs` 將單行文字 `<input>` 的 `scrollLeft`、`scrollWidth`、`scrollTo`/`scrollBy` 直接代理至 UA shadow `::-internal-inner-editor`（對齊 Chrome；決定 `1B`）。

### 3. 進階鍵盤導覽與有界 Undo / Redo（決定 `5A`）

- **跨平台快捷鍵對映**（與 `crates/shell/src/omnibox.rs` 一致，集中於 `crates/dom_api/src/editing.rs`）：
  - `primary`：macOS 為 `Meta`（`Cmd`）、Windows/Linux 為 `Ctrl`；`word`：macOS 為 `Alt`（`Option`）、Windows/Linux 為 `Ctrl`。
  - 全選：`primary + A`（對所有 `is_text_editable` 生效，含 `readonly`）。
  - 字詞移動／選取：`word + ArrowLeft/ArrowRight`（加 `Shift` 延伸），複用 `crates/text/src/analysis/mod.rs` 的 `prev_word_boundary`／`next_word_boundary`（UAX #29）。
  - 字詞刪除：`word + Backspace`（`deleteWordBackward`）、`word + Delete`（`deleteWordForward`）。
  - macOS 行／全文導覽與刪除：`Cmd + ArrowLeft/ArrowRight`（視覺行首尾，加 `Shift` 延伸）、`Cmd + ArrowUp/ArrowDown`（全文頭尾，加 `Shift` 延伸）、`Cmd + Backspace`（`deleteSoftLineBackward` 刪至行首）；Windows/Linux 全文頭尾：`Ctrl + Home/End`（加 `Shift` 延伸）。
  - 非編輯快捷鍵（如 `primary + R`/`L`/`T`/`W` 等未消耗按鍵）維持原狀不吞掉。
- **每控制項有界 Undo / Redo 堆疊**：
  - 在 `crates/dom/src/text_control.rs` 新增惰性 `UndoStack`（掛於 `LocalExternal<RefCell<Option<UndoStack>>>`，未經使用者編輯的控制項為 `None`，零常駐配置）。
  - 單一控制項上限：`MAX_UNDO_ENTRIES = 100` 且總字元預算上限 `MAX_UNDO_UTF16_UNITS = 1_048_576`（超限淘汰最舊一筆，防止大貼上造成記憶體無界成長）。
  - 合併規則（對齊 Blink `TypingCommand`）：連續同類單字元輸入（非空白轉折或同一批次）或連續 `Backspace`/`Delete`（游標緊鄰）合併為同一筆 undo 步；非相鄰編輯、貼上、剪下、換行、IME commit 自成獨立一步；新編輯清空 `redo` 堆疊；script 呼叫 `.value = ...`、`setRangeText`、`reset()` 或切換 `type` 清空整個 `UndoStack`。
  - 觸發方式：`primary + Z` 派發 `beforeinput("historyUndo")` → 還原快照與選取 → `input("historyUndo")`；`primary + Shift + Z`（全平台）或 `Ctrl + Y`（非 macOS）派發 `beforeinput("historyRedo")` → 重做快照與選取 → `input("historyRedo")`。

### 4. `TextFragment::offset_for_x`、視覺行查詢與滑鼠選取（決定 `1A`、`5A`）

- **`crates/layout/src/fragment.rs` 與 `crates/layout/src/caret.rs`**：
  - 為 `TextFragment` 新增 `offset_for_x(x: f32) -> (usize, CaretAffinity)`（演算法參考 `crates/text/src/line.rs` 的 `ShapedLine::byte_for_x`：依 cluster 中點歸屬前後 UTF-16 offset、對連字 cluster 做字元等分、同時支援 RTL run 順序），並將其設計成通用於任何 `TextFragment`（未來一般文字選取直接複用）。
  - 為文字控制項的 inner editor 提供視覺行查詢介面（透過 `dom_api::FrameLayout` 暴露給 `dom_api`）：
    - `text_control_offset_for_point(element, point_css) -> Option<u32>`：將視窗 CSS 座標扣掉控制項與 inner editor 捲動位移後，夾至最近視覺行並轉為 UTF-16 offset（點在行左／右空白外夾到行首／行尾，點在首行上方／末行下方夾到開頭／結尾）。
    - `text_control_visual_line_bounds(element, offset, affinity) -> Option<(u32, u32)>`：回傳游標所在排版視覺行的 UTF-16 `[start, end)`，供 `<textarea>` 的 `Home`/`End` 與三擊選行使用。
    - `text_control_move_vertical(element, offset, affinity, preferred_x: Option<f32>, line_delta: i32) -> Option<(u32, CaretAffinity, f32)>`：依排版後視覺行上下移 1 行或 1 頁（`PageUp`/`PageDown`），維持水平目標 `preferred_x`（橫向移動或編輯時重設 `preferred_x`）。
- **滑鼠文字編輯互動（`crates/dom_api/src/input.rs`）**：
  - 僅在 `mousedown` 左鍵（主鍵）命中 `is_text_editable` 控制項的編輯區（排除 search 清除鈕與 number 上下鈕）且 `mousedown` 未被 `preventDefault()` 時觸發：
    - `click_count == 1`（無 Shift）：將游標移至點擊 offset 並啟動控制項滑鼠選取拖曳狀態（記錄 `anchor`、`granularity = Character`）。
    - `click_count == 1`（按住 Shift）：保留既有選取起點（anchor），延伸至點擊 offset。
    - `click_count == 2`（雙擊）：選取點擊 offset 所屬字詞（UAX #29 word boundary），並以 `granularity = Word` 進入拖曳狀態（拖曳時按字詞為單位延伸）。
    - `click_count >= 3`（三擊）：`<input>` 全選、`<textarea>` 選取該視覺／邏輯整行，並以 `granularity = Line` 進入拖曳狀態。
  - `mousemove`（拖曳中）：持續呼叫 `text_control_offset_for_point` 更新選取 focus 端點、觸發 `RevealSelection`（拖出邊界時自動捲動）並標記重繪；`mouseup` 結束拖曳。跨行程 OOPIF 直接複用 `crates/browser/src/input_router.rs` 既有的 `MouseCapture`（左鍵放開前持續將滑鼠移動送回原 local root）。

### 5. 跨行程剪貼簿與 `ClipboardEvent`（決定 `3A+`）

- **協定與 `MaxWireLen`（`crates/protocol/src/input.rs`、`crates/protocol/src/renderer.rs`）**：
  - 新增 `ClipboardToken(pub u64)`（`0` 表示無效；`#[derive(MaxWireLen)]`）與 `ClipboardAction { Copy, Cut, Paste }`。
  - `InputEvent::Key`（`protocol::input::KeyboardEvent`）附帶固定大小 `clipboard_token: Option<ClipboardToken>`（僅在 Browser 辨識到使用者按下 `Cmd/Ctrl+C/X/V` 時由 Browser 填入非零單調 token）與 `mac_shortcuts: bool`（1 byte，由 `InputRouter` 依 `BrowserView::set_mac` 填寫，讓雙平台情境在任意主機 OS 上皆能完整覆蓋 macOS／非 macOS 快捷鍵；決定 `3A`），絕不新增 `legacy_unbounded`。
  - 定義常數：`MAX_CLIPBOARD_INLINE_BYTES: usize = 65_536`（64 KiB）、`MAX_CLIPBOARD_TOTAL_BYTES: usize = 16 * 1024 * 1024`（16 MiB）。
  - 新增有界 `ClipboardPayload`（決定 `2A`：原本規劃 64 KiB 以上走 `ipc::data_pipe`，因 `ipc::endpoint` 禁止未受信任 renderer 開啟 `data_pipe`［`peer_may_open_pipes = false`］且 `RendererHostMsg` 需 `Clone`，改採既有有界 `BoundedBigBuffer<MAX_CLIPBOARD_TOTAL_BYTES>`，對齊 RFC 0203 `<= 64 MiB` 完整資料塊規則）：
    - `Inline(BoundedString<MAX_CLIPBOARD_INLINE_BYTES>)`（64 KiB 以內零額外記憶體區直接內聯）
    - `Large(BoundedBigBuffer<MAX_CLIPBOARD_TOTAL_BYTES>)`（64 KiB～16 MiB 經 `ipc::shared_buffer` 零拷貝傳輸，超 16 MiB 於建構與反序列化兩端截斷／拒收，完全守住 `IS_FULLY_BOUNDED == true` 與零 `legacy_unbounded`）。
  - 新增訊息（皆附 `#[derive(MaxWireLen)]` 與 `/// @boundary` 標註，更新 `crates/protocol/MESSAGES.md`）：
    - `RendererHostMsg::RequestClipboardPaste { token: ClipboardToken }`
    - `RendererMsg::DeliverClipboardPaste { token: ClipboardToken, payload: Option<ClipboardPayload> }`
    - `RendererHostMsg::WriteClipboard { token: ClipboardToken, payload: ClipboardPayload }`
  - `BadMessageReason` 新增 `InvalidClipboardRequest`（於 `crates/browser/src/bad_message.rs` 的 `sender_guard()` 登記為 `BadMessageGuard::SenderChecked`；決定 `2A`）：偽造 `ClipboardToken(0)`、無效 UTF-8 `WriteClipboard` 或超過 16 MiB 的線材反序列化一律觸發 `BadMessage`；已過期／已消費／換行程競態的非零 token 寬容忽略；`InputRouter` 於互動模式設 `INTERACTIVE_PASTE_TIMEOUT = 2s`（headless／自動化模式不設短逾時以保確定性）。
- **Browser 保序排隊與授權（`crates/browser/src/input_router.rs`、`crates/browser/src/web_contents.rs`）**：
  - `InputRouter` 複用與 `focus_advance` 同構的排隊機制：送出帶 `Paste` `ClipboardToken` 的 `KeyDown` 時進入 `pending_paste` 狀態，扣留該 `KeyDown` 的 `InputEventAck` 並暫存後續輸入（如 `KeyUp('v')`、`KeyDown('Enter')`），附安全逾時與分頁切換／崩潰排空保護。
  - 若 renderer 處理 `KeyDown` 後未呼叫 `RequestClipboardPaste`（例如頁面 `keydown.preventDefault()` 或焦點不可貼上），收到該 `KeyDown` 的 `InputEventAck` 時立刻作廢 token 並放行排隊事件，**剪貼簿從未離開 Browser**。
  - 若 renderer 呼叫 `RequestClipboardPaste(token)`，Browser 驗證 `(RendererId, LocalFrameToken, token)` 匹配並消費 token，透過 `ContentsEvent::ReadClipboard` 向 `shell` UI thread 讀取 `Clipboard`（真視窗用 `SystemClipboard`，headless／測試用注入的 `MemoryClipboard`），送出 `DeliverClipboardPaste` 並在該次貼上完成後放行佇列中的 `KeyUp`／`Enter` 與 `InputEventAck`。
  - `Copy`/`Cut` 的 `WriteClipboard(token, payload)` 驗證 token 並消費後，透過 `ContentsEvent::WriteClipboard` 交由 `shell` 寫入剪貼簿。
- **DOM `ClipboardEvent` 與最小純文字 `DataTransfer`（`crates/dom/`、`crates/dom_api/`、`crates/dom_js/`）**：
  - 僅對 JS 暴露（不擴 `dom_wasm` WIT）：
    - `ClipboardEvent`（繼承 `Event`）：建構子 `new ClipboardEvent(type, init?)`、getter `clipboardData: DataTransfer?`。
    - 最小 `DataTransfer`：建構子 `new DataTransfer()`、`types`（凍結陣列）、`getData(format)`（支援 `"text/plain"` 與別名 `"text"`，區分大小寫不敏感正規化，對照 HTML）、`setData(format, data)`、`clearData(format?)`、`dropEffect`/`effectAllowed`（預設 `"none"`/`"uninitialized"`）與讀寫模式（`paste` 時為唯讀、`copy`/`cut` 時為唯寫，事件派發結束後轉保護模式，對齊 HTML Drag & Drop / Clipboard 規範）。
    - `GlobalEventHandlers` 補上 `oncopy`、`oncut`、`onpaste`（含 HTML content attribute）。
  - 派發規則：
    - `Paste`：建立唯讀 `DataTransfer` 放入剪貼簿純文字 → 派發 `paste`（bubbles、cancelable、composed）→ 若未取消則對可編輯且非 `readonly` 控制項走 `beforeinput("insertFromPaste")` → 依控制項型別清理換行與 `maxlength` 截斷寫入 → `input("insertFromPaste")`。
    - `Copy`：`<input type="password">` 禁止複製（不讀出密碼、不寫入系統剪貼簿）；其他控制項若有選取則派發 `copy`（唯寫 `DataTransfer`），未取消時以選取文字寫入剪貼簿，已取消但 listener 呼叫過 `setData("text/plain", ...)` 時以該資料寫入剪貼簿。
    - `Cut`：`<input type="password">` 禁止剪下；唯讀控制項僅當成無剪下；其他控制項派發 `cut`，未取消時寫入選取文字至剪貼簿並走 `beforeinput("deleteByCut")` → 刪選取 → `input("deleteByCut")`。

### 6. 系統 IME、`UpdateTextInputState` 與 `CompositionEvent`（決定 `4A`）

- **協定（`crates/protocol/src/renderer.rs`、`crates/protocol/src/input.rs`）**：
  - 新增固定大小 `TextInputState { editable: bool, ime_enabled: bool, caret_rect: Option<RectF> }`（`#[derive(MaxWireLen)]`；`caret_rect` 為相對於該 local root viewport 的 CSS px，由 Browser 對非主 frame local root 疊加父 frame 座標或透過 `BrowserView` 加上網頁槽位偏移量轉成視窗座標）。
  - 新增 `RendererHostMsg::UpdateTextInputState(TextInputState)`（renderer 僅在狀態或游標矩形實際改變時於 `after_task`／lifecycle 後節流送出，對 `<input type="password">` 設 `editable: true, ime_enabled: false`）。
  - `InputEvent` 新增兩個有界 variant（皆 `#[derive(MaxWireLen)]`，零 `legacy_unbounded`）：
    - `ImePreedit { text: BoundedString<MAX_IME_TEXT_BYTES>, cursor: Option<(u32, u32)> }`（如 `MAX_IME_TEXT_BYTES = 4_096`）
    - `ImeCommit { text: BoundedString<MAX_IME_TEXT_BYTES> }`
- **Browser 與 Shell（`crates/browser/src/web_contents.rs`、`crates/shell/src/browser_view.rs`）**：
  - `WebContents` 保存當前 focused local root 的 `TextInputState`（於切換焦點、換行程或崩潰時重設為預設值），透過 `ContentsEvent::TextInputStateChanged` 通知 `BrowserView`。
  - `BrowserView::ime_area()`：omnibox 聚焦時維持原有路徑；否則若活躍分頁的 `TextInputState.ime_enabled` 為 `true` 且具 `caret_rect`，加上網頁視窗偏移量回傳給 `crates/shell/src/window.rs`，驅動 `window.set_ime_allowed(true)` 與 `window.set_ime_cursor_area(...)`。
  - `BrowserView::ime_preedit` / `ime_commit`：omnibox 未聚焦時透過 `WebContents::handle_input` 轉送 `InputEvent::ImePreedit` / `ImeCommit` 至 `focused_local_root()`。
  - `BrowserView::command_for`：將 `in_field` 擴充為 `omnibox_focused || active_tab_text_editable`，解除 macOS `Cmd+ArrowLeft`/`ArrowRight` 在網頁文字框內被攔截為上一頁／下一頁的衝突。
- **DOM `CompositionEvent`、組合區狀態與底線繪製（`crates/dom/`、`crates/dom_api/`、`crates/dom_js/`、`crates/paint/`）**：
  - 僅對 JS 暴露 `CompositionEvent`（繼承 `UIEvent`）：建構子 `new CompositionEvent(type, init?)`、getter `data: String`、`initCompositionEvent(...)`；在 `KeyboardEvent` 與 `InputEvent` 的 `isComposing` 於組合進行中回傳 `true`。
  - 在 `crates/dom/src/text_control.rs` 記錄活躍組合區 `CompositionState { range_start_utf16, range_end_utf16, preedit_cursor }`（僅活躍組合時存在）：
    - 收到非空 `ImePreedit`：若尚未開始組合，先刪除既有選取並派發 `compositionstart`（`data` 為原選取文字）；接著派發 `beforeinput("insertCompositionText", data, isComposing: true, cancelable: false)`、將組合文字寫入控制項顯示值（不於 preedit 階段套用 `maxlength` 以免截斷注音／拼音中間字元；決定 `3A`）並更新 `CompositionState`、派發 `compositionupdate` 與 `input("insertCompositionText", data, isComposing: true)`。
    - 收到空 `ImePreedit`（取消組合）：移除組合文字、清除 `CompositionState`、派發 `compositionend`（`data: ""`）。
    - 收到 `ImeCommit`：若組合進行中，依扣除組合區後的剩餘 `maxlength` 空間截斷（決定 `3A`）並取代組合區為定稿文字、清除 `CompositionState`、記入單筆 Undo 步、派發 `beforeinput("insertCompositionText", cancelable: false)` → `input("insertCompositionText")` → `compositionend`（`data` 為定稿文字）；若未先有 preedit 而直接收到 `ImeCommit`（如部分輸入法／符號面板），照 Chromium 走 `insertText` 直接插入。
    - 失焦（在 `commit`／`change`／`blur` 之前）或滑鼠按下時，若仍有活躍組合，就地定稿並派發 `compositionend`（決定 `3A`）；script 修改 `.value` 或觸發重設時清除 `CompositionState`。
  - `crates/paint/src/lib.rs` 與 `crates/renderer/src/frame_view.rs`：為 `CompositionState` 區間繪製組合底線（1 CSS px 實線，有子區段 `cursor` 時加粗或區分，風格對齊 `crates/shell/src/omnibox.rs` 的 preedit 底線）。

### 測試

- **單元測試與整合測試**：
  - `dom`／`dom_api`／`dom_js`：`email`/`number` 編輯、`editing_value` 與 `validity.badInput`（`"-"`、`"1e"`、`"1e3"`、`reset()`、`.value` 覆寫、`:placeholder-shown`）、字詞移動／刪除、Mac/Win 快捷鍵對映、Undo/Redo 合併與預算上限、`ClipboardEvent` 與 `DataTransfer` 讀寫模式、`CompositionEvent` 完整生命週期與失焦收尾。
  - `layout`／`paint`：`TextFragment::offset_for_x`（ASCII、多字節 UTF-8/UTF-16 surrogate pair、連字平分、RTL）、`<textarea>` 視覺折行上下移與 `preferred_x`、placeholder 顯示時游標位置、`inner-editor` 橫向捲動與 `RevealSelection`。
  - `browser`／`protocol`／`shell`：
    - `MaxWireLen` 編譯期驗證與 `protocol/tests/it/boundary.rs`、`sanity.py boundary`；
    - 跨行程剪貼簿整合測試（使用注入的 `MemoryClipboard`，覆蓋 `keydown.preventDefault()` 不洩漏剪貼簿、`Ctrl+V` 後 0 ms 緊接 `KeyUp` 與 `Enter` 嚴格保序、64 KiB 以上走 `BoundedBigBuffer` 共用記憶體、`<input type="password">` 禁複製／剪下、重用／偽造 `ClipboardToken` 檢查）；
    - 跨行程滑鼠點擊定位、拖曳選取（含 OOPIF）、雙擊選詞、三擊選行／全選與自動捲動；
    - 跨行程 IME 合成事件整合測試（`UpdateTextInputState` 回報、`password` 欄關閉 IME、`ImePreedit`/`ImeCommit` 派發 `CompositionEvent` 與 preedit 繪製、macOS `Cmd+←/→` 不誤觸上一頁）。
- **WPT 與情境測試**：
  - 跑與檢視現有相關 WPT（`html/semantics/forms/the-input-element/`、`html/semantics/forms/constraints/`、`uievents/`、`input-events/`、`clipboard-apis/` 與 `editing/` 中文字控制項相關項目）及 `wdspec` 的 `element_clear` / `element_send_keys`。
  - 新增文字控制項編輯互動展示區於 `resources/demo.html`（`about:demo`）與對應情境測試（涵蓋 `email`/`number` 登入表單流、滑鼠定位選取、剪貼簿貼上、`<textarea>` 折行與 Undo/Redo）。
- **Mutation test 與手動確認**：
  - 每一段完成皆撰寫並執行對應 mutation test（`python3 scripts/test.py mutate`）。
  - 真實視窗 OS 輸入法（Windows 微軟注音／macOS 注音）候選字視窗貼齊游標位置需做手動視窗確認（自動化驗證 `ime_area()` 座標與合成 IME 事件）。

### 分階段

分成 4 個邊界獨立、可逐段審核與驗證的階段：

1. **第 1 段（`email`/`number`、`badInput`、單行進階鍵盤、Undo/Redo、Placeholder 游標與 `RevealSelection` 捲動）**：
   - 拆出 `is_text_editable`，實作 `editing_value` 與 `number` `validity.badInput`（含 WebDriver `Element Clear`）。
   - 實作 `Cmd/Ctrl+A` 全選、字詞移動／刪除、Mac 單行刪除鍵與有界 Undo/Redo 堆疊。
   - 修復 placeholder 顯示時游標不可見，實作 `<input>` `inner-editor` 橫向捲動、聚焦隱藏 `text-overflow: ellipsis` 與編輯／移游標時的 `RevealSelection`。
   - 單元／整合測試與第 1 段 mutation test。
2. **第 2 段（`TextFragment::offset_for_x`、滑鼠定位與選取、`<textarea>` 視覺折行鍵盤）**：
   - 在 `layout` 實作 `TextFragment::offset_for_x`（含連字平分與 RTL 支援）及文字控制項視覺行查詢。
   - 實作滑鼠單擊定位、拖曳選取（含自動捲動與跨行程 `MouseCapture`）、Shift+點延伸、雙擊選詞、三擊選行／全選。
   - 實作 `<textarea>` 視覺折行 `ArrowUp`/`ArrowDown`（含 `preferred_x`）、`PageUp`/`PageDown`、視覺 `Home`/`End`、`Cmd+↑/↓` 與 `Ctrl+Home/End`。
   - 單元／整合測試與第 2 段 mutation test。
3. **第 3 段（跨行程剪貼簿 `3A+`、`ClipboardEvent` 與最小純文字 `DataTransfer`）**：
   - 在 `protocol`/`browser`/`shell` 實作一次性 `ClipboardToken`、`InputRouter` 待貼上排隊保序、有界 `ClipboardPayload`（64 KiB inline／16 MiB `BoundedBigBuffer`）與 `MemoryClipboard` 測試底座。
   - 僅對 JS 暴露 `ClipboardEvent`、`DataTransfer` 與 `oncopy`/`oncut`/`onpaste`，實作 `Cmd/Ctrl+C/V/X`（`password` 禁複製／剪下）。
   - 跨行程整合測試與第 3 段 mutation test。
4. **第 4 段（系統 IME `4A`、`CompositionEvent`、快捷鍵修正與全案收尾）**：
   - 實作 `UpdateTextInputState`（含 `password` 關閉 IME 與 macOS `Cmd+←/→` 解除衝突）、`InputEvent::ImePreedit`/`ImeCommit` 與 `BrowserView` IME 接線。
   - 僅對 JS 暴露 `CompositionEvent`、組合期間 `isComposing`、`CompositionState` 與 preedit 底線繪製。
   - 補齊 `about:demo` 與情境測試、更新 `docs/limitations.md`／`docs/architecture.md`／`crates/*/README.md` 與 `progress.md`，執行第 4 段 mutation test 與全 workspace 驗證。

## 缺點

- `3A+` 的非同步剪貼簿讀取搭配 `InputRouter` 排隊雖已消除 `keyup` 與後續 `Enter` 的亂序，但在極端情況（`keydown` handler 內以 `setTimeout(0)` 競速讀取貼上結果）下仍與 Chrome 的同步 `ClipboardHost` 有微小時序差。
- `InputType` 新增惰性 `editing_value` 與控制項新增惰性 `UndoStack` 會略增 `InputType`／`TextArea` 結構體幾個 word（平時未編輯時為 `None`，不配置堆記憶體）。
- `ClipboardEvent`/`DataTransfer`/`CompositionEvent` 初期僅對 JS 暴露、不擴 `dom_wasm` WIT，且 `DataTransfer` 僅支援純文字 `text/plain`（不含富文字 HTML 與檔案）。
- 實機 OS 輸入法候選窗貼齊游標位置因依賴作業系統 IME 框架，自動化只能覆蓋 `ime_area()` 座標換算與合成 IME 事件，實際視覺貼齊仍須手動確認。

## 理由和其他做法

- **為什麼先只做文字控制項（`1A` vs `1B`/`1C`）**：文字控制項內部是受控單一 `#text` 節點，直接解除 Google 登入與所有網站表單卡點；`1B` 會把 `user-select`、跨節點 hit-test 與 `innerText` 級序列化混入，`1C` 更是數萬行級的富文字 DOM 編輯命令子系統。把 `offset_for_x`、剪貼簿與 IME 協議做通用即可避免日後返工。
- **為什麼幫 `number`/`email` 保留 `editing_value` 並實作 `badInput`（`2A` vs `2B`）**：直接對編輯過程套 `sanitize()` 會吞掉 `"-"`、`"1e"` 與 `email multiple` 空白，使數字與多信箱幾乎無法正常輸入；`2A` 的惰性 `editing_value` 成本極低且完全符合 HTML 規範。
- **為什麼採非同步一次性 `ClipboardToken` ＋ `InputRouter` 排隊保序（`3A+` vs `3B`/`3C`）**：`3B` 同步 IPC 在 Linux X11/Wayland 剪貼簿持有端卡頓時會凍住整個 renderer 且需額外同步逾時機制；`3C` 不發 `ClipboardEvent` 會讓監聽 `onpaste` 的 2FA 驗證碼欄位失效；`3A+` 複用既有 `InputRouter` 排隊模型，同時守住零阻塞、規則 2/8/9 安全邊界與嚴格事件順序。
- **為什麼納入 IME 與完整鍵盤／Undo／捲動（`4A`、`5A` vs `4B`、`5B`）**：`shell/window.rs` 的 winit IME 與 `crates/text` 的 word boundary 都已就緒，一次補完文字控制項的捲動、折行、Undo 與中文／日文輸入，能讓網頁表單體驗真正達到日常可用水準；且拆成 4 段可維持每段風險可控。

## 先例

- **Chromium / Blink**：`TextFieldInputType`（`EmailInputType`、`NumberInputType` 皆繼承）以 `InnerEditorValue()` 驅動 `BadInput()` 並維持 `SupportsSelectionAPI() == false`；`LayoutTextControlSingleLine` 負責單行橫向捲動與聚焦隱藏省略號；`SelectionModifier` 實作視覺折行 `↑`/`↓`（含 `preferred_x`）與字詞邊界；`UndoStack` 合併連續打字並於程式設 `.value` 時清空；`ClipboardHost` 與 `InputMethodController` 分別負責剪貼簿與 IME（本 RFC 的 `3A+` 比 Chromium 進一步以一次性 `ClipboardToken` 與非同步排隊強化程序邊界與避免同步卡死）。
- **machopo 既有網址列**：`crates/ui/src/text_editor.rs` 與 `crates/shell/src/omnibox.rs` 已建立跨平台快捷鍵對映、單行橫向跟隨、`ShapedLine::byte_for_x` 連字平分與 IME preedit 底線範式，本 RFC 在網頁文字控制項上沿用一致體驗並轉為 UTF-16 與 DOM 事件模型。

## 已決定的事項

2026-12-13 逐條確認：

1. **範圍邊界（`1A`）**：專注文字控制項（`<input type=text|search|url|tel|password|email|number>` 與 `<textarea>`）的完整編輯體驗，底層 `TextFragment::offset_for_x`、剪貼簿通道與 IME 協議設計為通用介面。不選 `1B`（同時做一般頁面文字滑鼠選取）與 `1C`（同時做 `contenteditable`）：避免混入 `user-select`/`innerText`/DOM 編輯命令樹使 RFC 過大。
2. **`email`/`number` 可編輯與 `badInput`（`2A`）**：拆出 `is_text_editable`（維持 `selection_applies` 符合 HTML WebIDL），在 `InputType` 增設惰性 `editing_value` 保留編輯中顯示字串並實作 `<input type="number">` 的 `validity.badInput`（含 `:placeholder-shown` 與 WebDriver `Element Clear` 對齊）。不選 `2B`（只開 `email` 或不做 `badInput`）：無法輸入負數／小數／科學記號與多信箱空白。
3. **跨行程剪貼簿與 `ClipboardEvent`（`3A+`）**：採非同步一次性 `ClipboardToken`（綁定 `(RendererId, LocalFrameToken)`）加上 `InputRouter` 排隊保序（與 `focus_advance` 同構）、64 KiB inline / 16 MiB `BoundedBigBuffer` 有界負載、僅對 JS 暴露 `ClipboardEvent` 與最小純文字 `DataTransfer`（含 `oncopy`/`oncut`/`onpaste`），`<input type="password">` 禁止複製／剪下。不選 `3B`（同步 IPC，易在 X11/Wayland 凍住 renderer）與 `3C`（無 `ClipboardEvent`，破壞監聽 `onpaste` 的 2FA 輸入框）。
4. **系統 IME 與 `CompositionEvent`（`4A`）**：納入為第 4 段，以固定大小 `UpdateTextInputState`（含 `password` 欄關閉 IME 與解決 macOS `Cmd+←/→` 衝突）＋ 有界 `ImePreedit`/`ImeCommit` 接通 `shell/window.rs` 既有 winit IME，僅對 JS 暴露 `CompositionEvent` 並繪製 preedit 底線。不選 `4B`（延後 IME）。
5. **完整編輯體驗與四段切分（`5A`）**：納入 placeholder 游標修復、`<input>` 橫向捲動與 `RevealSelection`、字詞移動／刪除、Mac 編輯組合鍵、`<textarea>` 視覺折行上下移（含 `preferred_x`）與每控制項有界 Undo/Redo，並切分為 4 個邊界獨立的階段實作。不選 `5B`（精簡版省略折行上下移與 Undo/Redo）。

2026-12-13 分段實作細節確認：

6. **單行 `<input>` `scrollLeft` 代理與失焦捲動歸零（`1B`）**：單行 `<input>` 的 `scrollLeft`、`scrollWidth`、`scrollTo`/`scrollBy` 直接代理至 UA shadow `::-internal-inner-editor`；失焦時（`editing::did_blur`）僅在 `<input>` 套用 `text-overflow: ellipsis` 時重設 `inner-editor` 橫向捲動回 `0`，一般 `text-overflow: clip` 保留捲動位置，對齊 Chrome。不選 `1A`（無條件失焦歸零）。
7. **剪貼簿大負載型別、`BadMessage` 分界與待貼上逾時（`2A`）**：超過 64 KiB 的剪貼簿純文字採既有有界 `BoundedBigBuffer<16 MiB>`（自動經 `ipc::shared_buffer` 零拷貝傳輸、`IS_FULLY_BOUNDED == true`、零 `legacy_unbounded`、維持 `ipc::endpoint` 的 `peer_may_open_pipes = false` 並對齊 RFC 0203 `<= 64 MiB` 完整資料塊規則）；偽造 `ClipboardToken(0)`、無效 UTF-8 `WriteClipboard` 或超過 16 MiB 的線材反序列化判 `BadMessageReason::InvalidClipboardRequest`（`BadMessageGuard::SenderChecked`），已過期／已消費／競態的非零 token 寬容忽略；`InputRouter` 於互動模式啟用 `INTERACTIVE_PASTE_TIMEOUT = 2s`（headless／自動化模式不設短逾時）。不選放寬 `peer_may_open_pipes` 或將過期非零 token 判為 `BadMessage`。
8. **跨平台快捷鍵旗標與 IME `maxlength`／收尾規則（`3A`）**：`protocol::input::KeyboardEvent` 新增 1-byte `mac_shortcuts: bool`（由 `InputRouter` 依 `BrowserView::set_mac` 填寫並透傳至 `dom_api::KeyInput::mac`），使雙平台情境在任意主機 OS 都能測到兩套快捷鍵；`ImePreedit` 不依 `maxlength` 截斷以保留注音／拼音中間字元，`ImeCommit` 則依扣除組合區後的剩餘 `maxlength` 空間截斷；`beforeinput("insertCompositionText")` 採 `cancelable: false`；失焦（於 `commit`/`change`/`blur` 之前）與滑鼠按下時就地確認活躍組合並派發 `compositionend`。不選 `cfg!(target_os = "macos")` 寫死（會使非 macOS 主機的 macOS 情境失敗）或在 preedit 階段硬截斷。

## 待決定

無。

## 之後的可能

- **一般頁面文字滑鼠選取與複製**：複用本 RFC 的 `TextFragment::offset_for_x` 與剪貼簿通道，補上跨節點 hit-test、`user-select`、`selectstart` 與 `innerText` 級 `Selection.toString()`。
- **`contenteditable` 與富文字編輯**：複用本 RFC 的剪貼簿、IME 與游標／選取基礎，建立 DOM 層級編輯命令與 `getTargetRanges()`。
- **非同步 Clipboard API（`navigator.clipboard`）與富文字／檔案剪貼簿**：在權限模型建立後擴充 `DataTransfer` 支援 `text/html` 與 `FileList`。
- **右鍵選單與自動填入（Autofill）**：在 UI 層補上 `contextmenu` 剪下／複製／貼上選單，以及表單 `autocomplete` 正規化與憑證自動填入。

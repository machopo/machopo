# RFC 0208 的進度：文字控制項編輯（`<input>` 與 `<textarea>`）

- 開始日期：2026-12-13
- 完成日期：2026-12-13
- 平台：Windows 11（`x86_64-pc-windows-msvc`）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：`email`/`number`、`badInput`、進階鍵盤、Undo/Redo、Placeholder 游標與 `RevealSelection` 捲動 | 完成 | 2026-12-13 |
| 第 2 段：`TextFragment::offset_for_x`、滑鼠定位與選取、`<textarea>` 視覺折行鍵盤 | 完成 | 2026-12-13 |
| 第 3 段：跨行程剪貼簿（`3A+`）、`ClipboardEvent` 與最小純文字 `DataTransfer` | 完成 | 2026-12-13 |
| 第 4 段：系統 IME（`4A`）、`CompositionEvent`、快捷鍵修正與全案收尾 | 完成 | 2026-12-13 |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| `email`/`number` 與 `badInput` | 拆出 `is_text_editable` 與 WebIDL `selection_applies`；`<input type=email>`／`<input type=number>` 打字、內部選取、`select()`、惰性 `editing_value`、`number` `validity.badInput`（`"-"`、`"1e"`、`"1e3"`、`valueMissing` 互動、`:placeholder-shown`）、WebDriver `Element Clear` 清除 `badInput` 欄位 | `cargo test -p dom --test it validity::`、`cargo test -p dom_api --test it editing::`、`cargo test -p dom_js --test it text_controls::` |
| 進階鍵盤與有界 Undo/Redo | `Cmd/Ctrl+A` 全選、UAX #29 字詞移動／刪除、Mac 編輯組合鍵（`Cmd+←/→/↑/↓`、`Cmd+Backspace`）與 Windows/Linux `Ctrl+Home/End`、`KeyboardEvent.mac_shortcuts` 雙平台轉發、每控制項有界 Undo/Redo（100 步 / 1 MiB UTF-16、相鄰合併、redo 清空、script 寫值清空） | `cargo test -p dom --lib`、`cargo test -p dom_api --lib`、`cargo test -p dom_api --test it editing::` |
| Placeholder 游標、橫向捲動與 `RevealSelection` | placeholder 顯示時游標以控制項 `caret-color` 畫於首行可見區；單行 `<input>` `scrollLeft`/`scrollWidth` 代理 `::-internal-inner-editor`、橫向捲動跟隨游標、聚焦隱藏 `text-overflow: ellipsis`、失焦僅在 `text-overflow: ellipsis` 時歸零（plain `clip` 保留 `scrollLeft`，決定 `1B`） | `cargo test -p renderer --lib`、`cargo test -p shell --test it ime::single_line_input_blur_resets_scroll_only_with_ellipsis`、`python3 scripts/test.py wpt css/css-overflow/text-overflow-ellipsis-editing-input.html` |
| `offset_for_x`、滑鼠選取與視覺折行 | 通用 `TextFragment::offset_for_x`（ASCII 中點、surrogate pair、連字平分 `TextSource::char_offsets_in`、RTL 方向反轉）；滑鼠單擊定位、拖曳選取與自動捲動、Shift+點延伸、雙擊選詞與字詞拖曳、三擊 `<input>` 全選／`<textarea>` 選行、`mousedown.preventDefault()` 與 search 清除鈕／spin 鈕排除；`<textarea>` 視覺折行 `↑`/`↓`（跨短行保留 `preferred_x`）、`CaretAffinity::Upstream`、`PageUp`/`PageDown` 與視覺 `Home`/`End` | `cargo test -p layout --lib`、`cargo test -p renderer --lib`、`cargo test -p dom_api --test it editing::` |
| 跨行程剪貼簿與 `ClipboardEvent` | 綁定 `(RendererId, LocalFrameToken)` 的一次性 `ClipboardToken`、`InputRouter` 待貼上排隊保序（0 ms `Cmd/Ctrl+V` → `KeyUp` → `Enter`、`keydown.preventDefault()` 剪貼簿零外洩、互動模式 2s 逾時保護）、雙軌有界 `ClipboardPayload`（64 KiB `BoundedString` inline / 16 MiB `BoundedBigBuffer` 共用記憶體，零 `legacy_unbounded`）、`BadMessageReason::InvalidClipboardRequest`（偽造 `ClipboardToken(0)`／無效 UTF-8）與寬容忽略過期非零 token；JS-only `ClipboardEvent`、`DataTransfer`（`ReadWrite`/`ReadOnly`/`WriteOnly`/`Protected`、`"text"` 別名）與 `oncopy`/`oncut`/`onpaste`；`<input type="password">` 禁止複製／剪下 | `cargo test -p protocol --test it boundary::`、`cargo test -p browser --lib`、`cargo test -p dom_js --test it clipboard::`、`cargo test -p shell --test it clipboard::` |
| 系統 IME、`CompositionEvent` 與 macOS 快捷鍵 | 固定大小 `RendererHostMsg::UpdateTextInputState`（`editable`、`ime_enabled`［`password` 關閉 IME］、`caret_rect` 含 OOPIF 座標換算與 `sanitized()` 消毒）、有界 `InputEvent::ImePreedit`/`ImeCommit`（4 KiB UTF-8 邊界截斷）、`BrowserView::ime_area()` 視窗座標換算與 `in_field` 解除 macOS `Cmd+←/→` 上一頁衝突；JS-only `CompositionEvent`／`initCompositionEvent`、`KeyboardEvent`/`InputEvent` `isComposing`、`ImeCommit` `maxlength` 截斷、失焦與滑鼠按下就地收尾、單筆 Undo、1 px 實線＋2 px 活躍子區段組合底線繪製 | `cargo test -p protocol --test it boundary::`、`cargo test -p dom_api --test it table::`、`cargo test -p dom_js --test it ime::`、`cargo test -p renderer --lib composition_underline_and_text_input_state`、`cargo test -p shell --test it ime::` |
| 互動展示、情境與 WPT | `about:demo` 新增 `#text-editing-demo` 面板與 `tests/scenarios/text-editing.txt`（mac / other 雙路徑）；收斂 11 份轉綠 WPT `.ini`（刪除 7 份、精簡 4 份） | `python3 scripts/test.py scenarios text-editing`、`python3 scripts/test.py scenarios form`、`python3 scripts/test.py scenarios typing`、`python3 scripts/test.py wpt uievents/ html/semantics/forms/the-input-element/ html/semantics/forms/the-textarea-element/ html/semantics/forms/constraints/ css/css-overflow/text-overflow-ellipsis-editing-input.html` |

## 做過的檢查

- **Mutation test（共 46 條，46/46 抓到；暫存的 4 份 `mutate-stage1..4.toml` 已於完成時刪除）**：
  - 第 1 段（12/12 抓到）：初跑 10/11 抓到、1 條漏網（`control_caret skips placeholder caret`），追查發現 `BoxTree::is_rendered` 僅涵蓋文字與 replaced element 而對 placeholder 區塊永回 `false`，修補為 `BoxTree::has_element_box` 並補強游標可見 `y` 座標斷言後 12/12 全數抓到。
  - 第 2 段（10/10 抓到）：涵蓋 RTL 反轉、cluster 中點歸屬、連字邊界、頂部夾取、`preferred_x`、`CaretAffinity::Upstream` 繪製、search 清除鈕排除、橫移重設 `preferred_x`、詞尾空白偏好、雙擊選詞。
  - 第 3 段（12/12 抓到）：涵蓋 UTF-8 截斷邊界、一次性 paste/write token 防重放、待貼上排隊保序、`ClipboardToken(0)` 與無效 UTF-8 的 `InvalidClipboardRequest`、`DataTransfer` 存取模式與 `"text"` 別名、`<input type="password">` 禁複製／唯讀禁剪下、派發後轉保護模式。
  - 第 4 段＋`1B`（12/12 抓到）：涵蓋 `bounded_ime_text` UTF-8 截斷、`TextInputState::sanitized` 非有限 rect 過濾、`set_input_value_keeping_selection` 清除活躍組合、`password` 禁 IME preedit、`ImeCommit` `maxlength` 截斷、失焦 `finalize_composition` 先於 `commit`、`KeyboardEvent.isComposing`、`did_blur` 僅 `text-overflow: ellipsis` 重設捲動、`Painter::text_run` 活躍子區段加粗底線、`FrameView::text_input_state` 密碼欄停用 IME、`BrowserView::key` `page_editable` 納入 `in_field` 與 `BrowserView::ime_area` 視窗偏移量。
- **情境測試（2026-12-13，Windows 11）**：
  - `python3 scripts/test.py scenarios text-editing`：`mac`、`other` 雙路徑 2/2 通過（並檢視 `target/scenario-results/text-editing/other/text-editing.png` 截圖確認排版、省略號與選取反白正確；初版 `mac` 路徑抓到 `type` 後未等 `UpdateTextInputState` 抵達就按 `cmd+ArrowLeft` 的時序，補上 `wait-text` 因果同步後雙路徑穩定通過）。
  - `form`（8 runs）、`typing`（2 runs）、`demo-input`（2 runs）共 12/12 通過。
- **WPT 本機驗證（2026-12-13，Windows 11）**：
  - 跑過 `uievents/`、`html/semantics/forms/the-input-element/`、`html/semantics/forms/the-textarea-element/`、`html/semantics/forms/constraints/`、`css/css-overflow/text-overflow-ellipsis-editing-input.html`、`css/css-overflow/text-overflow-ellipsis-textarea-with-caret.html`（189 tests / 3,063 checks；其中 `input-pattern-dynamic-value.html` 在 32 行程高並行時逾時一次，單跑 1.3 s 通過）與受影響之 `dom/events/`、`dom/nodes/Document-createEvent.https.html`、`html/webappapis/scripting/events/`（8 tests / 1,348 checks）。
  - 合計 46 項原預期失敗轉綠、零回歸：刪除 7 份全綠 `.ini`（`css/css-overflow/text-overflow-ellipsis-editing-input.html.ini`、`uievents/legacy/Event-subclasses-init.html.ini`、`dom/events/Event-subclasses-constructors.html.ini`、`html/webappapis/scripting/events/event-handler-{all-global-events,attributes-body-alt,attributes-body-window,attributes-window}.html.ini`），並精簡 4 份 `.ini`（`dom/events/EventTarget-dispatchEvent.html.ini`、`dom/nodes/Document-createEvent.https.html.ini`、`html/webappapis/scripting/events/event-handler-attributes-windowless-body.html.ini`、`html/semantics/forms/the-input-element/files.html.ini`）；更新後重跑受影響 13 支測試（1,395 checks，含 `constructing-form-data-set.html` 與 `send-file-form.html`）回報 0 unexpected results。
- **全 workspace 驗證（2026-12-13，Windows 11）**：
  - `cargo fmt --all -- --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告）。
  - `cargo test --workspace --no-fail-fast`：70 suites / 7,320 tests（3 ignored）。首輪抓到 3 處實質回歸並立刻修補：`dom_wasm` `wit::a_guest_gets_the_plain_members` 補列 3 個 JS-only 介面、`dom_api::text_control::select` 修正空 `email`/`number` 仍須排隊 `select` 事件、`shell` `webdriver::elements_in_view_are_not_scrolled_to` 由 `scrollTo(0, 5)` 改為 `scrollTo(0, 2)` 以讓頂端邊框出界但游標仍在視野內（避免打字 `RevealSelection` 依 Chrome 行為把被裁切的游標拉回視野）；另 2 支 `automation_pipe` 高並行逾時／取樣測試重跑皆通過（`dom_wasm --test it` 83/83、`dom_js --test it text_controls::` 6/6、`shell --test it` 上述 3 支全過）。
  - 靜態檢查全數通過：`python3 scripts/sanity.py`（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs` 648 份文件）、`python3 scripts/protocol_overview.py --check`、`python3 scripts/sanity_boundary_test.py`（18/18）與全改動檔案 LF 換行檢查。
- **手動確認（2026-12-13，Windows 11 真視窗）**：開啟 `machopo about:demo#text-editing-demo` 實機確認作業系統輸入法候選字視窗貼齊游標、組字底線與失焦定稿、`<input type="password">` 停用輸入法與禁止複製／剪下、與外部 Windows 程式的系統剪貼簿互通、`email`/`number`（含 `badInput`）與 placeholder 游標、單行 `<input>` 橫向捲動／`text-overflow: ellipsis` 行為、滑鼠選取、折行導覽與 Undo/Redo 皆正常；另因新增 GC 物件欄位，merge 回 `main` 後可於 CI 手動觸發 `nightly.yml` 驗證 GC。

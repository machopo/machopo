# RFC 0198 的進度：表單的 constraint validation

- 開始日期：2026-12-11
- 完成日期：2026-12-12（Linux x86_64）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. API 的骨架和不靠 regexp 的旗標 | 已完成 | 2026-12-11 |
| 2. `pattern` | 已完成 | 2026-12-11 |
| 3. pseudo-class（`:valid`、`:invalid`、`:in-range`、`:out-of-range`）與 invalidation | 已完成 | 2026-12-11 |
| 4. 送出時的檢查、`reportValidity()`、焦點與捲動、`:user-valid` / `:user-invalid` | 已完成 | 2026-12-12 |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| DOM 驗證狀態與旗標 | `willValidate` 排除規則（`hidden`、`reset`、`button`、disabled、disabled `<fieldset>` 與首個 `<legend>`、`<input>`／`<textarea>` 的 `readonly`、`<datalist>` 祖先）、`valueMissing`（含 radio 群組與 `<select>` placeholder label option）、`typeMismatch`（ASCII email 含 `multiple` 與 63/64 位元組標籤邊界、URL）、`tooLong`／`tooShort`（dirty 且最後變更來自 `replace_by_user`、UTF-16 code unit 與 `\r\n` 正規化、`cloneNode()` 延續 user-edit 與 dirty `<input pattern>` 入佇列）、數值 `rangeUnderflow`／`rangeOverflow`／`stepMismatch` 與日期時間排除、`customError`、`badInput`（恆為 `false`）、Chrome 英文版 `validationMessage` 與優先序、lazy 快取重算計數（`validity_recomputations_for_testing`）與 debug 交叉斷言 | `cargo test -p dom --test it validity::` |
| DOM `pattern` 與 `user_validity` | `pattern` 適用型別與空值閘門、`email[multiple]` 逗號切分、`CompiledPattern` 與無效語法單次 console 錯誤快取／失效、`form_controls_needing_pattern`、`pending_patterns` 佇列（`only_styled` 保留未連線項目）、`matches_valid`（控制項、`<form>` 無視 `novalidate`、`<fieldset>` 含 `<legend>` 與 `<datalist>` 排除）、`matches_in_range`、`user_validity` 與 `matches_user_valid`（`commit_edit` 含刪回原值、`mark_form_controls_user_valid`、`reset_form_controls` 清除並 `forget_edit`，`<form>`／`<fieldset>` 恆不匹配） | `cargo test -p dom --test it validity::` |
| CSS／Style pseudo-class 與平行重算 | `:valid`、`:invalid`、`:in-range`、`:out-of-range`、`:user-valid`、`:user-invalid` 的匹配與兄弟／後代、`<form>`、獨立 `<fieldset>` 巢狀插入／移除、動態改掛 `form` 屬性、range-only 與 `USER_VALIDITY` 專屬失效、`<textarea>` 連續 `replace_by_user` 失效，以及 4 執行緒平行 `StylePool` 快照重算（`parallel_walks_for_testing() >= 1`） | `cargo test -p style --test it form_states::` |
| `dom_api` 介面、事件與送出驗證 | `ValidityState`（`[SameObject]`、11 個唯讀屬性）、六個表單元素介面與 `HTMLFormElement` 成員、`setCustomValidity()` 缺參數 `TypeError`、`ScriptHost::match_validity_pattern` 路由與編譯旗標重用、`querySelector`／`querySelectorAll`／`matches`／`webkitMatchesSelector`／`closest` 經 `#[calls_script]` + `#[first(path)]` 守門（非 validity selector 維持單一 `operations` 快速路徑，`:valid`／`:invalid`／`:user-invalid` 查詢先沖刷）、`checkValidity()` 與 `reportValidity()`（樹順序快照、`invalid` 事件 trusted／可取消／不 bubble／不 composed、取消與卸載略過、聚焦與已聚焦仍捲動、`display: none`／`visibility: hidden` 寫入 `ConsoleSource::Other`／`ConsoleLevel::Error`）、`submit_form()` 互動式驗證（`novalidate`／`formnovalidate`／`submit()` 略過、重入鎖、`reset()` 清除、checkbox 與 radio 僅標記點選項目） | `cargo test -p dom_api --test it validity::` 與 `cargo test -p dom_api --test it table::` |
| 引擎整合（V8 與 Wasm） | `ValidityState` 原型／建構子、七個介面的 `checkValidity` 與 `reportValidity`、`oninvalid`、`null` 強制轉型；隔離 `script_regexp_context` 以 `v` 旗標（`UNICODE_SETS`）全字串錨定 `^(?:…)$`、擋下 `a)(b` 逃逸、抗 `RegExp.prototype.exec` 竄改且不污染 `RegExp.$1`、跨 `full_gc()` 重用編譯快取（`pattern_compiles_for_testing`）、無效語法單次 console 錯誤；`dom_wasm` `WitArg::read_owned` / `WitArgs::read_owned` 支援含字串參數的 `#[calls_script]` 成員且 WIT 維持零擴張 | `cargo test -p dom_js --test it validity::` 與 `cargo test -p dom_wasm --test it` |
| 登入頁回歸 | 於 `input` 事件中讀取 `e.target.validity.badInput` 回傳 `false` 且不拋例外 | `cargo test -p shell --test it forms::typing_reading_validity_bad_input_throws_no_error` |
| 視窗示範與情境 | `about:demo` `#form-validation-demo`：空值送出時擋下送出、套用 `:user-invalid` 樣式並移焦點（游標進入欄位）；輸入符合 `pattern="[A-Z]{3}"` 的 `"ABC"` 後切換 `:user-valid` 並允許送出，另回歸既有的表單情境 | `python3 scripts/test.py scenarios form-validation form-submit form-pseudo-classes demo-forms` |
| WPT 覆蓋與預期檔 | `html/semantics/forms/constraints/`（31 個非 manual 檔）與 10 個相關 selector 測試納入 `tests/wpt/include.txt`，連同既有目錄無退步 | `python3 scripts/test.py wpt html/semantics/forms/ html/semantics/selectors/ css/selectors/` |

## 做過的檢查

- **實作範圍與測試組件**（2026-12-11～2026-12-12，Linux x86_64，AMD Radeon 890M Vulkan）：
  - 四階段共補齊 `crates/dom/tests/it/validity.rs`（17 個整合測試）、`crates/style/tests/it/form_states.rs`（新增 3 個 validity / range / user-validity 整合測試）、`crates/dom_api/tests/it/validity.rs`（6 個整合測試）、`crates/dom_js/tests/it/validity.rs`（6 個整合測試）、`crates/shell/tests/it/forms.rs`（`typing_reading_validity_bad_input_throws_no_error`）、`crates/dom_api/tests/it/table.rs` 與 `crates/dom_wasm/tests/it/wit.rs`（登錄 `ValidityState`）；`crates/style/tests/it/parallel.rs` 欄位寬度同步調為 `u32`，`crates/style/tests/it/cascade.rs` 的 `cascade::what_is_ignored` 將已支援的 `p:in-range` 改為 `p:autofill`。
  - 於 `resources/demo.html` 頁尾前新增 `#form-validation-demo` 與 `tests/scenarios/form-validation.txt`。
- **Mutation test**（四階段累計 **134 / 134 caught**，各暫存 TOML 均已於記錄後刪除，並確認 `target/mutate/originals` 已清除）：
  - **第 1 階段（33 / 33 caught）**：首輪 32 / 32（`dom`、`dom_api` `validity::`），依 WPT 調整 3 處規則後增為 33 筆並重跑 `--only` 5 筆全數 caught。
  - **第 2 階段（35 / 35 caught）**：首輪 33 / 35（漏 `type-change-skips-pattern-dirty` 與 `set-pattern-result-omits-validity-dirty`），於 `crates/dom/tests/it/validity.rs` 補齊 `email` → `text` 同 `ValueMode::Value` 切換與預清 `VALIDITY_DIRTY` 後重跑 2 / 2 caught。
  - **第 3 階段（35 / 35 caught）**：首輪 31 / 35；針對 3 處空隙補斷言（`<datalist>` `<fieldset>` 包入 `<form>`、獨立 `<fieldset id=solo><div id=slot></div></fieldset>` 巢狀插入與 range-only 樣式頁、非 validity selector 僅遞增 1 次 `dom.1.operations`）後重跑 4 筆得 3 / 4；最後 1 筆 `form-inserted-skips-fieldset-notify` 確認為等價且多餘呼叫（`form_subtree_inserted` 遍歷時 `ancestor_disabled_changed(at)` 已透過 `mark_validity_dirty(at)` 通知所有已連線祖先 `<fieldset>`），移除該重複通知後改測 `ancestor-disabled-changed-skips-validity-dirty`，重跑 1 / 1 caught。
  - **第 4 階段（31 / 31 caught）**：涵蓋 `matches_user_valid`、`set_user_validity`、`mark_form_controls_user_valid`、`commit_edit`、`replace_by_user`（`<textarea>`）、`reset_form_controls`、`USER_VALIDITY` 通知與平行快照、`report_validity`／`statically_validate_form`／`report_unhandled_invalid_controls`、`focus_and_scroll_into_view`（含已聚焦仍捲動）、`submit_form`（`novalidate`、`formnovalidate`、`mark_form_controls_user_valid`、無效擋下、重入鎖與解除鎖）、checkbox／radio activation，以及 `SelectorQuery::uses_validity()`。首輪 30 / 31，唯一漏掉的 `query-uses-validity-ignores-user-valid` 因 `dom_js` 測試文件尚未排版而在設值時被 eager microtask 沖刷掩蓋；於 `crates/dom_api/tests/it/validity.rs` 補上 17 行 `Element.matches(":user-invalid")` 斷言後重跑 `--only`，1 / 1 caught（baseline `validity::selector_queries` 通過）。
- **實作與驗證中抓出並修正的問題**：
  - `crates/dom/src/style.rs` `data_changed()` 在 `!self.is_connected(node)` 提早返回，導致未掛載 `<select>` 的 `<option>` 與未掛載 `<textarea>` 文字變更漏掉失效通知（由 debug 快取交叉斷言抓出），已移至提前返回前。
  - `validity_recomputations` 由 `thread_local!` 改掛於每份 `Dom` 的 `FormState`（`sanity.py boundary`）。
  - 依上游 `html/semantics/forms/constraints/` 修正 `<input type="submit"|"image">` 屬於驗證候選、任何帶 `readonly` 屬性的 `<input>` 其 `willValidate` 皆為 `false`、`checkbox`／`file` 在 `disabled` 時維持 `valueMissing = true`，以及空／無 `name` 的 `radio` 不屬於群組。
  - `crates/style/src/parallel.rs` `is_form_or_disclosure` 補入 `names::local::FORM` 以支援平行重算 `<form>:valid`／`:invalid`。
  - `crates/dom/src/form.rs` `ancestor_disabled_changed()` 將 `mark_validity_dirty(element)` 移出 `if let Some(association)` 以覆蓋清除初始 `disabled`，並移除 `form_subtree_inserted()` 中與其重複的 `notify_ancestor_fieldsets_validity(parent)`（`form_subtree_removed()` 仍保留）。
  - 依上游 `invalid-after-clone.html` 讓 `input_cloned()` 與 `textarea_cloned()` 延續 `LAST_CHANGE_WAS_USER_EDIT`（dirty `<input pattern>` 重新排入 `pending_patterns`）。
  - `crates/dom_wasm/src/front.rs` 由 `WitArgs::owned` 改為 `WitArg::read_owned` / `WitArgs::read_owned`（含 `WasmStr` 與 `FocusOptions`），解決 `querySelectorAll` 改走 `scripted!` 後 `guest::a_guest_holds_objects_of_any_interface` 的 panic。
  - 依上游 `form-validation-validity-textarea-defaultValue.html` 觸發的 `style` debug invalidation 交叉斷言，補上 `crates/dom/src/text_control.rs` `replace_by_user()` 修改 `<textarea>` 值時遺漏的 `self.mark_validity_dirty(element)`。
- **WPT**（`python3 scripts/test.py wpt --no-build html/semantics/forms/ html/semantics/selectors/ css/selectors/`，2026-12-11）：
  - 合計 437 檔、5,227 checks（4,790 subtests），5,064 expected、5 skipped（含新停用的 `html/semantics/forms/constraints/infinite_backtracking.tentative.html`，因尚未設定 regexp 回溯上限）。
  - 新納管 41 檔：`html/semantics/forms/constraints/` 31 個非 manual 檔（17 檔全過、13 檔保留 `.ini` 預期失敗［日期／時間型別、`step=3e-15` `f64` 精度、缺 `HTMLObjectElement`、缺 `document.execCommand`］、1 檔 `disabled`）與 10 個 selector 檔（`valid-invalid.html`、`valid-invalid-fieldset-disconnected.html`、`inrange-outofrange-type-change.html`、`invalid-after-clone.html`、`valid-invalid-pseudo.html`、`user-invalid-form-submission-invalidation.html` reftest 等 6 檔全過；`inrange-outofrange.html`、`valid-invalid-form-fieldset.html`、`user-valid.html`、`user-invalid.html` 等 4 檔保留 `.ini` 預期失敗［日期／時間型別與既有 `editing::is_text_field` 不含 `email`／`date` 打字限制］）。
  - 既有測試 0 退步；四階段累計移除 34 份轉綠 `.ini`（第 1 階段 26 份、第 3 階段 5 份、第 4 階段 3 份：`form-submission-algorithm.html.ini`、`historical.window.js.ini`、`radio-multiple-selected.html.ini`）並更新 2 份（`hidden.html.ini`、`select-validity.tentative.html.ini`）。
- **情境測試**（`python3 scripts/test.py scenarios`，無頭視窗，2026-12-11）：
  - `demo-forms`（mac／other）、`form-pseudo-classes`（other）、`form-submit`（mac／other）與 `form-validation`（mac／other）全數通過，並已目視檢查 `target/scenario-results/form-validation/other/{invalid,valid}.png`（空值送出紅框淺紅底、游標移入欄位且提示 `Blocked & focused: Please fill out this field.`；輸入 `ABC` 送出後綠框淺綠底且提示 `Valid submit: ABC`）。未動到視窗層檔案，未另跑 `--window`。
- **最終 build、測試、clippy、fmt 與 sanity**：
  - `cargo build -p shell --bin machopo` 通過（零警告）。
  - `cargo test --workspace --no-fail-fast -- --test-threads=8`（預設 24 執行緒於第 1 階段曾見 `browser` 多程序隨機測試逾時停住，故統一採 `--test-threads=8`）：7,129 passed、29 failed、2 ignored；29 筆沙盒受限預編譯測試於沙盒外直接執行全數通過（`dom_js` 1、`html` 2、`layout` 1+7、`net` 4、`raster` 2、`shell` 10、`text` 2，合計 **7,158 passed、0 failed、2 ignored**）。
  - `cargo clippy --workspace --all-targets -- -D warnings` 通過（零警告）。
  - （註：上述全套 workspace 測試與 clippy 後，僅於 `crates/dom_api/tests/it/validity.rs` 追加 17 行 `:user-invalid` 斷言以抓出第 4 階段最後 1 筆變異，並已通過 mutation baseline `cargo test -q -p dom_api --test it validity::selector_queries` 與 `cargo fmt --check`，未再改動任何產品程式碼。）
  - `cargo fmt --check` 與 `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）全部通過，且所有異動／新增檔均為 LF 換行。

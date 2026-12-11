# RFC 0198 的進度：表單的 constraint validation

開始日期：2026-12-11

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. API 的骨架和不靠 regexp 的旗標 | 已完成 | 2026-12-11 |
| 2. `pattern` | 已完成 | 2026-12-11 |
| 3. pseudo-class（`:valid`、`:invalid`、`:in-range`、`:out-of-range`）與 invalidation | 已完成 | 2026-12-11 |
| 4. 送出時的檢查、`reportValidity()`、焦點與捲動、`:user-valid` / `:user-invalid` | 待辦 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `willValidate`、各旗標（`valueMissing`、`typeMismatch`、`tooLong`、`tooShort`、`rangeUnderflow`、`rangeOverflow`、`stepMismatch`、`customError`；`patternMismatch` 與 `badInput` 維持 `false`）、Chrome 英文版 `validationMessage` 與優先序、lazy 快取重算計數與 invalidation | `cargo test -p dom --test it validity::` |
| `ValidityState` 介面（`[SameObject]`、11 個唯讀屬性）、六個表單元素介面的成員、`setCustomValidity()` 缺參數 `TypeError`，以及控制項與 `<form>` 的 `checkValidity()`（`invalid` 事件 trusted、cancelable、不 bubble、不 composed，含 `form` 屬性外部控制項與樹順序） | `cargo test -p dom_api --test it validity::` |
| V8／JS 暴露（`ValidityState` 不可直接 `new`、`instanceof`、`oninvalid`、`novalidate` 不影響 `form.checkValidity()`、snapshot 派發順序、`setCustomValidity(null)` 轉字串、`reportValidity` 維持未定義） | `cargo test -p dom_js --test it validity::` |
| 打字時於 `input` 事件讀取 `e.target.validity.badInput` 回傳 `false` 且不丟未捕捉例外 | `cargo test -p shell --test it forms::typing_reading_validity_bad_input_throws_no_error` |
| 既有表單 WPT 無退步並同步移除已完全通過的 `.ini` 預期檔 | `python3 scripts/test.py wpt html/semantics/forms/` |
| `pattern` 適用型別與空值閘門、`email[multiple]` 逗號切分、`CompiledPattern` 與無效語法快取／失效規則、Chrome 英文 `validationMessage` 與優先序、無效語法單次 console 錯誤訊息、`form_controls_needing_pattern` | `cargo test -p dom --test it validity::` |
| `ScriptHost::match_validity_pattern` 經由 `ValidityState.{patternMismatch,valid}`、`HTMLInputElement.validationMessage`、控制項與 `<form>` 的 `checkValidity()` 路由、編譯旗標重用、`disabled` 略過與 `InvalidPattern` console 記錄 | `cargo test -p dom_api --test it validity::` |
| V8 `v` 旗標（`UNICODE_SETS`）全字串錨定、`a)(b` 逃逸拒絕、隔離 `script_regexp_context`（抗 `RegExp.prototype.exec` 竄改且不污染 `RegExp.$1`）、未掛載文件、跨越 `full_gc()` 的編譯快取重用（`pattern_compiles_for_testing`）與無效語法僅記一次 console 錯誤 | `cargo test -p dom_js --test it validity::` |
| 上游 `patternMismatch` WPT 全數通過 | `python3 scripts/test.py wpt --all html/semantics/forms/constraints/form-validation-validity-patternMismatch.html` |
| `:valid` / `:invalid`（控制項、`<form>` 含外部 `form` 屬性且不受 `novalidate` 影響、`<fieldset>` 含 `<legend>` 與 `<datalist>` 排除）、`:in-range` / `:out-of-range`（`number` / `range` 範圍限制與日期時間排除）、`pending_patterns` 佇列與 `cloneNode()` 保留 `last_change_was_user_edit` | `cargo test -p dom --test it validity::` |
| 4 個 pseudo-class 的樣式匹配、兄弟／後代與 `<form>` / `<fieldset>` / range-only invalidation、動態變更 `form` 屬性與插入／移除子樹，以及多執行緒 parallel `StylePool` 重算 | `cargo test -p style --test it form_states::validity` |
| `querySelector`、`querySelectorAll`、`matches`、`webkitMatchesSelector`、`closest` 以 `#[calls_script]` + `#[first(path)]` 守門（非 validity selector 停留單一 operation 快速路徑，validity selector 先 flush 待評估 `pattern`），以及 `dom_wasm` `WitArgs::read_owned` 支援含字串參數的 `#[calls_script]` 成員 | `cargo test -p dom_api --test it validity::` 與 `cargo test -p dom_wasm --test it` |
| V8 執行環境下 `:valid` / `:invalid` / `:in-range` / `:out-of-range` 的惰性 `pattern` flush 與查詢結果 | `cargo test -p dom_js --test it validity::` |
| 既有表單與 selector WPT 無退步並同步移除已完全通過的 `.ini` 預期檔 | `python3 scripts/test.py wpt html/semantics/forms/ html/semantics/selectors/ css/selectors/` |

## 做過的檢查

### 第 1 階段（2026-12-11，Linux）

- **新增與調整的測試**：
  - `crates/dom/tests/it/validity.rs`：9 個整合測試，涵蓋 `willValidate` 排除規則（`hidden`、`reset`、`button`、disabled、disabled `<fieldset>` 與首個 `<legend>`、`<input readonly>`、`<datalist>` 祖先）、`valueMissing`（文字／checkbox／file／date／`<textarea>`、radio 群組含未掛載子樹與改名／改 type、`select` placeholder label option 規則與文字／屬性異動）、`typeMismatch`（單一與 `multiple` ASCII email 含 63/64 位元組標籤邊界、URL）、`tooLong`／`tooShort`（需 dirty 且最後變更為 `replace_by_user`、UTF-16 code unit 與 `\r\n` 正規化、空字串忽略、`setRangeText`／設同值／`reset`／`cloneNode` 清除旗標、負數與 `-0`）、數值 `rangeUnderflow`／`rangeOverflow`／`stepMismatch` 與日期時間類排除、`validationMessage` 英文訊息與優先序，以及 100 次修改後只重算 1 次／100 次重複讀取 0 次重算的 `FormState::validity_recomputations` 計數檢查（快取命中時 `debug_assert_eq!` 交叉比對現算結果）。
  - `crates/dom_api/tests/it/validity.rs`：2 個整合測試，經 `TestFront` 驗證 `[SameObject]`、11 個旗標、六個表單元素介面、`setCustomValidity()` 缺參數 `TypeError`，以及 `checkValidity()` 事件旗標與樹順序。
  - `crates/dom_js/tests/it/validity.rs`：2 個整合測試，驗證 V8 下 `ValidityState` 原型／建構子、`[SameObject]`、`reportValidity === undefined`、`oninvalid`、snapshot 派發與 `null` 字串強制轉型。
  - `crates/shell/tests/it/forms.rs`：新增 `typing_reading_validity_bad_input_throws_no_error` 回歸測試。
  - `crates/dom_api/tests/it/table.rs` 與 `crates/dom_wasm/tests/it/wit.rs`：補登錄 JS-only 非節點介面 `ValidityState`。
  - 視窗示範與情境：`about:demo` 表單與情境依賴 `:invalid` 樣式與送出攔截／移焦點，留待第 4 階段補齊；本階段僅暴露 JS 驗證 API，畫面上無可見變化。
- **Mutation test**（`rfcs/0198-constraint-validation/mutate-stage1.toml`，累計 33 筆，全數 caught，已確認 `target/mutate/originals` 清除）：
  - 首輪 32 / 32 caught（`cargo test -q -p dom --test it validity::` 與 `cargo test -q -p dom_api --test it validity::`），涵蓋 `input` 排除型別、`<datalist>` 祖先、`readonly`、`<button type>`、`valueMissing` 的 mutability、radio 兄弟 `required`、`select` placeholder 直接子節點／`multiple`／`size`、email `multiple` 與 domain 標籤長度／前導 `-`、`tooLong`／`tooShort` 使用者編輯旗標／空字串／等號邊界、`rangeUnderflow`／`rangeOverflow` 等號邊界、`stepMismatch`、快取命中與 `mark_validity_dirty`、script 設值清除 user-edit 旗標、未掛載 radio 移除、`option` 的 `value` 屬性與文字節點異動、`<textarea>` 文字節點異動、`validationMessage` 檢查 `will_validate`，以及 `checkValidity()` 的 `bubbles`／`cancelable`／`will_validate`／`<form>` 回傳值。
  - 依 WPT 修正 3 處規則後更新並新增為 33 筆，針對異動的 5 筆重跑 `--only input-hidden-not-barred input-reset-not-barred input-readonly-ignored input-value-missing-skips-mutable radio-empty-name-flagged-missing`，5 / 5 caught。
- **找到並修正的問題**：
  - `crates/dom/src/style.rs` 的 `data_changed()` 原本在 `!self.is_connected(node)` 時提前返回，導致未掛載 `<select>` 內 `<option>` 的文字節點與未掛載 `<textarea>` 子文字節點變更時漏掉 `option_text_changed`／`textarea_children_changed`；由 `validity::value_missing_for_select_placeholder_rules` 的 debug 快取交叉斷言當場抓出，已將兩者移至 `is_connected` 提前返回之前並補上 `<textarea>` 測試與 2 筆變異。
  - `validity_recomputations` 原本使用 `thread_local!` `static`，被 `sanity.py boundary` 擋下後改掛到每份 `Dom` 各自的 `FormState`。
  - 試跑上游 WPT `html/semantics/forms/constraints/` 抓出 3 處細節並已修正：（1）`<input type="submit">`（與 `image`）不被排除於 constraint validation，僅排除 `hidden`、`reset`、`button`（並改回 `README.md` 正文描述）；（2）任何帶 `readonly` 屬性的 `<input>`（含 `color`、`file`）其 `willValidate` 皆為 `false`；（3）`checkbox` 與 `file` 在 `disabled` 時 `valueMissing` 仍為 `true`，而缺少或空 `name` 的 `radio` 不屬於 radio button group（`valueMissing` 為 `false`）。
  - 撰寫 `shell` 回歸測試時發現 `crates/dom_api/src/editing.rs` 的 `is_text_field` 直接沿用不含 `email` 的 `selection_applies`，因屬既有文字編輯範圍外未改動，回歸測試改用 `<input type="text">` 驗證打字中讀取 `validity.badInput`。
- **WPT**：
  - `python3 scripts/test.py wpt --no-build html/semantics/forms/`（268 檔）：0 退步，27 檔 `UNEXPECTED-PASS`；已以 `MACHOPO_UPDATE_EXPECTATIONS=1` 移除 26 份全數通過的 `.ini` 並更新 `tests/wpt/metadata/html/semantics/forms/the-input-element/hidden.html.ini`。
  - `python3 scripts/test.py wpt --all html/semantics/forms/constraints/`（31 個非 manual 檔試跑，整目錄留待第 2～4 階段補齊 `pattern`、pseudo-class 與 `reportValidity()` 時一併加入 `tests/wpt/include.txt`）：
    - 全數通過：`form-validation-validity-typeMismatch.html`（11/11）、`form-validation-validity-customError.html`（8/8）、`form-validation-validity-tooLong.html`（63/63）、`form-validation-validity-tooShort.html`（63/63）、`form-validation-validity-badInput.html`（11/11）、`radio-valueMissing.html`（6/6）、`radio-group-valueMissing.html`（2/2）、`inputwillvalidate.html`（2/2）、`form-validation-validity-textarea-defaultValue.html`（5/5）、`number-input-lang-validationMessage-crash.html`（PASS），修正後重跑 4 檔亦使 `form-validation-willValidate-datalist.html` 達 17/17。
    - 其餘待後續階段或既有範圍外限制：`form-validation-willValidate.html` 72/73（僅缺 `HTMLObjectElement`）、`form-validation-validity-valueMissing.html` 62/78（16 項日期／時間字串清理）、`form-validation-validity-valid.html` 20/35（`patternMismatch` 與日期／時間）、`form-validation-checkValidity.html` 88/130（`patternMismatch` 與日期／時間）、`form-validation-validity-stepMismatch.html` 22/28（5 項日期／時間與 1 項 `step=3e-15` 的 `f64` 精度限制）、`form-validation-validity-rangeUnderflow.html` 34/47 與 `form-validation-validity-rangeOverflow.html` 36/49（皆為日期／時間）、week/month 檔與 `patternMismatch`／`reportValidity`／`:invalid`／`document.execCommand`。
- **其他檢查與測試數字**：
  - `cargo test --workspace` 在預設 24 執行緒併發下兩度於 `browser` 隨機多程序測試逾時停住（`Last progress` 超過 3 分鐘，未留殘留行程）；`cargo test -p browser --test it -- --test-threads=8` 14.30 秒通過（362 passed）。
  - `cargo test --workspace --no-fail-fast -- --test-threads=8`：7,109 passed、30 failed、2 ignored；其中 29 筆為沙盒內無法讀取 `../third_party/wpt` 或行程沙盒檢查，直接於沙盒外執行對應預編譯測試檔全數通過（`dom_js` 1、`html` 2、`layout` 1+7、`net` 4、`raster` 2、`shell` 10、`text` 2，共 29/29 passed），另 1 筆 `dom_wasm` 的 `wit::a_guest_gets_the_plain_members` 補上 `ValidityState` 後重跑 `cargo test -p dom_wasm --test it wit::` 通過（3/3 passed）。
  - 為消除 `clippy::type_complexity` 在 `crates/dom/src/validity.rs` 抽取 `type LengthBounds` 別名（純型別整理）後，執行 `cargo clippy --workspace --all-targets -- -D warnings` 通過，並重跑 `cargo test -q -p dom --test it validity::`（9/9 passed）。
  - `cargo fmt --check` 與 `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）全部通過。

### 第 2 階段（2026-12-11，Linux）

- **實作重點**：
  - 記錄決定 #7：由 wasm 驅動、沒有 JS 的文件（`dom_wasm`）一律將 `pattern` 視為符合（`PatternOutcome::Matched`），維持 V8 只存在於 `bindings`、`dom_js` 與 `gc_bench`。
  - `crates/dom`：新增惰性 `GcObject` `CompiledPattern`（含 `source` 供 debug 交叉斷言與引擎不透明 `JsEdge`）、`PendingPattern`、`PatternOutcome` 與 `FormState::pattern_compiles`（`Cx::pattern_compiles_for_testing`），複用 `FormAssociation::validity_flags` 剩餘 bit（`PATTERN_RESULT_CACHED`、`PATTERN_MISMATCH`、`PATTERN_COMPILED_OK`、`PATTERN_COMPILED_INVALID`），並於 `validation_message()` 依優先序（`typeMismatch` 與 `tooLong` 之間）回傳 `"Please match the requested format."`。無效 `pattern` 鎖定為符合並透過 `add_console_note_at_script` 寫入單次 Chrome 文案錯誤（`"Pattern attribute value {pattern} is not a valid regular expression: {error}"`）。`pattern` 實際異動或移除時以 `mark_pattern_dirty(..., true)` 清除編譯快取與無效鎖定；`value` 屬性／設值／reset、`multiple` 與 `type` 變更只以 `mark_pattern_dirty(..., false)` 清除結果快取並保留編譯好的 regexp。
  - `crates/dom_api`：於 `ScriptFront` 與 `ScriptHost` 新增 `match_validity_pattern`（`ScriptHost` 無預設實作，`FrontHost` 明確轉送），將 `HTMLInputElement.validationMessage`（改走 `validity::input_validation_message`）、`ValidityState.patternMismatch` 與 `ValidityState.valid` 標記 `#[calls_script]`，並於 `input_validation_message`（`will_validate` 為真時）、`check_validity`（`will_validate` 為真時）、`form_check_validity`（先評估 `form_controls_needing_pattern`）及 `ValidityState.{patternMismatch,valid}` 呼叫 `ensure_pattern_evaluated`。
  - `crates/dom_js`：於 `State` 惰性建立隔離的 `script_regexp_context`（對應 Blink 的 `V8PerIsolateData::EnsureScriptRegexpContext`，置於 `dom` 之前以確保先釋放），以 `v8::RegExpCreationFlags::UNICODE_SETS`（`v` 旗標）先編譯原始 `pattern` 擋下如 `a)(b` 的括號逃逸，再編譯 `^(?:{pattern})$` 並將 `v8::RegExp` 強參考存入 `CompiledPattern` 的 `JsEdge`；`v8::tc_scope!` 攔截例外（`tc.has_terminated()` 時重新 `rethrow()`），全程零 `unsafe`、不改動 `rusty_v8` fork。
  - `crates/dom_wasm`：於 `WasmFront` 與 `engine::Host` 明確回傳 `dom::PatternOutcome::Matched`。
- **新增與調整的測試**：
  - `crates/dom/tests/it/validity.rs`：新增 4 個整合測試（共 13 個：`pattern_pending_check_gating_and_email_multiple`、`pattern_cache_invalidation_and_invalid_pattern_note`、`pattern_validation_message_and_precedence`、`form_controls_needing_pattern_filters_candidates`）。
  - `crates/dom_api/tests/it/validity.rs` 與 `crates/dom_api/tests/it/main.rs`：為 `TestFront`／`TestHost` 加入可設定 `pattern_matcher` 與 `pattern_log`，新增 `pattern_hook_routes_through_script_host_and_reuses_compiled`（共 3 個）。
  - `crates/dom_js/tests/it/validity.rs`：新增 2 個整合測試（共 4 個：`pattern_matching_v_flag_anchoring_and_isolation`、`pattern_compile_cache_survives_gc_and_logs_invalid_once`）。
  - 視窗示範與情境：`about:demo` 表單與情境依賴 `:invalid` 樣式與送出攔截／移焦點，維持留待第 4 階段。
- **Mutation test**（`rfcs/0198-constraint-validation/mutate-stage2.toml`，累計 35 筆，全數 caught，已確認 `target/mutate/originals` 清除）：
  - 首輪 33 / 35 caught（`dom` 21/23、`dom_api` 7/7、`dom_js` 5/5）。
  - 針對漏掉的 2 筆補測試（`crates/dom/tests/it/validity.rs` 的 `pattern_cache_invalidation_and_invalid_pattern_note`：補測 `email` → `text` 同 `ValueMode::Value` 切換以防改寫 `value` 屬性遮蔽 `input_type_changed`，並在 `set_pattern_result(input, true)` 前先讀 `validity_valid(input)` 清掉 `VALIDITY_DIRTY`）後重跑 `--only type-change-skips-pattern-dirty set-pattern-result-omits-validity-dirty`，2 / 2 caught（baseline `cargo test -q -p dom --test it validity::` 通過）。
- **WPT**：
  - `python3 scripts/test.py wpt --no-build --all` 試跑 3 份 `html/semantics/forms/constraints/`：`form-validation-validity-patternMismatch.html` 85/85（第 1 階段 63/85）、`form-validation-validity-valid.html` 26/35（第 1 階段 20/35，剩餘 9 項皆為日期／時間範圍與 step）、`form-validation-checkValidity.html` 100/130（第 1 階段 88/130，剩餘 30 項皆為日期／時間範圍與 step）。另試跑 `html/semantics/forms/constraints/input-pattern-dynamic-value.html`（0/1，待第 3 階段支援 `:invalid` selector）。
  - `python3 scripts/test.py wpt --no-build html/semantics/forms/`：268 檔、3,841 checks（3,573 subtests），3,837 expected、4 skipped、0 unexpected（無退步）。
- **其他檢查與測試數字**：
  - `cargo test -p dom -p dom_api -p dom_js --test it validity::`：20 passed（`dom` 13、`dom_api` 3、`dom_js` 4）。
  - `cargo test -p dom_api --test it table::`：13 passed。
  - `cargo build -p shell --bin machopo -p driver --bin machopodriver` 通過。
  - `cargo test --workspace --no-fail-fast -- --test-threads=8`：7,117 passed、29 failed、2 ignored；該 29 筆皆為沙盒內無法讀取 `../third_party/wpt` 或行程沙盒檢查，直接於沙盒外執行對應預編譯測試檔全數通過（`dom_js` 1、`html` 2、`layout` 1+7、`net` 4、`raster` 2、`shell` 10、`text` 2，共 29/29 passed，合計 7,146 passed）。
  - `cargo clippy --workspace --all-targets -- -D warnings` 通過（零警告；之後僅於 `crates/dom/tests/it/validity.rs` 補入 11 行斷言以抓出上述 2 筆變異，並已通過 `cargo fmt --check` 與 `dom` `validity::` 測試）。
  - `cargo fmt --check` 與 `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）全部通過。

### 第 3 階段（2026-12-11，Linux）

- **實作重點**：
  - 記錄決定 #8（將 `dom` 與 `style` 的 state bitmask 由 `u16` 擴寬為 `u32`，配置 `VALIDITY = 1 << 16` 與 `RANGE = 1 << 17`，保留 `1 << 18` 供第 4 階段 `:user-valid` / `:user-invalid`）與決定 #9（混合式待評估 `<input pattern>` 預先 flush）。
  - `crates/dom`：新增 `Microtasks::PATTERNS = 1 << 9`（與 `patterns()` / `union()`），擴寬 `AttributeChanges::states`、`StyleNames::states`、`ElementData::state_dependencies` 與 `ForcedPseudoClasses::states()` 為 `u32`；在 `FormState` 新增 `pending_patterns: Cell<NodeIdHashSet>` 與 `has_pending_patterns: Cell<bool>`（由 `PATTERNS_SEEN = 1 << 18` 閘控），僅在連線且樣式表變動、尚未建出 `style_names`、或 `style_names` 涵蓋 `everything` / `VALIDITY` 時（含 stylesheet 異動與子樹插入）拉起 `Microtasks::PATTERNS`。新增 `matches_valid`（含 `form_is_valid` 與 `fieldset_is_valid`）、`matches_in_range`、`has_range_limitations`、`take_pending_pattern_controls(only_styled)`，並於 `mark_validity_dirty` / `mark_pattern_dirty`、`set_pattern_result`、`store_invalid_pattern`、`set_last_change_was_user_edit`、`set_form_owner` 與 `form_subtree_removed` 通知元素自身、所屬 `<form>` 與祖先 `<fieldset>`；`input_cloned()` 與 `textarea_cloned()` 複製 `last_change_was_user_edit`（dirty `<input>` 併入 `pending_patterns`）。
  - `crates/css` 與 `crates/style`：加入 `PseudoClass::{Valid, Invalid, InRange, OutOfRange}`（`PseudoClass::ALL` 增為 26 項）與對應 `SimplePseudoClass`，擴寬 invalidation / `rule_index` / `matcher` / `selector` / `parallel`（`AtomicU32`）狀態遮罩至 `u32`；在 `parallel.rs` 補上 `PSEUDO_VALID`..`PSEUDO_OUT_OF_RANGE`、`uses_validity_state` / `uses_range_state` 閘控並將 `FORM` 納入 `is_form_or_disclosure`；新增 `SelectorQuery::uses_validity()`。
  - `crates/dom_api`、`crates/dom_js`、`crates/dom_wasm` 與 `crates/renderer`：新增 `flush_pending_validity_patterns(host, only_styled)` 與 `ScriptEngine::flush_pending_validity_patterns()`（`dom_wasm` 沿用預設空實作）；將 `Document` / `DocumentFragment` / `Element` 的 `querySelector`、`querySelectorAll` 與 `Element` 的 `matches`、`webkitMatchesSelector`、`closest` 標記 `#[calls_script]` + `#[first(path)]`（僅在 `cx.has_pending_patterns() && query.uses_validity()` 時離開單一 operation 快速路徑並以 `only_styled = false` flush）；`dom_js` 於 `queue_microtasks` 及 `ScriptEngine::flush_pending_validity_patterns()` 以 `only_styled = true` flush（未定位的 console note 於 `render_thread` 呼叫路徑透過 `place_console_notes(None)` 落點，避免掛到無關 script 堆疊）；`renderer/src/render_thread.rs` 於 `after_task` 與 `begin_main_frame` 呼叫 `engine.flush_pending_validity_patterns()`；`dom_wasm` 將 `querySelectorAll` 改走 `scripted!` 並以 `WitArg::read_owned` / `WitArgs::read_owned` 支援含字串參數的 `#[calls_script]` 成員。
  - 文件同步更新：`docs/limitations.md`、`crates/dom/README.md`、`crates/style/README.md`、`crates/dom_api/README.md`、`rfcs/0198-constraint-validation/README.md` 與 `rfcs/README.md`。
- **新增與調整的測試**：
  - `crates/dom/tests/it/validity.rs`：新增 3 個整合測試（共 16 個：`matches_valid_for_controls_forms_and_fieldsets`、`matches_in_range_for_number_and_range`、`pending_pattern_queue_retains_disconnected_when_only_styled`），並更新 `too_long_and_too_short_require_user_edit_and_count_utf16` 對 `cloneNode()` 保留 `last_change_was_user_edit` 與 dirty `<input pattern>` 入佇列的斷言。
  - `crates/style/tests/it/form_states.rs`：新增 `validity_and_range_pseudo_classes_and_invalidation`（含獨立 `<fieldset>` 巢狀插入與 range-only 樣式頁）與 `validity_and_range_pseudo_classes_in_parallel_recalc`（4 執行緒 `StylePool`、`parallel_walks_for_testing() >= 1`）。
  - `crates/style/tests/it/parallel.rs`：將 `state_dependencies` 欄位調整為 `u32`。
  - `crates/style/tests/it/cascade.rs`：`cascade::what_is_ignored` 將已開始支援的 `div, p:in-range` 改為尚未支援的 `div, p:autofill`。
  - `crates/dom_api/tests/it/validity.rs`：新增 `selector_queries_flush_pending_patterns_only_for_validity_selectors`（共 4 個），驗證非 validity selector 只耗用 1 次 `operations` 並驗證 4 條查詢路徑各自的 flush。
  - `crates/dom_js/tests/it/validity.rs`：新增 `validity_and_range_selectors_flush_pattern_lazily`（共 5 個）。
  - 視窗示範與情境：`about:demo` 表單與情境仍依賴送出攔截／移焦點，留待第 4 階段。
- **Mutation test**（`rfcs/0198-constraint-validation/mutate-stage3.toml`，累計 35 筆，全數 caught，已確認 `target/mutate/originals` 清除）：
  - 首輪 31 / 35 caught，漏掉 4 筆：`form-is-valid-includes-barred`、`notify-validity-skips-range`、`form-inserted-skips-fieldset-notify`、`query-needs-pattern-flush-ignores-uses-validity`。
  - 補齊 3 處測試斷言（`crates/dom/tests/it/validity.rs` 將 `<datalist>` 測試的 `<fieldset>` 包入 `<form>`；`crates/style/tests/it/form_states.rs` 補獨立 `<fieldset id=solo><div id=slot></div></fieldset>` 巢狀插入必填 `<input>`，並 `drop(page)` 後新增僅含 `:in-range` / `:out-of-range` 的頁面；`crates/dom_api/tests/it/validity.rs` 斷言非 validity selector 前後 `dom.1.operations` 僅增 1）後重跑該 4 筆（含 3 組 baseline），3 / 4 caught。
  - 最後 1 筆 `form-inserted-skips-fieldset-notify` 確認為等價且多餘的呼叫（`crates/dom/src/form.rs` 的 `form_subtree_inserted` 在節點已掛載狀態下遍歷 listed 子孫時，`ancestor_disabled_changed(at)` 已透過 `mark_validity_dirty(at)` 通知所有已連線祖先 `<fieldset>`）；移除該重複呼叫與 `has_listed` 後改以 `ancestor-disabled-changed-skips-validity-dirty` 取代並重跑 `--only`，1 / 1 caught（baseline `style` `form_states::validity` 通過）。
- **找到並修正的問題**：
  - `crates/style/src/parallel.rs` 的 `is_form_or_disclosure` 原本漏掉 `names::local::FORM`，已補上以確保平行重算涵蓋 `<form>:valid` / `<form>:invalid`。
  - `crates/dom/src/form.rs` 的 `ancestor_disabled_changed()` 原本在 `self.association(element)` 為 `None` 時略過 `mark_validity_dirty`，移出後可確保清除初始 `disabled` 時正確失效。
  - 試跑上游 WPT `invalid-after-clone.html` 發現 `input_cloned()` 與 `textarea_cloned()` 需延續 `LAST_CHANGE_WAS_USER_EDIT`（且 dirty `<input pattern>` 需重新排入 `pending_patterns`），已修正並同步更新第 1 階段單元測試斷言（`customError` 仍不複製）。
  - `crates/dom_wasm/src/front.rs` 原本因 `WitArgs::owned` 不接受字串參數導致 `guest::a_guest_holds_objects_of_any_interface` panic，已改為 `WitArg::read_owned` / `WitArgs::read_owned`。
  - `crates/style/tests/it/cascade.rs` 的 `cascade::what_is_ignored` 原本使用 `p:in-range` 測未支援 selector，已改為 `p:autofill`。
  - Mutation test 抓出 `crates/dom/src/form.rs` 的 `form_subtree_inserted` 對祖先 `<fieldset>` 的重複通知，已移除並補充說明註解（`form_subtree_removed` 因節點已卸載仍保留）。
- **WPT**（`--no-build`）：
  - `python3 scripts/test.py wpt --no-build html/semantics/forms/ html/semantics/selectors/ css/selectors/`（於 `cloneNode` 修正前）：396 檔、4,207 checks（3,811 subtests），4,189 expected、4 skipped、14 `UNEXPECTED-PASS`（0 退步）；已以 `MACHOPO_UPDATE_EXPECTATIONS=1` 移除 5 份全數通過的 `.ini`（`css/selectors/invalidation/has-with-pseudo-class.html.ini` 41/41、`css/selectors/invalidation/input-pseudo-classes-in-has.html.ini` 10/10、`html/semantics/forms/the-input-element/pattern_attribute.html.ini` 4/4、`html/semantics/forms/the-input-element/pattern_attribute_v_flag.html.ini` 3/3、`html/semantics/forms/the-output-element/output-validity.html.ini` 1/1）。
  - 上游試跑（納入 `tests/wpt/include.txt` 留待第 4 階段）：`html/semantics/selectors/pseudo-classes/valid-invalid.html`（30/30）、`html/semantics/selectors/pseudo-classes/inrange-outofrange-type-change.html`（2/2）、`html/semantics/forms/constraints/input-pattern-dynamic-value.html`（1/1）、`css/selectors/valid-invalid-pseudo.html`（2/2）、`html/semantics/selectors/pseudo-classes/valid-invalid-fieldset-disconnected.html`（4/4）、`css/selectors/invalidation/input-in-range-in-has-with-readonly.html`（4/4）皆 PASS；`cloneNode` 修正並重編 `machopo` 後 `html/semantics/selectors/pseudo-classes/invalid-after-clone.html` 通過（1/1）。`html/semantics/selectors/pseudo-classes/inrange-outofrange.html` 為 0/6（`number` 與 `range` 皆符合預期，僅因 5 種日期／時間型別屬範圍外而失敗）；`css/selectors/valid-invalid-form-fieldset.html` 為 0/1（缺少第 4 階段的 `:user-valid`）。
- **其他檢查與測試數字**：
  - 定向整合測試（`cloneNode`、`dom_wasm`、`cascade.rs` 與 `form.rs` 調整前）：`cargo test -p dom -p style -p dom_api -p dom_js --test it -- validity:: form_states::validity table::` 40 passed（`dom` 16、`dom_api` 17 含 13 筆 `table::`、`dom_js` 5、`style` 2）。
  - `cargo build -p shell --bin machopo`（`cloneNode` 修正後）通過（零警告）。
  - `cargo test --workspace --no-fail-fast -- --test-threads=8`（`cloneNode` 修正後、`dom_wasm/src/front.rs`、`cascade.rs` 與 `form.rs` 去重前）：7,122 passed、31 failed、2 ignored；其中 29 筆為沙盒內無法讀取 `../third_party/wpt`、系統字型／憑證或行程沙盒檢查，直接於沙盒外執行對應預編譯測試檔全數通過（`dom_js` 1、`html` 2、`layout` 1+7、`net` 4、`raster` 2、`shell` 10、`text` 2，共 29/29 passed）。
  - 修正剩餘 2 筆失敗（`dom_wasm/src/front.rs` 與 `crates/style/tests/it/cascade.rs`）後，補跑 `cargo fmt --check`、`cargo test -p dom_wasm --test it`（83 passed）、`cargo test -p style --test it -- cascade::what_is_ignored`（1 passed）與 `cargo clippy -p dom_wasm -p style --all-targets -- -D warnings`（零警告）皆通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`（`cloneNode` 修正後）通過（零警告）；移除 `crates/dom/src/form.rs` 重複通知並補齊 3 處 mutation 測試斷言後，已補跑 `cargo fmt --check`、`cargo test -q -p dom --test it validity::`（16 passed）、`cargo clippy -p dom -p style -p dom_api --all-targets -- -D warnings`（零警告），以及 mutation baseline（`style` `form_states::validity` 通過）。
  - `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）全部通過，且已確認所有異動與新增檔案均為 LF 換行。

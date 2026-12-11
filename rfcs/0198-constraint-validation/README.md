# RFC 0198：表單的 constraint validation

- 開始日期：2026-12-11
- 狀態：✅ 已完成：2026-12-12（驗收結果見 `progress.md`，剩餘限制見 `docs/limitations.md`）
- 細節：`details.md`

## 摘要

做 HTML 的 constraint validation：控制項的 `validity`（`ValidityState`）、`willValidate`、`validationMessage`、`checkValidity()`、`reportValidity()`、`setCustomValidity()`，`invalid` 事件，送出表單時的檢查（`novalidate`、`formnovalidate`），以及 `:valid`、`:invalid`、`:in-range`、`:out-of-range`、`:user-valid`、`:user-invalid`。照 Blink 的形狀：控制項的結果要用時才算、記到下一次改變為止，表單和 fieldset 不另外記帳、問到時走過它的控制項；`pattern` 交給 JS engine 的 regexp；提示的泡泡不在這份。

## 動機

2026-12-11 在視窗裡試著登入 Gmail：Google 的登入頁每按一個鍵就讀 `input.validity.badInput`，machopo 的 `validity` 是 `undefined`，頁面每次都丟 `TypeError`（字打得進去，頁面自己的輸入處理中途失敗）。最後 Google 拒絕了那次登入；拒絕是伺服器的判斷，補上這份之後會不會放行不知道，但這是那一頁上唯一確定是 machopo 的錯的地方。

constraint validation 也不只是 Google 用：`required`、`pattern`、`type=email` 的檢查是一般表單的基本行為，現在 machopo 的表單不管填了什麼都送得出去，`:invalid` 的樣式也不套用。[RFC 0023](../0023-forms/README.md) 把它留到之後（它的第 8 條）。

目標：

- 上面那些成員、事件和 pseudo-class，行為照 HTML 和 Chrome 152。
- 送出表單（真人按送出、`requestSubmit()`、隱式送出）時檢查，不通過就不送出，把焦點移到第一個不通過的控制項。
- WPT 的 `html/semantics/forms/constraints/` 和相關的 selector 測試加進清單。

**不在範圍內**：

- 提示的泡泡（Chrome 在不通過的控制項旁邊畫的訊息）：`reportValidity()` 和送出時只移焦點、捲進畫面。見「之後的可能」。
- 日期和時間那幾種 `<input>` 的範圍和 step：machopo 還不解析它們的值，`rangeUnderflow`、`rangeOverflow`、`stepMismatch` 對它們一律是 false。
- 使用者打出不能解析的數字時的 `badInput`：`number` 的 `<input>` 還打不進字，`badInput` 一律是 false。
- form-associated custom element（`ElementInternals.setValidity()`）：machopo 沒有 `attachInternals()`。

做完時要刪掉或改寫的 `docs/limitations.md` 的限制：

- 「Style」的 pseudo-class 那一條裡的「沒有 `:valid`、`:invalid`、`:in-range`、`:out-of-range`、`:user-valid`」。
- 「WebDriver 和自動化」的 Element Clear 那一條裡的「machopo 沒有 constraint validation」。

## 設計概要

網頁的作者看到的：

```html
<form>
  <input id="mail" type="email" required>
  <button>送出</button>
</form>
<style>input:invalid { outline: 2px solid red }</style>
<script>
  mail.validity.valueMissing;   // true：必填但是空的
  mail.checkValidity();         // false，並在 mail 上分派 invalid 事件
  mail.value = "a@b";
  mail.validity.valid;          // true，紅框也消失
  mail.setCustomValidity("這個信箱已經註冊過");
  mail.validationMessage;       // "這個信箱已經註冊過"
</script>
```

按「送出」時，machopo 先檢查表單裡每個控制項：有不通過的就不分派 `submit`、不送出，在每個不通過的控制項上分派 `invalid`，然後把焦點移到第一個（沒有被 `preventDefault()` 的）並捲進畫面。表單有 `novalidate`、或送出的按鈕有 `formnovalidate` 時不檢查。`form.submit()` 照 HTML 不檢查。

## 詳細設計

### 資料放哪裡

- **`dom`**：每個控制項多記三件事：`setCustomValidity()` 設的訊息、算好的「是否通過」（連同它是不是過期了）、使用者有沒有動過它（`:user-valid`、`:user-invalid` 要）。各個旗標（`valueMissing`、`typeMismatch`……）不存，問到時從值和屬性算（Blink 的 `ValidityState` 也不存，每個成員回頭問控制項）。
- **`dom_api`**：`ValidityState` 的 interface（每個控制項一個、每次回傳同一個物件），和 `forms` 模組裡的 `checkValidity`、`reportValidity`、`setCustomValidity`；送出時的檢查接在現有的 `submit_form` 裡、分派 `submit` 之前。
- **`style`**：六個新的 pseudo-class，照現有表單 pseudo-class 的路（比對時問 `dom`，平行的 style 在 main thread 取快照時先算好）。

### 哪些控制項、哪些旗標

會被檢查的（HTML 的「candidate for constraint validation」）：`<input>`、`<select>`、`<textarea>`、`<button>`，扣掉 disabled 的、`readonly` 的（任何帶 `readonly` 屬性的 `<input>` 與 `<textarea>`；`<select>` 與 `<button>` 不受影響）、在 `<datalist>` 裡的，以及 `hidden`、`button`、`reset` 的 `<input>` 和不是 submit 的 `<button>`。`<fieldset>`、`<output>` 有這些成員但永遠不被檢查（`willValidate` 是 false）。

| 旗標 | 什麼時候是 true |
| --- | --- |
| `valueMissing` | `required` 而且：文字類的值是空的；checkbox 沒勾；radio 那一組都沒選；`<select>` 沒有選到有值的 option；`<textarea>` 是空的 |
| `typeMismatch` | `email`、`url` 的值不是空的、也不合格式 |
| `patternMismatch` | 有 `pattern`、值不是空的、整個值不符合它 |
| `tooLong`、`tooShort` | 值是使用者編輯出來的，長度超過 `maxlength` 或不到 `minlength`（script 設的值不算，照 HTML） |
| `rangeUnderflow`、`rangeOverflow` | `number`、`range` 的值小於 `min`、大於 `max` |
| `stepMismatch` | `number`、`range` 的值不在 `step` 的格子上 |
| `badInput` | 這份裡一律是 false（見「不在範圍內」） |
| `customError` | `setCustomValidity()` 設了不是空字串的訊息 |

數字的範圍和 step 用 `dom` 現有的 `step_range`（`stepUp()`、`valueAsNumber` 已經在用）。

### `pattern`

HTML 規定 `pattern` 是 JavaScript 的 regexp、帶 `v` 旗標、要符合整個值。`dom_api` 和 engine 無關，所以加一個 engine 的 hook：給 pattern 和值，回答符不符合、或 pattern 不是合法的 regexp。`dom_js` 用 V8 內建的 regexp 實作（rusty_v8 已經有 `v8::RegExp` 和 `RegExpCreationFlags::UNICODE_SETS`，fork 不用改；pattern 包成 `^(?:…)$`，照 Blink 的寫法）；不合法的 pattern 不算不符合，照 Chrome 在 console 寫一行。編好的 regexp 跟著控制項記著，`pattern` 變了才重編（Blink 也記）。

### 什麼時候重算

照 Blink：值、相關的屬性（`required`、`pattern`、`min`、`max`、`step`、`minlength`、`maxlength`、`type`、`disabled`、`readonly`、`multiple`）、checkedness、選到的 option、custom validity 改變時，將控制項的彙總快取標成過期（`VALIDITY_DIRTY`），並通知 style「這個控制項、它的 form owner、已連線的 fieldset 祖先的 `:valid` / `:invalid`（以及 `<input>` 的 `:in-range` / `:out-of-range`，與已互動控制項的 `:user-valid` / `:user-invalid`）可能變了」（即使尚未配置 `FormAssociation` 或已經過期也照常通知，避免初始 `disabled`／`readonly` 解除等候選身分切換或 `:in-range`／`:out-of-range` 漏掉失效）。真的問到（script 讀、style 比對、送出）才重算彙總結果。

表單和 fieldset 的 `:valid` / `:invalid`：問到時走過它的控制項，碰到第一個不通過的就停（Blink 的做法；WebKit 記一個不通過的集合，Firefox 記個數，比較見「理由和其他做法」）。`:user-valid` / `:user-invalid` 依 HTML 僅匹配候選 listed 控制項，`<form>` 與 `<fieldset>` 不匹配。

`AttributeChanges::states`、`StyleNames::states`、`ElementData::state_dependencies` 與 `style` 對應 mask 已由 `u16` 加寬為 `u32`，配置獨立的 `VALIDITY = 1 << 16`、 `RANGE = 1 << 17` 與 `USER_VALIDITY = 1 << 18`。待求值的 `<input pattern>`（同時帶 `pattern` 且值非空）記於 `FormState::pending_patterns`（搭 `PATTERNS_SEEN` 與 `Microtasks::PATTERNS`）：`dom_js` 於 microtask 及 `ScriptEngine::flush_pending_validity_patterns()`（`renderer` 的 `after_task` 與 `begin_main_frame`）僅沖刷已連線且樣式表可能讀取 `VALIDITY`／`USER_VALIDITY`（或 `everything`）或尚未同步／剛變動的控制項；`querySelector`、`querySelectorAll`、`matches`、`webkitMatchesSelector`、`closest` 採 `#[calls_script]` 搭配 `#[first(path)]`，只在 `has_pending_patterns() && SelectorQuery::uses_validity()` 成立時離開單次操作快路徑並完整沖刷（`dom_wasm` 則將 `pattern` 一律視為符合並以 `WitArgs::read_owned` 支援含字串參數的 `#[calls_script]` 成員）。

另外，`cloneNode()` 於 `<input>` 與 `<textarea>` 上會隨 dirty value 一併複製 `last_change_was_user_edit`（dirty `<input pattern>` 重新排入 `pending_patterns`，`customError` 與 `user_validity` 皆不複製），對齊上游 `invalid-after-clone.html`。

### 送出和 `reportValidity()`

`submit_form` 在分派 `submit` 之前（不是 `form.submit()` 來的、表單沒有 `novalidate`、送出的按鈕沒有 `formnovalidate` 時），於 `form_firing_submission_events` 重入鎖內：

1. 表單的每個 listed 控制項標成「使用者動過」（`FormAssociation::validity_flags` 的 `USER_VALID = 1 << 7`；Blink 的 `ForceUserValid`、Firefox 的 `SetUserInteracted`）。使用者提交文字編輯（`commit_edit`，即使刪回原值不發 `change` 亦然）、觸發 `change` 或點選 checkbox／radio（僅點選的控制項本身）時同樣置位；`reset_form_controls()` 清除 `USER_VALID` 並丟棄尚未提交的 `before_edit`。
2. 照樹的順序，對每個不通過的控制項分派 `invalid`（trusted、不 bubble、可取消、不 composed），沒被取消的記下來。
3. 都通過且表單仍可送出就繼續送出。否則解除重入鎖並中止送出：依序檢查仍連線於原文件的未取消控制項，對前方不可聚焦者在 console 寫入 `An invalid form control with name='…' is not focusable.`（`ConsoleSource::Other`、`ConsoleLevel::Error`），對第一個可聚焦者移焦點（若已聚焦仍捲動）並以 `CenterIfNeeded` 捲進畫面後結束。

`reportValidity()`（掛在 `HTMLFormElement` 與六個表單元素介面上，無視 `novalidate`）做同樣的 2、3 步（不強制置位 `USER_VALID`）。`checkValidity()` 只做第 2 步。

### `validationMessage`

沒有 custom validity 時是瀏覽器自己的訊息。這份用 Chrome 英文版的字串（「Please fill out this field.」等），不翻譯：machopo 的 UI 還沒有語系。

### 測試

- **WPT**：`html/semantics/forms/constraints/`（45 個測試檔，`-manual` 的 14 個不跑）、`html/semantics/selectors/pseudo-classes/` 的 `valid-invalid*`、`inrange-outofrange*`、`invalid-after-clone`，`css/selectors/` 的 `valid-invalid-*`、`user-valid`、`user-invalid*`。日期和時間類的子測試預期失敗，寫進 metadata。
- **單元和整合測試**：`dom` 的每個旗標和「過期才重算」的次數（debug build 的計數，守住「改了一百次值、沒人問，就不算」）；`dom_api` 的成員和事件順序；`style` 的 pseudo-class 和 invalidation。
- **回歸**：一個 `shell` 的測試，頁面在 `input` 事件裡讀 `validity.badInput`，按鍵之後不丟例外（登入頁的那個情況）。
- **情境**：`about:demo` 加一個表單，空著按送出，焦點移到必填的欄位、`:invalid` 的樣式看得到。
- **mutation test**：每個旗標的條件、過期的標記、送出時的三個略過條件。

### 分階段

1. **API 的骨架和不靠 regexp 的旗標**：`ValidityState`、`validity`、`willValidate`、`validationMessage`、`setCustomValidity()`、`checkValidity()` 和 `invalid` 事件；`pattern` 以外的旗標。做完這一段，登入頁不再丟例外。
2. **`pattern`**：engine 的 regexp hook 和 `patternMismatch`。
3. **pseudo-class**：`:valid`、`:invalid`、`:in-range`、`:out-of-range`，表單和 fieldset 的，連同 invalidation。
4. **送出時的檢查**：`submit_form` 裡的檢查、`reportValidity()`、焦點和捲動，`:user-valid`、`:user-invalid`。

每一段可以各自 merge 回 `main`：第 1 段之後 `main` 上的成員是完整能用的，只是 `patternMismatch` 還一律是 false，寫進 `docs/limitations.md`。

## 缺點

- 每個控制項多幾個欄位；值每次改變多一次「標成過期、通知 style」。
- 表單和 fieldset 的 `:valid` / `:invalid` 問到時要走過所有控制項：控制項很多、又有規則用到 `form:invalid` 的頁面，每次改值都要走一次。
- `pattern` 讓 `dom_api` 多一個要每個 engine 都實作的 hook。
- 沒有泡泡：送出被擋下時，使用者只看到焦點跳到某個欄位，不知道為什麼。

## 理由和其他做法

- **結果要用時才算（Blink），不是每次改變就算（WebKit、Firefox）**：打字時每個鍵都改值，但多半沒有人問結果；沒有 `:invalid` 的規則、script 也不讀時，machopo 一次都不算。代價是讀的時候才付，以及要守住「過期」的標記不漏。
- **表單不記帳（Blink），不記集合（WebKit）或個數（Firefox）**：記帳要在控制項換表單、搬進搬出 fieldset、變成不被檢查的每一處都維護，漏了就是錯的樣式；走一遍在一般大小的表單上很便宜。量到是瓶頸時再換（「之後的可能」）。
- **`pattern` 用 JS engine 的 regexp，不用 Rust 的 `regex`**：HTML 規定是 JavaScript 的語法和 `v` 旗標，Rust 的 `regex` 語法不同（沒有 lookaround、backreference），同一個 pattern 會有不同結果。三個引擎都用自己 JS engine 的 regexp。
- **不做泡泡**：它要 Browser 畫一個跟著控制項的浮動視窗（像 `<select>` 的清單），是另一塊工作；API 和檢查不靠它。
- **不做的話**：登入頁繼續丟例外，一般表單不檢查就送出，`:invalid` 的樣式不套用。

三個引擎的逐項比較在 `details.md`。

## 先例

2026-12-11 讀的原始碼（Chromium、WebKit、Firefox 的 `main`）：

- **Blink**：`ListedElement` 記 `is_valid_` 和 `validity_is_dirty_`，改變時只標過期並通知四個 pseudo-class；`ValidityState` 不存東西；`HTMLFormElement::IsValidElement` 走過 `ListedElements()`。照做。
- **WebKit**：`ValidatedFormListedElement::updateValidity` 每次改變就算，表單記 `m_invalidFormControls`、fieldset 記 `m_invalidDescendants`。不照做（上面的理由）。
- **Firefox**：`nsIConstraintValidation` 每個旗標一個 bit、改變時設，表單記 `mInvalidElementsCount`。不照做。
- **送出**：三個都先在所有不通過的控制項上分派 `invalid`，`novalidate` 看表單、`formnovalidate` 看送出的按鈕；Blink 和 WebKit 之後把焦點移到第一個（Firefox 的那一步沒讀到）；Blink 和 Firefox 送出前把控制項標成使用者動過。照做。
- **`pattern`**：Blink 用 `ScriptRegexp`（`kUnicodeSets`，包成 `^(?:…)$`），WebKit 用 Yarr（`UnicodeSets`、`EntireInput`）；不合法的 pattern 都不算不符合、寫 console。照 Blink。

## 已決定的事項

2026-12-11 確認：

1. **提示的泡泡不在這份**：`reportValidity()` 和送出時只移焦點、捲進畫面、寫 console。不選加一個階段做泡泡：它要 Browser 畫一個跟著控制項的浮動視窗，是另一塊工作，API 和檢查不靠它。
2. **結果要用時才算，表單和 fieldset 不記帳**（Blink 的做法）：改變時只標過期並通知 style，問到才算；表單和 fieldset 問到時走過它的控制項。不選 WebKit 的（每次改變就算、表單記不通過的集合）和 Firefox 的（每個旗標一個 bit、表單記個數）：打字時每個鍵都要算，記帳要在控制項換表單、搬進搬出 fieldset 的每一處維護，漏了就是錯的樣式。
3. **`pattern` 用 JS engine 的 regexp**，透過 engine 的 hook，`dom_js` 用 V8 內建的。不選 Rust 的 `regex`：語法和 JavaScript 不同（沒有 lookaround、backreference），同一個 pattern 會有不同結果，而且多一個依賴；V8 的本來就連著。
4. **`validationMessage` 的內建訊息用 Chrome 英文版**（如 `"Please fill out this field."`、含 `min`/`max`/長度等數值；第 1 階段前確認）。不選一律回空字串（違反 HTML 規範、會讓以訊息是否非空判斷有效性的頁面誤判）或過於簡略的固定字串（與 Chrome 落差大且日後加提示泡泡仍需重寫）；只在讀取時格式化，熱路徑零成本。
5. **先只開放給 JS，不擴充 `dom_wasm` 的 WIT**（第 1 階段前確認）。目前沒有 wasm 頁面需求，可避免手寫 WIT、升版與 guest 測試的額外維護；狀態與演算法仍在 `dom` / `dom_api`，之後需要時再補接。
6. **`reportValidity()` 留在第 4 階段**（第 1 階段前確認）。與送出檢查、捲動、移焦點及 console 警告一次做齊，不在第 1 階段暴露只分派 `invalid` 事件的半套版本，避免誤導 feature detection。
7. **由 wasm 驅動、沒有 JS 的文件的 `pattern` 一律當成符合**（`patternMismatch = false`；第 2 階段前確認，選 A）。不選為 wasm 文件另起或共用 V8 isolate：維持 V8 只存在於 `bindings`、`dom_js` 與 `gc_bench` 的邊界，避免沒有 JS 的頁面付出 V8 成本，且 `dom_wasm` 的 WIT 本來就尚未暴露 constraint validation API；此限制記於 `docs/limitations.md`。
8. **`AttributeChanges::states` 與 `state_dependencies`（及 `style` 對應 mask）從 `u16` 加寬成 `u32`**，本階段配置獨立的 `VALIDITY = 1 << 16`（`:valid`／`:invalid`）與 `RANGE = 1 << 17`（`:in-range`／`:out-of-range`），第 4 階段的 `:user-valid`／`:user-invalid` 直接接續（第 3 階段前確認，選 1A）。不選共用單一 `VALIDITY` bit 或維持 `u16` 與既有 bit 合用：獨立 bit 可避免 `:valid`／`:invalid`、`:in-range`／`:out-of-range` 與 `:placeholder-shown`／`:disabled` 彼此誤觸失效，且保留既有 `dom`／`style` 單向依賴與 O(1) 位元運算，在 64-bit 對齊下吸收於既有 padding。
9. **Selector 比對與 style 重算前的 `<input pattern>` 預先求值採混合式（2B）**（第 3 階段前確認）：`dom` 以 `FormState::pending_patterns`（配合 `PATTERNS_SEEN`）與 `Microtasks::PATTERNS` 登記同時帶有 `pattern` 且值非空的過期 `<input>`；`dom_js` 的 `report_these` 只對已連線且其文件樣式表使用 `VALIDITY`（或 `:has()` 的 `everything`）或尚未同步／剛變動的控制項批次求值（`renderer` 於 `update_style` 前同樣沖刷，涵蓋 parser 建好之節點；`dom_wasm` 略過）；5 個 selector API（`querySelector`、`querySelectorAll`、`matches`、`webkitMatchesSelector`、`closest`）使用 `#[calls_script]` 搭配既有 `#[first(path)]`，只要沒有待求值 `pattern` 或 `SelectorQuery` 不含 `:valid`／`:invalid` 就直接走單次操作快路徑。不選一律於 `report_these` 提前沖刷（避免沒有相關 CSS 的頁面提早編譯與噴出 console 錯誤），也不選將所有觸發 layout 的 CSSOM View getter 全部改為 `#[calls_script]`（避免改動面過大與遺漏新入口）。

## 待決定

（無；各階段設計決定均已確認。）

## 之後的可能

- **提示的泡泡**：Browser 畫、跟著控制項的訊息（Blink 的 `ValidationMessageClient`）。
- **日期和時間類的範圍和 step**：等 machopo 解析這幾種值。
- **`number` 的 `badInput`**：等它打得進字。
- **`ElementInternals.setValidity()`**：等 form-associated custom element。
- **表單的記帳**：量到「走過所有控制項」是瓶頸時，換成 WebKit 的集合或 Firefox 的個數。
- **`validationMessage` 的翻譯**：等 UI 有語系。

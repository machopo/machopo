# RFC 0198 的細節：表單的 constraint validation

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 起因的實測紀錄（2026-12-11）

machopo `8f0e5b23`，Linux，視窗模式，`--remote-debugging-port` 接上去記錄網路請求（網址的 query 截掉）。

- 開 `https://mail.google.com/`，轉到 `accounts.google.com/v3/signin/identifier`，頁面正常。
- 在帳號欄每按一個鍵，頁面就 `POST` 一次 `/v3/signin/_/AccountsSignInUi/jserror`，帶的訊息是 `Cannot read properties of undefined (reading 'badInput')`。用假的字（`test`，沒有送出）重現：四個鍵裡記到三次。字照樣打得進去。
- 送出帳號之後頁面換到 `/v3/signin/rejected`。拒絕的原因 Google 不說；除了上面的例外，machopo 還缺 Chrome 有的 `window.chrome`、`navigator.userAgentData`、`navigator.plugins` 等，哪一個算數沒有驗證。

同一次探測（`'x' in prototype`）量到 machopo 缺的相關成員：`HTMLInputElement` 的 `validity`、`validationMessage`、`willValidate`、`checkValidity`、`reportValidity`、`setCustomValidity`，`HTMLFormElement` 的 `checkValidity`、`reportValidity`，全域的 `ValidityState`，selector 的 `:user-invalid`。

## 三個引擎的逐項比較

2026-12-11 從各自的 `main` 讀的。Blink 的五個檔案全部逐字讀到；WebKit 的四個檔案逐字讀到；Firefox 的 `nsIConstraintValidation.cpp` 逐字讀到，`HTMLFormElement.cpp` 的後四成和 `HTMLInputElement.cpp` 的大部分只有抓取工具的摘要，下表標「摘要」的沒有對過原文。

| | Blink | WebKit | Firefox |
| --- | --- | --- | --- |
| 控制項的結果 | 要用時才算：`SetNeedsValidityCheck` 只設 `validity_is_dirty_`，`IsValidElement` 過期時才 `Valid()` | 每次改變就算：`updateValidity` 呼叫 `computeValidity`、存 `m_isValid` | 每次改變就設 bit：`DoSetValidityState` 改 `mValidityBitField` |
| 通知 style | 由乾淨變過期的那一次：`kPseudoValid`、`kPseudoInvalid`、`kPseudoUserValid`、`kPseudoUserInvalid`，連同 form owner 和 fieldset 祖先 | 結果真的變了才通知（`PseudoClassChangeInvalidation`） | 結果變了時 `form->UpdateValidity`、`fieldSet->UpdateValidity`；元素自己的那一步沒讀到 |
| `ValidityState` | 不存，每個成員回頭問控制項 | 沒讀 | bit field |
| 表單的 `:valid` | `IsValidElement` 走過 `ListedElements()`，第一個不通過就停 | `m_invalidFormControls` 是不是空的 | `mInvalidElementsCount`（摘要） |
| fieldset 的 `:valid` | 走過 `elements()`；通知時往上走每個 fieldset 祖先，文件裡沒有 fieldset 時略過 | `m_invalidDescendants`，每個 fieldset 祖先各記一份 | 個數（摘要） |
| 送出時 | `PrepareForSubmission`：沒有 page、`novalidate`、送出的按鈕 `formnovalidate` 時略過；先 `ForceUserValid`，再 `ValidateInteractively` | `shouldValidate` 看設定、`novalidate`、`formNoValidate()`；`validateInteractively` | `MaybeSubmit`：`novalidate` 或 `formnovalidate` 略過；`SetUserInteracted(true)`；`CheckValidFormSubmission` |
| `invalid` 事件 | 不 bubble、可取消，照 listed element 的順序，全部分派完才移焦點 | 同 | 同（移焦點的那一步沒讀到） |
| 焦點 | 第一個沒被取消、能 focus 的：`scrollIntoViewIfNeeded`、`Focus`、顯示訊息；不能 focus 的寫 console | 第一個：`focusAndShowValidationMessage`；其他不能 focus 的回報錯誤 | 不能 focus 的只寫 console |
| `pattern` | `ScriptRegexp`，`kUnicodeSets`，包成 `^(?:…)$`；不合法的寫 console、不算不符合；編好的跟著 pattern 記著 | Yarr，`UnicodeSets`，`MatchMode::EntireInput`；不合法的寫 console、不算不符合；每次重編 | 沒讀到 |
| `tooLong`、`tooShort` | `HasDirtyValue()` 而且 `LastChangeWasUserEdit()` 才算 | 沒讀到 | 欄位是 `mLastValueChangeWasInteractive`，條件沒讀到 |
| 泡泡 | `ValidationMessageClient::ShowValidationMessage` | 沒讀 | 沒讀 |

## machopo 現有、可以接上去的部分

- `dom_api` 的 `forms::submit_form`：分派 `submit` 之前是加檢查的地方；`submit()` 和 `requestSubmit()` 已經分開（前者不分派事件）。
- `dom` 的 `step_range`：`number`、`range` 的 `min`、`max`、`step` 和 step base，`mismatch` 已經有（`stepUp()` 用）。
- `dom` 的 `input`：各 `type` 的 value sanitization（`email`、`url`、`number`、`range`、`color`；日期和時間類照原樣）、radio 的分組（`radio_group_has_checked`）。
- `HTMLInputElement` 已經反映 `required`、`pattern`、`min`、`max`、`step`、`minLength`、`maxLength`、`formNoValidate`。
- `style` 的表單 pseudo-class（`:required` 等）：比對時問 `dom`，平行的 style 用 main thread 取的快照（`FlatTree::pseudo_bits`）。
- `dom` 通知 style 的 `AttributeChanges` 是 `u16`，16 個 bit 都用了。

## 參考資料

- HTML：constraint validation（<https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#constraints>）、form submission algorithm。
- Selectors 4：`:valid`、`:invalid`、`:in-range`、`:out-of-range`、`:user-valid`、`:user-invalid`。
- Chromium：`third_party/blink/renderer/core/html/forms/` 的 `listed_element.cc`、`validity_state.cc`、`html_form_element.cc`、`html_field_set_element.cc`、`base_text_input_type.cc`。
- WebKit：`Source/WebCore/html/` 的 `ValidatedFormListedElement.cpp`、`HTMLFormElement.cpp`、`HTMLFieldSetElement.cpp`、`BaseTextInputType.cpp`。
- Firefox：`dom/html/` 的 `nsIConstraintValidation.cpp`、`HTMLFormElement.cpp`、`HTMLInputElement.cpp`。

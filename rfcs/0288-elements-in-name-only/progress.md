# RFC 0288 的進度：只有名字的 HTML 元素

開始日期：2026-12-31

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a. `<details>` 和 `<summary>`：元素、開關、`name`、`::details-content` | ✅ | 2026-12-31 |
| 1b. `content-visibility: hidden`，收合的內容藏起來 | ⬜ | |
| 1c. `hidden=until-found`、`beforematch`，跳到收合的內容 | ⬜ | |
| 1d. WPT 的清單、情境、`about:demo`，整段的檢查 | ⬜ | |
| 2. `<fieldset>` 和 `<legend>` | ⬜ | |
| 3. `<progress>` 和 `<meter>` | ⬜ | |
| 4. 載入失敗的圖片 | ⬜ | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 1a：哪個子節點在哪個 slot、誰的 summary、同名的只開一個 | `cargo test -p dom --test it details::` |
| 1a：`open`、`name`、`toggle`、點擊、鍵盤、focus | `cargo test -p dom_js --test it details::` |
| 1a：summary 的標記、`::details-content` 的規則 | `cargo test -p style --test it parts::`；`cargo test -p style_resolver --test it details` |
| 1a：`getComputedStyle(x, "::details-content")` | `cargo test -p dom_api --test it computed_style::`；`cargo test -p shell --test it details::` |

## 做過的檢查

### 1a（2026-12-31，Fedora 45，Ryzen AI 9 HX 370）

**WPT**（和做之前的比，`details.md` 的「做之前的 WPT」）：三個目錄 60 個檔案，通過的從 31 變成 51。

| 目錄 | 之前 | 之後 |
| --- | --- | --- |
| `html/semantics/interactive-elements/the-details-element` | 10/19（子測試 5/42） | 16/19（40/42） |
| `html/semantics/interactive-elements/the-summary-element` | 2/7（30/50） | 6/7（49/53） |
| `html/rendering/the-details-element` | 19/34（8/13） | 29/34（11/13） |

清單裡原本有的測試另外多過了 7 個檔案裡的項目（`reflection-misc`、`tabindex-getter`、`interfaces`、`popover-focus-5` 等），沒有退步。

還沒過的 9 個：

- 等 1b：`details-focus-steps.html`、`details-add-summary.html`。
- 等 1c：`auto-expand-details-element-fragment.html`。
- 這份不做：`details-toggle-source-commandfor.tentative.html`（command invokers）、`auto-expand-details-text-fragment.html`（text fragment）、`details-display-type-001-ref.html`（subgrid）、`details-content-pseudo-attr.html`（部件的 `attr()`）、`details-pseudo-elements-005.html`（部件的 `::first-letter`、`::first-line`）。
- `interactive-content.html` 剩 4 項：點的是 machopo 不排版的東西（SVG 的 `foreignObject`、`<embed>`、`<input type=file>`、`<input type=image>`）。

**mutation test**（`mutants-1a.toml`）：第一輪 46 條抓到 39 條。漏掉的 7 條：

- 三條是測試不夠，補上了：別的 shadow tree 裡的 summary、關著的同名的也被當成另一個、子節點的 `slot` 改了也重分。
- 四條弄壞的是多餘的程式，拿掉了。打開時把同名的全部收集起來再關（規範保證最多一個）；改成同樣的 `name` 時不看（看了結果一樣）；關著的先跳過（一樣）；平行計算 style 時記著誰是 summary（`<details>` 有 shadow tree，它的子樹一律在主執行緒算，問不到）。

改完之後 43 條都抓到。

**找到的 bug**：`<details open>` 在沒有 window 的 document 裡（`DOMParser`、`createHTMLDocument`、`<template>`）不發 `toggle`；parser 建那些 document 時還不知道它們的 window。改成 parse 之前就設好。

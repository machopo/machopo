# RFC 0171 的進度：`innerHTML` 建樹的成本

開始日期：2026-12-07

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. fragment 裡只接指標、名稱用編號傳 | 還沒開始 | |
| 2. 屬性的存法 | 還沒開始（選項在開始前列） | |
| 3. input 和文字節點的配置 | 還沒開始（選項在開始前列） | |
| 4. 換掉舊的子節點 | 前三段之後取樣再決定 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 設定 `innerHTML` 底下的樣本數 | 每段做完取樣 TodoMVC-jQuery 和 TodoMVC-JavaScript-ES6-Webpack-Complex-DOM，照「JS 呼叫了哪個 DOM API」分；開始時 1554（20 個 suite），目標約 1000 |
| 行為不變 | debug build 的交叉檢查、`html`／`dom`／`dom_api`／`dom_js` 的測試、相關的 WPT |

## 做過的檢查

### 開始前的取樣（2026-12-07，Linux，machopo `ee4f24c0`）

machopo 和 Fedora 的 Chromium 158.0.8127.88 各 20 個 suite × 5 個 iteration，樣本是 100 萬個 cycle。設定 `innerHTML` 底下（最內層的 JS frame 之下，經過 `dom_api::markup::set_inner_html`／`Element::setInnerHTML` 的樣本）：

| | machopo | Chromium |
| --- | ---: | ---: |
| 解析加建樹 | 1197 | 825 |
| 把舊的子節點換成新的 | 357 | 447 |
| 合計 | 1554 | 1300（含轉字串 24） |

machopo 照類別：DOM 964、HTML parse 378、GC 194（另有 18 個在取樣本身）。照 suite：TodoMVC-jQuery 1246、TodoMVC-JavaScript-ES6-Webpack-Complex-DOM 266、TodoMVC-Backbone 19、其他 5。

machopo 的呼叫樹（樣本）：

- `html::fast_path::scan` 316（`str::find` 54、`decode` 48）。
- `html::fast_path_build::build` 839：
  - `create_html_element_with_attributes` 387：`make_element` 106（`form_element_made` 70，其中 `association_or_new` 49）、`attribute_changed` 81、`HeapVector::new_in` 58、`intern_value` 47、屬性的 `alloc_at` 41。
  - `insert_noting` 226：`link` 177（`form_subtree_inserted` 77、`directionality_moved` 14）。
  - `character_data` 98（`alloc_at` 45、`Cx::node` 24）。
  - `names::intern` 69（`find_fixed` 54）。
- `Cx::replace_all` 357：fragment 的子節點接上目標 240（`link` 191：`inserted_connected` 92〔`connection_steps` 60〕、`form_subtree_inserted` 61；先從 fragment 移除 45，其中 `form_subtree_removed` 32）、移除舊的子節點 113（`form_subtree_removed` 44、`removed_connected` 29）。

Chromium 的呼叫樹：`ParseHTMLFragment` 825（`TryParsingHTMLFragment` 772、`ParserFinishedBuildingDocumentFragment` 46）、`ReplaceChildrenWithFragment` 447（`AppendChild` 244、`RemoveChildren` 201）。

TodoMVC-jQuery 的樣板每個 `<li>` 建 15 個節點：6 個元素（3 個是表單控制項）、9 個文字節點（8 個是換行加縮排）。

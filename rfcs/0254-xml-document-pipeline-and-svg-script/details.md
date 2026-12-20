# RFC 0254 的細節：XML 文件管線（導覽、`DOMParser`、`XMLSerializer`、XML Fragment）與 SVG `<script>`

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 現有程式碼盤點（2026-12-20）

machopo 既有底座已為 XML 文件與 SVG `<script>` 預留了大部分基礎設施，主要缺口集中在「解析、導覽分派、序列化、SVG script 掛鉤」四處：

| 層級 | 檔案 | 現況 | 本 RFC 改動 |
| --- | --- | --- | --- |
| MIME | `crates/site/src/mime.rs`、`crates/dom_api/src/encoding.rs` | `encoding.rs` 內有私有 `is_xml_mime`，`site::mime` 尚未提供共用函式 | 抽出 `site::mime::is_xml_mime_type` 單一來源 |
| XML 解析 | `crates/html/src/xml.rs`、`crates/html/src/parser.rs` | 依賴 `xml5ever 0.40.0`（寬鬆 XML5、無 `CDATASection`、無嚴格 NS 1.0、無 fragment 命名空間）並以 `prepare_checked`/`is_well_formed` 外掛補洞 | 將 `crates/html/src/xml.rs` 重構為純 safe Rust 嚴格串流 XML 1.0 + NS 1.0 解析器（`html::xml`）；統一取代 `xml5ever` 並從 `Cargo.toml` 移除 |
| HTML 解析 | `crates/html/src/parser.rs` | `html5ever 0.40.1` 含 `FIXME(#118)`，HTML 文件中 `<svg><script>` 與 `<svg><script/>` 不回傳 `TokenizerResult::Script` | 新增零 fork `SvgScriptIntercept` `TokenSink` 包裝層；`Sink::create_element` 同步標記 SVG `<script>` |
| XML 序列化 | `crates/html/src/serialize.rs` | 僅有精簡 `serialize_xml_document`（供 `XHR.send(xmlDoc)`，無完整前綴修補、`ns1`/`ns2` 與 `require_well_formed`） | 實作完整 W3C DOM Parsing §3.1 序列化演算法，供 `XMLSerializer`、XML `innerHTML`/`outerHTML` 與 `XHR.send` 共用 |
| DOM 底座 | `crates/dom/src/{lib,svg,script,style,cssom,csp,svg_use}.rs` | **已就緒**：`is_html_document`、`CDATASection`（`CDATA_SECTION` flag）、`ProcessingInstruction`、`DocumentType`、`XMLDocument`、`SvgAnimatedString`、SVG `<style>`、`csp` 檢查 SVG `<script>`、`svg_use` 排除 `<script>`；**缺口**：`dom::script` 與 `clone_node` 僅處理 HTML `<script>`、`SvgAnimatedString` 僅支援 `class` | 抽出 `is_script_element`／`is_svg_script`、`clone_node` 傳播 SVG `already_started`、擴充 `SvgAnimatedString` 支援 `href`/`xlink:href`、支援頂層 `<?xml-stylesheet?>` 樣式表擁有者 |
| Style | `crates/style/src/{matcher,rule_index,parallel,query}.rs`、`crates/style_resolver/resources/html.css` | `style` **已全程尊重 `is_html_document`** 區分 XML 大小寫；`html.css` 已有 `svg|svg:not(:root)` 等規則，缺根 `<svg>` 視口規則 | 於 `html.css` 補上 `svg|svg:root { width: 100%; height: 100%; }` |
| 導覽與載入 | `crates/dom_api/src/{document_loader,engine}.rs`、`crates/renderer/src/render_thread/documents.rs`、`crates/renderer/src/svg_image.rs` | `create_sandboxed_window` 硬編碼 `create_document(true)`；`MarkupFilter` 將 XHTML 剝 CDATA 後送 HTML parser、將 `image/svg+xml`/`text/xml`/`application/xml` 包進 `<pre>`；`SVGImage` 呼叫寬鬆 `parse_xml_document` | 依 MIME 建立 XML `Document`、`DocumentLoader` 分流至串流 `XmlParser`（含 `<parsererror>` 與 `<?xml-stylesheet?>`）、`SVGImage` 改走嚴格 XML 解析 |
| DOM API / IDL | `crates/dom_api/src/{attr,markup,range,script,interfaces,svg}.rs`、`crates/dom_js/` | `DOMParser` 拒絕 4 種 XML 型別；無 `XMLSerializer`；`markup::html_only` 擋掉 XML `innerHTML`/`outerHTML`/`insertAdjacentHTML`/`createContextualFragment`；`SVGScriptElement` 為空殼 | 接通 `DOMParser` XML、暴露 `XMLSerializer`、打通 XML Fragment 讀寫、補齊 `SVGScriptElement` IDL 與執行 |

## WPT 實測基線（2026-12-19，rev `213b9f7a`）

資料來源：machopo 每日全量 WPT 量測結果（`https://machopo.org/data/wpt/latest.json` 與 `tree.json`），直接受本 RFC 影響的主要目錄如下：

| 目錄 | 檔案通過數／總數（通過率） | 子測試通過數／總數（通過率） | 主要阻塞原因 |
| --- | --- | --- | --- |
| `domparsing/` | 24 / 82（29.3%） | 307 / 1,701（18.0%） | 缺 `DOMParser` XML、`XMLSerializer`、XML `innerHTML`/`outerHTML`/`insertAdjacentHTML`/`createContextualFragment` |
| `svg/` | 226 / 1,369（16.5%） | 10,846 / 14,310（75.8%） | 1,308 支 `.svg` 測試無法作為 XML/SVG 文件載入（被包進 `<pre>`）且 SVG `<script>` 不執行 |
| `css/WOFF2/` | 1 / 298（0.3%） | —（多為 `.xht` reftest） | 603 支 `.xht`（`application/xhtml+xml`）測試走 HTML parser hack 而格式或命名空間失真 |
| `dom/nodes/` | 288 / 418（68.9%） | — | 含 `Document-constructor-svg.svg`、`Document-constructor-xml.xml` 與多支 `.xhtml`/`.xml` 測試 |
| `html/semantics/scripting-1/the-script-element/` | — | — | `script-type-and-language-js-svg.svg`、`svg-script-fragment-parsed-not-executed-on-clone.html` |

## 嚴格 XML 1.0 解析器方案完整比較

| 比較項目 | 選項 1A：自建純 safe Rust 串流 XML 1.0 + NS 1.0（建議） | 選項 1B：繼續包裝 `xml5ever` | 選項 1C-1：引入 `quick-xml` | 選項 1C-2：FFI 綁定 C `libxml2` |
| --- | --- | --- | --- | --- |
| 嚴格 XML 1.0 全部 well-formedness 規則 | 完整實作 | 不支援（XML5 錯誤恢復） | 部分缺漏（需額外補寫驗證） | 完整 |
| Namespaces in XML 1.0 嚴格檢查（保留前綴、展開後重複屬性） | 完整實作 | 不支援 | 不支援展開後重複屬性與全部 NS 1.0 保留規則 | 完整 |
| 原生 `CDATASection` 節點 | 完整支援 | 不支援（攤平為 `Text`） | 支援事件，仍需自建樹驅動 | 完整 |
| 串流 `push`/`resume` ＋ HTML/SVG `</script>` 暫停 | 原生支援 | 誤對任意命名空間 `<script>` 暫停 | 需自行封裝增量緩衝與暫停狀態機 | 支援（透過 SAX 回呼暫停） |
| 有界 DOCTYPE 內部一般實體 + 9 組 XHTML Public ID 實體 | 原生支援，防 Billion Laughs | 不支援（目前靠外掛字串替換） | 不支援 DOCTYPE 實體展開 | 完整 |
| XML Fragment 解析（繼承 context in-scope 命名空間） | 原生支援 | 不支援 | 需自行建立虛擬外層與命名空間前綴表 | 支援 |
| `unsafe` 與外部相依 | 零 `unsafe`、**淨減 1 個 crate**（移除 `xml5ever`） | 留存 `xml5ever` | 新增外部 crate | 大量 `unsafe` FFI 與跨平台 C 建置（違反 `unsafe` 邊界規則） |
| 效能特性 | 單趟直接建構 DOM 節點，無中間字串拷貝 | 三趟掃描（`prepare_checked` + `is_well_formed` + `xml5ever`） | 事件解碼再轉 DOM，仍需額外掃描驗證 | 高效能，但跨 FFI 邊界轉換與記憶體生命週期複雜 |

## HTML §13.3 XHTML／MathML 預定義命名實體 Public ID 清單

依 WHATWG HTML §13.3 "The XML parser" 與 Blink `XMLDocumentParserLibxml2.cpp`，僅在 DOCTYPE 宣告以下 9 組 Public ID 之一時，XML 解析器提供 HTML 命名實體對照（其餘 XML 文件嚴格只認 `&amp;`、`&lt;`、`&gt;`、`&quot;`、`&apos;` 與內部 DTD 子集宣告）：

1. `"-//W3C//DTD XHTML 1.0 Transitional//EN"`
2. `"-//W3C//DTD XHTML 1.1//EN"`
3. `"-//W3C//DTD XHTML 1.0 Strict//EN"`
4. `"-//W3C//DTD XHTML 1.0 Frameset//EN"`
5. `"-//W3C//DTD XHTML Basic 1.0//EN"`
6. `"-//W3C//DTD XHTML 1.1 plus MathML 2.0//EN"`
7. `"-//W3C//DTD XHTML 1.1 plus MathML 2.0 plus SVG 1.1//EN"`
8. `"-//W3C//DTD MathML 2.0//EN"`
9. `"-//WAPFORUM//DTD XHTML Mobile 1.0//EN"`

註：所有 HTML 命名實體均要求完整分號結尾（XML 語法中所有實體參考一律以 `;` 結尾，不存在 HTML 無分號遺留實體）。

## XML 文件介面與錯誤處理對照表

| 進入點 | `is_html_document` | JS 介面 | 內容型別 (`contentType`) | 格式錯誤行為 |
| --- | --- | --- | --- | --- |
| 導覽 `text/xml`、`application/xml`、`*+xml` | `false` | `Document`（`!(doc instanceof XMLDocument)`） | 回應 MIME essence | 停在首錯並注入 `<parsererror xmlns="http://www.mozilla.org/newlayout/xml/parsererror.xml">` 區塊 |
| `DOMParser.parseFromString(str, xmlType)` | `false` | `Document`（`!(doc instanceof XMLDocument)`） | 傳入的 `xmlType` | 回傳根元素為 `<parsererror xmlns="http://www.mozilla.org/newlayout/xml/parsererror.xml">` 的 `Document` |
| `XHR.responseXML`（XML MIME） | `false` | `XMLDocument` | 回應 MIME essence（預設 `text/xml`） | 回傳 `null` |
| `DOMImplementation.createDocument(...)` | `false` | `XMLDocument` | 依命名空間（`application/xhtml+xml`、`image/svg+xml` 或 `application/xml`） | N/A |
| `SVGImage`（`<img src="*.svg">`） | `false` | （不暴露給 script） | `image/svg+xml` | 視為壞圖（`None`，對齊 Chrome／Firefox／Safari） |
| XML Fragment（`innerHTML`／`outerHTML`／`insertAdjacentHTML`／`Range.createContextualFragment`） | 沿用所屬 XML `Document` | `DocumentFragment` | 沿用所屬文件 | 丟出 `SyntaxError` `DOMException`，原樹不變 |

## `SVGScriptElement` 與 `HTMLScriptElement` 規格差異對照

| 面向 | `HTMLScriptElement` | `SVGScriptElement` |
| --- | --- | --- |
| 外部腳本 URL 屬性 | `src` | 無命名空間 `href`，缺省時回退 XLink `xlink:href`（絕不看 `src`） |
| 內嵌腳本文字來源 | `child_text_content`（含 `Text` 與 `CDATASection`） | 相同（XML/SVG 常見 `<![CDATA[...]]>`） |
| `type` 判定 | 空白／JS MIME → classic；`"module"` → module；`"importmap"` → import map；另看 `language` 遺留屬性 | 空白／JS MIME → classic；`"module"` → module；**忽略 `language`**；不支援 `"importmap"` |
| `defer` / `async` / `nomodule` / `for` / `event` | 依 HTML §4.12.1.1 處理 | 不支援（忽略） |
| `crossorigin` | CORS settings attribute reflection | 相同（`attribute DOMString? crossOrigin`） |
| `href` IDL 屬性 | 無（為 `src`） | `readonly attribute SVGAnimatedString href`（`SVGURIReference`：`baseVal` 讀 `href` 回退 `xlink:href`，寫 `baseVal` 寫入 `href`） |
| `document.currentScript` | classic 執行中設為該元素（Shadow DOM 與 module 為 `null`） | 相同（既有 `Option<Element>` 直接支援） |
| CSP / SRI / Sandbox | `script-src-elem`、SRI、`SandboxFlags::SCRIPTS` | 相同 |
| HTML Parser 暫停 | `html5ever` 原生回傳 `TokenizerResult::Script` | `html5ever 0.40.1` 缺 `#118`，由 `SvgScriptIntercept` 補齊 `<svg><script>` 與 `<svg><script/>` 暫停 |
| XML Parser 暫停 | `XmlParser` 於 HTML `</script>`／`<script/>` 暫停 | `XmlParser` 於 SVG `</script>`／`<script/>` 暫停 |
| `cloneNode` 與 Fragment | 複製 `already_started`；fragment 解析設 `already_started = true`（`Range.createContextualFragment` 清除） | 相同（通過 `svg-script-fragment-parsed-not-executed-on-clone.html`） |
| SVG `<use>` shadow tree | N/A | 不複製進 `<use>` shadow tree（既有 `dom::svg_use` 已排除） |

## 零 fork `SvgScriptIntercept` 演算法證明

在 `html5ever 0.40.1` 中，`TreeBuilder::step_foreign` 處理 `EndTag("script")` 時直接執行 `self.open_elems.borrow_mut().truncate(stack_idx)` 並回傳 `ProcessResult::Done`，未回傳 `ProcessResult::Script`。`SvgScriptIntercept` 不修改 `html5ever`，僅對 `name == local_name!("script")` 的 tag token 執行以下判斷：

1. **自閉合 `<script .../>`**：
   - `foreign_start_tag` 呼叫 `sink.create_element`（此時 `Sink` 記下 `last_created_svg_script = Some(handle)`）並以 `PushFlag::NoPush` 插入元素、回傳 `Continue`。
   - 包裝層在 `TreeBuilder::process_token` 回傳 `Continue` 且取出 `last_created_svg_script == Some(handle)` 時，直接回傳 `TokenSinkResult::Script(handle)`。
2. **結束標籤 `</script>`**：
   - `TreeBuilder::trace_handles` 會依序訪問 `doc_handle`、`open_elems`、`active_formatting`、`head_elem`、`form_elem`、`context_elem`。
   - 記下呼叫 `TreeBuilder::process_token(EndTag("script"))` 前後的總訪問次數 $T_{\text{before}}$、$T_{\text{after}}$，以及 SVG `<script>` 集合。
   - 若回傳 `Continue`、$T_{\text{before}} - T_{\text{after}} == 1$，且恰好有一個 SVG `<script>` $S$ 存在於呼叫前而不存在於呼叫後：
     - 因 `step_foreign` 遇 `EndTag` 僅執行 `open_elems.truncate(stack_idx)`（不動 `active_formatting`、`head_elem`、`form_elem`、`context_elem`），總數恰減 1 充要於 `stack_idx == open_elems.len() - 1`，亦即 $S$ 必然是 `open_elems` 堆疊最頂端的 `current node`（HTML §13.2.6.5 條件）。
     - 若為 `<svg><script><g></script>`，`truncate` 會同時彈出 `<g>` 與 `<script>`，使 $T_{\text{before}} - T_{\text{after}} \ge 2$，正確不觸發執行。
     - 若為 HTML `<script>`，`TreeBuilder` 已原生回傳 `TokenSinkResult::Script(html_script)`，包裝層直接透傳。

## W3C DOM Parsing §3.1 XML 序列化重點邊角

1. **命名空間前綴修補與生成序號**：
   - 每個元素開始序列化前複製外層 `NamespacePrefixMap`（`namespace_uri -> Vec<prefix>`）與 `inherited_ns`。
   - 先掃描元素自身 `xmlns`／`xmlns:*` 屬性更新本層對映並記錄 `local_default_namespace`；若某屬性名稱為 `xmlns` 且值等於已繼承預設命名空間，仍需依規範輸出顯式屬性（或保留既有 `xmlns` 屬性不重複輸出）。
   - 元素具命名空間 `ns` 但 `prefix == None` 且 `ns != inherited_ns` 時，補出 `xmlns="{ns}"` 並更新子樹 `inherited_ns`；若元素無命名空間且 `inherited_ns != None`，補出 `xmlns=""` 並清除子樹 `inherited_ns`。
   - 元素具前綴 `p` 且 `p` 未綁定到 `ns`（或綁定到其他 URI）時，若本層尚未宣告 `xmlns:p`，補出 `xmlns:p="{ns}"`；若已衝突則查表取可用前綴或生成 `ns{index}`（`index` 從 1 遞增，跨子樹遞增並避開已存在前綴）。
   - 具命名空間屬性（排除 `xmlns` 命名空間與 `xml` 前綴）若無可用已綁定前綴，產生 `ns{index}` 並於同一開始標籤補 `xmlns:ns{index}="{attr_ns}"`。
2. **空白元素序列化**：
   - 依 DOM Parsing §3.1，在 HTML 命名空間下非 void 元素仍採 `<div/>` 或 `<div></div>`？依 W3C DOM Parsing §3.1 "XML serialization"（與 Chrome／Firefox 實測 `XMLSerializer-serializeToString.html`）：**任意無子節點元素**於 XML 序列化皆為自閉合 `<tag/>`（僅 `HTML` namespace 無子節點時照規範亦為 `<br/>`、`<div/>`，無額外空白）。
3. **`require_well_formed = true` 檢查清單**：
   - `Text`／`Comment`／`ProcessingInstruction`／`Attr` 值含非法 XML 1.0 `Char`（如 `\x00`–`\x08`, `\x0B`, `\x0C`, `\x0E`–`\x1F`, `\u{FFFE}`, `\u{FFFF}`）。
   - `Element` 或 `Attr` 的 `localName` 含 `:` 或不符 XML `Name`（含空字串或開頭不合法）。
   - `Comment` 資料含 `--` 或以 `-` 結尾。
   - `ProcessingInstruction` target 含 `:` 或 ASCII 不分大小寫等於 `"xml"`，或 data 含 `?>`。
   - `CDATASection` 資料含 `]]>`。
   - `DocumentType` name 不合法、`publicId` 含非 `PubidChar`、或 `systemId` 同時含 `"` 與 `'`。
   - `Document` 沒有子元素（無 `documentElement`）。

## 參考資料

- W3C Extensible Markup Language (XML) 1.0 (Fifth Edition)：https://www.w3.org/TR/xml/
- W3C Namespaces in XML 1.0 (Third Edition)：https://www.w3.org/TR/xml-names/
- W3C Associating Style Sheets with XML documents 1.0 (Second Edition)：https://www.w3.org/TR/xml-stylesheet/
- WHATWG HTML Standard §7.5.2 (XML documents)、§13.2.6.5 (Foreign content)、§13.3 (The XML parser)、§4.12.1.1 (Processing model of `script`)
- W3C SVG 2 §15.3 (The `script` element)、`SVGScriptElement` & `SVGURIReference`
- W3C DOM Parsing and Serialization (`DOMParser`, `XMLSerializer`, XML serialization, XML fragment parsing)
- Chromium Blink：`third_party/blink/renderer/core/xml/parser/xml_document_parser.cc`、`third_party/blink/renderer/core/svg/svg_script_element.cc`、`third_party/blink/renderer/core/css/svg.css`、`third_party/blink/renderer/core/dom/processing_instruction.cc`

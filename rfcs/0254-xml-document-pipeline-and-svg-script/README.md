# RFC 0254：XML 文件管線（導覽、`DOMParser`、`XMLSerializer`、XML Fragment）與 SVG `<script>`

- 開始日期：2026-12-20
- 狀態：✅ 已完成：2026-12-20（三階段全數完成於 Linux x86_64，確認決定 `1A`–`6A` 與 `A1`／`B1`／`C1`／`D1`；進度與驗收見 `progress.md`）
- 細節：`details.md`
- 進度和驗收：`progress.md`

## 摘要

補齊 machopo 的完整 **XML 文件管線**與 **SVG `<script>` 執行能力**：於 `crates/html/src/xml.rs` 拆建純 safe Rust 串流式嚴格 **XML 1.0 + Namespaces 1.0 解析器**（取代僅做寬鬆 XML5 修復且無法產生 `CDATASection` 的 `xml5ever`），統一承載 XML 導覽（`application/xhtml+xml`、`image/svg+xml`、`text/xml`、`application/xml` 與 `*+xml`，含 `<?xml-stylesheet?>`）、`DOMParser.parseFromString` 四種 XML MIME 類型（含標準 `<parsererror>`）、`XHR.responseXML`、XML Fragment 解析（`innerHTML`／`outerHTML`／`insertAdjacentHTML`／`Range.createContextualFragment`）與 `SVGImage`；同時依 W3C DOM Parsing 實作完整 **`XMLSerializer.serializeToString()`**（含命名空間前綴修補與 `require_well_formed` 模式），並補齊 **`SVGScriptElement`** 的 IDL 屬性（`type`、`crossOrigin`、`href` `SVGAnimatedString` 含 `xlink:href` 回退）、classic 與 module 腳本執行、HTML 外來內容與 XML parser 暫停（以零 fork `TokenSink` 包裝層繞過 `html5ever` `#118`），以及獨立 `.svg` 文件的根 `<svg>` 視口樣式。整體改動集中在 `site`、`html`、`dom`、`dom_api`、`dom_js`、`style`、`style_resolver`、`layout`、`renderer` 與 `shell` 的測試工具（`automation.rs` MIME 表與 `tests/`），不碰 `viz`、`viz_platform`、`ipc`、`compositor`、`net`、`browser` 或 `shell` 的 Viz／GPU 路徑，與進行中的 GPU process（RFC 0250）100% 零衝突。

## 動機

現況與問題：

- **導覽與 XML 文件類型斷裂**：`ScriptEngine::create_sandboxed_window` 硬編碼 `cx.create_document(true)`，使所有導覽文件皆為 HTML document；`DocumentLoader` 的 `MarkupFilter::new` 對 `application/xhtml+xml` 僅做 CDATA 字串剝離後送給 `html5ever`，對 `image/svg+xml`、`text/xml`、`application/xml` 與 `*+xml` 更直接包進 `<pre>` 當純文字顯示。
- **`xml5ever` 無法滿足瀏覽器嚴格 XML 語意**：現有 `xml5ever = "0.40.0"` 採 XML5 錯誤恢復而非嚴格 XML 1.0 + Namespaces 1.0（不擋未宣告前綴、標籤不配對、重複屬性、非法 XML 字元與未加引號屬性），且 `tree_builder` 固定將 `<![CDATA[...]]>` 攤平為一般 `Text` 節點、對任何命名空間的 `<script>` 皆暫停、不支援保留 `publicId`/`systemId` 的 DOCTYPE 內部一般實體展開與 XHTML 預定義命名實體，也不支援繼承 context 元素 in-scope 命名空間的 XML fragment 解析。先前為 `XHR.responseXML` 不得不在 `crates/html/src/xml.rs` 疊加 `prepare_checked()` 與 `is_well_formed()` 外掛檢查。
- **DOM Parsing API 缺口**：`DOMParser.parseFromString` 對 `"text/xml"`、`"application/xml"`、`"application/xhtml+xml"`、`"image/svg+xml"` 一律丟 `NotSupportedError`；尚未暴露 `XMLSerializer`；XML document 上的 `innerHTML`、`outerHTML`、`insertAdjacentHTML` 與 `Range.createContextualFragment` 皆被 `markup::html_only` 擋下。
- **SVG `<script>` 完全不執行**：`SVGScriptElement` 的 IDL 宣告為空殼（缺 `type`、`crossOrigin`、`href`）；`dom::script`、`html::parser`、`dom_api::script` 與 `dom_api::range` 皆只認 `HTML_NAMESPACE` 的 `<script>`，且上游 `html5ever 0.40.1` 在外來內容中仍掛著 `FIXME(#118)`，遇 `<svg><script>...</script></svg>` 或 `<svg><script/></svg>` 不會回傳 `TokenizerResult::Script`。
- **WPT 影響面巨大**：依據 2026-12-19 全量 WPT 基線，上述缺口同時卡死三個大型 WPT 類別——`svg/`（1,308 支 `.svg` 測試中大量依賴 XML/SVG 文件載入與 `<script>` 執行，目前檔案通過率僅 16.5%）、`domparsing/`（僅 29.3% 檔案／18.0% 子測試通過）與 `css/WOFF2/`（603 支 `.xht` XHTML 測試，檔案通過率僅 0.3%）以及跨 `dom/nodes/`、`html/` 的 `.xhtml`／`.xml`／`.svg` 測試；同時 `dom`（`is_html_document`、`CDATASection`、`ProcessingInstruction`、`XMLDocument`、`SvgAnimatedString`）、`style`（XML 大小寫區分）、`dom_api::encoding`（XML 編碼與 `<?xml ... encoding?>`）與 `dom_api::document`（SVG `<title>`）底座皆已就緒，補上這一層可直接釋放整條平台能力。

目標：

1. 建立純 safe Rust、串流式、嚴格符合 **XML 1.0 (Fifth Edition) + Namespaces in XML 1.0** 的 XML 解析器（`html::xml` 模組），支援 chunked `push`/`resume`、HTML 與 SVG `</script>` 暫停、原生 `CDATASection`、`ProcessingInstruction`、`DocumentType`（含內部子集有界一般實體展開防 Billion Laughs，與 HTML §13.3 9 組 XHTML／MathML Public ID 預定義命名實體）、嚴格命名空間綁定驗證、行／欄錯誤位置回報，以及帶繼承命名空間上下文的 XML Fragment 解析。
2. 統一全站 XML 解析路徑：
   - **導覽**：`text/xml`、`application/xml`、`*+xml`（含 `application/xhtml+xml`、`image/svg+xml`）建立 `is_html_document == false` 的 `Document`（`!(doc instanceof XMLDocument)`，與 HTML §7.5.2 一致），走串流 XML parser，支援頂層 `<?xml-stylesheet type="text/css" href="..."?>` 樣式表載入與阻塞，遇 fatal error 依 Blink 停止於第一個錯誤並注入 `<parsererror>` 區塊。
   - **`DOMParser.parseFromString`**：支援四種 XML MIME 類型，回傳 `Document`（`is_html_document == false`、`contentType` 設為對應型別、`characterSet == "UTF-8"`、`location == null`、`scripts_never_run`），格式錯誤回傳根為 `<parsererror xmlns="http://www.mozilla.org/newlayout/xml/parsererror.xml">` 的文件。
   - **`XHR.responseXML` 與 `SVGImage`**：全面改用新嚴格解析器（`XHR.responseXML` 維持 `XMLDocument` 介面、格式錯誤回傳 `null`；`SVGImage` 格式錯誤視為壞圖對齊 Chrome），並從 `Cargo.toml` 移除 `xml5ever`。
3. 依 W3C DOM Parsing 規範實作完整 **XML 序列化器**與 **`XMLSerializer`**（`serializeToString(root)`，`require_well_formed = false`，並取代 `XHR.send(xmlDoc)` 的精簡版本），同時打通 XML 文件上的 `innerHTML`／`outerHTML` getter（`require_well_formed = true`，違規丟 `InvalidStateError`）與 `innerHTML`／`outerHTML`／`insertAdjacentHTML`／`Range.createContextualFragment` setter（繼承 context 元素 in-scope 命名空間，格式錯誤丟 `SyntaxError`）。
4. 完整實作 **`SVGScriptElement`**（`type`、`crossOrigin`、`href` `SVGAnimatedString` 含 `xlink:href` 回退；classic 與 module 腳本；忽略 `language`；`child_text_content` 含 `CDATASection`；CSP `script-src-elem`、SRI、`SandboxFlags::SCRIPTS`、`document.currentScript`；clone 傳播 `already_started`；動態與 Shadow DOM 插入；HTML 與 XML parser 暫停），並補齊獨立 `.svg` 文件的根 `<svg>` UA 視口樣式（`svg|svg:root`）。
5. 完整涵蓋並收斂 `domparsing/`、`svg/scripted/`、HTML scripting 的 SVG `<script>` 測試，以及具代表性的 `.svg`／`.xhtml`／`.xht`／`.xml` WPT 測試，並補齊 `about:demo` 與情境測試。

**不在範圍內**：

- XSLT（`<?xml-stylesheet type="text/xsl"?>`、`XSLTProcessor`）與外部 DTD 抓取（規範與所有現代瀏覽器對外部 DTD 一律不發網路請求）。
- `xml:base`、`xml:id` 與 `xml:space` 的特殊 DOM／CSS 語意擴充（屬性正常解析與序列化，不新增非標準 `xml:base` URL 改寫）。
- XML 文件專屬的預設樹狀檢視器（Pretty-Print XML Viewer UI）：純 XML 文件（無樣式表且非 XHTML／SVG）照標準 CSS 初始樣式渲染文字節點，不做瀏覽器內建折疊式 XML 樹檢視介面。
- `SVGElement` 其他未實作元素的 `SVGAnimated*`／`SVGStringList`／`viewBox` 等正交 DOM 屬性（本 RFC 僅補齊 `SVGScriptElement` 所需成員，含 `SVGURIReference` 的 `href`）。
- SVG `<script>` 的 `defer`／`async`／`nomodule`／`type="importmap"`／`for`/`event`（依 SVG 2 與 HTML 規範，SVG `<script>` 不支援這些 HTML 專屬屬性）。
- `dom_wasm` WIT 擴充（`XMLSerializer`、`SVGScriptElement` 新成員與 `DOMParser` XML 路徑僅對 JS 暴露）。
- Declarative Shadow DOM（`<template shadowrootmode>` 在 XML parser 中不觸發，符合 HTML 規範）。

要解決的 `docs/limitations.md` 裡的限制（完成後更新或移除）：

- 「Parser 和載入」：移除「XML document 的 `innerHTML`、`outerHTML`、`insertAdjacentHTML`、`Range.createContextualFragment`，和 `DOMParser` 的 XML 類型（`text/xml`、`application/xml`、`application/xhtml+xml`、`image/svg+xml`）丟 `NotSupportedError`…」與 `xml5ever` 寬鬆修復說明，改記剩餘 XML 範圍（無 XSLT、無外部 DTD、無 XML tree viewer）。
- 「Parser 和載入」：移除「XHTML 用 HTML parser：只處理了 CDATA，其他 XML 語法（例如自己關閉的非 void 元素）照 HTML 的規則解析。」
- 「Script」：移除「SVG 的 `<script>` 不執行（它是 `SVGScriptElement`，但只有 HTML 的 `<script>` 會 prepare）：WPT 的 `svg-script-fragment-parsed-not-executed-on-clone.html`。」
- 「Bindings 和 DOM API」：移除「除了 `XMLHttpRequest` 的 `responseXML`（見下方）與 SVG 圖片（script 拿不到）之外，XML document 只能由 script 建立（`createDocument`、`new Document()`）：XML parser 沒有接到導覽和 `DOMParser`，`DOMParser` 只能 parse HTML。」（保留後半句 `baseURI` 不看 `<base>` 的既有說明）。
- 「Bindings 和 DOM API」：移除 `document.title` 條目末句「`.xhtml` 的 WPT（`document.title-02`、`-04`）跑不了：沒有 XML parser。」
- 「Bindings 和 DOM API」：更新 `XMLHttpRequest` 條目中「XML `responseXML` 以 `xml5ever` 搭配單趟 XML 1.0 well-formedness 前檢查解析，且 `send(xmlDoc)` 使用精簡 XML serializer（無完整 namespace prefix fixup，也不暴露 `XMLSerializer`）」為共用嚴格 XML 1.0 解析器與完整 `XMLSerializer`。
- 「Bindings 和 DOM API」：更新 SVG 元素介面條目，記錄 `SVGScriptElement` 支援 `type`、`crossOrigin` 與 `href`（`SVGAnimatedString`）。

## 設計概要

對網頁作者與測試作者而言，完成後可完整使用標準 XML／XHTML／SVG 文件與 DOM Parsing API：

```js
// 1. DOMParser 解析 XML（保留 CDATASection 與命名空間；格式錯誤回傳 <parsererror>）
const parser = new DOMParser();
const doc = parser.parseFromString(
  `<root xmlns="urn:a"><![CDATA[<ok/>]]></root>`,
  "application/xml",
);
doc.documentElement.firstChild.nodeType; // 4 (CDATA_SECTION_NODE)

// 2. XMLSerializer 與 XML innerHTML 往返
const s = new XMLSerializer().serializeToString(doc);
doc.documentElement.innerHTML = `<child/>`; // 繼承 xmlns="urn:a"
```

```xml
<!-- 3. 獨立 .svg 或 .xhtml 文件導覽，搭配 <?xml-stylesheet?> 與 SVG <script> -->
<?xml-stylesheet type="text/css" href="theme.css"?>
<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink">
  <rect id="r" width="100" height="100" fill="red"/>
  <script type="text/javascript"><![CDATA[
    document.getElementById("r").setAttribute("fill", "green");
  ]]></script>
  <script type="module" href="./init.js"/>
</svg>
```

關鍵行為變化：

- **導覽與內容型別**：伺服器回傳 `application/xhtml+xml`、`image/svg+xml`、`text/xml`、`application/xml` 或任意 `*+xml` 時，machopo 建立 XML `Document`（區分大小寫、保留自閉合語法、原生 `CDATASection` 與 `ProcessingInstruction`、`!(document instanceof XMLDocument)`）；若遇格式錯誤，解析器立即停在第一個錯誤處並顯示標準 `<parsererror>` 訊息。獨立 `.svg` 文件自動鋪滿視口。
- **樣式表與腳本**：XML 文件中的頂層 `<?xml-stylesheet type="text/css" href="..."?>` 與 HTML／SVG `<style>`、XHTML `<link rel="stylesheet">` 均正常載入樣式並阻塞後續腳本；XHTML `<script>` 與 SVG `<script>`（包含 HTML 文件內的 `<svg><script>` 與獨立 `.svg` 中的 `<script>`）皆同步暫停 parser 並依序執行 classic 或 ES module。
- **序列化與片段**：`new XMLSerializer().serializeToString(node)` 自動補齊遺失的 `xmlns`／前綴宣告（必要時產生 `ns1`/`ns2`）；XML 文件的 `innerHTML`／`outerHTML` getter 嚴格驗證 XML 1.0 可序列化性（不合法時丟 `InvalidStateError`），setter 與 `insertAdjacentHTML`／`Range.createContextualFragment` 以 context 元素當前 in-scope 命名空間解析並於不合法 XML 時丟 `SyntaxError`。

## 詳細設計

### 1. 嚴格串流 XML 1.0 + Namespaces 1.0 解析器（`html::xml`）

將現有 `crates/html/src/xml.rs` 重構為子模組結構（`html::xml`），全部純 safe Rust（零 `unsafe`、零新 crate），依 XML 1.0 (Fifth Edition) 與 Namespaces in XML 1.0 切分：

- `char_class.rs`：精確實作 XML 1.0 `Char`、`S`、`NameStartChar`、`NameChar`、Namespaces 1.0 `NCName`／`QName`，以及 CRLF／CR → LF 換行正規化（XML 1.0 §2.11）與屬性值空白正規化（§3.3.3）。
- `entities.rs`：
  - 內建 5 個預定義 XML 實體（`amp`/`lt`/`gt`/`quot`/`apos`）與十進位／十六進位字元參考（`&#...;`、`&#x...;`，嚴格驗證產出碼點為合法 XML 1.0 `Char`，拒絕 surrogate 與無效控制字元）。
  - 有界 DOCTYPE 內部子集一般實體展開（`<!ENTITY name "value">`）：沿用並強化 `MAX_DEPTH = 40` 與 `MAX_GROWTH = 1 MiB` 上限；超過上限或偵測遞迴循環直接回報 fatal error（防 Billion Laughs）。
  - 依 HTML §13.3 內建 9 組 XHTML／MathML DOCTYPE Public ID 白名單，僅在文件宣告吻合的 Public ID 時啟用靜態排序表（二元搜尋，零啟動配置）解析標準 HTML 命名實體。
- `namespace.rs`：維護元素堆疊的命名空間作用域表（`prefix -> namespace_uri` 與預設命名空間），嚴格檢查 Namespaces 1.0 全部強制條件：
  - 保留前綴規則：`xml` 僅能綁定 `http://www.w3.org/XML/1998/namespace`、不可綁至其他 URI、其他前綴不可綁定該 URI；`xmlns` 不可宣告為前綴亦不可綁定任何前綴；非預設命名空間宣告不可為空字串（XML 1.0，不支援 NS 1.1 unbinding）。
  - 元素與屬性名稱必為合法 `QName`（至多一個 `:`，前後皆為非空 `NCName`），所有使用到的前綴必須已在 in-scope 宣告；展開後 `(namespace, local_name)` 不可在同一開始標籤重複（即使原始前綴不同，如 `a:x="1" b:x="2"` 當 `a` 與 `b` 指向同一 URI）。
  - 支援以既有的 context 元素祖先鏈初始化 fragment 解析的起始命名空間表（DOM Parsing §3.2.2）。
- `parser.rs`：狀態機式串流 XML Tokenizer + Tree Driver：
  - 公開統一的 `XmlParser<H: ?Sized + ParserHost>`（API 對齊既有 HTML `Parser<H>`：`new`、`with_scripting`、`push`、`resume`、`finish`），以及同步一次性入口：`parse_xml_document_for_dom_parser_in`（回傳文件或帶行／欄／訊息之 `XmlParseError`）、`parse_xml_document_checked_in`（給 `XHR.responseXML`）、`parse_xml_image_document`（給 `SVGImage`）與 `parse_xml_fragment_in`（給 XML `innerHTML`／`outerHTML`／`insertAdjacentHTML`／`Range.createContextualFragment`）。
  - Prolog 與 Misc 驗證：選用 UTF-8 BOM；`<?xml version="1.0" [encoding="..."] [standalone="yes|no"]?>` 僅可位於最開頭且語法嚴格（拒絕版本號以外字串、拒絕後續任何 `<?xml` 大小寫變體 PI）；至多一個 `<!DOCTYPE ...>` 且必在根元素之前（正確擷取 `name`、`publicId`、`systemId` 建立 `DocumentType` 節點）；根元素外僅允許空白、註解、PI 與單一根元素。
  - 節點建構：
    - `<![CDATA[...]]>` 呼叫 `cx.create_cdata_section(document, text)` 建立真正 `CDATASection` 節點（`nodeType == 4`），禁止出現在根元素外；文字節點中出現 `]]>` 報 fatal error。
    - 註解 `<!--...-->` 禁止內含 `--` 或以 `-` 結尾。
    - `<?target data?>` 呼叫 `cx.create_processing_instruction(document, target, data)`；頂層 `<?xml-stylesheet ...?>` 通知 `Sink` 記錄樣式表載入。
    - 開始標籤與結束標籤精確比對原始 QName；遇到 HTML `<script>` 或 SVG `<script>` 關閉（`</script>` 或自閉合 `<script/>`）時，若 `scripting_enabled` 且非 fragment，立即暫停並回傳 `ParserState::Script { element, line }`（其他命名空間如 `<foo:script>` 絕不暫停）。
  - 錯誤回報：遇首個 well-formedness 或 namespace 錯誤即停止推進，回傳 `XmlParseError { line, column, message }`，不再建立後續節點。

### 2. 導覽管線、`DOMParser`、`<?xml-stylesheet?>` 與 `<parsererror>`（`site` / `dom_api` / `renderer`）

- **`crates/site/src/mime.rs`**：新增 `is_xml_mime_type(mime_or_essence: &str) -> bool`（依 MIME Sniffing §4.3 嚴格檢查 `text/xml`、`application/xml` 或合法 `*+xml`），讓 `dom_api::encoding`、`DocumentLoader`、`DOMParser` 與 `renderer` 共用單一來源。
- **導覽建立 XML Document（`dom_api/src/engine.rs`、`dom_js`、`dom_wasm`、`renderer/src/render_thread/documents.rs`）**：
  - `create_sandboxed_window` 新增或帶入 `is_html: bool`（由 commit MIME type 經 `!site::mime::is_xml_mime_type(mime_type)` 決定），呼叫 `cx.create_document(is_html)`；介面維持 `Document`（不設 `XMLDocument`，符合 HTML §7.5.2 與 WPT `Document-constructor-{svg.svg,xml.xml}`）。
  - `DocumentLoader` 改以 `enum DocumentParser { Html(html::Parser<...>), Xml(html::XmlParser<...>) }` 驅動：
    - `MarkupFilter` 移除 `Xhtml` hack，新增 `MarkupFilter::Xml`（原樣轉交解碼後字串，僅於非 XML 且非 HTML 時走 `MarkupFilter::Text` 包進 `<pre>`）。
    - `DocumentLoader` 在 `XmlParser` 回報 `ParserState::Error(err)` 時：立即停止解析，於文件插入標準 `<parsererror xmlns="http://www.mozilla.org/newlayout/xml/parsererror.xml">` 區塊（若尚無根元素則設為根元素，否則比照 Blink `XMLDocumentParser::InsertErrorMessageBlock` 插入於根元素首個子節點並加上基本錯誤樣式），並走完正常收尾（`readyState = "complete"`、`DOMContentLoaded`、`load`）。
    - XML 文件中呼叫 `document.write()`／`writeln()`／`open()` 維持規範的 `InvalidStateError`（既有 `cx.is_html_document(document)` 檢查自動生效）。
- **`DOMParser.parseFromString`（`crates/dom_api/src/attr.rs`）**：
  - 接受 `"text/html"`、`"text/xml"`、`"application/xml"`、`"application/xhtml+xml"`、`"image/svg+xml"`（其餘丟 `TypeError`）。
  - 四種 XML 型別皆透過 `parse_xml_document_for_dom_parser_in` 解析：建立 `is_html_document == false` 的 `Document`（`!(doc instanceof XMLDocument)`）、設 `content_type = type`、`encoding = UTF-8`、`url = active_document.url`、`location = null`、`scripts_never_run = true`；若解析失敗，清空半成品並建立以 `<parsererror xmlns="http://www.mozilla.org/newlayout/xml/parsererror.xml">` 為根元素的錯誤文件（內含行／欄／錯誤描述 `<h3>`/`<div>`）。
- **頂層 `<?xml-stylesheet?>`（`dom` / `dom_api` / `renderer`）**：
  - 於 `crates/dom_api/src/document_loader.rs` 與 `crates/dom/src/style.rs` 解析文件頂層（根元素之前）`ProcessingInstruction` target 為 `"xml-stylesheet"` 的 pseudo-attributes（依 W3C Associating Style Sheets with XML documents 1.0：`href`、`type`、`media`、`title`、`alternate`、`charset`）。
  - 當 `href` 存在、未設 `alternate="yes"`、`type` 為空或 `text/css`（忽略參數）、且 `media` 符合時，發起外部樣式表載入（複用既有 `SheetRequest`／`sheet_fetched`、CORS、CSP `style-src-elem`、Mixed Content 與 render/script 阻塞機制），收齊後掛入文件 active stylesheet 清單（依樹順序與 `<style>`／`<link>` 排序）。
  - 樣式表載入的 `ProcessingInstruction` 可選用與 `<link>` 共用的 `SheetOwner` 紀錄，不膨脹 `Node`（維持 `Node == 56 B`）。

### 3. W3C DOM Parsing XML 序列化器、`XMLSerializer` 與 XML Fragment 操作（`html` / `dom_api` / `dom_js`）

- **`crates/html/src/serialize.rs`（完整 W3C DOM Parsing §3.1 XML 序列化演算法）**：
  - 統一函式 `serialize_xml_node<'gc>(cx: &Cx<'_, 'gc>, node: NodeRef<'gc>, require_well_formed: bool) -> Result<String, XmlSerializeError>` 與 `serialize_xml_children`：
    - 完整維護 `NamespacePrefixMap`（每層作用域複製／還原）與 `generated_namespace_index`（依序產生 `ns1`, `ns2`, ...）。
    - 元素命名空間修補：繼承預設命名空間、處理 `xmlns`／`xmlns:*` 顯式屬性、覆寫不匹配的預設命名空間（含無命名空間元素補 `xmlns=""`）、依前綴反查或生成新前綴並補宣告 `xmlns:nsN="..."`。
    - 屬性命名空間修補：優先使用已綁定前綴、衝突或未綁定時產生 `nsN` 並宣告 `xmlns:nsN`；正確轉義 `&`、`<`、`>`、`"` 與 TAB (`&#9;`)、LF (`&#10;`)、CR (`&#13;`)。
    - `require_well_formed == true`（XML `innerHTML`／`outerHTML` getter）時嚴格檢查：localName 含 `:` 或非法 XML Name、文字／註解／PI 含非法 XML 1.0 字元（如 `\x0C`）、註解含 `--` 或尾 `-`、PI target 含 `:` 或等於 `xml`（不分大小寫）或 data 含 `?>`、CDATASection 含 `]]>`、Document 缺少根元素等，違規回傳 `InvalidStateError`。
    - `require_well_formed == false`（`XMLSerializer.serializeToString`、`XHR.send(xmlDoc)`）時依規範放行並盡力序列化，仍正確跳脫 XML 特殊字元與序列化 `CDATASection`（`<![CDATA[...]]>`）、`ProcessingInstruction`（`<?target data?>`）、`DocumentType`（含 `PUBLIC`/`SYSTEM`）與 `DocumentFragment`。
- **`XMLSerializer` 介面（`dom_api/src/interfaces.rs`、`dom_api/src/markup.rs`、`dom_js`）**：
  - 新增 `interface XMLSerializer`（僅對 JS 暴露，零 `dom_wasm` WIT 擴充）：`constructor()` 與 `DOMString serializeToString(Node root)`。
- **XML Fragment 操作（`dom_api/src/markup.rs`、`dom_api/src/range.rs`）**：
  - `Element.innerHTML` / `ShadowRoot.innerHTML` / `Element.outerHTML` getter：若 `cx.is_html_document(doc)` 走既有 HTML 序列化；否則呼叫 `serialize_xml_children`／`serialize_xml_node`（`require_well_formed = true`，違規回傳 `ApiError::InvalidState`）。
  - `Element.innerHTML` / `ShadowRoot.innerHTML` / `Element.outerHTML` setter、`Element.insertAdjacentHTML`、`Range.createContextualFragment`：若為 XML document，收集 context 元素（對 `outerHTML` 與 `beforebegin`/`afterend` 為父元素，對 `Range` 為起始元素）之祖先鏈 in-scope 命名空間（依 DOM Parsing §3.2.2 映射 `xmlns` 與 `xmlns:*`），呼叫 `html::parser::parse_xml_fragment_in`；若格式不合法直接丟 `ApiError::Syntax`（不改動原樹）；成功則走既有 `[CEReactions]` 插入流程（且所有解析出的 HTML／SVG `<script>` 設 `already_started = true`，但 `Range.createContextualFragment` 依規範清除 `already_started` 使插入後可執行）。

### 4. `SVGScriptElement` 執行、HTML 外來內容暫停與根 `<svg>` 視口（`html` / `dom` / `dom_api` / `style_resolver`）

- **`SVGScriptElement` IDL 與屬性（`dom_api/src/interfaces.rs`、`dom_api/src/svg.rs`）**：
  - 補齊（僅對 JS 暴露）：
    - `attribute DOMString type;`（反映 `type` content attribute）
    - `attribute DOMString? crossOrigin;`（CORS settings attribute reflection，與 `HTMLScriptElement.crossOrigin` 共用輔助函式）
    - `readonly attribute SVGAnimatedString href;`（`SVGURIReference`：複用既有的 `dom::SvgAnimatedString`，擴充 `SvgAnimatedStringAttr` 區分 `Class` 與 `Href`；讀 `baseVal`/`animVal` 時優先讀無命名空間 `href` 屬性，缺省則回退 XLink 命名空間 `xlink:href`；寫 `baseVal` 寫入無命名空間 `href` 屬性，零膨脹 `Node`）
- **統一 Script 元素識別與準備（`dom/src/script.rs`、`dom_api/src/script.rs`、`dom_api/src/range.rs`）**：
  - 抽出 `dom::is_script_element(cx, node)`（HTML `<script>` 或 SVG `<script>`）與 `dom::is_svg_script(cx, node)`，取代散落各處的 `name == QualifiedName::html(local::SCRIPT)` 判斷。
  - `clone_node` 同步為 SVG `<script>` 傳播 `already_started`（通過 WPT `svg-script-fragment-parsed-not-executed-on-clone.html`）。
  - 動態 DOM 插入（含 Shadow Tree 內插入，通過 `svg/scripted/script-runs-in-shadow-tree.html`）與子節點文字變更在 `is_connected`（shadow-including connected）時觸發 SVG `<script>` 的 `prepare_script`。
  - `prepare_script` 對 SVG `<script>` 的規範差異（對照 HTML §4.12.1.1 與 SVG 2 §15.3）：
    - **類型判定**：僅讀 `type` 屬性（完全忽略 `language` 屬性，與 WPT `script-type-and-language-js-svg.svg` 一致）：空或未設 → classic；ASCII 不分大小寫 `"module"` → module；JS MIME type → classic；其他（含 `"importmap"`）→ 不執行直接返回。
    - **忽略 HTML 專屬屬性**：不檢查 `nomodule`、`for`/`event`、`defer`（SVG `<script>` 不支援 defer）。
    - **外部來源 URL**：取無命名空間 `href` 屬性，無則取 XLink 命名空間 `xlink:href`（絕不讀 `src` 屬性！）。存在時依 `base_url` 解析並走與 HTML `<script>` 相同的 fetch、CORS（`crossorigin`）、CSP `script-src-elem`、SRI（若設 `integrity`）與 Mixed Content 檢查；解析失敗派發 `error` 事件。
    - **內嵌腳本文字**：讀取 `child_text_content`（既有實作已涵蓋 `Text` 與 `CDATASection` 子節點）；走 CSP `script-src-elem` inline 檢查與 `SandboxFlags::SCRIPTS` 檢查。
    - **`document.currentScript`**：既有 `document::current_script` 回傳 `Option<Element>`，classic SVG `<script>` 執行期間直接設為該 `SVGScriptElement`（module 腳本為 `null`；Shadow DOM 內依規範為 `null`）。
- **HTML 文件內 `<svg><script>` 暫停（`crates/html/src/parser.rs`，零 fork `html5ever`）**：
  - 在 `html::Parser<H>` 中以零熱路徑開銷的 `SvgScriptIntercept<H>` 包裝 `html5ever::tree_builder::TreeBuilder` 實作 `TokenSink`：
    - `Sink::create_element` 同步將 SVG `<script>` 標記 `ScriptFlags`、`parser_load_line`、`text_parser_line` 與 `script_line`。
    - 僅當 token 為 `<script>` 開始或結束標籤時檢查：
      1. 自閉合 `<script .../>`：若該 token 剛建立 SVG `<script>` 且回傳 `Continue`，轉回 `TokenSinkResult::Script(svg_script)`。
      2. 結束標籤 `</script>`：於轉交 `TreeBuilder::process_token` 前後以 `TreeBuilder::trace_handles` 比對已追蹤 handle 數與 SVG `<script>` 存在性；若恰減少 1 個且該 SVG `<script>` 移出堆疊（保證它正是 `open_elems.last()`，正確排除 `<svg><script><g></script>` 巢狀未關閉情形），轉回 `TokenSinkResult::Script(svg_script)`。
    - 非 `<script>` token（99.99% 路徑）僅做一次 atom 比對即零成本透傳。
- **獨立 `.svg` 根視口樣式（`crates/style_resolver/resources/html.css`）**：
  - 對齊 Blink `svg.css` 補上 `svg|svg:root { width: 100%; height: 100%; }`（並確認根 `<svg>` 在 `crates/layout` 的 replaced box 排版下正確承接 viewport 尺寸，同時允許 `<svg width="..." height="...">` presentation attributes 與作者 CSS 覆蓋）。

### 測試

- **單元與整合測試**：
  - `crates/site`：`is_xml_mime_type` 邊界案例（含大小寫、參數、非法 token、`+xml` 變體）。
  - `crates/html`：嚴格 XML 1.0 + Namespaces 1.0 解析器完整測試矩陣（prolog、`<?xml?>` 位置與語法、BOM、CRLF 正規化、`CDATASection`、`ProcessingInstruction`、`DocumentType` `publicId`/`systemId`、內部一般實體與 Billion Laughs 深度／膨脹上限、9 組 XHTML Public ID 預定義實體、全部 NS 1.0 違規案例、chunked 邊界切斷測試、HTML／SVG `</script>` 與 `<script/>` 暫停、fragment 命名空間繼承）；W3C DOM Parsing XML 序列化器完整測試（前綴修補、`ns1`/`ns2` 生成、`require_well_formed` 全部錯誤碼）；`SvgScriptIntercept` 針對 HTML 中 `<svg><script>`、`<svg><script/>`、`<svg><script><g></script>`、`<template><svg><script>` 之精準回歸測試。
  - `crates/dom_api` / `crates/dom_js`：`DOMParser` 四種 XML 型別與 `<parsererror>`、`XMLSerializer`、XML `innerHTML`／`outerHTML`／`insertAdjacentHTML`／`Range.createContextualFragment`、`<?xml-stylesheet?>` 載入與阻塞、`SVGScriptElement`（`href`/`xlink:href`/`type`/`crossOrigin`、classic + module、CSP、`currentScript`、clone、Shadow DOM）。
  - `crates/renderer` / `crates/shell`：端對端導覽 `.xhtml`、`.svg`、`.xml`（含 `<?xml-stylesheet?>` 與 fatal `<parsererror>`）；更新 `crates/shell/tests/it/images.rs` 確認畸形 SVG 圖片依 Chrome 視為壞圖。
- **WPT 納管與驗證**：
  - `domparsing/`（`DOMParser-parseFromString-xml*.html`、`DOMParser-xml-character-entities.html`、`XMLSerializer-serializeToString.html`、`innerhtml-*.xhtml`、`outerhtml-*.xhtml`、`insert-adjacent.html`、`createContextualFragment-xhtml.xhtml` 等）。
  - `svg/scripted/` 與 `html/semantics/scripting-1/the-script-element/{script-type-and-language-js-svg.svg, svg-script-fragment-parsed-not-executed-on-clone.html}`。
  - 既有目錄中因缺乏 XML parser 而失敗或被排除的 `.xhtml`／`.svg`／`.xml` 測試（如 `dom/nodes/Document-constructor-{svg.svg,xml.xml}`、`html/dom/documents/dom-tree-accessors/document.title-02.xhtml`、`-04.xhtml`、`css/WOFF2/` 抽樣或整批檢視、`svg/painting/parsing/*.svg`、`svg/geometry/parsing/*.svg`）。
- **Mutation Test、Demo 與情境**：
  - 每一階段對新增／修改的關鍵邏輯執行 mutation test（目標 100% 抓到）。
  - 於 `about:demo` 補上 XML／SVG `<script>` 區塊，並新增對應 `tests/scenarios/` 情境測試。
- **審查確認項目**：
  - 確認 `Node == 56 B`、`ComputedStyle <= 176 B`、零 `unsafe`、零新外部 crate、零 `dom_wasm` WIT 擴充、`sanity.py` 全項通過。

### 分階段

- **第 1 階段：嚴格串流 XML 1.0 + Namespaces 1.0 解析器與全站解析統一（`site` / `html` / `dom_api` / `renderer`）**
  - 新增 `site::mime::is_xml_mime_type`。
  - 將 `crates/html/src/xml.rs` 擴充重構為串流式嚴格 XML 1.0 + Namespaces 1.0 解析器（含 `CDATASection`、`DocumentType`、有界內部實體、9 組 XHTML Public ID 預定義實體、行／欄錯誤、fragment 上下文命名空間與 `</script>` 暫停）。
  - 統一遷移 `XHR.responseXML` 與 `SVGImage` 至新解析器，移除 `xml5ever` 依賴與舊有 `prepare_checked`/`is_well_formed`。
  - 接通 `DOMParser.parseFromString` 四種 XML MIME 類型與 `<parsererror>`。
  - 完成單元／整合測試、mutation test 與 `domparsing/DOMParser-*` WPT 驗證。
- **第 2 階段：XML 導覽管線、`<?xml-stylesheet?>`、完整 `XMLSerializer` 與 XML Fragment API（`html` / `dom` / `dom_api` / `dom_js` / `renderer`）**
  - 導覽路徑為 XML MIME 建立 `is_html_document == false` 的 `Document`，`DocumentLoader` 切換至串流 `XmlParser`（移除 `MarkupFilter::Xhtml` hack，修正 `image/svg+xml`／`application/xml` 不再包進 `<pre>`），支援導覽 fatal error `<parsererror>` 區塊與頂層 `<?xml-stylesheet type="text/css"?>` 載入阻塞。
  - 於 `crates/html/src/serialize.rs` 實作完整 W3C DOM Parsing XML 序列化演算法，暴露 JS `XMLSerializer` 並統一 `XHR.send(xmlDoc)`。
  - 打通 XML 文件的 `innerHTML`／`outerHTML`（getter 嚴格模式 `InvalidStateError`、setter `SyntaxError`）、`insertAdjacentHTML` 與 `Range.createContextualFragment`。
  - 完成單元／整合測試、mutation test 與 `domparsing/`、`dom/nodes/Document-constructor-*`、`document.title-02/04.xhtml` 等 WPT 驗證。
- **第 3 階段：`SVGScriptElement`、HTML 外來內容 `<script>` 暫停、根 `<svg>` 視口與 WPT／收尾（`html` / `dom` / `dom_api` / `dom_js` / `style_resolver` / `docs`）**
  - 補齊 `SVGScriptElement` IDL（`type`、`crossOrigin`、`href` `SVGAnimatedString` 含 `xlink:href` 回退）與完整執行路徑（classic + module、CSP、`currentScript`、clone、動態與 Shadow DOM）。
  - 於 `crates/html/src/parser.rs` 實作 `SvgScriptIntercept` 讓 HTML 文件內 `<svg><script>` 與 `<svg><script/>` 同步暫停 parser。
  - 於 `crates/style_resolver/resources/html.css` 補上 `svg|svg:root` 視口規則並確認獨立 `.svg` 文件排版渲染。
  - 跑並收斂 `svg/scripted/`、`svg/`、HTML SVG script 與 `css/WOFF2/` 相關 WPT 預期檔；補齊 `about:demo` 與情境測試；更新 `docs/limitations.md` 與相關 crate `README.md`，跑全量 `cargo test --workspace`、`cargo fmt --check`、`cargo clippy`、`scripts/sanity.py` 與 mutation test。

## 缺點

- **自維 XML 1.0 + Namespaces 1.0 解析器**：相較直接引入現成 crate，需要自己維護約 1,200–1,800 行狀態機與字元類實作；但 XML 1.0 + NS 1.0 語法極度穩定（自 2008 年 Fifth Edition 後未再變動），實作邊界清晰，且同時消除了 `xml5ever` 依賴與既有 500+ 行外掛修復碼。
- **`SvgScriptIntercept` 依賴 `html5ever::TreeBuilder::trace_handles` 的公開遍歷語意**：若未來升級 `html5ever` 且上游修復 `#118`（原生回傳 `TokenizerResult::Script`）或調整 `trace_handles` 細節，需對應移除或調整包裝層（我們可透過單元測試立即偵測，且上游修好後反而可直接刪掉包裝層）。
- **畸形 SVG 圖片行為變更**：既有 `crates/shell/tests/it/images.rs` 的 `malformed_svg_images_still_load` 測試是為 `xml5ever` 寬鬆恢復而寫，切至嚴格 XML 1.0 後畸形 SVG 圖片將比照 Chrome 視為壞圖，需同步更新該測試與文件。
- **XHTML 預定義實體表體積**：內嵌標準 HTML 命名實體排序表會增加約 30–40 KiB 只讀常數段（`.rodata`），對瀏覽器執行檔體積影響微乎其微（< 0.1%），無執行期堆積配置。

## 理由和其他做法

- **為什麼自建純 safe Rust 串流 XML 1.0 解析器，而非繼續包 `xml5ever` 或引入 `quick-xml` / `libxml2`**：
  - `xml5ever` 的設計目標是寬鬆修復 XML5，結構上缺乏 `CDATASection`、`publicId`/`systemId` 與嚴格 NS 1.0 驗證，繼續在其上打補丁會讓雙重解析邏輯越來越脆弱且永遠無法正確支援串流中斷與錯誤行欄。
  - `quick-xml` 偏向資料反序列化而非瀏覽器 DOM 樹建構（欠缺嚴格 XML 1.0 全部 well-formedness 規則、完整 DOCTYPE 內部實體展開、HTML §13.3 XHTML 實體與 `</script>` 暫停語意）；`roxmltree` 不支援串流與建立外部 GC DOM；`libxml2` 需引入大型 C 相依與大量 `unsafe` FFI，違反 machopo「`unsafe` 僅限 `bindings` 與 `ipc`」與純 Rust 安全架構原則。
- **為什麼不用 fork `html5ever` 來修 `#118`**：
  - 目前 `html5ever` 直接取自 crates.io 而非 fork；透過公開的 `TokenSink` 包裝層僅需約 50 行安全程式碼即可零熱路徑開銷地解決 HTML 外來內容 `<svg><script>` 暫停，完全避免維護額外第三方 fork 的長期成本。
- 完整逐項比較見 `details.md`。

## 先例

- **Chromium / Blink**：
  - XML 解析：`blink/renderer/core/xml/parser/xml_document_parser.cc` 封裝 `libxml2`（串流 chunked、第一個 fatal error 即停並呼叫 `InsertErrorMessageBlock` 插入 `<parsererror xmlns="http://www.mozilla.org/newlayout/xml/parsererror.xml">`、為 9 組 XHTML／MathML Public ID 提供 HTML 命名實體、SVG 圖片 `SVGImage` 同走嚴格 `XMLDocumentParser`）。machopo 照做全部語意與錯誤模型，僅將底層實作改為純 safe Rust。
  - `<?xml-stylesheet?>`：Blink 由 `ProcessingInstruction::CheckStyleSheet` 觸發 `StyleEngine` 載入並計入 pending stylesheet 阻塞腳本與渲染。machopo 照做。
  - XML 序列化：`blink/renderer/core/editing/serializers/markup_accumulator.cc` 與 `XMLSerializer` 實作 W3C DOM Parsing 前綴修補與 `ns1`/`ns2` 生成。machopo 照做。
  - SVG `<script>`：Blink 的 `SVGScriptElement` 與 `HTMLScriptElement` 共用 `ScriptLoader`，差別僅在 URL 屬性（`href`／`xlink:href`）、忽略 `language`/`defer`/`nomodule`/`importmap`；根 `<svg>` 在 `svg.css` 設定 `svg:root { width: 100%; height: 100%; }`。machopo 照做。
- **Firefox / Gecko**：
  - 使用 `Expat` 嚴格 XML 1.0 解析器，`<parsererror>` 命名空間即源自 Gecko 的 `http://www.mozilla.org/newlayout/xml/parsererror.xml`（現已被 WHATWG HTML／DOM Parsing 與所有瀏覽器採納）；同樣對畸形 SVG 圖片回報壞圖。
- **WebKit / Safari**：
  - 同使用 `libxml2` 搭配 `<parsererror>` 與 `SVGScriptElement` 共用 `ScriptElement` 管線。

## 已決定的事項

2026-12-20：

1. **嚴格串流 XML 1.0 + Namespaces 1.0 解析器路線（選 1A）**：將 `crates/html/src/xml.rs` 重構為純 safe Rust 串流式嚴格 XML 1.0 + Namespaces 1.0 解析器（`html::xml`，零新外部 crate、零 `unsafe`），統一承載 XML 導覽、`DOMParser`、`XHR.responseXML`、XML Fragment 與 `SVGImage`，並從 `Cargo.toml` 移除 `xml5ever`。不選繼續在 `xml5ever` 上疊補丁（1B，XML5 錯誤恢復且無 `CDATASection`／fragment 命名空間）或引入 `quick-xml`／C `libxml2`（1C，前者仍缺嚴格規則與暫停、後者違反 `unsafe` 邊界與增加 C 建置成本）。
2. **`<parsererror>`、XHTML 預定義實體與 `SVGImage` 統一（選 2A）**：依 HTML §13.3 僅對標準 9 組 XHTML／MathML DOCTYPE Public ID 展開 HTML 命名實體（靜態排序表二元搜尋，零新 crate）；`DOMParser` 與導覽遇 fatal error 統一輸出標準 `<parsererror xmlns="http://www.mozilla.org/newlayout/xml/parsererror.xml">`；`SVGImage` 一併切換至新嚴格解析器（畸形 SVG 圖片比照 Chrome 視為壞圖）並徹底移除 `xml5ever`。不選保留雙解析器或略過 XHTML 實體（2B）。
3. **導覽 XML 文件介面與 `<?xml-stylesheet?>`（選 3A）**：所有 XML MIME（`text/xml`、`application/xml`、`*+xml`）導覽建立 `is_html_document == false` 且介面為 `Document`（`!(doc instanceof XMLDocument)`，與 HTML §7.5.2 一致；`DOMImplementation.createDocument()` 與 `XHR.responseXML` 維持 `XMLDocument`）；同時支援頂層 `<?xml-stylesheet type="text/css" href="..."?>` 透過既有 stylesheet 管線載入與阻塞。不選延後 `<?xml-stylesheet?>`（3B）。
4. **`XMLSerializer` 與 XML Fragment 操作（選 4A）**：實作完整 W3C DOM Parsing §3.1 XML 序列化演算法（含命名空間前綴修補、`ns1`/`ns2` 生成與 `require_well_formed`），一次打通 `XMLSerializer.serializeToString()`、`XHR.send(xmlDoc)`、XML `innerHTML`/`outerHTML`（getter 嚴格模式丟 `InvalidStateError`、setter 繼承命名空間且格式錯誤丟 `SyntaxError`）、`insertAdjacentHTML` 與 `Range.createContextualFragment`。不選延後 XML Fragment 操作（4B）。
5. **`SVGScriptElement`、HTML 外來 `<script>` 暫停與根 `<svg>` 視口（選 5A）**：完整實作 `SVGScriptElement`（`type`、`crossOrigin`、`href` `SVGAnimatedString` 含 `xlink:href` 回退；classic + module；忽略 `language`；CSP／SRI／`currentScript`／clone／動態與 Shadow DOM）；以零 fork `SvgScriptIntercept` `TokenSink` 包裝層修補 `html5ever` `#118` 使 HTML 文件內 `<svg><script>` 與 `<svg><script/>` 同步暫停 parser；於 `html.css` 補上 `svg|svg:root { width: 100%; height: 100%; }` 讓獨立 `.svg` 文件全視口渲染。不選僅支援 XML classic SVG `<script>` 或額外 fork `html5ever`（5B）。
6. **引擎與行程邊界（選 6A）**：新增 WebIDL（`XMLSerializer`、`SVGScriptElement` 成員與 `DOMParser` XML 路徑）僅對 JS 暴露、零擴充 `dom_wasm` WIT；全程純 safe Rust、零新外部 crate、零 `unsafe`、零跨行程 IPC 變更，與進行中的 RFC 0250 100% 零衝突。不選同步擴充 `dom_wasm` WIT（6B）。
7. **`ProcessingInstruction` 的 `LinkStyle` 與 `StyleSheet.ownerNode` 型別（選 A1）**：將 `StyleSheet.ownerNode` 放寬為 `Option<Node>`（與 Blink `StyleSheet::ownerNode()` 一致），並為 `ProcessingInstruction` 加上 CSSOM `LinkStyle` 的 `readonly attribute sheet: Option<CSSStyleSheet>`，直接複用既有 `css_style_sheet::sheet` 與 `DocumentData::pi_sheets`。不選略過 `ProcessingInstruction.sheet`（A2）。
8. **HTML 內嵌 `<svg><script>` 修復 `html5ever #118`（選 B1）**：於 `crates/html/src/parser.rs` 以零 fork 的 `SvgScriptIntercept<H>` 包住 `TreeBuilder` 實作 `TokenSink`（非 `script` token 僅一次 atom 比對；自閉 `<svg><script/>` 透過 `Sink::create_element` 捕獲；`</script>` 透過 `TreeBuilder::trace_handles` 前後差值精準判斷是否為頂層單一 SVG `<script>` 彈出，正確排除錯誤嵌套）。不選將 `html5ever` 加入 `third_party.toml` fork（B2）。
9. **`SVGScriptElement.href` 的 `[SameObject]` 存放與套用範圍（選 C1）**：在 `ElementData` 新增 `svg_href: Member<SvgAnimatedString>`（同既有 `svg_class_name` 模式，`Node` 維持 56 B，滿足 `[SameObject]` 並可供未來 `SVGURIReference` 元素複用），本次僅在 `SVGScriptElement` 掛載 `type`、`crossOrigin`、`href`（讀優先無命名空間 `href`、fallback `xlink:href`，寫 `baseVal` 設無命名空間 `href`）。不選在本次 RFC 順手擴充其他 SVG 元素的 `SVGURIReference`（C2）。
10. **`about:demo` 展示與 WPT `include.txt` 擴大範圍（選 D1）**：於 `resources/demo.html` 增補 XML／`DOMParser`／`XMLSerializer`／SVG `<script>` 互動區塊並新增對應 `tests/scenarios/` 情境測試；WPT 清除 `domparsing/` 與 `svg-script` 過期 `.ini`，並將本次新轉綠的核心獨立 XML／SVG 測試加入 `tests/wpt/include.txt`，不於本次批次納入無關的大量 `svg/` 既有缺口目錄（D2）。

## 待決定

無（核心設計 1A–6A 與第 2／3 階段細部決定 A1／B1／C1／D1 已全數確認並落地完成；另依實測補齊 JS-only `Document.rootElement`［WPT `DOMParser`/`XHR` scripting-disabled 與 `svg/idlharness` 所需］及 `layout::replaced_taffy_style` 對 `BoxRole::RootElement` 保留 `height: 100%` 讓獨立 `<svg>` 正確撐滿視口高度）。

## 之後的可能

- `SVGElement` 其他高頻 `SVGAnimated*`／`SVGStringList`／`viewBox`／`SVGLength` 等 SVG DOM 屬性補齊（可直接疊加在本 RFC 打通的 `.svg` 文件執行管線上，大幅推進 `svg/` 剩餘測試）。
- 純 XML 文件無樣式表時的內建 Pretty-Print XML 樹狀檢視器。
- `DOMParser`／XML parser 的 `XSLTProcessor` 或 `xml:base`（若未來有實務或相容需求）。
- `svg/struct/`、`<foreignObject>` 與 SVG 濾鏡（`<filter>`）等獨立 SVG 渲染能力補完。

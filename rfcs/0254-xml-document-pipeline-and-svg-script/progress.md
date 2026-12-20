# RFC 0254 的進度和驗收：XML 文件管線（導覽、`DOMParser`、`XMLSerializer`、XML Fragment）與 SVG `<script>`

## 目前進度

- 2026-12-20：確認設計決定 `1A`–`6A`，提交 RFC 0254 至 `main`，準備於 branch `0254` 開始第 1 階段。

## 階段清單

- [ ] **第 1 階段**：`site::mime::is_xml_mime_type`、純 safe Rust 嚴格串流 XML 1.0 + Namespaces 1.0 解析器（`html::xml`）、統一遷移 `XHR.responseXML` 與 `SVGImage` 並移除 `xml5ever`、`DOMParser.parseFromString` 四種 XML 型別與 `<parsererror>`
- [ ] **第 2 階段**：XML 導覽管線（`is_html_document == false`、串流 `XmlParser`、導覽 `<parsererror>`、頂層 `<?xml-stylesheet type="text/css"?>`）、完整 W3C DOM Parsing XML 序列化器與 JS `XMLSerializer`、XML `innerHTML`/`outerHTML`/`insertAdjacentHTML`/`Range.createContextualFragment`
- [ ] **第 3 階段**：`SVGScriptElement` IDL 與 classic／module 執行、`SvgScriptIntercept`（零 fork 修補 HTML 內 `<svg><script>` 暫停）、根 `<svg>` 視口樣式、WPT 收斂、demo／情境與文件更新

## 做過的檢查

（待各階段完成後填入測試、WPT、mutation test 與 sanity 紀錄。）

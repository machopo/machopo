# RFC 0254 的進度和驗收：XML 文件管線（導覽、`DOMParser`、`XMLSerializer`、XML Fragment）與 SVG `<script>`

## 目前進度

- 2026-12-20（Linux x86_64）：確認核心設計決定 `1A`–`6A` 與第 2／3 階段細部決定 `A1`／`B1`／`C1`／`D1`，三階段實作、36/36 mutation tests、WPT 收斂、demo／情境測試與文件更新全數完成於 branch `0254`。

## 階段清單

- [x] **第 1 階段**：`site::mime::is_xml_mime_type`、純 safe Rust 嚴格串流 XML 1.0 + Namespaces 1.0 解析器（`crates/html/src/xml/`）、統一遷移 `XHR.responseXML` 與 `SVGImage` 並移除 `xml5ever`、`DOMParser.parseFromString` 四種 XML 型別與 `<parsererror>`
- [x] **第 2 階段**：XML 導覽管線（`is_html_document == false`、`DocumentParser::Xml`、`MarkupFilter::Xml`、導覽 `<parsererror>`、頂層 `<?xml-stylesheet type="text/css"?>`、`ProcessingInstruction.sheet` 與 `StyleSheet.ownerNode: Option<Node>`）、完整 W3C DOM Parsing §3.1 XML 序列化器與 JS-only `XMLSerializer`、XML `innerHTML`/`outerHTML`/`insertAdjacentHTML`/`Range.createContextualFragment`
- [x] **第 3 階段**：JS-only `SVGScriptElement` IDL（`type`、`crossOrigin`、`[SameObject] href` 搭 `xlink:href` 回退）與 `Document.rootElement`、SVG `<script>` classic／module 執行、`SvgScriptIntercept`（零 fork 修補 `html5ever #118`）、`svg|svg:root` 與 `layout::replaced_taffy_style` `BoxRole::RootElement` 視口高度、WPT 收斂與納管、`about:demo` `#xml-svg-script-demo`、`tests/scenarios/xml-and-svg-script.txt` 與文件更新

## 驗收與檢查

| 檢查項目 | 結果 | 備註 |
| --- | --- | --- |
| 單元／整合測試（`cargo test --workspace`） | 通過 | 涵蓋 `site::mime`、`html::xml`（13/13）、`html::parser::svg_script_intercept_*`、`style::svg::root_svg_fills_viewport_*`、`layout::svg::standalone_root_svg_fills_viewport_height`、`dom_js::xml_pipeline`（6/6）、`shell::images::malformed_svg_images_fail_to_load` 與全 workspace 既有測試 |
| 格式與靜態檢查 | 通過 | `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` |
| Sanity 檢查（`scripts/sanity.py`） | 全數通過 | `deps`、`spans`、`boundary`、`tla`、`unsafe`、`tests`、`numerics`、`docs`（零新增 `unsafe`、零新外部 crate［淨減 `xml5ever`］、`Node == 56 B`、`dom_wasm` WIT 零擴張） |
| 情境測試（`scripts/test.py scenarios xml-and-svg-script`） | 通過（1/1） | 驗證 `about:demo` `#xml-svg-script-demo`、獨立 `application/xhtml+xml` + prolog `<?xml-stylesheet?>`、獨立 `image/svg+xml` inline/external SVG `<script>` 與視口填滿 |
| Mutation tests（三階段合計） | **36/36 killed（100%）** | 第 1 階段 12/12（11 caught + 1 timeout 捕獲 Billion Laughs 膨脹上限拆除）；第 2 階段 12/12 caught；第 3 階段 12/12 caught |
| WPT 收斂與新增納管 | **21,018 checks / 660 tests，0 unexpected** | `domparsing/` 591/595 subtests 通過（與 Chrome 100% 持平）；刪除 89 份全過 `.ini`（含重啟原停用之 `Document-createProcessingInstruction-xhtml.xhtml` 與 `Node-isEqualNode-xhtml.xhtml`）；縮減 12 份 `.ini`（`XMLSerializer-serializeToString.html` 31/33、`svg/idlharness.window.js` +7、`css/cssom/idlharness.html` +2）；記錄 21 份因 `&gt;` 正確解碼揭露既有 inline-split 排版差異的 `css/CSS2/normal-flow/block-in-inline-insert-*.xht` `.ini`；`tests/wpt/include.txt` 新納管 18 份全過 XML／SVG WPT（`svg/scripted/` 3 檔、`the-script-element/` 7 檔、`document.title-{02,04}.xhtml`、`document.getElementsByName/*-xhtml.xhtml` 6 檔） |
| GC `matrix` / `fuzz` | 待 merge 後由 `nightly.yml` 驗證 | `dom` 新增 `XmlSerializer` GC 物件並擴充 `ElementData::svg_href`／`DocumentData::pi_sheets`（`Node` 維持 56 B） |

## 平台與注意事項

- 本次實作與全部自動測試、WPT、情境測試及突變測試皆於 **Linux x86_64** 執行通過；未於 macOS 真視窗手動驗證。
- 未碰觸 `viz`、`viz_platform`、`ipc`、`compositor`、`net`、`browser` 或 `shell` 的 Viz／GPU 路徑，與 RFC 0250 完全零衝突。

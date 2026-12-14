# RFC 0213 的進度：`HTMLElement.innerText`／`outerText`、`navigator.sendBeacon()` 與 HTML §8.9.1.5 `navigator.plugins`／`mimeTypes`／`pdfViewerEnabled`

- 開始日期：2026-12-14
- 完成日期：2026-12-14（Windows 11 x86_64）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：HTML §8.9.1.5 `NavigatorPlugins`（`navigator.plugins`、`navigator.mimeTypes`、`navigator.pdfViewerEnabled`、`navigator.javaEnabled()` 與 `PluginArray`／`MimeTypeArray`／`Plugin`／`MimeType`） | 完成 | 2026-12-14 |
| 第 2 階段：W3C `navigator.sendBeacon(url, data?)` 與共用的 64 KiB `ExecutionContext` keepalive 配額 | 完成 | 2026-12-14 |
| 第 3 階段：HTML §3.2.6.1 `HTMLElement.innerText`／`outerText`、`about:demo` 與情境、全套驗證與文件收尾 | 完成 | 2026-12-14 |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| `NavigatorPlugins` 與四個集合／項目介面 | `navigator.pdfViewerEnabled === true`、`navigator.javaEnabled() === false`、`PluginArray`（5 筆標準 PDF viewer `Plugin`、`refresh()` no-op）、`MimeTypeArray`（2 筆標準 PDF `MimeType`、`enabledPlugin === plugins[0]`）、`Plugin` 與 `navigator.mimeTypes` 共用同一批 `MimeType` 實例、`[SameObject]` 與 `--expose-gc` 強制 GC 存活、indexed／named 存取與越界處理、`@@iterator`（無 `entries`/`keys`/`values`/`forEach`）、`[LegacyUnenumerableNamedProperties]`、不可建構、跨 realm `iframe.contentWindow` 獨立實例與 prototype、Worker（Dedicated／Shared）不暴露，以及 `dom_api` 介面表與 `dom_wasm` WIT 零擴張 | `cargo test -p dom -p dom_api -p dom_wasm`、`cargo test -p dom_js --test it navigator_plugins::`（3/3） |
| `navigator.sendBeacon()` 與共用 64 KiB keepalive 配額 | Window 專屬暴露（Dedicated／Shared Worker 不暴露）、`Navigator.prototype.sendBeacon.length === 1`、UTF-8 強制 URL 解析（含 EUC-KR 文件編碼）、`http:`/`https:` scheme 檢查與 `ReadableStream` 丟 `TypeError`、已捨棄 iframe 回傳 `false`、6 種 `BodyInit`（空／`null`／字串／`ArrayBuffer`／`ArrayBufferView`／`Blob`／`FormData`／`URLSearchParams`）之 `Content-Type` 與 CORS safelisted（`no-cors`）vs 非 safelisted（`cors` preflight＋`credentials: include`）、`sendBeacon()` 與 `fetch(..., { keepalive: true })` 共用 per-`ExecutionContext` 64 KiB（`65_536` bytes）配額（滿額時 0-byte 放行、1-byte 拒絕、串流 `fetch()` 持續佔用至 `ResourceComplete`／取消、abort／inline／error 立即釋放、跨 iframe 獨立配額）、非串流 beacon 載入與 DevTools `"Ping"` 資源類型，以及 `iframe.remove()` 跨 307 redirect 保活送達 | `cargo test -p dom_js --test it send_beacon::`（4/4）、`cargo test -p renderer --lib`（含 `beacon_fetch_resource_request_disables_streaming` 與 `ping_resource_kind_reports_ping_type`）、`cargo test -p shell --test it fetch::send_beacon_all_body_types_and_iframe_removal_with_redirect`（1/1） |
| `HTMLElement.innerText` 與 `outerText` | `BoxTree::rendered_text` 空白摺疊（`normal`/`nowrap`/`pre`/`pre-wrap`/`pre-line`）、`text-transform`、`display: none`／`contents`、`visibility: hidden`／`collapse`、排除 generated content（`::before`/`::after`/`::marker`）、區塊／`<p>`／`<br>`／`<hr>`／float／abspos／flex／grid、表格 `\t`/`\n`／caption／`inline-table`／DOM 列序、`<select size=1/2>`／`<optgroup>`／`<option>`（含內部 block 子節點與未進 box `<option>` 共用 `collapsed_visible_text`）、non-traversing replaced 媒體／表單元素、`<svg><text>`／`<defs>`／`<stop>`、Shadow DOM 邊界與動態更新；`dom_api` 僅對 `HTMLElement` 暴露（`<svg>`／`<math>` 為 `undefined`、`dom_wasm` WIT 零擴張）、未連線／未渲染回退 `textContent`、`[LegacyNullToEmptyString]`、`rendered_text_fragment` 換行轉 `<br>`、`outerText` 無父節點拋 `NoModificationAllowedError` 與邊界相鄰文字 `replace_data` 合併（觸發 `MutationObserver` `characterData` 紀錄），以及 `[CEReactions]` | `cargo test -p layout --test it inner_text::`（6/6）、`cargo test -p dom_api --lib inner_text::`（2/2）、`cargo test -p dom_js --test it inner_text::`（4/4） |
| `about:demo` 與情境測試 | `resources/demo.html` 新增 `#inner-text-beacon-plugins-demo` 互動示範區塊；`tests/scenarios/inner-text-beacon-plugins.txt` 與 `tests/scenarios/pages/inner-text-beacon-plugins.html` 端對端驗證 `about:demo` 展示與 loopback HTTP `sendBeacon()`、64 KiB keepalive 配額、`innerText`/`outerText` 及 `NavigatorPlugins` | `python scripts/test.py scenarios inner-text-beacon-plugins`（1 runs, 0 failed） |
| 上游 WPT 與既有 `.ini` 收斂 | 納管 `beacon/` 全目錄（依決定排除需 Resource Timing 之 `beacon/headers/header-content-type-and-body.html`）與 `html/dom/elements/the-innertext-and-outertext-properties/` 全目錄（僅 `getter.html` 5 項正交未實作項目記 `.ini`）；合計刪除 14 份已全數轉綠之既有 `.ini`（第 1 階段 `plugins-and-mimetypes.html.ini`、第 2 階段 `request-keepalive-quota.html.ini`、第 3 階段 12 份跨 `css/`／`custom-elements/`／`html/`／`resize-observer/` 之 `innerText` `.ini`），並更新 `editable-scroll-anchor.html.ini` 註解 | `python scripts/test.py wpt --processes 8 html/webappapis/system-state-and-capabilities/the-navigator-object/`（54 checks，0 非預期）、`python scripts/test.py wpt --processes 8 beacon/ fetch/api/request/request-keepalive-quota.html fetch/api/request/request-keepalive.any.js`（132 checks，0 非預期）、`python scripts/test.py wpt --processes 8 html/dom/elements/the-innertext-and-outertext-properties/` 與 13 支既有相關測試（1,567 checks：1,534 subtests + 33 tests，0 非預期） |
| 全 workspace、格式、clippy 與靜態規則 | 全域格式、`clippy -D warnings`、70 個測試 binary 與 doctest、`protocol_overview --check`、全部 7 項 `sanity.py`、LF 換行、以及 `Cargo.lock`／`crates/dom_wasm/wit/machopo-dom.wit` 零變動 | `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace --no-fail-fast`、`python scripts/protocol_overview.py --check`、`python scripts/sanity.py deps` 等全部 7 項 |

## 做過的檢查

- **三階段 Mutation test（合計 45/45 全數抓到，三份暫存 TOML 均已刪除）**：
  - 第 1 階段（12/12 caught）：涵蓋 `plugins`/`mimeTypes` `[SameObject]` 快取、`Plugin`/`MimeType` slot 快取、`enabledPlugin` 索引 0、`pdfViewerEnabled`、`javaEnabled()`、`PluginArray.length`、`PluginArray`/`MimeTypeArray`/`Plugin` named lookup、`Plugin.filename`。
  - 第 2 階段（14/14 caught）：涵蓋 `dom::fetch` 64 KiB 配額檢查／加總／扣回、`dom_api::fetch` `fetch(keepalive)` 配額閘門／abort 釋放／串流保留至 end-of-body、`sendBeacon()` scheme 檢查／拒絕 `ReadableStream`／非 safelisted CORS 模式／`credentials: include`／`keepalive: true`／已捨棄文件回傳 `false`、`renderer::loader` beacon 非串流旗標，以及 `NetworkAgent` `"Ping"` 資源類型。
  - 第 3 階段（19/19 caught）：涵蓋 `crates/layout/src/inner_text.rs`（`is_being_rendered` 判定、replaced HTML 回傳空字串、`<br>` 換行、`visibility` 過濾、`table-cell` `\t`、`table-row` `\n`、`<p>` 雙換行、block 單換行、`finalize_items` 去首尾換行、`<select>` 收集、`<svg>` 文字）、`crates/layout/src/inline/content.rs`（`rendered_text_for_node` 可見性過濾），以及 `crates/dom_api/src/inner_text.rs`（`FrameLayout::rendered_text` 分派、`\r\n` 單一 `<br>`、`outerText` detached 拋 `NoModificationAllowedError`、空字串建單一空 `Text`、前後邊界合併、使用 `replace_data` 取代 `append_data`）；初跑抓出 `inner_text` 多餘的 `cx.is_connected` 判斷（`ApiCx::with_layout` 內部已守住）並已簡化消除。
- **實作期間抓到並修復的問題**：
  - 第 2 階段：新寫 `shell` 測試 `fetch::send_beacon_all_body_types_and_iframe_removal_with_redirect` 在高併發下因 `reportHarnessResults` 過早結束無頭 `NetworkContext` 而來不及送完跨 307 redirect 第 2 跳，已改為等待全部 8 筆 beacon 寫入標記 cookie 後再結束；同時修正 `documents.rs` `start_fetch` 改為實際處理 `to_browser.send` 失敗（`sanity.py` 的 `LET_UNDERSCORE_EXPECT_ALLOWED` 豁免數由 66 降至 65）。
  - 第 3 階段：將 `outerText` 邊界相鄰文字合併由 parser 專用 `cx.append_data` 改為 `cx.replace_data`，以依 HTML §3.2.6.1 派發 `MutationObserver` `characterData` 紀錄並維持 live `Range`；並以 `dom_api::inner_text::tests` 與 mutation test 鎖定。
- **最終全量驗證（2026-12-14，Windows 11 x86_64）**：
  - `cargo fmt --all -- --check` 通過；`cargo clippy --workspace --all-targets -- -D warnings` 0 警告通過。
  - `cargo test --workspace --no-fail-fast` 初跑 70 個測試 binary 中 7,495 通過（3 ignored）、2 失敗（皆為 `shell` 1,033 支測試全速併發下的既有計時／管道競爭測試：`automation_pipe::discovery_tells_of_the_tabs`、`automation_pipe::a_client_not_reading_doesnt_hold_machopo_up`）；以 `--exact --test-threads=1` 循序重跑兩支於 5.61 秒內全數通過，合計 7,497/7,497 通過。
  - `python scripts/test.py scenarios inner-text-beacon-plugins`：1 runs, 0 failed。
  - `python scripts/protocol_overview.py --check` 與全部 7 項 `python scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）全數通過。
  - 所有修改與新增檔案皆為 LF 換行、`crates/dom_wasm/wit/machopo-dom.wit`、`Cargo.lock`、`crates/protocol/`、`crates/ipc/` 與 `crates/bindings/` 均零變動。
  - 因第 1 階段新增 4 個 `GcObject`（`PluginArray`、`MimeTypeArray`、`Plugin`、`MimeType`），本 RFC fast-forward merge 回 `main` 後須於 GitHub Actions 手動觸發 `nightly.yml`（`gc`）並於本機執行 `cargo clean`。

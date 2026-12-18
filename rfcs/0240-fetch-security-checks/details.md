# RFC 0240 細節：現況盤點、上游限制追查與方案比較

本文件補充 `README.md` 的程式碼盤點細節、上游 HTTP crate 控制字元攔截鏈追查、替代方案比較與 WPT 對應清單（盤點基準：2026-12-19，`main` `0ab3beb2`）。

## 1. 現有程式碼盤點

### 1.1 Bad Port（`crates/net/src/security.rs` 與所有出站路徑）

- `crates/net/src/security.rs` 的 `BLOCKED_PORTS` 已完整收錄 WHATWG Fetch §2.9 全部 82 個 port（`1..=10080`）外加 port `0`（共 83 個，以 `binary_search` 查詢，對齊 Chromium `net/base/port_util.cc`）。
- 全 repo 生產程式碼僅有 2 處呼叫 `is_blocked_port`：
  1. `crates/net/src/url_loader.rs` 的 `check_event_source_security`（僅在 `request.event_source.is_some()` 時執行）。
  2. `crates/net/src/websocket.rs` 的 `run_connection`（僅 `ws:`/`wss:`，不跟 3xx redirect）。
- 其餘所有 HTTP(S) 請求（導覽、非 EventSource redirect、子資源、`fetch()`、sync/async XHR、`sendBeacon`、keepalive、Dedicated／Shared Worker、CORS preflight `OPTIONS`）全數匯流於 `crates/net/src/url_loader.rs` 的 `for hops in 0..=MAX_REDIRECTS` 迴圈，但目前完全未檢查 bad port。
- `crates/protocol/src/network.rs` 的 `NetErrorCode` 尚無 `UnsafePort`（`ERR_UNSAFE_PORT`），目前 `check_event_source_security` 回傳 `NetErrorCode::BlockedByClient`。

### 1.2 `X-Content-Type-Options: nosniff` 與 `Content-Type` 解析

- **兩份重複 `nosniff` 解析**：
  - `crates/net/src/orb.rs` 的 `fn nosniff` 與 `crates/renderer/src/loader.rs` 的 `pub(crate) fn is_nosniff` 逐字相同，均使用 `.find(|(name, _)| name == "x-content-type-options")` 與 `.trim()`。
  - 問題：`.trim()` 會移除所有 Unicode 空白與 `\x0B`(VT)／`\x0C`(FF)，違反 Fetch 規範僅允許移除 HTTP tab／space（`0x09`/`0x20`），且未實作引號感知逗號切分與大小寫無關 header 名比對。
- **四套分散的 `Content-Type`／MIME 解析**：
  1. `crates/net/src/mime.rs`（`parse_content_type` + `split_header_values`）與 `crates/net/src/url_loader.rs`：未驗證 `type`/`subtype` 為合法 HTTP token（`text/plain/extra`、`text/html(foo)` 被接受）、參數用 `split(';')` 會誤切引號內的 `;`、使用 Unicode `.trim()` 與過度 `.trim_matches('"')`。
  2. `crates/dom_api/src/form_data.rs`（`parse_mime_type` + `extract_mime_type`）：最貼近 MIME Sniffing §4.4，但 `extract_mime_type` 未對單行 header 做引號外逗號切分（如 `Content-Type: text/plain, text/event-stream` 會解析失敗）。
  3. `crates/net/src/orb.rs`（`orb::mime_type`）：模仿 Chromium `HttpUtil::ParseContentType` 寬鬆切分（遇空白、`;`、`(` 停止）。
  4. `data_url::mime::Mime`（用於 `data:` 與 CORS safelist）與幾處簡易 `split(';').next()`。
- **缺 `Content-Type` 嗅探與串流阻塞**：
  - `crates/net/src/url_loader.rs` 在 `content_type` 回傳 `None` 且非 `EventSource` 時，不論有無 `nosniff` 一律呼叫 `body.read_ahead(1024)` 並以 `mime::sniff` 猜為 `text/html` 或 `text/plain`。
  - 後果：(1) 缺 `Content-Type`＋`nosniff` 的 HTML 文件導覽被嗅成 `text/html` 執行；(2) `fetch/api/basic/stream-response.any.js` 無 `Content-Type` 串流測試因強制預讀 1,024 bytes 失敗；(3) 下游分不清「缺 `Content-Type`」與「明確送 `text/plain`」。

### 1.3 子資源與 Worker MIME 檢查

- `crates/dom_api/src/subresource.rs`：
  - `SubresourceResponse` 目前僅含 `status`、`mime_type`、`charset`、`url`、`opaque`、`body`、`referrer_policy`，缺乏 `nosniff` 與 `same_origin`（注意跨源 CORS 成功回應 `opaque == false`，不能以 `!opaque` 當同源）。
  - `script_loaded` 僅檢查 `is_blocked_as_script`（`image/*`、`audio/*`、`video/*`、`text/csv`），未檢查 `nosniff`。
  - `stylesheet_text` 在 `quirks == true` 時無條件略過 `text/css` 檢查，既不看 `nosniff` 也不限制同源。
- `crates/renderer/src/worker_thread.rs`：
  - SharedWorker classic 主腳本已對 `http:`/`https:` 強制 `is_javascript_mime_type`；
  - DedicatedWorker classic 主腳本與 `importScripts()` 僅在 `nosniff` 時要求 JS MIME，無 `nosniff` 時僅擋 `is_blocked_as_script`；
  - `data:`/`blob:` 在 classic worker 與 `importScripts()` 跳過 MIME 檢查（module script 一律要求 JS MIME）。
- `crates/dom/src/cssom.rs`：`is_css_type` 對 `<style type>` 多做 `.trim()`，導致 `style_type_html.html` 失敗。

### 1.4 ORB（`crates/net/src/orb.rs` 與 `crates/net/src/cors.rs`）

- 唯一呼叫點在 `crates/net/src/url_loader.rs` 最終回應的 `Cors::filter` 之後；`Cors::filter` 會直接對 `Opaque && RequestDestination::Empty` 呼叫 `response.body.discard()`，且 `orb::applies` 排除 `RequestDestination::Empty`。
- `decide()` 遇 `mime_type.is_none()` 跳過 `nosniff`，`sniff()` 遇 `mime_type.is_none()` 直接 `Ok(())` 放行。
- `decide()` 的 `nosniff` 僅針對 `Html`/`Json`/`Plain`/`Xml`，對 `Kind::Others`（`font/ttf`、`application/octet-stream`、未知 MIME）無效。
- `safelisted()` 包含 4 個非 Fetch ORB 標準型別（`application/dash+xml`、`application/vnd.apple.mpegurl`、`audio/mpegurl`、`text/vtt`）。
- 僅擋從 byte > 0 開始的 `206`；不擋 byte 0 開始的 `206`＋blocklisted MIME，也不擋 non-ok（4xx/5xx）回應。
- 尚未實作圖片／影音 magic-byte sniffer。

### 1.5 HTTP 回應 Header 控制字元遭丟棄之根因追查（RFC 0238 後續）

鎖定版本：`reqwest 0.13.5`、`hyper 1.11.1`、`hyper-util 0.1.21`、`httparse 1.10.1`、`http 1.5.0`、`h2 0.4.19`。

- **HTTP/1.x**：`crates/net/src/http.rs` 開啟 `http1_ignore_invalid_headers_in_responses(true)` 傳遞至 `httparse::ParserConfig`。`httparse` 的 `HEADER_VALUE_MAP` 僅允許 `\t`、`0x20..=0x7E`、`0x80..=0xFF`；遇到 `0x00` 或 lone CR 一律錯誤，遇到其餘控制字元（如 `\x01`、`\x0C` FF、`\x7F`）時直接跳過並丟棄整行 header。
- **型別層**：`http::HeaderValue::is_valid` 同樣拒絕控制字元（debug 下 `from_maybe_shared_unchecked` 直接 panic）。
- **HTTP/2**：`h2` HPACK 解碼呼叫 `HeaderValue::from_bytes`，失敗即發 `GOAWAY(PROTOCOL_ERROR)` 中止連線。
- **無可用 hook**：五個 crate 均無回報被丟棄 header 或傳遞原始 header bytes 的公開 API；`reqwest::connect::Conn` 內部為 `pub(super)`，連 `connector_layer` 也無法攔截原始位元組。
- 因此根本解需要自寫 HTTP/1.1 傳輸與寬鬆回應 header parser（或 fork 多個 HTTP crate），已決定（1A）留作獨立網路層 RFC。

## 2. 方案比較摘要

### 2.1 HTTP Header 控制字元（決策 1）

| 面向 | 1A（採用）：留獨立網路層 RFC | 1B：F 內自寫 HTTP/1.1 傳輸 | 1C：Fork `httparse` + `hyper` |
| --- | --- | --- | --- |
| 範疇與工期 | 維持 F 為 `S–M` | 膨脹為 `L–XL` 網路重構 | 中高（須脫離 `reqwest` 手接 TLS/proxy/解壓） |
| 維護成本 | 零新 fork | 長期自維 HTTP/1.1 狀態機 | 新增兩個上游 fork 且不涵蓋 HTTP/2 `h2` |
| 對 F 驗收影響 | 無（`fetch/nosniff/` `\x0B`/`\x0C` 預期 `false` 不受影響） | 連帶修通 CSP `invalid-bytes` 與 lone CR | 僅修 HTTP/1.1 |

### 2.2 ORB 對 `fetch(..., { mode: "no-cors" })` 的處理（決策 4）

| 面向 | 4A：維持 RFC 0128 / Chromium `kEmptyResponse` | 4B（採用）：Fetch ORB 規範一律網路錯誤 |
| --- | --- | --- |
| 跨源記憶體安全（Spectre） | 等價（`net` 端棄 body，不進 renderer） | 等價（`net` 端阻擋，不進 renderer） |
| 規範與 WPT 一致性 | `fetch/orb/` worker 與 `response_block` 維持 FAIL | 對齊 Fetch ORB PR #1442 與 WPT，大量轉綠 |
| 相容性與 XS-Leak | 同 Chrome，不暴露 `fetch(no-cors)` 失敗差異 | 跨 destination 語意統一，防止塞入 Cache API |

## 3. WPT 對應清單

- **階段 1 新納管目錄**：
  - `fetch/nosniff/`（`image.html`、`importscripts.html`、`parsing-nosniff.window.js`、`script.html`、`stylesheet.html`、`worker.html`）
  - `fetch/content-type/`（`multipart-malformed.any.js`、`multipart.window.js`、`response.window.js`、`script.window.js`）
  - `fetch/security/`（`1xx-response.any.js`、`embedded-credentials.tentative.sub.html`、`redirect-to-url-with-credentials.https.html`；`dangling-markup/` 實驗性測試記為 `.ini`）
- **階段 1 預期收斂既有測試**：
  - `fetch/api/request/request-bad-port.any.js`（消除 Windows 逾時）
  - `fetch/api/basic/stream-response.any.js`（解除缺 `Content-Type` 預讀阻塞）
  - `css/cssom/stylesheet-cross-origin-redirect-quirks.sub.html`（移除 `disabled`）
  - `workers/Worker_script_mimetype.htm`、`workers/importscripts_mime.any.js`、`workers/importscripts_mime_local.any.js`
  - `html/semantics/document-metadata/the-style-element/style_type_html.html`
  - `fetch/corb/script-resource-with-nonsniffable-types.tentative.sub.html`
- **階段 2 預期收斂既有測試**：
  - `fetch/orb/tentative/{content-range,img-mime-types-coverage,known-mime-type,nosniff,status}.*`
  - `fetch/corb/response_block.tentative.https.html`

## 4. 參考資料

- [WHATWG Fetch Standard](https://fetch.spec.whatwg.org/)（§2.2.5 MIME type extraction、§2.9 bad port、§4.4 redirect credentials、§4.5 embedded credentials、§4.9 `nosniff`）
- [WHATWG MIME Sniffing Standard](https://mimesniff.spec.whatwg.org/)（§4.4 parsing a MIME type、§6.1/§6.2 image/audio/video pattern matching）
- [Opaque Response Blocking (Fetch PR #1442 / annevk/orb)](https://github.com/annevk/orb)
- Chromium 原始碼：`net/base/port_util.cc`、`services/network/public/cpp/orb/`、`third_party/blink/renderer/core/loader/resource/`

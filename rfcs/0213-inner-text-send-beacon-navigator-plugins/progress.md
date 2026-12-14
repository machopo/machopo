# RFC 0213 的進度：`HTMLElement.innerText`／`outerText`、`navigator.sendBeacon()` 與 HTML §8.9.1.5 `navigator.plugins`／`mimeTypes`／`pdfViewerEnabled`

開始日期：2026-12-14

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：HTML §8.9.1.5 `NavigatorPlugins`（`navigator.plugins`、`navigator.mimeTypes`、`navigator.pdfViewerEnabled`、`navigator.javaEnabled()` 與 `PluginArray`／`MimeTypeArray`／`Plugin`／`MimeType`） | 完成 | 2026-12-14 |
| 第 2 階段：W3C `navigator.sendBeacon(url, data?)` 與共用的 64 KiB `ExecutionContext` keepalive 配額 | 完成 | 2026-12-14 |
| 第 3 階段：HTML §3.2.6.1 `HTMLElement.innerText`／`outerText`、`about:demo` 與情境、全套驗證與文件收尾 | 未開始 | — |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| `NavigatorPlugins` 與四個集合／項目介面 | `navigator.pdfViewerEnabled === true`、`navigator.javaEnabled() === false`、`PluginArray`（5 筆標準 PDF viewer `Plugin`、`refresh()` no-op）、`MimeTypeArray`（2 筆標準 PDF `MimeType`、`enabledPlugin === plugins[0]`）、`Plugin` 與 `navigator.mimeTypes` 共用同一批 `MimeType` 實例、`[SameObject]` 與 `--expose-gc` 強制 GC 存活、indexed／named 存取與越界處理、`@@iterator`（無 `entries`/`keys`/`values`/`forEach`）、`[LegacyUnenumerableNamedProperties]`、不可建構、跨 realm `iframe.contentWindow` 獨立實例與 prototype、Worker（Dedicated／Shared）不暴露，以及 `dom_api` 介面表與 `dom_wasm` WIT 零擴張 | `cargo test -p dom -p dom_api -p dom_wasm`、`cargo test -p dom_js --test it navigator_plugins::`（3/3） |
| WPT（第 1 階段） | `html/webappapis/system-state-and-capabilities/the-navigator-object/` 全目錄；刪除已全數轉綠的 `plugins-and-mimetypes.html.ini`（3/3 subtests 通過） | `python scripts/test.py wpt --processes 8 html/webappapis/system-state-and-capabilities/the-navigator-object/`（54 項檢查：44 subtests + 10 tests，0 非預期） |
| `navigator.sendBeacon()` 與共用 64 KiB keepalive 配額 | Window 專屬暴露（Dedicated／Shared Worker 不暴露）、`Navigator.prototype.sendBeacon.length === 1`、UTF-8 強制 URL 解析（含 EUC-KR 文件編碼）、`http:`/`https:` scheme 檢查與 `ReadableStream` 丟 `TypeError`、已捨棄 iframe 回傳 `false`、6 種 `BodyInit`（空／`null`／字串／`ArrayBuffer`／`ArrayBufferView`／`Blob`／`FormData`／`URLSearchParams`）之 `Content-Type` 與 CORS safelisted（`no-cors`）vs 非 safelisted（`cors` preflight＋`credentials: include`）、`sendBeacon()` 與 `fetch(..., { keepalive: true })` 共用 per-`ExecutionContext` 64 KiB（`65_536` bytes）配額（滿額時 0-byte 放行、1-byte 拒絕、串流 `fetch()` 持續佔用至 `ResourceComplete`／取消、abort／inline／error 立即釋放、跨 iframe 獨立配額）、非串流 beacon 載入與 DevTools `"Ping"` 資源類型、以及 `iframe.remove()` 跨 307 redirect 保活送達 | `cargo test -p dom_js --test it send_beacon::`（4/4）、`cargo test -p renderer --lib`（含 `beacon_fetch_resource_request_disables_streaming` 與 `ping_resource_kind_reports_ping_type`）、`cargo test -p shell --test it fetch::send_beacon_all_body_types_and_iframe_removal_with_redirect`（1/1） |
| WPT（第 2 階段） | 納管 `beacon/` 全目錄（依決定排除需 Resource Timing 之 `beacon/headers/header-content-type-and-body.html`，該 6 種 `BodyInit` 組合已於 `shell` 整合測試端對端驗證）；刪除已全數轉綠之既有 `fetch/api/request/request-keepalive-quota.html.ini`（`fast`／`slow-1`／`slow-2`／`slow-3` 全數通過） | `python scripts/test.py wpt --processes 8 beacon/ fetch/api/request/request-keepalive-quota.html fetch/api/request/request-keepalive.any.js`（132 項檢查：108 subtests + 24 tests，0 非預期） |
| 第 1–2 階段全 workspace 與規則檢查 | 格式、clippy、全 workspace 單元／整合／doctest、`protocol_overview --check` 與全部 7 項 `sanity.py` | `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace --no-fail-fast`（第 2 階段 70 binary 合計 7,485/7,485 通過，詳見下節）、`python scripts/protocol_overview.py --check`、`python scripts/sanity.py {deps,spans,boundary,unsafe,tests,numerics,docs}` |

## 做過的檢查

### 第 1 階段 Mutation test（12/12 全數抓到）

- 執行 `python scripts/test.py mutate rfcs/0213-inner-text-send-beacon-navigator-plugins/mutate-stage1.toml`（12 個 mutants 涵蓋 `plugins`/`mimeTypes` `[SameObject]` 快取、`Plugin`/`MimeType` slot 快取、`enabledPlugin` 索引 0、`pdfViewerEnabled`、`javaEnabled()`、`PluginArray.length`、`PluginArray`/`MimeTypeArray`/`Plugin` named lookup、`Plugin.filename`）：**12/12 caught**（原檔完整還原；暫存 TOML 將於第 3 階段收尾時刪除）。

### 第 1 階段全 workspace 與 WPT 核對（2026-12-14，Windows 11 x86_64）

- `cargo fmt --all -- --check` 通過；`cargo clippy --workspace --all-targets -- -D warnings` 0 警告通過。
- `cargo test --workspace --no-fail-fast` 初跑 70 個測試 binary 中 7,476 通過（3 ignored）、2 失敗（皆為 `shell` 1,032 支測試全速併發下的既有計時／管道競爭測試：`automation_pipe::discovery_tells_of_the_tabs`、`automation_pipe::a_client_not_reading_doesnt_hold_machopo_up`）；循序單獨重跑（`--exact --test-threads=1`）兩支皆在 5.68 秒內通過，合計 7,478/7,478 通過。
- `python scripts/test.py wpt --processes 8 html/webappapis/system-state-and-capabilities/the-navigator-object/`：54 項檢查（44 subtests + 10 tests），0 非預期；`plugins-and-mimetypes.html` 3/3 通過，原 `.ini` 已移除。
- `python scripts/protocol_overview.py --check` 與全部 7 項 `python scripts/sanity.py` 通過；所有修改／新增檔案皆為 LF 換行、`crates/dom_wasm/wit/machopo-dom.wit` 與 `Cargo.lock` 零變動。

### 第 2 階段 Mutation test（14/14 全數抓到）

- 執行 `python scripts/test.py mutate rfcs/0213-inner-text-send-beacon-navigator-plugins/mutate-stage2.toml`（14 個 mutants 涵蓋 `dom::fetch` 64 KiB 配額檢查／加總／扣回、`dom_api::fetch` `fetch(keepalive)` 配額閘門／abort 釋放／串流保留至 end-of-body、`sendBeacon()` scheme 檢查／拒絕 `ReadableStream`／非 safelisted CORS 模式／`credentials: include`／`keepalive: true`／已捨棄文件回傳 `false`、`renderer::loader` beacon 非串流旗標，以及 `NetworkAgent` `"Ping"` 資源類型）：**14/14 caught**（原檔完整還原；暫存 TOML 將於第 3 階段收尾時刪除）。

### 第 2 階段全 workspace 與 WPT 核對（2026-12-14，Windows 11 x86_64）

- `cargo fmt --all -- --check` 通過；`cargo clippy --workspace --all-targets -- -D warnings` 0 警告通過。
- `cargo test --workspace --no-fail-fast` 初跑 70 個測試 binary 中 7,479 通過（3 ignored）、6 失敗：
  - 其中 1 支為新寫 `shell` 測試 `fetch::send_beacon_all_body_types_and_iframe_removal_with_redirect`，高負載併發下因 `reportHarnessResults` 立刻結束無頭 `NetworkContext` 而來不及送出跨 307 redirect 第 2 跳，已修正為等待全部 8 筆 beacon 寫入標記 cookie 後再結束測試；
  - 其餘 5 支為既有的 `shell` 併發計時／連線競爭測試（`automation_pipe::discovery_tells_of_the_tabs`、`automation_pipe::a_client_not_reading_doesnt_hold_machopo_up`、`blob_registry::blob_stream_and_text_stream_multi_process`、`blob_registry::truncated_file_blob_fails_cleanly_across_all_consumers`、`webdriver::a_session_with_a_hung_page_ends_in_time`）；
  - 6 支循序單獨重跑（`--exact --test-threads=1`）皆在 9.00 秒內全數通過，合計 7,485/7,485 通過。
- `python scripts/test.py wpt --processes 8 beacon/ fetch/api/request/request-keepalive-quota.html fetch/api/request/request-keepalive.any.js`：132 項檢查（108 subtests + 24 tests），0 非預期；`beacon/` 全部 15 支納管測試檔（含 `beacon-basic`、`beacon-cors`、`beacon-navigate`、`beacon-redirect`、`beacon-url-encoding-euc-kr`、`idlharness` 與 8 支 `headers/` 測試）及 `request-keepalive-quota.html` 全部 4 個 variant 一次全綠。
- `python scripts/protocol_overview.py --check` 與全部 7 項 `python scripts/sanity.py`（並因 `documents.rs` `start_fetch` 改為實際處理 `to_browser.send` 失敗而將 `LET_UNDERSCORE_EXPECT_ALLOWED` 豁免數由 66 降至 65）通過；所有修改／新增檔案皆為 LF 換行、`crates/dom_wasm/wit/machopo-dom.wit` 與 `Cargo.lock` 零變動。

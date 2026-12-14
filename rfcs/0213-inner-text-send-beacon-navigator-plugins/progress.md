# RFC 0213 的進度：`HTMLElement.innerText`／`outerText`、`navigator.sendBeacon()` 與 HTML §8.9.1.5 `navigator.plugins`／`mimeTypes`／`pdfViewerEnabled`

開始日期：2026-12-14

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：HTML §8.9.1.5 `NavigatorPlugins`（`navigator.plugins`、`navigator.mimeTypes`、`navigator.pdfViewerEnabled`、`navigator.javaEnabled()` 與 `PluginArray`／`MimeTypeArray`／`Plugin`／`MimeType`） | 完成 | 2026-12-14 |
| 第 2 階段：W3C `navigator.sendBeacon(url, data?)` 與共用的 64 KiB `ExecutionContext` keepalive 配額 | 未開始 | — |
| 第 3 階段：HTML §3.2.6.1 `HTMLElement.innerText`／`outerText`、`about:demo` 與情境、全套驗證與文件收尾 | 未開始 | — |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| `NavigatorPlugins` 與四個集合／項目介面 | `navigator.pdfViewerEnabled === true`、`navigator.javaEnabled() === false`、`PluginArray`（5 筆標準 PDF viewer `Plugin`、`refresh()` no-op）、`MimeTypeArray`（2 筆標準 PDF `MimeType`、`enabledPlugin === plugins[0]`）、`Plugin` 與 `navigator.mimeTypes` 共用同一批 `MimeType` 實例、`[SameObject]` 與 `--expose-gc` 強制 GC 存活、indexed／named 存取與越界處理、`@@iterator`（無 `entries`/`keys`/`values`/`forEach`）、`[LegacyUnenumerableNamedProperties]`、不可建構、跨 realm `iframe.contentWindow` 獨立實例與 prototype、Worker（Dedicated／Shared）不暴露，以及 `dom_api` 介面表與 `dom_wasm` WIT 零擴張 | `cargo test -p dom -p dom_api -p dom_wasm`、`cargo test -p dom_js --test it navigator_plugins::`（3/3） |
| WPT（第 1 階段） | `html/webappapis/system-state-and-capabilities/the-navigator-object/` 全目錄；刪除已全數轉綠的 `plugins-and-mimetypes.html.ini`（3/3 subtests 通過） | `python scripts/test.py wpt --processes 8 html/webappapis/system-state-and-capabilities/the-navigator-object/`（54 項檢查：44 subtests + 10 tests，0 非預期） |
| 第 1 階段全 workspace 與規則檢查 | 格式、clippy、全 workspace 單元／整合／doctest、`protocol_overview --check` 與全部 7 項 `sanity.py` | `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace --no-fail-fast`（70 binary 合計 7,478/7,478 通過，詳見下節）、`python scripts/protocol_overview.py --check`、`python scripts/sanity.py {deps,spans,boundary,unsafe,tests,numerics,docs}` |

## 做過的檢查

### 第 1 階段 Mutation test（12/12 全數抓到）

- 執行 `python scripts/test.py mutate rfcs/0213-inner-text-send-beacon-navigator-plugins/mutate-stage1.toml`（12 個 mutants 涵蓋 `plugins`/`mimeTypes` `[SameObject]` 快取、`Plugin`/`MimeType` slot 快取、`enabledPlugin` 索引 0、`pdfViewerEnabled`、`javaEnabled()`、`PluginArray.length`、`PluginArray`/`MimeTypeArray`/`Plugin` named lookup、`Plugin.filename`）：**12/12 caught**（原檔完整還原；暫存 TOML 將於第 3 階段收尾時刪除）。

### 第 1 階段全 workspace 與 WPT 核對（2026-12-14，Windows 11 x86_64）

- `cargo fmt --all -- --check` 通過；`cargo clippy --workspace --all-targets -- -D warnings` 0 警告通過。
- `cargo test --workspace --no-fail-fast` 初跑 70 個測試 binary 中 7,476 通過（3 ignored）、2 失敗（皆為 `shell` 1,032 支測試全速併發下的既有計時／管道競爭測試：`automation_pipe::discovery_tells_of_the_tabs`、`automation_pipe::a_client_not_reading_doesnt_hold_machopo_up`）；循序單獨重跑（`--exact --test-threads=1`）兩支皆在 5.68 秒內通過，合計 7,478/7,478 通過。
- `python scripts/test.py wpt --processes 8 html/webappapis/system-state-and-capabilities/the-navigator-object/`：54 項檢查（44 subtests + 10 tests），0 非預期；`plugins-and-mimetypes.html` 3/3 通過，原 `.ini` 已移除。
- `python scripts/protocol_overview.py --check` 與全部 7 項 `python scripts/sanity.py` 通過；所有修改／新增檔案皆為 LF 換行、`crates/dom_wasm/wit/machopo-dom.wit` 與 `Cargo.lock` 零變動。

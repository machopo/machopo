# RFC 0132 的進度：Fetch Metadata

開始日期：2026-11-29。完成：2026-11-29，Windows 11（x86_64）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 0. 盤點、Chrome 152 實測、已決定的事項第 1 到 4 條 | 做完 | 2026-11-29 |
| 1. `protocol::network`、`net` 的 `sec_fetch` 引擎（可信網址、四個 header、redirect 鏈、preflight `OPTIONS`、HTTP cache `Vary`）與 `browser` 導覽接入、`RequestMode::Navigate` 邊界檢查 | 做完 | 2026-11-29 |
| 2. 頁面端 `has_user_activation` 傳遞（`dom_api`、`dom_js`、`dom_wasm`、`protocol`、`renderer`、`browser`）、WPT `fetch/metadata/` 匯入與對照、收尾 | 做完 | 2026-11-29 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| `net` 引擎 | 全部 7 種 `RequestDestination`、4 種 `RequestMode` 的 `Sec-Fetch-Dest` / `-Mode` 對應，可信網址判斷（`https:`、`localhost`、`*.localhost`、IPv4/IPv6 loopback；非可信 `http:` 省略全部四個），`Sec-Fetch-Site`（`none`、`same-origin`、`same-site`、`cross-site`、尾端 `.`、opaque `"null"`、scheme 升降級、redirect 鏈取最差且不可升級），`trusted.initiator` 優先於 `request.initiator`，`Sec-Fetch-User: ?1` 只給帶 `has_user_activation` 的 `Navigate` 請求 | `net` 的 `sec_fetch::tests` |
| `net` 整合 | 端到端可信與非可信網址、跨站與經非可信 hop 的 redirect 鏈（頁面發起降成 `cross-site`、Browser 自發維持 `none` + `?1`）、CORS preflight `OPTIONS`（含 cross-site 與 same-site cross-origin tainted redirect）、`Vary: Sec-Fetch-Site` HTTP cache 區分、`Cors::start` 拒絕 `RequestMode::Navigate` | `net` 的 `sec_fetch::*`（`crates/net/tests/it/sec_fetch.rs`） |
| `browser` 邊界與導覽 | IO thread 的 `check_request` 拒絕 renderer 在 `FetchResource` 與 `DedicatedWorkerCreated` 送 `RequestMode::Navigate` 或 `Document`/`Iframe`（`BadMessageReason::DocumentRequest`）；Browser 導覽、Browser reload、子 iframe、圖片、樣式表、script、worker、`fetch()`、`navigate_opened` 與 renderer 發起導覽各帶正確的 `Sec-Fetch-*` | `browser` 的 `render_process_host::tests::the_io_thread_host_passes_on_and_refuses`、`loaders::fetch_metadata_headers_on_navigations_and_subresources` |
| 頁面端 `has_user_activation` | 頁面發起導覽（連結點擊、`iframe.src`、跨源父導覽子 frame 讀發起者而非目標、`<a target=_blank>` 經 `OpenUrl`、`location.reload()`、`history.back()` 與 Browser `go_forward()`）在有 transient user activation 時送 `Sec-Fetch-User: ?1` 且只讀不消費、無 activation 時省略；wasm 引擎亦傳遞 `NavigationAsked.has_user_activation` | `browser` 的 `loaders::page_navigations_propagate_user_activation_for_sec_fetch_user`、`dom_wasm` 的 `engine::a_navigation_is_told_to_the_frame_client_as_it_is_asked` |
| WPT | `fetch/metadata/` 24 份檔案（33 個測試變體，614 個 subtest；590 通過、24 個已知的 `Sec-Fetch-Storage-Access` 與 `<img crossorigin>` 預期失敗、6 個未實作的 SharedWorker／ServiceWorker 變體預期 `ERROR`），逐項與 Chrome 152 對照且 0 unexpected results | `python3 scripts/test.py wpt fetch/metadata/` |

## 做過的檢查

- **Chrome 實測**（Chrome for Testing `152.0.7977.82`，Windows，headless，`--remote-debugging-pipe`）：第 0 段實測 Browser 導覽、跨站與非可信跳可信 redirect、IP 不同 port、opaque `srcdoc`、preflight `OPTIONS` 與 Browser/頁面 reload（`details.md` 的「Chrome 實測」）；第 1 段撰寫 mutation test 時另補測 same-site cross-origin tainted redirect（`127.0.0.1:P1` → `127.0.0.1:P2` → `127.0.0.1:P1`），確認 `Origin` 為 `null` 但 `Sec-Fetch-Site` 維持 `same-site`，因此拿掉原先計畫中依 `Cors::is_tainted()` 強制改為 `cross-site` 的特例，統一由 `initiator` 與 `url_chain` 計算。
- **WPT**：
  - 納入 `fetch/metadata/` 24 份檔案（展開為 33 個測試變體、614 個 subtest）至 `tests/wpt/include.txt`，並在 `tests/wpt/wptrunner_machopo/wptrunner_machopo/__init__.py` 比照上游 Chrome product 補上 `MAP *.test. 127.0.0.1` 使 `trailing-dot.https.sub.any.js`（window 15/15、worker 15/15）通過。
  - 重跑 `python3 scripts/test.py wpt fetch/metadata/`：647 checks（33 tests、614 subtests）、0 unexpected results（590 subtests 通過，含 `element-iframe.https.sub.html` 的 `sec-fetch-user` 與 `sec-fetch-user with user activation`；24 個預期 FAIL 全為 `Sec-Fetch-Storage-Access`（9）與 `<img crossorigin>` / `<picture>` `crossorigin` 走 `no-cors`（15）；6 個預期 ERROR 全為 SharedWorker／ServiceWorker 變體）。
  - 排除 3 組原本候選檔：`element-img-environment-change.*`（呼叫未實作的 `document.open()`）、`svg-image.*`（SVG `<image href>` 尚未載入）、`css-images.*.tentative.html`（上游 `background-image` subtest 對陣列用 `assert_equals` 且 rejection callback 漏呼叫 `t.unreached_func()()` 導致逾時，且其餘 4 個 CSS 屬性未實作）。
  - 回歸檢查既有 WPT（`fetch/api/basic/request-headers.any.js`、`fetch/api/headers/`、`fetch/http-cache/vary.any.js`、`fetch/api/cors/`、`fetch/cross-origin-resource-policy/`）：123 tests、1471 checks、0 unexpected results。
- **mutation test**：
  - 第 1 段（`mutants-1.toml`，44 個，全數抓到）：涵蓋 `cookie_util::is_potentially_trustworthy`、`sec_fetch`、`cors::Cors::start`、`url_loader`、`browser::render_process_host::check_request`、`browser::web_contents::start_navigation`。首輪 1 個未抓到（redirect 鏈在 `same-site` 後接 `same-origin` hop），補上單元測試後 44/44 全抓到；先前 `docs/test-gaps.md` 記為等價的 `RequestDestination::Iframe` 已由測試抓到並移除。
  - 第 2 段（`mutants-2.toml`，20 個，全數抓到）：涵蓋 `dom_js`（`navigate_child` 與 `navigate` 真假與發起者 vs 目標文件）、`dom_wasm`（`navigate` 真假）、`renderer`（`OpenUrl`、`GoToEntryAtOffset`、`navigate` 與 `navigate_child` 的 `BeginNavigation`）與 `browser`（`navigate_opened`、`traverse`、`begin_renderer_navigation`、`open_url`、`start_navigation`）。`RendererFrameClient::navigate` 轉送 `OpenUrl` 時固定 `true` 的突變在真實點擊路徑等價，已記進 `docs/test-gaps.md`。
- **視窗與量測工具**：兩段均未動視窗層、renderer 啟動、trace、`base::census` 或 CDP 方法，不跑 `scenarios --window` 與量測工具測試。
- **不穩定的測試／本機觀察**（Windows 11）：
  - `browser` 的 `renderer_process::a_renderer_process_that_ran_out_of_its_memory_is_told_apart`：在開發機上以 `ExitStatus(3221225794)`（`0xC0000142` `STATUS_DLL_INIT_FAILED`、`out_of_memory: false`）失敗（同機 `shell` 的 `renderer_sandbox_windows` 13 個全過；該測試改用 `it-*.exe` 搭 256 MiB 上限）。與本 RFC 改動無關。
  - `shell` 的 `devtools_log::a_new_window_a_click_doesnt_open_is_logged_at_the_document`：在 `load()` 後未先等第一幀（如 `Page.captureScreenshot`）即送 `Input.dispatchMouseEvent`，在本機 DX12 初始化耗時 ~480 ms 下必逾時（30 s 無 `Log.entryAdded`）。屬既有測試的時間競態，與本 RFC 改動無關。
- **跑過的**：
  - 第 1 段：`cargo test -p protocol`（20 + 13）、`cargo test -p net`（148 + 178）、`cargo test -p browser --lib`（53）、`cargo test -p browser --test it loaders::`（2）全過；`cargo test --workspace --no-fail-fast` 5155 通過、2 失敗（見上「本機觀察」）、2 忽略；`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 與 `sanity.py` 全 7 項全過。
  - 第 2 段：`cargo test -p dom_wasm --test it a_navigation_is_told_to_the_frame_client_as_it_is_asked`、`cargo test -p protocol`（20 + 13）、`cargo test -p browser --test it loaders::`（3）全過；`python3 scripts/test.py wpt fetch/metadata/`（647 checks，0 unexpected）與既有 `fetch/` 套件回歸（1471 checks，0 unexpected）全過；`cargo test --workspace --no-fail-fast` 5156 通過、2 失敗（見上「本機觀察」）、2 忽略；`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 與 `sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 全過；所有變更檔案確認為 LF 行尾。

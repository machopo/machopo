# RFC 0132 的進度：Fetch Metadata

開始日期：2026-11-29。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 0. 盤點、Chrome 152 實測、已決定的事項第 1 到 4 條 | 做完 | 2026-11-29 |
| 1. `protocol::network`、`net` 的 `sec_fetch` 引擎（可信網址、四個 header、redirect 鏈、preflight `OPTIONS`、HTTP cache `Vary`）與 `browser` 導覽接入、`RequestMode::Navigate` 邊界檢查 | 做完 | 2026-11-29 |
| 2. 頁面端 `has_user_activation` 傳遞與 WPT `fetch/metadata/`；收尾 | 未開始 | |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| `net` 引擎 | 全部 7 種 `RequestDestination`、4 種 `RequestMode` 的 `Sec-Fetch-Dest` / `-Mode` 對應，可信網址判斷（`https:`、`localhost`、`*.localhost`、IPv4/IPv6 loopback；非可信 `http:` 省略全部四個），`Sec-Fetch-Site`（`none`、`same-origin`、`same-site`、`cross-site`、尾端 `.`、opaque `"null"`、scheme 升降級、redirect 鏈取最差且不可升級），`trusted.initiator` 優先於 `request.initiator`，`Sec-Fetch-User: ?1` 只給帶 `has_user_activation` 的 `Navigate` 請求 | `net` 的 `sec_fetch::tests` |
| `net` 整合 | 端到端可信與非可信網址、跨站與經非可信 hop 的 redirect 鏈（頁面發起降成 `cross-site`、Browser 自發維持 `none` + `?1`）、CORS preflight `OPTIONS`（含 cross-site 與 same-site cross-origin tainted redirect）、`Vary: Sec-Fetch-Site` HTTP cache 區分、`Cors::start` 拒絕 `RequestMode::Navigate` | `net` 的 `sec_fetch::*`（`crates/net/tests/it/sec_fetch.rs`） |
| `browser` 邊界與導覽 | IO thread 的 `check_request` 拒絕 renderer 在 `FetchResource` 與 `DedicatedWorkerCreated` 送 `RequestMode::Navigate` 或 `Document`/`Iframe`（`BadMessageReason::DocumentRequest`）；Browser 導覽、Browser reload、子 iframe、圖片、樣式表、script、worker、`fetch()`、`navigate_opened` 與 renderer 發起導覽各帶正確的 `Sec-Fetch-*` | `browser` 的 `render_process_host::tests::the_io_thread_host_passes_on_and_refuses`、`loaders::fetch_metadata_headers_on_navigations_and_subresources` |

## 做過的檢查

- **Chrome 實測**（Chrome for Testing `152.0.7977.82`，Windows，headless，`--remote-debugging-pipe`）：第 0 段實測 Browser 導覽、跨站與非可信跳可信 redirect、IP 不同 port、opaque `srcdoc`、preflight `OPTIONS` 與 Browser/頁面 reload（`details.md` 的「Chrome 實測」）；第 1 段撰寫 mutation test 時另補測 same-site cross-origin tainted redirect（`127.0.0.1:P1` → `127.0.0.1:P2` → `127.0.0.1:P1`），確認 `Origin` 為 `null` 但 `Sec-Fetch-Site` 維持 `same-site`，因此拿掉原先計畫中依 `Cors::is_tainted()` 強制改為 `cross-site` 的特例，統一由 `initiator` 與 `url_chain` 計算。
- **mutation test**：
  - 第 1 段（`mutants-1.toml`，44 個，全數抓到）：涵蓋 `cookie_util::is_potentially_trustworthy`、`sec_fetch`（origin/site 關係、`trusted` 優先、redirect 鏈單調降級、所有 mode/destination 對應、可信判斷、`Sec-Fetch-User` 條件、preflight 標頭）、`cors::Cors::start`、`url_loader`（主請求、preflight 與 `url_chain` 累積）、`browser::render_process_host::check_request`、`browser::web_contents::start_navigation`（`RequestMode::Navigate`、`RequestDestination::Iframe`、`has_user_activation` 條件）。第一次執行時 1 個未抓到（`a later same-origin hop resets an earlier downgrade`：redirect 鏈在 `same-site` 後接 `same-origin` hop 未覆蓋），補上單元測試後 44/44 全抓到；先前 `docs/test-gaps.md` 記為等價的 `RequestDestination::Iframe` 也已由 `loaders::fetch_metadata_headers_on_navigations_and_subresources` 抓到並從 `docs/test-gaps.md` 移除。
- **視窗與量測工具**：第 1 段未動視窗層、renderer 啟動、trace、`base::census` 或 CDP 方法，不跑 `scenarios --window` 與量測工具測試。
- **不穩定的測試／本機觀察**（Windows 11）：
  - `browser` 的 `renderer_process::a_renderer_process_that_ran_out_of_its_memory_is_told_apart`：在開發機上以 `ExitStatus(3221225794)`（`0xC0000142` `STATUS_DLL_INIT_FAILED`、`out_of_memory: false`）失敗（同機 `shell` 的 `renderer_sandbox_windows` 13 個全部通過；該測試改用 `it-*.exe` 測試執行檔搭 256 MiB 上限）。與本階段改動無關，待與 Windows 環境或 CI 核對。
  - `shell` 的 `devtools_log::a_new_window_a_click_doesnt_open_is_logged_at_the_document`：在 `load()` 後未先等第一幀（如 `Page.captureScreenshot`）即送 `Input.dispatchMouseEvent`，在本機 DX12 初始化耗時 ~480 ms 下必逾時（30 s 無 `Log.entryAdded`）。屬既有測試的時間競態，與本階段改動無關。
- **跑過的**：
  - 第 1 段：`cargo test -p protocol`（20 + 13）、`cargo test -p net`（148 + 178）、`cargo test -p browser --lib`（53）、`cargo test -p browser --test it loaders::`（2）全過；`cargo test --workspace --no-fail-fast` 共 5155 通過、2 失敗（見上「本機觀察」）、2 忽略；`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 通過；`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`（449 份文件）全過；所有變更檔案確認為 LF 行尾。

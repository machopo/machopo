# RFC 0221 的進度：Cookie 協定補齊與 `Clear-Site-Data`

- 開始日期：2026-12-16
- 完成日期：2026-12-16（macOS Apple Silicon）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`SameSite` 2 分鐘 `Lax-allowing-unsafe`、Cookie `Priority`（解析／SQLite v2／6 輪配額淘汰）與 CDP 讀寫 | ✅ 完成 | 2026-12-16 |
| 第 2 階段：`Clear-Site-Data` 標頭解析與 `net` 內子系統清除（`CookieJar`、`HttpCache`＋`A→B→A` 跨站祖先標記、`AcceptChStore`、`ClearSiteDataDelegate`） | ✅ 完成 | 2026-12-16 |
| 第 3 階段：`StoragePartition` `"storage"` 與存活 renderer 記憶體快取清除、WPT 納管與文件收尾 | ✅ 完成 | 2026-12-16 |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| `SameSite` 2 分鐘 `Lax-allowing-unsafe` | 0s／119s／120s 放行與 121s 拒絕、時鐘回撥不放行、顯式 `Lax`／`Strict` 與 `CrossSite` 拒絕、同值覆寫保留建立時間／異值重置、WPT `cookies/samesite/` | `cargo test -p net`、`python3 scripts/test.py wpt --no-build --processes 4 cookies/samesite/` |
| Cookie `Priority` 與 CDP | 大小寫與重複屬性解析、SQLite v1→v2 遷移與非法 `priority` 列略過、6 輪淘汰順序（非 `Secure` `High` 早於 `Secure` `Medium`）與 `30/50/70` 配額、CDP `Network`/`Storage` 讀寫與非法值拒絕 | `cargo test -p net`、`cargo test -p shell --test it -- devtools_cookies` |
| `Clear-Site-Data` 標頭與 `net` 子系統 | RFC 8941 Structured List 解析、可信來源／credentials／`TrustedParams` 閘控、`Set-Cookie` 雙向順序、redirect 與 401 Basic retry 重刷 `Cookie`、CHIPS 分區隔離與 SQLite 持久刪除、`HttpCache` 記憶體＋磁碟選擇性清除＋`A→B→A` `x_` 雙重分區＋進行中單鍵 `Recorder` 作廢、第一方 `Accept-CH` 清除與第三方保護、`ClearSiteDataDelegate` | `cargo test -p site`、`cargo test -p net --test it -- clear_site_data` |
| `StoragePartition`、記憶體快取與跨行程整合 | `Cx::clear_loaded_images_for_origin`、`Cx::storage_area_changed` 無事件清空 `sessionStorage`、`WebFontStore::clear_loaded_cache_for_origin`、`IndexedDbEngine::delete_for_storage_key`（中止活躍／排隊交易與升級、關連線、立即撤銷存活與退休 `Blob` lease 並刪檔／`Catalog`、不動未使用目錄）、`DomStorageContext::clear_for_storage_key`（立即刪 SQLite、取消待寫 batch、清空多頁 `sessionStorage`、無事件同步與關閉後不掛死）、`LiveRendererGate::broadcast`、`window.close()` 送出前沖刷跨程序 `postMessage`、真實多程序＋磁碟重開 `Clear-Site-Data: "*"` 端到端測試、WPT `clear-site-data/` 9 份納管 | `cargo test -p dom --test it -- images::clear_loaded storage::browser_silent_clear`、`cargo test -p dom_js --test it -- remote_message`、`cargo test -p renderer --lib -- web_fonts::tests::clear_loaded`、`cargo test -p indexed_db --test it -- delete_for_storage_key`、`cargo test -p browser --lib -- dom_storage::tests::clear_for_storage_key storage_partition::tests::live_renderer_gate_broadcast`、`cargo test -p shell --test it -- clear_site_data`、`python3 scripts/test.py wpt --no-build --processes 4 clear-site-data/` |

## 做過的檢查

- **Workspace 測試（2026-12-16，macOS Apple Silicon）**：
  - `cargo test --workspace --no-fail-fast -- --test-threads=8`：所有改動 crate 100% 通過——`site`（27 lib + 17 it）、`net`（200 lib + 217 it）、`protocol`（82 lib + 20 it + 6 `compile_fail` doctest）、`dom`（32 lib + 358 it）、`dom_api`（68 lib + 267 it）、`dom_js`（10 lib + 938 it）、`dom_wasm`（14 lib）、`renderer`（299 lib）、`indexed_db`（23 it）、`browser` lib（260 lib）、`shell`（122 lib + 14 bin + 1,057 it，含真實多程序＋磁碟重開 `clear_site_data` 端到端測試）；整個 workspace 唯一失敗為既有非相關之本機 macOS `browser::renderer_process::a_process_that_doesnt_read_is_ended_as_not_responding`。
- **本機 WPT（2026-12-16）**：
  - `python3 scripts/test.py wpt --no-build --processes 4 clear-site-data/ cookies/samesite/`：**197/197** checks 符合預期（0 unexpected，31 份測試含納管之 9 份 `clear-site-data/`［39 subtests 全過，包含 `clear-cache.https.html` 13/13 與 `clear-cache-partitioning.tentative.https.html` 10/10］與 22 份 `cookies/samesite/`）。
- **邊界壓力測試與探索（2026-12-16）**：
  - `python3 scripts/test.py boundary`：**69 run, 0 unexpected**。
  - `python3 scripts/test.py boundary --no-build --explore 20`：**20 run, 0 unexpected（20 pass）**。
- **Mutation Test（三階段合計 42/42 caught，0 missed；暫存 spec 均已刪除）**：
  - 第 1 階段（13 個 mutants：`canonical_cookie.rs`、`parsed_cookie.rs`、`cookie_monster.rs`、`sqlite_persistent_cookie_store.rs`、`automation_cookies.rs`）：**13/13 caught**。
  - 第 2 階段（14 個 mutants：`clear_site_data.rs`、`cookie_jar.rs`、`http_cache/{key,mod,disk}.rs`、`url_loader.rs`、`site/src/lib.rs`）：**14/14 caught**。
  - 第 3 階段（15 個 mutants：`dom/src/{image,storage}.rs`、`dom_api/src/history.rs`、`renderer/src/web_fonts.rs`、`indexed_db/src/{engine,context}.rs`、`browser/src/{dom_storage,storage_partition}.rs`、`net/src/clear_site_data.rs`）：**15/15 caught**。
- **靜態與文件檢查（2026-12-16）**：
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`python3 scripts/protocol_overview.py --check`、`python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`［684 docs］）：全數通過。
- **實作期間發現並修正的額外缺陷**：
  1. `crates/net/src/url_loader.rs`：401 Basic challenge retry 原先重用初始 `sent` 的舊 `Cookie` 標頭，導致 401 回應帶 `Clear-Site-Data: "cookies"` 後重送仍帶已刪除 cookie；已改為重送前剝除舊 `Cookie` 標頭並重新查詢 `CookieJar`。
  2. `crates/dom/src/message.rs` ＋ `crates/dom_api/src/history.rs`：WPT `clear-cache-partitioning.tentative.https.html` 第 6 個子測試揭露跨站 popup 連續執行 `window.opener.postMessage(...); window.close()` 時，因跨程序 `postMessage` 排在送出端佇列而 `window.close()` 立即送 `RequestClose` 拆掉分頁導致訊息遺失；已改為送出 `FrameNavigation::Close` 前無重入 JS 地沖刷佇列中的跨程序 `postMessage`，修復該測試（10/10 全過）與 OAuth popup 常見回傳模式。
  3. `crates/browser/src/dom_storage.rs` ＋ `crates/indexed_db/src/context.rs`：mutation test 前置基線揭露 `DomStorageContext` 關閉時 `_end` 早於 `tasks` 釋放且 `clear_for_storage_key` 未先檢查 `closed`，可能遺失最後一筆 `done` 回呼；已補上 `closed` 守衛、關閉前排空未處理之清除回呼與正確釋放順序。

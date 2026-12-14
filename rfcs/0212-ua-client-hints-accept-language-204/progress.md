# RFC 0212 的進度：User-Agent Client Hints、`Accept-Language`、HTTP `204`／`205` 導覽與 `MouseEvent.screenX/Y`

開始日期：2026-12-14
完成日期：2026-12-14（Windows 11 x86_64）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`site::user_agent` 單一來源與 11 個 HTTP `ch-ua*` features、`net::client_hints` 有界 `AcceptChStore` 與逐跳附掛、`browser` `LoaderParams`／`net::LoadOptions` 委派接線 | 完成 | 2026-12-14 |
| 第 2 階段：`ch-ua-high-entropy-values` 與 `NavigatorUAData`（`dom`/`dom_api`/`dom_js`）、HTTP `204`／`205` 導覽保留原文件（複用 `RendererMsg::NavigationDropped` 與自動化收尾）、`UpdateScreenRects.view_screen_rect` 與 `MouseEvent.screenX/Y` | 完成 | 2026-12-14 |
| 第 3 階段：雙模式跨行程 OOPIF E2E、WPT 收斂（含修正 sandboxed iframe opaque origin 抑制高熵提示）、`about:demo` 與情境、全 workspace／邊界壓力／突變測試與文件收尾 | 完成 | 2026-12-14 |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| 單一來源 UA Metadata 與 12 個 UA-CH Permissions Policy features | Chrome 里程碑與 `Cargo.toml` `v8` 主版號一致、Chromium GREASE 三品牌演算法、11 個 `ClientHint` RFC 8941 序列化、`parse_accept_ch_response`（合併、大小寫、空值、畸形輸入無 panic）、`Accept-Language` q-value 格式化，以及 11 個 HTTP `ch-ua*`＋JS `ch-ua-high-entropy-values` 共 16 個 feature 的預設 allowlist 與繼承 | `cargo test -p site`（24 unit + 17 integration，41/41） |
| 有界 `AcceptChStore`、逐跳標頭附掛與 Browser 跨源委派 | 可信 vs 不可信 URL 閘門、`Accept-Language` 作者覆寫保護、CORS preflight 不觸發且不附掛、`MAX_ACCEPT_CH_ORIGINS = 1_024` LRU 淘汰、主框架可信非 204／205 回應寫入與空值清除、子資源與 iframe 不污染快取、跨源 `Permissions-Policy`＋`<iframe allow>` 委派、sandboxed iframe `opaque_origin` 抑制預設 `self` 高熵提示、跨源 redirect 逐跳重算，以及 HTTP cache `Vary` | `cargo test -p net`（189 unit + 204 integration，393/393，含 `client_hints` 2 unit + 5 integration）、`cargo test -p browser --test it navigation::permissions_policy::client_hints_delegated_across_origins_by_header_and_iframe_allow` |
| JS `[SecureContext] NavigatorUAData` 與政策閘門 | 安全／非安全環境下 `Window`、`DedicatedWorker`、`SharedWorker` 的暴露與隱藏、`[SameObject]` 與 `--expose-gc` 強制 GC 存活、`brands` `FrozenArray` 快取、`toJSON()`、`getHighEntropyValues()` 全 8 項鍵與未知鍵忽略／iterable 錯誤 reject、`ch-ua-high-entropy-values=()` 政策阻擋、`dom_api` 介面表與 `dom_wasm` WIT 零擴張 | `cargo test -p dom_js --test it user_agent_data`（3/3）、`cargo test -p dom_js --test it permissions_policy`（4/4）、`cargo test -p dom_api --test it table`、`cargo test -p dom_wasm --test it wit` |
| HTTP `204`／`205` 導覽保留原文件與自動化收尾 | 主框架與子 frame 204／205 保留原文件與 session history、還原 `visible_url()`、保留 `Set-Cookie` 且不寫入 `Accept-CH`、複用既有固定 25-byte `RendererMsg::NavigationDropped`（零新增 IPC 變體）與跨行程 `RemoteFrameLoading(false)` 解除父頁 `load` 阻塞且不發 `iframe.onload`、`Page.navigate` 回報 `net::ERR_ABORTED` 且 `Machopo.waitForLoad` 不掛起 | `cargo test -p browser --test it http_204_and_205`、`cargo test -p browser --test it site_per_process::oopif_http_204_and_205`、`cargo test -p shell --test it automation_pipe::http_204_and_205_navigate_returns_aborted_and_does_not_hang_wait_for_load` |
| `UpdateScreenRects.view_screen_rect` 與 `MouseEvent`／`PointerEvent`／`WheelEvent` `screenX/Y` | 固定 16-byte `view_screen_rect: RectF` 維持全線材有界與零新增 `legacy_unbounded`、`BrowserView` 疊加視窗螢幕座標與工具列偏移、各類滑鼠／指標／滾輪事件 `screenX/Y` 反映內容區螢幕原點（無 rect 時回退 `0`） | `cargo test -p protocol`（61 unit + 19 integration + 6 doc-test，86/86）、`cargo test -p dom_js --test it ui_events::mouse_pointer_and_wheel_screen_coords_use_view_screen_rect`、`cargo test -p shell --test it browser_view::mouse_pointer_and_wheel_screen_coords_include_window_and_chrome_offset` |
| 雙模式跨行程 OOPIF E2E、`about:demo` 與情境 | `http://localhost` → `http://127.0.0.1` 跨站雙模式（`in_process` 與真多行程 `multi_process`）端對端驗證 `Accept-Language`、`Sec-CH-UA*` 跨源委派、`navigator.userAgentData` 與 `ch-ua-high-entropy-values=(self)` 限制、跨行程 `/204` iframe 解除父頁 `load`；`about:demo` `#ua-client-hints-demo` 與 `permissions-policy`／`ua-client-hints` 兩份情境 | `cargo test -p shell --test it site_per_process::oopif_client_hints_user_agent_data_and_204`（2/2）、`python3 scripts/test.py scenarios permissions-policy ua-client-hints`（2/2） |
| WPT | 納管 `ua-client-hints/`、`client-hints/permissions-policy/` 與 7 份 UA-CH 測試（`sec-ch-ua.http.html`、`sec-ch-ua.https.html`、`sec-ch-quotes.https.html`、`accept-ch.wildcard.https.sub.html`、`accept-ch-malformed-header.https.html`、`accept-ch/non-secure.http.html`、`sandbox/iframe.https.html`）；刪除 2 份完全轉綠之既有 `.ini`（`workers/WorkerNavigator_userAgentData.https.html.ini`、`initial-empty-document/window-open-204-fragment.html.ini`）；更新 3 份 `.ini`（`fetch/api/basic/accept-header.any.js.ini`、`initial-empty-document/iframe-src-204-fragment.html.ini`、`xhr/send-accept-language.htm.ini`） | `python3 scripts/test.py wpt --processes 8 ua-client-hints/ client-hints/ permissions-policy/ workers/WorkerNavigator_userAgentData.https.html fetch/api/basic/accept-header.any.js xhr/send-accept-language.htm html/browsers/browsing-the-web/navigating-across-documents/initial-empty-document`（302 項檢查：260 subtests + 42 tests，0 非預期） |
| 全 workspace、邊界壓力與規則檢查 | 格式、clippy、全 workspace 單元／整合／doctest、process 邊界壓力測試 65 情境＋20 筆探索 seed、`protocol_overview --check` 與全部 7 項 `sanity.py` | `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace --no-fail-fast`（70 binary 合計 7,464/7,464 通過，詳見下節）、`python3 scripts/test.py boundary`（65/65 符合預期）與 `--explore 20`（20/20 符合預期）、`python3 scripts/protocol_overview.py --check`、`python3 scripts/sanity.py {deps,spans,boundary,unsafe,tests,numerics,docs}`（660 份文件通過） |

## 做過的檢查

### Mutation test（合計 30/30 全數抓到；暫存 TOML spec 已依流程刪除）

- **第 1 階段（15/15，`crates/site`、`crates/net`、`crates/browser`）**：涵蓋 GREASE 品牌清單、`ClientHint` 標頭格式化、`parse_accept_ch_response`、`format_accept_language`、`AcceptChStore` LRU 上限與空值清除、可信 URL 閘門、`Accept-Language` 作者覆寫保護、CORS preflight 隔離、主框架寫入與 204 忽略、`PermissionsPolicy` 跨源委派與 Browser `LoaderParams` 接線。期間第 8 條（`add_headers overwrites author Accept-Language`）揪出 `test_server::Request::header` 僅檢驗第一筆標頭的測試盲點，補驗全部 `accept-language` 標頭列後 15/15 全數抓到。
- **第 2 階段（13/13，`crates/site`、`crates/dom_api`、`crates/browser`、`crates/renderer`、`crates/shell`）**：涵蓋 `ChUaHighEntropyValues` 預設 allowlist、`NavigatorUAData` 低熵／高熵鍵與 `ch-ua-high-entropy-values` 閘門、HTTP `204`/`205` 不 commit／`take_navigation` 清除／`NavigationDropped` 擴大至主框架／跨行程 `RemoteFrameLoading(false)`／`automation_session` `net::ERR_ABORTED` 與解除 `waitForLoad`，以及 `UpdateScreenRects.view_screen_rect` 與 `dom_api::input` 座標加總。期間原第 9 條揪出 `web_contents.rs` 中額外清除 `shown_navigation` 為死碼（`take_navigation` 移除後 `visible_url()` 已自動回退 `committed_url`），已刪除冗餘並改驗 `take_navigation` 清除路徑後 13/13 全數抓到。
- **第 3 階段（2/2，`crates/net`、`crates/browser`）**：針對 WPT `client-hints/sandbox/iframe.https.html` 揪出之 sandboxed iframe opaque origin 漏洞（未帶 `allow-same-origin` 之 `<iframe sandbox="allow-scripts">` 誤將同源高熵提示送出），補上 `ClientHintPolicy::ChildNavigation.opaque_origin` 與 `SandboxFlags::ORIGIN` 接線，2/2 突變（強制 `opaque_origin = false` 與跳過 `&Origin::new_opaque()` 評估）全數抓到。

### 全 workspace、WPT、情境與邊界壓力核對（2026-12-14，Windows 11 x86_64）

- `cargo fmt --all -- --check` 通過；`cargo clippy --workspace --all-targets -- -D warnings` 0 警告通過。
- `cargo test --workspace --no-fail-fast` 初跑 70 個測試 binary 中 7,460 通過（3 ignored）、4 失敗（皆為 `shell` 1,032 支測試全速併發下的既有計時／本地連線競爭測試：`automation_pipe::discovery_tells_of_the_tabs`、`automation_pipe::the_profiler_samples_the_pages_script`、`blob_registry::blob_stream_and_text_stream_multi_process`、`blob_registry::truncated_file_blob_fails_cleanly_across_all_consumers`）；單獨循序重跑 4 支均在 8.02 秒內通過，合計 7,464/7,464 通過。
- `python3 scripts/test.py scenarios permissions-policy ua-client-hints`：2/2 通過。
- `python3 scripts/test.py wpt --processes 8` 涵蓋所有相關目錄與 3 份修訂 `.ini`：302 項檢查（260 subtests + 42 tests），0 非預期；`xhr/send-accept-language.htm` 維持預期 `FAIL` 僅因 `hyper` HTTP/1.1 送出小寫 `accept-language`（與既記 `navigator.any.js` 相同限制）。
- `python3 scripts/test.py boundary`：整套 65 個情境初跑 64 個一次符合預期，`port-messages-past-the-limit` 初跑成長 129 MiB 觸線 1 MiB 跳出 `browser-memory`（單獨重跑成長 110 MiB，符合預期，65/65 符合預期）；`--explore 20` 20/20 符合預期（9 pass、6 既有 `SrcdocOfUnknownFrame`、5 既有 `DetachUnknownFrame`，0 新異常）。
- `python3 scripts/protocol_overview.py --check` 與全部 7 項 `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 660 份文件）通過；所有修改／新增檔案均為 LF 換行、`crates/dom_wasm/wit/machopo-dom.wit` 零變動、`Cargo.lock` 零新增外部 crate。
- 因本 RFC 新增 `dom::NavigatorUAData` GC 物件型別，merge 回 `main` 後須於 GitHub Actions 手動觸發 `nightly.yml`（選 `gc`）驗證 GC，並於本地執行 `cargo clean`。

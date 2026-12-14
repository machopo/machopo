# RFC 0212 進度紀錄

- 目標分支：`0212`
- 平台：Windows 11（x86_64）

## 階段進度

- [x] **第 1 階段**：`site::user_agent` 單一來源 UA Metadata 與 11 個 HTTP `ch-ua*` Permissions Policy features、`net::client_hints` 有界 `AcceptChStore` 與 `url_loader.rs` 逐跳附掛、`browser` `LoaderParams`／`net::LoadOptions` 委派接線（2026-12-14 完成）。
- [x] **第 2 階段**：`ch-ua-high-entropy-values` 與 `NavigatorUAData`（`dom`/`dom_api`/`dom_js`）、HTTP `204`/`205` 導覽保留原文件（複用 `RendererMsg::NavigationDropped` 與 `automation_session` 收尾）、`UpdateScreenRects.view_screen_rect` 與 `MouseEvent.screenX/Y`（2026-12-14 完成）。
- [ ] **第 3 階段**：跨行程 OOPIF 端對端測試、WPT 收斂、`about:demo` 與情境、全 workspace 與 mutation test、更新 `docs/limitations.md` 與相關 README。

## 做過的檢查

### 第 1 階段（2026-12-14）
- `cargo test -p site`：24 unit + 16 integration 全過（含 V8 里程碑比對、GREASE 三品牌演算法、11 個標頭序列化、`Accept-Language` q-value、`parse_accept_ch_response` 與 11 個 `ch-ua*` Permissions Policy 測試）。
- `cargo test -p net`：189 unit + 204 integration 全過（含新增 `client_hints` 5 支整合測試與 2 支 unit 測試：可信 vs 不可信 URL、`Accept-Language` 作者覆寫保護、CORS preflight 隔離、主框架 `Accept-CH` 記憶／204 忽略／空值清除／重導更新、跨源委派與重導重算、HTTP Cache `Vary`）。
- `cargo test -p browser`：195 unit + 373 integration 全過（含新增 `navigation::permissions_policy::client_hints_delegated_across_origins_by_header_and_iframe_allow` 驗證主框架 `Accept-CH` + `Permissions-Policy` + `<iframe allow>` 跨源委派）。
- `cargo test -p protocol`：61 unit + 19 integration + 6 doc-test 全過。
- `cargo test -p dom_js --test it permissions_policy`：4 integration 全過（同步更新 `features()`／`allowedFeatures()` 斷言）。
- `python scripts/sanity.py {deps,spans,boundary,unsafe,tests,numerics}`：6 項全過。
- **第 1 階段 mutation test**（`mutate-stage1.toml`）：15/15 全數抓到並還原檔案（期間第 8 條 `add_headers overwrites author Accept-Language` 揪出 `test_server::Request::header` 只驗第一個標頭的測試盲點，補強為檢查全部 `accept-language` 標頭列後抓到）。

### 第 2 階段（2026-12-14）
- `cargo test -p site`：24 unit + 17 integration 全過（新增 `ch_ua_high_entropy_values_default_allowlist_is_all` 驗證 `ChUaHighEntropyValues` 預設 `*`）。
- `cargo test -p protocol`：61 unit + 19 integration + 6 doc-test 全過（`UpdateScreenRects` 新增固定 16-byte `view_screen_rect: RectF`，無新增 `legacy_unbounded`）。
- `cargo test -p dom_js --test it user_agent_data`：3 integration 全過（安全／非安全 `Window`、`DedicatedWorker`、`SharedWorker`、`[SameObject]` 與 `gc()` 存活、`brands` `FrozenArray` 快取、`toJSON()`、`getHighEntropyValues()` 全 8 項與未知鍵忽略／iterable／Promise reject、`ch-ua-high-entropy-values=()` 政策閘門）。
- `cargo test -p dom_js --test it mouse_pointer_and_wheel_screen_coords_use_view_screen_rect`：1 integration 全過（`mousemove`/`mousedown`/`mouseup`/`click`/`contextmenu`/`pointer*`/`wheel` 均套用 `view_screen_rect`，與 `window.screenX/Y` 區隔，無 rect 時回退 `0`）。
- `cargo test -p dom_js --test it permissions_policy`、`navigator::` 與 `dom_js --lib templates::`：全過（含 `Navigator.userAgentData`／`WorkerNavigator.userAgentData` `[SecureContext]` 與 Promise 簽章一致性檢查）。
- `cargo test -p browser --test it http_204_and_205`、`oopif_http_204_and_205` 與 `visible_url::`：全過（Browser／Renderer 主框架 204/205 保留文件、還原 `visible_url()`、不污染 history、保留 `Set-Cookie`；同行程與跨行程 OOPIF `<iframe>` 204/205 解除父頁 `load` 封鎖且不觸發 `iframe.onload`）。
- `cargo test -p shell --test it mouse_pointer_and_wheel_screen_coords_include_window_and_chrome_offset` 與 `http_204_and_205_navigate_returns_aborted_and_does_not_hang_wait_for_load`：全過（實測 `BrowserView` 視窗位置 + tab strip／toolbar 偏移、`Page.navigate` 回報 `net::ERR_ABORTED` 且 `Machopo.waitForLoad` 不掛起）。
- `python scripts/protocol_overview.py --check` 與全部 7 項 `python scripts/sanity.py {deps,spans,boundary,unsafe,tests,numerics,docs}`：全過。
- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 與全 workspace 測試（含同步更新 `browser` 204 不觸發 `iframe.onload`、`dom_api::table` 與 `dom_wasm::wit` 新介面 `NavigatorUAData` 預期；`shell` 全速併發下的 3 筆既有時序／行程測試個別重跑均通過）：全過。
- **第 2 階段 mutation test**（`mutate-stage2.toml`）：13/13 全數抓到並還原檔案（期間原第 9 條揪出 `web_contents.rs` 中 `shown_navigation = None` 為冗餘碼——`take_navigation` 移除後 `visible_url()` 已自動回退 `committed_url`——已刪除冗餘並改驗 `take_navigation` 清除路徑）。

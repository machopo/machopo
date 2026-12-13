# RFC 0210 的進度：Permissions Policy 與 RFC 8941 Structured Headers 底座

開始日期：2026-12-13
完成日期：2026-12-13（Windows 11）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`crates/site` RFC 8941 解析器與 Permissions Policy 核心引擎 | 完成 | 2026-12-13 |
| 第 2 階段：有界 IPC 線材、Browser `FrameTree` 權威繼承與 `cross-origin-isolated` 接線 | 完成 | 2026-12-13 |
| 第 3 階段：`HTMLIFrameElement.allow`、JS `PermissionsPolicy` 介面、`geolocation`／`screen-wake-lock`／`sync-xhr` 接線與收尾 | 完成 | 2026-12-13 |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| RFC 8941 與 Permissions Policy 核心 | 無 panic 解析（Dictionary／List／Inner List／Token／String／Boolean／Integer／Parameters、重複 key 與畸形輸入）、`OriginWithPossibleWildcards` 標頭子網域萬用字元與 `<iframe allow>` 拒收、四欄 `Allowlist`、§7.3 繼承矩陣與 `iframe.permissionsPolicy` 查詢 | `cargo test -p site`（33/33） |
| 有界線材與 `FrameTree` 權威繼承 | `WirePolicyDeclaration`／`WireContainerPolicy`／`WirePermissionsPolicy` `#[derive(MaxWireLen)]` 零 `legacy_unbounded`、違規線材觸發 `BadMessageReason::InvalidFramePolicy`（`SenderChecked`，於 `bad_messages.rs` 補列並修補 `FakeRenderer` 記錄 UI thread 壞訊息）、`resolve_owner_child_token` 補齊跨行程 `Local` 父行程驗證防 OOPIF 竄改自身政策／`srcdoc`／自我 detach、Browser 權威解析與繼承（含 `about:blank`／`about:srcdoc`／`data:`／`blob:`／`sandbox` 自導覽剝除 `matches_opaque_src`／popup／error page）、`crossOriginIsolated` 接線與規則 9 零父端 allowlist 外洩 | `cargo test -p protocol --lib`（59/59）、`cargo test -p browser`（lib 196/196 + it 全通過，含 `bad_messages`、`compromised_oopif_child_cannot_mutate_own_policy_srcdoc_or_detach_itself` 與 `navigation::permissions_policy`）、`python3 scripts/sanity.py boundary`、`python3 scripts/protocol_overview.py --check` |
| DOM／JS 介面與功能閘門 | `PermissionsPolicy` WebIDL 介面（無法 `new`、`[SameObject]`、不含已棄用 `featurePolicy`）、`HTMLIFrameElement.allow` 反射、強制 `--expose-gc` 保活、動態 `iframe.permissionsPolicy` 與初始 `about:blank` 繼承、`DidChangeFramePolicy` 未變節流與導覽前保序、`geolocation`／`screen-wake-lock`／`sync-xhr`（驗證阻擋時零網路呼叫）、`dom_api` 介面表與 `dom_wasm` WIT 凍結零擴張 | `cargo test -p dom_js --test it permissions_policy`（4/4）、`cargo test -p dom_api --test it table`（16/16）、`cargo test -p dom_wasm --test it wit`（9/9） |
| 跨行程 OOPIF 與情境 | `a.test` → `b.test` 跨站 OOPIF（`in-process` 與真多行程 `multi-process`）HTTP `Permissions-Policy` header + `<iframe allow>` 委派與 `sync-xhr` 實測；`about:demo` `#permissions-policy-demo` 展示區與 `permissions-policy` 情境 | `cargo test -p shell --test it site_per_process::oopif_permissions_policy`（2/2）、`python3 scripts/test.py scenarios permissions-policy`（1/1） |
| WPT | 納管 `permissions-policy/{idlharness.window.js,historical.html,historical-feature-policy-header.html}`（49/49 全過）；刪除 5 份完全轉綠之既有 `.ini`（`xhr/sync-xhr-supported-by-permissions-policy.tentative.html`、`xhr/xmlhttprequest-sync-default-permissions-policy.tentative.sub.html`、`screen-wake-lock/wakelock-supported-by-permissions-policy.html`、`html/cross-origin-embedder-policy/cross-origin-isolated-permission-iframe.https.window.js` 與解除停用之 `shared-array-buffers/window-failure.https.html`）；更新 `cross-origin-isolated-permission-worker.https.window.js.ini`（2 項 `dedicated_worker` 轉綠，餘 2 項為無 Service Worker）；更新 `screen-wake-lock` iframe 測試改因缺 `test_driver.set_permission` 停用；全目錄複驗無回歸 | `python3 scripts/test.py wpt --no-build permissions-policy geolocation/... screen-wake-lock/... xhr/... html/cross-origin-embedder-policy/... html/infrastructure/.../window-failure.https.html html/dom/reflection-embedded.html`（9,542 項檢查，0 非預期）、`python3 scripts/test.py wpt --no-build --processes 8 html/cross-origin-embedder-policy geolocation screen-wake-lock`（786 項檢查，0 非預期） |
| 全 workspace 與規則檢查 | 全 workspace 建置、格式、clippy、單元／整合／doctest 與全部 `sanity.py` 規則檢查 | `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace --no-fail-fast`（70 個測試 binary 合計 7,402/7,402 通過，詳見下節）、`python3 scripts/sanity.py {deps,spans,boundary,unsafe,tests,numerics,docs}`（653 份文件通過） |

## 做過的檢查

### Mutation test（合計 37/37 全數抓到；暫存 TOML spec 已依流程刪除）

- **第 1 階段（12/12，`crates/site`）**：涵蓋 `structured_headers.rs` 重複 key、尾逗號、inner list 分隔符、大小寫 key，以及 `permissions_policy.rs` wildcard 邊界／拒收路徑與 `<iframe allow>` 禁用、重複 feature 先到勝出、單調不可擴權、父端顯式 header 約束、`SelfOnly` 預設拒跨源、opaque origin 不輸出 `"null"`。初次執行時 `sf-uppercase-key-accepted` 抓出測試缺口（原僅測全大寫 `"UPPER=1"`，漏測首字大寫 `"Upper=1"` 與 `"A=1"`），補測試後 12/12 全數抓到。
- **第 2 階段（10/10，`crates/protocol`、`crates/browser`）**：涵蓋線材拒收 wildcard／重複 feature／非正規 `matches_all`、`FrameTree` 建立與更新驗證、pending policy 寫入、opaque `'src'` 自導覽剝除、HTTP header 解析、`crossOriginIsolated` 閘門與 committing 記錄，10/10 一次抓到。
- **第 3 階段（10/10，`crates/dom_api`）**：涵蓋 `iframe_container_origin` 的 `srcdoc`／`sandbox` 分支、`allowsFeature` 未知 feature 與無效 origin、導覽前 `sync_iframe_frame_policy` 排序與未變節流、初始 `about:blank` 容器政策傳遞，以及 `geolocation`、`screen-wake-lock`、`sync-xhr` 三道功能閘門。初次執行時 `sync-xhr-skips-permissions-policy` 抓出測試缺口（原 `Page` 未掛載 `LoadSink` 致預設 `fetch_sync` 亦拋 `NetworkError`），於 `crates/dom_js/tests/it/permissions_policy.rs` 補上計數 `CountingSyncXhrSink` 驗證阻擋時零網路呼叫且重開後成功回傳 200 後，10/10 全數抓到。
- **Rebase 後補強（5/5，`crates/browser`、`crates/protocol`，2026-12-14）**：涵蓋 `resolve_owner_child_token` 的 `LocalLookup::Current` 父行程驗證（同時由單元測試與跨行程 OOPIF 整合測試各抓到）、保留 main frame `DetachMainFrame` 行為，以及 `bad_messages.rs` 新增兩筆 `InvalidFramePolicy` 列對未知 feature 與容器子網域萬用字元的攔截，5/5 全數抓到。

### 全 workspace 測試與收尾核對（2026-12-13，Windows 11）

- `cargo fmt --all -- --check` 通過；`cargo clippy --workspace --all-targets -- -D warnings` 0 警告通過。
- `cargo test --workspace --no-fail-fast` 初跑 70 個測試 binary 中 7,400 通過、2 失敗（皆為 `shell` 高負載並行下的既有計時測試 `automation_pipe::a_client_not_reading_doesnt_hold_machopo_up` 與 `automation_pipe::the_profiler_samples_the_pages_script`）；單獨複跑兩支均在 3.93 秒內通過，合計 7,402/7,402 通過。
- 全部 `scripts/sanity.py` 子命令（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）與 `scripts/protocol_overview.py --check` 通過；所有修改檔案均為 LF 換行、`crates/dom_wasm/wit/machopo-dom.wit` 零變動、`Cargo.lock` 零新增外部 crate（僅新增 workspace 內部 `dom_js` dev-dependency 邊 `site`）。
- 因本 RFC 新增 `dom::PermissionsPolicy` GC 物件型別，merge 回 `main` 後需於 GitHub Actions 手動觸發 `nightly.yml` 驗證 GC（`matrix`／`fuzz`）。

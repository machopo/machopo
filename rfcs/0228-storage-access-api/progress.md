# RFC 0228 的進度：Storage Access API 與第三方 Cookie 授權例外

- 開始日期：2026-12-17
- 完成日期：2026-12-17
- 驗證平台：macOS（Apple Silicon）

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 持久化與政策 | `ContentSettings` schema v2、v1→v2 升級保留 popups、雙 schemeful site `(embedded_site, top_level_site)` 持久化、30 天 Allow 過期與實體清理、Deny 永久保存、opaque 拒絕 | `cargo test -p browser --lib content_settings` |
| 網路與標頭 | `net::StorageAccessPolicy`、`SameSite=None; Secure` 選擇性解鎖（絕不放寬 `Lax`/`Strict`）、即時撤銷、`StorageAccessHopKind`（`Subresource` 同源／`Navigate` Browser 驗證／`WebSocket` 跨 port）、`Sec-Fetch-Storage-Access`、`inactive`/`active` `Origin` 附掛與跨源轉址 `null` 污染、`Activate-Storage-Access`（`retry` 單次繞過快取重試與跨源轉址清除、`load`）、HTTP cache `Vary` | `cargo test -p net` |
| DOM 與協定 | JS-only `Document.prototype.{hasStorageAccess, requestStorageAccess}`（零 `dom_wasm` WIT 變動）、non-fully-active / 非安全 / opaque / sandbox 檢查、detach Promise 清理、全有界 `MaxWireLen` IPC 與 `BadMessageReason::InvalidStorageAccessRequest`（`SenderChecked`） | `cargo test -p dom_wasm --test it wit`、`cargo test -p dom_js --test it storage_access`、`cargo test -p protocol`、`cargo test -p browser --lib bad_message` |
| Browser 狀態機 | OOPIF 跨站隔離、無頭 fail-closed、互動提示（Dismiss / Allow / Deny）、撤銷與重授權隔離不復活、同源自身與同站父發起導覽／reload 及 Dedicated Worker 繼承、`A → B → A` 免提示、`Activate-Storage-Access: load` | `cargo test -p browser --test it storage_access` |
| 網址列 UI 與氣泡 | `Omnibox` 右側 `24×24` 鑰匙圖示與待決強調色圓點、與 popup 圖示並列、Horizontal／Sidebar 與 Light／Dark 主題、`Position::Absolute` 浮動 `StorageAccessBubble`（詢問與管理模式、即時撤銷、Escape／外部點擊／換頁關閉） | `cargo test -p shell --lib storage_access_bubble`、`python3 scripts/test.py scenarios storage-access` |
| 自動化與 WebDriver | `Machopo.setStorageAccessPermission`、`Machopo.setStorageAccessPrompts`、標準 WebDriver `POST /session/{sessionId}/permissions`（`"storage-access"`）與 `POST /session/{sessionId}/machopo/permissions/reset` | `cargo test -p driver --lib`、`cargo test -p shell --test it set_storage_access_permission_and_reset_via_automation_pipe` |
| WPT | 官方 WPT `storage-access-api/` 19 份核心測試（含 `storage-access-headers.tentative.https.sub.window.js`、`idlharness.window.js`、fetch、iframe navigation、WebSocket、Dedicated Worker、ABA 與 sandbox）零 `.ini` 全綠 | `python3 scripts/test.py wpt --no-build --processes 4 storage-access-api/` |

## 做過的檢查

- **Mutation test（三個階段共 58/58 全部抓到，已於記錄後刪除暫存 spec）**：
  - 第 1 階段（`ContentSettings` v2 與 `net` Storage Access／Headers）：20/20 caught（首輪 17/20，補齊 SQLite 過期實體清理、非安全 URL 拒絕 `Activate-Storage-Access` 與無 `Vary` 快取下 `retry` 繞過快取整合測試後全數抓到）。
  - 第 2 階段（`dom_api` 7/7、`net` 1/1、`browser` 12/12）：20/20 caught（首輪抓出兩個真實測試缺口：啟用互動提示後無手勢仍拒絕、以及撤銷後重授權不得因殘留 `LoaderParams` 自動復活，補齊斷言後全數抓到）。
  - 第 3 階段（`driver` 2/2、`net` 6/6、`shell` 10/10）：18/18 caught（首輪抓出自動化 `reset` 與管理氣泡撤銷後須再驗證重授權不復活舊文件狀態，於 `automation_pipe.rs` 與 `tests/scenarios/storage-access.txt` 補齊斷言後全數抓到）。
- **WPT 實測與規範修訂（2026-12-17）**：
  - 連跑兩輪 `python3 scripts/test.py wpt --no-build --processes 4 storage-access-api/` 皆 **19/19 測試、111/111 subtests（130 checks）、0 unexpected results**、零 `.ini` 覆寫。
  - 過程中透過官方 WPT 修正 4 項規範細部：子資源啟用改為嚴格同源、WebSocket 握手採跨 port `(scheme, host)` 比對、允許同站跨源父框架發起的同源子框架導覽保留啟用、以及 `Sec-Fetch-Storage-Access: inactive`/`active` 附掛 `Origin` 與跨源轉址污染為 `null` 並清除 `sa_retry_active`。
  - 另 4 支跨站 OOPIF 測試因跨行程子 frame 於父端首拍 `BeginFrame` 送出 `SubframeGeometry` 前 viewport 為 `0×0` 導致 `test_driver.bless()` 觸發 `element click intercepted`（`--single-process` 下全過），故以 `browser::storage_access` 多行程整合測試涵蓋並記於 `docs/test-gaps.md`。
- **情境與截圖檢視（2026-12-17）**：
  - `python3 scripts/test.py scenarios storage-access`（`mac` 與 `other` 2/2 通過）與 `python3 scripts/test.py scenarios popup-blocker`（2/2 回歸通過）。
  - 真視窗 `python3 scripts/test.py scenarios --window storage-access` 於 macOS Apple Silicon 實機通過（`1 runs, 0 failed`，4 秒），並逐張人工檢視 headless 與真視窗 4 張截圖（`prompt-horizontal.png`、`prompt-sidebar.png`、`manage-allowed.png`、`manage-blocked.png`）：橫式／側邊欄錨定、系統字型排版、圓角陰影、待決強調色圓點與管理模式 Allowed／Blocked 即時切換皆清晰無誤。
- **全 workspace 驗證（2026-12-17，macOS Apple Silicon）**：
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`python3 scripts/protocol_overview.py --check` 與全部 8 項 `python3 scripts/sanity.py`（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`、`tla`；因 `body_collector.rs` 測試結構新增欄位，審閱 `Bodies.tla` 無協定變更後執行 `--update`）全數通過。
  - 全 workspace 測試（`cargo test --workspace` 略過 macOS 既有的 Mach port `qlimit=5` 測試 `a_process_that_doesnt_read_is_ended_as_not_responding`，及全 workspace `--doc` 測試）全數通過（`webdriver::frames_of_another_site_are_worked_in` 單次跑入既有跨行程 OOPIF 首拍 0×0 視口時序競態，整組 `webdriver::` 33/33 通過）。

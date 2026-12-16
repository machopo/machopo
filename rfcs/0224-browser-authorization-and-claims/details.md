# RFC 0224 細節：E1 現行程式碼盤點、19 列無測試清單與設計分析

本文件補充 [`README.md`](README.md) 的實測與原始碼依據（2026-12-17 於 `main` `cb671806` 逐行核對），供各階段實作與審核對照。

## 1. 與 2026-12-12 原始盤點之差異核對

- **已由前期 RFC 解決**：
  - `IndexedDb` → `BeginTransaction` 的 `transaction_id` 全域撞號已於 [RFC 0211](../0211-request-results-and-budgets/README.md)（A1）改為 `TxKey = (ClientId, TransactionId)`（`crates/indexed_db/src/engine.rs`），`docs/limitations.md` 對應條目已移除。
  - `SinkAuth::embeds` 已於 [RFC 0218](../0218-bad-message-guards-and-interleaving/README.md)（A4）接入 `RetiredSet`＋`embed_epoch` ack 屏障；`OriginBound<T>` 與 `RedirectChain` 已於 [RFC 0206](../0206-cross-origin-data-filtering/README.md)（E3）落地於 `crates/browser/src/origin_bound.rs`。
  - `FakeRenderer` 與 `bad_messages`／`site_per_process` 測試骨架已於 [RFC 0205](../0205-boundary-stress-suite/README.md)（K2）建立完成。
- **本次稽核額外發現並納入 E1（`3A`／`2A`）的同類缺口**：
  - `ScriptPaused`（`crates/browser/src/site_instance.rs`）未檢查是否附著 DevTools session 即可停用 hang monitor。
  - `UpdateTitle`、`RequestClose`、`RequestFocus`、`DidReceiveUserActivation`（`crates/browser/src/web_contents.rs`）只驗 `renderer == main_handle`，未驗 `local_root == root_local_token`，在 `a.test → b.test → sub.a.test` 共行程巢狀下可被同行程子 frame 冒充。
  - `UpdateTextInputState.caret_rect`（`crates/shell/src/browser_view.rs`）與 `ScrollRectToVisibleInParent.rect`（`crates/browser/src/web_contents.rs`）未 clamp 至視口／web view。
  - `DidFinishLoad`／`ReftestWaitEnded` 在 `crates/shell/src/automation_session.rs` 與 `crates/shell/src/headless.rs` 未先過 `FrameTree` 驗證即採信原始 `navigation_id`（傳 `u64::MAX` 可永久毒化 `waitForLoad`）。

## 2. 剩餘缺口逐項檔案位置

| 類別 | 項目 | 現行檔案與關鍵位置 | 風險說明 |
| --- | --- | --- | --- |
| DevTools | `DevToolsSessionState` 缺歸屬驗證＋`legacy_unbounded` | `crates/browser/src/web_contents.rs`（`DevToolsSessionState` 分支）、`crates/protocol/src/renderer.rs` | 同分頁跨站 iframe 可覆寫他站 session 狀態；`MAX_BYTES` 未限空項目筆數 |
| DevTools | `DevToolsMessage` `is_main_root` 短路繞過 | `crates/shell/src/browser_view.rs`（`on_contents_event`）、`crates/shell/src/automation_session.rs`（`dispatch_to_client`） | 主 frame renderer 可偽造同分頁跨站 OOPIF session 的 CDP 回覆／事件 |
| DevTools | `DevToolsAttach` 跨站重播任意 JSON 指令 | `crates/bindings/src/devtools.rs`（`session_state`、`parse_state`、`UrlBreakpoints`） | 前站合法持有者可在 `engine` 尾端夾帶任意 CDP 指令於下一個網站執行 |
| DevTools | `ScriptPaused` 無 session 檢查 | `crates/browser/src/site_instance.rs`、`crates/browser/src/hang_monitor.rs` | 任何無 DevTools 的 renderer 可送 `ScriptPaused { paused: true }` 永久關 hang monitor |
| 導覽編號 | `SentTraversal` 未綁定 frame／`local_root` | `crates/browser/src/web_contents.rs`（`SentTraversal`、`take_traversal`）、`crates/browser/src/navigation_controller.rs`（`did_commit_history_same_document`） | 同 renderer 多 frame 可挪用他框 `navigation_id` 覆寫歷史與移動 `current` |
| 導覽編號 | `DidFinishLoad`/`ReftestWaitEnded` 未驗證 `navigation_id` | `crates/shell/src/browser_view.rs`、`crates/shell/src/automation_session.rs`、`crates/shell/src/headless.rs`、`crates/browser/src/frame_tree.rs` | 主 renderer 送 `u64::MAX` 永久毒化 `AutomationSession.loaded` |
| 主框歸屬 | `UpdateTitle`/`RequestClose`/`RequestFocus`/`DidReceiveUserActivation`/`TakeFocus` | `crates/browser/src/web_contents.rs` | 同行程跨站子 frame（`A→B→sub.A`）可冒充主 frame；非焦點框可觸發 `TakeFocus` |
| 宣稱驗證 | `ChangeStorage.url` 未比對 `StorageKey` | `crates/browser/src/dom_storage.rs`、`crates/browser/src/render_process_host.rs` | 可偽造跨源或任意 URL 進同 `StorageKey` 他分頁的 `StorageEvent.url` |
| 宣稱驗證 | `ShowPopupMenu` 座標／字級／寬度未限界 | `crates/browser/src/input_router.rs`、`crates/browser/src/web_contents.rs`、`crates/shell/src/browser_view.rs`、`crates/shell/src/popup_menu.rs` | 可把下拉選單畫到 Browser 網址列／chrome 上方或覆蓋跨源父頁 |
| 宣稱驗證 | `UpdateTextInputState`、`ScrollRectToVisibleInParent`、`HitTestResult` | `crates/shell/src/browser_view.rs`、`crates/browser/src/web_contents.rs`、`crates/browser/src/input_router.rs` | IME 候選窗可畫上 chrome；scroll rect 未驗有限值；hit-test fallback 直接採信父頁任意點 |
| 宣稱驗證 | `sanitize_referrer` 僅限 `RequestDestination::Empty` | `crates/browser/src/render_process_host.rs` | `Worker`/`SharedWorker`/`Audio`/`Video`/`Track`/`Object`/`Embed` 可偽造任意他站 `Referer` |
| FrameSink | `SinkAuth::owned` 永不撤銷＋`fallback_sink` 無逾時 | `crates/browser/src/render_process_host.rs`、`crates/browser/src/web_contents.rs`、`crates/shell/src/browser_view.rs` | 跨站換頁後存活的舊站 renderer 可在新站網址列下持續更新畫面且無限期滯留 |
| 管理 port | 未封鎖 `127.0.0.1` DevTools／WebDriver 管理 port | `crates/net/src/url_loader.rs`、`crates/net/src/http.rs`、`crates/net/src/websocket.rs`、`crates/shell/src/devtools_http_handler.rs`、`crates/driver/src/machopo.rs` | 被攻破的 renderer 可經由 Browser `net` 試探或 DNS rebinding 存取本機管理 port |

## 3. 19 列 `可（沒有測試）` 與額外 `Z5` 假 Renderer 反面測試清單

### A. `inventory.md` 全部 19 列 `可（沒有測試）`

1. `RendererHostMsg::DidChangeOpener`：非 `Current` root 或他站 frame 送訊須忽略。
2. `RendererHostMsg::StopLoading`：非 `Current` 或他站 frame token 須忽略。
3. `RendererHostMsg::HidePopupMenu`：非開啟選單之 `popup_root` 送訊須忽略。
4. `RendererHostMsg::ScrollRectToVisibleInParent`：非所屬 `local_root` 送訊須忽略。
5. `RendererHostMsg::SharedWorkerStarted`：非托管該 worker 之 renderer 送訊須忽略。
6. `RendererHostMsg::SharedWorkerScriptFailed`：非托管該 worker 之 renderer 送訊須忽略。
7. `RendererHostMsg::SharedWorkerGone`：非托管該 worker 之 renderer 送訊須忽略。
8. `RendererHostMsg::CookiesEnabled`：unknown loader／opaque origin／跨源 URL 觸發拒絕並終止 renderer。
9. `RendererHostMsg::IndexedDb` → `AckVersionChange`：非連線擁有者送訊須忽略。
10. `RendererHostMsg::IndexedDb` → `CloseConnection`：非連線擁有者送訊不得關閉他人連線。
11. `RendererHostMsg::IndexedDb` → `CommitTransaction`：非交易擁有者送訊須忽略。
12. `RendererHostMsg::IndexedDb` → `AbortTransaction`：非交易擁有者送訊須忽略。
13. `RendererHostMsg::VisualStateReady`：非被詢問之 renderer 送訊須忽略。
14. `RendererHostMsg::SynchronizeChildVisualProperties`：非子框所屬父 renderer 送訊須忽略。
15. `RendererMsg::PostMessageEvent`：Browser 依目標 frame 權威 origin 過濾不合的 `target_origin`（同步銷帳 `docs/test-gaps.md` 第 16 行）。
16. `RendererMsg::IndexedDb` → `OpResult`：非交易擁有者送 `SubmitOp` 被拒且不得收到他站資料。
17. `RendererMsg::NewWindowCreated` → `Created`：`opener_lock` 不合時強制退回 `noopener`（回覆 `Ignored` 而非 `Created`）。
18. `RendererMsg::UpdateVisualProperties`：非父 renderer 送 `SynchronizeChildVisualProperties` 時不得向子 root 轉發（與 #14 成對）。
19. `RendererMsg::StopFrameLoading`：他站偽造 `StopLoading` 時不得轉發至目標子樹（與 #2 成對）。

### B. 額外 `Z5` 反面測試項目

- `RouteCloseEvent`／`FocusPage`：對非 root proxy 送訊觸發 `RemoteMainFrameRequestOfSubframe`，未知 proxy 靜默忽略。
- `DidFocusRemoteFrame`：未知 proxy 靜默忽略。
- `OpenUrl`／`CreateNewWindow`：被攻破的 sandboxed frame 觸發 `NewTabOfSandboxedFrame`。
- `RequestFocus`／`DidReceiveUserActivation`：非主 frame（含同行程 `A→B→sub.A` 子框）送訊被拒。
- `HitTestResult`：經真實 `FrameTree` 驗證非子 frame proxy 被拒。
- `IndexedDb` → `BeginTransaction`：他 client 盜用別人的 `connection_id` 建交易被拒（`InvalidState`）。
- `PortLaneLeft`：經 `IoThreadHost` 測試非擁有者無法干擾他人 port。
- `machopodriver` HTTP（`crates/driver/src/http.rs`）：拒絕任何帶 `Origin` 標頭的請求。

## 4. `crates/net` 封鎖本機管理 port 的關鍵技術細節

- **IPv4-mapped IPv6 正規化**：Rust 的 `Ipv6Addr::is_loopback()` 對 `::ffff:127.0.0.1` 回傳 `false`；先呼叫 `ip.to_canonical()` 將 IPv4-mapped IPv6 還原為 `IpAddr::V4`，再判 `ip.is_loopback() || ip.is_unspecified()`，即可單一函式涵蓋 `127.0.0.0/8`、`[::1]`、`0.0.0.0`、`[::]`、`[::ffff:127.0.0.1]`、`[::ffff:0.0.0.0]`。
- **`reqwest` 不對字面值 IP 呼叫 `dns_resolver`**：因此 `HttpTransport::send`（`crates/net/src/http.rs`）必須先檢 URL 的 `Host::Ipv4`/`Host::Ipv6`；域名（`localhost`、`*.localhost`、任何指向 `127.0.0.1` 的 DNS rebinding 或 `--host-resolver-rules`）則由 `MappedHostResolver::resolve` 讀 `CONNECTING` task-local 裡的目標 port 把關；`url_loader.rs` 迴圈起點在查 HTTP cache 前攔截直連與重導向；`websocket.rs` 的 `connect_tcp` 在每次 `TcpStream::connect(addr)` 前檢查最終 `SocketAddr`。
- **初始化時序**：`DevToolsHttpHandler::start` 在 headless 與視窗模式皆晚於 `NetworkContext` 建立（且 `--remote-debugging-port=0` 綁定後才知道實際 port），故 `NetworkContext::block_loopback_port(u16)` 支援建立後動態加入，底層以 `AtomicBool` 快路徑確保未啟用管理端點時零鎖開銷。

## 5. 三家瀏覽器對照摘要

| 面向 | Chromium | Firefox | WebKit | machopo（RFC 0224） |
| --- | --- | --- | --- | --- |
| 宣稱型別與檢查 | Mojo `Typemap`／`SecurityTraits`＋`ChildProcessSecurityPolicy` | IPDL 參數檢查＋`CanonicalBrowsingContext` | IPC `MessageReceiver`＋`WebPageProxy` | 零開銷透明 `protocol::Unverified<T>`＋`browser` 集中驗證出口 |
| DevTools 歸屬與跨站狀態 | `content::DevToolsSession` 只收 attached RFH，跨站沿用 cookie，不重播任意指令 | Server 端 actor 依 target 隔離 | `InspectorController` 依 page proxy 隔離 | `WebContents` 統一驗 `devtools_session_is_at`、Browser 自記 `setBreakpointByUrl`、移除 renderer 任意 `commands` 重播 |
| 導覽／frame 歸屬 | 每 `RenderFrameHost` 獨立 Mojo 端點 | 每 `WindowGlobalParent` 獨立 actor | `FrameIdentifier` 綁定 process | `SentTraversal`、`DidFinishLoad` 與主框訊息一律綁定 `(renderer, local_root, frame)` |
| 選單／IME 位置 | `RenderWidgetHostViewBase` clamp 至 WebContents 視口 | Parent 驗證 popup anchor 於內容區內 | UIProcess clamp 至 WKWebView | `bounds`/`caret_rect`/`scroll rect` clamp 至 local root 與 web view，絕不畫上 chrome |
| 跨站舊畫面 | 凍結舊 `RenderWidgetHost`＋4 秒 `kNewContentRenderingDelay` | 切換 layer tree＋逾時清除 | 切換 remote layer tree | 立刻撤銷舊 `SinkAuth::owned` 凍結寫入＋Browser 4 秒硬性逾時 |
| 本機管理 port | `Origin` 白名單＋ChromeDriver 獨立行程＋PNA | Remote Agent 限本機＋`Origin` 驗證 | WebInspector 專用通道 | `crates/net` `BlockedLoopbackPorts` 雙擋 DevTools 與 `machopodriver`（含重導向與 DNS rebinding） |

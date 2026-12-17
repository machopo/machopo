# RFC 0224：編號和宣稱由 Browser 查（E1）

- 開始日期：2026-12-17
- 狀態：✅ 已完成：2026-12-17（三階段全數完成於 Windows 11，驗收與檢查結果見 [`progress.md`](progress.md)）
- 路線圖：[RFC 0203](../0203-process-boundary-roadmap/README.md) 的 E1（`roadmap.md` 的「軌道 E：授權」）。依賴 K2（[RFC 0205](../0205-boundary-stress-suite/README.md) 的假 renderer 測試骨架），與 E3（[RFC 0206](../0206-cross-origin-data-filtering/README.md)）成對構成性質 5（規則 8、9）的雙向防護。
- 細節：[`details.md`](details.md)（現行程式碼逐項盤點、全部 19 列 `可（沒有測試）` 與額外 `Z5` 清單、設計選項分析與三家瀏覽器對照）

## 摘要

在 [RFC 0203](../0203-process-boundary-roadmap/README.md) 規則 8（「訊息裡的編號屬於誰、renderer 的宣稱是不是真的、一件事允不允許，由 Browser 對照它自己知道的決定」）下，現行程式碼仍留有五類授權缺口：`protocol` 中 renderer 自報的 URL、座標、選單位置與部分 referrer 採裸型別傳遞，未在型別層強制驗證；`DevToolsSessionState` 未驗證發送者歸屬、`BrowserView` 的 `is_main_root` 短路讓主 frame 可偽造同分頁跨站 OOPIF 的 `DevToolsMessage`、`ScriptPaused` 不查是否附著 DevTools 即可關閉 hang monitor，且 `bindings` 跨站重播前站 renderer 回報的任意 JSON 指令；`SentTraversal` 與 `DidFinishLoad` 未完整綁定 `(frame, local_root)`，同行程跨站子 frame（`A→B→sub.A`）可冒充主 frame 改標題或關分頁，且 `ShowPopupMenu`/`UpdateTextInputState`/`ScrollRectToVisibleInParent`/`HitTestResult` 與非跨源 destination `referrer` 缺乏邊界與來源收斂；跨站換頁時 `SinkAuth::owned` 永不撤銷舊 `FrameSinkId`，`fallback_sink` 既未凍結寫入也沒有 Browser 端逾時；`crates/net` 尚未阻擋被攻破的 renderer 存取 `127.0.0.1` 的 DevTools／WebDriver 管理 port；此外 `inventory.md` 尚有 19 列已寫授權檢查但缺乏假 renderer 反面測試的訊息。

本份 RFC 維持純 safe Rust、零新增 `unsafe`／外部 crate、不建 TLA+／Verus 模型、不動 `compositor`/`viz` 像素邏輯（與進行中的 B5／[RFC 0222](../0222-pixels-to-viz/README.md) 零衝突），以六項已確認決定（`1A`–`6A`）收斂全部 E1 缺口：導入零開銷透明型別 `protocol::Unverified<T>` 強制 Browser 驗證宣稱；補齊 DevTools session 歸屬與 Browser 端 `setBreakpointByUrl` 記帳並移除 renderer 任意命令重播；收齊 `navigation_id`／`local_root` 綁定、座標與選單視口 clamp 及非跨源 destination `referrer` 檢查；以 `RetiredSet<FrameSinkId>` 立即凍結換出 `SinkAuth::owned` 並為 `fallback_sink` 加上 4 秒硬性逾時；於 `crates/net` 新增 `BlockedLoopbackPorts` 封鎖 DevTools 與 `machopodriver` 本機管理 port（涵蓋直連 IPv4/IPv6/mapped IPv6、快取、重導向、DNS rebinding 與 WebSocket）；並於 `crates/browser/tests/it/` 新增 `authorization` 整合測試模組逐列補齊 19 列 `可（沒有測試）` 與全部反面測試。

## 動機

改前的情況（2026-12-17 於 `main` `cb671806` 逐行核對，完整檔案與行號見 [`details.md`](details.md)）：

- **缺規則 8 型別基礎設施（RFC 0203 決定 #10）**：E3 已透過 `crates/browser/src/origin_bound.rs` 的 `OriginBound<T>` 守住 Browser → Renderer 跨源輸出，但反向 Renderer → Browser 的宣稱欄位（`ChangeStorage.url`、`ShowPopupMenu.bounds`、`TextInputState.caret_rect`、`HitTestResult::Remote.point`、`ScrollRectToVisibleInParent.rect`、`referrer`、`RouteMessageEvent.source_origin`）皆為裸型別，漏驗不會編譯失敗。
- **DevTools Session 權限隔離與跨站命令重播漏洞**：
  - `crates/browser/src/web_contents.rs` 處理 `DevToolsSessionState` 時只查 `known.id == *session` 與 `MAX_BYTES`（未限筆數且留 2 處 `legacy_unbounded`），未呼叫 `devtools_session_is_at`，同分頁跨站 iframe 可覆寫他人 session 狀態。
  - `crates/shell/src/browser_view.rs` 轉發 `DevToolsMessage` 時將 `is_main_root` 寫在 `||` 最前，主 frame renderer 短路繞過 `devtools_session_is_at` 即可偽造同分頁跨站 OOPIF session 的 CDP 回覆與事件。
  - `crates/bindings/src/devtools.rs` 在 `engine` state 尾端夾帶前一個 renderer 寫入的 `commands: Vec<String>`，下一個跨站 renderer 收到 `DevToolsAttach` 時未過濾 method 即全數重播進 V8Inspector（可被塞入 `Runtime.evaluate` 或惡意條件中斷點）。
  - `crates/browser/src/site_instance.rs` 的 `ScriptPaused` 未檢查是否附著 DevTools session，任何 renderer 皆可永久停用 hang monitor。
- **`navigation_id`、`local_root` 冒充與宣稱未驗**：
  - `SentTraversal` 未綁定 `(frame, local_token, local_root)`，`NavigationController::did_commit_history_same_document` 忽略 `pending.frame`，同 renderer 多 frame 可挪用他框 `navigation_id` 竄改歷史項目與移動 `current`；`DidFinishLoad`／`ReftestWaitEnded` 在 `shell` 層未經 `FrameTree` 核對即做 `max(navigation_id)`，送 `u64::MAX` 可永久毒化 `Machopo.waitForLoad`。
  - `UpdateTitle`、`RequestClose`、`RequestFocus`、`DidReceiveUserActivation` 僅驗 `renderer == main_handle` 未驗 `local_root == root_local_token`，`a.test → b.test → sub.a.test` 同行程子 frame 可冒充主 frame；`TakeFocus` 未驗目前焦點所在。
  - `ChangeStorage.url` 未比對 `place.key.origin()` 便廣播為 `StorageEvent.url`；`ShowPopupMenu.bounds` 與 `UpdateTextInputState.caret_rect` 未 clamp 到 local root 與 web view（可把下拉選單或 IME 候選窗畫到 Browser 網址列／chrome 上方）；`ScrollRectToVisibleInParent.rect` 未驗有限值與邊界；`HitTestResult::Remote.point` fallback 分支直接採信父頁任意座標；`sanitize_referrer` 僅對 `RequestDestination::Empty` 核對 `origin == lock`，`Worker`/`SharedWorker`/`Audio`/`Video`/`Track`/`Object`/`Embed` 等不可合法跨源的 destination 皆未把關。
- **跨站換頁舊 `FrameSinkId` 永不撤銷且 `fallback_sink` 無期限**：
  - `SinkAuth::owned`（`crates/browser/src/render_process_host.rs`）只有 `add_owned`，永不移除已卸載或換出的 `FrameSinkId`。
  - `WebContents::replace_renderer` 啟用 paint holding 設 `self.fallback_sink = Some(old_surface)` 時不送 `InvalidateFrameSinkId`、未凍結舊 sink 寫入且 Browser 端無逾時，存活的舊網站 renderer 可在網址列換成新站後持續更新畫面。
- **本機 `127.0.0.1` DevTools／WebDriver 管理 port 未在 `net` 層封鎖（RFC 0203 決定 #17）**：
  - `crates/net` 尚無封鎖本機管理 port 的機制，被攻破的 renderer 若透過直連 IP、重導向、DNS rebinding 或 WebSocket 連向 `127.0.0.1:<port>`，少了一層 Browser 網路層防線。
- **19 列既有授權檢查無測試守著**：`inventory.md` 標記 19 列 `可（沒有測試）`（加上 `audit/auth-*.txt` 額外 `Z5` 項目），重構改壞時 CI 不會發現。
- **（已由前期 RFC 完成，不重複做）**：`IndexedDb` 的 `transaction_id` 全域撞號問題已於 A1（[RFC 0211](../0211-request-results-and-budgets/README.md)）改為 `TxKey = (ClientId, TransactionId)` 修復，本份僅補假 renderer 反面測試。

### 目標

1. 導入零開銷 `protocol::Unverified<T>` 與 `browser` 集中驗證出口，讓 E1 涵蓋的全部 renderer 宣稱在編譯期無法未經檢查就使用。
2. 徹底堵住 DevTools session 跨 frame／跨站覆寫與偽造、`ScriptPaused` 濫用及跨站任意 JSON 指令重播，並將 `DevToolsSessionState` 有界化（清 `renderer.rs` 4 處 `legacy_unbounded`，86 → 82）。
3. 補齊 `navigation_id`／`local_root` 綁定、主 frame 專屬訊息與 `TakeFocus` 歸屬、`ChangeStorage.url`、popup／IME／scroll／hit-test 座標視口 clamp 與非跨源 destination `referrer` 驗證。
4. 撤銷換出／銷毀的 `SinkAuth::owned` 立即凍結舊站寫入，並為 `fallback_sink` 加上 4 秒 Browser 硬性逾時。
5. 於 `crates/net` 封鎖 `shell` DevTools 與 `machopodriver` WebDriver 本機管理 port，涵蓋所有出站協定、重導向與 DNS rebinding。
6. 沿用 `FakeRenderer` 補齊全部 19 列 `可（沒有測試）`、全部本次修復項目與剩餘 `Z5` 的反面測試，全數隨 `cargo test` 進 CI。

### 不在範圍內

- **Browser 端 user activation／popup blocker、sandbox 導覽權限與 script 關視窗權限（含 `OpenUrl.new_window: false` 的按鍵手勢認證）**：已由 RFC 0203 決定 #4 排除，維持記於 `docs/limitations.md`。
- **不透明回應（`no-cors`）與 ORB 過濾完整度**：規則 9 排除項，維持記於 `docs/limitations.md`。
- **DevTools／WebDriver 對外 client 通道上限與 `net` 全域連線池**：移出 RFC 0203 範圍；每個 renderer 未完成載入數與開分頁頻率節流歸屬 C2。
- **Fetch §2.9 通用 `BLOCKED_PORTS` 全面套用於一般 HTTP 測試載入**：本份僅封鎖明確登記的 `BlockedLoopbackPorts` 管理 port，避免打中測試伺服器隨機配發的本機 port。
- **TLA+／Verus 形式化模型與 `compositor`/`viz` 像素架構修改**：遵循 RFC 0203 決定 #7 不為授權建模型，且與進行中的 B5 零衝突。

### 已更新的 `docs/limitations.md` 與 `docs/test-gaps.md` 條目

- `docs/limitations.md`「隔離」第 44 行（`被攻破的 renderer 做得到、Browser 沒有擋的`）：
  - 刪除「用別的 frame 的導覽編號拿掉同一個分頁裡進行中的導覽紀錄」；
  - 刪除「開啟 `--remote-debugging-port` 等本機管理端點時，尚未阻擋 renderer 透過 `net` 存取 `127.0.0.1` 的管理 port」；
  - 改寫 DevTools session 狀態條目：移除「同分頁他站可覆寫／重播任意指令」，僅保留「DevTools 附加於被攻破站點期間跨站導覽，仍沿用其純 V8 inspector 狀態與 domain 開關」；
  - 補記 `OpenUrl { new_window: false }` 與既有 `user_gesture` 排除項同屬「未於 Browser 追蹤使用者手勢」。
- `docs/test-gaps.md`「只靠審查」原第 16 行（`Browser 轉送跨 process 的 postMessage 時比 targetOrigin 和目標現在的 origin`）：補上 `Detached` `RenderProcessHost` 反面測試後已刪除。

## 設計概要

**給使用者與網頁作者**：

- 所有正常網頁、跨站 iframe、DevTools 跨站除錯、`<select>` 下拉選單、IME 輸入與 paint holding 換頁體驗均不受影響；
- 即使某個分頁或跨站 iframe 的 renderer 被攻破，也無法再拿別的 frame 的導覽編號干擾分頁歷史、無法毒化自動化等待、無法覆寫或偽造同分頁他站的 DevTools session（亦不能夾帶任意 CDP 指令到下一站執行）、無法把下拉選單或 IME 候選窗畫上瀏覽器網址列、無法在跨站換頁後持續覆蓋新站畫面，也無法經由 Browser 網路層存取本機 `127.0.0.1` DevTools／WebDriver 管理端點。

**給後續維護者**：

- `crates/protocol` 新增 `Unverified<T>` 後，跨行程宣稱欄位與 `crates/browser/src/origin_bound.rs` 的 `OriginBound<T>` 形成對稱：進來要拆 `Unverified<T>`，出去要過 `OriginBound<T>`。
- 所有授權檢查集中在 `crates/browser/tests/it/` 的 `authorization` 模組由 `FakeRenderer` 實測把關，隨每次 CI 自動執行，防止未來重構意外鬆動。

## 詳細設計

### 1. 零開銷透明型別 `protocol::Unverified<T>`（`1A`）

- 於 `crates/protocol` 新增 `unverified` 模組定義 `#[repr(transparent)] #[serde(transparent)] pub struct Unverified<T>(T);`：
  - 實作 `Debug`/`Clone`/`PartialEq`/`Eq`/`Serialize`/`Deserialize` 與 `MaxWireLen`（`const MAX_WIRE_LEN: usize = T::MAX_WIRE_LEN;`、`const IS_FULLY_BOUNDED: bool = T::IS_FULLY_BOUNDED;`），線材格式與執行期零開銷。
  - 提供 `pub fn new(value: T) -> Self` 供送端建構；**禁止** `Deref`、`AsRef` 與裸 `into_inner`。
  - 僅暴露明確命名的驗證出口 `pub fn verify_with<R>(self, check: impl FnOnce(T) -> R) -> R` 與 `pub fn verify_ref<R>(&self, check: impl FnOnce(&T) -> R) -> R`。
- 於 `crates/browser` 新增 `renderer_claim` 模組集中實作領域驗證函式（如 `verify_same_origin_storage_url`、`verify_referrer`、`clamp_rect_to_viewport`、`clamp_point_to_viewport`、`verify_post_message_source_origin`），並將 `Unverified<T>` 套用至 `ChangeStorage.url`、`FetchResource*`/`DedicatedWorkerCreated` 的 `referrer`、`ShowPopupMenu.bounds`、`TextInputState.caret_rect`、`HitTestResult::Remote.point`、`ScrollRectToVisibleInParent.rect` 與 `RouteMessageEvent.source_origin`。

### 2. DevTools Session 隔離、有界化與跨站重播收斂（`2A`）

- **所有權統一收斂至 `WebContents`**：
  - `RendererHostMsg::DevToolsSessionState`（`crates/browser/src/web_contents.rs`）先驗 `BoundedWire` 大小與 agent 筆數上限（違規報 `BadMessageReason::DevToolsSessionStateTooLarge`），再查 `devtools_session_is_at(session, renderer, local_root)`，非所屬 `(renderer, local_root)` 一律靜默忽略（避免同一 `session` 重附他框時舊活框在途訊息誤殺）。
  - `RendererHostMsg::DevToolsMessage` 從 `crates/shell/src/browser_view.rs` 移除 `is_main_root || ...` 短路，所有 local root（含主框）一律須通過 `!take_last_devtools_message_swallowed() && devtools_session_is_at(session, renderer, Some(routed_root))` 才對外轉發。
  - `RendererHostMsg::ScriptPaused`（`crates/browser/src/site_instance.rs`）僅在該 renderer 確有 attached DevTools session（透過 `RenderProcessHost`/`RendererHandle` RAII `DevToolsSessionAttachment` 維護）時才允許暫停 hang monitor，最後一個 session 卸載時自動恢復掛起計時。
- **`DevToolsSessionState` 有界化**：
  - 於 `crates/protocol/src/renderer.rs` 將 `DevToolsSessionState` 的內部載荷改由 `BoundedWire<DevToolsSessionStatePayload, MAX_DEVTOOLS_SESSION_STATE_WIRE_BYTES>`（1 MiB、`agents` 最多 `64` 筆、`engine: Option<BigBuffer>`）承載，清掉 `renderer.rs` 4 處 `legacy_unbounded`（86 → 82）並同步更新 `crates/protocol/MESSAGES.md` 與 `scripts/sanity.py`。
- **移除前站 renderer 任意 `commands` 重播**：
  - 由 `WebContents` 在轉發 DevTools client 下行的 `Debugger.setBreakpointByUrl`／`Debugger.removeBreakpoint`／`Debugger.disable` 時直接記下該 session 活躍的 URL 中斷點指令（不信任 renderer 回報）；換 renderer 重新 `DevToolsAttach` 時，Browser 依序派送純 `DevToolsSessionState`（僅含 `agents` 與純 `V8InspectorSession::state()`）並重送由 Browser 自己記下的 `Debugger.setBreakpointByUrl`。
  - 於 `crates/bindings/src/devtools.rs` 移除將 `url_breakpoints` 寫進 `engine` state 尾端與從 `state` 反序列化重播任意 JSON `commands` 的程式碼。

### 3. `navigation_id`、`local_root` 綁定、宣稱驗證與 `referrer` 收斂（`3A`）

- **`navigation_id` 與 `local_root` 綁定**：
  - `SentTraversal` 補存 `frame: FrameTreeNodeId`、`local_token: LocalFrameToken`、`local_root: LocalFrameToken`；`take_traversal` 依 `(renderer, local_root, navigation_id)` 核對，且 `DidCommitSameDocumentNavigation` 與 `NavigationController::did_commit_history_same_document` 驗證 `pending.frame == frame`（不合時拒收、不移除他框 pending 紀錄）。
  - `DidFinishLoad` 與 `ReftestWaitEnded` 改由 `WebContents::handle_renderer_message_for_root` 先通過 `frame_tree.mark_navigation_loaded(renderer, local_root, navigation_id)`（補核對 `node.current.local_root == local_root`）驗證為主 frame 已 commit 之 `navigation_id` 後，才送出 `ContentsEvent` 給 `BrowserView`／`AutomationSession`／`Headless`。
  - `DidCommitNavigation` 補對 `local_root == host.local_root`。
- **主 frame 專屬訊息與 `TakeFocus`**：
  - `UpdateTitle`、`RequestClose`、`RequestFocus`、`DidReceiveUserActivation` 除檢查 `renderer == self.main_handle().id()` 外，補驗 `local_root == Some(self.frame_tree.root_local_token())`。
  - `TakeFocus` 補驗送訊 `local_root` 確為目前 `focused_local_root`（或正處於循序焦點交接目標）。
- **宣稱驗證與視口 clamp**：
  - `ChangeStorage.url`（`crates/browser/src/dom_storage.rs`）：經 `Unverified::verify_with` 解析並驗證 `url.origin() == place.key.origin()`（不合時拒寫並回報 `BadMessage`）。
  - `ShowPopupMenu`（`crates/browser/src/input_router.rs`、`crates/browser/src/web_contents.rs`、`crates/shell/src/browser_view.rs`、`crates/shell/src/popup_menu.rs`）：`bounds` 驗有限值與非負寬高，先 clamp 到送訊 local root viewport，轉至 tab 座標後再 clamp 到 tab web view 矩形；`PopupMenu::new` 改以 web view 邊界（而非整個 OS 視窗含 chrome）限制上下展開範圍，並 clamp `font_size`（例如 `1.0..=128.0`）與選單寬度不超過 web view 寬度。
  - `UpdateTextInputState.caret_rect` 與 `ScrollRectToVisibleInParent.rect`：驗有限值、非負寬高並 clamp 至送訊 local root／tab web view 邊界。
  - `HitTestResult::Remote.point`：當 Viz 已知子 frame 幾何時以 Browser 端座標轉換優先；fallback 分支驗有限值並 clamp 至 Browser 所知子 frame viewport 範圍內。
  - `sanitize_referrer`（`crates/browser/src/render_process_host.rs`）：保留 Fetch 規範合法帶跨源 URL 作 referrer 的 4 種 destination（`Image`/`Font`/`Style`/`Script`），其餘所有 destination（含 `Empty`/`Worker`/`SharedWorker`/`Audio`/`Video`/`Track`/`Object`/`Embed` 等）一律強制 `opaque => None` 並驗證 `referrer.origin() == lock`（不合判 `BadMessageReason::InvalidReferrer`）。

### 4. 舊 `FrameSinkId` 撤銷與 `fallback_sink` 4 秒硬性逾時（`4A`）

- **`SinkAuth::owned` 接入 `RetiredSet<FrameSinkId>`**：
  - `crates/browser/src/render_process_host.rs` 的 `SinkAuth` 新增 `local_root_sinks` 與 `retired_owned: RetiredSet<FrameSinkId>`（複用 `protocol::retirement::RetiredSet` 搭配既有 `AckFrameLifecycleEpoch(epoch)` 回收）：已退休的 `sink` 於 IO 執行緒直接安靜丟棄其後續 `ToSink` 訊息（`SinkDecision::DropRetired`，不誤殺在途合法舊 frame、同時保證絕不再轉進 Viz），從未擁有或已 ack 回收的偽造 `sink` 照舊判 `BadMessageReason::UnknownFrameSink`（同步於 `bad_message.rs` 升級為 `BadMessageGuard::SenderChecked`）。
  - 在 `release_local_root_swapping`、子 frame 銷毀與 `replace_renderer` 時統一對舊 renderer 立即呼叫 `retire_owned(old_sink)`。
- **`fallback_sink` 凍結寫入＋4 秒逾時**：
  - `WebContents::replace_renderer` 設 `self.fallback_sink = Some((old_surface, Instant::now() + FALLBACK_SINK_TIMEOUT))`（`FALLBACK_SINK_TIMEOUT = Duration::from_secs(4)`，對齊 Chromium `kNewContentRenderingDelay`）時，**立刻**呼叫舊 renderer 的 `retire_owned(old_surface.sink)`（Viz 留著換頁前已提交的最後一幀做畫面過渡，但舊站再也無法更新畫面）。
  - 將 `fallback_sink` 逾時併入 `WebContents::next_deadline` 與 `WebContents::tick`（沿用 `BrowserView` 與 `windowless` 現有驅動迴圈）：新站送出 `FirstFrame` 或 4 秒到期立即送 `VizMsg::InvalidateFrameSinkId(old_sink)` 並清掉 `fallback_sink`。

### 5. `crates/net` 封鎖 `127.0.0.1` DevTools／WebDriver 管理 port（`5A`）

- 於 `crates/net` 新增 `BlockedLoopbackPorts`（內含 `AtomicBool` 快路徑＋`RwLock<HashSet<u16>>`），提供 `NetworkContextParams::blocked_loopback_ports: Vec<u16>` 與動態註冊 `NetworkContext::block_loopback_port(u16)`。
- 統一工具函式 `is_loopback_or_unspecified(ip: IpAddr) -> bool`：先 `let ip = ip.to_canonical();` 再回傳 `ip.is_loopback() || ip.is_unspecified()`（完整涵蓋 `127.0.0.0/8`、`[::1]`、`0.0.0.0`、`[::]`、`[::ffff:127.0.0.1]`、`[::ffff:0.0.0.0]`）。
- 三處把關（回傳明確網路錯誤 `NetErrorCode::BlockedByClient` 或拒絕連線）：
  1. `crates/net/src/url_loader.rs` 載入迴圈起點（查 HTTP cache 前，涵蓋每一跳重導向）：對字面值 IP 與 `localhost`（含 `*.localhost`）命中封鎖 port 直接拒載；
  2. `crates/net/src/http.rs`：`HttpTransport::send` 對字面值 IP 命中封鎖 port 立即拒絕，並將目標 port 寫入既有 `CONNECTING` task-local；`MappedHostResolver::resolve` 解析出任何命中 `is_loopback_or_unspecified` 且 port 在封鎖清單的位址即拒連（同時攔截 `--host-resolver-rules` 與 DNS rebinding）；
  3. `crates/net/src/websocket.rs` `connect_tcp`：在每次 `TcpStream::connect(addr)` 前檢查 `blocked_loopback_ports.contains(&port) && is_loopback_or_unspecified(addr.ip())`。
- 端點註冊：
  - `crates/shell` 在 `DevToolsHttpHandler::start` 綁定成功後將實際 `handler.port()` 透過 `block_loopback_port` 註冊進所有 `StoragePartition`；
  - `crates/driver`（`machopodriver`）取得 `listener.local_addr()?.port()` 後，啟動 `machopo` 時傳入 `--block-loopback-port <port>`（`machopo` 支援重複指定並同步記載於 `--help` 與解析測試）。

### 6. 測試與假 Renderer 反面覆蓋（`6A`）

- **新增整合測試模組**：於 `crates/browser/tests/it/` 新增 `authorization` 模組（併入既有單一 `it` binary），沿用 `FakeRenderer`、`bad_messages` 與 `OopifTab` 逐列覆蓋：
  - `inventory.md` 全部 19 列 `可（沒有測試）`（完整清單見 [`details.md`](details.md)）；
  - 全部本次 E1 新增修復（DevTools 跨 frame 覆寫與 main-root 短路偽造、`ScriptPaused` 無 session 拒停、跨站 `commands` 注入不執行、`SentTraversal` 跨框挪用、`DidFinishLoad` `u64::MAX` 不毒化、`A→B→sub.A` 子框冒充主框、`ChangeStorage.url` 跨源拒收、`ShowPopupMenu`/`UpdateTextInputState`/`ScrollRectToVisibleInParent`/`HitTestResult` 座標限界、`Worker` referrer 拒收、`fallback_sink` 換頁後舊站送幀被擋且 4 秒到期清除）；
  - `audit/auth-*.txt` 剩餘可測的 `Z5` 項目。
- **`net` 與 `driver` 測試**：
  - `crates/net` 補齊封鎖本機管理 port 測試（字面值 `127.0.0.1`、`[::1]`、`[::ffff:127.0.0.1]`、`0.0.0.0`、`localhost`、HTTP 302 重導向到管理 port、DNS rebinding 透過 host mapping 指向 `127.0.0.1`、WebSocket 連管理 port，以及不誤傷非封鎖 port）；
  - `crates/driver` 補上拒絕帶 `Origin` 標頭 HTTP 請求之單元測試；`shell` 補上 `--block-loopback-port` 端對端與 `--help` 測試。
- **Mutation Test、壓力測試與靜態檢查**：每階段跑暫存 mutation spec（收尾移除），完成後跑全量 `cargo test --workspace`、`clippy`、`fmt`、全部 8 項 `scripts/sanity.py`、`protocol_overview.py --check`、`scripts/test.py boundary` 與 `--explore 20`。

## 分階段（皆已完成，詳見 [`progress.md`](progress.md)）

- **第 1 階段（`Unverified<T>`、宣稱驗證、`navigation_id` 與 `local_root` 綁定）**：落地 `protocol::Unverified<T>` 與 `browser` 集中驗證模組；套用並收斂 `ChangeStorage.url`、`ShowPopupMenu`、`UpdateTextInputState`、`ScrollRectToVisibleInParent`、`HitTestResult`、非跨源 destination `referrer`、`RouteMessageEvent.source_origin`；補齊 `SentTraversal`、`DidFinishLoad`/`ReftestWaitEnded`、`DidCommitNavigation`、主 frame 專屬訊息與 `TakeFocus` 歸屬驗證。
- **第 2 階段（DevTools 隔離、舊 `FrameSinkId` 撤銷與逾時、Loopback 管理 port 封鎖）**：補齊 `devtools_session_is_at`、移除 `BrowserView` 短路、`ScriptPaused` 檢查、`DevToolsSessionState` 有界化與 Browser 端 `setBreakpointByUrl` 記帳；實作 `SinkAuth::owned` 退休與 `fallback_sink` 4 秒逾時；實作 `crates/net` `BlockedLoopbackPorts` 並接通 `shell` DevTools 與 `machopodriver`。
- **第 3 階段（19 列 `可（沒有測試）`＋`Z5` 反面測試全量補齊與收尾）**：於 `crates/browser/tests/it/` 補齊 `authorization` 模組全部反面測試與 `driver`/`net`/`shell` 測試，更新 `docs/limitations.md`、`docs/test-gaps.md`、`crates/protocol/README.md` 與 `MESSAGES.md`，完成全套驗證。

## 缺點

- `protocol` 多處欄位加上 `Unverified<T>` 會帶來一次性機械式送端改動（建構處加 `Unverified::new`）。
- DevTools 跨站導覽時為維持除錯體驗（`2A`），仍沿用純 `V8InspectorSession::state()` 與 `agents` 開關，未做到跨站完全重置（但已徹底阻斷任意 CDP 指令重播）。
- `machopo` 新增內部 CLI 選項 `--block-loopback-port <port>` 供 `machopodriver` 傳遞。

## 理由和其他做法

- **為什麼用 `protocol::Unverified<T>`（`1A`）而非僅在 `browser` 內部包裝（`1B`）**：唯有把未驗證狀態編進 `protocol` 欄位型別本身，才能在編譯期防止任何 handler 分支直接讀取裸宣稱，且零線材與執行期開銷。
- **為什麼 Browser 自記 `setBreakpointByUrl` 而保留純 V8 state（`2A`）**：既拔掉任意 JSON 指令重播的 RCE 洞，又不破壞 DevTools 跨站除錯與既有測試。
- **為什麼同時撤銷 `SinkAuth::owned` 與加 4 秒逾時（`4A`）**：只加逾時無法阻止存活舊站 renderer 在 4 秒內覆蓋新站畫面；立刻撤銷 `owned` 搭配 Viz 保留最後一幀，兼顧安全與視覺過渡且零碰 `viz` 像素。
- **為什麼在 `net` 三處同時攔截 `BlockedLoopbackPorts`（`5A`）**：`reqwest` 對字面值 IP 不走 `dns_resolver`，單做 resolver 會漏直連 IP、單做 URL 檢查會漏 DNS rebinding 與 `HostMappingRules`，三處合力才無縫。
- **不做會怎樣**：被攻破的跨站 iframe 可竄改分頁歷史、覆寫他站 DevTools session 並跨站注入指令、把選單／IME 畫上網址列、在跨站換頁後覆寫新站畫面，或經由 `net` 試探本機 DevTools／WebDriver 管理 port；且 19 列既有授權檢查隨時可能在重構中默默失效。

## 先例

- **Chromium**：每個 `RenderFrameHostImpl` 獨立 Mojo 端點天然綁定 frame／local root；`ChildProcessSecurityPolicyImpl` 驗證 URL／referrer；`RenderWidgetHostViewBase` clamp popup／IME 至 WebContents 並於跨站換頁凍結舊 `RenderWidgetHost` 加 `kNewContentRenderingDelay = 4s` 清除 fallback；`content::DevToolsSession` 只收 attached renderer 的狀態且不重播任意指令；DevTools／ChromeDriver 配 `Origin`/`Host` 檢查與 PNA。
- **Firefox / WebKit**：同樣由 parent／UI process 對 navigation／popup 座標與跨源權限作權威核對，並由 Browser 端控管 DevTools target 歸屬。

## 已決定的事項

2026-12-17 確認（6 條頂層設計決定）：

1. **（`1A`）Renderer 宣稱包裝型別**：於 `crates/protocol` 新增零開銷透明包裝 `Unverified<T>`（`#[repr(transparent)]`、`#[serde(transparent)]`，無 `Deref`/裸 getter，實作 `MaxWireLen`）直接套用於 E1 宣稱欄位，由 `crates/browser` 集中驗證模組解包。不選僅在 `browser` 內部手動包裝（`1B`）。
2. **（`2A`）DevTools Session 隔離與跨站重播**：於 `WebContents` 統一以 `devtools_session_is_at` 驗證 `DevToolsSessionState`（同步有界化清 2 處 `legacy_unbounded`）與 `DevToolsMessage`（移除 `BrowserView` `is_main_root` 短路），`ScriptPaused` 限有 attached session 的 renderer；`Debugger.setBreakpointByUrl` 改由 Browser 直接從 DevTools client 記帳，移除 `crates/bindings/src/devtools.rs` 的任意 `commands` 重播；`agents` 與純 V8 state 仍跨站沿用並記於 `docs/limitations.md`。不選跨站清空全部狀態（`2B`）或僅查所有權（`2C`）。
3. **（`3A`）`navigation_id`、主 frame 專屬訊息、座標／選單與 `referrer` 尺度**：一次補齊 `SentTraversal`／`DidFinishLoad`／`ReftestWaitEnded`／`DidCommitNavigation` 與主 frame 專屬訊息之 `local_root` 綁定、`TakeFocus` 歸屬、`ChangeStorage.url`、`ShowPopupMenu`／`UpdateTextInputState`／`ScrollRectToVisibleInParent`／`HitTestResult` 視口 clamp 與非跨源 destination `referrer` 驗證；`OpenUrl { new_window: false }` 不盲目禁止亦不新建手勢狀態機，隨既有手勢排除項記於 `docs/limitations.md`。不選只修原始清單大項（`3B`）。
4. **（`4A`）跨站換頁舊 `FrameSinkId` 與 `fallback_sink`**：`SinkAuth::owned` 接入 `RetiredSet<FrameSinkId>`，跨站進入 `fallback_sink` 當下立即撤銷舊 `SinkAuth::owned` 凍結新幀寫入，並於 `WebContents` 加上 4 秒硬性逾時清除舊 sink。不選只加逾時不撤銷 `owned`（`4B`）。
5. **（`5A`）封鎖本機 `127.0.0.1` DevTools／WebDriver 管理 port**：於 `crates/net` 新增 `BlockedLoopbackPorts`（`AtomicBool` 快路徑＋`ip.to_canonical()` 判 `is_loopback() || is_unspecified()`），於 `url_loader.rs`、`http.rs`（直連＋`MappedHostResolver`）與 `websocket.rs::connect_tcp` 三處封鎖；同時註冊 `shell` 的 `DevToolsHttpHandler::port()` 與 `machopodriver` 經 `--block-loopback-port` 傳入的 WebDriver port；不擴大套用通用 Fetch bad port 至一般 HTTP 載入。不選只封 DevTools 忽略 `machopodriver`（`5B`）。
6. **（`6A`）假 renderer 反面測試覆蓋**：沿用 K2 `FakeRenderer` 骨架於 `crates/browser/tests/it/` 新增 `authorization` 模組，逐列覆蓋 `inventory.md` 全部 19 列 `可（沒有測試）`、全部本次修復項目與剩餘 `Z5` 檢查，連同 `net`/`driver`/`shell` 測試隨 CI 執行；不建 TLA+／Verus 模型。不選略過既有 19 列（`6B`）。

2026-12-17 確認（第 1 階段細部決定）：

7. **（`1-1A`）`ChangeStorage.url` 合法口徑與違規處置**：合法口徑為 `parsed.origin() == *place.key.origin()`（涵蓋同源 HTTP(S) 與同源 `blob:`）或 `parsed.scheme() == "about" && matches!(parsed.path(), "blank" | "srcdoc")`（避免誤殺合法繼承同源的 `about:blank`/`about:srcdoc` iframe）；`DomStorageContext::change` 檢出違規 URL 時記 `warn!` 並直接拒寫且不廣播 `StorageAreaChanged`，不新接背景執行緒回 UI thread 的 `BadMessage` 管道。不選新增跨執行緒 `InvalidStorageUrl` 殺行程（`1-1B`）。
8. **（`1-2A`）第 1 階段違規宣稱與歸屬檢查處置分級**：零新增 `BadMessageReason`、嚴格守住規則 4 不誤殺正常頁面：`ShowPopupMenu`／`UpdateTextInputState`／`ScrollRectToVisibleInParent`／`HitTestResult` 遇非有限值丟棄、其餘 clamp 至送訊 `local_root` 與 web view；`SentTraversal` 跨框／錯 `local_root`、`DidFinishLoad`／`ReftestWaitEnded` 過期或未知編號、`TakeFocus` 非焦點 root 一律靜默忽略（且不消耗正確 frame 的 pending 狀態）；`DidCommitNavigation` 與主框專屬訊息錯 `local_root` 沿用既有 `BadMessageReason::UnknownLocalRoot`（或 `CommitOfUnknownFrame`），非跨源 destination 跨站 referrer 沿用既有 `BadMessageReason::InvalidReferrer`。不選為座標越界或焦點競態新增 `BadMessageReason`（`1-2B`）。

2026-12-17 確認（第 2 階段細部決定）：

9. **（`2-1A`）`DevToolsSessionState`／`DevToolsMessage` 歸屬不符處置與轉發邊界**：`DevToolsSessionState` 先驗 `BoundedWire` 大小上限（超限維持 `BadMessageReason::DevToolsSessionStateTooLarge`），再查 `devtools_session_is_at(session, renderer, local_root)`，未附著或非所屬 `(renderer, local_root)` 一律靜默忽略（避免同一 `session` ID 重附他框時舊活框在途訊息觸發規則 4 誤殺）；`BrowserView::on_contents_event` 拔除 `is_main_root` 短路，所有 local root（含主框）的 `DevToolsMessage` 一律須通過 `devtools_session_is_at` 且不為 Browser 內部重送回覆才對外轉發。不選殺行程加 `ContentsEvent::DevToolsMessage`（`2-1B`）。
10. **（`2-2A`）`ScriptPaused` 附著計數與 Browser 端 `Debugger.setBreakpointByUrl` 記帳**：在 `RenderProcessHost`／`RendererHandle` 加上 `devtools_sessions: Arc<AtomicUsize>`，由 `WebContents::DevToolsSession` 內建 RAII guard 自動維護（attach +1、detach／換頁／drop 自動 -1，歸零時解除暫停），`RenderProcessHosts::handle_process_message` 僅於 `has_devtools_session()` 為真時接受 `ScriptPaused { paused: true }`，不改公開 `devtools_attach`/`detach` 簽章；`WebContents::devtools_message` 改為 `&mut self` 追蹤來自外部 client 的 `Debugger.setBreakpointByUrl`／`removeBreakpoint`／`disable`（上限每 session 256 筆中斷點、64 筆待回覆），換 renderer 後以負數 `id` 重送並在 `WebContents` 端吞掉內部回覆。不選改全部 attach/detach 簽章或放進 `shell`（`2-2B`）。
11. **（`2-3A`）`SinkAuth::owned` 退休回收與 `fallback_sink` 4 秒逾時**：`SinkAuth` 新增 `retired_owned: RetiredSet<FrameSinkId>`，直接複用既有 `frame_lifecycle_epoch` 與 `AckFrameLifecycleEpoch(epoch)`（與 `DestroyLocalRoot` 的 `CompositorTask::Shutdown` FIFO 屏障同步回收，零新增 IPC 訊息）；換出／銷毀／進入 `fallback_sink` 當下立即呼叫 `retire_owned`，IO 執行緒對 `retired_owned` 內的 `ToSink` 安靜丟棄、不轉送 Viz 且不誤殺在途合法舊幀。`WebContents::fallback_sink` 改存 `Option<(SurfaceId, Instant)>`（`FALLBACK_SINK_TIMEOUT = 4s`），以 `next_fallback_deadline`／`tick_fallback_sink` 併入 `BrowserView::next_deadline`／`tick` 與 `headless` 迴圈，新站 `FirstFrame` 或 4 秒到期即送 `VizMsg::InvalidateFrameSinkId`。不選新增 `AckSinkEpoch` 或無 epoch 回收（`2-3B`）。
12. **（`2-4A`）`BlockedLoopbackPorts` 錯誤碼、多筆解析結果與 CLI 註冊**：三處攔截（`url_loader.rs` 查快取前與重導向、`http.rs` 字面值 IP ＋ `MappedHostResolver` 經 `CONNECTING` 讀取 port、`websocket.rs::connect_tcp`）統一回傳既有 `NetErrorCode::BlockedByClient`（WebSocket 回連線失敗），封鎖集為空時由 `AtomicBool` 無鎖跳過；多筆 DNS 解析結果只要任一筆命中 `is_loopback_or_unspecified(ip.to_canonical()) && blocked.contains(port)` 即整次拒連；`shell` 於 `DevToolsHttpHandler::start` 成功後即時呼叫 `block_loopback_port(handler.port())`，`machopodriver` 取得實際監聽 port 後啟動 `machopo` 時附加 `--block-loopback-port <port>`（支援重複指定、上限 64 個、驗證 `1..=65535` 並寫入 `--help`）。不選過濾單筆位址或新增 `NetErrorCode` variant（`2-4B`）。

2026-12-17 確認（第 3 階段細部決定）：

13. **（`3-1A`）跨行程反面測試驅動方式與涵蓋範圍**：於 `RenderProcessHosts` 補極小 `*_for_testing` 輔助方法（`host_ids_for_testing`、`deliver_from_renderer_for_testing`、`take_sent_to_renderer_for_testing`，同時支援站點 host 與 worker-only host，僅對 `Detached` 生效），讓新增之 `crates/browser/tests/it/authorization.rs` 全部走真實 `Detached` `RenderProcessHost` → `IoThreadHost` → `RenderProcessHosts` → `WebContents`／`SharedWorkerService`／`PortRouter`／`IdbContext` 完整管線，逐列覆蓋 `inventory.md` 全部 19 列 `可（沒有測試）` 與剩餘 `Z5` 項目；同步於 `crates/driver/src/http.rs` 補真實 loopback HTTP 拒絕 `Origin`／壞 `Host`／表單 `Content-Type` 測試，並於 `crates/shell/tests/it/remote_debugging.rs` 補端對端測試驗證頁面無法 `fetch`／`WebSocket` 連向 DevTools port 與 `--block-loopback-port`。不選將多 renderer 反面測試拆散為繞過 `IoThreadHost` 的內部單元測試（`3-1B`）。
14. **（`3-2A`）收尾文件更新範圍與最終驗收清單**：更新 `docs/limitations.md` 第 44 行、刪除 `docs/test-gaps.md` 第 16 行、於 `crates/protocol/README.md` 補寫 `Unverified<T>` 使用規則，維持 `rfcs/0203-process-boundary-roadmap/inventory.md` 原始快照不動；收斂本 RFC 正文與 `progress.md` 為完成態（含補齊 `renderer.rs` 實際減 4 處 `legacy_unbounded` `86→82` 與沿用 `UnknownFrameSink` 之細節）；完成第 3 階段 mutation test、全量 `cargo test --workspace`、`fmt`、`clippy`、全部 8 項 `scripts/sanity.py`、`sanity_boundary_test.py`、`protocol_overview.py --check` 及 `scripts/test.py boundary` 與 `--explore 20` 後暫停供審核。不選略過第 3 階段 mutation test 與 `boundary --explore 20`（`3-2B`）。

## 待決定

無（全部設計與階段細部決定皆已確認）。

## 之後的可能

- **Browser 端權威 `UserActivationState` 與手勢追蹤**：未來若把 user activation、popup blocker 與 `OpenUrl { new_window: false }` 中鍵／修飾鍵點擊驗證搬到 Browser，可進一步收緊性質 5 的明文例外。
- **不透明回應（`no-cors`）與完整 ORB 過濾**：另案設計並收斂規則 9 剩餘例外。
- **Browser 端完整持有 DevTools domain 開關狀態**：未來若希望連純 V8 inspector state 都徹底不跨站傳遞，可由 Browser 直接重播所有 domain enable 設定。

# RFC 0136 的細節：現況盤點、分層對照、訊息路由分類與踩雷防線

這份是 `README.md` 的技術參考，記錄：(1) 2026-11-29 `main`（`9894baba`）受影響的檔案與符號盤點；(2) `RenderThread` 狀態拆至 Process / `Page` / `LocalRootWidget` 的精確歸屬表；(3) `protocol` 三大訊息 enum 的路由分類表；(4) 從舊 `0131` 分支（`3f8ca3b6`）抽出的 14 項踩雷防線；(5) 與平行軌道 `G1`/`G2` 的邊界確認。

## 1. `main` 現況與影響面盤點（2026-11-29，`9894baba`）

| 面向 | 目前 `main` 的實作位置 | 影響規模 | `R1` 改造目標 |
| --- | --- | --- | --- |
| 身分型別 | `crates/protocol/src/lib.rs`（單一 `FrameToken([u8; 16])` 與 `TabId(u32)`） | 全 workspace 約 257 處 `FrameToken`、214 處 `TabId` | 拆為 `FrameTreeNodeId`（Browser）、`DevToolsFrameToken`（穩定 CDP/WebDriver）、`LocalFrameToken`（每次實例全新）與 `PageToken` |
| 控制與 Viz 通道 | `crates/protocol/src/control_channel.rs`、`crates/protocol/src/renderer.rs`、`crates/protocol/src/viz.rs` | `RendererMsg` 37 變體、`RendererHostMsg` 46 變體、`CompositorMsg` 4 變體 | 外層加 `Routed<M> { local_root: Option<LocalFrameToken>, msg }`；Viz 通道改 `ToSink { frame_sink_id, msg }`；新增 `CreateLocalRoot` / `DestroyLocalRoot`；新增 `prescan` 模組 |
| Browser 行程擁有權 | `crates/browser/src/web_contents.rs`（`process: RenderProcessHost`）、`crates/browser/src/render_process_host.rs`（`ChannelHost` 綁單一 `FrameSinkId` 與 `TabId`） | `WebContents` 47 處 `self.process.*`、整合測試 262 檔 | 新增 `crates/browser/src/`（`site_instance` 模組：`BrowsingInstanceId`、`SiteInstance`、`RenderProcessHosts`）；`ChannelHost` 改 `ViewSinks`；`FrameTree` 改以 `FrameTreeNodeId` 為鍵 |
| Compositor | `crates/compositor/src/proxy_main.rs`（單一 `Option<ProxyImpl>`）、`crates/compositor/src/layer_tree_host_impl.rs`（獨立 `rayon::ThreadPool`） | `LayerTreeHost::new_threaded` 4 處 | `CompositorHandle` / `CompositorRunner` 依 `LocalFrameToken` 管理多個 `ProxyImpl`，共用 process-level `Arc<RasterPool>` |
| Bindings / Engine | `crates/bindings/src/devtools.rs`（`CONTEXT_GROUP = 1`）、`crates/dom_api/src/engine.rs`、`crates/dom_js/src/engine.rs`、`crates/dom_js/src/frames.rs`、`crates/dom_wasm/src/engine.rs` | `top_frame()` 136 處、`set_layout`/`dom_and_layout` 39 處、`CONTEXT_GROUP` 7 處 | `bindings` 支援動態 `context_group: i32` + `DefaultContexts`；`dom_api` 拆出 `PageId` 與 `EngineLocalRoot`；`dom_js` / `dom_wasm` 移除 `const TOP` 並改為多 `Page` / 多 `LocalRoot` |
| Renderer | `crates/renderer/src/render_thread.rs`、`crates/renderer/src/frame_view.rs`、`crates/renderer/src/frame_widget.rs`、`crates/renderer/src/task_queue.rs` | `self.engine` 151 處、`render_frames` 51 處、`engine_frame` 37 處、`self.widget()` 20 處 | 拆為 `RenderThread { local_roots, pages, thread }` + `ThreadShared`；移除 `replace_engine`；IO thread 攔截 `DestroyLocalRoot` 解斷點與 `sync_call_of` |
| Shell / Automation | `crates/shell/src/browser_view.rs`、`crates/shell/src/browser_window.rs`、`crates/shell/src/headless.rs`、`crates/shell/src/automation_session.rs` | `BrowserView`、`WindowTabs`、`headless::drive` | 持有 `RenderProcessHosts`；`on_contents_event` 支援 `Route::Renderer(tabs)` 多分頁回傳；`AutomationSession` 偵測分頁消失即收尾等待 |

## 2. Renderer 狀態三層歸屬對照表

將原本全部攤平在 `RenderThread`（`crates/renderer/src/render_thread.rs`）與 `Frame`（`crates/renderer/src/frame_view.rs`）上的狀態明確分層，確保 `R1` 與未來 M4（OOPIF）一致：

| 層級 | 對應 Chromium / Blink | 識別鍵 | 擁有的核心狀態與資源 |
| --- | --- | --- | --- |
| **Process / Thread 層**（`RenderThread` + `ThreadState`） | `content::RenderThreadImpl`、`blink::ThreadState` | 無（每 renderer process 一份） | `MainThreadScheduler`、`Clock`、process-level `BrowserSender`、`ScriptEngineFactory`、`MainThreadTerminator`、`Workers`、`CanvasEncoder`、`CompositorHandle`（含共用 `Arc<RasterPool>`）、`ThreadShared`（`Cell<Option<LocalToken>>` + `Cell<Option<TextContext>>`）、`CompositorFrameSinkSender` 範本（`for_sink`）、`engine: Option<Box<dyn ScriptEngine>>`、`DevToolsWants`（跨 local root 聯集）、`DevToolsViews`（暫停迴圈分派表）、`request_urls`、`blob_urls` |
| **`Page` 層**（`PageState`） | `blink::Page` | `PageToken`（Browser 配發）↔ `PageId`（Engine 內部） | `page_hidden: bool`（`visibilityState`）、`page_focused: bool`、session history（`own_history_entries`、頂層 `history.length`）；未來 `W1` 放 `opener` 與具名查找表；`F1` 允許同一 `Page` 在同 process 掛載多個 `LocalRootWidget`（A-B-A） |
| **`LocalRootWidget` 層** | `blink::WebFrameWidgetImpl` + local root `LocalFrameView` | `LocalFrameToken`（Browser 每次建立全新配發）↔ `root_frame: FrameId` | `devtools_frame_token: DevToolsFrameToken`、`page: PageToken`、`is_main_frame: bool`、綁定 `LocalFrameToken` 的 `BrowserSender`、專屬 `Frame`（`FrameView` 樹 + `CanvasRaster` + `SvgImages` + `FrameWidget` + 綁定專屬 `FrameSinkId` 的 `LayerTreeHost<ProxyMain>`）、`VisualProperties`、`window_screen_rect`、`RenderFrames`（本 local root 與同 process 子 iframe 的 `FrameDocument`）、排程／動畫／輸入狀態（`last_main_frame`、`next_caret_blink`、`new_content_due`、`empty_frame_wanted`、`animations_running`、`intersections_*`、`resize_loop_error`、`popup`、`pending_mouse_move`、`cursor`、`pending_input`、`idle_frame_wanted`、`activation_told`）、獨立 V8 inspector `context_group: i32`、6 個 DevTools agents（`Page`/`Network`/`Log`/`DOM`/`CSS`/`Overlay`）、`devtools_sessions`、`webdriver_state`、專屬 `FrameClient` / `LoadSink` / `StorageHost` / `InputMonitor` |

**Drop 順序強制不變式**（解決舊 `0131` 踩雷 #1、#2）：
```text
RenderThread 欄位順序（Rust 依宣告順序由上往下 drop）：
1. local_roots: Vec<Box<LocalRootWidget>>   // 先卸下所有 FrameDocument / DevTools agent 持有的 NodeRoot，並觸發 ProxyMain::drop 送 Shutdown(token)
2. pages: Vec<PageState>                    // 釋放分頁層狀態
3. engine: Option<Box<dyn ScriptEngine>>    // 再釋放 V8 isolate 與 elise Dom heap（此時外部已無任何 NodeRoot）
4. thread: ThreadState                      // 最後才 drop CompositorHandle（送 CompositorTask::Exit）與 ThreadShared
```

## 3. `protocol` 訊息路由分類表

沿用 `Routed<M> { pub local_root: Option<LocalFrameToken>, pub msg: M }`（不動 `ipc` 固定 2-slot `destination` header）：

### `RendererMsg`（Browser → Renderer，`to_renderer::MAIN`）
- **Process 層級（`local_root: None`，15 變體）**：
  - 生命週期與建立／銷毀：`CreateLocalRoot`（新增）、`DestroyLocalRoot`（新增）、`Shutdown`、`Crash`
  - 子資源／worker／同步回覆／storage 廣播：`ReceivedRedirect`、`ResourceResponse`、`DedicatedWorkerScript`、`StorageAreaOpened`、`Cookies`、`CookiesEnabled`、`FontFamily`、`FontFallback`、`FontFiles`、`StorageAreaChanged`、`StorageAreaChangeFailed`
- **Local-Root 層級（`local_root: Some(token)`，23 變體）**：
  - 導覽與 frame：`CommitNavigation`（新增 `script_engine: ScriptEngineKind`，`frame: LocalFrameToken`）、`NavigationLoadCompleted`、`NavigationDropped`、`AddMessageToConsole`、`ReportCspViolation`、`CommitSameDocumentNavigation`、`SetHistoryOffsetAndLength`
  - 畫面／輸入／生命週期：`UpdateVisualProperties`、`UpdateScreenRects`、`WasHidden`、`WasShown`、`SetFocus`、`SetInitialFocus`、`PopupMenuClosed`、`Unload`
  - 自動化與測試：`QueryElement`、`ScrollIntoViewIfNeeded`、`RequestVisualState`、`RequestIdleFrame`、`WebDriver`、`DevToolsAttach`、`DevToolsDetach`、`DevToolsMessage`
  - （註：若決策 3 選 A，原本的 `DevToolsMainFrameToken` 併入 `CreateLocalRoot` 後移除。）

### `CompositorMsg`（Browser / Viz → Renderer Compositor，`to_renderer::COMPOSITOR`）
- **Process 層級（`local_root: None`）**：`ContextLost`（廣播給所有 `ProxyImpl`）。
- **Local-Root 層級（`local_root: Some(token)`）**：`BeginFrame`、`HandleInputEvent`、`SharedImagePixelsReturned`（若該 `LocalFrameToken` 已不在 `proxies` 中則靜默丟棄）。

### `RendererHostMsg`（Renderer → Browser，`to_browser::HOST`）
- **IO thread 直接消化（14 變體，不進 UI thread 路由表）**：`FetchResource`、`CancelResource`、`FollowRedirect`、`DedicatedWorkerCreated`、`DedicatedWorkerGone`、`RegisterBlobUrl`、`GetCookies`、`SetCookie`、`CookiesEnabled`、`GetFontFamily`、`GetFontFallback`、`GetFontFiles`、`ChangeStorage`、`ForgetStorageAreas`。
- **Process 層級進 UI thread（`is_process_level() == true`，3 變體）**：`RendererReady`、`RendererGone`（IO thread 合成）、`RevokeBlobUrl`（IO thread 處理後亦轉 UI thread 清導覽 blob；須在 `retired_roots` 檢查之前判斷，以免綁在剛關閉 root 的撤銷被吞）。
- **Local-Root 層級進 UI thread（`local_root: Some(token)`，29 變體）**：`DidCommitNavigation`、`DidCommitSameDocumentNavigation`、`SameDocumentNavigationFailed`、`GoToEntryAtOffset`、`NavigationCancellationWindowEnded`、`UpdateState`、`BeginNavigation`、`OpenUrl`、`DidCreateChildFrame`、`DidChangeFramePolicy`、`DidChangeSrcDoc`、`DidDetachFrame`、`OpenStorageArea`（同步，若落入 `retired_roots` 須立刻回 `StorageAreaOpened { area: None }`）、`SetCursor`、`ShowPopupMenu`、`HidePopupMenu`、`TakeFocus`、`InputEventAck`、`DidReceiveUserActivation`、`UpdateTitle`、`DidFinishLoad`、`ReftestWaitEnded`、`TestharnessResults`、`QueryElementResult`、`IdleFrameReady`、`VisualStateReady`、`WebDriverReply`、`DevToolsMessage`、`DevToolsSessionState`。

### Viz 通道（Renderer → Browser IO thread → Viz，`to_browser::FRAME_SINK`）
- 跨行程訊息改包為 `protocol::viz::ToSink { pub frame_sink_id: FrameSinkId, pub msg: CompositorFrameSinkMsg }`。
- Browser `ChannelHost` 驗證順序：(1) `msg.check(false)`；(2) `view_sinks.contains(&frame_sink_id)`，不在白名單則回報 `BadMessageReason::UnknownFrameSink`，在白名單則送 `VizMsg::FrameSink(frame_sink_id, msg)`。舊 sink 在 renderer 存活期間不自 `view_sinks` 移除，使晚到的 `DestroySharedImage` 落入已 `InvalidateFrameSinkId` 的舊 sink 由 Viz 靜默忽略。

## 4. `RenderProcessHosts` 路由與回收規則

```rust
pub enum Route {
    /// 合法且活躍的 local root。
    LocalRoot {
        tab: TabId,
        node: FrameTreeNodeId,
        local_root: LocalFrameToken,
    },
    /// Process 層級訊息（RendererReady / RendererGone / RevokeBlobUrl），交給所有使用該 host 的分頁。
    Renderer(Vec<TabId>),
    /// 來自已送出 DestroyLocalRoot 的舊實例（已在路由中對同步呼叫送出 refusal），呼叫端直接忽略。
    Retired,
    /// 壞訊息（未知 LocalFrameToken 等），所有使用該 host 的分頁皆須結束該 renderer。
    Bad(Vec<TabId>, BadMessageReason),
    /// 該 RendererId 已不在表中。
    Gone,
}
```

**`route()` 判斷順序**：
1. 查無 `RendererId` → `Route::Gone`。
2. `msg.is_process_level()` 且 `local_root` 為 `None`、或在 `local_roots` 中、或在 `retired_roots` 中 → `Route::Renderer(hosted.tabs())`。
3. `local_root` 為 `Some(token)` 且在 `local_roots` 中 → `Route::LocalRoot { tab, node, local_root: token }`。
4. `local_root` 為 `Some(token)` 且在 `retired_roots` 中 → 若 `msg.refusal()` 有值立即送出拒絕回覆，回傳 `Route::Retired`。
5. 其餘 → `Route::Bad(hosted.tabs(), BadMessageReason::UnknownLocalRoot)`。

**Host 回收條件**：
- 明確釋放：`release_local_root(&instance, local_root)` 自 `hosted.local_roots` 移除該項並加入 `hosted.retired_roots`；若 `hosted.local_roots.is_empty()` 則從表移除並回傳 `Some(host)` 由呼叫端執行 `unload`/`shutdown` 並清除 IO callback，否則送 `DestroyLocalRoot { local_root }` 並回傳 `None`。
- 惰性回收（未呼叫 `shutdown` 即 drop 的測試用 `WebContents`）：`add()` 時順帶清理 `hosted.site_instances` 中已失效的 `Weak`，若 `hosted.site_instances.is_empty()` 則移除。

## 5. 承接舊 `0131` 的 14 項踩雷防線對照

| # | 舊 `0131` 踩到的坑 | `R1` 的根治防線 |
| --- | --- | --- |
| 1 | `RenderView` 比 `ScriptEngine` 晚 drop 導致 `NodeRoot` 懸空 panic（且執行緒 panic 被吃掉） | 強制欄位 drop 順序；in-process `shutdown()` 回傳 `bool` 檢查執行緒是否 panic |
| 2 | 暫存未掛入的 view 在 `ThreadState` drop 時比 `engine` 晚 drop | `RenderThread` 集中擁有所有 `LocalRootWidget`（含未來 `W1` 暫存表），統一先於 `engine` 釋放 |
| 3 | 漏綁 `local_root` 的 `NavigationCancellationWindowEnded` / `OpenStorageArea` 觸發 `UnknownLocalRoot` 殺掉 renderer | 每個 `LocalRootWidget` 持有專屬綁定 `BrowserSender` 與專屬 `StorageHost`，process 層級 sender 不對 widget 程式碼暴露 |
| 4 | 第二頁的 iframe 被第一頁誤認而 panic | `frames_with_documents` 與 `after_task` 嚴格以 `engine.local_root_of(frame) == self.root_frame` 過濾 |
| 5 | 單頁導覽 `cancel_sent_fetches` 誤取消共用 renderer 裡另一頁的 `fetch()` | 取消請求只遍歷該 local root 子樹下的文件 |
| 6 | 已關閉 view 的同步呼叫（`OpenStorageArea` 等）無回覆造成整條 main thread 永久死鎖 | Browser `Route::Retired` 呼叫 `msg.refusal()` 立刻回覆 + Renderer IO thread 攔截 `DestroyLocalRoot` 喚醒中止 `sync_call_of` |
| 7 | `static PAGE_IDS` 觸犯 `sanity.py boundary` | 所有 renderer 端編號（`PageId`、`context_group`）皆放於 engine 實例的 `SequenceNumber` |
| 8 | 同 token 離開又回來撞號 + 晚到 `DestroySharedImage` 誤毀新 view 同號 mailbox | 實例 token 改用永不重用的 `LocalFrameToken` + Viz 改走 `ToSink` 與只增不減的 `ViewSinks` |
| 9 | `kill()`/`crash()` 關閉 `forwarding` 使同 renderer 其他分頁永遠收不到 `RendererGone` | `Forwarding::{All, Gone, Nothing}` 三態（`kill`/`crash` 設 `Gone` 放行 `RendererGone`） |
| 10 | 先關掉「啟動 renderer 的分頁」就把共用 IO callback 設成 no-op | 僅於 `release_local_root` 回傳 `Some(host)`（最後一個使用者）時清空 callback |
| 11 | `BrowserView::closed_renderers` 造成非最後分頁命令懸空與錯誤狀態碼 | 不設 `closed_renderers`，改由 `AutomationSession` 偵測分頁移除即 `end_waits(..., TARGET_CLOSED)` |
| 12 | 停在 DevTools 斷點的分頁被 `DestroyLocalRoot` 時鎖死整條 main thread | `RendererSender` 攔截 `DestroyLocalRoot` 時先對該 local root 所有 session 排入 `DevToolsQueued::Detach` |
| 13 | `BrowserView::on_contents_event` 處理 `Route::Renderer(tabs)` 時若第一個分頁已 crash 就回 `None`，漏即時通知 `AutomationSession` | 改回傳所有實際收到訊息的 `Vec<(TabId, RendererHostMsg)>` 逐一交給 `AutomationSession` |
| 14 | 被隱藏的分頁載入完成時死等下一個 frame 不發 `DidFinishLoad` | `hidden` 狀態的 local root 載入完成立即發送 `DidFinishLoad` |

## 6. 與平行軌道 `G1` / `G2` 的檔案邊界

依 [RFC 0135 details.md](../0135-oopif-roadmap/details.md) 第 5 節：
- **`R1` 動到但 `G1`/`G2` 不動**：`crates/protocol/src/lib.rs`、`crates/protocol/src/renderer.rs`、`crates/protocol/src/control_channel.rs`、`crates/protocol/src/`（新增 `prescan`）、`crates/bindings/`、`crates/dom_api/`、`crates/dom_js/`、`crates/dom_wasm/`、`crates/renderer/`、`crates/browser/`、`crates/shell/`。
- **極小交集（易於合併）**：
  - `crates/protocol/src/viz.rs`：`R1` 只動 `CompositorFrameSinkSender` 與新增 `ToSink`（檔案尾端）；`G1`/`G2` 動 `SharedQuadState`、`DrawQuad`、`CompositorRenderPass`（檔案中段）。
  - `crates/compositor/src/proxy_main.rs` 與 `crates/compositor/src/layer_tree_host_impl.rs`：`R1` 改 `CompositorHandle` / `CompositorRunner` 多 `ProxyImpl` 與抽 `Arc<RasterPool>`；`G1`/`G2` 改 `PropertyTrees`、`TransformNode`、`EffectTree` 與 quad 產出。
- **`R1` 完全不動**：`crates/gfx/`、`crates/paint/`、`crates/viz/`（`viz::Display` 已原生支援多 `FrameSinkId`）。

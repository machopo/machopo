# RFC 0139 的細節：現況盤點、與 `R1` / 舊 `0131` 對照、協定欄位與 WPT 範圍

這份是 `README.md` 的技術補充，集中記錄：(1) 2026-11-30 `main`（`1f805841`，`R1` 完成後）的現況與接觸點；(2) `R1` 已解決與 `W1` 仍需補強的舊 `0131` 第 3 段實戰清單；(3) `protocol`、`browser`、`dom`/`dom_api`/`dom_js`、`renderer`、`shell` 的具體介面規劃；(4) WPT 與 wdspec 驗收清單。

## 1. 現況盤點（2026-11-30，`main` `1f805841`）

`R1`（[RFC 0136](../0136-multi-local-root-foundation/README.md)）完成後，多 `LocalRootWidget` 與共用 `RenderProcessHosts` 底座已全數到位：

- **`protocol`**（`crates/protocol/src/`）：
  - 三身分已徹底分離：`LocalFrameToken`（每次建立實例全新隨機配發）、`DevToolsFrameToken`（跨換行程穩定）與 `PageToken`（分頁層身分）。
  - 所有控制訊息採 `Routed<M>`，Viz 採 `ToSink { frame_sink_id, msg }`；`RendererHostMsg::is_process_level()` 與 `refusal()` 已就緒；`CommitNavigation` 已帶 `script_engine`（由 Browser `protocol::prescan` 決定）。
  - 尚缺：`RendererHostMsg::{CreateNewWindow, DidChangeName, RequestClose}`、`RendererMsg::NewWindowCreated`、`CreateNewWindowReply`、`CommitNavigation.frame_name: Option<String>`。
- **`browser`**（`crates/browser/src/`）：
  - `RenderProcessHosts` 已提供 `share`、`instance_for`、`add_local_root`、`release_local_root`、`route`（含 `Route::Retired` 晚到拒絕）、`tabs_of` 與三態 `Forwarding::{All, Gone, Nothing}`；`ChannelHost` 具 `ViewSinks` 白名單；`RenderProcessHost::shutdown() -> bool` 偵測執行緒 panic。
  - `FrameTree` 以 `FrameTreeNodeId` 為主鍵並以 `reset_with_local_token` 跨換行程保留 `DevToolsFrameToken` 與進行中導覽；尚缺 `FrameTreeNode::name`（`window.name`）與 `set_initial_origin`。
  - `WebContents` 已有 `new_in_browsing_instance` 與 `open_url`（連結開新分頁）；尚缺 `new_window_in`（同 host 不送 `CreateLocalRoot`、登記 `ViewSinks` 與 `initial_loader`）、`create_new_window`、`InitiatedElsewhere`、`RequestClose` 與 `DomStorageContext::clone_namespace`。
- **`dom` / `dom_api` / `dom_js`**（`crates/dom/src/`、`crates/dom_api/src/`、`crates/dom_js/src/`）：
  - `dom::Cx` 已有 `notify_activation`、`has_transient_activation`、`consume_activation`（已於 `showPicker()` 使用），以及 `document_sandbox`、`SandboxFlags::POPUPS` / `PROPAGATES_TO_AUXILIARY_BROWSING_CONTEXTS`。
  - `dom_api::ScriptEngine` 與 `EngineLocalRoot` 已拆清 `PageId` 與 `LocalRoot`，`Layouts` 獨立裝箱並按 `layout.shows(doc)` 查找。
  - 尚缺：`dom::Window` 的 `opener`、`name`、`script_closable`、`closing`；`dom_api` 的 `Window::open`、`Window::name`、`Window::opener`、`Window::close`、features tokenizer、具名查找跨關聯分頁、連結 `rel=opener` 統一走 `CreateNewWindow`、`ScriptHost::{open_window, related_top_documents}`、`FrameClient::create_new_window`、`EngineLocalRoot::take_harness_results`；`dom_js` 的同步建立 `PageId` + `LocalRoot` + 初始 `about:blank`（含 `related_group`、`opener` 跨導覽接力、`destroy_local_root` 標記 `closed` 與清 `opener`）。
- **`renderer`**（`crates/renderer/src/`）：
  - `RenderThread` 已拆為 `local_roots` → `pages` → `engine` → `thread`（含 `ThreadShared`、`DevToolsViews`、`RequestUrls` 追蹤 `local_root`、`sync_call_of`、`tell_hidden_load`）。
  - 尚缺：`RendererFrameClient::create_new_window`（經 `sync_call_of(Some(self.local_root), ...)`）、`ThreadState::pending_opened_roots`、`RenderThread::adopt_opened_roots`（掛入新 `PageState` + `LocalRootWidget`、建立 `Frame` 與 `RenderFrames` 並記錄 `initial_loader`、補報已建子 frame 給 layout）、`DidChangeName`、`RequestClose`、初始空白頁 `document.title` 同步。
- **`shell`**（`crates/shell/src/`）：
  - `BrowserView` 已擁有 `RenderProcessHosts` 並處理 `Route::Renderer(tabs)`；`AutomationSession` 已於分頁移除時 `end_waits(..., TARGET_CLOSED)`。
  - 尚缺：`TabFactory::create_window`、`BrowserView::{open_window, begin_initiated_elsewhere}`、處理 `take_close_requested`、`AutomationSession` 於分頁移除時結算 `input_handled`、`about:demo` 與新的 `window-open.txt` 情境檔（置於 `tests/scenarios/`）。

## 2. 舊 `0131` 第 3 段踩雷盤點：已由 `R1` 解決 vs. `W1` 須守住的條目

對照封存的 `0131` 分支（`5eed93d7`）實戰紀錄：

### 已由 `R1`（RFC 0136）直接根治、無需在 `W1` 重做的問題

1. **先關啟動頁切斷共用 IO callback**：`R1` 的 `RenderProcessHosts::release_local_root` 僅在最後一個 local root 釋放時才清空 host 的轉送 callback。
2. **同一個 task 內 `window.open()` 緊接 `close()` 觸發 `UnknownLocalRoot`**：`R1` 的 `Hosted::retired_roots` + `Route::Retired` + 同步呼叫 `refusal()` 已完整處理。
3. **新分頁開在前景導致 opener 隱藏而等不到 `DidFinishLoad`**：`R1` 已實作 `ActiveRoot::tell_hidden_load`（隱藏 local root 在 `LoadProgress::Loaded` 時立刻送 `DidFinishLoad { frame_token: None, .. }`）。
4. **`FrameToken` 重用與 `closing_views` 順序問題**：`R1` 每次建立實例皆配發全新 `LocalFrameToken`，完全不重用。

### `W1` 實作時必須主動守住或補強的 9 個細節

1. **初始 `about:blank` 專屬 `initial_loader`**（舊 `0131` 遺留缺口）：`WebContents::new_window_in` 在同一個 `RenderProcessHost` 依新視窗初始 origin（考慮 sandbox `ORIGIN` 旗標）呼叫 `register_loader` 配發 `initial_loader` 並經 `CreateNewWindowReply::Created` 交給 renderer；renderer 在 `RenderFrames` 保存初始文件的 `loader`，使初始 `about:blank` 上的 `fetch()`、`document.cookie`、`URL.createObjectURL` 全部合法通過 IO thread 驗證。
2. **跨網站 `<iframe>` 呼叫 `window.open` 與 `ProcessLock` 防護**（舊 `0131` 未處理）：`create_new_window` 計算發起者 `SiteInfo`，若 `site_info::allows(host.site_info(), initiator_site)` 為 `false`，不進入同 host 路徑而改走跨站隔離（回傳 `Ignored`）。
3. **`FrontHost` 轉交 `open_window` 與 `related_top_documents`**：`#[calls_script]` 成員拿到的是 `FrontHost` 而非 `listeners::Host`，兩者都必須實作轉交，否則呼叫一律被擋。
4. **`window.open` 網址符合 `about:blank` 不重複導覽**：空字串或 `url_matches_about_blank` 停在初始 `about:blank`、不送 `BeginNavigation`（守住 `load-pageshow-events-window-open.html`）。
5. **script 建立的新頁接上 layout 前已插入的子 frame**：script 在 `window.open` 返回的同一個 task 裡就可能往 `w.document.body` 插入 `<iframe>`，因此待外層 `RenderThread::adopt_opened_roots` 替新 root 設上 `Frame`（layout）時，須補呼叫 `child_frame_created` 告知既有子 frame，避免 debug build 斷言失敗。
6. **初始 `about:blank` 的 `document.title` 同步**：將「上次已報標題」改存於 `LocalRoot` / `Frame`（不綁死在 `DocumentLoader`），使停留於初始空白頁的視窗設定 `document.title` 也能更新分頁標題。
7. **`opener` 跨雙向導覽接力**：被開方導覽時新 window 繼承舊 `opener`；opener 自己導覽時，所有仍指向舊 opener window 的其他 window 須將 `opener` 改指向新的 window（否則之後 opener 關閉時舊文件未被 discard，導致 `opener` 不會歸 `null`）。
8. **`window.name` 跨導覽與既有測試變數撞名**：子 frame 連續導覽兩次須持續繼承 `name`；主 frame 跨換行程由 Browser `FrameTreeNode::name` 透過 `CommitNavigation.frame_name` 帶回；既有 `dom_js` 測試若在全域寫 `var name = ...` 會撞上 `Window.prototype.name` accessor，須同步調整測試變數名稱。
9. **點擊內 `window.close()` 的自動化輸入結算**：`AutomationSession` 偵測分頁移除時主動完成該分頁等待中的 `input_handled`，避免情境測試卡在 `Machopo.waitForInputHandled`。

## 3. 關鍵協定與資料結構設計

### `protocol::renderer`

```rust
pub enum CreateNewWindowReply {
    /// Popup blocker blocked it, or embedder does not open tabs.
    Blocked,
    /// Opened in a separate browsing context group / process (`noopener`,
    /// `noreferrer`, link `_blank` without `rel=opener`, or cross-site iframe
    /// incompatible with the current process lock); `window.open` returns null.
    Ignored,
    /// Opened in the opener's renderer process (`LocalRootWidget` created
    /// synchronously after this reply, without a separate `CreateLocalRoot`).
    Created {
        page: crate::PageToken,
        local_root: crate::LocalFrameToken,
        devtools_frame_token: crate::DevToolsFrameToken,
        frame_sink_id: crate::viz::FrameSinkId,
        visual_properties: VisualProperties,
        hidden: bool,
        focused: bool,
        initial_loader: u64,
    },
}
```

- `RendererHostMsg::CreateNewWindow { request_id: u64, opener: LocalFrameToken, url: String, name: String, user_gesture: bool, noopener: bool }`（`[Sync]`，經 `sync_call_of(Some(local_root), ...)`，若該 local root 於 `retired_roots` 則 `refusal()` 回 `NewWindowCreated { request_id, reply: Blocked }`）。
- `RendererMsg::NewWindowCreated { request_id: u64, reply: CreateNewWindowReply }`（直接走 `post_reply` 喚醒同步等待）。
- `RendererHostMsg::DidChangeName { frame: LocalFrameToken, name: String }`。
- `RendererHostMsg::RequestClose`（由 `Routed<RendererHostMsg>` 的 `local_root` 對應至目標 `WebContents`）。
- `RendererMsg::CommitNavigation` 新增 `frame_name: Option<String>`（僅 main frame 帶值）。

### `browser` 生命週期與安全邊界

1. `CreateNewWindow` 收到時，先在 `self.frame_tree` 以 `LocalFrameToken` 查 `opener`：不存在 → `BadMessageReason::NavigationByUnknownFrame`；有 `SandboxFlags::POPUPS` → `BadMessageReason::NewTabOfSandboxedFrame`。
2. 檢查 `!self.opens_windows || !(asked.user_gesture || self.launch.flags.automation)` → 立即回 `Blocked`。
3. 檢查發起者網站相容性（決策 2）：計算新視窗初始 origin（若 `sandbox` 帶 `PROPAGATES_TO_AUXILIARY_BROWSING_CONTEXTS` 則繼承 sandbox，且含 `SandboxFlags::ORIGIN` 時為 opaque）；計算 `initial_site = SiteInfo::of_document("about:blank", &initial_origin)`，確認 `site_info::allows(host.site_info(), initial_site.as_ref())`。若為 `noopener` 或不相容於當前 `ProcessLock`，走 `effective_noopener = true`（開在獨立 host、由 Browser 導覽並回 `Ignored`）。
4. 同 host 路徑（`WebContents::new_window_in`）：
   - 產生全新 `PageToken`、`LocalFrameToken`、`DevToolsFrameToken` 與 `FrameSinkId`。
   - 透過 `hosts.share(&opener.site_instance, local_root, tab)` 掛入同一個 `RenderProcessHost` 與 `BrowsingInstance`（不另送 `CreateLocalRoot`）。
   - 設定 `FrameTree` 的 `pending_sandbox`、`set_initial_origin`（含正確 `StorageKey`）與 `set_name`。
   - 呼叫 `DomStorageContext::clone_namespace(opener.tab, made.tab)` 複製 `sessionStorage`（在 `CreateNewWindow` 回覆前送入 storage thread，FIFO 順序確保先於新視窗的 `OpenStorageArea`）。
   - 於 `RenderProcessHost` 登記 `ViewSinks`（`frame_sink_id`）並依初始 origin 呼叫 `register_loader` 配發 `initial_loader`。
   - `BrowserView::open_window` 將新分頁加入分頁列（位於 opener 右側）並呼叫 `opener.window_opened(&params, &contents, initial_loader)` 送出 `NewWindowCreated::Created`。

### `renderer` 同步建立與 `RenderThread` 掛載

- `RendererFrameClient::create_new_window` 透過 `scheduler.sync_call_of(Some(self.local_root), ...)` 阻塞等待 `NewWindowCreated`。
- 收到 `Created { page, local_root, devtools_frame_token, frame_sink_id, visual_properties, hidden, focused, initial_loader }` 後：
  - 建構新 local root 所需的 `BrowserSender::bound(local_root)`、`RendererFrameClient`、`RendererLoadSink`、`RendererStorageHost`、`FrameWidget`（附在 `CompositorHandle` 上）與 6 個 DevTools agents，將未掛載的 `PendingOpenedRoot` 推入 `ThreadState::pending_opened_roots`（`Rc<RefCell<Vec<...>>>`，單一 main thread 上僅於建立與 task 結尾借用一次）。
  - 回傳 `dom_api::OpenedPage` 給 `dom_js::frames::open_window`：在同一次呼叫內建立 `PageId`、`LocalRoot`、V8 context（複製 opener 的 security token，或 sandbox `ORIGIN` 時配新 opaque token）、初始 `about:blank` 文件（設 `opener`、`name`、`script_closable = true`、sandbox、origin source、填入 `<html><head></head><body></body></html>`），回傳 `Window` 給 script。
  - 若 `url` 非空且不符 `about:blank`，透過新視窗自己的 `FrameClient::navigate`（`initiator = opener`）發出 `BeginNavigation`。
- 當前 task 返回 `RenderThread` 外層（及 `after_task` 開頭）時，呼叫 `RenderThread::adopt_opened_roots()`：取出 `pending_opened_roots`、建立對應 `PageState` 與 `LocalRootWidget`、註冊 `DevToolsViews`、把 `Frame`（layout）交給新 `LocalRoot`（連帶把初始 `about:blank` 設為 `RenderFrames` 的頂層文件並記下 `initial_loader`，以及補報已建子 frame）、排入首幀繪製。

## 4. WPT 與 wdspec 驗收目標

沿用原 [RFC 0131 details.md](../0131-window-open/details.md) 盤點（本機 WPT commit 釘在 `third_party.toml`）：

- **WPT 既有清單中標註等待 `window.open` 的目錄**：
  - `url/failure.html`（`window.open()` 錯誤測試）
  - `webstorage/`（`storage_local_window_open`、`storage_session_window_open`、`storage_session_window_reopen`、`event_local_window_open_oldvalue`、`event_session_window_open_scope`）
  - `html/browsers/sandboxing/`（`sandbox-disallow-popups`、`sandbox-popup-inherits-script-blocking` 等）
  - `html/browsers/browsing-the-web/initial-empty-document/`（`window-open-aboutblank`、`window-open-nourl`、`load-pageshow-events-window-open`、`window-open-history-length` 等）
  - `html/browsers/browsing-the-web/replace-before-load/`（`window-open-popup*`）
  - `html/browsers/windows/browsing-context-names/`（核對並評估納入 `tests/wpt/include.txt`）
  - `html/browsers/the-window-object/` 與 `html/user-activation/` 相關檔案
- **wdspec**：
  - `webdriver/tests/classic/execute_script/execute.py`、`webdriver/tests/classic/new_window/new_tab.py`、`webdriver/tests/classic/new_window/new_window.py` 等視窗相關測試。
- **跨網站彈窗的測試**（例如 `cookies/samesite/` 跨站彈窗 `postMessage`、partitioned storage 跨站彈窗）屬 **`S1`** 範圍，在預期結果標註原因並留待 `S1` 解開。

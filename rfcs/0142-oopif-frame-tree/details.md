# RFC 0142 的細節：現況盤點、協定型別與跨行程狀態轉移

這份是 `README.md` 的技術補充，集中記錄：(1) 2026-11-30 `main`（`5233b8d4`）各 crate 的精確盤點與現行單行程假設；(2) `protocol` 新增型別與訊息草案；(3) `FrameTreeNode` / `RenderFrameProxy` 在 5 種典型拓樸下的狀態轉移；(4) `SiteInfo` / `ProcessLock` 在雙模式下的核對表；(5) 與平行進行中的 `W2`（[RFC 0141](../0141-cross-origin-opener-policy/README.md)，COOP）及暫停中的 [RFC 0140](../0140-document-domain/README.md) 的介面邊界。

## 1. 現況程式碼盤點（2026-11-30，`main` `5233b8d4`）

### 1.1 `crates/protocol`

- `crates/protocol/src/lib.rs`：
  - 已有 `TabId(u32)`、`PageToken(u64)`、`LocalFrameToken([u8; 16])`、`DevToolsFrameToken([u8; 16])`。
  - 尚無 `RemoteFrameToken([u8; 16])`、`FrameToken` 與 `FrameReplicationState`。
- `crates/protocol/src/renderer.rs`：
  - `Routed<M> { local_root: Option<LocalFrameToken>, msg: M }` 走既有的 2-destination control channel。
  - `RendererMsg::CreateLocalRoot` 已包含 `is_main_frame: bool` 與 `page: PageToken`，尚未帶 `parent: Option<RemoteFrameToken>` 或 `replication: FrameReplicationState`。
  - `RendererHostMsg::BeginNavigation`、`DidChangeFramePolicy`、`DidChangeSrcDoc`、`DidDetachFrame` 目前一律收 `LocalFrameToken`（尚無法表示父行程對遠端 `<iframe>` 改 `src`/`srcdoc`/`sandbox` 或移除）。
  - `RendererHostMsg::is_process_level()`（`RendererReady | RendererGone | RevokeBlobUrl`）與 `refusal()`（`OpenStorageArea` / `CreateNewWindow`）皆已就緒。

### 1.2 `crates/browser`

- `crates/browser/src/frame_tree.rs`：
  - `FrameTreeNodeId(u64)` 為穩定主鍵；`FrameTreeNode` 已有 `parent`、`children`、`devtools_token`、`local_token`、`unique_name`、`name`、`url`、`committed_real_load`、`history_place`、`origin`、`storage_key`、`local`、`srcdoc`、`pending_sandbox`、`sandbox`、`committing`、`navigation`、`document_load`。
  - 缺口：節點沒有 `site_instance`、`handle`、`local_root`、`frame_sink_id`、`crashed` 與 `proxies`；`by_local` 未限定來源 `RendererId`；`reset_with_local_token` 假設單一主行程。
- `crates/browser/src/site_info.rs`：
  - `SiteInfo::{Web(Site), File, BuiltIn(String)}`；`allows(lock, top: Option<&str>)` 檢查 `top_frame_site`。
  - 缺口：尚無 `origin` 維度，且尚未提供依 `frame_site`／`origin` 檢查的 `allows_origin`。
- `crates/browser/src/site_instance.rs` 與 `render_process_host.rs`：
  - `RenderProcessHosts` 已支援單一 `RenderProcessHost` 服務多個 `SiteInstance` 與多個 `HostedLocalRoot { local_root, tab, node }`，並提供 `instance_for(browsing_instance, site, engine)`、`share`、`add_local_root`、`release_local_root`、`route`、`tabs_of`。
  - `RenderProcessHost::register_loader` 目前比對 `params.trusted.top_frame_site.as_deref()`，而非 `params.origin` / `params.trusted.frame_site`。
- `crates/browser/src/web_contents.rs`：
  - 單行程假設集中點：
    - 欄位：`site_instance`、`handle`、`frame_sink_id`、`crashed`、`entries_heard` 皆平放在 `WebContents` 上。
    - `is_current_renderer(renderer)` 只比對 `self.handle.id()`。
    - `commit()` 僅在 `frame == self.frame_tree.root()` 決定 `SiteInfo`、`ScriptEngineKind` 與換行程，子 frame 一律落在 `self.site_instance` 與 `self.handle`。
    - `on_renderer_message` 未接收來源 `RendererId`，無法核對 `LocalFrameToken` 是否真的屬於發送者行程。
    - `cancellation_windows_ended` 只以 `begin_id: u64` 搜尋整棵樹（跨行程時各行程計數獨立，會撞號）；`dropped` 一律送 `self.handle`。
    - `renderer_gone` 一律把整頁標為 `self.crashed = true` 並清空整棵樹。
    - `open_storage_area` 與 `create_new_window` 一律用主行程的 `self.site_instance` 與 `self.handle` 核對與回覆。
- `crates/browser/src/navigation_controller.rs`：
  - `TreeNode` 以 `unique_name` 定位 frame，結構本身與行程無關；但 `kept_site` / `committing_site` / `did_commit` 目前只對主 frame 讀寫 `FrameNavigationEntry::site_info`，且 `WebContents::traverse` 與 `send_history_offset_and_length` 只送 `self.handle`。

### 1.3 `crates/renderer`、`dom`、`dom_api`、`dom_js`

- `crates/renderer/src/render_thread.rs`、`documents.rs`、`render_frame.rs`：
  - `RenderThread` 已完成 `local_roots` → `pages` → `engine` → `thread` 三層拆分與 drop 順序。
  - `commit_navigation_body` 以 `Some(frame) == self.root.render_frames.top_local_token()` 判斷 `main_frame`，在 OOPIF 子 local root（`is_main_frame == false`）時會把子 local root 誤判為主頁，誤觸發 `paint_holding`、`UpdateTitle`、`RequestClose`、`DidReceiveUserActivation` 等主頁專屬邏輯。
- `crates/dom/src/frame.rs`、`crates/dom_api/src/frame.rs`、`crates/dom_js/src/frames.rs`：
  - `dom_api` 多處以 `cx.content_document(owner).is_some()` 判斷 `<iframe>` 是否有 browsing context（`SrcChanged`、`SrcdocChanged`、`SandboxChanged`、`remove_child_frame`、`content_document`、`content_window`、`child_windows`）。
  - `dom_js::Frames` 強制每個 `Frame` 皆有本地 `v8::Global<v8::Context>` 與 `NodeRoot`，且多處以 `parent.is_none()` 等同於頂層主 frame（`navigate` 的 `is_top`、`tell_lifecycle`、`clear_openers_to`、`create_window_reusing` 的 `is_root`、`window.close()`、`sandbox_allows_navigation`）。

### 1.4 `crates/shell`

- `crates/shell/src/main.rs`：CLI 目前有 `--single-process` / `--process-per-tab`（預設），尚無 `--site-per-process`；`main.rs` 內的單元測試會核對 `--help` 與旗標解析一致。
- `crates/shell/src/browser_view.rs`：
  - `on_contents_event` 處理 `Route::LocalRoot { tab, .. }` 時丟棄 `node`/`local_root` 並用 `contents.is_current_renderer(renderer)` 過濾；`Route::Renderer`、`Route::Bad` 與 `BadMessage` 亦同。在 OOPIF 下必須改為傳入來源 `renderer`（與 `local_root`），並以 `contents.has_renderer(renderer)` 判斷歸屬。
  - `begin_initiated_elsewhere` 須比對目標 frame 所屬的 `RendererId` 而非永遠比對主行程的 `renderer_id()`。
  - `BrowserWindow::destroy` 目前只對主 `frame_sink_id()` 送 `InvalidateFrameSinkId`，分頁關閉時須一併回收整棵 `FrameTree` 內所有子 local root 的 `FrameSinkId` 與 host 參照。

---

## 2. `protocol` 新增型別與訊息草案（選項 A）

```rust
/// 128-bit random identifier for a `RemoteFrame` proxy instance inside one
/// renderer process (Blink's `RemoteFrameToken`). Never reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RemoteFrameToken(pub [u8; 16]);

/// Identifies either a local frame or a remote frame proxy within the
/// sending/receiving renderer process (Blink's `FrameToken`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FrameToken {
    Local(LocalFrameToken),
    Remote(RemoteFrameToken),
}

/// Serialized document origin replicated to remote proxies (tuple or opaque).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReplicatedOrigin {
    Opaque,
    Tuple {
        scheme: String,
        host: String,
        port: u16,
    },
}

/// Frame state replicated by Browser to all `RenderFrameProxy` instances
/// (Chromium's `blink::mojom::FrameReplicationState`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameReplicationState {
    pub name: String,
    pub origin: ReplicatedOrigin,
    pub sandbox: SandboxFlags,
}
```

### 新增／調整的 `RendererMsg`（皆為非同步單向訊息）

1. **`CreateLocalRoot`（擴充）**：新增 `parent: Option<RemoteFrameToken>`（`is_main_frame == false` 時指向父節點在本行程的 `RemoteFrameToken`）與 `replication: FrameReplicationState`。
2. **`CreateRemoteFrame`**（`local_root: None`，process-level）：
   - `{ page: PageToken, token: RemoteFrameToken, devtools_frame_token: DevToolsFrameToken, parent: Option<FrameToken>, is_main_frame: bool, replication: FrameReplicationState }`
   - 在目標行程建立該行程尚未持有的遠端祖先／兄弟節點（例如為新進入本分頁的 Process B 建立主頁 A 的 `RemoteFrame`）。
3. **`SwapLocalToRemote`**（routed to `local_root`）：
   - `{ frame: LocalFrameToken, remote: RemoteFrameToken, replication: FrameReplicationState }`
   - 通知舊行程將本地 frame 卸載並原地替換為 `RemoteFrame`（若為 `<iframe>` 子 frame，保留 `<iframe>` 並改綁 `remote`，移除本地 `FrameView` 與 `content_document`，不回報 `DidDetachFrame`）。
4. **`SwapRemoteToLocal`**（routed to `local_root`）：
   - `{ remote: RemoteFrameToken, new_local: LocalFrameToken, devtools_frame_token: DevToolsFrameToken, sandbox: SandboxFlags }`
   - 通知父行程把掛在 `<iframe>` 上的 `RemoteFrame` 原地換回本地子 frame（隨後立即接收 `CommitNavigation { frame: new_local, ... }`）。
5. **`DeleteRemoteFrame`**（`local_root: None`）：
   - `{ remote: RemoteFrameToken }`
   - 當節點從 `FrameTree` 移除或該行程不再需要此代理時刪除 `RemoteFrame`。
6. **`DidUpdateReplicationState`**（`local_root: None`）：
   - `{ remote: RemoteFrameToken, replication: FrameReplicationState }`
   - 當某節點的 `name`、`origin` 或 `sandbox` 改變時，Browser 廣播給所有持有該節點 proxy 的其他行程。
7. **`ChildFrameCrashed`**（routed to `local_root`）：
   - `{ remote: RemoteFrameToken }`
   - 通知父行程該遠端 `<iframe>` 的子行程已崩潰（`F1` 記錄 `RemoteFrame::crashed = true`，`F2` 據此繪製 sad frame）。

### 調整的 `RendererHostMsg`

- `BeginNavigation.frame`、`DidChangeFramePolicy.frame`、`DidChangeSrcDoc.frame`、`DidDetachFrame.frame` 改為 `FrameToken`：
  - 父行程對處於 remote 狀態的 `<iframe>` 修改 `src`、`srcdoc`、`sandbox` 或將 `<iframe>` 自 DOM 移除時，攜帶 `FrameToken::Remote(remote_token)` 通知 Browser；Browser 透過 `(sender_renderer, remote_token)` 查回對應 `FrameTreeNodeId`，並驗證發送端正是該節點父節點的 `current.renderer_id`（防止無關行程竄改或移除他人的子 frame）。

---

## 3. 五種跨行程拓樸與狀態轉移（C1 雙槽位模型）

每個 `FrameTreeNode` 同時持有 `current: FrameHost` 與 `speculative: Option<FrameHost>` 雙槽位（加短暫的 `retired_child_tokens` 集）：跨行程子 frame 在 `commit()` 收到 HTTP 回應後建立 `speculative` 並送 `CommitNavigation`，**保留原 `current` 存活**；待目標行程回報 `DidCommitNavigation` 後才原子升格 `speculative` → `current` 並卸載或轉換舊 `current`。若在 `DidCommitNavigation` 前有新導覽取代或 `speculative` 行程崩潰，只需丟棄 `speculative`，原 `current` 完好無損。

### 3.1 `A → B`（Local → Remote 跨站子 frame）

1. 主頁 `A`（Process A）插入 `<iframe src="https://b.test/">`：
   - Process A 建立初始 `about:blank` 本地子 frame `L1`，送 `DidCreateChildFrame(parent=L_main, frame=L1)` 與 `BeginNavigation(frame=Local(L1), initiator=L_main, id=b1, url="https://b.test/")`。
2. Browser 收到 `https://b.test/` 回應，在 `commit()` 看到 `site_per_process == true` 且 `SiteInfo(b.test) != SiteInfo(a.test)`：
   - 透過 `hosts.instance_for(browsing_instance, Some(&site_b), engine)` 取得既有 `SiteInstance(B)` 或啟動新 Process B。
   - **為 Process B 補齊代理**（`create_proxies_for_site_instance`）：若 Process B 尚未有本分頁主節點的 proxy，配發 `R_main_in_B`，送 `CreateRemoteFrame(page, token=R_main_in_B, parent=None, is_main_frame=true, replication=main_rep)` 給 Process B 並記進 `root.proxies[B]`。
   - **在 Process B 建立子 local root 並掛進 `child.speculative`**：配發全新 `LocalFrameToken L2` 與新 `FrameSinkId`，向 `ViewSinks` 登記並送 `CreateLocalRoot(local_root=L2, page, is_main_frame=false, parent=Some(R_main_in_B), replication=child_rep)`，接著送 `CommitNavigation(frame=L2, ...)`。此時 `child.current` 仍為 `A/L1`（尚未通知 Process A 切換），A 的任何 in-flight 訊息仍合法路由至 `child.current`。
3. Process B 回報 `DidCommitNavigation(frame=L2, ...)`：
   - Browser 原子將 `child.speculative`（`B/L2`）升格為 `child.current`。
   - **將 Process A 的 `L1` 原地轉為 proxy**：配發 `R_child_in_A`，送 `SwapLocalToRemote(frame=L1, remote=R_child_in_A, replication=child_rep)` 給 Process A（若 Process A 上原 `L1` 底下還有子孫，一併遞迴卸載清理），在 `child.proxies[A]` 登記 `R_child_in_A`，並將 `L1` 放入 `retired_child_tokens` 忽略 Process A 在 `SwapLocalToRemote` 送達前最後數微秒的殘留訊息。

### 3.2 `A → B1` 與 `A → B2`（同分頁兩個同站跨站 iframe 共用 Process B）

1. 第二個 `<iframe src="https://b.test/other">` commit 時，`hosts.instance_for(browsing_instance, Some(&site_b), engine)` 直接命中已存在的 Process B！
2. Process B 已經有 `root.proxies[B] == R_main_in_B`（不用重建），且對 `B1` 來說 `B1` 本身就在 Process B 內（若已存在其他站點如 C 則同步補 proxy）；Browser 直接在 Process B 送出第二則 `CreateLocalRoot(local_root=L3, page, is_main_frame=false, parent=Some(R_main_in_B), ...)` 與 `CommitNavigation(frame=L3, ...)` 掛進 `B2.speculative`，待 `DidCommitNavigation(L3)` 升格並把 A 端舊 local child 換為 `RemoteFrame`。
3. 結果：Process B 承載兩個獨立 `LocalRootWidget`（各自獨立 `LocalFrameToken` 與 `FrameSinkId`），共享同一 V8 isolate 與 `PageToken`，零額外 OS process。

### 3.3 `A → B → A`（嵌套回主頁網站，同分頁同行程多 `LocalRootWidget`）

1. Process B 內的頁面插入 `<iframe src="https://a.test/inner">`：
   - 初始時在 Process B 建立本地子 frame `L_b_child`，導覽至 `https://a.test/inner`。
2. Browser 在 `commit()` 看到目標 `SiteInfo(a.test)`，呼叫 `hosts.instance_for(browsing_instance, Some(&site_a), engine)` 命中**主頁的 Process A**！
3. Process A 已經有主節點 `L_main`（本地）與 `B` 的代理 `R_b_in_A`（遠端）；Browser 直接在 Process A 送出 `CreateLocalRoot(local_root=L_a_inner, page, is_main_frame=false, parent=Some(R_b_in_A), ...)` 與 `CommitNavigation(frame=L_a_inner, ...)` 掛進 `speculative`，待 Process A 回報 `DidCommitNavigation(L_a_inner)` 後升格為 `current`，同時送 `SwapLocalToRemote` 給 Process B 把 `L_b_child` 換成 `R_inner_in_B`。
4. 結果：Process A 同時持有頂層 `LocalRootWidget(L_main, is_main_frame=true)` 與子層 `LocalRootWidget(L_a_inner, is_main_frame=false)`，同屬一個 `PageToken`；兩者皆使用 `R1` 的 `HostedLocalRoot` 獨立路由，絕不撞號。

### 3.4 遠端 `<iframe>` 導回同站 `A`（Remote → Local）或導往第三站 `C`（Remote → Remote）

1. **Remote → Local**：父頁 A 執行 `iframe.src = "https://a.test/back"`：
   - Process A 看到 `<iframe>` 綁著 `R_child_in_A`，送 `BeginNavigation(frame=Remote(R_child_in_A), initiator=L_main, id=b2, url="https://a.test/back")`。
   - Browser 確認目標 `SiteInfo(a.test)` 等於父節點的 `SiteInstance(A)`：配發新 `LocalFrameToken L4`（不重用舊的 `L1`），掛入 `child.speculative`（此實例附掛於父節點 `L_main` 之下而非獨立 local root），對 Process A 送 `SwapRemoteToLocal(remote=R_child_in_A, new_local=L4, devtools_frame_token, sandbox)` 緊接 `CommitNavigation(frame=L4, begin_id=Some(b2), ...)`（移除 `child.proxies[A]`）。
   - Process A 回報 `DidCommitNavigation(L4)` 後，Browser 原子升格 `child.speculative`（`A/L4`）為 `child.current`，並釋放 Process B 裡的舊子 local root（`hosts.release_local_root(B, L2)`：若 Process B 已無其他 local root，直接優雅結束 Process B；否則僅送 `DestroyLocalRoot(L2)` 並按需維持或清理 Process B 上的 proxy）。
2. **Remote → Remote**：遠端 B 改導往 `https://c.test/`：
   - Browser 在 `commit()` 於 Process C 建 `L3` 掛入 `child.speculative` 並送 `CommitNavigation(L3)`（Process B 的 `L2` 仍活著、父端 `R_child_in_A` 維持不變）；待 Process C 回報 `DidCommitNavigation(L3)` 後升格為 `current`，對父端 `R_child_in_A` 僅送 `DidUpdateReplicationState`（無需重建 `RemoteFrame`），並釋放 Process B 的 `L2`。

### 3.5 子行程崩潰（含 `speculative` 崩潰與 `A → B → A` 巢狀回收）與恢復

1. Process B 崩潰（或送出壞訊息被 Browser kill）：
   - `RenderProcessHosts::route` 回傳 `Route::Renderer(tabs)`（`RendererGone`），`BrowserView` 交給 `WebContents::renderer_gone_for(hosts, renderer_b)`。
2. `WebContents::renderer_gone_for` 掃描 `FrameTree`：
   - **若崩潰行程屬於某節點的 `speculative`**：直接清除該節點的 `speculative`、通知 `NavigationController::did_stop`，原 `current` 完全不受影響（不進入 sad frame）。
   - **若根節點 `current` 屬於 `renderer_b`**：維持既有整頁 sad tab，同時遞迴釋放所有存活子行程的 local root。
   - **若僅子節點 `current` 屬於 `renderer_b`**：主分頁維持存活；找出所有 `current.renderer_id == renderer_b` 且其祖先不在崩潰集合的最上層節點（即 `B`）：
     - 先遞迴移除 `B` 底下所有子孫節點（包含住在 Process A 的孫子 `L_a_inner`：呼叫 `hosts.release_local_root(A, L_a_inner)` 送 `DestroyLocalRoot(L_a_inner)`，並通知其他行程送 `DeleteRemoteFrame`；因為 `A` 仍有主頁 `L_main`，Process A 完好無傷）。
     - 清除所有節點上 `proxies.remove(&renderer_b)`。
     - 取消 `B` 正在進行的 `navigation`/`document_load`，標記 `B.current.crashed = true`，送 `ChildFrameCrashed { remote: R_b_in_A }` 給父行程 A。
3. 恢復：
   - 父頁改 `iframe.src = "https://b.test/retry"`（或使用者按重新整理）：Browser 走正常導覽並在 `commit()` 啟動新的 Process B2 掛進 `B.speculative`、送出新的 `CreateLocalRoot` + `CommitNavigation`；待 B2 回報 `DidCommitNavigation` 後升格為 `B.current`（`crashed = false`），父頁的 `RemoteFrame`（`R_b_in_A`）繼續有效，無需重建 `<iframe>`（僅更新 `crashed = false` 與 `DidUpdateReplicationState`）。

---

## 4. `SiteInfo` 與 `ProcessLock` 雙模式核對表（選項 A）

| 檢查點 | `site_per_process == false`（預設） | `site_per_process == true`（`F1`） |
| --- | --- | --- |
| `commit()` 站點決定與鎖檢 | 僅 main frame 算 `SiteInfo`、`admits` 與 `set_site_info`；子 frame 留主行程 | **每個 frame（main + 子 frame）** 依決策 3 算 `SiteInfo`，不合即換 `SiteInstance` 並對目標行程做 `admits` / `set_site_info` |
| `RenderProcessHost::register_loader` | `allows(lock, params.trusted.top_frame_site)` | `allows_origin(lock, &params.origin)`（查 frame 自己的 site，若鎖帶 `origin: Some(o)` 另要求 `o == params.origin`） |
| `WebContents::open_storage_area` | `allows(lock, storage_key.top_level_site)`，回覆給主行程 | `allows_origin(lock, storage_key.origin)`，依該 frame 所屬 `SiteInstance` 核對並回覆給該 frame 所在行程 |
| `WebContents::create_new_window` | 以主行程 `SiteInstance` 檢查 `lock_allows`；跨站 iframe 觸碰主行程鎖被迫降級 `noopener` | 依 `opener` 節點所屬 `SiteInstance` 檢查：跨站 OOPIF iframe 本就住在自己的 `b.test` 行程，開 `b.test` 彈窗自然通過 `ProcessLock`！ |
| `WebContents::on_renderer_message` 來源驗證 | 驗證 `renderer == main_renderer` | 驗證 `LocalFrameToken` 屬於某節點的 `current` 或 `speculative` 且其 `renderer_id == sender_renderer`（`retired_child_tokens` 則安全靜默忽略），以及 `RemoteFrameToken` 屬於 `(sender_renderer, parent_node)`；不合一律判 `BadMessage` 僅殺肇事行程 |

---

## 5. 與平行 `W2`（COOP）及暫停中 RFC 0140 的介面邊界

- **與 `W2`（COOP）的平行邊界**：
  - `W2` 只作用於頂層分頁導覽（`frame == frame_tree.root()`），透過解析 `Cross-Origin-Opener-Policy` 決定是否替換 `BrowsingInstanceId` 與清空 `window.name` / `opener`。
  - `F1` 在 `WebContents::commit()` 中刻意把「主 frame 計算 `BrowsingInstance` / 目標 `SiteInstance`」與「子 frame 計算目標 `SiteInstance` 及執行 Local↔Remote proxy 編排」拆成兩個清楚的輔助函式，使 `W2` 與 `F1` 合併時幾乎無結構衝突。
- **與 RFC 0140（`Origin-Agent-Cluster` & `document.domain`）的銜接**：
  - `F1` 依 RFC 0140 已決定的事項第 3 條，預先在 `SiteInfo::Web` 備好 `origin: Option<url::Origin>` 與 `allows_origin` 檢查邏輯及單元測試；待 RFC 0140 恢復實作並合入 `Origin-Agent-Cluster` header 解析與 `BrowsingInstance` OAC 表後，只需在 `SiteInfo::of_document`（或建構參數）為 `?1` 的 origin 傳入 `origin: Some(origin)`，即可同時對主 frame 與子 frame 啟用 origin-keyed process isolation。

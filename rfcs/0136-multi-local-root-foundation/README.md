# RFC 0136：通用多 `LocalRootWidget` 與共用 `RenderProcessHosts` 底座

- 開始日期：2026-11-29
- 狀態：🚧 已排程：2026-11-29
- 細節：`details.md`

[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖的 **`R1`**（M3 後半與 M4 OOPIF 共用的第一張底座 RFC；取代原 [RFC 0131](../0131-window-open/README.md) 第 1–2 段並預先對齊 M4 分層）。

## 摘要

目前 machopo 的 Browser、IPC、Compositor 與 Renderer 全線假設「1 個分頁 ＝ 1 個 `RenderProcessHost` ＝ 1 條 `Compositor` 執行緒 ＝ 1 個 `FrameWidget` ＝ 1 個 `ScriptEngine` 頂層 frame」：`WebContents` 直接以值擁有 `RenderProcessHost`，`ChannelHost` 綁死單一 `FrameSinkId`，`FrameToken` 同時承擔穩定節點身分與 IPC 路由鍵。這份 RFC 不直接加入 `window.open` 或跨站 `<iframe>` 行為，而是打好兩者共用的多 local-root 底座：

- 在 Browser 建立由表擁有的 `RenderProcessHosts`、`BrowsingInstanceId` 與 `SiteInstance`（無內部可變性、解除 1 host 綁死 1 `SiteInstance` 的限制），並將所有跨邊界控制／合成訊息升級為帶路由鍵的封裝（`Routed<M>` 與 `protocol::viz::ToSink` + `ViewSinks`）。
- 依 RFC 0135 已決定的事項第 2 條，從底座就分離 **穩定節點／DevTools 身分**（`FrameTreeNodeId` / `DevToolsFrameToken`）與 **單次實例路由鍵**（`LocalFrameToken`），徹底消除舊實例撞號、`closing_views` 順序假設與 compositor `ViewClosed` 回執。
- 在 Renderer 與 Engine（`dom_api`、`dom_js`、`dom_wasm`、`bindings`）拆清 **`Page`**（分頁層狀態）與 **`LocalRootWidget`**（local root 繪圖、輸入、layout、DevTools 層），並讓同一個 renderer process 以單一 `Compositor` 執行緒管理多個 `ProxyImpl`、共用 `RasterPool`、`ThreadShared` 與 per-local-root V8 inspector `context_group`，同時把 JS／wasm 判斷前移至 Browser（`ScriptEngineKind` prescan 與鎖定），移除 `replace_engine`。

## 動機

現況（2026-11-29，`main` `9894baba`；各 crate 符號盤點見 `details.md`）：

1. **行程與分頁 1:1 寫死**：`WebContents` 按值擁有 `RenderProcessHost`（`crates/browser/src/web_contents.rs`），`RenderProcessHost::launch` 把單一 `TabId` 與單一 `FrameSinkId` 寫死在 IO thread 的 `ChannelHost` 與轉送 closure 裡，無法讓多個分頁（同網站 `window.open`）或同分頁內多個 local root（OOPIF）共用一個 renderer process。
2. **控制通道與 Compositor 不支援多工**：`protocol::control_channel` 的 `to_renderer`／`to_browser` 沒有路由欄位；`CompositorReceiver::run` 只持單一 `Option<ProxyImpl>` 且 `ProxyMain::drop` 直接關閉整條 compositor 執行緒；每個 `LayerTreeHostImpl` 各自開一組 rayon tile worker pool。
3. **Renderer 與 Engine 攤平單一視圖**：`RenderThread` 直接平放 30+ 個單頁／單 widget 欄位；`Frame`（含 `elise::LocalToken`、`TextContext` 與 `FrameWidget`）藏在 `ScriptEngine` 單一 `LayoutCell` 內；`dom_js` 與 `dom_wasm` 硬編碼 `TOP = FrameId(0)`；`bindings::devtools` 硬編碼單一 `CONTEXT_GROUP = 1`；`replace_engine` 會在執行中摧毀整個 isolate 與 DOM，無法與多視圖並存。
4. **避免重蹈舊 RFC 0131 的結構債**：舊 `0131` 分支實戰驗證了 7 項好設計（`RenderProcessHosts` 表擁有權、單 compositor thread + `RasterPool`、`ToSink` + `ViewSinks`、per-view `context_group`、`ThreadShared`、Browser 端 `ScriptEngineKind` prescan 等），但也暴露出 `FrameToken` 未分離、`RenderView`/`EnginePage` 混層、`Hosted` 1-to-1 綁定等會在 M4 二次重構的問題（完整整理見 [RFC 0135 details.md](../0135-oopif-roadmap/details.md)）。

**目標**

1. Browser 側具備完整的 `BrowsingInstance` / `SiteInstance` / `RenderProcessHosts` 擁有權與路由模型，支援單一 `RenderProcessHost` 同時服務多個分頁與多個 `LocalRootWidget`（涵蓋同一分頁未來出現多個同 process local root 的 A-B-A 情境）。
2. `FrameTreeNodeId`、`DevToolsFrameToken` 與 `LocalFrameToken` 三身分邊界明確，實例 token 絕不重用，不依賴 compositor `ViewClosed` 同步回執。
3. Renderer 側具備通用多 `LocalRootWidget` 管線（共用單一 V8 isolate / `Dom` heap、單一 `Compositor` thread、共用 `RasterPool`、`ThreadShared`、獨立 V8 `context_group` 與獨立 `FrameSinkId`），且 `Page` 與 `LocalRootWidget` 分層清晰。
4. 既有的所有瀏覽器行為、單頁／多頁視窗、headless、DevTools、WebDriver、WPT 與情境測試維持全數通過、零回歸；並新增真實 multi-process 與 in-process 雙模式的多 `LocalRootWidget` 整合測試。
5. 與平行軌道 **`G1`/`G2`**（`compositor` 矩陣／多 pass、`viz`、`paint`）維持近乎零檔案衝突。

**不在範圍內**

- `window.open`、`opener`、`window.name`、具名查找與 popup blocker（下一張 **`W1`**）。
- `Cross-Origin-Opener-Policy`（**`W2`**）與跨 `BrowsingInstance` 的全域 process 上限重用（RFC 0135 已決定的事項第 6 條）。
- 跨網站 `<iframe>` 拆 process、`RemoteFrame` / `RemoteFrameToken`、`ProcessLock` 改查 `frame_site`、OOPIF 畫面嵌合與跨 process 輸入（**`F1`–`S1`**）。
- 任意 2D/4×4 `quad_to_target_transform` 與多 `CompositorRenderPass`（平行軌道 **`G1`/`G2`**）。

要解決的 `docs/limitations.md` 項目：本份是純架構底座，不直接移除使用者面對的已知限制條目；完成後更新 `docs/architecture.md` 的 process／thread／renderer 擁有權與 `Process 的邊界` 說明，以及受影響 crate 的 `README.md`。

## 設計概要

給使用者：一般瀏覽行為不變（既有視窗、分頁、DevTools、WebDriver 與無頭測試維持相同表現）。

給改 machopo 的人（特別是接續做 `W1`、`W2` 與 M4 `F1`–`S1` 的人）：

- **一個 `RenderProcessHost` 住在 `RenderProcessHosts` 表裡**：`WebContents` 不再按值擁有 host，而是持有 `Rc<SiteInstance>` 憑證；所有動到行程的操作帶入 `&mut RenderProcessHosts`，由編譯器靜態守住借用（無 `RefCell`）。
- **每建立一個 local root 就配一個全新的 `LocalFrameToken`**：無論是新分頁、跨站換回同一個 renderer，還是未來在同一個分頁裡開出 OOPIF local root，Browser 一律呼叫 `CreateLocalRoot` 並配發全新 `LocalFrameToken` 與新 `FrameSinkId`。所有控制訊息（`Routed<M>`）、compositor 任務與 Viz 繪圖（`ToSink`）各走各的實例身分，彼此不干擾、不撞號。
- **Renderer 明確拆成三層**：
  1. **Process / Thread 層（`RenderThread` / `ThreadState`）**：event loop scheduler、單一 `ScriptEngine`（V8 isolate + elise `Dom` heap）、單一 `CompositorHandle`（+ 共用 `RasterPool`）、`ThreadShared`（`LocalToken` + `TextContext`）、`Workers`、`CanvasEncoder`。
  2. **`Page` 層（`PageToken` / `PageId`）**：分頁層級狀態（`visibilityState`、`page_focused`、session history，未來 `W1` 放 `opener` 與具名查找、`F1` 讓同一分頁的多個同 process local root 共享）。
  3. **`LocalRootWidget` 層（`LocalFrameToken`）**：`Frame`（`FrameView` 樹 + `FrameWidget` + `LayerTreeHost<ProxyMain>`）、`VisualProperties`、輸入與游標、`RenderFrames`（本 local root 及其同 process 子 iframe 的 `FrameDocument`）、獨立 V8 inspector `context_group` 與 6 個 DevTools agents。

## 詳細設計

本份定出 5 項核心設計選擇，以下逐項比較選項、成本與 Chromium 對照，每一節最後標明選定方案（理由見「已決定的事項」）；詳細的欄位歸屬、訊息分類表與舊 `0131` 踩雷預防清單見 `details.md`。

### 決策 1：Frame 節點、DevTools 與實例路由的身分型別設計

| 選項 | 做法 | 優點 | 缺點 |
| --- | --- | --- | --- |
| **A（建議）** | **三身分徹底分離**：Browser `FrameTree` 改以 **`FrameTreeNodeId(u64)`** 為節點主鍵（存穩定 `devtools_token: DevToolsFrameToken` 與目前實例 `local_token: LocalFrameToken`）；`protocol` 定義 **`LocalFrameToken([u8; 16])`**（每次建立實例全新隨機配發、絕不重用，供 `Routed<M>`、所有 frame IPC 與 compositor `ProxyImpl` 使用；`F1` 補兄弟型別 `RemoteFrameToken`）與 **`DevToolsFrameToken([u8; 16])`**（跨 process swap 穩定，供 CDP `frameId`/`targetId` 與 WebDriver 使用）；`Hosted` 僅保留 `retired_roots: HashSet<LocalFrameToken>` 接住已送出 `DestroyLocalRoot` 後仍在路上的訊息，**不需要 `closing_views` 順序假設或 compositor `ViewClosed` 回執** | 完全對齊 RFC 0135 決策 2 與 Chromium；實例 token 永不重用，分頁往返或未來 Local ↔ Remote 切換徹底零撞號；`F1` 引入 `RemoteFrameToken` 時無須再改 IPC 與 `FrameTree` 主鍵；DevTools / WebDriver 穩定 ID 與 IPC 路由徹底解耦 | `R1` 需改動 `FrameTree` 主鍵與 `protocol`/`browser`/`dom_api`/`renderer` 約 250 處 `FrameToken` 引用（多為編譯器導引的機械更名） |
| **B** | **保留現有 `FrameToken` 當穩定 ID，外層另加 `LocalRootId(u64)` 僅作 `Routed<M>` 路由鍵**：`FrameTree` 主鍵與 `CommitNavigation.frame` 等訊息欄位維持舊的 `FrameToken` | `R1` 前期改動較少（少改約 100 處 `FrameToken` 引用） | 系統同時並存 `LocalRootId` 與 `FrameToken` 兩套概念；進入 `F1` 後，子 frame 的 Local ↔ Remote 切換仍會逼迫把 `CommitNavigation.frame` 等欄位拆成 `LocalFrameToken` / `RemoteFrameToken`，變成把重構延後並做兩次 |

**對照 Chromium**：Chromium 嚴格區分 `FrameTreeNodeId`（Browser 樹內建整數 ID）、`devtools_frame_token`（跨 process swap 穩定的 `base::UnguessableToken`，暴露給 CDP）與 `blink::LocalFrameToken` / `blink::RemoteFrameToken`（每次建立實例配發全新的 `base::UnguessableToken`，用於所有 Mojo IPC 路由）。定了 **A**（已決定的事項第 1 條）。

---

### 決策 2：`Page` 與 `LocalRootWidget` 在 `dom_api` / `dom_js` / `renderer` 的拆分粒度

| 選項 | 做法 | 優點 | 缺點 |
| --- | --- | --- | --- |
| **A（建議）** | **在 `R1` 就拆清兩層**：`dom_api::ScriptEngine` 管理 isolate 層級與 `PageId` 生命週期（`create_page` / `close_page` / `set_page_visible` / `set_page_focused` / `set_session_history`），同時提供 **`create_local_root(page, token, devtools_token)` / `destroy_local_root(root)`** 與 **`EngineLocalRoot` trait**（收攏 widget／local-root 層操作：`FrameLayout`、input、rendering update、`FrameClient`、`LoadSink`、`StorageHost`、`InputMonitor`、DevTools `context_group` 與 `devtools_page`）；`renderer` 對應拆出 `LocalRootWidget` 與輕量 `PageState`，`R1` 中每個頂層分頁建 1 個 `Page` + 1 個頂層 `LocalRootWidget` | 與 Blink（`blink::Page` vs `WebFrameWidgetImpl` + local root `LocalFrameView`）一對一對齊；未來 `W1` 直接在 `Page` 掛 `opener`/具名表、`F1` 直接在既有 `Page` 下新增 subframe `LocalRootWidget`（A-B-A 嵌套），`dom_api`、`dom_js` 與 `renderer` 全部零返工 | 比合併成單一 `EnginePage` 多約 100–150 行 `PageId` ↔ `LocalRoot` 索引與膠水程式碼（效能零開銷） |
| **B** | **沿用舊 `0131` 的單層 `EnginePage` + `RenderView`**：在 `R1` 把 `Page` 屬性與 widget 屬性放一起，留待 `F1` 再拆開 | `R1` 少一個 `PageId` 層級 | 違背 RFC 0135 的核心架構不變式 2；到 `F1` 必須把 `dom_api`、`dom_js`、`dom_wasm`、`renderer` 四個 crate 的所有呼叫點重拆第二次 |

**對照 Chromium**：Blink 的 `blink::Page` 掌管分頁層級（`VisibilityState`、`FocusController`、related pages），`WebFrameWidgetImpl` 掌管 local root 的 compositor／input／layout／visual properties；一個 `Page` 可掛載多個同 process local root（A-B-A）或只掛載 subframe local root。定了 **A**（已決定的事項第 2 條）。

---

### 決策 3：多 `LocalRootWidget` 生命週期統一走 `CreateLocalRoot`（含第一個）還是第一個綁在 `ChildInit`

| 選項 | 做法 | 優點 | 缺點 |
| --- | --- | --- | --- |
| **A（建議）** | **所有 local root（包含 renderer 啟動後的第一個）統一走 `RendererMsg::CreateLocalRoot`**：`ChildInit` 只帶 process 層級參數（`flags`、`gpu`、`fonts`），`RenderProcessHost::launch` 不再收 `TabId` 或 `FrameSinkId`；Browser 啟動 host 後立即在 `ViewSinks` 登記 `FrameSinkId` 並送出第一則 `CreateLocalRoot { local_root, devtools_frame_token, page, is_main_frame, frame_sink_id, visual_properties, hidden, focused }`，同時**移除 `RendererMsg::DevToolsMainFrameToken`**；`CompositorFrameSinkSender` 採 `protocol::viz::ToSink { frame_sink_id, msg }`，由 process 層級的 sink factory（`for_sink(frame_sink_id)`）替每個 local root 綁定獨立 sender | 徹底消滅「第一個 widget 走啟動參數、第 2 個以上走 `CreateView`」的雙軌初始化；消滅 `RenderThread::widget: Option<FrameWidget>` 在首次 commit 前後的搬移特例；零額外往返延遲（`CreateLocalRoot` 緊接 `ChildInit` 寫進同一通道）；`RenderProcessHost` 完全與單一分頁解耦，天然適用未來預熱或 OOPIF 建立 | `WebContents::new` / 測試 helper 啟動流程需改為「取得或啟動 host → `create_local_root`」兩步（皆封裝在 `RenderProcessHosts` 輔助方法裡，呼叫端仍一行搞定） |
| **B** | **仿舊 `0131`：第一個 local root 綁在 `ChildInit`，第二個以上才走 `CreateLocalRoot`** | `ChildInit` 與既有的「啟動即有一個視圖」假設較接近 | 維護兩套建立 `LocalRootWidget` 的程式碼路徑（`spawn_renderer_main_thread` 內建第一個 + `on_create_local_root` 建後續），且 `RenderProcessHost::launch` 仍被迫綁入初始 `FrameSinkId` 與 `LocalFrameToken` |

**對照 Chromium**：Chromium 的 `RenderProcessHostImpl::Init()` 只啟動空白的 renderer process（不綁任何 `RenderView` / `RenderFrame` / `FrameSinkId`），隨後由 `RenderFrameHostManager` 透過 `CreateFrame` / `CreateView` Mojo 訊息建立包含第一個在內的所有 frame 與 widget。定了 **A**（已決定的事項第 3 條）。

---

### 決策 4：`R1` 階段一般分頁的行程共用行為與驗證方式

| 選項 | 做法 | 優點 | 缺點 |
| --- | --- | --- | --- |
| **A（建議）** | **一般瀏覽預設行為不變（新分頁與 `target=_blank` 仍為獨立 `BrowsingInstance`），由專屬多 local-root 整合測試完整驗證**：`RenderProcessHosts` 實作完整的「同 `BrowsingInstance` + 同 `SiteInfo` + 同 `ScriptEngineKind` 共用一個 host」邏輯（且 `Hosted` 支援多 `SiteInstance` 與多 `LocalRoot`）；在 `browser`、`renderer`、`shell` 撰寫真實 multi-process 與 in-process 雙模式的整合測試，同時涵蓋「兩分頁共用同 `BrowsingInstance`/renderer」與「單分頁內掛載兩個 `LocalRootWidget`」兩條路徑；實際使用者觸發的多頁共用交由下一張 `W1`（`window.open`）與 `F1`（OOPIF）啟用 | 嚴守 HTML 規範（`target=_blank` 預設隱含 `noopener`，不應進同一個 `BrowsingInstance`），不會像舊 `0131` 第 2 段先暫改再在第 3 段改回來；既有 crash 隔離與分頁情境測試零破壞；同時直接覆蓋 `W1` 與 `F1` 兩種共用形狀 | 在 `W1` 完成前，手動操作瀏覽器視窗點連結還看不到多頁共用同一個 renderer process（需由自動化測試與專屬測試場景驗證） |
| **B** | **仿舊 `0131` 第 2 段**：在 `R1` 暫時讓「連結開出的同網站新分頁」共用 `BrowsingInstance` 和 renderer，待 `W1` 再改回 `noopener` 語意 | `R1` 做完即可在既有視窗與情境測試中順帶經過共用路徑 | 暫時違背 HTML `target=_blank` 規格，需修改或特判既有 crash 隔離情境，且 `W1` 又得改回去一次 |

**對照 Chromium**：Chrome 88 起 `target=_blank` 預設視為 `rel=noopener`，新開分頁在獨立 `BrowsingInstance`、不與來源分頁共用同一組 script-accessible process。定了 **A**（已決定的事項第 4 條）。

---

### 決策 5：Browser 側 `ScriptEngineKind`（JS vs Wasm）Prescan 與鎖定是否直接納入 `R1`

| 選項 | 做法 | 優點 | 缺點 |
| --- | --- | --- | --- |
| **A（建議）** | **在 `R1` 直接納入（繼承舊 `0131` 設計）**：在 `crates/protocol/src/` 新增 `prescan` 模組（開啟 no-panic clippy lints，與 `dom_api` 的 `<meta charset>` 共用掃描器），由 Browser 在 commit 前判定 `ScriptEngineKind::{JavaScript, Wasm}` 並與 `SiteInfo` 一併鎖入 `RenderProcessHost`（含 `devtools_commanded: Arc<AtomicBool>` 處理 DevTools 先建 JS engine 再導覽到 wasm 頁的邊界）；`CommitNavigation` 帶上 `script_engine`，徹底移除 renderer 側的 `replace_engine` | 根絕多 local root 共用 renderer 時，其中一頁導覽到 wasm 頁呼叫 `replace_engine` 摧毀同 process 內其他分頁／frame 的 DOM 與 V8 isolate；同步修復 `MainThreadScheduler::interrupter`（`OnceLock`）在換 engine 後失效的潛在問題；設計已在舊 `0131` 驗證成熟 | `R1` 增加約 250–350 行 `protocol::prescan` 與 `RendererLauncher::Process` 的 `wasm_engine: bool` 設定 |
| **B** | **`R1` 暫不搬 prescan**：保留 `replace_engine`，僅限制只有 1 個 local root 時才允許切換 | `R1` 少改 `protocol` 與 `dom_api` | 多頁共用時若其中一頁導覽到 wasm 頁仍無法在 renderer 側安全處理，早晚還是得搬回 Browser 判定並觸發 process swap |

**對照 Chromium**：Chromium 由 Browser 決定進程型別與隔離屬性（不允許已在運作的 renderer process 動態替換整個腳本引擎）。定了 **A**（已決定的事項第 5 條）。

---

### 共用安全與邊界守則（承接舊 `0131` 踩雷預防）

以下 7 項皆在舊 `0131` 實戰踩過並已整理進 `details.md`，`R1` 實作時直接內建為不變式：

1. **Drop 順序**：`RenderThread` 欄位順序嚴格為 `local_roots` → `pages` → `engine` → `compositor_handle`（確保所有持有 `NodeRoot` 的結構先於 elise heap drop，且各 `ProxyMain` 先送 `Shutdown(token)` 再送 compositor thread `Exit`）；in-process `shutdown()` 回傳 `bool` 偵測執行緒 panic。
2. **三態轉送旗標**：`RenderProcessHost::forwarding` 改為 `Forwarding::{All, Gone, Nothing}`，`kill()`/`crash()` 設 `Gone`（確保同 renderer 其他分頁仍收到 `RendererGone`），`unload()`/`abandon()` 設 `Nothing`。
3. **共用 IO callback 壽命**：只有 `RenderProcessHosts::release_local_root` 回收最後一個使用者（`local_roots.is_empty()`）時才清空該 host 的轉送 callback，避免先關掉啟動頁切斷同 renderer 其他分頁的訊息。
4. **同步呼叫與斷點防死鎖**：Browser `RenderProcessHosts::route` 對 `Route::Retired` 收到同步呼叫（如 `OpenStorageArea`）立即以 `msg.refusal()` 回覆拒絕；renderer IO thread（`RendererSender`）攔截 `DestroyLocalRoot` 時立即為該 local root 所有 DevTools session 排入 `Detach`（解開停在斷點的頁面），並喚醒中止該 local root 正在等的 `sync_call_of(Some(root), ...)`。`is_process_level()` 判斷必在 `retired_roots` 之前，確保 `RevokeBlobUrl` 不被誤吞。
5. **跨 local root 隔離與 `BrowserView` 多分頁事件分發**：`cancel_sent_fetches`、`frames_with_documents`、`after_task`、`Dom` 變更與 console 紀錄皆嚴格限定於所屬 local root；`BrowserView::on_contents_event` 面對 `Route::Renderer(tabs)` 回傳所有實際收到事件的 `(TabId, RendererHostMsg)`（修復舊 `0131` 當第一個分頁已 crash 時漏通知 `AutomationSession` 的盲點），並改由 `AutomationSession` 偵測分頁移除即 `end_waits(..., TARGET_CLOSED)`，不引入 `closed_renderers`。
6. **隱藏分頁的 `DidFinishLoad`**：分頁在 `hidden` 狀態載入完成時立即發送 `DidFinishLoad`，不等待下一個 VSync frame。
7. **`ToSink` + `ViewSinks` 與 `ThreadShared`**：Viz 通道改送 `protocol::viz::ToSink { frame_sink_id, msg }`，IO thread 檢查 `msg.check(false)` 與 `ViewSinks` 白名單且 renderer 存活期間不移除舊 sink（晚到的 `DestroySharedImage` 落入 Viz 已註銷的舊 sink 安全丟棄）；`LocalToken` 與 `TextContext` 置於 `ThreadShared`（`Cell<Option<…>>`），renderer 端無新增 `static` 可變狀態。

### 測試

- **單元／整合測試**：
  - `protocol`：`LocalFrameToken` / `DevToolsFrameToken` / `PageToken` / `Routed<M>` / `ToSink` / `CreateLocalRoot` 序列化與 `boundary` 測試；`prescan` 的 `<meta name="script" content="wasm">` 邊界與 no-panic 測試。
  - `browser`：`RenderProcessHosts` 多分頁／多 `SiteInstance`／多 `LocalRoot` 路由、`retired_roots` 晚到訊息與同步呼叫拒絕、`UnknownLocalRoot` / `UnknownFrameSink` 壞訊息、三態 `Forwarding` 崩潰廣播、`ScriptEngineKind` 鎖定與 `devtools_commanded` 換行程。
  - `compositor`：單一 `CompositorRunner` 管理多個 `ProxyImpl`（交錯 `BeginFrame` / `Commit` / `Shutdown` / `ContextLost` 廣播）與共用 `RasterPool`。
  - `bindings` / `dom_api` / `dom_js` / `dom_wasm`：單一 isolate 內多 `Page` + 多 `LocalRoot` 共存、各自獨立 `context_group`（含斷點暫停時另一 local root 仍可 `show_root` 繪製）、DOM 變更與 console 歸屬隔離、drop 順序無 panic。
  - `renderer` / `shell`（真實 multi-process 與 in-process 雙模式）：
    1. 同 `BrowsingInstance` + 同 `SiteInfo` 兩個 `WebContents` 共用一個 renderer process：各自獨立繪圖至不同 `FrameSinkId`、輸入、捲動、title、localStorage、DevTools 獨立 session 與斷點、先關啟動頁不影響第二頁、crash / bad message 同步通知兩頁、全數關閉才回收 process、分頁離開又回到同一個 renderer 時新 `LocalFrameToken` 零撞號且晚到 `DestroySharedImage` 不誤殺新 widget。
    2. 單一 `RenderProcessHost` 同 `PageToken` 下掛載兩個 `LocalRootWidget`，各自渲染並獨立銷毀（直接為 M4 `F1`/`F2` 鋪路）。
- **Mutation test 與靜態檢查**：
  - 每階段完成後針對新改動範圍跑 mutation test（特別涵蓋 `RenderProcessHosts::route`、`retired_roots` 拒絕、`ViewSinks` 白名單、`Forwarding::Gone`、`prescan`、`ThreadShared` 與 `context_group` 隔離）。
  - 跑 `python3 scripts/sanity.py docs`、`deps`、`boundary`、`numerics`、`unsafe`（因觸及 `bindings/src/devtools.rs`，同步核對 `crates/bindings/soundness.md`），以及 `cargo fmt --check`、`cargo clippy`、`cargo test --workspace`。
  - 若觸及視窗層，補跑相關 `python3 scripts/test.py scenarios` 與 `--window` 確認。

### 分階段

本 RFC 規模為 **M–L**，切成 3 個各自編譯全綠、可獨立審核與驗證的階段：

1. **第 1 段：Browser 行程表、Token 分離、`ViewSinks` 與 `ScriptEngineKind` 鎖定**
   - 範圍：`protocol`（新身分型別、`Routed<M>`、`ToSink`、`CreateLocalRoot` / `DestroyLocalRoot`、`prescan`）、`browser`（`BrowsingInstanceId`、`SiteInstance`、`RenderProcessHosts`、`FrameTree` 改以 `FrameTreeNodeId` 為鍵、`ChannelHost` 升級 `ViewSinks`、三態 `Forwarding`、`ScriptEngineKind` 鎖定、`WebContents` 改接 `&mut RenderProcessHosts`）、`shell`（`BrowserView`、`BrowserWindow`、`headless`、`AutomationSession` 接線與 `Route::Renderer` 修正），以及 renderer 端薄接線（先支援單一 local root 走 `CreateLocalRoot` 與 `Routed`）。
   - 交付：全 workspace 測試通過，Browser 與 IPC 層完全就緒且具備完整單元／mutation 測試。
2. **第 2 段：單 Compositor Thread 多 `ProxyImpl`、共用 `RasterPool` 與 Engine 兩層拆分**
   - 範圍：`compositor`（`CompositorHandle` / `CompositorRunner` 多 `ProxyImpl` + 共用 `Arc<RasterPool>`）、`bindings`（per-local-root V8 inspector `context_group` 與 `DefaultContexts`）、`dom_api` / `dom_js` / `dom_wasm`（`PageId` + `EngineLocalRoot` 兩層拆分、多 local root `LayoutCell`、`DevToolsPage::show_root`、DOM/console 依文件過濾）。
   - 交付：單一 isolate 與單一 compositor thread 原生支援多 `Page` 與多 `LocalRoot`，帶完整單元／mutation 測試。
3. **第 3 段：`renderer` 拆出 `LocalRootWidget` + `ThreadShared`、移除 `replace_engine` 與多 Local-Root 端到端驗收**
   - 範圍：`renderer`（`RenderThread` 拆出 `LocalRootWidget` + `PageState` + `ThreadState`、`ThreadShared`、移除 `replace_engine`、IO thread `DestroyLocalRoot` 解鎖斷點與 `sync_call_of`、隱藏頁 `DidFinishLoad`），補齊真實 multi-process 與 in-process 多 `LocalRootWidget` 端到端整合測試與全套驗證，更新 `docs/architecture.md` 與相關 crate README。
   - 交付：完整 `R1` 底座收尾並準備合併，直接解鎖 **`W1`**（同網站 `window.open`）與 **`F1`**（OOPIF `FrameTree`）。

## 缺點

- **前期觸及面廣**：`WebContents` 與 `FrameTree`、`ScriptEngine` 是核心介面，22 個左右 `WebContents` 方法新增 `&mut RenderProcessHosts` 參數，加上 `FrameToken` 分離為三身分，約會動到 200+ 個測試檔案的機械性調整（但每一類皆由編譯器靜態檢查，不留隱藏錯漏）。
- **短期內看不到新使用者功能**：`R1` 是純基礎架構重構，使用者要到緊接著的 `W1` 才看得到 `window.open`，到 `F1`–`F2` 才看得到 OOPIF。
- **單一 isolate 多頁共用仍共享 V8 heap 與 main thread**：同一個 `BrowsingInstance` 下同站分頁會共生死（crash 同倒）且共用單一執行緒排程——這是 Web 規格要求同步存取的必然結果，與 Chrome 一致。

## 理由和其他做法

- 若不先做 `R1` 而是直接在 `main` 疊 `window.open` 或沿用舊 `0131` 分支，就會重現兩萬行巨型分支與 M4 二次重構（見 [RFC 0135](../0135-oopif-roadmap/README.md) 已決定的事項第 1、2 條）。
- 各子問題的替代做法已列於上面決策 1 至 5 的比較表。

## 先例

- **Chromium / Blink**：`content::BrowsingInstance`、`SiteInstance`、`RenderProcessHostImpl::GetAllHosts`、`FrameTreeNodeId` / `devtools_frame_token` / `blink::LocalFrameToken`、`blink::Page` vs `WebFrameWidgetImpl`、`RenderThreadImpl::InitializeCompositorThread` + `cc::CategorizedWorkerPool`、`MainThreadDebugger::ContextGroupId(LocalFrame*)`、`FontCache::Get()`。
- **machopo 內部**：[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖與舊 [RFC 0131](../0131-window-open/README.md) 分支實作盤點（詳見 `details.md`）。

## 已決定的事項

1. **三身分徹底分離：`FrameTreeNodeId` + `DevToolsFrameToken` + 永不重用的 `LocalFrameToken`（決策 1：A）**（2026-11-29，使用者決定）：Browser `FrameTree` 以 `FrameTreeNodeId(u64)` 為主鍵（節點持有穩定的 `DevToolsFrameToken` 與目前實例的 `LocalFrameToken`）；所有 Browser ↔ Renderer IPC（`Routed<M>` 與各 frame 訊息）與 compositor `ProxyImpl` 改用每次建立全新配發、絕不重用的 `LocalFrameToken`（未來 `F1` 補 `RemoteFrameToken`）；`Hosted` 以 `retired_roots: HashSet<LocalFrameToken>` 接住已銷毀實例的晚到訊息並對同步呼叫回 refusal，免除 `closing_views` 順序假設與 compositor `ViewClosed` 回執。理由：完全對齊 RFC 0135 決策 2 與 Chromium，徹底根絕實例撞號且進 `F1` 零返工。不選外層另加 `LocalRootId` 保留舊 `FrameToken`（B：同時並存兩套編號，到 `F1` 仍得重拆）。
2. **`Page` 與 `LocalRootWidget` 從 `R1` 就拆清兩層（決策 2：A）**（2026-11-29，使用者決定）：`dom_api::ScriptEngine` 管理 isolate 層級與 `PageId`（分頁層：`visibilityState`、`page_focused`、`session_history`，未來 `W1` 掛 `opener`），並提供 `create_local_root` / `destroy_local_root` 與 `EngineLocalRoot` trait（收攏 widget／local-root 層：`FrameLayout`、input、rendering update、`FrameClient`、`LoadSink`、`StorageHost`、`InputMonitor`、DevTools `context_group` 與 `devtools_page`）；`renderer` 對應拆出 `PageState` 與 `LocalRootWidget`。理由：對齊 Blink 的 `blink::Page` vs `WebFrameWidgetImpl`，未來 `F1` 在同一 `Page` 掛多個同 process local root（A-B-A）零返工。不選合併成單層 `EnginePage` + `RenderView`（B：進 `F1` 須跨四個 crate 二次拆解）。
3. **所有 local root（包含第一個）統一走 `RendererMsg::CreateLocalRoot`（決策 3：A）**（2026-11-29，使用者決定）：`ChildInit` 只帶 process 層級參數（`flags`、`gpu`、`fonts`），`RenderProcessHost::launch` 不再收 `TabId` 或 `FrameSinkId`；Browser 啟動 host 後立刻在 `ViewSinks` 登記 `FrameSinkId` 並送出第一則 `CreateLocalRoot`（帶 `local_root`、`devtools_frame_token`、`page`、`is_main_frame`、`frame_sink_id`、`visual_properties`、`hidden`、`focused`），移除 `RendererMsg::DevToolsMainFrameToken`；Viz 通道採 `protocol::viz::ToSink` 與 `for_sink(frame_sink_id)`。理由：消滅首個 widget 與後續 widget 的雙軌初始化及首次 commit 前後搬移 `FrameWidget` 的特例，對齊 Chromium `RenderProcessHostImpl::Init()`。不選把第一個 local root 綁進 `ChildInit`（B：維護兩套初始化路徑且 host 啟動仍耦合單一分頁）。
4. **`R1` 一般瀏覽預設維持獨立 `BrowsingInstance`，以真實 multi-process / in-process 專屬整合測試完整驗證（決策 4：A）**（2026-11-29，使用者決定）：新分頁與 `target=_blank` 維持獨立 `BrowsingInstance`（嚴守 HTML 預設 `noopener` 語意）；`RenderProcessHosts` 實作完整的「同 `BrowsingInstance` + 同 `SiteInfo` + 同 `ScriptEngineKind` 共用 host」，以專屬雙模式整合測試同時覆蓋「兩分頁共用同一 renderer」與「單分頁內掛載兩個 `LocalRootWidget`」，實際使用者觸發共用交給 `W1`（`window.open`）與 `F1`（OOPIF）。理由：避免先暫改 `target=_blank` 語意到 `W1` 又改回來，且不破壞既有 crash 隔離情境。不選暫時讓連結新分頁共用 `BrowsingInstance`（B：違反規範且來回返工）。
5. **Browser 側 `ScriptEngineKind`（JS vs Wasm）Prescan 與鎖定直接納入 `R1`，移除 `replace_engine`（決策 5：A）**（2026-11-29，使用者決定）：在 `crates/protocol/src/` 新增 `prescan` 模組（開啟 no-panic clippy lints，與 `dom_api` `<meta charset>` 共用掃描器），由 Browser 於 commit 前判定 `ScriptEngineKind` 並與 `SiteInfo` 一併鎖入 `RenderProcessHost`（含 `devtools_commanded: Arc<AtomicBool>` 邊界處理），`CommitNavigation` 帶上 `script_engine` 並徹底刪除 renderer 端 `replace_engine`。理由：避免共用 renderer 因單頁導覽至 wasm 摧毀同 process 內其他 local root，並同步解決 `MainThreadScheduler::interrupter`（`OnceLock`）不更新問題。不選暫留 `replace_engine`（B：多頁共用時仍無法安全處理 wasm 導覽）。
6. **第 2 段 `EngineLocalRoot<'a>` 採零配置具象借用控制柄（A1）**（2026-11-29，使用者決定）：`ScriptEngine::local_root(&mut self, root: FrameId) -> Option<EngineLocalRoot<'_>>` 驗證 `root` 存在後回傳具象值型別控制柄，收攏約 25 個 local-root 層操作並提供 `into_dom_and_layout(self) -> (&'a mut Dom, Option<&'a mut dyn FrameLayout>)`，底層委派至 `ScriptEngine` 帶 `root: FrameId` 的方法。理由：零 heap 配置、讓 `renderer` 37 處 `engine_frame` 類輔助函式可直接回傳綁定 `engine` 生命週期的借用、且在型別層維持 `Page` 與 `LocalRoot` 清楚分界。不選獨立 `Box<dyn EngineLocalRoot + '_>` trait（B：每次呼叫做 heap 配置且無法回傳綁定 `engine` 生命週期的 `(&mut Dom, &mut Frame)`）或不設 `EngineLocalRoot` 型別直接攤平在 `ScriptEngine`（A2：缺少型別層的 `LocalRoot` 邊界）。
7. **第 2 段多 `LocalRoot` 共存時 `ApiCx` 透過獨立裝箱 `Box<Layouts>` 按目標 `document` 查找 `FrameLayout`（A）**（2026-11-29，使用者決定）：`State` 保留單一獨立裝箱的 `Box<Layouts>`（內含小 `Vec<(FrameId, LayoutCell)>`），純 DOM 熱路徑（如 `setAttribute`）與現狀一致只傳一個 `&dyn LendLayout` fat pointer、零查表零分支；僅在真正碰 layout 的冷方法依目標 `document: NodeId` 尋找 `layout.shows(doc)` 的那一格借出（離屏 canvas 等無顯示文件操作優先找目標文件、否則取任一可用 layout）。理由：守住 DOM 熱路徑效能不回歸，同時支援未來跨頁同步量測另一頁幾何／style／canvas 字型。不選每次進入 DOM 呼叫前依目前 V8 context 預選單一 `LayoutCell`（B：傷害熱路徑且跨頁同步讀取會借到錯頁 layout）。

## 待決定

沒有（已決定的事項第 1 至 5 條）。各階段開始時若遇新的細部實作選擇再補充確認。

## 之後的可能

- **`W1`**（同網站 `window.open`、`opener`、`window.name`、具名查找、popup blocker、初始 `about:blank` loader）直接接在 `R1` 上，無需再動底座。
- **`F1`**（OOPIF `FrameTree`、`RemoteFrameToken`、`RenderFrameProxyHost`、`frame_site` `ProcessLock`）直接復用 `R1` 的 `FrameTreeNodeId`、`LocalFrameToken`、`CreateLocalRoot(is_main_frame: false)` 與 `RenderProcessHosts` 多 `SiteInstance` 模型。
- 全域 process 數軟上限與跨 `BrowsingInstance` 的同站 process 重用（RFC 0135 已決定的事項第 6 條）。

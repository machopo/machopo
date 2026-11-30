# RFC 0142：OOPIF 跨行程 `FrameTree`、`frame_site` `ProcessLock` 與 `RemoteFrame` 骨架

- 開始日期：2026-11-30
- 狀態：✅ 已完成：2026-11-30
- 細節：`details.md`
- 進度與驗收：`progress.md`

[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖的 **`F1`**（M4 OOPIF 軌道的第一張實作 RFC；建立在已完成的 `R1` [RFC 0136](../0136-multi-local-root-foundation/README.md) 通用多 `LocalRootWidget` 與共用 `RenderProcessHosts` 底座上，並預先銜接 [RFC 0140](../0140-document-domain/README.md) 已決定的事項第 3 條的 `ProcessLock` origin 維度；全程以 `--site-per-process` 旗標保護，預設關閉，直到後續 `T1` 驗收完成才切換為預設）。

## 摘要

`R1`（[RFC 0136](../0136-multi-local-root-foundation/README.md)）已讓單一 `RenderProcessHost` 能承載多個 `SiteInstance` 與多個 `LocalRootWidget`，`G1`（[RFC 0137](../0137-layer-transforms/README.md)）與 `G2`（[RFC 0138](../0138-render-surfaces/README.md)）也已補齊底層圖形合成能力，但 Browser 的 `FrameTree`、`WebContents`、`ProcessLock` 與 `BrowserView` 仍假設「整個分頁（含所有跨網站 `<iframe>`）住在同一個 renderer process 裡」。本份在 `--site-per-process` 旗標保護下實作 **M4 OOPIF 的核心行程與樹狀結構骨架**：

- 升級 Browser `FrameTree` 與 `WebContents`，讓同分頁的每個 `FrameTreeNode` 可各自持有獨立的 `SiteInstance`、`LocalFrameToken`、`RendererHandle`、他行程的 `RenderFrameProxy`（`RemoteFrameToken` 表）與同步的 `FrameReplicationState`（`name`、`origin`、`sandbox`），同 `BrowsingInstance` + 同 `SiteInfo` 自動共用行程（涵蓋單層 `A→B`、多層 `A→B→C` 與嵌套 `A→B→A` 同行程多 local root）。
- 升級 `SiteInfo` 預留 origin 隔離維度（供後續 [RFC 0140](../0140-document-domain/README.md) `Origin-Agent-Cluster: ?1` 直接接上），並在 `--site-per-process` 下將 `ProcessLock` 從檢查 `top_frame_site` 切換為檢查 **frame 自己的 `frame_site`／origin**，同時對每則來自 renderer 的訊息嚴格驗證來源 `RendererId` 與該 `LocalFrameToken` 的歸屬關係。
- 在 `protocol`、`dom`、`dom_api`、`dom_js` 與 `renderer` 建立 `RemoteFrame` 結構骨架、Local ↔ Remote 原地互換協定、跨行程 `(RendererId, begin_id)` 導覽追蹤，以及子行程崩潰的局部 sad frame 隔離與重導覽／重整恢復（不含畫面嵌合 `F2`、跨行程輸入 `I1`/`I2` 或 JS 跨源代理 `S1`）。

## 動機

現況（2026-11-30，`main` `5233b8d4`；逐檔符號盤點見 `details.md`）：

1. **跨網站 `<iframe>` 與父頁面共住同一 renderer process**：`WebContents`（`crates/browser/src/web_contents.rs`）平放單一 `site_instance`、`handle`、`frame_sink_id` 與 `crashed`，`commit()` 只對主 frame 判斷 `SiteInfo` 與換行程，所有子 frame 一律落在主行程內。被攻破的頁面或第三方廣告 iframe 可透過同一 process 記憶體讀取彼此資料，且共用 `dom` 的 thread-local 名稱表與屬性值表。
2. **`ProcessLock` 仍只鎖最上層網站**：`crates/browser/src/site_info.rs` 的 `allows()` 與 `RenderProcessHost::register_loader()`、`WebContents::open_storage_area()` 皆以 `top_frame_site` 核對，無法在跨網站 iframe 拆出獨立行程後守住各子行程的資料邊界，也尚未具備 [RFC 0140](../0140-document-domain/README.md) 第 3 條要求的 origin 維度。
3. **`BrowserView` 與 `WebContents` 訊息路由假設單一 live renderer**：`BrowserView::on_contents_event`（`crates/shell/src/browser_view.rs`）丟棄 `Route::LocalRoot` 帶回的 `node`/`local_root` 並以 `contents.is_current_renderer(renderer)`（只比主行程）過濾；`WebContents::on_renderer_message` 未接收來源 `RendererId`，無法在多行程分頁中驗證 `LocalFrameToken` 歸屬，子行程崩潰也會誤殺整個分頁。
4. **Renderer / Engine 缺少 `RemoteFrame` 結構與 local-root vs main-frame 分界**：`dom_js::Frames` 強制每個 frame 皆持有本地 V8 `Context` 與 `NodeRoot`，`dom_api` 多處把 `content_document.is_some()` 等同於「iframe 有 browsing context」、把 `parent.is_none()` 等同於「頂層主 frame」，無法承接 `F2`（畫面嵌合）與 `S1`（跨行程 JS 代理）的平行開發。

**目標**

1. 新增 `--site-per-process` 命令列與 Browser 選項（預設關閉；開啟時不影響既有預設行為與全套測試）。
2. 在 `--site-per-process` 下，跨網站 `<iframe>` 導覽於目標網站的 `SiteInstance` / `RenderProcessHost` 中 commit（同 `BrowsingInstance` + 同 `SiteInfo` + 同 `ScriptEngineKind` 共用既有行程，支援 `A→B`、`A→B→C`、`A→B→A` 與多同站 iframe 共用單一子行程），並完成 `about:blank`、`about:srcdoc`、`data:`、`blob:` 與錯誤頁子 frame 的行程歸屬。
3. 建立完整的 `RenderFrameProxy`（Browser）與 `RemoteFrame`（Renderer / `dom_js`）結構骨架與 Local ↔ Remote 互換協定，即時跨行程同步 `FrameReplicationState`（`name`、`origin`、`sandbox`），且不摧毀 `<iframe>` DOM 元素；改 `src`/`srcdoc`/`sandbox` 或移除遠端 `<iframe>` 皆正確通知 Browser。
4. 升級 `SiteInfo` 預留 origin 維度，並在 `--site-per-process` 下將 `ProcessLock` 切換為依 `frame_site`（與 origin）檢查；全面補齊 `RendererId` 來源核對、`(RendererId, begin_id)` 跨行程導覽取消／丟棄、`NavigationController` 跨行程歷史派發與 `CreateNewWindow`／`OpenStorageArea` 依節點所屬行程路由。
5. 子行程崩潰或送出壞訊息時，僅使該行程承載的子 frame 進入局部 `crashed`（sad frame）狀態並遞迴回收其子孫行程（包含 `A→B→A` 中巢狀的孫子 local root 而不傷及主頁 `A`），主分頁維持正常運作，且該子 frame 可透過重導覽或分頁重整恢復。
6. 具備完整的 in-process 與真實 multi-process 雙模式整合測試與 mutation test，直接解鎖下一波雙軌平行：**`F2`（畫面嵌合）** 與 **`S1`（跨行程腳本）**。

**不在範圍內**

- OOPIF 畫面嵌合、`DisplayItemKind::RemoteFrame`、`Layer::Surface`、`embed_token`、`FrameSinkHierarchy`、`SetSubframeMode` 透明根層、`viewport_intersection`、sad frame 實際像素繪製與 `headless` 多 sink 同步（下一張 **`F2`**）。
- 跨行程 hit test、滑鼠／滾輪座標換算、scroll bubbling、游標同步、focus 與鍵盤 Tab 穿梭（**`I1`**、**`I2`**）。
- `RemoteDOMWindow` / `RemoteWindowProxy`（JS 存取遠端 `iframe.contentWindow`、`window.parent`/`top`/`frames[i]`/`length`/具名查找、跨行程 `postMessage` / `MessagePort`、跨站 `window.open` 遠端 `opener`、跨行程 `load` / `<iframe onload>` 接力）（**`S1`**）。
- DevTools OOPIF multi-target 與 `Target.setAutoAttach`、WebDriver 跨行程 `SwitchToFrame`、WPT 全量預期更新與將 `--site-per-process` 切換為預設（**`T1`**）。
- `Origin-Agent-Cluster` header 解析與 `BrowsingInstance` OAC 表（[RFC 0140](../0140-document-domain/README.md)；本份依其第 3 條僅先備妥 `SiteInfo` 的 origin 維度與 `ProcessLock` 檢查函式）。
- `Cross-Origin-Opener-Policy`（平行推進的 **`W2`**，[RFC 0141](../0141-cross-origin-opener-policy/README.md)）與無 `allow-same-origin` sandboxed iframe 獨立 opaque process（留待 [RFC 0135 roadmap.md](../0135-oopif-roadmap/roadmap.md)「達成 M4 後仍殘餘的已知邊界」）。

要解決的 `docs/limitations.md` 項目：本份全程在 `--site-per-process` 旗標（預設關閉）保護下開發，預設模式的使用者限制維持不變（待 `T1` 切為預設時一併移除「跨網站的 iframe 和頁面在同一個 renderer」與「名稱表和屬性值的表在同一個 renderer 裡共用」等條目）；本份完成時於 `docs/architecture.md` 與 `machopo --help` 補充 `--site-per-process` 跨行程 `FrameTree` 骨架說明。

## 設計概要

給使用 machopo 與測試的人：

- 預設啟動行為完全不變（零回歸）。
- 加上 `--site-per-process` 啟動（或在測試中開啟 `site_per_process: true`）時：
  - `https://a.test/` 內嵌 `<iframe src="https://b.test/">` 會在獨立的 `b.test` renderer process 中載入與執行腳本，兩個 process 各自鎖在自己的 site，無法跨行程取得對方的子資源 loader、cookie 或 storage。
  - 同一個分頁內兩個指向 `https://b.test/` 的 iframe 共用同一個 `b.test` process；`A → B → A` 巢狀結構裡，內層 `a.test` iframe 回到主頁的 `a.test` process 作為同一個 `PageToken` 下的第二個 `LocalRootWidget` 運行，不額外啟動第三個 process。
  - 遠端 `<iframe>` 改 `src` 導回 `https://a.test/` 會原地切回父行程的本地子 frame；若 `b.test` 子行程當掉，僅該子 frame 標為 sad frame（連帶回收其下巢狀子孫），主頁面與其他網站的子 frame 照常運作，重新設定 `src` 或重整即可恢復。

給接續做 **`F2`** 與 **`S1`** 的開發者：

- **`F2` 可直接掛上畫面**：每個 OOPIF 子 frame 在 `F1` 就已是完整的 `LocalRootWidget`（有獨立 `LocalFrameToken`、`FrameSinkId` 與 `PageToken`），父端 `dom_js::Frames` 已有綁在 `<iframe>` 上的 `RemoteFrame { token, devtools_token, replication, crashed }`，`F2` 只需補上 `embed_token`、`FrameSinkHierarchy`、幾何回報與 `Layer::Surface` 繪製。
- **`S1` 可直接掛上 JS 代理**：Browser `FrameTreeNode::proxies` 已在所有相關行程建好雙向 `RemoteFrame` 並持續同步 `FrameReplicationState`（`name`、`origin`、`sandbox`），`S1` 只需為 `RemoteFrame` 接上 V8 `RemoteDOMWindow` / `RemoteWindowProxy` 與跨行程訊息轉發。

## 詳細設計

本份定出 6 項核心設計選擇（詳細的現況檔案盤點、協定訊息定義、狀態轉移表與 `A→B→A` / crash 追蹤見 `details.md`），每一項附上選項比較、效能與成本考量及 Chromium 對照，皆已於 2026-11-30 確認定案（見「已決定的事項」）。

### 決策 1：Browser `FrameTreeNode` 的跨行程實例與 `RenderFrameProxy` 狀態模型

| 選項 | 做法 | 優點 | 缺點 | 效能／成本 |
| --- | --- | --- | --- | --- |
| **C1（最終定案）** | **每節點 `current: FrameHost` + `speculative: Option<FrameHost>` 雙槽位 + `proxies: HashMap<RendererId, RemoteFrameProxy>`（Commit 階段建立 `speculative`、`DidCommitNavigation` 原子升格）**：每個 `FrameTreeNode` 同時具備活躍實例 `current: FrameHost`（`site_instance: Rc<SiteInstance>`、`handle: RendererHandle`、`local_token: LocalFrameToken`、`local_root: LocalFrameToken`、`frame_sink_id: Option<FrameSinkId>`、`crashed: bool`）與候選實例 `speculative: Option<FrameHost>`，以及他行程代理表 `proxies`、複製狀態 `replication: FrameReplicationState { name, origin, sandbox }` 與短暫的退休子 token 集；`WebContents` 原主行程欄位收斂為讀取 `frame_tree.root().current`。跨行程子 frame 在收到 HTTP 回應確認目標後才建立 `speculative`、建新 `LocalRoot` 與補齊 proxy 並送 `CommitNavigation`，**保留原 `current` 存活**；待新行程回報 `DidCommitNavigation` 後才原子將 `speculative` 升格為 `current` 並送 `SwapLocalToRemote` 給舊行程（若新行程在 commit 前崩潰或被新導覽取消，只需丟棄 `speculative`，原 `current` 完好無損）。主頁換行程在 `F1` 先維持現有 `swap_renderer` 入口以與平行推進的 `W2` 零衝突 | 結構一步到位對齊 Chromium `RenderFrameHostManager`（`current_frame_host_` + `speculative_render_frame_host_` + `proxy_hosts_`），未來 BFCache、RenderDocument 或提前啟動 Speculative RFH 皆零重寫；在 `F1` 當下即可自然化解活著的父行程 A 在 `SwapLocalToRemote` 送達前的 in-flight 訊息競態、commit 前崩潰不覆蓋舊文件，並提供天然畫面保留；不浪費任何 redirect / 204 / COOP / wasm prescan 行程；`F2` 與 `S1` 零返工 | 比單槽位多約 80–120 行 `speculative` 生命週期與升格／取消處理，且須維護 `retired_child_tokens` 與 `proxies` 不變式；`WebContents` 約 80–100 處讀主行程的點收斂至根節點 | 每個節點多一個 `Option<FrameHost>` 與小 `HashMap`（單行程分頁皆為空、零額外 heap 配置）；無浪費的預啟動行程 |
| **A** | **單槽位 `current: FrameHost` + `proxies` 表 + Commit-time 立即替換**：收到回應送 `CommitNavigation` 當下立刻覆寫 `node.current` 並送 `SwapLocalToRemote` 給舊行程 | 比 C1 少約 80–120 行 `speculative` 升格邏輯 | 舊子 frame 住在仍活著的父行程 A 內，立即覆寫容易與 A 的 in-flight 訊息混線，且若新行程在 `DidCommitNavigation` 前崩潰會提前摧毀仍活著的舊文件；未來做 BFCache／RenderDocument 仍須補回雙槽位 | 單行程零配置，但跨行程競態處理較脆弱 |
| **B** | **簡化版雙層模型（不建完整 `proxies` 表）**：只在父節點記「此子 frame 是遠端」與單一 `RemoteFrameToken`，先只支援 `A→B` 單層，多層與 `A→B→A` 延後到 `S1` | `F1` 少寫約 200 行 proxy 維護邏輯 | 無法處理 `A→B→C` 與 `A→B→A`；`S1` 做跨層 `window.top`/`parent`/`frames` 時被迫重寫 `FrameTree` 與所有 proxy IPC，破壞 `F2`∥`S1` 平行前提 | 短期省工但中期必然二次重構 |
| **C2** | **導覽一開始即預先啟動的完整 Navigation-start Speculative RFH**：在 `BeginNavigation` 發出 HTTP 請求前就猜目標 `SiteInstance` 啟動新行程與建 proxy | 理論上可將 ~5.1 ms 行程冷啟動與網路 RTT 重疊 | machopo 目標行程依賴回應頭與前 1024 bytes（`ScriptEngineKind` wasm prescan、redirect、204、`X-Frame-Options`/`frame-ancestors`、平行 `W2` COOP 與 `OAC: ?1`）；須多寫 ~350–500 行高競態猜錯回滾狀態機並與 `W2` 正面衝突，換取 ~5 ms 收益不成比例 | 每次 redirect / 204 / COOP 白啟動並銷毀 ~25 MiB 行程 |

**對照 Chromium**：Chromium 的 `FrameTreeNode` 透過 `RenderFrameHostManager` 持有 `current_frame_host_`、`speculative_render_frame_host_` 與 `proxy_hosts_: map<SiteInstanceGroupId, RenderFrameProxyHost>`，由 `CreateProxiesForSiteInstance` 補齊代理並在 `DidCommitNavigation` 呼叫 `CommitPending` 原子升格。採 **C1** 直接具備 Chromium 的雙槽位架構與原子升格語意，並將「是否提前於導覽開始啟動（C2）」完全解耦留待未來按需前移。

---

### 決策 2：`ProcessLock` 改查 `frame_site` 與 `SiteInfo` 的 Origin 維度

| 選項 | 做法 | 優點 | 缺點 | 效能／成本 |
| --- | --- | --- | --- | --- |
| **A（最終定案）** | **`SiteInfo` 升級具名結構預留 origin 維度 + 依 `site_per_process` 切換 `ProcessLock` 檢查目標**：將 `SiteInfo::Web(Site)` 升級為 `SiteInfo::Web { site: Site, origin: Option<url::Origin> }`（一般網站 `origin: None`，供 [RFC 0140](../0140-document-domain/README.md) 未來送 `Origin-Agent-Cluster: ?1` 時直接填 `Some(origin)`）；新增 `site_info::allows_origin(lock, origin: &url::Origin)`（opaque 放行，tuple 檢查 `site == Site::of(origin)` 且若鎖帶 `origin` 則額外要求精確相等）。當 `site_per_process == true` 時，`register_loader` 與 `open_storage_area` 改呼叫 `allows_origin(lock, &origin)`（鎖的是 **frame 自己的 site／origin**，不再看 `top_frame_site`），且 `commit()` 對**所有 frame（含子 frame）**執行 `admits`／`set_site_info` 鎖檢；當 `site_per_process == false`（預設）時維持既有 `top_frame_site` 檢查 | 在 `--site-per-process` 下立刻落實完整的 per-frame Citadel/Jail 隔離（被攻破的父行程拿不到跨站子行程的任何 loader／cookie／storage，反之亦然）；直接兌現 RFC 0140 已決定的事項第 3 條，`0140` 恢復實作時零重構；預設模式 100% 零回歸 | `F1`–`T1` 過渡期間，`register_loader` 與 `open_storage_area` 保留一個 `site_per_process` 判斷分支（至 `T1` 切預設時清理） | 檢查成本與現有字串比較相當（省去序列化 `top_frame_site` 甚至更快），零額外配置 |
| **B** | **只改字串版的 `allows(lock, frame_site)`，不在 `SiteInfo` 預留 `origin` 維度** | 少改約 30 行 `SiteInfo` 定義與測試 | 之後 RFC 0140（`G`）或 `X`（COEP）仍須回頭重改 `SiteInfo` 與所有 `allows` 呼叫點 | 多一次全 crate 重改 |

**對照 Chromium**：Chromium 的 `content::SiteInfo` 為結構體（含 `site_url_`、`process_lock_url_`、`is_origin_keyed_` 等維度），`ChildProcessSecurityPolicyImpl::CanAccessDataForOrigin` 直接拿 `url::Origin` 對 `ProcessLock` 做檢查。採 **A**。

---

### 決策 3：特殊 URL 子 frame（`about:blank`、`about:srcdoc`、`data:`、`blob:`、錯誤頁）的行程歸屬

| 選項 | 做法 | 優點 | 缺點 | 效能／成本 |
| --- | --- | --- | --- | --- |
| **A（最終定案）** | **對齊 Chromium 歸屬規則**：(1) **初始 `about:blank` 與 `about:srcdoc`** 一律留在父 frame 的 `SiteInstance`（繼承父 origin，父頁須同步存取 `contentDocument`）；(2) **顯式導覽的 `about:blank`** 依 `SiteInfo::of_document` 歸入發起者（initiator）的網站行程（發起者為 opaque 時留原行程）；(3) **`data:` 與 opaque `blob:null/...` 子 frame** 留在父（或發起者）行程（不為每個內嵌 `data:` iframe 另起新行程；主 frame 導覽到 `data:` 照舊維持獨立行程）；(4) **非 opaque `http:`/`https:`/`blob:https://...`/`file:` 與錯誤頁子 frame** 統一依 `SiteInfo::of_document` 分配 `SiteInstance`（與父同站留父行程、不同站進該站行程，同 `BrowsingInstance` 下同站共用）；(5) **無 `allow-same-origin` 的 sandboxed iframe** 在 `F1` 照其目標 URL 站點歸屬（同站留父行程、跨站拆至跨站行程；獨立 sandboxed opaque process 留待 M4 後續） | 100% 符合 HTML 同步存取規則與 `ProcessLock` 安全性（opaque origin 無 cookie 且無跨站 storage）；避免 `<iframe src="data:...">` 每次多吃 ~25 MiB 記憶體與 5 ms 冷啟動；與 Chromium 桌面版行為完全一致 | `data:` 子 frame 與主 frame 的規則略有差異（子 frame 留父行程、主 frame 換獨立行程），需在 `commit()` 與文件註記清楚 | 最省記憶體，對內含大量 `data:` iframe 的頁面不造成行程爆炸 |
| **B** | **凡 `SiteInfo::of_document` 產生新 opaque `Site`（含 `data:` 子 frame）一律拆獨立行程** | 主 frame 與子 frame 規則完全同一行 | 每個 `<iframe src="data:text/html,...">` 都啟動一個 ~25 MiB 的獨立 OS process（WPT 測試常單頁塞數十個 `data:` iframe），記憶體與啟動延遲不可接受 | 極高記憶體與冷啟動開銷 |

**對照 Chromium**：Chromium（`RenderFrameHostManager::GetSiteInstanceForNavigationRequest` 與 `ShouldAssignSiteForURL`）明確讓 `about:blank`、`about:srcdoc` 與 subframe `data:` 留在父／發起者 `SiteInstance`，只為 tuple-origin 跨站 iframe 與跨站錯誤頁切換 `SiteInstance`（sandboxed opaque process isolation 是近年獨立專案，RFC 0135 已列為 M4 後的「之後的可能」）。採 **A**。

---

### 決策 4：Renderer 端 `RemoteFrame` 骨架、Local ↔ Remote 互換協定與 `begin_id` 追蹤

| 選項 | 做法 | 優點 | 缺點 | 效能／成本 |
| --- | --- | --- | --- | --- |
| **A（最終定案）** | **在 `dom_js::Frames` 建置 `RemoteFrame` 結構表 + Browser 單向結構訊息（`SwapLocalToRemote` / `SwapRemoteToLocal`）+ `(RendererId, begin_id)` 追蹤**：`protocol` 新增 `RemoteFrameToken([u8; 16])`、`FrameToken::{Local, Remote}` 與 `FrameReplicationState { name, origin, sandbox }`，擴充 `CreateLocalRoot` 帶 `parent: Option<RemoteFrameToken>` 與 `replication`，並新增 `CreateRemoteFrame`、`SwapLocalToRemote`、`SwapRemoteToLocal`、`DeleteRemoteFrame`、`DidUpdateReplicationState`、`ChildFrameCrashed`（皆為非同步單向訊息，零同步等待）。`dom::ElementData` 對處於 remote 狀態的 `<iframe>` 設輕量旗標（Token 映射留在 `dom_js::Frames`），使 `src`/`srcdoc`/`sandbox` 變更與移除照常送給 Browser（`BeginNavigation` / `DidChangeFramePolicy` / `DidChangeSrcDoc` / `DidDetachFrame` 欄位改收 `FrameToken`），`contentDocument` 自然為 `null`，並於 Local→Remote 時呼叫 `layout.child_frame_removed` 撤掉本地 `FrameView`。Browser 端改以 `(RendererId, begin_id)` 追蹤取消窗口與 `NavigationDropped`；`LocalRootData` 明確區分 `is_main_frame` 與 local root | 對齊 Blink `RemoteFrame` 直接綁在 `HTMLFrameOwnerElement` 的設計，原地互換不摧毀 `<iframe>`；`S1` 直接在同一個 `RemoteFrame` 上掛 `RemoteDOMWindow`，`F2` 直接在同一表上讀 `RemoteFrameToken` 與 `crashed` 畫 `Layer::Surface`，完全零返工；無任何跨行程同步鎖或死鎖風險；`(RendererId, begin_id)` 徹底杜絕跨行程 `begin_id` 撞號 | 動到 `dom`（1 個輕量旗標）、`dom_api`（`ScriptEngine` 加預設 no-op 的 remote frame 方法、`FrameClient` 支援 `FrameToken`）、`dom_js`（`Frames` 增 `remote_frames` 與互換邏輯）與 `renderer`（`RenderThread` 接 6 則新訊息與 `is_main_frame` 分流） | `RemoteFrame` 僅幾十 bytes，單行程分頁零額外開銷；無同步 IPC 阻塞 |
| **B** | **把 `RemoteFrame` 暫放 `renderer::RenderFrames` 側表（不動 `dom` / `dom_api` / `dom_js`）** | `F1` 少改 3 個 crate | `dom_api` 處理 `<iframe>` 屬性變更與移除時看不到 remote 狀態，得反過來開 callback 查 renderer；到 `S1` 仍必須把整個 `RemoteFrame` 表搬進 `dom_js::Frames` | `S1` 必做二次搬家 |

**對照 Chromium**：Blink 的 `RemoteFrame` 住在 DOM/Frame 層（與 `LocalFrame` 共繼承 `Frame`，同掛在 `HTMLFrameOwnerElement::content_frame_` 並由 `Frame::Swap` 原地替換），`FrameReplicationState` 存在 `RemoteFrame` 與 `SecurityContext` 上；Browser 以 `(RenderFrameHostId / ProcessId, navigation_token)` 對應取消窗口。採 **A**。

---

### 決策 5：子行程崩潰（Sad Frame）隔離範圍與恢復機制

| 選項 | 做法 | 優點 | 缺點 | 效能／成本 |
| --- | --- | --- | --- | --- |
| **A（最終定案）** | **子行程崩潰只影響該行程的節點（局部 `crashed` 狀態）+ 遞迴清理子孫行程 + 支援重導覽／重整恢復**：`BrowserView::on_contents_event` 改依來源 `RendererId` 分派（移除 `is_current_renderer` 只看主行程的限制），`WebContents::renderer_gone_for(hosts, renderer)` 區分崩潰角色：(1) 若為 `speculative` 槽位崩潰則僅丟棄 `speculative` 與取消導覽，保留原 `current` 完好無傷；(2) 若為主行程崩潰維持既有整頁 sad tab 並一併回收存活子行程；(3) 若為子行程 `current` 崩潰則僅標記 `current.renderer_id == renderer` 的子節點 `crashed = true`、遞迴移除其所有子孫節點（並對子孫中住在其他存活行程的 local root 送 `DestroyLocalRoot`，例如 `A→B→A` 中 B 崩潰時安全清掉內層 A 而不傷主頁 A）、清理全樹指向死行程的 `proxies`、通知父行程 `ChildFrameCrashed { remote }`，保留該子節點在 `FrameTree` 中等待父頁改 `src`、重新導覽或分頁重整時自動重建新 `LocalRoot` 並恢復 | 真正兌現 Site Isolation 容錯隔離（第三方 iframe 當機／壞訊息不殺主頁，`speculative` 崩潰亦不波及舊文件）；`A→B→A` 巢狀回收無孤兒 local root 與記憶體洩漏；`F2` 直接讀 `RemoteFrame::crashed` 畫 sad frame 畫面即可 | 需小心測試「單一子行程同時承載多個同站 iframe 一起崩潰」、「`speculative` 崩潰保留 `current`」與「`A→B→A` 崩潰 B 僅清內層 A」等拓樸 | 崩潰時僅走訪受影響子樹，正常路徑零開銷 |
| **B** | **`F1` 先讓任何子行程崩潰也整頁 sad tab，留到 `F2` 再改局部 sad frame** | 少寫約 80 行局部拆除與恢復程式 | 無法在 `F1` 驗證多行程容錯與 `A→B→A` 子樹回收，把核心行程生命週期邏輯推給負責繪圖的 `F2` | `F2` 混入行程管理職責 |

**對照 Chromium**：Chromium 的 `RenderFrameHostImpl::RenderProcessGone` 對非主 frame 保留該 `FrameTreeNode` 並設為非 live、遞迴銷毀所有子孫（含嵌套孫子 OOPIF）、通知父端 `RemoteFrame` 進入 sad frame 狀態，下次導覽該節點或重整分頁即重新建立 `RenderFrameHost`。採 **A**。

---

### 決策 6：`--site-per-process` 旗標與 `--single-process` 的關係

| 選項 | 做法 | 優點 | 缺點 | 效能／成本 |
| --- | --- | --- | --- | --- |
| **A（最終定案）** | **`--site-per-process` 為獨立開關（預設關閉），CLI 允許與 `--single-process` 並用，Browser 內部亦與測試用 `InProcess` 正交相容**：比照既有架構，Browser 內的 `site_per_process: bool` 與 `RendererLauncher`（真實 OS process vs in-process thread）為正交開關；CLI 允許同時傳 `--single-process --site-per-process`（跨站 iframe 拆到獨立 renderer thread、走同一套跨 `RemoteFrame` 協定，於 `--help` 註記無 OS sandbox 隔離） | Browser 端永遠只有一條程式路徑；從命令列實機重現 OOPIF 問題時，可用單一 debugger 掛一個 `machopo` 行程同時追蹤 Browser 與多個站點的 renderer thread；測試層亦可同時跑快速 in-process 與真實 multi-process 雙模式整合測試 | `--single-process` 與 `--site-per-process` 字面略有張力，需在 `--help` 明確說明並用時拆的是獨立 thread 而非 OS process（無 sandbox） | 實機與測試除錯成本最低、零雙軌維護成本 |
| **B** | **CLI 禁止 `--site-per-process` 與 `--single-process` 並用（直接報錯）**（測試層 API 仍各自獨立） | CLI 語意直覺，避免使用者誤以為 `--single-process --site-per-process` 有 OS process 隔離（與既有的 `--single-process` vs `--process-per-tab` 互斥風格一致） | 從命令列開真實視窗除錯 OOPIF 時無法收進單一 OS process 掛 debugger（須改採多行程 attach 或改寫 in-process Rust 測試） | 實機多行程除錯較繁瑣 |

**對照 Chromium**：Chromium 的 `--site-per-process` 是獨立的站點隔離政策開關；machopo 在 RFC 0124 已定案讓 in-process renderer thread 與真實 renderer process 共用同一條 Browser 換行程路徑。採 **A**。

---

### 測試

- **單元／整合測試（預設模式回歸 + `--site-per-process` 雙模式）**：
  - `protocol`：`RemoteFrameToken`、`FrameToken`、`FrameReplicationState` 與 6 則新訊息序列化、`boundary` 測試與 `refusal()` 檢查。
  - `browser`（單元 + 整合）：
    - `site_info`：`SiteInfo::Web { site, origin }`（含 `origin: Some(...)` OAC `?1` 預留維度）與 `allows_origin` 的 jail／citadel 檢查。
    - `frame_tree` / `web_contents`：跨站子 frame（`A→B`）拆至獨立 `SiteInstance`/host、多層 `A→B→C`、嵌套 `A→B→A` 回共用主頁 A 行程建立第二個 `LocalRootWidget`、兩個同站 `b.test` iframe 共用同一個 B 行程；`about:blank`/`about:srcdoc`/`data:`/`blob:`/錯誤頁子 frame 歸屬；跨站子 frame `ProcessLock` 驗證（模擬被攻破的父 A 行程試圖註冊 B 的 loader、打開 B 的 storage、或偽造 B 的 `LocalFrameToken` 送訊息，一律觸發 `BadMessage` 並僅終結肇事行程）；`name`/`origin`/`sandbox` 透過 `DidUpdateReplicationState` 同步至他行程 proxy；遠端 `<iframe>` 改 `src` 導回同站 A（`SwapRemoteToLocal`）、導往 C（Remote→Remote）與移除（`DeleteRemoteFrame` + 釋放子行程）；`(RendererId, begin_id)` 取消窗口隔離與 `NavigationDropped` 精準送回原行程；跨行程 `NavigationController` back/forward 與 `SetHistoryOffsetAndLength` 廣播；子行程崩潰局部 sad frame（含兩同站 iframe 同倒、`A→B→A` 崩潰 B 僅回收內層 A）及重導覽／重整恢復。
  - `dom_js` / `renderer`：`RemoteFrame` 結構表、Local ↔ Remote 原地互換保留 `<iframe>` 元素、remote `<iframe>` 改 `src`/`srcdoc`/`sandbox` 與移除照常通知 `FrameClient`、`contentDocument === null`、`is_main_frame == false` 的 subframe local root 不觸發 `window.close()`／`UpdateTitle`／`paint_holding`、`ChildFrameCrashed` 狀態紀錄與 drop 順序無 panic。
  - `shell`（in-process + 真實 multi-process 雙模式）：
    - `cli`：`--site-per-process` 參數解析與 `--help` 檢查。
    - 端到端多行程驗證：真實 OS process 下主頁 `a.test` 嵌跨站 `b.test`（不同 PID、獨立 `ProcessLock`）、雙 `b.test` 共用同 PID、`A→B→A` 內外層同 PID、子行程 `about:crash` 或 kill 後主頁仍存活可互動且重導覽該 iframe 恢復載入、分頁關閉正確回收所有子行程零殘留、`window.open` 自跨站 OOPIF iframe 呼叫時因該 iframe 已住在 `b.test` 行程自然通過 `ProcessLock` 檢查。
- **Mutation test 與靜態檢查**：
  - 全部三段均已完成 mutation test（100% 抓到）與全工作區靜態／回歸檢查，詳細驗收項目、測試指令與結果見 [`progress.md`](progress.md)。

### 實作踩坑與細節修正

- **父文件 `load` 解鎖**：本地子 `<iframe>` 進行跨站導覽時，`dom_api::lifecycle::children_loading` 會因本地子 frame 仍在導覽而暫緩父文件的 `window.onload`／`DidFinishLoad`；當 `SwapLocalToRemote` 在父行程丟棄舊 `content_document` 並設 `remote_frame = true` 後，須於 `ActiveRoot::swap_local_to_remote` 立即呼叫 `self.finish_loads()`，才能解鎖父文件 `load` 事件。
- **關閉分頁順序與子行程回收**：`WebContents::ask_to_shut_down()` 原本透過 `stop_navigations()` 提早呼叫 `frame_tree.reset()`，會在 `wait_for_shutdown()` 走訪 `distinct_local_roots()` 前清掉所有子 frame 導致子行程殘留；改為 `stop_navigations()` 只中止進行中的導覽與串流，待 `shutdown()`／`wait_for_shutdown()` 完整釋放每個 local root、撤銷其 Viz sink 與對存活行程送 `DeleteRemoteFrame` 後再 `reset()`。
- **未鎖定 `about:blank` 父行程保護**：`prepare_subframe_commit` 判斷同行程沿用時要求 `rph.site_info() == Some(target_site)`（而非 `admits`，後者對未鎖定的 `None` 會回傳 `true`），確保未鎖定的 `about:blank` 父行程不會吸收首個跨站子 frame 而鎖成子網站。
- **主頁導覽至既有 OOPIF 站點**：`WebContents::replace_renderer` 在換往目標站點（可能正由本分頁某 OOPIF 使用）之前，先清掉目標行程與其他存活行程內指向舊樹的殘留 proxy，避免舊 `R_main_in_B` 殘留在 Process B 中。

### 分階段

本 RFC 規模為 **M–L**，拆成 3 個各自編譯全綠、預設模式零回歸、可獨立審核與驗證的階段：

1. **第 1 段：`--site-per-process` 旗標、`SiteInfo` origin 維度與 `frame_site` `ProcessLock`、`protocol` 遠端 frame 協定與 Browser `FrameTree` 跨行程雙槽位模型**
   - 範圍：`protocol`（`RemoteFrameToken`、`FrameToken`、`FrameReplicationState`、`CreateLocalRoot` 補 `parent`/`replication`、6 則遠端 frame 訊息、`BeginNavigation`/`DidChangeFramePolicy`/`DidChangeSrcDoc`/`DidDetachFrame` 改收 `FrameToken`）；`browser`（`SiteInfo` 升級 + `allows_origin` + `frame_site` `ProcessLock`、`FrameTreeNode` 升級為每節點 `current: FrameHost` + `speculative: Option<FrameHost>` 雙槽位 + `proxies` 表 + `retired_child_tokens` + `FrameReplicationState`、`(RendererId, begin_id)` 追蹤、`WebContents` 收斂主行程欄位至 `frame_tree.root().current` 並帶來源 `RendererId` 核對所有訊息）；`shell`（`--site-per-process` CLI／Options 接線與 `BrowserView::on_contents_event` 解除單行程過濾）。
   - 交付：預設模式與全部既有測試 100% 通過；`protocol` 與 `browser` 具備 `SiteInfo`、`ProcessLock`、多行程 `FrameTree` 雙槽位路由與來源驗證的單元／整合與 mutation test。
2. **第 2 段：Renderer / Engine `RemoteFrame` 骨架與 Local ↔ Remote 原地互換**
   - 範圍：`dom`（`<iframe>` remote 狀態旗標）、`dom_api`（`ScriptEngine` 遠端 frame 介面與 `FrameClient` 支援 `FrameToken`）、`dom_js`（`Frames::remote_frames`、Local ↔ Remote 原地互換、區分 `is_main_frame` 與 local root、remote `<iframe>` 屬性／移除接線）、`renderer`（`RenderThread` 處理 6 則遠端 frame 訊息、subframe `CreateLocalRoot` 與 commit 分流、移除被換成 remote 的本地 `FrameView`）。
   - 交付：`dom_js` 與 `renderer` 單獨測通 Local↔Remote 互換、replication 同步、`ChildFrameCrashed` 與 subframe local root 行為，帶完整單元／mutation test。
3. **第 3 段：Browser 跨行程子 frame `speculative` Commit 編排、多層／`A→B→A` 共用、子行程 Crash 局部 Sad Frame 與雙模式端到端驗收**
   - 範圍：`browser`（`WebContents::commit()` 在 `--site-per-process` 下為子 frame 決定 `SiteInstance`、建立 `speculative` 槽位與補齊雙向 proxy、於 `DidCommitNavigation` 原子升格 `speculative`→`current` 並執行 `SwapLocalToRemote`/`SwapRemoteToLocal`/`DeleteRemoteFrame` 與 `DidUpdateReplicationState` 廣播、`about:blank`/`srcdoc`/`data:`/`blob:`/錯誤頁歸屬、跨行程 `NavigationController` 歷史與 `SetHistoryOffsetAndLength`、`OpenStorageArea`/`CreateNewWindow` 依節點路由、`renderer_gone_for`/`bad_message_for` 的 `speculative` 丟棄／局部 sad frame／巢狀子孫回收及重導覽／重整恢復）；`shell`（雙模式 in-process + 真實 multi-process 端到端 OOPIF 整合測試、分頁關閉全行程回收與 `begin_initiated_elsewhere` 多行程適配）；文件更新（`docs/architecture.md`、`crates/*/README.md`、`machopo --help`）。
   - 交付：完整 `F1` 驗收收尾並準備 fast-forward merge 回 `main`，直接解鎖 `F2` 與 `S1` 雙軌平行。

## 缺點

- **過渡期雙軌分支**：在 `T1` 切換 `--site-per-process` 為預設之前，`WebContents::commit()`、`register_loader` 與 `open_storage_area` 會保留 `site_per_process` 開關分支（依 RFC 0135 決策 4，這是有意承擔的短期成本，以確保每張 M4 RFC 皆能安全小步合入 `main`）。
- **本份還看不到跨站 `<iframe>` 的畫面與 JS 互動**：`F1` 刻意只做行程與樹狀結構骨架（將跨站 `<iframe>` 拆至真實獨立行程並跑通載入、script、cookie/storage 與崩潰隔離），跨站 `<iframe>` 在父頁面上的像素嵌合與互動需待緊接著的 `F2`、`I1`/`I2` 與 `S1`。
- **額外行程記憶體與啟動成本**：每個不同網站的跨站子行程多約 23–26 MiB 記憶體與 ~5 ms 冷啟動（RFC 0134 實測），但在同一 `BrowsingInstance` 下同站共用行程（含多同站 iframe 與 `A→B→A`）已將成長壓到每個獨立站點至多一個行程。

## 理由和其他做法

- 為什麼先把 `F1` 與 `F2`（畫面）、`S1`（JS 代理）拆開：詳見 [RFC 0135](../0135-oopif-roadmap/README.md) 路線圖設計；`F1` 完成後，`F2 → I1 → I2` 與 `S1` 兩條軌道檔案交集極小，可立刻在兩台裝置上平行推進。
- 各子問題的替代方案與取捨已列於上面決策 1 至 6 的比較表；與平行推進的 **`W2`（COOP）** 的交集已刻意收斂在 main-frame `commit()` 選擇 `BrowsingInstance` 一處，便於兩邊獨立合併。

## 先例

- **Chromium / Blink**：`content::FrameTree`、`FrameTreeNode`、`RenderFrameHostManager`（`CreateProxiesForSiteInstance`、`CommitPending`、`EnsureRenderViewInitialized`）、`RenderFrameProxyHost`、`SiteInfo`、`ChildProcessSecurityPolicyImpl::CanAccessDataForOrigin`、`blink::RemoteFrame`、`Frame::Swap`、`FrameReplicationState`、`RenderFrameHostImpl::RenderProcessGone`。
- **machopo 內部**：[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖、[RFC 0136](../0136-multi-local-root-foundation/README.md) `R1` 多 `LocalRootWidget` 底座、[RFC 0134](../0134-oopif-prototype/README.md) OOPIF 畫面原型實測，以及 [RFC 0140](../0140-document-domain/README.md) 第 3 條的 `ProcessLock` origin 維度約定。

## 已決定的事項

1. **Browser `FrameTreeNode` 採每節點 `current` + `speculative` 雙槽位與完整 `proxies` 表，commit 時建立 `speculative`、`DidCommitNavigation` 原子升格（決策 1：C1）**（2026-11-30，使用者決定）：每個 `FrameTreeNode` 同時持有 `current: FrameHost`、`speculative: Option<FrameHost>`、`proxies: HashMap<RendererId, RemoteFrameProxy>`、`replication: FrameReplicationState` 與短暫的退休子 token 集，`WebContents` 原主行程欄位收斂為讀取 `frame_tree.root().current`；跨行程子 frame 收到回應確認目標後建立 `speculative` 與 proxy 並送 `CommitNavigation`，待新行程回報 `DidCommitNavigation` 後才原子升格為 `current` 並對舊行程送 `SwapLocalToRemote`（期間新行程崩潰或被新導覽取消時僅丟棄 `speculative`，不傷原 `current`）；主頁換行程在 `F1` 維持現有 `swap_renderer` 介面以與平行進行中的 `W2`（COOP）零衝突。理由：結構一步到位對齊 Chromium `RenderFrameHostManager`，為未來 BFCache、RenderDocument 與提前啟動 Speculative RFH 做好準備、零二次重寫，且當下即化解父行程存活時的 in-flight 訊息與 commit 前崩潰競態。不選單槽位立即替換（A：舊父行程未 retire 易混線且 commit 前崩潰會覆蓋舊文件）、不選單層簡化版（B：無法支援 `A→B→C`/`A→B→A` 且 `S1` 必重構）、亦不在 `F1` 提前於導覽開始啟動行程（C2：machopo 目標行程依賴回應頭與前 1024 bytes prescan、redirect、COOP，提前啟動僅省 ~5.1 ms 卻須付數百行猜錯回滾狀態機並與 `W2` 衝突）。
2. **`SiteInfo` 升級預留 `origin` 維度，並依 `--site-per-process` 切換 `ProcessLock` 改查 `frame_site`／`origin`（決策 2：A）**（2026-11-30，使用者決定）：將 `SiteInfo::Web(Site)` 升級為 `SiteInfo::Web { site: Site, origin: Option<url::Origin> }`，新增 `site_info::allows_origin(lock, origin)`；`--site-per-process` 開啟時 `register_loader`、`open_storage_area` 與所有 frame 的 `commit()` 鎖檢皆以 frame 自己的 site／origin 為準，預設關閉時維持既有 `top_frame_site` 檢查零回歸。理由：立刻落實 per-frame 隔離並直接兌現 [RFC 0140](../0140-document-domain/README.md) 第 3 條的 origin 維度約定。不選純字串 `frame_site`（B：之後 `0140` 或 COEP 仍須再改一次）。
3. **特殊 URL 子 frame 行程歸屬對齊 Chromium（決策 3：A）**（2026-11-30，使用者決定）：初始 `about:blank` 與 `about:srcdoc` 留父行程；顯式導覽的 `about:blank` 歸發起者站點行程；`data:` 與 opaque `blob:null/...` 子 frame 留父／發起者行程（主 frame `data:` 維持原獨立行程）；非 opaque `http:`/`https:`/`blob:https://...`/`file:`、錯誤頁與 sandboxed 跨站子 frame 依 `SiteInfo::of_document` 歸屬。理由：符合 HTML 同步存取與 `ProcessLock` 安全性，並避免 `<iframe src="data:...">` 造成行程與記憶體爆炸。不選連 `data:` 子 frame 也各起獨立行程（B：每個多 ~25 MiB 與 ~5 ms 冷啟動，不可接受）。
4. **Renderer `RemoteFrame` 骨架建於 `dom_js::Frames` + 6 則單向結構訊息原地互換 + `(RendererId, begin_id)` 追蹤（決策 4：A）**（2026-11-30，使用者決定）：在 `dom_js::Frames` 建置 `RemoteFrame` 表、`dom` 的 `<iframe>` 記輕量 remote 旗標、`dom_api` 擴充預設 no-op remote 介面與 `FrameToken`，以 6 則非同步單向訊息（`CreateRemoteFrame`、`SwapLocalToRemote`、`SwapRemoteToLocal`、`DeleteRemoteFrame`、`DidUpdateReplicationState`、`ChildFrameCrashed`）做 Local ↔ Remote 原地互換不摧毀 `<iframe>`，區分 `is_main_frame` 與 local root，並於 Browser 改以 `(RendererId, begin_id)` 隔離取消窗口。理由：對齊 Blink `RemoteFrame`，讓 `F2` 與 `S1` 直接掛上、零搬家且無同步 IPC 死鎖風險。不選暫放 `renderer` 側表（B：`dom_api` 反查不便且 `S1` 必二次搬家）。
5. **在 `F1` 即實作子行程崩潰局部 Sad Frame、巢狀子孫回收與重導覽／重整恢復（決策 5：A）**（2026-11-30，使用者決定）：`BrowserView` 解除單行程過濾；`speculative` 崩潰僅丟棄 `speculative` 不傷 `current`；主行程崩潰維持整頁 sad tab 並回收所有子行程；子行程崩潰僅標記受影響子節點 `crashed = true`、遞迴移除並釋放其下巢狀子孫行程（含 `A→B→A` 崩潰 B 僅清內層 A 而不傷主頁 A）、通知父端 `ChildFrameCrashed`，下次導覽或分頁重整自動重建恢復。理由：完整驗證 Site Isolation 容錯與行程生命週期，不把行程清理職責塞給負責繪圖的 `F2`。不選暫留整頁 sad tab（B）。
6. **`--site-per-process` 為獨立布林開關（預設關閉），CLI 允許與 `--single-process` 並用（決策 6：A）**（2026-11-30，使用者決定）：Browser 內部的 `site_per_process: bool` 與 `RendererLauncher` 正交，且 CLI 允許同時下 `--single-process --site-per-process`（於 `--help` 註記並用時拆的是獨立 renderer thread 而無 OS sandbox 隔離）。理由：維持 Browser 單一程式路徑，並讓開發者除錯實機 OOPIF 問題時能用單一 debugger 同時追蹤 Browser 與多站 renderer thread，測試層亦享有 in-process 與真實 multi-process 雙模式。不選 CLI 互斥報錯（B：實機無法收進單進程除錯）。

## 待決定

沒有。

## 之後的可能

- **`F2`**（OOPIF 畫面嵌合：`DisplayItemKind::RemoteFrame`、`Layer::Surface`、`embed_token`、`FrameSinkHierarchy`、`SetSubframeMode` 透明根層、`viewport_intersection`、sad frame UI 與多 sink 測試同步）。
- **`S1`**（跨行程 `RemoteDOMWindow` / `RemoteWindowProxy`、跨行程 `postMessage` 與 `MessagePort`、跨站 `window.open` `opener`、跨行程 `load` / `<iframe onload>` 接力）。
- **`I1` / `I2`**（跨行程 hit test、指標／捲動鏈結、focus 與鍵盤 Tab 穿梭）與 **`T1`**（DevTools / WebDriver / WPT 與切換 `--site-per-process` 為預設）。
- 銜接 [RFC 0140](../0140-document-domain/README.md) 實作完成後的 `Origin-Agent-Cluster: ?1` origin-keyed 行程隔離，以及獨立 sandboxed opaque process 隔離。

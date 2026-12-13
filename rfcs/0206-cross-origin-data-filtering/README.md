# RFC 0206：只給該看的——Browser 到 Renderer 跨來源資料過濾與隔離（E3）

- 開始日期：2026-12-13
- 狀態：✅ 已完成：2026-12-13
- 上層路線圖：[RFC 0203](../0203-process-boundary-roadmap/README.md)（[roadmap.md](../0203-process-boundary-roadmap/roadmap.md) 的 **E3**）
- 細節：無

## 摘要

本 RFC 落地 [RFC 0203](../0203-process-boundary-roadmap/README.md) 路線圖的 **E3（規則 9：只給該看的）**，讓 Browser 送往任何 renderer 的訊息只包含該 renderer 所屬來源／網站該看到的資料。

2026-12-13 逐條確認採用 **`1A`、`2A`、`3A+`、`4A`、`5A`、`6D`**（見「已決定的事項」）：

1. **過濾包裝型別（`1A`）**：在 `crates/browser` 新增零執行期開銷的 `OriginBound<T>`（私有 `(origin, value)`，無 `Deref`／裸 getter）與 `RedirectChain`，強制送訊前以目標 `url::Origin` 或 `SiteInfo` 顯式過濾解包，讓「忘記檢查就送出去」變成編譯錯誤。
2. **`history.state` 與附帶 Blob 跨源保護（`2A`）**：在 `FrameNavigationEntry` 紀錄權威 committed `url::Origin` 並以 `OriginBound<SavedHistoryState>` 封裝 `state`、`state_blobs` 與 `manual_scroll_restoration`；`CommitNavigation` 與 `CommitSameDocumentNavigation` 送出前強制同源解包（不合則送 `None` 且絕不呼叫 `export_blobs_and_send`）；同步修復 `NavigationController::loaded_back` 與 `loaded_again` 在跨源轉址後未清空舊 state 與誤改寫同文件兄弟項目序號的二次外洩。
3. **`FrameReplicationState` 與 `window.name` 隔離（`3A+`）**：`CreateLocalRoot` 不再帶前一份文件的 `origin`；COOP（`BrowsingInstanceSwap::OpenerPolicy`）與無關聯視窗之網址列跨站（`BrowsingInstanceSwap::Security`，對齊 HTML `#resetBCName`）均在 `swap_renderer` **之前**清除 `window.name`；從 `FrameReplicationState` 移除跨站他源 `origin` 與未使用的 `sandbox`，僅對同 `BrowsingInstance` 內的 proxy 保留 HTML 同步語意所需的 `name`。
4. **導覽轉址摘要（`4A`）**：將 Navigation Timing 所需的 4 個純量欄位（`has_cross_origin_redirects`、`count`、`start`、`end`）移至 Browser 端由 `RedirectChain::summarize_for` 計算，以固定大小的 `RedirectSummary` 取代 `NavigationLoad.redirects: Vec<RedirectHop>`（徹底不送任何跨源轉址 URL／中間時間戳／`Timing-Allow-Origin` 標頭，順帶修正 OOPIF `no-referrer` TAO 判斷並清掉 3 筆 `legacy_unbounded`）。
5. **`frame-ancestors` 違規通知改走 Browser → DevTools（`5A`）**：不再把跨源子回應的最終轉址 origin 與 `frame-ancestors` 標頭清單送進祖先 renderer process；改透過 `ContentsEvent::CspViolation` 由 Browser 直接印 stderr 並交由 `AutomationSession` 送出 DevTools `Log.entryAdded`（附每 target 64 筆有界緩衝供事後 `Log.enable` 補送），並移除 `RendererMsg::ReportCspViolation`（再清掉 1 筆 `legacy_unbounded`；連同移除 `ReplicatedOrigin`／`FrameReplicationState.origin` 的 3 筆，合計從 `crates/protocol/src/renderer.rs` 削減 7 筆 `legacy_unbounded` 舊債）。
6. **共用遞增計數器（`6D`）**：字型檔編號、`BeginFrameArgs.sequence` 與盤點時額外查到的 7 個跨 renderer／跨分頁遞增計數器皆屬極弱活動量側通道（不涉及他站資料或越權，且 Chrome 本身亦多採共用計數器），不做拆分，集中記錄於 `docs/limitations.md` 的「隔離」節。

## 動機

2026-12-13 對照現行程式碼（`07adedfe`）逐一核查 [RFC 0203 的 details.md](../0203-process-boundary-roadmap/details.md) 與 `inventory.md` 全部 14 列規則 9 項目（排除 `roadmap.md` 已明文排除於 E3 的 5 列不透明回應／`no-cors` 項目後，共 9 列），發現除了實測到的 `history.state` 外洩，程式碼中還存在更深層的同文件二次外洩與時序問題：

1. **`history.state` 與 `state_blobs` 三處連動漏洞（一般頁面可重現）**：
   - `crates/browser/src/navigation_controller.rs` 的 `FrameNavigationEntry` 未紀錄 committed `url::Origin`；`entry_params_with_blobs` 在導覽開始時預先複製 `state`／`state_blobs`，而 `crates/browser/src/web_contents.rs` 的 `WebContents::commit` 在轉址到他站、落入錯誤頁或 iframe 新增 `sandbox` 移除 `allow-same-origin` 後，仍直接呼叫 `export_blobs_and_send` 發放他站 Blob 授權並將 `history.state` 塞進 `CommitNavigation` 送給新網站的 renderer。
   - `NavigationController::loaded_again` 只覆寫 `item.url` 與 `item.document`，未清除 `item.state`／`item.state_blobs`／`item.manual_scroll_restoration`：網站 B 重載一次就變成同源而讀到網站 A 的舊資料。
   - `NavigationController::loaded_back` 將所有原本共用 `before.document` 的兄弟項目（例如網站 A 以 `pushState(secret)` 建出的下一筆條目）全部改寫成新網站 B 的 `document` 序號，使接著 `history.forward()` 走 `CommitSameDocumentNavigation` 直接將網站 A 的 `secret` 與 Blob grants 塞進網站 B 的 renderer。
2. **`FrameReplicationState` 洩漏前站與他站 `origin`、COOP 清名過晚**：
   - `CreateLocalRoot` 在每次跨站主 frame／OOPIF swap 時把前一份文件的 `origin` 送給新網站 renderer（renderer 端 0 處讀取）。
   - `prepare_main_frame_commit` 先呼叫 `swap_renderer` 送出帶舊 `window.name` 的 `CreateLocalRoot`，之後才在 `BrowsingInstanceSwap::clears_name` 清空 `frame_tree` 的 `name`（被攻破的新 renderer 早在 `CreateLocalRoot` 就讀到舊 COOP group 的 `window.name`）。
   - `CreateRemoteFrame`、`SwapLocalToRemote`、`DidUpdateReplicationState` 把整棵樹與 opener 鏈上所有他站 frame 的完整 `origin`（與 0 處使用的 `sandbox`）廣播給每個 renderer；實查整個 renderer 端只有 1 處讀取 `remote_window_origin`（`crates/dom_api/src/frame.rs` 沙盒拒絕導覽遠端 frame 時拼 1 行 console 文字）。
3. **導覽轉址鏈完整 URL 送進 renderer**：
   - `NavigationLoad.redirects: Vec<RedirectHop>` 把每一跳跨源轉址的完整 URL（含 path 與 query）、中間 `LoadTiming` 與 `Timing-Allow-Origin` 標頭全數送給最終 commit 的 renderer；實查整個 renderer（含 DevTools agent）僅在 `crates/renderer/src/navigation_timing.rs` 用它算出 4 個純量。
4. **`ReportCspViolation` 把跨源子回應最終 origin 與 CSP 清單送進祖先 renderer**：
   - `RendererMsg::ReportCspViolation` 全專案僅在 `frame-ancestors` 違規時送給祖先 renderer，純粹寫入 DevTools `LogAgent` 與 stderr（無 DOM 事件），卻把子回應轉址後的最終 origin 與 `frame-ancestors` 來源清單送進祖先 renderer 的記憶體。

**目標**

1. 在 `crates/browser` 建立型別層級防線（`OriginBound<T>`、`RedirectChain`），確保跨來源資料未經來源過濾即無法取出送線或匯出 Blob 授權。
2. 徹底消除跨源轉址／錯誤頁／sandbox 變更下的 `history.state`、`state_blobs` 與 `CommitSameDocumentNavigation` 外洩。
3. 消除 `CreateLocalRoot` 前站 `origin` 外洩、COOP／瀏覽器跨站 swap 的 `window.name` 外洩，以及跨站 proxy 的他站 `origin` 廣播。
4. 以固定大小的 `RedirectSummary` 取代 `NavigationLoad.redirects: Vec<RedirectHop>`，以 Browser 直發 DevTools `Log.entryAdded` 取代 `RendererMsg::ReportCspViolation`，連同移除 `ReplicatedOrigin` 合計清掉 7 筆 `#[wire_len(legacy_unbounded)]`。
5. 為每一項檢查補上雙網站整合測試與 mutation test。

**不在範圍內**

- 不透明回應／`no-cors` 標頭與 ORB 過濾（`ResourceResponse`、`ResourceResponseHead`、`SyncResourceResponse`、`ReceivedRedirect`、`DedicatedWorkerScript`）：依 [RFC 0203 的 roadmap.md](../0203-process-boundary-roadmap/roadmap.md) 排除於 E3，另案設計。
- 共用遞增計數器（字型檔編號、`BeginFrameArgs.sequence` 及額外盤點發現的 `dom_storage::area_ids`、`blob_storage::next_blob_id`、`indexed_db::next_conn_id`/`next_upgrade_tx_id`、`port_router::tellings`、`PAGE_TOKENS`、`FrameSinkId`、`navigation_id`）：依決定 `6D` 屬極弱活動側通道，不拆表，集中記於 `docs/limitations.md`。
- 同 `BrowsingInstance` 內 `RemoteWindow` proxy 的 `name` 複製（HTML 規範的同步 `frames[name]`、`<a target="name">`、`window.open(url, name)` 需要它，Chromium 亦如此）。
- 規則 8 的「Browser 核對 renderer 宣稱／編號」（歸 E1）與訊息大小上限（歸 A2）。

**要解決的 `docs/limitations.md` 項目**

- 「隔離」的「**歷史紀錄的 `history.state` 會給到別的網站**」整條刪除。
- 「隔離」的「**被攻破的 renderer 做得到、Browser 沒有擋的**」中刪去「知道同一棵 frame 樹上別的網站的 frame 的 `window.name` 和完整的來源」裡的「完整的來源」（改為精確描述：同 browsing instance 的 proxy 依規範保留 `window.name`），並補記共用遞增計數器活動側通道一筆。

## 設計概要

從網頁作者與使用者的角度看：

- 歷史紀錄的 URL 事後跨源轉址（或落到錯誤頁、或 iframe 新增 `sandbox`）時，`history.back()`、reload 與後續的 `history.forward()` 不再讓新網站讀到前一個網站寫下的 `history.state` 或附帶的 `Blob`／`File`（改拿到 `null` 與預設 `scrollRestoration = "auto"`），與 Chromium 行為一致。
- 使用者在網址列（或自動化）將分頁導覽到另一個網站並切換 `BrowsingInstance`（無關聯視窗）時，`window.name` 一併清除（對齊 HTML `#resetBCName`、Safari 與 Firefox）；同 `BrowsingInstance` 內的 `window.open(crossSiteUrl, "carry-me")` 與跨站 iframe 具名導覽照常運作。
- DevTools 看到的 `frame-ancestors` 阻擋日誌維持原本格式與事件，不因改由 Browser 直送而改變。

從開發 `browser`／`protocol` 的角度看：

- 凡屬於特定 `url::Origin`、可能跨導覽留存於 Browser 的資料，皆包在 `browser::origin_bound::OriginBound<T>` 內；不呼叫 `into_for_origin(&committed_origin)` 或 `into_for_lock(&lock)` 就編不過，避免再出現忘記過濾就送進 IPC 或呼叫 `export_blobs_and_send` 的洞。
- `NavigationLoad` 攜帶固定大小的 `RedirectSummary`（非無界 `Vec<RedirectHop>`）；`FrameReplicationState` 僅保留 `name: String`；`RendererMsg::ReportCspViolation` 移除。

## 詳細設計

### 1. 規則 9 包裝型別：`crates/browser/src/origin_bound.rs`（決定 `1A`）

```rust
/// Value authored by `origin` that must not cross into another renderer
/// without an explicit origin or process-lock check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OriginBound<T> {
    origin: url::Origin,
    value: T,
}
```

- **不可繞過**：`origin` 與 `value` 均為私有，**不實作** `Deref`、`AsRef` 或無條件 `into_inner()`。
- **唯二解包介面**：
  - `pub(crate) fn into_for_origin(self, target: &url::Origin) -> Option<T>`（以及 `as_for_origin`、`as_mut_for_origin`）：僅當 `self.origin == *target` 時回傳 `Some`。在 `url::Origin` 中，tuple origin 嚴格比對 `(scheme, host, port)`，而每次新產生的不透明 origin（錯誤頁、新 sandbox、`data:` 重新載入）各自持有唯一 ID，自然與舊 origin 不相等；同一個 `Origin::Opaque` 實例的 clone（例如同文件 `about:blank` 內的狀態）則仍相等。
  - `pub(crate) fn into_for_lock(self, lock: &SiteInfo) -> Option<T>`（與 `as_for_lock`）：僅當 `self.origin.is_tuple() && crate::site_info::allows_origin(Some(lock), &self.origin)` 時回傳 `Some`（明確拒絕不透明 origin 以免跨越 site lock 界線），供未來站點層級欄位使用。
  - `pub(crate) fn origin(&self) -> &url::Origin`：僅允許檢查擁有者來源（例如 `NavigationController` 判定是否同源），不暴露 `value`。

### 2. `history.state`、`state_blobs` 與 `NavigationController` 修復（決定 `2A`）

- **`SavedHistoryState` 與 `FrameNavigationEntry`**（`crates/browser/src/navigation_controller.rs`）：
  - 新增 `SavedHistoryState { pub state: Option<protocol::BigBuffer>, pub blobs: Option<ResolvedBlobs>, pub manual_scroll_restoration: bool }`。
  - `FrameNavigationEntry` 新增私有 `origin: Option<url::Origin>`（透過 `origin()` 讀取，記錄該項目最後一次合法 commit 的權威 origin），並將原本三個裸欄位收斂為私有 `saved: Option<OriginBound<SavedHistoryState>>`（透過 `state_for(&url::Origin)`、`manual_scroll_restoration_for(&url::Origin)` 顯式按來源讀取）。
  - 寫入點：`did_commit_main_frame`、`did_commit_subframe`、`did_commit_same_document_with_blobs`、`update_state_with_blobs` 皆傳入該次 commit／frame 的權威 `url::Origin` 並建構 `OriginBound::new(origin, saved)`。
- **導覽開始與送訊過濾**：
  - `entry_params_with_saved` 回傳 `Option<OriginBound<SavedHistoryState>>`，透過 `CommitParams::set_saved_history` 存入私有 `CommitParams::saved_history: Option<OriginBound<SavedHistoryState>>`。
  - `WebContents::commit`（`crates/browser/src/web_contents.rs`）算出最終 `committed_origin`（含錯誤頁與 sandbox 計算後結果）之後，**只**透過 `params.apply_saved_history_for_origin(&committed_origin)` 內部呼叫 `into_for_origin(&committed_origin)` 解包；若回 `None`，`HistoryEntryParams` 維持預設空值（`state: None, blobs: Vec::new(), manual_scroll_restoration: false`）且**完全不呼叫 `export_blobs_and_send`**（原 `ResolvedBlobs` 隨 `OriginBound` drop 釋放，絕不把 Blob 能力匯出給新 renderer）。
  - `WebContents::go_to_entry` 的同文件遍歷（`CommitSameDocumentNavigation`）同樣以當前 frame 的權威 `origin` 經 `as_for_origin` 解包（雙重保險）。
- **`loaded_back` 與 `loaded_again` 修復**（`navigation_controller.rs`）：
  - 傳入新 commit 的 `committed_origin: url::Origin`。
  - 若該 item 先前的 `origin` 與 `committed_origin` 不同（包含跨源轉址、錯誤頁、或從非 sandbox 變成 sandbox 不透明 origin）：
    1. `loaded_again` 清空 `item.saved = None`，並將 `item.origin = Some(committed_origin)`（同時維持既有的 `site_info`／`policy_container` 更新）；
    2. `loaded_back` **禁止**把其他共用 `before.document` 的兄弟項目改寫成新 `document` 序號，徹底切斷 `history.forward()` 誤走 `CommitSameDocumentNavigation` 把前站兄弟條目塞進新站 renderer 的二次外洩路徑；
    3. 只有同源重載／回返（`same_origin == true`）時，`loaded_back` 才照舊將同文件兄弟項目的 `document` 接續到新 `document`。

### 3. `FrameReplicationState`、`CreateLocalRoot` 與 `BrowsingInstanceSwap`（決定 `3A+`）

- **`BrowsingInstanceSwap::clears_name`（`crates/browser/src/site_instance.rs`）**：
  - 依 HTML `#resetBCName`，只要切換了 `BrowsingInstance`（不論 `OpenerPolicy` 或 `Security`，此時必已無同 browsing instance 的 opener／關聯視窗），皆清除 `window.name`（`clears_name` 恆回 `true`）。
  - `window.open(crossSiteUrl, "carry-me")` 屬於同一個 `BrowsingInstance` 內的跨站 swap（不觸發 `BrowsingInstanceSwap`），照常保留 `window.name`。
- **`CreateLocalRoot` 順序修正與不帶前站 `origin`**（`crates/browser/src/web_contents.rs`）：
  - 在 `prepare_main_frame_commit` 中，先於 `swap_renderer` 之前就依 `BrowsingInstanceSwap::clears_name` 呼叫 `self.frame_tree.set_name(root, String::new())`，確保被攻破的新 renderer 連 `CreateLocalRoot` 也收不到前一個 browsing instance 的 `window.name`。
- **精簡 `FrameReplicationState`**（`crates/protocol/src/renderer.rs`、`crates/dom/`、`crates/dom_api/`、`crates/renderer/`）：
  - 從 `FrameReplicationState` 移除 `origin: ReplicatedOrigin` 與未使用的 `sandbox: SandboxFlags`（同時移除僅為它存在的 `ReplicatedOrigin` 型別與 `dom::RemoteWindow`／`Frame` 對應欄位），僅保留 `pub name: String`。
  - `crates/dom_api/src/frame.rs` 的 `sandbox_allows_remote_navigation` 在拒絕跨行程沙盒導覽遠端 frame 時，不再拼入他站 origin（改印 `"Unsafe attempt to initiate navigation for remote frame from frame with URL '{source_url}'. {reason}\n"`；同行程 `about:srcdoc` 走本地 frame 路徑、`devtools_log.rs` 測試不受影響）。
  - 同 `BrowsingInstance` 內的跨站 proxy 繼續經由 `CreateRemoteFrame`、`SwapLocalToRemote`、`DidUpdateReplicationState` 複製 `name`（維持 HTML 同步 `frames[name]`、具名導覽與 `SwapRemoteToLocal` 語意）。

### 4. 導覽轉址摘要：`RedirectChain` → `RedirectSummary`（決定 `4A`）

- **`crates/protocol/src/renderer.rs`**：
  - 新增固定大小型別：
    ```rust
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
    pub struct RedirectSummary {
        pub has_cross_origin_redirects: bool,
        pub count: u32,
        pub start: Option<ipc::TimeTicks>,
        pub end: Option<ipc::TimeTicks>,
    }
    ```
  - `NavigationLoad` 以 `pub redirects: RedirectSummary` 取代 `#[wire_len(legacy_unbounded)] pub redirects: Vec<RedirectHop>`，並移除不再需要的 `RedirectHop` 型別與 `scripts/sanity.py` 對應的 3 筆 `legacy_unbounded` 舊債。
- **`crates/browser/src/origin_bound.rs`（`RedirectChain`）**：
  - 導覽進行中由 `NavigationRequest` 將每一跳的 `(url, timing, timing_allow_origin)` 推入私有 `RedirectChain`（無裸 getter）。
  - commit 時透過 `chain.summarize_for(&committed_origin, no_referrer) -> RedirectSummary` 依與原 `navigation_timing.rs:178-202` 完全一致的規則（全同源或每跳通過 `Timing-Allow-Origin`，並直接使用 Browser 端已知的子 frame `effective_nav_policy == ReferrerPolicy::NoReferrer`）算出 4 欄摘要。
  - `crates/renderer/src/navigation_timing.rs` 直接消費 `RedirectSummary`（`NavigationLoad` 不再攜帶任何跳次的 URL、中間時間戳或 `Timing-Allow-Origin` 字串）。

### 5. `frame-ancestors` 違規改由 Browser 直發 DevTools（決定 `5A`）

- 移除 `protocol::renderer::RendererMsg::ReportCspViolation`（同步從 `scripts/sanity.py` 削減 1 筆 `legacy_unbounded` 舊債與更新 `crates/protocol/MESSAGES.md`）。
- `crates/browser/src/web_contents.rs`：
  - `ContentsEvent` 新增 `CspViolation { target: DevToolsFrameToken, message: String }`（`target` 為被違規的 ancestor 所屬 local root 的 `DevToolsFrameToken`，對應主 frame 或 OOPIF target）。
  - `check_ancestors` 遇到 `frame-ancestors` 違規時，直接 `eprintln!`/`tracing::warn!`（維持原本 stderr 行為）並發出 `ContentsEvent::CspViolation`，不再向任何 ancestor renderer 送出跨源回應資訊。
- `crates/shell/src/automation_session.rs`：
  - 於 `on_contents_event` 收到 `ContentsEvent::CspViolation` 時：
    - 對所有已對該 target 開啟 `Log.enable` 的 session 立即發送 `Log.entryAdded`（`source: "security"`, `level: "error"`, `text: message`, `timestamp` — 與既有 `devtools_log.rs` 格式逐欄一致）；
    - 另於每個 target 留存小型有界緩衝（例如最多 64 筆，於 target 銷毀或導覽換文件時清空），供事後呼叫 `Log.enable` 時補送，與原本 `renderer::LogAgent` 體驗一致。

### 6. 共用遞增計數器記錄（決定 `6D`）

- 不更動 `FontDataService` 編號、`BeginFrameArgs.sequence` 及額外查到的 7 個跨 renderer 計數器（`dom_storage::area_ids`、`blob_storage::next_blob_id`、`indexed_db::next_conn_id`/`next_upgrade_tx_id`、`port_router::tellings`、`PAGE_TOKENS`、`FrameSinkId`、`navigation_id`），在 `docs/limitations.md` 的「隔離」節明確記錄它們屬不涉他站資料或越權的低度活動量側通道。

### 測試

- **單元測試**：
  - `browser::origin_bound`：`OriginBound::into_for_origin`／`as_for_origin`（同源通過、跨源拒絕、兩個新不透明 origin 拒絕、同一個不透明 origin clone 通過）、`into_for_lock`；`RedirectChain::summarize_for`（無轉址、全同源、跨源無 TAO 歸零、跨源全 TAO `*` 或匹配 origin、`no_referrer` 時精確 origin TAO 被拒而 `*` 通過）。
  - `browser::navigation_controller`：跨源轉址後 `loaded_again` 清空舊 state、`loaded_back` 不重寫舊 `document` 兄弟項目序號（確保 `history.forward()` 不變同文件遍歷）。
- **雙網站整合測試（`crates/browser/tests/it/` 與 `crates/shell/tests/it/`）**：
  - 網站 A 寫入含 `Blob`/`File` 的 `history.state` → 導覽去網站 C → `/a` 改 302 轉址到網站 B → `history.back()`：斷言網站 B 讀到 `history.state === null`、未收到任何 Blob grant、且再 reload 仍為 `null`。
  - 網站 A 在 `/1` `pushState(secret_with_blob, "", "/2")` → 導覽去網站 C → `/1` 改 302 轉址到網站 B → `history.go(-2)` 進網站 B 再 `history.forward()`：斷言網站 B 絕不收到網站 A 的 `CommitSameDocumentNavigation` 與 `secret_with_blob`。
  - reload 遇網路錯（錯誤頁）或子 frame 新增 `sandbox` 移除 `allow-same-origin` 後，`history.state` 為 `null` 且不洩漏舊 state／Blob。
  - 跨站 `CreateLocalRoot`（含 COOP 與 `BrowsingInstanceSwap::Security`）與跨站 `CreateRemoteFrame`/`SwapLocalToRemote`/`DidUpdateReplicationState` 不含前站或他站 `origin`；COOP 與 `BrowsingInstanceSwap::Security` 清除 `window.name`（更新 `cross_origin_opener_policy.rs`）；同 `BrowsingInstance` 的 `window.open(b_url, "carry-me")` 與跨站 `frames[name]` 仍正常。
  - 跨站 `frame-ancestors` 違規在 `devtools_log.rs` 仍收到相同 `Log.entryAdded` 事件（含事前與事後 `Log.enable`），且父 renderer 不再收到 `ReportCspViolation`。
- **Mutation test 與靜態檢查**：
  - 針對 `origin_bound.rs`、`navigation_controller.rs`、`web_contents.rs`（`commit`、`prepare_main_frame_commit`、`check_ancestors`）、`automation_session.rs` 執行 `python3 scripts/test.py mutate`。
  - `python3 scripts/sanity.py boundary`、`python3 scripts/protocol_overview.py --check`、`python3 scripts/sanity.py docs`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。

### 分階段

分成兩段可獨立驗證與審核的實作（不改動凍結的 RFC）：

1. **第 1 段（`OriginBound<T>`、`history.state`／`state_blobs` 與導覽轉址摘要）**：
   - 新增 `browser` 的 `origin_bound` 模組（`OriginBound<T>`、`RedirectChain`）。
   - 修復 `FrameNavigationEntry`、`NavigationController`（`loaded_back`／`loaded_again`）、`WebContents::commit` 與 `go_to_entry` 的跨源 `history.state`／`state_blobs` 漏洞。
   - 以 `RedirectSummary` 取代 `NavigationLoad.redirects: Vec<RedirectHop>`，重構 `navigation_timing.rs`，更新 `sanity.py` 與 `MESSAGES.md`。
   - 補齊雙網站測試與第 1 段 mutation test。
2. **第 2 段（`FrameReplicationState`、`BrowsingInstanceSwap` 清名、`ReportCspViolation` 移除與收尾）**：
   - 修正 `CreateLocalRoot` 時序並讓 `BrowsingInstanceSwap::Security` 清除 `window.name`；從 `FrameReplicationState` 移除 `origin` 與 `sandbox`，更新 `dom`/`dom_api`/`renderer` 與既有測試。
   - 移除 `RendererMsg::ReportCspViolation`，改以 `ContentsEvent::CspViolation` 接通 `AutomationSession` 的 `Log.entryAdded` 與有界緩衝。
   - 更新 `crates/protocol/MESSAGES.md`、`docs/limitations.md`、`docs/architecture.md` 與 `progress.md`，執行第 2 段 mutation test 與全套 workspace 驗證。

## 缺點

- `BrowsingInstanceSwap::Security` 清除 `window.name` 與目前 Chromium 預設不同（與 HTML `#resetBCName`、Safari、Firefox 一致）；若極少數舊網站依賴使用者在網址列手動跨站後仍讀取上一站設的 `window.name` 會讀到空字串。
- 跨行程沙盒 iframe 拒絕導覽遠端 frame 的 console 錯誤文字不再顯示遠端目標的具體 origin（僅影響開發者 console 診斷字串，不影響規範行為或同行程 `about:srcdoc`）。
- 由於決定 `6D`，字型檔編號、`BeginFrameArgs.sequence` 等全域遞增計數器的低度活動量側通道仍存在，記於 `docs/limitations.md`。

## 理由和其他做法

- **為什麼用 `OriginBound<T>` 而非裸 `Option<Origin>` 欄位（`1A` vs `1B`）**：零執行期成本即可在編譯期消滅「忘記比對來源就送出資料或匯出 Blob」的整類錯誤；Chromium 在 C++ 採並排欄位曾多次出現跨源 `PageState` 漏驗。
- **為什麼同時修 `loaded_back` 與 `loaded_again`（`2A` vs `2B`）**：僅擋 `CommitNavigation` 會留下「二次重載同源化」與「`loaded_back` 改寫兄弟 `document` 序號觸發 `CommitSameDocumentNavigation`」兩條實測可觸發的二次外洩路徑。
- **為什麼從 `FrameReplicationState` 移除 `origin` 與 `sandbox` 並讓 `Security` swap 清 `window.name`（`3A+` vs `3A`/`3B`）**：machopo 跨站 proxy 僅 1 行 console 文字用到他站 `origin`、`sandbox` 更是 0 使用；清除無關聯視窗的跨站 `window.name` 則直接封堵經典跨站追蹤管道並對齊 HTML `#resetBCName`。
- **為什麼把轉址摘要搬到 Browser（`4A` vs `4B`）**：renderer 端只用到 4 個純量，比 Chromium `SanitizeRedirectsForCommit()` 剝成 origin 更緊、序列化更小，還順帶消掉 1 筆 `legacy_unbounded` 與修復 OOPIF `no-referrer` TAO。
- **為什麼把 `ReportCspViolation` 改由 Browser 直發 DevTools（`5A` vs `5B`）**：`AutomationSession` 已有 `Log.entryAdded` 通道，改法很小就能徹底避免把跨源子回應的最終 origin 與 CSP 清單送進祖先 renderer，並直接移除整個訊息與其 `legacy_unbounded` 舊債。
- **為什麼不拆全域遞增計數器（`6D` vs `6A`/`6B`）**：這些計數器不暴露他站資料亦無法越權（能力憑證皆已是 128-bit 隨機數），Chrome 本身亦對 `FrameSinkId`/`navigation_id`/`BeginFrame`/Linux font 採共用計數器，收益過低不值得增加維護複雜度。

## 先例

- **Chromium**：`FrameNavigationEntry::committed_origin_` 與 `NavigationRequest` 在跨源轉址／安全上下文改變時剝離 `PageState`（實測 Chromium 158 跨源轉址 `history.back()` 回 `null`，同 `2A`）；`NavigationRequest::SanitizeRedirectsForCommit()` 將跨源轉址 URL 剝成 origin（本 RFC 的 `4A` 更進一步只送 4 欄摘要）；`FrameReplicationState` 複製 `name`/`origin`/`sandbox` 給 proxy（本 RFC 因架構不同得以採 `3A+` 省略他站 `origin`）；`ClearCrossSiteCrossBrowsingContextGroupWindowName` 目前為 feature flag，COOP 預設清 `window.name`；DevTools 近年 `LogHandler`/`Audits` 朝 Browser 直發演進（同 `5A`）；`BeginFrameSource`、`FrameSinkId`、`navigation_id` 與 Linux `FontConfigIPC` 均採共用計數器（同 `6D`）。
- **Firefox / WebKit（Safari）**：兩者皆已實作 HTML `#resetBCName`，在無關聯視窗的跨站瀏覽群組切換時清空 `window.name`（同 `3A+`）。

## 已決定的事項

2026-12-13 逐條確認：

1. **過濾包裝型別（`1A`）**：在 `crates/browser` 新增零開銷 `OriginBound<T>`（無 `Deref`／裸 getter，強制經 `into_for_origin`／`into_for_lock` 解包）與 `RedirectChain`，先套用於 `SavedHistoryState` 與導覽轉址鏈。不選 `1B`（並排裸欄位手動 `if`）：編譯器守不住日後新增送訊或 Blob 匯出路徑漏檢。
2. **`history.state` 與 `state_blobs`（`2A`）**：三處連動漏洞一起根治（`FrameNavigationEntry` 綁定權威 `origin` 與 `OriginBound<SavedHistoryState>`；`CommitNavigation` 與 `CommitSameDocumentNavigation` 送前強制同源解包且不合絕不 `export_blobs_and_send`；`loaded_back`/`loaded_again` 跨源時清空並禁止改寫兄弟項目 `document` 序號）。不選 `2B`（只改 `CommitNavigation`）：會殘留二次重載與 `history.forward()` 同文件外洩。
3. **`FrameReplicationState` 與 `window.name`（`3A+`）**：`CreateLocalRoot` 不帶前站 `origin`；COOP 與 `BrowsingInstanceSwap::Security` 均在 `swap_renderer` 前清除 `window.name`（對齊 HTML `#resetBCName`）；從 `FrameReplicationState` 移除他站 `origin` 與未用 `sandbox`，同 `BrowsingInstance` proxy 保留 `name`。不選 `3A`（保留 `Security` swap 的 `window.name`）與 `3B`（proxy 留他站 `origin`）。
4. **導覽轉址 URL（`4A`）**：於 Browser 端計算 4 欄 `RedirectSummary` 取代 `NavigationLoad.redirects: Vec<RedirectHop>`，順帶修 OOPIF `no-referrer` TAO 與清 1 筆 `legacy_unbounded`。不選 `4B`（保留陣列只剝 origin）：無消費者卻仍外洩中繼 origin／時間戳與留無界陣列。
5. **`ReportCspViolation`（`5A`）**：改由 Browser 經 `ContentsEvent::CspViolation` 印 stderr 並交 `AutomationSession` 直發 `Log.entryAdded`（附每 target 有界緩衝），刪除 `RendererMsg::ReportCspViolation`。不選 `5B`（維持送進祖先 renderer）：無 DOM 消費點卻暴露跨源最終 origin 與 CSP 清單。
6. **全域遞增計數器（`6D`）**：字型檔編號、`BeginFrameArgs.sequence` 與額外查到的 7 個跨 renderer 計數器均屬極弱活動側通道且 Chrome 亦多共用，不拆分，集中記於 `docs/limitations.md` 的「隔離」節。不選 `6A`/`6B`/`6-2`：投入複雜度不划算。

## 待決定

無。

## 之後的可能

- 若未來實作不透明回應／`no-cors` 標頭與 ORB 深化（[RFC 0203 的 roadmap.md](../0203-process-boundary-roadmap/roadmap.md) 另案項目），可直接複用 `OriginBound<T>` 封裝跨源回應標頭或資源元資料。
- 若未來實作 DOM `SecurityPolicyViolationEvent`（`securitypolicyviolation`），事件只派發給規範指定的目標文件，仍不將跨源 `frame-ancestors` 標頭送往祖先 renderer。

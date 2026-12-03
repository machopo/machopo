# RFC 0135：M3 後半與 M4（OOPIF）路線圖

- 開始日期：2026-11-29
- 狀態：✅ 已完成：2026-12-03（M3 後半與完整 M4 全部達成，含可後置打磨項 W3 與 G3；軌道 D 的 E1、E2 留作獨立後續 RFC）
- 路線圖：`roadmap.md`
- 細節：`details.md`

承接 [RFC 0122](../0122-site-isolation/README.md) 的「M4 等原型量過再決定」與「M3 後半重切」，整合 [RFC 0134](../0134-oopif-prototype/README.md) 原型實測與 [RFC 0131](../0131-window-open/README.md) 實作盤點的教訓。

## 摘要

RFC 0122 規劃的 M1、M2、Fetch Metadata（RFC 0132）、iframe `sandbox`（RFC 0130）與 OOPIF 畫面原型 P（RFC 0134）皆已完成。透過 RFC 0134 的真實雙行程實測，以及在 `0131` 分支實作 `window.open` 過程暴露出的結構問題，原本 RFC 0122 把剩餘工作切為 `W`（L）與 `O1–O5`（含兩個 XL 巨石）的方式已不合適：一方面 `O2` 把底層圖形升級跟 OOPIF 業務混成 XL、卡住平行進度；另一方面 `0131` 膨脹成跨越兩萬行的單一分支，且為遷就「沒有 OOPIF」而引入多處會讓 M4 二次重構的捷徑。

這份路線圖不直接寫實作，而是重新規劃 **M3 後半與整個 M4（OOPIF）**：
- 把原本的 `W` 與 `O1–O5` 重切為 **12 張核心 RFC**（另加可獨立後置的 UI 打磨項 **`W3`**，皆控制在 S–M 至 L、不再出現 XL 巨石，詳見 `roadmap.md`）；
- 從第一張底座 RFC（`R1`）就統一對齊 Chromium／Blink 的分層（`FrameTreeNodeId` ≠ 實例 token、`Page` ≠ `LocalRootWidget`、`RenderProcessHost` 不綁死單一 `SiteInstance`），讓 `window.open` 與 OOPIF 共用同一套地基、零返工；
- 把與 process 模型無關的圖形能力（`G1` 任意矩陣、`G2` 多 `CompositorRenderPass`）獨立出來，與 `R1`/`W1` 雙軌平行推進；
- 跨網站 `window.open` 與跨網站 `<iframe>` 統一在 `S1` 共用 `RemoteFrame` / `RemoteDOMWindow`，不再先刻 top-level 特化版。

軌道 A（`G1`–`G2`）、軌道 B（`R1`、`W1`、`W2`、`W3`、`G`、`X`）與軌道 C（`F1`、`F2`、`I1`、`I2`、`S1`、`T1`、`G3`）合計 15 份子 RFC（RFC 0136–0142、0144–0151）已於 2026-11-29 至 2026-12-02 全部完成並合入 `main`，M3 後半與完整 M4（預設 site-per-process）全數達成；2026-12-01 追加的軌道 D（`E1`、`E2`，不屬於 M3/M4）留作獨立後續 RFC。

## 動機

現況（2026-11-29，`main` `5ae8e8f5`；完整盤點見 `details.md`）：

- **已完成**：M1（RFC 0123、0128、0129）、M2（RFC 0124、0127）、FM（RFC 0132）、M3 的 `sandbox`（RFC 0130）、以及 M4 前置原型 P（RFC 0134）。
- **RFC 0134 實測揭露的 4 個事實**：
  1. **核心畫面嵌合其實不難，Viz 聚合不是瓶頸**：`Layer::Surface` 進 `PropertyTrees` 後，跨站嵌合、兩層嵌套（`Browser → Parent → Child`）、捲動（主文件／`overflow: auto`／`fixed`／`sticky`）、`z-index` 交錯、透明背景與子行程 crash 隔離全數可行；`SurfaceAggregator` 2 層聚合僅增加 **+0.44 µs/frame**（4 個 OOPIF 亦僅 15.42 µs）。
  2. **原 O2 膨脹成 XL 的真正主因是底層圖形缺口**：OOPIF 無法像 `<canvas>` 一樣退回父 renderer 的 CPU raster；實測 `scale`/`rotate`/`opacity`/`filter`/`clip-path`/雙層父 `border-radius` 全數無法成層，且父子各自有 `border-radius` 時子層會直接覆蓋父圓角漏色。補齊任意矩陣（`G1`）與多 `CompositorRenderPass`（`G2`）完全不依賴 OOPIF，卻被原路線圖綁死在 `O1` 後面。
  3. **記憶體底噪迫使同站共用 process**：Windows 11 實測第 2 個 sandboxed renderer 消耗 **23.40 MiB Working Set / 25.98 MiB Private Bytes**（冷啟動中位數 5.10 ms），正式版必須建立在 `SiteInstance` 同站共用 process 與單 renderer 多 `FrameSinkId` 之上。
  4. **Resize 同步可後置、但測試多 sink 同步必須前置**：無 deadline 時動態 resize 穩定於 52.84 ms（~3 VSync）並出現 1–2 幀透明 gutter，不阻塞下游；反觀 `headless.rs` 與 `browser_view.rs` 的多 sink 假設在最小原型階段就會立刻撞上，不能拖到最後的 `O5`。
- **RFC 0131 實作盤點（`0131` 分支 `3f8ca3b6`）揭露的 4 個結構問題**：
  1. **單一分支範圍失控**：把共用 renderer 底座、同網站 `window.open`、跨網站遠端 window（原 O4）與 COOP 塞進同一條分支，尚未做完就已改動逾兩百檔、超過一萬五千行。
  2. **把 M4 的 `RemoteFrame` 切成兩套**：在還沒有 OOPIF `FrameTree` 與 `RenderFrameProxy` 模型前，先替「只有最上層 popup」硬寫特化版遠端 window，將迫使 M4 重做或背負雙軌代理。
  3. **Token 未分離引入補償狀態機**：沿用同一個 `FrameToken` 同時代表 `FrameTreeNode` 與單次 renderer 實例，為處理分頁離開再回來撞號，被迫引入 `closing_views` 與 compositor `ViewClosed` 回執；M4 的頻繁 Local ↔ Remote 切換與 A-B-A 嵌套會放大這類問題。
  4. **`Page` 與 `LocalRootWidget`、`Tab` 與 `SiteInstance` 混層**：`RenderView` 與 `EnginePage` 把分頁層（history、title、focus）和 widget 層（compositor、layout、viewport）混在同一個介面，`Hosted` 綁死 1 host 對 1 `SiteInstance`，`Route::Tab(TabId)` 不區分同分頁下的不同 local root，到 M4 會被迫拆第二次。

**目標**

1. 完成 M3 剩餘能力（多 local-root 底座、`window.open`/`opener`、COOP、`document.domain`、`crossOriginIsolated`/`SharedArrayBuffer`）與完整 M4 桌面版 site-per-process（跨站 `<iframe>` 與跨站 popup 皆在獨立 process，具備完整畫面、輸入、腳本與工具支援）。
2. 每張子 RFC 控制在 **S–M 至 L**（不再出現 XL 巨石），每張完成皆可獨立審核並安全合入 `main`（M4 過程以 `--site-per-process` 保護，不破壞預設模式）。
3. 建立可雙軌平行推進的明確邊界：圖形升級軌道（`G1` → `G2`）與 process／frame 軌道（`R1` → `W1` → `W2`）零檔案衝突，可同時推進。
4. 統一所有跨 process 核心抽象，避免 M3 做完進 M4 時二次重構。

**不在範圍內**

- GPU process、network service 拆成獨立 process（另外的路線）。
- V8 sandbox。
- Android 式部分隔離、全域 process 數軟上限與跨 `BrowsingInstance` 重用調校（列於「之後的可能」）。
- 彈出視窗開成新的作業系統視窗（popup blocker 工具列提示與手動放行 UI 另於 2026-11-30 納入 `roadmap.md` 的可選後置項 **`W3`**）。
- extension、WebUI 的隔離。

要解決的 `docs/limitations.md` 項目（由各子 RFC 完成時逐條更新或移除）：
- 「隔離」的「名稱表和屬性值的表在同一個 renderer 裡共用」（跨站 iframe 拆分後解決）。
- 「連結開新分頁」的 `window.open`、具名重用與 user activation；「跨源的 window」的 `opener`、`close()` 與跨站操作；「事件」的 `postMessage` 跨分頁／跨 process 與 `MessagePort` 跨 renderer；「儲存」的新分頁 `sessionStorage` 複製；「iframe」的跨網站 iframe 與頁面同 process、`window.name`；「其他」的 `document.domain`、`Origin-Agent-Cluster`、`crossOriginIsolated`／`SharedArrayBuffer`；「自動化」的 WebDriver `window.open`/`window.close` 與跨 process frame 切換。

## 設計概要

給使用網頁與瀏覽器的人：

- **M3 完成後**：同網站的 `window.open`、`opener`、`window.name`、具名查找、popup blocker、COOP、`Origin-Agent-Cluster`／`document.domain`、COEP／`crossOriginIsolated`／`SharedArrayBuffer` 皆照 Chrome 運作；一般網頁的 GPU 合成同時獲得任意 2D/4×4 transform 與多 pass 離屏合成能力。
- **M4 完成後**：跨網站 `<iframe>`（廣告、嵌入式影片、第三方元件）與跨網站 `window.open` 彈出視窗（如 OAuth 登入）皆跑在獨立的 sandboxed renderer process，擁有完整 CSS 畫面效果、點擊／捲動／焦點／輸入與跨 process `postMessage`/`MessagePort`；子行程當掉僅該格變為 sad frame，不影響父頁面。

給改 machopo 的人（四個貫穿全路線圖的架構不變式）：

1. **身分分離（對齊 Chromium）**：區分 **`FrameTreeNodeId`**（frame 樹節點、session history 與 DevTools target 的穩定 ID）與 **`LocalFrameToken` / `RemoteFrameToken`**（某個 renderer 單次持有的 local／remote frame 實例 ID）。每次在 renderer 建立新實例都配發全新 token，IPC `Routed<T>` 與路由表改用實例 token，天然不會新舊撞號，不需要 `closing_views`／`ViewClosed` 同步補丁。
2. **兩層拆分（對齊 Blink）**：從 `R1` 就拆開 **`Page`**（一個分頁／彈出視窗：session history、related pages、focus 歸屬、title）與 **`LocalRootWidget`**（一個 local root：自己的 `FrameWidget`、`LayerTreeHost`、`FrameSinkId`、viewport、compositor input、DevTools local-root target）。頂層分頁與 OOPIF 子 frame 都是 `LocalRootWidget`，`EnginePage` 與 `Widget` 介面各司其職，進 M4 不用拆第二次。
3. **Host 與 SiteInstance 解耦**：`RenderProcessHosts` 繼續由表擁有 host（無 `RefCell`），但單一 host 記錄的是一組活躍的 `SiteInstance`（不綁死單一 `Weak<SiteInstance>`），路由結果帶回 `(TabId, FrameTreeNodeId, LocalFrameToken)`，天然支援同一分頁橫跨多 process 與 A-B-A 同 process 多 local root。
4. **統一跨 process 代理**：跨網站 `window.open` 的 `opener`/回傳值與跨網站 `<iframe>` 的 `parent`/`top`/`frames[i]` 共用同一套 `RenderFrameProxy`、`RemoteFrame` 與 `RemoteDOMWindow`，在 `S1` 一次做好。

## 詳細設計

這份路線圖定出 6 個跨 RFC 的頂層設計選擇（各子 RFC 內部的細節在開該 RFC 草稿時再定，先記於 `roadmap.md` 的「每一份開始時要定的（先記下來）」）。以下逐項列出選項、優缺比較與 Chromium 對照，每一節最後標明選定方案（理由見「已決定的事項」）。

### 決策 1：舊 RFC 0131 的處置與 M3 底座拆分方式

| 選項 | 做法 | 優點 | 缺點 |
| --- | --- | --- | --- |
| **A（建議）** | **取代並重開拆分**：在 `rfcs/README.md` 將 RFC 0131 標記為已由本路線圖取代（舊 `0131` 分支保留作踩雷與 WPT 參考）；重開三張小 RFC：**`R1`（通用多 `LocalRootWidget`＋`RenderProcessHosts` 底座）→ `W1`（同網站 `window.open`）→ `W2`（COOP）**，跨網站遠端 window 歸回 **`S1`** | 一次打對對齊 M4 的底座，消滅兩萬行巨型分支；每張控制在 S–M 至 M–L、可獨立審核合併；直接繼承舊 `0131` 驗證過的 7 項好設計（`details.md`）與全部踩雷經驗 | 捨棄舊 `0131` 分支上的現有實作，需重新編寫 `R1`/`W1`（但因地雷已全踩過、範圍切小，重寫快且乾淨） |
| **B** | **保留舊 `0131` 分支原地裁剪**：刪掉 4a、拆出 COOP，直接合併舊 `0131` 的 Stage 1–3 | 省去重寫 Stage 1–3 的前期時間 | 留下 `RenderView`/`EnginePage` 混層、`FrameToken` 未分離、`Hosted` 1-to-1 綁定等結構債，進入 M4 的 `F1`/`F2` 時必須把 300+ 呼叫點拆第二次 |

**對照 Chromium**：Chromium 的 `WebViewImpl`/`Page` 與 `WebFrameWidgetImpl`、以及 `FrameTreeNode` 與 `LocalFrameToken` 本就是分開的；過去沒有提前拆開時，Chromium 團隊花了好幾年才把 `RenderView` 拆成 `RenderFrame` + `RenderWidget`。machopo 趁還沒合進 `main` 一次切乾淨，總成本最低。定了 **A**（已決定的事項第 1 條）。

### 決策 2：Frame 節點身分與實例 Token 是否在 `R1` 就分離

| 選項 | 做法 | 優點 | 缺點 |
| --- | --- | --- | --- |
| **A（建議）** | **在 `R1` 就分離**：`FrameTreeNodeId`（穩定節點／history／DevTools target ID）與 `LocalFrameToken`（以及 M4 的 `RemoteFrameToken`，每次在某 renderer 建立實例配發全新隨機 token）；IPC `Routed<T>` 與 `RenderProcessHosts` 路由表以 `LocalFrameToken` 索引 | 徹底根絕分頁離開再回來、或 M4 Local ↔ Remote 切換時新舊實例撞號；完全免除 `closing_views` 順序假設與 compositor `ViewClosed` 回執；A-B-A 同分頁同 process 多 local root 天然可路由 | `R1` 需明確區分「哪裡用節點 ID（history、DevTools target）、哪裡用實例 token（IPC 路由、frame 操作）」，前期多約 100–200 行型別定義 |
| **B** | **維持單一 `FrameToken` + `closing_views` + `ViewClosed`** | `R1` 型別不變、改動略少 | 進入 `F1` 後，一個節點同時在主 process 是 `RemoteFrame`、在子 process 是 `LocalFrame`，還會在同 process 切換，單一 token 無法乾淨表達 |

**對照 Chromium**：Chromium 嚴格區分 `FrameTreeNodeId`（Browser 內建、整棵樹穩定）、`devtools_frame_token`、`blink::LocalFrameToken` 與 `blink::RemoteFrameToken`（後兩者各自獨立於每次建立）。定了 **A**（已決定的事項第 2 條）。

### 決策 3：底層圖形升級（`G1` 矩陣、`G2` 多 `RenderPass`）的排程

| 選項 | 做法 | 優點 | 缺點 |
| --- | --- | --- | --- |
| **A（建議）** | **獨立脫鉤先行，與 `R1` → `W1` → `W2` 雙軌平行**：`G1`（`quad_to_target_transform`）與 `G2`（Viz 多 `CompositorRenderPass`）只動 `compositor`、`protocol::viz`、`viz`、`paint`，與 process 模型零衝突 | 立刻釋出可雙機平行的高價值工作；一般網頁的 CSS transform／opacity／filter／clip-path／雙層圓角立刻受惠；後續 `F2`（OOPIF 畫面）與 `I1`（hit test 矩陣）一動工就站在完整圖形地基上，零返工 | M4 還沒開始前就先投資 ~1.2 的圖形工作（但本身是 machopo 長期必補的合成能力） |
| **B** | **留在 `F1` 之後做**：先做只支援平移的 OOPIF（`F2`）和平移版 hit test（`I1`），最後再補矩陣與多 pass | 較早看到簡化版 OOPIF 跑起來 | `F2` 與 `I1` 都要先寫一版退化邏輯、之後再為矩陣與多 pass 重改一次，且現在無法平行消化這塊工時 |

**對照 Chromium**：Chromium 的 cc/Viz 早在 OOPIF 之前就具備完整 4×4 `quad_to_target_transform` 與多 `CompositorRenderPass` 離屏渲染；RFC 0134 實驗 6 實測證實這是 machopo 補上 OOPIF 前最大的圖形缺口。定了 **A**（已決定的事項第 3 條）。

### 決策 4：M4 開發期間的功能開關與合併策略

| 選項 | 做法 | 優點 | 缺點 |
| --- | --- | --- | --- |
| **A（建議）** | **每張 RFC 獨立合入 `main`，以 `--site-per-process` 旗標保護（預設關閉），直到 `T1` 全套驗收通過才切換預設**：`F1`、`F2`、`I1`、`I2`、`S1` 都在旗標開啟時生效、各自帶專屬自動化測試與回歸檢查 | 徹底避免長命巨型分支；每次合併都能通過既有全量測試與 CI；可在真視窗與 WPT 上逐步驗證 `--site-per-process` 成熟度 | 開發期間 `browser`/`renderer` 會有短暫的旗標分流（在 `T1` 切換預設並收斂後移除舊分支） |
| **B** | **在單一長分支做完 `F1–T1` 再一次合回 `main`** | `main` 上不會出現旗標分流 | 會造出一條超過 30,000 行的超巨分支，無法有效審核且與 `main` 持續衝突 |

**對照 Chromium**：Chromium 當年正是以 `--site-per-process` 旗標逐步把 OOPIF 合入主線、開獨立 trybot 跑測試，直到穩定才在 Chrome 67 切為桌面版預設。定了 **A**（已決定的事項第 4 條）。

### 決策 5：跨網站 `window.open` 的遠端 `opener` 歸屬

| 選項 | 做法 | 優點 | 缺點 |
| --- | --- | --- | --- |
| **A（建議）** | **統一放在 `S1` 與遠端 `<iframe>` 共用 `RemoteFrame` / `RemoteDOMWindow`**；`W1` 先做同網站 `window.open`（跨網站彈出視窗先視為無 `opener`，與 RFC 0122 原案一致） | 只維護一套跨 process window 代理、一套跨 process `postMessage` 與 `location` 路由；讓 `W1` 保持在 M 規模快速合入 | 跨網站 OAuth 彈出視窗須等到 `S1` 才完整支援 |
| **B** | **在 `W1` 後先單獨開一張「僅 top-level 遠端 window」RFC** | 較早支援跨網站 OAuth 彈出視窗 | 必須在 `F1` 之前先引入部分 `RenderFrameProxy` 機制，容易與後續 subframe proxy 設計產生落差 |

**對照 Chromium**：Chromium 裡跨站彈出視窗的 `opener` 與跨站 `<iframe>` 都是同一個 `RenderFrameProxy` / `blink::RemoteFrame` 類別。定了 **A**（已決定的事項第 5 條）。

### 決策 6：Resize 視覺同步（`G3`）與 Process 重用策略的邊界

| 選項 | 做法 | 優點 | 缺點 |
| --- | --- | --- | --- |
| **A（建議）** | **`G3`（`SurfaceRange` + 4 幀 deadline + gutter + `ParentLocalSurfaceIdAllocator`）獨立後置、不阻塞 `T1`**；**Process 共用**在 `R1`/`F1` 採「同 `BrowsingInstance` + 同 `SiteInfo` 共用一個 `RenderProcessHost`」，跨 `BrowsingInstance` 的軟上限重用留待實測記憶體壓力後再加 | 關鍵路徑最短（RFC 0134 實驗 5 確認無 deadline 仍穩定收斂於 ~53 ms）；同 `BrowsingInstance` 內同站 iframe 立即共用 process（直接抑制實驗 8 實測的 23–26 MiB/process 成長），同時不引入過早的 process 上限複雜度 | 切為預設後、做完 `G3` 之前，動態拖拉縮放跨站 iframe 會有 1–2 幀透明 gutter；開啟大量獨立分頁去同網站時各自有獨立 process |
| **B** | **把 `G3` 綁進 `F2`、把全域 process 上限綁進 `R1`** | 上線首日就有無閃爍 resize 與記憶體封頂 | `F2` 與 `R1` 雙雙膨脹，且在還沒跑真實多 iframe 網站前調校 process 上限容易過度設計 |

**對照 Chromium**：Chromium 的 `SurfaceDependencyTracker` deadline 與 process-limit 重用皆為獨立模組，與 OOPIF 基本正確性正交。定了 **A**（已決定的事項第 6 條）。

### 測試

- **每張子 RFC 的底線**：新行為必有單元／整合測試與 mutation test；`browser`/`viz`/`net`/`protocol::viz` 持續維持 no-panic 與 numeric lint；改動跨 process 路由或 `unsafe` 時同步更新對應測試與審查。
- **雙軌開關保護（`F1` 起）**：
  - 預設模式（未開 `--site-per-process`）：既有全量 `cargo test --workspace`、WPT、reftest、scenarios 零退步。
  - `--site-per-process` 模式：從 `F2` 起就具備真實多行程像素測試（沿用 RFC 0134 驗證過的 8 類實驗矩陣，並把實驗 6 的 7 類 CSS 效果從「預期失敗」改為「像素完全正確」）；`I1`/`I2` 補齊跨 process 點擊／捲動／焦點／鍵盤情境測試；`S1` 跑通跨源 window／iframe `postMessage`/`MessagePort`/OAuth WPT；`T1` 切預設前跑全量 WPT + scenarios + wdspec。

### 分階段

本路線圖本身分兩步：
0. 起草本路線圖並拍板上述 6 項決策（2026-11-29，已決定的事項第 1 至 6 條）。
1. 更新「已決定的事項」、`rfcs/README.md` 與舊 RFC 0131 的否決狀態（2026-11-29），並依 `roadmap.md` 完成軌道 A、B、C 全部 15 份子 RFC（RFC 0136–0142、0144–0151，2026-11-29 至 2026-12-02），於 2026-12-03 將本路線圖標記完成；軌道 D（`E1`、`E2`）留作獨立後續 RFC。

## 缺點

- **重做 `R1`/`W1` 的短期成本**：依決策 1（A）放棄舊 `0131` 分支上已寫好的實作（但設計教訓、WPT 清單與測試案例全部保留供重用）。
- **RFC 數量變多（12 張）**：比原本的 6 張多一倍，文件與分支切換次數增加；但換來每張可獨立審核、零 XL 巨石、且雙機零衝突平行推進。
- **開發期間存在 `--site-per-process` 雙軌代碼**：在 `F1` 到 `T1` 之間須同時守住預設與旗標兩條路徑，直到 `T1` 收斂。

## 理由和其他做法

- 原本 RFC 0122 的 `O1–O5` 切法是在沒有原型數據與多視窗實作經驗前估出來的，經 RFC 0134 與 `0131` 驗證後已明確不適用；直接沿用舊切法會造成兩個 XL 巨石與二次重構。
- 不開新路線圖而直接零散開 RFC，則跨 RFC 的 4 個核心不變式（token 分離、`Page`/`LocalRootWidget` 分層、圖形前置與 hit test 共用矩陣、`--site-per-process` 旗標策略）缺乏單一共同基準，跨裝置平行開發極易走岔。
- 各項細部替代方案已列於上面 6 個決策表。

## 先例

- **Chromium**：Site Isolation（`--site-per-process` 漸進上線）、`FrameTreeNode` / `LocalFrameToken` / `RemoteFrameToken` 分離、`blink::Page` 與 `WebFrameWidgetImpl` 分層、統一的 `RenderFrameProxy` / `RemoteFrame`、cc/Viz 4×4 `quad_to_target_transform` 與多 `CompositorRenderPass`、`HitTestRegionList`、`FrameSinkHierarchy` + `embed_token`、`SurfaceDependencyTracker`。
- **machopo 內部**：[RFC 0122](../0122-site-isolation/README.md)（M1/M2 路線圖模式）、[RFC 0088](../0088-new-dom/README.md) 與 [RFC 0134](../0134-oopif-prototype/README.md)（先以不合併原型量測再定正式架構）。

## 已決定的事項

1. **取代舊 RFC 0131，改拆為 `R1` → `W1` → `W2` 三張小 RFC，跨站遠端 window 歸回 `S1`（決策 1：A）**（2026-11-29，使用者決定）：在 `rfcs/README.md` 與 `rfcs/0131-window-open/README.md` 將 RFC 0131 標記為 `❌ 否決`（由本路線圖取代），保留 `0131` 分支（`3f8ca3b6`）作踩雷與 WPT 參考；重開 `R1`（通用多 `LocalRootWidget`＋共用 `RenderProcessHosts` 底座）、`W1`（同網站 `window.open`）與 `W2`（COOP），跨網站遠端 window 歸入 `S1`。理由：一次對齊 M4 的底座並消滅兩萬行巨型分支，直接繼承 `0131` 驗證過的 7 項好設計（`details.md`）。不選保留舊 `0131` 分支原地裁剪（B：把 `RenderView`/`EnginePage` 混層、`FrameToken` 未分離、`Hosted` 1-to-1 綁定帶進 `main`，到 `F1`/`F2` 被迫二次重構）。
2. **從 `R1` 起分離 `FrameTreeNodeId` 與實例 token（`LocalFrameToken` / `RemoteFrameToken`）（決策 2：A）**（2026-11-29，使用者決定）：`FrameTreeNodeId` 作為 frame 樹節點、session history 與 DevTools target 的穩定 ID；每次在 renderer 建立實例配發全新的 `LocalFrameToken`（M4 另配 `RemoteFrameToken`），IPC `Routed<T>` 與 `RenderProcessHosts` 路由表皆以實例 token 索引。理由：根絕分頁往返與 M4 Local ↔ Remote 切換的新舊實例撞號，免除 `closing_views` 與 compositor `ViewClosed` 回執，並天然支援 A-B-A 同分頁同 process 多 local root。不選沿用單一 `FrameToken` 加補償狀態機（B：進入 `F1` 後無法乾淨表達同一節點跨 process 的 Local/Remote 實例）。
3. **底層圖形升級 `G1`（矩陣）→ `G2`（多 `CompositorRenderPass`）脫鉤先行，與 `R1` → `W1` → `W2` 雙軌平行（決策 3：A）**（2026-11-29，使用者決定）：`G1` 與 `G2` 只動 `compositor`、`protocol::viz`、`viz`、`paint`，立即與軌道 B 雙軌平行推進。理由：零檔案衝突可立刻平行消化工時；一般網頁的 CSS transform／opacity／filter／clip-path／雙層圓角先受惠；後續 `F2` 與 `I1` 直接站在完整圖形地基上無須寫退化版再重改。不選留在 `F1` 之後做（B：`F2` 與 `I1` 皆須兩階段返工，且浪費平行時間窗）。
4. **M4 每張子 RFC 獨立合入 `main`，以 `--site-per-process` 保護（預設關閉），至 `T1` 通過全套驗收再切換預設（決策 4：A）**（2026-11-29，使用者決定）：`F1`、`F2`、`I1`、`I2`、`S1` 皆以 `--site-per-process` 保護並各自帶完整自動化測試單獨合入 `main`，`T1` 跑通全量 WPT／scenarios／wdspec 後切換預設並清理舊的同 process 跨站 iframe 分支。理由：避免超巨長命分支，維持 `main` 隨時可驗證與 CI 穩定，對齊 Chromium 漸進上線方式（以及本專案先前的 `--next-dom` 遷移經驗）。不選在單一長分支做完 `F1–T1` 再一次合回（B：分支膨脹失控、難以審核且長期與 `main` 衝突）。
5. **跨網站 `window.open` 的遠端 `opener` 統一於 `S1`，與跨網站 `<iframe>` 共用 `RemoteFrame` / `RemoteDOMWindow`（決策 5：A）**（2026-11-29，使用者決定）：`W1` 專注同網站 `window.open`（跨網站彈出視窗先視為無 `opener`），跨網站遠端 `opener`/回傳值、跨 process `postMessage` 與 `MessagePort` 一併在 `S1` 透過統一的 `RenderFrameProxy` / `RemoteFrame` / `RemoteDOMWindow` 實作。理由：與 Chromium 一致，只維護一套跨 process window 代理並讓 `W1` 保持在 M 規模快速合入。不選在 `W1` 後先開「僅 top-level 遠端 window」RFC（B：在 `F1` 之前搶跑部分 proxy 容易與 subframe proxy 設計產生落差）。
6. **`G3`（Resize 視覺同步）獨立後置、不阻塞 `T1`；Process 共用先採「同 `BrowsingInstance` + 同 `SiteInfo` 共用一個 `RenderProcessHost`」（決策 6：A）**（2026-11-29，使用者決定）：`G3`（`SurfaceRange` + 4 幀 deadline + gutter + `ParentLocalSurfaceIdAllocator`）列為獨立增強項，不擋 `T1` 切換預設；`R1`/`F1` 在同一 `BrowsingInstance` 下同站共用 process，跨 `BrowsingInstance` 的全域 process 數軟上限重用留待 M4 上線實測記憶體壓力後再調校。理由：縮短關鍵路徑（RFC 0134 實驗 5 確認無 deadline 仍穩定收斂於 ~53 ms），同時立刻解決同頁多同站 iframe 的 ~23–26 MiB/process 成長，避免過早設計全域上限。不選把 `G3` 綁進 `F2`、把全域 process 上限綁進 `R1`（B：拖大核心 RFC 且過早最佳化）。

## 待決定

沒有（已決定的事項第 1 至 6 條）。各子 RFC 開始前才要定的實作細節已整理於 `roadmap.md` 的「每一份開始時要定的（先記下來）」。

## 之後的可能

- **全域 process 數軟上限與跨 `BrowsingInstance` 同站 process 重用**（對照 Chromium 的 `kMaxRendererProcessCount` 與 OOPIF process reuse 策略）：等 M4 上線並在真實多 iframe 網站量測總記憶體後再定。
- **獨立隔離 sandboxed opaque iframe**：對照 Chromium 127+ 將無 `allow-same-origin` 的 sandbox iframe 放進專屬 opaque process，與其 precursor origin 隔離。
- **GPU process 與 Network service 獨立 process**：徹底移除 `docs/limitations.md` 中「Viz／GPU 仍在 Browser process」的剩餘攻擊面。
- **彈出視窗獨立 OS 視窗**與 `features` 視窗幾何尺寸支援（popup blocker 工具列提示 UI 已於 2026-11-30 升格納入 `roadmap.md` 的 **`W3`**）。

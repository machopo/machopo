# RFC 0135 的細節：現況盤點、教訓抽出與平行衝突分析

這份是 `README.md` 與 `roadmap.md` 的技術補充，集中記錄：(1) 2026-11-29 `main` 的現況；(2) 從舊 `0131` 分支抽出的「保留 vs 根治」清單；(3) RFC 0134 原型數據如何對應到新路線圖；(4) Chromium 關鍵類別與 machopo 模組落點對照；(5) 雙機平行開發的 crate／檔案衝突矩陣。

## 1. 現況盤點（2026-11-29，`main` `5ae8e8f5`）

對照 [RFC 0122](../0122-site-isolation/roadmap.md) 的原始清單，目前 `main` 已經完成：

| 項目 | RFC | 狀態 | 關鍵資產 |
| --- | --- | --- | --- |
| M1（防禦、ORB/CORP、`frame-ancestors`/`XFO`） | 0123、0128、0129 | 完成 | `browser`/`viz`/`net`/`protocol::viz` no-panic lint、GPU 記憶體預算、ORB/CORP、`AncestorThrottle` |
| M2（跨站換 process、最上層網站 `ProcessLock`） | 0124、0127 | 完成 | `SiteInfo`、`SiteInfo::of_document`、`site_info::admits`/`allows`、換 process 與 paint holding |
| Fetch Metadata | 0132 | 完成 | `Sec-Fetch-*`、transient user activation 傳遞 |
| M3：`sandbox` | 0130 | 完成 | `FrameTree` 繼承與持久化 `SandboxFlags`、opaque origin、`allow-popups`/`allow-top-navigation` |
| M4 前置原型 P | 0134 | 完成（程式封存於 `0134` 分支） | 真實多行程 8 項實驗實測數據、G1–G6 結構缺口驗證 |

尚未進 `main` 的部分：M3 的 `window.open`/COOP/`document.domain`/COI，以及整個 M4（OOPIF）。

## 2. 從 `0131` 分支（`3f8ca3b6`）抽出的「保留 vs 根治」清單

舊 `0131` 分支實作到了第 4a 段（跨 252 檔、逾一萬五千行）並踩過大量實戰地雷。走新路線圖重開 `R1` → `W1` → `W2` 時，**不該重蹈覆轍，也不該把已驗證的好設計丟掉**：

### 應直接繼承的 7 項好設計（進入 `R1` 與 `W1`）

1. **`RenderProcessHosts` 表擁有 host + `Rc<SiteInstance>` 憑證（無 `RefCell`）**：由編譯器靜態守住可變借用，避免 Chromium `Cleanup()` 類型的重入 panic。
2. **單一 compositor thread 多 `ProxyImpl` + 共用 `RasterPool`**：線程數與 raster worker 池不隨分頁或 OOPIF 數量線性膨脹，對齊 Chromium 的 `RenderThreadImpl::InitializeCompositorThread` 與 `CategorizedWorkerPool`。
3. **`protocol::viz::ToSink` + IO thread `ViewSinks` 白名單檢查**：讓同一個 renderer process 的多個 local root 各自向 Browser 綁定的 `FrameSinkId` 送 frame，且晚到的 `DestroySharedImage` 送回舊 sink 時由 Viz 安全忽略、不誤殺新 view 同號 mailbox。
4. **每個 local root 獨立的 V8 inspector `context_group`**：對齊 Blink `MainThreadDebugger::ContextGroupId(LocalFrame*)`，避免同 process 內分頁／OOPIF 的 console、breakpoint 與 realm 互相干擾。
5. **`ThreadShared`（`Cell<Option<…>>`）共用 style `LocalToken` 與 `TextContext`**：同一條 main thread 上多個分頁與 OOPIF 共用字型與 shaping 快取，避免重複載入字型，且不依賴 `RefCell`。
6. **由 Browser 在 commit 前判定 `ScriptEngineKind`（JS vs wasm）並納入 renderer 身分**：避免共用 renderer 後 `replace_engine` 摧毀同 process 內其他分頁／frame 的 DOM；prescan 放在 `protocol` 並開 no-panic lint。
7. **同步 `CreateNewWindow` + 初始 `about:blank` 專屬 loader（進入 `W1`）**：防止 `window.open` 回傳的初始空白頁因缺 loader 而在 `fetch()` / `document.cookie` 觸發 bad message，同時對齊 Chrome 的第一方 cookie 行為。

### 必須在 `R1` 直接根治的 4 個結構問題

| 舊 `0131` 的做法 | 為什麼會卡住 M4 | 新路線圖 `R1` 的根治做法 |
| --- | --- | --- |
| 單一 `FrameToken` 身兼 `FrameTreeNode` 與單次 renderer 實例，用 `closing_views` + compositor `ViewClosed` 猜測先後順序 | M4 同一節點會在同 process 反覆 Local ↔ Remote 切換，且有 A-B-A 嵌套，重用 token 的狀態機極易出錯 | 分離 **`FrameTreeNodeId`**（穩定節點／DevTools／history）與 **`LocalFrameToken` / `RemoteFrameToken`**（每次建立實例配新 token），路由改查實例 token，徹底移除 `closing_views`／`ViewClosed` |
| `RenderView` 與 `EnginePage` 把 `Page` 層（title、history、focus、related）與 widget 層（compositor、viewport、input、layout）混在一起 | OOPIF 子 frame **不是新分頁（`Page`）**，但必須有獨立的 widget、compositor、`FrameSinkId` 與 layout；混層會導致進 M4 時重改數百處呼叫點 | 從 `R1` 拆清 **`Page`** 與 **`LocalRootWidget`** 兩層（頂層分頁有 1 個 `Page` + 1 個頂層 `LocalRootWidget`；未來 OOPIF 掛在既有 `Page` 概念下建立 subframe `LocalRootWidget`） |
| `Hosted::user: Weak<SiteInstance>` 綁死 1 host 對 1 `SiteInstance`，且 `Route::Tab(TabId)` 只回傳分頁編號 | 同一分頁橫跨多 process，且 A-B-A 嵌套時同一分頁在同一 process 會有兩個 local root；`Route::Tab` 分不出是哪個 local root | `Hosted` 持有活躍 `SiteInstance` 集合與 `LocalFrameToken → (TabId, FrameTreeNodeId)` 映射，路由結果精準指向實例與節點 |
| 把跨網站 `window.open` 的遠端 window（第 4 段 4a–4d）獨立於 OOPIF 先塞進 `0131` | 在沒有 `RenderFrameProxy`／`RemoteFrame` 樹前先寫 top-level 特化代理，迫使 M4 的 `O4` 重做或維護兩套跨 process proxy | `W1` 只做同網站 `window.open`；跨網站 `opener` 與跨網站 `<iframe>` 統一在 **`S1`** 共用一套 `RemoteFrame` / `RemoteDOMWindow` |

## 3. RFC 0134 原型實測缺口對應到新路線圖

對應 [RFC 0134 details.md](../0134-oopif-prototype/details.md) 盤點的 G1–G6 與 8 項實驗結果：

| 原型缺口／實測結論 | 關鍵實測證據 | 新路線圖落點 |
| --- | --- | --- |
| G1：嵌入授權與防偽造 | `ChannelHost` IO thread 擋下未授權 primary／fallback `FrameSinkId`；尚缺 128-bit `embed_token` 與階層表 | **`F2`**（補 `embed_token` 與 `FrameSinkHierarchy`） |
| G2：`Layer::Surface` 入 `PropertyTrees` | 實驗 1–3 驗證基本嵌合、兩層嵌套、4 類捲動、單層圓角與 `z-index` 交錯全通；`SurfaceAggregator` 2 層僅 +0.44 µs | **`F2`**（以原型驗證過的管線正式化） |
| G3：非平移 CSS `transform` 無法退回 | 實驗 6 實測 `scale(1.5)`、`rotate(15deg)` 皆觸發 `!can_be_layer` 被丟棄 | **`G1`**（立刻獨立先行，並供 **`I1`** 共用矩陣） |
| G4：單 `CompositorRenderPass` 限制 | 實驗 6 實測 `opacity`、`filter`、`clip-path`、雙層父圓角皆無法成層；父圓角 35px + 子捲動圓角 4px 實測漏色 | **`G2`**（緊接 `G1`，立刻與軌道 B 平行） |
| G5：無 `SurfaceRange` / deadline | 實驗 5 實測動態 resize 中位數 52.84 ms（~3 VSync），放大後 4.91 ms 必出現 1–2 幀透明 gutter | **`G3`**（獨立後置打磨，不阻塞 `T1`） |
| G6：子 frame 透明背景、離屏節流與多 sink 測試同步 | 實驗 4 驗證 `SetSubframeMode` 透明根層；實驗 8 踩到 `headless.rs` 3 類多 sink 同步問題 | **`F2`**（全部納入 `F2`，不留到最後的 `T1`） |
| 第 2 個 process 記憶體底噪 | 實驗 8 實測 23.40 MiB WS / 25.98 MiB Private（冷啟動中位數 5.10 ms） | **`R1` + `F1`**（同 `BrowsingInstance` + 同 `SiteInfo` 共用 process） |
| 父 `load` 與子 `ProcessLock` 耦合 | 原型確認子 process loader 須查 `frame_site`，且父 `load` 需等遠端子 frame | **`F1`**（`frame_site` 鎖）與 **`S1`**（跨 process `load` 接力） |

## 4. Chromium 關鍵類別與 machopo 模組對照

以下統一本路線圖各子 RFC 的命名與分層（對應各 crate 的現有模組）：

| Chromium / Blink 類別 | 職責 | machopo 目標落點 | 引入階段 |
| --- | --- | --- | --- |
| `content::BrowsingInstance`、`SiteInstance` | browsing context group 與同站 process 歸屬 | `crates/browser/src/`（新增 `site_instance` 模組） | `R1` |
| `RenderProcessHostImpl::GetAllHosts` | 集中擁有 `RenderProcessHost` 與路由 | `crates/browser/src/`（`RenderProcessHosts`） | `R1` |
| `FrameTreeNodeId` vs `LocalFrameToken` / `RemoteFrameToken` | 區分穩定樹節點身分與單次 renderer 實例身分 | `crates/protocol/src/lib.rs`、`crates/browser/src/frame_tree.rs` | `R1`（`Local`）、`F1`（`Remote`） |
| `blink::Page` vs `WebFrameWidgetImpl` | 區分分頁層狀態與 local root widget／compositor 層 | `crates/renderer/src/`、`crates/dom_api/src/`、`crates/dom_js/src/` | `R1` |
| `SharedQuadState::quad_to_target_transform` | 任意 2D/4×4 合成矩陣 | `crates/gfx/`、`crates/protocol/src/viz.rs`、`crates/compositor/`、`crates/viz/` | `G1` |
| `cc::EffectTree` + `viz::CompositorRenderPassDrawQuad` | 離屏渲染與 group opacity／filter／blend／mask／多層圓角 | `crates/compositor/`、`crates/protocol/src/viz.rs`、`crates/viz/` | `G2` |
| `content::RenderFrameProxyHost` / `blink::RemoteFrame` | 跨 process 代理 frame（同步 name、origin、sandbox） | `crates/browser/src/frame_tree.rs`、`crates/renderer/`、`crates/dom_js/` | `F1`（結構）、`S1`（JS proxy） |
| `CrossProcessFrameConnector` / `RemoteFrameView` | 父子幾何、`viewport_intersection`、`embed_token`、`Layer::Surface` | `crates/browser/src/web_contents.rs`、`crates/paint/`、`crates/renderer/` | `F2` |
| `viz::HitTestAggregator` / `HitTestQuery` | 跨 process 座標變換與 hit test | `crates/viz/`、`crates/compositor/`、`crates/browser/` | `I1` |
| `blink::RemoteDOMWindow` / `RemoteWindowProxy` | 跨源／跨 process window 操作（`postMessage`、`location`、`opener`） | `crates/dom_api/`、`crates/dom_js/`、`crates/browser/` | `S1` |
| `viz::SurfaceDependencyTracker` / `SurfaceRange` | resize 同步 deadline 與舊版 fallback | `crates/viz/src/surface_aggregator.rs`、`crates/protocol/src/viz.rs` | `G3` |

## 5. 雙機平行開發衝突矩陣

為避免多裝置同時開發時出現大型 merge conflict，下表標出主要改動 crate 與可安全平行的配對：

| 平行配對 | 軌道 1 主要改動 crate | 軌道 2 主要改動 crate | 潛在交集與協調點 |
| --- | --- | --- | --- |
| **`G1` / `G2` ∥ `R1` / `W1` / `W2`** | `gfx`、`protocol::viz`、`compositor`（trees/quads）、`viz`、`paint` | `protocol::renderer`、`bindings`、`dom`、`dom_api`、`dom_js`、`renderer`（thread/view）、`browser`、`shell` | 交集極小：僅 `crates/compositor/src/proxy_main.rs`（`R1` 改多 `ProxyImpl`、`G1`/`G2` 改 `LayerTreeHostImpl`/`PropertyTrees`）與 `crates/protocol/src/viz.rs`（`R1` 加 `ToSink`、`G1`/`G2` 加 quad 欄位），幾乎零衝突 |
| **`G`（`document.domain`）∥ `G1` / `G2` / `W2`** | `dom_api`、`dom_js`、`bindings`、`browser` | `compositor`/`viz`/`paint` 或 `net`/`browser` | 與 `G1`/`G2` 零交集；與 `R1` 同動 `dom_js`/`bindings`，建議排在 `R1` 合併之後 |
| **`S1`（跨 process script）∥ `F2` / `I1` / `I2`** | `dom_api`、`dom_js`（`RemoteDOMWindow`/`MessagePort`）、`browser`（訊息轉發） | `paint`、`compositor`、`viz`、`shell`（畫面／hit test／focus） | 僅在 `protocol/src/renderer.rs` 與 `browser/src/web_contents.rs` 各自新增不同訊息變體，容易合併 |
| **`G3`（resize deadline）∥ `I1` / `I2` / `S1` / `T1`** | `viz/src/surface_aggregator.rs`、`protocol/src/viz.rs` | input／script／DevTools | 幾乎零交集，可隨時穿插 |

## 參考資料

- [RFC 0122：site isolation 的路線圖](../0122-site-isolation/README.md) 與 [roadmap.md](../0122-site-isolation/roadmap.md)
- [RFC 0131：`window.open` 和 `opener`](../0131-window-open/README.md)（含 `0131` 分支實作教訓）
- [RFC 0134：OOPIF 畫面嵌合原型](../0134-oopif-prototype/README.md) 與 [details.md](../0134-oopif-prototype/details.md)
- Chromium：[Process Model and Site Isolation](https://chromium.googlesource.com/chromium/src/+/main/docs/process_model_and_site_isolation.md)、`content/browser/renderer_host/render_frame_host_manager.cc`、`components/viz/service/hit_test/hit_test_aggregator.cc`、`third_party/blink/renderer/core/frame/remote_frame.cc`

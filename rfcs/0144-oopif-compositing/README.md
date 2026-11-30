# RFC 0144：OOPIF 正式畫面嵌合與測試多 sink 底座

- 開始日期：2026-11-30
- 狀態：🚧 已排程：2026-11-30（第 1 段已完成，第 2 段待開始；決策 6 待第 3 段開始前對齊 RFC 0143 合併後實碼再定）
- 細節：`details.md`
- 進度與驗收：`progress.md`

[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖的 **`F2`**（接續已完成的 `G1` [RFC 0137](../0137-layer-transforms/README.md)、`G2` [RFC 0138](../0138-render-surfaces/README.md) 與 `F1` [RFC 0142](../0142-oopif-frame-tree/README.md)，以 `--site-per-process` 旗標保護、預設關閉）。

## 摘要

`F1` 已在 `--site-per-process` 下將跨網站 `<iframe>` 拆至獨立的 renderer 行程並建立 `RemoteFrame` 骨架，但父頁面目前尚無法把跨行程子 frame 的 Viz surface 嵌進畫面，崩潰的子 frame 也只留空白框。本份完成 OOPIF 的正式跨行程畫面合成管線：在 `LocalSurfaceId` 加入 128-bit `EmbedToken` 並建立 Browser IO thread／Viz 雙層 `FrameSinkHierarchy` 嵌入授權（全 embedder 統一，含 `BrowserView`）；在 `paint` 與 `compositor` 收斂為單一 `Layer::Surface(SurfaceLayer)` 參與 `PropertyTrees` 與 paint order（同步將 `BrowserView` 遷入並刪除 `surface_layers`／`over_surfaces` 特例），直接承接 `G1`/`G2` 的任意 2D 矩陣與多 `CompositorRenderPass` 能力；打通父端幾何／`viewport_intersection` 回報、子端透明根層、tile 裁切與離屏 `BeginFrame` 節流、以及父端 sad frame 繪製（跨行程子 frame 照 Chromium 不留跨站舊畫面 fallback）；最後於第 3 段對齊合併後的 [RFC 0143](../0143-finish-load-without-frame/README.md) 決定並補齊 `headless` 與截圖的多 sink 同步。

## 動機

現況盤點（2026-11-30，`main` `6edff107`；逐檔盤點與原型對照見 `details.md`）：

- **好消息（`G1`、`G2`、`R1`、`F1` 已把最難的地基鋪好）**：
  - `paint::layerize` 的 `can_be_layer` 已不再因非平移 transform、`opacity`、`filter`、`clip-path` 或雙層圓角退回 CPU raster；`viz::SurfaceAggregator` 與 `WgpuRenderer` 已支援多 `CompositorRenderPass`、`quad_to_target_transform` 與 `merges()`／`surface_pass`（直接解決 RFC 0134 原型實驗 6 的所有 CSS 效果與父子雙層圓角漏像素問題）。
  - `F1` 已建立每個跨站子 frame 獨立的 `LocalRootWidget`、`FrameSinkId`、`is_main_frame: false`、父端 `RemoteFrame` 表與 `ChildFrameCrashed` 通知。
- **`F2` 仍缺的 6 個關鍵環節**：
  1. **嵌入安全檢查尚未放行授權的 `Material::Surface`**：`crates/browser/src/render_process_host.rs` 的 `check_frame_sink` 仍寫死呼叫 `to_sink.msg.check(false)`，任何 renderer 送出 `Material::Surface` 都會被當作壞訊息終結；`protocol::viz::LocalSurfaceId` 沒有 128-bit `embed_token`，`VizMsg` 與 `viz::Display` 也沒有 `FrameSinkHierarchy` 授權表（且 in-process 模式不經過 `ChannelHost`，Viz 端也需守住）。
  2. **`SurfaceLayer` 尚未進入 `compositor::Layer` 與 `PropertyTrees`**：目前的 `SurfaceLayer` 獨立於 `enum Layer` 之外（僅給 `BrowserView` 嵌分頁用），不參與捲動與 paint order；`paint` 端尚未把 remote `<iframe>` 當作 `replaced`（缺 `NodeRole::InnerClip` 圓角裁切）、尚未產出 `DisplayItemKind::RemoteFrame`、也未將其納入 `handed_effects`；此外 `SurfaceAggregator` 在 `quad.rect` 被父端 `in_layer` 裁切左／上緣時會偏移子 surface 原點，且 `surface_pass` 快取鍵未區分不同嵌入尺寸。
  3. **子 local root 仍使用預設幾何且固定不透明白底**：`WebContents::prepare_subframe_commit` 建立跨行程子 local root 時寫死 `VisualProperties::default()`（800×600 @ 1.0x），`WebContents::resize` 只推送主行程；renderer 端有三處將根層寫死為 `contents_opaque: true` 配 `Color::WHITE`（會蓋掉透明跨站 `<iframe>` 應透出的父背景）；且無 `viewport_intersection` 裁切 tile 或離屏節流，超高或畫面外的跨站 `<iframe>` 會浪費 tile 與空轉 `BeginFrame`。
  4. **跨行程子 frame 尚無 paint holding fallback**：`WebContents::first_frame(sink)` 目前只認主 frame 的 `FrameSinkId`，子 frame 跨行程切換（`Remote → Remote`）時舊 sink 立刻被作廢，容易閃白／閃透明。
  5. **子行程崩潰尚未畫出 Sad Frame**：`F1` 已送出 `ChildFrameCrashed` 並觸發父端重繪，但 `paint` 端尚未依 `crashed` 狀態繪製局部 sad frame。
  6. **`headless.rs` 與 `request_visual_state` 尚未支援多 Sink**：`crates/shell/src/headless.rs` 收到非 root 的 `RegisterFrameSinkId` 時未呼叫 `display.add_frame_sink(sink)`（導致所有 OOPIF frame 與 shared image 直接被丟棄），且截圖／讀回只等主 local root 的 visual state，無法穩定取得嵌入子頁的像素。

**目標**

1. 在 `--site-per-process` 開啟時，跨網站 `<iframe>`（含兩層嵌套 `A → B → C` 與同站重入 `A → B → A`）能在 headless 與視窗模式完整顯示像素，並正確支援捲動（主文件、`overflow: auto`、`sticky`、`fixed`）、`z-index` 交錯混合、透明背景、以及 `G1`/`G2` 的縮放、旋轉、`opacity`、`filter`、`clip-path` 與父子雙層圓角。
2. 建立完整嵌入安全邊界：128-bit `EmbedToken` + `FrameSinkHierarchy` 於 Browser IO thread 與 Viz 雙層驗證，被攻破的父 renderer 企圖嵌入未授權 `FrameSinkId` 或偽造 `EmbedToken` 時一律攔截並終結。
3. 完成父→子幾何同步、`viewport_intersection` tile 裁切與離屏節流、以及子行程崩潰局部 sad frame 繪製；主頁與子 frame 的 paint holding / fallback 邊界對齊 Chromium。
4. 第 3 段在 [RFC 0143](../0143-finish-load-without-frame/README.md) 合併後補齊 `headless` 與截圖的多 sink 註冊與同步，使像素測試穩定通過。
5. `--site-per-process` 預設仍維持關閉，預設模式零回歸。

**不在範圍內**

- **跨行程 hit test、滑鼠／滾輪分派、捲動鏈結、游標、focus 與鍵盤輸入**：屬於後續 `I1` 與 `I2`。
- **跨行程 script、`RemoteDOMWindow`、`postMessage`、`MessagePort`、跨行程 `load` / `<iframe onload>` 接力**：屬於平行軌道 `S1`。
- **Resize 同步多版本 `SurfaceRange`、4 幀 `SurfaceDependencyTracker` deadline 與 `ParentLocalSurfaceIdAllocator`**：依 RFC 0135 決策 6 與本份決策 3 延後至 `G3`（不阻塞 `F2` / `I1` / `S1` / `T1`；`G3` 實作時將 `ParentLocalSurfaceIdAllocator` 下放父端）。
- **DevTools 多 target、WebDriver 切 frame 與將 `--site-per-process` 切換為預設**：屬於收官 `T1`。

要解決的 `docs/limitations.md` 項目：本份處於 `--site-per-process` 旗標保護下（尚未成為預設），不移除預設模式的已知限制；完成後更新 `docs/architecture.md` 的合成／多 sink 與嵌入授權說明，以及受影響 crate 的 `README.md`，若有僅靠審查的項目補入 `docs/test-gaps.md`。

## 設計概要

給開發者與測試者（開啟 `--site-per-process` 時）：

- 頁面中的跨網站 `<iframe src="https://b.test/">` 會在獨立的 sandboxed renderer 行程排版與 raster，父頁透過 Viz `Material::Surface` 將子頁像素精準嵌進 `<iframe>` 的 content box（含 `border`／`padding`、透明背景穿透、捲動與 `z-index` 交錯、以及 CSS transform／opacity／filter／clip-path／雙層圓角）。
- 捲出視口外（或隱藏）的跨網站 `<iframe>` 會自動停止 `BeginFrame` 節流，超高 `<iframe>` 僅 raster 可見交集附近區域，滾入視口時自動恢復繪製。
- 子行程崩潰時，該 `<iframe>` 格在父頁面內原地改畫灰底與哭臉圖示（sad frame），不影響父頁面與其他分頁，重新導覽或重整後恢復。
- 被攻破的父 renderer 若企圖在 `CompositorFrame` 裡填入未授權的子 `FrameSinkId` 或錯誤的 128-bit `EmbedToken`，Browser IO thread 會當場以 `BadMessage` 終結該行程，Viz 端也會拒絕聚合。
- `headless` 與截圖 API（`Page.captureScreenshot`、`Machopo.captureWindow`）能自動等待所有活著的 local root 完成視覺同步後再讀回完整合成畫面。

給改程式碼的人（主要改動邊界）：

- **`protocol::viz` & `viz`**：`EmbedToken` 進 `LocalSurfaceId`、`VizMsg::{Register,Unregister}FrameSinkHierarchy`、`Display` 維護 hierarchy 表、`SurfaceAggregator` 對所有 embedder 統一驗證 hierarchy + `embed_token` 並修補 `quad.rect` 原點與快取鍵。
- **`paint` & `compositor`**：`DisplayItemKind::RemoteFrame`（獨立 chunk + `replaced` + `handed_effects` + `on_bearers = false`）、sad frame 繪製、收斂成單一 `Layer::Surface(SurfaceLayer)` / `LayerImpl::Surface` 進入 `PropertyTrees`（同步將 `BrowserView` 改走 `Layer::Surface` 並刪除 `surface_layers` 與 `over_surfaces`）、`prepare_tiles` 接受 `viewport_intersection`。
- **`dom_api`、`dom_js` & `renderer`**：`RemoteFrame` 保存 `SurfaceId`；子 local root 依 `!is_main_frame` 自動透明根層；父端上報 `SynchronizeChildVisualProperties`（帶門檻防抖）；子端處理 `viewport_intersection` 裁切與離屏 `BeginFrame` 節流；`PaintArtifactCompositor` 輸出 `Layer::Surface` 並支援原地換 surface。
- **`browser` & `shell`**：Browser 分配 `EmbedToken`、更新父 IO thread 授權表（區分未授權 `BadMessage` 與剛撤銷競態）與 Viz hierarchy、轉送子 `VisualProperties`、`BrowserView` 補齊分頁 hierarchy 註冊並改用 `Layer::Surface`；第 3 段於 RFC 0143 合併後決定並補齊 `headless` 與截圖多 sink 同步。

## 詳細設計

以下列出 `F2` 的 6 項核心設計選擇（含方案比較、效能／成本考量、Chromium 對照與 2026-11-30 的看法），待確認後寫入「已決定的事項」並開工；更細的檔案符號對照、RFC 0134 原型數據與 RFC 0143 衝突矩陣見 `details.md`。

### 決策 1：嵌入安全模型（`EmbedToken` 與 `FrameSinkHierarchy`）

| 選項 | 做法 | 優點 | 缺點 | 效能／成本 |
| --- | --- | --- | --- | --- |
| **A（2026-11-30 的看法）** | **128-bit `EmbedToken([u8; 16])` 進 `LocalSurfaceId` + Browser IO thread 與 Viz 雙層 `FrameSinkHierarchy` 驗證**：Browser 替每個跨行程子 local root 用 `getrandom` 配發 `EmbedToken`，同時登記到父 `RenderProcessHost` 的 `ViewSinks` 允許嵌入表（含 primary 與 fallback）及送 `VizMsg::RegisterFrameSinkHierarchy`；IO thread 收到未授權嵌入或錯 token 立刻回報 `BadMessage` 終結父行程，Viz `SurfaceAggregator` 亦核對 hierarchy 與 `embed_token`（涵蓋 in-process 模式） | 完整對齊 Chromium 與 RFC 0135 路線圖規格；128-bit token 防止猜測或舊實例誤嵌；multi-process 與 in-process 皆受同一套不變式保護；日後 `G3` 直接沿用 | `LocalSurfaceId` 增加 16 bytes，須拿掉直接 `derive(Ord)` 改為同 token 才比序號、跨 token 視為換代；新增兩則 `VizMsg` | 每個 `LocalSurfaceId` 多 16 bytes；IO thread 與 Viz 每次查小型 `HashMap`/`HashSet`，成本可忽略（< 1 µs） |
| **B** | **只做 Browser 端 `(parent_sink -> Set<child_sink>)` 白名單，不加 `EmbedToken`** | `LocalSurfaceId` 維持 8 bytes，少改 ~100 行 | 無法區分同一子 sink 換代／競態下的舊 surface；違背 RFC 0135 `F2` 規格，之後 `G3` 或安全強化仍要重改 `LocalSurfaceId` | 省 16 bytes，但少了密碼學不可猜測防線 |

**對照 Chromium**：Chromium `viz::LocalSurfaceId` 由 `(parent_sequence_number, child_sequence_number, embed_token: UnguessableToken)` 構成，配合 `HostFrameSinkManager::RegisterFrameSinkHierarchy` 與 `SurfaceAggregator` 核對。

---

### 決策 2：`compositor::Layer::Surface` 接入 `PropertyTrees`（與 `BrowserView` 現有 `surface_layers` 的關係）

| 選項 | 做法 | 優點 | 缺點 | 效能／成本 |
| --- | --- | --- | --- | --- |
| **A（2026-11-30 的看法）** | **新增 `Layer::Surface` / `LayerImpl::Surface` 進入 `enum Layer` 與 `PropertyTrees`，保留 `BrowserView` 獨立 `surface_layers` 暫不動**；`paint` 端將 remote `<iframe>` 標記為 `replaced`（保留 `border-radius` 內圓角裁切）、納入 `handed_effects`、並在 `layer_effects` 對 `RemoteFrame` 設 `on_bearers = false`（遇非軸對齊裁切一律走 `AxisAlignment` render surface，避免 `clips.in_layer` 偏移子 surface 原點），同時修正 `SurfaceAggregator` 的 `surface_pass` 快取鍵並省略透明背景無效 quad | 直接繼承 G1/G2 全部合成能力（旋轉、縮放、`opacity`、`filter`、`clip-path`、父子雙層圓角）且零回歸風險；不碰 `BrowserView` 既有 `over_surfaces` popup 疊層邏輯 | `compositor` 暫時並存 `Layer::Surface`（網頁 OOPIF）與 `LayerTreeHost::surface_layers`（Browser chrome 分頁嵌合）兩處入口 | 捲動純走 compositor thread 零 main-thread 重繪；聚合 2 層僅 +0.44 µs/frame（RFC 0134 實測） |
| **B** | **本份一併廢除 `LayerTreeHost::surface_layers`，改寫 `BrowserView` 全面改走 `Layer::Surface`** | `compositor` 僅留單一 `Surface` 路徑 | 把 `shell::BrowserView` 與 `ui` 的 chrome 分層／浮出面板重構混進 `F2`，大幅擴大回歸面 | 開發與測試風險增加，對 OOPIF 本身無額外效能好處 |

**對照 Chromium**：Blink 端 `RemoteFrameView` 透過 `RecordForeignLayer` 把 `cc::SurfaceLayer` 排入 `PaintArtifact` / `LayerList` 參與 `PropertyTrees`；Browser UI 有各自獨立的 compositor tree，不會綁在同一次改動重寫。

---

### 決策 3：子 Frame `VisualProperties`、`viewport_intersection` 與離屏節流

| 選項 | 做法 | 優點 | 缺點 | 效能／成本 |
| --- | --- | --- | --- | --- |
| **A（2026-11-30 的看法）** | **由 Browser 持有並推進子 local root 的 `VisualProperties` 與 `LocalSurfaceId`**；父 renderer 在 layout／捲動變化時上報 `SynchronizeChildVisualProperties { remote, size, viewport_intersection, visible }`（對嵌套 `A→B→C` 遞迴與自身收到的 `viewport_intersection` 取交集）；Browser 僅在 `(size, dsf)` 變化時遞增子 `LocalSurfaceId.parent_sequence_number` 並回推父 `SetRemoteFrameSurface`（純捲動更新 `viewport_intersection` 只單向推給子端）；子端依 `!is_main_frame` 自動透明根層（不增 `SetSubframeMode` IPC）、於 `prepare_tiles` 以 `viewport_intersection` 裁切可見與 interest 區域，交集為空（含預留 margin）時暫停請求 `BeginFrame` 節流 | 對齊 RFC 0135 決策 6 與 RFC 0134 決策 4；安全權威留在 Browser；純捲動零回推父端往返；天然支援任意深度嵌套；徹底避免超高或畫面外 OOPIF 撐爆 tile 預算或空轉；少一則多餘的 `SetSubframeMode` IPC | 動態 resize 比父端直接分配多半個本機 IPC 往返（RFC 0134 實測整體約 ~53 ms，已排由後續 `G3` 處理） | 純捲動僅在交集顯著變化（或進出視口）時發單向 IPC；離屏節流直接省下畫面外子行程 CPU 與 GPU 上傳 |
| **B** | **現在就將 `ParentLocalSurfaceIdAllocator` 下放給父 renderer** | resize 少半個本機 IPC 往返 | 目前 `SurfaceManager` 尚無多版本 `SurfaceRange` 與 4 幀 deadline（屬於 `G3`），提早下放無法消除 resize gutter，反而得把 crash／跨站切換的序列號合併提前做進 `F2`，違背 RFC 0135 決策 6 | 複雜度顯著上升而無實質視覺收益 |

**對照 Chromium**：Chromium `RemoteFrameView::PropagateFrameRects` → `CrossProcessFrameConnector::SynchronizeVisualProperties` → `RenderWidgetHostViewChildFrame` 同步幾何、`viewport_intersection_state` 與 `is_throttled`；Chromium 早年亦由 Browser 分配 `LocalSurfaceId`，直到上線 `SurfaceDependencyTracker` deadline 才下放父端。

---

### 決策 4：跨行程子 Frame Paint Holding Fallback（RFC 0124 待定項）

| 選項 | 做法 | 優點 | 缺點 | 效能／成本 |
| --- | --- | --- | --- | --- |
| **A（2026-11-30 的看法）** | **跨行程子 frame（`Remote → Remote` 換行程）複用主頁跨行程的 Viz `fallback_sink` 機制，同行程主頁維持現有 renderer 端 `paint_holding`**：將 `fallback_sink` 與 `sink_drawn` 泛化到每個 `FrameTreeNode`（或 `FrameHost`），`WebContents::first_frame(sink)` 依 `sink` 找回對應節點並於子新 sink 首幀到達（或 4 秒逾時）時回收舊 `fallback_sink`、同步撤銷其 hierarchy 與授權；期間父 `Layer::Surface` 帶上 `fallback: Some(old_surface_id)` | 主頁與子 frame 的**跨行程** paint holding 完全統一同一套 Viz fallback 與 `first_frame` 回收；不破壞已驗證穩定的同行程主頁 `paint_holding` | 維持「同行程＝renderer 緩交幀、跨行程＝Viz fallback」兩種路徑（與 Chromium 一致） | 切換期間舊子行程最多保留 4 秒或直到新首幀到達，零同行程額外成本 |
| **B** | **連同行程主頁導覽也全部改為每次換新 `FrameSinkId` 走 Viz fallback，刪除 renderer 端 `paint_holding`** | 系統只剩一種 paint holding | 每次同站換頁都要註冊／作廢 `FrameSinkId` 並牽動大量既有測試與 headless 流程，對 OOPIF 非必要 | 增加每次同站導覽的 Viz sink 週期管理成本 |

**對照 Chromium**：Chromium 同行程導覽由 Blink/cc `PaintHolding` 在同一 `FrameSinkId` 上 defer commit，跨行程主頁與 OOPIF 才透過 Viz `SurfaceDrawQuad` fallback 保留舊 surface。

---

### 決策 5：子行程崩潰的 Sad Frame 繪製方式

| 選項 | 做法 | 優點 | 缺點 | 效能／成本 |
| --- | --- | --- | --- | --- |
| **A（2026-11-30 的看法）** | **由父 renderer 的 `paint` 端對 `crashed == true` 的 `RemoteFrame` 直接繪製 Sad Frame**（淺灰底 `rgb(248, 249, 250)` + 居中精簡哭臉圖示，content box 過小時僅畫灰底不溢位），不產出 `Layer::Surface` | 自動吃滿父端 `border-radius`、裁切、`transform`、`opacity` 與 `z-index`；崩潰子行程不額外佔用 Viz surface 或 Browser 軟體 raster；不讓 `paint` 依賴 `shell`/`ui`；子重導覽／重整自動恢復回 live `Layer::Surface` | 格子內為靜態圖示，無單格「重新載入」按鈕（`F2` 尚無跨行程輸入，重新導覽或整頁重整即恢復） | 成本等同普通背景色塊 + 幾條向量路徑，實測 ~34 ms 內完成切換 |
| **B** | **由 Browser 在 Viz 另建假 `FrameSinkId` 軟體 raster `SadTab` 讓父繼續嵌 `Material::Surface`** | 可共用 `shell::SadTab` 文字版面 | 每個崩潰 iframe 都要 Browser 額外維護假 sink 與軟體 raster，小格 iframe 也塞不下文字與按鈕 | 額外記憶體與複雜度高，無對應收益 |

**對照 Chromium**：Chromium `ChildFrameCompositingHelper::ChildFrameGone` 拆除 `SurfaceLayer` 並由父端改畫 `SadPageBitmap` 灰底與哭臉圖示（無文字與按鈕）。

---

### 決策 6：`headless.rs` 與 `AutomationSession` 多 Sink 同步（對齊平行中的 RFC 0143）

| 選項 | 做法 | 優點 | 缺點 | 效能／成本 |
| --- | --- | --- | --- | --- |
| **A（2026-11-30 的看法）** | **統一在 `WebContents::request_visual_state` 支援多 local root 兩拍同步，並將 `shell/headless.rs` 與 `automation_session.rs` 改動排在 `F2` 第 3 段（對齊 RFC 0143 的 `VisualStateReady` 語意）**：(1) `headless.rs` 對所有非 root 的 `RegisterFrameSinkId` 呼叫 `display.add_frame_sink(sink)`、支援 embedded sink 觸發重繪並新增 `site_per_process` 測試開關；(2) `--site-per-process` 下 `request_visual_state` 先等主 local root 完成一輪 visual state（確保最新 iframe 幾何已送達 Browser），再對所有活著且未節流的 OOPIF local root 送 `RequestVisualState` 並等全數回報（期間某子行程崩潰自動移出等待清單）後，對呼叫端送出一則聚合的 `VisualStateReady` | 一次解決 `headless`、reftest、`Page.captureScreenshot` 與 `Machopo.captureWindow` 的多 sink 截圖競態；`F2` 第 1–2 段與另一台機器的 RFC 0143 近乎零檔案衝突，第 3 段無痛銜接 `VisualStateReady` 帶 `frame_token` 的新語意 | 截圖（開啟 `--site-per-process` 且頁面含活著的 OOPIF 時）多一拍子 local root `VisualStateReady` 往返 | 僅於顯式截圖／headless 讀回時多 ~1 幀同步等待，一般互動繪製零額外成本 |
| **B** | **僅在 `headless.rs` 補 `add_frame_sink`，不改 `request_visual_state`，多 sink 截圖同步延後至 `T1`** | 減少第 3 段改動量 | RFC 0134 實驗 8 已實測無多 sink 同步時 headless 截圖必隨機拍到空白 iframe，導致 `F2` 像素測試不穩定 | 會把 flaky 測試一路拖到 `T1` |

**對照 Chromium**：Chromium `content_shell` 與 `Page.captureScreenshot` 透過 visual state 同步與 `SurfaceSynchronization` 確保所有已嵌入的 OOPIF frames 都進入 Viz 才做 `CopyOutputRequest`。

---

### 測試

- **第 1 段（`protocol`、`viz`、`paint`、`compositor`、`shell::browser_view` 單元與合成測試 + mutation test）**：
  - `LocalSurfaceId` 含 `EmbedToken` 的同 token／跨 token 比較與 `SurfaceManager::submit`；
  - `Display` `FrameSinkHierarchy` 註冊／反註冊與 `SurfaceAggregator` 對所有 embedder（含 root）拒絕未授權 `FrameSinkId` 或錯誤 `EmbedToken`；
  - `SurfaceAggregator` 內嵌 `Material::Surface` 搭配非軸對齊矩陣、`opacity`、`filter`、`clip-path`、雙層 `border-radius`、重複不同尺寸嵌入與省略透明背景 quad；
  - `paint::layerize` 確認 `DisplayItemKind::RemoteFrame` 永不退回 CPU raster、保留 `InnerClip`、納入 `handed_effects` 且 `on_bearers = false`；
  - `compositor::Layer::Surface` 參與捲動、`PropertyTrees`、paint order（含 `BrowserView` 浮動面板與 popup 疊層、圓角卡片與主頁跨行程 fallback 驗證）及 `prepare_tiles` 依 `viewport_intersection` 裁切。
- **第 2 段（`browser`、`renderer` 雙模式整合測試 + mutation test）**：
  - 真實 multi-process（Windows AppContainer sandbox）與 in-process 雙模式：父→子 `VisualProperties` 幾何同步、兩層嵌套 `A → B → C` 與同站重入 `A → B → A`、純捲動門檻防抖、離屏 `BeginFrame` 節流與滾入恢復；
  - 惡意父 renderer 企圖嵌入未授權 `FrameSinkId` 或偽造 `EmbedToken` 時 Browser IO thread 立刻以 `BadMessage` 終結；剛撤銷的舊合法授權在途幀不誤殺父行程且 Viz 靜默不繪製；
  - 跨行程子 frame 導覽（`Remote → Remote`）即時回收舊 sink 與 hierarchy，主頁跨行程 `fallback_sink` 連同 `EmbedToken` 與 hierarchy 驗證零回歸；
  - 子行程崩潰觸發父端重繪 sad frame、重導覽恢復。
- **第 3 段（`shell` 像素整合測試 + mutation test + 既有回歸，對齊 RFC 0143 合併後）**：
  - 重跑並升級 RFC 0134 實驗 1–8 像素矩陣（於 `--site-per-process` 下驗證基本嵌合、捲動／`sticky`／`fixed`、`z-index` 交錯混合、透明背景、`scale`／`rotate`／`opacity`／`filter`／`clip-path`／父子雙層 `border-radius` **像素全數正確**、子崩潰 sad frame 像素、兩層嵌套 `A → B → C` 與 `A → B → A`、以及 `BrowserWindow` 三層嵌套 `Browser → Parent → Child`）；
  - 預設模式（未開 `--site-per-process`）全套 `cargo test --workspace`、`reftest` 與相關 `scenarios` 零回歸。

### 分階段

刻意依與平行中 [RFC 0143](../0143-finish-load-without-frame/README.md) 的交集由零到有分為 3 段（每段皆可獨立驗證並視需要階段性 merge）：

1. **第 1 段（與 RFC 0143 零衝突）：安全邊界與單一 `Layer::Surface` 合成底座**
   - `protocol::viz`（`EmbedToken`、`FrameSinkHierarchy` 訊息、`check`）、`viz`（`Display` hierarchy 表、`SurfaceAggregator` 零例外驗證與原點／快取修正）、`paint`（`DisplayItemKind::RemoteFrame`、`replaced`、`handed_effects`、`on_bearers = false`、sad frame 繪製）、`compositor`（單一 `Layer::Surface(SurfaceLayer)` / `LayerImpl::Surface`、刪除 `surface_layers` 與 `over_surfaces`、`viewport_intersection` tile 裁切）、`shell/src/browser_view.rs`（`BrowserView` 遷入 `Layer::Surface` 並註冊 `FrameSinkHierarchy`）。
2. **第 2 段（與 RFC 0143 極低衝突）：Browser / Renderer 跨行程視覺接線**
   - `dom_api` / `dom_js`（`RemoteFrame` surface 資訊與列舉 API）、`renderer`（透明子根層、父端 `SynchronizeChildVisualProperties` 與嵌套交集／門檻防抖、子端離屏 `BeginFrame` 節流、`PaintArtifactCompositor` 輸出 `Layer::Surface` 與原地更新、sad frame 觸發）、`browser`（`EmbedToken` 配發、IO thread `SinkAuth` 區分未授權 `BadMessage` 與剛撤銷競態、Viz hierarchy、子 `VisualProperties` 轉送、主頁 `fallback_sink` 帶 `EmbedToken` 與 hierarchy 維護、跨行程子 frame 即時清理舊 sink）。
3. **第 3 段（待 RFC 0143 合併後決定並實作）：多 Sink 截圖同步、像素矩陣驗收與文件**
   - 先對照合併後的 RFC 0143 拍板決策 6，再實作 `shell/headless.rs`（`add_frame_sink`、embedded 重繪、`site_per_process` 選項）與多 local root 視覺同步、完成完整像素矩陣測試與 `BrowserWindow` 三層嵌套驗證、更新 `docs/` 與 crate `README.md`。

## 缺點

- **過渡期雙軌分支延續至 `T1`**：`WebContents` 與 `headless` 在 `--site-per-process` 切換為預設前維持條件分支（同 RFC 0135 決策 4）。
- **動態 resize 仍有 ~1–2 幀透明 gutter**：因 `G3`（`SurfaceRange` + 4 幀 deadline + `ParentLocalSurfaceIdAllocator`）依 RFC 0135 決策 6 與本份決策 3 延後，拖拉縮放跨站 iframe 會在 ~53 ms 內收斂並短暫露出父背景。
- **跨行程子 frame 換行程會短暫露出父背景**：依決策 4 採 Chromium `RenderWidgetHostViewChildFrame` 行為，跨行程子 frame 不留前一個跨站 origin 的舊畫面作 fallback。

## 理由和其他做法

- 本份切分直接承接 [RFC 0135](../0135-oopif-roadmap/README.md)（已將原 O2 的圖形缺口拆出由 `G1`/`G2` 先行解決、resize deadline 拆給 `G3`），讓 `F2` 聚焦在 M 規模的核心嵌合、安全邊界與多 sink 測試底座，完成後即可立刻解鎖 `I1`（跨行程 hit test 與指標／捲動）且與 `S1` 零衝突。
- 各子問題的替代方案與比較已列於決策 1 至 6；與平行開發中的 [RFC 0143](../0143-finish-load-without-frame/README.md) 之檔案交集分析詳見 `details.md`。

## 先例

- **Chromium / Blink / Viz**：`viz::LocalSurfaceId`（含 128-bit `embed_token`）、`HostFrameSinkManager::RegisterFrameSinkHierarchy`、單一 `cc::SurfaceLayer`（同時用於 `RemoteFrameView::RecordForeignLayer` 與 `ui::Layer::SetShowSurface`）、`CrossProcessFrameConnector::SynchronizeVisualProperties`、`ViewportIntersectionState` 與離屏節流、`RenderWidgetHostViewChildFrame::TakeFallbackContentFrom`（no-op）、`ChildFrameCompositingHelper::ChildFrameGone`（`SadPageBitmap`）、`SurfaceAggregator` fallback 與 `kClipAxisAlignment`。
- **machopo 內部**：[RFC 0134](../0134-oopif-prototype/README.md) 實測數據與 8 類實驗矩陣、[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖、[RFC 0137](../0137-layer-transforms/README.md) `G1`、[RFC 0138](../0138-render-surfaces/README.md) `G2`、[RFC 0142](../0142-oopif-frame-tree/README.md) `F1`，以及平行中的 [RFC 0143](../0143-finish-load-without-frame/README.md)。

## 已決定的事項

2026-11-30 確認第 1–2 段設計（決策 1 至 5）：

1. **決策 1：選 A（細項 1a-i + 1b-i）——128-bit `EmbedToken` 進 `LocalSurfaceId` + IO thread 與 Viz 零例外雙層 `FrameSinkHierarchy` 驗證**。
   - 選什麼：`LocalSurfaceId` 加入 `EmbedToken([u8; 16])`（移除直接 `derive(Ord)`，同 token 才比序號、跨 token 視為換代）；Browser 以 `getrandom` 配發並透過 `VizMsg::{Register,Unregister}FrameSinkHierarchy` 維護層級表；**1a-i**：`SurfaceAggregator` 對**所有** embedder 零例外一律驗證 hierarchy 與 `embed_token`（含視窗模式 `BrowserView → tab_sink`，確保 headless 模式下本身就是 `root_frame_sink` 的主頁→OOPIF 同樣在 Viz 層受檢）；**1b-i**：IO thread 的 `SinkAuth` 區分「從未授權給該 `parent_sink` 或 `embed_token` 不符」（立刻 `BadMessage` 終結父行程）vs「曾經合法授權但剛被 Browser 撤銷的在途引用」（放行過 IO thread 避免非同步拆下誤殺無辜父行程，由 Viz 依即時 hierarchy 靜默略過不畫，待該 `parent_sink` 交出不再引用它的幀或結束即清除撤銷紀錄）。
   - 不選什麼：不選只做 `FrameSinkId` 白名單不加 `EmbedToken`（B），不選 `root_frame_sink` 例外放行（1a-ii），不選撤銷即刻 `BadMessage`（1b-ii，有真實多行程誤殺競態）或永不回收（1b-iii）。
2. **決策 2：選 B——收斂為單一 `Layer::Surface(SurfaceLayer)` 進 `PropertyTrees`，同步遷移 `BrowserView` 並刪除 `surface_layers` 與 `over_surfaces`**。
   - 選什麼：`enum Layer` / `LayerImpl` 新增單一乾淨的 `Surface(SurfaceLayer)`（與 `PictureLayer`、`TextureLayer` 對齊），同時修改 `crates/shell/src/browser_view.rs` 約 40 行將活著的分頁以 `Layer::Surface`（搭配圓角 `ClipNode`）排入一般 chrome 與浮動面板／popup 之間（`self.chrome_layers` 既有的 `Arc<DisplayItemList>` 維持零重畫），當場刪除 `LayerTreeHost::surface_layers`、`set_surface_layers`、`LayerProperties::over_surfaces`、`PassQuads::over` 與 `draw_layers` 的特例迴圈；同步補齊 `paint` 的 `replaced` / `handed_effects` / `on_bearers = false` 與 `SurfaceAggregator` 的 `surface_pass` 快取鍵及略過全透明背景 quad。
   - 不選什麼：不選暫時並存兩處 Surface 入口與 `over_surfaces`（A）。實查 `browser_view.rs` 後改動小、零 `ui` crate 異動、與 RFC 0143 在 `browser_view.rs` 零衝突，且直接達成 Chromium 單一 `cc::SurfaceLayer` 架構、不留技術債。
3. **決策 3：選 A（細項 3a-i + 3b-i），並明確記錄 `G3` 實作時改採 B（`ParentLocalSurfaceIdAllocator` 下放父端）**。
   - 選什麼：由 Browser 持有並推進子 `VisualProperties` 與 `LocalSurfaceId`（純 `viewport_intersection` 變化不遞增序號也不回推父端）；子端依 `!is_main_frame` 自動透明根層（不增 `SetSubframeMode` IPC）；**3a-i**：`viewport_intersection` 為空或不可見時暫停向 Viz 請求 `BeginFrame`（連同 rAF 一併節流，DOM task／timer／網路載入照常），滾入視口立刻恢復；**3b-i**：`size`／`visible`／進出視口邊界變化立刻送，純捲動偏移超過半個預畫 margin（128 CSS px）才送，子端 `prepare_tiles` 以 `viewport_intersection` 外擴 256 CSS px 作為預畫 margin。
   - 不選什麼：不在 `F2` 提前下放 `ParentLocalSurfaceIdAllocator`（B），因為在 `G3` 補上 `SurfaceRange` 多版本與 4 幀 `SurfaceDependencyTracker` deadline 前，提早下放無法改善 resize 延遲或 gutter，反而先引入跨行程序列號合併複雜度；待開工 `G3` 時再下放父端（並維持由 Browser 獨佔 `EmbedToken` 配發）。亦不選畫面外空轉 `BeginFrame`（3a-ii）或每 1 px 捲動都送 IPC（3b-ii）。
4. **決策 4：選 A（細項 4a-iii）——保留同行程 renderer 端 `paint_holding`；跨行程僅主頁保留 Viz `fallback_sink`，跨行程子 frame（`Remote → Remote`）不留舊跨站畫面**。
   - 選什麼：同行程導覽維持 renderer 端 `paint_holding`；跨行程 `fallback_sink` 與 `first_frame` 回收僅用於主頁跨站換行程（於決策 1a-i + 2B 下已完整覆蓋 `fallback_surface_id` 的 `EmbedToken` 與 hierarchy 授權）；跨行程子 frame（`Remote → Remote`）切換時即時作廢舊 sink 並撤銷 hierarchy，新子首幀到前顯示透明／預設底色。
   - 不選什麼：不選同行程也換 `FrameSinkId`（B），也不選替跨行程子 frame 保留前一個跨站 origin 的舊畫面當 fallback（4a-i、4a-ii）。完全對齊 Chromium `RenderWidgetHostViewChildFrame::TakeFallbackContentFrom`（no-op），避免跨站視覺殘留與「主＋fallback 雙授權／離屏子 frame 懸空」狀態機複雜度，且 `Layer::Surface::fallback_surface_id` 仍預留供日後 `G3` 使用。
5. **決策 5：選 A——父 renderer `paint` 端直接繪製 Sad Frame**。
   - 選什麼：當 `RemoteFrame` 的 `crashed == true` 時不產出 `Layer::Surface`，由父 `paint` 直接在 content box 繪製淺灰底（`rgb(248, 249, 250)`）＋居中哭臉向量路徑（比照 `sad_tab.rs` 風格，content box 過小時僅畫灰底不溢位）。
   - 不選什麼：不選 Browser 在 Viz 另建假 sink 軟體 raster `SadTab`（B）。對齊 Chromium `ChildFrameCompositingHelper::ChildFrameGone`，自動繼承父端圓角與 CSS 效果且零額外 Viz 資源。

## 待決定

- **決策 6**（`headless.rs` 與 `AutomationSession` 多 Sink 視覺同步，詳見上方「決策 6」）：**留待第 3 段開始前、確認另一台機器的 [RFC 0143](../0143-finish-load-without-frame/README.md) 合併進 `main` 後，再對照實際落地的 `VisualStateReady` 與 `headless.rs` 介面拍板**（不阻塞第 1–2 段實作）。

## 之後的可能

- **`I1` / `I2`**：跨行程 `HitTestRegionList`（直接共用 `G1` 矩陣與 `F2` 的 `Layer::Surface`）、指標／滾輪分派、捲動鏈結、focus 與鍵盤 Tab 穿梭。
- **`S1`**：跨行程 `RemoteDOMWindow`、`postMessage`、`MessagePort` 與跨行程 `load` / `<iframe onload>` 接力（可與 `F2` 平行）。
- **`G3`**：`SurfaceManager` 多版本 `SurfaceRange`、4 幀 `SurfaceDependencyTracker` deadline、gutter 填充，並依本份決策 3 將 `ParentLocalSurfaceIdAllocator` 下放父 renderer（由 Browser 獨佔 `EmbedToken` 配發）。

# RFC 0146：OOPIF 跨行程 Hit Test 與指標／捲動分派

- 開始日期：2026-12-01
- 狀態：🚧 已排程：2026-12-01（第 1 段進行中）
- 細節：`details.md`
- 進度與驗收：`progress.md`

[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖的 **`I1`**（接續已完成的 `G1` [RFC 0137](../0137-layer-transforms/README.md)、`G2` [RFC 0138](../0138-render-surfaces/README.md)、`F1` [RFC 0142](../0142-oopif-frame-tree/README.md) 與 `F2` [RFC 0144](../0144-oopif-compositing/README.md)，以 `--site-per-process` 旗標保護、預設關閉）。

## 摘要

`F2` 已完成跨網站 `<iframe>` 的正式跨行程畫面嵌合，但目前所有指標與滾輪事件仍一律送往主框架的 renderer，導致使用者無法點擊、懸停、拖曳或捲動跨行程 `<iframe>`，甚至連游標樣式也停在父頁面。本份在 `--site-per-process` 下建立完整的跨行程輸入命中與分派管線：於 `compositor` 隨幀產出 `HitTestRegionList`（涵蓋 `opacity: 0`、`pointer-events: none`、即時捲動與遮擋／非規則裁切 `ASK` 標記），經 Browser IO thread `SinkAuth` 核對授權後由 `viz::HitTestAggregator` 聚合成前序 `AggregatedHitTestRegion` 快照；在 `browser` 建立 `InputRouter` 與 `CursorManager`（同步 2D 反矩陣快路徑＋遇 `ASK` 時呼叫 `HitTestAt` 精確解析），統一支援跨行程滑鼠移動、點擊、拖曳 pointer capture、進出邊界 `MouseLeave`、per-local-root 游標與 `input_in_flight` 崩潰清理，並擴充 `InputEventAck` 支援跨行程滾輪捲動鏈結（scroll bubbling，`C → B → A`）與 `preventDefault()` 攔截。

## 動機

現況盤點（2026-12-01，`main` `72911327`；逐檔盤點與陷阱清單見 `details.md`）：

- **已有可直接複用的地基**：
  - `FrameHost::handle`（`crates/browser/src/frame_tree.rs`）與單 compositor thread 多 `ProxyImpl`（`crates/compositor/src/proxy_main.rs`）已支援以 `LocalFrameToken` 把 `CompositorMsg::HandleInputEvent` 直接送到任意跨行程子 local root。
  - `dom_js` 與 `dom_wasm` 的 `dom_api::EventHandler` 已按 `LocalRootData` 獨立隔離（支援 `A → B → A` 同行程多 local root）。
  - `gfx::Transform` 已內建完整的 2D 仿射反矩陣（`inverse`、`map_point`）與 `RRectF::contains`。
- **`I1` 仍缺的 6 個關鍵環節（以及實碼盤點出的既有盲點）**：
  1. **無跨行程 Hit Test 機制**：`WebContents::forward_input_event` 寫死送給 `self.main_handle()`；父端 `paint::hit_test` 遇到 `RemoteFrame` 會直接落回父頁 `<iframe>` 元素，導致父頁錯誤派發 `mousemove`/`click` 給 `<iframe>` 且滾輪直接捲動父頁。另查出 `PrePaint::walk`（`crates/paint/src/lib.rs`）判定 `replaced` 時未納入遠端 `<iframe>`，使未設 `overflow: hidden` 的圓角跨站 `<iframe>` 漏掉 `NodeRole::InnerClip`。
  2. **不能只靠 `CompositorFrame::DrawQuad` 反推命中區域**：`LayerTreeHostImpl` 會剔除 `opacity == 0` 的 `Layer::Surface`（但規範上 `opacity: 0` 仍可命中），蓋在 `<iframe>` 上方的透明無背景 `<div>` 沒有 `DrawQuad` 卻應攔截點擊，而 `<div style="pointer-events: none">` 有 `DrawQuad` 卻應穿透；且 `PictureLayer` 邊界會對齊 256px `LAYER_GRID`。因此必須由 `LayerTreeImpl` + `PropertyTrees` + `HitTestData` 建構正式 `HitTestRegionList`。
  3. **缺少 `MouseLeave` 與邊界清理**：`protocol::input::InputEvent` 沒有 `MouseLeave`；指標離開 OOPIF 回到父頁、移入 Chrome UI 或離開視窗（`BrowserView::pointer_left_window`）皆不通知原 local root，不只漏發 `mouseout`/`mouseleave` 與永久殘留 `:hover`，更會讓子端 `EventHandler::last_mouse` 在下次 `recompute_under_mouse()` 時拿過期座標復活 `:hover` 並搶走游標。
  4. **Pointer Capture 與游標尚未泛化至多 Local Root**：`BrowserView::captured` 只管頂層 `WebView` 且只限左鍵，CDP `Input.dispatchMouseEvent` 又直接繞過 `BrowserView`；`BrowserView::on_renderer_message_from` 的 `SetCursor` 僅比對 `RendererId == main`，不但丟棄所有跨行程子 frame 游標，在 `A → B → A` 下還會被孫子 `A2` 誤覆寫主頁游標，且跨 frame 切換時會因 renderer 端游標去重而卡住舊游標。
  5. **滾輪無法跨行程冒泡（Scroll Bubbling）**：`RendererHostMsg::InputEventAck` 只有 `frame_token: Option<u64>`，compositor 的 `scroll_from` 與主執行緒的 `ScrollState::wheel` 都把未消耗的剩餘 delta 丟棄，亦無法區分 `preventDefault()` 取消與捲到底；且 `<iframe scrolling="no">` 尚未同步給跨行程子端。
  6. **`input_in_flight` 與 `headless.rs` 多 Sink Ack 會掛死或誤比**：`WebContents::input_in_flight` 為單一 `u32` 且不驗來源 `local_root`；子 OOPIF 在事件未 ack 前崩潰、detach 或換行程時會永久洩漏計數而掛死自動化；`headless.rs` 則寫死只數 `is_main` 的 `InputEventAck` 並拿子 sink 的 `frame_token` 去比主 sink 的 `drawn_token`。

**目標**

1. 在 `--site-per-process` 開啟時，使用者與自動化（視窗、`Machopo.dispatchWindowInput`、CDP `Input.dispatchMouseEvent`、`headless`）能對跨網站 `<iframe>`（含兩層嵌套 `A → B → C` 與同站重入 `A → B → A`、以及經 `scale`／`rotate`／`overflow` 捲動／`opacity: 0`／`pointer-events: none`／`border-radius`／`clip-path`／透明上層元素遮擋的 `<iframe>`）正確完成滑鼠移動、懸停、點擊、雙擊、右鍵、中鍵開分頁與拖曳。
2. 指標進出 OOPIF 與離開視窗時正確維護 `:hover` 與 `mouseout`/`mouseleave`/`mouseover`/`mouseenter`，且不再發生過期 `recompute_under_mouse` 汙染；跨行程拖曳（含拖出 `<iframe>` 與視窗邊界）具備完整 pointer capture 並在子崩潰／detach／swap 時乾淨釋放。
3. 游標（`SetCursor`）隨指標所在 local root 與 capture 目標即時同步，修正 `A → B → A` 錯判與去重卡死。
4. 滾輪落在 OOPIF 內時優先由子行程處理（支援子行程 compositor 快速捲動與 blocking/passive `wheel` listener）；未被 `preventDefault()` 取消且未消耗完的剩餘 delta 沿 `FrameTree::parent` 逐層向上冒泡（`C → B → A`），且不重發父端 DOM `wheel`；支援 `<iframe scrolling="no">`。
5. 建立安全邊界與穩定 ack 生命週期：Browser IO thread 與 Viz 雙層驗證 `HitTestRegionList` 上限與子 `FrameSinkId` 授權；`WebContents` 按 `LocalFrameToken` 追蹤 `input_in_flight`，子行程崩潰／detach／swap 不掛死且不受惡意偽造 ack 影響。
6. `--site-per-process` 預設仍維持關閉，預設模式零回歸、零額外效能成本。

**不在範圍內**

- **跨行程 Focus 協調、鍵盤事件路由、Tab / Shift+Tab 跨行程穿梭、跨 frame 選取清除與 IME**：屬於後續 `I2`。
- **跨行程 script、`RemoteDOMWindow`、`postMessage`、`MessagePort` 與跨行程 `load` 接力**：屬於平行軌道 `S1`。
- **觸控（touch）手勢與平滑觸控板 `GestureScroll` 序列**：machopo 尚無 touch 事件管線，日後獨立規劃。
- **WebDriver 跨行程 `SwitchToFrame` 與將 `--site-per-process` 切為預設**：屬於收官 `T1`。

要解決的 `docs/limitations.md` 項目：本份處於 `--site-per-process` 旗標保護下，不移除預設模式的已知限制；完成後更新 `docs/architecture.md` 的 hit test／輸入分派／Viz 聚合說明與受影響 crate 的 `README.md`，若有僅靠審查的項目補入 `docs/test-gaps.md`。

## 設計概要

給使用者與測試者（開啟 `--site-per-process` 時）：

- 滑鼠移進跨網站 `<iframe>` 時，連結與文字立即切換成子頁對應游標、觸發子頁 `:hover` 與 `mouseover`/`mouseenter`，同時乾淨觸發離開頁面的 `mouseout`/`mouseleave`；點擊子頁按鈕、連結、表單控制項或中鍵開新分頁與同行程 `<iframe>` 一致。
- 跨網站 `<iframe>` 被 CSS `scale`、`rotate`、`border-radius`、`clip-path` 修飾、放在可捲動容器內、甚至 `opacity: 0` 時，點擊與懸停仍精準對應畫面位置；蓋在 `<iframe>` 上的透明遮罩或浮動按鈕會攔截事件，而 `<div style="pointer-events: none">` 與 `<iframe style="pointer-events: none">` 皆照 CSS 規範穿透。
- 在跨網站 `<iframe>` 內按下滑鼠並拖曳至 `<iframe>` 或視窗之外，拖曳事件持續送給該子行程（帶正確超界座標）直到所有按鍵放開；子行程若於拖曳或等待 ack 途中崩潰，父頁與自動化立即解除等待不卡死。
- 在可捲動的跨網站 `<iframe>` 內轉動滾輪時優先捲動子頁，捲到底（或子頁標註 `scrolling="no"`）時剩餘量自動平滑接力捲動父頁面（含三層 `A → B → C`）；若子頁 `wheel` listener 呼叫 `preventDefault()`，則不會冒泡捲動父頁面。

給改程式碼的人（主要改動邊界）：

- **`protocol::viz`、`protocol::input`、`protocol::renderer`**：新增 `HitTestRegionList` / `HitTestRegion` / `AggregatedHitTestRegion`（含上限與檢查）、`InputEvent::MouseLeave`、`RendererMsg::HitTestAt` / `RendererHostMsg::HitTestResult`、`VisualProperties::scrolling_disabled`，以及擴充 `RendererHostMsg::InputEventAck` 攜帶 `WheelScrollOutcome`。
- **`paint` & `compositor`**：補齊遠端 `<iframe>` 的 `replaced` `InnerClip` 與 `hittable`／遮擋／非規則裁切 `ASK` 標記；`LayerTreeHostImpl` 從 `LayerTreeImpl` + `PropertyTrees` 隨幀建構 `HitTestRegionList`（含 `opacity: 0`、即時捲動與 sticky）並讓 `scroll_from` 回傳剩餘未消耗 `PointF`。
- **`viz`**：新增 `HitTestAggregator` 與 `HitTestQuery`，於 `Display` 依 `FrameSinkHierarchy` 與 `EmbedToken` 聚合前序命中樹並推送快照給 Browser UI 執行緒。
- **`dom_api` & `renderer`**：`EventHandler` 支援 `MouseAction::Leave`（清空 `under_mouse`、`last_mouse` 與 `under_mouse_pre_paints`），`RenderThread` 實作 `HitTestAt`、`scrolling_disabled` 與 `ScrollState::wheel` 回傳剩餘 `PointF` 及 `preventDefault()` 結果。
- **`browser` & `shell`**：新增 `browser::input_router`（同步快路徑＋非同步 `ASK` 佇列＋pointer capture＋`MouseLeave`＋`CursorManager`＋跨行程滾輪冒泡＋per-`LocalFrameToken` `input_in_flight`）；IO thread `SinkAuth` 驗證 `HitTestRegionList` 授權；`BrowserView` 補齊離開視窗／移入 Chrome 通知與多 local root 游標／ack 路由；`headless.rs` 改用聚合 `ContentsEvent::InputEventAck` 與多 root idle/visual state 同步。

## 詳細設計

以下列出 `I1` 的 5 項核心設計選擇（含方案比較、效能／成本考量、Chromium 對照與 2026-12-01 的看法），待確認後寫入「已決定的事項」並分段開工；更細的檔案符號對照、既有陷阱與事件狀態機見 `details.md`。

### 決策 1：跨行程 Hit Test 資料的產生位置與結構

| 選項 | 做法 | 優點 | 缺點 | 效能／成本 |
| --- | --- | --- | --- | --- |
| **A（2026-12-01 的看法）** | **採 `compositor::LayerTreeHostImpl` 產出 `HitTestRegionList` → IO thread `SinkAuth` 驗權 → `viz::HitTestAggregator` 聚合扁平前序 `AggregatedHitTestRegion` 快照 → Browser UI 執行緒 `HitTestQuery` 查詢**：`paint` 僅提供遠端 `<iframe>` 的 `hittable` 與遮擋／非規則裁切 `ASK` 摘要（複用 `HitTestData`）；`LayerTreeHostImpl` 在 `generate_compositor_frame` 時直接由 `LayerTreeImpl` + `PropertyTrees`（含即時捲動與 sticky，不受 `opacity == 0` 剔除影響）組出物理像素 `HitTestRegionList`；Viz 依 `FrameSinkHierarchy` + `EmbedToken` 遞迴展開並推快照給 Browser，支援視窗 3 層與 headless 2 層統一以 `tab_sink` 為起點查詢 | 完全對齊 Chromium Viz HitTest v2 架構；高速 compositor-only 捲動下 hit-test 座標與畫面幀零失步；天然正確處理 `opacity: 0`、`pointer-events: none`、透明遮罩、`scale`/`rotate`/`skew` 與任意深度 `A → B → C`；與 `SinkAuth` / `FrameSinkHierarchy` 共用單一安全真相來源；預設未開 `--site-per-process` 且無子 surface 時不送 list 零開銷 | 需在 `protocol::viz` 與 `viz` 新增 `HitTestRegionList`、`HitTestAggregator`、`HitTestQuery` 及 `Display` 快照回呼 | 每幀只在含跨行程子 frame 時多送幾筆小型 struct（每筆 ~48 bytes）；查詢為 O(子 frame 數) 記憶體線性掃描（< 1 µs），快路徑零跨行程 IPC |
| **B** | **由父端 main thread 透過既有 `SynchronizeChildVisualProperties` 上報子 frame 矩形與矩陣給 Browser 直接查詢，不動 `viz`** | 少動 `protocol::viz` 與 `viz` | 父端 compositor 捲動與 sticky 移動不經過 main thread，高速捲動時點擊／滾輪目標與畫面嚴重漂移；無法共享 Viz `SurfaceManager` 的 primary/fallback 與 `FrameSinkHierarchy` 狀態；日後 `I2`/`T1` 仍得重寫 | 省一次 `viz` 實作，但捲動命中正確性有結構性缺陷 |

**對照 Chromium**：Chromium `cc::LayerTreeHostImpl::BuildHitTestData` 產出 `viz::HitTestRegionList` 隨 `SubmitCompositorFrame` 送往 Viz，由 `viz::HitTestAggregator` 聚合成扁平前序 `viz::AggregatedHitTestRegion` 並經 `HostFrameSinkManager::OnAggregatedHitTestRegionListUpdated` 推送給 Browser 的 `viz::HitTestQuery`。

---

### 決策 2：`ASK`（非規則裁切／局部遮擋）時的精確解析方式

當 `HitTestQuery` 命中的區域帶有 `ASK` 旗標（例如遠端 `<iframe>` 帶 `border-radius` 或 `clip-path`，或在繪製順序之後存在與其相交的 `hittable` 透明／不規則元素）：

| 選項 | 做法 | 優點 | 缺點 | 效能／成本 |
| --- | --- | --- | --- | --- |
| **A（2026-12-01 的看法）** | **非同步精確詢問（`RendererMsg::HitTestAt` → `RendererHostMsg::HitTestResult`，對齊 Chromium `InputTargetClient::FrameSinkIdAt`）**：Browser `InputRouter` 僅在 `HitTestQuery` 回報 `ASK` 時將該事件入列並向該 local root main thread 發出 `HitTestAt { request_id, point }`；renderer 直接以現有精確 `paint::hit_test`（完整支援 `RRectF`、`clip-path`、SVG 形狀、`pointer-events` 與透明 `<div>`）回答命中自身或特定 `RemoteFrameToken`；Browser 驗證 `FrameTree::node_of_remote` 歸屬後分派（若目標子 frame 自己又帶 `ASK` 則遞迴問下一層），期間新來的事件排隊保序 | 100% 精確覆蓋任意 `border-radius`、`clip-path: polygon()`、SVG 遮罩與局部覆蓋浮動元素，且完全複用既有 `paint::hit_test` 不重複寫兩套幾何引擎；未帶 `ASK` 的 95%+ 正常 OOPIF 仍走零往返同步快路徑 | `InputRouter` 需維護一個小型 pending-targeting 佇列，並於目標崩潰／逾時時回退不卡死 | 快路徑 0 次 IPC；僅落入非規則裁切／重疊區域時多 1 次本機 main-thread 往返（同 Chromium `RenderWidgetTargeter`） |
| **B** | **不做 `HitTestAt` 非同步詢問，嘗試把所有遮擋矩形靜態塞進 `HitTestRegionList`** | 無排隊狀態機、全同步分派 | 無法精確表現 `clip-path`、圓角邊角、SVG 形狀與複雜重疊，容易點錯對象或撐爆 `MAX_HIT_TEST_REGIONS` | 實作較短但正確性有明確漏洞 |

**對照 Chromium**：Chromium `content::RenderWidgetTargeter` 遇 `kHitTestAsk` 時排隊保序，呼叫 `viz::mojom::InputTargetClient::FrameSinkIdAt` 問 renderer 精確結果（並支援多層巢狀遞迴查詢與崩潰／逾時回退）。

---

### 決策 3：Pointer Capture、Hover／`MouseLeave` 與游標管理（`CursorManager`）

| 選項 | 做法 | 優點 | 缺點 | 效能／成本 |
| --- | --- | --- | --- | --- |
| **A（2026-12-01 的看法）** | **在 `browser` 建立 `InputRouter` 與 `CursorManager` 統一管理，並新增 `InputEvent::MouseLeave`**：(1) pointer capture 放進 `WebContents`/`InputRouter`（同時涵蓋視窗、`Machopo` 與 CDP `Input.dispatchMouseEvent`），快取目標矩陣供拖出框時換算超界座標；`BrowserView` 同步放寬 capture 至任一按鍵按住（`buttons != 0`）；(2) 新增 `InputEvent::MouseLeave` / `MouseAction::Leave`，指標切換 local root、移入 Chrome UI 或離開視窗時送出，renderer 端清空 `under_mouse`、`last_mouse` 與 `under_mouse_pre_paints` 防止 `recompute_under_mouse` 復活過期 hover／搶游標；(3) `CursorManager` 按 `LocalFrameToken` 快取各 root 最後回報游標，僅當前 hover／capture 目標生效，切換目標立刻套用快取游標（徹底修掉 `A → B → A` 誤判與去重卡死） | 視窗、自動化與 headless 共用同一套狀態機，零行為分歧；根治跨行程 `:hover` 殘留、`recompute_under_mouse` 洩漏與游標競態；子崩潰／detach／swap 集中在一處清理 | 需在 `protocol::input` 新增 `MouseLeave` 並微調 `BrowserView` 改從 `WebContents::cursor()` 取游標 | 每次事件只查小型 `HashMap`（幾筆 local root），幾乎零成本 |
| **B** | **保留 capture 與 cursor 在 `BrowserView`，僅在 `WebContents` 做座標轉送** | 少改 `BrowserView` 介面 | CDP `Input.dispatchMouseEvent` 與 `headless` 無法享有跨行程 capture／cursor；`A → B → A` 與過期 `recompute_under_mouse` 洩漏仍會發生 | 技術債會立刻在自動化測試引爆 |

**細項 3a（指標從父 A 進入子 OOPIF B 時，父 A 的 `<iframe>` `:hover` 處理）**：

- **3a-i（2026-12-01 的看法）**：指標由父 A 進入子 B 時，Browser 對父 A 送 `InputEvent::MouseLeave`、對子 B 送 `MouseMove`（完全對齊 Chromium `RenderWidgetHostInputEventRouter` 的跨行程實際行為：先送 `kMouseLeave` 清掉父端舊元素 `:hover`，不新增額外父端「偽 hover `<iframe>`」通道，實作最乾淨且與 Chrome 實機表現一致）。
- **3a-ii**：另新增 `RendererMsg::SetRemoteFrameHovered(Option<RemoteFrameToken>)`，讓父頁 CSS `iframe:hover` 在指標位於 OOPIF 內容區內時也保持生效（同進程 iframe 規範上 `iframe:hover` 會匹配，但多一則跨行程狀態同步訊息與清理邏輯）。

**對照 Chromium**：Chromium `RenderWidgetHostInputEventRouter` 在指標切換 `RenderWidgetHostViewBase` 時送 `kMouseLeave` 給離開的 view、`kMouseMove` 給進入的 view，並以 `content::CursorManager` 按 view 快取游標。

---

### 決策 4：跨行程滾輪分派、Scroll Bubbling 與 `InputEventAck` 擴充

| 選項 | 做法 | 優點 | 缺點 | 效能／成本 |
| --- | --- | --- | --- | --- |
| **A（2026-12-01 的看法）** | **擴充 `RendererHostMsg::InputEventAck` 攜帶 `Option<WheelScrollOutcome>`（`Consumed` vs `Unconsumed { remaining: PointF }`），由 `InputRouter` 沿 `FrameTree::parent` 逐層冒泡**：`compositor::scroll_from` 與 `renderer::ScrollState::wheel` 直接回傳原本已算出的剩餘 `rest: PointF`；被 `wheel` listener `preventDefault()` 取消者回報 `Consumed` 阻止冒泡；未消耗的 `remaining` 轉成 `ScrollDelta::Pixels` 送交父 local root 執行「僅捲動、不重發父端 DOM `wheel`」的冒泡捲動（支援 `C → B → A` 多層嵌套）；並於 `VisualProperties` 同步 `<iframe scrolling="no">` | 完整支援子頁捲到底平滑接力父頁（包含部分消耗剩餘量）、嚴格遵守 `preventDefault()` 不冒泡與不誤發父端 DOM `wheel`、支援多層嵌套與 `scrolling="no"`；複用現有 `rest` 計算 | `CompositorMsg::HandleInputEvent` 需標記該筆 wheel 是否為 bubbled scroll（跳過父端 DOM `wheel` 與避免再命中子 OOPIF） | `InputEventAck` 只多一個小型 `Option`（~12 bytes）；一般未觸底捲動零額外 IPC，觸底才往上一層多 1 次本機轉送 |
| **B** | **僅回傳 `consumed: bool`，只在子頁完全沒移動時把整筆原始 delta 轉給父頁** | 省下 2 個 `f32` | 子頁離底剩 10 px 時一次 100 px 滾輪會丟掉剩餘 90 px，手感卡頓；與 A 實作成本幾乎相同 | 無明顯成本優勢 |

**細項 4a（是否於 `I1` 加入滑鼠滾輪時間窗 latching）**：

- **4a-i（2026-12-01 的看法）**：**暫不加計時器 latching**，每次離散 `MouseWheel` 依當下指標位置命中並向上冒泡（與 machopo 現有單進程 compositor／main thread 滾輪行為完全一致，免除無 `ScrollEnd` 訊號的逾時猜測與自動化測試競態；日後引進觸控板 `GestureScroll` 序列時再一併加入 latching）。
- **4a-ii**：在 Browser 端為離散 `MouseWheel` 加 500 ms 時間窗 latching，鎖定目標 local root。

**對照 Chromium**：Chromium 由 `RenderWidgetHostViewChildFrame::BubbleScrollEvent` 透過 `CrossProcessFrameConnector` 把未消耗的 `GestureScrollUpdate`（非 DOM `wheel`）沿 frame tree 向上冒泡給父 `RenderWidgetHostView`。

---

### 決策 5：Per-`LocalFrameToken` `input_in_flight` 追蹤與 `headless.rs` 多 Sink Ack

| 選項 | 做法 | 優點 | 缺點 | 效能／成本 |
| --- | --- | --- | --- | --- |
| **A（2026-12-01 的看法）** | **由 `WebContents` / `InputRouter` 按 `LocalFrameToken` 追蹤所有 in-flight 輸入（含 `ASK` 排隊與滾輪冒泡接力），結算後發出聚合的 `ContentsEvent::InputEventAck { sink, frame_token }`**：(1) 驗證每個 `RendererHostMsg::InputEventAck` 確屬該 `local_root`（防惡意子行程偽造 ack 提前歸零）；(2) 子 local root 崩潰／detach／swap 時立刻結算其名下所有 pending input 並發出 `ContentsEvent::InputEventAck`，永不掛死自動化；(3) 滾輪冒泡移轉至父 local root 時維持 in-flight 不中斷；(4) `BrowserView` 折疊原始 ack 轉出聚合事件，`headless.rs` 以聚合 ack 計數並改用既有多 root `request_visual_state` 收斂（不再拿子 sink token 比主 sink `drawn_token`），同時讓 `request_idle_frame()` 涵蓋收過輸入的活著子 local root | 徹底根治子崩潰掛死、跨 sink token 誤比、`headless.rs` 漏計子 ack 與惡意偽造 ack 四個結構性問題；與 RFC 0144 第 3 段的 `ContentsEvent::VisualStateReady` 模式完全一致 | 需更新 `headless.rs` 與少數直接收 `RendererHostMsg::InputEventAck` 的測試骨架 | 僅維護小型 `VecDeque`/`HashMap`（平常僅 0–2 筆），零熱路徑負擔 |
| **B** | **維持 `WebContents::input_in_flight: u32`，僅在 `headless.rs` 拿掉 `if is_main`** | 改動行數較少 | 無法解決子崩潰掛死、冒泡雙計數、惡意偽造 ack 與跨 sink `frame_token` 不可比問題 | 會在多行程測試與自動化中產生必現 hang |

**對照 Chromium**：Chromium 每個 `RenderWidgetHostImpl` 各有獨立的 `InputRouterImpl` 追蹤自身 in-flight 事件並在 `RenderProcessGone`／view 銷毀時回收，再由上層 `RenderWidgetHostInputEventRouter` 統一協調。

---

### 測試

- **第 1 段（`paint`、`compositor`、`protocol::viz`、`viz`、`browser` 單元與安全測試 + mutation test）**：
  - `PrePaint::walk` 驗證無 `overflow: hidden` 的圓角遠端 `<iframe>` 產生 `InnerClip`；`paint` 驗證 `pointer-events: none`、透明上層遮罩、圓角／`clip-path` 的 `ASK` 標記；
  - `compositor::LayerTreeHostImpl` 驗證 `opacity: 0` 仍產出 `HitTestRegion`、即時捲動與 sticky 更新座標；
  - `protocol::viz` 與 Browser IO thread `SinkAuth` 驗證 `MAX_HIT_TEST_REGIONS` 上限與拒絕未授權 `FrameSinkId`（`BadMessage` 終結父行程）、放行剛撤銷在途幀；
  - `viz::HitTestAggregator` + `HitTestQuery` 驗證 2 層（headless）與 3 層（`BrowserView`）聚合、`scale`/`rotate`/`skew` 2D 反矩陣、奇異矩陣 `scale(0)` 不 panic、多層嵌套 `A → B → C` 與 `A → B → A`、fallback surface 與 `ASK` 旗標傳遞。
- **第 2 段（`dom_api`、`renderer`、`browser`、`shell` 雙模式整合測試 + mutation test）**：
  - In-process + 真實 multi-process 雙模式：跨站 `<iframe>` 點擊、雙擊、右鍵、中鍵開新分頁、`scale(2)` / `rotate(45deg)` / `opacity: 0` / `overflow: auto` 捲動後點擊；
  - `ASK` 精確解析：`border-radius: 50%` 邊角外命中父頁、內命中 OOPIF；`clip-path` 與透明上層按鈕精確分派；`<iframe style="pointer-events: none">` 與 `<div style="pointer-events: none">` 穿透；
  - Hover 與 `MouseLeave`：父 A ↔ 子 B ↔ 兄弟 B2 與離開視窗正確觸發 `mouseout`/`mouseleave`、`recompute_under_mouse` 不再復活過期 `:hover` 或搶游標；
  - Pointer capture：OOPIF 內按下左／右鍵拖出 `<iframe>` 與視窗邊界仍送給原 OOPIF（含負座標），放開即釋放；
  - `CursorManager`：父／子／`A → B → A` 孫子游標即時切換、同游標回切不因去重卡住、背景導覽不搶游標；
  - 韌性：子 OOPIF 於 `ASK` 查詢中或事件 in-flight 期間崩潰／detach／swap，自動化與 `input_in_flight` 立刻結算不掛死，惡意子行程偽造 `InputEventAck` 不影響主行程。
- **第 3 段（跨行程滾輪冒泡、全體回歸與真視窗情境 + mutation test）**：
  - OOPIF 內滾輪捲動（compositor 快速路徑與主執行緒慢速路徑）→ 捲到底平滑接力捲動父頁（含部分消耗剩餘量與 `C → B → A` 三層冒泡）；
  - 子頁 blocking `wheel` `preventDefault()` 嚴格阻止冒泡，passive `wheel` 照常捲動與冒泡；`<iframe scrolling="no">` 直接冒泡父頁；確認父頁不會因冒泡被錯誤觸發 DOM `wheel` 事件；
  - CDP `Input.dispatchMouseEvent`（真實 `machopo --remote-debugging-pipe --headless --site-per-process`）點擊與滾輪 OOPIF；
  - 預設模式全體 `cargo test --workspace`、`reftest`、`scenarios`、真視窗 `scenarios --window` 零回歸。

### 分階段

1. **第 1 段：Hit Test 資料管線與 Viz 聚合底座**
   - `paint`（遠端 `<iframe>` `replaced` 補齊、`hittable` 與遮擋／非規則裁切 `ASK` 摘要）、`protocol::viz`（`HitTestRegionList` / `AggregatedHitTestRegion` / 上限檢查）、`compositor`（`LayerTreeHostImpl` 產出 `HitTestRegionList`）、`browser` IO thread（`SinkAuth` 驗權）、`viz`（`HitTestAggregator`、`HitTestQuery`、`Display` 快照回呼）。
2. **第 2 段：Browser `InputRouter`、非同步 `ASK`、Capture／`MouseLeave`／`CursorManager` 與多 Sink Ack**
   - `protocol::{input, renderer}`（`MouseLeave`、`HitTestAt` / `HitTestResult`）、`dom_api`（`MouseAction::Leave`、遠端 `<iframe>` 行為修正）、`renderer`（`HitTestAt`、`MouseLeave` 清 `last_mouse`/`under_mouse_pre_paints`）、`browser::input_router`（路由、`ASK` 排隊遞迴、capture、`CursorManager`、per-`LocalFrameToken` `input_in_flight`）、`shell`（`BrowserView`、`AutomationSession`、`headless.rs`）。
3. **第 3 段：跨行程滾輪分派、Scroll Bubbling、端對端矩陣與文件收尾**
   - `WheelScrollOutcome`、`compositor::scroll_from` 與 `renderer::ScrollState::wheel` 回傳剩餘 delta、`VisualProperties::scrolling_disabled`、`InputRouter` 多層冒泡（`C → B → A`）、真實 multi-process 與 CDP 測試、文件定稿與全體回歸。

## 缺點

- **每幀多一份小型 `HitTestRegionList`（僅在含跨行程子 frame 時）**：增加少量序列化與 Viz 聚合工作（預設模式或無 OOPIF 頁面可完全省略，零成本）。
- **遇 `ASK`（圓角／`clip-path`／重疊元素）須經一次非同步主執行緒往返**：與 Chromium 相同，當事件落於非規則區域時輸入延遲受父主執行緒負載影響，需排隊保序並在目標崩潰或超時時安全回退。
- **過渡期雙軌分支延續至 `T1`**：`--site-per-process` 切換為預設前，單進程同行程 `<iframe>` 仍走既有的 `dom_api::EventHandler::pass_to_subframe`，與跨行程 `InputRouter` 並存。

## 理由和其他做法

- 採 `HitTestRegionList` + Viz `HitTestAggregator` + Browser `HitTestQuery` + 非同步 `HitTestAt` 精確回退，是唯一能同時兼顧「compositor 捲動零失步」、「`opacity: 0`／`pointer-events: none`／透明遮罩正確性」、「`G1` 任意 2D 矩陣反投影」與「Browser/Viz 安全邊界」的做法；各子問題替代方案已列於決策 1 至 5，完整實碼對照見 `details.md`。

## 先例

- **Chromium / Blink / Viz**：`cc::LayerTreeHostImpl::BuildHitTestData`、`viz::HitTestRegionList`、`viz::HitTestAggregator`、`viz::HitTestQuery`、`viz::mojom::InputTargetClient::FrameSinkIdAt`、`content::RenderWidgetHostInputEventRouter`、`content::RenderWidgetTargeter`、`content::CursorManager`、`RenderWidgetHostViewChildFrame::BubbleScrollEvent` / `CrossProcessFrameConnector::BubbleScrollEvent`。
- **machopo 內部**：[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖、`G1` [RFC 0137](../0137-layer-transforms/README.md)（`gfx::Transform` 2D 矩陣）、`F1` [RFC 0142](../0142-oopif-frame-tree/README.md)（跨行程 `FrameTree`）與 `F2` [RFC 0144](../0144-oopif-compositing/README.md)（`EmbedToken`、`SinkAuth`、`FrameSinkHierarchy`、單一 `Layer::Surface`、`ContentsEvent::FrameTokenChanged`）。

## 已決定的事項

2026-12-01 確認全部 5 項核心設計（決策 1 至 5）：

1. **決策 1：選 A（細項 1a-i + 1b-i）——`compositor` 隨幀產出 `HitTestRegionList` → IO thread `SinkAuth` 驗權 → Viz `HitTestAggregator` 聚合扁平前序 `AggregatedHitTestRegion` 快照 → Browser `HitTestQuery` 查詢**。
   - 選什麼：`LayerTreeHostImpl` 於 `generate_compositor_frame` 時直接由 `LayerTreeImpl` + `PropertyTrees`（含即時捲動、sticky，且不受 `opacity == 0` 繪製剔除影響）產出 `Option<HitTestRegionList>`（無跨行程子 surface 時送 `None` 零開銷）；IO thread `SinkAuth` 驗 `MAX_HIT_TEST_REGIONS` 上限、有限值與子 `FrameSinkId` 授權（未授權即 `BadMessage`）；**1a-i**：`HitTestRegionList` 與 `AggregatedHitTestRegion` 全程採物理像素（對齊 `CompositorFrame` / `SurfaceAggregator`，`HitTestQuery` 入口乘 root DSF、命中後除目標 DSF）；**1b-i**：於 `Display::draw_and_swap` 完成後同步執行 `HitTestAggregator::aggregate`，有變化才推送 `Arc<[AggregatedHitTestRegion]>` 快照給 Browser UI，確保命中樹嚴格對應最新畫出的畫面與主頁 fallback active surface，並統一支援 3 層視窗與 2 層 headless 以 `tab_sink` 為起點查詢。
   - 不選什麼：不選由父 main thread 上報幾何表給 Browser 查詢（B，compositor 快速捲動必失步）；不選 CSS 像素座標（1a-ii，非整數 DSF 可能偏 1 px）；不選每次 `SubmitCompositorFrame` 即重複聚合（1b-ii）。
2. **決策 2：選 A（細項 2a-i + 2b-i）——對非規則裁切與重疊遮擋標記 `ASK`，由 `InputRouter` 排隊呼叫 `RendererMsg::HitTestAt` 問 renderer 精確 `paint::hit_test`**。
   - 選什麼：**2a-i**：當遠端 `<iframe>` 帶圓角／`clip-path`／非軸對齊 clip，或在 `HitTestData` 中有繪製在其後且外框相交的 `hittable` 元素（`pointer-events: none` 不算）時，直接在該 `<iframe>` 的 `HitTestRegion` 加上 `ASK` 旗標（每個跨站 `<iframe>` 維持 1 筆 region、永不膨脹且涵蓋透明 `<div>`）；Browser 遇 `ASK` 排隊送 `HitTestAt` 並驗 `FrameTree::node_of_remote` 歸屬，支援多層遞迴查詢；**2b-i**：等 `HitTestAt` 期間目標崩潰／detach／換行程立刻中止回退不掛死、合併佇列尾端相鄰 `MouseMove` 避免延遲堆積、視窗互動設 200 ms 逾時保險（對齊 Chromium `RenderWidgetTargeter::async_hit_test_timeout_delay_`，自動化／headless 不設短逾時防慢機誤觸）。
   - 不選什麼：不選純靜態矩形近似（B，圓角／`clip-path`／局部透明遮罩會點錯）；不選將每個遮擋元素各自產出獨立 overlay region（2a-ii，複雜度高）；不做 `MouseMove` 合併與逾時保護（2b-ii）。
3. **決策 3：選 A（細項 3a-i + 3b-i）——於 `browser::input_router` 建立統一的 `InputRouter` + `CursorManager` 並新增 `InputEvent::MouseLeave`**。
   - 選什麼：pointer capture、hover 切換與游標管理統一放入 `WebContents`（涵蓋視窗、`Machopo`、CDP `Input.dispatchMouseEvent` 與 `headless`），`BrowserView` 同步放寬 capture 至任一按鍵按住（`buttons != 0`）並於 `pointer_left_window`／移入 Chrome 通知離開；renderer 收到 `MouseLeave` 時清空 `under_mouse`、`last_mouse` 與 `under_mouse_pre_paints` 根治 `recompute_under_mouse` 復活過期 hover／搶游標；`CursorManager` 按 `LocalFrameToken` 快取游標修掉 `A → B → A` 錯判與去重卡住；**3a-i**：指標從父 A 進入子 OOPIF B 時對父 A 送 `InputEvent::MouseLeave`、對子 B 送 `MouseMove`（完全對齊 Chromium 實機行為）；**3b-i**：pointer capture 優先用最新 `HitTestQuery` 即時反矩陣並快取最後有效矩陣作後備，拖出 `<iframe>`／視窗外或 `<iframe>` 暫被捲出視口時仍持續送給被捕獲的 OOPIF 直至 `buttons == 0` 或目標崩潰／detach／swap。
   - 不選什麼：不選將 capture／cursor 留在 `BrowserView` 且不做 `MouseLeave`（B）；不選新增額外父端 `SetRemoteFrameHovered` 通道（3a-ii）；不選目標離開命中樹就中斷 capture（3b-ii）。
4. **決策 4：選 A（細項 4a-i + 4b-i）——擴充 `RendererHostMsg::InputEventAck` 攜帶 `Option<WheelScrollOutcome>`，由 `InputRouter` 沿 `FrameTree::parent` 逐層冒泡未消耗剩餘 delta**。
   - 選什麼：`compositor::scroll_from` 與 `renderer::ScrollState::wheel` 回傳剩餘未消耗 `PointF`、`wheel` listener `preventDefault()` 取消者回報 `Consumed` 阻止冒泡、`VisualProperties` 補上 `scrolling_disabled` 同步 `<iframe scrolling="no">`；**4a-i**：暫不加計時器 latching，每次離散 `MouseWheel` 依當下位置命中並向上冒泡（與單進程一致，日後引進觸控板 `GestureScroll` 時再加 latching）；**4b-i**：冒泡事件標記為 bubbled scroll（跳過父端 `wheel_event_handler_region` 與 DOM `wheel` 派發，絕不在祖先文件重複觸發 `wheel`），但仍走父端 compositor 快速捲動路徑捲動外層容器與父 viewport（遇 non-composited 父容器才交父 main thread 捲動），支援 `C → B → A` 多層嵌套。
   - 不選什麼：不選只回 `consumed: bool`（B，會吞掉部分消耗剩餘量）；不選為離散滾輪加 500 ms 計時器 latching（4a-ii）；不選強制把 bubbled scroll 送進父 main thread（4b-ii）。
5. **決策 5：選 A（細項 5a-i）——Per-`LocalFrameToken` `input_in_flight` 追蹤、聚合 `ContentsEvent::InputEventAck` 與多 root `request_idle_frame()`**。
   - 選什麼：`WebContents`／`InputRouter` 按 `LocalFrameToken` 追蹤每筆 in-flight 輸入（含 `HitTestAt` 排隊與冒泡移轉），核對來源 `local_root` 防惡意子行程偽造 ack，子 local root 崩潰／detach／swap 立即回收並發出聚合 `ContentsEvent::InputEventAck`；`BrowserView::on_contents_event` 折疊原始 ack 轉出聚合事件，`headless.rs` 以聚合 ack 計數並搭配多 root `request_visual_state` 確認 Viz 收幀；**5a-i**：`WebContents::request_idle_frame()` 在 `--site-per-process` 下涵蓋主 root 與本輪曾收過輸入且仍活著、未節流的子 local root，收齊（或目標崩潰／detach 移出）後發出聚合 `ContentsEvent::IdleFrameReady`。
   - 不選什麼：不選維持單一 `u32` 計數器（B，會造成崩潰掛死、冒泡重複計數與跨 sink token 誤比）；不選 `request_idle_frame()` 只問主 root（5a-ii）。

## 待決定

無。

## 之後的可能

- **`I2`**：跨行程 Focus 管理（Browser 維護 `focused_frame`、點擊 OOPIF 時清除他行程舊 focus）、鍵盤事件路由、Tab / Shift+Tab 跨行程穿梭、跨 frame 選取清除與 IME。
- **`T1`**：WebDriver 跨行程 `SwitchToFrame` 與自動化元素座標統一換算、`--site-per-process` 切換為預設。
- **平滑觸控板捲動與 Latching**：日後若引入 `GestureScrollBegin`/`Update`/`End`，可直接在 `InputRouter` 加上 scroll latching 狀態機。

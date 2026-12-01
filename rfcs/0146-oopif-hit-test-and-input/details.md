# RFC 0146 細節：跨行程 Hit Test、指標與滾輪現況盤點與邊界矩陣

本份記錄 2026-12-01 針對 `main`（`72911327`）進行的逐檔實碼盤點，支撐 `README.md` 的五項設計選擇與三階段切分。

## 1. 現有 Hit Test、捲動與 `RemoteFrame` 實碼對照

### 1.1 `crates/paint/`
- **`HitTestData`（`crates/paint/src/lib.rs`）**：`Painter::push_hit` 在 `self.hit_testable` 為真時記錄每個 `hittable`（`style.is_visible() && style.pointer_events != PointerEvents::None`，不排除 `opacity == 0`）元素的 border box、行內 run 與本地子 frame 的 `document_canvas`。Debug build 的 `hit_test::assert_recorded` 確保 `HitTestData` 與 `Walker`（逆繪製序精確走訪）完全一致。
- **`frame_attribution_region`（`crates/paint/src/hit_test.rs`）**：目前只涵蓋 `pre.child_frames`（本地子 frame），對處於圓角 clip、`clip-path` 或非軸對齊 transform/clip 下的子 frame 已有標記 `masked = true` 的現成邏輯，且已實作「找出繪製在子 frame 之後、覆蓋到其外框的外層元素」走訪——這套模式可直接擴充／複用來替 `RemoteFrame` 標記 `ASK`（`kIrregularClip`／`kOverlappingRegion`）。
- **盤點發現的既有缺口**：
  - `PrePaint::walk`（`crates/paint/src/lib.rs`）判斷 `replaced` 時只檢查 `object_rect.is_some() || svg.is_some() || context.child_frames.contains_key(&n)`，未包含遠端 `<iframe>`；當 `<iframe style="border-radius: 30px">` 未額外寫 `overflow: hidden` 時不會產生 `NodeRole::InnerClip`。在 `PrePaintContext` 傳入遠端 frame 集合即可同時修好圓角裁切與標記 `HitTestData`。
  - `Painter::contents` 發出 `DisplayItemKind::RemoteFrame` 時只看 `style.is_visible()`，未記錄 `hittable`（`pointer-events: none`）；`HitTestRegionList` 必須檢查 `hittable` 避免將事件送進 `pointer-events: none` 的跨站 `<iframe>`。
  - `paint::hit_test` 遇到 `RemoteFrame` 時因 `pre.child_frame` 為 `None` 而落回父頁 `<iframe>` 元素。

### 1.2 `crates/compositor/`
- **`LayerTreeHostImpl::generate_compositor_frame`（`crates/compositor/src/layer_tree_host_impl.rs`）**：
  - `drawn_effects` 會跳過 `opacity == 0.0` 的 `EffectNode` 及其底下的 `Layer::Surface`，因此 `CompositorFrame` 裡完全沒有 `opacity: 0` OOPIF 的 `Material::Surface` quad；`HitTestRegionList` 必須從 `LayerTreeImpl` + `PropertyTrees`（而非 `CompositorFrame::DrawQuad`）建構，才能保留 `opacity: 0` 的命中能力。
  - `content_to_document` 與 `drawn_offsets(tree)` 已具備即時 compositor 捲動位移、fixed 固定偏移與 sticky 位移計算；於 `generate_compositor_frame` 當下產出 `HitTestRegionList` 可保證 compositor-only 滾輪捲動時命中座標與畫面嚴格同步。
- **`InputHandler` 與 `scroll_from`（`crates/compositor/src/input_handler.rs`、`layer_tree_host_impl.rs`）**：
  - `MouseMove`/`MouseDown`/`MouseUp`/`Key` 一律回 `DidNotHandle { cancelable: true }` 交給 main thread。
  - `MouseWheel` 命中 `main_thread_scroll_hit_test_region` 或 `wheel_event_handler_region`（含 `document_not_drawn()`）時送 main thread；否則由 `scroll_from` 沿 `ScrollTreeNode::parent` 捲動各容器與 viewport。`scroll_from` 內部已有 `mut rest: PointF` 追蹤剩餘 delta，但目前只回傳 `bool` 而丟棄 `rest`。
- **`PropertyTrees::clips_contain`（`crates/compositor/src/property_trees.rs`）**：目前只檢 `rect` 與 `paths`，忽略 `ClipNode::radii`；配合 `ASK` 標記交給父端精確 `paint::hit_test`（支援 `rrect.contains` 與 `clip.paths`）可確保邊角零誤差。

### 1.3 `crates/viz/` 與 `crates/protocol/src/viz.rs`
- **`SurfaceAggregator`（`crates/viz/src/surface_aggregator.rs`）**：
  - 已透過 `SurfaceManager::allows_embed` + `latest_for_token` 對所有 embedder（含 `BrowserView` 與 headless root）零例外驗證 `FrameSinkHierarchy` 與 128-bit `EmbedToken`。
  - 當父 `Material::Surface` 位在獨立離屏 pass（`filter`、`opacity`、`ClipPath`、`AxisAlignment` render surface）時，總變換為外層 `Material::RenderPass` quad 矩陣乘上子 `quad_to_target_transform` 與 `translate(rect.x, rect.y)`；`HitTestAggregator` 直接以 `HitTestRegionList` 的 local-to-surface 矩陣逐層相乘（不依賴 pass 合併策略），反而更單純且同時涵蓋 `opacity: 0`。
- **3 層 vs 2 層 Hierarchy**：
  - 視窗／Automation 模式：`BROWSER_FRAME_SINK (0, 1)` → Tab main sink → Child OOPIF → Grandchild OOPIF。`BrowserView::hit_test` 先處理 Chrome UI、浮動側邊欄與 popup，傳給 `WebContents::forward_input_event` 的已是 **tab-local CSS 座標**。
  - Headless 模式：Display root 直接是 `web_contents.frame_sink_id()`，無 `BROWSER_FRAME_SINK` 層。
  - 因此 `HitTestQuery` 只要能以任意 `tab_sink`（在聚合前序樹中找到該 `tab_sink` 節點作為子樹根，再依其 `child_count` 遍歷）做查詢，視窗、Automation、Headless 三種模式就能完全共用同一套程式碼。
- **回傳通道**：`Display` 在視窗模式跑在 `VizCompositorThread`（`crates/viz/src/thread.rs`），在 headless 模式跑在主執行緒迴圈（`crates/shell/src/headless.rs`）。透過 `Display` 註冊回呼（同 `BeginFrameObserver`，屬 Browser–Viz 同行程白名單，須同步登記於 `scripts/sanity.py` 的 `PROTOCOL_ALLOWED`）推送 `Arc<Vec<AggregatedHitTestRegion>>`（或按 root sink 分發）給 Browser UI 執行緒，兩模式皆可共用。

### 1.4 `crates/browser/`、`crates/renderer/`、`crates/dom_api/` 與 `crates/shell/`
- **端對端現況與 6 個必須修補的熱點**：
  1. **`WebContents::forward_input_event`（`crates/browser/src/web_contents.rs`）**：目前只增單一 `input_in_flight: u32` 並寫死送給 `self.main_handle()`；收到任何來源的 `InputEventAck` 都直接遞減而不核對 `local_root`；子 OOPIF 崩潰（`renderer_gone_for`）、detach（`teardown_removed_nodes`）或換行程（`finish_speculative_promotion`）皆未清理該 local root 名下的 in-flight 計數。
  2. **`EventHandler` 與 `recompute_under_mouse`（`crates/dom_api/src/input.rs`、`crates/renderer/src/render_thread/documents.rs`）**：目前沒有 `MouseLeave`；`EventHandler::last_mouse` 與 `LocalRootWidget::under_mouse_pre_paints` 一旦設值便永不清除。當指標離開 OOPIF 後，只要 OOPIF 內有版面或動畫更新觸發 `update_document_rendering` → `recompute_under_mouse()`，就會拿過期座標復活 `:hover` 並送出過期 `SetCursor` 搶走游標。
  3. **`BrowserView` 游標與 capture（`crates/shell/src/browser_view.rs`）**：
     - `SetCursor` 僅比對 `renderer_id() == renderer`，丟棄所有跨行程子 frame 游標，且在 `A → B → A` 同行程孫子場景會誤把 `A2` 當成主頁而覆寫游標。
     - `LocalRootWidget::set_cursor` 會對重複游標去重，若 Browser 不按 `LocalFrameToken` 快取游標（`CursorManager`），`A (Hand) → B (IBeam) → A (Hand)` 會永久卡在 `IBeam`。
     - `BrowserView::captured` 僅捕獲 `MouseButton::Left`，且 `pointer_left_window`／移入 `Target::Chrome` 均不發 `MouseLeave`。
     - `AutomationSession` 的 `Input.dispatchMouseEvent` 直接呼叫 `WebContents::forward_input_event`，繞過 `BrowserView::captured`。
  4. **`BrowserView::on_contents_event` 過濾子 Ack（`crates/shell/src/browser_view.rs`）**：子 local root 回來的 `InputEventAck` 未進 `delivered`（目前意外靠 `delivered.is_empty()` 呼叫 `session.sync()` 才剛好醒來）。改為由 `WebContents` 發出聚合的 `ContentsEvent::InputEventAck` 即可徹底收斂。
  5. **`headless.rs` 多 Sink Ack（`crates/shell/src/headless.rs`）**：原本寫死 `RendererHostMsg::InputEventAck if is_main` 且將 `acked_frame` 與主 sink `drawn_token` 比較，導致輸入打進 OOPIF 時必超時或跨 sink 比較錯誤。
  6. **`<iframe scrolling="no">` 跨行程同步**：同進程由 `FrameView` 讀父 DOM 屬性設 `user_scrollable = false`，跨行程須透過 `VisualProperties::scrolling_disabled` 傳遞給子 local root。

## 2. 跨行程輸入邊界案例矩陣

| 情境 | 預期行為 | 關鍵機制 |
| --- | --- | --- |
| 一般跨站 `<iframe>` 點擊／懸停／中鍵開分頁 | 同步快路徑零往返命中子行程，座標扣掉 `<iframe>` content box 原點 | `HitTestQuery` 2D 反投影 |
| `<iframe style="border: 10px solid; padding: 10px">` 點在邊框／padding | 命中父頁 `<iframe>` 元素，不進子行程 | `HitTestRegion::rect` 只含 content box |
| `<iframe style="transform: scale(2) rotate(45deg)">` | 座標經完整 2D 反矩陣換算到子 viewport CSS 座標 | `gfx::Transform::inverse()` |
| `<iframe style="transform: scale(0)">` | 不可逆矩陣安全跳過不 panic，事件落回父頁 | `Transform::inverse()` 回 `None` |
| `<iframe style="opacity: 0">` | 仍可點擊／懸停／捲動 | `HitTestRegionList` 建於 `LayerTreeImpl`（不套用 `drawn_effects` 剔除） |
| `<iframe style="pointer-events: none">` | 穿透至父頁下層元素，不送子行程 | `paint` 依 `hittable` 標記不產出可命中 region |
| 上層 `<div style="pointer-events: none">` 蓋在 `<iframe>` 上 | 穿透至 OOPIF | `HitTestData` 排除 `pointer-events: none` |
| 上層透明無背景 `<div>`（`pointer-events: auto`）蓋住一半 `<iframe>` | 被蓋住一半命中父頁 `<div>`，露出另一半命中 OOPIF | `HitTestData` 標記 `ASK` → `HitTestAt` 精確判定 |
| `<iframe style="border-radius: 50%">` 或 `clip-path: polygon(...)` | 裁切區外命中父頁，裁切區內命中 OOPIF | 補齊 `InnerClip` + `ASK` → `HitTestAt` |
| 父頁 `overflow: auto` 或主頁 compositor 快速捲動後立刻點擊 | 命中捲動後的新位置無飄移 | `HitTestRegionList` 於 `generate_compositor_frame` 用即時 `self.scroll` 計算 |
| 指標由父 A 移入 OOPIF B，或由 B 移回 A／移出視窗 | 離開方收到 `MouseLeave`，發 `mouseout`/`mouseleave` 並清空 `:hover`/`last_mouse` | `InputEvent::MouseLeave` + `EventHandler::mouse_leave` |
| 在 OOPIF B 內按下滑鼠並拖曳至 B 外／視窗外再放開 | 全部 `MouseMove`/`MouseUp` 持續送給 B（帶超界座標），放開釋放 capture | `InputRouter::mouse_capture_target` + 快取矩陣 |
| 指標 `A (Hand) → B (IBeam) → A (Hand)` 與 `A → B → A2` 游標 | 立即恢復正確游標且 `A2` 不誤蓋 `A` | `CursorManager` 按 `LocalFrameToken` 快取與過濾 |
| OOPIF 內滾輪捲到底／部分消耗剩餘量／`C → B → A` | 剩餘 delta 沿 `FrameTree::parent` 逐層冒泡捲動父頁，不重發父端 DOM `wheel` | `WheelScrollOutcome::Unconsumed { remaining }` + bubbled wheel |
| OOPIF 內 blocking `wheel` 呼叫 `preventDefault()` | 既不捲動子頁也不冒泡捲動父頁 | `WheelScrollOutcome::Consumed` |
| `<iframe scrolling="no">` 跨站 OOPIF 收到滾輪 | 子頁不捲動 viewport，完整 delta 冒泡給父頁 | `VisualProperties::scrolling_disabled` |
| 惡意父 renderer 送超大 `HitTestRegionList` 或塞未授權他分頁 `FrameSinkId` | Browser IO thread 立刻 `BadMessage` 終結父行程，Viz 亦依 `FrameSinkHierarchy` 拒絕 | `MAX_HIT_TEST_REGIONS` + `SinkAuth` + `SurfaceManager::allows_embed` |
| 子 OOPIF 於 `ASK` 解析中或事件 in-flight 途中崩潰／detach／swap | 立刻清 capture／cursor／in-flight 並發出 `ContentsEvent::InputEventAck`，絕不掛死 | per-`LocalFrameToken` in-flight 追蹤 |

## 3. 與平行軌道 `S1`／`G`／`X` 的衝突分析

- **`S1`（跨行程 Script／`RemoteDOMWindow`／`MessagePort`／跨行程 `load`）**：主要動 `dom_api`（window proxy / message）、`dom_js`、`bindings`、`browser` 導覽／訊息轉發；與 `I1`（`paint`、`compositor`、`viz`、`browser::input_router`、`dom_api::input`、`shell`）交集極低，僅在 `crates/browser/src/web_contents.rs` 與 `crates/protocol/src/renderer.rs` 有零星欄位重疊，完全適合雙機平行。
- **`G`（RFC 0140）與 `X`（RFC 0145）**：幾乎零檔案交集。

# RFC 0235 細節：現況盤點、方案比較與驗收清單

本文件補充 `README.md` 的程式碼盤點細節、替代方案比較與 WPT／測試對應清單。

## 1. 現有程式碼盤點

### 1.1 Session History 與導覽（階段 1）

- **`crates/browser/src/navigation_controller.rs`**：
  - `SavedHistoryState` 存於 `OriginBound<SavedHistoryState>` 中，含 `state`、`blobs`、`manual_scroll_restoration: bool`，目前沒有捲動偏移欄位。
  - `enforce_state_budget_to` 在單分頁 `saved_bytes()` 超過 64 MiB 時，從距 `current` 最遠者起整筆設為 `item.saved = None`。若直接將 `scroll_offset` 放進 `SavedHistoryState` 而不分開淘汰，大 state 頁面被縮減預算時會連帶遺失 8 bytes 的捲動位置；因此應只清空 `state`/`blobs`，保留 `manual_scroll_restoration` 與 `scroll_offset`。
  - `loaded_back` 與 `loaded_again` 於跨源重用時會清掉 `saved`，確保跨源不洩漏捲動位置。
  - `frames_to_navigate` 與 `item_for_new_child_frame` 已處理同文件／跨文件與子 `<iframe>` 歷史還原派送。
- **`crates/browser/src/web_contents.rs` 與 `crates/browser/src/render_process_host.rs`**：
  - 主框架跨行程導覽（`swap_renderer`）沒有 speculative host，會在送出 `Unload`/`DestroyLocalRoot` 之前先呼叫 `replaced.unload()`（`Forwarding::Nothing`）或將舊 local root 移入 `retired_roots`。
  - 子框架跨行程升格（`finish_speculative_promotion`）也會立刻將舊子 frame token 標為 retired。
  - 因此舊文件必須在存活期間透過類似 Chromium `UpdateState` 的主動同步機制上報捲動偏移，並於發起導覽與同行程覆蓋前即時 flush。
- **`crates/protocol/src/renderer.rs`**：
  - `HistoryEntryParams` 隨 `CommitNavigation` 與 `CommitSameDocumentNavigation` 送往 renderer；目前 `#[derive(PartialEq, Eq, MaxWireLen)]`，加入 `Option<PointF>` 需改為 `PartialEq`（不含 `Eq`）且保持完全有界（零 `legacy_unbounded`）。
  - `RendererHostMsg::UpdateState { frame, manual_scroll_restoration }` 已走 `BadMessageReason::StateOfUnknownFrame`（對 `Retired`/`Speculative` 靜默吸收），擴充或比照加入 `Unverified<PointF>` 最自然。
- **`crates/dom_api/src/history.rs`、`crates/dom_api/src/document_loader.rs` 與 `crates/renderer/src/frame_view.rs`**：
  - `traverse_within_document` 目前在 `popstate` 後僅於 `!manual && fragment.is_some()` 呼叫 `scroll_to_fragment`（使用呼叫前參數 `manual` 而非 `popstate` 後的最新狀態），且延後到下次 layout，無法保證於 `hashchange` task 前完成。
  - `document_loader::content_loaded` 在 `DOMContentLoaded` 後無條件做 `scroll_to_fragment`，未檢查 `manual_scroll_restoration`。
  - `check_completed` 於解析與樣式表完成後即觸發首次 layout（早於圖片／字型完成），因此跨文件歷史還原必須保留待還原目標跨多次 layout 嘗試，直到達成目標、`window.load` 完成、或使用者／script 主動捲動。

### 1.2 平滑捲動與 `scrollend`（階段 2）

- **CSS 與 DOM 現況**：
  - `crates/computed_style/src/lib.rs` 已有 `ScrollBehavior::{Auto, Smooth}`（位於 `RareStyle::scroll_behavior`），`crates/css/src/properties.rs` 已完成解析、序列化與動畫插值，僅 `layout` 與捲動路徑尚未讀取。
  - `crates/dom_api/src/scroll.rs` 的 `check_behavior` 驗證 `"auto" | "instant" | "smooth"` 後丟棄；`crates/dom_api/src/interfaces.rs` 已有 `ScrollToOptions`、`ScrollIntoViewOptions` 與 `Window`/`Document`/`HTMLElement`/`SVGElement` 的 `onscrollend`，僅缺 `VisualViewport.onscrollend`。
- **Compositor 與輸入現況**：
  - `crates/protocol/src/input.rs` 已區分 `ScrollDelta::Lines`（滑鼠離散滾輪，預設 `PIXELS_PER_LINE = 40.0`）與 `ScrollDelta::Pixels`（精確觸控板與自動化輸入）。
  - `crates/shell/src/window.rs` 接收 `winit::event::WindowEvent::MouseWheel { delta, phase, .. }`，目前丟棄了 `phase: TouchPhase`。
  - `crates/compositor/src/proxy_impl.rs` 已有 `BeginFrameArgs { sequence, frame_time, interval_ms }` 與 `CompositorRunner::run` 的 `recv_deadline` 排程迴圈，但尚未掛載 compositor 動畫 tick。
  - `crates/compositor/src/synced_scroll_offset.rs` 的四段式 `SyncedScrollOffset`（`base` / `reflected` / `after` / `unsent`）天然支援 compositor 逐幀推進 `scroll_by` 並與主執行緒 `push_from_main` 對帳。
  - `crates/paint/src/layerize.rs` 僅將 `user_can_scroll() && can_be_layer(...)` 的容器升為 composited layer，`overflow: hidden` 不升層，因此程式化平滑捲動必須在 `FrameView` 保留共用曲線的主執行緒退路。

### 1.3 Overlay 捲軸（階段 3）

- **Property Trees 與 Metadata**：
  - `crates/paint/src/property_trees.rs` 的 `paint::ScrollNode` 已有完整 `container: RectF`（padding box）、`border_box: RectF`、`overflow_clip: ClipNodeId`、`effect: EffectNodeId`、`contents: SizeF`、`user_scrollable_x/y`。
  - `crates/compositor/src/property_trees.rs` 的 `compositor::ScrollTreeNode` 尚未攜帶 `container`、`overflow_clip`、`effect` 與方向，須透過 `crates/renderer/src/compositing.rs` 補齊。
- **Viz Quad 能力**：
  - `crates/protocol/src/viz.rs` 的 `SharedQuadState` 已有 `quad_to_target_transform`、`clip_rect`、`rounded_clip: Option<RRectF>`、`opacity: f32`，`Material::SolidColor` 已在 `crates/viz/src/wgpu_renderer.rs` 套用反鋸齒 `rounded_clip_coverage` 與 `opacity` 乘法，無需新增任何 Viz shader 或 GPU 貼圖。
- **滑鼠捕獲與路由**：
  - `crates/shell/src/browser_view.rs`（`captured: Option<Target>`）與 `crates/browser/src/input_router.rs`（`mouse_capture: Option<MouseCapture>`）在首次 `MouseDown` 即鎖定目標分頁與 `LocalFrameToken`，直到 `buttons == 0` 的 `MouseUp` 才釋放，因此 `ProxyImpl` 攔截捲軸上的 `MouseDown`／`MouseMove`／`MouseUp` 即可天然獲得跨 Chrome 與跨 OOPIF 拖曳捕獲。
  - 需注意 `BrowserView::pointer_left_window()` 會送 `InputEvent::MouseLeave` 但不釋放 `captured`，故 `ProxyImpl` 拖曳中收到 `MouseLeave` 不應取消拖曳。

## 2. 設計方案詳細比較

### 2.1 捲軸繪製層級（決策 1）

| 面向 | 1A：Compositor 原生 Overlay（建議） | 1B：Paint Tile + 主執行緒互動 | 1C：Classic 佔位 15 px |
| --- | --- | --- | --- |
| 捲動／淡出成本 | 僅更新 1–2 個 `SolidColor` quad，0 tile raster | 每幀重畫並上傳邊緣 tiles | 視實作同 1A 或 1B |
| JS 忙碌時可否拖曳 | 可以（60/144 Hz 不卡頓） | 卡死 | 視實作 |
| 對既有 WPT／reftest 影響 | 零（0 px layout 寬度＋靜止隱藏） | 需額外隱藏才能零影響 | 大量 `clientWidth`/`vw`/截圖回歸 |
| 大圓角容器裁切 | 單一 `rounded_clip` 用於膠囊，靠內縮 margin 避讓 | 天然跟隨容器 clip | 同左 |
| Chromium 對照 | `cc::SolidColorScrollbarLayerImpl` | 非主流 | Windows/Linux 傳統主題 |

### 2.2 平滑捲動引擎（決策 2）

| 面向 | 2A：Compositor 為主＋主執行緒退路（建議） | 2B：全主執行緒 |
| --- | --- | --- |
| 滑鼠滾輪抗 JS 阻塞 | 全程在 compositor，JS 忙仍 60/144 Hz | JS 忙即掉幀卡頓 |
| `overflow: hidden` JS 平滑 | 共用純數學曲線走主執行緒退路，免升層 | 天然支援 |
| 觸控板手感 | `Pixels` 維持 1:1 即時，不二次濾波 | 同左 |
| 既有測試穩定性 | 自動化下使用者手勢即時，CSS/JS `smooth` 照規範生效 | 同左 |

### 2.3 歷史捲動採集時機（決策 4）

| 面向 | 4A：主動節流同步＋導覽／`scrollend` Flush（建議） | 4B：主框架 Speculative Host 等 `Unload` |
| --- | --- | --- |
| 跨行程主框架導覽 | 完全支援（`swap_renderer` 切斷轉發前已同步） | 需重構整個 `WebContents` 主框架切換狀態機 |
| Renderer 當掉或無回應 | 仍保留最後一次同步的位置 | 等逾時且遺失 |
| IPC 負擔 | 固定 8 bytes 載荷、500 ms 節流＋停捲一次 | 導覽額外多一次跨行程往返延遲 |
| 記憶體與安全 | 獨立欄位不受 64 MiB state 淘汰；同源隔離＋`Unverified` 驗權 | 同左 |

## 3. 目標 WPT 與驗證清單

以下測試均已收錄於 `tests/wpt/include.txt`，預期隨各階段推進收斂對應 `.ini`：

- **第 1 階段（歷史捲動還原）**：
  - `tests/wpt/metadata/html/browsers/browsing-the-web/history-traversal/scroll-restoration-order.html.ini`
  - `html/browsers/browsing-the-web/history-traversal/persisted-user-state-restoration/scroll-restoration-fragment-scrolling-cross-origin.html`（已於第 1 階段轉綠並移除對應 `.ini`）
  - `tests/wpt/metadata/css/css-scroll-anchoring/history-restore-anchors.html.ini`
- **第 2 階段（平滑捲動與 `scrollend`）**：
  - `tests/wpt/metadata/css/cssom-view/scroll-behavior-smooth-navigation.html.ini`
  - `tests/wpt/metadata/css/cssom-view/` 底下約 17 份 `scroll-behavior-*.ini`、`scrollIntoView-smooth.html.ini`、`smooth-scroll-*.ini`、`interrupt-hidden-smooth-scroll.html.ini`、`overflow-hidden-smooth-scroll-crash.html.ini`
  - `tests/wpt/metadata/dom/events/scrolling/` 底下約 16 份 `scrollend-*.ini`（不含尚未支援的 `scroll-snap`／`overscroll-behavior` 測試）
- **第 3 階段（Overlay 捲軸與綜合驗收）**：
  - `resources/demo.html` 捲動體驗示範區（長頁與內嵌捲動容器、平滑跳轉、`scrollend` 狀態顯示）
  - 新增 `tests/scenarios/` 情境測試並跑 headless 與 `--window` 真視窗截圖驗證。

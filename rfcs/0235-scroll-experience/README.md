# RFC 0235：捲動體驗全面升級（歷史捲動位置還原、平滑捲動與 `scrollend`、Overlay 捲軸）

- 開始日期：2026-12-18
- 狀態：✅ 已完成：2026-12-19
- 細節：`details.md`
- 進度與驗收：`progress.md`

## 摘要

全面升級 machopo 的網頁捲動體驗，在不碰 `crates/css`／`crates/style` 規則引擎、不新增外部 crate、不新增 `unsafe`、不新增 `legacy_unbounded` 的前提下，分三階段補齊三項日常瀏覽核心能力：

1. **Session History 捲動位置還原**：由 renderer 主動節流同步並於捲動結束與導覽前 flush 捲動位置（`Unverified<PointF>` 固定有界欄位），保存於 `FrameNavigationEntry` 的同源隔離獨立欄位（不受 64 MiB `history.state` 淘汰波及）；同文件 Back/Forward 於 `popstate` 之後、`hashchange` 之前依最新 `history.scrollRestoration` 立即還原，跨文件 Back/Forward 與 Reload 採多輪 layout 持續嘗試還原（含子 `<iframe>`），`"manual"` 時同時抑制 `#fragment` 捲動。
2. **平滑捲動動畫與 `scrollend` 事件**：建立純 safe Rust 捲動緩動曲線（對齊 Blink `ScrollOffsetAnimationCurve`，支援中途連續輸入無縫 retarget），由 `compositor` 的 `ScrollAnimator` 在 `ProxyImpl` 以螢幕原生刷新率驅動 composited 容器的離散滑鼠滾輪（`ScrollDelta::Lines`）、鍵盤與程式化平滑捲動；非 composited 容器（如 `overflow: hidden`）共用同一曲線在主執行緒 `FrameView` 退路推進；精確觸控板（`ScrollDelta::Pixels`）、拖曳與歷史還原維持 1:1 即時；同步落地標準 `scrollend` 事件派發（含補上 `VisualViewport.onscrollend`）。
3. **Compositor 原生 Overlay 捲軸**：將 `paint::ScrollNode` 的 padding box、overflow clip、effect 與方向傳入 `compositor::ScrollTreeNode`，由 `LayerTreeHostImpl` 直接產出 `Material::SolidColor` 圓角膠囊 thumb 與 hover 軌道 quad（零 tile raster、零 GPU 貼圖上傳、不佔 layout 寬度），並由 `ProxyImpl` 攔截捲軸上的滑鼠 hover、軌道點擊與 thumb 拖曳（複用現有 `BrowserView::captured`＋`InputRouter::mouse_capture` 跨 Chrome 與跨 OOPIF 拖曳捕獲），實現捲動浮現、閒置自動淡出與主執行緒忙碌時不卡頓的原生捲軸體驗。

## 動機

### 現況與問題

目前在真實視窗開啟長文章、維基百科、GitHub 或技術文件時，有三個最直接影響日常閱讀的捲動缺口：

1. **回上一頁永遠跳回頁首**：`FrameNavigationEntry` 未保存捲動偏移（`crates/browser/src/navigation_controller.rs`），點進連結後按上一頁只能回到文件頂端；同文件歷史遍歷只在有 `#fragment` 時延後到下次 layout 才捲動，不保證落在 `popstate` 之後、`hashchange` 之前；跨文件載入在 `DOMContentLoaded` 後無條件做 fragment 捲動，忽略了 `history.scrollRestoration = "manual"`。
2. **捲動瞬間跳格且 `"onscrollend"` 永遠不來**：`ScrollBehavior::Smooth` 雖已解析存於 `ComputedStyle`，但全系統忽略 `scroll-behavior` 與 `ScrollToOptions.behavior`；滑鼠離散滾輪、鍵盤翻頁與程式化捲動一律瞬間跳格；`Window`/`Document`/`Element` 雖已暴露 `onscrollend` 屬性，系統卻從未派發 `scrollend`，導致依賴它的網頁與近兩打 WPT 測試失敗或逾時。
3. **完全沒有捲軸**：頁面與可捲動容器均不繪製捲軸，使用者無法一眼得知頁面長度與閱讀進度，也無法拖拉快速跳轉。

### 目標

- 上一頁／下一頁／重新整理能依 `history.scrollRestoration` 正確還原主頁與子 `<iframe>` 的捲動位置（含跨行程主框架切換），不破壞 E3 跨源隔離與 64 MiB `history.state` 預算。
- CSS `scroll-behavior: smooth`、JS `behavior: "smooth"`（含 `scrollTop`/`scrollLeft` 與 `#fragment`）及視窗模式下的離散滑鼠滾輪與鍵盤捲動皆以螢幕原生刷新率平滑推進、支援連續輸入平滑接續，且不將 `overflow: hidden` 升成 layer；自動化模式下使用者手勢維持即時以確保測試穩定，顯式 CSS/JS 平滑語意在所有模式皆生效。
- 補齊標準 `scrollend` 事件（含 `Window`、`Document`、`Element` 與 `VisualViewport`），僅於位移真實改變且捲動手勢／動畫結束時派發。
- 主頁 viewport 與 composited 可捲動容器具備零 tile raster、零 layout 寬度侵佔的 Overlay 捲軸（捲動或滑鼠靠近浮現、閒置自動淡出、hover 變寬、點擊軌道翻頁、按住拖曳 thumb），且不影響既有 WPT 與 reftest 截圖基線。

### 要解決的 `docs/limitations.md` 限制

- 「捲動」第 1 條：沒有捲軸：不畫，也不佔 layout 的寬度（改寫為說明目前採 compositor 原生 Overlay 捲軸，不佔 layout 寬度，並保留尚未支援 CSS `scrollbar-*` 與非 composited 特殊容器等剩餘限制）。
- 「捲動」第 3 條：沒有捲動動畫，滾輪和鍵盤都一次跳到位（移除或更新為僅記剩餘限制）。
- 「捲動」第 7 條（Scroll anchoring）：scroll anchoring 持續有效，並驗證與歷史捲動還原的互動（`history-restore-anchors.html`）。
- 「捲動」第 9 條：回上一頁時不恢復捲動位置（刪除該限制）。
- 「Bindings 和 DOM API」`scrollend`：沒有 `scrollend` 事件（刪除）。
- 「Bindings 和 DOM API」`scroll-behavior`：`behavior: 'smooth'`（`ScrollToOptions`、`ScrollIntoViewOptions`）和 CSS 的 `scroll-behavior` 沒有作用：script 的捲動都是 instant（移除平滑無效的描述，僅保留 `scroll-margin`/`scroll-padding`/非標準 Promise/`scroll-snap` 限制）。
- 「事件」Event handler 清單：`scrollend` 不再屬於「從來不分派」清單（自該清單移除 `scrollend`）。
- 「連結導航和 hit testing」第 1、2 條：`history` 的 traversal 與 `scrollRestoration` 時序、`history.back()` 不恢復捲動位置（更新為已支援還原與正確順序，保留無 bfcache 限制）。

### 不在範圍內

- **CSS `scrollbar-width`、`scrollbar-color`、`scrollbar-gutter` 與 `::-webkit-scrollbar` 樣式繪製**：避開與 `crates/css`／`crates/style` 並行工作的衝突，留待後續 RFC。
- **佔位式 Classic 捲軸（從 layout 扣除寬度）**：會改變所有容器 `clientWidth` 與 `vw`，不採用。
- **Browser Chrome UI 側邊欄（`crates/ui` `ScrollView`）捲軸**：走 `SingleThreadProxy`，留待「之後的可能」。
- **CSS `scroll-snap-*`、`overscroll-behavior`、`scroll-margin`/`scroll-padding`、橡皮筋過捲（rubber-banding）、觸控螢幕手勢與非標準 `ScrollResult` Promise**：留待後續各自處理。
- **`dom_wasm` WIT 擴張**：新增 `VisualViewport.onscrollend` 僅對 JS 暴露。

## 設計概要

- **對一般視窗使用者**：
  - 瀏覽長頁並點進連結後按上一頁／下一頁，自動平滑回到原本讀到的位置（若網站設 `history.scrollRestoration = "manual"` 則尊重網站控制）。
  - 轉動滑鼠滾輪、按方向鍵／PageUp／PageDown／Space／Home／End，或點擊含 `scroll-behavior: smooth` 的站內目錄連結時，頁面以螢幕原生刷新率（60/120/144 Hz）平順滑動；精確觸控板維持跟手 1:1 反應不黏滯。
  - 捲動或游標靠近頁面／捲動區塊邊緣時，右側／底部浮現高對比半透明圓角膠囊捲軸；滑鼠移上軌道時微幅加寬並浮現淡色軌道，可拖曳 thumb 快速跳轉或點擊軌道翻頁，停手約 1 秒後自動淡出不遮擋內容。
- **對網頁作者與測試**：
  - `scroll-behavior: smooth`、`scrollTo/scrollBy/scrollIntoView({ behavior: "smooth" })` 與 `scrollend` 事件依 CSSOM View 規範運作（包含 `VisualViewport.onscrollend` 與 `overflow: hidden` 容器）。
  - 同文件歷史遍歷保證 `popstate` → 依最新 `scrollRestoration` 還原位置 → `hashchange` 的嚴格順序；跨文件歷史遍歷在 `manual` 下抑制 fragment 捲動。
  - Overlay 捲軸預設靜止隱藏且不佔 layout 寬度，既有自動化截圖、reftest 與 WPT 版面零變動。

## 詳細設計

### 1. 階段 1：Session History 捲動位置還原（`protocol`、`browser`、`renderer`、`dom_api`）

- **跨行程架構約束**：
  - 在 `crates/browser/src/web_contents.rs` 中，跨行程主框架切換（`swap_renderer`）與跨行程子框架 `speculative` 升格皆在送出 `Unload`/`DestroyLocalRoot` **之前**即切斷舊行程轉發（`Forwarding::Nothing`／`retired_roots`）。因此舊文件無法等到卸載時才上報最後捲動偏移，必須在存活期間主動同步並在導覽前即時 flush。
- **Protocol（`crates/protocol/src/renderer.rs`）**：
  - 所有新增欄位均採固定長度、全有界 `#[derive(MaxWireLen)]`，零 `legacy_unbounded`：
    - `HistoryEntryParams` 新增 `scroll_offset: Option<PointF>`（移除不必要的 `Eq` 保留 `PartialEq`，因 `PointF` 含 `f32`）。
    - Renderer → Browser：擴充既有 `RendererHostMsg::UpdateState { frame, manual_scroll_restoration, scroll_offset: Option<Unverified<PointF>> }`，於 Browser `crates/browser/src/renderer_claim.rs` 透過 `verify_history_scroll_offset` 拒絕 NaN／±Inf 並夾至 `±10_000_000.0` CSS px（保留 RTL／vertical-rl 負位移並正規化 `-0.0`），沿用 `BadMessageReason::StateOfUnknownFrame` 與 `local_root` 歸屬檢查（對 `Retired`/`Speculative` 靜默吸收；`None` 時不覆寫既有偏移）。
- **Browser 儲存與隔離（`crates/browser/src/navigation_controller.rs`、`crates/browser/src/web_contents.rs`、`crates/browser/src/origin_bound.rs`）**：
  - `SavedHistoryState` 新增 `scroll_offset: Option<PointF>` 存於既有 `OriginBound` 內維持跨源隔離，並以 `AccountedBytes::evict_accounted_bytes` 讓 64 MiB `enforce_state_budget_to` 淘汰僅清除 `state`/`blobs` 而保留 `manual_scroll_restoration` 與 `scroll_offset`；跨源重用（`loaded_back`／`loaded_again`）必清零。
  - `entry_params_with_saved` 在 `HistoryIndex` 與 `Reload` 時將同源有效的 `scroll_offset` 填入 `HistoryEntryParams`（一般 `Standard` 導覽為 `None`）；歷史還原建立的新子 `<iframe>`（`item_for_new_child_frame`）自動共用同一管線。
- **Renderer 採集與還原（`crates/renderer/src/frame_view.rs`、`crates/renderer/src/render_thread/documents.rs`、`crates/renderer/src/task_queue.rs`、`crates/dom_api/src/history.rs`、`crates/dom_api/src/document_loader.rs`）**：
  - **採集**：每個文件追蹤上次已上報的 `last_reported_scroll: Option<PointF>`；捲動變動後透過 `InternalTask::SyncScrollState` 節流 500 ms，並於 `scrollend` 及送出導覽／同行程 commit 替換舊 `FrameView` 之前立即同步 flush（先合入尚未消費的 compositor 捲動位移）；文件尚未完成首次 layout 或仍待還原期間不以 `(0, 0)` 覆寫。
  - **同文件遍歷（`dom_api::traverse_within_document`）**：
    1. 更新 URL、`history.state`、`manual_scroll_restoration`、`:target`，並於 fragment 改變時排隊 `hashchange` task；送出 `DidCommitSameDocumentNavigation`。
    2. 同步派發 `popstate`。
    3. **讀取 `popstate` 之後的最新 `window_manual_scroll_restoration`**：若為 `"auto"`，有 `scroll_offset` 則立即對最新 layout 執行 `instant` 捲動還原（中斷進行中平滑捲動），無紀錄且有 fragment 才立即捲向 fragment——確保在 `hashchange` task 之前到位。
  - **跨文件遍歷與重新整理（`CommitNavigation`）**：
    - 在 `FrameView` 記錄 `pending_history_scroll: Option<PointF>` 與 `suppress_fragment_scroll: bool`（當 `manual_scroll_restoration == true` 且屬 `BackForward`/`Reload` 時為 `true`）。
    - `document_loader::content_loaded` 透過 `should_scroll_to_fragment` 避免 `"manual"` 與已保存偏移被 `#fragment` 覆寫。
    - 每次 `update_style_and_layout` 結尾，若 `pending_history_scroll` 仍在，將其對當下最大捲動範圍夾緊並捲動；若已完整到達目標（0.5 px 內）、或已完成 `load` 後最終一輪 layout、或期間使用者／頁面 script 主動捲動了 viewport／切換至 `"manual"`，則清除 `pending_history_scroll`。

### 2. 階段 2：平滑捲動動畫與 `scrollend` 事件（`compositor`、`renderer`、`dom_api`、`dom_js`、`shell`）

- **純數學捲動曲線（`crates/compositor/src/scroll_curve.rs`，供 `compositor` 與 `renderer` 共用）**：
  - 對齊 Blink `ScrollOffsetAnimationCurve`：`ScrollCurve` 以標準 cubic-bezier `(0.25, 0.1, 0.25, 1.0)` 計算進度，時長依歐氏距離自適應 `clamp(sqrt(dist) * 14 ms, 150 ms, 350 ms)`，對短距離滾輪格與長距離 `Home`/`End` 皆手感自然。
  - 支援無過衝 **retarget**：當進行中的動畫收到同容器的新目標（如連續滾輪或連按方向鍵），以當前插值位置與當下速度一階導數作為新曲線起點無縫接續至新目標，`clamp_to` 夾至零距離時立即完結。
- **Compositor 動畫引擎（`crates/compositor/src/scroll_animator.rs`、`proxy_impl.rs`、`layer_tree_host_impl.rs`）**：
  - `LayerTreeHostImpl` 維護 `ScrollAnimator`（按 `ElementId`——`ElementId::VIEWPORT` 與 composited 容器 ID——追蹤進行中的平滑捲動動畫、`WheelPhase` 手勢與 `pending_scrollends`）。
  - `ProxyImpl::update_needs_begin_frame` 納入 `host_impl.has_active_scroll_animations()`，於每個 `begin_frame_at` 呼叫 `host_impl.tick_scroll_animations(args.frame_time)`，直接寫入 `SyncedScrollOffset`、標記 `needs_redraw` 並於適當時機通知主執行緒；動畫期間 `ProxyImpl::can_prepaint` 暫緩 prepaint。
  - **主執行緒平滑捲動交接**：`CommitState` 新增輕量 `smooth_scrolls: Vec<SmoothScrollCommand>`（`Smooth`／`Cancel`，`Cancel` 同步呼叫 `SyncedScrollOffset::reset` 清掉未送出的動畫增量），若目標為 viewport 或已升層的 composited 容器，由 compositor 接手跑螢幕原生刷新率動畫；若為未升層容器（如 `overflow: hidden`）或子 frame，由主執行緒 `FrameView` 共用同一 `ScrollCurve` 於 `BeginMainFrame` 推進；若 composited 容器於動畫中途降層且已有位移，補發 `scrollend`。
  - **輸入分類與自動化隔離**：
    - 僅於 `!automation && !web_tests` 啟用使用者手勢平滑（對齊 Chromium `content_shell` 與 WebDriver）。
    - `ScrollDelta::Lines`（滑鼠離散滾輪）：視窗模式下驅動 compositor `ScrollAnimator`（`retarget` 累加目標，先於當前範圍算出 `remaining` 供跨行程冒泡）；自動化／`web_tests` 維持即時捲動。
    - `ScrollDelta::Pixels`（觸控板與自動化 wheel）：一律 1:1 即時，並中斷進行中的平滑動畫。
    - 鍵盤捲動（`FrameView::keyboard_scroll`）：視窗模式下平滑捲動，並以 `held_scroll_key` 於長按連發期間抑制重複 `scrollend`，待 `keyup` 且動畫停穩（加 150 ms 備援逾時與失焦清理）才派發單一 `scrollend`；自動化／`web_tests` 維持即時。
    - Programmatic `scrollTo`/`scrollBy`/`scrollIntoView`、`scrollTop`/`scrollLeft` setter、`#fragment`：透過 `gfx::ScrollBehaviorOption::{Auto, Instant, Smooth}` 與元素 `ComputedStyle::scroll_behavior`（根捲動僅看 `<html>` 不看 `<body>`）決定平滑或即時（一律生效，含 WPT／自動化）；no-op 不中斷進行中平滑動畫，顯式 `instant`、使用者新輸入或 layout 移除容器時立刻中斷。
- **`scrollend` 事件與手勢結束追蹤（`protocol::input`、`compositor`、`renderer`、`dom_api`、`dom_js`）**：
  - `crates/dom_api/src/interfaces.rs` 為 `VisualViewport` 補上 `onscrollend`（僅對 JS 暴露，與 `onscroll` 平行），新增 `ScriptEngine::fire_scrollend_event` 與 `FrameLayout::scroll_to_with_behavior`。
  - `CompositorScrollDelta` 新增 `scrollend_targets: Vec<ElementId>`（完成動畫、拖曳結束或手勢結束的容器清單）。
  - `InputEvent::MouseWheel` 新增固定 1-byte `phase: WheelPhase::{None, Started, Moved, Ended, Cancelled}`（由 `crates/shell/src/window.rs` 從 `winit::event::TouchPhase` 透傳），搭配 `CompositorRunner` 100 ms 短閒置計時器（併入既有 `recv_deadline` 迴圈）作為無 phase 平台與離散滾輪的結束判據。
  - `FrameView` 記錄 `pending_scrollend` 目標集合（含即時程式捲動、layout clamp 造成的位移變動、主執行緒平滑動畫結束與來自 compositor 的 `scrollend_targets`）；透過 `take_ready_scrollends` 確保 `scroll` 之後（且 re-entrant `scroll` 不被搶先）逐一檢查 `is_connected` 才派發 `scrollend`（`Document` 冒泡至 `Window`＋`VisualViewport` 非冒泡；`Element` 不冒泡；單行 `<input>` UA shadow `inner_editor` retarget 回 `<input>`），並同步觸發歷史捲動位置 flush。

### 3. 階段 3：Compositor 原生 Overlay 捲軸（`paint`、`compositor`、`renderer`、`shell`）

- **補齊 `ScrollTreeNode` Metadata（`crates/paint/src/property_trees.rs`、`crates/renderer/src/compositing.rs`、`crates/compositor/src/property_trees.rs`、`crates/compositor/src/layer_tree_host.rs`）**：
  - `paint::ScrollNode` 新增 `is_rtl`，`compositor::ScrollTreeNode` 補充 `container: RectF`（padding box，在 `transform` 空間）、`overflow_clip: ClipNodeId`、`effect: EffectNodeId`、`is_rtl: bool`（決定垂直捲軸靠右或靠左），由 `PaintArtifactCompositor::resolve_scroll_effects` 回填對應的 compositor `EffectNodeId`；頂層 `FrameView::viewport_is_rtl` 經 `LayerTreeHost::set_viewport_is_rtl` 與 `CommitState` 送達 compositor。
  - 僅於 `!RendererFlags::hide_scrollbars` 啟用 `LayerTreeSettings::overlay_scrollbars`（涵蓋真實視窗與 `automation`/`tests/scenarios/`；`headless.rs` 的像素測試設定它，WPT 與 reftest 由 wptrunner 帶 `--hide-scrollbars`，保住截圖基線；原本以 `web_tests` 判斷，2026-12-19 改，理由見已決定的事項 3-2A），且僅對 `viewport_scroll_node` 與已升層的 `composited_scrollers` 繪製，`overflow: hidden` 或無法溢位者不繪製。
- **幾何與視覺設計（`crates/compositor/src/overlay_scrollbar.rs`，高對比雙底色安全）**：
  - 靜止隱藏（`opacity = 0.0`），捲動或游標進入熱區（邊緣 `14 CSS px`）立即顯現（`opacity = 1.0`），捲動停止且游標不在熱區時等待 `1,000 ms` 後以 `200 ms` 線性淡出至 `0.0` 後休眠；hover／拖曳時由常態寬 `6 CSS px` 展開至 `10 CSS px` 並浮現淡色軌道 `rgba(128, 128, 128, 0.14)`。
  - Thumb 長度由 `ScrollerGeometry::compute` 依 `visible / content` 比例計算並夾緊最小 `32 CSS px`，保留邊緣 `2 px` 內縮 margin 與膠囊圓角（`RRectF::uniform` 半徑 = 寬度一半）；雙軸皆可捲時於底角留出 `14 CSS px` 角落空隙（RTL 垂直靠左、水平留白在左）。
  - 採雙層 `Material::SolidColor` 圓角膠囊：`1 px` 半透明亮外框 `rgba(255, 255, 255, 0.35)` 配深灰內核（常態 `rgba(60, 60, 60, 0.55)`、hover／拖曳 `rgba(40, 40, 40, 0.78)`），兼顧深淺底色對比。
- **Compositor 繪製與 Damage（`crates/compositor/src/layer_tree_host_impl.rs`、`proxy_impl.rs`、`proxy_main.rs`）**：
  - `LayerTreeHostImpl` 維護 `OverlayScrollbarController`（每 `ElementId` 追蹤 `opacity`、淡出狀態、`hovered_axis` 與 `active_drag`）。
  - `generate_compositor_frame` 以 Viz front-to-back 順序將頂層 viewport 捲軸最先輸出於 root pass（壓在 `position: fixed` 之上），將 composited 容器捲軸排進該容器最深非捲動 render-surface `Group`（正確參與 `opacity`、`filter`、`clip-path`、`border-radius` 與旋轉容器）。實作期間 `a_container_layer_in_a_render_surface_scrolls_while_script_keeps_the_main_thread_busy` 抓到空內容的旋轉 `border-radius` 容器未合成 `AxisAlignment` surface 時呼叫 `draw_clips` 會觸發 `debug_assert!`，因此補上從前排捲動層解析最深非捲動 `EffectNode`，並為無合成 surface 的空容器新增 `PropertyTrees::draw_clips_relaxed`。
  - 淡出延遲排程整合進 `CompositorRunner::run` 既有的 `recv_deadline(wake_at)` 迴圈，淡出動畫中請求 `BeginFrame`、標記 `Damage::Full` 並暫緩 `ProxyImpl::can_prepaint`；完全隱藏後 0% CPU 休眠。
- **滑鼠互動與跨行程捕獲（`crates/compositor/src/input_handler.rs`、`proxy_impl.rs`、`crates/renderer/src/{task_queue,render_thread}.rs`、`crates/shell/src/browser_view.rs`）**：
  - **Hit Test**：`ProxyImpl` 收到 `MouseMove`/`MouseDown`/`MouseUp` 時先檢查是否正處於 `active_drag`，否則依反序（從最前層容器捲軸到 viewport）檢查熱區，並排除該點被 `main_thread_scroll_hit_test_region` 遮擋之區域；左鍵僅於捲軸可見時攔截（隱藏時不誤吃頁面點擊）。
  - **拖曳 Thumb**：`MouseDown` 命中 thumb 時記下起始座標與起始捲動偏移，回傳 `InputEventAck`（不送主執行緒），後續 `MouseMove` 依軌道可動距離對 `max_scroll` 的比例直接 1:1 更新 `SyncedScrollOffset`（中斷平滑動畫），`MouseUp` 結束拖曳並派發 `scrollend`；期間若收到 `MouseLeave` 不中斷 `active_drag`（由 `BrowserView::captured`＋`InputRouter::mouse_capture` 持續保活至放開按鈕）。
  - **點擊軌道**：`MouseDown` 命中軌道非 thumb 處時，向該側翻動一頁（`0.875 × viewport`，依 `smooth_scroll_gestures` 平滑或即時且不連鎖父層）。
  - **跨執行緒游標回饋**：懸停或拖曳捲軸時由 `ProxyImpl::sync_scrollbar_cursor` 送出 `RendererHostMsg::SetCursor(CursorType::Pointer)`；實作期間 `scroll-experience` 情境抓到若不同步主執行緒快取，離開捲軸回到文字區會因主執行緒 `root.cursor` 仍快取 `IBeam` 而跳過還原，遂新增 `ToMainThread::CursorOverridden(CursorType)` 沿 `TaskQueue::Input` FIFO 更新主執行緒快取並清除過期 `under_mouse_pre_paints`，確保離開後即時還原頁面游標且 `recompute_under_mouse` 不會於捲軸操作期間誤覆寫游標。

### 測試

單元測試、端對端整合測試、三階段 mutation test、WPT 收斂、情境測試與真視窗實測結果均詳載於 `progress.md`，目前剩餘限制均記載於 `docs/limitations.md`。

### 分階段

1. **第 1 階段：Session History 捲動位置還原**（`protocol`、`browser`、`renderer`、`dom_api`、`dom_js`、`dom_wasm`）
2. **第 2 階段：平滑捲動動畫與 `scrollend` 事件**（`protocol`、`compositor`、`renderer`、`dom_api`、`dom_js`、`shell`）
3. **第 3 階段：Compositor 原生 Overlay 捲軸與互動收尾**（`paint`、`compositor`、`renderer`、`shell`、`resources/demo.html`、`tests/scenarios/`、`docs/`）

## 缺點

- **單一 `rounded_clip` 限制**：Viz 的 `SharedQuadState` 目前僅有一個 `rounded_clip: Option<RRectF>`，用於繪製膠囊圓角後，若容器自身有極大 `border-radius` 且未獨立成 render surface，捲軸端點僅靠邊緣 margin 避開而非二次圓角裁切。
- **非 composited 捲動容器暫無 Overlay 捲軸**：被 3D/旋轉等條件阻擋未升層的極少數捲動容器不繪製 compositor 捲軸（一般網頁主捲軸與絕大多數 `overflow: auto/scroll` 皆會升層）。
- **跨行程導覽極短時間窗**：若使用者在觸發網址列上一頁前不到一個節流週期內仍在高速捲動且未觸發 `scrollend`，跨行程立即切換可能遺失最後幾十毫秒的增量（`scrollend` 立即 flush 已覆蓋絕大多數正常閱讀情境）。
- **`ProxyImpl` 複雜度增加**：`ProxyImpl` 需協調捲動動畫、捲軸淡出計時與滑鼠攔截（透過獨立子模組與確定性測試控制複雜度）。

## 理由和其他做法

完整比較見 `details.md`，核心取捨摘要如下：

- **Compositor Overlay 捲軸 vs Paint Tile / Classic 佔位捲軸**：Paint tile 每次捲動與淡出都得重畫並上傳邊緣 tile，且 JS 忙時卡死；Classic 15 px 佔位捲軸會破壞既有數千支 WPT／reftest 版面基線。選 Compositor `SolidColor` Overlay 兼顧 60/144 Hz 零 raster 效能與既有版面零回歸。
- **Compositor `ScrollAnimator`＋主執行緒退路 vs 全主執行緒動畫**：全主執行緒無法維持既有的非阻塞滾輪體驗；雙軌共用同一純數學曲線則同時保住 `overflow: hidden` 規範相容與不升層效能。
- **主動同步＋`FrameNavigationEntry` vs 主框架 Speculative Host 等 `Unload`**：為採集捲動偏移而重構整個主框架多行程切換狀態機成本過高且在 renderer 當掉時仍無效；主動同步完全對齊 Chromium `UpdateState`。

## 先例

- **Chromium**：
  - 歷史還原：`LocalFrameHost::UpdateState` 主動回寫 `PageState`（含捲動位置）至 Browser `FrameNavigationEntry`，載入由 Blink `ScrollRestorer` 跨多次 layout 持續嘗試還原。
  - 平滑捲動與 `scrollend`：`cc::ScrollOffsetAnimationCurve`＋`cc::AnimationHost` 跑 composited scroll，非 composited 容器走 Blink `ProgrammaticScrollAnimator`；透過 `ScrollAndScaleSet::scroll_end_data` 回報完成並於 rendering steps 派發 `scrollend`；自動化測試模式關閉使用者手勢平滑而保留顯式 CSS/JS `scroll-behavior: smooth`。
  - Overlay 捲軸：`cc::SolidColorScrollbarLayerImpl` 輸出 `SolidColorDrawQuad`、`cc::ScrollbarAnimationController` 驅動淡入淡出、`cc::ScrollbarController` 在 compositor thread 處理 thumb 拖曳與軌道點擊。
- **與 Chromium 刻意簡化之處**：
  - 暫不支援 CSS `scrollbar-width`/`scrollbar-color`/`scrollbar-gutter` 與佔位式 Classic 捲軸；
  - 暫不支援 `scroll-snap`、`overscroll-behavior` 與橡皮筋過捲；
  - 暫不實作非標準的 `ScrollResult` Promise。

## 已決定的事項

- **2026-12-18（1A）**：Overlay 捲軸採 Compositor 原生繪製（`Material::SolidColor`＋`rounded_clip`＋`opacity`，不佔 layout 寬度）並由 `ProxyImpl` 攔截滑鼠點擊與拖曳（複用 `BrowserView::captured`＋`InputRouter::mouse_capture`）；不採 `paint` tile 繪製（1B）或佔位式 Classic 捲軸（1C）。
- **2026-12-18（2A）**：平滑捲動採 Compositor `ScrollAnimator` 搭配非 composited 容器共用曲線的主執行緒退路；顯式 CSS/JS `smooth` 一律平滑，離散滑鼠滾輪（`ScrollDelta::Lines`）與鍵盤於一般視窗平滑、自動化模式即時，精確觸控板（`ScrollDelta::Pixels`）／`instant`／拖曳／歷史還原維持 1:1 即時；不採全主執行緒動畫（2B）。
- **2026-12-18（3A）**：一併實作標準 `scrollend` 事件派發（含補上 `VisualViewport.onscrollend`），非標準捲動 Promise 維持現況不動；不延後 `scrollend`（3B）。
- **2026-12-18（4A）**：Session History 捲動位置採 renderer 主動節流同步＋捲動結束／導覽前即時 flush，經 `Unverified<PointF>` 固定有界訊息存入 `FrameNavigationEntry` 同源隔離欄位（不受 64 MiB `history.state` 淘汰波及），同文件保證 `popstate`→還原→`hashchange`，跨文件跨 layout 持續嘗試還原並支援 `"manual"` 抑制 fragment；不重構主框架 speculative host 等 `Unload`（4B）。
- **2026-12-18（5A）**：本次不含 CSS `scrollbar-*` 樣式與 Chrome UI 側邊欄捲軸，分 3 階段依序推進（歷史捲動還原 → 平滑捲動＋`scrollend` → Overlay 捲軸）；不將 Overlay 捲軸提前至第 1 階段（5B）。
- **2026-12-18（1-1A）**：擴充既有 `RendererHostMsg::UpdateState { frame, manual_scroll_restoration, scroll_offset: Option<Unverified<PointF>> }` 上報捲動位置，零新 IPC variant 並沿用 `BadMessageReason::StateOfUnknownFrame` 與 `local_root` 驗權，`Option` 避免文件尚未 layout 或待還原期間誤以 `(0, 0)` 覆寫；不另增 `UpdateScrollOffset`（1-1B）。
- **2026-12-18（1-2A）**：`Reload`（一般與強制重新整理）同 `BackForward` 依 `history.scrollRestoration` 還原捲動位置；`scroll_offset` 存於既有 `OriginBound<SavedHistoryState>` 沿用跨源隔離，並調整 `enforce_state_budget_to` 超過 64 MiB 時僅清空大型 `state`/`blobs` 而保留 `manual_scroll_restoration` 與 `scroll_offset`；不讓 `Reload` 跳回頂端（1-2B）。
- **2026-12-18（2-1A）**：平滑捲動採對齊 Blink `ScrollOffsetAnimationCurve` 的三次貝茲 `cubic-bezier(0.25, 0.1, 0.25, 1.0)`＋依歐氏距離自適應時長（`150–350 ms`）＋保留當下位置與速度一階導數的無縫斜率接續 `retarget`，compositor 與主執行緒共用純安全 Rust 數學模組；不採固定時長重啟（2-1B）或無界收斂彈簧模型（2-1C）。
- **2026-12-18（2-2A）**：`InputEvent::MouseWheel` 新增固定 1-byte `phase: WheelPhase`（`None`/`Started`/`Moved`/`Ended`/`Cancelled`，零 `legacy_unbounded`），由 `shell/src/window.rs` 透傳 `winit::event::TouchPhase`，並於 `CompositorRunner` 搭配 100 ms 閒置計時器作為無 phase 平台與離散滾輪的退路；不省略 `WheelPhase` 僅靠計時器（2-2B）。
- **2026-12-18（2-3A）**：視窗模式按住捲動鍵連發期間延後 `scrollend`，待對應 `keyup` 且動畫停穩（加 ~150 ms 備援逾時與失焦清理）才派發單一 `scrollend`；自動化即時模式下單次按鍵於捲動結束即派發；不於每次 key repeat 重複噴發 `scrollend`（2-3B）。
- **2026-12-18（3-1A）**：Overlay 捲軸採高對比雙層圓角膠囊設計（常態寬 `6 CSS px`、邊緣內縮 `2 px`、熱區 `14 px` 內 hover/拖曳展開至 `10 px` 並浮現淡色軌道 `rgba(128,128,128,0.14)`、最小 thumb 長度 `32 px`、圓角半徑為寬度一半；以 `1 px` 半透明亮外框 `rgba(255,255,255,0.35)` 配深灰內核常態 `rgba(60,60,60,0.55)`／hover 與拖曳 `rgba(40,40,40,0.78)` 確保深淺底色皆清晰；捲動或 hover 即顯現、停捲且離開熱區後延遲 `1,000 ms` 再以 `200 ms` 淡出至 `0.0` 後休眠）；不採單層中性灰膠囊（3-1B）。
- **2026-12-18（3-2A）**：Overlay 捲軸預設靜止隱藏（`opacity = 0.0`），僅於 `!web_tests` 啟用（涵蓋真實視窗與 `automation`／`tests/scenarios/`，讓情境測試可直接透過滾輪、hover、點擊軌道與拖曳驗證），`web_tests: true`（WPT reftest 與 `headless.rs` 像素測試）預設停用繪製以保既有截圖基線零擾動；不在 `web_tests` 全面繪製重算基線（3-2B）。2026-12-19 修正：WPT 與 reftest 由 machopodriver 以 `--remote-debugging-pipe --headless` 啟動，是 `web_tests: false`，捲軸其實開著，捲動之後一秒內截的圖拍到捲軸（machopo 的 11 個 scroller 的 reftest、WPT 的 `css/css-transforms/transform-iframe-scroll-position.html`）。改成 `RendererFlags::hide_scrollbars`（Chromium 的 `--hide-scrollbars`）：`headless.rs` 設定它，WPT 與 reftest 由 wptrunner 帶這個參數（Chrome 的 wptrunner 同樣由跑測試的一方關掉 `ScrollbarAnimations`）；不改成在 automation 下全關，情境測試要用捲軸。

## 待決定

無（全三階段已完成並完成真視窗驗收，結果見 `progress.md`）。

## 之後的可能

- CSS `scrollbar-width`（`auto`／`thin`／`none`）、`scrollbar-color`（自動跟隨或覆寫膠囊／軌道色）與 `scrollbar-gutter`。
- 結合頁面 `color-scheme` 或系統主題自動調整 Overlay 捲軸配色。
- Browser Chrome UI 側邊欄（`crates/ui` `ScrollView`）Overlay 捲軸與平滑捲動。
- CSS `scroll-snap-*`、`overscroll-behavior`、`scroll-margin`/`scroll-padding` 與 macOS 橡皮筋過捲效果。
- 非 composited 特殊捲動容器的捲軸支援與 Viz 多重 `rounded_clip` 裁切。

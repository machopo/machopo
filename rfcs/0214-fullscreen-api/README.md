# RFC 0214：Fullscreen API（含 OOPIF 跨行程協調、全螢幕退出提示氣泡與 WebDriver `Fullscreen Window`）

- 開始日期：2026-12-14
- 狀態：✅ 已完成：2026-12-15
- 細節：無（設計比較與細節併入本份）

## 摘要

實作 WHATWG Fullscreen 標準（`Element.requestFullscreen(options)`、`Document.exitFullscreen()`、`Document.fullscreenEnabled`、`Document.fullscreen`、`DocumentOrShadowRoot.fullscreenElement`、`onfullscreenchange`／`onfullscreenerror`、`HTMLIFrameElement.allowFullscreen`、CSS `:fullscreen` 與 UA stylesheet、`Permissions-Policy: fullscreen`），僅對 JS 暴露、不擴充 `dom_wasm` WIT、不新增 `webkit*` 舊別名。複用既有 Top Layer、Permissions Policy 與跨行程 user activation 底座，由 Browser `WebContents`／`FrameTree` 權威協調跨站 OOPIF 祖先鏈全螢幕狀態；真視窗端以 `winit` borderless fullscreen 隱藏瀏覽器 chrome，由 Browser 強制攔截 `Escape` 退出並顯示 Chrome 式頂部 3 秒自動隱藏提示氣泡（`ExclusiveAccessBubble`）；同時補齊 CDP `Browser.setWindowBounds` 的 `windowState: "fullscreen" | "normal"` 與 `machopodriver` 的 WebDriver `Fullscreen Window` 指令，且比照 Chromium 將 Browser Window Fullscreen 與 DOM Fullscreen 拆為兩套可疊加的獨立狀態。

## 動機

現況與缺口：

- 網頁影音播放器、圖片檢視器、投影片、地圖與 3D 應用普遍以標準 `Element.requestFullscreen()` 切換全螢幕；跨站嵌入播放器（例如他站嵌入的影片 `<iframe>`）也依賴 `<iframe allowfullscreen>`／`Permissions-Policy: fullscreen` 與跨行程祖先鏈全螢幕。
- machopo 已經完成 Top Layer 堆疊與 `::backdrop`（`crates/dom/src/top_layer.rs`）、Permissions Policy 引擎（`crates/site/src/permissions_policy.rs`）、跨行程 transient user activation 同步與 `crates/ui` 的 `Position::Absolute` 浮動氣泡底座（`crates/shell/src/popup_bubble.rs`），實作 Fullscreen API 的前置底座均已就位，不需額外外部依賴或新增 `unsafe`。

要解決的 `docs/limitations.md` 限制：

- 「事件」：`user activation` 消耗 API 清單中的「全螢幕等其他 API 尚未實作」。
- 「連結導航和 hit testing」：`Permissions-Policy` 中的「沒有 `<iframe allowfullscreen>`……舊布林簡寫」與尚未註冊 `fullscreen` 功能。
- 「WebDriver 和自動化」：`machopodriver` 的「沒有……全螢幕」與視窗狀態的「沒有……全螢幕」（最小化與最大化仍留存於已知限制）。

明確**不在範圍內**：

- 舊版非標準 `webkit*` 前綴別名（`webkitRequestFullscreen`、`webkitExitFullscreen`、`webkitFullscreenElement`、`onwebkitfullscreenchange`、`:-webkit-full-screen` 等）。
- `dom_wasm` WIT 匯出（僅對 JS 暴露）。
- W3C Window Management API（`window.getScreenDetails()`、`ScreenDetailed` 與 `FullscreenOptions.screen`）。
- Keyboard Lock API（`navigator.keyboard.lock()`，WPT `fullscreen/api/*keyboard-lock*` 維持停用／預期失敗）。
- 瀏覽器視窗的 `minimized`／`maximized` 狀態與系統快捷鍵 `F11`／`Cmd+Ctrl+F` Browser Fullscreen 切換（僅由 WebDriver／CDP 觸發 Browser Window Fullscreen）。
- `content-visibility`（WPT `fullscreen/crashtests/content-visibility*.html` 涉及的未實作 CSS 屬性只驗證不崩潰）。

## 設計概要

### 給網頁作者與使用者

- 頁面在使用者操作（transient user activation）下呼叫 `el.requestFullscreen()`（或傳入 `{ navigationUI: "auto" | "show" | "hide" }`），會回傳 `Promise<undefined>`：
  - 通過前置檢查與 `Permissions-Policy: fullscreen`（含 `<iframe allow="fullscreen">` 或 `<iframe allowfullscreen>`）後，消耗整頁 transient user activation，隱藏開啟中的 `popover="auto"`，將元素（及跨站／同站祖先鏈上每一層 `<iframe>`）推入 Top Layer 並套用 `:fullscreen` 與 `:modal`（不使背景變 `inert`），瀏覽器隱藏分頁列、工具列與側邊欄並切入全螢幕，於對應文件派發 `fullscreenchange` 後 resolve Promise。
  - 真視窗進入 DOM 全螢幕時，視窗頂部中央會短暫顯示「Press Esc to exit full screen」半透明提示氣泡並在 3 秒後自動隱藏（自動化與 reftest 截圖模式關閉以免遮擋畫面）；使用者隨時按 `Escape` 會由 Browser 端強制攔截退出全螢幕（網頁無法以 `preventDefault()` 阻擋）。
  - 支援同文件內巢狀全螢幕（A 全螢幕時 B 再進全螢幕，首次 `document.exitFullscreen()` 退回 A，第二次完全退出）與完全退出時還原進入前的捲動位置。
  - 檢查失敗時派發 `fullscreenerror` 並以 `TypeError` reject Promise。
- 透過 WebDriver 呼叫 `Fullscreen Window`（或 CDP `Browser.setWindowBounds({ bounds: { windowState: "fullscreen" } })`）時，切換 Browser 視窗自身的全螢幕狀態並回傳新的視窗 rect，不影響頁面的 `document.fullscreenElement`；若在 Browser Window Fullscreen 期間頁面進出 DOM Fullscreen，退出 DOM Fullscreen 後視窗仍保持 Browser Window Fullscreen，直到改回 `windowState: "normal"` 或 `SetWindowRect` 才還原原本視窗 rect。

### 給維護者

- `crates/site/src/permissions_policy.rs`：新增 `PermissionsPolicyFeature::Fullscreen = 16`（`"fullscreen"`，預設 `DefaultAllowlist::SelfOnly`），更新 `ALL` 與 `ALL_BITS`。
- `crates/css`／`crates/style`／`crates/style_resolver`：新增 `PseudoClass::Fullscreen`（`:fullscreen`）、`FlatTree::pseudo_bits` 使用 `PSEUDO_FULLSCREEN = 1 << 30`、`AttributeChanges::FULLSCREEN = 1 << 21`、`:modal` 匹配條件擴充為 `is_modal_dialog || is_fullscreen`（`inert` 計算維持僅看 `is_modal_dialog`），並於 `crates/style_resolver/resources/html.css` 加入 WHATWG Fullscreen UA stylesheet。
- `crates/dom`／`crates/dom_api`／`crates/dom_js`：擴充 `TopLayerData`（`is_fullscreen`、`is_direct_fullscreen`、`is_ancestor_fullscreen`）與 `DocumentData`（全螢幕堆疊、進入前捲動快照與 pending Promise／事件佇列），實作 `Element.requestFullscreen`、`Document.exitFullscreen`、`Document.fullscreenEnabled`、`Document.fullscreen`、`DocumentOrShadowRoot.fullscreenElement`、`onfullscreenchange`／`onfullscreenerror` 與 `HTMLIFrameElement.allowFullscreen`。
- `crates/layout`／`crates/paint`／`crates/renderer`：於 `replaced_taffy_style` 保留 out-of-flow replaced 元素的百分比高度（使全螢幕 `<iframe>`／`<img>`／`<canvas>` 填滿視窗高度而非退回 150 px）、於 `paint`（`PrePaint`／`Painter`／`hit_test`／`intersection`）對 `iframe::backdrop` 隔離 `pseudo.is_none()` 與 `!hit.hit_backdrop`、於 `FrameView::update_style_and_layout_inner` 清除子 frame 過期 `pre` 快取，並於 `BeginMainFrame` 接通 `run_fullscreen_steps`。
- `crates/protocol`／`crates/browser`：新增固定長度 `#[derive(MaxWireLen)]` 全螢幕協調訊息（零新增 `legacy_unbounded`），由 `WebContents`／`FullscreenCoordinator` 維護單一權威跨行程全螢幕狀態機與祖先鏈同步。
- `crates/shell`／`crates/driver`：`BrowserView` 區分 `browser_fullscreen` 與 `tab_fullscreen` 雙旗標管理 chrome 隱藏、`winit::Window::set_fullscreen`、Browser 層 `Escape` 攔截、新增 `fullscreen_bubble.rs`（`ExclusiveAccessBubble`），並擴充 `protocol::automation::Bounds::window_state`、`AutomationSession` 與 `driver::session` 支援 WebDriver `Fullscreen Window`。

## 詳細設計

### 1. Permissions Policy 與 `<iframe allowfullscreen>`

- `PermissionsPolicyFeature::Fullscreen = 16`（token `"fullscreen"`、預設 allowlist `DefaultAllowlist::SelfOnly`），`ALL_BITS` 更新為 `0x1_FFFF`。
- `HTMLIFrameElement` 新增 `allowFullscreen` 布林反射（content attribute `allowfullscreen`）。
- 依 W3C Permissions Policy §7.3（Container policy 建構）：當 `<iframe>` 具 `allowfullscreen` 屬性且 `allow` 屬性未顯式宣告 `fullscreen` 時，容器政策視同為 `fullscreen` 加上 `*`（對 iframe 目標 origin 放行）；若 `allow` 顯式宣告了 `fullscreen`，則以 `allow` 為準（例如 `allow="fullscreen 'none'"` 優先於 `allowfullscreen`）。`allowfullscreen` 屬性變更同樣觸發 `Frames::sent_frame_policies` 同步至 Browser `FrameTree`（對齊既有 `<iframe allow>` 流程，只於下一次導覽生效，WPT `document-fullscreen-enabled-setting-allowfullscreen-timing.sub.html` 驗證此語意）。

### 2. CSS `:fullscreen`、`:modal` 連動與 UA Stylesheet

- `crates/css/src/selector.rs` 新增 `PseudoClass::Fullscreen`（`"fullscreen"`）。
- `crates/dom/src/style.rs` 新增 `AttributeChanges::FULLSCREEN: u32 = 1 << 21`；`crates/style/src/parallel.rs` 使用 `PSEUDO_FULLSCREEN: u32 = 1 << 30`（不加寬 `u32`）。
- `crates/style` 的 `:modal` 選擇器（單執行緒 `selector.rs` 與平行 `parallel.rs`）改以 `cx.is_modal_element(node)` 判斷（`is_modal_dialog || is_fullscreen`）；文件 `inert` 計算維持僅檢查 `cx.topmost_modal_dialog(document)`，確保全螢幕元素不會讓背景節點變 `inert`。
- `crates/style_resolver/resources/html.css` 新增 WHATWG Fullscreen UA 規則（對齊 Chromium `fullscreen.css`，使用 `*|*` 讓 `<svg>` 與 `<math>` 同樣命中）：
  - `*|*:not(:root):fullscreen`：`position: fixed !important; inset: 0 !important; width: 100% !important; height: 100% !important; margin: 0 !important; box-sizing: border-box !important; min-width: 0 !important; max-width: none !important; min-height: 0 !important; max-height: none !important; transform: none !important; object-fit: contain;`（搭配既有 Top Layer 掛載於 `LAYOUT_VIEW`；`crates/layout/src/lib.rs` 的 `replaced_taffy_style` 保留 out-of-flow replaced 元素的百分比／`stretch` 高度，使全螢幕 `<iframe>`／`<img>`／`<canvas>` 填滿完整視窗高度而非退回預設 150 px）。
  - `*|*::backdrop` 已有 `position: fixed; inset: 0;`，補上 `*|*:not(:root):fullscreen::backdrop { background: black; }`（使 `<dialog>` 在同時全螢幕時以全螢幕黑底為主，對齊規範層疊順序）。
  - `iframe:fullscreen`：`border: none !important; padding: 0 !important;`。
  - `crates/paint`（`PrePaint::child_frame`、`PrePaint::walk`、`Painter::content`、`hit_test_remote_frame`、`Walker::lines` 與 `collect_remote_frame_boxes`）嚴格以 `fragment.pseudo.is_none()` 與 `!hit.hit_backdrop` 隔離全螢幕 `<iframe>` 的 `::backdrop`，確保 `::backdrop` 永遠不會被當作嵌入或遠端子 frame 排版、繪製、命中或計入幾何。
  - 若元素為 `:root`（`<html>`），依規範與 WPT `fullscreen-root-fills-page.html`／`fullscreen-root-block-size.html` 維持 root block 捲動行為，不被 `:not(:root)` 壓平（`style_resolver` 的 top-layer `position: absolute` 覆寫亦略過 `:root`）。

### 3. DOM 狀態機、Top Layer 整合與 Shadow DOM Retargeting

- `dom::top_layer::TopLayerData` 新增 `is_fullscreen`、`is_direct_fullscreen` 與 `is_ancestor_fullscreen`（`Cell<bool>`，零新增 `GcObject`，`Node` 維持 `56 B`）：當一個被直接全螢幕的 `<iframe>` 其內部子文件也進出全螢幕時，子文件退出僅清除 `is_ancestor_fullscreen` 而不誤退 `<iframe>` 本身（WHATWG Fullscreen iframe fullscreen flag）。
- `DocumentData` 維護：
  - `top_layer_elements` 作為單一渲染排序堆疊；同一元素可同時具 `is_fullscreen` 與 `is_modal`／`popover_open`，僅在三種旗標全為 `false` 時才從 `top_layer_elements` 移出（避免退出全螢幕時誤刪仍開啟的 modal `<dialog>`，反之關閉 `<dialog>` 時也不誤刪仍在全螢幕的元素）。
  - `fullscreen_elements`（由 `top_layer_elements` 過濾 `is_fullscreen` 的有序清單）：頂端元素為 `fullscreenElement`；巢狀請求把新元素推到 Top Layer 最頂端並設 `is_fullscreen = true`，退出時只移除頂端（或被移除／跨文件移動的那一筆）。
  - `saved_fullscreen_scroll: Option<(f32, f32)>`：於該文件從「無全螢幕元素」進入第一個全螢幕元素時記錄 viewport 捲動座標，於「最後一個全螢幕元素離開」時還原並 clamp 至合法可捲動範圍；若真視窗 OS 全螢幕退出時 viewport 尚未縮回導致捲動被夾住，保留目標座標並在後續 viewport resize 時由 `restore_scroll_after_viewport_resize` 補捲到位。
- **前置與 element ready check**（WHATWG Fullscreen §4）：
  - 元素必須 connected，且須為 HTML namespace 元素（**排除 `<dialog>`**）、SVG `<svg>` 元素或 MathML `<math>` 元素（拒絕 `<dialog>`、其他 SVG 子元素如 `<rect>`／`<text>` 與非元素節點，且拒絕已顯示中之 popover；WPT `element-request-fullscreen-namespaces.html`、`element-request-fullscreen-svg-*.html`、`element-request-fullscreen-dialog.html` 與 `fullscreen-request-preconditions.html` 直接驗證此白名單）。
  - 同文件重複請求已於全螢幕堆疊中但非頂端的元素時，依 WHATWG Fullscreen 將該元素重排移至 Top Layer 頂端；重複請求已是頂端全螢幕元素時靜默 resolve 且不派發 `fullscreenchange`（WPT `fullscreen-reordering.html`、`element-request-fullscreen-same-element.html`）。
  - 拒絕非 fully active 文件、缺 `PermissionsPolicyFeature::Fullscreen`、缺 transient user activation（依 WHATWG Fullscreen 規範，所有 `requestFullscreen()` 皆要求 transient activation 並消耗之，WPT `element-request-fullscreen-consume-user-activation.html` 驗證）、以及包含正在全螢幕子孫之特殊邊角（ready check）。
  - 進入全螢幕時依規範呼叫既有 `hide_all_popovers_until` 隱藏開啟中的 `popover="auto"`（WPT `fullscreen-hides-popovers.html`）。
- **`DocumentOrShadowRoot.fullscreenElement` Shadow DOM retargeting**：對文件頂端全螢幕元素套用 DOM retarget 演算法（若該元素位於閉合或開放 shadow tree 內，外層 `document.fullscreenElement` 回傳其 shadow host，該 `shadowRoot.fullscreenElement` 回傳實際元素；WPT `shadowroot-fullscreen-element.html`）。
- **事件與 Promise 時序**：`requestFullscreen()` 與 `exitFullscreen()` 回傳 `Promise<undefined>`；收到 Browser 授權／退出回覆後立即更新 DOM 全螢幕堆疊，將對應 Promise 與 `fullscreenchange` 排入文件佇列，於下一個 `BeginMainFrame` 的 `run_fullscreen_steps`（`update_animations` 之後、`run_animation_frames` 之前）中先結算延遲 Promise 並執行 `perform_microtask_checkpoint()`，緊接依樹序派發 `fullscreenchange`／`fullscreenerror`（`bubbles: true, composed: true`），確保 `await requestFullscreen(); await fullScreenChange();`、`window.event` 與跨行程 5-frame OOPIF 時序一致；若子 `<iframe>` 在 pending Promise 結算前即被移除，於 `frame_ops::frames_gone` 銷毀 realm 前先以 `resolver.get_creation_context` 在原 iframe realm 內 reject `TypeError`（不派發 `fullscreenerror`）。
- **元素離樹／搬移與子 frame hit-test 快取**：於 `dom` 節點移除與 `adopt` 跨文件移動時，透過 `ElementChange::FullscreenElementRemoved { document, element, was_top }` 依 WHATWG Fullscreen removing steps 處理：移除非頂端元素時靜默移除且不發事件；移除頂端元素且仍有底層元素時非同步完整退出並以 `document` 為目標派發單一 `fullscreenchange`；移除唯一元素時立刻復原捲動、通知 Browser 並派發 `fullscreenchange`（WPT `fullscreen/model/remove-*.html`、`move-*.html`）。另於 `FrameView::update_style_and_layout_inner` 在清除子 frame 的 `needs_pre_paint` 時同步清除子 frame 獨立建立的 `child.pre` 快取（搭配 `update_pre_paint` 的 `Arc::ptr_eq` 過期防禦），確保子文件內 `elementsFromPoint()`／testdriver 點擊檢查永不命中改動前的舊 fragment。

### 4. 跨行程 IPC 與 Browser `FrameTree` 權威協調

`protocol::renderer` 新增全固定長度 `#[derive(MaxWireLen)]` 訊息（零新增 `legacy_unbounded`，均補 `/// @boundary` 與更新 `crates/protocol/MESSAGES.md`）：

- `RendererHostMsg::RequestFullscreen { request_id: u64, frame: LocalFrameToken }`
  - `/// @boundary size=fixed; reply=RendererMsg::EnterFullscreen/FullscreenRejected; retain=frame-tree; auth=renderer-frame`
  - 驗證送訊 renderer 擁有該 `frame`（否則記 `BadMessageReason::InvalidFullscreenRequest` 並於 `crates/browser/src/bad_message.rs` 登記為 `SenderChecked`）；Browser 檢查分頁為活躍前景分頁、節點存在且 `PermissionsPolicyFeature::Fullscreen` 允許。
  - 若通過：Browser 經 `FullscreenCoordinator` 記錄目標 `FrameTreeNodeId`、祖先鏈與單調 `generation`、觸發 `ContentsEvent::FullscreenChanged(true)` 讓 `BrowserView` 進入 DOM 全螢幕，向**目標節點與每個跨行程祖先節點**下發 `RendererMsg::EnterFullscreen { generation, frame, target: FullscreenEnterTarget }`（涵蓋 `Target { request_id }` 與 `Ancestor { child: FrameToken }`）；若遭拒則回覆 `RendererMsg::FullscreenRejected { request_id, frame }`。
- `RendererHostMsg::ExitFullscreen { request_id: u64, frame: LocalFrameToken, exits_document: bool }`
  - `/// @boundary size=fixed; reply=RendererMsg::ExitFullscreen; retain=frame-tree; auth=renderer-frame`
  - 處理網頁端 `document.exitFullscreen()` 與頂端離樹全退（包含從頂層退出整條跨站鏈，或子 frame 內巢狀退出一層後仍維持全螢幕的區分）。
- `RendererHostMsg::DidExitFullscreenLocal { frame: LocalFrameToken, generation: u64 }`
  - `/// @boundary size=fixed; retain=frame-tree; auth=renderer-frame`
  - 當 renderer 因全螢幕元素離樹或已無剩餘全螢幕元素而本地退出時通知 Browser 收起祖先鏈與還原視窗（過期 `generation` 靜默忽略）。
- `RendererMsg::EnterFullscreen`／`RendererMsg::FullscreenRejected`／`RendererMsg::ExitFullscreen`
  - Browser 主動退出條件（全部統一走 `WebContents::exit_fullscreen()`）：使用者按 `Escape`、切換至別的分頁、主 frame 或全螢幕鏈上任一 frame 跨文件導覽 commit、目標或祖先子行程崩潰（`renderer_gone_for`）、分頁關閉或視窗離開系統全螢幕。

### 5. `shell` 視窗全螢幕、提示氣泡與 Browser 層 `Escape` 攔截

- **雙態分離（對齊 Chromium `FullscreenController`）**：
  - `BrowserView` 維護兩個獨立狀態：`browser_fullscreen: bool`（由 WebDriver／CDP 控制，並保存進入前的 `saved_normal_bounds: Option<(Option<PointF>, SizeF)>`）與 `tab_fullscreen: Option<TabId>`（目前處於 DOM 全螢幕的分頁）。
  - 實際視窗是否應處於全螢幕：`effective_fullscreen = browser_fullscreen || tab_fullscreen.is_some()`。
  - 進入 `tab_fullscreen` 時：隱藏分頁列、工具列、側邊欄（含收合浮出側邊欄）、關閉開啟中的 `PopupBubble` 與 `<select>` `PopupMenu`，讓 `WebViewSlot` 鋪滿視窗且 `radius = 0.0`；退出 `tab_fullscreen` 時恢復原本版面與圓角，且僅當 `!browser_fullscreen` 時才解除系統視窗全螢幕。
  - **Browser 層 `Escape` 攔截**：在 `BrowserView::key` 派發給網頁前，若 `tab_fullscreen.is_some()` 且按下實體 `Escape` 鍵（`pressed == true && !repeat`），直接呼叫 `WebContents::exit_fullscreen()` 退出 DOM 全螢幕並吃掉該次按鍵，不送給 renderer。
- **頂部浮動提示氣泡（`shell` 新增 `fullscreen_bubble` 模組，Chromium `ExclusiveAccessBubble`）**：
  - 複用 `crates/ui` 的 `Position::Absolute` + `paints_to_layer() == true`（同 `PopupBubble`），掛於 `Chrome` 根層並由 `BrowserView` 置於 `Layer::Surface` 之上（指標穿透、不搶焦點）。
  - 樣式：頂部水平置中（距頂緣 16 CSS px）、深色半透明圓角藥丸、白字 `"Press Esc to exit full screen"`（將 `Esc` 以輕量按鍵框標出，兼顧淺／深色主題對比）。
  - 顯示時機：僅在**互動真視窗**進入 `tab_fullscreen` 時顯示，啟動 3 秒到期時刻（由 `window.rs` `about_to_wait` 透過 `ControlFlow::WaitUntil` 喚醒，退出全螢幕或到期即隱藏）；在 `--remote-debugging-pipe`／`headless`／情境截圖模式預設不顯示（並可由單元測試與專屬真視窗驗證覆蓋）。
- **`winit` 真視窗同步**：`window.rs` 監聽 `BrowserView::fullscreen_window_requested()` 變化呼叫 `window.set_fullscreen(Some(Fullscreen::Borderless(None)))`／`window.set_fullscreen(None)`；若使用者透過作業系統手勢（例如 macOS 綠鈕／滑鼠移頂離開全螢幕或 Windows 強制還原）離開系統全螢幕且原本處於 `tab_fullscreen`，同步呼叫 `exit_fullscreen()` 讓 DOM 狀態一致。

### 6. CDP `Browser.setWindowBounds` 與 WebDriver `Fullscreen Window`

- `crates/protocol/src/automation.rs`：於 `Bounds` 新增 `#[serde(default, skip_serializing_if = "Option::is_none")] pub window_state: Option<WindowState>`（`Normal | Fullscreen`；收到不支援的 `"minimized"`／`"maximized"` 回傳 `INVALID_PARAMS`）。
- `crates/shell/src/automation_session.rs`：`Browser.getWindowForTarget` 回報 `windowState`（`"fullscreen"` 或 `"normal"`）；`Browser.setWindowBounds` 處理 `windowState: "fullscreen"`（記下 `saved_normal_bounds`，切 `browser_fullscreen = true`，真視窗切 borderless fullscreen、headless 展開至 monitor／既有螢幕邏輯尺寸或保留可查詢全螢幕 rect）與 `windowState: "normal"`（還原 `saved_normal_bounds`）；依 WebDriver §11.7，呼叫 `SetWindowRect`（帶具體 `width`/`height`/`left`/`top`）時若目前為 `browser_fullscreen` 會先自動退出 `browser_fullscreen` 再套用新幾何尺寸。
- `crates/driver/src/session.rs`：接通 `WebDriverCommand::FullscreenWindow` → 呼叫 `Browser.setWindowBounds({ windowId, bounds: { windowState: "fullscreen" } })` 並回傳 `WebDriverResponse::WindowRect`；同步更新 `crates/driver/README.md`。

### 測試

完整驗收項目、單元／整合測試、mutation test（四階段累計全數抓到）、WPT `fullscreen/` 與 `wdspec` 納管結果、以及真視窗情境檢查詳見 [`progress.md`](progress.md)；目前仍然成立的已知限制集中記於 `docs/limitations.md`，測試守不住的邊界與手動確認項目記於 `docs/test-gaps.md`。因擴充 `TopLayerData`／`DocumentData` GC 欄位，merge 回 `main` 後須於 GitHub Actions 手動觸發 `nightly.yml` 驗證 GC `matrix`／`fuzz`。

### 分階段

1. **第 1 階段（核心底座：Policy + CSS + DOM 單文件狀態機）**：`site` 註冊 `PermissionsPolicyFeature::Fullscreen` 與 `<iframe allowfullscreen>` 容器政策；`css`／`style`／`style_resolver` 落地 `:fullscreen`、`:modal` 連動與 UA stylesheet；`dom`／`dom_api`／`dom_js` 落地 `TopLayerData::is_fullscreen`、巢狀全螢幕堆疊、隱藏 auto popover、Shadow DOM `fullscreenElement` retargeting、元素離樹／搬移退出、捲動保存／復原，以及單文件內的 JS API（`requestFullscreen`、`exitFullscreen`、`fullscreenEnabled`、`fullscreen`、`fullscreenElement`、`onfullscreenchange`／`onfullscreenerror`、`allowFullscreen`）。
2. **第 2 階段（跨行程 OOPIF 協調與完整事件時序）**：`protocol` 新增全有界 `MaxWireLen` 全螢幕訊息與 `BadMessageReason::InvalidFullscreenRequest`；Browser `WebContents`／`FrameTree` 實作權威跨行程全螢幕狀態機與祖先鏈同步（含跨站 `<iframe>`、user activation 消耗、導覽／離樹／子崩潰／切換分頁退出）；`renderer` 接通 `BeginMainFrame` 前全螢幕步驟與 Promise／事件精確時序；雙模式（in-process 與真實 multi-process OOPIF）E2E 測試。
3. **第 3 階段（視窗全螢幕、Chrome 隱藏、`Escape` 攔截與提示氣泡）**：`BrowserView` 實作 `tab_fullscreen` chrome 隱藏、圓角歸零與 Browser 層強制 `Escape` 攔截；`shell` 新增 `fullscreen_bubble` 模組實作 3 秒自動隱藏 `ExclusiveAccessBubble`；`window.rs` 接通 `winit` borderless fullscreen 與 `about_to_wait` 到期喚醒及 OS 退出同步；`headless.rs` 與情境支援。
4. **第 4 階段（WebDriver `Fullscreen Window`／CDP `windowState`、WPT 納管與收尾）**：`protocol::automation::Bounds`、`AutomationSession` 與 `driver::session` 落地 `browser_fullscreen` 與 `tab_fullscreen` 雙態疊加與 WebDriver `Fullscreen Window`；補齊 `about:demo` `#fullscreen-demo` 與 `tests/scenarios/` 下的 `fullscreen.txt` 情境（含 `--window` 真視窗截圖驗證）、納管 WPT `fullscreen/` 與 `wdspec` 驗證，更新 `docs/limitations.md`、`docs/architecture.md` 與相關 crate README。

## 缺點

- 新增 1 個 `PermissionsPolicyFeature` 與 1 個 `PseudoClass`（`FlatTree::pseudo_bits` 剩下最後 1 個空位 `1 << 31`，之後再加 pseudo-class 時需評估升寬為 `u64`）。
- 跨行程 OOPIF 全螢幕狀態機需處理非同步請求在途時遭遇導覽、離樹或子行程崩潰的競態，需透過 `generation` 序號與雙模式測試嚴格守住。
- 頂部提示氣泡在互動真視窗顯示、在自動化／reftest 關閉，需透過單元測試與真視窗檢視避免兩邊視覺回歸。
- WebDriver `Fullscreen Window` 與 DOM Fullscreen 雙態並存增加 `BrowserView` 視窗狀態轉換組合，但因採清晰雙旗標模型（對齊 Chromium）可控。

## 理由和其他做法

- **不實作 `webkit*` 舊別名（決定 1A）**：現代網站與 WPT 皆走標準 `requestFullscreen()`，避免承擔非標準無 Promise 方法與雙重事件派發債。
- **驗證 `navigationUI` 但不做 Multi-Screen `options.screen`（決定 2A）**：通過標準 WPT 字典驗證同時避免引入整套 Window Management API。
- **納入頂部 3 秒退出提示氣泡（決定 3B）**：複用既有 `crates/ui` `Position::Absolute` + `paints_to_layer` 底座成本可控，且在真視窗提供接近 Chrome 的防釣魚安全提示；自動化截圖模式關閉確保不影響 WPT reftest。
- **一次做到完整 OOPIF 跨行程協調（決定 4A）**：machopo 預設採嚴格 OOPIF，若跳過跨站 iframe 將無法支援嵌入影片全螢幕且日後返工成本高。
- **完整做巢狀堆疊、自動隱藏 popover、`:modal` 連動與捲動復原（決定 5A）**：增量極小且能直接對齊 WHATWG／CSS Selectors 4 規範與 WPT。
- **一併實作 WebDriver `Fullscreen Window`（決定 6B）**：視窗全螢幕路徑已在第 3 階段打通，順勢補上 CDP `windowState` 與雙態模型可避免日後改造 `BrowserView` 視窗狀態。

## 先例

- **Chromium**：Browser 端由 `FullscreenController`／`WebContentsImpl` 協調 `FrameTree` 跨行程全螢幕並拆清 Tab Fullscreen 與 Browser Fullscreen 兩態；`ExclusiveAccessManager` 攔截 `Escape` 並顯示 `ExclusiveAccessBubble`；Blink `Fullscreen` 與 `Document::top_layer_elements_` 統一管理 Top Layer 堆疊與 `:modal` 選擇器。本 RFC 的架構、權威邊界與雙態模型均對齊 Chromium；刻意簡化之處為不實作 `webkit*` 舊別名、Keyboard Lock、Multi-Screen `options.screen` 與 `minimized`/`maximized`。
- **Firefox / WebKit**：同樣以 Top Layer 與 Permissions Policy `fullscreen`（含 `<iframe allowfullscreen>` 映射）實作，並由 Browser 端強制攔截 `Escape` 與顯示退出提示。

## 已決定的事項

2026-12-14 確認：

1. **決定 1A（API 表面與暴露範圍）**：實作完整 WHATWG Fullscreen 標準（含 `Document.fullscreen` legacy boolean 與 `HTMLIFrameElement.allowFullscreen`），僅對 JS 暴露（不擴充 `dom_wasm` WIT），不實作非標準 `webkit*` 前綴別名。理由：現代網站與 WPT 均走標準介面，避免維護無 Promise 與雙事件歷史債。
2. **決定 2A（`FullscreenOptions` 範圍）**：依規範驗證 `FullscreenOptions { navigationUI = "auto" }`（`"auto" | "show" | "hide"`），一律隱藏瀏覽器 UI；不實作 Window Management `options.screen`。理由：符合 WPT 參數驗證且不引入無關的多螢幕權限規格。
3. **決定 3B（視窗全螢幕、UI 隱藏與提示氣泡）**：進入 DOM 全螢幕隱藏分頁列／工具列／側邊欄並於真視窗切換 `winit` borderless fullscreen（headless 維持視窗尺寸）；Browser 端強制攔截 `Escape` 退出；並一併實作 Chrome 式頂部 3 秒自動隱藏提示氣泡（`ExclusiveAccessBubble`，複用 `crates/ui` `Position::Absolute` + `paints_to_layer`，自動化／reftest 截圖模式關閉）。理由：補足真視窗防釣魚提示且可直接複用既有浮動氣泡 UI 底座。
4. **決定 4A（跨行程 OOPIF 協調）**：由 Browser `WebContents`／`FrameTree` 作為權威協調者，完整支援跨站 `<iframe>` 祖先鏈進入與退出全螢幕（全採用固定長度 `MaxWireLen` 訊息，零新增 `legacy_unbounded`）。理由：machopo 預設嚴格 OOPIF，嵌入影片全螢幕與跨源 WPT 均需此能力。
5. **決定 5A（Top Layer 整合與細節語意）**：複用 `TopLayerData`（補 `is_fullscreen`）與 `DocumentData::top_layer_elements`，支援巢狀全螢幕堆疊、進入時隱藏開啟中的 `popover="auto"`、CSS `:modal` 連動（僅匹配選擇器、不把背景設 `inert`）與完全退出時捲動位置復原；守住 `Node == 56 B` 與 `ComputedStyle <= 176 B`。理由：增量極小且完整對齊 WHATWG 與 CSS Selectors 4。
6. **決定 6B（WebDriver `Fullscreen Window` 與 CDP `windowState`）**：一併於 `protocol::automation::Bounds`、`AutomationSession` 與 `machopodriver` 實作 `windowState: "fullscreen" | "normal"` 與 WebDriver `Fullscreen Window`，採與 DOM Fullscreen 獨立可疊加的雙態模型（暫不實作 `minimized`／`maximized`）。理由：趁視窗全螢幕管線打通時一次建立正確的雙態模型。

2026-12-15 確認（第 2 階段）：

7. **決定 2-1A（跨行程進入與視窗切換同步點）**：Browser 驗證 `RequestFullscreen` 通過後，於同一 UI thread turn 發出 `ContentsEvent::FullscreenChanged(true)` 並立刻向目標與所有祖先 frame 下發 `RendererMsg::EnterFullscreen`，不阻塞等待 OS 視窗非同步 `Resized` 事件。理由：對齊 Chromium `WebContentsImpl::EnterFullscreenModeForTab`，避免 headless、單元測試、已是 Browser Fullscreen 或 macOS Spaces 動畫導致 Promise 卡死，不需超時 fallback。
8. **決定 2-2A（跨 frame 覆寫與同 frame 巢狀仲裁）**：Browser 以單調 `generation: u64` 採「最後勝出（覆寫替換）」仲裁，同 frame 巢狀與跨 frame 進出均經 Browser 確認；跨 frame 覆寫時由 Browser 先向不再屬新鏈的舊目標／舊祖先下發 `ExitFullscreen`、再向新目標與新祖先（以統一 `FrameToken` 涵蓋同行程與跨行程）下發 `EnterFullscreen` 而不閃退系統全螢幕；過期 `generation` 的 `DidExitFullscreenLocal` 靜默忽略，僅偽造非本 renderer 擁有的 `frame` 才記 `BadMessageReason::InvalidFullscreenRequest`（`SenderChecked`）。理由：對齊 WHATWG Fullscreen 與 Chromium `FullscreenController`，並杜絕與 Browser `Escape` 退出競態的 split-brain。
9. **決定 2-3A（`BeginMainFrame` 事件派發位置與 Promise 時序）**：在 `renderer` 中，DOM 全螢幕狀態更新與 Promise 結算在收到 IPC 回覆（或同步前置檢查失敗）當下執行並標記 `needs_begin_main_frame`，`fullscreenchange`／`fullscreenerror` 統一於下一個 `BeginMainFrame` 內、緊接 `update_animations` 之後與 `run_animation_frames` 之前呼叫 `run_fullscreen_steps` 依文件樹順序派發；獨立 `dom_js` 單元測試（無 `RenderThread`）保留 `ElementTaskKind::Fullscreen*` fallback。理由：完整對齊 HTML §8.1.7.3 step 12、Blink `PageAnimator::ServiceScriptedAnimations` 與 WPT timing 測試。

2026-12-15 確認（第 3 階段）：

10. **決定 3-1A（`ExclusiveAccessBubble` 樣式、深淺主題與文案）**：採固定深色半透明圓角藥丸（不隨系統淺／深主題反白），頂部水平置中距頂緣 `16 CSS px`，高度自適應（左右內距 `16 px`、上下內距 `10 px`、圓角 `20 px`、`SHADOW_MARGIN = 12 px`），指標穿透、不搶焦點；文案為 `"Press "` + `[Esc]` 鍵帽框 + `" to exit full screen"`；於 `theme::ColorToken` 新增 `FullscreenBubbleBackground`（`rgba(32, 33, 36, 224)`）、`FullscreenBubbleBorder`（`rgba(255, 255, 255, 38)`）、`FullscreenBubbleText`（`#FFFFFF`）、`FullscreenBubbleKeyBorder`（`rgba(255, 255, 255, 160)`）與 `FullscreenBubbleKeyBackground`（`rgba(255, 255, 255, 24)`），深淺主題共用高對比浮動色系。理由：對齊 Chromium `ExclusiveAccessBubbleViews`／`SubtleNotificationView`，在純黑影片與純白網頁上皆具清晰對比且不刺眼。
11. **決定 3-2A（`winit` 真視窗切換與 OS 原生退出同步）**：`window.rs` 以 `applied_fullscreen` 與 `os_fullscreen_confirmed` 兩階段鎖存同步 `winit::window::Fullscreen::Borderless(None)`；僅在確認曾進入 OS 全螢幕（`os_fullscreen_confirmed == true`）後觀察到 `window.fullscreen().is_none()` 時，才判定為 OS 原生退出並呼叫 `BrowserView::on_os_exited_fullscreen()` 同步退出 DOM 全螢幕。理由：純 safe Rust 即可兼顧 Windows／Linux 即時性與 macOS 非同步過渡安全，對齊 Chromium `NativeWidgetNSWindowBridge`。

2026-12-15 確認（第 4 階段）：

12. **決定 4-1A（Headless `Browser.setWindowBounds({ windowState: "fullscreen" })` 目標尺寸）**：`BrowserView::screen_info` 有值時展開至 `screen_info.rect`；headless 預設 `screen_info == None` 時維持目前視窗尺寸，僅保存 `saved_normal_bounds` 並將 `browser_fullscreen` 設為 `true`。理由：對齊 Chromium Headless（`HeadlessWindowTreeHost`），免去無謂大尺寸離屏紋理重建並讓 `window.size` 與 `screen.width × screen.height` 維持自洽。
13. **決定 4-2A（WebDriver `SetWindowRect` 退出全螢幕還原時序與 CDP `Bounds` 參數規則）**：`Browser.setWindowBounds` 支援 `windowState: "normal" | "fullscreen"`（其餘值及 `"fullscreen"` 併用幾何欄位均回 `INVALID_PARAMS`），並在單次原子命令內處理退出 `browser_fullscreen` 與套用目標幾何；WebDriver `SetWindowRect` 於目前處於全螢幕時（包含全 `null` 的 `{}`）送出 `windowState: "normal"` 並套用指定欄位；真視窗在尺寸將改變時等待對應 `Resized` 後回覆。理由：單次往返不閃動，完整對齊 W3C WebDriver §11.7 與 Chromium `BrowserHandler::SetWindowBounds`。

## 待決定

無（本 RFC 所有設計與階段細部決定皆已確認）。

## 之後的可能

- 瀏覽器快捷鍵（`F11`／`Cmd+Ctrl+F`）手動切換 Browser Window Fullscreen，以及 `minimized`／`maximized` 視窗三態。
- Keyboard Lock API（`navigator.keyboard.lock()`）與長按 `Escape` 退出全螢幕。
- Window Management API（`window.getScreenDetails()` 與 `FullscreenOptions.screen`）。
- 若真實舊站有明確需求，評估補上 legacy `webkit*` 前綴別名。
- `dom_wasm` WIT 匯出 Fullscreen API。

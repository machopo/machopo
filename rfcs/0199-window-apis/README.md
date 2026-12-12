# RFC 0199：補齊高價值 Window API（`reportError`、`screen`、`visualViewport` 與 `window.stop`）

- 開始日期：2026-12-11
- 狀態：✅ 已完成：2026-12-11
- 細節：無

## 摘要

補齊 machopo 目前在 `Window`（及 `WorkerGlobalScope` 的 `reportError`）最常被網頁與框架觸及的四項缺口：`self.reportError(error)`、`window.screen`（`[SameObject] Screen` 搭配唯讀 `ScreenOrientation`）、`window.visualViewport`（`[SameObject] VisualViewport`，含 viewport `resize` 與 `scroll` 事件步驟），以及以呼叫端 frame 為根的子樹範圍 `window.stop()`；並順手補上低成本的舊相容屬性（`window.clientInformation`、`window.status` 與六個 `BarProp` 屬性）。所有新物件皆定義於引擎無關的 `dom` 與 `dom_api`，僅暴露於 `dom_js`，不擴充 `dom_wasm` 的 WIT 介面，零新增 `unsafe`，零新增外部 crate，分兩個階段實作。

## 動機

目前 `Window` 已具備基礎幾何（`innerWidth`、`innerHeight`、`outerWidth`、`outerHeight`、`screenX`、`screenLeft`、`screenY`、`screenTop`、`scrollX`、`pageXOffset`、`scrollY`、`pageYOffset`、`devicePixelRatio`）、導覽與歷史物件、計時器、儲存與 Worker 入口，但仍缺少多數現代前端程式庫與 WPT 假設存在的四個常用 API：

1. **主動上報例外（`self.reportError(error)`）**：錯誤監控 SDK、非同步排程器與 WPT 透過 `reportError()` 觸發標準 `error` 事件；[crates/dom_js/src/listeners.rs](../../crates/dom_js/src/listeners.rs) 已有 `report_value()` 經由 [crates/dom_api/src/timer.rs](../../crates/dom_api/src/timer.rs) 的 `report_exception()` 處理 re-entrancy 與 dedicated worker 向上轉送，但尚未對 script 暴露入口。
2. **螢幕資訊（`window.screen` 與 `screen.orientation`）**：[crates/shell/src/window.rs](../../crates/shell/src/window.rs) 啟動時已從 `winit` 取得 `current_monitor()`（目前僅供 [crates/shell/src/browser_window.rs](../../crates/shell/src/browser_window.rs) 估算 `tile_memory_limit`），視窗外框則經 `RendererMsg::UpdateScreenRects`（[crates/protocol/src/renderer.rs](../../crates/protocol/src/renderer.rs)）送到 renderer；但螢幕本身的解析度、色深與方向尚未傳遞至 renderer，`window.screen` 亦不存在。
3. **視覺視埠與 `resize` 事件（`window.visualViewport`）**：浮層定位與響應式版面常讀取 `window.visualViewport` 並監聽 `resize`／`scroll`。machopo 的 [crates/dom_api/src/geometry.rs](../../crates/dom_api/src/geometry.rs) 已有 layout viewport 尺寸與捲動位移，捲動亦有 [crates/renderer/src/render_thread/documents.rs](../../crates/renderer/src/render_thread/documents.rs) 的 `run_scroll_steps()`；但 [crates/dom_api/src/interfaces.rs](../../crates/dom_api/src/interfaces.rs) 雖宣告了 `onresize`，`set_viewport()` 與 `take_resized_frames()` 目前僅呼叫 `react_to_environment_changes()`，尚未在渲染更新步驟派發 `window` 的 `resize` 事件。
4. **停止載入（`window.stop()`）**：renderer 端已有 [crates/dom_api/src/document_loader.rs](../../crates/dom_api/src/document_loader.rs) 的 `abort_for_navigation()`，browser 端亦有 [crates/browser/src/web_contents.rs](../../crates/browser/src/web_contents.rs) 的 `WebContents::stop_loading()`，但尚未提供 `window.stop()`，也沒有以單一 frame 子樹為邊界的停止訊息。

### 目標

- 暴露 `self.reportError(error)` 於 `Window`、`DedicatedWorkerGlobalScope` 與 `SharedWorkerGlobalScope`，正確處理跨 realm receiver、detached window、re-entrancy 與 dedicated worker 未取消錯誤轉送。
- 擴充 `RendererMsg::UpdateScreenRects` 夾帶精簡 `ScreenInfo`，提供 `[SameObject, Replaceable] window.screen`（`Screen`）與 `[SameObject] screen.orientation`（`ScreenOrientation`）。
- 補上 `window.clientInformation`、`window.status` 與六個 `BarProp`（`locationbar`、`menubar`、`personalbar`、`scrollbars`、`statusbar`、`toolbar`）。
- 提供 `[SameObject, Replaceable] window.visualViewport`（`VisualViewport`），在無 pinch-zoom 模型下反映 layout viewport 的 `f64` CSS 尺寸與捲動位移，並在渲染更新流程補齊 `window` → `visualViewport` 的 `resize` 步驟與 `document` → `visualViewport` 的 `scroll` 連動。
- 實作子樹範圍的 `window.stop()`：立即中止該 frame 與其本地子孫 frame 的進行中解析與 renderer 待決導覽，並經由 `RendererHostMsg` 請 browser 停止對應 frame 子樹（含 out-of-process remote 子孫 frame）的待決導覽與進行中文件 body 傳輸，不影響父 frame 或兄弟 `<iframe>`。

### 不在範圍內

- 強制取消已發出的子資源請求（`<img>`、stylesheet、script、`@font-face`、`XMLHttpRequest`）與瀏覽器 UI 停止按鈕（留待另案）。
- 真正的 pinch-zoom 合成器縮放與獨立於 layout viewport 的 visual viewport 平移。
- 作業系統工作列／dock 扣除後的精確可用螢幕區域（`winit` 無跨平台 API，本 RFC 先讓 `availWidth`／`availHeight` 等於螢幕 CSS 寬高）。
- 硬體螢幕方向鎖定（`screen.orientation.lock()` 一律回傳以 `NotSupportedError` reject 的 `Promise`）。
- 模態對話框與列印（`alert`、`confirm`、`prompt`、`print`）、視窗移動與縮放（`moveTo`、`moveBy`、`resizeTo`、`resizeBy`），以及獨立大型子系統（`caches`、`navigation`、`cookieStore`）。
- 擴充 `dom_wasm` 的 WIT 介面或新增 `scrollend` 事件。

### 要解決或調整的 `docs/limitations.md` 條目

完成後更新 `docs/limitations.md` 中下列兩處：

- 載入章節「停止載入……沒有停止按鈕和 `window.stop()`」：移除「和 `window.stop()`」，改註明 `window.stop()` 已支援以呼叫端 frame 為根的子樹導覽與文件解析中止，已發出的子資源與 UI 停止按鈕仍未支援。
- 視窗／WebDriver 相關條目「沒有 `screen` 物件」：移除該缺口描述，並補記目前 `screen.availWidth`／`screen.availHeight` 未扣除作業系統工作列／dock、`screen.orientation.lock()` 一律回傳 `NotSupportedError`、`window.visualViewport` 尚未支援 pinch-zoom（`offsetLeft`／`offsetTop` 固定 `0`、`scale` 固定 `1`），以及新介面僅暴露於 JS（未擴充 `dom_wasm` WIT）。

## 設計概要

```js
// 1. 主動上報例外（Window / DedicatedWorker / SharedWorker 皆可用）
self.addEventListener("error", (event) => {
  console.log(event.message, event.error);
  event.preventDefault();
});
self.reportError(new TypeError("invalid state"));

// 2. 讀取螢幕資訊與方向
const { width, height, availWidth, availHeight, colorDepth, pixelDepth, orientation } =
  window.screen;
console.log(orientation.type, orientation.angle);
await orientation.lock("portrait").catch((err) => err.name); // "NotSupportedError"

// 3. 讀取視覺視埠並監聽 resize / scroll
window.visualViewport.addEventListener("resize", () => {
  console.log(window.visualViewport.width, window.visualViewport.height);
});
window.visualViewport.addEventListener("scroll", () => {
  console.log(window.visualViewport.pageLeft, window.visualViewport.pageTop);
});

// 4. 僅停止當前 frame 及其子孫 frame 的解析與導覽
iframe.contentWindow.stop();
```

相容屬性方面，`window.clientInformation` 回傳與 `window.navigator` 相同的物件；`window.status` 為可讀寫字串（預設 `""`，不顯示於瀏覽器 UI）；`locationbar`、`menubar`、`personalbar`、`scrollbars`、`statusbar` 與 `toolbar` 各自為 `[SameObject, Replaceable] BarProp`，在仍附著於 browsing context 的視窗上 `visible` 為 `true`，detached 視窗上為 `false`。

## 詳細設計

### 1. `self.reportError(error)`

- 介面位置：`Window` 與 `WorkerGlobalScope`（涵蓋 `DedicatedWorkerGlobalScope` 與 `SharedWorkerGlobalScope`），由 [crates/dom_js/src/window.rs](../../crates/dom_js/src/window.rs) 的 `install_report_error()` 安裝。
- 語意：沿用 HTML Living Standard 的 *report an exception*，於 [crates/dom_js/src/listeners.rs](../../crates/dom_js/src/listeners.rs) 新增 `report_explicit_error()` 並複用 `report()` 與 [crates/dom_api/src/timer.rs](../../crates/dom_api/src/timer.rs) 的 `report_exception()`。
- 跨 realm 與邊界細節：
  - 先於呼叫端 context 呼叫 `v8::Exception::create_message()` 並直接讀取 `message.get(scope)`（不呼叫傳入物件的 `name`、`message`、`fileName`、`lineNumber` 或 `toString` getter，也不對顯式傳入值套用 cross-origin mute），再進入 `global.get_creation_context(scope)` 派發 `error` 事件，使 `otherWindow.reportError.call(win, err)` 產生的 `ErrorEvent` 屬於接收者 `win` 的 realm（`report_value()` 亦同步採用相同的 `get_creation_context(scope)` 切換）。
  - Detached window（已脫離瀏覽上下文或 realm 正在拆卸）呼叫時靜默返回、不 panic；若仍在 reporting mode 中則不重入派發。
  - Dedicated worker 上若 `error` 事件未被 `preventDefault()`，維持既有往 owner `Worker` 派送的行為；Shared worker 的錯誤維持只派發於自身 global。

### 2. `window.screen`、`ScreenOrientation` 與 `ScreenInfo` 管線

- **Protocol（[crates/protocol/src/renderer.rs](../../crates/protocol/src/renderer.rs)）**：
  - 新增精簡、可序列化的 `ScreenInfo` 結構（`rect: RectF` 以 CSS px 表示、`color_depth: u8`），隨既有 `RendererMsg::UpdateScreenRects` 一併傳送，不新增額外 IPC 訊息與同步查詢。
  - `rect` 的座標與尺寸透過 `ScreenInfo::sanitized()` 驗證為有限數值且寬高非負（不合法時 clamp 至 `0.0`，零 panic）；`normalize_screen_color_depth()` 將 `0`、`32`（8-bit RGBA 顯示器常見 `winit` 回報值）及超出 `u8` 範圍的值正規化為 `24`（`DEFAULT_SCREEN_COLOR_DEPTH`）。
- **Shell 與 Browser（[crates/shell/src/browser_view.rs](../../crates/shell/src/browser_view.rs)、[crates/shell/src/window.rs](../../crates/shell/src/window.rs)、[crates/browser/src/web_contents.rs](../../crates/browser/src/web_contents.rs)）**：
  - 視窗建立、移動、縮放或更換螢幕時，`window.rs` 的 `sync_screen_info()` 從 `winit` 的 `window.current_monitor()` 換算邏輯 CSS px 的 `rect`（以 `(MonitorHandle, scale.to_bits())` 去重，並避免除以 `0` 或非有限值）；色深優先取目前 video mode 的 bit depth 並經 `normalize_screen_color_depth()` 換算。
  - `WebContents` 快取最新 `Option<ScreenInfo>`，於視窗更新與新 renderer 掛載時隨 `UpdateScreenRects` 下發（值未變時去重不重送）。
  - Headless 或尚未回報 monitor 的環境，`Screen` getter 依序回退至 `window_screen_rect`、再回退至當前 frame 的 layout viewport size；detached window（無 frame）回傳寬高 `0` 與色深 `24`。
- **Renderer 與 DOM（`crates/renderer`、`crates/dom`、`crates/dom_api`、`crates/dom_js`）**：
  - `FrameView` 保存 `screen_info: Option<ScreenInfo>` 並透過 `FrameLayout`（[crates/dom_api/src/layout.rs](../../crates/dom_api/src/layout.rs)）以唯讀方式暴露，讀取 `Screen` 屬性不觸發 style／layout flush（與 `outerWidth`、`screenX`、`devicePixelRatio` 一致）。
  - `Window` 惰性持有並快取 `[SameObject, Replaceable] Screen`（`width`、`height`、`availWidth`、`availHeight` 採與 `outerWidth` 相同的飽和整數轉換，無 `availLeft`／`availTop` 非標準欄位除非既有測試明確需要；`colorDepth` 與 `pixelDepth` 皆回傳 `u32::from(color_depth)`）。
  - `Screen` 惰性持有並快取 `[SameObject] ScreenOrientation`（繼承 `EventTarget`）：
    - `type`：當有效螢幕尺寸滿足 `height > width` 時為 `"portrait-primary"`，否則為 `"landscape-primary"`。
    - `angle`：固定 `0`。
    - `onchange`：`EventHandler`（事件名稱 `change`）。當 `UpdateScreenRects` 使已初始化且仍活躍的文件之推導方向在 `landscape-primary` 與 `portrait-primary` 間切換時，於 `screen.orientation`（若已建立且有監聽者或物件已物化）派發不冒泡、不可取消的 `change` 事件。
    - `lock(orientation)`：驗證 `OrientationLockType` enum；若文件非 fully active（`history::is_fully_active()`）則回傳以 `DOMException("InvalidStateError")` reject 的 `Promise`，否則回傳以 `DOMException("NotSupportedError")` reject 的 `Promise`。
    - `unlock()`：若文件非 fully active 則同步拋出 `DOMException("InvalidStateError")`，否則為 no-op。

### 3. 舊相容屬性

- `window.clientInformation`：`[Replaceable] readonly attribute Navigator clientInformation;`，直接回傳 `window.navigator` 的同一實例。
- `window.status`：`attribute DOMString status;`，儲存於 `Window`，初始為空字串 `""`，setter 覆寫為傳入字串，不影響視窗外觀。
- `BarProp`：`[Exposed=Window] interface BarProp { readonly attribute boolean visible; };`。`Window` 上六個 `[SameObject, Replaceable]` 屬性（`locationbar`、`menubar`、`personalbar`、`scrollbars`、`statusbar`、`toolbar`）各自惰性建立並快取實例（互為獨立物件）；當 `Window` 對應的文件仍附著於 browsing context 時 `visible` 回傳 `true`，detached 時回傳 `false`。

### 4. `window.visualViewport` 與 viewport `resize`／`scroll` 步驟

- `VisualViewport`（`[Exposed=Window] interface VisualViewport : EventTarget`）：複用 `dom::EventTargetImpl`（`Window::visual_viewport` 與 `EventTargetImpl::visual_viewport`，不新增 `GcObject`），由 `Window` 惰性持有並快取（`[SameObject, Replaceable] readonly attribute VisualViewport? visualViewport;`），對具關聯文件的視窗回傳同一物件。
- 屬性（不觸發多餘工作，捲動位移與 `scrollX`／`scrollY` 一致在讀取時依既有規則同步 layout）：
  - 若視窗對應的文件仍活躍（具 frame）：`offsetLeft = 0.0`、`offsetTop = 0.0`、`scale = 1.0`、`width`／`height` 回傳 layout viewport CSS 尺寸的 `f64` 值（保留次像素，不四捨五入為 `i32`）、`pageLeft`／`pageTop` 回傳 layout viewport 的捲動位移 `f64` 值。
  - 若已 detached（無 frame）：`offsetLeft`、`offsetTop`、`pageLeft`、`pageTop`、`width`、`height`、`scale` 皆回傳 `0.0`。
  - 事件處理器：`onresize` 與 `onscroll`。
- **Viewport `resize` 步驟**：
  - 主 frame 於 `Frame::update_root_viewport_resize()` 忽略 `0×0`、首次非空尺寸指派與未變動尺寸；子 frame 於 `FrameView::record_child_viewport_change()` 搭配 `child_viewport_initialized` 避免可見 `<iframe>` 在首次 layout 查詢時誤發 `0×0 -> 初始尺寸` 的 `resize`，同時保留 `display: none` `<iframe>` 顯示時的 `0×0 -> 實際尺寸` 通知。
  - 於 `BeginMainFrame` 中在 `run_scroll_steps()` 與 `ResizeObserver` 步驟之前執行 `ActiveRoot::run_resize_steps()`：對每個待派發 frame，呼叫 `ScriptEngine::fire_resize_event()` 先在 `window` 派發不冒泡、不可取消的 `resize` 事件，再重新查詢 `existing_visual_viewport()`（確保在 `window.onresize` 內首次讀取並掛上監聽者的 `visualViewport` 仍於同一步收到事件）並派發不冒泡、不可取消的 `resize` 事件，最後執行 microtask checkpoint。`set_viewport()` 與 `update_document_rendering()` 在 `has_resize_events()` 成立時排程 main frame。
- **Viewport `scroll` 連動**：
  - 沿用既有 [crates/renderer/src/render_thread/documents.rs](../../crates/renderer/src/render_thread/documents.rs) 的 `run_scroll_steps()`；當捲動目標為 `Document`（亦即 viewport 捲動，非一般 overflow 元素）時，在派發既有冒泡的 `document` `scroll` 事件後，緊接著於該 `window` 的 `visualViewport` 派發不冒泡、不可取消的 `scroll` 事件。

### 5. 子樹範圍的 `window.stop()`

- **Renderer 端（[crates/dom_api/src/frame_ops.rs](../../crates/dom_api/src/frame_ops.rs)、[crates/dom_api/src/document_loader.rs](../../crates/dom_api/src/document_loader.rs)、`crates/renderer`）**：
  - `window.stop()` 若呼叫於 detached window（無對應 frame），為 no-op。
  - 否則由 `dom_api::frame_ops::stop_local_subtree()` 依樹序快照 `this` 對應的 local frame 及其所有本地子孫 frame（避免 `readystatechange` handler 動態增刪 iframe 導致借用或遍歷失序）：
    - 清除各 frame 上尚未 commit 的 renderer 端 `Pending` 導覽狀態並重設 `frame_navigating`。
    - 遞增各文件之 `DocumentData::stop_generation`（`wrapping_add(1)`），於 `FormAssociation::take_form_planned_navigation()` 比對 `planned_target_stop_generation`，取消已排入佇列但尚未執行之 `<form>` planned navigation。
    - 當呼叫源自腳本（`notify_browser = true`）時，**先**透過 `FrameClient::stop_loading(token)` 送出 `RendererHostMsg::StopLoading { frame: LocalFrameToken }` 至 browser，**再**對快照中的各文件同步呼叫既有 [abort_for_navigation](../../crates/dom_api/src/document_loader.rs)，確保 `readystatechange` handler 內新發起的導覽在 FIFO 通道上嚴格排在 `StopLoading` 之後。
- **Browser 端（[crates/protocol/src/renderer.rs](../../crates/protocol/src/renderer.rs)、[crates/browser/src/frame_tree.rs](../../crates/browser/src/frame_tree.rs)、[crates/browser/src/web_contents.rs](../../crates/browser/src/web_contents.rs)）**：
  - 於 `FrameTree` 新增 `subtree(root)`（BFS 前序遍歷，不存在時回傳空 `Vec`）與 `take_non_traversal_navigation(frame)`（保留 `FrameLoadType::BackForward` 歷史遍歷）。
  - 將既有 `WebContents::stop_loading()` 抽為 `stop_loading_subtree(&mut self, root, stop_traversals, notify_remote_descendants)`；原有的整頁停止傳入 `(self.frame_tree.root(), true, false)`。
  - 收到 `RendererHostMsg::StopLoading { frame }` 時，經 `lookup_local(renderer, *frame)` 驗證歸屬（找不到或已因競態移除時靜默忽略，零 panic），呼叫 `stop_loading_subtree(node, false, true)`：依 HTML 規範保留 `FrameLoadType::BackForward` 歷史遍歷，取消子樹內其餘待決 `NavigationRequest` 並丟棄進行中的 document body load，再向子樹內每個未當機且 `frame != root && host.is_local_root()` 的跨行程子孫 frame 下發 `RendererMsg::StopFrameLoading { frame: host.local_token }`（涵蓋 `A -> B -> C` 跨行程巢狀），接收端以 `notify_browser = false` 呼叫 `stop_local_subtree()` 以避免訊息迴圈。

### 6. `dom_wasm` 邊界與安全性

- 所有新 DOM 型別皆置於 `dom`／`dom_api` 並僅對 `dom_js` 暴露，不擴充 `dom_wasm` WIT（`crates/dom_wasm/tests/it/wit.rs` 維持不變或僅更新 JS-only 豁免清單）。
- 零新增 `unsafe`；若新增 `elise` `GcObject` 或 `Window` GC 邊，遵循既有的 `Trace` 欄位註冊規則並在整份 RFC merge 後於 CI 手動觸發 GC 檢查。
- Browser 與 protocol 端所有 `ScreenInfo` 數值檢查與 frame 查找嚴格遵守不 panic 與安全整數轉型規則（`saturated_cast` / `try_from` / `checked_*`）。

### 7. 觸及檔案

- `crates/protocol/src/renderer.rs`
- `crates/shell/src/window.rs`、`crates/shell/src/browser_view.rs`、`crates/shell/tests/it/main.rs`、`crates/shell/tests/it/window_apis.rs`
- `crates/browser/src/frame_tree.rs`、`crates/browser/src/web_contents.rs`
- `crates/dom/src/screen.rs`、`crates/dom/src/window.rs`、`crates/dom/src/event.rs`、`crates/dom/src/form.rs`、`crates/dom/src/lib.rs`
- `crates/dom_api/src/screen.rs`、`crates/dom_api/src/interfaces.rs`、`crates/dom_api/src/frame_ops.rs`、`crates/dom_api/src/layout.rs`、`crates/dom_api/src/engine.rs`、`crates/dom_api/src/typed.rs`、`crates/dom_api/src/lib.rs`、`crates/dom_api/tests/it/main.rs`、`crates/dom_api/tests/it/table.rs`
- `crates/dom_js/src/listeners.rs`、`crates/dom_js/src/window.rs`、`crates/dom_js/src/worker.rs`、`crates/dom_js/src/engine.rs`、`crates/dom_js/tests/it/screen.rs`
- `crates/dom_wasm/src/engine.rs`、`crates/dom_wasm/tests/it/wit.rs`
- `crates/renderer/src/frame_view.rs`、`crates/renderer/src/render_thread.rs`、`crates/renderer/src/render_thread/documents.rs`、`crates/renderer/src/worker_thread.rs`
- `tests/wpt/include.txt` 及對應之 `tests/wpt/metadata/`
- `docs/limitations.md`、`docs/test-gaps.md`、`crates/dom/README.md`、`crates/dom_api/README.md`、`crates/dom_js/README.md`

### 測試

- **單元與引擎測試（`dom_js`、`renderer`、`browser`、`protocol`）**：
  - `reportError()`：`Error` 實例、原始值／`null`／`undefined`、跨 realm receiver、re-entrancy（在 `error` listener 內再呼叫 `reportError()`）、detached window、dedicated worker 轉送與 `preventDefault()` 抑制、shared worker 不轉送。
  - `Screen`／`ScreenOrientation`：`[SameObject]` 與 `[Replaceable]` 語意、`ScreenInfo` 傳遞與非有限／負值／零色深防禦、headless fallback、detached window 回傳值、landscape／portrait 切換觸發 `change` 事件、`lock()` reject `NotSupportedError` 與非法 enum 轉為 rejected `Promise`、`unlock()` no-op。
  - 舊相容屬性：`clientInformation === navigator`、`status` 預設值與讀寫、六個 `BarProp` 的 `[SameObject]`／`[Replaceable]` 與附著／detached `visible` 值。
  - `VisualViewport` 與事件：初始 commit 不誤發 `resize`、視窗與 iframe 尺寸變更時先 `window` `resize` 再 `visualViewport` `resize`、文件捲動時先 `document` `scroll` 再 `visualViewport` `scroll`（overflow 容器捲動不觸發 `visualViewport` `scroll`）、次像素寬高保留與 detached 全歸 `0`。
  - `window.stop()`：parser 解析中呼叫中止後續標記與 deferred script、取消待決同／跨文件導覽與 `javascript:` URL、`iframe.contentWindow.stop()` 不中斷父 frame 與兄弟 iframe 導覽、`readystatechange` 中移除 iframe 不 panic、detached window no-op。
- **跨行程整合測試（`shell`）**：
  - 真跨行程 `window.stop()`（主 frame、同源子 frame 與 OOP 跨站子 frame 子樹隔離）。
  - 視窗尺寸更新反映於 `window.visualViewport` 並觸發 `window` 與 `visualViewport` `resize`。
- **上游 WPT（本機跑 `scripts/test.py wpt` 並納管適用檔案）**：
  - `html/webappapis/scripting/reporterror.any.js`、`reporterror-cross-realm-method.html`、`reporterror-in-detached-window-crash.html`
  - `css/cssom-view/` 下 `screen` 相關測試
  - `screen-orientation/`（排除依賴真 fullscreen 方向鎖定或 WebDriver orientation override 的檔案並於 metadata 註明）
  - `visual-viewport/`（排除 manual 與依賴 pinch-zoom 縮放的檔案並於 metadata 註明）
  - `html/browsers/browsing-the-web/navigating-across-documents/` 與 `overlapping-navigations-and-traversals/` 下 `stop` 相關測試
- **Mutation test 與靜態檢查**：兩個階段各自撰寫並執行暫存 mutation spec，完成全份 RFC 時記錄於 `progress.md` 並刪除；另跑 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/sanity.py` 與 `cargo test --workspace --no-fail-fast`。因第 1 階段觸及 `crates/shell/src/window.rs` 與 `browser_view.rs`，依測試約定記錄視窗層驗證結果（若無新增視覺行為，複用既有情境測試；若需人工確認多螢幕色深，記於 `docs/test-gaps.md`）。

### 分階段

1. **第 1 階段：`reportError`、`screen`（含 `ScreenOrientation`）與舊相容屬性**
   - 暴露 `self.reportError(error)`（`Window` + `WorkerGlobalScope`）。
   - 擴充 `RendererMsg::UpdateScreenRects` 夾帶 `ScreenInfo`，打通 `shell` → `browser` → `renderer` → `FrameLayout`。
   - 實作 `Screen`、`ScreenOrientation`（含 `change` 事件與 rejected `lock()`）、`window.clientInformation`、`window.status` 與六個 `BarProp`。
   - 補齊單元測試、mutation test 與第 1 階段對應 WPT。
2. **第 2 階段：`visualViewport`（含 `resize`／`scroll` 步驟）、`window.stop()` 與收尾**
   - 實作 `VisualViewport`、rendering update 的 `window` → `visualViewport` `resize` 步驟，以及 `run_scroll_steps()` 的 `document` → `visualViewport` `scroll` 連動。
   - 實作子樹範圍 `window.stop()`（renderer 本地子樹中止 + `RendererHostMsg::StopLoading` + `WebContents::stop_loading_subtree` + remote subframe `RendererMsg::StopFrameLoading`）。
   - 補齊 `shell` 跨行程整合測試、mutation test、第 2 階段對應 WPT，並更新 `docs/limitations.md` 與相關 crate README 完成收尾。

## 缺點

- `RendererMsg::UpdateScreenRects` 改動橫跨 `protocol`、`browser`、`shell` 與 `renderer`，但重用既有訊息與去重路徑，不增加 IPC 頻率或記憶體熱路徑開銷。
- 在 `Window` 上補齊 `resize` 事件派發後，原本不會收到 `resize` 的頁面與既有測試（特別是視窗尺寸變更相關測試）會開始觸發 handler，第 2 階段須確認無意外回歸。
- `window.stop()` 尚未取消已發出的子資源請求，與 Chromium `FrameLoader::StopAllLoaders()` 仍有差距（暫維持於 `docs/limitations.md` 記錄）。
- `Screen.availWidth`／`availHeight` 在 `winit` 下暫未扣除系統工作列／dock，與作業系統真實可用工作區略有差異。

## 理由和其他做法

- **範圍（`0-1`）**：曾考慮略過零碎舊相容屬性（方案 B）或連同 `ScreenOrientation` 一併省略（方案 C）。但現代腳本常在偵測到 `window.screen` 後直接存取 `screen.orientation.type`，而 `clientInformation`、`status` 與 `BarProp` 實作成本極低且零執行期熱路徑負擔，因此合併納入（方案 A）。
- **螢幕資訊來源（`0-2`）**：曾考慮不動 `protocol`／`shell`，直接在 renderer 用 `window_screen_rect` 或 viewport 推導（方案 B）。該做法在視窗模式下會將 `screen.width`／`height` 誤報為瀏覽器視窗尺寸，而擴充既有 `UpdateScreenRects` 每層只增數行即可提供真實 monitor 資訊（方案 A）。
- **`VisualViewport` 與 `resize`（`0-3`）**：曾考慮只實作屬性與 `scroll` 事件、把 `resize` 留到之後（方案 B）。但沒有 `resize` 步驟時 `visualViewport.onresize` 與 `window.onresize` 皆不會觸發，導致多數 `visual-viewport/` WPT 無法驗證，因此一併補上標準 resize 步驟（方案 A）。
- **`window.stop()` 取消邊界（`0-4`）**：曾考慮連同所有已發出子資源一起取消（方案 B，需遍歷 image／stylesheet／script／font／XHR loader 狀態機與 error 抑制，規模近倍，較適合另案）或直接呼叫整頁 `WebContents::stop_loading()`（方案 C，`iframe.contentWindow.stop()` 會誤殺父頁面與兄弟 frame 導覽，違反 HTML 規範）。子樹範圍停止導覽與解析（方案 A）在規範正確性與改動規模之間最均衡，後續新增 `EventSource` 或子資源取消也能直接掛在同一個 abort hook。
- **分階段切分（`0-5`）**：曾考慮合併成單一階段一次完成（方案 B），但會把 IPC／靜態物件與 rendering lifecycle／navigation 狀態機混在同一輪 diff 與 mutation test 中；拆為兩段（方案 A）風險隔離清楚且驗證回饋更快。

## 先例

- **Chromium / Blink**：
  - `LocalDOMWindow::reportError` 與 `WorkerGlobalScope::reportError` 共用 `ExecutionContext::DispatchErrorEvent`（含 `in_dispatch_error_event_` re-entrancy 防護）。
  - `display::ScreenInfo` 由 browser 經 `VisualProperties`／`Widget::UpdateScreenRects` 推播至 renderer，`blink::Screen` 直接讀快取；桌面版無方向鎖定支援時 `ScreenOrientation::lock()` 回傳 rejected `NotSupportedError` `Promise`。
  - `PageAnimator::ServiceScriptedAnimations` 先執行 `window` 與 `visualViewport` 的 resize 事件，再於 scroll steps 派發 `document` 與 `visualViewport` 的 `scroll`。
  - `LocalDOMWindow::stop()` 呼叫 `FrameLoader::StopAllLoaders()` 遞迴自身與子孫 frame，並經 `LocalFrameHost::Stop()` 只停止 browser 端對應的 `FrameTreeNode` 子樹。
- **差異**：machopo 目前無 pinch-zoom、`availWidth`／`availHeight` 暫未扣除工作列、`window.stop()` 暫不中止已發出的子資源請求，且以上皆明載於 `docs/limitations.md`。

## 已決定的事項

以下皆於 **2026-12-11** 確認：

- **`0-1A`（API 範圍）**：納入核心 4 項（`self.reportError`、`window.screen`、`window.visualViewport`、`window.stop`）、唯讀 `ScreenOrientation`（含 `onchange`、rejected `NotSupportedError` `lock()` 與 no-op `unlock()`），以及 `window.clientInformation`、`window.status` 與六個 `BarProp`；排除 `alert`／`confirm`／`prompt`／`print`、`move*`／`resize*` 與大型獨立子系統。不選僅做核心（`0-1B`／`0-1C`），避免 `screen.orientation` 缺口與重複開 RFC。
- **`0-2A`（`Screen` 資料來源）**：擴充 `RendererMsg::UpdateScreenRects` 夾帶 `ScreenInfo { rect, color_depth }`（視窗模式取自 `winit` `current_monitor()`，`availWidth`／`availHeight` 暫同 `rect` 寬高，headless 回退至 `window_screen_rect`／viewport size，色深預設 `24`）。不選純 renderer 視窗推導（`0-2B`），以免視窗模式下回報錯誤螢幕解析度。
- **`0-3A`（`VisualViewport` 與 `resize`／`scroll`）**：實作無 pinch-zoom 版唯讀 `VisualViewport`（`offsetLeft = 0`、`offsetTop = 0`、`scale = 1.0`，detached 全為 `0`），並於 rendering update 補上 `window` → `visualViewport` `resize` 步驟，及於 `run_scroll_steps()` 補上 `document` → `visualViewport` `scroll` 連動。不選略過 `resize` 事件（`0-3B`），以維持事件語意完整並覆蓋既有 `window.onresize` 缺口。
- **`0-4A`（`window.stop()` 取消範圍）**：採呼叫端 frame 為根的子樹範圍停止導覽與解析（renderer 本地子樹 `abort_for_navigation()` + 清除 `Pending` 導覽 + `RendererHostMsg::StopLoading` + `WebContents::stop_loading_subtree()` + remote 子孫 `RendererMsg::StopFrameLoading`）。不選連帶取消所有子資源（`0-4B`，規模過大留待另案），也不選整頁停止（`0-4C`，會誤殺父／兄弟 frame）。
- **`0-5A`（`dom_wasm` 邊界與分階段）**：新物件定義於引擎無關的 `dom`／`dom_api`，僅對 `dom_js` 暴露、不擴充 `dom_wasm` WIT；實作分為兩段（第 1 階段 `reportError` + `screen`／`ScreenOrientation` + 舊相容屬性；第 2 階段 `visualViewport`／`resize`／`scroll` + `window.stop()` + 收尾）。不選單段合併（`0-5B`），以縮小每輪 diff 與 mutation test 範圍。

## 待決定

無。

## 之後的可能

- 補齊全載入器子資源取消（Chromium `FrameLoader::StopAllLoaders()` 等價行為）與瀏覽器 UI 停止按鈕。
- 在實作 `EventSource`（SSE）時，直接掛接本 RFC 建立的 frame abort hook。
- 透過平台 API 或未來 `winit` 版本補上扣除工作列／dock 的 `availWidth`／`availHeight`（與必要時之 `availLeft`／`availTop`）及真實螢幕旋轉角度。
- 若未來導入合成器 pinch-zoom，將 `VisualViewport` getter 與 `resize`／`scroll` 訊號改接至獨立 visual viewport 狀態。
- 若 `dom_wasm` guest 需要螢幕或視埠資訊，再另行擴充 WIT 介面。

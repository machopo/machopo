# RFC 0175：`OffscreenCanvas`、`OffscreenCanvasRenderingContext2D` 與 `ImageBitmap`

- 開始日期：2026-12-08
- 狀態：✅ 已完成：2026-12-08
- 細節：無
- 進度：`progress.md`（驗收、WPT 納管與突變測試結果見該檔；目前仍成立的限制見 `docs/limitations.md`）

## 摘要

在 `Window`、`DedicatedWorker` 與 `SharedWorker`（僅對 JS 暴露，不擴充 `dom_wasm` WIT）實作 HTML 規範的 `OffscreenCanvas`、`OffscreenCanvasRenderingContext2D`、`ImageBitmap`（含 `createImageBitmap()` 與 `transferToImageBitmap()`）、`ImageBitmapRenderingContext`、`[Transferable]`／`[Serializable]` 傳遞，以及 `HTMLCanvasElement.transferControlToOffscreen()`。設計上重用既有的 DOM 無關 [crates/canvas/src/lib.rs](../../crates/canvas/src/lib.rs)（`CanvasData`）、[crates/dom_api/src/canvas.rs](../../crates/dom_api/src/canvas.rs) 2D 演算法、[crates/renderer/src/canvas.rs](../../crates/renderer/src/canvas.rs)／[crates/renderer/src/canvas_encoder.rs](../../crates/renderer/src/canvas_encoder.rs) 繪圖與編碼管線，以及 [crates/raster/src/image_decode.rs](../../crates/raster/src/image_decode.rs) 影像解碼器；全程維持純 safe Rust（零新增 `unsafe`）、不新增第三方 crate，並分三階段落地。

## 動機

1. **`OffscreenCanvas` 是目前完整 WPT 中最大的單一功能檔案缺口**：
   - `crates/canvas` 與 `HTMLCanvasElement` 的 Canvas 2D（[RFC 0033](../0033-canvas-2d/README.md)）已高度完整，且 `CanvasGradient`、`CanvasPattern`、`Path2D`、`TextMetrics`、`ImageData` 在 [crates/dom_api/src/interfaces.rs](../../crates/dom_api/src/interfaces.rs) 皆已標記 `#[exposed(Window, Worker)]`；[crates/dom_api/src/canvas.rs](../../crates/dom_api/src/canvas.rs) 兩千餘行裡僅約十餘處耦合到 `HTMLCanvasElement`／`Document`。
   - 完整 WPT 的 `html/canvas/offscreen/` 幾乎全部與 `html/canvas/element/` 成對生成（`Window` 的 `.html` 加上 `DedicatedWorker` 的 `.worker.js`），因缺少 `OffscreenCanvas` 與 `OffscreenCanvasRenderingContext2D` 而大面積失敗。
2. **`ImageBitmap` 與 `createImageBitmap()` 同時卡住 `element/` 與 `offscreen/` 的影像／合成測試**：
   - `html/canvas/element/` 已納管的 `compositing/`、`drawing-images-to-the-canvas/`、`pixel-manipulation/` 中有大量 `.ini` 註記僅因缺少 `createImageBitmap` 而失敗；`html/canvas/offscreen/` 的 `drawing-images-to-the-canvas/` 與 pattern 測試亦以 `fetch()` → `response.blob()` → `createImageBitmap(blob)` 載入圖片。
   - `OffscreenCanvas.transferToImageBitmap()` 與 `ImageBitmapRenderingContext`（`getContext("bitmaprenderer")`）則是 offscreen reftest 與 worker 離屏繪圖回傳畫面的標準路徑。
3. **真實網頁與 Worker 繪圖效益**：
   - 現代網頁的圖表、影像前處理、離屏縮圖與壓縮（`convertToBlob()`）、以及將 `<canvas>` 透過 `transferControlToOffscreen()` 移到 DedicatedWorker 繪製以免阻塞主執行緒，皆直接依賴這組 API。
4. **並行開發隔離**：
   - 與同時進行的表單／網路／XHR／`FormData` 工作及 [RFC 0174](../0174-dom-small-costs/README.md)（`DocumentData` origin、live collection、`querySelector`、`input.value`、`location.rs`、`history.rs`）幾乎無檔案重疊。

**目標**：

- 第 1 階段在 `Window`、`DedicatedWorker`、`SharedWorker` 提供完整的 `OffscreenCanvas` 與 `OffscreenCanvasRenderingContext2D`（含 `convertToBlob()`、worker 端離屏 raster 與字型 shaping、`OffscreenCanvas` 作為 `CanvasImageSource`），以最小改動解鎖絕大多數 `html/canvas/offscreen/` 測試。
- 第 2 階段補齊 `ImageBitmap`、`OffscreenCanvas.transferToImageBitmap()`、`createImageBitmap()`（支援 `HTMLImageElement`、`HTMLCanvasElement`、`OffscreenCanvas`、`ImageBitmap`、`Blob`、`ImageData` 與 `ImageBitmapOptions`），並納入 `ImageBitmapRenderingContext`（`getContext("bitmaprenderer")`）。
- 第 3 階段接入 `OffscreenCanvas` 的 `[Transferable]`、`ImageBitmap` 的 `[Serializable]`／`[Transferable]`，以及 `HTMLCanvasElement.transferControlToOffscreen()` 的同行程 placeholder 同步繪製管線。
- 維持零新增 `unsafe`、不改 `Cargo.lock`、V8 專屬程式嚴格留在 `crates/dom_js`。

**不在範圍內**：

- WebGL、WebGL2、WebGPU（`getContext("webgl")`／`"webgl2"`／`"webgpu"` 依規範回傳 `null`；已 detached 時依規範先丟 `InvalidStateError`）。
- Canvas 2D 尚未實作的既有功能：`filter`、layers（`beginLayer`／`endLayer`）、`lang`、`getTransform()`／`DOMMatrix`、`display-p3` 色彩空間換算、`float16` 像素儲存、`ImageData.pixelFormat`、WebP 編碼。
- Web font（`@font-face` 與 `FontFace`／`self.fonts`）。
- `createImageBitmap()` 中 machopo 尚未具備的來源型別：`SVGImageElement`、`HTMLVideoElement`、`VideoFrame`、`CSSStyleImageValue`。
- `SVGImageElement`、`HTMLVideoElement`、`VideoFrame` 作為 `CanvasImageSource`。
- 已自 WHATWG HTML 規範移除的 `OffscreenCanvasRenderingContext2D.commit()`。
- `<img crossorigin>` 的 CORS 載入（不影響本 RFC 的 `origin_clean` 傳遞機制）。
- `dom_wasm` WIT 介面擴充（見「已決定的事項」第 4 項）。

**已解決的 `docs/limitations.md` 限制**：

- 「Bindings 和 DOM API」中 `<canvas>` 條目：移除「沒有 `OffscreenCanvas`」、補上 `getContext("bitmaprenderer")`（`ImageBitmapRenderingContext`）與 `HTMLCanvasElement.transferControlToOffscreen()`、更新 `CanvasImageSource` 來源清單補上 `OffscreenCanvas` 與 `ImageBitmap`，並新增獨立條目記錄剩餘限制（含跨行程 placeholder `messageerror`、尚未有 Worker `BeginFrame`／`rAF` 與獨立 Viz `FrameSink`、`ImageBitmap` 跨行程 64 MiB 上限與 storage 拒絕）。
- 「Bindings 和 DOM API」中 `postMessage`／`structuredClone()` 與 transfer 條目：將 `ImageBitmap` 納入可複製與可 transfer 清單，將 `OffscreenCanvas` 納入可 transfer 清單。

## 設計概要

對網頁作者而言，在 `Window`、`DedicatedWorker`、`SharedWorker` 中皆可離屏繪圖並輸出：

```js
// 第 1 階段：Window 或 Worker 內直接繪圖與轉檔
const off = new OffscreenCanvas(300, 150);
const ctx = off.getContext("2d");
ctx.fillStyle = "seagreen";
ctx.fillRect(10, 10, 120, 80);
ctx.font = "20px sans-serif";
ctx.fillText("machopo", 20, 60);
const blob = await off.convertToBlob({ type: "image/png" });

// 第 2 階段：ImageBitmap 與 createImageBitmap
const bmp = off.transferToImageBitmap(); // 移出目前點陣圖，不重設 2D 狀態堆疊
const resp = await fetch("/images/sample.png");
const decoded = await createImageBitmap(await resp.blob());
ctx.drawImage(decoded, 0, 0);
decoded.close();

// 第 3 階段：將 <canvas> 控制權轉交給 DedicatedWorker
const placeholder = document.querySelector("canvas");
const workerCanvas = placeholder.transferControlToOffscreen();
worker.postMessage({ canvas: workerCanvas }, [workerCanvas]);
// worker 端取得 "2d" context 繪圖，task 結束時自動提交快照至主執行緒顯示
```

主要規範差異與錯誤行為：

- `new OffscreenCanvas(width, height)` 與 `width`/`height` setter 皆為 `[EnforceRange] unsigned long long`（非有限數、負數或超過 `2^53 - 1` 丟 `TypeError`；`null` 轉為 `0`）。
- `offscreen.getContext(contextId, options)` 的 `contextId` 為 WebIDL enum `OffscreenRenderingContextId`（`"2d"`、`"bitmaprenderer"`、`"webgl"`、`"webgl2"`、`"webgpu"`）：**不認得的字串丟 `TypeError`**（與 `HTMLCanvasElement.getContext` 回 `null` 不同）；已 detached 的 `OffscreenCanvas` 呼叫 `getContext()` 先丟 `InvalidStateError`；僅 `"2d"`（及 `"bitmaprenderer"`）轉換 `options`。
- `OffscreenCanvasRenderingContext2D` 沒有 DOM 元素與文件樣式：`currentcolor` 一律解析為不透明黑（`#000000`），`direction` 的 `"inherit"` 一律為 `"ltr"`，`font` 的 `em` 以 `10px sans-serif` 計算、`rem` 以 `16px` 計算，不需依附 frame 即可設定 `font` 與繪製／量測文字。
- `offscreen.width`／`offscreen.height` 設值（即使值相同）時，若有 2D context 會重設其狀態堆疊、清空點陣圖並將 `origin_clean` 恢復為 `true`；超大但合法的 `u64` 尺寸（例如 `2^31 - 1`）保留讀回值，僅在通過 `canvas::is_valid_bitmap_size` 時配置像素。
- `<canvas>` 呼叫 `transferControlToOffscreen()` 後進入 placeholder 模式：對 placeholder 呼叫 `getContext()`、`transferControlToOffscreen()` 或寫入 `width`／`height` IDL 屬性皆丟 `InvalidStateError`。

## 詳細設計

### 1. GC 物件與 2D Context 共用層（`crates/dom`、`crates/dom_api`）

- **`OffscreenCanvas`（繼承 `EventTarget`）**：
  - 沿用 [crates/dom/src/event.rs](../../crates/dom/src/event.rs) 的 `EventTargetImpl` 模式（同 `MessagePort`、`FileReader`、`Worker`、`AbortSignal`），新增 `offscreen_canvas: Member<OffscreenCanvasData>`，在 `dom_api` 以 `OffscreenCanvasObject` 區分。
  - `OffscreenCanvasData` 持有：
    - `width: Cell<u64>`、`height: Cell<u64>`（`0..=9_007_199_254_740_991`）
    - `mode: Cell<OffscreenCanvasMode>`（`None`、`Context2d`、`BitmapRenderer`、`Detached`）
    - `context_2d: Member<OffscreenCanvasRenderingContext2d>`（與第 2 階段 `bitmap_renderer`）
    - `has_placeholder: Cell<bool>`、`placeholder_dirty: Cell<bool>` 與 `placeholder: External<Cell<Option<PlaceholderSink>>>`（未連結 placeholder 為 `None`，一般離屏畫布的 2D 繪圖只讀 `has_placeholder` 快篩）
    - `context: Member<ExecutionContext>`（建立或反序列化所在 realm 的執行環境，供 `convertToBlob()` 排程與 worker font cache 查詢）
  - 支援 `oncontextlost` 與 `oncontextrestored` event handler 屬性（machopo 目前不遺失軟體點陣圖，但可透過 `dispatchEvent` 與屬性反射正常存取）。
- **`OffscreenCanvasRenderingContext2d`**（決定 `1A`）：
  - 在 [crates/dom/src/canvas.rs](../../crates/dom/src/canvas.rs) 新增獨立 `#[derive(GcObject)] pub struct OffscreenCanvasRenderingContext2d`（欄位與 `CanvasRenderingContext2d` 對稱：`canvas: Member<EventTargetImpl>`、`settings`、`data`、`styles`、`wrapper`），並以 `CanvasContext2dRef<'gc> { Html(Gc<'gc, CanvasRenderingContext2d>), Offscreen(Gc<'gc, OffscreenCanvasRenderingContext2d>) }` 或共用 helper 統一操作 `settings`、`data`、`styles`（`save`/`restore`/`reset`/`style_slot`）。
  - 兩者為不同 Rust GC 型別，`dom_js` 的 `bindings::is_wrapper::<T>` 在編譯期靜態分離：`Object.getPrototypeOf(ctx) === OffscreenCanvasRenderingContext2D.prototype`、`Object.getPrototypeOf(OffscreenCanvasRenderingContext2D.prototype) === Object.prototype`，跨原型 `call`/`apply` 自動丟 `TypeError`。
  - 在 [crates/dom_api/src/canvas.rs](../../crates/dom_api/src/canvas.rs) 仿 Blink `BaseRenderingContext2D`，將約 85 個共用 2D 方法改寫為接受 `impl CanvasContext<'gc>` 泛型（在內部轉為 `CanvasContext2dRef<'gc>`），保留僅有的 5 處分歧：
    1. `canvas` getter（回傳 `HTMLCanvasElement` vs `OffscreenCanvas`）
    2. `record_draw`（HTML 呼叫 `record_canvas_draw(node)`；Offscreen 若無 placeholder 不觸發主畫面重繪，第 3 階段有 placeholder 才標記待提交）
    3. `flush`（HTML 走 `FrameLayout::flush_canvas(node_id)`；Offscreen 統一透過 `lend_frame_layout(doc_id, ...)` 走 `FrameLayout::flush_canvas_data`，`Window` 對應 `Frame`、`Worker` 對應註冊在 `FrameId(0)` 的 `WorkerCanvasLayout`）
    4. `currentcolor`（HTML 讀 inline `style`；Offscreen 固定不透明黑 `ComputedColor`）
    5. `font`／`direction`／`shape_canvas_text`（HTML 依附 frame 與 computed style；Offscreen 固定 `10px sans-serif`、`rem = 16.0`、`Direction::Ltr`，font cache 掛在 `DocumentData` 或 `WorkerGlobalScope`，shaping 統一走 `FrameLayout::shape_canvas_text`）。
- **WebIDL 參數型別擴充（[crates/dom_api/src/typed.rs](../../crates/dom_api/src/typed.rs)）**：
  - 重用既有的 `EnforcedU64`（`[EnforceRange] unsigned long long`：`ToNumber` 後檢查有限、`trunc(x)` 落在 `0.0..=9_007_199_254_740_991.0`，否則 `TypeError`），補上 `impl RetType for EnforcedU64`（以 `ret_f64` 回傳精確 `u64`）；另新增 `OffscreenRenderingContextId`（未知 enum 字串於參數轉換階段丟 `TypeError`）與 `OffscreenContextOptions`（透過 `front.is_dictionary_like` 忽略 primitive `options` 而不丟錯）。
  - 擴充 `CanvasImageSource` union：第 1 階段加入 `OffscreenCanvas`（`HTMLImageElement | HTMLCanvasElement | OffscreenCanvas`），第 2 階段加入 `ImageBitmap`；`source_image()` 檢查 `OffscreenCanvas` 是否 detached 或寬高為 0（丟 `InvalidStateError`），超限尺寸回 `invalid_canvas_source(size)`，並先 `flush(..., CanvasFlush::Read)` 讀取快照與 `origin_clean`。
  - `ImageEncodeOptions` 字典（`type = "image/png"`、`quality?: f64`，允許 `NaN` 並依 `jpeg_quality` 回落預設 `92`），於 `crates/dom/dictionary_members.txt` 補登 `quality`（`type` 已存在）。

### 2. Raster、字型與非同步編碼（`crates/renderer`、`crates/browser`、`crates/base`）

- **Raster 執行位置**（決定 `2A`）：
  - `Window` 端：在 `FrameLayout`（[crates/dom_api/src/layout.rs](../../crates/dom_api/src/layout.rs)、[crates/renderer/src/frame_view.rs](../../crates/renderer/src/frame_view.rs)）新增 `flush_canvas_data(&mut self, data: &mut CanvasData, settings: CanvasSettings, flush: CanvasFlush)`，直接複用 [crates/renderer/src/canvas.rs](../../crates/renderer/src/canvas.rs) 的 `flush_data` 與 `CanvasRaster` 執行緒（含 `willReadFrequently` 與讀回 2 次搬回策略）。
  - `Worker` 端：`WorkerCanvasLayout`（[crates/renderer/src/worker_thread.rs](../../crates/renderer/src/worker_thread.rs)，實作 `FrameLayout` 並註冊於 `V8WorkerEngine` 的 `FrameId(0)`）以 `Option<raster::RasterCache>` 惰性初始化 CPU `RasterCache`，`flush_canvas_data` 直接在該 worker 執行緒呼叫 `crate::canvas::draw_here_with_cache` 寫入 `data.pixels`（不替每個 worker 額外建立 `CanvasRaster` 執行緒）。
- **Worker 端文字 shaping 與系統字型**（決定 `3A`）：
  - `WorkerThread`（dedicated 與 shared）持有 `WorkerFonts`（`test_fonts` 旗標與 `Arc<SystemFontSource>`），於 `WorkerCanvasLayout` 以 `Option<Option<layout::TextContext>>` 惰性初始化（呼叫 `render_thread::build_text_context`，`test_fonts` 優先於 `SystemFontSource::None`）：未呼叫文字 API 的 worker 零成本。
  - 正式多行程模式下沿用 [crates/renderer/src/font_data.rs](../../crates/renderer/src/font_data.rs) 的 `BrowserFontDataService`（`to_browser` + `Arc<MainThreadScheduler>`）。
  - **併發修正**：[crates/base/src/sequence_manager.rs](../../crates/base/src/sequence_manager.rs) 新增獨立的 `replies_ready: Condvar` 給 `sync_wait()`／`post_reply()`（並以 `replies_ready.notify_all()` 喚醒，`with_extra()` 與 `close()` 同時通知兩者），`post()`／`post_at()` 維持 `ready.notify_one()`：如此多執行緒併發 `sync_wait()` 不會互相遺失回覆喚醒，也不會偷走 owning thread 的 task 喚醒（已補兩項單元測試）。
  - [crates/browser/src/render_process_host.rs](../../crates/browser/src/render_process_host.rs) 的 `launch_worker_only`（及 [crates/renderer/src/child_process.rs](../../crates/renderer/src/child_process.rs)）改為在 `SERVES_SYSTEM_FONTS && !flags.test_fonts` 時同樣提供既有單例 `FontDataService`，sandbox 內仍絕不掃描本地字型檔。
- **`convertToBlob(options?) -> Promise<Blob>`**（決定 `4A`）：
  - 驗證順序依 HTML 規範（錯誤一律回傳 **rejected Promise**，沿用 [RFC 0169](../0169-webidl-secure-context-and-buffers/README.md) 的 `PendingPromise<Blob>`）：
    1. 若 `OffscreenCanvas` 已 detached → `InvalidStateError`。
    2. 若 `!origin_clean` → `SecurityError`。
    3. 若 `width == 0 || height == 0` → `IndexSizeError`（已核對 WPT `offscreencanvas.convert.to.blob.html`）；若 `!canvas::is_valid_bitmap_size(size)` → `EncodingError`。
    4. 擷取 `ExportBitmap`（先 `CanvasFlush::Read`，複用 [crates/canvas/src/export.rs](../../crates/canvas/src/export.rs) 的 `image_encoding` 與 `export_bitmap`），送交 `CanvasEncoder` 非同步編碼（PNG／JPEG；不支援格式回退 PNG，同 `HTMLCanvasElement.toBlob`）。
    5. 編碼完成後排回對應 realm（`Window` 或 `Worker` 的 `WorkerTask::CanvasEncoded`）：成功 resolve `Blob(bytes, mime)`，失敗（`None`）reject `EncodingError`。

### 3. `ImageBitmap`、`createImageBitmap()` 與 `ImageBitmapRenderingContext`（第 2 階段）

- **`dom::ImageBitmap`**：`#[derive(GcObject)]`，持有 `External<Cell<Option<Box<ImageBitmapData>>>>`（[crates/canvas/src/bitmap.rs](../../crates/canvas/src/bitmap.rs)：`size: (u32, u32)`、`image: gfx::ImageData`、`premultiplied: bool`、惰性 `premultiplied_cache: Option<gfx::ImageData>`、`origin_clean: bool`）與 `wrapper: JsEdge`（決定 `6A`）。`close()` 或被消費／transfer 後設為 `None`，`width`／`height` 讀回 `0`。
- **`transferToImageBitmap()`**：
  - detached 或 `mode == None` → `InvalidStateError`；`"2d"` 寬或高為 `0` 或無效尺寸 → `InvalidStateError`。
  - `"2d"` 模式：先 `CanvasFlush::Read` 取出當前快照（保留 pending `CanvasRaster` 快照避免阻塞主執行緒）與 `origin_clean`，以 `CanvasData::clear_bitmap()` 清除點陣圖與錄製 op、**將來源 `origin_clean` 重設為 `true`**，同時保留 drawing state stack（含 clip 與 transform）與 current default path。
  - `"bitmaprenderer"` 模式：若已有移入的 `ImageBitmapData` 則直接移出並重設為 `None`；否則以畫布尺寸與 `alpha` 背景建立空白 `ImageBitmap`（無效或零尺寸丟 `InvalidStateError`）。
- **`createImageBitmap(image, [sx, sy, sw, sh,] options?) -> Promise<ImageBitmap>`**：
  - 掛載於 `Window` 與 `WorkerGlobalScope`（重載 2 參數與 6 參數，錯誤透過 `maybe_rejecting` 一律回傳 rejected Promise）。
  - 來源支援：`HTMLImageElement`、`HTMLCanvasElement`、`OffscreenCanvas`、`ImageBitmap`、`Blob`（`raster::decode_rgba8` 保留 `catch_unwind` 與 `MAX_PIXELS` 上限）、`ImageData`（透過 `OpFront::with_array_bytes` 複製，已 detach 拒絕 `InvalidStateError`）。
  - 呼叫端同步驗證參數並拍下不可變 `ImageBitmapSourceData` 快照（`Encoded`／`Pixels`／`Blank`）：`sw == 0 || sh == 0` 拒絕 `RangeError`；超限裁切／`resizeWidth == 0`／`resizeHeight == 0`（含 `EnforcedU32` 截斷 `0.5` 為 `0`）／空白或損毀 `<img>`／已關閉 `ImageBitmap` 拒絕 `InvalidStateError`；負數或非有限 `resizeWidth`/`resizeHeight` 與未知 enum 拒絕 `TypeError`。
  - 後續 `wait_ready()`／解碼／EXIF 方向／裁切（支援負 `sw`/`sh` 與越界透明填補）／四階縮放（`Nearest`／`Triangle`／`CatmullRom`／`Lanczos3`，premultiplied 縮放後 clamp `r, g, b <= a`）／`flipY` 統一交由既有單條惰性 [crates/renderer/src/canvas_encoder.rs](../../crates/renderer/src/canvas_encoder.rs) 背景執行緒完成並排回 `ElementTaskKind::ImageBitmap` task（決定 `6b-A`）；未裁切／未縮放／未翻轉且 `premultiplied` 相同的 `Pixels` 來源走零複製快路徑。
- **`ImageBitmapRenderingContext`**（決定 `5A`）：
  - `getContext("bitmaprenderer", options?)` 同時支援 `HTMLCanvasElement` 與 `OffscreenCanvas`，與 `"2d"` 互斥；`HTMLCanvasElement.getContext()` 一併改為忽略 primitive `options` 並依 `contextId` 驗證設定。
  - `canvas` getter 回傳 `(HTMLCanvasElement or OffscreenCanvas)`；`transferFromImageBitmap(bitmap)`（必填 nullable `ImageBitmap?`）消費並 detach 傳入的 `ImageBitmap`（已 detach 丟 `InvalidStateError`，`null` 或改畫布寬高重設為空白），保留移入 `ImageBitmap` 的內在尺寸與 alpha 通道（對齊 HTML 規範與 WPT `bitmaprenderer-as-imagesource.html`、`context-creation-with-alpha.html`）。

### 4. `Transferable`／`Serializable` 與 `transferControlToOffscreen()`（第 3 階段）

- **Structured Clone 與 Transfer（[crates/dom_js/src/serialize.rs](../../crates/dom_js/src/serialize.rs)）**：
  - 沿用 [RFC 0034](../0034-message-channel/README.md) 與 [RFC 0169](../0169-webidl-secure-context-and-buffers/README.md) 的 `ValueSerializer`／`Transferred`／`TransferableMessage` 架構，新增兩個 host object tag：
    - `IMAGE_BITMAP_TAG`（`b'B'`，`[Serializable]` 與 `[Transferable]`）：共用單一 `bitmaps: Vec<ImageBitmapData>`（transfer list 物件佔 `0..T`，非 transfer clone 物件接續 `T..T+C`）。反序列化以 `take_slot` 單次取走，V8 正常序列化自動維護物件同一性（`[bmp, bmp]` 還原為同一 wrapper），偽造重複索引則安全失敗回 `messageerror`。非 transfer clone 若已關閉、`!origin_clean` 或為 `serialize_for_storage`（`history.pushState`）立刻丟 `DataCloneError`；transfer 物件依 HTML `StructuredSerializeWithTransfer` 順序於 `write_value` 之後檢查（使 getter 丟出的自訂例外優先，且 getter 期間關閉亦能攔截），任一 transfer 項目失敗皆先丟出最前面 index 的例外且不 detach 其他項目。
    - `OFFSCREEN_CANVAS_TAG`（`b'O'`，僅 `[Transferable]`）：未放進 transfer list 丟 `DataCloneError`；`write_value` 之後依 index 檢查：已 detached 丟 `DataCloneError`，已有 context（`Context2d`／`BitmapRenderer`）丟 `InvalidStateError`；通過後才呼叫 `take_offscreen_canvas_for_transfer`（因此序列化期間 getter 對 `width`/`height` 的修改會正確反映到轉移結果），同行程搬移 `(width, height, Option<PlaceholderSink>, dirty)`，原物件 `width = 0`、`height = 0`、`mode = Detached`。
  - **跨行程協定與安全檢查（[crates/protocol/src/renderer.rs](../../crates/protocol/src/renderer.rs)、[crates/dom_api/src/engine.rs](../../crates/dom_api/src/engine.rs)、[crates/renderer/src/port_bridge.rs](../../crates/renderer/src/port_bridge.rs)，決定 `8A`）**：
    - `TransferableMessage` 新增 `image_bitmaps: Vec<TransferredImageBitmap>`（`width: u32`、`height: u32`、`premultiplied: bool`、`data: RelayBuffer`；計入 `TransferableMessage::size()` 共用 `PORT_QUEUE_LIMIT`）與 `offscreen_canvases: Vec<TransferredOffscreenCanvas>`（`width: u64`、`height: u64`）；`origin_clean` 不走 wire（反序列化端固定為 `true`，tainted 物件已於發送端被 `DataCloneError` 擋下）。
    - 三組常數以編譯期 `assert!` 在 `protocol` 與 `dom_api` 同步：`MAX_TRANSFERRED_IMAGE_BITMAP_BYTES = 64 MiB`、`MAX_TRANSFERRED_IMAGE_BITMAP_SIDE = 65535`、`MAX_OFFSCREEN_CANVAS_DIMENSION = 2^53 - 1`。
    - `into_transferable()` 在任何 `OffscreenCanvas` 帶有 `PlaceholderSink`、維度越界、`ImageBitmap` 總像素超過 64 MiB（先以 checked 算術核驗再 `wait_ready()` 與複製）、pending snapshot 失敗或配置失敗時，皆清掉 payload、保留 `ports`、設 `locked_to_agent_cluster: true`（接收端觸發 `messageerror` 而不踢掉 sender）；`port_bridge::to_protocol()` 具相同保護；Browser 入口 `TransferableMessage::check()` 零 panic 驗證（違規回 `BadMessage`），`from_transferable()` 亦做防禦性重驗（含未在 `value` 中參照的孤立 transfer 項目）。
    - `ImageBitmapData::from_rgba8()` 與 `copy_rgba8_bytes()`（[crates/canvas/src/bitmap.rs](../../crates/canvas/src/bitmap.rs)）使 `dom_js` 不必新增 `gfx` 正式依賴。
- **`HTMLCanvasElement.transferControlToOffscreen()` 與 placeholder 管線（決定 `9A`）**：
  - [crates/dom_api/src/interfaces.rs](../../crates/dom_api/src/interfaces.rs) 的 `transferControlToOffscreen()` 標記 `#[window]`（instance method 需此屬性觸發 `prepare_window()`），優先取 `this` 文件的 relevant realm（對齊 HTML 規範，跨 iframe 呼叫仍建立於元素所屬 realm），無 window 文件時回退至呼叫端 `window`；若 `<canvas>` 已有 `"2d"`、`"bitmaprenderer"` 或已是 placeholder 則丟 `InvalidStateError`。
  - `ElementData::canvas_placeholder: Member<CanvasPlaceholder>` 持有 receiver 與 `PlaceholderApplied { size, frame, origin_clean, version }`；placeholder 模式下 `getContext()`（任意 id）、`transferControlToOffscreen()` 與 `width`/`height` IDL setter（即使值相同）皆丟 `InvalidStateError`，`setAttribute("width"/"height", ...)` 靜默忽略（不影響 placeholder 尺寸），`width`/`height` getter 與 `Cx::canvas_size()` 回傳已套用的 placeholder 尺寸（`offscreen_placeholder_size` 各自獨立保留雙軸 `u32`，避免 `0 × 25` 被歸零成 `0 × 0`），`cloneNode()` 產生獨立的非 placeholder `<canvas>`。
  - `PlaceholderSink`（`Arc<PlaceholderShared>`）搭配 per-DOM `PlaceholderInbox`（`Dom::set_placeholder_waker` 送 `MainThreadTask::PlaceholderFrames`）與每畫布 `queued: AtomicBool`（`SeqCst` 配對 `apply_placeholder_frames` 先清旗標再讀 `state`，保證無遺失喚醒且高頻提交只排 O(1) 通知）；`dirty` 旗標隨 transfer 保留，確保 transfer 前的 resize 仍會提交。
  - **提交時機**：共用 `dom_api::flush_dirty_placeholders(cx)`（沿用 `ApiCx::with_layouts` 同時服務主執行緒與 worker）：
    - Worker（[crates/renderer/src/worker_thread.rs](../../crates/renderer/src/worker_thread.rs)）：於每輪迴圈頂端、**`if closing.get()` 之前**呼叫 `engine.flush_dirty_placeholders()`，確保初始腳本、每個 dirty task 與緊接 `self.close()` 前的最後一幀皆會提交。
    - 主執行緒（[crates/renderer/src/render_thread.rs](../../crates/renderer/src/render_thread.rs)）：於 `after_task()` 呼叫 `flush_dirty_placeholders()` 與 `apply_placeholder_frames()`（同步腳本與其 microtask 期間 placeholder 仍維持舊值，對齊 WPT `offscreencanvas.resize.html`），於 `MainThreadTask::PlaceholderFrames` 呼叫 `apply_placeholder_frames()`，並於 `begin_main_frame()` 的 `run_animation_frames()` 前套用 worker 新幀、後 flush 主執行緒 `rAF` 畫出的 placeholder 並按需呼叫 `request_next_frame_if_dom_changed()`。
  - 尺寸變更時呼叫 `set_needs_reattach(element)` 更新內在版面大小與 `getComputedStyle`，並呼叫 `record_canvas_draw(element)`；[crates/renderer/src/frame_view.rs](../../crates/renderer/src/frame_view.rs) 的 `flush_canvas` 透過 `Cx::canvas_placeholder_snapshot`（回傳 `Option<PlaceholderFrame>`）直接餵入既有 `canvases_drawn()` `TextureLayer` 快路徑；`drawImage(placeholder)`、`createPattern(placeholder)`、`toDataURL()`、`toBlob()` 與 `createImageBitmap(placeholder)` 皆讀取最新已套用快照與 `origin_clean`（tainted 時匯出丟 `SecurityError`，`transferToImageBitmap()` 清空並標記 dirty 後恢復 clean）。

### 測試

- **單元與整合測試**：
  - `crates/base`：`SequenceManager::sync_wait`／`post_reply` 多執行緒併發等待測試（覆蓋 `notify_all()`）。
  - `crates/dom` 與 `crates/dom_api`：`OffscreenCanvas` 尺寸驗證（`EnforcedU64` 邊界 `0`、`-1`、`2^53 - 1`、`2^53`、`NaN`、`Infinity`、`null`）、`getContext` enum 驗證與 detached 錯誤順序、寬高設值重置狀態、`CanvasImageSource` 零尺寸與 `origin_clean` 傳遞、`ImageBitmap` 生命週期。
  - `crates/dom_js`：`OffscreenCanvasRenderingContext2D` 原型鏈與跨原型 `Illegal invocation`、`currentcolor`／`font`／`direction` 獨立語意、`convertToBlob()` Promise resolve／reject、Worker 內繪圖與文字 shaping、`structuredClone`／`postMessage` transfer 錯誤與 detach 行為。
  - `crates/renderer`／`crates/shell`：DedicatedWorker 透過 `transferControlToOffscreen()` 繪圖、resize、`bitmaprenderer` 與 `self.close()` 尾幀提交、跨行程 SharedWorker 傳遞與 `messageerror`；視窗情境測試 [tests/scenarios/offscreen-canvas.txt](../../tests/scenarios/offscreen-canvas.txt)（含同尺寸重繪像素驗證與 resize 版面更新驗證）。
- **WPT**：
  - 跑 `html/canvas/offscreen/`、`html/canvas/element/`、`imagebitmap-renderingcontext/`、`html/webappapis/structured-clone/`、`workers/semantics/structured-clone/` 與 `html/infrastructure/safe-passing-of-structured-data/`；macOS 以 `--processes 4` 執行。完整驗收、納管清單與突變測試結果見 `progress.md`。
- **Mutation test 與靜態檢查**：
  - 三個階段皆撰寫對應 TOML spec 跑 `scripts/test.py mutate` 並全數抓到（結果完整保留於 `progress.md`，完成收尾時刪除 spec 檔）。
  - 跑 `scripts/sanity.py` 全 7 項、`cargo fmt --check`（不加 `--all`）、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。

### 分階段（皆已完成於 2026-12-08）

1. **第 1 階段：`OffscreenCanvas` + `OffscreenCanvasRenderingContext2D` 核心（`Window` + `Worker` + `convertToBlob()`）**
   - `OffscreenCanvas`、`OffscreenCanvasRenderingContext2D`、`EnforcedU64`、`CanvasImageSource` 納入 `OffscreenCanvas`、Window／Worker raster 與惰性 `TextContext`、`SequenceManager::post_reply` 分離 `replies_ready: Condvar`＋`notify_all()`、`convertToBlob()`。
2. **第 2 階段：`ImageBitmap`、`transferToImageBitmap()`、`createImageBitmap()` 與 `ImageBitmapRenderingContext`**
   - `ImageBitmap`、`CanvasImageSource` 納入 `ImageBitmap`、`transferToImageBitmap()`、全來源 `createImageBitmap()` 與 `ImageBitmapOptions`、`ImageBitmapRenderingContext`（`getContext("bitmaprenderer")` 互斥與 per-`contextId` 選項驗證），並收斂 `html/canvas/element/` 既有 `.ini`。
3. **第 3 階段：`Transferable`／`Serializable` 與 `HTMLCanvasElement.transferControlToOffscreen()`**
   - `dom_js/src/serialize.rs` 支援 `OffscreenCanvas` transfer 與 `ImageBitmap` clone／transfer（含跨行程 `TransferableMessage`、`RelayBuffer` 64 MiB 上限與 Browser `check()`）。
   - `HTMLCanvasElement.transferControlToOffscreen()`、同行程 `PlaceholderSink`／`PlaceholderInbox` 自動提交管線與視窗情境測試 `offscreen-canvas`。

## 缺點

- `interfaces.rs` 需為 `OffscreenCanvasRenderingContext2D` 宣告一份約 85 個成員的項目清單（因 `declare!` 尚無 `interface mixin` 語法，同 `Request`/`Response` 的 `Body` mixin 慣例）；實作本身透過泛型共用，僅宣告表略增行數。
- 依決定 `3A`，每個實際呼叫 canvas 文字 API 的 worker 會各自持有一份 `layout::TextContext`（字型檔案位元組由 `Arc`／mmap 映射，但 shaping cache 各自獨立）；未呼叫文字 API 的 worker 則完全不配置。
- 第 3 階段的 `PlaceholderSink` 僅支援同 renderer 行程的 placeholder 連結（`Window` 與其 `DedicatedWorker`／巢狀 worker 永遠同行程，覆蓋絕大多數情境）；若未來要將 placeholder `OffscreenCanvas` transfer 到跨站 iframe 或獨立行程的 `SharedWorker`，才需要改接跨行程 Viz `SurfaceId`（`OffscreenCanvasFrameSink`）。
- 由於尚未實作 `vello_gpu` 加速，worker 繪圖的快照提交回主執行緒仍經由記憶體中的 `gfx::ImageData`（同現有 `HTMLCanvasElement`）。

## 理由和其他做法

- **為何第 1 階段就同時做 `Window` 與 `Worker`，而不是先只做 `Window`？**
  - `html/canvas/offscreen/` 約半數為 `.worker.js`，而 `crates/canvas` 與 `raster::draw_into` 本身已經完全與 DOM／main thread 解耦；在 `WorkerGlobalHost` 補上惰性 `RasterCache` 與 `TextContext` 改動很小，卻能一次解鎖雙倍的測試與真實 worker 繪圖能力。
- **為何把 `ImageBitmap` 放進同一份 RFC（第 2 階段）而非另外開一份？**
  - `OffscreenCanvas.prototype.transferToImageBitmap()` 本身是 `OffscreenCanvas` 介面的必要方法，且 `html/canvas/offscreen/` 的影像繪製與 reftest 高度依賴 `createImageBitmap()` 與 `transferToImageBitmap()`。切為第 2 階段既保持每段可獨立 merge，又不必拆分兩份互相指涉的 RFC。
- **為何暫不引入 `interface mixin` 到 `dom_api_macros`？**
  - 改動 proc-macro 風險與維護面較大，且既有 `Body` mixin 已採各 interface 明確宣告、底層共用函式的慣例；本 RFC 僅新增 `OffscreenCanvasRenderingContext2D` 一處，直接以泛型函式（接受 `impl CanvasContext<'gc>`）共用實作最單純。
- **不做會怎樣？**
  - `html/canvas/offscreen/` 維持近乎全面失敗，已納管的 `html/canvas/element/` 影像合成 `.ini` 持續堆積，且網頁無法在 Worker 中做任何離屏繪圖或影像解碼。

## 先例

- **Chromium / Blink**：
  - `CanvasRenderingContext2D` 與 `OffscreenCanvasRenderingContext2D` 皆繼承 C++ `BaseRenderingContext2D` 共用繪圖邏輯，但在 WebIDL 與 `ScriptWrappable` 上為兩個獨立介面（本 RFC 選項 `1A` 照做）。
  - Blink 的 `OffscreenCanvas` 透過 `CanvasResourceProvider` 在 GPU process 繪製，placeholder `<canvas>` 透過 `OffscreenCanvasSurfaceImpl`／`SurfaceLayerBridge` 直接向 Viz 提交 `CompositorFrame`（machopo 目前為 `vello_cpu` 且 DedicatedWorker 同行程，改以 `PlaceholderSink` 餵入 `FrameView::canvases_drawn()` 複用既有 `TextureLayer`，大幅降低複雜度）。
  - `HTMLCanvasElement.toBlob()` 與 `OffscreenCanvas.convertToBlob()` 共用 `CanvasAsyncBlobCreator`：先於呼叫端同步擷取不可變快照（`StaticBitmapImage`）；在主執行緒上 PNG 走 `PostIdleTask` 分段編碼（逾時 fallback 至背景執行緒池）、JPEG／WebP 丟 `worker_pool::PostTask`；在 Worker（`!IsMainThread()`）上直接丟 `worker_pool::PostTask`（`EncodeImageOnEncoderThread`）壓縮，編完後把 bytes 回送至該 worker 的 `TaskType::kCanvasBlobSerialization` task runner 建立 `Blob` 與 resolve `Promise`（本 RFC 決定 `4A` 照此設計，改由整個 renderer 共用單條惰性 `CanvasEncoder` 背景執行緒）。
  - `ImageBitmap` 在 Blink 持有不可變 `StaticBitmapImage`，同行程 transfer／clone 零複製、跨行程序列化像素（本 RFC 第 3 階段照做）。
- **Firefox / Gecko**：
  - `OffscreenCanvas` 繼承 `DOMEventTargetHelper`，worker 端支援軟體 Canvas 2D 與跨執行緒 `ImageBridge` 更新 placeholder。
- **WebKit**：
  - 同樣分離 `CanvasRenderingContext2D` 與 `OffscreenCanvasRenderingContext2D` 原型、共用 `CanvasRenderingContext2DBase`，worker 端惰性初始化字型與繪圖緩衝區。

## 已決定的事項

2026-12-08 確認（第 1 階段）：

1. **`1A` — 獨立 `dom::OffscreenCanvasRenderingContext2d` GC 型別＋共用 2D 實作**：新增獨立 `#[derive(GcObject)] pub struct OffscreenCanvasRenderingContext2d`，在 [crates/dom_api/src/canvas.rs](../../crates/dom_api/src/canvas.rs) 以 Blink `BaseRenderingContext2D` 風格泛型共用所有 2D 方法、[crates/dom_api/src/interfaces.rs](../../crates/dom_api/src/interfaces.rs) 各自宣告。不選 `1B`（共用單一 `dom::CanvasRenderingContext2d` 加執行期 `ObjectType` marker），因為獨立 GC 型別在編譯期靜態隔離原型、跨原型呼叫自動丟 `TypeError`，且熱路徑零額外分支。
2. **`2A` — `Window` 沿用 `CanvasRaster`、`Worker` 惰性同步 CPU 繪製**：`Window` 端複用 `FrameLayout` 既有的 `CanvasRaster` 執行緒（維持 off-main-thread 與 `willReadFrequently`／讀回 2 次搬回策略）；`Worker` 端於 worker 執行緒惰性建立 `raster::RasterCache` 同步 `raster::draw_into`。不選 `2B`（全行程共用單一 `CanvasRaster` 執行緒，多 worker 互相序列化且讀像素多一次跨執行緒往返）與 `2C`（`Window` 也全同步，大畫布會阻塞主執行緒）。
3. **`3A` — DedicatedWorker 與 `SharedWorker` 皆惰性啟用 `TextContext`**：兩類 worker 皆在首次呼叫文字 API 時惰性建立 `layout::TextContext`（`test_fonts` 或 `BrowserFontDataService`，並在 [crates/base/src/sequence_manager.rs](../../crates/base/src/sequence_manager.rs) 分離 `replies_ready: Condvar` 且於 `post_reply()` 呼叫 `notify_all()`，避免多執行緒 `sync_wait` 死鎖或偷走 task 喚醒），[crates/browser/src/render_process_host.rs](../../crates/browser/src/render_process_host.rs) 的 `launch_worker_only` 與 [crates/renderer/src/child_process.rs](../../crates/renderer/src/child_process.rs) 同樣傳遞單例 `FontDataService`（sandbox 內仍不掃本地字型檔）。不選 `3B`（`SharedWorker` 回傳空字型），以對齊 Chromium 行為且未畫字時零成本。
4. **`4A` — 僅對 JS 暴露，`Window` 與 `Worker` 共用背景 `CanvasEncoder` 編碼**：`OffscreenCanvas`、`OffscreenCanvasRenderingContext2D`（及後續 `ImageBitmap`）不擴充 `dom_wasm` WIT（同 [RFC 0170](../0170-encoding-api-and-url-encoding/README.md)）；`convertToBlob()` 在呼叫端同步拍快照後，統一交由整個 renderer 行程共用的單條惰性 [crates/renderer/src/canvas_encoder.rs](../../crates/renderer/src/canvas_encoder.rs) 背景執行緒壓縮 PNG／JPEG，完成後依回送目標（`Main` 或 `Worker(Weak<WorkerScheduler>)`）排 task 建立 `Blob` 並 resolve `Promise`，對齊 Blink `CanvasAsyncBlobCreator`（差別僅在單執行緒 vs `worker_pool`）。不選 `4B`（Worker 在 DOM task 內同步壓縮，編大圖會阻塞 worker 事件迴圈）。

2026-12-08 確認（第 2 階段）：

5. **`5A` — 隨第 2 階段一併實作 `ImageBitmapRenderingContext`（`getContext("bitmaprenderer")`）**：`HTMLCanvasElement` 與 `OffscreenCanvas` 皆支援 `getContext("bitmaprenderer", { alpha })`、`canvas` getter 與 `transferFromImageBitmap(bitmap | null)`，並實作 `"2d"` 與 `"bitmaprenderer"` 互斥及 `HTMLCanvasElement.getContext()` 依 `contextId` 轉換 `options`。對齊 Chromium 獨立的 `ImageBitmapRenderingContext`，零複製接管 `gfx::ImageData` 並解鎖 WPT `imagebitmap-renderingcontext/`。不選 `5B`（延後實作）。
6. **`6A` — `image::imageops::FilterType` 四階縮放與 `premultiplied: bool` 儲存**：重用 workspace 既有 `image 0.25.10`（不改 `Cargo.lock`），`resizeQuality` 對應 `"pixelated"` → `Nearest`、`"low"` → `Triangle`、`"medium"` → `CatmullRom`、`"high"` → `Lanczos3`（premultiplied 縮放後 clamp `r, g, b <= a` 防 overshoot）；`ImageBitmapData` 追蹤 `premultiplied: bool`（`"default"`／`"premultiply"` 零轉換存 premultiplied RGBA8；`"none"` 保留 unpremultiplied 原始值，於繪入 canvas／`bitmaprenderer` 時再轉 premultiplied），對齊 Chromium `SkAlphaType`（`kPremul` vs `kUnpremul`）。不選 `6B`（統一轉 premultiplied 並只分 nearest／bilinear）。
7. **`6b-A` — `createImageBitmap()` 統一走既有單條惰性背景 `CanvasEncoder` 執行緒**：6 種來源（`Blob`、`HTMLImageElement`、`HTMLCanvasElement`、`OffscreenCanvas`、`ImageBitmap`、`ImageData`）皆在呼叫端同步驗證參數並擷取不可變快照（含 `<img>` 尚未解碼的 bytes 與 `CanvasRaster` 的 `PendingPixels`），交由既有共用的 `Arc<CanvasEncoder>` 背景執行緒執行 `wait_ready()`／解碼／`imageOrientation`／裁切／縮放／premultiply，完成後依 `Main` 或 `Worker(Weak<WorkerScheduler>)` 排回 task resolve／reject。不與 `style::StylePool` 共用（避免 `--num-style-threads 1` 無執行緒、阻塞式 `wait_ready()`／大圖解碼拖慢主執行緒平行 style `in_place_scope`、worker-only 行程開 8 MiB stack worker，以及破壞 `toBlob` 的 FIFO 順序）；亦暫不選 `B`（另開 1 條解碼執行緒）、`C`（記憶體來源同步處理阻塞呼叫端）或 `D`（另開專用惰性 `rayon::ThreadPool`，未來若有併發解碼瓶頸可於 `renderer` 內部替換而不改 DOM 介面）。

2026-12-08 確認（第 3 階段）：

8. **`8A` — 無 placeholder 的 `OffscreenCanvas` 支援跨行程 transfer，含 placeholder 跨行程改發 `messageerror`**：無 placeholder 且 `mode == None` 的 `OffscreenCanvas` 僅攜帶 `(width, height)`（兩個 `u64`，各驗證 `<= 2^53 - 1`），於 `TransferableMessage` 的 `offscreen_canvases` 欄位傳遞並由 `TransferableMessage::check()` 核驗（可正確反映序列化期間 getter 對寬高的修改，且免去在 V8 `ValueSerializer` 位元組流外加自訂封套），使 `SharedWorker` 與跨站 `iframe` 皆可正常接收並離屏繪圖；含 placeholder（持有同行程 `PlaceholderSink`）的 `OffscreenCanvas` 於 `into_transferable()` 跨行程轉碼時走既有 `locked_to_agent_cluster: true` 降級路徑（清掉 payload、保留 `ports` 維持 `PortRouter` 帳務、不踢掉 sender），讓接收端觸發 `messageerror` 而非靜默斷開顯示連結，並同步記錄於 `docs/limitations.md`。跨行程 `ImageBitmap` 則透過 `RelayBuffer` 放進 `TransferableMessage` 並計入 `size()`（共用 64 MiB 上限，合法超限同樣降級 `messageerror`，偽造尺寸／長度於 `check()` 回 `BadMessage`）。不選 `8B`（連無 placeholder 也禁止跨行程）與 `8C`（於本階段實作跨行程 Viz `SurfaceId` 嵌入）。
9. **`9A` — `DedicatedWorker` 於每個 dirty task 尾端立即提交並以 `AtomicBool` 合併主執行緒喚醒**：每次 worker task 結束（含初始腳本結束與 `self.close()` 之前）對 dirty 的 placeholder `OffscreenCanvas` 執行 flush 並覆寫共享 `PlaceholderState` 的最新快照，以 `AtomicBool` 合併通知避免重複排入 `MainThreadScheduler`；主執行緒收到後再透過既有 `request_main_frame()` 對齊 `BeginMainFrame`（VSync）合成（未 transfer 的主執行緒 placeholder `OffscreenCanvas` 走同一條 `PlaceholderState` 路徑）。不選 `9B`（寫死 16 ms timer 既對不齊實際更新率又延遲單幀更新）與 `9C`（於本階段一併實作 Worker `BeginFrame`／`requestAnimationFrame`）；將「Worker 端 `BeginFrame`＋`requestAnimationFrame`」與「Worker 直連 Viz `FrameSink`」列入下方「之後的可能」，於本 RFC 完成後接續另開 RFC 補齊。

## 待決定

無。

## 之後的可能

- **DedicatedWorker 的 `BeginFrame`（VSync）訊號與 `requestAnimationFrame` / `cancelAnimationFrame`（緊接於本 RFC 後規劃）**：將 compositor 的 VSync／`rendering opportunity` 傳遞至 `DedicatedWorkerGlobalScope`，支援 worker 端 `requestAnimationFrame`／`cancelAnimationFrame`，並將 placeholder `OffscreenCanvas` 的 raster 與提交改為對齊 `BeginFrame` 觸發（於兩次 VSync 之間累積 2D drawing ops、一次 raster，避免高頻 `setTimeout(0)` 重複 CPU raster）。
- **Worker 直連 Viz 的獨立 `OffscreenCanvasFrameSink`（`SurfaceId`）**：讓 worker 畫布繞過主執行緒直接向 Viz 提交 `CompositorFrame`（主執行緒執行重 JS 阻塞時 worker 動畫仍維持 60/120 fps），同時解鎖含 placeholder 的 `OffscreenCanvas` 跨行程 transfer 至獨立行程的 `SharedWorker` 或跨站 `iframe`。
- **Canvas 2D `filter`、layers（`beginLayer`／`endLayer`）與 `getTransform()`／`DOMMatrix`**：補上後會同時提升 `html/canvas/element/` 與 `html/canvas/offscreen/` 的剩餘子目錄。
- **`FontFace` / `FontFaceSet`（CSS Font Loading API）**：解鎖 `html/canvas/offscreen/text/` 中依賴 `new FontFace(...)` 的測試。
- **`ImageData` 的 `structuredClone()` 序列化**與 **WebP 編碼**。
- **`vello_gpu` 加速 canvas raster**。

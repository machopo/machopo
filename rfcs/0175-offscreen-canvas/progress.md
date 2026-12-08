# RFC 0175 的進度：`OffscreenCanvas`、`OffscreenCanvasRenderingContext2D` 與 `ImageBitmap`

開始日期：2026-12-08

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`OffscreenCanvas`、`OffscreenCanvasRenderingContext2D`（`Window` + `Worker`）與 `convertToBlob()` | 已完成 | 2026-12-08 |
| 第 2 階段：`ImageBitmap`、`transferToImageBitmap()`、`createImageBitmap()`（與 `ImageBitmapRenderingContext`） | 已完成 | 2026-12-08 |
| 第 3 階段：`Transferable`／`Serializable` 與 `HTMLCanvasElement.transferControlToOffscreen()` | 待開始 | — |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `OffscreenCanvas` 建構子、`width`/`height` `[EnforceRange] unsigned long long` 邊界與設值重置（含 `origin_clean = true`） | `dom_js` `canvas::offscreen_canvas_basics_prototypes_and_get_context`、`canvas::offscreen_canvas_font_currentcolor_resize_and_taint`；WPT `html/canvas/offscreen/canvas-host/`、`manual/the-offscreen-canvas/offscreencanvas.constructor.{html,worker.js}` |
| `OffscreenCanvas.getContext()` enum 驗證（未知字串 `TypeError`）、primitive `options` 忽略、不支援 id 回 `null`、detached 錯誤順序 | `dom_js` `canvas::offscreen_canvas_basics_prototypes_and_get_context`、`dom_api` `canvas::detached_offscreen_canvas_error_ordering_and_sources`；WPT `html/canvas/offscreen/canvas-context/` |
| `OffscreenCanvasRenderingContext2D` 獨立原型與跨原型 `Illegal invocation`、共用約 85 個 2D 方法、`currentcolor` 固定不透明黑、`direction: "inherit"` 固定 `ltr`、無 frame `font` 解析（`10px sans-serif`、`rem = 16px`）與每 document／每 worker 字型快取 | `dom_js` `canvas::offscreen_canvas_basics_prototypes_and_get_context`、`canvas::offscreen_canvas_font_currentcolor_resize_and_taint`、`dom_api` `table::`、`dom_wasm` `wit::`；WPT `html/canvas/offscreen/{conformance-requirements,drawing-rectangles-to-the-canvas,the-canvas-state,transformations}/` |
| `OffscreenCanvas` 作為 `CanvasImageSource`（零尺寸／detached 丟 `InvalidStateError`、非 `OffscreenCanvas` `EventTarget` 丟 `TypeError`、`origin_clean` 傳遞、self-draw 安全） | `dom_api` `canvas::detached_offscreen_canvas_error_ordering_and_sources`、`dom_js` `canvas::offscreen_canvas_font_currentcolor_resize_and_taint`、`canvas::offscreen_canvas_convert_to_blob_and_detached_errors`；WPT `html/canvas/element/compositing/2d.composite.grid.no_filter.{no_shadow,shadow}.{drawImage,pattern}.html`（4 份 reftest 移除 `.ini` 後全數通過） |
| `Window`（`CanvasRaster`）、`DedicatedWorker`（含巢狀 worker）與 `SharedWorker`（獨立 worker-only renderer + `FontDataService`）端離屏繪圖、文字 shaping／渲染、與共用背景 `CanvasEncoder` 之 `convertToBlob()`（PNG／JPEG、`quality: NaN`、快照不可變、錯誤 Promise 拒絕順序） | `dom_js` `canvas::offscreen_canvas_convert_to_blob_and_detached_errors`、`shell` `canvas::offscreen_canvas_works_in_window_worker_and_shared_worker` |
| `SequenceManager` 分離 `replies_ready: Condvar`＋`notify_all()`，避免多執行緒併發 `sync_wait` 死鎖或偷走 `post()`／`post_at()` 喚醒 | `base` `sequence_manager::tests::concurrent_sync_waits_receive_their_own_replies`、`task_wakeup_is_not_stolen_by_sync_wait` |
| 零新增 `unsafe`、不擴充 `dom_wasm` WIT、V8 僅限 `bindings`/`dom_js` | `scripts/sanity.py`（`unsafe`/`deps`/`spans`/`boundary`/`tests`/`numerics`/`docs`）、`dom_wasm` `wit::the_wit_is_the_tables` |
| `ImageBitmap`（`width`/`height`/`close()`、`premultiplied: bool` 與惰性 `premultiplied_cache`、`CanvasImageSource` 擴充與已關閉丟 `InvalidStateError`） | `canvas` `bitmap::tests::*`、`dom_js` `canvas::image_bitmap_transfer_and_bitmap_renderer`；WPT `createImageBitmap-drawImage-closed.html`、`createImageBitmap-premultiplyAlpha.html` |
| `OffscreenCanvas.transferToImageBitmap()`（2D 保留狀態堆疊／clip／transform／path 並重置 `origin_clean = true`；`bitmaprenderer` 移出點陣圖並重設為空白；無 context／零尺寸／detached 丟 `InvalidStateError`） | `dom_api` `canvas::detached_offscreen_canvas_error_ordering_and_sources`、`dom_js` `canvas::image_bitmap_transfer_and_bitmap_renderer`；WPT `imagebitmap-renderingcontext/transferFromImageBitmap-TransferToImageBitmap-offscreen.html` |
| `ImageBitmapRenderingContext`（`getContext("bitmaprenderer", { alpha })`、`<canvas>` 與 `OffscreenCanvas` 和 `"2d"` 互斥、`canvas` union、`transferFromImageBitmap(bitmap \| null)` 保留內在尺寸與 alpha 通道、`FrameView` 繪製、`HTMLCanvasElement.getContext()` 依 `contextId` 驗證與忽略 primitive `options`） | `dom_js` `canvas::get_context`、`canvas::image_bitmap_transfer_and_bitmap_renderer`、`shell` `canvas::image_bitmap_and_bitmap_renderer_end_to_end`；WPT `imagebitmap-renderingcontext/`（12 檔）、`2d.canvas.context.extraargs.{create,cache}.html` |
| `createImageBitmap()`（`Window` 與 `WorkerGlobalScope` 2／6 參數重載、6 種來源、共用惰性 `CanvasEncoder` 背景執行緒、EXIF `from-image`/`flipY`/`none`、負 `sw`/`sh` 與越界透明填補、單軸 `div_ceil` 與四階 `image::imageops::FilterType` 縮放＋premultiplied overshoot clamp） | `raster` `image_decode::tests::*`、`dom_js` `canvas::create_image_bitmap_validation_and_queue`、`shell` `canvas::image_bitmap_and_bitmap_renderer_end_to_end`；WPT `html/canvas/element/`（移除 60 份 `.ini`）、`html/canvas/offscreen/shadows/`（112 檔）、`html/canvas/element/manual/imagebitmap/`（7 檔） |

## 做過的檢查

### 2026-12-08（第 1 階段）

- **建置、格式與靜態檢查**：
  - `cargo fmt --check`（不帶 `--all`）：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（33s，零警告）。
  - `scripts/sanity.py` 全 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：全數通過。
  - LF 檢查：本次所有新增與修改檔案皆為 LF（0 個 `\r`）。
- **Workspace 測試**：
  - `cargo test --workspace --no-fail-fast`（63 個測試 binary）：初跑 `6565 passed, 1 failed, 1 ignored`（`ignored` 為 `bench::bench_calls`）；唯一失敗為 `dom_wasm` `wit::a_guest_gets_the_plain_members` 缺少 JS-only 介面名稱 `"OffscreenCanvas"`、`"OffscreenCanvasRenderingContext2D"`（`wit::the_wit_is_the_tables` 本身已通過）。補齊 `crates/dom_wasm/tests/it/wit.rs` 後重跑 `cargo test -p dom_wasm --test it`：`83 passed, 0 failed`（合計 **6566 passed, 0 failed, 1 ignored**）。
- **WPT（`--processes 4`，`target/debug/machopo`）**：
  - 核心 `html/canvas/offscreen/` 試跑（`--all`，258 tests，9.4s）：`254 / 258` 通過（6 個子目錄 `canvas-context/` 30/30、`canvas-host/` 70/70、`conformance-requirements/` 4/4、`drawing-rectangles-to-the-canvas/` 64/64、`the-canvas-state/` 40/40、`transformations/` 44/44，以及 `manual/the-offscreen-canvas/offscreencanvas.constructor.{html,worker.js}` 2/2 全綠；其餘 4 份 `manual/` 失敗分別因第 2 階段 `ImageBitmap`／第 3 階段 transfer 與缺少 `WebGLRenderingContext`）。
  - 其餘 10 個 `html/canvas/offscreen/` 子目錄試跑（`--no-build --all`，1801 tests，1m33s）：`1395 / 1801` 通過（合計 **1649 / 2059 = 80.1%**，0 crash、0 timeout、0 個第 1 階段實作 bug）：`color-type` 4/8、`compositing` 130/220、`drawing-images-to-the-canvas` 13/54、`fill-and-stroke-styles` 441/495、`line-styles` 64/66、`path-objects` 377/410、`pixel-manipulation` 108/118、`reset` 62/74、`shadows` 92/112、`text` 104/244（406 份失敗主因：182 份 `createImageBitmap`、95 份 `FontFace`、34 份 `transferToImageBitmap`/`filter` reftest、32 份 experimental `TextMetrics`、30 份 `DOMPoint`/`DOMMatrix`/`getTransform`、12 份 `display-p3`/`float16`/`pixelFormat`，其餘皆與既有 `element/` 失敗一致）。
  - 既有收錄且提及 `OffscreenCanvas` 的測試（108 tests，1514 checks，12.7s）：0 regression、1 `UNEXPECTED-PASS`（修剪 `tests/wpt/metadata/html/infrastructure/safe-passing-of-structured-data/transfer-errors.window.js.ini` 的 `[Cannot transfer the same OffscreenCanvas twice]`）。
  - 完整已收錄 `html/canvas/element/`（1088 tests，2270 checks，29.2s）：0 regression、4 `UNEXPECTED-PASS` reftest（`2d.composite.grid.no_filter.{no_shadow,shadow}.{drawImage,pattern}.html`；核對 HTML 與預烘 PNG 參考圖確認為真實像素比對通過，最大通道差 2–4、差異像素 29144–29568 皆在 `0-33000`／`0-4` 容許範圍內，已刪除 4 份 `.ini`）。
  - 收錄 6 個全綠 `html/canvas/offscreen/` 子目錄與 `offscreencanvas.constructor.{html,worker.js}`（共 254 檔、0 份新 `.ini`）至 `tests/wpt/include.txt` 後，複跑 `html/canvas/offscreen/`、`transfer-errors.window.js` 與 4 份 `compositing` reftest：**259 tests / 627 checks，627 expected，0 unexpected**（12s）。
- **Mutation test（`rfcs/0175-offscreen-canvas/mutate-stage1.toml`，RFC 還在進行中暫留於本資料夾）**：
  - `caffeinate -i python3 scripts/test.py mutate rfcs/0175-offscreen-canvas/mutate-stage1.toml`（12m40s）：**25 / 25 全部抓到（24 caught、1 hung、0 missed、0 build failure）**，執行完畢已確認 `target/mutate/` 為空、所有檔案已還原。

| Mutation | 檔案 | 結果 | 抓到的測試指令 |
| --- | --- | --- | --- |
| `sequence_manager post_reply uses notify_one` | `crates/base/src/sequence_manager.rs` | caught (6s) | `cargo test -q -p base -- sequence_manager::tests::` |
| `sequence_manager sync_wait waits on ready` | `crates/base/src/sequence_manager.rs` | hung (300s) | `cargo test -q -p base -- sequence_manager::tests::` |
| `dom_api OffscreenRenderingContextId maps webgl to 2d` | `crates/dom_api/src/typed.rs` | caught (25s) | `cargo test -q -p dom_api --test it canvas::` |
| `dom_api OffscreenRenderingContextId accepts unknown string` | `crates/dom_api/src/typed.rs` | caught (21s) | `cargo test -q -p dom_api --test it canvas::` |
| `dom_api OffscreenContextOptions rejects primitive options` | `crates/dom_api/src/typed.rs` | caught (21s) | `cargo test -q -p dom_api --test it canvas::` |
| `dom_api CanvasImageSource skips is_offscreen_canvas check` | `crates/dom_api/src/typed.rs` | caught (22s) | `cargo test -q -p dom_api --test it canvas::` |
| `dom_api offscreen_get_context skips detached check` | `crates/dom_api/src/canvas.rs` | caught (21s) | `cargo test -q -p dom_api --test it canvas::` |
| `dom_api convert_to_blob skips detached check` | `crates/dom_api/src/canvas.rs` | caught (16s) | `cargo test -q -p dom_api --test it canvas::` |
| `dom_api convert_to_blob uses && for zero size` | `crates/dom_api/src/canvas.rs` | caught (16s) | `cargo test -q -p dom_api --test it canvas::` |
| `dom_api source_image skips detached check` | `crates/dom_api/src/canvas.rs` | caught (17s) | `cargo test -q -p dom_api --test it canvas::` |
| `dom set_offscreen_canvas_width writes when detached` | `crates/dom/src/canvas.rs` | caught (10s) | `cargo test -q -p dom_api --test it canvas::` |
| `dom set_offscreen_canvas_height writes when detached` | `crates/dom/src/canvas.rs` | caught (9s) | `cargo test -q -p dom_api --test it canvas::` |
| `dom offscreen_bitmap_size uses && for zero` | `crates/dom/src/canvas.rs` | caught (12s) | `cargo test -q -p dom_js --test it canvas::offscreen_canvas_` |
| `dom offscreen_bitmap_size clamps overflow to zero` | `crates/dom/src/canvas.rs` | caught (11s) | `cargo test -q -p dom_js --test it canvas::offscreen_canvas_` |
| `dom reset_offscreen_context_for_resize keeps taint` | `crates/dom/src/canvas.rs` | caught (11s) | `cargo test -q -p dom_js --test it canvas::offscreen_canvas_` |
| `dom canvas_encoded skips promise task push` | `crates/dom/src/canvas.rs` | caught (11s) | `cargo test -q -p dom_js --test it canvas::offscreen_canvas_` |
| `dom_api convert_to_blob ignores origin_clean` | `crates/dom_api/src/canvas.rs` | caught (42s) | `cargo test -q -p dom_js --test it canvas::offscreen_canvas_` |
| `dom_api run_blob_task swallows reject` | `crates/dom_api/src/canvas.rs` | caught (38s) | `cargo test -q -p dom_js --test it canvas::offscreen_canvas_` |
| `dom_api set_font uses wrong rem root size for OffscreenCanvas` | `crates/dom_api/src/canvas.rs` | caught (24s) | `cargo test -q -p dom_js --test it canvas::offscreen_canvas_` |
| `renderer frame_view flush_canvas_data skips flush` | `crates/renderer/src/frame_view.rs` | caught (18s) | `cargo test -q -p shell --test it canvas::offscreen_canvas_` |
| `renderer worker_thread flush_canvas_data skips draw` | `crates/renderer/src/worker_thread.rs` | caught (9s) | `cargo test -q -p shell --test it canvas::offscreen_canvas_` |
| `renderer worker_thread shape_canvas_text returns None` | `crates/renderer/src/worker_thread.rs` | caught (8s) | `cargo test -q -p shell --test it canvas::offscreen_canvas_` |
| `renderer worker_thread skips take_canvas_encodes drain` | `crates/renderer/src/worker_thread.rs` | caught (37s) | `cargo test -q -p shell --test it canvas::offscreen_canvas_` |
| `renderer canvas_encoder drops worker reply` | `crates/renderer/src/canvas_encoder.rs` | caught (35s) | `cargo test -q -p shell --test it canvas::offscreen_canvas_` |
| `renderer build_text_context ignores test_fonts` | `crates/renderer/src/render_thread.rs` | caught (9s) | `cargo test -q -p shell --test it canvas::offscreen_canvas_` |

### 實作過程中發現並調整的事項

- `SequenceManager` 原計畫僅將 `post_reply()` 改為 `self.ready.notify_all()`，實作時發現與 `post()`／`post_at()` 共用 `ready` 時，停在 `sync_wait()` 的 worker 仍可能偷走 `ready.notify_one()` 給 owning thread 的 task 喚醒；改為獨立的 `replies_ready: Condvar`（`post_reply()` 呼叫 `replies_ready.notify_all()`，`with_extra()` 與 `close()` 同時通知兩個 `Condvar`）並補兩項測試。
- `OffscreenCanvas.getContext('2d', options)` 依 WPT `2d.canvas.context.extraargs.{create,cache}.html` 須接受 primitive（`false`/`123`/`'test'`/`Symbol`）而不丟 `TypeError`，改以 `OffscreenContextOptions`（`front.is_dictionary_like`）處理。
- Worker 端繪圖與文字 shaping 透過 `WorkerCanvasLayout` 實作既有 `FrameLayout` 並註冊於 `V8WorkerEngine` 的 `FrameId(0)`，直接複用 `lend_frame_layout(None, ...)`，不需在 `WorkerGlobalHost` 重複介面。
- 第 2 階段前置觀察：`createImageBitmap` 實作後將直接解鎖已收錄 `html/canvas/element/` 中的 59 份 `.ini`（36 `compositing`、20 `drawing-images-to-the-canvas`、3 `pixel-manipulation`）以及 `html/canvas/offscreen/` 中 182 份測試。

### 2026-12-08（第 2 階段）

- **建置、格式與靜態檢查**：
  - `cargo fmt --check`（不帶 `--all`）：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（28s，零警告；移除 `crates/canvas/src/bitmap.rs` 一處多餘 `#[expect(clippy::arithmetic_side_effects)]`）。
  - `scripts/sanity.py` 全 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：全數通過。
  - LF 檢查：本次所有新增與修改檔案皆為 LF（0 個 `\r`）。
- **Workspace 測試**：
  - `cargo test --workspace --no-fail-fast`（63 個測試 binary，6m52s）：**6575 passed, 0 failed, 1 ignored**（`ignored` 為 `bench::bench_calls`；比第 1 階段新增 9 項測試）。
- **WPT（`--processes 4`，`target/debug/machopo`）**：
  - 試跑 `imagebitmap-renderingcontext/` + `html/canvas/element/manual/imagebitmap/` + `offscreencanvas.transfer.to.imagebitmap.html`（41 tests，56s）：零個第 2 階段實作 bug；`imagebitmap-renderingcontext/` 通過 **12 / 14**（僅 2 份待第 3 階段 `transferControlToOffscreen`）；`manual/imagebitmap/` 的 7 份核心 testharness 檔（`blob-invalidtype`、`bounds`、`drawImage-closed`、`exif-orientation`、`exif-orientation_none`、`premultiplyAlpha`、`sizeOverflow`）與 2D reftest 全綠（其餘失敗皆因第 3 階段 clone／transfer、`XMLHttpRequest`、`HTMLVideoElement`、`SVGImageElement` 或 `webgl`）。
  - 其餘 10 個 `html/canvas/offscreen/` 子目錄試跑（`--no-build --all`，1801 tests，1m14s）：**1575 / 1801 通過（比第 1 階段再多 `+180` 檔全綠，合計 1829 / 2059 = 88.8%，0 crash、0 timeout）**：`color-type` 4/8、`compositing` 202/220（+72）、`drawing-images-to-the-canvas` 53/54（+40，僅剩 `2d.drawImage.svg.html`）、`fill-and-stroke-styles` 485/495（+44）、`line-styles` 64/66、`path-objects` 377/410、`pixel-manipulation` 112/118（+4）、`reset` 62/74、`shadows` **112/112**（+20，100%）、`text` 104/244。
  - 既有已收錄 `html/canvas/element/` + `html/canvas/offscreen/` + `transfer-errors.window.js`（1343 tests，45s）：0 regression、**61 個 `UNEXPECTED-PASS`**（刪除 **60 份** `html/canvas/element/` `.ini`：2 `canvas-context` `extraargs`、36 `compositing`、20 `drawing-images-to-the-canvas`、2 `pixel-manipulation`；修剪 `transfer-errors.window.js.ini` `[Cannot transfer the same ImageBitmap twice]`）。
  - 其他提及 `ImageBitmap` 的既有已收錄測試（11 tests，含修剪 `workers/semantics/interface-objects/001.worker.js.ini` 與 `003.any.js.ini`）：**1307 checks，0 unexpected**（2.4s）。
  - 新收錄 **131 檔**（0 份新 `.ini`）至 `tests/wpt/include.txt`：`html/canvas/offscreen/shadows/`（112 檔）、`imagebitmap-renderingcontext/`（12 檔）、`html/canvas/element/manual/imagebitmap/`（7 檔；排除缺 `reftest-wait` 的非同步 reftest 與依賴 WebGL 的 `-webgl.html`）。複跑全體已收錄 `html/canvas/element/`、`html/canvas/offscreen/`、`imagebitmap-renderingcontext/` 與 `transfer-errors.window.js`：**1474 tests / 3194 checks，0 unexpected**（40s）。
- **Mutation test（`rfcs/0175-offscreen-canvas/mutate-stage2.toml`，RFC 還在進行中暫留於本資料夾）**：
  - 初次執行發現 `target_resize_dimensions` 內 `(Some(w), None)` 的 `if w == 0` 為等價 mutation（尾端 `is_valid_bitmap_size(dst).then_some(dst)` 已擋下），改為突變 `is_valid_bitmap_size(dst)`；第二次執行抓出 `raster resize_rgba8 skips premultiplied clamp` 未被偵測（原測試像素每點皆 `R == A`，卷積不會 ringing 超過 `A`），補上固定半透明 `alpha = 100`、`R` 在 `0 ↔ 100` 跳變的測試列（並於基準確認 `clamp_premultiplied = false` 確實產生 `R > A`）。
  - 完整重跑 `caffeinate -i python3 scripts/test.py mutate rfcs/0175-offscreen-canvas/mutate-stage2.toml`（7m14s）：**24 / 24 全數抓到（24 caught、0 hung、0 missed、0 build failure）**，執行完畢已確認 `target/mutate/` 為空、所有檔案已還原。

| Mutation | 檔案 | 結果 | 抓到的測試指令 |
| --- | --- | --- | --- |
| `canvas bitmap target_resize_dimensions uses truncating div` | `crates/canvas/src/bitmap.rs` | caught (2s) | `cargo test -q -p canvas -- bitmap::` |
| `canvas bitmap target_resize_dimensions skips valid size check` | `crates/canvas/src/bitmap.rs` | caught (2s) | `cargo test -q -p canvas -- bitmap::` |
| `canvas bitmap premultiplied_for_draw skips premultiply` | `crates/canvas/src/bitmap.rs` | caught (2s) | `cargo test -q -p canvas -- bitmap::` |
| `canvas bitmap flip_y_in_place skips row swap` | `crates/canvas/src/bitmap.rs` | caught (3s) | `cargo test -q -p canvas -- bitmap::` |
| `raster decode_rgba8 always applies EXIF orientation` | `crates/raster/src/image_decode.rs` | caught (3s) | `cargo test -q -p raster -- image_decode::` |
| `raster resize_rgba8 maps High to Nearest` | `crates/raster/src/image_decode.rs` | caught (2s) | `cargo test -q -p raster -- image_decode::` |
| `raster resize_rgba8 skips premultiplied clamp` | `crates/raster/src/image_decode.rs` | caught (2s) | `cargo test -q -p raster -- image_decode::` |
| `raster resize_rgba8 skips zero dimension guard` | `crates/raster/src/image_decode.rs` | caught (2s) | `cargo test -q -p raster -- image_decode::` |
| `dom take_image_bitmap_data leaves bitmap open` | `crates/dom/src/canvas.rs` | caught (14s) | `cargo test -q -p dom_js --test it canvas::` |
| `dom image_bitmap_ready skips context task push` | `crates/dom/src/canvas.rs` | caught (12s) | `cargo test -q -p dom_js --test it canvas::` |
| `dom_api EnforcedU32 accepts negative values` | `crates/dom_api/src/typed.rs` | caught (41s) | `cargo test -q -p dom_js --test it canvas::` |
| `dom_api parse_image_bitmap_options skips oversized crop check` | `crates/dom_api/src/canvas.rs` | caught (38s) | `cargo test -q -p dom_js --test it canvas::` |
| `dom_api NullableImageBitmap rejects null` | `crates/dom_api/src/typed.rs` | caught (41s) | `cargo test -q -p dom_js --test it canvas::` |
| `dom_api get_context allows 2d after bitmaprenderer` | `crates/dom_api/src/canvas.rs` | caught (39s) | `cargo test -q -p dom_js --test it canvas::` |
| `dom_api get_context allows bitmaprenderer after 2d` | `crates/dom_api/src/canvas.rs` | caught (10s) | `cargo test -q -p dom_js --test it canvas::` |
| `dom_api transferToImageBitmap skips clear_bitmap` | `crates/dom_api/src/canvas.rs` | caught (8s) | `cargo test -q -p dom_js --test it canvas::` |
| `dom_api bitmap_renderer_export ignores origin_clean` | `crates/dom_api/src/canvas.rs` | caught (8s) | `cargo test -q -p dom_js --test it canvas::` |
| `dom_api parse_image_bitmap_options uses && for sw/sh zero` | `crates/dom_api/src/canvas.rs` | caught (8s) | `cargo test -q -p dom_js --test it canvas::` |
| `dom_api parse_image_bitmap_options allows zero resize` | `crates/dom_api/src/canvas.rs` | caught (8s) | `cargo test -q -p dom_js --test it canvas::` |
| `dom_api run_image_bitmap_task swallows reject` | `crates/dom_api/src/canvas.rs` | caught (22s) | `cargo test -q -p dom_js --test it canvas::` |
| `renderer canvas_encoder skips FlipY` | `crates/renderer/src/canvas_encoder.rs` | caught (19s) | `cargo test -q -p shell --test it canvas::image_bitmap_` |
| `renderer canvas_encoder drops worker bitmap delivery` | `crates/renderer/src/canvas_encoder.rs` | caught (37s) | `cargo test -q -p shell --test it canvas::image_bitmap_` |
| `renderer worker_thread skips take_image_bitmap_jobs` | `crates/renderer/src/worker_thread.rs` | caught (37s) | `cargo test -q -p shell --test it canvas::image_bitmap_` |
| `renderer documents skips take_image_bitmap_jobs` | `crates/renderer/src/render_thread/documents.rs` | caught (37s) | `cargo test -q -p shell --test it canvas::image_bitmap_` |

### 第 2 階段實作過程中確認的細節

- `ImageBitmapRenderingContext.transferFromImageBitmap(bitmap)` 移入非 `null` 的 `ImageBitmap` 後，畫布作為圖片來源／`createImageBitmap`／匯出時沿用該 `ImageBitmap` 的內在尺寸（忽略 `canvas.width`/`height`）與原始 alpha 通道（即使以 `{ alpha: false }` 建立，`drawImage` 仍讀回半透明值，見 WPT `bitmaprenderer-as-imagesource.html` 與 `context-creation-with-alpha.html`）；僅在無移入點陣圖或 `transferFromImageBitmap(null)` 時回落至畫布屬性尺寸的透明／不透明黑。
- `<img>` 的 `gfx::ImageData` 存的是未解碼原始檔案 bytes（含 EXIF），正好讓 `createImageBitmap(img, { imageOrientation: "none" })` 透過 `raster::decode_rgba8(bytes, false)` 讀取未旋轉的原始像素。
- `dom::BlobData::shared_bytes()` 回傳 `Arc<[u8]>`，包一層 `Arc::new(...)` 即可轉成 `Arc<dyn AsRef<[u8]> + Send + Sync>` 零複製送往背景 `CanvasEncoder` 執行緒。
- `crates/dom_api/src/canvas.rs` 讓 `HTMLCanvasElement.getContext()` 改用 `OffscreenContextOptions`（忽略 primitive、依 `contextId` 驗證）後，順帶解鎖既有的 `2d.canvas.context.extraargs.{create,cache}.html`。

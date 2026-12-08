# RFC 0175 的進度：`OffscreenCanvas`、`OffscreenCanvasRenderingContext2D` 與 `ImageBitmap`

- 開始日期：2026-12-08
- 完成日期：2026-12-08
- 驗證平台：macOS（Apple Silicon，Rust toolchain 依 `rust-toolchain.toml`）
- 狀態：✅ 已完成（三階段全數完成；merge 後請於 GitHub Actions 手動觸發 `gc.yml`，因新增 `OffscreenCanvasData`、`OffscreenCanvasRenderingContext2d`、`ImageBitmap`、`ImageBitmapRenderingContext`、`ImageBitmapPending`、`CanvasPlaceholder` 等 `GcObject` 型別）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`OffscreenCanvas`、`OffscreenCanvasRenderingContext2D`（`Window` + `Worker`）與 `convertToBlob()` | 已完成 | 2026-12-08 |
| 第 2 階段：`ImageBitmap`、`transferToImageBitmap()`、`createImageBitmap()` 與 `ImageBitmapRenderingContext` | 已完成 | 2026-12-08 |
| 第 3 階段：`Transferable`／`Serializable` 與 `HTMLCanvasElement.transferControlToOffscreen()` | 已完成 | 2026-12-08 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| `OffscreenCanvas` 與 2D | 建構子、`width`/`height` `[EnforceRange] unsigned long long` 邊界與設值重置（含 `origin_clean = true`） | `cargo test -p dom_js --test it canvas::offscreen_canvas_`；WPT `html/canvas/offscreen/canvas-host/`、`manual/the-offscreen-canvas/offscreencanvas.constructor.{html,worker.js}` |
| `OffscreenCanvas` 與 2D | `OffscreenCanvas.getContext()` enum 驗證（未知字串 `TypeError`）、primitive `options` 忽略、WebGL／WebGPU 回 `null`、detached 先丟 `InvalidStateError` | `cargo test -p dom_api --test it canvas::detached_offscreen_canvas_error_ordering_and_sources`、`cargo test -p dom_js --test it canvas::offscreen_canvas_basics_prototypes_and_get_context`；WPT `html/canvas/offscreen/canvas-context/` |
| `OffscreenCanvas` 與 2D | `OffscreenCanvasRenderingContext2D` 獨立原型與跨原型 `Illegal invocation`、泛型共用約 85 個 2D 方法、`currentcolor` 固定不透明黑、`direction: "inherit"` 固定 `ltr`、無 frame `font` 解析（`10px sans-serif`、`rem = 16px`）與 per-document／per-worker 字型快取 | `cargo test -p dom_js --test it canvas::offscreen_canvas_`、`cargo test -p dom_api --test it table::`、`cargo test -p dom_wasm --test it wit::`；WPT `html/canvas/offscreen/{conformance-requirements,drawing-rectangles-to-the-canvas,shadows,the-canvas-state,transformations}/` |
| `OffscreenCanvas` 與 2D | `OffscreenCanvas` 與 `ImageBitmap` 作為 `CanvasImageSource`（零尺寸／detached 丟 `InvalidStateError`、`origin_clean` 傳遞、self-draw 安全） | `cargo test -p dom_api --test it canvas::`、`cargo test -p dom_js --test it canvas::`；WPT `html/canvas/element/`（移除 65 份 `.ini`，含 4 份 `compositing` reftest 與 `2d.drawImage.detachedcanvas.html`） |
| Worker 與背景管線 | `Window`（`CanvasRaster`）、`DedicatedWorker`（含巢狀 worker）與 `SharedWorker`（獨立 worker-only renderer + 單例 `FontDataService`）離屏繪圖、文字 shaping 與共用惰性 `Arc<CanvasEncoder>` 之 `convertToBlob()` | `cargo test -p shell --test it canvas::offscreen_canvas_works_in_window_worker_and_shared_worker`、`cargo test -p dom_js --test it canvas::offscreen_canvas_convert_to_blob_and_detached_errors` |
| Worker 與背景管線 | `SequenceManager` 分離 `replies_ready: Condvar`＋`notify_all()`，避免多執行緒併發 `sync_wait` 死鎖或偷走 `post()`／`post_at()` 喚醒 | `cargo test -p base -- sequence_manager::tests::` |
| `ImageBitmap` 與 `bitmaprenderer` | `ImageBitmap`（`width`/`height`/`close()`、`premultiplied: bool` 與惰性 `premultiplied_cache`）、`transferToImageBitmap()`（保留 2D 狀態堆疊與路徑並重置 `origin_clean = true`） | `cargo test -p canvas -- bitmap::`、`cargo test -p dom_js --test it canvas::image_bitmap_transfer_and_bitmap_renderer`；WPT `canvas-ImageBitmap-close.html`、`createImageBitmap-drawImage-closed.html`、`createImageBitmap-premultiplyAlpha.html` |
| `ImageBitmap` 與 `bitmaprenderer` | `ImageBitmapRenderingContext`（`getContext("bitmaprenderer", { alpha })`、`<canvas>` 與 `OffscreenCanvas` 和 `"2d"` 互斥、保留移入點陣圖內在尺寸與 alpha 通道、`FrameView` 顯示、`HTMLCanvasElement.getContext()` per-`contextId` 驗證與忽略 primitive `options`） | `cargo test -p dom_js --test it canvas::`、`cargo test -p shell --test it canvas::image_bitmap_and_bitmap_renderer_end_to_end`；WPT `imagebitmap-renderingcontext/`（整目錄 14/14）、`2d.canvas.context.extraargs.{create,cache}.html` |
| `ImageBitmap` 與 `bitmaprenderer` | `createImageBitmap()`（`Window`／`WorkerGlobalScope` 2／6 參數重載、6 種來源、共用 `CanvasEncoder` 背景執行緒、EXIF `from-image`/`flipY`/`none`、負 `sw`/`sh` 裁切與越界透明填補、單軸 `div_ceil` 與四階 `image::imageops::FilterType` 縮放＋premultiplied overshoot clamp） | `cargo test -p raster -- image_decode::`、`cargo test -p dom_js --test it canvas::create_image_bitmap_validation_and_queue`、`cargo test -p shell --test it canvas::image_bitmap_and_bitmap_renderer_end_to_end`；WPT `html/canvas/element/manual/imagebitmap/`（9 檔） |
| 序列化與跨行程邊界 | `ImageBitmap` `[Serializable]`／`[Transferable]`（同行程零複製、object identity、storage 拒絕、closed／tainted 丟 `DataCloneError`）與 `OffscreenCanvas` `[Transferable]`（未 transfer／detached 丟 `DataCloneError`、已有 context 丟 `InvalidStateError`、getter 例外優先與 getter 期間修改尺寸／detach 順序） | `cargo test -p dom_js --test it canvas::image_bitmap_and_offscreen_canvas_structured_clone_and_transfer`；WPT `transfer-errors.window.js`（刪除 `.ini`）、`messagechannel.any.js`、`window-postmessage.window.js`、`structured-clone.any.js`、`workers/semantics/structured-clone/{dedicated,shared}.html`、`imagebitmap-replication-exif-orientation.html`、`offscreencanvas.transferrable.html` |
| 序列化與跨行程邊界 | 跨行程 `TransferableMessage`（`RelayBuffer` 64 MiB 上限、單邊 65535、`OffscreenCanvas` `<= 2^53 - 1`、含 placeholder 跨行程降級 `locked_to_agent_cluster` 發 `messageerror` 且保留 `ports`、Browser `check()` 零 panic `BadMessage`、接收端防禦性重驗含孤立 transfer 項目） | `cargo test -p protocol -- transferable_message_check`、`cargo test -p browser -- port_router::tests::post_and_release_done_reject`、`cargo test -p renderer -- port_bridge::tests::to_protocol_`、`cargo test -p dom_js --test it remote_message::cross_process_image_bitmap_`、`cargo test -p shell --test it canvas::transfer_control_to_offscreen_` |
| Placeholder 管線 | `HTMLCanvasElement.transferControlToOffscreen()`（`#[window]` relevant realm、`getContext`/重複呼叫/`width`/`height` IDL 丟 `InvalidStateError`、`setAttribute` 忽略、`cloneNode()` 獨立、獨立雙軸 `offscreen_placeholder_size`、transfer 保留 `dirty`、worker dirty task 尾端與 `self.close()` 前及主執行緒 `after_task`/`begin_main_frame` 自動提交、`FrameView` 繪製與同尺寸重繪／resize 版面同步、taint 傳遞） | `cargo test -p dom_js --test it canvas::transfer_control_to_offscreen_placeholder_lifecycle`、`cargo test -p shell --test it canvas::transfer_control_to_offscreen_worker_and_shared_worker_end_to_end`、`python3 scripts/test.py scenarios offscreen-canvas`；WPT `offscreencanvas.transfercontrol.to.offscreen*.html`、`transferFromImageBitmap-*-transferControlToOffscreen.html` |
| 安全與邊界 | 零新增 `unsafe`、不改 `Cargo.lock`、不擴充 `dom_wasm` WIT、V8 僅限 `bindings`/`dom_js`、LF 換行 | `python3 scripts/sanity.py`（`unsafe`/`deps`/`spans`/`boundary`/`tests`/`numerics`/`docs`）、`cargo test -p dom_wasm --test it wit::the_wit_is_the_tables` |

## 做過的檢查

### 最終總覽（2026-12-08，macOS Apple Silicon）

- **建置、格式與靜態檢查**：
  - `cargo fmt --check`（不帶 `--all`）：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（30s，零警告；將 `Cx::canvas_placeholder_snapshot` 回傳型別改為既有的 `Option<PlaceholderFrame>` 以消除 `clippy::type_complexity`）。
  - `scripts/sanity.py` 全 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：全數通過。
  - LF 檢查：所有新增與修改文字檔皆為 LF（0 個 `\r`）。
- **Workspace 測試**：
  - 第 1 階段：`6566 passed, 0 failed, 1 ignored`（補齊 `crates/dom_wasm/tests/it/wit.rs` 的 `"OffscreenCanvas"`、`"OffscreenCanvasRenderingContext2D"`）。
  - 第 2 階段：`6575 passed, 0 failed, 1 ignored`（`+9` 項測試）。
  - 第 3 階段最終 `caffeinate -i cargo test --workspace --no-fail-fast`（63 個測試 binary，5m54s）：初跑 `6579 passed, 1 failed, 1 ignored`（`ignored` 為 `bench::bench_calls`；`+5` 項新 `#[test]`，合計 **6580 passed**）。
  - **已知低機率不穩定測試（與本 RFC 無關）**：`shell` 的 `web_animations::a_replaced_animation_is_removed` 在整套平行高負載時失敗一次（`finish a remove a removed 45 finish b ...` vs `finish a finish b remove a removed 45 ...`），原因為真實 `Instant::now()` 的 frame 時間剛好等於 `duration: 45` ms 時，依 Web Animations 規範改以 composite order 排序（先前已於 RFC 0109 與 RFC 0124 的 `progress.md` 記錄，該測試未使用任何 canvas 或 serialization）。單獨複跑 `cargo test -p shell --test it web_animations::a_replaced_animation_is_removed` 通過（1.56s）。
- **視窗情境測試**：
  - `python3 scripts/test.py scenarios offscreen-canvas`（`tests/scenarios/offscreen-canvas.txt` + `pages/offscreen-canvas.html`）：**`1 runs, 0 failed`**，並已人工檢視 `initial.png`（160×80 綠底白塊）、`recolored.png`（同尺寸 160×80 紅底，驗證 Viz 顯示像素確實更新）與 `repainted.png`（240×100 藍底黃塊且版面內在尺寸同步撐開）。
  - `python3 scripts/test.py scenarios --window offscreen-canvas`（2026-12-09，真實 winit／Metal Core Animation 視窗，Apple M4，`CADisplayLink` VSync）：**`1 runs, 0 failed`**（3s），`machopo.log` 無警告或錯誤（renderer exit 0），並已檢視 `target/automation-results/offscreen-canvas/` 的 `initial.png`、`recolored.png`、`repainted.png`，三張截圖的像素顏色、同尺寸重繪、resize 版面推移與狀態文字皆正確。
- **WPT（`--processes 4`，`target/debug/machopo`）**：
  - 累計新收錄 **395 份** 100% 通過測試（**0 份新 `.ini`**）：
    - 第 1 階段（254 檔）：`html/canvas/offscreen/{canvas-context,canvas-host,conformance-requirements,drawing-rectangles-to-the-canvas,the-canvas-state,transformations}/` 與 `offscreencanvas.constructor.{html,worker.js}`。
    - 第 2 階段（131 檔）：`html/canvas/offscreen/shadows/`（112）、`imagebitmap-renderingcontext/`（12）、`html/canvas/element/manual/imagebitmap/`（7；排除缺 `reftest-wait` 的非同步 reftest 與 `-webgl.html`）。
    - 第 3 階段（10 檔）：補齊 `imagebitmap-renderingcontext/` 最後 2 檔（整目錄 **14 / 14** 納管）、`html/canvas/offscreen/manual/the-offscreen-canvas/` 6 檔（`offscreencanvas.transfercontrol.to.offscreen{,.w,-crash}.html`、`offscreencanvas.transferrable.html`、`offscreencanvas.transfer.lowlatency.nocrash.html`、`offscreencanvas.transfer.to.imagebitmap.nocrash.html`）、`html/canvas/element/manual/imagebitmap/` 2 檔（`canvas-ImageBitmap-close.html`、`imagebitmap-replication-exif-orientation.html`）。
  - 累計**刪除 66 份**完全轉綠的既有 `.ini`（第 1 階段 4 份 `compositing` reftest；第 2 階段 60 份 `html/canvas/element/`；第 3 階段 `transfer-errors.window.js.ini` 與 `2d.drawImage.detachedcanvas.html.ini`），並修剪 7 份 `.ini`（`workers/semantics/interface-objects/{001.worker,003.any}.js.ini`、`messagechannel.any.js.ini`、`window-postmessage.window.js.ini`、`structured-clone.any.js.ini`、`workers/semantics/structured-clone/{dedicated,shared}.html.ini`；第 3 階段共 53 項 `UNEXPECTED-PASS`、0 regression）。
  - 第 3 階段最終複跑已收錄 `html/webappapis/structured-clone`、`workers/semantics/structured-clone`、`html/infrastructure/safe-passing-of-structured-data`、`html/canvas/offscreen`、`imagebitmap-renderingcontext`、`html/canvas/element`（49s）：**1518 tests / 4517 checks（4516 expected、1 skipped），0 unexpected**。
  - 完整 `html/canvas/offscreen/`（同組 2059 檔基準，0 crash、0 timeout）：第 1 階段 `1649 / 2059 (80.1%)` → 第 2 階段 `1829 / 2059 (88.8%)` → 第 3 階段 **`1851 / 2059 (89.9%)`**（`+22` 份 `.w.html` worker reftest 轉綠：`compositing` 208/220 [+6]、`drawing-images-to-the-canvas` 53/54、`fill-and-stroke-styles` 485/495、`line-styles` 64/66、`path-objects` 378/410 [+1]、`pixel-manipulation` 112/118、`reset` 70/74 [+8]、`shadows` 112/112、`text` 111/244 [+7]、`color-type` 4/8；其餘失敗皆因 `FontFace`、`filter`、`DOMMatrix`、`float16`、experimental `TextMetrics`、SVG `<img>` 或 WebGL）。
  - `html/canvas/element/manual/imagebitmap/` + `offscreen/manual/the-offscreen-canvas/` 其餘未納管檔試跑確認零本 RFC 實作 bug（`offscreencanvas.resize.html` 所有 2D 與非同步 placeholder resize／`getComputedStyle`／detached placeholder `drawImage` subtest 全過，僅 2 項 `webgl` 失敗；`createImageBitmap-{serializable,transfer,in-worker-transfer}.html` 僅受 `HTMLVideoElement` 與 `XMLHttpRequest` 阻擋）。

### 實作過程中發現並調整的事項

- **第 1 階段**：`SequenceManager` 分離獨立的 `replies_ready: Condvar`（`post_reply()` 呼叫 `notify_all()`，`with_extra()` 與 `close()` 同時通知兩個 `Condvar`），避免停在 `sync_wait()` 的 worker 偷走 `ready.notify_one()`；`OffscreenCanvas.getContext()` 採 `OffscreenContextOptions` 忽略 primitive `options`；worker 透過 `WorkerCanvasLayout` 註冊於 `FrameId(0)` 直接複用 `FrameLayout`。
- **第 2 階段**：`ImageBitmapRenderingContext.transferFromImageBitmap(nonNull)` 保留移入 `ImageBitmap` 的內在尺寸與原始 alpha 通道（即使 `{ alpha: false }`）；`<img>` 保留未解碼原始檔案 bytes 讓 EXIF `imageOrientation: "none"` 可直接解碼；`BlobData::shared_bytes()` 以 `Arc::new(...)` 零複製送往背景 `CanvasEncoder`；`HTMLCanvasElement.getContext()` 一併改用 `OffscreenContextOptions`。
- **第 3 階段**：
  - `HTMLCanvasElement.transferControlToOffscreen()` 屬於 instance method，初版標 `#[front]` 未觸發 `prepare_window()`，改標 `#[window]` 並優先取 `this` 文件的 relevant realm（對齊 HTML 規範）。
  - `TransferableMessage` 新增 `offscreen_canvases: Vec<TransferredOffscreenCanvas>`（原草稿構想 inline 寫入 `ValueSerializer` 位元組流），可正確反映序列化期間 getter 對 `width`/`height` 的修改、由 `TransferableMessage::check()` 統一核驗 `<= 2^53 - 1`，且免去自訂 byte 封套。
  - `offscreen_placeholder_size` 獨立保留雙軸 `u32`（不複用 `offscreen_bitmap_size`），避免 `0 × 25` 被歸零為 `0 × 0`。
  - `worker_thread` 於 `if closing.get()` **之前**呼叫 `engine.flush_dirty_placeholders()`，避免畫完立刻 `self.close()` 遺失最後一幀。

### Mutation test 總計：74 / 74 全數抓到（73 caught、1 hung、0 missed）

三份工作用 TOML spec（`mutate-stage1.toml`、`mutate-stage2.toml`、`mutate-stage3.toml`）已於 RFC 收尾時刪除（歷史紀錄可於 git log 查閱），每次執行完畢皆確認 `target/mutate/` 已清空且原檔全數還原。

#### 第 1 階段（25 / 25：24 caught、1 hung，12m40s）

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

#### 第 2 階段（24 / 24：24 caught，7m14s）

初跑抓出 `target_resize_dimensions` 內 `if w == 0` 為等價 mutation（尾端 `is_valid_bitmap_size(dst)` 已擋下，改突變 `is_valid_bitmap_size`），並補上固定 `alpha = 100` 階躍測試列抓出 `resize_rgba8` premultiplied ringing overshoot clamp。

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

#### 第 3 階段（25 / 25：25 caught；主跑 13m46s 抓 23/25，補測 2 項後 `--only` 重跑 1m12s 抓 2/2）

補齊的三個測試盲點：（1）`protocol` 測 `MAX_TRANSFERRED_IMAGE_BITMAP_SIDE + 1` 原傳入 `len = 0` 被 `len != expected` 提前擋下，改給 `(MAX_SIDE + 1) * 4`（256 KiB）雙軸測試；（2）`remote_message.rs` 補上未於 `value` 參照的孤立偽造 `OffscreenCanvas`（`postMessage(null, '*', [c])`），獨立守住 `from_transferable` 的 `offscreen_canvases_within_limit`；（3）`tests/scenarios/offscreen-canvas.txt` 原 `expect-differs` 同時 resize 靠 CSS 邊框位移通過，補上同尺寸 `#recolor` 步驟真正守住 `FrameView::flush_canvas` 渲染的 placeholder 像素。

| Mutation | 檔案 | 結果 | 抓到的測試指令 |
| --- | --- | --- | --- |
| `protocol TransferableMessage size ignores image_bitmaps` | `crates/protocol/src/renderer.rs` | caught (4s) | `cargo test -q -p protocol -- transferable_message_check` |
| `protocol TransferableMessage check ignores bitmap byte length mismatch` | `crates/protocol/src/renderer.rs` | caught (4s) | `cargo test -q -p protocol -- transferable_message_check` |
| `protocol TransferableMessage check ignores bitmap max side` | `crates/protocol/src/renderer.rs` | caught (4s) | `cargo test -q -p protocol -- transferable_message_check` |
| `protocol TransferableMessage check ignores offscreen max dimension` | `crates/protocol/src/renderer.rs` | caught (4s) | `cargo test -q -p protocol -- transferable_message_check` |
| `renderer port_bridge to_protocol skips image_bitmaps_within_limit` | `crates/renderer/src/port_bridge.rs` | caught (10s) | `cargo test -q -p renderer -- port_bridge::tests::to_protocol_` |
| `dom_js serialize allows cloning tainted ImageBitmap` | `crates/dom_js/src/serialize.rs` | caught (65s) | `cargo test -q -p dom_js --test it canvas::image_bitmap_and_offscreen_canvas_structured_clone` |
| `dom_js serialize allows transferring tainted ImageBitmap` | `crates/dom_js/src/serialize.rs` | caught (60s) | `cargo test -q -p dom_js --test it canvas::image_bitmap_and_offscreen_canvas_structured_clone` |
| `dom_js serialize throws DataCloneError instead of InvalidStateError for context-bound OffscreenCanvas` | `crates/dom_js/src/serialize.rs` | caught (61s) | `cargo test -q -p dom_js --test it canvas::image_bitmap_and_offscreen_canvas_structured_clone` |
| `dom_js serialize allows duplicate ImageBitmap in transfer list` | `crates/dom_js/src/serialize.rs` | caught (63s) | `cargo test -q -p dom_js --test it canvas::image_bitmap_and_offscreen_canvas_structured_clone` |
| `dom_js serialize allows duplicate OffscreenCanvas in transfer list` | `crates/dom_js/src/serialize.rs` | caught (63s) | `cargo test -q -p dom_js --test it canvas::image_bitmap_and_offscreen_canvas_structured_clone` |
| `dom_js serialize allows placeholder OffscreenCanvas across processes` | `crates/dom_js/src/serialize.rs` | caught (64s) | `cargo test -q -p dom_js --test it remote_message::cross_process_image_bitmap_` |
| `dom_js serialize skips cross-process ImageBitmap 64 MiB cap` | `crates/dom_js/src/serialize.rs` | caught (25s) | `cargo test -q -p dom_js --test it remote_message::cross_process_image_bitmap_` |
| `dom_js serialize from_transferable skips image_bitmaps_within_limit` | `crates/dom_js/src/serialize.rs` | caught (24s) | `cargo test -q -p dom_js --test it remote_message::cross_process_image_bitmap_` |
| `dom_js serialize from_transferable skips offscreen_canvases_within_limit` | `crates/dom_js/src/serialize.rs` | caught (23s) | `cargo test -q -p dom_js --test it remote_message::cross_process_image_bitmap_` |
| `dom offscreen_placeholder_size zeros non-zero axis when other axis is zero` | `crates/dom/src/canvas.rs` | caught (29s) | `cargo test -q -p dom_js --test it canvas::transfer_control_to_offscreen_placeholder_lifecycle` |
| `dom alloc_offscreen_canvas drops pre-transfer dirty flag` | `crates/dom/src/canvas.rs` | caught (11s) | `cargo test -q -p dom_js --test it canvas::transfer_control_to_offscreen_placeholder_lifecycle` |
| `dom_api set_canvas_width skips placeholder guard` | `crates/dom_api/src/canvas.rs` | caught (14s) | `cargo test -q -p dom_js --test it canvas::transfer_control_to_offscreen_placeholder_lifecycle` |
| `dom_api set_canvas_height skips placeholder guard` | `crates/dom_api/src/canvas.rs` | caught (8s) | `cargo test -q -p dom_js --test it canvas::transfer_control_to_offscreen_placeholder_lifecycle` |
| `dom_api get_context skips placeholder guard` | `crates/dom_api/src/canvas.rs` | caught (8s) | `cargo test -q -p dom_js --test it canvas::transfer_control_to_offscreen_placeholder_lifecycle` |
| `dom_api transfer_control_to_offscreen allows second call` | `crates/dom_api/src/canvas.rs` | caught (8s) | `cargo test -q -p dom_js --test it canvas::transfer_control_to_offscreen_placeholder_lifecycle` |
| `dom_api bitmap_to_export ignores placeholder taint` | `crates/dom_api/src/canvas.rs` | caught (70s) | `cargo test -q -p dom_js --test it canvas::transfer_control_to_offscreen_placeholder_lifecycle` |
| `dom_api transferToImageBitmap skips mark_offscreen_placeholder_dirty` | `crates/dom_api/src/canvas.rs` | caught (70s) | `cargo test -q -p dom_js --test it canvas::transfer_control_to_offscreen_placeholder_lifecycle` |
| `dom apply_placeholder_frames skips set_needs_reattach on resize` | `crates/dom/src/canvas.rs` | caught (23s) | `cargo test -q -p shell --test it canvas::transfer_control_to_offscreen_` |
| `renderer worker_thread flushes placeholders only after closing check` | `crates/renderer/src/worker_thread.rs` | caught (47s) | `cargo test -q -p shell --test it canvas::transfer_control_to_offscreen_` |
| `renderer frame_view flush_canvas skips placeholder snapshot` | `crates/renderer/src/frame_view.rs` | caught (24s) | `python3 scripts/test.py scenarios offscreen-canvas` |

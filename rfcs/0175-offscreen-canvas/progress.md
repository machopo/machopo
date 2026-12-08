# RFC 0175 的進度：`OffscreenCanvas`、`OffscreenCanvasRenderingContext2D` 與 `ImageBitmap`

開始日期：2026-12-08

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`OffscreenCanvas`、`OffscreenCanvasRenderingContext2D`（`Window` + `Worker`）與 `convertToBlob()` | 已完成 | 2026-12-08 |
| 第 2 階段：`ImageBitmap`、`transferToImageBitmap()`、`createImageBitmap()`（與 `ImageBitmapRenderingContext`） | 待開始 | — |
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

# RFC 0230 的進度：現代圖片格式與動圖播放

開始日期：2026-12-18
完成日期：2026-12-18（Windows 11）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：WebP 解碼、Canvas 無損 WebP 匯出與全路徑格式協商對齊 | 完成 | 2026-12-18 |
| 第 2 階段：純 Rust AVIF 解碼與 AVIF 格式協商啟用 | 完成 | 2026-12-18 |
| 第 3 階段：`VelloCache` 有界 LRU 預算與多影格動圖解碼底座 | 完成 | 2026-12-18 |
| 第 4 階段：Renderer 動圖排程、可見性／離屏節流、`canvas.drawImage` 整合與收尾 | 完成 | 2026-12-18 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 格式解碼與編碼 | WebP（VP8 有損／VP8L 無損／alpha／EXIF 方向／`MAX_PIXELS` 上限）、純 Rust AVIF（`heifer 1.7.0` 標頭量測與 8/10/12-bit／alpha／`grid`／`irot`／`imir`／非 AV1 拒絕）與無損 VP8L WebP 編碼（16,383 px 上限） | `cargo test -p raster` |
| 格式協商單一來源 | `crates/site` `image_mime`、CSS `image-set(type())`、HTTP `Accept`（`Image` 與 `Document`/`Iframe`）與 `file:` 副檔名查表 | `cargo test -p site -p computed_style -p net` |
| Canvas 匯出與 `<picture>` | Canvas `toDataURL("image/webp")`、`toBlob("image/webp")`、`OffscreenCanvas.convertToBlob("image/webp")`、`<picture><source type>`（AVIF／WebP／BMP／ICO）與 `createImageBitmap`（WebP／AVIF） | `cargo test -p canvas`; `cargo test -p browser --test it canvas_export`; `cargo test -p browser --test it srcset_and_picture`; `cargo test -p shell --test it images::webp_and_avif_picture_accept_and_canvas_roundtrip` |
| 多影格解碼與 LRU 快取 | `gfx::ImageData` `frame_index`／`with_frame_index`／`(id, frame_index)` 相等性、GIF／WebP／APNG／AVIF（`.avis`）純標頭掃描與 `Send` 順序合成解碼器（含 `GifAnimDecoder` `LzwError` 單格退路與 `normalize_avis_indefinite_tkhd`），及 `VelloCache` 128 MiB 有界 LRU（含 mipmap 位元組記帳、防單張自逐、鎖外解碼／逐出） | `cargo test -p gfx`; `cargo test -p raster --lib animation::tests`; `cargo test -p raster --lib playback_tests` |
| Renderer 動圖排程與節流 | `AnimatedImageController` 有限／無限循環、延遲補追（上限 1 圈）、隱藏／恢復平滑接續、同 `LocalRoot` 共享時間軸零 layout／零 pre-paint 失效、視口與 `overflow` 捲動容器裁切節流，及多實例 debug 增量繪製交叉核對 | `cargo test -p renderer --lib animated_images::tests`; `cargo test -p renderer --lib frame_view::tests::animated_` |
| 端對端動圖、Canvas 目前影格與情境 | 螢幕真實渲染 GIF／WebP／APNG／CSS `background-image` 推進、`canvas.drawImage`／`createPattern`／`createImageBitmap` 捕獲目前影格、視口外節流、背景分頁暫停／前景恢復、無 DOM 變更純空閒頁面重繪，及 `about:demo` 展示與情境 | `cargo test -p shell --test it images::animated_`; `python3 scripts/test.py scenarios animated-images demo-script` |
| WPT 覆蓋 | `apng/animated-png-timeout.html`、`apng/supported-in-source-type.html`、`avif/animated-avif-timeout.html`、`avif/lsel-layer-id-ffff.html`、`gif/reset-no-gce-1.html`、`css/css-images/image-set/`、`html/semantics/embedded-content/the-img-element/`、`fetch/metadata/`、`html/canvas/element/canvas-host/` 與 `html/canvas/element/drawing-images-to-the-canvas/` | `python3 scripts/test.py wpt apng/animated-png-timeout.html apng/supported-in-source-type.html avif/animated-avif-timeout.html avif/lsel-layer-id-ffff.html gif/reset-no-gce-1.html html/canvas/element/drawing-images-to-the-canvas/` |

## 做過的檢查

全部四階段皆於 **Windows 11（2026-12-18）** 在 `rust-toolchain.toml` 釘定之 toolchain 上實作與驗證，涵蓋 **65 項突變測試（65/65 全數抓到）**、相關 WPT、情境測試與最終全工作區驗證（暫存之四份 `mutants-stage*.toml` 已依文件規範於收錄結果後刪除）：

- **第 1 階段（WebP、Canvas 無損 WebP 匯出與格式協商單一來源）**：
  - 啟用 `image 0.25.10` `"webp"` feature（`image-webp v0.2.4`）、新增 `raster::encode_webp`（無損 VP8L、16,383 px 上限）、新增 `crates/site/src/image_mime.rs` 接通 `dom_api`／`computed_style`／`net`、擴充 `canvas::export::ImageEncoding::Webp` 與 `dom::CanvasBlobCallback` 1-byte `encoding_kind`。
  - **Mutation test**：16/16 全數抓到（`encode_webp` 上限／alpha／反預乘、`canvas::export`、`CanvasBlobCallback`、`canvas_encoder`、`site::image_mime`、`<picture>`、`image-set(type())`、`net` `Accept`／`for_extension`）。
  - **WPT**：`css/css-images/image-set/` ＋ `html/semantics/embedded-content/the-img-element/`（2,202 checks）使既有失敗項 `update-the-source-set.html`（`<source type="image/x-icon">`）全面轉綠並移除對應 `.ini`；`fetch/metadata/generated/element-{img,picture}.sub.html` 與 `html/canvas/element/canvas-host/` 300 checks（0 unexpected）；納管 `apng/supported-in-source-type.html`（2 checks，0 unexpected）。
- **第 2 階段（純 Rust AVIF 解碼與協商啟用）**：
  - 實測排除強制 `nasm` 的 `avif-decode 3.0.0` 與拒絕 `grid` 的 `avif-parse 2.1.0`，改引入 `heifer 1.7.0`（`default-features = false, features = ["avif"]`、`MIT OR Apache-2.0`、`#![forbid(unsafe_code)]`、零 build script），實作 ISOBMFF `ftyp` 嗅探、`is_av1_backed`、純標頭 `avif_size` 與 `decode_avif_rgba8`，同步於 `site`／`net` 啟用 `image/avif` 並更新 `srcset_and_picture` 測試對齊 Chrome。
  - **Mutation test**：14/14 全數抓到（`is_avif_ftyp`、`checked_avif_size` `MAX_PIXELS`、`is_av1_backed`、`image_size`/`decode_rgba8` 分派、`unpremultiply`、`site`/`net` AVIF 協商）。
  - **WPT**：納管 `avif/lsel-layer-id-ffff.html`（首次即 0 像素誤差 PASS）；回歸 `avif/`、`apng/`、`image-set/`、`the-img-element/` 與 `fetch/metadata/` 186 支測試（1,581 項檢查）零回歸（32 併行下 `sizes/` 4 支逾時，單獨重跑 `sizes/` 14 支／809 checks 全過）。
- **第 3 階段（`VelloCache` 128 MiB 有界 LRU 與四格式動圖解碼底座）**：
  - 擴充 `gfx::ImageData::frame_index` 與 `(id, frame_index)` 相等性，提升既有 `gif 0.14.2`／`image-webp 0.2.4` 為 `raster` 直接依賴，新增 `crates/raster/src/animation.rs`（純標頭掃描、Chromium 延遲夾限、GIF／WebP／APNG／AVIF `.avis` `Send` 順序解碼器、`WeakCursor`、`normalize_avis_indefinite_tkhd`），升級 `VelloCache` 為 128 MiB 有界 LRU（mipmap 記帳、`AtomicU64` `last_used`、單張防自逐、上限 16 組 per-image 鎖定解碼器、所有解碼／mipmap／逐出釋放於鎖外執行）。
  - **Mutation test**：首輪抓到測試 `Previous` disposal 影格繪製透明像素未能測出還原而漏抓 1 項，補強該影格繪製不透明藍並錯開下格座標後重跑 **17/17 全數抓到**。
- **第 4 階段（Renderer 動圖排程、可見性／離屏／裁切節流、Canvas 整合與收尾）**：
  - 實作 `crates/renderer/src/animated_images.rs`（`AnimatedImageController`、`item_intersects_viewport` 幾何視口＋祖先 `clip_chain` 交集，同時保留 `cull_rect` 全部 client 供 debug 增量核對）、`InternalTask::AnimatedImage`、`paint::BackgroundImages::image_frame`、`PaintController::invalidate_all`、`dom::ImageCache::animated_frames` 與 `canvas_encoder::build_image_bitmap` 多影格解碼；於 `resources/demo.html` 補齊內嵌 `data:` 現代圖片與動圖示範區塊（避免套用 `.button` 維持既有 `demo-script` TreeWalker 計數）並新增 `tests/scenarios/animated-images.txt`。
  - **WPT 實測抓到的 bug**：納管 `gif/reset-no-gce-1.html` 時發現 `gif 0.14.2` 會在前格結尾殘餘 LZW 位元組上於下一格 `next_frame_info()` 回傳 `LzwError(InvalidCode)`，於 `GifAnimDecoder::read_frame_with_fallback` 補上單格切片解碼退路後，3 支動圖 WPT（`apng/animated-png-timeout.html`、`avif/animated-avif-timeout.html`、`gif/reset-no-gce-1.html`）皆 0 像素誤差 PASS；另補跑 `apng/`＋`avif/`＋`gif/`＋`html/canvas/element/drawing-images-to-the-canvas/` 共 **42 支測試／80 項檢查，0 unexpected**。
  - **Mutation test**：首輪 16/18 抓到並揭露 2 處測試盲點——（1）捲動容器測試的圖片 `y=300` 本身已超出 `200×100` 視口而未真正驗到祖先 `clip_chain`，調整至容器內 `y=50..70`（視口內、容器 `40px` 裁切外）後抓到；（2）原螢幕測試移除 `reftest-wait` 本身會觸發 `request_main_frame()` 掩蓋純動圖重畫路徑，新增無 `<script>` 的空閒頁面測試 `images::animated_image_repaints_idle_page_without_dom_mutations` 搭配 `Machopo.captureWindow({ now: true })` 後抓到，最終 **18/18 全數抓到**。
  - **情境測試**：`python3 scripts/test.py scenarios animated-images demo-script` 全數通過。
- **最終全量驗證（2026-12-18，Windows 11）**：
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、全部 8 項 `scripts/sanity.py`（`unsafe`/`deps`/`spans`/`boundary`/`tests`/`numerics`/`docs`/`tla`）與 `scripts/protocol_overview.py --check` 皆零警告通過；所有改動文字檔均為純 LF。
  - `cargo test --workspace -- --test-threads=4` 全部 **71 suites / 8,139 passed / 0 failed / 3 ignored**（含所有 doctests）。

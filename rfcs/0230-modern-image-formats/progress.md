# RFC 0230 的進度：現代圖片格式與動圖播放

開始日期：2026-12-18

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：WebP 解碼、Canvas 無損 WebP 匯出與全路徑格式協商對齊 | 完成 | 2026-12-18 |
| 第 2 階段：純 Rust AVIF 解碼與 AVIF 格式協商啟用 | 待開始 | |
| 第 3 階段：`VelloCache` 有界 LRU 預算與多影格動圖解碼底座 | 待開始 | |
| 第 4 階段：Renderer 動圖排程、可見性／離屏節流、`canvas.drawImage` 整合與收尾 | 待開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| WebP 解碼（VP8 有損／VP8L 無損／alpha／EXIF 方向／`MAX_PIXELS` 上限）與無損 VP8L 編碼（16,383 px 上限） | `cargo test -p raster` |
| `crates/site` 圖片 MIME 單一來源、CSS `image-set(type())`、HTTP `Accept` 與 `file:` 副檔名查表 | `cargo test -p site -p computed_style -p net` |
| Canvas `toDataURL("image/webp")`、`toBlob("image/webp")`、`OffscreenCanvas.convertToBlob("image/webp")`、`<picture><source type>` 與 `createImageBitmap(webpBlob)` 端對端驗證 | `cargo test -p canvas`; `cargo test -p browser --test it canvas_export`; `cargo test -p shell --test it images::webp_picture_accept_and_canvas_roundtrip` |
| WPT `image-set/`、`the-img-element/`（移除已全過之 `update-the-source-set.html.ini`）、`apng/supported-in-source-type.html`、`fetch/metadata/` 與 `canvas-host/` | `python3 scripts/test.py wpt css/css-images/image-set/ html/semantics/embedded-content/the-img-element/ apng/supported-in-source-type.html fetch/metadata/generated/element-img.sub.html fetch/metadata/generated/element-picture.sub.html html/canvas/element/canvas-host/` |

## 做過的檢查

### 第 1 階段（2026-12-18，Windows 11）

- **實作範圍**：於根 `Cargo.toml` 啟用 `image 0.25.10` 的 `webp` feature（引入純 safe Rust、`MIT OR Apache-2.0` 的 `image-webp v0.2.4` 與 `quick-error v2.0.1`）；新增 `raster::encode_webp`（無損 VP8L，單邊上限 16,383 px）與 WebP 單元測試（VP8L alpha／VP8 有損／EXIF 旋轉 90°／60,000×60,000 VP8X `MAX_PIXELS` 防護）；於 `crates/site` 新增 `image_mime` 單一來源並接通 `dom_api`（`<picture><source type>`）、`computed_style`（`image-set(type())`）與 `net`（`for_extension`），更新 `net::url_loader::accept_for` 的 `Image` 與 `Document`/`Iframe` `Accept` 標頭；擴充 `canvas::export::ImageEncoding::Webp`、`dom::CanvasBlobCallback`（以 1-byte `encoding_kind: u8` 取代 `jpeg: bool`，零 GC 欄位變動）與 `renderer::canvas_encoder::encode_bitmap`；更新 `docs/limitations.md`、`docs/architecture.md` 與 `crates/site/README.md`。
- **Mutation test**（`python3 scripts/test.py mutate rfcs/0230-modern-image-formats/mutants-stage1.toml`）：16 項突變 **16/16 全數抓到**（涵蓋 `raster::encode_webp` 上限／alpha／unpremultiply、`canvas::export` MIME 與編碼分派、`dom::CanvasBlobCallback` `encoding_kind`/`encoding_mime`、`renderer::canvas_encoder` WebP 派送、`site::image_mime` WebP/BMP/SVG 查詢、`dom_api` `<picture><source type>`、`computed_style` `image-set(type())`、`net` `Image`/`Document` `Accept` 與 `for_extension` 委派）。
- **WPT**：
  - `css/css-images/image-set/` ＋ `html/semantics/embedded-content/the-img-element/`：2,202 checks，原有失敗項 `update-the-source-set.html` 之 `<source type="image/x-icon">` 轉為通過，已刪除 `tests/wpt/metadata/html/semantics/embedded-content/the-img-element/update-the-source-set.html.ini`。
  - `update-the-source-set.html`、`fetch/metadata/generated/element-{img,picture}.sub.html`、`html/canvas/element/canvas-host/`：300 checks（245 subtests / 55 tests），0 unexpected。
  - 納管 `apng/supported-in-source-type.html` 至 `tests/wpt/include.txt`：2 checks（1 subtest / 1 test），0 unexpected。
- **全量檢查與工作區測試**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、全部 8 項 `scripts/sanity.py`（`unsafe`/`deps`/`spans`/`boundary`/`tests`/`numerics`/`docs`/`tla`）與 `scripts/protocol_overview.py --check` 皆通過；`cargo test --workspace -- --test-threads=8` 全部 **71 suites / 8,113 passed / 0 failed / 3 ignored**（首輪預設高平行負載下 `shell` 有 3 支負載敏感既有測試偶發計數／逾時偏差，單獨與 8 執行緒全量皆穩定通過）。

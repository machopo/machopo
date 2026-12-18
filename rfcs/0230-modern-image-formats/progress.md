# RFC 0230 的進度：現代圖片格式與動圖播放

開始日期：2026-12-18

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：WebP 解碼、Canvas 無損 WebP 匯出與全路徑格式協商對齊 | 完成 | 2026-12-18 |
| 第 2 階段：純 Rust AVIF 解碼與 AVIF 格式協商啟用 | 完成 | 2026-12-18 |
| 第 3 階段：`VelloCache` 有界 LRU 預算與多影格動圖解碼底座 | 完成 | 2026-12-18 |
| 第 4 階段：Renderer 動圖排程、可見性／離屏節流、`canvas.drawImage` 整合與收尾 | 待開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| WebP 解碼（VP8 有損／VP8L 無損／alpha／EXIF 方向／`MAX_PIXELS` 上限）與無損 VP8L 編碼（16,383 px 上限） | `cargo test -p raster` |
| `crates/site` 圖片 MIME 單一來源、CSS `image-set(type())`、HTTP `Accept` 與 `file:` 副檔名查表 | `cargo test -p site -p computed_style -p net` |
| Canvas `toDataURL("image/webp")`、`toBlob("image/webp")`、`OffscreenCanvas.convertToBlob("image/webp")`、`<picture><source type>` 與 `createImageBitmap`（WebP／AVIF）端對端驗證 | `cargo test -p canvas`; `cargo test -p browser --test it canvas_export`; `cargo test -p browser --test it srcset_and_picture`; `cargo test -p shell --test it images::webp_and_avif_picture_accept_and_canvas_roundtrip` |
| 純 Rust AVIF 標頭量測與像素解碼（alpha、`irot`/`imir`、`mif1` 相容 brand、非 AVIF／非 AV1 拒絕、`MAX_PIXELS` 上限與 Vello playback） | `cargo test -p raster` |
| WPT `avif/lsel-layer-id-ffff.html`、`image-set/`、`the-img-element/`（移除已全過之 `update-the-source-set.html.ini`）、`apng/supported-in-source-type.html`、`fetch/metadata/` 與 `canvas-host/` | `python3 scripts/test.py wpt avif/lsel-layer-id-ffff.html apng/supported-in-source-type.html css/css-images/image-set/ html/semantics/embedded-content/the-img-element/ fetch/metadata/generated/element-img.sub.html fetch/metadata/generated/element-picture.sub.html html/canvas/element/canvas-host/` |
| `gfx::ImageData` 多影格 `frame_index`、`with_frame_index` 與 `(id, frame_index)` 相等性 | `cargo test -p gfx` |
| GIF／WebP／APNG／AVIF（`.avis`）純標頭動圖元資料掃描、延遲夾限、循環次數、影格合成（disposal／blend／跳過 APNG 靜態 `IDAT` 縮圖）與 `Send` 順序解碼器 | `cargo test -p raster --lib animation::tests` |
| `VelloCache` 預設 128 MiB 有界 LRU（含 mipmap 位元組記帳、LRU 淘汰順序、單張超預算防自逐、動圖迴圈重開與卸載清除 `AnimState`） | `cargo test -p raster --lib playback_tests` |

## 做過的檢查

### 第 1 階段（2026-12-18，Windows 11）

- **實作範圍**：於根 `Cargo.toml` 啟用 `image 0.25.10` 的 `webp` feature（引入純 safe Rust、`MIT OR Apache-2.0` 的 `image-webp v0.2.4` 與 `quick-error v2.0.1`）；新增 `raster::encode_webp`（無損 VP8L，單邊上限 16,383 px）與 WebP 單元測試（VP8L alpha／VP8 有損／EXIF 旋轉 90°／60,000×60,000 VP8X `MAX_PIXELS` 防護）；於 `crates/site` 新增 `image_mime` 單一來源並接通 `dom_api`（`<picture><source type>`）、`computed_style`（`image-set(type())`）與 `net`（`for_extension`），更新 `net::url_loader::accept_for` 的 `Image` 與 `Document`/`Iframe` `Accept` 標頭；擴充 `canvas::export::ImageEncoding::Webp`、`dom::CanvasBlobCallback`（以 1-byte `encoding_kind: u8` 取代 `jpeg: bool`，零 GC 欄位變動）與 `renderer::canvas_encoder::encode_bitmap`；更新 `docs/limitations.md`、`docs/architecture.md` 與 `crates/site/README.md`。
- **Mutation test**（`python3 scripts/test.py mutate rfcs/0230-modern-image-formats/mutants-stage1.toml`）：16 項突變 **16/16 全數抓到**（涵蓋 `raster::encode_webp` 上限／alpha／unpremultiply、`canvas::export` MIME 與編碼分派、`dom::CanvasBlobCallback` `encoding_kind`/`encoding_mime`、`renderer::canvas_encoder` WebP 派送、`site::image_mime` WebP/BMP/SVG 查詢、`dom_api` `<picture><source type>`、`computed_style` `image-set(type())`、`net` `Image`/`Document` `Accept` 與 `for_extension` 委派）。
- **WPT**：
  - `css/css-images/image-set/` ＋ `html/semantics/embedded-content/the-img-element/`：2,202 checks，原有失敗項 `update-the-source-set.html` 之 `<source type="image/x-icon">` 轉為通過，已刪除 `tests/wpt/metadata/html/semantics/embedded-content/the-img-element/update-the-source-set.html.ini`。
  - `update-the-source-set.html`、`fetch/metadata/generated/element-{img,picture}.sub.html`、`html/canvas/element/canvas-host/`：300 checks（245 subtests / 55 tests），0 unexpected。
  - 納管 `apng/supported-in-source-type.html` 至 `tests/wpt/include.txt`：2 checks（1 subtest / 1 test），0 unexpected。
- **全量檢查與工作區測試**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、全部 8 項 `scripts/sanity.py`（`unsafe`/`deps`/`spans`/`boundary`/`tests`/`numerics`/`docs`/`tla`）與 `scripts/protocol_overview.py --check` 皆通過；`cargo test --workspace -- --test-threads=8` 全部 **71 suites / 8,113 passed / 0 failed / 3 ignored**（首輪預設高平行負載下 `shell` 有 3 支負載敏感既有測試偶發計數／逾時偏差，單獨與 8 執行緒全量皆穩定通過）。

### 第 2 階段（2026-12-18，Windows 11）

- **實作範圍**：實測評估後於根 `Cargo.toml` 與 `crates/raster/Cargo.toml` 引入 `heifer 1.7.0`（`default-features = false, features = ["avif"]`，僅新增 `heifer`、`heifer-av1-dec`、`heifer-isobmff` 3 個 `MIT OR Apache-2.0`、`#![forbid(unsafe_code)]`、零 build script 與零外部 C／`nasm` 依賴套件）；於 `crates/raster/src/image_decode.rs` 實作 ISOBMFF `ftyp` 嗅探（支援 `avif`/`avis` major 與 compatible brands 及 64-bit `largesize`）、`is_av1_backed`（拒絕冒用 `avif` brand 的 `hvc1`/`unci`）、header-only `avif_size`（套用 `clap`/`irot`/`imir` 變換並守 `MAX_PIXELS`）、`decode_avif_rgba8`（單執行緒 sRGB 轉換、支援 `.avis` 第一影格與 `prem` 反預乘至直通 RGBA8）；新增 318 B 無損 `tests/reftests/images/resources/green-40x30.avif` 測試圖與單元／Vello playback 測試；於 `crates/site/src/image_mime.rs` 加入 `"image/avif"` 與副檔名 `"avif"`，於 `crates/net/src/url_loader.rs` 的 `Image` 與 `Document`/`Iframe` `Accept` 前置 `image/avif,`，更新 `crates/browser/tests/it/navigation.rs`（`srcset_and_picture` 與 `srcset_and_picture_at_2x` 的 `c7` 全面對齊 Chrome 選用 `type="image/avif"`）、`crates/shell/tests/it/images.rs` 端對端 AVIF／WebP 測試，以及 `docs/limitations.md`、`docs/architecture.md`、`crates/site/README.md`。
- **Mutation test**（`python3 scripts/test.py mutate rfcs/0230-modern-image-formats/mutants-stage2.toml`）：14 項突變 **14/14 全數抓到**（涵蓋 `is_avif_ftyp` compatible brand／`avis`／`payload.len() < 8`／非 AVIF 拒絕、`checked_avif_size` `MAX_PIXELS` 防護、`is_av1_backed` 非 AV1 拒絕、`image_size`/`decode_rgba8` AVIF 分派、`unpremultiply` 透明歸零與通道除法、`site::image_mime` AVIF MIME 與副檔名、`net` `Image`/`Document` `Accept`）。
- **WPT**：
  - 納管靜態 AVIF reftest `avif/lsel-layer-id-ffff.html` 至 `tests/wpt/include.txt`：首次即像素精準 PASS（1/1，0 unexpected）。
  - `avif/lsel-layer-id-ffff.html` ＋ `apng/supported-in-source-type.html` ＋ `css/css-images/image-set/` ＋ `html/semantics/embedded-content/the-img-element/` ＋ `fetch/metadata/generated/element-{img,picture}.sub.html`：186 支測試（1,581 項檢查）零回歸（32 併行下 4 支 `sizes/parse-a-sizes-attribute-*.html` 逾時，重跑 `sizes/` 14 支／809 checks 全數通過、0 unexpected）。
- **全量檢查與工作區測試**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、全部 8 項 `scripts/sanity.py`（708 份文件）與 `scripts/protocol_overview.py --check` 皆通過；工作區測試全部通過（`cargo test --workspace -- --test-threads=8` 前 69 個 suite 共 8,094 passed / 0 failed / 3 ignored，`viz_platform` 22 項全過後行程卸載偶發 Windows DLL 結束碼 `0xc0000409`，單獨重跑 `viz_platform` 22 passed ＋ `webcrypto` 12 passed 皆以結束碼 0 通過，另補跑 `--doc` 驗證無遺漏）。

### 第 3 階段（2026-12-18，Windows 11）

- **實作範圍**：
  - 於 `crates/gfx/src/lib.rs` 為 `ImageData` 新增 `frame_index: u32` 與零複製 `with_frame_index(u32)`，`PartialEq` 改比對 `(self.id, self.frame_index)`。
  - 於根 `Cargo.toml` 與 `crates/raster/Cargo.toml` 提升既有 `Cargo.lock` 內的 `gif 0.14.2` 與 `image-webp 0.2.4` 為 `raster` 直接依賴（零新增 crate，避免 `image::Frames<'a>` 不滿足 `+ Send` 且補齊索引色／16-bit APNG 解碼）。
  - 新增 `crates/raster/src/animation.rs`：實作純標頭動圖掃描 `image_animation_info`（`RepetitionCount`、`AnimationInfo`、上限 `65_536` 格與 `MAX_PIXELS`，GIF／WebP／APNG `< 11 ms` 夾為 `100 ms`，AVIF `.avis` 保底 `16 ms` 且相容 ffmpeg `tkhd` v1 `INT64_MAX` 無限循環修補 `normalize_avis_indefinite_tkhd`）、`decode_frame_rgba8`，以及基於弱參照 `WeakCursor`（避免與 `ImageData` 循環參照）之 `Send` 順序解碼器 `AnimState`（GIF89a `Keep`/`Background`/`Previous`、APNG `None`/`Background`/`Previous`＋直通整數 Porter-Duff `BlendOp::Over`＋跳過非動圖預設 `IDAT` 縮圖、WebP `image-webp` 與 AVIF `heifer::SequenceReader`）；新增 1,043 B 無損 2 格測試檔 `tests/reftests/images/resources/anim-red-blue-4x2.avif`。
  - 於 `crates/raster/src/vello_backend.rs` 將 `VelloCache` 升級為 `(image_id, frame_index)` 鍵之預設 128 MiB 有界 LRU（含 mipmap 位元組記帳、`AtomicU64` `last_used`、單張超預算不自逐、最多 16 組 per-image `Arc<Mutex<AnimState>>`、所有解碼／mipmap／逐出 `Arc` 釋放皆於 `Mutex<Tables>` 鎖外執行），並於 `crates/raster/src/playback_tests.rs` 補齊四格式動圖渲染、LRU 淘汰與迴圈重開測試；同步更新 `docs/limitations.md` 與 `docs/architecture.md`。
- **Mutation test**（`python3 scripts/test.py mutate rfcs/0230-modern-image-formats/mutants-stage3.toml`）：首輪抓到 `gif_metadata_delay_clamping_repetition_and_disposal_modes` 測試的 `Previous` 測試影格繪製透明像素未能實際變動畫布而漏抓 `GifAnimDecoder skips Previous disposal restore`；補強該影格改繪實色並改寫下一格座標後重跑，17 項突變 **17/17 全數抓到**（涵蓋 `ImageData::eq`、傳統與 AVIF 延遲夾限、GIF／WebP 循環數、APNG `delay_den == 0`、`normalize_avis_indefinite_tkhd`、APNG 跳縮圖與 `BlendOp::Over`、GIF `Background`/`Previous` disposal、`AnimState` 迴圈重開，以及 `VelloCache` LRU 淘汰／MRU 反轉／防自逐／mipmap 記帳／死亡 `AnimState` 清理）。
- **全量檢查與工作區測試**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、全部 8 項 `scripts/sanity.py`（708 份文件）與 `scripts/protocol_overview.py --check` 皆通過；`cargo test --workspace -- --test-threads=4` 全部 **71 suites / 8,126 passed / 0 failed / 3 ignored**（含所有 doctests，首輪 `--test-threads=8` 下 `browser` 的 `dom_storage::a_tabs_session_storage_is_its_own` 偶發逾時，於 `--test-threads=4` 全量一次通過）。

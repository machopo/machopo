# RFC 0230：現代圖片格式與動圖播放（WebP、AVIF、Canvas WebP 匯出與 GIF／WebP／APNG 動畫）

- 開始日期：2026-12-18
- 狀態：🚧 已排程：2026-12-18（進度見 [`progress.md`](progress.md)）
- 細節：無

## 摘要

本 RFC 補齊 machopo 的現代圖片格式與動圖能力，涵蓋 WebP 解碼、Canvas 無損 WebP 匯出、純 Rust 寬鬆授權 AVIF 解碼、全路徑格式協商對齊（HTTP `Accept`、`<picture><source type>`、CSS `image-set(type())` 與 `file:` MIME）、`VelloCache` 有界解碼像素快取，以及 Animated GIF／WebP／APNG（與評估中的 Animated AVIF）動圖播放與可見性／離屏節流。全案維持純 safe Rust（machopo 自身零新增 `unsafe`）、零外部 C 函式庫或 `nasm` 系統依賴、相容 `MIT OR Apache-2.0` 授權與三平台 renderer sandbox、零新增跨行程 IPC 訊息，且 `dom_wasm` WIT 零擴張。

2026-12-18 確認採用 **`1A`、`2B`、`3A`、`4A`**（分 4 個階段推進）：

1. **格式與後端（`1A`）**：納入 WebP 與 AVIF，皆採純 Rust 寬鬆授權、零外部 C 函式庫路線；WebP 開啟既有 `image 0.25.10` 的 `webp` feature（`image-webp`，`MIT OR Apache-2.0`、`#![forbid(unsafe_code)]`），AVIF 採純 Rust 寬鬆授權組合（如 `avif-parse`／`mp4parse`［MPL-2.0］＋ `rav1d`［BSD-2-Clause，關閉 `asm` 免裝 `nasm`］或 `avif-decode`［BSD-3-Clause］，排除 AGPL-3.0 的 `zenwebp`／`zenavif`／`rav1d-safe` 與 C `libdav1d`）。
2. **動圖播放（`2B`）**：一併實作 Animated GIF、Animated WebP 與 APNG 多影格解碼、合成、排程與可見性／離屏節流，並補上 `VelloCache` 解碼後像素的有界 LRU 記憶體上限。
3. **Canvas `image/webp` 匯出（`3A`）**：打通 `toDataURL("image/webp")`、`toBlob("image/webp")` 與 `OffscreenCanvas.convertToBlob({ type: "image/webp" })`，複用 `image-webp` 無損 VP8L 編碼（零額外依賴；忽略 `quality` 的有損壓縮記於 `docs/limitations.md`）。
4. **格式協商統一對齊（`4A`）**：將 `<picture><source type>`、CSS `image-set(type())`、HTTP `Accept`（`Image` 與 `Document`/`Iframe`）與 `file:` 副檔名 MIME 統一對齊實際可解碼格式，同時補齊既有已可解碼卻漏列的 `image/bmp`、`image/x-icon`、`image/vnd.microsoft.icon` 與 `image/apng`。

## 動機

現況（2026-12-18，`main`）：

- **欠缺現代網頁最主流的 WebP 與 AVIF**：[Cargo.toml](../../Cargo.toml) 的 `image = "0.25.10"` 僅啟用 `png`、`jpeg`、`gif`、`bmp`、`ico`。實網（如 Wikipedia、GitHub、新聞站與各大 CDN）普遍透過 `<picture>`、CSS `image-set()` 或依 `Accept` 標頭優先下發 WebP／AVIF，或直接將 `<img src="...webp">` 作為唯一來源，目前 machopo 直接解碼失敗破圖，或退回較大檔案。
- **Canvas WebP 匯出退回 PNG**：`crates/canvas/src/export.rs` 僅辨識 `image/png` 與 `image/jpeg`，對 `image/webp` 退回 PNG，導致透過 `canvas.toDataURL("image/webp").startsWith("data:image/webp")` 進行特性偵測的前端程式誤判 machopo 不支援 WebP。
- **格式協商散落且與解碼能力不一致**：`crates/dom_api/src/image.rs`（`SUPPORTED_TYPES`）、`crates/computed_style/src/lib.rs`（`SUPPORTED_IMAGE_TYPES`）、`crates/net/src/url_loader.rs`（`accept_for`）與 `crates/net/src/mime.rs`（`for_extension`）各自維護清單，甚至已可解碼的 `image/bmp`、`image/x-icon` 與 `image/apng` 也未完整對齊。
- **動圖停在第一格且解碼快取無上限**：`crates/raster/src/image_decode.rs` 對 GIF／APNG 只解第一格、無任何動圖推進與排程；`crates/raster/src/vello_backend.rs` 的 `VelloCache` 只在有新圖進入時清除無人持有的弱參照，解碼後的像素無總量上限（`docs/limitations.md` 的「圖片」），一但引入多影格動圖將帶來記憶體無界增長風險。

### 目標

1. 支援 WebP（有損 VP8、無損 VP8L、alpha、EXIF 方向）與 AVIF（純 Rust 寬鬆授權、8/10/12-bit、alpha、標頭尺寸量測與方向／拼磚處理），套用於 `<img>`、`<picture>`、CSS `background-image`、`image-set()`、`createImageBitmap()` 與 `<canvas>.drawImage()`。
2. 支援 `HTMLCanvasElement.toDataURL("image/webp")`、`toBlob("image/webp")` 與 `OffscreenCanvas.convertToBlob({ type: "image/webp" })`（無損 VP8L，含 alpha 與 WebP 尺寸邊界檢查）。
3. 統一 `crates/site` 圖片 MIME 單一來源表，讓 `<picture><source type>`、`image-set(type())`、HTTP `Accept`（`Image` 與 `Document`/`Iframe`）與 `file:` MIME 與實際可解碼格式完全一致。
4. 在 `VelloCache` 導入有界 LRU 解碼記憶體預算，並實作 Animated GIF、Animated WebP 與 APNG 多影格合成、事件迴圈排程、分頁隱藏／捲出視口節流與 `<canvas>.drawImage()` 目前影格繪製。
5. 全程維持 machopo 自身零新增 `unsafe`、零外部 C 函式庫或 `nasm` 依賴、授權相容 `MIT OR Apache-2.0`、零新增跨行程 IPC 訊息，且 `dom_wasm` WIT 零擴張。

### 不在範圍內

- 有損 WebP 編碼（`quality < 1.0` 的 VP8 有損壓縮）與 AVIF 編碼（`toDataURL("image/avif")`）。
- 廣色域與 ICC profile 色彩空間轉換（`moxcms` 整合、Display-P3／BT.2020／HDR gain map 與 `colorSpaceConversion` 實作）——影響所有圖片、CSS 與 Canvas，另案處理。
- CSS `image-orientation` 屬性（維持目前等同 `from-image` 的 EXIF 方向行為）與 SVG 圖片動畫（SMIL／CSS 動畫於 `<img>` 內）。
- JPEG XL（`image/jxl`）與 HEIC（`image/heic`）。
- DevTools `Page.captureScreenshot` 新增 WebP／JPEG 輸出格式。

### 要解決的 `docs/limitations.md` 條目

- **「Style」**：更新背景圖與 `image-set()` 的 `type()` 支援格式清單，補齊 WebP、AVIF 與既有的 BMP／ICO／APNG。
- **「圖片」**：
  - 更新支援的圖片格式條目：加入 WebP、AVIF，移除「GIF（只有第一格，沒有動畫）」與「沒有 WebP」，改記動圖（GIF／WebP／APNG）之播放與已知邊界。
  - 更新 `<picture>` `<source type>` 條目：移除跳過 `image/webp`、`image/avif`、`image/x-icon`、`image/bmp` 的限制。
  - 更新 `Raster` 圖片快取條目：移除「解碼後的像素沒有大小上限」，改記實際的 LRU 解碼預算上限。
- **「Bindings 和 DOM API」**：
  - 更新 `<canvas>` 條目：`toDataURL`／`toBlob` 支援 `image/webp`（記明目前採無損 VP8L、忽略 `quality` 的有損壓縮）。
  - 更新 `OffscreenCanvas`／`ImageBitmap` 條目：`convertToBlob()` 支援 `image/webp`，`createImageBitmap(Blob)` 支援 WebP 與 AVIF。

## 設計概要

**給使用者**：

- 開啟現代網站（如 Wikipedia、GitHub、社群與圖片站）時，WebP 與 AVIF 圖片皆可正常顯示；GIF、WebP 與 APNG 動圖會在頁面上流暢播放，切到背景分頁或捲出畫面外時自動暫停不耗 CPU。
- 長時間瀏覽大量高解析度圖片或動圖頁面時，解碼後像素快取受上限節制，不再無界膨脹。

**給網頁作者**：

- HTTP `Accept` 標頭自動宣告 `image/webp`（第 1 段）與 `image/avif`（第 2 段），`<picture><source type>` 與 CSS `image-set(type(...))` 依支援格式正確挑選候選來源。
- `canvas.toDataURL("image/webp")`、`canvas.toBlob(cb, "image/webp")` 與 `offscreenCanvas.convertToBlob({ type: "image/webp" })` 產出合法的 `image/webp` 檔案，`createImageBitmap(blob)` 可直接解碼 WebP 與 AVIF。
- `ctx.drawImage(animatedImg, ...)` 繪製動圖目前播放中的影格。

**給後續維護者**：

- 圖片支援的 MIME 清單收斂在 `crates/site`（對應 Chromium 的 `//net/base` 與 `blink/common` 共享層），`net`、`computed_style` 與 `dom_api` 共用單一來源，不再重複維護四份硬編碼陣列。
- 動圖推進完全走在「資料不變、影格索引切換」的輕量路徑：不觸發 DOM 變更、不觸發 layout，只在到期時透過 `MainThreadScheduler` 的 `InternalTask` 標記繪製該動圖的 `NodeId` 重畫，並由 `PaintArtifactCompositor` 只重繪髒 tile。

## 詳細設計

### 1. WebP 解碼與 Canvas 無損 WebP 匯出

- **解碼（`Cargo.toml`、`crates/raster/src/image_decode.rs`）**：
  - 於根 `Cargo.toml` 將 `image` 依賴的 `features` 加入 `"webp"`，引入 `image-webp`（純 safe Rust、`MIT OR Apache-2.0`）。
  - `image_size()`、`decode_rgba8()` 與 `decode()` 既有的 `ImageReader::with_guessed_format()`、`Limits::max_alloc`、`MAX_PIXELS = (1 << 29) - 1`、`orientation()`（`image 0.25.10` 的 `WebPDecoder` 已實作 EXIF 方向讀取）與 `catch_unwind` 自動套用於 WebP（含 VP8 有損、VP8L 無損與含 alpha 的擴充格式 VP8X）。
- **Canvas 編碼（`crates/raster/src/encode.rs`、`crates/canvas/src/export.rs`、`crates/renderer/src/canvas_encoder.rs`）**：
  - `canvas::export::ImageEncoding` 新增 `Webp` 變體，`image_encoding()` 對 ASCII 不分大小寫的 `"image/webp"` 回傳 `ImageEncoding::Webp`（`mime_type()` 回 `"image/webp"`）。
  - `raster::encode_webp(pixels, size, opaque)` 先執行既有 `unpremultiplied()`，驗證寬高皆不超過 WebP 格式單邊上限 `16_383`（VP8/VP8L 14-bit 限制，超限回 `None`），`opaque` 時轉為緊密 RGB8、含透明時維持 RGBA8，交由 `image::codecs::webp::WebPEncoder::new_lossless()` 編碼。
  - `CanvasEncoder::encode_bitmap` 與主執行緒同步 `toDataURL` 統一派送至 `raster::encode_webp`。

### 2. 全路徑格式協商單一來源對齊

- **共享表（`crates/site/src/lib.rs`）**：
  - 新增圖片 MIME 輔助模組（對齊 Chromium `IsSupportedImageResourceMIMEType`），集中維護：
    - 可解碼點陣圖片 MIME 與別名（PNG／APNG／`image/x-png`、JPEG／`image/jpg`／`image/pjpeg`、GIF、WebP、BMP／`image/x-ms-bmp`、ICO／`image/x-icon`／`image/vnd.microsoft.icon`，以及第 2 段啟用的 AVIF）。
    - 包含 `image/svg+xml` 的資源圖片檢查（供 `<picture><source type>` 與 `image-set(type())` 共用）。
- **各呼叫點接入**：
  - `crates/dom_api/src/image.rs`（`<picture><source type>`）與 `crates/computed_style/src/lib.rs`（`image-set(type())`）改呼叫 `site` 共用檢查（皆已有 `site` 依賴，零新增依賴邊）。
  - `crates/net/src/url_loader.rs` 的 `accept_for()`：對齊 Chromium 更新 `RequestDestination::Image` 與 `RequestDestination::Document | RequestDestination::Iframe` 的 `Accept` 標頭，只宣告當下實際可解碼的格式（第 1 段加入 `image/webp,image/apng`，第 2 段再於最前補上 `image/avif`）。
  - `crates/net/src/mime.rs` 的 `for_extension()`：補齊 `"bmp" => "image/bmp"`、`"ico" => "image/x-icon"`，第 2 段補 `"avif" => "image/avif"`（`"webp" => "image/webp"` 已存在）。

### 3. 純 Rust AVIF 解碼

- **後端與授權邊界（`Cargo.toml`、`crates/raster/src/image_decode.rs`）**：
  - 僅使用寬鬆授權、純 Rust、零 C 編譯工具鏈與零 `nasm` 的 crate 組合（候選方案：`avif-parse`／`mp4parse`［MPL-2.0］＋ `rav1d`［BSD-2-Clause，`default-features = false, features = ["bitdepth_8", "bitdepth_16"]`］，或 `avif-decode`［BSD-3-Clause］；於第 2 段開工前實測確認）。
  - `image_size()` 偵測 ISOBMFF `ftyp` 品牌（`avif`／`avis`／`mif1` 含 `avif` 相容品牌）後，**僅解析容器標頭**（`ispe` 尺寸、套用 `irot`／`imir` 轉向與 `clap` 或 EXIF 方向規則）並檢查 `MAX_PIXELS`，不在 main thread 解碼 AV1 bitstream。
  - `decode_rgba8()` 與 `decode()` 處理主影像與輔助 alpha 平面（straight 與 premultiplied）、8/10/12-bit 轉 8-bit sRGB、常見色彩矩陣（BT.601／BT.709／BT.2020／Identity）與 studio/full range、以及 `grid` 拼磚與 `irot`/`imir` 轉換；同樣包裹在 `catch_unwind` 與像素／記憶體上限防護下，防範惡意 grid bomb。

### 4. `VelloCache` 有界 LRU 快取與多影格動圖解碼底座

- **`gfx::ImageData` 影格識別（`crates/gfx/src/lib.rs`）**：
  - `ImageData` 新增影格索引欄位（預設 `0`，如 `frame_index: u32`，提供 `with_frame(frame_index)` 零複製建立共用同一 `Arc` 位元組但指向指定影格的輕量 handle），`PartialEq` 改比對 `(self.id, self.frame_index)`，使 `PaintController` 與 `PaintArtifactCompositor` 的增量快取與 raster invalidation 自動察覺影格切換。
- **多影格元資料與合成解碼（`crates/raster/src/image_decode.rs`）**：
  - 新增 `animation_info(bytes) -> Option<AnimationInfo>`：僅於載入時讀取動圖影格數、各格延遲（套用 Chromium／WHATWG 最小延遲夾限規則，避免 0 ms 忙迴圈）與 `loop_count`（無限或有限次數）；單格靜態圖回傳 `None`，零額外開銷。
  - 支援 GIF（`gif`／`image::codecs::gif`）、WebP（`image-webp` `ANIM`/`ANMF`）與 APNG（`png 0.18` `acTL`/`fcTL`/`fdAT`，正確區分 `IDAT` 是否為第 0 格）的完整影格合成（disposal：none／background／previous；blend：source／over）。（Animated AVIF `avis` 於第 3 段開工前評估是否一併納入。）
  - 為防範惡意動圖（如上萬格或超大 canvas），對單一動圖解碼狀態與快取施加嚴格像素與影格緩衝上限。
- **`VelloCache` 有界 LRU 記憶體預算（`crates/raster/src/vello_backend.rs`）**：
  - 將原本無上限的 `images: HashMap<u64, ...>` 升級為以 `(image_id, frame_index)` 為鍵的有界 LRU 快取（含 mipmap level 共同計入位元組預算，總預算上限於第 3 段定案，參考 Chromium `SoftwareImageDecodeCache`）。
  - 動圖於快取層維護有界順序解碼狀態（保留上一格合成畫布，順序播放 `k -> k+1` 為 O(1) 單格推進，不從頭重解 `0..k`；跳回第 0 格或淘汰後再按需重建）。

### 5. Renderer 動圖排程、可見性／離屏節流與 `canvas.drawImage` 整合

- **動圖控制器（`crates/renderer/src/frame_view.rs`、`crates/renderer/src/render_thread/documents.rs`、`crates/renderer/src/task_queue.rs`）**：
  - 圖片於 `image_loaded()` 完成載入時，除了 `raster::image_size()` 亦呼叫 `raster::animation_info()`；若為動圖，登記至該 renderer／`LocalRoot` 的動圖狀態表（以 `image_id` 分鍵，初始為第 0 格，不延遲 `load` 事件）。
  - 於 `crates/renderer/src/task_queue.rs` 的 `InternalTask` 新增 `AnimatedImage(LocalFrameToken)`（沿用 `InternalTask::CaretBlink` 與 `scheduler.post_internal_at` 同一套事件迴圈約定，不改動 `RenderThread::run` 外圈）。
- **繪製整合與零 Layout 失效（`crates/paint/src/lib.rs`、`crates/paint/src/background.rs`、`crates/paint/src/paint_controller.rs`）**：
  - `paint` 繪製 `<img>` 與 `background-image` 時，透過 `BackgroundImages`（`FrameImages`）解析目前影格的 `ImageData`（帶 `frame_index`），並回報本幀未被 `cull_rect` 裁掉、實際繪製到的 `(image_id, NodeId)`。
  - 若為 `<img>` 的 `BoxFragment`，fragment 本體仍持有基礎 `ImageData`（不因換格重建 layout／fragment）；繪製時替換為目前影格的 `ImageData`，到期換格時僅呼叫 `PaintController::invalidate(affected_nodes)` 與 `request_main_frame()`，完全不跑 style 或 layout，且只重 raster 含該圖的 tile。
- **可見性與離屏節流**：
  - 分頁隱藏（`PageState::visible == false`）或無任何已繪製且未播完 `loop_count` 的動圖時，不排程下一次 `AnimatedImage` 計時器（0% 閒置 CPU）。
  - 動圖捲出 `cull_rect` 後，因未出現在本幀繪製清單中自動停止排程；重新捲入視口或分頁恢復可見時立即重新排程接續播放。
- **Canvas 2D 整合（`crates/dom_api/src/canvas.rs`、`crates/renderer/src/frame_view.rs`）**：
  - `<canvas>.drawImage(animatedImg, ...)` 與 `createPattern(animatedImg, ...)` 取得該動圖目前的影格 `ImageData`（含 `frame_index`），對齊 HTML 規範與 Chrome。

### 測試

- **單元與整合測試**：
  - `crates/raster`：WebP（VP8／VP8L／alpha／EXIF／無損編碼／16,383 上限／損毀輸入）、AVIF（8/10/12-bit／4:2:0／4:4:4／alpha／`grid`／`irot`/`imir`／純標頭量測／惡意輸入）、動圖（GIF／WebP／APNG 各種 disposal 與 blend 組合、延遲夾限、`loop_count`）、`VelloCache` 記憶體預算 LRU 淘汰計數測試。
  - `crates/site`、`crates/net`、`crates/computed_style`、`crates/dom_api`、`crates/canvas`：MIME 單一來源、`Accept` 標頭、`<picture><source type>`、`image-set(type())`、`toDataURL`/`toBlob`/`convertToBlob("image/webp")`、`createImageBitmap(WebP/AVIF Blob)`。
  - `crates/renderer`、`crates/browser`、`crates/shell`：動圖影格推進、僅局部重繪不重排、分頁隱藏／離屏不排程計時器、恢復可見接續播放、`canvas.drawImage` 繪製當下影格，以及更新 `crates/browser/tests/it/navigation.rs` 中原本略過 `image/avif` 的斷言。
- **WPT 與情境測試**：
  - 執行並收斂 `tests/wpt/include.txt` 中 `css/css-images/image-set/`、`html/semantics/embedded-content/the-img-element/`、`html/canvas/` 相關項目，並評估納管 `../third_party/wpt/avif/`、`../third_party/wpt/apng/`、`../third_party/wpt/gif/` 與動圖更新測試。
  - 於 `resources/demo.html` 新增現代圖片與動圖示範區塊，並補上對應 `tests/scenarios/` 情境測試。
- **Mutation test 與靜態檢查**：每階段完成皆執行 `scripts/test.py mutate`、改動 crate 測試與全部 `scripts/sanity.py` 檢查；全案完成執行 `cargo test --workspace`、`cargo fmt --check` 與 `cargo clippy --workspace --all-targets -- -D warnings`。

### 分階段

1. **第 1 階段：WebP 解碼、Canvas 無損 WebP 匯出與全路徑格式協商對齊（WebP＋既有 BMP／ICO／APNG）**
   - 開啟 `image` 的 `webp` feature；補齊 `raster::encode_webp` 與 Canvas 匯出；於 `crates/site` 建立圖片 MIME 單一來源並接通 `dom_api`、`computed_style`、`net`。
2. **第 2 階段：純 Rust AVIF 解碼與 AVIF 格式協商啟用**
   - 開工前先確認 AVIF crate 選型與實測 `grid`/`irot`/`imir`/標頭量測；於 `crates/raster` 接通純標頭 `image_size()` 與完整解碼，同步啟用 `site`/`net` 的 `image/avif` 宣告。
3. **第 3 階段：`VelloCache` 有界 LRU 預算與多影格動圖解碼底座（GIF／WebP／APNG）**
   - 開工前確認快取預算與影格解碼／快取策略（及是否納入 `avis`）；擴充 `gfx::ImageData` 影格索引、實作 GIF／WebP／APNG 影格合成與 `VelloCache` LRU 淘汰。
4. **第 4 階段：Renderer 動圖排程、可見性／離屏節流、`canvas.drawImage` 整合與收尾**
   - 開工前確認時間軸共享與節流細節；實作 `AnimatedImageController`、`InternalTask::AnimatedImage`、`paint` 局部失效、可見性與離屏節流、`canvas.drawImage` 整合、示範頁、情境測試、WPT 與文件收尾。

## 缺點

- **AVIF 純 Rust 無 `asm` 的解碼速度**：停用 `rav1d` 的組合語言避免三平台與 CI 安裝 `nasm`，大解析度 AVIF 的單次解碼時間會比 C `dav1d`／Chromium 慢；但因解碼發生在背景 raster 執行緒且只解一次、命中快取後零解碼開銷，屬於可接受取捨。
- **Canvas WebP 匯出暫不支援有損壓縮**：受限於純 Rust 寬鬆授權生態（`image-webp` 僅無損 VP8L），呼叫端傳入 `quality < 1.0` 仍會產出無損 WebP，檔案體積較有損 VP8 大，但仍保證合法解碼且通過特性偵測。
- **新增外部依賴與編譯／二進位成本**：引入 `image-webp`（輕量）與純 Rust AVIF／AV1 解碼 crate（體積與編譯時間顯著大於 WebP），需留意 `target/` 增量編譯與 CI 快取空間。
- **動圖快取複雜度**：`VelloCache` 由單純弱參照表升格為有界 LRU 並維護順序影格狀態，需審慎處理多執行緒 raster worker（`--num-raster-threads`）下的鎖粒度與淘汰不變式。

## 理由和其他做法

- **為什麼包含 AVIF 且堅持純 Rust 寬鬆授權（選 `1A`）**：
  - 不選「只做 WebP」（`1B`）：AVIF 在現代 CDN 與 `<picture>` 已相當普及，趁本次統一重整解碼層與協商單一來源分階段納管更乾淨。
  - 不選 `zenwebp`／`zenavif`／`rav1d-safe`：皆為 AGPL-3.0 授權，與 machopo 的 `MIT OR Apache-2.0` 不相容。
  - 不選 C `libdav1d` 或強制啟用 `nasm`（`1C`）：會破壞目前三平台與 Linux CI 幾乎零系統編解碼器依賴的建置體驗。
- **為什麼將動圖一併納入本 RFC（選 `2B`）**：
  - WebP 與 APNG 本身與 GIF 共用同一套多影格合成與排程需求，連同補齊 `VelloCache` 記憶體上限可一次解決 `docs/limitations.md` 中「圖片」一節的三大缺口，分四階段即可控制每步風險。
- **為什麼 Canvas WebP 匯出先用無損 VP8L（選 `3A`）**：
  - 零新增依賴即可滿足大量網站 `canvas.toDataURL("image/webp")` 的特性偵測與基本匯出需求；不選退回 PNG（`3B`）以免網站誤判不支援 WebP，也不為單一匯出 API 引入 C `libwebp`（`3C`）。
- **為什麼同步收斂所有格式協商與既有 BMP／ICO／APNG（選 `4A`）**：
  - 根治「解碼器已支援、但 `<picture>`／`image-set()` 卻跳過」的長期不一致，避免後續每加一種格式就要改四個散落的陣列。

## 先例

- **Chromium（Blink／Skia／cc）**：
  - 解碼：`WEBPImageDecoder`（`libwebp`）、`AVIFImageDecoder`（`libavif`＋`dav1d`）、`GIFImageDecoder`、`PNGImageDecoder`（含 APNG）；在 renderer 行程內解碼，標頭量測與像素解碼分離。
  - 協商：`blink::MIMETypeRegistry::IsSupportedImageResourceMIMEType` 統一供應 `<picture><source type>`、`image-set(type())` 與網路 `Accept`（Image：`image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8`；Document 亦含 `image/avif,image/webp,image/apng`）。
  - Canvas 匯出：`ImageEncoder`／`SkWebpEncoder`（`libwebp`）支援有損與無損 WebP。
  - 動圖與快取：`BitmapImage` 管理影格元資料與時間軸，cc 的 `ImageAnimationController` 負責可見性與離屏節流並推進影格，`SoftwareImageDecodeCache` 以固定位元組預算做 LRU 淘汰。
- **Firefox（Gecko）**：
  - 採用 Rust 撰寫的 `mp4parse` 解析 AVIF 容器並搭配 `dav1d` 解碼，同樣對動圖實作 `imgIContainer` 影格快取淘汰與不可見分頁暫停。

## 已決定的事項

2026-12-18 確認：

1. **格式範圍與後端路線（`1A`）**：納入 WebP 與 AVIF，皆採純 Rust、相容 `MIT OR Apache-2.0` 的寬鬆授權與零外部 C 函式庫／`nasm` 依賴路線；WebP 使用 `image 0.25.10` 的 `webp` feature（`image-webp`），AVIF 採純 Rust 寬鬆授權組合（如 `avif-parse`／`mp4parse`＋無 `asm` 的 `rav1d`，或 `avif-decode`）；排除 AGPL-3.0 套件與 C `libdav1d`。
2. **動圖播放納入本 RFC（`2B`）**：一併實作 Animated GIF、Animated WebP 與 APNG 動圖播放與可見性／離屏節流，並同步補齊 `VelloCache` 解碼像素快取的記憶體預算上限。
3. **Canvas `image/webp` 匯出（`3A`）**：支援 `toDataURL`、`toBlob` 與 `OffscreenCanvas.convertToBlob` 的 `image/webp`，以 `image-webp` 無損 VP8L 編碼，不在本 RFC 引入 C `libwebp` 有損編碼，忽略 `quality` 記於 `docs/limitations.md`。
4. **全路徑格式協商統一對齊（`4A`）**：將 `<picture><source type>`、`image-set(type())`、HTTP `Accept`（`Image` 與 `Document`/`Iframe`）與 `file:` MIME 收斂並對齊所有實際可解碼格式（含既有漏列的 BMP、ICO、APNG）。
5. **第 1 階段圖片 MIME 單一來源位置（`1-1A`）**：於 `crates/site` 新增輕量圖片 MIME 模組，對齊 Chromium `IsSupportedImageMimeType`／`IsSupportedImageResourceMIMEType`（第 1 段涵蓋 `image/png`、`image/apng`、`image/x-png`、`image/jpeg`、`image/jpg`、`image/pjpeg`、`image/gif`、`image/webp`、`image/bmp`、`image/x-ms-bmp`、`image/x-icon`、`image/vnd.microsoft.icon` 與資源表 `image/svg+xml`），供 `dom_api`、`computed_style` 與 `net` 共用，零新增依賴邊。
6. **第 1 階段 HTTP `Accept` 標頭字串（`1-2A`）**：直接採用 Chromium 結構並先省略第 2 階段才加入的 `image/avif`：`Image` 送 `image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8`，`Document | Iframe` 送 `text/html,application/xhtml+xml,application/xml;q=0.9,image/webp,image/apng,*/*;q=0.8`（不含 `signed-exchange`）。
7. **第 2 階段純 Rust AVIF 解碼路線（`2-1A`）**：以寬鬆授權純 Rust crate 實作 AVIF 標頭量測與像素解碼，維持 `crates/raster` 純 safe Rust 零 `unsafe`、零系統 C 函式庫與無 `nasm` 依賴。實測結果：`avif-decode 3.0.0` 無條件啟用 `rav1d` 預設 `asm` feature（在 `x86_64` 強制要求外部 `nasm >= 2.14` 且無 safe Rust API），而 `avif-parse 2.1.0` 拒絕 `grid` 拼貼 AVIF；改選 `heifer 1.7.0`（`default-features = false, features = ["avif"]`），全堆疊（`heifer`、`heifer-av1-dec`、`heifer-isobmff`）採 `MIT OR Apache-2.0`、`#![forbid(unsafe_code)]`、零 build script、零外部 C/`nasm` 與零額外遞移依賴，且原生支援 8/10/12-bit、alpha、`grid`、`iovl`、`clap`、`irot`、`imir`、`lsel`、ICC/`nclx` sRGB 轉換與 DoS 上限。
8. **第 2 階段 AVIF 格式協商對齊（`2-2A`）**：AVIF 解碼就緒後同步於 `crates/site` 加入 `"image/avif"` 與副檔名 `"avif"`、於 `net` 的 `Image` 與 `Document`/`Iframe` `Accept` 最前補上 `image/avif,`，更新 `crates/browser/tests/it/navigation.rs` 對齊 Chrome 選擇 `type="image/avif"`，並納管靜態 AVIF WPT。
9. **第 3 階段 `VelloCache` 有界 LRU 預算與淘汰（`3-1A`）**：預設上限 128 MiB（測試可覆寫），快取鍵擴充為 `(image_id: u64, frame_index: u32)`（同步於 `gfx::ImageData` 新增 `frame_index: u32` 與 `with_frame_index`，`PartialEq` 比對 `(id, frame_index)`）；每個快取條目以 `AtomicU64` 記錄 `last_used` 時間戳，解碼、mipmap 縮小與被逐出 `Arc` 的釋放皆於 `Mutex<Tables>` 鎖外執行，並保護當次剛取用條目不因單張超預算而自逐。
10. **第 3 階段動圖元資料掃描與順序解碼（`3-2A`）**：標頭元資料掃描（`raster::image_animation_info`）與像素解碼分離——容器標頭輕量解析 GIF／WebP／APNG／AVIS 的影格數、每格延遲與循環次數，不在主執行緒解像素；像素解碼於 `VelloCache` 依 `image_id` 維護獨立 `Arc<Mutex<AnimState>>` 順序推進（不同動圖並行不互卡），解出之每格 RGBA8 存入 `(image_id, frame_index)` 納入 128 MiB LRU。
11. **第 3 階段最小影格延遲夾限（`3-3A`）**：對齊 Chromium 實務標準，GIF／WebP／APNG 宣告延遲 `< 11 ms`（`0..=10 ms`）一律夾為 `100 ms`，Animated AVIF（`.avis`）依 track timescale 計算並僅對 `0 ms` 保底 `16 ms`。
12. **第 3 階段納入 Animated AVIF（`3-4A`）**：零新增依賴複用 `heifer 1.7.0` 內建之 `read_sequence` 與 `decode_sequence_frame_with_options`，同步支援 GIF、WebP、APNG 與 AVIF（`.avis`）四種動圖。

## 待決定

各階段開工前逐段確認以下細部實作選擇：

- **第 4 階段**：相同圖片 URL 跨多元素共享動圖時間軸的範圍、離屏與隱藏分頁恢復播放時是否重置或跳格同步，以及 `about:demo` 與 WPT 納管清單。

## 之後的可能

- **廣色域與 ICC profile 色彩管理**：利用 `image` 既有的 `moxcms` 依賴統一將 PNG／JPEG／WebP／AVIF 的 ICC profile 與 Display-P3／BT.2020 轉換至目標色彩空間，並補齊 `createImageBitmap` 的 `colorSpaceConversion` 與 Canvas `display-p3`。
- **純 Rust 寬鬆授權有損 WebP 編碼**：若未來出現 `MIT`/`Apache-2.0`/`BSD` 的純 Rust VP8 編碼器，可無痛替換 `raster::encode_webp` 以支援 `quality` 參數。
- **AVIF SIMD 加速**：若上游 `rav1d` 推出無需外部 `nasm`、採純 Rust `std::arch` intrinsics 的寬鬆授權後端，可在不增加系統工具鏈的前提下大幅加速 AVIF 解碼。
- **CSS `image-orientation` 屬性與 JPEG XL**：支援 `image-orientation: none` 覆寫 EXIF 方向，並視 Web 標準與瀏覽器採用度評估 `jxl-oxide`（`MIT OR Apache-2.0`）。

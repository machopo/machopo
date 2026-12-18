# RFC 0230：現代圖片格式與動圖播放（WebP、AVIF、Canvas WebP 匯出與 GIF／WebP／APNG／AVIF 動畫）

- 開始日期：2026-12-18
- 狀態：✅ 已完成：2026-12-18（結果見 [`progress.md`](progress.md)）
- 細節：無

## 摘要

本 RFC 補齊 machopo 的現代圖片格式與動圖能力，涵蓋 WebP 解碼、Canvas 無損 VP8L WebP 匯出、純 Rust 寬鬆授權 AVIF（含序列 `.avis` 動圖）解碼、全路徑格式協商單一來源對齊（HTTP `Accept`、`<picture><source type>`、CSS `image-set(type())` 與 `file:` MIME）、`VelloCache` 128 MiB 有界 LRU 解碼像素快取，以及 Animated GIF／WebP／APNG／AVIF（`.avis`）動圖播放、可見性／視口與裁切節流、`canvas.drawImage`／`createPattern`／`createImageBitmap` 目前影格整合、示範頁、情境與 WPT 納管。全案維持純 safe Rust（machopo 自身零新增 `unsafe`）、零外部 C 函式庫或 `nasm` 系統依賴、相容 `MIT OR Apache-2.0` 授權與三平台 renderer sandbox、零新增跨行程 IPC 訊息，且 `dom_wasm` WIT 零擴張。

確認並落地的頂層方案為 **`1A`、`2B`、`3A`、`4A`**（分 4 個階段推進）：

1. **格式與後端（`1A`）**：納入 WebP 與 AVIF，皆採純 Rust 寬鬆授權、零外部 C 函式庫與無 `nasm` 路線；WebP 開啟既有 `image 0.25.10` 的 `webp` feature（`image-webp`，`MIT OR Apache-2.0`、`#![forbid(unsafe_code)]`），AVIF 採用 `heifer 1.7.0`（`default-features = false, features = ["avif"]`，全堆疊 `MIT OR Apache-2.0`、`#![forbid(unsafe_code)]`、零 build script），排除 AGPL-3.0 的 `zenwebp`／`zenavif`／`rav1d-safe` 與 C `libdav1d`。
2. **動圖播放（`2B`）**：一併實作 Animated GIF、Animated WebP、APNG 與 Animated AVIF（`.avis`）多影格純標頭元資料掃描、影格合成、事件迴圈排程與可見性／離屏／裁切節流，並補上 `VelloCache` 解碼後像素的 128 MiB 有界 LRU 記憶體上限。
3. **Canvas `image/webp` 匯出（`3A`）**：打通 `toDataURL("image/webp")`、`toBlob("image/webp")` 與 `OffscreenCanvas.convertToBlob({ type: "image/webp" })`，複用 `image-webp` 無損 VP8L 編碼（零額外依賴；忽略 `quality` 的有損壓縮記於 `docs/limitations.md`）。
4. **格式協商統一對齊（`4A`）**：於 `crates/site` 建立圖片 MIME 單一來源，讓 `<picture><source type>`、CSS `image-set(type())`、HTTP `Accept`（`Image` 與 `Document`/`Iframe`）與 `file:` 副檔名 MIME 統一對齊實際可解碼格式，同時補齊既有已可解碼卻漏列的 `image/bmp`、`image/x-icon`、`image/vnd.microsoft.icon` 與 `image/apng`。

## 動機

實作前的現況（2026-12-18，`main`）：

- **欠缺現代網頁最主流的 WebP 與 AVIF**：[Cargo.toml](../../Cargo.toml) 的 `image = "0.25.10"` 僅啟用 `png`、`jpeg`、`gif`、`bmp`、`ico`。實網（如 Wikipedia、GitHub、新聞站與各大 CDN）普遍透過 `<picture>`、CSS `image-set()` 或依 `Accept` 標頭優先下發 WebP／AVIF，或直接將 `<img src="...webp">` 作為唯一來源，舊版直接解碼失敗破圖或退回較大檔案。
- **Canvas WebP 匯出退回 PNG**：`crates/canvas/src/export.rs` 僅辨識 `image/png` 與 `image/jpeg`，對 `image/webp` 退回 PNG，導致以 `canvas.toDataURL("image/webp").startsWith("data:image/webp")` 做特性偵測的網站誤判不支援 WebP。
- **格式協商散落且與解碼能力不一致**：`crates/dom_api/src/image.rs`、`crates/computed_style/src/lib.rs`、`crates/net/src/url_loader.rs` 與 `crates/net/src/mime.rs` 各自維護清單，已可解碼的 `image/bmp`、`image/x-icon` 與 `image/apng` 也未完整對齊。
- **動圖停在第一格且解碼快取無上限**：`crates/raster/src/image_decode.rs` 對 GIF／APNG 只解第一格、無任何動圖推進與排程；`crates/raster/src/vello_backend.rs` 的 `VelloCache` 沒有解碼像素總量上限，引入多影格動圖後將有記憶體無界增長風險。

### 目標

1. 支援 WebP（有損 VP8、無損 VP8L、alpha、EXIF 方向）與 AVIF（純 Rust 寬鬆授權、8/10/12-bit、alpha、標頭尺寸量測、`grid`/`iovl`/`clap`/`irot`/`imir`/`lsel` 與 ICC/`nclx` 轉 sRGB），套用於 `<img>`、`<picture>`、CSS `background-image`、`image-set()`、`createImageBitmap()` 與 `<canvas>.drawImage()`。
2. 支援 `HTMLCanvasElement.toDataURL("image/webp")`、`toBlob("image/webp")` 與 `OffscreenCanvas.convertToBlob({ type: "image/webp" })`（無損 VP8L，含 alpha 與 16,383 px 尺寸邊界檢查）。
3. 統一 `crates/site` 圖片 MIME 單一來源表，讓 `<picture><source type>`、`image-set(type())`、HTTP `Accept`（`Image` 與 `Document`/`Iframe`）與 `file:` MIME 與實際可解碼格式完全一致。
4. 在 `VelloCache` 導入 128 MiB 有界 LRU 解碼記憶體預算，並實作 Animated GIF、Animated WebP、APNG 與 Animated AVIF（`.avis`）多影格合成、事件迴圈排程、分頁隱藏／遠端節流／視口與祖先裁切暫停恢復，以及 `<canvas>.drawImage()`／`createPattern()`／`createImageBitmap()` 目前影格繪製。
5. 全程維持 machopo 自身零新增 `unsafe`、零外部 C 函式庫或 `nasm` 依賴、授權相容 `MIT OR Apache-2.0`、零新增跨行程 IPC 訊息，且 `dom_wasm` WIT 零擴張。

### 不在範圍內

- 有損 WebP 編碼（`quality < 1.0` 的 VP8 有損壓縮）與 AVIF 編碼（`toDataURL("image/avif")`）。
- 廣色域與 ICC profile 色彩空間轉換（`moxcms` 整合、Display-P3／BT.2020／HDR gain map 與 `colorSpaceConversion` 實作）——影響所有圖片、CSS 與 Canvas，另案處理。
- CSS `image-orientation` 屬性（維持等同 `from-image` 的 EXIF 方向行為）與 SVG 圖片動畫（SMIL／CSS 動畫於 `<img>` 內）。
- JPEG XL（`image/jxl`）與 HEIC（`image/heic`）。
- DevTools `Page.captureScreenshot` 新增 WebP／JPEG 輸出格式。

### 解決的 `docs/limitations.md` 條目

- **「Style」**：補齊背景圖與 `image-set()` 的 `type()` 支援清單（WebP、AVIF 與既有的 BMP／ICO／APNG）。
- **「圖片」**：
  - 補齊 WebP 與 AVIF 格式及 GIF／WebP／APNG／AVIF（`.avis`）動圖播放說明，移除「只有第一格，沒有動畫」。
  - 更新 `<picture>` `<source type>` 清單。
  - 將 `Raster` 圖片快取改記為 `(image_id, frame_index)` 鍵之 128 MiB 有界 LRU。
- **「Bindings 和 DOM API」**：
  - `<canvas>` 補齊 `toDataURL`／`toBlob` 的無損 WebP 支援（註明忽略 `quality` 的有損壓縮與 16,383 px 上限）。
  - `OffscreenCanvas`／`ImageBitmap` 補齊 `convertToBlob("image/webp")` 與 `createImageBitmap(Blob)` 的 WebP／AVIF 支援。

## 設計概要

**給使用者**：

- 開啟現代網站（如 Wikipedia、GitHub、社群與圖片站）時，WebP 與 AVIF 圖片皆可正常顯示；GIF、WebP、APNG 與 AVIF（`.avis`）動圖會在頁面上流暢播放，切到背景分頁、遠端子 frame 節流或捲出視口／捲動容器裁切範圍外時自動暫停不耗 CPU，恢復可見時從暫停當下平滑接續。
- 長時間瀏覽大量高解析度圖片或動圖頁面時，解碼後像素快取受 128 MiB 有界 LRU 節制，不再無界膨脹。

**給網頁作者**：

- HTTP `Accept` 標頭宣告 `image/avif,image/webp,image/apng,...`，`<picture><source type>` 與 CSS `image-set(type(...))` 依單一來源支援表正確挑選候選來源。
- `canvas.toDataURL("image/webp")`、`canvas.toBlob(cb, "image/webp")` 與 `offscreenCanvas.convertToBlob({ type: "image/webp" })` 產出合法的 `image/webp` 檔案，`createImageBitmap(blob)` 可直接解碼 WebP 與 AVIF。
- `ctx.drawImage(animatedImg, ...)`、`ctx.createPattern(animatedImg, ...)` 與 `createImageBitmap(animatedImg)` 皆取用該動圖在目前 local root 播放中的影格。

**給後續維護者**：

- 圖片支援的 MIME 與副檔名清單收斂在 `crates/site/src/image_mime.rs`（對應 Chromium 的 `net::IsSupportedImageMimeType` 與 `blink::MIMETypeRegistry::IsSupportedImageResourceMIMEType`），`net`、`computed_style` 與 `dom_api` 共用單一來源。
- 動圖推進完全走在「資料不變、影格索引切換」的輕量路徑：不觸發 DOM 變更、不觸發 style／layout／pre-paint，只在到期時透過 `MainThreadScheduler` 的 `InternalTask::AnimatedImage` 更新 `Dom` 活躍影格並僅標記繪製該動圖的 `NodeId` 重畫，由 `PaintArtifactCompositor` 只重繪髒 tile。

## 詳細設計

### 1. WebP 解碼與 Canvas 無損 WebP 匯出

- **解碼（`Cargo.toml`、`crates/raster/src/image_decode.rs`）**：
  - 於根 `Cargo.toml` 為 `image = "0.25.10"` 啟用 `"webp"` feature，引入純 safe Rust、`MIT OR Apache-2.0` 的 `image-webp v0.2.4`（及其 `quick-error` 依賴）。
  - `image_size()`、`decode_rgba8()` 與 `decode()` 既有的 `ImageReader::with_guessed_format()`、`Limits::max_alloc`、`MAX_PIXELS = (1 << 29) - 1`、`orientation()`（套用 EXIF 方向）與 `catch_unwind` 自動涵蓋 VP8 有損、VP8L 無損與 VP8X 擴充 WebP。
- **Canvas 編碼（`crates/raster/src/encode.rs`、`crates/canvas/src/export.rs`、`crates/dom/src/canvas.rs`、`crates/renderer/src/canvas_encoder.rs`）**：
  - `canvas::export::ImageEncoding` 新增 `Webp` 變體，`image_encoding()` 對 ASCII 不分大小寫的 `"image/webp"` 回傳 `ImageEncoding::Webp`（`mime_type()` 回 `"image/webp"`）。
  - `dom::CanvasBlobCallback` 以 1-byte `encoding_kind: u8` 取代原本的 `jpeg: bool`，保留零 GC 欄位變動。
  - `raster::encode_webp(pixels, size, opaque)` 先執行既有 `unpremultiplied()`，驗證寬高皆不超過 WebP 格式單邊上限 `16_383`（VP8/VP8L 14-bit 限制，超限回 `None`），`opaque` 時轉為緊密 RGB8、含透明時維持 RGBA8，交由 `image::codecs::webp::WebPEncoder::new_lossless()` 編碼。
  - `CanvasEncoder::encode_bitmap` 與主執行緒同步 `toDataURL` 統一派送至 `raster::encode_webp`。

### 2. 全路徑格式協商單一來源對齊

- **共享模組（`crates/site/src/image_mime.rs`）**：
  - 提供 `SUPPORTED_RASTER_IMAGE_MIMES`、`is_supported_raster_image_mime`（PNG／APNG／`image/x-png`、JPEG／`image/jpg`／`image/pjpeg`、GIF、WebP、AVIF、BMP／`image/x-ms-bmp`、ICO／`image/x-icon`／`image/vnd.microsoft.icon`）、`is_supported_image_resource_mime`（另含 `image/svg+xml`）與 `image_mime_for_extension`。
- **各呼叫點接入**：
  - `crates/dom_api/src/image.rs`（`<picture><source type>`）與 `crates/computed_style/src/lib.rs`（`image-set(type())`）統一委派至 `site::image_mime::is_supported_image_resource_mime`（零新增 crate 依賴邊）。
  - `crates/net/src/url_loader.rs` 的 `accept_for()` 對齊 Chromium：`RequestDestination::Image` 送 `image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8`，`RequestDestination::Document | RequestDestination::Iframe` 送 `text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8`。
  - `crates/net/src/mime.rs` 的 `for_extension()` 委派圖片副檔名至 `site::image_mime::image_mime_for_extension`，涵蓋 `avif`、`webp`、`bmp`、`ico`、`apng` 等。

### 3. 純 Rust AVIF 解碼

- **後端選型與踩坑記錄（`Cargo.toml`、`crates/raster/Cargo.toml`、`crates/raster/src/image_decode.rs`）**：
  - 第 2 階段開工實測原候選方案發現：`avif-decode 3.0.0` 無條件開啟 `rav1d` 預設 `asm` feature（在 `x86_64` 強制依賴外部 `nasm >= 2.14` 且沒有 safe Rust API），而 `avif-parse 2.1.0` 直接拒絕實網常見的 `grid` 拼貼 AVIF。
  - 改選 **`heifer 1.7.0`**（`default-features = false, features = ["avif"]`）：僅引入 `heifer`、`heifer-av1-dec`、`heifer-isobmff` 三個套件，全數 `MIT OR Apache-2.0`、`#![forbid(unsafe_code)]`、零 build script、零外部 C／`nasm` 依賴，原生支援 8/10/12-bit、alpha、`grid`、`iovl`、`clap`、`irot`、`imir`、`lsel`、ICC/`nclx` 轉 sRGB 與序列 `.avis`。
- **嗅探、標頭量測與像素解碼（`crates/raster/src/image_decode.rs`）**：
  - `is_avif_ftyp()` 解析 ISOBMFF `ftyp` box（含 64-bit `largesize`），辨識 `avif`／`avis` major 與 compatible brands。
  - `is_av1_backed()` 確認主影像確實為 AV1 bitstream，拒絕冒用 `avif` brand 的 `hvc1`/`unci` 檔案。
  - `image_size()` 走純標頭 `avif_size()`：只解析容器 metadata、套用 `clap`/`irot`/`imir` 變換並以 `checked_avif_size()` 守住 `MAX_PIXELS`，完全不在主執行緒解碼 AV1 像素。
  - `decode_avif_rgba8()` 以單執行緒 sRGB 輸出解碼主影像（對 `.avis` 亦支援靜態首格解碼），當容器標示 `prem`（premultiplied alpha）時先以 `unpremultiply_rgba8()` 還原為直通 RGBA8 再交給上層統一預乘，外層仍受 `catch_unwind` 保護。

### 4. `VelloCache` 有界 LRU 快取與多影格動圖解碼底座

- **`gfx::ImageData` 影格識別（`crates/gfx/src/lib.rs`）**：
  - 新增 `frame_index: u32`（預設 `0`）與零複製 `with_frame_index(u32)`；`PartialEq` 改比對 `(self.id, self.frame_index)`，使 `PaintController` 與 `PaintArtifactCompositor` 的增量快取與 raster invalidation 自動偵測影格切換。
- **多影格元資料掃描與 `Send` 順序解碼（`crates/raster/src/animation.rs`）**：
  - 提升既有 `Cargo.lock` 內的 `gif 0.14.2` 與 `image-webp 0.2.4` 為 `raster` 直接依賴（零新增 crate；避免 `image::Frames<'a>` 不滿足 `+ Send` 並補齊索引色／16-bit APNG 解碼）。
  - `image_animation_info(bytes) -> Option<AnimationInfo>`：僅掃描容器標頭取得 `frame_count`（上限 `65_536`）、每格 `Duration` 與 `RepetitionCount::{Infinite, Finite(u32)}`；單格靜態圖回傳 `None` 零開銷。延遲夾限對齊 Chromium：GIF／WebP／APNG `< 11 ms` 夾為 `100 ms`，AVIF `.avis` 僅對 `0 ms` 保底 `16 ms`。
  - 實作四格式 `Send` 順序解碼器 `AnimState`，以弱參照 `WeakCursor` 讀取 `ImageData` 原始位元組（徹底避免 `VelloCache` 與 `ImageData` 循環參照）：
    - **GIF（`GifAnimDecoder`）**：完整實作 GIF89a `Keep`／`Background`／`Previous` disposal 與畫布合成。實測 WPT `gif/reset-no-gce-1.html` 時踩到 `gif 0.14.2` 在前格最後像素後殘留 LZW 位元組（EOI 位於 bit-width 邊界）會於下一格 `next_frame_info()` 噴出 `LzwError(InvalidCode)`；於 `read_frame_with_fallback()` 攔截 `LzwError` 並改以單格切片（`header + GCT + 可選 GCE + image block + 0x3B`）逐格獨立解碼同時保留合成畫布狀態，讓 WPT 零像素誤差通過。
    - **APNG（`ApngAnimDecoder`）**：基於 `png` crate 處理 `acTL`/`fcTL`/`fdAT`，正確區分靜態預設 `IDAT` 縮圖與首格，實作 `None`／`Background`／`Previous` disposal 與直通整數 Porter-Duff `BlendOp::Over`。
    - **WebP（`WebpAnimDecoder`）**：以 `image-webp` 直接合成每格動畫影格。
    - **AVIF（`AvisAnimDecoder`）**：複用 `heifer::SequenceReader` 順序解碼 `.avis`，並附 `normalize_avis_indefinite_tkhd()` 修補 ffmpeg 寫入 `tkhd` v1 `INT64_MAX` 表示無限循環的相容問題。
  - 另提供 `decode_frame_rgba8(bytes, frame_index, apply_exif)` 供 `createImageBitmap(animatedImg)` 解碼指定影格。
- **`VelloCache` 有界 LRU 記憶體預算（`crates/raster/src/vello_backend.rs`）**：
  - 將原本無上限的 `HashMap<u64, ...>` 升級為以 `(image_id, frame_index)` 為鍵之預設 **128 MiB** 有界 LRU（含所有預縮 mipmap level 的位元組記帳，測試可覆寫上限）。
  - 每筆快取項目以 `AtomicU64` 記錄 `last_used`（命中路徑無需升級寫鎖），單張超預算時保護當次取用條目防自逐；每張動圖持有獨立 `Arc<Mutex<AnimState>>`（上限 16 組，跨不同動圖並行解碼不互卡，迴圈回頭時自動重建解碼器，圖片無人持有時一併清理）。
  - 所有圖片解碼、mipmap 縮小與被逐出 `Arc` 的釋放皆於 `Mutex<Tables>` 鎖外執行，避免多條 raster 執行緒互鎖阻塞。

### 5. Renderer 動圖排程、可見性／離屏節流與 Canvas API 整合

- **動圖控制器（`crates/renderer/src/animated_images.rs`）**：
  - `AnimatedImageController`（對應 Chromium `cc::ImageAnimationController`）掛於每個 `LocalRoot` 的 `FrameView`，以 `image_id` 共享單一 `AnimationTrack` 時間軸（上限 256 條活躍追蹤、4,096 筆 `known_still` 靜態快取避免重複掃描標頭）。
  - 每次 `FrameView::paint`（含 compositor 捲動早退快路徑）呼叫 `sync_painted_artifact()`：掃描 `PaintArtifact` 記錄所有繪製到該動圖的 `client` 節點（含位於 `cull_rect` 4,000 px 擴張帶內、但尚未進入視口的副本，確保 debug 模式增量繪製交叉檢查與整頁重繪逐項一致），同時透過 `item_intersects_viewport()` 將 `visual_rect` 經 `pre.trees.to_root()`、`is_fixed`、`viewport_scroll`、有效 `viewport`（含 OOPIF `parent_viewport_intersection`）與完整祖先 `clip_chain` 做精確幾何交集判定 `in_viewport`。
  - **可見性與節流語意**：當 `visible`（`!hidden && !throttled`）為假、或 `in_viewport` 為假、或已播完有限 `loop_count`（進入最後一圈最後一格當下即設 `finished = true`，零多餘尾端計時器）時，不排程任何計時器（0% 閒置 CPU）；恢復可見時從暫停當下影格重新設 `now + current_duration` 平滑接續（不補跳離屏流失影格）；連續可見期間若主執行緒延遲，依經過時間跳格對齊時鐘且單次最多前進 1 圈。
- **事件迴圈排程與零 Layout 失效（`crates/renderer/src/task_queue.rs`、`frame_view.rs`、`render_thread.rs`、`render_thread/documents.rs`、`crates/paint/`）**：
  - `TaskQueue::Internal` 新增 `InternalTask::AnimatedImage(LocalFrameToken)`（沿用 `CaretBlink` 同一 `post_internal_once_at` 延後任務約定，不更動外層 loop）。
  - `paint::BackgroundImages` 新增 `image_frame(&self, image_id: u64) -> u32`（預設 `0`），`Painter::contents`（`<img>`）與 `FrameImages::image`（CSS `background-image`／`DocumentBackground`）統一查詢目前影格索引；`PaintController` 另新增 `invalidate_all()` 供匿名 `client == None` 項目的後備失效。
  - `InternalTask::AnimatedImage` 到期時執行 `RenderThread::advance_animated_images` → `FrameView::advance_animated_images`：同步更新後的 `(image_id, frame_index)` 進 `Dom`、僅對受影響 `NodeId` 呼叫 `paint_controller.invalidate()`（或匿名後備 `invalidate_all()`）並設 `paint_dirty = true` 呼叫 `request_main_frame()`，完全不跑 style、layout 或 pre-paint，由 compositor 只重新 raster 變更的 tile。
  - `RenderThread::update_compositor_visibility` 與 `documents.rs` 初始化同步 `!hidden && !throttled` 至 `FrameView::set_animated_images_visible`，恢復可見有到期任務時立即補排 `InternalTask::AnimatedImage`。
- **Canvas API 目前影格整合（`crates/dom/src/image.rs`、`crates/canvas/src/bitmap.rs`、`crates/dom_api/src/{canvas.rs,blob.rs}`、`crates/renderer/src/canvas_encoder.rs`）**：
  - `dom::ImageCache` 維護 `animated_frames: HashMap<(NodeId, u64), u32>`（以 local root document 與 `image_id` 分鍵，`release_document_images` 時清理），`Cx::image_for_canvas` 自動解析所屬 local root 並回傳 `data.with_frame_index(frame_index)`，讓 `canvas.drawImage(img, ...)`、`createPattern(img, ...)` 與 `createImageBitmap(img)` 一致取得目前影格。
  - `canvas::bitmap::ImageBitmapSourceData::Encoded` 攜帶 `frame_index: u32`（`HTMLImageElement` 傳入 `data.frame_index`，`Blob` 傳入 `0`），`canvas_encoder::build_image_bitmap` 在 `frame_index != 0` 時委派 `raster::decode_frame_rgba8`。

### 測試

完整的測試項目、執行指令、mutation test（全四階段全數抓到）、WPT 與情境測試驗收紀錄均記載於 [`progress.md`](progress.md)。

### 分階段

1. **第 1 階段**：WebP 解碼、Canvas 無損 VP8L WebP 匯出與全路徑格式協商單一來源對齊（WebP ＋ 既有 BMP／ICO／APNG）。
2. **第 2 階段**：純 Rust AVIF 解碼（`heifer 1.7.0`）與 `image/avif` 格式協商啟用。
3. **第 3 階段**：`VelloCache` 128 MiB 有界 LRU 預算與 GIF／WebP／APNG／AVIF（`.avis`）多影格動圖解碼底座。
4. **第 4 階段**：Renderer 動圖排程、可見性／視口與裁切節流、`canvas.drawImage`／`createPattern`／`createImageBitmap` 目前影格整合、示範頁、情境、WPT 與文件收尾。

## 缺點

- **AVIF 純 Rust 無 `asm` 的解碼速度**：採用純 safe Rust `heifer-av1-dec` 免除三平台與 CI 安裝 `nasm` 與 C 工具鏈，大解析度 AVIF 單次解碼速度低於 C `dav1d`；因解碼在背景 raster 執行緒進行且命中 LRU 快取後零解碼開銷，對互動流暢度影響有限。
- **Canvas WebP 匯出暫不支援有損壓縮**：`image-webp` 僅實作無損 VP8L，傳入 `quality < 1.0` 仍產出無損 WebP，檔案較有損 VP8 大，但保證合法解碼與特性偵測相容。
- **新增外部依賴與編譯成本**：引入 `image-webp`（輕量）與 `heifer` 三個純 Rust AVIF 套件，初次建置編譯時間與二進位體積略有增加。
- **動圖快取複雜度**：`VelloCache` 升格為有界 LRU 並維護每圖獨立順序解碼狀態與弱參照游標，日後修改 raster 併發路徑須守住「解碼／mipmap／淘汰釋放皆在鎖外」的不變式。

## 理由和其他做法

- **為什麼包含 AVIF 且選用 `heifer 1.7.0`（選 `1A`、`2-1A`）**：
  - 不選「只做 WebP」（`1B`）：AVIF 在現代 CDN 與 `<picture>` 已普遍採用，藉同一套 `site::image_mime` 與解碼層一次補齊更一致。
  - 不選 `zenwebp`／`zenavif`／`rav1d-safe`：皆採 AGPL-3.0 授權，與 machopo 的 `MIT OR Apache-2.0` 不相容。
  - 不選 C `libdav1d` 或 `avif-decode`（強制 `rav1d` `asm`＋`nasm`）：會破壞三平台與 Linux CI 幾乎零外部編解碼器工具鏈的建置體驗。
  - 不選 `avif-parse`：不支援 `grid` 拼貼 AVIF，會讓實網多數照片解碼失敗。
- **為什麼將動圖與 `VelloCache` 有界預算一併納入（選 `2B`、`3-1A`–`3-4A`）**：
  - WebP、APNG、AVIF `.avis` 與 GIF 共用同一套多影格排程與快取需求，先建好 128 MiB LRU 預算再開啟多影格解碼可從根源避免動圖記憶體失控；`heifer` 原生支援 `.avis` 也讓四格式一次到位。
- **為什麼 Canvas WebP 匯出採無損 VP8L（選 `3A`）**：
  - 零額外依賴即可滿足前端 `canvas.toDataURL("image/webp")` 特性偵測與匯出需求；不退回 PNG（`3B`）以免誤判，也不為單一匯出 API 引入 C `libwebp`（`3C`）。
- **為什麼以 `LocalRoot` 共享時間軸並採幾何視口／裁切節流（選 `4-1A`、`4-2A`）**：
  - 單一時間軸對齊 Chromium `cc::ImageAnimationController`／`BitmapImage`，避免同圖多實例各自解碼打亂 `AnimState` 順序與浪費快取。
  - 單靠 `cull_rect`（往外擴 4,000 px）會讓螢幕下方數千像素內的動圖白跑；改用精確幾何視口＋祖先 `clip_chain` 判斷活躍，同時保留 `cull_rect` 內全部 client 的失效清單，兼顧省電與增量繪製正確性。

## 先例

- **Chromium（Blink／Skia／cc）**：
  - 解碼：`WEBPImageDecoder`（`libwebp`）、`AVIFImageDecoder`（`libavif`＋`dav1d`）、`GIFImageDecoder`、`PNGImageDecoder`（含 APNG）；標頭量測與像素解碼分離。
  - 協商：`blink::MIMETypeRegistry::IsSupportedImageResourceMIMEType` 統一供應 `<picture><source type>`、`image-set(type())` 與網路 `Accept`。
  - 動圖與快取：`BitmapImage` 管理影格元資料，`cc::ImageAnimationController` 以可見性與離屏節流驅動共享時間軸，`SoftwareImageDecodeCache` 以固定位元組預算做 LRU 淘汰。
- **Firefox（Gecko）**：
  - 以 Rust `mp4parse` 解析 AVIF 容器搭配 `dav1d`，並對動圖實作 `imgIContainer` 影格快取淘汰與不可見分頁暫停。

## 已決定的事項

2026-12-18 確認：

1. **格式範圍與後端路線（`1A`）**：納入 WebP 與 AVIF，皆採純 Rust、相容 `MIT OR Apache-2.0` 寬鬆授權與零外部 C 函式庫／`nasm` 依賴路線；排除 AGPL-3.0 套件與 C `libdav1d`。
2. **動圖播放納入本 RFC（`2B`）**：一併實作多影格動圖播放、可見性／離屏節流與 `VelloCache` 有界 LRU 記憶體預算上限。
3. **Canvas `image/webp` 匯出（`3A`）**：支援 `toDataURL`、`toBlob` 與 `OffscreenCanvas.convertToBlob` 的 `image/webp`，以 `image-webp` 無損 VP8L 編碼，忽略 `quality` 記於 `docs/limitations.md`。
4. **全路徑格式協商統一對齊（`4A`）**：將 `<picture><source type>`、`image-set(type())`、HTTP `Accept`（`Image` 與 `Document`/`Iframe`）與 `file:` MIME 收斂並對齊所有實際可解碼格式（含 BMP、ICO、APNG）。
5. **第 1 階段圖片 MIME 單一來源位置（`1-1A`）**：於 `crates/site` 新增 `image_mime` 模組供 `dom_api`、`computed_style` 與 `net` 共用，零新增依賴邊。
6. **第 1 階段 HTTP `Accept` 標頭字串（`1-2A`）**：對齊 Chromium 結構，第 1 段先宣告 `image/webp,image/apng`、第 2 段再補上 `image/avif`（不含 `signed-exchange`）。
7. **第 2 階段純 Rust AVIF 解碼路線（`2-1A`）**：實測排除強制 `nasm` 的 `avif-decode 3.0.0` 與不支援 `grid` 的 `avif-parse 2.1.0`，改選 `heifer 1.7.0`（`default-features = false, features = ["avif"]`，全堆疊 `MIT OR Apache-2.0`、`#![forbid(unsafe_code)]`、零 build script）。
8. **第 2 階段 AVIF 格式協商對齊（`2-2A`）**：於 `crates/site` 加入 `"image/avif"` 與副檔名 `"avif"`、於 `net` `Accept` 最前補上 `image/avif,`，更新 `crates/browser/tests/it/navigation.rs` 對齊 Chrome 選擇 `type="image/avif"`，並納管靜態 AVIF WPT。
9. **第 3 階段 `VelloCache` 有界 LRU 預算與淘汰（`3-1A`）**：預設上限 128 MiB，快取鍵 `(image_id, frame_index)`（`gfx::ImageData::frame_index`＋`PartialEq`），`AtomicU64` `last_used`，所有解碼／mipmap／淘汰釋放皆於鎖外執行並防止單張超預算自逐。
10. **第 3 階段動圖元資料掃描與順序解碼（`3-2A`）**：純標頭掃描 `raster::image_animation_info` 與像素解碼分離，於 `VelloCache` 以 per-image `Arc<Mutex<AnimState>>`（上限 16 組）搭配 `WeakCursor` 順序推進。
11. **第 3 階段最小影格延遲夾限（`3-3A`）**：GIF／WebP／APNG `< 11 ms` 夾為 `100 ms`，AVIF `.avis` 僅 `0 ms` 保底 `16 ms`。
12. **第 3 階段納入 Animated AVIF（`3-4A`）**：零新增依賴複用 `heifer 1.7.0` 內建序列解碼，同步支援 GIF、WebP、APNG 與 AVIF（`.avis`）。
13. **第 4 階段同 URL 動圖時間軸共享範圍（`4-1A`）**：對齊 Chromium `cc::ImageAnimationController`，以 `LocalRoot` 內的 `image_id` 共享單一時間軸（含 `<img>`、CSS `background-image`、`DocumentBackground` 與 `canvas.drawImage`／`createPattern`／`createImageBitmap`）。
14. **第 4 階段隱藏與離屏恢復播放策略（`4-2A`）**：分頁隱藏（`WasHidden`）、遠端子 frame `throttled` 或幾何不在視口／祖先裁切內時暫停計時（零排程零重繪），恢復可見時從暫停當下平滑接續；連續可見期間遇主執行緒延遲則跳格對齊時鐘（單次上限 1 圈）。
15. **第 4 階段示範頁、情境與 WPT 納管範圍（`4-3A`）**：於 `resources/demo.html` 新增內嵌 `data:` 的現代圖片與動圖示範區塊並補齊 `tests/scenarios/animated-images.txt`、`renderer`/`shell` 整合測試，於 `tests/wpt/include.txt` 納管 `apng/animated-png-timeout.html`、`avif/animated-avif-timeout.html` 與 `gif/reset-no-gce-1.html`。

## 之後的可能

- **廣色域與 ICC profile 色彩管理**：利用 `image` 既有的 `moxcms` 依賴統一將 PNG／JPEG／WebP／AVIF 的 ICC profile 與 Display-P3／BT.2020 轉換至目標色彩空間，並補齊 `createImageBitmap` 的 `colorSpaceConversion` 與 Canvas `display-p3`。
- **純 Rust 寬鬆授權有損 WebP 編碼**：若未來出現 `MIT`/`Apache-2.0`/`BSD` 的純 Rust VP8 編碼器，可無痛替換 `raster::encode_webp` 以支援 `quality` 參數。
- **AVIF SIMD 加速**：若上游 `rav1d` 推出無需外部 `nasm`、採純 Rust `std::arch` intrinsics 的寬鬆授權後端，或 `heifer-av1-dec` 導入純 Rust SIMD，可在不增加系統工具鏈的前提下加速 AVIF 解碼。
- **CSS `image-orientation` 屬性與 JPEG XL**：支援 `image-orientation: none` 覆寫 EXIF 方向，並視 Web 標準與瀏覽器採用度評估 `jxl-oxide`（`MIT OR Apache-2.0`）。

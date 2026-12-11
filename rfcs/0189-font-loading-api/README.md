# RFC 0189：CSS Font Loading API（`FontFace`、`FontFaceSet` 與 `document.fonts`）

- 開始日期：2026-12-10
- 狀態：✅ 已完成：2026-12-11
- 細節：無
- 進度：`progress.md`

## 摘要

建構於 RFC 0186 的 `@font-face` Web Fonts 底座之上，在 machopo 實作 CSS Font Loading Level 3 的 `Window` 端實用核心（決定 `1A`、`2A`、`3A`、`4A`、`5A` 與細部微決定 `1-1A`–`1-2A`、`2-1A`–`2-4A`）：僅對 JS 暴露 `FontFace`、`FontFaceSet`、`FontFaceSetLoadEvent` 與惰性配置的 `[SameObject] document.fonts`（不擴充 `dom_wasm` WIT）。狀態擁有權採 `2A` 分層：`dom` 擁有三個新 GC 物件與 JS 可見狀態（descriptor、`status`、`loaded`／`ready` Promise 追蹤、CSS-connected 對應與 active-loading GC root），`renderer::WebFontStore` 維持 `FontResourceCache`、背景 `FontDecoder`、`font-display` 計時器與 `DocumentFontSet` 的單一擁有者，兩側透過 `FrameLayout::font_loading()` 暴露的獨立窄 trait `dom_api::FontLoadingHost` 溝通，不讓 `dom`／`dom_api` 依賴 `text`。在 `dom_api`／`dom_js` 以 `const SETLIKE: bool` 參數化複用 `crates/dom_js/src/pairs.rs` 補齊可複用的 `#[setlike]` helper（`3A`、`1-1A`），`size`／`has`／`add`／`delete`／`clear` 維持為 `FontFaceSet` 的明確 typed 成員。`BufferSource` 來源於建構子內透過既有定長 `BufferSourceArg` 立即拷貝快照並送往既有惰性背景 `FontDecoder` 執行緒非同步解碼（不進 URL 快取），遠端 CSS `src` 字串共用 per-renderer `FontResourceCache`，分離 `font-display` `Failure` 繪製期間與下載／解碼成功狀態，且僅已掛在 `document.fonts` 上且載入中的字型才延遲文件 `load` 事件（`4A`）。全程純 safe Rust、零新增 `unsafe`、零新增外部 crate、不改 `protocol`／`ipc`／`browser`／`viz`。驗收與測試結果見 `progress.md`，剩餘限制記於 `docs/limitations.md`。

## 動機

RFC 0186 已完成 CSS `@font-face` 的解碼、解析、CORS 抓取、`font-display` 時序、DOM／SVG 渲染與 `Window` `<canvas>` 2D 支援，但 `docs/limitations.md` 仍缺少 CSS Font Loading API（`FontFace`、`FontFaceSet`、`document.fonts`）。在現代網頁應用程式（如 Gmail、設計工具、富文本編輯器與圖表庫）中，腳本普遍依賴這組 API 完成：

1. 等候圖示或正文字型載入完成（`await document.fonts.ready`、`document.fonts.load(...)`、`document.fonts.check(...)`）後再進行精確量測或 `<canvas>` 2D 繪製。
2. 以 `new FontFace(family, source, descriptors)`（含 `url()` 字串與 `ArrayBuffer`／`ArrayBufferView` 二進位資料）動態載入字型，再透過 `document.fonts.add()`／`delete()`／`clear()` 管理作用中集合。
3. 監聽 `loading`／`loadingdone`／`loadingerror` 事件（或 `onloading`／`onloadingdone`／`onloadingerror` handler）回應字型切換與重排。

同時，現有架構已備妥絕大多數元件：

- `crates/css/src/font_face.rs` 已提供 `FontFaceRule`、descriptor 解析與序列化、`src` forgiving 清單與 `is_supported()`、`parse_urange()` 與相對 URL 解析。
- `crates/text/src/document_fonts.rs` 與 `crates/text/src/web_font/` 已提供不可變 `DocumentFontSet`（`NonZeroU64` 快照 id）、CSS Fonts 4 §5.2 描述子配對，以及具 `32 MiB` 輸入／`64 MiB` 輸出／`256` 表／`256` face 上限的純 safe Rust 解碼器。
- `crates/renderer/src/font_decoder.rs` 已提供單條惰性背景 `"FontDecoder"` 執行緒。
- `crates/renderer/src/web_fonts.rs` 已提供 `WebFontStore`、`FontResourceCache`（`(url, FontOriginKey)`）、`font-display` 100 ms／3000 ms 計時器與 `FrameView::release_web_fonts_tree()` 文件回收。
- `crates/dom_api/src/typed.rs` 已提供 `BufferSourceArg`，可直接安全拷貝 `ArrayBuffer`／`ArrayBufferView` 快照且零新增 `unsafe`。
- `crates/dom_js/src/pairs.rs` 已建立 Blink `PairSyncIterable` 風格的 prototype 迭代方法安裝模式。

### 目標

- 實作 `Window` 端實用的 `FontFace`、`FontFaceSet`（含 `document.fonts`）與 `FontFaceSetLoadEvent` 核心，未觸及 `document.fonts` 的頁面零額外物件配置。
- `document.fonts.load()`／`check()` 與排版／`<canvas>` 2D 共用 `WebFontStore` + `DocumentFontSet` 配對邏輯，避免兩套字型選擇行為漂移。
- 維持 `dom`／`dom_api` 與 `text` 解耦，並守住不可信字型位元組一律於背景 `FontDecoder` 執行緒解碼的不變量。
- 補齊可複用的 WebIDL `#[setlike]` 基礎設施，供後續 `setlike<T>` 介面沿用。
- 與並行推進的 RFC 0187（`html` parser、`document_loader.rs`）保持零檔案衝突。

### 不在範圍內（`1A`）

- `WorkerGlobalScope.fonts` 與 worker（`DedicatedWorker`／`SharedWorker`）內的 `OffscreenCanvas` Web Fonts。
- Font metric override descriptor（`size-adjust`、`ascentOverride`、`descentOverride`、`lineGapOverride`）的排版支援。
- `variant`、`featureSettings`、`variationSettings` 的 `@font-face` 排版支援（依 `1-2A` 於 `FontFace`／`FontFaceDescriptors` 省略未實作的 5 個 descriptor，維持誠實 feature detection；`variant` 已自現行規範移除）。
- `FontFaceFeatures`、`FontFaceVariationAxis`、`FontFaceVariations`、`FontFacePalette`、`FontFacePalettes` 字型檢視介面。
- Shadow root 內宣告的 `@font-face`（沿用既有 `docs/limitations.md` 行為）。
- `dom_wasm` WIT 匯出。
- 完整的通用 `maplike<K, V>`／`setlike<T>` backing-storage 巨集產生器與 ES Set 集合運算 helper。

### 要解決或縮小的 `docs/limitations.md` 條目

- 縮小 Style 區 `@font-face` 條目（第 81 行附近）：移除「尚未支援 CSS Font Loading API（`FontFace`、`FontFaceSet`、`document.fonts`）」，改為簡述已支援 `Window` 端 `FontFace`／`FontFaceSet`／`FontFaceSetLoadEvent` 與 `document.fonts`（僅對 JS 暴露），並保留仍缺項目（`WorkerGlobalScope.fonts`、worker／`OffscreenCanvas` Web Font、shadow root 內宣告的 `@font-face`、metric override descriptor、`@font-face` 內 `font-feature-settings`／`font-variation-settings`、舊格式、`dom_wasm` WIT 匯出、CSP `font-src` 強制攔截與 `ots` 重寫消毒）。

## 設計概要

網頁作者可在 `Window` 內透過 `document.fonts` 觀察或觸發既有 CSS `@font-face` 規則，也能從 URL 或二進位資料動態建立字型：

```js
// 1. 觀察既有 @font-face 規則並等待載入
await document.fonts.load('16px "Inter"', "Hello");
if (document.fonts.check('16px "Inter"', "Hello")) {
  ctx.font = '16px "Inter"';
  ctx.fillText("Hello", 0, 20);
}

// 2. 從 ArrayBuffer 動態建立並套用（建構即啟動背景解碼）
const bytes = await fetch("/fonts/custom.woff2").then((r) => r.arrayBuffer());
const face = new FontFace("Custom", bytes, { weight: "700", display: "swap" });
await face.loaded;
document.fonts.add(face);
await document.fonts.ready;
```

- `document.fonts` 回傳同一份 `FontFaceSet`（`[SameObject]`），同時呈現文件目前作用中的 CSS-connected `@font-face` 條目（依宣告／層疊順序，且 `delete()` 與 `clear()` 依規範忽略它們）與腳本以 `add()` 加入的 `FontFace` 實例（依插入順序接在 CSS-connected 之後）。
- `new FontFace(family, source, descriptors?)` 在 `family`、`src` 或 descriptor 語法無效時依 CSS Font Loading 3 §2.2 不拋出例外，而是回傳 `status === "error"` 且 `loaded` 已以 `SyntaxError` rejected 的 `FontFace`；非字串且非 `BufferSource`（或 `SharedArrayBuffer`）的 `source` 則依 WebIDL 拋出 `TypeError`。
- 以字串 `src` 建立的 `FontFace` 初始 `status` 為 `"unloaded"`，在 `face.load()`、`document.fonts.load()` 或排版 glyph 命中時才抓取；以 `BufferSource` 建立者於建構當下拷貝快照、立即設為 `"loading"` 並於背景解碼，完成後 resolve `loaded`（回傳自身）或以 `SyntaxError` reject `loaded`。
- 當 `document.fonts` 從無載入中項目轉為至少一筆載入中項目時，`status` 切為 `"loading"`、`ready` 換成新的 pending `Promise<FontFaceSet>`，並排入 `loading` 事件；當所有已加入的載入中項目皆完成或失敗時，`status` 轉回 `"loaded"`，resolve `ready`，並依規範順序派發 `loadingdone`（成功清單）與必要時的 `loadingerror`（失敗清單）。

## 詳細設計

### 1. 狀態擁有權與 `dom` / `dom_api` ↔ `renderer` 邊界（`2A`）

目前 workspace 中僅 `crates/renderer/Cargo.toml` 依賴 `text`，`crates/dom/Cargo.toml` 與 `crates/dom_api/Cargo.toml` 皆不依賴 `text`。本設計維持此邊界不變：

- **`dom` 層**：
  - 在 `crates/dom/src/font_loading.rs` 新增 `FontFace`、`FontFaceSetData`（掛於 `EventTargetImpl`）與 `FontFaceSetLoadEventData`（掛於 `Event`）三個 `GcObject` 型別；列舉欄位以 `Cell<u8>` 儲存（對齊既有 `headers.rs`／`file_reader.rs`）。
  - 在 `Document` 上新增惰性 `Option<Member<EventTargetImpl>>` 槽位；未讀取 `document.fonts` 且未有載入中 script `FontFace` 掛入前不配置 `FontFaceSetData` 或 CSS-connected `FontFace` wrapper。
  - `FontFace` 持有解析後的 `css::FontFaceRule`、`connected_rule: Option<Arc<FontFaceRule>>`、`runtime_id: Cell<u64>`、`pending_binary`、`status`（`Unloaded`／`Loading`／`Loaded`／`Error`）、`rejection`（`SyntaxError`／`NetworkError`）與 `[SameObject]` `loaded` Promise 的 `JsEdge`。
  - `FontFaceSetData` 維護有序的 CSS-connected 與 script-added `FontFace` 清單、`status`（`Loading`／`Loaded`）、`ready_generation`、`pending_loading`／`pending_loaded`／`pending_failed`、單一去重 DOM task 排程旗標（`ElementTaskKind::FontLoading`，`FONT_LOADING = 22`），以及 `active_loading` GC root 集合，避免孤立的 `new FontFace(...).load()` 或 `new FontFace(family, buf)` 在載入／解碼完成前被 GC 提前回收。
- **`renderer` 層**：
  - `crates/renderer/src/web_fonts.rs` 的 `WebFontStore` 繼續作為 `FontResourceCache`、`FontDecoder`、`font-display` 計時器與每份文件不可變 `Arc<DocumentFontSet>` 的單一擁有者；解碼後的字型位元組 `Blob<u8>` 留在 GC heap 之外。
  - 每份文件在 `DocumentFontsState` 內以 `faces`（CSS-connected）、`script_faces`（以單調 `face_id` 索引，含孤立項目）與 `script_order`（`(owner_document, face_id)` 插入序清單）分開追蹤；建置 `DocumentFontSet` 時將 `script_order` 接在 `faces` 之後（搭配既有的 `Reverse(idx)` 同分決勝規則，較晚加入者優先）。
- **窄 host 介面（`dom_api` ↔ `renderer`，`2-1A`）**：
  - 在 `crates/dom_api/src/layout.rs` 定義不含預設空實作的獨立 trait `FontLoadingHost`（`has_css_rules_update`、`sync_css_connected`、`register_script_face`、`attach_script_face`、`detach_script_face`、`clear_script_faces`、`update_face_descriptors`、`load_face`、`match_attached_faces`、`take_loading_status_changes`），由 `FrameLayout::font_loading(&mut self) -> Option<&mut dyn FontLoadingHost>`（預設回 `None`）單一入口暴露，並由 `renderer` 的 `Frame` 回傳 `Some(self)`。
  - **上層 → `renderer`**：存取 `document.fonts` 前透過 `ensure_synced` 呼叫 `update_style` 惰性同步 CSS-connected 規則；讀取 `document.fonts.ready` 時額外呼叫 `update_style_and_layout_for_selected` 並以 `take_loading_status_changes` 僅汲取剛轉入 `Loading` 的狀態 delta（讓在首次 layout 前或 `add()` 後立即 `await document.fonts.ready` 的頁面能等待使用中字型下載完成，同時保留已 settle 項目給 `ScriptEngine::apply_font_loading_updates` 沖刷已物化的 JS `loaded` resolver）。
  - **`renderer` → 上層**：當樣式重算同步 `@font-face` 規則、網路抓取失敗、`FontDecoded` 完成或 `FontDisplayTimeout` 觸發時，`renderer` 產生 `FontLoadingUpdates` 回推給 `ScriptEngine::apply_font_loading_updates`（若該文件尚未啟用 `font_api_active` 則略過；`apply_web_font_update` 即使 `WebFontUpdate` 為空仍沖刷 API delta 以支援孤立 `FontFace`）。`V8Engine` 僅對已物化且仍 pending 的 `loaded` resolver 進行 settle，並於實際有 settle 時執行 microtask checkpoint；`WasmEngine` 為顯式空實作。

### 2. WebIDL `#[setlike]` 基礎建設（`3A`）

- 參照既有的 `#[iterable]`（`crates/dom_api/src/declare.rs`、`crates/dom_js/src/templates.rs`）與 `#[pairs]`（`crates/dom_js/src/pairs.rs`），在 `dom_api` 新增最小 `#[setlike]` 成員標記，並直接在 `crates/dom_js/src/pairs.rs` 以 `const SETLIKE: bool` 參數化擴充 `install_setlike`（最大化共用 iterator prototype、private key 與步進邏輯，不另增重複檔案）。
- 在介面 prototype 上自動安裝：
  - 可列舉的 `entries`（每步產出 `[value, value]`）、`keys`、`values`、`forEach(callback, thisArg)`（依序呼叫 `callback.call(thisArg, value, value, this)`）。
  - 不可列舉的 `[Symbol.iterator]`。
  - 保證 `entries`／`keys`／`values` 各自具正確的 `.name`（`"entries"`／`"keys"`／`"values"`）、`.length`（`0`）與屬性 descriptor，且同一 realm 內 `[Symbol.iterator] === values`（對齊 WebIDL `setlike<V>` 與 `idlharness.js` 的 `test_member_setlike`）。
- `size`、`has(value)`、`add(value)`、`delete(value)` 與 `clear()` 維持在 `crates/dom_api/src/interfaces.rs` 上以明確 typed 成員宣告，保留 `FontFaceSet` 的客製化語意（`add` 回傳 `this`、`delete`／`clear` 忽略 CSS-connected 條目），也方便未來 `readonly setlike<T>` 直接複用。

### 3. `FontFace`、`FontFaceSet` 與 `FontFaceSetLoadEvent`（`1A`）

- **`FontFace`**：
  - 建構子：`new FontFace(family, source, descriptors = {})`，`source` 為 `CSSOMString or BinaryData`（`BufferSource`）。
  - 可讀寫 descriptor 屬性（對應已實作集合）：`family`、`style`、`weight`、`stretch`、`unicodeRange`、`display`；setter 使用與 `crates/css/src/font_face.rs` 相同的解析與序列化規則，非法值拋 `SyntaxError`。
  - 唯讀屬性：`status`（`"unloaded"`｜`"loading"`｜`"loaded"`｜`"error"`）、`loaded`（`[SameObject] Promise<FontFace>`）。
  - 方法：`load()`，回傳與 `loaded` 相同的 `Promise<FontFace>`（若已為 `"loading"`／`"loaded"`／`"error"` 直接回傳該 Promise，不重複抓取）。
- **`FontFaceSet : EventTarget`**：
  - `#[setlike]` 迭代成員加上 `readonly size`、`has(font)`、`add(font)`、`delete(font)`、`clear()`。
  - `readonly status`（`"loading"`｜`"loaded"`）與 `readonly ready`（`Promise<FontFaceSet>`）。
  - `load(font, text = " ")`：先同步規則，以 `css::parse_canvas_font` 解析 CSS `font` shorthand（相對字重依 `document.documentElement` 的 `ComputedStyle`，無 root element 時退回 `css::canvas_font_parent()`；無效語法、CSS-wide keyword 或 `var()` 回傳 rejected `SyntaxError` Promise），透過 `text::DocumentFontSet::match_font_faces` 依 CSS Fonts 4 §5.2 配對（空配對直接 resolve `[]`），啟動所有未載入候選的載入，並於 `crates/dom_js/src/front.rs` 以原生 `then2`、null-prototype private slot 與 `State::font_load_promises`（因 `v8::PromiseResolver` 不可自 `v8::Value` downcast，且 `bindings::PromiseResolvers` 僅安裝於模組上下文，故比照 `when_defined` 存放於 `State`）聚合為不受 `Promise.all`／`Array.prototype` 改寫影響的 `Promise<sequence<FontFace>>`。
  - `check(font, text = " ")`：沿用相同解析與配對流程（無效語法拋 `SyntaxError`），檢查對 `text` 每個去重 code point 匹配的 author font 是否皆已處於 `"loaded"`（無任何 author font 匹配時依 CSS Font Loading 3 §4.3 回傳 `true`）。
  - 事件與 handler 屬性：`loading`／`onloading`、`loadingdone`／`onloadingdone`、`loadingerror`／`onloadingerror`；依 `2-4A` 於每份 `FontFaceSet` 的單一合併 `ElementTaskKind::FontLoading` task 內依序派發 `loading` → 再次確認無載入中項目後切回 `"loaded"` → `loadingdone` → 非空 `loadingerror` → resolve 當代 `ready`。
- **`FontFaceSetLoadEvent : Event`**：
  - 建構子：`new FontFaceSetLoadEvent(type, eventInitDict = {})`，其中 `eventInitDict.fontfaces` 預設為空序列。
  - 唯讀屬性：`fontfaces`（複用既有 `FrozenArray<FontFace>`）。

### 4. `BufferSource`、遠端 `load()`、快取、`font-display` 與文件 `load` 互動（`4A`）

- **`BufferSource` 來源**：
  - 建構子透過 `crates/dom_api/src/typed.rs` 既有的 `BufferSourceArg` 立即拷貝位元組快照，隔離後續 JS 寫入或 `ArrayBuffer` detach；非字串且非 `BufferSource`（或 `SharedArrayBuffer`）依 WebIDL 拋 `TypeError`。
  - 若 `family`／descriptor 語法無效，直接進入 `"error"` 並以 `SyntaxError` reject `loaded`，不派送解碼工作。
  - 否則立即將 `status` 設為 `"loading"`，為其配置獨立的非 URL runtime id，送往 `crates/renderer/src/font_decoder.rs` 的既有背景 `FontDecoder` 執行緒解碼；空緩衝區、超過既有 `32 MiB` 上限或解碼驗證失敗皆回報失敗，轉為 `"error"` 並以 `SyntaxError` reject `loaded`。
  - 二進位字型不寫入以 `(url, FontOriginKey)` 為鍵的 `FontResourceCache`，解碼產出的 `Blob<u8>` 由該 `FontFace` 的 runtime 條目直接持有，於解除 `add()` 且 JS 物件被回收（或所屬文件卸載）時釋放。
- **遠端 CSS `src` 字串來源**：
  - 建構子沿用 `crates/css/src/font_face.rs` 的 `src` 解析器並鎖定建構當下的 document base URL；若 `family`、`src`（完全無法解析或無有效語法）或 descriptor 無效，立即設為 `"error"` 並以 `SyntaxError` reject `loaded`。
  - 合法時初始 `status` 為 `"unloaded"`；收到 `face.load()`、`document.fonts.load()` 或排版／`<canvas>` 2D glyph 命中時啟動載入，沿 `src` 候選順序嘗試（`local()` 走既有 `GetFontUniqueName` IPC，遠端 `url()` 共用 per-renderer `FontResourceCache`、`RequestDestination::Font` 與匿名 CORS）；全部候選皆失敗或無支援候選時轉 `"error"` 並以 `NetworkError` reject `loaded`。
- **`font-display` 逾時與下載狀態分離**：
  - `FaceRuntimeState::Loaded` 以 `display_failed: bool` 將「繪製／`load` 阻塞已逾時（`to_author_face()` 輸出 `AuthorFontDisplayPeriod::Failure`，`StoredFace::is_eligible()` 跳過而不晚換字、不再延遲文件 `load`）」與「底層字型是否載入成功」分開追蹤。晚到解碼仍留存快取並對 Font Loading API 回報 `"loaded"`；逾時後的抓取失敗對被動排版觸發的字型停止嘗試備援 URL 並回報 `NetworkError`（避免 `face.loaded` 永久 pending），對主動呼叫 `face.load()`／`document.fonts.load()` 者（`explicit_load == true`）則繼續遞進剩餘備援 `src` 候選。
- **與文件 `load` 事件互動**：
  - 僅**已掛在 `document.fonts` 上**（CSS-connected 或透過 `add()` 加入且尚未 `delete()`／`clear()`）且正在載入（且尚未進入 `font-display` `Failure` 期間）的 `FontFace` 會延遲文件 `load` 事件。
  - 孤立的 `new FontFace(...).load()` 與尚未 `add()` 的 `BufferSource` `FontFace` 不延遲文件 `load`，也不觸發 `document.fonts` 的 `loading` 事件或重設 `document.fonts.ready`。

### 5. 邊界情況與既有規則同步

- **CSS-connected 條目身分與雙向修改（`2-2A`）**：`WebFontStore::sync_rules` 先以 `Arc::ptr_eq` 比對既有 CSS-connected 面、未命中再退回 `FaceSignature`，空規則時保留 `script_faces` 與 `script_order`；只要對應 `@font-face` 規則仍存在於文件作用中 stylesheet 集合內，`document.fonts` 維持同一 `FontFace` JS 物件身分（`===`）；規則移除（含 `@media` 不再符合）時轉為 disconnected，保留其 `status` 與 `loaded` 且之後可再被 `document.fonts.add()` 加入。
- **巢狀規則 wrapper 指標一致**：透過 JS 修改 CSS-connected `FontFace` 的 descriptor 時，`dom::Cx::replace_document_font_face_rule` 以 COW 遞迴替換作用中 stylesheet（含 `adoptedStyleSheets`）內的 `@font-face`，並直接將存入 `updated_contents` 的同一份 `CssRule` `Arc` 遞迴套用到已物化的 `CssRule` wrapper（階段 2 端對端測試曾抓出重複呼叫 `replace_font_face_in_rule` 導致父層 `@media` wrapper 持有不同 `Arc`、後續 CSSOM 修改無法寫回的問題）。反向於 `crates/dom_api/src/css_style.rs` 的 3 處 `CSSFontFaceRule` 寫入點（`set_css_text`、`set_property`、`remove_property`）當 `new.is_valid() && old.src == new.src` 時同步換指既有 `dom::FontFace` 與 `WebFontStore`（同時刷新 `doc.rules` 維持快路徑）。
- **重複 `add()` 與跨文件 `add()`**：對已在 `FontFaceSet` 中的 `FontFace` 再次呼叫 `add()` 為 no-op（保留原本順序並回傳 `this`）；若試圖將屬於另一份文件的 CSS-connected `FontFace` 加入當前 `document.fonts`，依 CSS Font Loading 3 §4.2 拋 `InvalidModificationError`。
- **無 host 或卸載後文件**：在尚未掛載 `FrameLayout` 或已卸載的文件上操作 `FontFace`／`document.fonts` 不得 panic；`FrameView::release_web_fonts_tree()` 釋放文件時一併釋放 script-added 與孤立的 `BufferSource` runtime 條目並取消無其他等待者的在途請求。
- **整數與邊界安全**：索引遞增、陣列長度與 runtime id 配號一律遵循 `crates/base/README.md`（使用 `SequenceNumber` 與 checked／saturating 運算，不新增 process-global 靜態 counter，不使用 `#[allow]`）。

### 6. GC 與安全性

- 全程零新增 `unsafe`，不改動 `bindings`／`ipc`／`elise`／`sunaba` 安全邊界；`BufferSource` 複製複用 RFC 0169 已審核的 `BufferSourceArg`。
- 新增三個 `GcObject` 型別（`FontFace`、`FontFaceSet`、`FontFaceSetLoadEvent`），所有跨 GC 參考皆以 `Member<T>` 正確實作 trace，無隱藏裸參考或循環 `Rc`/`RefCell`。
- 合併至 `main` 後需於 CI 手動觸發 `gc.yml` 驗證 GC tracing／compaction。

### 測試

- **單元測試與契約測試（階段 1）**：覆蓋 `#[setlike]`（`[Symbol.iterator] === values`、`entries()` 產出 `[v, v]`、`keys()`／`values()` 各自產出 `v`、`forEach` 參數順序 `(v, v, set)`、`.length`、`.name`、descriptor、iterator 行為）、`FontFace`／`FontFaceSetLoadEvent` 建構子、descriptor 讀寫與非法語法處理、`add()`／`delete()`／`clear()` 對 CSS-connected 項目的保護，以及 `loaded`／`ready` Promise 狀態轉換。
- **整合測試（階段 2）**：覆蓋 `BufferSource` 背景解碼（有效與無效緩衝區、建構後立即修改或 detach 來源 buffer）、遠端 `face.load()` 與既有 `FontResourceCache` 去重、孤立 `FontFace` 不阻塞文件 `load` 且載入期間不被 GC 提前回收、CSS-connected 規則增刪與 descriptor 雙向同步、`document.fonts.load()`／`check()`（含 `unicode-range` 與無效 shorthand）、`loading`／`loadingdone`／`loadingerror` 事件順序與 `on*` handler、`font-display` `Failure` 期間不誤拒 `face.loaded`、`<canvas>` 2D 套用 script-added 字型，以及跨文件卸載釋放。
- **WPT、demo 與情境測試（階段 3）**：納入 `css/css-font-loading/` 下通過的 WPT 並重跑受影響的既有 metadata（`.ini`）；擴充 `resources/demo.html` 與對應情境測試驗證實際渲染與 `document.fonts.ready`。
- **Mutation test 與靜態檢查**：每個實作階段對新增／改動邏輯執行 `scripts/test.py mutate`（暫存 `mutants-*.toml` 置於本 RFC 資料夾並於收尾移除，結果記於 `progress.md`）；完成各段後執行對應 crate 測試與 `scripts/sanity.py`，整份完成後執行 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 與 `cargo test --workspace`。

### 分階段（`5A`）

1. **階段 1：`#[setlike]` 基礎建設 + `dom` / `dom_api` / `dom_js` 核心介面**
   - 實作 `#[setlike]` metadata 與 `dom_js` 迭代安裝模組。
   - 新增 `FontFace`、`FontFaceSet`、`FontFaceSetLoadEvent` 與 `Document` 惰性 `fonts` 欄位。
   - 完成建構子、descriptor 驗證與讀寫、`setlike` 集合操作與 `status`／`loaded`／`ready` 狀態機。
   - 補單元測試並跑 mutation test。
2. **階段 2：窄 host 邊界 + `renderer::WebFontStore` 整合與非同步載入**
   - 透過 `FrameLayout`／`FontLoadingHost` 接通 `dom_api` ↔ `renderer`，首度觸及 `document.fonts` 時惰性同步 CSS-connected 規則。
   - 在 `WebFontStore` 整合 script-added `FontFace`、`BufferSource` 背景 `FontDecoder` 解碼、遠端 `face.load()`、`font-display` `Failure` 期間分離、CSS-connected descriptor 反向更新與文件 `load` 延遲條件。
   - 實作 `document.fonts.load()`／`check()`、Promise settle、`loading`／`loadingdone`／`loadingerror` 事件派發、active-loading GC root 與孤立／卸載清理。
   - 補整合測試並跑 mutation test。
3. **階段 3：WPT、demo、情境測試與文件收尾**
   - 擴充 `resources/demo.html`（示範 `new FontFace(..., ArrayBuffer)`、`document.fonts.add/delete` 與 `document.fonts.ready`）並新增情境測試。
   - 於 `tests/wpt/include.txt` 納入 `css/css-font-loading/` 通過的 WPT，重跑並更新受影響的既有 `.ini`。
   - 移除暫存 `mutants-*.toml`，更新 `docs/limitations.md`、`crates/dom/README.md`、`crates/dom_api/README.md`、本 RFC 文件（含 `progress.md`）與 `rfcs/README.md`，執行完整 workspace 驗證。

## 缺點

- `dom` 與 `renderer::WebFontStore` 分別維護 JS 可見狀態與執行期載入狀態，需靠明確的 handle 對應與 delta 同步維持一致，比單層集中存放多一層邊界膠水。
- 為了隔離建構後 JS 修改或 detach buffer，`BufferSource` 在建構當下必須做一次位元組快照拷貝。
- `dom_api`／`dom_js` 需新增 `#[setlike]` 支援，且 `dom` 增加 3 個 GC 物件型別，略微增加 GC trace 維護面與後續 `gc.yml` 驗證需求。
- 由於排除 metric override descriptor、`variant`／`featureSettings`／`variationSettings` 排版支援與 `WorkerGlobalScope.fonts`，涵蓋這些功能的少數 `css/css-font-loading/` WPT 暫時仍會以 `.ini` 記錄預期失敗。

## 理由和其他做法

- **功能範圍（選 `1A`）**：
  - 不選 `1B`（僅唯讀 `document.fonts.ready`／`check()`／`load()`）：無法涵蓋以 `new FontFace()` 與 `add()` 動態載入字型的實際網站與多數 `css/css-font-loading/` WPT。
  - 不選 `1C`（一併納入 `WorkerGlobalScope.fonts`／worker `OffscreenCanvas` Web Font 與 metric override）：範圍倍增，且會觸及 worker fetch 邊界，增加與其他並行工作的交互風險。
- **狀態擁有權（選 `2A`）**：
  - 不選 `2B`（將 `WebFontStore` 下移進 `dom`）：會迫使 `dom`／`dom_api`／`dom_wasm` 全部依賴 `text`，破壞既有分層。
  - 不選 `2C`（無狀態 pull-only `dom::FontFace`）：難以支撐孤立／disconnected `FontFace` 的狀態保存，也不利於無 `FrameLayout` 的單元測試。
- **`setlike<FontFace>` 暴露方式（選 `3A`）**：
  - 不選 `3B`（僅在 `FontFaceSet` 單獨手寫 V8 迭代方法）：會在 `dom_js` 留下一次性特例膠水，日後新增 `setlike<T>` 介面仍需重工。
  - 不選 `3C`（在 `dom_api_macros` 一次做通用 `setlike`／`maplike` backing-storage 與 ES Set 運算產生器）：過度設計，且 `FontFaceSet` 混有 live CSS-connected 規則與客製化 `delete`／`clear` 語意，並不適合套用通用儲存。
- **`BufferSource` 與遠端解碼策略（選 `4A`）**：
  - 不選 `4B`（建構子內於 main thread 同步解碼 `BufferSource`）：違反 CSS Font Loading 3 §2.2 step 7 的非同步語意，大型 WOFF2／CJK 字型會阻塞主執行緒，並打破既有背景解碼不變量。
  - 不選 `4C`（延後到 `face.load()` 或 `add()` 才解碼 `BufferSource`）：違反 CSS Font Loading 3 §2.2 step 7，會讓常見的 `const f = new FontFace("X", buf); await f.loaded;` 永遠停在 pending。
- **分階段切法（選 `5A`）**：
  - 不選 `5B`（2 階段）：把 V8 `#[setlike]`、3 個新 GC 型別、descriptor 驗證與 `WebFontStore` 非同步同步擠在單一階段，diff 與 mutation test 範圍過大。
  - 不選 `5C`（4 階段）：單獨切出 `#[setlike]` 沒有真實介面可掛載，徒增過渡碼與收尾開銷。

不做會怎樣：凡是依賴 `document.fonts.ready`、`document.fonts.load()` 或 `new FontFace()` 載入與量測字型的現代網站（含 `<canvas>` 文字應用）都會缺 API 或退回 fallback 時序，既有依賴 `document.fonts` 的多份跨目錄 WPT 也無法轉綠。

## 先例

- **Chromium / Blink**：
  - 介面與分層：`FontFace`、`FontFaceSetDocument` 與 `FontFaceSetLoadEvent` 對應 Blink 的 `third_party/blink/renderer/core/css/{font_face,font_face_set,font_face_set_document,font_face_set_load_event}.*`；WebFont 資源去重共用 per-renderer cache（對應 `RemoteFontFaceSource` 與 `MemoryCache`），`FontFaceSet` 本身以窄邊界對接字型選擇器與資源生命週期，與 `2A` 一致。
  - `setlike<V>`：Blink 在 `third_party/blink/renderer/bindings/core/v8/iterable.h` 提供通用的 sync iterable mixin（與 `crates/dom_js/src/pairs.rs` 對應的 `PairSyncIterable` 並列），統一安裝 `entries`／`keys`／`values`／`forEach`／`[Symbol.iterator]`，並由 `FontFaceSet` 自行實作 `size`／`has`／`add`／`delete`／`clear`，與 `3A` 一致。
  - `BufferSource` 解碼時機（**刻意不照做之處**）：Blink 歷史上的 `BinaryDataFontFaceSource` 在建構子內於 main thread 同步解碼，與 CSS Font Loading 3 §2.2 step 7 存在已知差異。machopo 已有現成的惰性背景 `FontDecoder` 執行緒，因此 `4A` 直接依規範採非同步背景解碼，避免阻塞主執行緒。

## 已決定的事項

皆於 **2026-12-10** 確認：

1. **`1A`（功能範圍）**：實作 `Window` 端實用 `FontFace`、`FontFaceSet`（`document.fonts`，惰性配置）與 `FontFaceSetLoadEvent` 核心，僅對 JS 暴露（不擴充 `dom_wasm` WIT）。不選僅唯讀子集（`1B`），也不將 `WorkerGlobalScope.fonts`／metric override 綁進本 RFC（`1C`）。
2. **`2A`（狀態擁有權與邊界）**：`dom` 擁有 `FontFace`／`FontFaceSet`／`FontFaceSetLoadEvent` GC 物件與 JS 可見狀態，`renderer::WebFontStore` 維持 `FontResourceCache`、`FontDecoder`、`font-display` 計時器與 `DocumentFontSet` 的單一擁有者，兩側透過 `FrameLayout` 上的窄介面（或子 trait `FontLoadingHost`）以同步呼叫與狀態 delta 溝通。不選把 `WebFontStore` 下移至 `dom`（`2B`）或無狀態 pull-only wrapper（`2C`）。
3. **`3A`（WebIDL `setlike<FontFace>` 暴露方式）**：沿用 `crates/dom_js/src/pairs.rs` 模式於 `dom_api`／`dom_js` 新增最小可複用的 `#[setlike]` helper（安裝 `entries`／`keys`／`values`／`forEach`／`[Symbol.iterator]`，各自保有對應 `.name` 且 `[Symbol.iterator] === values`）；`size`／`has`／`add`／`delete`／`clear` 維持為 `FontFaceSet` 的明確 typed 成員。不選 `FontFaceSet` 一次性手寫膠水（`3B`）或通用 backing-storage 巨集產生器（`3C`）。
4. **`4A`（`BufferSource` 與遠端 `load()` 策略）**：`BufferSource` 於建構子內透過既有 `BufferSourceArg` 立即拷貝快照並送往背景 `FontDecoder` 非同步解碼（初始 `status = "loading"`，不進 URL 快取，失敗以 `SyntaxError` reject `loaded`）；遠端 `src` 字串鎖定建構當下 base URL、初始 `"unloaded"`、共用 `FontResourceCache`；分離 `font-display` `Failure` 繪製期間與下載／解碼成功狀態；僅已掛在 `document.fonts` 上且載入中的字型延遲文件 `load` 事件。不選 main thread 同步解碼（`4B`）或延後至 `load()`／`add()` 才解碼（`4C`）。
5. **`5A`（分階段切法）**：分為 3 個階段——階段 1（`#[setlike]` 與 `dom`／`dom_api`／`dom_js` 核心介面）、階段 2（窄 host 邊界與 `renderer::WebFontStore` 整合／非同步載入）、階段 3（WPT、demo、情境測試與文件收尾）。不選 2 階段（`5B`）或 4 階段（`5C`）。
6. **`1-1A`（`#[setlike]` iterator 原型與迭代游標）**：沿用 `crates/dom_js/src/pairs.rs` 模式，每 realm 快取 `%<Interface>IteratorPrototype%`（繼承 `%IteratorPrototype%`，`[Symbol.toStringTag] = "<Interface> Iterator"`），以私有屬性存 `(target, kind, index)` 並於每步透過 typed member 即時以 index 讀取當下集合。不選弱參照 live 游標清單（`1-1B`）或建立 iterator 時整份快照（`1-1C`）。
7. **`1-2A`（未實作排版的 `FontFace` descriptor）**：`FontFace` 與 `FontFaceDescriptors` 僅暴露已實作排版的 6 個屬性（`family`、`style`、`weight`、`stretch`、`unicodeRange`、`display`），與 `CSSFontFaceDescriptors` 對齊並維持誠實的 feature detection；省略現行 WebIDL 中尚未實作排版的 `featureSettings`、`variationSettings`、`ascentOverride`、`descentOverride`、`lineGapOverride`（`variant` 已自現行規範移除，`sizeAdjust` 屬 `css-fonts-5`）。不選先行驗證保存無排版效果的字串值（`1-2B`）。

於 **2026-12-11** 確認（階段 2）：

8. **`2-1A`（`FontLoadingHost` 邊界掛法）**：在 `dom_api` 定義不含預設空實作的獨立窄 trait `FontLoadingHost`，僅在 `crates/dom_api/src/layout.rs` 的 `FrameLayout` 新增單一預設回 `None` 的 `font_loading(&mut self) -> Option<&mut dyn FontLoadingHost>`，由 `renderer` 的 `Frame` 回傳 `Some(...)`。不選將全部預設 no-op 方法平鋪進 `FrameLayout`（`2-1B`）或跨 `ScriptEngine`／`OpFront`／`dom_wasm` 另開獨立註冊槽（`2-1C`）。
9. **`2-2A`（CSS-connected 規則識別鍵與雙向修改同步）**：沿用 `WebFontStore` 的單調 `face_id`，`sync_rules` 先以 `Arc::ptr_eq` 優先配對、未命中退回 `FaceSignature`；`dom::FontFace` 留存對應 `Arc<FontFaceRule>`，腳本修改 CSS-connected `FontFace` descriptor 時於該文件作用中 stylesheet（含 `adoptedStyleSheets`）以 COW `replace_rule` 回寫並刷新 `CSSFontFaceRule` 與 `WebFontStore`，反方向於 `Cx::set_css_rule` 替換 `CssRule::FontFace` 時同步換指已存在的 `dom::FontFace` 與 `WebFontStore`。不選在 `css::FontFaceRule` 新增全域 `rule_id`（`2-2B`）或放棄雙向回寫（`2-2C`）。
10. **`2-3A`（`load()`／`check()` 的 CSS `font` shorthand 解析與匹配）**：呼叫前先 `update_style`，複用 `crates/css/src/canvas.rs` 的 `css::parse_canvas_font` 與 `crates/text/src/document_fonts.rs` 的 CSS Fonts 4 §5.2 排序；相對值以 `document.documentElement` 的 `ComputedStyle` 為基準，無 root element 時退回 `10px sans-serif`。不選一律固定對照無狀態 `10px sans-serif`（`2-3B`）或另寫獨立 parser／matcher（`2-3C`）。
11. **`2-4A`（事件批次合併與 DOM task 排程）**：在 `FontFaceSetData` 維護 `pending_loading`／`pending_loaded`／`pending_failed` 與單一去重 DOM task 排程旗標；已加入字型開始載入時同步將 `status` 切為 `"loading"`（由 `"loaded"` 切入時遞增 `ready_generation`），同一 turn 批次合併；task 執行時嚴格依 `loading` →（確認仍無載入中字型後設 `status = "loaded"`）`loadingdone` → 非空 `loadingerror` → resolve 當前世代 `ready` Promise 的順序執行。不選每筆各自排 task 且即時 resolve `ready`（`2-4B`）或同步重入派發（`2-4C`）。

## 待決定

- 階段 1、階段 2 實作細節皆已定案並完成落地（無剩餘待決事項）；各階段驗收與檢查紀錄見 `progress.md`。

## 之後的可能

- `WorkerGlobalScope.fonts`（`DedicatedWorker` 與 `SharedWorker`）與 worker 端 `OffscreenCanvas` Web Fonts 支援（複用 `FontLoadingHost` 邊界與既有的 worker `TextContext`）。
- `@font-face` metric override descriptor（`size-adjust`、`ascent-override`、`descent-override`、`line-gap-override`）與 `font-feature-settings`／`font-variation-settings` descriptor 的完整排版與 API 連動。
- Shadow root 內宣告的 `@font-face` 與 `ShadowRoot` scope 字型解析（視規範演進與相容性需求）。
- 在其他 WebIDL 介面（如 `CustomStateSet`、`Highlight`、`HighlightRegistry`）直接複用本 RFC 新增的 `#[setlike]` helper。

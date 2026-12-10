# RFC 0186：`@font-face` Web Fonts

- 開始日期：2026-12-10
- 狀態：✅ 已完成：2026-12-10
- 細節：無
- 進度：`progress.md`（完整驗收項目、測試與 mutation test 結果見該檔）

## 摘要

在 machopo 實作 CSS Fonts Level 4 的 `@font-face` Web Fonts 桌面實用核心（決定 `1A`、`2B`、`3A`、`4A`、`5B`）：在 `crates/text` 以純 safe Rust、零新增外部 crate 實作字型容器解碼與驗證（Raw TTF／OTF／TTC、WOFF 1.0 複用既有 `flate2`、WOFF 2.0 複用既有 `brotli-decompressor`，解碼後設大小上限並以 `read-fonts` 驗證 `unitsPerEm != 0`）；在 `crates/css` 解析與序列化 `@font-face`（`font-family`、`src`［`url()`、`format()`、`tech()` 過濾、`local()`］、`font-weight`／`font-style`／`font-stretch` 單值與範圍、`unicode-range`、`font-display`）並於 `RuleSet` 支援 `@media`／`@supports`／`@layer` 收集，同步於 JS 側暴露 `CSSFontFaceRule`（不擴充 `dom_wasm` WIT）；系統字型維持 renderer main thread 共用的 `FontContext`，每份文件各自持有一份不可變 `Arc<DocumentFontSet>`（帶單調 `doc_fonts_id: u64` 納入 `ResolvedFonts` 與 `ShapeContext` 快取鍵）疊在 `FontSelector` 前方；網路端新增 `RequestDestination::Font`（`RequestMode::Cors`、匿名 `same-origin` credentials），於 renderer 端建立 per-renderer 去重快取（`(url, origin_key)`，隨文件卸載釋放引用）並以惰性背景執行緒解碼，完成後更新 `DocumentFontSet` 並重排重繪 DOM／SVG 文字與 `Window` 端 `<canvas>` 2D。全程純 safe Rust、零新增 `unsafe`、零新增外部 crate、不改 `raster`、`compositor` 或 `viz`，分 4 個階段落地。

## 動機

目前 `docs/limitations.md` 的「Parser 和載入」與「Style」仍忽略所有 `@font-face` 規則，頁面與 `<canvas>` 只能使用系統字型（測試模式僅內建 Ahem 與 Lato）。實際瀏覽現代網站（例如 Google Fonts、Gmail、GitHub 等）時，缺少 Web Fonts 會導致：

1. 圖示字型（Material Icons／Symbols 等）全部退化成缺字方塊或連字純文字。
2. 正文字型改用系統 fallback 後，字寬、行高與斷行位置明顯偏離設計，連帶影響版面量測與 `<canvas>` `measureText()`。

現有架構已具備大部分底座：

- `crates/gfx/src/lib.rs` 的 `gfx::FontData` 已直接攜帶 `Arc<dyn AsRef<[u8]> + Send + Sync>`、`index` 與 `id`，且 tile raster 與 canvas raster 皆位於 renderer process 內，因此無須改動 `raster`、`compositor`、`viz` 或 `viz_platform`。
- `Cargo.toml` 的 `[workspace.dependencies]` 已釘選 `fontique`、`harfrust`、`skrifa`、`read-fonts`、`flate2`、`brotli-decompressor`（以及測試用的 `write-fonts`），不須引入新外部 crate（`Cargo.lock` 僅於 `text` 套件的 `dependencies` 補上兩條既有邊）。
- `crates/css/src/rule_set.rs` 與 `crates/style/src/lib.rs` 已建立 `@keyframes` 的跨 stylesheet 與 `@layer`／`@media`／`@supports` 收集模式，且 `crates/css/src/css_url_data.rs` 已提供相對 URL 解析所需的 `CssUrlData`。
- `crates/renderer/src/canvas_encoder.rs` 已驗證 renderer 內惰性單條背景執行緒與 `style::StylePool` 隔離、完成後以 `MainThreadTask` 回報的模式。
- `crates/renderer/src/render_thread/documents.rs` 與 `crates/dom/src/image.rs` 已建立 per-renderer 去重快取（`ImageCacheKey`）、origin 區隔與文件 unload／discard 釋放引用的慣例。

### 目標

- 支援真實網站普遍使用的 TTF／OTF（含 TTC 檢查）、WOFF 1.0 與 WOFF 2.0 Web Font（含可變字型與 OpenType 連字／圖示字型）。
- 支援 `unicode-range` 子集切分與惰性下載，避免 Google Fonts 這類多語系宣告表一口氣抓下未使用的字集。
- 嚴格以文件為邊界隔離 `@font-face`，同站主頁與 `<iframe>` 不互相污染、也不互相洗掉 shaping 快取，導覽或卸載後可正確回收記憶體。
- 遵循 Fetch／CSS Fonts 4 的 CORS 抓取與 `Sec-Fetch-Dest: font`，並將不可信字型解碼隔離在 sandboxed renderer 的背景執行緒中。

### 不在範圍內（`1A`）

- CSS Font Loading API（`FontFace`、`FontFaceSet`、`document.fonts`、`WorkerGlobalScope.fonts`）與 worker（`DedicatedWorker`／`SharedWorker`）中的 `OffscreenCanvas` Web Font（留作後續 RFC 疊加）。
- Font metric override descriptor（`size-adjust`、`ascent-override`、`descent-override`、`line-gap-override`）。
- `@font-face` 內的 `font-feature-settings` 與 `font-variation-settings` descriptor（元素樣式上的 `font-feature-settings`／`font-variation-settings` 維持既有行為）。
- 舊式或已廢棄格式（EOT、SVG fonts、點陣 OTB）；`dom_wasm` WIT 不擴充 `CSSFontFaceRule`。
- C++ `ots`（OpenType Sanitizer）式完整表重寫：依賴純 safe Rust 容器解碼的嚴格邊界檢查、解壓上限，以及 `read-fonts`／`skrifa`／`harfrust` 的安全讀取與 `unitsPerEm != 0` 過濾。
- CSP `font-src` 強制攔截（`crates/net/src/csp.rs` 目前僅強制 `frame-ancestors`，其餘 subresource directive 尚未啟用）。

### 已解決或縮小的 `docs/limitations.md` 條目

- 已將原「沒有 web font：`@font-face` 忽略」更新為記錄仍缺 CSS Font Loading API（`document.fonts`、`FontFace`）、worker／`OffscreenCanvas` Web Font、shadow root 內宣告的 `@font-face`、metric override descriptor、`@font-face` 內 `font-feature-settings`／`font-variation-settings`、舊格式與 `ots` 重寫消毒（及 `font-style: oblique <angle>` 尚未帶角度）。
- 已於 at-rule 與 CSSOM 規則清單條目補上 `@font-face`、`CSSFontFaceRule` 與 `CSSFontFaceDescriptors`，並更新 DevTools Styles 敘述與 `docs/architecture.md` 的 `FontDecoder` 惰性執行緒／`GetFontUniqueName` IPC／`ActiveFontFace` 說明。

## 設計概要

網頁作者透過標準 CSS 宣告 `@font-face`（可在 `<style>`、`<link rel="stylesheet">`、`@media`、`@supports`、`@layer` 或 `adoptedStyleSheets` 內）：

```css
@font-face {
  font-family: "Inter";
  src: local("Inter Regular"),
       url("/fonts/inter-latin.woff2") format("woff2"),
       url("/fonts/inter-latin.woff") format("woff");
  font-weight: 400 700;
  font-style: normal;
  font-display: swap;
  unicode-range: U+0000-00FF;
}
```

1. 解析階段保留有效的 `@font-face` 規則（缺有效 `font-family` 或 `src` 者無效），並以該 stylesheet 的 base URL（`CssUrlData`）解析相對 `url()`；JS 可透過 `sheet.cssRules` 讀到對應的 `CSSFontFaceRule`（`cssText`、`style` 等；僅對 JS 暴露）。
2. 頁面排版或 `Window` 的 `<canvas>` 2D 量測／繪製文字時，只有當文字樣式的 `font-family` 列表配對到某筆 `@font-face`，且該段文字的 code point 與其 `unicode-range` 有交集時，才會沿 `src` 順序嘗試載入（`local()` 命中即免抓網路；不支援的 `format()`／`tech()` 直接略過；前一個遠端來源失敗或解碼無效時自動退回下一個候選）。
3. 抓取期間依 `font-display` 決定暫時呈現方式（block 期以 fallback 度量保留透明佔位 FOIT，swap 期先以 fallback 字型顯示 FOUT），已觸發抓取的字型會延遲文件 `load` 事件至完成或失敗。
4. 字型於背景執行緒解碼驗證成功後，僅受影響的文件換上新版 `Arc<DocumentFontSet>`（遞增 `doc_fonts_id`），失效對應的 layout／paint 並排程重繪。

## 詳細設計

### 1. 字型容器解碼與驗證（`crates/text`，`2B`）

在 `crates/text` 新增純 safe Rust 的 Web Font 解碼模組（於 `crates/text/Cargo.toml` 複用 workspace 既有的 `flate2` 與 `brotli-decompressor`；`unsafe_code = "deny"`，所有整數運算遵守 `crates/base/README.md`）：

- 入口吃不可變 `&[u8]`（原始下載 bytes），依前 4-byte magic signature 分派：
  - **Raw SFNT／TTC**（`\x00\x01\x00\x00`、`OTTO`、`true`、`ttcf`）：檢查總大小上限（`32 MiB`，`1-2A`；表數／TTC face 數各上限 `256`），直接驗證。
  - **WOFF 1.0**（`wOFF`）：驗證 header（保留欄為 `0`、宣告 `length` 與輸入一致、metadata／private 區塊合法且不重疊，檔尾 metadata 依 WOFF 1.0 §6 `SHOULD` 容許 `0..=3` 個 `0x00` padding byte）、表目錄按 tag 嚴格升冪且無溢位重疊、4-byte 零填充（`1-3A`）、`compLength <= origLength`、逐表以 `flate2` 有界解壓且實際長度精確等於 `origLength`，並重組 SFNT header 與 table directory（重算 searchRange／entrySelector／rangeShift、各表 checksum 與 `head.checkSumAdjustment`）。
  - **WOFF 2.0**（`wOF2`）：依 W3C WOFF File Format 2.0 規範實作 `UIntBase128`／`255UInt16` 讀取、63 個 known table tag 映射、header 保留欄與 metadata／private 區塊驗證、單一字型與 Font Collection（`ttcf` v1／v2 `CollectionHeader`，依 `1-1B` 共用實體 table 偏移並以三組 0 填寫 v2 DSIG 欄，每 face 依 tag 升冪重建 `TableRecord`）、整包 payload 以 `brotli-decompressor` 有界串流解壓並驗證精確消耗完畢、per-face 還原 transformed `glyf` 與 `loca`（含 simple／composite glyph、triplet 座標、bbox stream、instruction stream 與 `head.indexToLocFormat`，禁止共享 transformed `glyf` 卻配不同 `loca`）、per-face 還原 transformed `hmtx`（`flags` 至少省略一組 `lsb`，由重建後的 glyph `xMin` 填補），並重組 SFNT／TTC bytes（統一重算 checksum 與 `head.checkSumAdjustment`）。
- **解碼上限（`1-2A`）**：原始輸入上限 `32 MiB`、解壓後 SFNT／TTC 輸出上限 `64 MiB`、表數量上限 `256`、TTC face 數量上限 `256`；解壓串流一律讀到 `limit + 1` 即中止，絕不盲信 header 的 `totalSfntSize` 直接預配置整塊記憶體。
- **結構驗證（`1-3A`）**：透過 `read-fonts` 驗證表目錄可解析，並確認目標 face（及 collection 各 face 索引可讀）具合法 `head`（`unitsPerEm != 0`，沿用 `crates/text/src/fonts.rs` 的 `font_has_usable_em()`）、`maxp`（`numGlyphs` 可讀）與 `cmap` 表；不因來源 WOFF 1.0 `origChecksum` 或 Raw SFNT 舊 checksum 誤差拒絕有效字型；無效檔案一律回傳結構化錯誤（不 panic），由呼叫端推進到下一個 `src` 候選。

### 2. `@font-face` 解析、`RuleSet` 收集與 `CSSFontFaceRule`（`crates/css`、`crates/style`、`crates/dom`、`crates/dom_api`、`crates/dom_js`）

- 在 `crates/css/src/font_face.rs` 與 `crates/css/src/stylesheet.rs` 新增 `FontFaceRule` 與 `CssRule::FontFace(Arc<FontFaceRule>)`（並於 `parse_descriptor_value()` 先檢查尾端 `!important` 再切 forgiving `src`），解析下列描述子（無效宣告忽略該條描述子而不丟棄整條規則，重複描述子採最後一條有效值）：
  - `font-family`：單一 `<family-name>`（字串或自訂識別字，拒絕 CSS-wide 關鍵字與 generic family 關鍵字）。
  - `src`：forgiving 逗號分隔候選清單（單一項目語法錯誤僅丟棄該項目，全部無效時才整條失效），支援 `url(<string|url>) [format(<string|ident>)] [tech(<keyword>#)]`（夾帶 stylesheet 的 `CssUrlData`）與 `local(<family-name>)`；解析期保留所有語法合法項目於 CSSOM，第 3 階段挑選來源時再依支援清單過濾（`2-3A`）。
  - `font-weight`：`auto`、單值或兩值範圍（`normal`＝`400`、`bold`＝`700`、數值 `1..=1000`，允許反序並保留宣告順序供序列化）。
  - `font-style`：`auto`、`normal`、`italic`、`oblique [ <angle>{1,2} ]`（範圍 `-90deg..=90deg`，允許反序並保留宣告順序）。
  - `font-stretch`（與別名 `font-width` 共用同一描述子槽位、後寫覆蓋前寫，序列化暫維持 `font-stretch`，`2-1A`）：`auto`、單值關鍵字／非負百分比或兩值範圍。
  - `unicode-range`：逗號分隔的 Unicode code point 區間（單點 `U+26`、範圍 `U+0025-00FF`、萬用字元 `U+4??`，驗證 `start <= end <= U+10FFFF`，保留宣告序供序列化並提供排序合併後的區間供匹配；預設 `U+0-10FFFF`）。
  - `font-display`：`auto`、`block`、`swap`、`fallback`、`optional`（預設 `auto`）。
- 在 `crates/css/src/rule_set.rs` 仿照 `ActiveKeyframes` 收集啟用中的有效 `@font-face`（`ActiveFontFace`，隨 `@media`／`@supports` 條件生效，保留 cascade layer 索引與宣告順序）。
- 巢狀 style rule 內繼續維持既有規則（`insertRule` 丟 `HierarchyRequestError`）；頂層與 `@media`／`@supports`／`@layer` 內的 `insertRule` 接受 `@font-face`。
- CSSOM：於 engine-agnostic `dom_api` 宣告 `CSSFontFaceRule`（繼承 `CSSRule`，`type == 5`）與 `CSSFontFaceDescriptors`（繼承 `CSSStyleDeclaration`，複用 `dom::CssStyleDeclaration`、零新 `GcObject`，camelCase 描述子宣告為明確 `attribute` 並補 dashed named 存取子），支援完整讀寫與 `src` 相對 URL 重解析（`2-2A`）；暫不匯出至 `dom_wasm` WIT。

### 3. Per-document `DocumentFontSet` 與 `FontSelector` 整合（`crates/text`、`crates/layout`，`3A`）

- **不可變快照**：在 `crates/text` 新增 `DocumentFontSet`，持有：
  - `id: u64`：由每個 renderer 實例 `WebFontStore` 內的 `base::SequenceNumber<u64>` 供給 `NonZeroU64`（不設 process 全域 `static` 計數器，以守住 process 邊界）；無任何 `@font-face` 的文件不掛載快照（視同 `id = 0`）。
  - 依 ASCII case-insensitive family 名稱分組的 face 清單（維持 `@layer` 與反向宣告序）。每個 face 紀錄：descriptor 範圍（`stretch`、`style`、`weight`）、排序後的 `unicode-range` 切片、唯一 face 識別碼、目前載入狀態（`Unloaded`／`Loading`／`Loaded(Blob<u8>, u32)`／`Failed`），以及有效 `font-display` 渲染階段（`Block`／`Swap`／`Failure`）。
- **Scoped 掛載與快取鍵隔離**：`FontContext` 維持 renderer main thread 共用一份（`crates/layout/src/text.rs` 的 `TextContext`）。進入某份文件的 layout、SVG 文字擷取或 `Window` `<canvas>` 2D 操作時，以 RAII guard 暫時綁定該文件的 `Option<&Arc<DocumentFontSet>>`。`ResolvedFonts` 與 `ShapeContext` 的查詢鍵併入 `doc_fonts_id: u64`，確保同站主頁與 `<iframe>` 交替排版時嚴格隔離且**不**互相清空 shaping 快取；`doc_fonts_id == 0` 時跳過 author 查詢，維持既有熱路徑成本。
- **匹配與待載入觸發**：
  - `FontSelector` 依樣式的 `font-family` 清單逐項比對；遇非 generic 名稱且存在於 `DocumentFontSet` 時，按 CSS Fonts 4 §5.2 的距離演算法（`font-stretch` → `font-style`［含第 3 階段單元測試抓出並修正之 `positive_oblique_distance()`：`target >= 11deg` 時 `0 < max < target` 皆排在 `italic` 之前］→ `font-weight`）選出最佳候選集合（允許多筆同距離且具不同 `unicode-range` 的 face 依反向宣告序串成 segmented fallback，對齊 Blink `CSSSegmentedFontFace`）。
  - 對目標 cluster 檢查 `unicode-range` 交集：
    - `Loaded`：驗證該 `Blob` 的 `cmap` 覆蓋 cluster 後直接回傳 `SelectedFont`（沿用既有 `needs_synthetic_bold()` 與斜體合成規則）。
    - `Unloaded`：將該 face 識別碼記進本次排版借用的 pending 需求清單（交回 `renderer` 發起抓檔，不在 `text` 內直接做 I/O），並依當前 `font-display` 階段決定 `Block`（透明佔位）或退回下一個 fallback family。
    - `Loading`：不重複登記，依 `font-display` 階段處理。
    - `Failed`：略過並繼續下一個 face 或 fallback family。
  - 命中 `local(name)` 候選時，透過 `GetFontUniqueName` IPC（長度上限 256 byte）向 Browser 端 `SystemFontManager` 查詢（首次收到 `local()` 時惰性索引系統字型［含 TTC］的 OpenType `name` ID 4 full name 與 ID 6 PostScript name），並沿用既有 `GetFontFiles` 編號取回 bytes（未掛 `FontDataService` 的測試環境直接掃描記憶體內 `collection`，`3-3B`）。
- **FOIT 透明佔位（`3-1A`）**：在 `text::SelectedFont` 新增 `is_loading_fallback: bool`（納入 shaping 分段與快取鍵），並轉帶至 `layout::RunFont` 與 `layout::SvgTextRun`；`font-display` 處於 `Block` 期時仍以 fallback 字型進行 shaping 與度量計算，DOM 與 SVG 繪製端送出 `PaintOp::DrawGlyphs` 時若為 `true` 則略過（比照 Chrome 保留 `text-decoration`，`SingleLine::glyph_runs()` 維持供 `<canvas>` 2D 立即以 fallback 繪製與量測；不動 `gfx::GlyphRun`、`PaintOp`、`raster`、`compositor` 或 `viz`）。

### 4. 網路抓取、去重快取與背景解碼（`crates/protocol`、`crates/net`、`crates/renderer`，`4A`）

- **`RequestDestination::Font`**：擴充 `crates/protocol/src/network.rs` 的 `RequestDestination` 列舉，於 `crates/net/src/sec_fetch.rs` 映成 `"font"`，並同步補齊 `crates/net`、`crates/browser` 與 `crates/renderer`（含 DevTools `network_agent.rs` 資源型別顯示）的窮舉 match。
- **CORS 抓取**：所有 `url()`（包含 `http(s):`、`blob:` 與 `data:`，`3-4A`）統一走標準 fetch 管線，以 `RequestMode::Cors` 與 `same-origin` credentials 發出（已撤銷的 `blob:` URL 依既有 `blob_urls.is_revoked()` 立即判失敗，不改動 `blob.rs` 內部實作以避開與 `0185` 的衝突）。
- **`FontResourceCache`（per-renderer）**：
  - 鍵值為 `(resolved_url, origin_key)`（tuple origin 或 opaque／無網址文件的 `origin_document` `NodeId`，與 `ImageCacheKey` 一致）。
  - 狀態為 `Fetching`、`Decoding`、`Loaded(fontique::Blob<u8>, u32)`、`Failed`；每筆記錄引用它的文件與 face waiter 清單。
  - 文件導覽離開或 `iframe` 移除 discard 時移除該文件登記，引用歸零的項目連同已解碼 `Blob` 一併移除（已在 `Fetching`／`Decoding` 的結果回來若無 waiter 直接丟棄）。
  - 單筆 `src` 候選下載失敗（網路錯誤、非 2xx、CORS 拒絕、超限）或解碼失敗時，該 face 自動推進到下一個 `src` 候選；全部耗盡才標為 `Failed`。
- **背景解碼執行緒（`3-2A`）**：在 `crates/renderer/src/font_decoder.rs` 新增獨立的惰性單條背景字型解碼執行緒 `FontDecoder`（首次收到待解碼字型時才啟動，與 `style::StylePool` 及 `canvas_encoder.rs` 的 FIFO 佇列隔離，避免互相阻塞）。收到解碼結果後經 `MainThreadTask` 回主執行緒：
  - 更新 `FontResourceCache` 項目狀態與所有等候中的 face 狀態。
  - 替受影響文件重建 `Arc<DocumentFontSet>`（取得新 `doc_fonts_id`）。
  - 標記受影響文件的文字 layout／paint（與相關 `BoxTree` inline 快取）失效，並排程下一個 frame。
- **`load` 事件與 `font-display` timer（`3-5A`）**：已觸發且尚未 settle 的 `@font-face` 請求會延遲該文件的 `load` 事件（未命中的 `unicode-range` 或未被引用的 `@font-face` 不會觸發下載，也不延遲 `load`）；`font-display` 採 Blink 的雙門檻 `100 ms`／`3000 ms`（自觸發抓取起算，`auto` 等同 `block`：`auto`/`block` 3000 ms `Block` → 無限 `Swap`、`swap` 0 ms `Block` → 無限 `Swap`、`fallback` 100 ms `Block` → 至 3000 ms `Swap` → `Failure`、`optional` 100 ms `Block` → `Failure`），透過既有 renderer delayed task 驅動（進入 `Failure` 時立即釋放該文件 `load` 等待，快取端仍正常收尾；支援測試注入縮短逾時）。

### 5. 動態規則更新與 `Window` `<canvas>` 2D 整合

- 當 `<style>` 內容變更、`<link rel="stylesheet">` 載入／`disabled`／`media` 切換、`CSSStyleSheet.insertRule()`／`deleteRule()`／`replaceSync()`／`replace()` 或 `adoptedStyleSheets` 異動導致文件的有效 `@font-face` 集合改變時，重建該文件的 face 索引（沿用相同 descriptor＋`src` 的既有載入狀態或命中 `FontResourceCache`，避免無故重抓閃爍）並配發新 `doc_fonts_id`。
- `Window` 端的 `<canvas>` 2D 在 `measureText()`／`fillText()`／`strokeText()` 呼叫 `TextContext` 時同樣綁定所屬文件的 `Arc<DocumentFontSet>`；未載入字型時觸發下載並依規範當下以 fallback 繪製（不回頭重畫已畫好的點陣圖，之後再次繪製即可使用已載入字型）。
- Shadow tree 依決定 `4-1A` 維持只收集 document scope 的 `@font-face`（外層 document 的規則照常套用並可由 shadow tree 內元素惰性觸發抓取；shadow root 內宣告者暫忽略且不外洩至外層或兄弟元件）。文件導覽（`Frame::show`）、子 frame 取代（`FrameView::show_child`）、子 frame 移除（`FrameView::remove_child`）與 local root 銷毀時，皆經 `FrameView::release_web_fonts_tree()` 與 `release_gone_web_fonts()` 釋放文件狀態並取消孤兒請求。

### 測試

- **第 1 階段（`crates/text`）**：
  - 單元測試覆蓋 Raw TTF／OTF／TTC 驗證、`unitsPerEm == 0` 拒絕、WOFF 1.0 解壓與目錄／重疊／長度不符錯誤、WOFF 2.0 `UIntBase128`／`255UInt16`／known tags／simple & composite `glyf`+`loca` 重建（short 與 long `loca`）／`hmtx` 轉換、截斷資料、整數溢位邊界與解壓總大小上限。
  - 以 repo 既有測試字型與上游 `../third_party/wpt` 內的 `.woff`／`.woff2` 樣本交叉驗證解碼結果可被 `read-fonts`／`skrifa`／`harfrust` 正常載入與 shaping，並跑 mutation test。
- **第 2 階段（`crates/css`、`crates/dom_api`、`crates/dom_js`）**：
  - 單元／整合測試覆蓋全部描述子解析、錯誤容忍、無效規則丟棄、`CssUrlData` 相對網址、`unicode-range` 萬用字元與合併、`@media`／`@supports`／`@layer` 收集、`RuleSet` 快取失效，以及 `CSSFontFaceRule` 的 IDL／`cssText`／`insertRule` 層級限制，並跑 mutation test。
- **第 3 階段（`crates/protocol`、`crates/net`、`crates/text`、`crates/layout`、`crates/renderer`）**：
  - `text` 單元測試驗證 CSS Fonts 4 距離匹配、反向宣告序、`unicode-range` 子集切分、`doc_fonts_id` 隔離（同站兩份 `DocumentFontSet` 交替 shaping 不互相污染且不洗掉快取）與 pending face 回報（含 debug build 快取交叉檢查）。
  - `renderer`／`shell` 整合測試驗證 `RequestDestination::Font` 的 `Sec-Fetch-Dest: font` 與 CORS 拒絕 fallback、同源去重、多候選 `src` 依序 fallback、背景解碼完成後自動重排改變 `getBoundingClientRect().width`、`load` 事件等待、`font-display` 切換、文件卸載回收與 `<canvas>` 2D `measureText()`，並跑 mutation test。
- **第 4 階段（情境、WPT／reftest 與收尾）**：
  - 在 `resources/demo.html` 新增英文的 `#web-fonts-demo` 展示區塊（使用內嵌 `data:` URL 或本地測試資源，不依賴外網）與 `tests/scenarios/` 對應情境測試（可視需要於 macOS 真視窗截圖確認）。
  - 納管上游 `css/css-fonts/` 中適用 `@font-face` 的 WPT 與 reftest 至 `tests/wpt/include.txt`，對照超出範圍（如 `document.fonts`、metric override）的項目加註 `.ini` 或排除。
- **只能靠審查或後續工具補強的項目**：
  - 缺乏類似 C++ `ots` 的完整 OpenType 表語意消毒器，以及上游 WOFF 2.0 惡意位元流的全量 fuzz corpus（後續可為解碼入口獨立加入 fuzz target 納入每週 CI）。

### 分階段（`5B`）

按決定 `5B` 分為 4 個階段，每段開始前先確認該段細部決定，每段皆獨立通過測試與 mutation test：

1. **第 1 階段：字型容器解碼與驗證（純 `crates/text`）**
   - 新增 Raw SFNT／TTC、WOFF 1.0（複用 `flate2`）與 WOFF 2.0（複用 `brotli-decompressor`）純 safe Rust 解碼器、解壓上限與 `read-fonts`／`unitsPerEm != 0` 驗證。
2. **第 2 階段：`@font-face` 解析、`RuleSet` 收集與 `CSSFontFaceRule`**
   - 落地 `FontFaceRule`、全部目標描述子解析與序列化、`CssUrlData` 掛載、`@media`/`@supports`/`@layer` 收集與 JS 側 `CSSFontFaceRule`。
3. **第 3 階段：Per-document 匹配、CORS 抓取與背景解碼管線**
   - 擴充 `RequestDestination::Font`（`protocol`／`net`／`browser`／`renderer`）、實作 `Arc<DocumentFontSet>` 與 `doc_fonts_id` 快取鍵隔離、`FontSelector` 匹配與 pending 回報、`local()` 查詢、`FontResourceCache`（`(url, origin_key)` 去重與卸載回收）、惰性背景解碼執行緒、`load` 事件延遲、`font-display`（含 FOIT 佔位與 timer）以及 DOM／SVG／`Window` `<canvas>` 2D 重排重繪。
4. **第 4 階段：動態規則更新、情境／WPT 納管與文件收尾**
   - 補齊動態 stylesheet／`adoptedStyleSheets`／shadow tree `@font-face` 更新與卸載回收、新增 `about:demo` `#web-fonts-demo` 與情境測試、納管 `css/css-fonts/` 適用 WPT 與 reftest、更新 `docs/limitations.md`／`docs/architecture.md` 與相關 crate `README.md`，並收尾 RFC 文件。

## 缺點

- **自行維護 WOFF 2.0 解碼器（`2B`）**：相較直接引入現成 crate，需在 `crates/text` 維護約數百行的二進位重建程式（`glyf`/`loca` triplet 解碼與 `hmtx` 轉換）；不過 W3C WOFF 2.0 規範自 2018 年起已凍結穩定，不會有持續追蹤規格改版的負擔。
- **快取鍵略增（`3A`）**：`ResolvedFonts` 與 `ShapeContext` 的鍵多帶一個 `u64`（`doc_fonts_id`），且文件每次有新字型載入完成時會產生新 `id`，舊 shaping 項目需等既有雙世代快取自然淘汰。
- **多一條惰性背景執行緒（`4A`）**：有使用 `@font-face` 的 renderer process 會常駐一條低負荷的背景字型解碼執行緒，且回應 bytes 到生效之間多一次 main-thread task 往返（未使用 `@font-face` 的頁面不啟動）。
- **尚未包含 `document.fonts`（`1A`）**：依賴 `await document.fonts.ready` 或 `new FontFace(...)` 主動載入字型的頁面仍無法運作，需待後續 CSS Font Loading API RFC 補上。
- **安全模型差異**：未使用 C++ `ots` 對所有 OpenType 子表做重寫消毒；雖然 `text`、`read-fonts`、`skrifa`、`harfrust` 與 `vello_cpu` 皆為 Rust 實作且位於 sandboxed renderer process 內，若遇到畸形字型造成下游 panic 風險或效能退化，仍須靠解碼驗證與上限防禦。

## 理由和其他做法

- **為什麼範圍採 `1A` 而非 `1B` 或 `1C`**：`1B` 同時納入 `FontFace`／`FontFaceSet`／worker 與 metric override 會大幅拉長周期並引入 GC Promise 集合與 worker `BufferSource` 邊界（鄰近並行開發的 `0185`）；`1C` 拿掉 `unicode-range` 與 `font-display` 則會讓 Google Fonts／Gmail 這類多子集網站一口氣抓回全部語系並互相覆蓋，無法實用。`1A` 是最小可用且完全可向上相容擴充 `document.fonts` 的核心切點。
- **為什麼解碼採 `2B`（零新增 crate）而非 `2A` 或 `2C`**：`2C` 缺 WOFF 2.0 會讓絕大多數現代網站失效；`2A` 需引入外部 WOFF2 crate 並變動 `Cargo.lock`、承擔額外維護與 `unsafe` 審查成本。`Cargo.toml` 既已內建 `flate2` 與 `brotli-decompressor`，採 `2B` 可完全守住純 safe Rust 與 `Cargo.lock` 零變動，並直接掌控解壓大小上限。
- **為什麼隔離採 `3A` 而非 `3B` 或 `3C`**：`3B` 以假 family 名稱寫入共用 `fontique::Collection` 無法回收舊頁與已關閉 `<iframe>` 的字型，且仍須自寫 `unicode-range` 與 `font-display` 層；`3C` 為每份文件複製完整 `TextContext` 會讓多 `<iframe>` 重複系統字型查詢、metrics、`GlyphInk` 與整個 shaping 快取。`3A` 以不可變 `Arc<DocumentFontSet>` 配 `doc_fonts_id` 兼顧嚴格隔離、自然回收與不互洗 shaping 快取。
- **為什麼抓取與解碼採 `4A` 而非 `4B` 或 `4C`**：`4C` 把不可信字型解析放入 Browser process 會擴大攻擊面並違反快取隔離方向；`4B` 在 main thread 同步解碼雖省掉跨執行緒回傳，但面對數 MiB 的 CJK／可變 `.woff2` 會直接造成掉幀。`4A` 沿用 renderer 既有惰性背景執行緒模式，在無 `@font-face` 頁面零成本下避開主執行緒卡頓。
- **為什麼分 4 階段（`5B`）而非 3 階段（`5A`）或 2 階段（`5C`）**：WOFF 2.0 二進位重建高度獨立且適合以 `cargo test -p text` 快速反覆驗證；獨立成第 1 階段可控制每段 diff 與 mutation test 規模，並最早驗證 `2B` 的正確性。

## 先例

- **Chromium / Blink**：核心分層與本 RFC 高度一致——`FontCache` 為 per-thread 共用系統字型與底層字型資料，每份 `Document` 各自持有 `CSSFontSelector`（管理 `FontFaceCache`、`CSSSegmentedFontFace` 與 `version_`），匹配順序依 CSS Fonts 4 `stretch` → `style` → `weight` 與 `unicode-range`。抓取端以 `RequestDestination::kFont` 與匿名 CORS 發出並在 renderer `MemoryCache` 去重，解碼／消毒一律留在 sandboxed renderer process 內（傳統上由 `FontResource::LoadFontData()` 同步呼叫 `ots`＋`zlib`＋`woff2`，近年亦推動 off-thread 背景處理）。主要差異在於 Blink 的 `ShapeCache` 掛在每個 `FontFallbackList` 上且 `CSSFontSelector` 為 Oilpan 可變物件，而 machopo 以不可變 `Arc<DocumentFontSet>` 搭配共用的 `ShapeContext` 鍵中 `doc_fonts_id: u64` 達成等價隔離與無互洗效果；另 machopo 以純 safe Rust 邊界檢查取代 C++ `ots`。
- **Gecko / WebKit**：同樣以文件為單位管理 author `@font-face` 集合、依 `unicode-range` 惰性發起匿名 CORS 請求、支援 WOFF 1.0／WOFF 2.0 與 `font-display` 五種策略。

## 已決定的事項

2026-12-10：

1. **`1A`（功能範圍）**：實作 CSS Fonts 4 `@font-face` 桌面實用核心——解析 `font-family`、`src`（`url()`、`format()`、`tech()` 過濾、`local()`）、`font-weight`／`font-style`／`font-stretch` 單值與範圍、`unicode-range`、`font-display`；支援依字元命中惰性 CORS 抓取、等待已觸發字型再完成 `load`、JS 側 `CSSFontFaceRule`（不擴充 `dom_wasm` WIT），並套用於 DOM／SVG 文字與 `Window` `<canvas>` 2D。暫排除 `document.fonts`／`FontFace`、worker Web Font、metric override descriptor（`size-adjust`／`*-override`）、`@font-face` 內 `font-feature-settings`／`font-variation-settings` 與 EOT／SVG font。不選 `1B`（範圍倍增且鄰近 `0185` worker／`BufferSource` 邊界）與 `1C`（無 `unicode-range` 在多子集真實網站上幾乎不可用）。
2. **`2B`（字型格式與解碼器）**：零新增外部 crate（`Cargo.lock` 僅於 `text` 補上兩條既有相依邊），在 `crates/text` 以純 safe Rust 支援 Raw SFNT／TTC、WOFF 1.0（複用既有 `flate2`）與 WOFF 2.0（複用既有 `brotli-decompressor`），含輸入與解壓大小上限及 `read-fonts`／`unitsPerEm != 0` 驗證（不引入 C++ `ots`）。不選 `2A`（需新增外部 WOFF2 相依並審查維護與 `unsafe`）與 `2C`（缺少 `.woff2` 無法涵蓋絕大多數現代網站）。
3. **`3A`（Per-document 隔離與 `FontSelector` 整合）**：系統字型維持 renderer main thread 共用的 `FontContext`，每份文件持有不可變快照 `Arc<DocumentFontSet>` 疊在 `FontSelector` 前方，以 scoped 方式綁定並把單調遞增 `doc_fonts_id: u64`（無 `@font-face` 為 `0`）併入 `ResolvedFonts` 與 `ShapeContext` 快取鍵，兼顧嚴格隔離、自然回收與多 frame 不互相清空 shaping 快取。不選 `3B`（寫入共用 `fontique::Collection` 無法回收舊頁 family）與 `3C`（每份文件複製完整 `TextContext` 造成記憶體與查詢浪費）。
4. **`4A`（抓取去重、解碼執行緒與快取邊界）**：新增 `RequestDestination::Font`，遠端字型固定採匿名 CORS（`RequestMode::Cors`、`same-origin` credentials）；於 renderer 端維護 per-renderer `FontResourceCache`（依 `(url, origin_key)` 去重並隨文件卸載釋放引用），於 renderer 內惰性背景執行緒執行純 safe Rust 解碼與驗證，完成後經 `MainThreadTask` 回主執行緒重建 `DocumentFontSet` 並觸發失效重繪。不選 `4B`（大顆 CJK／可變 `.woff2` 會阻塞 main thread）與 `4C`（在 Browser process 解碼不可信字型擴大攻擊面）。
5. **`5B`（分階段切法）**：拆為 4 個階段落地（第 1 段純 `crates/text` 容器解碼與驗證 → 第 2 段 `css` `@font-face` 解析／收集與 `CSSFontFaceRule` → 第 3 段 `RequestDestination::Font`、`DocumentFontSet` 與 `renderer` 抓取／快取／背景解碼／`font-display`／DOM 與 `<canvas>` 重排 → 第 4 段動態規則更新、`about:demo`／情境、WPT／reftest 納管與文件收尾）。不選 `5A`（第 1 段同時塞進 WOFF 2.0 與 CSSOM 過重）與 `5C`（兩段粒度過粗）。
6. **`1-1B`（WOFF 2.0 Font Collection 與 Raw TTC）**：同時支援 Raw TTC（`ttcf`）與 WOFF 2.0 Font Collection（`wOF2` 且 `flavor == "ttcf"`，`CollectionHeader` v1／v2，共享實體 table 偏移並重排各 face 升冪 `TableRecord`，v2 的 DSIG 欄位填 `0`），對齊 Chrome 與 W3C WOFF 2.0 §5.4–§5.5（除了單元測試的合成樣本外，第 1 階段亦以 `../third_party/wpt/css/WOFF2/support/` 中的真實 WOFF 2.0 TTC 樣本 `available-002.woff2` 與負面測試 `directory-mismatched-tables-001.woff2` 交叉驗證通過）。不選 `1-1A`（拒絕 WOFF 2.0 Collection 會留下與 Chrome 不一致的例外）。
7. **`1-2A`（輸入與解壓大小上限）**：原始輸入上限 `32 MiB`、解壓後 SFNT／TTC 輸出上限 `64 MiB`、表數量上限 `256`、TTC face 數量上限 `256`；解壓一律以有界串流讀取至 `limit + 1` 即中止，不盲信 `totalSfntSize` 預配置。足以容納完整單一語系 CJK 靜態與可變字型並對齊 repo 既有 64 MiB 上限慣例。不選 `1-2B`（`30 MiB` 易撞大型未切分 CJK 可變字型或 TTC）與 `1-2C`（`64 MiB / 128 MiB` 峰值過寬）。
8. **`1-3A`（容器與 SFNT 校驗鬆緊度）**：對齊 Chrome（`ots`＋`woff2`）與 W3C 規範——容器層嚴格拒絕保留欄非 `0`、宣告長度不符、metadata／private 越界重疊、WOFF 1.0 表未嚴格升冪／重疊／非零 4-byte padding（檔尾 metadata 依 §6 `SHOULD` 容許 `0..=3` 個零位元組補齊）／`compLength > origLength`／解壓長度不符、WOFF 2.0 `totalCompressedSize` 與串流尾端不符／`glyf` 與 `loca` 未成對或 transform 不一致／transformed `loca` 的 `origLength` 不符／`hmtx` transform 條件或串流尾端不符（transformed `hmtx` 的 `origLength` 與 `glyf` 同樣僅作提示，輸出長度由 `maxp.numGlyphs` 與 `hhea.numberOfHMetrics` 決定，對齊 Google `woff2` 與 W3C `tabledata-glyf-origlength-003.woff2`）；重組 SFNT／TTC 時統一重算 table checksum 與 `head.checkSumAdjustment`（不因來源 `origChecksum` 誤差拒絕有效字型）；最後以 `read-fonts` 驗證 `head`（`unitsPerEm != 0`）、`maxp` 與 `cmap`。不選 `1-3B`（強制比對舊 `origChecksum` 易誤拒歷史打包字型）與 `1-3C`（寬鬆放行違規容器）。
9. **`2-1A`（`@font-face` `font-width` 別名）**：`@font-face` 同時接受 `font-stretch` 與 `font-width`（指向同一個 `stretch` 描述子槽位，後寫覆蓋前寫，CSSOM 查詢兩者皆映到同一槽位），序列化鍵名暫維持 `font-stretch` 以與 machopo 既有 `font-stretch` 屬性一致（對齊 Chrome 154 支援與 WPT `css/css-fonts/parsing/font-face-width.html`；日後待通用 CSS `font-width` 屬性一併更名時僅需調整常數）。不選 `2-1B`（忽略 `font-width` 會丟棄新版樣式表寬度範圍）與 `2-1C`（單獨將 `@font-face` 序列化改為 `font-width` 會暫與一般 style 規則不一致）。
10. **`2-2A`（`CSSFontFaceRule.style` 型別與可寫性）**：在 engine-agnostic `crates/dom_api` 新增 `CSSFontFaceDescriptors : CSSStyleDeclaration`（複用 `dom::CssStyleDeclaration`，零新 `GcObject`，camelCase 描述子宣告為明確 `attribute` 便於日後投影至 WIT，並補 dashed `#[named]` 存取子；暫不加入 `dom_wasm` WIT 匯出清單），掛載於 `CSSFontFaceRule.style`（`[SameObject, PutForwards=cssText]`），支援完整讀寫（`cssText`、`length`、`item`、`parentRule`、`getPropertyValue`、`getPropertyPriority` 恆回空字串、`setProperty` 忽略非空 priority、`removeProperty`）與 `src` 相對 URL 重解析。相容 Chrome 網站寫法（`instanceof CSSStyleDeclaration` 與 `rule.style.src`／`fontFamily` 讀寫）且對齊 CSS Fonts 4／5 規範（Firefox 150+、Safari 26+），不汙染 `CSSStyleProperties`。不選 `2-2B1`（複用 `CSSStyleProperties` 會誤露出 `cssFloat` 且不符 `instanceof`）、`2-2B2`（bare `CSSStyleDeclaration` 缺 `rule.style.src` 等屬性存取）與 `2-2C`（唯讀 stub 不符規範且破壞動態修改與 WPT）。
11. **`2-3A`（`src` 的 `format()`／`tech()` 過濾時機與支援清單）**：依 CSS Fonts 4 forgiving 逗號清單解析，單一項目語法錯誤僅丟棄該項目；所有語法合法的 `format(<string> | <font-format>)` 與 `tech(<font-tech>#)` 皆保留於 CSSOM（`tech()` 序列化為 ASCII 小寫），延後至載入挑選時以 `is_supported()` 過濾（對齊 Chrome 與 WPT `font-face-src-{format,tech,list}.html`）。`format()` 支援 `woff2`、`woff`、`truetype`、`opentype`、`collection`（ident 與字串皆可），外加舊版 variable font 僅字串別名 `"woff2-variations"`、`"woff-variations"`、`"truetype-variations"`、`"opentype-variations"`（`embedded-opentype`、`svg` 與未知字串略過）。`tech()` 依 machopo 實際能力（`harfrust` 與已啟用 `png` feature 的 `vello_cpu`）支援 `features-opentype`、`features-aat`、`variations`、`color-colrv0`、`color-colrv1`、`color-sbix`、`color-cbdt`（`palettes`、`color-svg`、`features-graphite`、`incremental` 略過）。不選 `2-3B`（過度保守會跳過真實網站的 `format("woff2-variations")` 與可繪製的彩色字型）與 `2-3C`（解析期即移除不支援項會讓語法合法的 WPT 測項讀回空字串）。
12. **`3-1A`（FOIT `Block` 期透明佔位旗標）**：在 `text::SelectedFont` 新增 `is_loading_fallback: bool`（納入 shaping run 分段與 `ShapeContext`／字詞快取鍵），並轉帶至 `layout::RunFont`（利用 `embolden: bool` 後既有 padding，零結構體增肥）與 `layout::SvgTextRun`；`paint` 端在 DOM 與 SVG 送出 `PaintOp::DrawGlyphs` 時略過 `is_loading_fallback == true` 的區段，比照 Chrome 保留 `text-decoration`，`<canvas>` 2D 經 `SingleLine::glyph_runs()` 維持立即繪製與量測 fallback，不動 `gfx::GlyphRun`、`PaintOp`、`raster`、`compositor` 或 `viz`。不選 `3-1B`（DOM 繪製不走 `gfx::GlyphRun`，徒增欄位雜訊）與 `3-1C`（整段 `TextFragment` 粒度過粗，會把同段系統字一起隱藏）。
13. **`3-2A`（背景字型解碼執行緒）**：在 `crates/renderer/src/font_decoder.rs` 新增獨立的惰性單條背景執行緒 `FontDecoder`（既有 `FontDataService` 位於 Browser process，不可解碼不可信遠端字型）。與 `style::StylePool` 及 `canvas_encoder.rs` 的單一 FIFO 佇列（含阻塞 `wait_ready()`）隔離，避免 head-of-line blocking，未用 `@font-face` 的頁面零執行緒成本。不選 `3-2B`（併入 `CanvasEncoder` 會讓 `toBlob()`、`createImageBitmap()` 與 `.woff2` 解壓互相阻塞且職責混雜）。
14. **`3-3B`（`local()` 系統字型查詢）**：新增長度受限（256 byte）的 `GetFontUniqueName` IPC，對齊 Chrome 與 CSS Fonts 4 §4.3——Browser 端 `SystemFontManager` 首次收到 `local()` 時惰性以 `read-fonts` 索引 `collection` 內已列出字型檔（含 TTC 各 face）的 OpenType `name` ID 4（full font name）與 ID 6（PostScript name），回傳 `(file_number, face_index)` 並沿用既有 `GetFontFiles` 編號機制取回 bytes（安全邊界不變）；無 `FontDataService` 的測試環境直接掃描記憶體內 `collection`。不選 `3-3A`（僅查 family 名稱會 miss `Roboto-Bold` 等名稱且可能誤選不同字重）與 `3-3C`（一律 miss 違反 `1A`）。
15. **`3-4A`（`data:` URL 抓取路徑）**：所有 `url()`（`http(s):`、`blob:`、`data:`）統一走既有 `net` fetch（`crates/net/src/data.rs`）與背景 `FontDecoder` 執行緒，與 machopo 現有 `<img>`、`<link rel="stylesheet">` 慣例一致、零新 `Cargo.toml`/`Cargo.lock` 相依邊，且嚴格維持「所有不可信字型解碼皆在背景執行緒」之單一不變量。不選 `3-4B`（僅為字型另開主執行緒同步特例並增 `renderer` 的 `data-url` 相依邊）與 `3-4C`（仍為非同步卻同時分叉管線並增加相依邊）。
16. **`3-5A`（`font-display` 逾時毫秒值）**：對齊 Chrome `RemoteFontFaceSource` 的雙門檻 `100 ms`／`3000 ms`（自觸發抓取起算，`auto` 等同 `block`：`auto`/`block` 3000 ms `Block` → 無限 `Swap`、`swap` 立即 `Swap`、`fallback` 100 ms `Block` → 至 3000 ms `Swap` → `Failure`、`optional` 100 ms `Block` → `Failure`），以既有 renderer delayed task 驅動，進入 `Failure` 時立即釋放該文件 `load` 等待並讓快取正常收尾；將轉換邏輯抽成純函式並支援測試注入短逾時。不選 `3-5B`（`auto` 映 `swap` 與 Chrome 桌面預設不符）與 `3-5C`（省略 timer 違反 `1A`）。
17. **`4-1A`（Shadow tree 內宣告的 `@font-face` 歸屬策略）**：維持只收集 document scope 的 `@font-face`（外層 document 宣告的規則照常套用於 shadow tree 內元素），暫忽略 `shadowRoot` 的 `<style>`／`<link>`／`adoptedStyleSheets` 內宣告的 `@font-face` 並記錄於 `docs/limitations.md`。接近 Blink 長期僅處理 document scope 的實務行為，零 `FontDescription` 體積與跨 crate 成本，且不破壞封裝性（避免外洩覆蓋 light DOM 或其他元件）；日後補完整 `TreeScope` 隔離時無破壞性變更。不選 `4-1B`（匯入所屬文件會違反 CSS Shadow 封裝並外洩覆蓋同名 family，且需額外維持確定性 shadow tree 順序）與 `4-1C`（需為 `FontDescription.family` 貫穿來源 `TreeScope` 標籤，規模接近獨立 RFC，且 `css/css-shadow/font-face-001..009.html` 皆相依本 RFC 範圍外的 `document.fonts.ready`）。

## 待決定

無（本 RFC 全部 4 個階段的設計決定皆已確認）。

## 之後的可能

- **CSS Font Loading API**：在現有 `DocumentFontSet` 與 `FontResourceCache` 之上補上 `FontFace`、`FontFaceSet` 與 `document.fonts`（`ready`、`load()`、`check()`、`status`、`loading*` 事件）。
- **Worker Web Fonts**：支援 `DedicatedWorkerGlobalScope.fonts`／`SharedWorkerGlobalScope.fonts` 與 `OffscreenCanvas` 載入字型。
- **Font metric override descriptors**：補上 `size-adjust`、`ascent-override`、`descent-override` 與 `line-gap-override` 以降低 CLS。
- **`@font-face` 預設排版特徵**：支援 descriptor 層級的 `font-feature-settings` 與 `font-variation-settings`。
- **解碼器 Fuzzing**：為 `crates/text` 的 WOFF 1.0／WOFF 2.0 解碼入口新增 fuzz target 納入每週 CI。
- **CSP `font-src` 強制檢查**：於 `crates/net/src/csp.rs` 擴充 subresource directive 執行時一併接入 `RequestDestination::Font`。

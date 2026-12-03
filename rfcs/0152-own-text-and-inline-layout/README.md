# RFC 0152：自寫文字引擎與 CSS inline layout，移除 parley 依賴

- 開始日期：2026-12-03
- 狀態：✅ 已完成：2026-12-03（Windows 11，x86-64；四段皆已完成，驗收結果見 `progress.md`）
- 進度和驗收：`progress.md`
- 細節：`details.md`

## 摘要

machopo 原本透過自行維護的 `parley` fork（12 個功能 patch、逾四千行自寫程式碼）處理網頁的文字分析、shaping、快取、inline layout 與瀏覽器 UI／網址列文字。我們移除了 `parley` 依賴與 `patches/parley/`，改由獨立且與 DOM／CSS 無關的底層共用 `text` crate（直接建在零修改的 crates.io 上游 `fontique` 0.13、`harfrust` 0.15、`skrifa` 0.49、`read-fonts` 0.46、`icu_*` 2.3 與 `unicode-bidi` 上）承載字型管理、跨行程字型服務、Unicode 分析、OpenType shaping 與雙層快取及單行排版；網頁的 CSS inline layout 由 `crates/layout` 照 Blink 的分層自寫（`layout::inline`），瀏覽器 UI 單行文字與網址列單行編輯器由 `crates/ui`（`ui::text`、`ui::text_editor::SingleLineEditor`）統一封裝，讓 `crates/shell` 不再直接依賴底層文字引擎。剩餘限制見 `docs/limitations.md`，完整驗收與測試結果見 `progress.md`。

## 動機

現況（2026-12-03，完整盤點見 `details.md`）：

- **三個第三方排版／繪圖 fork 中，`parley` 佔了 99% 的改動量**：對比 `patches/vello/`（0 個功能 patch）與 `patches/taffy/`（僅 1 個功能 patch、不足五十行程式碼），`patches/parley/` 累積了 12 個功能 patch、共逾四千行程式碼改動，上游 `linebender/parley` 仍在 0.x 快速變動期（且有尚未合併的 tab stop #934、軟連字號 #827 等重疊 PR），長期跟上游 rebase 風險極高。
- **fork 裡近 85% 的改動都在 shaping 與文字分析層**：原本以為只拆出 CSS inline layout 就能消掉大半 fork，但盤點 `patches/parley/` 後發現，CSS inline 語意補丁（inline edges、soft hyphens、tab stops、final break、`u32` style index、`FontFamilyIds`）只佔約 15%；真正最龐大、且明言短期不會被上游吸收的 85% 全在 shaping 快取（`0008` layout/word shaping cache 與 `space_reach`，約兩千七百行）、UAX #14 查表斷行（`0009`）、`Arc<ShapedText>` / `GlyphSpan`（`0007`）與 primary font 快速路徑（`0004`）。
- **網頁端本來就已經自己寫了逾四千行 inline layout 邏輯**：`crates/layout/src/text.rs` 已自行實作空白摺疊、`text-transform`、bidi 控制字元插入、inline box 切片、`vertical-align`、`text-overflow`、`FloatBands` 與 line placement，卻仍得透過 `parley::TreeBuilder` 與 `parley::Layout` 轉換一層，且受限於 `parley` 的資料模型（無法直接做 `InlineBreakToken`、bidi 拆段 inline box、跨元素 kerning 或精細字型快取回收）。
- **瀏覽器 UI／shell 對 `parley` 的需求很窄**：只有 `crates/ui/src/text.rs` 的單行 label（供分頁列、側邊欄、sad tab、popup 氣泡、`<select>` 選單使用）與 `crates/shell/src/omnibox.rs` 的單行網址列輸入框（`PlainEditor`），完全不用任何 fork patch；若單獨為網址列保留 crates.io 原版 `parley`，又容易與 `vello` / `layout` 釘著的 `skrifa`、`read-fonts`、`icu_*` 版本打架導致重複編譯兩套 Unicode 資料表。
- **底層硬骨頭原本就是獨立上游 crate**：OpenType shaping（`harfrust`）、字型表與度量（`read-fonts`、`skrifa`）、系統字型枚舉（`fontique` 0.13，原生對應 `read-fonts` 0.46）、Unicode 屬性與斷行／分詞（`icu_properties`、`icu_segmenter`、`icu_normalizer`）全數已在依賴樹中，真正缺的只有 Bidi（`unicode-bidi`）、Script／Emoji 掃描器、我們自己的 `FontSelector` / `LineBreaker` 與單行 UI 編輯器。

**目標**：

1. 徹底移除 `parley` 依賴、`wusyong/parley` fork、`patches/parley/` 與 `third_party.toml` 的 `[parley]` pin。
2. 改用 crates.io 零修改的上游 `fontique`（0.13）作為系統字型發現層，將原本 2 處 `fontique` 小修改（過濾 `em=0` 字型、控制字型 blob 快取生命週期）收進我們自己的 `text` crate。
3. 在 `crates/layout` 建立結構對齊 Blink（`InlineItem`、`Arc<ShapedText>`、`LineBreaker` 預留 `InlineBreakToken`）的 CSS inline layout，與現有 `taffy` 邊界解耦。
4. 行為上以**等價替換、零退步**為核心驗收標準：完整保留現有 word shaping cache、UAX #14 快速斷行表與各項 debug 交叉檢查及效能計數，全數通過既有 `layout` / `ui` / `shell` 測試、reftest、情境測試與 WPT。

**不在範圍內**：

- 重寫或移除 `taffy`（僅 1 個小 patch，待未來做 fragmentation／直排時再獨立評估）與 `vello`（0 個功能 patch）。
- 自寫三平台作業系統字型發現（CoreText / DirectWrite / fontconfig）：繼續使用上游 `fontique`。
- 在這份 RFC 裡一次實作新 CSS／互動功能：`writing-mode` 直排、Layout Fragmentation（multi-column / `@page`）、`@font-face` Web Font、網頁內滑鼠拖曳選取／IME／`contenteditable` 編輯、`ex`/`ch` 長度單位、strut、`<br>` 行高調整等（皆留待後續獨立 RFC；唯有因新引擎模型更正確而自然修好的項目才逐條收編）。

與這份 RFC 相關的 `docs/limitations.md` 項目：
- 「Layout」的「Inline box」最後一條：「parley 是我們 fork 的 `machopo` 分支，上游的 main 加上我們的修改；修改還沒送上游」（做完時移除）。
- 「Layout」中源於 parley 限制的項目（如 `overflow-wrap: break-word` 在 `word-break: keep-all` 下不斷行、跨元素 kerning、軟連字號與強制換行邊界、`white-space: pre-wrap` 行尾空白進 min-content 等）：依第 2 段實作後自然修好者逐條更新或移除，其餘維持現狀。

## 設計概要

對使用瀏覽器與網頁的人：
- 網頁文字排版、雙向文字（RTL／Bidi）、`<canvas>` 與 `<svg>` 文字、工具列／側邊欄／下拉選單文字、以及網址列輸入（游標、滑鼠拖曳選取、按詞刪除、剪貼簿、中文／日文 IME 預編輯與候選窗定位）維持原本的顯示與操作體驗，不出現退步；部分過去受限於 parley 的換行或字距邊界行為會自然貼近 Chrome。

對改 machopo 的人：
- 不再需要同步或 rebase `../third_party/parley`；調整文字分析、字型選擇、shaping 快取或 CSS inline layout 全都在 machopo 本身 repo 內完成與測試。
- 層次清楚對齊 Chromium：
  - 新的 `text` crate（位於 `crates/`，與 `gfx`、`base` 同層，兩側共用）：字型管理與跨行程 `FontService` 資料結構、Unicode 文字分析、`harfrust` shaping 與快取、單行文字排版與幾何查詢；
  - `crates/layout`：CSS inline formatting context（`InlineItems`、`LineBreaker`、`InlineLayoutAlgorithm`、`FloatBands`、`vertical-align`、`text-overflow`、`canvas_text`、`svg_text`）；
  - `crates/ui`：單行 UI 文字繪製（`ui::text`）與單行純文字編輯器（供 `crates/shell/src/omnibox.rs` 使用）。

## 詳細設計

### 1. Crate 切分與邊界

維持 `scripts/sanity.py` 的嚴格分層（已決定的事項第 1 條）：
- 新增 `text` crate（加入 `crates/` 與 workspace `Cargo.toml`），只依賴 `base`、`gfx`、`fontique`、`harfrust`、`skrifa`、`read-fonts`、`icu_properties`、`icu_segmenter`、`icu_normalizer`、`unicode-bidi`、`rustc-hash`、`smallvec`、`tracing`；**絕不依賴** `dom`、`css`、`computed_style`、`taffy`、`browser` 或 `ui`。
- `scripts/sanity.py`：
  - `UI_DEPENDENCIES` 為 `{"base", "gfx", "compositor_paint", "text", "taffy"}`（`ui` 的單行編輯器直接透過 `text` 封裝轉出的 `prev/next_{grapheme,word}_boundary` 查詢字界，不直接拉入 `icu_segmenter`）。
  - `text` 如同 `gfx`，同時供 browser 側（`ui`、`browser` 的 `FontDataService`）與 renderer 側（`layout`、`renderer`）使用；`crates/shell` 僅透過 `ui::text` 與 `ui::text_editor` 操作 UI 文字，無需直接依賴 `text`（已決定的事項第 12 條）。

### 2. `text` crate 核心設計

對齊 Chromium 的 `//third_party/blink/renderer/platform/fonts/` 與 `shaping/`：

- **字型層（零 fork 上游 `fontique 0.13`）**（已決定的事項第 2 條）：
  - 封裝 `fontique::Collection` 與 `fontique::SourceCache` 成為 `FontContext`（對齊原本分散在 `crates/layout/src/text.rs`、layout 字型服務模組、`crates/ui/src/text.rs` 的字型初始化與測試字型設定）。
  - **`em=0` 過濾**：取代原 fork `0003`，在 `FontSelector` 載入或比對字型時以 `read-fonts` 檢查 `head().is_ok_and(|h| h.units_per_em() > 0)`，無效者快取記為略過並繼續下一個候選或 fallback；同時在字型註冊入口與 `SystemFontManager` 一併過濾。
  - **字型 blob 穩定性**：不盲目觸發 `fontique::SourceCache::prune()`（原本 `machopo` 從未主動呼叫，且 sandboxed renderer 的 `ServedFonts` 使用 `SourceKind::Memory(Blob)`），由 `text` 自己的字型表持有穩定 `FontId` 與 `Blob`，取代原 fork `0008` 對 `fontique/src/source_cache.rs` 的改動。
  - **字型選擇（`FontSelector`）與別名快取（`FontFallbackMap`）**：整合原 fork `0004` 的 primary font 快速路徑（第一個有 charmap 的字型若完整涵蓋當前 cluster 即直接採用，debug build 交叉比對完整 query）、`FontFallbackMap` 預先解析的 `FamilyId` 清單（取代原 fork `0010`/`0011`，並一併收進原本在 layout 的 `font_families.rs` 的 Blink `AlternateFamilyName`、Linux metric-compatible 別名與 Chrome 預設 generic family 映射至 `crates/text/src/font_families.rs`，以 `text` 自有的 `FontFamily`／`GenericFamily` 型別對外提供，已決定的事項第 7 條）、variation selector（VS15 / VS16）、default ignorables 與 synthetic bold / oblique 判斷。
  - **Browser 字型服務（`FontService`）**：把原本在 layout 的 `font_service.rs` 的 `SystemFontManager` / `ServedFonts` 抽象移入 `crates/text/src/font_service.rs`；`crates/browser` 直接依賴 `text` 取用 `SystemFontManager` 與 `SystemFonts`，不再透過 `renderer` 轉匯出（已決定的事項第 6 條）。

- **文字分析層**（已決定的事項第 3 條）：
  - **Bidi（UAX #9）**：依賴 crates.io `unicode-bidi`（`default-features = false`，關閉 `hardcoded-data`），以現有 `icu_properties` 實作 `BidiDataSource`（零重複資料表，與 `dom` 的 `dir="auto"` 嚴格同 Unicode 版本）。純 LTR 且無 bidi 控制字元的段落走 O(n) fast path 直接略過 `unicode-bidi`。
  - **Script Run 切分（UAX #24）**：直接建在 `icu_properties::props::ScriptWithExtensions` 上（~150 行，含配對括號繼承，對照 Blink `ScriptRunIterator`）。
  - **Emoji 序列偵測（UTS #51）**：直接建在 `icu_properties`（`Emoji`、`EmojiPresentation`、`EmojiModifier`、`EmojiModifierBase`、`ExtendedPictographic`、`VariationSelector`、`RegionalIndicator` 與 ZWJ）上（~120 行，對照 Blink `SymbolsIterator`），確保 emoji 序列（含膚色、ZWJ、國旗、keycap）落入單一 run 與 emoji 字型。
  - **斷行機會（UAX #14）**：沿用 `icu_segmenter::LineSegmenter`，將原 fork `0009` 的 `line_table.rs`（U+0000–U+017F、U+2000–U+203F 查表＋越界回退 ICU4X＋debug 整段比對）搬入 `text`。
  - **Grapheme / Word 邊界（UAX #29）**：包裝現有 `icu_segmenter`，供單行編輯器與 `text-transform: capitalize` 按需呼叫（網頁排版預設不算 word boundaries，維持原效能優化）。

- **Shaping 與快取層**：
  - 呼叫 `harfrust 0.15` 對每個 `(font, size, script, direction, features, variations)` item run 做 shaping，讀取 `skrifa 0.49` 的字型度量（ascent / descent / leading / x-height / synthetic oblique）。
  - 輸出不可變的 `Arc<ShapedText>` 與輕量切片 `GlyphSpan`（搬回原 fork `0007`，對照 Blink `ShapeResult` / `ShapeResultView`），支援延遲解出 cluster 與零配置遍歷 glyph。
  - 將原 fork `0008` 的兩層快取完整搬入 `text`：
    1. **Paragraph / Layout 級快取**（相同文字、scale、shaping 屬性、inline object／edge 位置直接命中）；
    2. **Word 級快取＋`space_reach` 跨空白 OpenType 規則分析**（對照 Gecko `gfxShapedWord`，只在安全條件下以字為單位快取；debug build 保留整段 shaping 逐位比對 `same_shaping`）。
  - 提供單行排版函式 `shape_line`（支援 LTR/RTL、字級、粗體／斜體、features/variations、tracking）與單行 cluster 幾何查詢（byte offset ↔ visual x 座標、視覺選取區段清單），直接服務 `crates/ui`、`crates/layout/src/canvas_text.rs` 與 `crates/layout/src/svg_text.rs`。

### 3. `crates/layout` 的 CSS Inline Layout

對齊 Blink 的 `core/layout/inline/`（實作於 `crates/layout/src/inline.rs` 與 `crates/layout/src/text.rs`）：

- **輸入準備（`PreparedItem`）**：
  - 沿用 `crates/layout/src/text.rs` 既有的空白摺疊、`text-transform`、bidi 控制字元處理，直接產出帶 `u32` 索引（無 65,536 上限，取代原 fork `0012`）的扁平邏輯 `PreparedItem` 串列：`Text`、`OpenTag`（inline 起始 margin/border/padding）、`CloseTag`（inline 結束邊緣）、`Atomic`（佔 `U+FFFC`、延遲排版）、`OutOfFlow`、`Float`、`ForcedBreak`（已決定的事項第 9 條）。
  - 不再經過 `parley::TreeBuilder` 重複推送樣式與字串複製。
- **斷行器（`LineBreaker` 與 `Copy` `InlineBreakToken`）**：
  - 原生實作 CSS 斷行規則：`white-space` / `text-wrap-mode`、`word-break`、`overflow-wrap`、`tab-size` 動態 `tab_advance`（取代原 fork `0005`）、`hyphens` 軟連字號與連字號 advance（取代原 fork `0006`）、`OpenTag`/`CloseTag` 黏附前後內容（取代原 fork `0001`）、結尾強制換行不生空行（取代原 fork `0002`）、hanging whitespace、行首縮排 `text-indent`，並強制軟斷行落在 `is_grapheme_start()`。
  - 透過輕量可 `Copy` 的 `InlineBreakToken` 與 `FloatTrial` 直接與 `FloatBands`／`AtomicInlines` 協作（每行查詢可用寬度、放置 inline float，重試回捲零 heap 複製；已決定的事項第 8 條），同時預留未來 fragmentation 擴充形狀。
  - 提供 `compute_content_widths`（min-content / max-content 寬度，維持「只問寬度時不斷行」的快速路徑與既有計數）。
- **行盒建構（`InlineLayout` / `LineBoxMetrics`）**：
  - 對每行做 UAX #9 L2 視覺重排、`text-align`（含 `justify` 與 `text-align-last`）、CSS 2 §10.8 與 CSS Inline 3 §4.2.3 獨立對齊子樹 `vertical-align` baseline 計算與 `text-overflow: ellipsis` 截行，直接產出既有的 `LineFragment`、`TextFragment`、`InlineBoxFragment`、`AtomicInline`（下游 `paint` 與 `layout/geometry` 零結構變動）。

### 4. `crates/ui` 單行純文字編輯器與 `omnibox` 遷移

取代 `crates/shell/src/omnibox.rs` 原本使用的 `parley::PlainEditor`：
- 在 `crates/ui` 新增 `text_editor` 模組（`SingleLineEditor`，對齊 Chromium `gfx::RenderText` 單行編輯狀態），內部持有：
  - 單行 `String`、`anchor` / `focus` byte offset、選取文字切片、`Option<Range<usize>>` 的 IME compose 區間，以及快取的單行 `text::ShapedLine`。
  - 操作方法完整覆蓋 `crates/shell/src/omnibox.rs` 的全部能力：插入／取代選取、依視覺順序（Bidi 混排，已決定的事項第 11 條）按字元／按詞（UAX #29，已決定的事項第 13 條）／到行首行尾移動與選取、按邏輯順序按字元／按詞 Backspace 與 Delete、全選、滑鼠點擊定位與拖曳／Shift 擴張選取、IME `set_compose` / `clear_compose` / `raw_compose`、`cursor_geometry`、`selection_geometry`、`compose_geometry` 與 `ime_cursor_area`（含 RTL 混排的視覺選取區段與連字游標切分）。
- `crates/ui/src/text.rs` 以 `LabelStyle`／`TextLine` 封裝單行文字量測與繪製（呼叫 `text::shape_line`），同步遷移 `crates/shell/src/popup_menu.rs`（支援 RTL 與粗體）、`popup_bubble.rs`（粗體標題）、`tab_strip.rs`、`sidebar.rs` 與 `sad_tab.rs`；`crates/shell` 脫離對底層文字 crate 的直接依賴。

### 測試

完整測試、對拍與突變測試結果見 `progress.md`：
- **從原 fork 搬回的專屬測試與黃金測試**：`crates/text/tests/it/` 涵蓋字型（`fonts.rs`、`font_service.rs`）、文字分析（`analysis.rs`）、雙層快取與 `write-fonts` 合成字型（`shape_cache.rs`、`shape_words.rs`、`shape_words_space.rs`）、單行排版與幾何（`line.rs`）及 14 組零外部依賴黃金測試（`shaping_golden.rs`，已決定的事項第 14 條）；`crates/layout/tests/it/` 保留 `line_breaks.rs`、`text_words.rs` 與既有 inline／float／table／SVG／canvas 整合測試；`crates/ui/src/text_editor.rs` 測試 Bidi 視覺移動、UAX #29 分詞、連字游標與 IME preedit。
- **Debug 交叉檢查（延續既有防線）**：
  - `text` 的 word/layout shaping cache 在 debug build 保留整段 shaping 逐位比對；
  - UAX #14 快速斷行表在 debug build 保留與 ICU4X 整段斷行比對；
  - `FontSelector` 的 primary font fast path 在 debug build 保留與完整 query 比對。
- **效能與工作量守門**：維持 `LayoutUpdate::lines_broken`、`lines_broken_for_fragments`、`BoxTreeUpdate::font_family_names` 與 shaping cache 命中計數測試；`scripts/bench/speedometer/categories.py` 改以 `"text"` 對應 `text` crate 並將 `layout::inline` 歸入文字類（已決定的事項第 15 條）。
- **像素、規範與視窗回歸**：`cargo test --workspace`、reftest、相關 WPT 套件、headless 與 `--window` 情境測試（含截圖檢視與真視窗手動確認），以及第 1 至 3 段各自建立的 `mutations-stage{1,2,3}.toml` 突變測試。

### 分階段

按原規劃分 4 段實作並全數完成（實作進度與每段細節見 `progress.md`）：

1. **第 1 段：`text` crate 完整實作與對拍驗證** — 建立 `text` crate，完成字型層、文字分析、`harfrust` shaping 與雙層快取、單行 `shape_line` 及與舊 `parley` 的 14 組對拍驗證。
2. **第 2 段：網頁與 Browser 字型側整體切換（`crates/layout`＋`crates/browser`）** — 完成 `layout::inline` 並將 `layout`、`renderer`、`browser` 切離 `parley`，完成 reftest 與相關 WPT 對拍。
3. **第 3 段：瀏覽器 UI 側整體切換（`crates/ui`＋`crates/shell`）** — 完成 `ui::text` 與 `ui::text_editor::SingleLineEditor`，切換全部瀏覽器 UI 元件與 `omnibox`，完成 headless、`--window` 情境與手動視窗確認。
4. **第 4 段：移除 `parley` fork 與收尾** — 將 `parley_parity` 轉為黃金測試、重新命名 `layout` 測試、徹底移除 workspace／`third_party.toml`／`patches/parley/`／`sanity.py`／`speedometer` 中的 `parley` 殘留，驗證 `Cargo.lock` 與 `crates/browser/fuzz/Cargo.lock` 單一版本去重並更新全庫文件。

## 缺點

- **自有程式碼增加**：原本放在 fork 裡的約三千五百行快取與斷行表搬回 repo，加上新寫的文字分析、font fallback、`LineBreaker` 與單行編輯器，workspace 增加約六千行 Rust 程式碼（但跨 repo 維護總量更少，且徹底消滅了上游 rebase 成本）。
- **需自行維護文字細節邊界**：font fallback 的 variation selector（VS15/VS16）、default ignorable、emoji 序列與複雜腳本邊界（如阿拉伯文／天城文／高棉文 cluster 切分）若遇到新邊界案例，須由我們在 `text` 或 `layout::inline` 裡補測試修正，無法直接等上游修好。
- **依賴樹收斂**：第 1 至第 3 段過渡期暫時並存兩套字型／shaping 依賴；第 4 段移除 `parley` 後，`Cargo.lock` 與 `crates/browser/fuzz/Cargo.lock` 已全面收斂為單一版本（`fontique 0.13.0`、`harfrust 0.15.0`、`skrifa 0.49.0`、`read-fonts 0.46.0`、`icu_* 2.3.0`、`unicode-bidi 0.3.18`）。

## 理由和其他做法

完整選項比較表見 `details.md` 的「頂層設計選項比較」；此處摘錄關鍵取捨：

- **為何不「只自寫 CSS line breaker、保留 `parley_engine` 做 shaping」**：`patches/parley/` 中 85% 的程式碼（`0008` 快取 2,748 行＋`0009` 斷行表 744 行）都在 `parley_engine` 的 shaping 與分析層；只寫 line breaker 幾乎無法減少 fork 負擔，反而兩頭落空。
- **為何不「留著 crates.io 原版 `parley` 只給 `omnibox` / `ui` 用」**：`ui` 與 `shell` 只有單行 label 與一個單行 URL 輸入框；為了它們留整套 `parley` 家族容易跟 `vello` / `text` 釘的 `skrifa`、`read-fonts`、`icu_*` 版本不一致造成重複編譯與 0.x 升級稅，且自寫單行編輯器僅約 250–350 行，日後還能替網頁 `<input>` 鋪路。
- **為何不「連 `fontique` 也自己重寫」**：三平台系統字型 API 與 fontconfig 規則繁雜，`fontique` 0.13 已穩定且版本與我們對齊，僅有的 2 處小改動都能乾淨收進 `text` 零 fork 處理。
- **不做會怎樣**：`parley` fork 與上游的距離會隨上游 0.x 重構與 #827 / #934 合併持續擴大，每次跟上游都得重新處理數千行衝突，且網頁排版長期受限於非瀏覽器設計的 `TreeBuilder`／`Layout` 模型。

## 先例

- **Chromium（Blink ＋ Views）**：Blink 不使用通用 UI 文字排版庫，而是在 `//third_party/blink/renderer/platform/fonts/shaping/` 直接建在 HarfBuzz＋ICU＋`SkFontMgr` 之上（`HarfBuzzShaper`、`ShapeResultView`、`NGShapeCache`、`ScriptRunIterator`、`SymbolsIterator`、`LazyLineBreakIterator`），在 `//third_party/blink/renderer/core/layout/inline/` 實作 `InlineNode`、`InlineItemsBuilder`、`LineBreaker`、`InlineLayoutAlgorithm`；UI 文字與單行編輯放在 `//ui/gfx/render_text` 與 `//ui/views/controls/textfield`。我們照做這個分層，並讓 `text` 同時供應網頁與 UI 的底層 shaping。
- **Servo / Firefox**：Bidi 皆採用成熟 UAX #9 實作（Servo 使用 `unicode-bidi`），搭配 HarfBuzz（`harfrust`）與自家 CSS inline layout，不透過第三方通用富文本庫轉接 CSS inline 規則。
- **machopo 內部**：[RFC 0007](../0007-gpu-raster/README.md) 與 [RFC 0089](../0089-dom-replacement/README.md) 的分階段等價替換節奏，以及 [RFC 0092](../0092-taffy-parley-forks/README.md) 驗證過的字型別名快取與工作量計數方法。

## 已決定的事項

2026-12-03（使用者逐條確認）：

1. **新增獨立底層 `text` crate，CSS inline layout 留 `crates/layout`，單行 UI 編輯器放 `crates/ui`（決策 1：A）**：`text` 定位同 `gfx`、`base`，不含 DOM/CSS/taffy 依賴，承載字型管理、`FontService`、文字分析、`harfrust` shaping 與快取、單行 `shape_line` 與幾何查詢；`crates/layout` 實作 CSS inline layout；`crates/ui` 實作單行文字繪製與網址列單行編輯器（`UI_DEPENDENCIES` 最終將 `parley` 換為 `text`）。不選全部寫進 `crates/layout`（B：會破壞 `ui` 獨立邊界或被迫維護兩套 shaper），也不選把通用多行斷行器塞進 `text`（C：會重蹈 `parley` 抽象滲漏與轉換稅覆轍）。
2. **全面改用 crates.io 零修改上游 `fontique`（0.13），徹底移除 `parley` fork（決策 2：A）**：將原 fork `0003` 的 `em=0` 字型過濾移至 `text` 的 `FontSelector` 與字型註冊／`FontDataService` 入口；字型 blob 快取生命週期由 `text` 自管（不再需要改 `fontique::SourceCache`）。不選為了 7 行過濾保留迷你 `fontique` fork（B：維護成本不划算），也不選現在自寫三平台字型後端（C：投資過大且非痛點）。
3. **Bidi 採用上游 `unicode-bidi`（關閉 `hardcoded-data`，以既有 `icu_properties` 實作 `BidiDataSource`）；Script（UAX #24）與 Emoji（UTS #51）建在現有 `icu_properties 2.3` 上自寫（決策 3：A）**：純 LTR 段落走快速掃描跳過 `unicode-bidi`；UAX #14 斷行沿用 `icu_segmenter`＋原 fork `0009` 快速查表。不選全自寫 UAX #9（B：邊界極多且驗證成本高），也不選另拉內建獨立 Unicode 資料表或 `parley_*` 子 crate（C：資料表重複且無法徹底解耦 `parley`）。
4. **採「架構一步對齊 Blink、目標鎖定等價替換、自然變好的逐項收編」並分 4 段落地（決策 4：A）**：內部採用 `InlineItem`、`Arc<ShapedText>`、`LineBreaker`（預留 `InlineBreakToken`）與跨元素 shaping，不刻意重現 parley 的舊 quirk（不選 B），也不把無關的新 CSS／互動功能打包進來膨脹範圍（不選 C）；分 4 段逐步切換並於第 4 段徹底刪除 `parley` 與 `patches/parley/`。

第 1 段（2026-12-03 確認）：

5. **第 1 段專注建置與驗證 `text` crate，不在過渡期寫雙 `FontContext` 膠水（決策 1.1：A）**：因原 fork 內建 `fontique 0.12` 與上游 `fontique 0.13` 型別不同，第 1 段先獨立完成 `text` crate 並以搬回測試、新單元測試、mutation test 與對拍現有 `parley` 的交叉測試驗收；第 2 段一次切完網頁／Browser 字型側（`crates/layout`＋`crates/browser`），第 3 段一次切完 UI 側（`crates/ui`＋`crates/shell`）。不選在第 1 段先切部分單行呼叫端（B：會迫使 `layout::TextContext` 與 `ui::TextContexts` 在過渡期各維護兩份 `FontContext` 與雙餵 `ServedFonts`，之後又全數刪除）。
6. **`crates/browser` 直接依賴 `text` 取得 `SystemFontManager` 與 `SystemFonts`（決策 1.2：A）**：`text` 如同 `gfx` 與 `base` 屬兩側共用底層、不依賴 `protocol`；第 2 段切換後 `crates/browser/src/font_data_service.rs` 直接使用 `text`，拿掉 `crates/renderer` 對字型服務的轉匯出。不選繼續經 `renderer` 轉手（B：多餘間接層且讓 Browser 字型服務看似依附在 `renderer` 下）。
7. **將 `FontFallbackMap` 與 Chrome 字型別名／metric-compatible／預設 generic family 映射表一併收進 `text` crate（決策 1.3：B）**：在 `text` 定義獨立的 `FontFamily`／`GenericFamily` 型別，把全部字型查詢、快取與別名解析集中在同一個 crate 裡管理（`ui` 查 `SystemUi` 可直走或免別名查詢，`layout` 僅做輕量 `computed_style::FontFamily` 轉換）。不選把別名表拆留在 `crates/layout`（A：字型查詢邏輯分散在兩個 crate）。
8. **`LineBreaker` 採 Blink 式逐行拉取與不可變 `InlineBreakToken`（決策 2.1：A，2026-12-03）**：`InlineBreakToken` 為可 `Copy` 的最小斷行位置（`item_index`、`cluster_index`、`byte_offset`、`is_after_forced_break`），`LineBreaker::next_line` 每次從指定 token 產出一行；`break_beside_floats` 重試與 rewind 直接重用同一個 token、直接與 `AtomicInlines`／`FloatBands` 互動，不保留 parley 的 `state.clone()`／`revert_to()` 與 `YieldData::InlineBoxBreak` 反轉控制狀態機（不選 B）。
9. **Inline 元素邊界以一等項目 `OpenTag`／`CloseTag` 表示（決策 2.2：A，2026-12-03）**：在自寫 inline layout 中直接以扁平項目串列表示 `Text`、`OpenTag`、`CloseTag`、`Atomic`、`OutOfFlow`、`Float`、`ForcedBreak`，由 `LineBreaker` 直接把邊界寬度計入並與相鄰內容綁定，移除原本為繞過 parley 限制加入的 0px 假 `InlineBox`（`StartEdge`/`EndEdge`）與事後位移修補（不選 B）。
10. **第 2 段 WPT／reftest 對拍採「零退化＋合規自然變好才更新 expectation」（決策 2.3：A，2026-12-03）**：既有通過測試一旦退化一律視為 bug 修正；行高／`vertical-align`／容忍度公式對齊 Blink 與現行值避免無謂 1px 抖動；僅當原本因 parley 限制失敗的測試確認因符合 CSS 規範而轉 PASS 時才更新 `.ini` 並記錄進 `progress.md`（不選 B 刻意複製 parley 偏差）。
11. **`SingleLineEditor` 在 Bidi 混排採視覺左右鍵移動＋邏輯選取區間（決策 3.1：A，2026-12-03）**：`ArrowLeft`／`ArrowRight` 沿 `ShapedLine::runs` 視覺順序往螢幕左／右移動一個 grapheme（對齊 Chromium `gfx::RenderText::MoveCursor`），選區仍以邏輯 `anchor..focus` 儲存並由 `ShapedLine::selection_rects` 畫出分裂選區，`Backspace`／`Delete` 依邏輯順序刪除游標前／後 grapheme；不選純邏輯移動（B：在混排 RTL 段內按右鍵會往左跳，不符 Chrome 體感）。
12. **`ui::text` 統一封裝 UI 文字樣式與 `SingleLineEditor`，讓 `crates/shell` 脫離底層文字依賴（決策 3.2：A，2026-12-03）**：`ui` 直接呼叫 `text` 匯出的 `prev/next_{grapheme,word}_boundary`（守住 `UI_DEPENDENCIES` 不拉 `icu_segmenter`），並透過 `ui::text::LabelStyle`／`TextLine` 與 `ui::text_editor::SingleLineEditor` 封裝所有 UI 文字操作，讓 `crates/shell` 移除 `parley` 後無需直接依賴 `text`（對齊 Chromium `//chrome/browser/ui/views/` 只面向 `//ui/views`＋`//ui/gfx`）；不選讓 `shell` 各元件自行組裝 `text::ShapeStyle`（B）。
13. **`SingleLineEditor` 按詞移動／刪除統一採用 `text` 的 UAX #29 詞界輔助函式（決策 3.3：A，2026-12-03）**：使用 `text::{prev,next}_word_boundary`（UAX #29 `WordSegmenter::new_auto`，跳過純空白段），完整對齊原 `parley::PlainEditor` 行為與既有 `omnibox` 測試並支援中／日／泰文分詞；不在第 3 段分叉 Windows／macOS 細部空白停靠差異（不選 B）。
14. **將 `parley_parity.rs` 轉為無外部依賴的黃金測試 `shaping_golden.rs`，並重命名 `layout` 測試檔（決策 4.1：A，2026-12-03）**：移除 `crates/text` 的 `parley` dev-dependency，改以內建 `Ahem`/`Lato` 的確定性數值斷言守護原本全部 14 組 shaping 案例（ASCII、kerning 開關、ligature、letter/word spacing、2x 縮放、組合標記、LTR/RTL/混合 Bidi、tab、fallback）；並將 `crates/layout/tests/it/parley_line_breaks.rs` 與 `parley_words.rs` 重命名為 `line_breaks.rs` 與 `text_words.rs`（不選 B 直接刪除測試案例，避免失去回歸防護）。
15. **`scripts/bench/speedometer/categories.py` 直接以 `"text"` 取代舊 `"parley"`／`"parley_engine"` 鍵值（決策 4.2：B，2026-12-03）**：將 `CRATE_CATEGORY` 換成 `"text": "text"`、於 `layout` 文字路徑補入 `inline` 並同步更新 `speedometer_test.py`，不保留已不存在的舊 `"parley"` 鍵（不選 A）。

## 之後的可能

- **收斂原本被 `parley` 擋住的 CSS inline 限制**：bidi 拆散的 inline box 每段獨立 fragment（`bidi-001`–`bidi-011`）、強制換行後的結束邊界、strut 與 `<br>` 行高、inline `position: relative` / `clip-path`。
- **`@font-face` Web Font 與動態 `FontCache` 回收**：有了自管字型層與 `FontSelector` 後，加入 `unicode-range`、web font 載入與閒置字型回收不需再改任何第三方 fork。
- **Layout Fragmentation（multi-column / `@page` 列印）與 `writing-mode` 直排**：建在已預留 `InlineBreakToken` 的 `LineBreaker` 上，並屆時一併評估 `taffy` 的去留。
- **網頁文字輸入與編輯（`<input>` / `<textarea>` / `contenteditable` 滑鼠拖曳選取與 IME）**：直接借鏡第 3 段完成的單行編輯器游標、選取幾何與 IME preedit 設計。

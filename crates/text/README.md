# `text`

字型集合管理、跨行程字型服務、Unicode 文字分析、OpenType shaping 與快取，以及單行文字排版與 cluster 幾何查詢（對應 Chromium 的 `//third_party/blink/renderer/platform/fonts/` 與 `shaping/`，同時供 `ui` 與 `browser` 共用）。

## 邊界與相依規則

- 不依賴 `dom`、`css`、`computed_style`、`taffy`、`protocol`、`browser` 或 `ui`（`scripts/sanity.py` 檢查）。
- 底層使用未修改的 crates.io 上游 `fontique`、`harfrust`、`skrifa`、`read-fonts`、`icu_properties`、`icu_segmenter`、`icu_normalizer` 與 `unicode-bidi`（關閉 `hardcoded-data`，直接以 `icu_properties` 實作 `BidiDataSource`）。
- 沒有 `unsafe`；所有整數運算與轉型遵循 `crates/base/README.md` 的規則。

## 模組

- `fonts`：`FontContext`（第一個可用字型每次問都在字型集合裡找，反覆問的呼叫者自己留著；記住每個字型在每個大小和 variation 座標下讀到的 metrics，debug 重讀比對）、`SystemFonts`、無 `head`／`units_per_em == 0` 字型過濾、字型度量與 `FontSelector`（含 primary font 快速路徑與 debug 交叉驗證；`select` 問一個 grapheme，`select_whole` 問一整段：每個字元第一個字型都有才給，有缺的字元或有變體選擇符就交回逐個 grapheme 問，選到的字型不變）。
- `font_families`：`FontFamily`、`GenericFamily`（`gfx` 的型別，樣式的字型描述用的是同一個）、`FontFallbackMap` 與 Chrome／Blink 字型別名、Linux metric-compatible 別名、預設 generic family 映射。
- `font_service`：Browser 端 `SystemFontManager` 與 Renderer 端 `ServedFonts` / `FontDataService` 抽象。
- `analysis`：UAX #9 Bidi（含純 LTR 快速路徑）、UAX #24 Script run、UTS #51 Emoji 序列、UAX #14 快速斷行表（`line_table`，debug 與 ICU4X 整段比對）、UAX #29 grapheme／word 邊界；常見區塊裡的字元不查 emoji、script、grapheme 的表（範圍由測試對 ICU 的資料驗證，debug 與查表的比對）；每個字元都在 Latin 到 Extended-B 和一般標點裡的文字（Latin text）一趟填好全部的結果（`latin_flags_of`，debug 與逐趟的比對）。結果（`TextAnalysis`）沒有每個字元一筆的紀錄：旗標是文字的每個 byte 對一個 byte（`CharFlags`：五個旗標，加 3 bit 說它是哪一種一行要另外處理的字元——空白、no-break space、tab、強制換行、soft hyphen、inline object，一個字元最多是一種；`flags(byte)` 讀字元第一個 byte 的那一格，字元的其他 byte 重複它「是什麼」的部分，不帶「前面是 grapheme 的開頭」「前面可以斷行」這兩個，文字之外是「什麼都沒有」），`starts_grapheme`、`grapheme_end`、`has_emoji` 照 byte 問；一段 byte 的「每個字元都是空白／可忽略」（`all_whitespace`、`all_default_ignorable`）、「最後一個字元是什麼」（讀最後一個 byte）和「grapheme 在這裡結束、不算後面可忽略的字元」（`ends_grapheme`）都不必知道字元從哪裡開始：shaping 的結果不存 cluster 的旗標，讀的時候從這裡推；script 和 bidi level 是它們延續的範圍（`runs()`、`run_at(byte)`）；UAX #29 的 word 開頭只在要求時算、另外存（`is_word_boundary`）。讀的人都照 byte 位移問：shaping 給 shaper 的 cluster 值也是 run 裡的 byte 位移，不是第幾個字元。
- `shape`：`harfrust` shaper、`Arc<ShapedText>` / `GlyphSpan`（Blink `ShapeResult` / `ShapeResultView`）、跨空白 OpenType 規則分析（`space_reach`）、字詞與段落雙層 shaping 快取（debug 整段比對；段落快取命中時不分析文字；字詞快取存做好的 glyph 紀錄，遇到同一個字時複製進段落）。
  - **存什麼**（`shape/record.rs`）：每個 glyph 一筆 8 byte 的紀錄（`GlyphRecord`：寬度、16 bit 的 glyph id、它的 cluster 從 run 的第幾個 byte 開始 14 bit、「前面可以安全斷開」「前面可以安全接起來」兩個旗標），照邏輯順序放成一個陣列，每個 run 是其中一段；Blink 的 `HarfBuzzRunGlyphData` 是同一個配置。cluster 不另外存：run 裡相鄰、開頭相同的紀錄是一個 cluster，它的 byte 範圍到下一個 cluster 的開頭或 run 的結尾，寬度是這幾筆相加，旗標從分析的旗標 byte 讀。不畫 glyph 的 cluster（inline object、強制換行、shaper 沒有給 glyph 的字元）是一筆「沒有 glyph」的紀錄（id `0xFFFF`），寬度在這一筆上；tab 照舊 shaping 成一個空白，排成行時把寬度寫回它那一筆（`set_cluster_advance`）。不畫在筆的位置的 glyph（mark）的 x/y 位移另外存成一個照 glyph 順序的稀疏的表（`GlyphOffset`），大部分文字是空的。一個 cluster 的開頭離 run 的開頭超過 16383 byte、或前面已經有 65535 筆紀錄時，run 從那個 cluster 切成兩個（`OpenRun`）：切在哪裡只看前面的 cluster，所以整段 shaping 和一個字一個字拼出來的切在同一個地方。字詞快取存的是同樣的紀錄，位置從字自己的開頭算，複製時加上它在 run 裡的位移。
  - **讀 shaping 的結果**（`shape/read.rs`）：`ShapedText` 的 cluster、glyph 和每個字元的分析不公開，crate 外面（和 `line`）經過這幾個問法讀，拿到的都是值：文字裡的位置是 `ClusterPosition`（只能存、比較、交回去問，不能自己加減；它是這段文字的 byte 位移，「在某個位置的 cluster」是從那裡或之後開始的第一個，所以位置屬於文字、不屬於某一次 shaping 的結果；裡面另外帶著給出它的那份 `ShapedText` 把那個 cluster 放在哪的提示（第幾個 run、run 裡第幾筆 glyph 紀錄；三個包成一個 `u64`，存和比較都是一個 word），交回去時先驗證提示、不對才搜尋（先找 run，再在那個 run 的紀錄裡二分；一段的頭尾都在提示說的那個 run 裡時，兩端直接在那個 run 裡找；「提示說的那筆紀錄對不對」只寫在 `hinted_in`）。兩個提示都不能省：一個字一個 run 的文字每一段都靠「第幾個 run」，一行從很長的 run 中間開始時靠「第幾筆紀錄」，比較和 hash 只看 byte；找不到字型的字元沒有 cluster，位置可以落在這種洞裡；`ShapedRun::clusters()`、`all_clusters()` 給範圍，`Cluster::next_position()` 給下一個）；`ShapedText::cluster(at)` 是一個 cluster（byte 範圍、寬度、旗標、它的 glyph、是不是 grapheme 的開頭、前面能不能斷行）；`clusters(range)` 是一段（`Clusters`），可以從兩頭走，也可以先看第一個再決定要不要走過去（`first`、`pass`；`position` 是第一個的位置）；`run_start`、`bidi_level_at`、`paragraph_level` 回答 run 的第一個字元和某個 byte 的方向；一段 cluster 的 glyph 和寬度用 `GlyphSpan`。`Clusters::plain(text, byte_end, visit)` 把剩下的普通的 cluster（不是強制換行、tab、soft hyphen、inline object）逐個交給 `visit`，只給排成行和量寬度要的（位置、寬度、是不是 grapheme 的開頭、前面能不能斷、是不是會掛出去的空白、可不可忽略），遇到不普通的、`visit` 說停、或過了 `byte_end` 就停，停在的那個是剩下的第一個，回傳為什麼停：量 min-content 寬度用它，寫在 `text` 裡，照存的方式走。要讀新的東西時加一個問法，不把表公開：讀的地方不依賴 shaping 的結果怎麼存。`*_for_testing` 只給 shaping 自己的測試看存的東西（`clusters_for_testing` 把每個 cluster 讀成一個 `ShapedCluster` 的值）。
  - **一段 cluster 當成一個讀**（`shape/positions.rs`，和 `shape/read.rs` 的 `stretch`）：斷行、量 max-content 寬度、建一行的一片文字都不逐個 cluster 走（Blink 的 `ShapingLineBreaker::ShapeLine` 和 `ShapeResultView`）。讀一段文字的入口各對應排版的一個階段，新的讀法先看能不能用其中一個：斷行問 `Clusters::plain_stretch`；內容寬度問 `Clusters::plain`（min-content 要每個 cluster 的）和 `Clusters::plain_advance`（max-content）；建行問 `ShapedText::stretch`；其他需要完整 cluster 的地方用 `Clusters` 的 iterator。
    - **兩個名字**，在 `text` 和 `layout` 裡只指這兩件事：**普通的 cluster**（plain：`PlainCluster`、`Clusters::plain`、`plain_stretch`、`plain_advance`）是一行不必另外處理的 cluster，也就是不是 tab、強制換行、soft hyphen、inline object（`Clusters::plain` 停下來的地方就是定義）；**簡單的 run**（simple：`Positions` 的 `simple_until`、`simple_from`）是能讀位置表的 run，條件在下面（`Positions::of` 是定義）。一段（stretch）是連續的普通 cluster，可以跨 run；它落在簡單的 run 上時讀位置表，否則逐個走，呼叫的人分不出來。一段文字要不要一段一段拿，還有樣式和行的條件，那在 `layout`（`StretchStart`），不在這裡。
    - **位置表**（`Positions`）：每筆 glyph 紀錄一個「整段文字到它為止的寬度」，一段文字第一次斷行或量寬度時才建，留在 `ShapedText` 上（只設一次的 `OnceLock`：shaped text 是共用、不變的，Blink 的 `ShapeResult::EnsurePositionData` 也是在 const 的結果上補）；`set_cluster_advance` 之後作廢。用 `f64` 存：一段的寬度是兩個位置相減，等於把它每個 glyph 的寬度精確加起來、只捨入一次，不管它在文字的多後面。用寬度自己的精度（`f32`）累計的話，長文字後面的行會帶著前面每個 glyph 的捨入誤差，剛好放得下的一行可能變成放不下。
    - **簡單的 run** 才讀這張表：每筆紀錄都有 glyph，寬度不是負的（放不下的地方是二分找的）、也不是 NaN 或無限大，沒有 tab、強制換行、soft hyphen、inline object，緊接在前一個 run 後面（紀錄和 byte 都連續）。其他的 run 照舊逐個 cluster 走。
    - `Clusters::plain_stretch(text, byte_end, LineRoom)` 是斷行拿一段普通的 cluster：連續的簡單 run 當成一段（Blink 斷行的單位是 inline item，有幾個字型的 run 都一樣），整段放得下就比一次；放不下時在表上二分找第一筆結尾超過行寬的紀錄，退到它的 cluster 的開頭，行尾會掛出去的空白跳過（`break-spaces` 時不跳），再從那裡往回掃文字的旗標 byte，找最後一個可以斷行的 cluster（`break-spaces` 留著的空白後面也是）和它之後最後一個「字中間可以斷的地方」（`overflow-wrap`）。回傳 `PlainStretch`：為什麼停、剩下的第一個 cluster 和它的 run、行寬、最後是不是 `break-spaces` 的空白、那兩個地方（各帶它前面的行寬）。第一個 cluster 的 run 不簡單時逐個走（和上面的 `plain` 同一個迴圈），走到下一個簡單 run 的開頭為止，所以簡單的 run 永遠從它的開頭或一行的開頭讀起。
    - `Clusters::plain_advance(text, byte_end, advance)` 給同一段全部收進去之後的行寬和它結束的 byte：量 max-content 寬度用它，和斷行是同一個算式，量出來的寬度剛好放得下那一行。
    - `ShapedText::stretch(range, until, spacing, backwards)` 是一行的一片文字（一個 run 裡、到樣式換的地方為止的 cluster）的頭尾和寬度：簡單的 run、沒有 spacing、表已經建了時是表上兩個位置相減，和斷行時算的是同一個數；否則（有 spacing、run 不簡單、或表還沒建）逐個 cluster 讀。選哪一條只寫在一個地方（`ShapedText::advance_of`）：哪些文字能讀位置表的條件變了，改那裡。逐個讀的很少：一行先斷了才建，那時表已經在了。
    - 所以同一段文字的寬度，照「加起來」和照「位置相減」差在最後幾個 bit；斷行、量寬度、建行三處讀同一張表，彼此一致。新的讀法要寬度時也從這裡問，不要自己把 cluster 的寬度加起來和行寬比。
- `line`：單行文字排版（`shape_line`）與單行 cluster 幾何查詢（byte offset ↔ 視覺 x 座標、視覺選取區段）。

## 測試

```sh
cargo test -p text
```

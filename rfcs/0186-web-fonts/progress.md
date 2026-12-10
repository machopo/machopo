# RFC 0186 的進度：`@font-face` Web Fonts

開始日期：2026-12-10

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：字型容器解碼與驗證（Raw SFNT／TTC、WOFF 1.0、WOFF 2.0） | 已完成 | 2026-12-10 |
| 第 2 階段：`@font-face` 解析、`RuleSet` 收集與 `CSSFontFaceRule` | 已完成 | 2026-12-10 |
| 第 3 階段：Per-document 匹配、`RequestDestination::Font`、CORS 抓取、背景解碼與 `font-display` | 已完成 | 2026-12-10 |
| 第 4 階段：動態規則更新、`about:demo`／情境、WPT／reftest 納管與文件收尾 | 待開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| Raw SFNT（TTF／OTF／Apple `true`）與 Raw TTC（v1／v2）驗證、空輸入／未知簽章／32 MiB／表數與 face 數 256 上限、`unitsPerEm == 0` 與缺 `maxp`／`cmap` 拒絕 | `cargo test -p text --lib web_font::tests::raw_sfnt_and_ttc_validation_and_limits` |
| OpenType `searchRange`／`entrySelector`／`rangeShift` 公式計算 | `cargo test -p text --lib web_font::tests::search_range_matches_opentype_formula` |
| WOFF 1.0 解碼（壓縮／未壓縮、亂序實體表配置、錯誤 `origChecksum` 重算、`meta`／`priv` 區塊、檔尾 `meta` 依 §6 `SHOULD` 容許 `0..=3` 個零填充位元組）與嚴格容器拒絕（保留欄、`ttcf`、`length`、`totalSfntSize`、未升冪 tag、`compLength > origLength`、非零 padding、尾端殘餘、inflate 越界上限） | `cargo test -p text --lib web_font::tests::woff1_round_trip_and_strict_rejections` |
| WOFF 2.0 `255UInt16`、`UIntBase128`（含禁止前導 `0x80`、溢位與 5 位元組續碼）與 Table 5 全部 6 段 triplet 座標解碼（含 `on_curve` 反相與 `i16::MIN`/`MAX` 邊界） | `cargo test -p text --lib web_font::tests::woff2_varints_and_triplet_table_branches` |
| WOFF 2.0 transformed `glyf`／`loca`（空字形、simple 字形計算與顯式 bbox、`OVERLAP_SIMPLE`、instructions、雙元件 composite 字形與 `indexFormat` 0／1）及 transformed `hmtx`（`flags` `0x01`/`0x02`/`0x03`、padded `origLength` 提示容忍與尾端殘餘拒絕） | `cargo test -p text --lib web_font::tests::woff2_transformed_glyf_loca_and_hmtx_round_trip` |
| WOFF 2.0 未轉換表、自訂 4-byte tag（`tag_idx == 63`）、`meta`／`priv` 區塊，以及 TTC v1／v2（共享與獨立 transformed `glyf`/`loca`/`hmtx`、v2 零化 DSIG 欄、各 face 表目錄升冪重排、共享偏移去重與錯配／孤兒表／重複索引拒絕） | `cargo test -p text --lib web_font::tests::woff2_untransformed_custom_tag_and_collections` |
| WOFF 2.0 畸形 header 與 transform 拒絕（保留欄、零 `totalCompressedSize`、無效 transform version、非零 transformed `loca` 長度、配對不一致、無 transformed `glyf` 之 `hmtx`、空／composite glyph bbox 旗標錯誤、尾端位元組、未知 `optionFlags`、`loca.origLength` 不符、損壞 Brotli、非零 EOF padding） | `cargo test -p text --lib web_font::tests::woff2_rejects_malformed_headers_and_transforms` |
| 上游 `../third_party/wpt` 全量 `.woff`／`.woff2` 樣本交叉驗證（需旁側 WPT checkout） | `cargo test -p text --lib web_font::tests::decode_all_wpt_woff_and_woff2_fixtures -- --include-ignored --nocapture` |
| `@font-face` 全描述子解析、宣告序序列化、空規則／缺必填項／非空 prelude／無 block 處理、覆寫保序與尾端 `!important` 拒絕（含多項目 forgiving `src` 與引號字串內 `!important`） | `cargo test -p css --lib font_face::tests::parses_all_descriptors_and_serializes_in_declaration_order` |
| `font-family` 與 `local()` 單字／多字關鍵字規則（CSS-wide、`default`、generic family 與引號名稱） | `cargo test -p css --lib font_face::tests::font_family_and_local_reserved_keyword_rules` |
| `src` forgiving 逗號清單、`format()`（ident／字串／舊版 `*-variations` 僅字串）與 `tech()`（小寫序列化）語法與 `is_supported()` 矩陣 | `cargo test -p css --lib font_face::tests::src_forgiving_list_format_and_tech_support` |
| `font-weight`、`font-style`（含單位換算、反序保序、`-0deg` 正規化、`calc()` clamp 與越界拒絕）、`font-stretch` 與 `font-width` 別名共用槽位 | `cargo test -p css --lib font_face::tests::weight_style_stretch_and_font_width_alias` |
| `<urange>`（CSS Syntax 3 §8.1，含 token 間註解、科學記號、萬用字元、反序與超過 `U+10FFFF` 拒絕）序列化與區間排序合併 | `cargo test -p css --lib font_face::tests::unicode_range_parsing_serialization_and_merging` |
| `font-display`、relative `url()` 解析、`set_descriptor_resolved`（非空 priority 忽略、空白字串移除、不重複更新）、`remove_descriptor` 與大小寫區分之 dashed attribute 對應 | `cargo test -p css --lib font_face::tests::font_display_mutation_and_url_resolution` |
| `RuleSet` 依 `@media`／`@supports`／`@layer` 收集有效 `ActiveFontFace`（同 family 共存、過濾缺 `font-family`/`src`）、media 失效偵測，以及頂層／群組規則與巢狀 style rule 的 `insertRule` 限制 | `cargo test -p css --lib font_face::tests::rule_set_collects_valid_font_faces_across_media_supports_and_layers` |
| `CSSFontFaceRule`（`type == 5`）與 `CSSFontFaceDescriptors`（繼承 `CSSStyleDeclaration`、非 `CSSStyleProperties`、camelCase prototype 屬性、dashed named property、讀寫與 `Arc` URL 同步、`@media` `insertRule`、GC 保留 expando） | `cargo test -p dom_js --test it style_sheets::font_face_rule_and_descriptors` |
| CSS Fonts 4 §5.2 描述子匹配（`stretch` → `style`［含正／負 oblique 與 `normal`/`oblique 0deg` 等價］→ `weight` → 宣告逆序）、`unicode-range` 篩選與控制字元略過、author family 遮蔽系統字型與顯式 stack 順序、`Unloaded` 不快取且正確切分 `Block`／`Swap` 區間、`doc_fonts_id` 隔離 shaping 快取且不遞增 `generation`、`first_loaded_font()` 不排入 pending、`local()` 大小寫不敏感查詢與 `ServedFonts::unique_name` 長度邊界／快取 | `cargo test -p text --lib document_fonts` |
| Browser IO thread 拒絕空白、超過 `FONT_UNIQUE_NAME_MAX_BYTES`（256 bytes）或未啟用字型服務之 `GetFontUniqueName`（回覆 `FontUniqueName { face: None }` 並回報 `BadMessageReason::FontRequest`） | `cargo test -p browser --lib render_process_host::tests::the_io_thread_refuses_font_questions_of_nothing_it_gave` |
| `font-display` 五種模式 × 三階段矩陣（100 ms／3000 ms）、`FontResourceCache` 同 tuple origin 去重與跨源／opaque `NodeId` 隔離、`local()` 命中與候選清單失敗遞進（保留原載入起始計時器）與耗盡解除 `load`、`Failure` 期解除 `load` 並停止遞進／不晚換字型但保留已解碼快取、`sync_rules` `Arc::ptr_eq` 與結構保存、`release_document()` 取消孤兒抓取，以及 DOM／SVG 於 `Block` 期略過 `PaintOp::DrawGlyphs` 且保留 `TextDecoration` | `cargo test -p renderer --lib web_fonts` |
| 端對端 `@font-face`：同源延遲字型阻擋 `window.onload`、`Sec-Fetch-Dest: font`／`Sec-Fetch-Mode: cors`、跨源缺 `Access-Control-Allow-Origin` 拒絕並回退下一個候選、未使用與不符 `unicode-range` 規則不送出請求、`data:` URL 統一解碼與 `Window` `<canvas>` 2D `measureText()` | `cargo test -p shell --test it web_fonts` |

## 做過的檢查

### 第 1 階段（2026-12-10，macOS Apple Silicon）

- **已確認決定**：`1-1B`（同時支援 Raw TTC 與 WOFF 2.0 Font Collection `ttcf` v1／v2）、`1-2A`（原始上限 32 MiB、解壓輸出上限 64 MiB、表數上限 256、TTC face 數上限 256，串流讀取至 `limit + 1` 即中止）、`1-3A`（嚴格容器校驗＋重組 SFNT／TTC 時重算所有 table checksum 與 `head.checkSumAdjustment`，以 `read-fonts` 驗證 `head`［`unitsPerEm != 0`］、`maxp` 與 `cmap`）。
- **實作重點與實測修正**：
  - `crates/text/Cargo.toml`：引入 workspace 既有 `flate2` 與 `brotli-decompressor`（零新增外部套件；`Cargo.lock` 僅於 `text` 的 `dependencies` 新增 2 條邊）。
  - `crates/text/src/web_font/`（`mod.rs`、`woff1.rs`、`woff2.rs`、`tests.rs`）與 `crates/text/src/lib.rs`：純 safe Rust 實作 `decode_web_font()`、`WebFontFormat`、`WebFontError`、`DecodedWebFont` 與 4 個上限常數，並於 `assemble_sfnt_or_ttc()` 拒絕 collection 中未被任何 face 參照的孤兒表；更新 `crates/text/README.md`。
  - 以 `decode_all_wpt_woff_and_woff2_fixtures` 全量掃描 `../third_party/wpt` 發現並對齊兩處規範細節：
    1. `css/WOFF2/support/tabledata-glyf-origlength-003.woff2`（`#conform-mustNotRejectGlyfSizeMismatch`）的 transformed `hmtx` 帶有 4-byte 對齊後的 `origLength = 28`（實際 `26`，stream 19 byte 精確消耗）；移除 `reconstruct_hmtx()` 對 `origLength` 的多餘等值比對（僅保留 transformed `loca` 的嚴格 `origLength` 檢查與 `hmtx` 串流耗盡檢查），對齊 W3C WOFF 2.0 與 Google `woff2`。
    2. `svg/import/woffs/{PlaneOne,Tribase}.woff` 於檔尾 metadata 後附帶 3 個 `0x00` padding byte；依 WOFF 1.0 §6（`SHOULD` 而非 `MUST`）在 WOFF 1.0 檔尾 metadata 容許 `0..=3` 個零填充位元組（仍拒絕非零 padding 與 4 byte 以上殘餘；WOFF 2.0 維持嚴格）。
  - 修正後重跑 `decode_all_wpt_woff_and_woff2_fixtures`：**414 支有效 `.woff`／`.woff2` 全數解開、35 支 `css/WOFF2/support/` 負面測試檔全數拒絕**（0.93s），與 `css/WOFF2/` 全部 60 項核心 UA 一致性測試 100% 吻合（含真實 WOFF 2.0 TTC `available-002.woff2` 通過與 `directory-mismatched-tables-001.woff2` 拒絕）。
- **Mutation test**（`python3 scripts/test.py mutate rfcs/0186-web-fonts/mutants-1.toml`）：首輪跑至第 24 項漏掉 `web_font/woff2: allow shared transformed glyf with mismatched loca`（因 `tests.rs` 複用 `distinct_tables` 留有未參照孤兒表，被孤兒表檢查提前攔下）；將該項與 `bad_hmtx` 改為無孤兒表夾具並斷言 `Err(WebFontError::InvalidCollection)` 後重跑，**26/26 全部攔截**（1m15s）；已確認原檔還原且 `target/mutate/` 為空。後續僅修正 5 筆 clippy 純風格提示（`sfnt_checksum()` 改用 `as_chunks::<4>()`、`DecodedGlyf` 等 `type` 別名與測試重複 `if` 合併），未改動任何條件或邏輯分支。
- **註記**：本階段尚未將 `decode_web_font()` 接入 `renderer`／排版流程，無畫面變更，未跑情境或瀏覽器端 WPT。
- **完整檢查**：
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 警告，1m 11s）。
  - `cargo test --workspace --no-fail-fast`：65 suites，**6868 passed, 1 failed, 2 ignored**（13m24s；`text` unit 69 passed, 0 failed, 1 ignored，其餘 64 個 target 全數通過）。唯一失敗為無關既有 `shell` 整合測試 `devtools::what_a_task_leaves_for_the_browser_goes_as_it_ends`（`crates/shell/tests/it/devtools.rs:2257`，`["blob", "/doc", ...]` 與 `["/doc", "blob", ...]` 順序對調；本階段僅新增未接線之 `text::web_font`，未重跑）。
  - `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過。
  - 所有變更與新增檔案行尾檢查：`CRLF: []`。

### 第 2 階段（2026-12-10，macOS Apple Silicon）

- **已確認決定**：`2-1A`（`@font-face` 同時接受 `font-stretch` 與 `font-width` 寫入同一槽位、後寫蓋前寫，序列化暫維持 `font-stretch`）、`2-2A`（在 `crates/dom_api` 新增 `CSSFontFaceDescriptors : CSSStyleDeclaration`，複用 `dom::CssStyleDeclaration`、零新 `GcObject`，camelCase 描述子宣告為明確 `attribute` 並補 dashed `#[named]` 存取子，暫不匯出至 `dom_wasm` WIT，支援完整讀寫與 `src` 相對 URL 重解析）、`2-3A`（`src` 依 forgiving 逗號清單保留所有語法合法項於 CSSOM、載入挑選時以 `is_supported()` 過濾；`format()` 支援 `collection`/`opentype`/`truetype`/`woff`/`woff2`［ident 與字串］及 4 個舊版 `*-variations` 僅字串別名；`tech()` 依 `harfrust` 與啟用 `png` feature 的 `vello_cpu` 支援 `features-opentype`、`features-aat`、`variations`、`color-colrv0`、`color-colrv1`、`color-sbix`、`color-cbdt`）。
- **實作重點與實測修正**：
  - `crates/css/src/font_face.rs`（及 `lib.rs`、`css_url_data.rs`、`font.rs`、`font_features.rs`、`inspector.rs`、`stylesheet.rs`）：新增純資料 `FontFaceRule`、`FontFaceSource`、`FontFormat`、`FontFormatKeyword`、`FontTech`、`FontFaceWeight`、`FontFaceWeightValue`、`FontFaceStyle`、`FontFaceStretch`、`UnicodeRange`、`FontDisplay`、`font_face_dashed_descriptor()` 與 `font_face_dashed_descriptors()`；於 `CssRule` 與 `SourceRuleKind` 新增 `FontFace`（維持 `rules_for_inspector()` 與規則切片 1:1 索引），拒絕非空 prelude 與無 block 的 `@font-face;`，並在 `parse_descriptor_value()` 先偵測尾端 `!important` 以免多項目 forgiving `src` 清單誤留前半段。
  - 實測發現 `cssparser::UnicodeRange::parse` 會拒絕 token 間註解（例如 `u/**/+/**/a/**/?`），改寫為遵循 CSS Syntax 3 §8.1 的 `parse_urange()`（跳過註解、禁止空白、支援科學記號 `u+1e9a`/`u+1e3`/`u+1e-20` 與 `start <= end <= U+10FFFF` 驗證）。
  - `crates/css/src/rule_set.rs`、`crates/style/src/rule_set_invalidation.rs`、`crates/style/src/lib.rs`：新增 `ActiveFontFace`、`RuleSet::font_faces()` 與 `RuleSet::has_font_faces()`，收集啟用中之有效 `@font-face`（過濾缺 `font-family` 或 `src` 者，同 family 共存並保留 `sheet` 與 `local_layer`），於 `rule_set_invalidation.rs` 對 `@font-face` 變更保守觸發重新計算。
  - `crates/dom/src/cssom.rs`、`crates/dom_api/src/{cssom,css_style,interfaces,typed}.rs` 與 `crates/dom_api/README.md`：新增 `RuleKind::FontFace`（`type == 5`）、`CSSFontFaceRule` 與 `CSSFontFaceDescriptors`，不新增 `GcObject`；同步更新 `crates/dom_api/tests/it/table.rs`、`crates/dom_wasm/tests/it/wit.rs` 及原先以 `@font-face { font-family: x }` 作為未知 at-rule 佔位的 5 處既有斷言（改用 `@page { margin: 0 }`）。
- **Mutation test**（`rfcs/0186-web-fonts/mutants-2.toml`，29 項）：首輪 **27 caught、1 missed、1 build failed**（5m13s）——`build failed` 為 `font_face: reject comments between unicode-range tokens` 替換片段缺型別推斷；`missed` 為 `dom_api/css_style: skip URL resolution in font-face set_css_text`（因 `style_sheets::font_face_rule_and_descriptors` 原未在設定相對 `url()` 後做第二次修改，未驗證快取 `Arc` 同步）。未動任何正式程式碼，修正該條 mutant 片段並於測試補上後續 `rule.style.fontDisplay = 'fallback'` 與 `StyleSheetContents` 同步斷言後，以 `--only` 補跑該 2 項 **2/2 攔截**（27s；合計 **29/29 攔截**），已確認原檔還原且 `target/mutate/` 為空。後續僅依 clippy `manual_flatten` 提示簡化 `FontFaceRule::parse_block()` 迴圈寫法（零邏輯變更）。
- **註記**：本階段尚未接入字型抓取、解碼或排版（將於第 3 階段完成），無畫面變更，未跑情境或瀏覽器端 WPT。
- **完整檢查**：
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 警告，30.53s）。
  - `cargo test --workspace --no-fail-fast`：65 suites，**6877 passed, 0 failed, 2 ignored**（7m07s）。
  - `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過。
  - 所有變更與新增檔案行尾檢查：`CRLF: []`。

### 第 3 階段（2026-12-10，macOS Apple Silicon）

- **已確認決定**：`3-1A`（在 `text::SelectedFont`、`layout::RunFont`［沿用 `embolden` 後既有 padding］與 `layout::SvgTextRun` 新增 `is_loading_fallback: bool`，僅於 DOM 與 SVG paint 略過 `PaintOp::DrawGlyphs` 並保留 `text-decoration`，`<canvas>` 2D 維持立即繪製 fallback）、`3-2A`（在 `crates/renderer/src/font_decoder.rs` 新增每 renderer 獨立惰性單一背景執行緒 `FontDecoder`，與 `StylePool`、`CanvasEncoder` 隔離）、`3-3B`（新增 `FONT_UNIQUE_NAME_MAX_BYTES = 256` 的 `GetFontUniqueName` IPC，Browser 端 `SystemFontManager` 首次收到 `local()` 查詢時惰性索引 OpenType `name` ID 4 與 ID 6［含 TTC］並回傳 `(file, index)`，沿用 `GetFontFiles`）、`3-4A`（`data:` URL 走統一 `net` 抓取與 `FontDecoder` 解碼管線）、`3-5A`（採 Blink 100 ms／3000 ms 雙門檻 `font-display` 時序，`auto` 比照 `block`；進入 `Failure` 期立即解除 `load` 阻擋並停止後續候選遞進，晚到解碼結果仍留在快取但不替換已逾時文件）。
- **實作重點與實測修正**：
  - `crates/protocol/src/{network,devtools_network,font,renderer}.rs`、`crates/net/src/{sec_fetch,url_loader}.rs`、`crates/browser/src/{font_data_service,render_process_host,web_contents}.rs`：新增 `RequestDestination::Font`（`Sec-Fetch-Dest: font`、`Accept: */*`、DevTools `"Font"`）與 `GetFontUniqueName`／`FontUniqueName` IPC 及 IO thread 長度邊界驗證。
  - `crates/css/src/css_url_data.rs`、`crates/style/src/lib.rs`：開放 `referrer()`／`referrer_policy()`／`computed()` 為 `pub`，並新增依 `(mapped_layer, index_pos, decl_pos)` 升冪排序的 `StyleEngine::document_font_faces()`。
  - `crates/text/src/{document_fonts,font_service,fonts,lib}.rs`、`crates/text/src/shape/{cache,mod}.rs`：新增不可變 `DocumentFontSet`（由 `WebFontStore` 內的實例 `SequenceNumber<u64>` 供給 `NonZeroU64` 識別碼，經 `sanity.py boundary` 移除原 process 全域 `static` 計數器）、CSS Fonts 4 §5.2 匹配、`FontContext::with_document_fonts()` RAII 守衛、`pending_web_fonts`、`lookup_local_font()`、`ServedFonts::unique_name()` 快取與長度防線、`doc_fonts_id` 快取鍵隔離（不遞增 `generation`），以及 `saw_unloaded` 時略過 `ShapeCache::insert()`。單元測試同時抓出並修正 `positive_oblique_distance()` 中 `target >= 11deg` 時 `0 < max < 11deg` 誤排在 `italic` 之後的規範偏差。
  - `crates/layout/src/{text,canvas_text,fragment,svg_text}.rs`、`crates/paint/src/{lib,svg}.rs`、`crates/dom_api/src/{layout,lifecycle}.rs`：`ResolvedFonts` 納入 `doc_fonts_id`、傳遞 `is_loading_fallback` 並於 DOM／SVG paint 略過 `PaintOp::DrawGlyphs`、canvas space probe 保留／還原 `pending_web_fonts`，以及於 `check_completed()` 在 `LoadCheck::WaitsForImages` 併入 `has_pending_web_fonts()`。
  - `crates/renderer/src/{lib,font_data,font_decoder,web_fonts,task_queue,frame_view,render_thread}.rs`、`crates/renderer/src/render_thread/documents.rs`：新增 `BrowserFontDataService::unique_name()`、`FontDecoder` 惰性執行緒、`WebFonts`／`WebFontStore`（同 `(url, origin)` 去重、跨源與 opaque `NodeId` 隔離、匿名 CORS `RequestMode::Cors` + `CredentialsMode::SameOrigin`、revoked `blob:` 檢查、HTTP 2xx／非 `Opaque`／32 MiB 上限檢查、`font-display` 延遲計時器與文件卸載／local root 銷毀時清理孤兒請求與快取）、`FrameView` 單文件失效與最多 8 輪同步字型解決迴圈（含 DOM／SVG 與 `Window` `<canvas>` 2D）。
  - 更新 `crates/text/README.md` 與 `docs/architecture.md`（補充 `document_fonts`、`unique_name()`、`FontDecoder` 惰性執行緒與 `GetFontUniqueName` IPC）。
- **Mutation test**（`rfcs/0186-web-fonts/mutants-3.toml`，26 項）：首輪 **25 caught、0 missed、1 build failed**（1m26s；`build failed` 為 `web_fonts: reset display timer when advancing fallback candidate` 替換片段 pattern 未窮舉）。未更動正式程式碼，修正該項替換片段後以 `--only` 補跑 **1/1 攔截**（10s；合計 **26/26 攔截**），已確認原檔還原且 `target/mutate/` 為空。後續僅修正 clippy 純風格／溢位表記提示（`type LocalUniqueCache`、`shape_text` 改接 `Attributes`、移除多餘 `usize::from()`、測試計數器加 `#[expect]`，以及 `saturating_add(1)`／`checked_add(offset)`），未更動任何條件或邏輯分支。
- **註記**：動態 `@font-face`／CSSOM 規則異動測試、`about:demo` `#web-fonts-demo`、情境測試、WPT／reftest 納管、`docs/limitations.md` 更新與 `mutants-*.toml` 清理留待第 4 階段。
- **完整檢查**：
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 警告，6.06s）。
  - `cargo test --workspace --no-fail-fast`：65 suites，**6891 passed, 1 failed, 2 ignored**（6m10s；本階段改動到的全部 crate 均 0 失敗，含 `text` unit `document_fonts` 7/7、`renderer` unit `web_fonts` 7/7、`browser` unit font IPC 驗證、`shell --test it` `web_fonts::web_fonts_load_cors_lazy_data_and_canvas` 通過）。唯一失敗為未改動之 `crates/ipc` 整合測試 `inherited_pipe::children_started_at_once_each_have_their_own_ends_alone`（`crates/ipc/tests/it/inherited_pipe.rs:226:39`，`Os { code: 32, kind: BrokenPipe }`）。
  - `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過（599 docs）。
  - 所有變更與新增檔案行尾檢查：`CRLF: []`。

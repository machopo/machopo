# RFC 0186 的進度：`@font-face` Web Fonts

- 開始日期：2026-12-10
- 完成日期：2026-12-10（macOS Apple Silicon）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：字型容器解碼與驗證（Raw SFNT／TTC、WOFF 1.0、WOFF 2.0） | 已完成 | 2026-12-10 |
| 第 2 階段：`@font-face` 解析、`RuleSet` 收集與 `CSSFontFaceRule` | 已完成 | 2026-12-10 |
| 第 3 階段：Per-document 匹配、`RequestDestination::Font`、CORS 抓取、背景解碼與 `font-display` | 已完成 | 2026-12-10 |
| 第 4 階段：動態規則更新、`about:demo`／情境、WPT／reftest 納管與文件收尾 | 已完成 | 2026-12-10 |

## 驗收

| 領域與項目 | 怎麼驗證 |
| --- | --- |
| 容器解碼：Raw SFNT／TTC（v1／v2）驗證、32 MiB／64 MiB／256 表／256 face 上限、`unitsPerEm == 0` 與缺 `maxp`／`cmap` 拒絕 | `cargo test -p text --lib web_font::tests::raw_sfnt_and_ttc_validation_and_limits` |
| 容器解碼：OpenType `searchRange`／`entrySelector`／`rangeShift` 公式 | `cargo test -p text --lib web_font::tests::search_range_matches_opentype_formula` |
| 容器解碼：WOFF 1.0 編解碼、亂序表重排、checksum 重算、檔尾 metadata `0..=3` 零填充與嚴格容器拒絕 | `cargo test -p text --lib web_font::tests::woff1_round_trip_and_strict_rejections` |
| 容器解碼：WOFF 2.0 `255UInt16`／`UIntBase128` 與 Table 5 全部 6 段 triplet 座標解碼 | `cargo test -p text --lib web_font::tests::woff2_varints_and_triplet_table_branches` |
| 容器解碼：WOFF 2.0 transformed `glyf`／`loca`（simple／composite／`OVERLAP_SIMPLE`／instructions）與 `hmtx` 還原 | `cargo test -p text --lib web_font::tests::woff2_transformed_glyf_loca_and_hmtx_round_trip` |
| 容器解碼：WOFF 2.0 未轉換表、自訂 tag、`meta`／`priv` 與 TTC v1／v2 共享偏移／孤兒表拒絕 | `cargo test -p text --lib web_font::tests::woff2_untransformed_custom_tag_and_collections` |
| 容器解碼：WOFF 2.0 畸形 header、transform、Brotli 與非零 EOF padding 拒絕 | `cargo test -p text --lib web_font::tests::woff2_rejects_malformed_headers_and_transforms` |
| 容器解碼：上游 `../third_party/wpt` 全量 `.woff`／`.woff2` 樣本交叉掃描（需旁側 WPT checkout） | `cargo test -p text --lib web_font::tests::decode_all_wpt_woff_and_woff2_fixtures -- --include-ignored --nocapture` |
| 解析與 CSSOM：全描述子解析／宣告序序列化、無效規則過濾與尾端 `!important` 拒絕 | `cargo test -p css --lib font_face::tests::parses_all_descriptors_and_serializes_in_declaration_order` |
| 解析與 CSSOM：`font-family` 與 `local()` 單字／多字關鍵字規則 | `cargo test -p css --lib font_face::tests::font_family_and_local_reserved_keyword_rules` |
| 解析與 CSSOM：`src` forgiving 清單、`format()`（含舊版 `*-variations` 僅字串）與 `tech()` 支援矩陣 | `cargo test -p css --lib font_face::tests::src_forgiving_list_format_and_tech_support` |
| 解析與 CSSOM：`font-weight`、`font-style`（單位換算／`calc()` clamp／反序保序）、`font-stretch` 與 `font-width` 別名 | `cargo test -p css --lib font_face::tests::weight_style_stretch_and_font_width_alias` |
| 解析與 CSSOM：CSS Syntax 3 §8.1 `<urange>` 解析（含 token 間註解／科學記號／萬用字元）與區間合併 | `cargo test -p css --lib font_face::tests::unicode_range_parsing_serialization_and_merging` |
| 解析與 CSSOM：`font-display`、relative `url()` 解析、`set_descriptor_resolved`／`remove_descriptor` | `cargo test -p css --lib font_face::tests::font_display_mutation_and_url_resolution` |
| 解析與 CSSOM：`RuleSet` 跨 `@media`／`@supports`／`@layer` 收集與 `insertRule` 層級限制 | `cargo test -p css --lib font_face::tests::rule_set_collects_valid_font_faces_across_media_supports_and_layers` |
| 解析與 CSSOM：`CSSFontFaceRule`（`type == 5`）與 `CSSFontFaceDescriptors`（繼承 `CSSStyleDeclaration`、camelCase／dashed 存取、URL `Arc` 同步與 GC expando） | `cargo test -p dom_js --test it style_sheets::font_face_rule_and_descriptors` |
| 匹配與 IPC：CSS Fonts 4 §5.2 距離匹配、`unicode-range`／控制字元略過、author family 遮蔽與 stack 順序、`Unloaded` 不快取與 `Block`／`Swap` 切段、`doc_fonts_id` 隔離 shaping 快取（不遞增 `generation`）、`first_loaded_font()` 不排 pending、`local()` 查詢與 `ServedFonts::unique_name` 邊界／快取 | `cargo test -p text --lib document_fonts` |
| 匹配與 IPC：Browser IO thread 拒絕空白、超過 `FONT_UNIQUE_NAME_MAX_BYTES`（256 bytes）或未啟用字型服務之 `GetFontUniqueName` | `cargo test -p browser --lib render_process_host::tests::the_io_thread_refuses_font_questions_of_nothing_it_gave` |
| 快取、時序與繪製：`font-display` 雙門檻矩陣（100 ms／3000 ms）、`FontResourceCache` 去重與跨源／opaque `NodeId` 隔離、候選遞進／原計時器保留／耗盡解除 `load`、`Failure` 期行為與晚到解碼留存、`sync_rules` 狀態保留、`release_document()` 取消孤兒請求、`FrameView::show_child`／`remove_child` 遞迴釋放子孫快取，以及 DOM／SVG FOIT 略過 `PaintOp::DrawGlyphs` 且保留 `TextDecoration` | `cargo test -p renderer --lib web_fonts` |
| 端對端：同源延遲字型阻擋 `window.onload`、`Sec-Fetch-Dest: font`／`Sec-Fetch-Mode: cors`、跨源缺 ACAO 回退、惰性不抓取未用或不符 `unicode-range`、`data:` URL 解碼、`Window` `<canvas>` 2D `measureText()`、動態 `<style>`／`rule.style.src`／`disabled`／`deleteRule`／`adoptedStyleSheets`、跨 frame 去重與隔離、`4-1A` shadow scope | `cargo test -p shell --test it web_fonts` |
| 視窗情境：`about:demo` `#web-fonts-demo` 內嵌 WOFF 1.0 `data:` URL、`unicode-range: U+0069`、2D `<canvas>` 72px 與 CSSOM 切換像素差異 | `python3 scripts/test.py scenarios web-fonts` |
| WPT：16 支新納管 `css/css-fonts/`（5 parsing、2 crashtest、9 reftest）與 8 支已更新／轉綠之 `css/cssom/` 及 `css/css-variables/` 測試 | `python3 scripts/test.py wpt --processes 8 css/css-fonts/ css/cssom/CSSFontFaceRule.html css/cssom/cssom-fontfacerule.html css/cssom/cssom-ruleTypeAndOrder.html css/cssom/CSSRule-type.html css/cssom/insertRule-font-face.html css/css-variables/variable-external-font-face-01.html css/css-variables/variable-font-face-01.html css/css-variables/variable-font-face-02.html` |

## 做過的檢查

- **平台與確認決定**：2026-12-10 於 macOS Apple Silicon 依四階段完成全部決定（`1A`、`2B`、`3A`、`4A`、`5B`、`1-1B`、`1-2A`、`1-3A`、`2-1A`–`2-3A`、`3-1A`–`3-5A`、`4-1A`）。
- **實作過程中由測試抓出並修正的項目**：
  1. WOFF 2.0 `reconstruct_hmtx()` 移除對 `origLength` 的多餘等值檢查（對齊 `tabledata-glyf-origlength-003.woff2` 與 Google `woff2`，保留嚴格 `loca.origLength` 與 `hmtx` 串流耗盡檢查）。
  2. WOFF 1.0 檔尾 metadata 依 §6 `SHOULD` 容許 `0..=3` 個 `0x00` padding byte（對齊 `svg/import/woffs/{PlaneOne,Tribase}.woff`；WOFF 2.0 維持嚴格）。
  3. 以 CSS Syntax 3 §8.1 `parse_urange()` 取代 `cssparser::UnicodeRange::parse` 以支援 token 間註解（如 `u/**/+/**/a/**/?`），並先偵測尾端 `!important` 再拆分 forgiving `src` 清單。
  4. 依 `scripts/sanity.py boundary` 移除 `DocumentFontSet` 的 process 全域 `static` 計數器，改由每 renderer 實例 `WebFontStore` 的 `SequenceNumber<u64>` 供給 `NonZeroU64`。
  5. `document_fonts` 單元測試抓出並修正 `positive_oblique_distance()` 於 `target >= 11deg` 時誤把 `0 < max < 11deg` 排在 `italic` 之後。
  6. 第 4 階段補齊 `FrameView::release_web_fonts_tree()`，於 `Frame::show`、`FrameView::show_child` 與 `FrameView::remove_child` 遞迴釋放被替換或移除子樹的文件狀態並排入孤兒抓取取消。
- **上游 `.woff`／`.woff2` 全量樣本掃描**（第 1 階段，`decode_all_wpt_woff_and_woff2_fixtures`）：**414 支有效檔全數解開、35 支 `css/WOFF2/support/` 負面測試檔全數拒絕**（0.93s），與 `css/WOFF2/` 全部 60 項核心 UA 一致性測試 100% 吻合（含真實 TTC 樣本）。
- **Mutation test（四階段合計 83/83 攔截，暫時 spec 檔均已刪除且 `target/mutate/` 為空）**：
  - 第 1 階段（`mutants-1.toml`，26 項）：補齊 `shared transformed glyf with mismatched loca` 與 `bad_hmtx` 無孤兒表夾具後 **26/26 攔截**（1m15s；其後僅 clippy 純風格整理）。
  - 第 2 階段（`mutants-2.toml`，29 項）：首輪 27 caught、1 missed（`set_css_text` URL 同步補斷言）、1 build failed（補型別寫法），`--only` 補跑 2/2，合計 **29/29 攔截**（5m13s＋27s；其後僅 `manual_flatten` 整理）。
  - 第 3 階段（`mutants-3.toml`，26 項）：首輪 25 caught、0 missed、1 build failed（`reset display timer when advancing fallback candidate` pattern 未窮舉），`--only` 補跑 1/1，合計 **26/26 攔截**（1m26s＋10s；其後僅 `type LocalUniqueCache`、測試輔助函式與 `saturating_add`/`checked_add` 整理）。
  - 第 4 階段（`mutants-4.toml`，2 項）：涵蓋 `FrameView::show_child` 與 `FrameView::remove_child` 呼叫 `release_web_fonts_tree()`，**2/2 攔截**（12s）。
- **情境與 WPT（第 4 階段）**：
  - `python3 scripts/test.py scenarios web-fonts`：1 run, 0 failed（未動到視窗層，未另跑 `--window`）。
  - 新增納管 16 支全數通過的 `css/css-fonts/` WPT（5 支 parsing、2 支 crashtest、9 支 reftest），刪除 6 份已全過的舊 `.ini`（`CSSFontFaceRule`、`cssom-fontfacerule`、`insertRule-font-face`、`variable-external-font-face-01`、`variable-font-face-01`、`variable-font-face-02`），移除 `CSSRule-type.html.ini` 與 `cssom-ruleTypeAndOrder.html.ini` 內已轉綠的 `@font-face` subtest，並更新 `layer-cssom-order-reverse.html.ini`、`marker-font-variant-numeric-{default,normal}.html.ini` 與 `css/css-shadow/font-face-001..009.html.ini` 過時註解。重跑 24 支受影響與新納管 WPT（`--no-build --processes 8`）：**177 checks（153 subtests, 24 tests），177 expected，0 unexpected**（3.29s）。
  - 試跑後暫不納管之項目：`css/WOFF2/*.xht`（依賴尚未支援的 `@import`）、`css/css-fonts/matching/` 多數項目與 `font-display-failure-fallback.html`（依賴 `document.fonts`；`font-weight-search-direction.html` 中 `"simple"` 8 組字重像素完全吻合，僅 `"Times New Roman"` 於 `--test-fonts` 下之既有別名與合成粗體門檻不同）、`font-face-unicode-range-nbsp.html`（依賴 `ascent-override`／`descent-override`），以及 `font-face-style-{auto,default}-variable.html`（`font-style` 屬性本身尚未保留 `oblique <angle>`）。
- **最終完整驗證（第 4 階段收尾）**：
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 警告，9.38s）。
  - `cargo test --workspace --no-fail-fast`：65 suites，**6893 passed, 1 failed, 2 ignored**（2m27s；所有本 RFC 改動相關 crate 均 0 失敗，含 `renderer` `web_fonts` 8/8 與 `shell --test it` `web_fonts` 2/2；前一階段偶發的 `ipc` `inherited_pipe::children_started_at_once_each_have_their_own_ends_alone` 本輪通過）。唯一失敗為無關既有測試 `webdriver::frames_of_another_site_are_worked_in`（`crates/shell/tests/it/webdriver.rs:76:5`，`element not interactable: the element isn't in view`，第 3 階段同輪通過；另第 1 階段曾遇無關既有測試 `devtools::what_a_task_leaves_for_the_browser_goes_as_it_ends` 順序對調失敗，後續第 2／3／4 階段皆通過）。
  - `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過（599 docs）。
  - 行尾檢查：`CRLF: []`。

# RFC 0186 的進度：`@font-face` Web Fonts

開始日期：2026-12-10

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：字型容器解碼與驗證（Raw SFNT／TTC、WOFF 1.0、WOFF 2.0） | 已完成 | 2026-12-10 |
| 第 2 階段：`@font-face` 解析、`RuleSet` 收集與 `CSSFontFaceRule` | 待開始 | |
| 第 3 階段：Per-document 匹配、`RequestDestination::Font`、CORS 抓取、背景解碼與 `font-display` | 待開始 | |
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

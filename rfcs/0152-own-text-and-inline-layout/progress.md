# RFC 0152 的進度：自寫文字引擎與 CSS inline layout，移除 parley 依賴

開始日期：2026-12-03

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：`text` crate 完整實作與對拍驗證 | 完成 | 2026-12-03 |
| 第 2 段：網頁與 Browser 字型側整體切換（`crates/layout`＋`crates/browser`） | 未開始 | |
| 第 3 段：瀏覽器 UI 側整體切換（`crates/ui`＋`crates/shell`） | 未開始 | |
| 第 4 段：移除 `parley` fork 與收尾 | 未開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `crates/text` 獨立建置、無 `unsafe`、不依賴 `dom`／`css`／`computed_style`／`taffy`／`protocol`／`browser`／`ui` | `scripts/sanity.py deps`、`unsafe`、`boundary`、`numerics`、`spans`、`tests`、`docs` 全數通過；`cargo clippy --workspace --all-targets -- -D warnings` 零警告 |
| 上游原版 `fontique 0.13` 搭配 `em == 0` 過濾、主字型 fast path、`FontFallbackMap` 與 `FontDataService` 協定 | `crates/text/tests/it/fonts.rs`、`font_service.rs`、`crates/text/src/font_families.rs` 單元測試通過；`FontContext::generation()` 變更時自動清除 shaping 快取 |
| Unicode 文字分析（UAX #9 Bidi 含純 LTR fast path、UAX #24 Script 含括號配對、UTS #51 Emoji、UAX #14 換行查表、UAX #29 grapheme/word） | `crates/text/src/analysis/` 15 項單元測試（含 50,000 次亂數長字串與 ICU4X 對拍、查表新鮮度驗證）＋ `tests/it/analysis.rs` 通過 |
| `harfrust 0.15` shaping、`space_reach` OpenType 規則分析、word 與 layout 兩層快取、`Arc<ShapedText>`／`GlyphSpan` 零拷貝共享 | `tests/it/shape_cache.rs`、`shape_words.rs`、`shape_words_space.rs`（以 `write-fonts` 合成 GSUB/GPOS/`kern`/GDEF/AAT 字型驗證全部規則）全數通過，debug build 同步逐次與整段重排對拍 |
| 單行排版 `shape_line`（視覺重排、游標、點擊命中與混合 Bidi 分裂選取）與既有 `parley` 輸出對拍 | `tests/it/line.rs` 與 `tests/it/parley_parity.rs`（14 組涵蓋 ASCII、kerning 開關、ligature、letter/word spacing、2x 縮放、組合標記、LTR/RTL/混合 Bidi、tab、fallback 的對拍案例，寬度與 glyph 座標誤差 `< 0.01 px`）全數通過 |

## 做過的檢查

### 第 1 段（2026-12-03，Windows 11）

- `cargo test -p text`：60 項通過（單元測試 18 項＋整合測試 `tests/it/` 42 項），0 失敗。
- `python scripts/test.py mutate rfcs/0152-own-text-and-inline-layout/mutations-stage1.toml`：26 / 26 條全數抓到（100%），所有原始檔皆已還原：
  - `fonts.rs`（6 條）：`font_has_usable_em` 放行 `em=0`、`register_fonts` 放行 `em=0`、`needs_synthetic_bold` 門檻錯誤、略過 1/64 px `layout_unit` 捨入、略過主字型 fast path、`register_fonts` 未遞增 `generation`。
  - `font_families.rs`（2 條）：略過平台別名、略過 Linux metric-compatible 後備清單。
  - `font_service.rs`（1 條）：`loaded_counts` 回傳常數導致未觸發 `generation` 遞增。
  - `analysis/`（6 條）：純 LTR fast path 誤收 RTL、`reorder_visual` 略過反轉、略過開頭中性字元 script 回填、忽略 VS15 文字呈現選擇器、中斷 ZWJ emoji 鏈、略過快速換行查表。
  - `shape/space.rs`（3 條）：提高 `MAX_BESIDE` 上限、忽略 rare features、忽略 `IGNORE_BASE_GLYPHS` 旗標。
  - `shape/words.rs`（2 條）：`MAX_WORD_CHARS` 差一錯誤、允許 Arabic 進 word 切分。
  - `shape/cache.rs`（1 條）：停用 layout 快取命中。
  - `shape/mod.rs`（3 條）：tab 不轉空白、有 `letter-spacing` 時未關閉 ligature、`cluster_delta` 忽略 `word-spacing`。
  - `line.rs`（2 條）：`byte_in_cluster` 略過 RTL 反轉、`shape_line` 略過視覺重排。
- `scripts/sanity.py` 全套 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：全數通過。
- `cargo fmt --check`：通過；新舊檔案皆為純 LF。
- `cargo clippy --workspace --all-targets -- -D warnings`：零警告通過。
- `cargo test --workspace`：62 個測試 binary，5,881 項通過、0 失敗、2 忽略。

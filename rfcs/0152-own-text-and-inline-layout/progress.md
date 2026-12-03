# RFC 0152 的進度：自寫文字引擎與 CSS inline layout，移除 parley 依賴

開始日期：2026-12-03

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：`text` crate 完整實作與對拍驗證 | 完成 | 2026-12-03 |
| 第 2 段：網頁與 Browser 字型側整體切換（`crates/layout`＋`crates/browser`） | 完成 | 2026-12-03 |
| 第 3 段：瀏覽器 UI 側整體切換（`crates/ui`＋`crates/shell`） | 完成 | 2026-12-03 |
| 第 4 段：移除 `parley` fork 與收尾 | 未開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `crates/text` 獨立建置、無 `unsafe`、不依賴 `dom`／`css`／`computed_style`／`taffy`／`protocol`／`browser`／`ui` | `scripts/sanity.py deps`、`unsafe`、`boundary`、`numerics`、`spans`、`tests`、`docs` 全數通過；`cargo clippy --workspace --all-targets -- -D warnings` 零警告 |
| 上游原版 `fontique 0.13` 搭配 `em == 0` 過濾、主字型 fast path、`FontFallbackMap` 與 `FontDataService` 協定 | `crates/text/tests/it/fonts.rs`、`font_service.rs`、`crates/text/src/font_families.rs` 單元測試通過；`FontContext::generation()` 變更時自動清除 shaping 快取 |
| Unicode 文字分析（UAX #9 Bidi 含純 LTR fast path、UAX #24 Script 含括號配對、UTS #51 Emoji、UAX #14 換行查表、UAX #29 grapheme/word） | `crates/text/src/analysis/` 15 項單元測試（含 50,000 次亂數長字串與 ICU4X 對拍、查表新鮮度驗證）＋ `tests/it/analysis.rs` 通過 |
| `harfrust 0.15` shaping、`space_reach` OpenType 規則分析、word 與 layout 兩層快取、`Arc<ShapedText>`／`GlyphSpan` 零拷貝共享 | `tests/it/shape_cache.rs`、`shape_words.rs`、`shape_words_space.rs`（以 `write-fonts` 合成 GSUB/GPOS/`kern`/GDEF/AAT 字型驗證全部規則）全數通過，debug build 同步逐次與整段重排對拍 |
| 單行排版 `shape_line`（視覺重排、游標、點擊命中與混合 Bidi 分裂選取）與既有 `parley` 輸出對拍 | `tests/it/line.rs` 與 `tests/it/parley_parity.rs`（14 組涵蓋 ASCII、kerning 開關、ligature、letter/word spacing、2x 縮放、組合標記、LTR/RTL/混合 Bidi、tab、fallback 的對拍案例，寬度與 glyph 座標誤差 `< 0.01 px`）全數通過 |
| `crates/layout`、`crates/renderer`、`crates/browser` 全面移除 `parley` 依賴並切換至 `text`（刪除重複的 `layout` 字型模組與 `renderer` 轉匯出） | `crates/layout/Cargo.toml`、`crates/renderer/Cargo.toml`、`crates/browser/Cargo.toml` 不再依賴 `parley`；`cargo test -p layout -p renderer -p browser` 與 `scripts/sanity.py` 全項通過 |
| 自寫 Blink 式 CSS inline layout 與 `Copy` `InlineBreakToken` 拉取式斷行器（`OpenTag`/`CloseTag` 一等邊界、`tab-size`、軟連字號、hanging spaces / `break-spaces`、`overflow-wrap`、獨立對齊子樹、`FloatTrial` 與 `compute_content_widths`） | `crates/layout/src/inline.rs` 10 項單元測試、`crates/layout/tests/it/` 491 項整合測試、reftest 168 項與相關 WPT 套件全數通過 |
| `crates/ui` 與 `crates/shell` 全面移除 `parley` 依賴，改以 `ui::text`（`LabelStyle`／`TextLine`）與 `ui::text_editor::SingleLineEditor`（視覺 Bidi 方向鍵、UAX #29 分詞、滑鼠選取與 IME preedit）驅動全部 UI 元件 | `crates/ui/Cargo.toml` 改依賴 `text`、`crates/shell/Cargo.toml` 移除 `parley` 且不直依 `text`；`cargo test -p ui -p shell`、`scenarios`（含 `--window` 截圖檢視）與 `scripts/sanity.py` 全項通過 |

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

### 第 2 段（2026-12-03，Windows 11）

- `cargo test -p text -p layout`：`text` 62 項（單元 18＋整合 44）、`layout` 530 項（單元 39，含新增 `inline::tests` 10 項＋整合 491）全數通過。
- `python scripts/test.py reftest`：168 / 168 通過（1x 與 2x 縮放，0 非預期）。
- WPT 相關目錄全數通過、0 非預期：
  - `css/css-text/`＋`css/css-sizing/`：6,430 checks（548 測試，0 非預期）。
  - `css/css-inline/`（於 `css/css-text/` 首次對拍併跑）：全數符合預期。
  - `css/css-text-decor/`＋`css/css-writing-modes/`＋`css/css-fonts/`＋`svg/text/`：6,086 checks（301 測試，0 非預期）。
  - `css/css-overflow/`＋`html/canvas/`：2,710 checks（1,298 測試，0 非預期）。
  - `css/css-pseudo/`：597 checks（183 測試，0 非預期）。
  - `css/CSS2/linebox/`＋`css/CSS2/floats/`＋`css/CSS2/floats-clear/`＋`css/CSS2/bidi-text/`＋`css/CSS2/visudet/`：1,350 checks（1 skipped，原失敗的 `line-breaking-font-size-zero-001.html` 修正後重跑通過）。
  - `css/CSS2/normal-flow/`＋`css/CSS2/generated-content/`＋`css/CSS2/lists/`＋`css/CSS2/tables/`＋`css/css-text/animations/text-indent-composition.html`：1,022 checks（868 測試，0 非預期）。註：`text-indent-composition.html` 在 32 process 併發測試中曾偶發一次無 panic 的 Dx12 crash，於前後兩次執行皆正常通過。
- WPT 對拍期間抓到並修掉的 5 項邊界問題：
  1. `ends_grapheme` 以 grapheme 邊界施加 `letter-spacing` 並跳過尾隨 default-ignorable 控制字元（修正 `letter-spacing-ligatures-004.html` 高棉文 `.notdef` 與 `letter-spacing-control-chars-001.html` ZWNJ）。
  2. `inline.rs` 軟斷行僅允許落在 `is_grapheme_start()`（修正 `word-break-break-all-008.html` 天城文合字被拆斷）。
  3. `analysis/mod.rs` 後處理確保 `U+FFFC` 前後在非強制換行旁皆具備軟斷行機會（即使緊鄰 UAX #14 LB13/LB14 括號，修正 `line-breaking-font-size-zero-001.html`），並對 `scaled_metrics` / `selected_font_metrics` 加上 `size <= 0.0` 防護。
  4. `shape/mod.rs` 將 emoji 字型選擇移至每 grapheme 的 `selector.configure` 而不於 `itemize` 拆分 run（避免無 emoji 字型時將 `"X\u{1F600}X"` 切出多餘 run，修正 `text_rects::utf16_offsets`）。
  5. `shape/mod.rs` 保留軟連字號的 0-advance HarfBuzz glyph，對齊軟連字號行尾定位行為。
- WPT `.ini` 調整（因 `LineSegmenter::new_auto` 啟用泰文／緬甸文詞界偵測，符合 CSS Text 3 規範）：
  - 移除 6 份原本 FAIL、現已 PASS 的 `.ini`：`word-break-normal-002.html.ini`、`word-break-normal-003.html.ini`、`word-break-normal-th-000.html.ini`、`word-break-normal-th-001.html.ini`、`word-break-normal-my-000.html.ini`、`word-break-keep-all-003.html.ini`。
  - 新增 `tests/wpt/metadata/css/css-text/word-break/word-break-manual-001.html.ini`（CSS Text 4 `word-break: manual` 尚未支援；先前因缺乏泰文斷行而巧合通過）。
  - 同步更新 `docs/limitations.md`：移除已自然解決的 `overflow-wrap: break-word`／`anywhere` 在 `word-break: keep-all` 下不斷行與 `pre-wrap` min-content 掛尾空白限制，並將已移出 `layout` 的 `font_families` 與 `parley` 說明改指現行實作。
- `python scripts/test.py mutate rfcs/0152-own-text-and-inline-layout/mutations-stage2.toml`：26 / 26 條全數抓到（100%），所有原始檔皆已還原：
  - `crates/layout/src/inline.rs`（19 條）：`tab_advance` 略過 `interval <= 0` 與 `min_advance`、`BoxMetrics::from_font` 改用 `ceil`、`shift_from_parent` `Sub`/`Middle` 公式錯誤、`compute_content_widths` 將 `BreakWord` 誤作 `Anywhere` 或忽略 `SoftHyphens::NoBreak`、`try_line` 允許 float 排在下方 float 旁／略過 `OpenTag` 邊界黏附／略過軟斷行 grapheme 檢查／讓掛尾空白觸發換行／略過 `overflow-wrap` 緊急斷點／忽略 `line_after_final_break`、`mark_opportunity_after_soft_hyphen` 略過連字號溢位回退、`compute_hanging_advance` 允許 `break-spaces` 掛尾、`LineBoxMetrics::finish` 略過 `top`/`bottom` 獨立子樹擴張、`align_line` 略過 RTL 溢位左移、`materialize_line` 略過 UAX #9 L2 重排。
  - `crates/layout/src/text.rs`（3 條）：`break_beside_floats` 略過回捲落到下一行的 float、略過溢位行往下避開 float、`holds_content` 忽略強制換行。
  - `crates/text/src/` 第 2 段修正（4 條）：`scaled_metrics` 略過 `size <= 0.0` 防護、`analysis/mod.rs` 略過 `U+FFFC` 軟斷行後處理、`shape/mod.rs` `ends_grapheme` 恆真或未跳過尾隨 default-ignorable。
- `scripts/sanity.py` 全套 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：全數通過。
- `cargo fmt --check`：通過；新舊檔案皆為純 LF。
- `cargo clippy --workspace --all-targets -- -D warnings`：零警告通過。
- `cargo test --workspace`：62 個測試 binary，5,890 項通過、0 失敗、2 忽略。

### 第 3 段（2026-12-03，Windows 11）

- `cargo test -p ui -p shell`：`ui` 60 項單元測試（含新增 `text::tests` 1 項與 `text_editor::tests` 8 項，涵蓋空行游標高度、grapheme／詞界編輯、混合 Bidi 視覺左右鍵移動與分裂選取、ligature 游標切分、滑鼠點擊／拖曳／Shift 選取與 IME preedit）與 `shell` 全部單元及整合測試（113 項單元測試＋整合測試）全數通過。
- `python scripts/test.py scenarios`：110 輪 headless 情境全數通過（0 失敗）。
- `python scripts/test.py scenarios --window navigation typing list-box popup-blocker sad-tab sidebar tab-strip`：9 份真視窗情境（含 `sidebar-collapse`、`sidebar-scroll`）全數通過（0 失敗）；已檢視 `target/automation-results/` 截圖（`list-box/menu-open.png`、`popup-blocker/bubble-horizontal.png`、`sad-tab/sad-tab.png`、`sidebar/sidebar.png`、`tab-strip/tab-strip.png`），確認字體排版、粗體標題、淡出裁切、下拉選單與網址列對齊皆無異常。
- `python scripts/test.py mutate rfcs/0152-own-text-and-inline-layout/mutations-stage3.toml`：18 / 18 條全數抓到（100%），所有原始檔皆已還原：
  - `crates/ui/src/text.rs`（4 條）：空行失去 fallback metrics、`label_styled` 忽略 `bold`／`rtl`、`paint_glyphs` 漏加 `origin.x` 位移。
  - `crates/ui/src/text_editor.rs`（13 條）：`VisualCell::left_caret`／`right_caret` 忽略 `is_rtl`、`backdelete` 退回單字元刪除、`backdelete_word`／`delete_word` 誤用 grapheme 邊界、`step_visual_grapheme` 略過非 Shift 收合選取、`step_visual_word` 忽略 RTL cell 方向、`replace_range` 忽略 IME compose 區間、`clear_compose` 未清除 preedit、`ime_cursor_area` 忽略 compose 寬度、`build_visual_cells` 未切分 ligature、`visual_slot` 忽略 `Affinity::Upstream`、`visual_hit_test` 忽略中點判定。
  - `crates/shell/src/omnibox.rs`（1 條）：`paint_text` 未隨游標向右捲動。
- `scripts/sanity.py` 全套 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：全數通過。
- `cargo fmt --check`：通過；新舊檔案皆為純 LF。
- `cargo clippy --workspace --all-targets -- -D warnings`：零警告通過。
- `cargo test --workspace`：62 個測試 binary，5,899 項通過、0 失敗、2 忽略。

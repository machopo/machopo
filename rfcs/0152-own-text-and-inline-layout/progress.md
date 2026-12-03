# RFC 0152 的進度：自寫文字引擎與 CSS inline layout，移除 parley 依賴

開始日期：2026-12-03。完成日期：2026-12-03（Windows 11 x86_64）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：`text` crate 完整實作與對拍驗證（零修改 `fontique 0.13`＋`em == 0` 過濾＋`FontService`＋`FontFallbackMap` 別名＋UAX #9/24/14/29 與 UTS #51 分析＋`harfrust 0.15` 雙層快取與 `space_reach`＋單行 `shape_line`） | 已完成 | 2026-12-03 |
| 第 2 段：網頁與 Browser 字型側整體切換（`crates/layout` 自寫 Blink 式 `inline.rs`、`Copy` `InlineBreakToken`、`OpenTag`/`CloseTag` 一等邊界、`LineBreaker`、`FloatTrial` 與獨立對齊子樹；`layout`/`renderer`/`browser` 全面脫離 `parley`） | 已完成 | 2026-12-03 |
| 第 3 段：瀏覽器 UI 側整體切換（`crates/ui` 新增 `LabelStyle`/`TextLine` 與 `SingleLineEditor` 視覺 Bidi 移動、UAX #29 分詞、滑鼠選取與 IME preedit；`crates/shell` 全面移除 `parley` 且不直接依賴 `text`） | 已完成 | 2026-12-03 |
| 第 4 段：移除 `parley` fork 與收尾（`parley_parity` 改寫為黃金測試 `shaping_golden`、`layout` 測試檔改名、移除 `Cargo.toml`/`third_party.toml`/`patches/parley/`/`sanity.py`/`speedometer` 殘留、`Cargo.lock` 與 fuzz lockfile 單一版本去重、全庫文件與 RFC 收尾） | 已完成 | 2026-12-03 |

## 驗收

| 領域與項目 | 怎麼驗證 |
| --- | --- |
| **`crates/text` 邊界與核心字型層**：無 `unsafe`、不依賴 `dom`／`css`／`computed_style`／`taffy`／`protocol`／`browser`／`ui`；零修改上游 `fontique 0.13` 搭配 `em == 0` 過濾、`FontSelector` 主字型快速路徑與 debug 交叉比對、`FontFallbackMap` 別名表、`FontDataService` 跨行程字型服務與 `FontContext::generation()` 自動清除 shaping 快取 | `cargo test -p text`、`python scripts/sanity.py deps`、`python scripts/sanity.py unsafe`、`python scripts/sanity.py boundary` |
| **Unicode 文字分析、Shaping 與雙層快取**：UAX #9 Bidi（含純 LTR fast path）、UAX #24 Script（含括號配對）、UTS #51 Emoji、UAX #14 快速斷行表（debug 與 ICU4X 整段比對）、UAX #29 grapheme/word；`harfrust 0.15` shaping、`space_reach` OpenType 規則分析、段落與字詞雙層快取（debug 逐次與整段重排比對）、`Arc<ShapedText>`／`GlyphSpan` 零拷貝共享、單行 `shape_line` 與 14 組確定性黃金測試（原第 1 段與 `parley` 對拍誤差 `< 0.01 px`） | `cargo test -p text --test it`（含 `analysis`、`shape_cache`、`shape_words`、`shape_words_space`、`line`、`shaping_golden`） |
| **網頁 CSS Inline Layout 與 Browser 字型服務**：`crates/layout`、`crates/renderer`、`crates/browser` 全面脫離 `parley`；Blink 式 `layout::inline`（`PreparedItem` 含 `OpenTag`/`CloseTag` 一等邊界、`Copy` `InlineBreakToken`、`LineBreaker` 含 `tab-size`／軟連字號／hanging whitespace／`overflow-wrap`／`FloatTrial`、獨立對齊子樹與 `compute_content_widths`）；`canvas_text`、`svg_text` 與 `font_service` 全數轉接 `text` | `cargo test -p layout -p renderer -p browser`、`python scripts/test.py reftest`、`python scripts/test.py wpt`（相關文字／排版目錄） |
| **瀏覽器 UI 與網址列單行編輯器**：`crates/ui` 以 `LabelStyle`/`TextLine` 與 `SingleLineEditor`（視覺 Bidi 方向鍵、邏輯選區與分裂選取繪製、UAX #29 詞界移動刪除、連字游標切分、滑鼠拖曳選取與 IME preedit）取代 `parley`；`crates/shell` 零直接依賴 `parley` 與 `text`，通過 headless 與真視窗情境及手動桌面確認 | `cargo test -p ui -p shell`、`python scripts/test.py scenarios`、`python scripts/test.py scenarios --window` |
| **`parley` 徹底移除與依賴樹收斂**：workspace 與所有 crate `Cargo.toml`、`third_party.toml`、`patches/parley/`、`scripts/sanity.py`、`scripts/ci.py`、`scripts/bench/speedometer/` 與全庫現況文件零殘留；`Cargo.lock` 與 `crates/browser/fuzz/Cargo.lock` 零 `parley*` 套件且 `fontique 0.13.0`、`harfrust 0.15.0`、`skrifa 0.49.0`、`read-fonts 0.46.0`、`icu_properties`/`icu_segmenter`/`icu_normalizer 2.3.0`、`unicode-bidi 0.3.18` 全數為單一版本 | `python scripts/ci.py third-party`、`python scripts/sanity.py` 全 7 項、`python -m unittest discover -s scripts/bench/speedometer -p speedometer_test.py`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` |

## 做過的檢查

全部四段皆於 Windows 11 x86_64（`rust-toolchain.toml` 釘住之 toolchain）完成實作與驗證：

- **Mutation test（總計 70 / 70 全數抓到，0 存活、0 編譯失敗，所有原檔皆已還原）**：
  - 第 1 段（`rfcs/0152-own-text-and-inline-layout/mutations-stage1.toml`，**26 / 26**）：`fonts.rs`（6 條：`em=0` 過濾、`needs_synthetic_bold`、`layout_unit` 捨入、主字型 fast path、`generation`）、`font_families.rs`（2 條）、`font_service.rs`（1 條）、`analysis/`（6 條：LTR fast path、`reorder_visual`、script 回填、VS15、ZWJ、快速斷行表）、`shape/space.rs`（3 條）、`shape/words.rs`（2 條）、`shape/cache.rs`（1 條）、`shape/mod.rs`（3 條）、`line.rs`（2 條）。
  - 第 2 段（`rfcs/0152-own-text-and-inline-layout/mutations-stage2.toml`，**26 / 26**）：`crates/layout/src/inline.rs`（19 條：`tab_advance`、`BoxMetrics`、`shift_from_parent`、`compute_content_widths`、`try_line`、`mark_opportunity_after_soft_hyphen`、`compute_hanging_advance`、`LineBoxMetrics::finish`、`align_line`、`materialize_line`）、`crates/layout/src/text.rs`（3 條：`break_beside_floats`、`holds_content`）、`crates/text/src/` 第 2 段修正（4 條：`scaled_metrics` `size <= 0`、`U+FFFC` 斷行、`ends_grapheme`）。
  - 第 3 段（`rfcs/0152-own-text-and-inline-layout/mutations-stage3.toml`，**18 / 18**）：`crates/ui/src/text.rs`（4 條）、`crates/ui/src/text_editor.rs`（13 條：視覺左右鍵、Bidi 選取、UAX #29 詞界、IME compose、連字切分、`Affinity::Upstream`、滑鼠命中）、`crates/shell/src/omnibox.rs`（1 條：水平捲動）。
- **像素回歸與 WPT 對拍（第 2 段完成，第 4 段重跑 reftest 與 scenarios 確認零回歸）**：
  - `python scripts/test.py reftest`：168 / 168 通過（1x 與 2x 縮放，0 非預期）。
  - WPT 相關目錄全數通過（合計 18,195 checks，0 非預期）：`css/css-text/`＋`css/css-sizing/`（6,430 checks）、`css/css-inline/`、`css/css-text-decor/`＋`css/css-writing-modes/`＋`css/css-fonts/`＋`svg/text/`（6,086 checks）、`css/css-overflow/`＋`html/canvas/`（2,710 checks）、`css/css-pseudo/`（597 checks）、`css/CSS2/{linebox,floats,floats-clear,bidi-text,visudet}/`（1,350 checks）、`css/CSS2/{normal-flow,generated-content,lists,tables}/`＋`text-indent-composition.html`（1,022 checks）。
  - WPT 對拍找到並修正的 5 項邊界問題：`ends_grapheme` 跳過尾隨 default-ignorable 控制字元、軟斷行強制落在 `is_grapheme_start()`、`U+FFFC` 前後補上軟斷行機會與 `size <= 0` 度量防護、emoji 字型選擇改為每 grapheme 而不於 `itemize` 拆分 run、保留軟連字號 0-advance glyph。
  - WPT `.ini` 調整（因 `LineSegmenter::new_auto` 啟用泰文／緬甸文詞界偵測符合 CSS Text 3）：移除 6 份原本 FAIL 現已 PASS 的 `.ini`（`word-break-normal-002`/`003`/`th-000`/`th-001`/`my-000`、`word-break-keep-all-003`），並新增尚未實作的 CSS Text 4 `word-break-manual-001.html.ini`。
- **瀏覽器視窗與情境驗證（第 3 段與第 4 段）**：
  - `python scripts/test.py scenarios`：110 / 110 headless 情境通過（0 失敗）。
  - `python scripts/test.py scenarios --window navigation typing list-box popup-blocker sad-tab sidebar tab-strip`：9 / 9 真視窗情境通過（0 失敗），目視檢視 `target/automation-results/` 截圖確認字型、粗體標題、裁切、下拉選單與網址列對齊無誤。
  - 2026-12-03 使用者於 Windows 11 實開 `cargo run` 桌面視窗手動確認工具列、側邊欄、網址列編輯與網頁文字渲染均正常。
- **第 4 段最終收尾檢查（2026-12-03，Windows 11 x86_64）**：
  - `Cargo.lock` 與 `crates/browser/fuzz/Cargo.lock` 去重驗證：0 個 `parley*` 套件；`fontique`（`0.13.0`）、`harfrust`（`0.15.0`）、`skrifa`（`0.49.0`）、`read-fonts`（`0.46.0`）、`icu_properties`/`icu_segmenter`/`icu_normalizer`（`2.3.0`）、`unicode-bidi`（`0.3.18`）全數單一版本。
  - `python -m unittest discover -s scripts/bench/speedometer -p speedometer_test.py`（`CategoryTests`）：10 / 10 通過。
  - `python scripts/ci.py third-party`：通過。
  - `python scripts/sanity.py` 全套 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：全數通過。
  - `cargo fmt --check`：通過；全部修改與新增檔案均為純 LF。
  - `cargo clippy --workspace --all-targets -- -D warnings`：零警告通過。
  - `cargo test --workspace`（rebase 至 `origin/main` `d464fa3f` 後）：62 個測試 binary，5,901 項通過、0 失敗、2 忽略。

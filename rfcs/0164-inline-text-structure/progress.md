# RFC 0164 的進度：行內文字的結構

開始日期：2026-12-06。
完成日期：2026-12-07（Linux x86_64，Fedora 45；`rust-toolchain.toml` 釘的 toolchain）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 讀的問法收成一套 | ✅ | 2026-12-06 |
| 2. 走哪條路在一個地方決定 | ✅ | 2026-12-06 |
| 3. 位置的提示和留下來的快路 | ✅ | 2026-12-06 |
| 4a. 斷行照 item 的種類拆、退到哪寫一次 | ✅ | 2026-12-06 |
| P. 準備內容（插在 4a 和 4b 之間；「已決定的事項」第 7、9 條） | ✅ | 2026-12-07 |
| P1. 查準備內容的時間在哪 | ✅ | 2026-12-06 |
| P2. shaping 的段落快取分兩代 | ✅ | 2026-12-06 |
| P3. 兩邊的文字照同樣的細項取樣 | ✅ | 2026-12-06 |
| P4. 每份行內內容的固定成本：整段同一個樣式時不替每個字元寫 | ✅ | 2026-12-06 |
| P4. 同上：收集時連續的 ASCII 整段附加 | ✅ | 2026-12-06 |
| P4. 同上：字型家族的型別只留一份 | ✅ | 2026-12-07 |
| P4. 同上：一份字型描述一個解析好的字型，一張表 | ✅ | 2026-12-07 |
| P4. 同上：shaping 的快取用解析好的字型的號碼 | 不做（「已決定的事項」第 10 條） | 2026-12-07 |
| P5. 第一次 shaping：整個字問一次字型、找字尾跳過一般的 byte、一段裡上一個字型沿用 | ✅（「已決定的事項」第 11 條） | 2026-12-07 |
| 4b. 階段之間交接的型別寫明誰產生、誰讀 | ✅ | 2026-12-07 |
| 4b. min-content 的文字一個字一個字讀位置表 | 試過，比較慢，撤掉（「已決定的事項」第 12 條） | 2026-12-07 |
| 4b. 「哪裡可以斷」的規則只寫一份，斷行和量內容寬度共用 | ✅ | 2026-12-07 |
| 4b. 不換行的樣式也一段一段拿 | ✅ | 2026-12-07 |
| 5a. 文字的 item 是一段樣式（只動 `layout`） | ✅ | 2026-12-07 |
| 5b-1. 一片文字的 metrics 是樣式的第一個可用字型的（fragment 照舊一個字型一片） | ✅ | 2026-12-07 |
| 5b-2. 一個 item 一片 fragment，裡面可以有幾種字型 | ✅ | 2026-12-07 |
| 6. 交給 shaping 的樣式是範圍（整段一種的已經在 P4 做了，剩下多種樣式的） | ✅（「已決定的事項」第 21 條；`word-break` 的規則沒有動） | 2026-12-07 |
| 7. 選字型：先用第一個字型 shaping，缺 glyph 的才問別的字型（原本的題目「長文走字詞快取」不成立） | ✅（「已決定的事項」第 17 條） | 2026-12-07 |
| 7. 選字型：第一個字型缺的範圍交給別的字型 shaping | 試過兩種，都不留（「已決定的事項」第 18 條）；留下 Latin fallback 的修正 | 2026-12-07 |
| 收合空白：原樣留下的文字一句拿一次、text node 的長度不另外數（「已決定的事項」第 22 條） | ✅ | 2026-12-07 |
| 8. 檔案照階段分：`layout` 的 `inline/` 目錄（「已決定的事項」第 19 條） | ✅ | 2026-12-07 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 「放不下時退到哪」寫一次（`LineTrial::end_before_overflow`）；斷行照 item 的種類分函式 | `rg 'emergency_boundary.take' crates/layout/src/inline/{items,break_lines,widths,line_box}.rs` 只有一處；`mutants-4a.toml` 的 15 條 |
| 位置的提示留著有量測的理由；驗證提示的地方一個（`ShapedText::hinted_in`） | 「第 3 段：位置的提示用了多少」的兩張表；`mutants-3.toml` |
| 一段多寬只有讀位置表和逐個 cluster 兩種 | `ShapedText::advance_of`；`mutants-1.toml` 的 5 條 |
| 一段文字要不要一段一段拿，樣式和行的條件只在 `StretchStart::takes_stretch` | `rg 'unspaced' crates/layout/src/inline/{items,break_lines,widths,line_box}.rs`：條件只在那個函式裡；`mutants-2.toml` 的 11 條 |
| 「plain」只指 cluster、「simple」只指 run | `crates/text/README.md` 的「兩個名字」；`rg -i 'plain|simple' crates/text/src crates/layout/src/inline/{items,break_lines,widths,line_box}.rs` 沒有第三種用法 |
| 讀一段文字的入口各對應一個階段；`plain_clusters` 不存在 | `crates/text/README.md` 的「一段 cluster 當成一個讀」；`rg plain_clusters crates` 只剩測試的名字 |
| 一段多寬選哪條路只在一個地方（`ShapedText::advance_of`） | `cargo test -p text shape_stretch`、`shape_records`（建行的一片的寬度：簡單的 run、多個 glyph 的 cluster、有 spacing、從右到左）；debug build 每次讀位置表或 glyph 也逐個 cluster 加一次比對 |
| 文字的 item 是一段樣式；斷行和量內容寬度不照 byte 查每個 cluster 的樣式，也不換算 item 和 run 的編號 | `rg 'text_items_end|StyleCursor|char_styles' crates/layout/src/inline/{items,break_lines,widths,line_box}.rs` 沒有結果；`TextStyles` 只有 `push` 和 `push_run`；`mutants-items.toml` 的 25 條 |
| 一片文字的 ascent、descent 和裝飾線的 metrics 是樣式的第一個可用字型的，不看畫它的字型 | `InlineLayout::text_metrics` 是 `layout` 裡唯一替文字 fragment 選 metrics 的地方（省略號和軟連字號的 hyphen 不經過 `InlineLayout`，在 `substitute_fragment` 照同樣的規則）；`mutants-metrics.toml` 的 5 條 |
| 一行裡一個 item 的文字是一片 fragment，裡面可以有幾種字型；讀 fragment 的地方不假設一片一個字型 | `rg '\.font\(\)|\.embolden\(\)|\.skew\(\)|\.variations\(\)' crates/layout/src crates/paint/src` 沒有對 `TextFragment` 的呼叫（它沒有這些方法了；字型經 `font_runs` 和 `for_each_font_of_visible_glyphs` 讀）；`mutants-fragments.toml` 的 42 條 |
| 「一行能不能結束在這個東西前面」只寫一份，斷行和量內容寬度都問它 | `rg 'prev_wrap|glue_next|prev_was_break_space' crates/layout/src/inline/{items,break_lines,widths,line_box}.rs`：`WrapState` 以外只有讀（填 `StretchStart`、`LineRoom` 的欄位）、斷行一段普通的 cluster 結束時寫回一次，和 `soft_wrap_opportunity_after` 的參數；`mutants-wrap.toml` 的 39 條 |
| 行內排版的程式一個階段一個檔案（`crates/layout/src/inline/`）；`text.rs` 只有找字型、metrics 和單行的 shaping | `crates/layout/src/inline/mod.rs` 開頭列出每個模組是哪個階段；搬動前後逐行比對（「第 8 段：檔案照階段分」） |

## 做過的檢查

每一段做的時候記的，照做的順序；mutation test 的 spec（每段一份 `mutants-*.toml`）在整份做完時刪掉了，它們綁著當時的原文，要看的話在 git 的歷史裡。整份做完時的數字在最後的「整份做完時（2026-12-07）」。

平台：Linux x86_64，Fedora 45；`rust-toolchain.toml` 釘的 toolchain。量測都是 AC 電源、`perf` profile、Chrome for Testing 152.0.7977.82。

### 開始前的基準（2026-12-06）

`main` 的 `11cde9f4`（程式和 `5ade0795` 相同：RFC 0161 rebase 到多了 style 改動的 `main` 之後）。`bench.py speedometer`（兩邊各一次、10 個 iteration，每個 suite 的中位數，ms）：

| Suite | machopo | Chrome | 倍數 |
| --- | ---: | ---: | ---: |
| TodoMVC-JavaScript-ES5 | 28.6 | 26.0 | 1.10 |
| TodoMVC-JavaScript-ES6-Webpack-Complex-DOM | 39.0 | 26.7 | 1.46 |
| TodoMVC-WebComponents | 21.8 | 13.2 | 1.66 |
| TodoMVC-React-Complex-DOM | 30.2 | 26.3 | 1.14 |
| TodoMVC-React-Redux | 26.7 | 26.6 | 1.00 |
| TodoMVC-Backbone | 20.8 | 20.8 | 1.00 |
| TodoMVC-Angular-Complex-DOM | 30.8 | 24.0 | 1.28 |
| TodoMVC-Vue | 23.0 | 16.9 | 1.36 |
| TodoMVC-jQuery | 109.6 | 78.3 | 1.40 |
| TodoMVC-Preact-Complex-DOM | 14.9 | 11.5 | 1.29 |
| TodoMVC-Svelte-Complex-DOM | 14.1 | 10.3 | 1.37 |
| TodoMVC-Lit-Complex-DOM | 19.1 | 14.8 | 1.29 |
| NewsSite-Next | 66.8 | 63.7 | 1.05 |
| NewsSite-Nuxt | 57.6 | 50.5 | 1.14 |
| Editor-CodeMirror | 21.0 | 17.4 | 1.20 |
| Editor-TipTap | 50.6 | 44.5 | 1.13 |
| Charts-observable-plot | 33.2 | 35.4 | 0.94 |
| Charts-chartjs | 59.3 | 60.2 | 0.99 |
| React-Stockcharts-SVG | 75.6 | 58.3 | 1.30 |
| Perf-Dashboard | 48.4 | 46.3 | 1.04 |

blink-perf 的六頁（`bench.py blink-perf --pages layout/ArabicLineLayout.html,layout/hindi-line-layout.html,layout/japanese-kokoro-insert.html,layout/character_fallback.html,layout/latin-ebook.html,layout/line-layout.html --timeout 180`，各一次）：

| 頁 | 單位 | machopo | Chrome | machopo 慢幾倍 |
| --- | --- | ---: | ---: | ---: |
| `ArabicLineLayout` | runs/s | 833 | 593 | 0.711 |
| `hindi-line-layout` | runs/s | 1405 | 2376 | 1.69 |
| `japanese-kokoro-insert` | ms | 25.6 | 44.4 | 0.576 |
| `character_fallback` | ms | 4.7 | 27.2 | 0.172（工具標成可疑：快超過 2 倍） |
| `latin-ebook` | ms | 85.8 | 42.5 | 2.02 |
| `line-layout` | runs/s | 1593 | 931 | 0.584 |

### 第 1 段（2026-12-06）

做了兩件（「已決定的事項」第 3 條）：拿掉 `ShapedText::plain_clusters`（沒有呼叫者；它是 `clusters(range)` 加 `Clusters::plain` 加 `position()`）；`stretch` 裡「讀位置表／把 glyph 加起來／逐個 cluster 加」的選擇和它們的 debug 比對搬進 `ShapedText::advance_of`，`stretch` 呼叫它。算出來的數字都不變。

**動手前撤回的一件**：max-content 用 `f64` 累計、拿掉 `plain_advance`。理由在 RFC 第 1 段的段落（它和斷行捨入的地方不一樣）。

**測試**：沒有新的行為，沒有新的測試。原本經過 `plain_clusters` 測 `Clusters::plain` 的 7 處（`shape_read` 1、`shape_records` 5、`shape_stretch` 1）改成經過測試自己的 `plain_from`（同樣三步），一個測試都沒少：`cargo test -p text` 45 + 109 個、`cargo test -p layout` 58 + 504 個通過。

**mutation test**（`mutants-1.toml`，8 條，`cargo test -p text` 和 `-p layout`，在 `systemd-run --user --scope -p MemoryMax=16G -p MemorySwapMax=0` 底下）：8 條都抓到。`advance_of` 的 6 條：有 spacing 也讀位置表；沒有 spacing 卻逐個 cluster（多個 glyph 的 cluster 那條 debug 比對抓到）；讀位置表的說成沒有 glyph；從不讀位置表；把 glyph 加起來時方向反了；少加第一筆。`stretch` 的 2 條：多算一筆；從右到左時不從最後加回來。

**跑過的檢查**：`cargo fmt --check`、`cargo clippy -p text -p layout --all-targets -- -D warnings`、`sanity.py` 的七項。reftest 和 WPT 沒有跑：這一段沒有改任何算出來的數字，留到第 2 段一起。

**量測**（對 `main` 的 `11cde9f4`；`bench.py speedometer --suites Editor-TipTap,TodoMVC-Preact-Complex-DOM --against main --runs 9`、`bench.py blink-perf --pages …六頁 --against main --runs 5`；中位數和區間）。量了兩次：`advance_of` 是一般的函式時（`4aaeea48`），和標成 `#[inline]` 之後。

| | `main` | `4aaeea48` | | `main`（第二次） | 標成 inline | |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Editor-TipTap（ms） | 50.5（50.1–50.8） | 50.7（50.4–51.0） | +0.4% | 50.5（50.2–50.9） | 51.2（50.7–51.5） | +1.3% |
| TodoMVC-Preact-Complex-DOM（ms） | 15.0（14.6–15.2） | 15.0（14.8–15.3） | +0.0% | 14.9（14.6–15.2） | 15.1（14.7–15.2） | +1.3% |
| `ArabicLineLayout`（runs/s） | 827.7（825.9–829.3） | 820.6（818.0–822.8） | 慢 0.9% | 830.4（827.3–832.8） | 824.3（823.4–825.3） | 慢 0.7% |
| `hindi-line-layout`（runs/s） | 1407.7（1405.8–1408.8） | 1391.7（1387.5–1394.2） | 慢 1.1% | 1401.8（1397.9–1405.6） | 1405.2（1401.9–1408.6） | 快 0.2% |
| `japanese-kokoro-insert`（ms） | 26.0（25.8–26.1） | 26.1（25.9–26.2） | +0.6% | 25.8（25.8–26.0） | 25.9（25.8–26.0） | +0.4% |
| `character_fallback`（ms） | 4.5（4.0–5.1） | 4.6（4.0–5.1） | +3.3% | 4.5（4.0–5.1） | 4.7（4.0–5.1） | +5.6% |
| `latin-ebook`（ms） | 85.7（85.4–85.8） | 82.9（82.6–83.4） | −3.3% | 85.3（85.2–85.6） | 83.9（83.8–84.2） | −1.7% |
| `line-layout`（runs/s） | 1609.3（1607.4–1612.3） | 1612.0（1610.3–1614.3） | 快 0.2% | 1613.4（1610.7–1616.4） | 1633.8（1631.2–1636.8） | 快 1.3% |

這一段沒有改任何算法，兩次的差都在 ±3.3% 以內、方向不一（`character_fallback` 的區間很寬，不算）：是程式碼排列的影響。`stretch` 原本把三條路直接寫在自己（`#[inline]`）裡，搬成一般的函式後每片文字多一次呼叫，一個字一個 run 的兩頁慢約 1%；標成 inline 後 `hindi-line-layout` 回來，`ArabicLineLayout` 還差 0.7%，Editor-TipTap 反而 +1.3%（區間只重疊一點）。留著 inline 的版本，不再追（「已決定的事項」第 4 條）。

### 第 2 段開始前：cluster 是怎麼被讀的（2026-12-06）

臨時的計數器（沒有 commit，量完還原）：斷行（`try_line_by` 和 `plain_stretch`）和量內容寬度（`content_widths_by`）裡，每個 cluster 是從位置表讀的、`plain` 走過的，還是讀成完整的 `Cluster`，後者各是哪個條件擋下來的。`perf` profile、`--single-process`；Speedometer 是 `bench.py speedometer --browser machopo --single-process --iterations 2`（20 個 suite 合計），blink-perf 是各頁單獨跑一次。「位置表」那一列數的是紀錄（一個 cluster 幾個 glyph 時多算），其他列是 cluster。

斷行：

| | Speedometer | `ArabicLineLayout` | `hindi-line-layout` | `japanese-kokoro-insert` | `latin-ebook` | `line-layout` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 從位置表讀 | 1406595（96.0%） | 100.0% | 97.2% | 99.1% | 97.1% | 100.0% |
| 逐個：樣式不換行 | 44951（3.1%） | 0.0% | 0.0% | — | 2.8% | 0.0% |
| 逐個：run 裡有強制換行（不簡單的 run，`plain` 走） | 12939（0.9%） | — | — | — | — | — |
| 逐個：黏著前面的 tag | 86 | — | 2.8% | 0.0% | 0.1% | — |
| 逐個：讓上一段停下來的那個 cluster | 111 | — | — | 0.9% | 0.0% | — |
| 逐個：有 spacing | 198 | — | — | — | — | — |
| 逐個：沒有 glyph 的 cluster、tab、soft hyphen、inline object 的 run、不連續的 run、負的寬度 | 0 | 0 | 0 | 0 | 0 | 0 |

量內容寬度（只有 Speedometer 有；六頁的版面不問內容寬度）：`plain` 走過 1180590（96.6%），逐個讀成 `Cluster` 的 41622（3.4%，其中樣式不換行 41282）。

看得出來的：

- 斷行已經有 96% 到 100% 從位置表讀。草稿第 2 段列的四個「可以拿掉的條件」裡，沒有 glyph 的 cluster、spacing、tab 在這些頁面上是 0 或幾百個；只有強制換行有 0.9%。把位置表擴到它們身上換不到東西。
- 剩下逐個走的，最多的是不換行的樣式（3%）。
- 量內容寬度時每個 cluster 都走一次（`plain`）：118 萬個，和斷行從位置表讀的 141 萬筆是同一個量級，而斷行讀一段只做幾次比較。還在逐個 cluster 做事的，主要是 min-content，不是斷行。

### 第 2 段（2026-12-06）

照「已決定的事項」第 5 條只整理：

- `layout` 的 `inline.rs`：`try_line_by` 和 `content_widths_by` 各自的六個條件改成填一個 `StretchStart`、問 `takes_stretch`。兩邊傳進去的值照原樣（斷行的「黏著」是 `state.glue_next`，量寬度的是「run 的第一個而且黏著」）。參數 `plain` 改叫 `stretches`。
- `text`：分析的快路 plain text 改叫 Latin text（`latin_flags_of`、`latin_flags`、`LATIN_ASCII`、`Analyzer::latin_texts`）；`is_simple_ltr` 改叫 `is_only_ltr`；`Positions::of` 的區域變數 `plain` 改叫 `is_simple`。
- 文件：`crates/text/README.md` 多「兩個名字」一條；`docs/architecture.md` 的「斷行或內容寬度的新規則」指到 `StretchStart`；`docs/testing.md`、`docs/test-gaps.md` 跟著改名。

**測試**：`cargo test -p text` 45 + 109 個、`cargo test -p layout` 58 + 505 個通過。多一個測試（`the_measured_min_content_width_keeps_a_start_edge_with_its_word`），是 mutation test 找到的缺口：量 min-content 時「黏著 tag 的那個 cluster 不開始一段」原本沒有測試走到（既有的單元測試那個 run 有 letter-spacing，本來就逐個走）。

**mutation test**（`mutants-2.toml`，11 條，`cargo test -p layout`，記憶體限制同第 1 段）：

- 9 條抓到：`takes_stretch` 少掉 spacing、樣式換行、前一個換行、黏著、soft hyphen 各一個條件；永遠不拿一段；量寬度時把前一個的換行當成樣式的；斷行時把樣式的換行當成前一個的；斷行時黏著的不算黏著。
- 1 條原本沒抓到，補了測試後抓到：量寬度時「黏著」改成「不是 run 的第一個才算」。
- 1 條是跑不完（600 秒逾時）：讓上一段停下來的 cluster 又開始一段。那個 cluster 不普通，一段拿不走它，迴圈不前進；算抓到，但是靠逾時。

**跑過的檢查**：`cargo fmt --check`、`cargo clippy -p text -p layout --all-targets -- -D warnings`、`sanity.py` 的七項；`test.py reftest text inline`（27 個，都照預期）；`test.py wpt css/css-text css/css-sizing css/CSS2/linebox css/css-inline`（7445 個檢查，都照預期）。第 1 段沒跑的 reftest 和 WPT 也算在這一次。

**量測**（對第 1 段的 `0a40fa2b`；指令同第 1 段）：

| | `0a40fa2b` | 第 2 段 | |
| --- | ---: | ---: | ---: |
| Editor-TipTap（ms） | 51.2（50.7–51.7） | 50.0（49.7–50.4） | −2.2% |
| TodoMVC-Preact-Complex-DOM（ms） | 15.1（14.8–15.4） | 14.8（14.5–15.1） | −2.0% |
| `ArabicLineLayout`（runs/s） | 828.1（826.9–829.3） | 823.3（822.2–824.4） | 慢 0.6% |
| `hindi-line-layout`（runs/s） | 1406.3（1403.5–1409.3） | 1392.8（1388.4–1396.0） | 慢 1.0% |
| `japanese-kokoro-insert`（ms） | 26.0（25.9–26.1） | 26.0（25.9–26.1） | +0.0% |
| `character_fallback`（ms） | 4.7（4.1–5.2） | 4.4（4.1–5.1） | −6.4%（區間很寬，不算） |
| `latin-ebook`（ms） | 83.1（82.9–83.4） | 85.5（85.3–85.8） | +2.9% |
| `line-layout`（runs/s） | 1625.0（1622.5–1626.4） | 1612.7（1609.5–1616.4） | 慢 0.8% |

沒有改算法，各頁在 ±3% 以內、方向不一（Editor-TipTap 回到第 1 段之前的 50.0，`latin-ebook` 回到 85.5）：照「已決定的事項」第 4 條不追。

### 第 3 段：位置的提示用了多少（2026-12-06）

臨時的計數器（沒有 commit，量完還原）數「從位置找回紀錄」的每一次是怎麼找到的。位置（`ClusterPosition`）除了 byte 還帶兩個提示：第幾個 run、run 裡第幾筆紀錄。`perf` profile、`--single-process`；Speedometer 是 `bench.py speedometer --browser machopo --single-process --iterations 2`（20 個 suite 合計），blink-perf 各頁單獨跑一次。數字是程式最後一次印出來的累計（每兩萬次印一次），是量級。

| | Speedometer | `ArabicLineLayout` | `hindi-line-layout` | `japanese-kokoro-insert` | `latin-ebook` | `line-layout` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 問一個範圍的頭尾（`places`）：範圍在提示說的那個 run 裡 | 179990 | 2.54 億 | 2.65 億 | 519 萬 | 52 萬 | 1.59 億 |
| 同上：不在一個 run 裡，兩端各自找 | 10 | 477 萬 | 720 萬 | 8.9 萬 | 0 | 0 |
| 一端是 run 的結尾或開頭（不用紀錄的提示） | 120885 | 5.07 億 | 5.30 億 | 1020 萬 | 65 萬 | 4413 萬 |
| 一端在 run 中間，紀錄的提示命中 | 239087 | 2294 | 2294 | 17.6 萬 | 38.8 萬 | 2.73 億 |
| 一端在 run 中間，提示沒中、二分找 | 0 | 0 | 0 | 0 | 0 | 0 |
| 各自找的（`place_of`）：提示命中 | 20 | 954 萬 | 1441 萬 | 17.9 萬 | 0 | 0 |
| 各自找的：提示沒中、二分找 | 0 | 0 | 0 | 0 | 0 | 0 |

- 提示從來沒有不中：量測的頁面上沒有把一份 shaping 的位置交給另一份的情況。
- Speedometer 上問得很少（兩個 iteration、20 個 suite 合計 18 萬次）：提示在那裡沒有量得出來的作用。
- 「第幾個 run」的提示在一個字一個 run 的兩頁每頁用 2.5 億次；那兩頁一段文字約 1000 個 run，沒有提示就是每次在 1000 個 run 裡二分。但問的人（`layout` 的文字 item）本來就知道是第幾個 run。
- 「第幾筆紀錄」的提示只在 `line-layout`（一個 run 很長、一行從 run 中間開始）用得多：2.73 億次。

**關掉來量**（臨時改 `shape/read.rs`，沒有 commit；對 `249974e1`，`--against HEAD`，blink-perf `--runs 5`、Speedometer `--runs 9`）。版本 1 只關掉「第幾筆紀錄」（run 中間的位置一律在 run 裡二分）；版本 2 兩個都關（每個位置先二分找 run、再在 run 裡二分）。

| | 現在 | 版本 1 | | 現在 | 版本 2 | |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `ArabicLineLayout`（runs/s） | 824.4（823.3–826.0） | 821.9（820.4–824.2） | 慢 0.3% | 822.9（821.4–824.2） | 501.1（500.4–501.6） | 慢 39.1% |
| `hindi-line-layout`（runs/s） | 1400.9（1398.1–1402.5） | 1402.6（1399.0–1406.3） | 快 0.1% | 1403.3（1399.7–1407.0） | 904.0（901.9–905.7） | 慢 35.6% |
| `japanese-kokoro-insert`（ms） | 26.0（25.9–26.0） | 26.4（26.3–26.5） | +1.5% | 26.0（26.0–26.1） | 33.6（33.5–33.8） | +29.2% |
| `character_fallback`（ms） | 4.6（4.1–5.2） | 4.6（4.2–5.2） | −1.1% | 4.6（4.1–5.1） | 4.6（4.1–5.1） | +0.0% |
| `latin-ebook`（ms） | 85.3（85.1–85.6） | 84.9（84.4–85.3） | −0.5% | 85.4（85.2–85.6） | 84.1（84.0–84.5） | −1.5% |
| `line-layout`（runs/s） | 1612.5（1611.1–1615.3） | 1285.9（1284.0–1287.9） | 慢 20.3% | 1614.1（1611.3–1618.0） | 1196.3（1195.4–1198.7） | 慢 25.9% |
| Editor-TipTap（ms） | 50.0（49.7–50.3） | 51.2（50.9–51.6） | +2.4% | 49.8（49.4–50.2） | 51.3（51.0–51.6） | +3.0% |
| TodoMVC-Preact-Complex-DOM（ms） | 15.0（14.6–15.2） | 15.0（14.8–15.3） | +0.0% | 15.0（14.7–15.2） | 14.9（14.6–15.0） | −0.7% |

兩個提示都不能直接拿掉：「第幾筆紀錄」在 `line-layout` 值 20%，「第幾個 run」在一個字一個 run 的兩頁值 35% 到 39%、日文那頁 29%。Speedometer 上兩個版本的 Editor-TipTap 都慢 2% 到 3%（在第 1、2 段看到的程式碼排列的範圍裡，計數顯示它一輪只問幾千次）。

**照 cluster 分組加寬度用了多少**（同樣的臨時計數；建行時 `advance_of` 走哪一條，數的是紀錄）：

| | Speedometer | `ArabicLineLayout` | `hindi-line-layout` | `japanese-kokoro-insert` | `latin-ebook` | `line-layout` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 讀位置表 | 307140 | 3.30 億 | 2.17 億 | 353 萬 | 1473 萬 | 15.4 億 |
| 沒有表或 run 不簡單：把 glyph 分組加起來（`advance_kept`） | 17800（5.5%） | 5997 | 6243 | 31896（0.9%） | 422905（2.8%） | 6190 |
| 有 spacing：逐個 cluster | 12 | 0 | 0 | 0 | 0 | 0 |

### 第 3 段（2026-12-06）

照「已決定的事項」第 6 條：提示留在位置裡，只做內部整理。

- 拿掉 `advance_kept`（約 45 行和一組 debug 比對）：`advance_of` 沒有 spacing、讀得到位置表時讀表，否則逐個 cluster（`advance_by_cluster`）。原本的 debug 比對要求兩者逐位元相同，所以算出來的數字不變。
- 「位置說的那筆紀錄對不對」原本在 `hinted`（`place_of` 用）和 `glyph_in`（`places` 用）各寫一份、寫法不同，收成 `hinted_in`，兩邊都問它。差一個邊界：位置落在 run 最後一個 cluster 中間、提示指到 run 的結尾時，`glyph_in` 原本接受提示，現在走二分，結果相同（都是 run 的結尾）。

**拿掉 `advance_kept` 的量測**（對 `249974e1`，`--against HEAD`）：

| | 之前 | 拿掉後 | |
| --- | ---: | ---: | ---: |
| `ArabicLineLayout`（runs/s） | 825.3（822.9–827.4） | 825.5（824.2–827.2） | +0.0% |
| `hindi-line-layout`（runs/s） | 1398.4（1396.0–1402.1） | 1402.9（1401.1–1406.3） | 快 0.3% |
| `japanese-kokoro-insert`（ms） | 25.8（25.7–25.9） | 26.2（26.1–26.3） | +1.6% |
| `character_fallback`（ms） | 4.5（4.1–5.2） | 4.5（4.1–5.2） | +0.0% |
| `latin-ebook`（ms） | 85.6（85.4–85.9） | 83.5（83.3–83.8） | −2.5% |
| `line-layout`（runs/s） | 1616.3（1613.9–1619.8） | 1604.9（1600.8–1608.0） | 慢 0.7% |
| Editor-TipTap（ms） | 50.0（49.7–50.2） | 50.7（50.2–51.0） | +1.4% |
| TodoMVC-Preact-Complex-DOM（ms） | 14.8（14.5–15.1） | 14.9（14.6–15.3） | +0.7% |

**測試**：沒有新的行為，沒有新的測試。`cargo test -p text` 45 + 109 個、`cargo test -p layout` 58 + 505 個通過。

**mutation test**（記憶體限制同前；`cargo test -p text` 和 `-p layout`）：

- `mutants-1.toml` 照現在的 `advance_of` 改寫（原本 8 條裡針對 `advance_kept` 的 3 條沒有了）：5 條都抓到（有 spacing 也讀表；從不讀表；讀表的說成沒有 glyph；`stretch` 多算一筆；從右到左時不從最後加回來）。
- `mutants-3.toml`（`hinted_in`，6 條）：4 條抓到（接受 cluster 在 byte 之前的紀錄；接受 byte 的 cluster 中間或之後的紀錄；從不接受提示；交回來的位置在 run 裡一律搜尋）。2 條沒抓到：
  - 「接受 run 最後一筆之後的那一筆」（`hinted < end` 改成 `<=`）：等價。那一筆是下一個 run 的第一筆，它的 cluster 從它那個 run 的第 0 個 byte 開始，不會「在這個 run 裡大於 0 的 byte 或之後」，所以還是不接受；文字結尾則沒有那一筆。
  - 「一段的頭尾在 run 中間時一律搜尋」：結果一樣，只是慢（上面量到 `line-layout` 慢 20%）。`docs/test-gaps.md` 的「從位置表讀一段 cluster 時的幾條捷徑」本來就記著這一條。

**跑過的檢查**：`cargo fmt --check`、`cargo clippy -p text -p layout --all-targets -- -D warnings`、`sanity.py` 的七項。

**量測**（整段對第 2 段的 `249974e1`；指令同第 1 段）：

| | `249974e1` | 第 3 段 | |
| --- | ---: | ---: | ---: |
| Editor-TipTap（ms） | 50.2（49.9–50.7） | 50.5（50.3–50.8） | +0.6% |
| TodoMVC-Preact-Complex-DOM（ms） | 15.0（14.8–15.2） | 15.2（15.1–15.4） | +1.7% |
| `ArabicLineLayout`（runs/s） | 823.8（821.4–824.6） | 825.9（823.3–827.3） | 快 0.3% |
| `hindi-line-layout`（runs/s） | 1398.3（1393.6–1402.8） | 1401.1（1397.2–1405.3） | 快 0.2% |
| `japanese-kokoro-insert`（ms） | 25.9（25.8–25.9） | 26.1（26.0–26.3） | +0.8% |
| `character_fallback`（ms） | 4.7（4.1–5.2） | 4.6（4.1–5.1） | −1.1% |
| `latin-ebook`（ms） | 85.3（85.1–85.5） | 83.3（83.1–83.6） | −2.3% |
| `line-layout`（runs/s） | 1615.8（1613.5–1618.0） | 1614.0（1611.3–1617.6） | 慢 0.1% |

都在 ±3% 以內。

### 第 4 段開始前：行內排版的時間在哪（2026-12-06）

臨時的計時（`Instant`，沒有 commit，量完還原）。`perf` profile、`--single-process`、`bench.py speedometer --browser machopo --single-process --iterations 4`：20 個 suite 各一個 process，時間包括載入頁面和四個 iteration，所以是各階段之間的比例，不能和每個 iteration 的毫秒數直接比。數字是每個 process 最後一次印出來的累計（每 500 次印一次），三輪各量不同的切法。

第一輪，行內排版的四個階段（17 個 process 有印）：

| 階段 | 整套 | 次數 | 只跑 Editor-TipTap | 次數 |
| --- | ---: | ---: | ---: | ---: |
| 準備內容（`InlineContent::new`：收集、找字型、shaping、切 item） | 890.7 ms | 56000 | 144.1 ms | 2000 |
| 斷行（`try_line`） | 32.4 ms | 142405 | 5.1 ms | 15544 |
| 量內容寬度（`compute_content_widths`） | 20.0 ms | 28086 | 11.4 ms | 1877 |
| 建行（`finish_breaking`） | 8.9 ms | 46161 | 1.1 ms | 1885 |

第二輪，`InlineContent::new` 裡的六步：

| 步驟 | 整套 | 只跑 Editor-TipTap |
| --- | ---: | ---: |
| 收集（`collapse_white_space`、bidi 控制字元、tag、soft hyphen） | 44.6 ms | 14.4 ms |
| 找字型（`resolve_text`、`resolve_css_families`） | 712.6 ms | 60.8 ms |
| span 和每個字元的樣式 | 23.5 ms | 4.2 ms |
| shaping（`shape_with_line_breaks`） | 134.8 ms | 72.8 ms |
| 切 item | 3.8 ms | 0.2 ms |
| `InlineLayout::new` | 15.1 ms | 0.7 ms |

第三輪，找字型和 shaping 分成每個 process 的前 20 次和之後（20 個 process）：

| | 前 20 次 | 之後 |
| --- | ---: | ---: |
| `resolve_text` | 39.3 ms | 5.3 ms |
| `resolve_css_families` | 776.7 ms | 55.8 ms |
| shaping | 14.6 ms | 122.4 ms |

看得出來的：

- 找字型的 712 ms 幾乎都是每個 process 第一次用字型的成本：20 個 process 合計 777 ms，一個 process 約 39 ms。它落在第一個 iteration 或載入時，Speedometer 取中位數看不到，但每個 renderer process 的第一個有文字的頁面都付一次。不在這份 RFC 的範圍，記下來。
- 扣掉那一次性的，穩定狀態合計約 330 ms：shaping 122（37%）、找字型 61（18%）、收集 45（13%）、斷行 32（10%）、每個字元的樣式 24（7%）、量內容寬度 20（6%）、`InlineLayout::new` 15（5%）、建行 9（3%）、切 item 4（1%）。
- 斷行、量內容寬度、建行、切 item 合計約 20%：第 4、5 段整理的是這一塊。準備內容佔 80%。
- 量內容寬度一次的時間是斷行一行的幾倍（Editor-TipTap：6.1 對 0.3 µs），整個 suite 是斷行的兩倍：min-content 逐個 cluster 走。
- 穩定狀態的 `resolve_css_families` 有兩個 process 特別多（各 20 和 24 ms，其餘接近 0）。

### 第 4a 段（2026-12-06）

`layout` 的 `inline.rs`，不改行為：

- `try_line_by` 從 685 行變成 151 行，只照 item 的種類分派：`LineTrial::handle_float`（約 20 行）、`handle_open_tag`（23）、`LineTrial::handle_edge`（約 15，開頭和結尾的邊共用）、`handle_atomic`（67）、`handle_text`（63），文字再分成 `take_stretch`（119）和 `take_cluster`（120）。檔案裡最長的函式現在是 `InlineContent::new` 之外的 `content_widths_by`（約 330 行，4b 的事）。
- 一行試排的狀態是 `LineTrial`（原本十幾個區域變數和兩個帶進來的計數），行在 item 用完之前怎麼結束是 `LineEnd`（在留下的地方、強制換行），處理的函式回 `ControlFlow<LineEnd>`，`end_line` 一個地方收尾。
- 「放不下時退到哪」是 `LineTrial::end_before_overflow`，五處都呼叫它。四處原本就是同一段程式。第五處（一段文字放不下）原本自己在「這一段裡的斷行機會、之前的斷行機會、這一段裡字中間的地方、之前字中間的地方」裡選一個；改成先把這一段的兩個地方照放得下時的做法記成行的兩個 boundary，再問同一個函式。順序相同（這一段的在之前的後面，記了就蓋過）；差別只在「之前有斷行機會、這一段只有字中間的地方」時多記一個用不到的 boundary，行從之前的那個還原，結果相同。

**測試**：沒有新的行為，沒有新的測試。`cargo test -p layout` 58 + 505 個通過（debug build 每一行都用一段一段拿和逐個拿各排一次、比對）。

**mutation test**（`mutants-4a.toml`，15 條，`cargo test -p layout`，記憶體限制同前）：15 條都抓到。退路 3 條（有地方卻不退；先退到字中間；只認斷行機會）；放不下卻照收 3 條（邊、atomic inline、單一 cluster）；會掛出去的空白讓行結束；一段文字 4 條（放不下不結束；兩個地方記反；只記斷行機會；跨到後面的 item 時行留在原本的 item）；行內元素的開頭 2 條（後面的內容不黏著；它前面不能斷）；放得下的 float 到下面；強制換行當成一般的斷行。

**跑過的檢查**：`cargo fmt --check`、`cargo clippy -p layout --all-targets -- -D warnings`、`cargo check -p layout --release`（沒有警告）、`sanity.py` 的七項；`test.py reftest text inline floats`（29 個，都照預期）；`test.py wpt css/css-text css/css-sizing css/CSS2/linebox css/css-inline css/CSS2/floats css/CSS2/floats-clear`（7948 個檢查，7947 個照預期，1 個測試是清單裡標成跳過的）。

**量測**（對前一步 `df1dce5b`；blink-perf 5 輪、Speedometer 9 輪）：

| 頁面／suite | 前一步 | 4a | 差 |
| --- | --- | --- | --- |
| `layout/ArabicLineLayout.html`（runs/s） | 835.1 | 824.8 | 慢 1.2% |
| `layout/hindi-line-layout.html`（runs/s） | 1414.0 | 1411.7 | 慢 0.2% |
| `layout/japanese-kokoro-insert.html`（ms） | 26.1 | 26.4 | +1.0% |
| `layout/character_fallback.html`（ms） | 4.5 | 4.4 | -2.2% |
| `layout/latin-ebook.html`（ms） | 83.2 | 83.5 | +0.4% |
| `layout/line-layout.html`（runs/s） | 1623.4 | 1582.6 | 慢 2.5% |
| TodoMVC-Preact-Complex-DOM（ms） | 14.9 | 15.1 | +1.3% |
| Editor-TipTap（ms） | 50.4 | 50.7 | +0.7% |

六頁時間的幾何平均 +0.5%，兩個 suite +1.0%，記憶體沒變。`line-layout` 的 2.5% 每一輪都有：算法沒變，是拆開的函式沒有被編回同一個。把文字的三個函式（`handle_text`、`take_stretch`、`take_cluster`，各只有一個呼叫的地方）標成 `#[inline(always)]` 之後，對標之前（`6755b517`，三頁、5 輪）：`line-layout` 1586.7 → 1604.3 runs/s（快 1.1%）、`japanese-kokoro-insert` 26.3 → 26.0 ms（-1.1%）、`ArabicLineLayout` 831.7 → 832.5（+0.1%）。`line-layout` 還差前一步約 1.2%，照「已決定的事項」第 4 條不當場追，整份做完對 `main` 一起看。

### 準備內容的時間在哪（2026-12-06）

4a 之後、4b 之前查的（「已決定的事項」第 7 條）。在 `InlineContent::new` 的每一步和 shaper 裡加暫時的計時（量完還原，沒有 commit），`bench.py speedometer --browser machopo --single-process --iterations 4` 跑一次；每個 process 的前 20 次和之後分開算。數字含計時本身的成本（每個計時點約 40 ns），是比例。

**前 20 次之後，合計 341 ms（44624 份行內內容，平均每份 59 bytes 的文字）**：

| 步驟 | 時間 | 佔比 |
| --- | --- | --- |
| shaping（`shape_with_line_breaks`） | 130.9 ms | 38.3% |
| 找字型（`resolve_css_families`） | 99.2 ms | 29.1% |
| 收集的前半（元素、對齊、hyphen） | 27.7 ms | 8.1% |
| span 和每個字元的樣式 | 27.5 ms | 8.1% |
| 收合空白 | 25.9 ms | 7.6% |
| `InlineLayout::new` | 16.2 ms | 4.8% |
| 找文字要的 fallback 字型 | 6.2 ms | 1.8% |
| 併成 `PreparedItem` | 4.2 ms | 1.2% |
| 插入 bidi 控制字元 | 2.1 ms | 0.6% |

**找字型是一次性的成本，不是每次都付的。** 一份查過的字型清單每次約 50 ns（128482 次合計不到 7 ms）；把 CSS 的清單轉成 `text` 的型別另外 7.9 ms，建 span 時再轉一次 8.7 ms。沒查過的清單 37 次、237 ms，平均一次 6.4 ms（從 Browser 載入字型），每個 process 30–60 ms，有些落在前 20 次之後（頁面後來才用到的字型），所以先前算成「穩定狀態的 18%」的找字型大部分其實是它。真正每次都付的約 4%（兩次轉換加查表）。它只落在每個 suite 的第一輪，不影響 Speedometer 的中位數；影響的是頁面第一次顯示文字的時間，不在這份 RFC 的範圍。

**shaping 的時間集中在 Editor-TipTap，而且大部分是重做。** 各 process 的 shaping：TodoMVC 的各 1–5 ms、兩個 NewsSite 各約 9 ms、Editor-CodeMirror 2.8 ms、Editor-TipTap 72.5 ms。shaping 的快取（`text` 的 `shape/cache.rs`）的上限是累計 2^18 個字元，超過就整個清空；TipTap 一輪 shaping 約 46 萬個字元，四輪清空了 6 次：

| Editor-TipTap（4 輪） | 次數 | 文字 |
| --- | --- | --- |
| 快取沒中 | 1949 | 1.85 MB |
| 其中先前 shaping 過、被清空丟掉的 | 1419 | 1.36 MB |

其他 suite 都沒有清空過（重做的不到幾 KB，是字型載入時整個清掉的）。沒中的時候，時間在把字一個個從字的快取拿回來（61 萬個字合計約 68 ms，一個字約 105 ns）和 harfrust（2.7 萬個字，18.7 ms），分析 14.4 ms、切段 6.6 ms。

**實驗：上限調到碰不到（2^21），對 `8cdc87c5`，9 輪**（只為了知道有多少，沒有 commit）：

| Suite | 之前 | 上限調大 | 差 | 記憶體 |
| --- | --- | --- | --- | --- |
| Editor-TipTap | 50.6 ms | 37.5 ms | -25.9% | 405 → 398 MB |
| Editor-CodeMirror | 19.9 ms | 19.6 ms | -1.5% | 384 → 384 MB |
| NewsSite-Next | 67.6 ms | 66.9 ms | -1.0% | 463 → 452 MB |
| TodoMVC-Preact-Complex-DOM | 15.1 ms | 15.2 ms | +0.7% | 496 → 484 MB |

TipTap 少 13.1 ms，是先前量到我們和 Chrome 在文字上差的 18 ms（62.8 對 44.8）的大半。

**對照 Blink**：`NGShapeCache` 每個字型一個，只放 30 個字元以內的文字，最多 2048 筆，滿了就不再放新的（不清空，放進去的繼續用），記憶體吃緊時才整個丟掉；長的文字不進全域的快取，靠 block 上一次的 `InlineNodeData` 重用（`ReusingTextShaper`）。也就是它沒有「滿了就把還在用的全丟掉」這件事。

### shaping 的段落快取分兩代（2026-12-06）

「已決定的事項」第 8 條。`text` 的 `shape/cache.rs`：`ShapeCache` 多一個 `older`；`keep` 是唯一放進新的一代的地方，放不下時新的一代整個變成舊的、原本舊的丟掉；`get` 在舊的一代找到時搬回新的一代（所以改成 `&mut self`、回 `Arc`）；`CHARACTERS` 從 2^18 變成 2^19。

**測試**：`cache.rs` 的單元測試 `a_text_used_since_the_cache_was_full_is_kept_when_it_fills_again`、`texts_of_just_what_fills_the_cache_don_t_fill_it`、`a_text_used_again_counts_toward_filling_the_cache`、`clearing_drops_both_generations`，`texts_under_one_hash_are_told_apart` 多檢查舊的一代；整合測試 `the_cache_starts_over_past_so_many_characters` 是照「滿了全丟」寫的，改寫成 `a_text_is_dropped_when_the_cache_fills_twice_without_it`（經過 shaper，文字是兩個 byte 的字元）。`cargo test -p text` 49 + 109 個、`-p layout` 58 + 505 個通過。

**mutation test**（`mutants-cache.toml`，10 條，`cargo test -p text`）：9 條抓到；「同一個雜湊下拿到別的文字」沒抓到（原本只在新的一代測過雜湊相撞），在 `texts_under_one_hash_are_told_apart` 補了舊的一代、倒著查之後抓到。抓到的：滿了全丟；滿了連更早的也留著；滿了之後計數沒歸零；剛好裝滿就算滿；放進去不計字元數；計的是 byte；舊的一代找到的不搬；舊的一代不找；`clear` 沒清舊的一代。

**跑過的檢查**：`cargo fmt --check`、`cargo clippy -p text --all-targets -- -D warnings`、`sanity.py` 的七項。

**量測**（對前一步 `ad53065e`；Speedometer 9 輪、blink-perf 5 輪）：

| Suite／頁面 | 前一步 | 兩代 | 差 |
| --- | --- | --- | --- |
| Editor-TipTap（ms） | 50.5 | 37.7 | -25.3% |
| Editor-CodeMirror（ms） | 19.7 | 20.1 | +1.8% |
| NewsSite-Next（ms） | 67.2 | 67.4 | +0.3% |
| TodoMVC-Preact-Complex-DOM（ms） | 15.0 | 14.9 | -1.0% |
| `layout/ArabicLineLayout.html`（runs/s） | 824.3 | 829.9 | 快 0.7% |
| `layout/hindi-line-layout.html`（runs/s） | 1398.6 | 1407.2 | 快 0.6% |
| `layout/japanese-kokoro-insert.html`（ms） | 26.3 | 25.9 | -1.5% |
| `layout/character_fallback.html`（ms） | 4.5 | 4.7 | +3.3%（各輪 4.1–5.0，在範圍內） |
| `layout/latin-ebook.html`（ms） | 83.6 | 84.9 | +1.4% |
| `layout/line-layout.html`（runs/s） | 1592.5 | 1567.9 | 慢 1.5% |

TipTap 的記憶體 402 → 396 MB，其他 suite 在 ±2% 以內。TipTap 以外的差都在雜訊裡：那些頁面的文字沒有碰到過上限，走的路只多了命中時複製一次 `Arc`（原本呼叫的地方就會複製）。TipTap 的好處大半來自一輪和下一輪的文字一樣（「已決定的事項」第 8 條）。

### 兩邊的文字照同樣的細項取樣（2026-12-06）

兩代的快取之後（`78f12e24`），人同意才量的：`bench.py speedometer --sample` 和 `--sample --browser chrome`（20 個 suite），machopo 另外不取樣跑一次整套給樣本換算成時間用（先前留著的是帶計時、單一 process 的那次，不能用）。

**類別**（`categories.md` 的算法，照樣本最裡面說得出是什麼的那一格）：文字 50.8 對 42.1 ms（+8.7；第 4 段開始前是 62.8 對 44.8，+18）；全部 794.1 對 671.9 ms，幾何平均 1.18（之前 1.225）。Editor-TipTap 37.6 對 44.5 ms。

**行內排版照階段分**（20 個 suite 合計，一輪的 ms）。算法和類別不同：樣本的堆疊在哪個階段裡就算那個階段的，連它呼叫的配置、查樣式都算；兩邊用同一套規則（machopo 照 `InlineContent::new`、`shape_with_line_breaks`、`content_widths`、`try_line`、`break_lines`；Blink 照 `InlineNode::PrepareLayout`／`ShapeText`、`ComputeMinMaxSizes`、`LineBreaker`、`InlineLayoutAlgorithm`）：

| 階段 | machopo | Chrome | 差 |
| --- | --- | --- | --- |
| 收集 | 3.2 | 0.8 | +2.5 |
| 準備裡其他的（span、每個字元的樣式、item） | 6.5 | 0.3 | +6.2 |
| 字型和 metrics | 5.4 | 1.0 | +4.4 |
| 建行 | 9.5 | 6.4 | +3.1 |
| shaping 周邊（快取的 key、把字接回段落） | 6.4 | 3.6 | +2.8 |
| 分析 | 0.5 | 3.2 | -2.7 |
| 量內容寬度 | 3.2 | 6.9 | -3.7 |
| 斷行 | 6.6 | 12.5 | -5.9 |
| shaping 的函式庫（harfrust／HarfBuzz） | 1.4 | 13.2 | -11.8 |
| 合計 | 42.7 | 47.9 | -5.2 |

另外 machopo 有 2.1 ms 的單行文字（canvas、UI；Chrome 的歸在 canvas），Blink 有 16.5 ms 堆疊裡有文字的類別但不在這幾個階段裡的（SVG 的文字、`LayoutText` 的 DOM 操作、算樣式時的字型），兩邊不可比，沒有放進表裡。「字型和 metrics」也不完全可比：Blink 的字型有一部分在算樣式時做。

- 慢的集中在每份行內內容的固定成本：收集、準備裡其他的、字型和 metrics 合計 15.1 對 2.1 ms。裡面最大的幾格：`InlineContent::new` 自己 3.1 ms（加上它的 closure 1.1、配置 0.7）、`Collapsed::push` 2.9、`first_available_font` 0.8、`prepare_text` 0.7、`resolve_families` 的雜湊和查表 0.5。
- 建行：`fragments_sharing` 1.8（加上它讀字型表的 0.5、配置 0.3）、`break_lines` 自己 1.6 加搬記憶體 0.4、`shared_run` 1.0、`SharedTextRun::new` 0.5。
- shaping 周邊：`shape_with_line_breaks` 自己 2.1 加比對文字的 `memcmp` 1.2（查段落快取）、`RunStyle::is` 0.5。
- 斷行和量內容寬度比 Blink 快（合計 -9.6 ms）。shaping 的函式庫少 11.8 ms 是段落快取和字詞快取省掉的，不是 shaping 本身比較快。

**第一次 shaping**（Editor-TipTap 只跑第一輪：`--sample --suites Editor-TipTap --iterations 1`，兩邊各 5 次的平均；單位是樣本數，一個樣本一百萬個 cycle）：

| 階段 | machopo | Chrome | 差 |
| --- | --- | --- | --- |
| shaping 周邊 | 82.0 | 10.8 | +71.2 |
| 字型和 metrics | 33.4 | 0.2 | +33.2 |
| shaping 的函式庫 | 30.2 | 58.6 | -28.4 |
| 收集 | 12.4 | 0.0 | +12.4 |
| 準備裡其他的 | 10.8 | 0.0 | +10.8 |
| 分析 | 15.0 | 14.2 | +0.8 |
| 量內容寬度 | 15.8 | 22.8 | -7.0 |
| 斷行 | 7.0 | 21.8 | -14.8 |
| 建行 | 8.0 | 7.0 | +1.0 |
| 文字的類別 | 214.2 | 131.0 | +83.2 |
| 整輪 | 383.0 | 340.8 | +42.2 |

第一次時 shaping 整個（周邊、函式庫、裡面的選字型）是 141 對 Chrome 的 69：harfrust 只花 HarfBuzz 的一半（同一輪裡重複的字只 shaping 一次），但以字為單位的那套比它省下的還貴。`shape_words` 自己 27.6、它的 closure 9.0、`records_of` 6.0、`WordRuns::push` 5.6；選字型在 `shape_words` 裡 28.4，其中 `FontSelector::select` 每個 grapheme 一次（23.4），裡面 `cluster_coverage` 16.2（`Charmap::map` 6.8、每次重新取 charmap 3.0）。Blink 整個 run 先用第一個字型 shaping，再找沒有 glyph 的範圍換字型，不逐字查涵蓋。

### 每份行內內容的固定成本（2026-12-06 起）

「已決定的事項」第 9 條。一項一個 commit，各自量。

### 整段同一個樣式時不替每個字元寫（2026-12-06）

`layout` 的 `text.rs`。`InlineContent::new` 原本替每個字元各寫一筆 shaping 樣式的號碼和一筆斷行規則（兩個 `Vec`，每個字元各 push 一次），再整個掃一遍看斷行規則是不是都一樣；`text` 拿到每個字元的號碼後，算段落快取的 key 和切 segment 也各掃一遍。排版交過去的一直是每個字元一格（每個 run 一個號碼，容器是 0），所以 `CacheKey::new` 和 `itemize` 裡「沒有號碼」的快路從來沒走到。

- `PerCharacter<T>`：每個字元都一樣時只記那一個值，出現第二種才展開成每個字元一格。debug build 同時留著每個字元一格的那份，每次 push 比對。
- `SpanFonts::push_shape_style`：字型、letter spacing、word spacing 都相同的（往回看最近 8 個）用同一個號碼，所以只改顏色的 `<span>` 不讓一段文字變成兩種。
- 整段一種時交給 shaper 的是那一個樣式（`shape_styles[k..=k]`）和空的號碼；斷行規則一樣時是空的規則和那一個值（原本掃一遍才知道）。

**測試**：`text.rs` 的 `characters_all_alike_are_kept_as_one_value`、`characters_that_differ_are_each_written`；`text` 的 `a_text_all_under_one_number_is_the_text_in_that_style_alone`（每個字元都在第二個樣式，和只給那個樣式、不給號碼，是段落快取裡的同一筆）。`cargo test -p layout` 60 + 505、`-p text` 49 + 110 個通過（debug build 命中段落快取時整段重新 shaping 比對）。

**mutation test**（`mutants-prepare.toml`，9 條，`cargo test -p layout`）：9 條都抓到。`PerCharacter` 3 條（第一個不同的之前的沒寫出來；零個也算不同；有兩種還說都一樣）；整段一種時用了容器的樣式；號碼不看字型／letter spacing／word spacing 各 1 條；斷行規則都一樣時當成 normal；有兩種時只用第一種。

**跑過的檢查**：`cargo fmt --check`、`cargo clippy -p layout -p text --all-targets -- -D warnings`、`sanity.py` 的七項。

**量測**（對前一步 `1e98236d`；Speedometer 9 輪、blink-perf 5 輪）：

| Suite／頁面 | 前一步 | 這一步 | 差 |
| --- | --- | --- | --- |
| Editor-TipTap（ms） | 37.6 | 36.2 | -3.5% |
| NewsSite-Next（ms） | 67.9 | 67.7 | -0.4% |
| Perf-Dashboard（ms） | 48.1 | 48.3 | +0.4% |
| TodoMVC-WebComponents（ms） | 21.4 | 21.3 | -0.5% |
| TodoMVC-Preact-Complex-DOM（ms） | 14.6 | 14.8 | +1.0% |
| `layout/japanese-kokoro-insert.html`（ms） | 26.1 | 24.0 | -8.2% |
| `layout/latin-ebook.html`（ms） | 85.4 | 82.9 | -2.9% |
| `layout/character_fallback.html`（ms） | 4.5 | 4.5 | -1.1% |
| `layout/line-layout.html`（runs/s） | 1564.2 | 1558.5 | 慢 0.4% |
| `layout/hindi-line-layout.html`（runs/s） | 1410.2 | 1408.1 | 慢 0.2% |
| `layout/ArabicLineLayout.html`（runs/s） | 829.1 | 829.0 | 一樣 |

好處在文字長的頁面（TipTap、`japanese-kokoro-insert`、`latin-ebook`）；TodoMVC 的文字短，每份內容幾十個字元，逐個字元的那幾趟本來就不多。記憶體沒有變。

### 收集時連續的 ASCII 整段附加（2026-12-06）

`layout` 的 `text.rs` 的 `collapse_white_space`。原本每個字元各走一次 `Collapsed::push`（附加一個字元、看是不是同一個 run、在文字節點的對應表記一筆）。沒有 `text-transform`、沒有遮罩的文字，兩個 white space 之間的 ASCII 字元現在一次附加（`kept_ascii` 找到哪裡為止，`Collapsed::push_kept_ascii`、`TextSource::push_ascii`）；white space、非 ASCII 的字元照舊一個一個來。Blink 的 `InlineItemsBuilder` 也是把兩個可收合的空白之間整段附加。

對應表整段記和逐個記是同一個結果：前兩個字元照原本的 `push` 放，之後最後一筆不是「相鄰一個 byte、一個 unit 的一串」就是「第二個字元自己一筆」，其餘的都接在它上面。debug build 兩種方式都做、每次比對（文字、run、tag、對應表），所以 `layout` 的每個測試都驗到。

**測試**：沒有新的行為，沒有新的測試；`cargo test -p layout` 60 + 505 個通過（每一份行內內容都比對）。

**mutation test**（`mutants-collect.toml`，10 條，`cargo test -p layout`）：10 條都抓到。一段裡收進了 white space；收進了多 byte 字元的一個 byte；`text-transform` 的文字也整段收；遮罩的文字也整段收；沒有往前算資料的 unit；一段之後的空白被當成接在空白後面／在行的開頭（各 1 條）；對應表沒有記其餘的；只有第一個照原本的方式放；一段算到前一個 item 的 run。

**跑過的檢查**：`cargo fmt --check`、`cargo clippy -p layout --all-targets -- -D warnings`、`sanity.py` 的七項。

**量測**（對前一步 `f87e52fa`；Speedometer 9 輪、blink-perf 5 輪）：

| Suite／頁面 | 前一步 | 這一步 | 差 |
| --- | --- | --- | --- |
| Editor-TipTap（ms） | 36.3 | 35.4 | -2.5% |
| NewsSite-Next（ms） | 68.0 | 67.4 | -0.8% |
| Perf-Dashboard（ms） | 48.2 | 48.3 | +0.3% |
| TodoMVC-WebComponents（ms） | 21.2 | 21.4 | +0.9% |
| TodoMVC-Preact-Complex-DOM（ms） | 14.9 | 15.1 | +1.0% |
| `layout/latin-ebook.html`（ms） | 83.7 | 81.5 | -2.7% |
| `layout/character_fallback.html`（ms） | 4.5 | 4.5 | -1.1% |
| `layout/japanese-kokoro-insert.html`（ms） | 23.9 | 24.1 | +0.8% |
| `layout/hindi-line-layout.html`（runs/s） | 1402.1 | 1413.9 | 快 0.8% |
| `layout/ArabicLineLayout.html`（runs/s） | 829.7 | 826.2 | 慢 0.4% |
| `layout/line-layout.html`（runs/s） | 1567.3 | 1557.9 | 慢 0.6% |

好處在 ASCII 的長文字（TipTap、`latin-ebook`）；日文、印地文、阿拉伯文的頁面走的還是逐個字元的路，差在雜訊內。兩個 TodoMVC 的 +1% 兩步都有（前一步 +1.0%、-0.5%），範圍互相重疊，照「已決定的事項」第 4 條整份做完對 `main` 一起看。

### 字型家族的型別只留一份（2026-12-07）

「已決定的事項」第 10 條的第一步。`FontFamily` 和 `GenericFamily` 原本在 `computed_style` 和 `text` 各有一份、內容一樣（一邊的名字是 `Box<str>`、一邊是 `String`），`layout` 的 `to_text_families` 每次把樣式的清單逐項轉成 `text` 的（配置一個 `Vec` 和每個名字一個 `String`）：每份行內內容的容器、每個行內元素、每段文字各一次，建字型時再一次，canvas 的文字每次量、每次畫各一次。現在定義在 `gfx`，兩邊 `pub use`，樣式的清單直接交給 `FontContext::resolve_families`、`resolved_families`；`to_text_families` 和 `TextContext::resolve_css_families` 拿掉。`GenericFamily::to_fontique` 是 `text` 自己的事，改成它裡面的函式。

**測試**：沒有新的行為；`gfx` 30、`computed_style` 12、`text` 49 + 110、`css` 35、`style` 16 + 609、`layout` 60 + 505 個通過，`cargo check --workspace --all-targets` 通過。沒有 mutation test：這一步只有型別搬家和拿掉轉換，沒有能弄壞的判斷。

**跑過的檢查**：`cargo fmt --check`、這六個 crate 的 clippy（`--all-targets -- -D warnings`）、`sanity.py` 的七項。

**量測**（對前一步 `e6a42600`；Speedometer 9 輪、blink-perf 5 輪）：都在雜訊內。Speedometer 五個 suite 在 −1.2%（Perf-Dashboard）到 +1.0%（TodoMVC-Preact-Complex-DOM）之間，幾何平均 −0.3%；blink-perf 六頁在 ±1.1% 以內，幾何平均 +0.4%。這一步自己省的是每份內容三四次小配置；它的用處是下一步的表可以直接拿樣式的清單比對。

### 一份字型描述一個解析好的字型（2026-12-07）

「已決定的事項」第 10 條的第二步。

**原本**：每份行內內容，容器、每個行內元素、每段文字各查一次「字型清單 → family」；每份不同的字型描述（以位址比、只往回看 8 個）重建一份給 shaper 的設定（三個 `Vec`）；每個 span 查一次「family → 第一個可用的字型」、複製那個字型，再到 shaping 的結果裡找同一個字型的 metrics、找不到才查「照設定的 metrics」。

**現在**：`layout` 的 `ResolvedFonts`（`text.rs`，在 `TextContext` 裡）以字型描述的內容找到一筆 `ResolvedFont`：family、給 shaper 的設定、第一個可用字型的 metrics（`OwnedFont`），第一次問的時候在字型集合裡解析。每個 span 問一次（`TextContext::font`），拿到一個號碼；和上一次問的是同一份描述時只比位址，否則算雜湊（family、大小、粗細、寬度）、在同一個雜湊的幾筆裡比整份描述。省略號、連字號、SVG 的文字等單行的也從這裡拿。建行的 `InlineLayout::new` 直接收每個 span 的 metrics，不再自己找字型。

- **字型集合變了**：每一筆記著解析時的 `generation`，不同了就在下次用到時原地重新解析，號碼不變。解析自己載入了 family（Browser 給的字型）也會推進 `generation`，所以記的是解析之後的值。
- **上限**：超過 1024 筆時整個清掉，只在一份行內內容開始拿它的 span 的字型之前（`ResolvedFonts::trim`）：號碼只在一份內容準備的期間拿在手上，那時沒有人拿著。
- **拿掉的**：`text` 的 `FontContext` 裡「family 和屬性 → 第一個可用字型」的快取（`first_available_font` 現在每次都查；剩下的呼叫者是這張表沒命中時、和 `ui` 的空行）、「照 variation 設定的 metrics」那張表和 `FontContext::selected_font_metrics`（只剩這條路在用，改成沒命中時直接讀）；`layout` 的 `SpanFontSpec`、`shaped_run_metrics`、`OwnedShapeStyle`、每份內容自己的字型清單和往回比位址的那段、開頭那三個 `resolve_families` 的迴圈。
- **metrics 的值沒有變**：原本先從 shaping 的結果拿同一個字型、同樣大小、座標都是 0 的 run 的 metrics，拿不到才照設定讀；兩個讀的是同一張表的同一個位置（單元測試比了 `scaled_metrics` 和解析出來的相同）。

找字型的表從五張變四張：新的這一張、「字型清單 → family」（canvas 的文字沒有 CSS 的字型描述、直接用它，這張表沒命中時也用）、「樣式 → shaping 快取用的號碼」（下一步）、「照 shaping 的結果查 metrics」。動手前說的「前四張併成一張」少算了 canvas：Blink 也是兩層，`FontFallbackMap`（以 `FontDescription`）底下是以名字查的 `FontCache`。

**debug 的比對**：命中時照問的那份描述重新解析一次，比對整份 `OwnedFont`。

**測試**：`layout` 的 `shaping::spans_that_ask_for_the_same_font_have_it_resolved_once`（原本的「每份內容各轉一次」改寫：另一個 block 的內容不再解析）、`shaping::font_descriptions_that_say_the_same_resolve_to_one_font`（各由一條規則設成一樣的兩個元素是一筆；只差在沒進雜湊的 `font-kerning` 的是另一筆，而且前一筆之後還找得到）、`shaping::the_fonts_resolved_are_dropped_when_there_are_many`、`shaping::a_shaping_style_looked_for_among_the_last_few_is_the_one_found`（原本測往回看 8 個字型的，現在字型不管隔多遠都只解析一次，留下 shaping 樣式的那一半）、`shaping::a_font_s_metrics_are_read_once_for_the_layouts_that_have_it`（span 的 metrics 不再算在讀的次數裡）、`font_features::a_font_description_is_resolved_again_once_the_fonts_change`（指名的 family 後來才註冊：之前是 Ahem，之後換成它，再排一次不再解析）、`font_service` 的一個測試多檢查兩個 block 各解析一次（解析時載入 family 不讓它解析兩次）、`text.rs` 的單元測試 `a_font_description_s_metrics_are_those_of_its_first_available_font`（同一個 family 兩個粗細、metrics 不同的 face）。`text` 的 `fonts.rs` 裡測那兩個快取的測試改成只測行為（第一個可用字型照 family 的順序和屬性、照現在的字型集合；metrics 的只留照座標的那一半）。`layout` 61 + 508、`text` 49 + 110 個通過。

**mutation test**（`mutants-fonts.toml`，16 條，`cargo test -p layout`）：15 條抓到（其中「不管粗細都拿 regular 的 face 的 metrics」第一次沒抓到，補了上面那個單元測試）。找的：不管問哪一份都回上一次的；只認同一個位址、內容相同的不算；同一個雜湊的第一筆不比就回；同一個雜湊的只看最後一筆；新的一筆不接前一筆。字型變了：照用舊的；之後每次都重新解析；解析時載入 family 讓它解析兩次。上限：永不清；每份內容都清；早一筆清。metrics：都沒有；都拿第一個 span 的；照別的大小讀；照 regular 的 face 讀。沒抓到的 1 條是「讀 metrics 時不帶樣式的 variation 設定」：測試拿得到的字型 metrics 都不隨軸改變，改動之前也一樣沒有測試，記進 `docs/test-gaps.md`。另外重跑了 `mutants-prepare.toml`（shaping 樣式共用號碼的測試改寫過）：9 條都抓到。

**跑過的檢查**：`cargo fmt --check`、`cargo clippy -p text -p layout -p ui --all-targets -- -D warnings`、`cargo check --workspace --all-targets`、`sanity.py` 的七項；`test.py reftest text inline floats`（29 個，都照預期）；`test.py wpt css/css-text css/css-sizing css/CSS2/linebox css/css-inline css/css-fonts`（11995 個檢查，都照預期）。

**量測**（對前一步 `6adc36d0`；Speedometer 9 輪、blink-perf 5 輪）：

| Suite／頁面 | 前一步 | 這一步 | 差 |
| --- | --- | --- | --- |
| Editor-TipTap（ms） | 35.1 | 35.1 | 一樣 |
| NewsSite-Next（ms） | 67.6 | 67.2 | -0.6% |
| Perf-Dashboard（ms） | 47.9 | 47.5 | -0.8% |
| TodoMVC-WebComponents（ms） | 21.3 | 21.2 | -0.2% |
| TodoMVC-Preact-Complex-DOM（ms） | 14.7 | 14.8 | +0.3% |
| `layout/japanese-kokoro-insert.html`（ms） | 24.0 | 23.3 | -2.9% |
| `layout/latin-ebook.html`（ms） | 80.8 | 79.9 | -1.1% |
| `layout/character_fallback.html`（ms） | 4.4 | 4.5 | +3.4%（範圍 4.1–5.1，和前一步的 3.9–5.0 重疊） |
| `layout/line-layout.html`（runs/s） | 1564.6 | 1593.4 | 快 1.8% |
| `layout/hindi-line-layout.html`（runs/s） | 1411.2 | 1423.0 | 快 0.8% |
| `layout/ArabicLineLayout.html`（runs/s） | 827.6 | 827.1 | 一樣 |

Speedometer 的幾何平均 −0.3%，每個 suite 都在自己的範圍內：動手前從取樣估的是 20 個 suite 合計 2.5 到 3 ms（約 0.35%），一個 suite 分到 0.1 到 0.2 ms，量不出來是預期的。blink-perf 上行內內容多、每份都短的頁面看得到（`line-layout` 快 1.8%、`japanese-kokoro-insert` 快 2.9%）。記憶體沒有變。

**第三步不做**（2026-12-07 確認）：讀了程式之後，`ShapeCache::font_styles`（樣式 → 字詞快取用的號碼）只在段落快取沒命中、真的要 shaping 時才查，命中時不碰；動手前把它算成每份內容查一次是錯的。段落快取比對樣式的 `RunStyle::is` 取樣時 20 個 suite 合計約 0.5 ms，改成比號碼要讓 `text` 信任 `layout` 給的號碼，而號碼在表清空後重新分配，得另外保證不會比到別的字型。

### 第一次 shaping 的時間在哪（2026-12-07）

Editor-TipTap 只跑第一輪（`bench.py speedometer --sample --suites Editor-TipTap --iterations 1`），在 `421fde46` 取樣 8 次，每 1,000,000 個 cycle 一個樣本，下面是每次的平均。整輪 376.8 個樣本，準備行內內容（`InlineContent::new`）194.8，其中 `shape_with_line_breaks` 145.0，裡面以字為單位 shaping 的 `shape_words` 120.8：

| `shape_words` 的部分 | 樣本 |
| --- | --- |
| 函式自己（連同 inline 進來的） | 36.6 |
| harfrust（`Harf::shape`） | 28.4 |
| `FontSelector::select`，每個 grapheme 一次 | 20.8（`cluster_coverage` 14.6） |
| `WordRuns::push`（把字接回 run） | 11.8 |
| 字詞快取放進一個字（雜湊表的 entry、長大） | 約 7 |
| `records_of`（轉成紀錄） | 4.0 |
| 每個字建一次 `FontRef`（`units_scale`） | 約 4 |
| `space_reach`（每個字型第一次用到時算一次） | 2.1 |

「函式自己」照原始碼的行分（`perf script -S text::shape::shape_words -F srcline`，8 次共 227 個樣本）：

- 28%（每次約 8 個樣本）在 `Arc` 的 `drop`：`FontSelector::select` 每個 grapheme 回傳一份 `SelectedFont`（複製字型資料的 `Arc`，原子的加一），和目前的字型比完是同一個就丟掉（原子的減一）。
- 約 25% 在 `WordRanges::next`：找下一個字的結尾時逐個 byte 看分析的旗標。
- 其餘散在把 grapheme 的範圍收進 `SmallVec`、查字詞快取、呼叫 `runs.push` 前的準備。

所以逐個 grapheme 選字型一共約 29 個樣本（`select` 20.8 加上丟掉回傳值的 8），是整輪的 7.7%，是這裡最大的一塊。

### P5：第一次 shaping（2026-12-07）

三件事，都在 `text`，選到的字型和 shaping 的結果不變：

- `FontSelector::select_whole`：以字為單位 shaping 時，一個沒在字詞快取裡的字先整個問一次，每個字元第一個字型都有就整個字用它（取一次字元表、交出一份字型）；有缺的字元、有變體選擇符（它要和前一個字元一起判斷）或沒有第一個字型時回 `None`，照舊逐個 grapheme 問。default-ignorable 的字元不算缺，和逐個 grapheme 的規則一樣。整段 shaping 的那條路（`shape_segment_whole`：RTL、Arabic、開了少見 feature 的段）也一樣，整段先問一次，拿到就是一個 run；有行內物件（它自己一個 run）或 emoji（要連 emoji 的 family 一起找）的段照舊逐個 grapheme 問。
- `WordRanges::next`：前面沒有空白也沒有行內物件時，到下一個空白或 U+FFFC 的第一個 byte（`0xEF`）之前不會有字的分界，直接跳過去，不逐個 byte 看旗標。
- `shape_words` 的 `LastFont`：一段裡上一個用來 shaping 的字型的 `reach_id` 和縮放留著，下一個字是同一個字型就沿用（原本每個字各查一次雜湊表、各建一次 `FontRef` 讀 `head`）。

debug 的比對：整個字或整段拿到字型時逐個 grapheme 確認 `first_covers`；`WordRanges::next` 每次和逐個 byte 的結果（字的範圍和之後的狀態）比；`LastFont` 每次沿用都重查。

做過的檢查：

- `cargo test -p text`（53 + 112）、`cargo test -p layout`（61 + 508）通過；`cargo clippy -p text --all-targets -- -D warnings` 乾淨。
- `test.py reftest text inline floats` 通過；`test.py wpt css/css-text css/css-sizing css/CSS2/linebox css/css-inline css/css-fonts css/css-writing-modes`：12125 個檢查，0 個非預期（整段 shaping 的那條路也管 RTL，所以多帶 `css-writing-modes`）。
- mutation test（`mutants-shape.toml`）：16 條，15 條抓到（`select_whole` 6 條、`shape_words` 用它的地方 2 條、`WordRanges` 4 條、`LastFont` 1 條、整段 shaping 用它的地方 2 條；`WordRanges` 和 `LastFont` 靠 debug 的比對抓到）。沒抓到的一條是「有 emoji 的段也整段問」：第一個字型有那個 emoji 時兩種問法結果相同，只有樣式的 family 都沒有可用字型時才不同，測試設不了 script 的 fallback，記在 `docs/test-gaps.md`。
- 新的測試：`fonts.rs` 的單元測試 4 個（整段在第一個字型、缺字、變體選擇符、沒有任何字型有的 ignorable 和 tab），`tests/it/fonts.rs` 的 `a_word_s_font_is_asked_for_once_when_the_first_font_has_all_of_it`，`tests/it/shape_words.rs` 的 `an_inline_object_the_font_has_a_glyph_for_is_still_a_run_of_its_own`。

第一次量（只做了以字為單位的那條路，`0ff3c300` 對 `2821372a`）發現 `latin-ebook` 慢了 3.6%（79.6 → 82.5 ms，範圍不重疊）：這一頁開了 `hlig`、`dlig`，不能以字為單位，走整段 shaping 的那條路，每次 layout 逐個 grapheme 問約 90 萬次字型，而整理 `FontSelector::select` 時把找第一個字型的那段抽成函式，每次多了一點成本。所以把「整段先問一次」也用到整段 shaping 的那條路上，並把抽出來的函式標成 `#[inline]`。那一次其他的數字：Speedometer 五個 suite −1.5% 到 +0.5%（幾何平均 −0.4%，都在雜訊內：第一次 shaping 只在每個 suite 十輪裡的第一輪），blink-perf 其餘五頁 ±1.1%。

兩件都做完的量測（`8090a3f3` 對 `2821372a`，2026-12-07）。blink-perf 的 `layout/` 六頁，各 5 次：

| 頁 | 單位 | 前一步 | 這一步 | 差 |
| --- | --- | --- | --- | --- |
| `ArabicLineLayout` | runs/s | 827.1 | 828.6 | 快 0.2% |
| `hindi-line-layout` | runs/s | 1413.4 | 1415.8 | 快 0.2% |
| `japanese-kokoro-insert` | ms | 23.5 | 23.2 | −1.5% |
| `character_fallback` | ms | 4.5 | 4.5 | −1.1%（範圍重疊） |
| `latin-ebook` | ms | 80.3（80.0–80.8） | 52.9（52.6–53.1） | −34.1% |
| `line-layout` | runs/s | 1588.5 | 1605.7 | 快 1.1% |

`latin-ebook` 每次 layout 換一個字型大小、整份重新 shaping，約 90 萬個 grapheme 原本各問一次字型，現在每段問一次。Speedometer 五個 suite 各 9 次：Editor-TipTap 35.2 → 35.2、NewsSite-Next 66.9 → 67.2（+0.5%）、Perf-Dashboard 47.8 → 47.8、TodoMVC-Preact-Complex-DOM 15.0 → 14.8（−1.3%）、TodoMVC-WebComponents 21.1 → 21.3（+0.9%），範圍都重疊，幾何平均 1.000。Speedometer 上看不出來是因為第一次 shaping 只在每個 suite 十輪裡的第一輪；取樣（只跑第一輪）裡這一塊是整輪的 7.7%。

Editor-TipTap 第一輪再取樣 8 次（`8090a3f3`，和「第一次 shaping 的時間在哪」同樣的跑法），每次的平均：

| | 之前（`421fde46`） | 之後 |
| --- | --- | --- |
| 整輪 | 376.8 | 346.1（−8.1%） |
| 準備行內內容（`InlineContent::new`） | 194.8 | 168.9 |
| `shape_words` | 120.8 | 96.2 |
| 　選字型（`select` → `select_whole`） | 20.8 | 8.9 |
| 　函式自己 | 36.6 | 25.1 |
| 　harfrust | 28.4 | 27.0 |
| 　`WordRuns::push` | 11.8 | 10.9 |

`shape_words` 剩下的 96 裡，harfrust 27、函式自己 25、`WordRuns::push` 11、`select_whole` 9（每個字查每個字元的字元表）、字詞快取放進一個字約 9（雜湊表的 entry 和雜湊）、`records_of` 約 6。

### 4b：min-content 讀位置表試過（2026-12-07）

做法（`c568c64b`，之後撤掉）：`text` 多一個 `Clusters::plain_words`，把一段普通的 cluster 一個字一個字交出來（兩個行可以結束的地方之間的 cluster；簡單的 run 上往前掃文字的旗標 byte 找這些地方，字的寬度和結尾空白的寬度是位置表上兩個位置相減，Blink 的 `LineBreaker::HandleTextForFastMinContent`；其他的 run 逐個走、把字拼起來），`layout` 的 `content_widths_by` 量 min-content 改問它。測試、reftest、WPT（八個目錄 14978 個檢查）都過，mutation test 24 條全部抓到。

量測（對 `94ddefed`）：

| | 前一步 | 這一步 | 差 |
| --- | --- | --- | --- |
| Editor-TipTap（ms，9 次） | 35.1（34.9–35.6） | 36.0（35.7–36.2） | +2.6% |
| Perf-Dashboard | 47.4 | 48.1 | +1.5%（範圍重疊） |
| NewsSite-Next | 67.2 | 66.6 | −0.8% |
| TodoMVC-Preact-Complex-DOM | 15.0 | 14.8 | −1.7% |
| TodoMVC-WebComponents | 21.4 | 21.1 | −1.4% |
| `ArabicLineLayout`（runs/s，5 次） | 831.0 | 824.8 | 慢 0.7% |
| `hindi-line-layout` | 1423.8 | 1414.2 | 慢 0.7% |
| `line-layout` | 1593.2 | 1586.1 | 慢 0.4% |
| `japanese-kokoro-insert`、`character_fallback`、`latin-ebook`（ms） | | | +0.3% 到 +1.1% |

Editor-TipTap 第一輪取樣 8 次：量內容寬度從 16.8 變成 25.8 個樣本（`content_widths_by` 自己 10.6 → 14.2，另外 `Span::word` 3.2、`plain_advance` 6.1 → 7.9）。

為什麼沒有變快：動手前把 `content_widths_by` 自己的 10.6 個樣本都當成「逐個 cluster 走」的成本，以為一個字只讀兩個位置會少很多。實際上那個迴圈很緊（一個 cluster 一筆紀錄、一個旗標 byte），而一個字一個字讀時每個字要找它開頭那筆紀錄、往回找結尾的空白、掃一次它的 byte 有沒有內容；Latin 的文字一個 cluster 一個 byte，掃旗標 byte 找斷行機會的步數和逐個 cluster 走一樣多，CJK 的一個 cluster 三個 byte，掃的更多。所以撤掉，`layout` 照舊用 `Clusters::plain` 逐個加。留下來的只有兩個測試（`plain_clusters_are_measured_at_once` 裡：空白只在 block 的方向掛出去；跨樣式的連續空白一起掛），它們測的是原本就有的規則，是那次 mutation test 發現沒有測試守著的。

### 4b：「哪裡可以斷」只寫一份（2026-12-07）

動手前：`try_line_by` 的 handlers 和 `content_widths_by` 各自維護同樣的四個狀態（`prev_wrap`、`prev_was_break_space`、`glue_next`、`soft_hyphen`），各自寫 cluster 前、atomic inline 前、open tag 前能不能結束一行，共七處。

- `layout` 的 `WrapState`（`inline.rs`）放這四個狀態和三個問法：`before_cluster`（回 `EndBefore`：斷行機會和前面的 soft hyphen 怎麼處理、只有字中間能斷、不能）配 `after_cluster`（這個 cluster 留給下一個的：是不是 `break-spaces` 留著的空白、是不是 soft hyphen）；`before_atomic`（能不能）；`before_open_tag`（把後面內容前的斷行機會拿到自己前面）。`LineBuildState` 裡有一個，`content_widths_by` 有一個。
- 拿到答案之後做什麼沒有動：斷行記 `prev_boundary`／`emergency_boundary`，量寬度結束一行（字中間只在 `overflow-wrap: anywhere` 算，`EndBefore::at_the_narrowest`）。量寬度一段普通的 cluster 的 closure 原本自己寫一條簡化的規則，也改成問 `WrapState`。

行為有兩處變了，都是兩邊原本就不一致或走到沒有意義的結果的邊角：

1. `hyphens: none` 的 soft hyphen 後面緊接 open tag、內容的 `overflow-wrap` 不是 `normal`：斷行原本會記一個「字中間能斷」的地方在 tag 和它黏著的第一個 cluster 之間，量寬度不會。現在都不會（黏著的就不分開）。
2. atomic inline 前面沒有斷行機會（只有它是整段文字的第一個東西時；其他時候 `text` 的分析在它前後都標了斷行機會）、`overflow-wrap` 不是 `normal`：原本斷行和量寬度都把它當成字中間，前面有帶 padding 的開頭邊緣時邊緣自己留在一行。Blink 的 `LineBreaker` 只在前一個 item 後面可以斷時才在 atomic inline 前結束一行，open tag 後面永遠不行。現在 `before_atomic` 只回能不能，那裡不斷。第一次 mutation test 漏掉的 2 條就是這條規則，沒有測試走得到它。

做過的檢查：

- `cargo test -p layout`（65 + 509）通過；clippy、`cargo fmt --check`、`sanity.py` 乾淨。
- 新的測試：`inline.rs` 的 `a_line_may_end_before_a_cluster_by_one_set_of_rules`、`a_line_may_end_before_an_atomic_inline_by_the_same_rules`、`an_open_tag_takes_the_opportunity_before_what_follows_it`、`the_narrowest_lines_end_inside_a_word_only_where_anywhere`（直接問 `WrapState`），`tests/it/inline.rs` 的 `no_line_ends_between_a_start_edge_and_the_atomic_inline_a_text_starts_with`（上面第 2 處）。
- mutation test（`mutants-wrap.toml`）：39 條全部抓到（規則本身 26 條，兩邊怎麼用答案 13 條）。第一次 38 條漏 2 條（atomic inline 前字中間能斷，兩邊各一條），查出上面第 2 處、改了規則和測試之後重跑。
- `test.py reftest text inline floats` 通過；`test.py wpt` 同樣八個目錄：14978 個檢查，0 個非預期。

量測（`f5e273b8` 對 `303488ee`；Speedometer 9 次、blink-perf 5 次）：都在雜訊內。

| | 前一步 | 這一步 | 差 |
| --- | --- | --- | --- |
| Editor-TipTap（ms） | 34.8（34.6–35.3） | 35.2（34.9–35.5） | +1.0%（範圍重疊） |
| NewsSite-Next | 67.0 | 67.1 | +0.1% |
| Perf-Dashboard | 47.4 | 47.4 | 0.0% |
| TodoMVC-Preact-Complex-DOM | 14.8 | 14.9 | +0.7% |
| TodoMVC-WebComponents | 21.3 | 21.0 | −1.4% |
| 五個 suite 的幾何平均 | | | 1.001 |
| `line-layout`（runs/s） | 1610.5（1607.4–1613.3） | 1603.3（1598.4–1611.3） | 慢 0.4%（範圍重疊） |
| `ArabicLineLayout`、`hindi-line-layout` | 830.3、1420.3 | 829.4、1419.5 | 各慢 0.1% |
| `japanese-kokoro-insert`、`latin-ebook`（ms） | 23.3、52.9 | 23.3、52.7 | 0.0%、−0.3% |
| `character_fallback` | 4.8（4.3–5.2） | 4.5（4.2–5.1） | −6.2%（這頁每次差很多） |

### 4b：不換行的樣式也一段一段拿（2026-12-07）

動手前：`StretchStart::takes_stretch` 要求樣式會換行、前一個 cluster 的也會，`white-space: nowrap`／`pre` 的文字逐個 cluster 走（第 2 段量到斷行 3.1%、量內容寬度 3.4% 的 cluster，逐個走的裡面最多的）。

- 條件改成「這個 cluster 和前一個的樣式換不換行相同」。兩種交界的那一個 cluster 照舊逐個處理：會換行的後面第一個不換行的 cluster 前面可以結束一行，不換行的後面第一個會換行的不行，這兩條在 `WrapState::before_cluster`。
- 斷行（`take_stretch`）：不換行的一段問 `Clusters::plain_stretch` 時房間給無限大，所以整段收進去；它找到的斷行機會不記；收完比一次行寬，超出就 `end_before_overflow`（退到這一段之前最後一個可以結束的地方，沒有就繼續溢出）。空白在無限大的房間裡不會掛出去，和逐個走時不換行的空白不掛一樣。`text` 沒有改。
- 量內容寬度：一段普通的 cluster 的 closure 把樣式換不換行傳給 `before_cluster`，空白只在會換行時掛。
- debug build 兩條路比對時，不換行的一段收完的行寬離房間在加法順序的範圍內就不比（和會換行的一段的 `near_room` 同一個理由）。

做過的檢查：

- `cargo test -p layout`（66 + 509）通過；clippy、`cargo fmt --check`、`sanity.py` 乾淨。
- 新的測試：`text_that_does_not_wrap_is_taken_at_once`（放得下、剛好放得下、放不下退到前面、沒地方退就溢出、空白佔位置、不換行之後第一個會換行的 cluster 前不斷、`overflow-wrap` 不在裡面斷、量出來是一整塊）；四個既有測試裡「不換行的逐個走」的次數跟著改。
- mutation test（`mutants-nowrap.toml`）：9 條全部抓到。第一次漏 1 條（剛好放得下時 `>` 改成 `>=`），測試的房間要扣掉斷行的容許值才會剛好等於上限，改了之後抓到。
- `test.py reftest text inline floats` 通過；`test.py wpt` 同樣八個目錄：14978 個檢查，0 個非預期。

量測（`cddb471b` 對 `5efc0405`；Speedometer 9 次、blink-perf 5 次）：都在雜訊內，範圍都重疊（除了 `japanese-kokoro-insert` 快 1.3%）。不換行的文字在這些頁面上佔 cluster 的 3%，量不出差別是預期的；這一步是讓不換行不再是逐個走的理由。

| | 前一步 | 這一步 | 差 |
| --- | --- | --- | --- |
| Editor-TipTap（ms） | 35.1（34.8–35.3） | 35.2（34.8–35.4） | +0.3% |
| NewsSite-Next | 67.5 | 67.4 | −0.1% |
| Perf-Dashboard | 47.2（47.0–48.1） | 47.6（47.2–48.0） | +0.7% |
| TodoMVC-Preact-Complex-DOM | 14.8 | 14.9 | +0.7% |
| TodoMVC-WebComponents | 21.0（20.7–21.3） | 21.3（21.1–21.5） | +1.4% |
| 五個 suite 的幾何平均 | | | 1.006 |
| `line-layout`（runs/s） | 1598.8（1597.2–1602.2） | 1595.1（1592.2–1599.6） | 慢 0.2% |
| `ArabicLineLayout`、`hindi-line-layout` | 829.6、1416.6 | 830.6、1416.8 | 快 0.1%、0.0% |
| `japanese-kokoro-insert`、`latin-ebook`（ms） | 23.5、52.8 | 23.2、52.9 | −1.3%、+0.2% |
| `character_fallback` | 4.4（4.0–5.0） | 4.7（4.2–5.1） | +6.8%（這頁每次差很多） |

### 第 4 段做完時的檢查（2026-12-07）

4a、P1–P5、4b 都做完之後跑一次（`be49f7b7`）：`cargo fmt --check` 乾淨；`cargo clippy --workspace --all-targets -- -D warnings` 乾淨；`cargo test --workspace` 63 個 binary、6342 個測試通過，0 個失敗；`sanity.py` 的七項都過。

對 `main`（`11cde9f4`）量同樣的五個 suite（9 次）和六頁（5 次），驗收的「第 4 段做完時對 `main` 合計在雜訊內或更快」：

| | `main` | 這個 branch | 差 |
| --- | --- | --- | --- |
| Editor-TipTap（ms） | 50.4（50.0–50.7） | 35.1（34.8–35.5） | −30.3% |
| Perf-Dashboard | 48.3（47.7–48.7） | 47.7（47.4–48.0） | −1.3% |
| NewsSite-Next | 67.4 | 67.3 | −0.1% |
| TodoMVC-Preact-Complex-DOM | 14.8 | 14.8 | +0.3% |
| TodoMVC-WebComponents | 21.3 | 21.2 | −0.5% |
| 五個 suite 的幾何平均 | | | 0.927 |
| `latin-ebook`（ms） | 85.6（85.4–85.9） | 53.0（52.8–53.4） | −38.1% |
| `japanese-kokoro-insert` | 26.0（25.9–26.1） | 23.2（23.1–23.3） | −10.8% |
| `character_fallback` | 4.6 | 4.5 | −2.2%（範圍重疊） |
| `ArabicLineLayout`、`hindi-line-layout`（runs/s） | 825.2、1410.2 | 825.9、1411.2 | 各快 0.1% |
| `line-layout` | 1615.9（1612.7–1618.4） | 1588.6（1586.5–1592.2） | **慢 1.7%**（範圍不重疊） |
| 六頁時間的幾何平均 | | | 0.905 |

合計快；只有 `line-layout` 慢 1.7%，沒有達到「每一頁都在雜訊內或更快」。它是各步累積的：4a 把斷行拆成函式時慢 2.5%、標 `#[inline(always)]` 拿回一部分，之後各步在 ±1% 之間（上面各段的表）。算法沒有變慢的地方，是斷行最熱的迴圈的程式碼排列；這頁一行幾千個 cluster 都在同一個 run 裡，對它最敏感。之後動到 `handle_text`／`take_stretch` 的步驟（文字的 item 改成一段樣式）做完時再對 `main` 量這一頁。

### 5a：文字的 item 是一段樣式（2026-12-07）

`0b19adc5`，對 `0bf86f3e`（程式和第 4 段做完時相同）。

做了什麼：

- `PreparedItem::Text` 從「一個 shaped run」改成「一段同一個樣式、同一個 bidi level、中間沒有別的 item 的文字」：cluster 的頭尾、樣式、level、第一個 run。建 item 時 `TextStyles::push_run` 照樣式的範圍切每個 run，接得上前一個 item 的（同樣式、同 level、緊接著）併進去；樣式在 run 中間結束時問 `text` 一次那個 byte 的位置（帶提示），留在 item 上。
- 拿掉：`text_items_end`（「一段可以跨到哪個 item」的表和算它的函式）、`StyleCursor`（照 byte 查每個 cluster 的樣式的游標）和 `InlineLayout` 留著的樣式範圍、斷行裡 7 處 item 編號和 run 編號的換算、`StretchTaken`（一段不會離開它的 item，剩下「拿了」和「放不下」）。`inline.rs` 測試以外的部分 3247 → 3090 行。
- 行裡的片段（`CommittedSlice::Text`）帶著 item 的樣式：一個 item 在這一行、同一個 run 的 cluster 一片。建行不再照樣式切（一片問一次 `stretch`），行尾掛出去的空白讀片段的樣式。從右到左的 run 有兩個樣式時，以前是一片裡倒著排，現在是兩片由 bidi 的重排倒過來，位置相同。
- `text` 加三個讀法，既有的不動：`ShapedText::position_at`（byte 換成帶提示的位置）、`Cluster::run`、`Clusters::run`（逐個走和一段開頭要知道 cluster 在哪個 run，因為行裡的片段照舊一個 run 一片）。
- 一段普通的 cluster 的範圍變了一處：以前到「同一個樣式裡連續、沒有 spacing 的 run」為止，可以跨過 bidi level 的交界；現在到 item 結尾，而 item 在 level 換的地方切開（Blink 也是）。結果一樣，交界處多問一次。
- `letter-spacing` 和 `word-spacing` 是樣式的，所以整個 item 一樣，從 item 的第一個 run 讀（`spacing_of`）。單元測試的 `sized` 原本用一個樣式配兩種 spacing 的 run，真實內容不會有，改成有 spacing 時每種大小一個樣式。

測試：

- `layout` 的單元測試：`a_text_s_items_are_its_stretches_in_one_style_at_one_level`（取代只測游標的那個：一個 run 幾個樣式、沒有範圍、第一個範圍晚開始、兩個範圍同一個 byte、五個 run 一個樣式、樣式在 run 中間和 run 結尾結束、中間有別的 item、不相鄰的 run、不同 level）、`a_line_s_text_is_laid_out_an_item_at_a_time`（每個樣式各自一片、各自的 brush，從右到左時後面的樣式先排）、`a_space_at_a_line_s_end_hangs_by_its_own_style`；`a_stretch_goes_on_through_the_runs_of_its_item` 由原本跨 item 的那個改寫（一個 item 幾個 run，行裡一個 run 一片）；只測 `text_items_end` 的那個拿掉。`text` 的整合測試：`a_byte_is_given_as_a_position_and_a_cluster_says_its_run`。
- `cargo test -p text -p layout`：`text` 53 + 113、`layout` 67 + 509，全過。
- `mutants-items.toml`：25 條，25 條抓到。沒有寫成 mutant 的三處是等價的：找 run 的第一個樣式用 `<=` 或 `<`（相等時多出來的那一段是空的，被跳過）；run 的頭尾用 run 自己的位置或問 `position_at`（同一個位置）；`cluster_start.max(item 的開頭)`（token 的位置一定在它的 item 裡）。會讓排版不前進而跑到逾時的（迴圈結束的條件、每個 run 收完換下一個）也沒有寫。
- `test.py reftest text inline floats`：29 個檢查，0 個非預期。`test.py wpt css/css-text css/css-sizing css/CSS2/linebox css/css-inline css/css-fonts css/css-writing-modes css/css-flexbox css/css-tables`：14978 個檢查，0 個非預期。兩個都是 debug build，每一行、每次量內容寬度都和逐個 cluster 走的結果比對。
- `sanity.py` 七項、`cargo fmt --check`、`cargo clippy -p layout -p text --all-targets -- -D warnings`：乾淨。

量測（`0b19adc5` 對 `0bf86f3e`；Speedometer 9 次、blink-perf 5 次）：blink-perf 六頁都變快，幾何平均 0.955，四頁的範圍不重疊；Speedometer 五個 suite 合計不變（幾何平均 0.999）。斷行不再每個 cluster（或每一段）查一次樣式、不再每一段查「可以跨到哪個 item」，行裡每個 run 一片的文字建行時少問一次樣式；這些在一行很多 cluster 的頁面上看得到，在 Speedometer 上文字佔的時間太少。

| | 前一步 | 這一步 | 差 |
| --- | --- | --- | --- |
| Editor-TipTap（ms） | 34.8（34.6–35.2） | 35.1（34.8–35.3） | +0.9% |
| NewsSite-Next | 66.7（65.8–67.1） | 67.1（66.3–67.5） | +0.8% |
| Perf-Dashboard | 47.4（47.0–47.8） | 47.9（47.6–48.4） | +1.1% |
| TodoMVC-Preact-Complex-DOM | 14.9（14.7–15.1） | 14.9（14.6–15.2） | −0.3% |
| TodoMVC-WebComponents | 21.2（21.1–21.4） | 20.7（20.5–20.9） | −2.6% |
| 五個 suite 的幾何平均 | | | 0.999 |
| `ArabicLineLayout`（runs/s） | 830.6（829.3–833.2） | 891.6（890.6–893.3） | 快 7.4% |
| `hindi-line-layout`（runs/s） | 1424.3（1421.5–1428.2） | 1529.2（1525.4–1533.9） | 快 7.4% |
| `line-layout`（runs/s） | 1604.9（1598.4–1607.0） | 1681.0（1677.8–1686.2） | 快 4.7% |
| `japanese-kokoro-insert`（ms） | 23.4（23.2–23.5） | 22.6（22.5–22.6） | −3.2% |
| `latin-ebook`（ms） | 52.8（52.7–53.1） | 52.2（51.9–52.4） | −1.1% |
| `character_fallback`（ms） | 4.6（4.2–5.0） | 4.5（4.1–5.1） | −4.3%（這頁每次差很多） |
| 六頁的幾何平均 | | | 0.955 |

Speedometer 上 Editor-TipTap、NewsSite、Perf-Dashboard 各慢 1% 左右，範圍都重疊（Perf-Dashboard 只重疊在 47.6–47.8），照「已決定的事項」第 4 條不當場追；Perf-Dashboard 的文字很少，前幾步它也在 ±1% 之間來回。peak memory −3.0% 到 +0.8%。

`line-layout` 對 `main`：第 4 段做完時比 `main` 慢 1.7%（「第 4 段做完時的檢查」），那時記了動到 `handle_text`／`take_stretch` 的步驟做完再量。這一步之後（`0b19adc5` 對 `11cde9f4`，5 次）是 1604.8（1601.8–1609.9）→ 1668.2（1664.3–1669.9）runs/s，比 `main` 快 3.9%，範圍不重疊。驗收的「每一頁在雜訊內或更快」現在六頁都成立。

### 5b-1：一片文字的 metrics 是樣式的第一個可用字型的（2026-12-07）

對 `34ef16e3`。「已決定的事項」第 14 條的第一步：只換 metrics 從哪個字型來，fragment 照舊一個字型一片，讓看得到的改變和 5b-2 的結構改變分開。

做了什麼：

- `SharedTextRun` 的 ascent、descent、底線和刪除線的位置和粗細，從「這個 shaped run 的字型的」改成「這段文字的樣式的第一個可用字型的」（`InlineLayout::text_metrics`；`InlineLayout` 留著每個 span 的第一個可用字型的 metrics，原本只拿來算 `StyleMetrics`）。字型、合成粗體和斜體、variations 照舊是 run 的：那是畫 glyph 用的。
- `InlineContent` 多一張「每段文字（brush）是哪個 span」的表（`spans`）：fragment 是照 brush 做的，metrics 是照 span 留的。5b-2 把 fragment 改成照 item（帶著樣式）做時再看它還要不要。
- 省略號和軟連字號的 hyphen（`substitute_fragment`）照同樣的規則：用它的樣式的第一個可用字型的 metrics，不是畫它的那個字型的。
- 樣式的每個 family 都沒有字型時退回 run 的字型的 metrics。這條路在測試裡走不到：指名的 family 不存在時，解析出來的 family 清單裡還有預設的字型，第一個可用字型就是它（把這個退路拿掉，`layout` 的測試沒有一個失敗）。留著是因為 `OwnedFont::metrics` 的型別允許沒有，沒有時 0 高的文字比用畫它的字型的差。
- 跟著變的（都讀 fragment 的 ascent／descent，程式沒改）：inline box 的高度（元素的第一段文字的 metrics）、`<br>` 和行尾的選取框、`getClientRects()` 和 `Range` 的盒子、hit test 的範圍、選取的反白、scroll anchoring、裝飾線。行高不變（`LineBoxMetrics::add_text_style` 照舊在 `line-height: normal` 時把 run 的字型算進去）。

測試：

- `layout` 的整合測試：`a_text_is_measured_with_its_style_s_first_font_whatever_draws_it`（Ahem 沒有 `€`，Lato 畫的那一片和前後的 Ahem 的 ascent、descent、底線和刪除線的四個量都相同；每個樣式用自己的第一個字型）、`an_inline_box_of_fallback_text_is_as_tall_as_its_first_font`、`an_ellipsis_and_a_hyphen_are_measured_with_their_style_s_first_font`（第一個字型是只有幾個 glyph 的 Roboto 子集，文字、省略號和 hyphen 都由 Ahem 畫，高度都是 Roboto 的）。`text_fragments_share_what_their_run_and_style_give` 最後一段的前提改了：兩個字型的兩片，字型不同、ascent 相同（原本斷言不同）。
- `paint` 的整合測試：`a_fallback_font_s_text_is_decorated_as_its_style_s_first_font_s`（`from-font` 的底線和刪除線，Lato 畫的那一片和 Ahem 的在同一個 y、同樣粗；單獨的 Lato 文字的不同）。
- `cargo test -p layout -p paint`：`layout` 67 + 512、`paint` 9 + 313，全過。
- `mutants-metrics.toml`：5 條，5 條抓到。主要的那條（metrics 用 run 的字型的）另外手動套用確認：`layout` 4 個測試、`paint` 1 個測試失敗。沒有寫成 mutant 的一處是上面說的走不到的退路。
- `test.py reftest`（整套）：168 個檢查，0 個非預期。`test.py wpt css/css-text css/css-text-decor css/css-pseudo css/css-overflow css/css-ui css/css-sizing css/CSS2 css/css-inline css/css-fonts css/css-writing-modes css/css-display css/css-flexbox css/css-tables css/css-size-adjust`：22099 個檢查，0 個非預期。沒有任何預期結果要改：清單裡的測試沒有一個依賴 fallback 字型畫的文字的高度或裝飾線的位置。
- `sanity.py` 七項、`cargo fmt --check`、`cargo clippy -p layout -p paint --all-targets -- -D warnings`：乾淨。

量測（`6387f75d` 對 `34ef16e3`；Speedometer 9 次、blink-perf 5 次）：兩邊都在雜訊內，這一步只換了 fragment 的 metrics 從哪裡讀，沒有改排版的路徑。Speedometer 五個 suite 的幾何平均 1.004，每個 suite 的範圍都重疊；blink-perf 六頁的幾何平均 0.996。

| | 前一步 | 這一步 | 差 |
| --- | --- | --- | --- |
| Editor-TipTap（ms） | 35.1（34.8–35.4） | 35.3（35.1–36.0） | +0.6% |
| NewsSite-Next | 67.0（66.3–67.7） | 67.1（66.5–67.9） | +0.2% |
| Perf-Dashboard | 47.9（47.4–48.2） | 47.7（47.2–48.1） | −0.4% |
| TodoMVC-Preact-Complex-DOM | 14.8（14.4–15.0） | 15.0（14.8–15.2） | +1.4% |
| TodoMVC-WebComponents | 21.1（20.9–21.2） | 21.2（21.0–21.3） | +0.5% |
| 五個 suite 的幾何平均 | | | 1.004 |
| `ArabicLineLayout`（runs/s） | 888.1（887.1–890.1） | 888.9（886.6–891.8） | 快 0.1% |
| `hindi-line-layout`（runs/s） | 1513.6（1505.6–1517.5） | 1521.4（1517.6–1525.9） | 快 0.5% |
| `line-layout`（runs/s） | 1680.5（1676.9–1685.3） | 1695.5（1691.6–1698.3） | 快 0.9% |
| `japanese-kokoro-insert`（ms） | 22.7（22.6–22.8） | 22.4（22.4–22.5） | −1.3% |
| `latin-ebook`（ms） | 52.4（52.1–52.7） | 52.6（52.3–52.9） | +0.4% |
| `character_fallback`（ms） | 4.6（4.2–5.2） | 4.6（4.1–5.1） | 0.0% |
| 六頁的幾何平均 | | | 0.996 |

peak memory −1.9% 到 +2.3%。

### 5b-2：一個 item 一片 fragment（2026-12-07）

對 `d2018e35`。「已決定的事項」第 14 條的第二步。

做了什麼：

- 行裡的片段（`CommittedSlice::Text`）不在 shaped run 的交界切：同樣式、同 bidi level、接得上的 cluster 都在同一片。建行時一片的寬度是它每個 run 的那一段加起來（一個 run 問一次 `stretch`），`LaidOutGlyphRun` 和 `TextFragment` 的 `GlyphSpan` 跨它的幾個 run。
- `text` 加 `ShapedText::run_parts`（一段 cluster 一個 run 一個 run 給，可以從兩頭走）和 `GlyphSpan::for_each_part`（照畫的順序，從右到左時最後一個 run 先）。既有的 `for_each_glyph`、`clusters`、`byte_range` 本來就讀得了跨 run 的範圍（glyph 紀錄是一個平的陣列），沒有改。
- `SharedTextRun` 從「一個 shaped run、一個樣式一份」改成「一段文字（一個 brush）一份」：樣式、文字來源、主要字型的 metrics 一份；字型、合成的粗體和斜體、variations、空白的寬度是 `RunFont`，這段文字落在的每個 shaped run 一個（`font_of`）。`InlineContent` 留著的表從以 (run, brush) 為鍵的 hash map 變成照 brush 排的陣列。
- `TextFragment` 拿掉 `font()`、`embolden()`、`skew()`、`variations()`；字型經 `for_each_font_of_visible_glyphs`（每一段同字型的 glyph 從第幾個看得到的 glyph 開始；glyph 本身照舊用 `for_each_visible_glyph` 讀，不帶字型）和 `font_runs()`（每種字型一段：幾個 glyph、多寬；相鄰、畫法相同的 run 併成一段，沒有 glyph 的 run 不算）讀。
- `paint` 的 `text_run`：一片的 glyph 照字型分成幾個 `DrawGlyphs`（相鄰、畫法相同的併成一個），陰影、選取外的裁切、選取的疊圖各自對每個 op 做；裝飾線照舊一片一組。DevTools 的 `platform_fonts` 照 `font_runs` 數。`paint` 多依賴 `smallvec`（一片幾乎都只有一種字型，不為它配置）。
- 沒有改的：`text-overflow` 的省略（藏的是整片裡第幾個 glyph 起、第幾個之前，和字型無關）、hit test、游標、選取的矩形、`text_rects`、scroll anchoring、裝飾線的位置。行尾選取框的寬度照舊是行尾那段文字的字型的空白寬（片裡邏輯順序最後一個 run 的）。

看得到的改變（原本說這一步畫面不應該再變，有兩處變了）：

- 同一個樣式、同一個方向、混了 fallback 字型的文字，現在是一片：`getClientRects()` 一行一個矩形（原本每換一次字型一個），底線和刪除線一條（原本每片一條，接在一起）。點線和虛線因此不同：間隔照一條線的長度調整（Blink 的 `DashEffectFromStrokeStyle`），原本每個字型的片各自從頭排，現在整段連續。
- WPT 的 `css/css-text-decor/text-decoration-dotted-001.html` 從通過變成失敗，標成預期失敗（`.ini` 寫了原因）。它的測試頁是「foo + 希伯來文 + baz」（方向換兩次，三片），參考頁用 `bidi-override` 把同樣的字排成一個方向（現在是一片）；要通過得把一個 decorating box 的點線當成一條畫。原本通過是碰巧：參考頁的三種字型剛好也切成三片，切在同樣的地方。wpt.fyi 上 Chrome 158 和 Safari 27.2 也失敗，Firefox 161 通過（2026-12-07 查，revision `7901dcf618`）。記進 `docs/limitations.md`。

測試：

- `text`：`a_range_is_read_a_run_at_a_time`（四個 run 的文字，各種頭尾落點的範圍從兩頭讀；兩個 run 的 span 從左、從右的 part 順序，各 part 的 glyph 接起來等於整段的）。
- `layout` 單元測試：`a_stretch_goes_on_through_the_runs_of_its_item` 最後一段改成「一個 item 在一行是一片，跨四個 run，寬度是它們加起來」；`text_fragments_are_compared_by_value` 加 `first_run`、`fonts` 和 `RunFont` 的每個欄位。
- `layout` 整合測試：`a_run_of_text_has_the_fonts_that_draw_it_in_the_order_they_are_drawn`（Ahem + Lato 一片三段字型，glyph 和 cluster 的 x；`bidi-override` 從右到左時字型和 glyph 的順序反過來；同一個字型的兩個 script 是一段）、`a_run_of_text_ends_where_its_direction_does`、`a_run_s_glyphs_are_counted_in_the_font_that_drew_them`（DevTools）；`text_fragments_share_what_their_run_and_style_give` 的最後一段改成一片、兩種字型、共用的紀錄做一份，行尾的空白是第二種字型的；`a_text_is_measured_with_its_style_s_first_font_whatever_draws_it` 改成一片。讀單一字型的測試改用測試的 `font_of`（斷言只有一種字型）。
- `paint` 整合測試：`a_run_of_text_is_drawn_a_font_at_a_time`（三個 op、各自的 glyph、位置接續；同一個字型的兩個 run 一個 op；`text-overflow` 切在第二種字型裡；從右到左的區塊裡左邊被藏掉兩種字型的 glyph，只剩最後一種字型的一個 op）；`a_fallback_font_s_text_is_decorated_as_its_style_s_first_font_s` 改成一條底線、一條刪除線，和整段一樣長。
- `cargo test -p text -p layout -p paint`：`text` 53 + 114、`layout` 67 + 515、`paint` 9 + 314，全過。
- `mutants-fragments.toml`：42 條，42 條抓到（第一版 36 條；繪製改寫之後換掉讀 glyph 的那幾條、加了被藏掉的 glyph 和字型起點的幾條）。第一版第一次跑漏了 2 條，各補一個測試：「片段跨到另一個 bidi level」（原本靠「同一個 run」的條件擋住，測試字型的 glyph 都是方塊，順序反了看不出來；補 `a_run_of_text_ends_where_its_direction_does`，看 cluster 的順序）和「DevTools 把一片的 glyph 都算在第一個字型」（補 `a_run_s_glyphs_are_counted_in_the_font_that_drew_them`）。沒有寫成 mutant 的：共用紀錄涵蓋的 run 範圍取大了（從第 0 個 run 起、或到文字結尾）結果一樣，只是多做幾個 `RunFont`；建行時「這一片剩下的是空的就不再問」是省一次查找的提早結束；建行的迴圈不前進會跑到逾時；`for_each_font_of_visible_glyphs` 只有一個字型時的快路拿掉結果一樣（debug build 照一般的路再算一次比對）。
- `test.py reftest`（整套）：168 個檢查，0 個非預期。`test.py wpt`（和 5b-1 同樣的 14 個目錄）：22099 個檢查，1 個非預期（上面那個），標成預期失敗後 `css/css-text-decor` 1355 個檢查 0 個非預期。
- 第 5 段做完：`cargo test --workspace`、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 七項。

量測（`c47fac5f` 對 `d2018e35`；Speedometer 9 次、blink-perf 5 次）：一個字一個 run 的文字（阿拉伯文、印地文）和 script 交錯的文字（日文）原本一個 run 一片，現在一行一片，blink-perf 六頁的幾何平均 0.698。Speedometer 五個 suite 的幾何平均 1.004，每個 suite 的範圍都重疊：它們的文字幾乎都是一個 run，本來就是一行一片。

| | 前一步 | 這一步 | 差 |
| --- | --- | --- | --- |
| Editor-TipTap（ms） | 35.2（35.0–35.5） | 35.1（35.0–35.6） | −0.3% |
| NewsSite-Next | 66.7（65.8–68.0） | 67.2（66.4–67.6） | +0.8% |
| Perf-Dashboard | 47.5（47.2–47.9） | 47.5（47.0–47.9） | +0.1% |
| TodoMVC-Preact-Complex-DOM | 14.7（14.4–15.0） | 14.9（14.4–15.2） | +1.4% |
| TodoMVC-WebComponents | 21.3（21.0–21.5） | 21.3（21.1–21.5） | +0.2% |
| 五個 suite 的幾何平均 | | | 1.004 |
| `ArabicLineLayout`（runs/s） | 889.7（888.3–891.9） | 2413.6（2406.6–2419.4） | 快 171.3% |
| `hindi-line-layout`（runs/s） | 1521.8（1518.0–1525.6） | 2976.2（2969.6–2985.9） | 快 95.6% |
| `line-layout`（runs/s） | 1680.6（1674.7–1686.0） | 1674.0（1668.8–1678.9） | 慢 0.4% |
| `japanese-kokoro-insert`（ms） | 22.6（22.5–22.7） | 15.1（15.1–15.3） | −33.0% |
| `latin-ebook`（ms） | 52.5（52.3–52.8） | 52.8（52.6–53.0） | +0.6% |
| `character_fallback`（ms） | 4.9（4.5–5.3） | 4.4（4.0–5.1） | −9.2%（區間很寬，不算） |
| 六頁的幾何平均 | | | 0.698 |

peak memory −0.6% 到 +0.6%。

第一版（`b213ac7c`）量到 Editor-TipTap 慢 3.8%（35.3（35.1–35.5）→ 36.6（36.3–37.0），前幾步都在 35.1 上下）、`line-layout` 慢 2.9%，超過「已決定的事項」第 4 條的門檻，當場查：

- `bench.py speedometer --sample --suites Editor-TipTap --against d2018e35 --runs 4`（約定的每步量測之外多做的，共三次）：cycles +4.1%、instructions +7.3%，多出來的全在 `paint` 的 `text_run`（instructions 的取樣 226 → 約 480）。排版那一側（`InlineContent::new`、`shared_run`、建行）沒有變。
- 原因：第一版讓每個 glyph 帶著它的字型交給 `paint`（`for_each_visible_glyph_in_its_font`）。`for_each_part` 把同一個 closure 交給從左、從右兩個迴圈，編譯器沒有 inline，每個 glyph 多兩層呼叫；`paint` 每次 paint 把每一片的每個 glyph 都走一遍。
- 第一次改（字型一個 run 講一次、`for_each_part` 只有一個呼叫的地方）：都 inline 了，`text_run` 還是多 40% 的指令（226 → 319）：glyph 的迴圈包在一個 run 一圈的迴圈裡，迴圈的狀態留在記憶體。
- 定下來的寫法（`c47fac5f`）：glyph 照原本的 `for_each_visible_glyph` 讀（整片一個平的迴圈，跨 run 的片也是——glyph 紀錄是一個陣列），字型另外問 `for_each_font_of_visible_glyphs`，整段文字只有一個字型時不讀 glyph。取樣：cycles +0.3%、instructions +0.9%，`text_run` 不在差異裡。建行時每片多問的一次 `stretch`（剩下的是空的）也拿掉。

### 第 7 段開始前：`latin-ebook` 的時間在哪（2026-12-07）

`c47fac5f` 的 `perf` profile（frame pointers），`perf record -e cycles:u -c 1000003 --call-graph fp --user-callchains` 包住只跑這一頁的 blink-perf（多 process，整頁 20 次量測都在裡面），一次，7557 個樣本；renderer 的 main thread 佔 86%，其餘是量測的 Python 和其他 process。下面的百分比是對全部樣本。

| | 佔 |
| --- | ---: |
| 準備行內內容（`InlineContent::new`） | 57.9% |
| 　shaping（`shape_with_line_breaks`） | 48.6% |
| 　　harfrust（`harfrust::shape::shape`） | 17.0% |
| 　　整段問一次第一個字型（`select_whole`；其中查字元表 5.3%） | 6.5% |
| 　　逐個 grapheme 選字型（`select`：整段裡有第一個字型沒有的字元時） | 5.8% |
| 　　把 glyph 收成紀錄（`push_run`、`records_of`） | 4.9% |
| 　　分析字元（`analyze_with_char_rules`） | 5.4% |
| 　其餘（收集文字、`InlineContent::new` 自己） | 9.3% |
| 排版（`BoxTree::layout`） | 14.9% |
| 　斷行（`break_lines`） | 7.6% |
| 　做 fragment（`fragments_sharing`） | 4.2% |
| 　位置表（第一次用到時算） | 4.1% |

沒走字詞快取的條件：頁面的 `font-variant-ligatures: common-ligatures historical-ligatures discretionary-ligatures` 打開了 `hlig` 和 `dlig`，`Words::may_split` 對要求了預設關閉的 feature 的文字回答不能切（`asks_for_rare_features`：`space_reach` 只分析預設打開的 feature 的 lookup）。

臨時把那個條件拿掉（沒有 commit，量完還原；這個字型的結果剛好一樣，一般不成立）再量同一頁：55.2、56.1 ms，原本 54.3 ms（都是 `perf` profile 的 build，比 release 慢一點）。取樣：`shape_words` 佔 36.8%（原本 `shape_segment_whole` 37.3%），其中沒中快取而 shaping 的 11.7%、`shape_words` 自己 9.5%、把字接成 run 6.5%、選字型 6.6%。這一頁每次量測換一個字型大小、整份重排，快取的鍵有大小，所以每個不同的字每次都重新 shaping，省下來的和每個字的固定成本相抵。

結論：這一頁慢不是因為沒走字詞快取。和 Chrome 的差距現在是 52.8 對 42.5 ms（1.24 倍；42.5 是 RFC 開始前量的 Chrome），看得出多做的是選字型的 12.3%。


### 第 7 段：先用第一個字型 shaping（2026-12-07）

對 `c47fac5f`。「已決定的事項」第 17 條。

做了什麼：

- `text` 的 `shape_text`（整段 shaping 裡沒有 inline object 的一段文字）和 `shape_words`（一個字）先用樣式的第一個可用字型（`FontSelector::first_font`）shaping，再用 `lacking_units` 從結果讀缺什麼：沒有缺，這次 shaping 就是結果；有缺，`font_runs` 把範圍分成每段一個字型（缺的單位問 `select`，其餘是第一個字型，相鄰同字型的併起來），每段各自 shaping。
- `lacking_units`：glyph 照文字的順序（從右到左的 buffer 反過來），在「同時是 shaping 的 cluster 開頭和 grapheme 開頭」的 glyph 切成單位，單位裡有 `.notdef`（控制字元的不算）就是缺的；單位的 byte 範圍到下一個單位的第一個 glyph 為止，所以沒有 glyph 的字元跟著前一個單位。
- `shape_segment_whole`：有 emoji 的 segment 照舊走逐個 grapheme 的 `shape_clusters`；其餘在 inline object 的地方切開，object 自己一個 run、用前一個 run 的字型（沒有時問 `select`），中間的文字交給 `shape_text`。
- 拿掉 `FontSelector::select_whole`、`covers_whole`、debug 的 `first_covers` 和它們的比對。
- `cluster_coverage` 不要求字型有控制字元（tab 除外）：`is_undrawn_control`。

量之前的兩個版本（都沒有 commit）：

- 只改整段的路、留著「第一個 cluster 第一個字型有才試」的防護，缺 glyph 時切出留下的 glyph：`latin-ebook` 54.3 → 49.1 ms（`perf` profile 的 build）。取樣看到剩下的 `select` 5.0% 全是換行字元：每個 `"\n"` 都問遍 fallback 的字型、最後回到第一個。加了控制字元的規則之後 46.0 ms。
- 把以字為單位的路也改掉之後，發現兩條路必須是同一個判斷（debug build 的比對），防護和切 glyph 都拿掉，成為現在的寫法：46.4 ms。

看得到的改變：

- 字元表沒有、但 shaping 得出來的字留在第一個字型（測試：造出來的字型沒有 U+00E1、有 `a` 和 U+0301，`á` 排成那兩個 glyph，不問別的字型）。
- 沒有 glyph 的字元跟著前一個字換字型：`layout` 的 `an_ellipsis_and_a_hyphen_are_measured_with_their_style_s_first_font` 裡 `XX&shy;` 那一片從 2 個 glyph 變成 3 個，soft hyphen 原本算第一個字型的（那個字型沒有 glyph 可以代替它，所以沒有 glyph），現在和前面的 `X` 一起在 Ahem，是一個寬度為零的空白 glyph；寬度照舊 40px。

測試：

- `text` 單元測試（`fonts.rs`）：`the_first_font_is_the_one_a_cluster_it_has_is_given`、`a_cluster_with_a_variation_selector_is_in_the_font_of_what_it_follows`、`a_character_no_font_draws_is_in_the_first_font_with_none_looked_for`（取代 `select_whole` 的四個）。
- `text` 整合測試，新的 `shape_fonts.rs`：`a_character_the_first_font_shapes_from_its_parts_stays_in_it`、`what_the_first_font_lacks_is_looked_for_a_grapheme_cluster_at_a_time`（重音跟著底字；不是第一個字的字；相鄰的併成一個 run；沒有字型有的字元留在第一個字型）、`text_from_the_right_is_looked_for_in_the_order_it_is_read`、`a_line_feed_is_no_lack_of_a_font`、`an_inline_object_is_in_the_font_of_the_run_before_it`；除了從右到左的那個，都是以字為單位和整段各 shaping 一次、比對相同。`fonts.rs` 兩個數「問了幾次」的測試改了數字（整段 1 次、不再每個 cluster 一次）。
- `cargo test -p text -p layout -p paint`：`text` 52 + 119、`layout` 67 + 515、`paint` 9 + 314，全過。
- `mutants-first-font.toml`：26 條，25 條抓到。漏的一條「tab 也算沒有字型畫的控制字元」：只有第一個字型沒有空白時才不同，測試字型都有空白，記進 `docs/test-gaps.md`。原本記在那裡的「有 emoji 的 segment 不整段問一次」現在抓得到（拿掉條件的話 emoji 會被第一個字型排成缺的 glyph、再用沒有 emoji family 的問法找），刪掉。`mutants-shape.toml` 裡 `select_whole`、`covers_whole` 的幾條對不上現在的程式了，檔案開頭註明。
- `test.py reftest`（整套）：168 個檢查，0 個非預期。`test.py wpt`（和 5b 同樣的 14 個目錄）：22099 個檢查，0 個非預期。
- `sanity.py` 七項、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`。

量測（`3c561892` 對 `c47fac5f`；Speedometer 9 次、blink-perf 5 次）：

| | 前一步 | 這一步 | 差 |
| --- | --- | --- | --- |
| Editor-TipTap（ms） | 35.6（35.3–35.9） | 35.1（34.8–35.3） | −1.5% |
| NewsSite-Next | 67.0（66.0–67.5） | 66.8（66.3–68.0） | −0.3% |
| Perf-Dashboard | 47.4（46.9–48.0） | 47.6（47.2–48.1） | +0.5% |
| TodoMVC-Preact-Complex-DOM | 15.0（14.7–15.3） | 14.7（14.5–14.9） | −1.7% |
| TodoMVC-WebComponents | 21.3（21.1–21.4） | 21.2（21.0–21.4） | −0.2% |
| 五個 suite 的幾何平均 | | | 0.994 |
| `ArabicLineLayout`（runs/s） | 2432.2（2422.1–2440.0） | 2418.7（2413.3–2425.8） | 慢 0.6% |
| `hindi-line-layout`（runs/s） | 2966.1（2960.6–2972.8） | 2927.7（2921.6–2938.1） | 慢 1.3% |
| `japanese-kokoro-insert`（ms） | 15.2（15.2–15.3） | 15.3（15.2–15.4） | +0.7% |
| `character_fallback`（ms） | 4.3（4.1–5.0） | 4.8（4.3–5.3） | +11.5% |
| `latin-ebook`（ms） | 52.6（52.4–52.8） | 44.4（44.2–44.6） | −15.6% |
| `line-layout`（runs/s） | 1666.8（1664.7–1669.7） | 1667.6（1663.0–1673.9） | 快 0.1% |
| 六頁的幾何平均 | | | 0.994 |

- `latin-ebook` 和 Chrome 的差距從 1.24 倍變成 1.04 倍（44.4 對 42.5 ms；42.5 是 RFC 開始前量的 Chrome）。
- `character_fallback` 變慢是預期的代價：它每次把各種 script 的字元各放一個進同一段文字，每個 segment 都是第一個字型沒有的，現在多一次全部缺 glyph 的 shaping（commit 前的版本量到 +7.7%，同一個方向）。`japanese-kokoro-insert` 同樣的原因，commit 前量到 +2.0%、這次 +0.7%。
- peak memory：−0.8% 到 +1.6%。

`japanese-kokoro-insert` 的取樣（這一步的 `perf` profile，一次，4608 個樣本；約定的每步量測之外多做的，為了看多 shaping 的那一次佔多少）：`font_runs` 佔全部樣本的 22.0%，幾乎都是它問的 `select`（20.9%）：每個缺的 cluster 逐個字型看字元表（`cluster_coverage` 13.2%）。以字為單位那條路上真的在 shaping 的（含多出來的那一次）只有 3.2%，`lacking_units` 0.5%。所以這類頁面下一塊是「缺的部分怎麼找到字型」，不是多出來的那次 shaping（README 的「待決定」第 1 條）。

### 第 7 段：缺的範圍交給別的字型 shaping，試過（2026-12-07）

「已決定的事項」第 18 條。兩種都寫完、測試都過，量了之後沒有留；下面的時間是 `perf` profile 的 build 只跑那一頁（`one_page.py`，約定的每步量測之外），「之前」是前一步（`3c561892`）。

| | 之前 | 照字型的順序一個一個試 | 用缺的第一個 cluster 找字型 |
| --- | --- | --- | --- |
| `japanese-kokoro-insert`（ms） | 16.0–16.3 | 16.0–16.3 | 15.4 |
| `character_fallback`（ms） | 4.75–5.0 | 13.1 | 4.6 |
| `latin-ebook`（ms） | 45.3–45.7 | 45.9–46.0 | 45.5 |
| `line-layout`（runs/s） | 1642–1650 | 1645 | 1653 |

- 照順序試（`FontSelector` 多一個「第一個之後的第 N 個字型」，缺的範圍在每個字型裡 shaping 一次，直到不缺）：`japanese-kokoro-insert` 的取樣裡 `font_runs` 從 22% 變成 44%，其中 harfrust 18%。`fc-match -s serif` 列出 51 個 family，日文的（Noto Serif CJK）排第 9 個：樣式的 family 清單是 generic family 展開之後的，分不出哪些是作者列的。
- 用缺的第一個 cluster 找字型（`select` 問一次，整段交給找到的字型 shaping，它排得出來的都算它的；shaper 留著上一次的 buffer，接著要同一段時不重做）：`font_runs` 17.9%，其中 `select` 10.3%、harfrust 4.1%。這一頁每兩三個字換一次 script（漢字、假名），segment 很短，一段問一次省不了多少。
- 第二種的行為差異：三個字型 Made（`a`、`b`）、Second（多一個 `x`）、Ahem（`c`、`x` 都有），文字 `cxx`：逐個問是 `c` 在 Ahem、`xx` 在 Second；第二種是三個都在 Ahem（為 `c` 找到的字型也排得出 `x`）。
- 第二種的 mutation（38 條）：33 條抓到。漏的 5 條裡 2 條是「找到的字型不跨過空白試」（要第一個字型沒有空白才測得到）、1 條是 shaper 不重用上一次的結果（只影響速度）。
- 這個版本的 diff 沒有 commit。

留下來的：`FontSelector::new` 替一開始的 script（Latin）設 fallback。試第二種時寫的測試（Latin 的 fallback 設成 Ahem、樣式的字型沒有 `c`，文字 `aca`）發現 `c` 沒有換到 Ahem：新的 query 沒有 fallback，`set_script` 只在 script 改變時設，而一開始就是 Latin。

- 測試（`shape_fonts.rs`）：`what_the_first_font_lacks_is_in_the_first_of_the_fonts_that_has_it`（三個字型，每個 cluster 在第一個有它的字型，不管它前面是什麼）、`what_a_style_s_fonts_lack_is_in_a_font_its_script_falls_back_to`（Greek 的 fallback 兩個字型；Latin 開頭的文字拿得到 Latin 的 fallback）。script 的 fallback 測試設得了：`FontContext::collection` 是公開的，直接 `set_fallbacks`。
- `cargo test -p text -p layout -p paint`：`text` 52 + 121、`layout` 67 + 515、`paint` 9 + 314，全過。`mutants-first-font.toml` 多一條（拿掉那一行），抓到。
- `test.py reftest`（整套）：168 個檢查，0 個非預期。`test.py wpt`（同樣的 14 個目錄）：22099 個檢查，0 個非預期。`sanity.py` 七項、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`。

量測（`cb943e6d` 對 `3c561892`；blink-perf `layout/` 六頁各 5 次、Speedometer 五個 suite 各 9 次），程式的差別只有 `FontSelector::new` 多設一次 fallback：

| 頁面 | 單位 | 之前 | 之後 | 變化 |
| --- | --- | --- | --- | --- |
| `layout/ArabicLineLayout.html` | runs/s | 2428.1 | 2417.7 | -0.4% |
| `layout/hindi-line-layout.html` | runs/s | 2949.7 | 2932.3 | -0.6% |
| `layout/japanese-kokoro-insert.html` | ms | 15.5 | 15.5 | +0.0% |
| `layout/character_fallback.html` | ms | 5.0 | 5.0 | +0.0% |
| `layout/latin-ebook.html` | ms | 44.3 | 45.2 | +2.0% |
| `layout/line-layout.html` | runs/s | 1676.4 | 1668.5 | -0.5% |

六頁時間的幾何平均 1.006。`latin-ebook` 的 2% 多半不是這一行：取樣裡 `set_fallbacks` 佔那一頁的 0.24%（每次 shaping 建一個 selector、設一次），同一個 `perf` build 只跑那一頁三次是 45.0–45.8 對 45.6–46.0 ms（約 +0.7%，在兩次之間的差距裡）；其餘是兩個 build 之間程式位置的差別。

| Suite | 之前（ms） | 之後（ms） | 變化 | 記憶體 |
| --- | --- | --- | --- | --- |
| TodoMVC-WebComponents | 21.3 | 21.1 | -1.2% | -0.2% |
| TodoMVC-Preact-Complex-DOM | 14.7 | 14.8 | +0.7% | -1.0% |
| NewsSite-Next | 66.2 | 66.9 | +1.1% | -0.2% |
| Editor-TipTap | 35.4 | 35.2 | -0.4% | +0.1% |
| Perf-Dashboard | 47.4 | 47.3 | -0.2% | +0.7% |

五個 suite 的幾何平均 1.000。

### 每個字元一格的樣式號碼佔多少（2026-12-07）

「已決定的事項」第 18 條同意的取樣：Editor-TipTap 一次（`bench.py speedometer --sample --suites Editor-TipTap`，10 輪、20 個計時的區間），在 `23124260`，每 1,000,000 個 cycle 一個樣本，共 1807 個。函式自己的樣本照 inline 進來的函式分（`perf script --inline`）。

| 在哪 | 樣本 | 佔整個 suite |
| --- | ---: | ---: |
| 準備行內內容（`InlineContent::new`） | 306 | 16.9% |
| 其中 shaping（`shape_with_line_breaks`） | 131 | 7.2% |
| 　以字為單位（`shape_words`） | 90 | 5.0% |
| 　分析（`analyze_with_char_rules`） | 24 | 1.3% |
| 　比對段落快取的鍵（`memcmp`、`Entry::matches`） | 11 | 0.6% |
| 　函式自己（做鍵的 `CacheKey::new`、`itemize` 都 inline 在這裡） | 5 | 0.3% |
| 其中收合空白（`collapse_white_space`，inline 在 `InlineContent::new`） | 92 | 5.1% |
| 其中找文字要的字型（`ServedFonts::prepare_text`） | 40 | 2.2% |
| 其中 `Collapsed::extend_run` | 13 | 0.7% |
| 其中 `InlineContent::new` 其餘自己的 | 8 | 0.4% |

每個字元一格的樣式號碼會出現的地方：`layout` 寫號碼（`push_shape_style` 1 個樣本、`Vec<u32>` 長大 1 個）、`text` 把號碼讀回成一段一段（`CacheKey::new` 和 `itemize_each`，在 `shape_with_line_breaks` 自己的 5 個裡）。全部算給它也只有 7 個樣本，0.4%；第 6 段在這個 suite 上量不出來。

同一次取樣看到的：收合空白（92）和以字為單位的 shaping（90）一樣多。92 個裡 `push_kept_ascii` 34、`Collapsed::push` 19、`kept_ascii` 13、迴圈自己 16；呼叫的來源是 `BoxTree::set_content`，49 個從 `collect_again`、42 個從 `build_block`。

### 第 6 段：交給 shaping 的樣式是範圍（2026-12-07）

「已決定的事項」第 21 條，做法在 README 的第 6 段。

- 改到的：`text` 的 `shape/mod.rs`（`StyleRange`、`ShapeInput::style_ranges`、`style_ends`、`itemize`）、`shape/cache.rs`（`CacheKey::new`）、`line.rs`；`layout` 的 `inline.rs`（`TextStyles` 裝 `StyleRange`、多一個 `ranges()`）、`text.rs`（`InlineContent::new`、`shape_svg_runs`）。
- 行為上唯一的不同：以前「樣式的號碼比文字的字元少」是另一段文字（鍵裡 run 的結尾停在號碼用完的地方），現在沒有這回事，最後一段範圍一定到文字結尾。`layout` 一直給滿，看不到差別；測試它的 `styles_for_fewer_characters_than_the_text_has_are_another_text` 換成 `a_text_s_ranges_are_all_of_it_whatever_they_say`（一段範圍等於沒有範圍、第一段從文字開頭算、開始在文字結尾之後的不算、沒有字元的範圍不算）。
- 其他測試照舊寫「每個字元在哪個樣式」，經過測試裡的 `style_ranges(text, each)` 轉成範圍；`text` 的 `cache.rs` 的 `texts_under_one_hash_are_told_apart` 少一項（只給前四個字元號碼的那一個）。
- `cargo test -p text -p layout -p paint`：`text` 52 + 121、`layout` 67 + 515、`paint` 9 + 314，全過。`test.py reftest`（整套）168 個檢查、`test.py wpt`（同樣的 14 個目錄）22099 個檢查，都是 0 個非預期。`sanity.py` 七項、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`。
- Mutation（`mutants-ranges.toml`）：第一輪 20 條抓到 17 條。漏的 3 條裡 2 條是多寫的程式，刪掉了：空的文字不算一段範圍的判斷（改成「沒有範圍就是一段從 0 開始、第一個樣式的範圍」，同一條路處理）、鍵裡「號碼相同就不比樣式」的捷徑（相鄰的範圍號碼相同只在中間夾了沒有字元的範圍時才有，比一次樣式結果相同）。第二輪 18 條抓到 17 條；漏的 1 條是 atomic inline 的佔位字元算在 block 的樣式（拿掉後跟著前面文字的樣式，沒有地方讀得到；記在 `docs/test-gaps.md` 的「等價、不用處理的 mutation」）。`mutants-prepare.toml` 的「one style: the text is shaped in the block's」跟著新的程式改寫，抓到。

量測（`891dd86b` 對 `cb943e6d`；blink-perf `layout/` 六頁各 5 次、Speedometer 五個 suite 各 9 次）：

| 頁面 | 單位 | 之前 | 之後 | 變化 |
| --- | --- | --- | --- | --- |
| `layout/ArabicLineLayout.html` | runs/s | 2414.3 | 2411.8 | -0.1% |
| `layout/hindi-line-layout.html` | runs/s | 2898.7 | 2991.6 | +3.2% |
| `layout/japanese-kokoro-insert.html` | ms | 15.4 | 15.4 | +0.0% |
| `layout/character_fallback.html` | ms | 4.7 | 4.7 | +0.0% |
| `layout/latin-ebook.html` | ms | 44.5 | 44.3 | -0.4% |
| `layout/line-layout.html` | runs/s | 1665.9 | 1690.0 | +1.4% |

六頁時間的幾何平均 0.992。

| Suite | 之前（ms） | 之後（ms） | 變化 | 記憶體 |
| --- | --- | --- | --- | --- |
| TodoMVC-WebComponents | 21.3 | 21.0 | -1.4% | -2.3% |
| TodoMVC-Preact-Complex-DOM | 14.7 | 14.8 | +0.3% | -0.2% |
| NewsSite-Next | 67.6 | 66.4 | -1.8% | +1.1% |
| Editor-TipTap | 35.2 | 35.0 | -0.6% | -0.6% |
| Perf-Dashboard | 47.1 | 47.5 | +1.0% | -0.7% |

五個 suite 的幾何平均 0.995。和預期一樣在雜訊裡：這一段是結構，不是速度。

### 收合空白：一句拿一次（2026-12-07）

「已決定的事項」第 22 條。取樣裡收合空白佔 Editor-TipTap 的 5.1%，其中記 text node 位置的表約 45%：原樣留下的文字是一個字拿一次（`push_kept_ascii`），字之間的空白再各走一次一般的 `push`，兩個都要更新那張表。

- `kept_ascii` 拿的範圍多了「兩個字之間的單一空白」：前面是留下來的非空白字元、後面也是，這個空白在收合的 `white-space` 下不和任何東西收在一起、也不在行首，在保留的 `white-space` 下本來就留著，所以每一種都是原樣一個 byte。一句（到下一個連續的空白、tab、換行、非 ASCII 字元或文字結尾為止）複製一次、表記一次。文字開頭和結尾的空白、連續的空白、其他 white space 照舊逐個字元處理。
- text node 的資料有多長（UTF-16）：原本每個 text node 第一次留下字元時 `encode_utf16().count()` 掃一遍（取樣的 0.7%），改成讀完那個 text node 時用收合一路數到的 `utf16`（`Collapsed::end_text`）。一個 text node 最後最多一個 run（被拿掉空白而變空的 run 會刪掉，之後再留下字元時重建），長度記在那一個上。
- 結果不變由既有的 debug 交叉檢查守著（每份內容也逐個字元收一次，比對文字、run、tag、位置表，長度也在位置表裡）。
- 測試（`layout` 的 `text.rs` 單元測試，67 → 69）：`words_and_the_single_spaces_between_them_are_kept_at_once`、`a_run_s_source_has_the_length_of_its_text_node_s_data`（非 ASCII、收合掉的頭尾、run 被刪掉又重建、整個 text node 都沒留下時不動前一個 run 的長度）。
- `cargo test -p text -p layout -p paint` 全過（`layout` 69 + 515）。`test.py reftest`（整套）168 個檢查、`test.py wpt`（同樣的 14 個目錄）22099 個檢查，都是 0 個非預期。`sanity.py` 七項、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`。
- Mutation（`mutants-collect.toml`，原本 10 條；`kept_ascii` 的 2 條跟著改寫、加 7 條）：17 條全部抓到。

量測（`de95b54f` 對 `891dd86b`；blink-perf `layout/` 六頁各 5 次、Speedometer 五個 suite 各 9 次）：

| 頁面 | 單位 | 之前 | 之後 | 變化 |
| --- | --- | --- | --- | --- |
| `layout/ArabicLineLayout.html` | runs/s | 2410.1 | 2421.6 | +0.5% |
| `layout/hindi-line-layout.html` | runs/s | 2978.1 | 2998.7 | +0.7% |
| `layout/japanese-kokoro-insert.html` | ms | 15.5 | 15.2 | -1.9% |
| `layout/character_fallback.html` | ms | 4.8 | 5.0 | +4.2% |
| `layout/latin-ebook.html` | ms | 44.7 | 42.2 | -5.6% |
| `layout/line-layout.html` | runs/s | 1677.1 | 1672.4 | -0.3% |

六頁時間的幾何平均 0.993；`character_fallback` 兩邊的區間（4.5–5.6 對 4.5–5.2）重疊。`latin-ebook` 42.2 ms，這一份開始時量到 Chrome 是 42.5。

| Suite | 之前（ms） | 之後（ms） | 變化 | 記憶體 |
| --- | --- | --- | --- | --- |
| TodoMVC-WebComponents | 21.1 | 21.2 | +0.5% | +0.4% |
| TodoMVC-Preact-Complex-DOM | 14.8 | 15.0 | +1.0% | -0.6% |
| NewsSite-Next | 67.6 | 67.0 | -0.9% | -0.9% |
| Editor-TipTap | 35.3 | 34.2 | -3.1% | -0.8% |
| Perf-Dashboard | 47.8 | 47.8 | -0.1% | -0.1% |

五個 suite 的幾何平均 0.995。Editor-TipTap 快 3.1%：取樣時收合空白佔 5.1%，省掉的是其中六成左右。

### 第 8 段：檔案照階段分（2026-12-07）

「已決定的事項」第 19 條。`layout` 的 `text.rs`（5594 行）和 `inline.rs`（4957 行）搬成 `inline/` 目錄，`text.rs` 留 826 行：

| 檔案 | 放什麼 | 對應 Blink 的 | 行數 |
| --- | --- | --- | --- |
| `inline/collect.rs` | 行內的項目（`InlineItem`）、收合空白、`text-transform`、bidi 控制字元 | `InlineItemsBuilder` | 1113 |
| `inline/source.rs` | 文字在 text node 的資料裡的位置（`TextSource`） | `OffsetMapping` | 591 |
| `inline/content.rs` | 準備好的行內內容（`InlineContent`）：找字型、shaping、切成 item；在一個寬度下斷行、繞過 float | `InlineNode` | 1709 |
| `inline/items.rs` | 各階段交接的型別（`PreparedItem`、`InlineBreakToken`、`TrialLine`、`LaidOutLine`、`TextStyles`） | `InlineItem`、`InlineBreakToken` | 495 |
| `inline/break_lines.rs` | 斷行（`InlineLayout`、`LineTrial`、`WrapState`、`StretchStart`） | `LineBreaker` | 1647 |
| `inline/widths.rs` | 量 min-content 和 max-content 寬度 | `InlineNode::ComputeMinMaxSizes` | 334 |
| `inline/line_box.rs` | 行高、`vertical-align`、bidi 重排、對齊 | `InlineBoxState`、`LogicalLineBuilder` | 697 |
| `inline/fragments.rs` | 文字和 inline box 的 fragment、省略號、截斷 | `FragmentItemsBuilder` | 1444 |
| `inline/tests.rs` | 原本 `inline.rs` 的單元測試（共用同一組建 layout 的函式，整包放一起） | | 1829 |
| `text.rs` | `TextContext`、一份字型描述解析出的字型和 metrics、`SpanFonts`、單行和 SVG 文字的 shaping | `Font`、`SimpleFontData` | 826 |

- 用腳本照行範圍搬（頂層的項目，和 `impl InlineContent`、`impl InlineLayout` 的每個 method），沒有手動剪貼。`impl InlineContent` 分在 `content.rs`（準備、斷行）和 `fragments.rs`（產生 fragment）；`impl InlineLayout` 分在 `break_lines.rs`、`widths.rs`（`compute_content_widths`、`content_widths_by`）和 `line_box.rs`（`materialize_line`）。原本 `text.rs` 的單元測試跟著它測的東西到各檔案。
- **搬動前後逐行比對**（去掉縮排和開頭的 `pub(super)`／`pub(crate)`，不算 `use` 和模組的說明）：舊的兩個檔案有、新的沒有的 20 行，新的有、舊的沒有的 47 行，全部屬於這幾種：
  - `rustfmt` 因為多了可見度而把一行的簽名折成幾行（`shape_single`、`run_source`、`shift_from_parent`、`content_widths_by`、`soft_wrap_opportunity_after`）或把折開的併回一行（`ahem_metrics` 和一個 `assert!`）；
  - 新的 `mod`、`impl InlineContent {`、`impl InlineLayout {`、`#[cfg(test)] mod tests {`；
  - `source.rs` 的兩個測試原本借用收合空白的測試的 `node_text(white_space, data, node)`，兩處都傳 `Normal`：改成 `source.rs` 自己的 `node_text(data, node)`（初始的樣式），不必為了測試把另一個檔案的測試函式公開。
- 可見度：142 行多了 `pub(super)`（118 行，`inline/` 裡的檔案之間，含 `tests.rs` 用到的）或 `pub(crate)`（24 行，`text.rs` 和 `inline/` 之間，含 `mod.rs` 的 5 行 re-export：`TextContext` 的欄位、`ResolvedFonts`、`OwnedFont`、`SpanFonts` 的 method）。照編譯器的錯誤一處一處開，沒有整個型別一起開的，只有 `StretchStart` 和 `StyleMetrics` 的欄位是整組（別的檔案用 struct 的寫法建它）。
- 註解改了三處：`inline/mod.rs` 的模組說明（原本 `inline.rs` 和 `text.rs` 開頭的兩段併成一段，加上每個模組是哪個階段）、`text.rs` 的模組說明、`collapse_white_space` 的說明裡指向 `inline` 模組的連結（它現在就在裡面）。`items.rs` 和 `break_lines.rs` 各加一個只給文件連結用的 `#[cfg(doc)] use`。
- crate 裡其他模組的路徑：`control.rs`、`table.rs`、`tree_builder.rs`、`fragment.rs`、`lib.rs` 從 `crate::text::` 改成 `crate::inline::`（`Edge`、`InlineItem`、`Owner`、`AtomicInlines`、`relative_offset`、`TextSource`、`TextPlaced`、`InlineContent`……）；`TextContext`、`control_font_metrics`、`measure_single_line_width`、`shape_svg_runs` 照舊在 `crate::text`。
- `cargo test -p text -p layout -p paint` 全過，數量和搬動前相同（`layout` 69 + 515、`text` 52 + 121、`paint` 9 + 314）。`test.py reftest`（整套）168 個檢查、`test.py wpt`（同樣的 14 個目錄）22099 個檢查，都是 0 個非預期。`sanity.py` 七項、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`。`scripts/bench/speedometer/speedometer_test.py`（取樣分類的測試裡的符號名字跟著改；`layout::inline` 開頭的照舊算文字）通過。
- Mutation：沒有新的行為。這一份的 spec 裡指向這兩個檔案的 mutant 改成指向新的檔案（每一條的原文在新的檔案裡剛好出現一次才改）：指向 `layout` 原始碼的 179 條裡 168 條對得上。`mutants-items.toml` 有 4 條的原文在第 6 段（`TextStyles` 改裝 `StyleRange`）和這一段（`spacing_of` 多了可見度）變了，改寫後重跑這 4 條，全部抓到。對不上的 11 條（`mutants-2.toml` 6 條、`mutants-4a.toml` 3 條、`mutants-metrics.toml` 2 條）在搬動之前就對不上：它們改的程式在之後的段落（4b、5b）重寫過，那些段落各有自己的 spec。

量測（`7650c64d` 對 `e3e8e449`；blink-perf `layout/` 六頁各 5 次、Speedometer 五個 suite 各 9 次）。純搬動，預期沒有差別；量到的都在兩邊的區間重疊的範圍裡：

| 頁面 | 單位 | 之前 | 之後 | 變化 |
| --- | --- | --- | --- | --- |
| `layout/ArabicLineLayout.html` | runs/s | 2434.8 | 2441.2 | +0.3% |
| `layout/hindi-line-layout.html` | runs/s | 3003.2 | 3008.1 | +0.2% |
| `layout/japanese-kokoro-insert.html` | ms | 15.4 | 15.2 | -1.3% |
| `layout/character_fallback.html` | ms | 4.9 | 4.8 | -1.0% |
| `layout/latin-ebook.html` | ms | 42.3 | 42.1 | -0.5% |
| `layout/line-layout.html` | runs/s | 1674.0 | 1683.0 | +0.5% |

六頁時間的幾何平均 0.994。

| Suite | 之前（ms） | 之後（ms） | 變化 | 記憶體 |
| --- | --- | --- | --- | --- |
| TodoMVC-WebComponents | 21.2 | 21.3 | +0.5% | +0.3% |
| TodoMVC-Preact-Complex-DOM | 14.9 | 14.8 | -0.7% | -1.8% |
| NewsSite-Next | 66.7 | 67.1 | +0.7% | -0.8% |
| Editor-TipTap | 34.3 | 34.0 | -0.9% | -0.5% |
| Perf-Dashboard | 47.4 | 47.7 | +0.7% | -1.1% |

五個 suite 的幾何平均 1.001。

最後一段做完時（2026-12-07，Linux x86-64）：`cargo test --workspace` 全過，`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 通過。

### 整份做完時（2026-12-07）

`word-break` 的規則不改成範圍（「已決定的事項」第 23 條），這份到這裡做完。branch rebase 到 `main`（多了 CSS 的 cascade layer 和 nesting、SharedWorker、CSS Color 4/5 三份的改動；衝突只有顏色的型別改了的三處——`paint` 畫 glyph 和選取的兩處、`layout` 一個測試——和 RFC 索引的這一列）之後：

- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`ci.py third-party` 通過。
- `cargo test --workspace`：和下面的 WPT、Speedometer 接連跑的那一次，`browser` 的 `window_open::new_window_in_shares_host_sets_initial_loader_and_carries_name_across_swap` 等事件逾時（那個 binary 跑了 32.7 秒，平常 11 秒）；單獨重跑 `cargo test -p browser --test it` 346 個全過。這個測試和文字無關，原因沒有查，其餘的 crate 全過。
- `test.py reftest`（整套）168 個檢查、0 個非預期。`test.py wpt`（原本的 14 個目錄加 `css/css-color`）34306 個檢查、1 個非預期：`css/css-display/display-contents-button.html` 預期失敗、實際通過。它的預期寫的理由是「沒有 `all` shorthand」，`main` 上已經有了（cascade layer 那一份加的），不是這份造成的；預期的檔案沒有動。

**整套 Speedometer**（`bench.py speedometer`，machopo `0e94d2e5`，Chrome for Testing 152.0.7977.82，各 10 個 iteration）：machopo 合計 774.8 ms、Chrome 670.8 ms，20 個 suite 的比值的幾何平均 1.176（開始前的基準在「開始前的基準（2026-12-06）」）。Editor-TipTap 34.2 對 44.7 ms（0.76 倍）、TodoMVC-Preact-Complex-DOM 14.5 對 11.7、NewsSite-Next 65.4 對 64.8、Perf-Dashboard 48.6 對 45.2。這個數字裡也有 rebase 進來的其他三份的改動。

**兩邊照種類取樣**（`bench.py speedometer --sample --iterations 5` 和 `--sample --browser chrome --iterations 5`，同一天；Chrome 那一側是 Fedora 的 Chromium 的比例乘上 Chrome for Testing 的時間）：

| 種類 | machopo | Chrome | 差 |
| --- | ---: | ---: | ---: |
| JS | 310.5 | 245.0 | +65.5 |
| DOM | 105.8 | 72.4 | +33.4 |
| bindings | 23.9 | 6.3 | +17.6 |
| box layout | 74.7 | 58.1 | +16.6 |
| paint | 55.3 | 39.3 | +16.0 |
| GC | 29.9 | 15.4 | +14.5 |
| HTML parse | 16.6 | 15.9 | +0.7 |
| 文字 | 45.4 | 45.2 | +0.2 |
| style | 56.4 | 56.8 | −0.4 |
| V8 API | 15.4 | 18.6 | −3.2 |

文字的 45.4 對 45.2 ms 照 suite 分：

| Suite | machopo | Chrome | 差 |
| --- | ---: | ---: | ---: |
| Perf-Dashboard | 7.1 | 3.2 | +3.9 |
| Charts-chartjs | 4.2 | 1.8 | +2.3 |
| TodoMVC-Vue | 1.3 | 0.7 | +0.6 |
| TodoMVC-WebComponents | 0.9 | 0.5 | +0.4 |
| NewsSite-Next | 4.9 | 4.5 | +0.3 |
| NewsSite-Nuxt | 3.9 | 3.6 | +0.2 |
| TodoMVC-jQuery | 0.7 | 1.6 | −0.9 |
| Editor-TipTap | 12.2 | 19.2 | −6.9 |
| 其他 12 個 | 各 0.6 到 1.5 | 各 0.6 到 1.3 | 各 ±0.4 以內 |

Editor-TipTap 以外的 19 個 suite 合計 33.2 對 26.0 ms（+6.7）。這份開始時文字是 63 對 45 ms（+18）。machopo 文字最多的函式（自己的時間）：`InlineContent::new` 3.7、`shape_with_line_breaks` 3.4、`Clusters::plain_stretch` 3.1、`fragments_sharing` 2.9、`compute_content_widths` 2.5、`FontRef::table_data` 2.5、`InlineContent::break_lines` 2.0、`try_line` 1.8。`docs/performance-gaps.md` 照這次的結果改寫了「整體」「各類」「每個 suite」和文字的部分。

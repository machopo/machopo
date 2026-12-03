# RFC 0152 的細節：自寫文字引擎與 CSS inline layout，移除 parley 依賴

這份是 `README.md` 的補充，記錄 2026-12-03 盤點三個第三方 fork、`patches/parley/` 構成、workspace 使用點，以及 4 項頂層決策的完整比較表。結論與決定以 `README.md` 為準。

## 2026-12-03 Fork 規模盤點

依 `third_party.toml` 與 `patches/` 匯出檔統計（僅計程式碼變更，測試與文件另列）：

| Fork | `third_party.toml` 起點 | 功能 Patch 數 | 程式碼行數 | 測試／文件行數 | 結論 |
| --- | --- | ---: | ---: | ---: | --- |
| `parley` | `upstream_rev = 1b67b753`（2026-11-08） | 12 | +4,476 | +3,453 | 佔三個 fork 總程式碼改動量的 99%，由本 RFC 徹底移除 |
| `taffy` | `upstream_rev = 4aca4f49`（2026-11-06） | 1 | +47 / -6 | +177 | 僅 column flexbox intrinsic width 捷徑，維持輕量 fork |
| `vello` | `upstream_rev = 112736df`（2026-11-10） | 0 | 0 | +59 | 零程式碼改動（僅 `README.machopo.md`），維持現狀 |

### `patches/parley/` 逐檔拆解

| Patch | 程式碼行數 | 測試／文件行數 | 歸屬層 | 移除 `parley` 後去向 |
| --- | ---: | ---: | --- | --- |
| `0001-Edges-of-non-atomic-inline-boxes.patch` | +209 | +360 | CSS inline layout | `crates/layout` `InlineItem::OpenTag` / `CloseTag` |
| `0002-Make-the-line-after-a-final-break-only-where-asked.patch` | +30 | +96 | CSS inline layout | `crates/layout` `LineBreaker` 原生行為 |
| `0003-fontique-leave-out-fonts-without-an-em.patch` | +7 | +66 | `fontique` | 新 `text` crate `FontSelector` 與註冊過濾 |
| `0004-Take-the-first-font-when-it-covers-a-cluster.patch` | +82 | 0 | Font selection | 新 `text` crate `FontSelector` |
| `0005-Lay-out-tabs-at-tab-stops.patch` | +125 | +218 | CSS inline layout | `crates/layout` `LineBreaker` 原生支援 |
| `0006-Break-lines-after-soft-hyphens-with-a-hyphen.patch` | +198 | +355 | CSS inline layout | `crates/layout` `LineBreaker` 原生支援 |
| `0007-Share-a-layout-s-shaped-text.patch` | +214 | +272 | Shaping 資料結構 | 新 `text` crate `Arc<ShapedText>` / `GlyphSpan` |
| `0008-Keep-shapings-of-layouts-alike-and-of-words.patch` | +2,748 | +1,570 | Shaping 快取＋`fontique` | 搬入新 `text` crate；`source_cache` 弱快取改由 `text` 自管 |
| `0009-Look-line-breaks-up-in-a-table.patch` | +744 | +139 | 文字分析（UAX #14） | 搬入新 `text` crate `line_table` |
| `0010-Take-font-families-as-ids-already-looked-up.patch` | +8 | +165 | Font selection API | 新 `text` crate 直接收 `FamilyId` |
| `0011-Set-a-property-of-a-tree-builder-s-root-style.patch` | +27 | +176 | Builder API | 移除 `TreeBuilder` 後不再需要 |
| `0012-Index-styles-with-u32.patch` | +90 | +140 | Builder / Layout 索引 | 新模型原生採 `u32` 樣式索引 |
| `0013-Add-README.machopo.md.patch` | 0 | +86 | 文件 | 隨 fork 刪除 |

合計：Shaping 快取與文字分析層（`0004`、`0007`、`0008`、`0009`）佔 +3,788 行（84.6%）；CSS inline 語意層（`0001`、`0002`、`0005`、`0006`、`0010`、`0011`、`0012`）佔 +687 行（15.3%）；`fontique` 層不足 1%。

## Workspace 使用處盤點（2026-12-03）

- **網頁端（`crates/layout`、`crates/browser`）**：
  - `crates/layout/src/text.rs`（4,053 行）：`TextContext`、`SystemFonts`、`shape_line`、CSS inline formatting context 與斷行。
  - `crates/layout/src/canvas_text.rs`（364 行）：Canvas 2D 單行文字排版與字型度量。
  - `crates/layout/src/svg_text.rs`（616 行）：透過 `shape_line` 排單行文字再按字元擺放。
  - 原 layout `font_families.rs`（438 行，已移至 `crates/text/src/font_families.rs`）：`FontFallbackMap` 與 Chrome 別名／metric-compatible 對應表。
  - `crates/layout/src/font_features.rs`（356 行）：CSS OpenType features / variations 轉換。
  - 原 layout `font_service.rs`（515 行，已移至 `crates/text/src/font_service.rs`）與 `crates/browser/src/font_data_service.rs`（216 行）：跨行程系統字型服務。
- **瀏覽器 UI 端（`crates/ui`、`crates/shell`）**：
  - `crates/ui/src/text.rs`（154 行）：`TextContexts`、單行 `label`、`paint_glyphs`。
  - `crates/shell/src/tab_strip.rs`、`crates/shell/src/sidebar.rs`、`crates/shell/src/sad_tab.rs`：呼叫 `ui::text` 畫單行標題／說明。
  - `crates/shell/src/popup_menu.rs`、`crates/shell/src/popup_bubble.rs`：單行粗體／RTL 標籤。
  - `crates/shell/src/omnibox.rs`（847 行）：唯一使用 `parley::PlainEditor` 的地方（單行 URL 編輯、選取、滑鼠點擊拖曳、IME preedit 與 `ime_cursor_area`）。

## 頂層設計選項比較

### 決策 1：Crate 切分

| 選項 | 做法 | 優點 | 缺點 |
| --- | --- | --- | --- |
| **A（已選）** | 新增底層共用 `text` crate，CSS inline layout 留 `crates/layout`，單行 UI 編輯器放 `crates/ui` | 維持 `ui` 獨立邊界（`sanity.py deps`）、全專案單一文字引擎、`text` 可獨立快速測試、renderer 不含 UI 編輯邏輯 | 多 1 個 crate；需定義 `text` 與 `layout` 間的輕量樣式介面 |
| **B** | 全寫進 `crates/layout`，`ui`/`shell` 依賴 `layout` 或自寫第二份 shaper | 不增 crate | 打破 `ui` 隔離或造成兩份重複 shaper |
| **C** | 把通用多行斷行器也做進 `text` crate | `ui` 若需多行換行可直接用 | 重蹈 `parley` 抽象滲漏與轉換稅覆轍，拖累 CSS `LineBreaker` 設計 |

### 決策 2：`fontique` 來源與原有 2 處改動

| 選項 | 做法 | 優點 | 缺點 |
| --- | --- | --- | --- |
| **A（已選）** | crates.io 零修改上游 `fontique`（0.13，對齊 `read-fonts` 0.46）；`em=0` 過濾與 blob 快取收進 `text` | 徹底零 fork、零重複依賴、快取生命週期完全自控 | 無 `head` 字型仍存在 `Collection` 索引中直到查詢時跳過（實務影響可忽略） |
| **B** | 保留僅含 `0003`（7 行）的迷你 `fontique` fork | 掃描期即濾掉 `em=0` | 為 7 行養整套 fork／patch／rebase 流程，成本過高 |
| **C** | 拿掉 `fontique`，三平台自寫 CoreText／DirectWrite／fontconfig | 完全自訂系統枚舉與監聽 | 工程量過大且三平台字型 API 坑多 |

### 決策 3：文字分析底層演算法選型

| 選項 | 做法 | 優點 | 缺點 |
| --- | --- | --- | --- |
| **A（已選）** | Bidi 用 `unicode-bidi`（關 `hardcoded-data`，接 `icu_properties` 當 `BidiDataSource`）；Script（UAX #24）與 Emoji（UTS #51）建在現有 `icu_properties 2.3` 自寫；斷行沿用 `icu_segmenter`＋快速查表 | 只加 1 個零傳遞依賴的成熟 crate、零重複 Unicode 表、Unicode 版本全域一致、Script／Emoji 精簡可控 | 需維護 ~270 行 Script／Emoji 掃描器與 ~25 行 `BidiDataSource` 轉接 |
| **B** | 連 UAX #9 Bidi 也全自寫 | 零新依賴 | UAX #9 實作複雜且驗證成本極高 |
| **C** | 額外引入獨立資料表 crate 或 `parley_emoji` / `parley_data` | 少寫 ~270 行掃描器 | 無法徹底解耦 `parley` 生態且造成多份 Unicode 資料表並存 |

### 決策 4：遷移策略與行為邊界

| 選項 | 做法 | 優點 | 缺點 |
| --- | --- | --- | --- |
| **A（已選）** | 結構一次對齊 Blink、目標鎖定等價替換、自然變好逐項收編，分 4 段落地 | 風險可控、每段可獨立合入 `main`、不為模仿 parley quirk 寫假 workaround | 第 1–3 段過渡期短暫並存 `parley` 與 `text` |
| **B** | 100% 刻意複製 parley 舊 quirk | 測試預期幾乎不變 | 在新引擎裡故意寫入錯誤限制，事後還得拆掉 |
| **C** | 順便一次修完 `docs/limitations.md` 所有 inline 限制 | 一次補齊多項 CSS 能力 | 膨脹成 XL 巨石，難以區分引擎 bug 與刻意行為變更 |

## 參考資料

- Chromium Blink：`//third_party/blink/renderer/platform/fonts/shaping/`（`harfbuzz_shaper.cc`、`shape_result.cc`、`shape_result_view.cc`、`font_fallback_list.cc`、`script_run_iterator.cc`、`symbols_iterator.cc`）與 `//third_party/blink/renderer/core/layout/inline/`（`inline_items_builder.cc`、`line_breaker.cc`、`inline_layout_algorithm.cc`、`inline_break_token.h`）。
- Chromium UI：`//ui/gfx/render_text.cc`、`//ui/views/controls/textfield/textfield.cc`。
- Unicode 規範：UAX #9（Bidirectional Algorithm）、UAX #14（Line Breaking）、UAX #24（Script Property）、UAX #29（Text Segmentation）、UTS #51（Unicode Emoji）。
- 上游 crate：`fontique` 0.13、`harfrust` 0.15、`skrifa` 0.49、`read-fonts` 0.46、`icu_properties` / `icu_segmenter` / `icu_normalizer` 2.3、`unicode-bidi`。

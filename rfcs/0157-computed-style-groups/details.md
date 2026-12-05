# RFC 0157 的細節：ComputedStyle 全分組、MPC partial hit 與殘餘熱點優化

這份是 `README.md` 的補充，放 2026-12-04 唯讀程式碼稽核的精確數據（`ComputedStyle` 欄位與呼叫點統計、partial hit 相依條件完整證明、SVG presentation hints 8 項根因、高頻小 `UpdateStyle` 觸發鏈、兩份 RFC 切分理由與四大瀏覽器對照）。結論與決定以 `README.md` 為準。

## 兩份 RFC 切分理由與多執行緒路線對照

在決定本份（RFC 0157）與下一份平行 Style 引擎 RFC 的邊界前，2026-12-04 先行完成了 `crates/dom`、`crates/style` 與 `crates/style_resolver` 的多執行緒可行性稽核，結論摘要如下（供下一份 RFC 直接承接）：

1. **為何將「資料模型重構（本份）」與「多執行緒執行模型（下一份）」分為兩份 RFC**：
   - 本份主要改動 `computed_style`、`style_resolver`、`layout`、`paint`，下一份主要改動 `dom`、`style`、`style_resolver`；兩者正交，分開易於歸因與階段 merge。
   - 本份先將 `ComputedStyle` 從 592 B 壓至 152 B 並定型雙表 partial-hit 結構，可讓下一份的 `FlatTree` 與並發 MPC 一次到位、避免返工。
   - 不在本份大舉擴充舊 `StyleElement(NodeRef<'gc>)` 上的 `EasySelector`（目前 `selectors::matches_selector` 仍佔 `9.99 ms`），留待下一份直接在連續純值的 `FlatTree` 上實作完整 bytecode matcher，避免寫兩套。
2. **純 safe Rust 多執行緒路線篩選結果**（留作下一份 RFC 起點）：
   - `dom::Node`（56 B + 8 B header = 64 B GC slot）無剩餘空間，但 `ElementData`（160 B / 176 B slot）內含 4 B 免費 padding + 8 B slot 餘裕；
   - 原版 Ladybird Eager Write-Through 會撞擊 ~30+ DOM 寫入點並拖慢 Speedometer 的 `createElement`/`setAttribute`/`innerHTML`；改 `elise` 凍結直讀（Stylo 路線）則撞上 `Cell`、`DomString(Rc<str>)`、lazy-on-read 與跨執行緒 `unsafe` soundness；僅平行 cascade 上限僅 ~4–5 ms；
   - 因此下一份 RFC 鎖定**先做按需大批次純值 `FlatTree` + `rayon`（避開持久雙樹與回收複雜度），再視實測升級為 Lazy-Sync 持久 SoA + 規則級增量 `Reasons`** 的漸進階梯。

## `ComputedStyle` 精確大小、欄位拆解與呼叫點統計

稽核基準：`main` `180c721d`（`crates/computed_style/src/lib.rs:2919-3054`）。

### 1. 現況大小估算（64-bit `repr(Rust)`）

- **`ComputedStyle` 本體**：73 個頂層欄位（68 內聯 + 5 個現有 `Arc` 群組指標），估計 **584 B**（對齊 8 B；若 `Display` 未經 nested-enum niche 壓縮為 1 B 則為 592 B）：
  - 內聯繼承欄位（14 個）：~56 B（含 `StyleVariables` 24 B）
  - 內聯非繼承欄位（54 個）：~488 B（最大頭：`margin`/`padding`/`inset` 144 B、`transitions` 80 B、`width`/`height`/`min-*`/`max-*`/`flex_basis`/`row_gap`/`column_gap`/`vertical_align` 120 B、`border_*` 40 B、`box_shadow`/`transform` 32 B）
  - 5 個現有 `Arc<T>` 群組指標：40 B
- **現有 5 個 `Arc` 群組估算大小**：
  - `FontDescription`（23 欄位）：**136 B**
  - `RareInherited`（24 欄位）：**176 B**
  - `SvgStyle`（23 欄位，混裝 13 繼承 + 10 非繼承）：**216 B**（拆開後 `SvgInherited` **112 B**、`SvgNonInherited` **112 B**）
  - `Backgrounds`（8 × `Arc<[_]>`）：**128 B**
  - `RareNonInherited`（41 欄位）：**904 B**（內含 `Animations` 176 B、`BorderImage` 152 B、`grid_*` ~224 B、`border_radius` 96 B）

### 2. 兩項即時浪費根因

1. **`ComputedStyle::PartialEq` 無 `Arc::ptr_eq` 短路**：
   - 現行 `#[derive(PartialEq)]` 呼叫 `Arc::eq`；因 5 個 `Arc` 群組與 `Transitions`/`BoxShadow`/`TransformOperation` 皆含 `f32`（非 `Eq`），標準庫不會啟用 `Arc::ptr_eq` specialization。
   - 每次 `*old == *style`（`crates/style/src/lib.rs`、`crates/layout/src/lib.rs`）即使雙方共用同一個 `INITIAL` 群組或父群組，仍深度逐欄比對 ~1,560 B。
   - Soundness 檢查：`clamp_css_length`、`css::calc::{censor, clamp_angle}`、`FontSize::compute` 皆已將進入 `ComputedStyle` 的 `NaN` 歸零，且 `same_inherited` 本來就對 `font`/`rare_inherited`/`svg` 使用 `Arc::ptr_eq`，手寫 `PartialEq` 先做 `Arc::ptr_eq` 安全無虞。
2. **`SvgStyle::inherit` 每次 `cascade_start` 白做 heap 配置**：
   - `ComputedStyle::inherit` 對每個元素呼叫 `SvgStyle::inherit(&parent.svg)`，其展開 `..Self::initial()` 內的 `stroke_dasharray: Arc::new([])` 每次都在 heap 配置 16 B `ArcInner` 又立刻 drop（隨即被 `parent.stroke_dasharray.clone()` 覆蓋），再在 stack 建構 216 B `SvgStyle` 並逐欄比對 `svg == *parent.svg`。
   - 拆分為 `SvgInherited` + `SvgNonInherited` 後，繼承退化為單純 `parent.svg.clone()` 與 `INITIAL.svg_non_inherited.clone()`。

### 3. 全工作區非測試 `src/` 呼叫點精確統計（總計 1,469 處）

排除同名非 `ComputedStyle` 接收者後，各 crate 非測試 `src/` 呼叫點數：`css` **611**、`layout` **556**、`computed_style` **101**、`paint` **84**、`style_resolver` **68**、`style` **28**、`dom_api` **12**、`renderer` **5**、`animation` **4**（`dom`/`dom_js`/`text`/`canvas` 為 0）。

依提議分組拆解：

| 群組 | 欄位數 | 佔用 bytes | 非測試呼叫點 | 2A-a 處置 |
| --- | ---: | ---: | ---: | --- |
| 非繼承核心（`display`/`position`/`float`/`clear`/`overflow_*`/flags 等） | 14 | ~28 B | 246（`display` 佔 118） | 保留頂層（零解參照；`z_index`/`effective_z_index` 併入 `BoxData`） |
| 繼承核心純量（`color`/`line_height`/`text_*`/`visibility`/`pointer_events`/wheel） | 9 | ~20 B | 97 | 保留頂層（零解參照） |
| 繼承 `variables` | 1 | 24 B | 4 | 保留頂層，實作壓縮為 8 B `Option<Arc<VariablesInner>>` |
| 繼承表格／清單（`list_style_position`/`border_collapse`/`caption_side`/`empty_cells`） | 4 | 4 B | 25 | 併入 `RareInherited` |
| `SurroundData`（`margin`/`padding`/`inset`） | 3 | 144 B | 90 | 外移 `Arc`（−136 B） |
| `BoxData`（`box_sizing`/`width`/`height`/`min-*`/`max-*`/`vertical_align`/`z_index`/`effective_z_index`） | 10 | 104 B | 123 | 外移 `Arc`（−96 B） |
| `Transitions`（5 × `Arc<[_]>`） | 1 | 80 B | 22 | 外移 `Arc`（−72 B，省 5 次 refcount） |
| `FlexData`（`flex_*`/`order`/`justify_*`/`align_*`/`*_gap`） | 14 | 56 B | 83 | 外移 `Arc`（−48 B） |
| `BorderData`（`border_width`/`style`/`color`） | 3 | 40 B | 62 | 外移 `Arc`（−32 B，雙單例零配置） |
| `Outline`（`outline_*`） | 4 | 14 B | 29 | 併入 `RareNonInherited`（−14 B） |
| `EffectsData`（`box_shadow`/`transform`/`transform_origin`/`transform_box`） | 4 | 64 B | 21 | 獨立外移 `Arc`（省 2 次 refcount 並保護動畫） |
| Paint 常用純量（`background_color`/`opacity`/`text_decoration_line`） | 3 | 13 B | 35 | 保留頂層（零解參照） |
| 現有 5 個 `Arc` 群組（`font`/`rare_inherited`/`svg`/`rare`/`backgrounds`） | 5 | 40 B | 632 | 沿用（僅拆分 `svg` 非繼承 10 欄位） |

合計 2A-a 僅需改動 **~430 處**（若把繼承表格／清單 25 處計入則 ~455 處），即可把本體由 **584–592 B → 152 B（−74.3%）**，且同步讓 `layout::StyleDifference::between` 擺脫 592 B 整份 clone 與 904 B `RareNonInherited` 臨時配置。

#### 第 2 段完成後實測大小（64-bit `repr(Rust)`）

- **`ComputedStyle`**：**152 B**（原 592 B，縮小 74.3%；`StyleVariables` 由 24 B 縮為 **8 B**）
- **繼承 `Arc` 群組（3）**：`FontDescription` **136 B**、`RareInherited` **184 B**（納入 4 個表格／清單欄位）、`SvgInherited` **112 B**
- **非繼承 `Arc` 群組（9）**：`BoxData` **104 B**、`SurroundData` **144 B**、`BorderData` **40 B**（雙單例零配置）、`FlexData` **56 B**、`EffectsData` **64 B**（獨立於 `RareNonInherited` 保護動畫）、`Transitions` **80 B**、`Backgrounds` **128 B**、`SvgNonInherited` **112 B**、`RareNonInherited` **888 B**（移出 `transform_origin`/`transform_box`、納入 `outline_*`）

## Partial Hit 相依條件完整證明

逐檔檢查 `crates/style_resolver/src/cascade.rs`、`crates/style_resolver/src/theme.rs` 與 `crates/css/src/`（`properties.rs`、`values.rs`、`calc.rs`、`font.rs`、`shadow.rs`、`filter.rs`、`background.rs`、`border_image.rs`、`masking.rs`、`svg.rs`、`effects.rs`、`grid.rs`、`text_decor.rs`），確認非繼承屬性（含 `adjust` 與 `theme::adjust_style`）對繼承值／父狀態的所有相依點如下：

1. **相對長度單位**：`crates/css/src/values.rs` 確認目前僅實作 `Em`、`Rem`、`Viewport` 三種相對單位（尚無 `ex`/`ch`/`lh`/`rlh`/`cap`/`ic`）。`Rem` 已在鍵值（`root_font_size`）、`Viewport` 已由 `sync_environment` 管理；`Em` 由 `ComputeContext::em_used`（`Option<&Cell<bool>>`）追蹤並記為 `CacheEntry::has_non_inherited_em()`，當計算後 `style.font.size == entry.style.font.size` 時即使含 `em` 仍可合法複製。
2. **表單主題調整（`theme::adjust_style`）**：僅 `EffectiveAppearance::SearchFieldCancelButton` 讀 `style.font.size` 設定非繼承 `width`/`height`；同受 `style.font.size == entry.style.font.size` 保護（`adjust_menu_list_inner` 已於 `MatchedPropertiesCache::takes` 排除）。
3. **Flow-relative（邏輯）屬性**：全部 34 個 flow-relative longhand 均為非繼承屬性，映射方向取決於繼承來的 `writing_direction()`（目前僅 `rare_inherited.direction`）；`cascade_as` 已回傳 `flow_relative: bool`。條件：`!entry.has_flow_relative || style.writing_direction() == entry.style.writing_direction()`。
4. **`var()` 自訂屬性代換（`Value::Unparsed`）**：相依於繼承來的 `parent.variables`。`CssPropertyValueSet::flags` 原僅使用 bits 0–4，尚餘 **3 個免費 bits**，實作時用於預計算 `FLAG_NON_INHERITED_VAR`（僅標記非繼承宣告的 `var()`，讓僅繼承屬性用 `var()` 者仍可跨主題 partial hit）、`FLAG_NORMAL_INHERITED`、`FLAG_IMPORTANT_INHERITED`。條件：`!entry.has_non_inherited_var() || parent.variables == entry.parent.variables`。
5. **`PseudoId::Marker`**：`adjust` 依繼承屬性 `parent.rare_inherited.list_style_position` 改寫非繼承屬性 `display`。條件：`position.pseudo != Some(PseudoId::Marker) || parent.rare_inherited.list_style_position == entry.parent.rare_inherited.list_style_position`。
6. **`explicit_inheritance`**：已在 `add_hashed` 排除不入快取。
7. **`currentcolor`**：經逐一核對，所有非繼承顏色欄位皆保留 `StyleColor::CurrentColor` 延後至 paint/layout 解析；唯一在 cascade 解析 `currentcolor` 處是寫入繼承欄位 `rare_inherited.applied_text_decorations`（可在 partial hit 的繼承補算階段正常重算，不影響非繼承群組複製）。

## SVG Presentation Hints 8 項耗時根因（`5.04 ms/iter`）

稽核 `crates/style/src/hints.rs`、`crates/style/src/lib.rs`、`crates/style_resolver/src/hints.rs`、`crates/css/src/properties.rs`、`crates/css/src/property_set.rs`、`crates/css/src/svg.rs`、`crates/computed_style/src/path_data.rs`：

1. **`ElementStyle::presentation` 只寫不讀**：`style/src/lib.rs` 寫入 `Option<(Arc<CssPropertyValueSet>, u64)>` 卻從未在 `restyle()` 讀取，既有 SVG 元素每次重算均全重跑。
2. **無整元素 `Arc<CssPropertyValueSet>` 快取**：每次新建 SVG 元素做 3 次 heap 配置（`Vec<Declaration>` → `Vec<PropertyValue>` → `Arc<CssPropertyValueSet>`），且因每次為新 `Arc`，`MatchedPropertiesCache` 內的 `Arc::ptr_eq` 恆失敗、被迫深比對全部 `PropertyValue`。
3. **`Value`（136 B）／`Declaration`（144 B）／`PropertyValue`（152 B）過大**：`Value::BorderImageWidth([SpecifiedBorderImageWidth; 4])` 未裝箱佔 128 B，加上未壓縮的 `LengthUnit`（24 B）、`SpecifiedColor`（24 B）與 `CssUrlData`（48 B），連帶撐爆整個 `enum Value`。
4. **無單位 SVG 數值必敗兩次解析**：`<rect width="12.5" height="80">` 先開 `cssparser` 失敗，再做 `format!("{word}px")` → `Vec<String>` → `.join(" ")` 三次 heap 配置，再重開第二次 `cssparser`。
5. **唯一座標洗爆 `PresentationAttributeCache`**：圖表每個 bar/tick 的唯一 `x`/`y`/`width`/`height`/`cx`/`cy`/`r`/`transform` 撐滿 4,096 筆即整表 `clear()`，把高命中的 `fill="none"`、`stroke="currentColor"` 一併清掉。
6. **雙層 `FxHashMap` 與字串查表**：每屬性先取 `&str` 進 `svg_hint` 字串比對，再查兩層 `FxHashMap<NameId, FxHashMap<Box<str>, Box<[Declaration]>>>`，未善用已 intern 的 `DomString::addr()`。
7. **`<path d>` 雙重配置與浪費雜湊**：`parse_d_attribute` 建完第一個 `Arc<[PathSegment]>` 後，`properties::apply` 又無條件呼叫 `absolute_path` 建第二份 `Arc`；且 `svg_declarations` 對長達數 KB 的 `d` 全文跑 `FxHasher` 算無意義 `digest`。
8. **`Walk::cascade` 無謂排序**：凡 `presentation.is_some()` 必複製 `matched[0]` 再 `sort_by_key`，明明 hints 優先級固定位於 UA normal 與 Author normal 之間。

#### 第 4 段完成後 CSS 宣告型別實測大小（64-bit `repr(Rust)`）

- **`LengthUnit`**：24 B → **1 B**（16 種 viewport 單位由 `&'static str` 改為 `ViewportUnit` 1-byte enum）；**`Length`**／**`LengthPercentage`**：32–40 B → **16 B**
- **`CssUrlData`**：48 B → **8 B**（`Arc<CssUrlDataInner>`）；**`SpecifiedColor`**：24 B → **5 B**（`NamedColor` 1-byte `Copy`，全 150 個具名色零 heap 配置）；**`SpecifiedPaint`**：64 B → **16 B**；**`Shorthand`**：16 B → **2 B**
- **`Value`**：~136 B → **24 B**（−82.4%）；**`Declaration`**：~144 B → **32 B**（−77.8%）；**`PropertyValue`**：~152 B → **40 B**（−73.7%）

## 高頻小 `UpdateStyle` 觸發與走樹成本分析

對照 RFC 0154 實測（NewsSite-Next 624 次含 471 noop、小呼叫 6.72 ms vs Chrome 2.11 ms；NewsSite-Nuxt 635 次含 481 noop、小呼叫 6.67 ms vs Chrome 2.81 ms；Perf-Dashboard 2,942 次含 2,810 noop、小呼叫 3.75 ms vs Chrome 0.84 ms）：

1. **`Walk::element` 缺少 clean 兄弟 O(1) 早退**：走訪 `CHILD_NEEDS_STYLE_RECALC` 路徑找單一 dirty 節點時，對沿途全部乾淨兄弟皆進 `invalidate`、呼叫 `computed_style().cloned()` 做 `Arc` 原子加減再 drop、檢查動畫／移除旗標與 `clear_style_flags`（直接貢獻 `Walk::children` 4.2 ms）。
2. **廢棄旗標 `StyleFlags::CHILDREN_ATTRIBUTES_CHANGED`**：`crates/dom/src/style.rs` 在 `note_for_style` 寫入父節點，但全 `crates/style` 無任何讀取處，反而讓父節點失去 `CLEAN` 狀態。
3. **文字 `data_changed` 誤設 `CHILDREN_CHANGED`**：使含 `:nth-child`（`HAS_SLOW_SELECTOR`）的父元素於文字內容變更時重算全部子元素。
4. **`Frame::update_style_and_layout` 每次從最頂層整棵 frame tree 全面 flush**：子 iframe 每次 `clientWidth`/`getBoundingClientRect`/`scrollTop` 都連頂層 runner document 與全部子 frame 一併跑 `update_style` 和缺少 `LayoutTreeFlags::CLEAN` 早退的 `BoxTree::update`。
5. **為何撤回 `dom_api` 免 flush 提議**：核對非 noop 次數（NewsSite-Next 153 vs Chrome 146.6、NewsSite-Nuxt 154 vs Chrome 151.4、Perf-Dashboard 132 vs Chrome 110.0）後確認 Chrome 在 `documentElement.clientWidth` 與 `Element.scrollTop = 0` 上同樣強制 flush（網頁與 CSS Transitions WPT 仰賴此 flush 語意，且 `scroll_element` 須依最新樣式判斷 `is_scrolling_element` 與捲動容器），故保留 `dom_api` flush 語意，僅收斂跨 frame 單鏈更新與 `BoxTree::update` `CLEAN` 早退。
6. **每次非 noop 前導重走**：`hints::text_link_colors` 每次非 noop `recalc_style` 都走 `document → html → body` 讀 `link`/`alink`，可加單調旗標或快取。

## 與四大瀏覽器的對照

| 項目 | Chrome / Blink | Firefox / Stylo | Safari / WebKit | Ladybird | RFC 0157 設計 |
| --- | --- | --- | --- | --- | --- |
| **`ComputedStyle` 分組** | 核心內聯＋`DataRef` 分組（`Box`/`Surround`/`Flex`/`Visual`/`Rare`/`SVG`） | ~25 組 `Arc` style struct（全外移，含獨立 `InheritedSVG`/`SVG`） | 核心內聯＋`DataRef` 分組（`Box`/`Surround`/`Flex`/`Rare`/`SVG`） | CoW `StyleGroups`（全外移） | **2A-a**：核心內聯＋分組 `Arc`（本體 592 → 152 B）＋`SvgInherited`/`SvgNonInherited` 分離 |
| **樣式比對短路** | `DataRef::operator==` 先比指標 | `Arc::ptr_eq` 短路 | `DataRef::operator==` 先比指標 | 群組指標短路 | **1A-a**：手寫 `ComputedStyle::PartialEq` 先跑 `Arc::ptr_eq` |
| **快取 partial hit / 群組去重** | `MatchedPropertiesCache` 單表 full + partial hit（key 不含 parent） | Rule Tree 分離繼承與 reset | `MatchedDeclarationsCache` 支援 non-inherited partial hit | 兩階段 MDC＋跨元素 **`GroupCache`** | **3A-b + 3B-b**：主表 `1024 × 4` full hit ＋副表 `1024 × 2` partial hit（前綴複用雜湊、共用 `Arc<CacheEntry>`）；暫不做 `GroupCache` |
| **SVG Presentation Hints** | 整元素 `PresentationAttributeCache`＋元素快取＋快速解析 | 內建快速解析 | 整元素 `PresentationAttributeCache`＋快速解析 | 靜態／預解析值免大宣告中介 | **4A-a**：`Value` 瘦身、無單位數值快路徑、整元素／元素快取與 `<path d>` 單趟絕對化 |
| **高頻小重算與走樹** | 跳過 clean 節點、單鏈 `UpdateStyleAndLayoutTreeForNode`、clean 即早退 | 走訪直接跳過無 dirty bits 節點、單鏈 `FlushPendingNotifications` | 單鏈 layout 更新＋跳過 clean 節點 | 僅同步髒路徑、跳過 clean 子樹 | **1B-1a + 1B-2a**：`Walk::element` clean 早退、刪廢棄旗標、文字 `:empty` 分離、`text_link_colors` 單調旗標、單鏈 flush 與 `BoxTree::update` `CLEAN` 早退 |

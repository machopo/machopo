# 和 Chrome 的效能差在哪

machopo 和 Chrome 的時間差在哪一種工作、哪幾個函式，以及可以開 RFC 的方向。這份是最近一次分析的快照（2026-12-05，Linux，兩邊同一天照同樣的方法取樣；文字那一個方向在 2026-12-06 重量過，數字寫在那一項裡，「各類」的表還是 12-05 的；blink_perf 的頁和從 trace 拆的 GC 沒有重量，還是 2026-11-10 到 11-15 的，那兩節各自寫明）：重新量的時候整份照新的結果改寫、換日期；某個方向做完之後，重量那一部分、改寫那一節。怎麼量在 `benchmarks.md`；每次量到的原始數字記在量的那份 RFC 的 `progress.md`。

## 量法

- **環境**：Fedora 45（Linux 7.3），AMD Ryzen AI 9 HX 370（筆電，接電源），兩個瀏覽器綁在快的核心（0–3、12–15）；machopo 的 `perf` profile（ThinLTO，沒有 PGO），Chrome for Testing 152.0.7977.82（ThinLTO 加 PGO，headless）。
- **整體的比值**：`bench.py speedometer`，每個 suite 一個新的瀏覽器、10 個 iteration，每個 suite 總時間的中位數。
- **時間花在哪**：兩邊都用 `perf record` 取樣（`cycles:u`，每 100 萬個 cycle 一個樣本，frame pointer），20 個 suite 各 5 個 iteration，只留 runner 計時的區間裡 renderer main thread 的樣本。每個樣本照 stack 上最內層說得出種類的 frame 分：JS（V8 的 JIT 程式和 builtin）、DOM、style、文字、box layout、paint、GC、bindings、V8 API（machopo 或 Blink 呼叫的 V8 的 C++）、HTML parse、canvas；`memcpy` 和標準函式庫的容器算給呼叫它的，取樣本身的成本（V8 的 perf map、GC 的紀錄、trace）不算。每個 suite 各類佔樣本的比例，乘上它沒有取樣時計時的中位數，換成 ms。
- **Chrome 那一側是估計**：Chrome for Testing 的 Linux 版沒有符號，取樣的是 Fedora 的 Chromium 158（有 debuginfo）。它比 Chrome for Testing 152 慢（每個 suite 1.10 到 1.45 倍，幾何平均 1.21，應該是沒有 Google 的 PGO），所以用它各類的比例乘上 152 的時間（`bench.py speedometer --sample --browser chrome`，「怎麼重做」）；2026-10-24 在 Windows 上用 Chrome 正式版合計各類的比例核對過，兩種估法在大多數類別只差幾 ms。
- **GC 另外從 trace 拆**：`bench.py blink-perf --gc`，runner 計時的區間裡 main thread 和其他 thread 上的 GC，分成 V8 的和 DOM heap 的（`benchmarks.md`）。取樣只看 main thread 的 CPU，而且兩邊的配置算在不同的類（見「GC」）。

## 整體

Speedometer 3.1 的 20 個 suite，machopo 合計 946.7 ms、Chrome 677.9 ms；每個 suite 的比值的幾何平均 1.38（同一天量了兩次，另一次是 932.9 對 670.3 ms、1.36）。比值最大的是 Editor-TipTap（2.66）、TodoMVC-WebComponents（1.86）、TodoMVC-JavaScript-ES6-Webpack-Complex-DOM（1.68）、TodoMVC-Vue（1.51）、TodoMVC-Lit-Complex-DOM（1.46）；最小的是 Charts-chartjs（1.04）和 TodoMVC-React-Redux（1.10）。

和 2026-11-10 的快照比，幾何平均一樣（那時 1.38，961.5 對 667.7 ms），裡面換了：style 重寫之後 NewsSite-Next 從 118 降到 82 ms（1.85 → 1.24 倍）、NewsSite-Nuxt 從 74 降到 69 ms；文字引擎和 inline layout 在 2026-12-03 換成自己寫的之後，Editor-TipTap 從 85 升到 121 ms（1.90 → 2.66 倍），多的都在文字那一類。

## 各類

每個 iteration 的 ms，20 個 suite 合計（Chrome 是上面的估計）；「只有這一類追平時」是只有這一類追平 Chrome 時的幾何平均（現在是 1.380），最後一欄是 2026-11-10 的差：

| 種類 | machopo | Chrome | 差 | 只有這一類追平時 | 2026-11-10 的差 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 文字 | 157 | 43 | +114 | 1.252 | +93 |
| JS | 312 | 247 | +65 | 1.272 | +63 |
| DOM | 113 | 73 | +40 | 1.323 | +39 |
| style | 91 | 61 | +31 | 1.334 | +78 |
| GC | 43 | 16 | +28 | 1.343 | +12 |
| box layout | 78 | 58 | +20 | 1.351 | +27 |
| paint | 58 | 39 | +19 | 1.327 | +14 |
| bindings | 24 | 7 | +17 | 1.355 | +27 |
| HTML parse | 17 | 15 | +2 | 1.379 | +2 |
| V8 API | 14 | 20 | −6 | 1.393 | +2 |
| 合計 | 947 | 678 | +269 | | +294 |

文字一類佔了差距的四成，其中 Editor-TipTap 一個 suite +72 ms，其他 19 個合計 +43 ms。canvas 不在表裡：Chrome headless 在 Linux 上的 canvas 2D 在 main thread 上 raster（38 ms），machopo 的在另一條 thread 上（3 ms），不是差距。分不到類的（「other」）machopo 37、Chrome 63 ms；machopo 的裡面有 `gfx` 的 11 ms（`Path::bounds`、`Transform::then`，paint 和 layout 都呼叫）、`renderer` 的 11 ms、`url` 的 6 ms。Blink 的 binding 和 DOM 編在同一個 binary 裡，兩類的界線和 machopo 不完全對得上：兩類合計 machopo 136、Chrome 80 ms。

## 每個 suite

差最多的幾個 suite 和它們差最多的類別（ms）：

| suite | machopo | Chrome | 差最多的 |
| --- | ---: | ---: | --- |
| Editor-TipTap | 121 | 45 | 文字 +72 |
| TodoMVC-jQuery | 111 | 80 | DOM +16、GC +11、bindings +4 |
| React-Stockcharts-SVG | 85 | 61 | style +7、JS +6、box layout +6 |
| NewsSite-Nuxt | 69 | 50 | 文字 +8、box layout +4、JS +4 |
| TodoMVC-JavaScript-ES6-Webpack-Complex-DOM | 43 | 26 | DOM +7、JS +3、style +3 |
| NewsSite-Next | 82 | 66 | 文字 +8、box layout +6、style +4 |
| TodoMVC-WebComponents | 24 | 13 | paint +4、文字 +2、DOM +2 |
| Perf-Dashboard | 56 | 46 | 文字 +8、JS +4、style +2 |

其他 12 個 suite 各差 2 到 9 ms，多半是 JS、paint 和文字。

## 每一類最多的函式

- **文字**：machopo 最多的是 `InlineContent::new`（自己 11 ms）、emoji 的分析（`consume_single_emoji`，8.5 ms）、文字的分析（`analyze_with_char_rules`）、shaping cache 的 key 的比較（`RunStyle` 的 `eq`，8 ms）、算內容的寬度（`compute_content_widths`）、`shape_with_line_breaks`、選字型（`FontSelector::select`、`cluster_coverage`）。Chrome 是 `ShapeResultView::ComputeInkBounds`、HarfBuzz 的 shaping（GPOS）、ICU 的斷行，每一項都在 3 ms 以內。
  - **Editor-TipTap**（文字 91 對 20 ms）：76 ms 在建一個 block 的行內內容（`InlineContent::new`，連同它呼叫的），其中 `shape_with_line_breaks` 67 ms。裡面真的在 shaping 的（harfrust）只有 7 ms；其餘是每次呼叫都在查段落 cache 之前先做完的分析（21 ms：emoji 9、script 3）、整段不切字詞的那條路（`shape_segment_whole` 36 ms，字詞 cache 的那條路只有 2 ms）、每個 grapheme 選一次字型（17 ms，其中查字型涵蓋 9 ms）、cache 的 key 的比較（6 ms）。斷行 7 ms、內容的寬度 5 ms、fragment 3 ms。
  - **其他 19 個 suite**（合計 66 對 23 ms）：`InlineContent::new` 36 ms（`shape_with_line_breaks` 23 ms，其中分析 11 ms，約一半是查 ICU 的屬性表），canvas 的文字 9 ms（`first_available_font` 6 ms），斷行 7 ms，fragment 4.5 ms，內容的寬度 3 ms。
- **JS**：兩邊最多的是同一批 JS 函式和 regexp，machopo 各慢 1.2 到 1.5 倍，沒有單一的慢路徑：V8 的 build 設定（machopo 用的 V8 沒有 PGO）和給 V8 的設定。
- **style**（2026-12-05 的取樣；2026-12-06 接連落地兩輪大型優化：第一輪完成 `ComputedStyle` 分組瘦身（592 → 152 B）、雙表 `MatchedPropertiesCache` partial hit、CSS `Value`/`Declaration` 瘦身（136/144 → 24/32 B）、SVG presentation hints 快路徑／快取、`Walk::element` clean 早退與單鏈 layout flush，macOS M4 Speedometer 3.1 幾何平均降 2.0%；第二輪完成 Walk／動畫膠合層瘦身（`StyleRecalcRoot`、`transition: all` 群組 `Arc::ptr_eq` 與具名 transition 零配置堆疊快路徑）、純 safe Rust 統一 Bytecode Selector Matcher 與冷熱分離 `RuleIndex`、`SelectorQuery` 統一 bytecode＋`has_class_without_alloc` 加速、Pass 1／Pass 2 解耦，以及按需可重用 SoA `FlatTree`＋實例擁有惰性 `StylePool`（`in_place_scope` 動態工作竊取＋唯讀 L2／私有 64-set L1 熱回併快取）多核平行重算，macOS M4 Speedometer 3.1 幾何平均再降 3.6%（`0.964`，`samply` `recalc_style` 降逾 25%、`SelectorQuery` 降 13.3%），Linux 雙邊快照尚未重跑）：原取樣 machopo 是比對規則（`Walk::matching` 8 ms、`collect_rule_blocks` 4 ms）、走樹（`Walk::children` 7 ms）、selector 比對（`matches_complex_selector_internal` 6 ms）、`querySelector`（`SelectorQuery::query_first` 4 ms）、presentation hint（`hints::declarations` 3 ms）、cascade（2 ms）；Chrome 是收集規則（`ElementRuleCollector`）、`SelectorChecker`、`RecalcOwnStyle`，各 3 ms 以內。
- **DOM**：machopo 是 `attribute_value_by_id`（7.5 ms）、插入時的 `link`（6.5 ms）、名稱的查找（`names::find_fixed`）、`intern_value`、`create_html_element_with_attributes`、`class_names`、`form_subtree_inserted`、建節點（`Cx::node`）；Chrome 是 `Element::RemovedFrom`、`InsertedInto`、`EventDispatcher::Dispatch`、`AttributeChanged`。
- **bindings**：machopo 是 indexed getter 和 method 的 trampoline（各 1 到 2 ms）、`call_listener`、overload 的分派；Chrome 是 `V8DOMWrapper::CreateWrapper`（1 ms），其餘都在 0.5 ms 以內。
- **box layout**：machopo 是 `extend_overflow`（9 ms）、taffy 的 flexbox（7.5 ms）和 block、`BoxTree::fragment`、`release`、`lay_out_box`、`collect`；Chrome 是 `BlockLayoutAlgorithm`、`PhysicalBoxFragment::Create`、`FlexLayoutAlgorithm`。
- **paint**：machopo 是 `Painter` 的 `contents`（7 ms）、`background`、`stacking_context`、`PrePaint::walk`（6 ms）和 `release`、main thread 的 scroll hit test 區域、`PaintController::paint`、raster invalidation（`PaintedLayer::painted`）；Chrome 是 `PaintPropertyTreeBuilder`、Skia 的 glyph bounds。
- **HTML parse**：兩邊都是 fast path（`innerHTML`），machopo 的 `scan` 10 ms，Chrome 的 `ParseAttributes` 8 ms。

## GC

**2026-12-05 的取樣是 43 對 16 ms（2026-11-10 是 28 對 16）**：machopo 的 43 ms 裡，V8 的 scavenge 18 ms（Chrome 7），DOM heap 的配置約 12 ms（和 11 月差不多：`alloc_at` 配屬性和文字節點、elise 的 `Inner::allocate`；Chrome 的 cppgc 配置算在 DOM，不是差距）；TodoMVC-jQuery 一個 suite 14 對 4 ms。多出來的 scavenge 是 V8 預先做的那一種：新生代用到 80% 時 V8 貼一個 task（`MinorGCJob`，貼到 `kUserVisible` 的 task runner），量的時候 machopo 把它當一般的 task 照順序跑，落在 runner 計時的區間裡（一個 test 是一個 animation frame 加它設的 0 ms timer，task 排在 timer 前面）；Chrome 的 scheduler 把這一級排在其他到期的 task 之後，落在兩個 test 之間。同一天從 Speedometer 的 trace 數 main thread 的 `MinorGC`（各 10 個 iteration，每個 iteration、20 個 suite 合計）：計時區間裡 task 觸發的 machopo 9.1 次、14.4 ms，Chrome 0 次（它的 21.5 次都在兩個 test 之間）；配置觸發的兩邊差不多（16.2 次、11.3 ms 對 21.8 次、11.4 ms）。取樣裡 machopo 的 scavenge 有 53% 在這個 task 底下。**之後 machopo 的 scheduler 照 V8 的優先權排**（`architecture.md` 的「Event loop：加新的工作時要跟著改的地方」）：這一類 task 在其他到期的 task 之後才跑。同一天改了之後重量：計時區間裡 task 觸發的 scavenge 是 0 次（每個 iteration 11.2 次、18.3 ms 在兩個 test 之間），配置觸發的不變（16.6 次、10.5 ms）；取樣的 GC 從 43 變成 33 ms（Chrome 16），少的就是 task 底下的那 10.5 ms；和改之前的版本輪流各跑 5 次，20 個 suite 的中位數合計 944.2 變成 923.8 ms（−2.2%，幾何平均 −2.3%，19 個 suite 變快）。上面「各類」和「每個 suite」的表是改之前的。剩下的 33 ms 照樣本最裡面的函式分：DOM heap 的配置 9.9 ms（`alloc_at` 連物件的初始化 7.1、elise 的 `Inner::allocate` 2.8；Chrome 的算在 DOM）、`bindings` 的 wrapper（`unified_heap` 的 `instantiate` 和 `unwrap_object`）2.7 ms、elise 的 barrier、marking 和 sweep 4.0 ms、V8 16.1 ms（其中 scavenge 8.5）；Chrome 的 16 ms 是 scavenge 7.0 和其他（cppgc、V8 的 marking）9.0。差的 17 ms 有 12 ms 在 TodoMVC-jQuery 一個 suite（16.2 對 4.1 ms）；其他 19 個 suite 合計 16.5 對 12.0 ms，扣掉配置和 wrapper 是 11.0 對 12.0。scavenge 每一次也比 Chrome 長（平行的那一段每個 iteration 17.6 對 7.1 ms，重設 traced handle 2.6 對 0.9 ms），這個沒有動。這一節以下是 2026-11-10 的。

**（2026-11-10）回收那一側已經和 Chrome 持平或更好；取樣的那 12 ms 大半是配置。**

- **取樣的 28 對 16 ms 拆開**：machopo 有 9.7 ms 是 DOM heap 的配置（elise 的 `Inner::allocate`，也就是 `HeapVector` 的 store，3.2 ms；`alloc_at` 配屬性 2.0、文字節點 1.7），Chrome 的 cppgc 配置 inline 在 Blink 裡、算在 DOM。不算配置是 18.1 對 16.1 ms：DOM heap 自己 3.0 對 5.0（elise 的 sweep、barrier 和 `bindings` 的 wrap；Chrome 是 cppgc 和 Blink 的 GC），V8 的 scavenge 和 handle 9.4 對 5.9，V8 的 full GC 2.6 對 1.4，V8 的其他 3.0 對 3.7。
- **V8 的 scavenge 和 handle 多的**：兩邊年輕的 traced handle 差不多；machopo 重設被丟掉的 wrapper 的 root 的路比較長（V8 → fork 的 C++ handler → Rust 查那個型別的 JS 邊 → 再回 C++ 比對、重設，連同它呼叫的 2.35 對 0.76 ms；Blink 的 wrapper 在物件的固定位置），字串快取每個字串一個帶 finalizer 的 weak `v8::Global`（約 0.5 ms）。
- **從 trace 拆**（blink_perf 的 `bindings/gc-forest`、`gc-mini-tree`、`gc-tree`、`create-element` 和 `parser/innerHTML-setter`，runner 計時的區間）：
  - main thread 上的 GC machopo 都比 Chrome 少（三個 `gc-*` 頁 229 到 279 對 306 到 325 ms，`create-element` 1177 對 2974，innerHTML 429 對 2945）。
  - DOM heap 的總 CPU（main thread 加其他 thread）是 Oilpan 的 2% 到 36%：elise 的 marking 和 sweep 大多在它的 worker 上，量也比較少；Oilpan 的 sweep 有一大塊在 main thread 上，收尾的 `CppGC.SweepFinish` 是 Chrome 最長的停頓（innerHTML 82 ms，machopo 0.8 ms）。machopo 在 main thread 上的 DOM heap 時間大半是空的 `CppHeap`（V8 每一步照樣推它，5 到 80 ms）。
  - V8 那一側在三個 `gc-*` 頁 machopo 多 19 到 77 ms：這幾頁的區間不到 3 秒，Chrome 在 V8 的 loading 狀態（`Isolate::SetIsLoading`，最多 7 秒），用量超過上限一個 margin（`max(上限的一半, 32 MiB)`）才開始 marking，full GC 比較少次（`gc-forest` 62 對 24）；machopo 不呼叫它，跨過上限就開始。超過 7 秒的頁上兩邊開始的時機和次數一樣。代價是記憶體：Chrome 在這幾頁的高峰比較高。
  - `create-element` 上 machopo 在區間裡沒有 scavenge：full GC 的節奏和 Chrome 一樣，新生代還沒滿就被 full GC 清掉，V8 那一側因此比較少（1123 對 1698 ms）。

## blink_perf：哪一種操作慢

2026-11-10，`bench.py blink-perf --pages …` 的 26 頁，machopo 和 Chrome for Testing 152 同一次各跑一次（同一頁兩次之間約有一成的起伏）。26 頁都有效，不算可疑的 22 頁的幾何平均：machopo 慢 1.46 倍。machopo 慢幾倍（ms 的頁 machopo ÷ Chrome、runs/s 的頁 Chrome ÷ machopo）：

| 頁 | machopo 慢幾倍 |
| --- | ---: |
| `css/CSSPropertySetterGetter` | 2.51 |
| `bindings/get-element-by-id` | 1.41 |
| `css/PseudoClassSelectors` | 2.15 |
| `parser/query-selector-all-class` | 2.14 |
| `bindings/get-elements-by-tag-name` | 1.26 |
| `bindings/node-type`、`first-child` | 1.33、1.44 |
| `bindings/id-getter`、`id-setter` | 1.28、1.30 |
| `layout/line-layout-line-height`、`chapter-reflow-once`、`flexbox-row-nowrap` | 1.68、1.54、1.48 |
| `bindings/gc-forest`、`gc-mini-tree`、`gc-tree` | 1.58、1.10、1.07 |
| `bindings/get-attribute`、`create-element`、`set-attribute` | 0.96、1.50、1.02 |
| `events/EventsDispatching` | 1.22 |

比 Chrome 快的：`parser/innerHTML-setter`（0.65）、`dom/modify-element-id`（0.72）、`events/EventsDispatchingInV1ShadowTrees`（0.70）；快 2 倍以上、工具標成可疑的（兩邊做的事可能不同，不算進幾何平均）：`bindings/append-child`（0.27）、`insert-before`（0.31）、`parser/tiny-innerHTML`（0.39）、`dom/child-list-mutation-with-unrelated-observer`（0.45）。

**`bindings/` 和 `events/` 的 16 頁是 2026-11-13 重量的**（binding 每次呼叫的外殼重做之後；各跑一次，表裡的其他頁和幾何平均還是 2026-11-10 的，沒有重算，表的排序也還是原來的）。getter 的頁從 1.7 到 1.8 倍降到 1.3 到 1.45 倍；帶字串參數的頁 `get-attribute` 1.49 → 0.96、`set-attribute` 1.40 → 1.02、`get-element-by-id` 2.20 → 1.41、`get-elements-by-tag-name` 1.93 → 1.26。`create-element` 1.43 → 1.50 在一次量測的起伏內（對重做之前的 machopo 直接比是持平）。

**`create-element`、三個 `gc-*` 頁、`get-attribute`、`set-attribute` 是 2026-11-15 重量的**（建元素少做的檢查、元素和屬性的字面值名稱照 V8 字串的身分認、節點的初始化 inline 之後；對 Chrome for Testing，各三次，表裡沒有改）：`create-element` 0.86 到 0.88、`gc-forest` 1.04 到 1.05、`gc-mini-tree` 0.76 到 0.86、`gc-tree` 0.75 到 0.86、`get-attribute` 0.70 到 0.74、`set-attribute` 0.83 到 0.84。表裡這幾頁的舊數字裡，會建節點的是對發行版的 Chromium 量的，它建節點比 Chrome for Testing 慢三到四成。

2026-11-13 時：三個 `gc-*` 頁整頁還慢，但 GC 本身 machopo 比較少（上一節）：慢的在建節點和 binding 的呼叫。剩下的 binding 頁差的是每次呼叫的固定成本和 DOM 那一側：最簡單的 getter 一次呼叫 machopo 約 103 條指令、Chrome 約 67（其中 V8 呼叫 callback 的那一段兩邊各約 50）；多的是進出 callback 存的暫存器、讀型別的 tag、unwrap 時比 tag、檢查位址在 heap 的 cage 裡、讀取時看是不是正在標記。`getAttribute`、`setAttribute` 的指令數比 Chrome 少（541 對 618、1035 對 1758），時間也是（0.78、0.63 倍）；`get-element-by-id` 多的是照名稱找元素；`create-element` 多半是 V8 建、接上 wrapper 的機制，Chrome 也一樣。`CSSPropertySetterGetter` 是宣告集合的增刪（宣告的結構大，增刪時搬得多）和一次存取照名稱查三、四次屬性。

## 可以開 RFC 的方向

依估計的影響排（2026-12-05 的取樣）。GC、bindings、JS 的設定、DOM、style 各做過一到兩輪：

1. **文字**（2026-12-05 取樣的時候 +114 ms，TipTap 一個 suite +72；之後做過兩輪，2026-12-06 兩邊重新取樣是 63 對 45 ms，+18，TipTap +7.6）：慢的不在 shaping 本身，在它外面的事。第一輪：段落 cache 命中時不分析；Linux 上 Liberation Sans（Arial、Helvetica 對到的）能以字為單位 shaping，字詞 cache 用得上；簡單的文字分析時不查 emoji、script、grapheme 的表；找第一個可用字型的結果留著。第二輪：字詞 cache 裡的字接回一段變便宜；簡單的文字一趟分析完；字型的 metrics 和 shaping 的樣式留著不重建；分析和 shaping 的結果不存每個字元、每個 cluster 一筆的紀錄，斷行讀累計位置的表（`architecture.md` 的對照表）。Editor-TipTap 118.5 → 51 ms（對 Chrome 1.12 倍），20 個 suite 的幾何平均 1.38 → 1.23。剩下的：
   - 2026-12-06 的取樣裡 +18 ms 分在：Editor-TipTap +7.6、Perf-Dashboard +4.0、TodoMVC-WebComponents +1.0、TodoMVC-Backbone +0.5，其他 16 個 suite 合計約 +5。machopo 最多的函式（自己的時間）是 `shape_with_line_breaks` 5.4、`InlineContent::new` 5.2、`shape_words` 4.4、收集文字（`Collapsed::push`）3.2、`analyze_with_char_rules` 2.9、`compute_content_widths` 2.8、從字型的表讀資料（`FontRef::table_data`）2.5、建 fragment（`fragments_sharing`）2.5；沒有再照階段分。
   - 準備段落 cache 的 key 時逐個字元掃樣式索引（輸入是每個字元一格），在 TipTap 上約佔 `shape_with_line_breaks` 自身的兩成：改成範圍。
   - 量 max-content 寬度每一段查一次位置表（TipTap 約 0.9 ms）：在一段裡累計就不必查。
   - blink_perf 上還慢的兩種（2026-12-06，各一次）：Latin 的長文（`layout/latin-ebook`，2.0 倍）的文字沒走字詞 cache；一個字一個 run 的文字（`layout/hindi-line-layout`，1.75 倍）一行裡每個字型的 run 建一片 fragment，Blink 是一個 item 一片。同一次量 `layout/ArabicLineLayout`、`layout/japanese-kokoro-insert`、`layout/line-layout` 比 Chrome 快（0.72、0.60、0.58 倍）。
   - canvas 的 `measureText`：每次把每個 glyph 的外框讀一遍算墨水的範圍（2026-12-05 的取樣 6 對 0.4 ms，沒有再動）。
   - 一次修改之後重新收集行內內容的 block，用計數量過：TipTap 以外的 19 個 suite 裡 55% 的文字是「新的 block、文字看過」（framework 重做 DOM），段落 cache 幾乎都命中；同一個 block 只改了一部分文字的不到 1%。TipTap 的兩步都把整份文件（244 KB）重新 shaping（一步換新的 DOM，一步全選改粗體），Chrome 也是。所以 Blink 在 block 上沿用沒變的 item 的 `ShapeResult` 那一套，在這裡幾乎用不到。
   - 斷行做的次數比收集的多：TipTap 的每一段都被問內容寬度是 `body`（flex）要 item 的 min-content 寬度，Chrome 也算；寬度不由內容決定的 box 真的排版時不再先算內容寬度；NewsSite 的重斷行是 flex 的 item 在兩個寬度各排一次，taffy 為什麼這樣還沒查。
2. **JS**（+65 ms）：每個函式各慢 1.2 到 1.5 倍，是 V8 的 build（沒有 PGO），不重編 V8 就沒有可以做的。
3. **DOM 和 bindings**（合計 +57 ms）：binding 每次呼叫剩下的固定成本是進出 callback 存的暫存器、型別的 tag 不是編譯期的常數（這兩項寫法上還能拿掉）、unwrap 比 tag、cage 的檢查、`read_weak` 的 barrier（unwrap 照 Blink 的 `ToWrappableUnsafe` 不比要改 `bindings` 的 `unsafe` 論證）；V8 那一側還有兩個 front（會跑 script 的呼叫在另一個上面跑），可以併成一個。DOM 那一側：照 id 查屬性（`attribute_value_by_id`）、插入時的連結、名稱的查找（每次呼叫用名稱的文字查固定名稱表）、`cssText`、`innerHTML` 的序列化、`style` 的宣告的解析、`matches` 的 selector、`textContent`（blink_perf 上各是 Chrome 的 1.7 到 3.2 倍）。**DOM 的資料怎麼配置也在這裡**：取樣算在 GC 的約 10 ms 是配置，`HeapVector` 和它的 store 每次兩個物件（Blink 的屬性存在元素的陣列裡），屬性和文字節點各一次 `alloc_at`。
4. **style**（2026-12-05 取樣 +31 ms，2026-11-10 是 +78；2026-12-06 接連完成資料模型／MPC partial hit／SVG hints 第一輪與統一 bytecode selector matcher／`StyleRecalcRoot`／`SelectorQuery`／Pass 1–2 解耦／按需 `FlatTree`＋`StylePool` 多核平行第二輪，macOS M4 Speedometer 兩輪合計幾何平均降約 5.5%，Linux 雙邊快照尚未重跑）：待重跑 Linux 雙邊快照確認殘餘差距；再下去的方向為 Lazy-Sync 持久 SoA＋規則級增量、Shadow DOM 內部平行化與 `:has()` 精細 invalidation。
5. **GC**（取樣 +28 ms，2026-11-10 是 +12）：多出來的大半是 V8 預先做的 scavenge 落在計時的區間裡，scheduler 已經把它排到其他到期的 task 之後（「GC」那一節），重量之後取樣是 33 對 16 ms（+17）；scavenge 每一次比 Chrome 長（平行的那一段、重設 traced handle）還沒查。已知剩下的小項（合計約 2 到 3 ms，都要改 rusty_v8 的 fork 的 C++、重編 V8）：重設被丟掉的 wrapper 的 root 不經過 Rust（約 1.5 ms）；字串快取的 weak global（約 0.5 ms）；照 Blink 告訴 V8 頁面正在載入（最多約 1 ms，記憶體的高峰變高）；拿掉空的 `CppHeap` 的開銷。
6. **box layout**（+20 ms，NewsSite 兩個 suite 和 Stockcharts）：overflow 的計算、taffy 的 flexbox、fragment、box tree 的釋放。
7. **paint**（+19 ms，每個 suite 各 2 到 4 ms）：`Painter`、pre-paint 的走樹和釋放、raster invalidation。還沒細看。

## 怎麼重做

1. `python3 scripts/bench.py speedometer`（整體的比值，也是換成 ms 用的兩邊的時間）。
2. `python3 scripts/bench.py speedometer --sample --iterations 5`（machopo 的樣本）和 `--sample --browser chrome --iterations 5`（Fedora 的 Chromium：`sudo dnf install chromium`、`sudo dnf debuginfo-install chromium`；debug repo 沒有裝著的那一版時，`debuginfod-find debuginfo <build id>` 從 Fedora 的 debuginfod 取，build id 用 `readelf -n` 讀，`perf` 會從它的 cache 找到），同一天跑：第二個跑完寫出 `target/bench/speedometer/categories.md`，「各類」「每個 suite」「每一類最多的函式」照它改寫（`benchmarks.md`）。crate 改名、加新的 crate 時先看 `scripts/bench/speedometer/categories.py` 的對照表認不認得：不認得的掉進「other」，那一類看起來就變少。
3. `python3 scripts/bench.py blink-perf --pages …`（上面的頁）。
4. `python3 scripts/bench.py blink-perf --gc --pages …`（「GC」那一節的五頁，加上 `bindings/insert-before.html`；`benchmarks.md`）。

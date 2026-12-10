# 和 Chrome 的效能差在哪

machopo 和 Chrome 的時間差在哪一種工作、哪幾個函式，以及可以開 RFC 的方向。這份是最近一次分析的快照（Linux，兩邊同一天照同樣的方法取樣：「整體」「各類」「每個 suite」「每一類最多的函式」和「paint 照階段分」是 2026-12-10 的，除了寫明日期的；「文字照階段分」「JS 拆開」是 2026-12-07 的；「GC」拆開的是 2026-12-08 和之前的；「可以開 RFC 的方向」裡各項的細節還是 2026-12-05 的取樣，除了寫明日期的；blink_perf 的頁和從 trace 拆的 GC 沒有重量，還是 2026-11-10 到 11-15 的，那兩節各自寫明）：重新量的時候整份照新的結果改寫、換日期；某個方向做完之後，重量那一部分、改寫那一節。怎麼量在 `benchmarks.md`；每次量到的原始數字記在量的那份 RFC 的 `progress.md`。

## 量法

- **環境**：Fedora 45（Linux 7.3），AMD Ryzen AI 9 HX 370（筆電，接電源），兩個瀏覽器綁在快的核心（0–3、12–15）；machopo 的 `perf` profile（ThinLTO，沒有 PGO），Chrome for Testing 152.0.7977.82（ThinLTO 加 PGO，headless）。
- **整體的比值**：`bench.py speedometer`，每個 suite 一個新的瀏覽器、10 個 iteration，每個 suite 總時間的中位數。
- **時間花在哪**：兩邊都用 `perf record` 取樣（`cycles:u`，每 100 萬個 cycle 一個樣本，frame pointer），20 個 suite 各 5 個 iteration，只留 runner 計時的區間裡 renderer main thread 的樣本。每個樣本照 stack 上最內層說得出種類的 frame 分：JS（V8 的 JIT 程式和 builtin）、DOM、style、文字、box layout、paint、GC、bindings、V8 API（machopo 或 Blink 呼叫的 V8 的 C++）、HTML parse、canvas；`memcpy` 和標準函式庫的容器算給呼叫它的，取樣本身的成本（V8 的 perf map、GC 的紀錄、trace）不算。每個 suite 各類佔樣本的比例，乘上它沒有取樣時計時的中位數，換成 ms。
- **Chrome 那一側是估計**：Chrome for Testing 的 Linux 版沒有符號，取樣的是 Fedora 的 Chromium 158（有 debuginfo）。它比 Chrome for Testing 152 慢（2026-12-10 每個 suite 1.07 到 1.46 倍，幾何平均 1.20，應該是沒有 Google 的 PGO），所以用它各類的比例乘上 152 的時間（`bench.py speedometer --sample --browser chrome`，「怎麼重做」）；2026-10-24 在 Windows 上用 Chrome 正式版合計各類的比例核對過，兩種估法在大多數類別只差幾 ms。
- **這個估計偏向哪一邊**（2026-12-07 查到的）：Google 的 build 讓 C++ 變快，JIT 的程式和 builtin 不變，所以照 Fedora 的比例分，Chrome 的 JS 被算得太少（machopo 的 JS 看起來差很多），Blink 的 C++ 那幾類（DOM、GC、bindings、paint，和表上持平的文字、style、box layout）被算得太多（machopo 看起來差得比實際少）。整體和每個 suite 的比值是兩邊直接計時的，不受影響；machopo 這一側各類的時間也是直接數的。要不經過換算地比各類，需要一個同時有 Google 的 PGO 和符號的 Chrome：Linux 和 macOS 上 Chrome for Testing 和正式版的 binary 都剝掉了符號、沒有另外發布（兩個平台各下載拆開看過），只有 Windows 的正式版在 Chromium 的 symbol server 上有 PDB。所以和 Chrome 比「差在哪一類」應該在 Windows 上取樣；在 Linux 上只能直接比不需要符號的部分（「JS 拆開」）。
- **直接和取樣的那個 Chromium 比**（2026-12-08 起，`categories.md` 的第一張表）：兩邊各用自己各類的比例乘自己沒有取樣時的時間（工具取樣 Chromium 之前先不取樣地量一次）。兩邊都沒有 PGO，哪一類都不偏，回答的是「同樣的 build 方式下 machopo 在哪一類做得比 Blink 多」；找差在哪一類看這張。離有 PGO 的 Chrome 多遠看整體和每個 suite 直接計時的比值。兩個 Chromium 版本不同（158 和 152），V8 也不同版。
- **GC 另外從 trace 拆**：`bench.py blink-perf --gc`，runner 計時的區間裡 main thread 和其他 thread 上的 GC，分成 V8 的和 DOM heap 的（`benchmarks.md`）。取樣只看 main thread 的 CPU，而且兩邊的配置算在不同的類（見「GC」）。

## 整體

2026-12-10（Speedometer 3.1 的 20 個 suite）：machopo 合計 704.2 ms、Chrome for Testing 677.3 ms，每個 suite 的比值的幾何平均 1.06；沒有 PGO 的 Chromium 158 是 829.1 ms，machopo 對它的幾何平均是 0.88（它比 Chrome for Testing 慢，每個 suite 1.07 到 1.46 倍，幾何平均 1.20）。三個瀏覽器同一天接連量的（machopo 是 paint 只記錄看得到的範圍之後）。

對 Chrome for Testing 比值最大的是 TodoMVC-JavaScript-ES6-Webpack-Complex-DOM（1.30）、React-Stockcharts-SVG（1.26）、TodoMVC-WebComponents（1.24）、TodoMVC-Svelte-Complex-DOM（1.21）、TodoMVC-React-Complex-DOM（1.16）、TodoMVC-Preact-Complex-DOM（1.14）、TodoMVC-Angular-Complex-DOM（1.13）；持平或比它快的是 Perf-Dashboard（1.02）、TodoMVC-React-Redux（1.01）、NewsSite-Nuxt（0.99）、NewsSite-Next（0.94）、Charts-observable-plot（0.93）、Charts-chartjs（0.90）、Editor-TipTap（0.70）。

之前的快照：2026-12-05 幾何平均 1.38（946.7 對 677.9 ms），2026-12-07 是 1.16（763.8 對 672.4 ms），2026-12-08 是 1.09（711.1 對 671.5 ms；同一天稍早是 1.12、729.8 ms，之後少的 19 ms 是使用者捲不動的容器不再成為 layer，TodoMVC-WebComponents 1.61 → 1.28、TodoMVC-Vue 1.19 → 1.06）。12-05 到 12-07 少的 183 ms 裡文字佔 113 ms、style 33 ms、GC 11 ms；12-07 到 12-08 做的是 layout 之後只查捲動過的容器、設定 `innerHTML` 時的建樹、文件留著解析好的 URL 和 origin、collection 存成清單（TodoMVC-jQuery 1.38 → 1.10，TodoMVC-JavaScript-ES6-Webpack-Complex-DOM 1.52 → 1.36）；12-08 之後做的是 paint 只記錄看得到的範圍（paint 一類 47.0 → 34.7 ms，降最多的是小的 TodoMVC suite：TodoMVC-Svelte-Complex-DOM 1.31 → 1.21、TodoMVC-Lit-Complex-DOM 1.23 → 1.12、TodoMVC-Preact-Complex-DOM 1.24 → 1.14），同一段時間也加了 taffy 0.16.1 的升級（連同 CSS 的 sizing keyword 和 `aspect-ratio`）、`backdrop-filter`、XMLHttpRequest、IndexedDB 等功能，它們各自對 Speedometer 的影響沒有分開量。

## 各類

每個 iteration 的 ms，20 個 suite 合計（2026-12-10）。**直接和沒有 PGO 的 Chromium 比**（兩邊各用自己的時間；「只有這一類追平時」是只有這一類追平它時的幾何平均，現在是 0.883）：

| 種類 | machopo | Chromium 158 | 差 | 比值 | 只有這一類追平時 |
| --- | ---: | ---: | ---: | ---: | ---: |
| bindings | 23.4 | 7.7 | +15.7 | 3.06 | 0.862 |
| JS | 307.9 | 297.9 | +9.9 | 1.03 | 0.866 |
| GC | 25.7 | 16.9 | +8.8 | 1.52 | 0.874 |
| DOM | 87.2 | 87.5 | −0.4 | 1.00 | 0.880 |
| HTML parse | 13.9 | 17.4 | −3.5 | 0.80 | 0.886 |
| 文字 | 44.5 | 54.5 | −10.0 | 0.82 | 0.890 |
| box layout | 65.4 | 73.5 | −8.1 | 0.89 | 0.890 |
| paint | 34.7 | 50.5 | −15.8 | 0.69 | 0.894 |
| V8 API | 15.0 | 22.7 | −7.7 | 0.66 | 0.895 |
| style | 60.4 | 75.1 | −14.7 | 0.80 | 0.903 |
| canvas | 3.9 | 45.1 | −41.3 | 0.09 | 0.912 |
| other | 22.3 | 80.2 | −57.9 | 0.28 | 0.961 |
| 合計 | 704.2 | 829.1 | −124.9 | 0.85 | |

怎麼讀：

- 同樣沒有 PGO 時 machopo 比較多的只剩三類，合計 +34 ms：bindings、JS、GC。DOM 合計持平（87.2 對 87.5），多的在 TodoMVC-JavaScript-ES6-Webpack-Complex-DOM（+4.8，`querySelector` 的 bloom filter 那一項，見「可以開 RFC 的方向」的 DOM）和 Charts-chartjs（+1.6，canvas 2D 的 API，Chromium 算在 canvas），其他 suite 比它少或差不多。
- **取樣之間的起伏**：Chromium 的 binary 和 2026-12-08 是同一個，各類還是差了幾 ms（box layout 77.0 → 73.5、DOM 83.2 → 87.5、GC 19.7 → 16.9、合計 832.2 → 829.1），兩次之間 1 到 3 ms 的變化不要當真。
- **bindings 要和 V8 API 合起來看**（Blink 的 callback 很薄，同一件工算在它呼叫的 V8 裡）：38.4 對 30.4 ms，+8.0，1.26 倍，不是表上一列的三倍多。
- **JS 幾乎持平**（1.03 倍）：照有 PGO 的時間換算看到的 +60 ms 是換算造成的。
- **paint 比它少三成**（34.7 對 50.5；2026-12-08 是 47.0 對 48.0）：只記錄看得到的範圍之後，記錄 display item、分 layer 和區域都變少（「paint 照階段分」）。還比它多的只剩小的 TodoMVC suite，各 1 ms 以內（TodoMVC-Preact-Complex-DOM +0.9、TodoMVC-Svelte-Complex-DOM +0.7、TodoMVC-Lit-Complex-DOM +0.4）。Chromium 這一類裡有 6.6 ms 是 Skia 替文字量 glyph 的範圍和寬度（`ShapeResultView::ComputeInkBounds` 和 HarfBuzz 要的 advance 呼叫的），machopo 對應的工作算在文字和 box layout；照做的事分，paint 是 34.7 對 43.9。
- **canvas 不是差距**：Chromium headless 在 Linux 上的 canvas 2D 在 main thread 上 raster，machopo 的在另一條 thread 上。扣掉 canvas，合計是 700.3 對 784.0 ms。
- 分不到類的（other）machopo 22、Chromium 80 ms。machopo 的裡面最多的是 `gfx::Path::bounds`（4.5）、`gfx::Path::arc_to`（1.5）、`update_style_and_layout_inner`（1.1）、`gfx::Transform::then`（1.0）、把 frame 的 DevTools token 寫成十六進位的字串（`fmt_hex_token`，1.0）、`PaintArtifactCompositor::update`（1.0）：`Path` 的是 canvas 的 `fill` 和 `stroke` 呼叫的；token 的是每次跑完 DOM 的 task 找要抓的樣式表時，先替每個 frame 把 token 寫成字串（`Frames::send_sheet_fetches`），沒有要抓的也寫；其餘是 paint 呼叫的幾何運算。取樣之後這兩項都改了（Speedometer 沒有重量）：`Path::bounds` 不再替每個元素配置一個陣列，一個點一個點算（單獨量，六個元素的路徑快 8.6 倍，1001 個的快 5.4 倍；Chromium 的取樣裡同一件事在那兩個 suite 合計 0.1 ms）；token 真的送出樣式表時才寫成字串。

**照有 PGO 的 Chrome for Testing 的時間換算**（Chromium 各類的比例乘上 Chrome for Testing 的時間；偏向哪一邊見「量法」：JS 高估，Blink 的 C++ 那幾類低估）：

| 種類 | machopo | Chrome | 差 | 只有這一類追平時 | 2026-12-08 的差 |
| --- | ---: | ---: | ---: | ---: | ---: |
| JS | 307.9 | 247.7 | +60.2 | 0.968 | +62.4 |
| bindings | 23.4 | 6.3 | +17.1 | 1.034 | +18.1 |
| DOM | 87.2 | 73.1 | +14.1 | 1.037 | +17.6 |
| GC | 25.7 | 14.2 | +11.5 | 1.047 | +8.5 |
| box layout | 65.4 | 56.6 | +8.7 | 1.048 | +4.4 |
| 文字 | 44.5 | 44.4 | +0.1 | 1.056 | −0.2 |
| paint | 34.7 | 40.4 | −5.7 | 1.060 | +9.1 |
| HTML parse | 13.9 | 15.2 | −1.3 | 1.063 | −3.1 |
| style | 60.4 | 60.3 | +0.1 | 1.063 | +0.1 |
| V8 API | 15.0 | 18.7 | −3.7 | 1.069 | −5.5 |
| 合計 | 704.2 | 677.3 | +26.9 | | +39.7 |

離有 PGO 的 Chrome 還差的 27 ms（幾何平均 1.06）：照上一張表，同樣的 build 方式下 machopo 整體已經比 Blink 少做工，所以這 27 ms 應該大半是 PGO 讓 Chrome 快的那一段（同一份 Blink 有沒有 PGO 差 1.20 倍），不是哪一類多做了工（這是從兩張表推的，沒有另外量）；要不靠 PGO 追上，machopo 每一類要到沒有 PGO 的 Chromium 的約 0.83 倍（1/1.20），現在到了的是 paint（0.69）、HTML parse（0.80）、style（0.80）、文字（0.82）。box layout 是 0.89（2026-12-08 是 0.82）：machopo 多的 2.1 ms 裡約 1 ms 是 layout 時算的墨水範圍（paint 照範圍跳過盒子時要用），其餘和 Chromium 那一側的 −3.5 都在上面說的起伏裡。

## 每個 suite

對 Chrome for Testing 差最多的幾個 suite，和它們差最多的類別（ms；最後一欄是對沒有 PGO 的 Chromium 的比值）：

| suite | machopo | Chrome | 比值 | 差最多的（照有 PGO 的時間換算） | 對 Chromium 158 |
| --- | ---: | ---: | ---: | --- | ---: |
| React-Stockcharts-SVG | 75.3 | 59.5 | 1.26 | JS +7.1、box layout +5.1、style +1.5 | 1.13 |
| TodoMVC-JavaScript-ES6-Webpack-Complex-DOM | 35.4 | 27.3 | 1.30 | DOM +5.2、JS +3.6、style +1.1 | 1.21 |
| TodoMVC-jQuery | 87.4 | 79.5 | 1.10 | GC +5.7、DOM +4.5、bindings +3.7 | 0.95 |
| TodoMVC-React-Complex-DOM | 29.2 | 25.3 | 1.16 | JS +4.5、bindings +0.8、GC +0.8 | 0.96 |
| TodoMVC-WebComponents | 16.6 | 13.3 | 1.24 | DOM +1.3、文字 +0.9、box layout +0.7 | 1.01 |
| TodoMVC-Angular-Complex-DOM | 27.2 | 24.1 | 1.13 | JS +4.1、bindings +0.8、GC +0.4 | 0.95 |
| TodoMVC-Svelte-Complex-DOM | 12.1 | 9.9 | 1.21 | paint +0.9、DOM +0.8、文字 +0.8 | 1.06 |
| Editor-CodeMirror | 19.9 | 17.8 | 1.12 | JS +2.3、style +0.4、bindings +0.4 | 0.97 |
| TodoMVC-Lit-Complex-DOM | 16.6 | 14.8 | 1.12 | style +1.1、paint +0.7、DOM +0.5 | 0.95 |
| TodoMVC-Preact-Complex-DOM | 13.2 | 11.5 | 1.14 | JS +1.1、paint +1.1、box layout +0.7 | 1.00 |

其他 10 個 suite 各差 1.1 ms 以內或比 Chrome 快（Editor-TipTap 32.0 對 46.0 ms）。對沒有 PGO 的 Chromium 還比較慢的剩兩個：TodoMVC-JavaScript-ES6-Webpack-Complex-DOM（DOM +4.8、JS +3.1，`querySelector` 的 bloom filter 那一項）和 React-Stockcharts-SVG（box layout +4.8、JS +2.7）；TodoMVC-Svelte-Complex-DOM（1.06）、TodoMVC-WebComponents（1.01）、TodoMVC-Preact-Complex-DOM（1.00）差不多持平，2026-12-08 比它多的 paint（+0.9 到 +2.1）剩 0.9 以內。TodoMVC-jQuery 對它是 0.95，剩的是 GC +5.1、bindings +3.4（這個 suite 每次量的範圍很寬，machopo 是 77.7 到 97.4 ms）。

## 每一類最多的函式

- **文字**：machopo 最多的是 `InlineContent::new`（自己 4.5 ms）、建 fragment（`fragments_sharing`，4.4；比 2026-12-07 的 2.9 多的大半是逐 glyph 讀墨水範圍的迴圈，inline 在裡面，paint 照範圍跳過時要用）、`shape_with_line_breaks`（3.7）、斷行讀位置表（`Clusters::plain_stretch`，2.9）、算內容的寬度（`compute_content_widths`，2.4）、`InlineContent::break_lines`（2.0）、`shared_run`（1.3）、`shape_words`（1.3）。Chrome 是 HarfBuzz 的 shaping（`hb_ot_shape_internal` 2.3、GPOS 的 `PairPosFormat1_3::apply` 2.0、`hb_ot_map_t::apply` 1.2）、`ShapeResultView::ComputeInkBounds`（1.9）、斷行（`LazyLineBreakIterator::NextBreakablePosition` 1.5、ICU 1.4）、`ShapeResultView::PopulateRunInfoParts`（1.2）。
  - **Editor-TipTap**（文字 12.7 對 20.0 ms；對沒有 PGO 的 Chromium 是 23.5）：比 Chrome 少的大半是 shaping 的段落快取：第二個 iteration 起文件的文字和上一輪一樣，machopo 不重新 shaping，Chrome 每一輪都重做。第一次 shaping 一段文字的成本沒有另外和 Chrome 比。
  - **其他 19 個 suite**（合計 31.8 對 24.4 ms；對沒有 PGO 的 Chromium 是 31.1）：多最多的是 Perf-Dashboard（+2.2），其餘分散，各在 1 ms 以內。
- **JS**：兩邊最多的是同一批 JS 函式和 regexp。照「各類」的換算 machopo 各慢 1.2 到 1.5 倍，但那是換算造成的：直接比樣本數，JIT 的程式和 Chrome 持平（「JS 拆開」）。
- **style**：machopo 是收集規則（`Walk::collect_rule_blocks` 3.1 ms）、`querySelector`（`SelectorQuery::query_first` 2.8）、走樹（`Walk::restyle` 2.6、`restyle_element` 2.1）、selector 比對（`Compound::matches` 2.4、`match_compound` 2.1）、平行重算記下節點（`parallel::push_node_record` 1.6）、套用宣告（`css::properties::apply` 1.6）；Chrome 是收集規則（`ElementRuleCollector` 的兩個函式 2.6、2.1）、`SelectorChecker::MatchSelector`（2.1）、`SelectorQuery::QueryAll`（1.7）、`RecalcOwnStyle`（1.7）、`StyleResolver::ResolveStyle`（1.5）。
- **DOM**：machopo 是名稱的查找（`names::find_fixed`，4.5 ms）、屬性值的 intern（`intern_value`，4.4）、建節點（`Cx::node`，3.0）、`attribute_value_by_id`（2.9）、`attribute_changed`（2.4）、`append_new`（2.4）、找屬性的 slot（`AttributeSlots::of`，2.2）、`remove_noting`（2.0）；Chrome 是 `Element::RemovedFrom`（3.7）、`InsertedInto`（2.0）、`Document::NotifyChangeChildren`（1.4）、`ClassAttributeChanged`（1.3）、`ElementDataCache::CachedElementData`（1.2）。
- **bindings**：machopo 是 indexed getter 的 trampoline（1.5 ms）、字串快取的登記（`StringCache::insert`，1.3）、method 的 trampoline（各 0.7 到 1.1）、indexed getter 給節點 wrapper（`finish_node`，0.9）、canvas 2D 的一個 method（0.9）、overload 的分派（0.9）；Chrome 是 `V8DOMWrapper::CreateWrapper`（0.7 ms），其餘都在 0.4 ms 以內。
- **box layout**：machopo 是 taffy 的 flexbox（`compute_flexbox_layout`，自己 7.7 ms；2026-12-07 是 6.1，之間 taffy 升到 0.16.1，沒有分開量）、`BoxTree::fragment`（5.8）、`release`（4.2）、`lay_out_box`（3.6）、taffy 的 block（2.7）、`collect`（2.3）、`set_content`（2.1）、SVG 的排版（`SourceNode::lay_out`，1.8）；Chrome 是 `BlockLayoutAlgorithm::Layout`（1.9）、`PhysicalBoxFragment::Create`（1.3）、`FlexLayoutAlgorithm::LayoutInternal`（1.0）、`ComputeBlockSizeForFragmentInternal`（1.0）、`BlockNode::Layout`（1.0），其餘每個都在 1 ms 以下。照有 PGO 的時間換算差的 8.7 ms 大半在三個 suite（對沒有 PGO 的 Chromium 只有 React-Stockcharts-SVG 比較多）：
  - **React-Stockcharts-SVG**（+5.1；對 Chromium +4.8）：`<svg>` 的內容有變動就整棵重抓、重排，2026-12-07 量的 SVG 的部分是 6.8 對 Chrome 的 2.1 ms。
  - **NewsSite-Nuxt**（+4.0；對 Chromium +0.5）和 **NewsSite-Next**（+1.7；對 Chromium −5.3）：2026-12-07 查的，排版的樣本有六成在 6 到 8 層深的 flexbox 裡，同一個 flex 容器一次排版被量 6 到 13 次；Chrome 在這兩個 suite 算 min/max sizes 只花 0.8 和 0.5 ms。建 fragment、釋放盒子和排版之後的走訪合計已經比 Chrome 少。
- **paint**：machopo 是 `PrePaint::walk`（5.6 ms）、`PaintController::paint`（3.0，其中 2.1 是丟掉上一次的 `Subsequence`）、`Painter::stacking_context`（2.8）、`PrePaint::release`（2.6）、`PaintCache::moved`（1.6）、`background`（1.5）、`DisplayItemList::finalize`（1.4）、`stacking_children_counting::collect`（1.2）；Chrome 是 Skia 替文字量 glyph（`SkFontGetBoundsForGlyphs` 3.6、`SkFontGetGlyphWidthForHarfBuzz` 1.7，見「各類」）、`PaintPropertyTreeBuilder::UpdateForSelf`（3.1）、`FillPathWithPaint`（1.6）、`DrawingRecorder` 的解構（0.9）。
- **GC**：machopo 是 V8 的 scavenge（`Scavenger::ScavengeObject` 2.2 ms、`Scavenger::Process` 1.3、`TracedHandles::ProcessWeakYoungObjects` 1.1、`ComputeWeaknessForYoungObjects` 0.9）和 DOM heap 的配置（元素的資料 2.1、文字節點的資料 1.5、新 wrapper 的 `Boilerplate::instantiate` 1.3）；Chrome 是 `ScavengeObject`（1.3）、cppgc 取新的 page（1.2）、`ComputeWeaknessForYoungObjects`（1.0）、`Heap::IterateRoots`（0.8）。
- **HTML parse**：兩邊都是 fast path（`innerHTML`），machopo 的 `scan` 9.4 ms，Chrome 的 `ParseAttributes` 8.0 ms。

## 文字照階段分

文字一類和 Chrome 持平，裡面各階段不是。2026-12-07 另一次取樣（同一天、「各類」那次之前；之後文字的程式沒有變），照行內排版的階段分。算法和「各類」不同：樣本的 stack 在哪個階段裡就算那個階段，連它呼叫的配置、查樣式都算，所以合計和「各類」的文字對不上；兩邊照同一套規則分（machopo 照 `InlineContent::new`、`shape_with_line_breaks`、`content_widths`、`try_line`、`break_lines`；Blink 照 `InlineNode::PrepareLayout`／`ShapeText`、`ComputeMinMaxSizes`、`LineBreaker`、`InlineLayoutAlgorithm`）。這一次照「各類」的算法文字是 45.6 對 43.2 ms（+2.3），同一天另外兩次是 +0.2 和 −0.1：取樣之間就有這個幅度，下面 1 ms 上下的差不要當真。

每個 iteration 的 ms，20 個 suite 合計：

| 階段 | machopo | Chrome | 差 |
| --- | ---: | ---: | ---: |
| 準備內容裡其他的（建 span、item、配置） | 約 4.7 | 0.3 | 約 +4.4 |
| shaping 周邊（查快取、把字接回段落） | 6.7 | 3.0 | +3.7 |
| 建行（行、fragment） | 9.7 | 6.7 | +3.0 |
| 單行文字（canvas、UI） | 1.8 | — | +1.8 |
| 字型和 metrics | 2.2 | 0.9 | +1.3 |
| 收集（收合空白、bidi 控制字元） | 約 1.7 | 1.1 | 約 +0.6 |
| 分析 | 0.9 | 4.2 | −3.3 |
| 量內容寬度 | 3.2 | 6.8 | −3.6 |
| 斷行 | 6.6 | 12.2 | −5.6 |
| shaping 的函式庫（harfrust／HarfBuzz） | 2.1 | 14.0 | −11.9 |

- **「收集」和「準備內容裡其他的」是估的**：收合空白被 inline 進 `InlineContent::new`，照規則分出來是收集 0.2、其他 6.2；用那個函式自己的樣本重新分過（只有 107 個樣本），所以這兩格是粗略的。
- **不能比的兩項**：Chrome 的單行文字算在 canvas 一類；Chrome 另有 16.5 ms 是 SVG 的文字、`LayoutText` 的 DOM 操作和算 style 時的字型，machopo 對應的是 2.2 ms，沒有放進表裡。
- **真正的排版工作（分析、shaping、斷行、量寬度）machopo 都比 Chrome 快**；shaping 連同周邊是 8.8 對 17.0 ms。多的是每份行內內容的固定成本和快取本身的開銷：
  - **準備內容的固定成本**（約 +4.4，Chrome 幾乎是零）：`InlineContent::new` 扣掉收合空白後自己約 1.4 ms，其餘零散：`TextContext::font` 0.56、配置約 0.7、字型描述的雜湊 0.27。
  - **shaping 周邊**（+3.7）：查段落快取時比對文字的 `memcmp` 1.1 ms、比對樣式的 `RunStyle::is` 0.73 ms；以字為單位的那一套（`shape_words`、`append_word`、`records_of`、判斷 shaping 會不會跨過空白）合計約 2.4 ms。這是快取的代價，不是落後。
  - **建行**（+3.0）：`break_lines` 自己 1.85 ms，四分之三在行結束時把斷好的行轉成排好的行，最大的一塊是搬動 `LaidOutLine`；`fragments_sharing` 1.44 ms（四成在收集 inline box 的 fragment）；建 fragment 時每次重新從字型檔讀表（`FontRef::table_data`、`FileRef::new` 等合計約 0.6 ms）；配置和 `memmove` 約 1.5 ms。
  - **字型和 metrics**（+1.3）：最大的是 `ServedFonts::prepare_text` 0.5 ms。
- **照 suite**，比 Chrome 多最多的階段：Editor-TipTap 是準備內容 +1.5、shaping 周邊 +0.8、字型 +0.5；Perf-Dashboard 是單行文字 +1.2、準備內容 +0.9；NewsSite-Next 是準備內容 +0.7、shaping 周邊 +0.6；NewsSite-Nuxt 是建行 +0.6、shaping 周邊 +0.5。

## JS 拆開：和同一版 V8 的 Chrome 直接比

2026-12-07 的取樣，三個瀏覽器在同一台機器上各跑 20 個 suite、各 5 個 iteration：machopo（V8 15.2.124.1）、Chrome for Testing 152（V8 15.2.124.21，同一個分支）、Fedora 的 Chromium 158（V8 15.8）。這一節不用「各類」的換算：Chrome for Testing 沒有符號，但 V8 會自己報 JIT 程式的名字，所以只看樣本落在哪（leaf）和它離最近的 JS 函式幾層，直接比樣本數，再各自用自己的總時間換成每個 iteration 的 ms。machopo 這一側拿掉了取樣本身的樣本（734 個，V8 寫 perf map 和 trace）；Chrome for Testing 的分不出來（照 Fedora 那一份約 190 個，1%），留在裡面。

| 樣本在哪 | machopo | Chrome for Testing 152 | 差 |
| --- | ---: | ---: | ---: |
| JIT 編出來的 JS 程式和 regexp | 64.1 | 60.0 | +4.1 |
| JS 直接呼叫的 builtin（inline cache、`Call*`、字串…） | 122.6 | 108.7 | +13.9 |
| builtin 再呼叫一兩層 | 45.8 | 48.9 | −3.1 |
| 從 JS 呼叫下去更深的 | 384.5 | 304.3 | +80.2 |
| 不在 JS 底下的（frame 裡的 style、layout、paint、parse…） | 143.2 | 150.5 | −7.3 |
| 合計 | 760.2 | 672.4 | +87.8 |

- **JIT 的程式和 builtin 幾乎持平**：前三列合計 232.5 對 217.6 ms（+15）；不換算、直接比樣本數是 5611 對 5532 個（多 1.4%，約 3 ms）。換成 ms 的差比較大，是因為取樣讓兩個瀏覽器各自變慢的幅度不同，真正的差在 3 到 15 ms 之間。照 tier（ms）：解譯器 2.4 對 2.5、baseline 19.4 對 15.0、Maglev 27.7 對 29.7、TurboFan 7.1 對 7.8、regexp 5.6 對 3.9。machopo 在 baseline 多一點、在 Maglev 和 TurboFan 少一點：沒有停在比較低的 tier。第二列在 machopo 這一側 98% 是 builtin，Chrome 那一側沒有名字，用同樣的定義數。
- **差距幾乎都在第四列**。machopo 的 384.5 ms 照「各類」的規則分：V8 自己的 C++ runtime 92（編譯和 tier-up 28、物件和陣列和屬性的 runtime 22、IC miss 15、`JSON.parse` 和 `stringify` 13、字串 10）、DOM 89、box layout 39、style 34、文字 33（這三類是 JS 讀尺寸時強制做的，和 runner 在計時的區間裡強制的 layout）、GC 29、HTML parse 18（`innerHTML`）、bindings 12、V8 API 11、paint 6、其他 22。Chrome for Testing 那一側只有合計的 304.3，沒有符號分不開。
- **和沒有 Google 的 PGO 的 Chromium 比**（Fedora 的 158，有符號，照「各類」的規則分，直接比樣本數）：JS 一類 7446 對 7349 個樣本（1.01）：builtin 0.99、V8 的 C++ 1.04、Maglev 的程式 0.98、baseline 1.07。machopo 跑 JS 花的 CPU 和它一樣。第四列裡同樣直接比：V8 的 C++ runtime 2221 對 2109、DOM 2156 對 1852、GC 700 對 401、bindings 289 對 78；box layout 936 對 1235、style 831 對 995、文字 797 對 976、paint 134 對 420。
- **所以「各類」的 JS +60 ms 是高估**。那張表的 Chrome 一側是 Fedora 的比例乘上 Chrome for Testing 的時間，等於假設 Google 的 build 讓每一類都快同樣的倍數；JIT 的程式和 builtin 其實沒有變快，變快的是 C++。JS 一類真正的差是上面的 3 到 15 ms，加上 V8 的 C++ runtime 那一部分（上限是 Google 的 build 在約 92 ms 上能省的，沒有直接量到）；表上算給 JS 的其餘部分，實際在 C++ 那幾類（DOM、GC、bindings…），它們真正的差比表上大。合計的差是直接量的，不受影響。
- 試過替 V8 的 builtin 加 profile（照 Chrome 的 builtins PGO：Google 照 V8 版本公開的 profile，在沒開 sandbox 的 build 上對得上 905 個 builtin 裡的 703 個，把對不上的濾掉之後交給 `mksnapshot`）：20 個 suite 合計 760.2 → 755.0 ms，幾何平均 −0.3%，沒有一個 suite 兩邊的範圍分得開，沒有採用。

## paint 照階段分

**（2026-12-10，對沒有 PGO 的 Chromium 158，各用自己的時間）照階段算（一個階段底下的樣本都算它的，連同它呼叫的配置和複製；取樣本身的不算），layout 之後的工作 machopo 約 34 對 55 ms：pre-paint 不到它的三分之一，記錄 display item 和分 layer 也比較少。**

| 階段（ms） | machopo | Chromium | 2026-12-08 的 machopo |
| --- | ---: | ---: | ---: |
| pre-paint（Chromium 連同它之前更新 `PaintLayer` 旗標的那一步 9.0） | 7.2 | 23.3 | 7.2 |
| 記錄 display item（`PaintController::paint` 對 `LocalFrameView::PaintTree`） | 16.7 | 20.2 | 26.5 |
| 分 layer、raster invalidation（`PaintArtifactCompositor` 的 update） | 6.7 | 7.3 | 10.5 |
| scroll hit test 和 frame 歸屬的區域 | 1.4 | 0.7（在上一列裡） | 2.6 |
| 一個 frame 裡的其他 | 1.9 | 4.0 | 1.5 |
| 合計 | 33.9 | 54.7 | 48.3 |

- **記錄少了 10 ms**：2026-12-08 的取樣之後數過，machopo 那時每次 paint 記錄整份文件，Chromium 只記錄看得到的，TodoMVC 類每個 iteration 新記錄的 item 是它的 6 到 15 倍。照 Blink 的 cull rect 改成只記錄看得到的範圍（使用者捲不動的容器照它的 clip 裁；捲得動的容器和 viewport 記錄可見範圍往外 4000 px，捲得夠遠才重新 paint；一個 block 裡的行也照範圍跳過）之後，新記錄的 item 合計 21585 → 9193（Chromium 7483）。樣本最裡面的函式：`text_run` 2.7 → 0.6、`background` 2.6 → 1.1、`memmove` 1.9 → 0.8。
- **剩下的 16.7 ms** 分散：`stacking_context` 1.8、`PaintCache::moved` 1.5、`stacking_children::collect` 1.1、`background` 1.1，其餘每個函式不到 1；丟掉上一次的 `Subsequence` 2.1（和之前一樣）；判斷 cull rect 本身 0.8。
- **分 layer 少了 4 ms**：有變的 layer 整份重建 display list 3.1（之前 4.5；其中 `DisplayItemList::finalize` 建 R-tree 1.4，之前 2.3）、raster invalidation 2.0（之前 3.35；現在在整個 layer 裡照 item 的 id 對新舊 item，Blink 的 `DisplayItemRasterInvalidator` 也是）、丟掉上一次的 0.5。記錄得少，有變的 layer 裡的 item 也少。從快取整塊搬來的 chunk 兩邊都不逐項比（Blink 的 `is_moved_from_cached_subsequence`）。
- **區域的 1.4 ms**：`frame_attribution_region` 2.0 → 0.9（Speedometer 的 suite 在 iframe 裡，每次 paint 都走一遍 hit test chunk；hit test 的 chunk 也只記錄看得到的）、`main_thread_scroll_hit_test_region` 0.6。Blink 的區域是每個 layer 走一遍自己的 chunk（`LayerPropertiesUpdater::Update`），「有沒有被蓋住」在 compositor thread 收到捲動時才判斷（`InputHandler::IsInitialScrollHitTestReliable`），不在 main thread 預先算。
- **一個 frame 裡的其他**：machopo 是 `FrameView::paint` 自己 0.5、替捲動的 layer 複製一份沒捲動的 pre-paint 0.3、捲動的容器記錄到哪裡 0.2；Chromium 是 anchor 元素的統計 1.2、動畫 0.9。
- **Chromium 這一側和 2026-12-08 是同一個 binary**，合計 57.5 → 54.7：兩次取樣之間的起伏約 5%。
- **2026-12-08 稍早這一節合計是 60 對 58 ms**，區域那兩趟 10.9 ms：TodoMVC 的頁每個 todo 項目裡有一個 `overflow: hidden`、內容溢出的小盒子，那時有東西可捲的容器都成為 layer，一頁就有一百個，`covered_scrollers` 對每個是 layer 的容器走它之後的每個 chunk。改成只有使用者捲得動的成為 layer（Chromium、WebKit 和 Firefox 的規則）之後，這一趟 8.9 → 0.6、分 layer 13.2 → 10.5。
- `elementFromPoint` 要的 pre-paint 和 hit test 另外有 5 ms 左右（2026-12-08；Chromium 在這裡還做了 18.5 的 style 和 layout），不在表裡。

## GC

**2026-12-08 重新取樣（對沒有 PGO 的 Chromium 158，各用自己的時間）是 26.5 對 19.7 ms；回收本身持平，差的是算在這一類的 DOM 配置。** 這一段以下是更早的。

- **取樣照樣本最裡面的函式分**（main thread、計時區間，ms）：V8 的 scavenge 7.8 對 6.2，V8 的其他 4.2 對 4.5，V8 的 marking 和 mark-compact 1.3 對 2.5，traced 和 global handle 1.2 對 0.8；DOM heap 這一側 machopo 是配置 7.4（`alloc_at` 配文字節點的資料 2.2、元素的資料 1.7、屬性的清單 1.3、`<input>` 的狀態 0.5）、wrapper 的建立和拆開 2.4、elise 的 marking 和 sweep 2.2，Chromium 的 cppgc 合計 5.6（它的配置 inline 在 Blink 裡、算在 DOM）。差距集中在 TodoMVC-jQuery（9.8 對 4.3）。
- **V8 自己的紀錄**（`--trace-gc-nvp`，每個 suite 一頁、5 個 iteration，整頁從載入算起，每個 iteration、20 個 suite 合計）：scavenge machopo 48.2 次、停頓合計 33.8 ms，Chromium 75.4 次、36.2 ms；machopo 每次比較長（675 對 459 µs）、次數比較少，因為新生代長得比較大（最常見的 semi-space 是 4 MiB，Chromium 是 2 MiB）。新生代配置的量一樣（204 對 198 MB），machopo 活過 scavenge 的比較多：複製 31.8 對 25.4 MB，升到老生代 25.0 對 20.0 MB。Chromium 的 75.4 次裡有 10.4 次是 iframe 移除之後 V8 自己排的（`idle context disposal`：embedder 呼叫 `ContextDisposedNotification` 時 V8 貼一個做 scavenge 的 task），落在兩個 iteration 之間；machopo 不呼叫它。
- **多活下來的是建 realm 留下的垃圾**：一個空的 iframe，machopo 在新生代配置約 440 KB、其中約 300 KB 活過 scavenge 再升到老生代，Chromium 配置約 190 KB、活下來 5 KB（另外有約 200 KB 一開始就在老生代）。活著的 realm 本身 machopo 比較小（V8 的物件 142 對 206 KB）。多出來的是 descriptor array：`v8::Context::New` 把 global 的 template 先實體化成一個暫時的一般物件（`Genesis::ConfigureApiObject`），每加一個 accessor 換一次 map，再把屬性搬到 global 上；每個 realm 留下約 360 KB 死掉的 descriptor array，被還沒回收的舊 map（在老生代）指著，所以活過兩次 scavenge。Speedometer 每個 suite 的每個 iteration 建一個 iframe，20 個合計和上面多複製的量相當（每個 iteration 多 11 MB，兩成）；換成時間估計是計時區間裡 1 到 2 ms（沒有另外量）。建一個空的 iframe 再移除 machopo 0.61 ms（建 realm 佔約八成）、Chromium 1.70 ms，時間本身不是差距。
- **full GC machopo 比較多**（每個 iteration 1.4 對 0.6 次，停頓 3.8 對 1.5 ms，一半在 TodoMVC-jQuery）：這樣量時每個 suite 的頁都不到 7 秒，Chromium 整段都在 V8 的 loading 狀態（用量超過上限一個 margin 才開始 marking：它開始 full GC 時的用量是 101 到 115 MB，上限是 64 MiB 的 1.5 倍），machopo 不呼叫 `SetIsLoading`。jQuery 的第一次 full GC 之後 machopo 的上限降到 20 MB，71 ms 之後又做一次、只收回四分之一（停頓 4.3 ms）；Chromium 那時的上限是 55 MB（它的 V8 比較新，這個差別沒有查原因）。
- **字串快取的 weak handle**：machopo 每次 scavenge 有約 330 個年輕的 weak `v8::Global` 死掉（`scavenge.weak_global_handles.process` 每次 68 對 40 µs），Chromium 是 0：Blink 的字串是 external string，V8 直接配置在老生代，快取的 weak handle 不年輕。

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

依 2026-12-05 取樣時估計的影響排，各項括號裡的差也是那時的（2026-12-10 的在「各類」：直接和沒有 PGO 的 Chromium 比，machopo 比較多的只剩 bindings 加 V8 API +8、GC +9、JS +10（1.03 倍）；DOM 持平，文字、style、box layout、HTML parse、paint 都比它少）。GC、bindings、JS 的設定、DOM、style、paint 各做過一到兩輪，文字三輪，box layout 一輪：

1. **文字**（2026-12-05 取樣的時候 +114 ms，TipTap 一個 suite +72；做過三輪，2026-12-07 兩邊重新取樣是 45.4 對 45.2 ms，+0.2；2026-12-10 是 44.5 對 44.4，對沒有 PGO 的 Chromium 0.82 倍）：慢的不在 shaping 本身，在它外面的事。第一輪：段落 cache 命中時不分析；Linux 上 Liberation Sans（Arial、Helvetica 對到的）能以字為單位 shaping，字詞 cache 用得上；簡單的文字分析時不查 emoji、script、grapheme 的表；找第一個可用字型的結果留著。第二輪：字詞 cache 裡的字接回一段變便宜；簡單的文字一趟分析完；字型的 metrics 和 shaping 的樣式留著不重建；分析和 shaping 的結果不存每個字元、每個 cluster 一筆的紀錄，斷行讀累計位置的表（`architecture.md` 的對照表）。第三輪：shaping 的段落 cache 滿了不整個清空（分兩代）；一份字型描述對到一個解析好的字型、每個 span 只查一張表；文字先用第一個字型 shaping、缺 glyph 的才問別的字型；文字的 item 是一段樣式、一行裡一個 item 一片 fragment；收集文字時原樣留下的一句拿一次。Editor-TipTap 118.5 → 34 ms（對 Chrome 0.76 倍），20 個 suite 的幾何平均 1.38 → 1.18（其中也有 style 的兩輪）。剩下的：
   - 2026-12-10 的取樣裡比 Chrome 多的（照有 PGO 的時間換算）：Perf-Dashboard +2.2，其餘各在 1 ms 以內；Editor-TipTap 少 7.3。Charts-chartjs 的 canvas 文字在 2026-12-07 是 +2.3，之後 `measureText` 改查 layout 量墨水範圍用的同一份 glyph 範圍，不再每次讀字型的外框，現在是 +0.3。machopo 最多的函式在「每一類最多的函式」，照階段分的（2026-12-07）在「文字照階段分」。
   - 照階段看還能省的三件（合計約 5 到 6 ms，文字的一成多）：字型的表不要每次重讀（一個解析好的字型留著它的表的位置；`table_data` 在文字一類合計 2.5 ms，橫跨建行、單行文字和 shaping）；建行時 `LaidOutLine` 就地建、不搬動；準備內容時少配置（`InlineContent::new` 裡幾個暫時的陣列）。
   - 量 max-content 寬度每一段查一次位置表（TipTap 約 0.9 ms）：在一段裡累計就不必查。
   - blink_perf 上原本慢的兩種（2026-12-06 量的）都處理過：Latin 的長文（`layout/latin-ebook`，那時 2.0 倍）慢在選字型，不是沒走字詞 cache，改成先 shaping 再看缺什麼之後是 42.1 ms（2026-12-07；Chrome 是 42.5 ms，同一輪工作裡量的）；一個字一個 run 的文字（`layout/hindi-line-layout`，那時 1.75 倍）現在一個 item 一片 fragment，之後沒有重新對 Chrome 量。一個字型缺的字很多、每兩三個字換一次 script 的文字（`layout/japanese-kokoro-insert`）有兩成的時間在逐個 cluster 找 fallback 的字型（`cluster_coverage`），Blink 是把整個缺的範圍交給下一個字型。
   - canvas 的 `measureText`：原本每次把每個 glyph 的外框讀一遍算墨水的範圍（2026-12-05 的取樣 6 對 0.4 ms），現在查 layout 也用的、每個字型每個大小留著的 glyph 範圍。
   - 一次修改之後重新收集行內內容的 block，用計數量過：TipTap 以外的 19 個 suite 裡 55% 的文字是「新的 block、文字看過」（framework 重做 DOM），段落 cache 幾乎都命中；同一個 block 只改了一部分文字的不到 1%。TipTap 的兩步都把整份文件（244 KB）重新 shaping（一步換新的 DOM，一步全選改粗體），Chrome 也是。所以 Blink 在 block 上沿用沒變的 item 的 `ShapeResult` 那一套，在這裡幾乎用不到。
   - 斷行做的次數比收集的多：TipTap 的每一段都被問內容寬度是 `body`（flex）要 item 的 min-content 寬度，Chrome 也算；寬度不由內容決定的 box 真的排版時不再先算內容寬度；NewsSite 的重斷行是 flex 的 item 在兩個寬度各排一次，taffy 為什麼這樣還沒查。
2. **JS**（2026-12-05 估 +65 ms，高估）：2026-12-07 和同一版 V8 的 Chrome 直接比，JIT 的程式和 builtin 合計只多 3 到 15 ms，各 tier 的比例也一樣（「JS 拆開」）。剩下能差的只有 V8 自己的 C++ runtime（machopo 約 100 ms），那是 build 的差別（Chrome 的 C++ 有 PGO）。替 builtin 加 profile 試過，沒有效果。
3. **DOM 和 bindings**（合計 +57 ms）：binding 每次呼叫剩下的固定成本是進出 callback 存的暫存器、型別的 tag 不是編譯期的常數（這兩項要改 `elise` 才拿得掉：熱的路中間有型別的登記和標記中的檢查兩個會回來的呼叫）、unwrap 比 tag（Blink 現在的 `ToWrappableUnsafe` 也比 tag 的範圍，不是差距）、cage 的檢查、`read_weak` 的 barrier。DOM 那一側：照 id 查屬性（`attribute_value_by_id`）、插入時的連結、名稱的查找（每次呼叫用名稱的文字查固定名稱表）、`cssText`、`innerHTML` 的序列化、`style` 的宣告的解析、`matches` 的 selector、`textContent`（blink_perf 上各是 Chrome 的 1.7 到 3.2 倍）。**DOM 的資料怎麼配置也在這裡**：取樣算在 GC 的約 10 ms 是配置，那時屬性的清單（`HeapVector` 和它的 store）每次兩個物件、每個屬性再一個，文字節點是節點和資料各一次 `alloc_at`。
   - 這次取樣之後做了設定 `innerHTML` 時的建樹：parser 的 fast path 在 fragment 裡只接指標、插入的步驟等接上目標時跑一次；一個元素的屬性放在一個物件裡（8 個以內 slot 在物件裡，Blink 的屬性存在元素的陣列裡）；input 的表單關聯用到才建；掃描時每段文字和屬性值只看一趟；插入和移除時表單的步驟只走子樹一趟、連上文件的步驟只對可能有事要做的節點呼叫。machopo 前後互比，設定 `innerHTML` 底下的樣本少 29%（從沒有 PGO 的 Chromium 的 1.2 倍到 0.82 倍：解析加建樹 0.99、換掉舊的子節點 0.53），TodoMVC-jQuery 快 16%，20 個 suite 的幾何平均 −1.5%。`innerHTML` 剩下比 Chromium 多的在建元素本身（每個屬性的 `attribute_changed`、`make_element`、屬性值的 intern）；文字節點仍然是節點和資料兩個物件。
   - 2026-12-08 重新取樣，樣本數直接和沒有 PGO 的 Chromium 比（不經過換算；追平有 PGO 的 Chrome 大約要到它的 0.77 倍）。**兩類都已經接近它，剩下的差距分散，找不到便宜的結構性改善**：
     - binding 那一層要把 bindings 和 V8 API 兩類合起來比（Blink 的 callback 很薄，同一件工算在它呼叫的 V8 裡）：879 對 760 個樣本，1.16 倍，不是「各類」上 bindings 一列看起來的三倍多；差距分散在近兩百個函式裡，建 wrapper、字串、呼叫 script 三組已經比 Chromium 少。試過讓 indexed getter 給節點新的 wrapper 時不向 V8 要目前的 global：每個節點少約 125 條指令，取樣量不出來，步驟變複雜，沒有採用。
     - DOM 是 2191 對 2150；其中約 200 個樣本只是分類不同（canvas 2D 的 API 在 Chromium 算在 canvas，`querySelector` 算在 style），扣掉約 0.93 倍。照 JS 呼叫的 API 分，沒有哪一個明顯比 Chromium 多：設定 `innerHTML` 底下所有類別合計 1100 對 1311（0.84 倍），偏高的只有 `dispatchEvent`（71 對 41）和 `HTMLCollection[i]`（76 對 30）。
     - 這次取樣之後改掉的兩處（數字是改之前和改之後輪流各取樣三輪的中位數，10 個 iteration）：文件留著解析好的 URL、origin 是建文件時定下來的共用物件，同源檢查底下三個 suite 合計 137 → 4 個樣本，那三個 suite 的 cycle 少 2.5% 到 4.6%；collection 第一次被問就走完、存成清單，TodoMVC-jQuery 上走訪底下約 100 → 約 70 個樣本（Chromium 約 44），剩下的在把元素放進清單和每次索引的固定成本。
     - `querySelector` 在 TodoMVC-JavaScript-ES6-Webpack-Complex-DOM 上是 147 對 25 個樣本，來源是子樹 bloom filter 的運氣，不是每個元素的成本：兩邊的 filter 是同一個設計（32 bit、每個名字兩個 bit、class 和屬性名放在一起），那一頁有 261 個不同的名字，app 查的 `data-id` 在 Chromium 的 hash 下跳得掉大部分子樹、在 machopo 的 hash 下要比對 1749 個元素（約 20 µs 對 0.5–2.2 µs）；同一頁上也有反過來的名字，1000 個隨機的名字平均下來兩邊跳過的比例相當。machopo 存的 filter 和照規則重算的一致，換一個獨立的 hash 也沒有比較好。節點沒有空間放更寬的 filter。和 filter 無關、每個元素真的比較貴的只有 class 的比對：沒被跳過、整份走完時 31.7 對 18.3 µs（7143 個元素；比 tag 是 23.5 對 26、比屬性是 71.7 對 65），Speedometer 的取樣看不到，有頁面用得到時再看。
     - `input.value` 的 getter 是 32 對 6 個樣本（全部的 0.17%），setter 是 47 對 98，合起來已經比 Chromium 少。每次呼叫量到的：重複讀同一個值 43 對 19–26 ns（每次讀都 sanitize 出一個新字串再比對；三家在沒有換行時都不配置），新的值第一次讀約 610 對 300–400 ns（約九成花在字串快取的弱 handle 和它的 finalizer，建字串本身一成）。兩處都有量過的改法，在 Speedometer 上分不出來，沒有做。
     - 建元素的路上和 Chromium、WebKit、Firefox 都不一樣的三處，各做了丟掉不留的實驗（現在的版本和實驗版本輪流各取樣三輪，TodoMVC-jQuery 和 TodoMVC-JavaScript-ES6-Webpack-Complex-DOM 各 10 個 iteration，設定 `innerHTML` 底下的樣本的中位數），都沒有採用：
       - 屬性值只有 `id`、`class`、`name` 的做成共用字串（Firefox 只對二十幾個屬性名的值這樣做）：cycle +4.1%、指令持平。查表少了，各自配置和複製多出來的一樣多；attribute selector 的 `[a="b"]` 還要在位址不同時再比文字。
       - 常用的名稱直接比字面、不算 hash（三家的 fast path 都不算 hash：Chromium 和 WebKit 是照長度和字元分的 switch，Firefox 先比常用的字面值）：指令 −2.4%，cycle −1.5%、各輪的範圍重疊，約是兩個 suite 合計每個 iteration 0.2 ms。
       - 新節點配置時就帶著父節點和前一個兄弟、少寫兩個指標：指令 +2.5%。配置時填的指標也過同一個 write barrier（物件可能直接配在 old 區），不改 `elise` 省不到。
     - 沒有試的是字串和屬性的表示法：一個屬性在 machopo 是 40 bytes（字串是指標、長度、旗標三個 word，外面再一層借用檢查），三家都是 16 bytes（字串是一個指標，長度和 hash 在字串自己的 header）。要換掉 `DomString` 才量得到，而且一個 word 的計數字串要自己管記憶體，牽涉 `unsafe` 只在 `bindings` 和 `ipc` 的規則；照上面三個實驗，這條路上指令變少常常換不到時間，當成記憶體和結構的整理比較合理。
     - 查過、不值得做的：元素的資料（160 bytes）在 input 建立時就配，但算過樣式的元素本來都會配它，不是多配；元素之間共用屬性、「換行加空白」的字串表、文字的資料放在節點上，做建樹那一輪時試過或決定過，理由沒有變。
     - 要改 `elise` 才做得到的有三件，合起來估過再決定值不值得動它：callback 進出存的暫存器和型別的 tag（上面）、配置時填的指標不過 barrier。
4. **style**（2026-12-05 取樣 +31 ms，2026-11-10 是 +78；2026-12-06 接連完成資料模型／MPC partial hit／SVG hints 第一輪與統一 bytecode selector matcher／`StyleRecalcRoot`／`SelectorQuery`／Pass 1–2 解耦／按需 `FlatTree`＋`StylePool` 多核平行第二輪，macOS M4 Speedometer 兩輪合計幾何平均降約 5.5%；之後 Linux 的取樣，2026-12-10 對沒有 PGO 的 Chromium 是 60.4 對 75.1 ms（0.80 倍），照有 PGO 的時間換算持平，+0.1）：再下去的方向為 Lazy-Sync 持久 SoA＋規則級增量、Shadow DOM 內部平行化與 `:has()` 精細 invalidation。
5. **GC**（取樣 +28 ms，2026-11-10 是 +12；2026-12-10 對沒有 PGO 的 Chromium 是 +8.8）：多出來的大半是 V8 預先做的 scavenge 落在計時的區間裡，scheduler 已經把它排到其他到期的 task 之後（「GC」那一節），重量之後取樣是 33 對 16 ms（+17）；scavenge 每一次比 Chrome 長（平行的那一段、重設 traced handle）還沒查。已知剩下的小項（合計約 2 到 3 ms，都要改 rusty_v8 的 fork 的 C++、重編 V8）：重設被丟掉的 wrapper 的 root 不經過 Rust（約 1.5 ms）；字串快取的 weak global（約 0.5 ms）；照 Blink 告訴 V8 頁面正在載入（最多約 1 ms，記憶體的高峰變高）；拿掉空的 `CppHeap` 的開銷。
6. **box layout**（2026-12-05 取樣的時候 +20 ms；做過一輪，2026-12-07 是 +7，2026-12-10 是 +8.7，對沒有 PGO 的 Chromium −8.1）：scrollable overflow 存在 fragment 上、不每次重走整棵子樹；建 fragment 和釋放盒子時少配置。剩下的在兩處，都要從底層改，不是再找熱點：
   - **內容的大小（min-content、max-content）每個盒子算一次、存起來**：taffy 把量大小當成帶著各種可用空間的一般排版呼叫，巢狀的 flexbox 裡同一個容器被問很多次；Blink 每個盒子算一次 `MinMaxSizes`。上限量過，NewsSite 兩個 suite 各 3 到 5 ms。要改 taffy 的 fork 裡 flexbox 問 item 大小的方式。試過在 machopo 這一側讓「量出來的大小不看可用高度」的盒子共用快取（NewsSite 快 2% 到 4%），沒有採用：那是一條照 taffy 內部現在的行為寫的規則，之後每次動 layout 或更新 taffy 都要跟著維護，漏了是尺寸錯。
   - **SVG 的元素變成持久的、各自標 dirty 的物件**（Blink 的 `LayoutSVG*`），取代有變動就整棵重抓：抓來源、排版、畫都只做變了的部分。試過只在重排時沿用和上一次相同的節點（Stockcharts 快 3.4%），沒有採用：多一層逐節點比對的機制，只處理了三步裡的一步。
   - 2026-12-07 的取樣之後另外做了一件：每次 layout 之後找捲動容器原本走過整棵 fragment tree（`renderer` 的 `scroll::container_nodes`，取樣裡算在「other」，20 個 suite 合計自己 5.8 ms），改成只查有捲動過的容器。machopo 前後互比，20 個 suite 合計 764.1 → 757.4 ms（幾何平均 −1.0%）。
7. **paint**（2026-12-05 取樣 +19 ms；做過兩輪，2026-12-10 對沒有 PGO 的 Chromium 是 34.7 對 50.5 ms，照有 PGO 的時間換算也比較少，−5.7）：使用者捲不動的容器不再成為 layer；只記錄看得到的範圍（Blink 的 cull rect），新記錄的 item 和 Chromium 差不多。layout 之後的每個階段都比 Blink 少（「paint 照階段分」），還比它多的只剩小的 TodoMVC suite，各 1 ms 以內。剩下最大的幾項是記錄時丟掉上一次的 `Subsequence`（2.1 ms）、有變的 layer 整份重建 display list（3.1）和 raster invalidation（2.0），沒有單一的原因。

## 怎麼重做

1. `python3 scripts/bench.py speedometer`（整體的比值，也是換成 ms 用的兩邊的時間）。
2. `python3 scripts/bench.py speedometer --sample --iterations 5`（machopo 的樣本）和 `--sample --browser chrome --iterations 5`（Fedora 的 Chromium：`sudo dnf install chromium`、`sudo dnf debuginfo-install chromium`；debug repo 沒有裝著的那一版時，`debuginfod-find debuginfo <build id>` 從 Fedora 的 debuginfod 取，build id 用 `readelf -n` 讀，`perf` 會從它的 cache 找到），同一天跑：第二個跑完寫出 `target/bench/speedometer/categories.md`，「各類」「每個 suite」「每一類最多的函式」照它改寫（`benchmarks.md`）。crate 改名、加新的 crate 時先看 `scripts/bench/speedometer/categories.py` 的對照表認不認得：不認得的掉進「other」，那一類看起來就變少。
3. `python3 scripts/bench.py blink-perf --pages …`（上面的頁）。
4. `python3 scripts/bench.py blink-perf --gc --pages …`（「GC」那一節的五頁，加上 `bindings/insert-before.html`；`benchmarks.md`）。
5. 「JS 拆開」沒有現成的工具：`--sample --browser chrome --chrome-binary <Chrome for Testing 的 chrome>` 再取樣一次（先把 Fedora 那次的 `-chrome.folded` 另外存起來，會被蓋掉），三份 folded stack 各自數 leaf 是 `JS:`（第四個字元是 tier：`~` 解譯器、`^` baseline、`+` Maglev、`*` TurboFan）或 `RegExp` 的樣本，其餘照 leaf 和最近的 JS frame 之間隔幾個 frame 分。
6. 「文字照階段分」沒有現成的工具：從第 2 步留下的 folded stack（`target/bench/speedometer/sample/` 的 `<suite>-machopo.folded` 和 `-chrome.folded`），把文字一類的樣本照那一節列的函式分（stack 上最外層碰到的那一個階段）。

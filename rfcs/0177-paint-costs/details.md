# RFC 0177 的細節：paint 這一側的成本

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 取樣（2026-12-08）

- machopo 是 `main` 的 `d3285596`；Chromium 是 Fedora 的 Chromium 158（沒有 PGO）。`bench.py speedometer --sample`：20 個 suite 各 5 個 iteration，`perf` 每一百萬個 cycle 一個樣本，只算計時區間裡 renderer 的 main thread，各乘自己的時間。
- 「照階段」：一個樣本的 stack 上有那個階段的函式就算它的（inclusive），所以連同它呼叫的配置、複製和釋放；和「各類」照最裡面的函式所在的 crate 分不同。

machopo 的 `update_lifecycle_and_layers` 85.9 ms：

| | ms |
| --- | ---: |
| style、box tree、layout | 24.7 |
| `update_pre_paint`（另有 4.15 是 `elementFromPoint` 逼出來的，不在這 85.9 裡） | 7.1 |
| `PaintController::paint`（`Painter` 23.5、丟掉上一次的 `Subsequence` 和 `BoxFragment` 2.2） | 26.3 |
| `PaintArtifactCompositor::update`（`chunks_to_display_list` 4.6 其中 R-tree 的排序 1.7、`PaintedLayer::painted` 3.6、`invalidation` 1.1、釋放約 1.1） | 13.2 |
| `main_thread_scroll_hit_test_region` | 8.9 |
| `frame_attribution_region` | 2.0 |
| 其他 | 2.6 |

Chromium 的 `RequestMainFrameUpdate` 136.3 ms：style 和 layout 81.6；`PrePaintTreeWalk` 13.4；`PaintLayer::UpdateDescendantDependentFlags` 等 11.1；`RunPaintLifecyclePhase` 29.4（`PaintTree` 20.4、`PaintArtifactCompositor::Update` 7.7：`LayerizeGroup` 3.15、`UpdateCompositedLayer` 3.14、`PaintChunksToCcLayer::ConvertInto` 1.04、`UpdateLayerProperties` 0.52）；`UpdateLayers` 1.6；`DidBeginMainFrame` 2.8；`WillCommit` 28.6 是 canvas 的 flush。

區域那兩趟照 suite（ms，`main_thread_scroll_hit_test_region` 加 `frame_attribution_region`）：TodoMVC-WebComponents 3.0～4.2、TodoMVC-Vue 2.2～3.3、NewsSite-Next 1.0～2.1、NewsSite-Nuxt 1.0～2.1、TodoMVC-Preact-Complex-DOM 0.6～1.6，其餘分散。最裡面的函式：`covered_scrollers` 的 closure 2.65、函式本身 2.11、`PropertyTrees::clip_chain` 1.08、`frame_attribution_region` 1.01、配置和釋放約 2。

## 區域那一趟的輸入

2026-12-08 實際跑的：在 `main_thread_scroll_hit_test_region` 開頭暫時印出輸入的大小，各跑一個 iteration（印完還原）。suite 的 iframe 的 frame 最大的那幾次 paint：

| suite | scroll node | 是 layer 的 | hit test chunk | rect | transform node | clip node |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| TodoMVC-WebComponents | 205 | 102 | 517 | 869 | 213 | 408 |
| TodoMVC-Vue | 104 | 101 | 411 | 857 | 109 | 305 |

- 是 layer 的容器：第一個是 iframe 的 viewport（800×600，內容高 6394，使用者捲得動）；其餘在 TodoMVC-WebComponents 是 1×1、內容 109.7×19.6 的盒子，在 TodoMVC-Vue 是 76×31、內容 234.7×58.8 的盒子，每個 todo 項目一個。
- 同一個 suite 裡其他幾次 paint（清單是空的時候）只有 0～1 個 layer、8～12 個 chunk。

## 實驗

2026-12-08：`composited_scrollers` 的條件暫時換成「某個軸使用者可以捲而且那個軸有東西可捲」（一行；量完還原，diff 沒有留在 repo 裡）。`bench.py speedometer --trace`，四個 suite 各 5 個 iteration，計時區間裡 main thread 上每個 slice 自己的時間（ms／iteration）；改之後量了兩次：

| suite | 區域（改之前／之後） | `PaintArtifactCompositor::Update` | paint 整個階段 |
| --- | --- | --- | --- |
| TodoMVC-WebComponents | 3.12／0.01、0.02 | 1.30／0.82、0.69 | 6.1／2.5、2.2 |
| TodoMVC-Vue | 2.17／0.01、0.01 | 0.99／1.73、0.53 | 4.7／3.2、2.0 |
| TodoMVC-Preact-Complex-DOM | 0.24／0.06、0.06 | 0.76／0.91、0.71 | 2.8／3.0、2.7 |
| NewsSite-Next | 0.85／0.02、0.03 | 1.10／0.75、0.73 | 6.8／5.8、5.5 |
| 合計 | 6.38／0.10、0.12 | 4.15／4.21、2.66 | 20.5／14.6、12.4 |

- TodoMVC-Vue 第一次的 1.73 第二次沒有再出現；5 個 iteration 的一次量測，單一格的雜訊有這麼大，看合計和兩次的方向。
- `frame_attribution_region`、`Paint`、`PrePaint` 的 slice 沒有變。
- 這是 trace 的 slice 的時間，不是取樣；改之前只量了一次。整個 benchmark 的數字要等實作之後整套跑。照取樣的 10.9 ms 和這四個 suite 佔其中約 6.4 推：全部 20 個 suite 約省 9～12 ms／iteration（全部約 740 ms 的 1.2～1.6%）。這是推的。
- compositor thread 和 Viz 那一側（少約兩百個 layer 的 tile 和 quad）沒有量。

實驗的規則下跑測試：`paint` 只有這幾個失敗（`child_frames::a_child_frames_canvas_is_cut_by_its_clips`、`layerize::a_sticky_box_the_compositor_moves_is_a_layer`、`layerize::the_documents_layer_stays_first_out_of_an_effect_handed`：都拿 `overflow: hidden` 的容器當「是 layer 的容器」）；`renderer`、`compositor`、`browser`、`shell` 全部通過。情境、reftest 和 WPT 沒有跑。

## 第 1 段做完之後的 trace

2026-12-08：同樣的四個 suite 各 5 個 iteration，`bench.py speedometer --trace`，改之前一次（和「實驗」的同一次）、做完之後兩次（ms／iteration，slice 自己的時間）：

| suite | 區域（之前／之後） | `PaintArtifactCompositor::Update` | paint 整個階段 |
| --- | --- | --- | --- |
| TodoMVC-WebComponents | 3.12／0.01、0.01 | 1.30／0.64、0.70 | 6.1／2.1、2.2 |
| TodoMVC-Vue | 2.17／0.01、0.01 | 0.99／0.55、0.56 | 4.7／2.0、2.1 |
| TodoMVC-Preact-Complex-DOM | 0.24／0.06、0.06 | 0.76／0.73、0.74 | 2.8／2.6、2.7 |
| NewsSite-Next | 0.85／0.02、0.02 | 1.10／0.74、0.76 | 6.8／5.5、5.7 |
| 合計 | 6.38／0.10、0.10 | 4.15／2.66、2.76 | 20.4／12.2、12.7 |

`frame_attribution_region`（合計 0.48／0.54、0.54）、`Paint`、`PrePaint` 的 slice 沒有變。

## 第 1 段做完之後重新取樣

2026-12-08，machopo 是 `0177` 的 `57d47f22`：`bench.py speedometer --browser machopo`（時間）之後 `bench.py speedometer --sample --iterations 5`（樣本）；Chromium 的樣本和時間是同一天稍早的那一份。兩次的時間各只量了一輪。

| | 改之前 | 改之後 | Chromium |
| --- | ---: | ---: | ---: |
| 全部（ms／iteration，20 個 suite 相加） | 729.8 | 711.1 | 832.2 |
| 各 suite 對 Chromium 的比值的幾何平均 | 0.924 | 0.895 | |
| paint 這一類（照最裡面的函式分） | 56.4 | 47.0 | 48.0 |

照階段（一個階段底下的樣本都算它的）：

| 階段（ms） | 改之前 | 改之後 | Chromium |
| --- | ---: | ---: | ---: |
| 整個 lifecycle 的更新（連同 style 和 layout） | 85.9 | 73.8 | |
| pre-paint | 7.1 | 7.2 | 24.5 |
| 記錄 display item | 26.3 | 26.5 | 20.4 |
| 分 layer、raster invalidation | 13.2 | 10.5 | 7.7 |
| scroll hit test 的區域 | 8.9 | 0.6 | 0.5（兩種區域合計） |
| frame 歸屬的區域 | 2.0 | 2.0 | |
| 一個 frame 裡的其他 | 2.6 | 1.5 | 4.4 |
| layout 之後合計 | 60.1 | 48.3 | 57.5 |

剩下的：

- 分 layer 的 10.5：`PendingLayer::display_list` 4.5（其中 `DisplayItemList::finalize` 2.3、`push` 0.6、`PaintOp::clone` 0.4）、`PaintedLayer::painted` 2.3、`invalidation` 1.05、釋放上一次的 0.8、`layerize_with` 0.6。
- 記錄的 26.5，照最裡面的函式：`Painter::text_run` 2.7、`background` 2.6、`memmove` 1.9、`stacking_context` 1.8、`stacking_children::collect` 1.2、`PaintCache::moved` 1.1、`contents` 0.9，其餘每個不到 0.7；丟掉上一次的 `Subsequence` 2.1。
- frame 歸屬的 2.0 分散在每個 TodoMVC suite（各 0.1～0.3）。

## 參考資料

- Chromium（main，2026-12-08 讀）：`third_party/blink/renderer/platform/graphics/compositing/paint_artifact_compositor.cc` 的 `ComputeNeedsCompositedScrolling`；`paint_chunks_to_cc_layer.cc` 的 `LayerPropertiesUpdater`；`cc/input/input_handler.cc` 的 `IsInitialScrollHitTestReliable`；`third_party/blink/renderer/platform/graphics/paint/scroll_paint_property_node.h` 的 `UserScrollable`。
- WebKit（main，2026-12-08 讀）：`Source/WebCore/rendering/RenderLayerScrollableArea.cpp` 的 `computeHasCompositedScrollableOverflow`、`hasScrollableHorizontalOverflow`；`RenderBoxInlines.h` 的 `scrollsOverflowX`。
- Firefox（main，2026-12-08 讀）：`layout/generic/ScrollContainerFrame.cpp` 的 `WantAsyncScroll`。

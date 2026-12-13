# RFC 0209 的進度：`transform-style: preserve-3d`、3D Rendering Context 與 BSP 相交平面排序切割

開始日期：2026-12-13
完成日期：2026-12-13
驗證平台：macOS Apple Silicon（Apple M4 / Metal）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：CSS `transform-style`、Grouping Properties、3D 累積幾何與 3D 深度 Hit Test／IO v2 | 完成 | 2026-12-13 |
| 第 2 階段：`protocol::viz` `sorting_context_id`、`viz` `DrawPolygon` + `BspTree` 與 GPU 多邊形繪製 | 完成 | 2026-12-13 |
| 第 3 階段：`paint` 3D 平面分層、`compositor` 串接、WPT 收斂與實機視窗驗收 | 完成 | 2026-12-13 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `transform-style` 與 `-webkit-transform-style` 解析、序列化、離散動畫、`ComputedStyle <= 176 B`（`EffectsData` +0 B） | `cargo test -p computed_style -p css -p style -p style_resolver` + WPT `css/css-transforms/parsing/` |
| CSS Transforms 2 §6.2 grouping property 僅壓平 used value（保留 computed value）、stacking context 與 out-of-flow containing block／`offsetParent` | `cargo test -p computed_style -p layout -p dom_api` + WPT `preserve-3d-flat-grouping-properties*.html`、`css/cssom-view/offsetParent-fixed.html` |
| 3D 累積幾何（`getBoundingClientRect`／`getClientRects`／`box_quads`）與 3D 射線深度排序 `hit_test`／`hit_test_all` 及 IO v2 3D 遮擋 | `cargo test -p gfx -p layout -p paint` + WPT `3d-point-mapping*`、`hittest-preserve-3d*`、`intersection-observer/v2/3d-transform-occlusion.html` |
| `protocol::viz` 4-byte `sorting_context_id`（`MaxWireLen`，零新增 `legacy_unbounded`）與 `SurfaceAggregator` 跨行程 ID 隔離 | `cargo test -p protocol -p viz` + `python3 scripts/protocol_overview.py --check` |
| Viz `DrawPolygon` + 顯式堆疊有界 `BspTree`（`MAX_BSP_POLYGONS = 16_384`、`MAX_BSP_DEPTH = 64`、無 panic）與 GPU N 邊凸多邊形繪製 | `cargo test -p viz`（含 Apple M4 Metal 實機 GPU 像素測試） |
| `paint` 按 3D 平面分層、`Flatten3d` 巢狀壓平、`BackfaceSelf` 自平面背面裁切、`compositor`／`renderer` 串接與跨行程 OOPIF `ASK` | `cargo test -p paint -p compositor -p renderer` |
| WPT 收斂、`about:demo` 互動 3D 示範與 `preserve-3d` 情境測試 | `python3 scripts/test.py wpt --processes 6 css/css-transforms/ intersection-observer/v2/ css/cssom-view/offsetParent-fixed.html`、`python3 scripts/test.py scenarios preserve-3d transforms-3d` |

## 做過的檢查

- **核心與 GPU 測試（2026-12-13）**：
  - `gfx`／`computed_style`／`css`／`style`／`style_resolver`／`layout`／`dom_api`：`Transform::project_point_3d`、`TransformStyle` 塞入 `EffectsData` padding（+0 B）、全部 §6.2 grouping property 壓平與 containing block／`offsetParent`、跨層 3D 累積幾何全數通過。
  - `protocol`／`viz`：`SharedQuadState`、`HitTestRegion`、`AggregatedHitTestRegion` 新增 4-byte `sorting_context_id: u32` 並通過 `protocol_overview.py --check`；`DrawPolygon` + 顯式堆疊 `BspTree`（100 平行卡片、共面保序、相交 X 平面、三平面循環、200 惡意交錯 quad 觸發配額不 panic）、`SurfaceAggregator` 跨 surface ID 重配發與壓平嵌入、`HitTestQuery` 3D 深度命中，以及 Apple M4 Metal 實機 GPU 像素測試（相交紅綠 X 平面外邊 AA 與零接縫、半透明相交紅藍平面混合、反繪製序 3D 立方體、相交 `backdrop-filter` 玻璃片）共 174 項全數通過。
  - `paint`／`compositor`／`renderer`：按 3D 平面分層與共面合層、`CompositedEffect::Flatten3d`／`RenderSurfaceReason::Flatten3d` 巢狀壓平（含平葉 `perspective` 邊界向上錨定）、`NodeRole::BackfaceSelf` 使 `preserve-3d` 自身的 `backface-visibility: hidden` 不誤裁 3D 子元素、`extends_3d_context` 與 `flatten_inherited` 分離、同 context surface 內維持 `sorting_context_id = 0`（保護 `DstIn` mask 順序），以及同 3D context 遠端 `<iframe>` 重疊先繪兄弟標記 `ASK` 全數通過。
- **WPT 收斂（2026-12-13）**：
  - 全量實跑 `css/css-transforms/`（928 tests）並於 `tests/wpt/include.txt` 新增納管 95 支測試（含 `preserve-3d-flat-grouping-properties.html`，搭配 `preserve-3d-flat-grouping-properties.html.ini` 僅預期未實作之 CSS `mask` 1 項子測失敗），同時移除已全綠的 `intersection-observer/v2/3d-transform-occlusion.html.ini` 與 `css/cssom-view/offsetParent-fixed.html.ini`。
  - 跑 `python3 scripts/test.py wpt --no-build --processes 6 css/css-transforms/ intersection-observer/v2/ css/cssom-view/offsetParent-fixed.html`：856 tests（6,272 checks，5,416 subtests），6,272 expected，**0 unexpected**（1 項既有 known intermittent：`intersection-observer/v2/delay-test.html`）。
  - 其餘未納管項目調查確認：`ttwf-css-3d-polygon-cycle.html` BSP 切割與視覺完全正確（交線為純 `(0, 0, 255)` 零接縫、max diff 52 <= 113），僅因 Vello 與 `wgpu_renderer` 斜邊 AA 權重差 1–10/255 致 810 px 略超 fuzzy 上限 674 px；`backface-visibility-hidden-003/004.html` 與 `preserve3d-backface-hit-test-2.html` 為 CSSWG #918 瀏覽器規範分歧（Chromium 亦未通過，本實作對齊 Blink）；`3d-point-mapping-origins.html` 1 子測與 `3d-point-mapping-deep.html` 屬既有測試邊界精度與 `800x526` viewport 高度限制。
- **Demo 與情境驗收（2026-12-13）**：
  - 於 `resources/demo.html` 新增 `#preserve-3d-demo`（互動旋轉 3D 立方體、半透明相交 X 平面、臉面點擊與即時 `preserve-3d`/`flat` 切換），並新增 `tests/scenarios/preserve-3d.txt` 與 `tests/scenarios/pages/preserve-3d.html`。
  - 跑 `python3 scripts/test.py scenarios preserve-3d transforms-3d demo-script` 與真實 macOS 視窗 `python3 scripts/test.py scenarios --window preserve-3d transforms-3d`（Apple M4 Metal + Core Animation `CADisplayLink`）皆 0 failed，並目視檢查 `initial.png`、`rotated.png`、`flattened.png` 三張實機視窗截圖（3D 立方體六面翻轉、不透明相交 X 平面零接縫切割與左右深度命中、半透明相交平面前後混合及 `opacity: 0.99` 壓平皆正確）。
- **Mutation test（三個階段累計 52 / 52 抓到，0 漏抓；暫存 spec 檔已於收尾刪除）**：
  - 第 1 階段：16 / 16 抓到（涵蓋 `gfx::project_point_3d`、`computed_style` grouping properties 與 stacking/CB、`css` 解析序列化、`layout` 3D 累積與 `paint` 3D 深度 hit test／IO v2）。
  - 第 2 階段：18 / 18 抓到（涵蓋 `draw_polygon` 齊次透視權重與外邊／切割邊 AA、`bsp_tree` 前後分類／深度與配額護欄、`wgpu_renderer` 切割與半透明順序、`surface_aggregator` ID 重配發與強制壓平、`hit_test` 3D 深度排序）。
  - 第 3 階段：18 / 18 抓到（涵蓋 `paint::layerize` 3D 平面升級與 `Flatten3d` 錨定、`paint::lib` `BackfaceSelf` 與 `extends_3d_context`、`paint::property_trees` 巢狀 context 解壓、`paint::hit_test` 遠端 frame 3D `ASK`、`compositor` `plane_anchor`／`sorting_context_id` 寫出與同 context surface 隔離、`renderer::compositing` 傳遞與 `Flatten3d` 對應）。過程中發現 `needs_3d_plane` 原先多餘的 `!flattened_since_current` 條件已由 `to_ancestor` 保證等價，故直接精簡之，並補強 `compositor` `plane_anchor` Z 偏移與巢狀 3D Z 斷言。
- **全量驗證（2026-12-13）**：
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`python3 scripts/protocol_overview.py --check` 與 `python3 scripts/sanity.py` 全 7 項全部通過。
  - `cargo test --workspace`：rebase 至最新 `main` 後 70 suites，7,383 passed，0 failed，2 ignored 一次全綠；`python3 scripts/test.py scenarios preserve-3d demo-script text-editing` 4 runs、0 failed。

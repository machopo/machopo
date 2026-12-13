# RFC 0209 的進度：`transform-style: preserve-3d`、3D Rendering Context 與 BSP 相交平面排序切割

開始日期：2026-12-13

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：CSS `transform-style`、Grouping Properties、3D 累積幾何與 3D 深度 Hit Test／IO v2 | 完成 | 2026-12-13 |
| 第 2 階段：`protocol::viz` `sorting_context_id`、`viz` `DrawPolygon` + `BspTree` 與 GPU 多邊形繪製 | 完成 | 2026-12-13 |
| 第 3 階段：`paint` 3D 平面分層、`compositor` 串接、WPT 收斂與實機視窗驗收 | 未開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `transform-style` 與 `-webkit-transform-style` 解析、序列化、離散動畫、`ComputedStyle <= 176 B` | `css`／`computed_style`／`style` 單元與整合測試 + WPT |
| CSS Transforms 2 §6.2 grouping property 僅壓平 used value（保留 computed value）、stacking context 與 fixed containing block | `computed_style`／`layout` 測試 + WPT `preserve-3d-flat-grouping-properties*.html` |
| 3D 累積幾何（`getBoundingClientRect`／`getClientRects`／`box_quads`） | `layout` 幾何測試 + WPT `3d-point-mapping*` |
| 3D 射線深度排序 `hit_test`／`hit_test_all` 與 `IntersectionObserver` v2 3D 遮擋 | `gfx`／`paint`／`renderer` 測試 + WPT `hittest-preserve-3d*`、`3d-transform-occlusion.html` |
| `protocol::viz` 4-byte `sorting_context_id` 與 `SurfaceAggregator` 跨行程 ID 隔離 | `protocol`／`viz` 測試 + `protocol_overview.py --check` |
| Viz `DrawPolygon` + `BspTree`（顯式堆疊、無 panic、配額與深度護欄）與 GPU 多邊形繪製 | `viz` 單元測試 + Apple M4 Metal 實機 GPU 像素測試 |
| `paint` 按 3D 平面分層、`compositor` 串接、WPT `preserve-3d` 收斂、demo 與實機視窗 | 全量 WPT `css/css-transforms/`、`scenarios --window`、mutation test、`cargo test --workspace` |

## 做過的檢查

### 第 1 階段（2026-12-13）

- `gfx`：`Transform::project_point_3d` 單測（透視與 3D 深度值 `z / w`）通過。
- `computed_style`：`TransformStyle` 塞進 `EffectsData` padding（+0 B，`EffectsData <= 88 B`、`ComputedStyle <= 176 B`）、CSS Transforms 2 §6.2 grouping properties 壓平 used value（保留 computed value）、stacking context 與 fixed containing block 單測通過。
- `css`／`style`／`style_resolver`：`transform-style` 與 `-webkit-transform-style` 解析、序列化、`@supports`、CSSOM 讀寫與離散動畫測試通過。
- `layout`／`dom_api`：`preserve-3d` 跨層 3D 累積幾何、grouping property 壓平與 out-of-flow containing block／`offsetParent` 整合測試通過。
- `paint`：`TransformNode::sorting_context_id`、flat leaf 平面錨點壓平與 `backface-visibility` 邊界、3D 射線深度排序 `hit_test`／`hit_test_all` 及 `IntersectionObserver` v2 3D 平面遮擋整合測試通過。
- Mutation test：`python3 scripts/test.py mutate --keep-going rfcs/0209-css-preserve-3d/mutants-stage1.toml` → 16 / 16 抓到（0 漏抓）。
- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`python3 scripts/sanity.py` 全部 7 項與 `python3 scripts/protocol_overview.py --check` 全部通過。
- `cargo test --workspace`：70 suites，7,331 passed，0 failed，2 ignored（全部通過）。

### 第 2 階段（2026-12-13）

- `protocol::viz`：`SharedQuadState`、`HitTestRegion`、`AggregatedHitTestRegion` 新增 4-byte `sorting_context_id: u32`（符合 `MaxWireLen`，零新增 `legacy_unbounded`），同步更新 `crates/protocol/MESSAGES.md` 並通過 `python3 scripts/protocol_overview.py --check` 與 `cargo test -p protocol`（57 unit + 18 it + 6 doc-tests）。
- `viz` `DrawPolygon` + 顯式堆疊 `BspTree`（`crates/viz/src/draw_polygon.rs`、`crates/viz/src/bsp_tree.rs`）：純 safe Rust、無 panic、顯式堆疊有界（`MAX_BSP_POLYGONS = 16_384`、`MAX_BSP_DEPTH = 64`），投影空間 `(x/w, y/w, z/w)` 切割並以透視精確齊次權重維持 `(x, y, z, w, lx, ly)` 與原外邊 AA 旗標；單測（含 100 平行卡片對數深度、共面保序、相交 X 平面、三平面循環與 200 惡意交錯 quad 觸發配額不 panic）全部通過。
- `viz` `WgpuRenderer`、`SurfaceAggregator` 與 `HitTestQuery`：
  - `WgpuRenderer` 對連續非零 `sorting_context_id` 走 `BspTree` 排序切割與 N 邊凸多邊形繪製（保留原外邊 per-edge AA、切割邊關 AA 防接縫、支援 `backdrop-filter` 3D 排序與切割），`sorting_context_id == 0` 維持零開銷快路徑；Apple M4 Metal 實機 GPU 像素測試（相交紅綠 X 平面與外邊 AA、半透明相交紅藍平面混合、反繪製序 3D 立方體與透視貼圖切割、相交 `backdrop-filter` 玻璃片）全部通過。
  - `SurfaceAggregator` 跨 surface 重新配發唯一 `sorting_context_id` 防碰撞，並將嵌入於 `sorting_context_id != 0` 的子 surface 強制走獨立 `surface_pass` 壓平後掛上外層 `sorting_context_id`；`HitTestQuery` 實作同 `sorting_context_id` 跨行程 OOPIF 3D 射線深度命中。`viz` 共 174 tests 全部通過。
- Mutation test：`python3 scripts/test.py mutate --keep-going rfcs/0209-css-preserve-3d/mutants-stage2.toml` → 18 / 18 抓到（0 漏抓）。
- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`python3 scripts/sanity.py` 全部 7 項與 `python3 scripts/protocol_overview.py --check` 全部通過。
- `cargo test --workspace`：70 suites，7,347 passed，0 failed，2 ignored（全部通過；首輪曾遇一例與本 RFC 無關的既有 `style_resolver` 偶發失敗 `cascade::tests::merge_hot_from_promotes_reused_entries_and_skips_one_shots`，原因為 20 條 `Arc<StyleRule>` 依配置位址落入 64-set 4-way cache 時極低機率有 5 條撞同桶導致 `rules[1]` 提前淘汰，重跑全量通過）。

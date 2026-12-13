# RFC 0209 的進度：`transform-style: preserve-3d`、3D Rendering Context 與 BSP 相交平面排序切割

開始日期：2026-12-13

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：CSS `transform-style`、Grouping Properties、3D 累積幾何與 3D 深度 Hit Test／IO v2 | 完成 | 2026-12-13 |
| 第 2 階段：`protocol::viz` `sorting_context_id`、`viz` `DrawPolygon` + `BspTree` 與 GPU 多邊形繪製 | 未開始 | |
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

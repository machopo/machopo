# RFC 0209：`transform-style: preserve-3d`、3D Rendering Context 與 BSP 相交平面排序切割

- 開始日期：2026-12-13
- 狀態：🚧 已排程（2026-12-13）
- 進度：`progress.md`
- 細節：無

## 摘要

補齊 CSS Transforms Module Level 2 剩餘的 3D 場景核心能力：`transform-style: flat | preserve-3d`（含 legacy 純別名 `-webkit-transform-style`）、CSS Transforms 2 §6.2 grouping property 強制壓平規則（保留 computed value 為 `preserve-3d` 而僅將 used value 壓平為 `flat`）、跨巢狀子樹的 3D rendering context 變換累積與按 3D 平面分層、`protocol::viz` 攜帶固定 4-byte `sorting_context_id`、Viz 端純 safe Rust 且具安全配額上限的 `DrawPolygon` + `BspTree` 相交平面切割與由遠到近多邊形繪製，以及 renderer 與 Viz 兩側的 3D 射線深度排序 hit test 與 `IntersectionObserver` v2 3D 遮擋判定。完成後 machopo 將完整支援 3D 立方體、翻牌雙面容器、相交 3D 平面等完整 CSS Transforms Level 2 場景。

## 動機

現況（2026-12-13，`main`，於 [RFC 0207](../0207-css-3d-transforms/README.md) 完成之後）：

- machopo 已具備完整的 4×4 `f64` `gfx::Transform`、全部 3D `transform` 函式與個別變換屬性、`perspective`/`perspective-origin`、`backface-visibility`、3D 四元數動畫插值，以及 Viz GPU 的 4×4 透視 quad 與近平面 `w >= 1e-4` 裁切。
- 但 `transform-style` 尚未註冊（`@supports (transform-style: preserve-3d)` 回傳 `false`）：所有元素皆以 `flat` 壓平其子元素，導致需要多層巢狀 3D 變換的結構（例如 3D 立方體、雙面容器繞父軸翻轉、相交 3D 卡片、3D 場景深度遮擋）無法運作。
- `crates/paint/src/hit_test.rs` 與 `crates/viz/src/hit_test.rs` 目前只依 DOM／`z-index` 繪製反序早退，無法在 3D rendering context 內依射線交點深度決定哪個平面在前；`crates/paint/src/intersection.rs` 的 `occluded` 也尚未處理 3D 平面前後遮擋，導致 WPT `intersection-observer/v2/3d-transform-occlusion.html` 仍標記為預期失敗。
- `../third_party/wpt/css/css-transforms/` 中仍有大量非 crashtest 的 `preserve-3d`／`3d-rendering-context`／`transform3d-sorting`／`3d-point-mapping` 測試尚未納管。

**目標**

1. 支援標準 `transform-style: flat | preserve-3d` 與 legacy 純別名 `-webkit-transform-style`（離散動畫、CSSOM 序列化、`@supports`），將其放入 `ComputedStyle::EffectsData` 既有 padding（**+0 B**，守住 `ComputedStyle <= 176 B` 與 `EffectsData <= 88 B`）。
2. 嚴格實作 CSS Transforms 2 §6.2 grouping property 規則：`overflow != visible`、`opacity < 1`、`filter != none`、`backdrop-filter != none`、`clip != auto`（對 abspos/fixed 生效時）、`clip-path != none`、`isolation: isolate`、`contain: paint` 強制將 **used** `transform-style` 壓平為 `flat`，同時保留 computed value 為 `preserve-3d`；且依 CSS Transforms 2 §6.1（並由 WPT `preserve-3d-flat-grouping-properties-containing-block.html` 驗證），對非 `display: inline` 元素，computed `transform-style: preserve-3d` 即建立 stacking context 與 out-of-flow containing block（即便 grouping property 將其 used value 壓平）。
3. 在 `layout::geometry`、`paint` property tree 與 `layerize` 支援 3D rendering context（`sorting_context_id`）：未壓平子樹沿 4×4 累積矩陣連續傳遞 3D 變換，僅按不同 3D 平面拆出獨立 `PendingLayer`（同一 3D 平面內的純 2D 內容仍維持合層，不濫拆層）。
4. 在 `protocol::viz::SharedQuadState`、`HitTestRegion` 與 `AggregatedHitTestRegion` 新增固定 4-byte `sorting_context_id: u32`（符合 [RFC 0204](../0204-process-boundary-checks/README.md) K1 `MaxWireLen`，零新增 `legacy_unbounded`），於 Viz 端實作純 safe Rust、無 panic、顯式堆疊有界的 `DrawPolygon` + `BspTree` 相交平面切割與 N 邊凸多邊形 GPU 繪製（保留原始外邊 per-edge AA、切割內線關 AA 防接縫、正確支援半透明 3D 相交平面）。
5. 實作 3D 射線深度排序 hit test（`paint::hit_test`、`hit_test_all`／`elementsFromPoint` 與跨行程 OOPIF `viz::HitTestQuery`）以及 `IntersectionObserver` v2 同 3D context 的 3D 平面前後遮擋判定。

**不在範圍內**

- `mix-blend-mode` 與 CSS `mask`（目前 machopo 尚未支援這兩個屬性，但 `ComputedStyle::forces_flat_transform_style()` 預留單一收斂點供日後直接掛入）。
- Compositor-threaded `transform` 動畫或 `will-change: transform`（延續 [RFC 0049](../0049-compositor-animations/README.md) 留待獨立 RFC）。
- `DOMMatrix`／`DOMPoint`／`DOMQuad` Geometry Interfaces 與 SVG 3D `preserve-3d`（依規範 SVG 元素無 3D rendering context）。
- 硬體 Z-buffer 深度紋理管線（半透明混合與 per-edge AA 會失真，採 BSP 平面分割由遠到近繪製）。

**要解決的 `docs/limitations.md` 裡的限制**

- 「Style」第 1 條：`尚未支援 transform-style: preserve-3d（未註冊 transform-style、@supports (transform-style: preserve-3d) 回 false，無 3D rendering context 與相交平面 BSP 切割）`（完成後刪除此段，僅保留 `DOMMatrix`/`DOMPoint` 與 SVG 3D 變換的說明）。
- 「Rendering」`backdrop-filter` 條目：移除 `transform-style: preserve-3d` 的未支援註記（`backdrop-filter` 自身作為 grouping property 會正確壓平 `preserve-3d`）。
- 「Bindings 和 DOM API」`IntersectionObserver` 條目：`沒有 transform-style: preserve-3d（3D 平面遮擋排序）`（完成後移除該例外並移除 `tests/wpt/metadata/intersection-observer/v2/3d-transform-occlusion.html.ini`）。

## 設計概要

對網頁作者而言：

- 設定 `transform-style: preserve-3d` 的容器會建立或延續 3D rendering context：父元素與子元素的 3D 變換（如 `rotateY(45deg)` 套 `rotateY(45deg)`）會在同一 3D 空間中真實累積（成為 90° 側視），不再於父子邊界壓平。
- 同一 3D rendering context 內多個平面（例如 3D 立方體六個面、帶不同 `translateZ()` 的層、或兩片相交旋轉 45° 的卡片）會依 3D 空間前後關係正確遮擋與沿交線切割，半透明卡片亦保有正確 alpha 混合與平滑外邊緣。
- 在 `preserve-3d` 元素上同時設定 `opacity < 1`、`overflow: hidden`、`filter`、`backdrop-filter`、`clip-path`、`isolation: isolate` 等 grouping property 時，會依規範自動壓平其內部 3D 空間，而 `getComputedStyle(el).transformStyle` 仍誠實回傳 `"preserve-3d"`。
- 點擊或呼叫 `elementFromPoint()`／`elementsFromPoint()` 時，會精準命中 3D 空間中離攝影機最近的可見平面（尊重 `backface-visibility: hidden` 與交線兩側前後翻轉）。

對改 machopo 的人而言：

- `ComputedStyle::preserves_3d()` 是全引擎唯一判斷 used `preserve-3d` 的入口，集中收斂所有 grouping property。
- `paint` 與 `compositor` 只負責把 3D rendering context 的平面分成獨立 `PendingLayer` 並標上 `sorting_context_id`，不把多邊形切割洩漏進 IPC。
- 所有 3D 平面排序與相交切割集中在 `crates/viz/src/` 的 `bsp_tree.rs` 與 `draw_polygon.rs`（對照 Chromium Viz），並受嚴格的多邊形配額與樹深護欄保護。

## 詳細設計

### 1. CSS `transform-style`、Grouping Properties 與 `ComputedStyle`

- **屬性註冊（`crates/css/src/properties.rs`、`crates/css/src/effects.rs`、`crates/css/src/computed.rs`、`crates/css/src/interpolate.rs`）**：
  - 新增 `LonghandId::TransformStyle`（`"transform-style"`）與 legacy 純別名 `"-webkit-transform-style"`（與 `-webkit-perspective`、`-webkit-backface-visibility` 一致，CSSOM 序列化為標準名）。
  - 語法：`flat | preserve-3d`（初始值 `flat`，非繼承，動畫為離散插值）。
- **`ComputedStyle`（`crates/computed_style/src/lib.rs`）**：
  - 新增 1-byte `#[repr(u8)] pub enum TransformStyle { Flat, Preserve3d }`，放在 `EffectsData` 中緊鄰 `backface_visibility` 的既有 6-byte padding（`EffectsData` 與 `ComputedStyle` 大小**+0 B**）。
  - 新增單一真相方法：
    - `ComputedStyle::forces_flat_transform_style(&self) -> bool`：檢查 CSS Transforms 2 §6.2 的全部已支援 grouping properties：`overflow_x != Visible || overflow_y != Visible`、`opacity < 1.0`、`!rare.filter.is_empty()`、`!rare.backdrop_filter.is_empty()`、`clip_path` 非 `none`、`clip` 非 `auto`（且為 abspos/fixed）、`isolation == Isolate`、`contain` 含 `PAINT`。
    - `ComputedStyle::preserves_3d(&self) -> bool`：`self.effects.transform_style == TransformStyle::Preserve3d && !self.forces_flat_transform_style()`（used value）。
  - **Stacking Context 與 Containing Block**：
    - 依 CSS Transforms 2 §6.1 與 WPT `preserve-3d-flat-grouping-properties-containing-block.html`（及 `-inline.tentative.html`）：對非 `display: inline` 元素，**computed** `transform-style: preserve-3d` 即建立 stacking context 與 out-of-flow（abspos／fixed）containing block，即便同時帶有 grouping property 將 used value 壓平為 `flat`。
    - `ComputedStyle::is_stacking_context()`：加入 `self.has_preserve_3d() && self.display != Display::Inline`。
    - `layout::contains_out_of_flow(style, root)`：加入 `style.has_preserve_3d() && style.display != Display::Inline`。
  - **`StyleDifference::between()`**：`transform_style` 變更或因 grouping property 導致 `preserves_3d()` 翻轉時，若影響包含塊／stacking context 觸發對應 layout／fragment 更新，否則走 `Paint` 路徑並納入 `WalkInputs` 防快取漏更新。

### 2. 3D Rendering Context 傳遞、`layout::geometry` 與 `paint` Property Trees

- **3D Rendering Context 規則（CSS Transforms 2 §6.1）**：
  - 若元素 `preserves_3d() == true`：
    - 若父節點已在某個 3D rendering context（`sorting_context_id != 0`）中，延續該 `sorting_context_id`；
    - 否則分配一個新的非零 `sorting_context_id` 作為此 3D rendering context 的根。
    - 其直接內容／子元素進入時**不壓平**（`contents_flatten = false`），並繼承該 `sorting_context_id`。
  - 若元素 `preserves_3d() == false`（`flat` 或被 grouping property 壓平）：
    - 若其父節點處於 3D rendering context（`parent_sorting_context != 0`），該元素自身仍是此 3D rendering context 的**葉平面**（保留繼承來的 `sorting_context_id` 與不壓平父變換，參與外層 3D 排序），但對其**子樹**壓平（`contents_flatten = true`、`child_sorting_context = 0`）！
    - 例外：`position: fixed`／`absolute` 被提昇出包含塊時，以及 `display: inline` 內部的子盒（依規範與 WPT `3d-rendering-context-and-{abspos,fixpos,inline}.html`），需嚴格依包含塊與 DOM 父子關係決定是否延續 3D rendering context。
- **`layout::geometry`（`crates/layout/src/geometry.rs`）**：
  - `Space` 攜帶 `flatten_inherited: bool`：當 `fragment.style.preserves_3d()` 為真時，`contents.flatten_inherited = false`，使 `getBoundingClientRect()`／`getClientRects()`／`box_quads()` 與 `paint` 的 4×4 累積矩陣完全一致（包含 `preserve-3d` 疊加旋轉、透視與 grouping property 壓平）。
- **`paint::PropertyTrees`（`crates/paint/src/property_trees.rs`、`crates/paint/src/lib.rs`）**：
  - `TransformNode` 新增 `sorting_context_id: u32`（`0` 表示無 3D sorting context）。
  - `PrePaint::walk` 的 `WalkInputs` 新增 `sorting_context_id: u32` 保護增量快取；在 `preserve-3d` 容器或其未壓平子元素上即使沒有自身 `transform`，只要位於 `sorting_context_id != 0` 且與父節點分屬不同堆疊層／3D 平面時，確保其 `TransformNode` 攜帶正確的 `flattens_inherited_transform` 與 `sorting_context_id`。
  - **2026-12-13 規劃細節（`backface-visibility: hidden` 在 `preserve-3d` 中）**：WPT `backface-visibility-hidden-*.html` 與 `transform3d-backface-visibility-*.html` 驗證背面判斷須針對元素在 3D rendering context 根（或螢幕）空間中的完整 4×4 累積矩陣進行，且父設 `preserve-3d`、子設 `backface-visibility: hidden` 時可讓正反兩面各自顯示。

### 3. 3D 平面分層與 Compositor 串接（`crates/paint/src/layerize.rs`、`crates/compositor/`）

- **按 3D 平面分層（`paint::layerize`）**：
  - 在 `PendingLayer` 中延伸既有 `perspective: Option<TransformNodeId>` 為支援 `preserve-3d` 獨立平面（或新增 `sorting_context_id: u32` 與 `transform_plane: Option<TransformNodeId>`）：
    - 凡 `sorting_context_id != 0` 的 chunk，找出其所屬 3D 平面節點（最內層具自身變換或建立獨立 3D 平面之 `TransformNode`），不同 3D 平面拆為不同 `PendingLayer`，同一平面內的純 2D 內容仍維持單一 layer。
    - 位於 3D context 內、但帶有 `opacity < 1`／`filter`／`clip-path`／`overflow` 裁切的葉元素，依 grouping property 規則已壓平，走獨立 `RenderSurface` 壓平成單一 2D 紋理後，將該 `CompositorRenderPassDrawQuad` 掛上外層的 `sorting_context_id` 參與 3D 排序。
- **`compositor`（`crates/compositor/src/property_trees.rs`、`layer_tree_host_impl.rs`）**：
  - `compositor::TransformNode` 新增 `sorting_context_id: u32`。
  - `draw_layer`／`draw_surface` 輸出 `SharedQuadState` 時寫入 `sorting_context_id`；`build_hit_test_data` 輸出 `HitTestRegion` 時同步寫入 `sorting_context_id`。
  - 同一 3D sorting context 內若某 layer 因多 tile 拆成多個 `TileDrawQuad`，全部 tile 共用同一 `SharedQuadState`（同一 3D 平面與 `sorting_context_id`），在 BSP 裡視為共面零切割且維持內部 tile 邊緣不開 AA（`NO_EDGE`）。

### 4. `protocol::viz` 與 Viz `DrawPolygon` + `BspTree` 繪製

- **`protocol::viz`（`crates/protocol/src/viz.rs`）**：
  - `SharedQuadState`、`HitTestRegion` 與 `AggregatedHitTestRegion` 各新增 `pub sorting_context_id: u32`（預設 `0`，+4 B，完全符合 `#[derive(MaxWireLen)]`，零新增 `legacy_unbounded`；執行 `python3 scripts/protocol_overview.py` 同步 `MESSAGES.md`）。
  - `SurfaceAggregator` 聚合跨行程子 surface 時，為子 surface 的非零 `sorting_context_id` 重新配發不與父 surface 衝突的全域 `sorting_context_id`（避免兩個不同 renderer 剛好都用 `1` 而誤混為同一個 3D 場景！），並在內嵌 surface 本身屬於父層 `sorting_context_id != 0` 時將外層 `sorting_context_id` 傳遞給壓平後的聚合 quad。
- **Viz `DrawPolygon` 與 `BspTree`（在 `crates/viz/src/` 新增 `draw_polygon.rs`、`bsp_tree.rs`，對照 Chromium `components/viz/service/display/`）**：
  - **`DrawPolygon`**：
    - 代表一個 3D 空間中的凸多邊形（`points: SmallVec<[Point3d; 8]>` 或 `Vec<[f64; 3]>`，座標位於 render pass 目標空間的 3D 齊次投影前／投影後空間，注意對照 Chromium：透視矩陣下在 3D 投影空間 `(x/w, y/w, z/w)` 仍維持平面共面與線性分割性，先以 `w >= NEAR_W_EPS` 裁切至攝影機前方後再轉成 3D `(x/w, y/w, z/w)` 座標做 BSP 分割最穩健且無 `w <= 0` 符號翻轉問題！）。
    - 記下平面法向量 `normal: [f64; 3]`（`f64` 精度）、原始 `quad_index: usize`、原始 `order_index: usize`（原始 paint order，用於共面決勝）、以及每條邊是否屬於原始 quad 外邊的旗標（`edge_aa_mask`：只有原始外邊才做 per-edge AA，BSP 切割出來的新交線一律關 AA 防接縫！）。
  - **`BspTree`**（純 safe Rust、無 panic、顯式堆疊不遞迴防 stack overflow）：
    - `BspTree::new(polygons)`：以顯式工作堆疊建樹；每個節點選定分割多邊形，對其餘多邊形以帶容差（`SPLIT_EPS`）的平面距離分類為 `Front`、`Back`、`Coplanar` 或 `Spanning`；`Spanning` 多邊形沿交線精準切成前後兩個凸多邊形，切點保留原邊 AA 屬性並標記新切割邊不開 AA。
    - **安全護欄（對抗惡意不可信 renderer）**：限制 `MAX_BSP_POLYGONS`（例如 `16_384`）與 `MAX_BSP_DEPTH`（例如 `64`）；觸及上限時停止分裂並將剩餘多邊形收入當前節點，保證時間與記憶體嚴格有界、不 panic、不 OOM。
    - `BspTree::traverse_back_to_front(view_dir, visitor)`：以顯式堆疊依觀察方向（`+z` 朝觀察者）走訪「遠側子樹 → 本節點共面清單（依 `order_index` 保序）→ 近側子樹」，嚴格由遠到近送交繪製！
  - **`WgpuRenderer` 多邊形繪製路徑（`crates/viz/src/wgpu_renderer.rs`）**：
    - `build_pass_steps` 遇到 `sqs.sorting_context_id == 0` 時維持既有零開銷 2D/透視 quad 快路徑（零效能退化）；
    - 遇到連續相同非零 `sorting_context_id` 的 quad 區段時，收集為 `Vec<DrawPolygon>` 交由 `BspTree` 排序切割，再對每個輸出凸多邊形依其 `quad_to_target_transform.inverse_2d_projection()` 算出各頂點的本地 `(lx, ly)` 與透視齊次 `w`（維持硬體透視正確 UV 插值），以 triangle fan 送入既有的 `Vertex` 緩衝區與 WGSL shader（無需新增 GPU pipeline 或 depth buffer！）。

### 5. 3D 深度排序 Hit Test 與 `IntersectionObserver` v2

- **Renderer 端 `paint::hit_test`（`crates/paint/src/hit_test.rs`）**：
  - `gfx::Transform` 新增 `project_point_3d(&self, point: PointF) -> Option<(PointF, f64)>`：與既有 `project_point_2d` 同源，求解本地 `z = 0` 平面上映射到目標 `(x, y)` 的 `(u, v)`，並同時回傳該點在目標空間的投影深度 `z_out / w_out`（越大越靠近觀察者）。
  - 進入一個 3D rendering context 根（`sorting_context_id != 0` 且與父不同）時，改走收集模式：走訪該 3D context 內所有參與節點，記下所有命中的 `(HitTestResult, depth_z, paint_order)`，按 `(depth_z 降冪［容差內比 paint_order 降冪］)` 取最前者回傳（`hit_test_all` 則按該序全數輸出）。
  - **`IntersectionObserver` v2 `occluded()`**：當遮擋元素與目標位於同一非零 `sorting_context_id` 時，比對兩平面在重疊區域各角點的投影 `z` 深度，僅當遮擋平面於重疊處有部分位於目標前方（`z_occluder > z_target + eps`）或共面且繪製在後時才判為遮擋。
- **跨行程 OOPIF `viz::HitTestQuery`（`crates/viz/src/hit_test.rs`）**：
  - 當相鄰子區域共享同一非零 `sorting_context_id` 時，比較各命中區域的投影深度 `z`，優先選中 3D 空間更靠近觀察者的跨行程 iframe。

### 測試

- **單元與整合測試**：
  - `gfx`：`project_point_3d` 深度正確性（含正向／負向 `translateZ`、`rotateY` 交錯平面左右深度翻轉、透視 `w > 0` 與 `w <= 0`）。
  - `computed_style`／`css`／`style`／`layout`：`transform-style`／`-webkit-transform-style` 解析／序列化／離散動畫、`ComputedStyle <= 176 B` & `EffectsData <= 88 B`、全部 grouping property 壓平 used value 但保留 computed value、stacking context 與 fixed containing block 判定、`getBoundingClientRect` 3D 累積。
  - `paint`／`renderer`／`compositor`：3D 平面分層（共面合層、異面拆層）、`sorting_context_id` 傳遞、3D 深度排序 `hit_test`／`hit_test_all`（含相交 X 平面左右側不同命中結果與 `backface-visibility: hidden` 穿透）、`IntersectionObserver` v2 3D 前後遮擋。
  - `protocol`／`viz`：`MaxWireLen` 與 `protocol_overview.py --check`、`SurfaceAggregator` 跨行程 `sorting_context_id` 隔離、`BspTree` 單元測試（相交切割、三平面循環、共面保序、近平面裁切、惡意 200 個交錯 quad 觸發配額不 panic）、`WgpuRenderer` Apple M4 Metal 實機 GPU 像素測試（相交紅綠 X 平面、半透明相交卡片 alpha 混合正確、3D 立方體、交線無接縫漏色）。
- **WPT、Demo 與實機視窗**：
  - 納管 `css/css-transforms/` 中剩餘的 `preserve-3d`、`3d-rendering-context-*`、`transform3d-sorting-*`、`3d-point-mapping-*`、`hittest-preserve-3d*`、`preserve3d-backface-hit-test-*` 測試，並移除 `tests/wpt/metadata/intersection-observer/v2/3d-transform-occlusion.html.ini`。
  - 在 `resources/demo.html` 新增互動式 3D 立方體／相交平面展示，在 `tests/scenarios/` 新增 `preserve-3d.txt`，執行 `scenarios --window` 實機 Metal 截圖目視確認。
- **每階段檢查**：改動 crate 測試、mutation test（`python3 scripts/test.py mutate`）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`python3 scripts/sanity.py` 全 7 項與 `python3 scripts/protocol_overview.py --check`。

### 分階段

預計採 3 個階段在 `0209` branch 上推進，每段開始前只確認該段細項，全數完成並通過全量驗收後 rebase 至最新 `main` 一次 fast-forward merge：

1. **第 1 階段（CSS `transform-style`、Grouping Properties、3D 累積幾何與 3D 深度 Hit Test／IO v2）**：
   - `gfx::Transform::project_point_3d`、`computed_style`（`TransformStyle` + grouping properties）、`css`（解析／序列化／動畫）、`layout`（stacking context／containing block／`geometry.rs` 3D 累積）。
   - `paint` `TransformNode::sorting_context_id`、3D 深度排序 `hit_test`／`hit_test_all` 與 `IntersectionObserver` v2 3D 遮擋判定。
2. **第 2 階段（`protocol::viz` `sorting_context_id`、`viz` `DrawPolygon` + `BspTree` 與 GPU 多邊形繪製）**：
   - `protocol::viz` 新增 `sorting_context_id: u32` 與 `MESSAGES.md` 同步。
   - `viz` 新增 `draw_polygon.rs` 與 `bsp_tree.rs`（含配額／深度安全護欄）、`WgpuRenderer` N 邊凸多邊形繪製路徑、`SurfaceAggregator` ID 隔離與 `HitTestQuery` 3D 深度命中，配齊實機 Metal GPU 像素測試。
3. **第 3 階段（`paint` 3D 平面分層、`compositor` 串接、WPT 收斂與實機視窗驗收）**：
   - `paint::layerize` 按 3D 平面分層、`compositor` 寫出 `sorting_context_id`（含 `RenderSurface` 壓平邊界）。
   - 全套 WPT `preserve-3d` 測試收斂、`resources/demo.html` 3D 立方體示範、`tests/scenarios/` 新增 `preserve-3d.txt`、`scenarios --window` 實機視窗驗收、mutation test 與 `docs/` 收尾。

## 缺點

- `viz` 新增 `DrawPolygon` + `BspTree` 幾何切割模組（約 400–550 行），需細心處理浮點容差、共面順序、近平面 `w <= 0` 與多邊形退化（以大量單元測試與 mutation test 守住）。
- 3D rendering context 內不同 3D 平面必須拆為獨立合成層，複雜 3D 場景（如數十片旋轉卡片）的 layer 數會增加；但同一平面內 2D 內容仍維持合層，且無 `preserve-3d` 的一般頁面完全零開銷。
- `SharedQuadState`、`HitTestRegion` 與 `AggregatedHitTestRegion` 各增加 4 bytes（`sorting_context_id: u32`），對記憶體與 IPC 影響可忽略。

## 理由和其他做法

- **為什麼在 Viz 用 BSP Tree 而不是 GPU Depth Buffer（Z-buffer）**：
  - GPU Z-buffer 無法正確混合半透明 3D 相交平面（先畫前景會寫入深度擋住後方半透明物），且 machopo 的每邊 anti-aliasing（`edges` 半透明羽化）在 Z-buffer 下會在交線與外邊產生挖洞黑邊；同時還需為所有 offscreen `RenderPass` 配置額外深度紋理與雙套 pipeline。BSP Tree 嚴格由遠到近繪製，兼顧半透明混合、無縫交線與零額外 GPU 紋理，與 Chromium／Firefox／WebKit 方向一致。
- **為什麼 BSP 放在 Viz 而不是放在 `compositor`（renderer 側）**：
  - 放 `compositor` 側會迫使 `protocol::viz` 傳輸可變頂點數多邊形陣列（增加 IPC 複雜度與線材體積），且無法正確處理跨行程 OOPIF 參與 3D 場景；放 Viz 端只需傳 4-byte `sorting_context_id`，並由 Viz 統一施作配額與深度護欄。
- **為什麼 grouping property 只改 used value 而保留 computed value**：
  - 符合現行 CSS Transforms Level 2 §6.2 規範與 Chrome／Firefox／Safari 行為（早期舊版才改 computed value），且讓 `getComputedStyle().transformStyle` 與 WPT 一致。
- **不做會怎樣**：
  - 3D 翻轉卡片容器、3D 立方體、3D 輪播相簿與相交 3D 頁面無法運作，且 `@supports (transform-style: preserve-3d)` 持續為 `false`，近百份 WPT `css/css-transforms/` 測試無法納管。

## 先例

- **Chromium / Blink / cc / Viz**：
  - 照做：`ComputedStyle::UsedTransformStyle3D()`（grouping property 只壓平 used value）；`TransformPaintPropertyNode::rendering_context_id` → `SharedQuadState::sorting_context_id`；`PaintArtifactCompositor` 依 3D 平面拆層、共面維持合層；`components/viz/service/display/{draw_polygon,bsp_tree}.{h,cc}` 於 Viz 端做 BSP 平面切割並由遠到近繪製；Blink `PaintLayer` 於 3D rendering context 內以射線投影 `z` 深度排序 hit test。
  - 強化：對照 machopo 的 process 邊界原則，在 `viz::BspTree` 採顯式堆疊與明確的 `MAX_BSP_POLYGONS`／`MAX_BSP_DEPTH` 防護上限且全程無 panic。
- **Firefox（WebRender）與 WebKit**：同樣以 3D rendering context + BSP / Newell 平面分割處理相交 3D 平面與半透明排序，不依賴純 Z-buffer。

## 已決定的事項

- **2026-12-13（`1A`，排序與相交平面切割架構）**：在 `protocol::viz` 的 `SharedQuadState`、`HitTestRegion`、`AggregatedHitTestRegion` 各新增 4-byte `sorting_context_id: u32`，於 Viz 端實作 `DrawPolygon` + `BspTree` 在投影空間 `(x/w, y/w, z/w)` 沿交線切割凸多邊形並由遠到近繪製（原外邊保留 per-edge AA、切割內線關 AA）。不選 `1B`（GPU Depth Buffer 會破壞半透明 3D 混合與 per-edge AA，且迫使所有 offscreen pass 配置深度紋理與雙套 pipeline）或 `1C`（在 `compositor` 切割會膨脹 IPC 協定且無法跨 OOPIF 統一排序）。對照 Chromium Viz。
- **2026-12-13（`2A`，3D Context 內成層粒度）**：在 `sorting_context_id != 0` 內僅按**不同 3D 平面**拆獨立 `PendingLayer`，同一 3D 平面內的純 2D 內容維持合層；具 grouping property 的葉元素先走獨立 `RenderSurface` 壓平，再將輸出 quad 掛上外層 `sorting_context_id` 參與 3D 排序。不選 `2B`（每個元素一律拆層會造成層數、VRAM 與共面多邊形數量爆炸）。對照 Blink `PaintArtifactCompositor`。
- **2026-12-13（`3A`，Grouping Properties 與 `getComputedStyle`）**：`getComputedStyle().transformStyle` 維持 computed value `"preserve-3d"`，全引擎統一經 `ComputedStyle::preserves_3d()` 判斷 used value（對 `overflow != visible`、`opacity < 1`、`filter`、`backdrop-filter`、`clip`、`clip-path`、`isolation: isolate`、`contain: paint` 壓平為 `flat`），而 stacking context 與 out-of-flow containing block 依 CSS Transforms 2 §6.1 與 WPT `preserve-3d-flat-grouping-properties-containing-block.html` 由 computed `preserve-3d`（非 `display: inline`）建立；`TransformStyle` 放入 `EffectsData` 既有 padding（+0 B）。不選 `3B`（於 cascade 改寫 computed value 違反現行 CSS Transforms 2 §6.2 規範與 WPT）。對照現代 Chrome／Firefox／Safari。
- **2026-12-13（`4A`，3D 深度排序 Hit Test 與 `IntersectionObserver` v2）**：在 `gfx::Transform` 新增 `project_point_3d(xy) -> Option<(local_xy, depth_z)>`，`paint::hit_test`／`hit_test_all` 與跨行程 `viz::HitTestQuery` 進入 3D rendering context 時改走收集模式並依投影深度 `z` 排序（共面容差內退回反繪製序），一般 2D 頁面零開銷；`IntersectionObserver` v2 `occluded()` 同步比對同 3D context 兩平面在重疊區的前後深度。不選 `4B`（跳過會破壞 3D 點擊與 WPT；在 renderer 建 BSP 樹做單點 hit test 屬過度開銷）。對照 Blink `PaintLayer`。
- **2026-12-13（`5A`，Viz `BspTree` 安全護欄）**：以顯式堆疊（非遞迴）實作 `BspTree` 且全程純 safe Rust 無 panic，設硬上限 `MAX_BSP_POLYGONS = 16_384` 與 `MAX_BSP_DEPTH = 64`，觸及上限時停止分裂並將剩餘多邊形收入當前節點優雅退化。不選 `5B`（無上限遞迴易被惡意 renderer 送出的斜交 3D quad 觸發 stack overflow 或 OOM）。
- **2026-12-13（`6A`，分階段與合併策略）**：在 `0209` branch 上分三階段推進，每階段完成各自測試、mutation test 與檢查，全部完成並通過全量驗收後 rebase 至最新 `main` 一次 fast-forward merge。不選 `6B`（中間 stage-merge 會提早讓 `@supports (transform-style: preserve-3d)` 在 `main` 回傳 `true` 而畫面尚未能 3D 排序，暴露半成品）。

## 待決定

核心設計決定已全部確認；各階段實作細節若有跨模組取捨，將於進入該階段前單獨確認。

## 之後的可能

- **`mix-blend-mode` 與 CSS `mask`**：實作後接入 `ComputedStyle::forces_flat_transform_style()` 即可自動滿足 CSS Transforms 2 §6.2 grouping property 壓平規則。
- **Compositor 端 3D 動畫與 `will-change: transform`**（延續 [RFC 0049](../0049-compositor-animations/README.md)）：可在現有 `sorting_context_id` 與 Viz BSP 管線上讓 3D 立方體旋轉完全在 compositor thread 60/120fps 執行。
- **Geometry Interfaces（`DOMMatrix`、`DOMPoint`、`DOMQuad`）**：直接複用 `gfx::Transform` 與 `gfx::Affine` 對 JS 暴露完整 2D/3D 矩陣物件。

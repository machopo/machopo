# RFC 0207：CSS Transforms Level 2 核心（個別變換屬性、3D 變換、透視與 `backface-visibility`）

- 開始日期：2026-12-13
- 狀態：✅ 已完成（2026-12-13）
- 進度：`progress.md`

## 摘要

實作 CSS Transforms Module Level 2 的核心功能（不含 `transform-style: preserve-3d` 及其 3D rendering context／BSP 相交平面排序，後者留待獨立 RFC）：補齊個別變換屬性（`translate`、`scale`、`rotate`）與 `scale*()` 百分比支援、全部 3D `transform` 函式（`translate3d`、`translateZ`、`scale3d`、`scaleZ`、`rotate3d`、`rotateX`、`rotateY`、`matrix3d`、`perspective()`）、容器透視屬性（`perspective`、`perspective-origin`）與 `backface-visibility`、3D `transform-origin` `z` 分量、`matrix3d(...)` CSSOM 序列化與 CSS Transforms 2 3D 四元數矩陣分解動畫插值，以及 Viz GPU 的 4×4 透視 quad 繪製（含近平面 `w <= 0` 裁切與 3D 射線反投影 hit test）。架構上對照 Chromium 區分 2D `gfx::Affine`（Canvas 2D、SVG、`compositor_paint`、`raster`/`vello_cpu`）與 4×4 `f64` `gfx::Transform`（CSS、property tree、compositor、`protocol::viz`、Viz）；在 `0207` branch 上分三階段推進（第 1 段純 renderer 一次完成全部 CSS 語法、計算與 3D 插值；第 2 段型別收斂與 GPU 透視底座；第 3 段透視成層、WPT 與真視窗驗收），全部完成後整份 rebase 並 fast-forward merge 回 `main`，保持 `main` 零半成品並徹底解除 Google 登入等現代 SPA 頁面因 `translate3d()` 宣告失效而卡死的問題。

## 動機

現況（2026-12-13，`main`）：

- `crates/css/src/effects.rs` 的 `transform` 只支援 2D 函式（`translate`、`translateX/Y`、`scale`、`scaleX/Y`、`rotate`、`rotateZ`、`skew`、`skewX/Y`、`matrix`）。只要同一條宣告混入任何 3D 函式（例如極常見的 `translate3d(0, 0, 0)`、`translate3d(-100%, 0, 0)`、`translateZ(0)`），整條宣告直接被當成無效丟棄。
- 2026-12-13 實測 `https://accounts.google.com/`：Google Material／Wiz 的步驟切換輪播容器使用 `.UXFQgc.GEcl0c .qWK5J { transform: translate3d(-100%, 0, 0) }` 搭配 `transition: transform 0.3s`。因該宣告被丟棄，點擊「Next」後 `.qWK5J` 維持 `transform: none`，下一頁（密碼頁或錯誤頁）永久停在 `overflow: hidden` 視口右側之外，且因 `transitionend` 永不觸發而使舊面板與藍色進度條永遠鎖死。
- 個別變換屬性 `translate`、`scale`、`rotate`（Baseline Widely）尚未實作，且 `scale()` 尚不支援 `<percentage>`；`perspective`、`perspective-origin`、`backface-visibility` 皆尚未支援。
- `crates/gfx/src/lib.rs` 的 `gfx::Transform` 雖已在 [RFC 0137](../0137-layer-transforms/README.md) 把介面照 4×4 設計，實際儲存仍是 2D `[f32; 6]`，且矩陣動畫插值採 CSS Transforms 1 的 2D 分解而非 Chrome 統一採用的 3D 四元數 `f64` 分解；`transform-origin` 的 `z` 分量雖已解析並存於 `ComputedStyle`，在排版與繪製時完全未生效。
- `tests/wpt/include.txt` 中已納管的 `css/css-transforms/animation/` 與 `parsing/` 目錄尚有大量 `.ini` 預期失敗集中於個別變換屬性、`perspective`、`backface-visibility` 與 3D 矩陣插值。

**目標**

1. 支援個別變換屬性 `translate`、`scale`、`rotate` 與 `scale*()` 百分比，依 CSS Transforms 2 §4 順序（`translate → rotate → scale → transform`）繞 3D `transform-origin` 合成。
2. 支援全部 3D `transform` 函式（`translate3d`、`translateZ`、`scale3d`、`scaleZ`、`rotate3d`、`rotateX`、`rotateY`、`matrix3d`、`perspective()`）、`perspective`、`perspective-origin` 與 `backface-visibility`（含 legacy 純別名 `-webkit-perspective`、`-webkit-perspective-origin`、`-webkit-backface-visibility`；暫不註冊 `transform-style`）。
3. 區分 2D `Affine`（Canvas 2D、SVG、`PaintOp`、`vello_cpu`）與 4×4 `f64` `Transform`（CSS、property tree、compositor、Viz）；補齊 CSS Transforms 2 §2.3 的 3D 矩陣分解與四元數 `slerp` 插值，及 `getComputedStyle().transform` 的 `matrix(...)`／`matrix3d(...)` 序列化。
4. 無透視的 3D 變換（如 `translate3d`、`translateZ`、無透視的 `rotateX/Y/3d`）在完整 4×4 乘積後仍以精確 2D 仿射直接交由 `vello_cpu` 繪製，不增加多餘合成層；帶透視的 3D 變換與 `perspective` 容器子元素自動升級為獨立 compositor layer／`RenderSurface`，由 Viz GPU (`WgpuRenderer`) 畫出透視正確的 4×4 projective quad，並正確處理近平面 `w <= 0` 裁切、`backface-visibility: hidden` 背面剔除、3D 射線反投影 hit test（含 OOPIF）與 3D `getBoundingClientRect()`／`IntersectionObserver` 投影。
5. 守住既有記憶體與安全防線：`ComputedStyle <= 176 B`、`css::properties::Value <= 24 B`、純 safe Rust 零新增 `unsafe`、`protocol::viz` 遵守 [RFC 0204](../0204-process-boundary-checks/README.md) 的 `MaxWireLen` 與不可信輸入檢查。

**不在範圍內**

- `transform-style: preserve-3d`、3D rendering context（`3d_sorting_context_id`）、CSS Transforms 2 §6.2 grouping property 強制壓平規則、相交 3D 平面切割（`cc::BspTree` + `viz::DrawPolygon` 空間分割）與 3D 深度排序 hit test：獨立為後續 RFC，避免單份 RFC 規模過大並維持清晰的審查與突變測試邊界（已決定 `0-1A`）。
- 讓 2D/3D `transform` 本身成為一般 compositing reason（如 `will-change: transform` 或 compositor thread 驅動的 transform 動畫，見 [RFC 0049](../0049-compositor-animations/README.md)）：本 RFC 僅對 `vello_cpu` 無法表達的透視 3D 變換升級為獨立合成層，動畫維持 main-thread 插值。
- `DOMMatrix`／`DOMMatrixReadOnly`／`DOMPoint` JS Geometry Interfaces（Canvas 2D 與 SVG 繼續使用現有 2D 介面）。
- SVG 元素上的 3D 變換與 `perspective`（SVG 幾何查詢 `getCTM`/`getScreenCTM` 與 `vello_cpu` SVG 路徑維持 2D 投影）。
- `vello_cpu` 軟體 projective warp 路徑（machopo 一律經由 wgpu Viz 合成，不走軟體合成）。

**要解決的 `docs/limitations.md` 裡的限制**

- 「Style」第 1 條：`transform` 只有 2D 函式、含 3D 函式時整條宣告無效、沒有個別的 `rotate`/`scale`/`translate` 屬性與 `perspective`、`backface-visibility`（完成後刪去對應項目，保留 `transform-style: preserve-3d` 尚未支援的說明）。
- 「Style」Transition 和 CSS animation 條目：`transform` 清單剩餘部分用 CSS Transforms 1 的 2D 分解插值且矩陣為 `f32`（完成後改為 3D 四元數 `f64` 分解，刪除此限制）。
- 「Bindings 和 DOM API」`IntersectionObserver` 條目：「沒有 3D transform」（完成後移除 3D transform 的例外，僅保留 `preserve-3d` 說明若適用）。

## 設計概要

對網頁作者而言：

- `transform: translate3d(-100%, 0, 0)`、`translateZ(0)`、`rotateY(45deg)`、`perspective(800px) rotateX(20deg)`、`matrix3d(...)` 都能正確解析、計算、過渡動畫與繪製，不再整條失效。
- 個別變換屬性 `translate: 10px 20px 5px`、`rotate: y 45deg`、`scale: 150% 80%` 可獨立動畫並與 `transform` 依標準順序合成。
- 父容器設定 `perspective: 600px; perspective-origin: 50% 25%` 時，子元素旋轉呈現真實透視縮放；背面朝向觀察者且設了 `backface-visibility: hidden` 的翻牌卡片會正確隱藏且不可點擊。
- 元素轉到攝影機近平面之後（`w <= 0`）不會出現整張圖形爆裂或反轉，會正確沿近平面裁切；點擊透視變形後的按鈕能精準命中對應座標。
- `getComputedStyle(el).transform` 在 2D 結果回傳 `matrix(...)`，3D 或透視結果回傳 `matrix3d(...)`。

對改 machopo 的人而言：

- `crates/gfx` 提供兩個職責明確的矩陣型別（對照 Chromium）：
  - 2D 仿射矩陣（24 B，給 Canvas 2D、SVG、`compositor_paint::PaintOp`、`raster`/`vello_cpu` 等純 2D 路徑，零膨脹）。
  - 4×4 變換矩陣（內部 `f64`，給 `computed_style`、`paint` property tree、`compositor`、`protocol::viz`、`viz`、`layout` 幾何查詢）。
- CSS 屬性、動畫與非透視 3D 變換全在 renderer 內部完成（第 1 階段），完全不碰跨行程協定；透視 3D 才透過 `compositor`／`protocol::viz`／`viz` 的 4×4 矩陣交給 GPU 畫 projective quad。

## 詳細設計

### 1. 矩陣型別切分與 3D 數學（`crates/gfx/`）

照已決定事項 `0-2A`（M1）、`1A-1` 與 `P-A`，對照 Chromium 的 `blink::AffineTransform` 與 `gfx::Transform`：

- **2D 仿射矩陣 `gfx::Affine`**：保留 `[f32; 6]`（24 B），專供規範上純 2D 的呼叫端使用：`crates/compositor_paint`（`PaintOp::Concat`、`PaintOp::SetMatrix`、gradient/pattern shader）、`crates/raster`（`vello_cpu` playback）、`crates/dom_api/src/canvas.rs`、`crates/dom_api/src/svg_geometry.rs`、`crates/layout/src/svg*.rs` 與 `gfx::Path::transform`。
- **4×4 變換矩陣 `gfx::Transform`**（對照 Chromium `gfx::Transform`；實作期曾於第 1 階段短暫以 `gfx::Transform4x4` 隔離在 renderer 內部，第 2 階段隨 `protocol::viz`／`compositor`／`viz` 正式收斂為 `gfx::Transform` 並把純 2D 呼叫端切為 `gfx::Affine`）：
  - 採欄主序 `[f64; 16]`（128 B，對應 CSS `matrix3d()` 與 OpenGL／Chromium `ColMajor` `m11..m44`，`m[col * 4 + row]`，避免轉置錯亂；對 2D 純平移／單位矩陣提供快路徑減少乘法成本）。
  - 建構子：`translate_3d(x, y, z)`、`scale_3d(x, y, z)`、`rotate_x/y/z(deg)`（四分之一圈精確 sin/cos，沿用既有 `sin_cos_degrees`）、`rotate_3d(x, y, z, deg)`（向量歸一化；零向量回 identity）、`skew(ax, ay)`、`perspective(d)`（依 CSS Transforms 2 §2.1 與 WPT `perspective-zero*.html` 實測，非負長度夾至下限 `d.max(1.0)` 後 `m34 = -1/d`）、`from_affine(Affine)`。
  - 判斷與轉換：`is_identity()`、`is_2d()`（第 3 欄、第 3 列、第 4 列與單位矩陣相同）、`has_perspective()`（第 4 列非 `[0, 0, 0, 1]`）、`is_flat()`（第 3 欄為 `[0, 0, 1, 0]`）、`is_invertible()`（4×4 行列式非零且有限；非可逆矩陣如 `scaleZ(0)`、`scale: 1 1 0` 依 CSS Transforms 1 §5 & 2 §2 隱藏該元素與整個子樹）、`flatten()`（歸零第 3 列與 `m31/m32/m34`，設 `m33 = 1`，對照 `gfx::Transform::Flatten`）、`to_2d_affine() -> Option<Affine>`（無 x/y 透視且 `w > 0` 時精確投影到 `z=0` 的 2D 仿射）、`inverse_2d_projection()`（`flatten().inverse()`，3D 射線平面反投影原語）、`as_translation()`、`preserves_2d_axis_alignment()`、`is_back_face_visible()`（對照 `gfx::Transform::IsBackFaceVisible`）。
  - 運算與投影：
    - `then(&self, inner: &Self) -> Self`（4×4 矩陣乘法，有限值保護）。
    - `inverse(&self) -> Option<Self>`（4×4 伴隨／LU 反矩陣，`det` 檢查有限且非零）。
    - `map_point_2d(p) -> Option<PointF>`（齊次乘法後除以 `w`，`w <= 0` 回 `None`）；`map_point_4d([x, y, z, w]) -> [f64; 4]`（供近平面裁切使用）。
    - `project_point_2d(screen_p) -> Option<PointF>`（**hit test 反投影**：給定目標平面 `(x, y)`，求解原 `z = 0` 平面上映射到 `(x, y)` 的 `(u, v)`，對照 Blink `gfx::Transform::ProjectPoint`；對無透視或有透視 4×4 皆適用，且不依賴把 `z` 寫死為 0 再直接乘反矩陣——後者在有 3D 旋轉時是錯的！）。
    - `map_rect(rect) -> RectF`（透視矩陣時先對四邊形做 `w > ε` 近平面裁切，再將裁後頂點除以 `w` 取外接矩形，避免單角 `w <= 0` 導致 bounding box 翻轉到無限遠）。
    - `scale_components_2d()`（對照 cc `ComputeTransform2dScaleComponents`：無透視取基向量長度；有透視時取矩陣投影在 layer 範圍內的估計縮放或 `1.0` 保底夾限，避免透視奇異點爆出上萬倍 raster scale）。
  - **3D 矩陣分解與四元數插值（CSS Transforms 2 §2.3）**：
    - `Decomposed3d`：`translate: [f64; 3]`、`scale: [f64; 3]`、`skew: [f64; 3]`（`xy`, `xz`, `yz`）、`perspective: [f64; 4]`、`quaternion: [f64; 4]`。
    - 依 W3C CSS Transforms 2 §2.3（`Decomposing a 3D matrix`、`Interpolating decomposed 3D matrices`、`Recomposing to a 3D matrix`）實作 `slerp`（含 `dot < 0` 取最短弧），取代現有 2D `Decomposed`，使所有矩陣插值（含 2D 翻轉與 skew）對齊 Chrome 行為。

### 2. CSS 語法、ComputedStyle、CSSOM 與動畫（`crates/css/`、`crates/computed_style/`、`crates/style/`、`crates/layout/`）

- **新增屬性（`crates/css/src/properties.rs`）**：
  - `Translate`（`"translate"`）：`none | <length-percentage> [ <length-percentage> <length>? ]?`（注意第 3 個分量 `z` 只能是 `<length>`，不可為 `<percentage>`）。
  - `Scale`（`"scale"`）：`none | [ <number> | <percentage> ]{1,3}`（百分比轉除以 100 的數值；預設 `y = x`、`z = 1`）。
  - `Rotate`（`"rotate"`）：`none | <angle> | [ x | y | z | <number>{3} ] && <angle>`（解析順序可交換，如 `45deg x` 與 `x 45deg` 皆合法）。
  - `Perspective`（`"perspective"`，含 legacy 純別名 `"-webkit-perspective"`）：`none | <length [0,∞]>`（負值無效；不做無單位數字 legacy 怪癖；`0px` 合法且在計算透視矩陣時依規範與 WPT／Blink 行為決定夾限）。
  - `PerspectiveOrigin`（`"perspective-origin"`，含 legacy 純別名 `"-webkit-perspective-origin"`）：`<position>`（與 `transform-origin` 的 2D 部分類似，允許 1–4 值語法或複用既有 `background-position` 解析，初始值 `50% 50%`）。
  - `BackfaceVisibility`（`"backface-visibility"`，含 legacy 純別名 `"-webkit-backface-visibility"`）：`visible | hidden`（初始值 `visible`）。
  - 既有 `Transform` 擴充：
    - `translate3d(<lp>, <lp>, <length>)`、`translateZ(<length>)`
    - `scale(<num|%> [, <num|%>]?)`、`scaleX/Y/Z(<num|%>)`、`scale3d(<num|%>, <num|%>, <num|%>)`
    - `rotate3d(<num>, <num>, <num>, <angle>)`、`rotateX(<angle>)`、`rotateY(<angle>)`、`rotateZ(<angle>)`
    - `matrix3d(<num>{16})`
    - `perspective(<length [0,∞]> | none)`（Transforms 2 允許 `perspective(none)`）
- **`ComputedStyle` 與記憶體預算（`crates/computed_style/src/lib.rs`，已決定 `3B`）**：
  - 全部新屬性皆非繼承，絕不放 `ComputedStyle` 本體（守住 `size_of::<ComputedStyle>() <= 176 B`）；`crates/css/src/properties.rs` 中大於 16 B 的新 `Value` 變體以 `Box` 裝箱（守住 `size_of::<Value>() <= 24 B`）。
  - **`EffectsData`**：加入 `backface_visibility: BackfaceVisibility`（1 B，佔既有 `transform_box` 旁 padding，**+0 B**）與 `individual_transforms: Option<Arc<IndividualTransforms>>`（**+8 B**，內含 `translate`、`scale`、`rotate`；未設個別變換的元素維持 `None` 零分配，`EffectsData` 總計僅 ~80–88 B，不連累只用 `box-shadow` 或 2D `transform` 的元素）。
  - **`RareNonInherited`**：加入低頻容器屬性 `perspective: Option<f32>`（8 B）與 `perspective_origin: Position2D`（32 B），與既有 `rare.filter`／`rare.backdrop_filter` 一致。`ComputedStyle::PartialEq`、`EffectsData::PartialEq` 與 `RareNonInherited::PartialEq` 同步展開所有新欄位。
  - `TransformOperation` 擴充 3D 變體：`Translate3d(LengthPercentage, LengthPercentage, f32)`、`Scale3d(f32, f32, f32)`、`Rotate3d(f32, f32, f32, f32)`、`Perspective(Option<f32>)`、`Matrix3d(Box<[f64; 16]>)`（或統一 4×4 `Box` 避免撐大 `TransformOperation` enum）。
  - 新增共用方法 `ComputedStyle::has_transform(&self) -> bool`（`!transform.is_empty() || translate.is_some() || scale.is_some() || rotate.is_some()`）與 `has_perspective(&self) -> bool`（`perspective.is_some()`）。
  - `ComputedStyle::transform_matrix(&self, box_size: SizeF) -> gfx::Transform`：依 CSS Transforms 2 §4 以 3D `transform-origin (ox, oy, oz)` 合成 `T(ox, oy, oz) * translate * rotate * scale * transform * T(-ox, -oy, -oz)`。
  - `ComputedStyle::perspective_matrix(&self, box_size: SizeF) -> Option<gfx::Transform>`：若 `perspective` 非 `none`，以 `perspective-origin (px, py)` 合成 `T(px, py, 0) * perspective(d) * T(-px, -py, 0)`。
- **Stacking Context、Containing Block、Scroll Anchoring 與 StyleDifference（`crates/computed_style/`、`crates/layout/`）**：
  - `is_stacking_context()`：`has_transform() || has_perspective()` 建立 stacking context（`backface-visibility: hidden` 不建立）。
  - `contains_out_of_flow()`（`crates/layout/src/lib.rs`）：`has_transform() || has_perspective()` 建立 absolute 與 fixed 後代的 containing block（注意核對根元素 `<html>` 與 Blink 行為）。
  - `disables_scroll_anchoring()`：將 `translate`/`scale`/`rotate` 變更納入。
  - `StyleDifference::between()`：對照 `docs/architecture.md` 的「快取和增量：加新東西時要跟著改的地方」——`has_transform()` 或 `has_perspective()` 在有無之間切換會改變 stacking context／containing block 須觸發 layout/fragment 重建；僅數值改變（含 `perspective-origin`、`backface-visibility`、`transform-origin.z`）為 paint-only（不觸發 taffy 重排），並同步將新輸入納入 `paint` 的 `WalkInputs` 防快取漏更新。
- **CSSOM 序列化（`crates/css/src/computed.rs`）**：
  - `getComputedStyle(el).transform`：對盒子算出 `transform` 屬性自身（不含 `translate`/`scale`/`rotate`！）的 4×4 矩陣，若 `is_2d()` 輸出 `matrix(a, b, c, d, tx, ty)`，否則輸出 `matrix3d(m11, ..., m44)`（照 CSS Transforms 2 §6 與 WPT `transform-computed.html`）。
  - `translate`/`scale`/`rotate`/`perspective`/`perspective-origin`/`backface-visibility` 與 `transform-origin`（`z != 0` 時輸出 3 值）皆按規範與 Chrome 序列化。
- **動畫與插值（`crates/css/src/interpolate.rs`）**：
  - `TransformOperation` 配對前綴插值規則依 CSS Transforms 2 §2.2：`translate*` 同屬平移原始型、`scale*` 同屬縮放原始型、`rotate*` 同軸直接插值角度／不同軸走 3D 矩陣分解、`perspective()` 以 `1/d` 插值（`none` 對應 `1/d = 0`）；其餘不匹配尾段改用 `Decomposed3d` 四元數插值。
  - `Translate`、`Scale`、`Rotate`（同軸直接插角、異軸或含 `none` 轉四元數 `slerp`）、`Perspective`（`1/d` 空間插值，`none` 視同 `∞` 除非規範要求離散，實作時對照 WPT `perspective-interpolation.html`）、`PerspectiveOrigin`、`TransformOrigin`（含 `z`）、`BackfaceVisibility`（離散）。

### 3. Property Tree、繪製、成層與 3D Hit Test（`crates/paint/`、`crates/compositor/`、`crates/renderer/`）

- **Property Tree（`crates/paint/src/property_trees.rs`）**：
  - `TransformNode`：
    - `matrix: gfx::Transform`（4×4，由本節點到 parent）。
    - `flattens_inherited_transform: bool`：容器 `perspective` 節點不對直接子元素壓平；一般元素盒（`fragment.node.is_some()`）、被提昇自內層 DOM 的 out-of-flow 盒子與位於 inline 元素內的 block-in-inline／atomic inline（由 `layout::child_inherits_perspective` 判定）皆會壓平祖先 `perspective`，嚴格遵守 CSS Transforms 2 §3「`perspective` 僅作用於直接 DOM 子元素」規則。
    - `backface_hidden: bool`：記錄元素是否設 `backface-visibility: hidden`。
  - `to_root()`、`backface_culled()` 與 `singular_transforms()` 皆以記憶化遞迴計算（相容增量 pre-paint 節點槽位重用導致的 parent 索引亂序）；不可逆 4×4 變換（如 `scaleZ(0)`）會沿子樹向下傳遞隱藏（即使後代壓平繼承變換）。
  - 容器 `perspective` 建為獨立子節點（Blink 的 `ObjectPaintProperties::Perspective()`，掛在容器內容／捲動節點之前、子元素之前），確保 `perspective` 作用於子元素而不作用於容器自身邊框與背景；單位變換（如 `translateZ(0)`）不把 subpixel 排版偏移烘焙進 `TransformNode`，保留與無變換盒子一致的裝置像素對齊。
- **繪製分流與透視成層（`crates/paint/src/lib.rs`、`crates/paint/src/layerize.rs`）**：
  - **背面剔除與不可逆／背後裁切**：若節點（或祖先）為 `backface_culled` 或完全落在攝影機背後（`m[3] == 0 && m[7] == 0 && m[15] <= 0`），display list 與 hit test 皆略過；`singular`（如 `scaleZ(0)`）在非升層路徑以零矩陣收斂渲染像素為 0 並自 hit test／升層剔除。
  - **無透視 3D 變換（`rel.to_2d_affine().is_some()` 且無透視捲動層 Z 輸出）**：直接以精確 2D 仿射交由 `vello_cpu` 繪製——**零額外合成層、零離屏 pass**，包括 `translate3d(-100%, 0, 0)`、`translateZ(0)`、無透視的 `rotateY(60deg)` 皆走快路徑。
  - **有透視 3D 變換（`composited_perspective_of`：`rel.to_2d_affine().is_none()` 或位於帶透視之非根捲動層下且未壓平並具非零 Z 輸出）**：
    - `layerize.rs` 將該子樹升級為獨立 `PendingLayer`（`PendingLayer::perspective` + `perspective_clip` 外層祖先裁切，將外層 `filter` 移交 compositor，採緊貼裝置像素外框 `enclosing_snap` 防擴張跨過 `w = 0`），`PaintedLayer` 與 `LayerSpace::to_layer_4x4` 優先使用 `to_ancestor` 直算相對矩陣消除逆矩陣 `1e-17` 雜訊，使 3D 透視旋轉動畫維持穩定 `LayerId` 且**零 raster invalidation**；層內純 2D 內容由 `vello_cpu` raster 成 tile，再把完整 4×4 矩陣交給 Viz GPU 透視合成。
- **幾何查詢與 Hit Test（`crates/paint/src/hit_test.rs`、`crates/paint/src/intersection.rs`、`crates/layout/src/geometry.rs`）**：
  - `getBoundingClientRect()` / `getClientRects()`：透過 4×4 `map_rect`（含近平面裁切）投影到 viewport。
  - `hit_test` 與 `compositor` 的 `scroll_hit_test` / `frame_attribution`：全部改用 4×4 `project_point_2d`（射線與 `z=0` 平面求交），遇 `backface_hidden && is_back_face_visible()` 或退化／`w <= 0` 時視為未命中。
  - `IntersectionObserver`：透過 4×4 矩陣投影 target bounds 與 clip（在 `Mapper` 支援 4×4）。

### 4. 跨行程協議與 Viz GPU 4×4 透視繪製（`crates/protocol/src/viz.rs`、`crates/compositor/`、`crates/viz/`）

- **`protocol::viz`（遵守 [RFC 0204](../0204-process-boundary-checks/README.md) K1 規則，已決定 `2-1B`）**：
  - `SharedQuadState::quad_to_target_transform`、`HitTestRegion::transform` 與 `AggregatedHitTestRegion::transform` 直接攜帶 `gfx::Transform`（`[f64; 16]`，128 B 固定 `MaxWireLen`，不增加任何無界欄位），直到 Viz 寫入 GPU shader uniform 時才轉 `f32`。
  - `CompositorFrame::check` 維持現有慣例（[RFC 0137](../0137-layer-transforms/README.md#L70)）：非有限或奇異矩陣不判壞訊息，由 Viz 安全跳過繪製；`HitTestRegion` 的 `transform_is_finite` 同步檢查 16 個分量。
  - 執行 `python3 scripts/protocol_overview.py` 確認 `crates/protocol/MESSAGES.md` 同步。
- **Viz 聚合與 GPU 透視繪製（`crates/viz/src/surface_aggregator.rs`、`crates/viz/src/wgpu_renderer.rs`）**：
  - `SurfaceAggregator`：以 4×4 矩陣乘法組合跨 `Surface`（OOPIF）的 `quad_to_target_transform` 與 `HitTestRegion::transform`（`HitTestAggregator` 的快路徑反投影同步改用 `project_point_2d`）。
  - `WgpuRenderer`：
    - 每個 quad 的 4 個本地角點以 4×4 矩陣映射到齊次目標空間 `(x, y, z, w)`。
    - **近平面裁切（`w <= ε`）**：若 4 角全部 `w <= ε` 直接剔除；若部分角 `w <= ε`，以齊次 Sutherland-Hodgman 沿 `w = ε`（如 `1e-4`）裁成 3–5 個頂點的凸多邊形（同步線性插值 UV 與各邊距離），再以 triangle fan 送入頂點緩衝區；頂點輸出 `position = [ndc_x * w, ndc_y * w, 0.0, w]`，讓 GPU 硬體自動執行**透視正確的 UV 插值**（不再退化成仿射貼圖扭曲！）。
    - **Per-edge AA**：沿用既有 `@interpolate(linear) edges: vec4<f32>`，對透視變形後外邊重新以螢幕空間邊向量計算外推半像素與邊距離，確保透視旋轉邊緣無鋸齒且 tile 之間無接縫。
    - `backdrop-filter` 遇到透視祖先時，`backdrop_vertices` 同步使用 4×4 反投影或由 `RenderSurface` 隔離。
- **`compositor`（`crates/compositor/`）**：
  - `TransformNode` 升級 4×4；可視範圍、interest rect、damage 與 `ideal_contents_scale` 針對透視矩陣做好近平面裁切與 scale 上下限防禦，避免視點極近時爆出過多 tile 觸發記憶體上限。

### 測試

- **單元與整合測試**：
  - `gfx`：4×4 乘法、反矩陣、3D 旋轉（含四分之一圈精確值與零軸）、`project_point_2d` 射線求交、近平面 `w <= 0` `map_rect`、`is_back_face_visible`、`Decomposed3d` 3D 分解／四元數 `slerp`／重組（含翻轉、skew、透視、奇異矩陣）。
  - `css`／`computed_style`／`style`／`layout`：全部新屬性與 3D 函式解析／無效拒收／序列化（`matrix` vs `matrix3d`）、`translate → rotate → scale → transform` 合成順序、`ComputedStyle <= 176 B` 與 `Value <= 24 B` 斷言、stacking context／containing block／scroll anchoring／`StyleDifference`、3D 動畫插值。
  - `paint`／`compositor`／`protocol`／`viz`：透視層自動升級、無透視 3D 走 2D 快路徑不裂層、`backface-visibility: hidden` 繪製與 hit test 剔除、`WgpuRenderer` offscreen 像素測試（透視梯形縮放、透視正確 UV 棋盤格無扭曲、部分角 `w <= 0` 近平面裁切不爆裂、per-edge AA 無接縫、OOPIF 透視 hit test）。
- **WPT 與 reftest**：
  - 收斂既有 `tests/wpt/metadata/css/css-transforms/animation/` 與 `parsing/` 下的 `.ini`（大量既有失敗預期轉綠），並於 `tests/wpt/include.txt` 納管 `css/css-transforms/` 的 3D（非 `preserve-3d`）、`perspective`、`backface-visibility` 與個別變換屬性 reftest／testharness 測試。
  - 補上 `resources/demo.html` 3D 變換互動示範區塊（透視翻牌卡片、`translate3d` 滑動、個別 `rotate`/`scale`/`translate`）與對應 `tests/scenarios/` 情境；因第 2 段改動 `crates/viz/src/wgpu_renderer.rs`，於 macOS Metal 執行 `python3 scripts/test.py scenarios --window` 目視核對截圖。
- **每階段檢查**：改動 crate 測試、mutation test（`python3 scripts/test.py mutate`）、`python3 scripts/sanity.py docs`、`boundary`、`deps`、`numerics`，第 2 段起補跑 `python3 scripts/protocol_overview.py --check`。

### 分階段

預計採 3 個階段在 `0207` branch 上推進（依已決定 `4B`，第 1、2 階段不單獨 merge 回 `main`，全部 3 個階段完成、rebase 至最新 `main` 並通過全套驗收後一次 fast-forward merge 回 `main`；第 2、3 階段的待決細項於進入各該段前確認）：

1. **第 1 階段（純 renderer、零 IPC 變動：完整 CSS 語法、數學與動畫）**：
   - `gfx` 新增 4×4 `f64` 過渡型別 `gfx::Transform4x4`（含 `Decomposed3d` 3D 四元數分解、3D 射線反投影 `project_point_2d`、近平面裁切 `map_rect`、`is_back_face_visible`）。
   - 一次完成全部 CSS 語法、計算、`ComputedStyle`（`3B`）、CSSOM 與動畫（`4B`）：個別變換屬性 `translate`、`scale`、`rotate`（含 `scale*()` 百分比）、全部 3D `transform` 函式（含 `perspective()` 與 `matrix3d()`）、`perspective`、`perspective-origin`、`backface-visibility`（含三個 `-webkit-*` 純別名，`2A`）、`transform-origin` `z`、`getComputedStyle` `matrix(...)`／`matrix3d(...)` 序列化與無損 round-trip、3D 四元數動畫插值、stacking context／containing block／scroll anchoring／`StyleDifference`。
   - 非透視 3D 繪製、`backface-visibility: hidden` 背面剔除、3D hit test 與 `getBoundingClientRect`；收斂 WPT `css/css-transforms/parsing/` 與 `animation/` 預期失敗（`protocol::viz`／`compositor`／`viz` 零改動）。
2. **第 2 階段（型別命名收斂 + GPU 透視底座：`gfx` + `protocol::viz` + `compositor` + `viz`）**：
   - `gfx` 完成最終命名收斂（`1A-1`）：Canvas、SVG、`compositor_paint`、`raster` 等 2D 路徑改用 `gfx::Affine([f32; 6])`，`gfx::Transform` 升級為 4×4 `[f64; 16]`（移除過渡名 `Transform4x4`）。
   - `protocol::viz` 的 `SharedQuadState`、`HitTestRegion` 升級 4×4 並通過 K1 `MaxWireLen` 檢查與 `protocol_overview.py`。
   - `compositor` 4×4 property tree、透視理想 raster scale 防禦與 3D 射線 hit test；`browser::input_router` 升級 4×4 反投影。
   - `viz` `SurfaceAggregator` 與 `WgpuRenderer` 4×4 透視 quad、近平面 `w <= 0` 裁切、透視正確 UV 插值與 per-edge AA，配齊 offscreen GPU 像素測試。
3. **第 3 階段（透視成層、全鏈路打通、WPT 與真視窗驗收）**：
   - `paint` 實作 `perspective` 容器節點（`flattens_inherited_transform` 傳遞規則）與透視 3D 自動升級獨立合成層／`RenderSurface`，接通 `IntersectionObserver` 4×4 投影與跨行程 OOPIF 3D hit test。
   - WPT `css/css-transforms/` 3D（非 `preserve-3d`）、`perspective`、`backface-visibility` reftest／testharness 納管、`resources/demo.html` 3D 示範、情境測試、`scenarios --window` macOS Metal 真視窗驗收與文件收尾（更新 `docs/limitations.md`），最後 rebase 至最新 `main` 並整份 fast-forward merge。

## 缺點

- `SharedQuadState` 與 `HitTestRegion` 的矩陣由 24 B（6 個 `f32`）增至 128 B（16 個 `f64`，`2-1B`），每個 `SharedQuadState` 多 104 B 的 IPC 與記憶體成本（換取記憶體與線材完全 bit-identical、Viz 3D hit test 保有 `f64` 精度且零額外線材轉換；單幀通常僅數個～數十個 `SharedQuadState`，對本機 IPC 開銷微乎其微）。
- 凡含透視的 3D 元素都會強制拆成獨立合成層／`RenderSurface`，若單頁有大量各自帶 `perspective()` 的獨立卡片會增加 layer 與 tile 數量（與 Chromium 透視成層行為類似）。
- 在後續 `preserve-3d` RFC 完成之前，需要多層 3D 立方體或相交 3D 卡片的網頁仍無法使用 `transform-style: preserve-3d`（且 `@supports (transform-style: preserve-3d)` 回傳 `false`）。
- 4×4 `f64` 矩陣在 `paint`／`compositor` 節點中佔 128 B（較原本 24 B 大），僅影響真正帶有 `TransformNode` 的元素（多數元素無 `TransformNode`）。

## 理由和其他做法

- **為什麼把 `preserve-3d` + BSP 切到下一份 RFC（已決定 `0-1A`）**：
  - 整套 CSS Transforms 2 含 `preserve-3d` 與相交多邊形 BSP 樹切割規模達 ~2.4（超大型巨石），且 BSP 切割是與矩形 quad 管線正交的幾何演算法；先完成本 RFC 即可覆蓋絕大多數真實網頁與 Google 登入卡死問題，審查與測試品質更可控。
- **為什麼拆出 2D `Affine` 與 4×4 `Transform`（已決定 `0-2A`）**：
  - 不選全 workspace 改 4×4（M2）：Canvas 2D、SVG、`PaintOp::Concat`、gradient/pattern shader 在規範上皆為純 2D，強升 4×4 會讓所有 2D display list 體積膨脹 2.6 倍以上卻毫無收益；拆分完全對齊 Chromium 的 `AffineTransform` vs `gfx::Transform`。
- **為什麼透視交由 Viz GPU 畫而不寫 `vello_cpu` 軟體 projective warp**：
  - `vello_cpu`（kurbo）僅原生支援 2D 仿射；machopo 已統一經 wgpu Viz 合成（[RFC 0056](../0056-wgpu-everywhere/README.md)），而且 [RFC 0137](../0137-layer-transforms/README.md) 已讓 Viz 頂點使用 `vec4` 齊次座標與 `@interpolate(linear)`，讓 GPU 做透視正確插值既快又無需維護雙路徑。
- **不做會怎樣**：
  - 包括 Google Accounts 在內，凡在 `transform` 中寫了 `translate3d(...)` 或 `translateZ(0)` 的現代網頁（幾乎遍及 Material UI、Bootstrap、Tailwind、各大 SPA 框架）整條變換與轉場動畫都會直接失效，甚至造成頁面流程卡死。

## 先例

- **Chromium / Blink / cc / Viz**：
  - 照做：區分 `blink::AffineTransform`（2D，Canvas/SVG/Skia 2D）與 `gfx::Transform`（4×4 `double`，CSS／property tree／cc／Viz）；CSS Transforms 2 合成順序 `translate → rotate → scale → transform`；3D 矩陣分解與四元數 `slerp`（`gfx::DecomposeTransform`）；`perspective` 作為獨立的 `TransformPaintPropertyNode` 子節點套用於子元素；`ProjectPoint` 射線反投影 hit test；`IsBackFaceVisible` 背面剔除；透視 quad 經齊次近平面裁切（`viz::DrawPolygon`）後交 GPU 做透視正確紋理插值與 per-edge AA。
  - 暫不照做（留待後續 RFC）：`transform-style: preserve-3d`、`3d_sorting_context_id`、`cc::BspTree` 相交平面切割、`will-change: transform` 與 compositor-threaded 動畫。
- **Firefox（WebRender）與 WebKit**：同樣以 4×4 矩陣走合成器 GPU 透視繪製並做近平面裁切；2D Canvas／SVG 與 3D CSS 矩陣亦分層處理。

## 已決定的事項

2026-12-13 確認：

1. **`0-1A`（範圍切分，方案 1）**：本 RFC 涵蓋 CSS Transforms Level 2 核心（個別變換屬性 `translate`/`scale`/`rotate`、全部 3D 函式、`perspective`／`perspective-origin`、`transform-origin` `z`、`backface-visibility`、3D 四元數動畫插值、Viz GPU 4×4 透視繪製＋近平面 `w <= 0` 裁切＋3D hit test）；`transform-style: preserve-3d`、3D rendering context、grouping property 壓平與 BSP 相交平面切割拆為後續獨立 RFC。不選一次包成 ~2.4 規模的單一巨石 RFC，避免審查與測試戰線過長。
2. **`0-2A`（矩陣型別切分，M1）**：對照 Chromium `AffineTransform` vs `gfx::Transform`，Canvas 2D、SVG、`compositor_paint`／`PaintOp`、`raster`/`vello_cpu` 等純 2D 路徑改用 24 B 的 2D 仿射型別；CSS、property tree、compositor、Viz 升級為 4×4 矩陣。不選全 workspace 共用單一 4×4 矩陣（避免膨脹 2D display list 與熱路徑）。
3. **`1A-1` + `P-A`（`gfx` 命名、過渡切法與精度）**：最終命名對齊 Chromium——2D 路徑用 `gfx::Affine([f32; 6])`（24 B），4×4 路徑用 `gfx::Transform`（欄主序 `[f64; 16]`，128 B，對齊 Chromium 以 `double` 防長頁面座標與透視反矩陣精度崩壞；不選 `[f32; 16]` `P-B` 與反轉命名 `1B`）。過渡切法採 `1A-1`：第 1 階段先新增 `gfx::Transform4x4` 使第 1 階段 diff 完整留在 renderer 內部、零 `protocol`/`compositor`/`viz` 改動，第 2 階段統一將 `gfx::Transform` 升級為 4×4、2D 呼叫端切為 `gfx::Affine` 並移除過渡名。
4. **`2A`（Legacy `-webkit-*` 別名與 `transform-style`）**：新增標準 `translate`、`scale`、`rotate`、`perspective`、`perspective-origin`、`backface-visibility`，並比照既有 `-webkit-transform`／`-webkit-transform-origin` 以純別名支援 `-webkit-perspective`、`-webkit-perspective-origin`、`-webkit-backface-visibility`；**暫不註冊 `transform-style`／`-webkit-transform-style`**，維持 `@supports (transform-style: preserve-3d)` 誠實回傳 `false`。不做 Blink 的 `-webkit-perspective: 1000`／`-webkit-transform: perspective(1000)` 無單位數字怪癖（`2A+`）與非標準 `-webkit-*-origin-{x,y,z}`，避免為極少數歷史怪癖把 parser 弄複雜。
5. **`3B`（`ComputedStyle` 群組擺放）**：對齊 Blink 的分群原則——`EffectsData` 加入 `backface_visibility`（1 B，吃既有 padding，+0 B）與 `individual_transforms: Option<Arc<IndividualTransforms>>`（+8 B，裝 `translate`/`scale`/`rotate`，未設時零分配，不膨脹只設 `box-shadow` 或 2D `transform` 的元素）；低頻容器屬性 `perspective` 與 `perspective_origin` 放進 `RareNonInherited`（與既有 `rare.filter`／`rare.backdrop_filter` 一致）。不選全部 inline 塞進 `EffectsData` 的 `3A`（會讓 `EffectsData` 從 ~76 B 膨脹至 ~192 B），也不選多拆一層 `Option<Arc<PerspectiveData>>` 的 `3C`。
6. **`4B`（第 1 階段完整語法解析＋整份完成後合併 `main`）**：第 1 階段即在 `0207` branch 一次完成全部語法解析、計算、CSSOM 與動畫插值（含 `perspective()`、`perspective`、`perspective-origin`、`matrix3d()`），避免兩段切分與過渡期 `getComputedStyle` `matrix3d()` 無法 round-trip 的縫隙，且 WPT `parsing/` 與 `animation/` 可於第 1 階段一次收斂；第 1、2 階段不單獨 stage-merge，待 3 個階段全數完成、rebase 並通過驗收後再整份 fast-forward merge 回 `main`（經核對 [RFC 0203 路線圖](../0203-process-boundary-roadmap/roadmap.md)，與進行中的 IPC 子 RFC 幾無實質邏輯重疊）。不選將 `perspective`/`matrix3d` 切分到第 3 段才開的 `4A`，亦不選未做 GPU 透視就把半成品暴露上 `main` 的做法。

7. **`2-1B`（`protocol::viz` 4×4 線材精度）**：`SharedQuadState::quad_to_target_transform`、`HitTestRegion::transform` 與 `AggregatedHitTestRegion::transform` 直接以 `gfx::Transform`（`[f64; 16]`，128 B）序列化傳輸，直到 Viz 寫入 GPU shader uniform 時才降轉 `f32`。記憶體與 IPC 線材完全一致、無跨行程 `f64 → f32 → f64` 隱性截斷、Viz `HitTestQuery` 3D 射線反投影保有完整 `f64` 精度，且不引入第三種矩陣型別。不選在 serde 邊界轉 `[f32; 16]` 的 `2-1A` 或另建 `Transform4f` 的 `2-1C`。
8. **`2-2B`（Viz 近平面裁切門檻與透視 `ideal_contents_scale`）**：Viz 齊次近平面裁切採 `w >= 1e-4`（Sutherland-Hodgman 裁成 3～5 頂點凸多邊形後拆為 triangle fan，全部 `w <= 1e-4` 直接丟棄），與 WGSL `f32` 保留 3 個數量級餘裕防 `1 / w` 溢位。`compositor` 遇 `has_perspective()` 時，`ideal_contents_scale` 與 `RenderSurface` scale 一律直接退回 `device_scale_factor`（對齊 Chromium `ComputeTransform2dScaleComponents` 預設 fallback），徹底防禦近相機 tile 爆炸，並避免 machopo 現行 `clears_like()` 精確相等檢查在 3D 透視動畫期間每幀失效重 raster。不選每幀依投影邊長重算 scale 的 `2-2A`（未來若補齊 raster scale 遲滯鎖定再評估超採樣）。
9. **第 3 階段依 WPT 與規範核對定案之細節（2026-12-13）**：
   - **`perspective: 0px`／`perspective(0px)`／`perspective(0.5px)` 夾限**：統一夾限至 `d.max(1.0)`（WPT `perspective-zero.html`、`perspective-zero-3.html`、`perspective-zero-point-five.html` 全數通過）。
   - **不可逆 4×4 矩陣（如 `scaleZ(0)`、`scale3d(2, 2, 0)`、`scale: 1 1 0`）**：依 CSS Transforms 1 §5 & 2 §2 隱藏該元素與整個子樹（即使後代壓平繼承變換），不繪製且不命中 hit test（WPT `individual-transform-3.html`、`transform3d-scale-004.html` 通過）。
   - **`perspective` 直接 DOM 子元素規則（CSS Transforms 2 §3）**：僅直接 DOM 子元素繼承容器 `perspective`；孫元素、被內層 DOM 提昇至外層包含塊的 `position: absolute`/`fixed` 後代，以及 inline 元素內的子盒（`inside_inline`）皆壓平（WPT `transform3d-perspective-{003,004}.html`、`perspective-children-only-{abspos,fixpos,inline}.html` 通過）。
   - **單位變換（如 `translateZ(0)`）子像素對齊**：不把排版 subpixel `offset` 烘焙進 `TransformNode`，保留與無變換元素一致的裝置像素邊框對齊（WPT `subpixel-perspective-translate-z-0.html` 通過）。

## 待決定

（無）

## 之後的可能

- **後續 RFC：`transform-style: preserve-3d`、3D Rendering Context 與 BSP 平面排序切割**：基於本 RFC 建立的 4×4 `gfx::Transform`、Viz 近平面裁切與 3D 射線反投影，補上 `transform-style`、Transforms 2 §6.2 grouping property 強制壓平、`3d_sorting_context_id`、`cc::BspTree` 相交多邊形切割與 3D 深度排序 hit test。
- **Geometry Interfaces**：新增 `DOMMatrix`、`DOMMatrixReadOnly`、`DOMPoint`、`DOMQuad`（可直接複用 `gfx` 的 4×4 矩陣）。
- **Compositor 端 `transform` 動畫與 `will-change: transform`**（延續 [RFC 0049](../0049-compositor-animations/README.md) 的「之後的可能」）。
- **SVG 3D 變換支援**（當 `vello` 或渲染管線支援對 SVG 子樹進行透視分層時）。

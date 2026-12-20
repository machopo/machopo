# RFC 0256：W3C Geometry Interfaces Level 1（`DOMPoint`、`DOMQuad`、`DOMMatrix`、Structured Clone 與 Canvas `getTransform`）

- 開始日期：2026-12-20
- 狀態：✅ 已完成：2026-12-20（全部 3 階段於 Linux x86_64 完成，確認決定 `1A`–`5A`，見「已決定的事項」；驗收、WPT 與 20/20 mutation test 結果見 `progress.md`）
- 進度和驗收：`progress.md`

## 摘要

補齊 machopo 的完整 **W3C Geometry Interfaces Level 1** 平台介面與生態整合：新增 `[Exposed=(Window, Worker)]` 的 `DOMPointReadOnly`／`DOMPoint`、`DOMQuad`、`DOMMatrixReadOnly`／`DOMMatrix`（含 `[Exposed=Window]` 的 CSS `<transform-list>` 解析、`setMatrixValue`、`stringifier` 與 `[LegacyWindowAlias=WebKitCSSMatrix]`），為全部 7 個 `[Serializable]` 幾何介面（含既有 `DOMRectReadOnly`／`DOMRect`）接通結構化複製（`structuredClone`、`postMessage`、`MessagePort`、Worker、`BroadcastChannel`、`history.state` 與 IndexedDB），並於 `CanvasRenderingContext2D` 與 `OffscreenCanvasRenderingContext2D` 補上 `getTransform()`。整體改動集中在 `dom`、`dom_api`、`dom_api_macros`、`dom_js`、`dom_wasm`（僅更新非 plain 介面清單測試，WIT 零擴張）與 `css/src/effects.rs` 的唯讀 `<transform-list>` 入口，不碰 `viz`、`viz_platform`、`ipc`、`compositor`、`net`、`browser`、`style`、`style_resolver` 與 `shell`，與進行中的 GPU process（RFC 0250）及 CSS `@scope`（RFC 0255）100% 零衝突。

## 動機

現況與問題：

- **Geometry Interfaces Level 1 僅實作矩形子集**：目前只有 `DOMRectReadOnly`、`DOMRect` 與 `DOMRectList`（[crates/dom/src/lists.rs](../../crates/dom/src/lists.rs)、[crates/dom_api/src/geometry.rs](../../crates/dom_api/src/geometry.rs)）；缺少 `DOMPointReadOnly`／`DOMPoint`、`DOMQuad`、`DOMMatrixReadOnly`／`DOMMatrix` 及 `WebKitCSSMatrix`。
- **Canvas 2D 與 WPT 缺口**：`CanvasRenderingContext2D` 與 `OffscreenCanvasRenderingContext2D` 已實作 `setTransform`／`transform`／`resetTransform` 且內部以 `[f64; 6]` 保存 CTM（[crates/canvas/src/lib.rs](../../crates/canvas/src/lib.rs)），但因缺乏 `DOMMatrix` 無法提供 `getTransform()`；現有 `tests/wpt/metadata/html/canvas/` 中有多達 17 支 `roundRect`（傳入 `new DOMPoint(...)`）、`2d.pattern.transform.identity` 與 `2d.reset.state.transformation_matrix` 測試因缺少 `DOMPoint`／`DOMMatrix`／`getTransform()` 而預期失敗。
- **Structured Clone 缺口**：[crates/dom_js/src/serialize.rs](../../crates/dom_js/src/serialize.rs) 尚未支援任何幾何物件序列化，對 `DOMRect`／`DOMRectReadOnly` 一律丟 `DataCloneError`；因此既有 `intersection-observer/cross-origin-tall-iframe.sub.html` 與 `same-origin-grand-child-iframe.sub.html` 因跨 iframe `postMessage` 傳送 `entry.intersectionRect` 失敗而 `TIMEOUT`。
- **TypedArray 回傳與 `LegacyWindowAlias` 缺口**：`DOMMatrixReadOnly.toFloat32Array()`／`toFloat64Array()` 與 `fromFloat32Array()`／`fromFloat64Array()` 需要 `Float32Array`／`Float64Array` 的宣告表進出支援；`WebKitCSSMatrix` 則需要僅於 `Window` 掛載同一個建構子物件的 `[LegacyWindowAlias]` 能力。
- **WPT 覆蓋率**：`css/geometry/` 共有 27 支上游測試檔（涵蓋 `idlharness.any.js`、`structured-serialization.html`、2D/3D 矩陣運算與反矩陣、CSS transform 字串解析與精確 ECMAScript stringifier、`WebKitCSSMatrix`、Worker 限制等），目前完全未納管。

目標：

1. 實作完整的 W3C Geometry Interfaces Level 1 介面（皆 `[Exposed=(Window, Worker)]`，僅對 JS 暴露）：
   - `DOMPointReadOnly`、`DOMPoint`（含 `fromPoint`、`matrixTransform`、`toJSON` 與既有 `DOMPointInit` 擴充至 `x`/`y`/`z`/`w`）。
   - `DOMQuad`（含 `DOMQuadInit`、`fromRect`、`fromQuad`、`[SameObject]` `p1..p4`、`getBounds`、`toJSON`）。
   - `DOMMatrixReadOnly`、`DOMMatrix`（含 `DOMMatrixInit : DOMMatrix2DInit`、`fromMatrix`、`fromFloat32Array`、`fromFloat64Array`、`a..f`／`m11..m44` 雙向別名、`is2D` 單調旗標、`isIdentity`、全套不可變與 `*Self` 2D/3D 變換與反矩陣、`transformPoint`、`toFloat32Array`、`toFloat64Array`、`toJSON`；以及 `[Exposed=Window]` 的 CSS 字串建構子、`setMatrixValue`、`stringifier` 與 `[LegacyWindowAlias=WebKitCSSMatrix]`）。
2. 為全部 7 個 `[Serializable]` 幾何介面（`DOMPointReadOnly`、`DOMPoint`、`DOMRectReadOnly`、`DOMRect`、`DOMQuad`、`DOMMatrixReadOnly`、`DOMMatrix`）實作結構化複製，涵蓋 `structuredClone`、`postMessage`、`MessagePort`、Worker、`BroadcastChannel`、`history.state` 與 IndexedDB（`DOMRectList` 依規範維持 `DataCloneError`）。
3. 補齊 `CanvasRenderingContext2D.getTransform()` 與 `OffscreenCanvasRenderingContext2D.getTransform()`。
4. 整目錄納管 WPT `css/geometry/`，收斂 `html/canvas/` 與 `intersection-observer/` 既有 `.ini`，並補齊 `about:demo` 示範面板與情境測試。

**不在範圍內**：

- CSSOM View `GeometryUtils`（`Element`/`Document`/`Text`/`CSSPseudoElement` 的 `getBoxQuads`、`convertQuadFromNode`、`convertRectFromNode`、`convertPointFromNode`；牽涉 layout transform 鏈與 fragmentation，Chrome 本身仍置於旗標後，留作之後的可能）。
- SVG 3D 變換與 `SVGElement` 其他未實作屬性。
- `dom_wasm` WIT 擴充（幾何新介面與 `getTransform()` 僅對 JS 暴露，`machopo-dom.wit` 維持凍結不變）。
- 已移除或非標準的歷史介面（`CSSMatrix`、`WebKitPoint`、`MSCSSMatrix`、`DOMMatrix.fromString`、`DOMQuad.bounds` 等，由 `css/geometry/historical.html` 反向守衛）。

要解決的 `docs/limitations.md` 裡的限制（完成後更新或移除）：

- 「Style」：`transform` 條目中「尚未支援 `DOMMatrix`/`DOMPoint` 與 SVG 3D 變換」改為僅剩「尚未支援 SVG 3D 變換」。
- 「Bindings 和 DOM API」：`bytes 的形式` 條目更新 typed array 回傳值已涵蓋 `Uint8Array`、`Float32Array`、`Float64Array`。
- 「Bindings 和 DOM API」：`<canvas>` 條目移除「沒有 `getTransform` 和 `DOMMatrix`」。
- 「Bindings 和 DOM API」：structured clone 條目移除「幾何的 `DOMRect`、`DOMRectReadOnly`」的 `DataCloneError` 與 `intersection-observer/` 逾時說明，補上記錄 7 個幾何介面支援 structured clone。
- 「Bindings 和 DOM API」：SVG 條目更新括號說明，移除「machopo 還沒有 `DOMMatrix`、`DOMPoint`」。
- 「Bindings 和 DOM API」：移除「Geometry Interfaces 只有 rect（`DOMRectReadOnly`、`DOMRect`、`DOMRectList`），沒有 `DOMPoint`、`DOMQuad`、`DOMMatrix`。」

## 設計概要

對網頁作者而言，完成後可在 `Window`、`DedicatedWorker` 與 `SharedWorker` 中使用完整的標準幾何型別，並在 Canvas、跨頁訊息與歷史狀態之間直接傳遞：

```js
// 1. DOMPoint / DOMQuad / DOMMatrix 2D 與 3D 運算
const m = new DOMMatrix("translate(10px, 20px) scale(2)");
const pt = new DOMPoint(3, 4).matrixTransform(m); // (16, 28, 0, 1)
const quad = DOMQuad.fromRect({ x: 10, y: 20, width: 100, height: 50 });
const bounds = quad.getBounds(); // DOMRect(10, 20, 100, 50)

// 2. Canvas 2D getTransform() 與 DOMPoint roundRect()
ctx.translate(40, 20);
ctx.scale(2, 2);
const ctm = ctx.getTransform(); // DOMMatrix(2, 0, 0, 2, 40, 20), is2D === true
ctx.roundRect(0, 0, 50, 30, new DOMPoint(8, 8));

// 3. Structured Clone（structuredClone / postMessage / Worker / IndexedDB）
const cloned = structuredClone({ pt, quad, m, rect: el.getBoundingClientRect() });

// 4. Window 專屬別名與 CSS 字串；Worker 依規範拒絕 CSS 字串且無 WebKitCSSMatrix
console.assert(window.WebKitCSSMatrix === window.DOMMatrix);
console.assert(String(m) === "matrix(2, 0, 0, 2, 10, 20)");
```

## 詳細設計

### 1. DOM 資料模型（`crates/dom`）

沿用 `DomRect`（`crates/dom/src/lists.rs`）的純值 `GcObject` 模式，新增三個獨立物件並納入 `ObjectRef`／`ObjectRoot`／wrapper edge 分派：

- **`DomPoint`**：
  - 欄位：`x: Cell<f64>`、`y: Cell<f64>`、`z: Cell<f64>`、`w: Cell<f64>`、`read_only: bool`、`wrapper: JsEdge`（共 48 bytes，無堆外配置）。
  - 預設值：`(0.0, 0.0, 0.0, 1.0)`。
- **`DomQuad`**：
  - 欄位：`p1: Member<DomPoint>`、`p2: Member<DomPoint>`、`p3: Member<DomPoint>`、`p4: Member<DomPoint>`、`wrapper: JsEdge`（建構時各配 4 個可變 `DomPoint`，天然滿足 `[SameObject]` 與可單獨修改 `quad.p1.x`）。
- **`DomMatrix`**：
  - 欄位：`entries: [Cell<f64>; 16]`（column-major：`m11..m14, m21..m24, m31..m34, m41..m44`）、`is_2d: Cell<bool>`、`read_only: bool`、`wrapper: JsEdge`（全部 inline 存放，零額外 `Box` 配置）。
  - 寫入 `m13`/`m14`/`m23`/`m24`/`m31`/`m32`/`m34`/`m43` 非 `0.0`（含 `NaN`，但 `-0.0 == 0.0` 維持 2D），或寫入 `m33`/`m44` 非 `1.0` 時，將 `is_2d` 單調設為 `false`（之後即使設回 `0.0`/`1.0` 亦不變回 `true`，僅 `setMatrixValue` 可重設）。

### 2. 矩陣數學與 CSS `<transform-list>` 解析（`crates/dom_api`、`crates/css`）

- **純 safe Rust 幾何核心**（`crates/dom_api/src/geometry_math.rs` 或併於 `geometry.rs` 旁的獨立模組）：
  - **Validate and fixup**（Geometry §3.1）：支援 `DOMMatrix2DInit`（6 項別名組 `a`/`m11`、`b`/`m12`、`c`/`m21`、`d`/`m22`、`e`/`m41`、`f`/`m42`，以 `SameValueZero` 比對衝突，衝突丟 `TypeError`）與 `DOMMatrixInit`（加上 10 個 3D 分量與 `is2D` 驗證：若 `is2D: true` 但有任一 3D 分量偏離單位矩陣丟 `TypeError`；若未指定 `is2D` 則任一 3D 分量偏離即設 `is2D = false`）。
  - **2D 與 3D 運算**：`multiplySelf`（右乘 `this * other`）、`preMultiplySelf`（左乘 `other * this`）、`translateSelf(tx, ty, tz)`、`scaleSelf(sx, sy, sz, ox, oy, oz)`、`scale3dSelf(scale, ox, oy, oz)`、`rotateSelf(rx, ry, rz)`（若僅給 1 參數則為繞 Z 軸旋轉；否則依序 `rotateZ(rz) * rotateY(ry) * rotateX(rx)`）、`rotateFromVectorSelf(x, y)`（`x == 0 && y == 0` 不變，否則繞 Z 轉 `atan2(y, x)` 轉角度）、`rotateAxisAngleSelf(x, y, z, angle)`（以 `gfx::sin_cos_degrees` 確保 90° 倍數精確）、`skewXSelf(sx)`、`skewYSelf(sy)`、`flipX()`、`flipY()`、`invertSelf()`（`is2D` 時用 2×2 精確反矩陣保持 `is2D == true`；3D 時用完整 4×4 cofactor／adjugate 求逆；行列式為 `0` 或非有限時全部 16 項填 `NaN` 且 `is2D = false`），以及所有對應的非破壞版本（先複製再套 `*Self`）。
  - **`DOMMatrixReadOnly.transformPoint(point)` 與 `DOMPointReadOnly.matrixTransform(matrix)`**：以 4×4 column-major 矩陣乘上 `(x, y, z, w)^T`；兩者皆共用同一段實作，並注意 `DOMPointReadOnly.matrixTransform` 在 `is2D` 且 `z == 0 && w == 1` 時遵循 Geometry §2.1 2D 路徑（避免 `0 * Infinity` 產生意外 `NaN`）。
  - **`DOMQuad.getBounds()`**：以 `nan_safe_min`／`nan_safe_max` 對 `p1..p4` 的 `x` 與 `y` 求 `[left, top, right - left, bottom - top]`，回傳新 `DOMRect`。
  - **CSS `<transform-list>` 解析**（`crates/css/src/effects.rs` 新增唯讀 `pub fn parse_dom_matrix_transform(input: &str) -> Option<(gfx::Transform, bool)>`）：
    - 嚴格空字串 `""` 直接回傳 `(Transform::IDENTITY, true)`。
    - 其餘字串以 `cssparser` 走既有 `parse_transform` 並確認 `input.is_exhausted()`（拒絕空白字串、純註解、CSS-wide keyword、`;`、`!important`、尾端雜訊）。
    - 展開每個 `TransformFunction` 時，所有 `Length`／`LengthPercentage` 僅接受可解析為純絕對長度（`px`/`cm`/`mm`/`Q`/`in`/`pc`/`pt` 及僅含絕對長度與數值函式的 `calc()`），任何百分比、字型相對單位、視口單位、容器單位或 `sibling-index()` 一律回傳 `None`（由 `dom_api` 轉成 `SyntaxError`）；任一 3D 函式把 `is_2d` 標為 `false`。
  - **ECMAScript `Number::toString` 序列化**：在 `dom_api` 內以純 safe Rust 實作 ECMAScript §6.1.6.1.20（基於 Rust shortest-decimal `{:e}`），`-0.0` 輸出 `"0"`，任一相關分量（2D 看 6 個、3D 看 16 個）非有限時丟 `InvalidStateError`。

### 3. WebIDL 綁定與宣告表擴充（`crates/dom_api_macros`、`crates/dom_api`、`crates/dom_js`）

- **`#[legacy_window_alias(WebKitCSSMatrix)]`**：在 `InterfaceDesc` 加上可選別名清單，由 `dom_js` 建立 `Window` global 時把同一個建構子函式以 `{ writable: true, enumerable: false, configurable: true }` 掛在 `WebKitCSSMatrix`（Worker global 不掛）。
- **`NewFloat32Array`／`NewFloat64Array` 與 `Float32ArrayArg`／`Float64ArrayArg`**：比照既有 `NewUint8Array` 與 buffer input 機制，提供 `toFloat32Array()`（16 個 `f32`）、`toFloat64Array()`（16 個 `f64`）與 `fromFloat32Array(array32)`、`fromFloat64Array(array64)`（拒絕非對應 typed array 丟 `TypeError`，長度非 6 或 16 丟 `TypeError`）。
- **`DOMMatrixInitArg`（建構子多載 union）**：`optional (DOMString or sequence<unrestricted double>) init`——`undefined` 回 2D 單位矩陣；若為具 `[Symbol.iterator]` 的物件則讀出 `Vec<f64>`（長度須為 6 或 16，否則 `TypeError`）；否則轉為 `DOMString`（若在 Worker global 直接丟 `TypeError`；在 Window 走 CSS transform 解析，失敗丟 `SyntaxError`）。
- **`DOMQuad.toJSON()`**：依 WebIDL `[Default] object toJSON()` 回傳含 `{ p1, p2, p3, p4 }` 的純 JS 物件（屬性值為 `quad.p1` 等四個 `DOMPoint` 物件）。
- **Canvas `getTransform()`**：於 `CanvasRenderingContext2D` 與 `OffscreenCanvasRenderingContext2D` 新增 `method getTransform() -> DOMMatrix`，從 `canvas` 狀態讀取當前 `[a, b, c, d, e, f]` 建出新的 2D `DOMMatrix`。

### 4. Structured Serialization（`crates/dom_js/src/serialize.rs`）

- 在 `serialize.rs` 新增 4 組精簡 tag（`DOM_POINT_TAG`、`DOM_RECT_TAG`、`DOM_QUAD_TAG`、`DOM_MATRIX_TAG`），於 `write_host_object` 依內部欄位直讀（絕不呼叫 JS getter，通過 throwing getter 測試）：
  - `DOMPoint*`：1 byte `read_only` + 4 × `f64`（`write_double`）。
  - `DOMRect*`：1 byte `read_only` + 4 × `f64`。
  - `DOMQuad`：4 × 4 × `f64`（反序列化建出 4 個全新可變 `DOMPoint`）。
  - `DOMMatrix*`：1 byte `read_only` + 1 byte `is_2d` +（若 `is_2d` 寫 6 × `f64` 並在反序列化將 3D 分量重設為正 `+0.0`／`1.0`；若 3D 寫 16 × `f64`，符合 `structured-serialization.html` 對 `-0` 2D 矩陣的規範測試）。
- 反序列化於目標 realm 的 `Dom` 上直接建對應物件並 wrap，零 IPC／`protocol` 改動。

### 測試

- **單元／整合測試**：
  - `crates/dom_api`／`crates/dom_js` 新增幾何運算、2D/3D 單調 `is2D`、反矩陣（可逆／不可逆／2D 保持）、CSS 字串（含 `calc()` 與相對單位拒絕）、Worker 差異、`WebKitCSSMatrix`、`Canvas` `getTransform()` 與 `structuredClone`/`MessageChannel`/`IndexedDB` 序列化測試。
  - 更新 `crates/dom_wasm/tests/it/wit.rs` 的非 plain 介面清單並驗證 `the_wit_is_the_tables` 通過（WIT 零擴張）。
  - **Mutation test**：每階段皆針對核心邊界條件（`is2D` 鎖定、`-0.0`、`NaN` 不可逆、CSS 相對長度拒絕、Worker 禁用、structured clone 2D/3D）跑 `scripts/test.py mutate`。
- **WPT**：
  - 整目錄納管 `css/geometry/` 全部 27 支測試（含 `idlharness.any.js` 的 Window / DedicatedWorker / SharedWorker 變體）並驗證 0 unexpected。
  - 重跑並清除 `html/canvas/`（17 支）、`intersection-observer/`（2 支）與 `css/cssom-view/` 受影響的 `.ini`。
- **Demo 與情境測試**：
  - 在 `resources/demo.html` 新增 `#geometry-demo` 互動區塊，搭配 `tests/scenarios/geometry.txt` 驗證 `DOMMatrix`/`DOMPoint`/`DOMQuad`/Canvas `getTransform()`/`structuredClone`。

### 分階段

1. **第 1 階段：`DOMPoint*`、`DOMQuad`、`DOMMatrix*` 核心、WebIDL 綁定與數學運算**
   - `dom` 新增 `DomPoint`、`DomQuad`、`DomMatrix`；`dom_api_macros`/`dom_api`/`dom_js` 新增 `#[legacy_window_alias]`、`Float32Array`/`Float64Array` 進出與 union 建構子；完成全部 2D/3D 運算、`toJSON()`、`[Exposed=Window]` stringifier 與 `setMatrixValue`。
2. **第 2 階段：CSS `<transform-list>` 解析、Structured Clone 與 Canvas `getTransform()`**
   - 於 `crates/css/src/effects.rs` 接通 `parse_dom_matrix_transform`；於 `crates/dom_js/src/serialize.rs` 完成全部 7 個幾何物件的 structured clone；於 `CanvasRenderingContext2D`／`OffscreenCanvasRenderingContext2D` 補齊 `getTransform()`。
3. **第 3 階段：WPT 整目錄納管、Demo／情境測試與文件收斂**
   - 納管 `css/geometry/`、清除 `html/canvas/` 與 `intersection-observer/` 過期 `.ini`、補齊 `about:demo` 與情境測試、跑齊 workspace 測試／mutation test／`sanity.py` 並更新 `docs/` 與 README。

## 缺點

- 新增 3 個 `GcObject`（`DomPoint`、`DomQuad`、`DomMatrix`），`dom` 的 `ObjectRef`/`ObjectRoot` 增加 3 個 variant（與既有 80+ 個介面一致，零對 `Node` 或 `ElementData` 大小影響）。
- 依選項 1A 與 Chrome 一致保留 `SVGMatrix`/`SVGPoint`/`SVGRect` 為獨立介面，故 `svg/types/scripted/SVGMatrix.html` 的 7 項 SVG 2 alias 子測試維持預期失敗（與 Chrome 152 相同）。
- 因 `dom` 新增 `GcObject` 型別，merge 後須由每日 `nightly.yml` 驗證 GC `matrix`/`fuzz`。

## 理由和其他做法

完整選項與取捨列於下方「待決定」，待確認後歸檔至「已決定的事項」。

## 先例

- **Chromium（Blink）**：`DOMPointReadOnly`/`DOMPoint`、`DOMRectReadOnly`/`DOMRect`、`DOMQuad`、`DOMMatrixReadOnly`/`DOMMatrix` 全數 `[Exposed=(Window, Worker), Serializable]`；`DOMMatrix` 掛 `[LegacyWindowAlias=WebKitCSSMatrix]`，`setMatrixValue` 與 `stringifier` 為 `[Exposed=Window]`；內部持 `gfx::Transform` + 獨立單調 `bool is2d_` 旗標；CSS 字串解析復用 `CSSParser` 並以無 layout 語境拒絕相對單位與百分比；`SVGMatrix`/`SVGPoint`/`SVGRect` 維持獨立 tear-off 介面而非別名。
- **Gecko / WebKit**：Geometry Interfaces Level 1 行為與 Blink 基本一致，差別在 Firefox 與 WebKit 已將 `SVGMatrix`/`SVGPoint`/`SVGRect` 統一為 `DOMMatrix`/`DOMPoint`/`DOMRect` 的別名。

## 已決定的事項

2026-12-20 確認（`1A`–`5A`）：

1. **`1A`（`SVGPoint`/`SVGMatrix`/`SVGRect` 維持獨立介面，僅掛 `WebKitCSSMatrix` 別名）**：維持既有 SVG 幾何介面獨立不合併（對齊 Chrome 152，不改寫 `svg_geometry.rs` tear-off 與 finite 檢查），僅為 `DOMMatrix` 掛載 Window 專屬 `[LegacyWindowAlias=WebKitCSSMatrix]`；不選 `1B`（SVG 2 別名合併）。
2. **`2A`（`Window` + `Worker` 僅對 JS 暴露，`dom_wasm` WIT 零擴張）**：`DOMPointReadOnly`/`DOMPoint`、`DOMQuad`、`DOMMatrixReadOnly`/`DOMMatrix` 全數 `[Exposed=(Window, Worker)]`；`setMatrixValue`、`toString` 與 `WebKitCSSMatrix` 僅 `[Exposed=Window]`（Worker 傳字串建構丟 `TypeError`）；不選 `2B`（擴充 WIT）。
3. **`3A`（純值 inline `GcObject` + 獨立純 safe Rust 幾何數學）**：`DomPoint`、`DomQuad`（4× `Member<DomPoint>` `[SameObject]`）、`DomMatrix`（inline 16× `Cell<f64>` + 單調 `is_2d: Cell<bool>`，零堆外 `Box`），以獨立純 safe Rust 模組實作 W3C Geometry 2D/3D 運算（共用 `gfx::sin_cos_degrees`），不改動 `gfx::Transform` 渲染語意；不選 `3B`。
4. **`4A`（唯讀複用 `crates/css/src/effects.rs` + 純 safe Rust ECMAScript `Number::toString`）**：於 `crates/css/src/effects.rs` 新增唯讀 `parse_dom_matrix_transform` 複用既有 CSS `<transform-list>` 與絕對長度／`calc()` 求值（拒絕一切相對單位與百分比，與 RFC 0255 零衝突）；`DOMMatrixReadOnly.toString()` 於 `dom_api` 以純 safe Rust 實作 ECMAScript §6.1.6.1.20 shortest-decimal，零新 crate、維持 `dom_api` 引擎無關；不選 `4B`。
5. **`5A`（全部 7 個幾何介面 structured clone + Canvas `getTransform()` + `Float32Array`/`Float64Array`）**：於 `dom_js/src/serialize.rs` 支援全部 7 個 `[Serializable]` 幾何物件（`DOMRectList` 維持 `DataCloneError`），補齊 `CanvasRenderingContext2D`／`OffscreenCanvasRenderingContext2D` 的 `getTransform()` 與 `Float32Array`/`Float64Array` 進出；CSSOM View `GeometryUtils` 列於範圍外；不選 `5B`。

## 待決定

無。

## 之後的可能

- CSSOM View `GeometryUtils`（`getBoxQuads`、`convertQuadFromNode`、`convertRectFromNode`、`convertPointFromNode`）。
- 視後續上游與 Chrome 動向決定是否將 `SVGMatrix`/`SVGPoint`/`SVGRect` 統一為 `DOMMatrix`/`DOMPoint`/`DOMRect` 別名。
- `ImageData` 的 structured clone 支援。

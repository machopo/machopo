# RFC 0256 的進度：W3C Geometry Interfaces Level 1

開始日期：2026-12-20
完成日期：2026-12-20

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`DOMPoint*`、`DOMQuad`、`DOMMatrix*` 核心、WebIDL 綁定與數學運算 | 完成 | 2026-12-20 |
| 第 2 階段：CSS `<transform-list>` 解析、Structured Clone 與 Canvas `getTransform()` | 完成 | 2026-12-20 |
| 第 3 階段：WPT 整目錄納管、Demo／情境測試與文件收斂 | 完成 | 2026-12-20 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 5 個新介面與 `WebKitCSSMatrix` 別名、`DOMPoint*`/`DOMQuad`/`DOMMatrix*` 2D/3D 數學、ECMAScript stringifier、Worker 限制 | `cargo test -p dom_js --test it geometry::`（`points_from_script`、`quads_from_script`、`matrices_construct_and_validate`、`matrices_math_and_serialization`、`geometry_in_dedicated_worker`）、`cargo test -p dom_api --lib geometry_interfaces` |
| CSS `<transform-list>` 解析（含絕對單位、`calc()`、3D 函式清除 `is2D`、`f64` round-trip 與相對單位／關鍵字 `SyntaxError`） | `cargo test -p dom_js --test it geometry::matrices_css_transform_strings`、`css/geometry/DOMMatrix-001.html` |
| 7 個 `[Serializable]` 幾何介面結構化複製（不觸發 JS getter、2D `-0` 3D 分量正規化、`DOMRectList` `DataCloneError`） | `cargo test -p dom_js --test it geometry::geometry_structured_clone`、`css/geometry/structured-serialization.html`、`intersection-observer/{cross-origin-tall-iframe,same-origin-grand-child-iframe}.sub.html` |
| `CanvasRenderingContext2D.getTransform()` 與 `OffscreenCanvasRenderingContext2D.getTransform()`（含 `-0` 保留） | `cargo test -p dom_js --test it geometry::canvas_get_transform`、`geometry::geometry_in_dedicated_worker`、`css/geometry/DOMMatrix2DInit-validate-fixup.html`、`html/canvas/element/reset/2d.reset.state.transformation_matrix.html` |
| `dom_wasm` WIT 零擴張與宣告表結構不變式 | `cargo test -p dom_api --test it table`（18/18）、`cargo test -p dom_wasm --test it wit`（9/9） |
| WPT 整目錄納管與 metadata 收斂 | `python3 scripts/test.py wpt css/geometry/ html/canvas/element/path-objects/ html/canvas/element/reset/2d.reset.state.transformation_matrix.html html/canvas/element/fill-and-stroke-styles/2d.pattern.transform.identity.html intersection-observer/cross-origin-tall-iframe.sub.html intersection-observer/same-origin-grand-child-iframe.sub.html`（239 tests / 2,021 checks，0 unexpected）；另加跑 `html/canvas/{element,offscreen}/transformations/`、`html/webappapis/structured-clone/`、`css/cssom-view/idlharness.html`、`svg/idlharness.window.js`、`svg/types/scripted/SVGMatrix.html`（73 tests / 2,538 checks，0 unexpected） |
| `about:demo` `#geometry-demo` 與情境測試 | `python3 scripts/test.py scenarios geometry-interfaces`（含原 `geometry` 與 `fixed-geometry`，全部通過） |
| 零衝突邊界與程式碼規範 | `git status` 確認零改動 `viz`/`viz_platform`/`ipc`/`compositor`/`net`/`browser`/`style`/`style_resolver`/`computed_style`/`shell`、`Cargo.toml`/`Cargo.lock`；全部 8 項 `scripts/sanity.py`、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、全量 `cargo test --workspace -- --test-threads=8`（71 suites / 8,782 passed / 0 failed / 2 ignored） |

## 做過的檢查

- **第 1 階段 mutation test**（`scripts/test.py mutate`，10 個 mutant，涵蓋 `geometry_interfaces.rs` 與 `dom_js/src/front.rs`）：
  - 首輪發現 `apply_scale` 尾端 `oz != 0.0` 判斷為等價 mutant（前段 `apply_translate` 已在 `tz != 0.0` 時將 `is_2d` 清為 `false`），隨即刪除冗餘分支並改測 `apply_translate` 的 `tz == 0.0`。
  - 重跑結果：**10/10 caught**（`SameValueZero` 衝突檢查、別名優先順序、`is2D: true` 拒 3D、`nan_safe_min`、3D setter 清 `is_2d`、`apply_translate` `tz` 清 `is_2d`、2D inverse 維持 `is_2d`、不可逆全 `NaN`、stringifier 非有限檢查、Worker 拒字串參數）；檔案全數自動還原。
- **第 2 階段 mutation test**（`scripts/test.py mutate`，10 個 mutant，涵蓋 `css/src/effects.rs`、`dom_js/src/serialize.rs`、`dom_api/src/canvas.rs`）：
  - 結果：**10/10 caught**（空字串解析、`none` 尾端 `expect_exhausted()`、相對單位拒絕、`rotateZ` 標 3D、`perspective` 1px 下限夾限、`matrix()` `f64` 精度、`DOMPoint`/`DOMRect` `read_only` 序列化、`DOMMatrix` 2D 6 分量正規化、`canvas::get_transform` 讀取當前 CTM）；檔案全數自動還原。
- **Canvas `-0` 修正**：第 2 階段 `canvas_get_transform` 測試揭露 `crates/canvas/src/context.rs` 的 `set_transform` 透過 `IDENTITY * matrix` 乘法把 `-0` 沖成 `+0`；改為直接寫入 `data.state_mut().transform = matrix` 再以 `inverse(matrix)` 轉換 `data.path`（並讓 `reset_transform_of` 同步清除 `-0`），`canvas` 單元測試（25/25）與 WPT `DOMMatrix2DInit-validate-fixup.html` 全數通過。
- **Worker 成員暴露測試修正**：全量 `cargo test --workspace` 揭露 `crates/dom_js/tests/it/worker.rs` 的 `a_worker_s_realm_has_only_the_members_exposed_there` 以 `'toString' in DOMMatrixReadOnly.prototype` 檢查，沿原型鏈命中 `Object.prototype.toString`；改用 `Object.hasOwn(I.prototype, m) || Object.hasOwn(I, m)` 精確驗證不於自身 prototype 或介面物件暴露。
- **`declare::DESCENDANTS` 改 `static`**：新增 5 個介面使 `INTERFACES.len()` 跨越 256、`DESCENDANT_WORDS` 升為 3，`clippy::large_const_arrays` 觸發；改為 `pub(crate) static DESCENDANTS` 消除內聯複製並通過 `cargo clippy --workspace --all-targets -- -D warnings`。
- **WPT 收斂（2026-12-20）**：
  - `tests/wpt/include.txt` 將原先 4 支 `DOMRect*` 單檔替換為整目錄 `css/geometry/`（29 檔，含 `idlharness.any.worker.html`）：28 檔零 `.ini` 全過，僅 `tests/wpt/metadata/css/geometry/idlharness.any.js.ini` 記錄與 Chrome 152 一致之 3 條 `SVGPoint`/`SVGRect`/`SVGMatrix` `LegacyWindowAlias` 失敗。
  - 刪除 16 份已全過 `.ini`（`html/canvas/` 15 份 + `intersection-observer/cross-origin-tall-iframe.sub.html.ini`），並將 `intersection-observer/same-origin-grand-child-iframe.sub.html.ini` 由 `TIMEOUT` 更新為 `OK`（僅剩與幾何無關之跨源中間 iframe `rootBounds` 子測試失敗）。
- **靜態檢查與收尾（2026-12-20）**：
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：0 警告。
  - `scripts/sanity.py` 全部 8 項（`deps`、`spans`、`boundary`、`tla`、`unsafe`、`tests`、`numerics`、`docs`［781 docs］）：全數通過。
  - LF 換行檢查：所有異動與新增檔案均無 CRLF。
  - `python3 scripts/test.py scenarios geometry`（含 `fixed-geometry`、`geometry`、`geometry-interfaces`）：3 runs, 0 failed。
  - `cargo test --workspace -- --test-threads=8`：71 suites、8,782 passed、0 failed、2 ignored。
  - 注意：`crates/dom` 新增 `DomPoint`、`DomQuad`、`DomMatrix` 三種 `GcObject`，merge 回 `main` 後由每日 `nightly.yml` 驗證 GC `matrix`/`fuzz`。

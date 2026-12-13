# RFC 0207 的進度：CSS Transforms Level 2 核心（個別變換屬性、3D 變換、透視與 `backface-visibility`）

開始日期：2026-12-13
驗證平台：macOS（Apple Silicon）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：純 renderer、零 IPC 變動（`gfx::Transform4x4`、完整 CSS 語法／`ComputedStyle`／CSSOM／3D 插值、非透視 3D 繪製／背面剔除／3D hit test） | 已完成 | 2026-12-13 |
| 第 2 階段：型別命名收斂（`gfx::Affine` + 4×4 `gfx::Transform`）與 GPU 透視底座（`protocol::viz`、`compositor`、`viz`） | 已完成 | 2026-12-13 |
| 第 3 階段：透視成層、全鏈路打通、WPT 與真視窗驗收 | 未開始 | |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| `gfx::Transform4x4` 4×4 數學、背面判斷、3D 反投影與四元數分解插值 | 欄主序 4×4 乘法／反矩陣、精確直角旋轉、`is_back_face_visible`（區分 3D 翻背與 2D 鏡像）、`project_point_2d` 射線平面交點（含 `scaleZ(0)` 與背後 `w <= 0`）、`map_rect` `w >= 1e-5` 近平面裁切、`Decomposed3d`（含 `quaternion_slerp` 最短弧與 WPT 數值對照） | `cargo test -p gfx --lib transform4x4::tests::`（7 項新單元測試）＋ mutation test（4/4 caught） |
| `ComputedStyle` 3D 屬性群組與大小上限 | `EffectsData` 新增 `backface_visibility` 與 `Option<Arc<IndividualTransforms>>`（全 `None` 自動折疊回收）、`RareNonInherited` 新增 `perspective`／`perspective_origin`、`translate * rotate * scale * transform` 合成順序、3D `transform-origin` `z`、`perspective: 0px` 矩陣夾限 `1px`、大小維持 `ComputedStyle <= 176 B`／`EffectsData <= 88 B`／`TransformOperation <= 40 B` | `cargo test -p computed_style --lib`（19 passed）＋ mutation test（3/3 caught） |
| CSS 解析、計算值、CSSOM 與 3D 動畫插值 | `translate`/`scale`/`rotate`/`perspective`/`perspective-origin`/`backface-visibility` 與 3 個 `-webkit-*` 純別名、`scale*()` 百分比正規化（含 `calc()`）、全部 3D `transform` 函式與 `matrix3d()`、`perspective()` `1/d` 空間插值 vs `perspective` 屬性線性＋離散 `none`、`rotate` 零角多圈軸繼承與四元數 `slerp`、`transform-style` 拒絕解析 | `cargo test -p css -p style_resolver -p style`＋ WPT `css/css-transforms/parsing`（全目錄 28 份實測）與 `animation`（42 份納管 4,981 checks 全過，刪除 14 份全綠 `.ini`）＋ mutation test（5/5 caught） |
| `layout` 容納塊、幾何與捲動錨定 | `translate`/`scale`/`rotate`/`perspective`（含根元素）建立 absolute/fixed containing block、`disables_scroll_anchoring` 涵蓋個別變換、`StyleDifference::Paint` 與 `BoxTree::update` 增量切換、`geometry.rs`／`scroll_anchor.rs`／`svg_geometry.rs` 升級為 4×4 並處理 `transform-style: flat` 壓平 | `cargo test -p layout` ＋ `cargo test -p paint --test it geometry::` ＋ mutation test（2/2 caught） |
| `paint` 非透視 3D 繪製、背面剔除、3D hit test 與快取失效 | `TransformNode` 攜帶 `matrix_4x4`／`flattens_inherited_transform`／`backface_hidden`、`NodeRole::Perspective` 與 `WalkInputs`／`CullInputs` 增量失效、`backface_culled` 跨父子傳遞並同步剔除 display list／hit test／raster invalidation／layerize、`point_in_state` 3D 射線反投影（含 `rotateY(60deg)`、`rotateY(90deg)`、`scaleZ(0)`、透視梯形） | `cargo test -p paint` ＋ `cargo test -p dom_api -p renderer` ＋ WPT `css/css-transforms` 全套 549 份（額外移除 3 份 SVG `translate` `.ini`）＋ mutation test（4/4 caught） |
| 型別命名收斂（`gfx::Affine` + 4×4 `gfx::Transform`）與 `protocol::viz` 4×4 線材 | 2D `gfx::Transform([f32; 6])` 更名為 `gfx::Affine([f32; 6])`（套用於 `compositor_paint`/`canvas`/`raster`/SVG）、4×4 `Transform4x4` 升格為 `gfx::Transform([f64; 16])` 並補上 `NEAR_W_EPS`/`has_invertible_2d_projection`/`inverse_2d_projection`/`as_translation`/`is_finite`；`protocol::viz` `MaxWireLen` 更新為 128 B 並驗證全部 16 個欄位有限 | `cargo test -p gfx -p protocol`（`protocol` 57+18+6 passed）＋ `protocol_overview.py --check` ＋ mutation test（3/3 caught） |
| `compositor` 4×4 property tree、`backface_hidden`、透視 scale 退回與 RenderSurface | `TransformNode` 攜帶 `flattens_inherited_transform`／`backface_hidden`、`to_document`/`to_ancestor` 支援 3D 壓平、`is_backface_culled` 跳過繪製／hit test／滾動命中、`ideal_contents_scale` 與 `Target::surface` 遇透視退回 `device_scale_factor`（3D 動畫 0 重 raster）、RenderSurface 內子層改由 `to_ancestor` 直算消除逆矩陣 `1e-17` 雜訊 | `cargo test -p compositor`（206 passed）＋ mutation test（6/6 caught） |
| `viz` GPU 透視繪製、近平面裁切、3D `backdrop-filter` 與 OOPIF 3D hit test | `wgpu_renderer::project_quad` 實作 `w >= 1e-4` Sutherland-Hodgman 裁切（3～5 頂點 fan 三角化）、螢幕空間每邊 AA 與 `1/max_w` 齊次 `position.w`（保留硬體透視正確 UV）、`BackdropVsOut` 修正螢幕 `uv` `@interpolate(linear)` 與本地 `local` 透視插值、`HitTestQuery` 與 `browser::InputRouter` 升級為 `inverse_2d_projection` 3D 射線反投影 | `cargo test -p viz`（Metal 真 GPU 158/158 passed）＋ `cargo test -p browser --lib input_router`（16/16 passed）＋ mutation test（6/6 caught） |

## 做過的檢查

- **第 1 階段（2026-12-13，macOS Apple Silicon，branch `0207`）**：
  - `cargo fmt --check`：通過（純 LF，0 CRLF 檔案）。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（exit 0，零警告）。
  - `cargo test --workspace --no-fail-fast`：通過（**70 suites，7,307 passed，0 failed，2 ignored**）。
  - `python3 scripts/sanity.py`（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：全部 7 項通過（exit 0；`docs` 648 份全過）。
  - 零 IPC／`protocol`／`compositor`／`viz`／`browser`／`shell` 變動，零新增 `unsafe`，未改動 `Cargo.lock`。
  - **WPT 收斂**（`python3 scripts/test.py wpt --no-build --processes 4 css/css-transforms`）：
    - 全套 549 份測試（5,505 checks），0 回歸，共移除 **17 份** 100% 通過的 `.ini`（`parsing/transform-computed.html`、`animation/{backface-visibility-no-interpolation,list-interpolation,matrix-interpolation,perspective-interpolation,perspective-origin-interpolation,rotate-interpolation,scale-interpolation,transform-interpolation-{002,003,005,007},transform-interpolation-verify-reftests,translate-interpolation}.html`、`translate/{translate-in-svg,translate-and-transform-attribute-in-svg,translate-and-transform-css-property-in-svg}.html`），並精簡更新其餘受影響 `.ini` 與註解。
    - 額外以 `--all` 實測未納管的 `css/css-transforms/parsing/` 全 28 份：`backface-visibility-*`（6/6）、`perspective-invalid`（3/3）、`perspective-origin-*`（51/51）、`rotate-parsing-*`（55/55）、`translate-parsing-*`（45/45）、`scale-parsing-invalid`（8/8）、`webkit-perspective-invalid.tentative`（2/2）皆 100% 通過；其餘未過僅為 CSS Values 4 `sign()`／preserved `calc()` 與決定 `2A` 不做的無單位 `-webkit-perspective: 1000`。
  - **Mutation test**（`rfcs/0207-css-3d-transforms/stage1-mutate.toml`）：首輪 13/18 caught，補齊 5 處測試覆蓋（`quaternion_slerp` 最短弧、`calc()` 百分比正規化、零角多圈軸繼承、父層背面剔除傳遞至含自身 `transform` 的子節點、`rotateY(180deg)` 原地切換 `backface-visibility` 的 raster invalidation）後重跑 5/5 caught，合計 **18 / 18 caught（100%）**；`target/mutate/originals/` 已清乾淨（spec 檔留待整份 RFC 收尾刪除）。
- **第 2 階段（2026-12-13，macOS Apple Silicon，branch `0207`）**：
  - `cargo fmt --check`：通過（純 LF）。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（exit 0，零警告）。
  - `python3 scripts/sanity.py`（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：全部 7 項通過（exit 0；`docs` 648 份全過）；`python3 scripts/protocol_overview.py --check` 通過。
  - `cargo test -p gfx -p protocol -p compositor`（`compositor` 206 passed、`protocol` 57+18+6 passed）、`cargo test -p browser --lib input_router`（16 passed）、`cargo test -p viz`（實機 Apple M4 Metal 158/158 passed，含透視梯形 UV/AA、近平面裁切、3D `backdrop-filter` 與 3D OOPIF hit test）。
  - `cargo test --workspace --no-fail-fast`：7,316 passed；`shell::tests::it` 僅 1 項既有 OOPIF WebDriver 時序競態（`webdriver::frames_of_another_site_are_worked_in`，單跑 5/5 全過）於高並行負載下偶發，其餘全數通過。
  - **Mutation test**（`rfcs/0207-css-3d-transforms/stage2-mutate.toml`）：首輪即 **15 / 15 caught（100%）**，涵蓋 `gfx`（2）、`protocol`（1）、`compositor`（6）、`viz`（5，含實機 Metal GPU 驗證）與 `browser`（1）；`target/mutate/originals/` 已清乾淨（spec 檔留待整份 RFC 收尾刪除）。

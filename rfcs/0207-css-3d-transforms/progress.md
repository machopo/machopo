# RFC 0207 的進度：CSS Transforms Level 2 核心（個別變換屬性、3D 變換、透視與 `backface-visibility`）

- 開始日期：2026-12-13
- 完成日期：2026-12-13
- 驗證平台：macOS（Apple Silicon，Apple M4 Metal）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：純 renderer、零 IPC 變動（4×4 數學、完整 CSS 語法／`ComputedStyle`／CSSOM／3D 插值、非透視 3D 繪製／背面剔除／3D hit test） | 已完成 | 2026-12-13 |
| 第 2 階段：型別命名收斂（`gfx::Affine` + 4×4 `gfx::Transform`）與 GPU 透視底座（`protocol::viz`、`compositor`、`viz`、`browser`） | 已完成 | 2026-12-13 |
| 第 3 階段：透視成層、直接子元素 `perspective` 規則、不可逆 4×4 隱藏、3D `IntersectionObserver`、WPT 收斂與情境／文件收尾 | 已完成 | 2026-12-13 |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| `gfx::Affine`（2D）與 `gfx::Transform`（4×4 `f64`） | 24 B `gfx::Affine`（Canvas 2D、SVG、`PaintOp`、`raster`）與 128 B 欄主序 `[f64; 16]` `gfx::Transform` 切分；4×4 乘法／反矩陣、精確直角旋轉、`is_back_face_visible`、`project_point_2d`／`inverse_2d_projection` 3D 射線平面反投影、`map_rect` 近平面裁切、`NEAR_W_EPS`、`Decomposed3d` 3D 分解與四元數 `slerp` 最短弧 | `cargo test -p gfx` ＋ mutation test（6/6 caught） |
| `ComputedStyle` 3D 屬性群組與大小上限 | `EffectsData` 新增 `backface_visibility`（+0 B）與 `Option<Arc<IndividualTransforms>>`（+8 B，全 `None` 折疊回收）、`RareNonInherited` 新增 `perspective`／`perspective_origin`、`translate * rotate * scale * transform` 合成順序、3D `transform-origin` `z`、`perspective: 0px`/`0.5px` 矩陣夾限 `1px`、`ComputedStyle <= 176 B`／`EffectsData <= 88 B`／`Value <= 24 B` | `cargo test -p computed_style` ＋ mutation test（3/3 caught） |
| CSS 解析、計算值、CSSOM 與 3D 動畫插值 | `translate`/`scale`/`rotate`/`perspective`/`perspective-origin`/`backface-visibility` 與 3 個 `-webkit-*` 純別名、`scale*()` 百分比正規化（含 `calc()`）、全部 3D `transform` 函式與 `matrix3d()`、`perspective()` `1/d` 空間插值與 `perspective` 線性／離散 `none`、`rotate` 零角多圈軸繼承與四元數 `slerp`、`transform-style` 拒絕解析 | `cargo test -p css -p style_resolver -p style` ＋ WPT `css/css-transforms/parsing/`、`individual-transform/`、`animation/` ＋ mutation test（5/5 caught） |
| `layout` 容納塊、直接子元素 `perspective` 與幾何 | `translate`/`scale`/`rotate`/`perspective` 建立 absolute/fixed containing block、`disables_scroll_anchoring`、`StyleDifference::Paint` 與 `BoxTree::update` 增量切換、`layout::child_inherits_perspective` 與 `BoxFragment::inside_inline` 嚴格限定 `perspective` 僅套用於直接 DOM 子元素（孫元素、提昇 out-of-flow 與 inline 內子盒皆壓平） | `cargo test -p layout` ＋ `cargo test -p paint --test it geometry::` ＋ `cargo test -p paint --test it layerize::perspective_applies_only_to_direct_dom_children_and_scale_z_zero_hides_descendants` ＋ mutation test（5/5 caught） |
| `paint` 透視升層、不可逆隱藏、子像素對齊、3D hit test 與 `IntersectionObserver` | `PropertyTrees` 記憶化 `to_root`/`backface_culled`/`singular_transforms`；`composited_perspective_of` 僅對非仿射透視子樹與 `perspective` 捲動容器下具 `z` 輸出子元素升層，外層裁切／濾鏡交給 compositor、單位變換（`translateZ(0)`）保留 subpixel 排版偏移、`scaleZ(0)` 不可逆 4×4 向下傳遞隱藏、`PaintedLayer` 以 `to_ancestor` 達成 3D 旋轉零 raster invalidation、`IntersectionObserver` 4×4 投影與 3D 失真判斷 | `cargo test -p paint`（390+10 passed）＋ `cargo test -p renderer compositing::tests::perspective_layer_keeps_id_and_zero_invalidation_across_rotation_animation` ＋ mutation test（13/13 caught） |
| `protocol::viz` 4×4 線材、`compositor` 與 `browser` | `SharedQuadState`／`HitTestRegion`／`AggregatedHitTestRegion` 直接以 `gfx::Transform`（128 B 固定 `MaxWireLen`）序列化並驗證 16 分量有限；`compositor` 4×4 property tree、`is_singular`（含壓平子節點）／`is_backface_culled`、透視 `ideal_contents_scale` 與 `Target::surface` 退回 `device_scale_factor`、`to_ancestor` 消除 RenderSurface `1e-17` 雜訊；`browser::InputRouter` 4×4 反投影 | `cargo test -p protocol -p compositor`（`protocol` 57+18+6、`compositor` 206 passed）＋ `cargo test -p browser --lib input_router`（16 passed）＋ `python3 scripts/protocol_overview.py --check` ＋ mutation test（11/11 caught） |
| `viz` GPU 透視繪製、近平面裁切與 3D hit test | `wgpu_renderer::project_quad` 實作 `w >= 1e-4` Sutherland-Hodgman 近平面裁切（3～5 頂點 fan 三角化）、螢幕空間每邊 AA 與 `1/max_w` 硬體透視正確 UV 插值、3D `backdrop-filter` 透視反投影與 `HitTestQuery` 3D OOPIF 射線反投影（拒絕不可逆 `scaleZ(0)`） | `cargo test -p viz`（Apple M4 Metal 158/158 passed）＋ mutation test（5/5 caught） |
| WPT 覆蓋、`about:demo` 與情境測試 | `tests/wpt/include.txt` 納管 `css/css-transforms/parsing/`、`individual-transform/`、13 份 3D 動畫測試與 124 份 3D／`perspective`／`backface-visibility`／hit-test 測試，移除 17 份 `css-transforms` 既有 `.ini` 與 4 份 `intersection-observer` 3D iframe `.ini`；`resources/demo.html` 新增 3D 翻牌與 `translate3d(-100%, 0, 0)` 輪播展示區；新增 `tests/scenarios/transforms-3d.txt` | `python3 scripts/test.py wpt --no-build --processes 4 css/css-transforms`（722 tests，加上 4 份 `intersection-observer` 3D iframe 測試共 726 tests / 5,968 checks，0 unexpected）＋ `python3 scripts/test.py scenarios transforms backdrop-filter demo-turned demo-script`（5/5 ok，Metal 截圖目視核對） |

## 做過的檢查

- **最終全量驗證（2026-12-13，macOS Apple Silicon，branch `0207`）**：
  - `cargo fmt --check`：通過（全改動檔純 LF，0 CRLF）。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（exit 0，零警告）。
  - `cargo test --workspace --no-fail-fast`：通過（**70 suites，7,324 passed，0 failed，2 ignored**；含 Apple M4 Metal 真 GPU `viz` 158/158）。
  - `python3 scripts/sanity.py`（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：全部 7 項通過（exit 0；`docs` 648 份全過，零新增 `unsafe`，未改動 `Cargo.lock`）。
  - `python3 scripts/protocol_overview.py --check`：通過（`crates/protocol/MESSAGES.md` 同步）。
- **WPT 收斂（2026-12-13）**：
  - `css/css-transforms` 由 549 份擴充至 **722 份**（新增 `parsing/` 全目錄 18 份、`individual-transform/` 全目錄 18 份、13 份 3D 動畫測試與 124 份 3D／透視／背面剔除／hit-test 測試），連同 4 份原本失敗的 `intersection-observer/transformed-iframe-00{3,4}-{same,cross}-origin.html` 共 **726 tests / 5,968 checks，0 unexpected results**；移除共 21 份全綠 `.ini`，新增 3 份 `parsing/` 非 3D 已知缺口 `.ini`（CSS Values 4 `sign()`、preserved `calc()` 序列化與決定 `2A` 不做的無單位 `-webkit-perspective: 1000` 怪癖）。
  - 實測期間以 WPT 抓出並修正 4 項規範細節：`perspective: 0px`/`0.5px` 夾限 `1px`、`scaleZ(0)` 不可逆 4×4 隱藏整個子樹、`perspective` 僅作用於直接 DOM 子元素（孫元素／提昇 out-of-flow／inline 內子盒皆壓平）、以及 `translateZ(0)` 保留 subpixel 排版偏移對齊裝置像素；皆已補入單元測試守住。
- **情境測試與視覺確認（2026-12-13）**：
  - `python3 scripts/test.py scenarios transforms backdrop-filter demo-turned demo-script`：5/5 通過（含新情境 `transforms-3d`，目視檢視 `target/scenario-results/transforms-3d/other/{initial,flipped,slid}.png` 確認 Apple M4 Metal 透視梯形抗鋸齒、翻面隱藏點擊穿透與 `translate3d(-100%, 0, 0)` 兩段輪播皆正確）。
  - `python3 scripts/test.py scenarios --window transforms-3d transforms backdrop-filter`：3/3 通過（macOS Apple M4 Metal 實機視窗，目視核對 `target/automation-results/transforms-3d/{initial,flipped,slid}.png` 與 `backdrop-filter/initial.png` 確認真視窗 winit／Core Animation／Metal 3D 透視繪製、背面剔除、輪播與 `backdrop-filter` 皆無瑕疵）。
- **Mutation test（三階段累計 48 / 48 caught，100%）**：
  - 第 1 階段（`gfx` 4、`computed_style` 3、`css` 5、`layout` 2、`paint` 4）：首輪 13/18，補齊 5 項測試覆蓋後 **18 / 18 caught**。
  - 第 2 階段（`gfx` 2、`protocol` 1、`compositor` 6、`viz` 5、`browser` 1）：首輪即 **15 / 15 caught**。
  - 第 3 階段（`layout` 3、`paint` 11、`compositor` 1）：首輪 13/15；補入透視層內巢狀變換的零失效測試與 `scaleZ(0)` 壓平子節點測試、並移除 `compositor::PropertyTrees::is_singular` 冗餘 `!local.is_invertible()` 檢查後 **15 / 15 caught**。
  - 所有暫時 mutation spec 均已刪除，`target/mutate/originals/` 已清空。

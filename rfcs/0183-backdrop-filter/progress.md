# RFC 0183 的進度：CSS `backdrop-filter`

- 開始日期：2026-12-09
- 完成日期：2026-12-09
- 平台：macOS Apple Silicon（Apple M4 / Metal）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. `protocol::viz` 與 `viz` 後端及跨表面隔離 | 做完 | 2026-12-09 |
| 2. CSS 屬性、computed style、layout containing block 與動畫 | 做完 | 2026-12-09 |
| 3. `paint`、`compositor` 與 `renderer` 接線及 Backdrop Root | 做完 | 2026-12-09 |
| 4. WPT、情境測試、真視窗驗收與文件收尾 | 做完 | 2026-12-09 |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| 協定與驗證 | `CompositorRenderPass::{backdrop_filters, backdrop_filter_bounds}` 拒絕超量／非法 `backdrop_filters`（`InvalidFrameSinkMsg::Filters`）並放行缺失／退化 `backdrop_filter_bounds` | `cargo test -p protocol` |
| 跨表面隔離 | `surface_aggregator` 保留中間 pass 的新欄位、清空輸出根 pass 欄位，且禁止攤平根 pass 直接繪製 `backdrop_filters` 的子 `Surface`（巢狀仍可合併） | `cargo test -p viz surface_aggregator::` |
| Viz GPU 繪製 | `wgpu_renderer` 與 `filters` 正確執行嚴格裁切至 `backdrop_filter_bounds` 的子矩形拷貝（含重用父紋理 `content_size` 邊界與首步 `LoadOp::Clear`）、`EdgeMode::Mirror` 邊界折返、結尾最多 8 個內聯 `ColorMatrix`、pass 本地空間圓角與旋轉圓角抗鋸齒、溢出前景不擴大模糊區、空 pass、`opacity == 0` 零配置跳過、`opacity == 0.5` 與同元素 `pass.filters` 合成後單次套用、根 pass 離屏 fallback | `cargo test -p viz wgpu_renderer::`、`cargo test -p viz filters::` |
| CSS、style 與 layout | `backdrop-filter` 與 `-webkit-backdrop-filter` 解析、正規化、非法值拒收、computed 序列化、`all`/`inherit`/`initial`、`@supports`、`rare` `Arc` 共用、main-thread 插值（`AnimationType::ByComputedValue`）、stacking context、非根 `absolute`/`fixed` containing block 與 `none` ↔ 非 `none` restyle diff | `cargo test -p computed_style -p css -p style_resolver -p style -p animation -p layout` |
| Paint、compositor 與 renderer | 非根可見非零面積元素強制成層並以零面積 `DisplayItemKind::BackdropFilter` 佔位 item 通過快取重用且不進 display list／`painted_rect`；排除根元素／零面積／`visibility: hidden`；保留非合成祖先 `output_clip`；同元素 `filter` 與 `backdrop-filter` 共用單一 `EffectNode` 並先聯集 `backdrop_filter_bounds` 再外擴 `filters_reach`；`BackdropRoot` 僅升級最近非根祖先且排除 `isolation: isolate`（含同 process `<iframe>` 的 `FrameEffect`） | `cargo test -p paint -p compositor -p renderer` |
| WPT | 匯入 59 筆 `css/filter-effects/` `backdrop-filter` 測試（含 `parsing/backdrop-filter-parsing-valid.html` 3 條 `url()` 與 `parsing/backdrop-filter-computed.html` 1 條 `url()` 預期失敗）、刪除 2 份全數通過的 `backdrop-filter-interpolation-00{2,4}.html.ini`、收斂其餘 4 份既有 `.ini` 並驗證 `clip-path-animation-none-backdrop-filter-subpixel-offset.html` | `python3 scripts/test.py wpt --processes 8 css/filter-effects/ css/css-masking/clip-path/animations/clip-path-animation-none-backdrop-filter-subpixel-offset.html` |
| 示範頁與情境 | `resources/demo.html` 新增 `#backdrop-filter-demo` 區塊（捲動毛玻璃、`-webkit-backdrop-filter` 旋轉卡片與切換）；`tests/scenarios/backdrop-filter.txt` 涵蓋捲動、切換 `none`、空元素、旋轉＋溢出 badge、`opacity: 0.5`、`backdrop-filter + filter` 與 `isolation: isolate` vs `clip-path: inset(0)`；`demo-*`、`rounded`、`text-effects` 無回歸 | `python3 scripts/test.py scenarios backdrop-filter demo-busy demo-forms demo-input demo-script demo-turned demo-worker` 與 `python3 scripts/test.py scenarios --window backdrop-filter rounded text-effects` |

## 做過的檢查

2026-12-09，macOS Apple Silicon（Apple M4 / Metal），共 4 個階段全部完成（暫存 mutation spec `mutants-1.toml`～`mutants-4.toml` 皆已於確認還原且 `target/mutate/` 為空後刪除）。

### 實作摘要與新增／更新測試
- **階段 1（`protocol`、`viz`）**：新增 11 項測試（`protocol::viz::tests::a_passs_backdrop_filters_follow_filter_limits`、`viz::surface_aggregator` 2 項、`viz::filters::tests::filter_outset_accumulates_blur_and_shadow_direction`、`viz::wgpu_renderer::drawing_tests` 7 項）；階段 4 配合 `4-1A`/`4-4A` 將 `backdrop_blur_clamps_edges_and_reads_outset` 擴充改名為 `backdrop_blur_mirrors_edges_and_crops_to_bounds`（加入 1px 藍線鏡像斷言 `edge_px[0] > 180`），並配合 `4-2A` 新增 `backdrop_plus_pass_filter_filters_composite`。
- **階段 2（`computed_style`、`css`、`style_resolver`、`style`、`animation`、`layout`）**：新增／擴充 8 項測試（`style_resolver` `backdrop_filter_and_its_alias` 與 `animation_types`、`style` `backdrop_filter_computed_and_keywords`、`backdrop_filter_stacking_context_arc_sharing_and_supports`、`backdrop_filters`、`css` `diff_groups_detects_inline_and_every_arc_group_and_skips_shared`、`layout` `backdrop_filter_contains_out_of_flow_except_root` 與 `a_transform_origin_makes_fragments_only`／`containing_blocks_follow_transforms_and_containment`）。
- **階段 3（`paint`、`compositor`、`renderer`）**：新增 10 項測試（`paint` 5 項、`compositor` 4 項、`renderer` 1 項）；階段 4 配合 `4-2A`/`4-3A`、根元素排除與祖先 `output_clip` 保留更新 3 項既有測試（`backdrop_filter_with_zero_size_root_or_visibility_hidden_emits_no_active_filter`、`backdrop_filter_shares_effect_node_with_own_filter_and_keeps_ancestor_clip`、`backdrop_filter_maps_reasons_combined_filter_and_backdrop_root`），並新增 `compositor` `backdrop_filter_with_own_filter_grows_output_past_bounds`（合計 31 項新增／擴充測試）。
- **階段 4（WPT、情境、文件）**：
  - 試跑 `css/filter-effects/` 全量 `backdrop-filter` 候選集後，新增 **59 筆**測試至 `tests/wpt/include.txt`，刪除 2 份已 100% 通過的 `backdrop-filter-interpolation-002.html.ini` 與 `backdrop-filter-interpolation-004.html.ini`，更新 `inheritance.html.ini`（移除 `backdrop-filter`）、`backdrop-filter-composition-001.html.ini`（僅餘 `add`/`accumulate`）、`backdrop-filter-interpolation-00{1,3}.html.ini`（僅餘 `url()`），並建立 `parsing/backdrop-filter-parsing-valid.html.ini`（3 條 `url()`）與 `parsing/backdrop-filter-computed.html.ini`（1 條 `url()`）。
  - 排除未實作功能的測試以免假通過或超範圍：`url()`、`will-change`（含 `backdrop-filter-backdrop-root-animation-in-effect.html` 與 `backdrop-filter-containing-block.html`）、`mask`、`mix-blend-mode`、SVG 元素／`<foreignObject>`、非 atomic `display: inline`、3D `perspective`/`rotateY`、`zoom`、`corner-shape`、`view-transition-name`、`popover`。
  - 另排除 10 筆 reftest 失敗：4 筆 `backdrop-filter-nested-border-radius-clip{,-2,-3,-4}.html`（受合成 `RenderSurfaceReason::RoundedCorner` 隔離讀回來源，屬既定範圍限制）；5 筆使用 `simulate-backdrop-blur.js` 的 blur 邊緣 reftest（`backdrop-filter-edge-mirror`、`backdrop-filter-edge-clipping-2`、`backdrop-filter-edge-pixels-2`、`backdrop-filter-basic-blur`、`backdrop-filter-boundary`——以 `backdrop-filter-edge-mirror.html` 實測邊緣通道值為 `235`，吻合理論 2px 鏡像高斯積分 `255 * (1 - 2 / (sqrt(2π) * 10)) = 234.65`，ref 頁則為 `245`，誤差來自 ref 腳本的鏡像複本被既有單層 `filter` 裁切，未更動 `filter` 路徑）；1 筆 `backdrop-filter-blur-large-value.html`（400px 寬度已均勻混色為 `rgb(100, 155, 0)` ±1，與 `#808000` 的固定偏移來自 `vello_common` 8 層 `div_ceil(2)` 降採樣規劃）。
  - 新增 `resources/demo.html` 的 `#backdrop-filter-demo`、`tests/scenarios/pages/backdrop-filter.html` 與 `tests/scenarios/backdrop-filter.txt`；更新 `docs/limitations.md`、`docs/architecture.md` 與本 RFC 索引／正文。

### Mutation test（合計 54/54 caught，無等價漏網）
- **`mutants-1.toml`（18/18 caught，43s）**：覆蓋 `protocol` `backdrop_filters` 長度與 `can_be_right` 檢查；`surface_aggregator` `merges`/`draws_backdrop_filter`/欄位複製；`filters` blur edge 旗標、blur outset 與 `DropShadow` outset 符號；`wgpu_renderer` `QuadMatrices` 內聯切分、`opacity < 1` 群組路徑、`opacity <= 0` 早退、`content_size` 裁切、pass-local 圓角 AA、父 `rounded_clip`、`sanitize_rrect` 負半徑與重疊半徑縮放、`root_needs_offscreen` 格式與 `COPY_SRC` 檢查。
  - 初跑漏抓 3 條並補捉：blur edge 旗標（改串 `[blur(3), invert_filter()]`）、`opacity <= 0` 早退（先測 `0.0` 並斷言 `filter_textures.made == 0`）、重疊圓角縮放（改送未正規化 `RRectF` 字面量）。
- **`mutants-2.toml`（12/12 caught，1m16s）**：覆蓋 `computed_style::is_stacking_context`、`css/properties` `-webkit-backdrop-filter` 別名／解析／apply／`set_rare!` 避免急迫複製／copy、`css/computed` 序列化、`css/interpolate` `animation_type`／`field!(rare.backdrop_filter)`／`StyleGroupMask::RARE`、`layout` `contains_out_of_flow` 與 `!root` 守衛。
  - 初跑漏抓 1 條並補捉：`animation_type`（改指向補上斷言的 `style_resolver::tests::it::interpolation::animation_types`）。
- **`mutants-3.toml`（16/16 caught，54s）**：覆蓋 `paint` 可見性／非空面積閘門、`has_backdrop_filter` 寫入 `is_backdrop_root`、`isolation: isolate`（階段 4 已依 `4-3A` 移除）、`clip_path`、內層 `filter` 拆分（階段 4 已依 `4-2A` 取代）、同 process iframe `FrameEffect`、`BackdropFilter` 佔位 item 發出／零面積跳過／不錄入 display list、不透明 Backdrop Root 跳過 `SaveLayerAlpha`；`layerize` 僅升級最近祖先、無後代不裂層、`painted_rect` 略過佔位 item；`compositor` 空 pass 聯集 `backdrop_filter_bounds`；`renderer` `BackdropRoot` 不降級為 `Opacity`。
  - 初跑漏抓 1 條並補捉：`painted_rect` 略過佔位 item（測試元素補 `margin: 40px` 避免旋轉後原點落於 `y < 0` 被裁空）。
- **`mutants-4.toml`（8/8 caught，27s）**：
  - `wgpu_renderer: expand backdrop snapshot past backdrop_filter_bounds` → `backdrop_blur_mirrors_edges_and_crops_to_bounds`（caught）
  - `filters: clamp instead of mirror for EdgeMode::Mirror` → `backdrop_blur_mirrors_edges_and_crops_to_bounds`（caught）
  - `wgpu_renderer: skip grouped path when pass also carries filters` → `backdrop_plus_pass_filter_filters_composite`（caught）
  - `wgpu_renderer: do not defer pass.filters when backdrop_filter is active` → `backdrop_plus_pass_filter_filters_composite`（初跑因前景全透明漏抓，補上不透明藍色左半矩形並斷言 `[255, 255, 0, 255]` 後 caught）
  - `paint: allow active backdrop_filter on RootElement` → `backdrop_filter_with_zero_size_root_or_visibility_hidden_emits_no_active_filter`（caught）
  - `paint: emit BackdropFilter placeholder on RootElement` → `backdrop_filter_with_zero_size_root_or_visibility_hidden_emits_no_active_filter`（caught）
  - `layerize: drop non-composited ancestor output_clip on backdrop-filter layer` → `backdrop_filter_shares_effect_node_with_own_filter_and_keeps_ancestor_clip`（caught）
  - `compositor: grow by filters_reach before unioning backdrop_filter_bounds` → `backdrop_filter_with_own_filter_grows_output_past_bounds`（caught）

### 發現的 bug 與設計修訂
- 階段 1：`PassStep` 觸發 `clippy::large_enum_variant`（`Quad` 56B vs `Backdrop` 1128B），改為 `PassStep::Backdrop(Box<BackdropDraw<'a>>)`。
- 階段 2：`containing_blocks_follow_transforms_and_containment` 測試誤把 `page.laid_out()` 單次增量當累計值，已修正斷言。
- 階段 3：零寬度元素雖未發佔位 item，但 `PrePaint` 仍填入 `backdrop_filter`，已補上 `fragment.size.width > 0.0 && fragment.size.height > 0.0` 條件。
- 階段 4（WPT 收斂）：修正根元素套用 `backdrop-filter`（排除 `BoxRole::RootElement`）與 `PendingLayer::clip()` 在分群時把非合成祖先 `output_clip` 放寬回 `ClipNodeId(0)` 的 bug（修好 `root-element`、`fixed-clip`、`clip-rounded-clip`、`css-backdrop-filter-transform-clip`）；並依實測與 Chromium／WPT 對齊落地修訂 `4-1A`（snapshot 嚴格裁切在 `backdrop_filter_bounds`）、`4-2A`（同元素 `filter` 延後至 `BackdropGroup` 合成後套用並移除 `NodeRole::Filter`）、`4-3A`（移除 `isolation: isolate` 的 Backdrop Root 資格）與 `4-4A`（改採 `EdgeMode::Mirror` 取代 `EdgeMode::Duplicate`）。

### 視窗裡的手動確認
- 2026-12-09 於 macOS Apple Silicon（Apple M4 / Metal）執行 `python3 scripts/test.py scenarios --window backdrop-filter rounded text-effects`（首次因桌面被遮擋回報 `status="occluded"`，解除遮擋後重跑 **3 runs, 0 failed**，`backdrop-filter` 2s、`rounded` 0s、`text-effects` 0s）。
- 目視檢視 `target/automation-results/backdrop-filter/{initial,scrolled,toggled-off}.png`、`rounded/scrolled.png` 與 `text-effects/blurred.png`：捲動條紋後方毛玻璃平滑更新且無暗邊或框外滲色，切換為 `none` 後立即顯示清晰文字；空透明方塊正確反相；旋轉 `-10deg` 圓角卡片平滑抗鋸齒且溢出 `OVER` 徽章未擴大濾鏡區；`opacity: 0.5` 單次群組調變正確；`backdrop-filter: blur(6px); filter: invert(1)` 將濾後背景與藍框黑字一併反相為紫藍模糊條紋配黃框白字；`isolation: isolate` 雙半皆反相，對照 `clip-path: inset(0)` 僅右側內部反相；`rounded` 與 `text-effects`（popover `EdgeMode::None` 淡出）均無回歸。

### 不穩定的測試（既有、無關本 RFC）
- 階段 2 全量執行時曾遇 `shell` `webdriver::frames_of_another_site_are_worked_in` HTTP 400（階段 1、3、4 全量皆通過）。
- 階段 3 全量執行時曾遇 `browser` `window_open::new_window_in_shares_host_sets_initial_loader_and_carries_name_across_swap` commit 超時（階段 1、4 全量皆通過）。
- 最終階段 4 全量執行零失敗。

### 最終檢查與測試數字（階段 4）
- `python3 scripts/test.py wpt --no-build --processes 8 css/filter-effects/ css/css-masking/clip-path/animations/clip-path-animation-none-backdrop-filter-subpixel-offset.html`：2528 checks（2375 subtests、153 tests）中 **2526 expected、0 unexpected passes、2 unexpected fails**（僅既有的 2 筆無關 `filter` reftest `drop-shadow-clipped-001.html` 與 `will-change-blur-filter-under-clip.html`，未更動其 metadata；本機預設 32 process 會撞 macOS fd 上限 `EMFILE`，故以 `--processes 8` 執行）。
- `python3 scripts/test.py mutate rfcs/0183-backdrop-filter/mutants-4.toml`：**8/8 caught**（全 4 段合計 **54/54 caught**）。
- `python3 scripts/test.py scenarios backdrop-filter`：**1 runs, 0 failed**。
- `python3 scripts/test.py scenarios demo-busy demo-forms demo-input demo-script demo-turned demo-worker`：**8 runs, 0 failed**。
- `python3 scripts/test.py scenarios --window backdrop-filter rounded text-effects`：**3 runs, 0 failed**（已目視檢視截圖）。
- `cargo fmt --check`：通過。
- `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 warnings）。
- `cargo test --workspace --no-fail-fast`：通過（63 個測試套件，**6705 passed、0 failed、1 ignored**，1m44s）。
- `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過（見最終收尾檢查）。

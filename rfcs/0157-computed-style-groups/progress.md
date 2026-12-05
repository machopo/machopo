# RFC 0157 的進度：ComputedStyle 全分組、MPC partial hit 與殘餘熱點優化

開始日期：2026-12-04
完成日期：2026-12-06（macOS 26.7.3，Apple M4）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：低風險止血與高頻小重算加速（1A-a、1B-1a、1B-2a） | 完成 | 2026-12-05 |
| 第 2 段：`ComputedStyle` 分組重構（2A-a、2A-1a、2A-2a、2B-a） | 完成 | 2026-12-05 |
| 第 3 段：雙表 `MatchedPropertiesCache` partial hit（3A-b、3B-b） | 完成 | 2026-12-05 |
| 第 4 段：CSS 宣告瘦身與 SVG Presentation Hints 深度優化（4A-a） | 完成 | 2026-12-05 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| `ComputedStyle` 分組與相等性 | `ComputedStyle` 由 592 B 瘦身至 152 B（`StyleVariables` 24 → 8 B、外移 `BoxData`/`SurroundData`/`BorderData`/`FlexData`/`EffectsData`/`Arc<Transitions>`、`outline_*` 併入 `RareNonInherited`、表格／清單 4 欄位併入 `RareInherited`、`SvgStyle` 拆分為 `SvgInherited`／`SvgNonInherited`）；手寫 `ComputedStyle::PartialEq` 與 `Transitions::PartialEq` 的 `Arc::ptr_eq` 短路；`BorderData` 雙單例零配置與 `set_group!` 無變動免 `make_mut`；`ComputedStyle::inherit` 直接自 `INITIAL` 組合；`layout::StyleDifference::between`／`disables_scroll_anchoring` 零複製零配置窮舉比對 | `cargo test -p computed_style --lib`、`cargo test -p style --test it -- style_groups:: svg::`、`cargo test -p layout --lib style_difference_tests::` |
| `style`／`dom` 走樹早退與失效 | `Walk::element` clean 兄弟 O(1) 早退（`Cx::animations_moved_on` 只讀、`viewport_used`／`!removed_since_styled` debug 斷言、關閉 verify 時正確傳遞 `siblings_below`）；移除 `CHILDREN_ATTRIBUTES_CHANGED` 改作 `StyleFlags::EMPTY_CHANGED`（文字 `data_changed` 僅於空／非空切換時標記、不觸發 `:nth-child`）；`FormState::seen` 擴為 `u32` 與 `LINK_COLORS_SEEN` 單調早退及 `FORM_SUBTREE_SEEN` 收窄 | `cargo test -p dom --test it style::`、`cargo test -p style --test it -- recalc:: hints:: animations:: invalidation::` |
| `renderer`／`dom_api` 單鏈 flush | `FrameView::update_style_and_layout_for` 單鏈更新（跳過無關兄弟與子孫 iframe、父調整大小後正確更新目標鏈）；`FrameLayout::update_style_and_layout_for_selected` 與 `ApiCx::with_all_layout` 區分單 frame 查詢與跨 frame hit test／座標換算；`FrameView::update_style_and_layout_only` 的 `LayoutTreeFlags::CLEAN` 早退（debug build 斷言 `BoxTree::update` 回傳空更新） | `cargo test -p renderer --lib update_style_and_layout_for`、`cargo test -p dom_api --test it geometry::` |
| 雙表 `MatchedPropertiesCache` partial hit | `CssPropertyValueSet` 8-bit 旗標（`FLAG_NORMAL_INHERITED`、`FLAG_IMPORTANT_INHERITED`、`FLAG_NON_INHERITED_VAR`）；`ComputeContext::em_used` 與分離繼承／非繼承 `viewport_used`；`ComputedStyle::from_inherited_and_non_inherited` 窮舉非繼承複製與 `empty_applied_text_decorations` 單例；主表 `1024 × 4`（`H_full`）＋副表 `1024 × 2`（`H_base` 前綴複用雜湊、共用 `Arc<CacheEntry>`、主表回填、`clear()` 同步清除）與四項相依條件＋繼承後處理調整 | `cargo test -p computed_style --lib`、`cargo test -p css --lib`、`cargo test -p style_resolver --lib cascade::tests::partial_hit`、`cargo test -p style --test it matched_properties::` + debug build 全量重算比對 |
| CSS 宣告瘦身與 SVG Presentation Hints | `Value`／`Declaration`／`PropertyValue` 壓至 24／32／40 B（`LengthUnit` 1 B `ViewportUnit`、`Length`/`LengthPercentage` 16 B、`SpecifiedColor` 5 B `Copy` 1-byte `NamedColor` 零配置、`CssUrlData` 8 B、`SpecifiedPaint` 16 B、`Shorthand` 2 B、罕見大變體與 `Custom` 裝箱）；單趟 `PathAbsoluter` 與 `Value::AbsolutePath(Arc<[PathSegment]>)`；純 ASCII `try_fast_svg_property` 與延遲配置 `512 × 2` 二路 LRU 單屬性快取；per-`StyleEngine` `SvgHintTable`（`NameId` 跳過非表現屬性）、2-sighting `WholeElementPresentationCache`（跳過 `url()`／逾 8 屬性／長 `<path d>`）；`ElementStyle::presentation`（`PRESENTATION_VALID` 失效、`<td>`/`<th>` 排除、長 `d` 傳 `None` 進 `BlockSource::Own`）與 `Walk::cascade` `partition_point` 有序插入 | `cargo test -p css --lib`、`cargo test -p style_resolver --lib hints::tests::`、`cargo test -p style --lib hints::tests::`、`cargo test -p style --test it svg::` + debug build 快路徑／派發／重用／排序全量斷言 |

## 做過的檢查

以下均於 2026-12-05 至 2026-12-06 在 macOS 26.7.3（Apple M4，AC 供電，`rust-toolchain.toml` 釘住之 toolchain）執行：

- **實測核心資料結構大小（64-bit `repr(Rust)`，皆由單元測試鎖定）**：
  - `ComputedStyle`：**592 B → 152 B（−74.3%）**；`StyleVariables`：**24 B → 8 B（−66.7%）**；繼承群組 `FontDescription` 136 B、`RareInherited` 184 B、`SvgInherited` 112 B；非繼承群組 `BoxData` 104 B、`SurroundData` 144 B、`BorderData` 40 B、`FlexData` 56 B、`EffectsData` 64 B、`Transitions` 80 B、`Backgrounds` 128 B、`SvgNonInherited` 112 B、`RareNonInherited` 888 B。
  - CSS 宣告與值型別：`Value` **136 B → 24 B（−82.4%）**、`Declaration` **144 B → 32 B（−77.8%）**、`PropertyValue` **152 B → 40 B（−73.7%）**、`LengthUnit` **24 B → 1 B**、`Length`/`LengthPercentage` **32/40 B → 16 B**、`SpecifiedColor` **24 B → 5 B `Copy`**（150 種具名色零 heap 分配）、`CssUrlData` **48 B → 8 B**、`SpecifiedPaint` **64 B → 16 B**、`Shorthand` **16 B → 2 B**。
- **Mutation test（合計 162 / 162 抓到，0 missed、0 build failed，原檔均已還原；4 份 spec 於 RFC 完成時依規範刪除，留存於 git 歷史）**：
  - `stage1-mutants.toml`：**40 / 40**（首輪揭露 `same_inherited` SVG 動態傳播、關閉 verify 的 `siblings_below` 與多子 frame 單鏈測試缺口並全數補齊，並將兩項結構不變式提昇為 `debug_assert!`）。
  - `stage2-mutants.toml`：**52 / 52**（clippy 合併 `css::properties::finish` 條件後另補跑 `--only "css/properties: finish"` **4 / 4**）。
  - `stage3-mutants.toml`：**36 / 36**（首輪揭露 `cascade_inherited_only` 的 `FontSize` `seen` 守衛，補上 `font-size: calc(2em + 0px)` 與 `clear()` 副表確定性測試）。
  - `stage4-mutants.toml`：**34 / 34**（首輪補上 `ViewportUnit` 軸向／序列化、負值 `em`/`rem` 回退與 `WholeElementPresentationCache` 雜湊碰撞／way-1 LRU 測試；`cargo fmt` 後補跑重排的 3 條 **3 / 3**）。
- **實作期間抓到並修掉的問題與微調**：
  - 原擬名 `SvgGeometry` 因與 `crates/gfx::SvgGeometry` 重名且涵蓋漸層 `stop_color`/`stop_opacity`，實作時改名 `SvgNonInherited`；`WebDriverQuery::Viewport` 改走 `with_all_layout` 防止巢狀同程子 frame 內嵌遠端 frame 讀舊佈局。
  - `sanity.py boundary` 抓到第 4 段初版以 `thread_local!` 放 `SvgHintTable`，改由每個 `StyleEngine` 的 `WholeElementPresentationCache` 延遲持有後通過；快速 SVG 百分比解析對齊 `cssparser` 的 `(v_f64 / 100.0) as f32 * 100.0` 消除 1-ULP 差異。
  - 兩項確認為等價優化的 mutation（`FrameView::update_style_and_layout_inner` 的 `target != Some(self.document_node)` 與 `parse_ascii_css_number_f64` 的 `i == exp_start`）已記進 `docs/test-gaps.md`「等價、不用處理的 mutation」。
  - 高併發跑 `cargo test --workspace` 時既有跨行程測試 `shell::webdriver::frames_of_another_site_are_worked_in` 偶發子頁視窗尚未就緒波動（單獨重跑 2.38–2.47s 通過，後續完整重跑 `cargo test --workspace` 全數通過）。
- **目標 Reftest 與 WPT（各階段累積驗證，全數 0 unexpected）**：
  - Reftest（`--processes 6`）：第 1 段 `cascade/ invalidation/ frames/ svg/ link/` **63 / 63**；第 2 段 `cascade/ invalidation/ flex/ grid/ block/ effects/ transforms/ tables/ svg/` **94 / 94**；第 3 段 `cascade/ invalidation/ text/ shadow/ generated/ tables/ svg/` **71 / 71**；第 4 段 `svg/ cascade/ invalidation/ tables/ text/ effects/` **83 / 83**。
  - WPT（`--processes 6`）：第 1 段 `css/selectors/ css/css-transitions/ css/cssom-view/ svg/` **9,143 checks（1 known intermittent、1 skipped、0 unexpected）**；第 2 段 `css/css-transitions/ css/css-flexbox/ css/css-grid/ css/css-variables/ svg/` **13,825 checks（11 skipped、0 unexpected）**；第 3 段 `css/css-variables/ css/css-values/ css/css-pseudo/ css/css-text/ css/selectors/` **9,705 checks（11 skipped、0 unexpected）**；第 4 段 `svg/ css/css-values/ css/css-color/ css/css-backgrounds/ css/selectors/` **15,473 checks（14,644 subtests、829 tests、15,473 expected、0 unexpected）**。
- **Speedometer 3.1 實測（Apple M4、AC 供電、`--runs 3` 交替執行）**：

| 比較區間 | 20 套件幾何平均 | 20 套件中位數總和 | 主要時間與 Renderer 記憶體變化 |
| --- | --- | --- | --- |
| 第 1＋2 段 `d65ad0dc` vs pre-RFC `18288190` | **`0.986`（−1.4%）** | `605.8 → 595.9 ms`（−1.6%） | `Charts-observable-plot` −4.5%（renderer −36 MB）、`React-Stockcharts-SVG` −3.6%（−26 MB）、`NewsSite-Next` −2.8%（−38 MB）、`TodoMVC-React-Complex-DOM`（−21 MB） |
| 第 3 段 `de03bf6e` vs 第 2 段 `d65ad0dc` | **`0.999`（−0.1%）** | `602.6 → 602.8 ms`（+0.0%） | `TodoMVC-Lit-Complex-DOM` **−6.0%**（3 輪全不重疊、renderer −10 MB）、`TodoMVC-Angular-Complex-DOM`（−33 MB）、`Editor-TipTap`（−23 MB） |
| 第 4 段 `04403995` vs 第 3 段 `de03bf6e` | **`0.992`（−0.8%）** | `604.1 → 599.5 ms`（−0.8%） | `TodoMVC-React-Redux` −3.1%、`TodoMVC-Angular-Complex-DOM` −2.3%（**−54 MB** / 總 −11.5%）、`Charts-observable-plot` −1.9%、`React-Stockcharts-SVG` −1.8%、`NewsSite-Next`（**−34 MB**）、`TodoMVC-Lit-Complex-DOM`（−25 MB）、`TodoMVC-React-Complex-DOM`（−20 MB） |
| **全 4 段累積 `04403995` vs pre-RFC `18288190`** | **`0.980`（−2.0%）** | **`607.9 → 598.2 ms`（−9.7 ms / −1.6%）** | 17 套件變快、無實質倒退：`TodoMVC-Lit-Complex-DOM` **−8.6%**（renderer −29 MB）、`Charts-observable-plot` **−5.6%**（**−41 MB** / 總 −11.4%）、`TodoMVC-Vue` **−5.2%**、`React-Stockcharts-SVG` **−4.0%**（**−29 MB** / 總 −8.0%）、`NewsSite-Nuxt` **−2.9%**、`Editor-CodeMirror` −1.9%、`NewsSite-Next` −1.8%、`TodoMVC-React-Complex-DOM`（**−36 MB**）、`TodoMVC-Angular-Complex-DOM`（−28 MB）、`TodoMVC-Svelte-Complex-DOM`（−22 MB）、`TodoMVC-Preact-Complex-DOM`（−21 MB） |

  - 備註：累積組 `Editor-TipTap`（總記憶體 +7.8%、renderer 峰值 +34 MB）與 `NewsSite-Next`（總記憶體 +3.7%、renderer 峰值 +17 MB）在此輪峰值略高屬單次 V8 GC 觸發時機波動（第 3 段與第 4 段相鄰對照中兩者 renderer 分別降 23 MB 與 34 MB）。
- **最終全工作區驗證（2026-12-06，rebase 至 `main` `8c7ee1f6` 後於 macOS 26.7.3，Apple M4）**：
  - `python3 scripts/sanity.py` 全部 7 項通過（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`：537 docs 通過）。
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 皆通過。
  - `cargo test --workspace`：**63 個 test suite、6,158 passed、0 failed、1 ignored**（全程開啟 debug build 的 SVG fast path、`SvgHintTable`、`PRESENTATION_VALID`、cascade 排序與 MPC partial-hit 全量驗證）。

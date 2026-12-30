# RFC 0285 的細節：CSS 值的小件

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

Chromium 的說法是 2026-12-30 從它的 `main` 讀的原始碼，沒有在真的 Chrome 上跑過；標【照記憶】的沒有查。

## `env()` 的值

| 名字 | Chrome 桌面版的值 | machopo |
| --- | --- | --- |
| `safe-area-inset-top`、`-right`、`-bottom`、`-left` | `0px` | 一樣 |
| `safe-area-max-inset-top`、`-right`、`-bottom`、`-left` | `0px` | 一樣 |
| `keyboard-inset-top`、`-right`、`-bottom`、`-left`、`-width`、`-height` | `0px` | 一樣 |
| `preferred-text-scale` | `1` | 一樣 |
| `titlebar-area-x`、`-y`、`-width`、`-height` | 沒有，用備用值；安裝成應用程式、網頁內容放進標題列時才有【照記憶】 | 沒有 |
| `viewport-segment-*`（兩個索引） | 沒有，用備用值；螢幕折成好幾塊時才有【照記憶】 | 沒有 |

帶索引的寫法（`env(viewport-segment-width 0 0, 100%)`）照樣解析，只是一定用備用值。上面那些不帶索引的名字寫了索引，也當成不認得。

## Chromium 怎麼做

| | 位置 | 做法 |
| --- | --- | --- |
| `env()` 的寫法 | `css_variable_parser.cc` 的 `ConsumeEnvVariableReference` | 名字、非負整數、逗號、備用值 |
| `env()` 換值 | `style_cascade.cc` 的 `ResolveEnvInto` | 找不到就接到 `var()` 的備用值那條路 |
| `env()` 的值 | `style_environment_variables.cc` | 整個 process 一份預設值，每份 document 可以蓋掉 |
| `will-change` 的解析 | `longhands_custom.cc` 的 `WillChange` | 不收 `none`、`all`、`will-change` 和清單裡的 `auto`；名字照原樣留著，另外算出展開後的 longhand |
| stacking context | `computed_style.cc` 的 `HasPropertyThatCreatesStackingContext` | `README.md` 那張表的第一欄；`z-index` 要看它有沒有作用 |
| containing block | `layout_object.cc` 的 `ComputeIsFixedContainer`、`ComputeIsAbsoluteContainer` | `filter` 類不含根元素；transform 類只有有盒子的；`contain` 只有它適用的盒子 |
| `preserve-3d` 壓平 | `computed_style.h` 的 `HasStackingGroupingProperty` | `will-change` 裡只有 `opacity`、`filter`、`backdrop-filter` 算 |
| 固定的背景 | `box_background_paint_context.cc` 的 `HasBackgroundFixedToViewport` | 祖先的 `will-change` 有 transform 類的就不固定 |
| 自己一層 | `compositing_reason_finder.cc` 的 `CompositingReasonsForWillChange` | transform 類、`opacity`、`filter`、`backdrop-filter`、`clip-path`、`mask-image`、`mix-blend-mode`，和 `top`、`left` 這類；自己或祖先有 `contents` 時都不算 |
| 正在跑的動畫 | `AnimationImpliesWillChange`（`stable`） | 當成寫了那個 property 的 `will-change` |
| `float` 的邏輯值 | `computed_style.h` 的 `Floating(cb_style)`、`Clear(cb_style)` | 用的時候照 containing block 的方向換 |
| `flow-start`、`flow-end` | `CSSFlowStartAndEnd`、`CSSFlowStartAndEndSerialization`（都是 `stable`） | `getComputedStyle()` 把 `flex-start` 寫成 `flow-start`；從哪一版開始【沒查】 |
| `grid` | `shorthands_custom.cc` 的 `Grid::ParseShorthand`、`style_property_serializer.cc` 的 `GetShorthandValueForGrid` | 先試 `grid-template` 的寫法而且要到底，再試另外兩種 |

`color-adjust`（`print-color-adjust` 的舊名）Chrome 沒有，不做；`css-color-adjust/parsing/print-color-adjust.html` 因此留 2 個子測試不過。

## 動到哪裡

| 部分 | 位置 | 改什麼 |
| --- | --- | --- |
| `env()` | `crates/css/src/variables.rs` 的 `check_declaration_value`、`substitute_into`、`has_substitution`；`environment_variables.rs` | 多認得一個函式；查表 |
| `style()` 查詢 | `crates/css/src/container.rs` 的 `scan_math_substitutions`、`StyleRangeOperand` | `env()` 從「不支援」改成要替換 |
| 新的 property | `crates/css/src/properties.rs`、`serialize.rs`、`computed.rs`、`interpolate.rs` | `will-change`、`touch-action`、`print-color-adjust`、`grid` |
| 值的型別 | `crates/computed_style/src/lib.rs` 的 `ContentAlignment`、`ItemAlignment`、`Float`、`Clear` | 對齊加上 `safe`／`unsafe`；邏輯的 float |
| `will-change` 的影響 | 同上的 `is_stacking_context`、`contains_fixed_position_objects`、`forces_flat_transform_style` | 看旗標 |
| 排版 | `crates/layout/src/lib.rs` 的 taffy style 轉換、`is_containing_block`、`rare_layout_equal` | 對齊和 float 照容器的方向；旗標變了才重新排版 |
| 繪圖 | `crates/paint/src/lib.rs` 的 `is_backdrop_root`、`background_attachment.rs` 的 `fixed_backgrounds_of` | 看旗標 |
| `IntersectionObserver` | `crates/paint` 的 `intersection::Mapper::distorted` | Backdrop Root 多出來的 effect node 不是真的效果，不能算扭曲 |

不動 `raster`、`compositor`、`viz` 和 `protocol`。

## WPT 的基準

2026-12-30，macOS（Apple M4），release，`5bbeb6b0b`：

```sh
python3 scripts/test.py wpt --all --profile release css/css-env css/css-will-change css/css-grid/parsing css/css-align css/css-logical
python3 scripts/test.py wpt --all --profile release pointerevents/parsing css/css-box/parsing css/css-flexbox/abspos css/css-color-adjust/parsing
```

| 目錄 | 整份過的檔 | 子測試 | 相關的 |
| --- | --- | --- | --- |
| `css-env` | 0／11 | 13／53 | 全部 |
| `css-will-change` | 13／53 | 127／173 | 全部；過的多半是「寫錯的要無效」和本來就沒有影響的 |
| `css-grid/parsing` | 36／61 | 1,026／1,598 | `grid-shorthand*` 三份（204 個子測試沒過）；其他的是 track list 的 computed value，不在這份裡 |
| `css-align` | 90／297 | 2,687／5,311 | `parsing/`、`safe-*`、`self-align-safe-unsafe-*`、`parse-*`；`*vrl*`、`*vlr*` 要直排，`align-content-block-*` 要 block 容器的 `align-content` |
| `css-logical` | 65／92 | 990／1,366 | `logical-values-float-clear*` 六份 |
| `css-box/parsing` | — | — | `float-*`、`clear-*` 四份各 2 個子測試沒過 |
| `pointerevents/parsing` | 1／3 | 3／15 | 全部 |

做完之後 `css-env` 和 `css-will-change` 還會不過的，先記著：

- `css-env/env-revert-rule.html` 要 `revert-rule` 這個關鍵字，machopo 沒有。
- `css-will-change` 的 `will-change-fixedpos-cb-002.html`（`filter`）、`will-change-fixedpos-cb-005.html`（`backdrop-filter`）和 `will-change-stacking-context-opacity-2.html`（`opacity`）：都寫在 `<span>` 上，非 atomic 的 inline 元素沒有盒子，要路線圖的 C6。

# RFC 0236 的進度：CSS Properties and Values API Level 1

開始日期：2026-12-18
完成日期：2026-12-19
驗證平台：macOS（Apple Silicon）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`@property` 語法、`CSSPropertyRule`、`CSS.registerProperty()`、Syntax Grammar 與 `PropertyRegistry` 底座 | 完成 | 2026-12-18 |
| 第 2 階段：型別化 Cascade、非繼承／初始值、單位循環偵測、`getComputedStyle` 與 MPC／`StylePool` 整合 | 完成 | 2026-12-18 |
| 第 3 階段：自訂屬性動畫與 `var()` 連動、WPT 全量納管、`about:demo` 與文件定稿 | 完成 | 2026-12-19 |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| 記憶體預算與雙軌儲存 | `ComputedStyle <= 176 B`、`StyleVariables == 8 B`、雙軌 `VariableValue::{Raw, Typed}` 與 `RareNonInherited::non_inherited_variables`、3-state `get_custom_property_state`、`CustomTransformOp` | `cargo test -p computed_style` |
| 語法、`@property`、計算與插值 | 15 種語法型別與 `+`/`#`/`|`/`*`、計算無關驗證、靜態預快取 vs 動態視口／`color-scheme` 初始值、`@property` 解析與 `!important` 忽略、`CustomDeclaration` 延遲 `UrlContext`、邏輯視口單位 `vi`/`vb`、`StyleGroupMask::VARIABLES` 與單值／清單／`currentcolor`／矩陣分解插值 | `cargo test -p css` |
| CSSOM、`CSS.registerProperty()` 與 Web Animations JS API | 僅對 JS 暴露的 `CSSPropertyRule`、`CSS.registerProperty()` 錯誤碼與重複註冊、GC 存活、`dom_wasm` WIT 零擴張、`Element.animate()` 與 `getKeyframes()` 保留 `--*` 原名 | `cargo test -p dom -p dom_api -p dom_js -p dom_wasm` |
| 自訂屬性 Transition 與 Keyframes | `PropertyName::{Longhand, Custom}`、`transition-property: all` 與具名 `--*`、前後 `PropertyRegistry` 偵測 `initial-value` 變更、反轉縮短時間、`@property` 移除取消、`allow-discrete` 離散過渡與 `*` 通用語法不 transition | `cargo test -p animation` |
| Cascade、單位循環、MPC、`StylePool` 與 `Recascade` 連動 | 單位循環偵測、`inherits: false`、JS > `@layer` > Shadow DOM 合併、MPC `property_registry_generation` 與 `ENTRY_HAS_NON_INHERITED_CUSTOM` 守衛、4 執行緒 `StylePool` 一致性、`@keyframes`／transition 與 `var()` 逐幀連動、`LEVEL_ANIMATION` vs `!important` vs `LEVEL_TRANSITION`、`KeyframeSource::property_registry_generation` 失效與跨動畫 keyframe `var()` 收斂 | `cargo test -p style_resolver -p style` |
| WPT 合規與既有套件回歸 | `css/css-properties-values-api/` 整目錄 124 檔（含 `animation/` 與 `crashtests/`）、`css/css-variables/`、`css/css-animations/`、`css/css-transitions/` 與 `css/css-pseudo/highlight-cascade/` | `python3 scripts/test.py wpt --processes 8 css/css-properties-values-api/ css/css-variables/ css/css-animations/` |
| `about:demo` 與端對端畫面 | `#at-property-demo` 漸層 `<angle>`／`<color>` 動畫、`inherits: false` 父子寬度隔離、`CSS.registerProperty()` 進度條與 `CSSPropertyRule` CSSOM，及初始／切換雙狀態截圖比對 | `python3 scripts/test.py scenarios at-property` |

## 做過的檢查

### 突變測試（共 47 / 47 全部抓到；暫存 TOML 規格已於完成時刪除）
- 第 1 階段（2026-12-18）：14 / 14 全部抓到（涵蓋 syntax grammar、`@property` 解析、計算無關檢查、註冊表優先序與 JS API；同時抓出並修正 `@property` descriptor `!important` `slice_from` 僅截到 `!` 的 bug 與 `VariableValue::eq` 測試缺口）。
- 第 2 階段（2026-12-18）：16 / 16 全部抓到（涵蓋延遲 `UrlContext`、`var()` 循環／`unset`、`currentcolor` 解析、`getComputedStyle` 枚舉、`font-size`/`rem`/`lh` 單位循環、顯式繼承 MPC 守衛、`light-dark()` root 物化、`property_registry_generation`、`ENTRY_HAS_NON_INHERITED_CUSTOM`、Shadow DOM `@property` 與 `StylePool` 共享；同時移除了 `try_partial_hit` 冗餘分支改以 `debug_assert!` 守門）。
- 第 3 階段（2026-12-19）：17 / 17 全部抓到（涵蓋 `StyleGroupMask::VARIABLES`、離散 50% 中點、`<resolution>` 負值夾零、`<transform-function>` 函式拼法保留、空白清單插值、`transition-property: all`、`before_registry` 初始值變更、反轉縮短、`@property` 移除取消、`allow-discrete`、`KeyframeSource::property_registry_generation`、動畫／過渡對 `!important` 與自身 keyframe 之優先序、`apply_with_recascade`、`needs_cascade`、跨動畫 keyframe `var()` 收斂與 `camel_case` `--*` 保留；過程中補強了跨 `<style>` 重宣告不更動 `@keyframes` `Arc`、transition 覆蓋 `!important` 與自身 keyframe 覆蓋跨動畫覆寫三處測試斷言）。

### WPT 與情境測試（2026-12-19）
- `css/css-properties-values-api/`（全目錄 124 檔）：81 / 124 整檔 100% 通過零 `.ini`（涵蓋全部核心規範測試、`at-property-animation.html` 19/19、`registered-property-revert.html` 4/4、`registered-var-to-registered-animating.html`、`custom-property-transition-property-all.html`、`custom-property-transition-mismatched-list.html` 24/24、全部非 tentative transform transition 與全部 `crashtests/`）；其餘 43 檔僅對範圍外特性建立最小 `.ini`（Web Animations `composite: "add"` / `iterationComposite: "accumulate"` 30 檔［其中全部 `replace` 子測試皆通過］、Typed OM 2 檔、CSS Values 5 / Color 5 / Images 5［`sibling-index()`、`ident()`、`env()`、`contrast-color()`、`light-dark()` `<image>`、有因次 `calc()` 乘除］、實驗性 `mix()` 盒子尺寸 transform transition 2 檔、實驗性字型單位循環回退父度量、2D 180° 矩陣分解符號、2018 舊版空字串 IACVT 預期與 800×526 無頭視口 `10vh`）。
- 既有套件收斂（`css/css-properties-values-api/` + `css/css-variables/` + `css/css-animations/` + `highlight-cascade-{003,004,010}.html` 共 583 檔／3627 checks，0 unexpected results；`css/css-transitions/` 另確認 0 退步）：刪除 11 份全過 `.ini`（`css/css-variables/` 4 份、`css/css-animations/` 5 份、`css/css-pseudo/highlight-cascade/` 2 份），縮減 2 份（`variable-reference-name-substitution-attr-taint.html.ini`、`display-none-dont-cancel.tentative.html.ini`），並更新 5 處過期註解。
- `python3 scripts/test.py scenarios at-property`：1 runs, 0 failed；已檢視 `target/scenario-results/at-property/other/at-property-initial.png` 與 `at-property-toggled.png`，確認漸層角度／顏色動畫、`inherits: false` 父子寬度隔離與 `CSS.registerProperty()` 進度條渲染正確。

### 完整最終驗證（2026-12-19，macOS Apple Silicon）
- `cargo fmt --check`：通過。
- `cargo clippy --workspace --all-targets -- -D warnings`：零警告通過（修正 `crates/css/src/interpolate.rs` 測試輔助 trait 的 `clippy::items_after_test_module`）。
- `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`tla`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過（`724 docs follow the mechanical rules`）。
- `cargo test --workspace`：全 workspace 8,288 項測試全數通過（初次全跑時 `shell` 的 `blob_registry::indexed_db_blobs_persist_across_reopen_self_copy_delete_and_keypaths` 在多執行緒並行 `multi_process()` 測試下因 macOS `fork` 瞬間繼承 `flock` fd，使緊接在 `drop(profile1)` 後的 `Profile::open` 短暫遇到同行程 `InUse`；單獨重跑即通過，與本 RFC 無關；其後補完 `site` 至 `webcrypto` 全部剩餘 crate 均 100% 通過）。
- 相關 WPT 與情境測試：`css/css-properties-values-api/` + `css/css-variables/` + `css/css-animations/` + `highlight-cascade-{003,004,010}.html`（583 檔／3627 checks，0 unexpected results）與 `python3 scripts/test.py scenarios at-property`（1 runs, 0 failed）全數通過。

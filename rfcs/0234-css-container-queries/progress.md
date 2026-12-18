# RFC 0234 的進度：CSS Container Queries

開始日期：2026-12-18
完成日期：2026-12-18
驗證平台：macOS（Apple Silicon / Apple M4）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：屬性、語法、`@container` 解析／`RuleSet`、`CSSContainerRule` CSSOM 與隱含 containment | 完成 | 2026-12-18 |
| 第 2 階段：單趟交錯 Style／Layout、`ContainerQueryEvaluator`、`cq*` 實值與 `getComputedStyle` | 完成 | 2026-12-18 |
| 第 3 階段：WPT 收斂納管、`about:demo` 與情境、文件定稿 | 完成 | 2026-12-18 |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| 屬性、單位、`@container` 語法與 `RuleSet` | `container-type`／`container-name`／`container` shorthand 解析／計算值／序列化與保留字拒絕、`cq*` 6 單位與軸追蹤／視口回退、`@container` 單／多條件／range syntax／三值邏輯／`<general-enclosed>`／巢狀序列化、`ActiveRule == 16 B` 與 `RuleSet::container_queries` 鏈表、MPC 與 partial-hit backfill 排除 `CONTAINER_UNITS` | `cargo test -p computed_style`、`cargo test -p css container::`、`cargo test -p style_resolver container_units_bypass_mpc_and_record_axes` |
| `CSSContainerRule` CSSOM 與隱含 containment | 僅對 JS 暴露的 `CSSContainerRule`（`containerName`、`containerQuery`、`conditions` `FrozenArray`）與 `insertRule`/`deleteRule` 階層、`dom_wasm` WIT 零擴張、`container-type: inline-size`/`size` 隱含 `inline-size\|style`/`size\|style` 與 BFC（不改變 computed `contain`） | `cargo test -p dom_js --test it style_sheets::`、`cargo test -p dom_wasm --test it wit::`、`cargo test -p layout --test it contain::` |
| 單趟交錯 Style／Layout 與 `StyleEngine` | 具名／匿名／純名稱／跨 Shadow DOM／不合格容器選取、`ContainerQueryEvaluator` 未跨斷點 O(1) 跳過、偽元素查自身容器、預排版延後（含直接子元素 `animations_moved_on` 消費、`viewport_changed`/`font_metrics_changed` 傳播、單一 style change event 不誤觸 transition）、容器字型變更延後、`@keyframes` `cq*` 重算、4 執行緒 `StylePool` 容器委派、`BoxTree::layout_with_containers`／`update_container_subtree` 零 retry 與 `Page::check()` 增量等價、top-layer 原地刷新、`FrameLayout::update_style_for_element` 條件升級與子 `<iframe>` 縮放祖先刷新 | `cargo test -p style --test it container::`、`cargo test -p layout --test it contain::`、`cargo test -p renderer frame_view::tests::container_queries_` |
| WPT 納管與既有測試收斂 | 全量掃描 `css/css-conditional/container-queries/`（319 支），新納管 174 份 100% 通過測試（連同既有 `no-layout-containment-scroll.html` 合計 175 份、0 份 `.ini` 失敗；其餘 144 支皆為明確範圍外特性），並收斂既有 WPT（刪除 8 份全過 `.ini`、縮減 6 份、更新 7 處過時註解）；合計驗證 196 支測試／5,572 項檢查零意外結果 | `python3 scripts/test.py wpt --no-build --processes 8 css/css-conditional/container-queries/`、`python3 scripts/test.py wpt --no-build --processes 8 web-animations/interfaces/Animatable/getAnimations-iframe.html` |
| `about:demo` 與自動化情境 | `resources/demo.html` `#container-queries-demo` 與 `tests/scenarios/container-queries.txt`（寬／窄容器切換、`50cqw`／`50cqh`、`clamp(14px, 4cqi, 22px)`、巢狀 `aspect-ratio` 容器與 `CSSContainerRule` CSSOM），人工檢查 GPU 渲染截圖確認版面與文字清晰正確 | `python3 scripts/test.py scenarios container-queries` |

## 做過的檢查

- **全量建置與測試（2026-12-18，macOS Apple Silicon）**：
  - `cargo test --workspace`：全 workspace 單元測試、整合測試與 doc-tests 通過。
  - `cargo fmt --check` 與 `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 警告）。
  - `python3 scripts/sanity.py` 全 8 項（`deps`、`spans`、`boundary`、`tla`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過。
- **突變測試（`python3 scripts/test.py mutate`，合計 32 / 32 全部抓到；暫存 mutation spec 均已移除、原始檔完整還原）**：
  - 第 1 階段（14 / 14）：`implied_contain`、`container_type` BFC、`cq*` 軸追蹤與視口回退、`container-name` 保留字、`container` shorthand 序列化、未知特徵選取失敗、`aspect-ratio` 交叉相乘、`RuleSet` 巢狀前綴鏈、MPC 寫入與 partial-hit backfill 排除、`@media` `cqw` 支援與 `CSSContainerRule.conditions` `FrozenArray`。
  - 第 2 階段（15 / 15）：容器名稱過濾、`cq*` 跨軸查找、`referenced_units` 失效、`ContainerQueryEvaluator` O(1) 略過、`display: contents` 資格排除、偽元素對自身容器查詢、`font_query_dirty` 延後、`StylePool` 容器委派、`KeyframeSource::is` 容器尺寸比對、`resolve_container_content_size` 扣除 border/padding 零 retry、`RunMode::ComputeSize` 縱軸回呼、top-layer 釋放槽位過濾、`update_style_for_element` 條件升級、`container_outside_layout_dirty` 容器內變更不觸發 layout、pre-layout 外部兄弟變更延後以維持單一 style change event。
  - 第 3 階段（3 / 3）：延後容器直接子元素 `animations_moved_on` 消費、`PendingContainerWalk` `viewport_changed`/`font_metrics_changed` 傳播，以及 `FrameView::ancestor_layout_dirty_to` 觸發子 `<iframe>` 祖先排版更新。
- **WPT 實測找到並修補的 3 個問題**：
  1. `container-inner-at-rules.html` 觸發 debug 斷言（`animations_moved_on` 未清除）：修補 `recalc_container_subtree_inner` 的 `has_dirty_children` 納入直接子元素 `animations_moved_on`，補回歸測試 `deferred_container_consumes_direct_child_animations_moved_on_and_propagates_viewport`。
  2. 視口縮放後未跨斷點延後容器未能向下傳遞視口變更給回退視口的 `cq*` 後代：於 `PendingContainerWalk` 新增並合併 `viewport_changed`／`font_metrics_changed` 傳入子樹走訪。
  3. 子 `<iframe>` 縮放後於子文件讀取 `getComputedStyle()`（6 支 container-query iframe 測試與既有 `css/cssom/getComputedStyle-dynamic-subdoc.html`）或 `getAnimations()`（既有 `web-animations/interfaces/Animatable/getAnimations-iframe.html`）未先更新父層排版：擴充 `FrameView::ancestor_layout_dirty_to` 並於 `update_style_for_element` 先沿祖先鏈執行 `update_style_and_layout_for`，補回歸測試 `container_queries_child_iframe_resize_updates_on_get_computed_style`。
- **情境與截圖驗證**：
  - `python3 scripts/test.py scenarios container-queries`（windowless Metal GPU）：通過（1 runs, 0 failed），並人工檢視 `container-queries-wide.png` 與 `container-queries-compact.png` 確認渲染正確。
  - `python3 scripts/test.py scenarios --window container-queries`：本 RFC 未改動視窗／wgpu 層；試跑時因測試機螢幕處於休眠遮蔽狀態（`viz_platform` `status="occluded"`）未出幀而略過真視窗執行。

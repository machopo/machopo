# RFC 0214 的進度：Fullscreen API（含 OOPIF 跨行程協調、全螢幕退出提示氣泡與 WebDriver `Fullscreen Window`）

開始日期：2026-12-14

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`PermissionsPolicyFeature::Fullscreen`、`<iframe allowfullscreen>`、CSS `:fullscreen`／`:modal`／UA stylesheet、`dom` Top Layer 狀態機與單文件 Fullscreen JS API | 完成（待審核） | 2026-12-14 |
| 第 2 階段：`protocol` 定長有界全螢幕 IPC、Browser `FrameTree` 權威 OOPIF 協調與 `renderer` `BeginMainFrame` 全螢幕時序 | 未開始 | |
| 第 3 階段：`shell` DOM 全螢幕視窗切換、Chrome 隱藏、`Escape` 攔截與 3 秒 `ExclusiveAccessBubble` 提示氣泡 | 未開始 | |
| 第 4 階段：CDP `windowState`、WebDriver `Fullscreen Window`、`about:demo`／`fullscreen` 情境、WPT `fullscreen/` 納管與收尾 | 未開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 第 1 階段：`PermissionsPolicyFeature::Fullscreen`、`<iframe allowfullscreen>`、CSS `:fullscreen`／`:modal`／UA stylesheet、`dom` Top Layer 狀態機、單文件 Fullscreen JS API（含 `[LegacyLenientSetter]`、`[Unscopable]`、Shadow DOM retargeting、popover 互動、捲動還原） | `cargo test -p site -p dom -p style -p style_resolver -p dom_api -p dom_wasm -p dom_js`、`python scripts/test.py mutate rfcs/0214-fullscreen-api/mutate-stage1.toml`（21/21 caught）、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`scripts/sanity.py` 七項檢查 |

## 做過的檢查

### 第 1 階段（2026-12-14）

- **單元與整合測試**：
  - `site`：`permissions_policy::tests::fullscreen_feature_default_self_and_delegation` 通過（`SelfOnly` 預設、跨 origin 拒絕、container policy 委派、`fullscreen=()` 阻擋）。
  - `dom`：`top_layer::tests::fullscreen_top_layer_stack_reordering_scroll_and_disconnect` 通過（巢狀堆疊、top-layer 重排、非 inert、`saved_fullscreen_scroll`、`pending_fullscreen_events` FIFO、移除元素產生 `ElementChange::FullscreenElementRemoved`）。
  - `style` 與 `style_resolver`：`invalidation::fullscreen_pseudo_class_modal_without_inert_and_ua_stylesheet`、`parallel::fullscreen_pseudo_and_modal_match_identically_in_parallel_walk`、`rule_index::tests::ua_stylesheet_empties_other_and_uses_only_known_subject_attrs` 全部通過（並於開發中抓出並修正三處問題：`html.css` 需用 `*|*:not(:root):fullscreen`／`*|*:not(:root):fullscreen::backdrop`／`*|*::backdrop` 讓 `<svg>` 與 `<math>` 命中、`style_resolver` 的 top-layer `position: absolute` 調整必須跳過 `:root` 以免 `:root:fullscreen` 破壞 `top`/`left` no-op 語意）。
  - `dom_api`（265 passed）、`dom_wasm`（83 passed，WIT 凍結清單維持不擴充）、`dom_js`（931 passed，新增 `fullscreen.rs` 8 條整合測試覆蓋 `[LegacyLenientSetter]`、`[Unscopable]`、無 legacy 前綴別名、`navigationUI` 驗證、transient user activation 同步消耗、`<dialog>`／SVG／MathML／showing popover 前置條件、auto/manual popover 互動、巢狀堆疊與重排、同元素 no-op、併發 `exitFullscreen()`、remove／move／adopt、Shadow DOM retargeting、`composed: true` 事件形狀、`allowFullscreen` 反射與 `FrameClient` 宣告節流、最終退出捲動還原）。
- **Mutation test（`rfcs/0214-fullscreen-api/mutate-stage1.toml`）**：共 21 條 mutant，**21/21 全部抓到**；過程中抓出並補齊三項缺口：
  1. `dom_api/src/permissions_policy.rs` 重複 `push` 同一 feature 為等價 mutant（`site` 的 `iter().find` 與 `protocol` 的 `WireContainerPolicy::from_site` 皆保留第一筆），改測前插 `insert(0, ...)` 優先序破壞並新增 `allowfullscreen_emits_frame_policy_change_without_duplicating_explicit_allow` 驗證 `DidChangeFramePolicy` 宣告數與節流。
  2. `style/tests/it/parallel.rs` 的 step 2 原僅標記 2 個節點而退回單執行緒 walk，改為同時切換 `.dirty` 並斷言 `parallel_walks_for_testing()` 在 step 2／3 皆遞增。
  3. `dom_js/tests/it/fullscreen.rs` 對已開啟 popover 呼叫 `requestFullscreen()` 原未斷言 `navigator.userActivation.isActive` 未被消耗，且補上呼叫後同步 `showPopover()` 的非同步覆檢失敗案例。
- **格式、靜態分析與 Sanity**：
  - `cargo fmt --check` 通過。
  - `cargo clippy --workspace --all-targets -- -D warnings` 零警告通過。
  - `python scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）全數通過（`664 docs follow the mechanical rules`）。
- **全 workspace 測試（`cargo test --workspace`）**：
  - 所有 crate 全數通過；唯獨 `shell --test it` 在 1029 個多行程測試高併發執行下出現 4 個與本階段無關的既有時序／CPU 搶佔不穩定失敗（`automation_pipe::a_client_not_reading_doesnt_hold_machopo_up` 耗時 14.58s 超過 10s 上限、`automation_pipe::discovery_tells_of_the_tabs` 行程終止狀態競態 `killed` vs `crashed`、`hot_paths::ten_frames` 多回傳 1 張 warmup `SharedImagePixelsReturned`、`trace::marks_and_measures_are_chromes_user_timing_events` 兩次時鐘讀取受排程搶佔差 2.80ms）。單獨以 `--test-threads=1` 驗證該 4 項測試全數通過（4 passed in 10.83s）。

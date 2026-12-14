# RFC 0214 的進度：Fullscreen API（含 OOPIF 跨行程協調、全螢幕退出提示氣泡與 WebDriver `Fullscreen Window`）

開始日期：2026-12-14

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`PermissionsPolicyFeature::Fullscreen`、`<iframe allowfullscreen>`、CSS `:fullscreen`／`:modal`／UA stylesheet、`dom` Top Layer 狀態機與單文件 Fullscreen JS API | 完成 | 2026-12-14 |
| 第 2 階段：`protocol` 定長有界全螢幕 IPC、Browser `FrameTree` 權威 OOPIF 協調與 `renderer` `BeginMainFrame` 全螢幕時序 | 完成（待審核） | 2026-12-15 |
| 第 3 階段：`shell` DOM 全螢幕視窗切換、Chrome 隱藏、`Escape` 攔截與 3 秒 `ExclusiveAccessBubble` 提示氣泡 | 未開始 | |
| 第 4 階段：CDP `windowState`、WebDriver `Fullscreen Window`、`about:demo`／`fullscreen` 情境、WPT `fullscreen/` 納管與收尾 | 未開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 第 1 階段：`PermissionsPolicyFeature::Fullscreen`、`<iframe allowfullscreen>`、CSS `:fullscreen`／`:modal`／UA stylesheet、`dom` Top Layer 狀態機、單文件 Fullscreen JS API（含 `[LegacyLenientSetter]`、`[Unscopable]`、Shadow DOM retargeting、popover 互動、捲動還原） | `cargo test -p site -p dom -p style -p style_resolver -p dom_api -p dom_wasm -p dom_js`、`python scripts/test.py mutate rfcs/0214-fullscreen-api/mutate-stage1.toml`（21/21 caught）、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`scripts/sanity.py` 七項檢查 |
| 第 2 階段：`protocol` 定長有界 `MaxWireLen` 全螢幕訊息、`BadMessageReason::InvalidFullscreenRequest`（`SenderChecked`）、Browser `FullscreenCoordinator`／`WebContents` 權威 OOPIF 協調、`dom_api`/`dom_js`/`renderer` `BeginMainFrame`（HTML §8.1.7.3 step 12）事件時序與跨行程同步 | `cargo test -p protocol -p dom_api -p dom_js -p renderer -p browser -p shell --test it fullscreen::`（含真實多行程 OS PID OOPIF）、`python scripts/test.py mutate rfcs/0214-fullscreen-api/mutate-stage2.toml`（19/19 caught）、`cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`scripts/protocol_overview.py --check`、`scripts/sanity.py` 七項檢查、`scripts/sanity_boundary_test.py`、`scripts/test.py boundary`（65/65 expected）與 `--explore 20`（20/20 expected） |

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

### 第 2 階段（2026-12-15）

- **單元與整合測試**：
  - `protocol`（61 unit + 19 integration + 6 `MaxWireLen` compile-fail doctests）全數通過；新增全固定長度 `FullscreenEnterTarget`、`RendererMsg::{EnterFullscreen, FullscreenRejected, ExitFullscreen}` 與 `RendererHostMsg::{RequestFullscreen, ExitFullscreen, DidExitFullscreenLocal}`，零新增 `legacy_unbounded`，並同步產出 `crates/protocol/MESSAGES.md`。
  - `browser`（197 unit + `fullscreen::` 3 條整合測試 + `bad_messages::` 2 條整合測試）：覆蓋 `FullscreenCoordinator` 狀態機（單調 `generation`、同 frame 巢狀、父子堆疊、兄弟替換無閃退、過期 `DidExitFullscreenLocal` 忽略、`frames_gone` 子樹拆除）、`BadMessageReason::InvalidFullscreenRequest`（`SenderChecked`，偽造／未知 token 終止肇事行程、跨站 `SwapLocalToRemote` 後的 retired token 靜默忽略）、`Permissions-Policy: fullscreen=()` 與隱藏分頁拒絕、`was_hidden()`、跨文件 `DidCommitNavigation` 退出與同文件導覽保留。
  - `dom_api`／`dom_js`（8 條單文件 `fullscreen::` 整合測試全部維持通過，standalone fallback 無回歸）與 `renderer`（219 unit）。
  - `shell`（新增 `fullscreen::` 3 條雙模式整合測試，連跑 5 次 5/5 通過，每次約 0.78s）：
    - `begin_main_frame_timing_and_disconnect_before_grant_rollback`：驗證 `promise.catch` 先於 `fullscreenerror`、`fullscreenchange`/`fullscreenerror` 在 `BeginMainFrame` 內於 `rAF` 之前（且 `rAF` 早於 `setTimeout(0)`）、同 frame 巢狀退出不觸發 `FullscreenChanged(false)`，以及 `requestFullscreen()` 後立即 `remove()` 在 Browser 授權回來時透過 `DidExitFullscreenLocal` 回滾。
    - `oopif_fullscreen_lifecycle_in_process` 與 `oopif_fullscreen_lifecycle_multi_process`（真實多行程 OS PID 隔離 `a.test`／`b.test`／`d.test`）：驗證 `<iframe allowfullscreen>` vs 未授權跨站 iframe 的 `fullscreenEnabled`、跨行程祖先 `<iframe>` `:fullscreen`/`:modal` 同步、跨行程 transient user activation 消耗、父頁 `exitFullscreen()`、父子堆疊還原不閃退、底層元素移除後子退出透過 `DidExitFullscreenLocal` 結束分頁全螢幕、Browser 主動 `exit_fullscreen()`，以及子 OOPIF 崩潰後主頁存活並退出全螢幕。
    - 開發與 baseline 檢查中抓出並修正兩項測試缺口：`retired_frame_token` 測試改為走真實跨站 `SwapLocalToRemote` 產生 `LocalLookup::Retired`；`shell::fullscreen` 等待條件補上 `fullscreen_events.len()` 因果斷言以消除 `is_fullscreen()` 同步更新早於 `host_rx` 讀取 `ContentsEvent::FullscreenChanged` 的競態。
- **Mutation test（`rfcs/0214-fullscreen-api/mutate-stage2.toml`）**：共 19 條 mutant，**19/19 全數抓到**；過程中抓出並補齊 `FullscreenCoordinator::frames_gone` 同時移除 `[mid, leaf]` 子樹的 `retain` 過濾測試。
- **格式、靜態分析與 Sanity**：
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`（零警告）、`git diff --check` 全數通過。
  - `python scripts/protocol_overview.py --check`、`python scripts/sanity_boundary_test.py`（18/18 OK）與 `python scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`：`664 docs follow the mechanical rules`）全數通過。
- **Process 邊界壓力測試**：
  - `python scripts/test.py boundary`：`65 run, 0 unexpected`。
  - `python scripts/test.py boundary --explore 20`：`20 run, 0 unexpected`（8 pass、8 既有 `DetachUnknownFrame`、4 既有 `SrcdocOfUnknownFrame`）。
- **全 workspace 測試（`cargo test --workspace` 與其餘 crate 補跑）**：
  - 全 workspace 所有 crate 均全數通過；`shell --test it` 在 1036 個測試高併發執行下 1032/1036 通過（含本階段全部測試），出現 4 個與本階段無關的失敗：3 項 `automation_pipe`（`a_client_not_reading_doesnt_hold_machopo_up`、`discovery_tells_of_the_tabs`、`the_profiler_samples_the_pages_script`）於 `--test-threads=1` 單獨驗證全數通過；另 1 項 `blob_registry::blob_stream_and_text_stream_multi_process` 經排查為該既有測試檔在 `/truncate` barrier 僅讀取 512 B 即直接 drop `TcpStream`（未讀完含 `Machopo/0.1` 的完整 HTTP 請求標頭），在 Windows Winsock 觸發 TCP RST（`net::ERR_CONNECTION_RESET`），與本階段改動無關。`shell`（`--lib`／`--doc`）與之後的 `site`、`sql`、`style`、`style_resolver`、`text`、`trace_event`、`ui`、`viz`、`viz_platform`、`webcrypto` 皆補跑確認全數通過。

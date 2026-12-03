# RFC 0155 的進度：流暢 Resize（UI `BeginFrame` 合併、Resize 背壓、Commit Deadline 與 Windows DirectComposition）

開始日期：2026-12-03。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. UI 60Hz `BeginFrame` 合併＋`WebContents` resize 背壓（`1A` + `2A-1`） | 完成 | 2026-12-03 |
| 2. `ProxyImpl` BeginImplFrame commit deadline（`3A`） | 完成 | 2026-12-03 |
| 3. Windows DX12 `DxgiFromVisual` 實測與切換（待開工前實測並確認決定 4） | 待開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| Viz 啟動回報傳遞 `LocalSurfaceId` | `crates/viz/src/thread.rs` 的 `viz_thread_ticks_deadlines_without_begin_frame_clients_and_notifies_on_activation` 驗證 `on_frame_token` 回傳正確 `(frame_token, local_surface_id)` |
| `WebContents::resize_interactive` 單一在途背壓、單調驗證、6 幀逾時與生命週期重置 | `crates/browser/src/web_contents.rs` 的 `resize_interactive_backpressures_until_viz_activation_and_flushes_latest`、`resize_interactive_backpressure_expires_after_max_frames_and_resets_on_lifecycle` |
| `BrowserView` 60Hz `BeginFrame` 合併（含 `ScaleFactorChanged` 與側邊欄拖曳）、背壓期間保留 4 幀同步 deadline、純 chrome 重繪零阻塞、`DidNotProduceFrame` 防卡死、尾幀自動補送與閒置退訂 | `crates/shell/tests/it/browser_view.rs` 的 `interactive_resize_coalesces_until_begin_frame_and_backpressures_tab`、`sidebar_drag_coalesces_until_begin_frame_and_flushes_on_mouse_up` |
| 既有 resize、OOPIF resize、sidebar 與真視窗自動化無退步 | windowless 與 `--window` 情境測試（`resize`、`resize-observer`、`oopif-resize`、`sidebar`、`sidebar-collapse`、`sidebar-scroll`）皆通過並目視確認截圖；`MACHOPO_WINDOW_TESTS=1` 的 `automation_pipe::` 62 項全過 |
| `ProxyImpl` 動態 `IMMEDIATE` / `REGULAR`（8 ms）commit deadline、超時管線化與捲動／隱藏／GPU 遺失搶佔 | `crates/compositor/src/proxy_impl.rs` 的 `commit_deadline_draws_fast_commit_and_abort_on_same_begin_frame`、`commit_deadline_timeout_answers_once_and_pipelines_subsequent_frames`、`commit_deadline_preempted_by_scroll_hide_and_context_lost`、`wait_for_all_pipeline_stages_ignores_commit_deadline` |
| `CompositorRunner` 多 local root 最早 deadline `recv_deadline` 喚醒與 `render_thread` 視窗模式啟用接線 | `crates/compositor/src/proxy_main.rs` 的 `compositor_runner_fires_commit_deadline_and_draws_fast_commit_same_frame`、`crates/renderer/src/render_thread.rs` 的 `begin_impl_frame_deadline_enabled_only_when_not_waiting_for_all_stages`，以及 `demo-busy`／`wheel`／`css-animations`／`transitions`／`resize`／`oopif-resize` windowless 與 `--window` 情境全過 |

## 做過的檢查

### 第 1 段（2026-12-03）

- 單元與整合測試：`cargo test --workspace` 全數通過（62 個測試執行檔、5,905 passed、0 failed、2 ignored）。
- 真視窗自動化測試：`MACHOPO_WINDOW_TESTS=1 cargo test -p shell --test it automation_pipe::` 全數通過（62 passed、0 failed）。
- 情境測試：
  - `python scripts/test.py scenarios resize resize-observer oopif-resize sidebar sidebar-collapse sidebar-scroll`：9 runs、0 failed。
  - `python scripts/test.py scenarios --window resize resize-observer oopif-resize sidebar sidebar-collapse sidebar-scroll`：6 runs、0 failed，並已檢視 `target/automation-results/` 截圖（`resize/{narrow,wide-again}.png`、`oopif-resize/window-wide.png`、`sidebar/sidebar.png`）。
- Mutation test：`python scripts/test.py mutate rfcs/0155-smooth-resize/mutations-stage1.toml` 執行 17 組突變，17 of 17 caught（0 survived）。
- 靜態檢查：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`python scripts/sanity.py` 全部 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs` 515 份文件）皆通過。

### 第 2 段（2026-12-03）

- 單元與整合測試：`cargo test --workspace` 全數通過（62 個測試執行檔、5,911 passed、0 failed、2 ignored）。
- 情境測試：
  - `python scripts/test.py scenarios resize resize-observer oopif-resize demo-busy wheel css-animations transitions`：7 runs、0 failed。
  - `python scripts/test.py scenarios --window resize resize-observer oopif-resize demo-busy wheel css-animations transitions`：7 runs、0 failed，並已檢視 `target/automation-results/` 截圖確認畫面正常。
- Mutation test：`python scripts/test.py mutate rfcs/0155-smooth-resize/mutations-stage2.toml` 執行 11 組突變，11 of 11 caught（0 survived）。
- 靜態檢查：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`python scripts/sanity.py` 全部 7 項（含 `docs` 515 份文件）皆通過。

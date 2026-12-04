# RFC 0156 的進度：Viz 平台視窗合成與系統真實 VSync

開始日期：2026-12-04

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：跨平台底座與止血（`viz_platform` 骨架、`BeginFrameArgs.interval_ms`＋動態 deadline、`VizCompositorThread`/`CrGpuMain` 雙執行緒與 `DisplayScheduler`、修 `Outdated` 丟幀與 `RedrawRequested` 閘門） | 完成 | 2026-12-04 |
| 第 2 段：Windows DirectComposition + Compositor Clock | 未開始 | |
| 第 3 段：macOS Core Animation + `DisplayLink` | 未開始 | |
| 第 4 段：Linux Wayland 原生呈現與 `wl_surface.frame` + X11 退路 | 未開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `viz_platform` 安全邊界與零 `winit` 依賴 | `python scripts/sanity.py unsafe`、`python scripts/sanity.py deps`、`python scripts/sanity.py boundary` 與 `crates/viz_platform/soundness.md` 審查（第 1 段零 `unsafe` 區塊） |
| 雙執行緒排程與 `DisplayScheduler` 不被阻塞 | `cargo test -p viz --lib`（139 passed）與 `python scripts/test.py mutate rfcs/0156-platform-compositing/mutations-stage1.toml`（阻塞模擬 renderer 驗證 `on_frame_token` 不阻塞、命中樹更新嚴格早於 `on_frame_token`、FIFO `CreateSharedImage` 與 `SharedImageLease` 即時釋放、`pending_swaps` 合併過期幀、`CopyOutputRequest` / `NotDrawn` 重試、外接 `VSyncSource` 傳播 `interval_ms` 與閒置關閉） |
| `BeginFrameArgs.interval_ms` 與高刷動態 commit deadline | `cargo test -p compositor --lib`（193 passed）與 mutation test（60 Hz 8 ms、120 Hz 4.17 ms、144 Hz 3.47 ms） |
| `Outdated` 單次重試與 `RedrawRequested` 閘門 | `cargo test -p viz_platform --lib`（9 passed）、`cargo test -p viz --lib`、`cargo test -p shell --lib`（114 passed）與 mutation test |
| 全工作區回歸、windowless 與真視窗情境零退步 | `cargo test --workspace`（63 suites、5970 passed、0 failed、2 ignored）、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`python scripts/sanity.py` 全 7 項、`python scripts/test.py scenarios`（連續兩輪皆 110 runs、0 failed）、`python scripts/test.py scenarios --window`（83 runs、0 failed、`pipe --window` 通過並目視檢視截圖）、`MACHOPO_WINDOW_TESTS=1 cargo test -p shell --test it automation_pipe::`（62 passed、0 failed） |

## 做過的檢查

### 2026-12-04（第 1 段，Windows 11 x86-64）

- **靜態檢查與格式**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`（0 警告；初輪 clippy 抓出新測試內 3 處被禁止的 `AtomicU32::fetch_add`，已改為 `AtomicBool`）與 `python scripts/sanity.py` 全 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs` 521 份文件）皆通過；變更與新增的文字檔皆確認為純 LF。
- **Mutation test**（`python scripts/test.py mutate rfcs/0156-platform-compositing/mutations-stage1.toml`）：25 of 25 caught（涵蓋 `viz_platform` 的 `advance_interval` / `SoftwareVSyncSource` / `acquire_surface_with_retry` / `apply_surface_resize`、`compositor` 的 `effective_commit_deadline`、`viz` 的 `DisplayScheduler` / `VizCompositorThread` / `CrGpuMain` / `SharedImageLease` / 命中樹優先序、以及 `shell` 的 `RedrawGate`）。
  - 首輪 mutation test 抓到測試空缺：mutant #18（`SharedImageLease::drop` 洩漏 GPU texture）一開始逃脫，原因是測試只在 `Shutdown` 後才斷言 `Weak::upgrade().is_none()`，而 `CrGpuMain` 結束時本來就會清掉 `gpu_images`；已於 `Shutdown` 前加入第 3 次 `CopyOutputRequest` 因果屏障斷言活體釋放後穩定抓到。
- **情境與真視窗驗收中發現並修正的兩個跨執行緒／跨行程競態**：
  1. **雙執行緒下命中樹晚於 `FrameTokenChanged`**：原實作僅在 `CrGpuMain` 排程出圖（`finish_draw`）時呼叫 `update_hit_test()`，當 `pending_swaps == 1` 合併延後繪製時，`on_frame_token` 仍會立刻發給 Browser 並放行 `VisualStateReady`，導致後續輸入路由讀到舊命中樹。改為 `VizCompositorThread` 在表面啟用時嚴格早於 `on_frame_token` 更新並推送 `HitTestRegions`（同時處理 hierarchy 變更與 sink 移除），補上單元測試 `hit_test_updates_before_frame_token_even_while_gpu_main_is_blocked` 與 mutant #25。
  2. **離屏受節流 OOPIF 的 `ScrollIntoViewIfNeeded` 競態（`oopif-frame-below`）**：4-worker 平行執行全量無視窗情境時，`oopif-frame-below` 於子 frame 尚未套用父層 `UpdateVisualProperties`（視口暫為 `0×0`）或元素超出子視口的情況下，`scroll_into_view_if_needed` 僅將捲動排到下一次 main frame，使 `tell_scroll_to_embedder` 沒送出 `ScrollRectToVisibleInParent` 就先回覆 `reply_webdriver`，Browser 端的 `request_visual_state` 又會略過受節流子 frame 而在父層尚未捲動前即結算完成。已於非 main frame local root 的 `scroll_into_view_if_needed` 同步執行 `update_style_and_layout`，保證 `ScrollRectToVisibleInParent` 嚴格早於 `reply_webdriver` 送出；修正後全量無視窗情境連續兩輪皆 110 runs、0 failed。
- **真視窗截圖目視檢查**（Windows 11、`target/automation-results/`）：83 份真視窗情境全部通過、83 份 `machopo.log` 零非預期錯誤與零意外軟體退回；已目視檢視 `card-corners`、`resize/{narrow,wide-again}`、`resize-observer/padded`、`sidebar`、`sidebar-collapse`、`demo-busy`、`gpu-crash/recovered`、`oopif-frame-below`、`oopif-resize/{oopif-grown,window-narrow,window-wide}`、`popup-blocker/bubble-sidebar` 與 `todomvc-app-js/done`，圓角、尺寸同步、GPU crash 恢復與文字渲染皆無異常。

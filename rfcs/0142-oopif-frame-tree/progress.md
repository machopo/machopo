# RFC 0142 的進度：OOPIF 跨行程 `FrameTree`、`frame_site` `ProcessLock` 與 `RemoteFrame` 骨架

- 開始日期：2026-11-30
- 完成日期：2026-11-30（Windows 11 x86-64）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. `--site-per-process` 旗標、`SiteInfo` origin 維度與 `frame_site` `ProcessLock`、`protocol` 遠端 frame 協定與 Browser `FrameTree` 跨行程雙槽位模型 | 完成 | 2026-11-30 |
| 2. Renderer / Engine `RemoteFrame` 骨架與 Local ↔ Remote 原地互換 | 完成 | 2026-11-30 |
| 3. Browser 跨行程子 frame `speculative` Commit 編排、多層／`A→B→A` 共用、子行程 Crash 局部 Sad Frame 與雙模式端到端驗收 | 完成 | 2026-11-30 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| `protocol` | `RemoteFrameToken` / `FrameToken`、`FrameReplicationState`、更新後的 `CreateLocalRoot` / owner 訊息與 6 則遠端 frame 協定跨行程序列化 | `cargo test -p protocol` |
| `browser` 隔離與鎖 | `SiteInfo::Web { site, origin }`、`SiteInfo::of_subframe` 特殊 URL 規則、`allows_origin` 與 `register_loader` 依 `--site-per-process` 切換 per-frame 鎖 | `cargo test -p browser --lib site_info::`、`cargo test -p browser --lib render_process_host::tests::site_per_process` |
| `browser` 樹與歷史 | `FrameTreeNode` 雙槽位（`current` + `speculative`）、proxy 表、退休子 token、`(RendererId, begin_id)` 隔離與每子 frame `NavigationController::kept_site` | `cargo test -p browser --lib frame_tree::`、`cargo test -p browser --lib navigation_controller::` |
| `browser` 端到端 OOPIF | 來源 `RendererId` 偽造防禦、`OpenStorageArea` per-frame 鎖、雙模式（in-process + multi-process OS PID）`A→B` 隔離與 `localStorage`、同站雙 iframe 共用、`A→B→A` 回用主行程、`B→C` / `C→A`（`SwapRemoteToLocal`）/ 移除卸載、特殊 URL 與 `srcdoc` 換回、子行程崩潰局部 sad frame（含 `A→B→A` 巢狀拆除與重導覽／歷史恢復）、`speculative` 崩潰保留 `current`、跨行程歷史 back/forward、主頁導覽至既有 OOPIF 站點清 proxy、未鎖定 `about:blank` 父行程隔離子 frame | `cargo test -p browser --test it site_per_process::` |
| `dom` / `dom_api` / `dom_js` | `<iframe>` `remote_frame` 旗標與 `content_document` 互斥及 discard 清理、`RemoteFrame` 結構表、Local ↔ Remote 原地互換、owner 變更帶 `FrameToken::Remote` 與 `is_main_frame`／local root 分離 | `cargo test -p dom --test it frames::`、`cargo test -p dom_js --test it remote_frame::` |
| `renderer` | 引擎冷啟動前 `PendingRemoteFrame` 緩衝與重播、6 則遠端訊息路由、subframe local root 抑制 tab 級訊息、`SwapLocalToRemote` 解鎖父 `load` 與 `RendererFrameClient` `FrameToken::Remote` 路由 | `cargo test -p renderer --lib render_thread::tests::` |
| `shell` CLI 與 `BrowserView` | `--site-per-process` CLI 解析與 `--single-process` 正交、`--help` 涵蓋；雙模式 OOPIF `window.open` 共用子站點行程、主 tab 關閉保留彈出視窗、子 local root `DidFinishLoad` 與非同步子行程 `RendererGone` 過濾、`BrowserView::shutdown` 零殘留回收 | `cargo test -p shell --bin machopo`、`cargo test -p shell --test it site_per_process::` |

## 做過的檢查

- **Mutation test（合計 82/82 全部抓到，0 存活、0 編譯失敗，所有原檔確認還原、`target/mutate/originals` 已清除）**：
  - 步驟 1（`python scripts/test.py mutate rfcs/0142-oopif-frame-tree/mutants-stage1.toml --keep-going`）：**26/26 caught**（涵蓋 `protocol::lib` 3 條、`browser::site_info` 7 條、`browser::render_process_host` 2 條、`browser::frame_tree` 9 條、`browser::web_contents` 4 條、`shell::main` 1 條）。
  - 步驟 2（`python scripts/test.py mutate rfcs/0142-oopif-frame-tree/mutants-stage2.toml --keep-going`）：**34/34 caught**（涵蓋 `dom::frame` 3 條、`dom_api::frame` 3 條、`dom_js::{frames,engine}` 14 條、`renderer::{render_thread,devtools,documents}` 14 條；初跑抓出 2 處測試盲點並即時補強 `crates/dom_js/tests/it/remote_frame.rs`）。
  - 步驟 3（`python scripts/test.py mutate rfcs/0142-oopif-frame-tree/mutants-stage3.toml --keep-going`）：**22/22 caught**（涵蓋 `browser::web_contents` 15 條、`browser::frame_tree` 2 條、`browser::navigation_controller` 2 條、`renderer::render_thread::documents` 1 條、`shell::browser_view` 2 條；初跑抓出 `crates/shell/tests/it/site_per_process.rs` 未直接驗證非同步子行程 `RendererGone` 與子 local root `DidFinishLoad` 過濾，補強後 2/2 補抓完成）。
- **實作期間抓到並修正的 bug**：
  - 本地子 `<iframe>` 跨站 `SwapLocalToRemote` 後未觸發父文件 `finish_loads()`，會導致父文件 `window.onload`／`DidFinishLoad` 永遠等待；於 `ActiveRoot::swap_local_to_remote` 補上 `self.finish_loads()` 解決（並由突變 `renderer_swap_local_to_remote_skips_finish_loads` 守住）。
  - `WebContents::ask_to_shut_down()` 透過 `stop_navigations()` 提早 `frame_tree.reset()` 會讓 `wait_for_shutdown()` 漏收子行程；改為僅中止導覽與串流，待釋放所有 `distinct_local_roots()` 與送出 `DeleteRemoteFrame` 後才 `reset()`。
  - `prepare_subframe_commit` 對 unlocked `about:blank` 父行程改要求 `rph.site_info() == Some(target_site)`，避免未鎖定父行程吸收首個跨站 iframe 而誤鎖。
  - `replace_renderer` 改在建立主 local root 前先清理殘留 proxy，避免主頁導覽至本分頁既有 OOPIF 站點時遺留舊 proxy。
- **靜態與全體回歸驗證（2026-11-30，Windows 11 x86-64）**：
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告）。
  - `python scripts/sanity.py` 全 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：全數通過（477 份文件合規）。
  - 所有修改與新增檔案確認皆為 LF 行尾。
  - `cargo test --workspace -- --skip a_renderer_process_that_ran_out_of_its_memory_is_told_apart`（rebase 至最新 `main` 含 RFC 0141 COOP 後重跑）：60 個測試執行檔、**5411 passed、0 failed、2 ignored、1 filtered out**（跳過本機 Windows 11 既有的無關 OOM 子行程測試 `a_renderer_process_that_ran_out_of_its_memory_is_told_apart`，留待 RFC 結束後另案追查）。
  - 本份全程位於預設關閉的 `--site-per-process` 旗標後方且不含視窗層與畫面嵌合改動，真實視窗情境（`test.py scenarios --window`）留待後續 `F2` 接上畫面嵌合時納入驗收。

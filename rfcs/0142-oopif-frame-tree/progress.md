# RFC 0142 的進度：OOPIF 跨行程 `FrameTree`、`frame_site` `ProcessLock` 與 `RemoteFrame` 骨架

開始日期：2026-11-30

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. `--site-per-process` 旗標、`SiteInfo` origin 維度與 `frame_site` `ProcessLock`、`protocol` 遠端 frame 協定與 Browser `FrameTree` 跨行程雙槽位模型 | 完成 | 2026-11-30 |
| 2. Renderer / Engine `RemoteFrame` 骨架與 Local ↔ Remote 原地互換 | 待辦 | — |
| 3. Browser 跨行程子 frame `speculative` Commit 編排、多層／`A→B→A` 共用、子行程 Crash 局部 Sad Frame 與雙模式端到端驗收 | 待辦 | — |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `RemoteFrameToken` / `FrameToken` 與 6 則遠端 frame 協定訊息可跨行程序列化 | `cargo test -p protocol` |
| `SiteInfo` origin 維度、`of_subframe` 特殊 URL 規則與 `allows_origin` | `cargo test -p browser --lib site_info::` |
| `RenderProcessHost::register_loader` 依 `--site-per-process` 切換 `allows_origin` / `allows` | `cargo test -p browser --lib render_process_host::tests::site_per_process` |
| `FrameTreeNode` 雙槽位（`current` + `speculative`）、proxy 表、退休子 token 與 `(RendererId, begin_id)` 隔離 | `cargo test -p browser --lib frame_tree::` |
| `WebContents` 來源 `RendererId` 驗證、跨行程不傷無辜主行程與 `--site-per-process` loader／storage 鎖檢 | `cargo test -p browser --test it site_per_process::` |
| `--site-per-process` CLI 解析與 `--single-process` 正交、`--help` 涵蓋 | `cargo test -p shell --bin machopo` |

## 做過的檢查

### 步驟 1（2026-11-30，Windows 11 x86-64）

- **新增測試**：
  - `crates/protocol/tests/it/frame_token.rs` 與 `crates/protocol/tests/it/boundary.rs`：`RemoteFrameToken` 往返解析／格式化、`FrameToken` 轉換、6 則遠端 frame 訊息與更新後之 `CreateLocalRoot` / `BeginNavigation` / `DidChangeFramePolicy` / `DidChangeSrcDoc` / `DidDetachFrame` / `NavigationDropped` 跨行程編解碼測試。
  - `crates/browser/src/site_info.rs`：`allows_origin_enforces_frame_site_and_optional_origin_keying`、`subframe_site_assignment_follows_chromium_rules`。
  - `crates/browser/src/render_process_host.rs`：`site_per_process_loader_lock_checks_frame_origin_not_top_frame`。
  - `crates/browser/src/frame_tree.rs`：`two_slot_speculative_promotion_and_cancellation`、`proxies_and_owner_only_remote_child_validation`、`begin_id_lookup_is_scoped_by_renderer_id`。
  - `crates/browser/tests/it/site_per_process.rs`：`spoofed_renderer_id_cannot_mutate_or_kill_main_renderer`、`site_per_process_flag_switches_loader_process_lock_to_frame_origin`、`site_per_process_flag_switches_storage_area_lock_to_frame_origin`。
  - `crates/shell/src/main.rs`：`site_per_process_is_orthogonal_to_process_model`。
- **Mutation test**（`python scripts/test.py mutate rfcs/0142-oopif-frame-tree/mutants-stage1.toml --keep-going`）：26 條突變全數抓到（26/26 caught，無存活、無編譯失敗，所有檔案確認還原）：
  - `crates/protocol/src/lib.rs`（3 條）：弄壞 `RemoteFrameToken::parse`、`FrameToken::as_local`、`FrameToken::as_remote`，皆由 `cargo test -p protocol` 抓到。
  - `crates/browser/src/site_info.rs`（7 條）：弄壞 `SiteInfo::for_origin`、`of_subframe`（`srcdoc`、opaque、`file:`）、`allows_origin`（opaque 放行、origin-keyed 核對、site 比對），皆由 `cargo test -p browser --lib site_info::` 抓到。
  - `crates/browser/src/render_process_host.rs`（2 條）：在 `register_loader` 忽略或反轉 `site_per_process`，皆由 `site_per_process_loader_lock_checks_frame_origin_not_top_frame` 抓到。
  - `crates/browser/src/frame_tree.rs`（9 條）：略過 `lookup_local` 對 `current`/`speculative` 來源檢查與退休 token 查詢、略過 `resolve_owner_child_token` 父端擁有者檢查、略過 `navigation_of_begin_id` 的 `RendererId` 條件、允許 `speculative` 接受 `RENDERER_COMMIT`、升格後不清舊 `by_local`、允許 `add_child_from` 重用退休 token、`remove_subtree` 不清 `by_remote`，皆由 `cargo test -p browser --lib frame_tree::` 抓到。
  - `crates/browser/src/web_contents.rs`（4 條）：略過 `UpdateTitle` 的主行程判斷、`renderer_gone_for` 無條件殺掉主行程、`commit()` 忽略 `self.site_per_process`、`open_storage_area` 忽略 `self.site_per_process`，皆由 `cargo test -p browser --test it site_per_process::` 抓到。
  - `crates/shell/src/main.rs`（1 條）：忽略 `--site-per-process` 旗標，由 `site_per_process_is_orthogonal_to_process_model` 抓到。
- **靜態與全體回歸檢查**：
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告）。
  - `python scripts/sanity.py` 全 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：全數通過。
  - `cargo test --workspace -- --skip a_renderer_process_that_ran_out_of_its_memory_is_told_apart`：60 個測試執行檔、5360 passed、0 failed、2 ignored、1 filtered out（跳過本機 Windows 11 已知無關之 OOM 子行程測試 `a_renderer_process_that_ran_out_of_its_memory_is_told_apart`）；其中改動到的 crate：`protocol` 41 passed、`browser` 330 passed、`renderer` 134 passed、`shell` 909 passed。
  - `crates/browser/tests/it/renderer_message_fuzz.rs` 同步更新為多行程路由（`has_renderer` / `on_renderer_message_from` / `received_bad_message_from`），所有 regression 測試通過。
  - 備註：本步驟為 `--site-per-process` 預設關閉下的架構底座與協議骨架，尚未變更視窗繪圖或使用者可見行為；真實視窗情境（`test.py scenarios --window`）將於步驟 3 完整接通後納入驗收。

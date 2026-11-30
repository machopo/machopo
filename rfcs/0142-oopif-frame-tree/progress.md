# RFC 0142 的進度：OOPIF 跨行程 `FrameTree`、`frame_site` `ProcessLock` 與 `RemoteFrame` 骨架

開始日期：2026-11-30

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. `--site-per-process` 旗標、`SiteInfo` origin 維度與 `frame_site` `ProcessLock`、`protocol` 遠端 frame 協定與 Browser `FrameTree` 跨行程雙槽位模型 | 完成 | 2026-11-30 |
| 2. Renderer / Engine `RemoteFrame` 骨架與 Local ↔ Remote 原地互換 | 完成 | 2026-11-30 |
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
| `dom` `<iframe>` `remote_frame` 旗標與 `content_document` 互斥及 discard 清理 | `cargo test -p dom --test it frames::` |
| `dom_js` `RemoteFrame` 結構表、Local ↔ Remote 原地互換、owner 變更帶 `FrameToken::Remote` 與 `is_main_frame`／local root 分離 | `cargo test -p dom_js --test it remote_frame::` |
| `renderer` 引擎建立前 `PendingRemoteFrame` 緩衝重播、6 則遠端訊息、subframe local root 抑制 tab 級訊息與 `RendererFrameClient` 路由 | `cargo test -p renderer --lib render_thread::tests::` |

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

### 步驟 2（2026-11-30，Windows 11 x86-64）

- **新增測試**：
  - `crates/dom/tests/it/frames.rs`：`remote_frame_flag_is_mutually_exclusive_with_content_document_and_cleared_on_discard`（驗證 `is_remote_frame`/`set_remote_frame` 與 `content_document` 互斥及 `discard_document_tree` 清理）。
  - `crates/dom_js/tests/it/remote_frame.rs`（5 條整合測試）：
    - `create_update_crash_delete_and_close_page_for_remote_frames`：`RemoteFrame` 建立、`ChildFrameCrashed`、`DidUpdateReplicationState` 清除 crash、`DeleteRemoteFrame` 與 `close_page` 清理。
    - `swap_local_to_remote_preserves_iframe_and_routes_owner_changes_with_remote_token`：原地 Local → Remote 互換保留 `<iframe>`、`unload` 執行而不送 `DidDetachFrame`、移除子 `FrameView`、拒絕互換 local root 本身且不誤觸發主影格 `unload`、後續 `src`/`srcdoc`/`sandbox`/移除皆送 `FrameToken::Remote`。
    - `swap_remote_to_local_restores_local_child_in_place_without_create_notification`：原地 Remote → Local 互換還原為瀏覽器指定 token 的本地子 frame、帶入 replicated `name` 與 `sandbox`、重建子 `FrameView` 且不送 `DidCreateChildFrame`。
    - `parent_navigation_detaches_remote_children_and_delete_remote_frame_stays_quiet`：父頁導覽清理直屬 remote 子節點並通知 `frame_detached(Remote)`；瀏覽器驅動的 `DeleteRemoteFrame` 清除 owner 旗標但不回報 `DidDetachFrame`。
    - `subframe_local_root_is_distinct_from_main_frame`：`is_main_frame == false` 的 subframe local root 帶入 `replication.name` 為初始 `window.name`、不送 `title_changed`、`related_top_documents` 排除它、`window.close()` 傳 `top: false`、`tell_lifecycle` 傳 `top: false`。
  - `crates/renderer/src/render_thread.rs`（2 條無引擎依賴單元測試）：
    - `pre_engine_remote_frames_buffer_and_replay_before_subframe_local_root`：冷啟動引擎建立前 `CreateRemoteFrame`/`DidUpdateReplicationState`/`ChildFrameCrashed`/`DeleteRemoteFrame` 緩衝，於 `ensure_engine` 在註冊 local root 前依序重播；subframe local root 同步 `first_local_root` 頁級狀態、不送 `UpdateTitle`/`DidReceiveUserActivation`/`RequestClose`/不排 `NewContentTimeout`，同時保留 per-local-root 路由之 `DidCommitNavigation` 與 `DidFinishLoad`；引擎啟動後之 `SwapLocalToRemote`/`SwapRemoteToLocal`/`DidUpdateReplicationState`/`ChildFrameCrashed`/`DeleteRemoteFrame`/`DestroyLocalRoot` 完整路由。
    - `renderer_frame_client_routes_remote_tokens_and_guards_main_frame_messages`：`RendererFrameClient` 以 `is_main_frame` 守衛 `UpdateTitle`/`RequestClose`，並將 `FrameToken::Remote` 透傳至 `DidChangeFramePolicy`/`DidChangeSrcDoc`/`BeginNavigation`/`DidDetachFrame`。
- **Mutation test**（`python scripts/test.py mutate rfcs/0142-oopif-frame-tree/mutants-stage2.toml --keep-going`）：34 條突變全數抓到（34/34 caught，無存活、無編譯失敗，所有檔案確認還原）：
  - `crates/dom/src/frame.rs`（3 條）：`set_remote_frame`、`set_content_document` 與 `discard_document_tree` 之旗標互斥與清理，皆由 `cargo test -p dom --test it frames::` 抓到。
  - `crates/dom_api/src/frame.rs`（3 條）：`SrcChanged|SrcdocChanged`、`SandboxChanged`、`remove_child_frame` 略過 `is_remote_frame`，皆由 `cargo test -p dom_js --test it remote_frame::` 抓到。
  - `crates/dom_js/src/frames.rs` 與 `engine.rs`（14 條）：`close_page` 漏清 remote、`update_replication_state` 未清 crash、`tell_title`/`tell_lifecycle`/`navigate`/`related_top_documents` 混淆 `is_main_frame` 與 local root、`swap_local_to_remote` 放行 root／跳過 `unload`／跳過 `child_frame_removed`、`swap_remote_to_local` 跳過 `child_frame_created`／丟棄 `replicated_name`、`delete_remote_frame` 未清 owner 旗標、`clear_children` 漏報直屬 remote detach、`create_window_reusing` 漏帶初始 `replication.name`（初跑時抓到 2 條測試盲點並即時補強 `remote_frame.rs` 後 14/14 全部抓到）。
  - `crates/renderer/src/render_thread.rs`、`devtools.rs`、`documents.rs`（14 條）：`first_local_root` 狀態同步、冷啟動前 `DeleteRemoteFrame`/`DidUpdateReplicationState`/`ChildFrameCrashed` 緩衝與 `ensure_engine` 重播、`configure_local_root`、初始 `replication.name` fallback、`paint_holding`/`NewContentTimeout`/`tell_user_activation`/`RendererFrameClient::{title_changed, navigate}` 之 `is_main_frame` 守衛，以及 `swap_local_to_remote`/`swap_remote_to_local` 接線，皆由 `cargo test -p renderer --lib render_thread::tests::` 抓到。
- **靜態與全體回歸檢查**：
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告）。
  - `python scripts/sanity.py` 全 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：全數通過（過程發現測試內不可使用 `static` 或在 renderer 端點名 `VizMsg`，改存於 `StubEngine` 實例內部後通過 `sanity.py boundary`）。
  - `cargo test --workspace -- --skip a_renderer_process_that_ran_out_of_its_memory_is_told_apart`：60 個測試執行檔、5368 passed、0 failed、2 ignored、1 filtered out（較步驟 1 新增 8 條測試；跳過本機 Windows 11 已知預先失敗之 OOM 子行程測試）；其中改動到的 crate：`dom` 2+262 passed、`dom_api` 39+204 passed、`dom_js` 2+590 passed（1 ignored）、`dom_wasm` 14+51 passed、`renderer` 136 passed、`browser` 330 passed（含既有 R1 `multi_local_root` 雙 local root 測試驗證 `DidFinishLoad` 契約完整無破）。
  - 備註：本步驟仍屬 `--site-per-process` 預設關閉下之 renderer／engine 骨架，尚未動到視窗呈現；真實視窗與雙模式 E2E 驗收將於步驟 3 完成後一併執行。

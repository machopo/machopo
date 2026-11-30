# RFC 0139 的進度：同網站 `window.open`、`opener` 與周圍 API

開始日期：2026-11-30，平台：Windows 11 x86_64（`rust-toolchain.toml` 釘住版本），分支：`0139`。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：同步 `CreateNewWindow`、`window.open` / `opener` / `window.name`、初始 `about:blank` 專屬 `initial_loader`、`sessionStorage` 複製、跨站 iframe `ProcessLock` 保護與跨分頁導覽 | 做完 | 2026-11-30 |
| 第 2 段：具名查找、連結 `target` / `rel=opener` 統一、`window.close()` / `closed`、`AutomationSession` 關分頁結算、情境 / WPT / wdspec 驗收與 `docs/` 更新 | 待做 | — |

## 驗收

### 第 1 段

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| `protocol` 同步開窗與名稱訊息 | `RendererHostMsg::CreateNewWindow`（非 process-level，`refusal()` 回 `CreateNewWindowReply::Blocked`）、`RendererMsg::NewWindowCreated`、`CreateNewWindowReply::{Blocked, Ignored, Created { page, local_root, devtools_frame_token, frame_sink_id, visual_properties, hidden, focused, initial_loader }}`、`RendererHostMsg::DidChangeName`、`RendererMsg::CommitNavigation.frame_name` | `cargo test -p protocol`（23 lib + 15 it）、`mutants-1.toml` |
| `browser` 開窗、安全邊界、儲存複製與發起者查表 | `DomStorageContext::clone_namespace` 快照複製與後續寫入雙向隔離；`FrameTree::{name, set_name, set_initial_origin}` 與 `reset_with_local_token` 跨換行程保留 `name`；`WebContents::create_new_window` 核對未知 opener（`NavigationByUnknownFrame`）、`allow-popups` sandbox（`NewTabOfSandboxedFrame`）、`opens_windows` / `user_gesture` / `automation` popup blocker，以及跨網站 iframe 觸碰 `ProcessLock` 時透過 `site_info::allows` 強制降級為隔離 `noopener`；`WebContents::new_window_in` 共用 opener `SiteInstance`/host 並先登記初始 `about:blank` 專屬 `initial_loader`；`DidChangeName`（未知 frame 判 `StateOfUnknownFrame`）與 `CommitNavigation.frame_name`；未知 initiator 的 `BeginNavigation` 暫存 `InitiatedElsewhere` 供外層查核 | `cargo test -p browser --test it dom_storage::session_storage_clone_namespace`、`cargo test -p browser --test it window_open::`（5/5）、`mutants-1.toml` |
| `dom` / `dom_api` / `dom_js` 開窗、`opener`、`name` 與獨立結果 | `Window.open(url, target, features)`（`noopener`/`noreferrer`/boolean features tokenizer、無效 URL 拋 `SyntaxError` 不呼叫 host、`about:blank` 原地填入 quirks 骨架且不送多餘導覽、有 URL 時送 opener 發起的 `FrameNavigation::To`、非 blocked 時消耗 transient user activation）；`Window.opener`（getter、`window.opener = null` 依 HTML §7.2.2 永久 disown、非 `null` 寫入走 `[Replaceable]`、同 process 導覽保留並於 opener 導覽時 retarget 所有子視窗的 `dom::Window.opener`）；`Window.name`（getter/setter 送 `FrameNavigation::Name`、跨頂層與子 iframe 導覽保留、`set_frame_name` 供跨站換行程初始化）；`dom_api::cookie` 優先使用文件自身的 `initial_loader`；`EngineLocalRoot::take_harness_results` 隔離兄弟 local root；`local_root_set_layout` 重播 layout 掛上前已建立的子 iframe；無 `DocumentLoader` 的初始 `about:blank` `document.title` 同步 | `cargo test -p dom_js --test it window_open::`（10/10）、`cargo test -p dom -p dom_api -p dom_js`、`mutants-1.toml` |
| `renderer` 同步開窗與接線 | `task_queue` 將 `NewWindowCreated` 導向 `post_reply`；`RendererFrameClient::create_new_window` 以 `sync_call_of(Some(local_root), ...)` 同步建好 `OpenedPage` 並透過 `OpenedRootFactory` 暫存 `PendingOpenedRoot`，於 task 結束前由 `RenderThread::adopt_opened_roots` 與 `ActiveRoot::show_initial_document` 掛上 `FrameWidget`、`DevToolsView` 與初始 `Frame` layout；`commit_document_navigation` 僅於新 local root 首次 commit 時套用 `CommitNavigation.frame_name` 避免覆寫同行程 `window.name`；`send_harness_results` 改為逐 local root 領取 | `cargo test -p renderer`（131 lib）、`mutants-1.toml` |
| `shell` 雙模式端到端與跨分頁查核 | `TabFactory::create_window`、`BrowserView::{open_window, begin_initiated_elsewhere, add_opened}` 與 `set_opens_windows(true)`；in-process 與真實 multi-process 雙模式驗證同站 `window.open` 共用 renderer 與雙向 `opener` / 跨分頁導覽、初始 `about:blank` 透過 `initial_loader` 執行 `fetch()` / `document.cookie` / `blob:` 與 `document.title` 同步、`sessionStorage` 複製與 `noopener` 獨立行程隔離、跨站導覽換行程保留 `window.name`，以及跨 renderer 偽造 `BeginNavigation` initiator 終止肇事行程、發起者已關閉則回 `NavigationDropped` | `cargo test -p shell --test it window_open::`（8/8，含 in-process 與 multi-process）、`mutants-1.toml` |

## 做過的檢查

- **第 1 段 Mutation test（`mutants-1.toml`，19/19 全數抓到，所有檔案已還原）**：
  - 涵蓋 `protocol::renderer`（1）、`browser::dom_storage`（1）、`browser::frame_tree`（1）、`browser::web_contents`（6）、`dom_api::frame`（3）、`dom_js::templates`（1）、`dom_js::engine`（3）、`dom_js::frames`（1）、`renderer::render_thread::documents`（1）與 `shell::browser_view`（1）。
  - 首輪第 14 條（`dom_js create_window_reusing forgets to retarget opener pointers`）因 V8 重用 global proxy，原測試只檢 JS 端 `window.opener.tag` 未抓到；於 `crates/dom_js/tests/it/window_open.rs` 補上對 `dom::Window.opener` 指標本身的 `elise::Gc::ptr_eq` 斷言後，重跑 19/19 全數抓到。
- **第 1 段完整驗證（2026-11-30，Windows 11 x86_64）**：
  - `cargo test --workspace --no-fail-fast`：除本機既有 Windows 11 環境問題 `browser` 的 `renderer_process::a_renderer_process_that_ran_out_of_its_memory_is_told_apart`（1 失敗，與本 RFC 無關）外全數通過，包含 `protocol` 23 lib + 15 it、`dom` 2 lib + 261 it、`dom_api` 39 lib + 204 it、`dom_js` 2 lib + 582 it + 1 marking、`renderer` 131 lib、`browser` 63 lib + 256/257 it、`shell` 107 lib + 13 bin + 785 it 及所有其他 crate。
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 全數通過零警告。
  - `python scripts/sanity.py` 全 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）全數通過。
  - 所有修改與新增檔案確認均為 LF 行尾，無殘留 mutation 變更。

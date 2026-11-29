# RFC 0136 的進度：通用多 `LocalRootWidget` 與共用 `RenderProcessHosts` 底座

開始日期：2026-11-29。目前完成第 1、2 段（2026-11-29，Windows 11 x86_64）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：Browser 行程表、Token 分離、`ViewSinks` 與 `ScriptEngineKind` 鎖定 | 做完 | 2026-11-29 |
| 第 2 段：單 Compositor Thread 多 `ProxyImpl`、共用 `RasterPool` 與 Engine 兩層拆分 | 做完 | 2026-11-29 |
| 第 3 段：`renderer` 拆出 `LocalRootWidget` + `ThreadShared`、移除 `replace_engine` 與多 Local-Root 端到端驗收 | 待開始 | |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| `protocol` 身分與路由 | `LocalFrameToken` / `DevToolsFrameToken` / `PageToken` 分離；`Routed<M>` 封裝、`ToSink` Viz 封裝、`CreateLocalRoot` / `DestroyLocalRoot`、`CommitNavigation.script_engine`、`RendererHostMsg::{is_process_level, refusal}`、`BrowserSender::bound`、`CompositorFrameSinkSender::{local_factory, over, for_sink}` | `protocol` 單元測試、`sanity.py boundary`、`mutants-1.toml` |
| `protocol::prescan` | 瀏覽器側無 panic 的 `<meta name="script" content="wasm">` prescan（`PRESCAN_BYTES = 1024`、`ScriptEngineKind::of_document(mime, start, wasm_engine)`），與 `dom_api` `<meta charset>` 共用掃描器 | `protocol` 的 `prescan::tests`、`mutants-1.toml` |
| `browser` 行程表與路由 | `BrowsingInstanceId`、`SiteInstance`、`RenderProcessHosts`（`add` / `attach_site_instance` / `add_local_root` / `share` / `instance_for` / `release_local_root` / `route` / `tabs_of`）、`Route::{LocalRoot, Renderer, Retired, Bad, Gone}`、同步呼叫 refusal、惰性回收 | `browser` 的 `site_instance::tests`、`mutants-1.toml` |
| `browser` 安全邊界與生命週期 | `ChannelHost` `ViewSinks` 白名單驗證（`BadMessageReason::UnknownFrameSink`）、三態 `Forwarding::{All, Gone, Nothing}`、`ScriptEngineKind` 鎖定與 `devtools_commanded`、host 專屬 `clear_forward`、`FrameTree` 以 `FrameTreeNodeId` 為鍵並透過 `reset_with_local_token` 保留 `DevToolsFrameToken` 與進行中導覽 | `browser` 的 `render_process_host::tests`、`frame_tree::tests`、`process_swap::*`、`renderer_process::a_renderer_process_sending_to_an_unknown_frame_sink_is_killed`、`renderer_message_fuzz`、`mutants-1.toml` |
| `shell` 接線與自動化 | `BrowserView` 擁有 `RenderProcessHosts`、`TabFactory::{create, destroy}` 傳遞 `&mut RenderProcessHosts`、`on_contents_event` 支援 `Route::Renderer(tabs)` 逐分頁回傳、`AutomationSession` 以 `DevToolsFrameToken` 記錄已 commit 狀態並於分頁關閉時以 `end_waits(..., TARGET_CLOSED)` 收尾等待（不設 `closed_renderers`）；`window` / `windowless` / `headless` / `devtools_pipe_handler` 接線完成 | `shell` 單元與整合測試（含 `windowless::closing_a_tab_fails_its_pending_waits`、`devtools_network::a_replaced_documents_fetches_are_cancelled`）、`scenarios`、`scenarios --window`、`wpt dom/collections/`、`mutants-1.toml` |
| `compositor` 多 `ProxyImpl` 與共用 `RasterPool` | `RasterPool`（`OnceLock<Option<rayon::ThreadPool>>` 惰性初始化）由 `CompositorHandle` 擁有並經 `LayerTreeHost::new_threaded` 共用；`CompositorRunner` 以 `HashMap<LocalFrameToken, ProxyImpl>` 多工管理、`early` 緩衝與 `retired` 集合避免 late message 洩漏、`ContextLost` 廣播全活躍 proxy、`Shutdown(token)` 僅移除單一 proxy、`Exit` 才結束執行緒 | `compositor` 單元測試（含 `two_local_roots_interleave_broadcast_context_lost_and_retire_independently`、`two_local_roots_share_one_lazy_raster_pool`）、`mutants-2.toml` |
| `bindings` 動態 Inspector Context Groups | 移除 `CONTEXT_GROUP = 1`；改為 `DefaultContexts = Rc<RefCell<HashMap<i32, v8::Weak<v8::Context>>>>` 與依 `context_group` 標記的 `Reported`；`attach` / `context_created` / `contexts_cleared` / `Queue::{paused, waiting, render}` 全面支援多 group 隔離，並同步更新 `crates/bindings/soundness.md` | `bindings` 單元與整合測試（含 `devtools_context_groups`）、`sanity.py unsafe`、`mutants-2.toml` |
| `dom` 與 `dom_api` 兩層拆分 | `dom` 新增 `DocumentData::page_id`、按頁隔離的 `session_history_of` / `set_session_history_of` / `push_session_history_entry_of` / `remove_page_session_history`，以及依文件過濾的 `take_dom_changes_for` / `take_console_notes_for` / `take_image_fetches_for` / `take_script_fetches_for` 與 `discard_document`；`dom_api` 新增 `PageId`、零配置借用控制代碼 `EngineLocalRoot<'a>`（含 `into_dom_and_layout`）、`Layouts`（`LendLayout::lend_for` 按 `layout.shows(doc)` 與 `fallback_any` 解析）、`DevToolsPage::{root, show_root}`，並於 `ScriptEngine` 移除 `top_frame` 與 `set_main_frame_tokens` | `dom` 與 `dom_api` 單元及整合測試（含 `probes::changes_console_notes_and_session_history_isolate_by_document_and_page`、`layout::tests::layouts_lend_for_matches_document_and_fallback_any`）、`mutants-2.toml` |
| `dom_js`、`dom_wasm` 多頁與 `renderer` 薄層接線 | `V8Engine` 與 `WasmEngine` 移除 `const TOP`，以引擎自持序號管理多 `PageId` 與多 `LocalRoot`（`V8Engine` 維持 `Box<Layouts>` 獨立於熱路徑並先於 `Dom` drop；`WasmEngine` 共用 `StoreSet` 並按 `root` 釋放 store）；`renderer` 暫維持單頁／單 local root 結構並接上 `CompositorHandle`、`PageId`、`EngineLocalRoot` 與 `child_token`/`child_of_token` 過濾 | `dom_js`（含 `multi_local_root::*`）、`dom_wasm`（含 `two_local_roots_share_one_wasm_engine_and_destroy_independently`）、`renderer` 與全 workspace 測試、`mutants-2.toml` |

## 做過的檢查

- **第 1 段 mutation test**（`mutants-1.toml`，18 個，全數抓到）：涵蓋 `protocol::prescan`（3）、`protocol::renderer`（`is_process_level`、`refusal`，2）、`browser::site_instance`（`route`、`release_local_root`、`instance_for`，6）、`browser::render_process_host`（`check_frame_sink`、`Forwarding::passes`、`script_engine` + `devtools_commanded`，4）、`browser::frame_tree`（`reset_with_local_token` 的 `by_local` 與進行中 `navigation`，2）與 `shell::automation_session`（分頁關閉 `end_waits`，1）。首輪第 17 條（`reset_with_local_token drops pending navigation`）未抓到，補齊 `frame_tree::tests::reset_preserves_devtools_token_and_pending_sandbox_while_swapping_local_token` 斷言後重跑 18/18 全數抓到，且確認檔案均已還原。
- **第 2 段 mutation test**（`mutants-2.toml`，18 個，全數抓到）：涵蓋 `compositor::proxy_main`（`ContextLost` 廣播、`Shutdown` 不結束執行緒、`Shutdown` 移除 proxy、`early` 重播、共用 `RasterPool`，5）、`bindings::devtools`（`ensure_default_context_in_group`、`contexts_cleared` 隔離 `default_contexts` 與 `reported`，3）、`dom`（`take_dom_changes_for`、`take_console_notes_for`、`session_history_of`，3）、`dom_api::layout`（`Layouts::lend_for` 的 `layout.shows(doc)` 比對，1）、`dom_js`（`send_image_fetches`、`send_script_fetches`、`DevToolsPage::show_root` 還原 layout、`destroy_local_root` 清除單一 context group、`set_page_visible` 按頁套用，5）與 `dom_wasm`（`drop_scripts_for` 僅清除指定 local root 的 store，1）。首輪 18/18 全數抓到，檔案均已還原。
- **不穩定的測試／本機觀察**（Windows 11）：
  - `browser` 的 `renderer_process::a_renderer_process_that_ran_out_of_its_memory_is_told_apart`：在本開發機上以 `ExitStatus(3221225794)`（`0xC0000142` `STATUS_DLL_INIT_FAILED`、`out_of_memory: false`）失敗（同機 `shell` 的 `renderer_sandbox_windows` 13 個全過）。屬本機既有環境問題，與本 RFC 改動無關。
  - `shell` 的 `automation_pipe::a_single_processs_hung_renderers_have_their_script_stopped`：在全套件併行高負載下首次跑出 `4.0003516s`（門檻 `< 4s`），單獨重跑及後續完整 `cargo test --workspace` 皆通過。
  - `shell` 的 `devtools_log::a_new_window_a_click_doesnt_open_is_logged_at_the_document`：原測試在 `load()` 後未先等首幀即送 `Input.dispatchMouseEvent`，在 Windows DX12 初始化較慢時輸入被丟棄；比照 `devtools_overlay.rs` 補上 `Page.captureScreenshot` 等待首幀後穩定通過。
  - `shell` 的 `devtools_network::a_replaced_documents_fetches_are_cancelled`：因決策 5 讓 JS → Wasm 改為切換 renderer process，更新為 `/js` 驗證同 process 取消事件、`/wasm` 驗證切換 renderer PID 且舊 fetch 不回傳至新文件。
- **跑過的**（第 1 段，2026-11-29，Windows 11 x86_64）：
  - `cargo test --workspace --no-fail-fast`：除上述本機既有 `browser` 的 `a_renderer_process_that_ran_out_of_its_memory_is_told_apart`（1 失敗）外全數通過（含 `browser` 62 lib + 240/241 it、`shell` 107 lib + 777 it 及所有其他 crate）。
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 全數通過零警告。
  - `python scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）全數通過。
  - `python scripts/test.py scenarios`：99 runs, 0 failed。
  - `python scripts/test.py scenarios --window tabs`（`link-tabs`、`tabs`：2 runs, 0 failed）與 `python scripts/test.py scenarios --window sad-tab`（1 run, 0 failed，並已檢視 `target/automation-results/sad-tab/sad-tab.png` 畫面正確）。
  - `python scripts/test.py wpt dom/collections/ --no-build`：67 checks（12 tests, 55 subtests）、0 unexpected results（`wpt dom/lists/` 亦跑通 5 tests / 189 subtests，僅既有 `iframe.sandbox` 1 項 `UNEXPECTED-PASS`）。
  - 所有修改與新增檔案確認均為 LF 行尾，無殘留 mutation 變更，未執行 commit / push。
- **跑過的**（第 2 段，2026-11-29，Windows 11 x86_64）：
  - `cargo test --workspace --no-fail-fast`：除上述本機既有 `browser` 的 `a_renderer_process_that_ran_out_of_its_memory_is_told_apart`（1 失敗）外全數通過（含 `compositor` 140、`bindings` 82、`dom` 263、`dom_api` 243、`dom_js` 575、`dom_wasm` 65、`renderer` 128、`browser` 62 lib + 240/241 it、`shell` 107 lib + 13 bin + 777 it 及所有其他 crate）。
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 全數通過零警告。
  - `python scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）全數通過。
  - `python scripts/test.py mutate rfcs/0136-multi-local-root-foundation/mutants-2.toml`：18/18 全數抓到，且 `cargo fmt` 後重新驗證全部 18 條 `from` 精準唯一匹配。
  - 所有修改與新增檔案確認均為 LF 行尾，未執行 commit / push。

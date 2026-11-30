# RFC 0144 的進度：OOPIF 正式畫面嵌合與測試多 sink 底座

- 開始日期：2026-11-30
- 完成日期：2026-12-01
- 狀態：已完成（Windows 11 x86-64，AMD Radeon RX 7900 XTX）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 安全邊界與單一 `Layer::Surface` 合成底座（`protocol::viz`、`viz`、`paint`、`compositor`、`shell::browser_view`、`browser` 主頁 `EmbedToken`） | 完成 | 2026-11-30 |
| 2. Browser / Renderer 跨行程視覺接線（`dom_api`、`dom_js`、`renderer`、`browser` IO thread `SinkAuth` 與子 `VisualProperties`） | 完成 | 2026-12-01 |
| 3. 多 Sink 截圖同步、像素矩陣驗收與文件（對齊合併後的 RFC 0143 拍板決策 6 並完成全體回歸與文件收尾） | 完成 | 2026-12-01 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| `protocol::viz` | 128-bit `EmbedToken([u8; 16])` 進 `LocalSurfaceId`（移除直接 `Ord`，同 token 才以 `is_older_than` 比較、跨 token 視為換代）、`CompositorFrame::embedded_surfaces()`、`VizMsg::{Register,Unregister}FrameSinkHierarchy`、`BeginFrameObserver::with_frame_token` / `on_frame_token(u64)` | `cargo test -p protocol` |
| `viz` | `SurfaceManager` 維護 `FrameSinkHierarchy` 與 `remove` 清除雙向邊；`SurfaceAggregator` 對所有 embedder（含 root）零例外核對 hierarchy 與 `embed_token`、`PassKey::Surface` 區分嵌入尺寸、跳過全透明背景 quad；`Display::{register,unregister}_frame_sink_hierarchy` 觸發 `needs_draw`；`viz::thread` 於每次 `SubmitCompositorFrame` 呼叫 `client.on_frame_token(token)` | `cargo test -p viz` |
| `paint` | `RemoteFramePaint::{Live, Crashed}` 與 `BackgroundImages::remote_frame`（`paint` 零依賴 `protocol`）；`DisplayItemKind::{RemoteFrame, SadFrame}` 獨立 `PaintChunk`、沿用 `replaced` `InnerClip`、納入 `handed_effects`、`layer_effects` 對 `RemoteFrame` 設 `layer_can_bear = false`（非軸對齊裁切合成 `AxisAlignment`）；崩潰繪製灰底＋≥ 56×56 CSS px 居中哭臉；`paint::remote_frame_geometries` 計算 content-box 尺寸、祖輩／捲動／overflow 裁切與上層 `parent_viewport_intersection` 遞迴交集及可見性 | `cargo test -p paint` |
| `compositor` | 收斂為單一 `Layer::Surface(SurfaceLayer)` / `LayerImpl::Surface` 進入 `PropertyTrees`（刪除 `surface_layers`、`set_surface_layers`、`LayerProperties::over_surfaces`、`PassQuads::over`）；`draw_layer` 不以 `in_layer` 裁切 `quad.rect`；`damage_of_commit` 追蹤 surface 變更；`LayerTreeHost` / `LayerTreeImpl` 以 `viewport_intersection` 搭配 256 CSS px 預畫 margin 裁切 tile | `cargo test -p compositor` |
| `protocol::renderer`、`dom_api`、`dom_js` | `VisualProperties` 新增 `viewport_intersection` 與 `throttled`，新增 `RendererMsg::SetRemoteFrameSurface` 與 `RendererHostMsg::SynchronizeChildVisualProperties`；`dom_api` 重匯出 `SurfaceId`、`RemoteFrame` 保存 `surface_id`（`mark_remote_crashed` 清除、`set_remote_frame_surface(Some(_))` 復原 `crashed`）並提供 `remote_frames_of_local_root` | `cargo test -p dom_js --test it remote_frame::` |
| `renderer` | `PaintArtifactCompositor` 產出帶穩定 `LayerId` 的 `Layer::Surface`，`!is_main_frame` 根層透明（`contents_opaque: false`、`Color::TRANSPARENT`）；`FrameView::swap_remote_surfaces` 原地換 `SurfaceId` 不觸發重繪；`RenderThread` 支援 `PendingRemoteFrame` 緩衝 `surface_id`、離屏 `throttled` 暫停／恢復 `BeginFrame`（DOM timer 照跑）、`UpdateVisualProperties` 立即向下傳遞嵌套節流、以及 128 CSS px 純捲動防抖與邊界立即同步 | `cargo test -p renderer --lib` |
| `browser`（`SinkAuth`、子幾何與多 root 視覺同步） | `ViewSinks` 升級為 `Arc<Mutex<SinkAuth>>`：IO thread 核對 `to_sink.msg.check(true)` 與所有 `embedded_surfaces()`，對未授權或錯誤 `embed_token` 立即以 `BadMessageReason::FrameSink(InvalidFrameSinkMsg::EmbedsSurface)` 終結父行程，放行剛撤銷在途幀並於乾淨幀後清除；`WebContents` 為主頁與跨行程子 frame 配發 128-bit `EmbedToken`、`fallback_sink` 升級為 `Option<SurfaceId>`（跨行程子 frame 照 Chrome 不留舊畫面 fallback）、嚴格依序執行 `grant_embed` → `RegisterFrameSinkHierarchy` → `SetRemoteFrameSurface`、`Remote → Remote` / detach / crash 立即撤銷與作廢舊 sink；`ContentsEvent::FrameTokenChanged(sink, token)` 驅動 `WebContents::request_visual_state` 跨活著且未節流 local root 收斂波次（含 `dirty_roots` 補波、子崩潰補同步父 sad frame 與 Viz `FrameTokenMessageQueue` 放行 `ContentsEvent::VisualStateReady`）；`FrameTree::has_pending_subframe_loads` 追蹤未完成子導覽與子 local root `DidFinishLoad`；`WebContents::renderer_pids` 彙整所有活著的 local root renderer PID | `cargo test -p browser --lib`、`cargo test -p browser --test it site_per_process::` |
| `shell`（`BrowserView`、`headless`、`AutomationSession` 與像素矩陣） | `BrowserView` 遷入統一 `Layer::Surface`（搭配圓角 `ClipNode` 與 `sync_surface_hierarchy`），`on_contents_event` 折疊原始 renderer `VisualStateReady` 並轉出 Viz 確認後的 `ContentsEvent::VisualStateReady`；`headless.rs` 對非 root sink 呼叫 `display.add_frame_sink(sink)`、支援 embedded 重繪、回報 `on_frame_token`、`6c-i` 過渡等待 `has_pending_subframe_loads()` 與輸入後多 root 收斂；`SystemInfo.getProcessInfo` 回報含 OOPIF 在內的所有活著 renderer PID；雙模式（in-process + 真實 multi-process）完整驗證基本嵌合／`border`／`padding`／2× HiDPI、捲動（`overflow: auto`、`fixed`、`scrollTo`、真實滾輪 unthrottle 與輸入觸發 OOPIF resize）、`z-index` 交錯、透明背景、`scale`／`rotate`／`opacity`／`filter`／`clip-path`／雙層 `border-radius`、兩層嵌套 `A → B → C` 與 `A → B → A`、三層 `BrowserView → Parent → Child` 真實 GPU `Display`＋崩潰 Sad Frame＋原地復原、以及真實 `machopo --remote-debugging-pipe --headless --site-per-process` 的 `Page.captureScreenshot` | `cargo test -p shell --test it site_per_process::`、`cargo test -p shell --test it browser_view::`、`python scripts/test.py scenarios card-corners sidebar sidebar-collapse tab-strip tabs sad-tab iframes demo-turned rounded`、`python scripts/test.py reftest frames effects transforms` |

## 做過的檢查

- **Mutation test（三階段合計 57/57 全部抓到，0 存活、0 編譯失敗，原檔全數確認還原且 `target/mutate/originals/` 淨空）**：
  - **第 1 段（`rfcs/0144-oopif-compositing/mutants-stage1.toml`，15/15 抓到）**：涵蓋 `protocol::viz`（1）、`viz::{surface_aggregator, display}`（6）、`paint::{lib, layerize}`（4）、`compositor::layer_tree_host_impl`（2）、`shell::browser_view`（1）、`renderer::render_thread`（1）。初跑抓出 1 處測試盲點（`handed_effects omits remote_frame` 原測試帶 `border: 4px` 使底下原有 2 層，改補無邊框測試 `borderless_remote_frame_with_own_opacity_hands_effect_to_compositor` 後通過）。
  - **第 2 段（`rfcs/0144-oopif-compositing/mutants-stage2.toml`，22/22 抓到）**：涵蓋 `dom_js::frames`（2）、`paint::intersection`（3）、`renderer::{compositing, frame_view, render_thread}`（7）、`browser::{render_process_host, frame_tree, web_contents}`（10）。初跑 20/22 抓出 2 處盲點：改以 `Remote → Remote` 驗證 promotion 當下 `SetRemoteFrameSurface`，以及於子崩潰測試補上 `UnregisterFrameSinkHierarchy` 斷言後全數抓到。
  - **第 3 段（`rfcs/0144-oopif-compositing/mutants-stage3.toml`，20/20 抓到）**：涵蓋 `protocol::viz`（1）、`viz::thread`（1）、`browser::frame_tree`（3）、`browser::web_contents`（9）、`shell::browser_view`（1）、`shell::headless`（4）、`shell::automation_session`（1）。初跑抓出 3 處測試盲點並逐一補齊：
    1. `advance_visual_states ignores dirty_roots re-wave`：原本在 wave 1 結束前就觸發子崩潰，調整至 wave 2 等候 `sink_b` 時才觸發崩潰（並同步新增驗證 `renderer_gone_for` 漏標父端 dirty 的突變體）後兩者皆抓到。
    2. `headless skips transitional 6c-i has_pending_subframe_loads wait`：先前延遲主文件或 render-blocking `<link rel=stylesheet>` 都會被父端 `frame_navigating` 或子端首繪阻塞掩蓋；改為子頁 commit 後載入不擋首繪但擋 `load` 的 `<script async src='/slow.js'>`（250 ms 後變綠）後 100% 穩定抓到。
    3. `headless skips post-input site_per_process visual-state sync`：原單色固定尺寸 iframe 滾入無法穩定區分輸入後是否再收斂；補上真實多行程滾輪事件觸發跨站 iframe 縮放並搭配子頁 `@media (min-width: 150px)` 變色後穩定抓到。
- **實作期間抓到並修正的 bug**：
  1. `WebContents::new` / `new_from_opener` 先配發隨機 `EmbedToken` 後，`renderer::render_thread` 原本以 `!= LocalSurfaceId::default()` 判斷 placeholder，誤把未 resize 的 `0×0` 分頁當作已定尺寸而破壞 `a_click_needs_a_drawn_document`；改為檢查 `parent_sequence_number != 0 || child_sequence_number != 0` 並由 `mutants-stage1.toml` 守住。
  2. `crates/shell/tests/it/browser_view.rs` 的 `Window::until_pixel` 原本跳出迴圈前未清空剛由 `self.draw()` 排進 `self.host` 的 `ContentsEvent::FirstFrame`，導致高並行測試下偶發 `fallback_surface_id() == None` 失敗；迴圈後補上 `self.host.try_recv()` 清空即根治。
  3. `SystemInfo.getProcessInfo`（`crates/shell/src/automation_session.rs`）原本只取每個分頁主框架的 `contents.renderer_pid(hosts)`，在 `--site-per-process` 下漏報所有 OOPIF 子 renderer PID，被新測試 `oopif_automation_pipe_capture_screenshot_multi_process` 當場抓出；改為新增 `WebContents::renderer_pids` 彙整所有活著的 local root PID（排序去重）並補入 2 條 mutation test 守住。
- **高並行下觀察到的既有不穩定測試**：
  - `shell::it::automation_pipe::hung_renderers_take_the_limit_once` 與 `a_single_processs_hung_renderers_have_their_script_stopped` 在首次全 workspace 高並行負載（801 項 `shell::it` 測試同時啟動多行程與忙等腳本）下超過 4 秒牆鐘斷言（第 2 段為 6.14 秒／6.35 秒；第 3 段為 5.78 秒／5.36 秒）；獨立執行 3 項 `hung_renderers` 測試合計 2.52 秒通過，重跑整套 `cargo test --workspace` 亦全數通過，確認屬既有關閉計時測試的 CPU 競爭現象、與本份改動無關。
- **最終全體回歸與視窗層驗證（2026-12-01，Windows 11 x86-64，AMD Radeon RX 7900 XTX，釘住的 `rust-toolchain.toml`）**：
  - `cargo test --workspace`：60 個測試執行檔、**5461 passed、0 failed、2 ignored**。
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告）。
  - `python scripts/sanity.py` 全 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：全數通過（含於 `scripts/sanity.py` 補上 `BeginFrameObserver::{frame_token, with_frame_token}` 的 Browser–Viz 同行程白名單）。
  - `python scripts/test.py reftest frames effects transforms`：**44 checks（44 tests）、44 expected、0 unexpected**。
  - `python scripts/test.py scenarios card-corners sidebar sidebar-collapse tab-strip tabs sad-tab iframes demo-turned rounded`：**18 runs、0 failed**。
  - `python scripts/test.py scenarios --window card-corners tabs sad-tab iframes`（真視窗 winit + wgpu 驗證）：**5 runs、0 failed**，檢視 `target/automation-results/card-corners/card-corners.png` 與 `sad-tab/sad-tab.png` 圓角卡片與當機頁繪製均正確無誤。
  - `python scripts/test.py wpt dom/collections/`（確認改動 `automation_session.rs` 後 WebDriver／automation pipe 全路徑無回歸）：**67 checks（55 subtests、12 tests）、67 expected、0 unexpected**。
  - 所有修改與新增檔案確認皆為純 LF 行尾。

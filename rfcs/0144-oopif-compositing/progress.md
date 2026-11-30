# RFC 0144 的進度：OOPIF 正式畫面嵌合與測試多 sink 底座

- 開始日期：2026-11-30
- 狀態：進行中（Windows 11 x86-64）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 安全邊界與單一 `Layer::Surface` 合成底座（`protocol::viz`、`viz`、`paint`、`compositor`、`shell::browser_view`、`browser` 主頁 `EmbedToken`） | 完成 | 2026-11-30 |
| 2. Browser / Renderer 跨行程視覺接線（`dom_api`、`dom_js`、`renderer`、`browser` IO thread `SinkAuth` 與子 `VisualProperties`） | 完成 | 2026-12-01 |
| 3. 多 Sink 截圖同步、像素矩陣驗收與文件（對齊已合併的 RFC 0143 拍板決策 6 後開始） | 待開始 | — |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| `protocol::viz` | 128-bit `EmbedToken([u8; 16])` 進 `LocalSurfaceId`（移除直接 `Ord`，同 token 才以 `is_older_than` 比較、跨 token 視為換代）、`CompositorFrame::embedded_surfaces()`、`VizMsg::{Register,Unregister}FrameSinkHierarchy` | `cargo test -p protocol` |
| `viz` | `SurfaceManager` 維護 `FrameSinkHierarchy` 與 `remove` 清除雙向邊；`SurfaceAggregator` 對所有 embedder（含 root）零例外核對 hierarchy 與 `embed_token`、`PassKey::Surface` 區分嵌入尺寸、跳過全透明背景 quad；`Display::{register,unregister}_frame_sink_hierarchy` 觸發 `needs_draw` | `cargo test -p viz` |
| `paint` | `RemoteFramePaint::{Live, Crashed}` 與 `BackgroundImages::remote_frame`（`paint` 零依賴 `protocol`）；`DisplayItemKind::{RemoteFrame, SadFrame}` 獨立 `PaintChunk`、沿用 `replaced` `InnerClip`、納入 `handed_effects`、`layer_effects` 對 `RemoteFrame` 設 `layer_can_bear = false`（非軸對齊裁切合成 `AxisAlignment`）；崩潰繪製灰底＋≥ 56×56 CSS px 居中哭臉 | `cargo test -p paint` |
| `compositor` | 收斂為單一 `Layer::Surface(SurfaceLayer)` / `LayerImpl::Surface` 進入 `PropertyTrees`（刪除 `surface_layers`、`set_surface_layers`、`LayerProperties::over_surfaces`、`PassQuads::over`）；`draw_layer` 不以 `in_layer` 裁切 `quad.rect`；`damage_of_commit` 追蹤 surface 變更；`LayerTreeHost` / `LayerTreeImpl` `viewport_intersection` 搭配 256 CSS px 預畫 margin 裁切 tile | `cargo test -p compositor` |
| `shell::browser_view` 與 `browser` | `BrowserView` 遷入 `Layer::Surface`（搭配圓角 `ClipNode`）排入一般 chrome 與浮動側邊欄／popup 之間，以 `sync_surface_hierarchy` 維護主與 fallback `FrameSinkHierarchy`；`WebContents` 為主 frame 分配 128-bit `EmbedToken`、`fallback_sink` 升級為 `Option<SurfaceId>` 保存舊 token | `cargo test -p shell --test it browser_view`、`python scripts/test.py scenarios card-corners sidebar sidebar-collapse tab-strip tabs sad-tab iframes demo-turned rounded` |
| `protocol::renderer`、`dom_api`、`dom_js` | `VisualProperties` 新增 `viewport_intersection` 與 `throttled`，新增 `RendererMsg::SetRemoteFrameSurface` 與 `RendererHostMsg::SynchronizeChildVisualProperties`；`dom_api` 重匯出 `SurfaceId`、`RemoteFrame` 保存 `surface_id`（`mark_remote_crashed` 清除、`set_remote_frame_surface(Some(_))` 復原 `crashed`）並提供 `remote_frames_of_local_root` | `cargo test -p dom_js --test it remote_frame::` |
| `paint::intersection` | `paint::remote_frame_geometries` 透過 `Mapper` 計算每個 remote `<iframe>` 的 content-box 尺寸、祖輩／捲動／overflow 裁切與上層 `parent_viewport_intersection` 遞迴傳遞的交集、以及 `visibility: hidden` / `display: none` 可見性 | `cargo test -p paint --test it layerize::` |
| `renderer` | `PaintArtifactCompositor` 產出帶穩定 `LayerId` 的 `Layer::Surface`，`!is_main_frame` 根層透明（`contents_opaque: false`、`Color::TRANSPARENT`）；`FrameView::swap_remote_surfaces` 原地換 `SurfaceId` 不觸發重繪；`RenderThread` 支援 `PendingRemoteFrame` 緩衝 `surface_id`、離屏 `throttled` 暫停／恢復 `BeginFrame`（DOM timer 照跑）、`UpdateVisualProperties` 立即向下傳遞嵌套節流、以及 128 CSS px 純捲動防抖與邊界立即同步 | `cargo test -p renderer --lib` |
| `browser`（`SinkAuth` 與子幾何／表面接線） | `ViewSinks` 升級為 `Arc<Mutex<SinkAuth>>`：IO thread 核對 `to_sink.msg.check(true)` 與所有 `embedded_surfaces()`，對未授權或錯誤 `embed_token` 立即以 `BadMessageReason::FrameSink(InvalidFrameSinkMsg::EmbedsSurface)` 終結父行程，放行剛撤銷在途幀並於乾淨幀後清除；`FrameTree::local_root_sink_of` 跨同行程子 frame 找到外層 local root；`WebContents` 清洗不可信幾何、於 `prepare_subframe_commit` 配發新 `EmbedToken`、於 `finish_speculative_promotion` 嚴格依序執行 `grant_embed` → `RegisterFrameSinkHierarchy` → `SetRemoteFrameSurface`、`Remote → Remote` / detach / crash 立即撤銷與作廢舊 sink，雙模式（in-process 與真實 multi-process）驗證兩層嵌套 `A → B → C`、`A → B → A`、離屏節流、跨站切換與崩潰復原 | `cargo test -p browser --lib`、`cargo test -p browser --test it site_per_process::` |

## 做過的檢查

- **第 1 段 Mutation test（`rfcs/0144-oopif-compositing/mutants-stage1.toml`，合計 15/15 全部抓到，0 存活、0 編譯失敗，所有原檔確認還原）**：
  - 涵蓋 `protocol::viz` 1 條、`viz::{surface_aggregator, display}` 6 條、`paint::{lib, layerize}` 4 條、`compositor::layer_tree_host_impl` 2 條、`shell::browser_view` 1 條、`renderer::render_thread` 1 條。
  - 初跑抓出 1 處測試盲點：`handed_effects omits remote_frame` 原本的測試 iframe 帶 `border: 4px`（使 `opacity` 底下原本就有 2 層，無法區分單層 `RemoteFrame` 是否交給 compositor）；補上 `borderless_remote_frame_with_own_opacity_hands_effect_to_compositor` 後補抓通過。
- **第 1 段實作期間抓到並修正的 bug**：
  - `WebContents::new` / `new_from_opener` 為尚未 resize 的 `0x0` 分頁先配發隨機 `EmbedToken` 後，`crates/renderer/src/render_thread.rs` 原本以 `visual_properties.local_surface_id != LocalSurfaceId::default()` 判斷是否為未配置尺寸的 placeholder，導致 `0x0` 分頁誤套 `0x0` layout viewport 而非維持預設 `800x600`，讓 `browser::it::navigation::links::a_click_needs_a_drawn_document` 命中測試失敗。改為明確檢查 `parent_sequence_number != 0 || child_sequence_number != 0`，並讓 `WebContents::replace_renderer` 在尚未 resize 的分頁保留 `parent_sequence_number == 0`（並補入第 15 條 mutation test 守住）。
- **第 1 段靜態與全體回歸驗證（2026-11-30，Windows 11 x86-64，AMD Radeon RX 7900 XTX）**：
  - `cargo test --workspace`：60 個測試執行檔、**5429 passed、0 failed、2 ignored**。
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告）。
  - `python scripts/sanity.py` 全 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：全數通過（483 份文件合規）。
  - 所有修改與新增檔案確認皆為 LF 行尾。
  - `python scripts/test.py scenarios card-corners sidebar sidebar-collapse tab-strip tabs sad-tab iframes demo-turned rounded`：**18 runs、0 failed**。
  - `python scripts/test.py reftest frames effects transforms`：**44 checks（44 tests）、44 expected、0 unexpected**（另跑 `hidpi` 8 tests 亦全過）。
- **第 2 段 Mutation test（`rfcs/0144-oopif-compositing/mutants-stage2.toml`，合計 22/22 全部抓到，0 存活、0 編譯失敗，所有原檔確認還原）**：
  - 涵蓋 `dom_js::frames` 2 條、`paint::intersection` 3 條、`renderer::{compositing, frame_view, render_thread}` 7 條、`browser::{render_process_host, frame_tree, web_contents}` 10 條。
  - 初跑為 20/22，抓出 2 處測試盲點並補齊：
    1. `finish_speculative_promotion skips SetRemoteFrameSurface`：`Local → Remote` 首次切入為 `0×0` seq 0，隨後父端立刻送 `SynchronizeChildVisualProperties` 升為 seq 1 並再推一次 `SetRemoteFrameSurface`，掩蓋了 promotion 當下漏送；改對 `Remote → Remote`（保留已回報幾何、直接以新 `EmbedToken` 推 `SetRemoteFrameSurface`）驗證後抓到。
    2. `renderer_gone_for skips child crash UnregisterFrameSinkHierarchy`：原本的崩潰測試只驗 `InvalidateFrameSinkId` 與 `ChildFrameCrashed`，未斷言 `UnregisterFrameSinkHierarchy`；補上 `unregistered_hierarchy` 斷言後抓到。
- **第 2 段全體回歸期間排查的不穩定測試與修補**：
  - `shell::it::browser_view::the_page_before_shows_till_another_sites_renderer_draws_if_the_user_acted_on_it`：在首次全 workspace 並行測試時於第 2025 行斷言 `fallback_surface_id() == None` 失敗。追查出 `crates/shell/tests/it/browser_view.rs` 的 `Window::until_pixel` 原本存在測試骨架競態：`while self.pixel(x, y) != color` 的 `self.pixel` 會先呼叫 `self.draw()` 消化 `self.viz` 裡剛到的新幀並觸發 `client.on_first_frame()`（將 `ContentsEvent::FirstFrame` 排進 `self.host`），隨即讀到目標顏色跳出迴圈，漏掉把 `self.host` 裡的 `FirstFrame` 交付給 `self.view`。在迴圈結束後補上 `self.host.try_recv()` 清空即根治。
  - `shell::it::automation_pipe::hung_renderers_take_the_limit_once` 與 `a_single_processs_hung_renderers_have_their_script_stopped`：首次全 workspace 高並行負載（792 個 `shell::it` 測試同時啟動多個 renderer 與忙等腳本）下超過 4 秒牆鐘斷言（分別為 6.14 秒與 6.35 秒）；獨立執行 3 項 `hung_renderers` 測試合計 2.52 秒通過，且後續重跑整套 `cargo test --workspace` 全數通過，確認與本段改動無關。
- **第 2 段靜態與全體回歸驗證（2026-12-01，rebased 至含 RFC 0143 的 `origin/main` `2213fe0c`，Windows 11 x86-64，AMD Radeon RX 7900 XTX）**：
  - `cargo test --workspace`：60 個測試執行檔、**5450 passed、0 failed、2 ignored**。
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告）。
  - `python scripts/sanity.py` 全 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：全數通過。
  - 所有修改與新增檔案確認皆為 LF 行尾，無殘留 `target/mutate/` 原檔。

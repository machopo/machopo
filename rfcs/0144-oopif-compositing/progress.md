# RFC 0144 的進度：OOPIF 正式畫面嵌合與測試多 sink 底座

- 開始日期：2026-11-30
- 狀態：進行中（Windows 11 x86-64）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 安全邊界與單一 `Layer::Surface` 合成底座（`protocol::viz`、`viz`、`paint`、`compositor`、`shell::browser_view`、`browser` 主頁 `EmbedToken`） | 完成 | 2026-11-30 |
| 2. Browser / Renderer 跨行程視覺接線（`dom_api`、`dom_js`、`renderer`、`browser` IO thread `SinkAuth` 與子 `VisualProperties`） | 待開始 | — |
| 3. 多 Sink 截圖同步、像素矩陣驗收與文件（待 RFC 0143 合併後拍板決策 6） | 待開始 | — |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| `protocol::viz` | 128-bit `EmbedToken([u8; 16])` 進 `LocalSurfaceId`（移除直接 `Ord`，同 token 才以 `is_older_than` 比較、跨 token 視為換代）、`CompositorFrame::embedded_surfaces()`、`VizMsg::{Register,Unregister}FrameSinkHierarchy` | `cargo test -p protocol` |
| `viz` | `SurfaceManager` 維護 `FrameSinkHierarchy` 與 `remove` 清除雙向邊；`SurfaceAggregator` 對所有 embedder（含 root）零例外核對 hierarchy 與 `embed_token`、`PassKey::Surface` 區分嵌入尺寸、跳過全透明背景 quad；`Display::{register,unregister}_frame_sink_hierarchy` 觸發 `needs_draw` | `cargo test -p viz` |
| `paint` | `RemoteFramePaint::{Live, Crashed}` 與 `BackgroundImages::remote_frame`（`paint` 零依賴 `protocol`）；`DisplayItemKind::{RemoteFrame, SadFrame}` 獨立 `PaintChunk`、沿用 `replaced` `InnerClip`、納入 `handed_effects`、`layer_effects` 對 `RemoteFrame` 設 `layer_can_bear = false`（非軸對齊裁切合成 `AxisAlignment`）；崩潰繪製灰底＋≥ 56×56 CSS px 居中哭臉 | `cargo test -p paint` |
| `compositor` | 收斂為單一 `Layer::Surface(SurfaceLayer)` / `LayerImpl::Surface` 進入 `PropertyTrees`（刪除 `surface_layers`、`set_surface_layers`、`LayerProperties::over_surfaces`、`PassQuads::over`）；`draw_layer` 不以 `in_layer` 裁切 `quad.rect`；`damage_of_commit` 追蹤 surface 變更；`LayerTreeHost` / `LayerTreeImpl` `viewport_intersection` 搭配 256 CSS px 預畫 margin 裁切 tile | `cargo test -p compositor` |
| `shell::browser_view` 與 `browser` | `BrowserView` 遷入 `Layer::Surface`（搭配圓角 `ClipNode`）排入一般 chrome 與浮動側邊欄／popup 之間，以 `sync_surface_hierarchy` 維護主與 fallback `FrameSinkHierarchy`；`WebContents` 為主 frame 分配 128-bit `EmbedToken`、`fallback_sink` 升級為 `Option<SurfaceId>` 保存舊 token | `cargo test -p shell --test it browser_view`、`python scripts/test.py scenarios card-corners sidebar sidebar-collapse tab-strip tabs sad-tab iframes demo-turned rounded` |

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

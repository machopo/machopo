# RFC 0134 的細節：OOPIF 畫面嵌合原型

這份是 `README.md` 的補充，放現況程式碼盤點、Chromium OOPIF 畫面管線對照、以及原型完成後的實測紀錄與 O1–O5 修正規模。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## machopo 現況盤點（2026-11-29，`main` `173018fb`）

在動手寫原型之前，逐一檢查了 `viz`、`protocol`、`compositor`、`paint`、`renderer`、`browser`、`shell` 七個 crate 與 OOPIF 畫面合成相關的現況：

### 1. 已經具備、可直接沿用的地基

| 模組 | 檔案 | 現況 | 對 OOPIF 的意義 |
| --- | --- | --- | --- |
| Surface 遞迴聚合 | `crates/viz/src/surface_aggregator.rs` | `SurfaceAggregator::copy_frame` 已遞迴處理 `Material::Surface`，有循環偵測（`path`）、`offset` 累加、`clip` 交集、`fallback` 與 `default_background_color`，並把各層嵌入的 sink 全收進 `AggregatedFrame::embedded` | `Browser → Parent → Child` 兩層嵌套（三張 surface）在 `SurfaceAggregator` 層幾乎直接可跑；子 surface 送新 frame 時 `Display::submit_compositor_frame` 會因 `self.embedded.contains(&sink)` 自動觸發重繪 |
| Resource / SharedImage 隔離 | `crates/viz/src/surface_aggregator.rs`、`crates/viz/src/display.rs` | 聚合端 resource id 以 `(FrameSinkId, ResourceId)` 映射；GPU shared image 以 `(FrameSinkId, Mailbox)` 隔離並按每個 client 與全域套用記憶體上限 | 兩個 renderer 各自從 1 開始編號的 `ResourceId` 與 `Mailbox` 不會互撞，子 renderer 也有獨立的 GPU 記憶體配額 |
| 獨立 `BeginFrame` 排程 | `crates/viz/src/begin_frame_source.rs` | `BeginFrameSource` 按 `FrameSinkId` 各自追蹤 `needs` 與 `pending` | 子 renderer 卡住或還沒回幀時，不會阻擋父 renderer 收到下一個 `BeginFrame` |
| Foreign Layer 切層範本 | `crates/paint/src/lib.rs`、`crates/paint/src/layerize.rs`、`crates/renderer/src/compositing.rs` | `<canvas>` 透過 `DisplayItemKind::Canvas` 單獨成 chunk，`layerize` 在它前後切層，`PaintArtifactCompositor` 轉為 `Layer::Texture` 並接上 `PropertyTrees` | OOPIF 的 `Layer::Surface` 可以幾乎照抄這條 foreign layer 管線進 `LayerTreeHost` |
| 跨站網站判斷與啟動第二個 renderer | `crates/browser/src/site_info.rs`、`crates/browser/src/render_process_host.rs` | `SiteInfo::of_document` 與 `site_info::admits` 已存在；`RenderProcessHost::launch` 支援多 process（含 OS sandbox）與 `InProcess` 兩種模式 | 判斷子 frame 是否跨站、幫它起第二個 `RenderProcessHost` 並註冊新的 `FrameSinkId` 都已有現成元件 |

### 2. 明確卡住 OOPIF 的 6 個缺口

| 編號 | 位置 | 現況 | OOPIF 碰到的問題 | Chromium 對應做法 |
| --- | --- | --- | --- | --- |
| G1 | `crates/browser/src/render_process_host.rs`、`crates/protocol/src/viz.rs` | `ChannelHost::message` 呼叫 `msg.check(false)`，一律拒絕 renderer 的 `Material::Surface`；`LocalSurfaceId` 只有 `(parent_seq, child_seq)` 沒有 `embed_token` | 父 renderer 只要送出 `SurfaceDrawQuad` 就會被當壞訊息殺掉；若直接改成 `check(true)`，被攻破的 renderer 可以猜測循序的 `FrameSinkId` 偷嵌其他分頁的畫面 | `FrameSinkManagerImpl::RegisterFrameSinkHierarchy(parent, child)` 驗證合法父子關係，加上 `LocalSurfaceId` 的 128-bit `UnguessableToken` (`embed_token`) |
| G2 | `crates/compositor/src/layer.rs`、`crates/compositor/src/layer_tree_host_impl.rs` | `SurfaceLayer` 不在 `enum Layer` 裡，而是獨立的 `surface_layers: Vec<SurfaceLayer>`，座標固定在 viewport 空間、不經 `PropertyTrees`、永遠畫在所有普通層之上（只服務 `BrowserView`） | OOPIF 無法隨文件或 `overflow: auto` 容器捲動、無法夾在正確的 z-index／paint order 中、無法吃祖先的 `overflow: hidden` 裁切 | `cc::SurfaceLayer` 就是 `LayerList` 裡的一般 foreign layer，與 `PictureLayer` 共用 `TransformTree`、`ClipTree`、`EffectTree` |
| G3 | `crates/compositor/src/property_trees.rs`、`crates/protocol/src/viz.rs`、`crates/viz/src/wgpu_renderer.rs` | `compositor::TransformNode` 僅存平移 `offset: PointF`；`DrawQuad`／`SharedQuadState` 沒有 `quad_to_target_transform`；`WgpuRenderer` 只畫軸對齊矩形與軸對齊 hardware scissor | `<canvas>` 遇非平移 transform 可退回畫進父層 `PictureLayer`（`can_be_layer == false`），但 OOPIF 沒有子頁面像素、**不能退回**；任何 `scale`/`rotate`/`skew` 的 `<iframe>` 在現有管線都畫不出來 | `SharedQuadState::quad_to_target_transform` 支援任意 4×4 矩陣，`SurfaceAggregator` 合成父子矩陣，`SkiaRenderer` 依矩陣繪製並處理非軸對齊裁切 |
| G4 | `crates/compositor/src/property_trees.rs`、`crates/viz/src/surface_aggregator.rs`、`crates/viz/src/wgpu_renderer.rs` | `compositor` 無 `EffectTree`；`AggregatedFrame` 固定只有 1 個 `CompositorRenderPass`，`WgpuRenderer::record` 只畫 `render_pass_list.last()`；`SurfaceAggregator` 的 `opacity` 是逐 quad 相乘，且 `rounded_clip` 子層會直接覆蓋父層（`state.rounded_clip.or(rounded)`） | 在 `<iframe>` 或祖先上設 `opacity < 1`（重疊 quad 混合錯誤）、`filter`、`mix-blend-mode`、`clip-path` 或父子雙層 `border-radius` 時，皆需離屏 render pass 才畫得對 | `EffectTree` 觸發 `CompositorRenderPass` 離屏渲染至中間紋理，再由父 pass 以 group opacity／filter／blend／mask 合成 |
| G5 | `crates/viz/src/surface_aggregator.rs` | `SurfaceManager` 只用 `FrameSinkId` 當 key 存單一最新 frame，聚合時完全忽略 `SurfaceDrawQuad` 裡的 `surface_id.local_surface_id` | resize 時父頁面與子頁面尺寸不同步會直接顯示舊尺寸畫面或露出底色，無 deadline 等待也無 `SurfaceRange`（oldest fallback ～ newest primary）與 gutter／stretch 策略 | `SurfaceManager` 以完整 `SurfaceId` 索引並保留活躍版本；`SurfaceAggregator` 支援 `SurfaceRange`；`SurfaceDependencyTracker` 最多等 4 個 `BeginFrame` 後退回 fallback |
| G6 | `crates/renderer/src/compositing.rs`、`crates/renderer/src/frame_view.rs`、`crates/browser/src/web_contents.rs` | 根層 `PictureLayer` 寫死 `contents_opaque: true` 配 `Color::WHITE`；沒有把父頁面的 `viewport_intersection` 傳給子 renderer；headless 截圖／`VisualStateReady` 只等單一 renderer | 透明背景的跨站 `<iframe>` 會被塗成實心白底；超高或畫面外的跨站 `<iframe>` 會無節制 raster tile；headless 截圖／reftest 容易在子 renderer 還沒送出第一幀前就拍下空白格 | 子 frame local root 依文件背景決定是否透明；`RemoteFrameView::UpdateViewportIntersection` 傳可視區域給子 compositor 裁切 interest rect 並做離屏節流；測試框架等所有 local root 合成完成 |

### 3. 對 `paint` 的 `child_frame` 與 `FrameTree` 影響觀察

- 在 `crates/paint/src/lib.rs` 中，同 process 子 frame 透過 `ChildFrames` 在 `walk_child_frame` 與 `Painter` 直接展開子文件的 fragment tree 畫進父文件。轉成遠端 iframe 後，該 `<iframe>` 盒子本身（border、padding、background、box-shadow）仍由父 renderer 繪製，只有其 **content box** 改由 `DisplayItemKind::RemoteFrame` 佔位並輸出成 `Layer::Surface`。
- `crates/browser/src/frame_tree.rs` 目前只有「每個分頁單一 `RenderProcessHost`」的模型；原型期先在 `WebContents` 旁邊掛一張極簡的子 frame 遠端狀態表（`HashMap<FrameToken, RemoteSubframe>`），不先重構整個 `FrameTree` / `RenderFrameHost`（留給 O1）。
- **與 RFC 0131 的關係（正式 O1/O2 的前置依賴）**：本原型只驗證「1 個父頁面（A 網站）＋ 1 個跨站 iframe（B 網站）」，兩個 renderer process 各只有 1 個 `FrameWidget` 與 1 個 `FrameSinkId`，因此不須等待 RFC 0131 就能在不合併的前提下驗證 `paint` / `compositor` / `viz` 的核心難點。但正式的 **O1／O2 實務上依賴 RFC 0131 的第 1–2 段**（`RenderProcessHosts` 表、`BrowsingInstance`／`SiteInstance`、以及單一 renderer 容納多個 local root / `FrameWidget` / `FrameSinkId`），否則無法處理同站多跨站 iframe 或 A-B-A 嵌套（同一個 `SiteInstance` 的多個 frame 必須共用同一個 renderer process 但各自有獨立的 `LayerTreeHost` 與 `FrameSinkId`）。本原型不會涵蓋單一 renderer 多 widget 的共線與資源共享問題，此點在修正 O1–O5 規模時會一併納入。

## 實驗紀錄與量測結果（2026-11-29，Windows 11，真實多 process + AppContainer sandbox）

所有實驗皆於 `0134` 分支的 `crates/shell/tests/it/oopif_prototype.rs` 與 `crates/browser/src/render_process_host.rs` 自動化執行，父子頁面分別為 `http://a.test` 與 `http://b.test`（透過 `HostMappingRules` 對應本機兩個 `TestServer`），皆啟動真實的 `machopo --type=renderer` 子行程並進入 Windows AppContainer sandbox。

### 實驗矩陣結果表

| 編號 | 測試項目 | 結果（通過／部分／失敗） | 實際現象與觀察 | 對 O1–O5 的影響 |
| --- | --- | --- | --- | --- |
| 1 | 基本跨站嵌合（headless 與視窗兩層嵌套） | **通過** | 父子確認為不同 OS PID；`border`、`padding`、content box 偏移與子頁內容色塊像素完全精準；同站對照組維持單一 process；`BrowserWindow`（`windowless::start`）兩層嵌套 `Browser UI → Parent → Child` 三張 surface 直接由既有 `SurfaceAggregator` 正確合成 | 確認 Viz 遞迴聚合地基健全；`RenderProcessHost::register_loader` 需改依 `frame_site`（而非 `top_frame_site`）授權子 process loader（O1）；父頁分流需釋放本地 `begin_id`（O1/O4） |
| 2 | 捲動（主文件、`overflow: auto`、`sticky`、`fixed`）與單層裁切 | **通過** | `window.scrollTo`、`overflow: auto` 容器捲動與裁切、單層 `border-radius: 30px` 圓角裁切、以及同頁同時兩個 `position: fixed` / `position: sticky` 跨站 iframe（雙子行程）全部像素正確 | `compositor::Layer::Surface` 掛進 `PropertyTrees` 的路線完全成立，捲動不需父 main thread 重繪（O2a） |
| 3 | Paint Order / `z-index` 交錯覆蓋 | **通過** | 父頁 `position: fixed; z-index: 10` 的實色藍塊與半透明黃塊 `rgba(255,255,0,0.5)` 皆正確疊畫與混合在跨站 iframe 上方，未覆蓋區維持子頁綠色 | `paint` 的 `DisplayItemKind::RemoteFrame` chunk 切層與 `Layer::Surface` 依 paint order 排層完全解決舊 `surface_layers` 永遠蓋在最上層的問題（O2a） |
| 4 | 子頁面透明背景透出父背景 | **通過** | 子頁未設背景色時，空背景區域完整透出父頁橘色 `rgb(255,128,0)`，子頁內半透明 `rgba(0,0,255,0.5)` 正確與父頁橘色混合為 `[128,64,128,255]` | `SetSubframeMode(true)` 讓根 `PictureLayer` 改為 `contents_opaque: false` 與 `Color::TRANSPARENT` 即可解 G6 透明背景問題（O2a） |
| 5 | 動態 Resize 同步與延遲 | **部分**（會收斂，但必有短暫 gutter 錯位） | 5 次 `BrowserWindow::resize` 端到端收斂延遲為 `[52.78, 52.84, 52.58, 53.37, 53.19]` ms（中位數 **52.84 ms**，約 3 個 60Hz VSync：父排版回報 → Browser 轉送子重繪 → Viz 聚合）；放大視窗後 **4.91 ms** 即觀測到中間脫節幀：舊子畫面停在左上 `[0,128,0,255]`，新展開的 L 型區域透出透明 gutter（父頁紅色 `[255,0,0,255]`），約 53 ms 後收斂 | 無 `SurfaceDependencyTracker` deadline 時每次放大都會閃 1–2 幀 gutter；消除此現象需 `SurfaceManager` 保留多版本 + `SurfaceRange` + 4 幀 deadline + 父端 `ParentLocalSurfaceIdAllocator`（可獨立拆為 O2c，不阻塞 O3/O4） |
| 6 | CSS 效果邊界（`scale`、`rotate`、`opacity`、`filter`、`clip-path`、雙層 `border-radius`） | **預期失敗（無崩潰，精準暴露 G3/G4）** | `transform: scale(1.5)`、`rotate(15deg)`、`opacity: 0.5`、`filter: blur(4px)`、`clip-path: circle`、雙層父 `border-radius` 全部觸發 `paint::layerize` 的 `!can_be_layer` 警告並安全丟棄 surface（畫面露出父紅底、無 panic）；**父 `border-radius: 35px` + 子內部捲動容器 `border-radius: 4px`** 實測在父圓角外 `(36, 36)` **漏出子頁綠色 `[0,128,0,255]`**（驗證 `SurfaceAggregator` 的 `state.rounded_clip.or(rounded)` 直接覆蓋父圓角） | **O2 真正的大頭**：OOPIF 無法退回父 CPU raster，必須補齊 `quad_to_target_transform`（G3）與 Viz 多 `CompositorRenderPass` 離屏渲染（G4），單獨拆為 **O2b（L）** |
| 7 | 子 Process 崩潰與未授權嵌入攔截 | **通過** | 殺掉子 renderer 行程（`kill_remote_subframe`）後，父分頁維持存活（PID 不變、`!is_crashed()`）、父頁內容正常，Viz 於 **34.42 ms**（~2 VSync）內將死掉的 iframe 格重繪為 `SAD_FRAME_COLOR` (`[224,224,224,255]`)；`ChannelHost` 與 `check_parent_frame_sink_msg` 均在 IO thread 擋下未授權的 primary 與 fallback `FrameSinkId`（回傳 `InvalidFrameSinkMsg::EmbedsSurface`、Viz 完全收不到該 frame） | 證明行程隔離與 IO thread 授權邊界可行；正式 O2a 補上 128-bit `embed_token` 與正式 `FrameSinkHierarchy`（防跨導覽/重用猜測）即可滿足安全目標 |
| 8 | 第二個 Process 啟動時間、RSS、聚合耗時與截圖同步 | **通過（量化完成）** | 5 次冷啟動第 2 個 sandboxed renderer 耗時 `[2.88, 5.10, 6.19, 4.75, 6.04]` ms（中位數 **5.10 ms**，含 V8 初始化到首幀約 25–30 ms）；OS 記憶體（Windows 11，極簡頁）：父頁中位數 **24.56 MiB WS / 26.45 MiB Private**，子 OOPIF 中位數 **23.40 MiB WS / 25.98 MiB Private**；`SurfaceAggregator::aggregate` CPU（10,000 次平均）：1 層（19 quad）**7.38 µs**、2 層 1 子頁（28 quad）**7.82 µs（僅 +0.44 µs）**、2 層 4 子頁（55 quad）**15.42 µs（< 0.1% 幀預算）**；headless 截圖實測撞到 3 類多 renderer 同步問題（詳見下節） | Viz 聚合完全不是瓶頸；但每個額外 process 吃 ~23–26 MiB，證明 O1 **必須依賴 RFC 0131 的 `SiteInstance` 同站共用 process**；headless/automation 同步暴露 O5 工作量偏大（上修為 **L**） |

### 實測數據明細

1. **第 2 個 Renderer Process 成本（Windows 11，`test` profile = opt-level 2 + debuginfo，AppContainer sandbox）**：
   - `RenderProcessHost` spawn 耗時（5 次）：`[2.88, 5.10, 6.19, 4.75, 6.04] ms`，中位數 **5.10 ms**。
   - 記憶體對照（5 次，極簡色塊頁）：
     - 父 renderer：Working Set `24.49–24.62 MiB`（中位數 **24.56 MiB**），Private Bytes `26.39–26.67 MiB`（中位數 **26.45 MiB**）。
     - 子 OOPIF renderer：Working Set `23.35–23.59 MiB`（中位數 **23.40 MiB**），Private Bytes `25.87–26.46 MiB`（中位數 **25.98 MiB**）。
   - 意涵：每個額外 renderer process 的固定底噪約 **23–26 MiB**（主要是 V8 isolate、ICU 與 renderer 基礎執行環境）。因此正式版絕對不能做「每個 iframe 一個 process」，必須接上 RFC 0131 的 `SiteInstance` 與單一 renderer 多 `FrameWidget`／多 `FrameSinkId` 共用機制。
2. **`SurfaceAggregator::aggregate` CPU 成本（10,000 次迭代，每張主頁 16 tiles、每個子頁 8 tiles）**：
   - 1 層（`Browser → Parent`，19 quads/frame）：**7,383.9 ns（7.38 µs/frame）**
   - 2 層（`Browser → Parent → 1 Child`，28 quads/frame）：**7,818.0 ns（7.82 µs/frame，+0.44 µs）**
   - 2 層 × 4 子頁（`Browser → Parent → 4 Children`，55 quads/frame）：**15,419.6 ns（15.42 µs/frame，約 280 ns/quad）**
   - 意涵：多層 surface 聚合開銷相對於 16.67 ms（60Hz）預算微乎其微（< 0.1%）。
3. **動態 Resize 延遲與脫節（60Hz `BrowserWindow`，5 次連續縮放）**：
   - 端到端收斂延遲（`browser.resize` 到 Viz 輸出新尺寸子頁右下標記）：`[52.78, 52.84, 52.58, 53.37, 53.19] ms`（中位數 **52.84 ms** ≈ 3 VSync）。
   - 脫節觀測：放大視窗後 **4.91 ms** 即拍到父已更新 `SurfaceDrawQuad` 尺寸、但子仍是舊尺寸的過渡幀（舊區維持子頁綠，新展開區露出透明 gutter／父頁紅）。
   - 子 process crash 隔離重繪延遲：殺掉子行程後 **34.42 ms**（≈ 2 VSync）即重繪為 `SAD_FRAME_COLOR`。
4. **Headless／截圖多 Renderer 同步踩到的 3 個真實問題（供 O5 參考）**：
   - `crates/shell/src/headless.rs` 收到任何 `RegisterFrameSinkId` 原本都呼叫 `display.set_root_frame_sink(sink)`，子 sink 註冊時直接蓋掉父 root sink（須改為非 root sink 呼叫 `display.add_frame_sink(sink)`）。
   - `drawn_token` 原本記錄任何 sink 的 `frame.metadata.frame_token`，子 sink 的低編號 token 會把父 sink 的 `drawn_token` 往回蓋，導致 `drawn >= loaded` 永遠卡住。
   - 父頁 `DidFinishLoad` 與子頁初始 `0×0` 首幀可能早於「父送 `UpdateRemoteFrameGeometry` → Browser 推新 `LocalSurfaceId` 給子與父 → 子重繪實際尺寸 → 父更新 `SurfaceDrawQuad`」這整個往返完成；headless 截圖必須同時等待每個非空子 sink 送出 `>= expected_lsid` 的 frame，並向父送一次 `RequestIdleFrame` 才能穩定拍到同步畫面。

### O2 必補架構清單與拆段建議（由原型實測反推）

原型證明 **O2 不應作為單一 XL 巨石實作**，而應拆為三個邊界清晰的子段（前段先解鎖 O3）：

1. **O2a（規模 M，優先實作，完成即可解鎖 O3 與 O4）**：
   - 沿用本原型驗證過的 `DisplayItemKind::RemoteFrame` → `Layer::Surface`（入 `PropertyTrees`）→ `SetSubframeMode` 透明根層管線。
   - 補齊安全與多實例基礎：128-bit `embed_token` 進 `LocalSurfaceId`、Browser `FrameSinkHierarchy` 授權表、單一 renderer 承載多個 local root widget／`FrameSinkId`（接 RFC 0131）。
   - 補齊 `viewport_intersection` 跨 process 同步（限制超大／畫面外 OOPIF 的 tile 預算與離屏節流）與正式 sad frame UI。
   - 統一跨 process navigation 與子 frame 的 paint holding fallback 策略（RFC 0122 路線圖留下的待定項）。
2. **O2b（規模 L，O2 真正的核心難點，可與 O3/O4 平行或接續）**：
   - **G3（任意矩陣變換）**：`compositor::TransformNode` 升級支援 2D/4×4 矩陣、`SharedQuadState::quad_to_target_transform`、`SurfaceAggregator` 合成父子矩陣、`WgpuRenderer` 依矩陣繪製非軸對齊 quad 與裁切（同時供 O3 hit test 共享變換）。
   - **G4（Viz 多 `CompositorRenderPass` 離屏渲染）**：`compositor` 引入 `EffectTree`、`protocol::viz` 支援 `RenderPassDrawQuad`、`SurfaceAggregator` 依需要產出多 pass、`WgpuRenderer` 支援離屏中間紋理與 group `opacity`、`filter`、`mix-blend-mode`、`clip-path` 及多層 `border-radius` 交集。
   - 移除 `paint::layerize` 對 `RemoteFrame` 的 `can_be_layer` 退回／丟棄限制。
3. **O2c（規模 S–M，後置視覺打磨，不阻塞 O3/O4）**：
   - `SurfaceManager` 依完整 `SurfaceId`（含 `LocalSurfaceId`）保留活躍版本，支援 `SurfaceRange`（primary + fallback）。
   - `SurfaceDependencyTracker`（最多等 4 個 `BeginFrame` deadline）與 gutter／背景填充策略。
   - 評估將子 `LocalSurfaceId` 分配下放給父 renderer（`ParentLocalSurfaceIdAllocator`），把 resize 同步從 3 VSync（~53 ms）壓縮至 ~2 VSync。

### O1–O5 修正規模建議（對照 `../0122-site-isolation/roadmap.md`）

| 代號 | 原估規模 | 修正規模 | 調整理由與實測依據 | 關鍵依賴與拆法建議 |
| --- | --- | --- | --- | --- |
| **O1**（跨 process frame 樹） | L | **L–XL** | 原型已確認兩處真實耦合：(1) `ProcessLock` 須由 `top_frame_site` 改為依 `frame_site` 檢查並區分同站／跨站 loader；(2) 子 frame 導覽分流牽動父 renderer `begin_id` 釋放與 `RemoteFrame` 生命週期。且實驗 8 實測每個獨立 process 吃 **~23–26 MiB**，正式版必須做同站共用 process 而非 1 iframe 1 process | **強依賴 RFC 0131 第 1–2 段**（`RenderProcessHosts`、`SiteInstance`、單 renderer 多 widget）。建議拆兩段：O1a（Browser `FrameTree` + `SiteInstance` + `frame_site` ProcessLock）與 O1b（Renderer `RemoteFrame` / `RenderFrameProxy` + sad frame） |
| **O2**（子 frame 的畫面） | XL | **XL（拆成 O2a M + O2b L + O2c S–M）** | 核心畫面嵌合（O2a）與 Viz 聚合（+0.44 µs）遠比預期單純；但實驗 6 實測證實 7 類 CSS 效果全卡在缺 `quad_to_target_transform`（G3）與多 `CompositorRenderPass`（G4），且父子雙層圓角會直接漏出像素，使 O2b 單獨就是 L；實驗 5 實測 resize gutter（O2c）可獨立拆出 | 依賴 O1 與 RFC 0131 多 `FrameSinkId`。**先做 O2a（M）即可立刻解鎖 O3**，不必等 O2b（L）與 O2c（S–M）全部做完 |
| **O3**（input 和 hit test） | XL | **XL（維持）** | 原型未實作 input，維持 XL；但實驗 6 揭露 Viz/Browser 的 `HitTestRegion` 座標變換須與 O2b 的 `quad_to_target_transform` 共用矩陣模型 | O2a 完成即可啟動平移版 O3；O2b 補齊矩陣後再接入非平移 transform 的 hit test |
| **O4**（跨 process 的 script） | L | **L（維持）** | 原型實作 `NavigationDropped` 釋放父頁時，直接證實父頁 `window.onload` 與 `<iframe onload>` 必須改由 Browser 轉送子 process 的 `DidFinishLoad` 才能正確觸發；另需處理 `RemoteFrame` JS proxy、`postMessage` 與跨站 `window.open` `opener` | 依賴 O1，可與 O2／O3 平行推進 |
| **O5**（工具和其餘） | M–L | **L（上修）** | 實驗 8 在最小原型裡就於 `headless.rs` 與 `browser_view.rs` 踩到 3 類單一 renderer 假設（root sink 覆蓋、`drawn_token` 混收、`DidFinishLoad` 與幾何往返競態）；加上 DevTools 多 target auto-attach、WebDriver 跨 process `SwitchToFrame`、`scenarios` 與 WPT 預期調整，實際規模應為 L | 依賴 O1–O4，但建議在 O2a 階段就先修好 `headless`／`BrowserView` 多 sink 基礎，避免測試債累積 |

**M4 整體評估**：合計規模由初估 4–6 微調為 **5–6.5**（約 O1 `1.2` + O2 `0.5 + 1.0 + 0.4` + O3 `1.25` + O4 `1.0` + O5 `1.0`）。最大收穫是透過實測把原本最黑箱的 O2 拆成 **O2a（M，低風險、立刻解鎖 O3）**、**O2b（L，集中在 `compositor` + `viz` 矩陣與多 pass）** 與 **O2c（S–M，可後置的 resize 同步）**，消除 M4 啟動前的架構盲區。

## 參考資料

- `../0122-site-isolation/README.md`、`../0122-site-isolation/roadmap.md`、`../0122-site-isolation/details.md`
- `../0088-new-dom/README.md`（不合併回 `main` 的實驗原型 RFC 範例）
- Chromium：`third_party/blink/renderer/core/frame/remote_frame_view.cc`、`content/browser/renderer_host/cross_process_frame_connector.cc`、`components/viz/service/display/surface_aggregator.cc`、`components/viz/service/frame_sinks/frame_sink_manager_impl.cc`

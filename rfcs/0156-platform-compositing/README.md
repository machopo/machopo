# RFC 0156：Viz 平台視窗合成與系統真實 VSync

- 開始日期：2026-12-04
- 狀態：✅ 已完成：2026-12-05（四段：跨平台底座、Windows DirectComposition、macOS Core Animation、Linux Wayland；驗收結果見 `progress.md`）
- 進度和驗收：`progress.md`
- 細節：`details.md`

承接 [RFC 0155](../0155-smooth-resize/README.md) 的純管線底座，將 Viz 的呈現輸出與系統真實顯示器 VSync 原生接軌至 Windows（DirectComposition）、macOS（Core Animation）與 Linux（Wayland，X11 保留退路），並將阻塞式 GPU 呈現移出 `VizCompositorThread` 排程迴圈，徹底解決三平台連續 resize 時的畫面拉伸、邊緣黑閃、高刷新率（120Hz+）跟手度不足與 swapchain 重建反咬排程問題。

## 摘要

本份在維持純 Rust 自繪 Chrome UI（`crates/ui` + `crates/shell`）與嚴格 renderer OS sandbox 的前提下，依五項已確認的架構決定推進：

1. **獨立安全邊界 `viz_platform`（`1A`）**：新增職責單一的小 crate `viz_platform` 隔離全部平台呈現與 VSync 的 `unsafe` 程式碼（附專屬 `soundness.md` 並納入 `scripts/sanity.py` 白名單），只接受標準 `raw-window-handle` 原生 handle、**嚴格禁止依賴 `winit`**，讓 `viz`、`shell`、`browser` 維持 100% safe Rust，且未來替換 `winit` 時 `viz_platform` 可零改動沿用。
2. **統一 `PlatformPresenter` 抽象，先以原生層注入 `wgpu::Surface` 打通三平台、再按實測局部升級 BufferQueue（`2C`）**：上層 `WgpuRenderer` 只透過 `viz_platform::PlatformPresenter` 呈現；先以 `SurfaceTargetUnsafe` 注入自有原生層（macOS `CAMetalLayer`、Windows `IDCompositionVisual`、Linux Wayland surface/subsurface）快速消除拉伸與對齊真實 VSync，實測若某平台仍受 `ResizeBuffers` / `vkCreateSwapchainKHR` 拖累，再單獨把該平台的 presenter 升級為超額 swapchain `SetSourceSize` 或 `wgpu-hal` BufferQueue。實測之後三個平台都停在第一步：Windows 的 `SetSourceSize` 留在「之後的可能」，Linux 的 swapchain 重建夠快（決定 4.4），macOS 沒有這個問題。
3. **純主題底色層＋單一內容層，預留多層 OS 合成樹擴展（`3A`）**：由系統合成器直接鋪滿與 Light/Dark 主題一致的純色背景層消除放大瞬間黑邊／透底，Chrome UI 與網頁內容維持由 Viz 合成至單一內容層，不破壞側邊欄圓角卡片、`over_surfaces`（`<select>`、popup 氣泡、收合浮出側邊欄）與 `--window` 截圖讀回，介面設計預留日後疊加多層 `OverlayProcessor` 的擴展點。
4. **三平台真實 `VSyncSource`、`BeginFrameArgs` 攜帶 `interval`/`deadline` 與 `VizCompositorThread`／`CrGpuMain` 雙執行緒分離（`4A`）**：以系統真實 VSync（Windows `DCompositionWaitForCompositorClock`、macOS 14+ `CADisplayLink`、Linux Wayland `wl_surface.frame`，X11／headless 維持 `advance_interval` 軟體計時器）驅動 Viz 節拍與動態 commit deadline；導入精簡 `DisplayScheduler`（`pending_swaps` 防積壓）並將阻塞式 GPU 上傳／swapchain 重建／present 拆至獨立 `CrGpuMain` 執行緒，不讓驅動阻塞卡死 `BeginFrame` 派發與 `FrameTokenChanged` 解除背壓。
5. **分四段依序落地（`5A`）**：第 1 段先做跨平台底座與止血（`viz_platform` 骨架、雙執行緒分離、精簡 `DisplayScheduler`、修掉無條件 `RedrawRequested → ForceRedraw` 與 `Outdated` 丟幀），接著依序推進第 2 段 Windows、第 3 段 macOS、第 4 段 Linux Wayland（＋X11 退路），每段在對應的實機上獨立驗收。

## 動機

完成 [RFC 0155](../0155-smooth-resize/README.md) 後，前端渲染管線已不再每拍超車鎖死在 15 FPS，單幀可見區 raster 亦大幅下降，但 2026-12-04 於 Windows 11、macOS 與 Linux 實機測試仍暴露四類呈現與排程瓶頸（完整現況盤點與 Chrome／Ladybird 對照見 `details.md`）：

1. **三平台直接交給 `wgpu::Instance::create_surface(window)` 黑箱 swapchain，缺乏系統合成器控制**：
   - **macOS**：`wgpu` 建立的 `CAMetalLayer` 預設 `contentsGravity = kCAGravityResize`（拖曳時整個視窗畫面與文字被拉扁拉長再彈回），且無法設 `contentsScale` 與主題 `backgroundColor`。
   - **Windows**：預設 DX12 HWND swapchain（`DXGI_SCALING_STRETCH`）在等待同步期間由 DWM 拉伸舊幀；即使切到 `wgpu` 單層 `DxgiFromVisual`，仍缺純色底色 visual 與控制 `ResizeBuffers()` 15–26 ms 尖峰的能力。
   - **Linux Wayland**：每次縮放都觸發 `vkCreateSwapchainKHR`，`crates/viz/src/wgpu_renderer.rs` 遇到 `CurrentSurfaceTexture::Outdated` 時只 `reconfigure()` 便回傳 `CopyFailure::NotDrawn` **直接丟掉整幀**，而 `crates/shell/src/window.rs` 收到 `WindowEvent::RedrawRequested` 就無條件送 `DisplayMsg::ForceRedraw`，在 resize 同步尚未完成前逼迫 Viz 提早重配並畫出舊幀。
2. **沒有系統真實 VSync，高刷新率螢幕鎖死在 60 Hz 盲拍**：
   - `crates/viz/src/thread.rs` 寫死 `BEGIN_FRAME_INTERVAL = 16_667 µs` 軟體計時器，與 macOS 120 Hz ProMotion、Windows 144/240 Hz 多螢幕與 Linux Wayland compositor 刷新拍子完全錯位。
   - `protocol::viz::BeginFrameArgs` 沒有 `interval` 與 `deadline` 欄位，120 Hz 螢幕（整拍僅 8.33 ms）下寫死 8 ms 的 `ProxyImpl` commit deadline 會與高刷節奏衝突。
3. **`VizCompositorThread` 同時扛排程與阻塞式 GPU 驅動呼叫**：
   - 單一執行緒同時負責 `BeginFrame` 派發、`SurfaceManager` 激活回報（`on_frame_token`）、multi-process `CreateSharedImage` 上傳，以及會阻塞 10–26 ms 的 `surface.configure()` / `get_current_texture()` / `present()`；任何一次驅動停頓都會連帶卡住全瀏覽器 `BeginFrame` 與 resize 背壓解除。
4. **架構長期演進需求**：
   - 必須保留未來不更動 `viz` 與 `viz_platform` 即可將 `crates/shell/src/window.rs` 從 `winit` 換成自有平台視窗宿主（以在 Linux Wayland 掌握 `xdg_surface.ack_configure` latching）的彈性，並為日後多層 OS 合成樹與獨立 GPU process 預留自然邊界。

**目標**

1. 三個平台在連續拖曳視窗邊緣與側邊欄時，畫面維持 1:1 比例不拉伸、放大瞬間露出平順主題底色不閃黑，並對齊顯示器真實更新率（支援 60 / 120 / 144+ Hz）。
2. `VizCompositorThread` 的 `BeginFrame` 派發、surface activation 與 `FrameTokenChanged` 背壓解鎖不再被 `surface.configure()` / `get_current_texture()` / `present()` 阻塞；不再因 `Outdated` 白白丟幀或因盲目 `ForceRedraw` 搶畫陳舊幀。
3. 所有新增 `unsafe` 嚴格集中於獨立 crate `viz_platform`（零 `winit` 依賴、附 `soundness.md` 與 `sanity.py` 自動守門），不影響 `viz` / `shell` / `browser` 的 safe Rust 保證，且完整保留 `card-corners`、`over_surfaces`、`about:gpucrash` 重建、WARP／lavapipe CPU adapter 與 `--window` 截圖讀回。
4. 保持自動化（`Browser.setWindowBounds`、`test.py scenarios`、`scenarios --window`、headless reftest）與 Wayland `ASKED_SIZE_KEPT` 行為零退步、不 flaky。

**不在範圍內**

- **多層 OS 合成樹（Chrome 層 / 網頁層 / 覆蓋層分離）**：本份採 `3A`（純主題底色層＋單一內容層），僅於 `PlatformPresenter` 介面預留擴展點；`OverlayProcessor` 與多層圓角裁切／讀回留作後續獨立 RFC。
- **替換 `winit` 視窗宿主**：本份維持 `crates/shell/src/window.rs` 使用 `winit` 0.30（僅確保 `viz_platform` 不依賴 `winit`，以便日後無痛替換並在 Linux Wayland 拿回 `xdg_surface.ack_configure` 主控權）。
- **獨立 GPU process**：本份在 Browser process 內將 `VizCompositorThread` 與 `CrGpuMain` 拆為兩條執行緒，不將 GPU 拆為獨立 OS process。
- **多執行緒／非同步雙樹 `TileManager` 或 GPU raster（`vello_gpu`）**：屬於 [RFC 0095](../0095-vello-gpu/README.md) 與 [RFC 0096](../0096-raster-speed/README.md) 的範疇。
- **原生外框 UI（AppKit / Qt6 / Win32 widget）**：維持純 Rust 跨平台自繪 Chrome UI。

要解決的 `docs/limitations.md` 的限制：

- 「Compositor、layer 和 input」中「視窗模式的 `BeginFrame` 照固定的 16.7 ms，不跟 vsync；headless 一回答就送下一個」：改寫成跟三個平台的系統 VSync，只列出仍用計時器的情況（macOS 13 以下、X11、缺協定的 Wayland compositor）。
- 「Viz、GPU 和記憶體」中「Viz 呈現輸出尚未與各作業系統的原生視窗合成器與真實顯示器 VSync 接軌……」：改寫成接上之後還沒做到的幾項（每次改變大小仍重建 swapchain、X11 與缺協定的 compositor 的退路、Wayland 的 `ack_configure` 不在自己手上、只驗過的環境）。

## 設計概要

對使用者而言：

- **macOS（含 120 Hz ProMotion）**：拖拉視窗邊緣時文字與工具列不再被拉扁彈回，放大空隙顯示平順主題底色，捲動、動畫與拖曳幀率對齊真實顯示器更新率（120 Hz）。
- **Windows 11（含高刷新率／多螢幕）**：拖拉視窗邊緣與折返點無 DWM 拉伸、無黑邊閃爍，對齊系統 Compositor Clock 真實更新率，且 `ResizeBuffers` 不再反咬卡死排程器。
- **Linux（Wayland，X11 保留退路）**：Wayland 上拖拉視窗邊緣時畫面不再被拉成新的大小，放大的空隙先補主題底色，節拍對齊 compositor 的 `wl_surface.frame`；不再因 `Outdated` 丟幀或盲目 `ForceRedraw` 抽搐。X11 維持原本的呈現和 60 Hz 計時器。

對維護 `viz_platform`、`viz`、`compositor`、`shell` 的開發者而言：

- 所有原生視窗合成與 VSync 程式碼集中在獨立 crate `viz_platform`（實作 `VSyncSource` 與 `PlatformPresenter`，只收 `raw-window-handle` 原生 handle，不碰 `winit`），每處 `unsafe` 皆有 `// SAFETY:` 並記錄於其 `soundness.md`。
- `crates/viz` 拆出輕量的 `VizCompositorThread`（負責 `SurfaceManager`、`SurfaceAggregator`、`HitTestAggregator`、`BeginFrameSource` 與精簡 `DisplayScheduler`）與 `CrGpuMain` 執行緒（負責 `WgpuRenderer`、`CreateSharedImage` 上傳、`PlatformPresenter` reconfigure/present、`CopyOutputRequest` 與 device lost 重建）。
- `protocol::viz::BeginFrameArgs` 攜帶 `interval` 與 `deadline`，`ProxyImpl` 依 `interval` 動態計算 commit deadline，不再寫死假設 60 Hz。

## 詳細設計

完整三平台技術細節、Chrome／Ladybird 比較表、執行緒狀態機與選項分析見 `details.md`，以下為核心架構與四段設計概要。

### 1. Crate 邊界與 `unsafe` 隔離（決定 1：`1A`）

- 新增 workspace member `viz_platform`（對應 Chromium 的 `//ui/gfx`、`//ui/gl`、`//components/viz/service/display_embedder` 平台層）：
  - 依賴：`base`、`gfx`、`raw-window-handle`、`wgpu`（必要時加上特定平台 `wgpu-hal`）、`tracing`，`crossbeam-channel`，以及各平台條件依賴（Windows：`windows`；macOS：`objc2`、`objc2-app-kit`、`objc2-core-foundation`、`objc2-core-graphics`、`objc2-foundation`、`objc2-quartz-core`；Linux：`wayland-backend`、`wayland-client`、`wayland-protocols`、`rustix`）——全部已在 `Cargo.lock` 中，沒有新增外部 crate。
  - **嚴格禁止依賴 `winit`、`browser`、`renderer`、`dom`、`shell`**，於 `scripts/sanity.py` 的 `deps` 檢查強制守住。
  - `scripts/sanity.py` 的 `UNSAFE_ALLOWED` 新增 `viz_platform` crate root 與測試目錄；建立 `viz_platform` 專屬 `soundness.md`（比照 `crates/bindings/soundness.md` 與 `crates/ipc/soundness.md` 記錄平台 handle 生命週期、執行緒歸屬、Drop 順序與每處 `unsafe` 論證）。
  - `crates/viz`、`crates/shell`、`crates/browser` 維持 `unsafe_code = "deny"`。

### 2. 核心介面：`VSyncSource` 與 `PlatformPresenter`（決定 2：`2C`、決定 3：`3A`）

- **`VSyncSource`**（由 `VizCompositorThread` 驅動，對齊 Chromium `ExternalBeginFrameSource` / `VSyncProvider`）：
  - 以非同步回呼或 channel 喚醒 `VizCompositorThread` 並送出 `VSyncTick { timestamp: Instant, interval: Duration }`；閒置無 client 請求 `BeginFrame` 且無 pending surface 時可呼叫 `set_active(false)` 停掉硬體 VSync（零背景耗電，對齊 macOS `CVDisplayLinkStop` 與 Windows 休眠）。
  - 內建純 safe 的 `SoftwareVSyncSource`（沿用現有 `advance_interval` 60 Hz 固定步進），供 headless、測試、X11 與硬體 VSync 無法啟動時退路使用。
- **`BeginFrameArgs` 擴充**：
  - `crates/protocol/src/viz.rs` 的 `BeginFrameArgs` 新增 `interval_ms: f64`（預設 `16.667` 供 headless／測試），讓 `ProxyImpl` 以 `min(DEFAULT_BEGIN_IMPL_FRAME_DEADLINE, interval / 2)` 計算視窗模式 commit deadline，在 120 Hz（8.33 ms）或 144 Hz（6.94 ms）下自動壓低等待上限、避免吃掉整拍。
- **`PlatformPresenter`**（由 `CrGpuMain` 持有，對齊 Chromium `SkiaOutputDevice`）：
  - 責任分離為「視窗層級屬性」與「主內容呈現槽」（為未來 `3B` 多層樹預留擴展點）：
    - `resize(&mut self, size: Size, scale: f32)`：更新原生層邊界、`contentsScale` 與待重配狀態（僅標記，於實際繪製前合併套用）。
    - `set_background_color(&mut self, color: Color)`：同步 Light/Dark 主題底色至 OS 合成器底色層（`CALayer.backgroundColor` / DComp 純色 `IDCompositionVisual`），使放大瞬間未覆蓋區域為平順主題底色。
    - `acquire_target(&mut self, device: &wgpu::Device) -> Result<FrameTarget, PresentError>`：對 `CurrentSurfaceTexture::Outdated` 於當幀自動 `reconfigure()` 並重試一次，不再白白丟棄整張已準備好的幀；回傳可渲染的 `wgpu::Texture` 介面（隱藏底層是 `wgpu::SurfaceTexture` 或未來升級的 `wgpu-hal` BufferQueue texture）。
    - `present(&mut self, queue: &wgpu::Queue, target: FrameTarget)`：提交呈現並於需要時執行 OS 原子提交（例如 `IDCompositionDevice::Commit()`）。
    - `prepare_for_device_lost(&mut self, instance)` 與 `configure_for_device(...)`：GPU device 遺失後在同一個原生層上原地重建 surface 並重新設定，相容 `about:gpucrash` 與 WARP／lavapipe CPU adapter。
    - `flush_background(...)`：沒有新的一幀時也把換過的底色送給系統合成器（深淺色切換）。
  - 視窗建立時由 `crates/shell/src/window.rs` 在 UI 執行緒透過 `raw-window-handle` 交給 `viz_platform` 建立原生宿主物件（各平台對 UI thread 建層的要求於 `soundness.md` 明確規範）。

### 3. `VizCompositorThread` 與 `CrGpuMain` 雙執行緒分離與精簡 `DisplayScheduler`（決定 4：`4A`）

主要檔案：`crates/viz/src/thread.rs`、`crates/viz/src/display.rs`、`crates/viz/src/wgpu_renderer.rs`、`crates/viz/src/begin_frame_source.rs`。

- **雙執行緒職責切分**：
  - **`VizCompositorThread`**（純 CPU、永不被 GPU 驅動阻塞）：
    - 擁有 `SurfaceManager`、`SurfaceAggregator`、`HitTestAggregator`、`BeginFrameSource`、`DisplayScheduler` 與 `VSyncSource` 連線。
    - 收到 `SubmitCompositorFrame` 時立刻更新 `SurfaceManager`、通知 `on_first_frame` / `on_frame_token`（讓 Browser 立刻解除 resize 背壓並管線化下一幀）、更新 `HitTestRegion` 快照；收到 `CreateSharedImage` / `DestroySharedImage` 照原本驗證大小與配額後轉交 `CrGpuMain`（嚴格 FIFO 保序，確保 `CrGpuMain` 收到 `DrawFrame` 時該幀引用的所有 `SharedImage` 均已上傳）。
    - 精簡 `DisplayScheduler` 追蹤 `pending_swaps`（上限 1，由 `CrGpuMain` 每次 `present` 完成回傳 `SwapAck` 遞減）：若 `CrGpuMain` 正在呈現上一幀，新到達的幀只更新 `SurfaceManager` 並標記 `needs_draw = true`，待 `SwapAck` 回到時直接聚合並送出**最新一幀**（自動跳過中間過期幀、不積壓延遲）。此外，為避免慢速 GPU／WARP 單幀繪製耗時超過 VSync 週期時，持續動畫（如 `about:demo` 的 60 FPS `rAF`）在排程端不斷派發 `BeginFrame` 並往 `CrGpuMain` 堆積無上限的 `CreateSharedImage` 與 `FlushSharedImages` 指令（第 2 段 WARP 實窗 `resize` 與 `gpu-crash` 情境最初因此指數發散並逾時），`DisplayScheduler::should_issue_begin_frame(display_needs_draw, has_pending_surfaces)` 僅在 `can_draw() || !display_needs_draw || has_pending_surfaces` 時派發 `BeginFrame`（保留 1 幀 CPU/GPU 管線化與依賴激活活性，已有未畫幀排在在途 swap 後方時暫停派發直到 `SwapAck`），同時 `CrGpuMain` 在佇列非空時合併背靠背的 `FlushSharedImages`。
    - `CopyOutputRequest` 與 `LoseContext` / `Shutdown` 透傳至 `CrGpuMain` 並保持原有同步語意（`CopyOutputRequest` 必須等包含目標狀態的那一幀在 `CrGpuMain` 畫完並讀回後才回覆）。
  - **`CrGpuMain`**（專門執行 `WgpuRenderer` + `PlatformPresenter`）：
    - 擁有 `GpuContext`、`TexturePool`、`SharedImage` 實際 GPU texture 表與 `PlatformPresenter`。
    - 獨立處理 `CreateSharedImage` 上傳、`flush_shared_images`、`PlatformPresenter::resize` / `reconfigure` / `acquire_target` / `record` / `submit` / `present`、`Readback` 與 `about:gpucrash` 重建，完成每次呈現後送回 `SwapAck` 給 `VizCompositorThread`。
- **止血修正（第 1 段一併處理）**：
  - `crates/shell/src/window.rs`：收到 `WindowEvent::RedrawRequested` 時，不再於互動 resize 等待同步期間無條件送 `DisplayMsg::ForceRedraw`（僅於視窗初次呈現、從最小化／遮擋恢復、或確實需要補畫時要求重繪）。
  - `crates/viz/src/wgpu_renderer.rs`：修正 `CurrentSurfaceTexture::Outdated` 直接 `return Err(CopyFailure::NotDrawn)` 丟幀行為，改為原地 `reconfigure()` 並重試一次 `get_current_texture()`。

### 4. 三平台原生接軌設計（第 2–4 段）

- **第 2 段 — Windows（DirectComposition + Compositor Clock）**：
  - 視窗啟用 `WS_EX_NOREDIRECTIONBITMAP`（透過 `with_no_redirection_bitmap(true)` 避免 `winit` `hbrBackground = NULL` 冗餘黑色 GDI redirection surface；設 `WGPU_DX12_PRESENTATION_SYSTEM=hwnd` 時自動關閉以配合 RenderDoc 等 HWND 除錯工具）。
  - `viz_platform::windows` 以 `LoadLibraryW`／`GetProcAddress` 動態載入 `dcomp.dll`（不產生靜態匯入，保護 renderer AppContainer sandbox），建立並持有 `IDCompositionDevice` → `IDCompositionTarget`（綁 `HWND`）→ `root_visual` →（底層 1×1 DX12 `bg_visual` 配 `IDCompositionScaleTransform(32768, 32768)`＋`NearestNeighbor` 繪製主題底色，僅於啟動、Light/Dark 主題切換與 device lost 重建時重畫一次；上層 `content_visual` 透過 `SurfaceTargetUnsafe::CompositionVisual` 交給 `wgpu`，DX12 `CreateSwapChainForComposition` + `CompositeAlphaMode::Opaque` + 硬體 VSync 下 `PresentMode::Mailbox`／軟體 VSync 下 `AutoVsync`，並於 `CrGpuMain` 原地重建 device lost swapchain）。
  - `VSyncSource` 採用獨立 `VizVSyncWin` 執行緒呼叫 Windows 11 的 **`DCompositionWaitForCompositorClock`**（搭配手動重設 Win32 event 實現 0% 閒置休眠與即時關閉，並於喚醒首拍及每 60 拍查 `DwmGetCompositionTimingInfo` 取得精確刷新週期；不支援或失敗時依序退回 `IDXGIOutput::WaitForVBlank` 與軟體 60 Hz），自動追蹤高刷新率與多螢幕。`ResizeBuffers()` 仍在每次改變大小時呼叫：實機驗收後決定不在這一份追加超額 swapchain + `IDXGISwapChain2::SetSourceSize`（「之後的可能」）。
- **第 3 段 — macOS（Core Animation + `CADisplayLink`）**：
  - `viz_platform::macos` 維持 layer-backed `NSView`（`wantsLayer = YES`），於 `root_layer` 下建立並掛載自有 `CAMetalLayer` 子類（以 KVO 即時同步 `root_layer` 的 `bounds` 與真實螢幕 `contentsScale`，不受 `--scale` 覆寫影響），依 `contentsAreFlipped()` 設為視覺左上角 `contentsGravity`（消除 `WinitView::isFlipped == true` 下預設 `kCAGravityResize` 拉伸）、設定 `actions = NSNull` 字典與顯式 `CATransaction::setDisableActions(true)` 徹底關閉隱式動畫，並將主題底色同步至 `CAMetalLayer`、`root_layer` 與初始 `NSWindow`（每幀底色 GPU 開銷為 0）。
  - 透過 `SurfaceTargetUnsafe::CoreAnimationLayer` 交給 `wgpu`（`CompositeAlphaMode::Opaque`、`presentsWithTransaction = false`、預設 `PresentMode::Fifo`／`displaySyncEnabled = true`；實機驗收沒有出現雙重 VSync 卡拍，沒有改用 `Immediate`），並支援 Metal 原地 `about:gpucrash` 重建。
  - `VSyncSource` 採用 macOS 14+ **`CADisplayLink`**（由 `NSView::displayLinkWithTarget:selector:` 建立，依螢幕 `NSScreen::maximumFramesPerSecond` 配置 `preferredFrameRateRange` 協商 ProMotion／高刷更新率並自動追蹤跨螢幕移動），移交至獨立 `VizVSyncMac` 背景 `CFRunLoop`/`NSRunLoop` 執行緒（閒置 `setPaused(true)` 0% CPU、關窗 `invalidate()` + `CFRunLoopStop` 零死鎖）；每拍以 `targetTimestamp - timestamp`（退回 `duration`）更新 `BeginFrameArgs.interval_ms`，不支援（macOS 13 以下）或無顯示器環境自動退回 `SoftwareVSyncSource`。
- **第 4 段 — Linux（Wayland 原生呈現與 `wl_surface.frame` + X11 退路）**：
  - **都有或都沒有**：`viz_platform::linux::create_wayland_window` 在視窗是 Wayland 的、而且 compositor 有 `wl_compositor`、`wl_subcompositor`、`wp_viewporter`、`wp_single_pixel_buffer_manager_v1` 時，一起建立 presenter 和 `VSyncSource`（`wp_presentation` 可有可無）；X11（含 XWayland）或缺任何一個時回 `Err`、不在視窗上留下東西，`shell` 退回既有的 `SurfacePresenter`＋60 Hz `SoftwareVSyncSource`。兩者分開退的組合（子 surface 配計時器、主 surface 配 frame callback）不做：present mode 的選擇和 commit 的排序都假設兩者同在。
  - **另開 event queue**：從 `raw-window-handle` 拿到的 `wl_display*` 以 `wayland_backend` 的 guest backend 包起來（不擁有、不關閉），自己的物件都掛在自己的 `wl_event_queue` 上，`winit` 的 queue 和它的物件不碰；主 `wl_surface` 借成 proxy，只用來當子 surface 的父、attach 底色、commit。
  - **`WaylandSubsurfacePresenter`**（決定 4.1）：內容畫在主 surface 底下自己的 `wl_subsurface`（位置 0,0、desync、空的 input region），`wgpu` 的 Vulkan surface 建在它上面（`SurfaceTargetUnsafe::RawHandle`）。它有自己的 `wp_viewport`，每次 present 設成 source = buffer 與視窗大小的交集、destination = source ÷ compositor 的真實縮放（`viewport_extent`），也就是 buffer 的像素 1:1 貼在左上角：視窗先變大時內容不被拉伸，視窗先變小時內容不凸出視窗（子 surface 不被父 surface 裁切，要自己裁）。視窗現在多大由 `shell` 在 UI thread 一收到 `Resized`／`ScaleFactorChanged` 或設完大小就寫進 `WaylandWindowExtent`（presenter 每幀讀；縮放是 compositor 的，不是 `--scale`）。主 surface 只放一個 1×1 的主題底色 buffer（`wp_single_pixel_buffer_manager_v1`），由 `winit` 設在主 surface 上的 viewport 鋪滿視窗，補在內容還沒畫到的地方；換主題時換一個 buffer。
  - **commit 的順序**：每次 present 在 `CrGpuMain` 上、持有 commit 鎖：設子 surface 的 viewport →（輪到時）要 presentation feedback → `queue.present`（Mesa attach 新 buffer 並 commit 子 surface）→ commit 主 surface（套用 `winit` 累積的 window geometry 和 viewport，以及換過的底色）→ flush。主 surface 在第一次 present 之前不 attach 也不 commit：compositor 可能還沒送第一個 `xdg_surface.configure`，那時 attach 是 protocol error。commit 鎖擋的是 VSync 執行緒的空 commit 夾在「設 viewport」和「attach 新 buffer」之間：新的 source 會被套到舊 buffer 上，超出 buffer 就是 protocol error，整條連線（每個視窗）被關掉。
  - **`WaylandVSyncSource`**（決定 4.2）：獨立 `VizVSyncWayland` 執行緒在內容的子 surface 上要 `wl_surface.frame`，每個 callback 推一拍並立刻要下一個（沒有新畫面時就是不帶 buffer 的 commit）；`prepare_read`＋`poll`（Wayland socket 和一個 `eventfd`）＋`read`，`set_active` 和 `Drop` 寫 `eventfd` 喚醒它，閒置時不要 callback。狀態機是純的 `CallbackPacer`：要了 callback 100 ms 沒回來（視窗最小化、被完全遮住、還沒顯示，compositor 不送）改由計時器照最後的更新率送，callback 一回來就切回。更新率取 `wp_presentation` 回報的 refresh：VSync 執行緒啟動時和每 60 次要一次，presenter 也在第一次和每 60 次 present 時要一次（Mutter 會丟掉被同一拍的 present 蓋掉的那次 commit 的 feedback，實測連續畫的時候 VSync 執行緒自己要的都回 `discarded`）；沒有 `wp_presentation` 或還沒回報時量 callback 的間隔（`smooth_measured_interval`）。
  - **present mode**（決定 4.3）：`PresentMode::Mailbox`。節拍已經是 frame callback，`Fifo` 會讓 present 再等一次；而且沒有 `wp_fifo_v1` 的 compositor 上 Mesa 的 `Fifo` 是自己等 frame callback，視窗最小化時 present 會卡住 `CrGpuMain`。
  - **swapchain**：每次大小改變仍重建（`vkCreateSwapchainKHR`）。實測 300 個尺寸 ×5 組 p50 1.8 ms、p99 3.1–3.8 ms、最大 5.5 ms，從未回 `Outdated`，所以不做 DMA-BUF BufferQueue。
  - **做不到的**：視窗的 `xdg_surface.configure` 仍由 `winit` 立刻 `ack_configure`，新的大小和對應的畫面不在同一個 commit；放大時 compositor 先把視窗變大，內容晚一拍左右補上，中間是底色（和 Windows、macOS 一樣的觀感，不是拉伸）。

### 測試

- **單元與整合測試（改到的 crate 均跑 mutation test）**：
  - `viz`：
    - `DisplayScheduler` 與雙執行緒 `VizCompositorThread` / `CrGpuMain` 狀態機（`pending_swaps` 覆寫合併過期幀、FIFO `CreateSharedImage` → `SubmitCompositorFrame` 保序、`on_frame_token` 不被模擬阻塞的 renderer 卡住、`CopyOutputRequest` 等到對應幀、`LoseContext` 與 `Shutdown` 乾淨收尾）。
    - `BeginFrameArgs` 攜帶 `interval`、`VSyncSource` 閒置啟停（`set_active`）與 `SoftwareVSyncSource` 退路；`Outdated` 原地 reconfigure 重試一次不丟幀。
  - `compositor`：`ProxyImpl` 依 `BeginFrameArgs.interval` 動態夾緊 commit deadline（60 Hz 維持 8 ms、120 Hz 縮為 `interval / 2`）。
  - `viz_platform`：三平台各自可自動執行的純邏輯與 handle 防禦測試（例如底色換算、scale／尺寸夾緊、無效或退路環境降級至 `SoftwareVSyncSource`）；各平台 `unsafe` 邊界依 `soundness.md` 逐條人工審查並登記至 `docs/test-gaps.md`。
- **靜態與安全邊界檢查**：
  - `python scripts/sanity.py` 全 7 項（含新增的 `viz_platform` `unsafe` 白名單與禁止依賴 `winit` 檢查）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。
- **真視窗與跨平台實機驗收**：
  - 每段完成於對應實機執行 `python scripts/test.py scenarios`、`python scripts/test.py scenarios --window`（涵蓋 `gpu-crash`、`resize`、`resize-observer`、`oopif-resize`、`card-corners`、`sidebar*`、`demo-busy`、`wheel` 及 WARP／lavapipe CPU adapter）與 `MACHOPO_WINDOW_TESTS=1 cargo test -p shell --test it automation_pipe::`，目視檢查 `target/automation-results/` 截圖，並手動驗證連續拖拉視窗邊緣／側邊欄的無拉伸、底色與高刷新率流暢度（輔以 release `MACHOPO_TRACE`）。

### 分階段

依決定 5（`5A`）分四段做，每段開始前只確認該段的細項。四段都做完了（第 1、2 段 2026-12-04，第 3、4 段 2026-12-05），各段的驗收和做過的檢查見 `progress.md`：

1. **第 1 段（跨平台底座與止血）**：
   - 建立 `viz_platform` crate 骨架、`VSyncSource` / `PlatformPresenter` trait、`SoftwareVSyncSource`、專屬 `soundness.md` 與 `scripts/sanity.py` 規則；
   - 擴充 `BeginFrameArgs`（`interval`）與 `ProxyImpl` 動態 commit deadline；
   - 將 `VizCompositorThread` 與 `CrGpuMain` 拆為兩條執行緒並導入精簡 `DisplayScheduler`（`pending_swaps`）；
   - 修正 `crates/shell/src/window.rs` 無條件 `RedrawRequested → ForceRedraw` 與 `crates/viz/src/wgpu_renderer.rs` `Outdated` 丟幀；
   - 跑全套單元／整合／突變測試與真視窗情境確認零退步。
2. **第 2 段（Windows DirectComposition + Compositor Clock）**：
   - 實作 `viz_platform` Windows 後端（`IDCompositionDevice` / `Target` / 底色 visual + 內容 visual、`WS_EX_NOREDIRECTIONBITMAP`、`DCompositionWaitForCompositorClock` + `WaitForVBlank` 退路）；
   - Windows 11 實機以 RX 7900 XTX、WARP、`about:gpucrash` 與 release `MACHOPO_TRACE` 驗收；驗收後不追加 `IDXGISwapChain2::SetSourceSize` 超額 swapchain。
3. **第 3 段（macOS Core Animation + `DisplayLink`）**：
   - 實作 `viz_platform` macOS 後端（根 `CALayer` 主題底色 + 自有 `CAMetalLayer` 設 `kCAGravityTopLeft`／`contentsScale`、`CATransaction` 關隱式動畫、`CADisplayLink`）；
   - macOS（Apple Silicon）實機驗收無拉伸、`about:gpucrash` 與 `--window` 情境（驗收機是 60 Hz，120 Hz ProMotion 沒有硬體可驗）。
4. **第 4 段（Linux Wayland 原生呈現與 `wl_surface.frame` + X11 退路）**：
   - 先於 Linux Wayland 實機做小原型確認主 surface vs `wl_subsurface` + `wp_viewport` 與 `wl_surface.frame` 節拍（結果見決定 4.1–4.3）；
   - 實作 `viz_platform` Linux Wayland 後端與 X11 自動退路，於 Linux 實機驗收 `--window` 情境、分數縮放與拖拉流暢度；實測 swapchain 重建夠快，不做 DMA-BUF BufferQueue（決定 4.4）。

## 缺點

- **新增一個允許 `unsafe` 的 crate（`viz_platform`）**：打破過去「`unsafe` 僅限 `bindings` 與 `ipc`」的兩項清單，須維護三平台 FFI 的 `soundness.md` 與跨平台人工審查清單；不過因嚴格隔離於獨立小 crate，不污染 `viz`、`shell`、`browser`。
- **多一條 `CrGpuMain` 執行緒與（部分平台）一條 VSync 執行緒**：增加跨執行緒同步複雜度（`CreateSharedImage` 保序、`pending_swaps`、`CopyOutputRequest` 與 `about:gpucrash` 重建狀態機），必須靠決定性單元測試與 mutation test 嚴格守住。
- **Linux Wayland 留在 `winit` 上仍有 `xdg_surface.ack_configure` 天花板**：在未替換 `winit` 前，主視窗的 `configure` 應答仍由 `winit` 內部的 `smithay-client-toolkit` 控制，無法完全複製 Chromium `WaylandWindow` 的延遲原子 `ack_configure`；但因 `viz_platform` 不依賴 `winit`，日後另開 RFC 替換視窗宿主時即可直接接上。
- **跨平台實機驗收依賴三台不同作業系統機器**：第 2、3、4 段分別需在 Windows 11、macOS 與 Linux 實機編譯驗證，無法僅靠單一平台或無顯示器 CI 驗證真實呈現手感。三台驗收機都是 60 Hz，Linux 只有 GNOME：高更新率、多螢幕和其他 Wayland compositor 沒有驗過（`docs/test-gaps.md`）。

## 理由和其他做法

五項架構決定的完整分析與對照見 `details.md` 的「設計選項完整比較」，摘要如下：

- **為何選獨立 `viz_platform`（`1A`）而非放寬 `viz`（`1B`）或塞進 `ipc`（`1C`）**：`viz` 處理不可信 renderer 輸入不應整個開 `unsafe`；`ipc` 被 renderer 依賴不可混入視窗／GPU FFI；`1A` 審查面積最小且強制不依賴 `winit`。
- **為何選統一抽象先落 `2A` 再局部升級 `2B`（`2C`）而非全做 `2B`**：macOS Metal 重配本就極快、未必需要 `wgpu-hal` `IOSurface` 維護成本；先用 `2A` 快速消除三平台拉伸與 60 Hz 鎖死，再以實測數據決定只在有 `ResizeBuffers`／`vkCreateSwapchainKHR` 瓶頸的平台付 `wgpu-hal` 成本。
- **為何先做底色層＋單內容層（`3A`）而非直接做多層樹（`3B`）**：`3A` 建好的 OS 層樹即為未來 `3B` 的樹根與退路，可零風險保住 `card-corners`、`over_surfaces` 與 `captureWindow`，避免一次把 `OverlayProcessor` 與 Wayland 多 subsurface 同步坑混在一起。
- **為何第 1 段就拆出 `CrGpuMain`（`4A`）而非單執行緒（`4B`）**：搭配 `2C` 第一輪仍走 `wgpu::Surface`，拆執行緒能立刻阻止 `ResizeBuffers` / `vkCreateSwapchainKHR` / `AutoVsync` 阻塞反咬 `BeginFrame` 與 `FrameTokenChanged`。
- **為何不改走 Ladybird 的原生 UI 外框（AppKit / Qt6 / Win32）**：維持純 Rust 單一跨平台 UI 與現有數十份視窗／windowless 情境測試，且網頁呈現層底層本就仍須對接 Core Animation / DirectComposition / Wayland 原語。

## 先例

詳細對照表見 `details.md` 的「Chromium 與 Ladybird 逐項對照」：

- **Chromium**：
  - **照做**：`VizCompositorThread`（排程、聚合、`DisplayScheduler`、`pending_swaps`）與 `CrGpuMain`（GPU 驅動與呈現）雙執行緒分離；`BeginFrameArgs` 攜帶 `interval` 由系統真實 VSync 驅動（macOS `DisplayLinkMac`、Windows `VSyncThreadWin` / `DCompositionWaitForCompositorClock`、Linux `wl_surface.frame`）；Windows DirectComposition 純色底色 visual＋`WS_EX_NOREDIRECTIONBITMAP`；macOS `CALayer` 頂左對齊不拉伸；平台層抽離於 Viz 核心之外。
  - **暫不照做**：不拆獨立 GPU process（無跨行程 `CAContext` 與 Mojo `WaylandBufferManagerGpu`）；本份不做多層 `OverlayProcessor` / 硬體影片 MPO；不立刻替換 `winit` 實作全套 Ozone 視窗層。
- **Ladybird**：
  - **參考**：同在網頁呈現層對接 macOS `CALayer`／Core Animation 與 Linux Wayland `wl_subsurface`／VSync，並以 Ladybird 在 Linux Wayland `hide_page_surface()` 殘影與分數縮放對齊踩過的坑作為第 4 段避坑依據。
  - **不照做**：不將 Chrome 外框重寫成 AppKit / Qt6 / Win32 三套原生 UI，也不讓 sandbox 內的 renderer 直接碰 GPU driver。

## 已決定的事項

2026-12-04 確認五項頂層架構決定：

1. **決定 1：選 `1A`——新增獨立小 crate `viz_platform` 隔離平台呈現與 VSync 的 `unsafe`，嚴格禁止依賴 `winit`**（2026-12-04，使用者決定）。
   - 選什麼：新增 `viz_platform`（只收 `raw-window-handle` 原生 handle，附專屬 `soundness.md`，於 `scripts/sanity.py` 加入 `UNSAFE_ALLOWED` 並以 `deps` 規則禁止依賴 `winit`）；`viz`、`shell`、`browser` 維持 `unsafe_code = "deny"`。
   - 不選什麼：不放寬 `crates/viz` 的 `unsafe_code`（`1B`，擴大不可信輸入處理器的 `unsafe` 審查面積），也不放進 `crates/ipc`（`1C`，會污染 renderer 依賴樹）。
   - 理由：最小化 `unsafe` 爆炸半徑，且確保未來替換 `winit` 時 `viz_platform` 零改動沿用。
2. **決定 2：選 `2C`——定義統一 `PlatformPresenter` 抽象，先以 `SurfaceTargetUnsafe` 注入自有原生層打通三平台（`2A`），再僅對實測仍有 swapchain 重建尖峰的平台局部升級 `wgpu-hal` BufferQueue／`SetSourceSize`（`2B`）**（2026-12-04，使用者決定）。
   - 選什麼：`WgpuRenderer` 只依賴 `PlatformPresenter` 介面；第一輪三平台皆以自有原生層注入 `wgpu::Surface`，保留既有 device lost 重建與 `COPY_SRC` 讀回，並以實機 `MACHOPO_TRACE` 決定是否對特定平台升級局部 `2B`。
   - 不選什麼：不一開始就三平台全面硬寫 `wgpu-hal` BufferQueue（`2B`，跨三平台不穩定 HAL API、DMA-BUF modifier 與自管 fence 風險過高），也不把介面寫死為只能走 `wgpu::Surface`（`2A`）。
   - 理由：兼顧最快三平台落地、風險可控與未來無重工升級能力。
3. **決定 3：選 `3A`——本份實作純主題底色層＋單一內容層，並於 `PlatformPresenter` 介面預留未來擴展為多層 OS 合成樹（`3B`）的擴展點**（2026-12-04，使用者決定）。
   - 選什麼：OS 合成器負責視窗主題底色層（消除放大黑邊／透底），Chrome UI 與網頁維持由 Viz 合成進單一內容層；介面區分視窗層級狀態與內容層提交。
   - 不選什麼：不在本份直接實作多層 OS 合成樹與 `OverlayProcessor`（`3B`，會同時引入三平台圓角裁切、`over_surfaces` Z-order、多層 `captureWindow` 讀回與 Wayland 多 subsurface 殘影風險）。
   - 理由：`3A` 建立的原生層樹與單層合成路徑本身就是日後 `3B` 的樹根與退路，零浪費且風險最低。
4. **決定 4：選 `4A`——導入三平台真實 `VSyncSource`、`BeginFrameArgs` 攜帶 `interval`/`deadline`、精簡 `DisplayScheduler`（`pending_swaps`），並於第 1 段拆出 `VizCompositorThread` 與 `CrGpuMain` 兩條執行緒**（2026-12-04，使用者決定）。
   - 選什麼：將純 CPU 的排程／聚合／activation 回報留在 `VizCompositorThread`，將阻塞式 GPU 上傳、`surface.configure()`、`get_current_texture()`、`present()`、`CopyOutputRequest` 讀回與 device lost 重建移至 Browser process 內的 `CrGpuMain` 執行緒，並以 `pending_swaps` 防積壓。
   - 不選什麼：不維持單條 `VizCompositorThread` 同步呼叫 `draw_and_swap`（`4B`，搭配 `2C` 第一輪 `wgpu::Surface` 時 `ResizeBuffers`／`vkCreateSwapchainKHR`／`AutoVsync` 阻塞會直接反咬 `BeginFrame` 與背壓解除）。
   - 理由：對齊 Chromium 雙執行緒分工，從根上隔離驅動阻塞並為日後 OOP-R 或獨立 GPU process 預留自然邊界。
5. **決定 5：選 `5A`——分四段依序實作：第 1 段跨平台底座與止血 → 第 2 段 Windows → 第 3 段 macOS → 第 4 段 Linux Wayland（＋X11 退路）**（2026-12-04，使用者決定）。
   - 選什麼：先在跨平台底座把雙執行緒、介面與止血修補站穩，接著在目前 Windows 11 開發機立即實作並打磨第 2 段 Windows，再依序於實機完成第 3 段 macOS 與第 4 段 Linux Wayland。
   - 不選什麼：不先做無法在本機直接編譯實測的 macOS／Linux（`5B`），也不一次把三平台混在同一個階段合入。
   - 理由：善用本機硬體最快打磨 `PlatformPresenter` 與 `VSyncSource` 介面，降低跨機來回返工成本，且每段皆可獨立階段 merge。

2026-12-04 確認第 1 段細部決定：

6. **決定 1.1：選 `1.1A`——`DisplayScheduler` 的 `max_pending_swaps` 上限設為 `1`**（2026-12-04，使用者決定）。
   - 選什麼：`CrGpuMain` 同時最多 1 幀在途呈現；未收到 `SwapAck` 前，新抵達的幀照常在 `VizCompositorThread` 激活並回報 `on_frame_token`，僅標記 `needs_draw = true`，待 `SwapAck` 回到時直接聚合最新一幀並跳過過期中間幀（上限保留為 `DisplayScheduler` 可調常數）。
   - 不選什麼：不設為 `2`（`1.1B`，在 CPU tile raster 架構下無需重疊兩張 GPU command buffer，反而會在連續 resize／捲動時增加 1 幀排隊延遲）。
   - 理由：互動延遲最低、狀態機與 `CopyOutputRequest` / `NotDrawn` 重試配對單純，對齊 Chromium 桌面預設 `max_frames_pending = 1`。
7. **決定 1.2：選 `1.2A`——`CreateSharedImage` 經與 `DrawFrame` 同一條 FIFO channel 交由 `CrGpuMain` 批次上傳並在 `drop(pixels)` 後立刻觸發 `on_pixels_returned`**（2026-12-04，使用者決定）。
   - 選什麼：`VizCompositorThread` 同步驗證權限／大小／重複 mailbox／配額，配發單調 `SharedImageId` 並以 `Arc` lease 交給 `SurfaceManager` 維持「client 銷毀後仍留到舊幀被替換」語意；合法圖片連同 owned `SharedBuffer` 送入同條 FIFO channel，由 `CrGpuMain` 上傳、`flush_shared_images()`、`drop(pixels)` 後立即呼叫 `on_pixels_returned`。
   - 不選什麼：不讓 `VizCompositorThread` 直接呼叫 `GpuSharedImages::upload`（`1.2B`，會與 `WgpuRenderer::reconfigure()` 搶同一把 `GpuContext::submit_lock` 而在 `ResizeBuffers` 期間卡死排程執行緒）。
   - 理由：`VizCompositorThread` 100% 無鎖、FIFO 天然保序、完整維持 `DirectRenderer` 單執行緒歸屬，對齊 Chromium `SharedImageStub` 位於 `CrGpuMain` 的分工。
8. **決定 1.3：選 `1.3A`——只抑制 resize 期間／緊跟 `Resized` 或 `ScaleFactorChanged` 成對到達的 `RedrawRequested`，保留獨立系統重繪並加上 `Occluded(false)` 補畫**（2026-12-04，使用者決定）。
   - 選什麼：在 `crates/shell/src/window.rs` 中，凡 `BrowserView` 有尚未 flush 的 `pending_resize` 或剛收到 `Resized`／`ScaleFactorChanged` 後成對緊跟而來的 `RedrawRequested` 均不送 `DisplayMsg::ForceRedraw`；獨立收到的 `RedrawRequested`（Windows 鎖定／喚醒 `WM_PAINT`、X11 部分露出 `Expose`、首次顯示）照常補畫，並監聽 `WindowEvent::Occluded(false)`（macOS 與 X11 全遮擋恢復）。
   - 不選什麼：不完全移除 `RedrawRequested → ForceRedraw`（`1.3B`，經查證 `winit 0.30.13` 原始碼，Windows 與 Wayland 完全不支援 `Occluded`，X11 `VisibilityNotify` 亦不涵蓋部分遮擋，完全依賴 `Occluded` 會在 Windows 鎖定／喚醒與非合成 X11 留下畫面未補畫 bug）。
   - 理由：同時消除三平台 resize 搶畫問題與保留系統真實 damage 補畫訊號。
9. **`BeginFrameArgs` 動態 commit deadline 公式**：`protocol::viz::BeginFrameArgs` 新增 `interval_ms: f64`（預設 `1000.0 / 60.0`），`compositor::ProxyImpl` 的有效 `REGULAR` deadline 採 `configured_deadline.min(interval / 2)`（60 Hz 維持 `8 ms`，120 Hz 降為 `4.17 ms`，144 Hz 降為 `3.47 ms`）（2026-12-04，隨第 1 段決定一併確認）。

2026-12-04 確認第 2 段（Windows）細部決定：

10. **決定 2.1：選 `2.1A`——動態載入 `dcomp.dll` 建立純合成 `IDCompositionDevice` 雙層樹，以 1×1 DX12 `CreateSwapChainForComposition` ＋ `IDCompositionScaleTransform` 實作主題底色層**（2026-12-04，使用者決定）。
    - 選什麼：`viz_platform::windows` 以 `LoadLibraryW`/`GetProcAddress` 動態載入 `dcomp.dll`（不增加靜態 DLL 匯入，完全不碰 renderer AppContainer sandbox），透過 `DCompositionCreateDevice2(NULL)` 建立 `IDCompositionDevice` → `IDCompositionTarget`（綁 `HWND`）→ `root_visual` 下掛底層 `bg_visual`（1×1 像素 DX12 `wgpu::Surface` 綁定至 `bg_visual` 並掛 `IDCompositionScaleTransform` 搭配 `NearestNeighbor`，僅於啟動、Light/Dark 主題切換與 device lost 重建時 clear＋present 一次）與上層 `content_visual`（`SurfaceTargetUnsafe::CompositionVisual`＋`CompositeAlphaMode::Opaque`，每次 `configure()` 後呼叫 `Commit()`）；視窗開 `WS_EX_NOREDIRECTIONBITMAP`，保留 `WGPU_DX12_PRESENTATION_SYSTEM=hwnd` 除錯退路。
    - 不選什麼：不額外開 D3D11 device 呼叫 `IDCompositionDevice::CreateSurface`（`2.1B`，會多拉 `d3d11.dll` 與 ~15–30 ms 啟動成本且 WARP／`about:gpucrash` 要雙套維護），也不採用 WinRT `Windows.UI.Composition`（`2.1C`，須在 UI thread 管理 `RoInitialize`／`DispatcherQueueController` 且與 `winit` STA 耦合高）。
    - 理由：零新增 DLL、每幀底色 GPU 開銷為 0、天然支援硬體 GPU／WARP／`about:gpucrash` 重建且 `unsafe` 面積最小，效果對齊 Chromium `DCLayerTree::SolidColorSurfacePool`。
11. **決定 2.2：選 `2.2A`——第 2 段第一波走 `SurfaceTargetUnsafe::CompositionVisual` ＋ `PresentMode::Mailbox`（`Present(0, 0)`，退回軟體 VSync 時保底 `Fifo`），實機量測後再依 `2C` 決定是否同段升級 `SetSourceSize`**（2026-12-04，使用者決定）。
    - 選什麼：搭配硬體 Compositor Clock 時使用 `PresentMode::Mailbox`（`wgpu-hal` DX12 呼叫 `Present(0, 0)`，在 `FLIP_DISCARD` + DirectComposition 下零撕裂且消除與 Compositor Clock 的雙重 VSync 等待），完成後於 Windows 11 實機以 release build 與 `MACHOPO_TRACE` 驗證，若 `ResizeBuffers` 仍為拖曳空隙主因再於 `viz_platform::windows` 升級超額 `IDXGISwapChain3` + `SetSourceSize`。
    - 不選什麼：不在未實測前就立刻繞過 `wgpu::Surface` 手寫 `wgpu-hal` DX12 swapchain 與自管 barrier/fence（`2.2B`）。
    - 理由：完全符合已確認的 `2C` 策略，對齊 Chromium `DirectCompositionSurfaceWin` 的 `Present(0, 0)` 行為，且風險最低。
12. **決定 2.3：選 `2.3A`——Windows `VSyncSource` 採用獨立執行緒呼叫 `DCompositionWaitForCompositorClock`（帶 Win32 喚醒 event），搭配 `DwmGetCompositionTimingInfo` 權威刷新週期與 `IDXGIOutput::WaitForVBlank` → `SoftwareVSyncSource` 兩層退路**（2026-12-04，使用者決定）。
    - 選什麼：動態載入 `dcomp.dll` 的 `DCompositionWaitForCompositorClock(&[wake_event], timeout)`，閒置時 `WaitForSingleObject(wake_event, INFINITE)`（0% CPU）且關窗時 `SetEvent` 零延遲 `join`；透過 `DwmGetCompositionTimingInfo`（`dwmapi.dll` 已於 `build.rs` 延後載入）取得精確 `qpcRefreshPeriod` / `rateRefresh` 餵進 `BeginFrameArgs.interval_ms`（失敗時退回平滑實測間隔）；不支援 Compositor Clock 時退回 `IDXGIOutput::WaitForVBlank`，再退回 `SoftwareVSyncSource`。
    - 不選什麼：不只靠相鄰兩拍 `Instant` 差值估算 `interval`（`2.3B`，從閒置喚醒首拍與跨螢幕移窗時無法立即拿到正確更新率，且易受排程抖動拉偏）。
    - 理由：對齊 Chromium `gl::VSyncThreadWin` + `gl::DWMVSyncProvider`，首拍即可正確跟滿 120/144/240 Hz 並隨螢幕切換自動調整。
13. **決定 2.4：第 2 段維持 `SurfaceTargetUnsafe::CompositionVisual`＋`PresentMode::Mailbox`，不於本段追加 `IDXGISwapChain2::SetSourceSize`，改記進「之後的可能」**（2026-12-04，使用者決定）。
    - 選什麼：以 `2.1A`＋`2.2A`＋`2.3A` 收尾第 2 段並直接進入第 3 段（macOS），將超額 swapchain＋`IDXGISwapChain2::SetSourceSize` 保留為日後選項。
    - 不選什麼：不在第 2 段繞過 `wgpu::Surface` 改寫 `wgpu-hal` DX12 超額 `IDXGISwapChain3` 與自管 barrier／fence／`about:gpucrash` 重建（`2.2B`）。
    - 理由：Windows 11（RX 7900 XTX、4K 60 Hz）實機錄影逐幀確認已完全消除黑閃與拉伸、縮小零空隙、正常速度放大空隙僅 1–16 px，極速 6,000–7,000 px/s 甩拉時工具列僅落後視窗外框約 1 拍（多數殘留來自 60 Hz 單拍 DWM 合成延遲與跨行程 renderer 1 拍白邊），直接改走不穩定的 `wgpu-hal` DX12 內部 API 維護成本高於邊際收益；日後若於高刷或 `MACHOPO_TRACE` 量測出明確 `ResizeBuffers` 尖峰再局部升級。

2026-12-05 確認第 3 段（macOS）細部決定：

14. **決定 3.1：選 `3.1A`——維持 layer-backed `NSView`（`wantsLayer = YES`），在 `root_layer` 下掛自有 KVO `CAMetalLayer` 子類同步 `bounds`／`contentsScale`，依 `contentsAreFlipped()` 設視覺左上角 `contentsGravity`、`actions = NSNull` 關隱式動畫並同步主題底色**（2026-12-05，使用者決定）。
    - 選什麼：`viz_platform::macos` 以 `RawWindowHandle::AppKit(ns_view)` 啟用 `wantsLayer = YES`，保留 AppKit backing `root_layer`，在底下掛載自有 `CAMetalLayer` 子類透過 `Weak<CALayer>` KVO 即時同步 `root_layer.bounds` 與真實螢幕 `contentsScale`（不為 `--scale` 覆寫所破壞）；依 `contentsAreFlipped()` 選取正確視覺左上角 `contentsGravity` 應對 `WinitView::isFlipped == true`，以 `actions = NSNull` 字典與顯式 `CATransaction::setDisableActions(true)` 停用 0.25 s 隱式動畫，並將主題底色寫入 `CAMetalLayer` 與 `root_layer`（及初始 `NSWindow`）`backgroundColor`。
    - 不選什麼：不把 `NSView` 改為 layer-hosting 覆寫 `NSView.layer`（`3.1B`，會停用 `drawRect:` 破壞 `winit` 重繪整合），也不改由 `CrGpuMain` 跨執行緒更新 `CAMetalLayer.frame`（`3.1C`，會與 `wgpu` `setDrawableSize`／`presentDrawable` 錯位且讓 `Surface::dimensions()` 讀到舊值）。
    - 理由：零 `winit` 依賴、零新增外部 crate、保住 `wgpu-hal` 沿 `superlayer` 檢查 `NSWindow.occlusionState` 的保護，且底色由 Core Animation 原生填充、每幀 GPU 開銷為 0，對齊 Chromium `CARendererLayerTree` 的不拉伸與無隱式動畫原則。
15. **決定 3.2：選 `3.2A`——macOS `VSyncSource` 採用 macOS 14+ `CADisplayLink`（由 `NSView::displayLinkWithTarget:selector:` 建立並配置 `preferredFrameRateRange`）掛載於獨立 `VizVSyncMac` 背景 `CFRunLoop`/`NSRunLoop` 執行緒，不支援時退回 `SoftwareVSyncSource`**（2026-12-05，使用者決定）。
    - 選什麼：在 UI 主執行緒透過 `NSView::displayLinkWithTarget:selector:` 建立 `CADisplayLink`（依 `NSScreen::maximumFramesPerSecond` 設定 `CAFrameRateRange` 以協商 ProMotion／144 Hz 高刷更新率，自動追蹤視窗跨螢幕切換與離屏暫停），移交獨立 `VizVSyncMac` 執行緒加入其背景 `NSRunLoop`（`CFRunLoopPerformBlock` + `CFRunLoopWakeUp` 序列化 `setPaused` 與 `invalidate` + `CFRunLoopStop`），每拍以 `targetTimestamp - timestamp`（退回 `duration`）更新 `BeginFrameArgs.interval_ms`；macOS 13 以下或無螢幕環境直接退回 60 Hz `SoftwareVSyncSource`。
    - 不選什麼：不額外維護 macOS 13 的 `CVDisplayLink` 退路（`3.2B`，須新引入 CoreVideo FFI 與 `NSWindowDidChangeScreenNotification` 手動重綁，且本機與 CI 均無法實測該分支），也不單獨採用已被 macOS 15+ 棄用且缺乏 `preferredFrameRateRange` 的 `CVDisplayLink`（`3.2C`）。
    - 理由：原生支援 120 Hz ProMotion VRR 與 144 Hz 外接螢幕跨屏切換、閒置 `setPaused(true)` 0% CPU、關窗 `Drop` 永不與 UI 主執行緒 `BrowserWindow::shutdown` 死鎖、零新增 crate，對齊 Chromium `ui/display/mac/ca_display_link_mac.mm`。
16. **決定 3.3：選 `3.3A`——維持 `presentsWithTransaction = false` 與 `PresentMode::Fifo`（`CAMetalLayer.displaySyncEnabled = true`），實機驗收後僅若出現雙重 VSync 卡拍再評估切 `Immediate`**（2026-12-05，使用者決定）。
    - 選什麼：`wgpu-hal` Metal backend 僅提供 `Fifo`（`displaySyncEnabled = true`）與 `Immediate`（`displaySyncEnabled = false`）；本段第一波保持 `presentsWithTransaction = false`（杜絕 `CrGpuMain` 背景執行緒 `waitUntilScheduled()` 與主執行緒 `CATransaction` 互鎖）與預設 `Fifo`（沿用 `select_present_mode`、`maximumDrawableCount = 3` 配合 `DisplayScheduler` `max_pending_swaps = 1`），並於實機 60 Hz 與 144 Hz 外接螢幕搭配 `MACHOPO_TRACE` 驗證。
    - 不選什麼：不在未實測前即為 Metal 特例改走 `PresentMode::Immediate`（`3.3B`，關閉 `displaySyncEnabled` 可能影響高刷／ProMotion 幀節奏均勻度）。
    - 理由：符合 Apple 對 `CAMetalLayer` 的官方預設建議、跨平台 `select_present_mode` 零分歧，且若實測發現相位卡拍僅須單行調整即可對照驗證。
17. **決定 4.1：選 `4.1B`——內容放在自己的 desync `wl_subsurface`（自己的 `wp_viewport`），主 surface 只放 1×1 主題底色 buffer；缺必要協定時整個退回主 surface**（2026-12-05，使用者決定）。
    - 選什麼：在 `winit` 的主 `wl_surface` 底下建自己的 `wl_subsurface`（位置 0,0、desync、空的 input region），`wgpu` 的 surface 建在它上面；自己的 `wp_viewport` 每幀把 buffer 1:1 貼在左上角並裁在視窗內；主 surface attach `wp_single_pixel_buffer_manager_v1` 的 1×1 主題底色 buffer，由 `winit` 的 viewport 鋪滿。需要 `wl_subcompositor`、`wp_viewporter`、`wp_single_pixel_buffer_manager_v1`，缺一個就退回 `SurfacePresenter`。
    - 不選什麼：不留在主 surface（`4.1A`：只接 frame callback、靠第 1 段的 `Outdated` 重試和 `RedrawRequested` 閘門）。
    - 理由：拉伸的來源是 `winit` 0.30.13 自己（讀它的原始碼確認）：只要有 `wp_viewporter` 就在主 surface 建 `wp_viewport`，視窗大小一變就 `set_destination(新的邏輯大小)`，於是主 surface 上舊尺寸的 buffer 被拉成新的大小，直到新尺寸的畫面 present。一個 surface 只能有一個 `wp_viewport`（第二個是 protocol error），留在主 surface 就改不了它；`4.1A` 只能縮短拉伸的時間，消不掉。子 surface 有自己的 viewport，不受它影響，主 surface 被拉伸的只剩一個純色像素。原型在 GNOME 51（Mutter）、RADV、分數縮放 1.3333 上兩種都跑過，sync／desync 與 `Fifo`／`Mailbox` 的組合都能跑。
    - 子 surface 用 desync：sync 的子 surface 每次 commit 要等父 surface commit 才生效，而父 surface 的 commit 會把 `winit` 累積的狀態一起套用；VSync 執行緒只為了要下一個 frame callback 的空 commit 不該有這個副作用，也不該被它擋住。
    - 對照 Chromium：內容預設畫在 root surface（`ui/ozone/platform/wayland`），拉伸靠它自己掌握的 `xdg_surface.ack_configure` latching 避免（等對應大小的 frame 才 ack）；overlay delegation（sync 子 surface＋viewport＋single-pixel 的 root）預設關閉，分數縮放時不開。machopo 掌握不到 `ack_configure`（在 `winit` 裡），所以用子 surface 換到「不拉伸」，換不到「大小和畫面同一個 commit」。
18. **決定 4.2：選 `4.2A`——`wl_surface.frame` callback 當 VSync 的 tick，獨立執行緒，100 ms 沒來改用計時器**（2026-12-05，使用者決定）。
    - 選什麼：`VizVSyncWayland` 執行緒在內容 surface 上要 frame callback，callback 即 tick；沒有新畫面時用不帶 buffer 的 commit 要下一個；閒置（`set_active(false)`）時不要。更新率取 `wp_presentation` 的 refresh，沒有時量 callback 的間隔。要了 100 ms 沒回來改用計時器照最後的更新率 tick，callback 回來切回。
    - 不選什麼：不用計時器加 presentation feedback 校正相位（`4.2B`，Chromium 預設的 `DelayBasedBeginFrameSource`），也不在 UI thread 的 `winit` queue 上收 callback（事件會被 UI thread 的工作延後，而且 `winit` 不給 queue）。
    - 理由：原型量到 frame callback 間隔 p50 16.6 ms、240 次沒漏，`wp_presentation` 回報 16,667,080 ns；空 commit 要的 callback Mutter 51 都會回（120 次 0 逾時，抖動 0.1–34 ms），所以不必為了節拍而每拍 attach buffer。callback 直接就是 compositor 要畫下一幀的時機，換螢幕、變動更新率（VRR）時不用自己追。
    - 對照：Chromium 新的 `BeginFrameSourceWayland` 就是 frame callback 驅動，`kFrameCallbackRecoveryTimeout` 100 ms，預設還關著；它的註解說 Mutter 在沒 attach 新 buffer 時不回 callback，在 Mutter 51 上沒有重現，真遇到時 100 ms 的計時器接手。Firefox 的 `WaylandVsyncSource` 也用空 commit 的 frame callback 當 vsync，視窗隱藏時降到 1 Hz 的計時器。machopo 的計時器不降頻：看不到的視窗的 renderer 本來就由可見性節流，Viz 這一層不另外做。
19. **決定 4.3：選 `4.3A`——有 frame callback 時 `PresentMode::Mailbox`，退回主 surface 與計時器時 `AutoVsync`**（2026-12-05，使用者決定）。
    - 選什麼：`WaylandSubsurfacePresenter` 固定用 `Mailbox`（`select_present_mode` 的 `prefer_mailbox`）；退路的 `SurfacePresenter` 維持 `AutoVsync`。
    - 不選什麼：不用 `Fifo`（`4.3B`）。
    - 理由：節拍已經對齊 compositor，`Fifo` 會在 present 裡再等一次 frame callback（Mesa 在沒有 `wp_fifo_v1` 的 compositor 上是這樣做的，而且視窗最小化時無限等，會卡住 `CrGpuMain`）。原型上兩種 present 都 < 0.6 ms，最小化時也不卡（這台的 Mutter 有 `wp_fifo_manager_v1`），差別在沒有它的 compositor。
20. **決定 4.4：第 4 段的其他做法**（2026-12-05，隨決定 4.1–4.3 一併說明，使用者未反對）。
    - **presenter 和 VSync source 一起建立、一起退回**：兩者共用一條連線、一個內容 surface 和 commit 鎖，present mode 也照「節拍來自 frame callback」選；分開退的組合不做、不測。
    - **不做 DMA-BUF BufferQueue**（`2C` 的 Linux 局部升級）：`vkCreateSwapchainKHR` 實測最大 5.5 ms（300 個尺寸 ×5 組，p50 1.8 ms、p99 3.1–3.8 ms），遠小於一幀，而且在 `CrGpuMain` 上、不擋排程。
    - **X11／XWayland 不做原生路徑**：維持現有的 surface 和 60 Hz 計時器。X11 的不拉伸要 `_NET_WM_SYNC_REQUEST`，是視窗宿主（`winit`）的事。
    - **視窗大小經 `WaylandWindowExtent` 告訴 presenter**：`viz_platform` 不依賴 `winit`，自己的 queue 也收不到主 surface 的 configure，所以由 `shell` 寫、presenter 讀（一把 `Mutex`，一幀讀一次）。不走 `DisplayMsg::Resize` 是因為那是內容的大小，經過排程、晚於視窗；裁切要的是視窗此刻的大小。

## 待決定

沒有了：四段的項目都已確認，見「已決定的事項」。

## 之後的可能

- **Windows 超額 swapchain 與 `IDXGISwapChain2::SetSourceSize`（`2C` Windows 局部升級）**：日後若於 120/144/240 Hz 高刷實測或 `MACHOPO_TRACE` 量測出每次縮放呼叫 `wgpu::Surface::configure()`／`ResizeBuffers()` 仍造成明顯尖峰，可在 `viz_platform::windows` 內部以 `wgpu-hal` DX12 超額配置 `IDXGISwapChain3`（例如依 256/512 px 階梯進位，縮小時於閒置延遲回收）搭配 `IDXGISwapChain2::SetSourceSize` 與 DirectComposition `SetClip`，無須更動 `PlatformPresenter` 上層介面。

- **Linux 的 DMA-BUF BufferQueue 與其他 compositor**：swapchain 重建在別的驅動或 compositor 上量到明顯尖峰時，再評估 `zwp_linux_dmabuf_v1` 自己管理 buffer；KDE（KWin）與 wlroots 系 compositor、高更新率螢幕有環境時補驗（`wp_fifo_v1`、`wp_commit_timing_v1` 可用時也可以拿來排 present 的時間）。
- **多層 OS 合成樹與 `OverlayProcessor`（`3B` 延伸）**：在 `3A` 的原生層樹上拆出 Chrome 層、網頁內容層與覆蓋層（並處理圓角裁切、`over_surfaces` 與多層截圖讀回），讓拖曳慢網頁時工具列外框 100% 獨立更新。
- **自有跨平台視窗宿主取代 `winit`**：只替換 `crates/shell/src/window.rs` 與按鍵型別，無縫沿用 `viz_platform`，藉此在 Linux Wayland 完整掌控 `xdg_surface.ack_configure` 延遲原子提交（對齊 Chromium `WaylandWindow` latching）。
- **獨立 GPU process**：沿用 `4A` 已切分好的 `VizCompositorThread` 與 `CrGpuMain` 邊界移入獨立子行程，徹底隔離顯卡驅動 crash。
- **高 DPI / 120 Hz 繪製側加速**：搭配 [RFC 0095](../0095-vello-gpu/README.md) 的 Viz 側 OOP-R GPU raster 與非同步雙樹 `TileManager`，補齊 Retina 2× 在 120 Hz（8.33 ms 預算）下的繪製吞吐量。

# RFC 0233：非同步背景圖片解碼與非阻塞合成（Off-Compositor Async Image Decoding）

- 開始日期：2026-12-18
- 狀態：✅ 已完成：2026-12-18
- 細節：`details.md`

## 摘要

將耗時的圖片解碼與 mipmap 縮放（10–200 ms）從 `Compositor` thread 移至每行程共用的惰性 `ImageDecodePool`（純 `std::thread` 搭配優先序＋可取消佇列，預設 `(核心數 / 2).clamp(1, 2)` 條，可由 `--num-image-decode-threads N` 覆寫）：

1. **Commit 解碼前置（`PendingCommit`）**：主執行緒送來的 `CommitState` 若包含未命中 `RasterCache` 的大圖／AVIF／動圖新影格，先暫存在 `ProxyImpl::pending_commit` 並派送背景解碼，讓 `active_tree` 繼續以 60 fps 服務滾輪捲動、輸入路由與合成動畫；背景解碼完成（含所需 mipmap）後才執行 `commit → prepare_tiles_visible → activate`。
2. **非同步 Prepaint 與捲動 `CheckerImaging`**：閒置 `PrepaintChunk` 預先以低優先權背景解碼離屏 `SOON` tile 的圖片；若使用者快速甩捲超過預畫區，光柵路徑可暫時跳過未命中圖片（文字、背景與邊框立即 60 fps 出圖），將 tile 標為待補畫並以高優先權送解，解完瞬間重畫補上。
3. **動圖單格低優先權預解**：透過 `CommitState` 攜帶輕量 `animated_next_frames` 提示，在動圖目前影格啟用後以低優先權預解下一格並複用 `ImageDecodePool` 的 in-flight 去重機制，穩定 8–16 ms 動圖的 60 fps 節奏並消除重型 AVIF 動圖的 VSync 往返空窗。

## 動機

### 現況與問題

在 `crates/compositor/src/layer_tree_host_impl.rs` 與 `crates/compositor/src/proxy_impl.rs` 的現有管線裡，tile 的光柵與圖片解碼都同步執行在 `Compositor` thread（即使開啟 `--num-raster-threads N`，`Compositor` 仍同步阻塞等待 `par_iter().collect()` 完成）。

實測（2026-12-18，Windows 11 release build，1080×1080、707 格、60 fps 動圖 `tesaaenc.avif`，詳見 `details.md`）：
- `CrRendererMain` 的 `BeginMainFrame` 中位數僅 0.1 ms；
- 9 塊 tile 的 `raster::render`（Vello CPU）總計僅 0.6 ms；
- 但單格純 Rust `heifer` AV1 解碼與 mipmap 耗時中位數 28.6 ms、遇到金字塔 Alt-Ref 關鍵組達 **80–148.8 ms**；單張靜態 4K AVIF / JPEG 首次解碼亦可達 100–200 ms。

在這段解碼時間裡，`Compositor` thread 完全被阻塞：
1. 滾輪捲動與觸控板慣性捲動卡住數十至一百多毫秒，無法維持 60 fps；
2. 鍵盤／滑鼠輸入路由（經過 `Compositor` 轉送或立即 ack）連帶延遲；
3. 同頁面的 60 fps CSS `transform` / `opacity` 動畫掉幀；
4. 多塊 tile 覆蓋同一張未解碼大圖時，多條 raster worker 會同時撞上該圖解碼鎖而空等。

### 目標

- 靜態大圖、AVIF 與動圖解碼期間，`Compositor` thread 保持非阻塞，維持 60 fps 捲動、輸入分派與合成動畫。
- 無圖頁面、微小圖示與全部命中 `RasterCache` 的頁面維持既有的零延遲同步快路徑，且不啟動背景解碼執行緒（不拖慢 Speedometer）。
- 動圖換格維持原子切換（永遠保留上一格直到新影格解完），零閃白；長頁快速甩捲曝光的新大圖不阻塞文字與版面出圖。
- `wait_for_all_pipeline_stages_before_draw == true`（WPT、reftest、自動化截圖）與 Browser UI（`SingleThreadProxy`）維持 100% 確定性輸出、零閃爍。

### 要解決的 `docs/limitations.md` 限制

- 「圖片」第 1 條：動圖與大圖解碼目前仍在 compositor `PrepareTiles` 同步執行，導致解碼期間阻塞 compositor 捲動與合成（註：純 Rust `heifer` 單執行緒 AV1 單格 CPU 算力上限仍成立，改寫為僅說明單格算力上限，移除同步阻塞 compositor 的限制）。

### 不在範圍內

- **非圖片的完整雙樹非同步 tile raster**（`pending_tree` 與 `active_tree` 並存 tile 與拆分 `SharedImage` 記憶體池）：留待未來 `vello_gpu` 落地後依實際 GPU tile 資源模型評估（見第 1 條決定）。
- **更換或加速底層影像解碼器**（如接入 C `dav1d` SIMD、多執行緒 AV1 tile 解碼或硬體影像解碼）。
- **圖片網路解碼流式漸進顯示**（progressive JPEG / 串流未載完前先解碼）。
- **`dom_wasm` WIT 擴張與跨行程 IPC 變更**：本 RFC 完全屬於 renderer 內部（`raster`、`compositor`、`renderer`）與 CLI 參數傳遞（`shell`、`browser` 既有 `RendererFlags`），不新增跨行程 IPC 訊息，不新增 `unsafe` 與外部 crate。

## 設計概要

- **對網頁使用者**：
  - 瀏覽含高解析度動圖（如 1080×1080 AVIF `.avis`）或大量 4K 靜態圖的網頁時，捲動滾輪、選取文字、點連結與 CSS 動畫全程維持 60 fps 不卡頓。
  - 快速甩捲至遠方尚未預畫的大圖時，文字、邊框與背景立刻以 60 fps 呈現，圖片框短暫空白數十毫秒後自動補繪到位；動圖換格則始終保留上一格直到下一格解碼完成，不會閃爍。
  - 純文字、一般 Web App 與僅含小圖示（`< 8 KiB` 非 AVIF 靜態圖）的頁面完全不啟動背景解碼執行緒，零額外 CPU 與記憶體成本。
- **對開發與量測者**：
  - 新增 `--num-image-decode-threads N`（`0` 強制全同步退路；預設 `(核心數 / 2).clamp(1, 2)`；Browser UI 固定 `0`），可於本機與 `MACHOPO_TRACE` 中直接對照同步與非同步解碼表現。
  - Perfetto trace 出現獨立的 `ImageDecodeWorker1..N` 執行緒軌道，清楚呈現每筆解碼耗時與 `Compositor` 非阻塞的 `BeginFrame` / `DrawLayers` 節拍。

## 詳細設計

### 1. 跨 crate 分工與零新依賴

- **`crates/raster`**（`src/lib.rs`、`src/vello_backend.rs`、`src/animation.rs`）：
  - **非同步門檻判斷 `should_decode_async(data: &ImageData) -> bool`**：
    - `data.decoded.is_some()`（canvas 快照，已解碼）→ `false`；
    - 否則若 `data.frame_index > 0`（動圖非首格）、或 `is_avif_ftyp(data.as_bytes())`（AVIF / `.avis`）、或 `data.as_bytes().len() >= ASYNC_DECODE_MIN_BYTES`（`8_192` bytes）→ `true`；
    - 其餘微小靜態圖 → `false`（同步即解）。
  - **快取查詢與預解 API（`RasterCache`）**：
    - `is_image_ready(data: &ImageData, filter: FilterQuality, scale: (f64, f64)) -> bool`：僅短暫鎖 `tables` 查 `(data.id, data.frame_index)` 是否已解碼完成（含失敗負快取，且若需 mipmap 則該 level 的 `OnceLock` 是否已填妥），絕不在呼叫端觸發解碼。
    - `predecode_image(data: &ImageData, filter: FilterQuality, scale: (f64, f64))`：在背景 worker 呼叫既有的 `VelloCache::image_at()` 路徑（帶 `catch_unwind` 與 `Limits`），一次完成解碼、premultiply、必要 mipmap `shrunk()` 與 128 MiB LRU 記帳淘汰。
  - **Display List 圖片掃描 `collect_uncached_images`**：
    - 給定 `DisplayItemList`、R-tree 命中的 op 索引、tile/區域 transform 與 `contents_scale`，遍歷 `PaintOp::DrawImage`、`PaintShader::Tiled(ShaderImage::Image)`、`PaintOp::DrawClipped`、`PaintOp::DrawRecord`（追蹤當下 CTM 以精確估算 `scale` 與 `FilterQuality`），回傳去重後（依 `(id, frame_index, level_hint)` 合併取最高解析度需求）且 `!cache.is_image_ready(...)` 且 `should_decode_async(...)` 的 `ImageDecodeRequest` 清單。
  - **`CheckerImaging` 播放模式（`PlaybackOptions::skip_uncached_images`）**：
    - `playback_into_slice_with_options` 支援 `skip_uncached_images: bool`（既有 `playback_into_slice` 維持 `false`）；當設為 `true` 且繪製圖片遇到 `should_decode_async` 且 `!is_image_ready`（且不在本輪已嘗試過同步退路集合中）時，跳過該次圖片繪製（保留文字、背景與其他圖層正常繪出），將其 `ImageDecodeRequest` 收集到 `Played::skipped_images` 回傳給 `LayerTreeHostImpl`。
- **`crates/compositor`**（新增 `image_decode_pool` 模組，調整 `layer_tree_host.rs`、`layer_tree_host_impl.rs`、`proxy_impl.rs`、`proxy_main.rs`、`lib.rs`）：
  - **`ImageDecodePool`（對照 Chromium `cc::CategorizedWorkerPool` 的圖片解碼子集）**：
    - 掛在 `CompositorHandle` 上由整個 renderer process 內所有 `LocalRoot` 共用（與 `RasterPool` 同層級）；`LayerTreeHostImpl` 持有 `Arc<RasterCache>`（單一 local root 一份，不在熱路徑 clone）以供背景 worker 直接寫入該 local root 的快取。
    - 執行緒數：`num_image_decode_threads`（預設 `(std::thread::available_parallelism() / 2).clamp(1, 2)`，`0` 表示不建立任何執行緒、全部走同步路徑）。以 `OnceLock` 惰性啟動命名執行緒 `ImageDecodeWorker1..N`，`Drop` 時設 `shutdown = true` + `notify_all()` + `join()` 優雅收尾。
    - 佇列結構：`Mutex<DecodeQueue> + Condvar`，分成高優先（`DecodePriority::Visible`）與低優先（`DecodePriority::Prepaint`）兩條佇列。
    - **In-flight 去重與等待者合併**：以 `(cache_ptr_id, image_id, frame_index)` 追蹤進行中或排隊中的解碼；若高優先任務（如 `PendingCommit` 或捲動 `CheckerImaging`）撞上低優先佇列中或進行中的同一 `(image_id, frame_index)`，直接升級優先權並掛載新的通知回呼，不重複解碼。
    - **世代號／批次取消**：每個 `DecodeBatch` 持有 `Arc<AtomicBool>` 取消旗標；排隊中的任務在開解前檢查是否已無任何未取消等待者，若全取消則以 0 µs 跳過。
    - **可注入排程介面（`ImageDecodeScheduler` trait）**：正式環境使用 `ImageDecodePool`；`ProxyImpl` 單元測試注入可手動步進的 `FakeImageDecodeScheduler`，無需 `sleep` 即可確定性測試各種交錯順序。
  - **`ProxyImpl` 非阻塞 `PendingCommit` 狀態機**：
    - `commit_at(state, now)` 收到主執行緒 commit 後：
      1. 檢查是否可走非同步路徑：`!self.wait_for_all_pipeline_stages_before_draw && self.visible && self.decode_scheduler.is_async()`。
      2. 若走同步路徑，或 `collect_uncached_visible_images(&state)` 為空：直接沿用原同步路徑 `host_impl.commit(state) → prepare_tiles_* → activate()`，零額外開銷。
      3. 若有未命中圖片：將 `state` 存入 `self.pending_commit = Some(PendingCommit { state, generation, cancel, .. })`，向 `ImageDecodePool` 派送 `Visible` 優先權批次解碼，**保持 `active_tree` 及其全部 tile、`SyncedScrollOffset`、`InputHandler` 與 `SwapPromise` 原封不動**。
      4. 若當下處於 `REGULAR` 模式的 `commit_deadline` 等待中，維持該 deadline（快圖在 deadline 內解完可直接命中同一拍 VSync；慢圖超時時由 `on_begin_frame_deadline()` 照常回答 Viz，隨後每個 `BeginFrame` 繼續 60 fps 繪製 `active_tree` 捲動）。
      5. 等待期間 `starts_main_frame` 暫緩（與 Chromium 單一 pending tree 規則一致，避免兩份 commit 競態）。
      6. 背景批次完成後，透過 `CompositorTask::ImageDecodeFinished { token, kind }` 喚醒 `CompositorRunner` → `ProxyImpl::on_image_decode_finished`：比對 `generation` 相符後取出 `PendingCommit`，執行 `host_impl.commit(state)`（自動合併等待期間的新滾輪位移）→ `prepare_tiles_visible()`（全部命中快取，約 0.6 ms；若極端情境下因 128 MiB 預算溢出被逐出，單次直接同步補解，保證嚴格有限終止、永不無窮重試）→ `activate()` → `needs_redraw = true` → 若有 `animated_next_frames` 則發起低優先預解。
    - **生命週期交錯安全**：
      - `SetVisible(false)`（分頁隱藏）：立刻取消在途 `pending_commit` 與 `prepaint` / `checker` 解碼批次，將 `pending_commit.state` 直接 `host_impl.commit(state)` + `activate()`（因已隱藏不會光柵任何 tile，僅保留最新 DOM 狀態與捲動對帳並結算 `break_input_acks_if_hidden()`），解鎖 `main_frame_in_flight`。
      - `ContextLost`：不取消 CPU 圖片解碼（`RasterCache` 屬純 CPU 記憶體，不受 GPU 遺失影響）；等解碼完成後再以新 frame sink 建立 tile。
      - `Shutdown(token)`：取消所有該 local root 的在途解碼，移除 `ProxyImpl` 並記進 `retired`，後續遲到的 `ImageDecodeFinished` 自動丟棄。
  - **非同步 Prepaint 與捲動 `CheckerImaging`**：
    - `prepaint_tiles_chunk()` 掃描下一批離屏 `SOON` tile 前，先收集未命中大圖以 `Prepaint` 優先權派送背景解碼，不阻塞 Compositor；解完通知 `PrepaintDecodeFinished` 後，於下一次閒置 slice 瞬間光柵（約 0.5 ms）。
    - `prepare_tiles_visible_if_scrolled()` 在 `!wait_for_all_pipeline_stages_before_draw` 且 `decode_scheduler.is_async()` 時，對新曝光 tile 以 `skip_uncached_images: true` 光柵：
      - 若 `Played::skipped_images` 非空，該 tile 仍先上傳並顯示（文字與版面立即 60 fps 出圖），但標記 `TileDrawInfo` 為 `incomplete_images: true`（或保留 tile 同時記下待補畫集合），將去重後的缺圖以 `Visible` 優先權送進 `ImageDecodePool`；
      - 該批 `CheckerDecodeFinished` 抵達時，只針對受影響的 tile 重新光柵（此時命中快取；同組 `(image_id, frame_index)` 最多跳過一次，避免 128 MiB 溢出導致無窮重畫）並設 `needs_redraw = true`。
  - **動圖單格低優先權預解**：
    - `renderer` 的 `AnimatedImageController` 新增 `next_active_frames(&self) -> Vec<(u64, u32)>`（僅回傳目前可見、未結束且在視口內動圖的下一格編號）。
    - `FrameView::paint` / `documents.rs` 將此清單放進 `LayerTreeHost::set_animated_next_frames(...)` 隨 `CommitState` 送給 `Compositor`。
    - `ProxyImpl` 在 commit `activate()` 後，對清單中 `active_tree` 對應的 `ImageData`（且尚未在 `RasterCache` 命中）以 `Prepaint` 低優先權送交 `ImageDecodePool` 預解 1 格；分頁隱藏、捲離或下一份 commit 抵達時自動取消過期預解，若新 commit 剛好要的就是正在預解的那一格則透過 in-flight 去重直接銜接。
- **`crates/renderer`、`crates/browser`、`crates/shell`**：
  - `RendererFlags` 新增 `num_image_decode_threads: Option<usize>`（與 `num_raster_threads` / `num_style_threads` 平行，經既有 `ChildInit` 傳遞，零新 IPC 訊息）。
  - `shell/src/main.rs` 解析 `--num-image-decode-threads N`（允許 `0` 以上整數），同步更新 `--help` 與 `docs/testing.md`。
  - `SingleThreadProxy`（Browser UI）固定 `num_image_decode_threads: 0`，維持單執行緒同步，不建背景執行緒。

### 測試

- **單元測試與確定性狀態機測試**：
  - `crates/raster`：`should_decode_async` 門檻、`is_image_ready`（含 mipmap level 與解碼失敗負快取）、`collect_uncached_images`（覆蓋 `DrawImage`、`Tiled` shader、`DrawClipped`、`DrawRecord` 與重複去重）、`skip_uncached_images` 播放保留文字且回報 `skipped_images`。
  - `crates/compositor`：`ImageDecodePool` 優先序插隊（`Visible > Prepaint`）、in-flight 去重與等待者合併、取消旗標 0 µs 跳過、惰性啟動（無任務不建執行緒）、優雅 `Drop`；`ProxyImpl` 搭配 `FakeImageDecodeScheduler` 確定性測試：
    - `PendingCommit` 等待期間 `active_tree` 持續 60 fps 滾輪捲動並於 commit 時精確合併位移；
    - `PendingCommit` 期間 `REGULAR` deadline 內完成命中同一 VSync、超時則續畫 `active_tree`；
    - `PendingCommit` 期間 `SetVisible(false)`、`ContextLost`、`Shutdown`、快取溢出單次退路終止；
    - 捲動 `CheckerImaging` 先出文字後補圖、不無窮重試；
    - 動圖 1 格低優先權預解與下一次 `Commit` in-flight 合併及隱藏取消。
  - `crates/shell`：CLI `--num-image-decode-threads` 參數解析與 `--help` 覆蓋測試；整合測試確認無圖頁不啟動 worker、有動圖頁可正常播放且背景解碼期間滾輪捲動即時回 ack。
- **Mutation test**：每階段針對新增的門檻、去重、優先序、取消、`PendingCommit` 交錯狀態與 `CheckerImaging` 防無窮迴圈守衛建立暫存 mutation spec，跑 `scripts/test.py mutate` 並於收尾時記錄結果至 `progress.md` 後刪除 spec。
- **WPT、Reftest、情境與 Trace 實測**：
  - 跑動圖與圖片相關 WPT（`apng/`、`avif/`、`gif/`、`webp/`）與 `tests/reftests/images/`，確認 `wait_for_all_pipeline_stages_before_draw` 零回歸。
  - 擴充 `tests/scenarios/animated-images.txt` 或新增情境驗證重圖捲動與動圖播放；最後於 release build 以 `MACHOPO_TRACE` 實測 `tesaaenc.avif` 與多圖頁面，驗證 `Compositor` `PrepareTiles` 降至 ~1 ms 且捲動全程不阻塞。

### 分階段

1. **第 1 階段：`raster` 非同步查詢／預解／`CheckerImaging` 播放 ＋ `compositor` `ImageDecodePool` 與 CLI 接線**
   - 實作 `raster` 的 `should_decode_async`、`is_image_ready`、`predecode_image`、`collect_uncached_images` 與 `skip_uncached_images` 播放選項。
   - 實作 `compositor` 的 `ImageDecodePool`、`ImageDecodeScheduler` trait 與 `Arc<RasterCache>`，並將 `--num-image-decode-threads` 貫穿 `shell` / `renderer` / `compositor`（`CompositorHandle` 惰性共用，尚未切換 `ProxyImpl` 狀態機前行為維持不變，便於獨立驗證 pool 與取消／去重語意）。
2. **第 2 階段：`ProxyImpl` `PendingCommit` 非阻塞解碼與非同步 Prepaint**
   - `ProxyImpl` 接入 `PendingCommit` 狀態機、`CompositorTask::ImageDecodeFinished`、生命週期交錯處理（隱藏／`ContextLost`／`Shutdown`／快取溢出單次終止），以及閒置 `PrepaintChunk` 非同步預解。
   - 補齊 `FakeImageDecodeScheduler` 確定性狀態機測試與 mutation test。
3. **第 3 階段：捲動 `CheckerImaging`、動圖 1 格低優先權預解與端對端驗證**
   - `prepare_tiles_visible_if_scrolled()` 接入 `skip_uncached_images` + `incomplete_images` 回補機制。
   - `AnimatedImageController` 輸出 `next_active_frames` 經 `CommitState` 觸發 1 格低優先權預解與 in-flight 合併。
   - 補齊整合測試、情境測試、WPT / reftest、`MACHOPO_TRACE` 實測對照與文件收尾。

## 缺點

- **排程與生命週期狀態變複雜**：`ProxyImpl` 新增 `PendingCommit` 與 `CheckerImaging` 非同步狀態，必須嚴格守住 `SetVisible(false)`、`ContextLost`、`Shutdown`、捲動合併與快取預算溢出的終止不變式。
- **快速甩捲短暫缺圖框**：超車預畫區的大圖會出現數十毫秒的圖片框空白再補齊（與 Chrome 相同取捨：以圖片短暫延遲換取文字與滾輪 60 fps）。
- **背景執行緒與記憶體微幅增加**：僅在含 `>= 8 KiB` 圖片、AVIF 或動圖的 renderer process 惰性建立 1–2 條背景執行緒，且動圖預解最多提前 1 格進入 128 MiB LRU 快取。
- **不處理非圖片重光柵**：純向量超複雜 SVG 或重濾鏡的 Vello CPU 光柵仍在 Compositor 執行，需待未來 `vello_gpu` 解決。

## 理由和其他做法

完整比較見 `details.md`。

- **為何選 `PendingCommit`（1A）而不選完整雙樹（1B）**：實測 9 塊 tile 的 Vello 光柵僅 0.6 ms，真正瓶頸在 10–200 ms 的圖片解碼；1A 零雙倍 `SharedImage` 記憶體風險、不重寫 `SyncedScrollOffset`／`SwapPromise`，且所有 `ImageDecodePool` / `CheckerImaging` 資產在未來 `vello_gpu` 時代 100% 沿用（反倒是 1B 的雙樹 CPU 共享記憶體池調度會在 `vello_gpu` 時代面臨重寫）。
- **為何用純 `std::thread` + `Mutex/Condvar` 而不選 `tokio` 或 `rayon`**：`tokio` 屬非同步 I/O runtime 且不在 renderer/compositor 依賴樹內；`rayon` 針對 fork-join 設計、無優先序插隊與執行前取消，且 `RasterPool` 預設關閉。自管 1–2 條惰性命名 `std::thread` 與 machopo 現有 `FontDecoder` / `CryptoWorker` / `CanvasEncoder` 一致、零新依賴且可注入確定性測試排程器。
- **為何納入捲動 `CheckerImaging`（2A）與動圖 1 格預解（5B）**：`CheckerImaging` 徹底消除長頁快速甩捲卡頓，動圖 1 格低優先權預解透過 `CommitState` 輕量提示僅多約 60 行程式即可複用 in-flight 去重機制，穩住 8–16 ms 動圖 60 fps 並消除重型 AVIF 的 VSync 往返空窗。

## 先例

- **Chromium（`//cc`）**：`SoftwareImageDecodeCache` / `GpuImageDecodeCache` 將解碼與 mipmap 拆成 `ImageDecodeTask` 交由每行程共用的 `CategorizedWorkerPool`（1–4 條優先序可取消執行緒）執行；`CheckerImageTracker` 在捲動時先畫文字與版面、圖片背景解完再補繪，動圖走 Pending Tree 不閃白並低優先預解下一格。machopo 照這套核心分工與快取門檻，唯因光柵本身極快而以 `PendingCommit` 簡化雙樹 tile 記憶體管理。
- **Firefox / WebRender**：背景 `ImageBridge` / decode worker 解碼後上傳紋理，合成器執行緒不阻塞於影像解碼。

## 已決定的事項

以下於 **2026-12-18** 確認：

1. **1A（2026-12-18）：採用 `PendingCommit` 解碼前置（Decode-Before-Commit）而非完整雙樹**。不重複佔用 `tile_memory_limit` / `SharedImage` 配額，零雙樹捲動對帳風險；所有圖片解碼與 `CheckerImaging` 基座於未來 `vello_gpu` 時代皆可直接沿用。
2. **2A（2026-12-18）：非同步 Prepaint 解碼搭配快速甩捲 `CheckerImaging`**。離屏 `SOON` tile 以低優先背景解圖；甩捲超車預畫區時光柵跳過未解碼圖片框、文字與版面 60 fps 先出，圖片解完自動補繪；動圖換格一律走 `PendingCommit` 不閃白。
3. **3A（2026-12-18）：每 renderer process 共用惰性 `ImageDecodePool`（純 `std::thread` + 優先序可取消佇列），預設 `(核心數 / 2).clamp(1, 2)` 條，並提供 `--num-image-decode-threads N`（`0` 為全同步退路，Browser UI 固定 `0`）**。不用 `tokio` 或 `rayon`，零新外部 crate。
4. **4A（2026-12-18）：非同步門檻採「編碼大小 `>= 8 KiB`、或為 AVIF、或為動圖（`frame_index > 0`）」**。小於 8 KiB 的靜態非 AVIF 圖示同步即解，避免無圖／小圖示頁啟動背景執行緒。
5. **5B（2026-12-18）：於第 3 階段納入動圖 1 格低優先權預解**。由 `AnimatedImageController` 透過 `CommitState` 帶出輕量 `animated_next_frames` 提示（不複製 `AnimationInfo` 至 `compositor`），複用 `ImageDecodePool` 的 in-flight 去重與取消機制。
6. **1-1A（2026-12-18）：`ImageDecodeRequest` 攜帶 `MipmapTarget`（`BaseOnly`／`TargetPixels`／`PixelScale`），於背景 worker 一併完成基圖解碼與 `shrunk()` mipmap 計算**；`is_image_ready` 同步檢查對應 mipmap level 是否已填妥，讓 Compositor 端真正達 0 ms 圖片計算。
7. **1-2A（2026-12-18）：佇列依 `(cache_id, image_id, frame_index)` 合併同圖多尺度需求，並於 `collect_uncached_images` 設防禦性掃描上限（單次最多掃描 16,384 個 op／收集 256 張不同未命中圖）**，避免極端病理頁拖慢 Compositor 掃描。
8. **1-3A（2026-12-18）：`--num-image-decode-threads N` 接受 `0` 以上整數（`0`＝全同步退路；未指定時 renderer 預設 `(核心數 / 2).clamp(1, 2)`，Browser UI 固定 `0`），實際執行緒數上限夾為 `16`**。
9. **2-1A（2026-12-18）：`PendingCommit` 進入等待時保留當下 `REGULAR` `commit_deadline`（8 ms）不提前結束**；快圖在 deadline 內解完可直接命中當拍 VSync，慢圖超時照常由 `on_begin_frame_deadline()` 回答 Viz 且滾輪輸入照舊立刻搶佔畫出 60 fps 捲動。
10. **2-2A（2026-12-18）：每個 local root 最多維持 1 批在途 `Prepaint` 解碼（對應當輪最近的 `prepaint_chunk_size()` 塊離屏候選 tile），並以 `prepaint_attempted` 守衛有限終止**，解完後於下一個閒置 slice 光柵該批再推進下一波，隱藏／捲動／新 commit 時取消單一 token。
11. **3-1A（2026-12-18）：`CheckerImaging` 逐 `Tile` 記錄 `incomplete_images: bool`，搭配 `ProxyImpl` 單一 `pending_checker` 批次與 `checker_attempted`（上限 4,096）**；快速甩捲跳過未命中大圖後以 `Visible` 優先權送解，解完時僅清除目前可見範圍內 `incomplete_images == true` 的 tile 並重畫，捲離區域留待捲回自然重畫，已嘗試過或超上限者退回同步確保單輪終止。
12. **3-2A（2026-12-18）：動圖 1 格低優先權預解（`animated_next_frames`）每次 commit 最多預解前 8 張視口內活躍動圖的下一格，以獨立可取消槽位 `pending_animated_prefetch` 排入 `Prepaint` 優先權**（不與離屏 `pending_prepaint` 互卡）；下個 commit 抵達時先排新 `Visible` 再取消舊預解，直接複用 `ImageDecodePool` in-flight 去重與提權。

## 待決定

無（所有階段的設計決定均已確認）。

## 之後的可能

- **加速純 Rust AV1 解碼**：升級 `heifer`（SIMD／多執行緒 tile 解碼）或視需求評估可選的加速後端，進一步突破高解析度 AVIF 動圖的單格 CPU 算力上限。
- **`vello_gpu` GPU 光柵與 GPU 紋理上傳整合**：待 GPU 光柵落地後，`ImageDecodePool` 解出的 RGBA8 像素可直接非同步上傳成 GPU 紋理，與 `vello_gpu` 管線銜接。
- **圖片解碼預算依系統記憶體壓力動態縮放**：目前 `RasterCache` 固定 128 MiB LRU，後續可串接跨行程記憶體壓力通知。

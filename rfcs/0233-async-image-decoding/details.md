# RFC 0233 的細節：非同步背景圖片解碼與非阻塞合成

這份是 `README.md` 的補充，放支撐它的實測紀錄、執行緒模型比較、狀態轉移細節與和其他實作的對照。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 實測基線（2026-12-18，Windows 11，release build）

以 `codecalamity.com` 實頁中的高解析度動圖 `tesaaenc.avif`（1080×1080、707 格、60 fps AV1 `.avis`，顯示尺寸 540×540，涵蓋 9 塊 256×256 tile）在 `target/release/machopo.exe` 播放 5 秒，透過 `MACHOPO_TRACE` 記錄（commit `68dc9960`，已套用單格繪製背壓與 `skip_frame()`）：

| 執行緒 / Span | 次數 | 總耗時 | 中位數 | 最大值 | 觀察 |
| --- | ---: | ---: | ---: | ---: | --- |
| `CrRendererMain` `ProxyMain::BeginMainFrame` | 118 | 15.4 ms | 0.1 ms | 0.5 ms | 主執行緒幾乎完全閒置 |
| `Compositor` `TileManager::PrepareTiles` | 118 | 3,843.5 ms | 28.6 ms | 148.8 ms | 佔用 Compositor 超過 76% 的 5 秒窗口 |
| `Compositor` `raster::scene`（含圖片解碼＋mipmap） | 1,062 | 3,751.5 ms | 0.0 ms | 148.0 ms | 97.6% 時間集中在該圖首塊 tile 解碼 |
| `Compositor` `raster::render`（Vello CPU 光柵） | 1,062 | 72.7 ms | 0.1 ms | 0.6 ms | 每幀 9 塊 tile 合計僅 ~0.6 ms |
| `Compositor` `TileManager::UploadTile` | 1,059 | 11.1 ms | 0.0 ms | 0.3 ms | 共享記憶體上傳極快 |

逐格 `PrepareTiles` 耗時呈現 AV1 金字塔 GOP 週期（葉 B 格 ~29–34 ms、show_existing_frame ~7–10 ms、Alt-Ref 階層 49–148.8 ms）：
- 只要解碼仍同步綁在 `Compositor` thread 上，每次 30–148.8 ms 的解碼都會同步凍結該 renderer 的滾輪捲動、輸入分派與合成動畫。
- 相反地，把解碼移至背景執行緒後，9 塊 tile 剩餘的 `raster::render` + `UploadTile` 總計不到 1 ms，完全落在 16.67 ms（60 fps）預算之內。

## 實作後實測對照（2026-12-18，Windows 11，release build）

以相同條件（`tesaaenc.avif` 540×540 顯示、5 秒窗口、`target/release/machopo.exe` 預設非同步解碼 2 條 `ImageDecodeWorker`）透過 `MACHOPO_TRACE` 量測：

| 指標（5 秒窗口） | 修改前（基線 `68dc9960`） | 修改後（RFC 0233 完成） | 變化 |
| --- | ---: | ---: | ---: |
| `Compositor` `TileManager::PrepareTiles` 總耗時 | 3,843.5 ms（佔 76.9%） | **88.0 ms**（佔 1.8%） | **−97.7%（↓ 43.7×）** |
| `Compositor` `TileManager::PrepareTiles` 中位數 | 28.6 ms | **0.6 ms** | **↓ 47.7×** |
| `Compositor` `TileManager::PrepareTiles` 最大值 | 148.8 ms | **1.7 ms** | **↓ 87.5×** |
| `Compositor` `raster::scene` 總耗時 / 最大值 | 3,751.5 ms / 148.0 ms | **2.0 ms / 0.0 ms** | **↓ 1,875×** |
| 5 秒實際送出動畫影格數（`SubmitCompositorFrame`） | 118 格 | **131 格** | **+11.0%** |
| `ImageDecodeWorker1` + `ImageDecodeWorker2` | （無） | 66＋66＝132 格（總 3,958.7 ms） | 100% 移出 `Compositor`，零重複解碼 |

## 背景執行緒模型比較

| 方案 | 優點 | 缺點 | 結論 |
| --- | --- | --- | --- |
| `tokio` | 成熟非同步生態 | 屬非同步 I/O runtime，CPU 解碼仍需 `spawn_blocking`；`compositor`/`renderer` 目前刻意不依賴 `tokio` | 不選 |
| `rayon`（重用 `RasterPool`） | `compositor` 已有依賴 | `RasterPool` 預設 `--num-raster-threads 1` 不開執行緒；缺優先序插隊與執行前取消；設計給 fork-join 資料平行 | 不選 |
| 第三方小型執行緒池 crate（`blocking` / `threadpool` / `smol`） | 少寫幾十行 boilerplate | 多一筆第三方依賴；仍無優先序插隊、世代取消與測試確定性步進 | 不選 |
| 純 `std::thread` + `Mutex<DecodeQueue> + Condvar`（`ImageDecodePool`） | 零新依賴；惰性啟動（無圖頁 0 執行緒）；原生支援 `Visible > Prepaint` 插隊、in-flight 去重、0 µs 開解前取消、固定命名 `ImageDecodeWorker1..N` 供 trace 檢視與可注入測試排程器 | 需自行維護約 80–120 行佇列與優雅關閉邏輯 | **採用（3A）** |

## `ProxyImpl` 狀態轉移與不變式

### `PendingCommit` 生命週期

1. **進入條件**：`ProxyImpl::commit_at(state, now)` 收到 commit，且 `!wait_for_all_pipeline_stages_before_draw && visible && decode_scheduler.is_async()`，且可見區域掃出至少 1 張符合 `should_decode_async` 且 `!is_image_ready` 的圖片。
2. **等待期間不變式**：
   - `self.pending_commit.is_some()` 為真時，`starts_main_frame` 必須為 `false`（同一個 local root 一次最多一個在途主幀／待解 commit，杜絕雙 commit 競態）。
   - `self.host_impl.active_tree` 及其所有 tile、`SyncedScrollOffset`、`container_scrolls`、`InputHandler` 與已排入的 `active` `SwapPromise` 均保持原狀，持續以 60 fps 服務滾輪捲動與 `BeginFrame`。
   - 若進入時 `self.commit_deadline.is_some()`，不立即取消該 deadline：快圖若在 8 ms 內完成可命中當拍 VSync；逾時則由 `on_begin_frame_deadline()` 回答 Viz，不阻塞後續 `BeginFrame`。
3. **完成路徑（`on_image_decode_finished`）**：
   - 比對 `generation` 與 `self.pending_commit` 的世代相符才動作（過期通知直接忽略）。
   - 取出 `PendingCommit` 執行 `host_impl.commit(state)` → `prepare_tiles_visible()` → `activate()` → `needs_redraw = true` → `finish_begin_frame()` → `update_needs_begin_frame()`。
   - **有限終止保證**：同一個 `PendingCommit` 絕不因 128 MiB LRU 預算溢出而被迫重入非同步解碼迴圈；批次完成後無條件執行 commit 與光柵（任何途中被逐出的極端項目由當次光柵單次同步補解）。
4. **交錯邊界**：
   - **`SetVisible(false)`**：取消 `pending_commit` 批次取消旗標，立即對 `pending_commit.state` 呼叫 `host_impl.commit(state)` + `activate()`（隱藏狀態下 `tile_memory_limits` 為 0，不分配任何 tile），呼叫 `break_input_acks_if_hidden()`，解鎖主幀管線。
   - **`ContextLost`**：僅釋放 GPU tile 資源，不取消正在解碼至 CPU `RasterCache` 的 `PendingCommit`。
   - **`Shutdown(token)`**：取消所有在途批次，銷毀 `ProxyImpl` 並加入 `CompositorRunner::retired`，遲到完成通知靜默丟棄。

### 捲動 `CheckerImaging` 狀態轉移

1. 僅在 `!wait_for_all_pipeline_stages_before_draw && decode_scheduler.is_async()` 的 `prepare_tiles_visible_if_scrolled()` 啟用 `skip_uncached_images: true`。
2. 每個 tile 播放完畢後：
   - 若 `skipped_images` 為空：正常標記為完成 tile。
   - 若 `skipped_images` 非空且該 `(image_id, frame_index)` 尚未在此 `active_tree` 世代嘗試過 `CheckerImaging` 同步退路：照常上傳已繪出的文字／版面像素（60 fps 不掉幀），將該 tile 標為 `incomplete_images = true`，並將去重後的缺圖以 `Visible` 優先權送進 `ImageDecodePool`（記錄於 `active_checker_attempted` 避免 128 MiB 快取溢出時無限重畫）。
3. `CheckerDecodeFinished` 抵達時：將 `incomplete_images == true` 的可見 tile 清除快取狀態、以 `skip_uncached_images: false`（對已嘗試過者強制完成）重畫並設 `needs_redraw = true`。

### 動圖 1 格預解與 In-Flight 去重

1. `AnimatedImageController::next_active_frames()` 只對 `visible && in_viewport && !finished` 的動圖回傳 `(image_id, next_frame_index)`；若下一格已進入最後一次循環的終點後不再預解。
2. `ProxyImpl` 於 `activate()` 後，查找 `active_tree` 可見圖層對應的 `ImageData`（共用相同 `Arc<bytes>`），以 `frame_index = next_frame_index` 建構輕量 `ImageDecodeRequest`，若 `!is_image_ready` 則以 `Prepaint` 優先權提交。
3. 若主執行緒在預解尚未完成時送來下一格 `CommitState`，`ImageDecodePool` 依 `(cache_id, image_id, frame_index)` 命中既有 in-flight 條目：
   - 若尚在 `Prepaint` 佇列等待，直接提權搬至 `Visible` 佇列；
   - 若已由 worker 執行中，直接將新 `PendingCommit` 等待者掛載至該條目，完成時立即觸發通知，零重複解碼與鎖競爭。

## 和 Chromium 的逐項對照

| 項目 | Chromium（`//cc`） | machopo（本 RFC） |
| --- | --- | --- |
| 圖片解碼快取 | `SoftwareImageDecodeCache` / `GpuImageDecodeCache`（128 MiB） | `raster::RasterCache`（128 MiB LRU + mipmap + 16 組動圖順序解碼器） |
| 解碼執行緒池 | `CategorizedWorkerPool`（每行程 1–4 條優先序＋可取消執行緒） | `compositor::ImageDecodePool`（每行程惰性 `(cores/2).clamp(1, 2)` 條，優先序＋可取消＋in-flight 去重） |
| Commit 等待機制 | 完整 `pending_tree` + `TileManager` 非同步光柵 | `ProxyImpl::pending_commit` 解碼前置（光柵 < 1 ms 同步，不重複佔用 tile 記憶體） |
| 捲動缺圖策略 | `CheckerImageTracker`（`kMinImageSizeToChecker` 門檻） | `skip_uncached_images` + `incomplete_images` 回補（`>= 8 KiB` / AVIF 門檻，動圖走 `PendingCommit`） |
| 動圖預解 | `cc::ImageAnimationController` 驅動低優先預解 | `AnimatedImageController` 透過 `CommitState` 送 1 格提示，由 `Compositor` 發起低優先預解 |

## 參考資料

- Chromium `cc/tiles/software_image_decode_cache.cc`、`cc/tiles/checker_image_tracker.cc`、`cc/raster/categorized_worker_pool.cc`
- 本 repo 既有實作：`crates/compositor/src/proxy_impl.rs`、`crates/compositor/src/layer_tree_host_impl.rs`、`crates/raster/src/vello_backend.rs`、`crates/renderer/src/animated_images.rs`

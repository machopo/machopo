# RFC 0233 的進度：非同步背景圖片解碼與非阻塞合成

開始日期：2026-12-18

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`raster` 非同步查詢／預解／`CheckerImaging` 播放選項 ＋ `compositor` `ImageDecodePool` 與 CLI 接線 | ✅ 完成 | 2026-12-18 |
| 第 2 階段：`ProxyImpl` `PendingCommit` 非阻塞解碼與非同步 Prepaint | ✅ 完成 | 2026-12-18 |
| 第 3 階段：捲動 `CheckerImaging`、動圖 1 格低優先權預解與端對端驗證 | ✅ 完成 | 2026-12-18 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `raster` 非同步門檻（`>= 8 KiB`／AVIF／動圖非首格，排除已解碼 canvas 快照） | `cargo test -p raster --lib should_decode_async_thresholds_formats_and_animation_frames` |
| `raster` `is_image_ready`（含 mipmap level 與損毀圖負快取）與 `predecode_image` | `cargo test -p raster --lib predecode_image_populates_base_mipmap_and_negative_cache` |
| `raster` `collect_uncached_images`（CTM 縮放、`Tiled` shader、`DrawClipped`、`DrawRecord`、去重合併與上限） | `cargo test -p raster --lib collect_uncached_images_handles_transforms_tiled_records_and_dedup` |
| `raster` `PlaybackOptions::skip_uncached_images` 保留非圖片內容並回報缺圖 | `cargo test -p raster --lib playback_skip_uncached_images_draws_non_image_ops_and_reports_skipped` |
| `compositor` `ImageDecodePool` 惰性啟動、`0` 同步退路、上限夾制、優先序插隊／提權、去重與 0 µs 取消 | `cargo test -p compositor --lib image_decode_pool::tests`、`cargo test -p compositor --lib two_local_roots_share_one_lazy_raster_pool` |
| `--num-image-decode-threads` CLI 解析、`0` 退路與 `--help` 覆蓋 | `cargo test -p shell --bin machopo` |
| `ProxyImpl` `PendingCommit` 非阻塞解碼（60 fps 捲動＋位移合併、deadline 內外、隱藏／`ContextLost`／快取溢出／`Drop`、`wait_for_all` 同步） | `cargo test -p compositor --lib proxy_impl::tests::pending_commit_` |
| `ProxyImpl` 非同步 `PrepaintChunk` 預解、`can_prepaint` 閘門、捲動取消與 `prepaint_attempted` 終止守衛 | `cargo test -p compositor --lib proxy_impl::tests::async_prepaint_` |
| 執行緒端對端 `CompositorHandle::spawn` 惰性啟動 `ImageDecodePool` 並完成圖片解碼出圖 | `cargo test -p compositor --lib proxy_main::tests::async_image_decode_pool_decodes_visible_and_prepaint_images_on_worker_thread` |
| `raster::collect_uncached_images_for_frames` 覆寫影格並保留精確 `MipmapTarget` | `cargo test -p raster --lib collect_uncached_images_for_frames_overrides_frame_and_preserves_mipmap_target` |
| 捲動 `CheckerImaging` 立即 60 fps 出圖、`incomplete_images` 補繪、捲離不白重畫、捲回補繪與快取溢出單輪終止 | `cargo test -p compositor --lib proxy_impl::tests::scroll_checker_imaging_` |
| 動圖 1 格低優先權預解（獨立槽位不卡 prepaint、命中同步激活、未完提權取消）與 `AnimatedImageController::next_active_frames`（循環／終止／隱藏／上限 8） | `cargo test -p compositor --lib proxy_impl::tests::animated_next_frame_prefetch_`、`cargo test -p renderer --lib animated_images::tests::next_active_frames_` |
| 視窗模式端對端非同步解碼＋滾輪捲動＋動圖播放 | `cargo test -p shell --test it images::windowed_async_image_decoding_scrolls_and_animates_without_stalling` |
| 動圖與圖片 WPT、reftest、情境與 release `MACHOPO_TRACE` 實測對照 | `python3 scripts/test.py scenarios animated-images`、`reftest images`、`wpt apng avif gif`、`tesaaenc.avif` 5 s release trace |

## 做過的檢查

### 第 1 階段（2026-12-18，Windows 11）

- **新測試**：`raster` 新增 4 項單元測試（120 通過），`compositor` 新增 5 項 `image_decode_pool` 單元測試並擴充 `two_local_roots_share_one_lazy_raster_pool` 確認無圖頁不啟動解碼執行緒（222 通過），`shell` 擴充 `--num-image-decode-threads` 與 `--help` 測試（17 通過）。
- **Mutation test**（第 1 階段暫存 spec，收尾已刪，**13 / 13 捕獲**）：
  - 初輪 12/13 捕獲，漏掉的 `should_decode_async_ignores_decoded_snapshot` 揭露原測試 canvas 快照僅 16×16（1 KiB < 8 KiB）；將快照加大至 64×64（16 KiB）後重跑即捕獲。
  - 涵蓋：`should_decode_async` 四條分支、`is_image_ready` mipmap 與負快取、`collect_uncached_images` `Tiled`／`DrawRecord`、`playback_skip_uncached_images`、`ImageDecodePool` 上限夾制／`Visible > Prepaint` 優先序／取消跳過解碼、以及 `--num-image-decode-threads=0` CLI 解析。
- **發現並修正的問題**：初版在 `raster` 新增全域 `static CACHE_IDS` 被 `scripts/sanity.py boundary` 攔下（單行程模式下跨 renderer 不得共用靜態計數）；改以 `Arc::as_ptr(&cache).addr()`（`InFlightEntry` 持有強參照保證存活期間位址唯一，純 safe、零全域狀態）解決。
- **不穩定的測試（既有、與本階段無關）**：首輪 `cargo test --workspace` 在 `crates/blob_storage/tests/it/main.rs` 偶發 `room_for_a_blob_still_to_come_is_charged_before_it_comes` 一次（背景 reader task 尚未釋放 lease clone）；重跑全量通過。
- **全量驗證**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、全部 8 項 `scripts/sanity.py`（含 714 份文件檢查）、`cargo test --workspace`（71 套件、8,153 通過、0 失敗、3 忽略）。

### 第 2 階段（2026-12-18，Windows 11）

- **新測試**：`compositor` 新增 4 項 `ProxyImpl` 確定性狀態機測試（注入 `FakeImageDecodeScheduler`）與 1 項 `ProxyMain` 實執行緒端對端測試（227 通過），並同步更新 `docs/architecture.md` 執行緒表（新增 `ImageDecodeWorker1` 起與更新 `Compositor` 說明）。
- **Mutation test**（第 2 階段暫存 spec，收尾已刪，**13 / 13 捕獲**）：
  - 初輪 6/7 停在 `proxy_can_prepaint_ignores_pending_commit`（原斷言寫在 `commit_deadline` 到期前，當時 `begin_frame_pending` 已為 `true`）；補上 `on_begin_frame_deadline()` 之後的 `assert!(!s.proxy.can_prepaint())` 後重跑 13/13 全部捕獲。
  - 涵蓋：`PendingCommit` 禁止啟動第二個主幀、`wait_for_all` 強制同步、`SetVisible(false)` 取消與解鎖、過期 `PendingCommit`／`Prepaint` generation 忽略、`can_prepaint` 雙閘門、`prepaint_attempted` 終止守衛、`did_scroll` 取消預畫、`Drop` 取消解碼、程式化捲動至未光柵 tile 仍掃描與延遲預畫時正確回報 `tile_memory`。
- **發現並修正的問題**：
  - `collect_uncached_visible_images` 初版僅用 `rasters_like` 略過未改動的圖層，若主執行緒以 `scrollTo` 捲進尚未光柵的新區域會漏掃；改為額外檢查 `prev_layer.tiling.tiles_in(vis_rect)` 是否已全部 resident（O(1) 可見 tile 查找）。
  - `proxy_main.rs` 通知閉包原本加了 `#[expect(clippy::let_underscore_must_use)]`，被 `scripts/sanity.py boundary` 攔下；改為處理 `Err` 記錄 `tracing::debug!` 零新增債務。
- **不穩定的測試（既有、與本階段無關）**：滿核跑 `cargo test --workspace` 時 `crates/shell/tests/it/automation_pipe.rs` 的 `discovery_tells_of_the_tabs`（Windows 200 ms `GONE_EXIT_WAIT`）與 `the_profiler_samples_the_pages_script`（V8 profiler 取樣延遲 5.26 ms vs 5.12 ms）因 CPU 飽和觸發逾時；單跑與 `--test-threads=4` 全量跑皆 100% 通過。
- **全量驗證**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、全部 8 項 `scripts/sanity.py`（含 714 份文件檢查）、`cargo test --workspace -- --test-threads=4`（71 套件、8,158 通過、0 失敗、3 忽略）。

### 第 3 階段（2026-12-18，Windows 11）

- **新測試**：
  - `raster` 新增 `collect_uncached_images_for_frames_overrides_frame_and_preserves_mipmap_target`（121 通過）。
  - `compositor` 新增 `scroll_checker_imaging_draws_non_image_at_60fps_fills_in_and_bounds_eviction` 與 `animated_next_frame_prefetch_predecodes_at_prepaint_priority_and_dedups_with_next_commit`（229 通過）。
  - `renderer` 新增 `next_active_frames_tracks_viewport_order_loop_wrap_final_loop_visibility_and_cap`（317 通過）。
  - `shell` 新增視窗非阻塞端對端整合測試 `images::windowed_async_image_decoding_scrolls_and_animates_without_stalling`（`wait_for_all_pipeline_stages_before_draw = false`、`num_image_decode_threads = Some(2)`）。
- **Mutation test**（第 3 階段暫存 spec，收尾已刪，**14 / 14 捕獲**，三階段合計 **40 / 40 捕獲**）：
  - 初輪 11/14 捕獲，抓出 3 處測試斷言盲點（補繪後需驗證 `resident_tiles` 恢復、需讓層高足夠使 `needs_prepaint()` 為真才驗證 `pending_checker` 閘門、以及需單獨測 `RepetitionCount::Finite(0)` 的 `AnimationTrack::next_frame()`）；補齊後全數捕獲。
- **情境、Reftest 與 WPT**：
  - `python3 scripts/test.py scenarios animated-images`：**1/1 通過**。
  - `python3 scripts/test.py reftest images`：**15/15 通過**（0 unexpected）。
  - `python3 scripts/test.py wpt --no-build apng avif gif`：**6/6 通過**（5 tests、1 subtest，0 unexpected）。
- **Release `MACHOPO_TRACE` 實測**（`tesaaenc.avif` 1080×1080 60 fps AV1 `.avis`，540×540 顯示，5 秒窗口，詳細表見 `details.md`）：
  - `Compositor` `TileManager::PrepareTiles`：總耗時 **3,843.5 ms → 88.0 ms**（−97.7%）、中位數 **28.6 ms → 0.6 ms**、最大值 **148.8 ms → 1.7 ms**（↓ 87.5×）；
  - `Compositor` `raster::scene`：總耗時 **3,751.5 ms → 2.0 ms**（max **148.0 ms → 0.0 ms**）；
  - 5 秒實際送出動畫影格數由 118 格提升至 **131 格**（+11.0%），`ImageDecodeWorker1..2` 合計解 132 格（66＋66）、零重複解碼。
- **收尾文件與全量驗證**：更新 `docs/architecture.md`、`docs/limitations.md`、`rfcs/0233-async-image-decoding/{README.md,details.md,progress.md}` 與 `rfcs/README.md`，刪除暫存 `mutants-stage*.toml`；`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、全部 8 項 `scripts/sanity.py`（714 份文件）與 `cargo test --workspace -- --test-threads=4`（**71 套件、8,163 通過、0 失敗、3 忽略**）全數通過。

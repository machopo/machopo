# RFC 0151 的進度：Resize 視覺同步（`SurfaceRange`、4 幀 Deadline 與父端 `ParentLocalSurfaceIdAllocator`）

<!-- 排程（開始實作）時複製進 RFC 的資料夾。怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-02。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. `protocol::viz` + `viz` 核心底座：`SurfaceRange`、`ParentLocalSurfaceIdAllocator`、`CompositorFrameMetadata`（`activation_dependencies`／`deadline_in_frames`／`gutter_color`）與 `check()`／`SinkAuth` 驗權；`SurfaceManager` 每 sink 有界 `active`（上限 4）＋單一 `pending`（繼承剩餘 deadline）；`SurfaceDependencyTracker`（4 幀＋無 `BeginFrame` 喚醒＋提早解鎖）；`SurfaceAggregator`／`HitTestAggregator` 共用 `resolve_surface_range()` 與 `SurfaceId` 鍵值、`EmitGutterQuadsIfNecessary`；`on_frame_token` 對齊 activation 與 root pending 延後重繪 | 還沒開始 | |
| 2. `compositor` + `paint` + `shell` 頂層視窗同步與 `headless.rs`：`SurfaceLayer` 改用 `SurfaceRange` + `deadline_in_frames`、`LayerTreeHostImpl` 產出依賴與 `gutter_color`；`paint` 擷取 `canvas_background` 傳遞為 `gutter_color`；`BrowserView`／`WebContents` 頂層統一 allocator 與 `SurfaceRange`；`headless.rs` 真實 16.67 ms 逾時推進與 activated `drawn_token` | 還沒開始 | |
| 3. 父端 `ParentLocalSurfaceIdAllocator` + OOPIF 零閃動 + 驗收收尾：父 renderer 於 `PrePaint → Paint` 推進子 `LocalSurfaceId`、離屏節流免依賴、Browser 驗 token／單調性直轉不再回推 `SetRemoteFrameSurface`、DSF 父→子逐層下推、`speculative` 並存、簡化 `request_visual_state` 補波；雙模式像素測試與 headless／`--window` 情境驗收、mutation test、更新 `docs/limitations.md` 與 `docs/architecture.md` | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

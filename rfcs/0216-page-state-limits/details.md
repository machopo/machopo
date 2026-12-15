# RFC 0216 細節：100× 長 URL 放大分析、現況盤點與三家對照

本份記錄 2026-12-15 在 `main`（RFC 0211 與 RFC 0214 之後）實查程式碼所得的精算、現況欄位清單與瀏覽器對照，支撐 [`README.md`](README.md)。

## 1. 長 URL 導致 Browser RSS 放大約 100× 的完整精算

[RFC 0203 的 details.md](../0203-process-boundary-roadmap/details.md) 實測設定 `location.hash` 為 1 / 4 / 16 MiB 時，Browser RSS 分別成長 **116 / 427 / 1,557 MiB**（約 100 倍）。

### 為什麼 `--remote-debugging-pipe --headless` 也會發生

`crates/shell/src/windowless.rs` 在沒有平台視窗時仍建立完整的 `BrowserWindow` → `BrowserView` → `Chrome`（`ViewTree<BrowserUi>`，含 `Omnibox` 與 `TabStrip`）。每次 `BrowserView::on_renderer_message_for_root` 處理完 `RendererHostMsg::DidCommitSameDocumentNavigation` 後，立即呼叫 `self.sync_ui()` 與 `self.update()`，同步將整段無空白 URL 送進 `Omnibox::paint()` → `SingleLineEditor::refresh_layout()` → `text::shape_line()` → HarfRust 塑形並錄進 `DisplayItemList`。

### 每字元記憶體開銷拆解（16 MiB ASCII `location.hash`，無空白視為單字，`next_power_of_two(L) = 2N`）

| 項目 | 程式碼位置與結構 | 每字元 | 16 MiB 實耗 | 留存特性 |
| --- | --- | ---: | ---: | --- |
| `ShapeContext.buffer`（`harfrust::Buffer`） | `crates/text/src/shape/mod.rs`：`info: Vec<GlyphInfo>`（20 B）+ `pos: Vec<GlyphPosition>`（20 B） | 40 B | 640 MiB | 永久留存（`clear()` 不 shrink capacity，掛在 `Chrome` 的 `TextContexts`） |
| `ShapeContext.word_scratch.glyphs` | `crates/text/src/shape/mod.rs`：`Vec<GlyphRecord>`（8 B），未預先 `reserve`，倍增至 `2N` | 16 B | 256 MiB | 永久留存（`clear()` 不 shrink） |
| `Arc<ShapedText>` | `crates/text/src/shape/mod.rs`（`GlyphRecord` 8 B）+ `crates/text/src/analysis/mod.rs`（`CharFlags` 1 B） | 9 B | 144 MiB | 永久留存於 `Omnibox.editor.line` 與 `ShapeCache`（`crates/text/src/shape/cache.rs` 的 `keep()` 在 `entry.chars > CHARACTERS`（524,288）時只將舊項移到 `older` 並照樣插入該筆巨量 `Entry`） |
| `DisplayItemList`（`PaintOp::DrawGlyphs`） | `crates/ui/src/text.rs`、`crates/compositor_paint/src/lib.rs`（每 16,383 bytes 切 run）：`glyphs: Arc<[u16]>`（2 B）+ `positions: Arc<[PointF]>`（8 B） | 10 B | 160 MiB | 永久留存於 `Omnibox` 的 `ViewTree` 繪製快取 |
| 10 份常駐 URL 字串拷貝 | `FrameTreeNode.url`、`WebContents.committed_url`、`NavigationController` 條目 `url`、`AutomationSession.committed`、`Chrome.state.url`、`ViewTree` `OmniboxProps`、`Omnibox.url`、`SingleLineEditor.text`、`ShapedLine.text`、`ShapeCache Entry.text` | 10 B | 160 MiB | 永久留存 |
| 暫態 `to_gfx_runs` 峰值 | `crates/text/src/line.rs` 先建 `Vec<u16>` + `Vec<PointF>` 再轉 `Arc` | 10 B | 160 MiB | 釋放後留於 allocator RSS |
| 暫態 IPC／CDP 緩衝 | IPC 接收緩衝、`DidCommitSameDocumentNavigation`、`NavigatedWithinDocument` JSON | ~2–4 B | ~32–64 MiB | 暫態峰值 |
| **合計** | 常駐 85 B/char（1,360 MiB）+ 暫態峰值 ~12–14 B/char（~192–224 MiB） | **~97–99 B** | **~1,552–1,584 MiB** | 與實測 1,557 MiB 幾乎完全吻合 |

### 次級放大點

- **無 `<title>` 時 `TabStrip` 二次塑形**：`crates/shell/src/browser_view.rs` 的 `tab_title()` 於標題為空時回退至 `last_committed_url()`，交給 `TabStrip` 以 12 px 塑形（`Omnibox` 為 14 px，`ShapeCache` miss），額外再加約 23 B/char（16 MiB 約 +368 MiB）。
- **視窗模式 focus 網址列**：`crates/ui/src/text_editor.rs` 的 `SingleLineEditor::cursor_geometry` 呼叫 `build_visual_cells`，建未預先 `reserve` 的 `Vec<VisualCell>`（每項 32 B，倍增至 `2L × 32` = +64 B/char）。

## 2. 本 RFC 涵蓋的 `legacy_unbounded` 欄位盤點

截至 2026-12-15，`scripts/sanity.py` 的 `PROTOCOL_LEGACY_UNBOUNDED` 在與 A2 相關的三個檔案計數為：`renderer.rs: 135`、`network.rs: 33`、`websocket.rs: 9`。本 RFC 預計遷移下列欄位：

| 群組 | 檔案與欄位 | 目標有界型別 | 階段 |
| --- | --- | --- | --- |
| URL（導覽／視窗／Cookie／Blob／子資源請求／WebSocket） | `renderer.rs`：`CommitNavigation.url`、`CommitSameDocumentNavigation.url`、`BeginNavigationKind::To.url`、`DidCommitNavigation.url`、`DidCommitSameDocumentNavigation.url`、`DidOpenDocumentInputStream.url`、`OpenUrl.url`、`CreateNewWindow.url`、`ConnectSharedWorker.url`、`RegisterBlobUrl.url`、`RevokeBlobUrl.url`、`GetCookies.url`、`SetCookie.url`、`CookiesEnabled.url`、`DidFinishLoad.failed_subresources`；`network.rs`：`ResourceRequest.url`；`websocket.rs`：`WebSocketHostRequest::Open.url` | `BoundedString<MAX_URL_BYTES>`（2 MiB）與有界清單 | 第 1 階段 |
| `history.state` 與 blobs | `renderer.rs`：`DidCommitSameDocumentNavigation.{state, blobs}`、`HistoryEntryParams.{state, blobs}` | `Option<BoundedBigBuffer<{ 16 << 20 }>>`、`BoundedVec<SerializedBlob, 1024>` | 第 2 階段 |
| `document.title` | `renderer.rs`：`RendererHostMsg::UpdateTitle` | `BoundedString<12288>`（4,096 UTF-16 code units） | 第 2 階段 |
| `window.name`／`<iframe name>` | `renderer.rs`：`DidChangeName.name`、`DidCreateChildFrame.name`、`FrameReplicationState.name`、`CreateNewWindow.name`、`CommitNavigation.frame_name` | `BoundedString<65536>`（64 KiB） | 第 3 階段 |
| `<iframe srcdoc>` | `renderer.rs`：`DidChangeSrcDoc.srcdoc` | `BoundedBigBuffer<{ 16 << 20 }>`（16 MiB） | 第 3 階段 |
| Web Storage | `renderer.rs`：`StorageChange::{Set { key, value }, Remove { key }}`、`StorageAreaChanged.{change, old_value, url}`、`StorageAreaChangeFailed.{key, value}`、`ChangeStorage.{change, url}` | `BoundedString<MAX_STORAGE_ENTRY_UTF8_BYTES>` 與 `BoundedUrl` | 第 3 階段 |

註：`ResponseHead.{url, effective_referrer, permanent_redirect_url}`、`RedirectInfo.new_url` 與 `SharedWorkerInit.{request_url, url}` 因與並行中的 B1（[RFC 0215](../0215-subresource-response-bodies/README.md)）路徑重疊，留待 B1 合併後收口；`ResourceRequest.referrer` 歸 A4。

## 3. 各項目現況問題摘要

- **Session History 剪枝連動點**：
  1. `crates/shell/src/automation_session.rs` 的 `Page.getNavigationHistory`／`Page.navigateToHistoryEntry` 直接用 `entries` 陣列索引當 `entry.id`；剪枝後必須改公開 `NavigationController` 內部已有的穩定 `Entry.id`。
  2. `crates/browser/src/navigation_controller.rs` 的 `pending: BTreeMap<u64, Pending>` 內存 `NavigationType::HistoryIndex(usize)`，剪枝前端 `k` 筆時需同步減 `k`（`< k` 者取消）。
  3. `crates/dom/src/history.rs`（`SessionHistory::after_new_entries`）與 `crates/renderer/src/render_thread.rs`（`OwnHistoryEntries`）本地累加無上限，需同步套用 50 筆上限並以 `SetHistoryOffsetAndLength` 校正。
- **130 MiB `<iframe name>` 誤殺機制**：
  - `crates/dom_api/src/frame.rs` 先發 `DidCreateChildFrame`（130 MiB 超過 `ipc::core::frame::MAX_PAYLOAD_LEN = 128 MiB`，控制通道拒收並靜默丟棄），緊接著對同一個 `LocalFrameToken` 發送 `DidChangeSrcDoc`，Browser 查無此 token 觸發 `BadMessageReason::SrcdocOfUnknownFrame`。
- **`localStorage` 批次連鎖限速問題**：
  - `crates/browser/src/dom_storage.rs` 的 `Batch { changes: Vec<StorageChange>, due }` 不合併同 key 寫入且 `changed == false` 仍入批次；`commit()` 累加未合併的所有 `storage_quota_for` 到 `rate.bytes`，寫同 key 100 次 × 1 MiB 會把下一次 `commit_delay` 推成 `3600 × 100 / 10 = 36,000 s`（10 小時），造成後續寫入全數積壓在記憶體中。
- **`BlockedPopup` 現況**：
  - `crates/browser/src/web_contents.rs` 最多保留 `MAX_BLOCKED_POPUPS = 25` 筆，每筆原樣 `post_data.cloned()`（單筆合法上限 64 MiB，合計最壞 1.6 GiB），並同時留兩份無上限 URL（`display_url` 與 `open_params.url`）。

## 4. 各瀏覽器的做法對照

引用並延伸 [RFC 0203 的 details.md](../0203-process-boundary-roadmap/details.md) 的「頁面的狀態」：

| 項目 | Chromium | Firefox | WebKit | machopo（本 RFC） |
| --- | --- | --- | --- | --- |
| URL 跨行程上限 | 2 MiB（`url::kMaxURLChars`）；同文件本地照做、回報 `about:blank#blocked` | 1 MiB（`network.standard-url.max-length`），解析層拒建 | 無固定上限 | 2 MiB（照 Chromium） |
| 網址列顯示截斷 | 32 KiB（`content::kMaxURLDisplayChars`） | 截斷顯示 | 截斷顯示 | 32 KiB（照 Chromium）；`tab_title`/`PopupBubble` 4,096 UTF-16 |
| Session History 筆數 | 50（`kMaxSessionHistoryEntries`） | 50（`browser.sessionhistory.max_entries`） | 100（`WebBackForwardList`） | 50（照 Chromium／Firefox） |
| `history.state` 大小 | 無上限（實測 browser 長 ~590–794 MiB） | 單筆 16 MiB（`maxStateObjectSize`） | 頂層文件合計 64 MiB（拋 `QuotaExceededError`） | 單筆 16 MiB（拋 `DataCloneError`）+ 單分頁 64 MiB 淘汰最舊 state |
| `pushState`/`replaceState` 限速 | 10 秒 200 次，忽略＋印一次警告（`navigation_rate_limiter.cc`） | 10 秒 200 次，忽略＋印警告 | 10 秒 100 次，拋 `SecurityError` | 10 秒 200 次，忽略＋印一次警告（照 Chromium／Firefox） |
| `window.name`／`<iframe name>` | 無硬上限（僅內部 `unique_name` 80 B；實測 browser 長 ~320–400 MiB） | 無硬上限 | 無硬上限 | 本地保留完整值，跨行程 64 KiB 超限送 `""` |
| `<iframe srcdoc>` | 無硬上限（`FrameTreeNode::srcdoc_value` + `BigString`/`BigBuffer`） | 無硬上限 | 無硬上限 | `BoundedBigBuffer` 單筆 16 MiB + 單分頁 `FrameTree` 64 MiB |
| `document.title` | renderer 截 4,096 UTF-16（`kMaxTitleChars`），Browser 超限判 `BadMessage` | — | WebContent 截 1,000 字 | renderer 先截 4,096 UTF-16 並去重，Browser 判 `InvalidTitle`（照 Chromium） |
| `localStorage` 寫入批次 | `StorageAreaImpl::CommitBatch` 依 key 合併（5 秒／每小時 60 次／10 MiB） | `LSWriteOptimizer` 依 key 合併（5 秒／5 MiB） | 500 ms 合併 transaction | `clear_all_first` + `BTreeMap` 依 key 合併，略過 `!changed`（照 Chromium） |
| 被擋彈窗 POST body | — | — | — | 一律剝除 `post_data = None` |

## 5. 對應的 `tests/boundary/` 壓力情境

| 情境檔 | 原本狀態 | 本 RFC 完成後目標 |
| --- | --- | --- |
| `tests/boundary/long-hash.toml` | `browser-memory` | 通過（第 1 階段） |
| `tests/boundary/history-states.toml` | `browser-memory` | 通過（第 2 階段） |
| `tests/boundary/long-title.toml` | 通過（但 IPC 仍送 100 MiB） | 通過且 IPC 只送首筆 4 KiB（第 2 階段） |
| `tests/boundary/long-frame-name.toml` | `renderer-gone:page:killed:SrcdocOfUnknownFrame` | 通過（第 3 階段） |
| `tests/boundary/long-window-name.toml` | Linux／Win `browser-memory` | 通過（第 3 階段） |
| `tests/boundary/local-storage-churn.toml` | Linux／Win `browser-memory` | 通過（第 3 階段） |
| `tests/boundary/storage-events-to-another-tab.toml` | 通過 | 維持通過（不可因合併漏發事件） |
| `tests/boundary/storage-quota.toml` | 通過 | 維持通過 |

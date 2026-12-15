# RFC 0216：頁面的狀態加上限（A2）

- 開始日期：2026-12-15
- 狀態：✅ 已完成：2026-12-15
- 路線圖：[RFC 0203](../0203-process-boundary-roadmap/README.md) 的 A2（`roadmap.md` 的「軌道 A：把結果做對（不改資料怎麼走）」）；依賴 K1（[RFC 0204](../0204-process-boundary-checks/README.md)），與 B1（[RFC 0215](../0215-subresource-response-bodies/README.md)）無核心模組衝突可並行
- 細節：[`details.md`](details.md)（100× 長 URL 放大根因精算、各項目現況程式碼盤點、`legacy_unbounded` 欄位清單，以及 Chromium／Firefox／WebKit 對照）

## 摘要

對網頁可直接膨脹並由 Browser 留存或複製的六類頁面狀態全面加上限，落實 RFC 0203 的規則 1（訊息大小編譯期有界）、規則 3（Browser 替頁面留存有上限）與規則 4（上限兩端都檢查，守規矩的 renderer 不被誤殺）：

1. **URL 長度上限（2 MiB）與 100× Browser 放大根治**：跨邊界 URL 欄位改為 `BoundedString<MAX_URL_BYTES>`（2 MiB），同文件變更保留本地完整值、超限改送 `about:blank#blocked`（Browser 保留原可見 URL、不殺 renderer）；同時截斷 `Omnibox` 顯示字串（32 KiB）、`tab_title()`／`PopupBubble` 顯示 URL（4,096 chars），並補上 `ShapeCache` 巨量單項拒收與 `ShapeContext` 超大 scratch buffer 縮容。
2. **Session History（50 筆、`history.state` 單筆 16 MiB／單分頁 64 MiB 淘汰、`pushState`/`replaceState` 10 秒 200 次限速）**：剪枝同時修正 CDP 穩定 `Entry.id`、`pending` 索引平移與 renderer 端預估計數。
3. **`window.name` 與 `<iframe name>`（跨行程 64 KiB）**：renderer 本地保留完整值，跨行程欄位改為 `BoundedString<65536>`，超限送空字串 `""`，避免 `DidCreateChildFrame` 撐爆 128 MiB 誤殺 renderer。
4. **`<iframe srcdoc>`（`BoundedBigBuffer` 單筆 16 MiB／單分頁 `FrameTree` 64 MiB）**：超過 64 KiB 自動走 shared memory region，兩端檢查並清掉非 `srcdoc` 導覽的冗餘空訊息。
5. **`document.title`（renderer 先截 4,096 UTF-16 code units + Browser 判 `BadMessageReason::InvalidTitle`）**：DOM 保留完整值，截斷後再去重，避免超長標題重複序列化過 IPC。
6. **`localStorage` 寫入批次依 key 合併 + Storage IPC 加界 + `BlockedPopup` 不留 POST body**：改為 Chromium `CommitBatch` 結構、略過 `changed == false` 寫入、維持跨分頁 `storage` 事件廣播，並封住惡意 `Remove { key }` 與被擋彈窗囤積 64 MiB POST body 的缺口。

## 動機

RFC 0203 的盤點（[details.md](../0203-process-boundary-roadmap/details.md) 的「Browser 替別人留資料沒有上限（規則 3、7）」與「只有 Browser 檢查的上限（規則 4）」）與本次實查（本資料夾 [`details.md`](details.md)）發現，一般網頁不需要攻破 renderer 就能把 Browser 撐爆或讓誠實的 renderer 被結束：

- **長 URL 在 Browser 端放大約 100 倍**：`location.hash` 設成 1 / 4 / 16 MiB 讓 Browser RSS 增加 116 / 427 / 1,557 MiB，設成 100 MiB 直接觸發 OOM。根因已查明：即使在 `--headless`，`windowless.rs` 仍建完整 `Chrome`／`Omnibox`，收到無空白長 URL 後同步交給 HarfRust 當單字塑形，`ShapeContext.buffer`（40 B/char 永久不縮）+ `word_scratch`（16 B/char 倍增永久不縮）+ `ShapedText`／`ShapeCache`（9 B/char 永久不淘汰）+ `DisplayItemList`（10 B/char 永久）+ 10 份 URL 字串拷貝（10 B/char）+ 暫態 `to_gfx_runs`／IPC（~12–14 B/char）合計達 **97–99 B/char**；無 `<title>` 時 `TabStrip` 再以 12 px 塑形一次（+23 B/char）。單靠 2 MiB URL 上限仍會在 Omnibox 放大成 ~200 MiB，因此 UI 顯示截斷與塑形緩衝防呆必須一起做。
- **Session History 無筆數、無 state 大小與無限速**：`NavigationController.entries` 無上限、`history.state` 無上限、`pushState` 無限速，300 次 × 2 MiB 讓 Browser 長逾 700 MiB；且 CDP `Page.getNavigationHistory` 拿陣列索引充當 `entry.id`，剪枝前必須先改為穩定 ID。
- **`window.name`／`<iframe name>` 無上限**：25 MiB `window.name` 觸發 `browser-memory`（100 MiB 達 720 MiB），130 MiB `<iframe name>` 令 `DidCreateChildFrame` 超過 128 MiB 被通道靜默丟棄，緊接著 `DidChangeSrcDoc` 觸發 `BadMessageReason::SrcdocOfUnknownFrame` 直接殺死誠實 renderer。
- **`<iframe srcdoc>` 內聯無上限且重複空發**：`DidChangeSrcDoc.srcdoc` 為內聯 `String`（無單筆與單分頁上限），超過 128 MiB 被丟棄；且一般 `<iframe src>`／`about:blank` 也會多送一筆空 `DidChangeSrcDoc`。
- **`document.title` 僅由 Browser 端截斷**：renderer 把 25 MiB 標題全數序列化過 IPC（4 次即 100 MiB），Browser 收到才截到 4,096 字，違反規則 4。
- **`localStorage` 寫入批次不合併且 Storage IPC 無界**：`dom_storage.rs` 的 `Batch` 直接 `Vec::push`，連 `changed == false` 都照存，同 key 寫 100 次 1 MiB 除了堆積 100 MiB，還會令每小時限速計算誤加 100 MiB 把下次落盤延遲推高至 10 小時；同時 `Remove { key }` 與 `url` 無上限檢查。
- **被擋彈窗保留 64 MiB POST body**：`BlockedPopup`（最多 25 筆）原樣複製 `OpenUrlParams.post_data`，單分頁最壞囤積 25 × 64 MiB = 1.6 GiB 與外部 blob lease，且 `display_url` 未截斷。

### 目標

1. 根治長 URL 在 Browser 端的 ~100× 放大，並為跨邊界 URL 加上 2 MiB 上限且與 Chromium 同文件行為相容。
2. 為 Session History 加上 50 筆上限、`history.state` 單筆 16 MiB（blobs 1,024）／單分頁 64 MiB 淘汰保護與 `pushState`/`replaceState` 10 秒 200 次限速，同時修正剪枝後的 CDP ID、pending 索引與 renderer 預估計數。
3. 為 `window.name`／`<iframe name>`（跨行程 64 KiB）、`<iframe srcdoc>`（`BoundedBigBuffer` 16 MiB／分頁 64 MiB）與 `document.title`（4,096 UTF-16 code units，兩端檢查）建立明確有界型別與送端先檢。
4. 將 `localStorage` 寫入批次改為依 key 合併（維持跨分頁 `storage` 事件送達），為 Storage IPC 欄位加界，並移除 `BlockedPopup` 的 POST body 留存。
5. 將本 RFC 涵蓋的所有跨邊界欄位從 `#[wire_len(legacy_unbounded)]` 遷移為 `MaxWireLen` 有界型別，同步下調 `scripts/sanity.py` 的 `PROTOCOL_LEGACY_UNBOUNDED` 與更新 `crates/protocol/MESSAGES.md`。
6. 讓 `tests/boundary/` 對應 A2 的壓力情境（`long-hash`、`history-states`、`long-frame-name`、`long-window-name`、`local-storage-churn`）轉為通過，並保持 `long-title`、`storage-events-to-another-tab`、`storage-quota` 通過。

### 不在範圍內

- **Referrer 長度由 renderer 先縮短（`long-hash-referrer`、`long-url-referrer`）**：歸屬 RFC 0203 的 **A4**（`ResourceRequest.referrer` 與 64 KiB `InvalidReferrer` 規則 4 檢查）。
- **子資源與導覽回應 body（`CommitNavigation.body`、`ResponseHead`、`SharedWorkerInit`）**：歸屬正在並行的 **B1（[RFC 0215](../0215-subresource-response-bodies/README.md)）**；為避免與 B1 互踩，A2 不改動 `ResponseHead`、`RedirectInfo` 與 `SharedWorkerInit` 的結構（該幾處回應 URL 欄位待 B1 合併後或由後續小修收口）。
- **`window.name`／`storage` 事件跨 renderer 扇出接收端流控**：歸屬 **B4**（本 RFC 先把 `window.name` 與 `StorageAreaChanged` 單筆加界，替 B4 鋪路）。
- **DOM storage 工作佇列有界化（`crates/browser/src/dom_storage.rs` 的 unbounded channel）**：歸屬 **B6**（本 RFC 先完成寫入批次依 key 合併，替 B6 鋪路）。
- **`<select>` 選項清單與 DevTools／WebDriver 對外通道**：分別歸屬 A4／C2 與移出路線圖項目。

### 預計解決的 `docs/limitations.md` 條目

- 「隔離」的「頁面的內容能讓 Browser 的記憶體沒有上限地長」：移除 URL（含 100× 放大）、`history.state`、`window.name`、iframe `srcdoc` 與 `localStorage` 寫入批次不合併的限制（保留不走串流載入／WebSocket／`createObjectURL()`）。
- 「隔離」的「正常的頁面會讓 renderer 被 Browser 結束的情況」的 (7)（iframe 的 `name` 超過 128 MiB）：解決並刪除。
- 「連結導航和 hit testing」的「session history 沒有筆數上限」（若仍列於 `docs/limitations.md`）：改寫為 50 筆上限或刪除。

## 設計概要

從網頁與使用者角度看：

- 設定 16 MiB 的 `location.hash`、25 MiB 的 `window.name` 或 25 MiB 的 `document.title` 時，同一文件內讀回的仍是完整字串（與 Chromium 相容），但 Browser 端只接收有界摘要／代表值，記憶體不再暴增百倍；網址列最多顯示前 32 KiB，分頁標題與彈窗氣泡最多顯示 4,096 字元。
- 超過 2 MiB 的 URL 無法用於跨文件導覽、開窗、`fetch()`、XHR、WebSocket 或 cookie／blob 註冊；同文件改動仍於 renderer 本地生效，但回報 Browser 時改為 `about:blank#blocked`（保留原本可見 URL）。
- `history.length` 最多 50 筆（新增超出時剪除最舊條目）；單筆 `history.state` 超過 16 MiB（或超過 1,024 個序列化 blob）會拋出 `DataCloneError`；同一分頁所有條目合計超過 64 MiB 時，自動清空最舊條目的 `saved` state 而保留導覽條目；10 秒內 `pushState`/`replaceState` 超過 200 次時，後續呼叫靜默忽略並印一次 console 警告。
- 設定 130 MiB 的 `<iframe name>` 不再導致 `DidCreateChildFrame` 超限被丟棄進而誤殺 renderer；超過 64 KiB 的名稱在跨行程同步時改以空字串 `""` 表示。
- `<iframe srcdoc>` 單筆上限 16 MiB、同分頁所有 frame 合計上限 64 MiB，超過時 commit 空白同源 `about:srcdoc` 文件而不崩潰。
- 反覆寫入同一個 `localStorage` key 時，磁碟寫入批次只保留該 key 最後一次結果（`Clear` 清空先前待寫項目），記憶體與寫入配額不再膨脹，但其他分頁仍收到每一次實際變更的 `storage` 事件。
- 被 popup blocker 擋下的表單彈窗不再於 Browser 保留 64 MiB POST body；使用者手動從氣泡點開時改以 GET 開啟。

從之後改程式的人看：

- `protocol::MAX_URL_BYTES`（2 MiB）、`protocol::MAX_FRAME_NAME_BYTES`（64 KiB）、`protocol::MAX_SRCDOC_BYTES`（16 MiB）、`protocol::MAX_HISTORY_STATE_BYTES`（16 MiB）、`protocol::MAX_HISTORY_STATE_BLOBS`（1,024）、`protocol::MAX_TITLE_UTF16_UNITS`（4,096；線材 `MAX_TITLE_UTF8_BYTES = 12_288`）、`protocol::MAX_STORAGE_ENTRY_UTF8_BYTES`（15,882,240）全部集中定義於 `crates/protocol`，透過 `BoundedString`／`BoundedBigBuffer`／`BoundedVec` 於編譯期守住 `MaxWireLen`。
- 新增 `BadMessageReason::InvalidTitle` 與 `BadMessageReason::InvalidSrcdoc` 一律直接登記為 `BadMessageGuard::SenderChecked` 並附送端檢查與假 renderer 反面測試，不增加 `LegacyPending`。

## 詳細設計

### 1. URL 上限（2 MiB）與 100× 放大修法（決定 1）

- **常數與型別**（`crates/protocol/src/bounded.rs`）：
  - `pub const MAX_URL_BYTES: usize = 2 << 20;`（2 MiB UTF-8 bytes，對齊 Chromium `url::kMaxURLChars`）。
  - `pub type BoundedUrl = BoundedString<MAX_URL_BYTES>;`（型別別名，不新增 wrapper 開銷）。
- **涵蓋的跨行程 URL 欄位**（避開 B1 修改中的 `ResponseHead`／`RedirectInfo`／`SharedWorkerInit` 與 A4 負責的 `ResourceRequest.referrer`）：
  - `RendererMsg`：`CommitNavigation.url`、`CommitSameDocumentNavigation.url`、`StorageAreaChanged.url`。
  - `RendererHostMsg`：`BeginNavigationKind::To.url`、`DidCommitNavigation.url`、`DidCommitSameDocumentNavigation.url`、`DidOpenDocumentInputStream.url`、`OpenUrl.url`、`CreateNewWindow.url`、`ConnectSharedWorker.url`、`RegisterBlobUrl.url`、`RevokeBlobUrl.url`、`GetCookies.url`、`SetCookie.url`、`CookiesEnabled.url`、`ChangeStorage.url`、`DidFinishLoad.failed_subresources`（改為有界列表 `FailedSubresourceList = BoundedVec<BoundedString<4096>, 64>`）。
  - `network.rs`：`ResourceRequest.url`；`websocket.rs`：`WebSocketHostRequest::Open.url`。
- **超限處理（規則 4 兩端檢查）**：
  - **同文件改動**（`location.hash`、`history.pushState`/`replaceState`、`document.open`）：renderer 在本地 `Document` 保留完整 URL；送出 `DidCommitSameDocumentNavigation` 或 `DidOpenDocumentInputStream` 前，若 `url.len() > MAX_URL_BYTES`，改送 `about:blank#blocked`（同 Chromium `kBlockedURL`），由 Browser 辨識 `about:blank#blocked` 且該 frame 目前非 `about:blank` 頁面時保留原 `FrameTreeNode.url`／`committed_url`／`NavigationEntry.url`，同時仍照常推進歷史條目與儲存 `history.state`、不殺 renderer。
  - **跨文件導覽／開窗／子資源／WebSocket／Cookie／Blob URL**：renderer 在建構 IPC 前檢查 `url.len() <= MAX_URL_BYTES`（`RendererCookieHost` 送出前先剝除 `#fragment` 再檢驗）；超過時導覽／開窗直接略過（或失敗）、`fetch`/XHR/WebSocket 拒絕並回網路錯誤或 `SyntaxError`、Cookie 操作回空／無效、Blob URL 拒絕；`net` 端轉址目標超限亦回 `NetErrorCode::InvalidUrl`。
  - **Storage 事件 `url`**：`ChangeStorage.url` 超過 2 MiB 時改送空字串 `""`。
- **100× Browser 放大根治（`crates/shell` + `crates/text`）**：
  - `crates/shell/src/omnibox.rs`：新增 `pub const MAX_URL_DISPLAY_CHARS: usize = 32 * 1024;`（對齊 Chromium `content::kMaxURLDisplayChars`）。`Omnibox::set_url` 僅以截斷後的顯示字串餵給 `SingleLineEditor`（同前綴去重、不另存第二份超大字串）；`BrowserView` 收到 `UiMessage::Navigate(typed)` 時，若目前分頁的 `visible_url` 遭截斷且 `typed == display_url(visible_url)`，直接對原本完整的 `visible_url` 導覽，改過文字才走 `fixup_url`。
  - `crates/shell/src/browser_view.rs`：`tab_title()` 回退到 URL 時截斷至 `4,096` UTF-16 code units；`crates/browser/src/web_contents.rs` 的 `BlockedPopup.display_url` 截斷至 `4,096` UTF-16 code units。
  - `crates/text/src/shape/cache.rs`：`ShapeCache::insert` 加上守衛 `if key.chars > CHARACTERS { return; }`，避免單筆巨型字串清空整個 cache 並將自己永久釘死在 `entries`/`older`。
  - `crates/text/src/shape/mod.rs`：`ShapeContext` 在塑形完成後，若 `buffer`（`harfrust::Buffer`）或 `word_scratch.glyphs` 的容量超過縮容門檻 `65,536` 個元素，立即重建釋放超大暫存緩衝，不再永久常駐數百 MiB。

### 2. Session History、State 大小與 `pushState`/`replaceState` 限速（決定 2）

- **條目上限 50 筆（`MAX_SESSION_HISTORY_ENTRIES = 50`）**：
  - `crates/browser/src/navigation_controller.rs`：新增條目使 `entries.len() > 50` 時，從最舊（index `0`）移除多出的 `evicted` 筆，`current` 與 `pending` 內所有 `NavigationType::HistoryIndex(idx)` 同步減去 `evicted`（若 `idx < evicted` 則取消該 pending traversal），並立刻呼叫 `sweep()` 回收失效的 `FrameNavigationEntry` 與其 `saved` state／blobs。
  - **穩定 CDP `Entry.id`**：`NavigationEntry`（對外回報給 `shell`）公開 `Entry.id`（單調遞增 `u64`，原本 `NavigationController` 內部已配發 `next_id`）；`crates/shell/src/automation_session.rs` 的 `Page.getNavigationHistory` 改回傳 `entry.id()`，`Page.navigateToHistoryEntry` 改以 `entry.id() == params.entry_id` 查找對應索引再計算 `offset`，剪枝後不再指錯條目。
  - **Renderer 端同步上限**：`crates/dom/src/history.rs` 的 `SessionHistory::after_new_entries` 與 `crates/renderer/src/render_thread.rs` 的 `OwnHistoryEntries` 同步套用 `MAX_SESSION_HISTORY_ENTRIES = 50` 剪枝規則，Browser 在每次剪枝後亦送出 `RendererMsg::SetHistoryOffsetAndLength` 作為權威校正。
- **`history.state` 單筆 16 MiB + 1,024 blobs + 單分頁 64 MiB 淘汰**：
  - `protocol::renderer`：`MAX_HISTORY_STATE_BYTES = 16 << 20`、`MAX_HISTORY_STATE_BLOBS = 1_024`。`DidCommitSameDocumentNavigation` 與 `HistoryEntryParams` 的 `state` 改為 `Option<BoundedBigBuffer<MAX_HISTORY_STATE_BYTES>>`，`blobs` 改為 `BoundedVec<SerializedBlob, MAX_HISTORY_STATE_BLOBS>`。
  - `crates/dom_api/src/history.rs`（`push_or_replace`）：原本規劃放於 `crates/dom_js/src/front.rs` 的 `serialized_state_arg`，實作時改為統一放於與 engine 無關的 `dom_api::history::push_or_replace`（在 `fully_active_document` 之後、URL 檢查與限速之前），讓 JS 與 Wasm 引擎共用單一檢查點且遵守 HTML 規格順序，同時保留 `renderer` 端以 `BoundedHistoryState`／`BoundedHistoryBlobs` 建構訊息；超限即拋 `DOMException("DataCloneError")`，不更新歷史亦不送 IPC。
  - `crates/browser/src/navigation_controller.rs`：`MAX_TAB_HISTORY_STATE_BYTES = 64 << 20`。每次寫入 `FrameNavigationEntry.saved` 後重新計算（或增量維護）本分頁所有存活 `items` 中 `saved` 的總位元組數（含 `state` 長度）；超過 `64 MiB` 時，依距離 `current` 由遠而近（最舊優先，絕不清掉 `current` 剛寫入的那一筆）清空舊條目的 `saved = None`（同步釋放其 `state_blobs`），直到總量 `<= 64 MiB`。
- **`pushState` / `replaceState` 限速（10 秒 200 次）**：
  - 於 `crates/dom/src/history.rs`（掛在 `Window`／`Frame` 對應的本地狀態上，同文件導覽不重設、跨文件導覽重建）實作對齊 Chromium `NavigationRateLimiter` 的 10 秒滑動／固定視窗計數器（`LIMIT = 200`、`WINDOW = Duration::from_secs(10)`，帶測試可注入時鐘或門檻覆寫）。
  - 超過 200 次時，`history.pushState`／`replaceState` 靜默返回 `Ok(())`（不修改 URL／state／history，不送 IPC），且同一視窗內只輸出一次 console warning。

### 3. `window.name` 與 `<iframe name>`（決定 3）

- **常數與型別**：`pub const MAX_FRAME_NAME_BYTES: usize = 64 * 1024;`（`BoundedFrameName = BoundedString<MAX_FRAME_NAME_BYTES>`）。
- **涵蓋的 5 處跨行程欄位**：`DidChangeName.name`、`DidCreateChildFrame.name`、`FrameReplicationState.name`、`CreateNewWindow.name`、`CommitNavigation.frame_name`。
- **送端規則（規則 4）**：
  - `window.name = value`（`crates/dom_api/src/frame.rs`）：本地 `Window` 完整保存 `value`；組裝 `DidChangeName` 時若 `value.len() > MAX_FRAME_NAME_BYTES` 改送空字串 `""`（並去重避免連續超長賦值重複發空字串）。
  - `<iframe name>` 建立子 frame（`DidCreateChildFrame`）與 `window.open(url, name)`（`CreateNewWindow`）：若 `name.len() > MAX_FRAME_NAME_BYTES`，跨行程欄位改送 `""`（不截斷前綴，避免不同超長名稱前 64 KiB 撞名）；DOM 屬性本身維持完整值。

### 4. `<iframe srcdoc>`（決定 4）

- **常數與型別**：`pub const MAX_SRCDOC_BYTES: usize = 16 << 20;`、`DidChangeSrcDoc.srcdoc: BoundedBigBuffer<MAX_SRCDOC_BYTES>`。
- **送端規則與去冗餘 IPC**：
  - `crates/renderer/src/render_thread/documents.rs`（`navigate_child`）：以 `non_empty_srcdocs: HashSet<FrameToken>` 追蹤子 frame 是否有非空 `srcdoc`（並經由 `FrameClient::frame_token_swapped` 在 `SwapLocalToRemote`／`SwapRemoteToLocal` 換 token 時同步移轉，於 `frame_detached` 清除），僅在設定非空 `srcdoc` 或從有 `srcdoc` 清除回空時才送 `DidChangeSrcDoc`，一般 `Src`／`AboutBlank` 導覽不再多發空訊息。
  - 若 `srcdoc.len() > MAX_SRCDOC_BYTES`，送端不送超大內容（若先前有非空 `srcdoc` 則送空 `DidChangeSrcDoc("")` 清除），接著照常發起 `about:srcdoc` 導覽，由 Browser commit 空白同源 `about:srcdoc` 文件。
- **Browser 驗證與單分頁 64 MiB 總量保護**：
  - `crates/browser/src/web_contents.rs` 收到 `DidChangeSrcDoc` 後先以 `std::str::from_utf8` 驗證合法 UTF-8，不合法則判 `BadMessageReason::InvalidSrcdoc`（`BadMessageGuard::SenderChecked`）。
  - `crates/browser/src/frame_tree.rs` 維護 `total_srcdoc_bytes: usize`（`MAX_TAB_SRCDOC_BYTES = 64 << 20`），於 `set_srcdoc`、`detach_nodes` 與 `reset_with_host` 精確加減（並在清空或超限時呼叫 `shrink_to_fit()`）；若本次更新將使總量超過 64 MiB，則拒絕留存該筆新 `srcdoc` 並清空該節點 `srcdoc`（記警告 log），使隨後的 `about:srcdoc` 導覽 commit 空白同源 `about:srcdoc` 文件而非撐爆 Browser。

### 5. `document.title`（決定 5）

- **常數與共用 helper**：`pub const MAX_TITLE_UTF16_UNITS: usize = 4096;`、`pub const MAX_TITLE_UTF8_BYTES: usize = MAX_TITLE_UTF16_UNITS * 3;`（`12,288` bytes），於 `crates/protocol/src/bounded.rs` 提供 `truncate_utf16_units(s: &str, max_units: usize) -> &str` 與 `utf16_len_within(s: &str, max_units: usize) -> bool`（依 `char::len_utf16()` 切在合法 Unicode scalar 邊界）。
- **Renderer 先截與去重**：`crates/dom_api/src/document_loader.rs` 的 `tell_title` 在寫入 `told_title` 與呼叫 `client.title_changed` 前，先對摺疊空白後的標題呼叫 `truncate_utf16_units(&title, MAX_TITLE_UTF16_UNITS)`，再與 `told_title` 比對去重；DOM 內 `document.title` getter 仍回傳完整未截斷值。
- **Browser 嚴格驗證**：`RendererHostMsg::UpdateTitle` 改為 `BoundedString<MAX_TITLE_UTF8_BYTES>`；`crates/browser/src/web_contents.rs` 收到後檢查 `utf16_len_within(title.as_str(), MAX_TITLE_UTF16_UNITS)`，超過則回 `BadMessageReason::InvalidTitle`（`BadMessageGuard::SenderChecked` + 假 renderer 測試），不再默默截斷。

### 6. `localStorage` 批次合併、Storage IPC 加界與 `BlockedPopup`（決定 6）

- **`localStorage` 寫入批次合併**（`crates/browser/src/dom_storage.rs`）：
  - `Batch` 改為：
    ```rust
    struct Batch {
        clear_all_first: bool,
        changed_values: BTreeMap<String, Option<String>>,
        due: Instant,
    }
    ```
  - `change()` 僅在 `changed == true` 時呼叫 `self.write(&place, &change)`（`!changed` 不入批次，亦不重複寫磁碟與膨脹 `rate.bytes`）。
  - `write()` 規則：`Clear` → `clear_all_first = true; changed_values.clear();`；`Set { key, value }` → `changed_values.insert(key, Some(value))`；`Remove { key }` → 若 `clear_all_first` 則 `changed_values.remove(&key)`，否則 `changed_values.insert(key, None)`。
  - `commit()` 執行順序：若 `clear_all_first` 先 `DELETE FROM items WHERE storage_key = ?1`，再逐筆對 `changed_values` 執行 `INSERT OR REPLACE`（`Some`）或 `DELETE`（`None`）；`rate.bytes` 只統計合併後的淨寫入量。
  - 跨分頁事件不變：每次實際變更仍向所有打開該 area 的 renderer 送 `RendererMsg::StorageAreaChanged`，確保 `storage-events-to-another-tab` 全部事件送達。
- **Storage IPC 加界**（`crates/protocol/src/bounded.rs` 與 `crates/protocol/src/renderer.rs`）：
  - `pub const MAX_STORAGE_ENTRY_UTF8_BYTES: usize = (PER_STORAGE_AREA_QUOTA + PER_STORAGE_AREA_OVER_QUOTA_ALLOWANCE).div_ceil(2) * 3;`（`15,882,240` bytes）。
  - `StorageChange::{Set { key, value }, Remove { key }}`、`StorageAreaChanged.old_value`、`StorageAreaChangeFailed.{key, value}` 改為 `BoundedStorageString = BoundedString<MAX_STORAGE_ENTRY_UTF8_BYTES>`；`ChangeStorage.url` 與 `StorageAreaChanged.url` 改為 `BoundedUrl`。
  - renderer 在送 `Remove { key }` 前檢查 `storage_quota_for(key, "") <= PER_STORAGE_AREA_QUOTA + PER_STORAGE_AREA_OVER_QUOTA_ALLOWANCE`（超限的 key 不可能存在於 area，直接本地 no-op）。
- **`BlockedPopup` 剝除 POST body**（`crates/browser/src/web_contents.rs`）：
  - `record_blocked_popup` 固定將儲存的 `open_params.post_data = None`（不留 64 MiB body 與 blob），並將 `display_url` 截斷至 `4,096` UTF-16 code units。

### 測試

- **單元與整合測試（`cargo test`）**：
  - `protocol`：`MaxWireLen` 與邊界序列化測試（`BoundedUrl`、`BoundedFrameName`、`MAX_SRCDOC_BYTES`、`MAX_HISTORY_STATE_BYTES`、`MAX_TITLE_UTF8_BYTES`、`MAX_STORAGE_ENTRY_UTF8_BYTES`、`truncate_utf16_units` 非 BMP emoji 邊界）；`python3 scripts/protocol_overview.py --check` 與 `python3 scripts/sanity.py boundary`。
  - `text`／`shell`：`ShapeCache` 巨量單項不污染快取、`ShapeContext` 超大 scratch 縮容、`Omnibox` 32 KiB 顯示截斷、`tab_title()`／`PopupBubble` 4,096 截斷、`BlockedPopup` 剝除 POST body 測試。
  - `browser`：`NavigationController` 50 筆剪枝、CDP 穩定 `Entry.id` 剪枝後 `navigateToHistoryEntry`、pending `HistoryIndex` 平移、`history.state` 單分頁 64 MiB 淘汰保護、`FrameTree` `srcdoc` 64 MiB 總量保護、`dom_storage` `Batch` 依 key 合併／`Clear` 覆蓋／`!changed` 略過、`BadMessageReason::InvalidTitle` 與 `InvalidSrcdoc` 假 renderer 反面測試。
  - `dom`／`dom_api`／`dom_js`／`shell`：超長 URL 同文件保留與跨文件阻擋、`history.state` 超 16 MiB 拋 `DataCloneError`、`pushState`/`replaceState` 10 秒 200 次限速、`window.name` 本地保留 25 MiB 與跨行程送 `""`、`<iframe name>` 130 MiB + `srcdoc` 正常載入、`document.title` 截斷後去重。
- **壓力測試（`python3 scripts/test.py boundary`）**：
  - 轉綠並更新預期：`long-hash`、`history-states`、`long-frame-name`、`long-window-name`、`local-storage-churn`；驗證 `long-title`、`storage-events-to-another-tab`、`storage-quota` 維持通過；新增 `srcdoc` 超限／多 iframe 累積與 `BlockedPopup` POST 壓測情境（或對應整合測試）。
- **WPT**：本機跑受影響目錄（`html/browsers/history/`、`webstorage/`、`html/semantics/embedded-content/the-iframe-element/`）。
- **Mutation test**：三個階段各自針對新邏輯寫暫存 TOML 跑 `python3 scripts/test.py mutate`，收尾前刪除並記結果於 `progress.md`。

### 分階段

| 階段 | 內容 | 結束時看得到的 |
| --- | --- | --- |
| 第 1 階段 | URL 2 MiB 上限（`BoundedUrl` 遷移、同文件／跨文件處理）+ 100× 放大修法（`Omnibox` 32 KiB、`tab_title`/`PopupBubble` 4,096、`ShapeCache`/`ShapeContext` 防呆） | `long-hash.toml` 轉綠；Browser 載入 2 MiB URL 不再吃掉 200 MiB；`protocol` URL `legacy_unbounded` 大幅下降 |
| 第 2 階段 | Session History（50 筆剪枝、穩定 CDP `Entry.id`、`pending` 平移、單筆 16 MiB／分頁 64 MiB 淘汰、10 秒 200 次限速）+ `document.title`（4,096 UTF-16 先截去重 + `InvalidTitle`） | `history-states.toml` 轉綠；`long-title.toml` 零大 IPC；CDP 剪枝後歷史導覽正確；`InvalidTitle` 有反面測試 |
| 第 3 階段 | `window.name`／`<iframe name>`（跨行程 64 KiB）+ `<iframe srcdoc>`（`BoundedBigBuffer<16 MiB>` + 分頁 64 MiB + 去冗餘 IPC + `InvalidSrcdoc`）+ `localStorage` 寫入批次合併與 Storage IPC 加界 + `BlockedPopup` 剝除 POST body + 收尾文件 | `long-window-name.toml`、`long-frame-name.toml`、`local-storage-churn.toml` 全轉綠；`docs/limitations.md` 與 `sanity.py` 全部收斂 |

## 缺點

- **本地與跨邊界視角在極端長值上略有落差**：超過 2 MiB 的同文件 `location.hash`、超過 64 KiB 的 `window.name`、超過 4,096 UTF-16 的 `document.title` 在同一文件內讀回完整值，但跨 process 複製、重新整理或 Browser UI 看不到超出部分（URL 與 title 與 Chromium 行為一致；`window.name` 跨行程超 64 KiB 為極端情境）。
- **單分頁 64 MiB 淘汰保護**：極端頁面上存入超過 64 MiB 歷史 state 後退回很舊條目時，`history.state` 會退回 `null`（而非整頁拋例外中斷）。
- **大面積 `protocol` 型別遷移**：URL、history、title、name、srcdoc、storage 合計移除 42 筆 `legacy_unbounded` 欄位（`network.rs` 33→32、`websocket.rs` 9→8、`renderer.rs` 133→93），涉及 `protocol`／`browser`／`renderer`／`dom_api` 多處建構與解構，機械修改面廣（但與 B1 的核心回應路徑分離）。
- **被擋彈窗不留 POST body**：使用者從 popup blocker 氣泡手動開啟原本帶 POST body 的被擋表單彈窗時改以 GET 開啟。

## 理由和其他做法

完整逐項盤點與三家對照見 [`details.md`](details.md)。六項核心取捨：

1. **URL 上限（2 MiB + UI 32 KiB 截斷 vs Firefox 1 MiB 硬擋）**：選 2 MiB（Chromium `kMaxURLChars`）搭配同文件保留本地值與 UI 32 KiB 截斷，同時相容 16 MiB `location.hash` 並根治 100× 放大；不選 Firefox 1 MiB 硬擋以免破壞 `long-hash.html` 與大 hash 頁面。
2. **Session History（50 筆 + 單筆 16 MiB + 單分頁 64 MiB 淘汰 + 10 秒 200 次忽略 vs 不做總量淘汰／WebKit 拋例外）**：選 50 筆與 200 次（Chromium／Firefox 共識）加單筆 16 MiB（Firefox）與分頁 64 MiB 淘汰最舊 state；不選無總量上限（50 × 16 MiB 最壞達 800 MiB），也不選 WebKit 達 64 MiB 直接拋 `QuotaExceededError`（會中斷不 try/catch 的既有頁面與 `history-states.html`）。
3. **`window.name`／`<iframe name>`（本地保留 + 跨行程 64 KiB 超限送 `""` vs 兩端硬截斷）**：跨行程超限送空字串避免 64 KiB 前綴假撞名，同時保留 `window.name` 暫存大資料的相容性與修掉 130 MiB `<iframe name>` 殺 renderer 的 bug；不選兩端硬截斷以免破壞 `long-window-name.html` 與既有網站。
4. **`<iframe srcdoc>`（`BoundedBigBuffer<16 MiB>` + 分頁 64 MiB 總量 vs 2 MiB `BoundedString`）**：超過 64 KiB 自動進 shared memory region 貼近 Chromium `BigString` 思路，並以 64 MiB 分頁上限封住多 iframe 堆積；不選 2 MiB 內聯字串以免 64 KiB–2 MiB 塞控制通道且無多 iframe 總量保護。
5. **`document.title`（4,096 UTF-16 code units vs 4,096 Unicode scalar values）**：改用 UTF-16 code units 連非 BMP emoji 計數與線材上限（12,288 bytes）都與 Chromium `kMaxTitleChars` 對齊，helper 僅數行。
6. **`localStorage` 合併與 `BlockedPopup`（一律剝除 POST body vs 保留小型 POST body）**：批次依 key 合併對齊 Chromium `CommitBatch` 與 Firefox `LSWriteOptimizer`；`BlockedPopup` 一律剝除 POST body 對齊路線圖 A2 約定，且避免未經確認的 POST 重送風險。

不做的話：一般頁面仍能透過 16 MiB `location.hash` 讓 Browser 暴增 1.5 GiB、透過 `pushState` 或 `localStorage` 寫入堆積數百 MiB、透過 130 MiB `<iframe name>` 讓誠實 renderer 被當成壞訊息殺掉，且 `protocol` 持續保留約 40 筆頁面狀態的 `legacy_unbounded`。

## 先例

詳見 [`details.md`](details.md) 的「各瀏覽器的做法」。

- **照做的**：Chromium 的 `kMaxURLChars`（2 MiB）與同文件 `about:blank#blocked`、`content::kMaxURLDisplayChars`（32 KiB）、`kMaxSessionHistoryEntries`（50）、`NavigationRateLimiter`（10 秒 200 次靜默忽略＋警告）、`kMaxTitleChars`（4,096 UTF-16，renderer 先截、Browser 判 `BadMessage`）、`StorageAreaImpl::CommitBatch`（`clear_all_first` + 依 key 合併）；Firefox 的 `history.state` 單筆 16 MiB 上限。
- **刻意比 Chromium 嚴格的**：Chromium 對 `history.state`、`window.name` 與 `srcdoc_value` 不設上限（官方將瀏覽器 OOM 歸為 DoS 而非安全漏洞），machopo 依 RFC 0203 性質 3／4 加上分頁 `history.state` 64 MiB 淘汰、跨行程 `window.name` 64 KiB 與 `srcdoc` 16 MiB／64 MiB 上限。

## 已決定的事項

2026-12-15 確認：

1. **決定 1（1A）— URL 長度上限 2 MiB 與 100× 放大修法**：跨邊界 URL 統一採 `BoundedString<{ 2 << 20 }>`（2 MiB UTF-8 bytes）；同文件改動於 renderer 本地保留完整 URL、超限回報 `about:blank#blocked` 且 Browser 保留原可見 URL 不殺 renderer，跨文件導覽／開窗／網路請求／Cookie／Blob URL 超限於送端拒絕、Storage `url` 超限送 `""`。同步於 `Omnibox` 截斷顯示至 32 KiB、`tab_title()`／`PopupBubble` 截斷至 4,096 UTF-16 code units、`ShapeCache::insert` 跳過單筆大於 `CHARACTERS` 字串，並縮容 `ShapeContext` 超大 scratch buffer。不選 Firefox 1 MiB 解析層硬擋（與 Chromium 及 `long-hash.html` 不相容）。
2. **決定 2（2A）— Session History 50 筆、`history.state` 16 MiB／64 MiB 與 10 秒 200 次限速**：條目上限 50 筆並同步修正穩定 CDP `Entry.id`、`pending` 索引平移與 renderer 端預估計數；`history.state` 單筆上限 16 MiB（blobs 1,024 筆，超限拋 `DataCloneError`），加上單分頁 64 MiB 總量淘汰最舊條目 `saved` state；`pushState`/`replaceState` 限每 10 秒 200 次，超過靜默忽略並印一次警告。不選無總量上限（最壞 800 MiB）或達 64 MiB 拋例外（中斷 `history-states.html`）。
3. **決定 3（3A）— `window.name` 與 `<iframe name>` 本地保留、跨行程 64 KiB**：5 處跨行程名稱欄位改為 `BoundedString<65536>`；renderer 本地保留完整 `window.name`，超長名稱跨行程改送空字串 `""`（不截斷前綴避免假撞名），解決 130 MiB `<iframe name>` 觸發 `SrcdocOfUnknownFrame` 與 25 MiB `window.name` 撐爆 Browser。不選兩端硬截斷（破壞 `long-window-name.html` 與既有網站）。
4. **決定 4（4A）— `<iframe srcdoc>` 採 `BoundedBigBuffer<16 MiB>` 與單分頁 64 MiB 總量**：`DidChangeSrcDoc.srcdoc` 改用 `BoundedBigBuffer<{ 16 << 20 }>`（> 64 KiB 走 shared memory region），送端先檢 16 MiB、Browser 驗 UTF-8（`BadMessageReason::InvalidSrcdoc`）並以 `FrameTree` 64 MiB 總量鎖死多 iframe 堆積，同時消除非 `srcdoc` 導覽冗餘空 `DidChangeSrcDoc`。不選 2 MiB 內聯 `BoundedString`。
5. **決定 5（5A）— `document.title` 由 renderer 先截 4,096 UTF-16 code units + Browser 判 `InvalidTitle`**：DOM 保留完整標題，renderer 送 `UpdateTitle` 前安全截斷至 4,096 UTF-16 code units 並截斷後去重；線材改為 `BoundedString<12288>`，Browser 驗長不符回 `BadMessageReason::InvalidTitle`。不選沿用 Unicode scalar values 以對齊 Chromium `kMaxTitleChars`。
6. **決定 6（6A）— `localStorage` 批次依 key 合併、Storage IPC 加界與 `BlockedPopup` 不留 POST body**：`dom_storage.rs` 改採 `{ clear_all_first, changed_values: BTreeMap<String, Option<String>>, due }` 合併且略過 `changed == false` 寫入（維持跨分頁 `storage` 事件廣播）；Storage IPC 10 處欄位改用 `BoundedString<MAX_STORAGE_ENTRY_UTF8_BYTES>` 與 `BoundedUrl`；`BlockedPopup` 一律設 `open_params.post_data = None` 並截斷 `display_url` 至 4,096 UTF-16 code units。不選保留小型 POST body。
7. **第 1 階段細部決定**：
   - **`Omnibox` 截斷後未修改按 Enter**：`BrowserView` 收到 `UiMessage::Navigate(typed)` 時，若目前分頁的 `visible_url` 原先被截斷至 32 KiB 且 `typed == display_url(visible_url)`，則對原本完整的 `visible_url` 發起重新導覽，不讓 `Chrome`/`Omnibox` 多存第二份 2 MiB 字串；改過文字才走 `fixup_url`（對齊 Chromium `OmniboxEditModel`）。
   - **`ShapeContext` scratch 縮容門檻**：設為 `65_536` 個元素（`harfrust::Buffer` 約 2.5 MiB、`word_scratch` 約 1 MiB），超過即於塑形後重建釋放，一般頁面零重配。
   - **同文件超 2 MiB URL 辨識**：沿用 `about:blank#blocked` 哨兵字串（不新增 `url_omitted` IPC 欄位），Browser 於 frame 目前非 `about:blank` 頁面時保留原 URL 且不殺 renderer（對齊 Chromium `kBlockedURL`）；`RendererCookieHost` 送出前先剝除 `#fragment` 再檢驗 `<= 2 MiB`，讓長 `#hash` 頁面可正常讀寫 `document.cookie`。
8. **第 3 階段細部決定**：
   - **`<iframe srcdoc>` 超過上限時的導覽結果（選項 A）**：單筆超過 16 MiB 時 renderer 送空 `DidChangeSrcDoc("")` 再照常導覽 `about:srcdoc`；單分頁 `FrameTree` 總量將超過 64 MiB 時，`FrameTree::set_srcdoc` 拒絕留存新內容並將該節點清空為 `""`（記警告 log），隨後的 `about:srcdoc` 導覽 commit 空白同源 `about:srcdoc` 文件（保留父框架 origin 與 `PolicyContainer`，正常觸發 `onload`）。不選 commit opaque 錯誤頁（需在 IPC 與 `FrameTreeNode` 多維護「超限 vs 合法空字串」旗標且會破壞同源 `contentDocument`）。

## 待決定

無（所有設計與分階段細部決定皆已確認）。

## 之後的可能

- B1 合併後，將 `ResponseHead`／`RedirectInfo`／`SharedWorkerInit` 剩餘回應 URL 欄位一併補齊為 `BoundedUrl`。
- A4 補齊 `ResourceRequest.referrer`（64 KiB）由 renderer 先縮短成 origin（讓 `long-hash-referrer`、`long-url-referrer` 轉綠）。
- B4 在 64 KiB `window.name` 與有界 `StorageAreaChanged` 的基礎上補齊跨 renderer 扇出流控；B6 在 `CommitBatch` 合併的基礎上為 `dom_storage.rs` 工作佇列加界。

# RFC 0218 細節：現況程式碼稽核、交錯追蹤與瀏覽器對照

稽核日期：2026-12-15（以合併 K1／K2／E3／A1／B1／A2 後之 `main` `d0d6e921` 為基準）。

## 1. 37 項 `BadMessageReason::LegacyPending` 逐一盤點

`crates/browser/src/bad_message.rs` 共定義 53 種 `BadMessageReason`：5 種已為 `SenderChecked`（`InvalidFramePolicy`、`InvalidClipboardRequest`、`InvalidFullscreenRequest`、`InvalidTitle`、`InvalidSrcdoc`）、11 種已為 `CompromisedOnly`、**37 種仍為 `LegacyPending`**（`BAD_MESSAGE_LEGACY_PENDING_ALLOWED = 37`）。

### A. 邊界壓力測試實測必殺／偶發命中（5 種）

| 理由 | Browser 觸發位置 | 現況觸發原因與對應壓力情境 | A4 修法與歸階段 |
| --- | --- | --- | --- |
| `InvalidReferrer` | `crates/browser/src/render_process_host.rs:1106, 1120` | 9 條 `ResourceRequest` 建立路徑未剝 `#fragment`／未降 origin，`sanitize_referrer` 先驗 `> 64 KiB`（`long-url-referrer`、`long-hash-referrer`） | 兩端對齊 4,096 B＋`Option<BoundedString<4096>>`（第 1 階段） |
| `FrameSink(_)` | `crates/browser/src/render_process_host.rs:251, 283` | (1) `TooManyRenderPasses`：`layer_tree_host_impl.rs` 超過 1,024 pass（debug panic、release 必殺，`render-passes.toml`）；(2) `EmbedsSurface`：`SinkAuth` 單幀捲出裁切即 prune revoked pair | (1) compositor cull＋降級攤平（第 1 階段）；(2) `CompositorFrameMetadata.embed_epoch` ack barrier（第 2 階段） |
| `DetachUnknownFrame` | `crates/browser/src/frame_tree.rs:2491`、`web_contents.rs:9948` | Frame Race A／B／C（`frame-churn`、`srcdoc-frame-removed`、`random-actions-1`/`2`、`--explore`） | `RetiredSet`＋修 Race A／B／C＋`Frames.tla`（第 2 階段） |
| `SrcdocOfUnknownFrame` | `crates/browser/src/frame_tree.rs:1644`、`web_contents.rs:9900` | Frame Race A／B／C（`frame-churn`、`random-actions-2`/`2272246602`） | 同上（第 2 階段） |
| `InvalidWebSocketRequest` | `crates/browser/src/websocket.rs:313-460` | worker 離線與 `Open` 交錯走 `answer_failed` 未記 `recently_closed`（`websocket-workers-churn`）；固定 1,024 筆 FIFO 驅逐 | `RetiredSet`＋`epoch` ack＋離線拒 `Open` 同步登記（第 2 階段） |
| `InvalidPortMessage` | `render_process_host.rs:4166`、`web_contents.rs:8706, 8716`、`shared_worker.rs:234` | 64 MiB 運送佇列超限靜默刪 port 致 UI thread `ships()` 殺送端（`port-messages-past-the-limit`、macOS `port-messages-queued`），另有 4 條 transfer／通知路徑 | `RetiredSet`＋雙邊 `PortClosed`＋`ships()` 寬容＋修 3 處巢狀 transfer／64 上限（第 3 階段） |

*(註：上表列 6 列，因 `DetachUnknownFrame` 與 `SrcdocOfUnknownFrame` 分屬兩變體。)*

### B. 讀碼確認守規矩 renderer 可達（18 種）

1. **Frame 交錯族（11 種，全受 Race A／B／C 波及，第 2 階段一次收斂）**：
   - `FrameParentUnknown`（`frame_tree.rs:2360, 2365, 2377, 2475`）
   - `FramePolicyOfUnknownFrame`（`frame_tree.rs:1696, 1702`、`web_contents.rs:9842`）
   - `NavigationOfUnknownFrame`（`web_contents.rs:2319`）
   - `NavigationByUnknownFrame`（`web_contents.rs:2356, 2367, 2682, 2690, 2777, 2789, 2796, 9154`）
   - `CommitOfUnknownFrame`（`frame_tree.rs:2106, 2117, 2123, 2193, 2232`、`web_contents.rs:8961`）
   - `CommitOfNoNavigation`（`frame_tree.rs:2131, 2147`；`frame-churn` 實測命中過 `javascript:` commit 撞 `is_speculative`）
   - `SameDocumentOfUnknownFrame`（`frame_tree.rs:2249`、`web_contents.rs:9042`）
   - `DocumentOpenedInUnknownFrame`（`frame_tree.rs:2277`、`web_contents.rs:9110`）
   - `StateOfUnknownFrame`（`web_contents.rs:9186, 9194, 9211`）
   - `FocusUnknownFrame`（`web_contents.rs:9980, 9994, 10011, 10018, 10030, 10064, 10071, 10083`）
   - `ReferrerPolicyOfUnknownFrame`（`web_contents.rs:9865, 9884`）
2. **`ProcessLockMismatch`（第 2 階段修交錯＋第 4 階段補稽核）**：
   - `web_contents.rs:8526-8535` `open_storage_area` 將 `LocalLookup::Speculative(_)` 併入 `None` 後查 `node_of_local(frame).is_some()`，因 `speculative` 就在 `by_local` 中而誤殺；其餘 4 處為 Browser 內部 lock 防禦。
3. **送端／Browser 實質缺口（7 種，第 4 階段）**：
   - `UnknownLoader`：`worker_thread.rs:1052` 與 `documents.rs:6637, 6808, 6854` 將無 loader 文件（如已脫離初始 `about:blank`）fallback 送 `loader: 0`。
   - `InvalidBlobRequest`：(a) `renderer/src/blob.rs:421-437` `to_request_body_parts` 漏檢 4,096 項與 64 MiB inline；(b) `storage_partition.rs:501-514`（`resolve_request_body_parts`）與 `render_process_host.rs:3763-3787`（`RegisterBlobUrl`）漏檢 `lease.broken_error().is_some()`，致預算超額轉 `Broken` 的複合 blob 上傳／建 URL 誤殺；(c) `renderer/src/blob.rs:570-594` `register_composite` 忽略 `send` 失敗仍回傳無效 `Client(id)`；(d) `dom/src/blob.rs:563-618` `BlobData::compose` 未先檢 `MAX_BLOB_ITEMS`。
   - `InvalidPostData`：`dom_api/src/forms.rs:728-733` 與 `renderer/src/blob.rs:440` 只查 64 MiB inline，漏查 `parts.len() <= MAX_BLOB_ITEMS`（4,096，約 2,047 個檔案即觸發）。
   - `DevToolsSessionStateTooLarge`：`renderer/src/render_thread/devtools.rs:1166-1184` `SessionStates::tell` 未查 `DevToolsSessionState::MAX_BYTES`（1 MiB）。
   - `Channel`：`protocol/src/webdriver.rs:45-63` 遞迴 `WebDriverValue` 無送端深度限制，約 63 層即撞 `ipc/src/codec.rs:41, 726` `MAX_DEPTH = 128`（`BadMessage::TooDeep`）。單則 >128 MiB 已由送端 `SendError::Refused` 攔下，不會進對端觸發 `Channel`。
   - `DocumentOpenedAtAnotherOrigin`、`SameDocumentToAnotherUrl`：一般路徑已有檢查，須稽核子 frame `javascript:` commit（`frame_tree.rs:2137, 2208`）後 Browser 記錄與 DOM origin／URL 是否分歧並補測試。

### C. 現況已有防護、待正式稽核與補回歸測試（12 種，第 4 階段）

- 升 **`CompromisedOnly`**（2 種）：
  - `UnknownFrameSink`（`SinkAuth::owned` 在 `CreateLocalRoot`/`NewWindowCreated` 前寫入且永不刪）
  - `UnknownLocalRoot`（`retired_roots` 保留至 host 結束；`ConnectSharedWorker` 僅 `Owner::Main` 並以 `loader_roots` 綁定）
- 升 **`SenderChecked`**（10 種）：
  - `InvalidEventSourceRequest`、`InvalidBroadcastChannelRequest`、`NewTabOfSandboxedFrame`、`CookiesOfOpaqueOrigin`、`CookieUrlMismatch`、`BlobUrlOriginMismatch`、`FontRequest`（補 `font_data.rs:49` 防禦與 ISO-15924 稽核）、`CommitOfAnotherUrl`（確認 `reported_url` 不因超 2 MiB fallback 與 Browser 分歧）、`InitiatorMismatch`、`PostMessageInvalidSourceOrigin`。

*(合計：6 + 11 + 1 + 7 + 12 = **37** 種 `LegacyPending`，全數涵蓋無遺漏。)*

---

## 2. Referrer 全部 9 處 `ResourceRequest` 建立路徑盤點

Navigation（`BeginNavigation`／`OpenUrl`／`CreateNewWindow`）與 `WebSocketHostRequest::Open` 線材皆不帶 referrer URL，僅 `ResourceRequest.referrer`（`FetchResource`／`FetchResourceSync`）由 renderer 提供，共 9 條有值路徑：

1. `crates/renderer/src/loader.rs:368`（`fetch()`／XHR／`sendBeacon()`／worker `fetch()`／sync XHR；來源 `dom_api/src/{fetch.rs,xhr.rs,request.rs}`）
2. `crates/renderer/src/eventsource.rs:143`（`EventSource`；來源 `dom_api/src/eventsource.rs:81-85`）
3. `crates/renderer/src/worker_thread.rs:2864`（Dedicated worker 主腳本；來源 `dom_api/src/worker.rs:342-346`）
4. `crates/renderer/src/worker_thread.rs:1286`（worker `importScripts()`）
5. `crates/renderer/src/worker_thread.rs:1387-1390`（worker module `import`／dynamic `import()`）
6. `crates/renderer/src/render_thread/documents.rs:6960`（`<img>` 與 CSS `background-image`；來源 `dom_api/src/image.rs:78-96`）
7. `crates/renderer/src/render_thread/documents.rs:7004`（`<script>` 與 module script；來源 `dom_api/src/script.rs:652-671`）
8. `crates/renderer/src/render_thread/documents.rs:7030`（`<link rel="stylesheet">`；來源 `dom_api/src/link_style.rs:126-127`）
9. `crates/renderer/src/render_thread/documents.rs:4667-4703`（`@font-face`，其中 `sheet_url` 分支 `:4679-4682` 連 `#fragment` 都未剝除）

第 10 處（`documents.rs:5621` DevTools CSS refetch）固定留 `None`。

---

## 3. 交錯競態根因追蹤

### 3.1 Frame Race A／B／C
- **Race A**：`prepare_subframe_commit` Case 2（`web_contents.rs:5091-5105`）呼叫 `remove_proxy`＋`retire_remote_token(A, old)`＋送 `SwapRemoteToLocal`，但 `frame_tree.rs:1181-1194` `resolve_owner_child_token` 的 `FrameToken::Remote` 分支沒查 `retired_remote_tokens` → 父頁尚未處理 `SwapRemoteToLocal` 前送 `DidDetachFrame`/`DidChangeSrcDoc`/`DidChangeFramePolicy` 即殺。
- **Race B**：`SwapRemoteToLocal` 與 `CommitNavigation` 分兩則訊息進 main thread，中間 JS task 可存取已切換成 `Local(new_local)` 的子 frame；此時 Browser 端 `new_local` 仍在 `LocalLookup::Speculative(node_id)`，除 `DidCommitNavigation` 外幾乎全部路由點都把它當 `None`（且 `open_storage_area` 誤觸 `ProcessLockMismatch`，`javascript:` commit 誤觸 `CommitOfNoNavigation`）。
- **Race C**：`finish_speculative_promotion`（`web_contents.rs:5299, 5335`）移除子樹呼叫 `detach_nodes`（`frame_tree.rs:2558-2608`）直接從 `by_local`/`by_remote` 移除所有後代但不寫入退役表（且 `unload_frame` 內的 `pagehide`/`unload` 也會觸發對後代送訊息）；`add_child_from`（`frame_tree.rs:2358`）對 retired parent 回 `Ok(None)` 卻沒退役新 child token。

### 3.2 WebSocket Worker Churn 與 1,024 FIFO 驅逐
- 主執行緒 `worker.terminate()` 立即往控制通道送 `DedicatedWorkerGone`，與 worker thread 的 `Open`→`Close`/`Abort` 交錯；Browser IO thread（`render_process_host.rs:4294-4313`）遇已終止 worker 呼叫 `websocket::answer_failed` 而繞過 `WebSocketHost`，漏記 `socket_id`；緊接的 `Close`/`Abort` 進 `handle_existing`（`websocket.rs:425-461`）必判 `InvalidWebSocketRequest`。
- `websocket.rs:29, 231-242` `RECENTLY_CLOSED_LIMIT = 1024` 在高頻開關／超限（>255）失敗時會擠出舊 id，致尚未處理 `Closed` 的舊 socket 送出操作時誤殺。

### 3.3 Viz `SinkAuth` 單幀捲出誤 Prune
- `render_process_host.rs:255-261`：`SinkAuth::validate_message` 看到任何一幀沒引用 `entry.revoked` 中的 `(child_sink, embed_token)` 就立即 `retain` 移除。
- 當使用者將待撤銷的跨站 iframe 捲出視窗一幀（compositor 裁掉 `SurfaceDrawQuad`/activation dep/hit-test）再捲回視窗（main thread 尚未 commit 新 surface），下一幀立刻觸發 `FrameSink(EmbedsSurface)` 殺父頁 renderer。

### 3.4 MessagePort 5 條 `InvalidPortMessage` 路徑
1. **64 MiB 運送佇列超限**（`port_router.rs:285-295`）：`ExportPort`＋10 則 `PostPortMessage`（IO thread）早於 `RouteMessageEvent`（UI thread）；第 5 則超限呼叫 `close_end` 刪掉兩端，UI thread 隨後呼叫 `ships()` 回 `false` 殺送端。
2. **`close_end` 漏通知 `port.home`**（`port_router.rs:644-672`）：只通知 `peer.home`，前手 Q 離線或超限關閉時現任 R 不知情，日後轉移被 `ships()` 殺。
3. **巢狀 port 轉移固定順序必殺**（`port_bridge.rs:559-578` vs `port_router.rs:541-556`）：轉移帶著未讀訊息（含巢狀 port N）的 X 時，`export` 先對 N 送 `ReleasePort`（`N.home = None, N.held = Some(R)`），緊接 `PortReleaseDone{X}` 夾帶 N 違反 `N.home == Some(R) && N.held.is_none()`。
4. **前手釋放競態**：`PortReleaseDone{X}` 比前手 Q 的 `PortReleaseDone{N}` 先到（`N.held == Some(Q)`）被殺。
5. **連環轉移上限**：超過 `MAX_PENDING_RELEASES = 64` 回 `Action::Bad(renderer)` 殺無辜轉移者。

---

## 4. `tests/boundary/` A4 目標情境現況

| 情境 | 現況預期（`main` `d0d6e921`） | A4 預期結果 |
| --- | --- | --- |
| `long-hash-referrer.toml` | `killed:InvalidReferrer` | **pass**（第 1 階段） |
| `long-url-referrer.toml` | `killed:InvalidReferrer` | **pass**（第 1 階段） |
| `render-passes.toml` | Linux：`page:1,100 backdrop filters drawn`；Win/Mac：另含 `browser-memory` | **Linux pass**；Win/Mac 解除停幀／誤殺（僅餘 B5 shared-image `browser-memory`）（第 1 階段） |
| `frame-churn.toml` | intermittent `killed:DetachUnknownFrame` / `SrcdocOfUnknownFrame` | **pass**（第 2 階段） |
| `srcdoc-frame-removed.toml` | intermittent `killed:DetachUnknownFrame` | **pass**（第 2 階段） |
| `random-actions-1.toml` | `killed:DetachUnknownFrame` | **pass**（第 2 階段） |
| `random-actions-2.toml` | intermittent `killed:DetachUnknownFrame` / `SrcdocOfUnknownFrame` | **pass**（第 2 階段） |
| `random-actions-2272246602.toml` | `killed:SrcdocOfUnknownFrame` | **pass**（第 2 階段） |
| `websocket-workers-churn.toml` | `killed:InvalidWebSocketRequest` | **pass**（第 2 階段） |
| `port-messages-past-the-limit.toml` | `killed:InvalidPortMessage` | 不再殺 renderer（超限溫和關閉，視 B4 後續改為全部送達）（第 3 階段） |
| `port-messages-queued.toml`（macOS） | `[expected.mac]` `killed:InvalidPortMessage` | 不再觸發 `InvalidPortMessage`（剩餘大流量屬 B4）（第 3 階段） |

---

## 5. 各瀏覽器的做法對照

（延續 [RFC 0203 `details.md`](../0203-process-boundary-roadmap/details.md) 實測與讀碼，並補核 Chromium 對應機制）

| 項目 | Chromium | Firefox | WebKit | machopo（RFC 0218 選案） |
| --- | --- | --- | --- | --- |
| **Referrer 長度** | `SecurityPolicy::GenerateReferrer`（Blink）與 `URLRequestJob`（net）**兩端都**剝帳密／`#fragment`，> 4,096 字降成 origin | 依 W3C §8.3 4,096 B 降級（未逐行核對 IPC 檢核） | 同左 | **1A**：兩端對齊 4,096 B＋`Option<BoundedString<4096>>` |
| **Render pass 上限** | 無 1,024 IPC 硬上限；`cc` cull 畫面外／零面積 pass，Viz 依 GPU 記憶體池化配置（1,100 個實測通過） | 未查 | 未查 | **2A**：維持 `MAX_RENDER_PASSES = 1024`，compositor 畫面外 cull＋超額降級攤平進父 pass（不白屏、不殺行程） |
| **物件銷毀交錯** | Mojo 多工獨立 interface pipe（每個 RFH／WebSocket／child surface 獨立 receiver），關閉即靜默丟棄在途訊息並立即釋放（frame／ws churn 實測全過） | IPDL sub-protocol actor（`__delete__` 協商關閉與在途忽略） | IPC receiver endpoint 反註冊後丟棄殘留訊息 | **3A**：單控制通道上抽出輕量 `RetiredSet<K>`＋`epoch` ack barrier，附 `Retirement.tla`／`Frames.tla` |
| **MessagePort 運送佇列** | 獨立 Mojo pipe，無 64 MiB Browser router 佇列與 `ships` 握手（160 MiB／640 MiB 全送達） | 透過 PBackground／MessagePortChild 移交 | 經 Network／UI process 中繼 | **4A**：保留 64 MiB 保護，超限改溫和關閉（`RetiredSet`＋雙邊 `PortClosed`）並修齊巢狀 transfer bug；大訊息送達交由 B4 |
| **送端預檢紀律** | 所有 `bad_message::ReceivedBadMessage` 皆假設守規矩 Blink 不觸發（送端先檢或安全回錯） | `KillHard` 僅用於被攻破 child | `MESSAGE_CHECK` 僅用於協定違規 | **5A**：`BAD_MESSAGE_LEGACY_PENDING_ALLOWED` 37→0，全 53 項歸類 `SenderChecked`／`CompromisedOnly` |

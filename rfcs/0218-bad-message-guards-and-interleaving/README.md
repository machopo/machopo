# RFC 0218：壞訊息理由逐一對過與交錯生命週期原語（A4）

- 開始日期：2026-12-15
- 完成日期：2026-12-16
- 狀態：✅ 已完成：2026-12-16
- 路線圖：[RFC 0203](../0203-process-boundary-roadmap/README.md) 的 A4（`roadmap.md` 的「軌道 A：把結果做對（不改資料怎麼走）」）；依賴 K1（[RFC 0204](../0204-process-boundary-checks/README.md)），與正在進行的 [RFC 0217](../0217-data-pipe-ring/README.md)／主幹線 B2 無核心模組衝突可並行
- 細節：[`details.md`](details.md)（37 項 `LegacyPending` 逐一盤點、Referrer 9 處裝填點、Compositor pass 建構、Frame Race A／B／C、WebSocket／MessagePort／Viz `SinkAuth` 交錯追蹤、剩餘送端缺口與瀏覽器對照）

## 摘要

將 [RFC 0203](../0203-process-boundary-roadmap/README.md) 的規則 4（兩邊都檢查：守規矩的 renderer 不管頁面做什麼都不被 Browser 判成壞訊息結束）全面落地，把 `BadMessageReason` 編譯期窮舉表剩餘的 37 項 `LegacyPending` 一次收斂至 **0**，並抽出輕量端點退役追蹤與 ack barrier 原語（附兩份 TLA+ 模型）根治跨行程物件生命週期交錯誤殺：

1. **Referrer 兩端對齊 4,096 bytes**：renderer 全部 9 條 `ResourceRequest` 建立路徑走共用 W3C Referrer Policy §8.3 清洗 helper（先剝帳密與 `#fragment`，超過 `4,096` bytes 降級為 `origin + "/"`），`ResourceRequest.referrer` 收斂為 `Option<BoundedString<4096>>`，Browser 檢查同步對齊 4,096 bytes。
2. **Compositor `MAX_RENDER_PASSES`（1,024）送端 cull 與降級攤平**：維持 protocol 單幀上限 `1,024`，在 `compositor` 建置 pass 時先略過畫面外／零面積群組，滿 1,023 個子 pass 後將超額群組降級攤平直接畫進父 pass，消除 debug build panic 與 release build `FrameSink(TooManyRenderPasses)` 誤殺。
3. **輕量 `RetiredSet<K>`＋單調 `epoch` ack barrier 原語（附 `Retirement.tla` 與 `Frames.tla`）**：統一解決 Frame 三條交錯競態（Race A `Remote` 未查退役表、Race B `SwapRemoteToLocal`～`CommitNavigation` `Speculative` 視窗、Race C `detach_nodes` 未退役子孫與 `add_child_from` 未退役新子 token）、WebSocket worker 終止交錯與固定 1,024 FIFO 驅逐，以及 Viz `SinkAuth` 單幀捲出裁切誤 prune。
4. **MessagePort 超限溫和關閉與 Transfer 交錯修復**：保留 64 MiB／256 MiB 運送佇列保護，將超限關閉改為正常生命週期終止（雙邊送 `PortClosed`＋`RetiredSet` 寬容在途 `ships()`，送端超額早停），並修齊 3 處巢狀 port transfer 與 `MAX_PENDING_RELEASES = 64` 誤殺 bug。
5. **`LegacyPending` 全數清零（37 → 0）**：補齊 `UnknownLoader`（所有無 loader／`loader: 0` 文件路徑）、`InitiatorMismatch`（detached 同站跨源 fallback 檢查）、`InvalidBlobRequest`（`to_request_body_parts`／`BlobData::compose`／`register_composite` 及 Browser 2 處補查 `lease.broken_error()`）、`InvalidPostData`（`<form>` 4,096 項與 64 MiB）、`DevToolsSessionStateTooLarge`（1 MiB 略過保留前版）、`Channel`（`WebDriverValue` 送端與輸入端 32 層深度上限與 `toJSON` 循環保護）、`UnknownLocalRoot`（`DestroyLocalRoot` 跨 Compositor FIFO 屏障）、URL 超過 2 MiB 的 `javascript:` 與 `DidOpenDocumentInputStream` 邊界、`FontRequest` 與 `EventSource` 驗證，並完成其餘理由稽核、常規頁回歸測試與假 renderer 反面測試。

## 動機

目前 `crates/browser/src/bad_message.rs` 共有 53 種 `BadMessageReason`（5 種 `SenderChecked`、11 種 `CompromisedOnly`、**37 種 `LegacyPending`**）。經由 [RFC 0203](../0203-process-boundary-roadmap/details.md) 的實測與本次針對最新 `main` 的全碼盤點（詳見 [`details.md`](details.md)），未遭攻破的正常頁面仍可透過四大類原因讓誠實的 renderer 被 Browser 判為壞訊息殺掉：

- **僅 Browser 端檢查上限（無送端對應保護）**：
  - **Referrer**：`long-hash-referrer`（16 MiB `#fragment`）與 `long-url-referrer`（100 KiB `pushState`）呼叫 `fetch()` 時，renderer 原樣送上完整 URL，Browser 在剝 `#fragment` 前先驗 `> 64 KiB` 即殺 `InvalidReferrer`。
  - **Render pass**：`render-passes.html`（1,100 個 12×12 `backdrop-filter`）超過 `MAX_RENDER_PASSES = 1024`，compositor `fit_to_limits` 只裁 quads 不處理 pass，debug build `debug_assert` panic 停幀、release build 送出後被殺 `FrameSink(TooManyRenderPasses)`。
  - **Blob／表單／DevTools／WebDriver／無 loader 文件**：`to_request_body_parts` 未查 4,096 項／64 MiB inline、Browser 2 處漏查 `lease.broken_error()`、`register_composite` 忽略 send 失敗、表單漏查 4,096 項（~2,047 檔即殺 `InvalidPostData`）、`SessionStates::tell` 未查 1 MiB（`DevToolsSessionStateTooLarge`）、`WebDriverValue` 缺送端深度限制（~63 層撞 `ipc::codec::MAX_DEPTH = 128` 殺 `Channel`）、4 處無 loader 文件 fallback 送 `loader: 0`（`UnknownLoader`）。
- **Frame 與導覽交錯競態（波及 12 種 `*UnknownFrame`、`CommitOfNoNavigation` 與 `ProcessLockMismatch`）**：
  - `frame-churn`、`srcdoc-frame-removed`、`random-actions-1`/`2`/`2272246602` 與 `test.py boundary --explore` 穩定重現 `DetachUnknownFrame`／`SrcdocOfUnknownFrame`（及實測過的 `CommitOfNoNavigation`），根因為 Race A（`resolve_owner_child_token` `Remote` 分支不查 `retired_remote_tokens`）、Race B（`SwapRemoteToLocal` 與 `CommitNavigation` 之間的 `Speculative` 視窗把所有訊息含 `OpenStorageArea` 誤判成未知／`ProcessLockMismatch`）與 Race C（`detach_nodes` 移除子樹不退役子孫、`add_child_from` 遇 retired parent 不退役新子 token）。
- **WebSocket 與 Viz `SinkAuth` 交錯競態**：
  - `websocket-workers-churn` 必殺 `InvalidWebSocketRequest`（worker 離線拒 `Open` 走 `answer_failed` 沒入 `recently_closed`），且固定 1,024 筆 FIFO `recently_closed` 在高頻開關時會驅逐舊 id；
  - `SinkAuth::validate_message` 看到任何一幀沒引用 revoked `(child_sink, embed_token)` 就清除它，跨站 iframe 捲出視窗一幀再捲回即殺 `FrameSink(EmbedsSurface)`。
- **MessagePort 運送佇列超限與巢狀 Transfer 協議錯誤（`InvalidPortMessage`）**：
  - `port-messages-past-the-limit`（及 macOS `port-messages-queued`）超過 64 MiB 運送佇列時 `PortRouter` 靜默刪除 port，緊接的 UI thread `RouteMessageEvent` 驗 `ships()` 必殺送端；另有 `close_end` 漏通知 `port.home`、巢狀 port 轉移固定順序必殺、前手尚未完成釋放競態、與 `MAX_PENDING_RELEASES = 64` 誤判 `Action::Bad`。

### 目標

1. 守規矩的 renderer 不論頁面行為如何，不再觸發任何 `BadMessageReason`。
2. `crates/browser/src/bad_message.rs` 與 `scripts/sanity.py` 的 `BAD_MESSAGE_LEGACY_PENDING_ALLOWED` 從 **37 降至 0**，全部 53 種理由皆歸類為 `SenderChecked` 或 `CompromisedOnly` 且附常規頁回歸測試與假 renderer 反面測試。
3. 落地輕量端點退役原語 `RetiredSet<K>`＋`epoch` ack barrier，新增 `Retirement.tla` 與 `Frames.tla` 兩份 TLA+ 模型並由 TLC 驗證所有不變式與 `Mutation` 反例，納入 `sanity.py tla` 指紋保護。
4. 讓 `tests/boundary/` 對應 A4 的壓力情境（`long-hash-referrer`、`long-url-referrer`、`render-passes`［解除停幀與誤殺］、`port-messages-past-the-limit`、`frame-churn`、`srcdoc-frame-removed`、`random-actions-1`、`random-actions-2`、`random-actions-2272246602`、`websocket-workers-churn`）轉為不誤殺並更新預期，並擴充 `random-actions.html` 探索覆蓋率。

### 不在範圍內

- **大訊息與多接收端佇列滿（`QueueFull`）**：`broadcast-to-another-tab`、`post-messages-at-once`、`port-messages-queued`（640 MiB 撞 256 MiB 通道佇列）與 `canvases-every-frame` 歸屬 **B4／B5**；A4 只負責消除其中的 `InvalidPortMessage`（macOS）與 `TooManyRenderPasses` 誤殺。
- **單幀 1,000+ 個小元素各自配置 `CreateSharedImage` 造成 Win/Mac `browser-memory`**：歸屬 **B5** 的 per-process shared image 預算。
- **WebSocket 改逐 frame 轉送與收訊背壓**：歸屬 **B3**；A4 只修 `InvalidWebSocketRequest` 的交錯誤殺與退役回收。
- **授權檢查與被攻破 renderer 存取本機管理 port（規則 8）**：歸屬 **E1**。
- **一般非 `BadMessageReason` 的資源跟隨主人清理（規則 5）**：歸屬 **A3**。

### 已解決的 `docs/limitations.md` 條目

- 「隔離」的「正常的頁面會讓 renderer 被 Browser 結束的情況」：
  - 刪除原 (2)（文件的 URL 超過 64 KiB 之後發的請求：referrer 未先縮短）
  - 刪除原 (3)（對 `MessagePort` 送超過 64 MiB 再 transfer 不再觸發 `InvalidPortMessage` 或 `QueueFull` 殺 renderer；送端早停並改為溫和關閉該 port，大訊息完整送達留待 B4）
  - 刪除原 (5)（一個畫面裡超過 1,023 個 render pass 被當成壞訊息／debug panic）
  - 刪除原 (7)（上一層移除正在換 process 的 iframe：`DetachUnknownFrame`／`SrcdocOfUnknownFrame`）
  - 刪除原 (8)（worker 開 WebSocket 還在建立時 worker 被終止：`InvalidWebSocketRequest`）
- 「WebDriver 和自動化」補充 `WebDriverValue` 32 層巢狀上限與 `DevToolsSessionState` 超過 1 MiB 保留前版快照的既有行為說明。

## 設計概要

從寫網頁的人與使用者的角度看：

- 頁面在 16 MiB `location.hash` 或 100 KiB `pushState` URL 下發 `fetch()`／XHR／資源載入時，會與 Chrome 一致自動將 `Referer` 降級為 `origin + "/"`，不再讓分頁當掉。
- 單一畫面出現超過 1,023 個可見 `backdrop-filter`／`filter` 元素時，前 1,023 個保留離屏特效，超出部分自動降級直接畫進父層，頁面維持流暢繪製不白屏、不當掉。
- 快速建立／導覽／切換 `srcdoc`／移除跨站 iframe、跨站 iframe 捲出又捲回視窗、或快速建立與終止正在開 WebSocket 的 worker 時，頁面與分頁正常運作，不再偶發當成壞訊息崩潰。
- 對尚未交接的 `MessagePort` 預先塞入超過 64 MiB 再 transfer、或在轉移途中包含巢狀 `MessagePort` 時，超限改為溫和關閉該 port，不再殺掉發送端分頁。
- 對已脫離文件的初始 `about:blank` 建 worker／發請求、上傳含 >4,096 段的複合 blob／multipart 表單、或以 WebDriver 傳回深層巢狀物件時，回傳標準錯誤而非結束分頁。

從之後改程式的人看：

- `crates/protocol` 新增的 `retirement` 模組提供輕量的 `RetiredSet<K>`＋`Epoch` 原語，搭配 `crates/protocol/tla/` 新增的 `Retirement.tla` 與 `Frames.tla`；之後新增任何雙端有編號物件（如 Audio／WebGPU handle）只需複用 `RetiredSet<K>` 與 ack barrier，不必手寫有漏洞的固定 FIFO。
- `crates/browser/src/bad_message.rs` 的 `LEGACY_PENDING_ALLOWED` 歸零（`BAD_MESSAGE_LEGACY_PENDING_ALLOWED = 0`），任何新增 `BadMessageReason` 必為 `SenderChecked` 或 `CompromisedOnly` 並附回歸測試。

## 詳細設計

### 1. Referrer 兩端對齊 4,096 bytes（決定 1A）

- **常數與線材型別**（`crates/protocol/src/network.rs`）：
  - `pub const MAX_REFERRER_URL: usize = 4096;`（與 `crates/net/src/referrer.rs` 的 `MAX_REFERRER_LENGTH = 4096` 以 compile-time assert 綁定相等）。
  - `ResourceRequest.referrer` 改為 `Option<BoundedString<MAX_REFERRER_URL>>`（移除 `#[wire_len(legacy_unbounded)]`，`scripts/sanity.py` `network.rs` 32→31）。
- **共用送端清洗 helper**（`crates/protocol/src/network.rs` 或 `crates/renderer` 共用模組，無須依賴 `net`）：
  - `pub fn sanitize_referrer_for_ipc(raw: &str, initiator_lock: Option<&url::Origin>, require_same_origin: bool) -> Option<BoundedReferrerUrl>`：
    1. 用 `url::Url::parse(raw)` 解析，僅接受 HTTP(S) tuple origin（對齊 `net::referrer::strip_url`），剝除 username、password 與 `#fragment`。
    2. 若 `require_same_origin`（`RequestDestination::Empty`：`fetch`／XHR／`sendBeacon`／`EventSource`）且非 opaque，核對 `parsed.origin() == lock`，不符回 `None`。
    3. 若序列化長度 `<= MAX_REFERRER_URL`（4,096），封裝為 `BoundedString::try_new(s)` 回傳；否則降級為 `format!("{}/", parsed.origin().ascii_serialization())`，若降級後仍 `<= MAX_REFERRER_URL` 回傳，否則回 `None`。
- **涵蓋全部 9 處 renderer 裝填路徑**（見 [`details.md`](details.md)）：`loader.rs`（`fetch`/XHR/`sendBeacon`/worker `fetch`/sync XHR）、`eventsource.rs`、`worker_thread.rs`（worker 主腳本、`importScripts`、worker module import）、`documents.rs`（`<img>`/CSS 背景圖、`<script>`/module、`<link rel=stylesheet>`、`@font-face` 含 `sheet_url` 分支）。
- **Browser 驗證**（`crates/browser/src/render_process_host.rs` `sanitize_referrer`）：保留檢查 `raw.len() <= MAX_REFERRER_URL`（編譯期已守住）與 `RequestDestination::Empty` origin lock 檢查，將 `InvalidReferrer` 升為 `BadMessageGuard::SenderChecked`。

### 2. Compositor `MAX_RENDER_PASSES` 送端 cull 與降級攤平（決定 2A）

- **維持 protocol 上限**：`crates/protocol/src/viz.rs` 保持 `MAX_RENDER_PASSES = 1024`。
- **Compositor 建置階段守衛**（`crates/compositor/src/layer_tree_host_impl.rs`）：
  1. **畫面外與零面積 cull**：在 `render_surfaces`／`draw_group` 遞迴進入子 `Group` 之前，計算該群組投影到 root viewport 的可見外框；若與 root viewport 不相交或寬高為 0（且無子孫需要為父 pass 提供可見內容），直接略過不建立子 `CompositorRenderPass`。
  2. **超額降級攤平（inline）**：於 `draw_group` 維護剩餘子 pass 預算 `remaining_sub_passes: usize`（初始值 `MAX_RENDER_PASSES - 1 = 1023`，保留 1 格給 root pass）。
     - 當 `remaining_sub_passes > 0`：扣除 1 格並照常建立子 `CompositorRenderPass` 與對應 `RenderPassDrawQuad`。
     - 當 `remaining_sub_passes == 0`：該 `Group` **不建立新 pass**，直接把其自身圖層與子群組以正確合成的 transform／clip 攤平錄製進目前正在繪製的父 `CompositorRenderPass`（捨棄該超額群組的離屏濾鏡／`backdrop-filter`／獨立 surface，保留其內容繪製）。
  3. 保留 `debug_assert_eq!(frame.check(true), Ok(()))` 作為送端不變式防線，確認任何輸入（包含 1,100+ `backdrop-filter` 與深層巢狀群組）均滿足 `render_pass_list.len() <= MAX_RENDER_PASSES` 且不再觸發 panic 或 `TooManyRenderPasses`。

### 3. 輕量 `RetiredSet<K>`＋`epoch` ack barrier 原語與交錯修復（決定 3A）

- **輕量原語模組**（於 `crates/protocol/src/` 新增 `retirement.rs`）：
  - 純資料結構、零執行緒／通道耦合、零 closure（守住 `sanity.py boundary`）、不依賴 `browser` 或 `renderer`：
    ```rust
    /// Monotonic barrier epoch paired with retired object IDs so the browser
    /// tolerates in-flight renderer messages until the renderer acknowledges
    /// applying the retirement, then reclaims entries deterministically.
    pub struct RetiredSet<K: Eq + Hash, V = ()> {
        max_entries: usize,
        current_epoch: u64,
        acked_epoch: u64,
        entries: HashMap<K, (u64, V)>,
        by_epoch: VecDeque<(u64, K)>,
    }
    ```
  - 核心方法（全部使用 `checked_add`／飽和防溢位，預設硬上限 `MAX_RETIRED_ENTRIES = 65_536`）：
    - `try_retire`／`try_retire_with`／`try_retire_at_with`／`try_retire_batch_with`／`try_retire_batch_at_with` -> `Result<u64, RetiredOverflow>`：配發遞增（或外部共享遞增）`epoch`，寫入 `entries` 與 `by_epoch`；達上限時回傳 `Err(RetiredOverflow)` 由 Browser 顯式結束 renderer，絕不靜默驅逐舊項。
    - `contains(&self, key: &K) -> bool`、`get(&self, key: &K) -> Option<&V>`：O(1) 查詢 `key` 是否處於退役寬限期內。
    - `ack(&mut self, epoch: u64) -> Result<(), InvalidAck>`（與回傳回收鍵列表的 `ack_reclaimed`、`ack_up_to`、`ack_up_to_reclaimed`）：驗證 `epoch <= current_epoch`（偽造超前 epoch 拒絕），若 `epoch > acked_epoch` 則推進 `acked_epoch` 並從 `by_epoch` 前端彈出所有 `<= acked_epoch` 項目（僅在 `entries.get(&k)` 的 epoch 相符時移除，避免誤刪重入項）。
    - `len(&self) -> usize`、`current_epoch(&self) -> u64`、`acked_epoch(&self) -> u64`、`clear(&mut self)`。
- **三個子系統接線**：
  1. **Viz `SinkAuth`（`crates/browser/src/render_process_host.rs`、`crates/protocol/src/viz.rs`、`crates/compositor/`）**：
     - `CompositorFrameMetadata` 新增 `pub embed_epoch: u64`（8 bytes 固定長度）。
     - `SinkAuth::revoke_embed` 改呼叫 `revoked.try_retire((child_sink, embed_token))` 取得 `epoch`，隨 `SetRemoteFrameSurface`／`ChildFrameCrashed`（或獨立 `SetEmbedEpoch`）下發給父 renderer；父 main thread 套用後將最高已套用 `embed_epoch` 傳給 compositor，由下一幀 `CompositorFrameMetadata.embed_epoch` 帶回。
     - `SinkAuth::validate_message` 移除原本「單幀未引用即 `retain` 清除」的錯誤邏輯，改為 `revoked.ack(frame.metadata.embed_epoch)`；捲出視窗再捲回絕不提前清除 `revoked`，徹底根除 `FrameSink(EmbedsSurface)` 誤殺。
  2. **FrameTree 與跨行程切換（`crates/browser/src/frame_lifecycle.rs`、`crates/browser/src/frame_tree.rs`、`crates/browser/src/web_contents.rs`、`crates/browser/src/site_instance.rs`、`crates/renderer/src/render_thread/`）**：
     - 抽出 `crates/browser/src/frame_lifecycle.rs` 作為共用狀態機，以每 renderer 共用單調 `frame_lifecycle_epoch: u64` 搭配 `RetiredSet<RetiredFrameToken, Option<FrameTreeNodeId>>`（以及 `Hosted.retired_roots` 同步遷移為 `RetiredSet<LocalFrameToken>`）；`SwapLocalToRemote`、`SwapRemoteToLocal`、`DestroyLocalRoot`、`DeleteRemoteFrame` 與 `RetireFrameEpoch` 攜帶 `retire_epoch`，renderer main thread 處理後於事件迴圈空閒或達水位 64 時合併回送 `RendererHostMsg::AckFrameLifecycleEpoch(u64)` 確定性回收（偽造未來 epoch 立刻回報壞訊息）。
     - **修 Race A**：`classify_owner_child_token` 的 `FrameToken::Remote` 分支統一查詢 `FrameLifecycle`，命中已退役 remote proxy 時回傳 `OwnerChildResolution::Retired`（靜默忽略 `DidDetachFrame`／`DidChangeSrcDoc`／`DidChangeFramePolicy`，`BeginNavigation` 則走 remote fallback）。
     - **修 Race B**：收斂 `SwapRemoteToLocal`～`CommitNavigation` 之間的 `Speculative` 視窗：
       - `resolve_owner_child_token`、`resolve_local_frame` 與 `web_contents.rs` 各路由點（`BeginNavigation`、`OpenUrl`、`CreateNewWindow`、`GoToEntryAtOffset`、`DidFocusFrame`、`DidUpdateReferrerPolicy`、`DidCommitSameDocumentNavigation`、`DidOpenDocumentInputStream`、`DidChangeName`、`UpdateState`、`OpenStorageArea`）明確區分 `Speculative(node_id)` 與未知 token：對 owner 的 `DidDetachFrame` 取消導覽、退役 `new_local` 並移除節點；`DidChangeSrcDoc`／`DidChangeFramePolicy`／`DidChangeName` 直接更新該節點；對 child 在 commit 前發出的暫態請求安全回空或靜默吸收，並在 renderer `LocalRootWidget.uncommitted_swapped_locals` 阻擋未 commit `SwapRemoteToLocal` 的非預期 `javascript:` commit。
     - **修 Race C**：`teardown_removed_nodes` 移除子樹時將全部節點的 local tokens 與 remote proxies 退役寫入對應 renderer 的 `FrameLifecycle`；`DidCreateChildFrame` 命中 `Retired` 或 `Speculative` 父節點時同步將新 `frame` token 退役並發送 `RetireFrameEpoch`；`discard_speculative` 退役 `spec.local_token`；`cleanup_unused_renderer_proxies` 不在存活 renderer 上提前清空退役表並將刪除的 proxy 帶 `retire_epoch` 退役。
  3. **WebSocket（`crates/browser/src/websocket.rs`、`crates/browser/src/render_process_host.rs`、`crates/net/src/websocket.rs`、`crates/renderer/src/websocket.rs`、`crates/renderer/src/worker_thread.rs`）**：
     - 當 `DedicatedWorkerGone`／`unregister_shared_worker` 或達 `MAX_WEBSOCKETS_PER_RENDERER` 拒收 `WebSocketHostRequest::Open` 走 `retire_and_answer_failed` 時，同步退役 `socket_id`，使後續在途 `Close`／`Abort`／`SendChunk`／`AddReceiveQuota` 靜默吸收，不再殺 `InvalidWebSocketRequest`。
     - 以 per-thread `HashMap<Option<WorkerToken>, RetiredSet<u64>>`（共享 per-renderer 全域 `MAX_RETIRED_ENTRIES` 上限，取代固定 1,024 筆 FIFO `RecentlyClosed`）配合 `WebSocketClientEvent::Closed { ..., retire_epoch }` 與 `WebSocketHostRequest::{AckEpoch { worker, epoch }, WorkerDone { worker }}`：因 main thread 與各 dedicated worker thread 為獨立執行緒，分桶避免跨執行緒 ack 提早回收尚未處理的退役項；`ToRenderer::event(Closed)` 於鎖內序列化配號與送訊保證跨 tokio task 嚴格單調；並以 `LiveSocket::{Opening, Open}` 避免 `NetworkContext` 關閉時同步 `emit_closed` 造成鎖重入死鎖。renderer 端於空閒或達水位 64 合併回送 `AckEpoch`，worker 結束（含 `Drop`）時於 `abort_all()` 後發送 `WorkerDone` 整桶回收。

### 4. MessagePort 超限溫和關閉與 Transfer 交錯修復（決定 4A）

- **`PortRouter` 整合 `RetiredSet<PortId>`**（`crates/browser/src/port_router.rs`）：
  - 維持 `PORT_QUEUE_LIMIT = 64 << 20`（抽至 `protocol::renderer::PORT_QUEUE_LIMIT` 兩端編譯期對齊）與 `SENDER_QUEUE_LIMIT = 256 << 20`。
  - `close_end(id)` 同時通知所有仍受影響的 renderer（`port.home`、`port.carrier`、`port.held`、`port.pending_releases` 與 `peer.home`），對從 `ports` 移除的端點將 `PortId` 寫入對應 renderer 的 `RetiredSet<PortId>`（超限設 `retired_overflowed` 僅在肇事行程端觸發終止、不波及無辜對端），並於 `RendererMsg::PortClosed { port, retire_epoch }` 附帶單調 `retire_epoch`。
  - **跨執行緒 Ack 屏障**：Renderer IO thread 收到非零 `retire_epoch` 立即移除 `bridged` 端點，再透過輕量 `Arc` 屏障對 main thread 與當下存活的 worker threads 各派一次空 task，全部過關後合併送出 `RendererHostMsg::AckPortEpoch(u64)`；Browser IO thread 順著同一條 IO → UI FIFO 佇列轉交 UI thread 執行 `router.ack(renderer, epoch)`，徹底消除兩端跨執行緒超車。
  - **全面收緊未知 `PortId`**：`PostPortMessage`、`ReleasePort`、`PortReleaseDone`（含 `shipped` 內嵌 port 與防重複）、`ClosePort`、`RouteMessageEvent`（`ships`）與 `ConnectSharedWorker`（`claim`）全面統一以「在 `ports` 中或在 `retired[renderer]` 中」寬容交錯，未核發或已 ack 回收之偽造 `PortId` 一律判 `InvalidPortMessage`。
  - **送端提早截止**（`crates/renderer/src/port_bridge.rs`）：`PortBridge::export` 初始排空預塞訊息時累計位元組數，達 `PORT_QUEUE_LIMIT`（64 MiB）即停止 `codec.encode` 與送出剩餘預塞訊息，關閉本地 `peer` 端點並送 `ClosePort`，避免把數百 MiB 必丟資料塞進控制通道。
  - **修復 3 處巢狀 port transfer 與 `MAX_PENDING_RELEASES` bug**：
    1. `PortReleaseDone { port: X, pending }` 驗夾帶的巢狀 port `N` 時，合法接納 `N.carrier == Some(R)`（`export(X)` 先呼叫 `export(N)` 送出 `ReleasePort{N}`／`ExportPort{N}`）、`N.home == Some(R)`（包含 `N.held == Some(Q)` 前手 Q 尚未完成 `PortReleaseDone{N}` 的合法競態，並於清除 `N.home` 時同步撤銷對 `R` 的 lane 授權）與已退役 `N`，防重複並將 `N` 掛接至目標運送鏈而非判 `Action::Bad`。
    2. `ReleasePort` 達 `MAX_PENDING_RELEASES = 64` 時，改為呼叫 `close_end` 溫和關閉該 port 並通知雙方，不再 `Action::Bad` 殺無辜轉移者。
    3. IO thread `renderer_gone(R)` 與 UI thread 殘留 `RouteMessageEvent`／`ConnectSharedWorker` 交錯時，已離場 renderer 的殘留事件直接忽略而不誤記 `InvalidPortMessage`。

### 5. `BadMessageReason` 37 項 `LegacyPending` 全數清零（決定 5A 與決定 9）

- **補齊剩餘送端／Browser 實質缺口**：
  1. **`UnknownLoader` 與 `InitiatorMismatch`**：`worker_thread.rs`（`WorkerLoaders::of -> Option<u64>`，過濾 `None`／`Some(0)` 並保留 `SharedWorker` 巢狀 `Worker(0)`）、`documents.rs`（`commit_child` 不寫入 `0`、`send_request_with_initiator`／`start_css_refetches`／`@font-face`／`start_fetch`／`fetch_sync`／`RendererCookieHost`）、`loader.rs`（`BlobUrls::register`）、`eventsource.rs`、`websocket.rs` 與 `broadcast_channel.rs` 一律擋下 `loader == 0` 並本地失敗；`dom_api/src/engine.rs` `load_origin` 僅允許 opaque 或同源 detached 文件借用 `frame_document` fallback loader，防止同站跨源誤送 `InitiatorMismatch`。
  2. **`InvalidBlobRequest`**：
     - `crates/dom/src/blob.rs` 新增 `MAX_REMOTE_BLOB_ITEMS = 4_096`、`BodyData::part_count()`，將 `RemoteBlobTransport::register_composite` 回傳型別改為 `Option<RemoteBlobId>`，於 `BlobData::compose` 檢查 `wire_parts.len() <= MAX_REMOTE_BLOB_ITEMS` 並於 `register_composite` 失敗時轉為 `BlobBacking::Broken`；
     - `crates/renderer/src/blob.rs` 以編譯期斷言綁定 `MAX_REMOTE_BLOB_ITEMS == MAX_BLOB_ITEMS`，`to_request_body_parts` 回傳 `Option<Vec<RequestBodyPart>>`（於複製進 `BigBuffer` 前先擋下 `> MAX_BLOB_ITEMS` 或 inline `> 64 MiB`，讓呼叫端走本地網路失敗不發無效 IPC），`RendererBlobTransport::register_composite` 檢查 `parts.len() <= MAX_BLOB_ITEMS` 並以 `to_browser.send(...).ok()?` 取代舊 `let _ =` 債（`crates/renderer/src/blob.rs` `LET_UNDERSCORE_EXPECT_ALLOWED` 2→1）；
     - Browser `crates/browser/src/storage_partition.rs`（`resolve_request_body_parts`）與 `crates/browser/src/render_process_host.rs`（`RegisterBlobUrl`）對齊 `resolve_serialized_blobs` 與 `resolve_write_blobs`，先檢查 `lease.broken_error().is_some()` 放行 0-byte `Broken` stub，不再因複合 blob 預算超額轉 `Broken` 後再上傳／建 URL 而誤殺 renderer。
  3. **`InvalidPostData`**：`crates/dom_api/src/forms.rs` 與 `crates/renderer/src/blob.rs` `to_post_data -> Option<PostData>` 補查 `body.part_count() <= MAX_BLOB_ITEMS`（4,096）與 `MAX_FORM_POST_BODY_BYTES`（64 MiB），超限直接於本地拒絕送出，不發無效 IPC。
  4. **`DevToolsSessionStateTooLarge`**：`crates/renderer/src/render_thread/devtools.rs` `SessionStates::tell` 送前檢查 `state.bytes() > DevToolsSessionState::MAX_BYTES`（1 MiB），超限記 `tracing::warn!` 並略過同步（保留 `self.told` 與 Browser 端上一筆合法快照以維持原子一致）。
  5. **`Channel`（`WebDriverValue` 深度）**：全數靜態盤點 `crates/protocol/src/` 後確認 `WebDriverValue` 為唯一可由頁面／自動化任意巢狀的遞迴線材型別（`WebDriverValue::Object` 每層耗 3× `ipc::codec` 深度）。新增 `protocol::webdriver::MAX_WEBDRIVER_VALUE_DEPTH = 32`（最壞深度 `3*32 + 5 = 101 <= 128`，保留 27 層餘裕，不調高 `ipc::codec::MAX_DEPTH`），同步套用於 `WebDriverValue::from_json`、`dom_js::webdriver::clone`（於呼叫 `toJSON()` 前先壓入 `seen` 並遞增 `depth`，同時擋下自我循環與無限新物件鏈）與 `renderer` `webdriver_commands::value_out`。
  6. **`UnknownLocalRoot` 跨 Compositor 屏障**：`compositor::proxy_main` 新增 FIFO `CompositorTask::Barrier` 與 `CompositorHandle::post_barrier`，`renderer::task_queue` 新增 `MainThreadTask::FrameLifecycleBarrier(u64)`；`RenderThread` 收到帶 `retire_epoch > 0` 的 `DestroyLocalRoot` 時，於 `ProxyMain::drop` 送出 `CompositorTask::Shutdown(local_root)` 之後排入屏障，待 Compositor 析構並回報主執行緒後才推進 `unblocked_frame_lifecycle_epoch` 與 `AckFrameLifecycleEpoch`，確保 `retired_roots` 絕不在 Compositor 在途回覆前提前回收，`UnknownLocalRoot` 歸為 `SenderChecked`。
  7. **URL 邊界與其餘理由稽核**：
     - `documents.rs` 抽出 `bounded_javascript_commit_url`（逾 2 MiB 保留 `"javascript:"` 以通過 Browser `RENDERER_COMMIT` 檢查而非退回 `about:blank#blocked`）與 `bounded_opened_document_url`（逾 2 MiB HTTP(S) tuple 降級為 `origin + "/"` 確保後續 `pushState` 同源可重寫）；
     - `font_data.rs` 補齊 `fallback` 4-byte ASCII 字母驗證、`files` 空切片略過與按 `FONT_FILES_PER_CALL` 分塊；`eventsource.rs` 過濾 `EventSourceRequest::is_valid_last_event_id`；
     - 最終 20 項中僅 `UnknownFrameSink` 歸類為 `CompromisedOnly`，其餘 19 項（含 `UnknownLocalRoot` 與 `ProcessLockMismatch`）全數歸類為 `SenderChecked` 並補齊常規頁回歸測試與 11 項 `bad_messages.rs` 假 renderer 案例；`scripts/sanity.py` 的 `BAD_MESSAGE_LEGACY_PENDING_ALLOWED` 降至 **0**，`crates/browser/src/bad_message.rs` 的 `LEGACY_PENDING_ALLOWED` 清空為 `&[]`。

### 6. TLA+ 模型（決定 6A）與探索器擴充

- **`Retirement.tla`**（新增於 `crates/protocol/tla/`）：
  - `\* describes` 指向 `crates/protocol` 新增的 `retirement` 原語檔與 SHA-256 指紋。
  - 狀態：Browser `live`／`retired`（附 `epoch`）、`browser_to_renderer` 與 `renderer_to_browser` 雙向 FIFO 佇列、renderer 已知 `known` 與已送 ack。
  - 不變式：`TypeOK`、`NoFalseBadMessage`（守規矩 renderer 在途合法訊息絕不誤判壞訊息）、`ForgedAlwaysRejected`（未曾核發編號必判壞訊息）、`ReclaimedAfterAck`（通道清空且 ack 後 `retired` 為空）。
  - `Mutation` 反例：至少涵蓋「未等 ack 即清除（模擬單幀 prune）」、「固定小容量 FIFO 驅逐」、「漏記退役（模擬 worker `answer_failed`）」、「無條件放行未知編號（破壞 `ForgedAlwaysRejected`）」。
- **`Frames.tla`**（新增於 `crates/protocol/tla/`）：
  - `\* describes` 指向 `crates/browser/src/frame_lifecycle.rs` 的 SHA-256 指紋，不綁整個 `frame_tree.rs` 或 `web_contents.rs`。
  - 模型化主／子／孫三層 frame、跨行程 `SwapLocalToRemote`、`SwapRemoteToLocal`＋`CommitNavigation` 兩步交錯、子樹移除與 `RetireFrameEpoch` 訊息。實作期間 TLC 曾針對 `NoFalseBadMessage` 抓到關鍵協定條件：`SwapRemoteToLocal(R1 -> L2)` 必須與緊隨其後的 `CommitNavigation(L2)` 配對入列於同一條 FIFO 通道，使回應 pre-commit `DidCreateChildFrame(L2, LG)` 的 `RetireFrameEpoch` 必排在 `CommitNavigation(L2)` 取代 placeholder 文件並銷毀 `LG` 之後（與 `web_contents.rs` 實作一致，模型明確納入後通過全部檢查）。
  - 不變式：`TypeOK`、`NoFalseBadMessage`（涵蓋 Race A／B／C）、`ConvergesWhenQuiescent`（通道清空後兩端 live 集合一致）。
  - `Mutation` 反例：涵蓋「`Remote` 分支忘查退役表（Race A）」、「`Speculative` 誤判未知（Race B）」、「`detach_nodes` 漏退役子孫（Race C）」、「子節點附於已退役父節點未退役」等。
- **Windows `check.py` 相容性**：`crates/protocol/tla/check.py` 與 `crates/ipc/tla/check.py` 補上 `JAVA_HOME/bin/java.exe` 候選路徑。
- **擴充 `tests/boundary/pages/random-actions.html`**：在既有 K2 隨機探索器補上長 referrer `fetch`、巢狀 `MessagePort` transfer、worker WebSocket churn、nested iframe `srcdoc`/移除組合，於第 4 階段跑 `--explore 20` 驗證 0 非預期。

### 測試

完整驗收指令與四個階段的測試、TLA+、mutation test、boundary／`--explore 20` 與 WPT 結果見 [`progress.md`](progress.md)。

### 分階段

| 階段 | 內容 | 結束時看得到的 |
| --- | --- | --- |
| 第 1 階段 | Referrer 兩端對齊 4,096 bytes（`Option<BoundedString<4096>>`＋9 處清洗）＋Compositor `MAX_RENDER_PASSES` 畫面外 cull 與降級攤平 | `long-hash-referrer.toml`、`long-url-referrer.toml` 全轉綠；`render-passes.toml` 不再 debug panic 或殺 `TooManyRenderPasses`；`InvalidReferrer` 升 `SenderChecked`、`network.rs` `legacy_unbounded` 32→31 |
| 第 2 階段 | 輕量 `RetiredSet<K>`＋`epoch` ack barrier、TLA+ 模型（`Retirement.tla`、`Frames.tla`＋`check.py` Windows 修正）、Frame Race A／B／C、WebSocket 交錯與 Viz `SinkAuth` | `test.py tla` 與 `sanity.py tla` 全過；`frame-churn`、`srcdoc-frame-removed`、`random-actions-1`/`2`/`2272246602`、`websocket-workers-churn` 全轉綠；15 種 Frame／WS／Viz `BadMessageReason` 升 `SenderChecked` |
| 第 3 階段 | MessagePort 64 MiB 超限溫和關閉（複用 `RetiredSet`＋雙邊 `PortClosed`＋送端早停）＋修復 3 處巢狀 port transfer 與 `MAX_PENDING_RELEASES` bug | `port-messages-past-the-limit.toml` 不再殺 renderer（macOS `port-messages-queued` 不再觸發 `InvalidPortMessage`）；`InvalidPortMessage` 升 `SenderChecked` |
| 第 4 階段 | 補齊剩餘 5 項實質缺口（`UnknownLoader`、`InvalidBlobRequest`、`InvalidPostData`、`DevToolsSessionStateTooLarge`、`WebDriverValue` 深度）＋稽核其餘 13 種並補齊測試＋擴充 `random-actions.html` 與結案文件 | `BAD_MESSAGE_LEGACY_PENDING_ALLOWED` **37 → 0**；`test.py boundary --explore 20` 0 非預期；`docs/limitations.md`、`docs/architecture.md` 與 `sanity.py` 全數收斂 |

## 缺點

- **單幀超 1,023 個可見離屏特效時降級視覺**：超出部分雖正常繪製但不套離屏濾鏡（真實網頁幾乎不觸發）。
- **單通道 `epoch` ack barrier 的維護紀律**：`RetiredSet` 需確保各子系統僅在所有相關 thread（含 compositor／worker）皆已套用退役且不會再發舊編號後才送 ack；透過 `Retirement.tla`／`Frames.tla`、`sanity.py tla` 指紋與 mutation test 守住。
- **本機 TLA+ 驗證需 JDK**：開發機跑 `python3 scripts/test.py tla` 須安裝 JDK（CI 僅跑 `sanity.py tla` 指紋）。
- **第 4 階段測試撰寫面較廣**：需逐一為剩餘 20 種 `BadMessageReason` 補齊常規頁回歸測試與假 renderer 反面測試。

## 理由和其他做法

完整逐項比較與程式碼證據見 [`details.md`](details.md)。六項核心取捨：

1. **Referrer（兩端 4,096 B＋`BoundedString<4096>` vs 只在 64 KiB 截斷）**：對齊 W3C／Chromium `kMaxReferrerLength = 4096`，避免多傳 4–64 KiB 終會丟棄的片段並順手收掉 1 筆 `legacy_unbounded`。
2. **Render pass（維持 1,024＋送端 cull 與降級攤平 vs 事後硬砍或調大上限）**：維持 1,024 守住規則 1 與無獨立 GPU process 下的 Viz 單幀保護，降級攤平保留可見內容且不浪費先畫再丟的 CPU。
3. **退役追蹤（`RetiredSet<K>`＋`epoch` ack barrier vs 永不回收／調大 FIFO vs 類 Mojo 獨立 pipe）**：在 machopo 單控制通道架構下以最低成本（8-byte `u64` 捎帶）重現 Chrome 靜默丟棄＋即時回收語意，既不洩漏記憶體也不重寫整個 IPC 層。
4. **MessagePort（保留 64 MiB 保護改溫和關閉＋修 transfer bug vs 移除 64 MiB 上限）**：保留規則 3 防線並立即消除誤殺，大訊息送達能力交由 B4 串流／流控處理。
5. **`LegacyPending` 收斂（A4 一次從 37 清零 vs 留 20 種給 E1）**：符合路線圖對 A4 規則 4 收口的定義，且不把 `loader: 0` 與 broken blob 上傳等真實 bug 拖到 Wave 4。
6. **TLA+ 切分（`Retirement.tla`＋`Frames.tla` 兩份獨立模型 vs 單一大模型）**：落實 RFC 0203 決定 #20，狀態空間小、秒級窮舉且指紋只鎖獨立小檔。

不做的話：誠實的網頁仍會因長 URL `fetch`、大量 `backdrop-filter`、跨站 iframe 動態切換／移除、worker 終止開 WebSocket、或預塞 `MessagePort` 而被 Browser 當成惡意行程殺掉，規則 4 無法閉環。

## 先例

詳見 [`details.md`](details.md) 的「各瀏覽器的做法」。

- **照做的**：Chromium `SecurityPolicy::GenerateReferrer`／`URLRequestJob` 兩端 4,096 字降 origin；Chromium 對所有 `bad_message::ReceivedBadMessage` 堅持送端先檢、不以殺 renderer 代替常規錯誤；A1（[RFC 0211](../0211-request-results-and-budgets/README.md)）與 B1（[RFC 0215](../0215-subresource-response-bodies/README.md)）的 `crates/protocol/tla/` `Mutation`＋`\* describes` TLA+ 驗證慣例。
- **刻意與 Chromium 不同的**：
  - Chromium 無 1,024 render pass 硬上限、無 64 MiB port router 上限，並靠 Mojo 多工獨立 interface pipe 天然隔離物件銷毀交錯；
  - machopo 因無獨立 GPU process 與採單一共享控制通道，維持 `MAX_RENDER_PASSES = 1024`（送端降級攤平）與 `PORT_QUEUE_LIMIT = 64 MiB`（溫和關閉），並以 `RetiredSet<K>`＋`epoch` ack barrier 在單通道上等價重現 Chrome 的交錯安全性。

## 已決定的事項

2026-12-15 確認：

1. **決定 1（1A）— Referrer 兩端對齊 4,096 bytes**：renderer 全部 9 條 `ResourceRequest` 建立路徑先剝帳密與 `#fragment`，超過 `4,096` bytes 降級為 `origin + "/"`（仍超限或非 tuple 歸 `None`，並確認 `Empty` origin lock）；`ResourceRequest.referrer` 改為 `Option<BoundedString<4096>>`，Browser 上限同步收斂至 `4,096` bytes。不選只在 64 KiB 截斷。
2. **決定 2（2A）— Compositor `MAX_RENDER_PASSES = 1024` 送端 cull 與降級攤平**：維持 protocol 上限 1,024，於 `compositor` 建 pass 時略過畫面外／零面積 group，達 1,023 個子 pass 後超額 group 直接攤平畫進父 pass。不選事後硬砍（元素消失）或拿掉／調大上限而不做降級。
3. **決定 3（3A）— 輕量 `RetiredSet<K>`＋單調 `epoch` ack barrier 原語**：抽出共用 `RetiredSet<K>` 與 `epoch` ack 回收，整合至 Viz `SinkAuth`（`CompositorFrameMetadata.embed_epoch`）、`FrameTree`（補齊 Race A／B／C）與 `WebSocketHost`（補齊 worker 離線拒 `Open` 登記並取代固定 1,024 FIFO）。不選永不回收或不切分改造 Mojo 獨立 pipe。
4. **決定 4（4A）— MessagePort 超限改溫和關閉並修齊 transfer 協議**：保留 64 MiB／256 MiB 保護，將超限／關閉納入 `RetiredSet` 並雙邊送 `PortClosed`、`ships()` 寬容已退役 port、送端超額早停，並修掉 3 處巢狀 port transfer 與 `MAX_PENDING_RELEASES = 64` 誤殺 bug。不選移除 64 MiB 上限。
5. **決定 5（5A）— `BadMessageReason` 37 項 `LegacyPending` 一次清零**：補齊 `UnknownLoader`、`InvalidBlobRequest`、`InvalidPostData`、`DevToolsSessionStateTooLarge`、`WebDriverValue` 深度與其餘 13 種稽核＋回歸／反面測試，將 `BAD_MESSAGE_LEGACY_PENDING_ALLOWED` 降至 `0`。不選留給 E1。
6. **決定 6（6A）— 兩份聚焦的 TLA+ 模型（`Retirement.tla`＋`Frames.tla`）**：沿用 `crates/protocol/tla/` 的 `Mutation` 反例與 `\* describes` 指紋慣例並補齊 `check.py` Windows `java.exe` 偵測。不選單一合併大模型。
7. **第 2 階段細部決定（2026-12-15 確認）**：
   - **顯式合併 Ack 訊息（A）**：Frame 與 WebSocket 退役控制訊息附帶單調 `retire_epoch: u64`，renderer 處理後批次合併回報最高 epoch（Frame 走 `RendererHostMsg::AckFrameLifecycleEpoch(u64)`；WebSocket 因 main thread 與各 dedicated worker 獨立執行緒而按 `Option<WorkerToken>` 分桶走 `WebSocketHostRequest::AckEpoch { worker, epoch }` 與 `WorkerDone { worker }`），Viz `SinkAuth` 沿用 `CompositorFrameMetadata.embed_epoch` 隨幀捎帶。不選只捎帶於既有訊息（避免 churn 後靜止洩漏）。
   - **`RetiredSet` 高水位硬上限（A）**：每 renderer 每子系統上限 `MAX_RETIRED_ENTRIES = 65_536`（~2 MiB），達上限由 `try_retire` 回傳 `Err(RetiredOverflow)` 顯式結束 renderer，絕不靜默驅逐舊項。不選無上限。
   - **Race B `Speculative` 視窗語意（A）**：父端 `DidDetachFrame` 命中 `Speculative` 時取消導覽、退役 `new_local` 並移除節點；`DidChangeSrcDoc`／`DidChangeFramePolicy`／`DidChangeName` 直接更新該節點；子端 commit 前送達的交錯訊息（如 `OpenStorageArea`、`UpdateState`、`DidFocusFrame` 等）安全回空或靜默吸收。不選一律靜默忽略。
8. **第 3 階段細部決定（2026-12-16 確認）**：
   - **Port 退役跨執行緒 Ack 屏障（A）**：`RendererMsg::PortClosed` 附 `retire_epoch: u64`，新增固定長度 `RendererHostMsg::AckPortEpoch(u64)`；Renderer IO thread 收到非零 `retire_epoch` 立即移除 `bridged` 端點後透過輕量 `Arc` 屏障對 main thread 與當下存活的 worker threads 各派一次空 task，過關後合併送出 `AckPortEpoch`；Browser IO thread 順著同一條 IO → UI FIFO 轉交 UI thread 執行 `router.ack`，消除兩側跨執行緒超車。不選由 IO thread 直接回 ack 或直接回收。
   - **送端 `PortBridge::export` 64 MiB 早停（A）**：將 `PORT_QUEUE_LIMIT`（64 MiB）抽至 `protocol` 兩端對齊，`export()` 初始排空預塞訊息達 64 MiB 即早停、丟棄剩餘未編碼本地訊息並關閉本地 `peer` 端點（不影響送達對端後的跨行程收發），讓 `port-messages-past-the-limit` 與 `port-messages-queued`（640 MiB）三平台皆不再因超限或 `QueueFull` 殺分頁。不選全量送出再由 Browser 丟棄。
   - **未知 `PortId` 全面收緊（A）**：`PostPortMessage`、`ReleasePort`、`PortReleaseDone`（含 `shipped` 內嵌 port）、`ClosePort`、`RouteMessageEvent`（`ships`）與 `ConnectSharedWorker`（`claim`）統一僅寬容 `ports` 內與 `retired[renderer]` 內之合法交錯，未核發或已 ack 回收之偽造 `PortId` 一律判 `InvalidPortMessage`；另對 `renderer_gone(R)` 後排在 UI 佇列的殘留 `RouteMessageEvent`／`ConnectSharedWorker` 直接忽略。不選保留 `post`／`release`／`close` 靜默放行偽造 ID。
9. **第 4 階段細部決定（2026-12-16 確認）**：
   - **`WebDriverValue` 深度上限（A）**：定義 `protocol::webdriver::MAX_WEBDRIVER_VALUE_DEPTH = 32`（`Object` 單層耗 3× codec 深度，`3*32 + 5 = 101 <= 128` 保留 27 層餘裕，不調高 `ipc::codec::MAX_DEPTH`），同步套用於 `dom_js::webdriver::clone`（含 `toJSON` 遞迴）、`renderer` `value_out` 與 `WebDriverValue::from_json`，超限回傳 WebDriver `javascript error` 而不觸發 `Channel`。不選 `40`（僅餘 3 層）或修改 `ipc::codec`。
   - **`UnknownLocalRoot` 跨 Compositor 執行緒退役屏障（A）**：`DestroyLocalRoot` 帶 `retire_epoch > 0` 時在 Compositor `Shutdown(local_root)` 後排入屏障，待 Compositor 析構該 `local_root` 並回報主執行緒後才推進 `AckFrameLifecycleEpoch` 上界，並將 `UnknownLocalRoot` 歸為 `SenderChecked`。不選退回永不回收的 `retired_roots`。
   - **`DevToolsSessionStateTooLarge` 超 1 MiB 處理（A）**：`SessionStates::tell` 送前檢查 `state.bytes() > DevToolsSessionState::MAX_BYTES`，超限記警告並略過不送（保留上一筆合法快照，維持原子一致）。不選半套裁剪。
   - **`InvalidBlobRequest`／`InvalidPostData` 超限失敗方式（A）**：`to_request_body_parts` 逾 `MAX_BLOB_ITEMS`（4,096）或 inline 逾 64 MiB 時於 renderer 本地失敗（`fetch_resource_request` 回 `None`，走既有本地失敗路）；`<form>` 於 `dom_api/src/forms.rs` 與 `to_post_data` 補查 4,096 段並比照 64 MiB inline 阻擋送出，不發無效 IPC。不選降級 `Broken` 送 Browser。
   - **`ProcessLockMismatch` 分類（A）**：歸類為 `SenderChecked`（掛載 `open_storage_area` 的 `Speculative`／`Retired` 交錯回歸測試與跨行程偽造 token 反面測試）。不選 `CompromisedOnly`。

## 待決定

無。

## 之後的可能

- **B3** 在 A4 補齊 WebSocket 交錯與 `RetiredSet` 的基礎上改為逐 frame 轉送與收訊背壓。
- **B4** 在 A4 消除 `InvalidPortMessage` 的基礎上補齊大 `MessagePort`／`postMessage`／`BroadcastChannel` 的串流與流控，讓 `port-messages-past-the-limit` 與 `port-messages-queued` 從「溫和關閉不殺行程」進一步做到「大訊息完整送達」。
- **B5** 補齊 per-process shared image 預算，解決 `render-passes.toml` 在 Windows DX12／macOS Metal 上因千張小紋理觸發的 `browser-memory`。
- **E1** 在規則 4 `LegacyPending = 0` 的基礎上專心落實規則 8 授權檢查與 `127.0.0.1` 本機管理 port 阻擋。

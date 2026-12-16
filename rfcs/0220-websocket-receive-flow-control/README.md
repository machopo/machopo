# RFC 0220：WebSocket 收訊息串流與背壓（B3）

- 開始日期：2026-12-16
- 狀態：🚧 已排程：2026-12-16
- 路線圖：[RFC 0203](../0203-process-boundary-roadmap/README.md) 的 B3（`roadmap.md` 的「軌道 B：大的資料怎麼走」）。依賴 K2（[RFC 0205](../0205-boundary-stress-suite/README.md)），沿用 [RFC 0217](../0217-data-pipe-ring/README.md) 的共用記憶體 ring `ipc::data_pipe`，並相容 A4（[RFC 0218](../0218-bad-message-guards-and-interleaving/README.md)）的每執行緒 `RetiredSet`／`AckEpoch` 退役屏障。
- 細節：[`details.md`](details.md)（現況盤點、`tungstenite 0.30.0` 限制、RFC 6455 串流狀態機、帶內 framing 與會合時序、256 MiB 配額推導、選項比較與三家瀏覽器對照）

## 摘要

今天 `net` 透過 `tokio-tungstenite` 的高階 `WebSocketStream` 在 Browser 行程內完整組裝每則 WebSocket 訊息（單則上限 64 MiB、每 renderer 最多 255 條連線），再切成 256 KiB 的 `WebSocketClientEvent::MessageChunk` 塞進控制通道；當伺服器停在訊息最後 1 byte 之前，或 renderer 主執行緒忙碌不讀時，Browser 的記憶體會隨連線數無界暴增（實測 20 條 60 MiB 連線讓 Browser RSS 增加約 1.26 GiB）。

這份 RFC 改採與 Chromium 同型的**逐段串流轉送＋獨立資料管線**架構：

- **`net` 串流 RFC 6455 codec**：握手後的資料階段改用純 safe Rust 串流 frame 讀寫器（固定 64 KiB 讀緩衝、不預留 frame 全長、於 `net` 端處理交錯 `Ping`/`Pong`/`Close` 並做 RFC 6455 §8.1 失敗即停增量 UTF-8 驗證），保留最小 HTTP/1.1 `101` 握手以確保不遺失 `101` 之後的 `tail` 位元組；零新增 `unsafe`、零新外部 crate。
- **下行改走 `ipc::data_pipe`（128 KiB ring）**：`WebSocketClientEvent::Opened` 附帶一條 `ipc::data_pipe::Consumer`，管線內使用 4-byte 帶內記錄標頭（`[fin(1b), kind(1b), chunk_len(30b)] + payload`）串流遞送分塊；移除 `MessageChunk` 與 `AddReceiveQuota`，下行 payload 零位元組經過 256 MiB 控制通道，且 0-byte 空 frame 同樣受 ring 背壓。
- **renderer 組裝與雙水位線排程**：renderer 單則下行訊息組裝上限放寬至 **1 GiB**（與子資源一致，超限僅中止該條連線不結束 renderer）；每條連線以單一合併任務排程、每輪最多排空 `256 KiB` 或 `64` 則完成訊息，搭配 `pending_events` 雙水位線（`2 MiB` 或 `64` 則）與同執行緒零 IPC 的 `MessageDelivered` 通知，滿載時暫停讀 pipe 讓背壓一路傳回 TCP。
- **協調控制通道配額並清光 `websocket.rs` 舊債**：一併定下 B3／B4／B5／B6 共用控制通道 `256 MiB` 的邏輯上限預算表（最壞合計 `166 MiB < 256 MiB`，閒置 0 bytes），清光 `crates/protocol/src/websocket.rs` 剩餘全部 8 處 `#[wire_len(legacy_unbounded)]`（8 → 0），並在動程式前於 `bench.py ipc` 與 `hot_paths` 補齊 WebSocket 基準與複製次數守門測試。

全部六條設計決定均已於 2026-12-16 確認，記於「已決定的事項」。

## 動機

今天的情況（詳見 `details.md` 與 [RFC 0203 `details.md`](../0203-process-boundary-roadmap/details.md)）：

- **Browser 記憶體隨網路輸入無界膨脹（違反 RFC 0203 規則 3 與規則 6）**：
  - 原本 `crates/net/src/websocket.rs` 呼叫 `tokio-tungstenite` 的 `WebSocketStream::next()`，底層 `tungstenite 0.30.0` 的 `FrameCodec::read_frame()` 收到 frame 標頭後立即 `reserve(frame_len)`（最高 64 MiB）並收齊整張 frame，再由 `WebSocketContext` 緩衝整則 `IncompleteMessage`；既有 2 MiB 配額只能節流「組完之後的 `MessageChunk` 發送」，完全擋不住組裝過程本身。
  - 實測 20 條連線各送 60 MiB 訊息時：
    - 少送最後 1 byte 停住（`websocket-messages-stalled`）：machopo Browser RSS 由 `143 → 1,398 MiB`（`+1,255 MiB`），Chromium Browser／Network Service 為 `+0 MiB`。
    - 完整送出但頁面主執行緒忙碌（`websocket-messages-unread`）：machopo Browser RSS 由 `138 → 1,399 MiB`（`+1,261 MiB`），Chromium Browser／Network Service 為 `+0 MiB`（伺服器送出 44 MiB 即被 TCP 背壓擋住）。
  - 單一 renderer 最多可開 255 條連線，理論最壞可讓 Browser 膨脹至約 16 GiB。
- **下行大訊息佔用共用控制通道且存在 64 MiB 網頁可見斷層**：
  - 下行 `MessageChunk`（每塊 256 KiB）全數走單一 `control_channel`（佇列上限 256 MiB），與 B4／B5／B6 搶佔同一條通道的額度，也無法做到按連線獨立的零複製共享記憶體 ring 傳輸。
  - Browser 側組裝上限造成網頁收到超過 64 MiB 的單則 WebSocket 訊息直接 `1006` 斷線（Chromium 上限約 4 GiB，且記憶體計在 sandbox 內的 renderer 行程）。
- **`protocol/src/websocket.rs` 尚餘 8 處 `#[wire_len(legacy_unbounded)]` 且缺乏效能／熱路徑守門**：
  - `Open.protocols`、`SendChunk.data`、`Close.reason`、`Opened.protocol`、`Opened.extensions`、`MessageChunk.data`、`Closing.reason`、`Closed.reason` 仍列在 `scripts/sanity.py` 的 `PROTOCOL_LEGACY_UNBOUNDED` 白名單中。
  - `scripts/bench/ipc/ipc.py`、`docs/hot-paths.md` 與 `crates/shell/tests/it/hot_paths.rs` 皆尚未納入 WebSocket，缺乏改前基線與複製次數回歸測試。

### 目標

1. **Browser 每條 WebSocket 連線常駐記憶體嚴格有界（規則 3、規則 6）**：
   - `net` 端每條連線維持固定 `64 KiB` 讀緩衝，不依 frame 或訊息長度配置；下行改經每條連線 `128 KiB` 的 `ipc::data_pipe` ring 串流轉送，255 條全開合計最多 `31.875 MiB`（佔 `RING_LIMIT = 256 MiB` 的 12.5%），且全為按需配置、關閉即回收。
   - `tests/boundary/websocket-messages-stalled.toml` 與 `tests/boundary/websocket-messages-unread.toml` 由預期 `browser-memory` 轉為 `pass`，並補上大訊息（>64 MiB）、0-byte 空 frame 洪峰與多連線背壓的新壓力情境。
2. **renderer 端安全組裝大訊息且不餓死事件迴圈**：
   - 下行單訊息上限由 64 MiB 提升至 **1 GiB**，超限僅以 `error` + `close(1006)` 中止該條連線，不結束 renderer。
   - 單一合併排程任務＋每輪 `256 KiB`／`64` 則上限＋`pending_events` 雙水位線（`2 MiB`／`64` 則），主執行緒忙碌或頁面停讀時背壓穩定傳回 TCP。
3. **確立 B3／B4／B5／B6 共用控制通道 256 MiB 上限配額表**：
   - B3 下行 payload 不進控制通道（控制訊息 `Opened`／`Closing`／`Closed`／`SendAck` 合計 ≤ `2 MiB`），四子系統最壞併發合計 `166 MiB < 256 MiB`（預留 `≥ 90 MiB` 系統空間）。
4. **清光 `crates/protocol/src/websocket.rs` 全部 8 處 `legacy_unbounded`（8 → 0）**：
   - 連同移除 `scripts/sanity.py` 裡 `websocket.rs` 整條白名單與縮減 `LET_UNDERSCORE_EXPECT_ALLOWED`／`BROWSER_UNBOUNDED_CHANNELS_ALLOWED`（凡本次改寫到的項目）。
5. **先量再改並守住吞吐量與熱路徑**：
   - 第 0 階段先於 `bench.py ipc` 建立 `websocket-receive`（1 MiB × 100）與 `websocket-small-messages` 基線（對照 Chrome），改完後重跑不得於 95% 信賴區間顯著退化；於 `docs/hot-paths.md` 與 `hot_paths` 測試鎖住控制通道 0 則 payload 訊息與 2 次 ring 複製。

### 不在範圍內

- **上行 `ws.send()` 改走 `data_pipe` 或放寬 64 MiB 上限**：上行已由既有 `SendChunk`（256 KiB）與 2 MiB `SendAck` 視窗逐塊串流且不積壓於 Browser；改走 renderer→Browser pipe 會撞到正同步進行中的 B2（[RFC 0219](../0219-renderer-to-browser-content/README.md)），留待未來需要時另案評估。
- **`permessage-deflate`（RFC 7692）、WebSocket over HTTP/2（RFC 8441）、`WebSocketStream` API**：屬功能擴充，非行程邊界修正。
- **DevTools `Network.webSocket*` CDP 事件、CSP `connect-src`、HTTP `401`／proxy 驗證、條件式弱參考 GC**：維持既有行為與 `docs/limitations.md` 紀錄。
- **`dom_wasm` WIT 擴充**：WebSocket 仍僅對 JS 暴露於 `Window`、`DedicatedWorker`、`SharedWorker`。
- **WebSocket 主人離開後的殘留清理與取消（A3）**：維持既有文件／worker 銷毀 `Abort` 行為，更深入的生命週期統一歸 A3。
- **新增外部 crate 或 `unsafe`**：全程純 safe Rust，不改 `Cargo.lock`（既有 `tokio-tungstenite` 保留供測試伺服器與握手 key 工具使用）。
- **實作期間發現的額外問題**：依 [RFC 0203](../0203-process-boundary-roadmap/README.md)「已決定的事項」第 5 條，記進 `docs/limitations.md` 並補壓力情境，不擴大本份範圍。

### 預計解決的 `docs/limitations.md` 條目

完成後刪除或更新以下條目：

- 「隔離」：
  - 「頁面的內容能讓 Browser 的記憶體沒有上限地長」（第 45 行）：移除「和 WebSocket 的訊息」，僅保留剩餘尚未完成項目。
- 「網路」：
  - 「`WebSocket`」（第 100 行）：更新為「下行改經獨立 `128 KiB` `ipc::data_pipe` ring 串流轉送、renderer 單訊息組裝上限 `1 GiB`、上行維持 `64 MiB` 單訊息上限與 `256 KiB` `SendChunk`／`2 MiB` 視窗」。
  - 「不走串流的載入…」（第 113 行）：刪除結尾「`WebSocket` 的訊息也是在 Browser 組好整則才交給 renderer（每條連線最多 64 MiB，每個 renderer 255 條）。」。
  - 「renderer 是自己的 process 時，它同時開著的 data pipe…」（第 114 行）：補述每條開啟中的 WebSocket 連線佔用一塊 `128 KiB` ring（255 條合計最多 `31.875 MiB`），以及 ring 滿額時該連線失敗的行為。

### 和其他 RFC 的先後與並行隔離

- **與 B2（[RFC 0219](../0219-renderer-to-browser-content/README.md)）並行零邏輯衝突**：
  - B2 動的是 `crates/ipc`、上行 `ResourceRequest`／`BlobUrlData`、`renderer/src/{loader,blob}.rs`、`net` 的 `UploadBody`／`BlobUrlRegistry` 與 `blob_storage`；本份只動 WebSocket 垂直切面（`net/src/websocket/`、`browser/src/websocket.rs`、`protocol/src/websocket.rs`、`renderer/src/websocket.rs`、`dom_api/src/websocket.rs`、`dom/src/websocket.rs`、`tests/boundary/websocket-*`）。
  - 唯一共用機械合併檔為 `scripts/sanity.py`（不同 key）、`crates/protocol/MESSAGES.md`（工具重跑）、`scripts/bench/ipc/ipc.py`（不同案例）、`docs/limitations.md` 與 `crates/browser/src/render_process_host.rs`（不同 `match` 分支）。
- **接續 A4（[RFC 0218](../0218-bad-message-guards-and-interleaving/README.md)）**：A4 已於 2026-12-16 合併回 `main`，本份直接保留並沿用其每執行緒 `RetiredSet`、`AckEpoch`、`WorkerDone` 與 `BoundedUrl` 防護。
- **與 B4／B5／B6 的介面約定**：透過決定 5 確立的 `256 MiB` 控制通道邏輯預算表，後續三份各自在配額內實作即可，無須互相回頭調整。

## 設計概要

**給網頁作者與使用者**：

- 頁面開啟多條 WebSocket 並接收大型訊息時，就算伺服器傳到一半停住，或頁面正在執行耗時 JS 暫時未處理 `onmessage`，Browser 行程記憶體不再隨連線或訊息暴增；頁面向後積壓時會自然對遠端伺服器施加 TCP 背壓。
- 單則下行 WebSocket 訊息不再卡在 64 MiB 就 `1006` 斷線，改為支援至 **1 GiB**（超出 1 GiB 時該條連線依規格觸發 `error` 並以 `1006` 關閉，頁面與其他連線不受影響）。
- `--single-process` 模式下，`ipc::data_pipe` 自動使用同行程零複製的 `Pipe::Local`，同樣保有固定 `64 KiB` 網路讀緩衝、`128 KiB` 管線背壓與 `pending_events` 雙水位線節流，免受慢頁或惡意伺服器撐爆記憶體。

**給後續維護者**：

- 下行資料全部由 `WebSocketClientEvent::Opened { socket_id, protocol, extensions, data_pipe }` 附帶的 `ipc::data_pipe::Consumer` 承載，控制通道只留生命週期控制訊號（`Opened`、`Closing`、`Closed`、`SendAck`），不再存在 `MessageChunk` 或 `AddReceiveQuota`。
- `crates/protocol/src/websocket.rs` 全部欄位皆為靜態有界型別（`legacy_unbounded = 0`），新增欄位必須遵循相同規則。

## 詳細設計

完整的欄位推導、狀態機細節與邊界情況列於 [`details.md`](details.md)，這裡說明實作架構與關鍵不變式。

### 1. `net` 端純 safe Rust 串流 RFC 6455 codec 與最小 HTTP/1.1 `101` 握手

- **模組切分**：保留 `crates/net/src/websocket.rs`（連線生命週期、TLS、Cookie、握手鎖與主迴圈）並抽出子模組 `crates/net/src/websocket/codec.rs`（握手讀寫、串流 frame 讀寫與增量 UTF-8 驗證）：
  1. **最小 async HTTP/1.1 `101` 握手**：直接於既有 `MaybeTlsStream<TcpStream>` 上寫出 `GET <path> HTTP/1.1` Upgrade 請求（沿用既有的 `Sec-Fetch-*`、`Cookie`、`Origin`、`Sec-WebSocket-Protocol`、per-`(host, port)` `host_handshake_lock`、Fetch §2.9 bad port 與 Mixed Content 檢查，並重用 `tungstenite::handshake::client::generate_key` 與 `tungstenite::handshake::derive_accept_key` 驗證 `Sec-WebSocket-Accept`）。回應標頭以純 safe Rust 解析（總上限 64 KiB、最多 256 個標頭，填入既有 `http::HeaderMap`，不新增 `Cargo.toml` 依賴），保留既有 `validate_handshake_response`、非 `101` `Set-Cookie` 寫回與拒跟 `3xx` 邏輯，並**完整保留 `101` `\r\n\r\n` 之後已預讀的 `tail` 位元組**直接交給串流解碼器，杜絕 `WebSocketStream::into_inner()` 遺失 `tail` 的問題。
  2. **串流 frame 讀取器（固定 64 KiB 緩衝）**：
     - 單一固定大小 64 KiB 讀緩衝區，絕不依 wire 上的 `payload_len` 呼叫 `Vec::reserve`。
     - 驗證 RFC 6455 §5 協定規則：拒絕伺服器端 masked frame（`1002`）、拒絕非零 `RSV1..3`（無擴充時 `1002`）、拒絕未知 opcode（`1002`）、拒絕控制 frame 分片或長度 > 125（`1002`）、拒絕未在分片中的 `Continuation` 或分片中穿插新 `Text`/`Binary`（`1002`）、拒絕非最小長度編碼與 `payload_len` 最高位元為 1（`1002`）。
     - **控制 frame 交錯處理**：分片資料訊息中途收到的 `Ping`（立即於寫端排隊回送 `Pong`，最多保留最近一筆未送出 `Ping` payload 以免惡意 `Ping` 洪峰堆疊緩衝）、`Pong`（忽略）、`Close`（依 RFC 6455 §5.5.1 驗證 0 或 `>= 2` bytes、合法 close code 與完整 UTF-8 reason，回送對等 `Close` 並通知 `Closing` → 關閉 pipe `Producer` → 通知 `Closed`）。
     - **增量 UTF-8 驗證（RFC 6455 §8.1 失敗即停）**：針對 `Text` 訊息維護最多 3 bytes 的 `utf8_tail`，每吐出一段切片立即以 `std::str::from_utf8` 檢驗；遇非法位元組（含 surrogate、overlong 或結束時殘留不完整序列）立刻送出 `Close(1007)` 並以失敗結束，無須等到整則訊息收完。
     - **大 frame 串流切片與背壓**：任何資料 frame 均依 64 KiB 讀緩衝邊界逐片寫入 `ipc::data_pipe::Producer::write_all().await`；pipe 滿時自動暫停呼叫 `socket.read()`，由作業系統 TCP 視窗自然對伺服器施壓。
  3. **上行 frame 寫入器**：維持既有 `SendChunk` 串流分片寫入邏輯，以 `net` 既有 `rustls::crypto::aws_lc_rs` CSPRNG 產生 4-byte 隨機遮罩，並保留 `SendAck` 2 MiB 視窗與 `Close` 優雅關閉順序。
- **既有 `tokio-tungstenite` 處置**：保留於 `Cargo.lock` 與 dev-dependencies（供既有的整合測試伺服器使用），正式生產路徑不再經過 `tokio-tungstenite` 的資料 frame 層。

### 2. 下行 `ipc::data_pipe` 帶內 4-byte 記錄格式與生命週期會合

- **pipe 開啟與大小**：
  - `net` 在 `101` 握手驗證成功後呼叫 `ipc::data_pipe::create(WEBSOCKET_DATA_PIPE_CAPACITY)`（`128 KiB = 131,072` bytes），保留 `Producer` 並將 `Consumer` 放進 `WebSocketClientEvent::Opened { socket_id, protocol, extensions, data_pipe }`。
  - `131,072` 剛好對齊 `ipc::core::fit::class_len` 的 2 的冪次級距；若跨行程序列化 `Opened` 時因該 renderer 已達 `RING_LIMIT = 256 MiB` 而遭拒（`SendError::Refused`），Browser 立即中止 `net` 連線並送出失敗的 `WebSocketClientEvent::Closed`（遵循 A1 原則，不洩漏連線亦不誤殺 renderer）。
  - 基準驗收時若 `websocket-receive` 相較第 0 階段基線於 95% 信賴區間顯著退化，可微調為 `256 KiB`（255 條合計 `63.75 MiB`，仍佔 `RING_LIMIT` 不到四分之一）。
- **帶內記錄格式（little-endian `u32` 標頭＋payload）**：
  - 每個切片前面固定寫入 4 bytes `u32`：
    - bit 31：`fin`（`1` = 本則 WebSocket 訊息的最後一段，`0` = 後續尚有分片或切片）
    - bit 30：`kind`（`0` = `Text`，`1` = `Binary`）
    - bits 0..30：`chunk_len`（`0..=65,536`；`net` 單次切片上限 64 KiB，嚴格遠小於 30-bit 上限）
  - 緊接 `chunk_len` bytes 的原始 payload。
  - **0-byte 空訊息保護**：空訊息仍會寫入 4 bytes 標頭（`fin=1, chunk_len=0`），在 128 KiB ring 內最多只能預載 `32,768` 筆就會滿載觸發背壓，完全防止惡意伺服器以空 frame 洪峰繞過位元組計費。
- **EOF 與 `Closing`／`Closed` 會合（沿用 `FetchStreamManager`／`EventSourceManager` 成熟模式）**：
  - `net` 在所有已接受資料切片寫入 `Producer` 後才 drop `Producer`（觸發 renderer 端 `Consumer` 讀到 `Read::Done`），再發送最終控制事件 `Closing`／`Closed`。
  - 由於 `control_channel` 與 `data_pipe` 的通知非同步抵達，renderer 端收到 `Closing`／`Closed` 時若 `data_pipe` 尚未讀到 `Read::Done`：
    - 正常關閉（`failed == false`）：暫存 `pending_closing`／`pending_closed`，待 `Consumer` 排空所有已寫入記錄並讀到 `Read::Done` 後，再依序派發 `Closing`（狀態轉 `CLOSING`）與 `close` 事件。
    - 錯誤失敗（`failed == true`）或前端主動 `Abort`：立即丟棄 `Consumer` 與尚未組完的暫存訊息（避免在失敗後多吐殘餘訊息，並立刻釋放 ring 回池子），直接進入失敗收尾流程（派發 `error` + `close`）。
  - **退役屏障相容**：保留 A4 的 `Closed.retire_epoch`、`AckEpoch` 與 `WorkerDone`，僅於最終 `Closed` 落定並排程完畢後推進 epoch。

### 3. renderer 端組裝上限、單一合併排程與雙水位線背壓

- **下行單訊息組裝上限 = `1 GiB`**（`MAX_INBOUND_WEBSOCKET_MESSAGE_BYTES = 1024 * 1024 * 1024`）：
  - 對齊子資源 renderer 收齊上限（`1 GiB`），遠大於既有 64 MiB 且防止單一畸形或極端訊息無止盡吃光記憶體。
  - 若累計分片總長超過 `1 GiB`，或收到違反帶內標頭不變式（例如 `chunk_len > 64 KiB`、未完訊息中途切換 `kind`、EOF 時標頭或 payload 截斷）的資料，renderer 立即丟棄 `Consumer`、向 Browser 送出 `WebSocketHostRequest::Abort { socket_id }`，並依規格對該條連線觸發 `error` + `close(1006)`（不結束 renderer）。
  - 上行 `ws.send()` 維持 `MAX_OUTBOUND_WEBSOCKET_MESSAGE_BYTES = 64 MiB`（與既有 `MAX_WEBSOCKET_MESSAGE_BYTES` 一致）。
- **單一合併任務與每輪有界排空**：
  - `WebSocketManager` 為每條連線維護 `pipe_readable_scheduled: bool`、`pipe_paused: bool`、`pending_events: VecDeque<...>`（或由 `dom_api` 追蹤未派送事件數與位元組數）。
  - `Consumer::watch` 回呼僅在 `!pipe_readable_scheduled` 時排入一筆 `WebSocketPipeReadable(socket_id)` task（支援主執行緒與 worker 執行緒），不為每段 chunk 連發多個 task。
  - 每次執行 `WebSocketPipeReadable(socket_id)` 時，迴圈呼叫 `Consumer::read_into()` 解析帶內標頭並組裝訊息，直至以下任一條件即停：
    1. `Consumer` 回傳 `ReadInto::Empty`（重新 `watch` 等待新資料）或 `ReadInto::Done`（觸發 EOF 會合）。
    2. 本輪已自 pipe 讀取達 **`256 KiB`** 或已組出 **`64` 則完整訊息**（讓出事件迴圈給輸入、繪製與其他 task，若 pipe 仍有資料則重新排入下一輪單一 `WebSocketPipeReadable`）。
    3. 該連線尚未被 `dom_api::websocket::run_task` 派送給 JS 的 `pending_events` 達到**雙水位線**（合計 **`>= 2 MiB`** 或 **`>= 64` 則訊息**）：置 `pipe_paused = true` 並**不再呼叫 `watch`／不再讀 `Consumer`**，讓 ring 填滿把背壓傳回 `net` 與 TCP。
- **同執行緒零 IPC 水位線釋放**：
  - `dom_api::websocket::run_task` 每派送完一則 `message` 事件給 JS 後，透過既有的同執行緒命令通道發出 `WebSocketCommand::MessageDelivered { socket_id, bytes }`（純本地函式／佇列呼叫，**零跨行程 IPC**，完全取代舊的 `WebSocketHostRequest::AddReceiveQuota`）。
  - `WebSocketManager` 收到後扣減 `pending_events` 計數與位元組；當兩者皆回落至水位線以下且 `pipe_paused == true` 時，解除暫停並排程一輪 `WebSocketPipeReadable(socket_id)` 續讀。

### 4. B3／B4／B5／B6 共用控制通道 `256 MiB` 上限預算表

`ipc::core::channel::MAX_QUEUED_BYTES = 256 MiB` 是單條控制通道的**未讀佇列斷線天花板**（閒置 0 bytes，不預先配置任何記憶體），用來防止 renderer 失聯時 Browser 無限排隊。為避免 B3／B4／B5／B6 併發推播時合計撞破 `256 MiB` 導致誤斷線，本份於路線圖確立四個推播子系統的邏輯上限配額：

| 子系統 | 傳輸路徑 | 控制通道最壞配額 | 備註 |
| --- | --- | --- | --- |
| **B3（WebSocket）** | 下行 payload 走 `ipc::data_pipe`（255 條 × 128 KiB ≤ 31.875 MiB，由 `RING_LIMIT = 256 MiB` 按需配置） | **≤ 2 MiB** | 僅 `Opened`／`Closing`／`Closed`／`SendAck` 控制訊息 |
| **B4（`BroadcastChannel`／`postMessage`／`MessagePort`／`storage`）** | 控制通道（跨行程大訊息由 B4 設計節流／拉取） | **≤ 96 MiB** | 單一接收端跨來源推播總上限 |
| **B5（Viz／Canvas）** | Browser→Renderer 僅 `BeginFrame`／資源回收等小訊號 | **≤ 4 MiB** | Renderer→Browser 方向由 B5 另行限制 ≤ 128 MiB |
| **B6（IndexedDB `OpResult`／DOM storage）** | 控制通道（大值依 B6 設計節流或走 pipe） | **≤ 64 MiB** | 每 renderer 在途查詢結果視窗上限 |
| **系統控制與安全餘裕** | 導覽、輸入事件、DevTools、RPC、退役屏障 | **≥ 90 MiB** | 確保高壓下系統控制訊息永不撞 `QueueFull` |
| **合計** | — | **166 MiB < 256 MiB** | 全為邏輯上限，閒置記憶體為 0 bytes |

### 5. `crates/protocol/src/websocket.rs` 清光 `legacy_unbounded`（8 → 0）

| 原欄位 | 處理方式 | 新型別／上限 |
| --- | --- | --- |
| `WebSocketClientEvent::MessageChunk.data` | **移除整個 variant**（連同 `AddReceiveQuota`） | 改走 `Opened.data_pipe: ipc::data_pipe::Consumer` |
| `WebSocketHostRequest::SendChunk.data` | 改有界型別 | `BoundedBigBuffer<WEBSOCKET_CHUNK_BYTES>`（256 KiB） |
| `WebSocketHostRequest::Close.reason` | 改有界型別 | `BoundedString<MAX_WEBSOCKET_CLOSE_REASON_BYTES>`（123 B） |
| `WebSocketClientEvent::Closing.reason` | 改有界型別 | `BoundedString<MAX_WEBSOCKET_CLOSE_REASON_BYTES>`（123 B） |
| `WebSocketClientEvent::Closed.reason` | 改有界型別 | `BoundedString<MAX_WEBSOCKET_CLOSE_REASON_BYTES>`（123 B） |
| `WebSocketClientEvent::Opened.protocol` | 改有界型別 | `BoundedString<MAX_WEBSOCKET_PROTOCOLS_BYTES>`（64 KiB） |
| `WebSocketClientEvent::Opened.extensions` | 改有界型別 | `BoundedString<MAX_WEBSOCKET_PROTOCOLS_BYTES>`（64 KiB） |
| `WebSocketHostRequest::Open.protocols` | 改有界型別（冷路徑一次） | `BoundedWire<Vec<String>, MAX_WEBSOCKET_PROTOCOLS_WIRE_BYTES>`（128 KiB） |

完成後：
- 從 `scripts/sanity.py` 的 `PROTOCOL_LEGACY_UNBOUNDED` 移除 `crates/protocol/src/websocket.rs` 整筆白名單。
- 同步更新 `crates/protocol/src/websocket.rs` 的 `@boundary` 標註，並重跑 `scripts/protocol_overview.py` 更新 `crates/protocol/MESSAGES.md`。
- 依實際消除情況同步縮減 `LET_UNDERSCORE_EXPECT_ALLOWED["crates/renderer/src/websocket.rs"]` 與 `BROWSER_UNBOUNDED_CHANNELS_ALLOWED`（`crates/net/src/websocket.rs`）。

### 6. 模型與證明

依 [RFC 0203 `roadmap.md`](../0203-process-boundary-roadmap/roadmap.md) 的「哪幾份需要模型或證明」，B3 採逐段轉送並直接沿用 `ipc::data_pipe` 既有 ring／pipe 的 TLA+ 與 Verus 證明（以及 A4 既有 `Retirement.tla`），不引入新的有狀態跨行程額度協定，因此無須新增 TLA+ 模型。renderer 端帶內解碼與 EOF／`Closed` 會合不變式以 debug build 斷言、單元測試與突變測試守住。

### 測試

- **單元測試與突變測試（`scripts/test.py mutate`）**：
  - `net` 串流 RFC 6455 codec：單一超大 frame（跨多次 64 KiB 讀取、零全額預留）、多分片訊息、分片中途交錯 `Ping`／`Pong`／`Close`、各種非法標頭（server masked、RSV 非零、非最小長度、控制 frame > 125 或分片、無效 continuation／close code）、跨片 UTF-8 多位元組（2/3/4 bytes 拆在邊界與不完整結尾、`1007` 失敗即停）、`101` 握手 `tail` 緊貼首張 frame、`Set-Cookie` 與非 `101` 處理。
  - `protocol::websocket`：全部有界型別序列化／超限拒絕與 `MaxWireLen` 測試。
  - `renderer`：`WebSocketManager` 帶內 4-byte 標頭跨 chunk 解析、0-byte 空訊息、`Read::Done` 與 `Closing`／`Closed` 雙向先後抵達順序、`failed == true` 立即丟棄未完資料、1 GiB 超限僅單線 `1006` 中止、雙水位線暫停與 `MessageDelivered` 喚醒、批次上限讓出。
  - 每個階段改動之新增邏輯均需撰寫 mutation spec 並通過 `test.py mutate`。
- **整合與熱路徑測試（`cargo test`）**：
  - `crates/shell/tests/it/hot_paths.rs` 新增 WebSocket 收 1 MiB 訊息計數測試（驗證控制通道 `RendererMsg` = 0、`ipc::Copy` = 2 次）。
  - 既有 `crates/shell` 與 `crates/net` 的 WebSocket 雙模式（in-process / out-of-process）測試全數通過，並補測 `RING_LIMIT` 耗盡回失敗不當機、>64 MiB 單訊息成功接收。
- **壓力測試（`scripts/test.py boundary`）**：
  - `websocket-messages-stalled` 與 `websocket-messages-unread` 改為預期 `pass`（驗證 Browser RSS 不隨連線與訊息膨脹）。
  - 新增壓力情境：>64 MiB（例如 100 MiB）單則下行訊息成功送達、忙碌頁面面對 0-byte 空 frame 洪峰 Browser RSS 穩定受控。
- **WPT（`scripts/test.py wpt`）**：
  - 本機重跑既有納管的 `websockets/` 全套 WPT，確認零回歸（含 `cookies/`、`unload-a-document/`、`closing-handshake/`、`utf8/`、`binary/` 與 worker 測試）。
- **效能基準（`scripts/bench/ipc/ipc.py`）**：
  - 第 0 階段先跑改前基線（machopo + Chrome）記錄 `websocket-receive`（1 MiB × 100）與 `websocket-small-messages`（1,000 × 64 B）；完成後重跑比對，95% 信賴區間不得顯著退化。

### 分階段

分為四個階段，於 branch `0220` 上依序推進（每段開始前確認該段細部決定，完成一段跑改動 crate 測試、mutation test 與 `scripts/sanity.py`）：

- **第 0 階段：效能基線（量過再改）**
  - 於 `scripts/bench/ipc/ipc.py` 新增 `websocket-receive`（1 MiB × 100）與 `websocket-small-messages`（1,000 × 64 B），在改動程式碼前實測 machopo 與 Chrome 並記錄基線於 `progress.md`。
- **第 1 階段：`net` 端純 safe Rust 串流 RFC 6455 codec 與最小 HTTP/1.1 `101` 握手**
  - 將 `net` 的 WebSocket 模組拆出子模組 `crates/net/src/websocket/codec.rs`（主模組留於 `crates/net/src/websocket.rs`），替換握手後資料層為串流解碼／編碼器（固定 64 KiB 讀緩衝、交錯控制 frame、增量 UTF-8 驗證、最小 `101` 握手保留 `tail`），對外事件出口先沿用既有 `MessageChunk` 維持跨 crate 相容，補齊 codec 單元測試與 mutation test。
- **第 2 階段：`protocol` 清光 `legacy_unbounded`（8 → 0）與端對端 `ipc::data_pipe` 串流接線**
  - 更新 `crates/protocol/src/websocket.rs`（移除 `MessageChunk`／`AddReceiveQuota`、`Opened` 攜帶 `Consumer`、其餘 7 處改有界型別），清掉 `sanity.py` 白名單並更新 `MESSAGES.md`。
  - 接通 `net` → `browser`（含 `RING_LIMIT` 拒絕保護）→ `renderer`（帶內 4-byte 解碼、EOF／`Closed` 會合、1 GiB 上限、單一合併任務、每輪 `256 KiB`／`64` 則與雙水位線）→ `dom_api`（零 IPC `MessageDelivered`）。
  - 新增 `docs/hot-paths.md` 條目與 `crates/shell/tests/it/hot_paths.rs` 計數測試，補齊本階段單元測試、整合測試與 mutation test。
- **第 3 階段：壓力測試、WPT、基準驗收與文件收尾**
  - 更新 `tests/boundary/websocket-messages-stalled.toml` 與 `tests/boundary/websocket-messages-unread.toml` 為 `pass` 並補上新壓力情境，實跑 `test.py boundary`。
  - 本機重跑 `websockets/` WPT，重跑 `bench.py ipc` 對照第 0 階段基線（必要時依數據調整 ring 128→256 KiB 或批次上限）。
  - 更新 `docs/limitations.md`、`docs/architecture.md` 與相關 crate `README.md`，跑完完整驗證（`cargo test --workspace`、`clippy`、`fmt`、`sanity.py`）並整理 `progress.md`。

## 缺點

- **自行維護一套 RFC 6455 資料 frame 編解碼器（約 300–400 行）**：雖無壓縮擴充且規格單純，仍需負起協議合規與邊界安全責任（以完整單元測試、WPT `websockets/` 全套與突變測試把關）。
- **每條活躍 WebSocket 連線佔用 `128 KiB` `data_pipe` ring**：在多行程模式下，255 條同時開啟的連線會使用 `31.875 MiB` 的 `RING_LIMIT` 共享記憶體（按需配置、關線回收；極端場景下可能與大量同時載入的子資源共用 256 MiB 池，超出時新連線或載入會明確失敗而非無界膨脹）。
- **帶內 4-byte 標頭為每段切片增加 4 bytes 開銷**：對大訊息可忽略（64 KiB 切片僅 0.006%），對極高頻極小訊息則由批次讀取與合併排程攤平（透過第 0 階段基準驗證）。
- **單則大訊息（最高 1 GiB）的記憶體壓力移轉至 renderer**：若伺服器送出 900 MiB 訊息，記憶體會長在該網站的 sandboxed renderer 內（這正是多行程隔離的預期目標，與 Chromium 及子資源載入一致；Browser 保持 O(1)）。

## 理由和其他做法

完整逐項分析見 [`details.md`](details.md)，核心取捨摘要如下：

1. **為什麼自己寫串流 RFC 6455 codec，而不繼續用 `tokio-tungstenite` 或換外部 crate？**
   - 實查 `tungstenite 0.30.0` 原始碼（`FrameCodec::read_frame`），它收到 frame header 就直接 `in_buffer.reserve(len)` 並收齊整張 frame；而 `scripts/boundary/server.py` 與真實世界都存在單張 60 MiB+ 的 frame，換用低階 `FrameSocket` 依然爆 Browser 記憶體。
   - 另 `WebSocketStream::into_inner()` 會丟棄已預讀的 `tail` 位元組，因此握手也必須直接在 `MaybeTlsStream` 上以最小 HTTP/1.1 處理。
   - 不引進新 crate（如 `fastwebsockets`）可避免 `Cargo.lock` 膨脹、unsafe 審計與重寫整個握手／cookie／TLS 整合。
2. **為什麼下行改用 `ipc::data_pipe` 帶內 4-byte framing，而不是保留 `MessageChunk` 或學 Chromium 另外送 `OnDataFrame`？**
   - 留在控制通道的話，下行 payload 仍佔 256 MiB 佇列且要複製進控制訊息，與 B4／B5／B6 搶額度。
   - 若照 Chromium 拆成「data pipe 放 payload + 控制通道另外送 `OnDataFrame` 標頭」，則高頻小訊息與 0-byte 空 frame 仍會在控制通道大量排隊、還得維持兩通道精準對齊；改把 4-byte 標頭直接放進 data pipe 帶內，控制通道下行 payload 訊息數為 **0**、空 frame 也能自然被 128 KiB ring 背壓，實作更簡潔。
3. **為什麼 ring 預設選 128 KiB、單訊息上限選 1 GiB？**
   - 128 KiB 貼近 Chromium 的 `131,000` bytes 且剛好對齊 `ipc::core::fit` 的 2 的冪次級距，255 條全開也只用 12.5% 的 `RING_LIMIT`。
   - 1 GiB 對齊 B1（[RFC 0215](../0215-subresource-response-bodies/README.md)）子資源 renderer 收齊上限，徹底消除 64 MiB 斷層，又比無上限安全（超限僅關單線，不致觸發整個 renderer OOM）。
4. **為什麼 renderer 採單一合併任務＋雙水位線，而不把每段都發成獨立 task 或保留 IPC `AddReceiveQuota`？**
   - 合併任務＋每輪 `256 KiB`／`64` 則上限防止高頻訊息餓死輸入與繪製；雙水位線直接暫停讀取 `Consumer`，背壓由 `ipc::data_pipe` 自動透過 ring 空間回饋給 `net`，省去來回的 `AddReceiveQuota` 控制訊息。

## 先例

- **Chromium**（`services/network/websocket.cc`、`net/websockets/websocket_channel.cc`、`net/websockets/websocket_frame_parser.cc`、`third_party/blink/renderer/modules/websockets/websocket_channel_impl.cc`）：
  - **照做**：network service 以串流 `WebSocketFrameParser` 逐片解析、固定緩衝寫入 `131,000` bytes 的 `mojo::DataPipe`、滿載即停讀 socket 施壓 TCP；Blink 於 `OnReadable` 排程限流讀取並組裝大訊息；每行程上限 255 條連線。
  - **刻意不同**：Chromium 另外在 mojo 控制通道對每段發 `OnDataFrame(fin, type, data_length)`（需額外針對空 frame 做計數節流）；machopo 直接將 4-byte 標頭寫入 data pipe 帶內，使控制通道零 payload 訊息且天然節流空 frame。另 Chromium renderer 單訊息上限約 4 GiB（受 `Vector`／OOM 限制），machopo 採與子資源一致的 1 GiB 明確上限。
- **Firefox**（`WebSocketChannelParent.cpp`、`WebSocketChannelChild.cpp`）：在 parent process 組裝完整訊息（預設上限 2 GiB）再切 128 KiB 訊息送給 content，且收訊路徑未見流量控制——不採納，因為 machopo 的網路層在 Browser 行程內，必須保證 Browser 記憶體 O(1)。
- **WebKit**（`NetworkSocketChannel`／`NSURLSessionWebSocketTask`）：在獨立 Network process 組完後一則 IPC 送出——不採納，理由同上。

## 已決定的事項

以下六條均於 **2026-12-16** 確認：

1. **（1A，2026-12-16）`net` 端改用純 safe Rust 串流 RFC 6455 codec 與最小 HTTP/1.1 `101` 握手**：
   - 選了什麼：握手後的資料收發改由 `crates/net` 內部純 safe Rust 串流 frame 讀寫器處理（固定 64 KiB 讀緩衝、不預留 frame 全長、`net` 端處理交錯 `Ping`/`Pong`/`Close` 與 RFC 6455 §8.1 失敗即停增量 UTF-8 驗證）；握手改為直接在 `MaybeTlsStream` 上做最小 async HTTP/1.1 `101` 讀寫（重用 `tungstenite` 的 key 工具與既有 cookie／驗證邏輯），保留 `101` 之後的 `tail` 位元組；零新增 `unsafe`、零新外部 crate，`tokio-tungstenite` 維持不刪以供測試伺服器使用。
   - 不選什麼：續用 `tokio-tungstenite` 高階或低階 `FrameSocket`（仍會依 frame 長度預留並緩衝整張 60 MiB+ frame，且 `into_inner()` 會遺失 `tail`）；也不引入新外部 crate。
   - 為什麼：唯獨串流解析能讓 Browser 在面對單張超大 frame 停頓或慢頁時維持 O(1) 記憶體，並對齊 Chromium `WebSocketFrameParser`。
2. **（2A，2026-12-16）下行改走 `ipc::data_pipe` 搭配帶內 4-byte 記錄標頭**：
   - 選了什麼：`WebSocketClientEvent::Opened` 附帶 `ipc::data_pipe::Consumer`，管線內每段切片前加 4-byte `[fin(1b), kind(1b), chunk_len(30b)]` 標頭；移除 `WebSocketClientEvent::MessageChunk` 與 `WebSocketHostRequest::AddReceiveQuota`；`Closing`／`Closed` 留控制通道並與 `Consumer` 的 `Read::Done` 會合。
   - 不選什麼：保留控制通道 `MessageChunk` 配 per-renderer 總預算（仍佔 256 MiB 佇列並需維護跨連線額度協定）；或照 Chromium 拆成 data pipe + 控制通道 `OnDataFrame`（高頻小訊息與 0-byte 空 frame 會灌控制通道）。
   - 為什麼：下行 payload 零位元組進控制通道、複用既有共用記憶體 ring 零複製路徑、0-byte 空 frame 天然受背壓，且與正同步進行的 B2（[RFC 0219](../0219-renderer-to-browser-content/README.md)）零衝突。
3. **（3a-A ＋ 3b-A，2026-12-16）每連線 `data_pipe` 容量 `128 KiB`，renderer 單訊息組裝上限 `1 GiB`**：
   - 選了什麼：每條連線 `data_pipe` 容量定為 `128 KiB`（`131,072` bytes，對齊 `ipc::core::fit` 2 的冪次級距與 Chromium `131,000` bytes；255 條滿開僅佔 `RING_LIMIT = 256 MiB` 的 12.5%；若基準顯著退化可微調至 `256 KiB`）；renderer 下行單訊息上限放寬至 `1 GiB`（超限僅中止該條連線並發 `error` + `close(1006)`，不結束 renderer）；上行 `ws.send()` 維持 `64 MiB`。
   - 不選什麼：512 KiB ring（255 條會吃掉半個 `RING_LIMIT` 壓縮子資源載入）；或維持 64 MiB／不設下行上限（64 MiB 造成網頁可見斷層，無上限容易讓單一訊息引發整個 renderer OOM）。
   - 為什麼：兼顧記憶體節制、吞吐量與跨子系統（B1 子資源）一致性。
4. **（4A，2026-12-16）renderer 單一合併任務、每輪有界排空與 `pending_events` 雙水位線背壓**：
   - 選了什麼：每條連線維持單一合併 `WebSocketPipeReadable(socket_id)` task，每輪最多讀 `256 KiB`（基準需要時可調至 `512 KiB`）或組出 `64` 則完整訊息後讓出；未派送 `pending_events` 達 `2 MiB` 或 `64` 則即暫停讀取 `Consumer`，由 `dom_api::websocket::run_task` 派送完成後送出同執行緒零 IPC 的 `WebSocketCommand::MessageDelivered { socket_id, bytes }` 釋放水位線並重新喚醒讀取。
   - 不選什麼：收到每段就派獨立 task 或不設雙水位線（高頻訊息會餓死主執行緒或在 `pending_events` 裡無界累積，喪失向 TCP 傳遞背壓的效果）。
   - 為什麼：對齊 Chromium `WebSocketChannelImpl::OnReadable`，同時保護主執行緒互動性與端對端背壓。
5. **（5A，2026-12-16）確立 B3／B4／B5／B6 共用控制通道 `256 MiB` 邏輯配額預算表**：
   - 選了什麼：於本份 RFC 與 [RFC 0203 `roadmap.md`](../0203-process-boundary-roadmap/roadmap.md) 定下四個推播子系統在 `MAX_QUEUED_BYTES = 256 MiB` 下的邏輯上限分配：`B3 ≤ 2 MiB`、`B4 ≤ 96 MiB`、`B5 ≤ 4 MiB`、`B6 ≤ 64 MiB`，合計 `166 MiB`、保留 `≥ 90 MiB` 給系統控制訊息（純邏輯天花板，閒置 0 bytes，非預先配置記憶體）。
   - 不選什麼：僅寫 B3 上限、將其餘留給 B4／B5／B6 各自挑選（日後容易各自超估而併發撞 `QueueFull`）。
   - 為什麼：落實 [RFC 0203](../0203-process-boundary-roadmap/README.md) 第 19 條要求，為後續 B4／B5／B6 提供明確設計邊界。
6. **（6A，2026-12-16）一次清光 `protocol/src/websocket.rs` 全部 8 處 `legacy_unbounded`（8 → 0）並於第 0 階段補齊基準與熱路徑測試**：
   - 選了什麼：除移除 `MessageChunk.data` 外，將其餘 7 處欄位全面改為有界型別並從 `scripts/sanity.py` 移除 `websocket.rs` 白名單；第 0 階段先在 `scripts/bench/ipc/ipc.py` 新增 `websocket-receive`（1 MiB × 100）與 `websocket-small-messages`（1,000 × 64 B）量測改前基線，並於 `docs/hot-paths.md` 與 `crates/shell/tests/it/hot_paths.rs` 新增 WebSocket 接收計數測試。
   - 不選什麼：留下 7 處 `legacy_unbounded` 之後再回頭改，或略過基準與熱路徑驗證直接動工。
   - 為什麼：遵循 RFC 0203「量過再改」原則，且一次收斂同一模組所有技術債成本最低。

第 1 階段細部決定（均於 **2026-12-16** 確認）：

7. **（1-1A，2026-12-16）拆出子模組 `crates/net/src/websocket/codec.rs`（主模組維持 `crates/net/src/websocket.rs`），第 1 階段暫保留 `MessageChunk` 出口**：
   - 選了什麼：將連線生命週期留於 `crates/net/src/websocket.rs`、純 safe Rust 握手與串流 frame 編解碼抽至 `crates/net/src/websocket/codec.rs`（採 Rust 2024 無 `mod.rs` 佈局，保持既有路徑不變）；第 1 階段先將 `run_connection` 換接新 `codec.rs` 並以既有 `MessageChunk`（≤ 64 KiB 切片）輸出，待第 2 階段改接 `ipc::data_pipe`。
   - 不選什麼：寫成單一超過 2,200 行的大檔，或將第 1、2 階段合併一次大改。
   - 為什麼：第 1 階段變更完全隔離於 `crates/net`，能立即跑既有全套 WebSocket 整合測試與針對 `codec.rs` 的 mutation test，且 `net` 端已先消除整包 60 MiB 緩衝。
8. **（1-2A，2026-12-16）`101` 回應採純 safe Rust 解析、4-byte 遮罩亂數複用 `aws-lc-rs` CSPRNG（零改動 `Cargo.toml`／`Cargo.lock`）**：
   - 選了什麼：於 `codec.rs` 以純 safe Rust 讀至 `\r\n\r\n`（上限 64 KiB、最多 256 標頭、保留 `tail`）填入既有 `http::HeaderMap` 並複用 `validate_handshake_response()`；上行 client masking key 直接呼叫 `rustls::crypto::aws_lc_rs::default_provider().secure_random.fill(&mut mask)`（靜態快取 provider）。
   - 不選什麼：於根 `Cargo.toml` 與 `crates/net/Cargo.toml` 新增 `httparse` 與 `getrandom` 直接依賴。
   - 為什麼：零新增依賴邊、與 Chromium BoringSSL `RAND_bytes` 等價，且解析器小巧透明易做 100% 突變覆蓋。
9. **（1-3A，2026-12-16）連續空中間分片上限 `1,024` 次 ＋ 單槽 `pending_pong`（≤ 125 B）**：
   - 選了什麼：對連續 0-byte 且 `fin = false` 的未結束資料分片設上限 `1,024` 次（收到非空 payload 或 `fin = true` 歸零，超限送 `Close(1002)` 失敗關閉）；收到 `Ping` 僅覆寫單一槽位 `pending_pong: Option<Vec<u8>>`（≤ 125 B，符合 RFC 6455 §5.5.2）立即排程回覆，不建無界 `Pong` 佇列。
   - 不選什麼：不限連續空續片或為每筆 `Ping` 排隊回覆。
   - 為什麼：防範低頻寬空續片空轉與 `Ping` 洪峰撐爆 Browser 記憶體，且不影響任何正常頁面或 WPT。

## 待決定

以下微調數值將於實作階段依實測決定（不影響架構與已確認決定）：

- **`data_pipe` ring 容量是否由 `128 KiB` 調為 `256 KiB`**，以及 **renderer 單輪排空上限是否由 `256 KiB` 調為 `512 KiB`**：於第 3 階段以 `bench.py ipc` 對照第 0 階段基線，若 `websocket-receive` 或 `websocket-small-messages` 在 95% 信賴區間顯著退化即微調。
- **第 2、3 階段的細部型別與測試情境細節**（例如 `Open.protocols` 封裝 helper、新增壓力情境參數）：於進入各階段前逐段確認。

## 之後的可能

- **上行 `ws.send()` 改走雙向 data pipe 與放寬 64 MiB 上限**：待 B2（[RFC 0219](../0219-renderer-to-browser-content/README.md)）落地 renderer→Browser 拉取把手後，可視需求評估是否套用於 WebSocket 上行。
- **`permessage-deflate`（RFC 7692）**：未來若新增串流壓縮擴充，須留意壓縮炸彈（zip bomb）膨脹比，並在解壓串流寫入 128 KiB pipe 時維持相同固定緩衝背壓，不可整包解壓。
- **WebSocket over HTTP/2（RFC 8441）與 `WebSocketStream` API**：建立於本份的串流 data pipe 管線之上將更容易直接橋接 WHATWG Streams 背壓。
- **DevTools `Network.webSocketFrameReceived` 等 CDP 事件**：可在 `renderer` 端（僅在 DevTools 開啟時）擷取摘要上報，避免 Browser 端重新留存 payload。

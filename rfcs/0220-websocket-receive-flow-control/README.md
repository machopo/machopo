# RFC 0220：WebSocket 收訊息串流與背壓（B3）

- 開始日期：2026-12-16
- 狀態：✅ 已完成：2026-12-16（驗證與基準數據見 [`progress.md`](progress.md)）
- 路線圖：[RFC 0203](../0203-process-boundary-roadmap/README.md) 的 B3（`roadmap.md` 的「軌道 B：大的資料怎麼走」）。依賴 K2（[RFC 0205](../0205-boundary-stress-suite/README.md)），沿用 [RFC 0217](../0217-data-pipe-ring/README.md) 的共用記憶體 ring `ipc::data_pipe`，並相容 A4（[RFC 0218](../0218-bad-message-guards-and-interleaving/README.md)）的每執行緒 `RetiredSet`／`AckEpoch` 退役屏障。
- 細節：[`details.md`](details.md)（改前盤點、`tungstenite 0.30.0` 限制、RFC 6455 串流狀態機、帶內 framing 與會合時序、256 MiB 配額推導、選項比較與三家瀏覽器對照）

## 摘要

原本 `net` 透過 `tokio-tungstenite` 的高階 `WebSocketStream` 在 Browser 行程內完整組裝每則 WebSocket 訊息（單則上限 64 MiB、每 renderer 最多 255 條連線），再切成 256 KiB 的 `WebSocketClientEvent::MessageChunk` 塞進控制通道；當伺服器停在訊息最後 1 byte 之前，或 renderer 主執行緒忙碌不讀時，Browser 的記憶體會隨連線數無界暴增（改前實測 20 條 60 MiB 連線讓 Browser RSS 增加約 1.26 GiB）。

本份 RFC 落地與 Chromium 同型的**逐段串流轉送＋獨立資料管線**架構：

- **`net` 純 safe Rust 串流 RFC 6455 codec 與最小 HTTP/1.1 `101` 握手**：握手後的資料階段改用 `crates/net/src/websocket/codec.rs`（固定 64 KiB 讀緩衝、不預留 frame 全長、於 `net` 端處理交錯 `Ping`/`Pong`/`Close`、RFC 6455 §8.1 失敗即停增量 UTF-8 驗證，並於錯誤前先沖刷同封包內已驗證之前置資料批次）；最小 HTTP/1.1 `101` 握手直接於 `MaybeTlsStream` 實作以完整保留 `\r\n\r\n` 之後的 `tail` 位元組；僅於 Windows 設 `SO_RCVBUF = 2 MiB` 以避免預設 64 KiB 在 `data_pipe` 短暫背壓時觸發 15.6 ms loopback TCP 停頓（Linux／macOS 維持核心自動調校）；零新增 `unsafe`、零改動 `Cargo.toml`／`Cargo.lock`。
- **下行改走 `ipc::data_pipe`（256 KiB ring）**：`WebSocketClientEvent::Opened` 附帶一條 `ipc::data_pipe::Consumer`，管線內使用 4-byte 帶內記錄標頭（`[fin(1b), kind(1b), chunk_len(30b)] + payload`）串流遞送最多 `64 KiB + 4 B` 的合併批次；移除 `MessageChunk` 與 `AddReceiveQuota`，下行 payload 零位元組經過 256 MiB 控制通道，且 0-byte 空 frame 同樣受 ring 背壓。
- **renderer 端 1 GiB 上限、合併排程與雙水位線**：renderer 單則下行訊息組裝上限放寬至 **1 GiB**（與子資源一致，超限僅中止該條連線不結束 renderer）；主執行緒、DedicatedWorker 與 SharedWorker 共用 `WebSocketLocalEvents` 單一合併排程、每輪最多排空 `512 KiB` 或 `64` 則完成訊息，搭配 `pending_events` 雙水位線（`2 MiB` 或 `64` 則）與同執行緒零 IPC 的 `WebSocketCommand::MessageDelivered` 通知，滿載時暫停讀 pipe 讓背壓一路傳回 TCP。
- **確立控制通道配額並清光 `websocket.rs` 舊債**：定下 B3／B4／B5／B6 共用控制通道 `256 MiB` 的邏輯上限預算表（最壞合計 `166 MiB < 256 MiB`，閒置 0 bytes），清光 `crates/protocol/src/websocket.rs` 全部 8 處 `#[wire_len(legacy_unbounded)]`（8 → 0，連帶縮減 `renderer.rs` 92 → 90），並於 `bench.py ipc` 與 `hot_paths` 補齊 WebSocket 基準與複製次數守門測試。

## 動機

改前的情況（詳見 [`details.md`](details.md) 與 [RFC 0203 `details.md`](../0203-process-boundary-roadmap/details.md)）：

- **Browser 記憶體隨網路輸入無界膨脹（違反 RFC 0203 規則 3 與規則 6）**：
  - 原本 `crates/net/src/websocket.rs` 呼叫 `tokio-tungstenite` 的 `WebSocketStream::next()`，底層 `tungstenite 0.30.0` 的 `FrameCodec::read_frame()` 收到 frame 標頭後立即 `reserve(frame_len)`（最高 64 MiB）並收齊整張 frame，再由 `WebSocketContext` 緩衝整則 `IncompleteMessage`；既有 2 MiB 配額只能節流「組完之後的 `MessageChunk` 發送」，完全擋不住組裝過程本身。
  - 改前實測 20 條連線各送 60 MiB 訊息時，少送最後 1 byte 停住（`websocket-messages-stalled`）與主執行緒忙碌未讀（`websocket-messages-unread`）均使 Browser RSS 暴增約 `1.26 GiB`；單一 renderer 最多 255 條連線理論最壞可撐爆約 16 GiB。
- **下行大訊息佔用共用控制通道且存在 64 MiB 網頁可見斷層**：
  - 下行 `MessageChunk`（每塊 256 KiB）全數走單一 `control_channel`（佇列上限 256 MiB），與 B4／B5／B6 搶佔同一條通道額度，也無法享有按連線獨立的共享記憶體 ring 路徑。
  - Browser 側組裝上限造成網頁收到超過 64 MiB 的單則 WebSocket 訊息直接 `1006` 斷線（Chromium 上限約 4 GiB，且記憶體計在 sandbox 內的 renderer 行程）。
- **`protocol/src/websocket.rs` 尚餘 8 處 `#[wire_len(legacy_unbounded)]` 且缺乏效能／熱路徑守門**：
  - `Open.protocols`、`SendChunk.data`、`Close.reason`、`Opened.protocol`、`Opened.extensions`、`MessageChunk.data`、`Closing.reason`、`Closed.reason` 原列於 `scripts/sanity.py` 的 `PROTOCOL_LEGACY_UNBOUNDED` 白名單。
  - `scripts/bench/ipc/ipc.py`、`docs/hot-paths.md` 與 `crates/shell/tests/it/hot_paths.rs` 原本尚未納入 WebSocket。

### 目標

1. **Browser 每條 WebSocket 連線常駐記憶體嚴格有界（規則 3、規則 6）**：
   - `net` 端每條連線維持固定 `64 KiB` 讀緩衝，不依 frame 或訊息長度配置；下行改經每條連線 `256 KiB` 的 `ipc::data_pipe` ring 串流轉送，255 條全開合計最多 `63.75 MiB`（佔 `RING_LIMIT = 256 MiB` 的 24.9%），按需配置、關閉即回收。
   - `tests/boundary/websocket-messages-stalled.toml` 與 `tests/boundary/websocket-messages-unread.toml` 轉為 `pass`，並補上 100 MiB 單訊息（`websocket-large-message.toml`）與 4 × 50,000 筆 0-byte 空 frame 洪峰（`websocket-empty-flood.toml`）壓力情境。
2. **renderer 端安全組裝大訊息且不餓死事件迴圈**：
   - 下行單訊息上限由 64 MiB 提升至 **1 GiB**，超限或配置失敗僅以 `error` + `close(1006)` 中止該條連線，不結束 renderer。
   - 單一合併排程任務＋每輪 `512 KiB`／`64` 則上限＋`pending_events` 雙水位線（`2 MiB`／`64` 則），主執行緒忙碌或頁面停讀時背壓穩定傳回 TCP。
3. **確立 B3／B4／B5／B6 共用控制通道 256 MiB 上限配額表**：
   - B3 下行 payload 不進控制通道（控制訊息 `Opened`／`Closing`／`Closed`／`SendAck` 合計 ≤ `2 MiB`），四子系統最壞併發合計 `166 MiB < 256 MiB`（預留 `≥ 90 MiB` 系統空間）。
4. **清光 `crates/protocol/src/websocket.rs` 全部 8 處 `legacy_unbounded`（8 → 0）**：
   - 自 `scripts/sanity.py` 移除 `websocket.rs` 整筆白名單，縮減 `renderer.rs`（`92 → 90`）與 `renderer/src/websocket.rs` `let_underscore_must_use`（`10 → 7`），並更新 `crates/protocol/MESSAGES.md`。
5. **先量再改並守住吞吐量與熱路徑**：
   - 第 0 階段先於 `bench.py ipc` 建立 `websocket-receive`（1 MiB × 100）與 `websocket-small-messages`（1,000 × 64 B）改前基線，改完後重跑並以 `--against` 對照驗證無退化；於 `docs/hot-paths.md` 與 `crates/shell/tests/it/hot_paths.rs` 鎖住控制通道 0 則 payload 訊息與 2 次 ring 複製。

### 不在範圍內

- **上行 `ws.send()` 改走 `data_pipe` 或放寬 64 MiB 上限**：上行已由既有 `SendChunk`（256 KiB）與 2 MiB `SendAck` 視窗逐塊串流且不積壓於 Browser；改走 renderer→Browser pipe 與同步進行中的 B2（[RFC 0219](../0219-renderer-to-browser-content/README.md)）重疊，留待後續評估。
- **`permessage-deflate`（RFC 7692）、WebSocket over HTTP/2（RFC 8441）、`WebSocketStream` API**：屬功能擴充，非行程邊界修正。
- **DevTools `Network.webSocket*` CDP 事件、CSP `connect-src`、HTTP `401`／proxy 驗證、條件式弱參考 GC**：維持既有行為與 `docs/limitations.md` 紀錄。
- **`dom_wasm` WIT 擴充**：WebSocket 仍僅對 JS 暴露於 `Window`、`DedicatedWorker`、`SharedWorker`。
- **WebSocket 主人離開後的殘留清理與取消（A3）**：維持既有文件／worker 銷毀 `Abort` 行為，更深入的生命週期統一歸 A3。
- **新增外部 crate 或 `unsafe`**：全程純 safe Rust，零改動 `Cargo.toml`／`Cargo.lock`（既有 `tokio-tungstenite` 保留供測試伺服器與握手 key 工具使用）。

### 已解決／更新的 `docs/limitations.md` 條目

- 「隔離」：「頁面的內容能讓 Browser 的記憶體沒有上限地長」移除「和 WebSocket 的訊息」。
- 「網路」：
  - 「`WebSocket`」更新為下行固定 `64 KiB` 讀緩衝＋每連線 `256 KiB` `ipc::data_pipe` 串流背壓與 renderer `1 GiB` 組裝上限，上行維持 `64 MiB` 與 `256 KiB` `SendChunk`／`2 MiB` 視窗。
  - 「不走串流的載入…」刪除結尾「`WebSocket` 的訊息也是在 Browser 組好整則才交給 renderer（每條連線最多 64 MiB，每個 renderer 255 條）。」。
  - 「renderer 是自己的 process 時，它同時開著的 data pipe…」補述 WebSocket 下行管線共用同一個 `256 MiB` ring 池（每條 `256 KiB`，255 條最多 `63.75 MiB`）與滿池時新連線安全失敗的行為。

### 和其他 RFC 的先後與並行隔離

- **與 B2（[RFC 0219](../0219-renderer-to-browser-content/README.md)）並行零邏輯衝突**：未改動 `crates/ipc`、上行 `ResourceRequest`／`BlobUrlData` 或 `blob_storage`，全數改動集中於 WebSocket 垂直切面。
- **接續 A4（[RFC 0218](../0218-bad-message-guards-and-interleaving/README.md)）**：完整保留並沿用每執行緒 `RetiredSet`、`AckEpoch`、`WorkerDone` 與 `BoundedUrl` 防護。
- **與 B4／B5／B6 的介面約定**：透過決定 5 確立的 `256 MiB` 控制通道邏輯預算表，後續三份各自在配額內實作即可。

## 設計概要

**給網頁作者與使用者**：

- 頁面開啟多條 WebSocket 並接收大型訊息時，就算伺服器傳到一半停住，或頁面正在執行耗時 JS 暫時未處理 `onmessage`，Browser 行程記憶體保持平穩；頁面向後積壓時會自然對遠端伺服器施加 TCP 背壓。
- 單則下行 WebSocket 訊息不再卡在 64 MiB 就 `1006` 斷線，改為支援至 **1 GiB**（超出 1 GiB 時該條連線依規格觸發 `error` 並以 `1006` 關閉，頁面與其他連線不受影響）。
- `--single-process` 模式下，`ipc::data_pipe` 自動使用同行程零複製的 `Pipe::Local`，同樣保有固定 `64 KiB` 網路讀緩衝、`256 KiB` 管線背壓與 `pending_events` 雙水位線節流。

**給後續維護者**：

- 下行資料全部由 `WebSocketClientEvent::Opened { socket_id, protocol, extensions, data_pipe }` 附帶的 `ipc::data_pipe::Consumer` 承載，控制通道只留生命週期控制訊號（`Opened`、`Closing`、`Closed`、`SendAck`），不再存在 `MessageChunk` 或 `AddReceiveQuota`。
- `crates/protocol/src/websocket.rs` 全部欄位皆為靜態有界型別（`IS_FULLY_BOUNDED == true`，`legacy_unbounded = 0`），新增欄位必須遵循相同規則。

## 詳細設計

### 1. `net` 端純 safe Rust 串流 RFC 6455 codec 與最小 HTTP/1.1 `101` 握手

- **模組切分**：保留 `crates/net/src/websocket.rs`（連線生命週期、TLS、Cookie、握手鎖與主迴圈）並拆出子模組 `crates/net/src/websocket/codec.rs`（握手讀寫、串流 frame 讀寫與增量 UTF-8 驗證）：
  1. **最小 async HTTP/1.1 `101` 握手**：直接於 `MaybeTlsStream<TcpStream>` 上寫出 `GET <path> HTTP/1.1` Upgrade 請求（沿用 `Sec-Fetch-*`、`Cookie`、`Origin`、`Sec-WebSocket-Protocol`、per-`(host, port)` `host_handshake_lock`、Fetch §2.9 bad port 與 Mixed Content 檢查，並複用 `tungstenite` 的 `generate_key` 與 `derive_accept_key`）。回應標頭以純 safe Rust 解析（總上限 64 KiB、最多 256 個標頭、拒絕 HTTP/1.0 與 obs-fold，填入既有 `http::HeaderMap`），保留既有 `validate_handshake_response`、非 `101` `Set-Cookie` 寫回與拒跟 `3xx` 邏輯，並**完整保留 `101` `\r\n\r\n` 之後已預讀的 `tail` 位元組**交給 `FrameReader`。
  2. **串流 frame 讀取器（固定 64 KiB 緩衝）**：
     - 單一固定大小 `64 KiB` 讀緩衝區，絕不依 wire 上的 `payload_len` 呼叫 `Vec::reserve`。
     - 嚴格驗證 RFC 6455 §5 規則：拒絕伺服器端 masked frame（`1002`）、非零 `RSV1..3`（`1002`）、未知 opcode（`1002`）、控制 frame 分片或長度 > 125（`1002`）、非法 `Continuation`／分片交錯（`1002`）、非最小長度編碼與 MSB 置位（`1002`），以及連續 `> 1,024` 次空非最終分片（`1002`）。
     - **控制 frame 交錯處理**：分片資料訊息中途收到的 `Ping` 覆寫單槽 `pending_pong: Option<Vec<u8>>`（≤ 125 B，符合 RFC 6455 §5.5.2）優先回覆 `Pong`；`Pong` 忽略；`Close` 依 RFC 6455 §5.5.1 驗證狀態碼與完整 UTF-8 reason，回送對等 `Close` 並通知 `Closing` → drop `Producer` → 通知 `Closed`。
     - **增量 UTF-8 驗證（RFC 6455 §8.1 失敗即停）**：針對 `Text` 訊息維護最多 3 bytes 的 `IncrementalUtf8`，每段切片即時驗證；遇非法位元組（含 surrogate、overlong 或 `fin` 殘留未完序列）立即送 `Close(1007)` 並以失敗結束。
     - **批次打包與錯誤前先沖刷（WPT `websockets/interfaces/WebSocket/events/018.html` 實測修訂）**：`poll_next_pipe_or_control` 將已緩衝相鄰資料切片打包進最多 `64 KiB + 4 B`（`65,540` bytes）的單一 `PipeOrControl::DataBatch`（避免完整 `64 KiB` TCP 讀取被切成 `65,532 B` + `4 B` 孤兒記錄），不跨控制 frame 重排；若同一筆 TCP 讀取中於合法資料 frame 後緊接非法 frame（例如 `"test"` 後接無效 opcode 3），`FrameReader` 先將錯誤暫存於 `pending_error: Option<CodecError>` 並先回傳已驗證的 `DataBatch`，於下一輪 poll 才浮出 `CodecError`，確保合法前置訊息先於 `error` + `close` 送達。
     - **可取消安全背壓與 Windows `SO_RCVBUF`**：`run_connection` 以 `PipeState::{Idle(Producer), Writing(Pin<Box<...>>), Closed}` 優先走 `try_write` 快路徑，ring 滿時切入 `Writing` 暫停呼叫 `stream.poll_read()` 施壓 TCP，同時維持 `SendChunk`／`Close`／`Abort`／`close_deadline` 即時回應。Windows 平台於 `connect_tcp` 建立 `tokio::net::TcpSocket` 並在 `connect` 前呼叫 `set_recv_buffer_size(WEBSOCKET_FLOW_WINDOW_BYTES)`（`2 MiB`），避免 Windows 預設 `64 KiB` `SO_RCVBUF` 在短暫 `data_pipe` 背壓下觸發 15.6 ms loopback／window-update 停頓；Linux 與 macOS 保持 `TcpStream::connect` 不動以保留核心自動調校。
  3. **上行 frame 寫入器**：維持既有 `SendChunk` 串流分片寫入邏輯，直接複用 `rustls::crypto::aws_lc_rs` CSPRNG 產生 4-byte 隨機遮罩，並以 `64 KiB` 固定分塊寫入與保留 `2 MiB` `SendAck` 視窗。

### 2. 下行 `ipc::data_pipe` 帶內 4-byte 記錄格式與生命週期會合

- **pipe 開啟與大小**：
  - `net` 在 `101` 握手驗證成功後呼叫 `ipc::data_pipe::create(WEBSOCKET_DATA_PIPE_BYTES)`（`256 KiB = 262,144` bytes，2 的冪次級距，可同時容納四個 `64 KiB + 4 B` 完整批次並於每 `128 KiB` 回報 `PipeRead`，讓生產者與消費者雙緩衝管線化不互相停等；255 條全開最多 `63.75 MiB`，佔 `RING_LIMIT = 256 MiB` 的 24.9%）。
  - 原本規劃預設 `128 KiB`（每輪排空 `256 KiB`），第 3 階段實測發現 `2 × (64 KiB + 4 B) = 131,080 > 131,072`，導致 `128 KiB` ring 無法同時容納兩個滿批且 `PipeRead` 頻率倍增；遂依預留方案調整為 `256 KiB` ring 與 `512 KiB`／輪排空上限。
  - `WebSocketEvents::event(&mut self, event: WebSocketClientEvent) -> bool` 於 Browser 端 `Responder::send_part` 遭拒（例如 `Opened` 超過 `RING_LIMIT = 256 MiB`）時即時移除並退役 `socket_id` 後回傳 `false`，`net` 端立刻 drop `Producer` 並關閉底層 TCP，不洩漏連線亦不誤殺 renderer。
- **帶內記錄格式（little-endian `u32` 標頭＋payload）**：
  - 每個切片前固定寫入 4 bytes `u32`：bit 31 為 `fin`、bit 30 為 `kind`（`0` = `Text`，`1` = `Binary`）、bits 0..30 為 `chunk_len`（`0..=65,536`）。
  - **0-byte 空訊息保護**：空訊息仍寫入 4 bytes 標頭（`fin=1, chunk_len=0`），在 `256 KiB` ring 內最多預載 `65,536` 筆即滿載觸發背壓，阻絕空 frame 洪峰繞過流控。
- **EOF 與 `Closing`／`Closed` 會合**：
  - `net` 在所有已接受資料批次寫入 `Producer` 後嚴格先 drop `Producer`（觸發 `ReadInto::Done`），再發送 `Closing`／`Closed`。
  - 無論正常關閉（`failed == false`）或協定／傳輸錯誤（`failed == true`），只要 renderer 收到 `Closing`／`Closed` 時 `entry.pipe.is_some()`，便暫存 `pending_closing`／`pending_closed`（保留 `failed` 與 `retire_epoch`）並排程排空，直到 `Consumer` 讀到 `ReadInto::Done`：已完整組裝的前置訊息照規格先於 `error` + `close` 派發（修正 WPT `events/018.html`），任何未完成的殘餘分片一律丟棄；前端主動 `Abort` 則維持立即丟棄 `Consumer` 與未完緩衝。
  - **退役屏障相容**：保留 A4 的 `Closed.retire_epoch`、`AckEpoch` 與 `WorkerDone`，於最終 `Closed` 落定時推進 epoch。

### 3. renderer 端組裝上限、單一合併排程與雙水位線背壓

- **下行單訊息組裝上限 = `1 GiB`**（`MAX_INBOUND_WEBSOCKET_MESSAGE_BYTES = 1024 * 1024 * 1024`）：
  - 對齊子資源 renderer 收齊上限；多切片大訊息首片 `>= 32 KiB` 時預留 `256 KiB`（`try_reserve` OOM 安全），單片完成則 `try_reserve_exact(chunk_len)`。
  - 超過 `1 GiB`、`try_reserve` 失敗、或帶內標頭不變式違規（`chunk_len > 64 KiB`、未完訊息中途切換 `kind`、EOF 時記錄截斷）時，renderer 立即丟棄 `Consumer`、向 Browser 送出 `WebSocketHostRequest::Abort { socket_id }`，並僅對該條連線派發 `error` + `close(1006)`，不結束 renderer。
  - 上行 `ws.send()` 維持 `MAX_WEBSOCKET_MESSAGE_BYTES = 64 MiB`。
- **單一合併排程與每輪有界排空**：
  - `WebSocketManager` 持有 `wake_local: Arc<dyn Fn() + Send + Sync>` 與共享 `ready_pipes: Arc<Mutex<ReadyPipes>>`，由主執行緒、DedicatedWorker 與 SharedWorker 共用 `WebSocketLocalEvents` 任務排空。
  - `Consumer::watch` 回呼僅在 `!wake_scheduled` 時排入單一 `WebSocketLocalEvents` 任務。
  - 每輪對單條連線迴圈呼叫 `Consumer::read_into()` 解析帶內標頭並組裝，達以下任一條件即停：
    1. `ReadInto::Empty` 或 `ReadInto::Done`（觸發 EOF 會合）。
    2. 本輪已自 pipe 讀取達 **`512 KiB`** 或已組出 **`64` 則完整訊息**（讓出事件迴圈並重排下一輪）。
    3. 該連線尚未被 `dom_api::websocket::run_task` 派送的緩衝達**雙水位線**（合計 **`>= 2 MiB`** 或 **`>= 64` 則訊息**）：置 `pipe_paused = true` 停止讀取，讓 ring 填滿把背壓推回 `net` 與 TCP。
- **同執行緒零 IPC 水位線釋放**：
  - `dom_api::websocket::run_task` 每處理完一則 `TextMessage`／`BinaryMessage`（含 `bytes == 0` 的空訊息，且即使已進入 `CLOSING` 抑制派送亦同）立即透過同執行緒 `WebSocketSubmitter` 送出 `WebSocketCommand::MessageDelivered { socket_id, bytes }`，零跨行程 IPC，完全取代 `AddReceiveQuota`。
  - `WebSocketManager` 扣減計數與位元組，於兩者皆回落水位線以下且 `pipe_paused == true` 時解除暫停並排程續讀。

### 4. B3／B4／B5／B6 共用控制通道 `256 MiB` 上限預算表

`ipc::core::channel::MAX_QUEUED_BYTES = 256 MiB` 是單條控制通道的未讀佇列斷線天花板（純邏輯上限，閒置 0 bytes）。為避免 B3／B4／B5／B6 併發推播時撞破 `256 MiB` 誤斷線，確立四個推播子系統的邏輯上限分配：

| 子系統 | 傳輸路徑 | 控制通道最壞配額 | 備註 |
| --- | --- | --- | --- |
| **B3（WebSocket）** | 下行 payload 走 `ipc::data_pipe`（255 條 × 256 KiB ≤ 63.75 MiB，由 `RING_LIMIT = 256 MiB` 按需配置） | **≤ 2 MiB** | 僅 `Opened`／`Closing`／`Closed`／`SendAck` 控制訊息 |
| **B4（`BroadcastChannel`／`postMessage`／`MessagePort`／`storage`）** | 控制通道（跨行程大訊息由 B4 設計節流／拉取） | **≤ 96 MiB** | 單一接收端跨來源推播總上限 |
| **B5（Viz／Canvas）** | Browser→Renderer 僅 `BeginFrame`／資源回收等小訊號 | **≤ 4 MiB** | Renderer→Browser 方向由 B5 另行限制 ≤ 128 MiB |
| **B6（IndexedDB `OpResult`／DOM storage）** | 控制通道（大值依 B6 設計節流或走 pipe） | **≤ 64 MiB** | 每 renderer 在途查詢結果視窗上限 |
| **系統控制與安全餘裕** | 導覽、輸入事件、DevTools、RPC、退役屏障 | **≥ 90 MiB** | 確保高壓下系統控制訊息永不撞 `QueueFull` |
| **合計** | — | **166 MiB < 256 MiB** | 全為邏輯上限，閒置記憶體為 0 bytes |

### 5. `crates/protocol/src/websocket.rs` 清光 `legacy_unbounded`（8 → 0）

| 原欄位 | 處理方式 | 新型別／上限 |
| --- | --- | --- |
| `WebSocketClientEvent::MessageChunk.data` | **移除整個 variant**（連同 `AddReceiveQuota`） | 改走 `Opened.data_pipe: ipc::data_pipe::Consumer` |
| `WebSocketHostRequest::SendChunk.data` | 改有界型別 | `BoundedWebSocketChunk`（`BoundedBigBuffer<256 KiB>`） |
| `WebSocketHostRequest::Close.reason` | 改有界型別 | `BoundedWebSocketCloseReason`（`BoundedString<123>`） |
| `WebSocketClientEvent::Closing.reason` | 改有界型別 | `BoundedWebSocketCloseReason`（`BoundedString<123>`） |
| `WebSocketClientEvent::Closed.reason` | 改有界型別 | `BoundedWebSocketCloseReason`（`BoundedString<123>`） |
| `WebSocketClientEvent::Opened.protocol` | 改有界型別 | `BoundedWebSocketProtocol`（`BoundedString<64 KiB>`） |
| `WebSocketClientEvent::Opened.extensions` | 改有界型別 | `BoundedWebSocketProtocol`（`BoundedString<64 KiB>`） |
| `WebSocketHostRequest::Open.protocols` | 改有界型別（冷路徑一次） | `BoundedWebSocketProtocols`（`BoundedWire<Vec<String>, 128 KiB>`） |

於 `crates/protocol/tests/it/boundary.rs` 以編譯期 `const { assert!(IS_FULLY_BOUNDED) }` 鎖定 `WebSocketHostRequest` 與 `WebSocketClientEvent`，自 `scripts/sanity.py` 移除 `crates/protocol/src/websocket.rs` 白名單，同步更新 `crates/protocol/MESSAGES.md`。

### 6. 模型與證明

沿用 `ipc::data_pipe` 既有 ring／pipe 的 TLA+ 與 Verus 證明以及 A4 既有 `Retirement.tla`，未引入新的有狀態跨行程額度協定，無須新增 TLA+ 模型；renderer 端帶內解碼、EOF／`Closed` 會合與 `net` codec 不變式由單元測試、WPT 與突變測試守住（詳細驗證結果見 [`progress.md`](progress.md)）。

## 缺點

- **自行維護一套 RFC 6455 資料 frame 編解碼器（`crates/net/src/websocket/codec.rs`）**：雖無壓縮擴充且規格單純，仍須長期維持協議合規與邊界安全（由單元測試、WPT `websockets/` 全套與突變測試把關）。
- **每條活躍 WebSocket 連線佔用 `256 KiB` `data_pipe` ring**：多行程模式下 255 條同時開啟的連線最多佔用 `63.75 MiB` 的 `RING_LIMIT` 共享記憶體（按需配置、關線回收；滿池時新連線以 `error` + `close(1006)` 安全失敗）。
- **Windows 端顯式設定 `SO_RCVBUF = 2 MiB`**：避開 Windows 預設 64 KiB 在短暫背壓下觸發 15.6 ms loopback／window-update 停頓的現象；255 條全數被惡意伺服器灌滿且頁面停讀時核心側接收緩衝最多累計約 510 MiB（按需配置、不計入 Browser RSS，與 Chromium 的 ~2 MiB／連線 TCP 接收視窗同級）。
- **帶內 4-byte 標頭為每段切片增加 4 bytes 開銷**：對 64 KiB 大切片僅 0.006%，對高頻小訊息則由批次打包與零 IPC 合併排程攤平（實測 `websocket-small-messages` 反降超過一半）。
- **單則大訊息（最高 1 GiB）的記憶體壓力移轉至 renderer**：記憶體長在該網站的 sandboxed renderer 內，Browser 保持 O(1)。

## 理由和其他做法

完整逐項分析見 [`details.md`](details.md)，核心取捨摘要如下：

1. **自寫純 safe Rust 串流 RFC 6455 codec，取代 `tokio-tungstenite` 生產資料層**：`tungstenite 0.30.0` `FrameCodec::read_frame` 依 wire `payload_len` 立即 `reserve` 整張 frame（60 MiB+ 即爆 Browser 記憶體），且 `WebSocketStream::into_inner()` 會遺失 `101` 後的 `tail` 位元組；不引入新 crate 可避免 `Cargo.lock` 膨脹與額外 `unsafe` 審計。
2. **下行走 `ipc::data_pipe` 帶內 4-byte framing**：相較保留控制通道 `MessageChunk` 或學 Chromium 另外送控制通道 `OnDataFrame`，帶內 4-byte 標頭讓控制通道下行 payload 訊息為 **0**、0-byte 空 frame 天然受 ring 背壓，且無須跨通道對齊。
3. **`256 KiB` ring（搭配 `512 KiB`／輪排空）與 `1 GiB` 下行上限**：相較初版 `128 KiB` ring，`256 KiB` 可雙緩衝容納四個 `64 KiB + 4 B` 批次並減半 `PipeRead` 頻率，255 條仍僅佔 `RING_LIMIT` 不到四分之一；`1 GiB` 對齊子資源 renderer 收齊上限，同時消除 64 MiB 網頁斷層與無上限 OOM 風險。
4. **Windows 專屬 `SO_RCVBUF = 2 MiB`**：`MACHOPO_TRACE` 與 `ipc.py` 實測定位 10–15 ms 停頓源自 Windows 預設 64 KiB `SO_RCVBUF` 在 `data_pipe` 背壓暫停讀 socket 時觸發系統 15.6 ms TCP tick；實測 `512 KiB` 仍小於 1 MiB 訊息而偶發停頓，`2 MiB` 徹底消除停頓（吞吐量由 431 躍升至 2,853 MiB/s），且僅於 `#[cfg(windows)]` 啟用以保留 Linux／macOS 核心自動調校。
5. **同執行緒零 IPC `MessageDelivered` 雙水位線**：以 `2 MiB`／`64` 則雙水位線暫停讀 pipe 取代跨行程 `AddReceiveQuota`，節省回程控制訊息並防止空訊息鎖死計數水位線。

## 先例

- **Chromium**（`services/network/websocket.cc`、`net/websockets/websocket_channel.cc`、`net/websockets/websocket_frame_parser.cc`、`third_party/blink/renderer/modules/websockets/websocket_channel_impl.cc`）：
  - **照做**：network service 以串流 frame parser 逐片解析、固定緩衝寫入 `mojo::DataPipe`、滿載即停讀 socket 施壓 TCP；Blink 合併排程限流讀取並組裝大訊息；每行程上限 255 條連線。
  - **刻意不同**：Chromium 另外在 mojo 控制通道對每段發 `OnDataFrame(fin, type, data_length)`（需另行節流空 frame）；machopo 直接將 4-byte 標頭寫入 data pipe 帶內，使控制通道零 payload 訊息且天然節流空 frame。另 Chromium renderer 單訊息上限約 4 GiB，machopo 採與子資源一致的 1 GiB 明確上限；每連線 ring 選 `256 KiB` 以對齊 64 KiB 讀緩衝批次雙緩衝。
- **Firefox**（`WebSocketChannelParent.cpp`、`WebSocketChannelChild.cpp`）與 **WebKit**（`NetworkSocketChannel`）：皆於 parent／network process 組齊訊息，不適用於網路層位於 Browser 行程內的 machopo。

## 已決定的事項

全部架構與各階段細部決定均於 **2026-12-16** 確認並落地：

1. **（1A，2026-12-16）`net` 端改用純 safe Rust 串流 RFC 6455 codec 與最小 HTTP/1.1 `101` 握手**：握手後全面改由 `crates/net/src/websocket/codec.rs` 串流編解碼（固定 64 KiB 緩衝、交錯控制 frame、增量 UTF-8 驗證），最小 `101` 握手保留 `tail`，零新增 `unsafe` 與外部 crate。不選續用 `tokio-tungstenite` 資料層或引入新 crate。
2. **（2A，2026-12-16）下行改走 `ipc::data_pipe` 搭配帶內 4-byte 記錄標頭**：`Opened` 附帶 `Consumer`，移除 `MessageChunk` 與 `AddReceiveQuota`，`Closing`／`Closed` 留控制通道並與 `ReadInto::Done` 會合。不選保留 `MessageChunk` 或另發控制通道 `OnDataFrame`。
3. **（3a-A ＋ 3b-A，2026-12-16）每連線 `data_pipe`（初設 `128 KiB`，第 3 階段依實測調為 `256 KiB`），renderer 單訊息上限 `1 GiB`**：上行維持 `64 MiB`；下行 1 GiB 對齊子資源上限，超限僅單線 `1006`。不選 `512 KiB` ring 或維持 64 MiB／無上限。
4. **（4A，2026-12-16）renderer 單一合併任務、每輪有界排空（第 3 階段調為 `512 KiB`／`64` 則）與 `pending_events` 雙水位線（`2 MiB`／`64` 則）**：由 `dom_api::websocket::run_task` 同執行緒零 IPC 呼叫 `MessageDelivered` 釋放水位線。不選逐段派發獨立 task 或保留 IPC `AddReceiveQuota`。
5. **（5A，2026-12-16）確立 B3／B4／B5／B6 共用控制通道 `256 MiB` 邏輯配額預算表**：`B3 ≤ 2 MiB`、`B4 ≤ 96 MiB`、`B5 ≤ 4 MiB`、`B6 ≤ 64 MiB`，合計 `166 MiB < 256 MiB`（保留 `≥ 90 MiB` 系統空間，閒置 0 bytes）。
6. **（6A，2026-12-16）一次清光 `protocol/src/websocket.rs` 全部 8 處 `legacy_unbounded`（8 → 0）並先量再改**：第 0 階段先補 `bench.py ipc` WebSocket 案例建立基線，並補齊 `docs/hot-paths.md` 與 `hot_paths::a_websocket_message`。
7. **（1-1A，2026-12-16）拆出子模組 `crates/net/src/websocket/codec.rs`（主模組留於 `crates/net/src/websocket.rs`）**：第 1 階段暫保留 `MessageChunk` 出口先行驗證 codec，第 2 階段切換 `ipc::data_pipe`。
8. **（1-2A，2026-12-16）`101` 回應採純 safe Rust 解析、4-byte 遮罩複用 `aws-lc-rs` CSPRNG**：零改動 `Cargo.toml`／`Cargo.lock`。
9. **（1-3A，2026-12-16）連續空中間分片上限 `1,024` 次＋單槽 `pending_pong`（≤ 125 B）**：防低頻寬空續片空轉與 `Ping` 洪峰。
10. **（2-1A，2026-12-16）`WebSocketEvents::event -> bool` 於 `Opened` 被拒即時關閉 TCP 並移除 `WebSocketClientEvent` 的 `Clone`**：與 `Responder::send_part` 配合處理 `RING_LIMIT` 滿載不洩漏且不誤殺 renderer。
11. **（2-2A，2026-12-16）`Open.protocols` 採 `BoundedWire<Vec<String>, 128 KiB>` 並清光 `websocket.rs`（8 → 0）與 `renderer.rs`（92 → 90）**：於 `protocol` 整合測試加編譯期 `IS_FULLY_BOUNDED` 斷言。
12. **（2-3A，2026-12-16）`WebSocketCommand::MessageDelivered` 取代 `AddReceiveQuota`（0-byte 空訊息必回報）並沿用單一 `wake_local`＋`ready_pipes`**：三類執行緒共用 `WebSocketLocalEvents`。
13. **（3-1A ＋ 3-2A，2026-12-16）補兩支新壓力情境、WPT `events/018.html` 順序修訂與基準微調**：
    - `websocket-messages-stalled.toml`／`websocket-messages-unread.toml` 轉為 `pass`，新增 `websocket-large-message.toml`（100 MiB）與 `websocket-empty-flood.toml`（4 × 50,000 空 frame）。
    - 依 WPT `websockets/interfaces/WebSocket/events/018.html` 實測，改由 `FrameReader::pending_error` 先沖刷同封包前置已驗證 `DataBatch`、且 renderer `PendingClosed` 於 `failed == true` 亦會合 `ReadInto::Done` 先派發已完整前置訊息再送 `error` + `close`（未完分片仍丟棄；主動 `Abort` 仍立即丟棄）。
    - 依 `MACHOPO_TRACE` 與 `bench.py ipc` 實測，將 ring 調為 `256 KiB`（每輪排空 `512 KiB`、大切片預留 `256 KiB`）並於 `#[cfg(windows)]` 設 `SO_RCVBUF = 2 MiB`，徹底消除 Windows 預設 64 KiB 導致的 15.6 ms loopback TCP 停頓，使 `websocket-receive` 與 `websocket-small-messages` 雙雙顯著超越改前基線與 Chrome 152（見 [`progress.md`](progress.md)）。

## 之後的可能

- **上行 `ws.send()` 改走雙向 data pipe 與放寬 64 MiB 上限**：待 B2（[RFC 0219](../0219-renderer-to-browser-content/README.md)）落地 renderer→Browser 拉取把手後，可視需求評估是否套用於 WebSocket 上行。
- **`permessage-deflate`（RFC 7692）**：未來若新增串流壓縮擴充，須留意壓縮炸彈（zip bomb）膨脹比，並在解壓串流寫入 `256 KiB` pipe 時維持相同固定緩衝背壓，不可整包解壓。
- **WebSocket over HTTP/2（RFC 8441）與 `WebSocketStream` API**：建立於本份的串流 data pipe 管線之上將更容易直接橋接 WHATWG Streams 背壓。
- **DevTools `Network.webSocketFrameReceived` 等 CDP 事件**：可在 `renderer` 端（僅在 DevTools 開啟時）擷取摘要上報，避免 Browser 端重新留存 payload。

# RFC 0220 細節：現況盤點、串流編解碼、管線協定與三家對照

這份放支撐 [`README.md`](README.md) 的程式碼盤點、套件內部限制分析、RFC 6455 串流狀態機設計、帶內記錄格式、`256 MiB` 配額推導、未選方案比較與三家瀏覽器原始碼對照。

## 1. 現有程式碼盤點（2026-12-16，`main` `a2e25ba3`）

### 1.1 涉及模組與關鍵檔案

| 模組 | 檔案 | 目前職責與問題 |
| --- | --- | --- |
| `protocol` | `crates/protocol/src/websocket.rs` | 定義 `WebSocketHostRequest`、`WebSocketClientEvent` 與常數：`MAX_WEBSOCKETS_PER_RENDERER = 255`、`WEBSOCKET_CHUNK_BYTES = 256 KiB`、`MAX_WEBSOCKET_MESSAGE_BYTES = 64 MiB`、`WEBSOCKET_FLOW_WINDOW_BYTES = 2 MiB`、`MAX_WEBSOCKET_CLOSE_REASON_BYTES = 123`、`MAX_WEBSOCKET_PROTOCOLS_BYTES = 64 KiB`。尚餘 8 處 `#[wire_len(legacy_unbounded)]`。 |
| `net` | `crates/net/src/websocket.rs` | 原本透過 `tokio-tungstenite 0.30.0` 建立連線並於讀取迴圈呼叫 `ws_read.next().await` 取得整則 `Message::Text`/`Binary`，再切為 256 KiB 透過 `WebSocketEvent::MessageChunk` 送往 Browser。含 `host_handshake_lock`、`CookieJar` 讀寫（含非 `101` `Set-Cookie`）、`Sec-Fetch-*`、bad port 與 Mixed Content 檢查。 |
| `browser` | `crates/browser/src/websocket.rs` | IO thread 管理每 renderer 最多 255 條連線、`RetiredSet`（A4 退役屏障）、上行 2 MiB 視窗驗證與零配置跨 chunk UTF-8 檢查，並將 `net` 吐出的 `MessageChunk` 轉發為 `WebSocketClientEvent::MessageChunk` 寫進 `control_channel`。 |
| `renderer` | `crates/renderer/src/websocket.rs` | `WebSocketManager` 維護上行 FIFO（含遠端 `Blob` 串流上傳）與下行 chunk 重組、2 MiB 配額守恆（`remaining_net_quota + held_for_queued_tasks + inbound.held_quota == 2 MiB`）並回送 `AddReceiveQuota`。 |
| `dom_api` / `dom` | `crates/dom_api/src/websocket.rs`、`crates/dom/src/websocket.rs` | `WebSocket` DOM 介面、同步累加 `bufferedAmount`、`ElementTaskKind::WebSocket`（`WEBSOCKET = 24`）、依 `binaryType` 於派送當下物化 `ArrayBuffer`／`Blob`、`error` 先於 `close` 狀態機。 |
| `ipc` / `protocol` | `crates/ipc/src/data_pipe.rs`、`crates/protocol/src/control_channel.rs`、`crates/ipc/src/core/channel.rs` | `MAX_QUEUED_BYTES = 256 MiB`（控制通道未讀上限）、`REGION_LIMIT = 64 MiB`、`RING_LIMIT = 256 MiB`（Browser→Renderer data pipe 共用記憶體池）、`RING_SPARE = 8 MiB`（空閒 ring 快取上限）。 |
| `scripts` | `scripts/sanity.py` | 既有 WebSocket 舊債白名單：`PROTOCOL_LEGACY_UNBOUNDED["crates/protocol/src/websocket.rs"] = 8`、`LET_UNDERSCORE_EXPECT_ALLOWED["crates/renderer/src/websocket.rs"] = 10`、`BROWSER_UNBOUNDED_CHANNELS_ALLOWED` 含 `crates/net/src/websocket.rs: 1`。 |
| `tests/boundary` | `tests/boundary/websocket-messages-stalled.toml`、`websocket-messages-unread.toml`、`scripts/boundary/server.py` | 兩個既有壓力情境目前預期 `result = ["browser-memory"]`。`server.py` 以單張 60 MiB RFC 6455 binary frame（`0x82 0x7F <8-byte len>`）發送測試資料。 |

### 1.2 為什麼 `tokio-tungstenite 0.30.0`／`tungstenite 0.30.0` 無法用於串流收訊

直接檢查本機 Cargo cache 的 `tungstenite 0.30.0` 原始碼，發現三項根本限制：

1. **高階 `WebSocketStream` 只吐完整訊息**：`WebSocketStream` 永遠透過 `WebSocketContext::read()` 把所有續片接進 `IncompleteMessage`，直到收到 `fin = true` 才回傳 `Message::Text`／`Message::Binary`，絕不吐出中間片段。
2. **低階 `FrameCodec::read_frame()` 仍預留並緩衝整張 frame**：
   - `tungstenite-0.30.0/src/protocol/frame/mod.rs` 第 191 行在讀出 frame 標頭長度 `len` 後，直接呼叫 `self.in_buffer.reserve(len)` 並要求讀滿整個 `len`（最高 `max_frame_size = 64 MiB`）才回傳一張 `Frame`。
   - 偏偏真實網路與 `scripts/boundary/server.py`（第 341–348 行）都會送出單張 60 MiB 的大 frame（`?mib=60&stall` 送出 60 MiB 減 1 byte 後停住）：就算改用底層 `FrameSocket`，4 條連線仍會在 Browser 佔用 240 MiB，255 條仍是 15+ GiB。
3. **`WebSocketStream::into_inner()` 會丟棄已預讀的 `tail` 位元組**：
   - 握手完成後，`tokio-tungstenite` 內部的緩衝區可能已從同一個 TCP 封包預讀了 `101` 回應之後的第一張 WebSocket frame 開頭；若握手用 `tokio-tungstenite` 再取回底層 stream 換自己的解碼器，這段 `tail` 會靜默遺失導致協定錯位。
   - 因此握手本身也必須直接在 `MaybeTlsStream` 上讀寫 HTTP/1.1 `101`（仍可複用 `tungstenite` 既有的 `generate_key()`／`derive_accept_key()`），把 `\r\n\r\n` 之後剩餘的 `tail` 完整交給串流解碼器。

### 1.3 RFC 0203 實測數據摘要

摘自 [RFC 0203 `details.md`](../0203-process-boundary-roadmap/details.md)（Linux，20 條連線各送 60 MiB 訊息，單位 MiB）：

| 情境 | machopo Browser | machopo renderer | Chromium Browser／Net | Chromium renderer |
| --- | --- | --- | --- | --- |
| 訊息少最後 1 byte，伺服器停住（`ws-stalled`） | `143 → 1,398`（`+1,255`） | `86`，不動 | `269／113`，不動 | `680 → 2,191`（`+1,511`） |
| 訊息完整，頁面主執行緒卡住不讀（`ws-unread`） | `138 → 1,399`（`+1,261`） | `82 → 137` | `268／113`，不動 | 不動（伺服器送 44 MiB 即被擋住） |

## 2. 純 safe Rust 串流 RFC 6455 codec 與最小 HTTP/1.1 `101` 握手設計

### 2.1 握手層（保留全部既有安全與相容語意）

- 建立 TCP / TLS（`tokio-rustls` + `rustls-platform-verifier` + ALPN 強制 `http/1.1`）與既有程式相同，全程套用既有 `host_handshake_lock`（per-`(host, port)` 可中斷序列化）。
- 手動組裝 HTTP/1.1 Upgrade 請求標頭（`Host`、`Upgrade: websocket`、`Connection: Upgrade`、`Sec-WebSocket-Key`、`Sec-WebSocket-Version: 13`、`Origin`、`Sec-Fetch-*`、`Cookie`、選填 `Sec-WebSocket-Protocol`），不帶 `Sec-WebSocket-Extensions`（不啟用 `permessage-deflate`）。
- 逐塊讀入回應至 64 KiB 固定上限，以純 safe Rust 解析器找出 `\r\n\r\n` 邊界並將標頭填入既有 `http::HeaderMap`：
  - 標頭超過 64 KiB 或連線提前 EOF → 握手失敗。
  - 無論狀態碼是否為 `101`，皆沿用既有邏輯將回應中的 `Set-Cookie` 寫回 `CookieJar`（符合 WPT `websockets/cookies/` 要求）。
  - 狀態碼非 `101`（含 `3xx`）一律失敗不重導。
  - 沿用既有 `validate_handshake_response` 驗證 `Upgrade: websocket`、`Connection: Upgrade`、`Sec-WebSocket-Accept`（`derive_accept_key`）、協商之 `Sec-WebSocket-Protocol`（必須屬於客戶端請求列表且不得重複）與禁止未請求的 `Sec-WebSocket-Extensions`。
- 標頭結束位置之後的所有位元組 `buf[header_len..filled]` 直接作為串流 frame 讀取器的初始緩衝（`head..tail`），零遺失。

### 2.2 串流 frame 讀取器狀態機

每條連線只配置一塊固定 `64 KiB`（`65,536` bytes）的讀緩衝區，狀態機如下：

```text
enum ReadState {
    Header,
    DataPayload {
        remaining: u64,
        frame_fin: bool,
        kind: WebSocketMessageKind,
    },
    ControlPayload {
        opcode: u8,
        expected: usize,
        buf: [u8; 125],
        filled: usize,
    },
}
```

- **標頭解析規則（RFC 6455 §5.2）**：
  - 至少讀滿 2 bytes：`fin = b0 & 0x80 != 0`、`rsv = b0 & 0x70`、`opcode = b0 & 0x0F`、`masked = b1 & 0x80 != 0`、`len7 = b1 & 0x7F`。
  - 若 `rsv != 0` 或 `masked`（伺服器對客戶端不可設 mask）→ 送 `Close(1002)` 並失敗。
  - 擴充長度：
    - `len7 == 126`：再讀 2 bytes `u16::from_be_bytes`（無須拒絕 `< 126`？RFC 6455 §5.2 規定「the minimal number of bytes MUST be used to encode the length」，故 `< 126` 判 `1002`）。
    - `len7 == 127`：再讀 8 bytes `u64::from_be_bytes`，若最高位元為 1（`>= 1 << 63`）或 `< 65_536` 判 `1002`。
  - 控制 frame（`opcode >= 0x8`）：
    - 僅允許 `0x8`（Close）、`0x9`（Ping）、`0xA`（Pong），其餘判 `1002`。
    - 必須 `fin == true` 且 `payload_len <= 125`，否則判 `1002`。
    - 可合法穿插於分片資料訊息之間，不影響 `in_fragmented_message: Option<WebSocketMessageKind>`。
  - 資料 frame（`opcode <= 0x7`）：
    - 僅允許 `0x0`（Continuation）、`0x1`（Text）、`0x2`（Binary），其餘判 `1002`。
    - 若 `opcode == 0x0` 但目前沒有進行中的分片訊息 → `1002`。
    - 若 `opcode == 0x1 | 0x2` 但目前已有進行中的分片訊息 → `1002`。
    - 起始資料 frame 若 `fin == false`，記錄 `in_fragmented_message = Some(kind)`；續片或單張 frame 若 `fin == true`，清除 `in_fragmented_message`。
    - **0-byte 資料 frame 處理**：
      - 單張空訊息（`opcode = Text|Binary, fin = true, len = 0`）或空結尾續片（`opcode = Continuation, fin = true, len = 0`）：須立即向 `Producer` 寫入 4-byte 標頭（`fin = 1, chunk_len = 0`），若是 `Text` 還必須檢查 `utf8_tail` 為空（否則 `1007`）。
      - 空的中間分片（`fin = false, len = 0`）：不需寫入 `Producer`，但若伺服器惡意連續送空續片無止盡迴圈，可設連續無進展空續片計數上限或寫入 4-byte 空中間段讓 pipe 背壓自然節流（建議寫入 `fin = 0, chunk_len = 0` 的 4-byte 標頭以統一由 pipe 背壓防無限空轉！）。
- **增量 UTF-8 驗證（RFC 6455 §8.1）**：
  - 每個連線持有 `utf8_tail: [u8; 3]` 與 `utf8_tail_len: u8`。
  - 收到 `Text` 訊息的每段切片 `chunk` 時：
    - 若 `utf8_tail_len > 0`，先將 `chunk` 前 `min(4 - utf8_tail_len, chunk.len())` bytes 拼到暫存 4-byte 陣列，用 `std::str::from_utf8` 驗證首個跨邊界字元（完整就清 `utf8_tail_len` 並推進游標；仍屬合法不完整前綴就更新 `utf8_tail` 等下一段；非法立即回 `Err(InvalidUtf8)` → `Close(1007)`）。
    - 對 `chunk` 剩餘部分呼叫 `std::str::from_utf8(rest)`：
      - `Ok(_)`：整段合法。
      - `Err(e)` 且 `e.error_len().is_none()`：尾端有 1–3 bytes 合法不完整前綴，存入 `utf8_tail`。
      - `Err(e)` 且 `e.error_len().is_some()`：明確非法位元組 → 立即送 `Close(1007)` 並失敗中止。
  - 當該則 `Text` 訊息結束（`fin == true && remaining == 0`）時，若 `utf8_tail_len != 0` → 立即送 `Close(1007)` 並失敗中止。
- **`Ping`／`Pong`／`Close` 處理**：
  - `Ping`：覆寫單一槽位 `pending_pong: Option<Vec<u8>>`（最多 125 bytes）並喚醒寫端送出 `Pong`（RFC 6455 §5.5.2 允許只回覆最新的 `Ping`，避免惡意 `Ping` 洪峰累積無限寫入佇列）。
  - `Close`：
    - 長度 `1` 判 `1002`；長度 `0` 視同無狀態碼（對前端報告 `1005`，回送空 `Close`）；長度 `>= 2` 解析大端 `u16` 狀態碼並驗證不得為保留碼（`< 1000`、`1004`、`1005`、`1006`、`1015`、`1016..=2999`、`>= 5000` 一律判 `1002`），剩餘 `reason` 必為合法完整 UTF-8（否則 `1007`）。
    - 若我方尚未送出 `Close`，依序送出 `Closing` 控制事件、向對端回送對應 `Close` frame、flush 並 drop 下行 `Producer`，最後發送 `Closed { was_clean: true, ... }`。

### 2.3 上行 frame 寫入器

- 複用既有上行 `SendChunk`（≤ 256 KiB）與 `SendAck` 2 MiB 視窗，逐片組裝 RFC 6455 masked client frame（以 `rustls::crypto::aws_lc_rs` CSPRNG 產生 4-byte masking key，於局部固定 64 KiB 緩衝區 XOR 遮罩後 `write_all` 送出）。
- `Close` 請求等待先前已排隊的上行資料 frame 寫畢後再送出 `Close` frame；`Abort` 立即中斷連線與讀寫任務。

## 3. `ipc::data_pipe` 帶內記錄格式與會合時序

### 3.1 帶內 4-byte 標頭編碼

```text
+---+----+------------------------------+-----------------------+
| F | K  |        chunk_len (30b)       | payload (chunk_len B) |
+---+----+------------------------------+-----------------------+
  31  30  29                          0

u32 (little-endian):
  bit 31: fin (1 = final slice of message, 0 = more slices follow)
  bit 30: kind (0 = Text, 1 = Binary)
  bits 0..30: chunk_len (0..=65_536; net slices at 64 KiB boundary)
```

不變式：
- `net` 端每次呼叫 `Producer::write_all` 均以單一完整記錄（4-byte 標頭＋`chunk_len` payload）寫入；`chunk_len <= 65_536`，小於 pipe 容量 `131,072` bytes，故絕不會因單一記錄大於管線容量而死鎖。
- `renderer` 端以小狀態機解析位元組流：`ReadingHeader { buf: [u8; 4], filled: usize }` ↔ `ReadingPayload { remaining: usize, fin: bool, kind: WebSocketMessageKind }`，能處理任意切分的 `Consumer::read_into` 回傳長度。
- `renderer` 端組裝單則訊息時檢查：
  - 若 `chunk_len > MAX_NET_WEBSOCKET_SLICE_BYTES`（`64 KiB`）→ 協定錯誤中止連線。
  - 若未完成訊息中途收到不同 `kind` → 協定錯誤中止連線。
  - 若 `assembled_len.checked_add(chunk_len)` 超過 `1 GiB`（`MAX_INBOUND_WEBSOCKET_MESSAGE_BYTES`）→ 立即丟棄 `Consumer`、送 `Abort`、對該連線派發 `error` + `close(1006)`。

### 3.2 `Consumer` EOF（`Read::Done`）與 `Closing`／`Closed` 會合矩陣

| 發生順序 | 處理方式 |
| --- | --- |
| 1. `Read::Done` 先到 → 2. `Closing`／`Closed` 後到 | 記錄 `pipe_eof = true`；保留連線直到 `Closed` 抵達，再照常派發 `Closing`（若有）與 `close`。 |
| 1. `Closing` 先到 → 2. `Read::Done` → 3. `Closed` | 暫存 `pending_closing`（確保最後幾則已寫入 pipe 的 `message` 事件先於 `CLOSING` 狀態轉換派發），讀到 `Read::Done` 時立即釋放 `pending_closing`。 |
| 1. `Closed { failed: false }` 先到 → 2. 尚有未讀資料 → 3. `Read::Done` | 暫存 `pending_closed`，繼續排空 `Consumer` 並派發剩餘完整訊息；讀到 `Read::Done` 時確認無半截記錄後，依序派發 `pending_closing`（若有）與 `pending_closed`，並於排程完成後推進 `retire_epoch`。 |
| `Closed { failed: true }` 抵達（任何時點） | 立即丟棄 `Consumer`、`pending_closing` 與組裝中的半截訊息，直接派發 `error` + `close` 並推進 `retire_epoch`。 |
| 前端主動 `Abort`（換頁／worker 終止／1 GiB 超限） | 立即丟棄 `Consumer` 釋放 ring，送 `WebSocketHostRequest::Abort`，清理本地狀態。 |
| `Read::Done` 抵達但正處於半截標頭或半截 payload | 視為傳輸截斷異常；若後續 `Closed` 未標記 `failed`，升級為異常關閉（`error` + `close(1006)`）。 |

### 3.3 `RING_LIMIT = 256 MiB` 滿額處理

跨行程傳送 `WebSocketClientEvent::Opened { data_pipe, .. }` 時，若該 renderer 已開滿 `256 MiB` 的 data pipe ring（例如同時有大量子資源與 WebSocket 開啟），`ipc::endpoint` 會拒絕建新 ring 並使發送回傳 `SendError::Refused`。Browser 端接住 `SendError::Refused` 後：
1. 立即 drop 該連線的 `net` handle（中止剛建好的 TCP 連線）。
2. 送出不含 pipe 的 `WebSocketClientEvent::Closed { socket_id, failed: true, was_clean: false, code: 1006, reason: "", retire_epoch }`，確保前端 `WebSocket` 依規範收到 `error` + `close(1006)` 並遵守 A1「每個請求都會結束」的性質。

## 4. `B3/B4/B5/B6` 控制通道 `256 MiB` 配額推導

先釐清兩個容易混淆的 `256 MiB` 常數：
1. **`ipc::core::channel::MAX_QUEUED_BYTES = 256 MiB`**（`crates/ipc/src/core/channel.rs:19`）：控制通道未讀佇列的**邏輯斷線天花板**，閒置時佔用 **0 bytes**（僅留最多 `64 KiB` scratch buffer）；只有當對端卡住不讀導致 OS pipe 滿載時，才會往 `VecDeque` 緩衝，超過 `256 MiB` 即以 `Gone::QueueFull` 斷線。
2. **`RING_LIMIT = 256 MiB`／`RING_SPARE = 8 MiB`**（`crates/protocol/src/control_channel.rs:57-62`）：Browser→Renderer `data_pipe` 共享記憶體 ring 的**按需配置上限**，閒置時最多留 `8 MiB` 快取（沒開 pipe 時為 **0 bytes**）。

B3／B4／B5／B6 配額表針對的是第一項（控制通道 `256 MiB` 天花板）：
- **B3（WebSocket）≤ `2 MiB`**：payload 全面移出控制通道，只剩控制訊號。以 255 條連線每條至多數則小控制訊息（`Opened`／`SendAck`／`Closing`／`Closed`）估算，實務遠低於 `2 MiB`。
- **B4（`BroadcastChannel`／`postMessage`／`MessagePort`／`storage`）≤ `96 MiB`**：跨 renderer 扇出與訊息傳遞本身需要較大單則空間（如既有 `PortRouter` 單 port 64 MiB），配予最大份額 `96 MiB`。
- **B5（Viz／Canvas）≤ `4 MiB`**：Browser→Renderer 方向僅有 `BeginFrame` 與 resource 回收等小型控制訊號（大量像素在 Renderer→Browser 方向，由 B5 另行限制於該方向 `256 MiB` 佇列的 `≤ 128 MiB`）。
- **B6（IndexedDB `OpResult`／DOM storage）≤ `64 MiB`**：與既有 IDB 單批次上限對齊，在途結果合計壓在 `64 MiB` 內。
- **系統控制與餘裕 ≥ `90 MiB`**：`256 - (2 + 96 + 4 + 64) = 90 MiB`，確保導覽、輸入、DevTools、RPC 回覆與退役屏障永不被資料推播擠到斷線。

## 5. 各設計選項完整比較

### 決定 1：`net` 端 frame 解析層

| 選項 | 說明 | 優點 | 缺點 | 結論 |
| --- | --- | --- | --- | --- |
| **1A（採用）** | 純 safe Rust 串流 RFC 6455 codec（~300–400 行）＋最小 HTTP/1.1 `101` 握手 | 固定 64 KiB 緩衝真正 O(1)、無 `tail` 遺失、零新 crate、零 `unsafe`、符合 RFC 6455 §8.1 失敗即停 UTF-8 | 需自維護 RFC 6455 framing 與測試 | **採用** |
| **1B** | 保留 `tokio-tungstenite` 或改用其底層 `FrameSocket` | 改動最少 | `FrameCodec::read_frame` 照樣 `reserve(frame_len)`（60 MiB 單 frame 仍爆 Browser RSS），`into_inner()` 會掉 `tail` | 不採用 |
| **1C** | 引入外部串流 crate（如 `fastwebsockets`、`yawc`） | 少寫部分 frame parser | 增加 `Cargo.lock` 外部依賴與 `unsafe` SIMD 風險，仍需自己重接 HTTP 握手／cookie／`host_handshake_lock` | 不採用 |

### 決定 2：Browser → Renderer 下行傳輸通道

| 選項 | 說明 | 優點 | 缺點 | 結論 |
| --- | --- | --- | --- | --- |
| **2A（採用）** | `Opened` 帶 `ipc::data_pipe::Consumer`＋帶內 4-byte `[fin, kind, len]` 標頭，刪除 `MessageChunk`／`AddReceiveQuota` | 下行 payload 0 bytes 進控制通道、複用既有 ring 零複製、0-byte 空 frame 天然受背壓、與 B2 零衝突 | 須處理 `Consumer` EOF 與 `Closing`/`Closed` 會合 | **採用** |
| **2B** | 照 Chromium 拆成 data pipe（純 payload）＋控制通道 `OnDataFrame` 標頭 | 緊貼 Chromium mojom 形狀 | 高頻小訊息與空 frame 仍佔控制通道，另需額外空 frame 額度與雙通道同步 | 不採用 |
| **2C** | 留在控制通道 `MessageChunk`，加 per-renderer 總預算 | 不動通道型別 | 佔用 256 MiB 佇列、複製次數較高、需設計跨連線額度公平性與新 TLA+ 模型 | 不採用 |

### 決定 3：pipe 容量與 renderer 組裝上限

- **pipe 容量**：比較 `64 KiB`（每條太小，大訊息系統通知頻率高）、**`128 KiB`（採用；對齊 `fit::class_len` 與 Chromium `131,000` B，255 條僅 31.875 MiB）**、`512 KiB`（255 條會吃掉 127.5 MiB = 一半 `RING_LIMIT`）。
- **renderer 單訊息上限**：比較維持 `64 MiB`（保留網頁可見斷層）、**`1 GiB`（採用；對齊 B1 子資源上限，超限單線 `1006` 不殺 renderer）**、無上限（惡意伺服器可單線撐爆整個 renderer OOM）。

### 決定 4：renderer 排程與背壓

- 比較「每段發獨立 task」與「**單一合併 task ＋每輪 `256 KiB`／`64` 則上限 ＋ `pending_events` 雙水位線（`2 MiB`／`64` 則）＋同執行緒零 IPC `MessageDelivered`（採用）**」：前者會在高頻小訊息下餓死輸入／繪製且讓 `pending_events` 無界膨脹，後者兼顧互動流暢與真實 TCP 背壓。

## 6. 三家瀏覽器原始碼對照

引用並擴充自 [RFC 0203 `details.md`](../0203-process-boundary-roadmap/details.md)：

| 項目 | Chromium | Firefox | WebKit | machopo（RFC 0220） |
| --- | --- | --- | --- | --- |
| **frame 解析位置與方式** | Network Service：`net/websockets/websocket_frame_parser.cc` 串流逐片解析（不緩衝整張 frame） | Parent process：`WebSocketChannelParent.cpp` 完整組裝訊息後再切片 | Network process：`NSURLSessionWebSocketTask`／平台實作拿完整訊息 | Browser `net`：純 safe Rust 串流 RFC 6455 parser（固定 64 KiB 讀緩衝） |
| **跨行程傳輸** | `services/network/websocket.cc`：`mojo::DataPipe`（`131,000` bytes）＋ mojo 控制訊息 `OnDataFrame` | 128 KiB IPC 訊息切片送至 content | 單則大 IPC（Cocoa out-of-line） | `ipc::data_pipe`（`128 KiB` 共用記憶體 ring）＋帶內 4-byte 標頭；控制通道 0 payload 訊息 |
| **背壓機制** | DataPipe 滿時停讀 socket；Blink `WebSocketChannelImpl::OnReadable` 以每輪預算與水位線節流；另有空 frame 額度 | 下行未見流量控制 | 下行未見流量控制 | `Producer::write_all` 滿載停讀 TCP；renderer 合併任務＋`256 KiB`/`64` 則每輪上限＋`pending_events` `2 MiB`/`64` 則雙水位線（含空 frame） |
| **每行程連線上限** | 255（`kMaxWebSocketsPerRenderProcess`） | 200（`network.websocket.max-connections`） | 255（Cocoa 私有設定） | 255（維持 `MAX_WEBSOCKETS_PER_RENDERER`） |
| **單訊息接收上限** | 約 4 GiB（renderer 端組裝，OOM 隔離於 renderer） | 預設 2 GiB（`network.websocket.max-message-size`，於 parent 檢查） | 實質無固定上限 | **1 GiB**（renderer 端組裝，超限單線 `error` + `close(1006)`，不殺 renderer） |
| **效能基準** | `third_party/blink/perf_tests/websocket/`（含 `receive-arraybuffer-1MBx100.html`） | — | — | `scripts/bench/ipc/ipc.py` 新增 `websocket-receive`（1 MiB × 100）與 `websocket-small-messages` |

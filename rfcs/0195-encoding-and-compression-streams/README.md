# RFC 0195：`TextDecoderStream`、`TextEncoderStream`、`CompressionStream` 與 `DecompressionStream`

- 開始日期：2026-12-11
- 狀態：✅ 已完成：2026-12-11（驗收與實測紀錄見 [progress.md](progress.md)）
- 細節：無（設計與選項比較均收錄於本檔）

## 摘要

承接 [RFC 0190](../0190-web-streams/README.md) 的 Web Streams 核心、[RFC 0191](../0191-blob-stream/README.md) 的 `StreamsCache` 弱參考原生資源回收模式與 [RFC 0192](../0192-fetch-streaming/README.md) 的 `fetch()` 串流回應，於 `Window`、`DedicatedWorker` 與 `SharedWorker` 為 JS 補上 WHATWG Encoding Standard 的 `TextDecoderStream`／`TextEncoderStream` 以及 WHATWG Compression Standard 的 `CompressionStream`／`DecompressionStream`（零新增 `unsafe`、零新增 `elise` `GcObject`、零新增 `elise::JsEdge`、零跨行程 IPC 變更、零新增 workspace crate、`dom_wasm` WIT 零擴張）：

- **四種壓縮格式（`0-1B`）**：`CompressionStream` 與 `DecompressionStream` 共用 `CompressionFormat`，支援 `"deflate"`（嚴格 RFC 1950 zlib）、`"deflate-raw"`（RFC 1951）、`"gzip"`（嚴格單段 RFC 1952）與 `"brotli"`（標準 RFC 7932，視窗上限 `lgwin <= 24`）；複用根 `Cargo.toml` 既有的 `flate2` 與 `brotli-decompressor`，並新增純 Rust 的上游 `brotli` 壓縮 crate（優先選用與 `Cargo.lock` 既有 `brotli-decompressor` 主版本相容者）。
- **寄宿於 `dom_js/src/streams/` 與弱參考側表（`0-2A`）**：於 `crates/dom_js/src/streams/common.rs` 的 `InterfaceId`／`Brand` 新增 4 個 lazy interface（沿用 hidden `Array` 介面表與 `MAX_RECORD_FIELDS = 14`，各物件 internal field ≤ 4）；從 `crates/dom_js/src/streams/transform.rs` 抽出 `create_transform_stream_internal()` 實作 `GenericTransformStream` 的 `readable`／`writable` 委派（不碰可被腳本竄改的 global constructor 與 `Promise.prototype.then`）；原生編解碼／壓縮狀態存於 `StreamsCache` 的 64-bit ID 弱參考側表（`v8::Weak::with_finalizer`＋`dead` 佇列），並於 `flush()`、`cancel()` 或錯誤當下立即移出釋放大型壓縮器緩衝區，不持有任何強 `v8::Global`。
- **編解碼共用、壓縮嚴格獨立（`0-3A`）**：`TextDecoderStream` 複用 `dom::new_text_decoder` 與從 `crates/dom_api/src/text_encoding.rs` 抽出的共用 `decode_text_chunk()`；`TextEncoderStream` 直接讀取 V8 的 UTF-16 code units 並保留 `pending_high_surrogate: Option<u16>` 以正確合併跨 chunk 的高低 surrogate pair；`CompressionStream`／`DecompressionStream` 的嚴格串流包裝獨立寫於 `crates/dom_js/src/streams/`（`compression_streams.rs`），不改動採 HTTP 容錯語意的 `crates/net/src/content_encoding.rs`。

## 動機

1. **實戰串流管線缺最後一哩**：完成 [RFC 0190](../0190-web-streams/README.md) 與 [RFC 0192](../0192-fetch-streaming/README.md) 後，腳本雖已能透過 `response.body` 取得網路位元組流，仍無法使用最常見的 `response.body.pipeThrough(new TextDecoderStream())`（逐段解碼文字、NDJSON、SSE）與 `pipeThrough(new DecompressionStream(...))`／`pipeThrough(new CompressionStream(...))`。
2. **既已納管之 `encoding/idlharness.any.js` 仍缺串流介面**：[encoding/idlharness.any.js.ini](../../tests/wpt/metadata/encoding/idlharness.any.js.ini) 仍因缺少 `TextDecoderStream` 與 `TextEncoderStream` 留有失敗項目；上游 WPT 的 `encoding/streams/`（14 支）與 `compression/`（19 支標準測試）亦尚未納管。
3. **純安全 Rust 實作成本低**：核心 `TransformStream`、`encoding_rs`、`flate2` 與 `brotli-decompressor` 均已在 workspace 中就緒，僅需補上 `brotli` encoder crate 即可將四種格式一次補齊。

### 目標

- 於 `Window`、`DedicatedWorker` 與 `SharedWorker` 以不可列舉 lazy property 暴露 `TextDecoderStream`、`TextEncoderStream`、`CompressionStream` 與 `DecompressionStream`（實作 `GenericTransformStream` 的唯讀 `readable`／`writable` getter 與正確 WebIDL brand check、`Symbol.toStringTag`、`length`、`name`）。
- `TextDecoderStream(label = "utf-8", options = {})` 支援 `encoding_rs` 全部非 `replacement` 標籤（未知或 `replacement` 拋 `RangeError`）、`encoding`／`fatal`／`ignoreBOM` 唯讀屬性、跨 chunk 多位元組字元拼接、BOM 移除或保留、空輸出不 `enqueue`，且 `transform()`／`flush()` 錯誤於正確 realm 以 `TypeError` reject。
- `TextEncoderStream()` 暴露 `encoding === "utf-8"`，接受任意可轉 `DOMString` 的輸入（逐 UTF-16 code unit 處理，跨 chunk 保留 `pending_high_surrogate: Option<u16>`，孤立 surrogate 於後續非 low surrogate 或 `flush()` 時輸出 `U+FFFD` UTF-8 位元組 `0xEF 0xBF 0xBD`），空輸出不 `enqueue`。
- `CompressionStream(format)` 與 `DecompressionStream(format)` 支援 `"deflate"`、`"deflate-raw"`、`"gzip"` 與 `"brotli"`（其他值或缺省拋 `TypeError`）；輸入依 WebIDL `BufferSource` 規則驗證並即時處理（相容 detach 情境），輸出皆為全新 `Uint8Array` 且空輸出不 `enqueue`。
- `DecompressionStream` 嚴格遵循 WHATWG Compression Standard：拒絕空輸入、截斷、raw deflate 混入 `"deflate"`、zlib `FDICT` 預設字典、損毀 RFC 1952 header（含保留旗標位元、FHCRC）／CRC32／ISIZE、串流結束後的任何尾端位元組（含第二段串接 gzip member）與超出 RFC 7932 標準視窗（`lgwin > 24`）的輸入，一律以 `TypeError` error 串流。
- 原生 codec 狀態在 `flush()`、`cancel()` 或錯誤路徑立即釋放；未完成即棄置的實例由 `v8::Weak::with_finalizer`＋`dead` 佇列回收，無跨 GC 循環洩漏。
- 於 `tests/wpt/include.txt` 納管 `encoding/streams/` 14 支測試與 `compression/` 19 支標準測試，並收斂 [encoding/idlharness.any.js.ini](../../tests/wpt/metadata/encoding/idlharness.any.js.ini)。

### 明確不在範圍內

- `brotli` large window 擴充（`lgwin >= 25`，對應尚未定案的 `whatwg/compression#84` 及 WPT 的 `compression/decompression-brotli-large-window.tentative.any.js`），避免未受信任網頁誘導過大的解壓滑動視窗配置。
- `zstd` 等尚未列入目前 pinned WPT `compression/resources/formats.js` 的壓縮格式。
- `Transferable Streams`（跨 `postMessage`／`MessagePort` 轉移）、跨網路 `fetch()` `ReadableStream` 上傳與 `ServiceWorker` 環境暴露。
- `dom_wasm` WIT 與 `crates/net/src/content_encoding.rs` 的改動。
- `TransformStream` 微任務順序上游爭議（`whatwg/streams#1296`）。

### 預計解決的 `docs/limitations.md` 限制

- 「Bindings 和 DOM API」→ `TextDecoder`／`TextEncoder`：移除「沒有 `TextDecoderStream` 與 `TextEncoderStream`（尚未接線至 Web Streams）」，改為註明四者均僅於 `Window`、`DedicatedWorker` 與 `SharedWorker` 對 JS 暴露（未擴充 `dom_wasm` WIT）。
- 「Bindings 和 DOM API」→ Web Streams：從尚未實作項目移除 `CompressionStream`／`DecompressionStream` 與 Encoding 串流消費者接線（僅保留 Transferable Streams、`type: "owning"` 與跨網路 Fetch 串流上傳），並補記 `DecompressionStream("brotli")` 不支援實驗性 large window（`lgwin > 24`）。

## 設計概要

完成後，網頁與 worker 腳本可直接以標準 `pipeThrough()` 串接編解碼與壓縮／解壓轉換流：

```js
// 1. 串流解碼 HTTP 回應文字（跨 chunk 多位元組字元與 BOM 自動處理）
const res = await fetch("/events.ndjson");
const textStream = res.body.pipeThrough(new TextDecoderStream("utf-8", { fatal: true }));

// 2. 串流 UTF-8 編碼（跨 chunk 高低 UTF-16 surrogate pair 自動合併）
const encoder = new TextEncoderStream();
const writer = encoder.writable.getWriter();
writer.write("\uD83D");
writer.write("\uDE00"); // 產出單一 U+1F600 的 4-byte UTF-8 Uint8Array
writer.close();

// 3. 串流壓縮與解壓（支援 "deflate" / "deflate-raw" / "gzip" / "brotli"）
const compressed = inputByteStream.pipeThrough(new CompressionStream("gzip"));
const restored = compressed.pipeThrough(new DecompressionStream("gzip"));
```

## 詳細設計

### 1. 介面註冊與內部欄位配置（`crates/dom_js/src/streams/common.rs`）

- 在 `InterfaceId`（`COUNT`: `13` → `17`）與 `Brand`（`15..=18`）增列：
  - `TextDecoderStream`（constructor `length = 0`，internal fields：`[TRANSFORM, ENCODING_STR, FATAL_BOOL, IGNORE_BOM_BOOL]`，共 4 槽）
  - `TextEncoderStream`（constructor `length = 0`，internal fields：`[TRANSFORM]`，共 1 槽）
  - `CompressionStream`（constructor `length = 1`，internal fields：`[TRANSFORM]`，共 1 槽）
  - `DecompressionStream`（constructor `length = 1`，internal fields：`[TRANSFORM]`，共 1 槽）
- 全部低於 `MAX_RECORD_FIELDS = 14`，且 per-realm constructor／prototype 直接存進既有的 `REALM_INTERFACES` hidden `Array`（元素數 `17 * 2 = 34`）。
- 四個介面各自在 prototype 掛上唯讀 accessor `readable` 與 `writable`（檢查自身 `Brand` 後直接回傳 internal field `TRANSFORM` 的內部 `readable`／`writable`，符合 `GenericTransformStream` mixin，不讀取可被覆寫的 `TransformStream.prototype.readable`／`writable`）；`TextDecoderStream.prototype` 另掛 `encoding`、`fatal`、`ignoreBOM`，`TextEncoderStream.prototype` 另掛 `encoding`（固定回傳 `"utf-8"`）。
- `new <Interface>(...)` 的物件原型與內部 `TransformStream`／`ReadableStream`／`WritableStream`／輸出 `Uint8Array`／錯誤物件均依規範使用 **constructor 的 relevant realm**（`relevant_context(scope, ...)`），確保 `encoding/streams/realms.window.js` 與 `invalid-realm.window.js` 行為正確（若建構於已 detached 或無有效 context 的 realm 時安全處理不 panic）。

### 2. `TransformStream` 內部建構器（`crates/dom_js/src/streams/transform.rs`）

- 抽出 `pub(super) fn create_transform_stream_internal(scope, transform_fn, flush_fn, cancel_fn) -> Option<v8::Local<v8::Object>>`：
  - 以預設 `writableStrategy`（`highWaterMark = 1`，`size = 1`）與 `readableStrategy`（`highWaterMark = 0`，`size = 1`）直接呼叫既有內部初始化流程，符合 WHATWG Streams `SetUpTransformStreamDefaultController`（Encoding §6.4／§6.5 與 Compression §4／§5 均採此預設背壓：下游未 `read()` 時 `writer.desiredSize` 於佇列滿 1 後降為 `0`，對齊 `encoding/streams/backpressure.any.js`）。
  - `transform_fn`、`flush_fn`（與釋放資源用的 `cancel_fn`）透過 `make_closure(scope, token_rec, callback)` 綁定，內部以 `v8::ContextScope` 切回串流建立時的 realm 再建立 `Uint8Array`／字串／`TypeError`，並直接透過內部 `default_controller_enqueue`（不碰可被覆寫的 `TransformStreamDefaultController.prototype.enqueue`）送出非空結果，回傳已 resolve（或帶 realm `TypeError` 之 rejected）原生 `%Promise%`。

### 3. 弱參考原生 Codec 側表（`StreamsCache`）

- 比照 `crates/dom_js/src/streams/source.rs` 的 `HostByteSources`（與 `fetch_body.rs` 的 `BodyCollectors`），於 `StreamsCache` 新增 `transform_codecs: TransformCodecs`：
  - `next_id: u64`（`checked_add(1)` 防溢位，溢位時安全失敗回傳 `None`）。
  - `entries: FxHashMap<u64, NativeCodec>`，其中 `NativeCodec` 為 `enum`：
    - `TextDecoder { decoder: encoding_rs::Decoder, encoding: &'static encoding_rs::Encoding, fatal: bool }`
    - `TextEncoder { pending_high_surrogate: Option<u16> }`
    - `Compress(Box<Compressor>)`
    - `Decompress(Box<Decompressor>)`
    （將大型 `flate2`／`brotli` 狀態以 `Box` 裝箱，避免拉大 `TextEncoder`／`TextDecoder` 變體尺寸。）
  - `token_rec`（2 個 `i32` Smi internal field 編碼 64-bit `codec_id`）掛上 `v8::Weak::with_finalizer`，finalizer 僅將 `codec_id` 推入 `Rc<RefCell<Vec<u64>>>` `dead` 佇列，於下一次建立或釋放 codec 時 `drain_dead()`（不於 GC callback 中重入 V8 或 `IsolateState`）。
  - 一旦 `flush()` 完成、`transform()` 失敗、或 `cancel()` 觸發，立即自 `entries` `remove(&codec_id)` 釋放底層堆疊與滑動視窗緩衝區（特別避免 brotli encoder state 殘留至下次 GC）。

### 4. Encoding Streams（`encoding_streams.rs`，第 1 階段）

- **共用解碼 helper（`crates/dom_api/src/text_encoding.rs`）**：抽出並重匯出 `DecodeChunkError { Malformed, Allocation }` 與 `pub fn decode_text_chunk(decoder: &mut encoding_rs::Decoder, fatal: bool, bytes: &[u8], last: bool) -> Result<String, DecodeChunkError>`，供既有 `TextDecoder.prototype.decode()` 與 `TextDecoderStream` 共用；緩衝擴充改以 `try_reserve` 防禦配置失敗。
- **`TextDecoderStream`**：
  - 建構子依 WebIDL 將 `label` 預設為 `"utf-8"` 並轉 `DOMString`，以 `Encoding::for_label_no_replacement(label.as_bytes())` 查表，失敗拋 `RangeError`；`options` 讀取 `fatal`（預設 `false`）與 `ignoreBOM`（預設 `false`），以 `dom::new_text_decoder(encoding, ignore_bom)` 初始化。
  - `transform(chunk)`：依 WHATWG Encoding §6.4 轉換 `AllowSharedBufferSource`（複用 `bindings` 分類／複製 helper，支援 `ArrayBuffer`、`SharedArrayBuffer` 及其 view；detached buffer 視為 0-byte；非合法物件一律以串流 realm 的 `TypeError` reject）。先拷貝位元組後呼叫 `decode_text_chunk(..., last = false)`；僅當輸出字串非空（`!out.is_empty()`）才轉為 V8 `String` 並 enqueue。
  - `flush()`：以 `remove(&codec_id)` 取出狀態並呼叫 `decode_text_chunk(..., &[], last = true)`，非空則 enqueue；若 `fatal` 模式遇到殘留不完整位元組序列則以串流 realm 的 `TypeError` reject。
- **`TextEncoderStream`**：
  - 建構子無參數，`encoding` 固定回傳 `"utf-8"`，初始 `pending_high_surrogate = None`。
  - `transform(chunk)`：以 `chunk.to_string(scope)`（保留原本 JS 轉換拋出的例外，例如 `Symbol` 或丟錯的 `toString()`）取得 V8 `String`，讀出 UTF-16 code units（`Vec<u16>` 搭配 `try_reserve`），依 WHATWG Encoding §6.5 `encode and enqueue a chunk` 單趟掃描：
    - 若存在 `pending_high_surrogate = Some(hi)`：當前首碼元 `lo` 落於 `0xDC00..=0xDFFF` 時合成 scalar value `0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00)` 並寫入 4-byte UTF-8；否則先寫入 `U+FFFD`（`[0xEF, 0xBF, 0xBD]`）再正常處理當前碼元。
    - 若當前碼元為 high surrogate（`0xD800..=0xDBFF`）：若位於 chunk 結尾則存入 `pending_high_surrogate = Some(u)` 等待下一個 chunk；否則檢視下一碼元決定合成或寫入 `U+FFFD`。
    - 若當前碼元為孤立 low surrogate（`0xDC00..=0xDFFF`）：寫入 `U+FFFD`。
    - 其餘 BMP 碼元直接以 `char::encode_utf8` 寫入（純 ASCII 區段直接單 byte 推入）。
    - 僅當輸出位元組非空時，在串流 realm 建立全新 `Uint8Array`（`try_reserve` 失敗以 `RangeError`/`TypeError` 安全 reject）並 enqueue。
  - `flush()`：移出狀態；若 `pending_high_surrogate.is_some()` 則 enqueue 單一 3-byte `Uint8Array([0xEF, 0xBF, 0xBD])`。

### 5. Compression Streams（`compression_streams.rs`，第 2 階段）

- **依賴接線**：
  - 於根 `Cargo.toml` 的 `[workspace.dependencies]` 新增純 Rust 上游 `brotli = { version = "9", default-features = false, features = ["std"] }`（對齊 `brotli-decompressor` 主版本 `6`，`Cargo.lock` 就地由 `6.0.1` 更新為 `6.4.2`，無重複版本）。
  - 於 `crates/dom_js/Cargo.toml` 加入 `flate2.workspace = true` 與 `brotli.workspace = true`（直接透過 `brotli` 重匯出的 `BrotliDecompressStream`、`BrotliResult`、`BrotliState`、`CompressorWriter`、`HeapAlloc`，無須重複宣告 `brotli-decompressor` 直接依賴）。
- **建構子與格式列舉**：
  - 必填 1 個參數 `format`（缺省拋 `TypeError`；透過 `to_string` 轉字串並保留其例外）；僅接受 `"deflate"`、`"deflate-raw"`、`"gzip"`、`"brotli"`，其餘拋 `TypeError`。
- **輸入處理與分塊輸出**：
  - `transform(chunk)`：嚴格依 WebIDL `BufferSource` 驗證（拒絕非 buffer／view 及 `SharedArrayBuffer` 與其 view；相容 `compression-with-detach.any.js`／`decompression-with-detach.any.js`，在轉換當下立即取得快照位元組，detached 視為空或依 WPT 規範行為對齊）。
  - 所有壓縮／解壓輸出均以固定步進（例如 16 KiB／32 KiB 起始、循環推進至消費完輸入或 `Status::StreamEnd`）寫入暫存 `Vec<u8>`（全程 `try_reserve`，整數偏移使用 `checked_add`／`saturating_sub`），避免單次配置過大且完整支援 `compression-large-flush-output.any.js`；非空輸出才建立串流 realm 的全新 `Uint8Array` 並 enqueue。
- **壓縮端（`Compressor`）**：
  - `"deflate"`：`flate2::Compress::new(Compression::default(), true)`，`transform` 使用 `FlushCompress::Sync` 或 `FlushCompress::None`（依 `compression-stream.any.js`／`compression-multiple-chunks.any.js` 與 Chromium 一致使用 `FlushCompress::None`，`flush()` 迴圈呼叫 `FlushCompress::Finish` 至 `Status::StreamEnd`）。
  - `"deflate-raw"`：`flate2::Compress::new(Compression::default(), false)`，同上。
  - `"gzip"`：首次輸出或建構時寫出標準 10-byte RFC 1952 header（`[0x1F, 0x8B, 0x08, 0, 0, 0, 0, 0, 0, 0xFF]`），搭配 `flate2::Compress::new(Compression::default(), false)` 與 `flate2::Crc` 更新 CRC32 及 mod-`2^32` 長度；`flush()` 完成 deflate 後附加 8-byte little-endian `crc32` 與 `isize`。
  - `"brotli"`：使用 `brotli::CompressorWriter<TryReserveVec>`（`BROTLI_BUFFER_SIZE = 16 KiB`、`BROTLI_QUALITY = 5`、`BROTLI_LGWIN = 22`，避免純 Rust `quality = 11` 造成大輸入逾時並以 `try_reserve` 回報配置失敗），`flush()` 呼叫 `writer.finish()` 完成輸出。
- **解壓端（`Decompressor`，嚴格拒絕）**：
  - 所有格式在完成後若於同一個 chunk 或後續 chunk 收到任何非空尾端位元組（即使只有 1 byte 零值或第二段合法串流），皆依 WHATWG Compression §5.2 先 `enqueue` 已驗證的解壓前綴，再立即移除 codec 並以 `TypeError` reject；若 `flush()` 時尚未完成（含從未寫入任何資料或僅寫入空 chunk），同樣以 `TypeError` reject。
  - `"deflate"`：`flate2::Decompress::new(true)`，於 zlib 第 2 byte 遇到 `FDICT` 時即回傳 `DecompressError`（mutation test 實測即使拆為 1-byte chunk 且未呼叫 `close()` 亦立即拒收，因此不保留重複的前置 bit 旗標檢查）；觸及 `Status::StreamEnd` 後 `flate2::Decompress` 維持鎖定狀態且不再消費位元組，故同 chunk 與後續 chunk 的殘餘輸入均由 `outcome.consumed < input.len()` 統一轉為 `TypeError`。
  - `"deflate-raw"`：`flate2::Decompress::new(false)`，同上嚴格檢查 `StreamEnd` 後無殘餘輸入。
  - `"gzip"`：常數記憶體增量狀態機依 RFC 1952 明確線序編號（因 `FHCRC = 0x02` 數值小於 `FEXTRA`/`FNAME`/`FCOMMENT`，不直接比較 flag bit 值）解析 header（`ID1 = 0x1F`、`ID2 = 0x8B`、`CM = 8`、`FLG & 0xE0 == 0` 拒絕保留位元、`MTIME`/`XFL`/`OS`、選配 `FEXTRA`、`FNAME`、`FCOMMENT`、選配 `FHCRC` 嚴格比對 header CRC16 低 16 bits），再交 `flate2::Decompress::new(false)` 同時累計 `flate2::Crc`；`StreamEnd` 後收集恰 8 bytes trailer 比對 `crc32` 與 `isize`，多出任何 1 byte 立即 reject `TypeError`。
  - `"brotli"`：使用 `brotli::BrotliDecompressStream`；因 `BrotliState::new` 預設開啟 `large_window = true`，建構時明確設 `state.large_window = false` 以限制為標準 RFC 7932 視窗（`lgwin <= 24`）。`BrotliResult::ResultSuccess` 後維持鎖定狀態，同 chunk 與後續 chunk 的剩餘輸入均由 `available_in > 0` 統一轉為 `TypeError`；`ResultFailure` 或 `flush()` 時仍未完成一律 reject `TypeError`。

### 測試

- **`dom_js` 整合測試（`crates/dom_js/tests/it/streams.rs`）**：
  - `TextDecoderStream`／`TextEncoderStream`：WebIDL 描述子、brand check、非法與 `"replacement"` label `RangeError`、BOM 處理（`utf-8`／`utf-16le`／`utf-16be` 與 `ignoreBOM`）、`fatal` 錯誤與跨 chunk 不完整序列、跨 chunk 高低 UTF-16 surrogate pair 合併與孤立 surrogate 補 `U+FFFD`、空輸出不 `enqueue`、prototype 竄改免疫（覆寫 `globalThis.TransformStream`／`Promise.prototype.then`）、cross-realm 物件／錯誤所屬、以及棄置實例經 `full_gc()` 回收側表。
  - `CompressionStream`／`DecompressionStream`：4 種格式（`deflate`、`deflate-raw`、`gzip`、`brotli`）的建構子驗證、round-trip（單塊、逐 1-byte 切分、空 chunk、大輸出 flush）、嚴格錯誤拒絶（空輸入、截斷、raw deflate 餵給 `"deflate"`、zlib `FDICT`、gzip 保留 flag／FHCRC／CRC32／ISIZE 錯誤、串接第二段 gzip member、4 種格式結尾多 1 byte、brotli large window `lgwin = 25`）、detach 後 buffer 行為、以及 `flush()`／錯誤／GC 後側表立即清空。
- **WPT（本機執行 `python scripts/test.py wpt --processes 8 encoding/ compression/`）**：
  - 第 1 階段納管 `encoding/streams/` 全部 14 支測試並收斂 [encoding/idlharness.any.js.ini](../../tests/wpt/metadata/encoding/idlharness.any.js.ini)。
  - 第 2 階段納管 `compression/` 全部 19 支標準測試（排除 `decompression-brotli-large-window.tentative.any.js`）。
- **Mutation test**：兩階段各自建立暫存 mutation spec 執行 `python scripts/test.py mutate`，結果記錄於 `progress.md`，第 2 階段完成時刪除暫存 spec。
- **只能靠審查補齊的部分**：`v8::Weak::with_finalizer` 在非顯式 GC 下的回收時機（本機以 `full_gc()` 驗證釋放，且正常終止／取消／錯誤路徑已在當下同步移出，不依賴 GC）。

### 分階段

1. **第 1 階段：`TransformStream` 內部建構與 `TextDecoderStream`／`TextEncoderStream`**
   - 抽出 `transform::create_transform_stream_internal()`、`dom_api::text_encoding::decode_text_chunk()` 與 `StreamsCache::transform_codecs` 弱參考側表。
   - 於 `crates/dom_js/src/streams/` 新增 `encoding_streams.rs` 並於 `common.rs` 註冊 `TextDecoderStream` 與 `TextEncoderStream`。
   - 補 `dom_js` 整合測試、納管 `encoding/streams/` 14 支 WPT 並收斂 [encoding/idlharness.any.js.ini](../../tests/wpt/metadata/encoding/idlharness.any.js.ini)，跑第 1 階段 mutation test、`fmt`、`clippy`、`sanity.py` 與 `cargo test --workspace`。
2. **第 2 階段：`CompressionStream`／`DecompressionStream` 與收尾**
   - 於根 `Cargo.toml` 加入純 Rust 上游 `brotli` crate，並於 `crates/dom_js/Cargo.toml` 接上 `flate2`、`brotli` 與 `brotli-decompressor`。
   - 於 `crates/dom_js/src/streams/` 新增 `compression_streams.rs` 並註冊 `CompressionStream` 與 `DecompressionStream`（支援 `deflate`、`deflate-raw`、`gzip`、`brotli`）。
   - 補 `dom_js` 整合測試、納管 `compression/` 19 支標準 WPT，跑第 2 階段 mutation test、刪除暫存 spec，更新 `docs/limitations.md`、`docs/architecture.md`、`crates/dom_js/README.md` 與本 RFC 狀態／`progress.md`，完成最終 `fmt`、`clippy`、`sanity.py` 與 `cargo test --workspace`。

## 缺點

- **新增 `brotli` 壓縮依賴（`0-1B`）**：`Cargo.lock` 新增純 Rust `brotli` crate（含靜態編碼字典表），會略增首次編譯時間與二進位體積。
- **未與 `net` 共用 RFC 1952 gzip header 解析（`0-3A`）**：`crates/net/src/content_encoding.rs` 與 `compression_streams.rs` 各自保有一份約 70 行 header 狀態機，以換取兩者寬嚴語意隔離與零跨邊界依賴。
- **手寫少量 WebIDL glue（`0-2A`）**：4 個介面的參數轉換與 getter brand check 手寫於 `crates/dom_js/src/streams/`，但完全複用既有 `common.rs` helper。
- **不支援實驗性 brotli large window**：`lgwin > 24` 的輸入會以 `TypeError` 拒絕，待 `whatwg/compression#84` 定案並評估記憶體上限後再行評估。

## 理由和其他做法

- **壓縮格式範圍（`0-1B`）**：
  - 不選只做 3 種格式（`0-1A`）：雖可保持 `Cargo.lock` 零變動，但 pinned WPT 的 `compression/resources/formats.js` 已含 `"brotli"`，改為一次補齊可避免在大量 `compression/` `.ini` 留下 brotli 預期失敗。
  - 不選僅在 `DecompressionStream` 開啟 `"brotli"`（`0-1C`）：破壞兩介面共用同一 `CompressionFormat` enum 的規範對稱性。
- **實作位置與狀態擁有權（`0-2A`）**：
  - 不選在 `dom`／`dom_api` 新增 4 個 `elise::GcObject` 與 `JsEdge`（`0-2B`）：避免無謂的跨 heap major GC 追蹤成本，並維持 `streams/` 集中於 V8 heap、`dom_wasm` 不曝露 JS Streams 的既定架構邊界。
- **編解碼／壓縮共用邊界（`0-3A`）**：
  - 不選拆出新 `compression` leaf crate 合併 `net`（`0-3B`）：HTTP `Content-Encoding` 必須容錯 raw deflate、空回應與尾端垃圾位元組，而 JS Compression Streams 規範要求一律拒絕；為兩套相反語意改動 `net` 並增加 workspace crate 得不償失。
- **分階段（`0-4A`）**：
  - 不選 1 階段一次合併（`0-4B`）：拆成 Encoding Streams 與 Compression Streams 兩段能將 `Cargo.lock` 依賴變動與兩套 WPT／mutation test 清楚隔離，便於審核與除錯。

## 先例

- **Chromium（Blink）**：`modules/encoding/`（`TextDecoderStream`、`TextEncoderStream`）與 `modules/compression/`（`CompressionStream`、`DecompressionStream`）皆在內部透過 `TransformStream::InitInternal()` 委派 `GenericTransformStream` 的 `readable`／`writable`，各自獨立持有並於終止時立即釋放底層 decoder／`z_stream`（與 `net/filter/` 的 HTTP 解碼器分離），與 `0-2A`、`0-3A` 一致。
- **WHATWG Encoding & Compression Standards**：`TextEncoderStream` 明確要求以 UTF-16 code unit 佇列跨 chunk 銜接 surrogate pair；Compression Streams 明確要求嚴格驗證容器格式並拒絕尾端多餘位元組。

## 已決定的事項

- **2026-12-11（`0-1B`）**：`CompressionStream` 與 `DecompressionStream` 支援 `"deflate"`、`"deflate-raw"`、`"gzip"` 與 `"brotli"` 全部 4 種格式（引入純 Rust 上游 `brotli` crate，優先選用與既有 `brotli-decompressor` 相容之版本；維持標準 RFC 7932 視窗上限 `lgwin <= 24`，排除 `decompression-brotli-large-window.tentative.any.js`）。不選先省略 `"brotli"`（`0-1A`）或僅支援單向解壓（`0-1C`）。
- **2026-12-11（`0-2A`）**：四個介面以純 safe Rust 實作於 `crates/dom_js/src/streams/`（`encoding_streams.rs`、`compression_streams.rs`），於 `common.rs` 註冊為 lazy interface（`Window`／`DedicatedWorker`／`SharedWorker`，零新增 `elise` `GcObject`／`JsEdge`／`unsafe`、`dom_wasm` WIT 零擴張）；抽出 `transform::create_transform_stream_internal()` 委派 `GenericTransformStream`；原生 codec 狀態存於 `StreamsCache` 弱參考側表並於 `flush()`／`cancel()`／錯誤立即釋放。不選新增 `dom` `GcObject` 與 `JsEdge`（`0-2B`）。
- **2026-12-11（`0-3A`）**：`TextDecoderStream` 複用 `dom::new_text_decoder` 與從 `crates/dom_api/src/text_encoding.rs` 抽出的 `decode_text_chunk()`；`TextEncoderStream` 直接讀 V8 UTF-16 code units 並保留 `pending_high_surrogate: Option<u16>`；Compression Streams 嚴格串流包裝獨立寫於 `crates/dom_js/src/streams/`，不改動 `crates/net/src/content_encoding.rs`。不選新建共用 `compression` leaf crate（`0-3B`）。
- **2026-12-11（`0-4A`）**：分 2 階段實作（1. `TransformStream` 內部建構、`decode_text_chunk()`、弱參考 codec 側表、`TextDecoderStream`／`TextEncoderStream` 與 14 支 `encoding/streams/` WPT；2. 引入 `brotli`／掛載 `flate2`、`CompressionStream`／`DecompressionStream`、19 支標準 `compression/` WPT、刪除暫存 spec 與文件收尾）。不選單階段合併（`0-4B`）。

## 待決定

無。

## 之後的可能

- 若 `whatwg/compression#84` 定案並明訂視窗上限，為 `DecompressionStream("brotli")` 評估加上有界 large window 支援。
- 視上游 Compression Standard 演進評估新增 `"zstd"` 等格式。
- `Transferable Streams` 與跨網路 `fetch()` `ReadableStream` 上傳（補齊 Streams 家族其餘兩塊功能）。

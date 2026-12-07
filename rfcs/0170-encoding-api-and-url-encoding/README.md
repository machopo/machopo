# RFC 0170：Encoding 補完（`TextEncoder`／`TextDecoder`、HTML URL 編碼與文件解碼修正）

- 開始日期：2026-12-07
- 狀態：✅ 已完成：2026-12-07（驗收與測試結果見 `progress.md`）
- 細節：無
- 進度：`progress.md`

## 摘要

補齊 WHATWG Encoding 平台能力與 HTML 的 URL 輸出編碼：在 `crates/dom` 導入既有 workspace 依賴 `encoding_rs`，將 `DocumentData` 的編碼改存為 `&'static encoding_rs::Encoding` 並提供共用的 HTML 錯誤模式輸出編碼與 `encoding-parse a URL` helper（同步供後續的表單送出與 `FormData` RFC 複用）；將 `resolve_url()`、`<base href>`、`Location`、`window.open()` 與 `new Worker()`／`new SharedWorker()` 接入文件編碼；在 `Window`、`DedicatedWorker` 與 `SharedWorker` 暴露 `TextEncoder` 與 `TextDecoder`（直接沿用 [RFC 0169](../0169-webidl-secure-context-and-buffers/README.md) 的 `[AllowShared]` 與 `bindings::buffer` atomic 讀寫，零新增 `unsafe`）；並順修重複剝除 BOM（`html5ever` `discard_bom`）、XML MIME 預設編碼與同源子 iframe 繼承父文件編碼。

## 動機

machopo 在 [crates/dom_api/src/encoding.rs](../../crates/dom_api/src/encoding.rs) 已具備基於 `encoding_rs` 的文件／stylesheet／classic script 解碼器，但在 Encoding API 與 URL 輸出編碼上仍有兩塊核心缺口：

1. **缺少 `TextEncoder` 與 `TextDecoder`**：
   - 現代網頁、worker 與測試 harness 高度依賴 `new TextEncoder()`／`new TextDecoder()` 做 UTF-8 與 legacy 編碼轉換。
   - [RFC 0169](../0169-webidl-secure-context-and-buffers/README.md) 第 3 段已補齊 WebIDL `BufferSource` 統一檢查、`[AllowShared]`／`[AllowResizable]` 與 `bindings::buffer` 共享記憶體 atomic 讀寫，但尚無暴露給網頁的 `[AllowShared]` API（`webidl/ecmascript-binding/allow-resizable.html` 第 2 子測試也直接等待 `TextEncoder.encodeInto`）。
   - 全量 WPT 的 `encoding/` 根目錄測項、`encoding/legacy-mb-schinese/*-decoder*`，以及已納管的 `url/percent-encoding.window.js`、`FileAPI/blob/Blob-{array-buffer,bytes,text}.any.js` 皆因缺少 `TextEncoder`／`TextDecoder` 失敗。
2. **`resolve_url()` 與導覽／Worker URL 解析一律使用 UTF-8**：
   - [crates/dom/src/base.rs](../../crates/dom/src/base.rs) 的 `resolve_url()` 目前直接呼叫 `Url::options().base_url(base).parse(url)`，未套用 WHATWG URL 的 `encoding_override`（文件編碼的 HTML 錯誤模式 `&#NNNN;`）。
   - `Location`（`href`／`assign`／`replace` 與遠端視窗導覽）、`window.open()`、`new Worker()`／`new SharedWorker()` 也各自直接以 UTF-8 解析相對網址。
   - 因此全量 WPT `encoding/legacy-mb-*` 的 `encode-href`、`encoding/{big5,iso-2022-jp}-encoder.html`、`gb{18030,k}-encoder.html`，以及已納管的 `anchor-src-encoding.html`、`location-encoding-parse.html`、`worker-url-encoding.html` 全面失敗。
   - 後續的表單送出與 `FormData` RFC 同樣需要 `output encoding` 與 HTML 錯誤模式 `&#NNNN;` 編碼，先在本 RFC 建立單一共用層可避免重複實作。
3. **文件解碼的小型規範偏差**：
   - `DocumentDecoder` 已依 BOM 跳過前導 BOM，但 [crates/html/src/parser.rs](../../crates/html/src/parser.rs) 使用 `html5ever::ParseOpts::default()`（其 `TokenizerOpts::discard_bom` 預設為 `true`），導致雙 BOM 文件連第二個 `U+FEFF` 都被剝除（`encoding/remove-only-one-bom.html`）。
   - `document_encoding()` 目前只把 `application/xhtml+xml` 視為 XML（未涵蓋 `application/xml`、`text/xml` 與 `*+xml`），且同源子 iframe 缺少繼承父文件編碼的回退（HTML encoding sniffing 第 6 步，`encoding/utf-32.html` 與 `utf-32-from-win1252.html`）。

**目標**：

- 在 `crates/dom` 建立單一共用的 `encoding` helper（`output_encoding`、`encode_html`、`encoding_parse_url`），並以 `Cell<&'static encoding_rs::Encoding>` 儲存文件編碼，讓 UTF-8 熱路徑僅需單一指標比對。
- 依 HTML 規範在 `resolve_url()`、`<base href>`、`Location`、`window.open()` 與 `new Worker()`／`new SharedWorker()` 套用文件編碼的 `encoding_override`，同時確保 `new URL()`、`fetch()`、`Request`、`Response.redirect()`、`history.pushState()`／`replaceState()` 與 module script 維持 UTF-8。
- 在 `Window`、`DedicatedWorker` 與 `SharedWorker` 實作符合 WHATWG Encoding 規範的 `TextDecoder` 與 `TextEncoder`（含 `fatal`、`ignoreBOM`、`stream`、`[AllowShared]` 共享 buffer 支援與 `encodeInto()` 原地 atomic 寫入），成為 [RFC 0169](../0169-webidl-secure-context-and-buffers/README.md) 底座的首個網頁端消費者。
- 修正 `html5ever` 重複剝除 BOM、XML MIME 預設編碼與同源子 iframe 繼承父文件編碼。
- 維持零新增 `unsafe`、不新增第三方 crate（`encoding_rs` 已在 workspace 鎖定 `0.8.42`）。

**不在範圍內**：

- **`TextDecoderStream` 與 `TextEncoderStream`**：依賴 `TransformStream`／Streams API，machopo 尚未實作（`encoding/streams/` 維持待後續 Streams RFC）。
- **表單送出與 `FormData`（`encode-form`）**：由緊接在後的表單送出與 `FormData` RFC 處理，直接複用本 RFC 的 `dom::encoding` helper。
- **統計式無宣告編碼偵測器（`encoding-detection/`）與 1024 bytes 後重新導覽**：維持既有「無宣告合法 UTF-8 → UTF-8，否則 `windows-1252`」規則（見決定 `4A`）。
- **`<script charset>` 屬性**：維持延後（見決定 `4A` 與 `docs/limitations.md`）。
- **`XMLHttpRequest` 的編碼測項**：`XMLHttpRequest` 尚未實作（`single-byte-decoder.any.html?XMLHttpRequest`、`replacement-encodings.any.html` 等依賴 XHR 的子測試不受本 RFC 影響）。
- **Classic worker script 改強制 UTF-8**：目前依 Chrome 行為尊重 BOM 與回應 `charset`（見 `docs/limitations.md`），本 RFC 不變更。
- **`DOMParser.parseFromString` 的 XML 類型**：需先有 XML parser。
- **`dom_wasm` 的 `TextEncoder`／`TextDecoder` WIT 擴充**：僅對 JS 暴露（見決定 `3A`）。

**要解決的 `docs/limitations.md` 限制**：

- `BufferSource`／WebIDL 相關條目（若有註記尚無網頁端 `[AllowShared]` 消費者）與「Bindings 和 DOM API」／`docs/test-gaps.md` 對應說明。
- 補記 `TextDecoderStream`／`TextEncoderStream` 尚缺（無 Streams API）；既有 HTML 編碼嗅探條目與 `<script charset>` 條目維持不變。

## 設計概要

對網頁作者而言：

- 在 `Window`、`DedicatedWorker`、`SharedWorker` 中皆可使用 `TextEncoder` 與 `TextDecoder`：
  ```js
  const enc = new TextEncoder();
  const bytes = enc.encode("你好"); // Uint8Array(6)
  const sab = new SharedArrayBuffer(8);
  const view = new Uint8Array(sab);
  const { read, written } = enc.encodeInto("你好", view); // { read: 2, written: 6 }

  const dec = new TextDecoder("shift_jis", { fatal: true });
  const text = dec.decode(chunk1, { stream: true }) + dec.decode(chunk2);
  ```
- 在非 UTF-8 文件（如 `<meta charset="big5">`、`shift_jis`、`euc-jp`、`iso-2022-jp`、`euc-kr`、`gb18030`、`gbk`、`windows-1252`）中：
  - `<a href="https://example.com/?q=...">`、URL 屬性反映（`img.src`、`iframe.src`、`script.src`、`link.href`、`form.action`）、`<base href>`、`location.href`/`assign()`/`replace()`、`window.open()`、`new Worker()`／`new SharedWorker()` 的 query 會依文件輸出編碼進行 percent-encoding（無法表示的字元轉為 `&#NNNN;` 再 percent-encode；fragment 一律維持 UTF-8）。
  - `new URL()`、`fetch()`、`new Request()`、`Response.redirect()`、`history.pushState()`／`replaceState()` 與 module script 維持 UTF-8。
- 含雙 BOM 的 HTML 文件（如 `\xEF\xBB\xBF\xEF\xBB\xBF`）只移除第一個 BOM，保留第二個 `U+FEFF`；同源子 HTML iframe 在未宣告編碼且無 BOM 時會繼承父文件編碼；XML 文件（`application/xml`、`text/xml`、`*+xml`）無宣告時一律預設 `UTF-8`。

## 詳細設計

### 1. `crates/dom` 的共用 `encoding` 層與 `DocumentData`

- 在 [crates/dom/Cargo.toml](../../crates/dom/Cargo.toml) 加入 `encoding_rs.workspace = true`（workspace 已鎖定 `0.8.42`，含 GB18030-2022 更新）。
- 將 `DocumentData::character_set`（見 [crates/dom/src/lib.rs](../../crates/dom/src/lib.rs) 與 [crates/dom/src/window.rs](../../crates/dom/src/window.rs)）由 `LocalExternal<RefCell<DomString>>` 改為 `Cell<&'static encoding_rs::Encoding>`，預設 `encoding_rs::UTF_8`：
  - `document_encoding(&self, document) -> &'static Encoding` 直接回傳 `Copy` 指標。
  - `set_document_encoding(&self, document, encoding: &'static Encoding)` 供 [crates/renderer/src/render_thread/documents.rs](../../crates/renderer/src/render_thread/documents.rs) 與 `cloneNode` 設定（既有 `document_character_set()` 直接回傳 `encoding.name()`）。
  - `context_encoding(&self, context) -> &'static Encoding`（見 [crates/dom/src/execution_context.rs](../../crates/dom/src/execution_context.rs)）：window context 回傳其 document 的 encoding；worker context 依 HTML 規範固定回傳 `UTF_8`。
- 新增 `crates/dom/src/encoding.rs`（對應 Blink 的 `WTF::TextEncoding` 工具）：
  - `pub fn output_encoding(encoding: &'static Encoding) -> &'static Encoding`：直接呼叫 `encoding.output_encoding()`（將 `UTF_16BE`、`UTF_16LE`、`REPLACEMENT` 映射為 `UTF_8`）。
  - `pub fn encode_html<'a>(encoding: &'static Encoding, input: &'a str) -> Cow<'a, [u8]>`：
    - 對 `UTF_8`（含經 `output_encoding()` 轉回 `UTF_8` 者）直接回傳 `Cow::Borrowed(input.as_bytes())` 零配置。
    - 其餘編碼以 `encoding_rs` HTML 錯誤模式編碼（不可表示字元轉 `&#NNNN;`；`iso-2022-jp` 依 WHATWG Encoding 將 `U+000E`／`U+000F`／`U+001B` 轉為 `&#65533;`，插入數字字元參照前與結尾自動切回 ASCII 狀態）。
    - 後續的表單送出與 `FormData` RFC 的三種序列化器直接複用 `output_encoding` 與 `encode_html`。
  - `pub fn parse_url_with_encoding(base: Option<&Url>, input: &str, encoding: &'static Encoding) -> Result<Url, url::ParseError>`：
    - 先取 `let out = output_encoding(encoding);`。
    - 若 `out == encoding_rs::UTF_8`，直接走 `Url::options().base_url(base).parse(input)` 零開銷快路徑。
    - 否則掛上 `.encoding_override(Some(&|s| encode_url_query(out, s)))`（`url` crate 依 WHATWG URL 僅對 `http:`、`https:`、`ftp:`、`file:` 等非 `ws:`/`wss:` 的 special scheme 的 query 套用 `encoding_override`，fragment 維持 UTF-8）。
    - **為何區分 `encode_html` 與 `encode_url_query`**：原規劃直接把 `encode_html` 傳給 `encoding_override`，但 `url 2.5.8` 會把回傳 bytes 送進 query percent-encode set（不跳脫 `&`、`;`、`%`），直接回傳 literal `&#NNNN;` 會變成 `&%23NNNN;` 而非 WHATWG URL 規定的 `%26%23NNNN%3B`。因此保留 `encode_html`（literal `&#NNNN;`）供表單序列化複用，URL query 專用 `encode_url_query` 在 `had_errors` 時以 `encode_from_utf8_without_replacement` 將 `%26%23NNNN%3B` 餵回 `encoder`（`last = false`），讓 `ISO-2022-JP` 在 Roman 狀態維持不切回 ASCII、在 jis0208／katakana 狀態切回 ASCII（由 `encoding/iso-2022-jp-encoder.html` 與 `dom` 單元測試驗證）。

### 2. HTML `encoding-parse a URL` 接線

- [crates/dom/src/base.rs](../../crates/dom/src/base.rs)：
  - `Cx::resolve_url(document, url)` 改呼叫 `parse_url_with_encoding(base, url, self.document_encoding(document))`；自動涵蓋 `<a>`/`<area>` `href`（[hyperlink.rs](../../crates/dom_api/src/hyperlink.rs)）、URL 屬性反映（[reflect.rs](../../crates/dom_api/src/reflect.rs)）、`<img src>`（[image.rs](../../crates/dom/src/image.rs)）、`<script src>`、`<link href>`、`<iframe src>` 與未來的 `<form action>`。
  - `frozen_base_url(fallback, href, encoding)`（`<base href>` 解析）亦傳入 `self.document_encoding(document)`。
  - 新增 `Cx::resolve_context_url(context, url)`，使用 `context_base_url(context)` 與 `context_encoding(context)`。
- `Location`（[crates/dom_api/src/location.rs](../../crates/dom_api/src/location.rs)）：
  - `parse_relative_to_entry` 與 `remote_navigate` 改以 entry context（無則 fallback 至 location／initiator document）的 base URL 與 encoding 呼叫 `parse_url_with_encoding`。
- `window.open()`（[crates/dom_api/src/frame.rs](../../crates/dom_api/src/frame.rs)）：
  - `OpenUrl` 連同 `entry_base_url` 一併記錄 `entry_encoding`，於解析非空 URL 時套用 `parse_url_with_encoding`。
- `new Worker()`／`new SharedWorker()`（[crates/dom_api/src/worker.rs](../../crates/dom_api/src/worker.rs)）：
  - 改呼叫 `cx.resolve_context_url(context, script_url)`（window 建立時用文件編碼，worker 建立時為 UTF-8）。
- **明確維持 UTF-8 的入口**：`new URL()`、`HTMLHyperlinkElementUtils.search` setter、`fetch()`、`new Request()`、`Response.redirect()`、`history.pushState()`／`replaceState()`、ES module specifier、worker 內 `importScripts()`。

### 3. 文件解碼順修

- **避免雙重剝除 BOM**：[crates/html/src/parser.rs](../../crates/html/src/parser.rs) 的 `opts()` 設定 `tokenizer: TokenizerOpts { discard_bom: false, ..Default::default() }`，且串流 parser `Parser::with_scripting()` 一併沿用 `opts().tokenizer`（原本傳 `TokenizerOpts::default()` 導致 `encoding/remove-only-one-bom.html` 首次執行全敗）。依 HTML 規範，BOM 僅在位元組解碼層（`DocumentDecoder`）剝除一次，tokenizer 不再移除 `U+FEFF`（亦讓 `DOMParser`／`innerHTML` 保留前導 `U+FEFF`）。
- **XML MIME 預設 UTF-8**：[crates/dom_api/src/encoding.rs](../../crates/dom_api/src/encoding.rs) 的 `document_encoding()` 將 XML 判斷由 `mime_type == "application/xhtml+xml"` 擴充為 `matches!(mime_type, "text/xml" | "application/xml" | "application/xhtml+xml") || mime_type.ends_with("+xml")`。
- **同源子 iframe 繼承父文件編碼**：`DocumentDecoder::new`（及 `DocumentLoader::new`）新增 `parent_encoding: Option<&'static Encoding>` 參數；於 [crates/renderer/src/render_thread/documents.rs](../../crates/renderer/src/render_thread/documents.rs) 在子 frame 與父 frame 為同源且父文件存在於同行程時傳入父文件編碼（跨站 OOPIF 必為跨源，依 HTML 不繼承）。當 `mime_type == "text/html"` 且無 BOM、無 transport `charset`、無 `<meta charset>` 時，優先回傳 `parent_encoding`（排除 `UTF_16BE`/`UTF_16LE` 仍依 HTML 規範核對 `encoding/utf-32*.html`）。

### 4. `dom::TextDecoder` 與 `dom::TextEncoder`

- 對應 Blink 的 `TextDecoder`（`modules/encoding/text_decoder.cc`）與 `TextEncoder`（`modules/encoding/text_encoder.cc`）。
- 皆在 `crates/dom/src/encoding.rs` 定義為 `#[derive(GcObject)]`（含 `JsEdge` wrapper），於 [crates/dom_api/src/interfaces.rs](../../crates/dom_api/src/interfaces.rs) 宣告為 `#[exposed(Window, Worker)]`（僅 JS，不擴充 `dom_wasm` WIT）。
- **`dom::TextDecoder` 狀態**：
  - `encoding: &'static Encoding`（不可變）
  - `fatal: bool`（不可變）
  - `ignore_bom: bool`（不可變）
  - `state: LocalExternal<RefCell<TextDecoderState>>`，包含 `decoder: encoding_rs::Decoder` 與 `do_not_flush: bool`（初始 `false`）。
  - 建構子 `new TextDecoder(label = "utf-8", options = {})`：
    - 以 `Encoding::for_label_no_replacement(label.as_bytes())` 查詢（自動去除前後 WHATWG ASCII 空白、不分大小寫，並拒絕未知 label 與 `replacement` 編碼）；回傳 `None` 時丟 **`RangeError`**。
    - 依 `ignore_bom` 建立 `new_decoder_without_bom_handling()` 或 `new_decoder_with_bom_removal()`（`encoding_rs` 僅對 `UTF-8`/`UTF-16BE`/`UTF-16LE` 剝除首個 BOM，並正確跨 chunk 處理）。
  - Readonly attributes：
    - `encoding`：`encoding.name().to_ascii_lowercase()`（如 `"utf-8"`、`"shift_jis"`、`"windows-1252"`）。
    - `fatal`、`ignoreBOM`：回傳建構時選項。
  - `decode(input?: AllowSharedBufferSource, options?: TextDecodeOptions) -> USVString`：
    - `input` 複用 [RFC 0169](../0169-webidl-secure-context-and-buffers/README.md) 的 `AllowSharedBufferSource`（在 `typed.rs` 補上 `impl ArgType for Option<BufferSourceArg<SHARED, RESIZABLE>>`，`UNDEFINED_IS_DEFAULT = true`：省略或 `undefined` 視為 `None` → `&[]`；`null` 照走 `buffer_source_arg` 丟 `TypeError`；接受定長 `ArrayBuffer`、`SharedArrayBuffer` 及兩者上的 `ArrayBufferView`，拒絕 resizable `ArrayBuffer` 與 growable `SharedArrayBuffer`）。
    - **延後複製順序修正**：原規劃在 `Front::buffer_source_arg`（`take` 階段）立即複製 bytes，但實測 `encoding/textdecoder-arguments.any.js` 抓到 `options.stream` getter 在參數轉換期間 detach `input` 的 `ArrayBuffer` 時，規範要求進入 method body 才取得副本（應解出空字串 `""`）。最終設計改為 `Front::buffer_source_arg` 僅透過 `validate_buffer_source_arg` 驗證型別與 `BufferFlags` 並保留 `Self::Any` handle，待全部參數轉換結束後才在 `OpFront::copy_buffer_source` 呼叫免 `PinScope` 的 `copy_validated_buffer_source`（透過 `bindings::copy_backing_store_bytes` 與 `bindings::with_view_bytes` 讀取現有 bytes，共享 buffer 走 relaxed `AtomicU8`）。
    - 依 WHATWG Encoding 步驟：若 `!do_not_flush`，先重置 `decoder` 為新實例；更新 `do_not_flush = options.stream`；`let last = !options.stream;`。
    - 若 `!fatal`，迴圈呼叫 `decoder.decode_to_string(rest, &mut out, last)` 直到 `InputEmpty`（使用 `max_utf8_buffer_length` 搭配 `unwrap_or`／checked 預留，避免溢位）。
    - 若 `fatal`，迴圈呼叫 `decoder.decode_to_string_without_replacement(rest, &mut out, last)`；遇 `DecoderResult::Malformed(_, _)` 丟 **`TypeError`**（`stream: false` 時因 `do_not_flush` 已設為 `false`，下次 `decode()` 會自動重置；`stream: true` 遇錯時依規範／WPT 核對狀態）。
- **`dom::TextEncoder`**：
  - 僅含 `wrapper: JsEdge`（無可變狀態）。
  - `constructor()`、readonly attribute `encoding`（固定回傳 `"utf-8"`）。
  - `encode(input: UsvString = "") -> Uint8Array`（`[NewObject]`）：
    - 在 `typed.rs`／`dom_js` 新增同步 `NewUint8Array` 回傳型別（建立新的定長 `ArrayBuffer` + `Uint8Array`，寫入 `input.as_bytes()`）。
    - 核對 `dom_js` 的 `UsvString` 轉換確實將 lone surrogates 轉為 `U+FFFD`（`0xEF 0xBF 0xBD`）。
  - `encodeInto(source: UsvString, destination: AllowSharedUint8Array) -> TextEncoderEncodeIntoResult`：
    - 依 WebIDL 參數順序先轉 `source`（`USVString`），再檢查 `destination`（登錄 `AllowSharedUint8Array` 至 `dom_api_macros` 的 `BUFFER_TYPES`）：先驗 `value.is_uint8_array()`（拒絕其他 `TypedArray`、`DataView`、裸 `ArrayBuffer`／`SharedArrayBuffer`），再呼叫 `dom_js` 既有的 `check_view(..., BufferFlags::new(true, false), "Uint8Array")`（接受定長 `ArrayBuffer` 與定長 `SharedArrayBuffer`，拒絕 resizable `ArrayBuffer` 與 growable `SharedArrayBuffer`；detached 定長 `Uint8Array` 視為長度 0）。
    - 逐 `char` 累加 `read`（`ch.len_utf16()`：BMP 與由 lone surrogate 轉來的 `U+FFFD` 為 1，增補平面字元為 2）與 `written`（`ch.len_utf8()`），直到下一個字元會超過 `destination.byte_length` 為止（整數運算使用 checked／saturated 並證明不溢位）。
    - 透過 `Front` 結果回寫（比照 `finish_filled_view` 取 `arg(self.args, 1)`，透過 `backing_store_of_view_buffer` 呼叫 [bindings::write_backing_store_bytes](../../crates/bindings/src/buffer.rs) 從 `view.byte_offset()` 寫入；共享 buffer 走 `AtomicU8` `Ordering::Relaxed`、非共享走 `Cell::set`，`written == 0` 時略過 `view.buffer(scope)` 不 materialize，`dom_js` 維持零 `unsafe`），並以 `create_data_property` 回傳 `{ read, written }`（繞過 `Object.prototype` setter）。
- **字典成員登錄**：在 [crates/dom/dictionary_members.txt](../../crates/dom/dictionary_members.txt) 按字典序補入輸入字典成員 `fatal`、`ignoreBOM`、`stream`（`TextEncoderEncodeIntoResult` 的 `read`／`written` 為純輸出物件屬性，依 `members::the_listed_member_names_are_the_dictionaries` 規則不列入）。

### 測試

- **單元與整合測試**：
  - `dom`：`output_encoding`、`encode_html`（`UTF-8` 零配置、`Shift_JIS`、`EUC-JP`、`ISO-2022-JP` 含 `U+000E`/`0x0F`/`0x1B` → `&#65533;` 與狀態回歸、`EUC-KR`、`Big5`、`GBK`、`GB18030`）、`parse_url_with_encoding`（special scheme query 套用、fragment 維持 UTF-8、`ws:`/`wss:` 與非 special scheme 不套用）、`TextDecoder`/`TextEncoder` GC 存活。
  - `html`：雙 BOM 僅剝除一個、`DOMParser` 保留前導 `U+FEFF`。
  - `dom_api` / `dom_js`：`TextDecoder` 全部 label／大小寫／ASCII 空白／`replacement` 丟 `RangeError`、`fatal` 丟 `TypeError`、`ignoreBOM`、`stream` 跨 chunk 切斷多位元組與 BOM、`decode(undefined)` 與 `decode(null)`、`SharedArrayBuffer` 與 SAB view、拒絕 resizable `ArrayBuffer` 與 growable `SharedArrayBuffer`；`TextEncoder.encode`（預設空字串、lone surrogate → `U+FFFD`、`[NewObject]`）；`TextEncoder.encodeInto`（offset／filler 邊界、astral surrogate pair 切斷回退、lone surrogate `read: 1, written: 3`、detached buffer、`source.toString()` 副作用 detach `destination`、`SharedArrayBuffer` view、拒絕非 `Uint8Array` 與 RAB／GSAB）。
  - `browser` / `shell`：同源子 iframe 繼承父文件編碼、XML 文件預設 UTF-8、跨編碼 `location.assign` 與 `new Worker` URL。
- **WPT**：
  - 已納管收斂：`webidl/ecmascript-binding/allow-resizable.html`、`url/percent-encoding.window.js`、`html/semantics/links/links-created-by-a-and-area-elements/anchor-src-encoding.html`、`html/browsers/history/the-location-interface/location-encoding-parse.html`、`workers/worker-url-encoding.html`、`FileAPI/blob/Blob-{array-buffer,bytes,text}.any.js`。
  - 新納管／驗證：`encoding/` 根目錄測項（含 `api-*`、`textdecoder-*`、`textencoder-*`、`encodeInto.any.{html,worker,sharedworker}`、`idlharness`、`sharedarraybuffer.https.html`、`single-byte-decoder.any.html?TextDecoder`、`iso-2022-jp-*`、`big5-encoder.html`、`remove-only-one-bom.html`、`utf-32*.html`）、`encoding/legacy-mb-schinese/`，以及 `encoding/legacy-mb-{japanese,korean,tchinese}/` 的 `encode-href` 驗證（每日 CI `include.txt` 納管範圍依實測耗時決定，避免拖慢 `lavapipe` CI；全量 WPT 會自動跑全部）。
- **Mutation test**：
  - 每段建立對應 TOML spec 並執行 `python3 scripts/test.py mutate`；整份完成後刪除 spec 並將結果記進 `progress.md`。
- **靜態檢查與 GC**：
  - `sanity.py` 全項；階段完成跑 `cargo test --workspace`、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`。因新增 GC 型別（`dom::TextDecoder`、`dom::TextEncoder`），merge 後於 Actions 手動觸發 `gc.yml`。

### 分階段

分成兩個獨立可驗收、可先行 fast-forward merge 回 `main` 的階段：

1. **第 1 段：`dom::encoding` 共用層、HTML `encoding-parse a URL` 與文件解碼順修**
   - `encoding_rs` 加入 `crates/dom/Cargo.toml`，`DocumentData` 改存 `Cell<&'static Encoding>`，新增 `crates/dom/src/encoding.rs`（`output_encoding`、`encode_html`、`parse_url_with_encoding`）。
   - 接上 `resolve_url()`、`<base href>`、`Location`、`window.open()`、`new Worker()`／`new SharedWorker()`。
   - 修正 `html5ever` `discard_bom: false`、XML MIME 預設 `UTF-8` 與同源子 iframe 繼承父文件編碼。
   - 單元／整合測試、相關 WPT（含 `encode-href` 抽樣／整批驗證）與 mutation test。
2. **第 2 段：`TextEncoder`／`TextDecoder` 與收尾**
   - `dom::TextDecoder`、`dom::TextEncoder`、`dictionary_members.txt`、`interfaces.rs` 宣告（`[Exposed=(Window, Worker)]`）。
   - `TextDecoder.decode`（`AllowSharedBufferSource`）、`TextEncoder.encode`（`NewUint8Array`）、`TextEncoder.encodeInto`（`[AllowShared] Uint8Array` + `bindings::write_backing_store_bytes`）。
   - 單元／整合測試、WPT 納管與既有 `.ini` 收斂（含 `allow-resizable.html`、`percent-encoding.window.js`、`Blob-{array-buffer,bytes,text}`）、mutation test、`docs/` 與 crate README 更新。

## 缺點

- **`crates/dom` 新增 `encoding_rs` 依賴**：`encoding_rs` 原已存在於 workspace 與 `dom_api`／`renderer`，拉進 `dom` 不會增加最終二進位大小或 Cargo.lock 套件，但會稍微擴大 `dom` 的 crate 依賴清單。
- **保留無宣告 HTML 的 UTF-8 預設（決定 `4A`）**：`encoding/sniffing.html` 仍會失敗，直到未來引入真正的編碼偵測器。
- **`TextDecoder.decode` 先複製輸入 bytes**：沿用 `AllowSharedBufferSource` 的立即複製語意（符合規範「get a copy of the buffer source」與 SAB 併發安全），對極大非共享 buffer 會多一次 `Vec<u8>` 配置與複製。

## 理由和其他做法

- **為什麼把共用編碼放進 `crates/dom`（`1A`）而不留在 `dom_api`（`1B`）？**：`DocumentData` 直接持 `&'static Encoding` 可省去 `DomString`/`RefCell` 配置與反覆查表，`dom` 內部的 `resolve_url()` 呼叫者（如 `image.rs`）不需額外傳參，且後續的表單送出與 `FormData` RFC 可直接複用同一份 `output_encoding` 與 `encode_html`，完全沒有重複程式碼。
- **為什麼不把 `TextDecoderStream`／`TextEncoderStream` 納入本 RFC？**：machopo 尚無 Streams API（`TransformStream`），強行引入超出範圍。
- **為什麼 `encodeInto` 直接複用 `bindings::write_backing_store_bytes`？**：避免在 `dom_js` 新增任何 `unsafe`，並保證寫入 `SharedArrayBuffer` 時一律使用 `AtomicU8` `Ordering::Relaxed`（無 data-race UB）。

## 先例

- **Chromium / Blink**：
  - `WTF::TextEncoding`（`third_party/blink/renderer/platform/wtf/text/text_encoding.h`）集中提供編碼查詢、output encoding 與 `kEntitiesForUnencodables`（`&#NNNN;`），由 `KURL`、`Document::CompleteURL`、`HTMLFormElement`、`FormDataEncoder` 共用。
  - `TextDecoder`／`TextEncoder`（`third_party/blink/renderer/modules/encoding/`）使用 ICU 並接受 `[AllowShared]` buffer。
- **Firefox / Gecko**：
  - 直接使用 `encoding_rs` 作為 `TextDecoder`、HTML/CSS/script 解碼與 URL query 編碼的唯一底層實作。machopo 已經採用 `encoding_rs`，與 Gecko 路線一致。
- **與 Chromium 刻意不同的地方**：
  - 無宣告 HTML 編碼時沿用既有「合法 UTF-8 → UTF-8，否則 `windows-1252`」簡易規則（決定 `4A`），而非 Chromium 的 `ced` 統計偵測器。

## 已決定的事項

1. **2026-12-07 — `1A`（HTML 輸出編碼共用層與 `DocumentData` 編碼儲存位置）**：在 [crates/dom/Cargo.toml](../../crates/dom/Cargo.toml) 加入既有 workspace 依賴 `encoding_rs`；`DocumentData` 改存 `Cell<&'static Encoding>`（預設 `UTF_8`）；於 `crates/dom/src/encoding.rs` 提供共用 `output_encoding`、`encode_html`、`parse_url_with_encoding` 供 URL 解析與後續表單送出共用。不選 `1B`（`dom` 不依賴 `encoding_rs`、由 `dom_api` 傳入 closure），避免 `dom` 內部呼叫點（如 `image.rs`）拿不到編碼與反覆查表。
2. **2026-12-07 — `2A`（`encoding-parse a URL` 的涵蓋範圍）**：涵蓋全部 HTML 規範入口（`resolve_url()`、`<base href>`、`Location`、`window.open()`、`new Worker()`／`new SharedWorker()`）；`new URL()`、`a.search` setter、`fetch()`/`Request`/`Response.redirect()`、`history.pushState`/`replaceState`、module specifier 與 worker 內維持 UTF-8。不選 `2B`（只改 `resolve_url()`），以極小額外改動一次收斂已納管的 `location-encoding-parse.html`、`worker-url-encoding.html` 與 `anchor-src-encoding.html`。
3. **2026-12-07 — `3A`（`TextEncoder`／`TextDecoder` 的 `dom_wasm` 暴露與 `encodeInto` 寫入）**：以 `#[exposed(Window, Worker)]` 僅對 JS 暴露，不擴充 `dom_wasm` WIT；`decode()` 複用 [RFC 0169](../0169-webidl-secure-context-and-buffers/README.md) 的 `AllowSharedBufferSource`（補 `Option<BufferSourceArg<...>>`），`encodeInto()` 複用 `BufferFlags::new(true, false)` 與 `bindings::write_backing_store_bytes`（SAB 原地 relaxed atomic 寫入，零新增 `unsafe`）。不選 `3B`（同步擴充 `dom_wasm` WIT），因 wasm guest 目前無需求且 Component Model 無法原地寫入。
4. **2026-12-07 — `4A`（文件解碼順修與無宣告 HTML 預設編碼）**：順修 `html5ever` `discard_bom: false`（`remove-only-one-bom.html`）、XML MIME 預設 `UTF-8` 與同源子 iframe 繼承父文件編碼（`utf-32*.html`）；保留既有「無宣告合法 UTF-8 → UTF-8，否則 `windows-1252`」規則（`sniffing.html` 維持預期 FAIL）、classic worker script 照 Chrome 解碼，`<script charset>` 維持延後。不選 `4B`（嚴格回退 `windows-1252`，會讓未宣告編碼的真實 UTF-8 頁面亂碼）或 `4C`（完全不動文件解碼）。
5. **2026-12-07 — `5B`（表單送出與 `FormData` 草稿處理）**：不先於 `rfcs/` 預佔編號，先移出工作樹保存，待本 RFC 完成並 merge 回 `main` 後再依最新編號建立。不選 `5A`（同步佔用 `0171` 進 `main`），保持 `main` 只含本次排程的 RFC。
6. **2026-12-07 — `6A`（`legacy-mb-*` `encode-href` 每日 CI 納管粒度）**：第 1 段實測全數 `encode-href` 測項耗時極低且無需任何 `.ini`，故全數納入 `tests/wpt/include.txt`（不選只納代表檔或僅由全量 WPT 跑）。

## 待決定

無。

## 之後的可能

- 表單送出與 `FormData` RFC，直接複用本 RFC 的 `dom::encoding` 收斂 `encode-form`。
- Streams API 落地後補上 `TextDecoderStream` 與 `TextEncoderStream`。
- 統計式編碼偵測器（`encoding-detection/`）與 1024 bytes 後 `<meta charset>` 重新解碼／重導覽。
- `<script charset>` 屬性（若本次未納入）與 `XMLHttpRequest` 編碼整合。
- `TextDecoder.decode` 對非共享定長 buffer 的零複製借用快路徑（若 profile 顯示有需要）。

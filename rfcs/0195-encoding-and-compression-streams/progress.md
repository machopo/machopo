# RFC 0195 的進度：`TextDecoderStream`、`TextEncoderStream`、`CompressionStream` 與 `DecompressionStream`

- 開始日期：2026-12-11
- 完成日期：進行中（第 1 階段完成於 2026-12-11，Windows 11，pinned Rust toolchain）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`TransformStream` 內部建構與 `TextDecoderStream`／`TextEncoderStream` | 完成 | 2026-12-11 |
| 第 2 階段：`CompressionStream`／`DecompressionStream` 與收尾 | 未開始 | — |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 共用文字解碼（`dom_api`） | 從 [text_encoding.rs](../../crates/dom_api/src/text_encoding.rs) 抽出並於 [lib.rs](../../crates/dom_api/src/lib.rs) 重匯出 `DecodeChunkError { Malformed, Allocation }` 與 `decode_text_chunk(decoder, fatal, bytes, last)`（以 `out.try_reserve(room)` 防禦配置失敗），供既有 `TextDecoder.prototype.decode()` 與 `TextDecoderStream` 共用；不新增 `unsafe`、不擴充 `dom_wasm` WIT | `cargo test -p dom_js --test it -- streams::`、第 1 階段 mutation test（`decode_chunk_ignore_fatal`）與 `encoding/textdecoder-*.any.js` WPT |
| 內部 `TransformStream` 與弱參考側表 | 從 [transform.rs](../../crates/dom_js/src/streams/transform.rs) 抽出 `init_transform_stream` 並提供 `create_transform_stream_internal`（`writableHwm = 1.0`、`readableHwm = 0.0`、已 resolve 的 `start_promise`）、`transform_stream_readable`、`transform_stream_writable` 與 `transform_controller_enqueue`；於 [common.rs](../../crates/dom_js/src/streams/common.rs) 擴充 `InterfaceId::COUNT`（`13` → `15`）與 `Brand`（`15..=16`）、補 `copy_buffer_source(scope, value, allow_shared)`／`make_uint8_array`／`define_generic_transform_getters`，並於 `StreamsCache` 掛上 64-bit ID（`checked_add(1)`）＋ `v8::Weak::with_finalizer`＋`dead` 佇列的 `TransformCodecs`（於 `cancel_all_remote` 清空，於 [engine.rs](../../crates/dom_js/src/engine.rs) 補 `#[doc(hidden)] active_transform_codecs()` 供測試斷言）；零新增 `elise` `GcObject`／`JsEdge`／`unsafe` | `dom_js --test it -- streams::encoding_streams_`（含 `full_gc()` 回收與 prototype 竄改免疫）與 `sanity.py` |
| Encoding Streams（`dom_js`） | 於 [encoding_streams.rs](../../crates/dom_js/src/streams/encoding_streams.rs)（經 [mod.rs](../../crates/dom_js/src/streams/mod.rs) 載入）實作 `TextDecoderStream`（4 個 internal fields、預設 `"utf-8"`、依字典序讀取 `fatal`／`ignoreBOM`、`Encoding::for_label_no_replacement`、`AllowSharedBufferSource`［detached 視為 0 bytes］、切回 `relevant_context(scope, controller)`、略過空字串、`flush()`／錯誤／`cancel()` 立即移除 codec）與 `TextEncoderStream`（1 個 internal field、`encoding = "utf-8"`、`try_read_utf16` 先完成 `try_reserve_exact` 與 `write_v2` 再借用 `TransformCodecs` 並檢查 `is_execution_terminating()`、`encode_utf16_stream_chunk` 跨 chunk 與空 chunk 保留 `pending_high_surrogate`、`flush()` 輸出 `[0xEF, 0xBF, 0xBD]`） | `dom_js --test it -- streams::encoding_streams_`（2／2）、第 1 階段 mutation test（12／12）與 `encoding/streams/`、`encoding/idlharness.any.js` WPT |
| Encoding WPT 納管 | 於 [include.txt](../../tests/wpt/include.txt) 納管 `encoding/streams/` 全部 14 支測試檔，新增 `tests/wpt/metadata/encoding/streams/` 下 12 份 LF `.ini`（11 份停用 `serviceworker` 變體，以及 [realms.window.js.ini](../../tests/wpt/metadata/encoding/streams/realms.window.js.ini) 記錄 harness `ERROR`），並自 [idlharness.any.js.ini](../../tests/wpt/metadata/encoding/idlharness.any.js.ini) 移除 48 項新通過的 `TextDecoderStream`／`TextEncoderStream` 預期失敗 | `python scripts/test.py wpt --processes 8 encoding/streams/ encoding/idlharness.any.js`（580 checks，0 unexpected） |
| Compression Streams 與收尾 | 第 2 階段（未開始）：引入純 Rust `brotli`、掛載 `flate2` 與 `brotli-decompressor`，實作 `CompressionStream`／`DecompressionStream`（4 種格式）、納管 `compression/` 19 支標準 WPT、刪除暫存 mutation spec，並更新 `docs/`、`crates/dom_js/README.md` 與 [README.md](./README.md) | 待第 2 階段完成 |

## 做過的檢查（2026-12-11，Windows 11）

### 第 1 階段：變更範圍與新增測試

- **變更檔案**：[crates/dom_api/src/lib.rs](../../crates/dom_api/src/lib.rs)、[crates/dom_api/src/text_encoding.rs](../../crates/dom_api/src/text_encoding.rs)、[crates/dom_js/src/engine.rs](../../crates/dom_js/src/engine.rs)、[crates/dom_js/src/streams/common.rs](../../crates/dom_js/src/streams/common.rs)、[crates/dom_js/src/streams/mod.rs](../../crates/dom_js/src/streams/mod.rs)、[crates/dom_js/src/streams/transform.rs](../../crates/dom_js/src/streams/transform.rs)、[crates/dom_js/src/streams/encoding_streams.rs](../../crates/dom_js/src/streams/encoding_streams.rs)（新增）、[crates/dom_js/tests/it/streams.rs](../../crates/dom_js/tests/it/streams.rs)、[tests/wpt/include.txt](../../tests/wpt/include.txt)、`tests/wpt/metadata/encoding/streams/*.ini`（新增 12 份）、[tests/wpt/metadata/encoding/idlharness.any.js.ini](../../tests/wpt/metadata/encoding/idlharness.any.js.ini)、[README.md](./README.md)（修正 `encoding/streams/` 檔數 15 → 14 與 `AllowSharedBufferSource` 敘述）、[rfcs/README.md](../README.md) 與暫存 spec [mutate-stage1.toml](./mutate-stage1.toml)（將於第 2 階段收尾時一併刪除）。零新增 `unsafe`、零新增 `elise` `GcObject`／`JsEdge`、零跨行程 IPC 與 `dom_wasm` WIT 變動。
- **`dom_js`（[streams.rs](../../crates/dom_js/tests/it/streams.rs)，`streams::` 合計 35 passed / 0 failed；其中新增 2 項重跑 2 passed / 0 failed，0.02s）**：
  - `encoding_streams_decode_encode_surrogates_bom_and_tamper_resistance`
  - `encoding_streams_cross_realm_detached_and_codec_cleanup`

### 第 1 階段：WPT

- 首輪實跑 `python scripts/test.py wpt --processes 8 encoding/streams/ encoding/idlharness.any.js encoding/textdecoder-streaming.any.js encoding/textdecoder-fatal.any.js encoding/textdecoder-fatal-streaming.any.js encoding/textdecoder-byte-order-marks.any.js encoding/textdecoder-ignorebom.any.js`：
  - `encoding/streams/` 36／36 個非 ServiceWorker 頁面共 **358／358 subtests PASS**（含 `realms.window.html` 12／12 subtests 與 `stringification-crash.html` PASS）。
  - `encoding/idlharness.any.{html,worker,sharedworker}` **48／48** 項 `TextDecoderStream`／`TextEncoderStream` 子測試轉為通過（已自 [idlharness.any.js.ini](../../tests/wpt/metadata/encoding/idlharness.any.js.ini) 移除，僅保留 `[idlharness.any.serviceworker.html]` 停用項）。
  - 既有 `encoding/textdecoder-*.any.js` 零迴歸。
- 補齊 12 份 `tests/wpt/metadata/encoding/streams/*.ini` 與收斂 [idlharness.any.js.ini](../../tests/wpt/metadata/encoding/idlharness.any.js.ini) 後重跑 `python scripts/test.py wpt --processes 8 encoding/streams/ encoding/idlharness.any.js`（14.39s）：
  - `Ran 580 checks (529 subtests, 51 tests), Expected results: 568, Skipped: 12 tests, Unexpected results: 0, OK`。
  - [realms.window.js.ini](../../tests/wpt/metadata/encoding/streams/realms.window.js.ini) 備註：12／12 subtests 全數通過，僅因測試頁捨棄未 `await` 的 `readInReadRealm(objId)` 並於跨 `postMessage` 後才掛載 rejection handler，觸發既有即時派發 `unhandledrejection` 行為而使 harness 回報 `ERROR`。

### 第 1 階段：Mutation test（12／12 一次全數抓到，8m00s）

- 指令：`python scripts/test.py mutate rfcs/0195-encoding-and-compression-streams/mutate-stage1.toml --keep-going`（baseline 1s；執行後已確認 `target/mutate/originals` 不存在）：
  - `decode_chunk_ignore_fatal`（25s）、`copy_buffer_source_view_reject_shared`（90s）、`copy_buffer_source_view_reject_detached`（77s）、`tds_allow_replacement_encoding`（77s）、`tds_invert_ignore_bom`（34s）、`tds_enqueue_empty_string`（16s）、`tds_flush_skip_last_flag`（16s）、`tes_clear_pending_on_empty_chunk`（16s）、`tes_flush_skip_trailing_surrogate`（16s）、`codec_cancel_skip_remove`（14s）、`tds_fatal_skip_eager_remove`（16s）、`tes_to_string_err_skip_eager_remove`（78s）。

### 第 1 階段：格式、靜態檢查與全區測試

- LF 檢查：0 CRLF 檔案。
- `cargo fmt --check`：通過。
- `cargo clippy --workspace --all-targets -- -D warnings`（2m56s）：通過，0 warnings。
- `python scripts/sanity.py`：7／7 通過（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`，以及補寫本檔後的 `docs`：617 份文件）。
- `cargo test --workspace --no-fail-fast`（10m40s）：67 個 suite 共 **7086 passed / 1 failed / 3 ignored**。
  - 唯一失敗：`shell --test it` 的 `automation_pipe::a_client_not_reading_doesnt_hold_machopo_up`（`13.4799292s`，已知 Windows 平行負載時序抖動）。
  - 單獨重跑 `cargo test -p shell --test it -- automation_pipe::a_client_not_reading_doesnt_hold_machopo_up`：**1 passed / 0 failed**（2.08s）。

### 實作筆記

- [README.md](./README.md) 設計草稿中 `decode_text_chunk` 簡記為回傳 `Result<String, ()>`；實作改為明確區分 `DecodeChunkError { Malformed, Allocation }`（將於第 2 階段收尾時同步更新設計文件用字）。

# RFC 0195 的進度：`TextDecoderStream`、`TextEncoderStream`、`CompressionStream` 與 `DecompressionStream`

- 開始日期：2026-12-11
- 完成日期：2026-12-11（Windows 11，pinned Rust toolchain；零新增 `unsafe`、零新增 `elise` `GcObject`／`JsEdge`，無須手動觸發 `nightly.yml` 的 `gc`）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`TransformStream` 內部建構與 `TextDecoderStream`／`TextEncoderStream` | 完成 | 2026-12-11 |
| 第 2 階段：`CompressionStream`／`DecompressionStream` 與收尾 | 完成 | 2026-12-11 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 共用文字解碼（`dom_api`） | 從 [text_encoding.rs](../../crates/dom_api/src/text_encoding.rs) 抽出並於 [lib.rs](../../crates/dom_api/src/lib.rs) 重匯出 `DecodeChunkError { Malformed, Allocation }` 與 `decode_text_chunk(decoder, fatal, bytes, last)`（以 `out.try_reserve(room)` 防禦配置失敗），供既有 `TextDecoder.prototype.decode()` 與 `TextDecoderStream` 共用；不新增 `unsafe`、不擴充 `dom_wasm` WIT | `cargo test -p dom_js --test it -- streams::encoding_streams_`、第 1 階段 mutation test（`decode_chunk_ignore_fatal`）與 `encoding/textdecoder-*.any.js` WPT |
| 內部 `TransformStream` 與弱參考側表 | 從 [transform.rs](../../crates/dom_js/src/streams/transform.rs) 抽出 `init_transform_stream` 並提供 `create_transform_stream_internal`（`writableHwm = 1.0`、`readableHwm = 0.0`、已 resolve 的 `start_promise`）、`transform_stream_readable`、`transform_stream_writable` 與 `transform_controller_enqueue`；於 [common.rs](../../crates/dom_js/src/streams/common.rs) 擴充 `InterfaceId::COUNT`（`13` → `17`）與 `Brand`（`15..=18`）、補 `copy_buffer_source(scope, value, allow_shared)`／`make_uint8_array`／`define_generic_transform_getters`，並於 `StreamsCache` 掛上 64-bit ID（`checked_add(1)`）＋ `v8::Weak::with_finalizer`＋`dead` 佇列的 `TransformCodecs`（於 `flush()`／`cancel()`／錯誤當下同步移除，並於 `cancel_all_remote` 清空；於 [engine.rs](../../crates/dom_js/src/engine.rs) 補 `#[doc(hidden)] active_transform_codecs()` 供測試斷言）；零新增 `elise` `GcObject`／`JsEdge`／`unsafe` | `cargo test -p dom_js --test it -- streams::`（含 `full_gc()` 回收與 prototype 竄改免疫）與 `sanity.py` |
| Encoding Streams（`dom_js`） | 於 [encoding_streams.rs](../../crates/dom_js/src/streams/encoding_streams.rs) 實作 `TextDecoderStream`（4 個 internal fields、預設 `"utf-8"`、依字典序讀取 `fatal`／`ignoreBOM`、`Encoding::for_label_no_replacement`、`AllowSharedBufferSource`［detached 視為 0 bytes］、切回 `relevant_context(scope, controller)`、略過空字串）與 `TextEncoderStream`（1 個 internal field、`encoding = "utf-8"`、`try_read_utf16` 先完成 `try_reserve_exact` 與 `write_v2` 再借用 `TransformCodecs` 並檢查 `is_execution_terminating()`、`encode_utf16_stream_chunk` 跨 chunk 與空 chunk 保留 `pending_high_surrogate`、`flush()` 輸出 `[0xEF, 0xBF, 0xBD]`） | `cargo test -p dom_js --test it -- streams::encoding_streams_`（2／2）、第 1 階段 mutation test（12／12）與 `encoding/streams/`、`encoding/idlharness.any.js` WPT |
| Compression Streams 與依賴（`dom_js`） | 於根 [Cargo.toml](../../Cargo.toml) 新增純 Rust `brotli = { version = "9", default-features = false, features = ["std"] }`（`Cargo.lock` 新增 `brotli v9.1.5`，`brotli-decompressor` 就地升自 `6.0.1` 至 `6.4.2`，無重複版本），並於 [crates/dom_js/Cargo.toml](../../crates/dom_js/Cargo.toml) 接上 `brotli` 與 `flate2`；於 [compression_streams.rs](../../crates/dom_js/src/streams/compression_streams.rs) 實作 `CompressionStream` 與 `DecompressionStream`（嚴格 `BufferSource` 拒絕 `SharedArrayBuffer`，支援 `"deflate"`、`"deflate-raw"`、`"gzip"`、`"brotli"`；`Compressor::Brotli`［quality `5`、`lgwin = 22`、`TryReserveVec`］與 `Decompressor::Brotli`［明確設 `state.large_window = false` 限制 RFC 7932 `lgwin <= 24`］各自以 `Box` 裝箱；gzip header 採常數記憶體增量狀態機依 RFC 1952 明確線序驗證 `FEXTRA`／`FNAME`／`FCOMMENT`／`FHCRC` 與保留旗標位元；尾端多餘位元組依 WHATWG Compression §5.2 先送出已驗證解壓前綴再拋串流 realm `TypeError`；不改動 `crates/net/src/content_encoding.rs`） | `cargo test -p dom_js --test it -- streams::compression_streams_`（2／2）、第 2 階段 mutation test（17／17 有效 mutant）與 `compression/` WPT |
| WPT 與文件收尾 | 於 [include.txt](../../tests/wpt/include.txt) 納管 `encoding/streams/` 14 支與 `compression/` 19 支標準測試（排除 `decompression-brotli-large-window.tentative.any.js`），補齊 `tests/wpt/metadata/encoding/streams/`（12 份，含 [realms.window.js.ini](../../tests/wpt/metadata/encoding/streams/realms.window.js.ini)）與 `tests/wpt/metadata/compression/`（18 份 `serviceworker` 停用檔，零 `expected: FAIL`），並自 [idlharness.any.js.ini](../../tests/wpt/metadata/encoding/idlharness.any.js.ini) 移除 48 項新通過失敗；刪除兩份暫存 mutation spec；同步更新 [docs/limitations.md](../../docs/limitations.md)、[docs/architecture.md](../../docs/architecture.md)、[crates/dom_js/README.md](../../crates/dom_js/README.md)、[README.md](./README.md) 與 [rfcs/README.md](../README.md) | `python scripts/test.py wpt --processes 8 compression/ encoding/streams/`、`python scripts/sanity.py` 7／7、`cargo clippy --workspace --all-targets -- -D warnings` 與 `cargo test --workspace --no-fail-fast` |

## 做過的檢查（2026-12-11，Windows 11）

### 新增整合測試（[crates/dom_js/tests/it/streams.rs](../../crates/dom_js/tests/it/streams.rs)）

- `encoding_streams_decode_encode_surrogates_bom_and_tamper_resistance` 與 `encoding_streams_cross_realm_detached_and_codec_cleanup`（2／2 通過，0.02s）。
- `compression_streams_roundtrip_gzip_headers_and_descriptors` 與 `compression_streams_strict_errors_shared_reject_and_cleanup`（2／2 通過，0.04s；涵蓋描述子／brand check、4 格式空串流／多塊含空塊／1-byte 切分／80 KB round-trip、gzip `FEXTRA`［含長度 0］＋`FNAME`＋`FCOMMENT`＋`FHCRC`、保留位元／CRC32／ISIZE／串接第二段拒絕、合法壓縮內容填入 `SharedArrayBuffer` view 仍拒收、空輸入／截斷、raw deflate 餵入 `"deflate"`、zlib `FDICT` 單塊與 1-byte 拆塊不呼叫 `close()` 即時拒收、同 chunk 尾端多餘 byte 先吐出 `"payload"` 再 reject 與跨 chunk 尾端／`[valid, valid]` 拒絕、brotli large window `lgwin = 25` 拒絕、cross-realm `TypeError`、prototype 竄改免疫與立即／`gc()` 側表回收）。

### WPT

- **第 1 階段**：`encoding/streams/` 36／36 非 ServiceWorker 頁面共 **358／358 subtests PASS**（含 `realms.window.html` 12／12 subtests 與 `stringification-crash.html` PASS），`encoding/idlharness.any.{html,worker,sharedworker}` **48／48** 項 `TextDecoderStream`／`TextEncoderStream` 子測試轉為通過（已移除預期失敗，僅留 `[idlharness.any.serviceworker.html]`），既有 `encoding/textdecoder-*.any.js` 零迴歸；寫入 metadata 後重跑 `encoding/streams/ encoding/idlharness.any.js`（14.39s）：`Ran 580 checks (529 subtests, 51 tests), Expected results: 568, Skipped: 12 tests, Unexpected results: 0, OK`（[realms.window.js.ini](../../tests/wpt/metadata/encoding/streams/realms.window.js.ini) 標註 `expected: ERROR` 係因測試頁捨棄未 `await` 的 `readInReadRealm(objId)` 並於跨 `postMessage` 後才掛載 handler，觸發既有即時派發 `unhandledrejection` 行為）。
- **第 2 階段首跑** `python scripts/test.py wpt --processes 8 compression/`（12.60s）：`Ran 1068 checks (994 subtests, 74 tests), Expected results: 1050, Skipped: 18 tests, Unexpected results: 0, OK`（56／56 非 ServiceWorker 頁面零 `expected: FAIL`）。
- **精簡重複防禦並裝箱 `Brotli` 後終跑** `python scripts/test.py wpt --processes 8 compression/ encoding/streams/`（16.94s）：`Ran 1473 checks (1352 subtests, 121 tests), Expected results: 1444, Skipped: 29 tests, Unexpected results: 0, OK`。

### Mutation test（合計 29／29 有效 mutant 全數抓到；兩份暫存 TOML 皆已刪除，並確認 `target/mutate/originals` 不存在）

- **第 1 階段（`streams::encoding_streams_`，12／12 一次全數抓到，8m00s，baseline 1s）**：`decode_chunk_ignore_fatal`（25s）、`copy_buffer_source_view_reject_shared`（90s）、`copy_buffer_source_view_reject_detached`（77s）、`tds_allow_replacement_encoding`（77s）、`tds_invert_ignore_bom`（34s）、`tds_enqueue_empty_string`（16s）、`tds_flush_skip_last_flag`（16s）、`tes_clear_pending_on_empty_chunk`（16s）、`tes_flush_skip_trailing_surrogate`（16s）、`codec_cancel_skip_remove`（14s）、`tds_fatal_skip_eager_remove`（16s）、`tes_to_string_err_skip_eager_remove`（78s）。
- **第 2 階段（`streams::compression_streams_`，17／17 有效 mutant；首輪 20 項抓到 16／20［5m46s，baseline 9s］，修補測試與移除 3 處重複防禦後補跑 3／3［1m18s，baseline 23s］）**：
  - 首輪抓到（14 項未動＋2 項下述補跑重驗）：`deflate_allow_truncated_finish`（16s）、`gzip_allow_truncated_finish`（16s）、`brotli_allow_truncated_finish`（16s）、`gzip_ignore_reserved_flags`（16s）、`gzip_skip_fhcrc_after_comment`（16s）、`gzip_ignore_header_crc_mismatch`（16s）、`gzip_ignore_trailer_crc`（16s）、`gzip_ignore_trailer_isize`（16s）、`gzip_ignore_extra_input`（16s）、`brotli_allow_large_window`（16s）、`cs_allow_shared_buffer_source`（19s）、`enqueue_emit_empty_uint8_array`（19s）、`ds_drop_bytes_before_extra_input`（19s）、`ds_error_skip_eager_remove`（19s）。
  - 調整後補跑（3／3）：`deflate_ignore_extra_input`（16s）、`brotli_ignore_extra_input`（16s）、`ds_allow_shared_buffer_source`（20s）。
  - 首輪 missed 處置：
    - `ds_allow_shared_buffer_source`（測試缺口）：原測試傳入全零 `SharedArrayBuffer`，即使被接受亦會因解壓資料損毀而丟 `TypeError`；改將各格式合法壓縮位元組寫入 `SharedArrayBuffer` 支援的 `Uint8Array` view 後成功抓到。
    - `deflate_skip_fdict_check`、`deflate_ignore_next_chunk_extra_input`、`brotli_ignore_next_chunk_extra_input`（重複防禦）：`flate2::Decompress::new(true)` 已在未呼叫 `close()` 的 2-byte `FDICT` 拆塊測試即刻回傳 `DecompressError`，且 `flate2` 與 `BrotliDecompressStream` 完成後皆鎖定於 `StreamEnd`／`ResultSuccess` 使後續非空 chunk 直接命中剩餘輸入檢查；已移除三處重複分支並補註解與 `[valid, valid]` 斷言。

### 找到並修正的 bug 與設計調整

1. **Gzip `FHCRC` 旗標位元序號誤比**：`GzipDecompressor::next_header_phase()` 初版直接比較 flag bit 數值，因 `GZIP_FLAG_FHCRC`（`0x02`）小於 `FEXTRA`（`0x04`）／`FNAME`（`0x08`）／`FCOMMENT`（`0x10`），導致選配欄位之後略過 2-byte `FHCRC`；由 `compression_streams_roundtrip_gzip_headers_and_descriptors` 立即揪出，改用明確線序編號（`0..=4`）。
2. **`brotli::BrotliState::new()` 預設啟用 `large_window`**：建構 `BrotliDecompressor` 時明確覆寫 `state.large_window = false` 以守住 RFC 7932 `lgwin <= 24` 上限。
3. **同 chunk 尾端多餘位元組語意**：依 WHATWG Compression §5.2（對齊 `decompression-extra-input.any.js`），`Decompressor::push` 改回傳 `StepOutput { bytes, error }`，在串流與 trailer 已驗證完成卻附帶多餘位元組時先 `enqueue` 解壓前綴，再移除 codec 並拋 `TypeError`。
4. **回傳型別與依賴收斂**：`dom_api::decode_text_chunk` 明確區分 `DecodeChunkError { Malformed, Allocation }`；`crates/dom_js/Cargo.toml` 直接複用 `brotli` 重匯出的解壓型別而無須重複列出 `brotli-decompressor`；依 `clippy::large_enum_variant` 將 `Compressor::Brotli` 與 `Decompressor::Brotli` 各自以 `Box` 裝箱，避免拉大 `deflate`／`gzip` 配置；`README.md` 已同步更新為最終設計。

### 最終格式、靜態檢查與全區測試

- LF 檢查：0 CRLF 檔案。
- `cargo fmt --check`（及修正 `clippy` 後之 `rustfmt --edition 2024 --check`）：通過。
- `cargo clippy --workspace --all-targets -- -D warnings`（17.10s）：通過，0 warnings。
- `python scripts/sanity.py`：7／7 通過（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）。
- `cargo test --workspace --no-fail-fast`（10m23s）：67 個 suite 共 **7087 passed / 2 failed / 3 ignored**（第 1 階段提交 `03cf1bed` 前為 7086 passed / 1 failed / 3 ignored，單獨重跑 `automation_pipe::a_client_not_reading_doesnt_hold_machopo_up` 1／1 通過［2.08s］）。
  - 本輪 2 項失敗皆為 `shell --test it` 已知 Windows 平行負載時序抖動：`automation_pipe::a_client_not_reading_doesnt_hold_machopo_up`（`10.2183501s`）與 `webdriver::a_session_with_a_hung_page_ends_in_time`（`4.029269s`）。
  - 單獨重跑該 2 項：**2 passed / 0 failed**（2.70s）。

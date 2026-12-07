# RFC 0170 的進度：Encoding 補完（`TextEncoder`／`TextDecoder`、HTML URL 編碼與文件解碼修正）

開始日期：2026-12-07
完成日期：2026-12-07（macOS Apple Silicon M4，10 cores，24 GiB RAM）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. `dom::encoding` 共用層、HTML `encoding-parse a URL` 與文件解碼順修 | 完成 | 2026-12-07 |
| 2. `TextEncoder`／`TextDecoder`（`[AllowShared]` 與 `bindings::write_backing_store_bytes`）與收尾 | 完成 | 2026-12-07 |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| 共用編碼層 | `output_encoding`（UTF-16BE／UTF-16LE／`replacement` → `UTF-8`）、`encode_html`（UTF-8／UTF-16 零配置 `Cow::Borrowed`、legacy 編碼與 `&#NNNN;`）、`encode_url_query`（`%26%23NNNN%3B` 與 `ISO-2022-JP` Roman 狀態）、`parse_url_with_encoding`（僅對非 `ws:`/`wss:` special scheme query 套用 override，fragment 維持 UTF-8） | `cargo test -p dom --lib encoding::` |
| HTML URL 編碼 | `resolve_url`、`<base href>`（含 `set_document_encoding` 失效快取、`about:blank`、`clone_node`）、`context_encoding`（window 隨文件、worker 固定 UTF-8）、`Location`（本機與遠端，用 entry document 編碼）、`window.open`、`new Worker`／`new SharedWorker`，以及 `new URL()`、`a.search`、`fetch()`、`Request`、`Response.redirect()`、`history.pushState`/`replaceState` 維持 UTF-8 | `cargo test -p dom --test it encoding::`、`cargo test -p dom_js --test it encoding::`、`python3 scripts/test.py wpt encoding/ url/percent-encoding.window.js html/semantics/links/links-created-by-a-and-area-elements/anchor-src-encoding.html html/browsers/history/the-location-interface/location-encoding-parse.html workers/worker-url-encoding.html` |
| 文件解碼順修 | 單次剝除 BOM（含串流 `Parser::with_scripting`）、XML MIME（`text/xml`、`application/xml`、`application/xhtml+xml`、`*+xml`）預設 UTF-8、同源子 HTML iframe 繼承父文件編碼（排除 `UTF-16BE`/`UTF-16LE`、跨源 opaque sandbox 與 `srcdoc`） | `cargo test -p html --test it`、`cargo test -p dom_api --lib encoding::`、`cargo test -p shell --test it documents::same_origin_html_iframe_inherits_parent_encoding`、`python3 scripts/test.py wpt encoding/remove-only-one-bom.html encoding/utf-32.html encoding/utf-32-from-win1252.html` |
| `TextDecoder`／`TextEncoder` 與 `BufferSource` | `TextDecoder`／`TextEncoder` GC 存活與 `Window`／`Worker` 僅 JS 暴露（不擴充 WIT）；label／ASCII 空白／`replacement` 丟 `RangeError`、BOM／split BOM／`ignoreBOM`、`stream`、`fatal` 丟 `TypeError`；`BufferSourceArg` `take` 驗證與 `OpFront::copy_buffer_source` 延後複製（`options.stream` getter detach／改寫可見、無效 `input` 先丟 `TypeError`）；`encode`（`[NewObject]`、lone surrogate → `U+FFFD`）；`encodeInto`（UTF-16 `read`／UTF-8 `written`、`byteOffset` 保留邊界、astral 切斷回退、`source.toString()` detach、`Object.prototype.read` setter 繞過、SAB 原地 relaxed `AtomicU8` 寫入、拒絕非 `Uint8Array` 與 RAB／detached-RAB／GSAB） | `cargo test -p dom --test it encoding::`、`cargo test -p dom_api`、`cargo test -p dom_js --lib buffer_tests`、`cargo test -p dom_js --test it encoding::`、`cargo test -p dom_wasm --test it wit::`、`python3 scripts/test.py wpt encoding/ webidl/ecmascript-binding/allow-resizable.html FileAPI/blob/Blob-array-buffer.any.js FileAPI/blob/Blob-bytes.any.js FileAPI/blob/Blob-text.any.js fetch/api/response/response-stream-with-broken-then.any.js` |
| 靜態檢查、突變測試與 GC | 全 workspace 建置／格式／clippy／單元與整合測試、`sanity.py` 全項、兩段共 63 個 mutant（61 caught、2 等價）；merge 回 `main` 後於 GitHub Actions 手動觸發 `gc.yml`（新增 `dom::TextDecoder`、`dom::TextEncoder` GC 型別） | `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`python3 scripts/sanity.py <deps\|spans\|boundary\|unsafe\|tests\|numerics\|docs>` |

## 做過的檢查

檢查日期：2026-12-07，平台：macOS Apple Silicon M4（`rust-toolchain.toml` 釘住之 toolchain；先依 `origin/main` `b9362b53` 跑 `python3 scripts/ci.py third-party` 將 `../third_party/rusty_v8` 切至 `54ac663946e2` / `machopo-v152.2.0-36`）。

- **實作期間抓到的 3 個真實問題**：
  1. `url 2.5.8` 的 `encoding_override` 會將回傳 bytes 交給 query percent-encode set（不跳脫 `&`、`;`、`%`）；直接回傳 literal `&#<dec>;` 會被序列化成 `&%23<dec>;`。於 `crates/dom/src/encoding.rs` 拆分表單用 `encode_html`（literal `&#<dec>;`）與 URL query 用 `encode_url_query`（遇 `had_errors` 時以 `encode_from_utf8_without_replacement` 將 `%26%23<dec>%3B` 餵回 `encoder` 且 `last = false`，維持 `ISO-2022-JP` Roman 狀態並於 jis0208／katakana 切回 ASCII）。
  2. 串流 `html::parser::Parser::with_scripting` 原先呼叫 `Tokenizer::new(tree_builder, Default::default())`，未沿用 `opts().tokenizer`（`discard_bom: false`），導致 `encoding/remove-only-one-bom.html` 首次執行 `0/3`；修正後 `3/3` 全綠並補上 `streaming_parser_preserves_leading_bom`。
  3. `TextDecoder.prototype.decode(input, options)` 原先於 `Front::buffer_source_arg`（`take` 階段）立即複製 bytes，導致 `encoding/textdecoder-arguments.any.{html,worker}.html` 在 `options.stream` getter 內 detach `ArrayBuffer` 時未回傳 `""`。改為 `Front::buffer_source_arg` 僅以 `validate_buffer_source_arg` 驗證型別與 `BufferFlags`，於所有 WebIDL 參數轉換結束後才在 `OpFront::copy_buffer_source` 呼叫免 `PinScope` 的 `copy_validated_buffer_source`（透過 `bindings::copy_backing_store_bytes` 與 `bindings::with_view_bytes`），修正後全綠並補上 `dom_js` 回歸測試。

- **新增／更新測試**：
  - `dom` unit（4 項）：`output_encoding_maps_utf16_and_replacement_to_utf8`、`encode_html_utf8_and_utf16_borrow_without_allocating`、`encode_html_legacy_encodings_and_entities`、`parse_url_with_encoding_only_overrides_special_non_ws_query`。
  - `dom` it（`crates/dom/tests/it/encoding.rs`，3 項）：`resolve_url_and_base_href_follow_document_encoding`、`context_encoding_tracks_window_and_fixes_worker_to_utf8`、`text_decoder_and_encoder_survive_gc_and_keep_state`。
  - `html` it（2 項）：`parse::tokenizer_preserves_leading_bom`、`parser::streaming_parser_preserves_leading_bom`。
  - `dom_api` unit／it：擴充 `encoding::` 單元測試（XML MIME、`html_child_inherits_same_origin_parent_encoding_except_utf16`、`document_decoder_strips_only_one_bom`、`document_loader::tests::srcdoc_ignores_parent_encoding_while_normal_child_inherits_it`），更新 `table.rs` 三份 interface golden list 與 `main.rs` `ObjectRef` erase 分支。
  - `dom_js` it（`crates/dom_js/tests/it/encoding.rs`，7 項）：5 項 URL encoding 測試加上 `text_decoder_labels_bom_streaming_fatal_and_allow_shared`（含 `options.stream` getter detach／改寫／參數驗證順序）與 `text_encoder_encode_and_encode_into_including_sab`；`dom_js --lib buffer_tests` 繼續覆蓋 `validate_buffer_source_arg` + `copy_validated_buffer_source` 矩陣。
  - `dom_wasm` it（`crates/dom_wasm/tests/it/wit.rs`）：將 `TextDecoder`、`TextEncoder` 加入非節點略過清單（不改動 `machopo-dom.wit`）。
  - `shell` it（1 項）：`documents::same_origin_html_iframe_inherits_parent_encoding`。

- **WPT 納管與 metadata 收斂**：
  - 刪除 8 份全綠 `.ini`：第 1 段 `anchor-src-encoding.html.ini`（1/1）、`location-encoding-parse.html.ini`（3/3）、`worker-url-encoding.html.ini`（1/1）；第 2 段 `webidl/ecmascript-binding/allow-resizable.html.ini`（+1）、`url/percent-encoding.window.js.ini`（+16，17/17）、`FileAPI/blob/Blob-array-buffer.any.js.ini`（+8）、`Blob-bytes.any.js.ini`（+8）、`Blob-text.any.js.ini`（+4）。
  - 縮減 1 份 `.ini`：`fetch/api/response/response-stream-with-broken-then.any.js.ini`（`html`/`worker`/`sharedworker` 各 +1 pass）。
  - 新納管 `tests/wpt/include.txt` 共 59 筆 `encoding/` 測項（第 1 段 7 支核心 + 19 份 `legacy-mb-*/` `encode-href`［230 支 variant、216,479 subtests］；第 2 段 31 支 `encoding/` 根目錄 + 2 支 `legacy-mb-schinese/{gb18030,gbk}/*-decoder.any.js`），搭配 5 份精簡 `.ini`（`encodeInto`／`textdecoder-copy`／`textdecoder-streaming` 各 1 項 `serviceworker` `disabled`、`single-byte-decoder` 1 項 `?XMLHttpRequest` `disabled`、`idlharness` `serviceworker` `disabled` 與 3 個 realm 各 16 項 `TextDecoderStream`／`TextEncoderStream` `expected: FAIL`）。排除 `streams/`、純 XHR（`replacement-encodings`、`unsupported-encodings`）、`sniffing.html`（決定 `4A`）與 `encode-form`（待表單送出 RFC）。
  - 第 1 段既有 3 支 URL 測項與首波 `encoding/` 驗證：10/10 OK（362/362 checks，352/352 subtests，0 unexpected，4.80s）。
  - 第 2 段最終驗證（`encoding/` + 6 份更新 metadata 測項）：**334 支測試（5 skipped）、241,247 checks（240,913 subtests）、0 unexpected，12.85s**。
  - 額外掃描 `tests/wpt/metadata/` 所有引用含 `TextEncoder`／`TextDecoder` helper 的 43 支 `fetch/api/` 測項（展開 149 支）：**2,178 checks（2,029 subtests）、4 skipped、30 known intermittents（`cors-keepalive.any.html`）、0 unexpected，15.56s**。

- **Mutation test**（合計 **63 執行：61 caught、2 等價 missed**；兩份暫存 TOML spec 已依流程刪除，`target/mutate/originals/` 已確認清除）：
  - 第 1 段（7m46s，32 執行：**30 caught、2 等價 missed**）：
    - Caught（30）：`output_encoding skips mapping`、`encode_html always borrows UTF-8 bytes`、`encode_url_query returns literal entities when had_errors`、`encode_url_query leaves entity semicolon unescaped`、`encode_url_query flushes ISO-2022-JP Roman state on entity`、`parse_url_with_encoding bypasses encoding_override`、`document_encoding always returns UTF-8`、`set_document_encoding forgets base_url_stale`、`clone_node drops document encoding`、`context_encoding always returns UTF-8 for windows`、`resolve_context_url ignores context encoding`、`frozen_base_url ignores document encoding`、`resolve_url ignores document encoding`、`location parse_relative_to_entry uses UTF-8`、`location parse_relative_to_entry uses target encoding instead of entry`、`remote_navigate ignores entry encoding`、`new Worker uses UTF-8 instead of context encoding`、`new SharedWorker uses UTF-8 instead of context encoding`、`window.open ignores entry encoding`、`window.open uses target document instead of entry`、`html parser re-enables discard_bom`、`streaming parser drops parse_opts.tokenizer`、`is_xml_mime drops application/xml`、`is_xml_mime drops text/xml`、`is_xml_mime drops +xml suffix`、`document_encoding drops parent_encoding inheritance`、`document_encoding inherits UTF-16LE from parent`、`document_encoding inherits UTF-16BE from parent`、`DocumentLoader inherits parent_encoding for srcdoc`、`renderer inherits parent encoding across origins`。
    - Equivalent missed（2，已記於 `docs/test-gaps.md`）：`encode_html skips output_encoding`、`parse_url_with_encoding skips output_encoding`（`encoding_rs::Encoding::encode` 內部已做 `output_encoding()` 並對 UTF-8 回傳 `Cow::Borrowed`；保留顯式呼叫以跳過安裝 `encoding_override` closure）。
  - 第 2 段（7m18s，31 執行：**31 caught、0 missed**）：
    - Caught（31）：`new_text_decoder flips ignore_bom branch`、`text_decoder_fatal always false`、`text_decoder_ignore_bom always false`、`construct_decoder wrong default label`、`construct_decoder accepts replacement encoding`、`construct_decoder throws TypeError instead of RangeError`、`decoder_encoding skips to_ascii_lowercase`、`decode skips decoder reset when !do_not_flush`、`decode drops do_not_flush tracking`、`decode flips last flag`、`decode disables fatal branch`、`decode fatal throws RangeError instead of TypeError`、`decode non-fatal returns empty string`、`encoder_encoding returns uppercase UTF-8`、`encode returns empty vec`、`encode_into off-by-one capacity check`、`encode_into counts UTF-8 bytes instead of UTF-16 for read`、`encode_into drops output bytes`、`Option<BufferSourceArg> skips is_undefined check`、`AllowSharedUint8Array disallows shared buffers`、`AllowSharedUint8Array allows resizable buffers`、`uint8_array_arg skips is_uint8_array check`、`uint8_array_arg skips check_view`、`finish_encode_into ignores view byte_offset`、`finish_encode_into swaps read and written`、`finish_encode_into skips write_backing_store_bytes`、`validate_buffer_source_arg skips check_buffer_kind for ArrayBuffer`、`validate_buffer_source_arg skips check_buffer_kind for SharedArrayBuffer`、`validate_buffer_source_arg skips check_view`、`copy_validated_buffer_source drops ArrayBuffer bytes`、`copy_validated_buffer_source drops SharedArrayBuffer bytes`。

- **最終全 workspace 靜態與測試檢查**：
  - `sanity.py`：`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 全數通過（零新增 `unsafe`）。
  - `cargo fmt --check`：通過（exit 0）；全部異動檔皆為 LF。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 warning，22.86s）。
  - `cargo test --workspace`：通過（63 suites：**6,502 passed、0 failed、1 ignored**［`bench::bench_calls`］，4m46s）。
  - 視窗手動確認：無（無繪圖／視窗層變更）。
  - 不穩定測試：無（`fetch/api/cors/cors-keepalive.any.html` 30 項屬既有 metadata 記載之 known intermittent）。

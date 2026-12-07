# RFC 0170 的進度：Encoding 補完（`TextEncoder`／`TextDecoder`、HTML URL 編碼與文件解碼修正）

開始日期：2026-12-07

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. `dom::encoding` 共用層、HTML `encoding-parse a URL` 與文件解碼順修 | 完成 | 2026-12-07 |
| 2. `TextEncoder`／`TextDecoder`（`[AllowShared]` 與 `bindings::write_backing_store_bytes`）與收尾 | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 共用輸出編碼與 UTF-8 零配置快路徑 | `dom` 單元測試（`output_encoding`、`encode_html`、`parse_url_with_encoding`）—— 第 1 段已通過 |
| HTML `encoding-parse a URL` 全入口與 UTF-8 例外 | `dom`/`dom_js` 測試與 WPT（`anchor-src-encoding.html`、`location-encoding-parse.html`、`worker-url-encoding.html`、`encoding/*-encoder.html`、全部 `encode-href`）—— 第 1 段已通過（`url/percent-encoding.window.js` 需第 2 段 `TextEncoder`） |
| 文件解碼順修（雙 BOM、XML MIME、同源子 iframe 繼承） | `html`/`dom_api`/`shell` 測試與 WPT（`encoding/remove-only-one-bom.html`、`encoding/utf-32.html`、`encoding/utf-32-from-win1252.html`）—— 第 1 段已通過 |
| `TextDecoder` 與 `TextEncoder`（含 SAB 原地 relaxed atomic 寫入與拒絕 RAB／GSAB） | 第 2 段驗證 |
| Mutation test 與全 workspace 靜態檢查 | 第 1 段 30/30 非等價 mutant caught（2 等價）、`sanity.py` 全項、`cargo test --workspace`、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 皆通過；第 2 段完成後補跑；merge 後手動觸發 `gc.yml` |

## 做過的檢查

### 第 1 段：`dom::encoding` 共用層、HTML `encoding-parse a URL` 與文件解碼順修（2026-12-07，macOS Apple Silicon M4）

- **環境同步**：依 `origin/main`（`b9362b53`）執行 `python3 scripts/ci.py third-party`，將 `../third_party/rusty_v8` 切至 `54ac663946e2`（`machopo-v152.2.0-36`）。
- **實作期間抓到的 2 個真實問題**：
  1. `rust-url`（`url 2.5.8`）的 `encoding_override` 會把回傳 bytes 交給 query percent-encode set（不跳脫 `&`、`;`、`%`）；若直接回傳 literal `&#<dec>;`，會被序列化成 `&%23<dec>;` 而非 WHATWG URL 規範的 `%26%23<dec>%3B`。於 `crates/dom/src/encoding.rs` 區分供表單用的 `encode_html`（literal `&#<dec>;`）與供 URL query 用的 `encode_url_query`（遇 `had_errors` 時改走 `encode_from_utf8_without_replacement`，將 `%26%23<dec>%3B` 餵回 `encoder` 且 `last = false`，讓 `ISO-2022-JP` 在 Roman 狀態維持不切回 ASCII、在 jis0208／katakana 狀態切回 ASCII，對齊 `encoding/iso-2022-jp-encoder.html`）。
  2. `html::parser::Parser::with_scripting`（串流 parser）原本呼叫 `Tokenizer::new(tree_builder, Default::default())`，未沿用 `opts().tokenizer`（`discard_bom: false`），導致首次跑 `encoding/remove-only-one-bom.html` 仍 `0/3`；修正後 `3/3` 全綠並補上 `streaming_parser_preserves_leading_bom`。
- **新增測試**：
  - `dom` unit（4 項）：`output_encoding_maps_utf16_and_replacement_to_utf8`、`encode_html_utf8_and_utf16_borrow_without_allocating`、`encode_html_legacy_encodings_and_entities`、`parse_url_with_encoding_only_overrides_special_non_ws_query`。
  - `dom` it（`crates/dom/tests/it/encoding.rs`，2 項）：`resolve_url_and_base_href_follow_document_encoding`（含 `set_document_encoding` 使 `<base href>` 快取失效、`about:blank`、document `clone_node`）、`context_encoding_tracks_window_and_fixes_worker_to_utf8`。
  - `html` it（2 項）：`parse::tokenizer_preserves_leading_bom`、`parser::streaming_parser_preserves_leading_bom`。
  - `dom_api` unit（3 項）：擴充 `default_is_utf8_when_valid_else_windows_1252`（`application/xml`、`text/xml`、`image/svg+xml`）、`html_child_inherits_same_origin_parent_encoding_except_utf16`、`document_decoder_strips_only_one_bom`、`document_loader::tests::srcdoc_ignores_parent_encoding_while_normal_child_inherits_it`。
  - `dom_js` it（`crates/dom_js/tests/it/encoding.rs`，5 項）：`links_reflections_and_utf8_only_apis_under_legacy_encoding`、`location_navigation_uses_entry_document_encoding`、`cross_frame_window_open_and_location_use_entry_encoding`、`remote_location_navigation_uses_entry_document_encoding`、`window_open_and_workers_use_document_encoding`。
  - `shell` it（1 項）：`documents::same_origin_html_iframe_inherits_parent_encoding`（HTTP `TestServer` 驗證同源繼承 `windows-1252`、sandboxed opaque origin 與 `srcdoc` 維持 `UTF-8`）。
- **WPT**：
  - 刪除 3 份全綠 `.ini`：`anchor-src-encoding.html.ini`（1/1）、`location-encoding-parse.html.ini`（3/3）、`worker-url-encoding.html.ini`（1/1）。
  - 新納管 7 支全綠測項至 `tests/wpt/include.txt`（零 `.ini`）：`encoding/big5-encoder.html`（13/13）、`encoding/iso-2022-jp-encoder.html`（12/12）、`encoding/legacy-mb-schinese/gb18030/gb18030-encoder.html`（254/254）、`encoding/legacy-mb-schinese/gbk/gbk-encoder.html`（49/49）、`encoding/remove-only-one-bom.html`（3/3）、`encoding/utf-32.html`（8/8）、`encoding/utf-32-from-win1252.html`（8/8）。
  - `python3 scripts/test.py wpt --processes 4 html/semantics/links/links-created-by-a-and-area-elements/anchor-src-encoding.html html/browsers/history/the-location-interface/location-encoding-parse.html workers/worker-url-encoding.html encoding/` → **10/10 OK（362/362 checks，352/352 subtests，0 unexpected，4.80s）**。
  - `encoding/legacy-mb-*/` 全部 19 份 `encode-href` HTML 檔（展開 230 支 variant 測試）以 `--no-build --all --processes 8` 實測 → **230/230 OK（216,709/216,709 checks，216,479/216,479 subtests，0 unexpected，7.57s wptrunner / 11s 含啟動）**；依決定 `6A` 已全數納入 `tests/wpt/include.txt`（零 `.ini`）。
- **Mutation test**（`python3 scripts/test.py mutate --keep-going rfcs/0170-encoding-api-and-url-encoding/mutate-stage1.toml`，7m46s）：
  - **32 執行：30 caught、2 missed（皆為等價 mutant）**，原檔已確認全數還原（`target/mutate/originals/` 不存在）。
  - Caught（30）：`output_encoding skips mapping`、`encode_html always borrows UTF-8 bytes`、`encode_url_query returns literal entities when had_errors`、`encode_url_query leaves entity semicolon unescaped`、`encode_url_query flushes ISO-2022-JP Roman state on entity`、`parse_url_with_encoding bypasses encoding_override`、`document_encoding always returns UTF-8`、`set_document_encoding forgets base_url_stale`、`clone_node drops document encoding`、`context_encoding always returns UTF-8 for windows`、`resolve_context_url ignores context encoding`、`frozen_base_url ignores document encoding`、`resolve_url ignores document encoding`、`location parse_relative_to_entry uses UTF-8`、`location parse_relative_to_entry uses target encoding instead of entry`、`remote_navigate ignores entry encoding`、`new Worker uses UTF-8 instead of context encoding`、`new SharedWorker uses UTF-8 instead of context encoding`、`window.open ignores entry encoding`、`window.open uses target document instead of entry`、`html parser re-enables discard_bom`、`streaming parser drops parse_opts.tokenizer`、`is_xml_mime drops application/xml`、`is_xml_mime drops text/xml`、`is_xml_mime drops +xml suffix`、`document_encoding drops parent_encoding inheritance`、`document_encoding inherits UTF-16LE from parent`、`document_encoding inherits UTF-16BE from parent`、`DocumentLoader inherits parent_encoding for srcdoc`、`renderer inherits parent encoding across origins`。
  - Equivalent missed（2，已記於 `docs/test-gaps.md`）：`encode_html skips output_encoding`、`parse_url_with_encoding skips output_encoding`（`encoding_rs::Encoding::encode` 內部已做 `output_encoding()` 並對 UTF-8 回傳 `Cow::Borrowed`；保留顯式呼叫以跳過安裝 `encoding_override` closure）。
- **其他檢查**：
  - `sanity.py`：`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 全數通過。
  - `cargo fmt --check` 通過（exit 0）。
  - `cargo clippy --workspace --all-targets -- -D warnings` 通過（0 warning，1m32s）。
  - `cargo test --workspace` 通過（63 suites：**6,499 passed、0 failed、1 ignored**［`bench::bench_calls`］，5m20s）。
  - 視窗手動確認：無（本段無視窗／繪圖層變更）。
  - 不穩定測試：無。

# RFC 0176 的進度：`FormData` 與 HTML `<form>` 送出

開始日期：2026-12-08

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：`FormData`、`FormDataEvent`、entry list、三種序列化器與 `fetch` Body | 已完成 | 2026-12-08 |
| 第 2 段：`<form>` `GET` 送出、`SubmitEvent`、planned navigation 與 `encode-form` | 待開始 | — |
| 第 3 段：跨行程 HTTP `POST` 導覽、`Origin` header、`NavigationController` 與收尾 | 待開始 | — |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `dom::FormData` / `FormDataEntry` / `FormDataEventData` GC 追蹤與 `File` `===` 身分保留 | `crates/dom_js/tests/it/form_data.rs`（`file_identity_and_gc_survival`，含 `--expose-gc` 強制 `gc()`）、`xhr/formdata/set-blob.any.js`、`fetch/api/basic/gc.any.js` |
| `#[calls_script] constructor` 支援與 `new FormData(form?, submitter?)` 參數檢查（拒絕 `null`、`NotFoundError`、`InvalidStateError`） | `crates/dom_api_macros/src/lib.rs` 單元測試、`crates/dom_js/tests/it/form_data.rs`（`constructor_and_overloads`、`construct_entry_list_and_formdata_event`）、`xhr/formdata/{constructor.any.js,constructor-submitter.html}` |
| `FormData` CRUD、3 引數 overload、pair 迭代與 `new URLSearchParams(fd)` | `crates/dom_js/tests/it/form_data.rs`（`mutation_iteration_and_url_search_params`）、`xhr/formdata/{append,delete,foreach,get,has,iteration,set}*.{any.js,html}`、`url/urlsearchparams-constructor.any.js` |
| `FormDataEvent` 必要 init 字典、可冒泡不可取消受信任分派（含孤立樹）、重入防護與 clone 隔離 | `crates/dom_js/tests/it/form_data.rs`（`construct_entry_list_and_formdata_event`）、`html/semantics/forms/form-submission-0/FormDataEvent.window.js` |
| 三種序列化器（`multipart/form-data`、`application/x-www-form-urlencoded`、`text/plain`）與 Blink boundary 格式、legacy 編碼（含 `ISO-2022-JP` 與 `output_encoding`）、換行與 `%0D`/`%0A`/`%22` 跳脫 | `crates/dom_api/src/form_data.rs` 單元測試（6 項）、`FileAPI/file/send-file-formdata{,-controls,-punctuation,-utf-8}.any.js` |
| Fetch `Body` 整合（`BodyArg::FormData` 即刻快照序列化、`Request`/`Response.formData()` 先 `consume` 再解析、嚴格 RFC 7578 multipart 解析與 BOM 保留） | `crates/dom_js/tests/it/form_data.rs`（`fetch_body_roundtrip_and_errors`）、`fetch/api/{abort/request,basic/gc,basic/request-headers,request/request-*,response/response-*}.*`、`url/urlencoded-parser.any.js` |
| Worker 暴露（`DedicatedWorkerGlobalScope` / `SharedWorkerGlobalScope`） | `crates/dom_api/tests/it/table.rs`、`workers/Worker-formdata.any.js`、`workers/semantics/interface-objects/{001.worker.js,003.any.js}` |
| 已知限制同步與 Windows `lastModified` 時鐘差異記錄 | `docs/limitations.md`、`tests/wpt/metadata/xhr/formdata/append.any.js.ini` |

## 做過的檢查

### 第 1 段（2026-12-08，Windows 11 x86-64，branch `0176`，基準 `f77ac7c2`）

- 實作期細節修正：
  - 依 WHATWG HTML 與 `xhr/formdata/constructor-formelement.html`，`construct_entry_list` 與 `FormData.append`/`set` 皆**不**正規化 `\r`/`\n`（`html/semantics/forms/the-textarea-element/wrapping-transformation.window.js` 亦因此多過 6 項），換行正規化為 `\r\n` 統一只在三個 serializer 階段執行。
  - `<input type="hidden" name="_charset_">`（ASCII 不分大小寫）依 HTML 規範與 Blink 無條件採用 `output_encoding.name()`（無視 `value` 屬性）。
  - `file_reader::now_blink_time()` 改用 `Duration::as_millis()` 整數截斷消除 `as_secs_f64() * 1000.0` 的 1 ms 進位誤差；另因 Windows 上 Rust `SystemTime::now()`（`GetSystemTimePreciseAsFileTime`）與 V8 預設平台 `Date.now()`（每分鐘以 `GetSystemTimeAsFileTime` 錨定）最多可差 ~15.6 ms，`tests/wpt/metadata/xhr/formdata/append.any.js.ini` 對 Windows 標記 `if os == "win": [PASS, FAIL]` 並記入 `docs/limitations.md` 的「平台和建置」。
- `cargo fmt --check`（不加 `--all`）：通過（exit 0）。
- `cargo clippy --workspace --all-targets -- -D warnings`：通過（exit 0，零警告；後續修正 `dom_api_macros` 與 `dom_wasm` 測試 snapshot 後亦針對兩 crate 重跑通過）。
- `cargo test --workspace`：通過（63 suites，6,563 passed，0 failed，2 ignored）。
  - 含新增 `dom_api` 單元測試 6 項（`form_data::tests::*`）與 `dom_js` 整合測試 5 項（`form_data::*`）。
- `python scripts/test.py mutate rfcs/0176-formdata-and-form-submission/stage1-mutate.toml --keep-going`：**13 / 13 caught**（8 項 `dom_api` codec 測試 + 5 項 `dom_js` 整合測試，所有檔案已自動還原）。
- `python scripts/sanity.py {unsafe,deps,spans,boundary,tests,numerics,docs}`：全部通過（exit 0）。
- 目標 WPT（`python scripts/test.py wpt --no-build --processes 8`）：
  - 新納入 `xhr/formdata/`（18 檔；15 檔全過，3 檔既有缺口 `.ini`：`constructor-formelement.html` 單獨 surrogate、`constructor-submitter-coordinate.html` 與 `submitter-coordinate-value.html` 待第 2 段 `<input type=image>` 點擊座標；另 `append.any.js.ini` 僅 Windows 間歇標記）與 `html/semantics/forms/form-submission-0/FormDataEvent.window.js`（全過）。
  - 收斂既有 metadata：刪除 **8 份**全過 `.ini`（`FileAPI/file/send-file-formdata{,-controls,-punctuation,-utf-8}.any.js.ini`、`fetch/api/response/response-form-data.html.ini`、`url/urlencoded-parser.any.js.ini`、`url/urlsearchparams-constructor.any.js.ini`、`workers/Worker-formdata.any.js.ini`），更新 **16 份** `.ini`（淨減 773 行），含掃描抓出的隱藏受影響檔 `fetch/api/abort/request.any.js`、`fetch/api/response/response-consume-stream.any.js` 與 `html/semantics/forms/the-textarea-element/wrapping-transformation.window.js`。
  - 兩批驗證皆 **0 unexpected results**（第 1 批 637/637 checks / 579 subtests / 58 tests，含 1 項 Windows 已知間歇；第 2 批 723/723 checks / 691 subtests / 32 tests；合計 1,360 checks / 1,270 subtests / 90 tests）。
- 備註：本段新增 `GcObject` 型別（`dom::FormData`、`dom::FormDataEntry`、`dom::FormDataEventData`），合併後請於 CI 手動觸發 `gc.yml`（ASan / incremental marking 壓力驗證）。

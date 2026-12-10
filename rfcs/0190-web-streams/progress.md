# RFC 0190 的進度：Web Streams 核心

- 開始日期：2026-12-10

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：底座、Queuing Strategies 與 Default `ReadableStream` | 完成 | 2026-12-10 |
| 第 2 段：`WritableStream` 與 `TransformStream` | 完成 | 2026-12-10 |
| 第 3 段：`AbortAlgorithm` 內部 hook 與 `pipeTo()`／`pipeThrough()` | 未開始 | — |
| 第 4 段：Readable Byte Streams（BYOB）、`idlharness`、WPT 納管與文件收尾 | 未開始 | — |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| Queuing 與 Default Readable | `streams` 模組底座（V8 internal fields + `v8::Private::for_api` brand、per-context `extras_binding_object` 快取、原生 `%Promise%` 雙槽 resolver record、`QueueWithSizes`、Promise reaction helper）、`ByteLengthQueuingStrategy`、`CountQueuingStrategy`、`ReadableStream`（default）、`ReadableStreamDefaultReader`、`ReadableStreamDefaultController`、default `tee()`、`values()`／`[Symbol.asyncIterator]` 與 `ReadableStream.from()` | `cargo test -p dom_js --test it streams::`（10/10）；21 份上游 WPT（`streams/queuing-strategies.any.js`、`streams/queuing-strategies-size-function-per-global.window.js` 與 19 份非 tentative `streams/readable-streams/` 主檔）於 `window`/`worker`/`sharedworker` 扣除第 2／3 段 `WritableStream`/`pipeTo`/`pipeThrough`（9 subtests）後 1,099/1,099 subtests 通過；`rfcs/0190-web-streams/mutate-stage1.toml` 13/13 caught |
| Writable 與 Transform | `WritableStream`、`WritableStreamDefaultWriter`、`WritableStreamDefaultController`（內嵌既有 `dom::AbortController` 暴露 `.signal`）、`TransformStream` 與 `TransformStreamDefaultController` | `cargo test -p dom_js --test it streams::`（15/15）；`streams/writable-streams/` 15 份於 `window`/`worker`/`sharedworker` 573/573 subtests 通過；`streams/transform-streams/` 11 份扣除第 3 段 `pipeTo`（18 subtests）與 `whatwg/streams#1296` 規範爭議（9 subtests）後 372/372 subtests 通過；`rfcs/0190-web-streams/mutate-stage2.toml` 12/12 caught |
| Abort 與 Piping | `dom::AbortAlgorithm` 內部 callback hook（`callback_id` + `elise::JsEdge`、`AbortAction::{Fetch, Callback}`、`ScriptHost::run_abort_callback`）、`ReadableStream.prototype.pipeTo()` 與 `pipeThrough()` | 待第 3 段 |
| Byte Streams 與收尾 | `ReadableByteStreamController`、`ReadableStreamBYOBReader`（含 `read(view, { min })`）、`ReadableStreamBYOBRequest`（零複製 `BackingStore` 轉移、`autoAllocateChunkSize`、pull-into descriptor 佇列與 byte `tee()`）、`idlharness`、WPT 納管與文件定稿 | 待第 4 段 |

## 做過的檢查

- 2026-12-10：草稿定案並排程（確認 `0-1A`、`0-2A`、`0-3A`、`0-4A`、`0-5A`，分 4 段落地；因 `origin/main` `ad6671c9` 已排入 RFC 0189，順延重編為 RFC 0190 並推送至 `origin/main` `c6f413fe`）。
- 2026-12-10（第 1 段實作）：於 branch `0190` 新增純 safe Rust 模組 `crates/dom_js/src/streams/{mod.rs,common.rs,queuing.rs,readable.rs}`，並於 `crates/dom_js/src/{lib.rs,state.rs,templates.rs}` 接入 isolate 層 `StreamsCache`（只存 `ObjectTemplate`/`FunctionTemplate`）與 5 個 lazy WebIDL 介面屬性。因 `v8::PromiseResolver` 無安全 `TryFrom<v8::Value>`，改以 realm 快照之原生 `%Promise%` 建構雙槽 `[resolve, reject]` internal record，維持零 `unsafe` 與零 `v8::Global` 指向 JS 值／context。
- 2026-12-10（`dom_js` 整合測試）：新增 `crates/dom_js/tests/it/streams.rs`（接入 `crates/dom_js/tests/it/main.rs`），`cargo test -p dom_js --test it streams::` 通過 10/10（0.03 s）；完整 `cargo test -p dom_js --test it` 通過 738 passed, 0 failed, 1 ignored（3.45 s）。
- 2026-12-10（上游 WPT，以 `python scripts/test.py wpt --all --no-build` 試跑，第 4 段再正式納管 `tests/wpt/include.txt`）：
  - 首輪第 1 批（`streams/queuing-strategies.any.js`、`streams/queuing-strategies-size-function-per-global.window.js` 及前 10 份 `streams/readable-streams/` 主檔，共 42 tests / 573 subtests / 615 checks）：593 expected、22 unexpected（10 份不支援的 `.serviceworker.html` `ERROR`：`getRegistration` on `undefined`；12 筆 subtest `FAIL`：`async-iterator.any.js` 3 筆 × 3 globals 與 `from.any.js` `'ab'` 原始字串 1 筆 × 3 globals）。
  - 首輪第 2 批（其餘 9 份非 tentative `streams/readable-streams/` 主檔，共 27 tests / 535 subtests / 562 checks）：546 expected、16 unexpected（6 份 `.serviceworker.html` `ERROR`；1 筆 `global.html:107` cross-realm `{ value, done }` `FAIL`；其餘 9 筆為第 2／3 段尚未實作 API：`patched-global.any.js` 與 `reentrant-strategies.any.js` 各 1 筆 × 3 globals 缺少 `WritableStream`/`pipeTo`，以及 `templated.any.js` 1 筆 × 3 globals 缺少 `pipeThrough`）。
  - 修正 `%AsyncIteratorPrototype%` 層級、`READ_REQ_DEFAULT` 改於當前 realm 建立 `{ value, done }`、非同步迭代器 `next()` 補上 WebIDL 內層 promise `then2` 包裝、`ReadableStream.from()` 拒絕非物件原始值後，重跑 `async-iterator.any.js`、`from.any.js`、`global.html`、`default-reader.any.js`（13 tests / 369 subtests / 382 checks）：376 expected、6 unexpected（3 份 `.serviceworker.html` `ERROR`；3 筆 `async-iterator.any.js:39` `iter.return.length` 預期 `1` 實得 `0` × 3 globals）；`from.any.js`、`global.html`、`default-reader.any.js` 於 `window`/`worker`/`sharedworker` 全數通過。
  - 將 `async_iter_return` 長度改為 `1` 並補進回歸斷言後，重跑 `streams/readable-streams/async-iterator.any.js`（4 tests / 123 subtests / 127 checks）：126 expected（`window`、`worker`、`sharedworker` 皆 41/41 通過）、1 unexpected（`async-iterator.any.serviceworker.html` `ERROR`）。合計 21 份主檔第 1 段範圍 1,099/1,099 subtests 通過。
- 2026-12-10（Mutation test：`python scripts/test.py mutate rfcs/0190-web-streams/mutate-stage1.toml --keep-going`，暫存檔保留至第 4 段清理）：13/13 抓到，跑完確認 `target/mutate/originals` 不存在。
  - 首輪（6m18s；8 組 baseline `streams::* -- --exact` 全過，17 s / 1 s × 7）：`common_brand_check_bypass`（caught, 16 s）、`common_async_iter_proto_wrong_level`（caught, 16 s）、`common_hwm_allow_negative`（caught, 16 s）、`common_size_allow_negative_or_inf`（caught, 16 s）、`common_fifo_compaction_skip_copy`（caught, 15 s）、`queuing_size_fn_uncached`（caught, 76 s）、`queuing_byte_length_wrong_arity`（caught, 75 s）、`readable_default_close_wrong_realm`（build failed, 3 s，`ContextScope` 借用跨行）、`readable_tee_swap_cancel_reasons`（caught, 62 s）、`readable_iter_return_wrong_arity`（caught, 14 s）、`readable_iter_ignore_prevent_cancel`（caught, 14 s）、`readable_from_accept_primitive_string`（caught, 14 s）、`readable_from_skip_sync_iterator_close`（caught, 14 s）。
  - 修正 `readable_default_close_wrong_realm` 的 `to` 為區塊表達式後以 `--only readable_default_close_wrong_realm` 重跑（32 s；baseline 14 s）：`readable_default_close_wrong_realm`（caught, 14 s）。
- 2026-12-10（階段收尾驗證）：
  - `cargo fmt --check`：通過（無差異）。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 warnings，1m10s）。
  - `python scripts/sanity.py`：`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 共 7/7 通過；本段新增／修改文字檔皆為 LF（無 CRLF）。
  - `cargo test --workspace --no-fail-fast`（9m58s，67 suites）：首輪 6,941 passed, 2 failed, 3 ignored；2 筆失敗皆屬 `shell --test it` 與 Web Streams 無關之既有 Windows 平行負載時序抖動：
    - `devtools::what_a_task_leaves_for_the_browser_goes_as_it_ends`（首輪 `("blob", 3)` 與 `("/doc", 3)` 同計數排序對調；單獨 `--exact` 重跑通過，1.33 s）。
    - `webdriver::a_session_with_a_hung_page_ends_in_time`（首輪逾時牆鐘時間 `4.1419196s`；單獨 `--exact` 重跑通過，2.64 s）。
- 2026-12-10（第 1 段 commit）：已提交至 branch `0190`（`01a2c9f2`）。
- 2026-12-10（第 2 段實作）：擴充 `crates/dom_js/src/streams/common.rs` registry 至 10 個介面（`MAX_RECORD_FIELDS = 32`），新增 `fifo_peek`／`peek_queue_value` 與 `create_abort_signal`／`abort_signal_with_reason`（於 `crates/dom_api/src/{abort.rs,lib.rs}` 匯出既有 `signal_abort`，繞過 `globalThis.AbortController` 污染並於 `reason === undefined` 時在 signal 所屬 realm 產生 `AbortError` `DOMException`）；於 `crates/dom_js/src/streams/readable.rs` 開放 `create_transform_readable_stream` 與內部 controller helper；新增 `crates/dom_js/src/streams/writable.rs`（`WritableStream` 四態狀態機、`inFlightWrite`/`inFlightClose`/`pendingAbort`、背壓、`WritableStreamAbort` step 3 重入安全 abort signal 派發）與 `crates/dom_js/src/streams/transform.rs`（`TransformStream`、`TransformStreamDefaultController`、identity／custom `transform`、`flush`、`cancel` 共用 `finishPromise` 與 `terminate()`）。
- 2026-12-10（第 2 段 `dom_js` 整合測試）：於 `crates/dom_js/tests/it/streams.rs` 新增 5 組測試（`writable_stream_lifecycle_and_backpressure`、`writable_stream_abort_and_signal`、`writable_stream_brand_checks_and_errors`、`transform_stream_identity_and_custom`、`transform_stream_cancel_abort_error_terminate`），`cargo test -p dom_js --test it streams::` 通過 15/15（0.03 s）。
- 2026-12-10（第 2 段上游 WPT，以 `python scripts/test.py wpt --all --no-build` 試跑，第 4 段再正式納管 `tests/wpt/include.txt`）：
  - `streams/writable-streams/` 15 份主檔（60 tests / 573 subtests / 633 checks）：首輪即 618 expected、15 unexpected（全為不支援的 `.serviceworker.html` `ERROR`，`window`/`worker`/`sharedworker` 共 573/573 subtests 全過）。
  - `streams/transform-streams/` 11 份主檔（44 tests / 399 subtests / 443 checks）：首輪 399 expected、44 unexpected（11 份 `.serviceworker.html` `ERROR`；18 筆為第 3 段尚未實作之 `pipeTo`：`backpressure.any.js` 3 × 3、`reentrant-strategies.any.js` 1 × 3、`terminate.any.js` 2 × 3；6 筆為 `transform.rs` 兩個規範漏點；9 筆為上游已知微任務爭議 `whatwg/streams#1296`：`errors.any.js` 第 200／253 行與 `general.any.js` 第 379 行 × 3 globals，因嚴格照 §6.2.3 單次 resolve `startPromise` 與 §6.3.5 step 7.1 `writable.[[state]] === "errored"` 會 reject `finishPromise`，暫保持遵循規範文字並於第 4 段 `.ini` 加註）。
  - 修正 `tctrl_enqueue_impl`（依 §6.3.4 step 5.2 拋出 `readable.[[storedError]]`）與 `sink_close_fulfilled_cb`（依 §6.3.4 step 5.1 檢查 `readable` 是否 `"errored"` 而非 `writable` `"erroring"`）後，重跑 `errors.any.js`、`terminate.any.js`、`cancel.any.js`（12 tests / 114 subtests / 126 checks）：111 expected、15 unexpected（3 份 `.serviceworker.html` `ERROR`、6 筆 `terminate.any.js` 的 `pipeTo` 與 6 筆 `errors.any.js` 的 `whatwg/streams#1296`）；`cancel.any.js`、`errors.any.js:147` 與 `terminate.any.js:88` 於 3 種 global 全過。合計 `transform-streams/` 372/399 subtests 通過（扣 `pipeTo` 與 `whatwg/streams#1296` 後 372/372）。
- 2026-12-10（第 2 段 Mutation test：`python scripts/test.py mutate rfcs/0190-web-streams/mutate-stage2.toml --keep-going`，暫存檔保留至第 4 段清理，10m47s）：首輪 12/12 抓到（5 組 baseline `streams::* -- --exact` 皆 1 s 過），跑完確認 `target/mutate/originals` 不存在。
  - `common_abort_signal_skip_default_abort_error`（caught, 173 s）、`common_abort_signal_skip_dispatch`（caught, 171 s）、`writable_type_non_undefined_allowed`（caught, 169 s）、`writable_backpressure_strict_less_than`（caught, 15 s）、`writable_abort_skip_reentrant_pending_check`（caught, 15 s）、`writable_desired_size_erroring_not_null`（caught, 12 s）、`writable_write_skip_released_check_after_size`（caught, 12 s）、`transform_readable_type_allowed`（caught, 15 s）、`transform_writable_type_allowed`（caught, 15 s）、`transform_default_readable_hwm_one`（caught, 15 s）、`transform_enqueue_rethrow_second_error`（caught, 14 s）、`transform_sink_close_reject_on_writable_erroring`（caught, 14 s）。
- 2026-12-10（第 2 段收尾驗證）：
  - `cargo fmt --check`：通過（無差異）。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 warnings，14.59 s）。
  - `python scripts/sanity.py`：`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 共 7/7 通過；異動／新增文字檔均為 LF（無 CRLF）。
  - `cargo test --workspace --no-fail-fast`（4m12s，67 suites）：6,948 passed, 0 failed, 3 ignored（零重跑、零失敗）。

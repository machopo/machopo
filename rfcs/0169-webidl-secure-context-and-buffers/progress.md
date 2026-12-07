# RFC 0169 的進度：WebIDL 執行環境基礎

開始日期：2026-12-07

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 0 步：`rusty_v8` 公開 API glue（`machopo-v152.2.0-36`） | 待開始 | |
| 第 1 段：Promise rejection 缺口修補與文件清理 | ✅ 已完成 | 2026-12-07 |
| 第 2 段：`[SecureContext]`、`self.isSecureContext` 與傳遞 | ✅ 已完成 | 2026-12-07 |
| 第 3 段：`BufferSource` 統一檢查、UB 修復與跨行程 resizable `ArrayBuffer` | 待開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `PromiseRejectionEvent.promise` 改為 `PromiseEdge`（`TypeDesc::Promise("any")`），wrong receiver 改回 rejected promise，正常事件保留原 promise 參照 | `cargo test -p dom_js --test it blobs::promise_members_reject_what_they_throw` |
| Static／instance 單一與 overloaded Promise 成員共用 `maybe_rejecting`，overloaded `.length` 取各 form 最小 `required()` | `cargo test -p dom_js --lib templates::tests::maybe_rejecting_wraps_unsigned_promise_and_preserves_exact_exception`、`overload_length_picks_minimum_across_forms` |
| `dom_api_macros` 禁止同一 `(name, is_static)` overload set 混用 Promise／非 Promise 回傳型別、禁止可寫 Promise attribute、`not_plain` 涵蓋全部 11 個 `PROMISE_TYPES`，且 `method` 失敗統一呼叫 `front.throw` | `cargo test -p dom_api_macros --lib` |
| `call_rejecting` `0`／`1..=4`（stack 陣列）／`> 4`（`Vec`）參數傳遞與 `bindings::stop_again` 跨 `TryCatch` 維持 termination | `cargo test -p dom_js --lib templates::tests::call_rejecting_forwards_zero_inline_and_spilled_arguments`、`call_rejecting_rearms_termination_without_rejecting` |
| 全表 Promise overload 一致性檢查 | `cargo test -p dom_js --lib templates::tests::all_declared_promise_overloads_agree_and_rejection_event_is_promise` |
| 過時文件清理（`docs/limitations.md`、`docs/test-gaps.md`、`crates/dom_api/README.md`） | `python scripts/sanity.py docs` |
| `site` 統一 trustworthy／localhost 判斷（含 `file:`、`about:blank`／`about:srcdoc`、`data:`、`blob:`，且 `http:`／`ws:` 限定修正 `ftp://localhost`），`net` 改委派 | `cargo test -p site --lib`、`cargo test -p net --lib trustworthy` |
| `CommitNavigation.is_secure_context` 與 `SharedWorkerInit.is_secure_context` 跨行程傳遞、祖先鏈計算（含 sandboxed HTTPS iframe 與 local schemes 繼承）、`SharedWorker` `WorkerOptionsKey` mismatch 派發 error 與 `blob:null/...` 處理、DedicatedWorker 計算 | `cargo test -p browser --lib shared_worker_rejects_mismatched_secure_context`、`cargo test -p browser --test it secure_context_propagates_across` |
| DevTools `Page.SecureContextType` 由 `(url, is_secure_context, parent)` 推導（OOPIF `https:`／`localhost` 於 `http:` 下回 `InsecureAncestor`，`127.0.0.1` 的 `data:` 子 frame 維持 `SecureLocalhost`） | `cargo test -p renderer --lib secure_context_type`、`cargo test -p shell --test it oopif_trustworthy_child_in_insecure_parent` |
| `#[secure_context]` macro 檢查與宣告表 6 項目標（`Navigator.wakeLock`、`WakeLock`、`WakeLockSentinel`、`GeolocationPosition`、`GeolocationCoordinates`、`Crypto.randomUUID()`）及 `Window`／`WorkerGlobalScope.isSecureContext` | `cargo test -p dom_api_macros --lib secure_context`、`cargo test -p dom_js --lib declared_secure_context` |
| `dom_js` 同 isolate 雙 context 隔離、wrapper boilerplate／`interface_function`／`namespace_object` 延遲安裝、WebIDL descriptor、`v8::Private` 記號防 `delete` 復活、`create_window_reusing` `false -> true` 升級、worker `isSecureContext` 與 `Geolocation` 非安全環境立即回 `PERMISSION_DENIED` | `cargo test -p dom_js --test it conditional_features::`、`workers_expose_is_secure_context` |
| WPT 驗證（`screen-wake-lock/`、`geolocation/`、`blob-data.https.html`、`secure-contexts/`、`WebCryptoAPI/randomUUID` 與 `idlharness`） | `python scripts/test.py wpt --no-build --processes 4 screen-wake-lock/ geolocation/ html/infrastructure/safe-passing-of-structured-data/shared-array-buffers/blob-data.https.html secure-contexts/` |

## 做過的檢查

### 第 1 段（2026-12-07，Windows 11 x86-64）

- **改動摘要**：
  - `crates/dom_api/src/typed.rs`、`crates/dom_api/src/interfaces.rs`：新增 `PromiseEdge`（`DESC = TypeDesc::Promise("any")`）並套用於 `PromiseRejectionEvent.promise`；依決定 `1A-a` 移除 `RetType::fail`、`Front::reject` 與 7 處 `Promise*` 的 `fail` 覆寫。
  - `crates/dom_api_macros/src/lib.rs`：新增 `PROMISE_TYPES`（11 項）與 `is_promise_type`，補齊 `not_plain`；`check()` 以具名 `OverloadFirst` 依 `(name, is_static)` 禁止混用 Promise／非 Promise overload 並禁止可寫 Promise attribute；`method` 與 `then_script_method` 失敗改呼叫 `front.throw`。
  - `crates/dom_js/src/templates.rs`、`info_front.rs`、`front.rs`：移除 `InfoFront::reject` 與 `Scoped::reject_with`（消除巢狀 `TryCatch` 與 `ApiError::Thrown` 遺失原例外）；新增 `maybe_rejecting` 統一包裹 static 與 instance 之 method／getter／overload；`overloaded_template` 透過 `overload_length` 回傳最小 `required()` 供 `rejecting` 使用並附 `debug_assert!`；`call_rejecting` 依決定 `1B-a` 以 `REJECTING_INLINE_ARGS = 4` stack 陣列免除常見 `Vec` 配置，並於 `tc.has_terminated()` 呼叫 `bindings::stop_again(tc)`。
  - 清理 `docs/limitations.md`（刪除過時的回傳 promise 成員限制條目，並修正跨 origin setter 括號註記為 V8 152 `PropertyCallbackInfo` 已移除 `This()`）、`docs/test-gaps.md`（刪除過時的 rejected promise 條目）與 `crates/dom_api/README.md`。
- **新的測試**：
  - `crates/dom_api_macros/src/lib.rs`：`promise_overloads_must_not_mix_return_types`、`promise_attribute_must_be_read_only`、`method_error_throws_directly_without_ret_type_fail`。
  - `crates/dom_js/src/templates.rs`：`overload_length_picks_minimum_across_forms`、`all_declared_promise_overloads_agree_and_rejection_event_is_promise`、`maybe_rejecting_wraps_unsigned_promise_and_preserves_exact_exception`、`call_rejecting_forwards_zero_inline_and_spilled_arguments`、`call_rejecting_rearms_termination_without_rejecting`。
  - `crates/dom_js/tests/it/blobs.rs`：擴充 `promise_members_reject_what_they_throw`（涵蓋 `PromiseRejectionEvent.promise` wrong receiver 與 `unhandledrejection` 正常事件、缺參數、Rust `Err`、`scrollTo(1)`／`behavior: 'bogus'` 與原例外物件 `===` 保留）。
- **Mutation test**（`python scripts/test.py mutate --keep-going`，spec 置於暫存目錄，累計 **16 / 16 獨立 mutant 抓到**；`target/mutate/originals` 已確認清除）：
  - 首輪 14 / 15 抓到：`promise_rejection_event_promise_not_promise_edge`、`promise_edge_desc_not_promise`、`macro_allows_mixed_promise_overload`、`macro_overload_key_drops_is_static`、`macro_allows_writable_promise_attribute`、`macro_not_plain_missing_promise_variants`、`maybe_rejecting_skips_promise`、`maybe_rejecting_wraps_non_promise`、`overload_length_takes_first_form`、`call_rejecting_inline_drops_last_arg`、`call_rejecting_inline_clobbers_second_arg`、`call_rejecting_spill_drops_last_arg`、`overload_skips_maybe_rejecting`、`single_member_skips_maybe_rejecting`。
  - 首輪漏抓 1 項：`call_rejecting_termination_skips_stop_again`（原測試只在單一 `TryCatch` 內檢查，未測跨過外層 `TryCatch` 後下一次 V8 呼叫）。補強為兩層連續 `tc_scope!` 複測後 **2 / 2 抓到**（含額外驗證 `call_rejecting_termination_rethrows_without_stop_again`，確認舊的 `tc.rethrow()` 確實無法在後續 V8 呼叫維持 termination）。
- **找到的 bug／編譯調整**：
  - `dom_api_macros` 的 `then_script_method` 亦呼叫了 `RetType::fail`，一併改為 `front.throw`。
  - `clippy::type_complexity` 抓出 `check()` 的 tuple `Vec`，重構為具名 `struct OverloadFirst`。
- **不穩定的測試**：
  - 首次 `cargo test --workspace` 在 `shell --test it` 的 `automation_pipe::a_client_not_reading_doesnt_hold_machopo_up` 失敗（`12.4418412s >= 10s`）：921 個 `shell` 測試平行啟動多個子行程時，處理 5000 筆 `Browser.getVersion` 加 2 秒 writer shutdown limit 超過 10 秒壁鐘斷言，與本段無關；第二次 `cargo test --workspace --no-fail-fast` 全數通過。
- **視窗裡的手動確認**：未執行（本段無畫面與視窗層改動）。
- **跑過的檢查與測試數字**：
  - `scripts/sanity.py` 全部 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` — 555 docs）：全數通過。
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：0 警告通過。
  - `cargo test --workspace --no-fail-fast`：63 個 suite、6395 passed、0 failed、2 ignored（1m 50s）。

### 第 2 段（2026-12-07，Windows 11 x86-64）

- **已確認決定**：`2A-a`（`file:` 視為 potentially trustworthy，於 `url.origin()` 之前檢查）、`2B-a`（`dom_js` per-context 延遲安裝 + `v8::Private` 記號防重複安裝與 `delete` 復活）、`2C-b`（`SharedWorker` `WorkerOptionsKey` 納入 `is_secure_context`，mismatch 回 plain `Event("error")`）、`2D-a`（僅於 `CommitNavigation` 傳 `is_secure_context`，不擴充 `FrameReplicationState`，DevTools 以 `(url, is_secure_context, parent)` 推導 `Page.SecureContextType`）。
- **改動摘要**：
  - `crates/site/src/lib.rs`、`crates/net/src/cookies/cookie_util.rs`、`crates/net/src/origin_agent_cluster.rs`：新增 `is_localhost_url`、`is_potentially_trustworthy_origin`、`is_potentially_trustworthy_url`；移除 `cookie_util` 重複實作並修正 `ftp://localhost`；`origin_agent_cluster` 改直接委派 `site` 並省去 `Url::parse` 往返。
  - `crates/protocol/src/renderer.rs`、`crates/browser/src/{render_process_host,web_contents,shared_worker}.rs`：於 `CommitNavigation` 與 `SharedWorkerInit` 新增 `is_secure_context: bool`；`web_contents::commit_document` 改依 `!error_page && own_or_inherited && parent_secure` 計算完整祖先鏈（local schemes 沿用繼承的 `policy_container.is_web_secure_context`，其餘看 URL 以保留 sandboxed HTTPS iframe 的安全性）；`shared_worker` 將 `is_secure_context` 加入 `WorkerOptionsKey` 並依 `owner && blob_maker && url` 計算（保留安全 `data:` context 建立的 `blob:null/...`）。
  - `crates/renderer/src/{render_thread,worker_thread}.rs`、`crates/renderer/src/render_thread/{document_body,documents,devtools}.rs`：貫穿 `is_secure_context`（含子 frame `javascript:` local commit 繼承前一份文件旗標）、DedicatedWorker 處理 `blob:null/...`、`devtools::secure_context` 改依 `(url, is_secure_context, parent)` 與 `site` helper 推導。
  - `crates/dom/src/{execution_context,geolocation,window}.rs`、`crates/dom_api/src/{declare,engine,frame,frame_ops,geolocation,interfaces,lib,typed,window_or_worker_global_scope,worker}.rs`、`crates/dom_api_macros/src/lib.rs`、`crates/dom_wasm/src/{engine,front,lib}.rs`：新增 `ExecutionContext::is_secure_context`、macro `#[secure_context]` 檢查（含 overload 一致性與非 `#[global]` 禁止搭配 `#[unforgeable]`）、`Window`／`WorkerGlobalScope.isSecureContext`、6 項 `[SecureContext]` 標註、`dom_api::is_url_potentially_trustworthy` 與 `GeolocationStep::InsecureContext`（於非安全環境立即排 task 回 `PERMISSION_DENIED` 與 `"Only secure origins are allowed (see: https://goo.gl/Y0ZkNV)."`，忽略隱藏與 `timeout: 0` 且維持 `clearWatch` 取消語意）。
  - `crates/dom_js/src/{conditional_features,engine,frames,info_front,listeners,machopo_dom,state,templates,window,worker}.rs`：自共用 `FunctionTemplate` 抽離 `#[secure_context]` 成員至 `State::secure_members`（附 `has_secure_in_chain` 快速位元組檢查），於 `interface_function`、`new_wrapper_unwrapped`（沿 `parent` 鏈）、`namespace_object` 與 `conditional_features::install`（`#[global]` 立即安裝，記號置於 per-realm prototype 避免殘留於重用的 `WindowProxy`）依 context 延遲安裝，正確設定 `.name` 與 WebIDL `PropertyDescriptor`；`templates::install` 過濾 `interface.secure_context`、alias 與 `LegacyFactory`；`create_window_reusing` 於 `false -> true` 時呼叫 `upgrade_to_secure_context` 補裝缺漏 lazy global 與已建立 template 的成員。
  - WPT 與文件：刪除已全數通過的 `tests/wpt/metadata/screen-wake-lock/wakelock-insecure-context.any.js.ini`、移除 `tests/wpt/metadata/html/infrastructure/safe-passing-of-structured-data/shared-array-buffers/blob-data.https.html.ini` 中 4 筆已通過的 `isSecureContext` FAIL、將 `secure-contexts/` 加入 `tests/wpt/include.txt` 並新增 4 份最小 `.ini`（`shared-worker-{insecure,secure}-first.https.html.ini` 因 third-party storage partitioning 切分 `StorageKey` 而各有 2 項預期 FAIL；`basic-popup-and-iframe-tests.{,https.}html.ini` 因 `<iframe src="javascript:...">` 不執行 script 導致循序 runner 逾時而 `disabled`）；更新 `docs/limitations.md`、`crates/dom_api/README.md` 與 `crates/dom_js/README.md`。
- **新的測試**（+13）：
  - `crates/site/src/lib.rs`：`localhost_url_requires_http_or_ws_scheme`、`potentially_trustworthy_origin_and_url`。
  - `crates/net/src/cookies/cookie_util.rs`：`trustworthy_localhost_requires_http_or_ws`。
  - `crates/dom_api_macros/src/lib.rs`：`secure_context_attribute_parsing_and_checks`。
  - `crates/dom_js/src/templates.rs`：`declared_secure_context_items_and_overload_agreement`。
  - `crates/dom_js/tests/it/conditional_features.rs`：`secure_context_isolation_lazy_install_descriptors_and_delete`、`initial_about_blank_inherits_and_reused_window_upgrades_secure_context`、`geolocation_in_insecure_context_fails_immediately_with_permission_denied`。
  - `crates/dom_js/tests/it/worker.rs`：`workers_expose_is_secure_context_and_random_uuid_by_flag`。
  - `crates/renderer/src/render_thread/devtools.rs`：`secure_context_type_respects_browser_flag_and_local_parent`。
  - `crates/browser/src/shared_worker.rs`：`shared_worker_rejects_mismatched_secure_context_and_propagates_flag`。
  - `crates/browser/tests/it/cross_origin_isolation.rs`：`secure_context_propagates_across_ancestor_chain_sandbox_local_schemes_and_workers`（12 項端對端 OOPIF／sandbox／local schemes／`blob:null` worker 斷言）。
  - `crates/shell/tests/it/devtools.rs`：`oopif_trustworthy_child_in_insecure_parent_reports_insecure_ancestor`。
- **Mutation test**（`python scripts/test.py mutate --keep-going`，spec 置於暫存目錄，累計 **20 / 20 獨立 mutant 抓到**；`target/mutate/originals` 已確認清除）：
  - 首輪 19 / 20 抓到：`site_localhost_allows_leading_dot`、`site_localhost_url_drops_scheme_check`、`site_trustworthy_url_drops_file`、`site_trustworthy_url_allows_any_about`、`macro_allows_mixed_secure_context_overload`、`macro_allows_secure_context_on_constructor`、`macro_allows_non_global_unforgeable_secure`、`devtools_oopif_https_ignores_flag`、`devtools_local_drops_localhost_parent`、`shared_worker_options_drops_is_secure_context`、`shared_worker_blob_drops_maker_check`、`web_contents_drops_parent_secure`、`worker_thread_blob_null_loses_secure`、`geolocation_insecure_falls_through_to_start`、`geolocation_insecure_waits_while_hidden`、`templates_install_exposes_secure_interface_always`、`templates_boilerplate_skips_secure_chain`、`templates_method_skips_set_name`、`engine_reusing_skips_secure_upgrade`。
  - 首輪漏抓 1 項：`templates_proto_skips_private_marker_check`（原測試在讀取過 `window.Crypto`／`window.Navigator` 後才 `delete`，lazy data property 與 `[SameObject]` wrapper 已快取而未再次進入 `ensure_secure_on_interface`）。補強為在首次讀取 `window.Crypto`／`window.Navigator` 之前先透過 `Object.getPrototypeOf(...)` 刪除屬性再觸發 lazy `interface_object`，複測 **1 / 1 抓到**。
- **找到的細節／修正**：
  - `geolocation_insecure_waits_while_hidden` 設計測試時確認 `add_geolocation_request(..., !secure || visible)` 能避免隱藏頁面顯示後排出的 `Permission` task 搶走後續非安全請求並回錯 `"User denied Geolocation"`。
  - `clippy::too_many_arguments` 提醒 `ScriptEngine::create_sandboxed_window` 達 8 個參數，已補上帶理由的 `#[expect]`。
- **視窗裡的手動確認**：未執行（本段無畫面與視窗層改動）。
- **跑過的檢查與測試數字**：
  - WPT（`screen-wake-lock/`、`geolocation/`、`blob-data.https.html`、`secure-contexts/`）：49 tests / 248 subtests、297 checks、293 expected、4 skipped、0 unexpected（26s）。
  - WPT（`WebCryptoAPI/randomUUID.https.any.js`、`WebCryptoAPI/idlharness.https.any.js`）：4 tests / 170 subtests、174 checks、174 expected、0 unexpected（13s）。
  - `scripts/sanity.py` 全部 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` — 555 docs）：全數通過。
  - `cargo fmt --check`：通過；64 個變更／新增檔案均為純 LF。
  - `cargo clippy --workspace --all-targets -- -D warnings`：0 警告通過（32.14s）。
  - `cargo test --workspace --no-fail-fast`：63 個 suite、6408 passed、0 failed、2 ignored（含 3m 17s 增量編譯，總耗時約 5m 30s）。

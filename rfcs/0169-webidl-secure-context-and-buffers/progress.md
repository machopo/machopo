# RFC 0169 的進度：WebIDL 執行環境基礎

開始日期：2026-12-07

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 0 步：`rusty_v8` 公開 API glue（`machopo-v152.2.0-36`） | 待開始 | |
| 第 1 段：Promise rejection 缺口修補與文件清理 | ✅ 已完成 | 2026-12-07 |
| 第 2 段：`[SecureContext]`、`self.isSecureContext` 與傳遞 | 待開始 | |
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

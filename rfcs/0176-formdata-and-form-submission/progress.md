# RFC 0176 的進度：`FormData` 與 HTML `<form>` 送出

開始日期：2026-12-08

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：`FormData`、`FormDataEvent`、entry list、三種序列化器與 `fetch` Body | 已完成 | 2026-12-08 |
| 第 2 段：`<form>` `GET` 送出、`SubmitEvent`、planned navigation 與 `encode-form` | 已完成 | 2026-12-08 |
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
| `SubmitEvent` 建構子、`submitter` `HTMLElement` 檢查、brand check 與 `SubmitEventData` GC 追蹤 | `crates/dom_js/tests/it/form_submission.rs`（`submit_event_constructor_and_gc`）、`html/semantics/forms/form-submission-0/SubmitEvent.window.js` |
| `form.requestSubmit(submitter?)`（驗證先於 disconnected／sandbox 檢查、`composed: true`、`preventDefault()` 取消、disabled submitter 覆寫 `form*` 屬性但不進 entry list）與 `form.submit()`（跳過 `submit` 事件、`formdata` 事件、重入防護） | `crates/dom_js/tests/it/form_submission.rs`（`request_submit_validation_events_and_overrides`、`submit_method_encoding_empty_query_and_reentrancy`）、`html/semantics/forms/form-submission-0/form-double-submit-requestsubmit.html` |
| `accept-charset` 與 `output_encoding` 選碼、`mutate action URL` 保留 `#fragment` 與空 `?`、`data:` 等非 HTTP scheme 不改 query、HTTP(S) `POST`／`method="dialog"` 過渡停止在導覽前 | `crates/dom_api/src/forms.rs` 單元測試（2 項）、`crates/dom_js/tests/it/form_submission.rs`、`html/semantics/forms/form-submission-0/getactionurl.html` |
| `FormAssociation` planned navigation（`ElementTaskKind::FormNavigation(u64)`、generation 序號覆寫與跨 `<form>` 排程順序、`form.remove()` 後續行、`_blank` 延後開窗、`rel="noreferrer"`／`opener`、local／remote frame、`replace` 依 `form` 所屬 `document` 是否 completely loaded） | `crates/dom_js/tests/it/form_submission.rs`（`planned_navigation_generation_targets_referrer_and_post_noop`、`remote_form_submission_respects_noreferrer`）、`html/browsers/browsing-the-web/navigating-across-documents/replace-before-load/form-submit*.html`、`html/browsers/sandboxing/sandbox-disallow-forms.html` |
| 送出按鈕 click activation（含 `<input type=image>` 座標換算、負座標模擬 `.click()` 回傳 `(0, 0)` 與結束重設）與 `<input>` Enter implicit submission（含 `email` 等 7 種 `selection_applies == false` 型別） | `crates/dom_js/tests/it/form_submission.rs`（`button_click_activation_and_image_coordinates`、`enter_key_implicit_submission`）、`dom/events/Event-dispatch-single-activation-behavior.html`、`html/semantics/forms/the-button-element/button-*.html` |
| `encoding/legacy-mb-{japanese,korean,tchinese}` `encode-form` 全量編碼正確性 | `tests/wpt/include.txt` 納管 22 份通過主檔；全量 46 檔（584 variants）實測 550,053 / 550,054 subtests 通過 |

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

### 第 2 段（2026-12-08，Windows 11 x86-64，branch `0176`，基準 `7d232887`）

- 實作期發現與修正：
  - `dom::InputType::selected_coordinate` 改用 `Cell<[i32; 2]>`（`elise::HeapData` 支援定長純量陣列，不支援 tuple `(i32, i32)`）。
  - `crates/dom_api/src/editing.rs` 的 `type_text` 補上 `email`、`number`、`date`、`month`、`week`、`time`、`datetime-local` 7 種 `selection_applies == false` `<input>` 的 Enter 隱式送出入口（`forms::can_implicit_submit_on_enter`）。
  - `replace-before-load/form-submit-popup.html` 與 `form-submit-popup-crossorigin.sub.html` 抓出 `forms.rs` 計算 `replace_before_load` 時誤檢查 `chosen_doc`；改依 HTML §4.10.21.6 檢查 `form` 所屬 `document`（`!trusted && !cx.is_completely_loaded(document)`，initial `about:blank` 仍由 `history::navigate_with_referrer` 處理）後兩檔皆穩定通過。
  - `button-events.html` 的 `Switching from type=button to type=submit should submit the form` 維持 `FAIL`（既有 `button_has_activation_behavior` 刻意對 `type=button` 回傳 `false`，由 `crates/dom_js/tests/it/activation.rs` 測試守住）；`button-click-submits-with-commandfor.html` 因尚未實作 Invoker Commands（`command`/`commandfor`），3 項 explicit `type=submit` 轉 PASS、3 項 implicit type 轉 FAIL；`006.html` 從 `ERROR` 轉 `OK`（1 `FAIL`，跨文件 `<a href>` 尚不取消已排程的表單 planned navigation）；`xhr/formdata/{constructor-submitter-coordinate,submitter-coordinate-value}.html` 因 machopo 尚未載入 `<input type=image src>` 圖片維持既有 `FAIL`（座標換算邏輯由 `form_submission::button_click_activation_and_image_coordinates` 以 mock layout 盒驗證）。
- `cargo fmt --check`（不加 `--all`）：通過（exit 0）。
- `cargo clippy --workspace --all-targets -- -D warnings`：通過（exit 0，零警告）。
- `cargo test --workspace`：通過（63 suites，6,572 passed，0 failed，2 ignored；較第 1 段 +9：2 項 `dom_api` `forms::tests::*` + 7 項 `dom_js` `form_submission::*`）。
- Mutation test（`python scripts/test.py mutate rfcs/0176-formdata-and-form-submission/stage2-mutate.toml --keep-going`）：
  - 首輪 **13 / 14 caught**，1 missed（`rel=noreferrer does not force NoReferrer policy`）：查明 `PlannedFormTarget::Document`（`frame_ops.rs`）與 `NewWindow`（`frame.rs`）下游皆會在 `noreferrer == true` 時強制覆寫 `ReferrerPolicy::NoReferrer`，唯獨 `PlannedFormTarget::Remote`（`navigate_chosen_remote_with_referrer`）完全仰賴 `plan.referrer_policy`。
  - 於 `crates/dom_js/tests/it/form_submission.rs` 補上 `remote_form_submission_respects_noreferrer` 後以 `--only "rel=noreferrer"` 重跑：**1 / 1 caught**，合計 **14 / 14 caught**，所有暫改檔案皆已自動還原（`target/mutate/originals/` 不存在）。
- `python scripts/sanity.py {unsafe,deps,spans,boundary,tests,numerics,docs}`：全部通過（exit 0）。
- 全量 `encoding/` `encode-form` 實測（`python scripts/test.py wpt --all --no-build --processes 8`，46 檔 = 23 份主檔 + 23 份別名檔，共 584 variants）：
  - `encoding/legacy-mb-japanese`（23 檔、219 variants）：**203,689 / 203,690 subtests**（218 / 219 variants；實際執行約 15 s，總計 30.2 s 含 `iso2022jp-encode-form-errors-stateful.html` 因缺少 `document.body.innerText` 拋 `TypeError` 逾時 10 s）。
  - `encoding/legacy-mb-korean`（12 檔、208 variants）：**196,696 / 196,696 subtests**（208 / 208 variants，100%，實際執行約 15 s，總計 20.5 s）。
  - `encoding/legacy-mb-tchinese`（11 檔、157 variants）：**149,668 / 149,668 subtests**（157 / 157 variants，100%，實際執行約 12 s，總計 17.0 s）。
  - **合計**：**550,053 / 550,054 subtests（99.9998%）、583 / 584 variants、45 / 46 檔通過**，實際測試執行約 42 s。
  - 另單測未納管 `html/semantics/forms/the-form-element/form-requestsubmit.html`：非 constraint validation 子測項全數通過（僅 3 項依賴 `:invalid`／互動式驗證失敗，屬 `SCOPE-A` 範圍外）。
- 目標 WPT 納管與收斂（`tests/wpt/include.txt` 與 `tests/wpt/metadata/`）：
  - 依決定 `5A-s2` 新納入 **22 份**全數通過的主檔 `encode-form`（比照既有 19 份 `encode-href*` 慣例）與 **3 份** 100% 通過的表單送出測試（`SubmitEvent.window.js`、`form-double-submit-requestsubmit.html`、`getactionurl.html`）。
  - 解除 12 份先前因缺少表單送出而 `disabled` 的 `GET` 測試（10 份全過刪除 `.ini`，2 份不再逾時轉為精確 `FAIL`：`form-attribute-form-owner.html` 缺 `HTMLObjectElement.form`、`form-submit-cross-frame.html` 父頁等候慢速子 iframe）。
  - 合計 **刪除 25 份**全過 `.ini`、**更新 9 份** `.ini`（淨減 203 行，+12 / -215；其中 `navigation-timing/navigation-type-post-backforward.html.ini` 因 `POST` 導覽暫停而改標 `disabled` 至第 3 段恢復）。
  - 乾淨重跑受影響與新納管目錄（`encoding/legacy-mb-{japanese,korean,tchinese}`、`html/semantics/forms`、`html/browsers/browsing-the-web/navigating-across-documents`、`sandbox-disallow-forms.html`、`dom/events/`、`shadow-dom/.../test-003.html`、`navigation-type-post-backforward.html`、`xhr/formdata` 等）：**486,635 checks（485,712 subtests、923 tests、68 s）** 僅餘 `form-submit-popup-crossorigin.sub.html` 1 項 `UNEXPECTED-PASS`（含 2 項既有已知間歇）；刪除該 `.ini` 後重跑 `form-submit-popup*.html` 4 / 4 checks、**0 unexpected results**。
- 備註：本段另新增 `GcObject` 型別 `dom::SubmitEventData`（以及 `FormAssociation` 新增 3 個 `Member` 欄位），合併後請於 CI 手動觸發 `gc.yml` 驗證。

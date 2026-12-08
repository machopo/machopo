# RFC 0176 的進度：`FormData` 與 HTML `<form>` 送出

- 開始日期：2026-12-08
- 完成日期：2026-12-09
- 驗證平台：Windows 11 x86-64（branch `0176`，基準 `f77ac7c2`）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：`FormData`、`FormDataEvent`、entry list、三種序列化器與 `fetch` Body | 已完成 | 2026-12-08 |
| 第 2 段：`<form>` `GET` 送出、`SubmitEvent`、planned navigation 與 `encode-form` | 已完成 | 2026-12-08 |
| 第 3 段：跨行程 HTTP `POST` 導覽、`Origin` header、`NavigationController` 與收尾 | 已完成 | 2026-12-09 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| `FormData` 與 Binding | `dom::FormData`／`FormDataEntry`／`FormDataEventData` GC 追蹤與 `File` `===` 身分保留 | `crates/dom_js/tests/it/form_data.rs`（`file_identity_and_gc_survival`，含 `--expose-gc` 強制 `gc()`）、`xhr/formdata/set-blob.any.js`、`fetch/api/basic/gc.any.js` |
| `FormData` 與 Binding | `#[calls_script] constructor`、`new FormData(form?, submitter?)` 參數檢查、CRUD、3 引數 overload、pair 迭代與 `new URLSearchParams(fd)` | `crates/dom_api_macros/src/lib.rs`、`crates/dom_js/tests/it/form_data.rs`、`xhr/formdata/`、`url/urlsearchparams-constructor.any.js` |
| `FormData` 與 Binding | `FormDataEvent` 必要 init 字典、可冒泡不可取消受信任分派、重入防護與 clone 隔離；Worker 暴露（`DedicatedWorker`／`SharedWorker`） | `crates/dom_js/tests/it/form_data.rs`、`crates/dom_api/tests/it/table.rs`、`form-submission-0/FormDataEvent.window.js`、`workers/Worker-formdata.any.js`、`workers/semantics/interface-objects/{001.worker.js,003.any.js}` |
| 序列化與 Fetch `Body` | `multipart/form-data`（Blink boundary 格式、`filename` 不正規化換行）、`application/x-www-form-urlencoded` 與 `text/plain`（含 `File.name` CRLF 正規化與 `ISO-2022-JP` 等 legacy 編碼） | `crates/dom_api/src/form_data.rs`（6 項單元測試）、`FileAPI/file/send-file-formdata*.any.js`、`form-submission-0/{multipart-formdata,text-plain,urlencoded2}.window.js`、`form-submission-0/{submit-entity-body,url-encoded,action-encoding}.html` |
| 序列化與 Fetch `Body` | `BodyArg::FormData` 即刻 `Arc<[u8]>` 快照序列化、`Request`/`Response.formData()` 先 `consume` 再以嚴格 RFC 7578 解析並保留 non-file BOM | `crates/dom_js/tests/it/form_data.rs`（`fetch_body_roundtrip_and_errors`）、`fetch/api/`、`url/urlencoded-parser.any.js` |
| `<form>` 送出與互動 | `SubmitEvent` 建構子與 `SubmitEventData` GC、`form.requestSubmit(submitter?)`、`form.submit()`、空 `formaction=""` 覆蓋 `<form action>`、`accept-charset` 與 `output_encoding`、`SandboxFlags::FORMS` | `crates/dom_api/src/forms.rs`（2 項單元測試）、`crates/dom_js/tests/it/form_submission.rs`（8 項整合測試）、`form-submission-0/{SubmitEvent.window.js,form-submit-action.html,form-double-submit*.html,getactionurl.html,form-submitters.html,request-submit-activation.html}`、`sandbox-disallow-forms.html` |
| `<form>` 送出與互動 | `FormAssociation` planned navigation（`ElementTaskKind::FormNavigation(u64)`、generation 覆寫、`_blank` 延後開窗、`rel="noreferrer"`／`opener`、local／remote frame、`replace` 依 `form` 所屬 `document`） | `crates/dom_js/tests/it/form_submission.rs`（含 `remote_form_submission_respects_noreferrer`）、`form-submission-0/reparent-form-during-planned-navigation-task.html`、`form-submission-target/form-target-iframe.html`、`replace-before-load/form-submit*.html`、`html/cross-origin-opener-policy/iframe-popup-*.https.html` |
| `<form>` 送出與互動 | 送出按鈕 click activation（含 `<input type=image>` 座標換算與模擬點擊 `(0, 0)`）與 `<input>` Enter implicit submission（含 `email` 等 7 種 `selection_applies == false` 型別） | `crates/dom_js/tests/it/form_submission.rs`、`dom/events/Event-dispatch-single-activation-behavior.html`、`html/semantics/forms/the-button-element/button-*.html`、`the-input-element/image-click-form-data.html`、`form-submission-0/implicit-submission.optional.html` |
| 編碼相容性 | `encoding/legacy-mb-{japanese,korean,tchinese}` `encode-form` 全量表單編碼 | `tests/wpt/include.txt` 納管 22 份主檔；全量 46 檔（584 variants）實測 550,053 / 550,054 subtests 通過 |
| 跨行程 `POST` 與安全邊界 | `protocol::network::PostData`（`BigBuffer`、64 MiB body 上限、256 B header 上限、三種表單 MIME、boundary 1–70 B ASCII 英數字或 `-`、`http://`/`https://` 限制）與 Browser 入口 `BadMessageReason::InvalidPostData` | `crates/protocol/src/network.rs`（`post_data_tests::validates_allowed_form_content_types_and_limits`）、`crates/browser/tests/it/navigation.rs`（`invalid_post_data_kills_renderer`） |
| 跨行程 `POST` 與安全邊界 | `FrameNavigation::Post`（不走同文件 `#fragment` 短路）、`navigate_remote_post`、`CreateNewWindow` 攜帶 `post_data`、`NavigationController` 單筆 4 MiB 上限重送（`301`/`302`/`303` 轉 `GET` 清除、`307`/`308` 保留、同文件導覽沿用） | `crates/browser/src/navigation_controller.rs`（`post_data_retention_cap_redirect_clear_and_same_document_clone`）、`crates/browser/tests/it/navigation.rs`（`post_data_replay_and_redirect_clear`）、`navigation-timing/navigation-type-post-backforward.html`、`cookies/samesite/{form-get-blank,form-get-blank-reload,form-post-blank,form-post-blank-reload,setcookie-navigation}.https.html` |
| `Navigate` `POST` `Origin` | 共用 `append_non_cors_origin` 與 `is_redirect_tainted_origin`：同／跨源 `POST`、opaque／缺 initiator `"null"`、`ReferrerPolicy` 遮罩（`no-referrer`、`same-origin`、HTTPS→HTTP 降級）、`302`/`303`→`GET` 不送、`307` 跨源 redirect tainting | `crates/net/tests/it/referrer.rs`（`navigate_post_origin_header_and_redirects`）、`fetch/origin/assorted.window.js`（43 / 43 通過） |
| 示範與情境 | `about:demo` 表單送出示範（`#form-submit-demo`）與真實 HTTP `GET` 表單導覽情境 | `resources/demo.html`、`tests/scenarios/form-submit.txt`、`tests/scenarios/demo-forms.txt`（`python scripts/test.py scenarios form-submit demo-forms`，4 runs, 0 failed） |
| 文件與限制 | 已知限制（含 Windows `lastModified` ~15.6 ms 時鐘差異、64 MiB 單次上限、4 MiB 歷史重送上限、尚無重新送出確認對話框） | `docs/limitations.md`、`rfcs/README.md`、`tests/wpt/metadata/xhr/formdata/append.any.js.ini` |

## 做過的檢查

### 最終整體檢查（2026-12-09，Windows 11 x86-64，branch `0176`）

- **`cargo fmt --check`**（不加 `--all`，針對改動 crate 格式化後檢查）：通過（exit 0）。
- **純 LF 換行檢查**：全部 57 個修改／新增文字檔 `CRLF: 0`。
- **`cargo clippy --workspace --all-targets -- -D warnings`**：通過（exit 0，零警告）。
- **`cargo test --workspace`**：通過（**63 suites，6,578 passed，0 failed，2 ignored**；累計新增 26 項測試：第 1 段 +11、第 2 段 +9、第 3 段 +6；首次跑時 `shell` 的 `automation_pipe::a_client_not_reading_doesnt_hold_machopo_up` 在高並行負載下以 `10.069s` 略超 10 s 門檻，重跑全量 `cargo test --workspace --no-fail-fast` 全數通過）。
- **`python scripts/sanity.py`**（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：全部 7 項通過（exit 0）。
- **情境測試**（`python scripts/test.py scenarios form-submit demo-forms`）：**4 runs, 0 failed**（`mac` 與 `other` 皆通過，無回歸）。
- **Mutation tests**（三段合計 **43 / 43 caught，100%**；暫存 `stage{1,2,3}-mutate.toml` 已刪除，`target/mutate/originals/` 不存在）：
  - 第 1 段（`stage1-mutate.toml`，2026-12-08）：**13 / 13 caught**（8 項 `dom_api` codec + 5 項 `dom_js` 整合）。
  - 第 2 段（`stage2-mutate.toml`，2026-12-08）：首輪 13 / 14 caught，補上 `remote_form_submission_respects_noreferrer` 覆蓋遠端 frame `rel="noreferrer"` 後重跑 **1 / 1 caught**，合計 **14 / 14 caught**。
  - 第 3 段（`stage3-mutate.toml`，2026-12-09）：**16 / 16 caught**（`protocol` `PostData` 4 項、`net` `Origin`/tainting 5 項、`dom_api` `File.name` CRLF 正規化 2 項與 `formaction=""` 1 項、`browser` 4 MiB 上限／`BeginNavigation` 與 `CreateNewWindow` `BadMessage`／`302` 清除 `post_data` 4 項）。
- **並行隔離與安全邊界**：零新增 `unsafe`、未修改 `Cargo.lock`、`crates/dom_api/src/{history,location,canvas}.rs` 與軌道 B（Canvas／CSS／Layout／Paint／Compositor／Viz）crate。

### WPT 驗證摘要

- **第 1 段（2026-12-08，commit `7d232887`）**：
  - 納管 `xhr/formdata/`（18 檔）與 `form-submission-0/FormDataEvent.window.js`。
  - 刪除 **8 份**全過 `.ini`、更新 **16 份** `.ini`（淨減 773 行）。
  - 兩批驗證合計 **1,360 checks（1,270 subtests、90 tests），0 unexpected results**（含 1 項 Windows `append.any.js` 時鐘已知間歇）。
- **第 2 段（2026-12-08，commit `56ae84b0`）**：
  - 全量 `encoding/` `encode-form` 實測（46 檔、584 variants）：**550,053 / 550,054 subtests（99.9998%）、583 / 584 variants、45 / 46 檔通過**（`japanese` 203,689 / 203,690，僅 `iso2022jp-encode-form-errors-stateful.html` 因缺少 `document.body.innerText` 逾時；`korean` 196,696 / 196,696；`tchinese` 149,668 / 149,668；實際測試執行約 42 s）。
  - 納管 22 份全過主檔 `encode-form` 與 3 份 `form-submission-0/` 檔；刪除 **25 份** `.ini`、更新 **9 份** `.ini`（淨減 203 行）。
  - 驗證 **486,635 checks（485,712 subtests、923 tests），0 unexpected results**（含刪除最後抓出的 `form-submit-popup-crossorigin.sub.html.ini` 後重跑 4 / 4 checks）。
- **第 3 段（2026-12-09）**：
  - 實作期依 WPT 補齊 2 處 HTML 規範細節：`resolve_form_action` 中 submitter 的空 `formaction=""` 覆蓋 `<form action>` 並解析為文件 URL（`form-submit-action.html` 轉 10 / 10 全過）；`serialize_urlencoded` 與 `serialize_text_plain` 依「converting an entry list to a list of name-value pairs」正規化 `File.name` 換行為 CRLF（`urlencoded2.window.js` 與 `text-plain.window.js` 各多過 3 項，皆達 51 / 62，僅剩 11 項 `DataTransfer` 缺口）。
  - 新納管 **30 檔**：`fetch/origin/`（`assorted.window.js`，43 / 43 通過）、28 份 `form-submission-0/`（連同前兩段共 32 / 39 檔：25 檔 100% 通過 + 7 檔高速部分通過；排除依賴 per-target 排隊的 `form-double-submit-multiple-targets.html` 與 6 份依賴 `<frame>`／`DataTransfer`／constraint validation 等未實作功能的檔案）與 `form-submission-target/form-target-iframe.html`（其餘 7 檔依賴 `BroadcastChannel`）。
  - 解除 **8 份**原 `disabled` 測試（7.55 s 全數跑完、0 逾時；6 檔 100% 通過刪除 `.ini`，`form-{get,post}-blank.https.html` 各 10 / 12 通過僅剩既有跨站 redirect 鏈 `SameSite=Strict` 限制），並更新 3 份 `form-*-during-pageshow.html.ini` 的 `disabled:` 說明為缺少 `pageshow`。
  - 全站掃描既有 enrolled 套件（`cookies/samesite/`、`navigation-timing/`、`html/semantics/forms/`、`hr-time/`、`html/browsers/history/`、`navigating-across-documents/`、`fetch/api/`、`html/cross-origin-opener-policy/`、`html/cross-origin-embedder-policy/` 共 1,349 檔），額外收斂 **10 檔** `UNEXPECTED-OK/PASS`（刪除 7 份 COOP `iframe-popup-*.https.html.ini` 共 35 variants、`navigation-in-onload.html.ini`、`scripted_form_submit_assign_during_load.html.ini`，更新 `setcookie-navigation.https.html.ini`）。
  - 第 3 段合計 **刪除 15 份** `.ini`、**更新 6 份** `.ini`（+24 / -383 行）、**新增 7 份** `form-submission-0/` `.ini`（+98 行，淨減 261 行，0 條新增 `if os ==`）。
  - 最終乾淨重跑全部新增與變動測項：**839 checks（732 subtests、107 tests），0 unexpected results**（21.22 s，含 1 項 Windows `xhr/formdata/append.any.worker.html` 已知時鐘間歇）。
- **三段 WPT 合計**：累計刪除 **48 份** `.ini` 檔、淨減超過 **1,200 行**既有 metadata。

### Merge 後跟進事項

- 因本 RFC 新增 `GcObject` 型別（`dom::FormData`、`dom::FormDataEntry`、`FormDataEventData`、`SubmitEventData`）與 `FormAssociation` 的 `Member` 欄位，`--ff-only` merge 回 `main` 後請於 GitHub Actions 手動觸發 **`gc.yml`** 並於本機執行 `cargo clean`。

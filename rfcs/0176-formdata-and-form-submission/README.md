# RFC 0176：`FormData` 與 HTML `<form>` 送出

- 開始日期：2026-12-08
- 狀態：✅ 已完成：2026-12-09
- 細節：無
- 進度：`progress.md`

## 摘要

實作 WHATWG XMLHttpRequest 規範的 `FormData`、HTML 規範的 `FormDataEvent`／`SubmitEvent` 與 `<form>` 送出（`GET`／`POST`、`application/x-www-form-urlencoded`、`multipart/form-data`、`text/plain`、`accept-charset`、`rel="noreferrer"`／`noopener`／`opener`、`SandboxFlags::FORMS`、planned navigation、送出按鈕 activation 與 `<input>` Enter implicit submission），並將 `FormData` 接入 Fetch 的 `BodyInit` 與 `Request`/`Response` 的 `formData()`。設計上直接重用 [RFC 0170](../0170-encoding-api-and-url-encoding/README.md) 的 `dom::encoding`（`output_encoding`、`encode_html`）、[RFC 0172](../0172-referrer-policy/README.md) 的 `site::ReferrerPolicy`（`BeginNavigation`／`OpenUrl`／`CreateNewWindow` 的 `referrer_policy` 與 `noreferrer`）、既有的 `dom::Blob`（已內建 `FileInfo`）、`dom_js::pairs` 與 `getrandom`；僅對 JS 暴露（不擴充 `dom_wasm` WIT）、全程純 safe Rust（零新增 `unsafe`）、不修改 `Cargo.lock`，亦不碰觸 `crates/dom_api/src/history.rs`、`location.rs`、[RFC 0174](../0174-dom-small-costs/README.md) 的 DOM 熱點與 [RFC 0175](../0175-offscreen-canvas/README.md) 的 Canvas／Layout／CSS 模組。全案分三階段獨立落地。

## 動機

machopo 在 [RFC 0023](../0023-forms/README.md) 補齊了表單元素與 form owner／控制項狀態，在 [RFC 0027](../0027-fetch/README.md) 實作了 `fetch()`，在 [RFC 0028](../0028-html-window-batch-2/README.md) 實作了 `Blob`（與後續的 `File`），但 `FormData` 與 `<form>` 送出仍完全缺席：

1. **真實網頁與後續 Web API 相依**：
   - 真實網站的搜尋列、登入／表單提交與 `fetch(url, { method: "POST", body: new FormData(form) })` 皆仰賴 `FormData` 與 `<form>` 送出。
   - 後續的 `XMLHttpRequest` RFC 亦將直接重用本 RFC 的 `FormData` 與 `multipart/form-data` 序列化器。
2. **大量完整 WPT 與既有已納管 `.ini` 直接等待本功能**：
   - 完整 WPT `encoding/legacy-mb-{japanese,korean,tchinese}/` 的 `encode-form` 測項全部透過 `method="GET"`、預設 `application/x-www-form-urlencoded`、`form.acceptCharset`、`form.target = iframe.id` 與 `form.submit()` 驗證表單輸出編碼（`legacy-mb-schinese` 原本即無 `encode-form` 檔）。
   - `xhr/formdata/` 的純 `FormData` 測項（不依賴 `XMLHttpRequest`）與 `html/semantics/forms/` 的 `form-submission-0/`、`form-submission-target/` 尚未納管；已納管的 `html/semantics/forms/` 中有多份 `the-button-element/`、`the-form-element/`、`the-input-element/` 測項因缺表單送出而 `disabled` 或 `TIMEOUT`。
   - 既有已納管 `tests/wpt/metadata/` 中，`fetch/`（含頂層 `new FormData()` 導致全檔 `ERROR` 的 `request-init-002`、`response-init-002`、`response-consume.html`）、`FileAPI/file/send-file-formdata*.any.js.ini`、`url/urlencoded-parser.any.js.ini`、`url/urlsearchparams-constructor.any.js.ini`、`workers/Worker-formdata.any.js.ini`、`workers/semantics/interface-objects/`、`navigating-across-documents/`、`cookies/samesite/`、`html/cross-origin-opener-policy/`、`html/browsers/sandboxing/sandbox-disallow-forms.html.ini`、`navigation-timing/navigation-type-post-backforward.html.ini` 與 `dom/events/Event-dispatch-single-activation-behavior.html.ini` 皆受阻於此。
3. **底層基礎設施已高度就緒**：
   - [crates/dom/src/encoding.rs](../../crates/dom/src/encoding.rs) 已提供 `output_encoding` 與 HTML 錯誤模式 `encode_html`（含 ISO-2022-JP 狀態回歸與 UTF-8 零配置快路徑）。
   - [crates/dom/src/blob.rs](../../crates/dom/src/blob.rs) 與 [crates/dom_api/src/file_reader.rs](../../crates/dom_api/src/file_reader.rs) 已支援 `File`（與 `Blob` 共用 GC 型別，持 `Arc<[u8]>` 與 `FileInfo { name, last_modified }`）。
   - [crates/dom/src/form.rs](../../crates/dom/src/form.rs)、[crates/dom/src/form_state.rs](../../crates/dom/src/form_state.rs)、[crates/dom/src/input.rs](../../crates/dom/src/input.rs)、[crates/dom/src/select.rs](../../crates/dom/src/select.rs)、[crates/dom/src/text_control.rs](../../crates/dom/src/text_control.rs) 與 [crates/dom/src/directionality.rs](../../crates/dom/src/directionality.rs) 已備齊 `form_listed_elements`、`is_disabled_form_control`、`is_submit_button`、`default_button`、`directionality`；[crates/dom_api/src/interfaces.rs](../../crates/dom_api/src/interfaces.rs) 亦已接上 `onsubmit`／`onformdata` handler 與表單屬性 reflection。
   - [crates/net/src/url_loader.rs](../../crates/net/src/url_loader.rs) 已實作 `301`/`302` `POST`→`GET`、`303`→`GET`（清空 body 與 `content-type` 等 body header）與 `307`/`308` 保留；[crates/net/src/http_cache/transaction.rs](../../crates/net/src/http_cache/transaction.rs) 已略過 `POST` 並於成功回應時作廢同 URL 快取；[crates/net/src/cookies/cookie_jar.rs](../../crates/net/src/cookies/cookie_jar.rs) 已區分 `POST` 的 `SameSiteLaxMethodUnsafe`；[crates/net/src/sec_fetch.rs](../../crates/net/src/sec_fetch.rs) 與 [crates/net/src/http.rs](../../crates/net/src/http.rs) 已支援 `Sec-Fetch-Mode: navigate`、`Sec-Fetch-User` 與空 `POST` 的 `Content-Length: 0`。
4. **並行開發隔離**：
   - 與軌道 B（[RFC 0175](../0175-offscreen-canvas/README.md) 與 CSS／Layout／Graphics）及 [RFC 0174](../0174-dom-small-costs/README.md)（`DocumentData` origin 儲存結構、live `HTMLCollection`/`NodeList` cache、`querySelector`、`input.value` getter 字串表示、`location.rs`、`history.rs`）維持明確檔案邊界。

**目標**：

- 在 `Window`、`DedicatedWorker` 與 `SharedWorker`（僅 JS）提供符合規範的 `FormData`（含 `new FormData(form?, submitter?)`、pair iterable、`File` 物件身分一致性與 GC 追蹤），並在 `Window` 提供 `FormDataEvent` 與 `SubmitEvent`。
- 實作 HTML「construct the entry list」、三種表單序列化器（`application/x-www-form-urlencoded`、`multipart/form-data`、`text/plain`）與 Fetch `Body` 整合（`BodyInit` 支援 `FormData`、`Request.prototype.formData()`、`Response.prototype.formData()`）。
- 實作完整 HTML `<form>` 送出流程：`submit()`、`requestSubmit(submitter?)`、送出按鈕 click activation（含 `<input type=image>` 座標）、`<input>` Enter implicit submission、`accept-charset` 挑選編碼、`SandboxFlags::FORMS`（`allow-forms`）封鎖、`rel="noreferrer"`／`noopener`／`opener`、`target` 解析（local／remote frame／`_blank`／具名新視窗）與 planned navigation。
- 補齊跨行程 HTTP `POST` 導覽管線（`BeginNavigationKind::To` 與 `CreateNewWindow`）、Browser 端安全驗證（零未註明 panic）、`NavigationController` 4 MiB 重送機制與 `RequestMode::Navigate` 非 `GET`/`HEAD` 請求的 `Origin` header（含 `ReferrerPolicy` 遮罩與跨源 redirect tainting）。
- 維持零新增 `unsafe`、不修改 `Cargo.lock`（沿用既有 `encoding_rs`、`url`、`getrandom`），且不修改 [crates/dom_api/src/history.rs](../../crates/dom_api/src/history.rs) 與 [crates/dom_api/src/location.rs](../../crates/dom_api/src/location.rs)。

**不在範圍內**（決定 `SCOPE-A`）：

- **`FileList`、`HTMLInputElement.files` 與 `DataTransfer`**：待後續檔案選取／剪貼簿 RFC 處理；本 RFC 僅依 HTML 規範對無選取檔案的 `<input type=file>` 補上空 `File([], "", { type: "application/octet-stream" })`（因此 `FileAPI/file/send-file-form*.html` 與 `enctypes-helper.js` 的 normal-form `File` 上傳分支維持預期失敗，`send-file-formdata*.any.js` 與 `formdata` event 分支則在本 RFC 範圍內）。
- **Constraint validation**：不含 `ValidityState`、`checkValidity()`、`reportValidity()`、`setCustomValidity()` 與 `:valid`/`:invalid` pseudo-class；`requestSubmit()` 保留日後接入驗證的 hook。
- **`method="dialog"` 與 `HTMLDialogElement`**：`<dialog>` 尚未實作對應行為與關閉回傳值。
- **Form-associated custom elements（`ElementInternals`）**：`attachInternals()` 與 `setFormValue()` 尚未實作。
- **`ReadableStream` streaming upload 與分段 `EncodedFormData`**：machopo 尚無 Streams API 與磁碟 `Blob`，沿用既有整塊 `Arc<[u8]>` body 模型。
- **`dom_wasm` 的 WIT 擴充**：僅對 JS 暴露（決定 `3A`）。
- **HTTP cache 快取 `POST` 回應**：維持 `docs/limitations.md` 既有「不存 `POST` 回應」限制。

**要解決的 `docs/limitations.md` 限制**：

- 「捲動和文字編輯」（或文字編輯條目）：移除 `<input>` 按 Enter 只 commit `change`、不送出表單的限制。
- 「Bindings 和 DOM API」：
  - 表單元素條目移除「表單送出」缺失（保留 constraint validation、`valueAsDate`、invoker command、popover 等）。
  - 表單控制項行為條目移除「送出按鈕的 activation 什麼都不做」。
  - `fetch()` 條目移除「`Request` 和 `Response` 沒有 `formData()`」與「body 沒有 `FormData`」（保留沒有 `XMLHttpRequest`、`body` 與 `ReadableStream`）。
- 「iframe 和 `sandbox`」：移除 `allow-forms`（表單送出）尚未實作的敘述。

## 設計概要

對網頁作者而言：

- 在 `Window`、`DedicatedWorker` 與 `SharedWorker` 中皆可建立與操作 `FormData`，並與 `fetch()`、`Request`、`Response`、`URLSearchParams` 互通：
  ```js
  const fd = new FormData(form, submitButton); // 同步觸發 bubbles 的 formdata 事件
  fd.append("avatar", blob, "icon.png");       // 轉成單一 File 物件並保住 === 身分
  for (const [key, value] of fd) { /* ... */ }

  const res = await fetch("/upload", { method: "POST", body: fd });
  const parsed = await res.formData();         // 支援 multipart/form-data 與 urlencoded
  const query = new URLSearchParams(fd);
  ```
- `<form>` 可透過 `form.submit()`、`form.requestSubmit(submitter?)`、點擊 `<button type="submit">`／`<input type="submit">`／`<input type="image">` 或於 `<input>` 按下 Enter 送出：
  - `GET` 依 `accept-charset`（無有效編碼時回退文件編碼的 `output_encoding`）以 `application/x-www-form-urlencoded` 編碼並覆寫 action URL query（無法表示字元輸出 `%26%23<dec>%3B`）。
  - `POST` 依 `enctype`／`formenctype`（`application/x-www-form-urlencoded`、`multipart/form-data`、`text/plain`）編碼 body 與 `Content-Type`，經由 Browser 發起 `POST` 導覽並由 `net` 附掛正確的 `Origin`、`Referer`、`Sec-Fetch-*` 與 `SameSite` cookie。
  - 尊重 `sandbox` 的 `allow-forms`、`rel="noreferrer"`／`noopener`／`opener`、`target`／`formtarget`（含 `<base target>`、跨 process remote frame、`_blank` 與具名新視窗），並以 planned navigation 確保同一 `<form>` 的後續送出覆寫先前尚未執行的排程導覽。

## 詳細設計

### 1. 第 1 段：`FormData`、`FormDataEvent`、序列化器與 `fetch` Body

#### 1.1 `dom::FormData` 與 `dom::FormDataEntry`（決定 `1A`）
- 新增 `crates/dom/src/form_data.rs`（對應 Blink `core/html/forms/form_data.h`），定義兩個 `#[derive(GcObject)]` 型別：
  - `FormData`：`entries: Member<HeapVector<FormDataEntry>>`、`wrapper: JsEdge`。
  - `FormDataEntry`：`name: LocalExternal<DomString>`、`text: LocalExternal<Option<DomString>>`、`file: Member<Blob>`（`file` 為 `Some` 時代表 `File` entry，否則讀 `text`）。
- 沿用 [crates/dom/src/blob.rs](../../crates/dom/src/blob.rs) 的 `dom::Blob`（含 `FileInfo { name, last_modified }`）：
  - **建立 entry（「create an entry」）**：
    - `USVString` 值直接保存字串（`FormData.append`／`set` 與 HTML「construct the entry list」皆**不做**換行正規化；換行 CRLF 正規化僅發生於三個序列化階段）。
    - 非 `File` 的 `Blob`：配置新的 `Gc<Blob>`（共享 `Arc<[u8]>`，保留 `type_`，`FileInfo { name: filename.unwrap_or("blob"), last_modified: now_as_blink_time }`）。
    - 已是 `File` 且**未提供** `filename`：直接保存原 `Gc<Blob>`，確保 `fd.get(k) === file`、`fd.getAll(k)[0] === file` 與 iterator 皆回傳同一 JS wrapper。
    - 已是 `File` 且**提供** `filename`：配置新的 `Gc<Blob>`（共享 `Arc<[u8]>`，保留原 `type_` 與 `last_modified`，僅替換 `name` 為 `filename`）。
- **`FormDataEvent` 資料**（[crates/dom/src/event.rs](../../crates/dom/src/event.rs)）：新增 `FormDataEventData { form_data: Member<FormData> }`（掛於 `Event::data`），不增加一般 `Event` 大小。
- **`FormAssociation` 狀態**（[crates/dom/src/form.rs](../../crates/dom/src/form.rs)）：新增 `constructing_entry_list: Cell<bool>`（第 2 段再補 `firing_submission_events` 與 planned navigation generation）。

#### 1.2 Binding 與宣告表（決定 `2A`、`3A`）
- 擴充 [crates/dom_api_macros/src/lib.rs](../../crates/dom_api_macros/src/lib.rs) 與 `crates/dom_js`，允許 `#[calls_script]` 標記於 `constructor`（對齊既有 `#[calls_script] method` 的 `ScriptHost` 路徑，在 `Dom::mutate` 外派發 `formdata` event，並更新 `dom_api_macros` 錯誤訊息單元測試）。
- 在 [crates/dom/dictionary_members.txt](../../crates/dom/dictionary_members.txt) 按字典序加入 `formData`（`FormDataEventInit` 的 required 成員；第 2 段再加入 `submitter`）。
- 在 [crates/dom_api/src/interfaces.rs](../../crates/dom_api/src/interfaces.rs) 獨立區塊追加（僅對 JS 暴露，不擴充 `dom_wasm` WIT）：
  - `#[exposed(Window, Worker)] interface FormData [type = dom::FormData]`：
    - `#[calls_script] constructor(form?, submitter?)`：`form` 省略或 `undefined` 回傳空 `FormData`，`null` 或非 HTML `<form>`（含 worker 環境）丟 `TypeError`；`submitter` 省略或 `null`/`undefined` 為無，非 `HTMLElement` 或非 submit button 丟 `TypeError`，form owner 非 `form` 丟 `NotFoundError`。
    - `append(name, value)` / `append(name, blobValue, filename?)` 與 `set(name, value)` / `set(name, blobValue, filename?)`（依 WebIDL overload 解析：3 個參數時第 2 參數非 `Blob` 必須丟 `TypeError`；`USVString` 將 lone surrogate 轉為 `U+FFFD`）。
    - `delete(name)`、`get(name) -> Option<FormDataEntryValue>`、`getAll(name) -> sequence<FormDataEntryValue>`、`has(name) -> bool`。
    - `#[pairs] method iterableEntry(index: u32)`：重用 [crates/dom_js/src/pairs.rs](../../crates/dom_js/src/pairs.rs) 提供 `entries()`、`keys()`、`values()`、`forEach()` 與 `[Symbol.iterator]`；`new URLSearchParams(formData)` 透過 [crates/dom_js/src/front.rs](../../crates/dom_js/src/front.rs) 的 `string_pairs` iterator 路徑自動支援。
  - `#[exposed(Window)] interface FormDataEvent : Event`：`constructor(type, eventInitDict)`（`required FormData formData`）與 readonly attribute `formData: FormData`。
- `Request` 與 `Response` 各自補上 `method formData() -> Promise<FormData>`。

#### 1.3 HTML「construct the entry list」
- 檢查 `form` 的 `constructing_entry_list`：若為 `true` 回傳 `None`（`new FormData(form)` 轉丟 `InvalidStateError`；第 2 段的 `<form>` 送出則靜默中止）。
- 設 `constructing_entry_list = true`，依 tree order 走訪 `form_listed_elements(form)`（**包含** `<input type=image>`）：
  - 跳過非 submittable 元素（僅 `button`、`input`、`object`、`select`、`textarea`）、具 `<datalist>` 祖先者、`is_disabled_form_control` 者，以及非 `submitter` 的 button（`<button>`、`<input type=submit/reset/button/image>`）。
  - 跳過未 checked 的 `checkbox`/`radio` 與 `<object>`（無 plugin）。
  - `<input type=image>`（且為 `submitter`）：輸出 `(name + ".x" 或 "x", x)` 與 `(name + ".y" 或 "y", y)`（即使 `name` 為空亦輸出 `"x"`／`"y"`；`new FormData` 呼叫時座標為 `(0, 0)`）。
  - 其餘控制項若無 `name` 或 `name` 為空則跳過。
  - `<input type=hidden>` 且 `name` 不分大小寫為 `"_charset_"`：值無條件為 `output_encoding(encoding).name()`（無視 `value` 屬性，`new FormData` 預設 `"UTF-8"`）。
  - `<select>`：為每個已選取且非 disabled 的 `<option>` 輸出 `(name, option_value)`。
  - `<input type=checkbox/radio>`：輸出 `(name, input_value)`（無 `value` 屬性時為 `"on"`）。
  - `<input type=file>`：無選取檔案時輸出 `(name, File([], "", { type: "application/octet-stream" }))`。
  - `<textarea>`／其餘 `<input>`／`<button>`：輸出 `(name, value)`（不於建構期做換行正規化；換行轉 CRLF 統一於序列化階段執行）。
  - 具非空 `dirname` 屬性之適用控制項：依 `cx.directionality(element)` 附加 `(dirname, "ltr" | "rtl")`。
- 建立獨立的暫存 `FormData` 包裝該 entry list，同步於 `form` 派發 trusted、bubbling、non-cancelable、non-composed 的 `FormDataEvent("formdata", { formData })`，派發後一律重設 `constructing_entry_list = false`，並**複製** `event.formData` 的 entry list 回傳（確保 `event.formData !== returnedFormData`，同時保留 listener 的增刪修改）。

#### 1.4 三種序列化器與 `multipart/form-data` 解析器（決定 `4A`）
- 新增純 safe Rust 模組（`crates/dom_api/src/form_data.rs`），不新增任何第三方 crate：
  - **`application/x-www-form-urlencoded` 序列化**（供 `GET`／`POST` 與表單測試共用）：
    - 先以 `dom::encoding::output_encoding(encoding)` 映射，對每筆 `(name, value)`（`File` 取 `file.name`）先正規化 CRLF、呼叫 `dom::encoding::encode_html`（不可表示字元轉為 `&#<dec>;`，`ISO-2022-JP` 自動回歸 ASCII），再以 URL Standard §5.2 byte serializer 編碼（`0x20` → `+`，`* - . 0-9 A-Z _ a-z` 原樣輸出，其餘含 `&`／`#`／`;`／`%`／`0x1B` 一律大寫 `%XX`），以 `=` 與 `&` 串接。
  - **`multipart/form-data` 序列化**（RFC 7578 + WHATWG HTML）：
    - Boundary 產生比照 Blink `FormDataEncoder::GenerateUniqueBoundaryString`：固定前綴 **`----WebKitFormBoundary`** 加上以既有 `getrandom::fill`（[crates/dom_api/src/crypto.rs](../../crates/dom_api/src/crypto.rs)）取得的 16 bytes 經 `& 0x3F` 映射至 64 字元安全 ASCII 英數字表（**不掃描 body**）。
    - 空 `FormData` 序列化為 `--<boundary>--\r\n`。
    - 非空每筆 part：`name` 先正規化 CRLF、以 `encode_html` 編碼後將 `0x0A`／`0x0D`／`0x22` 轉為 `%0A`／`%0D`／`%22`；字串 `value` 先正規化 CRLF 再以 `encode_html` 編碼；`File` 的 `filename` **不做** CRLF 正規化、以 `encode_html` 編碼後將 `0x0A`／`0x0D`／`0x22` 轉為 `%0A`／`%0D`／`%22`，`Content-Type` 為 `file.type_`（空則 `application/octet-stream`），body 輸出原始 bytes。
  - **`text/plain` 序列化**：每筆 `(name, value)`（`File` 取 `file.name`）先正規化 CRLF、以 `encode_html` 編碼、輸出 `<name>=<value>\r\n`（不做 percent-encode；與 `application/x-www-form-urlencoded` 相同，依 HTML「converting an entry list to a list of name-value pairs」將 `File.name` 一併正規化換行為 CRLF，`multipart/form-data` 的 `filename` 則維持不正規化）。
  - **`Request.prototype.formData()` 與 `Response.prototype.formData()` 解析**（沿用 [crates/dom_api/src/body.rs](../../crates/dom_api/src/body.rs) 立即解析並回傳 resolved／rejected `Promise<FormData>`）：
    - 解析 `Content-Type` essence 與參數：
      - `application/x-www-form-urlencoded`：以 `url::form_urlencoded::parse` 解碼成 `FormData`（空 body 回傳空 `FormData`）。
      - `multipart/form-data`：提取 `boundary` 參數（支援 quoted-string 與 unquoted token；缺 `boundary` 或為空則 reject `TypeError`），以嚴格 RFC 7578 狀態機解析（支援 transport padding 與 epilogue；拒絕空 body、非法換行、殘缺 dashes／boundary 等格式錯誤並 reject `TypeError`）；non-file part 一律 UTF-8 without BOM 解碼（**保留 `\uFEFF`**）且忽略 part `Content-Type` 的 `charset`；file part 建立 `File`（`name` 取 `filename`，`type` 取 part `Content-Type`，缺省為 `"text/plain"`）。
      - 其他或缺失 `Content-Type`：reject `TypeError`。

#### 1.5 Fetch `Body` 整合（決定 `5A`）
- [crates/dom_api/src/typed.rs](../../crates/dom_api/src/typed.rs) 的 `BodyArg` 與 [crates/dom_js/src/front.rs](../../crates/dom_js/src/front.rs) 的 `body_of` 新增 `BodyArg::FormData(N)`。
- [crates/dom_api/src/body.rs](../../crates/dom_api/src/body.rs) 的 `extract` 於建構 `Request`／`Response` 當下立即以 UTF-8 執行 `multipart/form-data` 序列化，回傳 `(Arc<[u8]>, Some(format!("multipart/form-data; boundary={boundary}")))`（複用既有 `RequestData.body`／`ResponseData.body` 與 `Content-Type` 不覆寫呼叫者自訂值的規則）。
- 後續對原 `FormData` 的修改不影響已建構的 `Request`／`Response`；因 bytes 已在建構當下快照至 `Arc<[u8]>`，`Request`/`Response`/clone/move 在 GC 後仍保有完整 body。

### 2. 第 2 段：HTML `<form>` `GET` 送出、`SubmitEvent`、planned navigation 與 `encode-form`

- 新增 `#[exposed(Window)] interface SubmitEvent : Event`（`submitter: Option<HTMLElement>`，並於 [crates/dom/dictionary_members.txt](../../crates/dom/dictionary_members.txt) 補入 `submitter`）。
- 在 `HTMLFormElement` 新增 `submit()` 與 `requestSubmit(submitter?)`（`submitter` 驗證先於 disconnected／sandbox 檢查；`requestSubmit` 派發 cancelable 的 `SubmitEvent("submit", { submitter, bubbles: true, cancelable: true, composed: true })`，`submit()` 略過 `submit` 事件但仍執行 `construct the entry list` 與 `formdata` 事件）。
- 依 HTML「form submission algorithm」實作：
  - `cannot navigate`／`SandboxFlags::FORMS`（`allow-forms`）檢查與 `firing submission events` 防重入。
  - `pick an encoding for a form`（解析 `accept-charset` ASCII 空白分隔清單，以 `encoding_rs::Encoding::for_label` 取第一個合法編碼並套用 `output_encoding`；無則回退文件編碼的 `output_encoding`）。
  - 解析 `action`/`formaction`（submitter 具 `formaction=""` 時覆蓋 `<form action>` 並解析為文件 URL，不退回 `form[action]`；非空時透過 `Cx::resolve_url` 套用文件編碼）、`method`/`formmethod`、`enctype`/`formenctype`、`target`/`formtarget`（回退 `<base target>`，重用 [crates/dom_api/src/hyperlink.rs](../../crates/dom_api/src/hyperlink.rs) 的 `chosen`、`link_noreferrer`、`link_noopener`）。
  - `GET` 導覽（`mutate action URL`，保留 `#fragment` 與空 `?`）與 `replace` 判斷（依 `form` 所屬 `document` 是否 completely loaded，initial `about:blank` 亦替換）。
  - **planned navigation**：於 `FormAssociation` 以 `LocalExternal<Cell<Option<Box<PlannedFormNavigation>>>>`、monotonic generation counter 與 GC 追蹤的目標 `Member` 透過 `ElementTaskKind::FormNavigation(u64)` 排程；同一 `<form>` 的後續送出覆寫先前尚未執行的 task（不影響其他 `<form>`），**不修改** [crates/dom_api/src/history.rs](../../crates/dom_api/src/history.rs) 與 [crates/dom_api/src/location.rs](../../crates/dom_api/src/location.rs)。
- 互動入口：
  - [crates/dom_api/src/activation.rs](../../crates/dom_api/src/activation.rs) 補上 submit／image button click 送出（`dom::InputType::selected_coordinate: Cell<[i32; 2]>` 記錄點擊座標，合成點擊與 `requestSubmit` 為 `(0, 0)`，結束後重設）。
  - [crates/dom_api/src/editing.rs](../../crates/dom_api/src/editing.rs) 補上 `<input>` 按 Enter 的 implicit submission（含 `email`、`number`、`date`、`month`、`week`、`time`、`datetime-local` 7 種 `selection_applies == false` 型別）。

### 3. 第 3 段：跨行程 HTTP `POST` 導覽管線、`NavigationController` 與 `Origin` header

- **`crates/protocol`**（[network.rs](../../crates/protocol/src/network.rs)、[renderer.rs](../../crates/protocol/src/renderer.rs)）：定義 `PostData { content_type: String, body: BigBuffer }`、`MAX_FORM_POST_BODY_BYTES = 64 MiB`、`MAX_FORM_POST_CONTENT_TYPE_BYTES = 256`、`PostData::check()` 與 `PostData::check_for_url()`（僅允許三種 HTML 表單 MIME 與 `http://`/`https://` URL，拒絕控制字元、超長 header 與非法 multipart boundary，boundary 限 1–70 bytes ASCII 英數字或 `-`），以 `post_data: Option<PostData>` 掛於 `BeginNavigationKind::To` 與 `RendererHostMsg::CreateNewWindow`（不動僅供連結快捷鍵使用的 `OpenUrl`）。
- **`crates/dom`／`crates/dom_api`／`crates/dom_js`／`crates/renderer`**（[dom/src/form.rs](../../crates/dom/src/form.rs)、[dom/src/frame.rs](../../crates/dom/src/frame.rs)、[forms.rs](../../crates/dom_api/src/forms.rs)、[frame.rs](../../crates/dom_api/src/frame.rs)、[frame_ops.rs](../../crates/dom_api/src/frame_ops.rs)、[documents.rs](../../crates/renderer/src/render_thread/documents.rs)）：維持 `FrameNavigation::To` 不動、新增 `FrameNavigation::Post { url, replace, content_type, body }`（不走同文件 `#fragment` 短路）；跨 process remote `POST` 由 `forms::run_planned_navigation` 直呼 `ScriptHost::navigate_remote_post`／`FrameClient::navigate_remote_post`；新視窗經 `WindowOpen`／`NewWindowAsked` 攜帶 `post_data`（強制升級 `noopener` 時由 Browser 直接 `navigate_opened`）；維持 `history.rs` 與 `location.rs` 零修改。
- **`crates/browser`**（[bad_message.rs](../../crates/browser/src/bad_message.rs)、[web_contents.rs](../../crates/browser/src/web_contents.rs)、[navigation_request.rs](../../crates/browser/src/navigation_request.rs)、[navigation_controller.rs](../../crates/browser/src/navigation_controller.rs)、[render_process_host.rs](../../crates/browser/src/render_process_host.rs)）：
  - `begin_renderer_navigation` 與 `create_new_window` 入口一律檢查 `PostData::check_for_url`，不合法立即以 `BadMessageReason::InvalidPostData` 終止 renderer（零未註明 panic）。
  - `NewWindowAsked`、`Asked`、`NewWindowParams`、`OpenUrlParams`、`NavigationRequest`、`CommittedDocument` 攜帶 `post_data`（並將 `HeldCommit::{Page,Blob}` 裝箱維持 72 B）；`start_navigation` 設定 `method = "POST"`、`content-type` header 與 `body`。
  - `on_navigation_redirected` 於 `!redirect.new_method.eq_ignore_ascii_case("POST")`（`301`/`302`/`303` 轉 `GET`）時清除 `is_post`、`post_data` 與 `post_initiator`；`307`/`308` 則保留。
  - `FrameNavigationEntry` 記錄 `is_post`、`post_data`（單筆上限 `MAX_HISTORY_POST_BODY_BYTES = 4 MiB`，超過即捨棄並於重送時降級為 `GET`）與 `post_initiator`（供重送計算 `Origin`），同文件導覽（`did_commit_same_document`）沿用，`Reload`／`ReloadBypassingCache`／`BackForward` 若有保存即重送 `POST`。
- **`crates/net`**（[cors.rs](../../crates/net/src/cors.rs)、[url_loader.rs](../../crates/net/src/url_loader.rs)）：抽出共用 `append_non_cors_origin` 供 `Cors::add_origin` 與 `RequestMode::Navigate` 非 `GET`/`HEAD` 共用，並抽出 `is_redirect_tainted_origin` 與 `embedder_policy_allows_credentials` 共用；依 `trusted.initiator`（回退 `request.initiator`、`"null"`）每 hop 套用 `ReferrerPolicy` 遮罩與跨源 redirect tainting。

### 測試

- **單元與整合測試**：
  - `dom`：`FormData`／`FormDataEntry` GC 存活與 `File` `Member<Blob>` 追蹤、entry 增刪改順序。
  - `dom_api` / `dom_api_macros` / `dom_js`：`#[calls_script] constructor`、`new FormData(form?, submitter?)` 參數檢查與重入 `InvalidStateError`、`formdata` 事件複製語意、`File` `===` 身分與改名保留 `lastModified`、3 參數 overload 拒絕非 `Blob`、`iterable`／`forEach`／`new URLSearchParams(fd)`、三種序列化器（含 `Shift_JIS`/`EUC-JP`/`ISO-2022-JP`/`EUC-KR`/`Big5`/`GB18030` 與 `name`/`filename` `%0D`/`%0A`/`%22` 跳脫）、`multipart/form-data` parser 合法與非法邊界、`Request`/`Response.formData()` 與 snapshot 語意。
  - 第 2 段：`SubmitEvent`、`submit()` vs `requestSubmit()`、`<input type=image>` `.x`/`.y`、Enter implicit submission、`accept-charset`、`SandboxFlags::FORMS`、`rel="noreferrer"`、planned navigation 取代順序。
  - 第 3 段：`browser` / `net`：`POST` 導覽（同 frame、子 iframe、remote frame、`_blank`/`noopener`/`noreferrer`）、`301`/`302`/`303` POST→GET 與 `307`/`308` 保留、`Navigate` `POST` `Origin` header（含 `no-referrer`／降級／跨源 redirect → `null`）、惡意 renderer 送超限 body 或非法 `Content-Type` 觸發 `BadMessage` 不 panic。
- **WPT**：
  - 第 1 段：`xhr/formdata/`、`fetch/` 相關既有 `.ini`、`FileAPI/file/send-file-formdata*.any.js`、`url/urlencoded-parser.any.js`、`url/urlsearchparams-constructor.any.js`、`workers/Worker-formdata.any.js`、`workers/semantics/interface-objects/`。
  - 第 2 段：`encoding/legacy-mb-{japanese,korean,tchinese}/` 全部 `encode-form`、`html/semantics/forms/` 既有因無送出而 `disabled`/`TIMEOUT` 的 `.ini`、`sandbox-disallow-forms.html`、`replace-before-load/form-*`、`Event-dispatch-single-activation-behavior.html`。
  - 第 3 段：`html/semantics/forms/form-submission-0/`、`form-submission-target/`、`cookies/samesite/form-*`、`html/cross-origin-opener-policy/iframe-popup-*`、`navigation-timing/navigation-type-post-backforward.html`。
- **視窗示範與情境**：第 2／3 段於 `resources/demo.html`（`about:demo`）加入表單 `GET`/`POST` 送出示範與對應 `tests/scenarios/` 情境測試。
- **Mutation test 與靜態檢查**：每段建立對應 TOML spec 並執行 `python3 scripts/test.py mutate`（整份完成後刪除並記結果於 `progress.md`）；每段執行 `scripts/sanity.py`、`cargo fmt --check`（**不加 `--all`**）、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。因新增 GC 型別（`dom::FormData`、`dom::FormDataEntry`、`FormDataEventData`），merge 後於 Actions 手動觸發 `gc.yml`。

### 分階段

依決定 `S-A` 拆為三個獨立可驗收、可先行 `--ff-only` merge 回 `main` 的階段：

1. **第 1 段：`FormData`、`FormDataEvent`、entry list、三種序列化器與 `fetch` Body**
   - `dom::FormData`、`dom::FormDataEntry`、`FormDataEventData`、`constructing_entry_list`、`dictionary_members.txt`（`formData`）。
   - `dom_api_macros` 與 `dom_js` 支援 `#[calls_script] constructor`。
   - `FormData`（含 `new FormData(form?, submitter?)` 與 `#[pairs]` iterable）、`FormDataEvent`、`construct the entry list`。
   - `application/x-www-form-urlencoded`、`multipart/form-data`、`text/plain` 序列化器與 `Request`/`Response.formData()` 解析器。
   - `BodyArg::FormData` 立即 snapshot 序列化；收斂 `fetch/`、`FileAPI/file/send-file-formdata*`、`url/`、`workers/` 既有 `.ini` 並驗證 `xhr/formdata/`。
2. **第 2 段：`<form>` `GET` 送出、`SubmitEvent`、planned navigation 與 `encode-form`**
   - `SubmitEvent`、`dictionary_members.txt`（`submitter`）、`form.submit()`、`form.requestSubmit(submitter?)`。
   - HTML 表單送出主流程（`accept-charset`、`SandboxFlags::FORMS`、`rel="noreferrer"`／`noopener`／`opener`、`target`、local／remote／新視窗、`GET` `mutate action URL` 與 planned navigation）。
   - 送出按鈕 click activation（含 `<input type=image>` 座標）與 `<input>` Enter implicit submission。
   - 驗證並收斂 `encoding/` `encode-form` 與 `html/semantics/forms/`、`navigating-across-documents/`、`sandbox-disallow-forms.html` 等 `.ini`。
3. **第 3 段：跨行程 HTTP `POST` 導覽、`Origin` header、`NavigationController` 與收尾**
   - `protocol` `PostData` 與 `check()`／`check_for_url()` 貫穿 `BeginNavigationKind::To` 與 `CreateNewWindow`（不動 `OpenUrl`）。
   - `dom`／`dom_api`／`dom_js`／`renderer`／`browser` `POST` 導覽接線、`BadMessageReason::InvalidPostData` 驗證、redirect `new_method` 追蹤與 `NavigationController` 4 MiB 重送機制。
   - `net` 為 `RequestMode::Navigate` 非 `GET`/`HEAD` 附掛 `Origin` header（含 `ReferrerPolicy` 遮罩與跨源 redirect tainting）。
   - 收斂剩餘 WPT `.ini`、補上 `about:demo` 與情境測試、更新 `docs/limitations.md`、`docs/test-gaps.md` 與各 crate `README.md`。

## 缺點

- **新增 GC 型別**：`dom::FormData`、`dom::FormDataEntry`、`FormDataEventData` 與 `SubmitEventData` 進入 `elise` GC heap（merge 後需觸發 `gc.yml` 驗證）。
- **立即序列化成單一 `Arc<[u8]>`（決定 `5A`）**：建構含大型 `Blob` 的 `Request`/`Response` 時會多一次完整記憶體複製；待未來支援磁碟 `Blob` 或 streaming upload 時再升級為分段 `EncodedFormData`。
- **維持 `body.rs` 立即解析 Promise 模型**：與既有 `text()`／`json()`／`blob()` 一致，尚無 `ReadableStream` 串流消費。
- **排除 `DataTransfer`／`FileList` 與 constraint validation（決定 `SCOPE-A`）**：透過 `input.files` 模擬檔案上傳的 `send-file-form*.html` 與 `requestSubmit()` invalid 阻擋測項須待後續 RFC 補齊。

## 理由和其他做法

- **為什麼拆 3 段（`S-A`）而非 2 段（`S-B`）？**：第 1 段零改跨行程與網路層；第 2 段以最小改動立刻解鎖全量 WPT `encode-form`；第 3 段集中處理 `POST` IPC 安全邊界與 `Origin` header，避免單一 branch 過大且降低並行 rebase 衝突。
- **為什麼排除 `DataTransfer`/`FileList` 與 constraint validation（`SCOPE-A`）？**：`DataTransfer` 屬剪貼簿／拖放 API，constraint validation 涉及 `:valid`/`:invalid` style invalidation（與軌道 B 重疊）；兩者皆可獨立成後續 RFC，不拖慢 `FormData`、表單送出與 `XMLHttpRequest` 主線。
- **為什麼 `FormDataEntry` 持 `Member<Blob>`（`1A`）而非 `BlobData` 值副本（`1B`）？**：規範與 `xhr/formdata/set-blob.any.js` 要求 `get()`、`getAll()`、iterator 對同一筆 `File`（含由 `Blob` 轉出的單一 `File`）回傳嚴格相等（`===`）的物件，且 `Member<Blob>` 直接納入 GC trace。
- **為什麼擴充 `#[calls_script] constructor`（`2A`）而非手寫 V8 callback（`2B`）？**：維持宣告表為唯一事實來源，避免在 `dom_js` 散落特例建構子，且日後其他會同步觸發 script 的建構子可直接複用。
- **為什麼自寫序列化與 `multipart/form-data` 解析器（`4A`）而非引入第三方 crate（`4B`）？**：避免更動 `Cargo.lock`，且 WHATWG Fetch 的 `formData()` 錯誤拒絕條件與 non-file part 保留 BOM、忽略 part charset 規則需精確對齊規範。

## 先例

- **Chromium / Blink**：
  - `blink::FormData`（`third_party/blink/renderer/core/html/forms/form_data.h`）：Oilpan `GarbageCollected`，以 `HeapVector<Member<const Entry>>` 存放項目（對齊 `1A`）。
  - `blink::FormDataEncoder`（`third_party/blink/renderer/platform/network/form_data_encoder.cc`）：`GenerateUniqueBoundaryString` 使用 `----WebKitFormBoundary` + 16 碼安全亂數英數字（`& 0x3F` 查表、不掃描 body，對齊 `4A`）。
  - `blink::MultipartParser` 與 `FetchDataLoaderAsFormData`：自寫 RFC 7578 狀態機。
  - `blink::HTMLFormElement::Submit`／`FormSubmission` 與 `content::NavigationRequest`：區分 DOM 層 entry list 建構／planned navigation 與 Browser 端 `POST` 導覽請求。
- **Firefox / Gecko**：
  - 使用 `encoding_rs` 實作表單 HTML 錯誤模式輸出編碼，與 machopo 路線一致。
- **與 Chromium 刻意不同的地方**：
  - **底層編碼庫**：沿用 `encoding_rs` 而非 ICU（同 [RFC 0170](../0170-encoding-api-and-url-encoding/README.md)）。
  - **單一 `Arc<[u8]>` snapshot（`5A`）**：Blink `EncodedFormData` 以分段清單引用 `BlobDataHandle` 避免大檔複製；machopo 因無磁碟 `Blob` 與 `ReadableStream`，先於 `body::extract` 直接序列化為 `Arc<[u8]>`。
  - **`formData()` Promise 時機**：沿用 `body.rs` 既有立即解析回傳 resolved／rejected `Promise`（reaction 於下一個 microtask 執行）。
  - **`#[calls_script] constructor`（`2A`）**：因應 machopo 的 `Dom::mutate` 靜態借用邊界而設；Blink 無此借用鎖。
  - **`dom::Blob` 共用 `File`**：沿用既有以 `FileInfo` 區分 `Blob`／`File` 的單一 GC 型別。

## 已決定的事項

2026-12-08（使用者確認）：

1. **`S-A`（分 3 段實作）**：依序分第 1 段（`FormData`、`FormDataEvent`、entry list、三種序列化器與 `fetch` Body）、第 2 段（`<form>` `GET` 送出、`SubmitEvent`、planned navigation 與 `encode-form`）、第 3 段（跨行程 `POST` 導覽、`Origin` header、`NavigationController` 與收尾），每段可獨立 fast-forward merge 回 `main`。不選 `S-B`（將 `GET` 與 `POST` 合併為 2 段），以縮小審查與 rebase 風險並提早解鎖 `encode-form`。
2. **`SCOPE-A`（範圍邊界）**：排除 `FileList`/`HTMLInputElement.files`/`DataTransfer`、constraint validation、`method="dialog"`／`<dialog>` 與 form-associated custom elements；空 `<input type=file>` 依規範補空 `File("", "application/octet-stream")`。不選 `SCOPE-B`／`SCOPE-C`，避免擴大 API 表面或碰觸 CSS/style invalidation 邊界。
3. **`1A`（`dom::FormData` 儲存結構）**：以 `Member<HeapVector<FormDataEntry>>` 存放 entry，每筆 `FormDataEntry`（`GcObject`）持有 `name`、`text` 與 `file: Member<Blob>`，保住 `File` 參照相等性（`===`）與 GC 追蹤。不選 `1B`（`BlobData` 副本，會破壞 `File` 身分）。
4. **`2A`（`new FormData(form?, submitter?)` 觸發 script 的 binding 機制）**：擴充 [crates/dom_api_macros/src/lib.rs](../../crates/dom_api_macros/src/lib.rs) 與 `dom_js`，支援 `#[calls_script] constructor`。不選 `2B`（於 `dom_js` 手寫特例建構子）。
5. **`3A`（暴露範圍）**：僅對 JS 暴露（`FormData` `#[exposed(Window, Worker)]`、`FormDataEvent`／`SubmitEvent` `#[exposed(Window)]`），不擴充 `dom_wasm` WIT。不選 `3B`（同步擴充 WIT）。
6. **`4A`（序列化器、boundary 與 `multipart` parser）**：純 safe Rust 自寫三種序列化器與 RFC 7578 `multipart/form-data` parser（沿用 `encoding_rs`、`url::form_urlencoded`、`getrandom`，不改 `Cargo.lock`）；boundary 比照 Chrome 使用 `----WebKitFormBoundary` + 16 碼安全亂數英數字（`& 0x3F` 查表、不掃描 body）。不選 `4B`（引入第三方 multipart crate）。
7. **`5A`（`BodyArg::FormData` 序列化時機）**：於 `body::extract` 建構 `Request`/`Response` 當下立即序列化為 `Arc<[u8]>` snapshot 與 `multipart/form-data; boundary=<B>` 預設 `Content-Type`。不選 `5B`（延後序列化）。
8. **`2A`（第 2 段 planned navigation 排程與同 `<form>` 覆寫）**：於 `FormAssociation` 新增 `firing_submission_events`、`planned_navigation_generation` 與 `LocalExternal<Cell<Option<Box<PlannedFormNavigation>>>>`（不用 `RefCell`），既有 frame 目標於送出當下解析並以 `Member<Node>`／`Member<RemoteWindow>` 存於 `FormAssociation` 納入 GC 追蹤，新視窗延後至 task 執行時開啟；排程沿用 `ElementTask`（`ElementTaskKind::FormNavigation(u64)`），不修改 `history.rs` 與 `location.rs`。不選 `2B`（同步送出，違反 HTML 規範）。
9. **`3A`（第 2 段 `<input type=image>` 點擊座標保存）**：於 `dom::InputType` 新增 `selected_coordinate: Cell<[i32; 2]>`（因 `elise::HeapData` 支援定長純量陣列），click activation 時依 `MouseEvent` 與元素 border-box 寫入，供表單送出與 `submit` listener 內 `new FormData(form, submitter)` 共用讀取，結束後清回 `[0, 0]`（對齊 Blink `ImageInputType::click_location_`）。不選 `3B`（僅函式參數傳遞）。
10. **`4A`（第 2 段 HTTP(S) `method="post"` 過渡行為）**：完整執行 `SubmitEvent`、`construct_entry_list`（`formdata` 事件）、`accept-charset`、`SandboxFlags::FORMS` 檢查與防重入，僅於 planned navigation 階段對 HTTP(S) `POST` 暫時 no-op（待第 3 段接上跨行程 `PostData` IPC）。不選 `4B`（降級為 `GET`）。
11. **`5A-s2`（第 2 段 `encoding/` `encode-form` CI 納管粒度）**：本機先實測全量 46 檔（23 份主檔 + 23 份別名檔，共 584 variants）通過率與耗時；實測 45/46 檔全數通過（僅 `iso2022jp-encode-form-errors-stateful.html` 因缺少 `innerText` 逾時），CI `tests/wpt/include.txt` 比照既有 19 份 `encode-href*` 納管 22 份全數通過的主檔，全量實測記於 `progress.md`。

2026-12-09（使用者確認）：

12. **`P-A`（第 3 段 `PostData` IPC 形狀與上限）**：新增 `protocol::network::PostData { content_type: String, body: BigBuffer }`，以 `post_data: Option<PostData>` 掛於 `BeginNavigationKind::To` 與 `CreateNewWindow`（不擴充僅供連結快速鍵使用的 `OpenUrl`）；`MAX_FORM_POST_BODY_BYTES = 64 MiB`（`64 << 20`，對齊 `MAX_RESIZABLE_ARRAY_BUFFER_BYTES`），`check()` 與 Browser 端檢查 `body.len() <= 64 MiB`、`content_type` 長度 `<= 256`、無 CR/LF／控制字元且僅允許三種表單 MIME 前綴，且 `post_data.is_some()` 時目標 URL 必須為 `http:`/`https:`。DOM 層維持 `FrameNavigation::To { url, replace }` 不動、新增 `FrameNavigation::Post { url, replace, content_type, body }` 以避免改動 `history.rs` 與 `location.rs`。不選 `P-B`（`Vec<u8>` + `1 MiB` 上限，無法利用 `BigBuffer` 共享記憶體）。
13. **`N-A`（第 3 段 `NavigationController` `POST` entry 重送策略）**：`FrameNavigationEntry` 記錄最終 commit method（若經 `301`/`302`/`303` 轉為 `GET` 則不保存 `post_data`）與單筆上限 `4 MiB` 的 `post_data: Option<PostData>`；`Reload` 與（因無 `POST` HTTP cache 的）`BackForward` 若存有 `post_data` 則重送 `POST`，超過 `4 MiB` 未保存者降級 `GET`，並於 `docs/limitations.md` 註明尚無「確認重新送出表單」對話框。不選 `N-B`（一律降級 `GET`，破壞 `POST` reload 語意）與 `N-C`（無上限保存，單一 tab 記憶體可膨脹至數百 MiB）。
14. **`O-A`（第 3 段 `net` `RequestMode::Navigate` `Origin` header）**：從 `crates/net/src/cors.rs` 抽出共用 `append_non_cors_origin` 供 `Cors::add_origin` 與 `url_loader.rs` 的 `RequestMode::Navigate` 非 `GET`/`HEAD` 共用；沿用 `url_chain` 實作跨源 redirect tainting（tainted 或 opaque initiator 送 `Origin: null`），並套用每 hop 的 `ReferrerPolicy` 遮罩；`301`/`302`/`303` 降級為 `GET` 後不附掛 `Origin`。不選 `O-B`（讓 `Navigate` 建構 `Cors` 物件，易與 preflight／opaque filtering 混淆）。
15. **`W-A`（第 3 段 WPT 納管與收尾）**：實測並納管 `html/semantics/forms/form-submission-0/` 與 `form-submission-target/` 中可快速執行的檔案，解除 `navigation-timing/navigation-type-post-backforward.html` 與 `cookies/samesite/form-{get,post}-blank*.https.html` 視實測收斂；全站掃描既有 `.ini` 避免 `UNEXPECTED-PASS`；補上 `about:demo` 表單示範與 `tests/scenarios/` 情境測試，更新文件並刪除暫存 `stage{1,2,3}-mutate.toml`。不選 `W-B`（只納管 100% 全過檔案）。

## 待決定

無（第 1–3 段設計皆已確認）。

## 之後的可能

- `XMLHttpRequest` RFC 直接重用本 RFC 的 `FormData` 與序列化器。
- `FileList`、`HTMLInputElement.files` 與 `DataTransfer`（解鎖 `FileAPI/file/send-file-form*.html` 與 `enctypes-helper.js` normal-form 檔案上傳）。
- 表單 constraint validation（`ValidityState`、`checkValidity()`、`reportValidity()`、`:valid`/`:invalid`）接入 `requestSubmit()` hook。
- `HTMLDialogElement` 與 `method="dialog"`。
- `ElementInternals` 與 form-associated custom elements。
- Streams API／磁碟 `Blob` 落地後，將 `Body` 升級為類似 Blink `EncodedFormData` 的分段串流表示與非同步 `formData()` 讀取。
- HTTP cache 快取 `POST` 回應供歷史返回使用。

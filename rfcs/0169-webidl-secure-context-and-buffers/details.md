# RFC 0169 的細節：WebIDL 執行環境基礎

這份是 `README.md` 的補充，放支撐它的盤點資料、V8 內部細節與安全論證草案。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 1. 全數 Promise 回傳成員盤點

核對 `crates/dom_api/src/interfaces.rs`（2026-12-07），共有 **35 筆 `TypeDesc::Promise(_)` 宣告**（33 個 method、2 個 getter，橫跨 12 個 interface，對應 29 個 JS 函式／getter，尚無 `static` Promise 成員），外加 1 筆宣告為 `Any` 的規範 Promise getter：

| Interface | 成員 | 種類 | 現行 `RetType` | 備註 |
| --- | --- | --- | --- | --- |
| `WorkerGlobalScope` | `fetch(input, init?)` | method (`#[front]`) | `PendingPromise<Response>` | 已包 `rejecting` |
| `Animation` | `ready`, `finished` | getter | `PromiseOfAnimation` | 未覆寫 `RetType::fail`，走 `throw` → `call_rejecting` |
| `PromiseRejectionEvent` | `promise` | getter | **`Any`（缺口）** | 規範為 `readonly attribute Promise<any> promise;`，wrong receiver 目前同步 throw |
| `Window` | `fetch(input, init?)` | method (`#[front]`) | `PendingPromise<Response>` | 已包 `rejecting` |
| `Window` | `scroll`, `scrollTo`, `scrollBy` | overloaded (各 2 forms) | `PromiseOfUndefined` | form 0 剛好 `required == 0`，遮蔽了 `templates.rs` `.length` bug |
| `Request` | `arrayBuffer`, `blob`, `bytes`, `json`, `text` | method | `PromiseOfArrayBuffer`, `Promise<Blob>`, `PromiseOfUint8Array`, `PromiseOfJson`, `PromiseOfString` | `json()` parse error 走 `finish_resolved_json` `TryCatch` |
| `Response` | `arrayBuffer`, `blob`, `bytes`, `json`, `text` | method | 同上 | 同上 |
| `WakeLock` | `request(type?)` | method | `PendingPromise<WakeLockSentinel>` | 已包 `rejecting` |
| `WakeLockSentinel` | `release()` | method (`#[calls_script]`) | `PromiseOfUndefined` | `script_method` 直接 `throw` → `call_rejecting` |
| `Element` | `scroll`, `scrollTo`, `scrollBy` | overloaded (各 2 forms) | `PromiseOfUndefined` | 同 `Window` |
| `Element` | `scrollIntoView(arg?)` | method | `PromiseOfUndefined` | 已包 `rejecting` |
| `HTMLImageElement` | `decode()` | method | `PromiseOfAny` | 已包 `rejecting` |
| `CustomElementRegistry` | `whenDefined(name)` | method | `PromiseOfAny` | 已包 `rejecting` |
| `CSSStyleSheet` | `replace(text)` | method | `Promise<CSSStyleSheet>` | 已包 `rejecting` |
| `Blob` | `text`, `arrayBuffer`, `bytes` | method (`#[realm]`) | `PromiseOfAny` | 已包 `rejecting` |

`crates/dom_wasm/src/wit.rs` 已於 `can_hold` 與 `is_plain` 排除 `TypeDesc::Promise(_)`，wasm guest 不綁定任何 Promise 成員。

## 2. 既有 interface 的 `[SecureContext]` 核對表

已逐一比對 `crates/dom_api/src/interfaces.rs` 全部 278 個 interface 與 `../third_party/wpt/interfaces/*.idl`（2026-12-07）：

### 2.1 需加上 `#[secure_context]` 的 6 項宣告

| 種類 | 名稱 | 暴露範圍 | 規範來源（`../third_party/wpt/interfaces/`） |
| --- | --- | --- | --- |
| attribute | `Navigator.wakeLock` | `Window` | `screen-wake-lock.idl` (`[SecureContext] partial interface Navigator`) |
| interface | `WakeLock` | `Window` | `screen-wake-lock.idl` (`[SecureContext, Exposed=(Window)]`) |
| interface | `WakeLockSentinel` | `Window` | `screen-wake-lock.idl` (`[SecureContext, Exposed=(Window)]`) |
| interface | `GeolocationPosition` | `Window` | `geolocation.idl` (`[Exposed=Window, SecureContext]`) |
| interface | `GeolocationCoordinates` | `Window` | `geolocation.idl` (`[Exposed=Window, SecureContext]`) |
| method | `Crypto.randomUUID()` | `Window, Worker` | `webcrypto.idl` (`[SecureContext] DOMString randomUUID();`) |

### 2.2 需新增的屬性（非 `[SecureContext]`）

- `Window.isSecureContext`（`readonly attribute boolean`）
- `WorkerGlobalScope.isSecureContext`（`readonly attribute boolean`）

### 2.3 執行期檢查（非 WebIDL `[SecureContext]`）

- `Navigator.geolocation`、`Geolocation`、`GeolocationPositionError` 在 `geolocation.idl` 中**沒有** `[SecureContext]`，但 `getCurrentPosition`／`watchPosition` 於非 secure context 須直接排 task 以 `PERMISSION_DENIED`（code `1`，訊息 `"Only secure origins are allowed (see: https://goo.gl/Y0ZkNV)."`）呼叫 error callback，不等頁面可見亦不因 `timeout: 0` 回 `TIMEOUT`。

### 2.4 確認非 `[SecureContext]` 的常見介面

- `Worker`、`SharedWorker`（`html.idl`）
- `NetworkInformation`／`Navigator.connection`、`Scheduling`／`isInputPending`
- `Performance*`、`IdleDeadline`、`Storage`、`StorageEvent`
- `DOMException`、`QuotaExceededError`
- `Headers`、`Request`、`Response`、`fetch`（僅未實作的 `fetchLater` 為 `[SecureContext]`）
- `Blob`、`File`、`FileReader`、`URL`、`URLSearchParams`
- 所有既有 DOM、HTML、SVG、Canvas 2D、CSSOM、CSSOM View、Web Animations、UI Events、Selection、Observer 與 Geometry 介面。

### 2.5 受預設 `is_secure_context` 影響的 `dom_js` 單元測試

`crates/dom_js/src/engine.rs` 的 `V8Engine::create_window` 呼叫 `create_window_reusing`，以下測試直接呼叫上述 `[SecureContext]` API，第 2 段實作時須核對其測試 URL 或旗標設定：

- `crates/dom_js/tests/it/navigator_apis.rs`
- `crates/dom_js/tests/it/frames.rs`
- `crates/dom_js/tests/it/strings.rs`
- `crates/dom_js/tests/it/urls.rs`

### 2.6 Local scheme 與祖先鏈真值表（對照 WPT `secure-contexts/`）

| 載入方式 | 建立者 `isSecureContext` | 目標 URL | 結果 | 依據 |
| --- | --- | --- | --- | --- |
| top-level / popup | `false` (`http:`) | `https://...` | `true` | 自身 URL trustworthy 且無祖先 |
| top-level / popup | `false` (`http:`) | `about:blank` / `blob:` / `javascript:` | `false` | 繼承 creator `is_web_secure_context` |
| top-level / popup | `true` (`https:`) | `about:blank` / `blob:` / `javascript:` | `true` | 繼承 creator `is_web_secure_context` |
| iframe / sandboxed iframe | `true` (`https:`) | `https://...` | `true` | 查 URL（不因 sandbox opaque origin 變 `false`）且 parent 安全 |
| iframe / sandboxed iframe | `true` (`https:`) | `about:blank` / `srcdoc` / `data:` / `blob:` | `true` | 繼承 creator 且 parent 安全 |
| iframe / sandboxed iframe | `false` (`http:`) | 任何 URL（含 `https:` / `srcdoc` / `data:` / `blob:`） | `false` | parent 不安全 |
| 巢狀 iframe (`https → http → https`) | `false`（中層 `http:`） | `https://...` | `false` | 中層 parent `is_web_secure_context == false` |
| `DedicatedWorker` / `SharedWorker` | `true` (`https:`) | `https:` / `blob:` / `data:` | `true` | owner 安全且 script URL potentially trustworthy |
| `DedicatedWorker` / `SharedWorker` | `false`（含 `http:` 下之 `https:` iframe） | `https:` / `blob:` / `data:` | `false` | owner 不安全 |

## 3. 既有 `BufferSource` 成員盤點與轉換語意

### 3.1 既有 6 處輸入（WebIDL 皆無 `[AllowShared]`、皆無 `[AllowResizable]`）

| # | 成員 | `dom_api` 現行型別 | 存取模式 | 現行缺陷 |
| --- | --- | --- | --- | --- |
| 1 | `new Blob(blobParts?, options?)` | `BlobParts` | eager 複製 | 未拒 SAB view、RAB、GSAB |
| 2 | `new File(fileBits, fileName, options?)` | `BlobParts` | eager 複製 | 同上 |
| 3 | `new Response(body?, init?)` | `NullableBody` | eager 複製 | 同上 |
| 4 | `RequestInit.body`（`Request` / `fetch`） | `Option<BodyMember<T::Node>>` | eager 複製 | 同上 |
| 5 | `Crypto.getRandomValues(array)` | `ArrayView` → `FilledView` | 原地寫入 | 未拒 SAB view（**非 atomic `Cell::set` UB**）、RAB、GSAB |
| 6 | `new ImageData(data, sw, sh?, settings?)` ＋ `putImageData` | `Uint8ClampedArray` | 保留 live `JsEdge`；`putImageData` 原地讀 | 未拒 SAB view（**建立 `&[u8]` UB**）、RAB、GSAB |

### 3.2 Union／Overload／錯誤順序規則

- **Union（`BlobPart`、`BodyInit`）**：
  - 傳入裸 `SharedArrayBuffer`（在無 `[AllowShared]` 的 union 中）：`is_array_buffer()` 為 `false`，依 WebIDL union 區分表不匹配 `BufferSource`，落到 `USVString`（`ToString` → `"[object SharedArrayBuffer]"`）。
  - 傳入 `new Uint8Array(sab)`：匹配 `ArrayBufferView` 分支 → 檢查 `!allow_shared && shared` → 直接丟 `TypeError`，**不**落回 `USVString`。
  - 傳入 resizable `ArrayBuffer`（含已 detach 者）或 RAB／GSAB-backed view：匹配 `ArrayBuffer`／`ArrayBufferView` 分支 → 檢查 `!allow_resizable && resizable` → 直接丟 `TypeError`。
- **Overload（`new ImageData(...)`）**：
  - `value.is_uint8_clamped_array()` 選定 `(data, sw, ...)` overload 後，於參數轉換期檢查 shared／resizable 並丟 `TypeError`，不退回 `(sw, sh)` overload。
- **錯誤順序（`Crypto.getRandomValues`）**：
  1. WebIDL `ArrayBufferView` 轉換（非 view、SAB-backed、RAB／GSAB-backed → `TypeError`）。
  2. 函式本體：非整數 view（`Float*Array`、`DataView`）→ `TypeMismatchError`。
  3. 函式本體：`byteLength > 65536` → `QuotaExceededError`。

## 4. `rusty_v8` 綁定清單與 V8 內部陷阱

### 4.1 預計於 `../third_party/rusty_v8` 新增／修正的公開 API glue

| 項目 | V8 公開標頭（`v8/include/v8-array-buffer.h`） | 用途 |
| --- | --- | --- |
| `ArrayBuffer::is_resizable_by_user_javascript` | `bool v8::ArrayBuffer::IsResizableByUserJavaScript() const` | 精準判定 RAB，detach 後仍維持 `true`；且免取 `shared_ptr<BackingStore>` |
| `ArrayBuffer::max_byte_length` | `size_t v8::ArrayBuffer::MaxByteLength() const` | 讀取 `[[ArrayBufferMaxByteLength]]` |
| `SharedArrayBuffer::max_byte_length` | `size_t v8::SharedArrayBuffer::MaxByteLength() const` | 讀取 GSAB 最大長度 |
| `BackingStore::max_byte_length` | `size_t v8::BackingStore::MaxByteLength() const` | `into_transferable` 序列化 detached `BackingStore` 的 `max_byte_length` |
| `ArrayBuffer::new_resizable_backing_store` | `std::unique_ptr<BackingStore> v8::ArrayBuffer::NewResizableBackingStore(size_t, size_t)` | `from_transferable` 跨行程重建 resizable `ArrayBuffer` |
| `ArrayBufferView::copy_contents` / `copy_contents_uninit` | `size_t v8::ArrayBufferView::CopyContents(void*, size_t)` | 將 C++ glue 參數由 `int` 改為 `size_t`，消除超過 2 GiB 的 `try_into().unwrap()` panic |

### 4.2 V8 內部行為陷阱

1. **Detached resizable `ArrayBuffer`**：`JSArrayBuffer::DetachInternal` 會呼叫 `RemoveExtension()` 移除 `BackingStore`，導致 `get_backing_store().is_resizable_by_user_javascript()` 回傳 `false`；必須改用 `v8::ArrayBuffer::IsResizableByUserJavaScript()`（直接讀 `JSArrayBuffer` bitfield）。
2. **Shared `WebAssembly.Memory` 的 `toResizableBuffer()`**：共享 Wasm memory 允許固定長度與 growable `SharedArrayBuffer` 共用同一 `BackingStore`，`BackingStore::is_resizable_by_user_javascript()` 為 `false`，而 `v8::SharedArrayBuffer` 公開標頭未宣告 `IsResizableByUserJavaScript()`。本 RFC 不改 `v8` submodule，將此邊角記錄於 `docs/limitations.md`。
3. **`ArrayBufferView::Buffer()` 對 SAB 回傳 `Local<ArrayBuffer>`**：V8 的 `Utils::ToLocal` 不執行 `CheckCast`，回傳值實際上可能包著 `SharedArrayBuffer`；須以 `is_shared_array_buffer()` 或 `BackingStore::is_shared()` 判定。
4. **On-heap 小型 `TypedArray`**：`!view.has_buffer()` 時呼叫 `view.buffer(scope)` 會在 V8 heap 配置新的 `JSArrayBuffer`（因此**不可**在 `NoGc`／`InfoNoGc` 期間呼叫）；同時 `!view.has_buffer()` 必然為非共享、固定長度、未 detach，可直接走快路徑。
5. **`NewResizableBackingStore` 崩潰條件**：`byte_length > max_byte_length` 觸發 `Utils::ApiCheck`，超過頁配置上限觸發 `FatalProcessOutOfMemory`；跨行程輸入必須先經 `protocol` 與接收端上限檢查。

## 5. `SharedArrayBuffer` `AtomicU8` 安全論證草案

第 3 段實作時將併入 `crates/bindings/soundness.md`：

- **生命週期**：helper 持有 `&v8::BackingStore`（由 `SharedRef<BackingStore>` 撐住），函式返回前底層記憶體不會釋放。
- **指標穩定與單調長度**：V8 的 `BackingStore::GrowInPlace` 在建立時即預留 `max_byte_length` 虛擬位址空間，成長時僅原地 `SetPermissions` 並以 `seq_cst` CAS 單調遞增 `byte_length_`，永不搬移基底指標、永不縮小。因此取得 `store.byte_length()` 並 checked 驗證 `offset + len <= byte_len` 後，`[data + offset, data + offset + len)` 在整個存取期間皆已 commit 且有效。
- **空範圍**：`len == 0` 時直接早退，不解參考可能為 `None` 的 `store.data()`。
- **無 data-race UB**：共享 buffer 絕不建立 Rust `&[u8]`、`&mut [u8]` 或 `&[Cell<u8>]`（避免 `BackingStore::deref`），統一對每個 byte 以 `AtomicU8::from_ptr(ptr.add(i))` 執行 `Ordering::Relaxed` 的 `load`／`store`（對齊 `u8` 自然對齊 1）。與 V8 JIT／Wasm 執行緒可能混用之非 atomic 存取，遵循 `crates/bindings/soundness.md` 既有的 C1 平台假設（與 V8 `base::Relaxed_Memcpy` 及 Blink 做法一致）。

## 參考資料

- W3C Secure Contexts: <https://w3c.github.io/webappsec-secure-contexts/>
- WHATWG Web IDL Standard（`[SecureContext]`、Promise-returning operations、`[AllowShared]`、`[AllowResizable]`、`BufferSource`）: <https://webidl.spec.whatwg.org/>
- WHATWG HTML Standard（`WindowOrWorkerGlobalScope.isSecureContext`、`SharedWorker`、`PromiseRejectionEvent`）: <https://html.spec.whatwg.org/>
- `../third_party/wpt/secure-contexts/`、`../third_party/wpt/webidl/ecmascript-binding/allow-resizable.html`
- `../third_party/rusty_v8/v8/include/v8-array-buffer.h`、`../third_party/rusty_v8/README.machopo.md`

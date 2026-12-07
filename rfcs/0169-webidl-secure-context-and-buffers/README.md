# RFC 0169：WebIDL 執行環境基礎（Promise rejection、`[SecureContext]`、`BufferSource` 安全性與 `[AllowShared]`／`[AllowResizable]`）

- 開始日期：2026-12-07
- 狀態：✅ 已完成：2026-12-07（驗收與測試數字見 `progress.md`）
- 細節：`details.md`

## 摘要

補齊 `Window`、`DedicatedWorker` 與 `SharedWorker` 共用的三項 WebIDL／執行環境核心原語，為後續 `TextEncoder`／`TextDecoder`、Streams、`CacheStorage`、`WebCrypto`、`IndexedDB` 與 `ServiceWorker` 打底：

1. **Promise rejection 缺口修補**：既有的 `templates::rejecting` 已涵蓋多數非 static 成員，本 RFC 補齊 `PromiseRejectionEvent.promise`、static 成員／overload、overloaded `.length` 計算、macro 靜態檢查、巢狀 `TryCatch` 簡化（保留 `ApiError::Thrown` 原例外）與 worker termination 一致性，並清理過時文件。
2. **`[SecureContext]` 與 `self.isSecureContext`**：統一 URL／origin trustworthiness 判定，修正 Browser 端 `PolicyContainer.is_web_secure_context` 只看 `top_level_url` 與覆寫 local scheme 繼承值的缺陷，完整傳遞至 `Document`（含 OOPIF、初始 `about:blank`、`javascript:`）、`DedicatedWorker` 與 `SharedWorker`；在 `dom_js` 以 per-context 條件安裝支援單一 isolate 內安全／非安全 context 共存，補齊既有的 `[SecureContext]` 宣告與 `Geolocation` 非安全上下文行為。
3. **`BufferSource` 統一檢查（修復 SAB data-race UB）＋ `[AllowShared]`／`[AllowResizable]` 底座**：擴充 `../third_party/rusty_v8` 的公開 V8 C++ API glue（不動 `v8` submodule，發布新 tag），統一收斂既有 6 處 buffer 輸入 API 拒絕 `SharedArrayBuffer`-backed view 與 resizable／growable buffer，修復 `Crypto.getRandomValues` 與 `ImageData`/`putImageData` 的既有 data-race UB；在 `crates/bindings` 建立以 `AtomicU8` relaxed 存取為核心的安全讀寫 helper 供未來 `[AllowShared]` API 複用，並順帶補齊跨行程 `TransferableMessage` 的 resizable `ArrayBuffer` `max_byte_length` 保留。

整體分三段落地（外加前置的 `rusty_v8` glue 發布），每段開始前逐條確認該段「待決定」選項。

## 動機

完成多 global、OOPIF、統一 task scheduler、cross-origin isolation 與 `SharedWorker` 之後，接下來要做的 DOM／Worker API（`ServiceWorker`、`CacheStorage`、`SubtleCrypto`、`Web Locks`、`TextEncoder`/`TextDecoder`、Streams、`IndexedDB`）幾乎都會同時踩到以下三組基礎缺口，拖越久返工面越大：

1. **Promise rejection 實作存在邊角缺口且文件過時**：
   - `crates/dom_js/src/templates.rs` 的 `rejecting()`／`call_rejecting()` 已將現有非 static `TypeDesc::Promise(_)` 成員包起來，但 `docs/limitations.md` 與 `docs/test-gaps.md` 仍記載舊狀態。
   - `PromiseRejectionEvent.promise`（`crates/dom_api/src/interfaces.rs`）宣告為 `Any` 而非 `Promise<any>`，wrong receiver 會同步丟 `TypeError`。
   - static method／getter／overload 完全跳過 `rejecting()`；overloaded Promise method 的 `.length` 誤取第一個 form 的 `required()` 而非最小值；`dom_api_macros` 未禁止同一 overload set 混用 Promise 與非 Promise 回傳型別，且 `not_plain` 漏列多個 Promise `RetType`。
   - `RetType::fail` → `Scoped::reject_with` 在 `call_rejecting` 內再開一層巢狀 `TryCatch`，遇到 `ApiError::Thrown` 會遺失原例外改丟泛用 `TypeError("script threw")`。
   - `call_rejecting` 的 termination 處理與 `dom_js` 其餘 `TryCatch` 不一致（未呼叫 `bindings::stop_again`）。
2. **缺少完整 Secure Contexts 模型與 `[SecureContext]` 暴露過濾**：
   - `crates/net/src/cookies/cookie_util.rs` 的 `is_potentially_trustworthy` 未限制 `localhost` 的 scheme，也未區分 `about:blank`、`about:srcdoc`、`data:`、`blob:`、`file:`。
   - `crates/browser/src/web_contents.rs` 在 `commit_document` 只檢查 `top_level_url`，漏掉**自身 URL** 與**中間祖先鏈**（`https → http → https` 誤判為 `true`），還會覆寫 `about:blank`／`about:srcdoc`／`blob:`／`data:` 繼承來的 `is_web_secure_context`。
   - `crates/browser/src/shared_worker.rs` 未將 `is_secure_context` 寫入 `SharedWorkerInit`，且 `https://a → https://c → https://a`（secure）與 `https://a → http://b → https://a`（insecure）具有相同 `StorageKey`。
   - `crates/renderer/src/render_thread/devtools.rs` 另寫了一套規則不一致的 `secure_context()`，且對 OOPIF 一律傳 `parent = None`。
   - `dom_api` 與 `dom_js` 沒有 `self.isSecureContext` 與 `[SecureContext]` 過濾，導致 `WakeLock`、`WakeLockSentinel`、`Navigator.wakeLock`、`GeolocationPosition`、`GeolocationCoordinates`、`Crypto.randomUUID()` 在非安全頁面照常曝光。
3. **`BufferSource` 缺乏統一檢查，存在 2 處既有 `SharedArrayBuffer` data-race UB**：
   - 即使在非 `crossOriginIsolated` 頁面，script 仍可透過 `new WebAssembly.Memory({ shared: true, initial: 0, maximum: 0 }).buffer.constructor` 取得 `SharedArrayBuffer`。
   - `Crypto.getRandomValues`（`crates/dom_js/src/front.rs` `finish_filled_view`）未拒絕 SAB-backed view，並經由 `BackingStore::deref`（`&[Cell<u8>]`）執行非 atomic `Cell::set`。
   - `new ImageData(data, sw, ...)` ＋ `CanvasRenderingContext2D.putImageData`（`crates/dom_js/src/info_front.rs` `with_array_bytes`）未拒絕 SAB-backed `Uint8ClampedArray`，並經 `get_contents` 建立指向共享記憶體的 Rust `&[u8]`。
   - `Blob`、`File`、`Response`、`RequestInit.body`、`Crypto.getRandomValues`、`ImageData` 全部未拒絕 resizable `ArrayBuffer` 或 RAB／GSAB-backed view（與 `docs/limitations.md` 原先記載不符）。
   - 既有的 `rusty_v8::BackingStore::is_resizable_by_user_javascript()` 在 detached resizable `ArrayBuffer` 上會誤回 `false`（V8 detach 會拔掉 `BackingStore`），`ArrayBufferView::copy_contents` 亦有 `int` 截斷 panic；且跨行程 `TransferableMessage` 丟棄 resizable `ArrayBuffer` 的 `max_byte_length`。

### 目標

- 補齊 WebIDL Promise-returning 成員的全部已知缺口與編譯期檢查，並更新過時文件。
- 實作符合 W3C Secure Contexts 的 `is_web_secure_context`、`self.isSecureContext`（Window 與 Worker）、`#[secure_context]` 宣告與 per-context 條件曝光、既有 6 項宣告標記與 `Geolocation` 非安全上下文行為，並統一 DevTools `secureContextType`。
- 僅修改 `../third_party/rusty_v8` 的公開 V8 C++ API glue（不動 `v8` submodule），發新 prebuilt release tag。
- 統一所有 `BufferSource`／`ArrayBufferView`／`ArrayBuffer` 轉換規則，修復上述 2 處 SAB data-race UB，建立可重用的 `[AllowShared]`／`[AllowResizable]` 型別與 `crates/bindings` 的 `AtomicU8` safe helper（同步更新 `crates/bindings/soundness.md`），並保留跨行程 `TransferableMessage` 的 resizable `ArrayBuffer` `max_byte_length`。

### 不在範圍內

- **`TextEncoder`／`TextDecoder`（Encoding API）**：另開獨立小 RFC（見已決定事項 `2-a`）。
- **修改 `v8` submodule**：不為 `WebAssembly.Memory({ shared: true }).toResizableBuffer()` 新增 V8 非公開標頭方法（一般 JS `new SharedArrayBuffer(n, { maxByteLength })` 已可準確判定，Wasm 該邊角保留於 `docs/limitations.md`）。
- **Permissions Policy（`allow="geolocation"` 等）與使用者權限對話框**。
- **`Blob` 跨行程 `BlobDataHandle`／其他平台物件 structured clone**（`ImageData`、`DOMRect` 等）：留待後續序列化 RFC。
- **`ApiCx<Kind>` 編譯期 global 型別參數化**（Blink 與 Servo 皆為執行期檢查，改動面過大）。
- **`response-arraybuffer-realm` 等 relevant realm 建立位置修正**、`ImageData` `Float16Array`／`pixelFormat`、`new File(undefined, ...)` 必填參數檢查（除非實作順帶必要，否則不混入）。
- **將 `data:` iframe／worker 的 `crossOriginIsolated` 改為 `true`**（屬 COI／Permissions Policy 議題，僅修正其 `isSecureContext`）。

### 要解決的 `docs/limitations.md` 與 `docs/test-gaps.md` 條目

- `docs/limitations.md`「Bindings 和 DOM API」：
  - `navigator`（`geolocation` 與 `wakeLock` 條目）：移除 `machopo 沒有 secure context` 敘述，更新為非 secure context 下 `geolocation` 直接回傳 `PERMISSION_DENIED`（保留無 permissions policy 與無權限提示之限制）。
  - `crypto` 條目：移除 `randomUUID 在任何頁面都有` 與缺少 `isSecureContext` 敘述（保留無 `subtle` 與 `QuotaExceededError` 限制）。
  - `bytes 的形式` 條目：更新為已支援 `[AllowShared]`／`[AllowResizable]` 底座、單獨 `ArrayBuffer` 參數與正確的 SAB／RAB／GSAB 拒絕語意，並明確記錄 `WebAssembly.Memory({ shared: true }).toResizableBuffer()` 的 V8 公開標頭限制與 `SharedArrayBuffer` 尚未有暴露給網頁之 `[AllowShared]` API。
  - `回傳 promise 的成員` 條目：整條刪除（已由 `templates::rejecting` 與本 RFC 補齊）。
- `docs/limitations.md`「事件」：
  - `postMessage` 條目：移除「且跨 process 只傳固定長度 bytes，resizable `ArrayBuffer` 的 `maxByteLength` 會遺失」一段（保留大緩衝區由 Browser 複製一次與上限說明）。
- `docs/test-gaps.md`：
  - 刪除「DOM 的 binding 的 rejected promise」過時條目；若 `SharedArrayBuffer` relaxed atomic 讀寫論證有測試守不住之處，依 `machopo-soundness` 補記於對應小節。

## 設計概要

### 1. 網頁作者看到的行為

```js
// Promise rejection：包含 PromiseRejectionEvent.promise、static 與 overload
const getter = Object.getOwnPropertyDescriptor(
  PromiseRejectionEvent.prototype, "promise"
).get;
await getter.call({}).catch(e => e instanceof TypeError); // true（不再同步 throw）

// Secure Contexts
self.isSecureContext; // https / localhost / 127.0.0.1 / [::1] / *.localhost / file 且所有祖先皆安全 → true
// 在 http://example.test（或 https → http → https 的內層 iframe）：
"randomUUID" in Crypto.prototype; // false
"wakeLock" in Navigator.prototype; // false
"WakeLock" in window; // false
"GeolocationPosition" in window; // false

// BufferSource（無 [AllowShared] / [AllowResizable] 的 API）
const rab = new ArrayBuffer(16, { maxByteLength: 64 });
new Response(new Uint8Array(rab)); // TypeError（不再靜默讀取）
rab.transfer(); // detach
new Blob([rab]); // TypeError（detached RAB 仍拒，不因 detach 漏判）

const sab = new SharedArrayBuffer(16);
crypto.getRandomValues(new Uint8Array(sab)); // TypeError（不再產生 data race）
new ImageData(new Uint8ClampedArray(sab), 2, 2); // TypeError
new Blob([sab]); // 合法：union 裡裸 SAB 不匹配 ArrayBuffer，轉成 "[object SharedArrayBuffer]"
new Blob([new Uint8Array(sab)]); // TypeError：匹配 ArrayBufferView 後拒絕 SAB-backed view

// 跨行程 SharedWorker / iframe transfer resizable ArrayBuffer
const t = new ArrayBuffer(8, { maxByteLength: 128 });
sharedWorker.port.postMessage(t, [t]); // 收到端 byteLength === 8, maxByteLength === 128, resizable === true
```

### 2. `dom_api` 開發者看到的寫法

```rust
// [SecureContext]：可標在 interface 或 member 上
#[secure_context]
#[exposed(Window)]
interface WakeLock { ... }

#[exposed(Window, Worker)]
interface Crypto {
    #[secure_context]
    method randomUUID() -> DomString;
}

// BufferSource：沿用 machopo 型別包裝慣例（不擴充參數 attribute 語法）
// 預設：AllowShared = false, AllowResizable = false
// 未來 API（如 TextDecoder.decode / TextEncoder.encodeInto）可直接寫：
//   AllowSharedBufferSource / AllowSharedUint8Array / BufferSourceArg<SHARED, RESIZABLE>
```

## 詳細設計

### 第 1 段：Promise rejection 缺口修補

1. **`PromiseRejectionEvent.promise`**：
   - `crates/dom_api/src/interfaces.rs` 將 `attribute promise: Any` 改為專用 `RetType`（如 `PromiseEdge`，`DESC = TypeDesc::Promise("any")`，行為同 `Any` 讀取 `JsEdge` 寫回 `ReturnValue`），讓 `templates::Members::function` 自動以 `rejecting()` 包裝。
2. **Static Promise 成員與 overload**：
   - `crates/dom_js/src/templates.rs` 移除 `!desc.is_static` 限制，使 static method、static getter 與 static overload（當回傳型別為 `TypeDesc::Promise(_)` 時）同樣包上 `rejecting()`。
   - 非 static 與 static overloaded Promise method 的 `length` 改取整個 overload set 各 form `required()` 的最小值（與 `overloaded_template` 一致）。
3. **編譯期檢查（`crates/dom_api_macros/src/lib.rs`）**：
   - `check()` 驗證同一 overload set 內不可混用 `Promise` 與非 `Promise` 回傳型別（WebIDL §3.2.2）。
   - `not_plain` 補齊全部 `Promise` `RetType` 名稱（`PendingPromise`、`PromiseOfAny`、`PromiseOfAnimation`、`PromiseOfJson`、`PromiseOfString`、`PromiseOfArrayBuffer`、`PromiseOfUint8Array`、`PromiseOfBytes`、`PromiseEdge`）。
4. **例外與 termination 收斂**：
   - 刪除 `RetType::fail`、`Front::reject` 與 `Scoped::reject_with`，所有 `method`／`getter`／`script_method` 失敗統一呼叫 `front.throw(error)`，由外層 `call_rejecting` 單一 `TryCatch` 轉成 rejected promise，順帶修復 `ApiError::Thrown` 遺失原例外的 bug（已決定事項 `1A-a`）。
   - `call_rejecting` 改為檢查 `tc.has_terminated()` 並呼叫 `bindings::stop_again(tc)`，與 `dom_js` 其餘 4 處 `TryCatch` 一致。
   - Cross-origin receiver 檢查維持 `checks_receiver` 在 `inner`（`SecurityError` 由外層 `call_rejecting` 轉成 rejected promise，符合 WebIDL §3.7.4 `create an operation function` 與 Blink `ExceptionToRejectPromiseScope`）。
   - `call_rejecting` 維持單一共用 callback，`0` 參數傳 `&[]`、`1..=4` 參數以純 safe stack 陣列（`array::from_fn` 切片）暫存、`> 4` 參數才 fallback 至 `Vec`（已決定事項 `1B-a`）。

### 第 2 段：`[SecureContext]` 與 `self.isSecureContext`

1. **Trustworthy 判定統一（`crates/site` 與 `crates/net`）**：
   - 新增純函式（`file:` 視為 potentially trustworthy，見已決定事項 `2A-a`）：
     - `is_potentially_trustworthy_origin(&url::Origin) -> bool`：`https`／`wss`、`http`/`ws` 且 host 為 loopback IP（`127.0.0.0/8`、`::1`）或 `localhost`／`*.localhost`（去尾端 `.`、ASCII 不分大小寫）；修正原本未限制 scheme 的 bug。
     - `is_potentially_trustworthy_url(&url::Url) -> bool`：`about:blank`、`about:srcdoc`、`data:` 屬 potentially trustworthy URL（須搭配 creator／祖先判定）；`file:` 直接回傳 `true`（須在查 `url.origin()` 之前判定，因 `url` crate 對 `file:` 回傳 `Origin::Opaque`）；`blob:` 依內嵌 origin 判定；其餘委派 `is_potentially_trustworthy_origin(&url.origin())`。
   - 另提供 `is_localhost_url(&url::Url) -> bool`（僅限 `http:`/`ws:` 且 loopback／`localhost`／`*.localhost`，去尾端 `.`、ASCII 不分大小寫），供 DevTools 與 `net::cookies::cookie_util` 共用。
   - `net::cookies::cookie_util` 的 `is_potentially_trustworthy` 改用同一規則（保留 cookie access scheme 語意不變）。
2. **Browser `PolicyContainer.is_web_secure_context` 修正（`crates/browser`）**：
   - `WebContents::commit_document`（`crates/browser/src/web_contents.rs`）：
     - **非 local scheme**：`own_trustworthy = is_potentially_trustworthy_url(&document.url)`（用 URL 而非 sandbox 後的 opaque origin，確保 HTTPS sandboxed iframe 仍可為 secure context）。
     - **local scheme（`about:blank`、`about:srcdoc`、`blob:`、`data:`）**：沿用已繼承的 `document.policy_container.is_web_secure_context`（`about:srcdoc` 取 `parent`、`blob:` 取 `blob_policy_container`、`about:blank`／`data:` 取 `initiator_policy_container` 或 history entry；使用者直接鍵入無 initiator 的 top-level `about:blank`／`data:` 為 `false`）。
     - **祖先鏈AND**：若有 `parent`，再 `&& frame_tree.policy_container(parent).is_web_secure_context`（因 `parent` 遞歸已涵蓋所有更上層祖先，O(1) 即可保證整條祖先鏈皆安全，含 OOPIF 跨行程祖先與 `https → http → https` 巢狀）。
   - **Browser → Renderer 傳遞（`crates/protocol/src/renderer.rs`）**：
     - `CommitNavigation` 新增 `is_secure_context: bool`（與 `cross_origin_isolated` 並列）。
     - `SharedWorkerInit` 新增 `is_secure_context: bool`。
     - 不改 `FrameReplicationState`（見已決定事項 `2D-a`，與 `cross_origin_isolated`、`origin_agent_cluster` 一致，維持 `CommitNavigation` 單一真相來源）。
   - **Renderer 本地建立的初始文件**：
     - `iframe` 插入、`window.open`、`swap_remote_to_local`（`crates/dom_api/src/frame_ops.rs`）同步繼承 creator／parent 的 `is_secure_context`。
     - `javascript:` 本地提交（`crates/renderer/src/render_thread/documents.rs`）繼承前一份文件的 `is_secure_context`。
3. **DedicatedWorker 與 SharedWorker**：
   - `DedicatedWorker`（`crates/dom_api/src/worker.rs`、`crates/renderer/src/worker_thread.rs`）：`WorkerStart` 新增 `owner_is_secure_context: bool`；worker 端 `is_secure_context = owner_is_secure_context && is_potentially_trustworthy_url(&worker_url)`（其中 `data:` 與 `blob:` URL 本身為 potentially trustworthy，故隨 owner 決定；`blob:` 若跨 context 建立，Browser 端 `resolve_worker_embedder_policy` 同樣以 `blob_maker` 驗證）。
   - `SharedWorker`（`crates/browser/src/shared_worker.rs`）：
     - `worker_is_secure_context = base_secure && is_potentially_trustworthy_url(&response.head.url)`，其中 `base_secure` 對 `blob:` 取 `blob_maker.unwrap_or(owner).is_web_secure_context`、其餘取 `owner.is_web_secure_context`；送入 `SharedWorkerInit.is_secure_context`。
     - 將 `is_secure_context: bool` 納入 `WorkerOptionsKey`（與 `module`、`credentials` 並列，見已決定事項 `2C-b`）：同 `(partition, storage_key, url, name)` 已存在時若安全狀態不符，對後來連線的 client 派發 plain `Event("error")`。
4. **DevTools `secureContextType`**：
   - 依已決定事項 `2D-a`，收斂 `crates/renderer/src/render_thread/devtools.rs` 的 `secure_context()`，改用共用 `site` trustworthy／localhost helper 搭配 `(url, is_secure_context, local_parent_type)` 推導 `"Secure"`／`"SecureLocalhost"`／`"InsecureAncestor"`／`"InsecureScheme"`（OOPIF 自身 URL 安全但 `is_secure_context == false` 時直接回報 `"InsecureAncestor"`）。
5. **`dom`、`dom_api` 與 `dom_api_macros`**：
   - `dom::ExecutionContext` 新增 `is_secure_context: Cell<bool>` 與讀寫方法（與 `cross_origin_isolated` 對稱）。
   - `InterfaceDesc` 與 `Member` 新增 `pub secure_context: bool`。
   - `dom_api_macros` 新增 `#[secure_context]`（允許標於 `interface`、`attribute`、`method`、`const`、`legacy_factory`；檢查 overload set 各 form 的 `secure_context` 必須一致；標在 `interface` 上時不要求重複標在成員上）。
   - 既有宣告更新（完整清單見 `details.md`）：
     - 新增 `Window.isSecureContext` 與 `WorkerGlobalScope.isSecureContext`（`readonly attribute boolean`，非 `[Replaceable]`、非 `[LegacyUnforgeable]`）。
     - 標記 `#[secure_context]`：`Navigator.wakeLock`、`WakeLock`、`WakeLockSentinel`、`GeolocationPosition`、`GeolocationCoordinates`、`Crypto.randomUUID()`。
   - `Geolocation`（`crates/dom_api/src/geolocation.rs`）：`getCurrentPosition`／`watchPosition` 若 `!is_secure_context`，立即 queue task 回傳 `PERMISSION_DENIED`（訊息 `"Only secure origins are allowed (see: https://goo.gl/Y0ZkNV)."`），不受 `timeout: 0` 或 `hidden` 頁面影響。
6. **`dom_js` Per-Context 條件曝光**：
   - 單一 Window isolate 可同時存在安全與非安全的 `v8::Context`（如 `https://a → http://b → https://a` 內外層同 process），因此 **per-isolate `FunctionTemplate` 維持單一實例**（保護跨 realm `instanceof` 與 `v8::Signature`），**不放入** `member.secure_context == true` 的成員。
   - `interface.secure_context == true` 的 interface object：僅在 `is_secure_context == true` 時於 `templates::install` 掛載 lazy data property。
   - `member.secure_context == true` 的成員採**按需（lazy）安裝**（見已決定事項 `2B-a`）：只在首次實例化該 context 的 `interface_function`、`boilerplate`（含走訪 `parent` 鏈）或 `namespace_object` 時安裝，`#[global]` 則在 `conditional_features::install` 立即安裝；以 `v8::Private` 標記避免重複安裝與 `delete` 後復活，並於 `create_window_reusing` 由 `false → true` 時補裝。
   - 測試入口 `V8Engine::create_window`（`crates/dom_js/src/engine.rs`）與 `machopoDom`（`crates/dom_js/src/machopo_dom.rs`）依 URL 判定或明確參數傳入 `is_secure_context`，避免現有單元測試誤設。

### 第 3 段：`rusty_v8` glue、`BufferSource` 統一檢查與 `[AllowShared]`／`[AllowResizable]`

1. **`../third_party/rusty_v8` glue 擴充（新 tag `machopo-v152.2.0-36`）**：
   - 僅修改 `src/binding.cc`、`src/array_buffer.rs`、`src/shared_array_buffer.rs`、`src/array_buffer_view.rs` 與 `README.machopo.md`（每處標 `machopo:` 註解，**不動 `v8` submodule**）：
     - `ArrayBuffer::is_resizable_by_user_javascript(&self) -> bool`（`v8::ArrayBuffer::IsResizableByUserJavaScript`）
     - `ArrayBuffer::max_byte_length(&self) -> usize`（`v8::ArrayBuffer::MaxByteLength`）
     - `SharedArrayBuffer::max_byte_length(&self) -> usize`（`v8::SharedArrayBuffer::MaxByteLength`）
     - `BackingStore::max_byte_length(&self) -> usize`（`v8::BackingStore::MaxByteLength`）
     - `ArrayBuffer::new_resizable_backing_store(byte_length: usize, max_byte_length: usize) -> UniqueRef<BackingStore>`（`v8::ArrayBuffer::NewResizableBackingStore`）
     - `ArrayBufferView::copy_contents`／`copy_contents_uninit` C++ glue 參數由 `int` 改為 `size_t`（消除 `> i32::MAX` 的 `unwrap()` panic）。
   - （已核對 V8 152 `v8-function-callback.h`：`v8::PropertyCallbackInfo::This()` 已由上游移除，故本次 `rusty_v8` 僅綁定上述 buffer API。）
2. **`crates/bindings` 安全 Buffer Helper（`unsafe` 邊界）**：
   - 遵循 `soundness.md` I10，所有 raw pointer／`AtomicU8` 操作集中在 `crates/bindings` 新增的 `buffer` 模組（`buffer.rs`；`dom_js` 維持 `#![forbid(unsafe_code)]`）：
     - `classify_array_buffer`／`classify_view`：回傳 `BufferKind { shared: bool, resizable: bool, detached: bool }`（`classify_array_buffer` 會先處理 `ArrayBufferView::buffer()` 回傳的未轉型 `SharedArrayBuffer`，並以 `buffer.is_resizable_by_user_javascript()` 讓 detached RAB 維持 `resizable: true`）；對 `ArrayBufferView` 先看 `view.has_buffer()`，若為 `false`（on-heap `TypedArray`）直接判定為非共享、固定長度、未 detach，**不呼叫 `view.buffer(scope)` 避免 V8 配置**。另提供 `fixed_unshared_view_byte_length` 供 `InfoFront::uint8_clamped_arg` 在零 `CallbackScope`、零 V8 heap 配置下驗證非空非共享固定長度 view。
     - `copy_backing_store_bytes(store: &v8::BackingStore, offset: usize, len: usize) -> Option<Vec<u8>>`：先 checked 驗證 `offset + len <= store.byte_length()`（早於 `len == 0` 早退）；非共享透過 `BackingStore::deref` 安全 `Cell::get` 複製，共享走 `AtomicU8::from_ptr(...).load(Ordering::Relaxed)` 逐 byte 複製（絕不建立 `&[u8]` 或 `&[Cell<u8>]`）。
     - `write_backing_store_bytes(store: &v8::BackingStore, offset: usize, src: &[u8]) -> bool`：先 checked 驗證邊界（早於空 slice 早退）；非共享走安全 `Cell::set`（避免 `copy_nonoverlapping` aliasing 風險，使 `buffer.rs` 的 `unsafe` 完全限定於 `store.is_shared()`），共享走 `AtomicU8::from_ptr(...).store(b, Ordering::Relaxed)`。
     - `with_view_bytes`（非共享零複製、`NoGc`／`InfoNoGc` 下共享走 atomic 複製）與 `new_resizable_backing_store`（要求 `&v8::Isolate` 強制已進入 isolate 並驗證 `bytes.len() <= max_byte_length`）。
     - 同步更新 `crates/bindings/soundness.md`（對應 V8 `BackingStore::GrowInPlace` 原地單調遞增不搬移保證，以及與既有 C1 一致的 relaxed atomic 假設）。
3. **WebIDL `BufferSource` 型別與轉換統一（`dom_api` 與 `dom_js`）**：
   - 沿用 `dom_api` 型別包裝慣例，新增 `BufferFlags { allow_shared: bool, allow_resizable: bool }`（見已決定事項 `3A-a`）：
     - 提供可重用的獨立參數型別：`ArrayBufferInput<const RESIZABLE: bool>`、`ArrayBufferViewInput<const SHARED: bool, const RESIZABLE: bool>`、`BufferSourceArg<const SHARED: bool, const RESIZABLE: bool>`（避開既有 `ArrayViewArg` 命名，搭配可讀別名 `ArrayBuffer`、`AllowResizableArrayBuffer`、`ArrayBufferView`、`AllowSharedArrayBufferView`、`AllowResizableArrayBufferView`、`AllowSharedResizableArrayBufferView`、`BufferSource`、`AllowSharedBufferSource`、`AllowResizableBufferSource`、`AllowSharedResizableBufferSource`，並於 `dom_api_macros` 的 `BUFFER_TYPES` 排除出 `not_plain`）。
     - 在 `dom_js/src/front.rs` 抽出共用驗證／複製函式 `check_buffer_kind`、`check_view`、`copy_view_bytes`、`try_copy_buffer_source`、`copy_array_buffer_arg`、`copy_array_buffer_view_arg`、`copy_buffer_source_arg`，消除 `body_of` 與 `blob_parts_arg` 的重複程式碼。
   - **既有 6 處輸入全部套用 `BufferFlags::DEFAULT`（`allow_shared: false, allow_resizable: false`）**：
     - `Blob`、`File`、`Response`、`RequestInit.body`、`Crypto.getRandomValues`、`new ImageData`（＋ `putImageData` 透過 `with_array_bytes` 經 `bindings::with_view_bytes` 安全讀取，且建構期已擋下 SAB-backed `Uint8ClampedArray`）。
     - Union（`BlobPart`、`BodyInit`）：裸 `SharedArrayBuffer` 不匹配 `ArrayBuffer`，依 WebIDL 落回 `USVString`；SAB-backed view、resizable `ArrayBuffer`（含 detached RAB）、RAB／GSAB-backed view **必須匹配後直接丟 `TypeError`**，不可落回 `USVString`。
     - Overload（`ImageData`）：匹配 `Uint8ClampedArray` 後再丟 `TypeError`，不可退回 `(sw, sh)` overload。
     - 錯誤順序（`Crypto.getRandomValues`）：WebIDL 拒絕 SAB／RAB／GSAB（`TypeError`）早於 `TypeMismatchError` 與 `QuotaExceededError`。
     - `InfoFront::uint8_clamped_arg`：因 `../third_party/rusty_v8/.gn` 設定 `v8_typed_array_max_size_in_heap = 0`（所有 `TypedArray` 皆從 off-heap 開始），改透過 `bindings::fixed_unshared_view_byte_length` 保留非空非共享固定長度 view 的零 `CallbackScope` 快路徑，僅零長度／共享／resizable 時退回 `Scoped` 檢查（原本規劃只靠 `!array.has_buffer()` 會在 `handlers::an_objects_handle_is_taken_as_it_is` 多建 1 個 scope）。
   - 三個新參數型別沿用 `TypeDesc::Any`，故 `crates/dom_wasm/src/wit.rs` 已自動排除，無需新增 `TypeDesc` 變體。
4. **跨行程 `TransferableMessage` 保留 resizable `ArrayBuffer` `max_byte_length`**：
   - `crates/dom_api/src/engine.rs` 與 `crates/protocol/src/renderer.rs`：將 `TransferableMessage.array_buffers` 的每筆項目改為 `TransferredArrayBuffer`，攜帶 `max_byte_length: Option<u64>`（`None` 表固定長度，`Some(max)` 表 resizable）。
   - **Browser 不可信輸入檢查與正常超限降級（見已決定事項 `3B-a`）**：因 `v8::ArrayBuffer::NewResizableBackingStore` 遇 `byte_length > max_byte_length` 會 `ApiCheck` abort、且傳入 `isolate = nullptr` 在頁配置失敗時會於 `backing-store.cc` 觸發空指標解參考或 `FatalProcessOutOfMemory`：
     - `protocol::renderer` 與 `dom_api::engine` 定義 `MAX_RESIZABLE_ARRAY_BUFFER_BYTES: u64 = 64 << 20`（64 MiB，對齊 `PORT_QUEUE_LIMIT` 與 `REGION_LIMIT`，`port_bridge.rs` 附編譯期 `assert!` 對齊）。
     - 正常 sender 打包跨行程訊息時，若單則訊息內所有 resizable buffer 的 `max_byte_length` 總和超過上限，清空 `data`／`array_buffers` 並設 `locked_to_agent_cluster = true`（保留已 export 的 `ports`），讓接收端依既有路徑派發 `messageerror`（不誤殺正常 renderer；同行程走 zero-copy 不受此限）。
     - Browser 在 `PostPortMessage`、`PortReleaseDone`、`RouteMessageEvent` 三處統一呼叫 `TransferableMessage::check()`，驗證每筆 `max >= bytes.len()` 且總和 `<= MAX_RESIZABLE_ARRAY_BUFFER_BYTES`（`checked_add`），違反一律判 `BadMessage`。
     - `TransferableMessage::size()` 維持計算實際佔用的 Browser 記憶體（`RelayBuffer::len()`），不虛計未 commit 的 `max_byte_length`。
   - `crates/dom_js/src/serialize.rs`：`into_transferable` 依 `store.is_resizable_by_user_javascript()` 記錄 `Some(store.max_byte_length())`（`Pending` 直接透傳不碰 V8）；`from_transferable` 先存為 `TransferredBuffer::Pending` 保留原始 bytes 與 `max_byte_length`，將 `bindings::new_resizable_backing_store` 延後至已進入 `v8::Isolate` 的 `deserialize_message`（避免在 bridge／IO 執行緒無 `IsolateGroup::current()` 且未消費訊息不預留 VA），呼叫前防禦性再驗 `max >= len`、`usize::try_from(max)` 與總和上限，不符回 `None` → `messageerror`。

### 測試

- **第 1 段**：
  - `crates/dom_js/tests/it/`：驗證 `PromiseRejectionEvent.promise` wrong receiver reject、static Promise method／getter／overload reject、overload 最小 `.length`、缺參數與 overload arity mismatch reject、Rust `Err` 與 `ApiError::Thrown` 保留原例外物件、worker termination 不被吞成 rejected promise。
  - `crates/dom_api_macros` 單元／編譯測試（或 `dom_api` 測試）：驗證混用 Promise／非 Promise overload 被拒。
- **第 2 段**：
  - `crates/site`／`crates/net` 單元測試：`is_potentially_trustworthy_url`／`origin` 各 scheme（`https`、`wss`、`http://localhost.`、`HTTP://SUB.LOCALHOST`、`http://127.0.0.2`、`http://[::1]`、`ftp://localhost`、`http://example.test`、`about:blank`、`about:srcdoc`、`data:`、`blob:`、`file:`）。
  - `crates/browser` 單元／整合測試：`https → http → https` 巢狀（含 OOPIF）、sandboxed HTTPS iframe、`about:blank`/`srcdoc`/`blob:`/`data:` 繼承、popup `about:blank` 與 `https:`、DedicatedWorker／SharedWorker 安全上下文與 mismatch 隔離。
  - `crates/dom_js` 測試：同一 isolate 內同時存在 secure 與 insecure context 時 `Navigator.prototype.wakeLock`、`Crypto.prototype.randomUUID`、`window.WakeLock`、`window.GeolocationPosition` 互不污染；未先讀 `window.Navigator` 直接讀 `navigator.wakeLock`；`create_window_reusing`；跨 realm `instanceof` 不斷裂；`Geolocation` 非安全上下文直接回 `PERMISSION_DENIED`（含 `timeout: 0` 與 `hidden`）。
  - WPT：收斂 `screen-wake-lock/wakelock-insecure-context.any.js` 與 `html/infrastructure/safe-passing-of-structured-data/shared-array-buffers/blob-data.https.html`；將 `secure-contexts/` 納入 `tests/wpt/include.txt` 並建立精確 `.ini`。
  - DevTools 測試：更新／擴充 `crates/shell/tests/it/devtools.rs` 涵蓋 OOPIF `InsecureAncestor`。
- **第 3 段**：
  - `crates/bindings` 單元測試：`classify_array_buffer`／`classify_view`（含 on-heap `TypedArray`、detached RAB、GSAB）、`copy_backing_store_bytes` 與 `write_backing_store_bytes`（含多執行緒併發讀寫 `SharedArrayBuffer` 驗證無 panic 與邊界檢查）。
  - `crates/dom_js` 測試：既有 6 處 API 對 SAB、SAB-backed view、RAB、detached RAB、RAB-backed view、GSAB-backed view 的拒絕行為、union 落回 `USVString`、overload 不退回、`getRandomValues` 錯誤順序、以及 `[AllowShared]`／`[AllowResizable]` helper 單元測試。
  - WPT：納入 `webidl/ecmascript-binding/allow-resizable.html`（第 2 子測試因尚無 `TextEncoder` 標記預期失敗），重跑 `workers/semantics/structured-clone/shared.html` 確認 resizable `ArrayBuffer` 跨行程 transfer 轉綠，並跑 `FileAPI`、`fetch`、`WebCryptoAPI`、`html/canvas`。
- **視窗與情境**：在 `resources/demo.html` 補充簡易 `isSecureContext` 狀態顯示（視是否適合），並以 `scripts/test.py scenarios` 確認回歸。
- **靜態檢查與突變測試**：每段跑 `scripts/test.py mutate`、`cargo test`、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 與 `scripts/sanity.py`（含 `unsafe`、`numerics`、`deps`、`boundary`、`docs`）。

### 分階段

- **第 0 步（並行前置）**：於 `../third_party/rusty_v8` 加上公開 API glue、更新其 `README.machopo.md`、push 並打 `machopo-v152.2.0-36` tag，讓 GitHub Actions 在背景建置三平台 prebuilt（不阻擋第 1、2 段開發）。
- **第 1 段：Promise rejection 缺口修補與文件清理**。
- **第 2 段：`[SecureContext]`、`self.isSecureContext` 與 Browser／OOPIF／Worker 傳遞**。
- **第 3 段：切換至 `machopo-v152.2.0-36`、`BufferSource` 統一檢查（修復 SAB UB）、`[AllowShared]`／`[AllowResizable]` 底座與跨行程 resizable `ArrayBuffer` transfer**。

（每段完成審核後皆可依 `rfcs/README.md` 單獨 fast-forward merge 回 `main`。）

## 缺點

- **新增一次 `rusty_v8` prebuilt release**：需等待三平台 CI 完成（Windows 較慢），其他開發機同步後會重新下載一次 prebuilt archive。
- **Per-context `[SecureContext]` 安裝多少量複雜度**：`dom_js` 的 interface 實例化需區分無條件 template 成員與條件成員，且需注意 `prototype` 與 `boilerplate` 首次建立路徑。
- **`crates/bindings` 新增少量 `unsafe`**：用於對 `SharedArrayBuffer` `BackingStore` 進行 `AtomicU8` relaxed 讀寫，需在 `crates/bindings/soundness.md` 維護論證並靠人工審查與多執行緒測試守住。
- **第 3 段結束時尚無暴露給網頁的 `[AllowShared]` API**：`[AllowShared]` 轉換路徑先靠 `bindings`／`dom_js` 單元測試驗證，直到後續 `TextEncoder`／`TextDecoder` 實作才會有端對端 WPT 覆蓋。
- **跨行程 `TransferableMessage` 新增 `max_byte_length` 欄位**：需在 Browser 與接收端維護虛擬位址預留上限，避免惡意 renderer 造成 OOM。

## 理由和其他做法

- **為什麼改 `rusty_v8` glue 而不停留在現有 `BackingStore` API？（決定 `1-b`）**
  - 現有 `BackingStore::is_resizable_by_user_javascript()` 在 detached RAB 上誤回 `false`；而 `rusty_v8` 的 `machopo-release.yml` 有 `sccache`，只改 `src/binding.cc` 公開 API glue 不會重編整個 V8，且能同版解鎖 `NewResizableBackingStore` 與 `CopyContents(size_t)`。
  - 不改 `v8` submodule 是為了守住 `wusyong/v8` fork 的最小邊界（僅放外界無法實作的 unified heap GC marking），避免升級 V8 時增加內部 API 的 rebase 負擔。
- **為什麼不在此 RFC 一併實作 `TextEncoder`／`TextDecoder`？（決定 `2-a`）**
  - 單做 `TextEncoder` 不做 `TextDecoder` 會留下半套 Encoding API；兩個都做則引入串流解碼、BOM、多語系編碼表等無關複雜度，拆成獨立小 RFC 更乾淨。
- **為什麼不為 secure／insecure 各建一份 `v8::FunctionTemplate`？**
  - 同一 Window isolate 內兩份 `FunctionTemplate` 會讓跨 realm 的 `v8::Signature` receiver 檢查與 `instanceof` 失效，也加倍 template 記憶體；共用 base template 搭配 per-context 條件安裝與 Blink `InstallConditionalFeatures` 一致。
- **為什麼 `BufferSource` 用 Rust 型別包裝而非擴充 proc-macro 參數 attribute？**
  - 符合 `dom_api` 既有慣例（`EnforcedI32`、`LegacyNullToEmptyString`、`NewObject<I>`），`dom_api_macros` 解析器不需增加額外語法負擔。

## 先例

- **Chromium／Blink**：
  - `ExceptionToRejectPromiseScope`：在生成的 WebIDL callback 入口統一捕捉 receiver／參數／實作例外（含 cross-origin `SecurityError`）轉成 rejected promise。
  - `network::IsUrlPotentiallyTrustworthy`、`SecurityContext::GetSecureContextMode`、`PolicyContainerHost`：Browser 端依 URL 與整條祖先鏈計算 `is_web_secure_context`；`V8Window`/`V8Navigator::InstallConditionalFeatures` 於 context 建立／初始化時安裝 `[SecureContext]` 成員；`SharedWorkerInstance::creation_context_type` 區分安全與非安全建立環境。
  - `NativeValueTraits<IDLBufferSource>` / `DOMArrayBufferBase`：依 `[AllowShared]`、`[AllowResizable]` 檢查 V8 `ArrayBuffer::IsResizableByUserJavaScript()` 與 `IsShared()`，並以 `base::Relaxed_Memcpy`／atomic 存取共享記憶體。
- **Firefox／Gecko**：
  - 同樣在 bindings 層對 Promise 函式統一轉 rejected promise、per-global 安裝 `[SecureContext]` 屬性、WebIDL 轉換期拒絕未標註 `[AllowShared]`/`[AllowResizable]` 的 buffer。
- **V8**：
  - `ArrayBufferView::CopyContents` 內部對 shared backing store 已使用 `base::Relaxed_Memcpy`；`BackingStore::GrowInPlace` 保證 GSAB 基底指標不搬移、長度單調不減。

## 已決定的事項

- **2026-12-07 — `1-b`（`rusty_v8` 策略）**：修改 `../third_party/rusty_v8` 公開 V8 C++ API glue（`src/binding.cc` 與對應 Rust 檔，**不動 `v8` submodule**），補綁 `ArrayBuffer::IsResizableByUserJavaScript`、`MaxByteLength`、`NewResizableBackingStore` 與 `ArrayBufferView::CopyContents(size_t)`，發新 prebuilt tag（`machopo-v152.2.0-36`），並於第 3 段一併支援跨行程 resizable `ArrayBuffer` transfer。不選 `1-a`（不動 fork），因為 glue-only 改動在 `sccache` 下成本低且可一次根除 detached RAB 誤判與跨行程 transfer 缺口。
- **2026-12-07 — `2-a`（`[AllowShared]` 驗證範圍）**：本 RFC 僅完成 `BufferSource` 統一檢查、`[AllowShared]`／`[AllowResizable]` 底座與 `crates/bindings`／`dom_js` 單元測試，不混入 `TextEncoder`／`TextDecoder`（另開獨立小 RFC）。不選 `2-b`（順做最小 `TextEncoder`），避免留下半套 Encoding API。
- **2026-12-07 — `1A-a`（移除 `RetType::fail`、`Front::reject` 與 `Scoped::reject_with`）**：所有 Promise 成員失敗時統一走 `front.throw(error)`，由外層 `call_rejecting` 單一 `TryCatch` 轉成 rejected promise。不選 `1A-b`（保留雙層轉換），避免冗餘巢狀 `TryCatch`、dead code 與 `ApiError::Thrown` 遺失原例外，並與 Blink `ExceptionToRejectPromiseScope` 對齊。
- **2026-12-07 — `1B-a`（`call_rejecting` stack 小陣列暫存）**：維持單一共用 `call_rejecting`，`0` 參數傳 `&[]`、`1..=4` 參數使用純 safe stack 陣列、`> 4` 才 fallback 至 `Vec`。不選 `1B-b`（每次配置 `Vec`）與 `1B-c`（重寫單層 raw callback，對冷路徑過度複雜且易與 V8 `Signature`／cross-origin 檢查分岔）。
- **2026-12-07 — `3C-a`（`rusty_v8` 僅綁 buffer API）**：經核對 V8 152 `v8-function-callback.h`，`v8::PropertyCallbackInfo::This()` 已由上游移除（`crbug.com/333672197`），`machopo-v152.2.0-36` 只包含上述 buffer glue。
- **2026-12-07 — `2A-a`（`file:` 視為 potentially trustworthy）**：`site::is_potentially_trustworthy_url` 在查 `url.origin()` 前先判定 `scheme() == "file"` 回傳 `true`（因 `url` crate 對 `file:` 回傳 `Origin::Opaque`），對齊 Chromium `network::IsUrlPotentiallyTrustworthy`、Firefox、W3C Secure Contexts §3.2 建議與既有 DevTools `"Secure"` 行為；`file:` 仍維持 opaque origin、非 cookieable、`crossOriginIsolated == false`。不選 `2A-b`（視為非安全）。
- **2026-12-07 — `2B-a`（`dom_js` per-context `[SecureContext]` 成員按需安裝）**：base `FunctionTemplate` 維持單一實例不含 `member.secure_context` 成員；於首次實例化 `interface_function`、`boilerplate`（含 `parent` 鏈）與 `namespace_object` 時按需安裝，`#[global]` 於 `conditional_features::install` 立即安裝，以 `v8::Private` 標記避免重複安裝與 `delete` 後復活（不留 Rust per-context map 洩漏），並於 `create_window_reusing` 由 `false → true` 時補裝；`interface.secure_context` 由 `templates::install` 條件掛載 lazy property。對齊 Blink `V8PerContextData::ConstructorForTypeSlowCase` ＋ `InstallConditionalFeatures`。不選 `2B-b`（每次建安全 realm 皆 eager 實例化所有含條件成員之 interface）。
- **2026-12-07 — `2C-b`（同 `StorageKey` `SharedWorker` 安全狀態納入 `WorkerOptionsKey`）**：經複查 Chromium `shared_worker_service_impl.cc`，`SharedWorkerServiceImpl` 是在配對既有 `(storage_key, url, name)` 後檢查 `creation_context_type` 不符時呼叫 `client->OnScriptLoadFailed()` 派發 plain `Event("error")`，與 HTML 規範一致（修正草稿原本傾向 `2C-a` 的誤判）。不選 `2C-a`（納入 `SharedWorkerKey` 產生同名影子 worker）。
- **2026-12-07 — `2D-a`（只放 `CommitNavigation.is_secure_context`，不改 `FrameReplicationState`）**：Browser 擁有權威 `FrameTree` 與 `PolicyContainer`，對齊既有的 `cross_origin_isolated` 與 `origin_agent_cluster` 維持單一真相來源（Chromium 保留 `FrameReplicationState` 欄位源於早期 Blink 單行程祖先走訪遺留，現代仍以 Browser `PolicyContainerPolicies::is_web_secure_context` 為權威）；DevTools 改以共用 `site` helper 搭配 `(url, is_secure_context, local_parent_type)` 推導 4 種 `Page.SecureContextType` 字串。不選 `2D-b`（額外複製未使用的遠端欄位）。
- **2026-12-07 — `3A-a`（`dom_api` 緩衝區 const-generic 型別包裝）**：新增 `BufferFlags { allow_shared: bool, allow_resizable: bool }` 與 const-generic `ArgType` 包裝（`ArrayBufferInput<const RESIZABLE: bool>`、`ArrayBufferViewInput<const SHARED: bool, const RESIZABLE: bool>`、`BufferSourceArg<const SHARED: bool, const RESIZABLE: bool>`，避開既有 `ArrayViewArg` 命名）及可讀 WebIDL 別名，經由共用 `Front` 方法與 `dom_js` 單一轉換 helper 實作。不選 `3A-b`（每種組合各自寫 `struct` 與 `Front` 方法）。
- **2026-12-07 — `3B-a`（跨行程 resizable `ArrayBuffer` 64 MiB 總和上限，不動 `v8` fork）**：`protocol::renderer` 定義 `MAX_RESIZABLE_ARRAY_BUFFER_BYTES: u64 = 64 << 20`（64 MiB，對齊 `PORT_QUEUE_LIMIT` 與 `REGION_LIMIT`；WPT 僅用 1 KiB）。同行程 transfer 走 zero-copy 不受此限；跨行程正常 sender 超過總和上限時清掉 `data`／`array_buffers` 並設 `locked_to_agent_cluster = true`，讓接收端依既有路徑派發 `messageerror`（不誤殺正常 renderer）；Browser 在 `PostPortMessage`、`PortReleaseDone`、`PostMessage` 三處呼叫 `TransferableMessage::check()`，任一 `max < len` 或總和超限一律判 `BadMessage`（擋掉大量 0-byte 假大 `max_byte_length` 放大攻擊）；接收端將 `new_resizable_backing_store` 延後至已進入 `v8::Isolate` 的 `deserialize_message` 並防禦性再驗一次。不選 `3B-b`（僅驗 `u32::MAX` 貼近 Chrome），亦不為此修改 `wusyong/v8` fork（改 fork 仍無法省去 IPC 防 DoS 上限，且 `v8` 152 的 `NewResizableBackingStore` `isolate == nullptr` 空指標解參考 bug 先記為上游回報候選）。

## 待決定

無（第 1、2、3 段已全部確認）。

## 之後的可能

- **`TextEncoder`／`TextDecoder`（Encoding API）**：直接成為 `[AllowShared]`（含 `encodeInto` 原地 atomic 寫入）的首個網頁端消費者，解鎖 `allow-resizable.html` 第 2 子測試與 `FileAPI/blob/Blob-{array-buffer,bytes}.any.js`。
- **統一 `SerializedScriptValue` ＋ Browser `BlobDataHandle`**：支援跨行程 `postMessage`／`structuredClone` 傳遞 `Blob`、`File`、`ImageData`、`DOMRect` 等平台物件，並修復 `Blob` URL reload／`Request` 快照。
- **Streams（`ReadableStream`／`WritableStream`／`TransformStream`）＋ `fetch()` 串流化**。
- **`BroadcastChannel`、`Web Locks`、`CacheStorage`、`SubtleCrypto`、`IndexedDB`、`ServiceWorker`**：皆可直接複用本 RFC 的 `[SecureContext]`、Promise rejection 與 `BufferSource` 底座。

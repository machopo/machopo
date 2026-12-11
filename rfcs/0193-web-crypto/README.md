# RFC 0193：Web Crypto API（`crypto.subtle`）

- 開始日期：2026-12-11
- 狀態：✅ 已完成：2026-12-11
- 細節：無（主要設計選項與取捨目前收錄於本檔，實作期間若有實測補充再拆出）

## 摘要

為 `Window`、`DedicatedWorker` 與 `SharedWorker`（僅 JS，且限 `[SecureContext]`）補齊 W3C Web Cryptography API 的 `crypto.subtle`、`SubtleCrypto` 與 `CryptoKey`（涵蓋全部 12 個方法與核心對稱、非對稱、雜湊及金鑰衍生演算法）。設計採 sandbox 內的 renderer 側獨立 leaf crate `webcrypto`，複用 `Cargo.lock` 既有 `aws-lc-rs 1.18.1`（AWS-LC 為 BoringSSL 分支）的純 safe Rust API（零新增外部套件、零新增 `unsafe`），於 `crates/renderer` 新增單條行程級惰性背景執行緒 `CryptoWorker` 執行運算、完成後投遞回原執行緒 event loop，並於第 4 段支援 `CryptoKey` 的 `[Serializable]`（`structuredClone`、`postMessage`、`MessagePort` 與 IndexedDB）。

## 動機

目前 `crypto` 僅實作 `getRandomValues()` 與 `randomUUID()`，尚未提供 `crypto.subtle`。現代網站與登入流程（包含 OAuth PKCE `SHA-256`、token 雜湊與簽章驗證、前端加解密及各類 SDK）高度依賴 `SubtleCrypto` 與 `CryptoKey`，缺少 `crypto.subtle` 會讓頁面在初始化或認證階段即失敗。

要解決的 `docs/limitations.md` 限制：
- `## Bindings 和 DOM API`：`crypto` 目前只有 `getRandomValues` 和 `randomUUID`，沒有 `subtle`。

同時與 `rfcs/0192-fetch-streaming/README.md`（Fetch 串流回應與 `Body` 串流）保持模組隔離，不觸碰 `crates/dom_js/src/streams/`、`fetch`、`Request` 或 `Response`。

### 目標

- 在 secure context 下的 `Window`、`DedicatedWorker` 與 `SharedWorker` 為 JS 暴露 `Crypto.subtle`（`[SameObject]`）、`SubtleCrypto` 與 `CryptoKey`。
- 實作 `SubtleCrypto` 全部 12 個非同步方法：`digest`、`encrypt`、`decrypt`、`sign`、`verify`、`generateKey`、`deriveBits`、`deriveKey`、`importKey`、`exportKey`、`wrapKey`、`unwrapKey`。
- 覆蓋常用標準演算法：
  - 雜湊：`SHA-1`、`SHA-256`、`SHA-384`、`SHA-512`
  - MAC 與 KDF：`HMAC`、`HKDF`、`PBKDF2`
  - 對稱加密與金鑰包裝：`AES-GCM`、`AES-CBC`、`AES-CTR`、`AES-KW`（128-bit 與 256-bit；對齊 Chrome 不支援 192-bit AES）
  - 非對稱簽章、加密與協商：`RSASSA-PKCS1-v1_5`、`RSA-PSS`、`RSA-OAEP`、`ECDSA`（`P-256`、`P-384`、`P-521`）、`ECDH`（`P-256`、`P-384`、`P-521`）、`Ed25519`、`X25519`
- 支援 `raw`、`pkcs8`、`spki` 與 `jwk` 格式匯入與匯出，以及依 `extractable` 與 `usages` 的權限檢查。
- 支援 `CryptoKey` 的 `[Serializable]`（`structuredClone()`、`postMessage`、`MessagePort` 與 IndexedDB，保留 `extractable` 與 `usages`）。
- 密碼學運算移出呼叫端執行緒，避免長時間運算阻塞渲染主執行緒或 worker event loop。
- 全程維持純 safe Rust（不新增 `unsafe`），`dom_api` 與 `renderer` 保持與 JS 引擎無關。

### 不在範圍內

- 擴充 `dom_wasm` WIT（維持僅對 JS 暴露）。
- 192-bit AES 金鑰（對齊 Chromium 的刻意省略）。
- WebCrypto 近代擴充演算法（例如 `SHA-3`、`cSHAKE`、`AES-OCB`、`ChaCha20-Poly1305`、`Argon2`、`Ed448`、`X448`、`ML-KEM`、`ML-DSA`）。
- `aws-lc-rs 1.18.1` 純 safe API 未暴露的參數／常數邊角（明確回傳 `NotSupportedError` 並記於 `docs/limitations.md`）：
  1. `AES-GCM` 非 12-byte（96-bit）IV 或非 16-byte（128-bit）tag。
  2. `RSA-PSS` 非雜湊輸出長度的 `saltLength`，以及 `RSA-PSS` 搭配 `SHA-1` 簽驗、`RSASSA-PKCS1-v1_5` 搭配 `SHA-1` 簽章。
  3. `RSA` `generateKey` 非 `2048`／`3072`／`4096`／`8192` 的 `modulusLength` 或非 `65537` 的 `publicExponent`，以及 `RSA` `importKey` 超出 `2048..=8192` bits 的模數長度（結構與數學錯誤仍回 `DataError`）。
  4. `ECDSA` 簽章於 `aws-lc-rs` 既定 5 組配對（`P-256`＋`SHA-256`、`P-384`＋`SHA-384`、`P-521`＋`SHA-256`/`384`/`512`）以外的跨雜湊與 `SHA-1` 組合，以及驗簽唯一缺少常數的 `P-384`＋`SHA-1`（其餘 11／12 驗簽經 DER 轉碼支援）。
- IndexedDB 磁碟端針對 `CryptoKey` 的額外主金鑰混淆加密（待未來需要儲存層靜態保護時另案處理）。
- `subtle` 跨 Browser 行程代理。

## 設計概要

在 secure context（`https:`、`http://localhost` 等，`isSecureContext === true`）中，網頁與 worker 可直接呼叫標準 Web Crypto API：

```js
const data = new TextEncoder().encode("hello");
const hash = await crypto.subtle.digest("SHA-256", data);

const key = await crypto.subtle.generateKey(
  { name: "AES-GCM", length: 256 },
  false,
  ["encrypt", "decrypt"],
);
const iv = crypto.getRandomValues(new Uint8Array(12));
const ciphertext = await crypto.subtle.encrypt({ name: "AES-GCM", iv }, key, data);
```

- 在非 secure context 中，`crypto.subtle`、`SubtleCrypto` 與 `CryptoKey` 均不暴露（`'subtle' in crypto === false`）。
- 同一 execution context 多次讀取 `crypto.subtle` 回傳同一個 `SubtleCrypto` 實例。
- 依 Web Crypto 規範，參數型別轉換、演算法正規化或支援度失敗皆回傳 rejected `Promise`（而非同步 throw），並對齊規範的 `DOMException` 名稱（`NotSupportedError`、`InvalidAccessError`、`DataError`、`OperationError`、`SyntaxError`、`TypeError`）。
- 呼叫當下會同步複製所有 `BufferSource` 輸入快照，因此呼叫後立刻修改或 detach 來源 `ArrayBuffer` 不影響背景運算結果。

## 詳細設計

> 每段開始前的細部設計（如演算法正規化表、DER／JWK 欄位驗證規則、錯誤訊息、task 常數編號等）於對應階段開工前逐項確認並補入本節與「已決定的事項」。

### 架構與模組分工

1. **獨立密碼學核心 crate（位於 `crates/` 下的 `webcrypto`，無 workspace 內部依賴；決定 1A、4A）**
   - 僅依賴 `aws-lc-rs = { version = "1", default-features = false, features = ["aws-lc-sys", "alloc"] }`、`zeroize`、`base64`、`serde`、`serde_json`（皆已存在於 `Cargo.lock`，零新增外部套件版本）。
   - 定義引擎無關的 `KeyData`（`Drop` 時清零私密金鑰材料）、正規化後的 `CryptoOp` 請求列舉、`CryptoResult` 結果列舉、`CryptoError`（對應 WebCrypto 例外種類）。
   - 實作 `aws-lc-rs` 演算法呼叫，以及極簡有界 ASN.1 DER（PKCS#8 v1、SubjectPublicKeyInfo、`RSAPublicKey`／`RSAPrivateKey`、ECDSA ASN.1 ↔ IEEE P1363 固定寬度）與 base64url JWK 編解碼。
2. **`crates/dom`（決定 5A）**
   - 擴充 `crates/dom/src/crypto.rs` 與 `crates/dom/src/execution_context.rs`：新增 `SubtleCrypto`（惰性掛於 `ExecutionContext`）與 `CryptoKey`（持有不可變 `Arc<webcrypto::KeyData>`、key type、extractable、`usages` 位元遮罩與快取槽位）兩個 `elise::GcObject`。
   - 於 `crates/dom/src/window.rs` 新增 crypto 完成用的 `ElementTaskKind` 變體（第 1 段依最新 `main` 遞增常數）。
3. **`crates/dom_api`**
   - 於 `crates/dom_api/src/interfaces.rs` 宣告 `#[secure_context]` 的 `Crypto.subtle`、`SubtleCrypto`（12 個回傳 `Promise` 的方法）與 `CryptoKey`（`type`、`extractable`、`algorithm`、`usages`）。
   - 直接複用 `dom` 的 `Dom::set_crypto_submitter` 即時推入回呼（搭配 `Dom::when_defined` 與 `ElementTaskKind::Crypto`，供 `Window` 與 `Worker` 引擎共用於提交 `CryptoOp` 並回傳結果，詳見決定 `1-2A2`），並複用既有 `BufferSourceArg` 延後快照複製底座（確保拒絕 resizable／`SharedArrayBuffer` 並反映前序參數 getter 的副作用）。
   - 同步驗證 `CryptoKey` 權限、複製輸入 bytes，產生 pending request id 並透過 host 交給背景執行緒；待背景完成回呼時排入對應 execution context 的 task 以 settle Promise。
4. **`crates/dom_js`（決定 5A）**
   - 實作 `AlgorithmIdentifier` 與 `JsonWebKey` 字典／union 的讀取與轉送，並將 `SubtleCrypto` 呼叫期間的所有同步轉換錯誤轉成 rejected `Promise`（依 WebIDL promise-returning operation 語意）。
   - 快取每個 `CryptoKey` 的 `algorithm` 與 `usages` JS 物件（每次讀取回傳同一參考；凍結範圍於第 1 段依 WebCrypto 規範與 WPT 確認）。
   - 於第 4 段擴充 `crates/dom_js/src/serialize.rs`，新增 `CryptoKey` 的 `[Serializable]` tag（如 `CRYPTO_KEY_TAG = b'K'`），打通同行程與跨行程 `structuredClone()`、`postMessage`、`MessagePort` 與 IndexedDB（即使 `extractable: false` 亦保留屬性與金鑰材料，不對 JS 暴露原始 bytes）。
5. **`crates/renderer`（決定 3A）**
   - 新增行程級單條惰性背景執行緒 `CryptoWorker`（比照 `crates/renderer/src/canvas_encoder.rs`），於首次提交 `CryptoOp` 時才建立。
   - 回傳目標採 `Main(Arc<MainThreadScheduler>)`／`Worker(Weak<WorkerScheduler>)`，讓 `Window`、`DedicatedWorker`、`SharedWorker` 共用同一工作執行緒；worker 終止時 `Weak::upgrade()` 失敗即靜默丟棄結果；renderer 釋放時關閉 channel 並 `join`。
   - 不觸碰 `crates/protocol`、`crates/browser`、`crates/net`、`crates/ipc`、`crates/bindings` 或 `crates/viz`（跨行程 structured clone 沿用既有 `SerializedMessage` bytes，無須新增 IPC 訊息）。

### 邊界情況與安全考量

- **非 secure context**：依既有 `[SecureContext]` 條件式安裝機制隱藏 `Crypto.subtle`、`SubtleCrypto` 與 `CryptoKey`（同步更新 `crates/dom_js/src/templates.rs` 的 secure 清單測試）。
- **沙盒相容性**：`aws-lc-rs` 在 renderer 行程內的亂數來源與 CPU feature probe 須於 macOS 啟用 `sunaba` renderer sandbox 的情境測試中實測通過。
- **輸入與記憶體上限**：複製 `BufferSource` 前沿用既有 WebIDL 驗證；`PBKDF2` 拒絕 `iterations === 0`（`OperationError`），DER 解析嚴格檢查長度不越界與無尾端殘餘 bytes，避免 panic 或整數溢位（依 `crates/base/README.md` 規則）。
- **Context 釋放**：若文件卸載、導覽切換或 worker 終止時仍有在途運算，丟棄完成結果且不保留孤兒 V8 `Global` root。
- **Private key 生命週期**：`KeyData` 內含私密／對稱金鑰 bytes，於 `Drop` 呼叫 `zeroize`；`exportKey` 與 `wrapKey` 嚴格檢查 `extractable === true` 與對應 `KeyUsage`。

### 測試

- `webcrypto` crate 單元測試：覆蓋 NIST／RFC 測試向量、DER／JWK 往返與畸形輸入拒絕、邊界長度與權限錯誤。
- `crates/dom_js` 整合測試：`[SecureContext]` 暴露（`Window` 與 worker）、promise rejection 語意、輸入 buffer 呼叫後 mutate／detach 隔離、`CryptoKey` 屬性快取與 `structuredClone`／`postMessage`。
- `crates/renderer` 測試：背景執行緒惰性啟動、多筆並行請求派送與 worker 中途終止安全丟棄。
- `about:demo`（`resources/demo.html`）與 `tests/scenarios/`：加入 Web Crypto 示範與情境，驗證在真實 sandboxed renderer 行程下端對端運作。
- WPT：於 `tests/wpt/include.txt` 納管 `WebCryptoAPI/` 對應測試並清理已轉綠的預期失敗 metadata（`idlharness.https.any.js` 已於第 1 段全數通過並移除 `.ini`）。
- 每個階段均執行 mutation test（`scripts/test.py mutate`）、受影響 crate 測試與 `scripts/sanity.py` 相關子命令（含 `deps`、`boundary`、`numerics`、`docs`）。

### 分階段

依決定 2A 拆為 4 段（每段開始前只確認該段細部決定，完成後可視需要先行 fast-forward merge 回 `main`）：

1. **第 1 段 — 骨架、背景執行緒與 `digest`**：建立 `webcrypto` crate 骨架、`dom::SubtleCrypto`／`dom::CryptoKey`、`[SecureContext]` 暴露（`Window` + `DedicatedWorker` + `SharedWorker`）、promise rejection 與演算法正規化底座、renderer 惰性背景執行緒 `CryptoWorker`，以及 `digest()`（`SHA-1`/`256`/`384`/`512`）。
2. **第 2 段 — 對稱演算法與 KDF**：實作 `HMAC`、`HKDF`、`PBKDF2`、`AES-GCM`、`AES-CBC`、`AES-CTR`、`AES-KW`，打通 `generateKey`、`importKey`／`exportKey`（`raw`／`jwk`）、`sign`／`verify`、`encrypt`／`decrypt`、`deriveBits`／`deriveKey`、`wrapKey`／`unwrapKey`。
3. **第 3 段 — 非對稱演算法**：補齊極簡 DER／JWK 編解碼與 `RSASSA-PKCS1-v1_5`、`RSA-PSS`、`RSA-OAEP`、`ECDSA`（`P-256`/`384`/`521`）、`ECDH`（`P-256`/`384`/`521`）、`Ed25519`、`X25519`。
4. **第 4 段 — `CryptoKey` 序列化、WPT 納管與收尾**：落地 `CryptoKey` structured clone／`postMessage`／IndexedDB、擴充 `about:demo` 與情境測試、納管 `WebCryptoAPI/` WPT 與更新 `docs/` 及各 crate 的 `README.md`。

## 缺點

- 選用 `aws-lc-rs 1.18.1` 純 safe API 雖避免引入第二套密碼庫與 `unsafe`，但「不在範圍內」所列 4 處規格邊角仍無法通過對應的偏門 WPT 子測試，須記錄於 `docs/limitations.md` 與 WPT metadata。
- 單條 FIFO 背景執行緒在同行程同時執行超重 `RSA-4096`／`8192` `generateKey` 與輕量 `digest` 時，會有 head-of-line blocking（介面保留未來改為有界 pool 的空間）。
- 新增 2 個 `elise::GcObject`（`SubtleCrypto`、`CryptoKey`），需納入 GC 測試覆蓋。
- 跨行程 `postMessage` 與 IndexedDB 直接於 `SerializedMessage` 格式中攜帶 `CryptoKey` bytes（無額外磁碟端主金鑰包裝）。
- 手寫極簡 ASN.1 DER 編解碼（補齊未啟用 `ring-io` 時的 `RSAPublicKey`／`RSAPrivateKey` 與 ECDSA 簽章轉碼）須嚴格以單元測試與 mutation test 把關畸形輸入。

## 理由和其他做法

- **密碼學底層（對照 1A）**：已排除 `ring 0.17.14`（缺少 `AES-CBC`/`CTR`/`KW`、RSA keygen 與 `RSA-OAEP`）；不選 RustCrypto（新增約 20–30 個外部 crate、並存雙套密碼庫、純 Rust `rsa` 金鑰產生慢且曾有側通道弱點爭議）；不選直呼 `aws-lc-sys` 的 `unsafe` FFI（打破目前 `unsafe` 僅限 `bindings`、`ipc`、`viz_platform` 的邊界並增加長期 `soundness.md` 審查成本）。
- **演算法範圍（對照 2A）**：不選僅涵蓋對稱與雜湊的極小 MVP，避免後續補非對稱演算法時重複設計正規化表、分派骨架與另開 RFC；透過拆 4 段與階段 merge 兼顧回饋速度。
- **執行模型（對照 3A）**：不選共用 compositor `rayon`（避免網頁運算拖慢 tile raster）或首版即建多執行緒池（目前無實測需求且增加管理複雜度）；也不選在呼叫端同步計算（會凍結分頁／worker）。
- **執行位置與 crate 分層（對照 4A）**：不選併入 `crates/dom_api`（避免演算法與 DER／JWK 迭代重編整個 `dom_api`）；不選放至 Browser 側走 IPC（無特權需求、多序列化開銷且暴露 Browser CPU DoS 風險）。
- **`CryptoKey` 表示與序列化（對照 5A）**：不選首版放棄 `[Serializable]`（Web App 常需跨 worker 傳遞或寫入 IndexedDB）；不選比照 `crates/dom_js/src/streams/` 寄宿 V8 heap internal fields（既有 `dom::Crypto` 已走 `elise::GcObject` 宣告表，繞開反而要手寫整套條件暴露 boilerplate）。

## 先例

- **Chromium / Blink**（`components/webcrypto` 與 `modules/crypto`）：在 sandbox 內的 renderer process 直接呼叫 BoringSSL（與 AWS-LC 同源），刻意不支援 192-bit AES；`SubtleCrypto` 與 `CryptoKey` 為 Oilpan GC 物件，`CryptoKey` 內部持有不可變 ref-counted `WebCryptoKey`；呼叫端同步完成參數正規化與 buffer 複製後派送至背景 thread pool，完成後 `PostTask` 回原 `ExecutionContext` 的 `TaskType::kCrypto`；`V8ScriptValueSerializer` 內建 `CryptoKey` 序列化（保留 `extractable` 與 `usages`）。
- **machopo 既有先例**：`crates/renderer/src/canvas_encoder.rs` 與 `crates/renderer/src/font_decoder.rs` 皆採 renderer 行程內惰性背景執行緒模式，其中 `canvas_encoder.rs` 已建立 `Main(Arc<MainThreadScheduler>)`／`Worker(Weak<WorkerScheduler>)` 的雙目標回投模式。

## 已決定的事項

- **1A**（2026-12-11）：密碼學底層複用 `Cargo.lock` 既有的 `aws-lc-rs 1.18.1` 純 safe Rust API（`default-features = false, features = ["aws-lc-sys", "alloc"]`）；4 處未暴露邊角回 `NotSupportedError` 並記於 `docs/limitations.md`。不選 RustCrypto 家族（1B，避免新增大量 crate、雙套密碼庫與純 Rust RSA 效能／側通道成本），也不選新增 `unsafe` 直呼 `aws-lc-sys`（1C，維持既定 `unsafe` crate 邊界）。
- **2A**（2026-12-11）：在同一份 RFC 規劃完整核心演算法（`SHA-1`/`256`/`384`/`512`、`HMAC`、`HKDF`、`PBKDF2`、`AES-GCM`/`CBC`/`CTR`/`KW`［128/256-bit］、`RSASSA-PKCS1-v1_5`、`RSA-PSS`、`RSA-OAEP`、`ECDSA`、`ECDH`、`Ed25519`、`X25519`）與全部 12 個方法，拆 4 段推進。不選僅做對稱與雜湊的極小 MVP（2B），避免重複重構分派與正規化架構。
- **3A**（2026-12-11）：於 `crates/renderer` 新增單條行程級惰性背景執行緒 `CryptoWorker`，比照 `crates/renderer/src/canvas_encoder.rs` 以 `Main(Arc<MainThreadScheduler>)`／`Worker(Weak<WorkerScheduler>)` 回投原執行緒，供 `Window`、`DedicatedWorker`、`SharedWorker` 共用。不選首版多執行緒池或共用 `rayon`（3B），也不選在呼叫端同步計算（3C）。
- **4A**（2026-12-11）：密碼學邏輯全部留在 sandbox 內的 renderer 側，拆出無 workspace 內部依賴的獨立 leaf crate `webcrypto`。不選直接塞入 `crates/dom_api`（4B，兼顧單 crate 編譯與 mutation test 速度），也不選搬到 Browser 側走 IPC（4C，避免 IPC 成本與 Browser CPU DoS 風險）。
- **5A**（2026-12-11）：新增 `dom::SubtleCrypto` 與 `dom::CryptoKey` 兩個 `elise::GcObject`（內部持有不可變 `Arc<webcrypto::KeyData>`），僅對 JS 暴露於 `Window`／`DedicatedWorker`／`SharedWorker` 的 `[SecureContext]`（不擴充 `dom_wasm` WIT），並於第 4 段擴充 `crates/dom_js/src/serialize.rs` 支援 `[Serializable]`（`structuredClone`、`postMessage`、`MessagePort` 與 IndexedDB）。不選暫不做序列化（5B），也不選改寄宿 V8 heap internal fields（5C）。
- **1-1A**（2026-12-11）：第 1 段一次在 `crates/dom_api/src/interfaces.rs` 宣告全部 12 個 `SubtleCrypto` 標準方法與 `CryptoKey`（`digest()` 走真實背景執行緒運算，其餘 11 個先做必要參數檢查並回傳 rejected `NotSupportedError` `Promise`），對齊 Blink 的 `subtle_crypto.idl`。不選分階段逐批補掛方法（1-1B）。
- **1-2A2**（2026-12-11）：比照 `Dom::set_task_waker`／`Dom::set_placeholder_waker`，於 `Dom` 提供 `set_crypto_submitter(CryptoSubmitter)` 單一回呼在同步驗證與 bytes 複製完成後即時送進 `CryptoWorker`（無 submitter 的單元測試退回存進本地佇列，透過 `Dom::take_crypto_jobs()` 驅動），並複用既有的 `finish_pending_promise(id, false)`（`State::when_defined`）與 `ElementTaskKind::Crypto`（常數 `CRYPTO = 23`）。不選 task 邊界 drain（1-2A1），也不選另開貫穿 engine API 的 `CryptoHost` trait 與第二張 pending resolver 表（1-2B）。
- **1-3A**（2026-12-11）：`crates/dom` 直接依賴 `webcrypto`，不加 `backend` feature、也不拆兩層 crate，比照 `dom` 直接依賴 `canvas`／`css`／`url`，避免 Cargo feature unification 產生雙份 feature hash 拖慢增量編譯。不選 `backend` feature（1-3B）或拆出 `webcrypto_types`（1-3C）。
- **1-4A**（2026-12-11）：`CryptoKey.algorithm` 與 `CryptoKey.usages` 均惰性物化並快取於 `dom::CryptoKey` 的 `JsEdge` 槽位；`usages` 依 canonical 順序（`encrypt`、`decrypt`、`sign`、`verify`、`deriveKey`、`deriveBits`、`wrapKey`、`unwrapKey`）回傳 frozen `Array`，`algorithm` 回傳快取的一般 plain JS 物件（不額外凍結），實際密碼學運算一律讀取 Rust 側不可變 `Arc<webcrypto::KeyData>`。不選遞迴凍結 `algorithm`（1-4B）。
- **2-1A**（2026-12-11）：`AES-CTR` 支援 `length` 為 `1..=128` bits；以 `u128` 檢查總區塊數上限（超過 `2^length` 回 `OperationError`），未跨 wrap 邊界時單次呼叫 `aws-lc-rs` `less_safe_ctr`，跨邊界時拆成最多兩段呼叫（第二段將低 `length` bits 歸零、保留高 `128 - length` bits 前綴），對齊 `components/webcrypto/algorithms/aes_ctr.cc`。不選拒收跨邊界或非 128-bit `length`（2-1B）。
- **2-2A**（2026-12-11）：`HMAC` 接受任意 `length > 0`（含非 8 的倍數）；`importKey` 檢查 `length.div_ceil(8) == data.len()` 並保留原始位元組記錄指定 `length`（不符回 `DataError`），`generateKey` 以 `length.div_ceil(8)` 產生隨機位元組並設防禦上限 `1 MiB`（`8_388_608` bits，超限或 `0` 回 `OperationError`）；`HKDF`／`PBKDF2` 的 `deriveBits` 嚴格要求 `length` 為非 `null` 且是 8 的倍數。不選拒絕非 8 的倍數 `HMAC` 長度（2-2B）。
- **2-3A**（2026-12-11）：`crates/webcrypto` 定義具型別演算法參數與 `JsonWebKey` 結構，`crates/dom_js` 按 WebIDL 字典成員字母序讀取與組裝物件（確保 getter 順序、`[EnforceRange]` 與 `BufferSource` 驗證），`serde`／`serde_json`（workspace 既有）僅用於 `wrapKey("jwk")`／`unwrapKey("jwk")` 的 UTF-8 JSON bytes 互轉，忽略未使用的額外 JWK 成員，base64url 採嚴格 unpadded RFC 7515 驗證。不選以 `v8::json::stringify` 轉接 `JsonWebKey`（2-3B）。
- **3-1A**（2026-12-11）：自寫嚴格最小長度 DER 模組 `crates/webcrypto/src/asn1.rs`（definite 最短 length、最短二補數 `INTEGER`、`BIT STRING` unused-bits 為 `0`、拒絕 trailing bytes、固定巢狀深度上限、嚴格比對 `AlgorithmIdentifier` OID 與參數：RSA 須帶 `NULL`、EC 須帶 namedCurve OID、Ed25519／X25519 禁止帶 `NULL`；格式錯誤一律回 `DataError`），對齊 Chromium／BoringSSL 的 `CBS` 嚴格 DER 解析。不選寬鬆 BER（3-1B），也不引入外部 `der`／`pkcs8`／`spki` crate（3-1C）。
- **3-2A**（2026-12-11）：維持 `1A` 零 `unsafe` 邊界；`ECDSA` 驗簽將 Web Crypto 的 IEEE P1363 固定寬度簽章 `r || s`（長度不符直接 resolve `false`）經 `asn1.rs` 轉為最小長度 DER，呼叫 `aws-lc-rs` 的 `ECDSA_*_ASN1` 常數覆蓋 **11／12** 組 `(curve, hash)` 驗簽（僅缺 `P-384`＋`SHA-1`，回 `NotSupportedError`）；簽章維持 `ECDSA_*_FIXED_SIGNING`（5／12，其餘回 `NotSupportedError`）。不選直接走 `ECDSA_*_FIXED` 放棄 5 組既有驗簽常數（3-2B），也不翻案改用 `unsafe` 直呼 `aws-lc-sys`。
- **3-3A**（2026-12-11）：全 RSA 演算法（`RSASSA-PKCS1-v1_5`、`RSA-PSS`、`RSA-OAEP`）統一模數匯入範圍為 `2048..=8192` bits（對齊 `aws-lc-rs` `validate_rsa_key`；結構／數學合法但超出範圍回 `NotSupportedError`，畸形編碼、偶數或 `<= 1` 指數、缺漏或不一致 CRT 參數、非空 multi-prime `oth` 回 `DataError`）。`generateKey`／`importKey`／`exportKey` 不提前擋 `SHA-1`，僅於實際 `sign`/`verify` 遇到 `aws-lc-rs 1.18.1` 無常數的組合（`RSASSA-PKCS1-v1_5`＋`SHA-1` 簽章、`RSA-PSS`＋`SHA-1` 簽驗）時回 `NotSupportedError`（`RSA-OAEP` 四種雜湊皆支援）。不選僅替 `RSASSA-PKCS1-v1_5`＋`SHA-1`/`256`/`512` 公鑰驗簽開 1024-bit 零碎特例（3-3B），也不選於金鑰建立／匯入階段即拒收 `SHA-1`（3-3C）。
- **4-1A**（2026-12-11）：比照 `DOM_EXCEPTION_TAG`，於 `crates/dom_js/src/serialize.rs` 新增 inline `CRYPTO_KEY_TAG = b'K'`，後接 `u32` 長度與版本化緊湊二進位 payload（由 `crates/webcrypto` 提供 `encode_key_data`／`decode_key_data`，`version = 1`），涵蓋 `structuredClone`、`postMessage`、`MessagePort`、worker 與 IndexedDB（零 IPC 與 SQLite schema 改動，保留 `extractable: false` 與 `usages`）；反序列化嚴格檢查版本、tag、`extractable ∈ {0, 1}`、`key_type`／`algorithm`／`material` 一致性、長度上限與 DER／RSA／EC／OKP 結構且拒絕 trailing bytes，失敗一律回傳 `None`（絕不 panic），暫存編碼緩衝區於送出後 `zeroize`。不選新增 out-of-band side table（4-1B），也不選以 `serde_json` 編碼（4-1C）。
- **4-2A**（2026-12-11）：於 `tests/wpt/include.txt` 追加納管 `WebCryptoAPI/serialization/` 核心 12 支檔案，以及帶既定 `AES-192`／`1A`／`3-3A` baseline 的 9 支核心功能測試（`sign_verify/{rsa_pkcs,ecdsa,rsa_pss}`、`wrapKey_unwrapKey/wrapKey_unwrapKey`、`encrypt_decrypt/{aes_gcm,aes_gcm_256_iv}`、`import_export/rsa_importKey`、`derive_bits_keys/{hkdf,pbkdf2}`），合計 60 支核心測試；不納管 16 支僅因 Modern Algorithms 4 個 KEM `KeyUsage` enum 產生大量重複 `TypeError != SyntaxError` 的 `failures_*` 檔案與 `.tentative`／`Ed448`／`X448` 測試（記錄於 `tests/wpt/README.md`）。不選納管全部 76 支（4-2B），也不選略過上述 9 支核心功能回歸檔（4-2C）。

## 待決定

無（所有高層與第 1–4 段設計決定均已於 2026-12-11 確認）。

## 之後的可能

- 若未來實站或 WPT 需要 `AES-GCM` 非 12-byte IV／截短 tag、`RSA-PSS` 自訂 `saltLength`、任意 RSA `modulusLength` 或 `ECDSA` 跨雜湊／`SHA-1` 簽章，可追蹤 `aws-lc-rs` 上游 safe API 擴充或另案評估支援方式。
- 若出現長時 `RSA` 金鑰產生／高迭代 `PBKDF2` 造成同行程 head-of-line blocking，可將單條 `CryptoWorker` 替換為有界多執行緒池而不改動 `dom_api` 介面。
- 視需求擴充 `SHA-3`、`ChaCha20-Poly1305`、`Argon2`、`Ed448`、`X448` 等近代 WebCrypto 演算法，以及 IndexedDB 靜態 `CryptoKey` 包裝保護。

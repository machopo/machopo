# RFC 0193 的進度：Web Crypto API（`crypto.subtle`）

開始日期：2026-12-11

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：骨架、背景執行緒 `CryptoWorker` 與 `digest()` | ✅ 已完成 | 2026-12-11 |
| 第 2 段：對稱演算法與 KDF | 待開始 | |
| 第 3 段：非對稱演算法 | 待開始 | |
| 第 4 段：`CryptoKey` 序列化、示範／情境、WPT 納管與收尾 | 待開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `webcrypto` 核心型別、ASCII 不分大小寫正規化、`KeyUsages` canonical 順序、`KeyMaterial` 除錯遮蔽與 `SHA-1`/`256`/`384`/`512` NIST 測試向量 | `cargo test -p webcrypto` |
| `Window`、`DedicatedWorker`、`SharedWorker` 的 `[SecureContext]` 暴露、`crypto.subtle` `[SameObject]`、`digest()` 計算與 `algorithm.name` getter 副作用／detach 快照隔離、`SharedArrayBuffer`／resizable `ArrayBuffer` rejection、即時 `Dom::set_crypto_submitter` 派送與亂序結算、12 個方法 WebIDL `length`、`KeyFormat`／`sequence<KeyUsage>` 驗證與 `IteratorClose`、`CryptoKey.algorithm`（plain object）與 `CryptoKey.usages`（frozen array）惰性快取 | `cargo test -p dom_js --test it web_crypto::` |
| `renderer::crypto_worker::CryptoWorker` 惰性啟動、主執行緒與 worker 投遞、worker 排程器釋放後靜默丟棄 | `cargo test -p renderer --lib crypto_worker::` |
| 上游 `WebCryptoAPI/` 第 1 段 WPT（含真實 macOS `sunaba` renderer sandbox 行程下執行 `aws-lc-rs`） | `python3 scripts/test.py wpt --processes 8 WebCryptoAPI/digest/digest.https.any.js WebCryptoAPI/idlharness.https.any.js WebCryptoAPI/secure_context/crypto-subtle-secure-context-available.https.sub.html WebCryptoAPI/historical.any.js` |

## 做過的檢查

### 第 1 段（2026-12-11，macOS Apple Silicon）

- **依賴確認**：`git diff Cargo.lock` 僅新增內部 workspace 套件 `webcrypto 0.0.1` 與 `dom`／`dom_api`／`dom_js`／`renderer` 四條邊，零新增或改動外部套件版本（複用既有 `aws-lc-rs 1.18.1`［`default-features = false, features = ["aws-lc-sys", "alloc"]`］與 `zeroize 1.9.0`）；零新增 `unsafe`。
- **新測試**：
  - `crates/webcrypto/src/lib.rs`：4 項單元測試。
  - `crates/dom_js/tests/it/web_crypto.rs`：8 項整合測試。
  - `crates/renderer/src/crypto_worker.rs`：2 項背景執行緒單元測試。
- **Mutation test**（`python3 scripts/test.py mutate rfcs/0193-web-crypto/mutants-1.toml --keep-going`）：**18 / 18 caught**，跑完後確認 `target/mutate` 已清空、檔案全數還原：
  - `webcrypto`（7/7）：`webcrypto_sha1_mapped_to_sha256`、`webcrypto_sha384_mapped_to_sha512`、`webcrypto_ascii_case_folding_disabled`、`webcrypto_unicode_uppercase_instead_of_ascii`、`webcrypto_usages_contains_uses_any_bit`、`webcrypto_usages_canonical_order_swapped`、`webcrypto_usages_from_name_ignores_case`。
  - `dom`（3/3）：`dom_subtle_crypto_not_cached_same_object`、`dom_request_crypto_skips_immediate_submitter`、`dom_request_crypto_reuses_job_id`。
  - `dom_api`（1/1）：`dom_api_validate_key_format_accepts_unknown`。
  - `dom_js`（5/5）：`dom_js_algorithm_allows_undefined_name`、`dom_js_key_usages_skips_iterator_close`、`dom_js_key_algorithm_skips_cache_read`、`dom_js_key_usages_skips_cache_read`、`dom_js_key_usages_not_frozen`。
  - `renderer`（2/2）：`renderer_crypto_worker_drops_worker_delivery`、`renderer_crypto_worker_spawns_eagerly`。
- **找到並修掉的 bug**：
  1. `impl ObjectType for dom::CryptoKey` 初版漏寫 `take_arg`／`arg`，導致呼叫接收 `CryptoKey` 參數的方法（如 `crypto.subtle.encrypt`）時觸發 `unreachable!` abort；已由 `crypto_key_caches_plain_algorithm_and_frozen_canonical_usages_and_settles_errors` 抓出並補齊，並加測傳入 `{}` 回傳 rejected `TypeError`。
  2. `crates/dom_js/src/crypto.rs` 建構 `usages` 陣列初版使用 `set_index`，改為 `create_data_property` 避免 `Array.prototype[0]` setter 污染。
  3. `crates/dom_wasm/src/front.rs` 補上 `ExceptionName::Operation => 35`（WIT 未擴充），`crates/dom_wasm/tests/it/wit.rs` 補上跳過清單 `"CryptoKey"` 與 `"SubtleCrypto"`。
- **靜態檢查與格式**：
  - `scripts/sanity.py`：`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 全數通過。
  - `cargo fmt` 套用完成（`cargo fmt --check` 通過）。
  - `cargo clippy --workspace --all-targets -- -D warnings`：0 warnings（5.69s）。
- **Workspace 測試**：
  - `cargo test --workspace --no-fail-fast`：68 suites，7,091 passed、1 failed、2 ignored（唯一失敗為 `dom_wasm` `wit::a_guest_gets_the_plain_members` 缺 `"CryptoKey"`／`"SubtleCrypto"`）。
  - 補齊後重跑 `cargo test -p dom_wasm --test it wit::a_guest_gets_the_plain_members`：1 passed、0 failed（0.00s）。
- **WPT**（`python3 scripts/test.py wpt --no-build --processes 8 WebCryptoAPI/` 與 `--all` 試跑）：
  - `WebCryptoAPI/digest/digest.https.any.html`：116/116 PASS；`.worker.html`：116/116 PASS。
  - `WebCryptoAPI/idlharness.https.any.html`：82/82 PASS；`.worker.html`：82/82 PASS（已刪除過時的 `tests/wpt/metadata/WebCryptoAPI/idlharness.https.any.js.ini`）。
  - `WebCryptoAPI/historical.any.html` / `.worker.html` / `.sharedworker.html`：各 3/3 PASS。
  - `WebCryptoAPI/secure_context/crypto-subtle-secure-context-available.https.sub.html`：2/2 PASS。
  - `--all` 中另 4 支 `.tentative` 擴充（`sha3`、`cshake`、`kangarootwelve`、`turboshake`）依設計不在範圍內，均回傳 `NotSupportedError`。
  - 同步於 `tests/wpt/include.txt` 納管 `WebCryptoAPI/digest/digest.https.any.js` 與 `WebCryptoAPI/secure_context/crypto-subtle-secure-context-available.https.sub.html`；重跑已納管的 `WebCryptoAPI/` 全目錄：**503 checks（491 subtests、12 tests）、503 expected、0 unexpected**（2.29s）。
- **備註**：`about:demo` 與 `tests/scenarios/` 示範依 RFC 規劃於第 4 段（含完整對稱／非對稱／序列化後）一併補齊；本段未動到視窗層。

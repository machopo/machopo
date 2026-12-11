# RFC 0193 的進度：Web Crypto API（`crypto.subtle`）

開始日期：2026-12-11

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：骨架、背景執行緒 `CryptoWorker` 與 `digest()` | ✅ 已完成 | 2026-12-11 |
| 第 2 段：對稱演算法與 KDF | ✅ 已完成 | 2026-12-11 |
| 第 3 段：非對稱演算法 | 待開始 | |
| 第 4 段：`CryptoKey` 序列化、示範／情境、WPT 納管與收尾 | 待開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `webcrypto` 核心型別、ASCII 不分大小寫正規化、`KeyUsages` canonical 順序、`KeyMaterial` 除錯遮蔽與 `SHA-1`/`256`/`384`/`512` NIST 測試向量 | `cargo test -p webcrypto` |
| `Window`、`DedicatedWorker`、`SharedWorker` 的 `[SecureContext]` 暴露、`crypto.subtle` `[SameObject]`、`digest()` 計算與 `algorithm.name` getter 副作用／detach 快照隔離、`SharedArrayBuffer`／resizable `ArrayBuffer` rejection、即時 `Dom::set_crypto_submitter` 派送與亂序結算、12 個方法 WebIDL `length`、`KeyFormat`／`sequence<KeyUsage>` 驗證與 `IteratorClose`、`CryptoKey.algorithm`（plain object）與 `CryptoKey.usages`（frozen array）惰性快取 | `cargo test -p dom_js --test it web_crypto::` |
| `renderer::crypto_worker::CryptoWorker` 惰性啟動、主執行緒與 worker 投遞、worker 排程器釋放後靜默丟棄 | `cargo test -p renderer --lib crypto_worker::` |
| 上游 `WebCryptoAPI/` 第 1 段 WPT（含真實 macOS `sunaba` renderer sandbox 行程下執行 `aws-lc-rs`） | `python3 scripts/test.py wpt --processes 8 WebCryptoAPI/digest/digest.https.any.js WebCryptoAPI/idlharness.https.any.js WebCryptoAPI/secure_context/crypto-subtle-secure-context-available.https.sub.html WebCryptoAPI/historical.any.js` |
| `AES-CTR` 1–128 bit counter wrap 兩段切分與溢位檢查、`AES-KW` RFC 3394 向量與直接 `encrypt` 拒絕、`AES-GCM`（12-byte IV／128-bit tag、AAD／密文篡改、短密文先於非 128-bit tag 檢查、既定 `1A` 邊角）與 `AES-192` 拒絕、`AES-CBC` PKCS#7 往返與錯誤 padding 拒絕、`generateKey` 用途／長度／空用途錯誤順序、`HMAC` 任意 bit `length` 與 1 MiB 產生上限、`HKDF` RFC 5869 向量／空輸出／255× 上限、`PBKDF2` RFC 6070 向量與 `iterations == 0` 拒絕、`exportKey` 於 `extractable` 前拒絕 `HKDF`/`PBKDF2`、嚴格無 padding base64url 與 JWK 共通驗證／無 BOM 嚴格 JSON 解析 | `cargo test -p webcrypto` |
| 端對端 `AES-GCM`／`AES-CBC`／`HMAC`／`HKDF`／`PBKDF2` 與 `wrapKey`/`unwrapKey`（`jwk`）往返、`[EnforceRange]` 截斷（`-0.5 -> 0`）與負數／`NaN` 拒絕、`importKey` 延後 `BufferSource` 快照複製、`JsonWebKey` 與 `AesGcmParams` 嚴格 WebIDL 字典序讀取、巢狀 `hash` `NotSupportedError` 延後至其餘成員讀取後、`format` 與 `(BufferSource or JsonWebKey)` 不匹配拒絕 `TypeError` | `cargo test -p dom_js --test it web_crypto::` |
| 上游 `WebCryptoAPI/` 第 2 段已納管 19 個測試檔（Window／Worker） | `python3 scripts/test.py wpt --no-build --processes 8 WebCryptoAPI/` |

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

### 第 2 段（2026-12-11，macOS Apple Silicon）

- **依賴確認**：`git diff Cargo.lock` 僅於內部套件 `webcrypto 0.0.1` 新增 4 條既有 workspace 相依邊（`base64 0.22.1`、`getrandom 0.3.4`、`serde`、`serde_json`），零新增或改動外部套件版本；零新增 `unsafe`。
- **新測試**：
  - `crates/webcrypto/src/lib.rs`：新增 4 項對稱／KDF／JWK 單元測試（累計 8 項，涵蓋 RFC 3394／RFC 5869／RFC 6070 測試向量與邊界條件）。
  - `crates/dom_js/tests/it/web_crypto.rs`：更新 2 項既有整合測試並新增 2 項端對端與 WebIDL 字典序／延後複製／`[EnforceRange]` 整合測試（累計 10 項）。
- **Mutation test**（`python3 scripts/test.py mutate rfcs/0193-web-crypto/mutants-2.toml --keep-going`）：**24 / 24 非等價變異 caught**（初跑 23 項得 22/23 caught，唯一未抓到的 `hkdf_skips_zero_length_fast_return` 為等價變異——`aws-lc-rs 1.18.1` 的 `hkdf::Prk::expand` 對長度 0 亦回傳空切片；替換為 `pbkdf2_allows_zero_iterations` 與 `jwk_parse_coerces_string_ext_to_bool` 並以 `--only` 補跑得 2/2 caught），跑完後確認 `target/mutate` 已清空、檔案全數還原：
  - `webcrypto::symmetric`（16/16）：`aes_ctr_wrap_drops_nonce_prefix`、`aes_ctr_allows_block_overflow`、`aes_ctr_skips_second_segment`、`aes_ctr_128_wrong_wrapped_counter`、`aes_gcm_ignores_short_ciphertext_before_tag_limit`、`aes_gcm_ignores_non_128_tag_as_operation_error`、`aes_gcm_drops_aad_on_encrypt`、`aes_kw_allows_direct_encrypt`、`aes_192_gen_returns_not_supported`、`aes_gen_checks_empty_usages_before_length`、`hmac_import_skips_lower_bit_bound`、`hmac_import_skips_upper_bit_bound`、`hmac_generate_drops_max_bit_cap`、`hkdf_allows_non_multiple_of_8`、`pbkdf2_allows_zero_iterations`、`export_checks_extractable_before_kdf_unsupported`。
  - `webcrypto::jwk`（5/5）：`jwk_ignores_missing_required_key_ops`、`jwk_allows_duplicate_key_ops`、`jwk_ignores_ext_false_when_extractable`、`jwk_ignores_mismatched_use`、`jwk_parse_coerces_string_ext_to_bool`。
  - `dom_js::crypto`（3/3）：`dom_js_enforce_range_checks_before_trunc`、`dom_js_gcm_swaps_member_read_order`、`dom_js_gcm_copies_iv_before_tag_length_getter`。
- **找到並修掉的 bug**：
  1. 初版 `validate_secret_usages` 在金鑰長度驗證之前檢查空 `usages`，導致 `generateKey({ name: "AES-*", length: 64 }, false, [])` 回傳 `SyntaxError` 而非 `OperationError`；由 WPT `generateKey/failures_AES-*.https.any.js` 抓出，拆分為 `validate_allowed_usages`（先於演算法屬性檢查）與 `validate_non_empty_usages`（於建立 secret key 前的最後一步檢查），對齊 Web Crypto `generateKey`／`importKey` 規範步驟。
  2. 初版 `AES-GCM` 解密在檢查密文長度小於 `tagLength / 8`（`OperationError`）之前即拒絕非 128-bit authentication tag（`NotSupportedError`）；由 WPT `encrypt_decrypt/aes_gcm.https.any.js` 抓出，調整 `validate_gcm_params` 先驗證 `tagLength` 合法集合、密文最小長度與非空 IV，再對非 128-bit tag／非 12-byte IV 回傳 `NotSupportedError`。
- **靜態檢查與格式**：
  - `scripts/sanity.py`：`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 全數通過。
  - `cargo fmt` 套用完成並以 `cargo fmt --check` 確認乾淨（亦依 Rust 1.99 clippy 將 `symmetric.rs` 三處取餘數改為 `.is_multiple_of()`、測試輔助 `unhex` 改為 `.as_chunks::<2>()`）。
  - `cargo clippy --workspace --all-targets -- -D warnings`：0 warnings（31.11s）。
- **Workspace 測試**：
  - `cargo test --workspace --no-fail-fast`：**68 suites，7,098 passed、0 failed、2 ignored**。
- **WPT**（`python3 scripts/test.py wpt --all --processes 8` 試跑全部 26 支第 2 段對應測試檔，共 74 tests、37,274 subtests；初跑 26,122 PASS）：
  - 新納管 6 支零 `.ini` 全過檔案至 `tests/wpt/include.txt`：`crypto_key_cached_slots.https.any.js`（2/2）、`export-key-error-order.https.any.js`（6/6）、`normalize-algorithm-name.https.any.js`（4/4）、`sharedarraybuffer.https.any.js`（8/8）、`generateKey/failures_bad_algorithm.https.any.js`（360/360）、`generateKey/successes_HMAC.https.any.js`（192/192），Window 與 Worker 結果一致。
  - 新納管 7 支僅含既定 `AES-192` baseline 的檔案（均附註 `# AES-192 is intentionally unsupported (matches Chromium).` 的 `.ini`）：`encrypt_decrypt/aes_cbc.https.any.js`（41/61）、`encrypt_decrypt/aes_ctr.https.any.js`（35/52）、`generateKey/successes_AES-CBC.https.any.js`（192/288）、`generateKey/successes_AES-CTR.https.any.js`（192/288）、`generateKey/successes_AES-GCM.https.any.js`（192/288）、`generateKey/successes_AES-KW.https.any.js`（48/72）、`import_export/symmetric_importKey.https.any.js`（510/606）。
  - 重跑已納管的 `WebCryptoAPI/` 全目錄（`python3 scripts/test.py wpt --no-build --processes 8 WebCryptoAPI/`）：**4,983 checks（4,945 subtests、38 tests）、4,983 expected、0 unexpected**（2.82s）。
  - 修正後重跑 5 支未納管目標檔確認：`encrypt_decrypt/aes_gcm.https.any.html` 升至 169/577 PASS（0 項預期 `OperationError` 失敗，其餘皆為 `AES-192` 或 `1A` 非 128-bit tag／非 12-byte IV）；`generateKey/failures_AES-{CBC,CTR,GCM}.https.any.html` 各 480/686 PASS、`failures_AES-KW.https.any.html` 174/236 PASS（0 項非 KEM／非 192-bit 失敗；KEM 失敗係因不實作 Modern Algorithms 的 `encapsulate*`／`decapsulate*` `KeyUsage` enum 值）。
  - 其餘混用非對稱金鑰（`ECDSA`／`ECDH`／`X25519`／`RSA`）或大篇幅 baseline 的檔案（`sign_verify/hmac`［57/65］、`derive_bits_keys/hkdf`、`derive_bits_keys/pbkdf2`、`derive_bits_keys/derived_bits_length`［23/45］、`derive_bits_keys/derive_key_and_encrypt`、`wrapKey_unwrapKey`［54/111］、`encrypt_decrypt/aes_gcm*`、`generateKey/failures_AES-*`／`failures_HMAC`［276/436，0 項非 KEM 失敗］）留待第 3／4 段一併納管，避免寫入又立即移除大量暫時性 `.ini`。
- **備註**：本段未動到視窗層；`rfcs/0193-web-crypto/mutants-2.toml` 已同步更新 2 處 `cargo fmt` 換行，將於第 4 段收尾時連同 `mutants-1.toml` 一併移除。

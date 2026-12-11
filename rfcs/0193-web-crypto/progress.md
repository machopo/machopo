# RFC 0193 的進度：Web Crypto API（`crypto.subtle`）

開始日期：2026-12-11

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：骨架、背景執行緒 `CryptoWorker` 與 `digest()` | ✅ 已完成 | 2026-12-11 |
| 第 2 段：對稱演算法與 KDF | ✅ 已完成 | 2026-12-11 |
| 第 3 段：非對稱演算法 | ✅ 已完成 | 2026-12-11 |
| 第 4 段：`CryptoKey` 序列化、示範／情境、WPT 納管與收尾 | ✅ 已完成 | 2026-12-11 |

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
| 嚴格 DER 拒絕 indefinite／非最短／前導零長度、負數與冗餘前導零 `INTEGER`、非零 unused-bits `BIT STRING`、trailing bytes、Ed25519 `NULL` 參數、PKCS#8 v1 `[1]` publicKey、RSA SPKI 缺 `NULL` 與 ECDSA P1363 轉 DER；`ECDSA` 跨雜湊驗簽（11／12）、`ECDH` 壓縮公鑰正規化與非位元組對齊 bit 截斷遮罩、`Ed25519` 拒絕 8 個小階扭轉點（`A` 與 `R`）與 JWK `alg: "Ed25519"`、`X25519` 拒絕全零共享密鑰；`RSA-OAEP`（含 `label`）、`RSA-PSS`（`saltLength` 超限先於 `NotSupportedError`）、`RSASSA-PKCS1-v1_5`（2048–8192 bits，`SHA-1` 可匯入、簽章回 `NotSupportedError`）、`Base64urlUInt` 前導零與 `oth` 拒絕 | `cargo test -p webcrypto` |
| 端對端 `RSA-OAEP`（驗證 `RsaHashedKeyGenParams` 繼承字典序與 `publicExponent` 延後複製及 `Uint8Array` 型別檢查）、`ECDSA`（`namedCurve` 區分大小寫）、`ECDH`（非 `CryptoKey` `public` 拒絕 `TypeError`）、`Ed25519` 簽驗與 JWK 匯出（`alg: "Ed25519"`），以及完整 18 個 `JsonWebKey` 成員 WebIDL 字典序 | `cargo test -p dom_js --test it web_crypto::` |
| 上游 `WebCryptoAPI/` 第 3 段已納管 39 個測試檔（120 tests，Window／Worker） | `python3 scripts/test.py wpt --processes 8 WebCryptoAPI/` |
| 版本 1 `CryptoKey` 二進位編解碼往返（`AES-GCM` 非匯出、非位元組對齊 12-bit `HMAC`、`HKDF`、`RSA-2048` 公私鑰、`ECDSA` `P-256` 公私鑰、`Ed25519`、`X25519`）、`EncodedKey` 除錯輸出遮蔽與 `Drop` 清零，以及版本錯誤、非法 `key_type`／`extractable`、可匯出 `HKDF`、空用途、長度不符、RSA 模數／公鑰指數不符與損毀 PKCS#8、EC 非 `0x04` 前綴／離曲線點／衍伸公鑰不符、OKP 衍伸公鑰不符、所有截斷前綴與尾端殘餘 byte 拒絕 | `cargo test -p webcrypto` |
| `CryptoKey` 經 `structuredClone`（含非匯出 `AES-GCM`、12-bit `HMAC`、`Ed25519` 金鑰對、獨立 `algorithm` 快取與凍結 `usages`、共享參照 `[aes, aes]` 身分保留及跨複本互通）與 `MessageChannel` 傳遞，並確認 `{ transfer: [aes] }` 丟出 `DataCloneError` | `cargo test -p dom_js --test it web_crypto::` |
| `about:demo` `#crypto-demo` 面板（驗證 `crypto.getRandomValues()` 與 opaque origin 隱藏 `crypto.subtle`）與 loopback HTTP 頁面端對端執行 `digest`、`AES-GCM`、`Ed25519`、`ECDH` 及非匯出 `CryptoKey` 經 `structuredClone`、`MessageChannel`、IndexedDB 往返（同時回歸 `demo-script`） | `python3 scripts/test.py scenarios web-crypto demo-script` |
| 上游 `WebCryptoAPI/` 第 4 段最終納管 60 個核心測試檔（184 tests，含 12 支核心 `serialization/` 與 9 支具永久 `AES-192`／`1A`／`3-3A` baseline 之核心功能檔，Window／Worker） | `python3 scripts/test.py wpt --no-build --processes 8 WebCryptoAPI/` |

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

### 第 3 段（2026-12-11，macOS Apple Silicon）

- **依賴確認**：未更動 `Cargo.toml` 與 `Cargo.lock`（零新增外部套件與 workspace 相依邊）；未更動 `crates/dom_api`；零新增 `unsafe`。
- **新測試**：
  - `crates/webcrypto/src/lib.rs`：新增 3 項非對稱與嚴格 DER 單元測試（累計 11 項），並於測試輔助 `unhex` 補上偶數長度斷言；`ECDH` 非位元組對齊截斷測試動態鎖定共享密鑰中含非零低 3-bit 的位元組避免隨機假性通過。
  - `crates/dom_js/tests/it/web_crypto.rs`：更新 1 項既定未知演算法名稱用例（改用 `'UNKNOWN-ALGO'`）並新增 1 項非對稱端對端與 WebIDL 字典序／延後複製整合測試（累計 11 項）。
- **Mutation test**（`python3 scripts/test.py mutate rfcs/0193-web-crypto/mutants-3.toml --keep-going`）：**23 / 23 非等價變異 caught**（首輪 23 項得 17/23 caught，其中 `asn1_allows_indefinite_length` 為等價變異——`0x80` 落入 `count = 0`、`len = 0` 必定已被 `len < 0x80` 擋下——替換為 `ed25519_verify_ignores_small_order_r`；其餘 5 項為負向單元測試 fixture 次要位元／缺欄或 hex 多打 1 字元，修正為基於合法編碼的單點破壞後以 `--only` 兩輪補跑［4/6 後 2/2］全數 caught），跑完後確認 `target/mutate` 已清空、檔案全數還原：
  - `webcrypto::asn1`（9/9）：`asn1_allows_long_form_leading_zero`、`asn1_allows_non_minimal_short_length`、`asn1_allows_negative_integer`、`asn1_allows_redundant_integer_zero`、`asn1_allows_nonzero_bit_string_unused_bits`、`asn1_allows_trailing_bytes`、`asn1_allows_pkcs8_v1_public_key`、`asn1_rsa_spki_skips_null_param`、`asn1_ecdsa_p1363_omits_sign_pad`。
  - `webcrypto::jwk`（1/1）：`jwk_uint_allows_leading_zero`。
  - `webcrypto::asymmetric`（10/10）：`ecdsa_verify_drops_p256_sha384`、`ecdh_truncate_skips_trailing_bit_mask`、`ed25519_verify_allows_small_order`、`ed25519_verify_ignores_small_order_r`、`ed25519_jwk_public_export_omits_alg`、`rsa_oaep_drops_label_on_encrypt`、`rsa_pss_checks_not_supported_before_too_large`、`rsa_import_allows_below_2048_bits`、`rsa_jwk_allows_oth_member`、`rsa_gen_rejects_bad_exponent_as_not_supported`。
  - `dom_js::crypto`（3/3）：`dom_js_big_integer_accepts_non_uint8_array`、`dom_js_rsa_keygen_copies_exponent_before_hash_getter`、`dom_js_rsa_keygen_swaps_modulus_and_exponent`。
- **找到並修掉的 bug**：
  1. `Ed25519` 初版 `exportKey("jwk")` 省略了 `alg` 欄位，由 WPT `import_export/okp_importKey_Ed25519.https.any.js` 抓出（20 項失敗）；依現行 Web Crypto 規範補上 `alg: "Ed25519"`（`X25519` 維持省略）後轉為 72/72 PASS。
  2. `aws-lc-rs` 的 Ed25519 驗簽允許部分 Edwards25519 8 階扭轉點通過 cofactorless 等式，由 WPT `sign_verify/eddsa_small_order_points.https.any.js` 抓出（5 項失敗）；於 `verify_ed25519` 針對公鑰 `A` 與簽章前半段 `R` 拒絕完整的 5 組扭轉點 `y` 座標（涵蓋全部 8 個小階點）後轉為 14/14 PASS。
- **靜態檢查與格式**：
  - `scripts/sanity.py`：`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`（615 docs）全數通過。
  - `cargo fmt` 套用完成並以 `cargo fmt --check` 確認乾淨（亦依 Rust 1.99 clippy 將 `ED25519_SMALL_ORDER_Y` 檢查改為 `.contains(&y)`，並同步更新 `mutants-3.toml` 1 處換行）。
  - `cargo clippy --workspace --all-targets -- -D warnings`：0 warnings（22.20s）。
- **Workspace 測試**：
  - `cargo test --workspace --no-fail-fast`：**68 suites，7,102 passed、0 failed、2 ignored**。
- **WPT**：
  - `--all --processes 8` 試跑第 3 段及先前受阻的 38 支測試檔（140 tests、39,516 subtests）：首輪 34,434 PASS；全部 11 支 `failures_*` 測試檔（`generateKey/failures_{ECDH,ECDSA,Ed25519,X25519,RSA-OAEP,RSA-PSS,RSASSA-PKCS1-v1_5}`、`import_export/ec_importKey_failures_{ECDH,ECDSA}`、`import_export/okp_importKey_failures_{Ed25519,X25519}`）均為 **0 項非 KEM 失敗**；`derive_bits_keys/hkdf` 與 `pbkdf2` 均已 100% 通過除 `AES-192` 外之所有子測試；`sign_verify/rsa_pkcs` 67/68 PASS（唯一失敗為 `SHA-1` 簽章）；`sign_verify/ecdsa` 295/324 PASS（僅 `P-384`＋`SHA-1` 驗簽 22 項與 7 組未暴露簽章常數）；`sign_verify/rsa_pss` 77/144 PASS（僅 `saltLength != hash_len` 55 項與 `SHA-1` 簽驗 12 項）；`import_export/rsa_importKey` 704/1056 PASS（2048／4096 bits 全過，僅 1024-bit 352 項）；`wrapKey_unwrapKey` 164/227 PASS（僅 `AES-GCM` 非 12-byte IV 63 項）。
  - 修補上述 2 處 `Ed25519` 問題後，新納管 **20 支零 `.ini` 全過檔案**至 `tests/wpt/include.txt`：`derive_bits_keys/{cfrg_curves_bits_curve25519,cfrg_curves_keys_curve25519,derive_key_and_encrypt,derived_bits_length,ecdh_bits,ecdh_keys}`、`encrypt_decrypt/rsa_oaep`、`generateKey/successes_{ECDH,ECDSA,Ed25519,RSA-OAEP,RSA-PSS,RSASSA-PKCS1-v1_5,X25519}`、`import_export/{ec_importKey,okp_importKey_Ed25519,okp_importKey_X25519}`、`sign_verify/{eddsa_curve25519,eddsa_small_order_points,hmac}`。
  - 重跑已納管的 `WebCryptoAPI/` 全目錄（39 支檔案、`python3 scripts/test.py wpt --processes 8 WebCryptoAPI/`）：**7,683 checks（7,563 subtests、120 tests）、7,683 expected、0 unexpected**（10.42s）。
- **備註**：本段未動到視窗層；其餘具既定 `1A`／`AES-192`／KEM baseline 的檔案與 `serialization/*` 留待第 4 段收尾時統一整理納管，並一併移除 `mutants-1.toml`、`mutants-2.toml`、`mutants-3.toml`。

### 第 4 段（2026-12-11，macOS Apple Silicon）

- **依賴與邊界確認**：未更動 `Cargo.toml`、`Cargo.lock`、`crates/dom_api`、`crates/dom`、`crates/renderer`、`crates/protocol`、`crates/browser`、`crates/net`、`crates/ipc`、`crates/bindings` 或 `crates/viz`（IndexedDB 與跨行程 `SerializedMessage` 直接複用 `crates/dom_js/src/serialize.rs` 的 inline `CRYPTO_KEY_TAG = b'K'`）；零新增 `unsafe`。
- **實作重點**：
  - 新增 `crates/webcrypto/src/serialize.rs`（`EncodedKey`、`encode_key_data`、`decode_key_data`）：版本 1 緊湊 little-endian 格式，編碼緩衝自建立即包入 `EncodedKey` 確保提早失敗與正常釋放時皆以 `zeroize` 清零並遮蔽 `Debug` 輸出；解碼端複用 `symmetric` 與 `asymmetric` 既有驗證函式嚴格重驗 `(key_type, extractable, usages, algorithm, material)` 並拒絕尾端殘餘 bytes，保留 `extractable: false` 與 `usages`。
  - `crates/dom_js/src/serialize.rs` 於 `ForMessage::write_host_object`／`FromMessage::read_host_object`（緊接 `DOM_EXCEPTION_TAG` 旁，不限於訊息模式以同時涵蓋 `serialize_for_storage`／IndexedDB）接上 `CRYPTO_KEY_TAG`，並將 `crates/dom_js/src/crypto.rs` 的 `wrap_key_data` 開放為 `pub(crate)`。
  - `resources/demo.html` 新增 `#crypto-demo` 面板（沿用無 `class="button"` 寫法，不影響 `demo-script` 的 `TreeWalker` 按鈕清單），並新增 `tests/scenarios/web-crypto.txt` 與 `tests/scenarios/pages/web-crypto.html`（以 `navigate-paused pages/web-crypto.html 65536 0` 透過 `http://127.0.0.1:<port>/` 取得 potentially trustworthy tuple origin，涵蓋 `digest`、`AES-GCM`、`Ed25519`、`ECDH` 與非匯出 `CryptoKey` 經 `structuredClone`、`MessageChannel`、IndexedDB 往返）。
- **新測試**：
  - `crates/webcrypto/src/lib.rs`：新增 `key_data_binary_serialization_round_trips_and_rejects_corruption`（累計 12/12 passed，0.07s）。
  - `crates/dom_js/tests/it/web_crypto.rs`：新增 `crypto_key_structured_clone_and_message_channel_preserve_metadata_and_reject_transfer`（累計 12/12 passed，0.06s）。
- **情境測試**（`python3 scripts/test.py scenarios web-crypto demo-script`）：**2 runs, 0 failed**（`demo-script`、`web-crypto` 均通過）。
- **WPT**：
  - 先以 `python3 scripts/test.py wpt --all --processes 8` 試跑 21 支新檔（12 支核心 `serialization/`＋9 支核心功能檔；64 tests、30,626 subtests、30,690 checks）：全部 8 支非 AES 的 `serialization/` 檔（`ecdh`、`ecdsa`、`ed25519`、`hmac`、`rsa-oaep`、`rsa-pss`、`rsassa-pkcs1-v1_5`、`x25519`）零 `.ini` 全過；4 支 AES 的 `serialization/` 檔僅失敗 `{length: 192, name: AES-*}`（每檔 HTML／Worker 各 1 項）；9 支核心功能檔共計其餘失敗全數經逐條比對確認為 0 項未歸類失敗（3,984/3,984 皆屬既定 `AES-192` 或 `aws-lc-rs` safe API 邊角）。
  - 將 21 支檔案依字母序加入 `tests/wpt/include.txt`（`WebCryptoAPI/` 累計 **60 支核心測試檔**：40 支零 `.ini`、20 支附原因標頭 `.ini`），16 支僅餘 KEM `KeyUsage` enum 失敗的 `failures_*` 檔與 `.tentative`／`Ed448`／`X448` 檔依決定 `4-2A` 不納管並記錄於 `tests/wpt/README.md`。
  - 重跑已納管的 `WebCryptoAPI/` 全目錄（`python3 scripts/test.py wpt --no-build --processes 8 WebCryptoAPI/`）：**38,373 checks（38,189 subtests、184 tests）、38,373 expected、0 unexpected**（12.49s）。
- **Mutation test**（`python3 scripts/test.py mutate rfcs/0193-web-crypto/mutants-4.toml --keep-going`）：**17 / 17 非等價變異 caught**（18 項中唯一 `missed` 的 `serialize_allows_empty_rsa_private_usages` 為等價變異——`crates/webcrypto/src/asymmetric.rs` 的 `build_rsa_private_key` 內部已強制呼叫 `validate_non_empty_usages(usages)?`），跑完後確認 `target/mutate` 已清空、檔案全數還原，並已刪除暫存的 `mutants-1.toml`、`mutants-2.toml`、`mutants-3.toml` 與 `mutants-4.toml`：
  - `webcrypto::serialize`（15/15 非等價）：`serialize_skips_version_check`、`serialize_accepts_invalid_extractable_byte`、`serialize_drops_extractable_flag_on_encode`、`serialize_allows_extractable_kdf`、`serialize_allows_empty_aes_usages`、`serialize_allows_aes_secret_length_mismatch`、`serialize_skips_hmac_bit_length_validation`、`serialize_allows_rsa_public_modulus_mismatch`、`serialize_allows_rsa_public_exponent_mismatch`、`serialize_allows_rsa_private_modulus_mismatch`、`serialize_allows_rsa_private_exponent_mismatch`、`serialize_skips_ec_public_curve_check`、`serialize_allows_ec_private_mismatched_public_point`、`serialize_allows_okp_private_mismatched_public_key`、`serialize_allows_trailing_bytes`。
  - `dom_js::serialize`（2/2）：`dom_js_skips_write_crypto_key`、`dom_js_skips_read_crypto_key`。
- **靜態檢查與格式**：
  - `cargo fmt` 套用完成並以 `cargo fmt --check` 確認乾淨。
  - `cargo clippy --workspace --all-targets -- -D warnings`：0 warnings（17.07s）。
  - `scripts/sanity.py`：`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`（615 docs）全數通過。
- **Workspace 測試**：
  - `cargo test --workspace --no-fail-fast`：68 suites，**7,102 passed、2 failed、2 ignored**（`webcrypto` 12/12、`dom_js` 全過；2 項失敗均在 `shell --test it`）：
    - `blob_registry::indexed_db_blobs_persist_across_reopen_self_copy_delete_and_keypaths`（`open profile 2: InUse`）：單獨重跑通過。
    - `webdriver::frames_of_another_site_are_worked_in`（`crates/shell/tests/it/webdriver.rs:76:5`，HTTP 400 `element not interactable: the element isn't in view`）：重跑 2 次亦重現；該測頁為靜態跨站 `iframe`＋`<button>`、與 Web Crypto 無關，屬本 repo 既有跨行程 `SynchronizeChildVisualProperties` 時序競態（曾記於 RFC 0154、0157、0162、0163、0166、0172、0178、0183、0184、0186、0189）。
- **文件同步與備註**：已更新 `docs/limitations.md`、`crates/webcrypto/README.md`、`tests/wpt/README.md`、`rfcs/0193-web-crypto/README.md` 與 `rfcs/README.md`（標記 ✅ 已完成：`2026-12-11`）。本段未動到視窗層；未執行 `bench.py speedometer`。
- **Rebase 至最新 `main`（`687f1e66`，含 RFC 0192、RFC 0194、RFC 0195 草稿與 `sanity.py docs` 更新）後補跑驗證**：僅解決 `crates/dom_api/src/interfaces.rs` 匯入清單與 `rfcs/README.md` 索引列衝突；`cargo fmt --check` 通過、`scripts/sanity.py` 全部 7 項通過（619 docs）、`cargo clippy --workspace --all-targets -- -D warnings` 0 warnings（40.86s）、受影響與交集 6 個 crate（`webcrypto`、`dom`、`dom_api`、`dom_js`、`dom_wasm`、`renderer`，11 suites）全數通過（1,835 passed、1 ignored，另 `collections::testharness_runs` 因讀取外部 WPT 路徑補跑後 1/1 passed）。

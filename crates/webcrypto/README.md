# `webcrypto`

對應 Chromium 的 `components/webcrypto`，在 sandbox 內的 renderer 側提供與 DOM 及 JS 引擎無關的 Web Cryptography API 核心型別與運算執行入口（無 workspace 內部依賴，純 safe Rust，底層複用 `aws-lc-rs`）。

## 模組內容

- `HashAlgorithm`、`AesAlgorithm`、`RsaAlgorithm`、`EcCurve`、`EcAlgorithm`、`OkpAlgorithm`、`KeyFormat`：演算法名稱採嚴格 ASCII 不分大小寫（避免 `U+212A` 等非 ASCII 摺疊誤配），`EcCurve`（`P-256`、`P-384`、`P-521`）與 `KeyFormat` 區分大小寫。
- `KeyType`、`KeyUsages`、`KeyAlgorithm`、`KeyMaterial`、`KeyData`：`CryptoKey` 底層的不可變資料描述；對稱與私密金鑰材料於 `Drop` 時以 `zeroize` 清除並在 `Debug` 輸出中遮蔽。`KeyUsages::to_canonical_names` 依 Web Cryptography 規範固定順序回傳用途字串。
- `asn1`：嚴格最小長度且有巢狀深度上限的 ASN.1 DER 編解碼器（`spki`、`pkcs8` v1／RFC 8410 v2、`RSAPublicKey`／`RSAPrivateKey`、RFC 5915 `ECPrivateKey`，以及 ECDSA IEEE P1363 轉 DER）。
- `symmetric`：實作 `AES-GCM`（12-byte IV、128-bit tag）、`AES-CBC`、`AES-CTR`（兩段切分實作 1–128 bit 右側 counter wrap）、`AES-KW`（Key Wrap）、`HMAC`（任意正整數 bit `length`，產生上限 1 MiB）、`HKDF` 與 `PBKDF2`，並作為 `encrypt`／`decrypt`／`sign`／`verify`／`generate_key`／`derive_bits`／`derive_key`／`import_key`／`export_key`／`wrap_key`／`unwrap_key` 的統一分派入口。刻意拒絕 192-bit AES（`OperationError`）。
- `asymmetric`：實作 `RSASSA-PKCS1-v1_5`、`RSA-PSS`、`RSA-OAEP`（統一模數範圍 `2048..=8192` bits）、`ECDSA`（5／12 簽章、經 DER 轉碼支援 11／12 驗簽）、`ECDH`（含非位元組對齊 bit 截斷遮罩與 SEC1 壓縮公鑰正規化）、`Ed25519`（拒絕 8 個小階扭轉點、JWK 匯出附 `alg: "Ed25519"`）與 `X25519`（拒絕全零共享密鑰）。
- `jwk`：完整 18 欄位的 `JsonWebKey`（含 `RsaOtherPrimesInfo`）、嚴格無 padding base64url（及 `Base64urlUInt`／定長）編解碼、`use`／`key_ops`（含重複項檢查）／`ext` 共通驗證，以及僅供 `wrapKey`／`unwrapKey` 使用的 UTF-8 JSON（無 BOM、嚴格型別）序列化與解析。
- `serialize`：版本 1 的緊湊 little-endian `CryptoKey` 二進位編解碼器（`EncodedKey` 於 `Drop` 時以 `zeroize` 清除並在 `Debug` 輸出中遮蔽，`encode_key_data`／`decode_key_data`），供 HTML structured serialization 與 IndexedDB 複用；解碼端嚴格重驗版本、欄位範圍、演算法與金鑰材料一致性並拒絕尾端殘餘 bytes。
- `CryptoOp`、`CryptoResult`、`CryptoError`、`CryptoErrorKind`、`CryptoJob`：呼叫端同步依 WebIDL 字典順序正規化並複製輸入快照後交給背景執行緒 `CryptoWorker` 的純資料訊息。
- `execute(op)`：於背景執行緒呼叫 `aws-lc-rs` 執行全部 12 個 `SubtleCrypto` 操作。
- `digest(algorithm, data)`：同步的 SHA-1／256／384／512，給要在當下得到結果的呼叫端（CSP 的 inline 內容的 hash）；`execute` 的 `digest` 也用它。

## 測試

```sh
cargo test -p webcrypto
```

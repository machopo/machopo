# `webcrypto`

對應 Chromium 的 `components/webcrypto`，在 sandbox 內的 renderer 側提供與 DOM 及 JS 引擎無關的 Web Cryptography API 核心型別與運算執行入口（無 workspace 內部依賴，純 safe Rust，底層複用 `aws-lc-rs`）。

## 模組內容

- `HashAlgorithm`、`AesAlgorithm`、`KeyFormat`：支援 `SHA-1`、`SHA-256`、`SHA-384`、`SHA-512` 與 `AES-CTR`、`AES-CBC`、`AES-GCM`、`AES-KW`，名稱比對採嚴格 ASCII 不分大小寫（避免 `U+212A` 等非 ASCII 摺疊誤配）。
- `KeyType`、`KeyUsages`、`KeyAlgorithm`、`KeyMaterial`、`KeyData`：`CryptoKey` 底層的不可變資料描述；私密與對稱金鑰位元組於 `Drop` 時以 `zeroize` 清除。`KeyUsages::to_canonical_names` 依 Web Cryptography 規範固定順序回傳用途字串。
- `symmetric`：實作 `AES-GCM`（12-byte IV、128-bit tag）、`AES-CBC`、`AES-CTR`（兩段切分實作 1–128 bit 右側 counter wrap）、`AES-KW`（Key Wrap）、`HMAC`（任意正整數 bit `length`，產生上限 1 MiB）、`HKDF` 與 `PBKDF2` 的 `encrypt`／`decrypt`／`sign`／`verify`／`generate_key`／`derive_bits`／`derive_key`／`import_key`／`export_key`／`wrap_key`／`unwrap_key`。刻意拒絕 192-bit AES（`OperationError`）。
- `jwk`：`JsonWebKey` 具型別欄位、嚴格無 padding base64url 編解碼、`use`／`key_ops`（含重複項檢查）／`ext` 共通驗證，以及僅供 `wrapKey`／`unwrapKey` 使用的 UTF-8 JSON（無 BOM、嚴格型別）序列化與解析。
- `CryptoOp`、`CryptoResult`、`CryptoError`、`CryptoErrorKind`、`CryptoJob`：呼叫端同步依 WebIDL 字典順序正規化並複製輸入快照後交給背景執行緒 `CryptoWorker` 的純資料訊息。
- `execute(op)`：於背景執行緒呼叫 `aws-lc-rs` 執行全部 12 個 `SubtleCrypto` 操作。

## 測試

```sh
cargo test -p webcrypto
```

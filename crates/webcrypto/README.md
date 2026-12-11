# `webcrypto`

對應 Chromium 的 `components/webcrypto`，在 sandbox 內的 renderer 側提供與 DOM 及 JS 引擎無關的 Web Cryptography API 核心型別與運算執行入口（無 workspace 內部依賴，純 safe Rust，底層複用 `aws-lc-rs`）。

## 模組內容

- `HashAlgorithm`：支援 `SHA-1`、`SHA-256`、`SHA-384`、`SHA-512`，名稱比對採嚴格 ASCII 不分大小寫（避免 `U+212A` 等非 ASCII 摺疊誤配）。
- `KeyType`、`KeyUsages`、`KeyAlgorithm`、`KeyMaterial`、`KeyData`：`CryptoKey` 底層的不可變資料描述；私密與對稱金鑰位元組於 `Drop` 時以 `zeroize` 清除。`KeyUsages::to_canonical_names` 依 Web Cryptography 規範固定順序回傳用途字串。
- `CryptoOp`、`CryptoResult`、`CryptoError`、`CryptoErrorKind`、`CryptoJob`：呼叫端同步正規化並複製輸入快照後交給背景執行緒 `CryptoWorker` 的純資料訊息。
- `execute(op)`：於背景執行緒呼叫 `aws-lc-rs` 執行密碼學運算（目前實作 `digest`）。

## 測試

```sh
cargo test -p webcrypto
```

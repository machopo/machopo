# `os_crypt`

作業系統金鑰庫主金鑰管理與 AES-256-GCM 信封加密（對應 Chromium 的 `//components/os_crypt`、`OSCryptAsync`）。純 safe Rust（`#![forbid(unsafe_code)]`），僅供 Browser 側使用（`sanity.py boundary` 禁止 renderer 側依賴）。

## 運作方式

1. **單一作業系統主金鑰（KEK）**：`SystemKeyProvider` 透過 `keyring` v3 在作業系統金鑰庫保存單一條目（service `"machopo Safe Storage"`、account `"machopo"`，標準 base64 編碼的 32-byte 隨機金鑰）：
   - macOS：Keychain（`apple-native`，復用 `security-framework`）
   - Windows：Windows Credential Manager（`windows-native`）
   - Linux：Freedesktop Secret Service（`async-secret-service` + `crypto-rust`，純 Rust `zbus`，不依賴 `libdbus` 或系統 OpenSSL）
2. **每資料庫獨立 DEK（信封加密）**：`Encryptor::init(provider, wrapped_dek)` 在背景執行緒向 `KeyProvider` 取得 KEK：
   - 新資料庫（`wrapped_dek == None`）：以 `getrandom` 產生隨機 256-bit DEK，用 KEK 以 AES-256-GCM（`k10` 前綴＋12-byte 隨機 nonce＋專用 AAD `machopo:os_crypt:dek:v1`）包裝成 63-byte blob 交由呼叫端存入資料庫 `meta` 表。
   - 既有資料庫（`wrapped_dek == Some(blob)`）：驗證前綴、長度與 GCM tag 解出 DEK；驗簽失敗回傳 `InitError::KeyMismatch`（不混同金鑰庫不可用的 `InitError::Unavailable`）。
3. **值加解密**：`Encryptor::encrypt(plaintext, aad)` 與 `decrypt(ciphertext, aad)` 以 `aws-lc-rs` AES-256-GCM 加解密（`m10` 前綴＋12-byte 隨機 nonce＋密文＋16-byte tag），所有金鑰與解密結果皆以 `zeroize::Zeroizing` 於 drop 時覆寫清零。
4. **嚴格 fail-closed**：金鑰庫不可用、鎖定、權限拒絕或內容損毀一律回傳 `KeyProviderError::Unavailable`，絕不靜默退回明文或硬編碼金鑰；自動化測試與 `--use-mock-keychain` 顯式使用 `MockKeyProvider`。

## 測試

```sh
cargo test -p os_crypt
```

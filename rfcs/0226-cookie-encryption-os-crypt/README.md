# RFC 0226：Cookie 磁碟靜態加密與 OS 金鑰庫（`os_crypt`）

- 開始日期：2026-12-17
- 狀態：✅ 已完成：2026-12-17（驗收、突變測試與實機驗證結果見 [progress.md](progress.md)）
- 細節：無

## 摘要

新增零 `unsafe` 的獨立工作區 crate `os_crypt`（對照 Chromium `//components/os_crypt`），統一以 `keyring` v3 銜接三平台作業系統金鑰庫（macOS Keychain、Windows Credential Manager、Linux Freedesktop Secret Service），搭配工作區既有的 `aws-lc-rs`、`zeroize`、`getrandom` 與 `base64` 實作**信封加密（Envelope Encryption）**。作業系統金鑰庫僅存放單一應用程式 KEK（`machopo Safe Storage` / `machopo`）；每個磁碟 profile 各自產生隨機 256-bit DEK，以 KEK 加密後（`k10` 前綴）存入該 profile `Cookies` 資料庫的 `meta` 表，於背景 `CookieStore` 執行緒啟動時解密常駐記憶體（drop 時清零）。`net` 透過極窄的 `CookieCryptoDelegate` / `CookieValueCrypto` trait 與 `os_crypt` 解耦，將 `Cookies` SQLite 升級至 schema v3（清除舊明文列、移除 `value` 明文欄、新增 `encrypted_value BLOB` 與 `meta` 表，並對升級後的檔案執行一次 `VACUUM` 清殘頁），以 AES-256-GCM（`m10` 前綴＋12-byte 隨機 nonce＋密文＋16-byte tag）加密每筆 Cookie 值，並將完整主鍵（`host_key`、`top_frame_site_key`、`has_cross_site_ancestor`、`name`、`path`）綁入 GCM AAD 防跨站與同站置換。全路徑採嚴格 fail-closed（絕不靜默寫明文或假加密）：金鑰庫不可用／遭拒時保護原檔不動、退回僅記憶體；金鑰庫可用但 `meta` DEK 驗簽確定失敗時改名留底 `Cookies.undecryptable` 並重建新庫。`shell` 預設接真實 OS 金鑰庫，並提供與 Chromium 同名的 `--use-mock-keychain` 旗標供自動化測試、無頭 CI 與無 keyring 的極簡 Linux 明確 opt-in。

## 動機

現況（2026-12-17，`main`）：

- machopo 已支援持久 Cookie（[RFC 0107](../0107-storage-key-web-storage-cookies/README.md)）與完整的 Cookie 登入／登出協定（[RFC 0221](../0221-cookie-protocol-and-clear-site-data/README.md)：`SameSite` 2 分鐘 `Lax-allowing-unsafe`、`Priority` 6 輪淘汰、`Clear-Site-Data`），已可正常完成真實網站（如 Google 帳戶）登入並跨重開記住登入狀態。
- 然而，`crates/net/src/cookies/sqlite_persistent_cookie_store.rs` 目前將所有持久 Cookie 的 `value` 以**明文**寫入 profile 資料夾的 `Cookies` SQLite（schema v2）。任何同機可讀取 profile 目錄的程式或備份掃描工具，不經作業系統金鑰庫即可直接撈取使用者的登入 session token（如 Google `SID` / `__Secure-1PSID`）。
- 同時，既有測試（`crates/browser/tests/it/cookies.rs`、`crates/shell/tests/it/automation_pipe.rs` 等）在無頭 Linux CI 與鎖定 Keychain 的 macOS CI 上操作磁碟 `--user-data-dir`，導入 OS 金鑰庫時必須確保測試完全隔離、絕不彈出授權視窗或污染本機真實金鑰庫。

### 目標

1. 新增純 safe Rust（零 `unsafe`、不放寬 `sanity.py unsafe` 白名單）且啟用不可信輸入 panic lint 的 `os_crypt` crate，提供：
   - `SecretKey`（`Zeroizing<[u8; 32]>`、遮罩 `Debug` 輸出）與 `KeyProvider` trait；
   - 基於 `keyring` v3 的 `SystemKeyProvider`（macOS `apple-native` 復用既有的 `security-framework`；Windows `windows-native`；Linux `async-secret-service` + `crypto-rust`，走純 Rust `zbus` 並仍以同步 `Entry` 介面呼叫，完全不依賴 `libdbus`／OpenSSL 系統 C 函式庫）；
   - `MockKeyProvider`（固定／自訂測試金鑰）與 `FailingKeyProvider`；
   - `Encryptor`：以 `aws-lc-rs` AES-256-GCM 實作信封金鑰包裝（`k10` 前綴＋專用 AAD）與 Cookie 值加解密（`m10` 前綴＋呼方 AAD）。
2. 於 `crates/net` 新增 `CookieCryptoDelegate`／`CookieValueCrypto` trait 與 `NetworkContextParams::cookie_crypto`，維持 `net` 零平台／零金鑰庫依賴；將 `SqlitePersistentCookieStore` 升級至 schema v3：
   - `DELETE FROM cookies`、`ALTER TABLE cookies DROP COLUMN value`、`ALTER TABLE cookies ADD COLUMN encrypted_value BLOB NOT NULL DEFAULT x''`、`CREATE TABLE meta (key TEXT PRIMARY KEY NOT NULL, value BLOB NOT NULL)`，並於 v1／v2 升 v3 後執行一次 `VACUUM` 擦除磁碟舊頁殘留；
   - 以 length-prefixed 完整主鍵（`host_key`、`top_frame_site_key`、`has_cross_site_ancestor`、`name`、`path`）為 GCM AAD 加解密每筆 Cookie；
   - 嚴格 fail-closed：`cookie_crypto` 為 `None` 或回傳 `Unavailable` 時絕不改動／遷移原 `Cookies` 檔並退回僅記憶體；回傳 `KeyMismatch` 時將原檔改名留底為 `Cookies.undecryptable`（並清殘留 `-journal`）後重建全新加密庫與新 DEK（最多重試一次）；單列密文毀損或 AAD 驗簽失敗則記錄 `tracing::warn!` 並略過該列。
3. 於 `crates/browser` 實作 `os_crypt` 至 `net::CookieCryptoDelegate` 的薄橋接並匯出 `system_cookie_crypto()`、`mock_cookie_crypto()` 等工廠函式；於 `crates/shell` 預設替磁碟 profile 接上真實 OS 金鑰庫，並新增 `--use-mock-keychain` 命令列選項（更新 `machopo --help` 與測試），同時維持 in-memory profile 絕不碰觸 OS 金鑰庫。
4. 補齊 `os_crypt`、`net`、`browser`、`shell` 的單元、跨行程磁碟重開 E2E 與 mutation test，並在 macOS 真視窗手動驗證 Keychain 授權與 Google 登入跨重開持久化。

### 不在範圍內

- **既有 v2 明文 Cookie 無痛遷移**：依決定 4C，v2 → v3 升級時直接清除舊明文列並 `VACUUM`，使用者重登一次即可取得全新加密儲存，不保留明文讀取通道。
- **Windows App-Bound Encryption（COM 系統服務）或本機 DPAPI 自寫 FFI**：依決定 1A 與 2A，Windows 統一透過 `keyring` v3 走 Windows Credential Manager，維持工作區零新增 `unsafe`。
- **HTTP cache、Web Storage（`localStorage`）、IndexedDB 或其他檔案的磁碟加密**：Chromium 亦不對 HTTP cache／Web Storage／IndexedDB 走 `os_crypt`；日後若實作密碼管理器或其他憑證儲存，可直接複用 `os_crypt`。
- **Storage Access API、第三方 Cookie 例外 UI 與 `CookieStore` API**：另開獨立 RFC。
- **既有加密列的背景金鑰輪換（re-encryption）**：本 RFC 透過 `m10`／`k10` 版本前綴與信封加密架構預留未來多版本共存空間，暫不實作線上輪換排程。

### 預計解決的 `docs/limitations.md` 條目

- 「網路」→ Cookie：
  - 移除「持久的 cookie 寫進 profile 的 `Cookies` 資料庫（schema v2），值是明文（Chrome 用作業系統的金鑰庫加密）：能讀 profile 資料夾的程式就拿得到登入狀態」，改述 schema v3 透過 OS 金鑰庫信封加密（AES-256-GCM＋完整主鍵 AAD）、嚴格 fail-closed、`Cookies.undecryptable` 備份重建與 `--use-mock-keychain`，並記明剩餘限制（Windows 走 Credential Manager 而非 DPAPI／App-Bound Encryption；無 keyring daemon 的 Linux 預設僅記憶體，需安裝 Secret Service 或明確帶 `--use-mock-keychain`；首次跨 profile 並發建立 OS KEK 的極端競態）。

## 設計概要

對 machopo 使用者而言：

- **預設安全落盤**：以視窗模式啟動 `machopo`（使用預設 profile 或 `--user-data-dir`）時，系統金鑰庫首次會建立一筆 `machopo Safe Storage`（帳號 `machopo`）條目；之後所有持久 Cookie 以 AES-256-GCM 密文存入 `Cookies` 資料庫，檔案中不出現明文值。即使本機其他程序複製了 `Cookies` 檔，沒有作業系統金鑰庫授權仍無法解開。
- **無頭／測試／極簡環境可控**：
  - `--remote-debugging-pipe` 預設採記憶體 profile，完全不碰觸 OS 金鑰庫；
  - 傳入 `--use-mock-keychain` 時，以固定模擬 KEK 執行相同的信封加密與 v3 SQLite 寫入／解密流程，供自動化測試、無頭 CI 或沒裝 Secret Service daemon 的極簡 Linux 明確選擇使用。
- **異常保護不丟檔也不靜默降級**：
  - 若在 macOS Keychain 授權視窗點選「拒絕」、Keychain 鎖定、或 Linux 未啟動 Secret Service，machopo 不會改動或清除既有的 `Cookies` 檔，改在本次工作階段將 Cookie 保留於記憶體並輸出警告；
  - 若使用者刻意刪除了系統金鑰庫中的 `machopo Safe Storage` 條目，或將 profile 資料夾搬到另一台電腦導致既有 `meta` DEK 確定驗簽失敗，machopo 會把原檔改名為 `Cookies.undecryptable` 留底，再自動建立全新加密資料庫讓新登入可繼續持久化。

對改 machopo 程式的人而言：

- 依賴方向維持清晰單向：`shell` → `browser` → (`net`, `os_crypt`)，`net` 與 `os_crypt` 互不相依。
- 任何需要磁碟持久化 Cookie 的 `NetworkContextParams` 必須明確傳入 `cookie_crypto: Some(...)`；`None` 在磁碟 profile 下會安全退回僅記憶體，從型別與呼叫端根絕漏接加密器就寫出明文的可能。

## 詳細設計

### 1. `os_crypt` crate（對照 Chromium `//components/os_crypt`）

新增工作區成員 `os_crypt` crate，繼承 `[workspace.lints]`（`unsafe_code = "deny"` 與整數溢位規則），並於 crate 根開啟 browser 端不可信輸入五項 panic lint（`unwrap_used`、`expect_used`、`indexing_slicing`、`panic`、`unreachable`）。

依賴項（於根 `Cargo.toml` 集中宣告）：
- 既有 workspace crate：`aws-lc-rs`、`zeroize`、`getrandom`、`base64`、`tracing`。
- 新增外部 crate：`keyring` v3，依目標平台啟用最小 feature：
  - `cfg(target_os = "macos")`：`apple-native`（復用 `Cargo.lock` 既有的 `security-framework`）
  - `cfg(windows)`：`windows-native`
  - `cfg(all(unix, not(target_os = "macos")))`：`async-secret-service`、`crypto-rust`（純 Rust `zbus` + RustCrypto，`keyring` 內部封裝成同步 `Entry` 介面，不依賴 `libdbus-1` 或系統 OpenSSL；原規劃寫 `sync-secret-service`，實測 `cargo tree --target x86_64-unknown-linux-gnu` 發現該 feature 走 `dbus-secret-service` 會拉入 `libdbus-sys` C 依賴，遂改採 `async-secret-service`）

核心型別與格式：

```rust
pub const KEY_LEN: usize = 32;
pub const NONCE_LEN: usize = 12;
pub const TAG_LEN: usize = 16;
pub const CIPHERTEXT_PREFIX: &[u8; 3] = b"m10";
pub const WRAPPED_KEY_PREFIX: &[u8; 3] = b"k10";
const WRAPPED_KEY_AAD: &[u8] = b"machopo:os_crypt:dek:v1";
```

- `SecretKey(Zeroizing<[u8; KEY_LEN]>)`：實作紅塗 `Debug`（`"SecretKey([REDACTED])"`），不實作 `Display` 或 `Serialize`，drop 時自動覆寫清零。
- `KeyProvider` trait（`Send + Sync`）：
  - `fn load_or_create_master_key(&self) -> Result<SecretKey, KeyProviderError>`
- `KeyProviderError`：
  - `Unavailable(String)`：OS 金鑰庫無服務、鎖定、權限拒絕、I/O 失敗，或系統回傳之條目無法解碼為 32-byte 金鑰（不覆寫使用者原本的金鑰庫條目）。
- `SystemKeyProvider`：
  - 預設 service `"machopo Safe Storage"`、user `"machopo"`。
  - `get_password()`：
    - `Ok(encoded)` → 標準 base64 解碼並檢查長度等於 32 bytes，回傳 `SecretKey`（`encoded` 與中介 buffer 皆以 `Zeroizing` 保管）。
    - `Err(keyring::Error::NoEntry)` → 以 `getrandom` 產生 32-byte 隨機 KEK，base64 編碼後呼叫 `set_password()` 寫回金鑰庫（寫回失敗轉 `Unavailable`），再回傳 `SecretKey`。
    - 其他 `keyring::Error`（`NoStorageAccess`、`PlatformFailure`、`Ambiguous` 等）→ 一律回傳 `KeyProviderError::Unavailable(...)`。
- `MockKeyProvider`：
  - `MockKeyProvider::default()` 使用固定 32-byte 測試常數 KEK；`MockKeyProvider::from_key([u8; KEY_LEN])` 供測試跨金鑰不符情境。絕不碰觸系統金鑰庫。
- `FailingKeyProvider`：固定回傳 `KeyProviderError::Unavailable`，供測試 fail-closed。
- `Encryptor`：
  - `Encryptor::init(provider: &dyn KeyProvider, wrapped_dek: Option<&[u8]>) -> Result<(Self, Option<Vec<u8>>), InitError>`：
    - 先向 `provider.load_or_create_master_key()` 取 KEK，失敗回傳 `InitError::Unavailable(msg)`。
    - 若 `wrapped_dek == Some(blob)`：檢核長度 `3 + 12 + 32 + 16 = 63` bytes 與 `WRAPPED_KEY_PREFIX` (`b"k10"`)，以 KEK 與 `WRAPPED_KEY_AAD` 執行 AES-256-GCM 解密；失敗回傳 `InitError::KeyMismatch`，成功回傳 `(Encryptor::from_dek(dek), None)`。
    - 若 `wrapped_dek == None`：以 `getrandom` 產生新 32-byte DEK，以 KEK、12-byte 隨機 nonce 與 `WRAPPED_KEY_AAD` 包裝成 63-byte `b"k10" || nonce || ciphertext[32] || tag[16]`，回傳 `(Encryptor::from_dek(dek), Some(wrapped))`。
  - `encrypt(&self, plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>, CryptoError>`：
    - 產生 12-byte 隨機 nonce，以 DEK 執行 AES-256-GCM 並帶入 `Aad::from(aad)`，輸出 `b"m10" || nonce[12] || ciphertext[N] || tag[16]`（包含空字串 `N = 0` 亦輸出 31-byte 合法密文）。
  - `decrypt(&self, ciphertext: &[u8], aad: &[u8]) -> Result<Zeroizing<Vec<u8>>, CryptoError>`：
    - 檢核 `ciphertext.len() >= 3 + 12 + 16` 與前綴 `b"m10"`，切分 nonce 與密文＋tag，驗證 GCM tag 與 `Aad::from(aad)`，回傳 `Zeroizing<Vec<u8>>`。

### 2. `net` 的加密抽象與 `Cookies` SQLite schema v3（`crates/net`）

`crates/net` 不依賴 `os_crypt` 或 `keyring`，僅在 `crates/net/src/cookies/` 定義抽象介面並自 `net` 根匯出：

```rust
pub enum CookieCryptoInit {
    Ready {
        crypto: Box<dyn CookieValueCrypto>,
        wrapped_key: Option<Vec<u8>>,
    },
    Unavailable(String),
    KeyMismatch(String),
}

pub trait CookieCryptoDelegate: Send + Sync {
    fn init(&self, wrapped_key: Option<&[u8]>) -> CookieCryptoInit;
}

pub trait CookieValueCrypto: Send {
    fn encrypt(&self, plaintext: &str, aad: &[u8]) -> Option<Vec<u8>>;
    fn decrypt(&self, ciphertext: &[u8], aad: &[u8]) -> Option<String>;
}
```

- `NetworkContextParams` 新增 `pub cookie_crypto: Option<Arc<dyn CookieCryptoDelegate>>`（預設 `None`）。
  - `data_directory` 為 `Some` 但 `cookie_crypto` 為 `None` 時，`NetworkContext` 記錄 `tracing::warn!` 並以純記憶體 `CookieJar` 啟動，不開啟也不建立 `Cookies` 檔案。

#### SQLite schema v3 與 AAD 編碼

`crates/net/src/cookies/sqlite_persistent_cookie_store.rs` 的 `MIGRATIONS` 新增第 3 條（v2 → v3）：

```sql
DELETE FROM cookies;
ALTER TABLE cookies DROP COLUMN value;
ALTER TABLE cookies ADD COLUMN encrypted_value BLOB NOT NULL DEFAULT x'';
CREATE TABLE meta (
    key TEXT PRIMARY KEY NOT NULL,
    value BLOB NOT NULL
);
```

完整主鍵 AAD（`row_aad(row: &RowKey) -> Vec<u8>`）：
- 以固定域分隔前綴 `b"machopo:cookie:v1"` 開頭，依序寫入 `host_key`、`top_frame_site_key`、`name`、`path`（每個字串前加 `u32` little-endian 位元組長度）與 1-byte `has_cross_site_ancestor`（`0u8` / `1u8`）。
- 由於每段皆有精確長度前綴，編碼對 `RowKey` 具單射性，不存在分隔字元碰撞問題；跨網域、跨 CHIPS 分區、跨名稱或跨路徑複製密文皆無法通過 GCM 驗簽。

#### 啟動初始化與錯誤處理流程（背景 `CookieStore` 執行緒）

`SqlitePersistentCookieStore::open` 接收 `crypto: Arc<dyn CookieCryptoDelegate>`，所有金鑰庫 I/O 與 SQLite I/O 皆發生在背景 `CookieStore` 執行緒（絕不阻塞 UI 與網路執行緒）：

1. 若 `dir/Cookies` 尚不存在，先呼叫 `crypto.init(None)`，確認金鑰庫成功回傳 `Ready { crypto, wrapped_key: Some(wrapped) }` 後才執行 `Database::open`、`migrate(MIGRATIONS)` 與寫入 `meta`，避免金鑰庫不可用時留下空檔。
2. 若 `dir/Cookies` 已存在，開啟 `Database::open(Some(dir), "Cookies")`（毀損非資料庫檔案依既有規則留底為 `Cookies.corrupt` 重建），檢查 `old_version = database.version()`：
   - 若 `old_version > 3`：依既有 `sql::Error::Newer` 退回記憶體模式並警告。
   - **若 `old_version < 3`**（全新 `v0` 或舊明文 `v1`/`v2`）：
     - **先呼叫 `crypto.init(None)`**，避免在金鑰庫失敗時先破壞既有 v1/v2 檔案。
     - `Unavailable(msg)` → 關閉連線不動檔案、記錄警告、退回僅記憶體模式。
     - `KeyMismatch(_)` → 不應發生於 `None`；保守視為不可用、退回僅記憶體模式。
     - `Ready { crypto, wrapped_key: Some(wrapped) }` → 執行 `database.migrate(MIGRATIONS)`，寫入 `INSERT OR REPLACE INTO meta (key, value) VALUES ('os_crypt_key', ?1)`；若 `old_version > 0`（曾有舊明文資料），額外執行一次 `VACUUM` 擦除磁碟舊頁殘留。
   - **若 `old_version == 3`**：
     - 讀取 `SELECT value FROM meta WHERE key = 'os_crypt_key'`（`Option<Vec<u8>>`）；若 `meta` 缺金鑰但 `cookies` 表已有資料列，直接判定為 `KeyMismatch`，否則呼叫 `crypto.init(stored.as_deref())`。
     - `Unavailable(msg)` → 關閉連線不動原檔、記錄警告、退回僅記憶體模式。
     - `KeyMismatch(msg)` → 記錄警告，關閉連線，將 `Cookies` 改名留底為 `Cookies.undecryptable`（Windows 上先刪既有的舊 `Cookies.undecryptable` 再改名，並刪殘留 `Cookies-journal`），重新呼叫一次新建流程（`init_fresh_database`）寫入新 `meta`；若此單次重建仍失敗則退回僅記憶體（不無限重試）。
     - `Ready { crypto, wrapped_key }` → 若 `wrapped_key` 為 `Some(wrapped)`（例如空庫缺 `meta`），寫入 `meta`；接著執行 `load`。
3. `load`：
   - 先刪過期列，再查出全部列並以 `row_aad` 呼叫 `crypto.decrypt(&encrypted_value, &aad)`。
   - 單列解密失敗、非合法 UTF-8 或 `CanonicalCookie::from_storage` 失敗時，記錄 `tracing::warn!` 並略過該列，其餘正常 Cookie 照常載入。
4. `add`（`commit` transaction 內）：
   - 以 `row_aad(&row)` 呼叫 `crypto.encrypt(cookie.value(), &aad)` 寫入 `encrypted_value`；若加密意外失敗則記錄警告並略過該列（絕不寫明文）。

### 3. `browser` 橋接與 `shell` CLI（`crates/browser`、`crates/shell`）

- `crates/browser`：
  - 新增依賴 `os_crypt`，新增薄模組 `cookie_crypto` 將 `Arc<dyn os_crypt::KeyProvider>` 適配為 `net::CookieCryptoDelegate`（與 `os_crypt::Encryptor` → `net::CookieValueCrypto`）。
  - 公開輔助工廠：`system_cookie_crypto()`、`mock_cookie_crypto()`、`mock_cookie_crypto_with_key([u8; 32])`、`failing_cookie_crypto()`。
- `crates/shell`：
  - `crates/shell/src/main.rs` 新增 `--use-mock-keychain` 命令列旗標並補進 `USAGE`、`help()`（`machopo --help`）與既有的 help 覆蓋單元測試。
  - 建立 `NetworkContextParams` 時：
    - `profile.dir().is_none()`（記憶體 profile）→ `cookie_crypto: None`；
    - `profile.dir().is_some()` 且有 `--use-mock-keychain` → `cookie_crypto: Some(browser::mock_cookie_crypto())`；
    - `profile.dir().is_some()` 且未帶該旗標 → `cookie_crypto: Some(browser::system_cookie_crypto())`。
  - `--use-mock-keychain` 僅作用於 browser 行程，絕不轉發給 renderer 子行程。

### 測試

- **`os_crypt` 單元測試**：
  - `Encryptor` 加解密 round-trip（一般值、空字串、多語系 UTF-8、4 KiB 長值）、隨機 nonce 每次密文不同、版本前綴檢核（錯前綴／過短／截斷）、修改密文任一 byte 失敗、修改 AAD 任一 byte 失敗、DEK wrap／unwrap round-trip、`KeyMismatch` 與 `Unavailable` 錯誤映射、`SecretKey` `Debug` 不外洩金鑰內容。
- **`crates/net` 單元與整合測試（`sqlite_persistent_cookie_store.rs`）**：
  - 寫入持久 Cookie 後直接掃描磁碟 `Cookies` 檔 raw bytes（與直接 SQLite 查詢 `encrypted_value`）確認不含明文值且 `cookies` 表已無 `value` 欄；
  - 跨重新開啟（同一 `MockKeyProvider`）正確解密還原全部欄位（含 `Priority`、CHIPS 分區、空字串值）；
  - 單列密文篡改、將 A 站密文搬移到 B 站（跨站置換）、同站跨 `name`/`path`/CHIPS 分區置換，皆因 AAD 驗簽失敗被安全略過，不影響其餘合法列；
  - 舊版 v2 明文 DB 升級至 v3：舊明文列被清空且 `VACUUM` 後檔案 raw bytes 不殘留舊明文；
  - 金鑰庫回傳 `Unavailable` 時：既有的 v2 或 v3 `Cookies` 檔原封不動（byte-for-byte 未改動），工作階段退回僅記憶體，恢復可用金鑰庫後原本 Cookie 仍可正常讀回；
  - 金鑰庫回傳 `KeyMismatch`（換一把 `MockKeyProvider::from_key`）時：原檔改名留底為 `Cookies.undecryptable`（即使已有舊 `.undecryptable` 亦能覆蓋成功），並建立全新加密庫使新寫入 Cookie 跨重開持久化；
  - `cookie_crypto: None` 搭配磁碟目錄時不建立也不寫入明文 `Cookies` 檔。
- **`crates/browser` 與 `crates/shell` 整合測試**：
  - 更新 `crates/browser/tests/it/cookies.rs` 與 `crates/shell/tests/it/clear_site_data.rs` 注入 `browser::mock_cookie_crypto()`；
  - 更新 `crates/shell/tests/it/automation_pipe.rs` 的多行程 `--user-data-dir` 重開持久化測試加上 `--use-mock-keychain`，並加驗磁碟 `Cookies` 檔不含明文 Cookie 值且重開後正確還原；
  - 驗證 `machopo --help` 包含 `--use-mock-keychain` 且未轉發給 renderer。
- **Mutation test**：每階段以 `python3 scripts/test.py mutate` 對新增／修改的關鍵判斷（AAD 欄位、前綴檢查、失敗分類、v2 清除與 `VACUUM`、`.undecryptable` 留底、fail-closed 不動原檔、`--use-mock-keychain` 解析）逐一驗證。
- **手動確認（記於 `docs/test-gaps.md`）**：
  - 真實作業系統金鑰庫互動（macOS Keychain 彈窗授權與「拒絕」行為、Windows Credential Manager、Linux GNOME Keyring / KWallet）無法在無頭 CI 穩定自動化，於 macOS 真視窗以真實 Google 帳號登入／重開手動驗證，三平台自動化則由 `MockKeyProvider`／`FailingKeyProvider` 覆蓋完整信封與狀態機。

### 分階段

1. **第 1 階段：`os_crypt` 核心與三平台 `keyring` 整合**
   - 建立 `os_crypt` crate（`SecretKey`、`KeyProvider`、`SystemKeyProvider`、`MockKeyProvider`、`FailingKeyProvider`、`Encryptor`）、更新根 `Cargo.toml`、補齊單元測試與 mutation test、撰寫 `os_crypt` 的 `README.md` 與更新 `docs/architecture.md`。
2. **第 2 階段：`net` SQLite v3 加密、`browser` 橋接、`shell` `--use-mock-keychain` 與端對端驗證**
   - 實作 `net` 的 `CookieCryptoDelegate`／`CookieValueCrypto`、schema v3、`row_aad`、fail-closed 與 `.undecryptable` 重建；
   - 接通 `browser` 橋接與 `shell` 預設真實金鑰庫＋`--use-mock-keychain`；
   - 更新並擴充 `net`/`browser`/`shell` 測試與 mutation test，更新 `docs/limitations.md`、`docs/test-gaps.md` 與 `crates/shell/README.md`，並於 macOS 真視窗手動驗證 Keychain 與 Google 登入持久化。

## 缺點

- **新增外部依賴 `keyring` v3**：在 Linux 建置時會拉入 `zbus` 與純 Rust 加密相依（macOS 則復用既有的 `security-framework`）。
- **Windows 會在系統「認證管理員」出現一筆 `machopo Safe Storage` 條目**：不同於 Chromium Windows 使用 DPAPI 藏在 `Local State` 檔，使用者在 Windows 認證管理員介面看得到該筆條目（若手動刪除則會觸發 `Cookies.undecryptable` 備份重建）。
- **既有的明文 v2 Cookie 升級一次即清空**：依決定 4C，現有本機 profile 升級後需重新登入網站一次。
- **無 keyring daemon 的極簡 Linux 預設不落盤**：使用者須安裝啟動 Freedesktop Secret Service（如 GNOME Keyring / KWallet），或於命令列明確加上 `--use-mock-keychain`。

## 理由和其他做法

- **為什麼獨立 `os_crypt` crate 且零 `unsafe`（1A）**：與 Chromium `//components/os_crypt` 分層一致，避免平台金鑰庫相依污染 `browser` 或 `net`，亦不擴大 `sanity.py unsafe` 的 `unsafe` 審查邊界；相比把程式碼塞進 `browser`（1B）或自寫 C FFI 進 `unsafe` 白名單（1C），維護與安全審核成本最低。
- **為什麼統一 `keyring` v3 ＋ 信封加密（2A）**：`keyring` v3 是 Rust 生態最成熟且同步 API 的跨平台金鑰庫 crate（macOS 復用 `security-framework`、Linux 採 `async-secret-service` + `crypto-rust` 純 Rust `zbus` 免 OpenSSL/`libdbus`），優於維護三套不同 crate 且含小眾 `windows-dpapi` 0.2 的方案（2B）；信封加密讓 OS 金鑰庫永遠只建一筆條目不污染多 `--user-data-dir`，同時各 profile DEK 獨立、易於日後擴充與輪換，優於全 profile 共用同一把 DEK（2C）。
- **為什麼完整主鍵進 GCM AAD（3A）**：相較 Chrome v24 在明文前拼 32-byte `SHA-256(host_key)`（3B）或不綁定（3C），將完整 `RowKey` 以 length-prefixed 編碼放入 GCM AAD 同時防禦跨站、跨 CHIPS 分區與同站跨 `name`/`path` 置換，且省掉每筆 32 bytes 儲存開銷。
- **為什麼 v2 → v3 直接清除明文列並 `DROP COLUMN value`（4C）**：machopo 尚在早期開發階段，直接捨棄舊明文列＋`VACUUM` 可完全免除明文讀取與遷移程式碼，從 schema 結構杜絕本地明文降級注入，優於就地升級（4A）與懶惰遷移（4B）。
- **為什麼採嚴格 fail-closed ＋ `Cookies.undecryptable` 留底重建（5C）**：絕不靜默退回明文或硬編碼 `"peanuts"` 假加密（拒絕 5B）；一時 Keychain 被拒或鎖定時不動原檔保護既有登入；唯有金鑰庫正常且 DEK 驗簽確定失敗時才比照 `Cookies.corrupt` 改名留底並重建新庫，避免純 fail-closed（5A）在刪過 Keychain 條目或跨機複製 profile 後永久無法存 Cookie 的死鎖。
- **為什麼顯式注入 ＋ `--use-mock-keychain`（6A）**：對齊 Chromium 同名旗標，明確 opt-in、零隱式魔術切換（優於 6B 的 `--remote-debugging-pipe` 隱式切換與 6C 的環境變數），讓所有自動化與無頭 CI 在不觸碰系統金鑰庫的前提下完整測試加密落盤與重開解密。

## 先例

- **Chromium `//components/os_crypt`（`OSCryptAsync`）與 `net::SQLitePersistentCookieStore`**：
  - **照做的部分**：獨立 `os_crypt` 元件與 `net::CookieCryptoDelegate` 解耦、信封加密（單一系統金鑰保護每 profile 隨機 256-bit DEK）、AES-256-GCM 認證加密、版本前綴、背景執行緒存取金鑰庫不擋主執行緒、macOS Keychain 遭拒時不動原檔退回記憶體、`--use-mock-keychain` 測試旗標。
  - **刻意不同的部分**：
    - Windows 採 `keyring` v3 的 Windows Credential Manager 而非 DPAPI／App-Bound Encryption（維持零新增 `unsafe` 與單一成熟跨平台 crate）；
    - 以完整 `RowKey` 進 GCM AAD 取代明文前綴 `SHA-256(host_key)`（防禦面更廣且少 32 bytes/筆）；
    - Linux 無 Secret Service 時不靜默退回 `"peanuts"` 硬編碼假加密，而是嚴格 fail-closed（僅在明確傳 `--use-mock-keychain` 時使用模擬金鑰）；
    - v3 直接移除 `value` 明文欄，不留明文相容路徑；每 profile wrapped DEK 存於 `Cookies` 自身的 `meta` 表而非共用 `Local State` 檔。
- **Firefox / Safari**：皆以系統金鑰機制保護持久憑證或採獨立資料庫封裝，不在無授權時覆寫既有加密檔案。

## 已決定的事項

2026-12-17 確認：

1. **決定 1（1A）**：新增零 `unsafe` 獨立 `os_crypt` crate，`net` 僅定義抽象 trait，由 `browser`／`shell` 注入，不放寬 `sanity.py unsafe` 白名單。
2. **決定 2（2A）**：三平台統一採用 `keyring` v3（macOS `apple-native`、Windows `windows-native`、Linux `async-secret-service` + `crypto-rust`）搭配信封加密——OS 金鑰庫僅存單一 `machopo Safe Storage` / `machopo` KEK，各 profile 獨立隨機 256-bit DEK 加密後存於 `Cookies` SQLite `meta` 表。
3. **決定 3（3A）**：使用 workspace 既有 `aws-lc-rs` 的 AES-256-GCM，密文格式 `b"m10" || nonce[12] || ciphertext[N] || tag[16]`，並將完整主鍵（`host_key`、`top_frame_site_key`、`has_cross_site_ancestor`、`name`、`path` 以 length-prefixed 編碼）綁入 GCM AAD。
4. **決定 4（4C）**：SQLite schema v2 → v3 升級時直接清除舊明文列（`DELETE FROM cookies`）、`DROP COLUMN value`、新增 `encrypted_value BLOB` 與 `meta` 表並對舊庫跑一次 `VACUUM`，之後永遠只讀寫密文。
5. **決定 5（5C）**：嚴格不靜默寫明文或假加密；金鑰庫不可用／遭拒／鎖定時不動原檔並退回僅記憶體；金鑰庫成功取回 KEK 但 `meta` 舊 DEK 驗簽確定失敗時，改名留底為 `Cookies.undecryptable` 後重建全新加密庫與新 DEK。
6. **決定 6（6A）**：`NetworkContextParams` 顯式注入 `cookie_crypto`（`None` 時磁碟 Cookie fail-closed 退回記憶體）；`shell` 預設接真實 OS 金鑰庫並新增 `--use-mock-keychain` CLI 旗標供自動化測試、無頭 CI 與無 keyring 環境明確 opt-in。

## 待決定

無。

## 之後的可能

- **Windows 原生 DPAPI / App-Bound Encryption**：未來若對抗同帳號低權限惡意軟體竊取 Cookie，可在 `os_crypt` 新增高版本前綴（如 `k20`）的平台 provider，透過既有的信封架構平滑升級。
- **複用 `os_crypt` 於其他敏感本機儲存**：日後實作密碼管理器、WebAuthn 軟憑證或用戶端憑證保存時，直接重用 `os_crypt::Encryptor` 與 `KeyProvider`。
- **其餘 Cookie RFC**：Storage Access API 與第三方 Cookie 例外策略；`CookieStore` API 與 `document.cookie` 共享記憶體版本號快取。

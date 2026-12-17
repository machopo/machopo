# RFC 0226 的進度：Cookie 磁碟靜態加密與 OS 金鑰庫（`os_crypt`）

- 開始日期：2026-12-17
- 完成日期：2026-12-17（macOS Apple Silicon）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`os_crypt` 核心與三平台 `keyring` 整合 | 完成 | 2026-12-17 |
| 第 2 階段：`net` SQLite v3 加密、`browser` 橋接、`shell` `--use-mock-keychain` 與端對端驗證 | 完成 | 2026-12-17 |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| `os_crypt` 信封加密 | `k10` DEK 包裝與解包、`m10` AES-256-GCM＋AAD、隨機 nonce、版本前綴／長度／截斷檢查、base64 主金鑰解碼與紅塗 `Debug`、`KeyMismatch`／`Unavailable` 錯誤分類 | `cargo test -p os_crypt` |
| 安全邊界與依賴 | `os_crypt` 零 `unsafe`（`#![forbid(unsafe_code)]`）、Browser 側 panic lint 與 `BROWSER_SIDE` 隔離、Linux 目標樹採 `async-secret-service` + `crypto-rust`（純 Rust `zbus`，零 `libdbus-sys`／OpenSSL）且 macOS 復用既有的 `security-framework` | `python3 scripts/sanity.py unsafe && python3 scripts/sanity.py boundary && cargo tree -p os_crypt --target x86_64-unknown-linux-gnu` |
| `net` SQLite v3 與 fail-closed | schema v3 移除明文 `value` 欄並新增 `encrypted_value` 與 `meta` 表、完整 `RowKey` length-prefixed AAD 防跨站／跨分區／跨名稱與路徑置換、v2→v3 清空＋多頁 `VACUUM`、單列解密失敗略過、`Unavailable` 原封不動保留既有檔案且新目錄不建檔、`KeyMismatch`（含缺 `meta` 金鑰但有資料列）移置 `Cookies.undecryptable` 後單次重建、`cookie_crypto: None` 僅記憶體退路 | `cargo test -p net` |
| `browser` 橋接層 | `system_cookie_crypto`、`mock_cookie_crypto`、`mock_cookie_crypto_with_key`、`failing_cookie_crypto`、非 UTF-8 明文拒收、透過 `Profile`＋`StoragePartition` 驗證磁碟無明文與 fail-closed 復原 | `cargo test -p browser --lib cookie_crypto && cargo test -p browser --test it cookies::` |
| `shell` CLI 與端到端 | `--use-mock-keychain` 參數解析／`--help` 覆蓋／不轉發 renderer、一般視窗與自動化 pipe 共用 `NetworkContextParams`（記憶體 profile 不碰系統金鑰庫）、多行程 `--user-data-dir` 寫盤驗證磁碟 `Cookies` 無明文並跨重開還原 | `cargo test -p shell --bin machopo && cargo test -p shell --test it -- a_profile_is_written_as_machopo_ends a_second_machopo_on_a_profiles_folder_doesnt_start a_signal_ends_machopo_as_closing_it_does clear_site_data::` |
| 真實作業系統金鑰庫 | macOS Keychain 建立 `"machopo Safe Storage"` / `"machopo"`、舊版 v2 升級 v3、登入 Google 後寫出全密文並重開解密維持登入（Windows Credential Manager 與 Linux Secret Service 記於 `docs/test-gaps.md`「只做過手動確認」） | macOS 真視窗實測（2026-12-17） |

## 做過的檢查

- **設計微調（Linux 依賴）**：實測 `cargo tree -p os_crypt --target x86_64-unknown-linux-gnu` 發現 `keyring` 的 `sync-secret-service` 會經 `dbus-secret-service` 拉進 C 依賴 `libdbus-sys`，改採 `async-secret-service` + `crypto-rust`（純 Rust `zbus`，仍維持同步 `Entry` 介面），確認 Linux 依賴樹零 `libdbus-sys`／OpenSSL。
- **全量自動化測試（2026-12-17，macOS Apple Silicon）**：
  - `cargo test --workspace -- --skip a_process_that_doesnt_read_is_ended_as_not_responding`：**7,941 passed, 0 failed**（含 `os_crypt` 8、`net` 單元 219＋整合 221、`browser` 單元 274＋整合 401［略過與本 RFC 無關之既有 macOS `a_process_that_doesnt_read_is_ended_as_not_responding`］、`shell` lib 123＋bin 15＋整合 1,065）。
- **Mutation test（合計 24 / 24 caught，暫存 spec 已於收尾刪除）**：
  - **第 1 階段（`os_crypt`，10 / 10 caught）**：`wrap_key` 省略 AAD、`unwrap_key` 跳過長度檢查（首輪未抓到，因 `Encryptor::init` 將 `InvalidFormat` 與 `AuthenticationFailed` 均包為 `KeyMismatch`，遂補上直接斷言 `unwrap_key` 回傳 `CryptoError::InvalidFormat` 後抓到）、`seal_with_prefix` 忽略 AAD／使用全零 nonce、`open_with_prefix` 跳過前綴／tag 長度／truncate、`Encryptor::init` 誤將 `KeyMismatch` 映成 `Unavailable`／回傳固定零 DEK、`decode_master_key_b64` 略過 trim。
  - **第 2 階段（`net`／`browser`／`shell`，14 / 14 caught）**：`row_aad` 逐一省略 `host_key`／`top_frame_site_key`／`name`／`path`／`has_cross_site_ancestor`（首輪 `host_key` 未抓到，查出測試 donor cookie 預設 path 為 `/` 且同站，改為直接讀回 SQLite 欄位並嚴格只更動單一欄位後 5 條全抓）、v2 升級略過 `VACUUM`（首輪未抓到，因舊測試僅塞 1 筆小資料被同頁覆寫，改為寫入 40 筆跨多頁舊資料約 80 KiB 後抓到）、新目錄先開檔再查金鑰庫、v3 `KeyMismatch` 不重建空庫、v3 缺 `meta` 金鑰但有資料列未視為 `KeyMismatch`、v3 載入對解密失敗列回退空字串、`browser` 橋接錯把 `KeyMismatch` 映成 `Unavailable` 或解密忽略 AAD、`shell` 忽略 `--use-mock-keychain` 或對記憶體 profile 附加加密 delegate。
- **靜態檢查與文件**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`（0 警告）、`scripts/sanity.py` 全項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）全數通過；已更新 `docs/architecture.md`、`docs/limitations.md`、`docs/test-gaps.md`、`crates/shell/README.md` 與 `crates/os_crypt/README.md`。
- **macOS 真視窗實測（2026-12-17，Apple Silicon）**：
  - 既有本機 profile 原為 schema v2（51 筆明文 cookie）；首次啟動 `./target/debug/machopo https://www.google.com` 自動於 `login.keychain-db` 建立 `"machopo Safe Storage"` / `"machopo"` 並將資料庫升級為 schema v3（移除明文 `value` 欄）。
  - 登入 Google 並關閉視窗後檢查：`PRAGMA user_version = 3`、`meta.os_crypt_key` 為 63-byte `k10` 包裝 DEK、46/46 筆持久化 cookie 皆為 `m10` 前綴密文。
  - 第二次重開視窗透過 macOS Keychain 無錯誤解密載入並維持 Google 登入狀態，正常結束（exit 0）。

# RFC 0252 的進度：HSTS（`Strict-Transport-Security`）與 CORS Preflight Cache（`Access-Control-Max-Age`）

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

- 開始日期：2026-12-20

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. CORS Preflight Cache（`Access-Control-Max-Age`、三鍵網路分區、`LoadFlags` 與清除整合、WPT 納管與收斂） | ✅ | 2026-12-20 |
| 2. HSTS（`site::hsts`、SQLite 持久化、防 supercookie、合成 `307 Internal Redirect`、`ws:`→`wss:` 升級與收尾） | ⬜ 待開始 | |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| `net`（單元） | `parse_max_age`（省略／空白預設 5 s、上限 7,200 s、`0`／負值／非數字／多值不快取、超大數字飽和夾限）、`PreflightCacheKey` 去 fragment 與排除 `"null"`／無 `TrustedParams`、萬用字元 `*` 不授權 `Authorization`、精確過期驅逐、過期優先＋LRU 容量上限淘汰、以及 `clear_for_origin_and_partition` 跨分區隔離 | `cargo test -p net --lib cors_preflight_cache` |
| `net`（整合） | 透過 `NetworkService` 實測省略／空白／`0`／`-1`／無效 `Access-Control-Max-Age`、1 s 過期重送、方法／標頭／`Authorization` 不符重送且失敗驅逐舊鍵、三鍵分區（含 `A → B → A`）隔離、credentials 隔離、跨源轉址 tainted origin 不寫不讀、`LoadFlags`（`disable_cache`/`bypass_cache`/`validate_cache`）、`use_cors_preflight`、`Clear-Site-Data: "cache"` 選擇性清除與 `clear_http_cache` 全清 | `cargo test -p net --test it cors_preflight_cache` |
| `shell`（DevTools） | `Network.setCacheDisabled` 略過 CORS preflight cache 與 `Network.clearBrowserCache` 清空 preflight cache | `cargo test -p shell --test it devtools_network::devtools_cache_controls_apply_to_cors_preflight_cache` |
| WPT | 移除 `cors-preflight-cache.any.js.ini` 與 `access-control-basic-allow-preflight-cache.any.js.ini`，納管 `cors/preflight-cache.htm` 與 `cors/preflight-cache-partitioning.sub.window.js`，連同 `fetch/api/cors/`、`xhr/`、`clear-site-data/` 全數 0 非預期 | `python scripts/test.py wpt fetch/api/cors/ cors/preflight-cache.htm cors/preflight-cache-partitioning.sub.window.js xhr/ clear-site-data/` |

## 做過的檢查

### 步驟 1（2026-12-20，Windows 11）

- **實作**：新增 `crates/net/src/cors_preflight_cache.rs`（`CorsPreflightCache`、`PreflightCacheKey`、`parse_max_age`），`CachePartition` 補上 `Hash`，`crates/net/src/cors.rs` 的 `check_preflight` 改回傳 `ParsedPreflight`，於 `crates/net/src/url_loader.rs` 接通查詢／寫入／失敗驅逐／`LoadFlags`，於 `crates/net/src/clear_site_data.rs` 與 `crates/net/src/lib.rs`（`Job::ClearHttpCache`）接通清除，並更新 `crates/net/src/reporting.rs` 的 `UploadDeps`。
- **測試**：
  - `cargo test -p net`：單元 241 passed＋整合 269 passed（0 failed）
  - `cargo test -p shell --test it devtools_network::devtools_cache_controls_apply_to_cors_preflight_cache`：1 passed（0 failed）
  - WPT（`fetch/api/cors/`、`cors/preflight-cache.htm`、`cors/preflight-cache-partitioning.sub.window.js`、`xhr/`、`clear-site-data/`）：**3,590 checks（3,094 subtests、496 tests）、3,587 expected（32 known intermittents）、3 skipped、0 unexpected（0 unexpected passes）**
- **Mutation test**（`rfcs/0252-hsts-and-cors-preflight-cache/mutate-1.toml`，**13/13 全數抓到**）：`max_age_blank_returns_none`、`max_age_negative_falls_back_to_default`、`max_age_zero_caches_default`、`max_age_cap_not_enforced`、`key_allows_tainted_null_origin`、`wildcard_allows_authorization_in_cache`、`expiry_check_never_expires`、`bounded_eviction_disabled`、`load_flags_bypass_lookup_ignored`、`load_flags_disable_cache_still_stores`、`failed_preflight_does_not_evict`、`clear_site_data_cache_skips_preflight_cache`、`clear_http_cache_skips_preflight_cache`。
- **靜態與全量檢查**：`cargo fmt --check`、LF 換行檢查（0 CRLF）、`cargo clippy --workspace --all-targets -- -D warnings`（0 警告）、`python scripts/sanity.py deps/spans/boundary/unsafe/tests/numerics/tla/docs`（770 份文件全過）、`RUST_TEST_THREADS=4 cargo test --workspace`（**8,706 passed, 0 failed, 3 ignored**，71 組套件）全數通過。

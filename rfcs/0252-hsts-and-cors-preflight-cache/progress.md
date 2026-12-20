# RFC 0252 的進度：HSTS（`Strict-Transport-Security`）與 CORS Preflight Cache（`Access-Control-Max-Age`）

- 開始日期：2026-12-20
- 完成日期：2026-12-20（Windows 11）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. CORS Preflight Cache（`Access-Control-Max-Age`、三鍵網路分區、`LoadFlags` 與清除整合、WPT 納管與收斂） | ✅ | 2026-12-20 |
| 2. HSTS（`site::hsts`、SQLite 持久化、防 supercookie、合成 `307 Internal Redirect`、`ws:`→`wss:` 升級與收尾） | ✅ | 2026-12-20 |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| `site`（單元） | `hsts` 的 RFC 6797 §6.1／§8.1 標頭解析（大小寫、引號與跳脫分號、空白分號、未知指令如 `preload`、重複指令／缺 `max-age`／`includeSubDomains` 帶值／非法語法拒絕、多標頭僅取第一個、超大 `max-age` 飽和）、主機正規化（拒絕原始 IPv4／IPv6 與空 label、去單一尾端點）與祖先網域迭代 | `cargo test -p site --lib hsts::` |
| `net`（單元） | `cors_preflight_cache`（`parse_max_age` 預設 5 s／上限 7,200 s／`0` 與非法值不快取、`PreflightCacheKey` 去 fragment 與排除 `"null"`／無 `TrustedParams`、`*` 不授權 `Authorization`、過期與 LRU 容量淘汰、`clear_for_origin_and_partition` 隔離）與 `transport_security`（精確與 `includeSubDomains` 匹配、過期子域回退父域、`max-age` 1 年上限夾限與 `max-age=0` 移除、過期優先＋LRU 容量淘汰、無舊檔惰性不建檔、磁碟無明文網域雜湊持久化、防跨站 supercookie 策略矩陣） | `cargo test -p net --lib cors_preflight_cache` 與 `cargo test -p net --lib transport_security` |
| `net`（整合） | CORS preflight cache（各類 `Access-Control-Max-Age`、1 s 過期重送、方法／標頭／`Authorization` 不符驅逐、三鍵分區含 `A → B → A`、credentials 與 tainted `"null"` 隔離、`LoadFlags`、`use_cors_preflight`、`Clear-Site-Data: "cache"` 與 `clear_http_cache`）與 HSTS（合成 `307 Internal Redirect` 附 `Non-Authoritative-Reason: HSTS` 與 `CORP: cross-origin`、`POST` body 與 `Referer` 保留、COEP `require-corp` 相容、第一方跨源 CORS 不污染 `Origin`、`RedirectMode::{Manual, Error}`、`includeSubDomains`、`max-age=0`、明文 HTTP 與 `from_cache` 忽略、401 Basic retry 寫入、`Clear-Site-Data`／`clear_http_cache` 不清除、防跨站第三方與 `A → B → A`、跨重啟 SQLite 惰性持久化與 `ws:`→`wss:` 升級） | `cargo test -p net --test it cors_preflight_cache` 與 `cargo test -p net --test it hsts` |
| `browser`（整合） | 頂層 HSTS 導覽經合成 `307 Internal Redirect` 於 `https://` commit，且升級後發生 TLS 失敗無回應時錯誤頁以升級後 `https://` URL commit（不顯示舊 `http://` 網址，且連線首 byte 為 TLS ClientHello `0x16`） | `cargo test -p browser --test it hsts` |
| `shell`（DevTools） | `Network.setCacheDisabled` 略過 CORS preflight cache、`Network.clearBrowserCache` 清空 preflight cache，以及 HSTS 合成 `307 Internal Redirect` 於 `Network.requestWillBeSent` 回報 `redirectResponse`（`status: 307`、`statusText: "Internal Redirect"`、`Non-Authoritative-Reason: HSTS`） | `cargo test -p shell --test it devtools_network::devtools_cache_controls_apply_to_cors_preflight_cache` 與 `cargo test -p shell --test it devtools_network::hsts_internal_redirect_is_reported_in_devtools_network_events` |
| WPT | 移除 `cors-preflight-cache.any.js.ini` 與 `access-control-basic-allow-preflight-cache.any.js.ini`，納管 `cors/preflight-cache.htm`、`cors/preflight-cache-partitioning.sub.window.js` 與 `hsts/third-party-subframe-hsts-upgrade.tentative.sub.html`，連同 `fetch/api/cors/`、`xhr/`、`clear-site-data/`、`upgrade-insecure-requests/` 全數 0 非預期 | `python scripts/test.py wpt hsts/third-party-subframe-hsts-upgrade.tentative.sub.html cors/preflight-cache.htm cors/preflight-cache-partitioning.sub.window.js fetch/api/cors/ clear-site-data/ upgrade-insecure-requests/` |

## 做過的檢查

2026-12-20（Windows 11，釘住之 `rust-toolchain.toml`）：

- **實作範圍**：新增 `crates/site/src/hsts.rs`、`crates/net/src/cors_preflight_cache.rs`、`crates/net/src/transport_security.rs`，並串接 `crates/net/src/{lib.rs,cors.rs,url_loader.rs,websocket.rs,clear_site_data.rs,reporting.rs,database_thread.rs,http_cache/key.rs}` 與 `crates/browser/src/{navigation_request.rs,web_contents.rs}`（零新外部 crate、零 `unsafe`、零 `protocol`／`viz`／`dom`／`bindings` 改動）。檢查期間由 `sanity.py boundary` 抓出 `transport_security.rs` 原先使用無界 `std::sync::mpsc::channel()`，改以有界 `crossbeam_channel::bounded(4_096)` 並透過 drop sender 優雅刷寫關閉。
- **Mutation test（31/31 全數抓到；兩份暫存 spec 已於收尾刪除）**：
  - 第 1 階段（CORS Preflight Cache，**13/13 抓到**）：`max_age_blank_returns_none`、`max_age_negative_falls_back_to_default`、`max_age_zero_caches_default`、`max_age_cap_not_enforced`、`key_allows_tainted_null_origin`、`wildcard_allows_authorization_in_cache`、`expiry_check_never_expires`、`bounded_eviction_disabled`、`load_flags_bypass_lookup_ignored`、`load_flags_disable_cache_still_stores`、`failed_preflight_does_not_evict`、`clear_site_data_cache_skips_preflight_cache`、`clear_http_cache_skips_preflight_cache`。
  - 第 2 階段（HSTS，**18/18 抓到**）：`first_sts_header_only`、`include_sub_domains_accepts_value`、`duplicate_max_age_allowed`、`ip_host_allowed_in_hsts`、`max_age_one_year_cap_disabled`、`max_age_zero_does_not_delete`、`subdomain_ignores_include_sub_domains`、`anti_supercookie_allows_third_party`、`missing_trusted_allows_hsts`、`lazy_disk_spawns_eagerly_on_open`（初跑時抓出 `crates/net/tests/it/hsts.rs` 惰性檢查與背景執行緒存在競態，補強成執行無 HSTS 載入並完整關閉 `NetworkContext` 後仍不得建檔後穩定抓到）、`capacity_eviction_disabled`、`cached_response_updates_hsts`、`plaintext_http_updates_hsts`、`synthetic_307_missing_corp_cross_origin`、`synthetic_307_runs_cors_redirect_taint`、`basic_401_retry_skips_hsts`、`websocket_skips_hsts_upgrade`、`browser_error_page_uses_initial_url`。
- **WPT 驗證**：
  - 階段 1 驗證（`fetch/api/cors/`、`cors/preflight-cache.htm`、`cors/preflight-cache-partitioning.sub.window.js`、`xhr/`、`clear-site-data/`）：**3,590 checks（3,094 subtests、496 tests）、3,587 expected（32 known intermittents）、3 skipped、0 unexpected**。
  - 階段 2 驗證（`hsts/third-party-subframe-hsts-upgrade.tentative.sub.html`、`cors/preflight-cache.htm`、`cors/preflight-cache-partitioning.sub.window.js`、`fetch/api/cors/`、`clear-site-data/`、`upgrade-insecure-requests/`）：**2,058 checks（1,798 subtests、260 tests）、2,055 expected（30 known intermittents）、3 skipped、0 unexpected**。
- **邊界探索與靜態／全量測試**：
  - `python scripts/test.py boundary --explore 20`：**20 run, 0 unexpected, 20 pass**。
  - `cargo fmt --check`、LF 換行檢查（0 CRLF）、`cargo clippy --workspace --all-targets -- -D warnings`（0 警告）、`python scripts/sanity.py deps/spans/boundary/unsafe/tests/numerics/tla/docs`（770 份文件全過）全數通過。
  - `RUST_TEST_THREADS=4 cargo test --workspace`：**8,722 passed, 0 failed, 3 ignored**（71 組套件）。

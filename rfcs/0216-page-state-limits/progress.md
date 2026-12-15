# RFC 0216 的進度：頁面的狀態加上限（A2）

開始日期：2026-12-15

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：URL 2 MiB 上限（`BoundedUrl` 遷移、同文件／跨文件處理）與 100× Browser 放大修法（`Omnibox` 32 KiB、`tab_title`/`PopupBubble` 4,096 UTF-16、`ShapeCache`/`ShapeContext` 防呆） | 完成 | 2026-12-15 |
| 第 2 階段：Session History（50 筆剪枝、穩定 CDP `Entry.id`、`pending` 平移、`history.state` 單筆 16 MiB／分頁 64 MiB 淘汰、10 秒 200 次限速）與 `document.title`（4,096 UTF-16 先截去重＋`InvalidTitle`） | 未開始 | |
| 第 3 階段：`window.name`／`<iframe name>`（跨行程 64 KiB）、`<iframe srcdoc>`（`BoundedBigBuffer<16 MiB>`＋分頁 64 MiB＋去冗餘 IPC）、`localStorage` 批次合併＋Storage IPC 加界、`BlockedPopup` 剝除 POST body 與收尾 | 未開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `BoundedUrl`（2 MiB）、`BLOCKED_URL`、`truncate_utf8_bytes`、`truncate_utf16_units`、`utf16_len_within` 與 `FailedSubresourceList`（64 × 4 KiB）邊界 | `cargo test -p protocol url_and_utf16_truncation_helpers_respect_exact_boundaries`、`python3 scripts/protocol_overview.py --check`、`python3 scripts/sanity.py boundary`（`PROTOCOL_LEGACY_UNBOUNDED`：`network.rs` 33→32、`renderer.rs` 135→118、`websocket.rs` 9→8） |
| `net` 轉址目標超過 2 MiB 回 `NetErrorCode::InvalidUrl` | `cargo test -p net redirect_target_enforces_max_url_bytes` |
| `ShapeCache` 拒收單筆超額（`> CHARACTERS`）且不驅逐既有項目、`ShapeContext` 釋放超大 `harfrust::Buffer` 與 `word_scratch`（門檻 65,536） | `cargo test -p text oversized_single_entry_is_not_cached_and_does_not_evict`、`cargo test -p text shape_context_releases_oversized_scratch_buffers` |
| renderer 送端拒絕超 2 MiB URL（`fetch`/XHR、`BlobUrls`、`EventSource`、`WebSocket`）與 `RendererCookieHost` 剝除 `#fragment` 後再檢 2 MiB | `cargo test -p renderer oversized_urls_are_rejected_locally_for_fetch_and_blob_urls`、`cargo test -p renderer oversized_url_fails_locally_without_sending_ipc`、`cargo test -p renderer cookie_url_strips_fragment_before_enforcing_max_url_bytes` |
| Browser 端同文件 `about:blank#blocked` 保留原 URL 不殺 renderer（且真 `about:blank#blocked` 照常更新）、跨文件超 2 MiB 載入 `InvalidUrl` 錯誤頁、`BlockedPopup.display_url` 截斷至 4,096 UTF-16 | `cargo test -p browser --test it oversized_url_limits_across_browser_and_same_document`、`cargo test -p browser --test it blocked_popup_truncates_display_url_while_preserving_open_params` |
| `Omnibox` 顯示截斷至 32 KiB UTF-16（同前綴去重）、`tab_title()` URL 回退截斷至 4,096 UTF-16、未編輯截斷網址列按 Enter 導覽至完整 `visible_url` | `cargo test -p shell set_url_truncates_to_max_url_display_chars_and_dedups_prefix`、`cargo test -p shell --test it long_url_ui_truncation_and_unmodified_enter_navigates_full_url` |
| 16 MiB `location.hash` 壓力情境轉綠（Browser RSS 成長從 1,557 MiB 降至 6 MiB）且 `long-hash-referrer` 不再觸發 `browser-memory` | `python3 scripts/test.py boundary long-hash`、`python3 scripts/test.py boundary --explore 20` |

## 做過的檢查

### 第 1 階段（2026-12-15，Windows 11 x64）

- **Mutation test（`rfcs/0216-page-state-limits/mutate-stage1.toml`）**：18 條全數抓到（18/18）。
  - 初次跑為 17/18 抓到、1 條漏網（`ShapeContext drops oversized word_scratch release`）：查出單元測試原本傳入空字型清單 `&[]` 令 `selector.first_font()` 回傳 `None` 而走整段回退、未進入 `shape_words`。修正測試改用 `Ahem` 測試字型並加上 `ctx.stats().words_shaped > 0` 斷言後，重跑 `harfrust` 與 `word_scratch` 兩條皆穩定抓到。
  - 涵蓋：
    1. `crates/protocol/src/bounded.rs`：`bounded_same_document_url` 一律回 `blocked_url`、`truncate_utf16_units` `>`→`>=`、`utf16_len_within` 改計 scalar、`bounded_failed_subresources` 跳過 byte 截斷 → 皆由 `url_and_utf16_truncation_helpers_respect_exact_boundaries` 抓到。
    2. `crates/net/src/url_loader.rs`：`redirect_target` 拿掉 `MAX_URL_BYTES` 檢查與 `>`→`>=` 邊界 → 皆由 `redirect_target_enforces_max_url_bytes` 抓到。
    3. `crates/text/src/shape/cache.rs`：`ShapeCache::insert` 拿掉 `key.chars > CHARACTERS` 與 `>`→`>=` 邊界 → 皆由 `oversized_single_entry_is_not_cached_and_does_not_evict` 抓到。
    4. `crates/text/src/shape/mod.rs`：拿掉 `harfrust::Buffer` 重建與 `WordScratch::release_if_oversized` → 皆由 `shape_context_releases_oversized_scratch_buffers` 抓到。
    5. `crates/shell/src/omnibox.rs`：`display_url` 不截斷 → 由 `set_url_truncates_to_max_url_display_chars_and_dedups_prefix` 抓到。
    6. `crates/shell/src/browser_view.rs`：未編輯截斷網址列按 Enter 改導截斷前綴、`tab_title` 不截 4,096 → 皆由 `long_url_ui_truncation_and_unmodified_enter_navigates_full_url` 抓到。
    7. `crates/browser/src/web_contents.rs`：同文件忽略 `BLOCKED_URL` 哨兵、跳過 `current_is_about_blank` 判斷、`start_navigation` 拿掉 `MAX_URL_BYTES` 檢查、`record_blocked_popup` 不截 `display_url` → 分別由 `oversized_url_limits_across_browser_and_same_document` 與 `blocked_popup_truncates_display_url_while_preserving_open_params` 抓到。
    8. `crates/renderer/src/render_thread/documents.rs`：`RendererCookieHost::bounded_cookie_url` 不先剝除 `#fragment` → 由 `cookie_url_strips_fragment_before_enforcing_max_url_bytes` 抓到。
- **Process 邊界壓力測試（`ci` profile）**：
  - `python3 scripts/test.py boundary long-hash`：`long-hash` 通過（Browser 僅成長 **6 MiB**、6 s）；同時 `long-hash-referrer` 不再觸發 `browser-memory`（96 MiB，僅剩歸屬 A4 的 `InvalidReferrer`），已同步更新 `tests/boundary/long-hash-referrer.toml`。
  - `python3 scripts/test.py boundary --no-build`：65 項中 64 項符合預期；唯一差異為既有的 `random-actions-1` 跨站 iframe 移除競態（本次先觸發 `SrcdocOfUnknownFrame` 而非預期的 `DetachUnknownFrame`，兩者同屬既有已知競態）。
  - `python3 scripts/test.py boundary --no-build --explore 20`：20 個新 seed 0 項非預期（10 pass、7 `SrcdocOfUnknownFrame`、3 `DetachUnknownFrame`）。
- **靜態檢查與格式化**：
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`python3 scripts/protocol_overview.py --check`、`python3 scripts/sanity.py` 全 8 項（`unsafe`、`deps`、`spans`、`boundary`、`tla`、`tests`、`numerics`、`docs`）及 `python3 scripts/sanity_boundary_test.py`（20 tests）全數通過。
- **Workspace 測試（`cargo test --workspace`）**：
  - 除 `shell --test it` 外所有 crate 皆 0 失敗全數通過。
  - 預設全平行跑 `shell --test it`（1,049 tests）時曾有 3 支既有測試在 Windows 高併發下偶發失敗，皆已追查成因並獨立及限併發覆驗通過：
    1. `automation_pipe::a_client_not_reading_doesnt_hold_machopo_up`：硬編碼上限 10 s，全平行重載下耗時 15.39 s（單跑 < 3.4 s）。
    2. `blob_registry::blob_stream_and_text_stream_multi_process`：測試內建原始 TCP barrier（`crates/shell/tests/it/blob_registry.rs`）僅開 512 bytes 緩衝做單次 `read` 即寫回應並關連線；重跑 5 次於第 2 次重現 `[console] Failed to load resource: net::ERR_CONNECTION_RESET`，證實請求標頭超過 512 bytes 留下未讀位元組時 Windows 回送 TCP RST 致 `fetch()` 失敗（屬既有測試本身問題，與本階段改動無關）。
    3. `automation_pipe::discovery_tells_of_the_tabs`：大量平行啟動 sandboxed renderer 時偶發子程序以 exit code `1` 結束被歸為 `"killed"`（單跑與 `--test-threads=8` 皆穩定回報 `0xC000_0409` `"crashed"`）。
  - 以 `cargo test -p shell --test it -- --test-threads=8` 重跑整份 `shell` 整合測試，1,049 支中 1,048 支通過（僅上述既有 `blob_registry::blob_stream_and_text_stream_multi_process` 觸發 512 bytes TCP RST）。

# RFC 0216 的進度：頁面的狀態加上限（A2）

開始日期：2026-12-15

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：URL 2 MiB 上限（`BoundedUrl` 遷移、同文件／跨文件處理）與 100× Browser 放大修法（`Omnibox` 32 KiB、`tab_title`/`PopupBubble` 4,096 UTF-16、`ShapeCache`/`ShapeContext` 防呆） | 完成 | 2026-12-15 |
| 第 2 階段：Session History（50 筆剪枝、穩定 CDP `Entry.id`、`pending` 平移、`history.state` 單筆 16 MiB／分頁 64 MiB 淘汰、10 秒 200 次限速）與 `document.title`（4,096 UTF-16 先截去重＋`InvalidTitle`） | 完成 | 2026-12-15 |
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
| `BoundedHistoryState`（16 MiB）、`BoundedHistoryBlobs`（1,024 筆）與 `BoundedTitle`（12,288 UTF-8 bytes）線材邊界 | `cargo test -p protocol history_and_title_bounds_enforce_exact_limits`、`python3 scripts/protocol_overview.py --check`、`python3 scripts/sanity.py boundary`（`PROTOCOL_LEGACY_UNBOUNDED`：`renderer.rs` 118→115） |
| `dom` 端 50 筆預估計數與 `HistoryRateLimiter`（每 10 秒 200 次、視窗內僅警一次、滿 10 秒重設） | `cargo test -p dom session_history_after_new_entries_caps_at_max_entries`、`cargo test -p dom history_rate_limiter_enforces_200_per_10s_and_warns_once_per_window` |
| `history.state` 單筆 16 MiB／1,024 blobs 拋 `DataCloneError` 與 `pushState`/`replaceState` 200 次限速靜默忽略＋單次 console warning | `cargo test -p dom_js --test it history::history_state_size_blob_count_and_rate_limits_are_enforced` |
| `NavigationController` 50 筆剪枝、`pending` `HistoryIndex` 平移／取消、穩定 `Entry.id` 與 64 MiB 分頁 state 由遠而近淘汰（保護 `current`） | `cargo test -p browser --lib session_history_prunes_oldest_entries_at_50_shifts_pending_and_keeps_stable_ids`、`cargo test -p browser --lib tab_history_state_budget_evicts_farthest_first_and_protects_current` |
| `document.title` renderer 先截 4,096 UTF-16（不切破 surrogate pair）後去重、DOM 保留完整值與 Browser `BadMessageReason::InvalidTitle` 反面測試 | `cargo test -p browser --lib sender_guard_entries_are_populated_and_legacy_set_is_locked`、`cargo test -p browser --test it bad_messages::what_a_renderer_sends_comes_to_what_its_row_says`、`cargo test -p browser --test it navigation::the_tab_title_follows_document_title`、`cargo test -p browser --test it navigation::document_title_truncates_utf16_before_dedup_and_preserves_dom_getter` |
| 跨文件導覽重設限速與剪枝後同步 `SetHistoryOffsetAndLength`、CDP `Page.getNavigationHistory`／`Page.navigateToHistoryEntry` 剪枝後穩定 `Entry.id` | `cargo test -p browser --test it navigation::session_history_pruning_syncs_and_cross_document_navigation_resets_rate_limit`、`cargo test -p shell --test it automation_pipe::cdp_navigation_history_entry_ids_stay_stable_after_pruning` |
| `history-states` 壓力情境轉綠（Browser 僅成長 101–104 MiB）、`long-title` 維持通過（7 MiB）與 WPT `html/browsers/history/` 4 支限速測試轉綠 | `python3 scripts/test.py boundary history-states long-title`、`python3 scripts/test.py wpt --profile ci html/browsers/history/` |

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

### 第 2 階段（2026-12-15，Windows 11 x64）

- **Mutation test（`rfcs/0216-page-state-limits/mutate-stage2.toml`）**：20 條全數抓到（20/20，0 編譯失敗、0 漏網）。
  - 涵蓋：
    1. `crates/dom/src/history.rs`：`SessionHistory::after_new_entries` 拿掉 50 筆上限、`HistoryRateLimiter` `>=`→`>` 邊界、拿掉 10 秒視窗重設、每次擋下都警告而非僅警一次 → 分別由 `session_history_after_new_entries_caps_at_max_entries` 與 `history_rate_limiter_enforces_200_per_10s_and_warns_once_per_window` 抓到。
    2. `crates/dom_api/src/history.rs`：`push_or_replace` 拿掉 16 MiB 檢查、拿掉 1,024 blobs 檢查、blobs `>`→`>=` 邊界、略過 `BlockSilent`、拿掉 `BlockAndWarn` console warning → 皆由 `dom_js` 的 `history::history_state_size_blob_count_and_rate_limits_are_enforced` 抓到。
    3. `crates/dom_api/src/document_loader.rs`：`tell_title` 拿掉送前 UTF-16 截斷 → 由 `navigation::document_title_truncates_utf16_before_dedup_and_preserves_dom_getter` 抓到。
    4. `crates/browser/src/web_contents.rs`：`UpdateTitle` 拿掉 `utf16_len_within` → `InvalidTitle` 檢查 → 由 `bad_messages::what_a_renderer_sends_comes_to_what_its_row_says` 抓到。
    5. `crates/browser/src/navigation_controller.rs`：`push` 拿掉 50 筆剪枝、拿掉 `pending` `HistoryIndex` 平移、`place` 拿掉 50 筆上限、`enforce_state_budget` 跳過淘汰／64 MiB 減 1 邊界／同距離改為新優先／拿掉 `current` 保護 → 分別由 `session_history_prunes_oldest_entries_at_50_shifts_pending_and_keeps_stable_ids` 與 `tab_history_state_budget_evicts_farthest_first_and_protects_current` 抓到。
    6. `crates/shell/src/automation_session.rs`：`Page.getNavigationHistory` 改回傳陣列索引、`Page.navigateToHistoryEntry` 改以索引查找 → 皆由 `automation_pipe::cdp_navigation_history_entry_ids_stay_stable_after_pruning` 抓到。
- **Process 邊界壓力測試（`ci` profile）**：
  - `python3 scripts/test.py boundary history-states long-title`：`history-states` 轉綠通過（Browser 僅成長 **101 MiB**，6 s；原本 > 700 MiB OOM），`long-title` 維持通過（Browser 僅成長 **7 MiB**，5 s，renderer 不再序列化 25 MiB 標題過 IPC）。
  - `python3 scripts/test.py boundary --no-build`：65 項中 `history-states`（104 MiB）、`long-title`（7 MiB）、`long-hash`（6 MiB）、`history-state-after-a-redirect`（11 MiB）皆符合預期；全套跑時有 2 項無關網路／port 測試（`port-messages-past-the-limit` 與 `fetches-to-a-silent-server`）因與 `clippy` 並行或 Windows 5,723 open sockets RSS 略高於 Linux 256 MiB 門檻（單跑 `port-messages-past-the-limit` 回落至 108 MiB 通過、`fetches-to-a-silent-server` 264 MiB）。
  - `python3 scripts/test.py boundary --no-build --explore 20`：20 個新 seed 0 項非預期（9 pass、8 `DetachUnknownFrame`、3 `SrcdocOfUnknownFrame`）。
- **WPT（`html/browsers/history/`，`ci` profile）**：
  - 初次跑時，原先預期失敗的 4 支限速與檢查順序測試（`history_pushstate_too_many_calls.optional.html`、`history_replacestate_too_many_calls.optional.html`、`history_pushstate_too_many_calls_ordering.optional.html`、`history_replacestate_too_many_calls_ordering.optional.html`，共 8 個 subtests）全數轉綠；移除這 4 份過時 `FAIL` `.ini` 後，以 `python3 scripts/test.py wpt --profile ci --no-build --processes 8 html/browsers/history/` 重跑整份 140 支測試（613 項檢查），結果為 **0 unexpected（610 expected，3 skipped）**。
- **靜態檢查、格式化與 Workspace 測試**：
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`python3 scripts/protocol_overview.py --check`、`python3 scripts/sanity.py` 全 8 項（`unsafe`、`deps`、`spans`、`boundary`、`tla`、`tests`、`numerics`、`docs`）及 `python3 scripts/sanity_boundary_test.py`（20 tests）全數通過。
  - `cargo test --workspace -- --test-threads=8`：全 workspace 所有 crate、整合測試與 `protocol` doc-test 全數通過，0 失敗。

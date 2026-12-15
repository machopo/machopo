# RFC 0216 的進度：頁面的狀態加上限（A2）

開始日期：2026-12-15
完成日期：2026-12-15（Windows 11 x64）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：URL 2 MiB 上限（`BoundedUrl` 遷移、同文件／跨文件處理）與 100× Browser 放大修法（`Omnibox` 32 KiB、`tab_title`/`PopupBubble` 4,096 UTF-16、`ShapeCache`/`ShapeContext` 防呆） | 完成 | 2026-12-15 |
| 第 2 階段：Session History（50 筆剪枝、穩定 CDP `Entry.id`、`pending` 平移、`history.state` 單筆 16 MiB／分頁 64 MiB 淘汰、10 秒 200 次限速）與 `document.title`（4,096 UTF-16 先截去重＋`InvalidTitle`） | 完成 | 2026-12-15 |
| 第 3 階段：`window.name`／`<iframe name>`（跨行程 64 KiB）、`<iframe srcdoc>`（`BoundedBigBuffer<16 MiB>`＋分頁 64 MiB＋去冗餘 IPC＋`InvalidSrcdoc`）、`localStorage` 批次合併＋Storage IPC 加界、`BlockedPopup` 剝除 POST body 與結案文件 | 完成 | 2026-12-15 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 跨邊界有界型別與常數（`BoundedUrl` 2 MiB、`FailedSubresourceList` 64×4 KiB、`BoundedHistoryState` 16 MiB、`BoundedHistoryBlobs` 1,024、`BoundedTitle` 12,288 B、`BoundedFrameName` 64 KiB、`BoundedSrcdoc` 16 MiB、`BoundedStorageString` 15,882,240 B 與 `truncate_utf16_units`／`utf16_len_within`） | `cargo test -p protocol`（含 `url_and_utf16_truncation_helpers_respect_exact_boundaries`、`history_and_title_bounds_enforce_exact_limits`、`frame_name_srcdoc_and_storage_bounds_enforce_exact_limits` 與 6 支 `MaxWireLen` `compile_fail` doctest）、`python3 scripts/protocol_overview.py --check`、`python3 scripts/sanity.py boundary`（`PROTOCOL_LEGACY_UNBOUNDED` 共削減 42 處：`network.rs` 33→32、`websocket.rs` 9→8、`renderer.rs` 133→93） |
| URL 2 MiB 送端／網路轉址保護與 100× Browser 放大根治（`ShapeCache` 拒收單筆超額、`ShapeContext` 65,536 縮容、`Omnibox` 32 KiB 顯示與未編輯按 Enter 導覽完整 `visible_url`、`tab_title()`／`BlockedPopup.display_url` 4,096 UTF-16、同文件 `about:blank#blocked` 保留原 URL、`RendererCookieHost` 先剝除 `#fragment`） | `cargo test -p net redirect_target_enforces_max_url_bytes`、`cargo test -p text oversized_single_entry_is_not_cached_and_does_not_evict`、`cargo test -p text shape_context_releases_oversized_scratch_buffers`、`cargo test -p renderer oversized_urls_are_rejected_locally_for_fetch_and_blob_urls`、`cargo test -p renderer oversized_url_fails_locally_without_sending_ipc`、`cargo test -p renderer cookie_url_strips_fragment_before_enforcing_max_url_bytes`、`cargo test -p browser --test it oversized_url_limits_across_browser_and_same_document`、`cargo test -p browser --test it blocked_popup_truncates_display_url_while_preserving_open_params`、`cargo test -p shell set_url_truncates_to_max_url_display_chars_and_dedups_prefix`、`cargo test -p shell --test it long_url_ui_truncation_and_unmodified_enter_navigates_full_url` |
| Session History 50 筆剪枝、穩定 CDP `Entry.id`、`pending` 平移、`history.state` 16 MiB／1,024 blobs `DataCloneError`、分頁 64 MiB 由遠而近淘汰與 `pushState`/`replaceState` 10 秒 200 次限速 | `cargo test -p dom session_history_after_new_entries_caps_at_max_entries`、`cargo test -p dom history_rate_limiter_enforces_200_per_10s_and_warns_once_per_window`、`cargo test -p dom_js --test it history::history_state_size_blob_count_and_rate_limits_are_enforced`、`cargo test -p browser --lib session_history_prunes_oldest_entries_at_50_shifts_pending_and_keeps_stable_ids`、`cargo test -p browser --lib tab_history_state_budget_evicts_farthest_first_and_protects_current`、`cargo test -p browser --test it navigation::session_history_pruning_syncs_and_cross_document_navigation_resets_rate_limit`、`cargo test -p shell --test it automation_pipe::cdp_navigation_history_entry_ids_stay_stable_after_pruning` |
| `document.title` 兩端 4,096 UTF-16（renderer 先截去重、DOM 保留完整值、Browser `BadMessageReason::InvalidTitle`） | `cargo test -p browser --lib sender_guard_entries_are_populated_and_legacy_set_is_locked`、`cargo test -p browser --test it bad_messages::what_a_renderer_sends_comes_to_what_its_row_says`、`cargo test -p browser --test it navigation::the_tab_title_follows_document_title`、`cargo test -p browser --test it navigation::document_title_truncates_utf16_before_dedup_and_preserves_dom_getter` |
| `window.name`／`<iframe name>` 64 KiB 跨行程上限（超限送 `""`、本地保留完整值、重複超長賦值去重） | `cargo test -p renderer --lib renderer_frame_client_routes_remote_tokens_and_guards_main_frame_messages`、`cargo test -p browser --test it navigation::oversized_window_name_and_iframe_name_cap_at_64kib_and_preserve_local_read` |
| `<iframe srcdoc>` 16 MiB／分頁 64 MiB 上限、去冗餘空 `DidChangeSrcDoc`、`frame_token_swapped` 移轉與 `BadMessageReason::InvalidSrcdoc` 反面測試 | `cargo test -p renderer --lib renderer_frame_client_routes_remote_tokens_and_guards_main_frame_messages`、`cargo test -p browser --lib srcdoc_tab_budget_accounts_updates_overflow_detach_and_reset`、`cargo test -p browser --test it bad_messages::what_a_renderer_sends_comes_to_what_its_row_says`、`cargo test -p browser --test it navigation::oversized_srcdoc_and_tab_budget_commit_empty_same_origin_document` |
| `localStorage` 寫入批次依 key 合併（`!changed` 略過、`Clear` 覆蓋、跨分頁 `storage` 事件不變）、Storage IPC 超長 `Remove` 攔截與 `BlockedPopup` 剝除 POST body | `cargo test -p browser --lib batch_coalesces_by_key_tracks_clear_and_skips_unchanged_writes`、`cargo test -p browser --test it dom_storage::`、`cargo test -p browser --test it popup_blocker::blocked_popup_strips_post_data_and_reopens_as_get` |
| Process 邊界壓力測試全部 A2 情境轉綠與 WPT 受影響目錄驗證 | `python3 scripts/test.py boundary`（`long-hash`、`history-states`、`long-title`、`long-frame-name`、`long-window-name`、`local-storage-churn`、`storage-events-to-another-tab`、`storage-quota` 全數通過）、`python3 scripts/test.py wpt`（`html/browsers/history/`、`webstorage/`、`html/semantics/embedded-content/the-iframe-element/`、`html/browsers/windows/browsing-context-names/`） |

## 做過的檢查

均於 Windows 11 x64（2026-12-15）執行。三份階段暫存 mutation spec（`mutate-stage1.toml`、`mutate-stage2.toml`、`mutate-stage3.toml`）已於結案時刪除，完整結果如下：

- **Mutation test（合計 58/58 全數抓到，0 編譯失敗、0 漏網）**：
  - **第 1 階段（18/18 caught）**：涵蓋 `protocol/src/bounded.rs`（`bounded_same_document_url`、`truncate_utf16_units`、`utf16_len_within`、`bounded_failed_subresources`）、`net/src/url_loader.rs`（轉址 2 MiB 上限與邊界）、`text/src/shape/{cache.rs,mod.rs}`（`ShapeCache::insert` 單筆超額拒收與 `ShapeContext` 釋放 `harfrust::Buffer`／`word_scratch`；初次跑 17/18 抓出單元測試未傳入 `Ahem` 字型致未進入 `shape_words`，修正並加上 `words_shaped > 0` 斷言後 18/18 全抓）、`shell/src/{omnibox.rs,browser_view.rs}`（32 KiB 顯示截斷、未編輯 Enter 導覽完整 URL、`tab_title` 4,096 截斷）、`browser/src/web_contents.rs`（`BLOCKED_URL` 哨兵、`current_is_about_blank`、`start_navigation` 2 MiB 檢查、`record_blocked_popup` `display_url` 截斷）與 `renderer/src/render_thread/documents.rs`（`bounded_cookie_url` 先剝 `#fragment`）。
  - **第 2 階段（20/20 caught）**：涵蓋 `dom/src/history.rs`（50 筆預估上限、`HistoryRateLimiter` 邊界／視窗重設／單次警告）、`dom_api/src/history.rs`（16 MiB／1,024 blobs `DataCloneError`、`BlockSilent`／`BlockAndWarn`）、`dom_api/src/document_loader.rs`（`tell_title` 送前截斷）、`browser/src/web_contents.rs`（`UpdateTitle` `InvalidTitle` 驗證）、`browser/src/navigation_controller.rs`（50 筆剪枝、`pending` `HistoryIndex` 平移、64 MiB 淘汰／邊界／距離排序／保護 `current`）與 `shell/src/automation_session.rs`（穩定 CDP `Entry.id` 讀取與查找）。
  - **第 3 階段（20/20 caught）**：涵蓋 `protocol/src/bounded.rs`（`bounded_frame_name` 超限回 `""` 不截斷）、`renderer/src/render_thread/documents.rs`（`DidChangeName` 重複超長去重、`child_frame_created` 預填 `last_sent_name`、`frame_token_swapped` 移轉 `non_empty_srcdocs`、`navigate_child` 一般 `Src` 不發空 `DidChangeSrcDoc`／> 16 MiB 清除既有 `srcdoc`／追蹤有效 `srcdoc`、`RendererStorageHost` 超大 `Remove` 攔截）、`browser/src/frame_tree.rs`（64 MiB 分頁 `srcdoc` 總量／exact 邊界／超限清空舊值／`detach_nodes` 扣減／`reset_with_host` 歸零）、`browser/src/web_contents.rs`（`DidChangeSrcDoc` UTF-8 檢驗 → `InvalidSrcdoc`、`record_blocked_popup` 剝除 `post_data`）與 `browser/src/dom_storage.rs`（`!changed` 不入批次、`Batch::apply` `Remove` 遇 `clear_all_first` 消除與否則留 tombstone、`Clear` 清除待寫項、`commit` 先執行 `DELETE ALL`）。
- **Process 邊界壓力測試（`ci` profile）**：
  - 所有 A2 對應情境全數通過（結案前全套 `test.py boundary --no-build` 實測）：
    - `long-hash`：pass（Browser 成長 **6 MiB**，5 s；原 1,557 MiB）
    - `history-states`：pass（Browser 成長 **101 MiB**，5 s；原 > 700 MiB OOM）
    - `long-title`：pass（Browser 成長 **7 MiB**，5 s；renderer 零大 IPC）
    - `long-frame-name`：pass（Browser 成長 **6 MiB**，3 s；原觸發 `SrcdocOfUnknownFrame` 殺 renderer）
    - `long-window-name`：pass（Browser 成長 **6 MiB**，5 s；原 720 MiB OOM）
    - `local-storage-churn`：pass（Browser 成長 **35 MiB**，5 s；原 735 MiB）
    - `storage-events-to-another-tab`：pass（22 MiB，13 s）、`storage-quota`：pass（5 MiB，3 s）、`srcdoc-frame-removed`：pass（8 MiB，39 s）
    - `long-hash-referrer` 不再觸發 `browser-memory`（99 MiB，僅剩歸屬 A4 的 `InvalidReferrer`），已同步更新 `tests/boundary/long-hash-referrer.toml`。
  - 全套 65 項中 64 項符合預期；唯一差異為無關的 `fetches-to-a-silent-server`（Windows 開啟 5,786 sockets 時 RSS 270 MiB，略高於 Linux 256 MiB 門檻）。
  - `test.py boundary --no-build --explore 20`（三階段各跑 20 個新 seed）：第 3 階段最終 20/20 符合預期（10 pass、10 既有 `DetachUnknownFrame`、**0 次 `SrcdocOfUnknownFrame`**，去除冗餘空 `DidChangeSrcDoc` 亦消除了該條競態）。
- **WPT（`ci` profile，`--processes 8`）**：
  - `html/browsers/history/`：原本預期失敗的 4 支限速與檢查順序測試（`history_pushstate_too_many_calls.optional.html`、`history_replacestate_too_many_calls.optional.html`、`history_pushstate_too_many_calls_ordering.optional.html`、`history_replacestate_too_many_calls_ordering.optional.html`，共 8 個 subtests）全數轉綠並移除過時 `.ini`；整目錄 140 支測試（613 項檢查）**0 unexpected（610 expected，3 skipped）**。
  - `webstorage/`：54 支測試（1,344 項檢查）**0 unexpected（1,343 expected，1 skipped）**。
  - `html/browsers/windows/browsing-context-names/`：18 支測試（39 項檢查）**0 unexpected（39 expected）**。
  - `html/semantics/embedded-content/the-iframe-element/`：77 支測試（178 項檢查），所有 `srcdoc`／`iframe` 測試皆通過；6 支差異皆屬先前未更新的 `sandbox`/`download`/HTTP 204 既有基線（未改動非本案基線）。
- **靜態檢查、格式化與全 Workspace 測試**：
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`python3 scripts/protocol_overview.py --check`、`python3 scripts/sanity.py` 全 8 項（`unsafe`、`deps`、`spans`、`boundary`、`tla`、`tests`、`numerics`、`docs`）及 `python3 scripts/sanity_boundary_test.py`（20 tests）全數通過。
  - 全 workspace 所有 crate 單元與整合測試及 `--doc`（含 `protocol` 6 支 `compile_fail` doctest）皆通過（`shell --test it` 平行跑時 `blob_registry::blob_stream_and_text_stream_multi_process` 偶發觸發既有 512-byte 測試 TCP barrier RST，單跑 0.45 s 穩定通過；其餘 1,049/1,050 與所有其餘 crate 皆一次通過）。

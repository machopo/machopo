# RFC 0149 的進度：Popup Blocker 提示與手動放行 UI

開始日期：2026-12-01。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. Browser 封鎖清單、URL 安全過濾與 `ContentSettings` 持久化 | 完成 | 2026-12-01 |
| 2. `crates/ui` `Position::Absolute`、雙版面網址列圖示與 `ViewTree` 浮動氣泡 | 完成 | 2026-12-02 |
| 3. 情境測試開關、端對端像素／真視窗驗收與文件收尾 | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 無手勢 `window.open`／腳本 `a.click()` 記錄於 `WebContents::blocked_popups()`，達 `MAX_BLOCKED_POPUPS = 25` 上限仍累計總數，單次重開帶 `Sec-Fetch-User: ?1` 並保留 sandbox | `cargo test -p browser --test it popup_blocker`（`blocked_popups_record_cap_and_reopen_with_user_activation`、`sandboxed_blocked_popup_preserves_sandbox_flags_on_reopen`） |
| 非法 URL（`about:crash`、`about:gpucrash`、`data:`、非本機 `file:`、`javascript:`）與空字串入清單前過濾為 `about:blank`；`!opens_windows` 靜默封鎖不入清單 | `cargo test -p browser --test it popup_blocker`（`blocked_popup_sanitizes_disallowed_urls_and_ignores_non_window_embedders`） |
| 主框架跨文件導覽、重新整理與崩潰清空清單；同文件導覽與子 frame 導覽保留清單 | `cargo test -p browser --test it popup_blocker`（`blocked_popups_lifecycle_across_navigation_reload_subframe_and_crash`） |
| `ContentSettings` 僅允許 tuple origin 跨分頁／跨磁碟 `Profile` 重開持久化（`StoragePartition::close()` 限時落盤）、可隨時撤銷、損毀自動重建、拒絕 opaque origin、OOPIF 依頂層 origin 判定 | `cargo test -p browser --lib content_settings`（4 項）；`cargo test -p browser --test it popup_blocker`（`content_settings_allows_across_tabs_persists_to_disk_and_rejects_opaque`、`oopif_unprompted_popup_checks_top_level_origin_permission`） |
| `crates/ui` 支援 `Position::Absolute`（`LayoutContainingBlock`、`compute_oof_layout`、containing-block 座標、hit-test／paint 順序與移除清理），且可搭配 `paints_to_layer` 與 `ScrollView` | `cargo test -p ui`（51/51 通過，含 3 項 `position_absolute_*` 測試與 `stale_views` 檢查） |
| `Omnibox` 內部右側 `24×24` `PopupBlockedButton`（`trailing_inset`、不搶焦點、游標維持預設箭頭）在 Horizontal／Sidebar 雙版面一致，並於 Light／Dark 主題正確繪製封鎖紅叉與允許態 | `cargo test -p shell --lib popup_bubble`（3 項）；`cargo test -p shell --lib trailing_inset` |
| `PopupBubble` 於獨立浮動圖層疊於網頁與浮出 Sidebar 之上、可點擊重開與切換 radio 權限、opaque 頁面隱藏 radio、收合浮出 Sidebar 不提前縮回、8 項關閉觸發全數生效 | `cargo test -p shell --test it popup_blocker`（`popup_blocker_indicator_bubble_reopen_permission_and_pixels`、`popup_blocker_bubble_close_triggers_and_floating_sidebar_and_opaque`，含 Light／Dark 與浮出 Sidebar GPU 像素回讀） |

## 做過的檢查

- 2026-12-01（步驟 1）：
  - `cargo test -p browser --lib content_settings`：4/4 通過。
  - `cargo test -p browser --test it popup_blocker`：7/7 通過（含 6 項新整合測試與既有 `window_open` 測試）。
  - Mutation test（`python scripts/test.py mutate rfcs/0149-popup-blocker-ui/mutants-stage1.toml`）：**20 / 20 全數抓到**，涵蓋 `content_settings.rs`（opaque 讀寫防線、啟動載入、INSERT／DELETE 持久化、`close()` 訊號）、`storage_partition.rs`（`StoragePartition::close()` 關閉 `content_settings`）與 `web_contents.rs`（`!opens_windows` 靜默擋、`block_popups_override`、`ContentSettings` 檢查、OOPIF 誤查 iframe origin、`popup_allowed_on_page`、`MAX_BLOCKED_POPUPS` 上限、`page_may_navigate_to` 過濾、opaque 頂層 origin 過濾、sandbox 傳遞、`has_user_activation`、`take_blocked_popup` 計數扣減、`DidCommitNavigation`／`renderer_gone` 清空）；註：`record_blocked_popup` 的 `asked_url.is_empty()` 分支在行為上與 fallback 進 `page_may_navigate_to("")` 等價，僅用於避免正常 `window.open("")` 輸出警告 log。確認 `target/mutate/originals/` 已清除且原檔全數還原。
  - `scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過（498 份文件）。
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`：零警告通過。
  - `cargo test --workspace -- --test-threads=8`：60 組測試套件、5,588/5,588 全數通過。
- 2026-12-02（步驟 2）：
  - `cargo test -p ui`：51/51 通過（含 3 項 `Position::Absolute` 新測試）。
  - `cargo test -p shell --lib`：111/111 通過（含 `popup_bubble` 3 項與 `omnibox` `trailing_inset` 1 項）。
  - `cargo test -p shell --test it popup_blocker`：2/2 通過（含 Light／Dark 浮動氣泡疊於綠色網頁與浮出 Sidebar 上的 GPU 像素回讀、單次重開、radio 權限切換、opaque 頁面與全部 8 項關閉觸發）。
  - Mutation test（`python scripts/test.py mutate rfcs/0149-popup-blocker-ui/mutants-stage2.toml`）：**22 / 22 全數抓到**。初跑抓到兩處測試與邊界強化點：`ui_oof_detach_leaves_hoisted` 補上「移動 OOF 節點進 `Display::None` 容器後未重排前立即 `hit_test`」斷言；`bv_sidebar_floats_drops_bubble` 發現收合側邊欄隱藏時 `Chrome::popup_indicator_rect()` 仍回傳舊快取座標並已修正，同時補上浮出側邊欄像素斷言。確認 `target/mutate/originals/` 已清除且原檔全數還原。
  - `scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過（498 份文件）。
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`：零警告通過。
  - `cargo test --workspace -- --test-threads=8`：60 組測試套件、5,597/5,597 全數通過。

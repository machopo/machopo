# RFC 0149 的進度：Popup Blocker 提示與手動放行 UI

開始日期：2026-12-01。完成日期：2026-12-02（Windows 11 x86-64）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. Browser 封鎖清單、URL 安全過濾與 `ContentSettings` 持久化 | 完成 | 2026-12-01 |
| 2. `crates/ui` `Position::Absolute`、雙版面網址列圖示與 `ViewTree` 浮動氣泡 | 完成 | 2026-12-02 |
| 3. 情境測試開關、端對端像素／真視窗驗收與文件收尾 | 完成 | 2026-12-02 |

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
| 內部 `Machopo.setBlockPopups` 協定編解碼、全視窗既定與新分頁傳播，以及 `window block-popups=on\|off` 情境設定於無頭與 `--window` 真視窗一致運作（不新增 `machopo --help` 旗標、WPT 預設放行不回歸） | `cargo test -p protocol --test it automation`；`cargo test -p shell --lib -- scenario::tests::window_settings automation::tests::block_popups_override_is_sent_before_steps`；`cargo test -p shell --test it -- set_block_popups_applies_to_existing_and_new_tabs window_block_popups_setting_controls_unprompted_popups`；`python scripts/test.py scenarios popup-blocker`；`python scripts/test.py scenarios --window popup-blocker` |

## 做過的檢查

全部於 2026-12-01 至 2026-12-02 在 Windows 11 x86-64（`rust-toolchain.toml` 釘住之 Rust toolchain，GPU 為 AMD Radeon RX 7900 XTX Dx12）完成：

- **新增自動化測試（19 項單元／整合／GPU 像素測試 ＋ 1 份情境測試）**：涵蓋 `protocol`（`automation` 擴充雙向編解碼與非法參數斷言）、`browser`（4 項 `content_settings` 單元 ＋ 6 項 `popup_blocker` 整合）、`ui`（3 項 `position_absolute_*`）、`shell`（3 項 `popup_bubble` ＋ 1 項 `omnibox::trailing_inset` ＋ 1 項 `automation::block_popups_override_is_sent_before_steps` ＋ 擴充 `scenario::window_settings` ＋ 2 項 `browser_view` GPU 像素整合 ＋ `automation_pipe::set_block_popups_applies_to_existing_and_new_tabs` ＋ `windowless::window_block_popups_setting_controls_unprompted_popups`），以及 `tests/scenarios/popup-blocker.txt`（與 `pages/popup-{blocker,blocker-check,target}.html`）。
- **Mutation test（總計 54 / 54 全數捕獲，執行後均已確認 `target/mutate/originals/` 清空還原）**：
  - 步驟 1（`rfcs/0149-popup-blocker-ui/mutants-stage1.toml`）：20 / 20 捕獲（涵蓋 `content_settings.rs`、`storage_partition.rs` 與 `web_contents.rs`；註：`record_blocked_popup` 的 `asked_url.is_empty()` 僅避免空網址記警告 log，行為與 fallback 進 `page_may_navigate_to("")` 等價）。
  - 步驟 2（`rfcs/0149-popup-blocker-ui/mutants-stage2.toml`）：22 / 22 捕獲。首輪抓到兩處測試與邊界強化點：`ui_oof_detach_leaves_hoisted` 補上「移動 OOF 節點進 `Display::None` 容器後未重排前立即 `hit_test`」斷言；`bv_sidebar_floats_drops_bubble` 發現收合側邊欄隱藏時 `Chrome::popup_indicator_rect()` 仍回傳舊快取座標並已修正，同時補上浮出側邊欄 GPU 像素斷言。
  - 步驟 3（`rfcs/0149-popup-blocker-ui/mutants-stage3.toml`）：12 / 12 捕獲。首輪發現 `tests/scenarios` binary 未設 `MACHOPO_SLOW_TESTS` 時直接略過，改以常駐整合測試 `windowless::window_block_popups_setting_controls_unprompted_popups` 覆蓋並將 `scenario.window.block_popups` 集中於 `windowless::run` 單一處套用後全數捕獲。
- **情境與真視窗確認（2026-12-02，Windows 11）**：
  - `python scripts/test.py scenarios popup-blocker window-open sidebar`：全數通過（`mac` 與 `other` 兩套快捷鍵皆綠燈）。
  - `python scripts/test.py scenarios --window popup-blocker`：真視窗（1/1）通過。目視檢視 `target/automation-results/popup-blocker/{bubble-horizontal,bubble-sidebar,bubble-allowed}.png`：確認網址列右側封鎖紅叉與允許態圖示清晰、`trailing_inset` 保護側邊欄短網址不重疊、橫式與側邊欄（跨越網頁圓角卡片）浮動氣泡的圓角／陰影／漸層淡出／radio 切換與點擊重開後清單即時扣減皆正確渲染。
- **Benchmark 工具回歸測試（因應修改 automation pipe CDP 方法）**：
  - `python scripts/bench/speedometer/speedometer_test.py`：126 tests OK（skipped=8）。
  - `python scripts/bench/blink_perf/blink_perf_test.py`：37 tests OK（skipped=2）。
  - `python scripts/bench/raster/raster_test.py`：13 tests OK（skipped=1）。
  - `python scripts/bench/census/census_test.py`：5 tests OK。
- **格式、Lint、靜態檢查與最終 Workspace 測試**：
  - `cargo fmt --check`：通過（全數修改與新增檔案皆為純 LF）。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告）。
  - `python scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：7 項全數通過（498 docs 檢查通過）。
  - `cargo test --workspace -- --test-threads=8`：60 組測試套件、**5,600 passed, 0 failed**（2 ignored）。

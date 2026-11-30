# RFC 0143 的進度：`DidFinishLoad` 不綁畫面

<!-- 排程（開始實作）時複製進 RFC 的資料夾。怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-11-30。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. renderer 和 protocol：`DidFinishLoad` 不綁 frame（`ReftestWaitEnded` 照舊），`VisualStateReady` 帶 token、誰要都答覆，自動化不丟第一張 frame 之前的輸入；headless 和測試的 harness 改用 visual state 等畫面 | 做完 | 2026-11-30 |
| 2. 自動化：`Machopo.waitForLoad`、machopodriver 的 Navigate To、`raster.py`；WPT 的兩個 known intermittent 拿掉；reftest、WPT、情境、量測工具；文件 | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 載入完就告訴 Browser，不等畫面：一張 frame 都畫不出來的分頁照樣收到 `DidFinishLoad` | `cargo test -p browser --test it navigation::a_load_is_told_with_no_frame_drawn` |
| 隱藏的分頁載入完當場告訴 Browser | `cargo test -p browser --test it multi_local_root` |
| visual state 誰要都答覆，帶畫好的那張 frame 的 token | `cargo test -p browser --test it navigation::a_renderer_answers_a_visual_state_with_its_frame` |
| 自動化的點擊進到載入完、還沒畫出來的文件；真人的照舊丟掉 | `cargo test -p browser --test it navigation::links::automations_click_reaches_a_document_not_drawn_yet`、`navigation::links::an_ack_waits_for_the_frame_its_input_asked_for` |
| headless 讀回的是載入完（`reftest-wait` 結束）的畫面，「載入後畫了幾張」照舊 | `cargo test -p shell --test it canvas::a_draw_asks_for_a_frame` 和其他 headless 的測試 |
| machopodriver 的 Navigate To 在 `load` 之後卡住的頁面上照樣回來 | `cargo test -p shell --test it webdriver::a_navigation_ends_with_load_not_with_a_frame` |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 第 1 步（2026-11-30，Linux，Fedora 45，x86_64）

- 新的測試：browser 的 `navigation::a_load_is_told_with_no_frame_drawn`（Viz 不送 BeginFrame，`DidFinishLoad` 照樣來）、`navigation::a_renderer_answers_a_visual_state_with_its_frame`（沒有任何 flag 的 renderer 答覆 visual state，token 是交給 Viz 的那一張）、`navigation::links::automations_click_reaches_a_document_not_drawn_yet`（Viz 扣住 frame、新文件載入完沒畫時，`automation` 的點擊跟著連結走）。
- 改的測試和 harness：
  - browser 的 `DrivenViz::until_loaded` 載入完再等一個 visual state 的 frame（`until_drawn`）；
  - shell 的 headless 在 `DidFinishLoad` 之後要 visual state；`browser_view`、`window_open` 的 harness 在載入完之後等顯示的分頁畫好再點；
  - automation pipe 的 `Browser::drawn`（截一次圖）用在滾輪和 trace 的測試；
  - machopodriver 的「Navigate To 等那張 frame 到逾時」改寫成 `webdriver::a_navigation_ends_with_load_not_with_a_frame`；
  - `navigation::query_element::it_is_ignored_without_automation` 不再送 visual state（現在誰要都答覆）。
- 做到一半的設計改變（`README.md` 的「已決定的事項」第 2、4、5 條，寫了理由）：
  - visual state 從「`web_tests` 下也答覆」改成不看 flag：browser 的測試等畫面要它；
  - `ReftestWaitEnded` 照舊跟著 frame：拆開會讓「載入後畫了幾張」不穩；
  - 自動化不丟第一張 frame 之前的輸入：Navigate To 不等畫面之後，shell 有二十幾個測試的點擊和按鍵被丟掉，照 chromedriver 的 `--allow-pre-commit-input`。
- mutation test（`mutants-1a.toml`，`cargo test -p browser --test it navigation::`；`mutants-1b.toml`，shell 的 canvas、documents、network、selections、wasm_documents）：11 條全部抓到。弄壞的有：只有隱藏的分頁當場送、載入完之前就送、visual state 不帶 token、visual state 不等 frame 就答覆、自動化的輸入照樣丟、真人的輸入不丟、headless 在 `reftest-wait` 結束前就讀回、載入後的 frame 從頭算、載入不說 `reftest-wait`、載入不說失敗的子資源、class 還在就送 `ReftestWaitEnded`。
- 測試：renderer、browser、shell、protocol、compositor 1645 個全過；clippy 沒有警告。
- 階段的檢查：`cargo test --workspace` 4595 個通過、1 個失敗（`shell` 的 `script::an_idle_deadline_is_the_callbacks`，見下）；`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的七項都過。
- 不穩定的測試（都和這一步無關，查過）：
  - `shell` 的 `script::an_idle_deadline_is_the_callbacks` 在 `cargo test --workspace` 裡失敗一次（parent 的 callback 的 `timeRemaining()` 不大於 0），之後單獨跑五次、整個 `shell` 的 binary 跑十次都過：和 `docs/test-gaps.md` 記著的 `browser` 的 `idle_callbacks` 同一類（機器忙時 callback 晚到、過了 idle period 的期限），補進那一列。
  - `shell` 的 `renderer_sandbox::a_renderer_process_is_told_the_zone_a_copied_localtime_is`、`renderer_sandbox::a_renderer_process_has_only_the_listed_part_of_its_browsers_environment` 在整個 `shell` 的 binary 跑十次裡各失敗一次，單獨跑都過：前者 RFC 0127 的 progress 記過同樣在 `cargo test --workspace` 裡失敗一次；兩個都是啟動 sandbox 裡的 renderer process、讀它的環境，和載入完成、畫面無關。

# RFC 0143 的進度：`DidFinishLoad` 不綁畫面

<!-- 排程（開始實作）時複製進 RFC 的資料夾。怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-11-30。完成：2026-11-30，Linux（Fedora 45，x86_64）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. renderer 和 protocol：`DidFinishLoad` 不綁 frame（`ReftestWaitEnded` 照舊），`VisualStateReady` 帶 token、誰要都答覆，自動化不丟第一張 frame 之前的輸入；headless 和測試的 harness 改用 visual state 等畫面 | 做完 | 2026-11-30 |
| 2. 新文件（local root 的，或同一個 renderer 裡子 frame 的）畫出來之前的滾輪交給 main thread | 做完 | 2026-11-30 |
| 3. 自動化：machopodriver 的 Navigate To、`raster.py`；WPT 的兩個 known intermittent 拿掉；reftest、WPT、wdspec、情境、量測工具；文件 | 做完 | 2026-11-30 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 載入完成 | 載入完就告訴 Browser，不等畫面：一張 frame 都畫不出來的分頁照樣收到 `DidFinishLoad` | `cargo test -p browser --test it navigation::a_load_is_told_with_no_frame_drawn` |
| 載入完成 | 隱藏的分頁載入完當場告訴 Browser | `cargo test -p browser --test it multi_local_root` |
| 載入完成 | 頁面載入時開了前景的彈出視窗，Navigate To 不再卡住 | WPT 的 `html/infrastructure/urls/base-url/`（兩個 known intermittent 拿掉了；重現的方法在 `details.md`） |
| visual state | 誰要都答覆，帶畫好的那張 frame 的 token | `cargo test -p browser --test it navigation::a_renderer_answers_a_visual_state_with_its_frame` |
| headless | 讀回的是載入完（`reftest-wait` 結束）的畫面，「載入後畫了幾張」照舊 | `cargo test -p shell --test it canvas::a_draw_asks_for_a_frame documents::the_load_is_drawn` 和其他 headless 的測試；`python3 scripts/test.py reftest` |
| 輸入 | 自動化的點擊進到載入完、還沒畫出來的文件；真人的照舊丟掉 | `cargo test -p browser --test it navigation::links::automations_click_reaches_a_document_not_drawn_yet navigation::links::an_ack_waits_for_the_frame_its_input_asked_for` |
| 輸入 | 新文件畫出來之前，compositor 不拿沒有它的 layer 處理滾輪，交給 main thread；畫出來之後照舊自己處理 | `cargo test -p compositor a_wheel_before_a_new_document_is_drawn_goes_to_the_main_thread` |
| 輸入 | 自動化的滾輪進到載入完、還沒畫出來的最上層文件；真人的滾輪進到還沒畫出來的子 frame 的新文件 | `cargo test -p browser --test it navigation::links::automations_wheel_reaches_a_document_not_drawn_yet navigation::links::a_wheel_reaches_a_child_frames_document_not_drawn_yet`；WPT 的 `dom/events/scrolling/`、`uievents/`；wdspec 的 `perform_actions/wheel_frame.py` |
| 自動化 | machopodriver 的 Navigate To 在 `load` 之後卡住、畫不出來的頁面上照樣回來 | `cargo test -p shell --test it webdriver::a_navigation_ends_with_load_not_with_a_frame` |
| 自動化 | 截圖照樣是載入完的畫面 | `python3 scripts/test.py wdspec`、`python3 scripts/test.py scenarios` |

## 做過的檢查

- **新的測試**：
  - browser：`navigation::a_load_is_told_with_no_frame_drawn`（Viz 不送 BeginFrame，`DidFinishLoad` 照樣來）、`navigation::a_renderer_answers_a_visual_state_with_its_frame`（沒有任何 flag 的 renderer 答覆 visual state，token 是交給 Viz 的那一張）、`navigation::links::automations_click_reaches_a_document_not_drawn_yet`、`navigation::links::automations_wheel_reaches_a_document_not_drawn_yet`（Viz 扣住 frame、新文件載入完沒畫時，自動化的點擊跟著連結走、滾輪捲新文件）、`navigation::links::a_wheel_reaches_a_child_frames_document_not_drawn_yet`（點連結讓 iframe 換成高的文件、還沒畫出來時，真人的滾輪由新文件收到、捲 100）。
  - compositor：`a_wheel_before_a_new_document_is_drawn_goes_to_the_main_thread`。
- **改的測試和 harness**：browser 的 `DrivenViz::until_loaded` 載入完再等一個 visual state 的 frame（`until_drawn`）；shell 的 headless 在 `DidFinishLoad` 之後要 visual state；`browser_view`、`window_open` 的 harness 在載入完之後等顯示的分頁畫好再點；automation pipe 的 `Browser::drawn`（截一次圖）用在 trace 的測試；machopodriver 的「Navigate To 等那張 frame 到逾時」改寫成 `webdriver::a_navigation_ends_with_load_not_with_a_frame`；`navigation::query_element::it_is_ignored_without_automation` 不再送 visual state。
- **做到一半的設計改變**（`README.md` 的「已決定的事項」第 2、4、5、6 條，寫了理由）：
  - visual state 從「`web_tests` 下也答覆」改成不看 flag：browser 的測試等畫面要它；
  - `ReftestWaitEnded` 照舊跟著 frame：拆開會讓「載入後畫了幾張」不穩；
  - 自動化不丟第一張 frame 之前的輸入：Navigate To 不等畫面之後，shell 有二十幾個測試的點擊和按鍵被丟掉，照 chromedriver 的 `--allow-pre-commit-input`；
  - 多了第 2 步：整套 WPT 有 5 個用 testdriver 送滾輪的測試失敗（`dom/events/scrolling/`、`uievents/order-of-events/mouse-events/` 的 `wheel-*`），wdspec 的 `perform_actions/wheel_frame.py` 有 6 個（iframe 裡的滾輪）：滾輪落在新文件畫出來之前，compositor 拿還沒有它的 layer 處理。起初只把最上層文件的 commit 告訴 compositor，wdspec 還剩 `test_scroll_on_not_scrollable_element_in_iframe[cross-origin]` 失敗（iframe 的新文件 commit 了、最上層的沒換），改成告訴下一次 commit 的編號，子 frame 的 commit 也告訴。
- **mutation test**：`mutants-1a.toml`（6 條）、`mutants-1b.toml`（5 條）、`mutants-2.toml`（7 條），全部抓到。弄壞的有：只有隱藏的分頁當場送、載入完之前就送、visual state 不帶 token、visual state 不等 frame 就答覆、自動化的輸入照樣丟、真人的輸入不丟、headless 在 `reftest-wait` 結束前就讀回、載入後的 frame 從頭算、載入不說 `reftest-wait`、載入不說失敗的子資源、class 還在就送 `ReftestWaitEnded`；滾輪照舊拿舊的 layer 處理、所有滾輪都交給 main、compositor 不記住告訴的編號、renderer 不告訴最上層文件的 commit、不告訴子 frame 文件的 commit、把那次 commit 之前的 frame 當成畫出來了、交給 main 的滾輪不能取消。machopodriver 拿掉的 `Machopo.waitForLoad` 呼叫沒有 mutation：第 1 步之後它和 `load` 的 lifecycle event 幾乎同時滿足，加回去只多一個來回，測試分不出來。
- **原本的卡住**：用 `details.md` 的重現方法（監看那兩個測試、跑整個目錄）跑二十輪都不卡；兩個 WPT 的 known intermittent 拿掉。
- **`raster.py`**：`Machopo.waitForLoad` 答覆之後先等 2 秒才量，不依賴「答覆時已經畫好」，不用改。
- **WPT 和 wdspec 跑出的其他非預期結果，查過**：
  - `html/infrastructure/urls/base-url/base-url-javascript-nav.https.window.js` 和 `workers/baseurl/alpha/xhr-in-moduleworker.html` 從 ERROR 變成 OK：前者的斷言在第二個 `load` handler 裡（`t.done()` 之後）丟出錯誤，ERROR 或 OK 看空文件載入完和 harness 送出結果誰先，`DidFinishLoad` 早了一張 frame 讓 OK 變多（單獨跑六次都是 OK）；後者沒有 `XMLHttpRequest`，子測試照舊 FAIL，worker 的錯誤沒被 `onerror` 取消、再到 window 回報一次，比 harness 送出結果早是 ERROR、晚是 OK（六次各三次）。兩個的預期都改成 `[ERROR, OK]`，`.ini` 寫了原因。
  - wdspec 的 `element_click/navigate.py::test_link_closes_window` 從 FAIL 變成 PASS（連跑三次）：點擊關掉視窗的連結之後，Navigate 不再等那個視窗的 frame。拿掉預期。
  - wdspec 的 `take_element_screenshot/scroll_into_view.py::test_scroll_into_view` FAIL：`main`（`b32f8a36`，這份開始之前）上一樣失敗，CI 每天的 wdspec 從能查到的 2026-11-24 起每次都只有這一個失敗，和這份無關。兩張元素截圖在 input 的圓角上有 16 個像素差 1 個灰階（一個在 root 的 layer，一個在捲動容器的 layer），還沒查原因。
  - `speedometer_test.py` 的 `MachopoTests.test_the_windows_are_the_runners_times` 失敗（區間比 runner 回報的長 0.196 ms，容許 0.15）：RFC 0089、0094、0111 記過的同一個，和這份無關。
- **不穩定的測試**（都和這份無關，查過）：
  - `shell` 的 `script::an_idle_deadline_is_the_callbacks` 在 `cargo test --workspace` 裡失敗一次（parent 的 callback 的 `timeRemaining()` 不大於 0），之後單獨跑五次、整個 `shell` 的 binary 跑十次都過：和 `docs/test-gaps.md` 記著的 `browser` 的 `idle_callbacks` 同一類（機器忙時 callback 晚到、過了 idle period 的期限），補進那一列。
  - `shell` 的 `renderer_sandbox::a_renderer_process_is_told_the_zone_a_copied_localtime_is`、`renderer_sandbox::a_renderer_process_has_only_the_listed_part_of_its_browsers_environment` 在整個 `shell` 的 binary 跑十次裡各失敗一次，單獨跑都過：前者 RFC 0127 的 progress 記過同樣在 `cargo test --workspace` 裡失敗一次；兩個都是啟動 sandbox 裡的 renderer process、讀它的環境，和載入完成、畫面無關。
  - WPT 的 `partitioned-cookies` 是已知的不穩定；`intersection-observer` 的 delay 測試在整套裡失敗一次，單獨跑十次、下一次整套都過。
- **跑過的檢查**（2026-11-30，Linux）：`cargo test --workspace`（5413 個通過、0 個失敗）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs；`test.py reftest`、`test.py scenarios`（103 次、0 個失敗）、整套 `test.py wpt`（上面那些以外沒有非預期的結果）；第 2 步之後再跑 `test.py wpt dom/events/scrolling uievents`（104 個測試、0 個非預期）和整套 `test.py wdspec`（163 個測試，只有上面那個截圖）；量測工具的 `speedometer_test.py`（上面那個以外都過）、`blink_perf_test.py`、`raster_test.py`、`census_test.py`。

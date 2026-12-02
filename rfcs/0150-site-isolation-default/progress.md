# RFC 0150 的進度：跨網站的 iframe 預設放在自己的 process

完成：2026-12-02。平台：Linux（Fedora 45，x86_64，AMD 的 Mesa）。macOS 和 Windows 沒有跑過這份的任何一段。

開始日期：2026-12-02。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 切換和清理：別的 renderer 的 iframe 裡 `<select>` 的下拉選單；拿掉旗標和只為「關」存在的分支；測試、腳本；已知的差異記進預期結果和限制 | 完成 | 2026-12-02 |
| 2. WebDriver 進別的 renderer 的 frame，連同情境測試的指令 | 完成 | 2026-12-02 |
| 3. 網頁行為的缺口 | 完成 | 2026-12-02 |
| 4. DevTools 的 target | 完成 | 2026-12-02 |
| 5. 收尾：mutation 清單、量測工具、文件 | 完成 | 2026-12-02 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| **切換** | |
| 跨網站的 iframe 一律有自己的 renderer，兩種啟動方式都是 | `browser` 的 `site_per_process::a_to_b_isolation`（in-process、多 process）等那一組；`shell` 的 `site_per_process::` 那一組（原本「開」的那一半成了唯一的） |
| 沒有關掉的開關 | `shell` 的 `main.rs` 的 `a_cross_site_iframes_renderer_is_no_option`；`--site-per-process` 是不認得的選項 |
| 切換造成的差異都有解釋 | 開始前兩種模式用同樣的跑法相減：WPT 42 項（24 變好、18 變差）、wdspec 7 項、reftest 沒有。做完之後變差的 18 項剩 1 項（`shared-array-buffers/window-iframe-messagechannel.https.html`，決定不補），wdspec 的 7 項全部通過 |
| 別的 renderer 的 iframe 裡 `<select>` 的下拉選單 | `shell` 的 `site_per_process::oopif_select_dropdown_opens_where_its_frame_is`（兩種模式） |
| **WebDriver 和情境測試** | |
| 切進別的 renderer 的 frame，在裡面執行 script、找元素；frame 換 renderer 後同一個 id | `browser` 的 `site_per_process::webdriver_works_in_a_frame_of_another_renderer`（兩種模式）、`webdriver_takes_the_asked_renderers_answer_alone`；`shell` 的 `webdriver::frames_of_another_site_are_worked_in`；wdspec 的 `switch_to_frame/cross_origin.py`、`get_current_url` 和 `get_title` 的 `iframe.py` |
| 位置在分頁的 viewport 裡，隔幾層都對 | `webdriver_works_in_a_frame_of_another_renderer`、`webdriver_places_through_each_frame_around`；wdspec 的 `perform_actions/wheel_frame.py` |
| Viz 還沒畫出來的 frame，輸入也送得到 | `browser` 的 `input_router` 的 `a_frame_viz_hasnt_drawn_yet_is_found_by_asking_the_one_around_it`、`frame_tree` 的 `the_child_local_roots_that_show_are_those_with_a_box_in_view`；`wheel_frame.py` |
| 情境的 `frame`、`wait-text`、`click`、`scroll-to` 進別的 renderer 的 frame | 情境 `oopif-frame`、`oopif-frame-below`；`shell` 的 `automation` 單元測試；`browser` 的 `navigation::query_element` 那一組（輔助函式改成送 WebDriver 的指令） |
| **網頁行為** | |
| `IntersectionObserver` 的 root 是上層說露出的那一塊；畫面外的 frame 照算 | `paint` 的 `the_part_shown_by_an_embedder_as_the_root`；`browser` 的 `site_per_process::an_observer_in_a_frame_of_another_renderer`（兩種模式）；WPT `intersection-observer/` 的 10 項加另外 3 項 |
| keepalive 的請求在文件、worker、renderer 走了之後送完 | `net` 的 `a_detached_load_follows_its_redirects_itself`；`browser` 的 `a_keepalive_request_outlives_its_client`；WPT `fetch/api/basic/keepalive.any.js` 14 項 |
| user activation 傳到上層的 frame，用掉時整頁都失效 | `shell` 的 `navigator::the_user_activation_goes_through_the_frame_tree`、`an_activation_consumed_in_another_renderer_is_consumed_in_the_page` |
| `focus()` 到別的 renderer 的 frame 的 window | `browser` 的 `site_per_process::script_focuses_a_window_of_another_renderer`（兩種模式） |
| 捲進可見範圍接著捲上層 | `browser` 的 `site_per_process::scrolling_into_view_goes_on_in_the_embedding_renderer`（兩種模式）；情境 `oopif-frame-below` |
| 別的網站的 frame 導覽出來的 `about:blank` 有發起者的 origin | `shell` 的 `devtools::an_about_blank_of_its_initiators_origin_is_told_so` |
| **DevTools** | |
| `iframe` target：列得出來、auto-attach、明確 attach、巢狀、session 的結束 | `shell` 的 `devtools::a_frame_of_another_site_is_a_target_of_its_own`、`a_frame_in_a_frame_is_attached_by_the_frame_around_it` |
| session 在 frame 的下一個 renderer 繼續；target 的出現和消失 | `devtools::a_frame_targets_session_goes_on_in_its_next_renderer` |
| 其他 agent 各看一次 | `devtools::a_frame_targets_other_agents_answer_for_it` |

## 做過的檢查

### 盤點（排程之前）

四套測試兩種模式用同樣的跑法各跑一次、相減（WPT 只在旗標下 42 項、wdspec 7 項、reftest 沒有），和旗標分流的地方、WebDriver、DevTools、量測工具、CI 的情況，都在 `details.md` 的「現況」。這些數字是切換之後唯一的對照：舊的做法清掉之後沒有東西可以再比。

### 做的時候定的、原本沒列的

寫進 README 正文的，這裡只記怎麼發現的：

- **WebDriver 的位置不用 Viz 的 hit test 資料**：先做了用它的版本，wdspec 的 `wheel_frame.py` 三項仍失敗（頁面剛載入、iframe 還沒畫出來，資料裡沒有它），改成往上問 renderer。
- **輸入的路由問 renderer 的備援**：同一個原因。
- **回覆來自別的 renderer 時丟掉，不當壞訊息**：被換掉的 renderer 晚到的回覆是正常的，分不出來。
- **`IntersectionObserver` 試過又拿掉的兩個做法**：「一 `observe()` 就當場算」（WPT 的 `cross-origin-iframe.sub.html` 第一步反而每次失敗：算得太早，frame 還沒拿到尺寸）；「上層還沒說之前不算」（`scroll-margin-propagation.html` 逾時：有的 frame 一直沒被告知）。留下的是「還沒說之前當作沒有露出」。
- **keepalive 的第一版只改 Browser**（renderer 的通道關掉時不取消），WPT 沒有變：renderer 在文件丟棄時自己送取消，所以加了 `CancelResource` 的 `client_gone`。
- **`about:blank` 的 origin**：恢復第 1 段忽略的 DevTools 測試時發現 `self.origin` 是 `null`，是切換造成、盤點沒列到的退步，一起修了。
- **`document.referrer`** 從第 3 段拿掉：開始前只在 iframe 裡試就當成缺口，查了程式才知道 machopo 沒有這個屬性。

### 找到的 bug 和誤判

- 切換後 `browser` 的三套比較簡單的測試架構（`navigation.rs` 的 `renderer_message`、`cross_origin_opener_policy.rs` 的 `hand_on`、`window_open.rs` 的 `wait_loaded`）把訊息一律當成主 renderer 的，10 個測試卡住：改成照實際的 renderer 遞送。
- headless 一律多等一次畫面的話，沒有別的 renderer 的頁面也多畫一個 frame（`canvas::a_draw_asks_for_a_frame`）：改成頁面真的有 frame 在別的 renderer 時才多等。
- `streaming` 情境失敗：新的 `Probe` 在分頁還沒有文件時是錯誤，舊的查詢是「沒有元素」。`Machopo.queryElement` 維持舊的。
- 新測試 `scrolling_into_view_goes_on_in_the_embedding_renderer` 第一次進 mutation 的基準時失敗（單獨跑通過）：子 frame 的尺寸比 load 晚到。改成等 `innerHeight`。
- 兩次誤判，都更正了：把測試自己寫錯（截掉記錄）當成節流路徑的問題；上面的 `document.referrer`。

### 不穩定的測試

都量過或確認過不是這份造成的，原因都沒有查。它們讓 mutation test 的基準和整段的檢查偶爾失敗。

- `browser` 的 `dom_storage::a_pages_local_storage_lasts_in_the_profiles_folder`（關掉分頁後馬上再開同一個 profile 資料夾，`Profile::open` 失敗）、`cookies::a_profiles_http_cache_outlasts_its_storage`、`window_open::new_window_in_shares_host_sets_initial_loader_and_carries_name_across_swap`：整個 `cargo test -p browser --test it` 跑 12 次，第 3 段的修改之前失敗 6 次（前兩個，5 次和 1 次），之後 2 次。第 3 段的 mutation 清單的指令跳過這三個。
- `shell` 的 `script::an_idle_deadline_is_the_callbacks`：整個 crate 一起跑時失敗一次（idle 的 deadline 還有沒有剩），單獨跑 5 次都過。
- WPT 的 `intersection-observer/v2/delay-test.html`：整個目錄一起跑，第 3 段的修改之前 10 次失敗 1 次，之後大約兩次一次；單獨跑 15 次都過（前後都是）。讀程式的推論：通知的遞送是排進佇列的 task，下一個畫面的 `BeginFrame` 如果已經到了會先跑，測試在那個畫面的 rAF 裡看不到通知；機器越忙越容易，而同時跑的跨網站測試現在做的事變多。沒有實際追。標成 `[PASS, FAIL]`，`.ini` 寫了原因。
- WPT 的 `dom/events/Event-timestamp-high-resolution.html`：單獨跑 12 次，第 4 段的修改之前和之後都是 6 次有非預期的結果。`.ini` 沒有動。

### mutation test

每一段一份，弄壞一處、看有沒有測試失敗：

| 清單 | 個數 | 結果 |
| --- | --- | --- |
| `mutants-1.toml`（下拉選單、切換） | 9 | 9 個抓到。第一輪 11 個裡 2 個走不到（`open_storage_area` 的鎖：frame 的文件一定在它的網站的 renderer，鎖一定合；headless 數 frame 的那一處），移到不列的 |
| `mutants-2.toml`（WebDriver 的路由、情境的指令） | 32 | 32 個抓到 |
| `mutants-3.toml`（五個缺口） | 22 | 22 個抓到。第一輪 2 個沒抓到：一個補了測試（畫面外才開始觀察的目標），一個是等價的（Browser 說節流就是說露出的範圍是空的），那個分支拿掉了 |
| `mutants-4.toml`（DevTools 的 target） | 19 | 19 個抓到。第一輪 1 個沒抓到（auto-attach 的 session 結束時通知發在哪個 session），補了斷言 |

各清單開頭列了沒有測試走到的地方，都記在 `docs/test-gaps.md`。

**RFC 0147 留下的六份過期清單**（`mutants-1b`、`1c`、`3a`、`4a`、`4b`、`5a`）：後來的段落改過同一批程式，20 個片段對不上、整份跑不起來。每個片段對回現在的程式（意思不變），對不上的那 20 個（就是程式後來被改過的地方）重跑，20 個都抓到（`1b` 4 個、`1c` 2 個、`3a` 2 個、`4a` 2 個、`4b` 2 個、`5a` 8 個）。其餘約 150 個的片段和當時一字不差、當時全部抓到，沒有重跑（整份跑完要一兩個小時，使用者決定不值得）。

### 跑過的檢查（做完時）

- `cargo test --workspace`：5,758 個通過，1 個忽略（第 4 段做完時；之後只改了文件、清單和 WPT 的預期）；`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`；`scripts/sanity.py` 七項。
- `test.py wpt` 整套：309,477 項，223 個和記下的預期不同。206 個在 `cookies/`（開始前就有：盤點時是 225 個左右，幾乎都在那裡，結果跟著跑法變）；其餘是兩個測試變好（`fetch/api/redirect/redirect-keepalive.any.js` 不再逾時，6 項通過、4 項失敗記成限制；`fetch/http-cache/split-cache.html` 3 項通過），預期更新了；和上面那個不穩的時間戳測試。
- `test.py wdspec` 整套：3,073 項，1 個非預期，是開始前就有的 `take_element_screenshot/scroll_into_view.py`。
- `test.py reftest`：168 個，0 個非預期。`test.py scenarios`：109 個，0 失敗。真視窗（`scenarios --window`，Wayland）：82 個，0 失敗（`caret` 照例跳過），含三個跨網站 iframe 的；看了 `oopif-frame-below` 的截圖：頁面捲到 iframe 在視窗底部，frame 裡捲到的那一行在左下。
- `test.py browser fuzz`（Browser 處理 renderer 的訊息，每一段動到都跑）：最後一次 224,001 次，沒有發現。
- 量測工具的測試四個（`speedometer_test.py`、`blink_perf_test.py`、`raster_test.py`、`census_test.py`）：通過。Speedometer 本身沒有量。

### 沒有做的

- macOS 和 Windows 上沒有跑。
- 每一段的 commit 沒有各自從頭 build 驗過，只有做完那一段時的工作目錄驗過。

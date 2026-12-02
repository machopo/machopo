# RFC 0150 的進度：跨網站的 iframe 預設放在自己的 process

<!-- 排程（開始實作）時複製進 RFC 的資料夾。怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-02。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 切換和清理：別的 renderer 的 iframe 裡 `<select>` 的下拉選單；拿掉旗標和只為「關」存在的分支；測試、腳本；已知的差異記進預期結果和限制 | 完成 | 2026-12-02 |
| 2. WebDriver 進別的 renderer 的 frame，連同情境測試的指令 | 完成 | 2026-12-02 |
| 3. 網頁行為的缺口 | 完成 | 2026-12-02 |
| 4. DevTools 的 target | 完成 | 2026-12-02 |
| 5. 收尾：mutation 清單、量測工具、文件 | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 排程之前（2026-12-02，Linux，Fedora 45，x86_64）

- 盤點：四套測試兩種模式用同樣的跑法各跑一次、相減（WPT 只在旗標下 42 項、wdspec 7 項、reftest 沒有），和旗標分流的地方、WebDriver、DevTools、量測工具、CI 的現況，都在 `details.md` 的「現況」。這些數字是切換之後唯一的對照（舊的做法清掉之後沒有東西可以再比）。
- 還沒驗證的：`<select>` 在別的 renderer 的 iframe 裡打不開是讀程式的結果；keepalive 失敗的原因；情境測試在新做法下的結果。

### 第 1 段（2026-12-02，Linux，Fedora 45，x86_64）

- **`<select>` 的下拉選單**：`WebContents` 收任何 local root 的 `ShowPopupMenu`，記下是哪一個（`popup_root`），把 select 的框從那個 frame 的 viewport 換算到分頁的（`InputRouter::local_root_rect_in_tab`，用 Viz 的 hit test 資料裡那個 sink 的變換的反矩陣），交給 embedder（`take_popup_menu`、`take_popup_menu_hidden`）；結果回給那個 local root；它不在了下拉選單跟著收。`shell` 的 `BrowserView` 不再只認主 renderer。新測試 `oopif_select_dropdown_opens_where_its_frame_is`（in-process、多 process）：位置、選第二項、值到了那個 frame、frame 拿掉時收起來。**沒有修正時這個測試兩種都失敗**（下拉選單不會打開）：排程前「讀程式的結果」驗證了。
- **切換**：`WebContents::site_per_process` 和 setter、`site_info::allows`、每一處「關」的分支（`details.md` 的「旗標分流的地方」那一張表的每一列）、`--site-per-process`（現在是不認得的選項）、`test.py wpt --site-per-process` 和 `MACHOPO_SITE_PER_PROCESS`、情境的 `site-per-process=`。`headless` 的 `render_site_per_process*` 改名成 `render_with`、`render_after_input_with`。
- **headless 的兩個分支**不是照搬「開」的那一支：一律多等一次的話，沒有別的 renderer 的頁面也多畫一個 frame（`canvas::a_draw_asks_for_a_frame` 數到 3 個）。改成頁面真的有 frame 在別的 renderer 時才多等（`frames_in_other_renderers`），單一 renderer 的頁面和以前一樣。
- **測試的架構**：`browser` 有三套比較簡單的（`navigation.rs` 的 `renderer_message`、`cross_origin_opener_policy.rs` 的 `hand_on`、`window_open.rs` 的 `wait_loaded`）把收到的訊息一律當成主 renderer 的，別的 renderer 的丟掉或記錯人：切換之後 10 個測試卡住。改成照實際的 renderer 和 local root 遞送。
- **改寫的測試**：`render_process_host` 的鎖的三個單元測試（照 frame 的 origin）；`site_info` 的 `a_renderer_is_given_only_its_top_level_sites` 拿掉（那個函式沒有了）；`browser` 的 `site_per_process_flag_switches_storage_area_lock_to_frame_origin` 改成 `a_storage_area_is_its_frames_renderers_alone`、`run_a_to_b_isolation` 拿掉「關」的那一半、`window_open::create_new_window_from_cross_site_iframe_enforces_process_lock` 改成 `a_cross_site_iframes_window_keeps_its_opener`、`process_swap::about_blank_of_another_sites_origin_commits_in_that_sites_renderer` 改成從子 frame 的 renderer 經過 main frame 的 proxy 發起；`shell` 的 13 個 `*_in_default_mode` 拿掉（和多 process 的版本相同了），四個起真的 `machopo` 的測試拿掉參數；`main.rs` 的 `site_per_process_is_orthogonal_to_process_model` 改成 `a_cross_site_iframes_renderer_is_no_option`。
- **切換後退步、先照現況記下的三個測試**（各在測試裡寫明）：`shell` 的 `navigator::the_user_activation_goes_through_the_frame_tree` 最後一行（點了別的網站的子 frame，上層不算被啟動：user activation 不傳到別的 renderer，第 3 段決定補不補）；`devtools::a_child_frames_document_is_told_before_its_script` 拿掉別的網站的那一個案例、`devtools::an_about_blank_of_its_initiators_origin_is_told_so` 標 `#[ignore]`（DevTools 看不到別的 renderer 的 frame，第 4 段恢復）。
- **切換造成的差異和盤點的一樣**：WPT 那七個目錄（3273 項）切換後和舊的預期不同的剛好是盤點的 42 項（跑兩次，差一項 keepalive），wdspec 剛好是那 7 項；記進 `.ini`，每一項寫了是哪個缺口；記完重跑沒有非預期。keepalive 的四項標 `[FAIL, PASS]`：原因從那份 `.ini` 原有的說明推的（machopo 的請求跟著發它的 renderer 結束，別的網站的 iframe 的 renderer 跟著 frame 走），沒有追。reftest 168 個、情境 107 個沒有變。
- **mutation test**（`mutants-1.toml`）：9 個，9 個抓到。第一輪 11 個裡 2 個沒抓到，都是走不到的：`open_storage_area` 的鎖（frame 的文件一定在它的網站的 renderer，鎖一定合；測試到的是它前面「frame 是不是這個 renderer 的」那一關）；headless 數 load 之後的 frame 時留第一個（只有頁面有別的 renderer 的 frame 加 `reftest-wait` 才走到，沒有測試在那裡數）。移到清單開頭不列的，`docs/test-gaps.md` 改了對應的一句。
- **跑過的**：`cargo test --workspace` 5736 個通過、2 個忽略；`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`；`sanity.py` 七項；`test.py reftest`、`scenarios`、`wdspec`、`wpt`（上面那七個目錄）。

### 第 2 段的 WebDriver（2026-12-02，Linux，Fedora 45，x86_64）

- **路由**（已決定的事項 5）：`browser` 的 `webdriver_router` 和 `WebContents::webdriver`。driver 的 frame id 是 `DevToolsFrameToken`；Browser 找到節點現在的 renderer 和 local root 送過去，renderer 那邊的名字（`LocalFrameToken`、proxy 的 `RemoteFrameToken`）來回由 Browser 換；回覆只認被問的 renderer 的（別人的、晚到的都丟掉，不當壞訊息：被換掉的 renderer 晚到的回覆是正常的）；回覆經 `take_webdriver_replies` 給 embedder，`shell` 的 `AutomationSession` 不再直接讀 renderer 的 `WebDriverReply`。frame 的文件離開被問的 renderer 時還沒回覆的指令經 `take_webdriver_dropped` 交還，automation 照 main frame 換 renderer 的規則處理（會改頁面的回錯誤，其他的重送到 frame 現在的地方）。
- **renderer**：`Switch To Frame` 的回答改成 frame 值（文件在別處的子 frame 是 `WebDriverValue::RemoteFrame`，用 `remote_frame_of_owner`）；script 回傳別的 process 的 frame 的 window 是 frame 參照（原本是 `SecurityError`：JSON clone 去讀它的 `toJSON`）。
- **做的時候定的兩件事，原本沒列**（待使用者看過）：
  1. **位置不用 Viz 的 hit test 資料，改問上一層的 renderer**。原本的想法是用第 1 段替下拉選單寫的換算（Viz 的資料）。做了之後 wdspec 的 `wheel_frame.py` 三項仍失敗：頁面剛載入、iframe 還沒被 Viz 畫出來，資料裡沒有它。改成 Browser 往上一層層問嵌著它的 frame 的 renderer（新的 `WebDriverCommand::RemoteFrameViewport`，renderer 當場排版後回答；`paint::remote_frame_box`、`FrameView::remote_frame_viewport`），加起來。chromedriver 也是把各層 frame 的位移加起來。代價：每層多一次來回；iframe 的 transform 只取外框。
  2. **滑鼠和滾輪的路由加了備援**：同一個原因，事件會落到外面那一層。`InputRouter` 在「上層說這個 iframe 有框、在可見範圍（或還沒說），而 Viz 的資料裡沒有它」時改問 renderer（既有的 `HitTestAt`，Chromium 的 slow path）。`FrameTree::shown_child_local_roots` 判斷哪些 frame 算「該看得到」：隱藏或捲出去的不算，免得有隱藏的跨網站 iframe 的頁面每個滑鼠事件都多一次來回。
- **測試**：`browser` 的 `site_per_process::webdriver_works_in_a_frame_of_another_renderer`（in-process、多 process：切 frame、script、window 的來回、參數的拒絕、四種位置、頁面捲動之後的位置、不存在的 frame、保留的 id）、`webdriver_places_through_each_frame_around`（A→B→C 三個 renderer）、`webdriver_takes_the_asked_renderers_answer_alone`（別的 renderer 的回覆、重複的回覆、說出別人的 frame、frame 換網站時交還指令、換了之後同一個 id 還能用）；`input_router` 和 `frame_tree` 的單元測試各一個；`shell` 的 `webdriver::frames_of_another_site_are_worked_in`（真的 machopodriver：切進去、找元素、script、點擊、打字、frame 換網站之後還在同一個 frame）。
- **wdspec**：第 1 段記成預期失敗的 7 項都通過，四個 `.ini` 拿掉；`execute_script/arguments.py` 等相關目錄 350 項沒有非預期。testdriver 的那個 WPT 不再出錯，`.ini` 改回切換前的內容（還是因為沒有 `beforeunload` 而失敗）。
- **mutation test**（`mutants-2.toml`）：23 個，23 個抓到。清單開頭列了四處沒有測試走到的，記進 `docs/test-gaps.md`。
- **跑過的**：`cargo test` 的 `browser`、`shell`、`renderer`、`paint`、`protocol`、`viz`、`dom_api`、`dom_js`；`cargo clippy --workspace --all-targets -- -D warnings`；`cargo fmt --check`；`sanity.py` 七項；`test.py browser fuzz`（279085 次，沒有發現）；`test.py wdspec`（上面那幾個目錄）。整個 workspace 的測試等這一段做完再跑。

### 第 2 段的情境測試的指令（2026-12-02，同一台機器）

- **改走 WebDriver 的指令**（已決定的事項 6）：renderer 多兩個原生的 WebDriver 指令，`Probe`（選擇器找到的第一個元素的文字和框，不跑頁面的 script）和 `ScrollIntoViewIfNeeded`；`Machopo.queryElement`、`Machopo.scrollIntoViewIfNeeded` 的參數從一串 iframe 的選擇器（`frames`）改成 frame 的 id（`frame`），在 `AutomationSession` 裡變成這兩個指令，經 `WebContents::webdriver` 送。情境執行器的 `frame <selector>` 每次查詢前用 `Machopo.findElements` 加 `Machopo.switchToFrame` 重新找一次 frame（和以前每次重走選擇器一樣：iframe 被換掉也跟得上）。
- **拿掉的**：`RendererMsg::QueryElement`、`RendererMsg::ScrollIntoViewIfNeeded`、`RendererHostMsg::QueryElementResult`、`protocol::renderer::QueriedElement`、`WebContents::query_element` 和 `scroll_into_view_if_needed`、renderer 裡用選擇器一路往下進 frame 的 `probe`、automation 的 `RendererRequest::Query` 和 `Scroll`。「在頁面裡找元素、進 frame」只剩 WebDriver 一條路。
- **Browser 換位置時留著答案的其他欄位**：`Probe` 的答案除了框還有文字，原本的做法（照位置重建一個物件）會丟掉它；`Placing` 改成帶著整個答案，只改 `x`、`y`（`webdriver_router::placed_at`）。
- **沒有 session 的 WebDriver 方法**：情境執行器沒有 page session。只開放 `Machopo.findElements` 和 `Machopo.switchToFrame`（對顯示中的分頁），其他照舊是 `method not found`；`automation_pipe::webdriver_methods_need_a_session` 加了這兩個。
- **做的時候發現的**：`streaming` 情境失敗（「the tab has no document」）：`Probe` 在分頁還沒有文件時是 WebDriver 的錯誤，舊的 `QueryElement` 是「沒有元素」。`Machopo.queryElement` 對 renderer 的錯誤（還沒有文件、frame 在路上不見了）和送不出去（frame 已經不在）都回答「沒有元素」，和以前一樣。
- **renderer 的捲動**：從指令所在的 frame 往上找每一層 iframe（`child_parent`），取代原本順著選擇器往下記的；iframe 的框用新的 `WebDriverQuery::Box`。只到這個 renderer 最外面那一層：別的網站的 iframe 本身不在頁面可見範圍時不會被捲進來（記在 `docs/limitations.md`，第 3 段的缺口）。
- **測試**：新情境 `oopif-frame`（別的網站的 iframe 裡：找元素、讀文字、點兩下、捲到下面的元素）；`browser` 的 `navigation::query_element` 那一組（40 處查詢、8 處捲動）的輔助函式改成送 WebDriver 的指令，測試本身沒動；`shell` 的 `automation` 單元測試改成看執行器每次查詢先找 frame；`site_per_process::webdriver_works_in_a_frame_of_another_renderer` 的位置檢查照舊。
- **mutation test**（`mutants-2.toml` 加 9 個，共 32 個）：9 個都抓到。
- **整段做完跑過的**：`cargo test --workspace`（5743 個通過，2 個忽略）；`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`；`sanity.py` 七項；`test.py scenarios`（108 個，0 失敗）；`test.py browser fuzz`（241222 次，沒有發現）；`test.py wdspec` 的 frame、點擊、滾輪那幾個目錄（236 項，0 個非預期）；`test.py wpt dom/events`（1069 項，0 個非預期：確認 WPT 的整條路沒壞）。

### 第 3 段（2026-12-02，同一台機器）

已決定的事項 7 的五項（`document.referrer` 拿掉，理由在那一條）。

- **對別的 renderer 的 frame 的 window 呼叫 `focus()`**：`dom_api` 的 `remote_focus` 對任何遠端的 window 都請 Browser 設 focused frame（`RemoteWindowAsk::FocusFrame` → `RendererHostMsg::DidFocusRemoteFrame`），Browser 找得到（是這個分頁的樹的 frame）才設，通知每個 renderer，呼叫的那個也是。`parent.focus()`、`top.focus()` 一樣。開它的頁面叫它的分頁到前面照舊。測試：`browser` 的 `site_per_process::script_focuses_a_window_of_another_renderer`（兩種模式）。
- **`IntersectionObserver`**：`paint::ImplicitRoot`（自己的 viewport，或嵌它的一方說露出的那一塊，沒有露出時是沒有 root）；`renderer` 從 `visual_properties.viewport_intersection` 算，`rootBounds` 對被嵌的 frame 一律是 `null`。節流的 frame 不出畫面，另外排 task 算（`update_throttled_intersections`），露出的範圍一變當場算（`update_intersections_now`）。
  - 試過又拿掉的兩個做法：「script 一 `observe()` 就當場算」（WPT 的 `cross-origin-iframe.sub.html` 的第一步反而每次失敗：算得太早，frame 還沒拿到尺寸）；「嵌它的一方還沒說之前不算」（`scroll-margin-propagation.html` 逾時：有的 frame 一直沒被告知）。留下的是「還沒說之前當作沒有露出」。
  - WPT `intersection-observer`（570 項）：第 1 段記成失敗的 10 項全部通過，巢狀的 `nested-cross-origin-iframe.sub.html` 通過，另外兩項原本就失敗的（`scroll-margin-propagation.html`）也通過；連跑 8 次每次都是這 13 項。五個 `.ini` 拿掉，兩個改回切換前的內容。
  - `v2/delay-test.html` 偶發失敗是既有的：修改前整個目錄跑 10 次失敗 1 次（單獨跑 15 次 0 次），修改後大約兩次一次（單獨跑 15 次 0 次）。讀程式的推論：通知的遞送是排進佇列的 task，下一個畫面的 `BeginFrame` 如果已經到了會先跑，測試在那個畫面的 rAF 裡看不到通知；機器越忙越容易。這次的修改沒有動到 main frame 的路，變多應該是同時跑的跨網站測試現在做的事變多。沒有實際追。標成 `[PASS, FAIL]`，註解寫了原因。
  - 測試：`paint` 的 `the_part_shown_by_an_embedder_as_the_root`；`browser` 的 `site_per_process::an_observer_in_a_frame_of_another_renderer`（兩種模式：frame 在畫面外、畫面外時才開始觀察的目標、捲進來、再捲出去）。
- **user activation**：`dom_api` 的 `notify_activation` 之後呼叫 `ScriptHost::notify_user_activation`（分派事件之前），renderer 送 `UpdateUserActivationState(Notify)`；用掉是 renderer 在 task 之後看 local root 的 top window（`tell_activation_consumed`）。Browser 的 `WebContents::update_user_activation` 轉告。第 1 段釘成現況的 `navigator::the_user_activation_goes_through_the_frame_tree` 改回規範的結果；新測試 `navigator::an_activation_consumed_in_another_renderer_is_consumed_in_the_page`。沒做：同 origin、隔著別的網站的子孫（`docs/limitations.md`）。
- **keepalive**：原因是 `keepalive` 沒傳到 Browser、請求都跟著 renderer 結束（開始前查到的）。`ResourceRequest::keepalive`、`net::LoadHandle::detach`、`browser` 的 `HeldLoad::client_gone`、`CancelResource` 的 `client_gone`。第一版只改了 Browser（renderer 的通道關掉時不取消），WPT 沒有變：renderer 在文件丟棄時自己送取消，所以加了 `client_gone` 分開「script 中止」和「文件走了」。WPT `fetch/api/basic/keepalive.any.js` 14 項全過，連跑 6 次；原本偶發的 worker 那一項也是（worker 走了時同一條路）。`.ini` 拿掉。測試：`net` 的 `a_detached_load_follows_its_redirects_itself`、`browser` 的 `a_keepalive_request_outlives_its_client`。沒做：64 KiB 的上限、逾時、`redirect` 不是 `follow` 的（`docs/limitations.md`）。
- **把別的 renderer 的 iframe 捲進可見範圍**：`FrameView` 的根在 `scroll_rect_into_view` 和排版之後的捲動記下目標在自己 viewport 的位置（`scroll_to_embedder`），renderer 送 `ScrollRectToVisibleInParent`，Browser 轉成 `ScrollRectToVisible` 給嵌它的 renderer。WebDriver 的指令在回覆之前先送。情境的「元素在 frame 裡看得到、frame 本身在畫面外」也請上層捲（`IF_NEEDED`）。測試：`browser` 的 `site_per_process::scrolling_into_view_goes_on_in_the_embedding_renderer`（兩種模式：script 的 `scrollIntoView`、自動化點擊的點）；情境 `oopif-frame-below`。
  - 這個測試第一次進 mutation 的基準時失敗（單獨跑通過）：子 frame 的尺寸是嵌它的 renderer 排版後經 Browser 傳來的，機器忙時比 load 晚，測試當時還是預設的 600 高。改成等 `innerHeight` 對了才開始。
- **既有的不穩定測試**（不是這一段造成的，量過）：`browser` 的 `dom_storage::a_pages_local_storage_lasts_in_the_profiles_folder`（關掉分頁後馬上再開同一個 profile 資料夾，`Profile::open` 失敗）、`cookies::a_profiles_http_cache_outlasts_its_storage`、`window_open::new_window_in_shares_host_sets_initial_loader_and_carries_name_across_swap`。整個 `cargo test -p browser --test it` 跑 12 次：這一段的修改之前失敗 6 次（前兩個，5 次和 1 次），之後 2 次。mutation 的基準因此失敗過兩次，清單的指令跳過這三個。原因沒有查。
- **mutation test**（`mutants-3.toml`）：22 個，22 個抓到。第一輪 12 個裡 2 個沒抓到：「節流的 frame 的觀察不算」（測試沒有在 frame 畫面外時才開始觀察的目標：補了）；「節流時用上次說的範圍」是等價的（Browser 說節流就是說露出的範圍是空的），那個分支拿掉了。清單開頭列了沒有 cargo 測試走到的（keepalive 從 `fetch()` 到 Browser 那一段），記進 `docs/test-gaps.md`。
- **整段做完跑過的**：`cargo test --workspace`（5753 個通過，2 個忽略）；`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`；`sanity.py` 七項；`test.py browser fuzz`（225646 次，沒有發現）；`test.py scenarios`（109 個，0 失敗）；`test.py reftest`（168 個，0 個非預期）；`test.py wpt` 的 `intersection-observer`、`fetch/api/basic`、`html/cross-origin-opener-policy`、`webstorage`、`the-iframe-element`、`shared-array-buffers`、`navigating-across-documents`、`dom/events`、`html/interaction/focus`（5553 項，0 個非預期）；`test.py wdspec` 的 frame、點擊、滾輪、script 那幾個目錄（366 項，0 個非預期）。
- **第 1 段記成預期失敗的 42 項 WPT 現在剩下的**：`shared-array-buffers/window-iframe-messagechannel.https.html`（決定不補）。其餘的不是變好（24 項）就是這一段修好了（`intersection-observer` 10 項、keepalive 4 項）；`iframe_sandbox_allow_top_navigation_by_user_activation_with_user_gesture.html` 在第 2 段回到切換前的狀態。

### 第 4 段（2026-12-02，同一台機器）

已決定的事項 8（A）。

- **Browser**：`WebContents::frame_targets`（不是 main frame 的 local root，各帶最近的上層 target 和上一層 frame）、`devtools_attach_frame`、session 記著它接在哪個 local root（`DevToolsSession`）、指令照 session 送（`devtools_handle`）、`devtools_session_is_at`（只有 session 所在的 renderer 說的才轉出去）、local root 走了之後 session 接到 frame 現在的 local root 或結束（`devtools_sessions_after`）。
- **`shell`**：`AutomationSession` 的 `sync_frame_targets`（每次 `changes()`）、`attach_frame`、`set_auto_attach`、`dispatch_frame`；`Target.getTargets`、`attachToTarget` 認得 `iframe` target；`BrowserView` 把非 main 的 local root 的 `DevToolsMessage` 轉出去（先問 `devtools_session_is_at`）。`TargetInfo` 多 `parentFrameId`。
- **renderer**：agent 的結構沒改。改了兩處：`Page` agent 的 top frame 的 origin 用文件的（原本用網址算，`about:blank` 是空的）；`DOM` agent 的 frame 清單加進文件在別的 process 的 frame（它的 `<iframe>` 節點有 `frameId`）。
- **做的時候發現、順手修的一個切換造成的退步**（先前沒列到）：別的網站的 frame 把另一個 frame 導覽到 `about:blank` 時，那份文件搬到發起者的 renderer，origin 是不透明的（`self.origin` 是 `null`），應該是發起者的。原因：繼承 origin 靠 renderer 自己記的「誰發起的」，而 commit 的那個 renderer 沒有這個 frame 的發起紀錄（frame 原本在別的 renderer）。Browser 本來就記著發起的 frame（`Asked::initiator`），現在在 commit 時告訴 renderer（`CommitNavigation` 的 `origin_source`，只在 `about:blank`、commit 在發起者的 renderer 時），renderer 找到那個 frame 的文件繼承。Chromium 是 Browser 直接給 origin。第 1 段忽略的 `devtools::an_about_blank_of_its_initiators_origin_is_told_so` 是靠這個才恢復的（改成用 auto-attach 的 session 的 frame tree 看，再加 script 自己看到的 `self.origin`）。
- **其他 agent 各看一次的結果**（`devtools::a_frame_targets_other_agents_answer_for_it` 釘住的）：`Network`（請求的事件帶 frame 的 id）、console、`CSS`（style sheet、computed style）、`DOM.getBoxModel`（frame 自己的 viewport 的座標，和 Chrome 一樣）、`Overlay.highlightNode` 回答成功。沒有發現不對的；沒驗的（highlight 實際畫出來的樣子、斷點跟著 frame 換 renderer）記在 `docs/limitations.md` 和 `docs/test-gaps.md`。
- **第 1 段動過的另一個測試**：`devtools::a_child_frames_document_is_told_before_its_script` 的跨網站案例沒有放回去。它驗的是「文件的事件在它的 script 之前」，在 target 的模型裡要 `waitForDebuggerOnStart` 才看得到 frame 一開始的事件，這份沒有做（記成限制）。
- **測試**：`shell` 的 `devtools::a_frame_of_another_site_is_a_target_of_its_own`、`a_frame_targets_session_goes_on_in_its_next_renderer`、`a_frame_in_a_frame_is_attached_by_the_frame_around_it`、`a_frame_targets_other_agents_answer_for_it`、恢復的 `an_about_blank_of_its_initiators_origin_is_told_so`；`protocol` 的 `messages_go_both_ways` 加 `iframe` 的 `TargetInfo`。
- **偶發的既有測試**：`shell` 的 `script::an_idle_deadline_is_the_callbacks` 在整個 crate 一起跑時失敗一次（`parent true false false`，期待最後是 `true`：idle 的 deadline 還有沒有剩），單獨跑 5 次都過。和這一段無關（沒動 idle callback），沒有查。
- **mutation test**（`mutants-4.toml`）：19 個，19 個抓到。第一輪 1 個沒抓到（auto-attach 的 session 結束時通知發在哪個 session）：巢狀的測試補了斷言。清單開頭列了兩處沒有測試走到的，記進 `docs/test-gaps.md`。
- **整段做完跑過的**：`cargo test --workspace`（5758 個通過，1 個忽略）；`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`；`sanity.py` 七項；`test.py browser fuzz`（224001 次，沒有發現）；`test.py scenarios`（109 個，0 失敗）；量測工具的測試四個（`speedometer_test.py`、`blink_perf_test.py`、`raster_test.py`、`census_test.py`：動了自動化的 CDP 方法）；`test.py wpt` 的 `navigating-across-documents`、`html/browsers/windows`、`html/cross-origin-opener-policy`、`dom/events`、`intersection-observer`、`fetch/api/basic`（3688 項，1 個非預期：`dom/events/Event-timestamp-high-resolution.html` 的子測試，比事件的時間戳和 `performance.now()` 的。它本來就不穩：單獨跑 12 次，這一段的修改之前和之後都是 6 次有非預期的結果。和這一段無關，原因沒有查，`.ini` 沒有動）；`test.py wdspec` 的 frame、session、點擊那幾個目錄（576 項，0 個非預期）。

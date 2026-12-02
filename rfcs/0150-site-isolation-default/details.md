# RFC 0150 的細節

`README.md` 是設計；這裡是盤點到的現況、數字的出處、Chromium 的對應和沒選的做法。行號是 2026-12-02 的 `main`（`d411aa59`）的。

## 現況

2026-12-02，Linux（Fedora 45，x86_64），debug build。程式的部分是讀出來的（一個唯讀的 agent 掃過，下面每一段的關鍵幾處我對過原始碼）；測試的部分是跑出來的。

### 四套測試，兩種模式相減

每一套都用同樣的跑法（同一個清單、一口氣跑完、同一台機器）在預設模式和 `--site-per-process` 下各跑一次，比的是「和記下的預期不同的項目」這個集合。

| | 總共 | 預設模式和預期不同 | `--site-per-process` 和預期不同 | 只在旗標下 | 只在預設下 |
| --- | --- | --- | --- | --- | --- |
| WPT（`test.py wpt`） | 309,477 項、15,689 個測試 | 225 | 265 | 42 | 2 |
| wdspec | 3,073 項、163 個測試 | 1 | 8 | 7 | 0 |
| reftest | 168 | 0 | 0 | 0 | 0 |

情境測試沒有比：`test.py scenarios` 沒有這個開關，情境裡只有 `oopif-focus-and-tab.txt` 自己打開它。

**WPT 只在旗標下的 42 項**：

- 變好 24 項：`html/cross-origin-opener-policy/` 的 `iframe-popup-*`（21 項：跨網站的 iframe 開的視窗有 `opener`）、`navigate-cross-origin-iframe-to-same-url-with-fragment.html`（1 項）、`webstorage/` 的 `localstorage-basic-partitioned`、`sessionStorage-basic-partitioned`（各 1 項，連同測試本身的狀態）。
- 變差 18 項、9 個測試：
  - `intersection-observer/`：`cross-origin-iframe.sub.html`（4 項：`rootBounds` 和交集）、`nested-cross-origin-iframe.sub.html`（1）、`transformed-iframe-001` 到 `004-cross-origin.html`（5：該看不見的判成看得見）；
  - `fetch/api/basic/keepalive.any.html`（4 項：`unload`、`pagehide` 時的 GET 和 POST；重跑時是 3 或 4 項，12-01 的 CI 在預設模式也有 1 項失敗）；
  - `html/infrastructure/safe-passing-of-structured-data/shared-array-buffers/window-iframe-messagechannel.https.html`（1 項：`MessageChannel` 經過別的網站之後傳 `SharedArrayBuffer`）；
  - `html/semantics/embedded-content/the-iframe-element/iframe_sandbox_allow_top_navigation_by_user_activation_with_user_gesture.html`（ERROR：testdriver 的 `Window with id … not found`）。

只在預設下的 2 項（`dom/events/Event-timestamp-high-resolution.html`、`intersection-observer/v2/delay-test.html`）是量時間的測試，當成偶發。

**wdspec 只在旗標下的 7 項**，全部是跨源 iframe 的：`switch_to_frame/cross_origin.py` 的 `test_cross_origin_iframe`、`test_nested_cross_origin_iframe`；`get_current_url/iframe.py` 和 `get_title/iframe.py` 的 `test_origin[cross_origin]`；`perform_actions/wheel_frame.py` 的三個 `[cross-origin]`。兩種模式都有的 1 項是 `take_element_screenshot/scroll_into_view.py`，和這份無關。

### 盤點時 `main` 的狀態

和這份無關，記下來是因為它決定了驗收的方式（README 的「已決定的事項」第 1 條）：

- 每天的 Nightly：2026-11-30（`6edff107`）通過，2026-12-01（`f6f5898d`，RFC 0147 merge 之前）失敗：WPT 154 項和預期不同（34 個測試，幾乎都在 `cookies/prefix/`、`cookies/samesite/`；104 項是預期失敗的通過了），情境 `demo-turned` 1 個，wdspec 在準備階段下載失敗。
- 本機 `d411aa59` 預設模式整套 WPT：225 項，其中 134 項和 12-01 的 Nightly 相同，另外 91 項（39 項通過、36 項失敗，多在 `cookies/samesite/`）是之後才有的，推測是 RFC 0147 讓跨網站的彈出視窗在預設模式保留 `opener` 之後，靠彈出視窗設 cookie 的測試跑得起來了（沒有驗證）。
- `cookies/` 的結果跟著跑法變：整個目錄單獨跑，兩種模式都是 1379 項裡 207 項不同；那 29 個測試單獨跑又是另一組數字。所以比較只能用同樣的跑法。
- 每次 push 的 CI（`cargo test --workspace`）最近六次裡三次各有一個不同的測試失敗一次：`oopif_click_navigates_sibling_while_swap_in_flight_multi_process`、`cross_origin_isolation::isolated_documents_and_workers_have_the_capability`、`message_channel_with_a_popup_in_default_mode`。

### 旗標分流的地方

路線圖要的「舊路徑清理清單」。分三類。

**行為真的不同的**：

| 地方 | 關 | 開 |
| --- | --- | --- |
| `browser/src/web_contents.rs:4632-4672`，子 frame commit 時選 process | 一律在 frame 現在的 host（父頁面的 renderer） | `prepare_subframe_commit`（:4148 起）：留在原地、在父頁面的 process 把 remote 換回 local，或建一個照網站鎖住的 `SiteInstance` 加 `CreateLocalRoot` |
| `browser/src/render_process_host.rs:1274-1281`，`register_loader` 的鎖 | `site_info::allows(lock, top_frame_site)` | `site_info::allows_origin(lock, origin)` |
| `web_contents.rs:6539-6551`，`open_storage_area` 的鎖 | `allows(lock, key.top_level_site())` | `allows_origin(lock, key.origin())` |
| `web_contents.rs:2468-2477`，彈出視窗的初始文件放不放得進開它的 process | `allows(…, initial_top_site)`；不行就當成 `noopener`（跨網站的 iframe 開的視窗因此沒有 `opener`） | `allows_origin(…, initial_origin)` |
| `web_contents.rs:1207-1210`，彈出視窗第一個 loader 的鎖 | 同 `register_loader` | 同 |
| `web_contents.rs:4703-4711`，錯誤訊息裡的標籤 | `top_frame_site` | frame 的 origin |
| `shell/src/headless.rs:462-465`，輸入之後 | 當成畫面已經同步 | 多等一次所有 local root 的畫面 |
| `shell/src/headless.rs:722-728`，`reftest-wait` 結束 | 直接當成載入完 | 再要一次 `request_visual_state` |

只為「關」存在的：上面每一列「關」的那一支、`site_info::allows`（:185-203）和它的測試。約 60 到 70 行加 30 行測試。

**只是把旗標傳下去的**：`shell/src/main.rs`（解析 :378、說明 :106-110、三個傳遞的地方）、`window.rs`、`browser_window.rs`（:241 對每個分頁 `set_site_per_process`）、`devtools_pipe_handler.rs`、`windowless.rs:142`、`scenario.rs`（`window site-per-process=on|off`）、`WebContents` 的欄位和 setter（:289-292、:1304-1313；**`WebContents::new` 寫死 `false`（:1063）**，彈出視窗繼承開它的（:1240））、`headless.rs` 的 `render_site_per_process*`（:150-198）。`scripts/test.py`（`wpt --site-per-process`）、wptrunner 的 product（`MACHOPO_SITE_PER_PROCESS`）、`shell/tests/scenarios.rs:276-285`。連同上一類合計約 250 到 300 行。

**切換之後還要的**：`--single-process`（那時別的網站的 frame 是同一個 process 裡另一組 renderer thread）；`site_info::of_subframe` 回 `None` 的情況（`about:srcdoc`、`data:`、opaque 的 `blob:` 留在父頁面的 process）；同一個 process 裡 iframe 的輸入路徑（`pass_to_subframe`，同網站的 iframe 用）；同一個 process 裡跨源的存取檢查（同網站不同 origin、sandbox 的 iframe）；`register_loader` 裡隔離狀態的檢查；`top_frame_site` 本身（網路那邊的 cookie 和分區還要）。

**要改寫的測試**：`browser/tests/it/site_per_process.rs` 的 `site_per_process_flag_switches_storage_area_lock_to_frame_origin`、`run_a_to_b_isolation` 關的那一半；`render_process_host.rs` 的 `for site_per_process in [false, true]`；`shell` 的 `*_in_default_mode`（11 個，變成唯一的模式）；`main.rs`、`windowless.rs`、`scenario.rs` 裡測旗標的。

**過期的註解**（旗標開的時候已經不對）：`protocol/src/automation.rs:128-129`（「no out-of-process iframes」）、`shell/src/automation_session.rs:2164-2165`、`shell/README.md:116`、`browser/src/site_info.rs:1-5`。

### WebDriver

- machopodriver 記一個 frame 的堆疊（`driver/src/session.rs:110-113`，`Vec<String>`）。`switch_to_frame`（:678-702）送 `Machopo.switchToFrame { frame, index | element }`，把回來的編號推進去。
- Browser 不解讀 frame：`automation_session.rs` 的 `dispatch_webdriver`（:2624-2668）→ `WebContents::webdriver`（`web_contents.rs:6047-6058`）→ `main_handle()`。
- renderer：送到主 local root（`renderer/src/render_thread.rs:2306-2310`）；`webdriver_context`（`render_thread/webdriver_commands.rs:279-302`）把編號當成 `LocalFrameToken` 找。
- 切進文件在別的 process 的 iframe：`switch_to_frame`（:324-365）用編號找得到那個 `<iframe>`（:342 的註解：「One of a document in another process counts too: its iframe, which has no document here」），但接下來 `frame_owned_by(owner)`（:363）只找本地的子 `FrameView`，所以是 `no such frame`。wdspec 的 `switch_to_frame/cross_origin.py` 兩個測試在旗標下失敗，和這個讀法一致。
- 元素參照是 `前綴.文件編號.節點編號`，前綴是 renderer thread 的（`render_thread.rs:1373`）。`docs/test-gaps.md` 記著這個前提：「一個分頁只有一個 renderer，machopodriver 交來的 frame id 都是這個 renderer 發的」。
- `Element Click`：`Machopo.getElementClickPoint` 在主 renderer 算出點，再送 `Input.dispatchMouseEvent`。輸入的路由（`I1`）到得了別的 process 的 frame；缺的是在那個 frame 的 renderer 裡拿到元素、把它的位置換算到最上層。
- `Get Window Handles` 用 `Target.getTargets`（分頁）：跨 process 的彈出視窗本來就是分頁，兩種模式都列得出來。
- 情境測試的 `Machopo.queryElement`、`scrollIntoViewIfNeeded` 也是 `main_handle()`（`web_contents.rs:6035-6041`、:6098-6104），renderer 那一側只走本地的 frame（`webdriver_commands.rs:606-627`）。

**testdriver 怎麼找 window**（`../third_party/wpt/tools/wptrunner/wptrunner/executors/protocol.py:877-953` 的 `switch_to_window`）：每個 window 物件上有一個隨機的 `__wptrunner_id`；對每個 window handle `Switch To Window`，`Execute Script` 拿它的編號和頁面裡所有 `contentWindow` 不是 `null` 的 `frame`、`iframe`、`embed`、`object` 元素，逐一 `Switch To Frame`（用元素）、在裡面再做一次，深度優先；`NoSuchFrame` 和 `StaleElementReference` 當成這一支沒有、繼續找；都沒有就丟 `Window with id … not found`。找到之後的動作（`test_driver.click` 等）是那個 frame 裡的 `Find Element` 加 `Element Click`。所以它要的是：用元素切進遠端的 iframe、在裡面執行 script 並回傳元素參照、巢狀切換、切回父 frame、裡面的找元素和點擊。

### DevTools

- 一個分頁一個 target（`type: "page"`，`automation_session.rs:867-878`）；`Target.getTargets` 只列分頁；`Target.attachToTarget` 只有扁平的 session（:2130-2140）；`Target.setAutoAttach` 回 `{}`、什麼都不做（:2164-2166）。
- session 的 attach、detach、訊息都送 `main_handle()`（`web_contents.rs:6064-6090`）。
- renderer 這一側 session 掛在 local root 上（`renderer/src/render_thread/devtools.rs:50`，`sessions: RefCell<HashMap<String, LocalFrameToken>>`）：把一個 session 接到別的 process 的 local root，結構上不用改。
- 對文件在別的 process 的 frame：

  | 指令 | 現況 | 為什麼 |
  | --- | --- | --- |
  | `Page.getFrameTree`、`getResourceTree` | 沒有那個 frame | 主 renderer 的 `page_agent` 只走本地的 frame（`dom_js/src/frames.rs:620-622`；遠端的在另一個清單） |
  | `DOM.getDocument` | `<iframe>` 沒有 `frameId`、沒有 `contentDocument` | 只對本地的 frame 加（`render_thread/dom_agent.rs:1218-1224`） |
  | `Runtime.evaluate` | 到不了 | 那個 renderer 沒有 session，它的 execution context 沒被宣告 |
  | `Page.captureScreenshot` | 可以 | 所有 local root 的畫面加 Viz 的複製；`oopif_automation_pipe_capture_screenshot_multi_process` |
  | `Input.dispatchMouseEvent`、鍵盤 | 可以 | 經過 `InputRouter`；`oopif_automation_pipe_click_inside_oopif_multi_process` |

- `SystemInfo.getProcessInfo` 已經算進別的 process 的 frame 的 pid（:2032-2057）。

### 量測工具和 CI

- `scripts/bench/common.py:1106-1178`：每個 renderer process 一份 trace（`MACHOPO_TRACE` 加 `.<pid>`）；`renderer_trace` 挑 runner 的標記最多的那一份；**任何一個列出來的 renderer 沒寫 trace 就是錯誤**（`RendererTraceError`）。`memory_by_process` 把每個 renderer 的高峰加起來。census（`scripts/bench/census/census.py:63-89`）同樣要求每個 renderer 都有檔案。
- 量測的頁面都來自同一個 server（`common.py:897-902`），Speedometer 的 runner iframe 是同源的，所以量測本身不會產生別的 process 的 frame；要確認的是那幾個「每個 renderer 都要有」的檢查在新的預設下不會誤報。
- `shell` 的測試裡數 renderer process 的：`crates/shell/tests/it/automation_pipe.rs`（:808-812、:1246-1325、:3439）、`crates/shell/tests/it/renderer_process.rs`（:234、:322）。
- CI：`ci.yml`（每次 push 和每天，`cargo test --workspace`）、`nightly.yml`（每天：情境、reftest、WPT 分四塊、wdspec；唯一的開關是手動時的 `single_process`）、`gc.yml`（每週）。沒有任何 job 帶 `--site-per-process` 跑 WPT、wdspec 或 reftest；走到旗標的只有 `cargo test` 裡自己打開它的測試，和情境的 `oopif-focus-and-tab.txt`。

### 只在新模式才有的缺口

`docs/limitations.md` 和 `docs/test-gaps.md` 裡提到的，加上這次跑出來的。

| 缺口 | 現況 | Chromium |
| --- | --- | --- |
| `IntersectionObserver`，implicit root，target 在別的 process 的 iframe 裡 | 用 iframe 自己的 viewport 當 root：`rootBounds` 不對，被父頁面捲出去或裁掉時還是判成看得見（6 個 WPT 測試） | 父 frame 每次 layout 後把 `ViewportIntersectionState`（看得見的範圍、變換、有沒有被蓋住）經過 Browser 送給子 frame 的 widget |
| 卸載時的 keepalive `fetch` | `unload`、`pagehide` 裡的請求沒到（4 項）；原因沒查 | keepalive 的請求由 Browser 接手（`KeepAliveURLLoader`），活得比 frame 久 |
| iframe 裡 `<select>` 的下拉選單 | `shell/src/browser_view.rs:2149` 只處理主 renderer 的 `ShowPopupMenu`（`if is_main_renderer`），`WebContents` 那邊別的 renderer 來的直接略過（`web_contents.rs:7112`），`popup_menu_closed` 只送 `main_handle()`（:5814）：別的 renderer 的 frame 裡的 `<select>` 點了不會打開（讀程式的結果，沒有實際試；RFC 0148 留下的） | 每個 frame 的 widget 自己開 popup，位置經過 `RenderWidgetHostViewChildFrame` 換算 |
| 對別的 process 的子 frame 的 window 呼叫 `focus()` | 不換 focused frame（點擊、Tab、對 `<iframe>` 元素 `focus()` 會換） | `RemoteFrameHost::DidFocusFrame` |
| user activation | 只在 renderer 的 DOM 裡，不跨 process：在別的 process 的 iframe 裡點了之後，父頁面不算被啟動 | Browser 的 `FrameTreeNode` 記一份，啟動時通知所有祖先的 proxy（`UpdateUserActivationState`） |
| 遠端 parent 的子 window 的順序 | frame 建立的順序，不是文件裡的順序 | 樹的順序 |
| `SharedArrayBuffer` 經過跨 process 的 port | `messageerror` | 同一個 agent cluster 的兩端在同一個 process，傳得過去 |
| `document.referrer` 在別的 process 的 frame 裡是空的 | RFC 0147 的 `progress.md` 記的，沒查是不是只在旗標下 | |
| `load` 只等直接的子 frame | 兩種模式都是 | 文件自己走遍所有子孫 |

兩種模式都有、切換後會比較常遇到的（不是這份要補的）：`postMessage` 和 `MessagePort` 經過 Browser 比同 process 慢；用名字找 frame 時這個 process 的先找；Viz 的 `clip_rect` 在嵌入別的 process 的畫面時的誤差；renderer process 各自的 trace 和 stderr。

## 前幾份 RFC 留給這份的

- RFC 0146：WebDriver 跨 process 的 `SwitchToFrame`、自動化元素座標的換算；同 process 的 `pass_to_subframe` 路徑留到這份（切換之後同網站的 iframe 還要它，所以不拿掉）。
- RFC 0147：DevTools 和 WebDriver 的多 process、整套 WPT 的預期、切換預設；預設模式下跨網站的 iframe 開視窗沒有 `opener`（切換後消失）；六份過期的 mutation 清單（`docs/test-gaps.md`）；偶發的 `popup-redirect-cache.https.html?8-last` 收尾錯誤（旗標下，重跑 10 次沒重現）。
- RFC 0148：WebDriver 的 `Element Send Keys` 送到目標 frame、DevTools 的 target；別的 process 的 iframe 裡 `<select>` 的下拉選單（「另行處理或併入」）。
- RFC 0142：清理的地方（`WebContents::commit`、`register_loader`、`open_storage_area`）；它沒列到彈出視窗的鎖、headless 的兩處和彈出視窗第一個 loader。

## 沒選的做法

（草稿：下面是看法的理由，確認之後移進 README 的「已決定的事項」。）

**WebDriver 走 DevTools 的 session**。chromedriver 的做法：每個別的 process 的 frame 是一個 target，driver 對它開 session，切 frame 之後的指令送到那個 session。優點是和 DevTools 共用一套「frame 在哪個 renderer」的路由。不選的理由：machopodriver 的指令是 `Machopo.*`，由 Browser 處理、不是 renderer 的 agent；改走 session 等於 driver 要自己維護 frame 和 session 的對應、訂閱 target 的事件，而 Browser 本來就知道 frame 在哪。也讓 WebDriver 那一段卡在 DevTools 那一段後面。Firefox 的 Marionette 是由 parent process 照 `BrowsingContext` 送的，同這裡的看法。

**DevTools 由 Browser 把多個 renderer 拼成一個 session**。client 看到的和現在一樣（一個 target、一棵完整的 frame tree），Browser 在中間把每個指令照 frame 分給對的 renderer、把結果合起來。優點是 client 不用懂多 process。不選的理由：每個 domain 都要寫拼接的邏輯（`DOM` 的節點編號、`Runtime` 的 context 編號要重新編），不是 Chromium 的模型，照 CDP 寫的 client（Puppeteer、DevTools 的前端）反而對不上。

**留一個關掉的開關**。不留：README「已決定的事項」第 2 條。

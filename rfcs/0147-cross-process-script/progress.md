# RFC 0147 的進度：跨 process 的 script 和生命週期（遠端 window、`postMessage`、`MessagePort`、`load` 接力）

<!-- 排程（開始實作）時複製進 RFC 的資料夾。怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-01。完成：2026-12-02，Linux（Fedora 45，x86_64）；`ipc` 的通道另外在 macOS 和 Windows 上各做了平台層（那兩段的平台寫在它們的檢查裡）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a. fork 綁 remote context（`061f216`、`6914da8`，release `machopo-v152.2.0-34`）；`bindings` 的 `remote_context` 測試 | 完成 | 2026-12-01 |
| 1b. renderer：`dom::RemoteWindow`、`DomWindow`、遠端的 WindowProxy；`contentWindow`、`parent`、`top`、`frames[i]`、`length`、具名、`closed` | 完成 | 2026-12-01 |
| 1c. Browser 的 proxy 補成整棵樹的鏡像（`previous_sibling`、`replaces`）；整合測試 | 完成 | 2026-12-01 |
| 2. `load` 的接力：`RemoteFrameLoading`、`DispatchLoadEventForFrameOwner`、父頁面的 `load` 等遠端的子 frame、`<iframe onload>`；拿掉 headless 的過渡等待 | 完成 | 2026-12-01 |
| 3a. `postMessage`：`RouteMessageEvent`、`PostMessageEvent`、transfer 的 `ArrayBuffer`、`event.source` | 完成 | 2026-12-01 |
| 3b. 導覽：遠端的 `location`、具名的導覽、「能不能導覽」 | 完成 | 2026-12-01 |
| 4a. 跨網站彈出視窗的 `opener`：Browser 記 opener、跨分頁的借用、main frame 的 proxy、opener 的鏈 | 完成 | 2026-12-01 |
| 4b. `opener = null`、`close()`、`closed`、`focus()`、訊息來源的 proxy 按需補、用名字找別的 process 的最上層 window | 完成 | 2026-12-01 |
| 5a. 跨 renderer 的 `MessagePort`：port router（匯出、搬家、關閉、crash），內容由 Browser 複製 | 完成 | 2026-12-01 |
| 5b. 專用 region（`ipc` 的通道）：核心、router、bridge 和 Linux 的平台層 | 完成 | 2026-12-01 |
| 5b. macOS 的平台層 | 完成 | 2026-12-02 |
| 5b. Windows 的平台層 | 完成 | 2026-12-02 |
| （原本的 5c 併進 5b：window 的 `postMessage` 走複製一次，第 27 條） | | |
| 6. 收尾：WPT、文件、限制 | 完成 | 2026-12-02 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 遠端 window | V8 的 remote context：proxy 從有 context 到沒有、再回來都是同一個物件，沒有 context 時不管 security token 都走 handler；一開始就沒有 context 的；remote instance | `cargo test -p bindings --test it remote_context` |
| 遠端 window | `dom` 的遠端 window 的樹：iframe 的遠端 window 和內容文件互斥、跟著容器走；子 window 的順序、插入、搬移、拿掉 | `cargo test -p dom --test it frames` |
| 遠端 window | 遠端 parent 底下的 frame 的 `parent`、`top`；`frames[i]`、`length` 的順序和這個 frame 自己；具名的子 window 和改名；只給跨源的成員；frame 拿掉之後 `closed`；iframe 的文件換到別的 process、換回來、再換過去，`contentWindow` 都是同一個物件 | `cargo test -p dom_js --test it remote_window` |
| 遠端 window | 端到端（in-process 和多 process）：三個 frame（兩個同網站）互相經過 `parent` 看到對方，順序、名字、同 process 的讀得到、別的 process 的只給跨源的成員；頁面拿著的 `contentWindow` 在文件換 process 之後是同一個 | `cargo test -p shell --test it -- oopif_remote_windows` |
| 遠端 window | frame（iframe 和彈出視窗）換到別的 process 之後，舊文件的函式用名字還找得到自己文件的元素 | `cargo test -p shell --test it -- a_function_of_a_document_that_left` |
| proxy 的鏡像 | 一棵樹的每個 frame 在每個 renderer 不是它的就是有 proxy（四個 renderer、巢狀的 frame）：之後建的 frame、搬到兄弟的 process、local root 離開還有別的 frame 的 renderer、拿掉有子 frame 的 frame | `cargo test -p browser --test it every_renderer_of_a_tree_mirrors_all_of_it` |
| proxy 的鏡像 | local root 取代它的 proxy（位置、window 的身分、同源之後讀得到）；local root 被拿掉之後不在遠端 parent 的子 window 裡；遠端兄弟的順序（前一個兄弟） | `cargo test -p dom_js --test it remote_window` |
| proxy 的鏡像 | 一個 frame 從自己的 process 搬到兄弟的、再被拿掉，兄弟拿著的 window 一路是同一個；父頁面在子 frame 換成遠端的途中設 `iframe.src` 照樣導覽 | `cargo test -p shell --test it -- oopif_remote_window_comes_to_its_siblings_process oopif_click_navigates_sibling_while_swap_in_flight` |
| `load` 的接力 | 頁面等它在別的 process 的 frame：換成遠端的那一刻算載入中，iframe 的 `load` 先、Browser 說不載入了之後才是 window 的；iframe 被拿掉就不等 | `cargo test -p dom_js --test it remote_window` |
| `load` 的接力 | Browser 只認 frame 現在的 renderer 說的 `DidFinishLoad` | `cargo test -p browser --lib frame_tree` |
| `load` 的接力 | 端到端：慢的遠端 frame（裡面還有第三個 process 的 frame 和一個慢的 script）、載入失敗的 frame、自己 process 的 frame，每個 iframe 的 `load` 各一次、都在 window 的之前，中間那個 frame 也等它自己的；headless 不靠過渡等待 | `cargo test -p shell --test it -- oopif_load_is_relayed oopif_headless_waits_for_delayed_subframe_load` |
| `postMessage` | 送：script 之後的 task 才交給 host，帶著送的 frame、它的 origin、目標的 proxy、`targetOrigin`；參數的檢查和 local 的一樣；transfer 的 `ArrayBuffer` 的內容跟著走、送的一方 detach。收：`message` 事件的 `source` 是那個遠端 window、`origin` 是 Browser 給的，`targetOrigin` 不合的丟掉，來源不在了是沒有 source；共用記憶體是 `messageerror` | `cargo test -p dom_js --test it remote_message` |
| `postMessage` | Browser 核對來源的 origin：自己網站的、`null`、不存在的 proxy 都不結束 renderer；別的網站的、不是 origin 的寫法會 | `cargo test -p browser --test it a_message_routed` |
| `postMessage` | 端到端：三個 process 的 frame 互相送、用 `event.source` 回、經過 `parent[1]` 給兄弟、transfer 一個 buffer、`targetOrigin` 不合的沒到 | `cargo test -p shell --test it -- oopif_post_message` |
| `postMessage` | 訊息來源的 proxy 按需補：彈出視窗送訊息給開它的頁面裡別的網站的 iframe，`event.source` 回得去 | `cargo test -p shell --test it -- oopif_popup_posts_to_a_frame_of_its_opener` |
| 導覽 | 設遠端 window 的 `location`、`location.href`、`replace()`；遠端的 `Location` 每次是同一個物件、只給設 `href` 和 `replace`，其他是 `SecurityError`；`javascript:`、解析不了的網址、frame 已經不在；sandbox 的 frame 只導覽得了它底下的，有 `allow-top-navigation` 才導覽得了最上層；`window.open` 的 `_parent`、`_top`、名字，連結的 `target` | `cargo test -p dom_js --test it remote_navigation` |
| 導覽 | 導覽一個已經沒有的 proxy：丟掉，renderer 不結束 | `cargo test -p browser --test it a_navigation_of_a_proxy_that_is_gone_is_dropped` |
| 導覽 | 端到端：一個 frame 設兄弟的 `location`，兄弟的文件來到它的 process、它拿著的 window 是同一個；`open(url, '_top')` 把分頁導到別的網站 | `cargo test -p shell --test it -- oopif_remote_navigation` |
| 導覽 | 用名字找到別的 process 的最上層 window，不在了或關了的找不到 | `cargo test -p dom_js --test it remote_opener`、`cargo test -p shell --test it -- oopif_popup_at_another_site_is_found_by_its_name` |
| 彈出視窗和 opener | local root 的 `opener` 是 Browser 說的 proxy、proxy 自己的 opener、文件 commit 前後、opener 的 frame 不在了；main frame 的文件離開、回來時對它開的 window 是同一個物件；彈出視窗離開時對開它的頁面是同一個物件、關掉之後 `closed`；`opener = null` 只告訴 Browser 一次 | `cargo test -p dom_js --test it remote_opener` |
| 彈出視窗和 opener | 端到端（in-process 和多 process）：彈出視窗去別的網站後兩邊互傳訊息、被導覽回來還是同一個 window；開它的頁面自己離開；彈出視窗和開它的分頁各自關掉；彈出視窗裡別的網站的 frame 用 `top.opener`；再去第三個網站；Browser 把彈出視窗帶到別的網站（換 `BrowsingInstance`）；彈出視窗開的彈出視窗（`opener.opener`）；被導覽到 `about:blank`；`opener = null` | `cargo test -p shell --test it -- oopif_popup oopif_opener_that_leaves oopif_frame_in_a_popup` |
| 彈出視窗和 opener | 預設模式（不隔離網站的分頁，多 process）也保留：上面的彈出視窗情境各跑一次 | `cargo test -p shell --test it -- _in_default_mode` |
| `close()`／`focus()` | 遠端 window 的 `close()`：history 兩筆不是 script 開的不關、一筆的關、script 開的不管幾筆都關、子 browsing context 不關、關過的不再送、`closed` 當下是 `true`；`focus()` 只有開它的人送（別的 process 的和同一個 process 的），自己叫、它開的 window 叫、不是 opener 的叫、`opener = null` 之後都不送，`focus.length` 是 0 | `cargo test -p dom_js --test it remote_opener` |
| `close()`／`focus()` | 端到端：跨 process 關視窗（先被拒絕、再關掉）；彈出視窗跨網站後自己關（第二個進已經在跑的 process） | `cargo test -p shell --test it -- oopif_script_closes_a_window_of_another_process oopif_popup_at_another_site_closes_itself` |
| `close()`／`focus()` | 端到端：開它的頁面把彈出視窗帶到前面、反過來不行；同網站（同一個 process）的彈出視窗也是 | `cargo test -p shell --test it -- opener_brings_its` |
| `MessagePort`（router） | router 的狀態機：轉送、在路上時排著、權限、port 經過 port、搬家時到了的和之後來的順序、歸還（先歸還再送到、歸還的訊息裡帶的 port、等回覆才歸還）、關閉、路上關閉、renderer 結束、上限；兩端都有主才告知通道 | `cargo test -p browser --lib port_router` |
| `MessagePort`（router） | IO thread 的接線：兩個 renderer 共用一個 router，六種不該做的事各是壞訊息，renderer 結束之後它的 id 沒有人的；window 的訊息帶著送的 renderer 帶不了的 port 時 renderer 被結束 | `cargo test -p browser --lib the_io_thread_routes_port_messages_and_refuses_what_isnt_the_renderers`、`cargo test -p browser --test it a_message_routed_with_a_port_that_isnt_its_renderers_ends_the_renderer` |
| `MessagePort`（router） | renderer 的 bridge：匯出和順序、兩邊的關閉、訊息帶來的 port、再離開時的歸還、renderer 結束 | `cargo test -p renderer --lib port_bridge` |
| `MessagePort`（router） | 端到端：`MessageChannel` 的一端給別的 process 的 iframe；port 再轉給第三個 process；轉給 worker；port 經過 port 加 300 KB 的 `ArrayBuffer` transfer；給彈出視窗（in-process、多 process、預設模式） | `cargo test -p shell --test it -- oopif_message message_channel_with` |
| `MessagePort`（通道／`ipc`） | 通道的協定（TLA+ 的模型：七條性質，八個 mutation 各自違反對應的性質） | `python3 scripts/test.py ipc tla` |
| `MessagePort`（通道／`ipc`） | 通道的核心（一個 host、一個寫的、兩個讀的）：不經 host 複製、給別人時複製、沒開的通道、額度、關掉之後、訊息在路上時關掉、讀的或寫的結束、要等 `Mapped`、不是我們的寫的一方或讀的一方或 host、同一塊被提兩次；讀者還在讀時再提到的 region 用複製的 | `cargo test -p ipc --test it lanes`、`cargo test -p ipc --test it endpoint_fuzz` |
| `MessagePort`（通道／`ipc`） | 平台層：一塊記憶體一個 renderer 可寫、另一個和 Browser 唯讀，讀的一方怎麼拿都寫不了（Linux 的 memfd 和 seal、macOS 的 memory entry、Windows 的 section 的 handle）；長度；Windows 上 handle 不漏、不能執行 | `cargo test -p ipc --lib platform`（各平台跑自己的 `platform::linux::memory`、`platform::macos::memory`、`platform::windows::memory`） |
| `MessagePort`（通道／`ipc`） | 跨 process（三個 process）：寫的 child map 成可寫、寫滿；Browser 那一份讀到的一樣；讀的 child map 成唯讀讀到的一樣、map 成可寫失敗 | `cargo test -p ipc --test it process_channel` |
| `MessagePort`（通道／`ipc`） | `ipc` 的其他本機檢查：Verus、Miri、loom 和 shuttle、fuzz | `python3 scripts/test.py ipc verus`、`ipc miri`、`ipc models`、`ipc fuzz` |
| `MessagePort`（通道／`ipc`） | 端到端：大訊息來回 6 輪走了通道（Browser 只轉編號）；帶著大訊息的 port 轉給第三個 process | `cargo test -p shell --test it -- oopif_message_port_carries_large_messages oopif_message_port_moves_on_with_large_messages` |
| WPT | 預設模式：`webmessaging`、`html/browsers/windows`、`html/browsers/the-window-object`、`html/cross-origin-opener-policy`、`html/browsers/browsing-the-web`、`workers`、`html/semantics/embedded-content/the-iframe-element` 沒有非預期的結果（彈出視窗的 opener 讓 17 個測試的預期變好） | `python3 scripts/test.py wpt webmessaging html/browsers/windows html/browsers/the-window-object html/cross-origin-opener-policy html/browsers/browsing-the-web workers html/semantics/embedded-content/the-iframe-element` |
| WPT | `--site-per-process`：同樣的目錄和預設模式比，不同的都有解釋（只在本機跑，不另外記一套預期） | `python3 scripts/test.py wpt --site-per-process <同上的目錄>` |
| WPT | 清單多的兩個目錄 `html/browsers/the-windowproxy-exotic-object/`、`html/browsers/origin/cross-origin-objects/` 照預期，`--site-per-process` 下沒有多出來的失敗 | `python3 scripts/test.py wpt html/browsers/the-windowproxy-exotic-object html/browsers/origin/cross-origin-objects`（再加 `--site-per-process` 跑一次） |

## 做過的檢查

- **平台和 V8**：第 1 到 5a 段和 5b 的 Linux 那一段在 Linux（Fedora 45，x86_64）上做，2026-12-01（5b 的 Linux 到 12-02）；5b 的 macOS 那一段在 macOS 26.7.3、Apple M4（2026-12-02）；5b 的 Windows 那一段在 Windows 11 Home 10.0.26300、x86_64（2026-12-02）；第 6 段在 Linux（2026-12-02）。V8：1a、1b、1c 用本機從 fork 的 `6914da8` 編的（release 還沒出來），第 2 段起是 release `machopo-v152.2.0-34`（fork 的 `061f216`、`6914da8`）。
- **排程之前**：remote context 的身分互換用暫時的綁定實測過、router 的延遲量過（下面兩節）。
- **新的測試**：
  - `bindings`：`remote_context` 3 個。`dom`：`frames` 2 個。
  - `dom_js`：`remote_window` 14 個（1b 10 個、1c 2 個、第 2 段 2 個）；`remote_message` 6 個；`remote_navigation` 8 個；`remote_opener` 9 個（4a 3 個、4b 5 個、同一個 process 的 `focus()` 1 個）。
  - `browser`：`site_per_process` 的 `every_renderer_of_a_tree_mirrors_all_of_it`、轉送的訊息的來源 origin 2 個、導覽已經沒有的 proxy 1 個、訊息帶著送的 renderer 帶不了的 port 1 個；`frame_tree` 的單元測試加上「只認 frame 現在的 renderer 說的 `DidFinishLoad`」；`port_router` 的單元測試 16 個（5a 11 個、5b 5 個，5b 時既有的 11 個改成不看通道的告知）；IO 側的接線 1 個。
  - `renderer`：`port_bridge` 的單元測試 7 個（5a 5 個、5b 2 個）。
  - `ipc`：`lanes` 整合測試 12 個；`core::region` 的 `put_from` 1 個、`core::control` 的來回補了五則；Linux 的 memfd 2 個（封之前 map 的照舊可寫、之後讀的一方怎麼拿都寫不了）；`platform::macos::memory` 2 個；`platform::windows::memory` 4 個（通道的寫和讀加 K2 的實測；長度；2000 條建了又放，handle 沒有變多，留著時一條兩個；三種 region 都不能執行），`a_child_inherits_no_handle_to_a_region` 也看通道的兩個 handle；`process_channel` 的通道測試 1 個（三個 process，不分平台；三個平台都有通道之後，平台不建通道時它失敗，不再什麼都不做），測試裡的 `Alone` 多了 `next_with_handle`、`handle`；`endpoint` fuzzer 多一個我們的讀者和一條通道，種子 2 組。
  - `shell` 的 `site_per_process`（除了註明的，每個情境 in-process 和多 process 各一）：1c 4 個、第 2 段 2 個、3a 2 個、3b 2 個、4a 16 個（8 個情境）、4b 12 個（6 個情境；4a 的「開它的頁面自己離開」多斷言回覆到得了來源）、預設模式的 `*_in_default_mode` 11 個（第 4 段的彈出視窗情境在不隔離網站的分頁上各跑一次，多 process；分頁開不開隔離是每個測試 thread 自己的設定 `in_default_mode`）、同一個 process 的 `focus()` 3 個（in-process、多 process、預設模式）、5a 11 個、5b 4 個、第 6 段 2 個。`oopif_message_port_carries_large_messages_multi_process` 在三個平台都檢查大訊息走了通道：數 `ipc::endpoint::relayed()`，12 則大訊息裡至少 8 則是 Browser 只轉編號的（每個方向最多兩則不是：頁面在 port 送出去的同時送的第一則，那時還沒被告知通道；和發現通道裡沒有 region、去要一塊的那一則）。
  - 改了預期的既有測試：`browser` 的 `frame_tree::tests::two_slot_speculative_promotion_and_cancellation` 原本釘著子 frame 複製出去的名字是空的，改成容器的 `name`。既有的 `oopif_headless_waits_for_delayed_subframe_load` 在拿掉 headless 的過渡等待之後照樣通過。預設模式保留 opener 的改動（`replace_renderer` 的 `related` 不再要求 `--site-per-process`，一行）沒有讓既有的測試失敗（沒有測試釘著「預設模式下 opener 是 null」）。
- **mutation test**（spec 都在這個資料夾）：
  - `mutants-1b.toml`：28 個，28 個抓到；1c 時拿掉一個過期的（遠端兄弟的順序，改由 1c 的兩個「前一個兄弟」的 mutant 守），剩 27 個。
  - `mutants-1c.toml`：16 個，15 個抓到。沒抓到的一個是等價的，從 spec 拿掉了（剩 15 個）：鏡像走樹時兄弟倒著建（拿掉 `.rev()`）。倒著建時每個 proxy 的前一個兄弟還沒有 proxy，所以排第一個；後建的排到它前面，結果的順序一樣（中間有 local 的或已經有 proxy 的兄弟時也一樣）。正著建是為了「前一個兄弟一定已經在」這個不變式，不是為了結果。
  - `mutants-2.toml`：12 個，12 個抓到。`mutants-3a.toml`：14 個，14 個抓到。`mutants-3b.toml`：15 個，15 個抓到。
  - `mutants-4a.toml`：31 個，31 個抓到；另有 1 個等價的記在 spec 裡（`remote_opener` 的「已經 detach」的檢查：detach 時就清掉 opener 了）。第一輪 3 個沒抓到，補了測試：建在已經有引擎的 renderer 裡的 proxy 的 opener（原本的測試都進新的 process，走的是引擎還沒建時暫存的那條路）、替別的分頁做事時要把自己借給它（只有當場 commit 的導覽才分得出來，補了 `about:blank` 的測試）、opener 的鏈走超過一層。
  - `mutants-4b.toml`：33 個，33 個抓到。第一輪 6 個沒抓到：1 個是多餘的條件（`related_remote_windows` 排除自己的 page 的 main frame：名字在自己的樹裡會先找到它），拿掉了；5 個補了測試，都是原本的情境裡預設值剛好也會過（遠端 page 的狀態沒送到時是「不是 script 開的、history 0 筆」，照樣關得掉；彈出視窗進新的 process 走的是引擎還沒建時的那條路）：讓被關的那一邊先有兩筆以上的 history、在 proxy 建好之後才加 entry、第二個彈出視窗進已經在跑的 process。
  - `mutants-4b-focus.toml`：6 個，6 個抓到（第一輪 1 個沒抓到：「誰叫都帶到前面」只在目標有 opener 時才分得出來，補了第三個 window 的情況）；1 個等價的記在 spec 裡。
  - `mutants-5a.toml`：51 個，51 個抓到。第一輪 54 個裡 4 個沒抓到、1 個卡住、1 個編不過：2 個是多餘的條件（`ships` 同時看「沒有 renderer」和「有人帶」，後者已經包含前者；`post` 的「正在歸還」已經被「不歸它」包含），拿掉了；2 個補了 router 的測試（別的 renderer 替人完成歸還、關掉的一端排著的訊息帶的 port）；卡住的那個換了寫法；編不過的那個是「bridge 先看關了沒、再拿走訊息」的順序，測試分不出來，移到 `docs/test-gaps.md`。
  - `mutants-5b.toml`（平台無關）：51 個，51 個抓到。第一輪 1 個沒抓到：`Placing::relay` 檢查「目的地是不是這條通道」和「登記的來源是不是這一塊」，各拿掉一個都被另一個擋住；測試加了「兩個讀者那邊的編號相同」的情況，mutant 改成兩個一起拿掉。不列的五類寫在那個檔案的開頭。Windows 那一段在最後加 2 個（每個端點不數、`Link::relayed()` 回 process 的次數），都抓到，共 53 個。macOS 那一段沒有重跑這一份。
  - `mutants-5b-macos.toml`：5 個，5 個抓到。讀的 renderer 拿到可寫的 entry、Browser 那一份 map 成可寫、讀的 renderer 拿到的 entry 是當時的複本（`MAP_MEM_VM_COPY`）：`platform::macos::memory` 的單元測試；`lane_reader` 不給 handle：`process_channel` 的通道測試；平台不建通道：`shell` 的 `oopif_message_port_carries_large_messages_multi_process`。
  - `mutants-5b-windows.toml`：平台層 8 個，8 個抓到。讀的 handle 可寫、讀的一方拿到 kernel 的第一個 handle、寫的 handle 只能讀、Browser 那一份 map 成可寫、第一個 handle 沒放掉、不是整頁的長度也建：`platform::windows::memory` 的單元測試；`lane_reader` 不給 handle、平台不建通道：`process_channel` 的通道測試。另外單獨跑過：平台不建通道時 `shell` 的那一個測試自己也抓得到；讀的 handle 可寫、寫的 handle 只能讀時 `process_channel` 自己也抓得到。最後另有 2 個弄壞 Browser 的關機（每個分頁各等一個上限、上限的一半就 kill），都被改過的 `automation_pipe::hung_renderers_take_the_limit_once` 抓到，共 10 個。
  - `mutants-6.toml`：2 個，2 個抓到（換 process 的兩條路各自不呼叫 `window_properties::detached`）。
  - 測試守不住、記在 `docs/test-gaps.md` 的：Browser 那一次 `targetOrigin` 的比對（renderer 會再比一次）；送出去的訊息帶共用記憶體時的標記；sandbox 的 frame 判斷目標是不是最上層時，別的 process 的 parent 底下的 local root 不算（3b 順手改的既有行為，以前沒有 owner 就算，沒有獨立的測試）；bridge「先看關了沒、再拿走訊息」的順序。
- **找到的 bug**（都修了，除了註明的）：
  - 1a：把既有的 global proxy 交給 `NewRemoteContext` 時 V8 不重設它（交給 `Context::New` 時會），它還接著舊的 window，`bindings::wrap` 的檢查擋下來：在 fork 的 glue 清掉（「已決定的事項」第 12 條）。
  - 1c：子 frame 的節點的名字在 Browser 是空的，直到 renderer 回報改名：proxy 的名字是空的，`parent.名字` 找不到（改成建立時就是容器的 `name`）。
  - 1c：local root 被拿掉時，它的 window 還留在遠端 parent 的子 window 裡（`parent.length` 不變）。
  - 1c：父頁面在子 frame 換成遠端的途中（第一份文件剛在別的 process commit、頁面的 renderer 還沒收到 `SwapLocalToRemote`）設 `iframe.src`，導覽是從已經被換掉的 local frame 發的，Browser 把它丟掉（`LocalLookup::Retired`；Chromium 的 `RenderFrameHostImpl::BeginNavigation` 也只讓 active 的文件在它的 frame 發起導覽）。之後在 Browser 修掉（`main` 上的修正，2026-12-01 rebase 到它之後驗證）：Browser 找到換過去的那個 frame、照樣導覽，退役的文件自己發起的和 reload 還是丟掉。驗證見下面「不穩定的測試」。
  - 3b：renderer 發起遠端的導覽之後沒有結束「取消的時間窗」（`end_cancellation_window_after_task`），Browser 握著 commit 不放（端到端測試逾時才看到）。
  - 3b：renderer 要導覽它已經沒有的 proxy 時 Browser 當成壞訊息結束它：以前只有 iframe 自己的 `src` 走這條路，現在 script 導覽任何它拿著的 window，Browser 在請求送來的路上刪掉 proxy 就會誤殺；改成丟掉（Chromium 的訊息在 proxy 的介面上，proxy 沒了就丟掉）。
  - 4a：開它的頁面把彈出視窗導覽走時，`NavigationCancellationWindowEnded` 送到發起的分頁，導覽卻在彈出視窗的分頁上，Browser 一直握著 commit（端到端測試逾時才看到）。現在在送的分頁找不到時到同一個 `BrowsingInstance` 的其他分頁找。
  - 4b：手寫的成員呼叫（`close()`、`focus()`）沒有先 `prepare_incumbent_window()`，拿不到呼叫的 realm，整個不動（引擎測試抓到；第一個斷言還因此「對了」）。宣告表展開的成員是參數的型別在取參數時準備的，沒有參數的要自己來。
  - 5a：bridge 拿著送給 Browser 的通道，而送訊息給 renderer 的人拿著 scheduler、scheduler 拿著 bridge：renderer 結束之後通道關不掉，Browser 的 IO thread 一直等（測試結束不了）。main thread 結束時關掉 bridge；第一版只處理了正常結束，`browser` 的一個測 renderer panic 的測試還是卡住，改成 guard。
  - 5b：TLA+ 的模型第一版不成立：讀的 renderer 結束時叫寫的一方停用通道，它的回覆晚到，被當成下一個讀者那一輪轉手的確認。加了序號（第 26 條）。
  - 5b：收訊的 renderer 在叫醒 port 的 thread 之後才放掉訊息時，回覆偶爾比「讀完了」先到 Browser，對方的下一則發現那塊還被佔著而退回複製（連跑時一半的機率少一則走通道）。改成先放掉再叫醒。
  - 5b（沒有修，靠程式不做）：Linux 上 host 自己那份 mapping（封之前 map 成唯讀的）host 做得到 `mprotect` 成可寫，寫進 `crates/ipc/soundness.md` 的 K2。
  - 第 6 段：frame 換到別的 process 時，舊 realm 的函式用名字找不到自己文件的元素（WPT 的 `navigated-named-objects.window.js` 在 `--site-per-process` 下 cross-site 的 3 個子測試：`abc is not defined`）。同一個 process 裡導覽時有 `window_properties::detached` 把舊文件留給舊 realm 的具名查找，換 process 的兩條路（子 frame 的 `swap_local_to_remote`、main frame 的 `swap_local_root_to_remote`）沒有呼叫它，補上。修好之後那個目錄在 `--site-per-process` 下 116 項沒有非預期。
- **整理和留著沒清的**：4a 留下、4b 整理的：main frame 離開的 renderer 跟著結束時，其他分頁的樹裡給它的 proxy 記錄一起拿掉（之前送訊息時找不到那個 host 就跳過）。renderer 裡只剩 main frame 的 proxy 的 page，proxy 刪掉之後 page 的記錄還是沒清（很小）。
- **不穩定的測試**（查過）：
  - `shell` 的 frame 搬到兄弟的 process 的測試（1c）：多 process 時大約十幾次有一次搬不過去。原因是上面那個換成遠端途中設 `src` 的競爭，不是輸入的問題（一開始以為是滑鼠點擊沒送到、和 `--site-per-process` 的輸入分派有關，那個判斷是錯的：改成不靠點擊之後在負載下一樣重現，診斷顯示頁面收到了訊號、設了 `iframe.src`，但 `two-b` 從來沒有被請求；第 2 段的修改之後又失敗一次才查到）。兄弟那邊從一開始就有那個 frame 的 proxy（鏡像），所以它的「看到遠端的 window」不代表那個 frame 已經 commit。測試先改成等 `contentDocument` 是 null 才搬（之後 `oopif_` 的所有測試一起連跑 80 次都過）；Browser 修掉之後拿掉那個等待：這個測試（in-process 和多 process）連跑 600 次都過，同樣不等、把修正暫時關掉（退役的 token 一律丟掉），150 次失敗 3 次，都是多 process 的搬不過去。測試現在也守著這個修正。
  - `main` 上那個修正的回歸測試 `oopif_click_navigates_sibling_while_swap_in_flight_multi_process` 自己不穩定：在乾淨的 `origin/main`（`64beaf56`）上把 `oopif_` 的測試一起連跑 150 次失敗 9 次，在這個 branch 上大約 70 次 1 次，都是最後一個斷言（第二個 iframe 的網址還是舊的，或是沒有）。它等到 server 收到 `/two-b` 的頁面的回報就斷言 Browser 的 frame tree，那時 Browser 可能還沒處理 renderer 的 commit 回報。在這個 branch 上修了（斷言前等 frame tree 的網址變成 `/two-b`）；同樣的改法在乾淨的 `main` 上 150 次都過。
  - 4a 的新測試自己的競爭（修掉了）：頁面自己會接著做下一步，測試在兩步中間斷言兩個分頁的 process 不同，60 次失敗 18 次；改成在 Browser 的事件之間記下看到的狀態。回報的請求不保證照順序到 server：等所有要斷言的回報都到。
  - 4b 的新測試自己的競爭（修掉了）：頁面在 `say(...)` 之後馬上被關掉或被導覽走時，回報的請求有時送不出去（80 次裡 5 次；3b 的 `oopif_remote_navigation` 也是，100 次 1 次）。改成由不會被關的那一頁回報、用分頁的出現和消失判斷，或等回報的請求有回應才做下一步。同樣的：`postMessage` 之後馬上 `close()` 自己，訊息不一定送得出去（Chrome 的 `close()` 是之後的 task 才關，訊息先走；machopo 沒有查是不是真的不同，測試避開了）。
  - 第 2 段的 `oopif_load_is_relayed`（多 process）在 5a 的 100 次連跑裡失敗 1 次：它等到頁面的回報就斷言 frame 的回報已經到了，兩個回報是不同的 process 送到不同的 server 的。改成兩個都等。
  - `ipc` 的 `lanes::a_region_named_again_while_its_reader_reads_is_copied` 在 Windows 上約 20 次失敗 1 次（整個 `it` 跑 40 次失敗 2 次，只跑 `lanes::` 40 次失敗 1 次）：它數 `endpoint::relayed()`，那是整個 process 的次數，同時跑的別的通道測試的轉送也算進去（在 Linux 上可能是先後剛好很少撞上）。每個端點加了自己的次數（`Link::relayed()`），數一條通道的測試改用它；process 的那一個留給 `shell` 的測試和量測（轉送在 Browser 的 IO thread 上，測試拿不到那一端）。`endpoint_fuzz` 的種子原本斷言「至少 2 次」，改成精確的之後是 3 次：每一步之後讀的一方都把拿到的讀完，第二則指到的 region 已經還回來了，照樣只轉編號（註解原本說它指到還在讀的 region；那種情況是 `lanes` 的那個測試在測），改成斷言 3 次、註解照實際寫。改了之後 `ipc` 的 `it` 連跑 60 次都過。
  - `shell` 的 `automation_pipe::hung_renderers_take_the_limit_once` 和 `a_single_processs_hung_renderers_have_their_script_stopped`（Windows，和這份的改動無關）：斷言 machopo 在 4 秒內結束（上限是 2 秒），整套一起跑時大約一半的執行超過（4.05 到 4.70 秒）：交錯著跑整套，沒有 5b 的改動 10 次失敗 5 次，有的 5 次失敗 2 次。原因：機器忙時新啟動的 machopo 拿到 WARP（`docs/limitations.md` 的「Viz、GPU 和記憶體」），Viz 建 device、編 shader 拖到關機的時候；renderer 都在期限（約 2.0 秒）被 kill，多出來的時間在那之後。改成：第一個看 machopo 那三行 gave up 寫的時間（每個至少一個上限、最早和最晚的差不到一個上限，一個接一個地等時是一個上限一個），第二個只看沒有 gave up 的那一行；兩個都不再量 machopo 結束花了多久（`end()` 照舊最多等 30 秒）。改了之後 `shell` 的整套跑 6 次都過（其中 5 次是 WARP）。同樣只留一點餘裕、這次沒有失敗、沒有改的時間斷言：`automation_pipe` 的 `waitForLoad`（400 ms）和第二個 signal（1500 ms）、`webdriver` 的 `a_session_with_a_hung_page_ends_in_time`（4 秒，和第一個同樣的情況）和 `pageLoadStrategy` 是 `none` 的導覽（3 秒）。
  - 還沒查的：`shell` 的 `remote_debugging::a_port_taken_ends_it_with_an_error` 在 Windows 上整套一起跑時約 20 次失敗 2 次，machopo 以 `0xc0000142`（`STATUS_DLL_INIT_FAILED`）結束、stderr 是空的：在 Windows 載入 DLL 時就失敗了，還沒進到 machopo 的程式；沒有 5b 的改動時也有。這個測試連續啟動 30 次 machopo，整套一起跑時同時有很多 process 在啟動，原因沒有查。
  - WPT 的 `cross-origin-objects.html`（第 6 段）：12 個子測試在預設模式下時過時不過（第二個同源的 frame 取 `parent.<frame>.close` 或跨源 accessor 的 descriptor，多數時候拿到 `undefined`，偶爾拿到函式；一次一組）。查到症狀、沒查到原因，`.ini` 標成 `[FAIL, PASS]` 並寫了註解，之後處理（README 的「之後的可能」）；`--site-per-process` 下跨網站的那幾個每次都過。標了之後連跑 5 次沒有非預期。
- **重複跑**：`oopif_` 的測試一起連跑：第 2 段 80 次、3a 40 次、3b 40 次、4a（58 個）80 次、4b（70 個）120 次，都過；5a 的 `site_per_process` 的測試（95 個）100 次，除了上面 `oopif_load_is_relayed` 那一次都過；5b（Linux）訊息相關的 `site_per_process` 測試（17 個）150 次都過。macOS：`platform::macos::memory` 300 次、`ipc` 的單元測試整組平行 50 次、`process_channel` 的通道測試 100 次、`process_channel` 整組 20 次、`shell` 的訊息相關的測試（`oopif_message`、`message_channel_with`，15 個）50 次，都過。Windows：`platform::windows::memory` 300 次、`ipc` 的單元測試整組平行 50 次、`process_channel` 的通道測試 100 次、`process_channel` 整組 20 次、`shell` 的同樣 15 個 50 次，都過。
- **`ipc` 的通道**（5b）：
  - TLA+ 的模型先於程式（`crates/ipc/tla/Lanes.tla`）：兩個讀的、兩塊 region、三則訊息、另一端到達兩次，1079 萬個狀態，七條性質成立；八個 mutation 各自違反對應的性質。
  - 本機檢查（Linux）：`test.py ipc tla`（四個模型）、`verus`、`miri`（核心 53 個；端點的 23 個；`lanes` 的 12 個加進清單，在 Miri 下跑 71 分鐘）、`models`（loom 3 個、shuttle 2 個）、`fuzz`（四個 target 各 3 分鐘，沒有 crash）。
  - Linux 的平台層：memfd，封之前 map 的照舊可寫、之後讀的一方怎麼拿都寫不了。
  - macOS 的平台層（`platform/macos/memory.rs` 的 `create_lane`；`channel.rs` 的 `Lane` 是讀的那個 entry 的 send right）：一塊新的記憶體做一個可寫的 memory entry 給寫的 renderer；Browser 自己 map 成唯讀，從那一份另建只有讀權限的 entry，等 `Mapped` 之後原樣交給讀的 renderer。權限是 entry 的、不是記憶體的，所以不像 Linux 要先 map 再封（核心照樣等 `Mapped`，不為平台分支）；Browser 那一份 map 時最大的保護就是讀，Linux 上 Browser 做得到的「把自己那一份改成可寫」這裡 kernel 也擋。核心、router、bridge 沒有改。
  - macOS 的 K2 實測（`details.md` 的「macOS、Windows 接手時要做的」要補的那一種：同一塊另有可寫的 entry 在時）：讀的 entry map 成可寫、讀的 mapping `mach_vm_protect` 成可寫、`mach_vm_remap`（共用、不複製）之後改成可寫、從讀的 mapping 或以讀的 entry 為 parent 建可寫的 entry，都失敗；同樣的呼叫對寫的那一份都成功（呼叫本身沒寫錯）。從唯讀的 mapping 建的 entry 是同一塊記憶體、不是當時的複本（讀的 map 好之後才寫的照樣讀得到）：文件沒有寫，是實測。
  - Windows 的平台層（`platform/windows/memory.rs` 的 `create_lane`；`channel.rs` 的 `Lane` 是讀的那個 handle）：一個新的 section，從 kernel 給的第一個 handle 複製兩個：有 `FILE_MAP_READ | FILE_MAP_WRITE` 的給寫的 renderer，只有 `FILE_MAP_READ` 的給讀的；Browser 自己 map 成唯讀；第一個 handle 在 `create_lane` 裡就放掉。交出去時和別的 handle 一樣，由那條通道的 `write` duplicate 進對端的 process。核心、router、bridge 沒有改。
  - Windows 的 K2 實測（同一個 section 另有可寫的 handle 在時）：讀的 handle map 成可寫、讀的 view `VirtualProtect` 成可寫、從讀的 handle `DuplicateHandle` 出可寫的、全部權限的、改清單的、取得擁有權的 handle，都失敗；同樣的呼叫對寫的那一份成功。要 section 這一型沒有的權限位元（`FILE_MAP_EXECUTE` 的 0x20、`MAXIMUM_ALLOWED`）複製得出 handle，但那些位元被拿掉，map 不出可寫的（探測過，沒有寫成測試）。copy-on-write 做得到：讀的 handle map 得成 `FILE_MAP_COPY` 的 view，讀的 view 也改得成 `PAGE_WRITECOPY`；寫進去的是讀的一方自己的複本，寫的一方和 Browser 讀不到，讀的一方沒寫過的頁照樣讀得到寫的一方之後寫的。Browser 那一份改不成可寫（`PAGE_WRITECOPY` 可以，同樣是它自己的複本）。三種 region 的 handle 都 map 不成可執行的 view，view 也改不成可執行。
  - 各段結束時還沒在別的平台跑過的（照當時的紀錄）：macOS 那一段寫的 `process_channel` 測試和改過的 `Alone`，Windows 那一段補了 Windows 這一半，Linux 上當時還沒編過、跑過。
- **和草稿不同的**（README 的「已決定的事項」和 `details.md` 寫了理由）：
  - 第 2 段：Browser 只告訴父 frame 的 renderer、文件只看直接的子 frame（第 6 條和「`load` 的接力」那一節改寫了）。
  - 5a（`details.md` 的「第 5a 段的設計」）：歸還 port 是三步（草案的一步會掉 router 已經送出的訊息）；沒有「認領」；port id 是 renderer 抽的（第 21 條）。
  - 5b：Browser 轉送時「只轉編號還是複製」的判斷做在 `ipc` 的 codec 裡，不在 router（router 弄錯通道只會多複製一次，不會給錯人）；window 的 `postMessage` 因此也從複製兩次變成一次，原本的 5c 併進來（第 27 條）；region 的額度不回收（第 28 條）。
  - 5b 的 Windows：讀的 handle 在 `create_lane` 就做好（和 macOS 一樣），不是 `details.md` 原本寫的等 `lane_reader` 才做（理由改寫在那裡）。
  - 預設模式也保留彈出視窗的 opener（第 19 條，第 7 條留到第 4 段結束的問題）。
  - 同一個 process 的 `focus()`（第 8 條的另一半）：4b 時沒有做（`window.focus()` 的宣告是 host 形式的、沒有參數，拿不到 incumbent realm），之後補上：宣告多一個 script 看不到的可省略參數（`FocusCaller`），交給函式 incumbent realm 的 window；是目標的 opener 時 `FrameNavigation::Focus` → `RequestFocus` → Browser 的 `focus_requested` → `BrowserView` 把分頁帶到前面。
- **沒有做、記成限制的**（`docs/limitations.md`；之後的段落解決的註明了）：
  - 3a：目標是來源的子孫時先送還沒送的大小（Chromium 的順序）；port 在對面是死的（第 13 條，5a 接起來了）。
  - 3b：用名字找 frame 時這個 process 的先找、別的 process 的後找，不是照樹的順序一起找（和 Chrome 不同）。
  - 4a：`event.source` 在收的 process 沒有來源的 proxy 時是 `null`（第 18 條）、用名字找不到別的 process 的最上層 window（兩個都在 4b 做了）；Browser 自己發起、當場 commit 的導覽不帶 opener；opener 的環只認第一圈；別的 process 的 script 把 window 導覽到 `about:blank` 時 script 那一側把它當成別的 origin（renderer 靠「這個 process 裡問的那份文件」決定 origin，問的和 commit 的不是同一個 local root 時找不到；這個在 3b 就有，4a 寫測試才看到）。
  - 5a：第 22 條的「超過上限時送的 renderer 的 console 有一則警告」只有 Browser 的 log（沒有對整個 renderer 發 console 訊息的路）。
- **寫測試時看到、沒有查的**：
  - 3a：別的 process 的 frame 裡 `document.referrer` 是空的（測試原本用它知道上層的 origin，改成用網址參數傳）。沒有確認是不是只在 `--site-per-process` 下，也沒有修。
  - 4b：這個 process 自己的 `close()` 讀的 session history 長度在同一個 task 裡的 `pushState` 之後還是舊的（`pushState(); close()` 關得掉不是 script 開的視窗）。不是這份改的，沒有確認是不是和 Chrome 不同。
- **WPT（預設模式）**：
  - 第 1 段結束：`html/browsers/windows`、`html/browsers/the-window-object` 沒有非預期的結果；`webmessaging`、`html/semantics/embedded-content/the-iframe-element`、`html/cross-origin-opener-policy` 只有一個非預期的通過（`the-iframe-element/sandbox-inherit-to-blank-document-unsandboxed.html` 的第四個子測試），在沒有這一段的修改的 branch 上也一樣通過：預期是之前就過期的。第 2 段（`the-iframe-element`、`html/browsers/windows`、`the-window-object`）只有那一個；3a 的 `webmessaging` 沒有非預期的結果。
  - 預設模式保留 opener 之後：`html/browsers`、`html/cross-origin-opener-policy`、`webmessaging`、`html/semantics/embedded-content/the-iframe-element`，2648 項。沒有退步；17 個測試的結果變了，全部是變好或變得有訊息，預期結果更新了（17 個 `.ini`，刪 177 行、加 4 行）：12 個 `.ini` 整個刪掉（全部通過：COOP 的 `popup-*-with-cross-origin` 5 個、`closed-attribute.window.js`、`cross-origin-top-navigation-with-user-activation`、`same-origin-top-navigation-without-user-activation`、`navigate-to-unparseable-url` 等）；COOP 的 `iframe-popup-*-to-unsafe-none` 2 個的跨 origin 彈出視窗的子測試通過了；`cross-origin-top-navigation-*` 3 個從逾時變成失敗（它們測的是「跨 origin 的 iframe 沒有 user activation 不能導覽 top」，machopo 不擋；以前 top 去了別的網站就沒有 opener、沒人回報所以逾時，現在回報得回來，測試聽到的是 `Allowed`；既有的缺口，不是這次的）；`iframe_sandbox_allow_top_navigation_by_user_activation_with_user_gesture` 一樣從逾時變成失敗，剩下的是沒有 `beforeunload`；`sandbox-inherit-to-blank-document-unsandboxed` 那個過期的預期順便更新了。
  - 5a 和 5b（Linux）結束時：`webmessaging`、`workers`、`html/browsers/windows`、`the-window-object`，1794 項，沒有非預期的結果。
  - 第 6 段，清單多兩個目錄：`html/browsers/the-windowproxy-exotic-object/`、`html/browsers/origin/cross-origin-objects/`（203 項；預設模式下 129 項照預期通過，其餘照原因標成預期的失敗：`document.domain`、WindowProxy 的 `[[SetPrototypeOf]]`／`[[PreventExtensions]]`、跨源可列舉的成員，都是同一個 process 裡跨源 window 既有的缺口，不是這份 RFC 的跨 process 路徑）。`--site-per-process` 下沒有多出來的失敗。時過時不過的 12 個子測試見上面「不穩定的測試」。
- **WPT（`--site-per-process`，第 6 段，2026-12-02，Linux）**：
  - `test.py wpt` 加了 `--site-per-process`（環境變數 `MACHOPO_SITE_PER_PROCESS`，wptrunner 的 product 看到就加參數；預期還是預設模式的）。
  - 用它跑 `webmessaging`、`html/browsers/windows`、`html/browsers/the-window-object`、`html/cross-origin-opener-policy`、`html/browsers/browsing-the-web`、`workers`、`html/semantics/embedded-content/the-iframe-element`：3276 項，和預設模式（3277 項、0 個非預期）比，26 個不同：
    - 22 個是預期失敗的通過了：COOP 的 `iframe-popup-*` 裡「with cross origin iframe」的 21 個子測試，和 `navigate-cross-origin-iframe-to-same-url-with-fragment.html` 1 個（預設模式下跨網站的 iframe 開視窗沒有 opener 的那個限制，在這個模式下沒有）。
    - 3 個失敗是這份 RFC 的 bug（上面「找到的 bug」的第 6 段那一條，修了）。
    - 1 個 ERROR 是 `iframe_sandbox_allow_top_navigation_by_user_activation_with_user_gesture.html`：testdriver 切不到別的 process 的 frame 的 window（WebDriver 對多 process 的支援，路線圖的 `T1`）。
- **各段結束時跑過的**（每段都跑 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 七項，除了註明的）：
  - Linux，`cargo test --workspace` 通過的個數：1a、1b 只跑了 `cargo test -p dom -p dom_api -p dom_js -p dom_wasm -p bindings -p renderer -p browser -p shell`（2747 個）；第 1 段結束 5521；第 2 段 5525；3a 5535；3b 5545（加上之後補的 `browser` 那一個）；4a 5617；4b 5634；5a 5678；5b 5704。
  - macOS（5b）：`cargo test -p ipc`（234 個）；`cargo test -p shell --test it message_`（23 個）；`cargo fmt --check`；`cargo clippy -p ipc -p shell --all-targets -- -D warnings`；`sanity.py` 的 `unsafe`、`numerics`、`tests`、`docs`、`deps`。`cargo test --workspace` 沒有跑。
  - Windows（5b）：`cargo test -p ipc`；`cargo test -p shell --test it message_`（23 個）；`cargo fmt --check`；`sanity.py` 的 `unsafe`、`numerics`、`tests`、`docs`。整個 workspace：第一次 `cargo test --workspace` 在 `shell` 失敗兩個（`automation_pipe` 的那兩個），第二次在 `ipc` 失敗一個（`lanes` 的那一個），都修了之後 `cargo test --workspace --no-fail-fast` 5713 個通過、0 個失敗、2 個略過；`cargo clippy --workspace --all-targets -- -D warnings` 通過。
- **最後的檢查**（2026-12-02，Linux，Fedora 45，x86_64，三個平台的 commit 都拉下來之後）：`cargo test --workspace` 5707 個通過（macOS、Windows 那兩段寫的 `process_channel` 和 `lanes` 的測試在 Linux 上也編過、跑過了）；`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`；`sanity.py` 七項；`test.py browser fuzz` 5 分鐘（25 萬次）沒有 crash；現況文件裡關於這份 RFC 的敘述對著程式核對過一次（唯讀的 agent：改了 8 處過期的，多半是通道只有 Linux 時寫的句子和「三個模型」）。
- **merge 前的 rebase**（2026-12-02）：`main` 多了 `I2`（跨 process 的 focus 和鍵盤）和它之後的 5 個 commit。文字的衝突之外有三處要改才編得過，都在 `main` 新加的測試裡：把 iframe 標成遠端改成建一個遠端 window（`set_remote_frame` 在這份的第 1 段換掉了）；`CreateLocalRoot`、`DestroyLocalRoot` 補上這份加的欄位；`shell` 的測試用的 `OopifTabs` 補 `site_per_process`。這三處放在 rebase 之後的一個 commit，所以 rebase 過的那 16 個 commit 單獨拿出來不一定編得過，最後的狀態才是檢查過的：`cargo test --workspace` 5727 個通過、`cargo fmt --check`、clippy、`sanity.py` 七項。
- **merge 之後再驗一次**（2026-12-02，Linux，`main` 的 `98f7d19e`；`crates/ipc` 和 rebase 前驗過的版本逐字相同，所以它的 Miri、fuzz、TLA+ 沒有重跑）：WPT 九個相關目錄，預設模式 3480 項沒有非預期，`--site-per-process` 3478 項有 24 個不同（22 個是預期失敗的通過了，和 merge 前一樣；`iframe_sandbox_allow_top_navigation_by_user_activation_with_user_gesture.html` 的 ERROR 也一樣；`popup-redirect-cache.https.html?8-last` 收尾時 `Target.closeTarget: No target with given id found`，是新的，單獨重跑 6 次加預設模式 4 次都沒有重現，沒有再查）；`shell` 的 `site_per_process`（111 個）和 `browser` 的（35 個）各連跑 60 次都過；`test.py browser fuzz` 5 分鐘（23 萬次）沒有 crash。mutation test：`mutants-2`（12 個）、`3b`（15 個）、`4b-focus`（6 個）全部抓到；`5b` 跑了 50 個（之後停掉，剩 3 個沒跑），49 個抓到，沒抓到的是 `renderer_gone` 把通道的告知濾掉的那個條件：關掉一個 renderer 的 port 現在不會產生通道的告知，那個條件走不到，從清單拿掉、寫進開頭不列的那幾類（第一次跑時記成抓到，應該是當時別的測試剛好失敗）。**`mutants-1b`、`1c`、`3a`、`4a`、`4b`、`5a` 六份跑不起來**：清單裡的原始碼片段被後來的段落（5b 改了 5a 的 router）和 `I2` 的合併改掉了，工具找不到就整份停下；`mutants-6` 沒有重跑。做每一段時只跑了那一段的清單，沒有回頭確認舊的還套得上。沒有修，記在 `docs/test-gaps.md`，留到把 `--site-per-process` 變成預設之前。

### 排程之前（2026-12-01，Linux，Fedora 45，x86_64）

- remote context 的身分互換用暫時的綁定實測過（`details.md` 的「remote context 的驗證」）；綁定和測試都還原了。
- 還沒驗證的：舊文件在 `pagehide` 送的訊息和來源 frame 已經拿掉時的行為（第 4 條的理由是從程式的結構推的）。router 每則訊息兩次 IPC 的延遲在 macOS 和 Linux 上量過（下一段），Windows 還沒量。

### port router 的延遲

2026-12-01，macOS 26.6.2，Apple M4（4 顆效能核心、6 顆節能核心），release build，機器閒著。量的是 router 比直連多付多少；用的是一個暫時的 `ipc` 整合測試（`#[ignore]`，在 `0147-ipc-latency` 這個不 merge 的 branch 上：`crates/ipc/tests/it/latency.rs`），只用現有的平台通道、`IoLoop` 和 `SharedBuffer`，region 的上限和 `protocol` 一樣（64 MiB）：

- 三個 process：host（測試本身，一條 IO thread 服務所有通道，像 Browser）、child A（在自己的 IO thread 上送一則、等它回來再送下一則，每次來回各自計時）、child B（送回去）。收到內容的一方都先複製出來（像 renderer 解序列化），訊息的內容是 `SharedBuffer`。
- **一跳**：host 的 IO thread 自己把 A 的訊息送回去（A → host → A），同一套平台通道和迴圈，每個方向一跳。分兩種：有 region（64 KiB 以上走 host 建的 region，等於 renderer 之間直連、Browser 給那條通道 region），和兩邊都沒有 region（64 KiB 以上放在訊息裡，macOS 上走 out-of-line；region 只有 Browser 建，屬於 Browser 和一個 renderer 之間的通道，所以直連而不另外給 region 就是這樣）。
- **兩跳**：host 的 IO thread 把 A 的訊息轉給 B，B 的回答再轉給 A（A → host → B → host → A），代表 router。分三種：host 把 region 裡的內容先複製到自己的記憶體、再複製進給下一條通道的 region（兩次，直接解碼成位元組再送就是這樣）；從 A 的 region 直接複製進 B 的（一次，`take_region` 加 `copy_to`）；64 KiB 以上放在一塊只裝 A 給 B 的內容的 region（B 給 A 的另一塊），host 不碰內容，只轉送長度和讀的一方的「讀完了」（專用 region；測試裡用 POSIX 的共用記憶體代替 Browser 會建的 region，host 只建、不 map）。
- 10 輪，五種輪流跑，每輪一組新的 process；每種大小先跑一批不計時的。下表是 10 輪的中位數取中位數。

來回（µs）：

| 大小 | 一跳，有 region | 一跳，沒有 region | 兩跳，複製兩次 | 兩跳，複製一次 | 兩跳，專用 region |
| --- | --- | --- | --- | --- | --- |
| 64 B | 5.8 | 6.6 | 12.1 | 12.8 | 12.6 |
| 1 KiB | 6.4 | 7.4 | 13.6 | 14.1 | 14.0 |
| 16 KiB | 9.2 | 9.2 | 18.5 | 18.5 | 18.3 |
| 64 KiB | 10.9 | 28.6 | 31.5 | 23.5 | 20.2 |
| 256 KiB | 25.8 | 83.0 | 55.0 | 49.8 | 35.3 |
| 1 MiB | 96.0 | 304.9 | 213.8 | 152.7 | 103.2 |
| 4 MiB | 397.0 | 1097.3 | 836.8 | 583.8 | 401.4 |

host 的 IO thread 處理一則花的時間（µs；一跳是它送回去，兩跳是它轉送）：

| 大小 | 一跳，有 region | 一跳，沒有 region | 兩跳，複製兩次 | 兩跳，複製一次 | 兩跳，專用 region |
| --- | --- | --- | --- | --- | --- |
| 64 KiB | 3.8 | 9.2 | 5.0 | 3.0 | 1.0 |
| 256 KiB | 11.7 | 33.9 | 11.8 | 6.5 | 1.0 |
| 1 MiB | 49.5 | 142.8 | 53.0 | 20.2 | 1.0 |
| 4 MiB | 192.9 | 534.9 | 203.7 | 90.9 | 0.9 |

- **小的訊息**（64 KiB 以下各種一跳、各種兩跳走的都是同一條路）：單程多約 2～4 µs。同樣的量法跑了五次，一跳的中位數每次落在約 5 或約 6.5 µs（可能是排到哪種核心，沒有確認），兩跳在 11～14 µs，多出來的在 2.3 到 4.4 µs 之間。
- **專用 region**：每一種大小都只比「一跳，有 region」多 2～5 µs（單程），也就是只多一跳；host 每則約 1 µs，和大小無關。
- **複製兩次、一次**：大的訊息隨大小多付（1 MiB 單程多 59 或 28 µs），Browser 的 IO thread 每 MiB 花 53 或 20 µs。這條 thread 是所有 renderer 共用的：轉大訊息的時間其他通道的訊息都在等。
- **直連而沒有 region**：64 KiB 以上比每一種 router 都慢（1 MiB 來回 305 µs）。macOS 上 out-of-line 的訊息每 MiB 每則多花約 100 µs（比走 region），原因沒有細查。
- p99 的順序和中位數一樣（1 MiB：119、386、267、191、127 µs）。64 KiB 以上的數字，同一種做法在不同次的執行之間差到三成（收到的一方怎麼複製出來不同）；上表五種是同一次執行，互相比較。
- 沒有量到的：renderer 的 IO thread 把訊息交給 main thread 的那一段（每種做法都要付）；Browser 的 IO thread 同時忙別的通道時的排隊（這裡它閒著）；Linux 和 Windows（Linux 上沒有 region 的大訊息走 socket，是另一種成本）。

**Linux**（2026-12-01，Fedora 45，kernel 7.3.3，AMD Ryzen AI 9 HX 370（24 個 thread），release build；同一個測試、同樣 10 輪，機器上沒有別的工作在跑）。

來回（µs）：

| 大小 | 一跳，有 region | 一跳，沒有 region | 兩跳，複製兩次 | 兩跳，複製一次 | 兩跳，專用 region |
| --- | --- | --- | --- | --- | --- |
| 64 B | 7.0 | 6.6 | 15.4 | 15.4 | 14.8 |
| 1 KiB | 4.5 | 4.5 | 15.4 | 10.9 | 11.1 |
| 16 KiB | 8.7 | 8.4 | 22.1 | 17.9 | 17.7 |
| 64 KiB | 13.6 | 17.3 | 28.8 | 25.9 | 18.0 |
| 256 KiB | 32.5 | 67.2 | 64.5 | 51.5 | 37.2 |
| 1 MiB | 119.2 | 258.9 | 242.6 | 177.4 | 130.1 |
| 4 MiB | 594.5 | 1912.8 | 1539.4 | 1031.3 | 590.8 |

host 的 IO thread 處理一則花的時間（µs）：

| 大小 | 一跳，有 region | 一跳，沒有 region | 兩跳，複製兩次 | 兩跳，複製一次 | 兩跳，專用 region |
| --- | --- | --- | --- | --- | --- |
| 64 KiB | 5.3 | 5.7 | 5.8 | 4.1 | 0.9 |
| 256 KiB | 13.8 | 24.9 | 13.9 | 8.1 | 0.8 |
| 1 MiB | 56.3 | 82.9 | 56.5 | 25.1 | 0.7 |
| 4 MiB | 268.9 | 823.2 | 314.5 | 141.6 | 1.0 |

- 結論的方向和 macOS 一樣：小訊息的 router 單程多約 3～5 µs（64 B：(15.4 − 7.0) / 2；1 KiB 的三種兩跳走同一條路卻量到 10.9 到 15.4，是每輪之間的雜訊，64 B 的一跳十輪的中位數從 3.7 到 7.9）；專用 region 在 64 KiB 以上每種大小都貼著「一跳，有 region」（1 MiB 來回 130 對 119 µs），host 每則約 1 µs；複製兩次、一次隨大小多付（1 MiB 來回多 123、58 µs），host 的 IO thread 每 MiB 花 56、25 µs。
- 直連而沒有 region 在 Linux 上 64 KiB 以上也比專用 region 的 router 慢，1 MiB 以上比每一種 router 都慢（大訊息走 socket：4 MiB 來回 1.9 ms，host 每則 0.8 ms）。
- p99（1 MiB，同樣的順序）：170、416、286、237、165 µs。
- Windows 還沒量。

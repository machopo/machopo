# RFC 0153 的進度：engine 共用的 frame 樹

開始日期：2026-12-03

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 0. 原型（不合併，`prototype/`） | 完成 | 2026-12-03 |
| 1a. `dom` 的 page 物件：page 的 focus、visibility、browsing context group、session history 只記在它上面；`Window` 上各一份的旗標、`Dom` 裡用編號當 key 的兩張表、`dom_js` 和 `dom_wasm` 各自的 page 記錄拿掉 | 完成 | 2026-12-03 |
| 1b. `dom` 的 frame 物件：`<iframe>` 指向 frame，文件經由 frame 找到 page；frame 的編號由 `dom` 發；iframe 和文件上各自記的內容文件、owner、page 三個欄位拿掉 | 完成 | 2026-12-03 |
| 2a. 遠端的 frame 併進 `dom` 的 frame 樹：`RemoteWindow` 只留 window 的部分，iframe 的 `remote_window` 欄位和 window 的 `remote_parent` 欄位拿掉 | 完成 | 2026-12-03 |
| 2b. `dom_js` 的表縮成 engine 和 host 的資料，用編號查；page 指向 main frame | 完成 | 2026-12-03 |
| 3a. frame 的 token 和複製來的狀態搬到 `dom` 的 `Frame`（已決定的事項第 20 條） | 完成 | 2026-12-03 |
| 3b. 表搬到 `dom_api`，engine 的部分是型別參數（第 21 條） | 完成 | 2026-12-03 |
| 3c-1. 沒有 V8 的操作搬到 `dom_api`，`ScriptHost` 給表（第 23、25 條） | 完成 | 2026-12-04 |
| 3c-2. frame 走了的收尾、遠端 frame；realm 收尾和 proxy 交接的 hook | 完成 | 2026-12-04 |
| 3c-3. 建 realm 的操作；realm、security token、inspector、stack 的 hook | 完成 | 2026-12-04 |
| 4a. 只讀寫表和 `dom` 的 `ScriptEngine` 方法：拿掉預設值，邏輯推進 `dom_api`，`dom_wasm` 補上 | 完成 | 2026-12-04 |
| 4b. 要 `ScriptHost` 的方法；`dom_wasm` 記遠端 frame | 完成 | 2026-12-04 |
| 4c. local root 的建立、銷毀、換成遠端 | 完成 | 2026-12-04 |
| 5. 整份審核之後的修正和收尾 | 進行中 | |
| 6. window 的名字、opener、script 開的、正在關閉搬到 `Frame`（第 36 條） | 完成 | 2026-12-04 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| page 是 heap 上的物件：編號由 `dom` 發、用編號找得到、關掉之後找不到、還有文件指著時活著 | `cargo test -p dom --test it page::` |
| 一個 page 的 focus 和 visibility 只有一份，它的每個 window 讀到同一個；沒有 page 的文件是 hidden、沒有 focus | `cargo test -p dom --test it page::`、`cargo test -p dom --test it style::` |
| script 開的 page 和開它的 page 同一個 browsing context group，其餘各一個；用名字找 window 只找同一個 group 的 | `cargo test -p dom --test it page::`、`cargo test -p dom --lib agent_cluster`、`cargo test -p dom_js --test it window_open::` |
| session history 是每個 page 自己的 | `cargo test -p dom --test it page:: probes::`、`cargo test -p dom_js --test it multi_local_root::`、`cargo test -p dom_wasm` |
| page 的 focus、visibility 變了才通知，一個 page 在這個 process 裡的每棵 frame 樹都通知到 | `cargo test -p dom_api --test it focus::`、`cargo test -p dom_js --test it frames:: multi_local_root::` |
| frame 是 heap 上的物件：編號由 `dom` 發、用編號找得到、detach 之後找不到；子 frame 接在它的 `<iframe>` 的文件的 frame 底下、和 parent 同一個 page | `cargo test -p dom --test it frame_tree::` |
| `<iframe>` 的內容文件、文件的 `<iframe>`、文件的 page 都經由 frame 讀；frame 換文件、detach 時舊文件和底下的 frame 一起離開、discard | `cargo test -p dom --test it frame_tree:: frames::` |
| 離開 frame 的文件沒有 page（hidden、沒有 focus），agent cluster 還是原本那個 | `cargo test -p dom --test it frame_tree:: page::` |
| engine 的 frame 編號是 `dom` 的；拿掉子 frame、換到別的 process、local root 銷毀之後，`dom` 和 engine 都找不到那些編號 | `cargo test -p dom_js --test it remote_navigation:: multi_local_root::`、`cargo test -p dom_wasm --test it engine::` |
| 遠端的 frame 在同一棵樹裡、有編號；遠端 frame 的小孩照 Browser 的順序；local root 掛在遠端 parent 底下、取代遠端 frame 時接手位置；遠端 parent 走了 local root 留著 | `cargo test -p dom --test it frame_tree:: frames::` |
| page 指向它的 main frame（local 的或遠端的），frame 離開樹時沒有，local root 取代遠端的 main frame 時接手 | `cargo test -p dom --test it frame_tree::` |
| engine 的表只放 engine 和 host 的資料、用 frame 的編號當 key；frame 在哪裡、是不是 main frame 從 `dom` 讀；proxy 離開樹時底下的 proxy 的記錄一起走 | `cargo test -p dom_js --test it remote_frame:: remote_window:: remote_navigation:: multi_local_root:: frames::` |
| 行為沒有變 | `cargo test -p dom -p dom_api -p style -p dom_js -p dom_wasm -p renderer -p shell` |

## 收尾時要回來看的

- `cargo test --workspace` 偶爾失敗的三個測試（3a 的「跑過的」）。從程式看不出和這份 RFC 有關，收尾時再確認一次並處理：
  - `browser` 的 `site_per_process::webdriver_places_through_each_frame_around`：測試沒等跨 process 的子 frame 收到自己的大小就問它的 viewport（位置對、大小 0×0）。該修測試的等待條件。
  - `browser` 的 `dom_storage::a_pages_local_storage_lasts_in_the_profiles_folder`：失敗的訊息沒留下；再出現時留下來再判斷。
  - `shell` 的 `script::an_idle_deadline_is_the_callbacks`：已知偶發，這份 RFC 之前就有。

## 做過的檢查

### 0. 原型（2026-12-03，Linux x86_64）

結果在 `details.md` 的「原型」：`create_child` 和 `swap_local_to_remote` 改成從 heap 上的 frame 物件讀樹的關係，沒有用 `RefCell`、沒有新增「拿出來再放回去」；`dom_js` 的整合測試（649 個）、`renderer`（152 個）和 `shell`（918 個）在 heap 的樹和舊的表逐次對照之下通過。程式沒有合併，patch 在 `prototype/`。

### 1a. page 物件（2026-12-03，Linux x86_64）

**新的測試**：

- `dom`：`page::` 六個（編號和關閉、group、window 讀 page 的狀態、focus 的狀態跟著 page、session history、關掉之後還被文件指著）；`probes::changes_console_notes_and_session_history_isolate_by_document_and_page` 和 `agent_cluster` 的單元測試改用 page 物件；`style::` 的 focus 測試加上「沒有 page 的 window 沒有 focus」。
- `dom_js`：`frames::the_pages_focus_is_told_when_it_changes`、`window_open::an_opened_windows_document_is_of_its_new_page`、`window_open::a_named_window_of_an_unrelated_page_is_not_found`；`multi_local_root::two_pages_and_two_local_roots_isolate_state_layouts_subtrees_and_fetches` 加上關掉的 page 在 `dom` 找不到；`frames::the_pages_visibility_reaches_every_frame` 加上新的 page 是 visible。
- `dom_wasm`：`engine::two_local_roots_share_one_wasm_engine_and_destroy_independently` 加上每個 page 自己的 session history。

**改了預期的測試**（一個）：`dom_js` 的 `dom_core::a_documents_metadata_and_visibility` 用的是測試自己建的 realm（`create_window_realm`，沒有 engine、沒有 page），它的文件原本是 visible，現在是 hidden（「已決定的事項」第 9、11 條）。有 page 的文件是 visible 改由 `frames::the_pages_visibility_reaches_every_frame` 看。

**跟著改的測試 fixture**：`dom_api`、`style`、`renderer` 直接建文件、再設 page 的 focus 的測試（13 處）先給文件一個 page；子 frame 的文件用 parent 的 page。

**mutation test**（`mutations-stage1a.toml`，24 條）：22 條抓到，2 條沒抓到。

- 第一次跑漏了 7 條：`dom_js` 的 page 的 focus 沒變時又通知、關掉的 page 還留在 `dom`、script 開的 window 的文件沒有 page、用名字找 window 時不看 group，`dom_wasm` 的 focus 和 visibility 沒變時又通知、session history 沒有記下來。補了上面 `dom_js` 的三個測試和兩個斷言、`dom_wasm` 的一個斷言之後，前四條和最後一條抓到了。
- 沒抓到的 2 條：`dom_wasm` 的 page 的 focus、visibility 沒變時又通知。測試用的 guest 沒有聽這幾個事件的 case，從 engine 外面看不出來；記在 `docs/test-gaps.md` 的「能補、還沒補的測試空缺」。

**和原本不同的地方**：

- 沒有 page 的 window 是 hidden、沒有 focus（原本 `Window` 上的旗標預設是 visible、沒有 focus）。真的 engine 建的文件都有 page，只影響直接建文件的測試。
- 已經不在樹上、script 還拿著的文件，在這一段仍然指著它的 page，讀到的是 page 現在的狀態（原本是離開時的值）。1b 做完會變成 hidden、沒有 focus（「已決定的事項」第 9 條），那時先寫測試記下這個改變。
- `dom_wasm` 的 page 編號從 1 開始（原本從 0）：編號現在是 `dom` 發的，兩個 engine 一樣。

**不穩定的測試**：`shell` 的 `script::an_idle_deadline_is_the_callbacks` 在整套 `cargo test -p shell` 的第一次失敗一次（`crates/shell/tests/it/script.rs:409`，沒有留下輸出），之後整套跑兩次、單獨跑三次都通過。它看的是 idle callback 的 `timeRemaining()` 和 500 ms 的 `setTimeout`，沒有讀 page 的狀態；原因還沒找到，還不能確定和這一段無關。

**跑過的**：`cargo test -p dom -p dom_api -p style -p dom_js -p dom_wasm -p renderer -p shell`。

### 1b. frame 物件（2026-12-03，Linux x86_64）

**新的測試**：

- `dom`：`frame_tree::` 十一個（編號和 detach、`Dom` 抓著、子 frame 的位置和經由 frame 讀的三件事、文件沒有 frame 的 `<iframe>` 的 frame、frame 換文件、detach 一棵子樹和兄弟接起來、`<iframe>` 拿到另一個 frame 時舊的留到被 detach、`<iframe>` 換成遠端時 frame 離開、離開 frame 的文件沒有 page 但 agent cluster 不變、沒有 frame 的文件 discard、離開 frame 的 srcdoc 文件留著當時的 base URL）。
- `dom_js`：`remote_navigation::a_frame_swapped_out_takes_the_frames_in_it`、`multi_local_root::a_local_roots_frame_is_the_doms_until_it_is_destroyed`。
- `dom_wasm`：`engine::a_local_roots_frame_is_the_doms_until_it_is_destroyed`。

**跟著改的測試**：直接設 `<iframe>` 的內容文件的測試（`dom` 的 `frames::` 13 處、`ids::` 1 處，`dom_api` 的 `focus::`、`input::`、`webdriver::` 各 1 處）改成先建子 frame、再讓 frame 顯示文件（各檔一個小的輔助函式）；1a 給文件設 page 的地方（`dom`、`dom_api`、`style`、`renderer` 的測試）改成建一個那個 page 的 frame 來顯示文件。沒有改預期的測試。

**mutation test**：

- `mutations-stage1b.toml`（`dom`，44 條）：44 條抓到。第一次跑 43 條，漏 3 條、1 條編不過：detach 的 srcdoc 文件忘了 base URL、沒有 frame 的文件不 discard、重用的 window 不記 agent cluster 的 group。補了 `frame_tree::` 的兩個測試、改了一個（重用 window 的那一段原本在 detach 之後才重用，那時文件已經沒有 page，測不到），編不過的那條改寫，再加一條「被換掉的 srcdoc 文件忘了 base URL」，之後都抓到。
- `mutations-stage1b-engines.toml`（`dom_api`、`dom_js`、`dom_wasm`，測試是這三個加 `shell`，14 條）：14 條抓到。第一次跑 15 條，漏 5 條：
  - 兩條是同一件事做了兩次：`dom_js` 建子 frame 的 realm 時設了一次 frame 的文件，回到 `dom_api` 又設一次，拿掉任何一個都看不出來。拿掉 `dom_js` 那一處（只留 `dom_api` 的），對應的那條 mutant 也拿掉，另一條就抓到了。
  - 換到別的 process 的 frame 不經由 `detach_frame`（底下的 frame 的記錄留在 engine）、沒有文件就銷毀的 local root 的 frame 留在 `dom`（`dom_js`、`dom_wasm` 各一條）：補了上面三個 engine 的測試之後抓到。
- 沒有寫成 mutant 的：detach 時清掉 frame 自己的前後兄弟的連結。frame 離開樹之後沒有函式讀它們（`frame_children` 從 parent 的第一個小孩走），留著不清結果一樣；清掉是讓離開的 frame 不抓著還在樹上的兄弟。

**和原本不同的地方**：

- 已經不在樹上、script 還拿著的文件沒有 page：hidden、沒有 focus（1a 是它的 page 現在的狀態，更早是離開時的值；「已決定的事項」第 9 條）。`dom` 的 `page::a_windows_page_state_is_its_documents_pages`、`frame_tree::a_document_out_of_its_frame_is_of_no_page_but_of_its_agent_cluster` 記著。它的 agent cluster 不變（group 在文件拿到 page 時記在 window 上，第 12 條）。
- local root 導覽時，舊文件裡的子 frame 的文件現在會 discard（原本只有 engine 拿掉它們的記錄，`dom` 這一側沒有標）：frame 換文件時底下的 frame 一律 detach，detach 就 discard。local root 自己的舊文件和原本一樣不在這裡 discard。
- `<iframe>` 在它的文件 unload 時被放回去（`shell` 的 `documents::a_frame_put_back_as_it_unloads_has_a_frame`）：原本新的內容文件一設上去舊文件就 discard，engine 裡舊 frame 的記錄沒有人清；現在舊 frame 留在樹上到 unload 跑完，再用 frame 的編號 detach，engine 照清單清掉記錄、通知 host（`frame_gone`、`frame_detached`）。script 看到的結果一樣（那個測試沒有改）。
- `ScriptHost::discard_child` 多一個參數：`dom` 拿掉的 frame 的編號。`dom_js` 照它拿掉記錄，不再自己沿著表往下找。
- `dom_wasm` 的 frame 編號從 1 開始（原本從 0）：和 page 一樣由 `dom` 發。

**這一段沒有動的**：local root 導覽時，`dom_js` 仍然用自己的表找出這個 local root 底下的 frame 來拿掉記錄（`Frames::clear_children`），沒有改用 `set_frame_document` 回傳的清單：它同時拿掉遠端 frame 的記錄，而遠端 frame 要到階段 2 才有物件，兩種一起在那時改。`dom` 這一側的樹在這個情況下是對的（`set_frame_document` 已經把它們 detach）。

**跑過的**：`cargo test -p dom -p dom_api -p style -p dom_js -p dom_wasm -p renderer -p shell`。

**階段 1（1a 和 1b）做完時跑的**：`cargo test --workspace`（60 個測試 binary，沒有失敗）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`。1a 記的那個不穩定的 `shell` 測試（`script::an_idle_deadline_is_the_callbacks`）這一段跑 `shell` 的整套六次（含 mutation test 的 baseline）沒有再失敗；原因仍然沒有找到。

### 2a. 遠端的 frame 併進樹（2026-12-03，Linux x86_64）

階段 2 分成兩段：2a 是 `dom` 這一側（已決定的事項第 18 條的樹），2b 是 `dom_js` 的表（第 19 條）和 page 的 main frame。分開是因為 2a 做完時每個 crate 的測試都能通過，`dom_js` 那一段動到的地方多（樹的欄位約 300 處在用），不疊在一起。

**新的測試**：`dom` 的 `frame_tree::` 新增三個、改寫一個（iframe 的文件去了別的 process 之後有一個遠端的 frame、再搬回來；local root 是遠端 parent 的小孩；local root 取代遠端 frame、插在中間的和跟在別人小孩後面的；frame 沒了的遠端 window 沒有 opener）。

**跟著改的測試**：`dom` 的 `frames::a_remote_windows_children_are_in_the_order_they_are_put` 裡 local root 的部分改用 frame（`set_frame_remote_parent`；導覽是同一個 frame 換文件，不再有「把新的 window 換到原位」）；`RemoteWindowParent::None` 改成 `Top(page)`。預期沒有改。

**mutation test**（`mutations-stage2a.toml`，46 條）：45 條抓到，1 條等價。

- 第一次漏 5 條：插在兩個兄弟中間時後面那個不知道、`previous` 是別人的小孩時照樣接在它後面、frame 沒了的遠端 window 留著 opener（local 的、遠端的各一條）、離開樹的 frame 留著後面的兄弟連結。前四條補了上面的測試之後抓到。
- 等價的 1 條：`unlink_frame` 不清掉 frame 自己指向後一個兄弟的連結。離開 parent 的 frame 沒有函式讀它的兄弟（`frame_children` 從 parent 走），重新掛上去時會整個重寫，detach 時也會清；清掉是讓離開的 frame 不抓著別的 frame。
- **這份 spec 不能直接用 `test.py mutate` 跑**：有一條（離開樹時前一個兄弟還指著它）會讓兄弟的連結成環，`frame_children` 的迴圈一直往 `Vec` 塞，測試吃光記憶體，連帶整個 session 被系統砍掉兩次；工具自己的逾時也停不下它。這次改成每條用 `systemd-run --user --scope -p MemoryMax=6G -p MemorySwapMax=0 timeout -s KILL 90 cargo test -q -p dom` 跑（被砍或卡住算抓到），跑完用 `test.py mutate --restore` 確認沒有留下改壞的檔案。`ulimit -v` 不能用：elise 的 heap 先保留一大段虛擬位址，限制一開正常的測試也失敗。

**和原本不同的地方**：

- `<iframe>` 的文件在別的 process 時，`content_frame` 回傳它的遠端 frame（原本是沒有）；`content_document` 照樣是空的。
- 文件 discard 時不再走訪它的 `<iframe>` 找遠端的 window：遠端的 frame 在樹裡，跟著 `detach_frame` 一起走。沒有 frame 顯示的文件（只有直接建文件的測試有）discard 時，它的 iframe 的遠端 window 不會被 detach。
- local root 導覽時不再把新的 window 搬到舊的在遠端 parent 底下的位置：位置是 frame 的，frame 沒有換。

**跑過的**：`cargo test -p dom -p dom_api -p style -p dom_js -p dom_wasm -p renderer -p shell`（2a 的程式寫完時；之後只加了 `dom` 的測試，再跑了 `cargo test -p dom`）。

**量測**：`bench.py calls` 在 2a 開始時跑了一次當基準（`firstChild` 137、`nodeType` 109、`getAttribute` 374、`setAttribute` 872、`appendChild` 1331、`createElement` 1289、`addEventListener` 640、`dispatchEvent` 3448 個指令）。它在編的時候 `dom` 已經開始改，不保證是乾淨的 1b；2b 做完比的時候有差的話，用 worktree 重編一份再比。

### 2b. engine 的表、page 的 main frame（2026-12-03，Linux x86_64）

分三輪做，每一輪編過、`dom_js`、`renderer`、`shell` 的測試通過才做下一輪：

1. `dom_js` 的 local frame 記錄拿掉 `local_root`、`page`、`parent`、`owner`、`document_id`（留著 realm 的文件：frame 在兩份文件之間時 engine 還要它），讀的地方改問 `dom`（新的 `frame_tree.rs`）；拿掉記錄的幾條路（local root 換文件、子 frame 導覽、`<iframe>` 拿掉、換到別的 process、local root 銷毀）改成照 `dom` 的 detach 清單，local 的和 proxy 的一起。engine 自己走樹的 `clear_children`、`remove_below`、`remove_descendants`、`remove_remote_children_of`、`tell_removed` 拿掉。
2. proxy 的記錄拿掉 `page`、`local_root`、`parent`、`owner`、`owner_id`、`is_main_frame`，加上 frame 的編號；local root 的記錄拿掉 `page`、`is_main_frame`。`dom` 的 `Page` 加 main frame 的指標（`page_main_frame`、`set_page_main_frame`、`frame_is_main_frame`）。
3. 三張表從 `Vec` 線性找改成 `BTreeMap<FrameId, _>`。

local root 的記錄留著 `remote_parent` 和 `replaces`（Browser 說的、第一份文件 commit 時才用的 token）：frame 在 commit 之前不在遠端 parent 的小孩裡（Blink 的 provisional frame 也不在），所以還不能是樹的一部分。

**`ScriptHost` 的兩個函式換了參數**：`discard_child(parent, gone)`（原本是離開的文件和清單）、`discard_remote_child(parent, frame)`（原本是 `<iframe>`）。frame 離開樹之後 `dom` 答不出它原本在哪個 local root 底下，engine 也不再記，所以 `dom_api` 在 detach 之前記下 parent 的編號一起給。

**新的測試**：

- `dom` 的 `frame_tree::a_pages_main_frame_is_the_one_its_host_says`、`a_frame_in_the_remote_main_frames_place_is_the_main_frame`。
- `dom_js` 的 `remote_frame::a_pages_first_local_root_is_its_main_frame_until_told_otherwise`、`a_local_root_in_the_main_proxys_place_is_the_main_frame`、`a_proxy_goes_with_the_proxies_below_it`。

- 第一次 mutation 漏掉之後補的：`dom_js` 的 `frame_tree.rs` 裡的單元測試 `where_a_frame_is_stops_at_the_frames_of_other_processes`（不用 V8，直接在 `dom` 上排一棵有遠端 frame 的樹，問 engine 用的那幾個查詢）、`remote_frame::a_local_roots_frames_and_proxies_go_with_it`；`window_open::a_popups_first_document_of_its_openers_origin_keeps_its_window` 多查沿用 window 時舊的子 frame 的記錄不在了。

**跟著改的測試**（設定給了 Browser 不會給的東西：一個 page 兩個 main frame，或小孩和 parent 不同 page）：

- `dom_js` 的 `remote_frame::subframe_local_root_is_distinct_from_main_frame`：parent 的 proxy 原本標成 main frame，同一個 page 又有 local 的 main frame；改成不是 main frame。
- `remote_frame::create_update_crash_delete_and_close_page_for_remote_frames`：第二個 proxy 原本是第一個的小孩卻在另一個 page；改成另一個 page 的 main frame。
- `remote_opener` 的 `between_two_windows`：兩個最上層的 proxy 原本在同一個 page；各給一個 page。

**mutation test**（`mutations-stage2b.toml`，49 條）：全部抓到。

- 第一次漏 10 條：`frame_tree.rs` 的查詢分不出 local 和遠端的 5 條（遠端的 parent 當成 local 的、跟著 frame 走的清單走進遠端 frame 底下或只有自己、遠端的 frame 有 local root、proxy 的 embedder 回它的 parent 而不是 local root）、local root 換文件時 client 聽到不是直接小孩的 proxy、local root 銷毀時 proxy 和子 frame 的記錄留著（各一條）、被取代的 proxy 底下的記錄留著、沿用 window 時舊的子 frame 的記錄留著。前五條在只有一層 frame 的測試裡看不出來，補了上面的測試之後都抓到。
- 記錄留著的那幾條原本看不出來，是因為 `remote_frame_info` 在 frame 離開樹之後就回沒有，不管記錄還在不在；新的測試改用 `delete_remote_frame` 的回傳值和 `all_frames` 看。
- 照 2a 的做法在 `systemd-run` 的記憶體限制裡逐條跑（這次沒有哪一條吃光記憶體）；`dom` 的 mutant 每條約 4 分鐘（`dom`、`dom_api`、`dom_js` 都要重編），整份約一個半小時。

**和原本不同的地方**：

- 一個 page 只有一個 main frame（原本每個 local root、每個 proxy 各有一個旗標，可以同時好幾個是）。要取代 main frame 的 proxy 的 local root，在第一份文件 commit 之前 page 的 main frame 還是那個 proxy（Blink 的 `Page::MainFrame` 在 swap 時才換）；engine 的 `is_main_frame` 對這個 local root 照樣回是（看它要取代的 proxy），和原本一樣。
- 新的 local root 只有在它的 page 還沒有 main frame 時當成 main frame（原本每個都預設是，到 `configure_local_root` 為止）。script 開的 page 的 local root 不經過 `configure_local_root`，靠這一條。
- proxy 離開樹時（Browser 刪掉、page 關了、被 local root 取代、`<iframe>` 的文件回到這個 process），底下的 proxy 的記錄一起拿掉；原本留著等 Browser 一個一個刪。`delete_remote_frame` 對已經跟著走的回 false。
- `close_page` 把 page 的 proxy 的 frame 從 `dom` 的樹拿掉（原本只丟 engine 的記錄，`dom` 的 frame 一直留著）。
- 同一個 token 的 proxy 再被告知一次時，它的 page 和 parent 不變（原本改 engine 記錄裡的，`dom` 那一側不變，兩邊對不上）；名字、origin、是不是 main frame 照新的。
- 子 frame 導覽時，舊文件底下的 frame 在建新的 realm 之前就離開 `dom` 的樹（`discard_descendants`，Blink 的 `FrameLoader::DetachChildren` 也在 commit 之前）；2a 是在 `set_frame_document` 時。中間沒有 script 跑。
- `RemoteFrameInfo` 的 `parent` 從樹推回來：Browser 說 parent 是這個 process 的 frame、卻不是經過 `<iframe>` 換過去的 proxy（`create_remote_frame` 只把遠端 parent 的接上），回報沒有 parent。Browser 不會這樣給。
- engine 的表照 frame 的編號排（原本照第一次有 realm 的先後）：`ScriptEngine::all_frames` 本來就排過，其餘只在找東西時走。

**跑過的**：`cargo test --workspace`（60 個 binary，沒有失敗）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/sanity.py` 七項。最後那一處 `front.rs` 的修改（下面）之後再跑了 `cargo test -p dom_js -p shell` 和 `dom_js` 的 clippy。

**量測**（已決定的事項第 19 條說階段 2 做完量一次）：`bench.py calls`，和乾淨的 2a（另開 worktree 重編，量完拿掉）比。

| 成員 | 2a | 2b | 差 |
| --- | ---: | ---: | ---: |
| `firstChild` | 141 | 134 | -7 |
| `nodeType` | 114 | 105 | -10 |
| `getAttribute` | 378 | 374 | -4 |
| `setAttribute` | 872 | 869 | -4 |
| `appendChild` | 1335 | 1330 | -4 |
| `createElement` | 1293 | 1289 | -4 |
| `addEventListener` | 676 | 640 | -36 |
| `dispatchEvent` | 3451 | 3448 | -4 |
| `classList (first)` | 2468 | 2482 | +13 |
| `nextSibling (first)` | 1877 | 1907 | +30 |
| `list[i] (first)` | 2302 | 2330 | +28 |
| `list[0]` | 434 | 449 | +15 |
| `0 in list` | 442 | 442 | 0 |

- 每次呼叫都走的路沒有變慢（差距在量測的起伏裡，`list[0]` 的 +15 也是：兩次量之間它在 434 到 460 之間跳）。
- 第一次替物件建 wrapper 的三項多 13 到 30 個指令（約 1%）：這條路要找物件的文件的 frame 的 realm（`front.rs` 的 `context_of`），原本在 engine 只有一筆的 `Vec` 裡比文件的編號，現在問 `dom` 的樹再查表。第一次量是 +72 到 +94：原因是先拿文件的編號、再開一次 `Dom::read` 用編號找回文件；改成在同一次 read 裡直接問樹之後剩下這些。
- 照第 19 條，這個差距不到要在 `Frame` 上加 engine 的 word 當快取的程度（冷的路、約 1%）：沒有加。
- 2a 開始時留的那份基準（上一節）不乾淨，沒有用它。


### 3a. frame 的 token 和複製來的狀態在 `dom` 的 `Frame`（2026-12-03，Linux x86_64）

已決定的事項第 20 條。

- `dom` 的 `Frame` 加三個欄位：Browser 認它用的 token、DevTools 的 token（都是 `Option<[u8; 16]>`，host 說了才有）、遠端 frame 複製來的 sandbox flags（`u32`）。`frame_token`、`frame_devtools_token`、`set_frame_tokens`、`frame_of_token(token, remote)`、`frame_replicated_sandbox`、`set_frame_replicated_sandbox`。`RemoteWindow` 自己的 token 拿掉，`remote_window_token` 經過 frame 讀、回 `Option`；`set_remote_window_token` 拿掉（沒有產品的程式用）。
- `dom_js` 的 local frame 記錄拿掉 `token`、`devtools_token`，local root 的記錄拿掉 `local_token`、`devtools_token`，proxy 的記錄拿掉 `token`、`devtools_token`、`replication`、`window`（剩 `surface_id`、`crashed`）。讀的地方改問 `dom`（`frame_tree.rs` 的 `token`、`remote_token`、`frame_token`、`devtools_token`、`of_token`、`remote_of_token`、`remote_window`、`children_tokens`）。
- `dom_api` 的 `RemoteFrameInfo` 拿掉 `replication`。

**`ScriptHost` 的兩個函式多一個參數**：`discard_child(parent, token, gone)`、`discard_remote_child(parent, frame, token)`。frame 離開樹之後用編號找不到它，token 也就讀不到；`dom_api` 在 detach 之前讀好一起給，engine 用它告訴 Browser。engine 自己 detach 的幾條路（local root 換文件、子 frame 導覽）一樣在 detach 之前讀直接小孩的 token（`children_tokens`）。

**和原本不同的地方**：

- 遠端 window 的 frame 不在之後它沒有 token：對它的導覽、`close()`／`focus()` 的請求、`postMessage` 不送出（原本帶著舊的 token 送給 Browser，Browser 找不到就丟）；WebDriver 序列化這種 window 時給全零的 token（Browser 一樣找不到）。
- 被 local root 取代的 proxy 的記錄留到它的 frame 離開樹（`replace_remote_frame` 的清單）才拿掉；原本在取走 `replaces` 時先拿掉記錄，frame 還在樹裡。
- `Frames::remote(token)` 只問樹；遠端的 frame 在樹裡就有記錄，不另外檢查。
- frame 換文件時 token 不用搬（原本每次 commit 從舊的記錄抄到新的）。

**新的測試**：

- `dom` 的 `frame_tree::a_frame_is_known_by_what_its_host_says`、`nothing_is_asked_of_a_remote_window_without_its_frame`。
- `dom_js` 的 `remote_frame::a_proxy_told_of_again_takes_what_the_browser_says_now`、`remote_message::a_message_to_a_remote_window_without_its_frame_goes_nowhere`。

**跟著改的測試**：`dom` 的 `frames::a_remote_windows_children_are_in_the_order_they_are_put` 原本用 `set_remote_window_token` 換一個 window 的 token，拿掉那一步；`dom_js` 的 `remote_frame::create_update_crash_delete_and_close_page_for_remote_frames` 原本從 `RemoteFrameInfo` 讀複製的狀態，改從 `dom` 讀（window 的名字和 origin、frame 的 sandbox flags）；兩個 swap 的測試多查 proxy 的 sandbox flags。

**mutation test**（`mutations-stage3a.toml`，32 條）：全部抓到。

- 第一次 35 條漏 9 條。補測試的 6 條：三種 proxy（`<iframe>` 換過去的、main frame 換過去的、再被告知一次的）的 sandbox flags 沒記、再被告知的 proxy 的 DevTools token 沒更新、它的 crash 沒清掉、對沒有 frame 的遠端 window 的訊息照送。
- 刪掉分支的 3 條：`take_gone` 只告訴 client「記錄真的被拿掉的」直接小孩（直接小孩是 detach 之前讀的、一定在清單裡，分支沒有別的結果）；`Frames::remote` 檢查記錄在不在、commit 時先拿掉被取代的 proxy 的記錄（兩條是同一件事：拿掉之後記錄跟著 frame 走，就沒有「frame 在樹裡、記錄不在」的時候）。
- 照之前的做法在 `systemd-run` 的記憶體限制裡逐條跑。

**跑過的**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/sanity.py` 七項、`cargo test --workspace`。workspace 的測試跑了五次：三次全過，兩次各有一個失敗，單獨重跑都過——`shell` 的 `script::an_idle_deadline_is_the_callbacks`（已知偶發）和 `browser` 的 `site_per_process::webdriver_places_through_each_frame_around`（跨 process 的 `<iframe>` 的大小讀到 0×0；單獨跑 12 次、`site_per_process` 整組跑 25 次都沒有再出現）。另外單跑 `browser` 的 binary 8 次裡有一次 `dom_storage::a_pages_local_storage_lasts_in_the_profiles_folder` 失敗。後兩個沒有和這一段之前的 commit 比過失敗率。`bench.py calls` 沒有量：這一段沒有動到每次呼叫 DOM 會走的路。

### 3b. 表在 `dom_api`，`dom_wasm` 也用（2026-12-03，Linux x86_64）

已決定的事項第 21、22 條。

- `dom_js` 的 `frames.rs` 裡的三張表和它們的方法、`frame_tree.rs` 搬到 `dom_api`（`frames.rs`、`frame_tree`）。`Frames<E: FrameEngine>`：`E::Frame` 跟著每個 frame 的記錄，`E::Root` 跟著每個 local root 的。`dom_js` 填 `Realm`（`context`、`modules`）和 `RootRealms`（inspector 的 context group），`dom_wasm` 兩個都是 `()`。
- V8 專屬而原本在表上的東西留在 `dom_js`：context group 和 opaque origin 的計數器移到 `State`；`root_of_context_group`、`context_group_of` 變成 `frames.rs` 的函式；「realm 沒換時 module map 留著」由 `set_frame` 做（共用的 `Frames::set` 把舊記錄的 engine 部分還回來）。
- `dom_wasm` 的 `WasmRoot` 拿掉：local root 的 host 資料和 frame 的記錄（文件、loader、導覽）用 `Frames`，token 在 `dom` 的 frame 上，page 從樹讀。
- 建 local root 的 frame 是共用的 `frame_tree::new_root_frame`。

**和原本不同的地方**（都在 `dom_wasm`）：

- page 的第一個 wasm local root 是 page 的 main frame（原本 `dom_wasm` 不設）。
- 還沒有 window 的 local root 沒有 frame 的記錄（原本同一筆記錄、文件是空的）：`all_frames` 等照樣不含它。
- title 的回報走共用的 `Frames::tell_title`：只對 page 的 main frame。`configure_local_root`、`is_main_frame_root` 仍是預設的空實作（階段 4），所以每個 wasm local root 目前都還是它的 page 的第一個 frame 時才回報；一個 page 有兩個 wasm local root 的情況現在沒有。
- 送圖片和 script 的請求時「這份文件是不是別的 frame 的」改成比全部 frame 的文件（原本先扣掉自己的；自己的在前一個條件就過了，結果一樣）。

**新的測試**：`dom_js` 的 `frames::tests::a_frames_context_group_is_its_local_roots`（不用 V8）、`dom_wasm` 的 `engine::a_local_root_is_a_frame_with_its_window_and_goes_with_its_page`。

**mutation test**（`mutations-stage3b.toml`，14 條）：全部抓到。

- 第一次 18 條、只跑 `dom_api`、`dom_js`、`dom_wasm` 的測試，漏 9 條；加上 `renderer`、`shell` 重跑那 9 條，還是漏 8 條（wasm 文件的 title 沒回報只有 `shell` 的測試看得出來，所以清單的命令加上 `shell`，略過它那個偶發的 idle 測試）。
- 補測試的 4 條：context group 找錯 local root、子 frame 沒有 context group、wasm 的 page 關掉時別的 page 的 local root 也走、還沒有 window 的 wasm local root 算成 frame。前兩條的邏輯是搬過來的，原本就沒有測試。
- 刪掉分支的 1 條：上面「送圖片和 script 的請求」那一處。
- 沒補、記進 `docs/test-gaps.md` 的 3 條（都是原本就有、沒有測試守著的行為，這一段只搬了位置）：module map 留不留的兩個方向、wasm 的 local root 換 window 時滑鼠狀態重設。從清單拿掉。

**跑過的**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/sanity.py` 七項、`cargo test --workspace`（60 個 binary，沒有失敗）。中途單跑 `shell` 的測試時那個偶發的 idle 測試失敗過一次，重跑就過。`bench.py calls` 沒有量：表只是換了 crate，每次呼叫 DOM 走的 `context_of` 沒有變。

### 3c-1. 沒有 V8 的操作在 `dom_api`（2026-12-04，Linux x86_64）

已決定的事項第 23、25 條。

- `dom_api` 的 `frame_ops.rs`：不需要 engine 的操作是 `Frames` 的方法（`navigate`、`frame_policy_changed`、`discard_remote_child`、`delete_remote_frame`、`window_of_token`、`retarget_openers`、`set_frame_opener`、`clear_openers_to`、`did_focus_frame`、`notify_user_activation`、`focus_remote_frame`），收 `&Dom` 或 `&mut Dom`；`navigate_child` 要現在的 JS stack，是收 `H: ScriptHost` 的函式。`WindowRoot` 一起搬過來。
- `ScriptHost` 和 `ScriptFront` 多了 `Engine`（engine 在記錄裡自己的型別）、`with_frames`（給表和 `Dom`，closure 的形式，和 `read`、`mutate` 一樣）、`script_stack`（預設沒有）。
- 七個 hook 從 `ScriptHost` 拿掉（`navigate`、`navigate_child`、`frame_policy_changed`、`discard_remote_child`、`did_focus_frame`、`focus_remote_frame`、`notify_user_activation`；後三個 `ScriptFront` 也有，一起拿掉）：`frame.rs`、`history.rs`、`focus.rs`、`input.rs` 直接呼叫共用的操作。
- `dom_js`：這些函式刪掉，`Host` 和 `InfoFront` 實作 `with_frames`。
- `dom_wasm`：`Host` 的 `navigate`、`did_focus_frame` 刪掉。guest 的一輪借 DOM 時連 frame 的記錄一起借（`WasmDom::lend_page` 多一個參數，和 layouts 一樣換進 thread-local），`WasmFront` 才拿得到表。

**第 23 條改過一次**：先選另一個 trait `FrameHost`，照著做了一半（`navigate_child` 收 `H: FrameHost`、hook 留著由各 engine 轉呼叫），查呼叫的地方時發現 hook 拿不掉，和使用者討論後改成放在 `ScriptHost` 上，理由在第 23 條。

**和原訂不同**：`discard_child`、`discard_descendants` 沒有在這一段搬，它們要呼叫 frame 走了的收尾（有 V8 的步驟），跟著 3c-2。

**和原本不同的行為**：

- `dom_wasm` 的 guest 在自己的呼叫裡 `focus()`、觸發 user activation，host 現在聽得到（原本 `ScriptFront` 的那三個 hook 在 `WasmFront` 是預設的空實作）。
- `dom_wasm` 的導覽走共用的 `Frames::navigate`：發起的文件沒有 frame 時不送（原本不看發起者）；是不是頂層看 page 的 main frame（原本一律當頂層）。現在每個 wasm local root 都是它的 page 的 main frame，結果一樣。
- V8 的成員呼叫（`FrontHost`）走到 `navigate`、`navigate_child`、`frame_policy_changed`、`discard_remote_child` 時，原本是 `ScriptHost` 預設的空實作，現在會做。`dom_js` 的測試沒有因此改變結果。

**新的測試**（都在 `dom_api`，不用 V8）：`frame_ops` 的五個（遠端 frame 走了它的 local root 標成 changed、proxy 的 opener 跟著 window 換和清、user activation 告訴 host、host 接下的導覽記在 frame 上而 main frame 不算 navigating 的子 frame、iframe 的導覽只在 host 要的時候帶 stack 且 `javascript:` 的在這裡 commit）。`focus::focused_frame_three_state_remote_and_elsewhere` 原本看測試 host 的 hook，改成在測試的表裡放一個記下 token 的 `FrameClient`。`frame_ops::a_key_pressed_tells_the_host_of_the_activation` 是 mutation test 之後補的。

**mutation test**（`mutations-stage3c1.toml`，30 條；跑 `dom_api`、`dom_js`、`dom_wasm` 的測試）：全部抓到。

- 還在用 `FrameHost` 的那一版跑過一次（23 條），漏 12 條：這些操作當時只有 `dom_js` 的測試走得到，`dom_api` 自己測不了。改成 `ScriptHost` 給表之後補了 `frame_ops` 的五個測試，清單加上呼叫端的七條和 `dom_wasm` 借表的兩條，重跑漏 1 條（使用者輸入的 activation 沒有告訴 host），補了按鍵的測試後抓到。

**跑過的**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/sanity.py` 七項、`cargo test --workspace`（60 個 binary，沒有失敗）。`bench.py calls` 沒有量：`with_frames` 只在 focus、輸入、導覽和 iframe 的路上呼叫，不在每次呼叫 DOM 會走的路上。

### 3c-2. frame 走了的收尾和遠端 frame 在 `dom_api`（2026-12-04，Linux x86_64）

已決定的事項第 24、26 條。

- `dom_api` 的 `frame_ops.rs` 多了收 `H: ScriptHost` 的 `unload_child`、`frames_gone`、`discard_child`、`discard_descendants`、`create_remote_frame`、`swap_local_to_remote`，和 `replicated_origin`。
- `ScriptHost` 多了六個 engine 的步驟（都有預設）：`terminate_workers`、`realms_gone`、`unload_frame_document`（預設在 host 自己的 realm 裡 unload）、`child_view_removed`、`window_leaving`、`make_remote_window_proxy`。`ScriptFront` 不用加：iframe 的增刪只從 engine 帶 scope 的 host 走到（`update_elements`），Browser 要求的操作也是。
- `ScriptHost` 的 `unload_child`、`discard_child` 兩個 hook 拿掉，`frame.rs` 直接呼叫共用的操作。
- `dom_js`：六個 hook 的實作在 `frames.rs`（`unload_frame_document`、`realms_gone`、`window_leaving`、`make_remote_window_proxy`）和 `listeners.rs`；`terminate_workers`、`reset_detached_tokens` 留著，local root 走的那幾條路也用。
- `dom_wasm`：沒有子 frame 和 proxy，全部用預設。

**V8 那幾步的先後，搬之前和之後**：

`frames_gone`（`discard_child`、`discard_descendants`、`swap_local_to_remote` 都經過它）：

| 步驟 | 之前 | 之後 |
| --- | --- | --- |
| 記錄從表拿掉（`take_gone`，直接的小孩告訴 Browser） | 1 | 1 |
| 終止文件的 worker | 2 | 2（hook） |
| 清掉指向它們的 opener | 3 | 3 |
| 告訴 load sink | 4 | 4 |
| 重設每個 realm 的 security token | 5 | 5（hook `realms_gone` 裡） |
| 告訴 inspector 每個 realm 沒了 | 6 | 6（同一個 hook） |
| 子 frame 的 view 從 layout 拿掉（只有 `discard_child`） | 7 | 7（hook） |

`unload_frame`：計數加一、在 frame 的 realm 裡 unload（初始 `about:blank` 和已丟掉的不跑）、它裡面的 frame 照建立的順序、計數減一。沒有變；「進入 realm」是 hook `unload_frame_document`，context 在 hook 裡才查（之前在計數加一之前就取出，中間沒有會換掉它的事）。

`swap_local_to_remote`：

| 步驟 | 之前 | 之後 |
| --- | --- | --- |
| unload | 1 | 1 |
| 重新確認 frame、local root、owner 還在 | 2 | 2 |
| 告訴舊 realm 文件要離開（`window_properties::detached`） | 3 | 3（hook `window_leaving`） |
| 從舊 realm 取 global proxy | 4 | **8**（hook `make_remote_window_proxy` 裡） |
| frame 從樹上拆掉 | 5 | 4 |
| `frames_gone`（不告訴 Browser） | 6 | 5 |
| 建遠端 window、設 token 和 sandbox | 7 | 6 |
| view 從 layout 拿掉 | 8 | 7 |
| 把 proxy 接到遠端 window | 9 | 8 |
| proxy 的記錄進表 | 10 | 9 |
| local root 標成 changed | 10 | 5（`take_gone` 拿掉記錄時就標了；最後再標一次的那行是多餘的，刪掉） |

唯一不同是取 global proxy 的時機（第 26 條）：被拿掉的那筆記錄由 `frames_gone` 回傳、留到最後，它的 realm 交給 hook。

`create_remote_frame`：建 window、設 token、建 global proxy、記錄進表。沒有變。

**新的測試**（`dom_api` 的 `frame_ops`，測試的 host 記下 hook 被呼叫的順序）：子 frame 的文件在它的 realm 裡 unload 而初始的不跑、子 frame 跟 iframe 走了記錄拿掉並告訴 Browser、文件導覽時裡面的 frame 走、proxy 只建一次而再告知時換名字和 origin、子 frame 換成 proxy 的整個順序和結果。子 frame 的文件 unload 連同它裡面的 frame、load sink 被告知、iframe 從文件拿掉走完整條路（`a_removed_iframes_frames_unload_then_go`，mutation test 之後補的）。`dom_js` 的 swap 測試多了一句：離開的文件的 function 還是用名字找得到它的元素。

**mutation test**（`mutations-stage3c2.toml`，37 條；跑 `dom_api`、`dom_js`、`dom_wasm` 的測試）：全部抓到。

- 第一次 39 條漏 6 條。補測試的 4 條：unload 時裡面的 frame 沒跟著 unload、frame 走了沒告訴 load sink、iframe 拿掉時文件沒 unload（這三條同一個測試）、文件離開 realm 之後它的 function 用名字找不到元素。重跑都抓到。
- 刪掉的 1 條：swap 最後把 local root 標成 changed，上表那行多餘的。
- 沒補、記進 `docs/test-gaps.md` 的 1 條：子 frame 的 unload 改在呼叫者的 realm 裡跑。搬之前就沒有測試守。從清單拿掉。

**跑過的**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/sanity.py` 七項、`cargo test --workspace`（60 個 binary）。第一次跑在 `browser` 的 `site_per_process::webdriver_places_through_each_frame_around` 失敗（位置對、大小 0×0，「收尾時要回來看的」記的那個），用 `--no-fail-fast` 重跑整個 workspace 沒有失敗。`bench.py calls` 沒有量：這一段的操作只在 frame 增刪時跑。

### 3c-3. 建 realm 的操作在 `dom_api`（2026-12-04，Linux x86_64）

已決定的事項第 24 到 28 條。

- `dom_api` 的 `frame_ops.rs` 多了收 `H: ScriptHost` 的 `create_child`、`open_window`、`swap_remote_to_local`，和 `RealmOrigin`（新 realm 對 engine 自己的檢查來說是誰的：新的 opaque、不共用、和某個 frame 的相同；三個操作都照 sandbox 和 `document.domain` 用同一個規則決定）。
- `ScriptHost` 多了六個 engine 的步驟（都有預設）：`script_on_stack`、`new_root_realms`、`create_window_realm`、`set_realm_origin`、`realm_made`、`child_view_created`。`window.open` 用到的四個（`new_root_realms`、`create_window_realm`、`set_realm_origin`、`realm_made`）`ScriptFront` 上也有，`FrontHost` 轉過去（第 28 條）。
- `ScriptHost` 的 `create_child_window`、`open_window` 和 `ScriptFront` 的 `open_window` 拿掉，`frame.rs` 直接呼叫共用的操作。frame 的 hook 只剩送訊息給遠端 window 的 `navigate_remote`、`ask_remote_window`。
- `dom_js`：`frames.rs` 的 `create_child`、`open_window`、`swap_remote_to_local` 刪掉，換成 `script_on_stack`、`new_root_realms`、`create_realm`、`set_realm_origin`、`realm_made`、`child_view_created`；`listeners.rs` 的 `Host` 六個都實作，`info_front.rs` 的 front 實作 `window.open` 用到的四個。
- `dom_wasm`：全部用預設（不建子 window，沒有 host 可以問 `window.open`）。

**V8 那幾步的先後，搬之前和之後**（「之後」欄寫 hook 的是只有 engine 做得到的步驟）：

`create_child`：

| 步驟 | 之前 | 之後 |
| --- | --- | --- |
| 找 parent 的 frame、local root | 1 | 1 |
| 有沒有 script 在 stack 上 | 2 | 2（hook `script_on_stack`） |
| 讀建立者的 cross-origin isolated | 3 | 3 |
| 建 realm；window 和文件在這裡建出來 | 4 | 4（hook `create_window_realm`） |
| 算 sandbox、是不是 opaque、parent 有沒有設 `document.domain` | 5 | 5 |
| 設 realm 的 security token | 6 | 6（hook `set_realm_origin`） |
| 在樹上建 frame、產生 token | 7 | 7 |
| DevTools 要的話取 JS stack | 8 | 8（hook `script_stack`） |
| 告訴 Browser（`child_frame_created`） | 9 | 9 |
| 告訴 inspector 新 realm（origin 用 parent 文件的） | 10 | 10（hook `realm_made`） |
| 設文件的初始狀態 | 11 | 11 |
| token 寫到 frame、記錄進表、local root 標成 changed | 12 | 12 |
| 告訴 local root 的 layout 多了子 frame 的 view | 13 | 13（hook `child_view_created`） |

`open_window`：

| 步驟 | 之前 | 之後 |
| --- | --- | --- |
| 找 opener 的 frame、問 Browser | 1 | 1 |
| 建 page、root frame、token 寫到 frame | 2 | 2 |
| 取新的 inspector context group | 3 | 3（hook `new_root_realms`） |
| local root 的記錄進表，帶著 host 給的 client | 4 | 4 |
| 讀 opener 的 cross-origin isolated、建 realm | 5 | 5（hook `create_window_realm`） |
| 算 sandbox、設 security token | 6 | 6（hook `set_realm_origin`） |
| 進入新 realm：告訴 inspector、web test 時裝 test runner | 7 | 7（hook `realm_made`） |
| 文件接到 frame、設初始狀態、opener、名字、loader | 8 | 8 |
| 記錄進表 | 9 | 9 |

`swap_remote_to_local`：

| 步驟 | 之前 | 之後 |
| --- | --- | --- |
| 找遠端 frame、owner；owner 不在文件裡就拆掉遠端 frame 結束 | 1 | 1 |
| 找 parent 的 frame、local root | 2 | 2 |
| 從遠端 window 取 global proxy | 3 | **5**（hook `create_window_realm` 裡） |
| 讀複製來的名字 | 3 | 3 |
| 拆掉遠端 frame | 4 | 4 |
| 建 realm（用那個 proxy） | 5 | 5（同一個 hook） |
| 算 sandbox、設 security token | 6 | 6（hook `set_realm_origin`） |
| 在樹上建 frame | 7 | 7 |
| 告訴 inspector 新 realm | 8 | 8（hook `realm_made`） |
| 設文件的初始狀態、填 `about:blank` 的內容、文件接到 frame | 9 | 9 |
| token 寫到 frame、記錄進表、local root 標成 changed | 10 | 10 |
| 告訴 layout 多了子 frame 的 view | 11 | 11（hook `child_view_created`） |

和搬之前不同的只有一處：`swap_remote_to_local` 取 global proxy 從拆掉遠端 frame 之前移到之後（第 26 條：握著遠端的 window，拆 frame 不動它的 wrapper）。另外兩件沒有先後意義的小事：realm 的 context 存成 `Global`、取它的文件，原本在設 token 之後，現在在建 realm 的 hook 裡；inspector 的 context group 原本在最前面查好，現在在 `realm_made` 裡查（中間沒有會換掉它的事）。

**看到、沒動的**：`open_window` 告訴 inspector 新 realm 時，origin 讀的是新文件自己的，那時文件還沒設成跟 opener 同 origin。搬之前就是這樣，行為照舊；是不是該報 opener 的還沒查。

**新的測試**（`dom_api` 的 `frame_ops`，七個；測試的 host 的 `create_window_realm` 只建文件和 window，並記下 hook 被呼叫的順序，frame 的 host 被告知有新子 frame 也記在同一串裡）：子 frame 照上表的順序建、Browser 在 inspector 之前被告知、文件的初始狀態和記錄；script 建的帶 stack（DevTools 要才帶）、sandbox 和 parent 的 `document.domain` 決定 realm 是誰的、告訴 Browser 的是 iframe 自己的 sandbox 而文件的是兩者合起來；沒有 frame 顯示的文件裡的 iframe 不建、放進文件的 iframe 經過 `update_elements` 建出來並填好；`window.open` 被擋或開在別處時什麼都不建、開在這裡時照上表的順序建出同一個 group 的 page 和 local root；opener 的 sandbox 要會傳給它開的 window 才套用；proxy 換回 frame 照上表的順序、名字和 token、文件填好並顯示；iframe 不在文件裡的 proxy 只拆掉。

**mutation test 之後改的**：

- 刪掉多餘的判斷：三個操作設文件的 origin agent cluster 時的 `opaque ||`（`dom` 的 `document_origin_agent_cluster` 對 opaque 的文件本來就回 true），和 `create_child`、`swap_remote_to_local` 設 origin source 前的 `if !opaque`（`dom` 的 `origin_document` 碰到 opaque 的文件就停，不讀它的 source；`open_window` 原本就沒有這個判斷，現在三個一樣）。
- 補的測試：`dom_api` 的 `a_proxy_swapped_for_a_child_hands_its_window_on` 多查 parent 文件的 sandbox 也算進去、文件的 origin 是 parent 的而不是它網址的；`dom_js` 的 `window_open::a_window_opened_has_an_inspector_group_of_its_own`（每個開出來的 window 有自己的 context group、子 frame 的 realm 也報給 inspector、沒指定 realm 的命令在它自己的 realm 跑）和 `window_open::a_window_openeds_realm_sees_its_openers_script_on_the_stack`（從成員呼叫那條路進來的 `window.open` 也設了 security token：opener 的 script 在新 window 裡建的 iframe 算 script 建的；token 不同時 V8 不給看別的 realm 的 stack）。
- 等價的一條記在 `docs/test-gaps.md`：opaque 的 realm 給新的 token 和用 V8 預設的 token 沒有差別。

**mutation test**（`mutations-stage3c3.toml`，82 條；跑 `dom_api`、`dom_js`、`dom_wasm` 的測試，`dom_api` 的 mutant 先只跑 `dom_api` 的測試）：全部抓到。第一輪 87 條漏掉 12 條（上面三項處理掉），另一條是 mutant 自己編不過，改寫了。上面的刪改之後只重跑定義變了的和之前沒抓到的 13 條，其餘 69 條是刪改之前抓到的。

**跑過的**：`cargo test --workspace`（60 組全過）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/sanity.py` 七項。

### 4a. 只讀寫表和 `dom` 的 `ScriptEngine` 方法（2026-12-04，Linux x86_64）

已決定的事項第 30 到 32 條。

- `ScriptEngine` 的 22 個方法沒有預設值了：`configure_local_root`、`is_main_frame_root`、`delete_remote_frame`、`update_replication_state`、`child_frame_crashed`、`set_remote_frame_surface`、`remote_frames_of_local_root`、`remote_frame_info`、`remote_frame_of_owner`、`set_opened_by_script`、`set_remote_page_state`、`set_frame_opener`、`frame_token`、`frame_devtools_token`、`frame_of_token`、`frame_of_document`、`frame_parent`、`child_frames`、`local_root_take_frames_changed`、`local_root_set_frame_client`、`local_root_document`、`set_frame_name`。
- 夾在 V8 轉呼叫裡的邏輯推進 `dom_api`：`Frames::update_replication_state` 連 proxy 的 window 的名字和 origin 一起設、回有沒有這個 proxy；新的 `Frames::set_opened_by_script`、`set_remote_page_state`、`document`、`set_frame_name`、`take_changed`、`set_client`，和 `frame_tree::local_parent_and_owner`。`dom_js` 的這 8 個方法各剩一行。
- `dom_wasm` 補上原本靜靜用預設值的 17 個，都是一行轉給 `Frames`；`local_root_set_frame_client` 和 `root_document` 改用共用的。
- renderer 測試的 `StubEngine` 補上 10 個（回空的）。

**行為的變化**（只有 wasm）：`configure_local_root` 現在有作用，所以不是 main frame 的 wasm local root（JS 文件的 iframe 裡的 wasm 文件）不再把它的 title 報成分頁的；`local_root_document`、`set_frame_name`、`set_opened_by_script`、`local_root_take_frames_changed` 原本回空的或什麼都不做，現在和 V8 一樣。V8 的行為沒有變。

**還驗不到的**：wasm 的遠端 frame 那 9 個方法（`delete_remote_frame`、`update_replication_state`、`child_frame_crashed`、`set_remote_frame_surface`、`remote_frames_of_local_root`、`remote_frame_info`、`remote_frame_of_owner`、`set_frame_opener`、`set_remote_page_state`）已經轉給 `Frames`，但 wasm 的 engine 還不能建遠端 frame（4b），所以 `dom_wasm` 的測試和 mutation 留到 4b；`Frames` 的那一側有 `dom_api` 的測試。

**新的測試**：`dom_api` 的 `frame_ops::what_the_browser_tells_of_a_proxy_is_its_windows`、`what_the_browser_tells_of_a_frame_here_is_its_windows`；`dom_wasm` 的 `engine::a_local_root_is_the_main_frame_only_as_the_browser_says`、`what_the_browser_tells_of_a_local_root_is_its_windows`。

**mutation test**（`mutations-stage4a.toml`，30 條；每個 mutant 先跑它自己那個 crate 的測試，沒抓到再跑 `dom_api`、`dom_js`、`dom_wasm` 的）：全部抓到。第一輪漏一條（V8 的 `set_opened_by_script` 整個拿掉），補了 `dom_js` 的 `window_open::a_local_root_the_browser_says_script_opened_has_a_window_script_opened`。

**跑過的**：`cargo test --workspace`（60 組全過）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/sanity.py` 七項。`bench.py calls` 沒有量：這一段的方法只在 frame 增刪和 Browser 的訊息進來時跑。

### 4b. 要 `ScriptHost` 的方法；`dom_wasm` 記遠端 frame（2026-12-04，Linux x86_64）

這一段沒有新的決定：照第 30 條做。

- `ScriptEngine` 的 `create_remote_frame`、`swap_local_to_remote`、`swap_remote_to_local`、`set_remote_frame_loading`、`dispatch_remote_frame_load` 沒有預設值了。
- `dom_api` 的 `remote_frame_loading`、`dispatch_remote_frame_load` 改收 proxy 的 token、回有沒有這個 proxy（原本收 window，找 window 的那一步在 V8 的轉呼叫裡）。
- `dom_wasm` 五個都轉給共用的操作（host 是 engine 自己的 `Host`）；`close_page` 多一步讓 page 的 proxy 跟著走（`Frames::close_page`，V8 原本就有）。
- renderer 測試的 `StubEngine` 補兩個。

**wasm 的新行為**：engine 記得 Browser 告訴它的別的 process 的 frame，所以 JS 文件的 iframe 裡的 wasm 文件知道它的 parent 是誰、Browser 之後對那些 frame 說的事不再被丟掉。`swap_local_to_remote`、`swap_remote_to_local` 在 wasm 一律是「沒有」：只有掛在 iframe 上的 frame 能換，wasm 文件的 iframe 沒有子文件。

**看到、沒動的**：`swap_remote_to_local` 先拆掉 proxy 才向 engine 要 realm，engine 不建 realm 時（`create_window_realm` 的預設）proxy 已經沒了、frame 也沒建出來。wasm 走不到（它的 proxy 都不掛在 iframe 上，前面就返回了）；之後 wasm 的 iframe 有子文件時要先處理。

**新的測試**（`dom_wasm` 的 `engine`）：`the_frames_of_other_processes_are_kept_as_the_browser_tells`（建、再告知一次、crash、更新、surface、page 的狀態、loading、`load`、opener 兩個方向、刪掉；4a 留下的 9 個方法也在這裡）、`only_a_frame_at_an_iframe_is_swapped_and_a_pages_proxies_go_with_it`。

**mutation test**（`mutations-stage4b.toml`，17 條；跑法同 4a）：全部抓到。第一輪漏一條（V8 的 `dispatch_remote_frame_load` 之後不跑 microtask checkpoint），`dom_js` 的 `remote_window` 的 load 測試多查一件事：listener 留下的被拒絕的 promise 在 task 結束時報到 console（listener 自己結束時 microtask 和元素的更新本來就會跑，分辨不出來）。wasm 的 `swap_local_to_remote`、`swap_remote_to_local` 等固定回「沒有」的幾個不在清單裡，記在 `docs/test-gaps.md` 的等價那一節。

**跑過的**：`cargo test --workspace`（60 組全過）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/sanity.py` 七項。

### 4c. local root 的建立、銷毀、換成遠端（2026-12-04，Linux x86_64）

已決定的事項第 31、33、34 條。

- `dom_api`：`Frames::new_local_root`（建 root frame、寫 token、進表；engine 的資料是參數），`frame_ops` 的 `destroy_local_root` 和 `swap_local_root_to_remote`，`ScriptHost` 多一個 hook `local_root_gone`（預設什麼都不做）。
- `ScriptEngine` 的 `swap_local_root_to_remote`、`post_message_event` 沒有預設值了。
- `dom_js`：三個方法改呼叫共用的；`Host` 實作 `local_root_gone`（清這個 local root 的測試結果、告訴 inspector 它的 context group 清空）。
- `dom_wasm`：三個方法改呼叫共用的（銷毀和換之前先丟 guest 的 Store）；`post_message_event` 明寫不收。

**V8 那幾步的先後，搬之前和之後**：

`destroy_local_root`：

| 步驟 | 之前 | 之後 |
| --- | --- | --- |
| 從表拿掉 local root 和它底下的記錄 | 1 | 1 |
| 停掉那些文件的 worker | 2 | 2（hook `terminate_workers`） |
| 丟文件、root 的 frame 從樹拆掉 | 3 | 3 |
| 清指向這些 window 的 opener | 4 | 4 |
| 告訴 load sink 每個 frame 走了 | 5 | 5 |
| 清這個 local root 的測試結果 | 6 | 6（hook `local_root_gone`） |
| 告訴 inspector context group 清空 | 7 | 7（同一個 hook） |
| 放掉記錄（realm 的 `Global`） | 8 | 8 |
| 拿掉 layout | 9 | 9（engine 的方法裡） |

`swap_local_root_to_remote`：

| 步驟 | 之前 | 之後 |
| --- | --- | --- |
| 舊 realm 用名字找到的仍是自己的 window | 1 | 1（hook `window_leaving`） |
| 取 global proxy | 1 | **6**（hook `make_remote_window_proxy` 裡，從拿掉的記錄的 context） |
| 建遠端 window、寫 token 和 sandbox | 2 | 2 |
| 把指向舊 window 的 opener 改指到遠端 window | 3 | 3 |
| 銷毀 local root（上表的 1 到 7） | 4 | 4 |
| 拿掉 layout | 4 | **8**（engine 的方法裡，操作回來之後） |
| proxy 設成 page 的 main frame | 5 | 5 |
| 建遠端 window 的 global proxy | 6 | 6 |
| 記進表 | 7 | 7 |
| 放掉拿掉的記錄 | 4 | **7 之後**（建完 global proxy 才放） |

和搬之前不同的：取 global proxy 的時機（第 34 條）；拿掉的記錄因此多握到建完 proxy；layout 從表拿掉晚了三步（它是回傳給呼叫者的，中間沒有用到 layout 的事）。另外 V8 的這兩個方法現在在 bootstrap context 的 scope 裡跑（要有 `Host`），原本銷毀那一段不進 context。

**wasm 的新行為**：銷毀 local root 時清 opener、告訴 load sink（原本沒有）；main frame 換成遠端時留一個 proxy 當 page 的 main frame（原本直接銷毀）；沒有文件的 root 被要求換時留著（和 V8 一樣；原本會被銷毀）。

**看到、沒動的**：
- V8 銷毀 local root 時不重設拿掉的 realm 的 security token，也不逐個告訴 inspector realm 沒了（只說整個 group 清空）；子 frame 被拿掉時兩件都做（`realms_gone`）。搬之前就這樣，有沒有實際後果沒有查。
- `swap_local_root_to_remote` 對沒有文件的 root 什麼都不做、回 `None`，renderer 那邊接著就把它當成處理完了：那個 root 留在 engine 裡。搬之前就這樣；走不走得到（Browser 會不會對還沒 commit 的 main frame 送帶 swap 的銷毀）沒有查。

**新的測試**：`dom_api` 的 `frame_ops::a_local_root_comes_with_its_frame_and_goes_with_all_below_it`、`a_main_frame_gone_to_another_process_leaves_a_proxy`（測試的 host 的 `local_root_gone` 記下那時文件丟了沒、frame 拆了沒，load sink 記在同一串）；`dom_wasm` 的 `engine::a_local_root_destroyed_is_told_to_its_loads_host`、`a_main_frame_gone_to_another_process_leaves_its_proxy`。

**Mutation test**：`mutations-stage4c.toml` 27 條，全抓到。第一輪 28 條漏 5 條：1 條是多餘的程式（`destroy_local_root` 逐份丟文件的迴圈：拆掉 root 的 frame 時底下每個 frame 的文件就一起丟了，V8 搬之前就有這個重複；刪掉，那一條從清單拿掉），4 條補測試（proxy 的 origin；V8 換成遠端時交還 layout：`dom_js` 的 `remote_frame` 那個 main frame 換來換去的測試加 layout；V8 銷毀時丟掉沒被取走的測試結果：`window_open::a_local_root_destroyed_takes_its_harness_results_with_it`；wasm 銷毀時交還 layout：`engine::a_local_root_destroyed_hands_its_layout_back`，`dom_wasm` 為此多 `gfx`、`computed_style` 兩個 dev-dependency）。

**跑過的**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/sanity.py` 七項、`cargo test --workspace --no-fail-fast`（60 個 binary，沒有失敗）。`bench.py calls` 沒有量：這一段的操作只在 local root 增刪時跑。

### 5. 整份審核之後的修正（2026-12-04，Linux x86_64）

4c 之後把整個 branch 對照 `main` 審了一次（一份獨立的審核加上自己核對）。

**修掉的**：

- **wasm 文件開新 window 會 panic**（3c-3 引入）：拿掉 `ScriptHost::open_window` 之後每個 engine 都走共用的 `open_window`，它先問 Browser、Browser 說開了才向 engine 要 realm，wasm 不建 realm，那裡是 `expect`。3c-3 那一節寫的「wasm 沒有 host 可以問」是錯的：wasm 的 local root 有 client。現在 `FrameEngine` 多一個必填的常數 `OPENS_WINDOWS`（V8 `true`、wasm `false`），`false` 的 engine 不問 Browser 直接擋掉，和搬之前 wasm 的行為一樣。測試：`dom_wasm` 的 `engine::a_link_to_a_new_window_opens_none`（用滑鼠點一個 `target` 沒有 window 叫那個名字的連結）。
- **proxy 底下的 proxy 的記錄變孤兒**（2b 引入）：`dom` 拆 frame 時連遠端 frame 底下的遠端 frame 一起拆，但 `frame_tree::with_below` 遇到遠端 frame 就不往下，iframe 被拿掉那條路也只清 iframe 自己那個 proxy 的記錄。兩處都改成照 `dom` 拆掉的清單。測試：`dom_api` 的 `frame_ops::a_removed_iframes_proxy_takes_those_below_it`、`a_local_root_comes_with_its_frame_and_goes_with_all_below_it`（加一個巢狀的 proxy）、`frame_tree` 的單元測試。

**Mutation test**：`mutations-review.toml` 6 條，全抓到。

**還沒處理的**（依序）：

1. （做完，見下）
2. V8 的四處先後和 `main` 不同、各段都沒記（3c-2 的對照表比的是上一段不是 `main`）：子 frame 走掉時告訴 Browser `frame_detached` 提到最前面、layout 的子 view 晚拿掉；`swap_local_to_remote` 建遠端 window 移到收尾之後、提早返回的條件從 parent 沒 token 變成 frame 沒 DevTools token。
3. 清潔度：local root 導覽時 `dom_js` 自己拆 frame 不走 `frames_gone`；`dom_js` 裡和 `retarget_openers` 重複的迴圈；到不了的 `None` 分支；`local_root_gone` 沒人用的參數；`FrontHost` 沒轉的 hook；第 25 條說階段 4 要看的載入那一批沒看。
4. 文件：`docs/architecture.md` 沒跟上；`crates/dom_api/README.md`、`crates/dom_js/README.md`、`crates/dom_wasm/README.md`、`docs/test-gaps.md` 各有過時的地方；幾處過時的註解。
5. 早期的 mutation 清單（1a、1b、2b、3a、3b、3c-2）共 94 條的原文已不在程式裡。

**local root 第一份文件 commit 時在樹裡就位**（已決定的事項第 35 條）：

- `dom_api` 的 `Frames::take_replaced`（取出要取代的 proxy 的 window；V8 在建 realm 之前要它的 global proxy，所以分兩步）和 `Frames::local_root_committed`（第一份文件：window 的名字、opener、是不是 script 開的照 Browser 說的，指向被取代的 proxy 的 opener 改指過來；每次 commit：frame 取代 proxy 的位置，或掛到遠端 parent 底下）。
- `dom_js` 的 `create_window_reusing` 那一段換成一次呼叫。步驟的先後沒變；三次分開的 `dom.mutate` 併成一次。複製來的名字是空的時原本不設、現在照設，新 window 的名字本來就是空的（mutation 漏掉才看到那個判斷多餘）。
- `dom_wasm` 的 `create_window` 接上。**wasm 的新行為**：在別的 process 的 parent 底下的 local root 是那個 proxy 的小孩（Browser 之後說的 sibling 排得對）；要取代 proxy 的 local root 第一份文件 commit 時取代它（是 main frame 的話接手），proxy 底下的一起走；window 有 Browser 說的名字、opener。
- 新的測試：`dom_api` 的 `frame_ops::a_local_roots_first_document_takes_its_place_in_the_tree`；`dom_js` 的 `remote_frame::a_local_roots_replicated_name_is_its_first_windows_only`；`dom_wasm` 的 `engine::a_local_roots_frame_is_where_the_browser_said_in_the_tree`。
- Mutation test：`mutations-review.toml` 共 25 條，全抓到（這一段 19 條；第一輪漏 4 條：1 條是上面那個多餘的判斷，刪掉；3 條補測試）。

**看到、沒動的**：frame 換文件時 window 的 opener、名字、是不是 script 開的從舊 window 帶到新 window，這段還只在 `dom_js`（`create_window_reusing`，就在上面那次呼叫之前）；wasm 的 local root 導覽之後新 window 的名字是空的。和上面「清潔度」那項的重複迴圈是同一段，要一起處理。

**不用選擇的清理**（2026-12-04）：

- 建 proxy 的三處（`create_remote_frame`、`swap_local_to_remote`、`swap_local_root_to_remote`）各寫一次的「建遠端 window、設 origin、寫 token 和 sandbox」併成 `frame_ops` 的 `new_proxy`；三處各有的「找不到新 window 的 frame」分支到不了（`Cx::create_remote_window` 一定建），其中一處在不可逆的拆除之後，都拿掉，改成 `new_proxy` 裡一個 `expect`。
- `create_child_frame` 裡「host 沒建 frame 就在這裡建」的分支到不了（`frame_ops::create_child` 一定建），拿掉。
- `ScriptHost::local_root_gone` 沒有 engine 用的 `removed` 參數拿掉。
- 過時的註解：`dom_js` 的 `frames.rs` 的模組說明、`dom_api` 的 `FrameId` 和 `WindowOpen`、`dom` 的 `agent_cluster.rs`、`dom_wasm` 的 `lib.rs`。
- 文件：`docs/architecture.md`（`dom`、`dom_api`、`dom_wasm`、`dom_js` 四列和 frame token 那一段）、`docs/test-gaps.md`（三列放錯位置的表格搬回表裡、一個已刪的函式名）、`crates/dom_api/README.md`、`crates/dom_js/README.md`、`crates/dom_wasm/README.md` 裡舊的 hook 名、欄位和預設值。
- Mutation test：`mutations-review.toml` 加 `new_proxy` 的 4 條，共 29 條，全抓到。較早的清單裡指著那三處的幾條（4c 的 proxy 的 origin、token、sandbox 等）原文不在了，和其他套不上的一起處理。

### 6. browsing context 的名字、opener、script 開的、正在關閉搬到 `Frame`（2026-12-04，Linux x86_64）

已決定的事項第 36、37 條。

**先查的**：離開 frame 的舊 window 讀到什麼。`dom_api` 的 `name`、`set_name`、`opener` 的 getter 本來就照 HTML 做（文件被 discard 的 window 回空字串、null，設了沒作用），`closed` 是「文件被 discard 或正在關閉」，所以搬到 frame 之後 script 看到的一樣。

**改了什麼**：

- `dom`：`Frame` 多四個欄位（`name`、`opener: Member<Frame>`、`opened_by_script`、`closing`）和它們的存取函式，`retarget_frame_openers`；`Window` 的五個欄位（opener 分 local 和遠端兩個）和 `RemoteWindow` 的五個拿掉，原本的存取函式簽名不變、經由 frame。`detach_frame` 清掉離開的 frame 自己的 opener；讀 opener 時它的 frame 已經離開樹就忘掉。
- `dom_api`：`Frames::clear_openers_to` 和它的兩個呼叫點拿掉（opener 的 frame 離開樹就讀不到）；`retarget_openers` 改成找兩邊的 frame、交給 `dom`；`LocalRootData::opened_by_script` 拿掉（`set_opened_by_script` 當場寫到 frame）；`create_child` 和 `swap_remote_to_local` 的名字寫到 frame。
- `dom_js`：`create_window_reusing` 裡換文件時把 opener、名字、script 開的、正在關閉從舊 window 帶到新 window、再把指向舊 window 的 opener 改指的那一段整段拿掉。

**行為和原本不同的地方**：

- **wasm 的 local root 導覽之後 window 的名字、opener 留著**（原本是空的：帶的那段只有 `dom_js` 有）。
- **`retarget_openers` 的範圍**：原本只看這個 process 裡最上層的 window 和 proxy，現在是樹裡每個 frame。子 frame 沒有 opener，結果一樣。
- **沒有 frame 的 window 設名字、opener 沒作用**（HTML：navigable 是 null 就返回）。production 的 window 都有 frame；測試裡 `machopoDom` 的 realm 的 window 沒有，`dom_js` 的 `shadow_dom::events_go_through_slots` 在最上層用 `var name` 當迴圈變數（等於設 `window.name`）因此壞了，改成 `label`。
- **建子 frame 時名字在文件還沒被 frame 顯示之前就在 frame 上**：從 window 讀要等顯示之後，中間沒有讀它的程式。
- **opener 的 frame 離開樹之後，`Cx::window_opener` 回 `None`**（原本回那個已經 discard 的 window，由呼叫者看它 discard 了沒）。`dom_api` 的 `opener` getter 本來就過濾掉；`dom_js` 的 `opener = null` 在 opener 已經走了時不再告訴 Browser `Disown`（原本會）。

**留著沒簡化的**：`LocalRootData::opener`（Browser 在第一份文件 commit 之前說的 opener，commit 時才解析 token）和第一份文件才套用複製來的名字。frame 在建 local root 時就有了，兩件都可以當場寫到 frame 上，但那會改變「說的時候 opener 的 proxy 還沒建、commit 時才有」這種順序下的結果，沒有動。

**新的測試**：`dom` 的 `frame_tree::a_frames_name_and_opener_are_its_windows_whatever_document_it_shows`、`an_opener_gone_is_none_and_one_replaced_is_followed`；改的：`dom` 的 `a_remote_window_without_its_frame_has_no_opener`（opener 要有 frame）、`dom_api` 的 `a_proxys_opener_follows_its_window`（frame 離開樹）、`a_child_frame_is_made_realm_first_and_told_before_its_realm_is`（名字從 frame 讀）、`dom_wasm` 的 `a_local_roots_frame_is_where_the_browser_said_in_the_tree`（導覽後名字留著）。

**Mutation test**：`mutations-stage6.toml` 34 條，全抓到（第一輪漏 1 條：不是 local root 的 frame 被說成 script 開的，補了斷言）。

**跑過的**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/sanity.py` 七項、`cargo test --workspace --no-fail-fast`（60 個 binary，沒有失敗）。`bench.py calls` 沒有量：讀寫這四樣的路只在 `window.name`、`window.opener`、用名字找 window、`close()` 時走。

### 5 的後續：local root 換文件時底下的 frame 走 `frames_gone`（2026-12-04）

已決定的事項第 38 條。`dom_js` 的 `create_window_reusing`（local root 的新文件）和 `reuse_initial_top_window`（彈出視窗的第一份文件，window 留著）原本各自停 worker、`take_gone`、重設 security token，現在呼叫 `dom_api::frames_gone`。

**和原本不同的地方**：

- 舊文件底下的每個 frame 走了會告訴 load sink（renderer 撤銷那個 frame 的 realm 建的 blob URL；原本最上層 commit 時只撤銷它自己的，底下的沒人撤銷）。
- inspector 逐個聽到那些 frame 的 realm 沒了。window 留著的那條路原本完全沒告訴 inspector；換 window 的那條路原本只說整個 context group 清空，現在之後還會逐個說一次（V8 的 inspector 對已經清掉的 context 不做事；`shell` 和 `dom_js` 的 DevTools 測試都過）。
- 舊文件自己的 worker 照舊在拆 frame 之前停；底下的 frame 的 worker 從之前變成之後（跟著它們的 frame 走）。

新的測試：`dom_js` 的 `window_open::a_local_roots_new_document_takes_the_frames_before_out_as_a_removal_does`（兩條路都測：load sink 聽到子 frame、inspector 聽到 realm 沒了或 group 清空）。

### 5 的後續：V8 的先後和 `main` 的對照（2026-12-04）

各段的對照表比的是「上一段」，沒有一路比回 `main`。審核時對照 `main` 的 `dom_js/src/frames.rs` 讀出四處不同，都確認存在：

| 操作 | `main` | 現在 |
| --- | --- | --- |
| 子 frame 走了（`discard_child` → `frames_gone`）：告訴 Browser `frame_detached` | 停 worker、清 opener、告訴 load sink **之後** | 拿掉記錄時就說，**最前面**（`Frames::take_gone`） |
| 同上：拿掉 layout 的子 view | 重設 token、告訴 inspector **之前** | **之後**（`frames_gone` 回來才 `child_view_removed`） |
| 子 frame 換成 proxy（`swap_local_to_remote`）：建遠端 window | 停 worker、告訴 load sink **之前** | `frames_gone` **之後** |
| 同上：提早返回的條件 | parent 沒有 token | frame 沒有 DevTools token |

這幾步之間沒有跑 script 的地方（worker 的終止、load sink、client 都只是送訊息或改表），script 看不到差別；Browser 收到 `DidDetachFrame` 和撤銷 blob URL 的先後反了，兩者各自獨立（blob URL 用字串認、不經過 frame）。提早返回的條件兩邊都是「不該發生的狀態」。判斷是無害，沒有還原；沒有另外寫測試守這個順序。

### 早期的 mutation 清單（2026-12-04）

階段 1a 到 3c-2 的清單裡有約 94 條套不上現在的程式（後面的階段把那些程式搬走或改寫了）。決定不處理：它們是當時那一段的紀錄，現在的行為由 `mutations-stage4c.toml`、`mutations-review.toml`、`mutations-stage6.toml` 守。

### 5 的後續：`FrontHost` 沒轉的 hook（2026-12-04）

查過，不用轉。成員函式經過 `FrontHost` 會走到的 frame 操作只有 `window.open()`（`open_window`），它用的 hook（`with_frames`、`new_root_realms`、`create_window_realm`、`set_realm_origin`、`realm_made`、`script_stack`）都有轉。沒轉的九個（`terminate_workers`、`realms_gone`、`local_root_gone`、`unload_frame_document`、`child_view_removed`、`child_view_created`、`window_leaving`、`make_remote_window_proxy`、`script_on_stack`）只在建、拆、換 frame 時問，那些都在成員函式之後、engine 自己的 host 底下跑（`update_elements`，或 engine 的方法）。在 `FrontHost` 的註解寫明；沒有改程式。之後如果有成員函式自己拆 frame，要先補轉。

### 5 的後續：第 25 條留下的載入那一批（2026-12-04）

已決定的事項第 39 條。

- `fetch()`、storage、cookie、blob URL（`dom_js` 的 `send_fetches`、`open_storage_area`、`cookie_call`、`send_storage_changes`、`register_blob_url`、`revoke_blob_url`）：只有 V8 有（wasm 沒有這些功能），沒有重複，不動。
- 送圖片、script、stylesheet 請求的三個：`dom_js` 的 `frames::send_image_fetches`、`send_script_fetches`、`send_sheet_fetches` 原樣搬成 `dom_api` 的 `Frames::send_image_fetches`、`send_script_fetches`、`send_sheet_fetches`（stylesheet 的那個把 local root 的 layout 當參數），兩個 engine 的 `ScriptEngine` 方法都呼叫它們；wasm 自己的三份和 `documents_of` 拿掉。

**wasm 的行為**：wasm 的文件沒有子 frame（iframe 不建子文件），所以圖片和 stylesheet 的結果和原本一樣。script 有一處不同：原本「沒有任何 frame 顯示的文件」的 script 請求也會經由 local root 送，現在照 V8 的只送 local root 底下的 frame 顯示的文件的；沒有 frame 顯示的文件的 script 本來就不準備、不排請求，沒有看得到的差別。

決定這一條時說「wasm 子 frame 文件的資源不會送」是錯的前提（wasm 根本沒有子 frame）；這個改動是去掉重複，不是修行為。

新的測試：`dom_wasm` 的 `engine::a_local_roots_document_loads_through_its_own_host`（兩個 local root：沒有 load sink 時不送、各自的資源只經由自己的 sink、掛在自己的 frame 上）。子 frame 的歸屬由 `dom_js` 既有的測試守。

另一個新的測試：`dom_js` 的 `window_open::a_child_frames_image_is_asked_for_as_its_frames`（子 frame 文件的圖片掛在子 frame 上；mutation 第一輪漏的那條，原本沒有測試守）。

**Mutation test**：`mutations-review.toml` 加 7 條（三個函式各自：別的 local root 的不經過這個的 sink、送完 sink 放回去；圖片掛在顯示它的 frame），全抓到。**跑過的**：fmt、clippy、`sanity.py` 七項、`cargo test --workspace --no-fail-fast`（60 個 binary，沒有失敗）。

### 5 的後續：偶發失敗的測試（2026-12-04，Linux x86_64，24 核）

`browser` 的測試 binary 整個跑 40 次（一次一份，`--test-threads 96`，四倍超載），這個 branch 和 `main`（`d464fa3f`，編在另一個 target 目錄）各一輪：

| 測試 | `main` | 這個 branch |
| --- | --- | --- |
| `site_per_process::webdriver_places_through_each_frame_around` | 2 | 0（修正之後；修正之前兩份同時跑 60 次裡 4 次） |
| `window_open::new_window_in_shares_host_sets_initial_loader_and_carries_name_across_swap` | 3 | 3 |
| `renderer_process::a_renderer_process_out_of_shared_memory_copies_its_tiles_and_is_given_more` | 9 | 7 |
| `popup_blocker::content_settings_allows_across_tabs_persists_to_disk_and_rejects_opaque` | 1 | 4 |
| `cross_origin_opener_policy::an_error_page_and_a_redirects_step_swap` | 1 | 2 |
| `profile::a_profiles_folder_is_one_machopos_at_a_time` | 1 | 0 |
| `navigation::links::a_child_frame_commits_its_latest_navigation_alone` | 0 | 1 |
| 40 次裡全過的次數 | 25 | 26 |

都是 `main` 上就有的，這份 RFC 沒有讓哪一個變多到看得出來（每個都是個位數，40 次分不出 1 和 4）。

- **`site_per_process` 的兩個（`webdriver_places_through_each_frame_around`、`webdriver_works_in_a_frame_of_another_renderer_*`）：測試的競爭，修了。** 測試等到跨 process 的 iframe commit 就問它的 viewport，但那個 frame 的 renderer 還沒聽到自己多大（嵌它的那一側 layout 之後告訴 Browser、Browser 再告訴它），讀到 0×0（另一個是「元素不在畫面裡」）。加了 `OopifTab::wait_for_frame_size`，`a_embedding_b` 和那個巢狀的測試在問之前等大小到位。
- **`window_open` 的那個：沒有找到原因，沒有修。** 逾時的時候被開的分頁往另一個 site 的導覽沒有 commit（已 commit 的網址是空的），不是名字掉了。單獨跑 200 次都過（每次 20 毫秒）。逾時的訊息改成印出每個分頁的標題、網址、已 commit 的網址和 renderer，下次碰到有東西可看。
- 其他幾個沒有查（和 frame 樹無關）。`shell` 的 `script::an_idle_deadline_is_the_callbacks` 是這份 RFC 之前就知道的。
- 兩份同一個 binary 同時跑時 `dom_storage`、`cookies` 的測試會大量失敗：它們寫在照測試名字取的固定資料夾（`CARGO_TARGET_TMPDIR`），是這種跑法造成的，`cargo test` 不會這樣跑。

### Speedometer（2026-12-04，使用者要求，收尾前量一次）

對 `main`（`d464fa3f`），各 3 次、每次 10 個 iteration：20 個有效 suite 的幾何平均 1.000（+0.0%），各 suite -2.8% 到 +3.0%、區間都重疊；記憶體高峰 -3.2% 到 +2.1%。沒有看到變慢。每個 suite 的數字在 Speedometer 量測工具那份 RFC 的 `progress.md`。

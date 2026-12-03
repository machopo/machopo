# RFC 0153 的進度：engine 共用的 frame 樹

開始日期：2026-12-03

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 0. 原型（不合併，`prototype/`） | 完成 | 2026-12-03 |
| 1a. `dom` 的 page 物件：page 的 focus、visibility、browsing context group、session history 只記在它上面；`Window` 上各一份的旗標、`Dom` 裡用編號當 key 的兩張表、`dom_js` 和 `dom_wasm` 各自的 page 記錄拿掉 | 做完，等審核 | 2026-12-03 |
| 1b. `dom` 的 frame 物件：`<iframe>` 指向 frame，文件經由 frame 找到 page；frame 的編號由 `dom` 發；iframe 和文件上各自記的內容文件、owner、page 三個欄位拿掉 | 做完，等審核 | 2026-12-03 |
| 2a. 遠端的 frame 併進 `dom` 的 frame 樹：`RemoteWindow` 只留 window 的部分，iframe 的 `remote_window` 欄位和 window 的 `remote_parent` 欄位拿掉 | 做完，等審核 | 2026-12-03 |
| 2b. `dom_js` 的表縮成 engine 和 host 的資料，用編號查；page 指向 main frame | 還沒開始 | |
| 3. 操作搬到 `dom_api` | 還沒開始 | |
| 4. `dom_wasm` 改用 | 還沒開始 | |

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
| 行為沒有變 | `cargo test -p dom -p dom_api -p style -p dom_js -p dom_wasm -p renderer -p shell` |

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

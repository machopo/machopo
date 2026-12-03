# RFC 0153 的進度：engine 共用的 frame 樹

開始日期：2026-12-03

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 0. 原型（不合併，`prototype/`） | 完成 | 2026-12-03 |
| 1a. `dom` 的 page 物件：page 的 focus、visibility、browsing context group、session history 只記在它上面；`Window` 上各一份的旗標、`Dom` 裡用編號當 key 的兩張表、`dom_js` 和 `dom_wasm` 各自的 page 記錄拿掉 | 做完，等審核 | 2026-12-03 |
| 1b. `dom` 的 frame 物件：`<iframe>` 指向 frame，文件經由 frame 找到 page | 還沒開始 | |
| 2. `dom_js` 的表縮成 engine 和 host 的資料 | 還沒開始 | |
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

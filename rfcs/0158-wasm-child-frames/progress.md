# RFC 0158 的進度：wasm 文件的子 frame

開始日期：2026-12-04

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. hook 的規則：frame 的 hook 沒有預設值；建和走的時候問的在 `FrameHost`；子 frame 的 view 是共用的程式 | 完成 | 2026-12-04 |
| 2. wasm 的子 frame 和初始文件；別的 process 的子文件；沒有 site 的子文件和 `about:blank` 的 engine | 完成 | 2026-12-04 |
| 3. 同一個 renderer 裡的 wasm 子文件 | 還沒開始 | |
| 4. 收尾 | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 共用的操作建和拆子 frame 的 view，在原本 hook 的位置，給 layout 的是 parent 的文件、iframe 和子文件 | `cargo test -p dom_api --test it frame_ops::` |
| layout 照 local root 的編號借出、用完放回；只有一個 layout 的 host 借那一個 | `cargo test -p dom_api --lib layout::` |
| wasm 文件的 iframe 有 frame 和初始的 `about:blank`（帶 parent 的 cross-origin isolated），Browser 和 layout 被告知；`src`、`srcdoc` 的導覽交給 frame client；子 frame 換成 proxy 再換回來；iframe 拿掉、local root 換文件時 frame 跟著走；Tab 和鍵盤捲動進出別的 process 的子 frame；focus 的 frame 是子 frame、proxy 或別處 | `cargo test -p dom_wasm --test it frames::` |
| 沒有 site 的子文件（`srcdoc`、`data:`）跟它留下來的 renderer 的 engine，`about:blank` 跟發起導覽的 renderer 的；同網站、engine 不同的文件去另一個 renderer | `cargo test -p browser --test it a_subframe_with_no_site` |
| wasm 文件的 iframe 裡的 JS 文件（另一個 renderer）載入、畫出來，和 JS 文件的 iframe 裡的一樣 | `cargo test -p shell --test it a_js_document_in_a_wasm_documents_iframe_is_drawn` |

## 做過的檢查

### 1. hook 的規則（2026-12-04，Linux x86_64）

「已決定的事項」第 4、6、7 條。行為不變的重構。

- `ScriptHost` 上 frame 的 hook 從 14 個有預設值的，變成：`ScriptHost` 上 5 個（開 window 用的：`script_stack`、`new_root_realms`、`create_window_realm`、`set_realm_origin`、`realm_made`）、新的 `FrameHost: ScriptHost` 上 7 個（frame 建和走的時候問的），都沒有預設值；`child_view_created`、`child_view_removed` 兩個刪掉，內容寫進 `frame_ops.rs`。`ScriptFront` 上對應的 5 個也沒有預設值。
- **`FrameHost` 的實驗成立**：把 7 個搬過去之後，要改限制的只有 `frame_ops.rs` 的 11 個函式和 `frame.rs` 的 `update_elements`、`update_element_changes`、`create_child_frame`、`remove_child_frame`；`FrontHost`、`lifecycle.rs`、`focus.rs`、`input.rs` 都不用動。實作它的是 `dom_js` 的 `Host`、`dom_wasm` 的 `Host`、`dom_api` 測試的 `TestHost`。
- **子 frame 的 view**：`frame_ops.rs` 的 `child_view_created`、`child_view_removed` 經過 host 的 `read` 借 local root 的 layout（`ApiCx::lend_root_layout`，`LendLayout` 多一個照編號借的方法）。和原本的 hook 一樣照 local root 的編號找，不是照文件。原本 V8 的 hook 在 DOM 的操作外面呼叫 layout，現在在 `read` 裡面；renderer 的 `child_frame_created`、`child_frame_removed` 不碰 DOM，`dom_js`、`renderer` 的測試照過。
- `dom_wasm` 的 `Host` 明寫 12 個、`WasmFront` 明寫 5 個，每個一句為什麼不做事；`dom_api` 測試的 `TestFront` 和單元測試的 `OneNode` 各補 4、5 個。

**測試的改動**：`dom_api` 的 `frame_ops` 測試原本從 `TestHost` 的兩個 hook 看子 view 的建和拆，改成給 host 一個會記錄的 layout（`Views`，和 hook 記在同一份清單，所以先後照樣看得到）。記的內容從「local root、frame、那時候 frame 是不是已經顯示文件」變成「frame、parent 的文件、iframe、子文件」：layout 拿不到 DOM，「那時候顯示了沒」改成操作回來之後斷言（建 view 是操作的最後一步，兩者相同）。新的單元測試 `layout::tests::a_roots_layout_is_lent_by_its_number`。

**還驗不到的**：`dom_wasm` 的 `unload_frame_document`（在 host 自己這裡 unload）只有子 frame unload 時才被呼叫，wasm 還沒有子 frame，第 3 段才走得到；其餘明寫的都是空的 body。

**mutation test**（`mutations-stage1.toml`，13 條；每條在 `systemd-run --user --scope -p MemoryMax=8G -p MemorySwapMax=0` 裡跑 `cargo test -q -p dom_api -p dom_js -p dom_wasm`，跑完確認檔案還原）：全部抓到。四個呼叫的位置各拿掉一次、給 layout 的 parent 和 iframe 對調、子文件換成 parent 的、拆的是 local root 自己、建和拆各改成照子 frame 的編號借；`Layouts` 借了不放回、一律借第一個；只有一個 layout 的兩種 host 借了不放回。trait 的搬動和明寫的空 body 沒有行為可以弄壞，不在清單裡。

**跑過的**：`cargo test --workspace --no-fail-fast`（62 個測試 binary，沒有失敗）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/sanity.py` 七項。`bench.py calls` 沒有量：動的是 frame 建和走時才走的路，成員呼叫的路（`FrontHost`、`ScriptFront`）只是拿掉沒人用的預設 body。

### 2. wasm 的子 frame 和初始文件（2026-12-04，Linux x86_64）

「已決定的事項」第 2、8、9 條。

- **`create_window_realm` 不再是 `Option`**：`dom_wasm` 的 `Host` 和 `WasmFront` 建一份 `about:blank` 的文件和它的 window（`blank_window`），engine 自己的資料是空的。共用的 `create_child`、`swap_remote_to_local`、`open_window` 拿掉「engine 不建」的那條路。
- **wasm 的 engine 認子 frame 和 proxy 的方法**：`local_root_of`、`page_of` 問 `Frames`；照樹的順序和照建立的順序的清單、rendering update 的文件清單；Tab 到 proxy 的 iframe（`AdvanceIntoRemote`、`RemoteFrame`）、從 proxy 出來（`AdvanceFocusFrom::Child`）、別的 process 的子 frame 傳上來的鍵盤捲動（`local_root_handle_bubbled_key_scroll`）、focus 的 frame（`Local`、`Remote`、`Elsewhere`）。都是轉給 `Frames` 和 `dom_api` 的函式。
- **local root 換文件時原本的子 frame 跟著走**：`WasmEngine::create_window` 讀出原本的子 frame、交給 `frames_gone`。
- **照樹的順序走 frame 搬到 `Frames`**（`walk_documents_in`、`in_tree_order`）：`dom_js` 的三個方法改用它，行為不變（`dom_js` 的測試照過）。
- **Browser**：`prepare_subframe_commit` 先算 site、再用 `inherited_script_engine` 決定 engine。
- **只有子 frame 自己的文件才用得到的沒有動**（第 3 段）：`run_dom_task`、`local_root_animations_want_frames`、`local_root_run_focus_fixup`、`tell_lifecycle` 還是只看 local root 的文件。這一段結束時子 frame 的文件只有初始的 `about:blank`，它沒有 task、動畫和 focus 的元素，這一段寫不出分得出來的測試（實作時先寫了走所有文件的版本，因為這個理由拿回去，留給有子文件的那一段）。

**這一段結束時的中間狀態**：該留在同一個 wasm renderer 的子文件（同網站的 wasm 文件、wasm 文件的 `srcdoc` 和 `data:`、導覽到 `about:blank`）Browser 交給了那個 renderer，但 `WasmEngine::create_window` 對子 frame 還回 `None`，renderer 的 `commit_child` 中途返回：iframe 停在初始文件，**頁面的 `load` 等不到**。這一段之前這些 iframe 根本不導覽，頁面照常 `load`；所以對「wasm 文件嵌同網站的 wasm 文件」的頁面，這一段單獨看是變差的，第 3 段補上（「已決定的事項」第 1 條不選只做到第 2 段的理由就是這個）。沒有為這個中間狀態寫暫時的處理。`docs/limitations.md` 寫著現在的行為。

**測試的改動**：`shell` 的 `a_wasm_documents_iframe_has_no_child_document`（wasm 文件的 iframe 指向同網站的 wasm 文件，斷言什麼都沒載入）在這一段之後逾時（上面的中間狀態），換成 `a_js_document_in_a_wasm_documents_iframe_is_drawn`：wasm 文件的 iframe 指向同網站的 JS 文件，它在另一個 renderer 載入、畫出來，畫面和 JS 文件嵌同一份時逐 pixel 相同，和嵌空白文件時不同。wasm 嵌 wasm 的測試第 3 段寫。`dom_wasm` 的新模組 `frames`（7 個測試；frame client 和 layout 記下被告知的事，不用 guest）。`browser` 的測試裡「wasm 的 engine」是 V8 頂替的，所以那個測試只看得出選了哪個 renderer、那個 renderer 是哪種 engine。

**mutation test**（`mutations-stage2.toml`，38 條；每條在 `systemd-run --user --scope -p MemoryMax=8G -p MemorySwapMax=0` 裡跑 `cargo test -q -p dom_api -p dom_js -p dom_wasm -p browser`，跑完確認檔案還原）：全部抓到。
- 初始文件：沒有 URL、不帶 parent 的 cross-origin isolated。
- wasm 的 engine：子 frame 當成自己的 local root、沒有 page；照樹的順序的清單改成照建立的順序、照建立的順序的只有 root；rendering update 不留文件清單、結束後不清；Tab 到 proxy 的 iframe 不回報、從 proxy 出來當成離開頁面或從頭開始、走到 proxy 的 iframe 當成離開；proxy 傳上來的鍵盤捲動不捲、不認得的 proxy 也捲；focus 的 frame（子 frame 的當成 root 自己的、不認得的 frame 當成別處、proxy 當成別處、不認得的 proxy 不動；新文件的三種各一條）；local root 換文件時不帶走原本的 frame、不告訴 Browser 是哪幾個。
- wasm 的 engine 轉給共用操作的 7 個方法各改成固定回「沒有」（`swap_local_to_remote`、`swap_remote_to_local`、`remote_frames_of_local_root`、`remote_frame_of_owner`、`frame_parent`、`child_frames`、`local_root_take_frames_changed`）：`docs/test-gaps.md` 原本把它們記成等價的（wasm 沒有子 frame 時共用的操作本來就回空的），現在不是了，那一條刪掉；`remote_frames_of_local_root` 原本沒有測試呼叫，在換成 proxy 的測試補了斷言。
- `Frames`：`in_tree_order` 不看 rendering update 的清單、`walk_documents_in` 只有 root。
- Browser 的 engine 規則：`srcdoc`、沒有 site 的、`about:blank` 各改成照自己的開頭；沒有 site 的一律跟 parent；`about:blank` 一律跟 parent；有 site 的也跟 parent。
- **第一次跑沒抓到一條**：「`about:blank` 一律跟 parent」。測試裡 JS 的子文件是先去了 `data:`、再從那裡去 `about:blank`，那份 `about:blank` 的 origin 是 opaque 的、沒有 site，走的是「沒有 site」那條路，沒走到 `about:blank` 的分支。改成子文件照自己網址的參數自己導覽（`/js?go=…`，也不用再等「子文件的 script 準備好收訊息」），從有 site 的文件去 `about:blank`；重跑抓到。另外兩條第一次寫得編不過（兩個分支都是 `None`、型別推不出來），改寫之後抓到。

**還驗不到的**：
- 用真的 wasm engine、從頭到尾（`shell`）的只有「同網站的 JS 子文件畫得出來」。別的網站的子文件、滑鼠和鍵盤進出那個子 frame，在 engine 這一層有測試（`frames`）、在 Browser 這一層有選 process 的測試，整條路沒有；第 3 段的 `browser`、`shell` 測試和第 4 段的情境補。
- `WasmFront::create_window_realm`：wasm 文件不開 window，走不到。

**跑過的**：`cargo test --workspace --no-fail-fast`（62 個測試 binary；61 個沒有失敗，`shell` 的那個失敗一個，見下）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/sanity.py` 七項。`bench.py calls` 沒有量：成員呼叫的路沒有動（`create_window_realm` 只是拿掉 `Option`，開 window 和建 iframe 時才走）。

**不穩定的測試**：`shell` 的 `script::an_idle_deadline_is_the_callbacks` 在整個 workspace 一起跑時失敗一次（parent 的 callback 的 `timeRemaining()` 不大於 0），之後單獨跑五次、整個 `shell` 的 binary 再跑一次都過。是 `docs/test-gaps.md` 記著的那一項（idle callback 的期限在機器忙的時候用完），和這一段的改動無關：那個測試的頁面是 JS 文件嵌 JS 文件，不經過這一段動到的路。


# RFC 0158 的進度：wasm 文件的子 frame

開始日期：2026-12-04

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. hook 的規則：frame 的 hook 沒有預設值；建和走的時候問的在 `FrameHost`；子 frame 的 view 是共用的程式 | 完成 | 2026-12-04 |
| 2. wasm 的子 frame 和初始文件；別的 process 的子文件；`srcdoc` 和 `about:blank` 跟 parent 的 engine | 還沒開始 | |
| 3. 同一個 renderer 裡的 wasm 子文件 | 還沒開始 | |
| 4. 收尾 | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 共用的操作建和拆子 frame 的 view，在原本 hook 的位置，給 layout 的是 parent 的文件、iframe 和子文件 | `cargo test -p dom_api --test it frame_ops::` |
| layout 照 local root 的編號借出、用完放回；只有一個 layout 的 host 借那一個 | `cargo test -p dom_api --lib layout::` |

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

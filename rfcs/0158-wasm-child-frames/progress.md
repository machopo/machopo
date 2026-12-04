# RFC 0158 的進度：wasm 文件的子 frame

開始日期：2026-12-04
完成日期：2026-12-05（Linux x86_64，Fedora；`rust-toolchain.toml` 釘的 toolchain）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. hook 的規則：frame 的 hook 沒有預設值；建和走的時候問的在 `FrameHost`；子 frame 的 view 是共用的程式 | 完成 | 2026-12-04 |
| 2. wasm 的子 frame 和初始文件；別的 process 的子文件；沒有 site 的子文件和 `about:blank` 的 engine | 完成 | 2026-12-04 |
| 3. 同一個 renderer 裡的 wasm 子文件；換文件是共用的操作 | 完成 | 2026-12-04 |
| 4. 收尾：origin 併進 `create_window_realm`；情境；整份審核和它找到的修正 | 完成 | 2026-12-05 |

## 驗收

**共用的操作（`dom_api`）**

| 項目 | 怎麼驗證 |
| --- | --- |
| 共用的操作建和拆子 frame 的 view，在原本 hook 的位置，給 layout 的是 parent 的文件、iframe 和子文件 | `cargo test -p dom_api --test it frame_ops::` |
| layout 照 local root 的編號借出、用完放回；只有一個 layout 的 host 借那一個 | `cargo test -p dom_api --lib layout::` |
| frame 換文件問 engine 的先後（子 frame 的、local root 的）；`about:` 和 `javascript:` 的文件的 origin 是 parent 的，frame 走了還留著；local root 的輸入狀態從頭開始；走掉的 frame 和 proxy 不換 | `cargo test -p dom_api --test it frame_ops::` |

**V8（`dom_js`）**

| 項目 | 怎麼驗證 |
| --- | --- |
| 換文件搬成共用的操作、origin 併進建 realm 之後行為不變 | `cargo test -p dom_js`（原有的測試） |
| frame 離開的 realm 不再跑自己的 microtask | `cargo test -p dom_js --test it a_realm_its_frame_left_runs_no_microtasks` |

**wasm 的 engine（`dom_wasm`）**

| 項目 | 怎麼驗證 |
| --- | --- |
| wasm 文件的 iframe 有 frame 和初始的 `about:blank`（帶 parent 的 cross-origin isolated），Browser 和 layout 被告知；`src`、`srcdoc` 的導覽交給 frame client；子 frame 換成 proxy 再換回來；iframe 拿掉、local root 換文件時 frame 跟著走；Tab 和鍵盤捲動進出別的 process 的子 frame；focus 的 frame 是子 frame、proxy 或別處 | `cargo test -p dom_wasm --test it frames::` |
| 子 frame 換文件、跑自己的 script；frame 換文件、走了、換成 proxy、local root 換文件或銷毀時那份文件的 Store 丟掉、別的不動；子 frame 的 window 的 task、focus fixup；guest 自己插入、拿掉 iframe | 同上 |
| 文件 unload 時往下走子 frame 的文件；初始的 `about:blank` 不發事件；unload 當中插入的 iframe 沒有 frame | `cargo test -p dom_wasm --test it unload` |

**Browser 和從頭到尾**

| 項目 | 怎麼驗證 |
| --- | --- |
| 沒有 site 的子文件（`srcdoc`、`data:`）跟它留下來的 renderer 的 engine，`about:blank` 跟發起導覽的 renderer 的；同網站、engine 不同的文件去另一個 renderer | `cargo test -p browser --test it a_subframe_with_no_site` |
| wasm 文件的 iframe 裡的 JS 文件（另一個 renderer）載入、畫出來，和 JS 文件的 iframe 裡的一樣 | `cargo test -p shell --test it a_js_document_in_a_wasm_documents_iframe_is_drawn` |
| wasm 文件的 iframe 裡的 wasm 文件在同一個 renderer 跑自己的 script、畫出來，頁面的 `load` 到得了 | `cargo test -p shell --test it a_wasm_document_in_a_wasm_documents_iframe_runs_its_script` |
| wasm 文件的 `srcdoc` 是 wasm 的文件（跑 wasm 的 script、不跑 JS）；JS 文件的 `srcdoc` 跑 JS | `cargo test -p shell --test it a_wasm_documents_srcdoc_is_a_wasm_document` |
| wasm 文件裡的 wasm iframe：滑鼠點它的 checkbox 走到它的 guest 的三個 listener，點它的欄位之後打的字是它的文件的 `keydown` | `python3 scripts/test.py scenarios wasm-frames` |

## 做過的檢查

2026-12-04 到 2026-12-05，Linux x86_64；設計的理由在 `README.md` 的「已決定的事項」，這裡只記檢查。

**跑過的**（最後的程式）：`cargo test --workspace --no-fail-fast`（62 個測試 binary，61 個沒有失敗，`browser` 的失敗一個，見「不穩定的測試」）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/sanity.py` 七項、`python3 scripts/test.py scenarios wasm`（5 份情境、8 次執行，都過）。真的視窗（`scenarios --window`）沒有跑：沒有動到視窗那一層。`bench.py calls` 沒有量：成員呼叫的路沒有動，動的是建 iframe 和載入文件時各走一次的路。

**行為不變的部分怎麼確認的**：第 1 段（hook 的規則）、第 3 段把換文件搬成共用操作的那一步、第 4 段把 origin 併進 `create_window_realm`，三次都是先只改 V8 那一側，`dom_api`、`dom_js`、`renderer`、`browser`、`shell` 的測試沒改就通過，才接著做。三次「先試」（`FrameHost`、共用的換文件、併 origin）都成立，結果寫在各自的那一條決定裡。

**mutation test**（每條在 `systemd-run --user --scope -p MemoryMax=8G -p MemorySwapMax=0` 裡跑，跑完確認檔案還原；清單在這個資料夾）：

| 清單 | 條數 | 結果 |
| --- | --- | --- |
| `mutations-stage1.toml`：子 frame 的 view 的建和拆、照編號借 layout | 13 | 都抓到 |
| `mutations-stage2.toml`：初始文件、wasm 的 engine 認子 frame 和 proxy 的方法、轉給共用操作的 7 個方法、`Frames` 照樹的順序、Browser 的 engine 規則 | 36 | 都抓到 |
| `mutations-stage3.toml`：`install_new_document` 的每一步（32 條）、`Frames::tell_lifecycle`（3）、V8 的 `realm_left` 和 `create_realm`（5）、wasm 的 engine（8）、renderer（1） | 49 | 都抓到 |
| `mutations-stage4.toml`：三個操作給 realm 的 origin、V8 照 origin 設 token、wasm 的 unload（初始文件、往下走、計數） | 7 | 都抓到 |

第一次跑沒抓到、後來怎麼處理的：

- 第 2 段 1 條（「`about:blank` 一律跟 parent」）：測試裡 JS 的子文件是先去了 `data:`、再從那裡去 `about:blank`，那份 `about:blank` 沒有 site，沒走到 `about:blank` 的分支。測試改成子文件照自己網址的參數自己導覽，從有 site 的文件去；重跑抓到。
- 第 3 段 11 條。3 條要 `browser`、`shell` 的測試才抓得到。4 條補了測試：`about:` 和 `javascript:` 的文件的 origin 的來源（原本的斷言在 frame 還在時分不出來，`dom` 對這種網址本來就往 iframe 的文件找；改成 frame 走了之後再看）、local root 的輸入狀態重設、V8 拆下 global proxy（離開的 realm 的 promise 回呼不再跑；`docs/test-gaps.md` 原本記成 JS 看不出差別）。1 條是共用操作開頭一道多的檢查（沒有記錄的子 frame 只有走掉的和 proxy 的，下一行 `local_root_of` 對這兩種都回 `None`），刪掉了。3 條不在清單裡，記在 `docs/test-gaps.md`：tuple origin 的 security token、離開的 realm 換回預設 token（等價，寫了為什麼），wasm 的「動畫要不要 frame」看子文件（`dom_wasm` 的測試起不了動畫；能補、還沒補）。
- 後面的段落改到前面的清單下手的地方時，清單對不上：第 3 段之後第 2 段的清單有 3 條、第 4 段之後第 3 段的有 3 條。收尾時四份都檢查過每個片段剛好出現一次。對回程式的重跑、都抓到；兩條（wasm 的 local root 換文件時帶走原本的 frame）的程式搬進共用的操作，第 3 段的清單有對應的，從第 2 段的拿掉；一條（「不設 origin」）隨著 hook 併掉，換成第 4 段的「V8 不照 origin 設 token」。

**guest**：`page.c` 加了 5 個 case（`frame`、`frame-out`、`unframe`：guest 自己插入、拿掉 iframe；`unload`、`unload-frame`：聽 window 的 `unload`、在裡面插入 iframe），`scripts/ci.py guests` 重編，只有 `page.wasm` 變了（`dom.wasm`、`todomvc.wasm` 逐 byte 不變）。開發機的 wasi-sdk 是這份裝的（`details.md` 的「測試的 guest」）。

**整份審核**（兩個唯讀的 agent：一個對程式、一個對文件；找到的都對過兩邊的程式才改）：

- **wasm 的 `unload_document` 沒有跟著子 frame 更新**（bug，第 4 段修）：只 unload 那一份文件。V8 的還跳過初始的 `about:blank`、往下走子 frame、把 unload 的計數包住事件之後的 checkpoint。後果：子文件的 `unload` 不發；unload 的 listener 插入的 iframe 在 checkpoint 拿到 frame（Browser 被告知、送出導覽，隨後被拆掉）；子 frame 第一次 commit 時對初始文件發事件。改成和 V8 一樣；兩個新測試對原本的寫法都失敗（手動確認過），3 條 mutation。這是「wasm 的 engine 只認 local root 的地方」裡測試沒撞到的一處：原本的測試沒有「有子文件的頁面 unload」。
- **子 frame 換文件時 inspector 聽到的先後變了**（不是 bug，2026-12-05 確認不還原，記在 `README.md` 的「和原本不同的行為」）。
- **測試的空缺**：帶著等待中 script 的子 frame 換成 proxy，補了測試（程式本來就對）。
- **文件**：crate 的 README 和 `docs/` 有 8 處、程式的註解有 2 處寫的是改之前的行為或數字，改了；`README.md` 改寫成完成時的樣子時一併處理它內部前後不一致的 7 處。

**不穩定的測試**（都和這份的改動無關，查過、記在 `docs/test-gaps.md`）：

- `shell` 的 `script::an_idle_deadline_is_the_callbacks`：第 2 段結束時的 workspace 測試失敗一次，單獨跑 5 次、整個 `shell` 的 binary 再跑一次都過。是已經記著的那一項（idle callback 的期限在機器忙的時候用完）；那個頁面是 JS 文件嵌 JS 文件。
- `browser` 的 `dom_storage::a_pages_local_storage_lasts_in_the_profiles_folder`：最後一次 workspace 測試失敗一次（重開同一個 profile 的資料夾時 `InUse`，占用的是自己），單獨跑 10 次、整個 `browser` 的 binary 跑 3 次都過。沒有重現，原因沒有確認，只有讀程式的推測（關閉不等背景 thread 放掉鎖）；這份沒有動 profile 和 storage，那個頁面是一份 JS 文件。新記了一項。

**還驗不到的**：

- 用真的 wasm engine、從頭到尾的：別的網站的子文件（`shell` 的 wasm 文件測試用 `file:` 的頁面，沒有第二個網站）、`data:` 的 wasm 子文件（它的 script 的網址要是絕對的）。Browser 選 process 有 `browser` 的測試，engine 記遠端 frame 的每個訊息有 `dom_wasm` 的測試，中間接起來的整條路沒有。
- wasm 的 renderer 問「動畫要不要 frame」時看子文件（`docs/test-gaps.md`）。
- `WasmFront::create_window_realm`：wasm 文件不開 window，走不到。
- `about:demo` 沒有加東西：它是 JS 的文件，嵌不了「wasm 文件嵌 wasm 文件」的示範（要 guest 的檔案）；視窗裡看得到的行為由情境 `wasm-frames` 的頁面示範。

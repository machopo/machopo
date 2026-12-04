# RFC 0153 的進度：engine 共用的 frame 樹

開始日期：2026-12-03
完成日期：2026-12-04（Linux x86_64，Fedora；`rust-toolchain.toml` 釘的 toolchain）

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
| 5. 整份審核之後的修正和收尾 | 完成 | 2026-12-04 |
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
| frame 的 token、複製來的 sandbox 在 frame 上；用 token 找 frame；沒有 frame 的遠端 window 什麼都不送 | `cargo test -p dom --test it frame_tree::`、`cargo test -p dom_js --test it remote_frame:: remote_message::` |
| 共用的操作（建子 frame、開 window、frame 走了的收尾、三種互換、local root 的建立和銷毀、第一份文件就位、遠端 frame 的建刪和更新）：結果，和 engine 的 hook 被叫的先後 | `cargo test -p dom_api --test it frame_ops::` |
| wasm 的 engine 記遠端的 frame；它的 local root 照 Browser 說的在樹裡就位、銷毀時告訴 load sink、換成遠端時留下 proxy；開不了新 window | `cargo test -p dom_wasm --test it engine::` |
| browsing context 的名字、opener、script 開的、正在關閉跟著 frame：換文件之後還在，opener 的 frame 走了讀不到，frame 被取代時改指 | `cargo test -p dom --test it frame_tree::`、`cargo test -p dom_js --test it window_open:: remote_frame::` |
| local root 換文件時舊文件底下的 frame 告訴 load sink 和 inspector；圖片、script、stylesheet 的請求掛在顯示文件的 frame 上、只經過自己的 local root 的 sink | `cargo test -p dom_js --test it window_open::`、`cargo test -p dom_wasm --test it engine::` |

## 做過的檢查

每一段做完時的細節（那一段新增和改寫的測試、mutation 第一輪漏了哪幾條）在這個檔案在 branch `0153` 上的歷史裡；這裡是合起來的結果。

### 完成時跑的（2026-12-04，Linux x86_64）

`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/sanity.py` 的 `unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`、`cargo test --workspace --no-fail-fast`（60 個測試 binary，沒有失敗）。每一段做完時也各跑過一次。整套的 WPT、reftest、情境沒有在開發機上跑，由 CI 跑。這份沒有新的 `unsafe`，沒有動 GC。

### Mutation test

每一段的新行為各有一份清單（這個資料夾的 `mutations-*.toml`）。跑法：`dom` 的某些 mutant 會讓兄弟的連結成環、測試吃光記憶體（2a 時連帶整個 session 被系統砍掉兩次，`test.py mutate` 自己的逾時停不下它），所以每條在 `systemd-run --user --scope -p MemoryMax=… -p MemorySwapMax=0` 的限制裡跑，被砍或卡住算抓到，跑完確認檔案還原；`ulimit -v` 不能用（elise 的 heap 先保留一大段虛擬位址）。

| 清單 | 條數 | 結果 |
| --- | ---: | --- |
| `mutations-stage1a.toml`（page 物件） | 24 | 22 條抓到；2 條沒抓到（wasm 的 page 的 focus、visibility 沒變時又通知：測試的 guest 沒有聽這些事件），記在 `docs/test-gaps.md` |
| `mutations-stage1b.toml`（`dom` 的 frame 物件） | 44 | 全抓到 |
| `mutations-stage1b-engines.toml` | 14 | 全抓到 |
| `mutations-stage2a.toml`（遠端的 frame 併進樹） | 46 | 45 條抓到；1 條等價（離開 parent 的 frame 自己指向後一個兄弟的連結不清：沒有函式讀它） |
| `mutations-stage2b.toml`（engine 的表） | 49 | 全抓到 |
| `mutations-stage3a.toml`（token 和複製來的狀態） | 32 | 全抓到 |
| `mutations-stage3b.toml`（表搬到 `dom_api`） | 14 | 全抓到；另 3 條是原本就沒有測試守的行為（module map 留不留的兩個方向、wasm 的 local root 換 window 時滑鼠狀態重設），從清單拿掉、記在 `docs/test-gaps.md` |
| `mutations-stage3c1.toml`（沒有 V8 的操作） | 30 | 全抓到 |
| `mutations-stage3c2.toml`（frame 走了的收尾、遠端 frame） | 37 | 全抓到；另 1 條（子 frame 的 unload 改在呼叫者的 realm 裡跑）搬之前就沒有測試守，記在 `docs/test-gaps.md` |
| `mutations-stage3c3.toml`（建 realm 的操作） | 82 | 全抓到；1 條等價（opaque 的 realm 給新的 token 和 V8 預設的沒有差別），記在 `docs/test-gaps.md` |
| `mutations-stage4a.toml` | 30 | 全抓到 |
| `mutations-stage4b.toml` | 17 | 全抓到；wasm 固定回「沒有」的幾個方法不在清單裡，記在 `docs/test-gaps.md` |
| `mutations-stage4c.toml`（local root 的建立、銷毀、換成遠端） | 27 | 全抓到 |
| `mutations-review.toml`（審核之後的修正） | 38 | 全抓到 |
| `mutations-stage6.toml`（名字和 opener 在 frame 上） | 34 | 全抓到 |

- **每一份第一輪都有漏的**，各自補了測試或刪掉多餘的程式之後才是上表的結果。漏的大多是同一種：搬過來的邏輯原本只被 `dom_js` 的整合測試間接走到，沒有測試直接守。
- **mutation 找到的多餘程式**（刪掉了）：建子 frame 的 realm 時設了兩次 frame 的文件；`take_gone` 裡一個不會有別的結果的分支；「frame 在樹裡、記錄不在」的兩處檢查；換成 proxy 最後多標一次 changed；`destroy_local_root` 逐份丟文件的迴圈（拆 frame 時已經丟了，搬之前就有這個重複）；套用複製來的名字時多餘的「空的不設」。
- **早期的清單有約 94 條套不上現在的程式**（1a、1b、1b-engines、2b、3a、3b、3c-2，和清理之後 4c 的幾條）：後面的階段把那些程式搬走或改寫了。決定不處理：它們是當時那一段的紀錄，現在的行為由 4c、review、stage6 三份守。

### 審核時找到的 bug

整份做完之後請一個不帶這段對話的 agent 獨立審了一次，加上自己重讀。找到並修掉的：

- **wasm 文件開新 window 會 panic**（3c-3 引入）：`ScriptHost::open_window` 拿掉之後每個 engine 都走共用的 `open_window`，Browser 說開了才向 engine 要 realm，wasm 不建 realm，那裡是 `expect`。現在 `FrameEngine` 有必填的 `OPENS_WINDOWS`，false 的 engine 不問 Browser 直接擋掉。
- **proxy 底下的 proxy 的記錄變孤兒**（2b 引入）：`frame_tree::with_below` 遇到遠端 frame 就不往下，iframe 被拿掉那條路也只清 iframe 自己那個 proxy 的記錄。兩處都改成照 `dom` 拆掉的清單。
- **local root 第一份文件就位只有 `dom_js` 做**：wasm 記下的要取代的 proxy、遠端的 parent 沒有作用。抽成 `Frames::local_root_committed`（第 35 條）。
- **名字、opener 換文件時只有 `dom_js` 帶**：wasm 的 local root 導覽後名字是空的。搬到 `Frame`（階段 6）。
- **local root 換文件時舊文件底下的 frame 不告訴 load sink**（做之前就是這樣）：那些 frame 的 realm 建的 blob URL 沒人撤銷。改走 `frames_gone`（第 38 條）。renderer 收到之後撤銷是既有的路，沒有從頭到尾的測試。
- 文件：`docs/architecture.md` 和三個 crate 的 README 有沒跟上的地方，補了。

查過、不用改的：`FrontHost`（成員函式的 host）沒轉的九個 hook。成員函式自己跑的 frame 操作只有 `window.open()`，它用的 hook 都有轉；其餘的在成員函式之後、engine 自己的 host 底下跑。寫在 `FrontHost` 的註解；之後有成員函式自己拆 frame 時要先補轉。

做錯過的判斷：決定第 39 條時說「wasm 子 frame 文件的資源不會送」，前提是錯的（wasm 根本沒有子 frame）；那個改動是去掉重複，不是修行為。3c-3 當時寫「wasm 沒有 host 可以問」也是錯的（上面第一項）。

### 行為和做之前不同的地方

給 script 或 Browser 看得到的在 RFC 的「和原本不同的行為」。另外這些看不到、或只影響測試的：

- 編號（page、frame）由 `dom` 發，`dom_wasm` 的從 1 開始（原本從 0）。
- 一個 page 只有一個 main frame（原本每個 local root、每個 proxy 各一個旗標）；新的 local root 只在它的 page 還沒有 main frame 時是 main frame。
- proxy 離開樹時底下的 proxy 的記錄一起拿掉（原本等 Browser 一個一個刪），`delete_remote_frame` 對已經跟著走的回 false；`close_page` 把 page 的 proxy 的 frame 從 `dom` 的樹拿掉。
- 同一個 token 的 proxy 再被告知一次時 page 和 parent 不變。
- frame 不在之後的遠端 window 沒有 token：對它的導覽、`close()`、`focus()`、`postMessage` 不送出（原本帶著舊 token 送，Browser 找不到就丟）。
- `<iframe>` 的文件在別的 process 時 `content_frame` 回它的遠端 frame（`content_document` 照樣是空的）。
- V8 的成員呼叫走到導覽、iframe 的 policy 改變這幾個操作時，原本是 `ScriptHost` 預設的空實作，現在會做。
- wasm 的 guest 在自己的呼叫裡 `focus()`、觸發 user activation，host 聽得到；不是 main frame 的 wasm local root 不再把 title 報成分頁的。
- 沒有 frame 的 window（只有測試直接建的 realm 有）設 `window.name` 不留：`dom_js` 的 `shadow_dom::events_go_through_slots` 在最上層用 `var name` 當迴圈變數，因此改成 `label`；`dom_core::a_documents_metadata_and_visibility` 的文件從 visible 變成 hidden。
- `retarget_openers` 的範圍從這個 process 最上層的 window 和 proxy 變成樹裡每個 frame（子 frame 沒有 opener，結果一樣）。
- wasm 的 script 請求：沒有 frame 顯示的文件的原本也經由 local root 送，現在照 V8 的不送。那種文件的 script 本來就不準備、不排請求；沒有測試證明沒有差別。

留著沒簡化的在 RFC 的「之後的可能」。

### V8 那幾步的先後（只能靠審查的）

操作搬到 `dom_api` 時，每一個列了搬之前和之後的步驟。`unload_frame`、`create_remote_frame` 沒有變。表記的是搬的當時：之後「清掉指向它們的 opener」那一步沒有了（opener 在 frame 上，frame 離開樹就讀不到），local root 換文件時舊文件底下的 frame 也改走 `frames_gone`。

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

各段的對照表比的是「上一段」，沒有一路比回 `main`。審核時對照 `main` 的 `dom_js/src/frames.rs` 讀出四處不同，都確認存在：

| 操作 | `main` | 現在 |
| --- | --- | --- |
| 子 frame 走了（`discard_child` → `frames_gone`）：告訴 Browser `frame_detached` | 停 worker、清 opener、告訴 load sink **之後** | 拿掉記錄時就說，**最前面**（`Frames::take_gone`） |
| 同上：拿掉 layout 的子 view | 重設 token、告訴 inspector **之前** | **之後**（`frames_gone` 回來才 `child_view_removed`） |
| 子 frame 換成 proxy（`swap_local_to_remote`）：建遠端 window | 停 worker、告訴 load sink **之前** | `frames_gone` **之後** |
| 同上：提早返回的條件 | parent 沒有 token | frame 沒有 DevTools token |

這幾步之間沒有跑 script 的地方（worker 的終止、load sink、client 都只是送訊息或改表），script 看不到差別；Browser 收到 `DidDetachFrame` 和撤銷 blob URL 的先後反了，兩者各自獨立（blob URL 用字串認、不經過 frame）。提早返回的條件兩邊都是「不該發生的狀態」。判斷是無害，沒有還原；沒有另外寫測試守這個順序。

### 量測

**`bench.py calls`**（每次呼叫 DOM 的指令數；第 19 條說階段 2 做完量一次），2b 和乾淨的 2a（另開 worktree 重編）比：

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

之後各段沒有再量：動的都是 frame 增刪、Browser 的訊息、導覽時才走的路，`context_of` 沒有再變。

**Speedometer**（2026-12-04，使用者要求，收尾前量一次）：對 `main`（`d464fa3f`），各 3 次、每次 10 個 iteration：20 個有效 suite 的幾何平均 1.000（+0.0%），各 suite -2.8% 到 +3.0%、區間都重疊；記憶體高峰 -3.2% 到 +2.1%。沒有看到變慢。每個 suite 的數字在 Speedometer 量測工具那份 RFC 的 `progress.md`。

### 不穩定的測試（2026-12-04，Linux x86_64，24 核）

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


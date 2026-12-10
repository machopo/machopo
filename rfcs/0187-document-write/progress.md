# RFC 0187 的進度：`document.write`、`document.open` 和 `document.close`

- 開始日期：2026-12-10
- 完成日期：2026-12-11（Linux x86-64，Fedora 45；`rust-toolchain.toml` 釘的 toolchain）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：parser 執行的 script 裡的 `write` 和 `writeln` | 完成 | 2026-12-10 |
| 第 2 階段 2a：frame 自己的文件的 `open()` 和 `close()` | 完成 | 2026-12-10 |
| 第 2 階段 2b：隱含的 `open`、寫進別的同源視窗的文件 | 完成 | 2026-12-11 |
| 第 2 階段 2c：沒有 frame 的文件 | 完成 | 2026-12-11 |
| 第 3 階段：收尾（三個引數的 `open`、導覽送出去時中止文件、WPT、文件） | 完成 | 2026-12-11 |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| parser 的輸入流 | 兩個輸入佇列：寫進來的排在還沒讀的輸入之前、停在寫進來的 `</script>` 時剩下的不丟、留下的在 parser 接著跑時先讀、tag 可以切在兩次呼叫或兩個佇列之間、寫進來的行數不算文件的；`Parser::close`：只收寫進來的文字的 parser 讀到結尾 | `cargo test -p html --test it document_write::` |
| 文件的狀態 | 遞迴深度（21 層、太深之後到最外層回傳為止都不寫）和 throw-on-dynamic-markup-insertion counter | `cargo test -p dom --test it scripts::` |
| 文件的狀態 | 文件打開時的狀態（載入狀態重設、不再是初始的 `about:blank`、no-quirks、初始 `about:blank` 留著建立者的 loader）和 listener 的清除（文件、shadow tree、視窗） | `cargo test -p dom --test it -- an_opened a_documents_listeners` |
| `write` / `writeln` | 呼叫回傳時已經 parse、寫進來的 inline script 當場跑（可以再寫）、外部 script 擋住後面的、`defer` 和 module 排到 parse 完、custom element 在 parser 停下時 upgrade、iframe 當場有 window、XML 和 XHTML 文件丟 `InvalidStateError`、parser 建 custom element 時丟、行號 | `cargo test -p dom_js --test it document_write::` |
| `write` / `writeln` | 沒有 insertion point 的 `write` 隱含 `open`（載入之後、載入中）；外部 script、module script 執行期間、parser 被中止過的不寫 | `cargo test -p dom_js --test it document_write::` |
| `open()` / `close()` | 清空和重寫、`close()` 回傳時 `interactive` 而其餘在 task、listener 清掉、換掉載入中的 parser（body 丟掉、它等的 script 放掉）、parser 的 script 裡和 unload 中不做事、XML 和建 custom element 時丟、寫進來的 script 裡 `close()`、等外部 script 時 `close()`、deferred script、樣式表擋住從 parser 之外寫進來的 inline script、一次寫進樣式表和 script 時 script 等樣式表（parser 自己的 script 寫的不等）、之前排的 `load` 作廢、`readystatechange` / `load` 的 listener 和 deferred script 裡再 `open()`、microtask 裡 `open()`（`</script>` 之後、建 custom element 之前）、quirks mode 和 iframe、iframe 的 `load` 裡打開的文件不再讓 iframe 發 `load` | `cargo test -p dom_js --test it document_write::` |
| `open()` / `close()` | 同源檢查看 entry realm（listener 的 realm，不是事件目標的）、沙箱關掉 script 的文件打開後照樣關、打開過的初始 `about:blank` 導覽後不重用 `Window`、停掉 `javascript:` 網址的導覽而已經送出的導覽的記錄留著 | `cargo test -p dom_js --test it -- document_open_ an_opened_initial` |
| `open()` / `close()` | `open()` 之後文件的網址（entry 文件的、拿掉 fragment；自己打開的不變；不指 origin 的只從同一個 page 拿）和給 frame client 的通知 | `cargo test -p dom_js --test it -- document_open_takes a_popups_document_opened` |
| `open()` / `close()` | 三個引數的 `open()` 是 `window.open()`（引數的個數選形式、不是 fully active 的文件丟 `InvalidAccessError`） | `cargo test -p dom_js --test it document_open_with_three` |
| entry realm | 每一種 callback 的 entry realm 是 callback 的 realm；`write` 隱含 `open` 時的同源檢查，unload 中和 parser 被中止過的文件不檢查就回傳 | `cargo test -p dom_js --test it document_domain::` |
| 沒有 frame 的文件 | script 建的、frame 已經移除的文件的 `open()`、`write()`、`close()`：清空、不跑 script、`interactive` 同步而 `DOMContentLoaded` 和 `complete` 在 task、沒有 `load`、重新打開就沒有前一次的收尾、每份文件各有 parser、parser 跟著打開它的 frame | `cargo test -p dom_js --test it -- document_write:: a_document_no_frame` |
| 導覽 | 導覽送出去時中止文件：還在 parse 的（之後的 `open`、`write` 不做事、後面的不讀、body 不收）、等 deferred script 的、等 `load` 的、script 建的 parser、父文件設 `<iframe src>`、`reload()`；載入完的、host 沒收下的、Browser 不載入的 scheme 不中止 | `cargo test -p dom_js --test it -- a_navigation a_reload_aborts an_iframe_navigated_by_its_src` |
| 導覽 | 正在 unload 的文件的 frame 被移除時不再 unload 一次 | `cargo test -p dom_js --test it a_frame_removed_as_its` |
| Browser | 網址的三條規則、bad message、停掉頁面要求的導覽（使用者的不停）、frame 和 session history 的網址、子 frame 的導覽被停之後父文件的 `load` 不再等它 | `cargo test -p browser -- a_document_opened opening_a_document a_child_document_opened a_bad_message_ends` |
| WPT | `document-write/`、`document-writeln/`、`opening-the-input-stream/`、`closing-the-input-stream/` | `python3 scripts/test.py wpt html/webappapis/dynamic-markup-insertion/` |
| 示範頁和情境 | `about:demo` 的 script 區塊：一行是 `document.write` 寫的（寫進來的 script 在 `write` 回傳之前跑）；一行示範 `open()`、`write()`、`close()` 一個 iframe 的文件和它的 `readyState`，以及載入之後沒有 `open()` 的 `write()` 把它重新打開 | `python3 scripts/test.py scenarios demo-script` |

## 做過的檢查

2026-12-10 到 2026-12-11，Linux x86-64（Fedora 45）。每一階段的 mutation spec（`mutants-stage1.toml`、`-stage2a`、`-stage2b`、`-stage2c`、`-stage3`）在結果都記進這裡、確認檔案還原（`target/mutate/originals/` 是空的）之後刪掉；要看的話在 git 的歷史裡。

### 最後的檢查（2026-12-11，最後一次改程式之後）

- `cargo test --workspace`：6972 個通過、0 個失敗、1 個 ignored。`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`：都過。
- `python3 scripts/test.py scenarios`：123 runs，0 個失敗。
- WPT 的四個目錄加 `replace-before-load/` 和改到預期結果的測試（98 個測試、327 個檢查）不帶更新連跑 3 次：0 個非預期結果。

### merge 之前，rebase 到 `main` 之後（2026-12-11）

`main` 這段時間多了 16 個 commit（Blob 的 structured clone、IndexedDB 的 Blob、Web Streams）。rebase 有三處衝突：`docs/architecture.md` 的表格（兩邊改不同列）、`rfcs/README.md` 的索引、`browser` 的 `navigation_controller.rs`（`did_commit_same_document` 被拆成兩個函式，和加在旁邊的 `did_open_document` 撞在一起；解的時候把 `did_open_document` 放到它自己的位置，原本它插在別的函式的 doc comment 和函式之間）。rebase 之後重跑：

- `cargo test --workspace`：7049 個通過、0 個失敗、2 個 ignored。`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/sanity.py` 的七項：都過。
- `python3 scripts/test.py scenarios`：124 runs，0 個失敗。
- WPT：`html/webappapis/dynamic-markup-insertion/`、`navigating-across-documents/`、`html/browsers/history/`、`origin/`、`sandboxing/`、`custom-elements/`、`the-script-element/`、`dom/events/`、`navigation-timing/`，加 `main` 新收的 `streams/` 和 `IndexedDB/`：1835 個測試、15090 個檢查，6 個非預期。5 個是下面「WPT」記的、原本就有的（`EventListener-incumbent-global-1`、`-2`、`event-global.html` 的第 2 項）。另 1 個：`the-script-element/moving-between-documents/before-prepare-iframe-success-empty-src-classic.html` 失敗一次（`Script error event fired unexpectedly`）；那個目錄單獨跑 4 次、`the-script-element/` 加 `streams/` 一起跑 5 次都沒有再出現。讀它的 helper：測試要在來源 iframe 的 parser 走到那個 script 之前把它搬走（helper 的註解寫「maximal margin before the source parser reaches #prepare-a-script」），來不及時 parser 先 prepare 了 `src` 是空的 script、發 `error`。判斷是機器忙時測試自己的時間差（清單的註解已經記著同一個目錄的兩個 after-prepare 測試「只是通常會過」），這是讀程式推的，沒有另外證明；預期結果沒有動。

### 新的測試

- `crates/html/tests/it/document_write.rs`（8 個）：`Parser::write`、`write_later`、`close`。
- `crates/dom/tests/it/`：`scripts.rs` 2 個（遞迴深度、counter）、`frames.rs` 2 個、`events.rs` 1 個（文件打開時的狀態、listener 的清除）。
- `crates/dom_js/tests/it/document_write.rs`（56 個）：一份文件照 host 的方式載入（`DocumentLoader` 加 `document_loader::parse`；`Page::tasks()` 跑到期的 DOM task），在 parser 執行的 script、timer、listener 裡呼叫四個成員；`open()` 在各個時機；沒有 frame 的文件；導覽送出去時的中止。
- `crates/dom_js/tests/it/`：`document_domain.rs`（同源檢查和 entry realm、沙箱的 scripting、`every_callback_is_called_in_its_own_realm`）、`frames.rs`（打開過的初始 `about:blank`、`open()` 之後的網址和通知、`javascript:` 網址的導覽、parser 跟著打開文件的 frame、unload 一次、`<iframe src>` 的中止）、`window_open.rs`（彈出視窗的文件的網址、三個引數的 `open`）。
- `crates/browser`：`frame_tree` 的單元測試 1 個（網址的三條規則），`tests/it/navigation.rs` 2 個（停掉頁面要求的導覽、子 frame 的導覽被停之後父文件的 `load`），bad message 的表多 2 列。

### 實作時和草稿不同、或草稿沒寫到的地方

正文已經照改；這裡留著是怎麼發現的。

- **寫進來的 inline script 不等樣式表**：規範只讓 script nesting level 不大於 1 的 parser 的 inline script 被擋，草稿寫錯。
- **成員的 script host（`FrontHost`）不轉交「跑 classic script」和「開始抓 module graph」**，寫進來的 script 因此沒有執行（`dom_js` 的測試抓到）；各加一個轉交。
- **XHTML 文件**用 HTML parser 讀、旗標是 HTML 文件，`write` 沒有丟例外（WPT 的 `document.write-01.xhtml`、`document.writeln-01.xhtml` 抓到）；改成另外看 content type。
- **entry realm 原本是錯的**：engine 呼叫事件 listener 時沒有進入 callback 的 realm，V8 的 entered context 是發事件的那個 task 的；`open()` 的同源檢查因此看錯對象（WPT 的 `document_domain_setter.html` 整個逾時抓到）。先改事件 listener（2a），再改其餘每一種 callback（2b，已決定的事項第 8 條）。
- **子 frame 的初始 `about:blank` 被 `open()` 之後找不到 loader**：它靠「初始的 `about:blank`」旗標沿建立者找 browser 那一側的 loader，旗標清掉之後送的請求讓 Browser 以 `UnknownLoader` 結束 renderer（WPT 的 `open-with-defer-script-during-initial-about-blank-load.html` 抓到）。
- **舊 parser 等著的 script 要放掉**（它們擋著文件的 `load`）、**之前排的 `load` task 作廢**、**寫進來的 script 裡呼叫 `close()` 要延後到最外層的 `write` 回傳之前**：草稿都沒寫到。
- **`write` 的迴圈不送樣式表的請求**：mutation test 發現的，見下面。
- **Browser 對網址的檢查不只比 origin**：`about:demo` 寫進它的 iframe 時，iframe 的文件拿到 `about:demo`，這個網址不指 origin，照「和 frame 的 origin 相同」會被當成 bad message（`browser` 的 `process_swap::a_page_of_the_browsers_own_is_a_site_of_its_own` 逾時抓到）；改成三條規則（已決定的事項第 6 條）。
- **DOM 裡沒有還排著的導覽請求要丟**：請求在要求它的那個操作結束時就送出去了，停導覽全部是 Browser 的事；後來發現 Browser 不知道的 `javascript:` 網址的兩種導覽停不到，補在 renderer（已決定的事項第 7 條）。
- **active parser was aborted 不清掉**：草稿寫「`open` 成功時清掉」，但規範的 `open` 在它設著時不會成功；Blink、WebKit 也不清。
- **console 的警告沒有做**：`dom_api` 沒有留 console 訊息的路；記成限制。
- **`set_document_url` 的 debug 檢查放寬**：原本斷言「文件的 origin 是 tuple 時新網址也要是」，`http:` 的文件被 `about:blank` 的 iframe 裡的 script 打開時拿到 `about:blank`。
- **沒有 frame 的文件的 parser 放在打開它的 frame 的記錄上、存的是 `Parser`**（不是全域一張表、不是 `DocumentLoader`）；收尾的 task 是 DOM 的一種新的 element task（`ElementTaskKind::DocumentEnd`）；frame 已經移除的文件 `close()` 之後停在 `interactive`（已決定的事項第 4 條）。
- **三個引數的 `open`** 讓 `for_each_member!` 的一個 overload 的兩個形式分類不同（回傳 `WindowProxy` 的算成 wasm guest 拿不到的）：`dom_wasm` 的 `a_guest_gets_the_plain_members` 原本同名的形式一起比，改成逐個形式比。WIT 的清單沒有變。
- **文件正在 unload 時它的 frame 被移除，`pagehide`、`unload` 發了第二次**（WPT 的 `ignore-opens-during-unload.window` 抓到）：`frame_ops::unload_frame` 對已經在 unload 的文件不再發。Blink 的 `Document::DispatchUnloadEvents` 有同樣的守門（讀原始碼）。
- **導覽送出去時中止文件的例外**：照 Blink 全部中止時，`crates/browser` 的 7 個導覽測試逾時（頁面用 `location.href = 'machoporeport:…'` 回報，Browser 不載入這個 scheme）；照 Gecko 加了例外（已決定的事項第 11 條）。Blink 沒有例外原本只是讀原始碼，之後實測確認：本機的 Chromium 158.0.8127.88 實測（2026-12-11；iframe 裡載入中的頁面把 `location.href` 設成沒有人處理的 scheme）：setter 回傳時 `readyState` 已經是 `complete`，接著的 `document.write` 不做事，後面的元素和 script 都沒有，`DOMContentLoaded` 和 iframe 的 `load` 都不發（同一頁不導覽的對照：全部照常）。Gecko 的是讀原始碼，沒有實測。parser 正在建 custom element 時 constructor 要求導覽，這一輪交給 parser 的內容會讀到下一個 `</script>`（那個 script 不跑）：tokenizer 在一輪裡停不下來，記成限制。

### Mutation test

`python3 scripts/test.py mutate --keep-going`，五份 spec 共 205 條；沒抓到的都補了測試或拿掉了多餘的程式，最後每一條都抓到。

- **第 1 階段**（41 條）：`html` 7 條（兩個佇列的先後、留下的有沒有讀、行號的三處）、`dom` 6 條（深度的上限、太深之後的持續、最外層清掉、離開時減一、counter 的方向和門檻）、`dom_js` 28 條（element queue 的先後、`write` 的每個步驟、`parse` 的 nesting level、`execute_inline` 的 `currentScript` 和行號、`FrontHost` 的兩個轉交、engine 建 custom element 時的 counter）。原本 43 條，2 條沒抓到，是同一件事：`write` 的迴圈多呼叫一次「跑 iframe 接上的步驟」，拿掉之後測試照過（engine 每次要跑 script 之前本來就先跑），所以那個呼叫是多餘的，連同它的 mutant 拿掉。為 mutation test 補的測試：nesting level 回到 0、同一段裡兩個 custom element 的先後、外部 script 當場送出請求、module script。
- **2a**（56 條）：`dom` 11 條（`open_document` 重設的每個狀態、初始 `about:blank` 的 loader、listener 的清除）、`html` 1 條、`dom_js` 44 條（loader 的欄位、`generation`、`end_pending` 的 task、`load` task、`open()` / `close()` / `write` 的步驟、進入 callback 的 realm、樣式表）。第一輪 2 條沒抓到，都是真的缺口，補了測試：`close()` 沒讓 parser 讀到結尾（`close_reads_to_the_end_of_what_is_written`）；`</script>` 之後的 microtask 裡 `open()`、少了那裡的 `generation` 檢查（加「之後還能再寫」）。另一條「拿掉 parser 自己的 script 寫的 inline script 不等樣式表的條件」沒抓到，原因是 **`write` 的迴圈不送樣式表的請求**，條件的另一半永遠成立：這是和規範不同的行為，補上（`ScriptHost::send_sheet_fetches`）之後加 2 個測試，3 條都抓到。規劃 mutant 時拿掉的多餘程式：`erase_document_listeners` 裡比對視窗的文件、`close()` 的 `|| loader.ended`、`end_if_closed` 裡跑 reaction。
- **2b**（58 條）：進入 realm 的 11 個呼叫點各一條（都由 `every_callback_is_called_in_its_own_realm` 抓到）、`dom` 7 條、`write` / `open` 的步驟、網址 8 條、counter、`fire_iframe_load`、renderer 送訊息 1 條、Browser 13 條、`javascript:` 網址的導覽 4 條。第一輪 5 條沒抓到：`write` 裡「parser 被中止過就回傳」和「unload 中就回傳」（`open` 的步驟也檢查，只差在有沒有先做同源檢查；補測試）、「兩份文件都沒有 page 時當成同一個 page」（補測試：移除了的 iframe 的 function 當 timer 呼叫 `open()`）、Browser 停掉導覽之後沒送 `NavigationDropped`（補 `a_child_document_opened_no_longer_holds_its_parents_load`）；第 5 條是 Browser 停掉導覽之後沒呼叫 `NavigationController::did_stop`，只是把不會再被查到的 pending 記錄拿掉、只影響記憶體，從 spec 拿掉。
- **2c**（24 條）：都抓到（收尾的 task、`Frames` 的表、`open` / `write` / `close` 和收尾的每一步）。規劃時拿掉的多餘程式：`close()` 裡「有沒有 frame 顯示」的旗標、`open` 先確認放 parser 的 frame 在不在。
- **第 3 階段**（26 條）：三個引數的 `open` 5 條、unload 一次 1 條、導覽時中止 20 條。中止的第一輪 2 條沒抓到：「之後來的 body 還留著」（測試裡 body 已經結束才中止，改成還沒結束時中止）、「文件的 load 沒有記成結束」（測試在 script 跑完之後再檢查一次 load）；補強之後都抓到。
- 沒有做成 mutant 的，和原因：`erase_listeners` 清掉還沒編譯的 handler 的原始碼、`DocumentLoader::cancel` 丟掉輸入和放掉等著的 script（只影響記憶體）；`reopen` 清掉 `parse_task`（留著的話舊的 task 多跑一次 `parse`，新的 parser 沒有輸入、不做事）；`send_sheet_fetches` 借 layout 判斷 `media`（測試的 `Page` 沒有 layout，一律當成符合；和 `parse` 那條路是同一段程式）；沒有 frame 的文件的 parser 跟著 frame 的記錄釋放（欄位放在哪裡決定的，沒有一行程式可以弄壞，`a_document_no_frame_shows_loses_its_parser_with_the_frame_that_opened_it` 看得到）。

### WPT

- **收進清單的**：`html/webappapis/dynamic-markup-insertion/` 的 `document-write/` 和 `document-writeln/`（91 個測試）、`opening-the-input-stream/` 和 `closing-the-input-stream/`（56 個測試、168 個 subtest）；`the-script-element/` 原本因為 `document.write` 沒收的 4 個（`load-error-events-3.html`、`script-onerror-insertion-point-1` / `-2`、`script-onload-insertion-point.html`，全過）。`fetch/metadata/` 裡因為 `document.open()` 沒收的沒有動。
- **`opening-the-input-stream/` 不通過的 11 個測試**，各有預期結果和原因註解：沒有 `beforeunload`（4 個測試的 6 項）、unload 時不發 `visibilitychange`（3 項）、沒有 `WebSocket`（2 項）、`BarProp`（1）、`innerText`（1）、不是 fully active 的文件的 `location.href`（1，見下面「順帶發現」）、沒有 `window.stop()`（`aborted-parser.window`）；`abort-while-navigating.window`、`abort-refresh-immediate.window` 標成 `disabled`：`open()` 不中止文件的請求，subtest 等不到、測試頁的 `load` 不發，會等到 runner 的外部逾時（查過不是 crash、bad message 或卡死）。
- **`document-write/` 還有預期失敗的**：`custom-elements/parser/parser-constructs-custom-element-in-document-write.html` 的「`connectedCallback` 在子節點加進來之前呼叫」（已決定的事項第 3 條的代價）；`navigating-across-documents/012.html` 的一項（`expected "href" but got "write"`；Chromium 的 `012-expected.txt` 是同一句失敗，Firefox 的 `012.html.ini` 也標 FAIL，2026-12-10 從兩邊的 repo 讀的）。
- **清單裡原本就有、因為這份變好的**（預期結果更新或刪掉）：
  - 第 1 階段：`navigating-across-documents/011.html`、`the-history-interface/008.html`、`the-script-element/async_009.htm`、`serializing-html-fragments/escaping.html`（之後 2c 再多一項）、`custom-elements/parser/` 的兩個從 ERROR 變成有結果。
  - 2a：多 26 個 subtest 通過，3 個測試從 ERROR 變成 OK；預期結果檔刪掉的 9 個（`css/css-transitions/dynamic-root-element.html`、`css/cssom/computed-style-002` 到 `-004`、`document_domain_setter.html`、`fragment-parse-form-owner-001.html`、`navigation-timing/` 的兩個 `document-open` 測試、`selection/Document-open.html`）。
  - 2b：32 個測試（47 行 `expected: FAIL` 拿掉，27 個預期結果檔刪掉）：`document-write/` 的 `047`、`contentType.window`、`iframe_001` 到 `009`、module 的 5 個、`mutation-observer`；`custom-elements/` 的 6 個；`EventListener-handleEvent-cross-realm.html`；`html/browsers/history/` 的 7 個；`sandbox-document-open-mutation.window`。
  - 第 3 階段：`custom-elements/throw-on-dynamic-markup-insertion-counter-construct.html`、`-reactions.html`（三個引數的 `open`）；`replace-before-load/` 的 `location-assign.html`、`location-setter.html`、`window-open-self.html`（載入中要求導覽的文件不再發 `load`）；`closing-the-input-stream/load-event-after-location-set-during-write.window`（之前時過時不過：文件的收尾和新文件的 commit 誰先到）。
- **回歸**：每一段都跑已登記的相關目錄。最後一次（導覽時中止之後）：`html/browsers/` 整個、`html/dom/`、`html/syntax/`、`domparsing/`、`custom-elements/`、`dom/events/`、`dom/nodes/`、`css/cssom/`、`html/semantics/scripting-1/`、`the-iframe-element/`、`webmessaging/`、`navigation-timing/`、`performance-timeline/`、`html/webappapis/` 的幾個目錄，加清單裡其他呼叫 `open` / `close` / `write` 的 55 個測試：2985 個測試、94704 個檢查，沒有退步。
- **非預期但不是這份造成的**，預期結果沒有動（在沒有這些改動的 `6e0b4066` 上結果相同，用另一個 worktree 編）：`dom/events/EventListener-incumbent-global-1.sub.html`、`-2`（預期 TIMEOUT，現在一個 subtest 失敗）；`dom/events/event-global.html` 的第 2 項、`history-traversal/api-availability.html`（預期 FAIL，現在通過）；`the-iframe-element/` 的 4 個 sandbox 下載的 tentative 測試（9 個 subtest 預期 FAIL、現在通過，`iframe_sandbox_navigation_download_allow_downloads.sub.tentative.html` 預期 OK、現在 TIMEOUT）；`intersection-observer/cross-origin-iframe.sub.html` 的「First rAF」；`html/dom/elements/global-attributes/dir_auto-pre-N-between-Rs.html`、`dir_auto-pre-mixed.html` 兩個 reftest（預期失敗、現在通過）。
- **`the-iframe-element/iframe_sandbox_allow_top_navigation_by_user_activation_with_user_gesture.html` 單獨跑時過時不過**（TIMEOUT）。失敗的 log 裡有 `[uncaught] (in promise) Error: element click intercepted error`：`test_driver.bless` 的點擊被 WebDriver 判成被擋住，測試等的訊息不來。把第 3 階段的兩個行為改動（中止文件、不重複 unload）都編掉再跑 8 次：3 次逾時；只編掉中止：8 次裡 6 次；都留著：9 次裡 5 次。所以不是這兩個改動造成的；沒有在 `6e0b4066` 上重跑，更早有沒有不知道。沒有動、沒有改它的預期結果。

### `about:demo` 和情境

- script 區塊多兩行（驗收表的最後一列），`tests/scenarios/demo-script.txt` 檢查它們的文字。頁面多了內容，後面的東西往下移：開 `about:demo` 的情境每一段都重跑，最後一次是整套（上面「最後的檢查」）。
- 沒有 frame 的文件、三個引數的 `open`、導覽時中止文件沒有加：在頁面上沒有可以放著看的結果，由測試和 WPT 守。

### 效能和 fuzz

- `python3 scripts/bench.py calls`，和沒有這些改動的 `6e0b4066`（在 `../machopo-against` 量）比每次呼叫的指令數。2a 之後：沒有變多（`dispatchEvent` 3466 → 3466、`addEventListener` 650 → 644、`firstChild` 139 → 138、`nodeType` 109 → 109、`getAttribute` 390 → 374、`setAttribute` 878 → 878、`appendChild` 1578 → 1578、`createElement` 1285 → 1285）。2b 之後：`dispatchEvent` 3466 → 3567（多 101 條，2.9%），其他項目沒有變多；多的是 script 分派的事件呼叫 listener 之前比 callback 的 realm（V8 的 `GetCreationContext`），把那一個呼叫點暫時改回不比量到 3458。照已決定的事項第 8 條留著。2c 和第 3 階段沒有動每次呼叫都會走的路，沒有重量。
- `python3 scripts/test.py browser fuzz`（2b：Browser 多處理一種 renderer 的訊息；fuzzer 從位元組解碼訊息，新的那種自動涵蓋）：5 分鐘、247042 次，沒有失敗。之後沒有再動 Browser 處理訊息的程式。

### 順帶發現、沒有修的

不是這份的問題，等人決定怎麼處理：

- **custom element 的 reaction 在還有 mutation record 沒送出時執行，裡面第一個會丟例外的 DOM 呼叫回傳 `undefined`、沒有例外**（`every_callback_is_called_in_its_own_realm` 一開始因此看到 reaction 裡的 `open()` 「成功」）。讀程式看到的：callback 跑完 `M::call` 之後才 `front.report()`，report 裡排 mutation 的 microtask 時例外還掛著就呼叫 V8；V8 在那裡把例外清掉是推測，沒有驗證。測試先把 mutation observer 斷開避開它。
- **`location.href` 在不是 fully active 的文件上回 `about:blank`**（`location.rs` 的 `relevant_document`），Blink 回文件的網址；WPT 的 `url.window` 的「active but not fully active」因此失敗（`open()` 沒有改網址，`document.URL` 那一行通過）。
- 上面 WPT 的兩條：`main` 上原本就非預期的那幾個測試，和時過時不過的 sandbox 測試。

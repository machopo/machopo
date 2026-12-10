# RFC 0187 的進度：`document.write`、`document.open` 和 `document.close`

開始日期：2026-12-10

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：parser 執行的 script 裡的 `write` 和 `writeln` | 完成（和第 2 階段一起 merge） | 2026-12-10 |
| 第 2 階段 2a：frame 自己的文件的 `open()` 和 `close()` | 完成 | 2026-12-10 |
| 第 2 階段 2b：隱含的 `open`、寫進別的同源視窗的文件 | 待開始 | |
| 第 2 階段 2c：沒有 frame 的文件 | 待開始 | |
| 第 3 階段：收尾（三個引數的 `open`、WPT、文件） | 待開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| parser 的兩個輸入佇列：寫進來的排在還沒讀的輸入之前、停在寫進來的 `</script>` 時剩下的不丟、留下的在 parser 接著跑時先讀、tag 可以切在兩次呼叫或兩個佇列之間、寫進來的行數不算文件的 | `cargo test -p html --test it document_write::` |
| 遞迴深度（21 層、太深之後到最外層回傳為止都不寫）和 throw-on-dynamic-markup-insertion counter | `cargo test -p dom --test it scripts::` |
| `document.write` / `writeln`：呼叫回傳時已經 parse、寫進來的 inline script 當場跑（可以再寫）、外部 script 擋住後面的、`defer` 和 module 排到 parse 完、custom element 在 parser 停下時 upgrade、iframe 當場有 window、沒有 insertion point 時不做事、XML 和 XHTML 文件丟 `InvalidStateError`、parser 建 custom element 時丟、行號 | `cargo test -p dom_js --test it document_write::` |
| `about:demo` 的 script 區塊有一行是 `document.write` 寫的，寫進來的 script 在 `write` 回傳之前跑 | `python3 scripts/test.py scenarios demo-script` |
| `Parser::close`：只收寫進來的文字的 parser 讀到結尾 | `cargo test -p html --test it document_write::close_ends` |
| 文件打開時的狀態（載入狀態重設、不再是初始的 `about:blank`、no-quirks、初始 `about:blank` 留著建立者的 loader）和 listener 的清除（文件、shadow tree、視窗） | `cargo test -p dom --test it -- an_opened a_documents_listeners` |
| `document.open()` / `close()`：清空和重寫、`close()` 回傳時 `interactive` 而其餘在 task、listener 清掉、換掉載入中的 parser（body 丟掉、它等的 script 放掉）、parser 的 script 裡和 unload 中不做事、XML 和建 custom element 時丟、寫進來的 script 裡 `close()`、等外部 script 時 `close()`、deferred script、樣式表擋住從 parser 之外寫進來的 inline script、一次寫進樣式表和 script 時 script 等樣式表（parser 自己的 script 寫的不等）、之前排的 `load` 作廢、`readystatechange` / `load` 的 listener 和 deferred script 裡再 `open()`、microtask 裡 `open()`（`</script>` 之後、建 custom element 之前）、quirks mode 和 iframe | `cargo test -p dom_js --test it document_write::` |
| `open()` 的同源檢查看 entry realm（listener 的 realm，不是事件目標的）、沙箱關掉 script 的文件打開後照樣關、打開過的初始 `about:blank` 導覽後不重用 `Window` | `cargo test -p dom_js --test it -- document_open_ an_opened_initial` |
| `about:demo` 的 script 區塊有一行示範 `open()`、`write()`、`close()` 一個 iframe 的文件和它的 `readyState` | `python3 scripts/test.py scenarios demo-script` |
| WPT 的 `document-write/` 和 `document-writeln/` | `python3 scripts/test.py wpt html/webappapis/dynamic-markup-insertion/document-write/ html/webappapis/dynamic-markup-insertion/document-writeln/` |

## 做過的檢查

### 第 1 階段（2026-12-10，Linux x86-64）

**新的測試**

- `crates/html/tests/it/document_write.rs`（7 個）：`Parser::write` 和 `write_later`。
- `crates/dom/tests/it/scripts.rs` 加 2 個：遞迴深度、throw-on-dynamic-markup-insertion counter。
- `crates/dom_js/tests/it/document_write.rs`（17 個）：一份文件照 host 的方式載入（`DocumentLoader` 加 `document_loader::parse`），在 parser 執行的 script 裡呼叫。

**實作時和草稿不同的地方**（正文已經照改）

- 寫進來的 inline script 不等樣式表：規範只讓 script nesting level 不大於 1 的 parser 的 inline script 被擋，草稿寫錯。
- 成員的 script host（`FrontHost`）原本不轉交「跑 classic script」和「開始抓 module graph」，寫進來的 script 因此沒有執行（`dom_js` 的測試抓到）；各加一個轉交。
- ignore-destructive-writes counter 和 active parser was aborted 移到第 2 階段：它們只決定隱含的 `open`，這一階段沒有測得到的效果。
- XHTML 文件用 HTML parser 讀、旗標是 HTML 文件，`write` 沒有丟例外（WPT 的 `document.write-01.xhtml`、`document.writeln-01.xhtml` 抓到）；改成另外看 content type。
- `Written::new` 原本自己擋空字串，html5ever 的佇列本來就不收空的，拿掉。
- insertion point 的判斷原本多看「parser 在不在」和「loader 是不是這份文件的」，兩者在 nesting level 大於 0 時一定成立，寫不出會失敗的測試，拿掉。

**Mutation test**（`mutants-stage1.toml`，43 條；`python3 scripts/test.py mutate --keep-going`）

- 41 條抓到：`html` 7 條（兩個佇列的先後、留下的有沒有讀、行號的三處）由 `html` 的 `document_write::` 抓到；`dom` 6 條（深度的上限、太深之後的持續、最外層清掉、離開時減一、counter 的方向和門檻）由 `dom` 的 `scripts::` 抓到；其餘 28 條（element queue 的先後、`write` 的每個步驟、`parse` 的 nesting level、`execute_inline` 的 `currentScript` 和行號、`FrontHost` 的兩個轉交、engine 建 custom element 時的 counter）由 `dom_js` 的 `document_write::` 抓到。
- 2 條沒抓到，都是同一件事：`write` 的迴圈裡多呼叫一次「跑 iframe 接上的步驟」（為它加的 `ScriptHost::update_elements` 和 `FrontHost` 的轉交）。拿掉之後 `a_written_iframe_has_its_window_at_once` 照過：engine 每次開 scope 要跑 script 之前本來就先跑這些步驟（`dom_js` 的 `state.rs`）。所以那個呼叫和那個轉交是多餘的，已經移除，不是測試的缺口。移除後剩 41 條，改到名稱的那一條重跑過，抓到。
- 為了 mutation test 補的測試：寫了 script 的 script 跑完之後 nesting level 回到 0（`nothing_is_written_with_no_insertion_point`）、同一段裡兩個 custom element 的先後和寫完之後還能再寫（`a_written_custom_element_is_upgraded_in_the_call`）、外部 script 當場送出請求（`a_written_external_script_is_asked_for_at_once`）、module script（`a_written_module_script_runs_after_parsing`）。

**WPT**

- 試跑（`test.py wpt --all`，加進清單之前）：`document-write/` 和 `document-writeln/` 共 91 個測試，64 個整個通過。看失敗時找到上面那個 XHTML 的問題，修完再跑是 66 個。
- 加進 `tests/wpt/include.txt`，預期結果用 `MACHOPO_UPDATE_EXPECTATIONS=1` 產生後逐個看過：91 個測試，66 個整個通過，21 個有預期失敗的 subtest（共 29 個 subtest；另外 68 個 subtest 通過），4 個 `disabled`。再跑一次不帶更新：0 個非預期結果。
  - 21 個有失敗的，都在等第 2 階段：19 個呼叫 `open` 或 `close`（`iframe_001`–`009`、`049`、`050`、`document.write-02`、`document.writeln-02`、`-03`、`contentType.window`、`module-delayed`、`module-static-import`、`module-static-import-delayed`），其餘是在沒有 insertion point 時寫（`047` 在 `load` 之後、`mutation-observer` 在 microtask 裡、`write-active-document` 寫進別的 frame 載入完的文件）。
  - 4 個 `disabled`（`module-dynamic-import`、`module-tla-delayed`、`module-tla-immediate-promise`、`module-tla-import`）：frame 裡的 module 在 `write` 之後呼叫 `document.close()`，還沒有，丟例外，測試等的事件不會來，每次都等到逾時。第 2 階段打開。
- 清單裡原本就有、也呼叫 `document.write` 的 43 個測試（用腳本從清單的檔案裡找），跑過一次，8 個的結果變了，預期結果照改：
  - 整個通過、預期結果檔刪掉：`navigating-across-documents/011.html`、`the-history-interface/008.html`、`the-script-element/async_009.htm`。
  - `serializing-html-fragments/escaping.html`：多通過一個 subtest（剩下兩個：`template.innerHTML`，和要 `open` 的那個）。
  - `navigating-across-documents/012.html`：從 ERROR 變成一個 subtest 失敗（`expected "href" but got "write"`）。連結是在 parser 執行的 script 裡點的，寫進來的 script 的訊息先到。Chromium 的 `012-expected.txt` 是同一句失敗，Firefox 的 `012.html.ini` 也標 FAIL（2026-12-10 從兩邊的 repo 讀的），所以照記，不是我們的問題。
  - `custom-elements/parser/parser-constructs-custom-element-in-document-write.html`：從 ERROR 變成 2 個 subtest 過 1 個；失敗的是「`connectedCallback` 在子節點加進來之前呼叫」，是已決定的事項 3 的代價（`docs/limitations.md` 有記）。
  - `custom-elements/parser/parser-uses-registry-of-owner-document.html`：從 ERROR 變成 10 個 subtest 過 5 個；失敗的 3 個是 XML 文件的 `innerHTML`（沒有 XML parser，和這份 RFC 無關，之前被 ERROR 蓋住），2 個是寫進別的視窗載入完的文件（第 2 階段）。
  - `sandboxing/window-open-blank-from-different-initiator.html`：照舊逾時，只是停的地方不同（原本 `write` 不存在、第一個 subtest 失敗；現在 `write` 不做事、第一個 subtest 等不到訊息）。第 2 階段再看。

**`about:demo` 和情境**

- `about:demo` 的 script 區塊多一行：一個 script 在 parser 停在它身上時用 `document.write` 寫出那一行，寫進來的 script 在 `write` 回傳之前就加了一句。`tests/scenarios/demo-script.txt` 檢查那一行的文字。
- 頁面多了一行，後面的東西都往下移：開 `about:demo` 的 37 份情境都跑過（`test.py scenarios`，46 個 run），全過。

**階段結束的檢查**

- `cargo test --workspace --no-fail-fast`：67 個 binary，6914 個測試通過，0 個失敗，1 個 ignored。第一次跑有 1 個失敗：`dom_wasm` 的 `wit::a_guest_gets_the_plain_members` 列出 wasm guest 拿不到的成員，`Document.write` 和 `writeln`（不定個數的字串引數）不在清單裡；補進清單和理由。WIT 本身沒有變（這兩個成員不在凍結的清單，也不在加的清單）。
- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`：都過。

### 第 2 階段 2a（2026-12-10，Linux x86-64）

**新的測試**

- `crates/dom_js/tests/it/document_write.rs` 加 23 個：`open()`、`close()` 的每一步，和 `open()` 在各個時機（載入中、`readystatechange` / `load` 的 listener、deferred script、parser 的兩個 microtask checkpoint、unload）；`Page::tasks()` 跑到期的 DOM task（`document_loader::run_dom_task`）。
- `crates/dom_js/tests/it/document_domain.rs` 加 2 個（同源檢查和 entry realm、沙箱的 scripting），`frames.rs` 加 1 個（打開過的初始 `about:blank` 不重用 `Window`）。
- `crates/dom/tests/it/frames.rs` 加 2 個、`events.rs` 加 1 個；`crates/html/tests/it/document_write.rs` 加 1 個（`Parser::close`）。

**實作時和草稿不同、或草稿沒寫到的地方**（正文已經照改）

- **同源檢查提前到這一段**（草稿放在 2b）：`open()` 不擋的話，WPT 的 `document_domain_setter.html` 裡不該成功的 `open()` 成功、iframe 回到 `loading`、上層的 `load` 等不到，整個測試逾時。
- **entry realm 原本是錯的**：engine 呼叫事件 listener 時沒有進入 callback 的 realm，V8 的 entered context 是發事件的那個 task 的。現在最外層的 listener 呼叫之前先進入 callback 的 realm（`dom_js` 的 `call_listener`）。timer、`requestAnimationFrame`、observer 等其他 callback 還沒照做，排在 2b。
- **子 frame 的初始 `about:blank` 被 `open()` 之後找不到 loader**：它靠「初始的 `about:blank`」旗標沿建立者找 browser 那一側的 loader，旗標清掉之後送的請求讓 Browser 以 `UnknownLoader` 結束 renderer（WPT 的 `open-with-defer-script-during-initial-about-blank-load.html` 抓到）。`Cx::open_document` 清旗標之前先把找到的 loader 記到文件上。
- **舊 parser 等著的 script 要放掉**：pending 的 parser script 擋著文件的 `load`，`open()` 丟掉它們時要解除（`release_scripts`，和 `abort_scripts` 共用）。
- **之前排的 `load` task 作廢**：`WindowLoad` 的 task 看「`load` 排了」的旗標，`open_document` 清掉它；`load` 的 listener 裡 `open()` 時 task 的後半也不做。
- **寫進來的 script 裡呼叫 `close()`**：在最外層的 `write` 回傳之前收尾（草稿沒寫這個情況）；Blink 的 `HTMLDocumentParser::AttemptToEnd` 同樣延後。
- **`frame.initial` 清掉**（Blink 的 `FrameLoader::DidExplicitOpen`）。
- **`write` 的迴圈在每個寫進來的 script 之前先送樣式表的請求**：見下面的 mutation test。
- 移到 2b：停掉進行中的導覽、mute iframe load（machopo 沒有「iframe load in progress」這個狀態）、文件的網址。沒有 frame 的文件的 `open()` 在 2c 之前不做事。
- `dom_wasm`：`Document` 的每個成員都要有 `WitArg`，`open` 沒用到的兩個字串引數各加一個；guest 現在有 `open` 和 `close`（`wit` 的測試照過，WIT 的清單沒有變）。

**Mutation test**（`mutants-stage2a.toml`，56 條；`python3 scripts/test.py mutate --keep-going`）

- 第一輪 53 條，51 條抓到：`dom` 的 11 條（`open_document` 重設的每個狀態、初始 `about:blank` 的 loader、listener 清除走到 shadow tree、子節點和視窗、清到最後一個）由 `dom` 的測試抓到；`html` 1 條（`Parser::close`）由 `html` 的抓到；其餘由 `dom_js` 的抓到：loader 的 12 條（body 不收、`reopen` 重設的欄位、`generation`、`end_pending` 的 task、deferred script 之後再看一次）、`load` task 的 2 條、`open()` / `close()` / `write` 的 23 條、listener 進入 callback 的 realm 1 條、`window_load_queued` 1 條。
- 2 條沒抓到，都是真的缺口，補了測試之後抓到：
  - `close()` 沒讓 parser 讀到結尾：寫進來的內容都已經建成節點，測試看不出差別。補 `close_reads_to_the_end_of_what_is_written`：什麼都沒寫的文件 `close()` 之後有 `html`、`head`、`body`；`<title>` 寫到一半也收尾。
  - `</script>` 之後的 microtask 裡 `open()`、少了那裡的 `generation` 檢查：下一輪的檢查會擋下來，但那時新的 parser 已經被拿出 loader、沒放回去，之後寫不進去。在 `a_microtask_opens_it_before_a_script_is_prepared` 加「之後還能再寫」。
- 追加 3 條（樣式表）：先試「拿掉 parser 自己的 script 寫的 inline script 不等樣式表的條件」，沒抓到。原因不是測試少，是 **`write` 的迴圈不送樣式表的請求**：樣式表要送出請求才算擋 script，同一次呼叫裡寫的 `<link>` 因此從不擋後面寫的 script，那個條件的另一半永遠成立。這是和規範不同的行為（不是 parser 的 script 一次寫進 `<link rel=stylesheet>` 和 inline script，script 該等樣式表），補上（`ScriptHost::send_sheet_fetches`）之後加 2 個測試（`a_sheet_written_blocks_the_script_written_with_it`、`a_sheet_written_by_a_parsers_script_blocks_no_script_written_with_it`），3 條（那個條件、迴圈不送、engine 的 script host 不送）都抓到。
- 沒有做成 mutant 的，和原因：
  - `erase_listeners` 把還沒編譯的 handler 的原始碼清掉：只影響記憶體。
  - `reopen` 把 `parse_task` 清掉：留著的話舊的 task 來時多跑一次 `parse`，新的 parser 沒有輸入、不做事。
  - insertion point 的「parser 還在」：`close()` 之後 parser 不在，寫了也沒有東西可餵；2b 的隱含 `open` 才分得出來，那時補。
  - `send_sheet_fetches` 借 layout 判斷 `media`：測試的 `Page` 沒有 layout，`media` 不符的樣式表一律當成符合（寧可讓 script 等）。和 `parse` 那條路是同一段程式（`Frames::send_sheet_fetches`）。
- 為了規劃 mutant 檢查到的多餘程式，已經拿掉：`erase_document_listeners` 裡比對「視窗的文件是不是這份」（`window_of` 回傳的一定是）、`close()` 的 `|| loader.ended`、`end_if_closed` 裡跑 reaction（收尾不建 custom element）。
- 每一輪跑完都確認檔案還原（`target/mutate/originals/` 是空的）。

**WPT**

- 已登記的 `document-write/` 和 `document-writeln/`：沒有退步；第 1 階段停用的 4 個打開，1 個整個通過（`module-tla-immediate-promise`），3 個（`module-dynamic-import`、`module-tla-delayed`、`module-tla-import`）改成預期失敗，等 2b 的隱含 `open`；`module-static-import` 等呼叫 `open` / `close` 的通過之後預期結果檔刪掉。
- 清單裡其他呼叫 `open`、`close` 或 `write` 的 55 個測試（腳本從清單的檔案裡找）：多 26 個 subtest 通過，3 個測試從 ERROR 變成 OK，沒有退步。整個通過、預期結果檔刪掉的 9 個：`css/css-transitions/dynamic-root-element.html`、`css/cssom/computed-style-002.html`、`-003`、`-004`、`html/browsers/origin/relaxing-the-same-origin-restriction/document_domain_setter.html`、`html/syntax/parsing-html-fragments/fragment-parse-form-owner-001.html`、`navigation-timing/nav2-test-document-open.html`、`navigation-timing/test-document-open.html`、`selection/Document-open.html`。`custom-elements/registries/per-document.html` 的「`document.open()` must not replace `window.customElements`」通過。
- 最後一次（樣式表的修正之後，不帶更新）：上面兩組加 `custom-elements/`、`html/semantics/scripting-1/`、`css/cssom/`，953 個測試、11370 個檢查，0 個非預期結果。
- **listener 進入 callback 的 realm 有沒有影響別的**：跑 `dom/events/`、`custom-elements/`、`html/browsers/` 的 `the-window-object/`、`windows/`、`origin/`、`browsing-the-web/`、`html/semantics/embedded-content/the-iframe-element/`、`webmessaging/`、`html/webappapis/scripting/`（1002 個測試）：18 個非預期結果，1 個是上面的 `per-document.html`。其餘 17 個**不是這份的改動造成的**，預期結果沒有動：把進入 realm 的那一行關掉結果相同；在沒有這些改動的 HEAD（`6e0b4066`，用 `../machopo-against` 的 worktree 編）上跑同樣 9 個測試，17 個結果一模一樣。它們是：
  - `dom/events/EventListener-incumbent-global-1.sub.html`、`-2`：預期 TIMEOUT，現在是一個 subtest 失敗（incumbent 不是呼叫 `addEventListener` 的一方）。
  - `dom/events/event-global.html` 的第 2 項、`html/browsers/browsing-the-web/history-traversal/api-availability.html`：預期 FAIL，現在通過。
  - `the-iframe-element/` 的 4 個 sandbox 下載的 tentative 測試：9 個 subtest 預期 FAIL、現在通過；`iframe_sandbox_navigation_download_allow_downloads.sub.tentative.html` 預期 OK（兩個 subtest FAIL），現在整個 TIMEOUT。
- 試跑還沒登記的 `opening-the-input-stream/` 和 `closing-the-input-stream/`（`test.py wpt --all`）：56 個測試，35 個整個通過，沒有 crash；177 個 subtest 裡 53 個非預期（21 個測試），其中 7 個測試有 TIMEOUT。剩下的照原因：隱含的 `open`、文件的網址、中止的 parser 和進行中的導覽、unload / `beforeunload` 期間（2b）；不是 fully active 的文件（2c）；三個引數的 `open`（第 3 階段）；`no-new-global.window.html` 的一項要 `BarProp`（沒有，和這份無關）。`abort-refresh-immediate.window.html` 是 runner 的外部逾時（可能是卡住），2b 做「停掉進行中的導覽」時先看它。

**`about:demo` 和情境**

- script 區塊多一行：script 建一個 iframe、`open()` 它的文件、寫一行、`close()`，記下 `readyState` 的變化（`loading`、`interactive`、`complete`）和 `load`。`tests/scenarios/demo-script.txt` 檢查那一行的文字。
- 開 `about:demo` 的 37 份情境（46 個 run）全過。

**這一段的檢查**

- `python3 scripts/bench.py calls`（listener 的呼叫改了寫法、`Front` 多了成員）：和沒有這些改動的 HEAD（`6e0b4066`，在 `../machopo-against` 量）比，每次呼叫的指令數沒有變多：`dispatchEvent` 3466 → 3466、`addEventListener` 650 → 644、`firstChild` 139 → 138、`nodeType` 109 → 109、`getAttribute` 390 → 374、`setAttribute` 878 → 878、`appendChild` 1578 → 1578、`createElement` 1285 → 1285；差最多的 `classList (first)` 2497 → 2458、`list[i] (first)` 2304 → 2313，都在空迴圈偶爾多 10 條的雜訊範圍。這個量測的 `dispatchEvent` 是 script 呼叫的，不是最外層：進入 callback 的 realm 只在 engine 自己發事件時做（每個 listener 多讀一次 callback 的 creation context、比一次指標），量測裡沒有這條路。
- `cargo test -p dom -p html -p dom_api -p dom_wasm -p dom_js`：全過（`dom_js` 的 `it` 768 個通過、1 個 ignored）。`cargo fmt --check`、這五個 crate 的 `cargo clippy --all-targets -- -D warnings`、`scripts/sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`：都過。`cargo test --workspace` 在第 2 階段做完時跑。


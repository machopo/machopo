# RFC 0187 的進度：`document.write`、`document.open` 和 `document.close`

開始日期：2026-12-10

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：parser 執行的 script 裡的 `write` 和 `writeln` | 完成（和第 2 階段一起 merge） | 2026-12-10 |
| 第 2 階段 2a：frame 自己的文件的 `open()` 和 `close()` | 完成 | 2026-12-10 |
| 第 2 階段 2b：隱含的 `open`、寫進別的同源視窗的文件 | 完成（還沒 commit） | 2026-12-11 |
| 第 2 階段 2c：沒有 frame 的文件 | 完成（還沒 commit） | 2026-12-11 |
| 第 3 階段：收尾（三個引數的 `open`、導覽送出去時中止文件、WPT、文件） | 完成（還沒 commit） | 2026-12-11 |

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
| `about:demo` 的 script 區塊有一行示範 `open()`、`write()`、`close()` 一個 iframe 的文件和它的 `readyState`，以及載入之後沒有 `open()` 的 `write()` 把它重新打開 | `python3 scripts/test.py scenarios demo-script` |
| 沒有 insertion point 的 `write` 隱含 `open`（載入之後、載入中）；外部 script、module script 執行期間、parser 被中止過、沒有 frame 的文件不寫；iframe 的 `load` 裡打開的文件不再讓 iframe 發 `load` | `cargo test -p dom_js --test it document_write::` |
| 每一種 callback 的 entry realm 是 callback 的 realm；`write` 隱含 `open` 時的同源檢查，unload 中和 parser 被中止過的文件不檢查就回傳 | `cargo test -p dom_js --test it document_domain::` |
| `open()` 之後文件的網址（entry 文件的、拿掉 fragment；自己打開的不變；不指 origin 的只從同一個 page 拿）和給 frame client 的通知 | `cargo test -p dom_js --test it -- document_open_takes a_popups_document_opened` |
| 沒有 frame 顯示的文件（script 建的、frame 已經移除的）的 `open()`、`write()`、`close()`：清空、不跑 script、`interactive` 同步而 `DOMContentLoaded` 和 `complete` 在 task、沒有 `load`、重新打開就沒有前一次的收尾、每份文件各有 parser、parser 跟著打開它的 frame | `cargo test -p dom_js --test it -- document_write:: a_document_no_frame` |
| Browser：網址的三條規則、bad message、停掉頁面要求的導覽（使用者的不停）、frame 和 session history 的網址、子 frame 的導覽被停之後父文件的 `load` 不再等它 | `cargo test -p browser -- a_document_opened opening_a_document a_child_document_opened a_bad_message_ends` |
| 三個引數的 `open()` 是 `window.open()`（引數的個數選形式、不是 fully active 的文件丟 `InvalidAccessError`） | `cargo test -p dom_js --test it document_open_with_three` |
| 導覽送出去時中止文件：還在 parse 的（之後的 `open`、`write` 不做事、後面的不讀、body 不收）、等 deferred script 的、等 `load` 的、script 建的 parser、父文件設 `<iframe src>`、`reload()`；載入完的、host 沒收下的、Browser 不載入的 scheme 不中止 | `cargo test -p dom_js --test it -- a_navigation a_reload_aborts an_iframe_navigated_by_its_src` |
| 正在 unload 的文件的 frame 被移除時不再 unload 一次 | `cargo test -p dom_js --test it a_frame_removed_as_its` |
| WPT 的 `document-write/`、`document-writeln/`、`opening-the-input-stream/`、`closing-the-input-stream/` | `python3 scripts/test.py wpt html/webappapis/dynamic-markup-insertion/` |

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


### 第 2 階段 2b（2026-12-11，Linux x86-64）

**新的測試**

- `crates/dom_js/tests/it/document_write.rs` 加 7 個：沒有 insertion point 時的隱含 `open`（載入完成之後、載入中）、沒有 frame 的文件不寫、外部 script 和 module script 不寫（ignore-destructive-writes counter）、parser 被中止過之後 `open` 和 `write` 都不做事、iframe 的 `load` 裡打開的文件不再讓 iframe 發 `load`。
- `crates/dom_js/tests/it/document_domain.rs` 加 1 個（`every_callback_is_called_in_its_own_realm`：上層的 function 交給子視窗的每一種 API，在裡面 `open()` 子文件應該是 `SecurityError`，子視窗自己的 function 可以）；原本的同源檢查測試加 `write`、`writeln` 的隱含 `open`，和「parser 被中止過的文件，`write` 不檢查是誰寫的」。
- `frames.rs` 加 1 個（`open()` 之後文件的網址、給 frame client 的通知），`window_open.rs` 加 1 個（彈出視窗的文件只拿指得出 origin 的網址）。
- `crates/browser`：`frame_tree` 的單元測試 1 個（網址的三條規則），`tests/it/navigation.rs` 1 個（停掉頁面要求的導覽、不停使用者的、frame 和 session history 的網址），bad message 的表多 2 列。

**實作時和草稿不同、或草稿沒寫到的地方**（正文已經照改）

- **Browser 對網址的檢查不只比 origin**：`about:demo` 寫進它的 iframe 時，iframe 的文件拿到 `about:demo`，這個網址不指 origin，照「和 frame 的 origin 相同」會被當成 bad message、renderer 被結束（`browser` 的 `process_swap::a_page_of_the_browsers_own_is_a_site_of_its_own` 逾時抓到）。改成三條：指得出 origin 的比 origin；`about:blank`、`about:srcdoc` 一律可以；其他不指 origin 的，frame tree 裡要有同 origin 的文件在那個網址。renderer 配合：entry 在別的 page、網址又不指 origin 時不換（已決定的事項第 6 條補了一句）。
- **DOM 裡沒有還排著的導覽請求要丟**：請求在要求它的那個操作結束時就送出去了，`open()` 被呼叫時都在 Browser。已決定的事項第 7 條寫的「renderer 丟掉還排著的」沒有東西可做，停導覽全部是 Browser 的事。
- **active parser was aborted 不清掉**：草稿寫「`open` 成功時清掉」，但規範的 `open` 在它設著時根本不會成功；Blink、WebKit 也不清。
- **console 的警告沒有做**：`dom_api` 沒有留 console 訊息的路（現有的 console note 是 `dom` 給同源政策用的固定幾種），為一條警告加一條路不值得；記成限制。
- **`set_document_url` 的 debug 檢查放寬**：原本斷言「文件的 origin 是 tuple 時新網址也要是」，`http:` 的文件被 `about:blank` 的 iframe 裡的 script 打開時拿到 `about:blank`。
- **`write` 的引數型別分開**：`WrittenStrings`（字串加 entry realm 的文件），`write` / `writeln` 因此在 `dom_api` 的表裡是 object 類（要讀 engine 的狀態），不是 plain。

**順帶發現、不是這份的問題**（沒有修，等決定）

- custom element 的 reaction 在還有 mutation record 沒送出時執行，裡面第一個會丟例外的 DOM 呼叫回傳 `undefined`、沒有例外（`every_callback_is_called_in_its_own_realm` 一開始因此看到 reaction 裡的 `open()` 「成功」）。讀程式看到的：callback 跑完 `M::call` 之後才 `front.report()`，report 裡排 mutation 的 microtask 時例外還掛著就呼叫 V8。V8 在那裡把例外清掉是推測，沒有驗證。測試先把 mutation observer 斷開避開它。

**WPT**

- 已登記的、和這一段有關的目錄一起跑（`html/webappapis/dynamic-markup-insertion/`、清單裡其他呼叫 `open` / `close` / `write` 的測試、`custom-elements/`、`html/semantics/scripting-1/`、`css/cssom/`、`dom/events/`、`dom/nodes/`、`html/browsers/` 的 `the-window-object/`、`windows/`、`origin/`、`browsing-the-web/`、`history/`、`the-iframe-element/`、`webmessaging/`、`html/webappapis/` 的 `scripting/`、`timers/`、`animation-frames/`、`intersection-observer/`、`resize-observer/`、`requestidlecallback/`、`performance-timeline/`）：2649 個測試、32929 個檢查，沒有退步。
- 變好的 32 個測試，預期結果更新（47 行 `expected: FAIL` 拿掉，27 個預期結果檔整個刪掉）：`document-write/` 的 `047`、`contentType.window`、`iframe_001` 到 `009`、`module-delayed`、`module-dynamic-import`、`module-static-import-delayed`、`module-tla-delayed`、`module-tla-import`、`mutation-observer`（隱含的 `open`）；`custom-elements/` 的 6 個（寫進 iframe 的文件的那幾項）；`dom/events/EventListener-handleEvent-cross-realm.html`；`html/browsers/history/` 的 `history-associated-with-document.window`、`traverse_the_history_write_*` 3 個、`per-global.window`、`reload_document_write`、`reload_document_open_write`；`html/browsers/sandboxing/sandbox-document-open-mutation.window`。更新之後再跑這 103 個測試：0 個非預期結果。
- 其餘非預期的都是原本就有的，預期結果沒有動：2a 記的那 8 個測試（`EventListener-incumbent-global-1` / `-2`、`event-global.html`、`api-availability.html`、4 個 sandbox 下載），加 `intersection-observer/cross-origin-iframe.sub.html` 的「First rAF」（在沒有這些改動的 `6e0b4066` 上單獨跑也失敗）。
- 試跑還沒登記的 `opening-the-input-stream/` 和 `closing-the-input-stream/`（`test.py wpt --all`）：有非預期結果的從 21 個測試、53 個 subtest 降到 15 個測試、36 個 subtest。剩下的照原因：不是 fully active 的文件（2c：`active.window`、`event-listeners.window`、`url.window` 的「not fully active」）；三個引數的 `open`（第 3 階段）；沒有的功能（`WebSocket`、`BarProp`、unload 期間的 `beforeunload` / `visibilitychange`）；`document-open-cancels-javascript-url-navigation.html`（2c 之後補了取消，見 2c 的最後一段；測試還是失敗，因為它讀 `innerText`，machopo 沒有）；`location-set-and-document-open.html`、`aborted-parser.window.html`、`ignore-opens-during-unload` 的兩項、`abort.sub.window` 還沒看原因（第 3 階段登記時看）。
- **`abort-while-navigating.window.html` 和 `abort-refresh-immediate.window.html` 是 runner 的外部逾時**，查過不是 crash、bad message 或卡死：Browser 照設計停掉了那 9 個導覽，但 `open()` 沒有中止文件自己的請求（XHR 該收到 `abort`、`fetch` 該被拒絕），subtest 等不到、iframe 沒被移除，測試頁的 `load` 一直不發，machopodriver 的 Navigate 等它。2a 時是一般的 TIMEOUT，因為導覽照樣 commit 了。對應的限制已經記下；登記時這兩個標成停用並寫原因。

**Mutation test**（`mutants-stage2b.toml`，54 條；`python3 scripts/test.py mutate --keep-going`）

- 第一輪 55 條，50 條抓到：
  - 進入 realm 的 11 個呼叫點各一條（把 callback 換成目前 realm 的物件，就不會進入）：都由 `every_callback_is_called_in_its_own_realm` 抓到，所以那個測試每一步都分得出有沒有進入。
  - `dom` 的 7 條（兩個 counter 和三個旗標的讀寫）、`write` / `open` 的步驟 5 條、網址的 8 條、`script.rs` 加減 counter 的 2 條、loader 記下 parser 被中止的 1 條、`fire_iframe_load` 的 2 條：`dom_js` 的測試抓到。
  - renderer 送訊息的 1 條、Browser 的 13 條（網址規則每個分支、frame / session history / 分頁的網址、只拿 renderer 要求的導覽、bad message）：`browser` 的測試抓到。
- 5 條沒抓到：
  - `write` 裡「parser 被中止過就回傳」和「unload 中就回傳」拿掉：`open` 的步驟也檢查這兩件，所以只差在順序，規範是 `write` 先回傳、不做同源檢查。補測試（`document_domain.rs`：不同源的呼叫者寫進這樣的文件不丟例外），抓到。第一次補的沒抓到，因為那份文件是打開著的、有 insertion point，先 `close()` 才走得到。
  - 「兩份文件都沒有 page 時當成同一個 page」：entry 文件的 frame 已經移除時才走到。補測試（`frames.rs`：移除了的 iframe 的 function 當 timer 呼叫 `open()`，它的 `about:blank` 不拿），抓到。
  - Browser 停掉導覽之後沒送 `NavigationDropped`：原本的測試只看 Browser 這邊。補 `a_child_document_opened_no_longer_holds_its_parents_load`（iframe 的第一次導覽被 `open()` 停掉，父文件的 `load` 不等它），抓到。
  - Browser 停掉導覽之後沒呼叫 `NavigationController::did_stop`：它只是把那筆 pending 記錄拿掉，留著也不會再被查到（那個導覽不會 commit），只影響記憶體。從 spec 檔拿掉，不補測試。
- 重跑補了測試的 4 條加相關的 1 條：5 條都抓到。
- 兩輪跑完都確認檔案還原（`target/mutate/originals/` 是空的）。

**`about:demo` 和情境**

- `open()` 那一行多一段：frame 載入之後不 `open()` 直接 `write()`，文件被重新打開、只剩新寫的那一行。`tests/scenarios/demo-script.txt` 檢查整行文字。
- 開 `about:demo` 的 37 份情境（46 個 run）全過（`about:demo` 寫進它的 iframe 現在會送 `DidOpenDocumentInputStream`）。

**這一段的檢查**

- `python3 scripts/bench.py calls`：`dispatchEvent` 每次呼叫 3466 → 3567 條指令（多 101，2.9%），其他項目沒有變多（`addEventListener` 644、`firstChild` 137、`getAttribute` 374、`setAttribute` 878、`appendChild` 1578、`createElement` 1285）。多的是 script 分派的事件呼叫 listener 之前比 callback 的 realm（V8 的 `GetCreationContext`）：把那一個呼叫點暫時改回不比，量到 3458。engine 發的事件在 2a 就有這個檢查，這個基準量不到那條路。照已決定的事項第 8 條留著。
- `python3 scripts/test.py browser fuzz`（Browser 多處理一種 renderer 的訊息；fuzzer 從位元組解碼訊息，新的那種自動涵蓋）：5 分鐘、247042 次，沒有失敗。
- `cargo test -p dom -p html -p dom_api -p dom_wasm -p dom_js -p protocol -p renderer -p browser -p shell`：全過（`dom_js` 的 `it` 777 個通過、1 個 ignored；`browser` 的 `it` 362 個；`shell` 的 985 個）。`cargo fmt --check`、這些 crate 的 `cargo clippy --all-targets -- -D warnings`、`scripts/sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`：都過。`cargo test --workspace` 在第 2 階段做完時跑。

### 第 2 階段 2c（2026-12-11，Linux x86-64）

這一段開始前沒有要決定的事：parser 放哪裡是已決定的事項第 4 條，收尾的順序照第 5 條（照規範）。

**新的測試**

- `crates/dom_js/tests/it/document_write.rs`：2b 的「沒有 frame 的文件不寫」換成 4 個：`open()` / `write()` / `close()` 的每一步和事件的順序、`readystatechange` 或 `DOMContentLoaded` 的 listener 裡重新打開、兩份文件同時開著各寫各的、移除了的 iframe 的文件。
- `crates/dom_js/tests/it/frames.rs` 加 1 個：parser 跟著打開文件的 frame（子 frame 打開父文件建的文件，子 frame 移除後再寫是重新打開）；entry 不在 frame 裡時放在建立文件的視窗的 frame。

**實作時和草稿不同的地方**（正文已經照改）

- **表在每個 frame 的記錄上，放在打開文件的 frame**，不是全域一張、照建立文件的視窗釋放：釋放不用寫程式，frame 已經移除的文件也有地方放（已決定的事項第 4 條補了一句）。
- **存的是 `Parser`，不是 `DocumentLoader`**：這種文件不收 body、不跑 script、沒有東西擋它；`write` 也不走 frame 的那個迴圈（那裡每一步都是 script 和等待的處理），另外三個短函式。
- **收尾的 task 是 DOM 的一種新的 element task**（`ElementTaskKind::DocumentEnd`），排在文件的 relevant window（`Cx::document_relevant_window` 原本就有：建立它的視窗），不是 parse task：parse task 要有 frame 的 loader 才找得到。
- **frame 已經移除的文件 `close()` 之後停在 `interactive`**：它的視窗的 task 不再跑。規範的 task 也只在 fully active 的文件跑；記成限制。

**WPT**

- 已登記的相關目錄（2b 那一組，加 `dom/` 整個、`domparsing/`、`html/dom/`、`html/syntax/`）：2573 個測試、138144 個檢查，沒有退步。`html/syntax/serializing-html-fragments/escaping.html` 的「`createHTMLDocument` and `document.write`」通過，預期結果更新。其餘非預期的和 2b 記的一樣，另外 `html/dom/elements/global-attributes/dir_auto-pre-N-between-Rs.html`、`dir_auto-pre-mixed.html` 兩個 reftest 預期失敗、現在通過，在 `6e0b4066` 上也是，和這份無關，沒有動。
- 試跑 `opening-the-input-stream/` 和 `closing-the-input-stream/`（`--all`）：有非預期結果的 13 或 14 個測試、28 或 29 個 subtest（2b：15、36）。`active.window`、`event-listeners.window` 整個通過了。剩下的：三個引數的 `open`（第 3 階段）、`BarProp`、unload 期間的 `beforeunload` / `visibilitychange`（4 個測試的 TIMEOUT）、`document-open-cancels-javascript-url-navigation.html`（缺 `innerText`，見最後一段）、`url.window` 的一項（下一條）、`location-set-and-document-open.html`、`aborted-parser.window.html`、`abort.sub.window`、兩個外部逾時。
- `url.window.html` 的「active but not fully active document」：測試把 iframe 導覽到 `/common/blank.html`、移除、再 `open()`，預期網址不變，machopo 的是 `about:blank`。不是 `open()` 改的（它對沒有 frame 的文件不動網址），是文件在 frame 移除之後的網址本來就不對；第 3 階段登記時查。
- **`closing-the-input-stream/load-event-after-location-set-during-write.window.html` 時過時不過**（同一個 binary 連跑：過、不過都有；單獨跑 3 次都不過）。寫進 iframe 的文件裡的 script 設 `location`，然後 `close()`：測試要 iframe 的 `load` 等新文件載入才發。machopo 的文件收尾不等它自己的 frame 正在進行的導覽（只有父文件的 `load` 會等子 frame 的導覽），所以看新文件的 commit 和寫進來那份的收尾誰先到。2a 就是這樣，不是 2b、2c 造成的；第 3 階段登記時處理（讓文件的 `load` 等它自己要求的導覽，Blink 的 `ImplicitClose` 在 location change pending 時不發 `load`，這一句是記得的、還沒重讀原始碼）。

**Mutation test**（`mutants-stage2c.toml`，24 條；`python3 scripts/test.py mutate --keep-going`）

- 24 條都抓到，都由 `dom_js` 的測試：`dom` 的 2 條（收尾的 task 沒排、種類對不上）、執行 task 的 1 條、`Frames` 的表 4 條（找錯文件的 parser、拿錯、重新打開時舊的沒丟、沒存）、`open` 的 7 條（不打開、parser 放錯 frame、entry 不在 frame 裡時不打開、listener / 子節點 / `readyState` 沒重設、parser 當成會跑 script）、`write` 的 2 條（只讀到第一個 script、沒有 insertion point）、`close` 的 4 條（不關、parser 沒讀到結尾、沒有 `interactive`、收尾變同步）、收尾的 4 條（重新打開之後還收尾、沒有 `DOMContentLoaded`、`DOMContentLoaded` 裡重新打開還變 `complete`、不變 `complete`）。
- 為了規劃 mutant 拿掉的多餘程式：`close()` 裡「有沒有 frame 顯示」的旗標（沒有 script 建的 loader 的 frame 文件走到沒有 frame 的那條路，表裡找不到、不做事）、`open` 先確認放 parser 的 frame 在不在（entry 的文件和建立文件的視窗的 frame 一定是這個 process 的）。
- 沒有做成 mutant 的：表跟著 frame 的記錄釋放，是欄位放在哪裡決定的，沒有一行程式可以弄壞；`a_document_no_frame_shows_loses_its_parser_with_the_frame_that_opened_it` 看得到它（子 frame 移除之後再寫是重新打開）。
- 跑完確認檔案還原（`target/mutate/originals/` 是空的）。

**`about:demo` 和情境**

- 沒有加：寫進沒有 frame 的文件在視窗裡看不到。

**這一段的檢查**

- `cargo test -p dom -p html -p dom_api -p dom_wasm -p dom_js -p renderer`：全過（`dom_js` 的 `it` 781 個通過、1 個 ignored）。`cargo fmt --check`、`dom`、`html`、`dom_api`、`dom_wasm`、`dom_js`、`protocol`、`renderer`、`browser`、`shell` 的 `cargo clippy --all-targets -- -D warnings`、`scripts/sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`：都過。
- `bench.py calls` 沒有重量：這一段沒有動每次呼叫都會走的路（`write` 多一個分支，在找不到 frame 之後）。

**補做：`open()` 停掉還沒跑的 `javascript:` 網址導覽**（2026-12-11；已決定的事項第 7 條的範圍，2b 漏的）

- 這兩種導覽 Browser 不知道，所以 2b 的訊息停不到：文件自己排的（`location.href = 'javascript:…'`，`Cx::cancel_javascript_urls`，原本就有、別的導覽開始時也呼叫）和 iframe 的 `src` 是 `javascript:` 網址時 renderer 自己 commit 的空文件（frame 上記的 `Pending::Here`，清掉並讓父文件的 `load` 不再等它）。Blink 的 `Document::open` 呼叫 `CancelPendingJavaScriptUrls`（讀原始碼）。已經送給 Browser 的導覽在 frame 上的記錄不動，等 Browser 回 `NavigationDropped`。
- 測試：`frames.rs` 加 2 個（`document_open_stops_javascript_url_navigations`、`document_open_leaves_a_navigation_sent_booked`）。mutation：`mutants-stage2b.toml` 加 4 條（現在 58 條），都抓到。
- WPT 的 `document-open-cancels-javascript-url-navigation.html` 還是失敗：它用 `body.innerText` 讀結果，machopo 沒有 `innerText`（得到 `undefined`），和導覽無關。
- 之後重跑：`cargo test -p dom_api -p dom_js` 全過（`dom_js` 的 `it` 783 個通過、1 個 ignored）、這兩個 crate 的 clippy、`cargo fmt --check`。

**第 2 階段結束的檢查**（2026-12-11）

- `cargo test --workspace`：全過。`cargo fmt --check`：過。`cargo clippy --workspace --all-targets -- -D warnings`：過。`scripts/sanity.py` 的七項：都過。

### 第 3 階段：三個引數的 `open`（2026-12-11，Linux x86-64；還沒 commit）

- **做了什麼**：`Document` 的 `open` 加第二個形式 `open(url, name, features)`（`document_loader::open_window`），轉給 `frame::open`（`window.open` 的實作）。`for_each_member!` 的分類把回傳 `WindowProxy` 的成員算成 guest 拿不到的（原本沒有 node interface 的成員回傳它）；`dom_wasm` 的 `a_guest_gets_the_plain_members` 改成逐個形式比（原本同名的形式一起比，一個 overload 的兩個形式分類不同時會錯）。
- **測試**：`window_open.rs` 的 `document_open_with_three_arguments_is_window_open`（三個引數開視窗、`noopener` 回 null、第三個是 `undefined` 也算、沒有視窗的文件和移除了的 iframe 的文件丟 `InvalidAccessError` 且不問 host、兩個引數還是打開文件）。
- **WPT**：`opening-the-input-stream/document.open-02.html` 兩項都過（還沒收進清單，等這一階段的清單一起收）。
- **Mutation test**（`mutants-stage3.toml`，5 條）：都抓到。
- **檢查**：`cargo test -p dom_api_macros -p dom_api -p dom_wasm -p dom_js` 全過（`dom_js` 的 `it` 784 個通過、1 個 ignored）；這四個 crate 的 clippy、`cargo fmt --check` 過。

### 第 3 階段：對 WPT 時修的一個 bug（2026-12-11；還沒 commit）

- **文件正在 unload 時它的 frame 被移除，`pagehide`、`unload` 發了第二次**：frame 往下導覽、舊文件的 `pagehide` 的 listener 把這個 frame 拿掉（WPT 的 `ignore-opens-during-unload.window` 是打開父文件，子 frame 跟著被移除），`frame_ops::unload_frame` 又對同一份文件發一次，listener 被重入。改成已經在 unload 的文件（`Cx::unloading`）不再發。Blink 的 `Document::DispatchUnloadEvents` 有同樣的守門（`load_event_progress_ >= kPageHideInProgress` 就回去；`pagehide` 之後沒有視窗也回去，所以這種情況沒有 `unload`，machopo 一樣），讀原始碼。
- 測試：`frames.rs` 的 `a_frame_removed_as_its_document_unloads_is_unloaded_once`。mutation：`mutants-stage3.toml` 加 1 條（現在 6 條），抓到。
- WPT：`ignore-opens-during-unload.window` 的「open(parent) while unloading child only」的 `pagehide` 和 `unload` 兩項通過。
- 兩個目錄全部打開試跑（56 個測試、168 個 subtest）：不如預期的從 29 項降到 25 項。剩下的分類：
  - 沒有 `beforeunload`（6 項 TIMEOUT）、unload 時不發 `visibilitychange`（3 項 TIMEOUT）、沒有 `BarProp`（1）、沒有 `WebSocket`（2）、沒有 `innerText`（1）：這份之外的功能。
  - `url.window` 的「active but not fully active」（1）：`location.href` 在不是 fully active 的文件上回 `about:blank`（`location.rs` 的 `relevant_document`），Blink 回文件的網址；是 `Location` 的行為，`open()` 沒有改網址（`document.URL` 那一行通過）。
  - 導覽開始時不中止目前的文件（2：`location-set-and-document-open`、`load-event-after-location-set-during-write`，後者時過時不過）；沒有 `window.stop()`（2 項 TIMEOUT）；`open()` 不中止正在導覽的文件的 fetch（`abort-while-navigating`、`abort-refresh-immediate` 整份 TIMEOUT）：等決定。
- 檢查：`cargo test -p dom_api -p dom_js` 全過、這兩個 crate 的 clippy、`cargo fmt --check`。

### 第 3 階段：導覽送出去時中止文件（已決定的事項第 11 條；2026-12-11，Linux x86-64；還沒 commit）

**做了什麼**

- `document_loader::abort_for_navigation` 和 `DocumentLoader::cancel`，從 `history::update_navigations`（script 要求的 `To`、`Post`、`Reload`，host 收下之後）和 `frame_ops::navigate_child`（父文件設 `<iframe src>`）呼叫；`Frames::navigate_with_referrer` 回傳有沒有送出。沒有新的狀態（沿用 loader 的 `generation`、`ended`，文件的 active parser was aborted、load ended）。
- 導覽到 Browser 不載入的 scheme 不中止（`loads_a_document`）。

**實作時和當初講的不同的地方**

- **外部 scheme 的例外**：照 Blink 全部中止時，`crates/browser` 的 7 個導覽測試逾時（它們的頁面用 `location.href = 'machoporeport:…'` 回報，Browser 不載入這個 scheme；文件被中止就不發 `load`）。查了 Gecko：`nsDocShell::InternalLoad` 對 `javascript:`、下載、外部協定不停目前的文件（讀原始碼）；Blink 沒有例外。照 Gecko 加了例外，寫進第 11 條。
- **parser 正在建 custom element 時 constructor 要求導覽**：這一輪交給 parser 的內容會讀到下一個 `</script>`（那個 script 不跑），因為 tokenizer 在一輪裡停不下來；記成限制。
- `DocumentLoader::cancel` 裡丟掉輸入、放掉等著的 script 只是釋放記憶體（文件的 load 已經記成結束，它們不會再跑），沒有對應的 mutant。

**新的測試**：`document_write.rs` 7 個（`a_navigation_sent_aborts_the_parser_of_the_document_that_asked`、`…_by_a_constructor_the_parser_runs_aborts_it`、`a_reload_aborts_and_a_navigation_not_taken_does_not`、`a_navigation_to_a_scheme_not_loaded_aborts_nothing`、`…_ends_a_document_that_waits_for_its_deferred_scripts`、`…_waits_for_its_load`、`…_leaves_a_loaded_document_and_aborts_a_parser_of_scripts`），`frames.rs` 1 個（`an_iframe_navigated_by_its_src_has_its_document_aborted`）。

**Mutation test**（`mutants-stage3.toml`，現在 26 條；這一段 20 條）：第一次 18 條抓到、2 條沒抓到（「之後來的 body 還留著」：測試裡 body 已經結束才中止，分不出來，改成 body 還沒結束時中止；「文件的 load 沒有記成結束」：測試沒有在 script 跑完之後再檢查一次 load，補上）。補強之後 20 條都抓到。

**WPT**

- `opening-the-input-stream/`、`closing-the-input-stream/` 收進清單（56 個測試、168 個 subtest）。`location-set-and-document-open.html` 和 `load-event-after-location-set-during-write.window`（原本時過時不過）通過。不通過的 11 個測試各有預期結果和原因註解：沒有 `beforeunload`（4 個測試的 6 項）、unload 時不發 `visibilitychange`（3 項）、沒有 `WebSocket`（2 項）、`BarProp`（1）、`innerText`（1）、不是 fully active 的文件的 `location.href`（1）、沒有 `window.stop()`（`aborted-parser.window`）；`abort-while-navigating.window`、`abort-refresh-immediate.window` 標成 `disabled`（`open()` 不中止文件的請求，測試頁的 `load` 不發，會等到 runner 的外部逾時）。
- 變好、預期結果刪掉的 5 個：`custom-elements/throw-on-dynamic-markup-insertion-counter-construct.html`、`-reactions.html`（三個引數的 `open`）；`replace-before-load/` 的 `location-assign.html`、`location-setter.html`（`href`、`search`）、`window-open-self.html`（載入中要求導覽的文件不再發 `load`）。
- `the-script-element/` 原本因為 `document.write` 沒收的 4 個（`load-error-events-3.html`、`script-onerror-insertion-point-1` / `-2`、`script-onload-insertion-point.html`）全過，收進清單。`selection/Document-open.html` 全過（清單的註解拿掉 `document.open()`）。`fetch/metadata/` 裡因為 `document.open()` 沒收的沒有動（不是這台的範圍）。
- 回歸：已登記的相關目錄（`html/browsers/` 整個、`html/dom/`、`html/syntax/`、`domparsing/`、`custom-elements/`、`dom/events/`、`dom/nodes/`、`css/cssom/`、`html/semantics/scripting-1/`、`the-iframe-element/`、`webmessaging/`、`navigation-timing/`、`performance-timeline/`、`html/webappapis/` 的幾個目錄，加清單裡其他呼叫 `open` / `close` / `write` 的 55 個測試）：2985 個測試、94704 個檢查，沒有退步；非預期的除了上面變好的，都是之前記過的。更新之後這兩個目錄加 `replace-before-load/` 連跑 3 次：0 個非預期。
- **`the-iframe-element/iframe_sandbox_allow_top_navigation_by_user_activation_with_user_gesture.html` 單獨跑時過時不過**（TIMEOUT）。原因：`test_driver.bless` 的點擊被 WebDriver 判成 `element click intercepted`（log 裡有 `[uncaught] (in promise) Error: element click intercepted error`），測試等的訊息不來。把這一階段的兩個行為改動（中止文件、不重複 unload）都編掉再跑 8 次：3 次逾時；只編掉中止：8 次裡 6 次；都留著：9 次裡 5 次。不是這一階段造成的；是 WebDriver 點擊的時機，沒有動、沒有改它的預期結果，回報給人。

**檢查**：見下面「第 3 階段結束的檢查」。

### 第 3 階段結束的檢查（2026-12-11，Linux x86-64）

- `cargo test --workspace`：6972 個通過、0 個失敗、1 個 ignored。`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/sanity.py` 的七項：都過。
- `python3 scripts/test.py scenarios`：123 runs，0 個失敗。
- `about:demo` 和情境沒有加：這一階段的行為（三個引數的 `open` 開新視窗、導覽時中止文件）在頁面上沒有可以放著看的結果，由上面的測試和 WPT 守。
- `bench.py calls` 沒有重跑：這一階段加的程式只在送出導覽時走到，不在每次呼叫 DOM 的路上。

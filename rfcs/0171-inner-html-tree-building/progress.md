# RFC 0171 的進度：`innerHTML` 建樹的成本

開始日期：2026-12-07。
完成日期：2026-12-08（Linux x86_64，Fedora 45；`rust-toolchain.toml` 釘的 toolchain）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. fragment 裡只接指標、名稱用編號傳 | ✅（兩個改動都留） | 2026-12-07 |
| 2. 屬性的存法：每個元素一個屬性物件，8 個 slot 以內在物件裡 | ✅（留；slot 一律在 heap 外的第一版量過之後換掉） | 2026-12-08 |
| 3. input 的型別狀態掛在 element data 上 | ✅（留）；同一段的空白文字的字串表量過之後不採用，程式還原 | 2026-12-08 |
| 4. 掃描一次看完、表單的走訪合成一趟、connected 的步驟照名稱先擋 | ✅（三件都留） | 2026-12-08 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| **量測** | |
| 設定 `innerHTML` 底下的樣本數（每 5 個 iteration，20 個 suite）：開始時 1554，做完 1067；沒有 PGO 的 Blink 是 1300，目標 1000 沒有到 | `python3 scripts/bench.py speedometer --sample --against ac759eca`，照「JS 呼叫了哪個 DOM API」分（「整份做完時」） |
| Speedometer 的時間 | `python3 scripts/bench.py speedometer --against ac759eca`（對開始前）、`python3 scripts/bench.py speedometer`（對 Chrome for Testing） |
| **行為不變** | |
| fast path 的樹和完整的 parser 的一樣 | debug build 的交叉檢查（`same_tree`，連同每個元素的方向）；`cargo test -p html -p dom -p dom_api -p dom_js`；`python3 scripts/test.py wpt domparsing/ html/syntax/parsing/ dom/ html/semantics/forms/` |
| **`dom`** | |
| 只接指標建的樹和一般插入建的一樣：指標、bloom；搬進目標之後的 connected、表單的 owner、disabled、方向、radio group、id、MutationObserver 的紀錄；留著的 fragment 補跑；一般的 fragment 照樣跑移除的步驟 | `cargo test -p dom --test it new_fragment` |
| 屬性放在一個物件裡，行為和一個屬性一個物件時一樣：順序、移除、借出去的值、建了幾個物件和各是哪一種大小、8 個 slot 以內的 bytes 算在 heap 裡、`Attr` 節點 | `cargo test -p dom --test it attribute_list`、`cargo test -p dom --test it attributes` |
| input 沒有表單關聯也有型別和狀態 | `cargo test -p dom --test it -- an_input_has_no_form_association` |
| 表單的步驟一趟走完：owner、option、radio group、fieldset 的 disabled 和各走一趟時一樣 | `cargo test -p dom -p dom_api -p dom_js`；`cargo test -p style --test it form_states`（radio button 進出樹時同一組的重新 style） |
| 連上文件時有 `autofocus` 的元素照樹的順序記下 | `cargo test -p dom --test it -- elements_with_autofocus_are_recorded` |
| **`html`** | |
| 由下往上接：兄弟的順序、到輸入結尾還開著的元素、`dir` 往下繼承 | `cargo test -p html --test it fast_path` |
| 掃描一趟：文字裡的引號、值裡的 `<` 和另一種引號、character reference、行號、NUL 和 CR 放棄；只有有 reference 的才解碼 | `cargo test -p html --test it -- text_and_values_are_taken each_text_and_value_is_decoded_once inline_handlers_get_each_tags_line` |

## 做過的檢查

照做的順序，一段一節。mutation test 的 spec（`mutants-1.toml`、`mutants-1b.toml`、`mutants-2.toml`、`mutants-3.toml`、`mutants-4a.toml`、`mutants-4b.toml`、`mutants-4c.toml`）在 git 的歷史裡（`fa838346` 和它之前），結果記在各節。這份文件裡這份 RFC 自己的 commit 編號是 merge 前 rebase 到 `main`（`df2dada0`）之後的；量的時候是 rebase 之前、內容相同的 commit。量測都在 Linux x86_64（Fedora 45，AMD Ryzen AI 9 HX 370，接電源）。

### 開始前的取樣（2026-12-07，Linux，machopo `ee4f24c0`）

machopo 和 Fedora 的 Chromium 158.0.8127.88 各 20 個 suite × 5 個 iteration，樣本是 100 萬個 cycle。設定 `innerHTML` 底下（最內層的 JS frame 之下，經過 `dom_api::markup::set_inner_html`／`Element::setInnerHTML` 的樣本）：

| | machopo | Chromium |
| --- | ---: | ---: |
| 解析加建樹 | 1197 | 825 |
| 把舊的子節點換成新的 | 357 | 447 |
| 合計 | 1554 | 1300（含轉字串 24） |

machopo 照類別：DOM 964、HTML parse 378、GC 194（另有 18 個在取樣本身）。照 suite：TodoMVC-jQuery 1246、TodoMVC-JavaScript-ES6-Webpack-Complex-DOM 266、TodoMVC-Backbone 19、其他 5。

machopo 的呼叫樹（樣本）：

- `html::fast_path::scan` 316（`str::find` 54、`decode` 48）。
- `html::fast_path_build::build` 839：
  - `create_html_element_with_attributes` 387：`make_element` 106（`form_element_made` 70，其中 `association_or_new` 49）、`attribute_changed` 81、`HeapVector::new_in` 58、`intern_value` 47、屬性的 `alloc_at` 41。
  - `insert_noting` 226：`link` 177（`form_subtree_inserted` 77、`directionality_moved` 14）。
  - `character_data` 98（`alloc_at` 45、`Cx::node` 24）。
  - `names::intern` 69（`find_fixed` 54）。
- `Cx::replace_all` 357：fragment 的子節點接上目標 240（`link` 191：`inserted_connected` 92〔`connection_steps` 60〕、`form_subtree_inserted` 61；先從 fragment 移除 45，其中 `form_subtree_removed` 32）、移除舊的子節點 113（`form_subtree_removed` 44、`removed_connected` 29）。

Chromium 的呼叫樹：`ParseHTMLFragment` 825（`TryParsingHTMLFragment` 772、`ParserFinishedBuildingDocumentFragment` 46）、`ReplaceChildrenWithFragment` 447（`AppendChild` 244、`RemoveChildren` 201）。

TodoMVC-jQuery 的樣板每個 `<li>` 建 15 個節點：6 個元素（3 個是表單控制項）、9 個文字節點（8 個是換行加縮排）。

### 第 1 段：只接指標（2026-12-07）

做了什麼：`dom` 的 `append_new`（只寫指標、bloom、方向）和 `NewFragment`（`replace_all_new`、`replace_with_new`、`pre_insert_new`、`finish_new_fragment`）；`html` 的 `build` 由下往上接，fast path 交出 `NewFragment`；`dom_api` 的 `innerHTML`、`outerHTML`、`insertAdjacentHTML` 把它直接搬進目標，`createContextualFragment` 拿補跑過的。

實作時和草稿不同的兩處（都改進「詳細設計」了）：fragment 上的旗標改成型別；方向在接指標時就算。

測試抓到的一個錯：由下往上接之後，到輸入結尾還開著的元素（`<b>A<cite>B<div>C`，html5lib 的 `tests1.dat` 第 59 筆）沒有接上，`scan` 收這種輸入、沒有對應的 `End`。`build` 在事件走完之後把還開著的由內往外接上；補了 `fast_path::nodes_are_nested_in_the_inputs_order`。

測試：`cargo test -p dom -p html -p dom_api -p dom_js -p style -p layout -p paint` 通過（`dom` 305 個、`html` 51 個、`dom_api` 238 個）；`sanity.py` 的七項通過；`cargo clippy -p dom -p html -p dom_api --all-targets -- -D warnings` 通過。

WPT（`python3 scripts/test.py wpt domparsing/ html/syntax/parsing/ dom/nodes/ dom/ranges/ html/semantics/forms/`，清單上的 807 個測試）：1 個非預期，`domparsing/parsed-document-origin.window.html` 的「Document.parseHTMLUnsafe()」（`doc.domain` 是空的）。把這一段的改動 stash 起來再跑也一樣失敗，和這一段無關（`parseHTMLUnsafe` 的文件沒有 origin；它不走 fast path）；沒有在這份 RFC 裡修。

mutation test（`mutants-1.toml`，18 條，測試指令 `cargo test -q -p dom -p html -p dom_api`，在 16 GB 的 cgroup 裡）：17 條抓到，1 條等價。

| 弄壞了什麼 | 結果 |
| --- | --- |
| `append_new` 不寫 parent、不寫往後的連結、不寫往前的連結、不接環、不加 bloom、不算方向（6 條） | 抓到（`new_fragment::appended_nodes_are_linked_as_inserted_ones`、`replacing_all_with_appended_nodes_registers_them`，`fast_path::a_dir_reaches_the_elements_under_it`，debug 的交叉檢查） |
| `finish_new_fragment` 不跑 `inserted` | 抓到（`new_fragment::finishing_runs_the_insertion_steps_of_appended_nodes`） |
| 一般的 fragment 也當成沒登記的（只拆指標） | 第一輪沒抓到；補了 `new_fragment::an_ordinary_fragments_children_are_removed_from_it`（live range、`childNodes`），抓到 |
| 拿出來的子節點留著 parent、留著往後的連結（2 條） | 第一輪沒抓到（`link` 三個指標都重寫）；在 `link` 加了 debug 的檢查（要接的節點不在任何樹裡），抓到 |
| fragment 留著它的子節點 | 抓到 |
| `pre_insert_new` 不檢查 | 第一輪沒抓到；補了 `new_fragment::a_new_fragments_insertion_is_checked`，抓到 |
| `replace_with_new` 不插入 | 抓到 |
| `build`：元素在 `End` 不接、到結尾還開著的丟掉、void 元素不接、整份文件的節點對連上文件的 `<body>` 只接指標（4 條） | 抓到（html5lib 的 tree construction、`fast_path` 的測試、`append_new` 的 debug 檢查） |
| 交給 script 的 fragment 不補跑（`parse_fragment_in`） | 等價：fast path 認得的元素在沒連上文件的樹裡沒有插入的步驟要跑。記在 `docs/test-gaps.md` 的「等價、不用處理的 mutation」，寫明收進 `<form>` 這類元素時要補測試 |

### 第 1 段：`scan` 傳元素名稱的編號（2026-12-07）

做了什麼：`scan` 對每個 start tag 的名稱查一次固定名稱的表（`names::find_fixed`，改成 public），之後認不認得、void、標題、`closes_p`、`is_special`、`li` 和 `button`／`a` 的檢查都比編號，`Event::Start` 帶編號，`build` 不再從字串查；end tag 直接和開著的元素的名稱比字串，不查表；context 元素也比編號。

和草稿不同：屬性的名稱留著字串，建的時候才給編號。`scan` 放棄時（例如 `<div fooBAR>` 讀到 `foo` 才發現不認得）不該在名稱表留下一個沒有人用的名稱；名稱表不回收。

測試：`cargo test -p dom -p html -p dom_api` 通過（`html` 的 tree construction 和 `fast_path` 的「收什麼、不收什麼」）。

mutation test（`mutants-1b.toml`，9 條，`cargo test -q -p html`）：8 條抓到（固定的名稱都當成認得的、end tag 不比名稱、沒有開著的元素時也收 end tag、不找開著的 `p`、不找開著的 `li`、巢狀的 `a`、巢狀的 `button`、任何 context 都收），1 條等價：`li` 往上找時 `p` 也算擋住的。有開著的 `p` 時 `li` 在前一個檢查（`closes_p`）就放棄了，走不到這裡；改成編號之前就是這樣，排除 `p` 是照規範的寫法留著。記在 `docs/test-gaps.md` 的「等價、不用處理的 mutation」。

### 第 1 段的量測（2026-12-07，Linux）

都是 `bench.py` 的 `--against`：兩個版本輪流跑 3 輪。Speedometer 只跑 TodoMVC-jQuery 和 TodoMVC-JavaScript-ES6-Webpack-Complex-DOM，每輪 10 個 iteration；取樣的樣本是 100 萬個 cycle、100 萬個指令各一種，下面的樣本數是「設定 `innerHTML` 底下」（經過 `dom_api::markup::set_inner_html`、底下沒有 JS frame）兩個 suite、三輪的合計。

**兩個 commit 合起來，對這一段之前（`ac759eca`）**

| | 之前 | 之後 | 變化 |
| --- | ---: | ---: | ---: |
| TodoMVC-jQuery（ms，三輪各自的中位數的範圍） | 108.3（107.4–109.9） | 100.0（99.4–100.1） | −7.6% |
| TodoMVC-JavaScript-ES6-Webpack-Complex-DOM（ms） | 39.2（38.8–39.5） | 38.0（37.6–38.3） | −3.1% |
| `parser/innerHTML-setter.html`（runs/s） | 10877 | 13524 | +24.3% |
| `parser/innerHTML-setter-siblings.html`（runs/s） | 54414 | 59597 | +9.5% |
| `parser/tiny-innerHTML.html`（runs/s） | 58.4 | 73.1 | +25.2% |
| `innerHTML` 底下，cycle 的樣本 | 8827 | 7791 | −11.7% |
| 　解析加建樹 | 6668 | 5699 | |
| 　換掉子節點 | 2149 | 2027 | |
| `innerHTML` 底下，指令的樣本 | 41733 | 35460 | −15.0% |

換算成開始前取樣的每 5 個 iteration（除以 6）：1471 → 1299（解析加建樹 1111 → 950，換掉子節點 358 → 338）；沒有 PGO 的 Blink 是 1300（20 個 suite）。

之後的呼叫樹（cycle 的樣本，三輪合計）：`scan` 1781；`create_html_element_with_attributes` 2090（`make_element` 524、`attribute_changed` 434、`intern_value` 342、`HeapVector::new_in` 288、屬性的 `alloc_at` 181）；`character_data` 518；`append_new` 397、它算方向的 97（之前 `insert_noting` 1380）；`names::intern` 和 `find_fixed` 405；`replace_all_moving` 2027（`insert_moving` 1224，其中 `inserted_connected` 611、`form_subtree_inserted` 369；移除舊的子節點 771）。從 fragment 拿出來的那一步（之前 241）沒有了。

比草稿估的少（估每 5 個 iteration 少約 250，量到 172）：接進 fragment 那一步估剩約 50、量到約 82（方向還要算）；名稱估少 49、量到很少（屬性的名稱沒有搬）。

**`scan` 傳編號的那個 commit 單獨，對前一個 commit（`054e8be6`）**

| | 之前 | 之後 | 變化 |
| --- | ---: | ---: | ---: |
| `innerHTML` 底下，cycle 的樣本 | 7876 | 7822 | −0.7%（雜訊裡） |
| `innerHTML` 底下，指令的樣本 | 36036 | 35447 | −1.6% |
| TodoMVC-jQuery 全部的指令的樣本（三輪） | 17265、17283、17183 | 17034、17039、17026 | −1.2%，每一輪都少 |
| `parser/innerHTML-setter.html`（runs/s） | 12168 | 13511 | +11.0% |
| `parser/innerHTML-setter-siblings.html`（runs/s） | 56710 | 59431 | +4.8% |
| `parser/tiny-innerHTML.html`（runs/s） | 67.9 | 72.9 | +7.4% |

blink-perf 的三頁每次呼叫只建一兩個節點，每次呼叫固定要做的（context 元素的名稱原本要從名稱表拿字串來比）佔得多，所以比 Speedometer 明顯；這台機器的 blink-perf 會因為程式的排列差到 9–10%，三頁同向但幅度不能全算它的。Speedometer 上只有指令數看得出來。

### 第 1 段做完的檢查（2026-12-07）

`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 通過（63 個測試 binary）。

### 第 2 段：每個元素一個屬性物件（2026-12-08）

做了什麼：`dom` 的 `AttributeList`（個數加一塊 slot，一個 GC 物件、一個 finalizer）取代「屬性的清單加每個屬性一個物件」；`Attribute` 不再是 GC 物件，是 slot 裡的名稱編號和值。`Cx` 的 `push_attribute`（填下一個空的 slot，沒有就換一個 slot 加倍的新物件）、`remove_attribute_at`（一個少了它、容量一樣的新物件）、`stored_attributes`／`stored_attribute`（照順序走、照 index 讀）；`create_html_element_with_attributes` 和 clone 先配一個剛好夠的。`Attr` 節點（`attr.rs`）改成記著名稱和元素，值在元素上時從 slot 讀，拿下來時（`detach_attr_node`）把那時的值給它；元素留著的 `Attr` 照名稱找。對外的 API 沒有變，沒有新的 `unsafe`。

實作時多做的兩件：slot 是只能填一次的格子（「緩衝區不搬、填過的不動」由型別守住）；debug build 數建了幾個屬性物件（`attribute_lists_for_testing`），因為容量的策略弄壞了結果還是對的。clone 原本一個一個加屬性、每個值再查一次字串表，現在直接用原本的字串。都寫進「詳細設計」了。

測試：`cargo test -p dom -p html -p dom_api -p dom_js -p style -p layout -p paint` 通過（`dom` 313 個，其中 `attribute_list` 新的 8 個）；`sanity.py` 的七項通過（計數器加進 `boundary` 的 thread-local 清單）；`cargo clippy -p dom --all-targets -- -D warnings` 通過。

WPT（`python3 scripts/test.py wpt dom/ domparsing/ html/semantics/forms/ html/dom/ css/selectors/ custom-elements/`，清單上的 1532 個測試）：5 個非預期，都和這一段無關。`domparsing/parsed-document-origin.window.html` 的「Document.parseHTMLUnsafe()」是第 1 段記過的；`dom/events/EventListener-incumbent-global-1.sub.html`、`-2.sub.html`（預期 TIMEOUT，跑出 FAIL）和 `html/dom/elements/global-attributes/dir_auto-pre-mixed.html`、`dir_auto-pre-N-between-Rs.html`（預期 FAIL，跑出 PASS）在這份 RFC 之前的 `ac759eca` 上單獨跑也是一樣的結果，預期結果沒有跟上，沒有在這裡改。

mutation test（`mutants-2.toml`，31 條，測試指令 `cargo test -q -p dom -p html -p dom_api`，在 16 GB 的 cgroup 裡）：31 條都抓到。

| 弄壞了什麼 | 結果 |
| --- | --- |
| 容量：第一個物件只有一個 slot、長大時只多一個、拿掉一個之後沒有空位、parser 的物件沒有空位、clone 不先配、沒有屬性的 clone 也配（6 條） | 抓到（`attribute_list::few_lists_are_made`） |
| 加屬性：填了 slot 不加個數、新的物件只有新的屬性、新的物件沒有換上去（3 條） | 抓到 |
| 移除：只留被移除的、拿掉最後一個還留著物件、它的 `Attr` 沒有拿下來（3 條） | 抓到 |
| 不通知的寫入（`style` 的同步）：已有的不改、沒有的不加（2 條） | 抓到 |
| 照 index 讀：超過最後一個時給第一個 | 抓到 |
| `Attr` 的值：在元素上時讀自己的、寫自己的；拿下來時沒有拿到值、還記著元素、元素還留著它（5 條） | 抓到 |
| 元素留著的 `Attr`：任何一個都算這個屬性的（找的時候、拿下來的時候各 1 條） | 抓到 |
| `setAttributeNode`：換掉時不改名稱、不改值、被換掉的沒有拿下來、換上的沒有記元素、沒有留著；加在最後時沒有記元素、沒有留著（7 條） | 抓到（`an_attr_put_on_an_element_is_its_attribute`、`an_attr_put_in_place_of_another_brings_its_prefix`） |
| `removeAttributeNode` 移除第一個屬性；`Attr` 的 clone 沒有值（2 條） | 抓到 |

### 第 2 段的量測（2026-12-08，Linux）

量法和第 1 段一樣，對這一段之前的 `b432714e`（程式和 `6bb10f76` 一樣）。計時量了三次（第三次是下面的實驗版本），取樣兩次。

| | 之前 | 之後 | 變化 |
| --- | ---: | ---: | ---: |
| TodoMVC-jQuery（ms），第一次 | 100.5 | 96.4 | −4.1% |
| TodoMVC-jQuery（ms），第二次 | 107.5 | 101.8 | −5.3% |
| TodoMVC-JavaScript-ES6-Webpack-Complex-DOM（ms），第一次 | 37.8 | 37.9 | +0.3% |
| Complex-DOM（ms），第二次 | 39.4 | 39.9 | +1.4% |
| `parser/innerHTML-setter.html`（runs/s） | 13516 | 13454 | −0.5% |
| `parser/innerHTML-setter-siblings.html`（runs/s） | 59693 | 59969 | +0.5% |
| `parser/tiny-innerHTML.html`（runs/s） | 73.0 | 71.3 | −2.3% |
| `innerHTML` 底下，cycle 的樣本 | 7904 | 7774 | −1.6% |
| `innerHTML` 底下，指令的樣本 | 35433 | 34056 | −3.9% |
| 　`create_html_element_with_attributes`，cycle | 2187 | 2012 | −8.0% |
| 　`create_html_element_with_attributes`，指令 | 7951 | 6642 | −16.5% |
| 兩個 suite 全部的 cycle 樣本 | 19575 | 19397 | −0.9% |
| 兩個 suite 全部的指令樣本 | 69341 | 66936 | −3.5% |
| Complex-DOM 的 renderer 的 peak 記憶體，第一次 | 319 MB | 385 MB | +21% |
| Complex-DOM 的 renderer 的 peak 記憶體，第二次 | 324 MB | 337 MB | +4% |
| jQuery 的 renderer 的 peak 記憶體，第一次／第二次 | 371／367 MB | 380／364 MB | 沒有差 |

看到的三件事：

1. **指令少了，cycle 沒有跟著少。** 指令兩次取樣都少 3.8–3.9%（`HeapVector::new_in` 的 1041 個樣本沒了，屬性的 `alloc_at` 534 → 362，`attribute_changed` 1985 → 1407），cycle 一次 −1.6%、一次 +2.9%（實驗版本的那次），在雜訊裡；IPC 從 3.67 掉到 3.58。`intern_value` 的指令沒變（1246 → 1448、1336 → 1339）但 cycle 多了（310 → 469、336 → 583），新的 `push_attribute` 192–275 個 cycle，allocator 的 `_mi_page_malloc_zero` 多 40–60 個。也就是省掉的配置，被寫進一般 allocator 給的那一塊（不是 GC heap 裡連續配出來的）時的等待吃掉大半。換算成每 5 個 iteration 的樣本數，1299 沒有可見的變化。
2. **jQuery 的時間三次都少 3–5%**，每一輪都少；Complex-DOM 和 blink-perf 的三頁持平。時間少得比 cycle 的樣本多，原因沒有查出來。
3. **回報給 V8 的 DOM 大小變小了。** slot 在 GC heap 外面，`Dom::used_bytes` 只算 heap 裡的物件，原本每個屬性一個物件有算、現在沒有。取樣裡不是配置失敗觸發的 `Heap::CollectGarbage` 從 37 個樣本變成 0，`sweep_at_safepoint` 從 75 變成 1。

**實驗（沒有 commit）**：把活著的 slot 的 bytes 加回 `used_bytes` 和 `counted_bytes`（thread-local 的計數，建的時候加、finalizer 減）。

| | 這一段之前 | 實驗版本 | 變化 |
| --- | ---: | ---: | ---: |
| TodoMVC-jQuery（ms） | 99.3 | 96.2 | −3.2% |
| Complex-DOM（ms） | 38.1 | 37.9 | −0.5% |
| Complex-DOM 的 renderer 的 peak 記憶體 | 316 MB | 373 MB | +18% |
| `innerHTML` 底下，cycle／指令的樣本 | 7681／35467 | 7902／34109 | +2.9%／−3.8% |
| `Heap::CollectGarbage`／`sweep_at_safepoint` 的 cycle 樣本 | 15／83 | 22／102 | GC 的次數回來了 |

對已經 commit 的第 2 段，實驗版本是 jQuery −0.6%、Complex-DOM +1.6%（雜訊裡），Complex-DOM 的 renderer 339 → 322 MB。所以時間少的那 3–5% 不是少跑 GC 換來的；Complex-DOM 的 peak 記憶體比較高（這一段之前五次量到 316–329 MB，之後五次是 322、337、339、373、385 MB）也不是回報的大小造成的，原因還沒有查出來。

### 第 2 段的實驗：slot 放在 GC 物件裡（2026-12-08，沒有 commit）

推測是上面第 1 點的原因在「slot 那一塊在 GC heap 外面」。實驗：屬性在 8 個以內時 slot 直接放在物件裡（1 到 8 個 slot 各一種固定大小的物件，`LocalExternal<[OnceCell<Attribute>; N]>`，元素的邊改成 `Member<Erased>`、讀的時候照型別分），超過 8 個照舊用 heap 外的一塊。不用改 elise。`dom`、`html`、`dom_api`、`dom_js` 的測試通過。

| | 這一段之前（`b432714e`） | 實驗 | 變化 |
| --- | ---: | ---: | ---: |
| TodoMVC-jQuery（ms） | 101.6 | 95.1 | −6.4% |
| Complex-DOM（ms） | 38.2 | 37.8 | −1.0% |
| `parser/innerHTML-setter.html`（runs/s） | 13499 | 13391 | −0.8% |
| `parser/innerHTML-setter-siblings.html`（runs/s） | 58656 | 59957 | +2.2% |
| `parser/tiny-innerHTML.html`（runs/s） | 72.7 | 73.7 | +1.3% |
| `innerHTML` 底下，cycle／指令的樣本 | 7839／35379 | 7445／34323 | −5.0%／−3.0% |
| 　`create_html_element_with_attributes`，cycle／指令 | 2179／7968 | 1875／6843 | −14.0%／−14.1% |
| 兩個 suite 全部的 cycle／指令樣本 | 19453／69178 | 19183／68197 | −1.4%／−1.4% |
| Complex-DOM 的 renderer 的 peak 記憶體 | 333 MB | 321 MB | 沒有變高 |

| | slot 在 heap 外（`908ef70f`） | 實驗 | 變化 |
| --- | ---: | ---: | ---: |
| TodoMVC-jQuery（ms） | 99.6 | 97.5 | −2.2% |
| Complex-DOM（ms） | 37.9 | 37.5 | −0.9% |
| `innerHTML` 底下，cycle／指令的樣本 | 7874／34122 | 7400／34320 | −6.0%／+0.6% |
| 　`intern_value`，cycle／指令 | 513／1455 | 383／1316 | |
| `sweep_at_safepoint` 的 cycle 樣本 | 4 | 59 | GC 的次數回來了 |
| Complex-DOM 的 renderer 的 peak 記憶體 | 350 MB | 334 MB | |

推測成立：對 slot 在 heap 外的版本，指令一樣多（多的 0.6% 是照型別分的那段），cycle 少 6%。換算成每 5 個 iteration 約 1299 → 1235。回報給 V8 的大小不用另外補，Complex-DOM 的 peak 記憶體沒有變高。各只取樣一輪（三次輪流）。

### 第 2 段：slot 放在屬性物件裡（2026-12-08）

做了什麼（決定第 7 條）：上面的實驗整理成正式的實作，取代 slot 一律在 heap 外的做法。`dom` 的 `AttributeList1`、`2`、`4`、`8`（slot 在物件裡，`attribute_lists!` 產生）和 `LongAttributeList`（超過 8 個，slot 在 heap 外）；元素的邊是 `Member<Erased>`，`AttributeSlots::of` 照型別讀出長度和 slot。`new_attribute_list` 配放得下的最小的一種。其他（加、移除、`Attr` 節點）和前一個 commit 一樣。

測試：`attribute_list` 多了每一種大小的檢查（parser 和 clone 建的是哪一種、填滿之前不用新的、長大一次是兩倍、跨到 heap 外的那一種）、移除之後大小不變（兩個 slot 的）、`a_short_lists_slots_are_the_heaps`（1、2、4、8 個 slot 的 bytes 算在 heap 裡、一種比一種多，3 個屬性和 4 個一樣、5 個和 8 個一樣，9 個的 slot 不在 heap 裡）。`cargo test -p dom -p html -p dom_api -p dom_js -p style -p layout -p paint` 通過（`dom` 314 個）；`sanity.py` 的七項、`cargo fmt --check`、`cargo clippy -p dom --all-targets -- -D warnings` 通過。

WPT（同上面那六個目錄，1532 個測試）：同樣那 5 個和這一段無關的非預期。

mutation test（`mutants-2.toml`，37 條：前面的 31 條照新的程式改寫，加 6 條）：36 條抓到，1 條第一輪沒抓到、補了測試之後抓到。

| 弄壞了什麼 | 結果 |
| --- | --- |
| 前面的 31 條（容量、加、移除、不通知的寫入、照 index 讀、`Attr`） | 30 條抓到 |
| 移除之後的物件只有剛好的容量 | 第一輪沒抓到（測試裡是 8 個 slot 拿掉一個，7 個還是用 8 個 slot 的那種）；在 `few_lists_are_made` 補了兩個 slot 的，抓到 |
| 沒有一種 slot 在物件裡（都在 heap 外）；3 個屬性的在 heap 外；5 到 7 個的在 heap 外；1 個屬性的用兩個 slot 的（4 條） | 抓到（`a_short_lists_slots_are_the_heaps`、`few_lists_are_made`） |
| slot 在物件裡的不數它的屬性 | 抓到 |
| heap 外的那一種配兩倍的 slot | 抓到 |

### 第 2 段做完的量測和檢查（2026-12-08，Linux）

對這一段之前的 `b432714e`，量法同上；計時兩次、取樣一次。

| | 之前 | 之後 | 變化 |
| --- | ---: | ---: | ---: |
| TodoMVC-jQuery（ms），第一次 | 100.9 | 96.8 | −4.1% |
| TodoMVC-jQuery（ms），第二次 | 100.8 | 97.2 | −3.6% |
| Complex-DOM（ms），第一次 | 38.8 | 38.3 | −1.3% |
| Complex-DOM（ms），第二次 | 38.2 | 38.5 | +0.7% |
| `parser/innerHTML-setter.html`（runs/s） | 13486 | 13566 | +0.6% |
| `parser/innerHTML-setter-siblings.html`（runs/s） | 59759 | 59639 | −0.2% |
| `parser/tiny-innerHTML.html`（runs/s） | 72.8 | 73.7 | +1.2% |
| `innerHTML` 底下，cycle 的樣本 | 7747 | 7418 | −4.2% |
| 　解析加建樹 | 5728 | 5405 | |
| 　　`create_html_element_with_attributes` | 2111 | 1982 | |
| 　換掉子節點 | 1960 | 1950 | |
| `innerHTML` 底下，指令的樣本 | 35513 | 34275 | −3.5% |
| 兩個 suite 全部的 cycle／指令樣本 | 19493／69417 | 19095／68165 | −2.0%／−1.8% |
| Complex-DOM 的 renderer 的 peak 記憶體，兩次 | 322、321 MB | 302、312 MB | 沒有變高 |
| `sweep_at_safepoint` 的 cycle 樣本 | 73 | 49 | GC 照常 |

換算成每 5 個 iteration：1291 → 1236（解析加建樹 955 → 901，換掉子節點 327 → 325）。

`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 通過（63 個測試 binary）。

### 第 3 段：input 的型別狀態（2026-12-08）

做了什麼（決定第 9 條的 input 那一半；空白文字的字串表也做了、測了，量測之後拿掉，見下一節）：

- `ElementData::input`：input 的型別狀態從 `FormAssociation` 搬到 element data；`input_made` 不再建表單關聯，`Cx::input` 和文字控制項的兩處從 element data 讀。`FormAssociation` 少一個欄位。

測試：`attributes::an_input_has_no_form_association_until_it_needs_one`（parser 的和 `createElement` 的 input、插進沒有 form 的樹、clone 都沒有表單關聯，型別、checkedness、值照常；問了 `labels` 或有了 form owner 才有，之後型別和值照舊）。`cargo test -p dom -p html -p dom_api -p dom_js -p style -p layout -p paint` 通過；`sanity.py` 的七項、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（63 個 binary）通過（後三項是兩件都做的時候跑的）。

WPT（上面那六個目錄加 `html/semantics/text-level-semantics/`，1536 個測試）：同樣那 5 個和這份 RFC 無關的非預期。

mutation test（`mutants-3.toml`，`cargo test -q -p dom -p html -p dom_api`，16 GB 的 cgroup）：input 的 2 條（建的時候也建表單關聯；型別狀態沒有掛上去）都抓到（`an_input_has_no_form_association_until_it_needs_one` 和 input 的其他測試）。字串表還在的時候它的 7 條也都抓到，和它一起拿掉了。

### 第 3 段的量測：空白文字的字串表拿掉（2026-12-08）

對第 3 段之前的 `708d0448`，兩個 suite 計時和取樣各兩輪（每輪各跑 3 次），blink-perf 三頁。兩件都做的時候：

| | 第一輪 | 第二輪 |
| --- | --- | --- |
| TodoMVC-jQuery（ms） | 96.3 → 94.1（−2.3%） | 94.4 → 93.6（−0.7%） |
| Complex-DOM（ms） | 38.6 → 37.7（−2.3%） | 37.6 → 37.2（−0.9%） |
| `set_inner_html` 底下的 cycle 樣本 | 7320 → 7212 | 7469 → 7277 |
| 其中 `make_element` | 509 → 420 | 524 → 408 |
| 其中建文字節點 | 502 → 615 | 540 → 647 |

- input 的那一半照估計：`make_element` 每輪少約 100 個樣本（每 5 個 iteration 約 17）。
- 文字的那一半是反的：建文字節點每輪多約 110 個樣本，指令 2174 → 2968。它底下 malloc 的樣本 27 → 10、整個 suite 的 `mi_free` 81 → 66，省下的就這些；`create_text` 自己多了 108 個樣本（判斷和查表）。所以拿掉（決定第 10 條），程式回到 `708d0448` 的樣子，測試和 mutation 的 7 條一起拿掉。
- blink-perf 的 `parser/tiny-innerHTML.html` 在兩件都做的 build 上是 74.1 → 58.5（−21%），拿掉文字的那一半之後是 73.3 → 71.3（−2.7%）；另外兩頁都在 ±2.2% 以內。這一頁的數字會隨 build 在 58、68、73 幾個值之間跳（前兩段也出現過 58.4 對 73.1 和 67.9 對 72.9），不拿它當依據。

只留 input 之後重跑 mutation test（`mutants-3.toml` 剩 2 條）：2 條都抓到；`cargo test -p dom` 通過。

### 第 3 段最後的量測：只留 input（2026-12-08）

對 `708d0448`，兩個 suite 計時和取樣各兩輪（每輪各跑 3 次）。

| | 第一輪 | 第二輪 |
| --- | --- | --- |
| TodoMVC-jQuery（ms） | 97.9 → 94.0（−4.0%） | 96.0 → 94.5（−1.7%） |
| Complex-DOM（ms） | 38.1 → 37.7（−0.9%） | 38.2 → 37.6（−1.4%） |
| `set_inner_html` 底下的 cycle 樣本 | 7303 → 7381 | 7353 → 7389 |
| `set_inner_html` 底下的指令樣本 | 34299 → 33963 | 34323 → 33822 |
| 其中 `make_element`（cycle） | 496 → 422 | 503 → 427 |
| 其中 `make_element`（指令） | 2009 → 1637 | 2065 → 1774 |
| 其中建文字節點（cycle） | 481 → 503 | 491 → 511 |

- `make_element` 四輪（含上一節的兩輪）都少 75 到 115 個樣本，指令少 1.0% 到 1.5%；`innerHTML` 底下合計的 cycle 這兩輪沒有少（+78、+36），多出來的在 `fast_path::scan`（1716 → 1809、1725 → 1781，指令沒有多），是這一輪的雜訊：這一段的效益比一輪的雜訊（約 ±100）小。
- 留著的理由：少一個物件、沒有多機制（一個欄位換了位置），建元素的樣本每一輪都少。
- 每 5 個 iteration：1236 → 約 1230（合計看不出差別；照 `make_element` 算是少 13）。
- blink-perf 三頁（上一節，只留 input 的 build）：−0.5%、+0.5%、−2.7%（`tiny-innerHTML`，這一頁隨 build 跳）。

### 第 4 段之一：掃描時每段文字和屬性值只看一趟（2026-12-08）

做了什麼（決定第 11 條的第 1 件）：`html` 的 `fast_path::run` 從一個位置走到結尾的 byte（文字是 `<`，有引號的值是那個引號）或輸入的結尾，一趟裡數換行、記有沒有 `&`、碰到 NUL 或 CR 放棄；要多看一眼的 byte 用一張 256 格的表分出來（`NOTABLE`）。沒有引號的值在原本找結尾的迴圈裡順便看。有 `&` 的才進 `decode`（只剩替換的部分）。之前是找結尾、數換行、檢查 NUL 和 CR、找 `&` 各一趟。

測試：`fast_path::text_and_values_are_taken_as_they_are_passed`（文字裡的引號、值裡的 `<` 和另一種引號、三種值和文字裡的 character reference、結尾在輸入最後的文字；NUL 和 CR 在文字、兩種引號的值、沒有引號的值裡都放棄，沒有關的值、不認得的 reference 也是）、`each_text_and_value_is_decoded_once`（計數改成只算真的替換的：有 reference 的各一次，沒有的 0 次）、`inline_handlers_get_each_tags_line` 加了文字和值裡有 reference 又有換行的行號。`cargo test -p html -p dom_api -p dom_js` 通過；`cargo clippy -p html --all-targets -- -D warnings` 通過。

WPT（`domparsing/`、`html/syntax/parsing/`、`dom/nodes/`，500 個測試）：只有 `parsed-document-origin` 的 `parseHTMLUnsafe` 那一個既有的非預期。

mutation test（`mutants-4a.toml`，`cargo test -q -p html`，16 GB 的 cgroup）：20 條裡 18 條抓到，2 條是等價的、從 spec 拿掉：

| 弄壞了什麼 | 結果 |
| --- | --- |
| 表裡少 `<`、`"`、`'`、`&`、換行、CR、NUL 其中一個（7 條） | 抓到 |
| NUL 或 CR 放行（3 條）；`&` 沒記、換行沒數；結尾在輸入最後或在結尾的 byte 時當成沒有 reference（共 7 條） | 抓到 |
| 沒有引號的值：NUL 放行、`&` 沒記（2 條） | 抓到 |
| 全部都解碼、全部都不解碼（2 條） | 抓到（`each_text_and_value_is_decoded_once`） |
| 沒有關的值不放棄 | 等價：值到輸入的結尾時後面沒有 `>`，下一步就放棄。原本寫的這個檢查是多的，拿掉了 |
| 文字的下一個位置至少往前一格 | 等價：文字的第一個 byte 不是 `<`，結尾一定在它後面 |

### 第 4 段之二：插入和移除時表單的步驟只走子樹一趟（2026-12-08）

做了什麼（決定第 11 條的第 2 件）：`dom` 的 `form_subtree_inserted` 原本的那一趟（listed element）順便記子樹裡有沒有 option，有才呼叫 `options_inserted`（它原本自己先走一趟找 option）；子樹裡每個 listed element 最近的祖先 form 只在第一次要用時往上找一次（`reset_form_owner_under`：父節點是 form 就是它，否則父節點最近的祖先 form），那一趟走到子樹裡的 form 之後的元素照舊各自往上找。`form_subtree_removed` 的四趟（option、radio button、沒有 form 時的 listed element、有 form 時的 listed element 和 form）合成一趟，走完再做 select 的選項、radio 的群組的步驟（都只是標記，和 owner 重設的先後無關）。找文字的那一趟留著：碰到第一個文字就停，通常是第一個子節點。

測試：既有的測試已經涵蓋 owner 的各種情形（下面的 mutation）；radio button 進出樹時「在別處的同一組」要重新 style 原本沒有測試守，加了 `style` 的 `form_states::indeterminate_follows_a_radio_button_elsewhere_in_the_tree`。`cargo test -p dom -p dom_api -p dom_js -p style -p html` 通過；`cargo clippy -p dom --all-targets -- -D warnings` 通過。

WPT（`html/semantics/forms/`、`html/semantics/selectors/`、`dom/nodes/`、`domparsing/`，750 個測試）：只有 `parsed-document-origin` 的 `parseHTMLUnsafe` 那一個既有的非預期。

mutation test（`mutants-4b.toml`，`cargo test -q -p dom -p dom_api -p dom_js -p style`，16 GB 的 cgroup）：18 條裡 16 條抓到（其中 2 條第一輪沒抓到：指令原本沒有跑 `style` 的測試，加上之後抓到 1 條，另 1 條補了上面的測試之後抓到），2 條等價、從 spec 拿掉：

| 弄壞了什麼 | 結果 |
| --- | --- |
| 沒記子樹裡的 form；子樹裡有 form 也用父節點那邊的；父節點是 form 時沒當成它；只看父節點不往上找（4 條） | 抓到（`dom` 既有的測試） |
| 不看 `form` 屬性；重設時沒清 parser 的旗標（2 條） | 抓到 |
| 插入、移除時沒記 option；文字進出時沒看 option（4 條） | 抓到 |
| 插入、移除時沒記 radio button（2 條） | 抓到（`style` 的 `form_states`；移除的那一條要新的測試） |
| 移除時 owner 留在外面的沒重設；有元素在外面的 form 沒記；fieldset 的 disabled 快取沒清；`form` 屬性沒重看（4 條） | 抓到 |
| 不在文件裡的移除也記 radio button | 等價：`radio_groups_changed` 自己看父節點是不是 connected |
| replace all 中途也記移除的 option | 等價：`options_removed` 自己看是不是在 replace all 裡。原本多寫了一次這個檢查，拿掉了 |

### 第 4 段之三：connected 的步驟照節點先擋（2026-12-08）

做了什麼（決定第 11 條的第 3 件）：`dom` 的名稱表多一張 `CONNECTED_WITH_MORE`（`build.rs` 產生，和 `MADE_WITH_MORE` 一樣一個名稱一格：iframe、script、link、base、meta），`names::connected_with_more` 讀它。插入的走訪對每個節點先看 `has_connection_steps`：名稱在表裡，或者頁面出現過 `autofocus` 而且節點的 bloom filter 有 `autofocus` 的 bits（bloom filter 本來就記著節點自己和子孫的屬性名稱，selector 的查詢靠它跳過子樹；沒有那些 bits 就一定沒有那個屬性），才呼叫 `connection_steps`。之前是每個節點都呼叫，裡面逐一比五種名稱、頁面出現過 `autofocus` 時每個元素查一次屬性。

測試：`scripts::elements_with_autofocus_are_recorded_as_they_are_connected`（新的：`autofocus` 是設的、和元素一起建的、clone 來的、SVG 元素的，都照樹的順序記下；沒有的、設了又拿掉的不記；拿出來再接上再記一次）。五種名稱的步驟既有的測試都守得住（下面的 mutation）。`cargo test -p dom -p dom_api -p dom_js -p style -p html` 通過；`cargo clippy -p dom --all-targets -- -D warnings` 通過。

WPT（`html/semantics/forms/`、`html/interaction/focus/`、`html/semantics/scripting-1/`、`html/semantics/document-metadata/`、`dom/nodes/`、`domparsing/`，1179 個測試）：只有 `parsed-document-origin` 的 `parseHTMLUnsafe` 那一個既有的非預期。

mutation test（`mutants-4c.toml`，9 條，`cargo test -q -p dom -p dom_api -p dom_js`，16 GB 的 cgroup）：9 條都抓到，其中 `autofocus` 的 3 條第一輪沒抓到（元素連上時記 `autofocus` 在這三個 crate 原本沒有測試），補了上面的測試之後抓到。

| 弄壞了什麼 | 結果 |
| --- | --- |
| 表裡少 iframe、script、link、base、meta 其中一個（5 條） | 抓到（既有的測試） |
| 不看 `autofocus`；看的是別的屬性的 bits；出現過 `autofocus` 之前才看（3 條） | 抓到（新的測試） |
| 判斷反過來 | 抓到 |

判斷一律當成「是」是等價的（步驟自己再看一次），沒有放進 spec，記在 `docs/test-gaps.md`。

### 第 4 段的量測（2026-12-08）

對第 3 段結束時的 `e34a3248`，兩個 suite 計時和取樣各兩輪（每輪各跑 3 次），blink-perf 三頁。

| | 第一輪 | 第二輪 |
| --- | --- | --- |
| TodoMVC-jQuery（ms） | 96.5 → 94.2（−2.4%；三次是 89.9、153.0、88.5，中間那次是離群值） | 96.0 → 89.4（−6.9%） |
| Complex-DOM（ms） | 38.4 → 36.8（−4.0%） | 37.9 → 37.0（−2.5%） |
| `set_inner_html` 底下的 cycle 樣本 | 7421 → 6197（−16.5%） | 7275 → 6197（−14.8%） |
| `set_inner_html` 底下的指令樣本 | 33883 → 28249（−16.6%） | 33926 → 28330（−16.5%） |

三件各自的樣本（cycle，兩輪）：

| | 第一輪 | 第二輪 | 每 5 個 iteration | 原本估的 |
| --- | --- | --- | --- | --- |
| 掃描（`fast_path::scan`） | 1719 → 1225 | 1653 → 1145 | 少約 83 | 50 到 60 |
| 表單的步驟（插入加移除） | 692 → 437 | 659 → 493 | 少約 35 | 約 40 |
| connected 的走訪 | 563 → 260 | 564 → 272 | 少約 50 | 約 30 |

- 三件都留。合計每 5 個 iteration 約 1230 → 1033（目標 1000；沒有 PGO 的 Blink 是 1300）。
- blink-perf：`parser/innerHTML-setter.html` +2.5%、`innerHTML-setter-siblings.html` +2.3%、`tiny-innerHTML.html` +9.2%（72.0 → 78.6；這一頁會隨 build 跳，但 78 比之前看過的幾個值都高）。
- 記憶體（renderer 的 peak）：jQuery 359 → 362、356 → 356 MB，Complex-DOM 325 → 339、335 → 327 MB，在兩輪之間的差別裡。
- 整階段的檢查：`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（63 個 binary）、`cargo fmt --check` 通過。

### 整份做完時（2026-12-08）

**檢查**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（63 個測試 binary）在最後一個改程式的 commit（`bf7a2c7c`）上通過，之後只改文件；`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 通過。merge 前 rebase 到 `main`（`df2dada0`，V8 的 fork 換到 `machopo-v152.2.0-37`）之後這幾項再跑一次，都通過（63 個測試 binary）。整套的 WPT 由 CI 跑；各段跑過的目錄裡只有 5 個和這份 RFC 無關的非預期，在開始前的 `ac759eca` 上單獨跑也一樣，沒有在這裡改：`domparsing/parsed-document-origin.window.html` 的「Document.parseHTMLUnsafe()」、`dom/events/EventListener-incumbent-global-1.sub.html` 和 `-2.sub.html`、`html/dom/elements/global-attributes/dir_auto-pre-mixed.html` 和 `dir_auto-pre-N-between-Rs.html`。

**對開始前的 `main`（`ac759eca`）**，整套 20 個 suite：計時一次（兩邊各跑 3 次），取樣一次（兩邊各 3 次）。

- 20 個 suite 的幾何平均：−1.5%。記憶體的 peak 各 suite −2.1% 到 +3.3%。
- 設定 `innerHTML` 底下的 cycle 樣本（20 個 suite 合計，三次）：8987 → 6402（−28.8%），每 5 個 iteration 1498 → 1067；指令 42136 → 28580（−32.2%）。

| Suite | 時間（ms） | 變化 | 取樣的指令數 |
| --- | --- | --- | --- |
| TodoMVC-jQuery | 104.9 → 88.1 | −16.0% | −21.0% |
| TodoMVC-JavaScript-ES6-Webpack-Complex-DOM | 39.0 → 37.2 | −4.9% | −9.2% |
| TodoMVC-JavaScript-ES5 | 27.6 → 26.4 | −4.5% | −8.9% |
| TodoMVC-Lit-Complex-DOM | 18.6 → 18.1 | −3.0% | −0.3% |
| TodoMVC-Backbone | 21.2 → 20.8 | −2.1% | −2.0% |
| TodoMVC-React-Complex-DOM | 30.2 → 30.2 | +0.2% | −1.4% |

其他 14 個 suite 的時間在 −1.7% 到 +3.2% 之間，取樣的指令數都在 ±0.8% 以內：沒有一個 suite 的指令變多。時間變多最多的是 TodoMVC-Preact-Complex-DOM（14.0 → 14.5，+3.2%），它取樣的 cycle 是 +0.1%、指令 −0.2%，是計時的雜訊。取樣那一次 Charts-observable-plot 和 React-Stockcharts-SVG 的 cycle 多了 13.6% 和 10.0%，指令沒有變（+0.3%、−0.4%），計時那一次是 +1.6% 和 −1.5%：是取樣那一次的雜訊。

**設定 `innerHTML` 底下剩下的時間**（同一次取樣，做完的那一側，20 個 suite、三次合計的 cycle 樣本）：

- 解析加建樹（`parse_fragment_with`）4912：建元素連同屬性 1842（`attribute_changed` 444、`make_element` 407、`intern_value` 337、`push_attribute` 278）、`scan` 1277、建文字節點（`character_data`）482、`append_new` 402、屬性名稱的 `names::intern` 244。
- 換掉舊的子節點（`replace_all_moving`）1436：接上新的（`insert_moving`）828、移除舊的（`remove_noting`）583。

和開始前取樣的 Chromium 158（沒有 PGO 的 Blink）比，每 5 個 iteration：

| | 開始時 | 做完 | Blink（沒有 PGO） | 做完對 Blink |
| --- | ---: | ---: | ---: | ---: |
| 解析加建樹 | 1197 | 819 | 825 | 0.99 |
| 把舊的子節點換成新的 | 357 | 239 | 447 | 0.53 |
| 合計 | 1554 | 1067 | 1300 | 0.82 |

目標是 0.77 倍（約 1000），沒有到。Blink 的數字是 2026-12-07 量的，這一次沒有重新取樣它；兩次取樣之間 machopo 開始前的那一側是 1554 和 1498，比值的不確定大約 ±0.03。剩下比目標多的在解析加建樹，最大的一塊是建元素本身。

**對 Chrome for Testing 152.0.7977.82**（`bench.py speedometer`，machopo `fa838346`，兩邊各 10 個 iteration、一個接一個跑，每個 suite 總時間的中位數）：20 個 suite 合計 machopo 726.5 ms、Chrome 669.5 ms（1.09）；每個 suite 的比值的幾何平均 1.12。

| Suite | machopo | Chrome | 比值 |
| --- | ---: | ---: | ---: |
| TodoMVC-JavaScript-ES5 | 25.1 | 24.6 | 1.02 |
| TodoMVC-JavaScript-ES6-Webpack-Complex-DOM | 36.6 | 26.6 | 1.38 |
| TodoMVC-WebComponents | 20.4 | 13.0 | 1.56 |
| TodoMVC-React-Complex-DOM | 30.3 | 25.9 | 1.17 |
| TodoMVC-React-Redux | 27.1 | 25.9 | 1.04 |
| TodoMVC-Backbone | 19.8 | 20.3 | 0.97 |
| TodoMVC-Angular-Complex-DOM | 29.1 | 24.2 | 1.20 |
| TodoMVC-Vue | 21.9 | 17.1 | 1.28 |
| TodoMVC-jQuery | 86.1 | 76.5 | 1.13 |
| TodoMVC-Preact-Complex-DOM | 14.4 | 11.3 | 1.28 |
| TodoMVC-Svelte-Complex-DOM | 13.3 | 10.0 | 1.34 |
| TodoMVC-Lit-Complex-DOM | 17.8 | 14.4 | 1.23 |
| NewsSite-Next | 63.4 | 64.9 | 0.98 |
| NewsSite-Nuxt | 53.3 | 49.6 | 1.08 |
| Editor-CodeMirror | 19.8 | 18.4 | 1.08 |
| Editor-TipTap | 34.0 | 45.2 | 0.75 |
| Charts-observable-plot | 34.9 | 36.4 | 0.96 |
| Charts-chartjs | 58.1 | 61.8 | 0.94 |
| React-Stockcharts-SVG | 74.6 | 57.3 | 1.30 |
| Perf-Dashboard | 46.5 | 46.1 | 1.01 |

2026-12-07 的快照（這份 RFC 之前）是 763.8 對 672.4 ms、幾何平均 1.16。TodoMVC-jQuery 從 1.38 降到 1.13，TodoMVC-JavaScript-ES6-Webpack-Complex-DOM 從 1.52 降到 1.38；設定 `innerHTML` 只佔全部時間的 8%，所以整體只動這麼多。

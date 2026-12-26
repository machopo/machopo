# RFC 0269 的進度：有 `:has()` 時只重算受影響的元素

<!-- 設計理由寫在 README.md，支撐決定的查證和量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-26

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 過濾：和 `:has()` 無關的改動不再整份重算 | ✅ | 2026-12-26 |
| 2 往上找：有關的改動只重算受影響的元素 | ✅ | 2026-12-26 |
| 3 位置寫在前面的規則：兄弟進出之後底下也重算 | ✅ | 2026-12-26 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 有關的改動重算有 `:has()` 的元素，無關的只重算自己：名稱、屬性的值、compound 的其他名稱、進出的節點、位置、`:empty`、狀態、祖先的 `lang` 和 `dir` | `cargo test -p style --test it has::` |
| `:has()` 寫在 selector 的哪裡都對：重算的元素和同一個位置寫 class 時一樣（`has::a_has_anywhere_in_a_selector_counts`） | 同上 |
| 後來才加進來的、因為旁邊的拿掉才輪到的，之後改了找得到上面（`has::what_came_where_a_has_looks_counts_as_it_changes`、`has::what_a_removal_brings_beside_an_element_counts`） | 同上 |
| 括號裡的清單問到外面的元素（`has::what_a_nested_list_asks_of_may_be_elsewhere`） | 同上 |
| 沒看過的、只是被問到的元素不多重算（`has::an_element_whose_has_didnt_look_isnt_styled_again`、`has::an_element_an_argument_asks_of_isnt_styled_again`） | 同上 |
| shadow tree 的 `:has()` 不拖累外面的文件；`:host(:has(…))`、`:has(:host(…))` 看對的那棵樹 | 同上 |
| shadow tree 的 `:has()` 的樣式表拿掉、或 media 不符合之後就不算數，文件又能平行重算 | `cargo test -p style --test it parallel::` |
| 不管怎麼改，結果和新的 engine 從頭算的一樣：1,200 組隨機的 `:has()` 規則各做 30 步隨機的 DOM 改動，中途也換規則，四分之一在 shadow tree 裡 | `cargo test -p style --test it has::any_change_styles_what_a_new_engine_does` |
| 兄弟進出、或改了 `of S` 用到的 class 之後，規則問到祖先的位置的（`li:first-child a`、`.a + .b .c`），底下重算的是規則說的，也不多重算（`place::what_is_below_an_element_that_moved_is_styled_again`、`place::nothing_else_below_an_element_that_moved_is_styled_again`） | `cargo test -p style --test it place::` |
| `@scope`、`:host()`、`::slotted()`、UA shadow tree 的部件、空的 host 和 slot 也是（`place::` 的其他測試） | 同上 |
| 樣式表的規則和它配到的元素在同一次更新裡一起改（`place::what_a_rule_gone_with_a_change_matched_is_styled_again`、`place::what_a_rule_gone_with_its_hosts_change_matched_is_styled_again`） | 同上 |
| 位置的規則不管怎麼改，結果和新的 engine 一樣：1,200 組隨機的規則各做 30 步，每三組有一組關掉 debug build 的檢查 | `cargo test -p style --test it place::any_change_styles_what_a_new_engine_does` |
| 沒有重算的元素，重新算一次還是一樣 | debug build 每次重算之後都檢查（`check_not_restyled`），所有開網頁的測試都會踩到 |
| WPT 的 `:has()` | `python3 scripts/test.py wpt css/selectors`（`tests/wpt/include.txt` 的「`:has()`」一節） |
| 速度 | 沒有自動測試，數字在「做過的檢查」 |

## 做過的檢查

2026-12-26，Windows 11，i9-13900K、RX 7900 XTX。

### 速度

`perf` build，改之前是 `4c24add1`，同一天用同樣的方法量（`details.md` 的「實測」）。

和 `:has()` 無關的改動：

| 切換一個沒有規則用到的 class，再讀 style | 改之前 | 第 1 段 | 第 2 段 |
| --- | --- | --- | --- |
| Stack Overflow | 74.9 ms | 0.1 ms | 0.1 ms |
| The Verge | 44 ms | 0 ms | 0 ms |
| GitHub 的 repo 首頁 | 23.8 ms | 0 ms | 0 ms |
| apple.com | 15.7 ms | 0 ms | 0 ms |
| MDN 的 `:has` | 13.3 ms | 0 ms | 0 ms |
| YouTube 的影片頁 | 10.2 ms | 0 ms | 0 ms |
| web.dev | 7.4 ms | 0 ms | 0 ms |
| Wikipedia 的條目 | 6.2 ms | 0 ms | 0 ms |

紐約時報會出現機器人驗證，沒有再量。

有關的改動：把這個網站自己的 `:has()` 括號裡寫到的 class 一個一個切換（切在本來就有它的元素上，沒有的話切在頁面中間的一個），每個取中位數。第 1 段時只要算有關就是整份重算，也就是上表「改之前」那麼久。

| 網站 | 幾個 class | 第 2 段，中間的那個和最久的 | 把 `:has()` 規則刪掉之後 | Chrome |
| --- | --- | --- | --- | --- |
| Stack Overflow | 4 | 0.7、8.5 ms | 0.1、0.1 ms | 0.2、4.5 ms |
| The Verge | 8 | 0、0.2 ms | 0、0.2 ms | 0、0.1 ms |
| GitHub 的 repo 首頁 | 35 | 0、2 ms | 0、1.8 ms | 0、0.9 ms |
| apple.com | 1 | 0 ms | 0 ms | 0 ms |
| Wikipedia 的條目 | 5 | 0、0.2 ms | 0、0.2 ms | 0、0.4 ms |
| YouTube 的影片頁 | 14 | 0.1、0.1 ms | 0、0.2 ms | 0、0.1 ms |
| MDN 的 `:has` | 3 | 0、0.1 ms | 0、0.1 ms | 沒量 |

- Stack Overflow 的 8.5 ms 是 `html:has(.disable-document-scroll) body { padding-top: 0 }` 這類規則真的成立了，整頁要重新排版，Chrome 也要 4.5 ms。

| YouTube | 改之前 | 第 1 段 | 第 2 段 | Chrome |
| --- | --- | --- | --- | --- |
| 在選單裡換畫質，到舊的影片拿掉 | 660 ms | 31、29、24 ms | 18、18、19 ms | 21 ms |
| 到新的開始播 | 777 ms | 39、38、33 ms（不用跳位置，見下） | 26、27 ms，要跳位置的那次 90 ms | 97 ms |
| 關選單時焦點移回按鈕 | 沒有分開量 | 13 ms | 0.4 ms 以下 | 沒量 |
| 載入的前 5 秒，main thread 忙 | 2,885、2,880 ms | 1,879、2,063 ms | 1,589、1,593 ms | 沒量 |
| 其中 `Document::UpdateStyle` | 1,249、1,229 ms | 433、476 ms | 123、124 ms | 沒量 |

- 換畫質時，新的影片有時要先跳回原來的位置，要多約 70 ms，和 `:has()` 無關：把 `:has()` 規則都刪掉時是 20 和 91 ms。

| 小頁面，4,404 個元素 | 改之前 | 第 1 段 | 第 2 段 |
| --- | --- | --- | --- |
| 沒有 `:has()` | 0.1 ms | 0.1 ms | 0.1 ms |
| 什麼都不符合的 `:has()` | 1.7 ms | 0.1 ms | 0.1 ms |
| `.card:has(.on)`，切換 `on` | 1.8 ms | 1.8 ms | 0.1 ms |
| 同一條，切換別的 class | 1.8 ms | 0.1 ms | 0.1 ms |
| `:has()` 只在一棵 shadow tree 裡 | 2.5 ms | 0.1 ms | 0.1 ms |
| 拿掉那份樣式表，或拿掉整個 host | 2.5 ms | 0.1 ms | 0.1 ms |

故意做得很極端的頁面。22,002 個元素，`<body>` 上掛 N 條 `:has()`，切換一個 class 讓第一條的結果改變（不加 bloom filter 時的代價，README 的第 4 條）：

| `<body>` 上的 `:has()` | 第 1 段 | 第 2 段 | 決定前的估計 | Chrome |
| --- | --- | --- | --- | --- |
| 1 條 | 15.7 ms | 0.3 ms | 0.3 ms | 0.2 ms |
| 10 條，其他的名稱都不存在 | 17.1 ms | 3 ms | 2.5 ms | 0.2 ms |
| 50 條，其他的名稱都不存在 | 28.9 ms | 14.6 ms | 13 ms | 0.2 ms |
| 50 條，其他的名稱存在但不符合 | 31 ms | 15.2 ms | 沒有估 | 11.8 ms |

很長的清單，`li:has(~ .on)`，切換最後一個的 `on`：

| 幾個 `<li>` | 第 1 段 | 第 2 段 | 第一次算 | Chrome |
| --- | --- | --- | --- | --- |
| 1,000 | 12 ms | 7.5 ms | 6 ms | 2.8 ms |
| 5,000 | 278 ms | 147 ms | 135 ms | 36.7 ms |

- 第 1 段的一次改動比第一次算還久，是因為找到之後，又從找到的那個一路走回起點確認位置，等於走兩趟。括號裡只有一個 compound 時（`~ .on`），找的時候就是從起點走過去的，不用再確認，拿掉之後兩個差不多。
- 剩下的差距沒有查。Chrome 會在元素之間共用找過的結果（`details.md` 的「Chromium」），我們只記同一個元素的，應該是差在這裡【推論】。

`has-complexity.html` 的步驟還是線性的：25,000 個元素全部約 0.13 秒，8,000 個約 0.05 秒。

第 3 段。1,000 個 `<li>`、每個底下 8 個元素的清單，在最前面插入一個，再讀 style（不含排版）；規則設的是 `outline`，不會繼承下去：

| 規則 | 第 2 段 | 第 3 段 | Chrome |
| --- | --- | --- | --- |
| `li:first-child a` | 0.1 ms，結果是錯的 | 0.1 ms | 0 ms |
| `li:nth-child(odd) a` | 0.5 ms，結果是錯的 | 1.6 ms | 1.3 ms |
| `li:nth-child(odd) > *` | 0.5 ms，結果是錯的 | 2.7 ms | 4.6 ms |
| `li:nth-child(odd)`，加上別處有一條用不到的 `.a + .b .c` | 2.4 ms | 0.5 ms | 0.9 ms |
| `li ~ li a` | 2.4 ms | 1.7 ms | 0.6 ms |
| `li + li a` | 0.1 ms | 0.1 ms | 0.6 ms |

- 在最後面插入時，每一種都是 0.1 ms 以下。
- 第 2 段快的那幾格，是因為底下的沒有重算。第四列是以前的粗略規則：樣式表裡有一條 `.a + .b .c`，所有換了位置的元素就整棵重算。
- `li ~ li a` 還比 Chrome 慢：我們把後面的每一個都重新算過，沒有查 Chrome 怎麼省的。

YouTube 的影片頁載入的前 5 秒，各量兩次，沒有退步：main thread 忙 1,599、1,574 ms → 1,644、1,500 ms，其中 `Document::UpdateStyle` 124、124 ms → 113、94 ms。上面的小頁面也和第 2 段一樣。

### 測試

第 3 段（第 1、2 段的程式也在裡面）：

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test -p style` | 單元 19 個、整合 730 個都過 |
| `cargo test --workspace` | 10,540 個通過、0 個失敗、11 個照設計跳過 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項 | 都過 |
| 隨機測試另外換 seed 跑，修完之後 112 萬組（位置和 `:has()` 的規則各半） | 都過（中間找到的在「找到的問題」） |
| `test.py wpt --all`，`css/selectors/` 底下檔名有 `has` 的 101 份 | 和第 2 段一樣：85 份全過，同樣的 16 份沒過 |
| `test.py wpt css/selectors html/semantics/selectors css/css-shadow css/css-cascade` | 沒有非預期的失敗，非預期的通過還是第 2 段那 7 項 |
| `test.py reftest tests/reftests/invalidation` | 都過 |

第 2 段：

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 10,524 個通過、0 個失敗、11 個照設計跳過 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項 | 都過 |
| 隨機測試另外換 seed 跑兩次，各 22.4 萬組（第二次是最後的程式） | 都過（中間找到的在「找到的問題」） |
| `test.py wpt --all`，`css/selectors/` 底下檔名有 `has` 的 101 份 | 和第 1 段一樣：85 份全過，同樣的 16 份沒過 |
| `test.py wpt css/selectors html/semantics/selectors` | 沒有非預期的失敗，非預期的通過還是第 1 段那 3 項 |
| `test.py wpt css/css-shadow css/css-cascade` | 沒有非預期的失敗。4 份非預期的通過：`host-is-002`、`host-is-005`、`host-is-006`、`host-multiple-003.html`，頁面沒有 `:has()`，預期檔是 2026-11-09 寫的，沒有動 |
| `test.py reftest tests/reftests/invalidation` | 都過 |

第 1 段：

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 10,516 個通過、0 個失敗、11 個照設計跳過 |
| 之後只改了註解和一個測試的寫法，再跑 `cargo test -p style -p dom --test it` | 707 個和 523 個都過 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項 | 都過 |
| `test.py wpt --all`，`css/selectors/` 底下檔名有 `has` 的 101 份 | 85 份全過；沒過的 16 份和改之前一樣（`details.md` 的「WPT」），`has-complexity.html` 還是逾時 |
| `test.py wpt css/selectors`（清單裡的，多收了 76 份 `:has()` 的） | 沒有非預期的失敗。3 項非預期的通過：`user-valid.html`、`user-invalid.html`、`valid-invalid-form-fieldset.html` 各一項，改之前的 build 也通過，和這份無關，預期檔沒有動 |
| `test.py wpt html/semantics/selectors` | 都照預期 |
| `test.py reftest tests/reftests/invalidation` | 8 個都過 |

### mutation test

第 3 段 66 條，在 repo 的副本裡跑：63 條抓到，另外 3 條指出多餘的程式，拿掉了。對照表收什麼、不收什麼（每一種位置、巢狀的 list、`@scope`、`:host()`），怎麼查（id、class、屬性、標籤名稱、都沒有的），哪些元素算換了位置，拿掉的規則，和後來找到的三個問題。

第一次漏了 12 條：

- 補了測試的 9 條：祖先寫了兩層以上時多重算、`:nth-child(1 of …)` 的清單裡問到位置、`@scope (:host(…) p)`、空的 slot、id 的大小寫。
- 證明多餘、拿掉的 3 條：文件的根元素不用另外看（它永遠是第一個也是最後一個）、host 不用查自己的 shadow tree 拿掉的規則（`:host` 的規則拿掉時本來就找得到，或整棵重算）、`:has()` 裡祖先的 `lang` 不用另外算在旁邊。

第 2 段 132 條，在 repo 的副本裡跑：130 條抓到，2 條等價（shadow tree 裡看 host 還是看文件的根是不是已經要整棵重算，`docs/test-gaps.md`；`:has()` 裡起點的旁邊一定是 combinator，看不看都一樣）。包括第 1 段還套得上的，加上：往前、往上走的每一個停止條件，抄旗標的每一步，括號裡的東西不留在被看過的元素上的每一處，`HasAround` 的每一種，和 `HAS` 當成狀態的每一處。

第一次漏了 28 條：

- 補了測試的：改到的元素本身沒有被看過、但是旁邊或上面的有；新加進來的在旁邊、只有標籤名稱；host 的狀態和 id；剛加進來就 `:checked` 的；被問到的元素自己多重算（`:hover`、`:empty`、`:last-child`、`~`）。
- 證明多餘、拿掉的程式：位置變了之後再往上找一次、沒有被看過時先過濾一次、`:host:has(…)` 另外收一份、祖先的 `lang` 多標一次（那棵本來就會重算）、狀態不必記「可能在外面」。
- 換成整套 `style` 的測試就抓到的：shadow tree 的樣式表進出。

第 1 段 80 條，全部抓到。`dom` 的 `has_arguments.rs`、`style.rs`、`directionality.rs`，和 `style` 的 `has_arguments.rs`、`lib.rs`、`rule_index.rs`、`shadow_sheets.rs`：拿掉每一種過濾、每一種位置、每一個通知的地方，和屬性的值怎麼比。

第一次漏了 12 條，補了測試之後都抓到：`:not()` 裡的當成會進出、`:not()` 裡左邊的 compound 不算進出、每個 `:is()` 清單都算、`:first-child` 和 `:last-child` 看太遠、`:nth-child(… of …)` 的兄弟、剛拿掉的屬性、離開的元素的狀態、文字節點的位置、旁邊的文字、只有問到才算的狀態（radio 的 `:indeterminate`、fieldset 的 `:invalid`），和用 `el.style` 改的 `style` 也去比值。

### 找到的問題

第 3 段，都是本來就有的，隨機測試抓到的，都修好了：

- `:host(:empty) b`：host 裡放進文字、或清空之後，shadow tree 裡的 `b` 沒有重算。`slot:empty::slotted(b)` 也是。
- 樣式表的規則和它配到的元素在同一次更新裡一起改（拿掉 `.y *` 這條規則，同時拿掉 class `y`），底下留著舊的樣子（README 的「五」）。修之前跑約 14 萬組，它和上一個一共出現四次。
- `p:nth-last-child(1 of :empty)`：從後面數「空的」時，後面的元素放進文字或清空，前面的兄弟沒有重算。前兩個修好、又跑了約 28 萬組之後才出現。
- `div:read-write + p`：在 `div` 上開關 `contenteditable`，後面的 `p` 沒有重算（它底下的本來就對）。再跑約 60 萬組才出現。和位置無關，也一起修了。Chrome 152 也不會更新，其他幾個它都是對的。
- `:first-child`、`:last-child` 的清單，改在中間時也多重算第一個和最後一個：不會錯，只是多做。
- debug build 的檢查有一種誤報：shadow tree 的樣式表和它外面的元素一起改的時候，把該重算的當成漏掉的。

第 2 段，除了量速度時看到的那個，都是隨機測試抓到的：

- `fieldset:has(:lang(fr)) + p`：`lang` 或 `contenteditable` 就設在有 `:has()` 的那個元素上時，它和底下的重算了，後面的 `p` 沒有。做第 3 段時多跑的隨機測試才抓到，修在第 3 段的程式裡。
- `E:has(+ .a)` 後面緊接著的元素拿掉之後，新的下一個沒有旗標，它之後變成 `.a` 時找不到 `E`。拿掉時把旗標交給後面那個（README 的「容易漏的地方」）。跑了約 16 萬組才出現一次，另外寫了一個固定的測試。
- 括號裡的 `+`、`:hover`、位置在被看過的元素上留了旗標，讓那些元素自己多重算：不會錯，只是慢。改成括號裡的都不留。
- `:has(~ .a)` 找到之後又走回起點（量速度時看到，見「速度」的長清單）。
- 和 `:has()` 無關、本來就有的：`li:first-child a` 這種位置不在最後的規則，兄弟進出後 `li` 底下的沒有重算，畫面留著舊的（Chrome 是對的）。第 2 段的隨機測試避開它，第 3 段修好之後加了回去。

第 1 段，都是新的檢查抓到的，都修好了：

- 祖先的 `dir` 改了，方向跟著變的元素沒有通知 `:has(:dir(…))`（隨機測試）。
- `:has()` 的括號裡有 `:host(.a)` 時，host 的 class 改了沒有算有關（WPT 的 `host-pseudo-class-in-has.html` 踩到 debug build 的檢查）。
- 只比屬性的名稱時，MDN 還是每次整份重算、YouTube 換畫質還要 132 ms（重量速度時看到）。改成連值一起比（README 的第 2 條）。

# RFC 0286 的進度：介面的翻譯，和告訴網頁的語言

<!-- 設計理由寫在 README.md，查證和量到的數字寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-30
完成日期：2026-12-31（Windows 11；macOS 沒有跑過，Linux 只有 CI，見「沒有驗證的」）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a ICU4X 整組從 2.3 升到 2.4 | ✅ | 2026-12-30 |
| 1b `l10n`：build script、檢查、有型別的函式、`en-XA` | ✅ | 2026-12-30 |
| 1c 語言從哪裡來：`--lang`、系統的清單 | ✅ | 2026-12-30 |
| 1d 介面的字換成 `l10n` 的，四種翻譯，寬度、字型、全螢幕的提示 | ✅ | 2026-12-30 |
| 2a 網頁看到的：四個地方的語言，表單的提示、按鈕、影音控制列 | ✅ | 2026-12-30 |
| 2b 網頁的漢字照語言選字型 | ✅ | 2026-12-31 |
| 3 錯誤頁 | ✅ | 2026-12-31 |
| 4a machopo.org：讀翻譯、檢查、過期，選語言的按鈕，下載頁 | ✅ | 2026-12-31 |
| 4b machopo.org：首頁 | ✅ | 2026-12-31 |
| 4c machopo.org：消息，WPT 和 Benchmarks 的外框 | ✅ | 2026-12-31 |

前三段先進了 `main`；第 4 段在網站的 repo，2026-12-31 上線。

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 翻譯檔 | 每種語言的每一句都排得出來；香港、澳門看到繁體，不認得的語言看到英文；數字、單複數、按鍵分段 | `cargo test -p l10n --lib` |
| | 寫錯的擋下建置，說出是哪一句；沒翻的是警告，顯示英文 | `cargo test -p l10n --test it` |
| | 其他 crate 不直接用 `message-format`；`l10n` 不依賴 Browser 或 renderer 的 crate | `python3 scripts/sanity.py deps` |
| 選語言 | 介面用清單裡第一個有翻譯的語言：讀英式英文的人看到英文，不跳到下一個；都沒有時是英文 | `cargo test -p l10n --lib the_ui_is_in_the_first_language` |
| | `--lang`、系統的清單、自動化的 pipe 不問系統；Linux 的 `C`；不是語言標籤的說錯在哪裡 | `cargo test -p shell --bin machopo -- language` |
| 介面 | 沒有寫死的英文；每種語言的每一種氣泡、對話框、選單和當掉的分頁都放得下，網站的名稱很長時也是；按下去做的事和寫的一樣 | `cargo test -p shell --lib language_tests` |
| | 換了語言，側邊欄、開著的對話框和當掉的分頁跟著換，換回來和原本一樣 | `cargo test -p shell --lib another_language_is_said_at_once`、`cargo test -p shell --test it -- browser_view::the_ui_changes_its_language_and_back browser_view::what_is_shown_is_said_again_in_another_language` |
| | 全螢幕的提示，按鍵在那種語言的句子放它的地方 | `cargo test -p shell --lib fullscreen_bubble` |
| | 漢字用那種語言的字型；名稱前後看不見的字元不佔位置、不畫東西 | `cargo test -p ui --lib text::` |
| | 四種語言各開一次每一種氣泡、對話框、選單和當掉的分頁，留下截圖 | `python3 scripts/test.py scenarios ui-language` |
| 告訴網頁的語言 | 和 Chrome 的 `--lang` 量到的一樣，接近的語言用同一列 | `cargo test -p l10n --lib accept_languages` |
| | `navigator`、`Accept-Language`、`Intl`、`systemLanguage` 和表單的提示說同一種語言：頁面、兩種 worker、跨網站的 iframe；`zh-TW`、`ja`、`de`，沒有 `--lang` 時是英文 | `cargo test -p shell --test it languages::` |
| | 瀏覽器放進網頁的字沒有寫死的英文：每種控制項、影音控制列的選單、每一種表單的提示 | `cargo test -p dom --test it -- users_language no_english_of_its_own` |
| | 英文的提示和 Chrome 的一字不差，網頁讀不到看不見的字元 | `cargo test -p dom --test it every_message_in_english` |
| 網頁的漢字 | 語言標籤說的是哪一種漢字，和 Chrome 量到的一樣 | `cargo test -p gfx a_language_tag` |
| | 漢字、假名、注音、標點各用哪種語言的字型，日文和韓文的字型沒有的字接著用中文的；同一個字兩種語言不會混用快取 | `cargo test -p text -- han` |
| | `lang` 會繼承、`lang=""`、改了和拿掉、文件的 content language、SVG；一條 thread 和四條算出來的一樣 | `cargo test -p style --test it -- lang locale` |
| | 排版、SVG 和 canvas 的文字照元素的語言，每種語言只問 Browser 一次；renderer 只能替漢字帶語言 | `cargo test -p layout --test it font_service::`、`cargo test -p dom_js --test it canvas_text_is_in`、`cargo test -p browser --lib font` |
| 錯誤頁 | 每一種載入的錯誤：標題、原因、有沒有按鈕，內嵌的框架只有原因；五種語言都沒有寫死的英文；沒有網站的網址不說網站的事；放進去的字不會變成標籤 | `cargo test -p browser --lib error_page::` |
| | 按鈕重新載入、不多一筆歷史記錄；不准跑 script 的沙箱裡沒有按鈕；框架的原因只在滑鼠在上面、放得下時出現；用介面的語言 | `cargo test -p shell --test it error_pages::` |
| | 樣子，留下截圖 | `python3 scripts/test.py scenarios error-pages` |
| 斷行 | 快速表和 ICU4X 的斷行程式一樣，不是照字的屬性 | `cargo test -p text --lib line_table::` |
| 網站 | 寫錯的翻譯擋下建置，過期和沒翻的顯示英文、列出來 | machopo.org 的 `npm run build`、`npm test` |
| | 每一頁的連結連得到、語言互相指得到，沒有漏翻的英文；首頁和消息列表的每一句都在它那種語言的頁面上；script 填進去的數字和讀資料的網址，每一種語言都對 | 同上 |
| | 沒翻的消息列英文的、連到英文的頁面；過期的說一聲；翻譯的文章和英文的一樣，除了字 | 同上 |

## 做過的檢查

### 測試

收尾時在 `main` 的 `672e33dfe` 上（2026-12-31，Windows 11）：`cargo test --workspace` 12,445 個通過、12 個略過、沒有失敗；`cargo fmt --check`、clippy、`sanity.py` 的八項、`protocol_overview.py --check` 都過。

每一段做完時也各跑過一次；第 3 段做完、接上 [RFC 0287](../0287-ui-animation/README.md) 之後（`54dd5d029`）跑得最全：

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 12,254 項，一項沒過（「不穩定的測試」的第一個），單獨跑三次都過 |
| `cargo fmt --check`、clippy、`sanity.py` 的八項、`protocol_overview.py --check` | 都過 |
| 全部的情境，沒有視窗的 | 197 次，只有 `ui-animations-tabs` 的兩次沒過，`main` 也一樣（「看到但和這份無關、沒有修的」） |
| 情境 `ui-language`、`error-pages`、`popup-blocker`、`ui-animations`，真的視窗的 | 10 次，都過 |
| `test.py boundary` 和 `--explore 20` | 84 個情境都照預期，20 個新的種子都過 |
| `test.py browser fuzz`，五個各 5 分鐘（第 2b、3 段各一次） | 沒有找到問題 |
| 量測工具的五組測試（第 2 段：renderer 啟動時多做一件事） | 都過 |
| 相關的 WPT，21 個目錄：文字和字型、selector、表單、SVG 的文字、canvas 的文字，和載入失敗有關的 | 3,557 個測試，11 個和清單寫的不同，`main` 也一樣（「看到但和這份無關、沒有修的」） |

清單多收了 `svg/struct/systemLanguage-matching.html`，14 項全過。

**網站**：43 項，在 Windows 上和部署時的 Linux 上都全過。上線後的 30 頁都打得開，內容和本機建置的一樣，站內的連結和檔案都在。

### 和 Chrome 比

Chrome 159，Windows 11。

- **告訴網頁的語言**：55 列照安裝檔裡的抄，`--lang` 是接近的語言時用哪一列也量過（`details.md` 的「三家告訴網頁的語言」）。
- **網頁的漢字**：瀏覽器的語言是 `en-US`、`zh-TW`、`ja` 各一次，沒有 `lang`、`ja`、`ko`、`zh-CN`、`zh-TW` 的漢字、假名、注音、韓文字母、「a。」和全形的 A，一行混四種語言，`<input>`、SVG 和 canvas 的文字：每一處的寫法都一樣。字型不一定是同一個：machopo 問系統，得到的是介面用的（Yu Gothic UI、微軟正黑體 UI）；Chrome 有自己的一張表（這台上是 Noto Sans JP、Noto Sans TC）。
- **刻意不同的**：
  - `en-TW` 這種不是中日韓的語言加地區的，Chrome 先看使用者讀的語言，這裡地區直接算數（`en-CN` 也算）。差別只有讀日文的人看 `lang="en-TW"` 的漢字這類情形。
  - 內嵌的框架，滑鼠移開之後原因會收起來，Chrome 的留著。

### ICU4X 2.3 和 2.4

動到 18 個套件。執行檔（`ci` profile）從 191.6 MB 變成 190.8 MB。新舊兩版直接比：

| 比什麼 | 結果 |
| --- | --- |
| 每個字的屬性、正規化 | 資料換到 Unicode 18：多 13,007 個字；原有的字只有 12 個變了（9 個換了斷行或雙向文字的類別，3 個換了 script 的清單），正規化都沒變 |
| 每個已有的字放在 16 種前後文裡斷行，4 種另外找字、句子、grapheme 的邊界 | 斷行一樣；只有 U+16FF0、U+16FF1 連著兩個時的邊界變了 |
| WPT 和 `tests/` 裡 6,911 個檔案的 10,723 行非 ASCII 原文 | 131 行不同，都有泰文、寮文、高棉文或緬甸文：緊接著標點、英文或數字時，照 UAX #14 斷，不再一律可以斷 |
| 文字的 WPT，2,637 個測試、4,899 個子測試 | 結果一樣，沒過的 reftest 的 1,029 張畫面也一樣 |
| `Temporal`：16 種曆法，1600 到 2200 年每 5 天一天，每 7 個加減一次 | 701,282 個都一樣 |
| 速度 | 英文、中日韓文、阿拉伯文、泰文斷行都沒有變慢；中文和日文找字的邊界快約三成 |

### 用手看

- **介面**（系統是 `zh-TW`，全新的 profile）：沒有選項時是繁體中文；`--lang=en-US` 是英文；`--lang=zh_TW` 說錯在哪裡，不啟動。四種語言的氣泡、對話框、選單、當掉的分頁和全螢幕的提示，真的視窗的截圖：各是自己的字型，日文的漢字和假名是同一種，沒有字被切掉。
- **網頁**：四種語言的按鈕、提示和 `systemLanguage` 選到的顏色都對，按鈕照字的寬度。
- **錯誤頁**：五種語言的「無法連上這個網站」，英文和繁體中文的重新導向太多次、找不到檔案，三種大小的框架，滑鼠在上面和不在上面。
- **網站**，Chrome 和 machopo 都看，五種語言：下載頁 25 種寬度、首頁 16 種、消息和 WPT、Benchmarks 11 種（320 到 1600px），沒有放不下的字，架構圖和文章的圖上的字都在自己的框裡。選語言的按鈕，有 script 和沒有 script 都能開關、連到另一種語言。首頁捲到九個部分的每一個，圖下的說明都換對。英文的頁面和翻譯之前比，文字只差一個改掉的錯字（「a incremental」），多的是語言的連結。

### mutation test

**machopo**：146 條，第一輪抓到 132 條。沒抓到的 14 條，8 條補了測試，6 條弄壞的是多餘或想錯的程式，拿掉或重寫了；補完再跑都抓到。值得記的：

- **補了測試**：`en-XA` 有單複數的句子，後面幾種寫法加長的長度連前面的也算；不寫漢字的語言不該有漢字的字型；介面自己的字型要在最前面；一行有兩種語言時只問了第一種的字型；Browser 收下其他 script 帶的語言。
- **拿掉的程式**：換語言時另外再更新一次對話框和當掉的分頁，後面的 `update` 本來就會；字的快取裡多記的語言。
- **想錯的**：標籤裡私人用的部分（`en-x-jp`）以為不算，量了 Chrome 是算的，照它重寫。

**網站**：172 條，最後沒抓到的 3 條：兩條是等價的（連到自己這一頁的 `""` 和 `"./"`，寫死的 `./news/` 和算出來的），一條是首頁捲動時換說明的那一行，要真的瀏覽器才跑得到，上面用手看過。第一輪另外漏掉 23 條，補了測試。最多的一次是首頁漏了 13 條：測試只查「沒有留下英文」，沒有查「每一句都在」。

### 過程中找到的問題

- **斷行的快速表照原本的做法重產會錯**：表照 `icu_properties` 的斷行類別分組，每類只試一個字，而 ICU4X 2.4 的斷行程式用的還是 Unicode 15.1 的資料，兩邊對「·」（U+00B7）的類別說法不同，新表會說「a · b」的「·」前面不能斷。改成同一類裡斷法不同的字自己一類。
- **`message-format` 不管 `{#key}` 有沒有關**：沒有關，或先關再開，它都照樣編，整句後半會被畫成按鍵。build script 自己檢查。
- **`Intl` 的語言設得太晚**：和 `navigator.languages` 一起、引擎建好之後才設時，頁面和 shared worker 的 `Intl` 還是英文，因為 V8 的 isolate 建好時就記住了預設的語言。改在 renderer 一開始、建任何引擎之前設。
- **簡體中文的介面拿到正黑體**：字型集合把「沒說語言」和 `zh-CN` 當成同一格，排任何一段字都會先替漢字問一次「沒說語言」。改用 `zh-SG` 問，自己一格。
- **SVG 的 `lang` 沒有作用**：查表時被當成一般的屬性。
- **網站的中文標題斷在「的」前面**：`text-wrap: balance` 只看長度，中文每個字都能斷，變成「來自未來／的 WebAssembly 瀏覽器」。中文的文章標題不平均分行。
- **網站的日文放不下**：360px 的手機上五個連結排不成一排，「效能測試」多了短的名稱；架構圖的選單裡「IPC とサンドボックス」變成粗體時超出去，日文的選單寬一點。
- **CI 找不到 V8 的程式庫**：升了 ICU4X 之後，Rust 的快取留著 v8 建過的記錄，卻沒有它下載的檔案。快取不是同一份 `Cargo.lock` 的時，讓 v8 的 build script 重跑。

**不穩定的測試**：

- `browser` 的 `gpu_process::viz_in_a_gpu_process_draws_a_clients_frames`：要 GPU process 在 2 秒內結束，執行檔剛編好、旁邊同時跑著幾組測試時偶爾超過。`main` 在同樣的條件下約 10 輪裡 4 輪，單獨跑都過。沒有改。
- `browser` 的 `external_protocols::a_site_that_always_may_isnt_asked_about`（[RFC 0276](../0276-js-dialogs-and-external-protocols/README.md) 留下的），十次失敗一次：測試沒等第一個程式開完就開第二個，誰先記下來不一定。改成等第一個。
- `viz` 的 `a_videos_picture_is_drawn_with_the_frame_its_page_makes_for_the_tick`，CI 上失敗一次：「有新畫面」和「螢幕更新」走兩條 channel，更新先到時測試一直等。把兩者之間的空檔撐大到 20 ms 就每次重現。改成先等 Viz 收下前面的訊息再送更新，重複 1,089 次都過，弄壞 Viz 的四處判斷也都抓得到。

### 看到但和這份無關、沒有修的

`main` 跑出來都一樣，清單和情境沒有改。

- WPT 的清單說過不了，現在會過的 8 個：`text-transform-capitalize-036`、`text-transform-upperlower-107`、`valid-invalid-form-fieldset`、`user-valid`、`user-invalid`、`dir_auto-pre-N-between-Rs`、`dir_auto-pre-mixed`、`script-src/nonce-enforce-blocked`（清單說會逾時）。
- WPT 的清單說會過，現在過不了的 3 個：`text-indent-min-max-content-001`（參考頁的第一行高了 4 px）、`selection-background-painting-order`（選取範圍的邊緣少畫了字的一小塊）、`cross-document-traversal-cross-document-nav`（看哪一個先到，8 次失敗 5 次，`main` 8 次失敗 6 次）。
- 情境 `ui-animations-tabs` 在這台 Windows 上，沒有視窗時每次都停在第 20 行：前面的分頁還沒有滑到定位就按下去了。真的視窗裡會過。

### 沒有驗證的

- **簡體中文、日文和韓文沒有讀那種語言的人看過**，瀏覽器和網站都是（`docs/limitations.md`）。
- **macOS 沒有跑過**：系統的語言清單讀到什麼、系統給哪種漢字的字型，要用手看。Linux 只有 CI 的測試，也沒有用手看過。要看的在 `docs/test-gaps.md`。
- 網站沒有用 Firefox 和 Safari 開過。
- 下載頁的測試只查沒有漏翻的英文，沒有查每一句都在：從頁面上整句拿掉、五種語言都少了時不會失敗。

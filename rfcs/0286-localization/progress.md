# RFC 0286 的進度：介面的翻譯，和告訴網頁的語言

開始日期：2026-12-30

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a. ICU4X 整組從 2.3 升到 2.4 | ✅ | 2026-12-30 |
| 1b. `l10n`：build script、檢查、有型別的函式、`en-XA` | ✅ | 2026-12-30 |
| 1c. 語言從哪裡來：`--lang`、系統的清單 | ✅ | 2026-12-30 |
| 1d. 介面的字換成 `l10n` 的，四種翻譯，寬度、字型、全螢幕的提示 | ✅ | 2026-12-30 |
| 2. 網頁看到的：四個地方的語言，表單的提示、按鈕、影音控制列 | ✅ | 2026-12-30 |
| 2b. 網頁的漢字照語言選字型 | ✅ | 2026-12-31 |
| 3. 錯誤頁 | ✅ | 2026-12-31 |
| 4a. machopo.org：讀翻譯、檢查、過期，選語言的按鈕，下載頁 | ✅ | 2026-12-31 |
| 4b. machopo.org：首頁 | ✅ | 2026-12-31 |
| 4c. machopo.org：消息，WPT 和 Benchmarks 的外框 | ✅ | 2026-12-31 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 斷行的快速表和 ICU4X 的斷行程式一樣，不是照字的屬性 | `cargo test -p text --lib line_table::` |
| 每種語言的每一句都排得出來；香港、澳門看到繁體，不認得的語言看到英文；數字、單複數、按鍵分段 | `cargo test -p l10n --lib` |
| 寫錯的翻譯檔擋下建置，說出是哪一句；沒翻的是警告，顯示英文 | `cargo test -p l10n --test it` |
| 介面用清單裡第一個有翻譯的語言：讀英式英文的人看到英文，不跳到下一個；都沒有時是英文 | `cargo test -p l10n --lib the_ui_is_in_the_first_language` |
| `--lang`、系統的清單、自動化的 pipe 不問系統；Linux 的 `C`；不是語言標籤的說錯在哪裡 | `cargo test -p shell --bin machopo -- language` |
| 換了語言，側邊欄的字跟著換、畫面更新，換回來和原本一樣 | `cargo test -p shell --lib another_language_is_said_at_once`、`cargo test -p shell --test it browser_view::the_ui_changes_its_language_and_back` |
| 介面沒有寫死的英文；每種語言的每一種氣泡、對話框、選單和當掉的分頁都放得下，網站的名稱很長時也是；按下去做的事和寫的一樣 | `cargo test -p shell --lib language_tests` |
| 全螢幕的提示，按鍵在那種語言的句子放它的地方 | `cargo test -p shell --lib fullscreen_bubble` |
| 介面的漢字用那種語言的字型；名稱前後看不見的字元不佔位置、不畫東西 | `cargo test -p ui --lib text::` |
| 開著的對話框和當掉的分頁也跟著換語言 | `cargo test -p shell --test it browser_view::what_is_shown_is_said_again_in_another_language` |
| 四種語言各開一次每一種氣泡、對話框、選單和當掉的分頁，留下截圖 | `python3 scripts/test.py scenarios ui-language` |
| 告訴網頁的語言和 Chrome 的 `--lang` 量到的一樣，接近的語言用同一列 | `cargo test -p l10n --lib accept_languages` |
| `navigator`、`Accept-Language`、`Intl`、`systemLanguage` 和表單的提示說同一種語言：頁面、兩種 worker、跨網站的 iframe；`zh-TW`、`ja`、`de`，沒有 `--lang` 時是英文 | `cargo test -p shell --test it languages::` |
| 瀏覽器放進網頁的字沒有寫死的英文：每種控制項、影音控制列的選單、每一種表單的提示 | `cargo test -p dom --test it -- users_language no_english_of_its_own` |
| 英文的提示和 Chrome 的一字不差，網頁讀不到看不見的字元 | `cargo test -p dom --test it every_message_in_english` |
| 語言標籤說的是哪一種漢字，和 Chrome 量到的一樣 | `cargo test -p gfx a_language_tag` |
| 漢字、假名、注音、標點各用哪種語言的字型，日文和韓文的字型沒有的字接著用中文的；同一個字兩種語言不會混用快取 | `cargo test -p text -- han` |
| `lang` 會繼承、`lang=""`、改了和拿掉、文件的 content language、SVG；一條 thread 和四條算出來的一樣 | `cargo test -p style --test it -- lang locale` |
| 排版、SVG 和 canvas 的文字照元素的語言，每種語言只問 Browser 一次 | `cargo test -p layout --test it font_service::`、`cargo test -p dom_js --test it canvas_text_is_in` |
| renderer 只能替漢字帶語言 | `cargo test -p browser --lib font` |
| 每一種載入的錯誤：標題、原因、有沒有按鈕，內嵌的框架只有原因；五種語言都沒有寫死的英文；沒有網站的網址不說網站的事；放進去的字不會變成標籤 | `cargo test -p browser --lib error_page::` |
| 錯誤頁的按鈕重新載入、不多一筆歷史記錄；不准跑 script 的沙箱裡沒有按鈕；框架的原因只在滑鼠在上面、放得下時出現；用介面的語言 | `cargo test -p shell --test it error_pages::` |
| 錯誤頁和內嵌的框架的樣子，留下截圖 | `python3 scripts/test.py scenarios error-pages` |
| 網站：寫錯的翻譯擋下建置，過期和沒翻的顯示英文、列出來；建置出來的每一頁連結連得到、語言互相指得到、沒有漏翻的英文 | machopo.org 的 `npm run build`、`npm test` |
| 其他 crate 不直接用 `message-format`；`l10n` 不依賴 Browser 或 renderer 的 crate | `python3 scripts/sanity.py deps` |

## 做過的檢查

### 1a. ICU4X 2.4（2026-12-30，Windows 11）

動到 18 個套件：ICU4X 的 13 個，和它們用的 `tinystr`、`yoke`、`yoke-derive`、`zerovec`、`zerovec-derive`。執行檔（`ci` profile）從 191.6 MB 變成 190.8 MB。

**新舊兩版直接比**（repo 外的小程式和舊的執行檔）：

| 比什麼 | 結果 |
| --- | --- |
| 每個字的屬性、正規化 | 資料換到 Unicode 18：多 13,007 個字；原有的字只有 12 個變了（9 個換了斷行或雙向文字的類別，3 個換了 script 的清單），正規化都沒變 |
| 每個已有的字放在 16 種前後文裡斷行（12 種帶空格和標點的只試預設的規則，其他 4 種試全部 13 種），4 種另外找字、句子、grapheme 的邊界 | 斷行一樣；只有 U+16FF0、U+16FF1 連著兩個時的邊界變了 |
| WPT 和 `tests/` 裡 6,911 個檔案的 10,723 行非 ASCII 原文 | 131 行不同，都有泰文、寮文、高棉文或緬甸文：緊接著標點、英文或數字時，照 UAX #14 斷，不再一律可以斷 |
| 文字的 WPT（`css/css-text`、`css/CSS2/text`、`css/CSS2/bidi-text`、`html/dom/elements/global-attributes`，`--all`） | 2,637 個測試、4,899 個子測試的結果一樣，沒過的 reftest 的 1,029 張畫面也一樣 |
| `Temporal`：16 種曆法，1600 到 2200 年每 5 天一天，每 7 個加減一次 | 701,282 個都一樣 |
| 速度 | 英文、中日韓文、阿拉伯文、泰文斷行都沒有變慢；中文和日文找字的邊界快約三成 |

**斷行的快速表要重新產生**：`tables_are_up_to_date` 失敗。照原本的做法重產會錯：表照 `icu_properties` 的斷行類別分組，每類只試一個字，而 ICU4X 的斷行程式用的還是 Unicode 15.1 的資料，兩邊對「·」（U+00B7）的類別說法不同，新表會說「a · b」的「·」前面不能斷。`long_texts_break_as_icu4x_breaks_them` 抓到了。改成同一類裡斷法不同的字自己一類，多一類（24）。產生表的程式搬進 `text` 時少了把表印出來的那一段，補上了。斷行的結果和升級前一樣。

**Mutation test**：產生表時只照類別分組；表裡把「·」當成逗號。兩條都抓到。

**測試**：workspace 的測試都過（不畫圖的 7,819 項，畫圖的 4,117 項）；`cargo fmt --check`、clippy、`sanity.py` 的 8 項、`protocol_overview.py --check` 都過。沒有在 macOS 和 Linux 上跑。

**不穩定的測試**：`browser` 的 `external_protocols::a_site_that_always_may_isnt_asked_about` 十次會失敗一次，和升級無關（[RFC 0276](../0276-js-dialogs-and-external-protocols/README.md) 留下的）。開外部程式各在自己的執行緒上，測試沒等第一個開完就開第二個，誰先記下來不一定。改成等第一個。

### 1b. `l10n`（2026-12-30，Windows 11）

有 `en-US`（介面現在的 40 句，三個檔案）、`zh-TW`（都翻了）和 `en-XA`。`zh-CN`、`ja`、`ko` 和把介面換成用它，是 1d。

**和設計不同的**：`en-XA` 只在帶 debug assertion 的建置裡（`dev`、`ci` 兩個 profile），不是只在 `cfg(test)`：用它看介面的是 `shell` 的測試，那時 `l10n` 是一般的依賴，沒有 `cfg(test)`。

**`message-format` 不管的**：`{#key}` 沒有關，或先關再開，它都照樣編，留給畫的程式決定。這樣整句後半會被畫成按鍵，所以 build script 自己檢查。

**手動確認**：弄壞 `zh-TW/browser.toml` 再 `cargo build -p l10n`。少一個 `}` 和打錯的變數都建置失敗，訊息有檔案和句子（語法錯的還有第幾行第幾個字）；刪掉一句是警告 `locales/zh-TW/browser.toml: not translated: paste`，照樣建置。

**Mutation test**：26 條，23 條抓到（`NUMBERS` 少一個，連測試都編不過，算抓到）。沒抓到的 3 條：`en-XA` 有單複數的句子，後面那幾種加長的長度連前面的也算，補了測試；按鍵在最前面時多一段空的，補了測試；把 `en-US` 登記成 `en` 的那一行拿掉也沒差（找不到就是英文），拿掉了。

**依賴**：多 9 個套件（`message-format`、它的 TOML 讀取、`fixed_decimal`，和 ICU4X 的 `icu_decimal`、`icu_locale`、`icu_plurals` 連同資料）；`hashbrown` 從 0.17.1 到 0.17.2（`message-format` 要的）。

**檢查**：`cargo test -p l10n`（25 項）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的 8 項都過。整個 workspace 的測試等第 1 段做完再跑：還沒有 crate 用它。

### 1c. 語言從哪裡來（2026-12-30，Windows 11）

`l10n::application_locale` 從使用者讀的語言裡選第一個有翻譯的，`machopo` 給它的清單是 `--lang`、再來是系統的（`sys-locale`）。選好的語言交給 `Chrome`，它擁有那種語言的 `UiStrings`，排 UI 時借出去。為了有東西可以看，側邊欄的「New Tab」先換成用它，其他的字是 1d。

**做的時候才定的**：

- 從系統的清單選語言時，`en-GB` 往上找是 `en-001`、`en`，找不到 `en-US`，會跳過英文選到清單的下一個語言。所以把 `en-US` 登記成 `en`。
- `--lang` 指定的語言沒有翻譯時接著看系統的清單，和 Chrome 一樣，不是錯誤：同一個捷徑之後換了版本可能就有。不是語言標籤的（`zh_TW`、空的）才是錯誤。
- Linux 的 `C` 和 `POSIX` 不是語言標籤，會被跳過；當成英文，`LC_ALL=C machopo` 才是英文。

**手動確認**（這台的系統是 `zh-TW`，全新的 profile，側邊欄）：沒有選項時是「新分頁」；`--lang=en-US` 是「New Tab」；`--lang=ja` 還沒有翻譯，照系統的「新分頁」；`--lang=zh_TW` 說錯在哪裡，不啟動。

**Mutation test**：13 條，12 條抓到。沒抓到的一條是「New Tab」那一列就算字一樣也重畫：`ui` 的樹只在內容不相等時才告訴那一列，它自己再比一次是多餘的，拿掉了。

**測試守不住的**：視窗真的讀了系統的清單、選好的語言真的交給了視窗（`docs/test-gaps.md`）。

**依賴**：多一個套件（`sys-locale` 0.3.2）。

**檢查**：`cargo test -p shell -p l10n`（`shell` 的整合測試 1,294 項）、`python3 scripts/test.py scenarios sidebar`（6 次，真的視窗 3 次）、`cargo fmt --check`、clippy、`sanity.py` 的 8 項、`protocol_overview.py --check` 都過。整個 workspace 的測試等 1d。沒有在 macOS 和 Linux 上跑：系統的清單在那裡讀到什麼，1d 看字型時一起看。

### 1d. 介面的字（2026-12-30，Windows 11）

氣泡、對話框、「貼上」的選單、當掉的分頁和全螢幕的提示都從 `UiStrings` 拿字，`zh-CN`、`ja`、`ko` 各 40 句。用詞對照過 Chrome 自己的翻譯，由機器起草，還沒有讀那種語言的人看過；`zh-TW` 對話框的兩句「內嵌網頁」改得順了一點。

**做的時候才定的**：

- **放不下就換行，不再淡出**：日文和韓文的「允許」「封鎖」在網站名稱後面，原本切掉的正好是那幾個字。網站的名稱很長時，有它的那一段自己捲動，按鈕和清單留在原位。
- **那種語言的字型排在 `sans-serif` 前面**，不是最後：有的系統的 `sans-serif` 自己有漢字。
- **簡體中文的字型用 `zh-SG` 問**：設計說介面第一件事就問，實際上排任何一段字都會先替漢字問一次「沒說語言」，那一格和 `zh-CN` 共用，得到的是正黑體。`zh-SG` 自己一格，答案一樣是雅黑體。
- 情境多一個設定 `window lang=<語言>`。

**手動確認**（四種語言，沒有視窗的和真的視窗的截圖，加上全螢幕的提示）：四種語言各是自己的字型，日文的漢字和假名是同一種，沒有字被切掉。全螢幕的提示在自動化時不出現，所以不在情境裡。

**Mutation test**：25 條，19 條抓到。沒抓到的 6 條：4 條補了測試（不寫漢字的語言不該有漢字的字型、介面自己的字型要在最前面、「已允許」的按鈕照字的寬度、按鍵左右各是哪幾個字）；2 條是多餘的程式（換語言時另外再更新一次對話框和當掉的分頁，後面的 `update` 本來就會），拿掉了。補完再跑 6 條，都抓到。

**兩個舊的情境改了點的位置**：`popup-blocker` 和 `external-protocol-tabs` 的氣泡裡，字換行之後下面的列往下移。

**測試守不住的**：翻譯的意思，和 macOS、Linux 選到的字型（`docs/test-gaps.md`）。

**檢查**（第 1 段做完，全部跑一次）：`cargo test --workspace` 12,022 項過。第一次有 6 項失敗，都是 `shell` 的測試還寫著舊的字和位置（名稱前後現在有看不見的字元、`--help` 多列三種語言、氣泡裡的列往下移），改好後 `shell` 整套重跑過了。`cargo fmt --check`、clippy、`sanity.py` 的 8 項、`protocol_overview.py --check` 都過。情境：`ui-language` 四種語言、`popup-blocker`、`external-protocol*`、`storage-access`、`javascript-dialogs`、`sad-tab`、`fullscreen`、`clipboard`、`sidebar*`，沒有視窗的和真的視窗的都過。沒有在 macOS 和 Linux 上跑：系統的語言清單和字型要在那兩個平台上各看一次。

### 2. 網頁看到的（2026-12-30，Windows 11）

`navigator.languages`、`Accept-Language`、`Intl` 和 SVG 的 `systemLanguage` 都讀 `l10n::AcceptLanguages`，是 Chrome 的表裡的一列。`shell` 照 `--lang` 和系統的清單選好，字串給 `net`，那一列放進 `RendererFlags`。送出和重設按鈕、影音控制列的選單、16 種表單的提示放在 `page.toml`，五種語言各 23 句，照告訴網頁的語言（「已決定的事項」第 9 條）。

**做的時候才定的**：

- **表從 Chrome 159 安裝的 `.pak` 檔抄**，55 列；接近的語言用哪一列也照量到的（`details.md` 的「三家告訴網頁的語言」）。
- **給網頁的句子沒有方向隔離字元，數字不加千分位**：網頁讀得到 `validationMessage`，要和 Chrome 的一字不差。
- **`Intl` 的語言在 renderer 一開始就設**：原本和 `navigator.languages` 一起、引擎建好之後才設，頁面和 shared worker 的 `Intl` 還是英文，因為 V8 的 isolate 建好時就記住了預設的語言。整合測試抓到的。現在由 `ScriptEngineFactory::set_default_locale` 在建任何引擎之前設。它先啟動 V8 再設，因為 V8 啟動時會設成英文（V8 原本在 renderer 開始後不到 1 毫秒就啟動，只是提早一點）。
- **renderer 和 GPU process 不再拿到 `LANG`、`LC_*`**：唯一會看的是 ICU，現在由 Browser 告訴它。
- 沒有說的時候 `Intl` 是英文，不問系統，測試在每台機器上結果一樣。

**量到的**：網頁的漢字不照 `lang` 也不照使用者的語言選字型，`--lang=ja` 的「送信」用的是系統的繁體字型（`details.md` 的「漢字的字形」）。下一步 2b 修了。

**手動確認**（四種語言的真視窗截圖）：按鈕、提示和 `systemLanguage` 選到的顏色都對，按鈕照字的寬度。

**Mutation test**：30 條，全部抓到（其中一條第一次寫的改法編不過，換一種寫法再跑）。`Intl` 的設法之後又改過一次，相關的 3 條重跑，也都抓到。

**測試守不住的**：直接開的視窗讀了系統的清單之後有沒有交給網頁（`docs/test-gaps.md`，和介面的語言同一列）。

**檢查**（第 2 段做完，全部跑一次）：`cargo test --workspace` 全過（整合和單元測試 11,990 項，巨集的 31 項，文件裡的範例）。`cargo fmt --check`、clippy、`sanity.py` 的 8 項、`protocol_overview.py --check` 都過。情境 `ui-language` 四種語言和 `ua-client-hints`，沒有視窗的和真的視窗的都過。WPT 的 `the-navigator-object`、`forms/constraints`、`svg/struct`、`workers/interfaces/WorkerUtils/navigator` 沒有非預期的結果，清單多收了 `svg/struct/systemLanguage-matching.html`（14 項全過；`systemLanguage-parsing.html` 要的 `SVGStringList` 還沒有做）。`test.py boundary` 84 個情境都照預期，`--explore 20` 的新種子也都過。量測工具的五組測試都過（renderer 啟動時多做一件事）。

**還沒做的**：沒有在 macOS 和 Linux 上跑。兩個平台的 `renderer_sandbox` 測試改了預期（`LANG` 不再傳、`Intl` 是 `en-US`），也還沒有跑過。

### 2b. 網頁的漢字（2026-12-31，Windows 11）

`lang` 對到會繼承的 `-webkit-locale`，跟著樣式到排版，選字型時問那種語言的漢字字型；沒有說時照告訴網頁的語言。規則和量到的在 `README.md` 的「網頁的漢字」、`details.md` 的「漢字的字形」。

**做的時候才定的**：

- **一種 script 加一種語言排好一份字型的清單**，放在字型集合裡沒有人用的格子（script 的標籤換幾個字母的大小寫）：`fontique` 一次只查一份清單，後面固定接「沒說語言」的漢字字型，沒辦法照語言換。
- **`GetFontFallback` 多一個語言的欄位**，只有漢字可以帶，帶錯的是壞訊息。
- **`lang` 也交給 shaping**，和 Chrome 一樣：字型裡照語言換字形的規則（OpenType 的 `locl`）跟著有作用。
- **「。」接在拉丁字母後面算漢字**：原本照 UAX #24 的資料取第一個，是注音，會用到繁體的字型。
- **沒有照 Chrome 的一點**：`en-TW` 這種不是中日韓的語言加地區的，Chrome 先看使用者讀的語言，都沒有說時才看地區；這裡地區直接算數（`en-CN` 也算，Chrome 不算）。差別只有讀日文的人看 `lang="en-TW"` 的漢字這類情形。

**和 Chrome 159 比對**（headless，系統的字型，`Arial`，瀏覽器的語言是 `en-US`、`zh-TW`、`ja` 各一次）：沒有 `lang`、`ja`、`ko`、`zh-CN`、`zh-TW` 的漢字、假名、注音、韓文字母、「a。」和全形的 A，一行混四種語言，兩個 `<input>`，SVG 和 canvas 的文字：每一處的寫法都和 Chrome 的一樣。字型不一定是同一個：machopo 問系統，得到的是介面用的（Yu Gothic UI、微軟正黑體 UI），Chrome 有自己的一張表（這台上是 Noto Sans JP、Noto Sans TC）。

**寫測試時抓到的**：SVG 的 `lang` 在查表時被當成一般的屬性，沒有作用（debug build 的交叉檢查也會抓到）。

**Mutation test**：33 條，抓到 29 條。沒抓到的 4 條：一行有兩種語言時只問第一種、Browser 收下其他 script 帶的語言，補了測試；字的快取裡多記的語言是多餘的，拿掉；標籤裡私人用的部分（`en-x-jp`）本來以為不算，量了 Chrome 是算的，照它重寫。改過的地方再跑 6 條，都抓到。

**跑過的**：整個 workspace 的測試 12,010 項、巨集的 31 項和文件範例，全過；`cargo fmt --check`、clippy、`sanity.py` 的 8 項和 `protocol_overview.py --check`；`text`、`canvas`、`svg`、`inline`、`generated` 的 reftest。

**接到新的 `main` 之後再跑一次**（2026-12-31，`ab106af1c`，多了 [RFC 0282](../0282-tiles-on-the-gpu/README.md) 和 [RFC 0285](../0285-css-value-gaps/README.md)）：

| 跑什麼 | 結果 |
| --- | --- |
| 整個 workspace 的測試、巨集、文件範例 | 12,174 項、31 項，全過 |
| `cargo fmt --check`、clippy、`sanity.py` 的 8 項、`protocol_overview.py --check` | 都過 |
| `test.py browser fuzz`，五個各 5 分鐘 | 沒有找到問題 |
| 相關的 WPT：`css/` 的 `css-fonts`、`css-text`、`selectors`、`css-pseudo`、`css-cascade`、`css-lists`、`css-writing-modes`、`css-text-decor`，`svg/text`、`svg/styling`、`html/canvas/element/text`、`html/dom/elements/global-attributes` | 1,914 個測試，9 個和清單寫的不同，`main` 也一樣（下一段） |
| `test.py boundary` 和 `--explore 20` | 84 個情境都照預期，20 個新的種子都過 |

9 個和這份無關的 WPT：`main` 的執行檔跑出來一模一樣，連畫面的雜湊值都相同。清單沒有改。

- 清單說過不了，現在會過的 7 個：`text-transform-capitalize-036`、`text-transform-upperlower-107`、`valid-invalid-form-fieldset`、`user-valid`、`user-invalid`、`dir_auto-pre-N-between-Rs`、`dir_auto-pre-mixed`。
- 清單說會過，現在過不了的 2 個：`text-indent-min-max-content-001`（參考頁的第一行高了 4 px）、`selection-background-painting-order`（選取範圍的邊緣少畫了字的一小塊）。

**還沒做的**：沒有在 macOS 和 Linux 上跑；那兩個平台的系統給哪種字型要各看一次。`serif`、`sans-serif`、`monospace` 不照語言換（`docs/limitations.md`）。

### 3. 錯誤頁（2026-12-31，Windows 11）

新的 `browser::error_page` 照錯誤的代碼排出頁面：六個標題、21 句原因，加上「重新載入」（`sad_tab` 本來就有的那一句）。五種語言各 27 句新的，在 `errors.toml`。版面在 README 的「錯誤頁」，每一句在 `details.md` 的「錯誤頁的句子」。

**做的時候才定的**：

- **commit 時才排，不是失敗時就排好**：要知道文件在主框架還是內嵌的框架、沙箱准不准跑 script。原本失敗時就排好整頁。
- **介面的語言放在 `RenderProcessHosts`**：所有分頁共用它，`BrowserView` 換語言時告訴它一次。已經顯示的錯誤頁不跟著換，重新載入才換。
- **分頁的標題是網站的名稱**，和 Chrome 一樣，原本是代碼。沒有網站的網址（檔案）用頁面的標題。
- **沙箱不准跑 script 時沒有按鈕**：錯誤頁跟著開它的頁面的沙箱，按鈕按了沒有反應。
- **沒有網站的網址遇到說網站的錯誤**用「載入時發生問題」，不留一個空的名稱。
- **`errors` 的句子沒有方向隔離字元**，和 `page` 一樣：它放在文件裡，不是介面畫的。
- `BLOCKED_BY_MIXED_CONTENT` 是設計時的表漏掉的，和其他為了安全擋下的同一句。

**和 Chrome 不同的**：內嵌的框架在滑鼠移開之後，原因會收起來（Chrome 的留著）。

**看過的截圖**（系統的字型）：五種語言的「無法連上這個網站」，英文和繁體中文的重新導向太多次、找不到檔案，三種大小的框架，滑鼠在上面和不在上面。

**Mutation test**：17 條，全部抓到：對錯標題、對錯原因、該有和不該有按鈕的錯誤、沙箱、按鈕沒有作用、沒有網站的網址、分頁的標題、說明變成標籤、固定用英文、頁面沒說自己的語言、句子多了看不見的字元、框架的原因一直出現、永遠不出現、小框架也有、框架用了整頁的版面、介面的語言沒有告訴 Browser。

**跑過的**（第 3 段做完，全部跑一次）：

| 跑什麼 | 結果 |
| --- | --- |
| 整個 workspace 的測試、巨集、文件範例 | 12,183 項、31 項，全過 |
| `cargo fmt --check`、clippy、`sanity.py` 的 8 項、`protocol_overview.py --check` | 都過 |
| 情境 `error-pages` 和 `ui-language`，沒有視窗的和真的視窗的 | 都過 |
| `test.py boundary` 和 `--explore 20` | 84 個情境都照預期，20 個新的種子都過 |
| 和載入失敗有關的 WPT：`x-frame-options`、`content-security-policy`、`mixed-content`、`resource-timing`，`html/browsers/` 的 `sandboxing`、`browsing-the-web`、`history`、`windows`，`the-iframe-element` | 2 個和清單寫的不同，`main` 也一樣（下一段） |

- `browser` 的 `gpu_process::viz_in_a_gpu_process_draws_a_clients_frames` 要 GPU process 在 2 秒內結束。執行檔剛編好、旁邊又同時跑著四組測試時偶爾超過；`main` 在同樣的條件下也會（約 10 輪裡 4 輪）。單獨跑、或照 `cargo test` 一個接一個跑都過。測試沒有改。
- WPT 的 `script-src/nonce-enforce-blocked.html` 清單說會逾時，現在會過。`cross-document-traversal-cross-document-nav.html` 的「slow … traversal」看哪一個先到：這份 8 次失敗 5 次，`main` 8 次失敗 6 次，清單說會過。清單都沒有改。
- `test.py browser fuzz` 五個各 5 分鐘，沒有找到問題。

**接到新的 `main` 之後再跑一次**（2026-12-31，`54dd5d029`，多了 [RFC 0287](../0287-ui-animation/README.md)）。兩份改到同一批介面的檔案，衝突都是各加各的。另外改了兩處：換語言的測試只看第一個圖層，側邊欄現在自己是一層，改成看全部；情境 `ui-animations-panels` 寫死了氣泡裡那一列的位置，這份的標籤太長時會換行，那一列低了 18 px。

| 跑什麼 | 結果 |
| --- | --- |
| 整個 workspace 的測試、巨集、文件範例 | 12,254 項、31 項；上面說的 GPU process 那一個同時跑時又沒過，單獨跑三次都過，其他全過 |
| `cargo fmt --check`、clippy、`sanity.py` 的 8 項、`protocol_overview.py --check` | 都過 |
| 全部的情境，沒有視窗的 | 197 次，只有 `ui-animations-tabs` 的兩次沒過，`main` 也一樣（下一段） |
| 情境 `ui-language`、`error-pages`、`popup-blocker`、`ui-animations`，真的視窗的 | 10 次，都過 |
| `test.py boundary` 和 `--explore 20` | 84 個情境都照預期，20 個新的種子都過 |
| 第 2b 段和第 3 段跑過的 WPT 目錄，21 個 | 3,557 個測試，11 個和清單寫的不同，就是前面記下的那些 |

`ui-animations-tabs` 在這台 Windows 上每次都停在第 20 行：前面的分頁還沒有滑到定位，情境就按下去了，那裡還沒有分頁。`main` 自己跑三次也都一樣，真的視窗裡會過；情境沒有改。

**還沒做的**：簡體中文、日文、韓文的 27 句是照 Chrome 的用詞起草的，還沒有讀那種語言的人看過。沒有在 macOS 和 Linux 上跑。

### 4a. machopo.org 的下載頁（2026-12-31，Windows 11）

在網站的 repo 的 branch `i18n` 上，還沒有 push。英文從頁面搬到 `locales/en-US/` 的兩個檔（`site.toml` 是每一頁都有的，`download.toml`），39 句；四種翻譯各一份，後面的 `[of]` 記下每一句是照哪一版英文翻的。`src/l10n/catalog.ts` 讀、檢查、排成 HTML，頁面、指令（`npm run l10n`）和測試共用。

**做的時候才定的**：

- **不用 Astro 的 i18n**，選單用 `popover` 而不是 `<details>`，理由在 README 的「網站」。後者是用 machopo 開才看到的。
- **沒說照哪一版英文翻的**也顯示英文，和過期的分開列：補上就好，不必重翻。
- **手機上「效能測試」有短的名稱**：日文五個連結在 360px 的手機上排不下。頁首分成兩排的界線從 640px 改成 880px，多了選單，中間的寬度放不下一排。
- **韓文只在空格斷行**（`word-break: keep-all`），其他三種照預設。
- **部署前跑 `npm test`**，沒過就不會上線。

**看過的**：Chrome 和 machopo 各開一次，電腦和手機的寬度，深色和淺色。選單打開、按鈕關、Esc 關、點外面關、連到另一種語言，在 Chrome 上有 script 和沒有 script 都對，machopo 也對。五種語言各 25 種寬度（320 到 1600px），兩個瀏覽器都沒有放不下的（日文在 320px 時連結分成兩排）。英文的六頁和改之前比，文字一樣，連結只多了語言的。

**和 Chrome 看起來不同的**，都是已知的限制：Chrome 用 Noto Sans TC 和 JP，machopo 用系統給的正黑體和 Yu Gothic，筆畫細一點（`docs/limitations.md` 的字型那一段）。

**測試**：29 項，全過。**Mutation test**：47 條，抓到 46 條；沒抓到的是連到自己這一頁時用 `""` 還是 `"./"`，去的地方一樣。先前還漏掉兩條，補了測試：翻譯頁上留著一個字的英文（「News」）、相對連結多一層 `../`。

**還沒做的**：簡體中文、日文、韓文是照系統和 Chrome 的用詞起草的，還沒有讀那種語言的人看過。沒有用 Firefox 和 Safari 開過。

### 4b. machopo.org 的首頁（2026-12-31，Windows 11）

同一個 branch，還沒有 push。123 句：首頁自己的 25 句（`home.toml`），介紹架構的 98 句（`architecture.toml`，連圖上的字、每一塊給讀屏軟體的名稱和捲動時換的說明）。`src/data/architecture.ts` 只剩套件的名稱和程式碼。用詞照瀏覽器介面已經定的：繁體寫 renderer 和「沙箱」，簡體寫「渲染进程」和「沙盒」。

**做的時候才定的**：

- **script 裡不再有句子**：頁面把句子放在 `data-*`，留著 `{pass}` 這種空格，`home.js` 只填數字。讀資料的網址從 script 自己的位置算，不從頁面算：`/zh-tw/` 比 `/` 深一層。
- **數字照英文排**：五種語言的寫法一樣（README 的「網站」）。
- **架構圖的選單，日文寬一點**（150px，其他 132px）：「IPC とサンドボックス」變成粗體時放不下。
- **消息的標題和摘要標成英文**（`lang="en-US"`），4c 再翻。

**看過的**：Chrome 和 machopo。五種語言各 16 種寬度（320 到 1600px），選單每一項都變成粗體時也量，沒有放不下的，圖上的字都在自己那一塊裡。捲到九個部分的每一個，圖下的說明和選單都換對，兩個瀏覽器、五種語言都是。英文的六頁和改之前比，文字只差一處：首頁的「a incremental pipeline」是錯字，改成「an」。開發伺服器也開過。

**測試**：32 項，全過。首頁和架構的每一句都要出現在每一種語言的頁面上；`app.js` 和 `home.js` 在 Node 裡對著建置出來的頁面跑，資料齊全、比較慢、比較快、沒有 Chrome 的成績、檔案不在、檔案是空的，每一種語言填出來的數字都和英文的一樣，沒有剩下的空格。**Mutation test**：49 條，抓到 47 條。沒抓到的一條是等價的（英文頁上多標一次「這是英文」），另一條是捲動時換說明的那一行，要真的瀏覽器才跑得到，就是上面看過的那一項。4a 的 47 條重跑，結果一樣。先前漏掉 13 條，因為測試只查「沒有留下英文」，沒有查「每一句都在」。

**還沒做的**：和 4a 一樣，三種語言還沒有人看過，沒有用 Firefox 和 Safari 開過。

### 4c. machopo.org 的消息，WPT 和 Benchmarks 的外框（2026-12-31，Windows 11）

同一個 branch，還沒有 push。12 句（`news.toml` 11 句，加上「這一頁只有英文」），和 2026-12-26 的發表文四種語言各一篇，連圖上的字、圖說和給讀屏軟體的說明。網站從 14 頁變成 30 頁，每一頁都有五種語言。

**做的時候才定的**：

- **一篇翻譯是一個檔案**：`locales/<語言>/news/<同一個檔名>.md`，只寫標題和摘要；日期、作者和標籤用英文那一篇的，寫了反而擋下建置。對應哪一版英文記在檔案開頭的 `of`，由 `npm run l10n -- accept` 寫。
- **沒翻的消息**：在那種語言的列表裡列英文的標題，標成英文，連到英文的網址；不產生一頁「中文網址、英文內容」。選語言的按鈕只列有翻譯的語言。
- **翻譯放錯地方時擋下建置**：沒有那一篇、沒有那種語言。
- **RSS 的按鈕寫明是英文的**（「RSS（英文）」）。
- **WPT 和 Benchmarks 的 `canonical` 指向英文頁**，也不列其他語言：內容一樣，搜尋引擎只要一份。
- **中文的文章標題不平均分行**：`text-wrap: balance` 會斷成「來自未來／的 WebAssembly 瀏覽器」。

**看過的**：Chrome 和 machopo。五種語言的消息列表、發表文、WPT 和 Benchmarks，各 11 種寬度（320 到 1600px），真的資料：沒有比畫面寬的，沒有被切掉的字，圖上的字都在自己的框裡。在 `/zh-tw/wpt/` 切到 Enrolled，網址和內容都對。英文的頁面和 4b 比，只多了消息的兩頁指向其他語言的 `hreflang`，RSS 一樣。開發伺服器也開過，少了最後的 `/` 會轉過去。

**測試**：43 項，全過。新的一組用自己的四篇文章建一份網站：有翻譯的、過期的、沒說是哪一版的、草稿，查列表、前後篇、語言按鈕和「英文版更新過」那一句；再各建一次放錯的翻譯，建置要失敗。發表文的翻譯和英文比：除了字，標籤和屬性一個一個都要一樣，連結連到同一個地方或那種語言的同一頁。WPT 和 Benchmarks 的 script 在每一種語言的頁面上要的都是同一份資料。**Mutation test**：76 條，全部抓到；第一次漏掉 8 條，補了頁尾的語言、那兩頁的標題、「回到消息」連去哪裡、多寫的欄位和 CRLF。4a 和 4b 的 96 條重跑：8 條的程式已經換掉，由上面的 76 條接手；其餘 88 條抓到 85 條。沒抓到的 3 條，兩條是等價的（連到自己的空網址；每種語言都有消息頁之後，`./news/` 和算出來的一樣），一條是 4b 說過的、要真的瀏覽器才跑得到的那一行。

**還沒做的**：簡體中文、日文和韓文還沒有人看過；沒有用 Firefox 和 Safari 開過。

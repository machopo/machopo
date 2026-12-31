# RFC 0286：介面的翻譯，和告訴網頁的語言

- 開始日期：2026-12-30
- 狀態：🚧 已排程：2026-12-30
- 細節：`details.md`；進度：`progress.md`

## 摘要

machopo 的介面可以有很多語言，預設跟著系統；第一批是繁體中文、簡體中文、日文和韓文。翻譯放在 TOML 檔，句子用 MessageFormat 2（Unicode 的標準）寫，一種語言一個資料夾，建置時檢查、編進執行檔。網頁看到的語言（`navigator.languages`、`Accept-Language`、`Intl`）也由同一個地方決定，不再各說各話。machopo.org 用同一種格式，在建置時產生每種語言的頁面。

## 動機

現況（2026-12-30，在系統是繁體中文的 Windows 11 上，`main` 的 `39c07877d`）：

| | machopo | Chrome |
| --- | --- | --- |
| 介面 | 英文，寫死在程式裡 | 繁體中文 |
| `navigator.languages`、`Accept-Language` | `en-US`、`en`，寫死 | `zh-TW`、`zh`、`en-US`、`en` |
| `Intl` 的預設語言 | `zh-TW` | `zh-TW` |
| 沒填必填欄位的提示 | `Please fill out this field.` | 「請填寫這個欄位。」 |

三個問題：

- **介面只有英文**，而且句子用程式拼：全螢幕的提示是 `Press`、`Esc`、`to exit full screen` 三段接起來，日文的按鍵在最前面，照這樣翻不出來。
- **告訴網頁的語言自相矛盾**：網站以為使用者讀英文，日期和數字卻照系統的語言排。會看語言的網站一律給英文版。
- **之後會越來越多字**：下載、右鍵選單、設定都還沒做。現在 57 句（不含錯誤頁），先把規矩定好，之後新的字一開始就能翻。

目標：

1. 介面和 machopo 自己放進網頁的字（表單的提示、沒有文字的送出按鈕、影音控制列）都能翻，加一種語言只要加檔案。
2. 語言預設跟著系統，`--lang` 可以指定。
3. 網頁問到的語言，四個地方說的一樣。
4. 少翻一句時顯示英文，不會空白、不會結束程式；翻譯寫錯時編不過，漏翻時建置會說。
5. 自動化和測試一律是 `en-US`，不看機器的設定。
6. machopo.org 的首頁和下載頁有同樣的語言。

**不在範圍內**：

- **由右到左的版面**（阿拉伯文、希伯來文的介面左右相反）：要改 `ui` 的排版，等有人要翻這些語言時再做。
- **在介面上選語言**：machopo 還沒有設定頁。有了之後，選的結果蓋過系統的。
- **`serif`、`sans-serif`、`monospace` 照語言換字型**：Chrome 每種文字各有一組，machopo 都是同一個（`details.md` 的「漢字的字形」）。網頁的漢字照 `lang` 選字型原本也不在範圍內，後來加進第 2 段（「已決定的事項」第 10 條）。
- **`--help`、log、DevTools 的 console 訊息、`about:demo`、JavaScript 例外的訊息**：照舊是英文，是給開發者看的。
- **翻譯網頁的內容**。

要解決的 `docs/limitations.md` 裡的限制：

- 「網路」的 `Accept-Language` 那一條：不讀系統的語言、沒有 `--lang`（留下 `Emulation.setUserAgentOverride`）。

## 設計概要

**使用 machopo 的人**：系統是繁體中文，打開就是繁體中文。`machopo --lang=ja` 用日文開一次。系統的語言沒有翻譯時是英文。改了系統的語言，重開 machopo 才會換（Chrome 也是）。

**翻譯的人**：每種語言一個資料夾，裡面是純文字：

```toml
# crates/l10n/locales/en-US/permissions.toml
[messages]
# $origin 是網站，例如 https://example.com
popups-always-allow = "Always allow pop-ups from {$origin}"
cookies-duration = '''
.input {$days :integer}
.match $days
one {{Allowed access lasts {$days} day.}}
*   {{Allowed access lasts {$days} days.}}
'''

# crates/l10n/locales/zh-TW/permissions.toml
[messages]
popups-always-allow = "一律允許 {$origin} 的彈出式視窗"
cookies-duration = "允許後 {$days :integer} 天內有效。"
```

英文分單數和複數，中文不分：每種語言自己決定要不要分，程式不用管。

**寫程式的人**：在 `en-US` 加一句，之後像函式一樣用；變數少給一個就編不過：

```rust
strings.popups_always_allow(origin)
```

意思變了就換一個新的名字，舊的翻譯才不會繼續用在新的意思上（Firefox 的規矩）；只改錯字不用換。

## 詳細設計

### 架構

新的 crate `l10n`（對應 Chromium 的 `ui/base/l10n` 和 `ui/strings`），建在 [`message-format`](https://github.com/forest-rs/message-format) 上，其他 crate 都不直接用它：

- `locales/<語言>/*.toml`，照用在哪裡分檔：`browser`（分頁、選單）、`permissions`（彈出視窗、cookie）、`page`（表單、影音控制列）、`errors`（當掉的分頁、錯誤頁）。
- **build script** 讀每種語言，檢查之後編成二進位，放進執行檔：renderer 在 sandbox 裡讀不了檔案，下載的 machopo 也照樣只有一個執行檔。執行時不讀 MessageFormat 2 的語法。
- **檢查**：語法、空的句子、`en-US` 沒有的句子、沒有的變數、沒有的函式（`:integer` 打錯）、`{#key}` 沒關好或和 `en-US` 不一致，是建置失敗，說出是哪一個檔案的哪一句。少翻的句子、少用的變數是警告。
- **函式**由同一個 build script 從 `en-US` 產生，一句一個。有兩個以上的變數的，收一個有欄位名稱的 struct：`too_long(TooLong { max, length })`，不會把兩個數字寫反。函式回傳 `String`，不回 `Result`：排不出來時記一筆 log，改用帶佔位符的結果，UI 不用每一處都處理。
- **備用**：一句一句找，選定的語言沒有就用 `en-US` 的，單複數也照英文的規則。

資料夾是 `zh-TW`、`zh-CN`、`ja`、`ko`，和 `--lang`、告訴網頁的語言、網站的網址用同一套名字。`message-format` 找不到一樣的語言時，照 CLDR 往上一層找（`zh-HK` 找 `zh-Hant`，`zh-SG` 找 `zh`），不會找旁邊的 `zh-TW`，所以 build script 有一張三行的對照表，把 `zh-TW` 登記成 `zh-Hant`、`zh-CN` 登記成 `zh`、`en-US` 登記成 `en`。這樣香港、澳門看到繁體，新加坡看到簡體；系統的清單先寫 `en-GB` 的人看到英文，不會被當成不讀英文、跳到清單的下一個；之後有香港的翻譯時加一個 `zh-HK` 就好。繁體少翻一句時用英文，不拿簡體代替，反過來也一樣。

誰拿著它：

- **Browser**：UI thread 上一份，`Chrome`（畫 UI 的那一層）借給各個元件。排一句話要 `&mut`（裡面記著用過的句子和數字的格式），所以是一路傳下去的可變借用，不用 `RefCell`。
- **renderer**：main thread 第一次要用時才建。大多數的網頁用不到，不讓開分頁變慢。
- 編好的資料是唯讀的，一個 process 一份；**選了哪個語言**跟著每一份走，不是全域變數，測試才能在同一個 process 裡開不同語言的瀏覽器。

### 語言從哪裡來

啟動時決定一次：

1. `--lang`。沒有那種語言的翻譯時接著看下面的（Chrome 也是）；不是語言標籤的（`zh_TW`）說錯在哪裡，不啟動。
2. 自動化的 pipe（headless 也是用它）和測試：`en-US`，不問系統，截圖才不會跟著機器變。
3. 系統的語言清單，照順序。三個平台用 `sys-locale` 這個 crate 讀：Windows 是使用者的顯示語言，macOS 是「偏好的語言」，Linux 是 `LANGUAGE`、`LC_ALL`、`LC_MESSAGES`、`LANG`。Linux 的 `C` 和 `POSIX`（什麼都不翻的語系）當成英文。
4. 都沒有就是 `en-US`。

從這份清單算出兩樣東西，分開算：

- **介面的語言**：第一個有翻譯的，都沒有時用英文。
- **告訴網頁的語言**：一張固定的表，一種語言一列，照 Chrome 的抄（55 列）。例如 `zh-TW` 是 `zh-TW, zh, en-US, en`，`ja` 是 `ja, en-US, en`。用系統的清單裡第一個在表上的，都沒有時用 `en-US, en`；系統的清單本身不告訴網頁。`navigator.languages`、`Accept-Language` 和 SVG 的 `systemLanguage` 用那一列的清單，`Intl` 用那一列的名稱（德文的清單是 `de-DE, de, …`，`Intl` 是 `de`，和 Chrome 一樣）。

所以系統是日文、machopo 還沒有日文時，介面是英文，網頁還是知道使用者讀日文。

兩樣都由 Browser 算好，在第一則訊息裡交給 renderer，renderer 不自己問系統。`Intl` 在 renderer 一開始、還沒有引擎時照它設（`v8::icu::set_default_locale`）：V8 的 isolate 建好時就記住了預設的語言，之後再設沒有用。Linux 的 sandbox 就不必再放行語系的環境變數。

`site::user_agent` 的 `DEFAULT_LANGUAGES`、`layout` 的 SVG `systemLanguage` 自己的一份，都改成讀這一份。

### 介面的排版

英文的寬度寫死在程式裡的有兩處：cookie 氣泡的按鈕（76 px）和「Allowed」／「Blocked」（72 px），改成照文字量。

氣泡裡的句子原本一行放不下就淡出切掉，改成換行：日文和韓文的「允許」「封鎖」在網站名稱後面，切掉的正好是那幾個字。網站的名稱可以長到兩百多個字，一直換行會把卡片撐破，所以有名稱的那一段放不下時自己捲動，按鈕和下面的清單留在原位；做法和網頁的對話框一樣。

全螢幕的提示改成一句 `Press {#key}{$key}{/key} to exit full screen`：`{#key}` 是 MessageFormat 2 的標記，排的時候分成幾段交出來，標記裡的那一段畫成按鍵。

**字型**：漢字的字形中日韓不同，介面的字型要照介面的語言選。`ui` 的字型清單是 `system-ui`、那種語言的字型（Windows 上是微軟正黑體、微軟雅黑體、Yu Gothic、Malgun Gothic 的 UI 版）、`sans-serif`：英文字母還是用第一個，每種語言看起來一樣；那種語言的排在 `sans-serif` 前面，因為有的系統的 `sans-serif` 自己有漢字，用的是一種語言的字形。字型的名稱問系統，不寫死。`fontique` 把「沒說語言」和 `zh-CN` 當成同一格快取，先問的算數，所以簡體中文用 `zh-SG` 問：字一樣，自己一格，什麼時候問都對（`details.md` 的「漢字的字形」）。

網站的名稱照舊由 Browser 填進句子，翻譯只決定它放哪裡。MessageFormat 2 預設在變數前後加看不見的方向隔離字元，免得由右到左的網址打亂整句。介面留著它，`ui` 的文字要認得、不畫成方框；網頁讀得到的字（`page` 那一份的 `validationMessage`）在編的時候關掉，不讓網頁拿到多出來的字元。

### 網頁的漢字

同一個漢字，中日韓的寫法不同，系統各有一個字型。網頁指定的字型沒有這個字時，選哪一個照 Chrome：

1. 元素的語言：`lang` 對到會繼承的內部 property `-webkit-locale`（Blink 也是），SVG 的元素也有；沒有人寫時是文件的 content language。`HanLanguage::of` 看標籤說的是哪一種漢字：`ja`、`ko`、簡體、繁體，或沒有說。
2. 沒有說時，照告訴網頁的語言裡第一個用漢字的，都沒有就用簡體。不看系統的語言：網頁量得出字的寬度，會知道沒有告訴它的語言。
3. 假名沒有說時用日文的，注音用繁體的。標點（「。」）和全形的字母跟著漢字。
4. 日文和韓文的字型沒有全部的漢字，後面接一個中文的：使用者讀中文時用他的，不然用簡體。

選哪個字型由系統回答，renderer 問 Browser（`GetFontFallback`，多一個語言的欄位，只有漢字可以帶）；一種語言第一次用到時問一次。

### 錯誤頁

載入失敗的頁面由上到下是標題、一句原因、代碼和技術的說明（照舊：多半是英文，作業系統說的那一段是系統的語言），再試可能有用的多一個「重新載入」的按鈕。標題有六個，照出問題的是什麼分（「已決定的事項」第 11 條），原因一種錯誤一句，看不出差別的共用（每一句寫什麼在 `details.md` 的「錯誤頁的句子」）：

| 標題 | 代碼 |
| --- | --- |
| 無法連上這個網站 | `NAME_NOT_RESOLVED`、`CONNECTION_REFUSED`、`CONNECTION_RESET`、`CONNECTION_FAILED`、`TIMED_OUT` |
| 這個網頁無法正常運作 | `TOO_MANY_REDIRECTS`、`INVALID_REDIRECT`、`UNSAFE_REDIRECT`、`CONTENT_DECODING_FAILED` |
| 無法建立安全連線 | `SSL_PROTOCOL_ERROR` 和四種 `CERT_…` |
| 無法開啟這個檔案 | `FILE_NOT_FOUND`、`ACCESS_DENIED` |
| 這個網頁被封鎖了 | `BLOCKED_BY_RESPONSE`、`BLOCKED_BY_CSP`、`BLOCKED_BY_CLIENT`、`BLOCKED_BY_MIXED_CONTENT`、`BLOCKED_BY_ORB`、`UNSAFE_PORT` |
| 無法開啟這個網頁 | `INVALID_URL`、`UNKNOWN_URL_SCHEME`、`CACHE_MISS`、`INSUFFICIENT_RESOURCES`、`ABORTED`、`FAILED` |

代碼的對照寫成沒有 `_` 的 `match`：多一種代碼時編不過，要先決定它屬於哪一個標題、有沒有按鈕。

「重新載入」（「已決定的事項」第 12 條）是 `location.reload()`：用失敗的網址，不多一筆歷史記錄。沒有的是再試也一樣的：`INVALID_URL`、`UNKNOWN_URL_SCHEME`、`UNSAFE_REDIRECT`、`FILE_NOT_FOUND`、`ACCESS_DENIED` 和「這個網頁被封鎖了」的全部。

內嵌的框架是另一種樣子（「已決定的事項」第 13 條）：灰底、中間一個圖示，滑鼠在框架上時圖示下面出現原因那一句，沒有標題、代碼、技術的說明和按鈕。框架小到放不下時只有圖示。用 CSS 的 `:hover` 和 media query 做，不用 script。

### 網站

machopo.org 是另一個 repo，用 Astro 建置，放在 GitHub Pages（沒有伺服器可以照 `Accept-Language` 選）。所以建置時產生每種語言的頁面（「已決定的事項」第 6 條）：

- 語言和瀏覽器一樣。英文留在現在的網址，其他語言多一層：`/zh-tw/download/`、`/zh-cn/`、`/ja/`、`/ko/`。用 Astro 內建的 i18n。
- 翻譯是同一種 TOML，Astro 本來就會讀；建置時用 npm 的 `messageformat` 排成句子、寫進 HTML，瀏覽器端不多載入函式庫。
- 右上角選語言；`<link rel="alternate" hreflang>` 告訴搜尋引擎。不照瀏覽器的語言自動轉址：分享出去的網址，每個人看到的都一樣。
- 先翻首頁和下載頁。消息是 Markdown，一種語言一個檔，沒翻的顯示英文。WPT 和 Benchmarks 是給開發者看的，字多半在 script 裡（六個檔約 90 句），先留英文。
- 翻譯檔放在網站自己的 repo：和瀏覽器沒有共用的句子，共用的只有一份用詞表（「分頁」「彈出式視窗」）。

### 測試

- **每種語言**：寫錯的由 build script 擋下（「架構」的檢查）。測試再把每一句都排一次，給各種變數（0、1、很大的數字，由右到左的網站），沒有錯誤；檢查本身也有測試：每一種寫錯的檔案各一份，建置要失敗。
- **沒有寫死的字**：假語言 `en-XA`（Chromium 也有）由 build script 從 `en-US` 產生，把英文換成帶重音、加長三分之一的字；只在測試的建置裡有。用它開每一種氣泡和當掉的分頁：畫面上還有普通的英文就是漏了，字被切掉就是寬度寫死了。
- **語言的選法**：`--lang`、系統的清單、`zh-HK`、`zh-CN`、`zh-SG`、`ja-JP`、沒有翻譯的、不認得的、亂寫的，三個平台的讀法換成測試給的清單。
- **四個地方一致**：同一個瀏覽器裡 `navigator.languages`、`Accept-Language`、`Intl`、SVG 的 `systemLanguage` 都照表上的同一列，worker 和跨網站的 iframe 也是；`zh-TW`、`ja`、`de` 和 Chrome 量到的一樣。
- **字型**：四種語言各問一次「直」和「あ」「한」用哪個字型，日文的漢字和假名要是同一個；先問過「沒說語言」的也要對。
- **情境**：四種語言的瀏覽器各開一次每一種氣泡，截圖給人看。
- 翻得好不好只能靠人看，記進 `docs/test-gaps.md`；還沒有人審過的語言記進 `docs/limitations.md`。

### 分階段

1. **`l10n` 和介面**：先把 ICU4X 整組（`icu_normalizer`、`icu_properties`、`icu_segmenter`、`icu_calendar`）從 2.3 升到 2.4，自己一個 commit，跑過用到它的 crate（`text`、`layout`、`dom`、`dom_api`、`driver`）的測試、文字的 WPT 和 `Temporal`（V8 的 `Temporal` 用 `icu_calendar`）再往下；然後是 crate、`--lang`、讀系統的語言，介面現有的字改成 `en-US` 和第一批的四種翻譯，寬度、字型和全螢幕的提示，`en-XA`。
2. **網頁看到的**：四個地方的語言，表單的提示、送出和重設按鈕、影音控制列；網頁的漢字照語言選字型（2b）。
3. **錯誤頁**：現在只有 `ERR_NAME_NOT_RESOLVED` 這種代碼和技術的說明，改成看得懂的一句，代碼留在下面。
4. **網站**：machopo.org 的首頁和下載頁。等第 1 段做完，用它定好的用詞；不等第 2、3 段。

[RFC 0276](../0276-js-dialogs-and-external-protocols/README.md)（對話框）改到和第 1 段同樣的兩個氣泡，又多了十幾句要翻的字，做完的部分已經在 `main` 上（「已決定的事項」第 5 條），第 1 段不用再等。

## 缺點

- **`message-format` 很新**：0.2.0 在 2026-12-17 才發佈，幾乎只有一個人維護，還沒有別人的 crate 用它，之後的版本多半還會改 API。守法是只有 `l10n` 碰得到它，版本用 `=` 釘住；句子是標準的語法，不行時換別的實作，翻譯不用重寫。
- **多 8 個第三方 crate**（`message-format`，其餘是 ICU4X 的），加上 `sys-locale`，和只在建置時用的 `message-format-resource-toml`。執行檔大約多 0.7 到 0.8 MB（168 MB 的 0.5%），每種語言再多 4 KB（`details.md` 的「原型」）。
- **ICU4X 要整組一起升**：它的 crate 互相釘住版本，不能只升一部分，斷行和雙向文字的資料也跟著換。
- **沒有現成的翻譯網站**：Pontoon 的清單上沒有 MessageFormat 2。現在由人直接改檔案。
- **每一種語言都要有人看**：機器翻的可以當草稿，翻得對不對還是要靠讀那種語言的人。第一批就有四種，之後每加或改一句，四種都要再看一次。
- **網頁多知道使用者讀哪種語言**：現在每個 machopo 都說 `en-US`。知道的只有是哪一種，不是系統的整份清單（「語言從哪裡來」），和 Chrome 一樣多。
- **在介面上換不回英文**：還沒有設定頁，翻得不好時只能用 `--lang=en-US` 開。

## 理由和其他做法

- **Fluent**（Firefox 用的）：`fluent-bundle` 成熟，Pontoon 也支援。但它在執行時才讀語法，檢查和函式都要自己寫；帶進 9 個 crate，其中語言和複數的部分和已經有的 ICU4X 重複；最後一版是 2025-05-22。兩種格式的能力差不多，選的是標準和建置時的檢查，代價是用一個很新的 crate。
- **等 ICU4X 自己的 MessageFormat 2**：最自然，但 2026-12 還只有內部的 parser，不知道什麼時候能用。做好之後可以換過去。
- **gettext 的 `.po`**：工具最多，但句子的名稱就是英文原文，改錯字所有翻譯都要重對；複數的規則寫在檔頭，一句裡兩個數字（「請縮短到 $max 個字，現在有 $len 個」）做不到。
- **自己寫一張表**（每種語言一個 Rust 檔）：不加依賴，現在的 57 句也夠用。但是翻譯的人要會改 Rust，複數的規則要自己寫，網站也不能用同一種檔案。
- **照 Chromium 用 GRIT**（`.grd`、`.xtb`）：綁著 Google 自己的翻譯流程，是 XML，給人直接編輯很難寫。
- **執行時從執行檔旁邊讀檔案**：翻譯的人不用重編就看得到，但是下載檔要多帶資料夾，renderer 也要 Browser 幫它讀。開發時要用的話，之後加一個只在 debug 有的開關。

完整的比較在 `details.md`。

## 先例

| | 格式 | 語言怎麼選 | 少翻一句 |
| --- | --- | --- | --- |
| Chromium | `.grd` 加 `.xtb`，複數用 ICU MessageFormat；每種語言一個資料檔 | `--lang` 或設定，再來是系統的 | 英文 |
| Firefox | Fluent；舊的還有 `.properties` | 下載的那個語言版，可以加語言包 | 備用的語言 |
| WebKit | Apple 的 `.strings` | 沒有查到 | 沒有查到 |

照做：Firefox 的「意思變了換名字」，Chromium 的 `--lang`、`en-XA` 和建置時編好的資料。不照做：Firefox 的 Fluent、語言包和 L10nRegistry（要能在執行時加語言，machopo 不用），Chromium 的 GRIT。查到的三家都沒有用 MessageFormat 2 放自己的介面。

## 已決定的事項

1. **格式是 MessageFormat 2**（2026-12-30），用 `message-format`，句子放在 TOML，瀏覽器和網站一樣。先做了原型：現有的和 RFC 0276 的 57 句都寫得出來（`details.md` 的「原型」）。不選 Fluent（原本的建議）和自己的 Rust 表，理由在「理由和其他做法」。ICU4X 升到 2.4 在第 1 段開頭做，不先單獨試。
2. **告訴網頁的語言是每種語言一串固定的**（2026-12-30），和 Chrome、Firefox 一樣：繁體中文是 `zh-TW, zh, en-US, en`。網站會給對的語言，沒有中文時知道可以給英文；說同一種語言的人都一樣，不會因為系統裡加了哪些語言而認出個別的人。不選只說第一個（Safari 的 `navigator.languages`）：少透露的是「也讀英文」，代價是沒有中文的網站不知道該給什麼。不選維持 `en-US`：會看語言的網站一律給英文版。兩家的清單不同時照 Chrome（簡體中文 Chrome 是 `zh-CN, zh`，Firefox 多了 `zh-TW, zh-HK`）：網站多半先在 Chrome 上試，machopo 也拿 Chrome 對照。
3. **第一批是中日韓**（2026-12-30）：繁體中文、簡體中文、日文和韓文一次放進去。這四種都不分單複數，難的是漢字的字形，一起做，介面照語言選字型就在第 1 段做完，不必等第二種語言才發現。中文的資料夾叫 `zh-TW` 和 `zh-CN`，不叫程式庫要的 `zh-Hant` 和 `zh`：整個專案一套名字，`zh` 也看不出是簡體；代價是一張對照表。原本的建議是先只有繁體中文，因為只有它確定有人審；怎麼審見下一條。
4. **四種一開始就照系統自動選**（2026-12-30），不等每一種都有人審過。機器起草，用詞拿 Chrome 公開的翻譯對照，有人說翻錯再改；繁體由維護的人審。大家馬上看得到自己的語言，代價是權限的對話框可能有沒人看過的句子，所以那幾句起草時多對一次意思（「允許」和「封鎖」、給誰、多久），`docs/limitations.md` 寫明哪幾種還沒有人審過，`--lang=en-US` 可以換回英文。不選沒審過的只能用 `--lang` 開（原本的建議，讀那種語言的人大多不會知道有）和全部審完才放（要等最慢的一種）。
5. **先把 RFC 0276 做完的部分 merge 進 `main`，第 1 段再開始**（2026-12-30）。那份在 macOS 和 Windows 上做完了，Linux 開外部程式的一步要 Linux 的實機，之後再做；在那之前 Linux 當成沒有程式認得，寫在 `docs/limitations.md`。同一天 merge 了。不等 Linux 做完：第 1 段會跟著等，隔得越久越難合。也不從 `main` 直接開始：兩個氣泡會改兩次，那份的十幾句要另外再翻一輪。
6. **網站是每種語言一頁**（2026-12-30），各有網址，右上角選語言，不照瀏覽器的語言自動跳轉。搜尋引擎找得到每一種，沒有 JS 也能看，分享出去的網址大家看到的都一樣。firefox.com 也是每種語言一個網址，由伺服器轉過去；GitHub Pages 沒有伺服器可以做，用 script 跳會先閃一下英文，還要記住使用者選過英文，先不做，之後要加也不用改網址。不選一頁帶所有語言、用 script 切換：搜尋引擎多半只看得到英文，每一頁都要帶五種語言的字。
7. **先做瀏覽器，再做網站**（2026-12-30）：網站等第 1 段做完。瀏覽器約 280 個英文字，網站的首頁和下載頁約 1500 字，先用短的把用詞定好，網站照著翻，要審的字也少一輪。不先做網站（原本的建議，當時第 1 段還要等 RFC 0276）：下載頁有日文，裝起來卻是英文。不兩邊同時做：用詞要一直互相對。
8. **`--lang` 連告訴網頁的語言一起換**（2026-12-30），和 Chrome 一樣：一個選項換掉介面、`navigator.languages`、`Accept-Language` 和 `Intl`。用 `--lang=en-US` 把介面換回英文時，網站也是英文；在這之前網站本來就一律當成使用者讀英文，不會更差。之後有設定頁再分開選。不多加一個只換網頁的 `--accept-lang`：會用到的只有想要英文介面、又要中文網站的人，多一個選項要維護（Chrome 的那個也只換清單，`Intl` 照舊，`details.md` 的「語言，量到的」）。不選只換介面：想用日文試網站的人就得改系統的設定。
9. **machopo 放進網頁的字照告訴網頁的語言**（2026-12-30），不照介面的。大多數的人兩者一樣；系統的第一個語言還沒有翻譯時才不同，例如法文、繁體中文：介面是繁體中文，網頁知道的是 `fr-FR, fr, en-US, en`，送出按鈕是那串清單裡第一個有翻譯的，也就是英文。網頁看得到的都說一樣的話，不會從 `validationMessage` 或按鈕的寬度看出沒有告訴它的語言。代價是這樣的人看得懂中文，按鈕卻是英文；每多翻一種語言就少一些。不照介面的（Chrome 的做法）：Chrome 的 52 種語言都有翻譯，幾乎碰不到這種情形。
10. **網頁的漢字照 `lang` 選字型，在這份裡做**（2026-12-31），規則照 Chrome。原本要另開一份；第 2 段做完，`--lang=ja` 的瀏覽器有日文的按鈕，畫的卻是繁體的字形，所以接著做。先做網頁指定的字型沒有這個字時選哪一個，`serif` 這些照語言換字型沒有做（「不在範圍內」）。
11. **錯誤頁有六個標題**（2026-12-31），下面一句原因，代碼留在最下面：看標題就知道出問題的是網站、檔案、安全連線還是 machopo 自己擋的，和 Chrome 的分法差不多。不選一個標題、原因全寫在說明裡（接近 Safari 看得到的兩個）：只少翻 5 句，每一種錯誤乍看都一樣。不選 28 種代碼各一個標題（Firefox 舊的一套，新的已經收成幾個）：要翻的字最多，四種語言每一句都要有人看，而且很多差別對使用者沒有意義。
12. **錯誤頁有「重新載入」的按鈕，不列可以試的事**（2026-12-31）：再試可能有用的錯誤才有，Chrome 也有幾種沒有。真的幫得上忙的建議寫在原因那一句裡（「請檢查網址有沒有打錯」「請確認電腦的日期正確」）。不照 Chrome 再列清單（檢查連線、proxy、防火牆）：每種語言多 3 到 5 句，多數人看了也不知道怎麼做。不選兩樣都沒有：工具列雖然有重新整理，要使用者自己想到。
13. **內嵌的框架只有圖示，滑鼠移上去才有原因**（2026-12-31），照 Chrome。壞掉的多半是廣告和小工具，不會在別人的網頁中間冒出一段字，想知道原因時還是看得到。代價是不移上去就不知道原因，觸控螢幕不方便。不選一開始就寫出原因：一頁有好幾個壞掉的框架時很吵。不選和整頁一樣（在這之前的做法）：多數的框架放不下，會被切掉。和 Chrome 不同的一點：移開之後原因會收起來，Chrome 的留著，要用 script 記。
14. **錯誤頁用介面的語言**（2026-12-31），不照第 9 條：錯誤頁是 machopo 自己在說話，和工具列、當掉的分頁一樣，Chrome 也是。第 9 條擋的是網頁從字裡看出沒有告訴它的語言，錯誤頁是 opaque 的 origin，別的網頁讀不到。不選告訴網頁的語言：系統是法文、繁體中文的人，介面是中文，錯誤頁卻是英文。

## 待決定

沒有。

## 之後的可能

- 設定頁選語言。
- 由右到左的版面。
- 用翻譯網站收翻譯：等有支援 MessageFormat 2 的。
- 換成 ICU4X 自己的 MessageFormat 2。
- 其他語言。

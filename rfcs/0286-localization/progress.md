# RFC 0286 的進度：介面的翻譯，和告訴網頁的語言

開始日期：2026-12-30

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a. ICU4X 整組從 2.3 升到 2.4 | ✅ | 2026-12-30 |
| 1b. `l10n`：build script、檢查、有型別的函式、`en-XA` | | |
| 1c. 語言從哪裡來：`--lang`、系統的清單 | | |
| 1d. 介面的字換成 `l10n` 的，四種翻譯，寬度、字型、全螢幕的提示 | | |
| 2. 網頁看到的：四個地方的語言，表單的提示、按鈕、影音控制列 | | |
| 3. 錯誤頁 | | |
| 4. machopo.org（等第 1 段） | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 斷行的快速表和 ICU4X 的斷行程式一樣，不是照字的屬性 | `cargo test -p text --lib line_table::` |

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

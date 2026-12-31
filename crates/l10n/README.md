# l10n

瀏覽器自己對使用者說的話，和它們的翻譯（對應 Chromium 的 `ui/base/l10n` 和它的 `.grd` 檔案）。Browser 和 renderer 都能用，所以不依賴它們任何一邊的 crate。句子的語法是 [MessageFormat 2](https://unicode.org/reports/tr35/tr35-messageFormat.html)，由 [`message-format`](https://github.com/forest-rs/message-format) 讀和排；它還很新，介面會變，所以版本釘死、只在這裡用（`python3 scripts/sanity.py deps` 檢查）。

```rust
// 使用者讀的語言，最想要的在前：第一個有翻譯的，都沒有時是英文。
let locale = l10n::application_locale(["da".parse()?, "zh-HK".parse()?]); // zh-HK
let mut strings = l10n::UiStrings::new(&locale);
strings.new_tab();             // 新分頁
strings.cookies_duration(30);  // 允許後 30 天內有效。
strings.open_application_allowed(l10n::OpenApplicationAllowed { origin, scheme });
strings.fullscreen_exit("Esc"); // [Text("按 "), Key("Esc"), Text(" 即可結束全螢幕")]

// 告訴網頁的，和瀏覽器放進網頁裡的字。
let told = l10n::AcceptLanguages::of(["da".parse()?, "zh-HK".parse()?]);
told.languages();              // ["da-DK", "da", "en-US", "en"]
told.strings().submit();       // Submit：那一串裡第一個有翻譯的
```

- **一句一個函式**，由 build script 從 `locales/en-US/` 產生，說明裡是英文的原文。有兩個以上變數的收一個有欄位名稱的 struct。
- **一份 `UiStrings` 一種語言**，由畫 UI 的那一方擁有、借給各個元件。排一句話要 `&mut`：它記著這個語言的數字怎麼寫。各種語言的資料是唯讀的，整個 process 一份。
- **排不出來時照樣有字**：log 記一筆錯誤，缺的變數寫成 `{$site}`。建置時都檢查過，不應該發生。
- **網站的名稱前後有看不見的方向隔離字元**（U+2068、U+2069），免得由右到左的網址打亂整句。拿到的字串可能有它們，比對時要記得。`page` 和 `errors` 的句子沒有：放在文件裡，不是 `ui` 畫的，而且 `page` 的網頁讀得到（`validationMessage`），要和 Chrome 的一樣。

## 告訴網頁的語言

`AcceptLanguages`（`src/accept_languages.rs`）是 Chrome 的表裡的一列，每種語言一串固定的，沒有翻譯的語言也有：讀同一種語言的人告訴網頁的都一樣，認不出是誰。`navigator.languages`、`Accept-Language`、`Intl`、SVG 的 `systemLanguage` 和 `page` 的句子都照它。表是從 Chrome 安裝的 `.pak` 檔抄的（`IDS_ACCEPT_LANGUAGES`），不要自己加列或改順序。

## 加一句

1. 寫進 `locales/en-US/` 的檔案，照用在哪裡分：`browser`（分頁、選單、對話框）、`permissions`（網站能做什麼）、`page`（瀏覽器放進網頁的字：按鈕、表單的提示、影音控制列）、`errors`（顯示不了的網頁：當掉的分頁、載入失敗的錯誤頁）。名字是小寫的字用 `-` 連起來。變數是什麼、句子放在哪裡，看英文看不出來的，用註解告訴翻譯的人。
2. 其他語言的同一個檔案也加上。還沒翻的先空著：顯示英文，建置時有警告。
3. 變數是數字的（不是文字），名字要在 `build/compile.rs` 的 `NUMBERS` 裡，句子裡用 `{$count :integer}`：照那個語言加千分位（`useGrouping=never` 不加，`page` 的都不加：Chrome 沒有加）。單複數用 `.match`，見 `permissions.toml` 的 `cookies-duration`。

意思變了就換一個新的名字，舊的翻譯才不會繼續用在新的意思上；只改錯字不用換。

## 加一種語言

加一個 `locales/<語言>/` 資料夾，不用改程式。使用者的語言照 CLDR 往上一層找（`zh-HK` 找 `zh-Hant`，再找 `zh`），不會找旁邊的，所以名字帶地區、但是要給整個語言用的，在 `build/compile.rs` 的 `LOOKED_UP_AS` 加一行：`zh-TW` 登記成 `zh-Hant`，香港和澳門才會看到它；`en-US` 登記成 `en`，讀英式英文的人才不會被當成不讀英文。

`en-XA` 是假的語言，由 build script 把英文換成帶重音、加長三分之一的字，只在帶 debug assertion 的建置裡（`dev`、`ci`）。用它看 UI：還有普通的英文，就是有字沒從這裡拿；字被切掉，就是沒留位置給比較長的語言。

## 建置時的檢查

`build/compile.rs`。建置會失敗，說出是哪個檔案的哪一句：TOML 或 MessageFormat 2 的語法錯了、空的句子、`en-US` 沒有的句子、變數或函式（`:integr`）、`{#key}` 沒關好或和 `en-US` 不一致、名字不能當函式的名字。照樣能建置、只是警告的：沒翻的句子、沒用到的變數。

## 測試

`cargo test -p l10n`：每種語言的每一句用各種值排一次；找最近的語言；數字和單複數；告訴網頁的語言和 Chrome 量到的一樣；`tests/it/checks.rs` 給 build script 每一種寫錯的檔案。

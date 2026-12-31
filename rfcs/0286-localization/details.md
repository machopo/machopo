# RFC 0286 的細節

RFC 本身在 `README.md`。這裡放盤點、量到的東西和逐項的比較。

## 開始時有哪些字

2026-12-30，`main` 的 `39c07877d`，`about:demo`、`--help`、log 不算。

| 在哪裡 | 檔案 | 有什麼 |
| --- | --- | --- |
| 側邊欄 | `crates/shell/src/sidebar.rs` | `New Tab` |
| 彈出視窗的氣泡 | `crates/shell/src/popup_bubble.rs` | 兩個標題、兩個選項（帶網站）、`+N more blocked`（帶數字）、`Pop-ups from … are now allowed.` |
| cookie 的氣泡 | `crates/shell/src/storage_access_bubble.rs` | 兩個標題、`wants to use cookies on …`、`Sites on …`（帶網站）、30 天的說明、`Allow`、`Block`、`Allowed`、`Blocked` |
| 貼上的選單 | `crates/shell/src/paste_menu.rs` | `Paste` |
| 全螢幕的提示 | `crates/shell/src/fullscreen_bubble.rs` | `Press`、`Esc`、`to exit full screen` |
| 當掉的分頁 | `crates/shell/src/sad_tab.rs` | 三個標題、四個說明、`Reload` |
| 錯誤頁 | `crates/browser/src/loader.rs` | 代碼（28 種）和技術的說明 |
| 表單的提示 | `crates/dom/src/validity.rs` | 16 句；太長、太短的各帶兩個數字，自己分單數複數 |
| 沒有文字的按鈕 | `crates/dom/src/ua_shadow.rs` | `Submit`、`Reset` |
| 影音控制列 | `crates/dom/src/media_controls.rs` | `Normal`、`Fullscreen`、`Mute`、`Unmute` |

RFC 0276（同一天 merge）另外有十幾句：`… says`、`An embedded page at …`、`OK`、`Cancel`、`Open …?`、`Always allow … to open links of this type in the associated app` 等。

cookie 的氣泡把網站和 `wants to use cookies on …` 分兩行畫，等於一句話拆成兩段。中文的「example.com 想在 news.example 使用 cookie」剛好也能這樣拆，日文也可以。韓文的網站後面要接助詞，拆成兩行時第一行只有網站的名稱，沒有助詞。四種都照兩行寫；韓文讀起來順不順，要讀韓文的人看。

## 語言，量到的

同一台 Windows 11，顯示語言 `zh-TW`，清單是 `zh-Hant-TW`、`ja`，2026-12-30。

| 啟動 | `navigator.languages` | `Accept-Language` | `Intl` | 必填欄位的提示 |
| --- | --- | --- | --- | --- |
| machopo | `en-US`、`en` | `en-US,en;q=0.9` | `zh-TW` | 英文 |
| Chrome | `zh-TW`、`zh`、`en-US`、`en` | `zh-TW,zh;q=0.9,en-US;q=0.8,en;q=0.7` | `zh-TW` | 請填寫這個欄位。 |
| Chrome `--lang=zh-HK` | 和上一列一樣 | 一樣 | `zh-TW` | 一樣 |
| Chrome `--lang=ja` | `ja`、`en-US`、`en` | `ja,en-US;q=0.9,en;q=0.8` | `ja` | このフィールドを入力してください。 |
| Chrome `--lang=de` | `de-DE`、`de`、`en-US`、`en` | `de-DE,de;q=0.9,en-US;q=0.8,en;q=0.7` | `de` | Fülle dieses Feld aus. |

- Chrome 的清單不是系統的：系統的第二個是 `ja`，Chrome 沒有放。每種介面語言配一串固定的（下一節）。
- Chrome 把 `zh-HK` 當成 `zh-TW`。

同一天另外量了把介面和網頁分開的時候（headless，全新的設定檔）：

| 啟動 | `navigator.languages` | `Intl` | 必填欄位的提示 |
| --- | --- | --- | --- |
| Chrome `--lang=en-US` | `en-US`、`en` | `en-US` | 英文 |
| Chrome `--accept-lang=ja` | `ja` | `zh-TW` | 請填寫這個欄位。 |
| Chrome `--lang=en-US --accept-lang=zh-TW,zh` | `zh-TW`、`zh` | `en-US` | 英文 |

- `--lang` 一次換掉介面和告訴網頁的語言。
- `--accept-lang` 只換清單，`Intl` 和提示照介面的語言，所以 Chrome 分開設時也會各說各話。

machopo 不畫表單的提示：送出時欄位不合格，只把焦點移過去、捲進畫面。那 16 句只有讀 `validationMessage` 的網頁看得到。

## 錯誤頁，三家怎麼寫

machopo 的載入錯誤有 28 種代碼，原本每一種都只有代碼和一行技術的說明。

Chrome 159（Windows 11，headless，`--lang=en-US`，2026-12-31）：

| 開什麼 | 標題 | 說明 | 代碼 |
| --- | --- | --- | --- |
| 沒有的名稱 | This site can’t be reached | …’s server IP address could not be found. | `ERR_NAME_NOT_RESOLVED` |
| 沒有人聽的埠 | 同上 | … refused to connect. | `ERR_CONNECTION_REFUSED` |
| 不准的埠（6000）、轉到 `file:` | 同上 | The webpage at … might be temporarily down or … | `ERR_UNSAFE_PORT`、`ERR_UNSAFE_REDIRECT` |
| 一直轉址 | This page isn’t working | … redirected you too many times. | `ERR_TOO_MANY_REDIRECTS` |
| 轉到壞的網址 | 同上 | … sent an invalid response. | `ERR_INVALID_REDIRECT` |
| 沒有回應就關掉 | 同上 | … didn’t send any data. | `ERR_EMPTY_RESPONSE` |
| 不是 TLS 的伺服器 | This site can’t provide a secure connection | … sent an invalid response. | `ERR_SSL_PROTOCOL_ERROR` |
| 沒有的檔案 | Your file couldn’t be accessed | It may have been moved, edited, or deleted. | `ERR_FILE_NOT_FOUND` |

- 分頁的名稱是網站，不是代碼。
- 沒有的名稱和沒有人聽的埠另外列出可以試的事（檢查連線、proxy、防火牆），一直轉址的建議刪 cookie。
- 多半有「重新載入」；不准的埠、轉到 `file:` 和沒有的檔案沒有。
- 在 `<iframe>` 裡是另一種樣子，每一種錯誤都是：灰底、中間一個圖示。滑鼠移上去之後底色變淡，圖示下面出現說明那一句（150×80 的一直只有圖示），移開也不會收回去。沒有標題、代碼和按鈕。不讓人內嵌的網頁說的是 `refused to connect`，和沒有人聽的埠一樣（machopo 現在寫 `ERR_BLOCKED_BY_RESPONSE`，看得出不同）。
- 憑證有問題的是另一種頁面（`Your connection is not private`），有「回到安全的頁面」，藏在「進階」裡的是「還是要去」。這裡沒有開，字是從安裝檔讀的。

Firefox（讀原始碼 2026-12-31 的 `netError.ftl`、`certError.ftl`，沒有跑過）：舊的一套幾乎每種錯誤一個標題，三十多個；新的一套只有幾個語氣輕的標題，細節放在說明和「為什麼會這樣」。有「再試一次」。不讓人內嵌的網頁有自己的一句，說要在新視窗開才看得到。

Safari 不公開原始碼，只在 Apple 的討論區看到兩個標題：`Safari Can’t Find the Server` 和 `Safari Can’t Open the Page`，後者把原因寫在說明裡（「because the server … isn’t responding」）。憑證、轉址太多次的那幾頁沒有查到。

## 錯誤頁的句子

2026-12-31，每個標題下面的句子；`{$host}` 是網站的名稱。英文是原文，其他三種語言照這張表翻（在 `crates/l10n/locales/` 的 `errors.toml`）。

| 代碼 | 英文 | 繁體中文 |
| --- | --- | --- |
| **標題** | **This site can’t be reached** | **無法連上這個網站** |
| `NAME_NOT_RESOLVED` | {$host} could not be found. Check the address for typos. | 找不到 {$host}。請檢查網址有沒有打錯。 |
| `CONNECTION_REFUSED` | {$host} refused to connect. | {$host} 拒絕連線。 |
| `CONNECTION_RESET` | The connection to {$host} was interrupted. | 和 {$host} 的連線中斷了。 |
| `CONNECTION_FAILED` | {$host} can’t be reached right now. | 目前連不上 {$host}。 |
| `TIMED_OUT` | {$host} took too long to respond. | {$host} 太久沒有回應。 |
| **標題** | **This page isn’t working** | **這個網頁無法正常運作** |
| `TOO_MANY_REDIRECTS` | {$host} redirected too many times. | {$host} 重新導向太多次。 |
| `UNSAFE_REDIRECT` | {$host} redirected to an address that sites may not open. | {$host} 重新導向到網站不能開啟的網址。 |
| `INVALID_REDIRECT`、`CONTENT_DECODING_FAILED` | {$host} sent a response that can’t be read. | {$host} 傳回的內容無法讀取。 |
| **標題** | **A secure connection can’t be made** | **無法建立安全連線** |
| `SSL_PROTOCOL_ERROR` | {$host} didn’t answer as a secure site does. | {$host} 沒有照安全連線的方式回應。 |
| `CERT_AUTHORITY_INVALID` | The certificate of {$host} isn’t from an issuer your computer trusts. | {$host} 的憑證不是由電腦信任的單位簽發的。 |
| `CERT_DATE_INVALID` | The certificate of {$host} has expired or isn’t valid yet. Check that your computer’s date is right. | {$host} 的憑證過期了，或是還沒生效。請確認電腦的日期正確。 |
| `CERT_COMMON_NAME_INVALID` | The certificate is another site’s, not that of {$host}. | 憑證是別的網站的，不是 {$host} 的。 |
| `CERT_INVALID` | The certificate of {$host} isn’t valid. | {$host} 的憑證無效。 |
| **標題** | **This file can’t be opened** | **無法開啟這個檔案** |
| `FILE_NOT_FOUND` | It may have been moved, renamed or deleted. | 檔案可能被移動、改名或刪除了。 |
| `ACCESS_DENIED` | You don’t have permission to read it. | 沒有讀取這個檔案的權限。 |
| **標題** | **This page is blocked** | **這個網頁被封鎖了** |
| `BLOCKED_BY_RESPONSE` | {$host} doesn’t allow its page to be shown here. | {$host} 不允許在這裡顯示它的網頁。 |
| `BLOCKED_BY_CSP` | The page that led here doesn’t allow it. | 前一個網頁不允許連到這裡。 |
| `BLOCKED_BY_CLIENT`、`BLOCKED_BY_MIXED_CONTENT`、`BLOCKED_BY_ORB`、`UNSAFE_PORT` | It wasn’t loaded, to keep you safe. | 為了安全，沒有載入這個網頁。 |
| **標題** | **This page can’t be opened** | **無法開啟這個網頁** |
| `INVALID_URL` | The address isn’t valid. | 網址的格式不正確。 |
| `UNKNOWN_URL_SCHEME` | machopo can’t open this kind of address. | machopo 不能開啟這種網址。 |
| `CACHE_MISS`、`INSUFFICIENT_RESOURCES`、`ABORTED`、`FAILED` | Something went wrong while loading it. | 載入時發生問題。 |

六個標題、21 句。

「重新載入」不用多寫程式：在 `main` 的錯誤頁上執行 `location.reload()`，用的是失敗的網址、同一筆歷史記錄，送出的 `Sec-Fetch-Site: cross-site` 和 `Cache-Control: max-age=0` 跟 Chrome 159 按它的按鈕一樣（2026-12-31，先開沒有人聽的埠，再把伺服器打開）。

## 三家告訴網頁的語言

| | 介面是繁體中文時 | 怎麼來的 |
| --- | --- | --- |
| Chrome | `zh-TW, zh, en-US, en` | 每種介面語言一串固定的，是 `components/strings/components_locale_settings_<語言>.xtb` 的 `IDS_ACCEPT_LANGUAGES`（量到的也是，上一節）；使用者可以在設定裡改 |
| Firefox | `zh-TW, zh, en-US, en` | 每種介面語言一串固定的，寫在 `locale_service_glue` 的 `locale_service_default_accept_languages`（讀原始碼，沒有跑過）；沒有特別寫的是「語言-地區、語言」加 `en-US, en`；使用者可以改 |
| Safari | `navigator.languages` 只有第一個 | `NavigatorBase::languages` 的註解：為了隱私，刻意只給最主要的語言；`Accept-Language` 可能有好幾個（WebKit bug 262403） |

- **固定的清單**讓說同一種語言的人都一樣，不會因為系統裡加了哪些語言而認出個別的人。
- **只給第一個**再少一點：看不出「也讀英文」。但是每個人都加的 `en-US, en` 本來就不透露什麼，少了它，沒有中文版的網站不知道該給英文。WebKit bug 280666 記著 bestbuy.com 因為語言的關係登入不了，Safari 替它開了特例。
- Chrome 139（2025-08）的發佈說明寫著 `Accept-Language` 只送第一個；2026-12-30 在這台機器的 Chrome 159 用全新的設定檔量，送的還是整串，用非本機的網域名稱也一樣。沒有查到為什麼。

Chrome 的表（2026-12-30 的 `main`，52 種，不算 `en-US` 和測試用的假語言）：

- 多數是「語言-地區、語言」加 `en-US, en`：`fr` 是 `fr-FR, fr, en-US, en`。日文、阿拉伯文、波斯文沒有地區。
- 有的加上鄰近的語言：斯洛伐克文加捷克文，古吉拉特文、馬拉地文、泰盧固文加印地文，越南文加法文，立陶宛文最後加俄文和波蘭文。
- 完全不帶英文的有 8 份：簡體中文、保加利亞文、加泰隆尼亞文、捷克文、希臘文、泰文、西班牙文（`es` 和 `es-419`）。
- 英文用 `en-GB` 的有阿姆哈拉文、斯洛維尼亞文、斯瓦希里文。
- 馬來文（`ms`）的檔案是空的，用 `.grd` 裡的預設 `en-US, en`。

machopo 整張照抄，包括還沒有翻譯的語言。抄的是這台機器上 Chrome 159 安裝的 `.pak` 檔（資源編號 104），有 55 份：上面的 52 種、`en-US`，和 `af`、`ur`（跟 `ms` 一樣用預設的 `en-US, en`）。

**接近的語言用哪一列**，同一天用 `--lang` 量的（headless，全新的設定檔）：

| `--lang` | 用哪一列 |
| --- | --- |
| `en`、`en-PH`、`en-JP` | `en-US` |
| `en-AU`、`en-IN`、`en-HK`、`en-CA`、`en-001` | `en-GB` |
| `es-ES`、`es-PH` | `es` |
| `es-MX`、`es-AR`、`es-US` | `es-419` |
| `pt`、`pt-US` | `pt-BR` |
| `pt-AO`、`pt-MO` | `pt-PT` |
| `zh`、`zh-SG`、`zh-Hans-TW` | `zh-CN` |
| `zh-Hant`、`zh-MO`、`zh-Hant-CN` | `zh-TW` |
| `no`、`nn`、`tl`、`iw`、`in` | `nb`、`nb`、`fil`、`he`、`id` |
| `de-AT`、`fr-CA`、`ja-JP` | `de`、`fr`、`ja` |
| `gsw`、`sr-Latn`、`und`、`xx` | 沒有，看系統的清單的下一個 |

照 CLDR 往上一層找（`message-format` 的 `locale_fallback_candidates`）得到的都一樣，只有 `en-CA` 不同：CLDR 到 `en`，Chrome 用 `en-GB`，照 Chrome。菲律賓文（`fil`）Chrome 的 `navigator.languages` 是 `fil, fil-PH, fil`，表上的第三個是 `tl`；machopo 照表。兩家不同時照 Chrome：簡體中文 Chrome 是 `zh-CN, zh`，Firefox 是 `zh-CN, zh, zh-TW, zh-HK`；法文 Chrome 是 `fr-FR` 在前，Firefox 是 `fr` 在前。

## 誰來翻

| | 幾種語言 | 誰翻、誰審 |
| --- | --- | --- |
| Chromium | 52 | Google 內部的流程，新的字幾週後翻好放回來；外面的人可以報翻錯的地方 |
| Firefox | 桌面版 115（日文分兩份），正式版的清單 `shipped-locales` 是 104 | 每種語言一個社群，在 Pontoon 上翻、有權限的人核可；可以先用機器翻，再由人審；只有一個人在翻的新語言不收 |
| WebKit | 公開的 `Source/WebCore` 只有英文（`en.lproj`） | 其他語言不在公開的原始碼裡 |

Firefox 差的 11 種（藏文、寮文、馬拉雅拉姆文等）在 `all-locales` 裡，不在正式版的清單裡。

machopo 的字少（57 句、約 280 個英文字，加上錯誤頁），一個人一次就審得完一種語言。難的是之後每加一句，每種語言都要有人再看一次；少了那個人，新的句子就停在英文。

**草稿可以對照的**：Chromium 的翻譯都在公開的原始碼裡，每種語言一個 `.xtb`（表單的提示在 `third_party/blink/public/strings/translations/`，介面在 `chrome/app/resources/`），彈出視窗、表單的提示和當掉的分頁都有意思相近的句子。拿來對照用詞（「标签页」和「分頁」，「ポップアップ」），不整句照抄：句子不完全一樣，照抄也要另外附授權。

**翻譯的人要知道的**：韓文的助詞看前一個字的尾音，變數後面用不看尾音的（`{$origin}의`、`{$origin}에서`），避不開時寫 `을(를)`；日文的按鍵在句子最前面；簡體不是把繁體換字，用詞不同。

## Chromium 怎麼選介面的語言

`ui/base/l10n/l10n_util.cc` 的 `GetApplicationLocaleInternal`（2026-12-30 的 `main`）：先看指定的語言（設定裡選的；Linux 桌面版不看這一項），再看候選的清單（Linux 上是 `LANGUAGE`、`LC_ALL`、`LC_MESSAGES`、`LANG`）。每個候選先找一模一樣的，再找最接近的，都沒有就是 `en-US`。同一個地方也把 ICU 的預設語言設成選到的，所以 `Intl` 和介面一致。

machopo 的差別：`--lang` 在三個平台都有用，包括 Linux。

## 格式的比較

| | Fluent | MessageFormat 2 | gettext | 自己的 Rust 表 |
| --- | --- | --- | --- | --- |
| 一個檔案怎麼放 | 有 | 沒有定義，要另外選 | 有 | Rust |
| 複數、性別 | 每種語言自己分 | 每種語言自己分 | 只有複數，一句一個數字 | 自己寫 |
| 給翻譯的人的說明 | 註解 | 看用什麼檔案 | 註解 | 註解 |
| 少翻或寫錯 | 用備用的語言，不會空白 | 看實作 | 顯示原文 | 編不過 |
| Rust 的實作 | `fluent-bundle` 0.16，Firefox 用 | 四個 2026 年的 crate；ICU4X 的還在寫 | `gettext-rs`（包 C 的函式庫） | 不用 |
| 網站也能用 | `@fluent/bundle` | `messageformat` 4 | 有 | 不行 |
| 翻譯網站 | Pontoon | Pontoon 的清單上沒有 | 幾乎都有 | 沒有 |

crates.io 上 2026-12-30 看到的：`fluent-bundle` 0.16.0（2025-05-22）、`fluent-syntax` 0.12.0（同一天）、`sys-locale` 0.3.2（2024-11-01）。`fluent-rs` 的 repo 最近的 commit 是 2026-09-27。

Fluent 的文件自己寫的比較（和 ICU MessageFormat 1 比，2019 年）在它的 wiki 的「Fluent and ICU MessageFormat」，是 Fluent 的作者寫的，看的時候要記得。

## MessageFormat 2 的 Rust 套件

2026-12-30 在 crates.io 和 GitHub 上看到的。只有 `message-format` 實際編過（下面的「原型」），其他的只讀了文件。

| | `message-format` 0.2.0 | `mf2-rs` 1.0.1 | `mf2` 3.0.0 | `mf2_i18n` 0.1.0 | `fluent-bundle` 0.16.0（對照） |
| --- | --- | --- | --- | --- | --- |
| 這一版 | 2026-12-17 | 2026-12-14 | 2026-10-08 | 2026-07-14 | 2025-05-22 |
| 誰寫的 | 幾乎是一個人（`waywardmonkeys`） | 一個人，4 個 commit | 一個人，寫了 12 天，之後沒有動 | 一個人 | Mozilla |
| 別人的 crate 用它 | 沒有 | 沒有 | 沒有 | 沒有 | 164 個，含同一家的 |
| 單複數、數字的資料 | ICU4X | ICU4X | 自己帶一份 CLDR | 沒有細看 | `intl_pluralrules` |
| 什麼時候讀語法 | 建置時編成二進位 | 執行時 | 建置時編成二進位 | 建置時 | 執行時 |
| 有型別的函式 | 有，建置時產生 | 沒有 | 有，`tr!` | 沒有細看 | 沒有 |
| 標準的測試 | CI 會跑 | 自述 462 個全過 | 自述全過 | 沒有細看 | 不適用 |
| 主要給誰 | 一般的程式 | 一般的程式 | Leptos 的網頁和終端機程式 | Leptos | 一般的程式 |

- **ICU4X**（issue 3028）：2026-11 到 12 月 merge 了五步的 parser，都還是 crate 內部的，還不能排出一句話。做好之後會是最自然的選擇。
- **選 `message-format`**。作者也是 `fluent-bundle` 在 crates.io 上的擁有者之一，另外是 Vello 和 Parley 的貢獻者。缺的一句用來源語言的，單複數照找到的那個語言算；少一個變數會回錯誤，也可以改用帶佔位符的結果。
- 它的兩處 `unsafe` 都是 `from_utf8_unchecked`，讀的是載入時檢查過的資料；資料是我們自己編進執行檔的。執行時會走到的程式裡有 34 處 `expect`、`unwrap`、`unreachable!`（用 script 掃的，不含編譯器和測試），看起來都是它自己的不變式。網頁給的東西只會是變數的值（網站、`min`、`max`），不會是句子，所以碰不到語法和資料那一半。
- 風險：0.1 到 0.2 只隔三天，改了大半的 API；約 3 萬 9 千行（含測試），作者不做了我們不會想自己養。守法是只有 `l10n` 用到它：句子的語法是標準，壞掉時換 `mf2-rs` 或 ICU4X，翻譯不用重寫。

## 原型

2026-12-30，Windows 11，Rust 1.99，`message-format` 0.2.0（`std`、`icu`，不要日期、貨幣和百分比）。在 repo 外面的一個小程式，把「開始時有哪些字」的每一句（錯誤頁除外）和 RFC 0276 的，共 57 句，寫成英文和繁體中文兩份 TOML。原型沒有留下來。

| 問題 | 結果 |
| --- | --- |
| 寫得出來嗎 | 57 句都可以，包括太長、太短的兩句（兩個數字各自分單複數，四種寫法；中文一種）和全螢幕的提示（`{#key}` 標出按鍵，分成三段交出來） |
| 執行檔 | 比一個空的 Rust 程式多 814 KB；那個程式先加上 machopo 已經有的 `icu_normalizer` 時，多 699 KB。machopo 現在 168 MB |
| 一種語言 | 4 KB（六種不同內容的平均） |
| 速度（release） | 載入 0.08 到 0.13 毫秒，準備好一個語言 0.03 到 0.06 毫秒，第一句 0.01 到 0.02 毫秒；之後一般的一句 0.2 到 0.5 微秒，兩個數字的 0.9 到 1.3 微秒 |
| 少翻一句 | 那一句是英文 |
| `en-XA` | build script 裡 30 行左右，從 `en-US` 換字產生，變數和標記不動 |
| 網站 | machopo.org 已經有的 `smol-toml` 讀得懂同樣的檔案；用 npm 的 `messageformat` 排句子到第 4 段才試，也可以 |

故意寫錯，看建置說什麼：

| 寫錯的 | 建置 |
| --- | --- |
| 大括號沒關、分單複數時少了 `*`、一句寫兩次 | 失敗，說出檔案、行和位置 |
| 變數打錯、`en-US` 沒有的句子 | 失敗（我們的 build script 要自己問它） |
| 函式打錯（`:intger`） | **預設抓不到**；給它一份可以用的函式和標記的清單才會失敗 |
| 少用一個變數 | **不會說**，要自己比 |
| 程式少給一個變數、型別不對 | 編不過 |

照著改了設計的地方：

- **不用它產生的函式**（`RustMessages`）：變數照字母排，`too_long(length, max)` 兩個都是數字，寫反了也編得過；回傳的是 `Result`；型別要照變數的名稱指定。它給的資料（每一句有哪些變數）夠我們的 build script 自己產生。這一部分原型沒有做。
- **中文的資料夾和登記的名稱分開**。登記成什麼名稱，決定誰找得到：

  | 使用者的語言 | 登記成 `zh-TW`、`zh-CN` | 登記成 `zh-Hant`、`zh` |
  | --- | --- | --- |
  | `zh-TW`、`zh-Hant-TW`、`zh-CN`、`zh-Hans-CN` | 對 | 對 |
  | `zh-HK`、`zh-MO`、`zh-Hant` | 英文 | 繁體 |
  | `zh-SG`、`zh-Hans`、`zh` | 英文 | 簡體 |

  簡體登記成 `zh-Hans` 也不行，`zh-CN` 會落到英文：CLDR 裡 `zh` 本來就是簡體。資料夾照舊叫 `zh-TW` 和 `zh-CN`，由 build script 換名稱。`ja-JP`、`ko-KR` 用 `ja`、`ko`，不用換。四種語言各試了幾句，排出來的都對。
- **數字不加千分位**：`:integer` 會寫成 5,000，表單的提示現在是 5000，要加 `useGrouping=never`。`min` 和 `max` 照網頁寫的樣子，當成字傳進去。
- 標記裡的那一段帶著方向隔離字元（按鍵是 `⁨Esc⁩`），畫的時候要另外收。

**原型沒測的：ICU4X 2.4**。`message-format` 要 2.4，machopo 當時是 2.3。它的 crate 用 `~2.3.0` 互相釘住（`icu_segmenter` 2.3 要 `icu_locale_fallback` 2.3），兩個版本不能並存，要整組一起升。`icu_calendar` 是 V8 的 `Temporal`（`temporal_rs` 0.2.6）帶進來的，它只要求 2.2.1 以上，不會擋。升了之後斷行、雙向文字、正規化和 `Temporal` 的結果有沒有變，寫在 `progress.md` 的「做過的檢查」。

依賴：`Cargo.lock` 裡新的是 `message-format`、`fixed_decimal`、`icu_decimal`、`icu_decimal_data`、`icu_locale`、`icu_locale_data`、`icu_plurals`、`icu_plurals_data`，只在建置時用的 `message-format-resource-toml`，和讀系統語言的 `sys-locale`。

## 依賴

如果選 Fluent，`fluent-bundle` 0.16 帶進 9 個 `Cargo.lock` 裡還沒有的 crate：`fluent-bundle`、`fluent-langneg`、`fluent-syntax`、`intl-memoizer`、`intl_pluralrules`、`self_cell`、`type-map`、`unic-langid`、`unic-langid-impl`。

`sys-locale` 在 Windows 上呼叫 `GetUserPreferredUILanguages`，在 Linux 上讀環境變數。自己寫的話要在允許 `unsafe` 的 crate 裡多一處 FFI，不值得。

## 函式怎麼來

考慮過三種，前兩種都能讓變數寫錯時編不過：

- **自己的 build script 從 `en-US` 產生**（選的）：只要寫一個地方。哪些變數是數字寫在 build script 裡；兩個以上的變數用 struct 收，名稱對名稱。編輯器找不到函式從哪裡來，所以每個函式的文件註解放英文的原文。
- **手寫的 macro 加測試**：`messages! { popups_always_allow(origin: &str); }`，加一句要改兩個地方。選 Fluent 時要這樣做，因為執行時才讀檔案。
- **直接用字串查**（`strings.get("popups-always-allow")`）：最少的程式，打錯字要到執行時才知道。

## 漢字的字形

同一頁用 40 px 的 `sans-serif` 畫「直骨角海誤」，`lang` 分別是沒有、`zh-TW`、`zh-CN`、`ja`（2026-12-30，Windows 11）：Chrome 的 `ja` 換成日本的字形（「海」「骨」看得出來），`zh-TW` 和 `zh-CN` 也是不同的字型；machopo 四行都一樣。`text` 沒有把 `lang` 交給選備用字型的那一步。

介面自己的字也經過同一段。`fontique` 本來就能照語言挑（Windows 上是 DirectWrite，macOS 上是 Core Text，Linux 上是 fontconfig），是 `text` 每次都不說語言。2026-12-30 在語言是 `zh-TW` 的 Windows 11 上直接問 `fontique` 0.14，每種語言各開一個 process：

| 說的語言 | 漢字 | 假名 | 韓文字母 |
| --- | --- | --- | --- |
| 沒說 | Microsoft JhengHei UI | Microsoft JhengHei UI | Malgun Gothic |
| `zh-TW` | Microsoft JhengHei UI | Microsoft JhengHei UI | Malgun Gothic |
| `zh-CN` | Microsoft YaHei UI | Microsoft JhengHei UI | Malgun Gothic |
| `ja` | Yu Gothic UI | Microsoft JhengHei UI | Malgun Gothic |
| `ko` | Malgun Gothic | Microsoft JhengHei UI | Malgun Gothic |

- **日文的漢字和假名是兩種字型**：`fontique` 只有漢字看語言，假名不看。所以不靠備用字型，而是把問到的漢字字型放進介面的字型清單，假名也就用它。
- **問的先後會改變答案**：`zh-CN` 是漢字的預設，和「沒說」共用一格快取。先問「沒說」再問 `zh-CN`，得到的是 JhengHei；反過來，「沒說」得到的是 YaHei。原本打算讓介面第一件事就問，做的時候發現排任何一段字（英文也是）都會先替漢字問一次「沒說」。改用 `zh-SG` 問簡體中文：答案一樣是 YaHei（2026-12-30，Windows 11），不和「沒說」共用。
- 系統是日文時「沒說」大概就會得到日文的字型，但是 `--lang` 和系統不同時一定要說。macOS 和 Linux 沒有問過，要在那兩個平台上各看一次。

**網頁的漢字，改之前**（2026-12-30，同一台，「直骨。」不指定字型）：machopo 不管 `lang` 寫什麼，都是繁體的寫法。Chrome 照 `lang`；沒有寫時照告訴網頁的語言：`--lang=ja` 和寫了 `lang=ja` 的截圖一模一樣，`zh-CN`、`zh-TW` 也是，`en-US` 用簡體。

**Chrome 159 照語言選哪個字型**（2026-12-31，同一台，用 CDP 的 `CSS.getPlatformFontsForNode` 問）：

| 字 | 元素的語言說了 | 沒有說 |
| --- | --- | --- |
| 漢字、「。」、全形的拉丁字母 | 那一種的字型；接在拉丁字母或韓文字母後面也一樣 | 告訴網頁的語言裡第一個說了的，都沒有時是簡體 |
| 假名 | 那一種的字型 | 日文的 |
| 注音 | 那一種的字型 | 繁體的 |
| 韓文字母、泰文 | 自己的字型，不看語言 | 同左 |

哪些標籤說了是哪一種（大小寫、`_` 都可以）：

| | 標籤 |
| --- | --- |
| 日文 | `ja`、`ja-US`、`ja-CN`、`ja-Latn-JP`、`zh-Jpan`、`en-JP`、`en-Jpan`、`en-Hira`、`en-US-JP`、`en-x-jp` |
| 韓文 | `ko`、`ko-KP`、`en-KR`、`en-Kore`、`en-Hang` |
| 簡體 | `zh`、`zh-CN`、`zh-SG`、`zh-Hans`、`zh-Hans-HK`、`zh-US`、`zh-JP`、`zh-x-tw`、`wuu`、`gan`、`yue-Hans`、`en-u-nu-hans` |
| 繁體 | `zh-TW`、`zh-HK`、`zh-MO`、`zh-Hant`、`zh-Hant-CN`、`ja-Hant`、`yue`、`yue-CN`、`hak`、`nan`、`lzh`、`en-TW`、`en-HK`、`zh-Latn-TW` |
| 沒有說 | `ja-Latn`、`ko-Latn`、`zh-Latn`、`zh-Bopo`、`en-CN`、`en-SG`、`en-KP`、`en-Hani`、`vi`、`x-ja`、`jp`、`cn` |

- **`en-JP`、`en-KR`、`en-TW`、`en-HK` 排在使用者的語言後面**：瀏覽器的語言是 `ja` 時，`lang=en-TW` 的漢字是日文的寫法；是 `en-US` 時才是繁體。
- **`lang` 是會繼承的 `-webkit-locale`**：值是 `auto` 或一個字串，照寫的留著；CSS 可以設，贏過屬性；`lang=""` 是 `auto`；`font` 不會重設它；`getComputedStyle` 列得出來。SVG 的元素也有，MathML 的沒有。有 namespace 的 `xml:lang` 也算，還贏過 `lang`；machopo 沒有做。
- **一種語言的字型不一定有全部的漢字**：20,902 個基本漢字，微軟雅黑體和正黑體都有，Yu Gothic UI 有 12,709 個，Malgun Gothic 有 7,476 個。所以日文和韓文的後面還要接一個中文的。
- **`serif` 這些也照語言**：`lang=ja` 的 `serif` 是 Noto Serif JP、`sans-serif` 是 Noto Sans JP、`monospace` 是 BIZ UDGothic；`zh-CN` 是宋體、微軟雅黑體、新宋體；`ko` 都是 Malgun Gothic。`system-ui` 不照。
- **「。」接在拉丁字母後面**：UAX #24 把它算成注音（它可以是好幾種 script 的，照字母排第一個是注音），machopo 因此用了注音的字型。改成能當漢字的就當漢字，和 Chrome 的結果一樣。

## machopo.org

開始翻譯之前（2026-12-30）的樣子：Astro 7.5，`output: "static"`，GitHub Actions 部署到 GitHub Pages。版面和首頁、下載頁的字在 `src/`（`.astro` 和 `src/data/architecture.ts`），約 1100 字和 400 字；WPT 和 Benchmarks 的頁面只有外框，內容由 `public/assets/` 的 script 填。`app.js` 的數字寫死用 `en-US` 的格式。

- **連結都是相對路徑**（`basePrefix`），多一層資料夾之後每一頁都要多一個 `../`；`data/` 和 `assets/` 不分語言，還是在最上層。`metrics.py serve` 在本機開的是同一份。
- **下載頁沒有 JS 也能看**，要維持，所以翻譯寫進 HTML；`download.js` 填的幾句由頁面放在 `data-*` 屬性給它。
- **RSS** 只有英文的一份，翻譯之後也是。
- **MessageFormat 2 也能用**：npm 的 `messageformat` 4.1.0（2026-10-12，沒有依賴，照 2026-03 的 LDML 48.2），MessageFormat 工作組的人在維護。Astro 的 `file()` 本來就讀 TOML，所以可以和瀏覽器用同一種檔案。只在建置時跑，瀏覽器端不載入。瀏覽器內建的 `Intl.MessageFormat` 還在 TC39 的第 1 階段，不能指望。
- 考慮過在網頁上切換（一頁帶所有語言，用 script 換）：網址不變，但是搜尋引擎只看得到英文，沒有 JS 時不能換，每一頁也要帶所有的語言。

## 參考資料

- Fluent：https://projectfluent.org/ ，Rust 的實作 https://github.com/projectfluent/fluent-rs
- Firefox 的文件：https://source.firefox.dev/docs/l10n/overview.html 、https://source.firefox.dev/docs/l10n/fluent/tutorial.html
- Chromium：https://www.chromium.org/developers/design-documents/ui-localization/ 、https://chromium.googlesource.com/chromium/src/+/main/ui/base/l10n/l10n_util.cc
- WebKit：https://github.com/WebKit/WebKit/blob/main/Source/WebCore/en.lproj/Localizable.strings
- MessageFormat 2 定案（CLDR 47）：https://blog.unicode.org/2025/03/unicode-cldr-47-release-messageformat-2.html
- MessageFormat 2 的 Rust 套件：https://github.com/forest-rs/message-format 、https://github.com/brentlapierre/mf2-rs 、https://github.com/EvanCarroll/rust-mf2 、https://github.com/triesap/mf2_i18n
- ICU4X 的 MessageFormat 2：https://github.com/unicode-org/icu4x/issues/3028
- JavaScript 的 `messageformat`：https://github.com/messageformat/messageformat ，`Intl.MessageFormat`：https://github.com/tc39/proposal-intl-messageformat
- 誰來翻：https://www.chromium.org/developers/design-documents/ui-localization/ 、https://discourse.mozilla.org/t/about-requesting-a-new-locale-for-firefox/86515 、https://blog.mozilla.org/l10n/2023/07/20/pretranslation-in-pontoon-beta-testing-results-and-next-steps/
- Firefox 桌面版的語言：https://github.com/mozilla-firefox/firefox/blob/main/browser/locales/all-locales 、https://github.com/mozilla-firefox/firefox/blob/main/browser/locales/shipped-locales
- 三家的語言清單：Chromium 的 https://github.com/chromium/chromium/blob/main/components/strings/components_locale_settings_zh-TW.xtb ，Firefox 的 https://github.com/mozilla-firefox/firefox/blob/main/intl/locale/rust/locale_service_glue/src/lib.rs ，WebKit 的 https://github.com/WebKit/WebKit/blob/main/Source/WebCore/page/NavigatorBase.cpp 、https://bugs.webkit.org/show_bug.cgi?id=262403 、https://bugs.webkit.org/show_bug.cgi?id=280666 ，Chrome 139 的 https://developer.chrome.com/release-notes/139
- Pontoon 支援的格式：https://pontoon.mozilla.org/docs/admin/adding-new-project/
- Astro 的 i18n：https://docs.astro.build/en/guides/internationalization/

# RFC 0289 的進度：XPath

<!-- 設計理由寫在 README.md，查證寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-31
完成日期：2027-01-01（Windows 11；macOS 和 Linux 沒有跑過，見「沒有驗證的」）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a `xpath`：解析、化簡、數字和字串 | ✅ | 2026-12-31 |
| 1b `dom` 的物件、`dom_api` 的計算、三個 interface | ✅ | 2026-12-31 |
| 1c WPT、和 Chrome 對照的表、Google 地圖和 htmx | ✅ | 2026-12-31 |
| 2a WebDriver 的 `xpath` | ✅ | 2027-01-01 |
| 2b DevTools 的搜尋 | ✅ | 2027-01-01 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 解析 | 文法、優先順序、化簡、每種運算式的型別、1,000 層和多一層、亂的字串不 panic；數字和字串的規則 | `cargo test -p xpath` |
| 計算 | 902 條運算式的答案和 Chrome 159 一樣，刻意不同的列在 `DIFFERENT` | `cargo test -p dom_js --test it xpath::expressions` |
| | 提早停時走了幾個節點、1,000 層的在 main thread 的 stack 上算得完、htmx 的那一條 | `cargo test -p dom_js --test it xpath::` |
| 網頁的 API | 三個 interface、結果的成員、iterator 失效、起點、XML 文件的名稱、resolver | 同上 |
| | WPT 的 `domxpath/` 和 `dom/xpath-result-single-node-value-nullable.html` 全部通過，沒有預期失敗 | `python3 scripts/test.py wpt domxpath/ dom/xpath-result-single-node-value-nullable.html` |
| | `NodeFilter` 是別的 realm 的物件時，`TypeError` 是那個 realm 的：`dom/traversal/` 的五項從預期失敗變成通過 | `python3 scripts/test.py wpt dom/traversal/` |
| WebDriver | 從文件和從元素用 XPath 找、照文件的順序；找到屬性、文字、文件的，結果不是節點的，不合法的，前綴查不到的都是 `invalid selector` | `cargo test -p dom_api --test it webdriver::elements_are_found_by_xpath`、`cargo test -p shell --test it elements_are_found` |
| | wdspec 的四份找元素的測試：用 `xpath` 的 14 個從預期失敗變成通過，剩下的預期失敗是 `link text`、`partial link text` 和 shadow root 的 reference | `python3 scripts/test.py wdspec webdriver/tests/classic/find_element webdriver/tests/classic/find_elements webdriver/tests/classic/find_element_from_element webdriver/tests/classic/find_elements_from_element` |
| DevTools | `DOM.performSearch`：XPath 找到的接在文字之後、各一次，屬性給它的元素，不是節點和不合法的不理 | `cargo test -p shell --test it the_document_is_searched` |

## 做過的檢查

2027-01-01，Windows 11。下面沒有另外寫的，是全部做完、接到 `affccec4a`（`main`）之後的結果。

### 測試

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 12,580 個通過、0 個失敗、12 個略過 |
| clippy（`-D warnings`）、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 全過 |
| WPT 的 `domxpath/`、`dom/traversal/` 和 `dom/` 的那一份 | 2,830 項，全部符合預期 |
| WPT 的 `dom/idlharness.window.js`（不在清單裡） | XPath 的 107 項都過；沒過的 68 項是別的介面，最多的是 `XSLTProcessor` |
| wdspec 的四份找元素的測試 | 264 項，全部符合預期 |
| `test.py boundary` 和 `--explore 20`（接到最後的 `main` 之前；第 2 段多了一種 browser 送給 renderer 的 `Locator`） | 84 個情境和 20 個新的種子都照預期 |

### 實際的網站

2026-12-31，debug build，沒有硬體解碼：

- Google 地圖的 `maps/dir/Taipei+101/Taipei+Main+Station/` 直接打開，列出路線、地圖上畫出來；`maps?q=coffee+near+Taipei+101` 直接打開，列出店家。之前兩種都停在載入中。
- htmx 2.0.11 官網的「Click to Edit」範例：載得起來，點了按鈕換成表單。
- 同一個 build 的 renderer 裡，六種包法的 1,000 層都算得完（2 ms 以內），1,001 層是 `SyntaxError`，100,000 個負號是一串、不算深，也沒事。

### 速度

release build 和 Chrome 159，同一台電腦；4,000 組 `<div><p><span>…</span><a>…</a></p></div>`，一次的時間，七輪取最快的。沒有一種明顯比 Chrome 慢。只看有沒有慢一個數量級，不是正式的 benchmark。

| 運算式 | machopo | Chrome |
| --- | --- | --- |
| `//link[@as='script' and @rel='preload']`，要第一個 | 104 µs | 102 µs |
| `//div`，要第一個；要全部 | 0.5 µs；117 µs | 148 µs；120 µs |
| `//div[@class='c7']` | 274 µs | 470 µs |
| `//span[text()='text 3999']` | 299 µs | 449 µs |
| `//*[contains(text(),'text 20')]` | 1.0 ms | 1.0 ms |
| `//div//span`、`//span/ancestor::div` | 0.66 ms、0.42 ms | 6.0 ms、5.4 ms |
| `/html/body/div[5]/p/a`，要第一個 | 1 µs | 390 µs |
| htmx 的那一條 | 1.2 ms | 1.2 ms |
| `//span/following::a[1]` | 1.0 ms | 1.19 秒 |

### Mutation test

134 個，最後都抓得到；一個弄壞了也一樣的，把那段程式拿掉了。約四分之一是 debug build 的交叉比對先發現的，還沒走到測試的比較。

- `xpath` 的 38 個：優先順序、結合的方向、負號、深度的上限、`*` 和 `and` 是名稱還是運算子、位置和總數有沒有看出來、數字和字串的每一條規則。第一輪漏了兩個（`//a[2 = position()]` 和 `//a[last() = 2]` 被化簡成 `descendant::a`），補了測試。
- `dom`、`dom_api`、`dom_js` 的 85 個：順序和重複的判斷、每一種軸、名稱的規則、比較、每個函式、型別不合、iterator 失效的四個地方、resolver。第一輪漏了五個。四個是少測，補了運算式：巢狀的節點再往下走兩步（`/html/body/*//*/*`、`//*/*//*`）、兩邊都是節點的 `!=`、左邊沒有節點時右邊的錯。第五個是多餘的程式（沒有 resolver 時提早丟錯，後面那段本來就會丟同一個錯），拿掉了。
- WebDriver 和 DevTools 的 11 個：屬性和不是元素的也算找到、一律從文件找、不照文件的順序、不是節點和前綴查不到的當成沒找到、`xpath` 不是一種方式或被當成 selector、搜尋沒有 XPath、排在文字前面、不管屬性。

後兩組的 crate 改一次要編兩分鐘以上，所以把全部的 mutant 一次編進去，用環境變數一次打開一個。變數的名稱要是 `MACHOPO_` 開頭：sandbox 只把這種給 renderer，別的名稱會讓 renderer 裡的 mutant 沒有打開，看起來像沒抓到。

### 做的時候改掉的

- iterator 原本用 `Cx::tree_version` 判斷失效。在 Chrome 裡量過之後發現改別的文件、`template.content`、選取範圍都不該算，改成每份文件自己數。
- WPT 的 `resolver-callback-interface-cross-realm.tentative.html` 要「不能呼叫」的 `TypeError` 是 callback 的 realm 的，所以呼叫前先進入它的 realm；`NodeFilter` 用同一段，一起對了。

### 沒有驗證的

- **macOS 和 Linux 都沒有編過、跑過。** 沒有平台專屬的程式。

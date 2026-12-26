# RFC 0269 的進度：有 `:has()` 時只重算受影響的元素

<!-- 設計理由寫在 README.md，支撐決定的查證和量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-26

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 過濾：和 `:has()` 無關的改動不再整份重算 | ✅ | 2026-12-26 |
| 2 往上找：有關的改動只重算受影響的元素 | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 有關的改動整份重算，無關的只重算自己：名稱、屬性的值、compound 的其他名稱、進出的節點、位置、`:empty`、狀態、祖先的 `lang` 和 `dir` | `cargo test -p style --test it has::` |
| shadow tree 的 `:has()` 不拖累外面的文件；`:host(:has(…))`、`:has(:host(…))` 看對的那棵樹 | 同上 |
| shadow tree 的 `:has()` 的樣式表拿掉、或 media 不符合之後就不算數，文件又能平行重算 | `cargo test -p style --test it parallel::` |
| 不管怎麼改，結果和新的 engine 從頭算的一樣：600 組隨機的 `:has()` 規則各做 30 步隨機的 DOM 改動，四分之一在 shadow tree 裡 | `cargo test -p style --test it has::any_change_styles_what_a_new_engine_does` |
| 沒有重算的元素，重新算一次還是一樣 | debug build 每次重算之後都檢查（`check_not_restyled`），所有開網頁的測試都會踩到 |
| WPT 的 `:has()` | `python3 scripts/test.py wpt css/selectors`（`tests/wpt/include.txt` 的「`:has()`」一節） |
| 速度 | 沒有自動測試，數字在「做過的檢查」 |

## 做過的檢查

2026-12-26，Windows 11，i9-13900K、RX 7900 XTX。

### 速度

`perf` build，改之前是 `4c24add1`，同一天用同樣的方法量（`details.md` 的「實測」）。

| 切換一個沒有規則用到的 class，再讀 style | 改之前 | 第 1 段 |
| --- | --- | --- |
| Stack Overflow | 74.9 ms | 0.1 ms |
| The Verge | 44 ms | 0 ms |
| GitHub 的 repo 首頁 | 23.8 ms | 0 ms |
| apple.com | 15.7 ms | 0 ms |
| MDN 的 `:has` | 13.3 ms | 0 ms |
| YouTube 的影片頁 | 10.2 ms | 0 ms |
| web.dev | 7.4 ms | 0 ms |
| Wikipedia 的條目 | 6.2 ms | 0 ms |

紐約時報會出現機器人驗證，沒有再量。

| YouTube | 改之前 | 第 1 段 | Chrome |
| --- | --- | --- | --- |
| 在選單裡換畫質，到舊的影片拿掉 | 660 ms | 31、29、24 ms | 21 ms |
| 到新的開始播 | 777 ms | 39、38、33 ms（這三次不用跳位置，見下） | 97 ms |
| 載入的前 5 秒，main thread 忙 | 2,885、2,880 ms | 1,879、2,063 ms | 沒量 |
| 其中 `Document::UpdateStyle` | 1,249、1,229 ms | 433、476 ms | 沒量 |

- 換畫質時，新的影片有時要先跳回原來的位置，要多約 70 ms，和 `:has()` 無關：把 `:has()` 規則都刪掉時是 20 和 91 ms。最後的程式這三次剛好都沒有跳，所以「開始播」不能直接和 Chrome 比。
- 換畫質剩下最大的一次是 13 ms：關選單時把焦點移回按鈕，和 `:has(:focus-visible)`、`:has(#masthead-container:focus-within)` 有關，還是整份重算。第 2 段會縮小它。

| 小頁面，4,404 個元素 | 改之前 | 第 1 段 |
| --- | --- | --- |
| 沒有 `:has()` | 0.1 ms | 0.1 ms |
| 什麼都不符合的 `:has()` | 1.7 ms | 0.1 ms |
| `.card:has(.on)`，切換 `on` | 1.8 ms | 1.8 ms（第 2 段） |
| 同一條，切換別的 class | 1.8 ms | 0.1 ms |
| `:has()` 只在一棵 shadow tree 裡 | 2.5 ms | 0.1 ms |
| 拿掉那份樣式表，或拿掉整個 host | 2.5 ms | 0.1 ms |

### 測試

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 10,516 個通過、0 個失敗、11 個照設計跳過 |
| 之後只改了註解和一個測試的寫法，再跑 `cargo test -p style -p dom --test it` | 707 個和 523 個都過 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項 | 都過 |
| `test.py wpt --all`，`css/selectors/` 底下檔名有 `has` 的 101 份 | 85 份全過；沒過的 16 份和改之前一樣（`details.md` 的「WPT」），`has-complexity.html` 還是逾時 |
| `test.py wpt css/selectors`（清單裡的，多收了 76 份 `:has()` 的） | 沒有非預期的失敗。3 項非預期的通過：`user-valid.html`、`user-invalid.html`、`valid-invalid-form-fieldset.html` 各一項，改之前的 build 也通過，和這份無關，預期檔沒有動 |
| `test.py wpt css/css-scoping html/semantics/selectors` | 都照預期 |
| `test.py reftest tests/reftests/invalidation` | 8 個都過 |

### mutation test

80 條，全部抓到。`dom` 的 `has_arguments.rs`、`style.rs`、`directionality.rs`，和 `style` 的 `has_arguments.rs`、`lib.rs`、`rule_index.rs`、`shadow_sheets.rs`：拿掉每一種過濾、每一種位置、每一個通知的地方，和屬性的值怎麼比。

第一次漏了 12 條，補了測試之後都抓到：`:not()` 裡的當成會進出、`:not()` 裡左邊的 compound 不算進出、每個 `:is()` 清單都算、`:first-child` 和 `:last-child` 看太遠、`:nth-child(… of …)` 的兄弟、剛拿掉的屬性、離開的元素的狀態、文字節點的位置、旁邊的文字、只有問到才算的狀態（radio 的 `:indeterminate`、fieldset 的 `:invalid`），和用 `el.style` 改的 `style` 也去比值。

### 找到的問題

都是新的檢查抓到的，都修好了：

- 祖先的 `dir` 改了，方向跟著變的元素沒有通知 `:has(:dir(…))`（隨機測試）。
- `:has()` 的括號裡有 `:host(.a)` 時，host 的 class 改了沒有算有關（WPT 的 `host-pseudo-class-in-has.html` 踩到 debug build 的檢查）。
- 只比屬性的名稱時，MDN 還是每次整份重算、YouTube 換畫質還要 132 ms（重量速度時看到）。改成連值一起比（README 的第 2 條）。

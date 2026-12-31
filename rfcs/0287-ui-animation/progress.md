# RFC 0287 的進度：介面的動畫

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-31

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 底座，和側邊欄分頁的 `×` | ✅ | 2026-12-31（macOS；Windows 和 Linux 還沒驗證，見「做過的檢查」） |
| 2 進場和退場：氣泡、全螢幕提示、浮出的側邊欄 | ✅ | 2026-12-31（macOS；Windows 和 Linux 還沒驗證，見「做過的檢查」） |
| 3 分頁：橫式的分頁列、側邊欄的列 | ✅ | 2026-12-31（macOS；Windows 和 Linux 還沒驗證，見「做過的檢查」） |
| 4 收合和展開側邊欄 | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 彈簧：從靜止開始不超過目標、停在目標上、中途換目標時位置和速度連續、60 和 120 Hz 一樣、時間倒退和隔很久 | `cargo test -p ui animation` |
| 樹：有東西在動才要下一格，第一格就開始動，每格只動一次，停了就不再要；拿掉的 view 不再等；大小變了直接到結尾；三種模式 | `cargo test -p ui` |
| 側邊欄分頁的 `×` 馬上出現、慢慢淡出，標題等它淡完才拿回寬度；目前的分頁換人時也一樣 | `cargo test -p shell --lib sidebar_tests` |
| 整條路：`BeginFrame` 的時間決定淡到哪裡，一格不重新描述介面，淡完就不再要 `BeginFrame`；拖側邊欄的邊時直接到結尾 | `cargo test -p shell --test it browser_view::a_close_button` |
| 自動化預設沒有動畫，`Machopo.setUiAnimations` 和情境的 `ui-animations=on` 才打開 | `cargo test -p shell --test it windowless::a_driver_says`，`cargo test -p shell --lib automation`，`cargo test -p shell --lib scenario`，`cargo test -p protocol --test it automation` |
| 打開動畫時最後的樣子 | `python3 scripts/test.py scenarios ui-animations` |
| 系統的「減少動態效果」換成哪種模式 | `cargo test -p shell --lib animation_settings` |
| 會彈的彈簧：衝過頭一次、多少、什麼時候，60 和 120 Hz 一樣，中途換成別的動作接得上 | `cargo test -p ui animation::tests::one_that_bounces` |
| layer 的進場和退場：裡面不重畫，退場時留著最後的樣子到走完，點不到，點到的是畫在那裡的，走到一半接回來，三種模式，大小變了直接到位，只換 layer 的不算 | `cargo test -p ui tests::` |
| 縮放中的 layer 不重新 raster，停下來才照當時的大小 | `cargo test -p compositor --lib whose_scale_will_change` |
| 換位置的 view：從畫在那裡的地方走過去，不重錄、不重新排版，中途又換接得上；第一次出現、換父 view、大小變了、減少動態效果時直接到位；清單捲回來時接得上；只有加進本來就在的清單才收到 `on_added` | `cargo test -p ui tests::` |
| 橫式的分頁列：開、關、連開、連關、開到一半就關、改大小；點到的是畫在那裡的；用滑鼠關掉後寬度留到指標離開；減少動態效果時直接到位 | `cargo test -p shell --lib tab_strip` |
| 側邊欄的列：新的在原地淡入、其他讓開，關掉的馬上不見、下面的補上，側邊欄剛出現時都直接在那裡 | `cargo test -p shell --lib sidebar_tests` |
| 視窗裡：分頁滑過去、滑到不動的指標底下時亮起來，下一個關閉按鈕來到指標底下可以接著按；走完就不再要 `BeginFrame` | `cargo test -p shell --test it -- browser_view::tabs_slide browser_view::a_tab_s_row` |
| 打開動畫時開分頁、連關、改視窗大小，點到的都對 | `python3 scripts/test.py scenarios ui-animations-tabs` |
| 視窗裡：側邊欄滑進滑出、滑到滑鼠底下時那一列亮起來；氣泡從圖示長出來、多大一點再縮回來、關掉時在原地淡出、點到的是後面的網頁；全螢幕提示淡入淡出；走完就不再要 `BeginFrame` | `cargo test -p shell --test it -- the_sidebar_slides a_bubble_grows the_fullscreen_hint_fades` |
| 打開動畫時，等東西到了滑鼠底下再按 | `python3 scripts/test.py scenarios ui-animations-panels` |

## 做過的檢查

### 第 1 段（2026-12-31，macOS 26.7，Apple M4）

**mutation test**：`mutants-1.toml` 的 38 條全部抓到，其中一條（一格的時間和間隔對調）讓動畫停不下來，是逾時抓到的。第一次跑時「夠近就停，不管多快」沒抓到，補了一個測試：從目標旁邊很快地穿過去時不能停。

**寫測試時改的**：拖側邊欄的邊時，跳到結尾從套用新寬度的那一格移到開始拖的時候，不用等下一格。

**整個階段**：`cargo test --workspace` 88 個執行檔、11990 個測試通過，0 個失敗；`cargo fmt --check`、clippy（`-D warnings`）、`sanity.py` 的 `deps`、`spans`、`boundary`、`tla`、`unsafe`、`tests`、`numerics`、`docs` 和 `protocol_overview.py --check` 都過。沒有視窗的情境跑了和介面有關的 33 個（側邊欄、分頁、氣泡、對話框、全螢幕），0 個失敗。

**真的視窗**：`test.py scenarios --window` 136 個情境和 automation pipe 的測試都過，0 個失敗（`caret` 照例不在視窗裡跑）；239 張截圖看過，介面沒有停在動畫的一半。

**用手看**：在 60 Hz 的螢幕上用側邊欄開幾個分頁，滑鼠在分頁之間移動、點別的分頁再移到網頁上，`×` 馬上出現、慢慢淡出，看起來正常。

**沒有驗證的**：

- Windows 和 Linux 讀系統設定的程式沒有在那裡編過、跑過。Windows 的只和 `windows` crate 的原始碼比過函式的樣子。Linux 的在 macOS 上用一個暫時的專案編過 D-Bus 的部分，也跑過兩個設定的值怎麼看的測試，但沒有真的問過桌面。
- 在視窗裡切換 macOS 的「減少動態效果」：這一段只有淡出，兩種模式看起來一樣，留給第 2 段（看過了）。

### 第 2 段（2026-12-31，macOS 26.7，Apple M4）

**mutation test**：`mutants-2.toml` 的 34 條全部抓到。第一次跑時有兩條沒抓到：

- view 在進場的途中換了位置，縮放的中心還留在舊的地方：補了一個測試。
- 側邊欄的位移沒有對齊到整數的 physical px：compositor 本來就會把只移動的 layer 對齊，`BrowserView` 自己再對齊一次是多餘的，拿掉了；側邊欄的邊每格都一樣清楚留在測試裡。

**看過的畫面**：2x 的視窗裡，氣泡長大和淡出的每一格都讀回來看過：字清楚，tile 之間沒有縫，從圖示長出來，和裡面的清單一起淡。

**途中顯示卡重開**：氣泡淡到一半時失去 GPU，下一格照當時的透明度重新畫出來，再接著淡完（在 `a_bubble_grows` 的測試裡）。

**整個階段**：`cargo test --workspace` 88 個執行檔、12005 個測試通過，1 個失敗（下一條，和這一段無關，修好了）；`cargo fmt --check`、clippy（`-D warnings`）、`sanity.py` 的 `deps`、`spans`、`boundary`、`tla`、`unsafe`、`tests`、`numerics`、`docs` 和 `protocol_overview.py --check` 都過。沒有視窗的情境跑了和介面有關的 20 個（兩種快捷鍵共 38 次），都過。

**接到有 RFC 0282 的 `main` 之後**（`ab106af1c`，2026-12-31）：只有 `rfcs/README.md` 的索引要手動合併。`cargo test --workspace` 88 個執行檔、12138 個測試通過，0 個失敗；clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` 和上面那 20 個沒有視窗的情境都過。真的視窗的情境到第 3 段才重跑。

**順便修好的不穩定測試**：`bindings` 的 `cpu_profiles::idle_and_busy_out_of_script`。它要求 100 ms 裡至少取到 30 個樣本，整套一起跑時取樣的執行緒搶不到時間，只取到 25 個；順序是對的。改成只看順序，不看有幾個。用背景優先權跑（只排在效能低的核心），舊的 768 次全部失敗，新的 768 次都過；`set_idle` 的兩邊各弄壞一次，新的都抓得到。

**真的視窗**：`test.py scenarios --window` 137 個情境和 automation pipe 的測試都過，0 個失敗（`caret` 照例不在視窗裡跑）；241 張截圖看過。其中 `ui-animations-panels` 的氣泡只拍到剛開始長的樣子：滑鼠第一次移到網頁上時網頁還沒說它的游標，等待太早就過了。改成先等到網頁的游標再開氣泡，視窗裡和沒有視窗的共跑四次，拍到的都是完整的氣泡。

**用手看**：氣泡從圖示長出來和淡出、側邊欄滑出來和滑回去、全螢幕的提示淡入淡出，在視窗裡看起來都正常。在系統設定裡打開 macOS 的「減少動態效果」，回到視窗之後側邊欄馬上在、馬上不見，氣泡在原地淡入。

**沒有驗證的**：Windows 和 Linux。

### 第 3 段（2026-12-31，macOS 26.7，Apple M4）

**mutation test**：`mutants-3.toml` 的 54 條全部抓到。第一次跑的 56 條有四條沒抓到：

- 視窗改了大小之後，不動的滑鼠底下換了一個分頁，該亮的沒有跟著換；按了關閉但分頁沒關成（網頁先問了）、之後用鍵盤關掉它，寬度還是留著：各補了測試。
- 剛滑進來的窄分頁把圓角縮小、相鄰的分頁差一點點誤差時不裁：都是多餘的（`RRectF` 本來就會縮，多裁那一點看不出來），程式拿掉了，這兩條也跟著拿掉。

**看過的畫面**：2x 的視窗裡，開分頁、關中間的分頁、滑鼠離開後變寬的每一格都讀回來看過。發現並修好一個問題：標題的淡出原本是八塊長方形拼的，分頁停在兩個像素之間時，尾端會閃出一小截沒蓋到的字。改成一個漸層，側邊欄的也一起改。

**每格花多久**：release，2x，開 7 個分頁再關 4 個，看 trace 的 `BrowserView::AnimateUi`（推進動畫、畫、raster、送出）。目標是 4 ms 以內，120 Hz 的一格是 8.3 ms。

| 版面 | 中位數 | 95% | 最慢 |
| --- | --- | --- | --- |
| 橫式，寬 1440，8 個分頁，真的視窗 | 2.1 ms | 4.0 ms | 4.2 ms |
| 同上，沒有視窗 | 2.7 ms | 3.6 ms | 4.8 ms |
| 橫式，寬 2560，20 個分頁（開 19 個、關 10 個），沒有視窗 | 3.6 ms | 5.3 ms | 6.3 ms |
| 側邊欄，寬 1440，8 個分頁，真的視窗 | 1.5 ms | 2.8 ms | 3.5 ms |
| 同上，沒有視窗 | 1.1 ms | 2.6 ms | 3.4 ms |

幾乎都是重新 raster 分頁列碰到的 tile（寬 1440 時一格 12 個），推進動畫和重錄標題約 0.1 ms，所以標題的排版不用快取。很寬的視窗會超過目標，但還在 120 Hz 的一格以內。

**整個階段**：`cargo test --workspace` 88 個執行檔、12164 個測試通過，0 個失敗；`cargo fmt --check`、clippy（`-D warnings`）、`sanity.py` 的 `deps`、`spans`、`boundary`、`tla`、`unsafe`、`tests`、`numerics`、`docs` 和 `protocol_overview.py --check` 都過。沒有視窗的情境跑了和介面有關的 20 個（兩種快捷鍵共 38 次），都過。

**真的視窗**：`test.py scenarios --window` 137 個情境和 automation pipe 的測試通過，1 個失敗（下一條；`caret` 照例不在視窗裡跑）。242 張截圖看過，介面沒有停在動畫的一半。這也補上了第 2 段接到新的 `main` 之後沒有重跑的那一次。

**原因還沒找到的失敗**：真的視窗裡的 `fullscreen` 失敗過一次。按 Esc 離開全螢幕之後馬上再按進入，10 秒內沒有進去。之後單獨跑 13 次、用暫時的情境連續進出 12 輪都過，重現不了。這個情境沒有打開介面的動畫，這一段也沒有動全螢幕的程式。猜是那一下點擊落在視窗還在變回原本大小的時候，或當時有人動了滑鼠，都沒有證實。

**用手看**：在視窗裡連開分頁、滑鼠不動連關幾個、移開後變寬、用鍵盤關，再換到側邊欄開和關，看起來都正常。

**沒有驗證的**：Windows 和 Linux。

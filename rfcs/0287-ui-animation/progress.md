# RFC 0287 的進度：介面的動畫

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-31

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 底座，和側邊欄分頁的 `×` | ✅ | 2026-12-31（macOS；Windows 和 Linux 還沒驗證，見「做過的檢查」） |
| 2 進場和退場：氣泡、全螢幕提示、浮出的側邊欄 | ✅ | 2026-12-31（macOS；Windows 和 Linux 還沒驗證，見「做過的檢查」） |
| 3 分頁 | 還沒開始 | |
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

**接到有 RFC 0282 的 `main` 之後**（`ab106af1c`，2026-12-31）：只有 `rfcs/README.md` 的索引要手動合併。`cargo test --workspace` 88 個執行檔、12138 個測試通過，0 個失敗；clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` 和上面那 20 個沒有視窗的情境都過。真的視窗的情境沒有在這之後重跑。

**順便修好的不穩定測試**：`bindings` 的 `cpu_profiles::idle_and_busy_out_of_script`。它要求 100 ms 裡至少取到 30 個樣本，整套一起跑時取樣的執行緒搶不到時間，只取到 25 個；順序是對的。改成只看順序，不看有幾個。用背景優先權跑（只排在效能低的核心），舊的 768 次全部失敗，新的 768 次都過；`set_idle` 的兩邊各弄壞一次，新的都抓得到。

**真的視窗**：`test.py scenarios --window` 137 個情境和 automation pipe 的測試都過，0 個失敗（`caret` 照例不在視窗裡跑）；241 張截圖看過。其中 `ui-animations-panels` 的氣泡只拍到剛開始長的樣子：滑鼠第一次移到網頁上時網頁還沒說它的游標，等待太早就過了。改成先等到網頁的游標再開氣泡，視窗裡和沒有視窗的共跑四次，拍到的都是完整的氣泡。

**用手看**：氣泡從圖示長出來和淡出、側邊欄滑出來和滑回去、全螢幕的提示淡入淡出，在視窗裡看起來都正常。在系統設定裡打開 macOS 的「減少動態效果」，回到視窗之後側邊欄馬上在、馬上不見，氣泡在原地淡入。

**沒有驗證的**：Windows 和 Linux。

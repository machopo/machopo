# RFC 0287 的進度：介面的動畫

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-31

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 底座，和側邊欄分頁的 `×` | ✅ | 2026-12-31（macOS；Windows 和 Linux 還沒驗證，見「做過的檢查」） |
| 2 進場和退場 | 還沒開始 | |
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

## 做過的檢查

### 第 1 段（2026-12-31，macOS 26.7，Apple M4）

**mutation test**：`mutants-1.toml` 的 38 條全部抓到，其中一條（一格的時間和間隔對調）讓動畫停不下來，是逾時抓到的。第一次跑時「夠近就停，不管多快」沒抓到，補了一個測試：從目標旁邊很快地穿過去時不能停。

**寫測試時改的**：拖側邊欄的邊時，跳到結尾從套用新寬度的那一格移到開始拖的時候，不用等下一格。

**整個階段**：`cargo test --workspace` 88 個執行檔、11990 個測試通過，0 個失敗；`cargo fmt --check`、clippy（`-D warnings`）、`sanity.py` 的 `deps`、`spans`、`boundary`、`tla`、`unsafe`、`tests`、`numerics`、`docs` 和 `protocol_overview.py --check` 都過。沒有視窗的情境跑了和介面有關的 33 個（側邊欄、分頁、氣泡、對話框、全螢幕），0 個失敗。

**真的視窗**：`test.py scenarios --window` 136 個情境和 automation pipe 的測試都過，0 個失敗（`caret` 照例不在視窗裡跑）；239 張截圖看過，介面沒有停在動畫的一半。

**用手看**：在 60 Hz 的螢幕上用側邊欄開幾個分頁，滑鼠在分頁之間移動、點別的分頁再移到網頁上，`×` 馬上出現、慢慢淡出，看起來正常。

**沒有驗證的**：

- Windows 和 Linux 讀系統設定的程式沒有在那裡編過、跑過。Windows 的只和 `windows` crate 的原始碼比過函式的樣子。Linux 的在 macOS 上用一個暫時的專案編過 D-Bus 的部分，也跑過兩個設定的值怎麼看的測試，但沒有真的問過桌面。
- 在視窗裡切換 macOS 的「減少動態效果」：這一段只有淡出，兩種模式看起來一樣，要等第 2 段有會移動的東西才看得出來。

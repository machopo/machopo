# RFC 0281 的進度：權限、剪貼簿和常被直接呼叫的小 API

<!-- 設計理由寫在 README.md，查證寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-29
完成日期：2026-12-29（Windows 11；macOS 和 Linux 沒有跑過，見「沒有做的」）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a ARIA 的字串 | ✅ | 2026-12-29 |
| 1b `checkVisibility()` | ✅ | 2026-12-29 |
| 1c `caretPositionFromPoint()`、`caretRangeFromPoint()` | ✅ | 2026-12-29 |
| 2a `permissions.query()` 和 `PermissionStatus` | ✅ | 2026-12-29 |
| 2b `storage-access`、`screen-wake-lock` 問 Browser，改變時發 `change` | ✅ | 2026-12-29 |
| 2c `Notification` | ✅ | 2026-12-29 |
| 2d `Machopo.setPermission` 和 WebDriver 的 Set Permission | ✅ | 2026-12-29 |
| 3a `navigator.storage`，從 renderer 問到 Browser | ✅ | 2026-12-29 |
| 3b IndexedDB 用了多少、磁碟多大 | ✅ | 2026-12-29 |
| 3c 磁碟滿了是 `QuotaExceededError`，整個 transaction 中止 | ✅ | 2026-12-29 |
| 3d 資料庫關掉時縮檔 | ✅ | 2026-12-29 |
| 4a `writeText()`、`readText()` 和 Browser 的檢查 | ✅ | 2026-12-29 |
| 4b 「Paste」選單，和誰寫了剪貼簿 | ✅ | 2026-12-29 |
| 4c `clipboard-read`、`clipboard-write` 的 `query()` 和 Set Permission | ✅ | 2026-12-29 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| ARIA | `role` 和 43 個字串，每個名字對到自己的屬性；`null`、`undefined` 拿掉屬性；不檢查值 | `cargo test -p dom_js --test it html_elements::aria` |
| `checkVisibility()` | 32 個元素乘 6 種選項，和 Chrome 159 一樣 | `cargo test -p shell --test it geometry::check_visibility` |
| | 只更新 style，不排版 | `cargo test -p dom_api --test it geometry::whether_an_element` |
| 游標的位置 | 60 幾個點，和 Chrome 159 一樣：文字、控制項、圖片和影片、iframe、shadow tree、空白、視窗外、整頁是空的 | `cargo test -p shell --test it geometry::caret_positions` |
| | 不管 `user-select`，float 和 `position: absolute` 的盒子最後才看；兩段中間、圖片上下 | `cargo test -p layout --test it caret::` |
| `query()` | 收和不收的名字、錯誤、讀 descriptor 的順序，和 Chrome 159 一樣；沒有的功能是 `denied`；window、iframe、worker、非 secure context 各自的狀態 | `cargo test -p dom_js --test it permissions::` |
| | 有 `change` 的 listener 的 `PermissionStatus` 不會被回收，拿掉就會 | 同上 |
| 改變 | Browser 只通知網站（或 origin）相符的 frame；拒絕看起來是 `prompt`；不存在的 frame 來問，它的 renderer 被結束 | `cargo test -p browser --test it permissions::` |
| | 使用者在氣泡裡允許、封鎖、再允許，頁面每次都收到 `change` | `python3 scripts/test.py scenarios storage-access` |
| | 自動化設的到得了每個分頁，`reset` 之後恢復 | `cargo test -p shell --test it automation_pipe::set_permission` |
| wake lock | 設成 `denied` 時 `wakeLock.request()` 以 `NotAllowedError` 拒絕 | `cargo test -p dom_js --test it permissions::a_wake_lock` |
| `Notification` | 一律 `denied`；`new Notification()` 給出物件，晚一個 task 發 `error`；值和錯誤和 Chrome 159 一樣 | `cargo test -p dom_js --test it notifications::` |
| `navigator.storage` | window 和 worker 有什麼、opaque origin 和問不到時的錯誤，和 Chrome 159 一樣；兩個 `estimate()` 照編號各自回答 | `cargo test -p dom_js --test it storage_manager::` |
| | 頁面、worker、shared worker 看到剛存進去的，別的 origin 看不到 | `cargo test -p shell --test it indexed_db::an_estimate` |
| | `StorageKey` 是 Browser 查的：不存在的 loader、不是那個 worker 的 loader，renderer 被結束；已經結束的 worker 只是失敗 | `cargo test -p browser --lib an_estimate_is_of` |
| | 同一個 origin 在別的網站底下分開算；刪掉資料馬上變小；沒開的資料庫不打開 | `cargo test -p indexed_db --test it usage::` |
| | 磁碟不到、剛好、超過 10 GiB 和不知道多大時的 `quota` | `cargo test -p browser --lib storage_quota::` |
| 磁碟滿了 | 寫入、升級、開新的資料庫時滿了，都沒有留下一半；還讀得到，放得下的照樣寫得進去 | `cargo test -p indexed_db --test it disk_full::` |
| 縮檔 | 檔案變小、內容和 blob 都在；縮到一半要開、要刪、要清掉網站、要結束；頁面拿著 blob 時不縮；當機留下的清掉 | `cargo test -p indexed_db shrink` |
| 剪貼簿：renderer | 只有 secure context 的 window 有；沒有焦點、policy 不准、太長時的錯誤和 Chrome 159 一樣，都不問 Browser；回答照編號對到 promise | `cargo test -p dom_js --test it navigator_clipboard::` |
| 剪貼簿：Browser | **偽造的 renderer 訊息**：使用者沒有按過、分頁沒有焦點或沒有顯示、別的 frame 有焦點、policy 不准、不是 secure context 時都拒絕；不存在的 frame、不是 UTF-8 的內容，renderer 被結束 | `cargo test -p browser --test it clipboard::` |
| | 按過之後算多久，哪些輸入算；同一份文件的 8 個 `readText()` 共用一個回答，別的文件的拒絕；文件或 frame 不在了、分頁切走、失去焦點就結束 | 同上，和 `cargo test -p browser --lib what_the_user_does` |
| 誰寫了剪貼簿 | 同源而且沒有換過才直接給；有計數時不讀別的程式的內容，沒有計數時比雜湊；opaque origin 不算 | `cargo test -p browser --lib clipboard::` |
| 「Paste」 | 灰色的時間、這段時間內按了重新計時、只有按下和放開都在它上面才算、鍵盤 | `cargo test -p shell --lib paste_menu::` |
| | 選它之前不讀系統剪貼簿；`Esc`、點別的地方、捲動、換大小、切分頁、`<select>` 的清單都算不給；鍵盤觸發的在按鈕下面；寫不進去、系統不准讀時的錯誤 | `cargo test -p shell --test it navigator_clipboard::` |
| | 頁面讀自己寫的不問；讀別的網站的，點 Paste、按 `Esc`、點別的地方、切分頁；跨源 iframe 有沒有 `allow` | `python3 scripts/test.py scenarios clipboard` |

## 做過的檢查

2026-12-29，Windows 11，i9-13900K、RX 7900 XTX。

### 測試

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 10,914 條全過，12 條略過（rebase 到最新的 `main` 之後跑的） |
| clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 全過 |
| `test.py boundary`，再加 `--explore 20` | 84 個情境和 20 個新的 seed，都和預期一樣（第 2 到 4 段各跑一次） |
| `test.py browser fuzz --side-by-side` | 五個 fuzzer 各 5 分鐘，沒有找到錯（第 3、4 段各跑一次） |
| `test.py scenarios --window`，130 份 | 除了 `media-source` 都過；新的 `clipboard` 的選單，位置和樣子看過截圖 |
| 量測工具自己的測試（`speedometer`、`blink_perf`、`raster`、`census`、`ipc`） | 全過；要 Chrome for Testing 的跳過，這台機器沒有下載 |

和這份無關、沒有改的：

- **`media-source` 的情境**：在這台機器的真視窗裡每次都停在同一行，時間停在 0.9 秒，它等的是 1.0。`main`（`d0b4e6ab`）也一樣。沒有視窗時偶爾停在別的地方，兩邊各試 16 次都是 1 次。原因沒有查。
- **偶爾失敗的測試**：
  - `media_platform` 的 `h264::memory_is_used_again`：要求解碼器只輪流用兩塊記憶體，偶爾會用到三塊；單獨跑 40 次也有 1 次。原因沒有查。
  - `dom` 的 `tasks::a_task_of_each_kind_is_due`：要求剛排進去的工作「1 ms 前還沒到期」，機器忙時排進去到檢查之間就超過 1 ms。單獨跑 200 次都過。
  - `media` 的 `chunks::it_may_go_on_as_its_speaker_comes_to_the_end`（假設解碼的執行緒已經做完）和 `net` 的 `reporting::clear_site_data_cookies_drops_queued_reports_for_matching_storage_key`（假設 100 ms 的計時器還沒到）：同時有 4 份在編譯時各失敗一次。單獨跑 40 次和 30 次都過。

### 和 Chrome 159 比

`shell` 的兩頁測試（`checkVisibility()`、游標的位置）和十幾個暫時的頁面同時拿給 Chrome 跑。剩下的差別都是決定好的或照規範的，寫在 `docs/limitations.md`。剪貼簿只比介面、順序和錯誤，沒有真的讀寫：會蓋掉這台機器的剪貼簿。

存 20 MB 再清空，`estimate()` 的 `usage` 各是多少（bytes）：

| | Chrome 159 | machopo |
| --- | --- | --- |
| 沒有資料庫 | 0 | 0 |
| 空的資料庫 | 742 | 61,440 |
| 存了 20 MB | 20,985,945 | 21,061,632 |
| `clear()` 之後，馬上問 | 21,097 | 61,440 |
| 刪掉資料庫 | 10,073 | 0 |

machopo 空的資料庫比較大，是因為每張表和索引至少一頁（4 KiB）。Chrome 存 300,000 個 0 時 `usage` 比內容還小，應該是壓縮過，machopo 不壓縮。

比對時找到、修好的錯：

- 游標的位置：點在 iframe 上時回的是子文件的節點，跨源的也一樣（hit test 會走進子 frame）；點在控制項旁邊時回的是值裡的位置；行內元素的 padding 上選到隔壁的圖片；沒有控制列的 `<video>` 當成有。
- 選字和游標共用找最近的字的程式，所以滑鼠選字也變了三處，都和 Chrome 一樣：兩段行內的東西中間選後面那一段；圖片下面是它後面，不管左右；上面是它前面。
- `query()`：有自己 descriptor 的名字只讀了一次 `name`；WebIDL 是兩次，因為它是繼承來的。自動化對同站的 iframe 設 `storage-access` 時略過不記，`query()` 說不出設了什麼。
- `Notification`：`icon: ""` 變成頁面自己的網址；`timestamp` 的預設值可能多 1 ms。

### WPT

| 目錄 | 結果 |
| --- | --- |
| `css/cssom/`、`css/cssom-view/`、`shadow-dom/`、`custom-elements/`、`html/dom/aria-attribute-reflection*`，1,079 份 | 沒有變差的。`caretPositionFromPoint*`（5 份）、`AriaMixin-string-attributes*`、`aria-attribute-reflection*`（加進清單）全過；`caretRangeFromPoint*` 剩 4 項，Chrome 159 和 machopo 的答案一樣；`checkVisibility.html` 剩 5 項，都是 `content-visibility` |
| `permissions/`（加進清單）、`geolocation/`、`permissions-policy/` | 用 `geolocation` 測 `change` 的 6 份不過，因為自動化不收它；其他的剩 `push` 的錯誤種類和 Chrome 也不收的名字 |
| `screen-wake-lock/` | 剩 4 項：3 項要縮小視窗，1 項要 worker 有 `wakeLock`（Chrome 也沒有）。做之前 13 份停在 Set Permission |
| `storage-access-api/` | `storage-access-permission.sub.https.window.js` 加進清單，7 項全過 |
| `notifications/`，9 份（加進清單） | 剩 `vibrate`、`navigate` 和 service worker 的。另外 3 份一開始就要求權限是 `granted`，沒有加 |
| `storage/`，14 個檔案（加進清單） | 98 項全過；其他的要 Cache API、service worker 或 Storage Buckets，沒有加 |
| `IndexedDB/`、`webstorage/`、`workers/interfaces/` | 都和預期一樣 |
| `fullscreen/`、`intersection-observer/`、`webidl/ecmascript-binding/es-exceptions/`，和清單裡其他用到新 API 的 | 沒有變差的。`fullscreen/api/permission.tentative.https.html` 多過 2 項，剩的 1 項要 Set Permission 收 `fullscreen`；`serialization-via-notifications-api.any.js` 全過 |
| `clipboard-apis/`（加進清單） | 沒過的是 `read()`、`write()`、`ClipboardItem`、`clipboardchange`，和拿掉的 iframe 的那一項 |

- **過時的預期**：第 1 段的目錄裡有 12 項在 `main` 上的結果本來就和 `.ini` 不同，9 項比預期好，更新了。
- **有時候一批測試同時逾時**：wptrunner 在這台機器上一次開 32 個瀏覽器，收尾時一起停住：GPU process 兩秒內沒有結束，正在跑的幾份測試逾時，每次不同。和這份無關：`fullscreen/` 和 `intersection-observer/` 用 `main`（`d0b4e6ab`）和這個 branch 輪流各跑 6 次，兩邊都有 4 次停住。只是同時開關 32 個瀏覽器，兩邊各試 10 次都沒有。Windows 沒有驅動程式的紀錄，原因沒有查。

### mutation test

187 條（spec 在 `a6389677` 的這個資料夾裡），都抓到。第一輪沒抓到的 12 條：

- 補了測試的 8 條：`position: absolute` 的盒子當成流裡的；`estimate()` 不排在之前的請求後面；64 KiB 的頁當成 1 byte；清掉網站的資料時不等縮檔的 thread；抄好、沒有換上去的複本留在磁碟上；別的 frame 的剪貼簿回答也能 settle；自動化設成 `granted` 還是問使用者；「Paste」開著時 `<select>` 的清單疊在上面。
- 弄壞的是多餘的程式，拿掉了的 2 條：`checkVisibility()` 往外走時停在 shadow root；每發一次 `change` 之後處理 microtask。
- spec 寫錯的 2 條：一條編譯不過，一條選錯了測試。

真的填滿磁碟才走得到的幾處、縮檔後把資料夾落到磁碟，沒有測試守著（`docs/test-gaps.md`）。

### 效能

`perf` profile，第 1 段和 `main` 輪流跑，每邊 10 個新的瀏覽器，取中位數，括號是中間一半的範圍。選字的頁面有 20,000 段，每段有文字、圖片、按鈕和有 padding 的 `<span>`；量的是按著滑鼠移動一次的往返。

| ms | `main` | 第 1 段 |
| --- | --- | --- |
| 從啟動到開好一個小頁面 | 46.5（45.6 到 47.2） | 46.1（42.2 到 48.8） |
| 選字，滑鼠在文字上 | 75.6（69.2 到 79.7） | 75.8（68.2 到 82.2） |
| 選字，滑鼠在頁面邊界，要找遍整頁 | 110.2（100.7 到 120.6） | 111.7（99.7 到 124.2） |

差別都在雜訊以內。新的 API 只在頁面呼叫時才做事，沒有另外量；後面三段也沒有量。

### 做的時候才發現的

- 自動化開的真視窗用的是系統的剪貼簿：情境和 WPT 會蓋掉正在用這台機器的人複製的東西。改用自己的，只在記憶體裡。
- 「Paste」開著時按鍵都歸它，`Ctrl+T` 也關不掉，和 `<select>` 的清單一樣。行為照舊，情境用滑鼠切分頁。
- `main` 上點 `<textarea>` 的空行，游標會跳到整段的最後。沒有修，寫進 `docs/limitations.md`。
- V8 在 Windows 上有自己的時鐘，和 machopo 的可以差 1 ms：測試不能要求 `timestamp` 落在兩次 `Date.now()` 之間。

### 沒有做的

- 三個平台上真的剪貼簿沒有試過：變更的計數、和別的程式互相複製貼上（`docs/test-gaps.md`）。
- macOS 和 Linux 沒有跑過。macOS 剪貼簿的那幾行只在一個小 crate 裡檢查過編譯和 clippy，`ipc` 的 `total_disk_space` 在兩個平台上也只檢查過編譯和 clippy。
- `about:demo` 沒有加：它是 opaque origin，不是 secure context，沒有 `navigator.clipboard` 和 `navigator.storage`。

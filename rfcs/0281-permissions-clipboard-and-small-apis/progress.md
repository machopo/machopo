# RFC 0281 的進度：權限、剪貼簿和常被直接呼叫的小 API

<!-- 設計理由寫在 README.md，查證寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-29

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

### 第 1 段：2026-12-29，Windows 11，i9-13900K、RX 7900 XTX

**和 Chrome 比**：`shell` 的兩頁測試同時拿給 Chrome 159 跑，預期就是它的答案。另外 7 個暫時的頁面約 200 個點也比過，不一樣的寫在 `docs/limitations.md`。

**比對時找到的錯**，都修了：

- 點在 iframe 上時回的是子文件的節點：hit test 會走進子 frame。父文件不該拿到它，跨源的也一樣。
- 點在控制項旁邊、它是最近的東西時，回的是值裡的位置；應該是它前面或後面。
- 行內元素的 padding 或邊框上，選到比較近的隔壁圖片；行裡的圖片在行裡和當子盒子各算了一次。
- 沒有控制列的 `<video>` 當成有。

選字和游標共用找最近的字的程式，所以滑鼠選字也跟著變三處，都和 Chrome 一樣：兩段行內的東西中間選後面那一段；圖片下面是它後面，不管左右；上面是它前面。

**發現但沒有修的**：`main` 上點 `<textarea>` 的空行，游標會跳到整段的最後（`docs/limitations.md`）。

#### WPT

`css/cssom/`、`css/cssom-view/`、`shadow-dom/`、`custom-elements/`、`html/dom/aria-attribute-reflection*`：1,079 份，和 `main` 比沒有變差的。

| 測試 | 結果 |
| --- | --- |
| `css/cssom/caretPositionFromPoint*.html`，4 份 | 全過（做之前都不過） |
| `shadow-dom/Document-caretPositionFromPoint.tentative.html` | 全過 |
| `custom-elements/reactions/AriaMixin-string-attributes*.html`，2 份 | 全過 |
| `html/dom/aria-attribute-reflection.html`、`.tentative.html`（加進清單） | 全過 |
| `css/cssom/caretRangeFromPoint*.html`，3 份 | 剩 4 項：要控制項裡的 0，Chrome 159 和 machopo 都是控制項前面 |
| `css/cssom-view/checkVisibility.html` | 剩 5 項，都是 `content-visibility` |

- **過時的預期**：12 項在 `main` 上的結果本來就和 `.ini` 不同，9 項比預期好，更新了。
- 第一次跑時有 40 幾份同時逾時，從幾個 GPU process 兩秒內沒有結束開始。同樣的指令再跑兩次都沒有，Windows 也沒有驅動程式的紀錄，原因不知道。

#### mutation test

31 條（`stage1.toml`），都抓到。第一輪是 32 條，沒抓到的 2 條：

- `position: absolute` 的盒子當成流裡的：測試裡那個盒子的 containing block 是整頁，本來就不在被點的元素底下，改成在。
- `checkVisibility()` 往外走時停在 shadow root：弄壞的是多餘的程式，flat tree 的上一層本來就是 host，拿掉了。

#### 整個 workspace 的測試

- 10,748 條都過，clippy、`cargo fmt --check` 和 `sanity.py` 的八項也是。
- 第一次有兩張列出所有介面的表（`dom_api`、`dom_wasm`）少了 `CaretPosition`，補了。
- 同時有 4 份在編譯時，`media` 的 `chunks::it_may_go_on_as_its_speaker_comes_to_the_end` 和 `net` 的 `reporting::clear_site_data_cookies_drops_queued_reports_for_matching_storage_key` 各失敗一次。和這份無關：前一條假設解碼的執行緒已經做完，後一條假設 100 ms 的計時器還沒到。單獨跑 40 次和 30 次都過。

#### 效能

`perf` profile，和 `main` 輪流跑，每邊 10 個新的瀏覽器，取中位數，括號是中間一半的範圍。選字的頁面有 20,000 段，每段有文字、圖片、按鈕和有 padding 的 `<span>`；量的是按著滑鼠移動一次的往返。

| ms | `main` | 第 1 段 |
| --- | --- | --- |
| 從啟動到開好一個小頁面 | 46.5（45.6 到 47.2） | 46.1（42.2 到 48.8） |
| 選字，滑鼠在文字上 | 75.6（69.2 到 79.7） | 75.8（68.2 到 82.2） |
| 選字，滑鼠在頁面邊界，要找遍整頁 | 110.2（100.7 到 120.6） | 111.7（99.7 到 124.2） |

差別都在雜訊以內。3,000 段的頁面兩邊都在一個畫面的時間左右。新的三個 API 只在頁面呼叫時才做事，沒有另外量。

### 第 2 段：2026-12-29，同一台機器

**和 Chrome 比**：兩個暫時的頁面同時給 Chrome 159 跑，有安全的和不安全的 origin。一頁在七種地方用 50 種參數問：最上層、同站和跨站的 iframe，和它們的 worker。另一頁看錯誤、讀成員的順序和 `Notification` 的值。剩下的差別都是決定好的或照規範的，寫在 `docs/limitations.md`。

**比對和測試找到的錯**，都修了：

- `icon: ""` 變成頁面自己的網址，應該是沒有。
- 有自己 descriptor 的名字只讀了一次 `name`；WebIDL 是兩次，因為它是繼承來的。
- `timestamp` 的預設值用浮點數算，可能多 1 ms；改用 `File.lastModified` 的那個函式。測試也不再要求它落在兩次 `Date.now()` 之間：V8 在 Windows 上有自己的時鐘，可以差 1 ms，那條測試因此偶爾失敗。
- 自動化對同站的 iframe 設 `storage-access` 時略過不記。它本來就有權限，但 `query()` 要說得出設了什麼。

#### WPT

`permissions/`、`notifications/`、`screen-wake-lock/`、`geolocation/`、`storage-access-api/`、`permissions-policy/`：

| 測試 | 結果 |
| --- | --- |
| `screen-wake-lock/` | 剩 4 項：3 項要縮小視窗，1 項要 worker 有 `wakeLock`（Chrome 也沒有）。做之前 13 份停在 Set Permission |
| `storage-access-api/storage-access-permission.sub.https.window.js`（加進清單） | 7 項全過 |
| `permissions/`（加進清單） | 用 `geolocation` 測 `change` 的 6 份不過，因為自動化不收它；其他的剩 `push` 的錯誤種類和 Chrome 也不收的名字 |
| `notifications/`，9 份（加進清單） | 剩 `vibrate`（Chrome 也有）、`navigate` 和 service worker 的 |
| `geolocation/permission.https.html` | 全過 |

`notifications/` 另外有 3 份試過，沒有加：一開始就要求權限是 `granted`，後面都沒有跑。

#### mutation test

38 條（`stage2.toml`），都抓到。第一輪是 39 條，沒抓到的 1 條弄壞的是多餘的程式：每發一次 `change` 之後處理 microtask，而派送事件時每個 listener 跑完就處理了。拿掉了，測試本來就看著這個順序。

#### 整個 workspace 的測試

- 10,775 條都過，clippy、`cargo fmt --check`、`sanity.py` 的八項和 `protocol_overview.py --check` 也是。之後才拿掉 mutation test 找到的那行多餘的程式，只重跑了 `dom_js`、`dom_api`、`dom_wasm` 全部，和 `browser`、`shell` 相關的測試，也都過。

#### 邊界

- `test.py boundary` 的 84 個情境都和預期一樣，`--explore 20` 的 20 個新 seed 都過。
- 量測工具自己的測試（`speedometer`、`blink_perf`、`raster`、`census`、`ipc`）都過；要 Chrome for Testing 的 12 項跳過，這台機器沒有下載。

### 第 3 段：2026-12-29，同一台機器

**和 Chrome 比**：三個暫時的頁面同時給 Chrome 159 跑。

| 看什麼 | 結果 |
| --- | --- |
| 介面、錯誤訊息、`estimate()` 的欄位和順序、`quota` 減 `usage` | 一樣 |
| 沙箱的 iframe、`data:` 的 worker、`blob:` 的 worker | 一樣 |
| 剛建好的空白、`srcdoc`、`blob:` 的 iframe | 一樣 |
| 一次問 5,000 個、寫完馬上問 | 一樣：都回答，剛寫的算進去 |
| 拿掉的 iframe 的 `persist()`、`persisted()` | Chrome 一直不回答，machopo 回 `false`（`docs/limitations.md`） |

存 20 MB 再清空，`usage` 各是多少（bytes）：

| | Chrome 159 | machopo |
| --- | --- | --- |
| 沒有資料庫 | 0 | 0 |
| 空的資料庫 | 742 | 61,440 |
| 存了 20 MB | 20,985,945 | 21,061,632 |
| `clear()` 之後，馬上問 | 21,097 | 61,440 |
| 刪掉資料庫 | 10,073 | 0 |

machopo 空的資料庫比較大，是因為每張表和索引至少一頁（4 KiB）。Chrome 存 300,000 個 0 時 `usage` 比內容還小，應該是壓縮過，machopo 不壓縮。

#### WPT

`storage/`、`IndexedDB/`、`permissions/`、`webstorage/`、`workers/interfaces/`：420 份，都和預期一樣。`storage/` 新加進清單的 14 個檔案（23 份測試，98 個子項）全過；其他的要 Cache API、service worker 或 Storage Buckets，沒有加。

#### mutation test

54 條（`stage3.toml`），都抓到。第一輪有 5 條沒有：

- `estimate()` 不排在同一個 renderer 之前的請求後面：spec 選到只看 `indexed_db` 的測試，弄壞的卻是 `browser`。改用 `browser` 的測試，它也從開一個資料庫改成開 32 個再問，沒有排隊就只看得到一部分。
- 64 KiB 的頁當成 1 byte：測試裡沒有空頁，頁數乘大小剛好一樣，加了一頁空的。
- 清掉網站的資料時不等縮檔的 thread：那個 thread 太快，改成慢 100 ms 才開始，再確認清的時候等過它。
- 抄好、沒有換上去的複本留在磁碟上：沒有測試走到「抄完才不要了」，加了。
- 開著的資料庫算兩次：弄壞之後編譯不過，換了寫法。

真的填滿磁碟才走得到的幾處沒有測試守著（`docs/test-gaps.md`）。

#### 整個 workspace 的測試

- 10,864 條都過，clippy、`cargo fmt --check`、`sanity.py` 的八項和 `protocol_overview.py --check` 也是。
- 第一次有一張表（`dom_js` 的 `declared_secure_context_items_and_overload_agreement`）少了 `StorageManager`，補了。
- `dom` 的 `tasks::a_task_of_each_kind_is_due` 失敗過一次，和這份無關：它要求剛排進去的工作「1 ms 前還沒到期」，機器忙時排進去到檢查之間就超過 1 ms。單獨跑 200 次都過。

#### 邊界

- `test.py boundary` 的 84 個情境都和預期一樣，`--explore 20` 的 20 個新 seed 都過。
- `test.py browser fuzz --side-by-side`：五個 fuzzer 各 5 分鐘，沒有找到錯。
- `ipc` 在 Linux 和 macOS 上只檢查過編譯和 clippy（`x86_64-unknown-linux-gnu`、`aarch64-apple-darwin`），`total_disk_space` 沒有在那兩個平台上跑過。

### 第 4 段：2026-12-29，同一台機器

**和 Chrome 比**：一個暫時的頁面和它的 iframe 同時給 Chrome 159 跑，只看介面、順序和錯誤，沒有真的讀寫（會蓋掉這台機器的剪貼簿）。

| 看什麼 | 結果 |
| --- | --- |
| 介面和 `navigator.clipboard` 的屬性、在哪些 context 有 | 一樣，少了 `read()`、`write()`、`onclipboardchange` |
| 沒有焦點、policy 不准時的錯誤和順序 | 種類和順序一樣；policy 的訊息，Chrome 後面多一個網址 |
| `query()` 的 `clipboard-read`、`clipboard-write` | 差別都是決定好的 |
| 拿掉的 iframe 的 | Chrome 馬上 resolve 成 `undefined`，machopo 是 `NotAllowedError`（`docs/limitations.md`） |

**測試和檢查找到的錯**，都修了：

- 自動化開的真視窗用的是系統的剪貼簿：情境和 WPT 會蓋掉正在用這台機器的人複製的東西。改用自己的，只在記憶體裡。
- 選單的時間相加沒有寫明溢位（clippy）：改成 `checked_add`。
- 情境原本用 `Ctrl+T` 切分頁來關選單，關不掉：選單開著時按鍵都歸它，和 `<select>` 的清單一樣。行為照舊，情境改成用滑鼠點分頁。

`about:demo` 沒有加：它是 opaque origin，不是 secure context，沒有 `navigator.clipboard`。

#### WPT

`clipboard-apis/`（加進清單）、`permissions/`、`screen-wake-lock/`、`permissions-policy/`：427 個子項過 363 個，都和預期一樣。`clipboard-apis/` 裡沒過的：`read()`、`write()`、`ClipboardItem`、`clipboardchange` 都沒有做；拿掉的 iframe 那一項照上面的表。

#### mutation test

64 條（`stage4.toml`），都抓到。第一輪有 4 條沒有：

- 別的 frame 的回答也能 settle：`dom_js` 的測試只試過編號不對和問的東西不同，加了 frame 不對的。
- 自動化設成 `granted` 還是問使用者：只有 WPT 走到，在 `shell` 加了測試。
- 「Paste」開著時 `<select>` 的清單疊在上面：原本的測試是使用者去點 `<select>`，那一下已經先關掉選單。改成頁面呼叫 `showPicker()`。
- 沒有告訴 Browser 焦點在哪裡：spec 選錯了測試，守著它的在 `shell`。

#### 整個 workspace 的測試

- 10,914 條都過，clippy、`cargo fmt --check`、`sanity.py` 的八項和 `protocol_overview.py --check` 也是。
- 第一次之後又改了一處註解、加了一條測試、補了兩條，只重跑了 `dom_js` 和 `shell` 全部。
- `media_platform` 的 `h264::memory_is_used_again` 失敗過一次，和這份無關：它要求解碼器只輪流用兩塊記憶體，偶爾會用到三塊。單獨跑 40 次也有 1 次。原因沒有查。

#### 邊界和視窗

- `test.py boundary` 的 84 個情境都和預期一樣，`--explore 20` 的 20 個新 seed 都過。
- `test.py browser fuzz --side-by-side`：五個 fuzzer 各 5 分鐘，沒有找到錯。
- `test.py scenarios --window`：新的 `clipboard` 過了，選單的位置和樣子看過截圖。第一次 130 份裡有兩份沒過：
  - `permissions-policy`：它列出所有 policy 的名字，少了新的兩個，補了。
  - `media-source`：在這台機器的真視窗裡每次都停在同一行，時間停在 0.9 秒，它等的是 1.0。`main`（`d0b4e6ab`）也一樣。沒有視窗時偶爾停在別的地方，兩邊各試 16 次都是 1 次。原因沒有查，沒有修。
- 量測工具自己的測試（`speedometer`、`blink_perf`、`raster`、`census`、`ipc`）都過；要 Chrome for Testing 的跳過。

#### 沒有試過的

- 三個平台上真的剪貼簿（`docs/test-gaps.md`）：變更的計數、和別的程式互相複製貼上。
- macOS 的那幾行只檢查過編譯和 clippy：同樣的程式放在一個小 crate 裡，用 `aarch64-apple-darwin`。`shell` 整個沒有在這台機器上替別的平台編過。

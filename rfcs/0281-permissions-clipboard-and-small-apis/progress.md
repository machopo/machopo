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
| 3 `navigator.storage` | | |
| 4 剪貼簿 | | |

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

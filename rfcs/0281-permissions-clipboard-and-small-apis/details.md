# RFC 0281 的細節：權限、剪貼簿和常被直接呼叫的小 API

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

三家的原始碼都是 2026-12-29 的 `main`；Chrome 是同一天用 Windows 的 Chrome 159（`--headless=new`、全新的 profile）實際問的。沒有實際問過 Firefox 和 Safari，它們的行為只從原始碼看。

## `permissions.query()`

### Chrome 159 的回答

全新的 profile，使用者沒有做過任何決定：

| 名字 | 最上層 | 跨源 iframe，沒有 `allow` | 不是 secure context |
| --- | --- | --- | --- |
| `geolocation`、`notifications`、`camera`、`microphone`、`midi`、`display-capture`、`clipboard-read`、`idle-detection`、`window-management`、`local-fonts`、`captured-surface-control`、`web-app-installation`、`local-network-access`、`local-network`、`loopback-network` | `prompt` | `denied` | `denied` |
| `persistent-storage` | `prompt` | `prompt` | `denied` |
| `screen-wake-lock`、`clipboard-write` | `granted` | `denied` | `denied` |
| `background-sync`、`accelerometer`、`gyroscope`、`magnetometer`、`payment-handler`、`keyboard-lock`、`pointer-lock` | `granted` | `granted` | `denied` |
| `background-fetch` | `granted` | `prompt` | `denied` |
| `periodic-background-sync`、`fullscreen`（帶 `allowWithoutGesture: true`） | `denied` | `denied` | `denied` |
| `storage-access` | `granted` | `prompt` | `prompt` |

錯誤：

| 呼叫 | 結果 |
| --- | --- |
| `push` 沒有 `userVisibleOnly: true` | `NotSupportedError` |
| `fullscreen` 沒有 `allowWithoutGesture: true` | `TypeError` |
| `ambient-light-sensor`、`nfc`、`speaker-selection`（Chrome 認得但沒有打開） | `TypeError`，「… is not enabled.」 |
| `bluetooth`、`xr-spatial-tracking`、`top-level-storage-access`、不存在的名字 | `TypeError` |
| 沒有參數、`null`、字串、`{}` | `TypeError` |
| 拿掉的 iframe 的 `permissions` | `InvalidStateError`，「The document is not active」 |

- `clipboard-write` 帶 `allowWithoutGesture` 或 `allowWithoutSanitization` 時，問的其實是 `clipboard-read` 的權限。
- `PermissionStatus.name` 是內部的名字：`camera` 是 `video_capture`，`clipboard-read` 是 `clipboard_read`。規範是問的那個名字，WPT 的 `permissionsstatus-name.html` 也這樣測。
- 每次 `query()` 都是新的物件。

### 三家收哪些名字

| | 收的 | 沒有的功能 |
| --- | --- | --- |
| Chromium | 三十幾個 | `TypeError`，連同「… is not enabled.」 |
| Firefox | `geolocation`、`notifications`、`push`、`persistent-storage`、`midi`、`storage-access`、`screen-wake-lock`、`camera`、`microphone`、`loopback-network`、`local-network` | `TypeError` |
| WebKit | enum 有 18 個，不在支援清單上的當成不支援 | enum 裡有的是 `NotSupportedError`，其他是 `TypeError` |

三家對「自己沒有的功能」都是 reject。但它們沒有的都是少見的，常見的 `geolocation`、`notifications`、`camera`、`microphone` 三家都有，網頁因此常常不接 reject。machopo 缺的正好是這幾個，所以不能直接比照。

### 選項

| | A. `denied` | B. `prompt` | C. `TypeError` |
| --- | --- | --- | --- |
| 沒有接錯誤的 script | 不會壞 | 不會壞 | 中斷，和做之前一樣 |
| 頁面接著會做什麼 | 不去要，改走替代的路（手動輸入地址） | 顯示「開啟通知」的按鈕，按了才失敗 | 當成舊瀏覽器 |
| 和 machopo 的 `geolocation` | 一致：每次都答「使用者拒絕」 | 問的時候說可以問，要的時候說拒絕 | 有 `geolocation` 卻說不認得 |
| 可能的壞處 | 頁面叫使用者去設定打開，machopo 沒有那個設定 | 頁面一直邀請使用者打開永遠打不開的東西 | 21% 的頁面會問，沒接的就中斷 |

WebKit 的 `geolocation` 走的是 B 的一半：使用者拒絕過、但這份文件還沒要過時說 `prompt`，免得頁面知道使用者以前拒絕過。那是為了隱私；machopo 的 `denied` 對每個使用者都一樣，沒有東西可以洩漏。

### `storage-access` 的 `change` 怎麼送

| | 誰會收到 | 什麼時候 |
| --- | --- | --- |
| Chromium | 每個 `PermissionStatus` 向 Browser 登記（`AddPermissionObserver`） | 允許和收回 |
| Firefox | 主 process 走過 frame，origin 相符的直接送（`SaveStorageAccessPermissionGranted`、`NotifyPermissionChange`） | 允許和收回 |
| WebKit | 有 `change` 的 listener 才登記（`SubscribeToStorageAccessPermissionChanges`） | 頁面第一次得到允許時；收回的那條路沒有看到通知 |

## `Notification`

| | Chrome 159 | Firefox | WebKit |
| --- | --- | --- | --- |
| 不是 secure context | `denied` | `denied` | `denied` |
| 跨源 iframe | 還沒決定的說 `denied` | 要求時當成拒絕 | 要求時拒絕，寫 console |
| 要不要手勢 | 不用，但不建議 | 要（`requireuserinteraction` 預設打開） | 沒有查 |
| 被拒絕時 `new Notification()` | 給出物件，再發 `error` | 沒有查 | 沒有查 |

Chrome 的 worker 裡也有 `Notification`，沒有 `requestPermission()`。`Notification.maxActions` 是 2。

## 剪貼簿

### 三家的規則

| | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| 寫要手勢嗎 | 有 transient activation 就直接給；沒有的改要 `clipboard-read` 那個權限，也就是問使用者 | 要 transient activation，沒有就拒絕 | 要 transient activation，沒有就拒絕 |
| 寫要焦點嗎 | 要 | 沒有另外檢查 | 沒有另外檢查 |
| 讀要手勢嗎 | 不用；要焦點和 `clipboard-read` 的權限 | 要 transient activation | 要 transient activation |
| 讀怎麼問 | 問一次允不允許這個網站，記住答案（`CLIPBOARD_READ_WRITE` 預設是問） | 每次出現「貼上」（`ConfirmUserPaste`） | 每次出現只有「貼上」一項的選單 |
| 「貼上」出現多久才能點 | — | 1 秒（`security.dialog_enable_delay`），之前是灰色 | 馬上（`WebViewImpl::requestDOMPasteAccess` 沒有等） |
| 同源寫的 | 照樣要權限 | 不問 | 不問 |
| 跨源 iframe | 要 `allow="clipboard-read"`／`clipboard-write` | 沒有這兩個 policy | 沒有這兩個 policy |
| 在哪裡問 | — | 只有前景分頁、有焦點的視窗；同時只有一個，別的文件要讀就拒絕 | 同左 |
| 讀的途中剪貼簿變了 | 拒絕 | 拒絕（snapshot 失效） | 拒絕（change count） |

Clipboard API 的規範現在的「check clipboard read permission」只有一條：有手勢，而且使用者按了瀏覽器或系統做的「貼上」。規範寫的就是 Firefox 和 Safari 的做法。

`readText()` 沒有焦點時，Chrome 的訊息是「Document is not focused.」，沒有權限時是「Read permission denied.」。Chrome 的寫入沒有實測，只讀了原始碼：實測會蓋掉這台機器的剪貼簿。

### 讀的選項

| | A. 每次「Paste」 | B. 記住的權限 | C. 一律拒絕 |
| --- | --- | --- | --- |
| 使用者要做的 | 每次多點一下 | 第一次按允許，之後不用 | 自己按 `Ctrl+V` |
| 允許之後 | 只有這一次 | 頁面有焦點時隨時讀得到，包括剛從密碼管理程式複製的 | — |
| 要做的東西 | 用現有的 `PopupMenu` 顯示一項；不用存任何東西 | 一個新的泡泡，加上之後怎麼收回；可以照 Storage Access 的泡泡和 `ContentSettings` 做 | 沒有 |
| `query("clipboard-read")` | 一直是 `prompt` | `prompt`、`granted` 或 `denied` | `denied` |
| 為 Chrome 寫的頁面 | 能用；在 `readText()` 之前等太久的不行 | 都能用 | 「貼上」按鈕沒有反應 |

macOS 自己也管程式讀剪貼簿（`NSPasteboard.accessBehavior`，15.4 起）：使用者按的不是系統認得的「貼上」時，系統會先問，之後可以在系統設定裡改成一律准或一律不准。2026-12-29 查的時候，Apple 的文件還說這是即將推出的功能，要開發者自己打開。Chromium 的 `readText()` 在網站的權限之外還看這個設定（`GetPlatformPermissionState`），一律不准時是「Permission denied by system.」；Firefox 和 WebKit 的原始碼裡沒有看它，WebKit 用的是系統的選單。

### 剪貼簿被改過沒有

「同源就不問」要知道網站寫完之後，剪貼簿有沒有被別的程式換掉。

| | 怎麼知道 |
| --- | --- |
| Windows | `GetClipboardSequenceNumber`，`clipboard-win`（`arboard` 已經在用）有不用 `unsafe` 的 `seq_num` |
| macOS | `NSPasteboard.changeCount`，`objc2-app-kit` 0.3 的不用 `unsafe`。不讀內容來比：讀了系統可能會問使用者 |
| Linux | 沒有計數。Chromium 聽 X11 的 XFixes 和 Wayland 的 data offer，Firefox 聽 GTK 的 `owner-change`，WebKitGTK 聽 `changed`，各自數次數。`arboard` 沒有給通知，所以比內容 |

Linux 上只在上次寫的就是同一個 origin 時才讀，其他的直接出現「Paste」。`arboard` 讀別的程式的內容最多等 4 秒（`LONG_TIMEOUT_DUR`）；剪貼簿還是 machopo 的時不必等。

### 寫的選項

三家在使用者按過的 5 秒內都直接寫，不問；差別只在超過之後。Firefox 的 `dom.user_activation.transient.timeout` 是 5000 毫秒，WebKit 的 `defaultTransientActivationDuration` 是 5 秒，machopo 現在的 transient activation 也是 5 秒。寫入不會用掉這次手勢，5 秒內可以寫好幾次。

| 沒有手勢時 | A. 拒絕 | B. 問使用者 | C. 照樣寫 |
| --- | --- | --- | --- |
| 誰這樣做 | Firefox、WebKit | Chromium：和讀同一個權限，記住答案 | 沒有 |
| 按下去之後等伺服器超過 5 秒才複製的頁面 | 失敗，要再按一次 | 能用，多回答一次 | 能用 |
| 計時器自己寫的頁面 | 擋住 | 會跳出來問使用者 | 頁面有焦點時隨時蓋掉剪貼簿，例如把複製好的帳號或指令換掉 |
| 要做的東西 | 沒有 | 一個沒有手勢也會出現的小選單 | 沒有 |
| `query({name: "clipboard-write", allowWithoutGesture: true})` | `denied` | `prompt` | `granted` |

A 失敗時頁面沒有退路：常見的備案是 `document.execCommand("copy")`，machopo 沒有。

## `navigator.storage`

Chrome 159：

| 做了什麼 | `usage` | `quota` 減 `usage` |
| --- | --- | --- |
| 什麼都沒有 | 0 | 10 GiB |
| `localStorage` 寫 1 MB | 0 | 10 GiB |
| 建一個空的 IndexedDB | 738 | 10 GiB |
| 再寫 1 byte、1 kB、1 MB（重複的內容，存的時候壓縮過） | 1,565、2,913、71,545 | 10 GiB |
| Cache API 放 100 kB | 171,897 | 10 GiB |

- `usageDetails` 只列用到的：`{ caches: 100352, indexedDB: 71545 }`。
- 有 sandbox、origin 是 opaque 的 iframe：`TypeError`。全新的 profile 的 `persist()` 和 `persisted()` 都是 `false`。

三家的 `quota`：

| | 算法 | 看得出磁碟多大嗎 |
| --- | --- | --- |
| Chromium | `usage` 加 10 GiB；磁碟不到 10 GiB 時是磁碟大小往上取到整數 GiB。真正執行的上限是另一個數字 | 幾乎看不出來 |
| Firefox | 整個網站（eTLD+1）的上限：磁碟的 10%，最多 10 GiB；使用者准許長期保存的網站是磁碟的一半 | 不到 100 GiB 的磁碟看得出來 |
| WebKit | 瀏覽器是磁碟大小（往上取到整數 GB）的 60%，跨站的 iframe 是它的十分之一；可以另外設一個標準的大小來遮住，原始碼裡預設沒有設，Safari 有沒有設不知道 | 預設看得出來 |

**雜訊**：規範擔心的兩件事，machopo 都碰不到。一是磁碟的可用空間，`quota` 只看磁碟總共多大，不含它；二是用大小猜跨源回應的內容，那只有 Cache API 存得下 opaque 的回應，Chromium 也只在那裡加 padding，machopo 沒有 Cache API。所以 `usage` 給真的就好，加雜訊只會讓頁面算不準自己用了多少。之後做 Cache API 時要一起加 padding。

**頁面刪掉資料之後**：

| | `usage` | 磁碟空間 |
| --- | --- | --- |
| Chromium | 開著的資料庫不算空頁（`DatabaseConnection::GetSize`），馬上變小；沒開的是檔案大小。Chrome 159 存 20 MB 是 20,985,947，`clear()` 之後 21,099 | 最後一個連線關掉或長時間閒置時，空頁佔 33% 以上就 `VACUUM`（`NeedsVacuum`），在收尾用的 thread 上做 |
| Firefox | 檔案大小，閒置時縮完才變小 | `auto_vacuum = INCREMENTAL`，連線閒置時每次還 10%（`ReclaimFreePagesWhileIdle`） |
| WebKit | 檔案大小（`databasesSizeForDirectory`） | `SQLiteIDBBackingStore` 沒有縮檔 |

Firefox 和 WebKit 只讀了原始碼。Chrome 159 的幾個大小都不是頁的整數倍，它的 IndexedDB 可能還是 LevelDB（SQLite 分批打開，`kIdbSqliteOnDiskRollout`）；頁面看得到的行為一樣。

縮檔的三種做法：

| | `VACUUM`（Chromium） | `VACUUM INTO` 再換檔（選這個） | `auto_vacuum = INCREMENTAL`（Firefox） |
| --- | --- | --- | --- |
| 暫時多用的空間 | 兩份：暫存檔和 journal | 一份 | 幾乎沒有 |
| 頁面的資料寫到哪裡 | 系統的暫存資料夾 | 同一個資料夾 | 原檔 |
| 能不能取消 | 寫回原檔那一段不行 | 隨時可以，原檔沒動過 | 兩批之間 |
| 現有的資料庫 | 直接能用 | 直接能用 | 要先整個 `VACUUM` 一次才能打開 |

`VACUUM INTO` 回來時新檔已經落到磁碟：SQLite 3.54.1 的 `sqlite3RunVacuum` 給新檔的是原檔這條連線的設定，`synchronous` 預設是 FULL。換檔（`rename`）之後，Unix 上還要把資料夾落到磁碟，不然當機後可能變回舊檔。

`quota` 和實際不符的地方：machopo 沒有每個網站的上限，磁碟滿了 IndexedDB 才會失敗。Chrome 回報的也不是真正執行的數字。

## `checkVisibility()`、`caretPositionFromPoint()`

Chrome 159 的 `checkVisibility()`，依序是沒有選項、`checkOpacity`、`visibilityProperty`：

| 元素 | 結果 |
| --- | --- |
| `opacity: 0` 裡面的 | `true`、`false`、`true` |
| `visibility: hidden` | `true`、`true`、`false` |
| 上面那個裡面、自己是 `visible` 的 | 都是 `true` |
| `display: none`、`display: contents`、不在文件裡的 | 都是 `false` |
| 空的 `<p>` | 都是 `true` |

Chrome 159 的 `caretPositionFromPoint()` 和 `caretRangeFromPoint()`：

| 點在 | `caretPositionFromPoint()` | `caretRangeFromPoint()` |
| --- | --- | --- |
| 文字 | text 節點和 offset | 一樣 |
| `<input>`、`<textarea>` 的字 | 控制項本身，offset 是值裡的位置 | 控制項在父節點裡的位置 |
| shadow tree 的字 | host 在父節點裡的位置；列在 `shadowRoots` 時是裡面的 text 節點 | host 在父節點裡的位置 |
| 圖片、iframe | 左半是它前面，右半是它後面（父節點裡的位置） | 一樣 |
| `<canvas>`、沒有控制列的 `<video>` | 左半是它自己和 0，右半是它後面 | 一樣 |
| checkbox、`<select>`、`<progress>`、有控制列的 `<video>` | 一律是它前面 | 一樣 |
| `<button>` 的字 | 裡面的 text 節點 | 一樣 |
| 上面這些圖片和控制項的旁邊（它是最近的） | 左邊、上面是它前面，右邊、下面是它後面 | 一樣 |
| `user-select: none` 的字、`opacity: 0` 的字 | 照樣是 text 節點 | 一樣 |
| `pointer-events: none`、`visibility: hidden` 的字 | 後面的東西（這裡是 `body`） | 一樣 |
| 字旁邊的空白 | 點到的元素裡最近的字；float 和 `position: absolute` 的盒子最後才看 | 一樣 |
| 行內兩段東西中間的空隙（例如 padding） | 後面那一段的開頭 | 一樣 |
| `<pre>` 的空行 | 那個換行的 offset | 一樣 |
| 裡面沒有字的元素 | 那個元素和 0 | 一樣 |
| 視窗外面 | `null` | `null` |
| 沒有參數 | `TypeError` | 當成 0, 0 |

三家都有這兩個方法；`shadowRoots` 三家也都收。`CaretPosition.getClientRect()` 也都有。

## ARIA 的 reflection

- 三家都有 `role` 和字串的 `aria*`，照原樣反映：Chrome 159 寫 `ariaHidden = "nope"` 就讀到 `"nope"`。只收合法值的版本在 WebKit 是關著的開關（`EnumeratedARIAAttributeReflectionEnabled`），WPT 的測試是 tentative。
- Chrome 159 有 `role`、43 個字串的和 8 個元素的（其中 `ariaActionsElements` 是新的）；`ariaOwnsElements` 只有 Firefox 和 WebKit 有。
- 元素版：讀的多、寫的少（`ariaControlsElements` 讀 0.44%、寫 0.23%，`ariaLabelledByElements` 讀 0.32%、寫 0.02%，其他寫的都在 0.02% 以下）。

兩種的差別在有沒有看得到的效果：

- 字串版寫的是屬性，網站的 CSS 常常看它（`[aria-expanded="true"]`）。做之前，寫了 `el.ariaExpanded = "true"` 屬性不會變，畫面也就不會變。
- 元素版是給螢幕報讀軟體的，屬性只變成空字串。machopo 沒有無障礙樹，做了也只有讀寫本身有用。沒有它時，寫入變成物件上普通的 property，不會丟例外。

元素版比字串版多的事：

- 直接指定的元素不一定有 `id`，屬性的值是空字串，另外記住指到誰；
- 每次讀要檢查指到的元素還在不在同一個或外層的 shadow tree 裡；
- 有 7 個是一串元素，沒有變的時候要給同一個陣列；
- 改 `id`、改屬性時要跟著變。

單一元素的那種 machopo 已經有一個，`popoverTargetElement`（`dom` 的 `explicit_popover_target`），唯讀陣列的型別也有，所以多的主要是「一串元素」和陣列的快取，不是整套從頭來。`ElementInternals` 有同樣的 8 個，規則也幾乎一樣，R8 會用到。WPT 有 3 個檔案（`html/dom/aria-element-reflection*.html`），約 36 個 subtest。

## 參考資料

- [Permissions](https://w3c.github.io/permissions/)、[Clipboard API and events](https://w3c.github.io/clipboard-apis/)、[Storage](https://storage.spec.whatwg.org/)、[Notifications API](https://notifications.spec.whatwg.org/)、[Storage Access API 的 permissions 整合](https://privacycg.github.io/storage-access/#permissions-integration)、[CSSOM View](https://drafts.csswg.org/cssom-view/)、[WAI-ARIA 的 IDL](https://w3c.github.io/aria/#idl-interface)
- Chromium：`third_party/blink/renderer/modules/permissions/`、`modules/clipboard/clipboard_promise.cc`、`modules/quota/storage_manager.cc`、`modules/notifications/notification.cc`、`core/dom/document.cc` 的 `caretPositionFromPoint`、`core/dom/element.cc` 的 `checkVisibility`；`storage/browser/quota/quota_manager_impl.cc` 的 `CalculateReportedQuota`；`components/permissions/contexts/clipboard_*`
- Firefox：`dom/permission/`、`dom/events/Clipboard.cpp`、`widget/nsBaseClipboard.cpp`、`dom/quota/ActorsParent.cpp` 的 `GetGroupLimitForLimit`、`dom/notification/Notification.cpp`
- WebKit：`Source/WebCore/Modules/permissions/`、`Modules/async-clipboard/Clipboard.cpp`、`Source/WebKit/UIProcess/mac/WebViewImpl.mm` 的 `requestDOMPasteAccess`、`Source/WebKit/NetworkProcess/storage/`
- 使用率：chromestatus 的 [feature popularity](https://chromestatus.com/metrics/feature/popularity)，2026-12-27

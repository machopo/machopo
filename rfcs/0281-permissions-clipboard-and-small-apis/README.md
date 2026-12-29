# RFC 0281：權限、剪貼簿和常被直接呼叫的小 API

- 開始日期：2026-12-29
- 狀態：🚧 已排程：2026-12-29
- 細節：`details.md`
- 進度：`progress.md`

[RFC 0278](../0278-html-css-dom-roadmap/README.md) 路線圖的 D2。

## 摘要

補一批網頁常常不先檢查就直接呼叫、machopo 卻連名字都沒有的 API：`navigator.permissions.query()`、`Notification`、`navigator.clipboard` 的文字、`navigator.storage`、`Element.checkVisibility()`、`document.caretPositionFromPoint()` 和 ARIA 屬性的 reflection。machopo 沒有的功能（定位、通知、相機……）老實說「不行」，不假裝有；複製和貼上是真的能用；讀別人放進剪貼簿的東西一定要使用者點頭。

## 動機

現況（2026-12-29，`main` 的 `879b8a72`）：上面這些名字都不存在，頁面呼叫就丟 `TypeError`，那一段 script 後面的都不跑。

用得多不多（chromestatus，2026-12-27，Chrome 載入的頁面的百分比）：

| API | % | 少了會怎樣 |
| --- | --- | --- |
| `permissions.query()` | 21 | script 中斷；大多是分析和防機器人的 script |
| `Notification.permission` | 20 | 同上 |
| `storage.estimate()` | 11 | 同上 |
| `checkVisibility()` | 9 | 判斷元素看不看得到的 script 中斷 |
| `caretPositionFromPoint()` | 6 | 編輯器和選字的功能不動 |
| `clipboard.writeText()` | 0.25 | **「複製」按鈕沒有反應**；要按了才算，所以數字低 |
| `clipboard.readText()` | 0.11 | 「貼上」按鈕沒有反應 |

目標：

1. 這些 API 都在，拿到的答案和 machopo 真正做得到的事一致，不讓頁面以為有、用了才失敗。
2. 「複製」和「貼上」按鈕能用。
3. 頁面不能偷讀剪貼簿，也不能趁使用者沒有動作時蓋掉它；renderer 被攻破時也一樣，由 Browser 把關。
4. 不從這些 API 洩漏磁碟的剩餘空間或別的網站的資料；磁碟多大也儘量看不出來。

**不在範圍內**：

- **真的功能**：定位、顯示通知、push、相機和麥克風。這份只回答「有沒有權限」。
- **剪貼簿的圖片、HTML 和檔案**：`read()`、`write()`、`ClipboardItem`（用到的頁面 `write()` 0.05%、`read()` 0.02%），還有 `clipboardchange`。
- **每個網站的容量上限和自動清除**：`estimate()` 只回報，不執行。`navigator.storage.getDirectory()`（OPFS）也不做。
- **`ElementInternals`**（路線圖的 R8），連同它的 ARIA 屬性；`ariaNotify()`。
- **管理網站權限的設定頁**：machopo 還沒有設定頁。

要解決的 `docs/limitations.md` 裡的限制（完成後更新或移除）：

- 「Bindings 和 DOM API」的「沒有的 API」：`Notification`、`checkVisibility()`、`caretPositionFromPoint()` 和 `caretRangeFromPoint()`、ARIA 屬性的 reflection；同一節 `navigator` 那一條的 `clipboard`。
- 「捲動」的文字編輯那一條：沒有非同步的 `navigator.clipboard`。
- 「網路」的 cookie 那一條：沒有通用的 `navigator.permissions`。
- IndexedDB 那一條：沒有 `navigator.storage`（容量上限和清除留著）。
- worker 的 `WorkerNavigator` 沒有 `storage`、`permissions`。

## 設計概要

對網頁的作者：

```js
// 沒有的功能直接說不行，不會丟例外
(await navigator.permissions.query({ name: "geolocation" })).state;   // "denied"
Notification.permission;                                              // "denied"
await Notification.requestPermission();                               // "denied"，不問使用者

// 有的功能照實說
(await navigator.permissions.query({ name: "screen-wake-lock" })).state; // "granted"
(await navigator.permissions.query({ name: "clipboard-read" })).state;   // "prompt"

// 複製：使用者剛按過才行
button.onclick = () => navigator.clipboard.writeText("hello");

// 貼上：滑鼠旁邊出現「Paste」，使用者點了才拿得到
button.onclick = async () => (input.value = await navigator.clipboard.readText());

await navigator.storage.estimate();
// { usage: 81920, quota: 10737500160, usageDetails: { indexedDB: 81920 } }

el.checkVisibility({ opacityProperty: true, visibilityProperty: true });
document.caretPositionFromPoint(30, 110);  // CaretPosition { offsetNode: #text, offset: 3 }
el.ariaExpanded = "true";                  // 等於 setAttribute("aria-expanded", "true")
```

對使用者：頁面要讀剪貼簿時，滑鼠旁邊出現只有一項「Paste」的小選單；點了才給，按 `Esc`、點別的地方、切分頁都算不給。剪貼簿裡的字如果是同一個網站自己放的，就不問。

## 詳細設計

### 1. 只在 renderer 裡的三個

- **`checkVisibility()`**（`dom_api`）：先把 style 更新好。沒有盒子（`display: none`、`display: contents`、不在文件裡）是 `false`；`opacityProperty` 看自己和祖先有沒有 `opacity: 0`，`visibilityProperty` 看自己的 `visibility`；舊名 `checkOpacity`、`checkVisibilityCSS` 也收。`contentVisibilityAuto` 收下但沒有作用，因為 machopo 沒有 `content-visibility`。
- **`caretPositionFromPoint()`、`caretRangeFromPoint()`**：和滑鼠選字共用 `layout` 找最近一個字的程式，另外開一個入口（`FrameLayout::closest_caret_position`），再照 Blink 的 `Document::caretPositionFromPoint` 調整：
  - 點在文字控制項裡時，`offsetNode` 是那個控制項，`offset` 是它的值裡的位置；
  - 點在 shadow tree 裡時，退到 host 在父節點裡的位置，除非那個 root 列在 `shadowRoots`；
  - 選字會跳過 `user-select: none`，這兩個不跳；選字找不到時往外層找，這兩個只找點到的那個元素裡面，裡面沒有字就回元素自己；float 和 `position: absolute` 的盒子最後才看；
  - 點在 iframe 上時，iframe 對父文件就是一個盒子，不管裡面是什麼。hit test 會走進子 frame，子文件的節點不能交給父文件。
  - `getClientRect()` 回游標的矩形。三家都有 `caretRangeFromPoint()`，做了前一個就幾乎是附帶的。
- **ARIA 的字串**：`role` 和 43 個 `aria*`，用宣告表現有的 reflection，要多一種「可以是 `null`」的字串：沒有屬性時讀到 `null`，寫 `null` 或 `undefined` 是拿掉屬性。照原樣反映，不檢查值（三家都是；只收合法值的版本還在標準化）。

### 2. `permissions.query()` 和 `Notification`

`dom_api` 新增 `permissions.rs`，`Window` 和 worker 都有（不限 secure context，三家都是）。

1. 文件不是 fully active：`InvalidStateError`。
2. 讀 descriptor。不認得的名字是 `TypeError`；`push` 沒有 `userVisibleOnly: true` 是 `NotSupportedError`；`fullscreen` 沒有 `allowWithoutGesture: true` 是 `TypeError`。
3. 照下表回答。不是 secure context、或 Permissions Policy 不准的，一律 `denied`（`storage-access` 例外，照 Chrome 是 `prompt`）。

| 名字 | 回答 | 誰知道 |
| --- | --- | --- |
| `screen-wake-lock` | `granted` | Browser（自動化可能改過） |
| `clipboard-write` | `granted` | Browser（自動化可能改過） |
| `clipboard-write` 帶 `allowWithoutGesture: true` 或 `allowWithoutSanitization: true` | `denied` | renderer |
| `clipboard-read` | `prompt` | Browser（自動化可能改過） |
| `storage-access` | 最上層是 `granted`；iframe 是 `granted` 或 `prompt`，使用者拒絕過的照規範也說 `prompt`，不讓網站知道 | Browser |
| Chrome 收的其他名字，都是 machopo 沒有的功能（`geolocation`、`notifications`、`camera`、`microphone`、`persistent-storage`……） | `denied` | renderer |

表是 `dom_api` 的一個 `match`：之後做了某個功能就改那一行，不必動別的地方。問 Browser 用一則新的訊息；worker 沒有 frame 可以問，照 Chrome：`storage-access` 和 `clipboard-read` 是 `prompt`，`screen-wake-lock` 和 `clipboard-write` 是 `granted`。`PermissionStatus.name` 照規範是問的那個名字（Chrome 回的是內部的名字，例如 `camera` 變成 `video_capture`）。

`change` 只有 Browser 知道的四個會發生：使用者允許或收回 `storage-access`，或自動化設定其中一個。Browser 走過每個分頁，給相符的每個 frame 送一則新的訊息，不必先登記：`storage-access` 看網站和最上層網站，其他三個看 origin。renderer 更新還在的 `PermissionStatus`，`state` 真的不同才發 `change`；沒問過的忽略。拒絕也說成 `prompt`，和 `query()` 一樣。允許滿 30 天到期時不通知，下次 `query()` 才是對的。

`Notification`（window 和 worker）：`permission` 是 `"denied"`，`requestPermission()` resolve `"denied"` 並叫舊的 callback，不問使用者；`new Notification()` 給出物件，再發 `error`，和 Chrome 被拒絕時一樣。

**`Notification.permission` 和 `query({name: "notifications"})` 一定要一致**：舊的 headless Chrome 一個說 `denied`、一個說 `prompt`，防機器人的 script 專門抓這個矛盾【照記憶】。

自動化：`Machopo.setStorageAccessPermission` 換成通用的 `Machopo.setPermission`，WebDriver 的 Set Permission 收 `storage-access`、`screen-wake-lock`、`clipboard-read`、`clipboard-write`，都是背後真的有功能的；其他名字是 `invalid argument`。設定了就蓋過上表，功能也跟著：`screen-wake-lock` 設成 `denied` 時 `wakeLock.request()` 以 `NotAllowedError` 拒絕；`clipboard-read` 設成 `granted` 時不問使用者，也不用手勢，`clipboard-write` 的也不用手勢，和 Chrome 一樣，焦點照樣要。

### 3. `navigator.storage`

`estimate()`、`persist()`、`persisted()`，只在 secure context；window 和 worker 都有，`persist()` 只有 window。opaque origin 是 `TypeError`。

- `usage`：這個 `StorageKey` 的每個 IndexedDB 資料庫用到的頁，空的頁不算，所以刪掉資料馬上變小。由 IndexedDB 的 thread 算：開著的問 SQLite，沒開的從 `Catalog` 查檔名再讀檔頭（頁的大小、頁數、空頁數都在裡面），不打開資料庫。`localStorage` 不算，Chrome 也不算。
- **縮檔**：SQLite 的檔案只會長大，刪掉的資料變成空頁，留給同一個資料庫再用。資料庫的最後一個連線關掉 2 秒之後、空頁佔 1/3 以上時縮檔，把磁碟空間還給系統；門檻和等的時間照 Chromium（每一步都開關一次的頁面不會每次都縮）。用 `VACUUM INTO` 在同一個資料夾寫一份新檔，寫完落到磁碟再換掉舊的，在自己的 thread 上做，別的資料庫不必等。有人要開或刪這個資料庫、或 machopo 要結束時取消，下次關掉再試。磁碟放不下一份新檔、或放下之後剩不到 1% 時不縮。
- `quota`：`usage` 加 10 GiB；profile 所在的磁碟不到 10 GiB 時，加的是磁碟大小往上取到整數 GiB。記憶體 profile 和問不到磁碟大小時都是 10 GiB。磁碟大小由 `ipc` 給：那裡已經有問剩餘空間的 `available_disk_space`，問的是同一個系統呼叫，旁邊加一個問總共多大的，`ipc` 的 `soundness.md` 跟著更新。
- 磁碟真的滿了時，IndexedDB 現在給 `UnknownError`，一起改成規範的 `QuotaExceededError`：頁面準備接的是這個。整個 transaction 中止：SQLite 遇到磁碟滿或讀寫失敗時可能自己取消整個 transaction，不中止的話，後面的寫入會各自存進去。
- `usageDetails`：`{ indexedDB }`，是 0 時沒有這一項，照 Chrome。
- `persist()`、`persisted()` 是 `false`，和 Chrome 對不熟的網站一樣。

一則新的 renderer 到 Browser 的訊息 `EstimateStorage`，`StorageKey` 由 Browser 自己從 frame 或 worker 查，不收 renderer 說的。

### 4. `navigator.clipboard`

`Clipboard`（`EventTarget`，只在 secure context 的 window）有 `writeText()` 和 `readText()`。

**renderer 檢查**（順序照 Chrome，錯誤都是 `NotAllowedError`）：文件有焦點 → Permissions Policy 的 `clipboard-read`／`clipboard-write`（`site` 新增這兩個，預設 `self`）→ 有 transient activation。最後一項 renderer 只把自己知道的帶在訊息裡，由 Browser 拒絕：自動化設成 `granted` 時不用手勢，這只有 Browser 知道。

**Browser 再檢查一次**，不信 renderer 說的：frame 還在、它的分頁在前景、視窗有焦點，而且 `InputRouter` 最近真的送過滑鼠或鍵盤的輸入給這個分頁。現在的 `Ctrl+C`、`Ctrl+V` 靠 Browser 每次按鍵發的一次性 `ClipboardToken`；`writeText()` 常在 `await` 之後才呼叫，綁不到某一次按鍵，所以改看時間：頁面處理完那次輸入的 6 秒內（renderer 的 5 秒，多留 1 秒給訊息的往返），還沒處理完的也算。

**寫**：`WriteClipboardText` 帶現有的 `ClipboardPayload`（最多 16 MiB，超過就 reject，不截斷）。Browser 寫進系統剪貼簿，回一則結果，promise 才 resolve。

**讀**：Browser 在 `shell` 顯示「Paste」：

- 用 `<select>` 已經在用的 `PopupMenu` 畫，一項，位置在最後一次滑鼠的位置；鍵盤觸發的在 focus 的元素旁邊。
- 剛出現的 0.5 秒（系統的雙擊間隔）是灰色的，點了沒有作用，選單留著，免得使用者正要點網頁時誤按。這段時間內又點、又按鍵，重新計時。
- 開著時按鍵都歸它，快捷鍵也沒有作用，和 `<select>` 的清單一樣。`Esc`、點別的地方、捲動、切分頁、視窗失去焦點或改變大小都算不給；點別的地方時，那一下網頁照樣收到。
- 同一份文件連叫幾次，共用同一個選單；別的文件要讀就先 reject。
- 按了才讀系統剪貼簿，之前不讀，內容不會先進 renderer。
- Browser 記得剪貼簿最後一次是哪個 origin 寫的，還沒被別人改過而且同源就直接給。Windows 和 macOS 看系統的變更計數，不先讀內容；Linux 沒有計數，上次寫的就是同一個 origin 時，Browser 讀出來和它寫的比（只記雜湊），一樣才給（`details.md` 的「剪貼簿被改過沒有」）。
- macOS 的使用者可以在系統設定裡一律不准 machopo 讀剪貼簿：讀之前先看，不准就拒絕，不出現「Paste」。

### 測試

- 單元測試：每個 `query()` 的名字在 secure、不 secure、跨源 iframe 各回什麼；`Notification.permission` 和 `query()` 一致；`checkVisibility()` 的每種情形；文字控制項和 shadow tree 裡的 `caretPositionFromPoint()`；每個 ARIA 屬性的名字對應（漏一個或打錯時要抓得到）。
- 整合測試（`shell` 的假剪貼簿，不碰真的）：沒有手勢、沒有焦點、背景的分頁、沒有 `allow` 的跨源 iframe 都寫不進也讀不到；**偽造的 renderer 訊息**也一樣。
- `estimate()`：別的 origin 的資料不算進來；同一個網站在不同的最上層網站底下分開算；磁碟不到、剛好、超過 10 GiB 時的 `quota`；寫到磁碟滿時是 `QuotaExceededError`，整個 transaction 都沒有存進去。
- 縮檔：刪掉大半之後關掉，檔案變小、內容和 blob 都還在；縮到一半有人要開、要刪、要清掉整個網站、要結束；空間不夠時不縮；當機留下的半份檔案下次啟動清掉。
- 情境：點「貼上」的按鈕，選單出現，點 Paste、按 `Esc`、切分頁三種結果；同源的頁面自己放的不問，之後被別的網站改過就要問；跨源的 iframe 有沒有 `allow`。被別的程式改過的，用假的剪貼簿在整合測試裡看。
- WPT：`permissions/`、`clipboard-apis/` 的文字部分、`storage/` 的 `estimate`、`css/cssom/` 的 `caret*`、`html/dom/` 的 `aria-attribute-reflection*` 加進清單。
- 手動：三個平台上，從 machopo 複製到別的程式和反過來；選單的位置。

### 分階段

1. **只在 renderer 的三個**：第 1 節。沒有新訊息，可以先 merge。
2. **`permissions.query()` 和 `Notification`**：第 2 節。做完最常見的兩個 `TypeError` 就沒有了。
3. **`navigator.storage`**：第 3 節。
4. **剪貼簿**：第 4 節，唯一要改 `shell` 畫面的一段。先寫後讀。

## 缺點

- `query()` 說 `geolocation` 是 `denied`，網頁可能顯示「請到設定打開定位」，而 machopo 沒有那個設定。
- 每多一個功能要記得改 `query()` 的表；漏了會說 `denied`，頁面就不會去用新功能。
- 剪貼簿多了兩條不靠 `ClipboardToken` 的路，Browser 的檢查要跟著守。

## 理由和其他做法

每一項選了什麼、為什麼在「已決定的事項」，三家的比較在 `details.md`。整體的：

- **只補會讓 script 中斷的名字、一律回空值**：最快，但「複製」按鈕看起來成功、其實沒有複製，比丟例外更糟。
- **每個 API 一份 RFC**：每個都小，卻共用同一個問題（machopo 沒有的功能要怎麼說），分開會各答各的。

## 先例

Chromium、Firefox、WebKit 的 `main`（2026-12-29 讀的原始碼）和 Chrome 159 實際的回答，逐項的比較在 `details.md`。照 Chrome 的：收哪些名字、錯誤的種類和順序、`estimate()` 的算法、`Notification` 被拒絕時的樣子。讀寫剪貼簿的規則照 Firefox 和 Safari。

[RFC 0276](../0276-js-dialogs-and-external-protocols/README.md) 的卡片也有「剛出現時不收點擊」，兩邊用同一個時間。

## 已決定的事項

2026-12-29，使用者決定。

1. **`query()` 對 machopo 沒有的功能答 `denied`**：Chrome 收的名字都收，沒有的功能一律 `denied`，當成使用者全部拒絕。理由：21% 的頁面會呼叫，沒有接錯誤的不會中斷，頁面會改走別的路；也和現在的 `geolocation`（每次都答「使用者拒絕」）、`Notification.permission` 一致。不選 `prompt`：頁面會一直邀請使用者打開永遠打不開的東西。不選 `TypeError`：Chromium、Firefox、WebKit 對自己沒有的功能是這樣，但它們缺的是少見的，machopo 缺的正好是三家都有、網頁常常不接錯誤的那幾個。代價是頁面可能叫使用者去設定打開，而 machopo 沒有那個設定。
2. **讀剪貼簿每次都在滑鼠旁邊出現「Paste」，點了才給，不記住**：照 Firefox 和 Safari，剪貼簿規範寫的也是這種；同源的頁面自己放的不問。理由：一次只給一次，沒有權限要存、要收回，頁面不能在背後讀到剛從密碼管理程式複製的東西；用得到現有的 `PopupMenu`。不選「問一次並記住」（Chromium）：允許之後頁面有焦點時隨時讀得到，還要做管理的畫面。不選「一律拒絕」：「貼上」按鈕沒有反應。代價是使用者每次多點一下，按下按鈕後等太久才讀的頁面會被拒絕。
3. **使用者 5 秒內沒有按過就不能寫剪貼簿**：照 Firefox 和 Safari，沒有 transient activation 時 `writeText()` 以 `NotAllowedError` 拒絕；有的直接寫、不問，三家都一樣。`query()` 的 `clipboard-write` 帶 `allowWithoutGesture: true` 或 `allowWithoutSanitization: true` 時因此答 `denied`。理由：頁面不能在使用者沒有動作時換掉剪貼簿裡的東西，也不會自己跳出選單。不選「問使用者」（Chromium）：第 2 條不記住答案，每次都要問。不選「照樣寫」：三家都不這樣。代價是按下去之後等超過 5 秒才複製的頁面會失敗，而常見的備案 `document.execCommand("copy")` machopo 沒有。
4. **`estimate()` 的 `usage` 照實說，`quota` 是 `usage` 加 10 GiB；磁碟不到 10 GiB 時改加磁碟大小**：和 Chromium 一樣，磁碟大小往上取到整數 GiB。理由：10 GiB 以上的磁碟加的都一樣，看不出大小；更小的磁碟不會報一個遠超過整顆磁碟的數字。代價是更小的磁碟看得出是幾 GiB。不選「一律 10 GiB」：小磁碟上差太多。不選「照磁碟的比例」（Firefox 是 10%，最多 10 GiB；WebKit 的預設是 60%）：看得出磁碟大小，而 machopo 沒有真的上限，數字一樣不準。不選「`usage` 加雜訊」：雜訊防的是用大小猜跨源的回應，machopo 沒有 Cache API，猜不了。
5. **ARIA 的元素版先不做**：這份只做 `role` 和 43 個字串的；`ariaLabelledByElements` 等 8 個等 `ElementInternals`（R8）或無障礙樹。理由：字串版會改到屬性，網站的 CSS 看得到；元素版是給螢幕報讀軟體的，machopo 沒有無障礙樹，現在做了沒有看得到的效果，而 `ElementInternals` 有同樣的 8 個。不選「在第 1 段一起做」。代價是 `html/dom/aria-element-reflection*.html` 先不會過。
6. **`storage-access` 改變時，Browser 直接通知每個相符的 iframe，不必登記**：照 Firefox。理由：會變的只有這一種權限，改變又很少發生；只要一則新的訊息，Browser 不必記誰在聽，也沒有一份由 renderer 控制、要設上限的清單。收回時本來就要走過每個分頁。不選「有人在聽才登記」（Chromium、WebKit）：要三則訊息，還要處理換頁和 renderer 當掉時的清理，省下的只是幾則很少送的訊息。不選「先不發 `change`」：使用者收回之後，頁面還以為有權限。代價是沒在聽的 iframe 也會收到一則；之後有常常改變的權限時要再看一次。
7. **自動化的 Set Permission 只收背後真的有功能的權限**：`storage-access`、`screen-wake-lock`、`clipboard-read`、`clipboard-write`，其他回錯誤。理由：設得成功就代表功能真的照著動；Chromium 和 Firefox 也只收自己認得的名字，那些背後都有功能。`screen-wake-lock` machopo 本來就有，它的 WPT 有 30 項卡在這裡。不選「`query()` 認得的都收」：定位設成 `granted` 之後 `query()` 說可以、真的去要還是被拒絕，測試會以為 machopo 有這個功能。不選「只收 `storage-access` 和剪貼簿」：wake lock 的測試繼續不過。代價是 `permissions/` 裡 9 項借 `geolocation` 測 `change` 的跑不了，同樣的行為用 `storage-access` 自己寫測試。

8. **頁面刪掉資料後，`estimate()` 的 `usage` 馬上變小，檔案也縮**：照 Chrome，`usage` 不算檔案裡空的頁，資料庫關掉時空的佔 1/3 以上就縮檔。理由：頁面清完東西看得到效果，不會以為沒清掉而一直刪；磁碟空間真的還給系統。不選「變小，檔案不縮」：清掉的空間只有同一個資料庫能再用。不選「不變小」（WebKit；這份原本寫的「檔案大小總和」）：清過資料的頁面以為空間還被佔著。代價是 IndexedDB 要多一條 thread 和一套取消的規則，縮檔時暫時多用一份的空間；連線一直開著的資料庫不會縮，要等它關掉。
9. **「Paste」出現 0.5 秒之後才能點，之前是灰色**：時間是系統的雙擊間隔，和 Chromium 防誤按的元件、RFC 0276 的卡片同一套規則。理由：選單就在滑鼠旁邊，連點兩下的第二下不能剛好把剪貼簿交出去，頁面叫人一直點也不行；正常使用幾乎感覺不到。不選「1 秒」（Firefox）：每次都看得出要等，多擋的不多。不選「馬上能點」（WebKit）：擋不住連點。代價是很快就去點「Paste」的人要再點一次。
10. **Linux 上比內容，判斷剪貼簿裡還是不是同一個網站自己放的字**：Browser 讀出來和那個網站上次寫的比，一樣才不問。理由：給出去的一定是它自己寫過的字，不可能把別的程式的交出去；規則和平台無關，用假的剪貼簿就測得到。不選「聽系統的通知」（三家的 Linux 版）：多一條 X11 連線和一條 thread，只有真的 Linux 上測得到，通知慢到時還可能給錯。不選「每次都問」：使用者在 Linux 上白白多點一次。代價是放剪貼簿的程式卡住時最多等 4 秒，和現在按 `Ctrl+V` 一樣。
11. **macOS 也用自己畫的「Paste」，系統設成不准時拒絕**：照 Chromium 看 `NSPasteboard.accessBehavior`（macOS 15.4 起），是「一律不准」就以 `NotAllowedError` 拒絕，其他的照樣讀，系統要問就讓它問。理由：三個平台同一個選單、同一套測試，網頁也分得出「不准」和「空的」。不選「用系統的選單」（WebKit）：要 macOS 專用的 `unsafe` 和另一套測試，系統會不會因此不問也沒有證實。不選「先不處理」：設成不准時網頁會以為剪貼簿是空的。不選「系統會問時就不出現 Paste」：系統現在還沒有真的在問，網頁會不經同意就讀到。代價是 Apple 打開這個功能之後可能問兩次，要在 Mac 上看過再決定要不要換。

## 待決定

無。

## 之後的可能

- `ClipboardItem`、`read()`、`write()`：先是 `text/plain` 和 `text/html`，再來是圖片。
- 每個網站的容量上限和自動清除；那時 `quota` 改成真的，`persist()` 也有意義。
- 定位、通知、相機：做了就改第 2 節的表，並用同一套方式問使用者。
- 網站權限的設定頁。

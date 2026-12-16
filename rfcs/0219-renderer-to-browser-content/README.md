# RFC 0219：renderer 送給 Browser 的大內容（B2）

- 開始日期：2026-12-16
- 狀態：✅ 已完成：2026-12-16（驗收和做過的檢查在 [`progress.md`](progress.md)）
- 路線圖：[RFC 0203](../0203-process-boundary-roadmap/README.md) 的 B2（`roadmap.md` 的「軌道 B：大的資料怎麼走」）。依賴 A1（[RFC 0211](../0211-request-results-and-budgets/README.md)），用 [RFC 0217](../0217-data-pipe-ring/README.md) 的 ring。
- 細節：[`details.md`](details.md)（今天的程式、三家的做法、讀了哪些原始碼）

## 摘要

`fetch()`、XHR 上傳的 body 和 `URL.createObjectURL()` 的 blob，今天整個放在一則訊息裡交給 Browser，Browser 留著它。這份改成：

- **拉的把手**：位元組留在 renderer，訊息裡只帶一個把手和長度（Chromium 的 `DataPipeGetter` 的形狀）。Browser 要讀的時候自己做一塊 renderer 可寫的 ring、開一條 pipe，renderer 的 IO thread 照額度把位元組寫進去。
- **上傳**：超過 64 KiB 的 body 帶把手。Browser 每一次送出請求都拉一次，轉址、401 和 keep-alive 重試時再拉。Browser 只留 ring 和連線還沒寫出去的那一段，不收齊 body，不需要新的預算。
  - 連線還沒寫出去的：hyper 收到 408 KiB 才停止要下一塊，每個上傳最多約 470 KiB。第 2a 段的情境量到的（伺服器不讀時，128 個上傳約 60 MiB），今天的串流上傳也是這樣，reqwest 沒有開放這個上限。
- **`createObjectURL()`**：Browser 在登記時用把手拉一次，放進 blob storage，記在那個 renderer 的 blob 預算上（Chromium 的形狀）。讀網址和今天一樣不靠 renderer；還在拉的時候，讀的人等著。

renderer 自己開 pipe 的規則不變（還是不能），所以 pipe 的容量和條數都由 Browser 決定。另外，`ipc` 擋兩個放大：

- 一則訊息重複引用同一塊 region；
- 沒有回報 `Mapped` 的 lane 佔著 Browser 的 fd。

結果（Linux，`progress.md` 的「驗收」）：四個情境通過，200 MiB 的上傳和同時三個 100 MiB 的上傳 Browser 都只多 2–3 MiB，200 MiB 的 blob 網址讀得到（Browser 多 203 MiB，算在 renderer 的預算上）。和起點比，`upload-body` 的吞吐量約兩倍、`object-url-fetch` 多約三成，`small-uploads` 和 `bench.py ipc` 其他的 case 區間重疊（第 13 條）。

## 動機

做之前的情況（`details.md` 的「今天的程式」，實測在 RFC 0203 的 `details.md`；這一節和「詳細設計」說的今天，都是做之前）：

- **128 MiB 以上送不出去**：
  - `fetch()` 和 XHR 的上傳是網路錯誤，Chrome 成功；
  - `createObjectURL()` 的網址不存在，讀它的都是網路錯誤。
- **Browser 的記憶體跟著頁面長**：
  - 上傳時 Browser 多約 body 的 2.4 倍，同時三個 100 MiB 的上傳多約 700 MiB；
  - `createObjectURL()` 的內容整個留在 Browser，不算進任何預算。
- **正常的頁面讓 renderer 沒了**：同時排著的大上傳或大 blob 網址合計超過 256 MiB 時，佇列滿，通道關掉。
- **`ipc` 的兩個放大**（讀程式得到的）：
  - 一則訊息重複引用同一塊 region，Browser 就複製幾次；
  - renderer 一直要 lane 的 region、不回 `Mapped`，Browser 最多替它拿著 1,024 個 fd。

用 RFC 0203 的規則說：

- `FetchResource` 和 `FetchResourceSync` 的 body 違反規則 1（大小有界）和 3（有預算）；
- `RegisterBlobUrl` 違反規則 1、2（送的結果丟掉）、3、7。

### 目標

1. 上傳的 body 和 `createObjectURL()` 的內容沒有「一則訊息」的上限。`tests/boundary/` 的四個情境轉成通過：
   - `upload-over-a-message`
   - `uploads-at-once`
   - `object-urls-at-once`
   - `blob-fetch-over-a-message`
2. Browser 替這些內容留的有上限（規則 3）：上傳只有 ring，不隨 body 的大小長；blob 網址的內容算進每個 renderer 256 MiB 的 blob 預算，超過的網址讀不到。
3. 307、308 轉址、401 的 Basic 驗證和 keep-alive 重試，照今天一樣送得出去。
4. renderer 不能開 pipe 的規則不變；`ipc` 擋重複引用 region、限制還沒 `Mapped` 的 lane。
5. 協定進 TLA+，額度的算術進 Verus（`roadmap.md` 的「哪幾份需要模型或證明」）。
6. 小的上傳不比今天慢，大的上傳和讀 blob 網址的吞吐量不比今天差（RFC 0203 路線圖這一層的選擇第 6 條：先量基準）。
7. 碰到的訊息從 `sanity.py` 的 `legacy_unbounded` 清單劃掉：
   - `ResourceRequest` 的 `body` 和 `body_parts`（合成一個 `body`，第 9 條）；
   - `BlobUrlData::Data`。

   `RequestBodyPart::Data` 原本也在這裡；第 9 條之後它只有表單的 `PostData` 用，表單不在範圍內，留著。

### 不在範圍內

- **`ReadableStream` 當上傳的 body**：今天是 TypeError。這是功能，不是邊界的問題（「之後的可能」）。
- **表單送出的 POST**（`BeginNavigation`）：有 64 MiB 的上限，兩邊都檢查。Browser 要留著它給重新載入和上一頁用。
- **`postMessage`、`BroadcastChannel`、port 的大內容**：B4。它可以用這份的把手（「之後的可能」）。
- **組成的 blob**（`new Blob([Browser 那邊的 blob, 記憶體裡的位元組])`）登記時記憶體的那幾段：有 64 MiB 的上限，算進預算，不動。
- **XHR 上傳的 `progress` 事件**：今天在回應的開頭到時一次合成（「之後的可能」）。
- **同時進行中的請求和連線的個數**：C2。
- **`--single-process`**：兩端在同一個 process，把手直接拿著位元組，不變。
- **做的時候發現的新問題**：照 RFC 0203 的「已決定的事項」第 5 條，記進 `docs/limitations.md`、加一個情境，不加進這份。盤點時讀到一件，還沒確認：IndexedDB 寫入的 blob，記憶體裡的那幾段不算進 blob 的預算。

### 預計解決的 `docs/limitations.md` 條目

- 「隔離」：
  - 「被攻破的 renderer 做得到、Browser 沒有擋的」裡的兩項：一則訊息可重複引用同一塊 region；未回報 `Mapped` 的 lane 上限為 1,024 個 fd。
  - 「頁面的內容能讓 Browser 的記憶體沒有上限地長」裡 `URL.createObjectURL()` 的那一句。
- 「網路」：
  - 「反方向不是」那幾句（上傳的 body 整個放在一則訊息裡，Browser 多約 2.4 倍）；
  - 「放不進一則訊息（128 MiB）的內容是網路錯誤」裡上傳和 `createObjectURL` 的部分。
- 「`Blob`」：「`URL.createObjectURL` 送給 Browser 的內容不算」，改成算。

### 和其他 RFC 的先後

- **B1**（[RFC 0215](../0215-subresource-response-bodies/README.md)）和 RFC 0217 已經做完。這份用它們的 ring、`BlobSource` 和 `UploadBody`。
- **B5** 用這份定下來的「renderer 送給 Browser 的大內容怎麼走」。
- **A3** 等這份把 `blob:` 定型。
- **A4**（[RFC 0218](../0218-bad-message-guards-and-interleaving/README.md)）和這份同時在做（2026-12-16 確認的做法）：第 0 段和第 1 段只動 `ipc`、`crates/ipc/tla` 和 `bench.py ipc`，A4 不碰；第 2 段和 A4 都改 `ResourceRequest`、renderer 的 `fetch_resource_request`、`RegisterBlobUrl` 的處理和 `sanity.py` 的計數，所以等 A4 merge（`a2e25ba3`）之後，這份 rebase 到它上面才做第 2 段。

## 設計概要

**給網頁的作者**：

- 200 MiB 的 `fetch()` 上傳成功。
- 一個 200 MiB 的 blob 的 `createObjectURL()` 網址讀得到。
- 同時三個 100 MiB 的上傳，Browser 不會長 300 MiB 以上。
- 一個 renderer 的 blob 超過 256 MiB 時，超過的那個網址讀不到，讀它是網路錯誤。這裡的 256 MiB 是網址的內容和給了別人的 blob 一起算。Chrome 也有上限，是整個 profile 一份，實測約 500 MiB。
- 一個 renderer 同時在被拉的內容用完 ring 的上限時（第 4 條），之後的那個請求是網路錯誤，網址是讀不到。下載的 pipe 已經是這樣。

**給之後改這部分程式的人**：

- **把手**（`ipc::getter` 的 `Getter`，新的；Chromium 的 `network::mojom::DataPipeGetter`）：
  - 送的一方用 `Bytes` 做一個把手，放進訊息。
  - 收的一方拿到的把手有 `len()`，和 `read(offset, len) -> Consumer`。
  - 編碼時，送的那一端把位元組記在它的端點上，給一個編號。收的一方放掉最後一個把手時，告訴送的那一端放掉位元組。
  - 和 `Consumer` 一樣，只有 `ipc` 的 codec 編得了。
- **拉**：Browser 的 `read`：
  - 從「renderer 寫的 ring」的池子拿一塊，或建一塊（`create(len, true)`）；
  - 開一條讀的 pipe，告訴 renderer「這個把手的這一段寫進這條 pipe」；
  - renderer 的 IO thread 照今天的額度（`core::credit`）寫 ring，送 `PipeData`；
  - Browser 讀的一方從 ring 複製出來，和 RFC 0217 的讀法一樣。
- **上傳**：
  - 64 KiB 以下的 body 照舊放在訊息裡（第 2 條）。
  - 更大的帶把手。Browser 把它包成 `net` 的 `BlobSource`，放進 `UploadBody`，每一次嘗試 `open_range` 一次，轉址和重試不用另外處理。
  - renderer 不再把 body 複製進 `BigBuffer`。
- **blob 網址**：`RegisterBlobUrl` 帶記憶體裡的 blob 時改帶把手（第 3 條）。
  - Browser 收到時拉一次，放進 blob storage（`reserve_bytes_for` 先扣那個 renderer 和 partition 的預算，收齊後 `fill_from` 放進去，扣的跟著 blob）。
  - 拉完之前，`BlobUrlRegistry` 放一個「還在拉」的項目，讀的載入等它。
- **`ipc` 的兩個放大**：
  - codec 拒絕一則訊息裡出現兩次的 region 編號（壞訊息）；
  - 還沒 `Mapped` 的 lane region 每條通道最多 16 塊，超過的不給；renderer 照今天沒有 lane 的 region 時的路送那則訊息（第 4 條）。

## 詳細設計

照「已決定的事項」寫。

### 把手（`ipc::getter`）

放在自己的模組，不放進 `ipc::data_pipe`：它不是一條管道，而是「每次要時開一條」的東西，自己有序列化的名字、thread-local 和 `Pull` 的介面。

- **送的一方**：
  - 用 `Bytes` 做（renderer 已經有的 `Arc<[u8]>` 包成 `Bytes`，不複製）。
  - 編碼時，codec 在送的那一端記下「編號 → `Bytes`」，訊息裡放編號和長度。
  - 編號照 pipe 的規則：每條通道遞增、不重複用。
- **收的一方**：
  - 解碼時檢查編號是新的，重複或倒退的是壞訊息。
  - 把手可以 clone，最後一個放掉時送 `GetterReleased { getter }`。這一處用 `Arc` 計數，理由是 `net` 的 `UploadBody` 把它當 `Arc<dyn BlobSource>` 拿著：一個上傳的每一次嘗試都用它，嘗試在 `net` 的 tokio thread 上，什麼時候放由請求什麼時候結束決定。
- **`read(offset, len)`**：
  - `offset + len` 超過長度時回錯誤（Verus，第 5 條）。
  - 否則開一條讀的 pipe，回它的 `Consumer`。
  - 不等 renderer：pipe 先開，位元組陸續到。
- **送的那一端收到 `GetterRead { getter, pipe, ring, offset, len }`**：
  - IO thread 用那一段的 `Bytes`（`slice`，不複製）當來源，照今天的 `feed_pipes` 寫進 ring。
  - 寫完送 `PipeEnded`。
  - 不認得的把手（已經放掉的）或範圍不對的，是壞訊息。
- **同步的 XHR**：renderer 的 main thread 停在等待裡也拉得到，因為寫 ring 的是 IO thread。

### renderer 寫的 ring（`endpoint`、`core::region`）

- 和 RFC 0217 的 ring 一樣：
  - 照長度選大小，容量 512 KiB；
  - 用完回到池子，空著的超過 8 MiB 就放掉。
- 和 RFC 0217 的 ring 不一樣：
  - 這一種 renderer 可寫，Browser 只讀。
  - 另外一個池子：ring 不能換方向，而且一邊用完不擠掉另一邊。
  - 每個 renderer 合計最多 64 MiB（第 4 條）。
- **handle 怎麼給**（第 8 條）：新建的 ring 先用一則控制訊息 `RingGranted { number, len }` 送 handle，同一把鎖底下再送 `GetterRead`；重用的不再送。renderer 把它放進自己寫的 ring 的表，不放進放訊息的池子。
  - 寫成自己的一則，不是 `Granted` 多一種：`Granted` 的 `writable` 是一個位元組的真假，分「放進表」和「放進池子」兩條路；再多一種要把它改成三種值，`Granted` 的格式和兩端處理它的程式都要跟著改。另一則訊息不動 `Granted`。
  - 和 `Granted` 一樣不另外檢查是哪一端收到：能附 handle 的一端收不到對方的 handle，沒有 handle 就是壞訊息。
- **ring 什麼時候回到池子**：ring 是讀的一方（Browser）的，寫的是 renderer。所以 Browser 讀完或關掉 pipe 之後，要等 renderer 的回答才能把 ring 給下一條：
  - Browser 讀到結尾（收過 `PipeEnded` 而且讀完）：renderer 已經不會再寫，ring 馬上回池子。
  - Browser 先關（`PipeClosed`）：renderer 收到後停下來，回 `PipeEnded`，之後 ring 才回池子。
- **不守規矩的 renderer**：
  - 回答之後還寫：ring 只屬於這個 renderer 的通道，寫壞的只是它自己下一次被拉的內容。Browser 照 RFC 0217 的規則只複製出來、只信數量。
  - 寫的數量超過額度：`PipeOverrun`，壞訊息（今天的檢查）。
- **IO thread 找管道的額度**（第 4 條）：每一輪對每條在餵的管道找一次它的額度，原本是在開著的管道裡線性搜尋，1,000 條閒著的管道時一來一回從約 6 µs 變成 129 µs。開著的管道本來就照編號遞增加進去，關掉時保持其餘的順序（`Vec::remove`），就能二分搜尋，不多一個要維護的索引：1,000 條時是 20 µs，每條閒著的管道每一輪約 15 ns（`progress.md` 的第 1c 段）。
- **`unsafe`**：Browser 讀 renderer 寫的共用記憶體，今天的訊息 region 已經這樣做（`Table::read`）。照同一個 `soundness.md` 的不變式，論證寫在 `crates/ipc/soundness.md`。

### 上傳（`protocol`、`renderer`、`browser`、`net`）

- **`protocol`**：`ResourceRequest` 的 `body` 和 `body_parts` 合成一個有界的 `body`（第 9 條）：
  - 一塊放在訊息裡的位元組，合計最多 64 KiB（`BoundedBigBuffer`）；
  - 最多 4,096 段，每段是「訊息裡接下來 n 個位元組」「把手」「Browser 的 blob 的一段」「`Broken`」之一。

  `legacy_unbounded` 的標註拿掉，「兩個都有」的壞訊息跟著沒有。
- **renderer**：
  - `fetch_resource_request` 照長度選：放在訊息裡的合計 64 KiB 以下（含）複製進訊息；一段放進去會超過的，那一段做把手。
  - window、worker、同步 XHR、`sendBeacon()` 和 keepalive 走同一個函式。keepalive 每個 context 合計最多 64 KiB，所以一定放在訊息裡；renderer 走了它還要送得出去，這是第 2 條選 64 KiB 的理由之一。
- **Browser**：`handle_fetch_resource` 把每一種 body 變成 `UploadBody`：訊息裡的位元組是不複製的 `Bytes`，把手包成實作 `net::BlobSource` 的型別。導覽的表單 POST 也給 `UploadBody`。
- **`net`**：只剩 `UploadBody` 一條路，它已經每一次嘗試 `open_range`。整個 body 只有一段位元組時，把那塊 `Bytes` 直接給 reqwest，不經過 stream、不複製（第 10 條）。
- **頁面看到的**：拉不到時，請求是網路錯誤。拉不到的情況有：ring 用完、renderer 寫得比長度少、通道沒了。

### `createObjectURL()`

- **renderer**：`to_blob_url_data` 對記憶體裡的 blob 改帶把手，不分大小；Browser 那邊的 blob 照舊帶參照。
- **Browser 收到時**：
  - 先在 `BlobUrlRegistry` 放一個「還在拉」的項目，網址從這時起就在。`img.src = URL.createObjectURL(blob)` 會立刻讀。
  - 照長度向那個 renderer 的 blob 預算（A1 的 `RendererBudget`）和 partition 的預算先扣（第 11 條）。扣不到的網址直接是 `Broken`，不拉。
  - 扣到的用把手拉一次，收齊後連同扣好的放進 blob storage，項目換成 `BlobContent::Source`，放掉把手。
  - 拉的過程中失敗（ring 用完、renderer 寫得比長度少、通道沒了）：項目換成 `Broken`，扣的退回。
- **讀網址的載入**：
  - 項目還在拉時，等它換成 `Source` 或 `Broken`。Chromium 的 blob 在搬的時候，讀的人也等。
  - 之後和今天一樣從 blob storage 讀，不靠 renderer。
- **撤銷和 renderer 結束**：
  - 項目照今天拿掉。已經在等的載入照樣等到拉完（第 12 條）；沒有載入在等時，還在拉的那條 pipe 關掉，扣的退回。
  - renderer 結束時拉不完（位元組在 renderer 裡），在等的載入是網路錯誤。做之前讀得完；只差在拉的那段時間，記在 `docs/limitations.md`（Chromium 的 blob 搬到一半來源沒了，讀的人也是錯誤：`ERR_BLOB_SOURCE_DIED_IN_TRANSIT`）。
  - 已經在讀的載入拿著自己的那一份 `BlobSource`，讀得完。這和今天 Browser 那邊的 blob 的網址一樣。
- **送的結果**：拉的把手讓訊息很小，但送不出去（通道沒了）的時候還是不能丟掉結果。這一處從 `LET_UNDERSCORE_EXPECT_ALLOWED` 劃掉，送不出去時 renderer 不把網址記成在（規則 2）。

### `ipc` 的兩個放大

- **重複的 region**：
  - `codec` 解碼一則訊息時記下引用過的 region 編號，同一個出現第二次就是壞訊息（`BadMessage`，新的理由）。
  - 一則訊息引用的 region 不多，用小的陣列記。
  - 三家都是「一個 handle 在一則訊息裡只能用一次」（`details.md`）。
- **還沒 `Mapped` 的 lane**：
  - 收到 `LaneWanted` 時數 `pending` 還在的 region，加上 `wanted` 裡排著的，到 16 塊（`MAX_UNMAPPED_LANE_REGIONS`）就不排。
  - 只在這一處擋：region 只從 `wanted` 做出來，所以這一處同時限住還沒回的 region 和排著的要求。在 `grant_lane` 另外擋是多一處等價的檢查。一次讀進很多則 `LaneWanted` 時（socket 一次讀到的），它們在同一輪排進 `wanted`、輪結束時才做，所以只數 `pending` 擋不住。
  - renderer 收到 `LaneGranted` 就回 `Mapped`（`endpoint.rs`），所以守規矩的 renderer 同時還沒回的，只有路上的那幾塊。
  - 沒給的，送的那一方照今天沒有 lane 的 region 時的路：放進通道的 region 或訊息裡，由 Browser 轉送時複製（`endpoint.rs` 的 `Placing::place`），不等。

### 失敗

| 情況 | 結果 |
| --- | --- |
| ring 用完或建不出來 | `read` 回錯誤：上傳是網路錯誤，網址是 `Broken` |
| blob 網址超過 renderer 的預算 | 網址是 `Broken`，讀它是網路錯誤；renderer 照常 |
| renderer 寫的比長度少就結束 | `UploadBody` 的檢查（今天的），`BlobError::NotReadable`，網路錯誤 |
| 通道沒了 | 讀的 pipe 提早結束，同上；請求和網址的主人本來就不在了 |
| renderer 寫的超過額度 | `PipeOverrun`，壞訊息（今天的） |
| renderer 對不認得的把手或範圍回答，或用了 Browser 沒開的 pipe | 壞訊息 |
| renderer 一直不寫 | 那個上傳停住，佔著一條連線；網址停在「還在拉」，讀它的載入等著。都沒有逾時（「缺點」） |

### 測試

- **證明**：Verus（第 5 條）。
  - ring 的池子的額度：兩種 ring 都用，合計不超過上限，加減不溢位；
  - 把手的範圍算術。
- **模型**：TLA+（第 5、7 條）。
  - `crates/ipc/tla/Pipe.tla` 加上「寫的一方不可信」和「ring 是讀的一方的」兩個常數：
    - 寫的超過額度一定被抓到；
    - 讀的不讀到沒寫的；
    - ring 等寫的一方回答之後才給下一條；
    - 守規矩的兩方不卡住。
  - 把手的生命週期另外寫一個 `Getter.tla`（放在 `crates/ipc/tla/`）：放掉之後不會再被拉；通道斷了兩邊都放。
- **單元測試、Miri、fuzz**：
  - 把手、renderer 寫的 ring 的池子、重複的 region、lane 的上限各有單元測試；
  - blob 網址「還在拉」的四種交錯各有單元測試（第 5 條）；
  - `test.py ipc miri`；
  - `endpoint`、`region` 兩個 fuzzer 加上不可信的寫的一方：
    - `endpoint`：fuzzer 是送把手、被拉的 child，任意的 `PipeData`、`PipeEnded`、ring 裡的位元組；host 照輸入拉任何一段、放掉把手、讀；
    - `region`：ring 照對方給的編號拿（`take_number`）、被對方收回（`remove`）。
  - `pipe` fuzzer 實作時不加（2026-12-16）：它的讀的一端是 RFC 0217 第 2a 段之前的樣子（收到 `PipeData` 就從 ring 複製出來），端點用的 `data_pipe::ring` 只在 crate 裡面建得了，fuzz target 叫不到。加在這裡測到的是 fuzzer 自己的模型；真的讀的一端對著不可信的寫的一方，由 `endpoint` fuzzer 走。
- **跨 process**：
  - 真的 child process 的把手拉兩次、拉一段，ring 是平台的「對方寫」的共用記憶體（`crates/ipc/tests/it/` 的 `getter::process`）；
  - renderer 是 process 時上傳拉得到、307 轉址再拉一次（`shell` 的整合測試）；
  - renderer 寫沒拉過的管道、一則訊息重複引用 region 是壞訊息：假的 child 送真的訊息給真的 host（`ipc` 的整合測試），因為守規矩的 child 不會這樣送。
- **Browser 收 renderer 訊息的 fuzzer**（`test.py browser fuzz`）在第 2a、2b 段各跑一次。
- **熱路徑**：`docs/hot-paths.md` 加兩列，各有計數測試（`crates/shell/tests/it/hot_paths.rs`）：
  - 「`fetch()` 上傳 1 MiB」：訊息數和複製次數；
  - 「登記並讀 1 MiB 的 blob 網址」。
- **壓力測試**（`test.py boundary`）：
  - 四個情境改成預期通過：
    - 上傳的兩個，Browser 長的不超過 ring 的上限加上雜項；
    - 網址的兩個，不超過 renderer 的 blob 預算加上 ring。
  - 加的情境：
    - 超過 ring 的上限的上傳是網路錯誤：用真的上限，同時 140 個停住的 8 MiB 上傳（同一個 blob，renderer 只有一份），幾秒跑完，不需要測試用的設定（第 2a 段改的，原本是測試裡把上限調小）；
    - `sendBeacon()` 和 keepalive 走訊息：做成編譯期檢查（keepalive 的額度放得進訊息）和單元測試，frame 拿掉之後的 beacon 已經有 `shell` 的測試，不另加情境（第 2a 段改的）；
    - 同步 XHR 上傳 200 MiB；
    - 網址合計超過 renderer 的預算時，超過的讀不到、renderer 照常：不另加情境，`object-urls-at-once`（十個 100 MiB）就是這個情況，它的頁面加兩項檢查，第一個網址讀得到、第十個讀不到（第 2c 段改的，2026-12-16 確認：browser 的單元測試的把手是 Browser 自己的，這兩項是真的跨 process 拉）。Chrome 也讀不到第十個，但留約 540 MiB，超過這個情境的記憶體上限（320 MiB，machopo 一個 renderer 的預算加 ring），情境的註解寫明。
- **量測**：`bench.py ipc` 加三個 case，第 0 段先量做之前的 machopo 和 Chrome，第 2c 段和起點一起 build、輪流量（`--against`，第 6、13 條）：
  - `upload-body`：一個 64 MiB 的 `fetch()` 上傳，MiB/s；
  - `small-uploads`：一個接一個的 256 KiB 上傳，µs 一個；
  - `object-url-fetch`：`createObjectURL()` 一個 64 MiB 的記憶體裡的 blob、立刻 `fetch()` 它，MiB/s（拉進 Browser 和讀出來）。
- **WPT**：在本機跑 `fetch/`、`xhr/`、`FileAPI/`（含 `createObjectURL` 的 `FileAPI/url/`）、`beacon/`，第 2b 段加上 `workers/`。
- **mutation test**：每一段的新行為。

### 分階段

| 段 | 內容 | 做完時看得到的 |
| --- | --- | --- |
| 0 | `bench.py ipc` 加三個 case，量今天的 machopo 和 Chrome | 基準的數字在 `progress.md` |
| 1a | `ipc` 的兩個放大：重複的 region、lane 的上限；測試、fuzz | 兩條限制拿掉；行為不變 |
| 1b | 把手、renderer 寫的 ring 的池子（Verus）、訊息、IO thread 寫、放掉；TLA+、Miri、fuzz、`soundness.md` | `ipc` 的測試和證明過；上層還沒用 |
| 1c | 量 IO thread 每一輪掃 pipe 的成本（第 4 條）；有差才改 | 量到的數字；改或不改的理由 |
| 2a | 上傳走把手：`protocol` 的型別、renderer、Browser、熱路徑的計數 | `upload-over-a-message`、`uploads-at-once` 通過 |
| 2b | `createObjectURL()` 走把手：登記時拉進 blob storage、還在拉的項目、預算、送的結果不丟 | `object-urls-at-once`、`blob-fetch-over-a-message` 通過 |
| 2c | 量和驗收（第 6 條），收尾 | 驗收的數字；`docs/` 更新 |

## 缺點

- **`ipc` 多一個原語和一種 region 的用法**：Browser 做、renderer 寫、Browser 讀的 ring，加上跨通道的把手。比今天多一組訊息（`RingGranted`、`GetterRead`、`GetterReleased`）和一個模型。
- **每一次嘗試多一個來回**：64 KiB 以上的上傳，送出 header 之後等 renderer 的 IO thread 寫第一段。和網路相比很小：`small-uploads`（256 KiB 的上傳一個接一個）和起點比是 358 對 340 µs，區間重疊。
- **重送靠 renderer 還在**：
  - 請求的主人不在時，請求本來就取消（規則 5），所以沒有新的失敗。
  - 但被攻破的 renderer 可以讓自己的上傳停住，佔著一條連線，做之前它做不到。Chromium 的串流 body、Firefox 子程序寫的 `DataPipe` 也是這樣。連線數是 C2。記在 `docs/limitations.md` 的「隔離」。
  - 同樣地，它可以讓自己登記的網址一直停在「還在拉」，讀那個網址的載入一直等。網址綁著來源，所以等的只有同一個網站的載入。也記在那裡。
- **blob 網址的內容在 Browser 還是留一份**：
  - 記在 renderer 的預算上，最多 256 MiB。renderer 自己也留著 JS 的 `Blob`，兩邊各一份，今天也是。
  - 超過預算的網址讀不到。Chrome 也有上限，但它是整個 profile 的 2 GiB 加磁碟。
- **多一個「還在拉」的狀態**：讀網址的載入可能要等登記的那一次拉完。
- **renderer 留著上傳的位元組直到最後一個把手放掉**：上傳在轉址、重試之間要留著。這些位元組 renderer 本來就有，所以 renderer 不會多長。

## 理由和其他做法

完整的比較在 `details.md` 的「各瀏覽器的做法」。

上傳由 Browser 向 renderer 拉（第 1 條），理由：

- **Browser 不留 body**：
  - 上傳的大小只受 renderer 自己的記憶體限制，不需要新的預算，也就沒有「超過預算」這種新的、頁面看得到的失敗。
  - 這和 RFC 0203 路線圖這一層的選擇第 5 條（Browser 不替伺服器收齊 body，記憶體長在 sandbox 裡）同一個想法，用在反方向。
- **重送不用另外做**：`net` 的 `UploadBody` 已經每一次嘗試 `open_range`，Chromium 的 Blob body 也是每次叫 `DataPipeGetter::Read()`。差別是 Chromium 的 getter 在 Browser，這份的在 renderer。
- **renderer 不用開 pipe**：「對端開的 pipe 的容量和條數」（路線圖的 B2 那一列）不用加上限，因為對端根本不開。ring 是 Browser 做的，容量和條數是它自己的上限。

上傳不選的：

- **renderer 推，Browser 收齊、算預算，從自己那份重送**（Firefox 的 parent 把上傳整份複製進 `nsStorageStream`；Chromium 和 WebKit 的位元組也留在 network 那一側）：
  - 重送最簡單。
  - 但 Browser 留整個 body，要一個新的預算，超過的上傳失敗（Chrome 成功）。
  - 還要等收齊才開始送。
- **renderer 推進 blob storage，請求帶 blob 的參照**：
  - 重用 `net` 讀 blob 的路。
  - 但 body 算進每個 renderer 256 MiB 的 blob 預算：三個 100 MiB 的上傳，第三個失敗；300 MiB 的一個失敗。
- **維持一則訊息，只算預算**：128 MiB 的上限還在，四個情境有兩個照樣失敗。

`createObjectURL()` 在登記時拉一次進 blob storage（第 3 條），理由：

- **讀網址和今天一樣**：最常見的是同一個頁面自己讀（`<img>`、`<video>`、下載）。讀的時候不靠 renderer，只過一次邊界。
- **網址的內容活得比建立它的 renderer 久**：別的 process 正在讀時那個 renderer 結束，還是讀得完。今天和 Chromium 都是這樣。
- **預算已經有**：A1 加的每個 renderer 256 MiB。給了別人的 blob（`postMessage` 超過 64 KiB 的）今天也是這樣放進 blob storage。

`createObjectURL()` 不選的：

- **每次讀網址都向 renderer 拉**：Browser 不留，但同一個頁面自己讀時每次多過一次邊界、多兩次複製；建立它的 renderer 結束時，別的 process 正在讀的會失敗。
- **照舊放在訊息裡、只算預算**：128 MiB 的上限還在。

不做的話，四個情境照樣失敗，Browser 的記憶體照樣跟著頁面長；B5 也沒有「renderer 送給 Browser 的大內容」的做法可以用。

## 先例

`details.md` 的「各瀏覽器的做法」。

照做的：

- Chromium 的 `DataPipeGetter`：每一次嘗試向 getter 要一條新的 pipe。
- 讀的一方做 pipe：Chromium 的上傳的 pipe 是 network service 做的。
- 一個 handle 在一則訊息裡只能用一次：三家都是。
- blob 網址的內容在 Browser、有預算，搬的時候讀的人等：Chromium（第 3 條）。

不照做的：

- **上傳的 getter 在 renderer，不在 Browser**：三家都把上傳的 body 留在 parent 或 network process，沒有「Browser 不留」的做法，這份是第一個。代價見「缺點」。
- **`createObjectURL()` 才拉，不是每個 `Blob` 一建立就拉**（Chromium）：machopo 的 blob 平常留在 renderer，給別人時才登記。預算是每個 renderer 256 MiB，不是整個 profile 的 2 GiB 加磁碟。
- **`createObjectURL()` 不分大小都拉**：Firefox 1 MiB 以下放在訊息裡。

## 已決定的事項

2026-12-16 起逐條確認：

1. **上傳的 body 由 Browser 向 renderer 拉**（2026-12-16）：
   - 位元組留在 renderer，訊息帶把手。
   - Browser 每一次嘗試都做一塊 renderer 可寫的 ring 拉一次：第一次送出、307 和 308 轉址、401、keep-alive 重試。
   - Browser 只留 ring，不收齊，不加預算。

   不選的：
   - **renderer 推，Browser 收齊、記預算、從自己那份重送**（Firefox 的做法）：Browser 留整個 body，要一個新的預算，超過的上傳失敗（Chrome 成功），而且要收齊才開始送。
   - **推進 blob storage，請求帶參照**：算進每個 renderer 256 MiB 的 blob 預算，同時三個 100 MiB 或一個 300 MiB 的上傳會失敗。

   對照（讀原始碼，`details.md`）：
   - 三家都由 Browser 或 network process 留著整個 body，從自己那份重送。
   - A 的兩半各有 Chromium 的先例：
     - `ReadableStream` 上傳由 network service 做 pipe，renderer 的 `BytesUploader`（實作 `ChunkedDataPipeGetter`）寫；
     - Blob 上傳每一次嘗試向 Browser 的 `BlobImpl` 再 `Read()` 一次。
   - 新的是可以重複拉的 getter 放在 renderer。
   - 三家為什麼不這樣做：推論是它們不限制 Browser 替頁面留的記憶體（RFC 0203 盤點時記下「它們是不防」）。三家的原始碼只有 Firefox 寫了理由：parent 留整份是為了重送時倒回去。

   確認時問了「三家都不這樣做，為什麼建議」，回答之後選了拉。接受的風險見「缺點」。
2. **超過 64 KiB 的上傳 body 才拉**（2026-12-16）：
   - 64 KiB 以下（含）照舊放在請求的訊息裡，Browser 留著重送。
   - keepalive 和 `sendBeacon()` 每個 context 合計最多 64 KiB，所以一定放在訊息裡，renderer 走了還送得出去。
   - Browser 替每個進行中的請求最多留 64 KiB。
   - 第 2c 段量 256 KiB 的上傳（`small-uploads`），比第 0 段慢（95% 區間不重疊）就改成 1 MiB。

   不選的：
   - 1 MiB（Firefox）：64 KiB 到 1 MiB 的上傳少一個來回，但 Browser 每個請求最多留 1 MiB；進行中的請求數沒有上限（C2），一千個是 1 GiB。
   - 除了 keepalive 一律拉：小的 body（大部分的 `POST`）也多一個來回，換來的 Browser 記憶體很少。

   對照（讀原始碼）：
   - Chromium 的位元組沒有門檻，一律 `BigBuffer`，但那是推，network service 留著；
   - Firefox 小於 1 MiB 的放在訊息裡（`nsStringStream.cpp`）；
   - WebKit 一律放在訊息裡。
3. **`createObjectURL()` 的內容在登記時拉一次進 blob storage**（2026-12-16）：
   - `RegisterBlobUrl` 帶記憶體裡的 blob 時改帶第 1 條的把手，不分大小。
   - Browser 收到時先放一個「還在拉」的項目，照長度向那個 renderer 的 blob 預算（A1 的 256 MiB）扣，用把手拉一次，收齊後放進 blob storage。
   - 讀網址的載入在拉完之前等著，之後和今天一樣不靠 renderer。
   - 超過預算或拉的過程中失敗的網址是 `Broken`，讀它是網路錯誤。

   不選的：
   - **每次讀網址都向 renderer 拉**（原本的建議）：Browser 不留、不用預算，但有兩個代價：
     - 最常見的同一個頁面自己讀（`<img>`、`<video>`、下載），每次多過一次邊界、多兩次複製；
     - 建立網址的 renderer 結束時，別的 process 正在讀的會失敗（例如 `window.open(blob 網址)` 之後關掉開它的視窗）。今天和 Chromium 都讀得完。
   - **照舊把內容放在訊息裡、只算預算**：128 MiB 的上限還在，`blob-fetch-over-a-message` 照樣失敗。

   對照（`details.md`）：
   - Chromium 是這個形狀（讀）：
     - 每個 `Blob` 一建立就拉進 Browser（`BlobRegistryImpl::Register` → `StartTransportation`）；
     - 預算是整個 profile 一份（64 位元桌面記憶體 2 GiB 加磁碟），超過的 blob 是 broken；
     - `object-urls-at-once` 實測 Chrome 留約 500 MiB 後拒絕。
     - 搬的時候讀的人等（第 12 條讀到的）。
   - 和 Chromium 的差別：machopo 到 `createObjectURL()` 才拉（blob 平常留在 renderer），預算是每個 renderer 256 MiB。
   - Firefox 的子程序推給 parent，parent 立刻整份複製；WebKit 建 `Blob` 時就送。

   確認時問了「Chrome 是哪個選項，為什麼建議每次讀都拉」。重新比過之後，發現原本的建議漏了上面兩個代價，改建議登記時拉一次，選了它。
4. **`ipc` 的上限**（2026-12-16，四項分開確認）：
   - **renderer 寫的 ring**：
     - 另外一個池子，每個 renderer 合計最多 64 MiB；容量 512 KiB，照長度選大小，空著的留 8 MiB。
     - 超過或建不出來時，上傳是網路錯誤，網址是 `Broken`。
     - 不選和下載的 ring 共用 256 MiB：很多上傳時會擠掉子資源的下載，反過來也是。
     - 不選另一個 256 MiB 的池子：Browser 替一個 renderer 多留 256 MiB 的共用記憶體，而上傳和網址登記同時進行的數量遠少於下載。
     - 對照（讀）：
       - Chromium 沒有上限。上傳的 pipe 每一次嘗試新建，容量 64 KiB（`core_ipcz.cc`、`data_pipe_element_reader.cc`）；
       - 間接的上限是每個 process 2,700 個請求，約 170 MiB（RFC 0217 讀的 `network_context.h`）；
       - 把 blob 搬進 Browser 的 pipe 由 Browser 建，最多 10 MiB（`blob_transport_strategy.cc`）。
     - 確認時問了 Chrome 怎麼做。
   - **重複的 region**：
     - 一則訊息裡，同一個 region 編號出現第二次就是壞訊息。
     - 不選「允許，但限制累計複製量」：多一個要記的數，三家都沒有這種做法。
     - 對照（讀）：三家都是「一個 handle 在一則訊息裡只能用一次」，Chromium 的 ipcz 判整則訊息無效。
   - **還沒 `Mapped` 的 lane region**：
     - 每條通道最多 16 塊，超過的不給，那則訊息走沒有 lane region 時的路。
     - 不選 32：守規矩的 renderer 收到就回 `Mapped`，同時還沒回的只有路上的那幾塊；一次送很多則大訊息時，超過的走沒有 lane region 的路，慢一點但送得到。
     - 路線圖建議 16 到 32。
     - 對照（讀）：三家都沒有累積持有的 handle 的上限。
   - **IO thread 每一輪掃 pipe 的成本**：
     - 第 1c 段先量（開著 1,000 條、一條在下載），量到有差才改成照編號找。量到有差，改了（「renderer 寫的 ring」）。
     - 不選直接改：多一個要維護的索引，而成本沒量過（RFC 0203 路線圖這一層的選擇第 6 條）。
     - 這是 machopo 自己的實作，沒有三家的對照。
5. **驗證用 TLA+ 加 Verus**（2026-12-16）：
   - TLA+：要涵蓋寫的一方不可信、ring 是讀的一方的、把手的生命週期。怎麼分模組在第 7 條。
   - Verus：
     - ring 的池子的額度，兩種 ring 共用這套算術：合計不超過上限，加減不溢位；
     - 把手的範圍。
   - blob 網址「還在拉」的狀態只在 Browser 裡，用單元測試涵蓋每一種交錯，不建模型。交錯有四種：拉到一半撤銷、拉到一半 renderer 結束、拉到一半有載入、拉失敗。

   不選的：
   - 再加「還在拉」的模型（延伸 A1 的 `Requests.tla`）：多一份模型的工，而交錯只有這四種，測試列得完。
   - 只用 TLA+：路線圖指定 Verus；池子的額度是由 renderer 間接決定大小的算術。

   這是 machopo 自己的驗證方式，三家沒有可以對照的證明。
6. **驗收**（2026-12-16）：
   - 四個情境通過。
   - 和第 0 段的 machopo 比，`upload-body`、`object-url-fetch`、`small-uploads` 不能變差（95% 區間不重疊算變差）。`small-uploads` 變差時，照第 2 條把門檻改成 1 MiB。
   - `bench.py ipc` 其他 case 和 `7c689b9d` 比不能變差。
   - 和 Chrome 的數字只記錄。

   不選只看情境：RFC 0203 路線圖這一層的選擇第 6 條要量過再改，第 2 條的門檻也靠這個量來決定。量測的方法沒有三家的對照。
7. **TLA+ 的寫法：`Pipe.tla` 加方向，把手另寫**（2026-12-16，第 1b 段開始前）：
   - `Pipe.tla` 加兩個常數：ring 是寫的一方的（今天）還是讀的一方的（這份），不守規矩的是讀的一方還是寫的一方。window、回報、結束、關的規則是同一份 `core::pipe`，兩個方向共用一份模型，不會各改各的。今天的 check 不變，`check.py` 多幾列。
   - 把手的生命週期另外寫一個小模組 `Getter.tla`：編號只增、放掉之後再提是壞訊息、每一次嘗試一條新的 pipe、放掉時還在拉。狀態數不和 pipe 的相乘。

   不選的：
   - 全部寫成新的模組：同一個協定變成兩份要各自維護，狀態數是 pipe 乘以把手。
   - 全部加進 `Pipe.tla`：把手的狀態和 pipe 的相乘，今天的 check 要用常數把把手關掉才不會變慢，模組最大、最難讀。

   三家沒有形式化的模型，沒有可以對照的。
8. **新 ring 的 handle 先用 `Granted` 給**（2026-12-16，第 1b 段開始前）：
   - 照 RFC 0217 的 `make_ring`：同一把鎖底下，新的 ring 先用一則控制訊息送 handle，再送 `GetterRead`。`Granted` 多一種「renderer 寫的 ring」，renderer 不把它放進放訊息的池子。（實作時寫成自己的一則 `RingGranted`，理由在「renderer 寫的 ring」的「handle 怎麼給」。）
   - 重用的 ring 不再送：用完的 ring 留給下一次拉，空著的留到 8 MiB。
   - 和今天同一條規則：訊息只提之前給過的 region（`crates/ipc/soundness.md` 的 G4）。成本是新建 ring 時多一則小的控制訊息。

   不選跟著 `GetterRead` 送：`GetterRead` 要多帶 ring 的長度，renderer 要多檢查「沒見過的 ring 一定附 handle、見過的一定沒附」，換來的只是新建 ring 時少一則訊息。

   對照（讀，`data_pipe_getter.mojom`、`data_pipe_element_reader.cc`）：
   - Chromium 是跟著送：`DataPipeGetter::Read(handle<data_pipe_producer>)` 每次新建一條 pipe，寫的那一端跟著 `Read` 送，pipe 不重用。
   - machopo 的 ring 重用，所以 handle 只在新建時送一次，先給比較單純。
   - Firefox、WebKit 的上傳不拉，沒有對應的做法。
9. **`ResourceRequest` 的 `body` 和 `body_parts` 合併成一個 `body`**（2026-12-16，第 2a 段開始前）：
   - 形狀：一塊放在訊息裡的位元組（合計最多 64 KiB），加最多 4,096 段；每段是「訊息裡接下來 n 個位元組」「把手」「Browser 的 blob 的一段」「`Broken`」之一。
   - 型別的上限就是真的上限（64 KiB 加 4,096 段），`MaxWireLen` 算得出來，不靠 Browser 解的時候加總。
   - 拿掉 `body_parts` 和「`body`、`body_parts` 兩個都有」的壞訊息。
   - 表單的 `PostData` 不動，`RequestBodyPart` 之後只有表單用，把手進不去；目標第 7 條的 `RequestBodyPart::Data` 因此留著（表單不在範圍內）。
   - Browser 把每一種 body 變成 `net::UploadBody`，`net` 只剩一條路；整個 body 只有一段位元組時直接把那塊 `Bytes` 給 reqwest，小的上傳和今天一樣一次送出。導覽的表單 POST 也改成給 `UploadBody`。

   不選留兩個欄位（`body` 最多 64 KiB，其餘的走 `body_parts` 加一種把手）：
   - `RequestBodyPart` 表單也用，表單要多一條「收到把手是壞訊息」的規則，不然就要為上傳另外分一個型別；
   - 型別的上限只算得出 4,096 段乘每段的上限（表單的一段可以到 64 MiB），真的上限照今天在 Browser 加總檢查；
   - 「兩個都有」的壞訊息留著。換來的是 `net`、導覽、DevTools 不動。

   對照（讀，`resource_request.h`、`resource_request_body.h`、`FormData.h`、`HttpBaseChannel.h`）：三家都是一個欄位。Chromium 的 `request_body` 是一串 `DataElement`（位元組、檔案、pipe），WebKit 的 `FormData` 是一串 `FormDataElement`，Firefox 是一條 `nsIInputStream`（`mUploadStream`）。
10. **`net` 送位元組的 body 時不複製**（2026-12-16，第 2a 段開始前）：
    - 第 9 條之後只有一段位元組的 body 直接把那塊 `Bytes` 給 reqwest（`Bytes` 的 clone 只加計數），`http.rs` 的 `to_vec()` 沒有了。每一次嘗試少複製一次，最多 64 KiB（導覽的表單 POST 最多 64 MiB）。
    - 不選留著：沒有新的機制可省，留著只是多一次複製。
11. **blob 網址的預算在登記時照長度先扣**（2026-12-16，第 2b 段開始前）：
    - 收到網址時照把手的長度向那個 renderer 的 blob 預算（256 MiB）和 partition 的（1 GiB）預留，扣不到的網址直接是 `Broken`，不拉。
    - 拉完時把預留的交給 blob storage 的項目，跟著它直到沒有人拿著；拉失敗或沒有人要了，退回。
    - `blob_storage` 加一個「預留、之後填入」的 API。

    不選的：
    - **收齊時才扣**（今天的 `register_bytes_for`）：拉的過程中的位元組不在預算裡。一個 renderer 同時可以拉 128 個（ring 的上限），合計不受 256 MiB 限制；超過預算的要拉完才知道，白拉一次。
    - **邊拉邊扣**（`Charge::grow`）：長度一開始就知道，沒有好處；拉到一半才知道不夠；partition 的那一份一樣要新的 API。

    對照（讀，`blob_storage_context.cc`、`blob_memory_controller.h`）：Chromium 先用 `CanReserveQuota` 檢查，不夠的 blob 直接是 `ERR_OUT_OF_MEMORY`，夠的用 `ReserveMemoryQuota` 預留，預留到了才向 renderer 要資料（`OnEnoughSpaceForTransport`）。Firefox 和 WebKit 的內容跟著訊息一起到，也沒有預算（`details.md`），沒有可以比的。
12. **還在拉的時候撤銷，已經在等的載入照樣讀完**（2026-12-16，第 2b 段開始前）：
    - 撤銷只拿掉網址。已經在等的載入等到拉完、讀得到；沒有載入在等了才停止拉、退回預算。
    - 拉的狀態由網址的項目和在等的載入共用：在等的載入在不同的 task 上，各自拿著一個 `tokio::sync::watch` 的接收端，最後一個放掉時（`Sender::closed`）停止拉。

    不選照原本的寫法（撤銷時關掉還在拉的 pipe，在等的載入是網路錯誤）：
    - 規範在開始載入時就解析好 blob 網址，今天也讀得完；
    - 清單裡的 WPT `FileAPI/url/url-with-fetch.any.js` 的「Revoke blob URL after calling fetch, fetch should succeed」在 `createObjectURL()` 之後立刻 `fetch()` 再撤銷，那時候一定還在拉，會失敗。

    對照（讀，`blob_url_store_impl.cc`、`blob_url_registry.cc`、`blob_reader.cc`）：Chromium 的 `Revoke` 只拿掉網址的對應，載入拿著 blob；blob 還在建時讀的人等（`BlobReader::CalculateSize` 遇到 `IsBeingBuilt()` 就 `RunOnConstructionComplete`）。
13. **`frame-round-trip` 照第 0 段比，算通過**（2026-12-16，第 2c 段驗收時）：
    - 第 6 條的「其他 case 和 `7c689b9d` 比」只有它的區間不重疊（30.5 對 31.6 µs）。和第 0 段（`546e6954`）比區間重疊（31.0 對 31.7 µs），這份的改動沒有量得出來的差；這份在 frame 的訊息上只多一個不配置的空 `Vec` 和一次名字的比較。
    - 第 6 條定的時候 `7c689b9d` 就是這份的起點；之後 A4 的四個 commit 先 merge、這份 rebase 到它上面，起點變成第 0 段。數字在 `progress.md` 的第 2c 段。

    不選的：
    - **先 profile 現在的 `frame-round-trip`**，確認這份加的程式不在熱的路上再算：讀程式已經看得出 frame 的訊息不經過把手、ring 和 pipe，多半小時只是再確認一次。
    - **直接量 `7c689b9d` 到第 0 段（A4）**：要另一個 build 的位置、約一小時，量的是 A4 的事，不改變這份的結論。

## 待決定

各段開始前：

- 沒有。

## 之後的可能

- **`ReadableStream` 當上傳的 body**：
  - renderer 這一側的來源換成 stream，把手只能拉一次。
  - 非 303 的轉址和 401 失敗，三家都是這樣（`details.md`）。
- **XHR 上傳的 `progress` 事件**：Browser 知道拉了多少，可以照實際送出的報。
- **B4 的大內容**：`postMessage` 給別的 process 的大內容，用同一個把手，由收的 renderer 經 Browser 拉，Browser 不留。
- **renderer 這一側少一次複製**：`ArrayBuffer` 的 body 從 V8 複製成 `Vec` 之後再變 `Arc<[u8]>` 又複製一次，可以直接用 `Vec` 做 `Bytes`。

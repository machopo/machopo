# RFC 0147 的進度：跨 process 的 script 和生命週期（遠端 window、`postMessage`、`MessagePort`、`load` 接力）

<!-- 排程（開始實作）時複製進 RFC 的資料夾。怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-01。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 遠端 window 和 proxy 的鏡像：fork 綁 remote context 和 release；`dom::RemoteWindow`；遠端的 WindowProxy；Browser 的 proxy 補成整棵樹的鏡像；`contentWindow`、`parent`、`top`、`frames[i]`、`length`、具名、`closed` | 還沒開始 | |
| 2. `load` 的接力：`RemoteFrameLoading`、父頁面的 `load` 等遠端的子孫、`<iframe onload>`；拿掉 headless 的過渡等待 | 還沒開始 | |
| 3. `postMessage` 和導覽：`RouteMessageEvent`、`PostMessageEvent`、來源 proxy 按需補；遠端的 `location`、具名的導覽 | 還沒開始 | |
| 4. 跨網站彈出視窗的 `opener`：Browser 記 opener、main frame 的 proxy、opener 的鏈、`close()`、`closed`、`focus()` | 還沒開始 | |
| 5. 跨 renderer 的 `MessagePort`：port router（開始前再確認一次） | 還沒開始 | |
| 6. 收尾：WPT、文件、限制 | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 排程之前（2026-12-01，Linux，Fedora 45，x86_64）

- remote context 的身分互換用暫時的綁定實測過（`details.md` 的「remote context 的驗證」）；綁定和測試都還原了。
- 還沒驗證的：舊文件在 `pagehide` 送的訊息和來源 frame 已經拿掉時的行為（第 4 條的理由是從程式的結構推的）。router 每則訊息兩次 IPC 的延遲在 macOS 上量過（下一段），Linux 和 Windows 還沒量。

### port router 的延遲

2026-12-01，macOS 26.6.2，Apple M4（4 顆效能核心、6 顆節能核心），release build，機器閒著。量的是 router 比直連多付多少；用的是一個暫時的 `ipc` 整合測試（`#[ignore]`，量完沒有留下），只用現有的平台通道、`IoLoop` 和 `SharedBuffer`，region 的上限和 `protocol` 一樣（64 MiB）：

- 三個 process：host（測試本身，一條 IO thread 服務所有通道，像 Browser）、child A（在自己的 IO thread 上送一則、等它回來再送下一則，每次來回各自計時）、child B（送回去）。收到內容的一方都先複製出來（像 renderer 解序列化），訊息的內容是 `SharedBuffer`。
- **一跳**：host 的 IO thread 自己把 A 的訊息送回去（A → host → A），同一套平台通道和迴圈，每個方向一跳。分兩種：有 region（64 KiB 以上走 host 建的 region，等於 renderer 之間直連、Browser 給那條通道 region），和兩邊都沒有 region（64 KiB 以上放在訊息裡，macOS 上走 out-of-line；region 只有 Browser 建，屬於 Browser 和一個 renderer 之間的通道，所以直連而不另外給 region 就是這樣）。
- **兩跳**：host 的 IO thread 把 A 的訊息轉給 B，B 的回答再轉給 A（A → host → B → host → A），代表 router。分三種：host 把 region 裡的內容先複製到自己的記憶體、再複製進給下一條通道的 region（兩次，直接解碼成位元組再送就是這樣）；從 A 的 region 直接複製進 B 的（一次，`take_region` 加 `copy_to`）；64 KiB 以上放在一塊只裝 A 給 B 的內容的 region（B 給 A 的另一塊），host 不碰內容，只轉送長度和讀的一方的「讀完了」（專用 region；測試裡用 POSIX 的共用記憶體代替 Browser 會建的 region，host 只建、不 map）。
- 10 輪，五種輪流跑，每輪一組新的 process；每種大小先跑一批不計時的。下表是 10 輪的中位數取中位數。

來回（µs）：

| 大小 | 一跳，有 region | 一跳，沒有 region | 兩跳，複製兩次 | 兩跳，複製一次 | 兩跳，專用 region |
| --- | --- | --- | --- | --- | --- |
| 64 B | 5.8 | 6.6 | 12.1 | 12.8 | 12.6 |
| 1 KiB | 6.4 | 7.4 | 13.6 | 14.1 | 14.0 |
| 16 KiB | 9.2 | 9.2 | 18.5 | 18.5 | 18.3 |
| 64 KiB | 10.9 | 28.6 | 31.5 | 23.5 | 20.2 |
| 256 KiB | 25.8 | 83.0 | 55.0 | 49.8 | 35.3 |
| 1 MiB | 96.0 | 304.9 | 213.8 | 152.7 | 103.2 |
| 4 MiB | 397.0 | 1097.3 | 836.8 | 583.8 | 401.4 |

host 的 IO thread 處理一則花的時間（µs；一跳是它送回去，兩跳是它轉送）：

| 大小 | 一跳，有 region | 一跳，沒有 region | 兩跳，複製兩次 | 兩跳，複製一次 | 兩跳，專用 region |
| --- | --- | --- | --- | --- | --- |
| 64 KiB | 3.8 | 9.2 | 5.0 | 3.0 | 1.0 |
| 256 KiB | 11.7 | 33.9 | 11.8 | 6.5 | 1.0 |
| 1 MiB | 49.5 | 142.8 | 53.0 | 20.2 | 1.0 |
| 4 MiB | 192.9 | 534.9 | 203.7 | 90.9 | 0.9 |

- **小的訊息**（64 KiB 以下各種一跳、各種兩跳走的都是同一條路）：單程多約 2～4 µs。同樣的量法跑了五次，一跳的中位數每次落在約 5 或約 6.5 µs（可能是排到哪種核心，沒有確認），兩跳在 11～14 µs，多出來的在 2.3 到 4.4 µs 之間。
- **專用 region**：每一種大小都只比「一跳，有 region」多 2～5 µs（單程），也就是只多一跳；host 每則約 1 µs，和大小無關。
- **複製兩次、一次**：大的訊息隨大小多付（1 MiB 單程多 59 或 28 µs），Browser 的 IO thread 每 MiB 花 53 或 20 µs。這條 thread 是所有 renderer 共用的：轉大訊息的時間其他通道的訊息都在等。
- **直連而沒有 region**：64 KiB 以上比每一種 router 都慢（1 MiB 來回 305 µs）。macOS 上 out-of-line 的訊息每 MiB 每則多花約 100 µs（比走 region），原因沒有細查。
- p99 的順序和中位數一樣（1 MiB：119、386、267、191、127 µs）。64 KiB 以上的數字，同一種做法在不同次的執行之間差到三成（收到的一方怎麼複製出來不同）；上表五種是同一次執行，互相比較。
- 沒有量到的：renderer 的 IO thread 把訊息交給 main thread 的那一段（每種做法都要付）；Browser 的 IO thread 同時忙別的通道時的排隊（這裡它閒著）；Linux 和 Windows（Linux 上沒有 region 的大訊息走 socket，是另一種成本）。

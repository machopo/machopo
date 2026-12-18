# RFC 0203：process 邊界的路線圖（訊息、資源和檢查）

- 開始日期：2026-12-12
- 狀態：✅ 已完成：2026-12-18（子 RFC 的連結和完成的日期在 `roadmap.md`；C2 只做了「每個 renderer 沒完成的載入數」，其餘延後（第 22 條）；`sanity.py` 只能變短的清單沒有清空（第 23 條）；沒做完的都在「之後的可能」）
- 路線圖：`roadmap.md`
- 收尾的檢查：`progress.md`
- 細節：`details.md`
- 訊息清單：`inventory.md`（由 `inventory.py` 列出訊息，再逐一讀程式填的）
- 依據和重現：`audit/`（三輪盤點讀程式的原始報告）、`probes/`（實測用的頁面和腳本）；怎麼用見 `roadmap.md` 的「接手一份子 RFC 時」

## 摘要

Browser 和 renderer 之間的邊界（`protocol` 的每一種訊息、包含給 Viz 的，加上 Browser 收到訊息之後替 renderer 留的資料和資源）現在沒有寫下來的規則，也沒有東西檢查。2026-12-12 把 `protocol` 展開之後的 249 列訊息逐一盤點、加上約一百次實測，結果是：`ipc` 這個 crate 本身沒有查到問題，問題都在它上面，而且是同樣幾種缺陷在不同的訊息上重複出現。一般的頁面就能讓 thread 永遠卡住、讓自己或別的分頁的 renderer 被結束、讓 Browser 的記憶體長到 body 的 3.5 倍。

這份不直接寫實作。它定下四件事：

1. 邊界要滿足的**五個性質**（這是「正確、安全」的定義）和「高效」的定義。
2. 滿足它們的**九條規則**，每一條由型別、檢查腳本、模型或壓力測試守著，讓之後新增的訊息不照規則就過不了檢查。
3. 把現況改到符合規則的 **15 份子 RFC**（`roadmap.md`），最大的一份不超過 L，分成三層，第一層（四份）就是原本的目的：子資源的載入。
4. 順序：先讓規則可以檢查（新的違反進不來），再把結果做對，再改大的資料怎麼走。

判斷一件事在不在範圍裡的基準：它是不是 `ipc` 的使用（訊息怎麼送、怎麼收、收了之後留什麼）正確、安全、高效的一部分。不是的移出去；是但不重要的記在 `docs/limitations.md`。

性質、規則、範圍、切法和順序在 2026-12-12 確認（「已決定的事項」）；每一份子 RFC 裡面的做法在它開始時定，記在它自己的「已決定的事項」。

**做完時**（2026-12-18）：三層「做完得到什麼」（`roadmap.md` 的「先後的層次」）都達到。子資源的 body 由 renderer 收齊，太大的有結果；`details.md` 裡實測到的情況（renderer 被結束、Browser 的記憶體沒有上限、資料給了別的網站）都修掉，K2 的壓力測試剩下的預期失敗各有寫明的理由（`progress.md`）；性質 5 讀程式找到的缺口補上，有寫明的例外。沒有做完的有三樣：C2 只做了每個 renderer 沒完成的載入數；K1 的只能變短的清單沒有清空，舊的訊息裡沒有上限的欄位、丟掉送的結果的地方還在，靠一則訊息和佇列的上限擋；預算表只有 blob 一項。這些和各份子 RFC 縮小或交給別份而沒有人接的，都列在「之後的可能」。

## 動機

現況（2026-12-12，`main` 的 `5df1f78d`，Linux；完整的表和怎麼測的在 `details.md`）。

**盤點是怎麼做的**。先照情境查（想到一種載入就測），每多想一個情境就多找到問題，查不完。後來改成照訊息查：`crates/protocol` 的訊息展開之後是 249 列，逐一讀送和收兩邊的程式，再把清單看不到的（其他的通道、接在通道後面的佇列）另外列。249 列裡 106 列有型別上沒有上限的欄位；156 列沒有發現問題，88 列至少違反一條規則。讀出來的判定是候選：挑了 10 項實測，確認 4 項，5 項照測的量沒有發生。

**實測到的**（都是一般的頁面做得到的，不需要先攻破 renderer；Chromium 158 在有對照的每一項都正常）：

- **放不進一則訊息（128 MiB）的內容被丟掉，而且回報成功**。300 MiB 的 `<script src>` 的 `load` 和 `error` 都不觸發；128 MiB 以上的上傳永遠不結束；200 MiB 的同步 XHR 讓 main thread 永遠卡住；經過 `MessagePort` 或 `window.postMessage` 送 200 MiB 給別的 process，兩邊都沒有任何事件；137 MiB 的 canvas 給 Viz 的那則被丟掉。
- **守規矩的 renderer 被當成送了壞訊息結束**，五種理由：
  - 4 個 100 MiB 的 `<img>` 同時載入（佇列滿算在收的一方頭上）；別的分頁用 `BroadcastChannel` 送一則 60 MiB 也一樣。
  - URL 超過 64 KiB 之後發請求（referrer）。
  - 先對 port 送 80 MiB 再 transfer 它的另一端。
  - 1,100 個有 `backdrop-filter` 的元素（render pass 的個數）。
  - iframe 的名字 130 M 字。
- **renderer 自己結束、Browser 沒有任何紀錄**：連續 `postMessage` 合計約 360 MiB；16 個大 canvas 每個畫面重畫；10 個 100 MiB 的 blob 各 `createObjectURL()` 一次。
- **Browser 替別人留資料沒有上限**。1,500 MiB 的 `<script src>` 讓 Browser 長到約 5,300 MiB，renderer 不長；不到 2 MiB 的 gzip 解開讓 Browser 長到 3,437 MiB；20 條 WebSocket 各一則 60 MiB，Browser 多約 1,250 MiB；16 MiB 的 `location.hash` 讓 Browser 多約 1,560 MiB；`history.length` 到 101；同一個 `localStorage` 的 key 寫 300 次，Browser 多約 735 MiB。
- **不走串流的子資源取消不了**：離開頁面或移除元素之後，Browser 照樣把 1,500 MiB 下載完。
- **個數沒有上限**：3,000 個請求就是 3,000 條連線，10,000 個就是 10,000 條。

**授權**（另一輪盤點，問「被攻破的 renderer 能不能碰到不屬於它的網站的東西」；`details.md` 的「授權的盤點」）：249 列裡 40 列有缺口，沒有找到「拿得到任意網站的資料」這種洞。一般的頁面就碰得到的有兩項（測，Chromium 158 都正常）：

- 一筆歷史紀錄的 URL 後來轉址到別的網站時，那個網站讀得到原本的網站寫的 `history.state`。
- 兩個網站同時用 IndexedDB 時，其中一個的 transaction 被中止（編號是 renderer 自己數的，Browser 放進共用的一張表）。

要攻破 renderer 才碰得到的（讀）：導覽的編號不檢查是誰的；開視窗和 popup blocker 信 renderer 說的「使用者點了」；DevTools 的 session 狀態分頁裡任何 renderer 都能覆寫；不透明的回應的標頭和一部分內容送到 renderer。另外 19 列的檢查是對的，但沒有測試守著。

**順序**（第三輪，照有編號的物件列，問「兩邊的訊息在路上交錯時會怎樣」；`details.md` 的「順序的盤點」）：86 種物件裡 51 種沒有問題。沒有新的性質或規則，但一般的頁面幾秒鐘就碰得到（測，Chromium 158 都正常）：

- 快速建立和移除會自己導覽的跨網站 iframe：主頁面的 renderer 被當成壞訊息結束，14 次裡 10 次。
- 快速建立和終止會開 WebSocket 的 worker：renderer 被結束，2 次裡 2 次。

壞訊息的 48 種理由裡，讀程式判成守規矩的 renderer 因為交錯碰得到的有 15 種；沒有找到任何一個測試在測交錯。

**做得對的**：走串流的那條路（非同步的 `fetch()`、非同步 XHR、`EventSource`、導覽的文件、blob 的讀取、transfer 出去的 stream）背壓一路通到伺服器、取消在 0.1 秒內生效；port router 平常的情況、shared worker、`storage` 事件測過都正常；Viz 這一側大部分的上限送的一方都有守。它們是其他幾條路該看齊的樣子。

**為什麼會這樣**。`ipc` 有 TLA+ 的模型、Verus 的證明、loom、Miri 和 fuzzer 守著，所以它裡面沒有查到問題。它上面的幾層什麼都沒有：沒有帶上限的型別，新增一個沒有上限的欄位不會讓任何測試失敗；送的結果有 162 處直接丟掉；沒有任何測試灌大量的訊息。`BroadcastChannel` 是這個禮拜才加的，一加進來就犯了兩條。只修現在查到的，下一個功能還是會犯。

**目標**

1. 邊界滿足下面「詳細設計」的五個性質，而且每一條有東西守著。
2. **高效**：每一條熱路徑的訊息數、複製次數和 thread 的交接數有寫下來的數字，由測試守著；吞吐量不比現在差（下面的「高效的定義」）。
3. **維持得住**：之後新增或修改訊息時，不照規則就過不了本機的檢查，不靠審查的人記得。
4. 每一份子 RFC 可以獨立審核、獨立合入；做到一半時 `main` 上的行為是一致的。

**不在範圍內**

- 還沒有的功能：request body 用 `ReadableStream`、`sendBeacon`、CSS 的 `@import`、`<link rel=preload>`、`<video>`／`<audio>`、`WebAssembly.instantiateStreaming`、renderer 這一側 script 和 stylesheet 的記憶體快取。
- 把 `net` 或 Viz 拆成獨立的 process；把 `ipc` 分成獨立的專案。
- `net` 的連線池（每個 host 和合計的連線數）、DevTools 和 WebDriver 對外的通道、把 user activation 和 popup blocker 的判斷搬到 Browser：都不是 `ipc` 的使用，記在 `docs/limitations.md`。
- renderer 對 renderer 不經過 Browser 的直接通道：量過小訊息經過 Browser 單程多 2 到 5 µs，大內容走通道時 Browser 不碰內容，不需要動。
- 對 `browser`、`renderer` 的程式本身做證明（Verus 這一類）：程式量大、變動快；模型只用在少數有狀態的協定上。
- renderer 自己 process 裡的記憶體用量（很大的 `arrayBuffer()`、很大的 canvas）：那是 sandbox 裡的 process，用光時只沒有那一個分頁；這份只管它讓 Browser 和別的 renderer 付的。

**要解決的 `docs/limitations.md` 項目**（子 RFC 做完時各自更新或刪掉）：

- 「隔離」的「頁面的內容能讓 Browser 的記憶體沒有上限地長」、「正常的頁面會讓 renderer 被 Browser 結束的情況」、「歷史紀錄的 `history.state` 會給到別的網站」、「兩個網站同時用 IndexedDB」，和「被攻破的 renderer 做得到、Browser 沒有擋的」裡導覽編號和 DevTools session 狀態那兩項。
- 「網路」的「不走串流的載入由 Browser 收齊」、「放不進一則訊息的內容沒有結果」、「文件離開之後不走串流的子資源照樣下載完」；`WebSocket` 那一條裡「單訊息組裝上限 `64 MiB`」的部分。
- 「連結導航和 hit testing」的「session history 沒有筆數上限」。

## 設計概要

做完之後，從寫網頁的人和用瀏覽器的人看：

- 很大的 `<script>`、圖片、字型、同步 XHR、`postMessage` 要嘛成功、要嘛有 `error` 或例外，不會沒有下文；頁面不會因為載了幾個很大的資源、畫了很多 canvas、用了很多 `backdrop-filter` 就當掉。
- 離開頁面或移除元素，還在下載的資源就停。
- 一個分頁做的事不會讓別的分頁當掉。
- 很長的 URL、很大的 `history.state`、`window.name` 超過上限時，頁面看到的是和其他瀏覽器一樣的結果（被忽略或例外）。
- 分頁真的當掉時，Browser 的 log 說得出原因。

從之後改這部分程式的人看：

- 在 `protocol` 加一個欄位時，要用帶上限的型別，或說明它走哪一種串流；直接寫 `String` 或 `Vec` 過不了 `sanity.py`。
- 送訊息的結果不能丟掉；「送不出去」是呼叫的地方要處理的結果。
- 加一種壞訊息的理由時，在編譯期窮舉表裡指出 renderer 在哪裡先檢查，並有一個「守規矩的頁面碰不到」的測試。
- 加一種 Browser 替 renderer 留的東西時，要登記它算在哪一個預算裡。
- 改到有狀態的協定（port、載入、扇出、frame 的生命週期）時，它的模型一起改；沒改的話 `sanity.py` 會擋。
- 加一種帶變長欄位、等待回答、Browser 留存或物件生命週期的訊息時，旁邊補上精簡的結構化標註（固定且無狀態的由型別本身表達，不重複貼樣板散文）。

## 詳細設計

### 五個性質

1. **守規矩的 renderer 不會被結束**。沒有被攻破的 renderer，不管頁面做什麼，都不會被 Browser 當成送了壞訊息，也不會因為通道被關掉或佇列排滿而沒了。頁面做的事超過預算時，失敗的是那一個請求（頁面看到 `error` 或例外），不是整個 process。
2. **每一個請求都會結束**：成功、明確的失敗、或被取消。等回答的一方（包含同步的等待）在對方交不出回答時也會結束。
3. **Browser 替一個 renderer 留的不超過它的預算**：記憶體、佇列、連線、fd、GPU 的記憶體，和共用的 thread（IO thread、Viz 的 thread）上的時間。預算滿了時付代價的是那個 renderer 的頁面。
4. **一個 renderer 不會讓另一個付代價**：不會讓別的 renderer 被結束、不會把別人的佇列排滿、不會把共用的預算用完。
5. **renderer 只碰得到自己網站的東西**：就算 renderer 被攻破，它送的任何訊息都不能讓它讀到、改到別的網站的資料，或讓 Browser 替它做它的網站不被允許的事；Browser 也不把別的網站的資料送給它。

性質 1 到 4 假設 renderer 可能不守規矩但談的是「量」和「結果」；性質 5 談的是「誰可以」。

這五個性質談的都是 Browser 對 renderer。「renderer 送任何東西 Browser 都不 panic」是專案原本就有的規則（收不可信輸入的 crate 打開 clippy 的 panic lint），不另外列成性質；K1 把還沒涵蓋的地方補上。

### 高效的定義

「高效」不是一個性質，是兩個可以檢查的條件：

1. **熱路徑的數字有寫下來，而且有測試守著**：renderer 同步等 Browser 的每一個地方，每個畫面、每個輸入事件、每個子資源各送幾則訊息、過幾條 thread，大內容每一條路複製幾次。這張清單是 K2 的第一個交付物，每一項對照 Chromium 的做法；數得出來的寫成會失敗的測試。
2. **吞吐量和延遲不比改之前差**：在本機量，每一份子 RFC 驗收時對基準的數字。

清單列出來之後比 Chromium 差的地方，重要的排進已有的那一份，不重要的記在 `docs/limitations.md`。清單由 K2 列出（`docs/hot-paths.md`，每一列對照 Chromium、有數著它的測試）；盤點的時候還沒有。

### 九條規則

| 規則 | 意思 | 守哪個性質 | 用什麼守 |
| --- | --- | --- | --- |
| 1 大小有界 | 每一種訊息的最大大小從型別就算得出來，而且放得進一則訊息；大小由別人決定的內容不放在訊息裡，走 data pipe、通道或 region | 2、3 | 帶上限的型別與複合預算封裝型別（雙軌）；編譯時對每一種訊息的最大大小的檢查；`sanity.py` 不准訊息裡有裸的 `String`、`Vec` |
| 2 有結果 | 送不出去時送的一方知道；每一個等待都有失敗的路和期限 | 2 | 送的結果不能丟掉（`#[must_use]` 加 5 個邊界 crate 的 per-crate `clippy::let_underscore_must_use`，由 `sanity.py` 禁 `#[allow]` 並鎖定 `#[expect]` 舊債只減不增）；每一種「請求和回答」的模型；壓力測試 |
| 3 有預算 | 收的一方替送的一方留的每一種東西都登記在一個預算裡 | 3 | 每個 renderer 一張預算表（純 Rust `checked_*` 加 RAII 守衛）；壓力測試量 Browser 長了多少 |
| 4 兩邊都檢查 | 收的一方檢查的每一個上限，送的一方先檢查；頁面看到的是規範或其他瀏覽器的行為 | 1 | 每一種壞訊息的理由在編譯期窮舉表裡登記送的一方在哪裡先檢查，各有一個測試；fuzzer 分成「守規矩的」和「被攻破的」兩種對端 |
| 5 跟著主人 | 載入、連線、登記的東西有一個主人（文件、worker、renderer），主人不在了就收掉；送不出去的訊息帶著的東西收得回來 | 2、3 | 生命週期的模型；「離開之後伺服器看到連線關掉」這一類的測試 |
| 6 互不拖累 | 別的 renderer 或伺服器造成的流量有每個接收端自己的預算；佇列滿不記成收的一方的壞訊息 | 1、4 | 扇出的模型；兩個分頁的壓力測試 |
| 7 個數有界 | 一個頁面能造成的訊息、連線、物件的個數有上限或節流 | 3、4 | 預算表；壓力測試 |
| 8 Browser 自己查 | 訊息裡的編號屬於誰、renderer 的宣稱（來源、URL、使用者點了）是不是真的、一件事允不允許，由 Browser 對照它自己知道的決定 | 5 | 編號的表照 renderer 分開（提不到別人的）；renderer 的宣稱包在一個型別裡，要用就得經過檢查的函式；每一個檢查有一個「假的 renderer 違反它」的測試 |
| 9 只給該看的 | Browser 送給一個 renderer 的資料，只有那個 renderer 的網站該看到的 | 5 | 帶著別的來源的資料的欄位在型別上標出來，送之前經過一個照收的 renderer 的鎖過濾的函式；兩個網站的測試 |

規則 1 和規則 2 的前半可以完全交給編譯器和 `sanity.py`，涵蓋全部的訊息。規則 8、9 靠型別把「沒檢查就用」變成編不過，加上每一個檢查的反面測試；它們沒有模型。規則 2 的後半、5、6 是協定的性質，用模型（照 `ipc` 已有的 TLA+ 的做法往上延伸）加測試。規則 3、7 的「量」驗證不了，靠壓力測試。

### 做完之後守得住和守不住的

做完不等於「保證正確、安全、高效」；每一條守到什麼程度不一樣：

| 項目 | 之後新增或修改訊息時 | 程度 |
| --- | --- | --- |
| 規則 1 大小有界 | 不用帶上限的型別或複合預算封裝就編不過、過不了 `sanity.py` | 全部的訊息，機械地守 |
| 規則 2 送的結果、等回答的請求 | 送的結果不能丟掉（5 個邊界 crate 的 `clippy::let_underscore_must_use` 加 `sanity.py` 守住）；等回答的請求在 A1 導入請求型別，丟掉就自動失敗 | 全部跨邊界送訊，機械地守；「失敗之後處理得對不對」靠測試 |
| 規則 4 兩邊都檢查 | 新的壞訊息理由不在編譯期窮舉表登記送的一方的檢查和測試就編不過 | 登記由編譯器窮舉守住；「守規矩的頁面碰不到」靠測試和 fuzz，不是窮舉 |
| 規則 5、6 和有狀態的協定 | 改協定時模型要一起改 | 模型證明協定；程式有沒有照模型寫靠測試 |
| 規則 8、9 授權 | 編號提不到別人的、宣稱不檢查就不能用（由 E1、E3 落地包裝型別） | 型別守的是「有沒有檢查」；檢查的內容對不對靠每一個檢查的反面測試和審查 |
| 規則 3、7 預算和個數 | 新的沒有上限的佇列過不了 `sanity.py` | 佇列和通道是機械的；一張新的表、一個新的欄位留著資料，只有壓力測試裡有的情境抓得到 |
| 高效 | 數得出來的（訊息數、複製次數、task 數）是會失敗的測試 | 吞吐量和延遲只在本機量，退步要等有人量才看得到 |

守不住、要另外處理的：

- **多則訊息之間的順序**。有模型的協定（`roadmap.md` 的「哪幾份需要模型或證明」）守得住；第三輪盤點讀出來、沒有實測的三十幾項，和沒有模型的協定（IndexedDB、shared worker、焦點），只有測試。
- **不在 CI 上的檢查要有人記得跑**。壓力測試、吞吐量和模型、證明在本機手動跑（「已決定的事項」第 16 條）：每一份子 RFC 每段結束時跑壓力測試，改到 `ipc` 時跑它的檢查；漏跑的時候，退步要到下一次有人跑才看得到。每次 push 自動擋下的是 `cargo test` 裡的計數和反面的測試，每天跑的只有 Browser 收 renderer 訊息的 fuzzer。
- **盤點的判定大部分只讀了程式**。判成沒問題的 156 列可能有錯；每一份子 RFC 開始時對它碰到的訊息實測。
- **授權的盤點只讀了程式**。要攻破 renderer 才碰得到的缺口沒有用假的 renderer 送過；判成有檢查的 173 列也可能有錯。這一輪也沒有對照其他瀏覽器的原始碼。
- **renderer 自己 process 裡的隔離**（同一個 process 裡不同來源的文件、Spectre 這一類）不在這份的範圍。
- **`protocol` 之外新開的路**（新的通道、新的共用記憶體）不在訊息清單裡，要靠「跨 process 的通道只在固定的幾個地方建立」這條檢查擋。
- **壓力測試大多只在 Linux 的 headless 上跑**：macOS 和 Windows 在 2026-12-14 各跑過一次整套（`roadmap.md` 的 K2），之後的子 RFC 大多只在 Linux 上驗收；視窗模式（有 GPU 的 shared image）沒有實測。

### 路線圖這一層的選擇

2026-12-12 確認（「已決定的事項」第 6 條）：

1. **先讓規則可以檢查，再修現況**。檢查先以「現有的違反列在一張只能變短的清單裡」的方式上線：新的違反進不來，舊的由各份子 RFC 逐一拿掉。這樣修的期間不會再多出新的。
2. **先把結果做對，再改資料怎麼走**。讓送不出去的有結果、上限兩邊都檢查、載入跟著主人，這幾份不改資料走的路，風險小，做完之後盤點裡每一個讓 renderer 被結束、讓 thread 卡住的情況都有了結果。大的內容那時候還是失敗，但是明確的失敗。
3. **一則訊息的上限和佇列的上限留著當最後的防線**。三個瀏覽器都沒有佇列的上限，Chromium 連訊息的大小也沒有，但它們是不防。這兩個上限擋的是被攻破或不讀的 renderer 讓 Browser 的記憶體沒有上限地長。要改的是：正常的流量碰不到它；佇列滿了記成「沒有回應」；別人送來的內容有每個接收端自己的預算。
4. **什麼內容用哪一種方式帶**：

   | 內容 | 方式 |
   | --- | --- |
   | 大小固定或有小的上限 | 訊息裡的值 |
   | 已經是完整的一塊、有上限（最多 64 MiB） | `BigBuffer`（放 region） |
   | 大小由伺服器或頁面決定、陸續來的，或可能超過 64 MiB | data pipe |
   | 兩個 renderer 之間、Browser 不需要看的 | 通道（lane） |
   | 小而且已經到齊的回應 | 跟著回應的開頭一起送，不開 pipe |

   `BigBuffer` 不是要被取代；不適合它的是「送之前要先收齊」的內容。
5. **Browser 不替伺服器收齊 body**。要整個 body 的子資源由 renderer 收齊：記憶體長在 sandbox 裡、可以丟掉的 process 裡。這是 Chromium 和 Firefox 的做法；WebKit 在 Network process 收齊，但那也不是它的 UI process。
6. **量過再改**：資料怎麼走的那幾份開始前先有基準的數字；新的機制量到有差才加。
7. **兩邊都能結束的物件共用輕量的「結束握手」原語**。現在 frame、WebSocket、port、嵌入的 surface 各有各的「結束之後晚到的訊息怎麼辦」，各有漏洞（`details.md` 的「順序的盤點」）。抽出端點層級的退役編號寬限期與 ack barrier 原語共用一個模型證明一次，之後新增的有編號物件直接沿用；frame tree 級聯拆除與 port 跨行程移交等高階狀態機則維持各自領域狀態機，不硬塞進同一個高階型別（「已決定的事項」第 20 條）。

### 測試

路線圖本身沒有程式。每一份子 RFC 共同的要求：

- 它拿掉的違反從清單上劃掉，`sanity.py` 之後就擋住同樣的寫法。
- 盤點時用的情況（`details.md` 的每一張表）變成固定的壓力測試：每一個情境斷言五個性質裡相關的那幾條，並記 Browser 的 process 在過程中長了多少。
- 改到有狀態的協定時，模型一起改，並且「拿掉每一部分確認找得到反例」；模型的不變式同時寫成壓力測試和 debug build 的斷言。
- 動到 `ipc` 的照它的 `soundness.md` 更新；新的行為跑 mutation test。
- WPT：動到的目錄在本機跑，結果不變差。

### 分階段

15 份子 RFC，見 `roadmap.md`。可以先做的原型：量測的基準和壓力測試（不改行為）；訊息最大大小的編譯時檢查（先在 `protocol` 的一個模組上試，看 `postcard` 和現有的型別做不做得到）。

## 缺點

- 15 份 RFC 合計約 9（以 renderer 拆 process 那一份為 1）；第一層約 3.25，是原本的目的。
- 帶上限的型別會動到 `protocol` 的大部分訊息和用它們的每一處，是一次很廣的機械修改。
- 每一個上限都要對照其他瀏覽器選數字，選錯了是相容性的問題。
- 子資源改成 renderer 收齊之後 renderer 的記憶體會多。
- 性質 5 有寫明的例外（user activation 和幾個政策信 renderer 說的；不透明的回應），做完這份它們還在。
- 模型要跟著程式維護；現在這類檢查只在本機跑，改了沒跑不會有東西發現。
- 從「結果做對」到「資料怎麼走」做完之間，大的內容是明確地失敗而不是成功，這段時間比其他瀏覽器差，只是比現在好。

## 理由和其他做法

- **只修查到的問題，不定規則**：之前的草稿就是這樣（照功能切成十份）。問題是查的方法是抽樣，而且沒有東西擋住下一個功能再犯；`BroadcastChannel` 就是例子。
- **一份 RFC 全部做完**：範圍從 `ipc` 的錯誤型別到 `net` 的連線池到 compositor 的 render pass，做不完也審不了。
- **只把一則訊息和佇列的上限調大，或照 Chromium 拿掉**：門檻只是往後移，Browser 替人留的只會更多。
- **用形式化驗證證明整個邊界**：做不到也不划算。可行的是分層：每一種訊息各自的性質交給型別（成本低、全部涵蓋）；少數有狀態的協定用模型；實際執行時的量靠實測。模型只證明寫下來的性質，所以先把五個性質寫下來。
- **靠審查**（Chromium 和 Firefox 改 IPC 的定義要經過專門的審查，這一點是憑記憶、沒有對原始碼）：machopo 沒有那樣的人力，但訊息集中在一個 crate、用 Rust 的型別定義，可以做進工具。
- **不做**：machopo 現在可以被一個網頁用很少的流量讓 Browser 吃掉幾 GiB，被一個分頁讓另一個分頁當掉。

## 先例

2026-12-12 從三個專案的原始碼讀的，逐項的對照和檔名在 `details.md` 的「各瀏覽器的做法」；哪些沒有追到底也在那裡。

- **訊息和佇列**：三家都沒有「一則訊息太大就丟掉並回報成功」。Chromium 現在沒有訊息大小和佇列的配額；Firefox 的上限是 256 MiB，超過時送的一方自己當掉；WebKit 沒找到上限。三家大的內容都自動走共用記憶體。因為積壓而結束 process 的只有 WebKit，結束的是送太多的那個。machopo 「結束收的一方」是自己獨有的。
- **子資源的 body**：Chromium 走 data pipe、renderer 收齊；Firefox 是 128 KiB 的訊息加 1 MiB 的視窗，小的回應不做流量控制；WebKit 對 script、stylesheet、字型在 Network process 收齊才送。
- **WebSocket**：Chromium 逐 frame 轉送、有背壓；Firefox 和 WebKit 在網路這一側組完整的訊息。
- **頁面的狀態**：session history 50、50、100 筆；URL 是 Chromium 2 MiB、Firefox 1 MiB；`pushState` 三家都有次數的限制；`window.name` 三家都沒找到上限。
- **兩邊都檢查**：Chromium 的標題是 renderer 截到 4,096 字、browser 收到更長的當成壞訊息；referrer 兩邊都縮成 origin。這正是規則 4 的樣子。
- **連線**：每個 host 6 條三家一樣；Chromium 另外限制每個 process 沒完成的請求 2,700 個。
- **驗證**：`ipc` 自己的做法（TLA+、Verus、loom）是這份往上延伸的先例。

## 已決定的事項

2026-12-12 確認：

1. **基準**：這份要達成的是「`ipc` 的使用（訊息怎麼送、怎麼收、收了之後留什麼）正確、安全、高效」。不是它的一部分的移出去；是但不重要的記在 `docs/limitations.md`，不排進來。不選「只做子資源的載入」：盤點查到的是同樣幾種缺陷在所有的訊息上重複，只修載入的話下一個功能還是會犯。
2. **五個性質、九條規則和高效的定義**照「詳細設計」。性質 1 是「不會被結束」，不是「不會被記成壞訊息」：只改記法而 renderer 照樣沒了不算。「Browser 不 panic」不另列性質，它是專案原本的規則。
3. **範圍是 15 份子 RFC、三層都留**（`roadmap.md` 的「先後的層次」），照層的先後做：第一層（K1、K2、A1、B1）是原本的目的，子資源的載入。
4. **移出去的四樣**：`ipc` 分成獨立的專案、DevTools 和 WebDriver 對外的通道、`net` 的連線池、user activation 和幾個政策搬到 Browser；E3 不做「不透明的回應要擋到什麼程度」。理由和記在哪裡見 `roadmap.md` 的「審核時移出去的」。性質 5 因此有寫明的例外。
5. **不再擴大**：這份之後不加新的盤點、不加新的子 RFC。之後找到的問題記進 `docs/limitations.md`、在壓力測試加一個情境、排進已有的那一份；只有放不進任何一個性質的才回頭改這份。
6. **路線圖這一層的七個選擇**照「詳細設計」的那一節：先讓規則可以檢查（現有的違反列成只能變短的清單）；先把結果做對再改資料怎麼走；一則訊息和佇列的上限留著當最後的防線；什麼內容用哪一種方式帶；Browser 不替伺服器收齊 body；量過再改；兩邊都能結束的物件用同一套「結束的握手」。
7. **論證用形式化驗證加強的地方**：15 份裡 7 份帶模型或證明（`roadmap.md` 的「哪幾份需要模型或證明」）；模型的不變式同時是壓力測試和 debug build 的斷言；模型和證明在本機跑（見 2026-12-13 第 16 條），協定改了而模型沒改由 `sanity.py` 擋。不對 `browser`、`renderer` 的程式本身做證明，不用模型證明授權，預算表也不引入 Verus（見 2026-12-13 第 11 條）。
8. **之後的實作不打破這份達成的**靠 K1 和 K2：帶上限與複合預算封裝的型別和編譯時大小檢查（`MaxWireLen`）、不能丟掉的送訊結果（5 個邊界 crate 的 per-crate `clippy::let_underscore_must_use` 與 `sanity.py` 舊債控管）、`BadMessageReason` 編譯期窮舉表與非預設訊息的精簡標註、每一個檢查的反面測試和熱路徑的計數測試在 `cargo test` 裡（每次 push 的 CI 跑），壓力測試在本機跑（見 2026-12-13 第 16 條）；性質和規則寫進 `docs/architecture.md`、`protocol` 的 README 和 process 邊界的 skill。
9. **做完的定義**：`sanity.py` 裡現有違反的清單是空的；K2 的壓力測試和熱路徑的測試都過（計數測試在 `cargo test` 裡，壓力測試在本機跑過）；模型和證明在本機跑過；所有非固定或帶狀態的訊息都有標註，且總覽由程式產生在 `crates/protocol/`（不回寫已凍結的 RFC）；這份列的 `docs/limitations.md` 項目都刪掉或更新了。（第一項由第 23 條改：收尾時清單沒有清空。）

2026-12-13 審核修訂（對照實際程式碼與工具鏈調整，原本寫進 K1 的空架子移到實際使用它的子 RFC）：

10. **拿掉 K1 裡尚無消費者的空架子，改由第一個使用者落地**：等回答的請求型別與每個 renderer 的預算表移至 **A1**（`C2` 改依賴 `A1`）；規則 8 的宣稱包裝型別與規則 9 的跨源資料包裝型別分別移至 **E1**、**E3**。不選在 K1 先建空型別：還沒面對實際所有權、同步等待與跨 thread 邊界前容易定錯介面，也在 `main` 留下未啟用的半成品 API。
11. **預算表不用 Verus**：改用純 Rust `checked_add`／`checked_sub`（受 workspace `clippy::arithmetic_side_effects` 守住）加 RAII 守衛防漏還與雙重釋放，配單元／屬性測試。不選把 `vstd` 與 `cargo-verus` 拉進 `browser` 或 `protocol`：風險在狀態機漏還而非 20 行加減法，引入工具鏈成本與風險不成比例；Verus 維持只用在 `ipc` 核心複雜演算法。
12. **規則 2 改採 per-crate `clippy::let_underscore_must_use`**：不開到全 workspace（避免波及非邊界 crate），改比照 panic lint 只在 5 個邊界 crate（`browser`、`renderer`、`compositor`、`viz`、`protocol`）開啟 `#![warn(clippy::let_underscore_must_use)]`（測試放行）；實測這 5 個 crate 合計 265 處中 217 處（82%）正是 `.send()`、非 send 僅 48 處，比在 `sanity.py` 撰寫語法掃描器簡單且零漏報。既有 217 處 `.send()` 貼帶理由的 `#[expect]`，由 `sanity.py` 禁 `#[allow]` 並鎖定舊債標記只減不增。
13. **規則 1 編譯時最大大小（`MaxWireLen`）採雙軌制**：欄位獨立有界的訊息用 `BoundedString<N>`／`BoundedVec<T, N>`／`BoundedBigBuffer<N>`／`BoundedRelayBuffer<N>` 編譯期推算；跨欄位聯合上限（如 `CompositorFrame`、`PostData`）與遞迴型別（如 `WebDriverValue`）改用 `BoundedWire<T, MAX>` 或經審計並附實測的手寫 `impl MaxWireLen`；細節已由 [RFC 0204](../0204-process-boundary-checks/README.md) 原型驗證並定案。
14. **精簡訊息標註與編譯期 `BadMessageReason` 登記**：`BadMessageReason` 48 種理由改由 Rust 編譯期窮舉 `match` 表登記送端檢查點與測試；訊息標註不對每個固定大小無狀態訊息重複貼 5 題散文，產生的總覽放在 `crates/protocol/` 而非回寫已凍結的 `rfcs/0203-process-boundary-roadmap/inventory.md`。
15. **補齊 panic lint 漏項與允許兩個小 bug 提前修**：K1 的不可信輸入 panic lint 補上漏列的 `crates/ipc`，`shell` 涵蓋 `automation_session.rs`、`devtools_pipe_handler.rs`、`automation_cookies.rs` 與 `devtools_http_handler.rs`；**E3** 的跨源 `history.state` 洩漏與 **E1** 的 IndexedDB transaction 編號撞號不依賴第一層，允許先獨立修掉；**K2** 規劃 CI 壓力測試時須配合 GitHub Actions runner 的記憶體縮放規模（這一項由第 16 條取代：壓力測試不上 CI。原本寫的「約 7 GiB」也不對：公開的 repo 的 `ubuntu-24.04` 是 4 CPU、16 GB，2026-12-13 照 GitHub 的文件）。

2026-12-13 確認（K2 的檢查放在哪裡跑）：

16. **K2 的檢查大多在本機手動跑，現有的 CI 只加 Browser 的 fuzzer**：壓力測試（`test.py boundary`）、吞吐量的量測、模型和證明（`ipc` 的 TLA+、Verus、Miri、loom 和 shuttle、fuzzer，和之後各份子 RFC 加的模型）在本機手動跑：每一份子 RFC 每段結束時跑壓力測試，改到 `ipc` 時跑它的檢查（和 WPT 一樣，改到哪裡跑哪裡），什麼時候跑由 K2 寫進 `docs/testing.md` 和 testing 的 skill。`ipc` 之後會分成獨立的 repo，它的檢查到時候由它自己的 CI 跑（`docs/test-gaps.md` 原本的打算）。熱路徑的計數測試和假的 renderer 的反面測試寫在 `cargo test` 裡，跟著現有的 `cargo test --workspace` 每次 push 跑，不加 job。只有 Browser 收 renderer 訊息的 fuzzer 加進 `nightly.yml`：一個 job，語料存在快取裡一天天累積，失敗時上傳輸入。不選全部放上每天的 CI（第 7、8、9 條原本的寫法）：壓力測試要幾 GiB 記憶體、在 runner 上容易不穩，nightly 常常是紅的就沒有人看；`ipc` 很少改，每天花一小時以上跑 Miri 多半在重跑一樣的東西；五種工具要另外裝，target 目錄和 debug 的快取搶 10 GB。代價是手動的檢查漏跑時，退步要到下一次有人跑才看得到。

2026-12-13 補充（端對端架構審核，不新增子 RFC，依第 5 條把漏項併入既有子 RFC 並補齊設計約定與「之後的可能」）：

17. **四項缺口併入既有子 RFC（不回頭動 K1，也不新增子 RFC）**：
    - **A1**：定下跨行程共用預算（如 `BlobStorageContext` 全域 256 MiB）的 per-renderer 份額與跨行程所有權移轉（A 傳 Blob 給 B 後 A 離開）的記帳規則。
    - **B2**：`ipc::codec` 禁止單則訊息重複引用同一個 region 編號（或累計複製量不得超過單則上限，違反回 `BadMessage`），堵掉小訊息重複複製的放大洞；`ipc::endpoint` 限制每條通道未回報 `Mapped` 的 pending lane 數（例如 16–32，不再放任到 1,024 佔用 Browser fd）；若 A1 未先改，一併落實 `BlobStorageContext` per-renderer 份額上限。
    - **E1**：檢查並阻擋被攻破的 renderer 透過 Browser `net`（`fetch`／WebSocket／導覽）存取 Browser 自己開在 `127.0.0.1` 的 DevTools／WebDriver 管理 port，並補假 renderer 反面測試。
    - **C2**：訂定每個 renderer 未完成載入數上限時，對齊沒有 `net` 連線池時的全局 fd 安全水位，避免單一或少數分頁打爆預設 fd 上限。
18. **A1 壓力測試採「預算表＋真實 Browser RSS 雙軌並存」**：A1 將預算表接到 `test.py boundary` 時，新增預算表的精細斷言，並**保留**既有的真實 Browser RSS 峰值檢查與看門狗（不取代）。不選只看預算表：預算表是程式自行記帳，若 `net`、wgpu、解壓縮或新結構漏掛守衛會造成測試假綠。
19. **避開單通道停讀死鎖、跨功能佇列疊加與斷點誤殺**：
    - **C2** 放棄以「停讀整條控制通道」作為 IO thread 交給 UI thread 的來源節流：單條控制通道同時承載 `Released`、`PipeRead`、`CancelResource`、Viz 幀與同步回覆，停讀易造成隊頭阻塞或跨執行緒死鎖，也會把背壓推回固定 256 MiB 的送端佇列而逼使正常 renderer 斷線；改採按訊息合流（coalescing）／有界佇列加 per-feature 信用額度／超限回錯。
    - **B3／B4／B5／B6** 設計各子系統接收端流控額度時，須確保多項非背壓推播併發的加總仍低於 256 MiB 通道佇列上限，不因跨功能疊加違反性質 1。
    - **A1** 補等待逾時（`PortReleaseDone`、`AdvanceFocus`、commit 等）時，須避開 DevTools 停在斷點（nested pause loop）期間誤斷正常分頁／port，並確認送往 Browser UI thread 的同步呼叫（`CreateNewWindow`、`OpenStorageArea`）不與 UI thread 等 renderer 回覆形成互等。
20. **A4 結束握手只抽端點層級輕量原語**：第 6 條第 7 項改為只抽「端點層級的退役編號寬限期與 ack barrier」原語共用一個 TLA+ 模型，不強將 frame tree 級聯拆除與 port 跨行程移交塞進同一個高階狀態機。
21. **第一層驗收補跨平台實跑與共享 IO 延遲量測**：K2 合併後（或第一層結束前）於 macOS 與 Windows 各實跑一次 `test.py boundary`，提早補齊 Mach port／Named Pipe 的跨平台預期；B1 驗收除單分頁 `bench.py ipc` 外，加測「分頁 A 高速 data pipe 下載、分頁 B 測小訊息／輸入延遲」，確認單條共享 Browser IO thread 不被拖垮。

2026-12-17：

22. **C2 縮小，連線和載入的個數另開一份**：C2 裡正常的頁面碰得到的只有「每個 renderer 沒完成的載入數」（K2 的 `small-fetches-at-once`、`fetches-to-a-silent-server`、`fetches-unread-at-once`），它和第 4 條移出去的 `net` 連線數上限一起由 [RFC 0225](../0225-connection-and-load-limits/README.md) 做。這是從 C2 拆出來的，不是新的盤點，第 5 條不變。C2 其他的項目（Browser 裡的佇列、輸入事件在等待時的合併、frame／worker／port 的個數、佇列裡跟著訊息的 fd、字型的 thread、共用的 IO 和 Viz thread 上一個 renderer 能佔的時間、一直開分頁）延後：要攻破 renderer 才碰得到，或照盤點的實測沒有發生；之後碰到了再排。第 17 條 C2 的「對齊 fd 的安全水位」由 RFC 0225 照 Chromium 調高 Browser 的 fd 上限回答。

2026-12-18（收尾）：

23. **收尾時只能變短的清單不清空，沒做完的列進「之後的可能」**：第 9 條的「`sanity.py` 裡現有違反的清單是空的」沒有達到。型別上沒有上限的欄位、丟掉送的結果的 `#[expect]`、Browser 裡沒有上限的佇列都還有（K1 上線時和收尾時的數字在 `progress.md`）；剩下的在盤點和 K2 的實測裡都沒有出事：導覽、`network` 的請求和回應、WebDriver 和 DevTools、shared worker 的啟動參數、blob、字型、鍵盤事件的訊息，和 renderer 送給 Browser、只在 Browser 不在或拒絕那一則時才失敗的地方。每一份子 RFC 清掉了它碰到的，清單照舊擋住新的違反。選擇照實收尾：路線圖改成已完成，沒做完的（這幾張清單、C2 延後的、各份子 RFC 縮小或交給別份而沒有人接的）都列進「之後的可能」，之後改到那一則訊息或那一段送的程式時順手清。不選先開一份清舊債的子 RFC 再收尾：規模約 M，每個欄位要定上限、每一處要定送不出去時怎麼辦，又是一輪逐則訊息的工作，修的卻是沒有出事的路。不選留在「已接受」等清完：路線圖會一直沒有結，第 5 條也已經不再加子 RFC。

## 待決定

無：每一份子 RFC 的做法定在它自己的「已決定的事項」；盤點裡沒有人回答的（`details.md` 的「還沒查的」、`inventory.md` 只讀了程式的判定）列在下面。

## 之後的可能

路線圖排了而沒做完的（第 23 條）：

- **K1 的只能變短的清單清空**：型別上沒有上限的欄位改成帶上限的型別（導覽的 `CommitNavigation`、`BeginNavigation`、`NavigationLoad`；`network` 的 `ResourceRequest`、`ResponseHead`、`RedirectInfo` 的 URL 和標頭，A2 延後的回應的 URL 在這裡；WebDriver 和 DevTools 的訊息；shared worker 的啟動參數；blob、字型、鍵盤事件；A2 交給 A4 和 C2、兩份都沒做的 `<select>` 的選項清單）。丟掉送的結果的地方逐一定送不出去時怎麼辦（大多是 renderer 送給 Browser 的）。Browser 裡沒有上限的佇列加界（和下一項一起）。清完時 `legacy_unbounded` 和這幾張表一起拿掉。
- **C2 延後的**（第 22 條）：IO thread 交給 UI thread、`net`、Viz 的佇列，和 Viz 交給 GPU thread 的，加界、合流或照功能給額度（不停讀整條通道，第 19 條），帶著 `roadmap.md` 排給它的 TLA+ 模型；輸入事件在等待時的合併；frame、worker、port 的個數，和 B5 交過來的 shared image、frame sink 的個數；佇列裡跟著訊息的 fd 算進上限；字型的 thread 不讓一個 renderer 擋住別人；共用的 IO 和 Viz thread 上一個 renderer 一輪能佔的時間；被攻破的 renderer 一直開分頁的節流（E1 也交到這裡）。B4 量到的「IO thread 交給 UI thread 的佇列沒有上限」屬於第一項（`docs/limitations.md` 有記）。
- **預算表補齊**：現在只有 blob 一項。port router、WebSocket、`BroadcastChannel`、DOM storage、Viz 的 shared image 各有自己的上限，A1 排給 B4、B5、C2 搬進來，三份都沒有搬。被攻破的對端的 fuzzer 也還沒有「不超過預算」的斷言（RFC 0205 第 11 條等的就是這張表）。
- **renderer 之間的小訊息每個接收端的額度**：B4 只讓大的內容不排在佇列裡，每則 64 KiB 以下的則數沒有上限（RFC 0231 第 8、15 條；`docs/limitations.md` 有記）。
- **Browser 按文件取消載入的保底**：A3 只由 renderer 取消（RFC 0229 第 1 條不選的 (B)），之後發現 renderer 有漏送的路再做。
- **`docs/hot-paths.md` 裡比 Chromium 多做的路**：例如讀 `document.cookie`、`navigator.cookieEnabled` 每次都同步等 Browser（Chromium 有版本號，沒變就不問；`cookieEnabled` 不問）。「高效的定義」要它們排進子 RFC 或記進 `docs/limitations.md`，都還沒有。
- **沒量的**：Browser 的 IO thread 的佔用（`bench.py ipc` 量吞吐量和延遲，CPU 只對 canvas 的 case 量整個 process tree）；B1 的「分頁 A 大量下載時分頁 B 的輸入延遲」（headless 量不到，只量了小訊息的延遲；第 21 條）。
- **盤點裡沒有人回答的**（`details.md` 的「還沒查的」）：Viz 在視窗模式（有 GPU 的 shared image）下的實測；cookie 附在 `no-cors` 請求上的規則（`SameSite`、分割）；Firefox 和 WebKit 實際跑；`window.name` 為什麼比 Chromium 多一倍；`localStorage` 的批次寫入之後 Browser 的記憶體會不會降；255 條 WebSocket 同時各拿一則訊息；renderer 之間 transfer 的 `ArrayBuffer`、`ImageBitmap`、`OffscreenCanvas`、帶著 blob 的訊息、對別的 process 的 frame 設很長的 `location`、shared worker 有很多個 client 的情境；B4 之後的情境在 macOS 和 Windows 上重跑；`inventory.md` 只讀了程式的判定，和標「讀」、「推」的每一項。

原本就不在這份的：

- 單條控制通道的優先權／QoS 分流（互動與控制面與大量 `PipeData` 分開排程；B1／B2 做完後若實測大下載／上傳拖慢同分頁輸入或掉幀再做）。
- 共用記憶體 region pool 的閒置回收、縮容與防階級碎片化（避免長時間開啟多分頁滯留或前期小塊佔滿 64 MiB 後大訊息被迫退回 inline）。
- Hang Monitor 給使用者看的那一半：沒有回應的 renderer 在視窗裡問使用者要等還是結束（Chromium 的做法；`docs/limitations.md` 有記）。關分頁不等 renderer 結束、輸入和 commit 沒有回答時記成「沒有回應」，A1 已經做了（RFC 0211）。
- Origin 磁碟總空間配額（IndexedDB／Storage／Cookie 磁碟上限，與 `StorageManager` 一起考慮）。
- 跨 API 通道的端對端因果順序（例如 `SetCookie`／`localStorage` 寫完立刻走 `MessagePort` 通知另一個 renderer）。
- 三方以上多跳級聯（`A → B → C` 跨站嵌套中途 B 崩潰）與 `SharedWorker` 多對一扇入的壓力測試。
- 低線材高記憶體展開的反序列化放大，與 GPU／Viz 算力節流與真實 VRAM 上限（未來拆分 GPU process 或遇到高展開結構時處理）。
- 啟動交接（`ChildInit` 納入 `MaxWireLen`、child 啟動卡死逾時）、Linux `PR_SET_PDEATHSIG`，以及 OS 配置失敗（`Platform::create` 回 `None`）的降級測試。
- `ipc` 分成獨立的專案（照 `sunaba` 的做法）；等這份改它的介面的那幾份（A1、B2、C2）做完。它的模型、證明、Miri、loom、shuttle 和 fuzzer 到時候由它自己的 CI 跑（「已決定的事項」第 16 條）。
- user activation 由 Browser 自己記（Chromium 的做法），popup blocker、sandbox 的導覽、關閉分頁的政策搬到 Browser；擋跨來源內容的檢查補完整；`net` 的連線總數上限和排隊（每個 host 的上限見第 22 條）；DevTools 和 WebDriver 對外的通道加上限。
- 一個 renderer 寫的資料（`postMessage` 的內容、`history.state`、IndexedDB 的值）在另一個 renderer 被解開時夠不夠嚴：這次沒有盤點。
- 授權和順序這兩輪對照 Chromium、Firefox、WebKit 的原始碼。
- 用這裡定下來的路做還沒有的功能：request body 用 `ReadableStream`、`sendBeacon`、`WebAssembly.instantiateStreaming`、媒體的載入。
- 請求的優先序（Chromium 的 `ResourceScheduler`）。
- `net` 拆成獨立的 process：子資源改完之後 `net` 不替別人留大的資料，拆的時候少一個要搬的東西。

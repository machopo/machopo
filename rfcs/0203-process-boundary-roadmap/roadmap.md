# RFC 0203 的路線圖：要開哪些 RFC、誰先誰後

這份放「把 process 的邊界改到符合 `README.md` 的五個性質和九條規則，要切成哪些 RFC、規模、相依、順序，和每一份開始前要定的事」。為什麼這樣切、路線圖層級的選項在 `README.md`；盤點的實測和各瀏覽器的對照在 `details.md`，每一種訊息的判定在 `inventory.md`，這裡不重複。

切法、層次和順序在 2026-12-12 確認，2026-12-13 依程式碼現況微調 K1 與其他子 RFC 的分工與檢查方式（`README.md` 的「已決定的事項」第 10 到 15 條）、確認 K2 的檢查大多在本機手動跑（第 16 條），同日端對端架構審核補齊四項既有子 RFC 缺口、雙軌 RSS＋預算表斷言、C2 不停讀通道與 A4 輕量原語約定（第 17 到 21 條）；2026-12-14 補上平行實作時的子系統互斥、波次與泳道規劃。

**2026-12-18 做完**：下面的表裡每一份都連到它的 RFC，做的時候定的事在各份的「已決定的事項」，「每一份開始時要定的」各項後面記著結果。C2 只做了「每個 renderer 沒完成的載入數」（[RFC 0225](../0225-connection-and-load-limits/README.md)），其餘延後；沒做完的列在 `README.md` 的「之後的可能」（第 22、23 條）。

## 先後的層次

這份的範圍是從「改善子資源的載入」一路查出來的；判斷留不留的基準是「這是不是 `ipc` 的使用（訊息怎麼送、怎麼收、收了之後留什麼）正確、安全、高效的一部分」。15 份分成三層，2026-12-12 確認三層都留、照層的先後做；之後要縮小時可以整層延後或另外開，層和層之間不互相卡住（除了都要 K1、K2）。

| 層 | 哪幾份 | 合計 | 做完得到什麼 |
| --- | --- | --- | --- |
| **一：原本的目的** | K1、K2、A1、B1 | 約 3.25 | 子資源的載入不再由 Browser 收齊、太大的有結果；規則 1、2 有東西守著，新的違反進不來 |
| **二：一般的頁面實測會出事的** | A4、A2、A3、B2、B4、B5、B3、E3，加上 E1 的「IndexedDB 的編號」那一項 | 約 4.25 | `details.md` 裡每一個實測到的情況（renderer 被結束、Browser 的記憶體沒有上限、資料給了別的網站）都修掉 |
| **三：要攻破 renderer 才碰得到的** | E1 其餘的部分、C2、B6 | 約 1.25 | 性質 5 剩下的缺口，性質 3 的「個數」那一半 |

**這份之後不再加新的盤點，也不再加新的子 RFC**。之後找到的問題：記進 `docs/limitations.md`，在 K2 的壓力測試加一個情境，排進已有的那一份；只有放不進任何一個性質的才回頭改這份。不夠好但不重要的留在 `docs/limitations.md`，不排進來。

### 審核時移出去的

2026-12-12 照上面的基準審過一次，下面四樣不是 `ipc` 的使用，移出這份（都還記著：在 `docs/limitations.md` 裡，或在 `README.md` 的「之後的可能」裡；要放回來時各是一份）：

| 原本的 | 為什麼移出去 | 現在記在哪裡 |
| --- | --- | --- |
| `ipc` 分成獨立的專案 | 是專案怎麼包裝，和訊息處理得對不對無關 | `README.md` 的「之後的可能」 |
| DevTools 和 WebDriver 對外的通道（client 不讀時的佇列、`machopodriver` 的 HTTP body） | 對端是外部的 client，不是 renderer；renderer 送的 DevTools 訊息留在 E1 | `docs/limitations.md` 的「WebDriver 和自動化」 |
| 每個 host 和合計的連線數、排隊 | 是 `net` 的連線池，不經過 `ipc`；「每個 renderer 沒完成的載入數」留下來，併進 C2 | `docs/limitations.md` 的「網路」 |
| user activation 改由 Browser 自己記、popup blocker 和 sandbox 的政策搬到 Browser | 要在 Browser 加一套新的狀態，是一個功能，不是修訊息的處理；性質 5 在這一點上有寫明的例外 | `docs/limitations.md` 的「隔離」和「iframe」 |

另外 E3 裡「不透明的回應要擋到什麼程度」只留下記錄（`docs/limitations.md` 的「隔離」），不在 E3 做：那是擋跨來源內容的檢查完不完整的問題，要另外設計。

## 規模

沿用 [RFC 0122](../0122-site-isolation/roadmap.md) 的基準（以 renderer 拆 process 的 RFC 0004 為 1）：**S** 是 0.25 以下，**S–M** 0.25 到 0.4，**M** 約 0.5，**M–L** 0.65 到 0.85，**L** 約 1。

## 要開的 RFC

代號只在這份裡用，建立時再取編號、換成連結。「規則」那一欄是 `README.md` 的規則編號。

### 軌道 K：讓規則可以檢查

這兩份不修任何現有的問題。它們讓之後的每一份有東西可以對，也讓修的期間不會再多出新的違反。

| 代號 | 範圍 | 規模 | 依賴 | 主要動到 | 規則 |
| --- | --- | --- | --- | --- | --- |
| **[K1（RFC 0204）](../0204-process-boundary-checks/README.md)** 規則的檢查 | `protocol` 的帶上限型別（字串、陣列、位元組）與複合預算封裝型別（`BoundedWire`／審計手寫 impl），加上 `MaxWireLen` 編譯時最大線材長度檢查（雙軌制）；`sanity.py` 不准訊息裡有裸的 `String`、`Vec`，現有的違反列成一張只能變短的清單；送的結果不能丟掉（5 個邊界 crate `browser`/`renderer`/`compositor`/`viz`/`protocol` 採 per-crate `clippy::let_underscore_must_use`［測試放行］，既有 `.send()` 標 `#[expect]`，由 `sanity.py` 禁 `#[allow]` 並鎖定舊債只減不增）；壞訊息（`BadMessageReason`）每一種理由在編譯期窮舉表登記「送的一方在哪裡先檢查」與對應測試；Browser 這一側沒有上限的佇列和跨行程通道的建立也列進只能變短的清單；對非固定或帶狀態的訊息加上精簡結構化標註，`sanity.py` 檢查沒有漏標並可於 `crates/protocol/` 產生清單（不回寫已凍結的 RFC）；五個性質和九條規則寫進 `docs/architecture.md` 的「Process 的邊界」、`protocol` 這個 crate 的 README（現在沒有，新增一份）和 process 邊界的 skill；不可信輸入的 panic lint 補上還沒涵蓋的地方（`protocol` 其餘 15 個模組、`ipc`、`shell` 解析 DevTools 與 renderer 輸入的 4 個檔案） | M | 無 | `protocol`、`ipc`、`scripts`、`browser`、`renderer`、`compositor`、`viz`、`shell` | 1、2、4（檢查的部分） |
| **[K2（RFC 0205）](../0205-boundary-stress-suite/README.md)** 壓力測試和基準 | 盤點用的頁面和伺服器整理成固定的套件（`scripts/` 底下，在本機手動跑，不上 CI）：每個情境斷言相關的性質、記 Browser 的 RSS 和 fd；「守規矩的對端」和「被攻破的對端」兩種 fuzz 的對端，和一個可以照表送違反訊息的假的 renderer（授權的反面測試用）；**熱路徑的清單**（第一個交付物，「高效」的定義就是它）：renderer 同步等 Browser 的每一個地方，每個畫面、每個輸入事件、每個子資源各送幾則訊息、過幾條 thread，大內容每一條路複製幾次，各自和 Chromium 的做法對照；基準的數字：小子資源的訊息數和 main thread 的 task 數、大子資源和串流的吞吐量、WebSocket 的吞吐量（接上 blink_perf 的 `websocket/`）、Browser 的 IO thread 的佔用；效能分兩種守：數得出來的（一個小子資源幾則訊息、幾次複製、main thread 幾個 task）寫成會失敗的測試，量出來的（吞吐量）在本機量、不當門檻；計數和反面的測試在 `cargo test` 裡（跟著每次 push 的 CI），只有 Browser 收 renderer 訊息的 fuzzer 加進每天的 CI，其他的（壓力測試、`ipc` 的模型和證明）在本機手動跑（`README.md` 的「已決定的事項」第 16 條） | M–L | 無（和 K1 可以同時做） | `scripts`、`docs/testing.md`、`docs/benchmarks.md` | 全部（量的部分） |

### 軌道 A：把結果做對（不改資料怎麼走）

| 代號 | 範圍 | 規模 | 依賴 | 主要動到 | 規則 |
| --- | --- | --- | --- | --- | --- |
| **[A1（RFC 0211）](../0211-request-results-and-budgets/README.md)** 送不出去的要有結果 | 送的函式不再把「被拒絕」回報成功；導入統一的「等回答的請求」型別（還沒回答就被丟掉時自動送出失敗），每一種等回答的請求在訊息送不出去時得到失敗，同步的等待也收得到；沒有逾時的等待補上期限或失敗的路（commit、跨 process 的焦點交接、`BeginFrame` 的回答、port 的交接，並避開 DevTools 斷點暫停誤殺與 UI thread 同步互等）；導入每個 renderer 的預算表型別（純 Rust `checked_*` 加 RAII 守衛，不用 Verus）並定下跨行程共用預算（如 `BlobStorageContext`）的 per-renderer 份額與所有權移轉記帳規則，`net` 收齊的 body 一超過送得出去的大小就停，收齊而還沒送的合計算進每個 renderer 的預算；K2 的壓力測試新增預算表的精細斷言（帳上的數字經過 automation pipe 讀）並保留真實 Browser RSS 峰值檢查與看門狗（雙軌並存）；佇列滿仍然關掉通道，但記成「沒有回應」；renderer 因為通道斷掉而結束時留下原因 | M–L | K1 | `protocol`、`ipc`、`browser`、`renderer`、`net`、`viz`、`blob_storage` | 2、3 |
| **[A2（RFC 0216）](../0216-page-state-limits/README.md)** 頁面的狀態加上限 | URL 的長度；session history 的筆數、`history.state` 的大小、`pushState` 的次數；`window.name`、frame 的名字、`srcdoc`；標題由 renderer 先截；`localStorage` 的寫入批次照 key 合併；被擋下的彈出視窗不留 POST body；先查清楚很長的 URL 在 Browser 裡為什麼放大約 100 倍 | M | K1 | `browser`、`renderer`、`dom_api`、`protocol` | 1、3、4 |
| **[A3（RFC 0229）](../0229-follow-the-owner/README.md)** 跟著主人結束 | 文件離開、元素移除時取消不走串流的子資源；`blob:` URL 的載入可以取消；WebSocket 中止之後不留著連線；renderer 結束時它的 frame sink 從 Viz 拿掉；送不出去的訊息帶著的 port 和 blob 的授權收回；停在啟動中的 shared worker、每個 worker 的紀錄、晚到的同步回答清掉；`keepalive` 的請求有配額 | M | K1 | `renderer`、`browser`、`net`、`viz` | 5 |
| **[A4（RFC 0218）](../0218-bad-message-guards-and-interleaving/README.md)** 壞訊息的理由逐一對過 | 48 種理由每一種確認守規矩的 renderer 碰不到，包含訊息在路上交錯的情況（frame 被換掉或移除之後的編號、worker 結束之後的 WebSocket、embed 被換掉之後的 surface；抽出端點層級退役編號與 ack barrier 輕量原語共用模型，不強把 frame tree 級聯拆除與 port 移交塞進同一高階狀態機）：referrer 由 renderer 先縮短；compositor 送之前照 render pass 的上限處理；port 排著的量超過時讓送的一方知道，不是之後當成壞訊息；blob 的段數、表單的檔案數、WebSocket 的 URL、IndexedDB 的名字在 renderer 先檢查；每一種各有「頁面碰不到」的測試 | M–L | K1（和 A1、A2、A3 可以同時做） | `renderer`、`compositor`、`dom_api`、`browser` | 4 |

### 軌道 B：大的資料怎麼走

| 代號 | 範圍 | 規模 | 依賴 | 主要動到 | 規則 |
| --- | --- | --- | --- | --- | --- |
| **[B1（RFC 0215）](../0215-subresource-response-bodies/README.md)** 子資源的回應 | 不走串流的載入（`<script>`、module、stylesheet、`<img>`、CSS 的圖、字型、wasm、同步 XHR、worker 的主 script、`importScripts`、shared worker 的主 script、`fetch(blob:)`、`blob:` 的導覽）不再由 Browser 無上限地收齊、塞進一則訊息；renderer 這一側收齊時的上限；三個同步的等待怎麼收；驗收除單分頁基準外，加測分頁 A 高速 data pipe 下載時分頁 B 的小訊息與輸入延遲 | L | A1、K2 | `net`、`browser`、`renderer`、`protocol`，可能有 `ipc` | 1、3 |
| **[B2（RFC 0219）](../0219-renderer-to-browser-content/README.md)** renderer 送給 Browser 的大內容 | `fetch()`、XHR 上傳的 body；`createObjectURL()` 的內容；對端開的 data pipe 在 `ipc` 裡加上限（容量、條數），連同 IO thread 對全部的 pipe 每輪掃一次的成本；`ipc::codec` 禁止單則訊息重複引用同塊 region（防放大複製）；`ipc::endpoint` 限制每條通道未回報 `Mapped` 的 pending lane 數（防吃 fd）；落實 `BlobStorageContext` per-renderer 份額上限（若 A1 未改） | M–L | A1 | `ipc`、`protocol`、`renderer`、`net`、`browser`、`blob_storage` | 1、3、4、7 |
| **[B3（RFC 0220）](../0220-websocket-receive-flow-control/README.md)** WebSocket 收訊息 | Browser 替每條連線留的大小有界：逐 frame 轉送、由 renderer 組訊息，或留在 Browser 組但每條連線和合計都有預算；每個 renderer 合計的額度（與 B4／B5／B6 非背壓推播併發加總低於 256 MiB 通道佇列上限） | M | K2 | `net`、`browser`、`renderer`、`dom_api` | 3、6 |
| **[B4（RFC 0231）](../0231-messages-between-renderers/README.md)** renderer 之間的訊息 | `BroadcastChannel` 的扇出；跨 process 的 `window.postMessage` 和 `MessagePort` 超過一則的內容；連續好幾則大的 `window.postMessage`；port 在 transfer 途中排著的訊息；`window.name` 和 frame 的狀態複製給每個 proxy；`storage` 事件的扇出（各接收端流控與 B3／B5／B6 併發加總低於 256 MiB 通道佇列上限） | M | A1 | `browser`、`renderer`、`protocol` | 1、6 |
| **[B5（RFC 0222）](../0222-pixels-to-viz/README.md)** 給 Viz 的像素 | canvas 的快照和 tile 的像素超過一則訊息或排滿佇列的情況（很大的 canvas、很多 canvas 同時重畫、沒有 GPU 的 shared image 時帶在 frame 裡的像素）；canvas 算進 tile 的預算；shared image 的上限照 process 算、一個 client 用不完大家共用的合計；超過時頁面看得到的結果（流控與 B3／B4／B6 併發加總低於 256 MiB 通道佇列上限） | M | A1、K2 | `compositor`、`viz`、`protocol`、`browser` | 1、3、6 |
| **[B6（RFC 0223）](../0223-indexeddb-and-storage-limits/README.md)** IndexedDB 和 storage 的大值 | IndexedDB 的結果有額度（不是做好就送，與 B3／B4／B5 併發加總低於 256 MiB 通道佇列上限）；名字的合計和 `databases()` 的清單有界；開著的資料庫和連線有上限；DOM storage 的工作佇列有界 | S–M | A1 | `indexed_db`、`browser`、`dom_api` | 1、6、7 |

### 軌道 C：個數

| 代號 | 範圍 | 規模 | 依賴 | 主要動到 | 規則 |
| --- | --- | --- | --- | --- | --- |
| **C2**（縮小，只做了每個 renderer 沒完成的載入數：[RFC 0225](../0225-connection-and-load-limits/README.md)；其餘延後）Browser 裡的佇列和每個 renderer 的物件數 | IO thread 交給 UI thread、`net`、Viz 的佇列，和 Viz 交給 GPU thread 的，採有界佇列、按訊息合流（coalescing）或 per-feature 信用額度（不以停讀整條控制通道節流）；輸入事件在等待時的合併；frame、worker、port 的個數；每個 renderer 沒完成的載入數（對齊沒有 `net` 連線池時的全局 fd 安全水位）；佇列裡跟著訊息的 fd 算進上限；字型的 thread 不讓一個 renderer 擋住別人；共用的 IO thread 和 Viz thread 上，一個 renderer 一輪能佔的時間有上限；被攻破的 renderer 一直開分頁的節流 | M | K1、A1（預算表） | `browser`、`viz`、`ipc`、`renderer` | 3、7 |

### 軌道 E：授權

| 代號 | 範圍 | 規模 | 依賴 | 主要動到 | 規則 |
| --- | --- | --- | --- | --- | --- |
| **[E1（RFC 0224）](../0224-browser-authorization-and-claims/README.md)** 編號和宣稱由 Browser 查 | 導入 renderer 宣稱（來源、URL、位置等）的包裝型別，要用就得經過檢查函式；IndexedDB 的 transaction 編號照 client 分開（已於 A1 完成）；導覽的編號要屬於送的 frame；DevTools 的 session 狀態和訊息只收 session 接著的那個 renderer 送的；`StorageEvent.url`、hit test 的座標、referrer、選單的位置對照 Browser 知道的；換網站時舊的 frame sink 有期限；阻擋 renderer 透過 Browser `net` 存取本機 `127.0.0.1` 的 DevTools／WebDriver 管理 port；現有的檢查裡沒有測試的每一個補上「假的 renderer 違反它」的測試 | M | K2（假的 renderer；IndexedDB 編號一項已於 A1 完成） | `browser`、`indexed_db`、`net`、`shell`、`protocol`、`driver` | 8 |
| **[E3（RFC 0206）](../0206-cross-origin-data-filtering/README.md)** 只給該看的 | 導入帶著別的來源資料的欄位包裝型別（`OriginBound<T>`、`RedirectChain`），送出前經過來源／鎖過濾函式；歷史紀錄的 `history.state` 和 blob 只送給和那筆紀錄同來源的文件（含修復 `loaded_again` 與 `loaded_back` 二次外洩）；`CreateLocalRoot` 去前站 `origin`、COOP 與 `BrowsingInstanceSwap::Security` 先清 `window.name`，從 `FrameReplicationState` 移除他站 `origin` 與未用 `sandbox`（同 `BrowsingInstance` proxy 保留 `name`）；導覽轉址改於 Browser 計算固定大小 `RedirectSummary`（不送轉址 URL）；`frame-ancestors` 違規改由 Browser 直發 DevTools `Log.entryAdded`（移除 `ReportCspViolation`）；字型檔編號與 `BeginFrame` 等共用遞增計數器屬低度側通道，不拆表、記於 `docs/limitations.md` | S–M | 無 | `browser`、`protocol`、`renderer`、`dom`、`dom_api`、`shell` | 9 |

合計約 9。

## 相依和順序

### 硬相依與軟衝突

下圖畫的是**硬相依**（API、型別或工具的前置條件），不是「圖上沒有箭頭就能排進同一波」：

```
K1 ─┬─ A1 ─┬─ B1
    │      ├─ B2
    │      ├─ B4
    │      ├─ B5
    │      ├─ B6
    │      └─ C2（預算表）
    ├─ A2
    ├─ A3
    └─ A4
K2 ─┬─ B1
    ├─ B3
    ├─ B5
    └─ E1（其餘部分）
E3（與 E1 的 IndexedDB 編號一項皆無前置依賴，可提前單獨修）
```

實務上決定能不能同時實作的，除了上面的硬相依，還有兩層限制：

- **A1 是平行展開的實務同步點**：K1、K2、E3 已於 2026-12-13 完成。雖然 A2、A3、A4、B3、E1 在硬相依圖上不依賴 A1，但 A1（[RFC 0211](../0211-request-results-and-budgets/README.md)）會改動所有跨邊界 `.send()` 的回傳型別（`SendError`）、導入 `Responder`、預算表型別與 `test.py tla` 模型檢查，並大改載入、WebSocket 與 IndexedDB 的等待表。除了先寫後續 RFC 的草稿或極為獨立的小修正外，實務上建議等 A1 合併回 `main` 後再平行展開，避免大量 rebase 衝突。
- **同子系統互斥與建議先後（軟衝突）**：下面幾對就算沒有硬相依，同時動也會在同一個模組互踩或重工，平行排程時錯開較省事：

| 建議先後 | 原因 |
| --- | --- |
| **B1 → B2 → B5** | B1 和 B2 都改 `crates/ipc/src/data_pipe.rs` 與 `net` 的介面；B5 用 B2 定下來的做法（renderer 送給 Browser 的大內容怎麼走）。這條也是整份路線圖的主幹線 |
| **B1、B2、B3 → A3** | A3 要取消不走串流的子資源、`blob:` 與 WebSocket；等 B1 把子資源改走 data pipe 串流、B2（blob）與 B3（WebSocket）定型後再做，不撞 `crates/browser/src/loader.rs`，也不必先為即將改寫的路徑補取消邏輯 |
| **A2、A4 → B4** | A2 先定 `window.name` 上限，A4 先改 `crates/browser/src/port_router.rs` 的交錯結束與排隊回報，B4 再處理 proxy 的 `window.name` 扇出與 port transfer 途中排隊 |
| **B3 → A4** | 兩份都動 `crates/browser/src/websocket.rs`（B3 改收訊架構，A4 補交錯與 URL 預檢），錯開較少衝突 |
| **A2 → B6** | 兩份都動 `crates/browser/src/dom_storage.rs`（A2 合併寫入，B6 佇列有界） |
| **A4 → B5** | 兩份都動 `compositor`（A4 處理 render pass 上限，B5 處理像素與 shared image） |
| **B1、B2、B5 → C2** | C2 動 `ipc` 的 fd 記帳、`viz` 佇列與每個 renderer 的載入數上限，排在資料通道定型之後收口最乾淨 |
| **A4 與 E1 錯開** | 兩份都動 `crates/browser/src/bad_message.rs`、referrer 與反面測試，不同波較少重疊 |

### 平行實作的波次與泳道（A1 合併後）

A1 合併後剩下的 11 份合計規模約 6.1，關鍵路徑是主幹線 **B1（L）→ B2（M–L）→ B5（M）→ C2（M）**（合計約 2.75）。開 **3 條平行泳道**（例如三個獨立的 git worktree）可將總工期壓近關鍵路徑，同時兼顧先完成第一層、盡早清空第二層、最後第三層收口：

```
Wave 0（同步點）   A1 合併進 main
                   同時可先做（零程式碼衝突）：
                   - 寫 B1 的 RFC 草稿與跑基準
                   - 先敲定 B3／B4／B5／B6 的接收端流控額度配分（加總低於 256 MiB，見 README.md 第 19 條）
                         │
         ┌───────────────┼───────────────────┐
         ▼               ▼                   ▼
      泳道 1           泳道 2               泳道 3
    （主幹線）       （狀態／協定）       （獨立子系統）

Wave 1   B1 (L)          A2 (M)              B3 (M)
         子資源回應       頁面的狀態上限       WebSocket 收訊息
         │               │                   │
         ▼               ▼                   ▼
Wave 2   B2 (M–L)        A4 (M–L)            B6 (S–M)
         上行大內容       壞訊息與交錯原語     IndexedDB／storage
         │               │                   │
         ▼               ▼                   ▼
Wave 3   B5 (M)          B4 (M)              A3 (M)
         給 Viz 的像素    renderer 之間的訊息  跟著主人結束
         │               │
         ▼               ▼
Wave 4   C2 (M)          E1 (M)
         佇列和物件數     編號和宣稱的授權檢查
```

如果只想同時維護 **2 條泳道**（rebase 負擔更低），把泳道 2 和 3 併成一條即可，兩條長度大致相當（約 3.0）：

- **泳道 1（主幹線）**：`B1 → B2 → B5 → C2`（約 2.75）
- **泳道 2（外圍依序清空）**：`A2 → B3 → A4 → B4 → A3 → E1 → B6`（約 3.35；也可把最後的 `B6` 或 `E1` 移到泳道 1 的 `C2` 之後平衡）

即使子系統已照泳道切開，多條分支合併前仍會共同碰到四類檔案，屬機械式合併，不影響平行開發：

1. `scripts/sanity.py` 裡四張只能變短的舊債計數表（rebase 到最新 `main` 後重跑 `sanity.py` 調整數字）。
2. `crates/protocol/MESSAGES.md`（rebase 後直接重跑 `scripts/protocol_overview.py` 產生，不手解衝突）。
3. `docs/limitations.md`、`docs/test-gaps.md` 與 `tests/boundary/` 的預期檔案。
4. 中樞分發檔 `crates/browser/src/render_process_host.rs` 與 `crates/renderer/src/render_thread/documents.rs`（不同分支改不同訊息的 `match` 分支，偶爾有相鄰行衝突）。

### 單線依序做時的預設順序

只跑一條線時，預設的順序：**K1、K2 → A1 → B1 → E3、E1 的 IndexedDB 那一項 → A4、A2、A3 → B2 → B5 → B4 → B3 → E1 其餘 → C2 → B6**。

- **K 軌道最先**：K1 的清單一上線，新的違反就進不來；K2 讓之後每一份有固定的情境和數字可以對。兩份互不相依。
- **A1 接著，然後是 B1**：這四份（K1、K2、A1、B1）是原本的目的，做完子資源的載入就是對的。
- **A 軌道其餘三份**都不改資料走的路。A 軌道做完之後性質 2（每個請求都會結束）成立，性質 1 裡「上限只有一邊檢查」和「訊息交錯」造成的那些結束沒有了；因為佇列排滿而結束的要等 B 軌道（大的內容不再排在佇列裡）。A1 裡「收齊的 body 超過送得出去的大小就停」和「算進每個 renderer 的預算」讓 Browser 替一個載入留的量先有個界。
- **E3 和 E1 的 IndexedDB 那一項可隨時提前單獨修（預設也排在第一層之後最前面）**：兩者都是正常的頁面就碰得到、且不依賴第一層的小項目（E3 甚至是跨網站資料外洩），不需要苦等 K1、K2、A1、B1 全做完才修。
- **B1 是最大的一份**，也是最需要 K2 的熱路徑清單和基準的（小的回應不能變慢）。
- **B2 排在 B1 後面**是因為兩份都動 data pipe 的介面；B2 自己只依賴 A1，B1 卡住時可以先做。
- **B5 排在 B2 後面**：它用到「renderer 送給 Browser 的大內容怎麼走」定下來的做法。
- **C2** 是性質 3 和 4 的「個數」那一半，和 B 軌道大致獨立。
- **B4、B3、B6** 互相獨立，排在後面是因為碰到的情況比較少見。

每做完一個軌道，對照五個性質成立到哪裡：

| 做完 | 成立的 |
| --- | --- |
| K 軌道 | 還沒有性質成立，但違反不會再增加，而且量得到 |
| A 軌道 | 性質 2；性質 1 裡不是因為佇列排滿的那些 |
| B 軌道 | 性質 1 剩下的（佇列排滿而結束的），性質 3 的「大小」那一半，性質 4 的大部分；大的內容從「明確地失敗」變成成功 |
| C2 | 性質 3 的「個數」那一半，性質 4 |
| E 軌道 | 性質 5，除了寫明的例外（user activation 和幾個政策信 renderer 的；不透明的回應）。讀程式找到的缺口補上；「沒有別的缺口」靠 K1 的型別和每一個檢查的反面測試 |

## 接手一份子 RFC 時

每一份由誰做都可以（不同的人、不同的 session）；需要的東西都在這個資料夾裡，不靠做盤點的那一次對話。

1. **讀**：`README.md` 的「已決定的事項」和「詳細設計」（性質、規則、路線圖這一層的選擇）；這份裡那一份的那一列、它的相依、「哪幾份需要模型或證明」和「每一份開始時要定的」。
2. **找它要處理的東西**：`inventory.md` 裡判定或授權那一欄有它的規則編號的列；`details.md` 對應的那幾節（實測的表）。
3. **找依據**：`audit/` 是三輪盤點讀程式的原始報告（英文，照訊息或照物件一列一列，附檔名和行號，都是 2026-12-12 在 `5df1f78d` 上讀的）。`out-` 開頭的是大小、結果、預算和個數那一輪，`auth-` 是授權，`order-` 是順序；兩份 `-questions.txt` 是後兩輪問的題目。裡面的判定是候選，行號會隨程式移動：開始前先對現在的程式確認，一般的頁面碰得到的要先實測。
4. **重現**：`probes/run.sh <machopo|chromium> <情境>` 跑實測用的頁面（情境是 `probes/probe4.py` 裡 `PAGES` 的 key；更早的幾支是第一輪用的）。只在 Linux 上用過，要 systemd 和 Chromium。K2 做完之後改用它的套件，這幾支就不再需要。
5. **照 RFC 的流程**：從範本開一份新的 RFC（取下一個編號，把這份裡的代號換成連結），列選項、對照三個瀏覽器的原始碼、確認之後才做；不在 `main` 上實作。
6. **不擴大**：做的時候發現的新問題照 `README.md`「已決定的事項」第 5 條處理（記進 `docs/limitations.md`、加一個情境），不加進這一份的範圍。

同時有幾份在做時要注意的：K1 只把型別、檢查和現有違反的清單放上去，**不**一次改完所有的訊息；每一種訊息由處理它的那一份改，這樣幾份同時做時不會都去動 `protocol` 的同一批定義。不同份之間的子系統互斥、波次切分與必碰共用檔案見「相依和順序」的「硬相依與軟衝突」和「平行實作的波次與泳道（A1 合併後）」。

## 每一份共同的要求

- 它處理的訊息從 `sanity.py` 的清單上劃掉；`inventory.md` 裡相關的列如果只讀了程式，先實測確認再改。
- 下面「哪幾份需要模型或證明」列到的，帶著它的模型，把相關的性質寫成模型裡的不變式；沒列到的如果做的時候多出有狀態的協定，也一樣。
- 它的情境進 K2 的壓力測試；有模型的，模型裡的不變式同時寫成壓力測試和 debug build 的斷言（模型證明的是協定，這一步把它和程式接起來）。
- 它改到的訊息若有精簡標註則跟著改；它解決的 `docs/limitations.md` 項目刪掉或更新。
- 對照 Chromium、Firefox 和 WebKit 的做法（`details.md` 已經有的直接引用，沒有的從原始碼讀）。

## 哪幾份需要模型或證明

15 份裡 7 份需要；模型放在哪裡、怎麼跑，由第一份用到的（A1）開始時定：放在它描述的程式的 crate 的 `tla` 目錄，`test.py tla` 跑全部（RFC 0211 的「已決定的事項」第 7 條）。

| 代號 | 要驗證的 | 用什麼 |
| --- | --- | --- |
| **A1** | 每一個請求都會結束：送不出去、佇列滿、對方不在時，等的一方都收得到結果 | TLA+（新的「請求和回答」的模型） |
| **A4** | 兩邊都能結束的物件（frame、導覽、WebSocket、port、嵌入的 surface）：結束和提到它的訊息在路上交錯時，守規矩的 renderer 不會被當成壞訊息；路上沒有訊息時，兩邊對它的認知一致。讀程式判成碰得到的壞訊息理由有 15 種，測試列不完 | TLA+（通用的端點退役編號與 ack barrier 輕量原語模型，加 frame 和導覽自己的模型） |
| **A3** | 主人（文件、worker、renderer）不在之後，它的載入、port 和授權最後都被收掉 | TLA+（生命週期的模型） |
| **B1** | body 走 data pipe 時，回應的開頭、body、結束和取消怎麼交錯都不會卡住或漏掉 | TLA+（延伸 `ipc` 的 data pipe 的模型） |
| **B2** | 對端開的 data pipe 有了容量和條數的上限之後，額度不會超發、算術不會溢位 | Verus（延伸 `ipc` 的額度的證明）和 TLA+ |
| **B4** | 扇出時一個接收端來不及收，不影響別的接收端和送的一方；port 在 transfer 途中的訊息不漏、不重複 | TLA+（扇出的模型、port router 的模型） |
| **C2** | IO→UI／`net`／Viz 的有界佇列、訊息合流與 per-feature 背壓（不採停讀整條控制通道）不會形成跨執行緒互等或漏訊 | TLA+ |

其他的：

- **K1** 全部是型別、編譯期檢查（含 `BadMessageReason` 窮舉表）與 `sanity.py` 靜態防線，不需要模型或 Verus。
- **A1** 的預算表改用純 Rust `checked_*` 加 RAII 守衛配單元／屬性測試，不引入 `vstd`／Verus（`README.md`「已決定的事項」第 11 條）。
- **B3** 選逐 frame 轉送的話沿用 `ipc` 已有的額度的證明，不需要新的模型。
- **K2、A2、B5、B6** 沒有新的有狀態的協定，靠 K1 的型別和 K2 的情境。
- **E1、E3** 是「誰可以」的檢查，不是協定：靠它們各自導入的包裝型別和每一個檢查的反面測試，沒有模型。

不打算做的：對 `browser`、`renderer` 的程式本身做證明；用模型證明授權（「讀不到別人的資料」這一類性質的模型很貴，型別加反面測試划算得多）；把測試跑出來的訊息順序拿去對模型（做得到，等模型穩定之後再看值不值得）。

模型證明的是協定，不是 `browser` 和 `renderer` 的程式；程式有沒有照模型寫，靠「模型的不變式同時是測試和 debug build 的斷言」、測試和 mutation test。模型和證明在本機跑（`README.md` 的「已決定的事項」第 16 條）；模型沒跟著改的協定修改，由 `sanity.py` 照「改了這幾個檔案就要動到對應的模型」的對照表擋。

## 每一份開始時要定的

每一份自己的 RFC 草稿裡再列選項、確認。這裡只先記題目和 2026-12-12 的看法。

**K1**（已於 2026-12-13 在 [RFC 0204](../0204-process-boundary-checks/README.md) 完成，確認決定：`1A`、`2A`、`3A'`、`4A`、`5A+`）

**K2**（已於 2026-12-13 在 [RFC 0205](../0205-boundary-stress-suite/README.md) 完成，四個階段的決定在它的「已決定的事項」；放在哪裡跑是 `README.md` 的「已決定的事項」第 16 條；合併後或第一層結束前須於 macOS 與 Windows 各實跑一次 `test.py boundary` 補齊跨平台預期，見 `README.md` 第 21 條——Windows 11 與 macOS 皆已於 2026-12-14 實跑完成，分別補齊 `[expected.win]`、`[expected.mac]`、跨平台 harness 修正與 `hot_paths` thread 名稱正規化）

- 套件放在哪一層：`cargo test` 裡（本機的伺服器加 headless 的 Browser）還是 `scripts/` 底下另外跑。看法：會吃幾 GiB 記憶體的放 `scripts/`，在有記憶體上限的環境裡跑；其他的進 `cargo test`。
- 「Browser 長了多少」用什麼量（RSS 會被 allocator 留著的部分影響）。

**A1**（已於 2026-12-14 在 [RFC 0211](../0211-request-results-and-budgets/README.md) 確認七條決定，在它的「已決定的事項」；`--single-process` 那一條和下面 2026-12-12 的看法不同：不檢查上限，理由在它的第 6 條）

- 等回答的請求型別怎麼統一覆蓋非同步 `RendererHostMsg` 與同步 `sync_call`，確保 drop 時自動送出失敗。
- 每個 renderer 的預算表型別（純 Rust `checked_*` + RAII 守衛）怎麼在 IO thread、UI thread 與 `net` 之間安全共享且不遺漏釋放；跨行程共用預算（如 `BlobStorageContext` 全域 256 MiB）的 per-renderer 份額與跨行程所有權移轉（A 傳 Blob 給 B 後 A 離開）的記帳規則。
- 壓力測試怎麼讀預算表的數字（automation pipe 的哪一個方法）：依 `README.md` 第 18 條採**雙軌並存**，新增預算表的精細斷言，並保留既有的真實 Browser RSS 峰值檢查與看門狗（原本打算改成只看帳，但預算表無法抓到漏掛守衛的外部緩衝膨脹）。

- 一則訊息和佇列的上限要不要留。三個瀏覽器都沒有佇列的上限，Chromium 連訊息的大小也沒有（`details.md` 的「訊息和佇列」）；它們大的內容不在佇列裡，剩下的不防。選項：(a) 照它們拿掉；(b) 留著當最後的防線，改「誰會碰到」和「碰到之後怎麼辦」；(c) 佇列滿時讓送的一方等。看法：(b)。一則的上限防的是被攻破的 renderer 寫一個很大的長度讓 Browser 照著配置，佇列的上限防的是 renderer 不讀時 Browser 替它排的沒有上限；(c) 不行，Browser 的 IO thread 和 UI thread 不能等。
- 佇列滿之後怎麼辦。看法：照樣關掉那條通道（通道上的訊息有先後，中間丟一則，後面的狀態就錯了），但記成「沒有回應」，不記成壞訊息。丟掉一則而不動通道只用在有自己預算的來源上。
- 每一個沒有逾時的等待，期限是多少、到了之後頁面看到什麼；補逾時時如何避開 DevTools 停在斷點（nested pause loop）期間誤殺正常分頁／port，以及如何避免送往 Browser UI thread 的同步呼叫（`CreateNewWindow`、`OpenStorageArea`）與 UI thread 等 renderer 回覆形成互等（`README.md` 第 19 條）。
- `--single-process` 時這三個上限不適用，要不要讓它適用（看法：要，至少在測試裡，否則同一個頁面在兩種模式下結果不一樣）。

**A2**（已於 2026-12-15 在 [RFC 0216](../0216-page-state-limits/README.md) 完成，確認決定 `1A`–`6A` 與階段細部決定：URL 2 MiB 上限與 100× UI 顯示／塑形放大修法；Session History 50 筆、穩定 CDP `Entry.id`、`history.state` 單筆 16 MiB／分頁 64 MiB 淘汰與 10 秒 200 次限速；`window.name`／`<iframe name>` 跨行程 64 KiB 超限送 `""`；`<iframe srcdoc>` `BoundedBigBuffer<16 MiB>`＋分頁 64 MiB；`document.title` 由 renderer 先截 4,096 UTF-16＋Browser 判 `InvalidTitle`；`localStorage` 批次依 key 合併＋Storage IPC 加界＋`BlockedPopup` 不留 POST body）

- 每一個上限的數字和超過時的行為，三家不一樣（`details.md` 的「頁面的狀態」）。看法：照 Chromium 的數字和行為，Chromium 沒有而另外兩家有的（`history.state` 的大小）照比較嚴的那一家。
- `window.name` 三家都沒有上限，machopo 要不要有（看法：要，Browser 會把它複製給每個 proxy）。

**A3**（已於 2026-12-17 在 [RFC 0229](../0229-follow-the-owner/README.md) 完成，決定在它的「已決定的事項」：只由 renderer 在沒有人在等時取消，Browser 不另外按文件取消（三家都沒有，名額由每個 host 6 個和每個 renderer 2,700 個限住）；模型縮小成送不出去的訊息帶著的 port（`protocol` 的 `Ports.tla`），其他靠測試）

- Browser 要不要自己知道哪個載入屬於哪份文件（Chromium 的 loader factory 跟著 frame 走），還是只靠 renderer 送取消。看法：兩個都要，renderer 送的是快的那條路，Browser 的是保底。

**A4**（已於 2026-12-15 在 [RFC 0218](../0218-bad-message-guards-and-interleaving/README.md) 確認六條決定 `1A`–`6A`，在它的「已決定的事項」：Referrer 兩端對齊 4,096 bytes＋`Option<BoundedString<4096>>`；Compositor 維持 `MAX_RENDER_PASSES = 1024` 並於送端畫面外 cull＋超額降級攤平進父 pass；輕量 `RetiredSet<K>`＋`epoch` ack barrier 原語統一收斂 Frame Race A／B／C、WebSocket 交錯與 Viz `SinkAuth`；`PortRouter` 保留 64 MiB 保護並將超限改為溫和關閉且修齊 3 處巢狀 transfer bug；`BAD_MESSAGE_LEGACY_PENDING_ALLOWED` 一次從 37 清零；新增 `Retirement.tla` 與 `Frames.tla` 兩份 TLA+ 模型）

- 兩邊都能結束的物件，「結束之後晚到的訊息」現在各做各的而且各有漏洞：frame 是一張剛退役的編號的表（只有兩則訊息會查），WebSocket 是最近關閉的 1,024 個，port 和嵌入的 surface 又各是一套。依 `README.md` 的「已決定的事項」第 20 條，只抽輕量的端點層級退役編號寬限期與 ack barrier 原語共用一個 TLA+ 模型，不強將 frame tree 級聯拆除與 port 跨行程移交塞進同一個高階狀態機（原本看法 (b) 打算統一成單一高階型別，但各物件拓撲差異過大）。
- render pass 超過上限時 compositor 怎麼辦：合併、不畫超過的、還是把上限調大。Chromium 實測 1,100 個正常。
- 「守規矩的對端」的 fuzzer 怎麼產生輸入（要是合法的頁面，不是位元組的變異）。

**B1**（已於 2026-12-15 在 [RFC 0215](../0215-subresource-response-bodies/README.md) 完成，決定在它的「已決定的事項」：量過之後一律走 data pipe（原本定的是小而到齊的 body 照舊一則訊息、門檻 512 KiB，量不到差）；renderer 的 IO thread 收齊；renderer 這一側每個載入 1 GiB 的上限；data pipe 不在那份換成 ring。驗收時 64 KiB 到 512 KiB 的 body 比改之前慢 5–9%，多的是 data pipe 自己的複製，接受，ring 另一份考慮；兩個分頁互相拖累的延遲沒有變差）

- body 由誰收齊。選項：(a) 全部走 data pipe，renderer 收齊（Chromium）；(b) 同 (a)，但小而且已經到齊的 body 跟著回應的開頭一起送（Firefox 對小的回應不做流量控制是同一個想法）；(c) 留在 Browser 收齊，加上大小的上限，分成幾則訊息送（WebKit 的做法，只是它收在另一個 process）。看法：(b)。成本的分析在 `details.md` 的「改走 data pipe 的成本」。
- renderer 這一側誰讀 pipe（看法：IO thread 收齊才交給 main thread）；收齊時的上限，和超過時是 `error` 還是結束 renderer。
- data pipe 要不要換成共用記憶體的 ring：等 K2 的數字；驗收並加測「分頁 A 高速 data pipe 下載、分頁 B 測小訊息／輸入延遲」（`README.md` 第 21 條）。

**B2**（已於 2026-12-16 在 [RFC 0219](../0219-renderer-to-browser-content/README.md) 完成，決定在它的「已決定的事項」：位元組留在 renderer、訊息帶把手，Browser 要時自己做一塊 renderer 寫的 ring 拉，renderer 照舊不能開 pipe；上傳的 body 超過 64 KiB 的部分每一次嘗試拉一次，Browser 不收齊、不加預算；`createObjectURL()` 的內容登記時照長度先扣 renderer 的 blob 預算、拉一次進 blob storage，拉完之前讀的載入等著；一則訊息裡的 region 只能提一次，每條通道最多 16 塊還沒 `Mapped` 的 lane region；IO thread 找 pipe 的額度量過之後改成照編號找。驗收時大的上傳吞吐量約兩倍、讀 blob 網址多約三成，小的上傳和其他 case 和起點區間重疊）

- 上傳的 body 多大開始走 data pipe（Chromium 沒有門檻、位元組一律 `BigBuffer`；Firefox 是 1 MiB）。
- renderer 能開的 data pipe 的容量和條數上限；連同 `ipc::codec` 禁止單則訊息重複引用同塊 region、與 `ipc::endpoint` 限制每條通道未回報 `Mapped` 的 pending lane 數（`README.md` 第 17 條）。
- `createObjectURL()`：改成只登記、內容留在 renderer，還是照樣送內容但算進 blob 的預算；若 A1 未改，一併為 `BlobStorageContext` 加上 per-renderer 份額上限。B1 做完時（2026-12-15）量到：頁面在記憶體裡做的 128 MiB 以上的 blob，登記的那一則訊息送不出去，網址不存在（K2 的 `blob-fetch-over-a-message` 照這個預期失敗）。

**B3**（已於 2026-12-16 在 [RFC 0220](../0220-websocket-receive-flow-control/README.md) 確認六條決定 `1A`–`6A`，在它的「已決定的事項」：`net` 改用純 safe Rust 串流 RFC 6455 codec［固定 64 KiB 讀緩衝、最小 HTTP/1.1 `101` 握手保留 `tail`、增量 UTF-8 失敗即停］；下行改走每連線 `128 KiB` 的 `ipc::data_pipe` ring 搭帶內 4-byte 標頭並移除 `MessageChunk`／`AddReceiveQuota`；renderer 下行單訊息上限放寬至 `1 GiB`［超限僅單線 `1006`］，採單一合併任務＋每輪 `256 KiB`／`64` 則＋`pending_events` `2 MiB`／`64` 則雙水位線與同執行緒零 IPC `MessageDelivered`；一次清光 `protocol/src/websocket.rs` 剩餘 8 處 `legacy_unbounded`［8→0］並於第 0 階段補齊 `bench.py ipc` 與 `hot_paths` 覆蓋；確立共用控制通道 `256 MiB` 邏輯配額預算表：`B3 ≤ 2 MiB`、`B4 ≤ 96 MiB`、`B5 ≤ 4 MiB`、`B6 ≤ 64 MiB`，合計 `166 MiB < 256 MiB`、保留 `≥ 90 MiB` 系統空間，閒置 0 bytes）

- 逐 frame 轉送（Chromium）還是留在 Browser 組（Firefox、WebKit）。看法：逐 frame 轉送；留在 Browser 組的話，64 MiB 這個網頁看得到的上限拿不掉。
- `tungstenite` 的 frame 層夠不夠用；與 B4／B5／B6 併發非背壓推播加總須低於 256 MiB 通道佇列上限（`README.md` 第 19 條）。

**B4**（已於 2026-12-18 在 [RFC 0231](../0231-messages-between-renderers/README.md) 完成，決定在它的「已決定的事項」：`BroadcastChannel` 給別的 renderer 每個 renderer 一份、由收的 renderer 分（WebKit 的做法）；放不進 region 和 lane 的大內容留在送的一方、Browser 經 data pipe 的 ring 拉，收得慢的接收端每一對同時最多拉 2 個，不拖住別人；port 在路上只算 Browser 拿著的；很多則小訊息量過沒有撞到給 B4 的 96 MiB，所以沒有加每個接收端的額度（`docs/limitations.md` 寫明收的一方沒有上限）；`window.postMessage` 不加 port 那樣的額度）

- `BroadcastChannel` 給別的 renderer：每個 renderer 一份、由收的 renderer 自己分給它的 channel（WebKit 照連線分），還是放進通道讓每個收的 renderer 唯讀地映射同一塊。
- 收的一方來不及收時怎麼辦：規範沒有給送的一方錯誤的管道，只能丟掉那一則（收的一方看到 `messageerror`）或讓 Browser 排著但有預算。
- `window.postMessage` 要不要像 port 一樣有額度；各接收端流控與 B3／B5／B6 併發加總須低於 256 MiB 通道佇列上限（`README.md` 第 19 條）。

**B5**（已於 2026-12-17 在 [RFC 0222](../0222-pixels-to-viz/README.md) 完成，決定在它的「已決定的事項」：canvas 一律畫進 tile、跨 process 的像素只剩在 region 裡的 tile；region 當額度，拿不到就等；預算和 Viz 的上限照 process，超過是壞訊息，合計滿了或 GPU 配不出來當成 context lost；shared image 和 frame sink 的個數交給 C2）

- canvas 的像素怎麼交給 Viz 才不會超過一則訊息：照 tile 切、專用的 region、還是限制 canvas 的大小（Chromium 的 canvas 上限）。
- shared image 的上限從「每個 frame sink」改成「每個 process」之後，一個分頁有很多子 frame 時夠不夠用；流控與 B3／B4／B6 併發加總須低於 256 MiB 通道佇列上限（`README.md` 第 19 條）。

**B6**（已於 2026-12-16 在 [RFC 0223](../0223-indexeddb-and-storage-limits/README.md) 確認四條決定 `1A`–`4A`：IndexedDB 結果採每 renderer `48 MiB` 位元組視窗＋`AckResults` 按 renderer 暫停排程［加 `StorageAreaOpened ≤ 16 MiB` 守住 `B6 ≤ 64 MiB`］；名稱／`keyPath` 限 `65_536` UTF-16、Schema 與 `databases()` 限 `1_024` 項／`4 MiB`、活躍磁碟 DB 與每 renderer 連線各限 `256` 並補送端合併 64 MiB 與 `BlobStaging` 預檢；`dom_storage` 與 `indexed_db` 背景佇列皆改 per-renderer 有界排隊＋`Condvar` 清光兩處 `unbounded()`；以 Track 1＋`BoundedWire` 清光 `protocol/src/indexed_db.rs` 73 處與 `renderer.rs` 4 處，零動 `crates/ipc`／`blob.rs`／`blob_storage`）

- IndexedDB 的結果用什麼當額度：位元組的視窗，還是大的值改走 data pipe；與 B3／B4／B5 併發加總須低於 256 MiB 通道佇列上限（`README.md` 第 19 條）。

**C2**（2026-12-17 縮小：「每個 renderer 沒完成的載入數」移到 [RFC 0225](../0225-connection-and-load-limits/README.md)，和 `net` 的連線數上限一起做；下面其他的延後，見 `README.md` 第 22 條）

- 每一個佇列怎麼加界與背壓：依 `README.md` 第 19 條，放棄原本「IO thread 交給 UI thread 的佇列滿時先不讀該 renderer 整條通道」的看法（單通道同時承載 `Released`、`PipeRead`、`CancelResource`、Viz 幀與同步回覆，停讀易隊頭阻塞／死鎖，或把正常 renderer 逼到 256 MiB 斷線），改採按訊息類型合流（coalescing）／有界佇列加 per-feature 信用額度／超限回錯。
- frame、worker、process 的個數上限各是多少（Chromium 的數字要從原始碼讀）；每個 renderer 沒完成的載入數（Chromium 是 2,700，超過的失敗）須對齊沒有 `net` 連線池時的全局 fd 安全水位（`README.md` 第 17 條）。

**E1**（已於 2026-12-17 在 [RFC 0224](../0224-browser-authorization-and-claims/README.md) 確認六條決定 `1A`–`6A`：`protocol` 新增零開銷透明 `Unverified<T>` 由 `browser` 集中驗證宣稱；`WebContents` 統一驗 `devtools_session_is_at`［含 `DevToolsSessionState` 有界化、移除 `BrowserView` `is_main_root` 短路、`ScriptPaused` 限有 session］並改由 Browser 自記 `Debugger.setBreakpointByUrl` 移除 renderer 任意 `commands` 重播；補齊 `SentTraversal`／`DidFinishLoad`／主框訊息 `local_root` 綁定、`TakeFocus`、`ChangeStorage.url`、popup／IME／scroll／hit-test 視口 clamp 與非跨源 destination `referrer` 驗證；跨站換頁立刻撤銷舊 `SinkAuth::owned` 凍結寫入並為 `fallback_sink` 加 4 秒逾時；`net` 新增 `BlockedLoopbackPorts` 雙擋 `shell` DevTools 與 `machopodriver` 本機管理 port；於 `browser` 整合測試新增 `authorization` 模組覆蓋全部 19 列 `可（沒有測試）` 與反面測試）

- 編號怎麼做到「提不到別人的」：Browser 的表照 `(renderer, 編號)` 查（現在 frame、loader、storage 是這樣），還是由 Browser 發猜不到的編號（Chromium 的 token）。看法：前者，renderer 自己數的編號不用改。
- DevTools 的 session 狀態要不要讓 Browser 讀得懂（現在是原樣轉交），還是只限制誰能寫。
- 怎麼阻擋被攻破的 renderer 透過 Browser `net` 存取本機 `127.0.0.1` 的 DevTools／WebDriver 管理 port，並補上假 renderer 反面測試（`README.md` 第 17 條）。

**E3**（已於 2026-12-13 在 [RFC 0206](../0206-cross-origin-data-filtering/README.md) 完成，確認決定：`1A`、`2A`、`3A+`、`4A`、`5A`、`6D`）

## 做完之後還留著的

- 很大的 `postMessage`、IndexedDB 的值：有界、超過的明確地失敗，不是「多大都送得到」（`postMessage` 一則的內容最多 1 GiB）。
- macOS、Windows 和視窗模式：盤點只在 Linux 的 headless 上測；2026-12-14 在 macOS 與 Windows 各跑過一次 `test.py boundary`，之後的子 RFC 大多只在 Linux 上驗收。
- renderer 自己的記憶體用量不在這份的範圍。
- 性質 5 寫明的例外：user activation 和幾個政策信 renderer 說的；不透明的回應的標頭和一部分內容送到 renderer。
- 連線數只有每個 host 的上限（和每個 renderer 沒完成的載入數），合計沒有；DevTools 和 WebDriver 對外的通道沒有上限。
- 路線圖排了而沒做完的（K1 的清單、C2 延後的、預算表、各份交給別份而沒有人接的）見 `README.md` 的「之後的可能」（第 23 條）。
- 其餘刻意不進這 15 份的項目（單通道優先權／QoS、region pool 縮容、Hang Monitor 問使用者的那一半、Origin 磁碟配額、跨 API 因果順序、三方以上多跳級聯壓測、反序列化展開與 GPU 算力節流、啟動交接與 OS 配置失敗降級）見 `README.md` 的「之後的可能」。

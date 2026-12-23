# RFC 0262：GPU process 不拿 renderer 的 process handle

- 開始日期：2026-12-23
- 狀態：🚧 已排程：2026-12-23（已決定的事項第 1 到 4 條，和下面的詳細設計）
- 細節：`details.md`
- 進度：`progress.md`

## 摘要

[RFC 0258](../0258-media-roadmap/README.md) 路線圖的 K。現在 Windows 上的 GPU process 拿著每個 renderer 的 process handle，被攻破時能完全控制每個 renderer。它拿著只為了一件事：把共用記憶體放進 renderer。

改由 Browser 建這些共用記憶體，可寫的一份給 renderer、唯讀的一份給 GPU process（已決定的事項第 1 條）。renderer 和 GPU process 之間的通道照舊直接連，但上面不再有任何 handle，兩端互不信任。三個平台用同一套（第 2 條）。像素和畫面照舊直接送，只有「多建一塊共用記憶體」時經過 Browser。

## 動機

現況（`details.md` 的「現在的 machopo」）：

- renderer 把 tile 和影片的畫面寫進共用記憶體，GPU process 讀。這些記憶體由 GPU process 建，再放進 renderer。
- macOS 和 Linux 由 kernel 把 handle 搬過去。Windows 沒有這種機制：要對方的 process handle，用 `DuplicateHandle` 放進去。
- 只有 `PROCESS_DUP_HANDLE` 的 process handle 也換得到對方的全部權限（RFC 0246 第 4 條，實測過）。所以在 Windows 上，被攻破的 GPU process 能控制每個 renderer，讀到每個開著的網站的資料。
- renderer 這一側也信任 GPU process：把它寫的數值直接當成自己的 handle（`crates/ipc/soundness.md` 的 I5）。

RFC 0250 第 96 條先留著這一點，期限訂在 GPU process 收網頁直接給的繪圖指令（WebGL、WebGPU）之前。硬體解碼（路線圖的 H）放在 GPU process 的話，網頁給的壓縮資料也會進那裡，所以要更早。

**收回之後真的擋得住**：GPU process 自己開不了 renderer。2026-12-23 在 Windows 11 上用 machopo 的 sandbox 試，三種 thread 都是 `ERROR_ACCESS_DENIED`（`details.md` 的「實測」）。

目標：

1. GPU process 沒有任何 renderer 的 process handle，也沒有辦法讓 renderer 把一個數值當成 handle。
2. 每張畫面走的路不變：不經過 Browser、不多複製。
3. Browser 不多信任任何人：不收 GPU process 或 renderer 交來的 handle。
4. 之後兩個 child 之間的通道（H 選專用的解碼 process 時）一開始就是這樣。

**不在範圍內**：

- 被攻破的 GPU process 看得到、改得了每個 renderer 的畫面：它本來就負責畫，三個平台都是，Chromium 也是。
- 它讓 renderer 當掉（送壞訊息、不還共用記憶體）：重新載入分頁就好，洩漏不了別的網站的資料。
- WebGL、WebGPU、硬體解碼本身。

要解決的 `docs/limitations.md` 裡的限制：「Windows 上 GPU process（預設）從啟動就在 sandbox 裡……」那一條的「擋不住的：(1) 被攻破的 GPU process 能完全控制每個 renderer」。`docs/architecture.md` 和 Chromium 比較的表裡，Viz 在哪個 process 那一列也寫了這件事，一起改。

## 設計概要

網頁的作者和使用者看不出差別。對改這部分程式的人：

| | 現在 | 之後 |
| --- | --- | --- |
| 共用記憶體誰建 | GPU process | Browser |
| 怎麼到 renderer | GPU process 放進去 | Browser 放進去（本來就會） |
| 怎麼到 GPU process | 它自己的 | Browser 給唯讀的一份 |
| 直接通道上的 handle | 只有 GPU process 能附 | 沒有 |
| renderer 信任 GPU process 什麼 | 等於完全信任 | 不信任 |
| 送一張畫面 | 直接 | 直接，不變 |

多要一塊共用記憶體時：

1. renderer 沒有空的可以寫，向 Browser 要一塊。
2. Browser 看這個 renderer 有沒有超過上限。沒有就建一塊，把可寫的一份給 renderer。
3. renderer map 好了，告訴 Browser。
4. Browser 把唯讀的一份給 GPU process。
5. GPU process map 好了，在直接通道上告訴 renderer「這塊可以寫了」。
6. 之後這塊一直重複用：renderer 寫、在直接通道上說「第幾塊、多長」，GPU process 讀完還回來。Browser 不再碰它。

和現在兩個 renderer 之間的 lane（`crates/ipc/README.md`）是同一套順序，差別只在訊息走直接通道、不經過 Browser。

## 詳細設計

2026-12-23 確認。做的時候發現不對，照 `docs/README.md` 的「做到一半、有設計改變時」改這裡。

### 直接通道：兩端都不能附 handle

- 兩個 child 之間的通道，兩端都不能附。現在的 `Link::channel_ends`（其中一端能附）做完時拿掉。`PendingEnd` 不再有 process handle 這個欄位：不是「不給」，是沒有地方放。
- **Windows 的通道要多一種**。現在一條通道一定是一端寫表頭（裡面有 handle 的數值）、另一端讀表頭。兩端都當成「不能附」直接接起來會出事：各自把對方的內容當成表頭，從裡面拿出數值當 handle。新的一種兩個方向都沒有表頭，收的一端沒有把數值變成 handle 的程式。
- Browser 自己留一端的通道（RFC 0260 的 `Link::channel_to_peer` 和 `channel_to_self`）照舊能附：Browser 本來就拿著 child 的 process handle。它們要有自己的函式，不經過 `ChannelEnd`，這樣「能附的一端」不可能放進給 child 的訊息。

### 共用記憶體：Browser 建

- Browser 那一端的 `ipc` 為每條直接通道記一份帳（已決定的事項第 4 條）：寫的是哪個 renderer、讀的是哪個 GPU process、給了多少。要、給、map 好了都是 `ipc` 的控制訊息，走 child 和 Browser 的通道；child 那一端把收到的共用記憶體放進直接通道。編號由 Browser 給，同一塊在兩端是同一個編號。
- 用 `Platform::create_lane` 和 `lane_reader` 建：三個平台都有，在兩個 child 之間也有測試。`create_lane` 會 map 一份給 Browser 讀，這裡用不到，建好就放掉；兩個 child 都放掉時記憶體就還給系統。
- 先後順序不靠兩條通道剛好照順序到：
  - renderer 說 map 好了，Browser 才給 GPU process。Linux 本來就要這樣（先 map 成可寫，再封成唯讀）。
  - GPU process map 好了，才在直接通道上說可以寫。renderer 在那之前不用它，所以訊息不會提到 GPU process 還沒有的編號。
  - 「可以寫了」用現在的 `Released`：renderer 收到新的一塊時先當成「送出去了、還沒還」，不用新的訊息。
- 一開始的 16 塊 tile 由 Browser 在連線時給（`Link::grant_direct`），和現在 Viz 在 Browser 裡時一樣。
- **讀的一端（GPU process）的那一端要先送**：renderer map 好的一塊馬上就給 GPU process，那時它要已經知道有這條通道，不然那一塊會被丟掉。`ipc` 直接拒絕反過來的順序，不靠上層記得。
- child 裡，收共用記憶體的是它和 Browser 的通道，用的是直接通道，兩個可以在不同的 thread 上：中間經過一個信箱（`endpoint/direct.rs` 的 `Coming`）。
- child 和 Browser 的通道結束時，直接通道跟著結束：沒有人會再給它共用記憶體，等的人要醒來。

### Browser 檢查什麼

路線圖原本要定的是「代為複製時檢查 GPU process 交來的東西」。Browser 自己建的話，沒有東西要檢查。剩下的是 renderer 說的話：

| renderer 說 | Browser 檢查 |
| --- | --- |
| 要一塊（哪條通道、多長） | 通道是它的、還開著；沒超過上限（tile 合計 64 MiB，影片 3 塊 16 MiB，和現在一樣）；它還沒 map 的不超過固定塊數。超過的不理 |
| 這塊 map 好了 | 是給它的、還沒說過；不是就是壞訊息 |

通道已經換掉（GPU process 重開）時，提到舊通道的不是壞訊息：renderer 可能還沒聽說。

### 邊界情況

- **還沒 map 的上限**：lane 是 16 塊。這裡一開始就給 16 塊，影片的請求剛好在那時來會被丟掉，而等的人只要一次，會一直等。所以 tile 最多 32 塊、影片的大塊另外算（它的總塊數就是上限），而且等的人每次被叫醒、還是沒有夠長的一塊時再要一次（`Direct.tla` 的 `ask_once`：只要一次真的會等不到）。
- **GPU process 重開**：新的通道有新的帳，舊的共用記憶體跟著舊通道放掉。
- **Viz 在 Browser 裡**（`--in-process-gpu`、退回 thread）：沒有直接通道，不變。
- **等共用記憶體的 thread**（raster、之後的解碼）：現在等 GPU process 的 IO thread，之後多等 Browser 的。IO thread 都不等人，不會互等。

### renderer 不再信任的地方

`crates/ipc/soundness.md` 的 I5 最後一條（「兩個 child 之間的通道上……也是這幾處」）和「信任誰」裡「拿到不能附 handle 的一端的 child 信任拿到能附的一端的 child」整段刪掉，換成「兩個 child 之間互不信任」。這條通道上只剩位元組和編號，都由核心檢查。

### 測試

- `ipc` 的跨 process 測試（三個平台）：Browser 給的共用記憶體一個 child 寫、另一個讀；讀的 map 不成可寫；任一端附 handle 都是壞訊息；通道關掉後兩邊放掉；超過上限的不給。
- Windows：兩端都不能附的通道上，內容長得像表頭也只是內容。`ends_between_children.rs` 裡能附的一端給 child 的測試，第 2 段跟著 `Link::channel_ends` 拿掉。
- **從外面看**：列出真的 GPU process 拿著的 handle，沒有一個是 process。這是整份 RFC 要保證的事，要在真的 machopo 上測。
- GPU process 開不了 renderer：原本的測試只試了開一般權限的 process，加上一個真的 renderer。試的是 `PROCESS_VM_READ`；`PROCESS_DUP_HANDLE` 要 `sunaba` 的測試程式先有這一種（`docs/test-gaps.md`）。
- fuzz：`ipc` 多一個 target（`direct`：直接通道的兩端輪流亂送；和 `endpoint` 分開，輸入的格式不同，語料也各自長）；`browser fuzz` 多一個反方向的 target（`gpu_to_renderer`：被接管的 GPU process 對 renderer 那一端）。原本打算加在 `renderer_to_gpu` 裡，改成分開：兩個方向被測的那一端不同（一個是 GPU process 的 IO thread，一個是 renderer 的 IO thread、送 Viz 的路和 compositor thread），輸入的格式也不同，語料要各自長。
- TLA+：另寫一份 `Direct.tla`。`Lanes.tla` 的重點是 port 換人和 host 轉送，這裡都沒有；這裡的重點是三條通道之間沒有先後。
- mutation test；`test.py ipc fuzz`、`miri`、`models`、`verus`、`tla`；`test.py browser fuzz`。
- 效能：`bench.py ipc`、`bench.py video` 前後各跑一次；第一個 frame 的時間。

### 分階段

1. **`ipc`**：兩端都不能附的通道、Browser 建的共用記憶體，三個平台，連同測試、soundness、fuzz、TLA+。只加新的，舊的 `Link::channel_ends` 照用；新的還沒有人用。
2. **換過去**：`protocol`、`browser`、`viz`、`renderer` 改用新的；拿掉 `Link::channel_ends` 和能附的一端給 child 的程式，`channel_to_peer` 換成自己的函式；「從外面看」和「開不了 renderer」的測試、`renderer_to_gpu_fuzz`、效能；改文件。

兩段都要在 Windows 和 macOS 的機器上跑過才算做完（CI 只有 Linux）。

**開始的時間**：

- 第 1 段不用等別的 RFC。它和 RFC 0260 碰到同幾個檔案（`details.md` 的「和 RFC 0260 重疊的地方」），但不改它用的函式，衝突只在相鄰的幾行和 `crates/ipc/soundness.md` 的同幾段。
- 第 2 段等 RFC 0260 的第 1 段 merge：要拿掉的 `Link::channel_ends`，它的 `channel_to_peer` 正在用。
- 第 1 段做完先留在 branch 上，等 RFC 0260 的第 1 段進了 `main` 再 rebase、merge：衝突由這邊解，`main` 上也不會有一段時間留著沒有人用的 API。

## 缺點

- **多建一塊時慢一點**：單程從 2 趟變 5 趟，估計多約 10 µs【推論】。同一塊第一次寫就要 76 µs（tile 的 256 KiB）到 909 µs（影片的 3.3 MB），而且之後一直重複用（`details.md` 的「成本」）。整體量不出來：第一個 frame 和每個 frame 都重畫的 canvas，換之前和之後一樣（`progress.md`）。
- **Browser 的 IO thread 忙時，新的一塊要等它**。現在 GPU process 自己給，不受影響。
- `ipc` 多一份帳和幾種控制訊息，Windows 的通道多一種。能附的一端給 child 的程式拿掉，抵掉一部分。

## 理由和其他做法

完整的比較在 `details.md` 的「做法的比較」。

| 做法 | GPU process 不拿 handle | renderer 不用信任它的數值 | Browser 不收 child 的 handle | 每張畫面不經過 Browser |
| --- | --- | --- | --- | --- |
| **A. Browser 建，各給一份**（選了） | ✅ | ✅ | ✅ | ✅ |
| B. GPU process 建，Browser 代為複製（Chromium、Firefox） | ✅ | ✅ | ❌ | ✅ |
| C. 帶 handle 的整則訊息經 Browser 轉送 | ✅ | ✅ | ❌ | ✅，但兩條路的訊息要排回順序 |
| D. Browser 複製，數值由 GPU process 告訴 renderer | ✅ | ❌ | ❌ | ✅ |
| E. 連線時給固定幾塊，之後不加 | ✅ | ✅ | ✅ | ✅，不夠時像素要多複製 |

- **為什麼不照 Chromium（B）**：Mojo 的任何訊息都能帶任何 handle，broker 只能照單轉送，所以要擋 pseudo handle、檢查種類。machopo 這條通道上要過的只有共用記憶體，Browser 自己建就好，不必多一段「把 child 給的數值變成 handle」的程式。
- **為什麼三個平台都改**：CI 只有 Linux，只改 Windows 的話，最要緊的這條路平常沒有東西在測。macOS 和 Linux 的 renderer 也因此不用再信任 GPU process。
- **不做**：GPU process 有 sandbox，但在 Windows 上攻破它等於攻破每個 renderer，網站之間的隔離（一個網站一個 process）就沒有用了。

## 先例

2026-12-23 讀的原始碼，出處在 `details.md`：

- **Chromium**：只有 broker（Browser）拿著 child 的 process handle。child 之間的通道沒有，要附 handle 的訊息經過 broker 轉送。收的一方只認 broker（或明確標成信任的對方）複製進來的數值。另外有「沙箱裡的 process 向 broker 要共用記憶體」的機制（allocation delegate），和 A 的方向一樣。
- **Firefox**：一樣只有 parent 拿著。Windows 和 macOS 上 child 之間帶 handle 的訊息都經過 parent 轉送，parent 檢查 handle 的種類。
- **照做的**：只有 Browser 拿 process handle；renderer 只收 Browser 給的 handle。
- **不照做的**：轉送 child 交來的 handle。

## 已決定的事項

1. **共用記憶體由 Browser 建**（2026-12-23）：可寫的一份給 renderer，唯讀的一份給 GPU process，直接通道上不再有 handle。不選由 GPU process 建、Browser 代為複製（Chromium、Firefox）：Browser 要多一段把 child 給的數值變成 handle 的程式，還要檢查它是不是共用記憶體；那兩家要這樣做是因為它們的訊息能帶任何 handle，這條通道只有共用記憶體。不選整則訊息經 Browser 轉送：一樣要收 child 的 handle，還要把兩條路的訊息排回順序。不選 Browser 複製、數值由 GPU process 告訴 renderer：renderer 照舊要信任那個數值。不選連線時給固定幾塊：不夠時像素要多複製。代價：每多建一塊多約 10 µs【推論】，Browser 的 IO thread 忙時要等它。
2. **三個平台都改**（2026-12-23）：程式只有一套，CI 的 Linux 測得到大部分；macOS 和 Linux 的 renderer 也不用再信任 GPU process。不選只改 Windows（漏洞只有那裡有；Chromium 只有 Windows 轉送，Firefox 是 Windows 和 macOS）：要留兩套，新的那套 CI 測不到；那兩家每則帶 handle 的訊息都要轉送，少一個平台省得多，這裡只有多建一塊時才經過 Browser。代價：macOS 和 Linux 上每多建一塊也多約 10 µs【推論】。Windows 自己的通道格式 CI 照樣測不到，要在 Windows 的機器上跑。
3. **不夠時由 renderer 直接向 Browser 要**（2026-12-23）：是誰要的，看訊息從哪條通道來就知道，被攻破的 renderer 只用得完自己的額度。Chromium 的 allocation delegate 也是需要的那一方自己要。不選由 GPU process 代它要（renderer 的請求照舊送給 GPU process）：多一趟；Browser 要信它說的是哪個 renderer，被攻破時它能替任何 renderer 把額度用完，讓畫面卡住。代價：renderer 等共用記憶體的那段程式要改走到 Browser 的通道。
4. **Browser 的那份帳放在 `ipc` 裡**（2026-12-23）：和 lane 一起，順序（寫的先 map、讀的才拿得到）、上限和編號照同一種規則，`endpoint` 的 fuzzer 和 `Lanes.tla` 接得上，soundness 在 `ipc` 裡就論證得完；上層看不到「要、給、map 好了」，`Link::wait_region` 的介面不變。不選放在 `browser`（`ipc` 只多兩種能放進訊息的值）：同樣的規則要在 `browser` 另外寫一份，順序對不對要靠它，三方一起的順序也沒有現成的測試；它的好處是那兩種值別的功能也能用，等用到再加。代價：`ipc` 的核心再大一點，child 裡直接通道要知道哪一條是通往 Browser 的。比較在 `details.md` 的「Browser 的那份帳放哪裡」。

## 待決定

沒有。

## 之後的可能

- **反方向**（GPU process 寫、renderer 讀）：WebGL 的 `readPixels`、WebGPU 的 buffer 會用到。同一套換個方向就好，等用到再加。
- 解碼放在專用的 process 時（H），它和 renderer、GPU process 之間用同一種通道。

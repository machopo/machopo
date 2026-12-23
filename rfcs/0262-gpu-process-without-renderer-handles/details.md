# RFC 0262 的細節：GPU process 不拿 renderer 的 process handle

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

**這些事實怎麼來的**（2026-12-23）：

- 現在的 machopo 是讀程式得來的（`main` 在 `31e8cc37`；RFC 0260 的部分是 `origin/0260` 的 `b683f6d7`）。
- Chromium 是當天的 `main`（`16873eff3b`），Firefox 是 `main` 的 `502de44288`，都是讀原始碼。
- 只做了「實測」那一節的兩個小實驗，沒有寫原型。標【推論】的是推出來的，沒有量。

## 現在的 machopo

| 步驟 | 在哪裡 |
| --- | --- |
| Browser 建通道，能附的一端給 GPU process、另一端給 renderer | `protocol::viz` 的 `connect_renderer`、`Link::channel_ends` |
| Windows 上能附的一端帶著 renderer 的 process handle | `ipc` 的 `windows/channel.rs`：`ends`、`to_duplicate_into`（只有 `PROCESS_DUP_HANDLE`）、`PendingEnd::peer` |
| GPU process 一開始給 16 塊 256 KiB | `viz_main.rs` 的 `connect`、`grant_to_peer` |
| renderer 不夠時再要，GPU process 建了給它 | `Link::wait_region`、`Control::Wanted`、`Control::Granted` |
| Windows 上把 handle 放進 renderer，數值寫在訊息前的表頭 | `write`、`give` |
| renderer 把那個數值當成自己的 handle | `End::next` |
| 上限 | `frame_sink_channel::config`：tile 合計 64 MiB，影片 3 塊 16 MiB |

其他相關的：

- **這條通道上的 handle 只有共用記憶體**，而且只有 GPU process 給 renderer 這個方向：不開管道、不交檔案，GPU process 送的內容都很小，直接放在訊息裡。
- `Link::channel_ends` 只有這一個地方用。RFC 0260 加了第二個（`channel_to_peer`，聲音的通道），能附的一端留在 Browser。
- 同一塊共用記憶體給了就不收回，直到通道結束。所以建立的次數有上限：tile 合計到 64 MiB 為止，影片最多 3 塊。
- 兩個 renderer 之間的 lane 已經是「Browser 建，一個寫、另一個讀」（`Platform::create_lane`、`lane_reader`、`Control::LaneGranted`、`Mapped`），三個平台都有測試（`crates/ipc/tests/it/lanes.rs`）。不同的地方：lane 的訊息經過 Browser，所以順序由 Browser 保證，兩端的編號也不同，由 Browser 換。

### Windows 的通道為什麼要多一種

`End::attaches` 決定兩件事：寫的時候加不加表頭，讀的時候解不解表頭。能附的一端寫表頭、讀到的照原樣；不能附的一端相反。兩端都是「不能附」時：

- 兩端寫的都沒有表頭，兩端讀的時候都當成有。
- 於是對方內容的前 8 個位元組變成長度和 handle 的個數，後面的變成 handle 的數值，被包成 `OwnedHandle`。

這比現在更糟：任何一端都能指定對方 process 裡的 handle。所以要明確分成三種（host 的、child 的、兩端都不附的），不能只是「都不給 process handle」。macOS 和 Linux 的兩端本來就對稱，由核心的 `may_attach`、`peer_may_attach` 決定收不收。

## 實測

Windows 11 Home 10.0.26300，2026-12-23。

### GPU process 自己開不開得了 renderer

用 machopo 執行檔的 sandbox 測試開關：一個照 renderer 進 sandbox 然後睡著，另一個照 GPU process 進 sandbox，對前者 `OpenProcess(PROCESS_VM_READ)`。

| 誰去開 | 哪條 thread | 結果 |
| --- | --- | --- |
| GPU process | 建 device 的那條（降權之後） | 錯誤 5（`ERROR_ACCESS_DENIED`） |
| GPU process | 第一條 | 錯誤 5 |
| GPU process | 之後建的 | 錯誤 5 |
| renderer | 第一條、之後建的 | 錯誤 5 |

- 試的是 `PROCESS_VM_READ`，不是 `PROCESS_DUP_HANDLE`。`sunaba` 把兩種 process 的預設 DACL 都鎖起來（`lock_down_default_dacl`），拒絕的理由和要的是哪個權限無關【推論】。測試也只試 `PROCESS_VM_READ`（`docs/test-gaps.md`）。
- 沒試降權之前的 GPU process。那時還沒有讀 renderer 送的任何東西。
- 現在的測試（`gpu_sandbox_windows.rs` 的 `a_gpu_process_reaches_no_network_starts_no_program_and_opens_no_process`）只試開測試自己的 process。

### 成本

用 Python 直接叫同樣的 Windows API，中位數（p95），單位 µs：

| | 256 KiB（tile） | 16 MiB（影片） |
| --- | --- | --- |
| 建立 | 3.2（5.1） | 9.4（16.5） |
| 放進另一個 process | 2.1（2.5） | 3.2（5.0） |
| map | 1.6（1.9） | 2.4（4.4） |
| 第一次寫（影片寫 3.3 MB） | 75.6（88.0） | 908.5（1071.1） |

- 之後要放進兩個 process，現在是一個（map 都是兩次），多約 2 到 3 µs。
- 訊息多 3 個單程（要、給寫的、map 好了、給讀的、可以寫了，共 5 個；現在 2 個）。RFC 0246 量的來回一趟是 Linux 6.9 µs、macOS 6.7 µs（Windows 沒有量），所以多約 10 µs【推論】，前提是每條 IO thread 都閒著。
- 一個 60 fps 的 frame 是 16.7 ms。

## 做法的比較

### A. Browser 建，各給一份

- Browser 本來就能把 handle 放進每個 child，不用新的權限。
- 兩個 child 都不交 handle 給 Browser，`crates/ipc/soundness.md` 的 I4（host 沒有把 child 的數值變成 handle 的程式）不動。
- 順序、上限、唯讀，lane 都做過了。
- 代價：Browser 要記帳；編號和順序跨兩條通道，要重新論證（`README.md` 的「共用記憶體：Browser 建」）。

### B. GPU process 建，Browser 代為複製

- 路線圖和 RFC 0250 第 96 條寫的是這個，因為 Chromium 這樣做。
- Windows 上 child 寫的內容現在沒有表頭，Browser 沒有讀出 handle 的程式。要加：從 GPU process 的內容讀出一個數值，用 Browser 對它的 process handle 拉出來，再放進 renderer。
- 拉的時候要擋掉的：pseudo handle（`-1` 是「自己的 process」，拉出來就是 GPU process 的全部權限；Firefox 的註解說到 `-12` 都有問題）、不是共用記憶體的 handle（要問 kernel 是哪一種）、可寫或不可寫。漏一個，被攻破的 GPU process 就能把別的東西放進 renderer。
- 換來的只有「GPU process 自己決定什麼時候建」，machopo 用不到。

### C. 整則訊息經 Browser 轉送

- 和 B 一樣要收 child 的 handle。
- 帶 handle 的訊息走 Browser、其他的直接走，到的先後不一定，要照序號排回來。ipcz 有這一套（`NodeLink::AcceptSplitParcel`：兩半各自到，先到的等後到的）。
- 適合「任何訊息都可能帶 handle」的 Mojo，這裡只有一種。

### D. Browser 複製，數值由 GPU process 告訴 renderer

- 改動最小：GPU process 向 Browser 要「這塊在 renderer 裡的數值」，自己寫進表頭。
- renderer 照舊把 GPU process 寫的數值當成 handle。被攻破的 GPU process 可以說一個 renderer 本來就有的 handle 的數值，讓它被關掉或被當成共用記憶體。這正是要收回的信任，所以不選。

### E. 連線時給固定幾塊

- 最簡單，不用「要」這個動作。
- tile 要多少看頁面和視窗：現在上限是 64 MiB，每個 renderer 一開始就給滿太浪費，給少了就要多複製。影片還要另外 48 MiB，而大多數頁面沒有影片。
- RFC 0250 第 96 條也沒選：不夠時像素走訊息複製，沒有量過會慢多少。

### 只改 Windows，或三個平台一起

| | 只改 Windows | 都改 |
| --- | --- | --- |
| 程式 | 兩套（GPU process 建、Browser 建） | 一套 |
| CI | 只有 Linux，新的那套平常沒人測 | Linux 的 CI 就會測到 |
| macOS、Linux 的成本 | 不變 | 每建一塊多約 10 µs【推論】 |
| macOS、Linux 的 renderer | 照舊信任 GPU process（I5 那幾處） | 不信任 |

別家照平台分：Chromium 只有 Windows 轉送，macOS 和 Linux 的 child 之間直接傳（`Transport::CanTransmitHandles`）；Firefox 是 Windows 和 macOS 轉送，Linux 直接傳。它們轉送的是每一則帶 handle 的訊息，少走一個平台省得多；這裡只有多建一塊時才多走。

### Browser 的那份帳放哪裡

那份帳是：每條直接通道給了哪幾塊、編號是多少、給了多少、寫的那一端 map 好了沒有。

| | A：`ipc`（選了） | B：`browser` |
| --- | --- | --- |
| 要、給、map 好了 | `ipc` 自己的控制訊息，上層看不到 | `protocol` 多 4 種訊息，`browser`、`renderer`、`viz` 各接一段 |
| raster 等共用記憶體（`Link::wait_region`） | 介面不變，裡面改成向 Browser 要 | `ipc` 要回頭叫上層去要，多一個 callback |
| 順序（寫的先 map、讀的才拿得到）、上限、編號 | 和 lane 同一種規則，寫在 `ipc` 裡 | 在 `browser` 另外寫一份 |
| 驗證 | `endpoint` 的 fuzzer 已經有三方的 lane，加上去；`Lanes.tla` 改 | Browser 收的訊息有 `browser` 的 fuzzer；三方一起的順序沒有現成的 |
| `crates/ipc/soundness.md` | G4 在 `ipc` 裡就論證得完 | `ipc` 要對任何順序都安全，順序對不對是 `browser` 的事 |
| 新的東西 | child 裡直接通道要知道哪一條是通往 Browser 的，共用記憶體從那條來、放進這條；`endpoint.rs` 已經 2,900 多行，再長一點 | 能放進訊息的共用記憶體，之後別的功能也用得到 |

訊息的趟數一樣，成本沒有差別。

Chromium 兩種都有：沙箱裡的 process 向 broker 要共用記憶體，做在 IPC 的核心裡（下面的 allocation delegate），是 A；上層自己的共用記憶體是訊息裡的一個值，是 B【照記憶，沒讀原始碼】。

## 先例：原始碼怎麼寫

### Chromium

- 一條通道能不能直接傳 handle：一端是 broker，或手上有對方的 process handle 而且被對方信任（`mojo/core/ipcz_driver/transport.cc` 的 `Transport::CanTransmitHandles`）。兩個 child 之間的都不符合（RFC 0246 的 `details.md` 查過：broker 介紹時不附 process handle）。
- 不能直接傳時，整則交給 broker（`third_party/ipcz/src/ipcz/node_link.cc` 的 `NodeLink::Transmit` → `RelayMessage`）。broker 只看目的地，照樣轉送（`node.cc` 的 `Node::RelayMessage`）。
- 收的一方只有在對方是 broker 或明確信任時，才接受「已經放進你的 process 的數值」（`transport.h` 的 `CanAcceptReceiverOwnedHandles`）。不收 pseudo handle（`DecodeHandle`、`EncodeHandle`）。
- **向 broker 要共用記憶體**：`IPCZ_CONNECT_NODE_TO_ALLOCATION_DELEGATE`，給自己不能建共用記憶體的 process 用；`RequestMemory` 帶大小過去，`ProvideMemory` 帶回一塊。這只用在 ipcz 自己兩端之間的記憶體，不是像素。A 是把同樣的想法用在像素上。

### Firefox

- 只有 parent 開 child 的 process handle（`ipc_channel_win.cc`，`MODE_BROKER_SERVER` 才 `OpenProcess(PROCESS_DUP_HANDLE)`）。child 是 `MODE_BROKER_CLIENT`，直接收 parent 放進來的數值。
- child 之間帶 handle 的訊息經過 parent 轉送，**Windows 和 macOS 都是**（`ipc/glue/NodeController.cpp` 的 `ContactRemotePeer`）。
- parent 收 child 的 handle 時不收 pseudo handle，還有 `IsAllowedHandleType`：問 kernel 是哪一種，只收清單上的。

兩家的共同點：process handle 只在 Browser，child 只信 Browser 給的數值。A 也守這兩點。

## 和 RFC 0260 重疊的地方

`origin/0260` 改到同一段：

| 檔案 | 0260 做了什麼 | K 要注意的 |
| --- | --- | --- |
| `crates/ipc/src/endpoint.rs` | `Link::channel_to_peer`，用 `channel_ends(self)` 建 | `channel_ends` 拿掉之後，它要用自己的函式 |
| `crates/ipc/src/platform/mod.rs` | `channel_to_self`：兩端都在這個 process 裡（renderer 在 Browser 的 process 裡時） | 能附的一端一樣留在 Browser，不受影響；和 `channel_to_peer` 一起換 |
| `crates/ipc/src/platform/windows/channel.rs` | `ends` 抽成 `ends_to`，加 `new_ends` | 能附的一端不再是 `PendingEnd`，直接是 Browser 自己的通道 |
| `crates/ipc/soundness.md` | 「信任誰」、G3、K5、審查清單 | 同幾段都要再改 |

第 1 段只加新的函式，這幾處都不用改，現在就能開始；第 2 段要改這幾處，等它的第 1 段 merge（`README.md` 的「分階段」）。

## 參考資料

- RFC 0246 的已決定的事項第 4 條和 `rfcs/0246-channels-between-children/details.md` 裡 Windows 那一段：`PROCESS_DUP_HANDLE` 換得到全部權限的實測，當時為什麼沒選 broker。
- RFC 0250 的已決定的事項第 96 條：先留著的理由和期限。
- `crates/ipc/soundness.md`：信任誰、G3、G4、I4、I5。

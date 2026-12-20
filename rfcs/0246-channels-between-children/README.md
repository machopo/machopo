# RFC 0246：child 之間的通道

- 開始日期：2026-12-19
- 狀態：✅ 已完成：2026-12-20（已決定的事項第 1 到 7 條；三段都完成，各在它的平台上跑過）
- 路線圖：RFC 0245 的 C（`../0245-gpu-process-roadmap/roadmap.md`）
- 細節：`details.md`
- 進度和驗收：`progress.md`

## 摘要

[RFC 0245](../0245-gpu-process-roadmap/README.md) 路線圖的 C。`ipc` 的通道原本只在 host（Browser）和它的每個 child 之間，child 之間的訊息都經過 host。這份讓 host 建一條通道、把兩端各放進一則訊息交給它的兩個 child，兩個 child 從此直接講話；其中一端是能附 handle 的一端（建共用記憶體的那一端），另一端不是，和 host 對 child 的通道一樣。GPU process 之後就用它接每個 renderer（RFC 0245 的已決定的事項第 3 條），這份只做 `ipc` 這一層，不動 `browser` 和 `renderer`：現在還沒有程式建這種通道。

通道的一端是訊息裡的一個值（照「檔案跟著訊息走」的做法），不是核心的 control 訊息（已決定的事項第 1 條）：核心的協定不變，改的是 codec 認得一種新的值、平台層多幾個函式、`soundness.md` 多一種信任。分三個階段，一個平台一個，每個平台的測試都在那個平台的機器上跑過（第 3 條）。直連的來回一趟大約是經過 host 轉送的一半（Linux 和 macOS 都量了，`progress.md` 的「量測」）。

## 動機

做之前（`details.md` 的「做之前的樣子」）：

- 通道只在 host 和 child 之間。child 拿它那一端只有啟動時那一次（Linux 是環境變數指的 fd，macOS 是 rendezvous，Windows 是繼承的 handle）。
- child 之間要講話有兩條路：訊息由 host 轉送；大的內容寫進通道（lane）的 region，host 轉送時只帶編號。每一則訊息都經過 host 的 IO thread。
- 跟著訊息走的 handle 只有兩種：region 和開著的檔案；只有 host 附得了。

GPU process 要收每個 renderer 的 frame、回 `BeginFrame`，之後還有 GPU raster 和 WebGPU 的指令。這些經過 Browser 的 IO thread 的話，它忙時畫面跟著慢；三家都讓 renderer 直連 GPU process（[RFC 0245 讀三家原始碼的結果](../0245-gpu-process-roadmap/details.md)）。

目標：

1. host 能建一條通道，把兩端交給它的兩個 child，在它們啟動之後的任何時候（GPU process 重開時，現有的 renderer 要拿到新的通道）。
2. 拿到「能附 handle 的一端」的 child 在那條通道上做 host 現在做的事：建 region、附 handle、把對方的每個位元組當成惡意的。拿到另一端的 child 和現在的 child 一樣。
3. `soundness.md` 的 G1 到 G11 在這種通道上照樣成立，寫明哪幾條的論證變了；「信任誰」多一種關係。
4. 三個平台都做；每個平台的測試在那個平台上跑過才算那個階段做完。

**不在範圍內**（已決定的事項第 2 條）：

- child 往 host 附 handle（GPU process 把 dmabuf、IOSurface 交給 Browser）：那是 GPU process 和多層 OS layer 那兩份要的，不是 child 之間的通道。
- child 自己建通道、交給別人；兩個 child 之間的通道（lane）不經過 host 就開。
- `browser`、`renderer`、`viz` 怎麼用它：GPU process 那一份。
- 互不信任的兩端之間的通道（兩個 renderer 直連）。

要解決的 `docs/limitations.md` 裡的限制：無（現在沒有東西需要 child 之間的通道）。

## 設計概要

從用 `ipc` 的人的角度（之後的 GPU process）：

```rust
// host（Browser）：兩個都是它的 child，兩條通道在這一端都能附 handle
let (attaching, plain) = to_gpu.channel_ends(&to_renderer).expect("the host attaches on both");
to_gpu.send(destination, &ConnectClient { client, end: attaching })?;
to_renderer.send(destination, &ConnectGpu { end: plain })?;

// GPU process：收到訊息的值裡就是它的那一端
let ConnectClient { client, end } = received.decode()?;
let channel = end.into_channel().expect("an end becomes a channel once");
let (link, endpoint) = ipc::endpoint::endpoint(channel, Config {
    may_attach: true,
    peer_may_attach: false,
    ..config
});
io.serve(endpoint, handler);

// renderer：一樣，設定是不能附的一端
let ConnectGpu { end } = received.decode()?;
let channel = end.into_channel().expect("an end becomes a channel once");
let (link, endpoint) = ipc::endpoint::endpoint(channel, Config {
    may_attach: false,
    peer_may_attach: true,
    ..config
});
io.serve(endpoint, handler);
```

- 之後這條通道和 host 對 child 的通道沒有差別：`send`、region、data pipe、`SharedBuffer` 都照舊，GPU process 站在 host 的位置。
- 一端只能送一次、只能變成一條通道一次。沒送出去、或收的 process 沒拿就結束了，另一端聽到「對方不在了」。
- 不能附的一端在這條通道上附 handle 是壞訊息（現在的規則）。所以哪個 child 能附，是 host 給它哪一種端、加上收的一端的設定決定的，renderer 自己改設定沒有用。
- host 對兩個 child 的通道照常在；兩條通道之間沒有先後，上層要自己處理（那是用它的那一份的事）。

## 詳細設計

細節在 `details.md`；這裡是大意。

### 值和 codec

- `ChannelEnd`（新的模組 `channel_end`）：包著平台的通道的一端，不能複製。序列化時經過 thread-local 交給這條通道的 codec（和 `ReadOnlyFile`、data pipe 的 `Consumer` 一樣的做法，照 I9、I12 的規則：只在同一條 thread 的同一次序列化或解碼裡交接），codec 把它的 handle 放進訊息的 handle 裡，payload 寫的是第幾個；別的 serializer 被拒絕。和檔案不同的是送出去就不是這一端的了。
- 只有能附 handle 的一端送得了（`Config::may_attach`），另一端送是 `SendError::Refused`。收的一端照值說的把那幾個 handle 變成 `ChannelEnd`；handle 不是通道的一端時是壞訊息（現有的 `Rejected`）。
- G3 的說法改成：每個 handle 最多變成值裡的一個檔案或通道的一端的一部分，沒被拿走的跟著訊息關掉。

### 平台層

`Platform` 多一個型別 `End`（平台的一端）和四個函式（一端和 handle 之間的兩個照 `send_file`、`file` 的樣子）：建一對（`ends`，要兩條通道當參數：平台要的東西在它們身上，Windows 是 child 的 process handle，Linux 和 macOS 不用；host 經過 `Link::channel_ends` 叫，只在兩條通道在這一端都能附 handle 時）、一端變成要附的 handle（`send_end`）、收到的 handle 變回一端（`end`）、一端變成通道（`channel`）。草稿寫的是兩個函式加上 host 一個建一對的函式；2026-12-19 實作時建一對也放進 `Platform`（它要的就是兩條通道的平台），一端變成通道另成一個函式：macOS 的一端是兩個 right，和通道不是同一個型別。

| 平台 | 一端是什麼 | 怎麼交 | 收的一端怎麼確認 |
| --- | --- | --- | --- |
| Linux | 一對 Unix stream socket 的一個 fd | 跟著訊息的 `SCM_RIGHTS` | 是 `AF_UNIX` 的 stream socket（`inherited` 現在的檢查） |
| macOS | 一個 receive right 加一個通往對方的 send right | 兩個 right 跟著訊息：通道層的 handle 改成兩種 right 都能放；receive right 用搬的，送不出去時從 kernel 退回的訊息拿回來（已決定的事項第 5 條） | right 的種類和個數（一個 receive 加一個 send）；對方是第一則訊息的 audit token，之後只認它（第 6 條）；對方已經不在的一端一開始就聽到對方不在了（第 7 條） |
| Windows | named pipe 的一端；能附的那一端另外帶著對方的 process handle（只有 `PROCESS_DUP_HANDLE`），用它把 handle 複製過去（已決定的事項第 4 條） | host 複製進 child，數值寫在表頭（現在的做法）；能附的一端是兩個 handle | 是 pipe（`inherited` 現在的檢查）；process handle 照 I5 信任 host（只有 `PROCESS_DUP_HANDLE` 時問不出它是不是 process） |

Windows 的通道在平台層本來就不對稱（host 那一端的寫入有表頭，child 那一端沒有），所以一端是哪一種由它自己帶著：帶著對方的 process handle 的那一端照 host 那一端寫和讀，另一端照 child 那一端。

### `soundness.md`

- 「信任誰」多一條：**拿到不能附的一端的 child 信任拿到能附的一端的 child**，像 child 信任 host（I5 的那幾處現在也對它成立）；反過來不信任。兩個 child 都信任 host 給的那一端是對的。Windows 上這份信任是完全的：能附的一端帶著的 process handle 讓它能控制另一個 child（已決定的事項第 4 條）。
- K4（對方不在了一定會知道）、K5（通道的另一端只有對方）在「一端曾經在訊息裡」的情況下重新論證：一端在 host 手上、在路上、在收的 process 手上，三個時候各是誰拿著（`details.md` 的「一端在路上的時候」）。
- I7（一條通道只有一條 thread 讀）：收到的一端只能變成通道一次、加入一個迴圈一次（現在的規則）。
- 核心的協定（訊息、順序、region、data pipe）不變，TLA+ 的模型不用改；牽線是兩則普通的訊息。

### 測試

- **跨 process**（`crates/ipc/tests/it/ends_between_children.rs`，三個平台共用，host 和 child 用 `process_channel.rs` 的；草稿寫的是放進 `process_channel.rs`，2026-12-19 改成另一個檔案：那裡是一個 host 對一個 child 的，這裡的每個測試是一個 host 加兩個 child，角色也不同）：host 加兩個 child，一個拿能附的一端。兩個 child 互送訊息（小的、放進 region 的、data pipe）；拿能附的一端的建 region、另一個只能讀或只能寫它給的；不能附的一端附 handle 是壞訊息、只關那一條；一個 child 結束或被 kill，另一個聽到、host 的通道照常；一端沒送出去、或收的 child 沒拿就結束，另一端聽到；host 結束時兩個 child 都聽到（各自和 host 的通道）；不是通道的 handle（檔案）變不成一端。macOS 上 child 的那一端是向 host 的 rendezvous 拿的，測試要照 Browser 的做法在 child 結束時說 `child_gone`、在關掉和 child 的通道之前等它拿到（2026-12-20 第一次在 macOS 上跑時兩個測試因此不穩定，`progress.md` 的「找到的問題」）。
- **每個平台自己的**（`linux_channel.rs`、`mach_channel.rs`；Windows 的在 `src/platform/windows/channel.rs` 的單元測試）：一端跟著訊息過去之後送的一方手上沒有；收到的一端的檢查。Windows 的原本打算放在 `windows_channel.rs`，2026-12-19 改到單元測試：要兩條「child 是這個 process」的 host 的通道，拿這個 process 的 handle 要 `unsafe`，整合測試裡沒有 `unsafe`；單元測試已經有這樣的通道和兩端在同一個 process 裡的 waiter。
- **codec 和端點**：`ChannelEnd` 只被這條通道的 codec 序列化、只送一次、不能附的一端送不出去（照 `file_in_message.rs` 的樣子）；`endpoint` fuzzer 的輸入加上這種 handle（沒有權限的一端留不下 handle 的性質照舊）。
- **Miri**：核心和 codec 的單元測試照舊在 Miri 底下；`end_in_message.rs`（`local` 上的 codec 和端點）加進 Miri 的清單。
- **mutation test**：每個階段新的檢查，在那個平台上跑。
- **量測**：`bench.py ipc --against` 確認現有的路沒有變慢；另外量「兩個 child 直連」和「經過 host 轉送」同一串訊息的延遲和吞吐量（`latency/`），補上 RFC 0245 第 3 條當時沒有的數字（寫進 `progress.md`，不改那一條的決定）。Linux 和 macOS 都量（2026-12-20 確認：Mach 訊息和 out-of-line 記憶體的成本和 socket 不同，macOS 的 GPU process 也走這條路）；Windows 的讀寫的路只改了欄位的名字，沒有量。
- 只靠審查的：K5 對「同一個使用者的其他 process」的部分（現有的缺口，不變）；macOS 上送出去的 receive right 只忘掉、不放掉（放掉只在別條 thread 剛好拿到同一個名字時有影響，測試排不出來，`docs/test-gaps.md`）。

### 分階段

1. **核心和 Linux**（2026-12-19，在 Linux 上）：`ChannelEnd`、codec、`Platform` 的新函式、Linux 的實作、共用的跨 process 測試、fuzzer、`soundness.md`、量測。那時 macOS 和 Windows 回「這個平台沒有」（送不出去），測試在那兩個平台上略過；兩個 target 的型別檢查（`cargo check --target`）都過。
2. **macOS**（2026-12-20，在 macOS 上）：通道層的 handle 改成收得下 receive right；建一對、交接、認對方。開始時定了已決定的事項第 5 到 7 條。
3. **Windows**（2026-12-19，在 Windows 上）：pipe 的一端當 handle；能附的那一端帶著對方的 process handle。開始時定了已決定的事項第 4 條。

每個階段開始前只定那一階段的事。第 3 條原本打算第 2、3 階段在 Linux 上寫、到那個平台上跑；那兩段的程式少，最後都是到那台機器上時直接在那裡寫和跑。

## 缺點

- **信任多一層**：拿到不能附的一端的 child（renderer）把另一個 child（GPU process）當成 host 一樣信任。被攻破的 GPU process 能讓 renderer 出記憶體錯誤（RFC 0245 第 3 條已經接受）。
- **一個 child 有兩條通道**：它們之間沒有先後。現在「所有東西都經過 Browser」給的全域順序，直連之後沒有。
- **平台層多三份要審查的程式**，其中 macOS 和 Windows 的 CI 不跑（`crates/ipc/soundness.md` 的「還守不住的」）。
- **Windows 上拿能附的一端的 child 能完全控制另一個**（已決定的事項第 4 條）：只有 `PROCESS_DUP_HANDLE` 的 process handle 也複製得出對方的 pseudo handle，拿到全部權限（2026-12-19 在 Windows 11 上實測）。被攻破的 GPU process 在 Windows 上直接控制每個連著它的 renderer；在 Linux 和 macOS 上要另外找 renderer 信任它那幾處（I5）的記憶體錯誤。

## 理由和其他做法

- **核心多一種 control 訊息**（像通道（lane）的 `open_lane`：host 呼叫 `connect(&a, &b)`，核心自己送給兩邊，child 那邊由 handler 收到新的通道）。不選（已決定的事項第 1 條）：核心的協定和 TLA+ 的模型都要改；值的做法只動 codec，而且上層本來就要送一則訊息說這條通道是給誰的。
- **經過 host 轉送**：RFC 0245 第 3 條已經不選。
- **兩端互不信任的通道**：核心要多一種角色（兩邊都不建 region，或 region 都由 host 建）。RFC 0245 第 3 條已經不選。
- **child 啟動時就給第二個端**（像現在的第一個）：GPU process 重開時現有的 renderer 拿不到新的，還是要能在訊息裡交。

## 先例

- **Chromium**：Mojo 的 message pipe 的一端可以放在任何訊息裡（`pending_remote`、`pending_receiver`）；renderer 向 Browser 要 GPU 的通道（`EstablishGpuChannel`），Browser 建一條 pipe、一端給 GPU process、一端回給 renderer。Windows 上兩個不是 broker 的 process 之間不直接傳 handle：broker 介紹兩個 process 時給的 transport 不帶對方的 process handle，parcel 裡的 handle 經過 broker 轉（broker 從送的一方拉出來、複製進收的一方），其餘的內容直接送，收的一方照序號把兩半合起來；複製 handle 時不收 pseudo handle（2026-12-19 讀 `mojo/core/ipcz_driver/transport.cc`、`third_party/ipcz/src/ipcz/node.cc`、`node_link.cc`，`details.md` 的「Windows」）。
- **Firefox**：UI process 用兩邊的 pid 建一對 `Endpoint`，各放進一則訊息送給 content process 和 GPU process（`GPUProcessManager::CreateContentBridges`）。
- **WebKit**：web process 建一對連線，一端經過 UI process 交給 GPU process。

三家都是「一端是訊息裡的值」。照做的是這一點和「由 host 牽線」；不照 WebKit 讓 child 自己建（machopo 的 child 不能附 handle）；Windows 上不照 Chromium 由 broker 轉 handle（已決定的事項第 4 條）。

## 已決定的事項

2026-12-19 確認：

1. **通道的一端是訊息裡的一個值**：新的型別 `ChannelEnd`，放在上層訊息的欄位裡，codec 把它的 handle 附上去，照 `ReadOnlyFile` 的做法。不選核心的 control 訊息（host 呼叫 `connect(&a, &b)`、child 由 handler 收到）：核心的協定、TLA+ 的模型和 handler 的介面都要改，而且上層本來就要送一則訊息說這條通道是給誰的（哪個 client），那則訊息和 control 訊息之間還要對得起來。三家都是值（Mojo 的 pipe 的一端、Firefox 的 `Endpoint`、WebKit 的連線的 handle）。代價：codec 多認一種值，`endpoint` 的 fuzzer 要加這種 handle。
2. **範圍只到 child 之間的通道**：host 建一對、交給它的兩個 child、一端能附 handle。這條通道是雙向的：訊息、region（能附的一端建，可以給對方寫或只給對方讀）、data pipe 兩個方向都有；只有 OS 的 handle（檔案、通道的一端）是從能附的一端往另一端，和 host 對 child 一樣。不做 child 往 host 附 handle（GPU process 把 dmabuf、IOSurface 交給 Browser）：要交的是哪幾種 handle 取決於 GPU process 怎麼把畫面交給視窗，那一題還沒開始；它會動到 I4（交給核心的 handle 是 kernel 搬進來的），應該和實際要交的東西一起設計。也不做 child 自己建通道、互不信任的直連、`browser` 和 `renderer` 怎麼用它。代價：GPU process 那一份做到 Wayland 和 macOS 的交畫面時要再改一次 `ipc`（記在「之後的可能」和 RFC 0245 的路線圖）。
3. **三個階段都在 Linux 的機器上寫，macOS 和 Windows 的測試到那個平台的機器上跑**：第 2、3 階段的程式在這台寫、對那個 target 做型別檢查（`cargo check -p ipc --tests --target`）；那個平台的機器拉 branch，跑那個平台的測試和 mutation test，跑出來的問題回報或就地修。每個階段的 `progress.md` 寫明在哪台機器上跑過，沒跑過的階段不算做完；第 1 階段做完可以先 merge。GPU process 那一份開始前三個平台都要跑過。不選另外兩個階段整個交給那個平台的機器：平台層的介面要三個平台一起看才定得準（一端在 Linux 是一個 fd、macOS 是兩個 right、Windows 能附的那一端可能多一個 process handle），只對著 Linux 定的話多半要回頭改。不選只做 Linux：GPU process 只能先在 Linux 上做。為什麼不能只寫「沒有跑」：CI 不跑 macOS 和 Windows 的平台層（`crates/ipc/soundness.md` 的「還守不住的」），而這份改的是帶 `unsafe` 的平台層，K4、K5 有幾格要靠測試確認 kernel 的行為。代價：第 2、3 階段寫完要等另外兩台機器跑過才能收尾。

4. **Windows 上能附的那一端帶著對方的 process handle**（2026-12-19 確認，第 3 階段開始時）：host 建一對時把另一個 child 的 process handle（只有 `PROCESS_DUP_HANDLE`，host 對每個 child 本來就留著一個）複製一份，和 pipe 的一端一起放進給能附的一端的值；拿到它的 child 在那條通道上照 host 現在的做法，把 handle 複製進對方、數值寫在表頭。不選由 host 代為複製（Chromium 的做法，`details.md` 的「Windows」）：拿能附的一端的 child 要先把 handle 交給 host，那就是第 2 條不做的「child 往 host 附 handle」（Windows 上 child 寫的位元組現在沒有表頭，host 沒有把位元組變成 handle 的程式，要改，動到 I4）；Browser 多一個解析 child 輸入的地方（哪條通道、哪幾個 handle、交給誰）；收的一端要把兩條通道來的東西對起來、等齊了才交給核心；帶 handle 的訊息要等 Browser 的 IO thread。也不選這個階段先不做 Windows：違反第 3 條「GPU process 那一份開始前三個平台都要跑過」。代價：只有 `PROCESS_DUP_HANDLE` 也拿得到對方的全部權限（2026-12-19 在 Windows 11 上實測：複製對方的 pseudo handle，拿到的 handle 結束得了它），所以在 Windows 上，拿能附的一端的 child 能完全控制另一個。renderer 本來就信任 GPU process（RFC 0245 第 3 條，被攻破時能讓 renderer 出記憶體錯誤），這裡把它在 Windows 上變成直接的；OS 的權限沒有升級（renderer 的 sandbox 比 GPU process 的緊），多出來的是讀得到每個連著它的 renderer 的資料。差別只在平台層裡面：之後要換成 host 代為複製（GPU process 那一份設計 child 往 host 附 handle 時），`ChannelEnd`、`Link::channel_ends` 和用它們的程式都不用改。

2026-12-20 確認（第 2 階段開始時）：

5. **macOS 上一端的 receive right 用搬的，送不出去時從 kernel 退回的訊息拿回來**：send right 現在送的是複本，receive right 沒有複本，送的那一刻就離開這個 process。對方的佇列滿時 kernel 把訊息退回成收到的樣子（K6 靠的同一個行為），`try_send` 照退回的訊息上寫的名字把它包回來、放回原位，核心照舊重送。不選 Chromium 的做法（`ChannelMac` 的 right 都用搬的，佇列滿時留著整則退回的訊息、下次原樣再送，2026-12-20 讀 `mojo/core/channel_mac.cc`）：machopo 的約定是平台層送不出去時 handle 還給核心、由核心重送，平台層也留一則的話 `Transport::write` 的約定和核心的佇列都要改。也不選一端改走 host 的 rendezvous server：rendezvous 每個 process 只答一次、child 要另外去拿，一端在路上時 host 拿著（K4 那一格要 host 說），和另外兩個平台「一端是訊息裡的值」不同。代價：`try_send` 多一段 `unsafe`，論證靠 kernel 退回的行為（實測、有測試守著）；送成功時留在 vector 裡的那個 receive right 的名字已經不是這個 process 的，只能忘掉、不能放掉。
6. **macOS 上從訊息來的一端，對方是第一則訊息的 audit token**：不比 pid，第一則核心的訊息（kernel 的通知另外認）不管誰送的都收下、記下 audit token，之後只收它的。這個 port 唯一的 send right 是 host 建的、跟著對方那一端過去，host 不留；搶先送的人只能是從對方拿到 right 的，對方自己也送得出一樣的東西，被搶先只害到對方自己那一條。Chromium 一樣（`ChannelMac` 記下 handshake 那則訊息的 audit token、之後整個比對，不比預期的 pid）。不選 host 把對方的 pid 寫進值：codec 寫的「第一個、幾個」要多一個平台的欄位，三個平台的 `send_end`、`end` 都要改，pid 還會被重用。不選 host 寫 audit token：同樣的改法，而且 host 收到 child 的第一則訊息之前不知道它的 token。代價：第一則訊息到之前少一層「pid 不對就不收」。原本寫的是「對方是誰由 host 說」。
7. **macOS 上對方已經不在的一端，變成一開始就聽到對方不在了的通道**：變成通道時向 kernel 登記「對方的 port 死掉時說」，對方的 port 已經死了的話登記失敗；照樣建通道、記著對方不在了（寫入回 `Closed`），IO thread 加入它時第一件事就是「對方不在了」，handler 聽到 `PeerClosed`，和 Linux（socket 讀到結尾）、Windows（pipe 讀失敗）一樣，三個平台共用的測試（`an_end_never_sent_is_its_peer_gone`）不用放寬。不選建成已經結束的通道（`join` 加不進去時 handler 聽到的是 `Closed`，三個平台不一致）；不選 `Platform::channel` 回 `Option`（三個平台都要改，`into_channel` 的 `None` 多一個意思，用的人要另外處理）；不選不理登記的失敗、只靠「沒有人送得到這一端的 port」的通知（對方的 port 死了卻還拿著通往這一端的 right 時永遠聽不到，K4 多一個例外）。代價：`PortWaiter` 多一個「加入時對方就不在了」的小佇列，不在熱路徑上。

## 待決定

無。

## 之後的可能

- child 往 host 附 handle（GPU process 把 OS 的 buffer 交給 Browser）：GPU process 和多層 OS layer 那兩份開始時定，可能是 `Config` 把「能附 handle」和「建 region」分開。
- 一條通道跨兩個 child 的通道（lane）：GPU process 讀 renderer 寫的 region 現在用不到（GPU process 自己建 region 給 renderer 寫）。
- `ipc` 分成獨立的專案：等這份和 GPU process 那一份改完它的介面。

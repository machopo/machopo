# RFC 0245 的路線圖：要開哪些 RFC、誰先誰後

這份放「GPU process 要切成哪些 RFC、順序、相依和規模」。建在它上面的功能（GPU raster、WebGPU、WebGL、video）不在這份裡（`README.md` 的已決定的事項第 2 條）。為什麼這樣切、路線圖層級的選項在 `README.md`；現況和三家的做法在 `details.md`，這裡不重複。

**狀態**：2026-12-19 確認（`README.md` 的已決定的事項第 1 到 5 條）。

## 要開的 RFC

代號只在這份裡用，編號建立時再取。規模以 renderer 拆 process 那份（RFC 0004）為 1：S 是 0.25 以下，M 約 0.5，L 約 1。都是粗估，每一份開始時重估。合計約 3：M1 約 2（G1、C、G2），M2 約 0.75（L）。

| 代號 | RFC | 範圍 | 規模 | 依賴 | 主要動到 | 里程碑 |
| --- | --- | --- | --- | --- | --- | --- |
| G1：[RFC 0247](../0247-viz-process-boundary/README.md) | 準備：Viz 的邊界能過 process | 還在同一個 process 裡。Browser 和 Viz 之間帶 closure 的介面改成訊息和回答（`BeginFrameObserver`、`CopyOutputRequest` 和它的像素、context lost 的 observer）；Browser 自己的 UI 的 compositor 也只經過訊息；啟動 child 的程式不再是 renderer 專用（child 有種類）；GPU 那一側有「thread 或 process」的 launcher，先只有 thread。行為不變 | S–M | — | `protocol`、`viz`、`browser`、`shell` | M1 |
| C：[RFC 0246](../0246-channels-between-children/README.md) | child 之間的通道 | Browser 建一條通道、把兩端各放進訊息交給兩個已經在跑的 child（新的一種 handle：通道的一端）；哪一種 child 可以當能附 handle 的一端由 Browser 啟動它時定，GPU process 可以（`README.md` 的已決定的事項第 3 條）；`soundness.md` 的信任多一條「renderer 信任 GPU process」。核心不動是前提，開始時先查（下面） | S–M | — | `ipc`、`protocol` | M1 |
| G2：[RFC 0250](../0250-gpu-process/README.md) | GPU process | 啟動（`--type=gpu`）和三個平台的 sandbox；Browser 和 GPU process 之間的特權通道，renderer 到 GPU process 的通道（C），GPU process 重開時重新牽線；frame sink 的歸屬由 Browser 告訴 GPU process，frame 由 GPU process 檢查；tile 的像素寫進 GPU process 給 renderer 的 region（和現在 Browser 給的一樣）；畫面交給視窗（照平台）；VSync 的來源在哪一個 process；`CopyOutput` 的像素回到 Browser；記憶體的額度；當掉和卡住：偵測、重開、次數、退回 thread 模式；headless 和沒有視窗的模式 | L 以上 | G1、C | `shell`、`browser`、`viz`、`viz_platform`、`protocol`、`ipc`、`compositor`（只有 frame sink 接到哪裡和重新連上） | M1 |
| L | OS buffer 的 shared image、多層的 OS layer、overlay | shared image 多一種「背後是 OS 的 buffer」（dmabuf、IOSurface、DXGI 的共用 handle），合成的 device 能取樣它，也能直接掛成 OS 的 layer；同步用的 fence；新的 quad 種類（外部的 texture，之後 video 用的 YUV）；presenter 從一層擴成多層；Viz 決定哪些 quad 升成 OS 的 layer、不行時照常合成；截圖和 `CopyOutput` 照樣要對 | M–L | G2 | `viz`、`viz_platform`、`protocol`、`compositor`（新的 quad） | M2 |

### 每一份開始時要定的（先記下來）

- **G1**：
  - `CopyOutputRequest` 改成訊息之後，結果的像素怎麼回來（共用記憶體的 region；截圖可以很大）。
  - Browser 向 Viz 問的東西還有哪些是同步的或帶 closure 的（hit test 的結果、`about:gpucrash`、tile 的記憶體額度、主題的底色），逐一列出。
  - child 的種類放在哪裡（`--type=` 的字串、`ChildInit` 的型別、launcher 的 enum），shared worker 專用的 renderer 現在的 `worker_only` 要不要併進去。
  - thread 模式下訊息不序列化：要不要有一個測試用的開關讓它照樣序列化一次（renderer 現在沒有）。
- **C**：
  - **第一步先查**（查出核心要動，規模回到 M）：核心裡有沒有地方假設「不能附的一端只有一條通道」（等 region 的呼叫這一類）；macOS 的通道層收下 receive right 之後，「通道的另一端只有對方」怎麼論證；GPU process 的 sandbox 裡建共用記憶體要放行什麼。
  - 通道的兩端怎麼交給已經在跑的 child：Linux 是一對 socket、fd 跟著訊息走；macOS 是 port 的 right 跟著訊息走，兩端認對方靠 audit token，Browser 要告訴它們對方的 pid；Windows 是 Browser 建好 pipe 的兩端、各自複製進兩個 process。
  - Windows 上附 handle：現在是 host 把 handle 複製進 child 的 process（它留的 process handle 只有 `PROCESS_DUP_HANDLE`）。給 GPU process 每個 renderer 的這種 handle（它也能把 renderer 的 handle 複製出來，包括 renderer 通往 Browser 的 pipe），或由 Browser 代為複製（Chromium 的 Mojo 在 Windows 上由 broker 做【照記憶，沒讀原始碼】）。
  - `soundness.md`：「信任誰」多一條；child 信任 host 的那幾處（I5）現在也對 GPU process 成立；通道的一端在訊息裡交接時，「只有對方」（K5）和「只拿一次」怎麼守；模型（TLA+）要不要加牽線的那一步。
  - 一個 renderer 的兩條通道（Browser、GPU process）之間沒有先後：哪些訊息因此要帶號碼或等回答。
- **G2**：
  - **畫面交給視窗**，每個平台各選一種（`details.md` 的「畫面怎麼交給視窗」）：Windows 是 GPU process 自己的子視窗、由 Browser 改掛（Chromium、Firefox）；Wayland 是 GPU process 畫進 dmabuf、Browser 掛到 subsurface（Chromium、Firefox）；X11 是 GPU process 自己連 X server、拿 Browser 給的視窗編號（Chromium、Firefox）；macOS 是遠端的 CAContext（Chromium、WebKit，私有 API）或 IOSurface 交給 Browser（Firefox）。
  - thread 模式交畫面走哪一條：照現在直接用 wgpu 的 surface（兩條路並存，Firefox 的做法），或和 process 模式同一條。
  - GPU process 往 Browser 交 OS 的 handle（Wayland 的 dmabuf、macOS 的 IOSurface、同步用的 fence）：`ipc` 現在只有 host 能附 handle，C 沒有做這個方向（RFC 0246 的已決定的事項第 2 條）；要交哪幾種、Browser 怎麼檢查種類，和交畫面的做法一起定。
  - wgpu-hal 用在哪裡、`unsafe` 放哪個 crate（現在 `viz_platform` 可以有）。
  - VSync：Wayland 的 frame callback 和 macOS 的 display link 跟著視窗，在 Browser；要不要把節拍送給 GPU process，還是在 GPU process 另外取。
  - sandbox：Linux 要放行哪些（DRM 的裝置、驅動要的 ioctl 和 `dlopen`；Chromium 在 GL 初始化之後才進 sandbox），macOS 要哪些 IOKit 和 mach service，Windows 能鎖到哪一級（Chromium 和 Firefox 都是 low integrity、沒有 win32k lockdown）。`sunaba` 要不要加東西。
  - 重開的規則：幾次、多久算穩定、退到哪裡（Chromium 桌面 3 次、5 分鐘寬恕一次；Firefox 6 次、要畫過 10 個 frame 而且活過 30 秒才算穩定；WebKit 30 秒內超過 2 次就結束所有 web process）。
  - 卡住怎麼偵測（Chromium 的 watchdog thread 自己結束 process；WebKit 是 client 等 15 秒沒回答就請 UI process 結束它）。
  - renderer 怎麼重新連上：走現有的 context lost（忘掉所有 tile、重畫、重送），加上重新要通道和 frame sink。
  - frame 的檢查（`CompositorFrameSinkMsg::check`、`SinkAuth`）搬到 GPU process；Browser 還要不要看 renderer 給 GPU process 的東西。
  - Browser 自己的 UI 的 tile 怎麼過去（它現在是同一個 process 裡的 client）。
  - 整個 process 一個 device 的假設（測試、情境平行跑時 device 是每個 process 一個）在 GPU process 是每個 Browser 一個。
- **L**：
  - OS buffer 由誰配置（GPU process；Chromium 的 `SharedImage` 也是 GPU process 那一側擁有 backing）。
  - 合成的 device 怎麼取樣一張 OS buffer：同一個 device 建的直接用；別的 device（WebGPU 的）建的要用 wgpu-hal 匯入（Firefox 三個平台各一套，Windows 還要求同一張 adapter）。
  - 升成 OS layer 的條件（Firefox 的 WebRender：最多 4 個、只能是平移和縮放、不能有濾鏡和混合、overlay 上面不能有遮罩；Chromium 是每個平台一個 overlay processor 逐個策略試）。
  - 多層之後截圖、`captureWindow`、reftest 怎麼拿到合成後的像素（RFC 0156 當時不選多層的理由之一）。
  - video 的 frame 要的格式（NV12 之類的 YUV）這一份要不要先做，還是只留種類。

## 里程碑

| 里程碑 | 做完之後 | 要的 RFC | 達成 |
| --- | --- | --- | --- |
| M1 | GPU process 是預設，功能和現在一樣；它當掉或卡住時 Browser 和分頁都活著、重開之後畫面回來；`--single-process` 和 thread 模式照舊 | G1、C、G2 | 2026-12-22（RFC 0250；三個平台） |
| M2 | Viz 那一側收得下背後是 OS buffer 的 shared image，能把它直接交給作業系統當 layer：video 和 WebGPU 的輸出有地方去 | L | |

## 相依和可以同時做的

```
G1 ──► G2 ──► L
C ───►─┘
```

- G1 → G2 → L 是一條線。C 和 G1 動的地方不同（C 是 `ipc`），可以同時做，也可以交給別台機器；G2 等這兩份。
- G2 是最大的一份，照平台分得開（三個平台各自的 sandbox 和交畫面的方式），開始時再看要不要分給不同的機器。

## 每個里程碑之後還沒有的

寫給之後更新 `docs/limitations.md` 的人：

- **M1 之後**：功能沒有變多。thread 模式下 GPU 的問題照樣帶走 Browser；每個平台還是一層內容；shared image 還是只有上傳的像素（加上 G2 自己要的）。
- **M2 之後**：沒有東西產生 OS buffer 的 shared image（video 和 WebGPU 都還沒有），只有測試用的來源。tile 還是在 renderer 用 CPU 畫；沒有 WebGPU、WebGL、video 的播放、GPU 上的 canvas 2D。

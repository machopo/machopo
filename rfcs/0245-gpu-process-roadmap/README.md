# RFC 0245：GPU process 的路線圖

- 開始日期：2026-12-19
- 狀態：✅ 已完成：2026-12-22（M1 達成：G1、C、G2 三份子 RFC 都做完；原本的 M2，也就是 L「OS buffer 的 shared image、多層的 OS layer」沒有做，搬到 [RFC 0258](../0258-media-roadmap/README.md)（已決定的事項第 6 條））
- 路線圖：`roadmap.md`
- 細節：`details.md`

## 摘要

這份開始時，Viz 和 GPU 是 Browser 的 process 裡的兩條 thread（`VizCompositorThread`、`CrGpuMain`），整個 process 一個 wgpu device，renderer 碰不到 GPU。這份是路線圖，不直接實作：把「Viz 和 GPU 搬到自己的 process，並且讓之後的 GPU raster、WebGPU、影片有地方接」拆成三份 RFC（[RFC 0247](../0247-viz-process-boundary/README.md)、[RFC 0246](../0246-channels-between-children/README.md)、[RFC 0250](../0250-gpu-process/README.md)），2026-12-22 都做完。建在上面的功能（GPU raster、WebGPU、WebGL、影片和 OS layer）不在這份裡（已決定的事項第 2、6 條）。

切法照 Chromium（已決定的事項第 1 條）：合成和 GPU 的執行整組搬進 GPU process，renderer 的 compositor（layer tree、tile 的管理、排程）留在 renderer。做完之後 GPU process 是預設，功能和之前一樣，驅動當掉不帶走 Browser。GPU 那一側的程式同時能當 thread 跑，`--single-process` 照舊可用（第 4 條）；renderer 直連 GPU process（第 3 條）。原本還有第二個里程碑（Viz 那一側的 OS buffer 的 shared image 和多層的 OS layer），搬到影音的路線圖（第 6 條）。

## 動機

開始時的樣子（2026-12-19，`details.md` 的「machopo 的現況」）：

- **GPU 的問題會帶走整個瀏覽器**：驅動當掉、llvmpipe 在 address space 用完時 segfault、device 重建三次都失敗，Browser 都跟著結束。Viz 只會在原地重建 device，不能重開。
- **renderer 碰不到 GPU，所以用 GPU 的功能都沒有地方放**：sandbox 擋掉 GPU（macOS 的 profile 連 IOKit 都不給），`raster`、`compositor` 不依賴 wgpu。GPU raster 的設計（[RFC 0095](../0095-vello-gpu/README.md)）當時就選了「在 Viz 那一側畫」，WebGL、WebGPU 的 `getContext` 現在回 `null`。
- **shared image 只有一種**：CPU 的像素經共用記憶體上傳成 texture，格式只有 RGBA8。WebGPU 畫出來的 texture、video 的 frame、要直接交給作業系統的 layer，都放不進去。
- **每個平台只有一層內容**：`viz_platform` 的 presenter 是一層背景加一層內容（[RFC 0156](../0156-platform-compositing/README.md)），多層的 OS 合成樹當時列為之後的事。

目標：

1. Viz 和 GPU 在自己的 process 裡：它當掉或卡住時 Browser 和 renderer 都活著，重開之後畫面回來。
2. 同一份程式也能當 Browser 的 process 裡的 thread 跑：`--single-process`、測試，和 GPU process 一直起不來時的退路。
3. 替之後的功能留好入口，寫明留了什麼、它們開始時要先定什麼（`details.md` 的「路線圖之後的功能」）：GPU raster、WebGPU、WebGL、影片。
4. renderer 的 compositor 改動的範圍寫清楚：哪一份動到它、動多少（`details.md` 的「對 renderer 的 compositor 的影響」）。

**不在範圍內**（已決定的事項第 2、6 條；大多列在「之後的可能」）：

- 背後是 OS buffer 的 shared image、多層的 OS layer、overlay：[RFC 0258](../0258-media-roadmap/README.md)。
- GPU raster，和它的兩份前置（paint op、字型和圖片能過 process；非同步的 tile raster）。
- WebGPU。
- WebGL：三家都靠 ANGLE（`details.md` 的「三家的做法」），wgpu 不提供 GL 的介面，是另一個大的第三方依賴。
- `<video>`、`<audio>` 的播放和解碼：同一份。
- 在 GPU 上畫的 canvas 2D：等 GPU raster 有了再評估。
- network service 搬出 Browser。

要解決的 `docs/limitations.md` 裡的限制（G2 做完時照這裡改過，仍然成立的部分留在那裡）：

- 「renderer 還能讓 Browser 結束的地方」裡 Viz 和 GPU 在 Browser 的 process 的那幾句、「只會在原地重建 device，不會重啟 process」、shared image 合計滿了時 renderer 一直被拒絕的那一條、一個 client 的 render pass 面積上限的那一條：G2。

下面幾條和這份有關、但這份不解決（留給之後的 GPU raster 和 WebGPU）：`gfx::FontData` 和 `gfx::ImageData` 不能序列化；改成非同步的 raster 時 tile 的記憶體要兩棵樹一起分；`getContext` 的 WebGL、WebGPU 回 `null`。

## 設計概要

從使用者的角度沒有新功能，差別在出事的時候：

- 開著幾個分頁時 GPU 的驅動當掉：畫面停一下，GPU process 重開，每個分頁重畫，瀏覽器和分頁裡的狀態都還在。之前是整個程式結束。
- 短時間內當掉太多次：退回「GPU 是 Browser 裡的 thread」的模式（CPU 的 adapter），不再重開 process。
- `machopo --single-process`：和之前一樣，renderer 和 GPU 那一側都是 Browser 的 process 裡的 thread。

從之後寫功能的人的角度：

- 要用 GPU 的功能寫在 GPU process 那一側，renderer 這一側只有 client：自己編物件的號碼、連續送指令、不等回答。
- 畫出來的東西是一張 shared image，用號碼放進 `CompositorFrame` 的 quad。現在它背後只有共用記憶體上傳的像素；影片要的（YUV、OS 的 buffer）由 RFC 0258 加，GPU process 自己的 texture 由之後的 GPU raster 或 WebGPU 加。

## 詳細設計

路線圖層級只定切法和共用的東西，每一份的設計在它自己的 RFC。

### 切法（已決定的事項第 1 條）

| 在哪裡 | 做什麼 |
| --- | --- |
| Browser | 啟動和重開 GPU process、替 renderer 牽線、擁有視窗、決定每個 renderer 的記憶體額度、檢查 GPU process 送來的東西 |
| GPU process | `VizCompositorThread`（surface 的聚合、排程、hit test 的聚合；之後是要不要升成 OS layer）和 `CrGpuMain`（wgpu 的 device、shared image、畫、交給視窗）；之後的 raster 的執行、WebGPU 的 server |
| renderer | 和之前一樣：layer tree、tile 的管理、排程、組 `CompositorFrame`；CPU 的 raster 留著；之後是 GPU raster 和 WebGPU 的 client |

三種執行的組合（已決定的事項第 4 條）：

| renderer | GPU 那一側 | 用在哪裡 |
| --- | --- | --- |
| thread | thread | `--single-process`、大部分的單元測試 |
| process | thread | `--in-process-gpu`，和 GPU process 起不來時的退路 |
| process | process | 預設 |

### 整條路共用的三樣東西

1. **Browser 和 GPU 那一側之間的介面能序列化**：現在帶 closure 的（`BeginFrameObserver`、`CopyOutputRequest`、context lost 的 observer）改成訊息和回答。thread 模式直接搬、不序列化，和 renderer 現在的做法一樣。
2. **shared image 有「背後是什麼」**：號碼和現在一樣由 client 編，Viz 照 client 分開查。新的種類由要用它的那一份加（影片和 OS buffer 是 RFC 0258）。
3. **畫面交給視窗的方式照平台分**（`details.md` 的「畫面怎麼交給視窗」）：GPU process 在有的平台上沒有視窗，要畫進 OS 的 buffer 交給 Browser 去掛。每個平台的做法在 G2 定了；從一層擴成多層是 RFC 0258 的 L3。

### 測試

每一份自己定。路線圖層級的要求：

- 三種組合各有一條會在 CI 上跑的路：thread 模式是現有的測試；process 模式照 renderer 的做法（`cargo test` 裡啟動真的 child、情境、WPT）。
- GPU process 當掉和卡住有情境測試（照現有的 `gpu-crash` 情境擴充）。
- 動到 `ipc` 的那一份照它的規矩跑 fuzz、Miri、模型和證明。

### 分階段

見 `roadmap.md`：要開的 RFC、里程碑、相依。

## 缺點

- **多一個 process**：記憶體多一份（wgpu 和驅動的那一份本來在 Browser 裡，搬過去不是新增；多的是 process 本身和通道），每個 frame 多一次跨 process。
- **兩條路要一直維護**：thread 模式和 process 模式。thread 模式下訊息不序列化，「訊息太大被拒絕」這類情況只有 process 模式看得到。
- **平台的工作量大**：三個平台各一套 sandbox、各一種把畫面交給視窗的方式。Wayland（和不用私有 API 時的 macOS）要用 wgpu-hal 把 texture 做成 OS 的 buffer，wgpu 的公開 API 做不到。
- **`ipc` 要擴充**（renderer 直連 GPU process，已決定的事項第 3 條）：通道的一端要能在 child 啟動之後才交給它，GPU process 成為另一種能附 handle 的一端，`soundness.md` 的信任多一條「renderer 信任 GPU process」。被攻破的 GPU process 因此能讓 renderer 出記憶體錯誤（它本來就看得到每個網站的像素）。
- **Linux 上沒有現成的先例可以照**：Firefox 在 Linux 預設沒有 GPU process（`details.md`）。

## 理由和其他做法

- **照 Firefox：renderer 只送 display list，合成和 raster 都在 GPU process**。不選：machopo 的 `compositor` 等於重寫，compositor thread 上的捲動、tile、動畫都要搬。
- **照 WebKit 在 Apple 平台的做法：合成交給系統的 layer tree，放在 Browser，GPU process 只產生 buffer**。不選：三個平台要三套合成，machopo 現在只有一套（wgpu）；`CopyOutput`、reftest 的截圖都要重做。
- **照 WebKit 在 GTK／WPE 的做法：renderer 自己用 GPU 畫**。不選：要對 renderer 打開 GPU，和現在的 sandbox 相反；[RFC 0095](../0095-vello-gpu/README.md) 已經因為這個理由排除過。
- **路線圖包含 GPU raster 和 WebGPU（八份），或再加上 video**。不選（已決定的事項第 2 條）：它們離現在遠、估不準，大部分的工作和 GPU process 無關，會讓這份很難收尾。
- **不做**：GPU 的問題繼續帶走整個瀏覽器；GPU raster、WebGPU 沒有地方放（[RFC 0123](../0123-browser-survives-renderer/README.md) 當時的結論是「做 WebGL、WebGPU 或把 raster 搬到 Viz 那一側之前該做」）。

完整的比較在 `details.md`。

## 先例

`details.md` 的「三家的做法」：Chromium、Firefox、WebKit 各自把什麼放在 GPU process、renderer 怎麼連過去、raster 和字型圖片怎麼過邊界、video 怎麼成為 OS 的 layer、當掉之後怎麼辦、sandbox。照做的主要是 Chromium 的切法；WebGPU 的 client 和 server 參考 Firefox（同一個 wgpu）；renderer 到 GPU process 的大量指令參考 WebKit 的共用記憶體串流（machopo 的 lane 是同一個形狀）。

## 已決定的事項

2026-12-19 確認：

1. **切法照 Chromium**：`VizCompositorThread` 和 `CrGpuMain` 整組搬進 GPU process，renderer 的 `compositor`（layer tree、tile 的管理、排程、組 `CompositorFrame`）留在 renderer；之後搬過去的只有「在 GPU 上執行」的部分（raster 的執行、WebGPU 的 server）。不選 Firefox 的（renderer 只送 display list、合成和 raster 都在 GPU process）：`compositor` 等於重寫，tile、compositor thread 上的捲動和動畫都要搬，不能分步到達。不選 WebKit 在 Apple 平台的（合成交給系統的 layer tree、放在 Browser）：靠 Core Animation，Linux 和 Windows 沒有對等的東西，三個平台要三套合成，截圖和 reftest 要重做；WebKit 自己在 GTK／WPE 和 Windows 上也不這樣做。確認前看過三家的做法（`details.md` 的「什麼在哪裡」）。代價：renderer 和 GPU process 各有一份管 tile 的邏輯要協調（Firefox 只有一份）；Chromium 進行中的 TreesInViz 列在「之後的可能」。
2. **路線圖只到 M2：G1、C、G2、L 四份**（`roadmap.md`；L 後來搬走，見第 6 條）。GPU raster（連同它的兩份前置）、WebGPU、WebGL、video、GPU 上的 canvas 2D 都是「之後的可能」，之後各自開、不排進這份；這份只寫替它們留了什麼入口，和讀三家時記下的、它們開始時要先定的事（`details.md` 的「路線圖之後的功能」）。不選八份（加上 GPU raster 和 WebGPU）：都是大的工作、離現在遠、估不準。不選再加上 video：它大部分的工作和 GPU process 無關，路線圖會收不了尾。代價：GPU raster 的兩份前置現在就做得了，但沒有排進任何路線圖，要做時另外提。
3. **renderer 直連 GPU process，由 Browser 牽線；GPU process 是那條通道上能附 handle 的一端**（C）。GPU process 算相對可信的一種 process：在「renderer ↔ GPU process」的通道上它站在 Browser 現在對 renderer 的位置（建共用記憶體、替 region 編號、把 renderer 送的每個位元組當成惡意的），renderer 信任它像信任 Browser。這樣 `ipc` 的核心照原樣用（角色本來就是通道設定的 `may_attach`，不是寫死的 Browser），tile 的像素不用 lane，GPU process 直接給 renderer region 寫；要補的在平台層和 `soundness.md`（`details.md` 的「直連要 `ipc` 補什麼」）。不選經過 Browser 轉送（renderer 之間現在的做法，[RFC 0004](../0004-multi-process/README.md) 當時寫的「先轉送、量到太慢才直連」）：每個 frame 和 `BeginFrame` 都經過 Browser 的 IO thread，它忙時畫面跟著慢，三家也都是直連；趁拆 process 一次做對。不選兩端互不信任的直連：核心要多一種角色。代價：被攻破的 GPU process 能讓 renderer 出記憶體錯誤；frame 的檢查從 Browser 搬到 GPU process，Browser 不再看到 frame。Windows 上由誰把 handle 複製進 renderer（給 GPU process 權限，或 Browser 代做）留到 C 開始時定。沒有量過轉送的成本，這一條的依據是結構和三家的做法。
4. **支援三種執行的組合，thread 模式一直留著**：renderer 和 GPU 那一側都是 thread（`--single-process`、大部分的單元測試）；renderer 是 process、GPU 那一側是 thread（現在的預設，之後是 GPU process 一直起不來或短時間當掉太多次時的退路）；兩者都是 process（M1 之後的預設）。不做「renderer 是 thread、GPU 是 process」：沒有用處。不選只留全 thread 和全 process 兩種：GPU process 起不來時沒有退路，只能結束或放棄 renderer 的隔離。不選只留 process 模式：單元測試都要啟動 child，`--single-process` 也沒了。代價：兩條路一直維護；thread 模式下訊息不序列化，「訊息太大被拒絕」這類情況只有 process 模式的測試看得到；把畫面交給視窗可能也是兩條路（G2 開始時定）；thread 模式下 GPU 的問題照樣帶走 Browser。Chromium（`--in-process-gpu`）和 Firefox（沒有 GPU process 時在 parent 裡跑）都有這種退路。
5. **Browser 不信任 GPU process 送來的位元組，只信任它畫的內容**：Browser 收 GPU process 的訊息和收 renderer 的一樣，檢查、有上限、不 panic，壞訊息就結束 GPU process 再重開；收它訊息的程式適用「不 panic」的 lint，fuzzer 多一個入口。範圍只到這裡：Browser 解析它的訊息時不出記憶體錯誤、不 panic、記憶體有上限；不驗內容對不對（hit test 的結果、畫面、它說哪個 renderer 送了壞的 frame），那些沒有辦法驗，被攻破的 GPU process 最壞是亂畫、亂報、讓分頁被關掉。不選當成和 Browser 同級可信：它的 sandbox 比 renderer 鬆、直接跟驅動講話，被攻破時不該能經由 Browser 的 bug 拿到 Browser 的權限；檢查的那一套對 renderer 已經有了。Chromium 的 Browser 檢查 GPU process 給 Wayland 的資料、不合就結束它，WebKit 的 UI process 收到 GPU process 的壞訊息也結束它。連同第 3 條，三個方向是：Browser 不信任 GPU process 的位元組，GPU process 不信任 renderer，renderer 信任 GPU process。

2026-12-22 確認：

6. **以 M1 收尾，L 搬到影音的路線圖**（[RFC 0258](../0258-media-roadmap/README.md) 第 8 條），改了第 2 條的「路線圖只到 M2」。第 2 條當時不把 video 放進來，但是 L 要等有東西產生影片的畫面才看得到用處：照原本的排法，L 做完時只有測試用的來源，它的設計（格式、誰配置 buffer、什麼時候升成 layer）也沒有真的使用者可以對照。搬過去之後拆成三段，跟著 `<video>`、硬體解碼排。不選留著這份等 L 做完：它要等影片和硬體解碼，這份會開很久。不選現在就做 L：同上。代價：WebGPU 的輸出原本也要等 L，現在要看那邊的 L2，設計時要把它算進去。

## 待決定

無。

## 之後的可能

GPU raster、WebGPU、WebGL 開始時要先定的事記在 `details.md` 的「路線圖之後的功能」。

- **GPU raster**：GPU process 裡執行 raster（vello 的 GPU renderer），畫不了的 tile 退回 renderer 的 CPU raster。要 G2，和兩份不依賴 GPU process、現在的架構上就做得了的前置：paint op、字型和圖片能過 process；非同步的 tile raster。開始前先量 vello 的 GPU renderer 自己在 CPU 上的成本（[RFC 0095](../0095-vello-gpu/README.md) 延後它的理由）。
- **WebGPU**：renderer 是 client，GPU process 是 wgpu-core 的 server，canvas 的輸出是一張 shared image。要 G2，和 RFC 0258 的 L2（背後是 OS buffer 的 shared image）。
- **WebGL**：要 ANGLE，和 WebGPU 同一種通道和 shared image。
- **影片、聲音和 OS layer**：[RFC 0258](../0258-media-roadmap/README.md)。
- 在 GPU 上畫的 canvas 2D：錄製已經是指令的串流（[RFC 0081](../0081-canvas-raster-thread/README.md)），重播的那一端可以搬到 GPU process。
- 把 active tree 和 draw 也搬到 Viz（Chromium 進行中、預設關的 TreesInViz）：等它在 Chromium 定下來再看。
- GPU process 的 watchdog 之外，照 client 排程 GPU 的工作（Chromium 的 `gpu::Scheduler`）：有 GPU raster 和 WebGPU 搶同一個 device 時。
- `ipc` 分成獨立的專案：等這份改它介面的那幾份（C、G2）做完。

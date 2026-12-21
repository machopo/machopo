# RFC 0250：GPU process

- 開始日期：2026-12-20
- 狀態：🚧 已排程：2026-12-20（已決定的事項第 1 到 17 條）
- 路線圖：RFC 0245 的 G2（`../0245-gpu-process-roadmap/roadmap.md`）
- 細節：`details.md`
- 進度和驗收：`progress.md`

## 摘要

[RFC 0245](../0245-gpu-process-roadmap/README.md) 路線圖的 G2。Viz 的兩條 thread（`VizCompositorThread`、`CrGpuMain`）搬進自己的 process：Browser 啟動它（`--type=gpu`）、經過一條特權的通道跟它講話，每個 renderer 經過 Browser 牽的一條通道直接把 frame 交給它（[RFC 0246](../0246-channels-between-children/README.md) 的 channel end）。GPU 的驅動當掉或卡住時結束的是 GPU process，Browser 和分頁都活著，重開之後畫面回來。

兩份前置都做完了：[RFC 0247](../0247-viz-process-boundary/README.md)（G1）把 Browser 和 Viz 之間的東西都變成能序列化的訊息，只剩 client 的端點；RFC 0246（C）讓 host 把一條通道的兩端交給它的兩個 child。這份把訊息接到通道上，加上只有真的拆了 process 才有的事：畫面怎麼交給視窗、VSync 在哪個 process、sandbox、當掉和卡住。

**先在 macOS 上整條做完，Linux 和 Windows 之後各自分段**（已決定的事項第 1 條）：thread 模式一直留著（RFC 0245 第 4 條），還沒做的平台照舊用它。三個平台都做完才是路線圖的 M1。

## 動機

現況（`details.md` 的「現在的樣子」）：

- Viz 是 Browser 的 process 裡的兩條 thread，由 `browser::GpuHost` 照 `GpuLauncher` 啟動；launcher 只有 `InProcess` 一種，帶一個建 `WgpuRenderer` 的 closure 和一個 VSync 的物件。
- Browser 給 Viz 的（`VizMsg`）、Viz 給 Browser 的（`VizHostMsg`）、Viz 給 client 的（`CompositorFrameSinkClientMsg`）都是能序列化的值；`RegisterFrameSinkId` 帶的 client 的端點（`FrameSinkClient`）還是同一個 process 的物件。
- renderer 的 frame（`CompositorFrameSinkMsg`）寫進它和 Browser 的控制通道，Browser 的 IO thread 照 `SinkAuth` 檢查之後搬進 Viz 的佇列。tile 的像素寫在 Browser 給的共用記憶體裡。
- 驅動當掉（segfault）、或 GPU 的記憶體用完而驅動不回報時，Browser 跟著結束。

目標：

1. Viz 和 GPU 跑在自己的 process 裡，功能和 thread 模式一樣（同樣的情境、reftest、WPT 都過）。
2. renderer 的 frame 和 `BeginFrame` 不經過 Browser：renderer 和 GPU process 之間有一條直連的通道，GPU process 是能附 handle 的一端。
3. GPU process 當掉或卡住時 Browser 和分頁都活著，重開之後畫面回來；短時間當掉太多次時退回 thread 模式。
4. Browser 不信任 GPU process 送來的位元組（RFC 0245 第 5 條）：收它訊息的程式檢查、有上限、不 panic。
5. GPU process 在 sandbox 裡（比 renderer 鬆：它要跟驅動講話）。
6. 三種執行的組合都留著（RFC 0245 第 4 條）：全 thread（`--single-process`）、renderer 是 process 而 GPU 是 thread、兩者都是 process。

**不在範圍內**：

- OS buffer 的 shared image、多層的 OS layer、overlay（路線圖的 L）。這份的每個平台還是一層內容；交畫面要用到 OS 的 buffer 時（`details.md` 的「畫面交給視窗」），只做交那一張畫面要的，不做成 shared image 的一種。
- GPU raster、WebGPU、WebGL、video（RFC 0245 第 2 條）。
- 「renderer 是 thread、GPU 是 process」的組合（RFC 0245 第 4 條）。
- Linux 和 Windows 的交畫面和 sandbox 的實作：這份寫下每個平台打算怎麼做，實作在它們各自的階段，開始時再定（已決定的事項第 1 條）。

要解決的 `docs/limitations.md` 裡的限制（做完的平台上）：

- 「renderer 還能讓 Browser 結束的地方」裡 Viz 和 GPU 在 Browser 的 process 裡的那一段：驅動自己當掉、記憶體用完時不回報，Browser 跟著結束。
- 一個 client 的 render pass 的面積上限、shared image 合計滿了時的行為，理由寫的是「machopo 的 GPU 在 Browser 裡」的兩條：做完之後重看要不要放寬，不在這份改。

## 設計概要

給使用 machopo 的人：

- 做完的平台上，`machopo` 啟動時多一個 process（`machopo --type=gpu`）。畫面、截圖、DevTools 看到的都和現在一樣。
- GPU process 當掉時視窗還在，內容空白一下、重畫回來。連續當掉太多次時 machopo 改在自己的 process 裡畫（現在的 thread 模式），不再重開。
- 兩個開關並存、互斥（已決定的事項第 2 條）：`--gpu-process` 啟動 GPU process，`--in-process-gpu`（Chromium 的名字）把 GPU 留在 Browser 的 process 裡；都沒給時是那個平台的預設，`--help` 標哪一個是預設。
- `--single-process` 照舊是全部在一個 process 裡，GPU 也是；它和 `--gpu-process` 一起給是錯誤。
- 做的期間預設不變（thread 模式）；一個平台的最後一段做完才把那個平台的預設換成 GPU process。還沒做完的平台上開真的視窗又給 `--gpu-process` 時，machopo 印一行說這個平台還沒有、以 2 結束。

給之後改這部分程式的人：

```
Browser ──（特權的通道，Browser 是 host）──► GPU process
   │  VizMsg：登記 sink、它屬於誰、可以嵌誰、截圖、視窗的大小……
   │  Browser 自己的 UI 的 frame
   ◄── VizHostMsg：第一個 frame、hit test、截圖的結果、壞訊息、GPU 的資訊
   │
   └─ 牽線：channel end 各一端
        renderer ──（直連，GPU process 能附 handle）──► GPU process
           CompositorFrameSinkMsg：frame、shared image（像素在 GPU process 給的 region 裡）
           ◄── CompositorFrameSinkClientMsg：BeginFrame、像素還回來、context lost
```

- `GpuLauncher` 多一種「自己的 process」。`GpuHost` 照它啟動 child、拿到通道，之後往 Viz 的那條路寫進通道而不是佇列；用它的地方（分頁、`BrowserWindow`、automation）不用知道是哪一種。
- client 的端點（`FrameSinkClient`）在 process 模式下不是物件：GPU process 照 sink 屬於哪個 process，把給 client 的訊息寫進它和那個 process 的通道（renderer 的直連通道，或 Browser 自己的 UI 用的特權通道）。
- frame 的授權檢查（現在 Browser 的 `SinkAuth`）搬到 Viz，兩種模式都是（已決定的事項第 9 條）：Browser 告訴它每個 sink 屬於哪個 process、可以嵌誰，Viz 照這些檢查 client 送來的 frame，不合的告訴 Browser（`VizHostMsg::BadMessage`），Browser 結束那個 renderer。
- GPU process 結束時（通道說對方不在了），`GpuHost` 重開一個、重新登記每個 sink、給每個 renderer 新的 channel end；renderer 那一側走現有的 context lost（忘掉所有 shared image、重畫、重送）。

## 詳細設計

大意在這裡，依據的事實和選項的比較在 `details.md`。標「看法」的還沒確認，是那個階段開始時要定的（「待決定」）。

### process 和啟動

- `shell` 的 `main` 多認一種 `--type=gpu`（現在在一處分派 `renderer` 和測 sandbox 用的那一種），進 `shell::gpu_main`（Chromium 的 `GpuMain`）：進 sandbox、拿通道、收第一則訊息 `VizInit`、開 Viz 的兩條 thread 和一條 IO thread。
- 啟動 child 用 G1 做好的 `browser::child_process_launcher` 和 `ChildProcess`（command、sandbox、環境變數）。
- GPU process 裡收訊息、把它們交給 Viz 的那一層放在 `viz` 的新模組（Chromium 的 `VizMainImpl`，也在 viz 自己的目錄裡），`shell::gpu_main` 只拿繼承來的通道、呼叫它、把結果變成結束碼，和 `shell::renderer_main` 呼叫 `renderer` 的 `run_child_process` 同一種放法；通道上哪個目的地收哪種訊息定在 `protocol` 的新模組（已決定的事項第 3 條）。
- GPU process 裡的 thread：一條 IO thread 讀通道、解碼、檢查、丟進 Viz 的佇列；`VizCompositorThread` 和 `CrGpuMain` 照現在，要說的自己直接寫進通道（`ipc` 的 `Link` 任何 thread 都能送，傳輸收得下就當場寫）。
- thread 模式不變：訊息照舊是搬的、不序列化（RFC 0247 的做法）。

### Browser 和 GPU process 之間（特權的通道）

- Browser 是 host、能附 handle 的一端；GPU process 是不能附的一端，它送的每個位元組被當成惡意的（`ipc` 現在對 renderer 的做法，RFC 0245 第 5 條）。
- Browser 送：`VizInit`（第一則）、`VizMsg`（含 `DisplayMsg`）、Browser 自己的 UI 的 `CompositorFrameSinkMsg`。它的 tile 的像素放在 Browser 建的 region 裡（建的一端寫、對方只能讀的那一種，現在就有）。
- **往 Viz 的路是一個型別**（已決定的事項第 5 條）：現在 `browser` 和 `shell` 直接拿著佇列的送端（`Sender<VizMsg>`）；改成 `protocol` 裡的一個型別，裡面是佇列（thread 模式）或通道（process 模式），和 `CompositorFrameSinkSender` 同一種寫法。送的 thread 直接寫，不經過轉送的 thread。
- GPU process 送：`VizHostMsg`、給 Browser 自己的 UI 的 `CompositorFrameSinkClientMsg`。先到 Browser 的 IO thread，在那裡解碼、檢查長度，再呼叫 thread 模式下 Viz 用的同一條路（丟到 UI thread 交給現有的 `browser::viz_host_event`）；`GpuHost` 和分頁的表照舊只在 UI thread 上用，要查表才知道的（sink 還在不在、截圖的號碼有沒有人等）在 UI thread 上照現在的規則：不認得的丟掉。
- **往 Browser 的訊息都有編譯時的長度上限**（`MaxWireLen`；已決定的事項第 4 條）：hit test 的清單用 Viz 現有的上限、字串改成有上限的（GPU process 送之前截短）、截圖的像素是有上限的 `BigBuffer`，上限是一則訊息放得下的（約 128 MiB）。Browser 給 GPU process 寫的 region 額度是 128 MiB，所以截圖平常寫在 region 裡，沒有空的才放在訊息裡。比上限大的畫面回「沒有結果」，兩種模式都是。
- Browser 收 GPU process 訊息的程式在 `browser`，本來就開著「不 panic」的 lint；`browser` 的 fuzzer 多一個入口。

### renderer 和 GPU process 之間（直連）

- Browser 對兩個 child 的通道都能附 handle，用 `Link::channel_ends` 建一對：能附的一端給 GPU process，另一端給 renderer。一個 renderer process 一條，訊息帶 sink 的號碼當目的地（RFC 0247 已決定的事項第 1 條的理由：一對 process 一條通道）。
- renderer 的 IO thread 多服務一條通道（`IoLoop` 本來就能服務很多條）。`CompositorFrameSinkMsg` 改寫進這一條；`BeginFrame`、像素還回來、context lost 從這一條來。
- tile 的像素：GPU process 是這條通道上建 region 的一端，給 renderer 寫（和現在 Browser 給的一樣，只是換了誰給）。
- **sink 屬於誰由 Browser 說**（thread 模式也是，那時走 Viz 的佇列；已決定的事項第 9 條）：Browser 經過特權的通道告訴 GPU process 每個 sink 屬於哪個 process、可以嵌誰、什麼時候退休（現在 `SinkAuth` 記的那些）。GPU process 照它檢查；不合的是壞訊息，告訴 Browser，由 Browser 結束那個 renderer（GPU process 自己不能結束別的 process）。
- **兩條通道之間沒有先後**（RFC 0246 的「缺點」）：Browser 先告訴 GPU process 授權的改動（給 sink、給嵌入、撤銷嵌入、退休 sink）、再告訴 renderer，但 GPU process 的 IO thread 可能先讀到 renderer 用到它的訊息。規則是 renderer 等 GPU process 說「套用了」才送（已決定的事項第 11 條；`details.md` 的「兩條通道的先後」）。
- 拿到那條通道的時機：renderer 啟動時 Browser 就牽好，還是跟著第一個 sink。第 2 階段定。

### 畫面交給視窗

現在 Browser 在 UI thread 上從視窗建 presenter，交給 Viz 的 thread。GPU process 沒有視窗。每個平台打算走的路（Linux 和 Windows 的在它們的階段再確認）：

| 平台 | 打算怎麼做 | 誰這樣做 |
| --- | --- | --- |
| macOS | (A) GPU process 自己建 `CAMetalLayer`，放進遠端的 `CAContext`，把號碼交給 Browser，Browser 用 `CALayerHost` 掛上（私有 API；第 3 階段的原型做過，已決定的事項第 25 條）。沒有選的 (B)：GPU process 畫進 IOSurface，交給 Browser，Browser 設成 layer 的內容（公開的 API，要 wgpu-hal，IOSurface 要過 process） | A：Chromium、WebKit；B：Firefox |
| Windows | GPU process 擁有一個子視窗和 DirectComposition 的樹，Browser 把子視窗改掛到自己的視窗下 | Chromium、Firefox |
| Wayland | 只有 Browser 連 compositor；GPU process 畫進 dmabuf，交給 Browser，Browser 掛到 subsurface | Chromium、Firefox |
| X11 | 不做：machopo 不打算支援 X11，X11 的視窗（含 XWayland）沒有 GPU process 的路（已決定的事項第 58 條）。寫這份時打算的是 GPU process 自己連 X server，拿 Browser 給的視窗編號建 surface | 打算的那條：Chromium、Firefox |

- macOS 的 B 和 Wayland 都要「GPU process 往 Browser 交 OS 的 handle」，這是 RFC 0246 沒做的方向（它的已決定的事項第 2 條）：`ipc` 要再改一次，動到 I4。macOS 選 A 的話這件事留到 Linux 的階段。
- macOS 的兩條路的比較和原型要回答的問題在 `details.md` 的「macOS 的交畫面」。
- thread 模式交畫面照現在的路（直接用視窗的 surface）；process 模式和它是不是同一條，跟著上面的選擇（A 是同一種 layer、換了放的地方；B 是兩條路並存，Firefox 就是這樣）。
- 沒有平台視窗的模式（情境、WPT、headless）不交畫面：GPU process 畫進自己的 texture，截圖經過 `CopyOutput` 回來。這條路不分平台，第 1、2 階段靠它。

### VSync

- 沒有平台視窗時是軟體的計時器，在 GPU process 裡建。
- 視窗的 VSync 現在從視窗建（macOS 是 UI thread 上從 `NSView` 建的 `CADisplayLink`，交給自己的 thread）。process 模式下兩條路：留在 Browser、每個 tick 送一則給 GPU process；或 GPU process 自己從螢幕的編號建，Browser 告訴它視窗在哪個螢幕。每個平台在它交畫面的那個階段定；macOS 留在 Browser（已決定的事項第 24 條）。

### sandbox

- GPU process 的 sandbox 是 `shell` 的 `gpu_sandbox`（`renderer_sandbox` 的對應），機制照舊是 `sunaba` 的。比 renderer 鬆：要放行驅動要的東西。
- macOS（第 4 階段）：`main` 開了 trace 的檔案之後第一件事就進，在拿通道、建 device 和 `CAContext` 之前（第 33 條）。profile 從 `(deny default)` 開始，放行在 M4 上量到的：GPU 和 IOSurface 的 IOKit user client、Core Animation 的 render server 和 window server、Metal 編 shader 的 XPC 服務、CoreFoundation 讀 main bundle（執行檔的目錄）和全域的偏好設定要的、系統的 framework 和驅動的檔案、任何路徑的 metadata、Metal 的 shader 快取；寫法照 Chromium 的 `gpu.sb` 和 `common.sb`，加上 Chromium 為其他 Mac 的 GPU 放行的 IOKit class（第 34、35 條）。量到的、擋掉的和 Chromium 放行而這裡沒放的在 `progress.md` 的第 4b 段。環境只給清單（第 36 條）。測試照 renderer 的做法：probe 進了一樣的 sandbox 之後一項一項試，`sunaba` 的 probe 加了 IOKit（第 38 條）。
- `--no-sandbox` 對 GPU process 也有作用，沒有只關 GPU 的開關（第 37 條）。

### 當掉、卡住、重開

- 偵測：通道說對方不在了，或 child 結束。卡住由 GPU process 自己的 watchdog thread 偵測，一個工作超過期限就以「卡住」的結束碼（6）結束自己（已決定的事項第 42、52、53 條）。說過用哪個 GPU（`GpuInfo`）之後才不在的重開，之前就失敗的不重開、直接退（第 40 條）。
- 重開：`GpuHost` 啟動新的 GPU process，換掉每一份 `VizSender` 共用的「往哪裡送」（第 43 條）；記著狀態的人在 UI thread 上照順序各自重送：`VizInit`、Browser 的 UI 的 sink、每個分頁的 sink 和 hierarchy、每個 renderer 的授權（第 44 條），再把新的 channel end 推給每個 renderer（第 45 條）。renderer 和 Browser 自己的 UI 走現有的 context lost：renderer 的是一則不指定 local root 的 `ContextLost`，compositor thread 交給它的每一個 local root（5a 做的時候改的：原本不指定 local root 的訊息一律丟掉，一個 renderer 有好幾個 local root 時，Viz 換了 process 的事要每一個都知道），compositor 也重新要 `BeginFrame`（新的 Viz 沒被要過）。等著的截圖拿到「沒有結果」（現在 Viz 不在時就是這樣）。macOS 的視窗、VSync 的轉送見第 46 條。
- 次數和退路：最近當掉 3 次、每 5 分鐘寬恕一次，超過或啟動就失敗時退回 thread 模式，這次啟動不再開 GPU process；明確要求 `--gpu-process` 時不退、照現在結束（第 41 條）。
- 現在 device lost 時 `CrGpuMain` 在原地重建三次、都失敗時 machopo 以 1 結束；process 模式下「重建不了」改成結束 GPU process、照上面的規則重開。
- 除錯的網址照 Chromium 的名字（已決定的事項第 47 條）：`about:gpucrash` 讓 GPU process 當掉，`about:gpuhang` 讓它卡住、由 watchdog 結束，device lost 改叫 `about:gpulost`。

### 記憶體的額度

- shared image 的上限照舊由 Browser 算、放在 `VizInit` 裡（`browser::gpu_memory`）；GPU process 照它擋。
- GPU process 用完記憶體而當掉時就是「當掉」的那條路。現在因為「GPU 在 Browser 裡」而設的上限（`docs/limitations.md` 的兩條）不在這份改。

### 測試

- **不分平台的**（沒有平台視窗的模式）：
  - `browser` 的整合測試：啟動真的 GPU process（測試把自己的執行檔再跑一次），登記 sink、送 frame、`CopyOutput` 看像素；GPU process 被 kill 之後重開、畫面回來；壞訊息的每一種（GPU process 送給 Browser 的、renderer 送給 GPU process 的）。
  - 現有的情境、reftest、WPT 在 process 模式下再跑（`test.py` 的 `--gpu-process`，它設 `MACHOPO_GPU_PROCESS`）：結果要和 thread 模式一樣。這一輪就是「每則訊息都真的序列化」的那一輪，thread 模式不另外加序列化的開關（已決定的事項第 6 條）。`test.py` 預設明確用 process 模式，thread 模式由 `cargo test` 和 `--in-process-gpu` 守（已決定的事項第 49 條）。
  - 每個 Browser 一個 GPU process，測試也是（已決定的事項第 7 條）：`cargo test` 裡在測試的 process 內開 browser 的測試照舊是 thread 模式、共用那個 process 的 device；只有專門測 GPU process 的和設了 `MACHOPO_GPU_PROCESS=1` 的整輪才啟動。
  - `sanity.py boundary`：`protocol::viz` 剩下的那一項例外（`FrameSinkClient`）在 process 模式不用之後怎麼寫。
  - `browser` 的 fuzzer 加上 GPU process 給 Browser 的訊息；GPU process 收 renderer 訊息的那一層也要有（`viz` 本來就開著「不 panic」的 lint）。
- **每個平台的**：真視窗的情境（`test.py scenarios --window`）在 process 模式下跑；sandbox 的 probe；resize 時畫面跟不跟得上只能看（`docs/test-gaps.md` 的「只做過手動確認」）。
- **mutation test**：每個階段新的檢查。
- **量測**：`bench.py` 裡和 frame 有關的（`docs/hot-paths.md` 的「畫面」那條路：幾則訊息、經過哪幾條 thread）在兩種模式下比；process 模式下每個 frame 少經過 Browser 的 IO thread 一次、多一次序列化。

### 分階段

macOS 上依序做（已決定的事項第 1 條）；每個階段開始前只定那一階段的事。做的期間預設是 thread 模式，所以每個階段做完可以先 merge。

1. **GPU process 起得來**（不分平台的程式，沒有平台視窗）：`--type=gpu`、`GpuLauncher` 的第二種、特權的通道接上 `VizInit`、`VizMsg`、`VizHostMsg`，給 client 的訊息帶著 sink 的號碼經過它回到 Browser；兩個開關和 `test.py` 的選項。renderer 的 frame 照舊先到 Browser 的 IO thread，經過特權的通道轉給 GPU process，新的 tile 的像素在那裡複製一次（已決定的事項第 8 條）。做完之後沒有平台視窗的模式在 process 模式下整個能用：情境、reftest 和 WPT 可以用 `--gpu-process` 跑。
2. **renderer 直連**（不分平台的程式），分三段（已決定的事項第 10 條）：
   - **2a 授權變成訊息**：`SinkAuth` 搬到 Viz（兩種模式，第 9 條），授權的改動是 Browser 送給 Viz 的訊息；frame 照舊經過 Browser（thread 模式進 Viz 的佇列，process 模式是第 1 階段的轉送），所以還沒有兩條通道的先後。
   - **2b 直連**：channel end、tile 的 region 由 GPU process 給、Viz 給 client 的訊息走直連、兩條通道的先後。
   - **2c 收尾**：**拿掉第 1 階段的複製**，GPU 是 process 時 renderer 再從控制通道送 frame 給 Browser 是壞訊息（第 8 條）；GPU process 收 renderer 訊息的那一層的 fuzzer；process 模式的整輪量一次。
3. **macOS 的視窗**，分兩段（已決定的事項第 32 條）：
   - **3a 交畫面**：GPU process 把 wgpu 的 `CAMetalLayer` 放進 `CAContext`、Browser 用 `CALayerHost` 掛上（第 25 條），改完 layer 自己 flush（第 29 條），`Resize` 帶 scale（第 30 條），thread 模式的 presenter 不動（第 28 條），找不到私有的 API 時啟動失敗（第 27 條）；VSync 先用 GPU process 的計時器。
   - **3b VSync 轉送和收尾**：Browser 的 display link 每個 tick 送給 GPU process（第 24、30 條）；真視窗的情境用 process 模式跑整套、量測（第 31 條）。
4. **macOS 的 sandbox**，分兩段（已決定的事項第 39 條）：
   - **4a `sunaba` 的 IOKit probe**：`sunaba` 的 probe 加 `iokit CLASS`、發新版（第 38 條）；machopo 升級，renderer 打不開任何 IOKit 有測試守。
   - **4b GPU process 的 sandbox**：一開始就進（第 33 條）；profile 從全部禁止開始，照這台量到的、寫法照 Chromium，加上 Chromium 為其他硬體放行的（第 34 條）；Metal 的 shader 快取（第 35 條）；環境只給清單（第 36 條）；GPU 的 probe 的種類和測試。
5. **當掉、卡住、重開、退回 thread 模式**；`about:gpucrash`；macOS 的預設換成 GPU process（第 2 階段做完才換：第 8 條）。在這之前，GPU process 不在了或送了壞訊息時 Browser 結束它，machopo 照「GPU 畫不了」的路結束。分四段（已決定的事項第 50 條）：
   - **5a 重開**：跑起來之後才不在的重開（第 40 條）、送端裡面換（第 43 條）、各自重送（第 44 條）、新的通道推給 renderer（第 45 條）、Browser 這一側（第 46 條）；`about:gpucrash` 結束 GPU process、device lost 改叫 `about:gpulost`（第 47 條）。次數照第 41 條數，到了上限先照現在結束 machopo。
   - **5b 卡住**：GPU process 裡的 watchdog（第 42 條）、`about:gpuhang`、測試用的短期限。
   - **5c 退回 thread 模式**（第 41 條）：執行中從 process 模式換成 thread 模式（macOS 的視窗換回 Browser 自己畫、renderer 改經過 Browser 送（第 54 條）、VSync 的轉送停）；視窗那段到 5d 才測（第 55 條）。
   - **5d 換預設**：macOS 的預設和找不到私有 API 時退回（第 48 條）、`test.py` 的預設（第 49 條）；執行 machopo 執行檔的 `cargo test`、`bench.py` 明確用 process 模式，windowless 的 `BrowserWindow` 測試改用 GPU process（第 56 條）；真視窗的 `gpu-fallback` 情境（第 55 條）；重跑情境、WPT、reftest、wdspec 和真視窗的情境，`bench.py` 量和 GPU 在哪裡直接有關的兩個（第 57 條）；整個第 5 階段的檢查。

之後各自的機器上做，開始時再排細的：

6. **Linux**：第 1、2、5 階段的程式在 Linux 上跑過；Wayland 的交畫面（要 `ipc` 的 child 往 host 交 handle：macOS 選了 A，沒有先做）、VSync、sandbox；預設換過來；X11 不做（已決定的事項第 58 條）。分六段，每段開始前只定那一段的事，順序可以在 6b 做完時重排：
   - **6a 不分平台的部分在 Linux 上跑過**：第 1、2、5 階段的測試（`cargo test`、情境、reftest、相關的 WPT、process 邊界的壓力測試）兩種模式都跑，只在 Linux 上壞的修掉；watchdog 在 Linux 上看機器睡過沒有（第 52 條留下的 `CLOCK_BOOTTIME`）；CI 的條件（4 個 CPU、只有 CPU 的 adapter）量一次（第 21 條留下的）。
   - **6b Wayland 交畫面的原型**：GPU process 畫進 dmabuf、Browser 掛到 subsurface 的整條路先在 `prototype/` 做一次，回答 wgpu 拿不拿得到 dmabuf、格式和 modifier 怎麼定、畫完和 compositor 讀之間怎麼等、改大小、buffer 幾個和怎麼還；做完定 6c、6d 的做法。
   - **6c `ipc` 的 child 往 host 交 handle**（Linux 的 fd；6b 定下來的路要它才做）。
   - **6d Wayland 的視窗**：交畫面和 VSync。
   - **6e Linux 的 GPU process 的 sandbox**。
   - **6f Linux 的預設換過來**：`test.py scenarios --window` 用 process 模式、重跑和量測、整個第 6 階段的檢查。
7. **Windows**：同上，交畫面是子視窗。

第 3 到 5 階段的順序可以在第 2 階段做完時重排（例如重開先於 sandbox）。

## 缺點

- **多一個 process、每個 frame 多一次序列化**：thread 模式下訊息是搬的。
- **兩條路一直維護**（RFC 0245 第 4 條已經接受）：thread 模式不序列化，「過得了 process」的錯只在 process 模式看得到；測試要兩種都跑才守得住。
- **一個 renderer 有兩條通道，之間沒有先後**：sink 的登記和 frame、分頁的大小和 frame 這些原本靠同一條通道的順序的，要逐一看。
- **macOS 先做，介面只對著一個平台驗證**：Windows 的子視窗、Wayland 的 dmabuf 和 macOS 都不同，交畫面的介面到了那個平台可能要回頭改。用「先在紙上定每個平台的做法」降低，不能消除。
- **平台各自預設不同的一段時間**：macOS 是 GPU process、另外兩個平台是 thread 模式，行為（當掉時怎麼樣）不一樣，`docs/limitations.md` 要照平台寫。
- **macOS 的交畫面兩條路各有代價**：私有 API，或 wgpu-hal 的 `unsafe` 加上 `ipc` 再改一次。
- **比一則訊息大的畫面截不了圖**（約 3,350 萬像素以上，比 8K 的螢幕大），thread 模式也跟著有這個上限（已決定的事項第 4 條）。
- **process 模式的測試整輪比較慢**：每個 browser 多啟動一個 process、多建一個 device（約 180 ms）。

## 理由和其他做法

- **三個平台一起做**（每個階段三個平台都做完才往下）。不選（已決定的事項第 1 條）：每個階段都要等另外兩台機器，最大的一份 RFC 會拖很久；thread 模式留著，沒做的平台不會壞。
- **不分平台的部分先在三個平台都做完，再做每個平台的視窗**。不選：macOS 上要等到最後才看得到真的視窗，交畫面是風險最大的一段，應該早一點碰到。折衷是 Linux 和 Windows 開始時先跑第 1、2、5 階段的測試。
- **第 1 階段的轉送用通道（lane）不複製**：renderer 寫、GPU process 讀的 region。不選：要多一套 lane 的管理，第 2 階段就丟掉；複製只要一個函式（第 8 條）。
- **第 1 階段不開放開關、只用整合測試驗證**。不選（第 8 條）：第 1 階段改到的東西只有整合測試守，情境和 WPT 要等第 2 階段才在 process 模式下跑到。
- **frame 的檢查留在 Browser、GPU process 只收檢查過的**：等於不直連，RFC 0245 第 3 條已經不選。
- **不做**：驅動的問題照樣帶走 Browser；WebGL、WebGPU、GPU raster 做的時候 renderer 送來的指令直接在 Browser 的 process 裡執行。

## 先例

RFC 0245 的 `../0245-gpu-process-roadmap/details.md` 讀了三家的原始碼（2026-12-19），這裡只列和這份的選擇有關的；這份照做的那幾條，各階段開始時再讀一次。

- **Chromium**：`GpuProcessHost` 啟動 GPU process，`--in-process-gpu` 和 `--single-process` 時同一份程式跑成 thread、不進 sandbox、不能重開。renderer 向 Browser 要通道（`EstablishGpuChannel`），frame sink 由 Browser 經過特權的介面替 renderer 建，`FrameSinkId` 由 Browser 決定。重開最多 3 次、每 5 分鐘寬恕一次；卡住由 GPU process 自己的 watchdog thread 結束。照做：Browser 牽線、sink 由 Browser 說、thread 和 process 同一份程式。
- **Firefox**：UI process 替每個 content process 建 endpoint、一端送給 GPU process；in-process 時直接拿視窗的 surface，GPU process 時走遠端的 layer，兩條交畫面的路並存。重開 6 次，畫過 10 個 frame 而且活過 30 秒才算穩定；最後的退路是關掉 GPU process、改在 parent 裡跑。照做：退回同一個 process 的退路。
- **WebKit**：GPU process 的壞訊息由 UI process 結束它；client 等 15 秒沒回答就請 UI process 結束 GPU process。

## 已決定的事項

2026-12-20 確認：

1. **先在 macOS 上整條做完，Linux 和 Windows 之後各自分段**：macOS 上依序做不分平台的部分（啟動、特權的通道、renderer 直連、重開）和 macOS 自己的（交畫面、VSync、sandbox），做完時 macOS 的預設是 GPU process；Linux 和 Windows 各自在那個平台的機器上做，開始時先跑不分平台的部分的測試，再做它自己的交畫面和 sandbox。thread 模式一直留著（RFC 0245 第 4 條），沒做的平台照舊用它。每個平台打算怎麼交畫面先寫在這份裡（「畫面交給視窗」的表），實作時再確認。不選三個平台一起做：每個階段都要等另外兩台機器。不選先在三個平台做完不分平台的部分：macOS 上最晚才碰到風險最大的交畫面。代價：交畫面的介面只對著 macOS 驗證過，之後可能回頭改；CI 只跑 Linux，不分平台的部分在 macOS 上寫完、merge 之前要有人在 Linux 上拉 branch 跑一次；有一段時間三個平台的預設不同。

2. **兩個開關並存、互斥：`--gpu-process` 和 `--in-process-gpu`**，照 renderer 的 `--process-per-tab` 和 `--single-process` 的寫法；都沒給時是那個平台的預設（做的期間是 thread 模式，一個平台的最後一段做完換成 GPU process），`--help` 標哪一個是預設。`--single-process` 時 GPU 一定是 thread（RFC 0245 第 4 條不做「renderer 是 thread、GPU 是 process」），和 `--gpu-process` 一起給是錯誤。還沒做完的平台上開真的視窗又給 `--gpu-process` 時印一行、以 2 結束，不安靜地退回 thread 模式。測試：`test.py` 加同名的兩個選項，設環境變數 `MACHOPO_GPU_PROCESS`（`1` 或 `0`），沒設照那個平台的預設。不選「做的期間只有 `--gpu-process`、預設換過來時改成 `--in-process-gpu`」：換的那天用到開關的測試和文件都要改。不選 `--gpu=process|thread`：和 Chromium、和 renderer 的開關都不同。代價：`--gpu-process` 是 Chromium 沒有的開關（像現在的 `--process-per-tab`）。

3. **GPU process 裡收訊息的那一層放在 `viz` 的新模組**（Chromium 的 `VizMainImpl`），`shell::gpu_main`（Chromium 的 `GpuMain`）只拿通道、呼叫它；通道的目的地定在 `protocol` 的新模組。和 renderer 同一種放法（`renderer` 的 `run_child_process`、`shell::renderer_main`、`protocol::control_channel`）；`viz` 本來就開著「不 panic」的 lint，第 2 階段收 renderer 的 frame 的程式直接受它管；`browser` 和 GPU process 都依賴 `viz`，frame 的檢查之後放在兩種模式都用得到的地方。不選放在 `shell`：邏輯在 embedder 裡，`shell` 的「不 panic」只開在四個檔案，它的測試 binary 最重。不選新的 crate：多一個 crate 和它與 `viz` 之間的一層介面，現在還不知道介面長什麼樣。代價：`viz` 多依賴 `ipc`，而且再變大；新模組長大到值得拆時再拆成 crate。

4. **GPU process 給 Browser 的訊息都有編譯時的長度上限；截圖的像素是有上限的 `BigBuffer`，放不下一則訊息的回「沒有結果」**。`VizHostMsg` 和 `VizInit`、`VizMsg` 都 derive `MaxWireLen`：hit test 的清單用 Viz 現有的上限（4,096 項）當型別的上限，`GpuFailed` 和 `GpuInfo` 的字串改成有上限的字串、GPU process 送之前截短，Browser 收到超過的是壞訊息。截圖的上限是一則訊息放得下的（約 128 MiB，3,350 萬像素；8K 的螢幕 7680×4320 放得下，畫面最大的 8192×8192 放不下）；Browser 給 GPU process 寫的 region 額度設 128 MiB，所以平常寫在 region 裡，沒有空的才放在訊息裡。超過的在 Viz 做截圖的地方就回「沒有結果」，thread 模式也是：兩種模式行為一樣。不選只走 region（`RegionBuffer`，不複製、可以到 256 MiB）：沒有空的 region 時要等或失敗，Browser 要在要求截圖時先備好一塊，多一段流程；量測看得到截圖的複製時再考慮（「之後的可能」）。不選 Browser 用 getter 拉：結果變成一條要收集的管道，`GpuHost` 多一個等的狀態。代價：比 8K 大的視窗截不了圖，thread 模式也是，記進 `docs/limitations.md`。

5. **Browser 這一側：進來的在 IO thread 解碼、檢查長度，再丟到 UI thread；出去的包成一個型別，送的 thread 直接寫進通道**。進來的呼叫 thread 模式下 Viz 用的同一條路（丟到 UI thread、`browser::viz_host_event` 分給分頁或 `GpuHost`），表照舊只在 UI thread 上用、不加鎖；要查表的檢查留在 UI thread，不認得的 sink 或號碼丟掉、不算壞訊息（sink 可能剛被收掉）。出去的：`Sender<VizMsg>` 換成 `protocol` 裡的一個型別（佇列或通道），和 `CompositorFrameSinkSender` 同一種寫法，`browser` 和 `shell` 用到的地方（寫這份時 45 處）換型別。不選「佇列不動、Browser 多一條從佇列讀、寫進通道的 thread」：每則訊息多一次 thread 的切換（Browser 自己的 UI 的每個 frame 都是）；中間多一個沒有上限的佇列，一個不讀訊息的 GPU process 被它藏住（通道自己的佇列有上限，滿了就算對方不讀）。代價：GPU process 重開之後拿著舊的送端的人要換新的，怎麼換是第 5 階段要定的。

6. **thread 模式不加測試用的序列化開關**（RFC 0247 已決定的事項第 5 條不變）：要驗證序列化就用 `--gpu-process` 跑，那一輪每則訊息都真的過 process。不選加開關：它是重複的一條只有測試走的路，多抓到的只有「還沒做完的平台上真視窗的情境」，而那些情境在做完的平台上會用 process 模式跑到；它也抓不到真的拆開才有的錯（兩條通道之間沒有先後）。不選 thread 模式一律序列化：thread 模式在還沒做完的平台上是每個 frame 都走的路；三個平台的預設都是 GPU process 之後再看（「之後的可能」）。代價：第 1 階段做完時 renderer 的 frame 還沒有一條會序列化的路（等第 2 階段的直連），這段用 `browser` 的整合測試補（測試的 client 送真的 frame 給真的 GPU process、截圖看像素）。

7. **每個 Browser 一個 GPU process，測試也是；`cargo test` 裡在測試的 process 內開 browser 的測試照舊是 thread 模式（windowless 的 `BrowserWindow` 除外，第 56 條）**。專門測 GPU process 的測試把測試自己的執行檔再跑一次當 GPU process（`browser` 測 renderer process 現在的做法）；執行 machopo 執行檔的測試、整輪和量測明確用 process 模式（第 49、56 條）。原本只有專門的測試和設了 `MACHOPO_GPU_PROCESS=1` 的整輪才啟動，5d 換預設前改了：最後每個平台的預設都是 GPU process，測試照使用者用的結構跑（第 56 條）。測到的就是正式的結構；`about:gpucrash` 這類測試只影響自己的 GPU process。WPT 和 reftest 在 process 模式下同時跑的數目照現有的規則（只有 CPU 的 adapter 時降）。不選測試的 process 裡共用一個 GPU process：它要同時服務好幾個 Browser，正式執行沒有這種結構，一個測試讓它當掉其他的一起受影響。不選現在就加同時啟動數的上限：還不知道需不需要，第 2 階段做完、整輪跑得起來時量一次，太慢或不穩再加。代價：process 模式的整輪比較慢（每個 browser 多一次啟動和約 180 ms 的 device），同時跑的 process 數大約加倍；差多少量了記進 `progress.md`。

8. **第 1 階段就開放 `--gpu-process`；renderer 的 frame 經過 Browser 轉給 GPU process，新的 tile 的像素在 Browser 的 IO thread 上複製一次，第 2 階段直連時拿掉。** 第 1 階段 renderer 的 frame 照舊先到 Browser 的 IO thread（照舊照 `SinkAuth` 檢查），再經過特權的通道轉給 GPU process。tile 的像素是 renderer 寫在 Browser 給它的 region 裡的 `RegionBuffer`，`ipc` 不讓別人寫的這種 buffer 再送上另一條通道（讀的一端拿著的永遠不超過它自己給的 region），所以 Browser 從 GPU 通道拿一塊自己的 region、把像素複製進去再送（256 KiB 的 tile 約 5 µs，只在 process 模式）。這樣第 1 階段就能用 `--gpu-process` 跑情境、reftest、WPT，Browser 和 GPU process 之間的整條路被整套測試守住，第 2 階段的改動只剩直連。**拿掉複製不會被忘掉**：`progress.md` 的驗收先寫「GPU 是 process 時 renderer 的 frame 不經過 Browser 的 IO thread」，標第 2 階段，沒驗證過 RFC 不能收尾；第 2 階段起 GPU 是 process 時 renderer 從控制通道送 frame 給 Browser 是壞訊息，複製的路不會再有人走；暫時的程式集中在一個函式，註解寫明拿掉的時機；預設換成 GPU process（第 5 階段）以第 2 階段做完為前提。GPU 是 thread 時 renderer 的 frame 照舊經過 Browser，那條路本來就要留。不選第 1 階段不開放開關、只用整合測試：第 1 階段改到的東西（往 Viz 的路、client 的表、截圖、hit test、GPU 的資訊）只有整合測試守，第 2 階段出錯時分不出是直連還是第 1 階段的問題。不選用 lane 轉送：多一套 lane 的管理，第 2 階段就丟掉。不選開放開關但不轉 tile：頁面只畫得出純色，會誤導。Chromium 沒有這種中間狀態。代價：每個新的 tile 在 Browser 的 IO thread 上多一次複製；一段第 2 階段會刪掉的程式。

9. **frame 的授權檢查兩種模式都在 Viz**（2026-12-20，第 2 階段）。檢查有兩層：frame 本身對不對（`CompositorFrameSinkMsg::check`，不用狀態）留在讀訊息的地方；sink 是不是它的、嵌入有沒有授權（現在 `browser` 的 `SinkAuth`，在一把鎖裡、UI thread 直接改）搬進 `viz`，由 Viz 自己擁有、不用鎖。授權的改動（給 sink、給嵌入、撤銷嵌入、退休 sink、收回退休的）一律是 Browser 送給 Viz 的訊息，thread 模式也是；thread 模式下 Browser 的 IO thread 只做第一層，再帶著是哪個 process 送的交給 Viz。不合的由 Viz 回報、Browser 結束那個 renderer。Chromium 的 frame 檢查在 Viz 裡（`CompositorFrameSinkSupport::MaybeSubmitCompositorFrame`，2026-12-20 讀的；它沒有嵌入的授權檢查，`details.md` 的「兩條通道的先後」），`--in-process-gpu` 時同一份程式跑成 thread。不選「只有 process 模式搬、thread 模式照舊在 Browser 的 IO thread」：「授權是訊息」那條路只有 `--gpu-process` 的幾輪跑得到（不在 CI 上），兩處用法要一直對齊，兩種模式的差異變大。代價：thread 模式（現在的預設）的行為也變，壞的 frame 多走一步才被發現（還是不會被畫）；`browser` 裡 `check_frame_sink` 的測試搬到 `viz`；改動比較大。

10. **第 2 階段分三段：2a 授權變成訊息、2b 直連、2c 收尾**（2026-12-20；內容在「分階段」）。2a 做的時候 frame 還經過 Browser，授權和 frame 走同一條路、照順序，可以用現有的整套測試在兩種模式下驗證，做完就 commit；2b 才第一次有兩條通道。每段做完跑改到的 crate 的測試、sanity、mutation test，2a 和 2b 做完各用 `--gpu-process` 跑一次情境、reftest 和相關的 WPT；整個階段的檢查在 2c 做完時跑一次。不選分兩段（直連和收尾合併）：直連和「拿掉轉送」一起改，出錯時要分是哪一邊。不選不分：一個很大的 commit，出錯時分不出是檢查搬家還是直連。代價：三輪檢查；2b 做完到 2c 之間直連和轉送兩條路同時存在。

11. **兩條通道的先後：renderer 等 GPU process 說「套用了」才送**（2026-12-20，第 2 階段；`details.md` 的「兩條通道的先後」的 F）。Browser 給每個 renderer process 的授權改動（給 sink、給嵌入、撤銷嵌入、退休 sink）編號，每送一個給 GPU process 就在控制通道告訴那個 renderer「授權到第 N 號」，排在用到它的訊息（`CreateLocalRoot`、`NewWindowCreated`、`SetRemoteFrameSurface`、`DestroyLocalRoot`）前面；GPU process 套用第 N 號之後在直連的通道告訴 renderer「套用到 N」（實作時定的，2026-12-20：GPU process 的 IO thread 把第 N 號放進 Viz 的佇列就說，不等 Viz 的 thread 拿到；renderer 聽到之後送的，也由同一個 IO thread 放進同一個佇列，一定排在第 N 號後面，Viz 拿到時已經套用了。等 Viz 的 thread 回頭說要多一條路，保證一樣）；兩個號碼對不上的期間，renderer 要送到直連通道的訊息留在它自己這邊，之後照順序送。GPU process 的檢查照舊嚴格：不等就送的 renderer 對不上，是壞訊息。「收回退休的 sink」另外處理：renderer 的 ack 多走一份和 frame 同一條路的（thread 模式是控制通道的 frame sink 那個目的地，process 模式是直連的通道），Viz 照它收回，所以一定排在那些 frame 後面。thread 模式不送號碼（授權和 frame 進同一個佇列）。Chromium 靠每個 sink 一條管道、管道在 Viz 綁好之前等著，嵌入不檢查授權（2026-12-20 讀的）；這個做法給的是同一個保證（收的一端準備好之前訊息等著），等在送的一端。不選：先讀完 Browser 的通道（擋不住：授權可能還在 Browser 的送出佇列）；GPU process 留著等（暫存在收不可信輸入的一側，要定上限和滿了怎麼辦）；Browser 等回答（導覽、`window.open`、嵌 iframe 多等一趟，GPU process 卡住時導覽跟著卡）；對不上的先留著或照 Chromium 放寬（分不出還沒到和永遠不會到；拿掉現有的檢查，丟掉的不會重送）；每個 sink 一條通道（推翻 RFC 0247 的「一對 process 一條通道」，嵌入還要另一個辦法）。代價：renderer 的送端多一個閘門和佇列；每次授權的改動 GPU process 多送一則小訊息、Browser 多送一則。

12. **renderer 啟動時用一則自己的訊息拿到直連的那一端**（2026-12-20，第 2 階段的 2b）。renderer 的第一則訊息（`ChildInit`）只說 GPU 是不是 process（它一開始就要知道 frame 走哪條路：先走控制通道、之後才換的話，換之前送的在 2c 是壞訊息）；Browser 接著建一對（`Link::channel_ends`），一端連同是哪個 renderer process 送給 GPU process，另一端用控制通道的一個新目的地送給 renderer，renderer 的 IO thread 收到就服務那條通道，不經過 main thread。拿到之前 renderer 要送的留在送端的佇列（第 11 條的那一個）。worker-only 的 renderer process 沒有 local root、沒有 sink，不給。第 5 階段重開 GPU process 時用同一則訊息再給一次。Chromium 的 frame sink 管道每個 sink 交一次（2026-12-20 讀的），GPU 的通道是 renderer 需要時向 Browser 要、GPU process 重開後再要一次（RFC 0245 讀的）。不選放在 `ChildInit` 裡：第 5 階段要另外寫重給的路，到時才第一次被測。不選第一個 sink 時才給：Browser 要記每個 process 給過沒有、並保證排在第一個授權前面，省下的只有沒有 sink 的 process 的一條閒置的通道。代價：送端要處理「還沒有通道」（用第 11 條的佇列）。

13. **直連通道的設定**（2026-12-20，第 2 階段的 2b）：
    - **GPU process 那一端是能附 handle 的一端**：它建 region、給 renderer 寫 tile 的像素，自己只讀；renderer 信任它，像 child 信任 host。反過來（renderer 建）不行，renderer 最不可信。代價：Windows 上能附的一端拿著對方 process 的 handle（只有複製 handle 的權限），GPU process 會有每個 renderer 的；和 GPU process 的 sandbox 合不合到 Windows 的階段確認。
    - **tile 的 region 照現在的數字**：一開始 16 塊、每塊一個 tile（256 KiB）、上限 64 MiB，改由 GPU process 給；沒有空的時 renderer 等 Viz 放掉一塊（現在的行為）。GPU process 往 renderer 的方向不用 region、不開管道（訊息都很小）。
    - **GPU process 往 renderer 的送出佇列上限設小**：`ipc` 預設的 256 MiB 是放得下兩則最大的訊息；這個方向的訊息都很小，不讀的 renderer 不該讓 GPU process 替它積那麼多。上限是最大那則訊息的若干倍：65,536 則最長的（標頭 20 bytes 加 `ToClient` 的 37 bytes），3,735,552 bytes（約 3.6 MiB），一個 sink 60 Hz 的 `BeginFrame` 十八分鐘份（2026-12-20 實作時算的）。超過就關掉那條通道、回報 Browser。renderer 往 GPU process 的方向照預設（frame 最大 89 MiB）。
    - **GPU 是 process 時，控制通道啟動時不再預先給 16 塊**：tile 不走那裡了（GPU process 剛好不在、沒有直連的 renderer 也不給，它的 tile 走控制通道時照現有的機制一塊一塊要）；renderer 的其他大資料（`postMessage` 的內容）照現有的機制，第一筆放在訊息裡、同時要一塊，之後有 region。thread 模式照舊給。不選照舊給：每個 renderer 4 MiB 沒人用的保留，「給 tile 的」名不副實。代價：第一筆大資料多複製一次，兩種模式在這裡有一點差別。

14. **Viz 回報 client 的問題帶 process 和理由；Browser 只檢查這兩樣，一律結束那個 renderer**（2026-12-20，第 2 階段；2a 起）。
    - **形狀**：`VizHostMsg::BadMessage` 從只帶 sink 改成帶是哪個 process 和理由（「不認得的 sink」不屬於任何人，從 sink 找不到 renderer）。理由是有限的列舉：frame 不合（現有的細項）、不認得的 sink、shared image 超過上限；2b 加直連通道本身的壞訊息（解不開、目的地不對）和 renderer 不讀（往它的佇列滿了）。GPU process 回報之後關掉那個 renderer 的直連通道，不再處理它後面的訊息。renderer 自己結束（通道斷了）不回報；Browser 告訴 GPU process「這個 renderer 不在了」，它丟掉那個 process 的授權和通道。2a 做的時候改成兩則（`SinkGrant::HostGone`、`ChannelGone`），兩則都到了 Viz 才丟掉：Browser 放掉那個 process 時 UI thread 送一則，它的通道上最後一則 frame 轉過去之後 IO thread 送一則（排在那些 frame 後面）。只等 UI thread 的那一則的話，IO thread 還在轉的 frame 會在授權丟掉之後到，被當成不認得的 process 回報；只等 IO thread 的那一則，Browser 之後收拾時送的授權（退休 sink）會再建一份表，不會再丟。
    - **Browser 檢查什麼**：那個 process 是它現在有的 renderer（不是它自己；不認得的號碼安靜地忽略，那個 renderer 可能剛結束）；理由解得開。之後走 IO thread 自己發現壞訊息時的那條路。不重新驗證理由（它沒看到那則訊息）；被攻破的 GPU process 能讓任何分頁被關掉，RFC 0245 第 5 條已經接受。
    - **不合的一律結束 renderer**，和現在一樣：這個階段只搬檢查，不改行為。Chromium 分兩種（2026-12-20 讀的，`details.md` 的「兩條通道的先後」）：frame 的內容不合只關那個 sink 的管道，介面用錯（`mojo::ReportBadMessage`）才由 Browser 結束 renderer。不選照它分：行為改變，超出這份 RFC；machopo 的 sink 沒有自己的管道，「關掉一個 sink」之後 renderer 怎麼知道、怎麼重建要新設計；守規矩的 compositor 不送不合的 frame，寬鬆只對被攻破的 renderer 有差別。代價：比 Chromium 嚴，一個 local root 的錯帶走同一個 process 的其他分頁（現在就是）。

15. **Browser 不看 renderer 直接給 GPU process 的東西**（2026-12-20，第 2 階段）。要看就得另外送一份，等於不直連（RFC 0245 第 3 條已經不選）。Browser 現在轉送 frame 的那一段除了檢查和轉送沒有別的作用，它沒有從 frame 取出自己要用的東西；少掉的只有 Browser 的 IO thread 上那幾個 trace 的 span，process 模式下改在 GPU process 收訊息的地方記（2b）。
16. **GPU process 收 renderer 訊息的那一層的 fuzzer 是 `crates/browser/fuzz` 的第四個 target**（2026-12-20，第 2 階段的 2c），harness 放在 `browser` 的測試裡（它已經依賴 `viz`）：renderer 從直連的通道送任意的位元組、和 Browser 的授權訊息交錯，GPU process 不 panic、只回報送的那個 process；不等「套用了」就送的被回報。不選 `viz` 自己的 fuzz（新的目錄、lockfile、toolchain 的釘選、`test.py` 的指令、CI 的 job）：多一套設定要維護。代價：測 `viz` 的測試放在 `browser` 裡；每天的 CI 上四個 target 分同一台機器的時間，每個跑到的次數變少。
17. **同時啟動幾個 GPU process 的上限現在不定，2c 做完時量了再定**（2026-12-20；量了之後定為不加，第 21 條）。量法：情境、reftest、相關的 WPT 目錄、process 邊界的壓力測試，thread 模式和 process 模式各跑三次，記總時間和只在 process 模式出現的失敗，數字寫進 `progress.md`。不先訂門檻：第 1 階段的數字包含多出來的那次複製，不能代表直連之後。

18. **GPU 是 process 時，renderer 從控制通道送的 frame 和收回退休 sink 的 ack 是通道的壞訊息**（2026-12-20，第 2 階段的 2c）：Browser 的 IO thread 不收這兩個目的地，和不認得的目的地一樣（`BadMessageReason::Channel`，第 14 條的「目的地不對」）。Chromium 的 mojo 在沒有綁定的介面收到訊息時也是壞訊息。不選新加一個理由：只有被攻破的 renderer 走得到，分得出來的用處不大。代價：automation 的 `Target.targetCrashed` 和 crash key 分不出是送錯了目的地還是別的通道錯誤。

19. **建不出直連通道的 renderer 是啟動失敗**（2026-12-20，第 2 階段的 2c）：GPU 是 process、renderer 不是只有 worker，而 Browser 建不出它和 GPU process 之間的通道（作業系統的資源用完，或 GPU process 已經不在、machopo 正要結束）或交不出去時，`RenderProcessHost::launch` 失敗，走現有的啟動失敗的路（記一行錯誤、那次導覽不進行）。各平台都建得出這種通道（`ipc` 的 `channel_ends`）。不選照舊轉送當成備用：第 8 條要拿掉的複製就得留著，那條路也只剩這種少見的情況走得到。不選照樣啟動、沒有通道：renderer 等不到通道，畫不出東西，等 tile 的 region 的 compositor thread 卡住。代價：資源用完時分頁開不出來，而不是開出來畫不了。

20. **Browser 和 GPU process 之間的通道不再帶 renderer 的訊息**（2026-12-20，第 2 階段的 2c）：拿掉 `ToGpu::FrameSinkFrom`、`ToGpu::RetiredAckFrom` 和 `CreateSharedImage` 的 `from`，renderer 的訊息只從它自己的通道進 GPU process，Browser 的通道（GPU process 信任它）只帶 Browser 自己的。process 模式下 `VizSender` 收到這兩種時不送、回錯誤、記一行（照這個設計沒有人這樣送）。不選留著：GPU process 會繼續從被信任的通道收到被當成不可信的內容，兩種路的分辨（`from`）要一直維護。代價：thread 模式的 `VizMsg` 還有這兩種，`VizSender` 的兩種方式能送的不一樣。
21. **同時啟動幾個 GPU process 不加上限**（2026-12-20，第 2 階段的 2c 量了之後；第 7、17 條）：WPT 和 reftest 同時跑的數目照現有的規則，每個 browser 一個 GPU process。量測（2c 的，寫在 `progress.md`）：情境、reftest、相關的 WPT 目錄和 process 邊界的壓力測試在 process 模式下沒有比較慢（情境和 reftest 少一到三秒，WPT 和壓力測試一樣），也沒有只在 process 模式出現的失敗。Chromium 的 wptrunner 同時跑幾個 Chrome 也只看 `--processes`，每個 Chrome 有自己的 GPU process。不選加上限（例如 process 模式時同時跑的數目減半）：沒有量到需要它的理由，只讓整輪變慢、多一段設定。代價：量的是 Apple M4；每天的 CI（4 個 CPU、只有 CPU 的 adapter）不跑 process 模式，沒量過，CI 開始跑 process 模式時再量一次。
22. **第 3 階段的原型先做 A，A 有一題答不出來或結果不能接受才做 B**（2026-12-20，第 3 階段）：A 是 GPU process 把 wgpu 的 `CAMetalLayer` 放進私有的 `CAContext`、Browser 用 `CALayerHost` 掛上；要回答的是 `details.md` 的「macOS 的交畫面」列的 A 的五題。B 的原型只在這些情況做：`CAMetalLayer` 在遠端的 context 裡建不出 surface 或畫不出來、`CALayerHost` 顯示不了、私有的 API 在現在的 macOS 上不在，或拖視窗改大小時比 thread 模式差很多而 fence 也救不了。理由：最大的兩個未知（`CAMetalLayer` 放進遠端的 context 能不能用，查不到誰這樣做；私有的 API 在 macOS 26 上在不在）一個原型就答得出來；現有的 presenter 大部分照搬；Chromium 預設也是 `CAContext` 這條路（它放的是 IOSurface 的 `CALayer`）。不選兩個都做：B 的原型工作多很多（wgpu-hal 從 IOSurface 建 texture 的 `unsafe`、IOSurface 過 process），A 都過的話大多白做。代價：A 都過時沒有 B 的數字可以比；B 的兩段工作（wgpu-hal 的 IOSurface、`ipc` 的 child 往 host 交 handle）留到之後的 L 和 Linux 的階段才碰，到時候才知道多難。A 的 resize 要用 fence 的話，fence 的 Mach port 也要從 GPU process 交給 Browser，`ipc` 的那一段就提前到這個階段。
23. **原型直接改 machopo，做完留成 patch**（2026-12-20，第 3 階段）：在從 `0250` 開的本地 branch（`0250-prototype`）上改 GPU process 的 presenter 和 Browser 的視窗；答完之後 diff 存成這個資料夾的 `prototype/prototype.patch`，結果寫進 `prototype/README.md` 和 `details.md`，branch 刪掉（RFC 0153 的做法）。原型的程式不照規則（不寫測試、不跑 mutation test），正式做時照規則重寫，不從 patch 合併。理由：五題都在真的環境答：GPU process 就是沒有 `NSApplication` 的 child，拖視窗改大小可以拿同一頁和 thread 模式比（包含 renderer 重新排版、frame 晚到），sandbox 那題用現有的 `sunaba`；不用另寫啟動 child、視窗和 wgpu 的設定。不選 RFC 資料夾裡的獨立小程式（RFC 0004、0082 的做法）：那些都要另寫，改大小只能和它自己的 thread 版比，看不到 machopo 實際的樣子。
24. **macOS 的視窗的 VSync 留在 Browser，每個 tick 送一則給 GPU process**（2026-12-20，第 3 階段；`details.md` 的「VSync」）：現有的 `CADisplayLink`（UI thread 上從 `NSView` 建、在自己的 `VizVSyncMac` thread 上跑）不動，tick 從那條 thread 直接寫進往 GPU process 的通道，不經過 UI thread；Viz 不要 BeginFrame 時告訴 Browser 停、要時再開（現在的 `set_active` 變成訊息）。Firefox 和 WebKit 是同一種（VSync 在 Browser 建，Firefox 每個 tick 送給 GPU process，WebKit 送給要畫的 web process），Chromium 的實驗 `kCADisplayLinkInBrowser`（`ExternalDisplayLinkMac`，預設關著）也是。理由：只用公開的 API；換螢幕、ProMotion 改頻率由 AppKit 跟著；thread 模式和 process 模式是同一個來源；Browser 的 UI thread 忙時不影響 tick。不選 GPU process 用 `CVDisplayLink` 從螢幕編號建（Chromium 的預設）：macOS 15 起 deprecated，兩種模式變成兩套 VSync，視窗換螢幕時 Browser 要告訴 GPU process。不選 GPU process 用私有的 `SLSGetDisplayLink` 建 `CADisplayLink`（Chromium 的另一個實驗，預設關著）：私有的 API，而且要 GPU process 裡有 WindowServer 的事件在跑，不然會停。代價：畫面在動時每秒多 60 到 120 則小訊息、每則多一次 process 的切換（不畫時 display link 暫停，一則都不送；動畫時一個 frame 本來就有至少 5 則跨 process 的訊息，每個 renderer 一份，tick 多 1 則；量過的一則小訊息來回約 4.2 µs，120 Hz 時每秒合計不到 1 ms，是拿延遲粗估的，不是 CPU 的實測），tick 到 Viz 多一段延遲和抖動，A 的原型量（和 thread 模式比）；抖動差太多時改成 GPU process 用 `CVDisplayLink` 自己建。原型量了：多約 50 µs，60 Hz 一個 frame 的 0.3%，沒有掉 frame（第 25 條）。
25. **macOS 的視窗走 A，不做 B 的原型**（2026-12-20，第 3 階段的原型做完之後；第 22 條）：GPU process 把 wgpu 的 `CAMetalLayer` 放進私有的 `CAContext`，Browser 用 `CALayerHost` 掛上。原型（`prototype/`，結論在 `details.md` 的「macOS 的交畫面」）答了 A 的五題裡的四題：remote context 裡的 `CAMetalLayer` 畫得出來，條件是 GPU process 每次改 layer 和 present 之後自己 `CATransaction::flush()`（它的 thread 沒有 run loop 送出隱含的 transaction）；`CALayerHost` 顯示得出來，方向和 scale 對；拖視窗改大小時兩種模式看不出差別，從 pipe 一步一步改大小也一樣跟得上，沒用 fence；私有的 API 照 Chromium 的宣告在 macOS 26 上都在。sandbox 那一題留到第 4 階段。CPU 的總量一樣，動畫沒有掉 frame。理由：第 22 條說要做 B 的四種情形都沒有發生。不選還是做 B 的原型來比：工作多很多（wgpu-hal 從 IOSurface 建 texture、IOSurface 過 process），而 A 沒有要補的地方。代價：靠私有的 API，哪一版 macOS 拿掉了就畫不出來（Chromium 這時退回 B，machopo 沒有 B 可以退）；沒有 B 的數字可以比；原型沒量到的（從 present 到上螢幕多久、改大小時有沒有哪一個 frame 視窗和內容的大小不一樣、120 Hz 的螢幕、搬到 scale 不同的螢幕）在第 3 階段實作時量。
26. **改大小時不用 fence**（2026-12-20，第 3 階段）：視窗的大小由 Browser commit、內容的 layer 由 GPU process commit，兩邊各自上畫面，照原型。現在的 thread 模式也不和視窗同一次 commit（`presentsWithTransaction` 關著）；原型量到兩種模式從視窗變大小到畫出那個大小的 frame 最多都是兩個 frame 左右，用滑鼠拖看不出差別（第 25 條）。Chromium 用 fence（`kCAContextFenceOnResize` 預設開著），Browser 改大小時等 GPU process 的 frame。不選 fence：它要 Browser 的 UI thread 停下來等另一個 process 才有用（要逾時，GPU process 慢時拖視窗會頓），fence 的 Mach port 要從 GPU process 交給 Browser（`ipc` 的 child 往 host 交 handle，現在沒有，留到 Linux 的階段）；沒有要補的退步，改善 resize 是兩種模式一起的事。代價：process 模式改大小時新露出的地方可能有一兩個 frame 是底色，和 thread 模式一樣，寫進限制；有沒有哪一個 frame 兩邊的大小不一樣原型沒有錄螢幕看，實作時量。
27. **macOS 上找不到私有的 API 時，`--gpu-process` 開視窗是啟動失敗**（2026-12-20，第 3 階段）：Browser 開視窗前查 `CAContext`、`CALayerHost`（類別和用到的方法）和 `CGSMainConnectionID` 在不在，少一個就印出原因（說可以用 `--in-process-gpu`）、以 2 結束，和現在 `--gpu-process` 開視窗的錯誤同一條路。三個都在執行時查找，`CGSMainConnectionID` 不在連結時綁定：不然符號不在時連 thread 模式和沒有平台視窗的執行都啟動不了。Browser 查一次就夠（GPU process 是同一個執行檔、同一個系統）；查得到但 GPU process 建 context 失敗是 Viz 失敗，走現有的路。Chromium 也在啟動時查（`RemoteLayerAPISupported`），不在時退回把 IOSurface 交給 Browser。不選退回 thread 模式：要求了 `--gpu-process` 卻安靜地跑成另一種模式，測試和量測會以為跑的是 process 模式；這個階段 `--gpu-process` 是自己要求的，失敗講清楚比較好。不選做 IOSurface 的備用路：第 25 條沒選的那一條，工作很多，平常走不到。代價：第 5 階段把 process 模式變成預設時，少了私有 API 的 macOS 上 machopo 會開不起來，要定退到哪裡：第 48 條定了，預設的退回 thread 模式，明確要求的照這條。
28. **macOS 上 thread 模式的 presenter 不動，兩條路並存**（2026-12-20，第 3 階段）：thread 模式照舊把 `CAMetalLayer` 掛在視窗的根 layer 底下（公開的 API，KVO 跟著視窗的大小和 scale）；process 模式用新的 presenter（`CAContext` 裡的 `CAMetalLayer`）和 Browser 的 `CALayerHost`。兩邊一樣的 layer 設定（格式、gravity、scale、底色）抽成共用的。Chromium 的 thread 模式走哪一條沒有查。不選 thread 模式也走 `CAContext`：兩種模式都靠私有的 API，第 27 條的錯誤訊息叫人用的 `--in-process-gpu` 和第 5 階段可以退的地方就沒了；thread 模式是現在的預設、每天的測試跑的，這個階段動它，出問題時分不出是哪一邊。代價：macOS 上兩個 presenter 要維護、各自要測，改 layer 的設定時兩邊都要看。
29. **GPU process 改完 layer 自己送出 Core Animation 的 transaction**（2026-12-20，第 3 階段）：process 模式的 presenter 每次改 layer（掛進 context、大小、scale、底色）之後 `CATransaction::flush()`；畫圖的 thread 沒有 run loop，隱含的 transaction 不會自己送出去（原型第一次整片是底色的原因，第 25 條）。改 layer 的地方都在 presenter 的幾個方法裡，flush 寫在同一處，用測試守（改了大小之後讀得到新的大小）。Chromium 的 GPU process 畫圖的 thread 跑 `NSRunLoop`（`ca_display_link_mac.mm` 的註解：沒有 run loop 收不到 display link 的回呼）；它另外有沒有自己 flush 沒有查。不選讓那條 thread 跑 run loop：Viz 的 thread 現在是等 channel 的迴圈，三個平台、兩種模式共用，要多一條只有 macOS 的 GPU process 走的分支；VSync 留在 Browser（第 24 條），現在沒有別的東西要 run loop。代價：新加一種 layer 的改動而忘了 flush 時畫面不更新、沒有錯誤；之後做多層的 OS layer 或 video、要系統的回呼時，可能還是要加 run loop。原型在每次 present 之後也 flush，present 本身要不要，實作時量，不用就拿掉。實作時（2026-12-20，3a）量了：present 之後一定有東西要送（那次 flush 比沒有改動時的慢約 9 倍，數字在 `progress.md`），所以留著，每個 frame 約 1 µs；大小和 scale 也改成不在收到 `Resize` 時送，而是畫好那個大小的 frame、present 之後和它一起送（layer 比它顯示的 frame 大時，舊的 frame 會照 gravity 擺在一角一兩個 frame）。建 context、換底色、拿下 layer 還是當場送。
30. **scale 跟著 `Resize` 一起送，tick 的時間用 `ipc::TimeTicks`**（2026-12-20，第 3 階段）：`DisplayMsg::Resize` 帶像素的大小和 scale 兩個值，視窗搬到 scale 不同的螢幕時一起到；process 模式的 presenter 用它算 layer 的大小（點）和 `contentsScale`，thread 模式不看（它的 layer 用 KVO 跟著視窗）。這個 scale 是視窗的（一個點幾個實體像素，`NSWindow` 的 backing scale），不是排版用的 device scale factor：`--scale` 只改後者，真視窗的情境用 `--scale 1` 跑，Retina 上兩者不同，用錯時內容放大成兩倍（2026-12-20 實作 3a 時補上：原本沒有分這兩個；Browser 另外記著視窗的 scale，只有它變了、像素的大小沒變時也送一次 `Resize`）。Chromium 的 `CALayerTreeCoordinator::Resize(pixel_size, scale_factor)` 也是一起給。不選另加一則 scale 的訊息：兩則之間有一段大小和 scale 對不上。不選用 Browser 的 UI 的 frame 帶的 `device_scale_factor`：要等新的 frame 到才知道，layer 的大小先變、scale 後到。VSync 的 tick（第 24 條）帶 `TimeTicks`（系統的單調時鐘，每個 process 讀到的可以比，Chromium 的 `base::TimeTicks`）和間隔，GPU process 收到時換回自己的 `Instant`，Viz 裡用 `Instant` 的地方不改；原型用的牆上的時鐘會被調整，不留。代價：`Resize` 的形狀變了，thread 模式多帶一個不用的值；GPU process 每個 tick 多讀一次時鐘。
31. **內容有沒有真的上螢幕靠人看，其他自動測**（2026-12-20，第 3 階段）：自動的有真視窗的情境用 process 模式跑整套（`test.py scenarios --window --gpu-process`，macOS 上放行；畫圖、改大小、輸入，VSync 沒送到就沒有 frame）、`viz_platform` 的單元測試（沒有 `NSApplication` 的 thread 建得出 context、`Resize` 之後 layer 的大小和 scale、私有 API 的檢查、Browser 那一半掛得上 `CALayerHost`）、VSync 轉送用假的來源測（不要時不送、時間的換算）、新訊息的長度上限和邊界、GPU process 給 Browser 的 fuzzer。情境的截圖是 GPU 畫完讀回來的，不是螢幕上的（thread 模式也是）：`CALayerHost` 有沒有把內容顯示出來（例如忘了 flush，第 29 條）自動測試看不到，每一段做完請人開一次視窗看，看什麼寫在 `progress.md`，缺口記進 `docs/test-gaps.md`。Chromium 怎麼測這個沒有查。不選用螢幕擷取抓視窗的畫面比像素：跑測試的程式要有螢幕錄製的權限、螢幕要亮著、視窗不能被遮住，本機也常跑不了，多一套只有 macOS 用的擷取和比對。代價：之後有人改壞了顯示（內容沒上螢幕）而截圖還對，沒有測試會失敗。這些都不在 CI 上（CI 沒有 macOS），和現在真視窗的情境一樣只在開發機跑。
32. **第 3 階段分兩段**（2026-12-20，第 3 階段）：**3a 交畫面**（視窗的大小和 scale、context 的號碼、`Resize` 帶 scale 的訊息；GPU process 的 presenter 和 Browser 的 `CALayerHost`；私有 API 的檢查；macOS 上放行 `--gpu-process` 開視窗），VSync 先用 GPU process 現有的 60 Hz 計時器（沒有平台視窗的執行現在用的），做完請人開視窗看一次。**3b VSync 轉送和收尾**（Browser 的 display link 的 tick 送給 GPU process、Viz 不要時停；真視窗的情境用 process 模式跑整套；量原型沒量到的；更新 `docs/`；整個階段的檢查）。理由：交畫面和 VSync 各自有測試和 mutation test，分開審核；3a 用計時器就畫得出來。不選不分段：一次審核的改動最大。不選分三段（收尾另一段）：收尾的量小，不像第 2 階段有要拿掉的程式和新的 fuzzer。代價：3a 和 3b 之間 process 模式的視窗用計時器，和螢幕的頻率不同步。
33. **GPU process 一開始就進 sandbox**（2026-12-20，第 4 階段）：進 sandbox 是 GPU process 的 `main` 做的第一件事，在拿通道、建 device 和 `CAContext` 之前；只有 trace 的檔案照 renderer 的做法先打開。和 machopo 的 renderer 一樣；Chromium 在 macOS 上也是（helper 的 `main` 在載入 framework 之前就套用 Browser 編好、經過 `--seatbelt-client` 交給它的 profile，所以在 `GpuMain` 之前；2026-12-20 讀 `content/shell/app/shell_main_mac.cc`、`content/browser/child_process_launcher_helper_mac.cc`、`sandbox/mac/seatbelt_exec.cc`）。不選建好 device 之後才進（Chromium 在 Linux 預設這樣，GL 初始化之後）：省下的只有載入驅動那一刻要的（讀幾個系統的檔、查 IOKit 的登錄），之後每次建 drawable 的 IOSurface、編譯 shader 的服務和 IOAccelerator 本身進了 sandbox 一樣要放行，那些才是 GPU sandbox 主要的攻擊面；第 5 階段若在同一個 process 裡重建 device 也要放行；兩種 child 進 sandbox 的時機也會不一樣。代價：建 device 要的都要放行。效能兩種一樣，進 sandbox 只在啟動時一次。
34. **GPU process 的 profile 從全部禁止開始，放行在這台機器上量到的，寫法照 Chromium；Chromium 為了其他硬體放行的也加上**（2026-12-20，第 4 階段）：讓 GPU process 在 sandbox 裡跑，照系統 log 裡被擋下的一條一條加，每一條對照 Chromium 的 `sandbox/policy/mac/gpu.sb` 和 `common.sb`（2026-12-20 讀的）有沒有放行、寫法照它（IOKit 寫 `IOAccelerator` 這種各家 GPU 都涵蓋的，不寫 M4 的 class）；Chromium 為了這台量不到的硬體放行的（Intel、AMD 和有兩個 GPU 的 Mac 的 IOKit class）照它的寫法加上，註明沒在這台量過。它給虛擬機的那幾條沒加（4b 做的時候改的，2026-12-21）：讀了才知道那是解碼影片（VideoToolbox）和縮放用的，不是 GPU 本身的，machopo 不用；它們的條件 `(system-attribute virtual-device)` 也只有 macOS 26 的 sandbox 編得過，machopo 還要能在舊的 macOS 上進。有視窗和沒有視窗的 GPU process 同一份（Chromium 也是）。renderer 的 profile 也是這樣來的（Chromium 的裡面它要的部分）。不選照抄 Chromium 再拿掉 machopo 沒有的功能：很多條這台用不到、說不出理由。不選只放這台量到的：Intel 的 Mac、AMD 的 GPU、虛擬機上很可能起不來。代價：只在一台 M4、macOS 26 上量過；別的 Mac 上缺了什麼，GPU process 啟動失敗（第 5 階段之前 machopo 照「GPU 畫不了」的路結束）；為其他硬體加上的規則沒有測試守。
35. **GPU process 能讀寫 Metal 自己的 shader 快取**（2026-12-20，第 4 階段）：profile 放行 Metal 放快取的目錄（使用者的快取目錄 `DARWIN_USER_CACHE_DIR` 底下的 `com.apple.metal`、`com.apple.metalfe`、`com.apple.gpuarchiver`，和它們底下 Metal 取的那幾種名字的一般檔案）：照 Chromium 的 `allow-metal-shader-cache-in` 寫，4b 量到這台的 GPU process 只用 `com.apple.metal` 底下的。目錄由 `viz_platform` 用 `confstr(_CS_DARWIN_USER_CACHE_DIR)` 拿，交給 profile 當參數。Chromium 也放行（`common.sb` 的 Metal 快取那幾條，`gpu.sb` 套用，`--disable-metal-shader-cache` 時不放；2026-12-20 讀的），但它是 app bundle，快取在它自己的 bundle id 底下、只放行自己的；machopo 不是 bundle，Metal 把它的快取放在使用者所有不在 bundle 裡的程式共用的那一份。理由：擋掉時 GPU process 每次啟動都重編 Viz 的 shader（量的在 `progress.md` 的第 4 階段），之後 GPU raster、WebGPU、WebGL 的 shader 會多很多，代價跟著變大。不選擋掉：上面的代價。不選只放行讀：GPU process 自己編的寫不回去，只用 process 模式的人一直沒有快取。代價：被攻破的 GPU process 能改寫共用的快取裡其他程式（用 Metal 的命令列工具、PyTorch 的 MPS 這類）的 shader。
36. **GPU process 只拿到 Browser 的環境裡清單上的變數**（2026-12-20，第 4 階段）：用 renderer 的那份允許清單（RFC 0119），加上 Metal 的除錯開關（`MTL_`、`METAL_` 開頭的，例如 `MTL_DEBUG_LAYER`、`MTL_SHADER_VALIDATION`、`MTL_HUD_ENABLED`）；4b 量了 GPU process 讀的（`progress.md` 的第 4b 段），再補上 Apple 的 GPU 驅動和它的 shader 編譯器的（`AGX_`、`AGC_`）和 Core Animation 的（`CA_`）：都是只有 GPU process 讀的調整和除錯開關（2026-12-21）。語系、時區、ICU 那幾個 GPU process 用不到，但不是秘密，同一份清單少維護一份。理由和 renderer 的一樣：使用者環境裡的 token、key、socket 的路徑傳進去就在它的記憶體裡，sandbox 擋不住被攻破的 process 讀自己的記憶體；GPU process 處理 renderer 給的東西（之後還有網頁的 shader），被攻破的機會不比 renderer 低多少。Chromium 在 macOS 上不清空（child 照 Browser 給的環境啟動，有 sandbox 時加 `OS_ACTIVITY_MODE=disable`；RFC 0119 在 2026-11-27 讀的），Windows 上是允許清單。不選照舊給全部：上面的理由。代價：清單要維護；有人要用別的變數調 Metal 或驅動時先加進清單。
37. **不加只關 GPU 的 sandbox 的開關**（2026-12-20，第 4 階段）：別的 Mac 上 profile 少放行了什麼、GPU process 起不來時，暫時繞過用 `--in-process-gpu`（GPU 回到沒有 sandbox 的 Browser，現在的預設），查是不是 sandbox 造成的用 `--no-sandbox`（GPU process 和 renderer 的一起關）；第 5 階段短時間當掉太多次退回 thread 模式，進不了 sandbox 的 GPU process 一啟動就結束，也會走到那裡。Chromium 有 `--disable-gpu-sandbox`（只關 GPU process 的，`content/browser/gpu/gpu_process_host.cc`，2026-12-20 讀的）。不選加上：三條退路已經涵蓋暫時繞過和查原因，多一個開關要傳給 GPU process、寫說明、加測試。代價：用 `--in-process-gpu` 繞過時連 GPU 和 Browser 分開的好處也沒了。
38. **`sunaba` 的 probe 加一種 `iokit CLASS`，GPU process 和 renderer 能碰的 IOKit 有測試守**（2026-12-20，第 4 階段）：probe 進了 sandbox 之後試著打開那個 class 的服務的 user client，印出結果，和現有的試法一樣。machopo 的測試確認 GPU process 打得開它要的、打不開別的（例如 HID 的），renderer 一個都打不開。理由：IOKit 是 GPU 的 sandbox 主要放行的範圍，放寬了（例如整個放行）不會讓任何測試失敗、mutation test 也抓不到；該放行的那一半已經由真的 GPU process 在 sandbox 裡畫出來守著。renderer 現在整個擋掉 IOKit，同樣沒有測試守。不選只靠審查 profile 的文字（記進 `docs/test-gaps.md`）：放寬時沒有測試會失敗。Chromium 怎麼測這個沒有查。代價：`sunaba` 的 repo 要改、跑三個平台的 CI、發一個新版到 crates.io，machopo 跟著升級。
39. **第 4 階段分兩段**（2026-12-20，第 4 階段）：**4a `sunaba` 的 IOKit probe**（在 `sunaba` 的 repo 加 `iokit CLASS`、跑它的測試和三個平台的 CI、發新版；machopo 升級，加 renderer 打不開任何 IOKit 的測試；push `sunaba` 和發版前先問使用者）。**4b GPU process 的 sandbox**（一開始就進、profile 照第 34 條、Metal 的快取、環境的清單、GPU 的 probe 的種類和測試、更新 `docs/`、整個階段的檢查，做完請人開視窗看）。理由：兩個 repo 分開審；4b 的測試用新版的 `sunaba`，先發版的話 machopo 的 commit 不帶指向本地的 `[patch]`（那樣的 `Cargo.lock` 不能 commit）；4a 本身也讓 renderer 的 IOKit 有測試守。不選不分段：一次審的最大，`sunaba` 等 machopo 整個做完才發，中間 machopo 不能 commit。代價：4a 和 4b 之間的 renderer 的測試先用到新版的 `sunaba`，GPU process 還沒有 sandbox。
40. **跑起來之後才不在的 GPU process 重開，啟動就失敗的不重開**（2026-12-21，第 5 階段）：「跑起來」以 GPU process 告訴 Browser 它用哪個 GPU（`VizHostMsg::GpuInfo`，device 建好時送）為界。之後才不在的（通道斷了、當掉或被 kill、送了壞訊息、塞住不讀、device 在原地重建三次都失敗而說 `GpuFailed`），Browser 結束它（還在的話）、立刻重開一個，算一次當掉；之前就失敗的（沒有 adapter、建不了 device、進不了 sandbox、建不了 `CAContext`），不重開，直接退（退到哪裡是下一條）。Browser 自己要它結束的（machopo 結束）不重開、不算。Chromium 也這樣分（2026-12-21 讀 `content/browser/gpu/gpu_process_host.cc`）：當掉時 `OnProcessCrashed` 呼叫 `RecordProcessCrash` 數一次、重新連上時啟動新的；初始化失敗是 `DidFailInitialize`，直接 `FallBackToNextGpuMode`，不靠次數；Browser 的 `ForceShutdown` 是正常結束。理由：啟動就失敗的原因多半每次都一樣（沒有 GPU、別台 Mac 上 sandbox 少放行了什麼），重試沒有用；跑起來之後的失敗（驅動重置、GPU 的記憶體用完、驅動的 bug）重開多半就好了。不選都重開、都算一次：一條路比較簡單，但啟動失敗時白試到上限，每次多花啟動 process 和建 device（約 180 ms）的時間，結果都一樣。不選只重開不正常結束的、壞訊息和塞住照舊結束 machopo：有 bug 或被攻破的 GPU process 送一則壞訊息整個 machopo 就結束，和 renderer 的處理不一致，device 重建不了也是本來就要改成重開的。代價：兩條路都要測；界線之後、第一個 frame 之前的失敗算成跑起來之後的（Firefox 要畫過 10 個 frame、活過 30 秒才算穩定）。
41. **重開照 Chromium 的次數，超過時退回 thread 模式；明確要求 `--gpu-process` 時不退**（2026-12-21，第 5 階段）：最近的當掉數到 3 次就不再重開，每 5 分鐘寬恕一次。超過上限、或啟動就失敗（第 40 條）時，退回 thread 模式：Viz 回到 Browser 的 process 裡，這次執行不再開 GPU process，log 和 stderr 說一次原因；thread 模式也失敗時照現在的路，machopo 結束。使用者明確給了 `--gpu-process` 時不退，照現在的方式結束、說明原因：理由和第 27 條一樣，要求了 process 模式卻悄悄跑成 thread，測試和量測會以為跑的是 process 模式；只有 process 模式是預設時才退。這也是第 37 條預先寫的退路：別台 Mac 上 sandbox 少放行時 machopo 照樣開得起來。Chromium 的桌面版上限 3 次（`GetFallbackCrashLimit`，`recent_crash_count_ >= 3` 時 `FallBackToNextGpuModeDueToCrash`）、每 5 分鐘寬恕一次（`kForgiveGpuCrashMinutes`；只跑合成的模式是 10 分鐘），退的是 GPU 的模式（macOS 上硬體、軟體的 GL、只跑合成），都退完時 Browser `LOG(FATAL)`，桌面版沒有退回在 Browser 的 process 裡（2026-12-21 讀 `content/browser/gpu/gpu_process_host.cc`、`gpu_data_manager_impl_private.cc`）；Firefox 6 次、畫過 10 個 frame 而且活過 30 秒才算穩定，最後退到在 parent 裡跑；WebKit 30 秒內超過 2 次就結束所有 web process，沒有退路。machopo 沒有只跑合成的軟體模式，macOS 上 wgpu 也沒有 CPU 的 adapter，能退的只有 thread 模式。不選超過時結束 machopo：別台 Mac 上 sandbox 少放行時預設的 machopo 開不起來，要自己加 `--in-process-gpu`，和第 37 條不同。不選 Firefox 的規則：沒有比 Chromium 好的理由，數畫過幾個 frame 要多一個計數。代價：macOS 的視窗要能在執行中從遠端的 layer 換回 Browser 自己畫（拿掉 `CALayerHost`，從視窗建 presenter：建 presenter 是現在的程式，換的那一段是新的，要測）；退回之後沒有 sandbox 和 process 分開的好處。
42. **卡住由 GPU process 裡的 watchdog 偵測**（2026-12-21，第 5 階段）：一條 watchdog thread 看著 `CrGpuMain` 和 `VizCompositorThread` 上的每個工作，一個工作超過期限沒做完，GPU process 以「卡住」的結束碼結束自己（實作時挑一個還沒用過的）；Browser 照第 40 條當成跑起來之後才不在的，數一次、重開。期限用 Chromium 各平台的值（macOS 25 秒、Windows 30 秒、Linux 15 秒），計時用不含系統睡眠的時鐘，睡眠時不誤判；只有 process 模式有（thread 模式卡住了也沒有東西能重開）。測試用的觸發和調短的期限在第 47 條和實作時定。Chromium（2026-12-21 讀 `gpu/ipc/service/gpu_watchdog_thread.cc`、`gpu/ipc/common/gpu_watchdog_timeout.h`）：watchdog thread 看著 GPU 的 main thread 的每個工作，macOS 上 25 秒（ASan 50 秒，軟體繪圖和系統睡眠醒來後的那一次乘 2）沒做完就寫一份 dump、以 `RESULT_CODE_HUNG`（2）結束自己，Browser 照當掉處理，`GpuProcessHost` 自己沒有期限；compositor thread 不在這個 watchdog 裡（另一份看 compositor 的只給 Android 的 DrDC thread），由 `base::HangWatcher` 看，它只留 dump、不結束 process。這條原本寫 Chromium 兩條都看，5b 開始時重讀才發現不對（2026-12-21）；使用者確認照樣兩條都看：`VizCompositorThread` 卡住多半是 Viz 自己的 bug（聚合、排程、授權的檢查），畫面一樣停住，重開會把狀態重送、一樣救得回來，machopo 也沒有 dump 可以留。Firefox 啟動和回答各 10 秒的期限；WebKit 的 client 等 15 秒沒回答就請 UI process 結束 GPU process。不選 Browser 這一側用心跳設期限：一直有訊息，要穿過 Viz 的每一條 thread 才看得到它們卡住，Chromium 沒有這樣做。不選兩個都做：多抓到的只有整個 process 停住（連 watchdog 也不動，例如被 SIGSTOP），很少見。不選這一階段不做：驅動卡住時整個 machopo 的畫面一直停住。代價：多一條 thread；每個工作開始、結束各寫一次 atomic（奈秒級）；要能讓它卡住來測。
43. **重開之後在送端裡面換往哪裡送，拿著它的人不用換**（2026-12-21，第 5 階段；第 5 條留下的）：`VizSender` 的 API 不變，每一份複製共用一個「現在往哪裡送」的位置（`Arc` 裡的 `RwLock`），`GpuHost` 重開 GPU process 或退回 thread 模式（第 41 條）時只改那一個位置；拿著它的人（每個分頁的 `WebContents`、每個 renderer 的 `GrantedSinks` 和 IO thread 上的 `ChannelHost`、shared worker、`BrowserWindow`、`BrowserView`、`VizVSyncMac` thread 上轉送 VSync 的那一段）照舊。舊的不在、新的還沒接上時送的丟掉，要重建的狀態由下一條記著的那一份補。Chromium 一樣（2026-12-21 讀 `components/viz/host/host_frame_sink_manager.cc`、`content/browser/compositor/viz_process_transport_factory.cc`）：Browser 的 `HostFrameSinkManager` 一直活著，GPU process 不在時（`OnConnectionLost`）只把裡面的 mojo remote 換掉（`BindAndSetManager`）。理由：拿著它的人分散在三種 thread 上，退回 thread 模式時連送的方式（通道或佇列）都變，在一個地方換不會漏。不選重開時發新的給每個人：要改的地方多，之後新加拿著它的人時容易漏，漏掉的一直往不在的通道送、訊息悄悄不見；Chromium 沒有這樣做。不選只有 `GpuHost` 拿著、每次去問它：IO thread 和 VSync 的 thread 上的人問不到，最後還是要共用一份。代價：每送一則多一次沒有人搶的讀鎖（估計幾十奈秒，沒量，實作時量；每秒幾百則以下），是要寫明理由的執行時的鎖；不加 `arc-swap` 這類依賴。
44. **重開之後由記著狀態的人各自重送，在 UI thread 上照順序一次做完**（2026-12-21，第 5 階段）：`GpuHost` 用現在的輸出大小送 `VizInit`；`BrowserWindow` 重送 UI 的 sink 和 display 的狀態；每個 `WebContents` 重送它的 sink 和 hierarchy；每個 renderer process 的 `GrantedSinks` 重送授權（號碼從 0 重數）；最後才給 renderer 新的通道（下一條）。中間沒有新的登記插進來（都在 UI thread 上）。第 41 條退回 thread 模式時走同一條路，送給 thread 的 Viz。用一個測試守：重開前後 Viz 裡的登記一樣。Chromium 是混合的（2026-12-21 讀 `components/viz/host/host_frame_sink_manager.cc`）：sink 和 hierarchy 集中在 `HostFrameSinkManager` 的 `frame_sink_data_map_`，重新連上時一次重送（`RegisterAfterConnectionLoss`，後來陸續加了除錯的名字、節流和 frame 的 callback），每個 renderer 的 frame sink 由它自己再向 Browser 要一次。理由：狀態本來就由送它的人記著（`GrantedSinks` 記每個 local root 的 sink 和每個 sink 能嵌入誰，正是做出授權的改動用的），不用在 Browser 再寫一份 Viz 的授權的邏輯。不選全部集中在 Browser 的一份記錄：授權的整理（給、嵌入、撤銷、退休和號碼）等於在 Browser 再寫一份 Viz 的 `SinkGrants`，記在好幾個 thread 送的地方要加鎖；好處是看每一種訊息的 `match` 可以不寫「其他」，新加一種訊息時編譯器提醒要不要記。不選照 Chromium 混合（sink 和 hierarchy 集中、授權各自重送）：兩種做法並存，集中的那一份在 thread 模式下現在沒有，提醒也只涵蓋一半。代價：之後新加一種要 Viz 記著的東西（新的會畫的視窗、GPU process 裡的 canvas 或 WebGPU、給 sink 的新設定），加的人要記得寫重送，編譯器不提醒；測試只抓得到它有用到的。
45. **重開之後 Browser 把新的通道推給每個 renderer**（2026-12-21，第 5 階段）：照第 44 條的順序，授權重送完，Browser 用現在就有的 `FromBrowser::Channel` 送每個 renderer process 一條新的通道。renderer 的通道斷了時進入「等新的」，這段期間送 Viz 的丟掉（引用的是舊 process 的圖片），新的來了就打開、號碼從 0 重數，compositor 走現有的 `ContextLost`（`did_lose_layer_tree_frame_sink`：重做 shared image、送一個完整的 frame）。第 41 條退回 thread 模式時改送一則新的訊息「之後經過 Browser 送」：renderer 換成經過 Browser 的那條送，Browser 的 `ChannelHost` 改成轉送，compositor 一樣走 `ContextLost`。Chromium 是 renderer 自己要（2026-12-21 讀 `content/renderer/render_thread_impl.cc`、`third_party/blink/renderer/platform/widget/widget_base.cc`、`cc/trees/layer_tree_host.cc` 一帶）：frame sink 斷了 `RequestNewLayerTreeFrameSink`，還沒有 GPU 通道時拿到空的「等一下再試」，沒有次數上限。理由：沒有重試的迴圈；先有授權才有通道的順序由 Browser 保證；和啟動時一樣的做法多做一次。不選 renderer 自己要：多一種請求和一個重試的迴圈，Browser 要處理重開還沒好時來的請求（排隊或拒絕），renderer 可能在授權重送完之前拿到通道，順序要另外對齊。不選重開時結束所有 renderer、重新載入：每個分頁像當掉一樣，表單、捲動位置、script 的狀態都不見，Chromium 和 Firefox 都不這樣（WebKit 只在超過次數時結束所有 web process）。代價：renderer 的通道要能從「結束」回到「打開」；換成經過 Browser 送是新的一段，要測。
46. **Browser 自己這一側照前幾條接回去**（2026-12-21，第 5 階段）：(1) Browser 的 UI：照第 44 條重送完，Browser 自己告訴 UI 的 compositor `ContextLost`（和第 45 條的 renderer 一樣），不等新的 Viz 說：新的 Viz 沒有舊的狀態，不知道要說。(2) macOS 的視窗：新的 GPU process 送來新的 `CAContext` 號碼時 `RemoteLayerHost::show` 換過去（現在就能換）；舊的 context 隨舊的 process 消失，空檔裡（啟動 process 加建 device，約 180 ms 起）視窗顯示背景色。不留最後一個 frame：圖在 GPU process 的記憶體裡，Browser 要留得每個 frame 讀回來一份。Chromium 在 macOS 上這段空檔顯示什麼沒有查證。(3) VSync 的轉送：第 43 條之後自動送到新的 GPU process；空檔裡送的要回「暫時沒有」，不回 `Gone`（回 `Gone` 轉送就永遠停了），只有退回 thread 模式時才停，由 thread 的 Viz 自己收 VSync。(4) 等著的截圖（`request_copy_of_output`：DevTools、automation 要的）：舊的 GPU process 不在時回答「沒有」（`viz_gone` 現在就這樣），呼叫的人照處理失敗的方式；不在新的 process 上再要一次。Chromium 的 copy request 沒有回答就被丟掉時也給空的結果，實作時讀原始碼確認。(5) `GpuInfo` 和 `SystemInfo.getProcessInfo` 換成新的 GPU 和 pid。(6) 重開不擋 UI thread：啟動新的 process 後馬上照第 44 條重送，訊息在通道裡等它讀，和現在啟動時一樣。
47. **除錯的網址照 Chromium 的名字**（2026-12-21，第 5 階段）：`about:gpucrash` 改成讓 GPU process 當掉（以 abort 結束；thread 模式下沒有 GPU process，log 一行、不做事：讓 Browser 自己當掉更糟）；現在的 device lost 改叫 `about:gpulost`，兩種模式照舊；加 `about:gpuhang`，讓 `CrGpuMain` 卡住、由 watchdog（第 42 條）結束（只在 process 模式，thread 模式卡住了沒有東西能救），測試另外用一個開關把期限調短。Chromium（2026-12-21 讀 `content/browser/renderer_host/debug_urls.cc` 一帶）：`chrome://gpucrash` 是 `gpu_service()->Crash()`、`chrome://gpuhang` 是 `Hang()`、`chrome://gpuclean` 關掉所有的 GPU 通道，沒有讓 device lost 的網址。不選保留 `about:gpucrash` 是 device lost、另外加兩個：同一個名字在 machopo 和 Chromium 做的事不一樣，對照 Chromium 的程式和文件時容易混。不選只加結束 process 的、watchdog 用測試專用的方法：手動確認 watchdog 時沒有網址可用。代價：改情境 `gpu-crash.txt`、`browser` 的兩個整合測試和十來個檔案的註解與文件（已完成的 RFC 照規則不動）。
48. **macOS 上開視窗和沒有平台視窗的預設都換成 process 模式，找不到私有 API 時預設的退回 thread 模式**（2026-12-21，第 5 階段；第 27 條留下的）：Linux 和 Windows 照舊是 thread 模式（它們的視窗和 sandbox 還沒做）。找不到私有 API 時，預設的照第 41 條一開始就用 thread 模式、log 和 stderr 說一次；明確給了 `--gpu-process` 的照第 27 條以 2 結束。`--in-process-gpu` 選回 thread 模式，`--single-process` 照舊也是。換預設放在第 5 階段最後一段，重開做好之後。Chromium 在 macOS 上 GPU 一律在自己的 process，只有 `--in-process-gpu` 或 `--single-process` 在 Browser 的 process 裡；私有 API 不在時退回把 IOSurface 交給 Browser（第 25 條沒選的那一條）。Firefox 和 WebKit 在 macOS 上的預設沒有查證。不選只換開視窗的：測試跑的模式和使用者用的不一樣，第 5 階段的重開在情境裡只有 `--gpu-process` 那一輪測得到。不選這份 RFC 不換、等 Linux 和 Windows：要改分階段的計畫，第 41 條為預設寫的退路在使用者那裡一直用不到。代價：macOS 上經過 shell 執行檔跑的情境、WPT、reftest、wdspec 變成 process 模式，要重跑一輪對結果；啟動多了開 GPU process 的時間（實作時量）；`bench.py` 在 macOS 上的基準改變，要重新量、記下來（量哪些見第 57 條）。在測試的 process 內開 browser 的 `cargo test` 照第 7 條仍是 thread 模式。
49. **`test.py` 預設明確用 process 模式，thread 模式由 `cargo test` 和 `--in-process-gpu` 守**（2026-12-21，第 5 階段）：`test.py` 沒指定模式時，凡是那種跑法做得到的都用 process 模式（沒有平台視窗的每個平台都可以；`--window` 現在只有 macOS，Linux 和 Windows 等它們的階段），而且明確設（`MACHOPO_GPU_PROCESS=1`），不靠 machopo 的預設：第 41 條的退路不作用，GPU process 壞了測試失敗，不會悄悄跑成 thread 模式。CI 每天在 Linux 上跑的情境、reftest、wdspec 因此是 process 模式（沒有 sandbox，CI 用不到），不多開 job。thread 模式由每次 push 的 `cargo test`（在測試的 process 內開 browser 的照第 7 條是 thread 模式）、`test.py --in-process-gpu` 和 nightly 手動開始時新加的選項守；它在 Linux 和 Windows 開視窗、`--single-process`、退路時都還會用到。machopo 本身在 Linux 和 Windows 的預設不換（第 48 條）：視窗還放不了 GPU process 畫的、GPU process 沒有 sandbox，只換沒有視窗的就是第 48 條沒選的那種不一致。時間：第 2 階段在這台 Mac 上量過 process 模式不比較慢（`progress.md`）；Linux 的 lavapipe 上沒量。不選每天多跑一輪 process 模式的情境、其他照舊：CI 主要守的還是使用者在 macOS 上不用的模式，還多一個 job。不選全部都跑兩種模式：三個 job 的時間都加倍，多抓到的主要是序列化的差異，情境那一輪就測得到。不選不加：CI 每天守的模式和 macOS 的使用者用的不一樣，退步要等有人在本機跑才發現。這條沒有對照 Chromium：它每個平台只有一種預設。代價：`test.py boundary` 只算 Browser 的記憶體，process 模式下 Viz 的不在裡面，有幾個情境的預期要改（第 2 階段看到 `render-passes` 非預期的通過；不在 CI 上）；Linux 和 Windows 的開發者在本機跑的測試也換成 process 模式。
50. **第 5 階段分四段：5a 重開、5b 卡住、5c 退回 thread 模式、5d 換預設**（2026-12-21，第 5 階段）：重開是核心，先做；watchdog 結束的 process 要靠重開接回來，放在重開之後；退路要先有計數；換預設要前面都好了才安全。5a 照樣數次數，到了上限先照現在結束 machopo，5c 才換成退回 thread 模式。每段做完停下來審核。不選 watchdog 併進 5a 的三段：5a 本來就最大（`protocol` 的 `VizSender`、Browser 的重送、renderer 的通道、`GpuHost` 的重開和計數、macOS 的視窗換 context），再加更難審。不選重開、卡住、退路一段，換預設一段：第一段太大，中間沒有停下來審核的點。代價：四次審核和 commit。
51. **重開時照現在的狀態重送授權，還在路上的撤銷讓較舊 epoch 的 frame 丟掉、不當壞訊息**（2026-12-21，5a）：新的授權 `SinkGrant::Restored { parent, epoch }` 告訴新的 Viz 每個 parent 現在的 epoch（不然新的 Viz 從 0 數，renderer 帶著較大 epoch 的 frame 會被拒）；epoch 比它舊的 frame 嵌了 Viz 認不得的東西時整個丟掉，不畫也不結束 renderer，epoch 是新的照舊嚴格。丟掉不放寬安全（不畫），renderer 聽到那個撤銷後一定再畫一個 frame，它也不等 Viz 回覆 frame 收到了沒，不會卡住。還沒確認的 local root 退休（`Retire`）Browser 照它收到的 `AckFrameLifecycleEpoch` 記著，重開時連同 `Own` 一起重送（這件 Browser 看得到，記得準）。照推的兩件：(1) GPU process 的通道對 Browser 最多說一次「GPU 失敗」，而且是那條通道的最後一則，之後的都丟掉：UI thread 收到它時舊通道的訊息都處理完了，新的 process 在那之後才啟動，訊息不用編號；(2) 每個 renderer 先讓新的 GPU process 認得它的通道、再重送它的授權、最後送 renderer 新的通道，號碼放在 `FromBrowser::Channel` 裡（GPU process 只替接上通道的 renderer 數授權；號碼分開送會被新通道的重設清掉，或晚到讓 renderer 在授權到齊前送出 frame）。不選 Browser 記住每個 parent 最近的撤銷、照原樣重送：Browser 收不到 renderer 聽到了的通知，只能照 Viz 的上限每個 parent 留 65,536 筆（最糟約 2 MiB），iframe 常換的頁面一直累積。不選接受這個競爭：撞上時分頁變 sad tab，A 多一點程式就能避免。這條沒有 Chromium 可以對照：它的 Viz 沒有授權和 epoch，嵌入只看不可猜的 token，重開時只重新登記 sink 和 hierarchy。代價：多一種授權、Viz 多一個判斷，`FromBrowser::Channel` 多一個欄位，Browser 多記還沒確認的退休。
52. **watchdog 的時間照 Chromium 算**（2026-12-21，5b）：watchdog thread 每一個期限醒一次，看著的 thread 正在一個工作裡、而且和上一次醒來時是同一個（進出工作的計數沒變、是奇數），就算卡住，所以卡住的工作在一個到兩個期限之間被結束；醒來的時間比該醒的晚了 5 秒以上（watchdog 自己沒被排到：機器太忙，或 process 被 debugger 停住）時這一次不算；系統睡眠醒來後的那一次期限乘 2（驅動剛醒可能慢）。看睡過沒有不接系統的通知：`Instant` 在 macOS 上不算睡眠的時間（`CLOCK_UPTIME_RAW`），`ipc::TimeTicks` 算（`CLOCK_MONOTONIC`），兩個經過的時間差得多就是睡過（Linux 的 `CLOCK_MONOTONIC` 不算睡眠，到 Linux 的階段用 `CLOCK_BOOTTIME`；Windows 的 `Instant` 算睡眠，另外處理）。Chromium（2026-12-21 讀 `gpu_watchdog_thread.cc` 的 `OnWatchdogTimeout`、`SlowWatchdogThread`、`OnResume`）一樣：每 `watchdog_timeout_` 檢查一次、計數沒變而且是奇數才結束，晚了 `kUnreasonableTimeoutDelay`（5 秒）的不算，`OnResume` 之後乘 `kRestartFactor`（2）；Windows 另外在那條 thread 還拿得到 CPU 時多等最多 3 輪（`WatchedThreadNeedsMoreThreadTime`），到 Windows 的階段再看。不選準確的期限（每四分之一個期限檢查、超過期限就結束）：數字和意思一致，但 Chromium 的 25 秒是照一到兩個期限調出來的，等於嚴了將近一倍，醒的次數多 4 倍。不選不做睡醒後乘 2：少一點程式，驅動醒來後慢超過一個期限時被誤殺。代價：macOS 上說的 25 秒實際上是 25 到 50 秒；每個期限醒一次。
53. **watchdog 每種 build 都開，加兩個照 Chromium 命名的開關**（2026-12-21，5b）：debug build、release 和 headless 都開；`--gpu-watchdog-timeout-seconds=N` 改期限（測試用 2 秒，手動試 `about:gpuhang` 也不用等半分鐘），`--disable-gpu-watchdog` 關掉（用 debugger 一步一步跟 GPU process 時）；Browser 把它們加到 GPU process 的命令列，和 Chromium 的 `GpuProcessHost` 複製一串開關給 GPU process 一樣。debugger 停住整個 process 的情況已經由第 52 條「晚了 5 秒以上不算」擋住，只有單步走得比一個期限久才要關。Chromium（2026-12-21 讀 `gpu_init.cc`）：debug build（`#ifndef NDEBUG`）和 `--headless` 時不建 watchdog，`gpu_preferences` 的 `disable_gpu_watchdog` 關掉它（這次沒讀到哪個開關設它），`--gpu-watchdog-timeout-seconds` 改期限，Windows 上有 debugger 時到了期限也不結束。不選照 Chromium 在 debug build 和 headless 不開：machopo 的測試、情境和平常的 `cargo run` 都是 debug build，自動測試是 headless，watchdog 只有帶開關時才看得到，平常 `about:gpuhang` 一直卡著。不選只加改期限的開關：要關掉得給一個很長的期限，繞一下。代價：debug build 裡超過一個期限的工作也會被結束（現在沒有接近的）；兩個開關要接到 GPU process。測試的部分在 5b 做的時候改過（2026-12-21，使用者確認）：原本打算在 `browser` 的整合測試裡用短期限測卡住，但 cargo 的 `target/debug/deps` 大了之後（那時約 60 萬個檔案），在那裡的測試 binary 第一次列出 GPU 要 3 到 27 秒（同一個 binary 在空的目錄 0.03 到 0.9 秒，machopo 執行檔約 10 ms），短期限在建 device 時就把 GPU process 結束了，預設的 25 秒也可能不夠。所以測試 binary 自己起的 GPU process 不開 watchdog，端到端的卡住改由 `shell` 的 automation pipe 測試用 machopo 執行檔加 `--gpu-watchdog-timeout-seconds=2` 測；watchdog 本身和 Viz 的兩條 thread 怎麼進出工作，由 `viz` 的單元測試測。不選把期限拉長留在 `browser`：一個測試要多等一兩分鐘，`deps` 再長大還是會失敗。
54. **退回 thread 模式時，已經在跑的 renderer process 改走 Browser，換完就是一般的 thread 模式**（2026-12-21，5c）：Browser 告訴每個有直連通道的 renderer 之後經過 Browser 送（一則新的訊息）；renderer 的 `VizChannel` 除了「還沒來、開著、沒了」再多一種「經過 Browser」，之後給 sink 的訊息包成 `ToSink` 從控制通道送，ack 也走 Browser。Browser 的 IO thread 對那個 renderer 改成照 thread 模式收（不再把控制通道上的 frame 當壞訊息），給它 tile 的 region，授權不再編號；授權照第 44 條重送給 Browser 裡的 Viz，在告訴 renderer 之前，所以 renderer 之後送的一定在授權之後到。renderer 照 5a 失去 context、全部重畫，process 不換，頁面的狀態都在；之後才啟動的 renderer 照 thread 模式啟動（`VizSender` 是 Viz 的佇列）。Chromium 的 renderer 一律經過 GPU channel 跟 GPU service 說話，`--in-process-gpu` 時那條 channel 的另一端在 Browser 裡，GPU 換了地方時 renderer 重新建 channel、不知道另一端在哪；Firefox 退回 parent 時替 content process 重新建指向 parent 的 compositor 的 endpoint（這兩點這次沒讀原始碼查證）。machopo 的 thread 模式本來就是 renderer 經過 Browser（RFC 0247），所以換到它。不選 Browser 接 renderer 的直連通道（Chromium 和 Firefox 的樣子）：renderer 不用改，但多出第三種跑法（Viz 在 Browser、renderer 有自己的通道）要一直測，之後啟動的 renderer 也要走它，GPU process 接 renderer 通道的程式要拆成兩邊都能用。不選結束 renderer、分頁重新載入：程式最少，但頁面的狀態全丟，Chromium 退回時也不動 renderer。代價：renderer 和 Browser 的 IO thread 各多一段執行中換路的程式，要測換的那一刻（換之前送到不在的 GPU process 的照 5a 丟掉，全部重畫補回來）。
55. **退路在 5c 用函式庫這一層測，macOS 的視窗換回 Browser 自己畫的那段到 5d 換了預設之後用真視窗的情境測**（2026-12-21，5c）：退路只在 process 模式是預設時作用（第 41 條），5d 之前預設是 thread 模式，machopo 執行檔走不到；5d 之後 `test.py` 又明確設 process 模式（第 49 條）。所以 5c 由自己建 GPU process 的 launcher 的測試給一個可以退的：`browser` 的 `GpuHost` 配真的 GPU process（超過次數、一啟動就失敗）、renderer 換路，沒有平台視窗的 harness。5d 加一個真視窗的 `gpu-fallback` 情境（GPU process 當掉 3 次，視窗還在畫），harness 加「這個情境用平台的預設、不明確設模式」的寫法。不選 5c 和 5d 對調：要改第 50 條的順序，換預設之後的全面重跑在退路做好之前，退路做完還要再跑和它有關的。不選加一個讓 machopo 把 process 模式當預設的測試用開關（例如 `MACHOPO_GPU_PROCESS_BY_DEFAULT`）：5c 就能在真視窗測、之後也能在 Linux 和 Windows 沒有視窗的跑法上測退路，但多一個 Chromium 沒有、只為測試存在的開關要一直維護。代價：5c 寫的視窗那段在 5c 審核時只有審查，到 5d 才跑到。
56. **最後每個平台的預設都是 GPU process：machopo 的預設照平台的階段換，執行 machopo 執行檔的測試和量測現在就明確用 process 模式**（2026-12-21，5d；改了第 7 條）：(1) machopo 的預設照第 48 條，macOS 在 5d 換，Linux 和 Windows 在各自的階段做完時換（視窗放得下 GPU process 畫的、GPU process 有 sandbox 之後）；換了之後 thread 模式只剩 `--in-process-gpu`、`--single-process` 和退路（第 41 條）。(2) 執行 machopo 執行檔的：`test.py` 的情境、WPT、reftest、wdspec（第 49 條）、`cargo test` 裡直接執行它的測試（`shell` 的 `automation_pipe`、`webdriver` 這些，開 browser 的一百多個）和 `bench.py`，每個平台都明確用 process 模式（`--gpu-process` 或 `MACHOPO_GPU_PROCESS=1`），不靠預設：沒有平台視窗時 GPU process 在每個平台都跑得起來，明確設了退路也不會蓋掉 GPU process 壞掉。測 thread 模式的明確給 `--in-process-gpu`，自己給了模式的照舊；真視窗的在 Linux 和 Windows 等它們的階段。(3) 在測試的 process 內開 browser 的：`shell` 的 windowless `BrowserWindow` 測試接真的 Viz，預設改用 machopo 執行檔當 GPU process（5c 的退路測試的做法；在 `deps` 裡的測試 binary 第一次找 GPU 慢，machopo 執行檔不在那裡），測 thread 模式的明確選；`browser` 的測試用假的 Viz，沒有 Viz 在哪裡的問題；`shell::headless` 在測試的 process 裡同步驅動 `Display`、用虛擬的 `BeginFrame`，維持在 process 內：換成 GPU process 要讓虛擬的 `BeginFrame` 和讀回都跨 process，同樣的畫面已經由 `test.py` 的 reftest 和 WPT 用 process 模式守。thread 模式由維持在 process 內的測試、`gpu_host` 的退路測試和 `test.py --in-process-gpu`（nightly 的選項，第 49 條）守。Chromium 的單元測試在同一個 process 裡配假的；browser test 和 web test（content_shell）用完整的多 process 結構，GPU process 用軟體的 GL（這次沒有讀原始碼查證）；`--in-process-gpu` 一直是支援的設定。不選照平台的預設：同一個測試在不同平台跑不同模式，macOS 上退路會蓋掉 GPU process 壞掉。不選明確用 thread（原本第 7 條的樣子）：使用者用的模式只有 `test.py` 守，每次 push 的 CI 都沒有。不選 `shell::headless` 也換：工作大，換到的 `test.py` 已經守了。代價：每次 push 的 CI（Linux，lavapipe、沒有 sandbox）多開一百多個 GPU process，多慢做完時量；windowless 的測試每個多一個 process；透過 machopo 執行檔的 thread 模式只剩明確給 `--in-process-gpu` 的守。
57. **5d 只量和 GPU 在哪裡直接有關的兩個 benchmark，thread 和 process 模式各一輪**（2026-12-21，5d；第 48 條說要重量的）：`bench.py ipc` 的兩個 canvas 的 case（`canvases-shown-small`、`canvas-one-to-one`：每個畫面幾 ms 和整個瀏覽器所有 process 的 CPU 時間，tile 送去 GPU process 的那條路）和 `bench.py raster --window`（捲動、改視窗大小時的 frame），數字照 `docs/benchmarks.md` 的規則記在 Speedometer 量測工具那份 RFC 的 `progress.md`。Speedometer 和 Blink 的 perf tests 不量：量的是 renderer 裡的 JS 和 DOM，GPU 在哪裡影響很小，照規則要求時才跑。和 Chrome 比時 machopo 用 process 模式比較公平（Chrome 一直用 GPU process）。不選都不量：預設換了之後沒有新的基準可以對照，2c 和 3b 只量了情境、reftest、WPT 的時間和改大小時的 CPU 與 GPU 用量。不選連 Speedometer 和 Blink 的 perf tests 都量：好幾個小時，多量到的和這份 RFC 關係小。代價：約半個小時，`raster --window` 在螢幕上開視窗；`docs/benchmarks.md` 說平常不量、RFC 的測試計畫不排量測，這次例外，是使用者決定的。
58. **X11 不做**（2026-12-21，第 6 階段開始時）：machopo 不打算支援 X11，Linux 的階段只做 Wayland 的視窗；X11 的視窗（含 XWayland）沒有 GPU process 的交畫面、VSync，sandbox 也不為 X server 的連線放行。不選照原本打算的做（GPU process 自己連 X server、拿 Browser 給的視窗編號建 surface，Chromium 和 Firefox 的做法）：多一條交畫面的路、sandbox 多一條要放行的連線、多一種要測的視窗，給一個不打算支援的平台。代價：Linux 的預設換成 GPU process 之後，X11 的視窗怎麼辦要在換預設的那一段定（「待決定」）。
59. **Wayland 的交畫面走 A：GPU process 畫進 dmabuf，fd 交給 Browser，Browser 做成 `wl_buffer`、attach 到放內容的 subsurface**（2026-12-21，6b；確認了「畫面交給視窗」的表寫的）：只有 Browser 連 compositor。Chromium、Firefox、WebKit 都是這條路（`details.md` 的「Wayland 的交畫面」，讀的）。不選 Browser 當巢狀的 compositor（GPU process 照現在用 wgpu 的 surface、不用 wgpu-hal）：Browser 要實作 Wayland 的 server 那一側，等於把整套協定的解析放進收不可信輸入的 Browser；WebKit 以前這樣做，換掉了。不選讀回共享記憶體：每個 frame 讀回和上傳各一次，視窗多大就多少像素，只適合當退路。GPU process 自己連 compositor 做不到（subsurface 只能建在同一條連線的 surface 上）。代價：要 wgpu-hal 的 `unsafe`，buffer 的輪替自己管；三家畫的都是 GL，Vulkan 畫進 dmabuf 再交給另一個 process 沒有先例可以照抄，wgpu-hal 30.0.1 只有匯入、沒有匯出和 fence，所以先做原型；`ipc` 要做 child 往 host 交 fd（6c）。

60. **dmabuf 由 Vulkan 配置後匯出**（2026-12-21，6b；`details.md` 的「Wayland 的交畫面」最後一張表）：GPU process 在 wgpu 的 device 上用 ash 建帶 modifier 清單的 image、配置可以匯出的記憶體、匯出 fd，查出選到的 modifier 和每個 plane 的 offset、stride，再包成 wgpu 的 texture；`unsafe` 放在 `viz_platform`，`ash` 用 wgpu-hal 已經在用的那一版。理由：只有一個 device，不多一個系統的函式庫，GPU process 的 sandbox 只要放行 Vulkan 驅動要的；這台的 RADV 每個 compositor 收的 modifier 都能匯出（帶 DCC、多個 plane 的也可以），llvmpipe 也匯得出 LINEAR 的。對應的 GL 的做法是 Firefox 和 WebKit 的 EGL 匯出。不選 GBM 配置、Vulkan 匯入（三家主要的配置方法；匯入是 wgpu-hal 現成的）：多一個 device 和 libgbm（它的 backend 再載入 Mesa 的 GL 那一側的驅動），wgpu-hal 的匯入只收一個 plane、用不到 DCC，llvmpipe 沒有 DRM 的 device 配置不了。代價：自己寫的 `unsafe` 比較多，Vulkan 這樣做沒有哪一家可以照抄；原型發現匯出的 buffer 有問題時再試 GBM。

61. **6b 的原型照第 23 條做，fd 先用 `pidfd_getfd` 拿**（2026-12-21，6b）：在從 `0250` 開的本地 branch（`0250-prototype-wayland`）上改 GPU process 的 presenter 和 Browser 的視窗；答完之後 diff 存成 `prototype/wayland.patch`，結果寫進 `prototype/README.md` 的新一節和 `details.md`，branch 刪掉；程式不照規則，正式做時重寫。理由和第 23 條一樣：改大小可以拿同一頁和 thread 模式比（thread 模式在 Wayland 上用的就是同一個 subsurface），`prototype/` 裡量改大小和 CPU 的兩個腳本照用。原型裡 GPU process 在訊息裡寫 fd 的號碼，Browser 用 `pidfd_getfd` 從 child 拿過來（Browser 是 parent，這台的 `ptrace_scope` 是 0）；`ipc` 的 child 往 host 交 fd 是 6c 的事，原型不先做。不選在 RFC 的資料夾另寫一個小程式：wgpu、Wayland 的視窗和兩個 process 都要另寫，也只能和它自己比。

62. **原型回答 `details.md` 的「Wayland 的交畫面」列的七題，畫完到 compositor 讀之間先讓 GPU process 等畫完、再試 sync_file**（2026-12-21，6b）：先做的那種，送 frame 之前 `CrGpuMain` 等 wgpu 的那次 submit 做完（Firefox 沒有 fence 的 extension 時、Chromium 在 Browser 不支援 fence 時這樣做）：簡單、不管 compositor 都對，其他幾題先在它上面答。接著試 sync_file：讓 wgpu 畫 frame 的那次 submit 也 signal 一個能匯出的 semaphore，匯出 sync_file，用 `DMA_BUF_IOCTL_IMPORT_SYNC_FILE` 掛到 dmabuf 上（Chromium 的預設）；量兩種差多少再定正式做哪一種。原本打算在同一個 queue 上多送一個空的 submit 來 signal、sync_file 跟著 frame 送給 Browser 做 ioctl；做原型時改了兩處：wgpu-hal 的 `Queue::add_signal_semaphore` 讓 wgpu 自己的 submit 也 signal 我們的 semaphore，不用多一個 submit；fence 掛在 dmabuf 這個物件上、哪個 process 的 fd 都一樣，GPU process 對自己的 fd 做 ioctl，frame 的訊息就不用帶 fd（正式做時誰做在 6d 定）。不選不等：Vulkan 不保證匯出的記憶體有隱含的同步（Chromium 的註解：「Vulkan does not support implicit sync」）。不先試 `wp_linux_drm_syncobj`：Browser 要另外打開 DRM 的 device 做 syncobj 的 ioctl，`IMPORT_SYNC_FILE` 不用。原型裡的其他做法照 Chromium 和 WebKit：3 個 buffer，fd 每個 buffer 交一次、之後 frame 只說號碼，Browser 收到 `wl_buffer.release` 再告訴 GPU process；Browser 把 compositor 給的格式和 modifier 的表送給 GPU process；VSync 照第 24 條由 Browser 每個 tick 轉送。

63. **GPU process 經過 `ipc` 交 fd 給 Browser：`Config` 多一種「child 可以附 `PlatformHandle`」的權限，和「能附 handle、建 region」分開**（2026-12-21，6c；`details.md` 的「child 往 host 交 fd」）：child 那一端有它時只能附一種 handle：值型別 `ipc::platform_handle::PlatformHandle`（Chromium 的 `mojo::PlatformHandle`），只能轉交、沒有讀它的方法（不建 region，不交 `ReadOnlyFile` 和通道的一端，照樣送 getter）；host 那一端要明確說對方可以，沒說的照現在當成壞訊息，說了的收到值說是 `ReadOnlyFile`、通道的一端或帶 region 的核心訊息（`Granted`、`RingGranted`、`LaneGranted`）也是壞訊息。做的時候改的（2026-12-21）：原本寫「只能附檔案」，但 `ReadOnlyFile` 收到就能 map，它安全是因為送的一方是可信的、不寫也不截短那個檔案（`crates/ipc/soundness.md` 的 K11），child 給的可以在 Browser 讀的時候被截短（SIGBUS）；核心訊息帶的 region 原本也是靠「child 附不了 handle」擋的。收到的照樣是 kernel 搬進來的（`SCM_RIGHTS`），`ipc` 不看是哪種檔案，由用它的那一層驗（6d 驗是不是 dmabuf）。這是 RFC 0246 第 2 條留下的「`Config` 把能附 handle 和建 region 分開」。Chromium、Firefox、WebKit 在 Linux 上都讓 child 經過 IPC 的 socket 交 fd（`SCM_RIGHTS`），但沒有每條通道各自的權限：這裡比它們嚴，預設照舊什麼都不能交。不選照原型用 `pidfd_getfd`：要通過 ptrace 的權限檢查（Yama 是 2、3，GPU process 不是 dumpable，或 LSM 擋下時拿不到），號碼可能在 Browser 拿之前被 GPU process 關掉、換成別的檔案，只有 Linux 有。不選另開一條只交 fd 的 socket：訊息和 fd 的先後要自己對，`SCM_RIGHTS` 的程式和 `soundness.md` 的論證要多一份。代價：`ipc` 的 core 多一種權限，`soundness.md` 的 G3、I4 和「信任誰」要改，Browser 第一次從 child 收到 handle。

64. **child 交檔案給 host 只開 Linux**（2026-12-21，6c）：macOS 和 Windows 上同樣的 `Config` 交不過去（child 那一端附不上，host 那一端照現在當成壞訊息），`ipc` 的 README 寫明；這兩個平台的測試確認交不過去。理由：只有 Linux 的交畫面（6d）要它，也只有 Linux 能在做的機器上驗。不選連 macOS 一起開：macOS 的平台層大概不用改（檔案是 fileport，right 由 kernel 搬，K3），但現在沒人用（第 22 條的 `CAContext` 只交號碼），只有 CI 驗得到；之後多層 OS layer 要交的 IOSurface 是 Mach port、不是檔案，本來就要另外加一種，先開檔案省不了那時的工。不選三個平台都開：Windows 上 child 寫的位元組沒有附 handle 的表頭，要照 Firefox 由 host 從 child 複製出來（`DUPLICATE_CLOSE_SOURCE`）、I4 在 Windows 上重新論證，第 7 階段的交畫面是子視窗、要不要交 handle 還不知道，照 RFC 0246 第 2 條和實際要交的東西一起設計。代價：同一個 `Config` 在平台之間不一樣。

65. **6c 只改 `ipc`，GPU 的通道在 6d 打開**（2026-12-21，6c）：6c 做權限、core 和 Linux 的平台層、測試（單元、跨 process 的真 child 交檔案給 host、`frame` 和 `endpoint` 兩個 fuzzer 加上可以附檔案的對端、另外兩個平台交不過去；做的時候：`frame` 的不用改，core 把這種 child 當成能附的一端，它本來就跑能附的對端）、mutation test、`soundness.md` 和 `ipc` 的 README；`protocol::gpu_channel::config` 在 6d 有訊息要帶 dmabuf 時打開，和 Browser 驗收到的檔案的程式同一個 commit。理由：6c 是單獨照 soundness 的流程審的 `ipc` 改動；Browser 開始收 GPU process 的檔案時，驗它的程式同時在。整條路 6b 的原型走過了。不選 6c 也在 GPU 的通道上打開：到 6d 之前沒有訊息帶檔案，打開的是沒人用、也沒人驗的權限，要不然就要先替 6d 定訊息的樣子。代價：6c 做完時只有 `ipc` 自己的測試在用它。


繼承 RFC 0245 的：切法照 Chromium（第 1 條）、renderer 直連而 GPU process 是能附 handle 的一端（第 3 條）、三種執行的組合（第 4 條）、Browser 不信任 GPU process 的位元組（第 5 條）。

## 待決定

每個階段開始時定那一階段的。先記下來的（RFC 0245 的 `../0245-gpu-process-roadmap/roadmap.md` 和 RFC 0247 的 `../0247-viz-process-boundary/README.md` 的「之後的可能」列的，加上寫這份時看到的）：

**第 1 階段**：都定了（已決定的事項第 2 到 8 條）。

**第 2 階段**：都定了（已決定的事項第 9 到 21 條）。

**第 3 階段（macOS 的視窗）**：都定了（已決定的事項第 22 到 32 條；原型在 `prototype/`）。

**第 4 階段（macOS 的 sandbox）**：都定了（已決定的事項第 33 到 39 條）。

**第 5 階段**：都定了（已決定的事項第 40 到 57 條）。

**第 6b 段（Wayland 交畫面的原型）**：都定了（已決定的事項第 59 到 62 條；原型的答案在 `details.md` 的「Wayland 的交畫面」最後）。

**第 6c 段（`ipc` 的 child 往 host 交 handle）**：都定了（已決定的事項第 63 到 65 條）。

**Linux 和 Windows 的階段**：各自的交畫面、VSync、sandbox（RFC 0245 的 `../0245-gpu-process-roadmap/roadmap.md` 的 G2 那幾條）。Linux 的每一段開始時定那一段的；先記下來的：X11 不做（第 58 條）之後，預設換過來時 X11 的視窗和缺協定的 Wayland compositor（現在用視窗自己的 surface 的那兩種）是照 macOS 找不到私有 API 的做法退回 thread 模式（第 48 條），還是不開視窗。

## 之後的可能

- 只關 GPU process 的 sandbox 的開關（Chromium 的 `--disable-gpu-sandbox`；已決定的事項第 37 條不加）：有人在別的 Mac 上要繞過 GPU 的 sandbox、又要留著 renderer 的 sandbox 和 GPU process 的獨立時。
- GPU process 的 shader 快取不放在共用的地方（已決定的事項第 35 條）：照 Chromium 的 GPU disk cache 經過 Browser 存（GPU process 把編好的交給 Browser，`StoreBlobToDisk`；Browser 存在自己的目錄，啟動時交回，`LoadedBlob`；GPU process 不碰檔案；2026-12-20 讀 `services/viz/privileged/mojom/gl/gpu_host.mojom` 和 `gpu_service.mojom`），或 machopo 有了自己的 bundle id 時只放行它自己的 Metal 快取。前者要 wgpu 在 Metal 上存得出 pipeline（wgpu-hal 30.0.1 的 Metal 的 `PipelineCache` 什麼都不存）；後者改變 macOS 怎麼認這個程式（鑰匙圈也是）。GPU raster 或 WebGPU 讓 shader 多起來時再看。
- 路線圖的 L：OS buffer 的 shared image、多層的 OS layer、overlay。
- GPU raster、WebGPU、WebGL、video：在 GPU process 裡執行 renderer 送來的指令（RFC 0245 的 `../0245-gpu-process-roadmap/details.md` 的「路線圖之後的功能」）。
- thread 模式也每次序列化（照 Chromium 和 Firefox）：三個平台的預設都是 GPU process 之後，thread 模式不再是每個 frame 都走的路（已決定的事項第 6 條）。
- 截圖的像素只走 region（GPU process 直接讀回到 Browser 給的 region，不複製，上限可以到畫面最大的 256 MiB）：量測看得到截圖的複製、或要比 8K 大的截圖時（已決定的事項第 4 條）。
- 收訊息的那一層從 `viz` 拆成自己的 crate：它長大、介面穩定之後（已決定的事項第 3 條）。
- 現在因為「GPU 在 Browser 裡」而設的上限（render pass 的面積、shared image 的合計）重看。
- GPU process 回報 GPU 真的有多少記憶體，讓 Browser 算額度時用。

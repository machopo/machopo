# RFC 0277 的細節

這份是 `README.md` 的補充，結論和決定以那邊為準。2026-12-28 查的原始碼都是當天的主線：Chromium、Firefox、WebKit。標【推論】的是從讀到的東西推出來的，標【照記憶】的沒有查。

## 真的網頁叫多少次

2026-12-28，headless 的 Chrome 160，這台筆電（Ryzen AI 9 HX 370，Radeon 890M）。把 context 的每個函式包一層數次數，載入完再數約 10 秒。「一個 frame」只算有畫東西的。

| 頁面 | context | 一個 frame 幾次（中位數／p95） | 一個 frame 多少資料 | 載入時的資料 |
| --- | --- | --- | --- | --- |
| Babylon.js 的 playground | WebGL 2 | 12／12 | 不到 1 KB | 0.2 MB |
| three.js 的 shadowmap | WebGL 2 | 131／151 | 3 KB | 5.6 MB |
| MapLibre 的示範地圖 | WebGL 1 | 271／445 | 17 KB | 25.7 MB |
| three.js 的 keyframes | WebGL 2 | 488／511 | 12 KB | 24.8 MB |
| deck.gl 的首頁 | WebGL 2，三個 | 555／555 | 38 KB | 48.2 MB |
| three.js 的 sprites | WebGL 2 | 1,273／1,346 | 29 KB | 31.3 MB |
| WebGL 水族箱（500 條魚） | WebGL 2 | 4,441／4,481 | 33 KB | 28.3 MB |

- **畫起來之後幾乎不問問題**：10 秒裡只有量測自己問的一次 `getParameter`，和 deck.gl 的 `isContextLost`（renderer 自己答得出來）。
- **載入時問很多**，大多是「這個程式有哪些 uniform」：deck.gl 有 5,834 次 `getActiveUniform`、3,087 次 `getUniformLocation`；three.js 的 keyframes 各 333 次。
- 沒量到的：PixiJS 的 bunnymark（網址換了，沒有建 context）、Google 地圖（headless 裡停在前面，只叫了 49 次）。
- 大的遊戲（Unity、Unreal 匯出的）沒有量，一個 frame 可能更多【推論】。

## 指令怎麼送

| | A. 一批一則訊息 | B1. 環狀緩衝區，用訊息說寫到哪 | B2. 環狀緩衝區，位置也在共用記憶體裡 | C. 一個指令一則訊息 |
| --- | --- | --- | --- | --- |
| 怎麼做 | renderer 把指令排成一段位元組，滿了或 frame 結束時送出去 | 內容寫進共用記憶體，每一批送一則很小的訊息說寫了多少 | 兩邊看同一個位置，一直寫、一直讀；對方睡著時才叫醒 | 每次呼叫都是一則 |
| GPU process 什麼時候開始畫 | 第一批到的時候 | 同 A | 幾乎馬上 | 馬上 |
| 比 A 省 | | 內容不過 socket：54 KB 約幾 µs | 同左，再加上大部分的訊息 | 不省，每個指令多一次系統呼叫 |
| 我們有的 | 解影片的走這條路；64 KiB 以上的內容自動走共用記憶體 | `ipc` 的管道就是這種，但只在 Browser 和它的 child 之間 | 沒有：`ipc` 的共用記憶體裡沒有兩邊一起看的位置 | 有 |
| 要新做什麼 | 通道上多一種目的地 | 讓直接通道開得了管道：現在不准，兩端互不信任的檢查、模型、fuzz 都要加 | 新的協定：對方隨時改得了的位置、怎麼睡和叫醒，三個平台的 `unsafe` 和模型 | 沒有 |
| 不會無限堆積 | 在路上的位元組有上限，要自己數 | 管道本來就會 | 緩衝區滿了就等 | 通道的佇列 |
| 誰這樣做 | Firefox | Chromium | WebKit | 沒有 |

- **Chromium**：每個 context 一塊 1 MiB 的 command buffer，大的資料走另一塊 64 KiB 到 16 MiB 的 transfer buffer。每 100 個指令看一次時間，過了 500 µs、或用掉 1/16（GPU process 閒著時）或 1/2 時通知對方（`cmd_buffer_helper.cc`）；通知是一則訊息，帶著寫到哪裡（`CommandBufferProxyImpl::Flush` 的 `put_offset`，`gpu_channel.mojom` 的 `FlushDeferredRequests`）。它是 2009 年起的設計，2D 的 canvas、網頁內容的 raster 都走同一套【照記憶】。
- **WebKit**：2 MiB 的環狀緩衝區（`StreamClientConnection`），兩邊的位置是共用記憶體開頭的兩個 atomic（`StreamConnectionBuffer.h`）；訊息由 `RemoteGraphicsContextGL.messages.in` 產生，標 `StreamBatched` 的攢到 100 個才叫醒對方。
- **Firefox**：排進一塊 100 KB 的共用記憶體（`webgl.out-of-process.shmem-size`），滿了、frame 結束、要問問題之前用一則 `DispatchCommands` 送出去；送了 20 次沒有回音就 ping，70 次時同步等一次，免得堆太多（`WebGLChild.cpp`）。

**我們的管道**（`ipc` 的 `data_pipe`、`core::pipe`）是 B1：body 從 Browser 到 renderer 走它，每寫一段送一則 `PipeData` 說寫了多少，讀的一端讀了一半再說讀到哪。直接通道（renderer 到 GPU process）上只有整塊借出去、讀完還回來的共用記憶體，核心的訊息只准 `Released`，不開管道。

B1 和 A 都是一批一則訊息，所以開始畫的時間一樣，差的只有內容怎麼過去。不用共用記憶體時，這台上 64 KiB 的來回比 64 B 的多約 11 µs（RFC 0147 的 Linux 的表），單程約 5 µs；水族箱的一個 frame 就是差這麼多。

### 寫成位元組要多久

同一天、同一台、綁在一顆核心上，獨立的小程式（release build，postcard 1.1.3）。約 4,000 個指令，種類的比例照水族箱的一個 frame：

| | 每個指令 | 一個 frame |
| --- | --- | --- |
| postcard 寫 | 10.9 ns | 44 µs |
| postcard 讀 | 7.1 ns | 29 µs |
| 複製一次（54 KB） | | 0.8 µs |
| 固定長度的格式寫（Chromium 那種，每個欄位 4 bytes；89 KB） | 4.0 ns | 16 µs |

60 Hz 的一個 frame 是 16.7 ms，所以水族箱這麼多的指令，寫加讀佔 0.4%。固定長度的格式省得到的約 0.03 到 0.05 ms，不值得為它另外寫一套格式和它的檢查。

沒有量的：JS 呼叫到我們的函式要多久、ANGLE 執行一個指令要多久。後面那個通常比這裡的都大【推論】。

### 一批多大、在路上放多少

2026-12-28，1c 做完之後，真的 machopo（`perf` profile）和 headless 的 Chrome 160，同一台、同一張顯示卡，兩邊的 ANGLE 都用 Vulkan。批次大小和上限改成執行時選，一次只跑一個，每種跑兩次以上。

**一批多大**：同樣三個呼叫（`bindBuffer`、`vertexAttribPointer`、`drawArrays`）重複很多次，再用 `getError` 等全部做完，單位 ms。30,000 和 150,000 次比量過的網頁都多很多。

| 一批 | 4,500 次 | 30,000 次 | 150,000 次 |
| --- | --- | --- | --- |
| 8 KiB | 0.28–0.35 | 1.5 | 7.6–7.7 |
| 16 KiB | 0.32 | 1.5 | 7.4–7.8 |
| 32 KiB | 0.36 | 1.6 | 7.6–7.8 |
| 64 KiB | 0.36 | 1.7 | 7.9–8.0 |
| 128 KiB | 0.36–0.37 | 2.0–2.1 | 8.5–8.9 |
| 1 MiB | 0.36 | 2.2–2.3 | 11.4–11.9 |
| Chrome | 0.29–0.35 | 1.9 | 6.5–8.4 |

- 4,500 次不到 32 KiB，所以 32 KiB 以上都是一批，結果一樣。
- 照 60 Hz 畫的時候，所有 process 合計的 CPU 時間看不出批次大小的差別：4,500 次約 2 ms 一個 frame，30,000 次約 5.0–5.6 ms（Chrome 5.6 和 6.7）。

**問一次**（`getError`）：8–12 µs，Chrome 39–45 µs。

**大的資料切成多大**：`bufferData` 一直傳，單位 GB/s，上限 16 MiB。

| 一塊 | 每次 1 MiB | 每次 8 MiB | 每次 64 MiB |
| --- | --- | --- | --- |
| 256 KiB | 9.6–13.3 | 10.9–13.2 | 8.3–9.5 |
| 512 KiB | 13.3–14.3 | 14.1–15.2 | 10.0–10.7 |
| 1 MiB | 9.7–12.0 | 13.1–13.6 | 9.6–10.9 |
| 2 MiB | 9.6 | 10.2–10.3 | 10.0–10.4 |
| 8 MiB（1b 做的） | 10.2–12.7 | 4.7–4.8 | 5.3–5.4 |
| Chrome | 14.2–14.6 | 15.8–16.4 | 10.3–10.7 |

切成 512 KiB 就和 Chrome 差不多，所以 `bufferData` 從 JS 多複製的那一次不用另外省。

**在路上放多少**：GPU process 有空的時候，2 到 64 MiB 都一樣快。它在忙的時候才有差：編一個要約 150 ms 的 shader，緊接著上傳，看網頁的 main thread 停多久（ms）。

| 上限 | 上傳 2 MB | 8 MB | 32 MB |
| --- | --- | --- | --- |
| 2 MiB | 141–146 | 147–153 | 147–155 |
| 4 MiB | 1 | 145–149 | 155–158 |
| 16 MiB | 1 | 2 | 153–155 |
| 64 MiB | 1 | 1–2 | 4 |
| Chrome（同一個 shader 約 250 ms） | 1 | 2 | 251 |

## 誰記得狀態

| | A. renderer 記全部 | B. 只記必要的 | C. 兩邊都記 |
| --- | --- | --- | --- |
| `getParameter` | 馬上回答 | 綁著的物件和上限馬上回答，其他的問 | 馬上回答 |
| 畫起來之後會不會停 | 不會 | 量過的頁面不會 | 不會 |
| 要寫多少 | 每個狀態都要跟著每個指令改，還要自己檢查參數（不然記的會錯） | 最少 | 最多 |
| 會不會和 ANGLE 對不上 | 會：同一件事兩個地方算 | 幾乎沒有重複的事 | 會 |
| 誰這樣做 | Firefox | WebKit | Chromium（Blink 一份、command buffer 的 client 一份，GPU process 那一側還有） |

- **一定要記的**：綁著的物件（要還同一個 JS 物件）、JS 物件和號碼的對照、上限和擴充、程式連結的結果、`pixelStorei` 裡 WebGL 自己加的那幾個（`UNPACK_FLIP_Y_WEBGL` 這類，圖片在 renderer 轉）。
- **連結的結果一次給齊**是 Firefox 的做法（`GetLinkResult`，所有 `getActive*`、`get*Location` 都從它答）；Chromium 是 `ProgramInfoManager`，第一次問的時候整份拿回來；WebKit 的 program 物件上記著 `activeUniforms`。
- **`getError`** 三家都要問 GPU process；renderer 自己發現的錯誤，Firefox 先給自己的，Chromium 先問再給自己的。
- **編 shader 不等**：`compileShader`、`linkProgram` 只是送出去，問結果時才等。`KHR_parallel_shader_compile` 讓網頁先問「好了沒」，那個答案不能擋住。
- 載入時會停幾次：每個程式連結之後問一次，加上零星的 `getParameter`。deck.gl 有 103 次 `getProgramParameter`、152 次 `getParameter`；每一次來回估計十幾到幾十 µs（通道的一次來回在 M4 上量過 5.8 µs，RFC 0147；這台和 WebGL 的 thread 的還沒量），合計幾 ms【推論】。

## 圖和頁面的 frame 對齊

頁面的 frame 說「這裡放第 N 張」，到 Viz 時第 N 張可能還在畫。

| | A. 那一頁的 frame 等 | B. 整個視窗等 | C. 網頁的 main thread 等 | D. 不等 |
| --- | --- | --- | --- | --- |
| DOM 和 canvas 同一個 frame 換 | 是 | 是 | 是 | 不是，canvas 慢一步 |
| WebGL 畫得慢時，瀏覽器的 UI | 照常 | 跟著慢 | 照常 | 照常 |
| WebGL 畫得慢時，那一頁 | 整頁慢，捲動也是 | 同左 | script 停著；捲動照常，canvas 停在上一張 | 只有 canvas 慢 |
| 要新做什麼 | Viz 的 frame 多一種要等的東西；等的時候不叫它畫下一個 | WebGL 的 thread 和 Viz 之間的等待，和它的時限 | frame 結束時多問一次 | 最少（影片就是這樣） |
| 誰這樣做 | Firefox | Chromium | WebKit | 沒有 |

- **Firefox**：頁面的 transaction 排在還沒好的圖後面，圖好了才送給 WebRender（`WebRenderAPI::HandleWrTransactionEvents` 的 `AsyncWait`）；只有網頁內容的這樣，瀏覽器 UI 的那個 root 不會（`WebRenderBridgeParent.cpp`）。要馬上畫的時候才停下來等，一張最多 1 秒（`RemoteTextureMap::WaitRemoteTextureReady`）。
- **Chromium**：Viz 畫視窗的工作帶著每張圖的 sync token（`skia_output_surface_impl.cc` 的 `resource_sync_tokens_`），GPU 的排程器等它們都到了才跑那件工作。它的 WebGL 和 Viz 在同一條 thread 上輪流跑，所以本來就會互相等。
- **WebKit**：`PrepareForDisplay` 是同步的訊息，附一個 GPU 畫完的記號；網頁等到指令都處理完。
- **D 的樣子**：地圖拖動時，用 DOM 做的標記和地圖差一個 frame，看得到在滑。

A 的兩個地方要小心：

1. **新的換掉舊的**：我們的 Viz 裡，一頁等著的 frame 只留最新的一個。WebGL 一直慢一點點的時候，等第 N 張的還沒顯示就被等第 N+1 張的換掉，永遠沒有一個顯示得了。所以等的時候不送 `BeginFrame`，那一頁就不會交新的來。
2. **等太久**：第一次畫會編 shader，這台上故意寫重的要 9 秒（RFC 0273）。下一節。

### 等太久時

| | A. 一直等 | B. 等一段時間，先用上一張 |
| --- | --- | --- |
| 編 shader 的那幾秒，那一頁 | 停在上一個畫面，不能捲動；視窗的其他部分照常 | 過了時限之後捲動和 DOM 照常，canvas 停在上一張（第一次畫時是空的） |
| DOM 和 canvas 同一個 frame 換 | 一定 | 過了時限的那些 frame 不是，直到 canvas 趕上 |
| 真的卡死時 | watchdog 換掉 GPU process，context 不見，不再等 | 同左 |
| 要新做什麼 | 沒有 | 記得哪個 canvas 遲到了，趕上之前不再等它（iframe 的等已經有類似的） |
| 誰這樣做 | 三家 | 沒有（我們的 iframe 這樣，幾個 frame） |

- **Chromium**：GPU 的排程器裡沒有時限；卡住的由 GPU 的 watchdog 結束，Linux 上 15 秒、Windows 上 30 秒、macOS 上 25 秒起（我們的 watchdog 照它）。
- **Firefox**：等超過 10 秒只記一筆錯誤，照樣等（`WebRenderAPI::CheckIsRemoteTextureReady`）。
- **WebKit**：main thread 等同步訊息的回答，15 秒沒有回答就當 GPU process 沒反應（`WebProcess::gpuProcessTimeoutDuration`）。
- 不想停住的網頁有辦法：用 `KHR_parallel_shader_compile` 問「編好了沒」，好了才畫。

### worker 的圖怎麼到畫面上

網頁用 `transferControlToOffscreen()` 把 `<canvas>` 交給 worker 之後，圖是 worker 那邊畫的，位置和大小還是頁面決定的。

| | A. 經過 main thread | B. 直接到 Viz，像影片 | C. 自己一個 frame sink，像 iframe |
| --- | --- | --- | --- |
| main thread 忙著時 | 動畫停住 | 照走 | 照走 |
| canvas 換大小 | 排版和圖一起換 | 排版等 main thread，圖先換 | 同左 |
| 要新做什麼 | 最少，2D 的已經這樣 | Viz 記得每個 context 最新的一張；layer 說的是 context | 每個 canvas 登記一個 frame sink、自己交 frame、換大小時換 surface |
| 誰這樣做 | 沒有 | Firefox、WebKit | Chromium |

- **Chromium**：worker 裡的 `CanvasResourceDispatcher` 自己向 Viz 交 `CompositorFrame`；沒畫好的有兩個（`kMaxPendingCompositorFrames`）時不叫 worker 畫下一個。
- **Firefox**：`OffscreenCanvasDisplayHelper` 把圖交給 `ImageBridge`，和 `<video>` 同一條 thread、同一種 layer；在 GPU process 裡由 `RemoteTextureMap` 記得每個擁有者最新的一張。
- **WebKit**：canvas 的 layer 有一個可以從別的 thread 換內容的把手（`GraphicsLayerAsyncContentsDisplayDelegate`），worker 直接換。
- B 不用再開一條路：WebGL 的 thread 本來就在 GPU process 裡，知道哪一張畫好了，也已經會叫醒 Viz。

## 數量的上限和壞的網站

| | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| 同時幾個 context | 一個 process 16 個（Android 8 個），worker 4 個（`webgraphicscontext3d_provider_impl.cc`） | 全部 1,000 個，一個網站 300 個 | 一個 process 16 個，worker 4 個（`WebGLRenderingContextBase.cpp`） |
| 超過時 | 收掉最久沒用的，Console 有警告 | 同左【照記憶】 | 收掉最久沒用的 |
| 弄壞 GPU 之後 | 2 分鐘內同一個網站兩次以上就不給；2 分鐘內共三波以上，所有網站都不給（`gpu_data_manager_impl_private.cc`） | 不看是哪個網站：GPU process 沒撐過 30 秒就又沒了的，第 7 次之後不再開（`GPUProcessManager.cpp`，`layers.gpu-process.max_restarts`） | 不看是哪個網站：30 秒內第 3 次時，所有網頁的 process 都結束（`WebProcessPool.cpp`） |

- Chromium 算的是那時有 WebGL 的每一個網站（GPU process 沒了，不知道是誰），或驅動說是它的 context 造成重置的那一個（`gpu_host_impl.cc`）；使用者自己重新整理或輸入網址時，那個網站就又可以了（`web_contents_impl.cc`）。
- `webglcontextlost` 有 `preventDefault()` 的才會還給它；Chromium 每 1 秒試一次。
- GPU process 當掉三次（5 分鐘原諒一次），Viz 就退回 Browser 的 process。WebGL 弄壞的不算在裡面，不然網頁可以故意讓它發生。
- ANGLE 從來不說重置是誰造成的：Vulkan、Metal 的後端都只會說「不知道」（`ContextVk::getResetStatus`、`ContextMtl::getResetStatus`），Chromium 收到時也就不分。它分得出的是另一件事：驅動或 ANGLE 自己出錯、記憶體配置失敗時，只有那個 context 不見，別的照常（`ErrorSet::handleError`）；Metal 上 GPU 做到一半失敗也是這樣，因為 Metal 沒有整個 device 不見這回事。

## GPU 記憶體的上限

| | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| 上限 | 沒有。只記錄用了多少，不擋（`memory_tracking.h`） | 總量沒有；一張 texture 的第一層最多 1 GiB（`webgl.max-size-per-texture-mib`），超過是 `OUT_OF_MEMORY` | 沒有。用了多少告訴網頁的 GC（`EGL_CONTEXT_MEMORY_USAGE_ANGLE`）；網頁的 process 整個用太多時會被結束（`MemoryPressureHandler.cpp`） |

- 2026-12-29 在這台筆電（Radeon 890M，GPU 最多用約 31 GiB 的 RAM）上，一頁一直要 64 MiB 的 texture，machopo 和 Chrome 160 都在幾秒內給到 8 GiB，沒有擋。沒有試到用光，那可能卡住整個桌面。
- 真的網頁載入後 14 秒內，GPU process 多用的（MiB）：three.js 的 keyframes 241、水族箱 169、deck.gl 106、three.js 的 shadowmap 61、Babylon.js 的 playground 43、MapLibre 的示範地圖 40、three.js 的 sprites 26。
- ANGLE 的 `EGL_CONTEXT_MEMORY_USAGE_ANGLE` 三個平台都有，說的是一個 context 的緩衝區、renderbuffer 和 texture 合計（每次問都把物件數一遍）。壓縮的 texture 算錯了：一塊有幾個位元組就當成每個像素有幾個（`ImageDesc::getMemorySize` 用 `pixelBytes`），多算 8 到 16 倍；三張 canvas 的圖這種從外面來的不算。所以不能拿來當上限，上限是自己記的。

## 顯示卡的型號

`WEBGL_debug_renderer_info` 的 `UNMASKED_RENDERER_WEBGL`，35% 的頁面瀏覽會讀。

| | 說什麼 | 這台筆電上（2026-12-28） |
| --- | --- | --- |
| Chromium | 照實說（`GL_RENDERER` 的字串） | `ANGLE (AMD, Vulkan 1.4.363 (AMD Radeon 890M Graphics (RADV STRIX1) (0x0000150E)), radv)` |
| Firefox | 換成差不多的一類，加上「, or similar」；要求抵抗指紋時一律是「Mozilla」（`SanitizeRenderer.cpp`） | `Radeon R9 200 Series, or similar` |
| WebKit | 一律「Apple GPU」 | |

- ANGLE 給 WebGL 的 context 的字串不帶驅動的版本（`Display::generateRendererString` 的 `includeFullVersion`）。
- 函式庫拿它做什麼：`detect-gpu` 查跑分表決定畫質；luma.gl 9.4.2（deck.gl 用的）看廠牌決定 shader 的 `#define`（`platform-defines.ts`）；Babylon.js 碰到 `Mali-G72` 時關掉一個功能。
- 說得越細，越容易認出是同一個人；完全不說，有些網頁會以為沒有顯示卡，改用低畫質或擋下來【推論】。

## 函式和擴充

- Chromium 的 IDL 裡，WebGL 1 約 141 個函式、296 個常數，WebGL 2 另外約 88 個和 263 個。`gl_angle` 現在約有 45 個 OpenGL 函式。
- Chromium 登記的擴充：WebGL 1 有 39 個，WebGL 2 有 40 個左右（含兩個草案）。大多只是打開 ANGLE 的一個開關、多幾個常數。自己有函式的約 15 個：`ANGLE_instanced_arrays`、`OES_vertex_array_object`、`WEBGL_draw_buffers`、`WEBGL_multi_draw`、`WEBGL_lose_context`、`WEBGL_debug_shaders`、`OES_draw_buffers_indexed`、`EXT_disjoint_timer_query` 等。
- **網頁問哪些**（2026-12-28，headless 的 Chrome 160，載入後 20 秒）：四個用 WebGL 1 的頁面，MapLibre 的示範地圖和 Google 地圖本來就是，Babylon.js 的 playground 和水族箱是不給 WebGL 2 時的樣子。

| | WebGL 1 的 39 個裡 |
| --- | --- |
| 問了，也拿到 | `ANGLE_instanced_arrays`、`EXT_blend_minmax`、`EXT_color_buffer_half_float`、`EXT_disjoint_timer_query`、`EXT_float_blend`、`EXT_frag_depth`、`EXT_sRGB`、`EXT_shader_texture_lod`、`EXT_texture_compression_bptc`、`EXT_texture_filter_anisotropic`、`OES_element_index_uint`、`OES_standard_derivatives`、`OES_texture_float`、`OES_texture_float_linear`、`OES_texture_half_float`、`OES_texture_half_float_linear`、`OES_vertex_array_object`、`WEBGL_blend_func_extended`、`WEBGL_compressed_texture_s3tc`、`WEBGL_compressed_texture_s3tc_srgb`、`WEBGL_debug_renderer_info`、`WEBGL_depth_texture`、`WEBGL_draw_buffers` |
| 問了，這台上沒有 | `KHR_parallel_shader_compile`、`WEBGL_compressed_texture_astc`、`_etc`、`_etc1`、`_pvrtc` |
| 沒有問 | `EXT_clip_control`、`EXT_depth_clamp`、`EXT_polygon_offset_clamp`、`EXT_texture_compression_rgtc`、`EXT_texture_mirror_clamp_to_edge`、`OES_fbo_render_mipmap`、`WEBGL_color_buffer_float`、`WEBGL_debug_shaders`、`WEBGL_lose_context`、`WEBGL_multi_draw`、`WEBGL_polygon_mode` |

- **量 GPU 時間的那一個誰給**：Chromium 給（`gpu_driver_bug_list.json` 的 256，「有 site isolation 的平台」）；Firefox 要 `webgl.enable-privileged-extensions`；WebKit 的 `WebGLTimerQueriesEnabled` 預設是關的。MapLibre、Babylon.js、deck.gl 都拿了它，20 秒裡沒有開始過一次量測。

- **WebGL 2 的 40 個**（2026-12-29 照原始碼數的）：和 WebGL 1 共用 23 個，只有 WebGL 2 有的 17 個。

| 只有 WebGL 2 有的 | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| `EXT_color_buffer_float`、`EXT_texture_norm16`、`OES_draw_buffers_indexed`、`WEBGL_provoking_vertex` | 有 | 有 | 有 |
| `EXT_conservative_depth`、`EXT_render_snorm`、`NV_shader_noperspective_interpolation`、`OES_sample_variables`、`OES_shader_multisample_interpolation`、`WEBGL_clip_cull_distance`、`WEBGL_render_shared_exponent`、`WEBGL_stencil_texturing` | 有 | 沒有 | 有 |
| `OVR_multiview2` | 有 | 有 | 沒有 |
| `WEBGL_shader_pixel_local_storage` | 有 | 沒有 | 沒有 |
| `EXT_disjoint_timer_query_webgl2` | 有 | 預設關 | 預設關 |
| `WEBGL_draw_instanced_base_vertex_base_instance`、`WEBGL_multi_draw_instanced_base_vertex_base_instance`（草案） | 預設關 | 沒有 | 預設關 |

- **`OVR_multiview2`** 一次畫兩隻眼睛的畫面，three.js 只在 WebXR 時用。
- **`WEBGL_shader_pixel_local_storage`** 讓 shader 讀寫自己那一點之前畫的東西，不用先存成 texture。Khronos 2026-08-20 才通過，之前是草案。Rive（向量動畫的函式庫）2.61.0 會用，但只在顯示卡的名稱開頭是 `ANGLE (Apple,`、而且它是 coherent 時才問，沒有時改用 MSAA。
- Rive 用它快多少（2026-12-29，這台的 Radeon，Chrome 160，1920 × 1080，不等螢幕更新，各量兩次；顯示卡的名稱換成 Apple 的，Rive 才會用）：

| 動畫 | 有 | 沒有 |
| --- | --- | --- |
| `vehicles.riv` | 每秒 1,120–1,135 張 | 412–414 張 |
| `marty.riv` | 606–615 張 | 140–143 張 |

## 畫布的顏色

| | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| `drawingBufferColorSpace`（畫布的顏色是 `srgb` 還是 `display-p3`） | 104 起 | 132 起 | 16.4 起 |
| `unpackColorSpace`（圖片變成 texture 時換成哪一種） | 104 起 | 132 起 | 沒有 |
| `drawingBufferStorage()`、`drawingBufferFormat`（畫布存成 `RGBA16F` 或 `SRGB8_ALPHA8`） | 有（`WebGLDrawingBufferStorage` 是 `stable`） | 沒有 | 沒有 |

- 螢幕是 sRGB 時，Chrome 160 把 `display-p3` 的畫布換算過再顯示：畫 `(204, 77, 51)`，螢幕上是 `(221, 64, 37)`（2026-12-29 量的）。比 sRGB 鮮豔的顏色會被切掉。
- three.js 每次都設前兩個屬性，預設是 `srgb`；0.188 的本體已經沒有 `display-p3`，要用的頁面自己加。
- 約 0.6% 的網頁碰過前兩個屬性（chromestatus，2026-12-26 的 `Webgl2ColorManagement`、`WebglColorManagement`），大多應該是 three.js 設成 `srgb`【推論】。
- machopo 的視窗是每個顏色 8 位元的 sRGB，圖片解碼時也換成 sRGB，沒有 `color-gamut` 這個 media query。

## Khronos 的 WebGL 測試

- 2026-12-23 的 commit `2b9666b`：`sdk/tests` 有 5,224 個檔案、約 21 MB，其中 3,069 頁 HTML（`conformance` 964、`conformance2` 1,186、`deqp` 885）。
- 自己有一頁跑全部的（`webgl-conformance-tests.html`，網址可以選版本、包含和跳過哪些）；Chromium 是自己的腳本一頁一頁開，預期不過的列成清單。
- 我們也一頁一頁開：一頁弄壞 GPU process 時不影響別的，`scripts/bench/common.py` 已經會開頁面和執行 JS。
- 照它自己的清單，WebGL 1（測試的 1.0.4 版）是 940 頁。Chrome 160 在這台筆電上過 936 頁，76 秒（6 個同時）。沒過的四頁：`extensions/angle-instanced-arrays-out-of-bounds`（少一個錯誤）、`glsl/misc/shader-with-double-underscore`（比測試嚴格）、`offscreencanvas/methods` 和 `methods-worker`（worker 裡少了函式）。測試比 Chrome 160 的分支新，所以我們也不必每頁都過。
- 第 4 段做完時（2026-12-29，這台筆電的 Radeon），我們過 WebGL 1 的 971 頁裡的 958 頁、WebGL 2 的 2,865 頁裡的 2,782 頁（WebGL 1 的頁面在版本 2 也跑一次）。沒過的 96 頁：

| 為什麼沒過 | 頁 | Chrome 160 |
| --- | --- | --- |
| 要 SVG 檔的 `<img>` 的像素 | 88 | 過 |
| `exif-orientation`：我們照 WPT，兩邊要的相反 | 2 | 過 |
| `tex-image-10bpc`：我們把圖片都解成 8 位元 | 1 | 過 |
| ANGLE 或驅動（`angle-instanced-arrays-out-of-bounds`、`shader-with-double-underscore`、`immutable-tex-render-feedback`、`unary_operator_00`） | 5 | 也不過 |

- 三家都不是每頁都過才打開，而是把預期不過的列成清單：Chromium 的 `webgl2_conformance_expectations.txt` 有 567 條，Firefox 是 `mochitest-errata.toml`，WebKit 是 `LayoutTests/TestExpectations`。Khronos 發認證的規則（`CONFORMANCE_RULES.txt`）才要每個系統上兩家的顯示卡都一頁不漏。

## 參考資料

- 規範：https://registry.khronos.org/webgl/specs/latest/1.0/ 、https://registry.khronos.org/webgl/specs/latest/2.0/
- Khronos 的測試：https://github.com/KhronosGroup/WebGL
- Chromium：`third_party/blink/renderer/modules/webgl/`、`third_party/blink/renderer/platform/graphics/gpu/drawing_buffer.cc`、`gpu/command_buffer/client/`、`content/renderer/webgraphicscontext3d_provider_impl.cc`、`content/browser/gpu/gpu_data_manager_impl_private.cc`
- Firefox：`dom/canvas/ClientWebGLContext.cpp`、`dom/canvas/WebGLChild.cpp`、`gfx/layers/RemoteTextureMap.cpp`、`gfx/webrender_bindings/WebRenderAPI.cpp`
- WebKit：`Source/WebKit/GPUProcess/graphics/RemoteGraphicsContextGL.messages.in`、`Source/WebCore/html/canvas/WebGLRenderingContextBase.cpp`
- 使用率：https://chromestatus.com/metrics/feature/popularity

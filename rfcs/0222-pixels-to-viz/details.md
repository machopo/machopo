# RFC 0222 的細節：給 Viz 的像素（B5）

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 今天的程式

2026-12-16 在 `185e2141` 上讀的。行號會隨程式移動。

### tile 的像素

- **Browser 給的共用記憶體**：renderer 有 GPU 時，Browser 啟動它時先給 16 塊 256 KiB 的 region（`browser/src/render_process_host.rs` 的 `TILE_REGIONS`、`TILE_REGION_LEN`）。
  - 這些 region 和放大訊息的 region 是同一個池子，每條通道合計最多 64 MiB（`protocol::control_channel::REGION_LIMIT`，`ipc` 的 `grant_one`）。
  - region 的大小是 2 的次方，64 KiB 到 1 GiB（`ipc/src/core/fit.rs`）。用過就一直 map 著，到 renderer 結束；不縮、不淘汰（`docs/limitations.md` 的「平台和建置」那一條）。
- **renderer**：raster 時 `SharedImages::take_buffer` 先拿一塊空的 region，raster 直接畫在裡面，`create` 送 `CreateSharedImage { mailbox, size, pixels: SharedBuffer }`，訊息只帶 region 的編號（`compositor/src/shared_image.rs`、`layer_tree_host_impl.rs` 的 raster）。
  - 拿不到 region 時用自己的 `Arc<[u8]>`（池子留最多 64 塊空的，`POOL_BUFFERS`；用著的沒有上限）。序列化時 64 KiB 以上的位元組先找一塊空的 region 複製進去，找不到就放在訊息裡，並向 Browser 要一塊「下一次用」（`ipc/src/codec.rs` 的 `serialize_bytes`、`endpoint.rs` 的 `place_with`）。
  - 送的結果丟掉：`render_thread.rs` 建 `SharedImages` 的 `let _ = viz_send.send(msg)`（`LET_UNDERSCORE_EXPECT_ALLOWED` 裡的一處）。
- **Browser**：IO thread 解出 `ToSink`、`CompositorFrameSinkMsg::check`，交給 Viz thread 的佇列（沒有上限的 crossbeam channel，`shell/src/browser_window.rs`）。Viz thread 檢查 shared image 的上限（`viz/src/display.rs` 的 `validate_shared_image`），交給 GPU thread 的佇列（也沒有上限）。GPU thread 上傳（`GpuSharedImages::upload`，每次一個新的 staging buffer），放掉像素，region 回到 renderer 的池子，再告訴 compositor（`SharedImagePixelsReturned`）。
- **複製次數**：有空的 region 時一次（進 GPU 的 staging）；沒有時三次（進訊息、IO thread 解碼時複製出來、進 GPU）。

### canvas 的快照

- **快照**：`canvas/src/lib.rs` 把 bitmap 複製成一份 `Vec`（第一次）。
- **上傳**：canvas 是 layer 時，`layer_tree_host_impl.rs` 用 `SharedImages::create_from` 把快照自己的位元組交出去，不先拿 region：序列化時照上面的規則，放得進空的 region 就複製進去（第二次），不然放在訊息裡（第二、三次），之後再進 GPU。
- **大小**：
  - canvas 本身：每邊最多 65,535、面積最多 32,768×8,192（`canvas/src/lib.rs` 的 `is_valid_bitmap_size`，和 Chromium 的 `kMaxCanvasArea`、`kMaxSkiaDim` 一樣）。
  - 當 layer：每邊不超過 `protocol::viz::MAX_TEXTURE_SIZE`（8,192）才是 layer，更大的畫進它所在的 layer 的 tile（`paint/src/layerize.rs` 的 `canvas_layer`）。所以一張快照最多 8,192×8,192×4 = 256 MiB。
  - 快照超過 32 MiB（例如 4,096×4,096 以上）要 64 MiB 那一級的 region，加上 tile 的 4 MiB 就超過 64 MiB 的上限，所以這種 canvas 每次改都放在訊息裡（讀程式的推論）。
- **預算**：compositor 分 tile 的記憶體（`assign_tile_memory`）只算 picture layer，canvas 不算；Viz 的 shared image 上限照樣算它。
- **超過一則訊息（128 MiB）**：`CreateSharedImage` 送不出去（`EncodeError::TooLong`），結果被丟掉，layer 照樣記著那個 mailbox：frame 指著 Viz 沒有的 shared image，那個 canvas 看不到，直到快照改變再試一次（讀程式的推論；`docs/limitations.md` 只寫了沒有 GPU 的情況）。

### 帶在 frame 裡的像素

- `TransferableResource { pixels: BigBuffer, shared_image: None }`：renderer 沒有 GPU（`ChildInit.gpu` 是 false、`LayerTreeSettings.shared_images` 是 `None`）時，tile 和 canvas 的像素都放在 frame 裡。
- **誰走這條路**：只有 headless 的 renderer 是 process 的時候（`shell/src/headless.rs` 對 `RendererLauncher::Process`、`Detached` 給 `gpu = None`）。視窗模式（`window.rs`）和沒有視窗的模式（`windowless.rs`）都給 GPU；`--single-process` 也有 shared image。headless 自己有 offscreen 的 `WgpuRenderer` 和 `GpuSharedImages`：給 `None` 是 2026-12-01 加 process 模式時就這樣寫的，commit 和那份 RFC 沒有寫理由。
- **每個 frame 都帶全部**：每個 frame 複製它畫的每一個 resource，Viz 每次畫都上傳沒有 shared image 的 resource（`wgpu_renderer.rs`）。看得到的非純色 tile 超過約 770 塊，或一個大的 canvas，frame 就超過一則訊息（RFC 0203 算的）。
- **超過時**：`EncodeError::TooLong` → `SendError::Refused` → `DidNotProduceFrame`，畫面停在上一個（√(128 MiB / 4) ≈ 5,793，`docs/limitations.md` 寫成約 5,800×5,800）。

### 上限

- **tile 的預算**（`browser/src/gpu_memory.rs` 的 `tile_memory_limit`，和 Chromium 的 `GetGpuMemoryPolicy` 一樣）：1,152 MB 乘上螢幕的實體像素、除以 2,056×1,329×4，超過實體記憶體的四分之一時取四分之一，不然至少 512 MiB。renderer 啟動時給，超過的 tile 不 raster，看得到的畫 layer 的背景色。
- **Viz 的 shared image 上限**（`shared_image_limits`，`viz/src/display.rs` 的 `SharedImageUsage::past`）：
  - 每個 client 是 tile 預算的兩倍、65,536 張；
  - 所有 client 合計是實體記憶體的一半（不知道時沒有）。
  - 「client」是 frame sink，不是 process：一個 renderer 有幾個 local root 就有幾份。合計是所有分頁和 Browser 自己的 UI 共用的，一個 client 把它用完時，別人新的圖都建不出來（RFC 0203 推的）。
  - 超過時記一行 error、不建、把像素還回去；renderer 不知道，frame 指著沒有的 mailbox，那一塊畫不出來。

### 流量控制

- **`BeginFrame`**：每個 client 一次只有一個還沒回答的 `BeginFrame`（`viz/src/begin_frame_source.rs`），回答是 `SubmitCompositorFrame` 或 `DidNotProduceFrame`，在 Viz thread 處理到它時才算。
- **Viz 這一側**：`DisplayScheduler` 一次只有一個 swap 在路上（`DEFAULT_MAX_PENDING_SWAPS = 1`），有還沒畫的 frame 排在它後面時不發 `BeginFrame`（`should_issue_begin_frame`，註解說是為了不讓 `CreateSharedImage` 積在後面）。
- **沒有管到的**：
  - 沒有 frame 的 ack（Chromium 的 `DidReceiveCompositorFrameAck`）；
  - `CreateSharedImage` 不受 `BeginFrame` 管：commit 時的 raster 受 main frame 的節奏管，但閒著時的 prepaint（`proxy_impl.rs`）隨時上傳；
  - 唯一的煞車是 region 回不回來，而拿不到 region 時退回放進訊息。
  - 所以 renderer 交 shared image 比 Viz 處理得快時，積壓在 Browser 裡沒有上限的兩個佇列（Viz、GPU thread），或 renderer 自己的通道裡。
- **通道的佇列**：`ipc::core::channel::MAX_QUEUED_BYTES` 是 256 MiB，只算還沒寫出去的位元組（region 裡的不算）；一則訊息最多 128 MiB（`MAX_PAYLOAD_LEN`）。給 Viz 的訊息和給 Browser 的其他訊息是同一條通道、同一個佇列、同一個 64 MiB 的 region 池子（`renderer/src/child_process.rs`）。佇列滿時 renderer 的 IO thread 結束自己的 process（`QUEUE_FULL_EXIT`），Browser 記成 `abnormal:QueueFull`。

### `protocol` 的 `legacy_unbounded`

`crates/protocol/src/viz.rs` 有 14 處（`sanity.py` 的 `PROTOCOL_LEGACY_UNBOUNDED`）：
- 像素：`TransferableResource.pixels`、`CreateSharedImage.pixels`；
- render pass：`shared_quad_state_list`、`quad_list`、`filters`、`backdrop_filters`；
- frame：`metadata`、`resource_list`、`render_pass_list`、`hit_test`，metadata 的 `activation_dependencies`，`HitTestRegionList.regions`；
- 包著它們的：`SubmitCompositorFrame.frame`、`ToSink.msg`。

它們在執行時都有檢查（`CompositorFrameSinkMsg::check`：render pass、quad、shared quad state、filter、activation 的相依、hit test 的區域各有上限），型別上沒有。

## 實測

2026-12-16，`185e2141` 的 ci build，Fedora 45（Ryzen AI 9 HX 370、Radeon 890M），`python3 scripts/test.py boundary`；Chrome for Testing 152.0.7977.82（`--browser chrome`）。

| 情境 | machopo | Chrome |
| --- | --- | --- |
| `canvases-every-frame`（24 個 2,048×2,048 的 canvas 每個畫面重畫，畫面上各 32 px） | renderer 在 0.4 秒時佇列滿、被結束（`abnormal:QueueFull`），Browser 多 88 MiB | 通過，Browser 多 165 MiB，renderer 1,706 MiB |
| `compositor-heavy`（七種讓 compositor 和 Viz 很忙的頁面，含 16,384×16,384 的 canvas、寬改成 9,000 的 canvas） | 通過，Browser 多 31 MiB，renderer 3,379 MiB | 通過，Browser 多 55 MiB，renderer 2,286 MiB |

RFC 0203 的實測（2026-12-12，debug build，headless）：16 個 2,048×2,048 的 canvas 每個畫面重畫時 renderer 自己結束（3 個、8 個沒事）；一個 6,000×6,000 的 canvas（headless，沒有 GPU 的 shared image）時那則給 Viz 的訊息被丟掉、頁面照常跑。

### canvas 當 layer 和畫進 tile（第 1 條）

2026-12-16，同一台機器。兩個 perf build（`-C force-frame-pointers=yes`）：`185e2141`，和另一個 worktree 裡同一個 commit 只把 `paint/src/layerize.rs` 呼叫 `canvas_layer` 的地方改成一律不分出 layer（「C」，量完刪掉）。windowless（`--headless --remote-debugging-pipe`，60 Hz），Chrome for Testing 152.0.7977.82 `--headless=new` 當參考。

每頁的 canvas 每個 `requestAnimationFrame` 畫一次隨機色相的漸層（全頁同一色的 tile 不送像素，只畫一個顏色會偏向 C，第一次量的這樣，丟掉了）。暖機 60 個畫面、量 240 個；CPU 是整棵 process 樹的 `/proc` 的 utime + stime，除以畫面數。量完把 canvas 全畫紅、截圖確認那一點是紅的（三邊都是）。各 3 次，取中位數。

| 頁面 | 今天 | C | Chrome |
| --- | --- | --- | --- |
| `small8`：8 個 2,048² 顯示成 32 px | 21.9 fps；13.9 + 53.8 = 67.7 ms | 26.2 fps；0.8 + 47.4 = 48.1 ms | 35.4 fps；29.5 ms |
| `small24`：24 個 2,048² 顯示成 32 px | 7.4 fps；40.4 + 161.6 = 202.0 ms | 8.9 fps；1.6 + 143.7 = 145.3 ms | 11.9 fps；87.0 ms |
| `viewport`：一個 1,200×900，1:1 | 1.9 + 2.9 = 4.8 ms | 2.6 + 5.4 = 7.9 ms | 4.0 ms |
| `full2048`：一個 2,048²，1:1（畫面上 1,200×900） | 2.0 + 6.9 = 8.8 ms | 2.6 + 8.6 = 11.3 ms | 7.8 ms |
| `quad`：4 個 600×450，1:1 | 1.6 + 3.3 = 4.9 ms | 2.0 + 6.0 = 8.0 ms | 4.4 ms |

（machopo 寫成 Browser + 其他 process = 合計；Chrome 的 GPU process 在「其他」裡，只寫合計。1:1 的三頁三邊都是 60 fps。）

- **顯示得小的**：C 少 29%（`small8`）和 28%（`small24`）。Browser 的峰值記憶體（VmHWM）今天 234、236 MiB，C 147 MiB。今天的 `small24` 沒有被結束，是因為畫得慢（7.4 fps），佇列來得及消化；`test.py boundary` 的 `canvases-every-frame` 畫單色，快得多，所以佇列滿。
- **1:1 的**：C 多 2.4–3.1 ms。
- 只量一次的 trace（`MACHOPO_TRACE`，每個 thread 照 slice 加總，ms／畫面）：
  - `small8`：今天 GPU thread 13.1（上傳 8 張 16 MiB 的快照），compositor 的 `CopyToRegion` 8.3；C 的 GPU thread 0.5。兩邊 canvas 自己畫（`CanvasRaster`）都是約 36–43，比上面這些都多。
  - `viewport`：今天 compositor 約 2（`CopyToRegion` 0.22）；C 的 compositor 多了 `raster::playback` 約 3.05（scene 1.47、render 1.55），GPU thread 兩邊都約 2.4。
  - `full2048`：C 的 compositor 8.0（今天 5.7），GPU thread 3.6（今天 1.6）。
  - main thread：今天 0.22–0.28，C 0.27–0.39。
- **C 在 1:1 多的來源**（讀 trace 和程式）：
  - 快照第一次被 raster 用時整張複製一次（`raster/src/vello_backend.rs` 的 `data.as_bytes().to_vec()`）；
  - 逐點取樣，不是整塊複製；
  - Viz 逐塊上傳，每塊一個 staging buffer。
- **Speedometer**：沒跑。它只計 main thread 上的時間（`../third_party/speedometer/resources/benchmark-runner.mjs` 的 sync 和到下一個 rAF 之後的 `setTimeout` 為止的 async），compositor 不擋 main thread（`compositor/src/proxy_main.rs`：commit 交出去就繼續）。用到 canvas 的 suite：Charts-chartjs、Perf-Dashboard（`perf.webkit.org/public/v3/components/time-series-chart.js`、`bar-graph-group.js`）；React-Stockcharts-SVG 只用 canvas 量文字。（Speedometer `1386415b`。）

## 各瀏覽器的做法

三家都讀原始碼（下一節）。不是從原始碼確認的寫「沒有讀到」。

### canvas 的像素怎麼到合成的一方

- **Chromium**：
  - GPU 合成時，canvas 的繪圖指令（PaintRecord）在 GPU process 裡 raster 進一張 shared image（`RasterSharedImage`），像素不跨 process；指令走 command buffer 的 transfer buffer（共用記憶體的 ring）。
  - 軟體合成時，每個 canvas resource 是一張 shared memory 的 shared image：renderer 自己建那塊共用記憶體（`CreateSharedImageForSoftwareCompositor`，建不出來就 `TerminateBecauseOutOfMemory`），每次更新把像素讀進去（一次複製），Viz 直接包住那塊 mapping 畫（零複製）。
  - canvas 的 resource 在 commit 時才拿（`TextureLayer::Update`），兩次 commit 之間畫了幾次都只交最後一張；`TransferableResource` 不帶像素。
  - canvas 用 CPU 畫（`willReadFrequently: true`、關掉 GPU 加速，或建不出 GPU 的 canvas）時看合成的方式：
    - 軟體合成：每個 canvas 最多 3 塊 renderer 建的共用記憶體輪著用（`kMaxRecycledCanvasResources = 3`，`base_rendering_context_2d.h`），每次 `readPixels` 進去，Viz 直接讀。
    - GPU 合成，在 Apple 上：可 map 的 shared image（`UseMappableSharedImagesForCanvas2D`，`canvas_utils.cc`，只有 Apple）。
    - GPU 合成，在 Linux、Windows：`CreateSoftwareSurface`，沒有 shared image 的 pool，`IsComposited()` 是 false（`canvas_rendering_context_2d.cc`）：canvas 不當 layer，快照當成圖畫進 display list，跟著 tile raster（`html_canvas_element.cc`）。machopo 的處境和這一格相同（canvas 用 CPU 畫，Viz 用 GPU 合成）。
  - 桌面有 GPU 時 canvas 預設在 GPU 上畫（上面第一點），用 CPU 畫的是少數。
- **Firefox**：
  - 沒有 remote canvas 時，canvas 用 `PersistentBufferProviderShared`：Skia 直接畫在 shmem 裡（Linux 上是 `ShmemTextureData`），沒有每個畫面的像素 IPC；每個 canvas 最多 5 塊。
  - 有 remote canvas（加速的 Canvas2D）時，content process 把 Moz2D 的指令寫進一個共用記憶體的 ring（32 KiB 一塊，最多 256 塊、8 MiB 時寫的一方等），GPU process 重播；一個 thread 一條 ring，不是一個 canvas 一條。
  - 沒有一則訊息和 canvas 的大小成正比。
- **WebKit**（Cocoa）：
  - 加速的 canvas 只在 GPU process 裡有像素（IOSurface），web process 送繪圖指令（stream connection，2 MiB 的 ring）；每次更新 GPU process 把 canvas 複製到一張新的 IOSurface，只把 send right 交給 UI process。
  - 不加速的 canvas 由 web process 自己配 `ShareableBitmap`（共用記憶體）、把 handle 交過去，畫 tile 時當成圖。
  - 和大小成正比的 IPC 只有 `putImageData`（和那個矩形成正比）。

### 共用記憶體記在誰的帳上

- **Linux**：cgroup v2 的 memory controller 把 shmem 的一頁記在第一個碰到它的 cgroup（`Documentation/admin-guide/cgroup-v2.rst`：「charged to the cgroup which instantiated it」）；RSS 則是每個 map 了、碰過那一頁的 process 都算。`test.py boundary` 量的是 Browser 的 VmRSS（`scripts/boundary/processes.py`），Viz 讀過的 region 會算在裡面。
- **留多久**：看誰還拿著（map 或 handle），和誰建的無關。所以一個 canvas 長期留著幾塊共用記憶體的做法（Chromium 的軟體合成、WebKit 不加速的 canvas），Browser 這一側同時有多少和 canvas 的大小、個數成正比。

### tile 的像素

- **Chromium**：軟體合成時 tile 是 shared memory 的 shared image，worker 直接畫進 mapping（`ZeroCopyRasterBufferProvider`）；GPU raster 時只送序列化的 paint op（`GpuRasterBufferProvider`）；GPU 合成加 CPU raster 時畫進可 map 的 shared image，one-copy 時的 staging 最多 32 MiB。
- **Firefox**：display list 放在 IPC 訊息裡（`ByteBuf`）；圖、blob 的錄製和字型走 shmem 的區塊（57,328 bytes 一塊，大的另外一塊）；解碼好的圖在 shmem 裡，只送一次 handle（`SharedSurfacesChild`）。
- **WebKit**：Cocoa 上 layer 的內容在 GPU process 裡畫（display list 走 stream），三張 IOSurface 輪著用，commit 時交 send right；GTK/WPE 在 web process 裡畫、合成，每個畫面只送 buffer 的編號。

### 流量控制

- **Chromium**：cc 有一個 frame 交出去、還沒收到 Viz 的 `DidReceiveCompositorFrameAck` 時不畫、也不送 `BeginMainFrame`（`kMaxPendingSubmitFrames = 1`，`scheduler_state_machine.cc`）。Viz 在 aggregate 之後、真的畫之前就 ack（讓兩者重疊）。沒畫的 frame 超過 3 個時 `BeginFrame` 降到每秒一次（`kUndrawnFrameLimit`）。canvas 另有 GPU 的積壓上限（`kMaxCanvasAnimationBacklog = 2`）；`OffscreenCanvas` 自己的 sink 最多 2 個 frame 在路上。
- **Firefox**：refresh driver 有 2 個 transaction 還沒收到 `DidComposite` 時，整個 tick（包括 `requestAnimationFrame`）不跑；WebRender 一次只有一個 frame 在做（`maxFrameCount = 1`）。remote canvas 的 ring 滿時寫的一方等。
- **WebKit**：Cocoa 上送出 commit 之後，web process 等 UI process 的 `DisplayDidRefresh` 才做下一次 rendering update；UI process 平常只讓 1 個 commit 在路上，持續落後時 2 個。canvas 的 stream 滿時等（最多 15 秒，之後整個 GPU process 被結束）。GTK/WPE 也是一個 frame 在路上。

### 上限和超過時看到的

- **canvas 的大小**：Chromium 和 machopo 一樣（面積 32,768×8,192、每邊 65,535），超過時 `contextlost`、畫的都沒作用；Firefox 每邊 65,535、面積 0x3fffffff，超過時有的方法丟例外、有的畫在 1×1 的錯誤目標上；WebKit 面積 16,384²（iOS 8,192²），超過時 context 照樣給、buffer 是空的、不丟例外。
- **canvas 的位元組**：三家都沒有照 renderer 或照 process 的位元組上限。WebKit 原本有 `maxActivePixelMemory`（實體記憶體的四分之一），2023 年拿掉，理由是「讓頁面和其他 Web 功能一樣受記憶體的限制：可能多一些頁面當掉，而不是壞掉」。Chromium 只把 canvas 的記憶體報給 V8 當 external memory。WebKit 的 GPU process 有個數的上限（每個 web process 50,000 個 canvas buffer）。
- **tile 的預算**：Chromium 的 canvas 不算在 tile 的預算裡（`TileManager` 只看自己的 resource pool）。
- **合成的一方的記憶體**：Chromium 的 GPU process 只記帳、不設上限；shared image 建不出來時拆掉那個 client 的整條 channel，GPU 的 context 因為記憶體不夠失去五次就重開 GPU process。Firefox 沒有照 content process 的上限，GPU process 當掉時重開（最多 6 次）、之後退回軟體。WebKit 把 GPU process 配的 IOSurface 記在 web process 的帳上，超過時結束的是那個 web process。
- **建不出來時頁面看到的**：Chromium 退回軟體、不合成（畫進 tile）；Firefox 退回軟體的目標；WebKit 換成吞掉指令的空 backend，canvas 是空白的。

## 讀了哪些原始碼

2026-12-16，三家的 `main`，檔案存在 scratchpad 的 `engines-b5/`（不進 repo）。

- **Chromium**（`5eccb03a90e5eb5361f06640190e39fa6bfb3b96`）：
  - Blink：`third_party/blink/renderer/core/html/canvas/{html_canvas_element,canvas_rendering_context_host,canvas_rendering_context,canvas_resource_tracker}.cc`、`third_party/blink/renderer/modules/canvas/canvas2d/{base_rendering_context_2d,canvas_rendering_context_2d}.cc`、`third_party/blink/renderer/platform/graphics/{canvas_hibernation_handler,canvas_resource_dispatcher,exported_canvas_resource}.cc`、`gpu/{canvas_utils,shared_context_rate_limiter}.cc`、`third_party/blink/renderer/platform/widget/compositing/layer_tree_settings.cc`
  - cc：`cc/layers/texture_layer{,_impl}.cc`、`cc/raster/{gpu,zero_copy,one_copy}_raster_buffer_provider.cc`、`cc/resources/resource_pool.cc`、`cc/scheduler/{scheduler,scheduler_state_machine}.cc`、`cc/tiles/tile_manager.cc`、`cc/trees/{layer_tree_host_impl,managed_memory_policy}.cc`、`cc/mojo_embedder/async_layer_tree_frame_sink.cc`
  - viz：`components/viz/service/frame_sinks/compositor_frame_sink_support.cc`、`components/viz/service/surfaces/{surface,surface_manager}.cc`、`components/viz/service/display/{display,display_damage_tracker,display_scheduler,display_resource_provider_software}.cc`、`components/viz/service/gl/gpu_service_impl.cc`、`services/viz/public/mojom/compositing/{compositor_frame_sink,compositor_frame,transferable_resource}.mojom`
  - gpu：`gpu/command_buffer/client/{shared_image_interface,shared_image_pool,client_shared_image,raster_implementation}.cc`、`gpu/ipc/client/{client_shared_image_interface,shared_image_interface_proxy}.cc`、`gpu/ipc/service/{gpu_channel,gpu_channel_manager,shared_image_stub}.cc`、`gpu/command_buffer/service/{memory_tracking,shared_context_state,context_lost_exit_handler}.cc`、`gpu/command_buffer/service/shared_image/shared_image_manager.cc`
  - mojo、ipcz：`mojo/core/{channel,core_ipcz}.cc`、`mojo/public/cpp/base/big_buffer.h`、`mojo/public/tools/bindings/README.md`、`third_party/ipcz/src/ipcz/{node_link_memory,parcel,remote_router_link}.cc`
- **Firefox**（`4be2d223d1d8242bf8e269df32b9edd3e2004577`）：`dom/canvas/{CanvasRenderingContext2D,DrawTargetWebgl}.cpp`、`gfx/layers/{PersistentBufferProvider,CanvasDrawEventRecorder,RemoteTextureMap,BufferTexture,ShareableCanvasRenderer,SourceSurfaceSharedData}.cpp`、`gfx/layers/client/{TextureRecorded,TextureClient}.cpp`、`gfx/layers/ipc/{CanvasChild,CanvasTranslator,SharedSurfacesChild,SharedSurfacesParent,CompositorBridgeParent,CompositorBridgeChild}.cpp`、`PCanvas.ipdl`、`PWebRenderBridge.ipdl`、`gfx/layers/wr/{WebRenderBridgeChild,WebRenderBridgeParent,WebRenderLayerManager,IpcResourceUpdateQueue}.cpp`、`gfx/webrender_bindings/{RenderThread,WebRenderAPI}.cpp`、`gfx/ipc/{CanvasManagerChild,CanvasManagerParent}.cpp`、`gfx/2d/{Factory,DrawEventRecorder,DrawTargetRecording}.cpp`、`gfx/thebes/gfxPlatform.cpp`、`layout/base/nsRefreshDriver.cpp`、`ipc/glue/ByteBufUtils.h`、`modules/libpref/init/StaticPrefList.yaml`。沒有讀：D3D11 和 IOSurface 的 texture、WebRender 的 Rust。
- **WebKit**（`e992bae86c220d7352896e61cb28d4cd4ec7c903`）：`Source/WebCore/html/{CanvasBase,HTMLCanvasElement}.cpp`、`Source/WebCore/html/canvas/CanvasRenderingContext2DBase.cpp`、`Source/WebCore/platform/graphics/{ImageBuffer,GraphicsContext,ShareableBitmap}.cpp`、`cg/{ImageBufferIOSurfaceBackend.cpp,IOSurfacePool.mm}`、`cocoa/IOSurface.mm`、`texmap/coordinated/CoordinatedBackingStore{,Tile}.cpp`、`Source/WebKit/GPUProcess/{GPUProcess,GPUConnectionToWebProcess,RemoteSharedResourceCache}.cpp`、`GPUProcess/graphics/{RemoteRenderingBackend,RemoteImageBuffer,RemoteImageBufferSet}.cpp`、`Source/WebKit/Platform/IPC/StreamClientConnection.cpp`、`Source/WebKit/Shared/RemoteLayerTree/{RemoteLayerBackingStore,RemoteLayerBackingStoreCollection}.mm`、`Source/WebKit/UIProcess/{GPU/GPUProcessProxy,WebProcessPool,WebProcessProxy}.cpp`、`UIProcess/RemoteLayerTree/RemoteLayerTreeDrawingAreaProxy.mm`、`Source/WebKit/WebProcess/GPU/graphics/{RemoteRenderingBackendProxy,RemoteImageBufferProxy,RemoteImageBufferSetProxy,RemoteGraphicsContextProxy,RemoteResourceCacheProxy}.cpp`、`WebProcess/WebPage/{WebPage.cpp,RemoteLayerTree/RemoteLayerTreeDrawingArea.mm,CoordinatedGraphics/{AcceleratedSurface,ThreadedCompositor,LayerTreeHost}.cpp}`、`Source/WTF/Scripts/Preferences/UnifiedWebPreferences.yaml`、`Source/WTF/wtf/MemoryPressureHandler.cpp`；拿掉 `maxActivePixelMemory` 的 commit `6bd11f3792f05b4e58e5647bf173212879fa62cc` 的 diff 和說明。

## 參考資料

- RFC 0203 的 `details.md` 的「Viz 這一側」（2026-12-12 的實測和讀到的）、`roadmap.md` 的 B5。
- RFC 0219（renderer 送給 Browser 的大內容：把手和 renderer 寫的 ring）、RFC 0217（ring 的池子和放掉空著的）。
- RFC 0220 的「已決定的事項」第 5 條（通道佇列的配額表：B5 在 Browser 送給 renderer 的方向最多 4 MiB，renderer 送給 Browser 的方向由這份定、不超過 128 MiB）。
- Linux 的 cgroup v2 文件的「Memory Ownership」：https://docs.kernel.org/admin-guide/cgroup-v2.html
- Speedometer 的計時：`../third_party/speedometer/resources/benchmark-runner.mjs`（`third_party.toml` 釘的 `1386415b`）。

# RFC 0261 的細節：影片的畫面進得了 Viz

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

**這些事實怎麼來的**（2026-12-22）：

- 做之前的 machopo 是讀程式和 grep 出來的（`main` 在 `8b5e9782`；F 的 `VideoFrame` 是 `crates/media_ffmpeg/src/video.rs`）。
- Chromium 的是當天的 `main`（約 `18e1811cba`），從原始碼讀的；Firefox、WebKit、Servo 也是當天的 `main`。
- 沒有寫任何原型。標【推論】的是從讀到的東西推出來的，標【照記憶】的沒有查。

## 做之前的 machopo

已經有、用得上的：

| 東西 | 在哪裡 | 怎麼用 |
| --- | --- | --- |
| 號碼、建立、銷毀 | `compositor` 的 `SharedImages`、`ClientSharedImage` | 幾條 raster 的 thread 本來就共用它，解碼的 thread 也能用。最後一個拿著的人放手時送 `DestroySharedImage` |
| 畫進共用記憶體 | `SharedImages::take_buffer`、`Link::wait_region` | 沒有空的 region 就等，通道結束時回 `None` |
| 上傳 | `viz` 的 `GpuContext::stage` | 一行一行從 region 複製進 mapped 的 buffer（每一行補到 256 的倍數），submit 時 GPU 複製進 texture。建立的當下就做，不等有 frame 用它；Viz 沒在畫時也會送出（收完一批訊息就送 `FlushSharedImages`），staging buffer 不會堆著 |
| 額度 | `viz` 的 `SharedImageUsage`、`protocol` 的 `SharedImageLimits`、`browser` 的 `gpu_memory` | 每個 process 的位元組和張數、全部的位元組 |
| layer 的位置 | `compositor` 的 `LayerProperties`、`draw_layer` | transform、clip、effect、圓角、混合都從這裡來，和 layer 是哪一種無關 |
| 自己排 `BeginFrame` | `ProxyImpl::begin_frame`、`wants_begin_frame` | 捲動的動畫和捲軸的淡出已經是「不等 main thread，自己要 `BeginFrame`、自己重畫」 |

缺的（這份補上了）：

- `MAX_SHARED_IMAGE_BYTES` 是 256 × 256 × 4；`check_shared_image` 只認緊密排列的 RGBA。
- `ResourceFormat` 只有 `Rgba8Premul`；`UploadedResource` 只有一張 texture、一個 view；texture 的池子只照大小找，最多留 32 MB。
- shader 只有一個 `fs_main`，取樣一張 texture。pipeline 照（輸出的格式、混合）分。
- `Layer` 只有 `Picture`、`Surface`。

F 的 `VideoFrame` 給的：Y、U、V 各有寬、高和一行一行的 slice，色彩是 H.273 的四個數字（primaries、transfer、matrix、full range）。寬高已經扣掉要裁掉的部分，色度的兩邊除以 2 進位。

## region 的三件事

讀 `crates/ipc/src/endpoint.rs` 和 `core/region.rs` 看到的。只有 tile 時都不是問題：

1. **選塊是「放得下的最短的一塊空的」**（`best_fit`）。影片和 tile 在同一個池子裡，沒有空的 256 KiB 時 tile 會拿走一塊空的影片 region。只佔到 Viz 複製完為止。
2. **給對方寫的 region 不會收回**：GPU process 的 `granted` 只加不減，`Withdrawn` 只能由建 region 的一端送、收的是它自己寫的那種。照畫面的大小要 region 的話，480p 到 4K 各換過一次就累積 1、2、4、8、16 MiB 幾種各好幾塊。
3. **到了上限，等一塊更大的會一直等下去**：`wait_region` 只在開始等時要一次；超過 `peer_region_limit` 時 GPU process 不給、也不說。空出來的都不夠長時，等的人不會醒，直到通道結束。

第 2、3 件加起來：照大小要、又和 tile 共用 64 MiB，會自動換畫質的影片播一陣子之後，解碼的 thread 就會停在那裡（【推論】，沒有實際試）。一律用同一種大小、上限分開算，兩件都不會發生。

各種畫面要多少（4:2:0，行距補到 256 的倍數）：

| 畫面 | 緊密排列 | 補了之後 | 放得下的 region |
| --- | --- | --- | --- |
| 1280 × 720 | 1.4 MB | 1.5 MB | 2 MiB |
| 1920 × 1080 | 3.1 MB | 3.3 MB | 4 MiB |
| 2560 × 1440 | 5.5 MB | 5.5 MB | 8 MiB |
| 3840 × 2160 | 12.4 MB | 12.7 MB | 16 MiB |
| 4096 × 2304 | 14.2 MB | 14.2 MB | 16 MiB |

最大尺寸只限「一邊 8192、總共 4096 × 2304 個像素」時，每一行都補到 256 的倍數不一定放得下：最差的是 1537 × 6140，要 17.3 MB。行距由 renderer 說（`README.md` 的「詳細設計」），放不下時緊密排列就好：同樣的像素數最多 14.2 MB。

16 MiB 的 region 只有寫過的頁面佔實體記憶體：1080p 的影片三塊約 9.5 MB、4K 約 36.5 MB，不是 48 MiB；commit 的量照整塊算，一建好就是 48 MiB（2026-12-23，Windows 11，用 Python 建三塊一樣的 section、各寫一張畫面的量。macOS 和 Linux 的共用記憶體也是碰到才配【推論】，沒有量）。

## 複製要多久

2026-12-22，Windows 11 的開發機，Python 把一塊 `bytearray` 複製到另一塊（各 6 塊輪流，280 次的中位數）：

| 大小 | 中位數 | p95 |
| --- | --- | --- |
| 1080p（3.1 MB） | 0.08 ms | 0.11 ms |
| 4K（12.4 MB） | 0.62 ms | 0.71 ms |

只看數量級：不是真的路（那是一行一行、從共用記憶體到 GPU 的上傳區），1080p 的還可能都在快取裡。60 fps 的一個 frame 是 16.7 ms。整條路的 CPU 在 `progress.md`。

## Chromium 怎麼做

讀的檔案：`third_party/blink/renderer/platform/graphics/video_frame_submitter.{h,cc}`、`video_frame_resource_provider.cc`、`platform/media/video_frame_compositor.h`、`cc/layers/video_frame_provider.h`、`media/gfx/video_resource_updater.cc`、`media/gfx/mappable_shared_image_video_frame_pool.h`、`media/filters/ffmpeg_video_decoder.cc`、`viz/common/quads/texture_draw_quad.h`。

- **每部影片一個 frame sink**：`VideoFrameSubmitter` 自己向 Viz 要 `BeginFrame`、自己送只有一個 quad 的 `CompositorFrame`；網頁用 surface 嵌它。`cc/layers` 裡已經沒有 `video_layer`（以前影片是頁面 compositor 裡的一種 layer），`VideoFrameProvider` 這個介面還在，註解裡也還提到 `VideoLayer`。
- **顯示的一方來問**：`OnBeginFrame` 呼叫 `UpdateCurrentFrame(deadline_min, deadline_max)`，兩個時間是這個 frame 的時間加一個和兩個 vsync 的間隔；回 `false` 就 `DidNotProduceFrame`。送了之後 `PutCurrentFrame`，播放流程藉此知道哪幾張沒顯示到。前一張還沒 ack 時不送下一張。
- **影片最大多大、排幾張**：一邊 32767、總共約 5.4 億個像素（`media/base/limits.h`）；解好的從 4 張開始排，來不及時加到最多 24 張（`media/renderers/video_renderer_impl.cc`）。Firefox 最大 8192 × 4608（`dom/media/VideoLimits.h`）。
- **沒寫色彩的影片**：拆檔案時就猜好，高度不到 720 的當 BT.601，其他的當 BT.709（`media/ffmpeg/ffmpeg_common.cc`；VP9 不猜）。Firefox 也用 720 分（`DefaultColorSpace`），在解碼器那裡。
- **不需要時不要 `BeginFrame`**：`is_rendering_ && ShouldSubmit()`，看不到就停。
- **軟體解碼的畫面**有兩條路：
  - `VideoResourceUpdater::CreateForSoftwareFrame`：要送那一張時，`WritePixelsYUV` 把每個 plane 經過共用記憶體上傳成一張多 plane 的 shared image（`MultiPlaneFormat::kI420`）。
  - `MappableSharedImageVideoFramePool`：解好之後先複製進 CPU 寫得到的 GPU buffer，之後和硬體解碼的一樣只傳號碼。
  - **怎麼選**：先看平台，再看每一張。renderer 啟動時決定要不要用第二條（`render_thread_impl.cc`）：GPU 合成有開，而且 macOS、Linux 預設開，Windows 要系統支援 overlay（`overlay_info.supports_overlays`）才開，Android 預設關。用第二條時，每一張還要：GPU 說得出要換成哪種格式（`VideoFrameOutputFormat`，沒有 NV12 這類的就不行）、像素是 YV12、I420、10 bit 的 4:2:0 或 NV12、可見範圍從偶數的位置開始（`mappable_shared_image_video_frame_pool.cc`）。不符合的原樣放過去，走第一條。
  - 第二條複製時順便把 I420 換成 NV12，換到的是和硬體解碼的畫面同一種 buffer，能交給系統當 overlay【推論：Windows 的條件就是 overlay，程式的註解選格式時也以有沒有 overlay 為理由】。
- **解碼器寫進自己的池子**：FFmpeg 的 `get_buffer2` 給 `FrameBufferPool` 的一塊 process 內的記憶體，不是共用記憶體，所以從解碼器到共用記憶體一樣要複製一次。配置時照 `avcodec_align_dimensions2` 放大；放大出來沒寫過的那幾行不能讓取樣碰到，不然邊緣會混到綠色（它的註解寫的 bug 578868477）。
- **色度的位置**：建 `SkYUVAInfo` 時沒有給 siting，用預設的 `kCentered`。
- **取樣**：最近點或線性，沒有 mipmap（`components/viz/service/display/skia_renderer.cc` 的 `GetSampling`，2026-12-23 讀的）。
- **色彩**：`VideoResourceUpdater` 沒有色彩資訊時當成 BT.601，註解說應該是 709。
- 影片的 quad 是 `TextureDrawQuad` 加一個 `is_video_frame`，不是自己一種。

- **為什麼從 `VideoLayer` 換成自己的 frame sink**：設計文件（「cc::Surfaces for Video」，2017 年 6 月）的兩個目標是 Picture-in-Picture，和換畫面時不用更新整個 compositor、比較省電。M72 的 `media_switches.cc` 裡，Picture-in-Picture 已經預設用 surface，一般的播放還沒有。

## 其他瀏覽器怎麼做

2026-12-22 各自的 `main`，從原始碼讀的。

| | 換一張畫面時 | 誰挑哪一張 | 讀的檔案 |
| --- | --- | --- | --- |
| Firefox | 播放的 thread 經 `ImageBridge`（自己的 thread 和通道）直接送到合成的一方，「不經過 main thread」。頁面的 display list 只放一個 pipeline 的編號，每部影片是一個很小的 pipeline，由合成的一方更新 | 合成的一方：一次收到排隊的好幾張和各自的時間（桌面版全部送），照時間挑，並排好下一次合成。聲音的時鐘有變時，同一張用新的時間重送 | `ImageBridgeChild.h`、`ImageContainer.h`、`VideoSink.cpp`、`AsyncImagePipelineManager.cpp`、`WebRenderImageHost.cpp` |
| Safari（macOS、iOS） | 影片在 GPU process 裡，是系統的影片 layer；GPU process 把它包成一個 hosting context，頁面那邊只拿到 context 嵌進自己的 layer，像素不經過頁面 | 系統的影片 layer【推論】 | `RemoteMediaPlayerProxyCocoa.mm`、`MediaPlayerPrivateMediaSourceAVFObjC.mm` |
| WebKit 的 GTK、WPE 版 | GStreamer 的 thread 把畫面推給頁面的 compositor thread 的一個 proxy，不經過 main thread | 播放流程：時間到了才推 | `MediaPlayerPrivateGStreamer.cpp` |
| Servo | 像素從播放的 thread 直接送去更新同一張圖，但是每一張都另外請 script thread 把元素標成要重畫 | 播放流程 | `media_frame_renderer.rs`、`htmlmediaelement.rs` |

軟體解碼的畫面，其他三件事各家怎麼做：

| | 什麼時候換成 RGB | 共用記憶體 | 什麼時候上傳到 GPU |
| --- | --- | --- | --- |
| Chromium | 畫的時候；GPU 沒有需要的格式時才在 CPU 上先換好 | 直接上傳的那條路：和這個 process 其他要給 GPU 的資料共用，配置時補到 2 MiB 的倍數，沒有影片專用的上限。先複製進 GPU buffer 的那條路：照大小配，大小變了就丟，10 秒沒用到的也丟 | 要送那一張時；另一條路是解好就複製進 GPU 讀得到的 buffer |
| Firefox | 畫的時候（`yuv.glsl`，取樣的範圍夾在畫面裡） | 一張一塊、照大小配，空的最多留 2 塊，大小不同的丟掉。FFmpeg 直接解進共用記憶體（`get_buffer2`） | 畫的時候，從共用記憶體讀；解好就先交過去的是共用記憶體 |
| WebKit 的 GTK、WPE 版 | plane 已經在 GPU 上的在畫的時候換；在一般記憶體裡的，交過來時已經是 BGRA | 不用：影片和 compositor 在同一個 process【照記憶】 | 沒有查 |
| Servo | GStreamer 先換成 BGRA | 一張一份新的，不重複用 | 收到更新時【推論】 |

Safari 的影片是系統的 layer，這三件事都在系統裡，原始碼看不到。讀的檔案除了上面的：Firefox 的 `RenderBufferTextureHost.cpp`、`TextureClientRecycleAllocator.{h,cpp}`、`FFmpegVideoDecoder.cpp`、`yuv.glsl`；Chromium 的 `raster_implementation.cc`、`mapped_memory.{h,cc}`、`shared_memory_limits.h`；WebKit 的 `CoordinatedPlatformLayerBufferVideo.cpp`；Servo 的 `render.rs`。

### 照什麼時間挑哪一張

2026-12-23 各自的 `main`：

- **Chromium**：`VideoFrameSubmitter::OnBeginFrame` 把 `frame_time` 加一個到兩個間隔當成這個 frame 顯示的時段，`VideoRendererAlgorithm::Render` 挑。先算每一張該顯示幾次（cadence），偏太多時改挑蓋住這個時段最多的，再不行挑最近的。時間都是 `base::TimeTicks`。
- **Firefox**：`WebRenderBridgeParent` 開始合成時讀 `TimeStamp::Now()`，`ImageComposite::ChooseImageIndex` 挑時間不晚於它的最後一張。選到的或下一張離合成的時間不到 1.5 ms 時，下一次把影片的時間往前或往後偏 1 ms（`UpdateBias`），註解的理由是抖動會讓很多張重複或跳過。每一張的時間是 `VideoSink` 用聲音的時鐘現在的位置和讀它的時刻換算的。

一次交幾張、怎麼回報：

- **Chromium** 排隊的都在 renderer（最多 24 張，`kAbsoluteMaxFrames`），一次只交一張；每部影片的 frame sink 各自收到每個 frame 顯示了沒有。
- **Firefox** 桌面版把排隊的全部送去（`media.video-queue.send-to-compositor-size`；軟體解碼排隊的目標是 10 張，`media.video-queue.default-size`）。每張第一次合成時回報一次，同一次合成的照 process 併成一則（`ImageBridgeParent::NotifyImageComposites`），帶著那一張的號碼、它的時間和第一次合成的時刻。

暫停時：

- **Chromium** 停掉顯示的一方（`VideoRendererImpl::StopSink`），時間停了之後 `VideoRendererAlgorithm::Render` 一直回目前這一張。拖曳時清掉排隊的（`Flush`）。
- **Firefox** 重送一份只有一張的清單（`VideoSink::SetPlaying`）：先跳過時鐘已經走過的，註解的理由是暫停時不要回到比正在顯示的早的一張。

影片元素搬到別的文件時：

- **Chromium** 丟掉播放器、從頭載入（`HTMLMediaElement::DidMoveToNewDocument`）。只有搬進、搬出自己開的 Document Picture-in-Picture 視窗時留著播放器（`ShouldReusePlayer`），把影片的 frame sink 改接到新的視窗。
- **Firefox** 的畫面走 `ImageBridge`，一個 process 一條，不綁在頁面上。元素會不會接著播沒有查。

## 沒選的做法

`README.md` 的第 2 到 5 條選了什麼、和什麼比。

### 1. 誰把影片的畫面交給 Viz

| | A：頁面的 compositor（影片 layer） | B：每部影片一個 frame sink（Chromium） | C：頁面只留位置，播放流程直接告訴 Viz 換哪一張（Firefox） |
| --- | --- | --- | --- |
| 換一張畫面 | 頁面的 quad 清單重送一次 | 只送一個 quad | 只送「這部影片接下來是這幾張、各在什麼時間」 |
| 頁面在 raster 時 | 影片跟著等：compositor thread 同步 raster | 不受影響，但是要多一條 thread 來送 | 不受影響，用播放流程自己的 thread |
| 和頁面一起捲動、裁切 | 同一個 frame，一定對得上 | 位置在頁面的 frame，內容在影片的；大小改變時要對齊兩邊的 surface | 位置在頁面的 frame，圖片照頁面給的框縮放，沒有 surface 要對齊 |
| 誰挑這個 frame 顯示哪一張 | compositor 問播放流程 | 影片的 thread 收 `BeginFrame` 時問播放流程 | Viz 照時間挑 |
| 要改的 | `compositor`、`viz`、`protocol` | 再加上 `browser`、`renderer`：renderer 要向 Browser 要 `FrameSinkId`，Browser 登記、給 Viz `SinkGrant::Own` 和 `Embed`、影片不見時 `Retire`、GPU process 重開時重送；每個 renderer 的上限；hit test 不能進去 | `compositor`、`viz`、`protocol`：compositor 的部分比 A 少（不排影片的 `BeginFrame`），Viz 的多（記著每部影片的幾張、照時間挑、回報顯示了哪一張） |
| 規模 | S | M | S 到 M【推論】 |

選 C（第 2 條）。原本的看法是 A，看過其他瀏覽器之後改的：

- Chrome、Firefox 和 Safari 換畫面都不經過頁面的 compositor；WebKit 的 GTK、WPE 版像 A。Chrome 從 A 換成 B，寫下的理由是 Picture-in-Picture 和省電，不是卡頓；它的 raster 不在 compositor thread 上，machopo 的在，A 的弱點對 machopo 更大。
- C 有 B 的好處，沒有 B 最大的一塊：影片的編號只在自己的 frame sink 裡有意義，和 shared image 的號碼一樣檢查，不用 Browser 授權。
- Viz 每次都整個重畫（沒有用 `damage_rect`），影片換了只要設 `needs_draw`，不用另外算哪裡髒了。
- Viz 照什麼時鐘挑、一次送幾張、怎麼取消已經送的、換了 frame sink 怎麼辦：第 10 到 13 條。
- 播放流程看到的介面和 A 不同（把接下來的幾張交出去，不是等人來問），所以先做 A、之後再換成 C 的話，V 要跟著改。

### 2. 什麼時候換成 RGB

| | A：畫的時候 | B：上傳時先畫成一張 RGBA |
| --- | --- | --- |
| GPU 的記憶體（1080p 一張） | 3.1 MB | 換完是 8.3 MB |
| GPU 的工作 | 一次畫完，多取樣兩張 texture | 每張多一個整張的 pass，沒顯示到的也做 |
| 要改的 | shader 多一個進入點、bind group 多一種、`Material` 多一種 | 只有上傳那一段；quad、shader、合成都不變 |
| 之後 | L2 的 NV12 多一種取樣；L3 交給系統的就是同一張 | L2 也要先換一次；L3 要另外留著原本的 YUV |

選 A（第 3 條；Chromium、Firefox 也是，先換好的是 Servo）。B 便宜在 `viz` 改得少，但是硬體解碼的重點就是不要多複製一次，到 L2 就要改成 A。

### 3. 共用記憶體怎麼分

| | A：影片另外算，一律 16 MiB、最多 3 塊 | B：切成 256 KiB 一條一條，和 tile 共用 | C：照大小要，`ipc` 加「還回去」 |
| --- | --- | --- | --- |
| 訊息 | 一張一則 | 1080p 一張約 13 則，4K 約 50 則 | 一張一則 |
| 記憶體 | 最多多 48 MiB | 不多 | 剛好 |
| 之後讓解碼器直接解進去 | 可以 | 不行，一個 plane 要連在一起 | 可以 |
| 要改 `ipc` | 可能多一個設定 | 不用 | 核心、`soundness.md`、fuzzer；和路線圖的 K 動到同一段 |
| 其他 | | 影片和 tile 互相搶；一張可能只到了一半 | |

選 A（第 4 條）。Chromium 和 Firefox 都是照大小配、不合的就丟（C），它們丟得掉；machopo 的 region 給出去就收不回來，要先改 `ipc` 的核心。A 用固定的大小避開這件事，代價是位址空間和 Windows 的 commit，不是實體記憶體。

3 塊只夠「複製完就還」。之後讓 FFmpeg 直接解進 region（Firefox 的做法）時，解碼器會拿著當參考的畫面不放，塊數要重算，那時多半要改成 C：V 評估。

### 4. 什麼時候上傳

第 1 項選了 C，所以像素一定在顯示之前就交給 GPU process。還要選的是到了那裡之後，什麼時候從共用記憶體上傳到 GPU。

| | A：到了就上傳 | B：先留在共用記憶體，畫到那一張時才上傳（Firefox） |
| --- | --- | --- |
| 共用記憶體 | 上傳完就空出來，3 塊夠用 | 排隊的每一張佔一塊，到它顯示完為止 |
| GPU 的記憶體 | 排隊的幾張都在 GPU 上 | 只有顯示的一、兩張 |
| 來不及顯示的 | 白上傳 | 不會上傳 |
| 畫那個 frame 時 | 只取樣 | 多一次複製：1080p 約 0.1 ms、4K 約 0.6 ms |
| 和現在的 tile | 同一條路 | 要另外寫，region 的歸還也不同 |
| 和硬體解碼 | 一樣：交過去就是 GPU 上的一張 | 兩種畫面、兩條路 |

選 A（第 5 條）。Chromium 的第一條路是第三種，要送那一張時才複製和上傳：它挑的那一方在 renderer，選了 C 就用不上；第二條路解好就複製，和 A 接近。

# `media_ffmpeg` 的 soundness

這份文件說明 `media_ffmpeg` 為什麼是 safe 的：要保證什麼、相信 FFmpeg 什麼、每一處 `unsafe` 靠什麼成立，以及升級 FFmpeg 時要重看什麼。API 見 `README.md`。

## 要保證的

**用這個 crate 的 safe 程式，不管怎麼用、不管封包裡是什麼，都不會造成 undefined behavior，只要 FFmpeg 守住下面「相信 FFmpeg 的」那幾條，Linux 上還有「相信系統的 FFmpeg 的」，由顯示卡解時還有「相信 libva 和驅動的」。** 已知有一條系統的 FFmpeg 沒有完全守住：交出去的 H.264 的畫面，見「已知的例外」。

FFmpeg 自己的記憶體錯誤（解析壞資料時越界）不在這個保證裡，也沒有辦法在這一層擋：解碼在 renderer 裡做，靠 renderer 的 sandbox 關住。顯示卡解的（`d3d12.rs`、`vaapi.rs`、`system/vaapi.rs`）在 GPU process 裡做，解析也是 FFmpeg（Linux 的 H.264 是系統的那一份），靠 GPU process 的 sandbox；驅動的錯誤也一樣不在保證裡。

封包、extradata 和 FFmpeg 從它們讀出來的每一個數字（大小、行寬、sample 數）都當成不可信的。

## 相信 FFmpeg 的

對的是 `grempreg.txt` 釘住的那一版（FFmpeg 9.1，只有 VP9 和 Opus）；讀過的地方寫在後面。

| | 假設 | 看過的地方 |
| --- | --- | --- |
| A1 | `avcodec_receive_frame` 成功時，`AVFrame` 的 `buf[]` 每個不是 null 的都是這個 frame 拿著的參考，指到 `size` 個位元組；放掉參考之前記憶體都在，解碼器關掉也一樣 | `libavutil/buffer.c`、`frame.c` |
| A2 | 參考計數是 atomic 的，可以在任何 thread 放掉 | `libavutil/buffer.c` |
| A3 | 交出去的畫面和聲音，FFmpeg 之後只讀不寫 | `libavcodec/vp9.c`、`opus/dec.c` |
| A4 | 交出去的每個位元組都寫過（沒有未初始化的）：pool 的記憶體配置時就清成零 | `libavcodec/get_buffer.c` |
| A5 | 讀壓縮資料時，最多讀到結尾之後 `AV_INPUT_BUFFER_PADDING_SIZE`（64）個位元組 | `libavcodec/packet.h`、`defs.h` 的說明 |
| A6 | 一個 `AVCodecContext` 可以在不同的 thread 之間換手，只要不同時用；它自己開的 thread 由它自己同步，不在呼叫之外寫使用者的那個 `AVCodecContext` | `libavcodec/pthread_frame.c` |
| A7 | `av_log_set_level` 是 atomic 的寫入 | `libavutil/log.c` |
| A8 | `av_hwdevice_ctx_init` 之後，`AVHWDeviceContext` 拿著我們給的 device 的一個參考，成功或失敗都由它放掉（只放一次） | `libavutil/hwcontext_d3d12va.c` 的 `d3d12va_device_uninit`、`hwcontext.c` |
| A8a | VA-API 的 `AVHWDeviceContext`：最後一個參考放掉時叫一次 `free`，在最後一次用 display 之後，init 失敗也一樣；別人給的 display 它自己不 `vaTerminate`；`user_opaque` 只留著，不讀也不寫 | `libavutil/hwcontext.c` 的 `hwdevice_ctx_free`、`hwcontext_vaapi.c` 的 `vaapi_device_init`、`vaapi_device_uninit` |
| A9 | 格式是 `AV_PIX_FMT_D3D12` 的 frame，`data[0]` 指到一個 `AVD3D12VAFrame`，和它的 texture、fence 都由 `buf[0]` 拿著；交出去之後 `texture`、`sync_ctx` 的欄位不再改 | `libavutil/hwcontext_d3d12va.c`、`libavcodec/d3d12va_decode.c` |
| A9a | 格式是 `AV_PIX_FMT_VAAPI` 的 frame，`data[3]` 是 surface 的編號（不是位址）；`buf[0]` 拿著它，全部放掉之前 FFmpeg 不拿它解別的，也不銷毀；`hw_frames_ctx` 拿著它的 device（A8a），所以 frame 還在時 display 一定在 | `libavutil/hwcontext_vaapi.c` 的 `vaapi_get_buffer`、`vaapi_buffer_free`、`hwcontext.c` 的 `av_hwframe_get_buffer` |
| A9b | `get_format` 答應過一次的解碼器，surface 從頭到尾是同一批（一個 `AVHWFramesContext`），到解碼器和最後一張畫面都放掉才銷毀 | `libavcodec/decode.c` 的 `ff_get_format`、`ff_decode_get_hw_frames_ctx`；VP9 換大小時才再問，我們那時說不要 |
| A10 | `get_format` 只在呼叫 `avcodec_send_packet`、`avcodec_receive_frame` 的 thread 上、在呼叫之中被叫（`thread_count` 是 1）；給的清單以 `AV_PIX_FMT_NONE` 結尾 | `libavcodec/decode.c` 的 `ff_get_format` |
| A11 | 還在解的畫面隨時可以放掉：重用它的 texture 之前，FFmpeg 先等它的 fence；解碼器關掉、換大小或重建時，先等自己的 queue 做完，才放掉 texture 和 command list | `libavcodec/d3d12va_decode.c` 的 `ff_d3d12va_common_end_frame`、`ff_d3d12va_decode_uninit` |

## 相信系統的 FFmpeg 的

只有 Linux，H.264 和 AAC 用（`system/`），用 CPU 解的在 renderer 裡，由顯示卡解的 H.264 在 GPU process 裡。它是使用者裝的，執行時才載入，版本不是我們決定的，也可能自己改過，所以盡量不靠它的 struct 長什麼樣子：只讀寫每一版都在同一個地方的欄位，其他的叫它的函式去設、去問；由顯示卡解時要設的三個沒有函式可以叫，照版本記它在哪裡（S7）。只認得下面這幾版，別的當作沒有。

| | 假設 | 看過的地方 |
| --- | --- | --- |
| S1 | `libavcodec.so` 的 60 到 63（配 `libavutil.so` 的 58 到 61，FFmpeg 6 到 9）裡這些名字的函式，型別就是 `library.rs` 的表寫的 | 主版號不變就保證介面相容（`doc/APIchanges` 開頭）；6.1.2、7.1.2、8.1、9.1 的標頭檔 |
| S2 | `AVPacket`、`AVFrame`、`AVCodecParameters` 的開頭在這四版都和 `PacketStart`、`FrameStart`、`ParametersStart` 一樣，都由它自己的函式配置（所以後面多長都沒關係） | 對著四版的標頭檔各編一個程式印出位置；9.1 的另外在編譯時和綁定比對 |
| S3 | A1 到 A7 對它也成立。**A3 在 H.264 有一個例外**，見「已知的例外」 | 同樣的檔案，加上 H.264 的 `h264_slice.c` 和 AAC 的 `aacdec.c`，6.1.2、7.1.2、8.1、9.1；OpenH264 的是 `libavcodec/libopenh264dec.c`：每張都複製到新的一塊 |
| S4 | `AVCodecContext` 的第一個欄位是說明它有哪些選項的 `AVClass`，所以可以拿去叫 `av_opt_*`；沒有的選項、不行的值是錯誤 | `libavcodec/avcodec.h`、`libavutil/opt.c` |
| S5 | `av_frame_get_plane_buffer` 給的是 null，或 frame 拿著的參考；聲音超過聲道數的是 null | `libavutil/frame.c` |
| S6 | `avcodec_parameters_to_context` 複製 `extradata`，自己補後面的零；`avcodec_parameters_free` 用 `av_freep` 放掉我們放進去的 | `libavcodec/codec_par.c` |
| S7 | `AVCodecContext` 的 `get_format`、`hw_device_ctx` 和 `AVHWDeviceContext` 的 `hwctx` 在 `library.rs` 的 `Places` 寫的位置，61 到 63 同一組、60 另一組；`AVCodecContext` 的 `opaque` 每一版都在 48，FFmpeg 不讀也不寫；VA-API 的 `hwctx` 指到的 struct，第一個欄位是 display | 對著四版的標頭檔各編一個程式印出位置；61 到 63 的在編譯時和綁定比對；測試看裝著的那一版（`get_format` 一開始是它自己的 `avcodec_default_get_format`） |
| S8 | 用我們給的 display 做的 `AVHWDeviceContext`，自己不 `vaTerminate`；沒有設 `free` 就什麼都不叫 | `libavutil/hwcontext.c`、`hwcontext_vaapi.c`，四版 |
| S9 | A9a、A9b 和 A10 對它也成立。H.264 再問 `get_format`，只在一組參數的大小、位元深度、取樣、色彩空間或像素形狀變了，或驅動不接受時 | `libavcodec/decode.c`、`h264_slice.c` 的 `h264_init_ps`、`h264_slice_header_init`，四版 |
| S10 | 它連結的 `libva.so.2` 就是我們載入的那一個，所以 display 可以給它 | 同一個 process 裡 `dlopen` 照 soname 只載入一份 |

它的記憶體錯誤一樣不在保證裡，由 renderer 和 GPU process 的 sandbox 關住。載入它時跑的程式（它和它用到的函式庫的 constructor）是使用者裝的，在進 sandbox 之前跑，和執行檔連結的系統函式庫一樣。

## 相信 libva 和驅動的

只有 Linux。libva 是系統的，執行時才載入（`libva.rs`），驅動由它載入；版本不是我們決定的，所以只列哪一版都該成立的。

| | 假設 | 為什麼相信 |
| --- | --- | --- |
| V1 | `libva.so.2`、`libva-drm.so.2` 裡這些名字的函式，型別就是編 FFmpeg 用的標頭檔寫的 | `.so.2` 就是保證介面相容；標頭檔和我們寫的型別在編譯時比對 |
| V2 | `vaGetDisplayDRM` 給的 display 和 thread 無關，只借用檔案描述符的編號，不關它 | libva 的 `va/drm/va_drm.c` |
| V3 | 說自己是 `Mesa Gallium driver`、`Intel iHD driver` 的驅動，好幾條 thread 可以同時叫它，同一個 display 上也行；libva 自己在開好之後不改 display | `va/va.h` 的「Multithreading Guide」要求每個驅動都這樣，但不是每個都做到：Chromium 的 `IsThreadSafeDriver` 只對這兩個不加鎖。Mesa 的 `src/gallium/frontends/va/surface.c` 改驅動共用的東西時都拿驅動的鎖 |
| V4 | 成功的 `vaExportSurfaceHandle` 給的描述符是我們的，之後由我們關；描述符還在，那塊記憶體就在，surface 先銷毀也一樣 | `va/va_drmcommon.h` 的說明；記憶體由核心的 dma-buf 計數 |
| V5 | 還在解的 surface 可以拿去解下一張，或在它的 context 銷毀之後銷毀：驅動自己排先後，記憶體留到顯示卡做完 | FFmpeg 一直這樣用（`libavcodec/vaapi_decode.c` 重用、銷毀之前都不等）；先銷毀 context 是 `va/va.h` 的「Contexts and Surfaces」要的，FFmpeg 也守著 |
| V6 | 一個 surface 從建立到銷毀都是同一塊記憶體、同一種排法，所以同一個解碼器的 surface 編號一樣時（A9b），之前匯出的 dmabuf 就是它。不成立時畫出來的是別張畫面，不影響記憶體安全 | GStreamer 的 `gstvaallocator.c` 一個 surface 只匯出一次、之後一直用那個描述符，不分驅動；Mesa 的 `vlVaGetSurfaceBuffer` 只在還沒有時配置 |

## 我們守的

| | 不變式 | 怎麼守 |
| --- | --- | --- |
| I1 | 函式庫和綁定是同一次編的 | 在同一個壓縮檔裡，SHA-256 相符才解開；測試比對 `avcodec_version()` 和綁定的版本號 |
| I2 | 給 FFmpeg 的壓縮資料後面有 64 個零 | 封包用 `av_new_packet`、extradata 用 `av_mallocz` 配置，複製進去；不把呼叫者的 slice 交給 FFmpeg |
| I3 | 交出去的每一列、每一段都完全在這個 frame 拿著的同一個 buffer 裡 | `rows_in` 是產生 `Rows` 的唯一地方，自己的和系統的 FFmpeg 都經過它，用 checked 的運算檢查（`within`）；行寬是負的、比一列短、溢位都拒絕。聲音另外檢查 `f32` 的對齊 |
| I4 | 看大小、格式、聲道數用的是這一張自己的 | `VideoFrame::new`、`AudioFrame::new`、`SystemVideoFrame::new` 每次從 `AVFrame` 讀，不看解碼器的、不看上一張的；讀完之後 `AVFrame` 不再變（沒有給出 `&mut`）。例外是系統的 FFmpeg 的取樣率，在每個版本的位置不同，問的是解碼器：只拿來說給用的人聽，不拿來算位置或長度 |
| I5 | 指標不會活得比記憶體久 | `VideoFrame`、`AudioFrame`、`SystemVideoFrame` 把 frame 和指標放在一起；給出去的 slice 借用它們的生命週期 |
| I6 | 同一個解碼器不會同時用 | `Context`（兩個都是）是 `Send`、不是 `Sync`，每個呼叫 FFmpeg 的方法都要 `&mut self` |
| I7 | 沒有開成功的 `AVCodecContext` 不會拿去解碼，也不會漏放 | `Context::new` 配置完就包成 `Context`，失敗時由 `Drop` 放掉 |

## 每一處 `unsafe`

| 檔案 | 在哪裡 | 為什麼成立 |
| --- | --- | --- |
| `context.rs` | `unsafe impl Send for Context` | A6、I6 |
| `context.rs` | `find` | 只給一個數字，拿到的是 FFmpeg 自己的常數，或 null（變成 `None`） |
| `context.rs` | `Context::new`、`set_extradata`、`drop` | 配置之後檢查 null；開之前沒有別人拿著它，可以改欄位（A7 是關掉 log）；extradata 照 I2，由 context 放掉；`drop` 之後不再用（I7） |
| `context.rs` | `send`、`finish`、`receive`、`flush` | 開好的解碼器（I7），`&mut self`（I6）；封包照 I2；`receive` 給的是自己剛配置、空的 `AVFrame` |
| `context.rs` | `picture_size`、`opaque` | 只在兩次呼叫之間讀自己的 struct（A6） |
| `context.rs` | `Packet` 的 `of`、`drop` | 自己的 `AVPacket`，每一包一個；只複製 `av_new_packet` 配置的長度 |
| `frame.rs` | `RawFrame` 的 `new`、`fields`、`drop` | 自己的 `AVFrame`；只有 `receive` 經過 `as_ptr` 寫它，在交出去之前 |
| `frame.rs` | `RawFrame` 的 `Send`、`Sync` | A2、A3；`&RawFrame` 只讀 |
| `frame.rs` | `RawFrame::rows` | 讀 `buf[]` 指到的 `AVBufferRef`（A1）；檢查在 `rows_in`，它自己沒有 `unsafe` |
| `frame.rs` | `Rows` 的 `Send`、`Sync`、`get` | I3；`get` 是 `unsafe fn`：呼叫的人保證 frame 還在（I5）；A3、A4 |
| `video.rs` | `VideoPlane` 的 `of`、`row` | `of` 是 `unsafe fn`：呼叫的人保證 frame 活得比它久，`VideoFrame`、`SystemVideoFrame` 都借用自己（I5） |
| `memory.rs` | `give_large_blocks_back` 的 `mallopt` | 只有 Linux 的 glibc。man page 說它不是 thread-safe；它在 lock 裡改 glibc 自己的兩個數字（`mp_.mmap_threshold`、`mp_.no_dyn_threshold`），而 `free` 本來就在任何 thread、不加 lock 改第一個、讀第二個（2.44 的 `malloc/malloc.c`）。兩個數字只決定下一塊記憶體從哪裡來，碰巧同時改到時最多是這次的設定沒有用，下一次開解碼器會再設 |
| `audio.rs` | `AudioFrame` 的 `Send`、`Sync`、`samples` | I3、I5、A2 到 A4；任何 bit 都是合法的 `f32` |
| `system/library.rs` | `Opened` 的 `open`、`symbol`，`Functions::of` 的 `transmute` | 名字是字串常數；null 的函式庫不拿去 `dlsym`；開了就不關，函式指標一直有效；少了任何一個函式就當作沒有。`RTLD_LOCAL`，而且執行檔不把自己的 FFmpeg 的名字給動態連結器看（測試看著），兩份不會叫到對方的。型別照 S1 |
| `system/library.rs` | `av_log_set_level` | A7 |
| `system/decoder.rs` | `Context` 的 `Send`、`new`、`drop`、`send`、`finish`、`receive`、`flush` | 和 `context.rs` 的同樣理由（I6、I7），對系統的 FFmpeg（S3）；`Context` 的內容只有 `decode_on` 和 `system/vaapi.rs` 的 `get_format` 碰 |
| `system/decoder.rs` | `set_extradata` | 自己的 `AVCodecParameters`，兩個 null 都檢查；欄位照 S2，`extradata` 照 I2 用 `av_mallocz` 配置，之後照 S6 放掉 |
| `system/decoder.rs` | `Options` 的 `set`、`set_flag`，`sample_rate` | S4；選項在開之前設；問取樣率時寫的是自己的 `i64` |
| `system/decoder.rs` | `Packet` 的 `of`、`drop`，`Frame` 的 `new`、`fields`、`drop`、`Send`、`Sync` | 和 `context.rs`、`frame.rs` 的同樣理由，欄位照 S2 |
| `system/decoder.rs` | `Frame::buffer` | S5；給的參考借用 `Frame` |
| `system/decoder.rs` | `Options::decode_on` | 還沒開的 context，開之前沒有別人拿著它；三個位置照 S7。`hw_device_ctx` 本來是 null，交給它的參考之後由它放掉 |
| `system/h264.rs` | `SystemVideoFrame::planes` | 借用自己（I5） |
| `system/vaapi.rs` | `Device` 的 `new`、`into_raw`、`drop` | `new` 是 `unsafe fn`：呼叫的人保證 display 比用到它的都活得久。配置之後檢查 null；init 之前沒有別人拿著它；位置照 S7。參考交出去之後不再放，沒交的由 `Drop` 放 |
| `system/vaapi.rs` | `VaapiH264Decoder::new` | display 一定在（S8）：用到 device 的只有這個 context 和它給的 frame，而解碼器、每個 frame 各拿一份 `Arc<VaDisplay>`，欄位的順序讓它在 context、frame 之後才放 |
| `system/vaapi.rs` | `get_format` | A10（S9），所以那時沒有別人在讀寫 context；`opaque` 照 S7，只有它自己改，null 是還沒問過。清單讀到 `AV_PIX_FMT_NONE` 為止 |
| `system/vaapi.rs` | `VaapiH264Frame::wait` | 編號照 A9a 讀，格式先檢查，`VASurfaceID` 放不下的拒絕；叫 libva 時 frame 和 display 都在手上。沒等就丟掉的照 V5 |
| `hardware.rs` | `DeviceContext` 的 `new`、`into_raw`、`drop` | `new` 是 `unsafe fn`：呼叫的人保證 `hwctx` 的型別就是那個種類的，而且 `set` 之後可以 init。配置之後檢查 null；init 之前沒有別人拿著它，可以改欄位。參考交給 codec 的 context 之後由它放掉，沒交的由 `Drop` 放 |
| `hardware.rs` | `get_format` | A10，所以那時沒有別人在讀寫 context；`opaque` 是 `new` 在 FFmpeg 拿到 context 之前放的 `IsForGpu`，之後只有 `get_format` 自己改，改成 null（VP9 換了大小）。所以轉回 `Option<IsForGpu>`：null 就是 `None`，不是 null 的是同一個型別的函式指標。FFmpeg 只保留這個欄位，不讀也不寫 |
| `d3d12.rs` | `device_context` | 型別照種類（`AV_HWDEVICE_TYPE_D3D12VA`）；device 的參考照 A8 |
| `d3d12.rs` | `UnfinishedVideoFrame::new` | 格式先檢查，再照 A9 讀；null 都拒絕；texture 和 fence 各拿自己的參考，之後和 frame 無關。texture 要等 `wait` 等到 fence 之後才拿得到（`D3d12VideoFrame`）；沒等就丟掉的照 A11 |
| `d3d12.rs` | `wait_for` | `SetEventOnCompletion` 不給 event，就是等到為止；兩個呼叫都可以在任何 thread 上叫 |
| `libva.rs` | `libva!` 的轉接（`#[unsafe(no_mangle)]` 的函式、`Libva::load` 的 `transmute`） | FFmpeg 叫的 `va*` 由這裡定義，每個只轉給系統的 libva 的同一個函式，參數原樣；找不到就回錯（V1）。型別對不上標頭檔的不能編譯。名字只給靜態連結進來的 FFmpeg：執行檔不把它們給動態連結器看（測試看著），所以 libva 和驅動自己叫的不會繞回這裡 |
| `libva.rs` | `open_library`、`symbol` | 名字是字串常數；null 的函式庫不拿去 `dlsym`（那會找到整個 process 的）；開了就不關，函式指標一直有效 |
| `libva.rs` | `VaDisplay::open`、`has_decoder_of`、`drop` | 描述符在 display 之後才關（欄位的順序，V2）；null 的 display 不往下用；驅動給的字串檢查 null，在 display 還在時複製；清單先配置驅動說的最多幾個，才讓它寫；`vaTerminate` 只在最後一個 `Arc` 放掉時叫一次，沒有驅動的也一樣 |
| `libva.rs` | `VaDisplay` 的 `Send`、`Sync` | V2、V3：`open` 只交出已知可以的驅動 |
| `vaapi.rs` | `device_context`、`let_go` | A8a：context 自己拿一份 `Arc<VaDisplay>`（`Arc::into_raw`），`free` 時放掉（`Arc::from_raw`），剛好一次。所以 FFmpeg 還會用到 display 時它一定在 |
| `vaapi.rs` | `UnfinishedVideoFrame::new`、`wait` | 格式先檢查，再照 A9a 讀編號，`VASurfaceID` 放不下的拒絕；叫 libva 時 frame 和 display 都在手上。沒等就丟掉的照 V5 |
| `vaapi.rs` | `memory_of` | `unsafe fn`：呼叫的人保證 surface 是這個 display 的，而且還在。描述用的 struct 是數字，可以先清成零；匯出的描述符馬上交給 `Nv12Memory::of` |
| `vaapi.rs` | `wait_for_writers` | `poll` 一個自己的 `pollfd`，描述符借用著，呼叫完才還 |
| `vaapi.rs` | `Nv12Memory::of` | `unsafe fn`：呼叫的人保證描述符是剛匯出的（V4）。驅動說的每個數字都檢查過才用：幾塊記憶體、哪一塊、幾層。每個描述符馬上包成 `OwnedFd`，不要的也會關 |

## 已知的例外

只有 Linux，系統的 FFmpeg 用自己的解碼器解 H.264 時（OpenH264 沒有這個問題）：S3 說的 A3 有一種情況不成立，畫面交出去之後又被寫。這是 FFmpeg 的 bug，2026-12-22 決定等上游：2026-12-22 的 `master` 和支援的每一版都有，而且那一份不是我們編的，修不了。

**什麼時候發生**：H.264 可以把一張畫面拆成兩半（field：單數行一半、雙數行一半）分開送。連續少了兩個以上的一半之後，FFmpeg 會把單獨的一半先交出去，而另一半如果隨後來了，就畫進**已經交出去的那一張**：`h264_field_start` 用 `DELAYED_PIC_REF` 判斷「已經交出去、不能再畫」，但是這樣交出去的畫面沒有那個記號。一般的影片碰不到（MP4 把兩半放在同一包），惡意的網頁做得出來。

**後果**：那一張的單數行或雙數行換成新的內容。寫的地方還在同一塊記憶體裡，不會越界，也不會寫到放掉的記憶體（FFmpeg 自己拿著參考）；大小、行寬不變（I4）。但是照 Rust 的規則，拿著 `row` 給的 slice 時內容變了，或另一個 thread 同時在讀，是 undefined behavior，所以上面的保證少了這一種。

**用的人要守的**：畫面的內容只當成顏色，複製或上傳，不拿來算位置或長度，也不假設讀兩次會一樣。

`tests/it/h264_fields.rs` 的 `a_field_given_out_alone_may_get_its_other_half` 看的是這一種：裝著的那一版修好了也過。`a_picture_given_out_stays_as_it_was` 的六百組隨機的串流確認沒有更糟的（最多變一半）。支援的每一版都修好之後，這個例外才能拿掉。

## 升級時

換 `grempreg.txt` 之前：

1. 對著新版重看「相信 FFmpeg 的」每一條，特別是 A3：VP9 有沒有多出重用 frame 的地方。
2. `AVFrame`、`AVPacket`、`AVCodecContext` 我們用到的欄位的說明有沒有改。
3. 新的 `unsafe` 或改了論證：更新這份的表。

系統的 FFmpeg 出了新的主版號時（`VERSIONS` 沒有的，那時 Linux 上播不了 H.264 和 AAC）：對著它的標頭檔重看 S1、S2、S7，照「相信系統的 FFmpeg 的」每一條看過那一版的檔案（S3 的 A3 看 `libavcodec/h264_slice.c` 的 `h264_field_start`、`h264_select_output_frame`），再加進 `VERSIONS`；拿那個版本跑 `cargo test -p media_ffmpeg` 和 `shell` 的 `renderer_sandbox`。

測試守不住、要人看的：A2、A3 和 A6 的同步（工具看不到 C 那一側的 data race）；A8a 到 A11、S8 到 S10（CI 上沒有會解碼的顯示卡）；V3（Mesa 或 Intel 的驅動換了鎖的做法時）。

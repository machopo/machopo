# RFC 0265：硬體解碼，共用的部分和 Windows 的 H.264

- 開始日期：2026-12-24
- 狀態：🚧 已排程：2026-12-24
- 細節：`details.md`；進度：`progress.md`

## 摘要

[RFC 0258](../0258-media-roadmap/README.md) 路線圖的 H 和 L2 的第一份。`<video>`（[RFC 0264](../0264-video-element/README.md)）的 H.264 交給顯示卡解：renderer 拆好檔案，把壓縮的封包直接送給 GPU process，解好的畫面留在 GPU 上，Viz 直接拿來合成。CPU 不解碼也不搬像素，4K 才播得順，也省電。顯示卡做不到的時候（格式、機器、壞了）照舊由 renderer 的 FFmpeg 解。

這份做三個平台共用的部分（訊息和上限、Viz 收得下已經在 GPU 上的畫面、壞了怎麼換成軟體）和 Windows 的 H.264。Windows 的 VP9、macOS、Linux 各自再開一份，沒做到之前照舊軟體解碼。

解碼器在 GPU process，H.264 由 FFmpeg 解析，像素由顯示卡經過 Direct3D 12 解，用的就是 Viz 的 device；解好的畫面不複製，Viz 直接取樣（「已決定的事項」）。原型在和 machopo 的 GPU process 一樣的 sandbox 裡逐張比過約 11 萬張，都和軟體解的相同；只試過一張 AMD 的顯示卡。

## 動機

現況（數字是開發機 i9-13900K、RX 7900 XTX 上的，`details.md` 的「要多久」）：

- **只有軟體解碼**：1080p 60 fps 約佔一個 CPU 的 13%，4K 60 fps 約 23%（試的那部 4K 比真的影片好解）。解好的像素還要複製進共用記憶體、再上傳到 GPU（RFC 0261 量的，連同合成：1080p 60 fps 14%，4K 30 fps 21%）。一般的筆電慢好幾倍：4K 播不順，1080p 耗電。
- **同樣的影片由顯示卡解**，1080p 和 4K 都只剩約 4%，像素不經過 CPU。
- Viz 只收得下從 CPU 上傳的畫面；網頁的影片資料沒有路可以到 GPU process。

目標：

1. Windows 上 H.264 的 `<video>` 預設用硬體解碼。網頁和使用者看到的和軟體解碼一樣，只是順、省電。
2. 解好的畫面不經過 CPU。
3. 硬體不支援、出錯、卡住、GPU process 重開時換成軟體，影片接著播，最多停一下；只有驅動自己卡住、Windows 也沒發現時會停 10 秒（第 9 條）。
4. 解碼器卡住時，頁面照樣畫；它把 device 弄壞時，所有分頁重畫一次（約 0.2 秒），一次執行最多一次。
5. 網頁送進 GPU process 的每一種東西都有檢查和上限。
6. 共用的部分給之後的平台和格式直接用：多一個平台只多「怎麼解」和「畫面怎麼給 Viz」。

**不在範圍內**：

- Windows 的 VP9：用它的主要是 YouTube，先要有 MSE（路線圖的 S）。解析也是 FFmpeg，元件這次就編進 release，到時候加上去不大。
- macOS（VideoToolbox）、Linux（VA-API 或 Vulkan Video）：各自一份。
- 10 bit、4:2:2、HEVC、AV1、HDR（RFC 0258 第 2 條）。
- 影片直接交給作業系統當一層（路線圖的 L3）。
- WebCodecs、`navigator.mediaCapabilities`（告訴網頁解得順不順）：machopo 還沒有它們。`canPlayType()` 不變：軟體解得了的就是支援的。

要解決的 `docs/limitations.md` 裡的限制：「`<video>` 都由 CPU 解碼」。這份做完時改成「Windows 的 H.264 以外只有軟體解碼」。

## 設計概要

網頁的作者不用做什麼。machopo 的使用者看到的是影片比較順、比較不耗電；`--disable-accelerated-video-decode`（Chromium 的同名開關）關掉它。

之後改這部分程式的人看到的：解碼器的介面（RFC 0264）多一種實作，播放流程還是「交一包、拿一張」。一張畫面怎麼走：

```
renderer                                      GPU process
影像的 thread ── 一包壓縮的資料 ───────────►  解碼的 thread：解析、交給顯示卡解、
                                              等它做完
              ◄── 第 17 張好了，時間是 T ───
照時鐘看要不要它
              ── 第 17 張是我的 123 號畫面 ─►  Viz：記下來
              ── 這部影片接下來是 123 號 ───►  Viz：時間到了就取樣它
```

- 過 process 的只有壓縮的資料和號碼：8 Mbps 的影片一秒 1 MB。軟體解碼的 1080p 60 fps 是一秒 187 MB 的像素。
- 最後兩則和軟體解碼時一樣（RFC 0261），只是「123 號」不帶像素。
- 解碼出了任何差錯，播放流程看到的都是「這個解碼器不行了」，它拿軟體的接著解。

## 詳細設計

型別的名字是暫定的。確認過的在「已決定的事項」，這一節其他的都是 2026-12-24 的看法（「待決定」）。每個選擇的比較在 `details.md` 的「選項的比較」，其他瀏覽器在「其他瀏覽器怎麼做」。

### 什麼在哪裡

| 哪裡 | 對應的 Chromium | 放什麼 |
| --- | --- | --- |
| `media` | `DecoderSelector`、`DecoderStream` | 先試硬體、不行換軟體；留著接得上的封包 |
| `renderer` | `MojoVideoDecoder` | 解碼器介面的硬體實作：送封包、收畫面、自己計時 |
| `compositor` | `ClientSharedImage` | `SharedImages` 多一種建法：不帶像素，說是哪個解碼器的第幾張 |
| `protocol` | `video_decoder.mojom` | 訊息、上限 |
| `browser` | `GpuProcessHost`、`GpuPreferences` | 這次執行還能不能用硬體 |
| `viz` | `MojoVideoDecoderService`、`D3DVideoDecoder` | 解碼的 thread、檢查訊息、上限；擋驅動的清單；取樣 NV12 |
| `viz_platform` | `D3DImageBacking` | 把 D3D12 的 texture 包成 wgpu 的；從 wgpu 拿出 D3D12 的 device 給解碼器 |
| `media_ffmpeg` | `media/ffmpeg` | FFmpeg 的 D3D12VA：給它 device，拿回 texture |
| `shell` | `gpu_main.cc` | 開關 |
| fork `grempreg` | `third_party/ffmpeg` | 多編 H.264 和 VP9 的 D3D12VA（VP9 先不用），發一個新的 release |

不加新的 crate、process 和外部依賴；`viz` 多依賴 `media_ffmpeg`，`media_ffmpeg` 在 Windows 上多依賴 workspace 已經有的 `windows`。新的 `unsafe` 在 `viz_platform` 和 `media_ffmpeg`。

### GPU process 裡的解碼器

- **在 GPU process**（第 1 條）：畫面是給 Viz 用的，在同一個 process 裡就不用跨 process 交 texture 的 handle。
- **用 Viz 的 D3D12 device**（第 3 條）：解好的畫面 Viz 直接取樣得到，不用複製；啟動時什麼都不用多做，降權之後照樣開得了新的解碼器。代價是解碼讓 device 壞掉時，Viz 的也沒了（「壞了怎麼辦」）。Viz 不是用顯示卡畫的時候，沒有硬體解碼。
- **FFmpeg 只做解析**（第 2 條）：參數、每一塊的開頭、哪幾張是參考、照什麼順序出來，和軟體解碼是同一份程式，所以兩邊給的順序和時間一樣；解像素的是顯示卡。只收 D3D12 的格式，FFmpeg 不會在 GPU process 裡自己改用軟體解。
- **解碼有自己的 thread**，不是 Viz 的：驅動有時會停住幾秒（試的時候停過 2.9 秒）。IO thread 檢查訊息、放進佇列，它一包一包做。一個解碼器一條（第 6 條），所以一部停住時別部照樣解。
- **清空（拖曳）時整個重建 FFmpeg 的解碼器**，不用它的 flush：只 flush 的話，AMD 的卡拖曳之後畫面可能會壞（`details.md` 的「別人碰過的驅動問題」）。

### 畫面怎麼到 Viz

- 解好的一張就在 Viz 的 device 上，原樣給它取樣，不複製。FFmpeg 一張畫面一個 texture，用到才建。
- 還有人拿著的畫面，解碼器不會再寫進去：要新的一張時它用還回來的，沒有就再建。所以播放流程拿著幾張要有上限（「訊息和上限」）。
- **解碼的 thread 在 CPU 上等，Viz 永遠不等解碼**（第 5 條）：
  - 解碼的 thread 等到這一張在顯示卡上做完，才告訴 renderer 有這一張。等之前先把下一包也交給顯示卡，所以最多兩張同時在解（第 12 條）；沒有下一包就馬上等。
  - 一包的畫面都給了，才說那一包做完了（`Taken`）：renderer 靠這個知道還有沒有畫面要來、是不是輪到解碼器回答。
  - Viz 的 GPU 讀完一張（`on_submitted_work_done`），才還給解碼器。wgpu 只有在下一次 submit 或有人問的時候才看 GPU 做完了沒，而暫停的影片之後可能什麼都不畫：不看的話，最後那幾張永遠還不回去，解碼器就拿不到 texture。所以還有東西等著還的時候，Viz 的 GPU thread（`CrGpuMain`）沒事做就每 20 ms 看一次，還完就停。解碼器自己不用知道。
- renderer 用一則新的訊息 `CreateDecodedImage` 把「第 17 張」變成自己的一張 shared image，連同色彩（沒寫明時怎麼猜是 RFC 0264 的規則，和軟體解的一樣）。之後的顯示、銷毀、回報，走 RFC 0261 已經有的路。
  - 原本打算加在 `CreateSharedImage` 裡。但是那一則帶著大小、格式和像素，IO thread 照它們檢查；解碼器的畫面三樣都沒有，放在一起的話每個欄位都要說「這時候沒有」。
  - 說的那一張不在（解碼器剛好沒了、已經拿過、是別的 renderer 的）不是壞訊息：做不出 image，那部影片照舊顯示原來的那一張。
- Viz 取樣 NV12 時是兩個 view：Y 一個，U 和 V 交錯在另一個。換成 RGB 的算法和現在三個 plane 的共用。wgpu 的 device 要多開 `TEXTURE_FORMAT_NV12`；顯示卡沒有的話就不提供硬體解碼。

### 訊息和上限

renderer 和 GPU process 的直接通道（[RFC 0262](../0262-gpu-process-without-renderer-handles/README.md)）兩個方向各多一個目的地。不經過 Browser，沒有 handle；解碼器的編號由 renderer 取，只在這條通道裡有意義，別的 renderer 說不出來。

| renderer 說 | GPU process 說 |
| --- | --- |
| `Create`：建一個（編號、`avcC`、大小） | `Taken`：做完幾包了，可以再送 |
| `Decode`：解一包（時間、資料）；沒有時間的照樣解，不交畫面 | `Picture`：一張畫面（第幾代、第幾張、時間，和串流寫的：大小、像素的形狀、矩陣、範圍） |
| `Finish`：沒有了，把還留著的都交出來 | `Finished`：都交完了（第幾代） |
| `Reset`：清空，代加一（拖曳） | `Lost`：不行了，之後這個解碼器什麼都不再說 |
| `Release`：第幾張還你 | |
| `Close`：丟掉這個解碼器 | |

- **「代」分清空之前和之後的**：清空時還在路上的畫面，renderer 收到就還回去。renderer 說的不帶代（原本打算每一包都帶）：同一條通道照順序到，GPU process 數清空了幾次就知道。
- **沒有「建好了」**（原本有）：RFC 0264 的播放流程建了就直接送包，不等回答；驅動也要等第一包到了才去碰，還沒播的影片不佔它。建不起來和解到一半壞了，是同一個 `Lost`。
- **`Taken` 在一包解完、它的畫面都交出去之後才說**，清空時丟掉的也算。renderer 拿滿 8 張時，解碼器要等空出一張才問得出這一包還有沒有下一張，`Taken` 和 `Finished` 跟著等。那時不缺畫面，第 9 條的 10 秒也不數。
- **畫面是 renderer 的，每一張剛好還一次**：收到的每一則 `Picture`，不要它了、或用它做的 image 丟掉之後，說一次 `Release`，解碼器還在不在都一樣（Chromium 還畫面的也和解碼器分開）。做成過 image 的，GPU process 收到 `Release` 時不用做什麼：那張 image 銷毀、Viz 的 GPU 讀完，就會還給解碼器。
- **renderer 的通道等 Viz 的 device 建好才讀**，每個平台都是。以前只有 Linux 和 Windows 這樣（device 建好才進 sandbox），macOS 和 `--no-sandbox` 一開始就讀：第一則 `Create` 可能比 device 早到，那部影片就以為沒有顯示卡。Viz 沒有 device 本來就畫不了，所以沒有多等什麼。

| 什麼 | 上限 | 超過時 |
| --- | --- | --- |
| 一包 | 16 MiB | renderer 自己先看，用軟體解；真的送來是壞訊息 |
| `avcC` | 64 KiB | 同上 |
| 一個解碼器在路上的包 | 4 包（Chromium 也是），加起來 16 MiB。只限包數的話，32 個解碼器各放 4 包最大的就是 2 GiB | renderer 自己算，放不下就晚一點送；真的送來是壞訊息 |
| 一個解碼器解好、renderer 還拿著的 | 8 張 | 不是錯：解碼停下來等 |
| 整個 GPU process 的解碼器 | 32 個（第 7 條）；舊的 Intel 內顯上 1 個（第 10 條） | 說不行，用軟體 |
| GPU 記憶體 | 不限（第 7 條）。`CreateDecodedImage` 做出的 image 記成 0 個位元組，只算張數 | 顯示卡真的建不出 texture 時才說不行，用軟體 |

其他的壞訊息只有兩種：用還在用的編號 `Create`；`Finish` 之後沒有清空又送包。說一個沒有的解碼器不算，不理它就好：它可能剛說了 `Lost`。

解碼器自己拿著的 texture 比播放流程的多：影片參考的那幾張要一直留著；顯示卡要求參考和畫面分開放時（這張卡就是），參考的再多一份。照播放的速度量，全部加起來，一部 1080p 是 73 MiB，4K 是 196 MiB；最多會要多少在 `details.md` 的「一個解碼器要多少顯示卡記憶體」。

### 什麼時候用硬體

全部成立時先試硬體，其他的一開始就用軟體：

- Browser 說可以：沒有關掉，Viz 在 GPU process（thread 模式和 `--in-process-gpu` 時網頁的資料不在 Browser 裡交給驅動），這次執行沒有出過事。
- 顯示卡和驅動不在擋掉的清單上（第 10 條）。
- 8 bit 的 4:2:0，顯示卡說它的大小可以。`avcC` 就看得出 High 10 和 4:2:2。
- 高度 360 以上（Chromium 的門檻）：小的用軟體解很便宜，而且太小的硬體解不可靠。這張卡說 16 × 16 可以，解出來全是 0、沒有錯誤。
- 寬 128 以上：NVIDIA 的驅動會說更小的也可以，但是一照它建解碼器，device 就沒了（Ladybird 碰到的，`details.md` 的「別人碰過的驅動問題」）。

中途換大小時，新的大小再照後三點看一次，不行就換軟體。

### 壞了怎麼辦

播放流程只有一條規則：硬體的解碼器說不行，就丟掉它，用軟體的從最後一個時間已經到了的 key frame 解起，已經顯示過的不要。這部影片之後都用軟體。聲音不停；key frame 在 10 秒前的 1080p 60 fps，開發機上約 0.2 秒接上，4K 約 0.6 秒（用解碼的速度算的）。

| 什麼事 | 怎麼知道 | 另外要做的 |
| --- | --- | --- |
| 顯示卡在清單上，格式、大小不行，或解碼器的個數滿了 | 建的時候就說不行 | 一開始就用軟體，看不出來 |
| 顯示卡的記憶體不夠，建不出 texture | FFmpeg 說錯 | 換軟體 |
| 中途換的大小不行 | FFmpeg 讀到封包裡新的 SPS，問要用什麼格式的時候 | 還沒配新的 texture 就說不行，和下一列一樣換軟體 |
| 一包解不了 | FFmpeg 或驅動說錯（FFmpeg 預設會吞掉一部分，要開 `AV_EF_EXPLODE`） | 壞的資料不再交給驅動；檔案真的壞了由軟體的解碼器說 |
| 顯示卡卡住 | Windows 約 2.5 秒會判定逾時、收走 device | 就是最後一列 |
| 驅動卡在一個呼叫裡回不來，或 Windows 的時限被調長了 | renderer 數：輪到解碼器做事，10 秒沒有任何回答（第 9 條） | 只有這部換軟體。GPU process 有解碼的 thread 5 秒沒回來時不收新的，之後的影片一開始就用軟體 |
| 解出來是錯的，沒有錯誤 | 不知道（第 8 條）；已知會這樣的，清單先擋掉（第 10 條） | 沒有。使用者可以用 `--disable-accelerated-video-decode` 關掉 |
| GPU process 結束：當掉，或解碼讓 device 沒了（Viz 的也是這一個） | 通道斷了 | 所有分頁重畫一次，約 0.2 秒。Browser 記得它結束時有沒有在解碼：有的話，新的不開硬體解碼 |

最後一列是為了一件事：GPU process 最近當掉第 3 次時，Viz 會退回 Browser 的 process（[RFC 0250](../0250-gpu-process/README.md) 第 41 條）。GPU process 開始解第一部、放掉最後一部時各告訴 Browser 一聲，Browser 才知道它結束時有沒有在解。解碼時 device 沒了的話，它不說放掉了，也不再收解碼器，所以接著結束時算得到解碼頭上。一部會弄當驅動的影片因此最多弄當它一次。這也擋住更壞的：Windows 在一分鐘內碰到第 6 次顯示卡逾時就會藍屏（文件說只有影片引擎逾時的不算，除非那個引擎重設不成功）。

### 安全

GPU process 有每個分頁的畫面。現在網頁進不去：它收的是 renderer 排好的 frame 和像素。硬體解碼之後，網頁給的壓縮資料會進去，由 FFmpeg 解析、由驅動解碼。

- 它的 sandbox 和 renderer 一樣緊，只多 win32k（RFC 0250 第 94 條），手上也沒有 renderer 的 handle（RFC 0262）。攻破它的人看得到、改得了所有分頁的畫面；拿不到檔案、網路和別的 process 的記憶體。
- **FFmpeg 的解析部分是 RFC 0258 那條線的例外**（第 2 條）：那份原本說 FFmpeg 只在 renderer 的 sandbox 裡跑。當時擔心的兩件事在這裡不成立：GPU process 已經沒有 renderer 的 handle，硬體解碼也不會跟著 Viz 退回 Browser 的 process。剩下的風險是上一點說的。
- 在 GPU process 裡跑到的 FFmpeg 只有解析的那一部分；熵解碼、運動補償這些解像素的程式不會跑到。
- Chromium 和 Firefox 在 Windows 上也是在 GPU process 裡用 C++ 或 C 解析。
- 惡意的網頁可以開很多很大的影片，把顯示卡的記憶體塞滿，所有分頁一起頓（第 7 條）。拿不到別人的東西，關掉那個分頁就好；兩家也沒有擋。

### 和 RFC 0264 同時做

兩份只在**解碼器的介面**碰在一起。它由 RFC 0264 的第 1 段定，這份到第 3 段才照它接上硬體的那一種；前兩段只動 GPU process 和它的訊息，`<video>` 用不到。

介面寫好了（RFC 0264 的 1c，branch `0264` 的 `b8e4d118`），2026-12-24 對過，這份要的六件都有：

| 這份要的 | 介面裡的 |
| --- | --- |
| 建解碼器的方法由外面交給播放流程：硬體的那一種在 `renderer`，`media` 建不出來 | `VideoDecoderFactory`；建的時候拿到叫醒影像的 thread 的方法（`Wake`） |
| 拿不到畫面時分得出「還要更多包」和「正在做」 | `Received::NeedsPacket`、`Received::Working` |
| 交一包時可以說「現在收不下，等一下再交」：在路上最多 4 包 | `Sent::Full` |
| 隨時可以說「這個解碼器不行了」，剛建好時也可以；和「檔案壞了」分開 | `VideoDecoderError` 的 `Lost` 和 `File` |
| 一張畫面可以已經在 GPU 上，丟掉就是還回去 | `VideoPixels::OnGpu`，裡面放什麼由這份定 |
| 解碼器說得出最多給人拿著幾張，播放流程不等比它多的 | `most_held()`，硬體的回 8 |

照那份的設計，這份要跟著做的：

- **串流寫了什麼，照原樣回給 renderer**：大小、像素的形狀、矩陣的號碼、範圍（`DecodedInfo`）。顯示多大、什麼色彩由 `VideoFrame::new` 一個地方決定，軟體和硬體解的看起來才會一樣。
- **封包可以沒有時間**：不顯示，但是別張要用到它，所以照樣解，不交畫面。空的封包收下就好，不給 FFmpeg（對它來說那是結束）。
- **換軟體時從最後一個時間已經到了的 key frame 接**，不是最後送出去的那個：硬體的可能收下了它，前面的畫面還沒交出來，那幾張就不見了（那份寫測試時碰到的）。
- **封包照檔案裡的樣子給解碼器**：每個 NAL 前面是長度，不是 Annex B 的 start code；`avcC` 在建的時候另外給。FFmpeg 本來就這樣收，交給驅動之前自己換成 start code。換軟體時接著餵同一種封包，不用轉。
- **畫面的大小可能中途換，只寫在封包裡的 SPS，沒有另外的通知**。WPT 的 `400x300-red-resize-200x150-green.mp4` 就是：`avcC` 只有 400 × 300 的，第 60 張前面帶著 200 × 150 的 SPS。所以 renderer 不會先知道，第一個知道的是 GPU process 裡的 FFmpeg：
  - 每一張畫面自己說大小。
  - 每次換，FFmpeg 都會再問一次要用什麼格式。大小的上限和「什麼時候用硬體」的條件在那時再看一次，過了才配新的 texture。只在建的時候看的話，網頁可以先報一個小的，再換成大的。
  - 舊的大小的畫面可能還沒顯示完，兩種大小的 texture 會同時存在一下子。
- **播放流程固定先排 4 張**。加上正在顯示的、剛換下來還沒還回來的各一張，最多 6 張，上限 8 張夠。不夠時也只是解碼停下來等，不會錯。

從最後一個時間已經到了的 key frame 起的封包留著，兩份都要（那份的第 2 段給沒有人看的影片，這份的第 3 段換軟體時接上）：先做到的做。

兩份都會改的，後 merge 的那一份 rebase 時處理：

- `viz` 畫影片的 shader 和 `protocol` 的 `viz.rs`：那份加旋轉，這份加 NV12。
- 假播放器（`crates/shell/tests/it/videos.rs`）和 `bench.py video`：這份的前兩段靠它交畫面，那份留著它，另外加播真的 `<video>`。
- `crates/protocol/MESSAGES.md` 是產生的，重跑一次就好。

### 測試

- **不用顯示卡的**：同一個介面後面放一個假的硬體解碼器，用 FFmpeg 的軟體解，把畫面放進 Y、UV 兩張 texture。測訊息的順序、代、上限、壞訊息、每一種失敗和換軟體、畫面活多久。CI 上跑。
- **真的顯示卡**：開發機上另外指定才跑，一次一個：和軟體解的逐像素比；sandbox 裡也比。**不放進 `cargo test --workspace`**：原型讓這台的影片引擎當掉過，要重新開機才好（`details.md` 的「顯示卡當掉的經過」）。
- **量**：`bench.py video` 加上硬體的（CPU、掉幾張、第一張多快、記憶體）；啟動到第一個 frame 有沒有變慢。
- **手動**：真的看一部 4K 60 fps 的影片；看的時候讓 GPU process 當掉（`about:gpucrash`）。
- 測不到的寫進 `docs/test-gaps.md`：NVIDIA 和 Intel 的驅動；FFmpeg 走 D3D12VA 的那一段沒有 fuzz（它的 fuzzer 在 Linux 上，只跑軟體解碼）。

### 分階段

每一段可以各自 merge。前兩段不用等 RFC 0264；第 3 段等它的第 1 段（「和 RFC 0264 同時做」）。

1. **Viz 收得下已經在 GPU 上的畫面**：取樣 NV12；把 D3D12 的 texture 包成 wgpu 的，用完才還；新的訊息 `CreateDecodedImage` 和張數的上限（解碼器的記憶體不限，第 7 條）。畫面先用顯示卡自己畫的圖，不解碼，由 RFC 0261 留下的假播放器交。
2. **解碼器放進 GPU process**：`grempreg` 帶 D3D12VA 的 release；`media_ffmpeg` 的硬體解碼器；解碼的 thread、訊息、上限、卡住、擋驅動的清單；假的解碼器。同一個假播放器改成送壓縮的封包。
3. **接上 `<video>`**：先試硬體、換軟體、拖曳、沒有人看時放掉、GPU process 重開、`drawImage`；量；預設打開。

粗估 5 個 commit、6,000 行左右（一半是測試），比 RFC 0261 小一點。

## 缺點

- **網頁的資料進了 GPU process**，由 C 的程式和驅動處理（「安全」）。
- **解碼弄壞 device 時，Viz 的也沒了**：所有分頁重畫約 0.2 秒，一次執行最多一次（第 3 條）。
- **D3D12 的解碼比較新**：FFmpeg 的 2023-12 才有，Chromium 和 Firefox 都沒有預設用它，Ladybird 2026-12-05 才開始，各家的驅動被測得少（`details.md` 的「別人碰過的驅動問題」）。比較舊的顯示卡可能沒有，只能用軟體。
- **驅動的問題變成我們的問題**：只有一張 AMD 的卡可以試。NVIDIA 和 Intel 上靠清單和換軟體擋；清單上沒有、解錯了又不說錯的，machopo 不知道，使用者會看到壞掉的畫面（第 8 條）。最壞的情況是整台電腦的影片引擎當掉，別的程式也不能用硬體解碼，要重新開機（試的時候發生過，原因沒有查到，`details.md` 的「顯示卡當掉的經過」）。
- **CI 測不到真的解碼。**
- **兩條路要一直保持一樣**：同一部影片的顏色、時間、大小，不管誰解都要相同。

## 理由和其他做法

完整的比較在 `details.md` 的「選項的比較」。

- **專用的解碼 process**（Firefox 在 macOS 和 Linux 上，Chromium 在 ChromeOS 上）：當掉或被攻破時碰不到頁面的畫面，沒有影片時沒有代價，FFmpeg 也不用進 GPU process。但是三個平台都要多做一種 process 的啟動、sandbox、重開，而且 texture 的 handle 要由 Browser 轉交，RFC 0262 剛定下 Browser 不收 child 交來的 handle。
- **Media Foundation 解析 H.264**（Firefox 走這條）：系統的元件，安全更新跟著 Windows，不用改 fork；原型在 sandbox 裡試過，能用。但是它包得比較高層，出問題時能繞的辦法不多：Chromium 2023 年整個換掉它，Firefox 的 VP9 和 AV1 也正在換成 FFmpeg。它可能默默改用軟體解；VP9 的元件不是每台 Windows 都有；和軟體解碼是兩套行為；降權之前還要真的解一次；配 D3D12 就是第一次讓這台的影片引擎當掉的那一種。一樣是不安全的語言在 GPU process 裡解析。
- **用 Rust 解析，自己呼叫 D3D12**（Chromium 的分法，它用 C++）：最安全，也守住 RFC 0258 那一句。ChromeOS 的 `cros-codecs` 有 H.264 和 VP9 的解析器可以用，但是解碼的順序和給驅動的參數要自己寫，約 2,000 行，各家驅動的怪癖只能碰到才知道。訊息和 Viz 那一側都一樣，之後要換過去只動解碼器。
- **D3D11 解碼**（Chromium 和 Firefox 的預設）：被測得最多，舊的顯示卡也有，解碼弄壞 device 時 Viz 照樣畫。但是 wgpu 沒有 D3D11 的後端，合成跟不過去，所以要有自己的 device：每次啟動慢 42 ms、主記憶體多 30 MiB，不管有沒有影片；每張還要在 GPU 上複製一次。
- **另外建一個獨立的 D3D12 device**：不用複製，解碼弄壞它時 Viz 照樣畫；但是一樣要在啟動時先建好，慢 33 ms、主記憶體多 26 MiB。
- **在 renderer 解析，只送解好的參數**：GPU process 不碰壓縮資料的結構，但是參數照樣要檢查，還要大改 FFmpeg。
- **三個平台一次做完**：太大，一次看不完；共用的部分先用一個平台試過，後面才不會重做。
- **不做**：4K 在一般的筆電上播不順，影片一直耗電；路線圖的 L3 也等它。

## 先例

`details.md` 的「其他瀏覽器怎麼做」。照兩家的：在 GPU process、和合成同一個 device、硬體優先、只限解碼器的個數（不限記憶體）、太小的用軟體。照 Chromium 的：訊息的樣子、在路上最多 4 包、畫面和解碼器分開活、一個解碼器一條 thread（它在 Linux 上是這樣）、不自我檢查，靠擋驅動的清單。照 Firefox 的：在 GPU process 裡用 FFmpeg 的硬體解碼（它走 D3D11VA，只給 VP9 和 AV1 用，現在只有 Nightly 和 Developer Edition 打開）。照 Ladybird 的：由要畫面的那一邊數 10 秒。照 GStreamer 的：舊的 Intel 內顯上不同時用好幾個解碼的 command queue。都不照的：用 D3D12（兩家預設是 D3D11，因為它們的合成也是；我們的 Viz 是 D3D12，Ladybird 也是）；在 CPU 上等一張解完（兩家在 Windows 上是 GPU 等）；解到一半壞了用留著的封包接上（Chromium 是整個重新開始）。

## 已決定的事項

2026-12-24 確認。先是照 D3D11 定的，同一天改用 D3D12 之後逐條重看過，下面是現在的理由：

1. **解碼器在 GPU process**（Chromium 在 Windows、macOS、Linux 上，Firefox 在 Windows 上）。
   - 為什麼：畫面是給 Viz 用的，在同一個 process 裡用同一個 device，不用複製，也不用跨 process 交 texture；process、sandbox、重開、watchdog 都已經有了；第一部影片不用等另一個 process 啟動。
   - 代價：網頁的壓縮資料進到看得到所有分頁畫面的 process；解碼器或驅動當掉、或把 device 弄壞時，所有分頁重畫（「壞了怎麼辦」的最後一列讓它最多一次）。
   - 不選專用的解碼 process：當掉和被攻破都只影響影片，比較安全。但是三個平台都要多做一種 process，texture 的 handle 要由 Browser 轉交，RFC 0262 剛定的規則要開例外。
   - 軟體解碼不跟著搬，留在 renderer（RFC 0258 第 5 條）：它不用碰顯示卡，可以待在最嚴的 sandbox；硬體出事時也靠它接手。當時的理由哪些還成立，在 `details.md` 的「解碼器在哪個 process」。
2. **H.264 由 FFmpeg 解析**（它的硬體解碼），解像素的是顯示卡。
   - 為什麼：和軟體解碼是同一份解析，順序、時間、什麼算錯都一樣，硬體出事時接得上；要寫的最少；VP9 只多編一個元件。
   - 代價：約 10,200 行 C 在 GPU process 裡讀網頁的資料，所以 RFC 0258 的「安全」加上這個例外；要重發 `grempreg` 的 release。它的 D3D12 那一段 2023-12 才有，瀏覽器裡只有 Ladybird 在用、只解 VP9 和 AV1，2026 年還在修（要緊的 fork 都有了），各家驅動的怪癖處理過的比 D3D11 少。
   - 不選用 Rust 解析：最安全，但是要自己寫約 2,000 行再加測試，D3D12 要自己管的又比 D3D11 多（command list、fence、參考和畫面分開放）；各家驅動的怪癖也要自己碰到才知道，而我們只有一張 AMD。之後想收緊時可以換過去，只動解碼器。
   - 不選 Media Foundation：能用，安全更新也跟著 Windows。但是它一樣是不安全的語言在 GPU process 裡解析，和軟體解碼是兩套行為，出問題時能繞的辦法不多：Chromium 2023 年整個換掉它，Firefox 的 VP9 和 AV1 也正在換成 FFmpeg。它配 D3D12 就是第一次讓這台的影片引擎當掉的那一種。
3. **用 D3D12 解碼，和 Viz 共用 device，解好的畫面不複製**。
   - 為什麼：不用另外建 device，啟動不變慢；畫面原樣給 Viz；同樣的時間解得比較多，記憶體比較少。兩種都好好試過，在這張卡上一樣穩（`details.md` 的「重開機之後，兩種各試一輪」）。
   - 代價：解碼弄壞 device 時 Viz 的也沒了，所有分頁重畫約 0.2 秒，一次執行最多一次；Chromium 和 Firefox 都沒有預設用它解碼，各家的驅動被測得少；比較舊的顯示卡可能沒有，只能用軟體。
   - 不選 D3D11：同一天先選了它，說好兩種都試過之後，D3D12 穩就改。Chromium 和 Firefox 都預設用它，被測得最多。但是 Viz 是 D3D12，它要有自己的 device：每次啟動慢 42 ms、主記憶體多 30 MiB，不管有沒有影片；每張還要在 GPU 上複製一次。
   - 不選另外建一個獨立的 D3D12 device：解碼弄壞它時 Viz 照樣畫，但是每次啟動慢 33 ms、主記憶體多 26 MiB，換到的事一次執行最多發生一次。
4. **範圍和分三段照這份寫的**：三個平台共用的部分和 Windows 的 H.264；不做的在「不在範圍內」，三段在「分階段」。
   - 為什麼：做完時 Windows 上的 MP4 就預設用硬體解碼；每一段都能各自 merge，前兩段和 RFC 0264 同時做。
   - VP9 的 D3D12VA 這次就編進 `grempreg` 的 release，之後不用為了它再發一次。先不用：建解碼器的訊息只收 H.264。D3D11VA 不編，用不到。
   - 不選連 VP9 一起做：要多等 RFC 0264 的第 2 段（WebM）；用 VP9 的主要是 YouTube，先要有 MSE，現在做看不太到差別。
5. **解碼的 thread 在 CPU 上等一張解完，才告訴 renderer 有這一張**（比較在 `details.md` 的「誰等一張做完」）。等的時候顯示卡先解下一張（第 12 條）。
   - 為什麼：某一張解得慢或卡住時，只有那部影片受影響，整個視窗照樣畫；Viz 只會拿到做好的畫面，要寫的最少；macOS 的 VideoToolbox 本來就是解完才給，三個平台的「有這一張」是同一個意思。
   - 代價：一張晚它解的時間，4K 約 8.5 ms。影片都先解好 4 張，平常看不出來。
   - 不選 Viz 的 GPU 自己等：Chromium 和 Firefox 在 Windows 上是這樣，畫面早幾毫秒能用。但是它們的 D3D11 同一個 device 會自己排好先後，我們的 D3D12 要每張帶一個 fence 進 Viz；解碼卡住時整個視窗跟著停。之後有視訊通話、早幾毫秒看得出來時再換，只動 Windows 的解碼器和 `viz`。
6. **一個解碼器一條 thread**（第 2 段；比較在 `details.md` 的「解碼的 thread 怎麼分」）。
   - 為什麼：那條 thread 會等一張解完（第 5 條），共用一條時一部等、每一部都跟著等，一部卡住就全部停。RFC 0264 在 renderer 那一側也是每部影片一條。
   - 代價：每部多一條 thread，約 170 KiB；同時交好幾部給驅動解，只在一張 AMD 上試過（32 部，像素都對）。
   - 不選全部共用一條：一次只解一部，對驅動最保守，但是兩部 4K 60 fps 就排不下。Chromium 在 Windows 和 macOS 上共用一條，因為它交給顯示卡就走，不等。
   - 不選共用幾條（Firefox 最多 4 條）：要先寫一套排隊的，最多省下 4 條 thread。
7. **只限解碼器的個數（整個 GPU process 32 個），不限它們的記憶體**（第 2 段；比較在 `details.md` 的「上限」）。其他三個上限（路上 4 包、renderer 拿著 8 張、一包 16 MiB）照「訊息和上限」的表。
   - 為什麼：硬體解得動的就用硬體。退回軟體並不省：一部 1080p 60 fps，CPU 從 3.7% 變成 13%，主記憶體從 84 變成 123 MiB。Chromium 和 Firefox 也只限個數。
   - 為什麼 32 個：Chromium 的統計是 99% 的使用者同時不超過 24 個；而有人回報 NVIDIA 的卡上，一個 process 建到第 51 個解碼的 command queue，device 就沒了，FFmpeg 每個解碼器建一個。2026-12-25 在開發機的 AMD 上試過 32 個同時解，都對。
   - 代價：惡意的網頁可以塞滿顯示卡的記憶體，那時所有分頁一起頓。不用影片也可能：所有 shared image 合起來的上限是電腦記憶體的一半，可以比顯示卡的多。
   - 不選每個 renderer 一個額度（草稿的做法）：會把硬體解得動的影片推回軟體，也擋不住上一點。草稿還想和軟體影片共用 512 MiB，那更不行：Viz 會把超過的 renderer 當成壞的、結束掉，而 renderer 不知道解碼器用了多少，沒做錯事的分頁也會被關掉。
   - 不選 8 個（Firefox）：第 9 部就退回軟體。不選 128 個（Chromium）：會超過上面說的 51 個。
8. **不自我檢查**：不先解一段已知的影片來比對，靠擋驅動的清單（第 2 段；比較在 `details.md` 的「自我檢查」）。
   - 為什麼：第一部影片不用多等，也少寫一套檢查。Chromium 也不檢查，只靠清單。影片引擎整個壞掉的，不檢查也知道：D3D12 一解，device 就沒了。
   - 代價：驅動解錯又不說錯、清單上也沒有的，machopo 不知道，使用者會看到壞掉的畫面，要自己關掉硬體解碼。真的有這種事：Intel Arc 140T 上，直接取樣 FFmpeg 的 D3D12 解出來的畫面，顏色是壞的，H.264 也是（`details.md` 的「別人碰過的驅動問題」）。
   - 不選每次執行、第一次要用時檢查一次：抓得到顏色不對，但是第一部影片晚約 40 ms【推論】，只有某些大小或拖曳之後才壞的也抓不到。
   - 不選換了驅動或更新過才檢查、把結果記下來（Firefox）：一次沒過就要等下次更新才再試，還要寫存檔和過期的規則。不選每部影片的第一張都和軟體比：每部都要多花時間，4K 約 60 ms。
9. **卡住由 renderer 數 10 秒，GPU process 自己不數**（第 2 段；比較在 `details.md` 的「多久算卡住」）。時間到了只把自己那部換成軟體。顯示卡卡住時多半是 Windows 先發現（約 2.5 秒）。每秒看一次，連續看了 10 次都沒有回答才算，所以是 10 到 11 秒。
   - 為什麼：誤判的代價只有一部影片。10 秒是 Ladybird 的數字。
   - 代價：驅動自己卡住，或 Windows 的時限被調長了，畫面最多停 10 秒，聲音不停。先建議過 5 秒；10 秒更不容易誤判，只有這種少見的情況多停 5 秒。
   - 不選 GPU process 數 1 秒、renderer 數 2 秒（草稿的做法）：GPU process 數的含排隊，好幾部一起追進度時容易誤判，那時這次執行所有影片都不能用硬體。早 1 秒發現也沒有用，Windows 接著照樣收走 device。
   - 不選都不數（Chromium，只靠 Windows 和 30 秒的 watchdog）：Windows 沒發現時，影片要停 30 到 60 秒，接著所有分頁重畫。
10. **擋驅動的清單：已知會壞的先用軟體**（第 2 段；比較在 `details.md` 的「擋哪些顯示卡和驅動」）。清單上有三種：Chromium 關掉 H.264 硬體解碼的五條；Intel 的 Meteor Lake 和 Arrow Lake 內顯；舊的 Intel 內顯（名字有 HD 的，含 UHD；或有 Iris、沒有 Xe 的），這種同時只有一個解碼器用硬體，其他的用軟體。
   - 為什麼：有硬體就用硬體，只擋有根據的。不自我檢查（第 8 條），所以「解錯又不說錯」只有清單擋得到，而 Arrow Lake 上真的會：直接取樣 FFmpeg 的 D3D12 解出來的畫面，顏色是壞的，H.264 也是。舊的 Intel 內顯是同時有好幾個解碼的 command queue 會當掉。
   - 代價：Meteor Lake 和 Arrow Lake 的電腦（Core Ultra 第一代，和第二代的一部分）播影片先吃 CPU，要有人在那種機器上試過才打開。NVIDIA 和其他的 Intel 沒有試過就用了，出事時靠換軟體接。
   - 不選那兩代在顯示卡上多複製一次、照樣用硬體：碰到的人說複製之後就對了，但是我們沒有機器可以確認，沒修好的話看到的是壞掉的顏色，比用軟體差。
   - 不選只照 Chromium 的五條：那是給 D3D11 的，上面兩種 Intel 不在裡面。
   - 不選只在試過的卡（AMD）上用：NVIDIA 和其他的 Intel 有硬體也用不到，而 NVIDIA 上有人用 FFmpeg 的 D3D12 比過，H.264 是對的。
11. **`grempreg` 的新 release（`machopo-v9.1-2`）放 19 個 commit**（第 2 段，2026-12-25；清單在 `details.md` 的「fork 的 `machopo-v9.1-2`」）：打開 D3D12VA 的一個、上游在 9.1 之後修的 17 條、我們自己避開 Intel 驅動問題的一條。
   - 為什麼連上游的一起放：3 條是硬體解碼一定要的；另外 14 條是現在的 `<audio>` 和軟體解的影片碰得到的，9.1 的修正版還沒有。
   - 代價：Intel 的那一條是我們自己改 FFmpeg 的三十幾行，每次升級都要帶著，而且沒有 Intel 的機器可以確認有沒有用。
   - 不選「不放 Intel 的那一條」：和上游的差別比較小，但是在 Intel 上可能碰到 Chromium 特地避開的驅動問題。
12. **等一張解完時，先把下一張交給顯示卡：最多兩張同時在解**（第 2 段，2026-12-25；量到的和別人怎麼做在 `details.md` 的「誰等一張做完」）。
   - 為什麼：沒有 B-frame 的影片，拖曳之後追進度比較快。決定時量的是少約三成（追 10 秒的 60 fps，1080p 少 0.24 秒、4K 少 0.61 秒），做好之後再量，1080p 少 0.21 秒、4K 少 0.26 秒；其他的影片 FFmpeg 本來就晚一兩張才交出來，沒有差。Chromium、Firefox、Safari 和 Ladybird 都先交下一張；Ladybird 和我們一樣用 D3D12、在 CPU 上等，也是 2 張。
   - 代價：解碼的 thread 多一種狀態，「交出去了、還沒解完」，拖曳、關掉、出錯時都要顧到；一個解碼器最多多一張畫面的記憶體（1080p 3.75 MiB、4K 12.94 MiB）。
   - 不選一次一張（先建議過）：程式最簡單，慢的只有上面那種影片。
   - 不選 4 張（Chromium、GStreamer）：量過 4 張，沒有比 2 張快。

## 待決定

每一段開始時只定那一段的。括號裡是 2026-12-24 的看法。

第 3 段：

- 高度的門檻（360）。
- `drawImage` 怎麼拿像素：向 GPU process 要一張回來，或那部影片改用軟體解（看 RFC 0264 的第 4 段那時做好了沒）。
- 沒有人看的影片多久放掉解碼器。
- 什麼時候預設打開：先借到 NVIDIA 和 Intel 的機器試過，或直接打開、靠清單和換軟體。原本的看法是直接打開，那時還打算自我檢查；不檢查（第 8 條）之後要重看。

## 之後的可能

- Windows 的 VP9：同一條路，元件已經在 release 裡（第 4 條）；原型試過，像素相同。等 MSE。
- macOS（VideoToolbox）和 Linux（VA-API 或 Vulkan Video）：共用的部分不用改。
- 解析換成 Rust 的。
- 自我檢查（第 8 條）：有人碰到解錯又不說錯的驅動時再看。
- Meteor Lake 和 Arrow Lake 用硬體（第 10 條）：有人能在那種機器上試的時候。先試不用複製的，不行再多複製一次（`details.md` 的「擋哪些顯示卡和驅動」）。
- 舊的 Intel 內顯同時用好幾個（第 10 條）：讓所有解碼器共用一個 command queue，要改 fork。
- L3：把影片直接交給作業系統當一層。Chromium 用的是 D3D11 的 device，D3D12 做不做得到沒有查。
- HEVC、AV1、10 bit。

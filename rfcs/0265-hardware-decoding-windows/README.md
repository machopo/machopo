# RFC 0265：硬體解碼，共用的部分和 Windows 的 H.264

- 開始日期：2026-12-24
- 狀態：👍 已接受：2026-12-24
- 細節：`details.md`

## 摘要

[RFC 0258](../0258-media-roadmap/README.md) 路線圖的 H 和 L2 的第一份。`<video>`（[RFC 0264](../0264-video-element/README.md)）的 H.264 交給顯示卡解：renderer 拆好檔案，把壓縮的封包直接送給 GPU process，解好的畫面留在 GPU 上，Viz 直接拿來合成。CPU 不解碼也不搬像素，4K 才播得順，也省電。顯示卡做不到的時候（格式、機器、壞了）照舊由 renderer 的 FFmpeg 解。

這份做三個平台共用的部分（訊息和上限、Viz 收得下已經在 GPU 上的畫面、壞了怎麼換成軟體）和 Windows 的 H.264。Windows 的 VP9、macOS、Linux 各自再開一份，沒做到之前照舊軟體解碼。

解碼器在 GPU process，H.264 由 FFmpeg 解析，像素由顯示卡經過 Direct3D 11 解；解好的畫面在 GPU 上複製一次，放進 Viz 也拿得到的 texture（「已決定的事項」）。原型在和 machopo 的 GPU process 一樣的 sandbox 裡解得出畫面，在 sandbox 外面比過像素、和軟體解的相同；只試過一張 AMD 的顯示卡。

## 動機

現況（數字是開發機 i9-13900K、RX 7900 XTX 上的，`details.md` 的「要多久」）：

- **只有軟體解碼**：1080p 60 fps 約佔一個 CPU 的 16%，4K 60 fps 約 45%。解好的像素還要複製進共用記憶體、再上傳到 GPU（RFC 0261 量的，連同合成：1080p 60 fps 14%，4K 30 fps 21%）。一般的筆電慢好幾倍：4K 播不順，1080p 耗電。
- **同樣的影片由顯示卡解**，解碼的 CPU 只剩約 2%，像素不經過 CPU。
- Viz 只收得下從 CPU 上傳的畫面；網頁的影片資料沒有路可以到 GPU process。

目標：

1. Windows 上 H.264 的 `<video>` 預設用硬體解碼。網頁和使用者看到的和軟體解碼一樣，只是順、省電。
2. 解好的畫面不經過 CPU。
3. 硬體不支援、出錯、卡住、GPU process 重開時換成軟體，影片接著播，最多停一下。
4. 解碼器卡住或壞掉，不拖住頁面的畫面。
5. 網頁送進 GPU process 的每一種東西都有檢查和上限。
6. 共用的部分給之後的平台和格式直接用：多一個平台只多「怎麼解」和「畫面怎麼給 Viz」。

**不在範圍內**：

- Windows 的 VP9：用它的主要是 YouTube，先要有 MSE（路線圖的 S）。解析也是 FFmpeg，元件這次就編進 release，到時候加上去不大。
- macOS（VideoToolbox）、Linux（VA-API 或 Vulkan Video）：各自一份。
- 10 bit、4:2:2、HEVC、AV1、HDR（RFC 0258 第 2 條）。
- 影片直接交給作業系統當一層（路線圖的 L3）。
- WebCodecs、`navigator.mediaCapabilities`（告訴網頁解得順不順）：machopo 還沒有它們。`canPlayType()` 不變：軟體解得了的就是支援的。

要解決的 `docs/limitations.md` 裡的限制：現在沒有。`<video>` 做好時會加上「只有軟體解碼」，這份做完時改成「Windows 的 H.264 以外只有軟體解碼」。

## 設計概要

網頁的作者不用做什麼。machopo 的使用者看到的是影片比較順、比較不耗電；`--disable-accelerated-video-decode`（Chromium 的同名開關）關掉它。

之後改這部分程式的人看到的：解碼器的介面（RFC 0264）多一種實作，播放流程還是「交一包、拿一張」。一張畫面怎麼走：

```
renderer                                      GPU process
影像的 thread ── 一包壓縮的資料 ───────────►  解碼的 thread：解析、交給顯示卡解、
                                              複製進 Viz 也拿得到的 texture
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
| `media` | `DecoderSelector`、`DecoderStream` | 先試硬體、不行換軟體；留著從最後一個 key frame 起的封包 |
| `renderer` | `MojoVideoDecoder` | 解碼器介面的硬體實作：送封包、收畫面、自己計時 |
| `compositor` | `ClientSharedImage` | `SharedImages` 多一種建法：不帶像素，說是哪個解碼器的第幾張 |
| `protocol` | `video_decoder.mojom` | 訊息、上限 |
| `browser` | `GpuProcessHost`、`GpuPreferences` | 這次執行還能不能用硬體 |
| `viz` | `MojoVideoDecoderService`、`D3DVideoDecoder` | 解碼的 thread、檢查訊息、上限；取樣 NV12 |
| `viz_platform` | `CopyingTexture2DWrapper`、`D3DImageBacking` | D3D11 的 device；兩個 device 都開得了的 texture 和它們的池子 |
| `media_ffmpeg` | `media/ffmpeg` | FFmpeg 的 D3D11VA：給它 device，拿回 texture |
| `shell` | `gpu_main.cc` | 降權之前建 D3D11 的 device；開關 |
| fork `grempreg` | `third_party/ffmpeg` | 多編 H.264 和 VP9 的 D3D11VA（VP9 先不用），發一個新的 release |

不加新的 crate、process 和外部依賴；`viz` 多依賴 `media_ffmpeg`，`media_ffmpeg` 在 Windows 上多依賴 workspace 已經有的 `windows`。新的 `unsafe` 在 `viz_platform` 和 `media_ffmpeg`。

### GPU process 裡的解碼器

- **在 GPU process**（第 1 條）：畫面是給 Viz 用的，在同一個 process 裡就不用跨 process 交 texture 的 handle。
- **自己的 D3D11 device**（第 3 條），和 Viz 的 D3D12 device 在同一張顯示卡上，但是分開：解碼讓 device 壞掉時只壞這一個，Viz 照樣畫。
- **降權之前就要建好**：降了之後載入不了驅動的 DLL，試過，建不出來。所以每次啟動都建，不管有沒有影片（sandbox 裡 65 到 83 ms）。它壞掉之後，這個 GPU process 就不再有硬體解碼。
- **FFmpeg 只做解析**（第 2 條）：參數、每一塊的開頭、哪幾張是參考、照什麼順序出來，和軟體解碼是同一份程式，所以兩邊給的順序和時間一樣；解像素的是顯示卡。只收 D3D11 的格式，FFmpeg 不會在 GPU process 裡自己改用軟體解。
- **一條解碼的 thread，所有解碼器共用**，不是 Viz 的：驅動有時會停住幾秒（試的時候停過 2.9 秒）。IO thread 檢查訊息、放進佇列，它一包一包做。

### 畫面怎麼到 Viz

- 解好的一張馬上在 GPU 上複製進我們自己的 NV12 texture（D3D11 建的，D3D12 也開得了）。不能直接給解碼器的：它的畫面是一大張 texture array 裡的一層，試過讓 D3D12 開它，D3D12 的 device 就沒了。
- 複製完，解碼器的 texture 只有它自己在用。Viz 和播放流程拿著一張多久，都不會讓解碼停下來。
- **兩邊都在 CPU 上等，Viz 永遠不等解碼**：
  - 解碼的 thread 等到這一張在 GPU 上做完，才告訴 renderer 有這一張。
  - Viz 的 GPU 讀完一張（`on_submitted_work_done`），它的 texture 才回到池子給下一張用。
- renderer 用 `CreateSharedImage` 把「第 17 張」變成自己的一張 shared image，連同色彩（沒寫明時怎麼猜是 RFC 0264 的規則，和軟體解的一樣）。之後的顯示、銷毀、回報，走 RFC 0261 已經有的路。
- Viz 取樣 NV12 時是兩個 view：Y 一個，U 和 V 交錯在另一個。換成 RGB 的算法和現在三個 plane 的共用。wgpu 的 device 要多開 `TEXTURE_FORMAT_NV12`；顯示卡沒有的話就不提供硬體解碼。

### 訊息和上限

renderer 和 GPU process 的直接通道（[RFC 0262](../0262-gpu-process-without-renderer-handles/README.md)）兩個方向各多一個目的地。不經過 Browser，沒有 handle；解碼器的編號只在這條通道裡有意義，別的 renderer 說不出來。

| renderer 說 | GPU process 說 |
| --- | --- |
| 建一個（編號、`avcC`、大小） | 建好了，或不行 |
| 解一包（第幾代、時間、資料） | 收下幾包了，可以再送 |
| 沒有了：把還留著的都交出來 | 一張畫面（第幾代、第幾張、時間、大小、色彩） |
| 清空：代加一，從什麼時間起的畫面才要（拖曳） | 都交完了 |
| 不要第幾張了（來不及顯示的） | 不行了（之後這個解碼器什麼都不再說） |
| 丟掉這個解碼器 | |

「代」用來分清空之前和之後的：清空時還在路上的畫面，renderer 收到就還回去。

| 什麼 | 上限 | 超過時 |
| --- | --- | --- |
| 一包 | 16 MiB | renderer 自己先看，用軟體解；真的送來是壞訊息 |
| 一個解碼器在路上的包 | 4（Chromium 也是） | 壞訊息 |
| 一個解碼器解好、renderer 還拿著的 | 8 張 | 不是錯：解碼停下來等 |
| 整個 GPU process 的解碼器 | 8 個（Firefox 的數字） | 說不行，用軟體 |
| GPU 記憶體 | 算進每個 renderer 的影片額度（512 MiB），解碼器自己的 texture 也算 | 說不行，用軟體 |

解碼器要留多少張 texture 決定了記憶體：FFmpeg 不管影片，一律照 H.264 的上限配 17 張，1080p 是 51 MiB，4K 是 202 MiB，加上交給 Viz 的幾張，一個 renderer 的額度只放得下一部 4K。照影片的 level 配的話，4K 只要 7 張左右（83 MiB），Chromium 也是照影片配。

### 什麼時候用硬體

全部成立時先試硬體，其他的一開始就用軟體：

- Browser 說可以：沒有關掉，Viz 在 GPU process（thread 模式和 `--in-process-gpu` 時網頁的資料不在 Browser 裡交給驅動），這次執行沒有出過事。
- 8 bit 的 4:2:0，顯示卡說它的大小可以。`avcC` 就看得出 High 10 和 4:2:2。
- 高度 360 以上（Chromium 的門檻）：小的用軟體解很便宜，而且太小的硬體解不可靠。這張卡說 16 × 16 可以，解出來全是 0、沒有錯誤。

### 壞了怎麼辦

播放流程只有一條規則：硬體的解碼器說不行，就丟掉它，用軟體的從留著的最後一個 key frame 解起，已經顯示過的不要。這部影片之後都用軟體。聲音不停；key frame 在 10 秒前的 1080p 60 fps，開發機上約 0.2 秒接上，4K 約 0.6 秒（用解碼的速度算的）。

| 什麼事 | 怎麼知道 | 另外要做的 |
| --- | --- | --- |
| 格式、大小、額度不行 | 建的時候就說不行 | 一開始就用軟體，看不出來 |
| 一包解不了 | FFmpeg 或驅動說錯（FFmpeg 預設會吞掉一部分，要開 `AV_EF_EXPLODE`） | 壞的資料不再交給驅動；檔案真的壞了由軟體的解碼器說 |
| 卡住 | 一張等超過 1 秒；renderer 自己也數 2 秒，驅動可能卡在一個呼叫裡回不來 | D3D11 的 device 當成沒了：所有硬體解碼器都說不行，這個 GPU process 不再收新的 |
| 解出來是錯的，沒有錯誤 | 第一次用之前解一小段已知的影片，比對像素（Firefox 也有這種檢查） | 這次執行不再用硬體 |
| GPU process 結束 | 通道斷了 | Browser 記得它結束時有沒有在解碼：有的話，新的不開硬體解碼 |

最後一列是為了一件事：GPU process 最近當掉第 3 次時，Viz 會退回 Browser 的 process（[RFC 0250](../0250-gpu-process/README.md) 第 41 條）。一部會弄當驅動的影片因此最多弄當它一次。

### 安全

GPU process 有每個分頁的畫面。現在網頁進不去：它收的是 renderer 排好的 frame 和像素。硬體解碼之後，網頁給的壓縮資料會進去，由 FFmpeg 解析、由驅動解碼。

- 它的 sandbox 和 renderer 一樣緊，只多 win32k（RFC 0250 第 94 條），手上也沒有 renderer 的 handle（RFC 0262）。攻破它的人看得到、改得了所有分頁的畫面；拿不到檔案、網路和別的 process 的記憶體。
- **FFmpeg 的解析部分是 RFC 0258 那條線的例外**（第 2 條）：那份原本說 FFmpeg 只在 renderer 的 sandbox 裡跑。當時擔心的兩件事在這裡不成立：GPU process 已經沒有 renderer 的 handle，硬體解碼也不會跟著 Viz 退回 Browser 的 process。剩下的風險是上一點說的。
- 在 GPU process 裡跑到的 FFmpeg 只有解析的那一部分；熵解碼、運動補償這些解像素的程式不會跑到。
- Chromium 和 Firefox 在 Windows 上也是在 GPU process 裡用 C++ 或 C 解析。

### 和 RFC 0264 同時做

兩份只在**解碼器的介面**碰在一起。它由 RFC 0264 的第 1 段定，這份到第 3 段才照它接上硬體的那一種；前兩段只動 GPU process 和它的訊息，`<video>` 用不到。下面的少留一件，第 3 段就得回頭改播放流程：

| 介面要留的 | 沒留會怎樣 | RFC 0264（2026-12-24） |
| --- | --- | --- |
| 建解碼器的方法由外面交給播放流程，像 `AudioSinkFactory` | 硬體的那一種在 `renderer`，`media` 建不出來。聲音的解碼器是 `media` 自己建的（`audio_decoder`），不能照抄 | 沒有寫 |
| 拿不到畫面時分得出「還要更多包」和「正在做」，做好了叫醒影像的 thread | 顯示卡還在解，播放流程就以為要再送 | 寫了 |
| 交一包時可以說「現在收不下，等一下再交」 | 在路上最多 4 包；滿了只能讓影像的 thread 停在那裡等，暫停和拖曳也跟著等 | 沒有寫 |
| 隨時可以說「這個解碼器不行了」，剛建好、一張都沒解出來時也可以；和「檔案壞了」分開 | 該換軟體接著播的，變成網頁看得到的 `MEDIA_ERR_DECODE` | 沒有寫 |
| 一張畫面可以已經在 GPU 上：播放流程只知道時間、大小和色彩，丟掉就是還回去 | 硬體解的畫面放不進來 | 寫了。但是它的「player 留著像素」（GPU process 重開時重新交、`drawImage`）對這種畫面不成立 |
| 解碼器說得出最多給人拿著幾張，播放流程不等比它多的（Chromium 的 `CanReadWithoutStalling()`） | 硬體的打算最多 8 張，等第 9 張會一直等下去。Firefox 的軟體解碼排 10 張，RFC 0261 的假播放器也是 | 還沒定排幾張 |

從最後一個 key frame 起的封包留著，兩份都要（那份的第 2 段給沒有人看的影片，這份的第 3 段換軟體時接上）：先做到的做。

兩份都會改的，後 merge 的那一份 rebase 時處理：

- `viz` 畫影片的 shader 和 `protocol` 的 `viz.rs`：那份加旋轉，這份加 NV12。
- 假播放器（`crates/shell/tests/it/videos.rs`）：那份打算把 `bench.py video` 改成播真的 `<video>`；這份的前兩段靠假播放器交畫面，所以它要留著，真的另外加。
- `crates/protocol/MESSAGES.md` 是產生的，重跑一次就好。

### 測試

- **不用顯示卡的**：同一個介面後面放一個假的硬體解碼器，用 FFmpeg 的軟體解，把畫面放進 Y、UV 兩張 texture。測訊息的順序、代、上限、壞訊息、每一種失敗和換軟體、畫面活多久。CI 上跑。
- **真的顯示卡**：開發機上另外指定才跑，一次一個：和軟體解的逐像素比；sandbox 裡也比。**不放進 `cargo test --workspace`**：原型讓這台的影片引擎當掉過，要重新開機才好（`details.md` 的「顯示卡當掉的經過」）。
- **量**：`bench.py video` 加上硬體的（CPU、掉幾張、第一張多快、記憶體）；啟動到第一個 frame 有沒有變慢。
- **手動**：真的看一部 4K 60 fps 的影片；看的時候讓 GPU process 當掉（`about:gpucrash`）。
- 測不到的寫進 `docs/test-gaps.md`：NVIDIA 和 Intel 的驅動；FFmpeg 走 D3D11VA 的那一段沒有 fuzz（它的 fuzzer 在 Linux 上，只跑軟體解碼）。

### 分階段

每一段可以各自 merge。前兩段不用等 RFC 0264；第 3 段等它的第 1 段（「和 RFC 0264 同時做」）。

1. **Viz 收得下已經在 GPU 上的畫面**：降權之前建 D3D11 的 device；兩個 device 都開得了的 texture 和池子；取樣 NV12；`CreateSharedImage` 的新來源。畫面先用 D3D11 自己畫的圖，不解碼，由 RFC 0261 留下的假播放器交。
2. **解碼器放進 GPU process**：`grempreg` 帶 D3D11VA 的 release；`media_ffmpeg` 的硬體解碼器；解碼的 thread、訊息、上限、卡住和自我檢查；假的解碼器。同一個假播放器改成送壓縮的封包。
3. **接上 `<video>`**：先試硬體、換軟體、拖曳、沒有人看時放掉、GPU process 重開、`drawImage`；量；預設打開。

粗估 6 個 commit、7,000 行左右（一半是測試），和 RFC 0261 差不多。

## 缺點

- **網頁的資料進了 GPU process**，由 C 的程式和驅動處理（「安全」）。
- **每次啟動都多建一個 D3D11 的 device**，沒有影片也一樣：GPU process 慢 65 到 83 ms，記憶體多多少還沒有單獨量。
- **畫面在 GPU 上多複製一次**：時間量不出差別，但是 RFC 0258 的 M4 因此從「不複製」改成「不經過 CPU」。
- **驅動的問題變成我們的問題**：只有一張 AMD 的卡可以試。NVIDIA 和 Intel 上靠自我檢查和換軟體擋。最壞的情況是整台電腦的影片引擎當掉，別的程式也不能用硬體解碼，要重新開機（原型用 D3D12 碰到的）。
- **CI 測不到真的解碼。**
- **兩條路要一直保持一樣**：同一部影片的顏色、時間、大小，不管誰解都要相同。

## 理由和其他做法

完整的比較在 `details.md` 的「選項的比較」。

- **專用的解碼 process**（Firefox 在 macOS 和 Linux 上，Chromium 在 ChromeOS 上）：當掉或被攻破時碰不到頁面的畫面，沒有影片時沒有代價，FFmpeg 也不用進 GPU process。但是三個平台都要多做一種 process 的啟動、sandbox、重開，而且 texture 的 handle 要由 Browser 轉交，RFC 0262 剛定下 Browser 不收 child 交來的 handle。
- **Media Foundation 解析 H.264**（Firefox 走這條）：系統的元件，安全更新跟著 Windows，不用改 fork；原型在 sandbox 裡試過，能用。但是它包得比較高層，出問題時能繞的辦法不多：Chromium 2023 年整個換掉它，Firefox 的 VP9 和 AV1 也正在換成 FFmpeg。它可能默默改用軟體解；VP9 的元件不是每台 Windows 都有；和軟體解碼是兩套行為；降權之前還要真的解一次（連同建 device 共 84 到 94 ms）。一樣是不安全的語言在 GPU process 裡解析。
- **用 Rust 解析，自己呼叫 D3D11**（Chromium 的分法，它用 C++）：最安全，也守住 RFC 0258 那一句。ChromeOS 的 `cros-codecs` 有 H.264 和 VP9 的解析器可以用，但是解碼的順序和給驅動的參數要自己寫，約 2,000 行，各家驅動的怪癖只能碰到才知道。訊息和 Viz 那一側都一樣，之後要換過去只動解碼器。
- **D3D12 解碼**：不用複製，不用另外建 device，省一點記憶體。但是一個 process 一張卡只有一個 D3D12 的 device，解碼弄壞它，Viz 的也沒了；在這台上兩種用法都讓影片引擎當掉過，別家的顯示卡上也有人回報問題；Chromium 有，預設關著，Firefox 沒有。
- **在 renderer 解析，只送解好的參數**：GPU process 不碰壓縮資料的結構，但是參數照樣要檢查，還要大改 FFmpeg。
- **三個平台一次做完**：太大，一次看不完；共用的部分先用一個平台試過，後面才不會重做。
- **不做**：4K 在一般的筆電上播不順，影片一直耗電；路線圖的 L3 也等它。

## 先例

`details.md` 的「其他瀏覽器怎麼做」。照兩家的：在 GPU process、D3D11、硬體優先、太小的用軟體。照 Chromium 的：訊息的樣子、在路上最多 4 包、畫面和解碼器分開活。照 Firefox 的：在 GPU process 裡用 FFmpeg 的 D3D11VA（它只給 VP9 和 AV1 用，現在只有 Nightly 和 Developer Edition 打開）、最多 8 個、先解一小段來檢查。都不照的：每一張一律複製（兩家的合成也用 D3D11，和解碼同一個 device，所以多半不用複製；我們的 Viz 是 D3D12）；解到一半壞了用留著的封包接上（Chromium 是整個重新開始）。

## 已決定的事項

2026-12-24 確認：

1. **解碼器在 GPU process**（Chromium 在 Windows、macOS、Linux 上，Firefox 在 Windows 上）。
   - 為什麼：畫面是給 Viz 用的，在同一個 process 裡不用跨 process 交 texture；process、sandbox、重開、watchdog 都已經有了；第一部影片不用等另一個 process 啟動。
   - 代價：網頁的壓縮資料進到看得到所有分頁畫面的 process；解碼器或驅動當掉時所有分頁重畫（「壞了怎麼辦」的最後一列讓它最多一次）。
   - 不選專用的解碼 process：當掉和被攻破都只影響影片，比較安全。但是三個平台都要多做一種 process，texture 的 handle 要由 Browser 轉交，RFC 0262 剛定的規則要開例外。
   - 軟體解碼不跟著搬，留在 renderer（RFC 0258 第 5 條）：它不用碰顯示卡，可以待在最嚴的 sandbox；硬體出事時也靠它接手。當時的理由哪些還成立，在 `details.md` 的「解碼器在哪個 process」。
2. **H.264 由 FFmpeg 解析**（它的硬體解碼），解像素的是顯示卡。
   - 為什麼：和軟體解碼是同一份解析，順序、時間、什麼算錯都一樣，硬體出事時接得上；要寫的最少；各家驅動的怪癖照用它處理過的；VP9 只多編一個元件。
   - 代價：約 10,200 行 C 在 GPU process 裡讀網頁的資料，所以 RFC 0258 的「安全」加上這個例外；要重發 `grempreg` 的 release。
   - 不選用 Rust 解析：最安全，但是要自己寫約 2,000 行再加測試，各家驅動的怪癖也要自己碰到才知道，而我們只有一張 AMD。之後想收緊時可以換過去，只動解碼器。
   - 不選 Media Foundation：能用，安全更新也跟著 Windows。但是它一樣是不安全的語言在 GPU process 裡解析，和軟體解碼是兩套行為，出問題時能繞的辦法不多：Chromium 2023 年整個換掉它，Firefox 的 VP9 和 AV1 也正在換成 FFmpeg。
3. **用 D3D11 解碼，自己的 device，每張在 GPU 上複製一次給 Viz**。
   - 為什麼：解碼弄壞 device 時只壞解碼的，Viz 照樣畫；Chromium 和 Firefox 都用它，驅動被測得最多；之後把影片直接交給作業系統當一層（L3），Chromium 用的也是 D3D11 的 device。
   - 代價：device 要在 GPU process 降權之前建好，每次啟動多 65 到 83 ms，沒有影片也一樣；比 D3D12 多用一點記憶體（1080p 一部，主記憶體多 69 MiB、GPU 多 35 MiB）；每張多一次 GPU 上的複製，時間量不出差別。RFC 0258 的 M4 原本說「解碼的畫面不複製就能合成」，改成「不經過 CPU」。
   - 不選 D3D12：不用複製，也不用另外的 device。但是一個 process 在一張卡上只有一個 D3D12 的 device，解碼弄壞它，Viz 的也沒了；在開發機上兩種用法都讓影片引擎當掉過；Chromium 有，預設關著，Firefox 沒有。
   - 還沒證實的：D3D11 同時好幾個解碼器會不會也讓影片引擎當掉。第 2 段開始前補試。
4. **範圍和分三段照這份寫的**：三個平台共用的部分和 Windows 的 H.264；不做的在「不在範圍內」，三段在「分階段」。
   - 為什麼：做完時 Windows 上的 MP4 就預設用硬體解碼；每一段都能各自 merge，前兩段和 RFC 0264 同時做。
   - VP9 的 D3D11VA 這次就編進 `grempreg` 的 release，之後不用為了它再發一次。先不用：建解碼器的訊息只收 H.264。
   - 不選連 VP9 一起做：要多等 RFC 0264 的第 2 段（WebM）；用 VP9 的主要是 YouTube，先要有 MSE，現在做看不太到差別。

## 待決定

每一段開始時只定那一段的。括號裡是 2026-12-24 的看法。

第 1 段：

- D3D11 的 device 怎麼建才不讓啟動變慢（先照順序建、量多多少；看得出來的話，先畫視窗的 UI 再建，或讓兩個 device 同時建：`sunaba` 現在一次只讓一條 thread 拿著一開始的 token）。
- 兩邊都在 CPU 上等，或用兩個 device 共用的 fence（CPU 上等；解碼的 thread 等的代價還沒有單獨量）。

第 2 段：

- 解碼的 thread 共用一條，或一個解碼器一條（共用：device 只有一個，操作本來就要排隊）。
- 上限的數字；解碼器的 texture 照 FFmpeg 一律 17 張，或照影片的 level 配（照 level；影片用得比它說的多時解不下去，換軟體）。
- 自我檢查：做不做、什麼時候做、結果要不要留到下次執行（第一次用之前做，不留）。
- 多久算卡住（1 秒和 2 秒）。
- 照不照 Chromium 擋掉的驅動清單（照，`details.md` 的「Chromium 擋掉的驅動」）。
- 開始前先補試：D3D11 同時好幾個解碼器；sandbox 裡比像素；照播放的速度跑時的 CPU。上次試的時候影片引擎已經壞了，結果不算數。

第 3 段：

- 高度的門檻（360）。
- `drawImage` 怎麼拿像素：向 GPU process 要一張回來，或那部影片改用軟體解（看 RFC 0264 的第 4 段那時做好了沒）。
- 沒有人看的影片多久放掉解碼器。
- 什麼時候預設打開：先借到 NVIDIA 和 Intel 的機器試過，或直接打開、靠自我檢查和換軟體（直接打開）。

## 之後的可能

- Windows 的 VP9：同一條路，元件已經在 release 裡（第 4 條）；原型試過，像素相同。等 MSE。
- macOS（VideoToolbox）和 Linux（VA-API 或 Vulkan Video）：共用的部分不用改。
- 解析換成 Rust 的。
- L3：現在複製到我們的 texture，之後可以直接複製到要給作業系統那一層的 buffer【推論】。
- 解碼器每張用自己的 texture、原樣給 Viz，省掉複製（Firefox 只給 VP9 和 AV1）。
- HEVC、AV1、10 bit。

# RFC 0274 的細節：H.264 和 AAC 用系統的解碼器

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

2026-12-26 查的和量的，在 M4 的 Mac 上（Darwin 25.6.0）。標【推論】的是從讀到的東西推出來的，沒有試。原型在 `prototype/`，不合併。

## 其他瀏覽器怎麼做

2026-12-26 讀各家當天的主線。AAC：

| | macOS | Windows | Linux |
| --- | --- | --- | --- |
| Chrome、Brave、Electron | 自己帶 FFmpeg 的 | 同左 | 同左 |
| Chromium（預設，`proprietary_codecs` 關著） | 不支援 | 不支援 | 不支援 |
| Fedora 的 Chromium | — | — | 打開支援，但是用系統的 `ffmpeg-free`，由它決定有哪些 |
| Firefox | AudioToolbox（`AppleATDecoder`） | Media Foundation（`CLSID_CMSAACDecMFT`） | 系統的 `libavcodec`，53 版以上每一版各有一份對應的程式；沒裝就播不了 |
| Ladybird | AudioToolbox | Media Foundation | 系統的 `libavcodec`，60 到 63 版 |
| Safari、WebKitGTK | 系統的 | — | GStreamer，看系統裝了哪些外掛 |
| Servo | GStreamer 的 `gst-libav`，也就是 FFmpeg，跟著 Servo 一起發 | 同左 | GStreamer |

- Chrome 只有 xHE-AAC 用系統的（macOS 的 AudioToolbox、Windows 的 Media Foundation），在 GPU process 裡。
- H.264 大致一樣：自己帶 AAC 的也自己帶 H.264，用系統的也都用系統的。Chromium 預設連硬體的 H.264 也不用（`media/base/supported_types.cc` 一開始就回答不行）。Firefox 自己帶的 FFmpeg（`media/ffvpx`）兩種都沒有編。
- 沒有查到的：Edge 的 AAC（Microsoft 只寫了 H.264 預設用 Media Foundation）；Servo 帶的那一份 FFmpeg 裡有沒有 AAC；Brave 和 Electron 有沒有簽授權。
- 沒有一家用 Symphonia。

### Ladybird：今年剛做完同一件事

它和我們一樣，原本自己帶全部的 FFmpeg。理由寫在 commit 和 PR 裡：不再自己發要付授權費的解碼器，準備好可以發佈。

| 日期 | 做了什麼 | commit |
| --- | --- | --- |
| 2026-09-17 | macOS 的 AAC 換成 AudioToolbox（+775 行） | `af0034f285` |
| 2026-09-24 | Linux 改用系統的 `libavcodec`；自己帶的 FFmpeg 拿掉 H.264、HEVC、AAC | `c9b28fd56f`，PR 12164 |
| 2026-10-23 | Windows 的 AAC 和 H.264 換成 Media Foundation（AAC +814 行） | `64279cb7f7`、`7e4951bd70` |
| 2026-11-12 | Linux 的安裝檔建議一起裝系統的 `libavcodec` | `ff81dd9a37` |
| 2026-12-04 | Windows 的 H.264 用顯示卡解，還是經過 Media Foundation | `72ac7cfa1d` |

碰到的問題，我們也可能碰到：

- **macOS 的 sandbox 擋了 AudioToolbox 要用的一個呼叫，結果是整個 process 當掉**，不是回報失敗（`3513e5b972`）：它的設定連 `fcntl` 都一個一個放行，漏了 `F_GETPATH`。我們的設定沒有管 `fcntl`，試的時候也沒有碰到。
- **兩份 FFmpeg 在同一個 process 裡會搶名字**（`0443bc7ab5`）：在 Alpine 上，系統的 `libavcodec` 叫到自己帶的 `libavutil`，因此當掉。我們自己的那一份是靜態連結的，會不會搶要另外看。
- **每個大版本的結構都不一樣**：用到結構的那幾個檔案，照每一版的標頭各編一次，編的時候從 ffmpeg.org 下載標頭。

## 三個平台的系統有什麼

| | H.264 | AAC |
| --- | --- | --- |
| macOS | VideoToolbox，硬體和軟體都有。machopo 現在要求一定要硬體 | AudioToolbox：LC、HE-AAC 兩版、5.1（試過） |
| Windows | 顯示卡經過 D3D12，要先解析好。或 Media Foundation：Baseline 到 High，到 level 5.1、4096 × 2304，硬體和軟體都有 | Media Foundation：LC 和 HE-AAC v1 到 6 個聲道，v2 是雙聲道（Microsoft 的文件） |
| Linux | 顯示卡經過 VA-API，要先解析好；驅動有沒有 H.264 看發行版（`../0270-hardware-decoding-linux/details.md` 的「H.264 的驅動」） | 沒有固定的 |

- AAC 沒有硬體解碼，系統的也是在 CPU 上解。
- Windows 的 N 版沒有 Media Foundation 的解碼器，要另外裝 Media Feature Pack。

## X 的影片

用瀏覽器開三則公開的貼文（2024-05、2025-12、2026-07），看它的 HLS 播放清單：

- 畫面全部是 H.264（`avc1.4D…` 的 Main、`avc1.64…` 的 High），聲音全部是 AAC-LC（`mp4a.40.2`）。沒有 VP9、AV1、HEVC。
- 分段的 MP4，用 `MediaSource` 播。
- 從最小的一種開始，270p 到 320 × 320。這比現在交給硬體的下限（128 × 360）矮，現在是 CPU 解的。

X 的上傳說明建議 H.264 High 加 AAC-LC，並且寫明不收 HE-AAC。沒有看的：GIF、直播、Safari 拿到的清單。

## Symphonia 和 FFmpeg 的 AAC

`prototype/symphonia/`：`aac-compare` 把一個檔案的 AAC 解成 f32，`diff` 和 `ffmpeg` 9.0.2 解出來的對齊之後比。Symphonia 是 machopo 現在用的那個版本（`a0fded45`）。

| 檔案 | 差別（比聲音小多少） | 最大的一個樣本差 |
| --- | --- | --- |
| FFmpeg 編的 LC，32 到 256 kb/s，48 kHz 雙聲道 | 132 到 138 dB | 0.0000004 |
| Apple 編的 LC，32 到 256 kb/s，12、32、48 kHz 雙聲道 | 133 到 135 dB | 0.0000017 |
| Apple 編的 HE-AAC | 只解出下半部：取樣率是一半的 24 kHz | — |
| Apple 編的 HE-AAC v2 | 只解出下半部，而且變成一個聲道 | — |
| 5.1 的 LC（`crates/media/tests/data/surround.m4a`） | 不收：`aac too complex` | — |

- 另外試過單聲道、22.05 kHz 和分段的 MP4，也在同一個範圍（130 dB 以上），沒有一包出錯。
- 開頭編碼器補的那一段（FFmpeg 編的 1,024 個 frame，Apple 的 2,112 個）Symphonia 不會去掉，要照檔案說的自己丟。現在 `media` 拆 MP4 時就知道要丟多少。
- HE-AAC 有兩種寫法：檔案明說有高音那一半的，Symphonia 不收；沒有明說的，它當成 LC 解出下半部。
- **速度**：600 秒、128 kb/s 的解碼 361 到 368 ms（五次），約播放的 1,600 倍。`ffmpeg` 整個程式單執行緒是 0.53 到 0.54 秒的 CPU，含拆檔案，所以只能說差不多。

## AudioToolbox 在 sandbox 裡

`prototype/macos/at.c`：把 machopo 的 sandbox 設定套在自己身上，再建 `AudioConverter`、解完一個檔案。LC、HE-AAC、HE-AAC v2（各 60 秒，48 kHz 雙聲道）和 5.1（0.2 秒）的結果都一樣：

| | renderer 的設定 | GPU process 的設定 |
| --- | --- | --- |
| 直接用 | 建不起來（`fmt?`） | 建不起來（`fmt?`） |
| 進 sandbox 之前先建一個再丟掉 | 能用，之後建一個 0.1 ms | 同左 |
| 多放行讀 `/System/Library/Components` 和找 `com.apple.audio.AudioComponentRegistrar` | 能用，第一個 5 ms | 能用，第一個 6 ms |
| 只放行其中一樣（用 LC 試） | 都不行 | 都不行 |

- 解出來的能量和沒有 sandbox 時一樣。還沒有和 FFmpeg 逐樣本比。
- 沒有 sandbox 時，60 秒的 LC 約 25 到 41 ms，HE-AAC 約 35 到 44 ms。
- 每個 process 的第一個：4.4 到 5.1 ms（十次）。整個程式的記憶體最多 11 MB，沒有另外量 AudioToolbox 佔多少。
- 先建的那一個用雙聲道的 LC 就夠，之後 HE-AAC 兩版和 5.1 都能用。

| | 先建一個 | 多放行兩樣 |
| --- | --- | --- |
| 沒有聲音的分頁 | 每個 renderer 啟動時多約 5 ms | 沒有代價 |
| sandbox | 設定不變，但是先連上的系統服務不會斷，見下一節 | renderer 多一個找得到的系統服務，多一個能讀的資料夾 |
| macOS 更新之後 | 靠它把東西都留在 process 裡，沒有文件保證 | 靠這兩樣就夠，也沒有文件保證 |

Windows 的 Media Foundation 在 GPU process 的 sandbox 裡解 H.264，RFC 0265 試過，要在降權之前先開過。AAC 的和 renderer 的 sandbox 都還沒有試。

### 先建的那一個會留下連線

2026-12-27 開始寫之前查到的，M4、macOS 26。sandbox 只擋「找」服務，進去之前就連上的照樣能用：

- 現在的 renderer 進 sandbox 時只連著 `com.apple.logd` 和 `com.apple.system.notification_center`（`sandbox_init` 自己連的）。
- 先建一個 `AudioConverter`，會多連 `com.apple.cfprefsd.daemon`、`com.apple.cfprefsd.agent` 和 `com.apple.audio.AudioComponentRegistrar`，丟掉它也不會斷。在 sandbox 裡 registrar 照樣回答；沒有先建的就問不到（`prototype/macos/kept.c`）。

不留連線的辦法有兩個，都試過：

| | 直接呼叫解碼器 | 名單由 Browser 傳進來 |
| --- | --- | --- |
| 做法 | 進 sandbox 之前只 `dlopen` 系統的 `AudioCodecs.component`；之後用它自己的介面（`AudioCodec.h`、`AudioComponentPlugInInterface`，都公開），不經過 `AudioConverter` | Browser 用 `AudioComponentFetchServerRegistrations` 問 registrar，renderer 用 `AudioComponentApplyServerRegistrations` 收，再用 `AudioConverter`。沒有找到別人這樣做的：在 WebKit 的 `GPUProcessCocoa.mm`（全部）、`WebProcessCocoa.mm` 和 `WebProcessPoolCocoa.mm`（只看了前半）裡找這兩個名字，都沒有 |
| 多連的服務 | 沒有 | 沒有 |
| sandbox 的設定 | 不變 | 多放行讀 `/System/Library/Components` |
| 要多久 | 載入約 0.8 ms；函式的名字從系統的 `Info.plist` 查的話約 5 ms | 名單約 30 KB、問一次約 9 ms；renderer 收下約 3.5 ms |
| 靠什麼沒有保證的 | 三個函式的名字（系統的 `Info.plist` 有列） | 兩個私有函式 |
| 記憶體安全 | 要自己守：見下面 | `AudioConverter` 守著 |

直接呼叫解碼器（`prototype/macos/codec.c`）：LC、HE-AAC 兩版在 renderer 的 sandbox 設定裡解出來的，和 `AudioConverter` 的一樣。用 `AudioComponentRegister` 登記給 `AudioConverter` 用不行：登記時還是要連 registrar。

**它不看給它的空間多大**：檔案的設定說 6 個聲道、我們說 2 個時，它照 6 個寫，寫到空間外面。每次都給 8 個聲道、2,048 個 frame 的空間（64 KB），弄壞的封包和設定約 140 萬個都沒有寫出去，在 Guard Malloc 底下約 50 萬個也沒有當掉（`prototype/macos/codec_fuzz.c`）。`AudioConverter` 同樣的輸入沒有寫出去過。真的寫時，設定不直接用檔案的，由讀懂的欄位重新組一份。

### 解出來的和 FFmpeg 的差在哪裡

用 `crates/media_ffmpeg/tests/samples` 的三段，兩種呼叫方式都一樣：

- HE-AAC 兩版最多差 0.000031。LC 那一段最多差 0.042，因為它有用亂數代替的雜音，每次解都不同。
- **HE-AAC 的第一個封包少 962 個 frame**（1,086 個，不是 2,048 個）：系統把解碼器自己的延遲去掉，FFmpeg 留著，值幾乎是 0。要和現在對齊，就在開頭和跳過去之後補回來。
- 壞掉、空的、切斷的封包沒有聲音，下一個照樣解。
- 壞掉的封包可能解出不是數字的值（NaN、無限大），要換成 0。
- **檔案沒說自己是 HE-AAC 時**，`AudioConverter` 只解下半部，直接呼叫的解碼器也不會說。要自己看，見下一節。

### 從封包看出是不是 HE-AAC

2026-12-27，M4、macOS 26。`.aac` 檔案的標頭說不出自己是 HE-AAC，MP4 的有時也只說下半部，現在的 FFmpeg 是解了才知道。

- **系統的 `AudioFileStream` 不能用**：給它一個加上 ADTS 標頭的封包就說得出是哪一種，但是它也要連 `com.apple.audio.AudioComponentRegistrar`。不留連線的 renderer 裡連不到，什麼都說不出來。原型沒看出來，是 `a_sound_is_decoded_in_the_sandbox` 抓到的。
- **解碼器自己不說**：標頭檔裡 249 個四個字母的代號都當成屬性問過，送 LC 的封包和送 HE-AAC 的之後，回答一樣（只差兩個，看起來是指標）。
- **所以從封包本身看**：做出上半部的資料放在 LC 的解碼器會跳過的一種元素裡，但是要把前面的聲音都解開才知道它從哪裡開始。改成找每個長得像的地方，弄掉它，用 LC 再解一次，聲音沒變就是。

「弄掉」怎麼做，用 245 個自己編的檔案（FFmpeg 和 `afconvert`；靜音、很小聲、突然開始的、雜音、單音；1、2、4、6 個聲道）的 10,120 個封包量的。粗體的是選的，也沒有漏看：

| 做法 | 至少一個封包看錯的檔案 |
| --- | --- |
| 拿掉，差 0.00001 以內算一樣，只聽一段 | 66 |
| 拿掉，每個 bit 都一樣，只聽一段 | 42 |
| 拿掉，再把內容換掉，只聽一段 | 23 |
| 只把內容換掉（一到三種），聽兩段 | 65、42、30 |
| 拿掉，差 0.000001 以內，聽兩段 | 5 |
| 拿掉，每個 bit 都一樣，聽兩段 | 0 |
| **拿掉，再把內容換掉，差 0.000001 以內，聽兩段** | **0** |

「聽兩段」是把同一個封包送兩次：一個封包的後半要到下一個才聽得到。選最後一種，不選「每個 bit 都一樣」：同樣的封包解兩次，最後一位的捨入會跟著呼叫時堆疊的位置變，剛好一樣不能當成條件。

加上 5.1 的 HE-AAC 和 WPT 的檔案，305 個檔案、19,351 個封包裡只看錯 1 個（WPT 的 `movie_300.mp4` 中間，剛好像），只看第一個封包的話沒有看錯。看錯時 LC 的由 HE-AAC 的解碼器解，聲音一樣，只是取樣率是兩倍。每個檔案多花 1 到 3 ms。


## VideoToolbox 的軟體解碼器

`prototype/macos/vt.m`，M4，2026-12-26。VideoToolbox 除了硬體，也有自己的軟體解碼器，不碰顯示卡。套上 GPU process 的 sandbox 設定，和 `ffmpeg` 解的逐 byte 比：

| 影片 | 結果 |
| --- | --- |
| `pictures.mp4`（178 × 146，High，有 B-frame） | 48 張相同 |
| `grays.mp4`（640 × 360） | 24 張相同 |
| `flash-and-beep.mp4`（64 × 48，Constrained Baseline） | 75 張相同 |
| `moving.mp4`（636 × 362，左邊和上面有裁切） | 內容偏了 (2, 4)：和硬體的一樣是系統裁錯位置，產品的程式已經避開（RFC 0267）；第一張偏回來之後，抽樣比的點都相同 |
| 1080p、4K，各 120 張（沒有 sandbox） | 相同；解完各約 0.8 秒、1.3 秒 |

- 建一個約 34 到 53 ms。畫面一樣是 IOSurface，後面的路不用改。
- 沒有試：`<video>` 裡的耗電。

2026-12-27 再試（`prototype/macos/vt_more.m`，同一台，沒有 sandbox）：

| 試什麼 | 結果 |
| --- | --- |
| 大小：16 × 16、18 × 34、48 × 48、126 × 90、320 × 180、480 × 270 | 和 `ffmpeg` 逐 byte 相同 |
| 裁切後任一邊小於 16：2 × 2、4 × 4、8 × 8、14 × 14、2 × 16、16 × 2、6 × 130 | 每一包都是 -8969。照編碼的大小（16 × 16）建也一樣，用產品的程式試的。**先拿掉參數裡的裁切就解得了**（下面） |
| 640 × 352，參數說可能是交錯的，其實沒有 | 相同 |
| 交錯的（MBAFF） | 亮度都對，顏色有一小塊不對。和編碼器（x264）自己的畫面比，`ffmpeg` 40 張都對，VideoToolbox 錯 10 張，一張最多 347 個取樣點（共 112,640 個），到下一個 key frame 為止；每次都一樣。兩個 field 分開編的（PAFF）手邊做不出來，沒有試 |
| 隨機改壞或截短一包，500 次 | 都有回答，最久 46 ms，沒有卡住或當掉。錯誤多半是 -8969。約一半的次數系統不報錯，給壞掉的畫面 |
| 同時解 1080p 1、4、8、16 部 | 系統的 `VTDecoderXPCService` 用 40、111、201、382 MB，一部約 22 MB，沒有錯誤。每張約 3.5 ms，總量不隨部數變快 |
| 同時解 640 × 352 32 部 | 124 MB，沒有錯誤 |

- **它不看 H.264 自己寫的範圍**（黑是 0 還是 16），要由格式的描述說（`kCMFormatDescriptionExtension_FullRangeVideo`）。沒說時把全範圍的當成有限範圍的，再換算成要的格式，整張的值都錯。硬體的會自己看，所以 RFC 0267 沒有碰到。是和 CPU 比的測試抓到的。

**裁切後不滿 16 的**（2026-12-27，用產品的程式）：SPS 裡「有沒有裁切」只是一個 bit，後面跟著四個數字。把那個 bit 改成 0、四個數字拿掉，其他的照抄，系統就當成 16 × 16 的整塊解，再由 Viz 自己裁。封包裡再說一次的也要改。試了 2 × 2、4 × 4、8 × 8、14 × 14、2 × 16、16 × 2、6 × 130、16 × 18、1920 × 8，各 12 張，經過 Viz 畫出來都和 FFmpeg 解的逐 byte 相同。

## 網頁怎麼知道播不播得了

2026-12-27 讀 Chromium 和 Firefox 當天的 `main`。

**Chromium**：renderer 自己回答，要問的時候直接問 GPU process，不經過 Browser。

- 直接說播得了的：H.264 和 AAC（xHE-AAC 除外）。編的時候選了要帶有專利的格式就算有，沒有編 FFmpeg 的解碼器也一樣。VP9 和 AV1 看自己帶了沒有。
- 要問的：HEVC、Dolby Vision，macOS 和 Windows 的 xHE-AAC、AC-3。renderer 一啟動就問（`RenderMediaClient` 的 `GetSupportedConfigs`）；網頁問的時候還沒有回答，main thread 就停下來等。
- 回答只分到 profile，不看 level 和大小。
- GPU process 當掉時清成空的。沒有找到之後再填回去的地方。

**Firefox**：GPU process 告訴主 process，由它轉給每個網頁的 process（`GPUChild::RecvUpdateMediaCodecsSupported`、`ContentParent::BroadcastMediaCodecsSupportedUpdate`）。分硬體和軟體。還沒收到之前 `canPlayType()` 回答什麼沒有查到。

**machopo**（「已決定的事項」第 7 條）：和 Chromium 的 H.264 一樣不問，但是不一律說播得了，因為有兩種情況是 renderer 自己就知道播不了的：沒有 GPU process，和系統的 AAC 解碼器沒有載入成功。

## GPU process 當掉時，播到一半的影片

2026-12-27 讀 Chromium 和 Firefox 當天的 `main`，沒有真的讓它們當掉來試。

**Chromium**：當成解碼失敗，網頁收到錯誤。連線斷了時 `MojoVideoDecoder` 對還沒解完的都說 `kDisconnected`，它自己不會再連一次。`DecoderStream` 只在一張都還沒解出來時換下一個解碼器，解出過就是錯誤。`WebMediaPlayerImpl::OnError` 只有 Windows 上的「顯示卡重設」會重新開始播；剛重開又錯就放棄。

**Firefox**：換一個新的解碼器接著播（`MediaFormatReader::Update`）。連著當掉最多換 2 次（`media.rdd-process.max-crashes`），解出一張就重新算；超過就是錯誤。

**machopo**：

- 新的 GPU process 本來就會來：第 3 次當掉（隔 5 分鐘少算一次）才退回 Browser 的 process，那裡沒有解碼器。當掉時正在用硬體解影片的話，新的不再用硬體，所以是 VideoToolbox 的軟體解碼器接手。
- 網頁剛開、和 GPU process 的通道還沒接上時也是同樣的情形：原本馬上換成 FFmpeg。所以就算當掉時選擇報錯，「等通道來」還是要做。

## Media Foundation：不解 H.264，為什麼解 AAC

RFC 0265 第 2 條不選它解析 H.264。當時的理由放到 AAC 上：

| 當時的理由 | H.264 | AAC |
| --- | --- | --- |
| 配 D3D12 時讓影片引擎當掉過 | 是 | 不碰顯示卡 |
| 會默默改用軟體解 | 是 | 本來就只有軟體 |
| 包得太高層，各家驅動出問題時難繞 | 是 | 沒有驅動 |
| 別的瀏覽器在離開它 | Chromium 2023 年換掉；Firefox 的 VP9 和 AV1 正在換 | 沒有看到。Firefox 的 AAC 用它（`WMFDecoderModule.cpp`）；Chrome 的 AAC 用 FFmpeg，但是 xHE-AAC、AC-3、DTS 這些用它（`media_foundation_audio_decoder.cc`） |
| 不安全的語言解析網頁的資料 | 在看得到所有分頁畫面的 GPU process | 一樣是，但是可以留在 renderer；現在的 FFmpeg 也是 C |
| 和軟體解碼是兩套行為 | 是 | 不會中途換解碼器；但是三個平台各一套，要各自測 |
| 不是每台 Windows 都有 | N 版沒有 | N 版沒有 |

還要試的：在 renderer 的 sandbox 裡能不能用。H.264 的在 GPU process 裡要先開過一次，降權之後不能用 `CoCreateInstance`，AAC 的可能也是【推論】。不行的話，放到 GPU process，或 Windows 也用 Symphonia（少了 HE-AAC 和 5.1，而且解碼器又變成我們帶的）。

## FFmpeg 只留解析

讀 fork 的 `machopo-v9.1-4`。有硬體時，`ff_h264_execute_decode_slices`（`h264_slice.c`）一開始看到 `hwaccel` 就回去，`decode_slice` 不會跑。只有它會用到的：

| 檔案 | 做什麼 | 行數 |
| --- | --- | --- |
| `h264_cabac.c`、`h264_cavlc.c` | 把每一塊的資料從壓縮的位元讀出來 | 3,671 |
| `h264_mb.c`、`h264_mb_template.c` | 算出每一塊的像素 | 1,173 |
| `h264_loopfilter.c` | 把塊和塊的邊界磨平 | 847 |

合計約 5,700 行，另外還有它們用的組合語言。留下的是標頭、參考清單、順序和時間。

**還沒有試著編**。要處理的【推論】：

- `h264dec.c` 初始化時會準備前兩個檔案的表和算像素用的函式，要跳過。
- 出錯時補畫面的程式（`ERContext`）也是算像素的，一起拿掉。
- FFmpeg 的 `configure` 沒有這個選項，要在 fork 改幾處，每次升級都要重看。
- 沒有硬體時要在開始就說錯，不能走到拿掉的地方。

和 FFmpeg 的解碼器比，換成自己用 Rust 寫解析要多少：Chromium 的 `h264_parser.cc`、`h264_decoder.cc`、`h264_dpb.cc` 合計約 3,900 行，不含替每種驅動填參數的。`cros-codecs` 的解析、順序和解碼器約 6,200 行，含測試，和驅動分開，但是只支援 Linux。逐項的比較在 `../0265-hardware-decoding-windows/details.md` 的「2. 誰解析 H.264」和 `../0270-hardware-decoding-linux/details.md` 的「誰解析」。

## 只留解析有沒有專利的問題

2026-12-26 查的，不是法律意見。**比帶完整的解碼器小，但不是沒有**：

- Via LA 收費的單位是「解碼器」，沒有查到只有解析算不算。
- **Fedora 認為算**：2022 年把 Mesa 的 H.264 拿掉，雖然像素是顯示卡解的。維護者的說法是，誰放上最後一塊、讓整套能用，誰就要付錢；顯示卡的廠商沒有替客戶處理這個授權（LWN 的報導，原信沒有讀到）。我們的解析加上驅動，就是一套能用的。
- Chromium 關掉 `proprietary_codecs` 時，連硬體的 H.264 也一起關掉。

別人為了不碰專利，都沒有留解析：

| | Windows | Linux |
| --- | --- | --- |
| Firefox | Media Foundation 解析 | 系統的 `libavcodec` 解析，再叫 VA-API |
| Ladybird | Media Foundation 解析；2026-12-04 起像素用顯示卡解 | 系統的 `libavcodec` 解析，再叫 VA-API 或 Vulkan |
| 自己帶的 FFmpeg | 硬體解碼只有 VP9 和 AV1 的（Ladybird）；沒有編 H.264（兩家） | 同左 |

三種做法：

| | FFmpeg 只留解析 | 全部交給系統 | 自己用 Rust 解析 |
| --- | --- | --- | --- |
| 專利的疑慮 | 還有一些 | 最小，自己沒有 H.264 的程式 | 和第一種一樣 |
| Windows 要做的 | 改 fork | 新的解碼器，Ladybird 的約 1,900 行（和 AAC 共用 335 行） | 約 3,900 行 |
| Linux 要做的 | 同一份 fork | 執行時載入，顧好幾個大版本 | 和 Windows 同一份 |
| Linux 沒有另外裝東西 | AMD、Intel 看驅動 | 播不了 | AMD、Intel 看驅動 |
| Linux 的 NVIDIA、虛擬機 | 播不了，等 Vulkan | 播得了（CPU） | 播不了，等 Vulkan |
| 風險 | 每次升級 FFmpeg 都要重看 | Media Foundation 配 D3D12 在我們的電腦上讓影片引擎當掉過 | 各家驅動的怪癖 |

Ladybird 接 Media Foundation 和 D3D12 時碰到的（`72ac7cfa1d`），做的時候要避開：

- 一次交給它太多會讓顯示卡卡住，要等到剩不到 2 張在解。
- 內建的 H.264 解碼器用固定幾張 texture，全部在外面時會永遠停住，也不報錯。
- 沒有打開低延遲模式時，它先扣住 16 張加上每條 thread 一張才開始交出來。

## Linux 沒有顯示卡可以解 H.264 時

| | 播不了 | OpenH264 | 使用者裝的 `libavcodec` |
| --- | --- | --- | --- |
| 播得了什麼 | 有 VP9 的網站照常 | README 只保證 Constrained Baseline；RELEASES 說後來加了 Main 和 High 的 B-frame，沒有試 | 全部，HE-AAC 和 5.1 也有 |
| 授權 | 沒有帶 | Cisco 編好的那一份有明文的 AVC 授權，條件是由使用者的電腦從 Cisco 下載 | 使用者的發行版決定 |
| 要寫的 | 沒有 | 下載、驗證、更新，再加一個解碼器 | 每一版 `libavcodec` 的結構都要對一次（Ladybird 顧 60 到 63 四版） |
| sandbox | 不變 | 要載入下載來的程式 | 進 sandbox 之前要先載入，連它的一串依賴 |
| 誰這樣做 | Chromium（預設） | Firefox，只給 WebRTC 用【照記憶】 | Firefox、Ladybird、Fedora 的 Chromium |

**Vulkan 解碼解決得了哪些**（2026-12-26 查的，沒有試）：

| | Vulkan 解碼 | 使用者裝的 `libavcodec` |
| --- | --- | --- |
| NVIDIA 官方的驅動 | 可以，Pascal（GTX 10 系列）以後、550.40.07 以後的驅動；更舊的卡不行 | 可以，用 CPU |
| 沒有裝 RPM Fusion 的 Fedora | 不行，Fedora 的 Mesa 連 Vulkan 的 H.264 也拿掉了 | 要先裝 RPM Fusion 的 |
| 虛擬機 | 不行 | 可以 |
| 要另外裝 | 不用，跟著驅動 | 要 |
| 省電 | 是 | 否 |
| 我們測得到嗎 | 要有 NVIDIA 的電腦 | 可以 |

- **RTX 50 系列現在解 H.264 會花掉**：NVIDIA 論壇從 2026-07-31 起有幾個人回報，5070 Ti 和 5080、驅動 610 和 620 都有，RTX 3080 Ti 沒有。12 月 15 日有人說測試版 621.73.04 修好了，但是那一版的說明沒有寫到；穩定版什麼時候有不知道。做的時候要照驅動的版本擋。
- 怎麼接：FFmpeg 有 Vulkan 的 H.264，解析還是同一份，只多編一個元件。Ladybird 的約 900 行；NVIDIA 只走 Vulkan，不走 VA-API。Firefox 只在 Nightly 打開（RFC 0270 查的）。
- 另外的好處：NVIDIA 上的 VP9 也變成用顯示卡解。

## Linux 系統的 FFmpeg 不是同一個

2026-12-26 查的，沒有在 Linux 上試。版本是 Repology 記的。

| 發行版 | FFmpeg | `libavcodec` | H.264 |
| --- | --- | --- | --- |
| Ubuntu 24.04 | 6.1 | 60 | 有【照記憶】 |
| Debian 13 | 7.1 | 61 | 有：打包的設定沒有關掉（看的是開發中的那一版） |
| Ubuntu 26.04、26.10 | 8.0、8.1 | 62 | 有【照記憶】 |
| Arch | 9.1 | 63 | 有：打包的設定沒有關掉 |
| Fedora 43、44、45 | 7.1、8.1、9.0 | 61、62、63 | FFmpeg 自己的關掉了，改叫 Cisco 的 OpenH264（下面）；FFmpeg 自己的在 RPM Fusion |
| openSUSE Tumbleweed | 9.1，也有舊的 | 63 | 論壇上說只有 OpenH264；完整的在 Packman |
| Ubuntu 22.04、Debian 12 | 4.4、5.1 | 58、59 | Ladybird 不支援這麼舊的 |

同一個大版本裡結構不變，換大版本就會變，所以現在要顧 60 到 63 四版。

**Fedora 上的 Firefox 為什麼播得了 H.264**：它用系統的 `libavcodec`，不看裡面是誰在解。

- Fedora 的 Firefox 套件建議一起裝 `ffmpeg-free`。它的 `libavcodec` 沒有 FFmpeg 自己的 H.264，但是接了 OpenH264，並且建議一起裝 Cisco 的那一份；沒裝時是一個空的代替品，解不了。
- Firefox 優先用 FFmpeg 自己的，沒有才用 OpenH264（`media.ffmpeg.allow-openh264`，只有 Nightly 預設關著，註解說它有些影片解得不對）。
- 授權：OpenH264 編好的那一份由 Cisco 散布，授權費由 Cisco 付。
- OpenH264 的 README 只寫 Constrained Baseline，但是 2.0.0 起的發行說明有 Main 和 High 的 B-frame。X 用的 Main 和 High 它解不解得對，沒有試。
- 裝了 RPM Fusion 的 `ffmpeg` 或 `libavcodec-freeworld` 時，就是 FFmpeg 自己的，也才能用顯示卡解：`configure` 裡 VA-API 的 H.264 要有 FFmpeg 自己的 H.264 解碼器。

所以顯示卡解不了時說播不了的話，同一台 Fedora 上 Firefox 播得了、machopo 播不了；用系統的 `libavcodec` 就和它一樣。

要做的：

- **接它的程式**：只用 CPU 解的一份就夠四版用，用顯示卡解的要每一版各一份（下面）。
- **每個 renderer 和 GPU process 都要在進 sandbox 之前載入**，和現在的 libva 一樣（RFC 0270）。`libavcodec` 會再拉進很多別的：Debian 13 的直接依賴 36 個套件。多花的時間和記憶體沒有量。
- **兩份 FFmpeg 在同一個 process 裡**：我們的是靜態連結的，另外還自己定義了 `va` 開頭的函式，系統的會不會叫錯要試，Alpine 這種用 musl 的尤其是（Ladybird 在那裡當掉過）。
- **CI 在每個發行版的容器裡各跑一次**，CPU 解的不用顯示卡。
- **沒裝或太新時**：`canPlayType()` 說播不了，安裝說明寫要裝什麼。

**複雜的大多是用顯示卡解的那一半**（看的是 Ladybird 的程式和四版的 `frame.h`）：

| | 只用 CPU 解 | 也用顯示卡解（VA-API） |
| --- | --- | --- |
| 碰到的結構 | `AVFrame` 和 `AVPacket` 開頭的幾個欄位，四版的位置一樣；其他的用 FFmpeg 的函式讀寫（`av_opt_*`） | `AVCodecContext`、`AVFrame` 後面的欄位和 VA-API 的結構，每一版不同 |
| 要編幾份 | 一份，載入時檢查欄位的位置對不對，不對就當成沒有 | 每一版各一份（Ladybird 也是） |
| FFmpeg 出新的大版本 | 檢查過、把收的上限加一 | 再加一份綁定 |
| 要在哪裡載入 | 只有 renderer | renderer 和 GPU process |
| 在 CI 上測得到嗎 | 可以，每個發行版一個容器 | 要有顯示卡 |
| 失去什麼 | AMD、Intel 的 H.264 從顯示卡退回 CPU，比較耗電，4K 可能跟不上；VP9 照舊用顯示卡 | — |

1080p 的 H.264 用 CPU 解沒有問題：FFmpeg 單執行緒約 320 fps（M4，RFC 0258），一般的筆電慢幾倍。

做完之後還在的：

- FFmpeg 每出一個大版本就要跟，Arch 這種滾動更新的會最先壞：沒跟上之前，H.264 在那裡播不了。
- 安全修正跟著發行版，我們的 fork 先挑進來的那些它不一定有。
- 每台電腦的 FFmpeg 不同，出問題時要先問是哪一版。

## 其他格式也有這個問題嗎

2026-12-26 查的，不是法律意見。標【照記憶】的沒有查。

| 格式 | machopo 現在 | 專利 | 要處理嗎 |
| --- | --- | --- | --- |
| H.264、AAC | 自己帶 | Via LA 收費，軟體也算 | 要，這份 RFC |
| HEVC | 沒有 | 兩個以上的專利池在收費，Access Advance 寫明軟體也算；2015 年說過單獨下載的軟體不收，現在還算不算沒有查到 | 不自己帶。之後要做就只用系統和顯示卡的 |
| VP9 | 自己帶（FFmpeg） | Google 說免費；Sisvel 有專利池在收費，合約列的對象都是裝置（手機、電腦、電視、機上盒），整份沒有提到軟體 | 不用。Chromium、Firefox、Ladybird 都自己帶 |
| AV1 | 圖片（AVIF，`heifer`）；影片還沒有 | 和 VP9 一樣有 Sisvel 的專利池。Dolby 2026-03 為了 AV1 和 HEVC 告 Snap，沒有查到判決 | 現在不用，要看後續 |
| Opus | 自己帶（FFmpeg） | Xiph、Broadcom、Microsoft 給免費的授權；Vectis 有專利池，只向硬體收費，寫明不對開源軟體 | 不用 |
| MP3 | 自己帶（Symphonia） | Fraunhofer 和 Technicolor 2017-04 結束授權 | 不用 |
| FLAC、Vorbis、WAV | 自己帶（Symphonia） | 沒有聽說有人收費【照記憶】 | 不用 |
| PNG、JPEG、GIF、WebP、BMP、ICO | 自己帶 | 沒有聽說有人收費【照記憶】 | 不用 |

- **分界在這裡**：H.264、AAC、HEVC 的持有人一開始就說要收費，軟體也算。VP9、AV1、Opus 是設計成免費的，後來有人主張自己的專利也在裡面，收費的對象是賣裝置的。

**還沒支援的**。Chromium 的 `media/base/supported_types.cc` 把格式分成兩種，`proprietary_codecs` 關著時只留後一種。之後加格式照它分：

| | 影像 | 聲音 | 怎麼做 |
| --- | --- | --- | --- |
| Chromium 當成有專利的 | H.264、HEVC、Dolby Vision、MPEG-4 Part 2、MPEG-2、VC-1 | AAC（含 xHE-AAC）、AC-3、E-AC-3、AC-4、DTS、MPEG-H、ALAC、AMR、GSM | 不自己帶，要做就用系統的 |
| Chromium 當成免費的 | VP8、VP9、AV1、AV2、Theora | Opus、Vorbis、FLAC、MP3、PCM、IAMF | 可以自己帶 |

- 前一種裡有的可能已經過期：AC-3 在 2017 年；E-AC-3 的最後一件查到的是 2026-01-30；MPEG-4 Part 2 專利池的最後一件是 2026-07-19。都是新聞和志工整理的，而且網頁上很少用到，不急著加。
- VVC（H.266）兩邊都沒有：Chromium 沒有這種格式。它有專利池在收費，軟體也算。
- VP8：2013 年 Google 和 MPEG LA 談好，任何人都能免費用。
- AV2：Sisvel 說正在準備專利池，和 AV1 一樣。Theora 和 IAMF 只是照 Chromium 分，沒有另外查。
- 圖片：HEIC 裡面是 HEVC，不自己帶。JPEG XL 是設計成免費的【照記憶】，Chrome 和 Firefox 都決定要支援；它的專利沒有查到定論。
- **DRM** 是另一種授權：Netflix 這類網站要 Widevine，那是 Google 的程式，要和 Google 簽約【照記憶】。machopo 沒有做。
- **程式碼的授權**拿掉 H.264 和 AAC 之後還在：VP9 和 Opus 用的 FFmpeg 是 LGPL 2.1，Symphonia 是 MPL 2.0。要附的東西在 `../0271-nightly-builds/details.md` 的「授權」。

## 參考資料

- Chromium：`media/base/supported_types.cc`、`media/gpu/h264_decoder.cc`、`media/parsers/h264_parser.cc`（2026-12-26 的 `main`）；`content/renderer/media/render_media_client.cc`、`media/base/mime_util_internal.cc`、`media/mojo/services/gpu_mojo_media_client.cc`（2026-12-27 的 `main`）。
- Ladybird：`Libraries/LibMediaCodecs/`、`Meta/CMake/vcpkg/overlay-ports/ffmpeg/portfile.cmake`、`Meta/CMake/system_ffmpeg_headers.cmake`。
- Brave 的 `infra/config/gn_args.py`、Electron 的 `build/args/all.gn`、Fedora 的 `chromium.spec`、Servo 的 `python/servo/gstreamer.py`、WebKit 的 `GStreamerRegistryScanner.cpp`。
- Firefox：`dom/media/platforms/apple/`、`dom/media/platforms/wmf/`、`dom/media/platforms/ffmpeg/`；[支援的影音格式](https://support.mozilla.org/en-US/kb/audio-and-video-firefox)。
- Microsoft：[H.264 解碼器](https://learn.microsoft.com/en-us/windows/win32/medfound/h-264-video-decoder)、[AAC 解碼器](https://learn.microsoft.com/en-us/windows/win32/medfound/aac-decoder)、[Windows 的 N 版](https://support.microsoft.com/en-us/windows/media-feature-pack-for-windows-n-8622b390-4ce6-43c9-9b42-549e5328e407)。
- X：[上傳影片的建議](https://docs.x.com/x-api/media/quickstart/best-practices)。
- [OpenH264](https://github.com/cisco/openh264)、[cros-codecs](https://github.com/chromeos/cros-codecs)。
- 其他格式的專利：Sisvel 的 [VP9](https://www.sisvel.com/licensing-programmes/audio-and-video-coding-decoding/video-coding-platform/) 和 [AV1](https://www.sisvel.com/licensing-programmes/audio-and-video-coding-decoding/video-coding-platform-av1/)（連同那裡的合約草稿）、[Vectis 的 Opus](https://opuspool.com/)、[Opus 自己的說明](https://opus-codec.org/license/)、[Access Advance 的 HEVC](https://accessadvance.com/topic-what-do-we-license/)、[2015 年的軟體不收費](https://www.streamingmedia.com/Articles/News/Online-Video-News/HEVC-Advance-Makes-Some-Software-Royalty-Free-114938.aspx)、[Dolby 告 Snap](https://accessadvance.com/2026/03/24/access-advance-licensor-sues-snap-inc-for-av1-and-hevc-patent-infringement/)、[MP3 結束授權](https://www.iis.fraunhofer.de/en/ff/amm/consumer-electronics/mp3.html)、[MPEG-4 Part 2 的最後一件](https://phoronix.com/news/Last-MPEG-4-Patent-Expired)、[VP8 的協議](https://hacks.mozilla.org/2013/03/google-and-mpeg-la-announce-agreement/)、[VVC](https://accessadvance.com/?p=484)、[AV2](https://www.sisvel.com/insights/av2-is-coming-sisvel-is-prepared/)。
- Vulkan 解碼：[NVIDIA 的需求](https://developer.nvidia.com/vulkan/video/get-started)、[RTX 50 系列的回報](https://forums.developer.nvidia.com/t/h-264-vulkan-video-decoder-produces-severe-artifacts-on-all-h-264-content/378828)、[Fedora 的說明](https://fedoraproject.org/wiki/Hardware_Video_Acceleration)；Ladybird 的 `PlatformFeatureDecisions.cpp`、`FFmpegVulkanVideoDecoderImplementation.cpp`。
- Fedora 的 Firefox：[`firefox.spec`](https://src.fedoraproject.org/rpms/firefox/blob/rawhide/f/firefox.spec)、Firefox 的 `FFmpegDataDecoder.cpp` 和 `StaticPrefList.yaml`、[Fedora 的 OpenH264 說明](https://fedoraproject.org/wiki/OpenH264)、[OpenH264 的發行說明](https://github.com/cisco/openh264/blob/master/RELEASES)。
- 系統的 FFmpeg：[Repology](https://repology.org/project/ffmpeg/versions)、[Fedora 的 `ffmpeg.spec`](https://src.fedoraproject.org/rpms/ffmpeg/blob/rawhide/f/ffmpeg.spec)、[Arch 的 `PKGBUILD`](https://gitlab.archlinux.org/archlinux/packaging/packages/ffmpeg/-/blob/main/PKGBUILD)、[openSUSE 的論壇](https://forums.opensuse.org/t/unable-to-play-h264-video-in-mpv-on-latest-tumbleweed-snapshot/186237)；Ladybird 的 `SystemFFmpeg.cpp`、`system_ffmpeg_headers.cmake`。
- Fedora 為什麼拿掉 Mesa 的 H.264：[LWN](https://lwn.net/Articles/910978/)。
- AAC-LC 和 H.264 的專利：`../0271-nightly-builds/details.md` 的「H.264 和 AAC」。

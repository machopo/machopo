# RFC 0274 的細節：H.264 和 AAC 用系統的解碼器

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

2026-12-26 查的和量的，在 M4 的 Mac 上（Darwin 25.6.0）。標【推論】的是從讀到的東西推出來的，沒有試。寫「現在」的是查的那時候，在動手之前。原型在 `prototype/`，和 machopo 分開編。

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
| Windows | 顯示卡經過 D3D12，要先解析好。或 Media Foundation：Baseline 到 High，硬體和軟體都有。文件說到 4096 × 2304，軟體的試到 7680 × 4320 都解得了 | Media Foundation：LC 和 HE-AAC v1 到 6 個聲道，v2 是雙聲道（試過） |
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

Windows 的 Media Foundation 不用先建一個，先載入 DLL 就夠，看「Media Foundation 的 AAC」。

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

能不能在 sandbox 裡用，看下面兩節。

**RFC 0265 的電腦上為什麼當掉過**：還是不知道。當時的原型沒有限制同時在解幾張，也沒有開低延遲，Ladybird 遇過同樣的事。2026-12-27 兩樣都加上再試，4K 沒有事；換大小時當掉，是少了另一個保護（「Media Foundation 的 H.264，用顯示卡」）。

## Media Foundation 的 AAC

`prototype/windows/`，2026-12-27，Windows 11（build 26300）。全部在 renderer 的 sandbox 設定裡解。

**在 sandbox 裡能用**，條件是降權之前先載入兩個 DLL：`mfplat.dll` 和 `MSAudDecMFT.dll`。

| 降權之前 | 結果 |
| --- | --- |
| 什麼都不做 | 不能用 |
| 只載入 DLL | 能用。約 4.4 ms、0.4 MiB；連 H.264 的一起載入約 5.3 ms、0.5 MiB |
| 再叫 `MFStartup` | 也能用，但是 renderer 會一直留著使用者登錄機碼的 handle。不需要 |

- 不叫 `MFStartup`，解出來的一樣。解碼器直接向 DLL 的 `DllGetClassObject` 要：降權之後 COM 用不了。
- `mfplat.dll` 要延後載入。直接連結會帶進 `user32.dll`，renderer 的 sandbox 從一開始就不給 win32k，每一個 renderer 都會起不來。

**和 `ffmpeg` 解的比**：

| 聲音 | 差別 |
| --- | --- |
| LC，8,000 到 96,000 Hz，單聲道和雙聲道 | 比聲音小 119 dB 以上，長度一樣，不用位移 |
| HE-AAC、v2、5.1 的 HE-AAC | 小 116 到 134 dB。開頭沒有像 macOS 那樣少 962 個 frame |
| 3 到 6 個聲道的 LC | 第一段最多差 0.036，之後都在 0.0000001 以內。樣本是從中間切的，第一段缺了前一段的資料 |
| 有用亂數代替的雜音 | 小 29 和 37 dB，兩邊的亂數本來就不同 |
| 7.1 | 不收（FFmpeg 和 macOS 可以） |

- 檔案沒說自己是 HE-AAC 時，它自己看得出來：給第一個封包、叫它全部吐出來，型別就是兩倍的取樣率。macOS 的要自己找。
- **晚一包**：第二個封包進去才給第一段，最後一段要叫它吐出來才有。每一段都是完整的，沒有遇到 Firefox 說的不完整的一段。
- 跳過去（flush）之後從頭解，每個 byte 都一樣。
- 10 分鐘的雙聲道約 0.8 秒的 CPU，`ffmpeg` 約 0.6 秒；多用約 1 MiB。
- 改壞的封包：12 組、共約 5 萬次，都有回答，之後同一個和新的解碼器都解得和原來一樣。沒有不是數字的值，但是會有很大的值，要限制範圍。
- 檔案的設定不原樣交給它：和 macOS 一樣，由讀懂的欄位重新組一份，只收 LC（加上 HE-AAC 兩版）和 1 到 6 個聲道。
- 型別要寫標準的 12 種取樣率（HE-AAC 本身的到 48,000）。12,345 這種不收，換成照規格同一張表的那一個就行。
- 24,000 Hz 以下的 LC（語音常見），打開時它先說自己是兩倍的取樣率，送出第一段時才改回來（`MF_E_TRANSFORM_STREAM_CHANGE`）。照打開時的當真，這些檔案都會播不了。
- 封包只給到 8,192 個 byte：規格裡 6 個聲道最多 4,608 個，太長的它不一定處理得完。

**晚的那一包拿不到早一點的**（2a 時試的，都和正常解的比）：

| 做法 | 結果 |
| --- | --- |
| 每一包之後叫它吐出來（`COMMAND_DRAIN`） | 有聲音，但是每一段都是重新開始的，最多差 0.2 到 1.3 |
| 後面補一個空的封包 | 錯誤（`E_FAIL`） |
| 後面補一個只有結尾記號或填充的封包 | 下一段壞掉 |
| `CODECAPI_AVLowLatencyMode`、`MF_LOW_LATENCY` | 設得進去，沒有作用 |

Chromium 的 `MediaFoundationAudioDecoder` 也是晚一包，等檔案結束（end-of-stream buffer）才叫它吐出來。所以在播放流程加了「後面沒有了」（`AudioDecoder::finish`）。

**壞掉的封包**（2a 時量的）：

| 情形 | 它做什麼 |
| --- | --- |
| 全新的解碼器，第一包就壞 | 叫它吐也沒有東西，所以打開檔案時看得出來 |
| LC 的中間壞一包 | 多半自己補一段漸小的聲音，下一段受一點影響，之後一樣 |
| HE-AAC 的中間壞一包 | 有的補一段；有的整包吞掉、什麼都不說，前一包的也留著不出來 |
| 雙聲道的 HE-AAC 裡混進一個聲道的（全是 0 的 40 個 byte 剛好是） | 之後的好封包也都沒有聲音，一直到 flush |

所以規則是：送了一包、前一包的聲音沒出來，就是兩包之一壞了。叫它吐出留著的，再單獨解這一包：這一包自己有聲音，壞的就是前一包，留著的那一段是這一包的，不能當成前一包的；不然留著的是前一包的。然後從這一包重新開始。

## Media Foundation 的 H.264，只用 CPU

同一個原型、同一天，AMD 的 32 條 thread 的電腦。不給它顯示卡，顯示卡的 DLL 一個都沒有載入。

**在兩種 sandbox 裡都能用**，renderer 的和 GPU process 的，只要降權之前載入 `msmpeg2vdec.dll`。解的程式一樣，速度差不多。

**像素**，和 `ffmpeg` 解的逐 byte 比：

| 影片 | 結果 |
| --- | --- |
| 126 × 90 到 7680 × 4320、Baseline 到 High、多個 slice、16 張參考、open GOP、全範圍、黑白 | 相同 |
| 交錯的（MBAFF），CABAC 和 CAVLC | 相同（macOS 的顏色有一小塊不對） |
| 中途換大小（320 × 180、854 × 480、126 × 90） | 和分開解的相同 |
| 左邊或上面有裁切 | **位置錯**，而且右邊和下面沒有寫，留著原本在記憶體裡的東西。先拿掉參數裡的裁切就相同，和 macOS 同一個辦法 |
| 編碼的高是 32 或 48（64 × 32、48 × 48、64 × 48、96 × 48、480 × 48） | 每張有一點不同；和編碼前的比，只比 `ffmpeg` 的差 0.1 dB，看不出來 |
| 編碼的寬不到 48，或高是 16 | 一張都沒有，也不報錯 |
| 10-bit、4:2:2、4:4:4 | 說不行 |

大小都是編碼的（16 的倍數）。裁切後很小的（2 × 2 到 14 × 14），編碼的是 16 × 16，所以一樣解不了。寬 48、高 64 起的都相同。

**CPU**，1 條 thread，每張幾 ms：

| | Media Foundation | `ffmpeg` | 幾倍 |
| --- | --- | --- | --- |
| 180p | 0.5 | 0.3 | 1.6 |
| 360p | 1.4 | 0.9 | 1.5 |
| 720p | 5.0 | 3.4 | 1.5 |
| 1080p | 6.9 | 3.3 | 2.1 |
| 4K | 13.6 | 6.3 | 2.1 |

照這樣算，1080p、每秒 60 張約用掉一個核心的 41%，`ffmpeg` 約 20%。是自己做的測試影片，不同的內容會不同。

- **低延遲一定要開**（`CODECAPI_AVLowLatencyMode`）：最多壓著 2 張（有 B-frame 時本來就要等的）。不開的話，1 條 thread 壓 12 到 15 張，照它預設的 thread 數壓到 40 張，和 Ladybird 說的一樣；1 條 thread 解 4K，記憶體從 97 變成 123 MiB，8 條時到 413 MiB。
- **thread 要自己說幾條**：預設的比 1 條只快約兩成，CPU 多用四成。開低延遲時，4 條解 1080p 約快三成。
- 建一個 3 到 11 ms。1080p 約用 41 MiB，360p 約 9 MiB。同時 32 部 360p、8 部 1080p 都沒有錯誤。
- 跳過去（flush）之後從頭解，每個 byte 都一樣。中間一個 B-frame 壞掉時，只少那一張。
- 改壞的封包：24 組、各 2,000 次，都有回答，最慢 70 ms；之後同一個和新的解碼器都解得和原來一樣。壞掉之後它可能既不收也不給，要當成錯誤，不能一直重試。改壞的參數可能要很大的畫面，大小要自己先看過。
- 沒有試：真的影片、只有 2 到 4 個核心的電腦、Windows 10、ARM。

**動手前再量的三件事**（2026-12-27，同一台電腦，各 300 張，低延遲）：

- **要它給 I420 還是 NV12**：每個 byte 都一樣，I420 不比較慢（1080p 約 2,010 比 2,040 到 2,290 ms；4K 約 2,080 到 2,185 比 2,380 到 2,708 ms）。播放流程用的是 I420，所以要 I420，不用自己拆 U 和 V。
- **畫面要不要複製出來**：每張都配一塊新的記憶體、複製出來，1080p 多花約 10%，4K 約 20%。所以不複製：畫面留在解碼器寫的那塊記憶體裡，畫完還回去再用。
- **幾條 thread**：720p 起用 3 條，更小的 1 條。CPU 的總量 3 條時和 1 條差不多，8 條時多約三成。

| | 1 條 | 2 條 | 3 條 | 4 條 | 8 條 |
| --- | --- | --- | --- | --- | --- |
| 360p | 445–463 ms | | 376 | 361 | |
| 1080p | 2,011 | 1,833 | 1,362 | 1,403 | 1,531 |
| 4K | 2,082–2,185 | | 1,627 | 1,499 | 1,542 |

**寫的時候才知道的**：

- 左邊或上面有裁切時位置錯，只有要它給 NV12 時才會；I420 是對的（五種裁切，左、上各 16 的，和左 2 上 4 的）。照樣先拿掉裁切：不花什麼，也不用靠這個說明裡沒寫的差別。
- 它說輸出的 buffer 要每個 pixel 2 個 byte，實際只寫 1.5 個。照 1.5 個給會被拒絕，剛好 16 倍數又最大的影片就播不了。
- 沒有畫面的封包（只有參數、或都是別的東西）它收下，什麼都不說。FFmpeg 說是錯誤，Chrome 的播放因此停下來；我們自己看出來，也當成錯誤。
- 改壞的封包它也不說：約 23,000 個（三分之二改壞過），錯誤只有我們自己擋掉的空封包。
- 影片中途換了參數（全範圍換成一般的），FFmpeg 把換之前的最後一張標成新的範圍；從參數自己讀的是對的。

## Media Foundation 的 H.264，用顯示卡

`prototype/windows/` 的 `mfgpu --api=12`（當時叫 `mf12`），2026-12-27，RX 7900 XTX，驅動 32.0.32031.5009（和 RFC 0265 同一台、同一版）。Media Foundation 解析，用我們的 D3D12 device 解像素，在 GPU process 的 sandbox 設定裡。照 Ladybird 的做法開低延遲、限制同時在解的張數。一次只跑一個程式，每次跑完都看 Windows 的錯誤報告，再用現成的 `ffmpeg` 核對影片引擎。

**結論：完整的影片都對，但是擋不住弄壞的。** 換大小之前要先收完：第一次漏了這一步，讓影片引擎當掉（`LiveKernelEvent` 141，和 RFC 0265 那次同一種，要重新開機），補上之後換了 374 次都沒事。之後保護都在，解弄壞的封包時又當掉一次（2026-12-27 15:34）。同一張卡上改用 D3D11 沒有當掉（「Media Foundation 的 H.264，用顯示卡，D3D11」）。

和 CPU 解的逐 byte 相同：

| 試什麼 | 結果 |
| --- | --- |
| 360p、720p、1080p，各 300 張 | 相同。全速 1080p 一秒約 850 張，每張只用 0.2 ms 的 CPU（CPU 解要 6.9 ms） |
| 4K，共 3,300 張，照播放的速度和全速；最長一次 1,800 張 | 核對過的 180 張相同，沒有停住過 |
| 多個 slice、open GOP、交錯的、Baseline、全範圍 | 相同 |
| 左邊和上面有裁切 | 和 `ffmpeg` 相同：texture 是整張的，自己裁就好 |
| 跳過去（flush）、拿著 4 張不還 | 相同 |
| 兩種大小（320 × 180 和 854 × 480）交替 40 段，換之前先收完 | 相同；另外不讀回來的 5 次也沒事 |
| 六種大小（180p 到 4K）輪流 30 段，換之前先收完 | 相同；另外不讀回來的 3 次也沒事，其中一次拿著 4 張不還 |
| 好幾個解碼器同時，共用一個 device，各有自己的 thread：360p 2、4、8、32 個，1080p 2、8 個，4K 4 個 | 相同，共 15,540 張 |
| 好幾個同時，而且各自在不同的時候換大小：兩種大小的 2、4、16 個，六種大小的 4 個，共換 495 次 | 相同，共 15,600 張 |
| 1080p 8 個同時，照每秒 60 張 | 跟得上（沒有讀回來比） |

**當掉的那一次**：表裡交替 40 段的那一部，換大小時直接給下一包，那時可能還有一張沒解完。9 秒內 device 就沒了（`0x887A0020`，驅動內部的錯誤），接著 `ffmpeg` 用 D3D11 也不會回來。

- **要先收完**：給新大小的第一包之前，等在解的都解完，把解碼器裡剩下的收完（`END_OF_STREAM`、`COMMAND_DRAIN`），等那些也解完，再 flush。Ladybird 就是這樣做，跳轉和結束時也是。每次最多 34 ms（4K 換到別的大小、每張讀回來時），不讀回來最多 21 ms。原型看 SPS 變了沒有來決定。
- 原因應該是換大小時舊的解碼器和 texture 被丟掉，而顯示卡還在用【推論】。同一部、同樣的設定，補上之後跑 5 次都沒事。沒有拿掉它再當一次來證實；當掉的那次之前還有 11 次卡住、被結束的程式，也可能有關係。
- FFmpeg 解析、D3D12 解像素的那條路，在同一張卡上試過 8 種大小輪流換、最多 4 個同時，沒有事（`../0265-hardware-decoding-windows/details.md` 的「重開機之後，兩種各試一輪」）。
- 影片什麼時候換大小由網頁決定（MSE），所以這一步不能漏：SPS 有任何不同就先收完，不只看是不是 key frame、寬高有沒有變。

**在 sandbox 裡要先準備什麼**：降權之前載入 DLL、叫 `MFStartup`，不用先建一個解碼器。沒叫 `MFStartup` 時建得起來，前幾張也對，之後要畫面時永遠等不到：各跑 10 次，沒叫的 10 次都這樣，有叫的都正常。那時影片引擎沒有事。

**好幾個同時的速度**：32 個 360p 一起全速，合計一秒約 2,760 張；8 個 1080p 約 1,340 張（都有讀回來比）。32 個解碼器共多用 310 MiB 的記憶體。

**弄壞的封包**：四個解碼器同時，兩個解弄壞的、兩個解完整的，第九輪時一張一直解不完，device 沒了（`0x887A0006`），`ffmpeg` 也不會回來，重新開機才好。低延遲、限制同時在解的張數、換大小前先收完，當時都有做。原因不知道。

沒有試：和 Viz 共用 device、別的顯示卡。

## Media Foundation 的 H.264，用顯示卡，D3D11

`mfgpu --api=11`，2026-12-27，同一台、同一版驅動。照 Firefox（`9addff35c7` 的 `DXVA2Manager.cpp`、`WMFVideoMFTManager.cpp`、`MediaChangeMonitor.cpp`）：解碼器用 D3D11 的 device，開低延遲；換大小時收完、flush，再換一個新的解碼器。Firefox 的合成也是 D3D11，預設用同一個 device，不用複製；Viz 是 D3D12，所以另外開一個 device，每張在顯示卡上複製到兩邊都打得開的 texture，在 CPU 上等它做完。一次只跑一個程式，共 35 次，每次之後看 Windows 的錯誤報告、用 `ffmpeg` 核對影片引擎。

**結論：沒有當掉過，完整的影片都對，包括讓 D3D12 當掉的那種組合。** 但是只有一張顯示卡，弄壞的封包也只試了約 3,650 個。

| 試什麼 | 結果 |
| --- | --- |
| 360p、1080p、4K，一次一個；拿著 4 張不還 | 和 CPU 解的逐 byte 相同 |
| 兩種和六種大小（180p 到 4K）輪流，換了約 280 次；換新的解碼器，或留著同一個 | 相同 |
| 好幾個同時：360p 2、4、8 個，1080p 8 個，4K 4 個（沒有讀回來比）；各自換大小的 4 個，共約 270 次 | 相同。合計一秒：360p 8 個約 1,980 張，1080p 8 個 1,270 張，4K 4 個 490 張 |
| 弄壞的封包，一個解碼器，七種弄壞的方式 | 沒有當掉，之後再解一部完整的都對 |
| 弄壞的和完整的同時解，各兩個；360p、1080p、換大小的，最長 12 輪 | 沒有當掉，之後再解一部完整的都對 |

上面三列比過的 15,480 張全部相同。解弄壞的封包時，解出來的不是每張都和 CPU 解的一樣，還沒有查完；`main` 的解碼器（FFmpeg 配 D3D12）也這樣，所以和選哪一種無關。

**要多少**

| | D3D11，複製一次 | 只用 CPU（上面） |
| --- | --- | --- |
| 1080p，每秒 60 張 | 一個核心的 5% | 41% |
| 4K，每秒 60 張 | 3% | 82% |

- 多開一個 device：這 35 次是 36 到 124 ms，中位數 63 ms；RFC 0265 量的中位數是 42 ms，差在哪裡沒有查。RFC 0273 的 ANGLE 在 Windows 上啟動時也要開一個 D3D11 的 device，之後可以看要不要用同一個（`EGL_ANGLE_device_d3d`）。
- 複製：不解影片，只複製再從 D3D12 讀回來，四種大小共 400 張都對，一張約 1.2 ms。
- 一個解碼器時，換大小前收完最多 28 ms（4K 換到別的大小、每張讀回來時），不讀回來 18 ms。
- 在 sandbox 裡：降權之前開好兩個 device、載入 DLL、叫 `MFStartup` 就夠，不用先建解碼器，也不用先解一張。

沒有試：NVIDIA 和 Intel、播好幾個小時、Viz 自己畫得很重時、交錯的和有裁切的影片。

## FFmpeg 只留解析

讀 fork 的 `machopo-v9.1-4`。有硬體時，`ff_h264_execute_decode_slices`（`h264_slice.c`）一開始看到 `hwaccel` 就回去，`decode_slice` 不會跑。只有它會用到的：

| 檔案 | 做什麼 | 行數 |
| --- | --- | --- |
| `h264_cabac.c`、`h264_cavlc.c` | 把每一塊的資料從壓縮的位元讀出來 | 3,671 |
| `h264_mb.c`、`h264_mb_template.c` | 算出每一塊的像素 | 1,173 |
| `h264_loopfilter.c` | 把塊和塊的邊界磨平 | 847 |

合計約 5,700 行，另外還有它們用的組合語言。留下的是標頭、參考清單、順序和時間。

**沒有試著編，後來也沒有選這個做法**（`README.md` 的「已決定的事項」第 11、13 條）。要處理的【推論】：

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

2026-12-26 查的；試的結果在下一節。版本是 Repology 記的。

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
- OpenH264 的 README 只寫 Constrained Baseline，但是 2.0.0 起的發行說明有 Main 和 High 的 B-frame。X 用的 Main 和 High 它解得對多少，看下一節。
- 裝了 RPM Fusion 的 `ffmpeg` 或 `libavcodec-freeworld` 時，就是 FFmpeg 自己的，也才能用顯示卡解：`configure` 裡 VA-API 的 H.264 要有 FFmpeg 自己的 H.264 解碼器。

所以顯示卡解不了時說播不了的話，同一台 Fedora 上 Firefox 播得了、machopo 播不了；用系統的 `libavcodec` 就和它一樣。

要做的：

- **接它的程式**：四版用一份，加一張欄位位置的表（下一節）。
- **每個 renderer 和 GPU process 都要在進 sandbox 之前載入**，和現在的 libva 一樣（RFC 0270）。`libavcodec` 會再拉進很多別的：Debian 13 的直接依賴 36 個套件。多花的時間和記憶體看下一節。
- **兩份 FFmpeg 在同一個 process 裡**：我們的是靜態連結的，另外還自己定義了 `va` 開頭的函式，系統的會不會叫錯要試，Alpine 這種用 musl 的尤其是（Ladybird 在那裡當掉過）。
- **CI 在每個發行版的容器裡各跑一次**，CPU 解的不用顯示卡。
- **沒裝或太新時**：`canPlayType()` 說播不了，安裝說明寫要裝什麼。

**複雜的大多是用顯示卡解的那一半**（看的是 Ladybird 的程式和四版的標頭）：

| | 只用 CPU 解 | 也用顯示卡解（VA-API） |
| --- | --- | --- |
| 碰到的結構 | `AVFrame` 和 `AVPacket` 開頭的幾個欄位，四版的位置一樣；其他的用 FFmpeg 的函式讀寫（`av_opt_*`） | 另外還有 `AVCodecContext`、`AVFrame` 後面和 `AVHWDeviceContext` 的幾個欄位，位置分成三種 |
| 要編幾份 | 一份，載入時檢查欄位的位置對不對，不對就當成沒有 | 一份加一張表。Firefox 和 Ladybird 是每一版各編一份，原本以為我們也要 |
| FFmpeg 出新的大版本 | 檢查過、把收的上限加一 | 再加一列 |
| 要在哪裡載入 | 看放在哪裡解 | GPU process |
| 在 CI 上測得到嗎 | 可以，每個發行版一個容器 | 要有顯示卡 |
| 失去什麼 | AMD、Intel 的 H.264 從顯示卡退回 CPU，比較耗電，4K 可能跟不上；VP9 照舊用顯示卡 | — |

1080p 的 H.264 用 CPU 解沒有問題：FFmpeg 單執行緒約 320 fps（M4，RFC 0258），一般的筆電慢幾倍。

做完之後還在的：

- FFmpeg 每出一個大版本就要跟，Arch 這種滾動更新的會最先壞：沒跟上之前，H.264 在那裡播不了。
- 安全修正跟著發行版，我們的 fork 先挑進來的那些它不一定有。
- 每台電腦的 FFmpeg 不同，出問題時要先問是哪一版。

## 系統的 `libavcodec`：原型

`prototype/linux/`，2026-12-27，Fedora 45、Ryzen AI 9 HX 370、FFmpeg 9.0.3（`libavcodec` 63）。比兩種：Fedora 預設的 `libavcodec-free`（H.264 由 OpenH264 2.6.0 解），和 RPM Fusion 的 `libavcodec-freeworld`（FFmpeg 自己的）。標準答案是後一種解的。

**在 renderer 的 sandbox 裡能用**，設定不用改，條件是進去之前先載入；沒有先載入就找不到檔案。載入時不會多出 thread 或開著的檔案。

**像素**，自己用 x264 編的影片（Baseline、Main、High，2 × 2 到 4096 × 2304）和 WPT 的：

| 影片 | Fedora 預設的 |
| --- | --- |
| 沒有 B-frame 的 | 每個 byte 相同，20 秒中間沒有 key frame 的也是 |
| 有 B-frame 的 | 張數和時間都對，像素差一點點，下一個 key frame 之前會越差越多：一般約 45 dB 以上，最差的一段（20 秒沒有 key frame）36 dB |
| 交錯的、10-bit | 一張都沒有，每一包都說錯 |

**CPU**，每張幾 ms，自己做的影片：

| | Fedora 預設的，1 條或 3 條 thread | 完整的，1 條 | 完整的，3 條 |
| --- | --- | --- | --- |
| 1080p | 11 | 5.3 | 2.0 |
| 4K | 38 | 17 | 6.4 |

- OpenH264 沒有用到多條 thread，4K 每秒 30 張跟不上。
- 完整的經過 VA-API 解同一段 1080p（10 秒）用 0.2 秒的 CPU，自己解要 1.9 秒。預設的沒有 VA-API 的 H.264，指定了也是用 CPU 解。
- 改壞的封包：完整的 27,000 個、預設的 18,000 個，都有回答，之後從頭解都和原來一樣多張。預設的壞了一個之後，到下一個 key frame 之前全部說錯，所以那一項看到的不多。

**載入的代價**，每個 process：

| | |
| --- | --- |
| 時間 | 8 到 17 ms，多半 14 ms |
| 自己的記憶體 | 約 3 MB |
| 帶進來的函式庫 | 約 105 個 |

- **真的 `machopo` 開一個新分頁**（`Target.createTarget` 到第一句 script 的回答，三種交錯各 40 次，用 `LD_PRELOAD` 讓每個 process 都載入）：沒有載入 15.0 ms，Fedora 預設的 24.4 ms，完整的 25.7 ms；renderer 自己的記憶體從 24.5 變成 27.4、27.9 MB。所以每個 renderer 多約 10 ms、3 MB，比原型單獨量的少。
- 改用 `RTLD_LAZY` 一樣慢：Fedora 的函式庫都編成一載入就要對好符號（約兩萬個）。
- 載入一次之後再 `fork` 出來的，1.1 ms、52 kB。Chromium 在 Linux 上的 renderer 就是這樣起來的（zygote），我們沒有。
- 比較：啟動一個 renderer 原本約 12 ms（`../0124-cross-site-process-swap/details.md` 的「量的：啟動一個 renderer process 要多久」）。

**四個大版本的欄位**（用 6.1.2、7.1.2、8.1、9.1 的標頭編出來的位置）：

| | 60 | 61 | 62、63 |
| --- | --- | --- | --- |
| `AVPacket` 的 `pts`、`data`、`size`；`AVFrame` 的 `data`、`linesize`、`width`、`height`、`format`、`pts` | 一樣 | 一樣 | 一樣 |
| `AVCodecContext` 的 `opaque` | 48 | 48 | 48 |
| `width`、`height` | 116、120 | 116、120 | 112、116 |
| `pix_fmt`、`sw_pix_fmt` | 136、712 | 140、144 | 136、140 |
| `get_format`、`hw_device_ctx` | 152、864 | 192、560 | 192、560 |
| `AVFrame` 的 `hw_frames_ctx` | 392 | 352 | 328 |
| `AVHWDeviceContext` 的 `hwctx` | 24 | 16 | 16 |

畫面的大小、裁切、比例和色彩不用問它：`media_base` 的 `H264Stream` 從參數讀得到，macOS 和 Windows 就是這樣做的。`thread` 的數量、最大的 pixel 數、`flags` 用 `av_opt_set_int` 設。

## 系統的 `libavcodec`：每個版本

2026-12-27，同一台電腦，正式的程式。別的發行版的從它們的套件拆出來，用 `LD_LIBRARY_PATH` 指過去。載入的時間是另外寫的小程式量的，每種 21 次取中位數。

| 來自 | FFmpeg | `libavcodec` | H.264 由誰解 | 載入 |
| --- | --- | --- | --- | --- |
| Ubuntu 24.04 | 6.1.1 | 60 | FFmpeg | 14.2 ms |
| Debian 13 | 7.1.5 | 61 | FFmpeg | 16.6 ms |
| Ubuntu 26.04 | 8.0.1 | 62 | FFmpeg | 9.9 ms |
| Fedora 45 | 9.0.3 | 63 | OpenH264 2.6.0 | 13.7 ms |
| Fedora 45，RPM Fusion | 9.0.3 | 63 | FFmpeg | 16.0 ms |

載入之後都只有原本的一條 thread。

**怎麼同時用四個版本**：只讀寫每一版都在同一個地方的欄位（上面的表，加上 `AVFrame` 的 `extended_data`、`nb_samples` 和 `AVCodecParameters` 的 `extradata`）。其他的叫它的函式：`av_opt_set_int` 設 thread 的數量和最大的 pixel 數，`av_opt_get_int` 問取樣率，`av_frame_get_plane_buffer` 問每個聲道在哪塊記憶體，數到沒有為止就是有幾個聲道。用 CPU 解的因此不用照版本分的表。

**OpenH264 和 FFmpeg 的解碼器用起來不一樣的**：

| | OpenH264（經過 FFmpeg） |
| --- | --- |
| 中途換大小 | 留著還沒給的幾張不見了；只換參數、大小一樣時不會 |
| 重新開始 | FFmpeg 7.1 的沒有 `flush` |
| 從中間開始 | 只能從 IDR；從別種 key frame（open GOP 的）開始，每一包都是錯誤。FFmpeg 包它的那一層把容錯關了（`ERROR_CON_DISABLE`），外面改不了 |
| level | 認到 5.2，寫 6 以上的不解 |
| 像素 | 後面的畫面要參考前面的影片，平均最多差 0.08 / 255；沒有那種參考的完全一樣 |
| 裁切 | FFmpeg 要設 `+unaligned` 才裁到剛好的 pixel，兩種都一樣 |

## 系統的 `libavcodec` 用顯示卡解

2026-12-27，同一台電腦（Radeon 890M，Mesa 的 `mesa-va-drivers-freeworld`），正式的程式。

**照版本記位置的只有三個欄位**（`get_format`、`hw_device_ctx`、`hwctx`，「系統的 `libavcodec`：原型」的表）：沒有函式可以設。61 到 63 是同一組，編譯時和我們自己的 9.1 的標頭檔比對；60 的另外記。`AVFrame` 的 `hw_frames_ctx` 不用讀：原本拿它看解碼器有沒有換一批 surface，現在一個解碼器只解一組參數，`get_format` 又只答應一次，所以從頭到尾是同一批。

**一組參數一個解碼器**，和 Windows 用同一段程式（`viz` 的 `h264_pictures`）。時間、大小、裁切、比例和色彩從參數讀，系統的 FFmpeg 只說是第幾包的、多大，所以不用管這些欄位在每一版的哪裡。

**9.1 之前的 FFmpeg 補空缺時會告訴驅動錯的順序**。那段程式原本會跳過 key 之前才顯示的畫面（Media Foundation 要這樣），被跳過的如果別張要參考，編號（`frame_num`）就有空缺。FFmpeg 補一張假的，但是到 9.1 才把它的 `field_poc` 填好（`h264_slice.c` 的 `h264_field_start`）；之前的留著 `INT_MAX`，`vaapi_h264.c` 就填 0，驅動排出來的參考順序因此是錯的。試的那一部，key 之後的 11 張每張有 8 萬到 11 萬個 byte 不一樣，看得出來壞掉。它自己用 CPU 解時沒事。所以 Linux 上改成全部都給它，和原本的 FFmpeg、Firefox、mpv 一樣：它知道哪些解不完整，自己不交出來。

檔案本來就有空缺的（分層的影片抽掉一層）還是會碰到，記在 `docs/limitations.md`。

**surface 要多要幾個**：6.1 的一開始就定好有幾個，用的人拿著 8 張、還有 2 張在解時會不夠，用 `extra_hw_frames` 說要多 11 個；7.1 起不夠時自己加。

**四個版本都試過**（`by_the_gpu` 的 8 個測試，一次一個，都過，和 CPU 解的每個 byte 都一樣）：

| 來自 | FFmpeg |
| --- | --- |
| Ubuntu 24.04 | 6.1.1 |
| Debian 13 | 7.1.5 |
| Ubuntu 26.04 | 8.0.1 |
| Fedora 45，RPM Fusion | 9.0.3 |

別的發行版的只補這台沒有的函式庫：整個目錄都指過去的話，它們的 `libdrm`、`libstdc++` 會讓這台的 Mesa 載入不了。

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

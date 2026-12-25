# RFC 0267 的細節：硬體解碼，macOS 的 H.264 和 VP9

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

**這些事實怎麼來的**（2026-12-25）：

- Chromium、Firefox、FFmpeg 是當天抓 `main`（FFmpeg 是 `master`）的原始碼讀的，沒有開起來實測。WebKit 只看了怎麼建格式和 session。
- 「實測紀錄」是開始前用一個小的 Objective-C 原型量的，不是 machopo，沒有放進 repo。做好之後在 machopo 裡量的在 `progress.md`。
- 標【推論】的是從讀到的東西推出來的，標【粗估】的沒有根據可以算。

## RFC 0265 在 macOS 上

RFC 0265 的共用部分在 macOS 上沒有跑過，留到這份開始之前。2026-12-25 在 `6c74a999` 上跑：

| 測了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 全部通過 |
| `python3 scripts/test.py media_ffmpeg fuzz --side-by-side`，每種 5 分鐘 | 四種都過，留下的輸入用平常的 FFmpeg 重跑也過 |

- macOS 上的 fuzz 連結的 FFmpeg 沒有 AddressSanitizer，只看得出當掉的；帶檢查的在 Linux 的 CI 跑。
- fuzz 的第一次跑到一半，被記憶體用完的當機打斷（見「記憶體」），那幾秒有三個輸入被記成很慢。單獨重跑都是 0 到 1 ms。

## 實測紀錄

MacBook Air（M4，24 GB，macOS 26.7.3）。沒有別的 Mac 可以試。

### 像素對不對

每一張的雜湊和 FFmpeg 軟體解的比。

| 影片 | 結果 |
| --- | --- |
| 1080p 60 fps、4K 60 fps，各有 B-frame 和沒有的 | 相同 |
| 64 × 64、96 × 80、128 × 96、178 × 146、320 × 240、640 × 360、1366 × 768、608 × 1080 | 相同 |
| 一張好幾個 slice 加 CAVLC；open GOP，從頭 | 相同 |
| WPT 的 `movie_300.mp4`，7,200 張 | 相同 |
| full range | 輸出格式選 `420f` 才相同；選 `420v` 數值會被換算 |
| 每個 key 前面都重複一次 SPS 和 PPS | 相同 |
| 中途換成別的 SPS 或 PPS，大小不變，各 60 張 | 相同，不用重建 |
| 中途換大小，同一個 session | 從換的那張起全部 `-12909`；用新的大小配舊的 `avcC` 重建也一樣 |
| 中途換大小，用那一包的 SPS 和 PPS 組新的 `avcC` 重建 | 相同（1280 × 720 換 640 × 480 的 30 張；WPT 的 `400x300-red-resize-200x150-green.mp4` 換了之後的 60 張） |
| 左 2、上 4、右 2、下 2 的裁切（編碼 640 × 368） | 照影片的裁切時大小對，內容從左上角 (0, 0) 開始，**錯的**；格式寫 640 × 368 時給整張，60 張相同 |
| 16 × 16、32 × 32、交錯（MBAFF） | 建的時候就說不行（`-12911`） |
| 10 bit、4:2:2 | 收下，轉成 8 bit，數值不同 |
| 弄壞的資料 | `-12909`，到下一個 IDR 為止都是 |

IOSurface 的兩個 plane 直接當 Metal texture 讀出來，和原本的記憶體一樣；經過 wgpu 由 Viz 畫出來也對（第 1 段的測試）。

### 從 open GOP 的 key 開始

一部 open GOP 的影片，從三個不是 IDR 的 key 開始：

- 全部都送：key 後面那幾張報錯，之後到最後都是錯的。`ResetDecoderBeforeDecoding` 沒有差別。
- 時間比起點早的不送：三個起點都全部正確。
- FFmpeg 走 VideoToolbox，從其中一個起點：88 個錯，一張都沒有；軟體解的有 90 張。

### VP9

| 影片 | 結果 |
| --- | --- |
| 1080p（有 2 張不顯示的畫面）、640 × 360，各 120 張 | 相同，而且照顯示的順序出來 |
| 很多不顯示的畫面，和顯示的合成一包（superframe），90 張 | 相同 |
| 一層一層的 alt-ref，38 包只說「再放一次」，90 張 | 相同 |
| 不顯示的畫面單獨一包 | 解得對；系統為那一包也給一張，要自己丟掉 |
| full range；寬高是奇數（641 × 361），各 90 張 | 相同 |
| 在 GPU process 的 sandbox 裡，只有 H.264 要的那兩條 | 照樣解得了 |
| 中途換大小，同一個 session，變大和變小 | 從換的那張起全部 `-12909` |
| 中途換大小，照新的大小重建，用原來的 `vpcC` | 相同，120 張 |
| 不是 key 就換大小（1280 × 720 換 640 × 360、反過來、720 換 540 再換回來） | 從換的那張起全部 `-12909`，沒有一張是錯的 |
| `vpcC` 的範圍寫錯，輸出格式選對 | 系統換算數值，每張都不同 |
| `vpcC` 的範圍和輸出格式都說是 video range，影片是 full range（用寫好的解碼器試，12 張） | 相同：系統只比這兩個，不換算 |
| `vpcC` 的 level、色彩、U 和 V 的位置寫別的 | 相同 |
| `vpcC` 全部是 0，或不滿 12 個 byte | 建不起來（`-12911`、`-12910`） |
| 格式的大小寫錯 | 全部報錯 |

- `VTIsHardwareDecodeSupported` 一開始說沒有 VP9，呼叫 `VTRegisterSupplementalVideoDecoderIfAvailable` 之後說有。同時問的 AV1 也說有。
- 沒有試：不是 key 卻不參考別張的畫面（intra-only），手邊的編碼器做不出來。

### 要多久

| | 數字 |
| --- | --- |
| 第一個 session | 46 到 80 ms；之後 1 到 3 ms。系統會看執行檔所在的資料夾，裡面有十幾萬個檔案時（`target/debug/deps`）是 0.7 秒 |
| 1080p 一張，一次一張 | 約 2.1 ms |
| 1080p 一張，同時兩張／四張 | 約 0.9 ms／0.5 ms |
| CPU，1080p 一張，軟體 | 約 11.4 ms |
| CPU，1080p 一張，直接呼叫 | 約 0.15 ms，加上系統的 process 約 0.24 ms |
| CPU，1080p 一張，經過 FFmpeg | 約 0.7 ms |
| CPU，1080p 一張 VP9，軟體 | 約 3.2 ms |
| CPU，1080p 一張 VP9，直接呼叫 | 約 0.1 ms，加上系統的 process 約 0.6 ms |
| 多連結這幾個 framework，process 的啟動 | 4.78 對 4.81 ms，看不出差別（AppKit 本來就載入它們） |

試的影片加了雜訊，比一般的影片難解，所以軟體的數字偏高。

### 在 sandbox 裡

先進 GPU process 的 profile，再建解碼器：

- 少了 `(allow mach-lookup (xpc-service-name "com.apple.coremedia.videodecoder"))` 或 `(allow file-read* (subpath "/System/Library/Video/Plug-Ins"))` 都解不了；兩條都有就和沒有 sandbox 時一樣，Metal texture 也是。
- 解碼時，我們的 process 沒有載入解碼的 plug-in；`VTDecoderXPCService` 載入了 `AppleVideoDecoder.bundle`。
- 把 `VTDecoderXPCService` 殺掉：正在解的那一張有時永遠沒有 callback，有時呼叫停約 8 秒後回 `-17696`，再來都是 `-12909`。

### 記憶體

照 60 fps 播，手上留 6 張，`top` 看到的：

| | 我們的 process | 系統的解碼 process |
| --- | --- | --- |
| 1080p，沒有／有 B-frame | 28／26 MB | 37／43 MB |
| 4K，沒有／有 B-frame | 18／15 MB | 128／152 MB |
| 1080p 的 VP9 | 沒量 | 62 MB |

FFmpeg 的軟體解碼器自己（`ffmpeg -f null`，最多的時候，1 條和 4 條 thread）：1080p 32 和 59 MB，4K 108 和 190 MB。

- **畫面的記憶體算在系統的解碼 process 上**，我們留著沒放的也是。
- 建 40 個、100 個 session 都成功，沒有解碼時幾乎不用記憶體。
- 32 個都是 4K 時約 5 GB【推論】。故意做得最大的（4096 × 2304、最多張參考、最晚交出來），一個最多約 42 張、600 MB，32 個約 19 GB【推論】。
- **用完會怎樣**：2026-12-25 原型同時開 32 個 process，每個留著 300 張 1080p，約 29 GB。WindowServer 40 秒沒有回應，被 watchdog 結束，使用者被登出，開著的 app 全部關掉。所以測試之前先算記憶體。

### 沒有試到的

原型沒有試、後來在 machopo 裡試過的（經過 wgpu 的 texture、32 個在同一個 process 裡同時解）在 `progress.md`。還沒有試的：

- Intel 的 Mac、有兩張顯示卡的 Mac、舊的 macOS；沒有 VP9 硬體的 Mac。

## 選項的比較

### 誰解析 H.264

| | 直接呼叫 VideoToolbox（選的） | FFmpeg 解析，它呼叫 VideoToolbox | 自己完整解析（Chromium） |
| --- | --- | --- | --- |
| 網頁的資料在我們的 GPU process 裡 | Rust 讀 NAL 的長度和 SPS | FFmpeg 的 C 全部解析 | 全部解析，Rust 寫的話是安全的 |
| 順序照什麼 | 檔案的時間和 SPS | 規範的（POC） | 規範的（POC） |
| 同時解幾張 | 兩張以上 | 一張（`videotoolbox.c` 每一張都等完） | 兩張以上 |
| open GOP 的 key | 不送更早的就對 | 一張都解不出來 | 自己處理 |
| 左邊和上面的裁切 | 自己裁，對 | 錯（它把裁切設成 0，相信 VideoToolbox） | 和 VideoToolbox 一樣錯【推論】 |
| 要多寫的 | 讀 SPS、排順序 | fork 的設定和兩處修正，重發 release | 約 2,000 行【粗估】 |

### 「要等幾張」

- SPS 的 `max_num_reorder_frames`；沒寫時，`pic_order_cnt_type` 是 2 的是 0，其他的是這個 level 和大小最多能留的張數（規範的 `MaxDpbFrames`，最多 16）。
- 沒寫又等很多張時，第一張晚幾包才出來，之後沒有差別。解碼的 thread 說「做完一包」不等畫面，所以在路上最多 4 包的上限不會卡住它。
- CoreMedia 不給這個數字，所以要自己讀 SPS。

## 其他瀏覽器怎麼做

| | Chromium | Firefox | 這份的看法 |
| --- | --- | --- | --- |
| 哪個 process | GPU process | RDD process | GPU process |
| 解析 | 自己的 C++（`H264Decoder`） | 不解析，原樣交給 VideoToolbox | 只讀 SPS |
| 排順序 | 照規範算 | 照時間的佇列，張數從 `avcC` 算 | 照時間，張數照 Chromium 的算法 |
| 格式 | 從參數集建（`CMVideoFormatDescriptionCreateFromH264ParameterSets`） | 自己寫大小加 `avcC` | 自己寫編碼的大小加 `avcC` |
| 同時解幾張 | 4 | 平常一張，拖曳時好幾張 | 2（RFC 0265 第 12 條） |
| VP9 | 自己解析，一樣先登記；`vpcC` 自己組；先拆成一張一張，送之前再把不顯示的和顯示的合成一包 | 用檔案的 `vpcC`，其他沒查 | 只讀每張的開頭；`vpcC` 自己組；封包原樣送，沒有拆就不用合 |
| 大小 | 64 × 64 到 4096 × 4096（Apple Silicon） | 沒查 | 共用的下限和上限 |
| 不是 IDR 的 key | 加上 `ResetDecoderBeforeDecoding` | 沒查 | 不送時間比它早的 |
| 畫面 | IOSurface，不複製 | IOSurface，不複製 | IOSurface，不複製 |

## 參考資料

- Chromium：`media/gpu/mac/video_toolbox_*.cc`、`sandbox/policy/mac/gpu.sb`
- Firefox：`dom/media/platforms/apple/AppleVTDecoder.cpp`
- WebKit：`Source/WebCore/platform/graphics/cocoa/WebCoreDecompressionSession.mm`
- FFmpeg：`libavcodec/videotoolbox.c`

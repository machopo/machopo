# RFC 0273：ANGLE，和它畫的圖怎麼給 Viz

- 開始日期：2026-12-26
- 狀態：✅ 已完成：2026-12-27
- 細節：`details.md`；進度和驗收：`progress.md`

## 摘要

WebGL 分成兩份 RFC，這是第一份：把 ANGLE（Google 的 OpenGL ES 實作，把 GL 的呼叫轉成每個平台自己的繪圖 API）帶進 machopo，GPU process 用它畫圖，畫好的圖不複製就給 Viz 合成。網頁上還看不到差別，`getContext('webgl')` 照舊回 `null`；網頁用的 API、指令怎麼從 renderer 送過來，在第二份。

三個平台都通了：在 GPU process 的 sandbox 裡畫，Viz 讀到的每個像素都對。`--webgl` 預設是 `off`，沒有打開的人啟動時間量不出差別（Linux 上量的）。試過的顯示卡一個平台只有一張（AMD 的兩張和 Apple 的 M4），別家的都沒有（`progress.md` 的「沒有試的」）。

## 動機

- 沒有 WebGL 時，地圖、3D 的網頁和遊戲不能用。Chrome 的統計（2026-12-24）裡，33% 的頁面瀏覽建了 WebGL 的 context；其中很多應該只是在認裝置（讀顯示卡型號的有 33.7%）【推論】。
- WebGL 大部分的函式是機械式的，難的是這份裡的事：編出三個平台的 ANGLE、畫好的圖怎麼不複製就過到 Viz 的 device、怎麼放進 GPU process 的 sandbox。先把它們做完，不通的話早點知道。

目標：

1. 開發的人不用裝任何東西：和 V8、FFmpeg 一樣，`cargo build` 自己下載編好的、驗證雜湊。
2. 三個平台的 GPU process 在 sandbox 裡都能用 ANGLE 畫一張圖，Viz 不複製就畫到畫面上，像素是對的。
3. 用這一層的程式不可能造成 undefined behavior（假設 ANGLE 和驅動沒有錯；它們有錯時靠 GPU process 的 sandbox）。
4. 沒有用到 WebGL 的人付的代價要小，而且量過：啟動時間、記憶體、下載的大小。

**不在範圍內**：

- `WebGLRenderingContext` 和其他網頁看得到的 API、指令的通道、一個網頁最多能用多少、context lost 的事件、貼圖的來源、Khronos 的測試：第二份。
- canvas 2D 和網頁內容用 GPU 畫、WebGPU：各自是另外的事。
- X11。

要解決的 `docs/limitations.md` 裡的限制：無（「`getContext` 的 WebGL 回 `null`」由第二份解決）。

## 設計概要

第二份看到的是這樣（`viz` 的 `WebGl` 和 `WebGlPictures`，三個平台一樣）：

```rust
webgl.open(drivers); // GPU process 啟動時；macOS 上等到第一次 post 才真的打開
webgl.post(|display| { // 在 WebGL 的 thread 上做
    let pictures = WebGlPictures::new(display, images); // 每個 canvas 一份，和它的 context 一起
    let mut context = display.create_context(WebGl::Two)?;
    let mut gl = display.make_current(&mut context)?; // 拿著它才畫得了
    let picture = pictures.next(&mut gl, size)?; // 一個 texture，記憶體 Viz 也讀得到
    // …… GL 的呼叫，畫進 picture.texture()
    let image = pictures.show(&mut gl, picture)?; // 給 Viz 的 shared image，連同「畫好了」的記號
});
```

Viz 把它當成一張 shared image，和影片解好的畫面一樣，不知道是誰畫的。放掉之後，等 GPU 讀完最後一次，`next` 才會再給出同一張。

## 詳細設計

### 為什麼是 ANGLE

- 三家都靠它，用的範圍不同（`details.md` 的「三家怎麼用 ANGLE」）：Chromium 和 WebKit 每個平台都用；Firefox 在 Windows 和 macOS 用，Linux 上用系統的 GL，但翻譯 shader 的還是 ANGLE。
- 它有 WebGL 模式：參數的檢查、陣列的越界、沒初始化的記憶體，都由它守。Chromium 和 WebKit 都打開它。
- 用 wgpu 自己做一套 WebGL：沒有人這樣做，而且 naga 讀 GLSL 的那一半只收 Vulkan 的版本，讀不了 WebGL 的，還是要有 ANGLE 的翻譯器。

### 每個平台用哪個後端

ANGLE 把 GL 轉成別的 API，轉成哪一個可以選。

| 平台 | 後端 | 誰這樣做 |
| --- | --- | --- |
| macOS | Metal | Chromium、Firefox、WebKit |
| Windows | Direct3D 11 | Chromium、Firefox、WebKit |
| Linux | Vulkan（「已決定的事項」第 3 條） | 桌面上沒有人預設；Chromium 有開關 |

### 畫好的圖怎麼給 Viz

ANGLE 有自己的 device，和 Viz 的（wgpu）不是同一個，所以圖放在兩邊都打得開的記憶體裡，另外有一個「畫好了」的記號，Viz 的 GPU 等到它才讀（「已決定的事項」第 9、14、17 條）。

| 平台 | 記憶體 | 誰配 | 記號 | 新的圖由誰清成透明 |
| --- | --- | --- | --- | --- |
| Linux | dmabuf，RGBA8 | Viz 的 device | sync_file（`EGL_ANDROID_native_fence_sync`） | `gl_angle`，匯入時 |
| macOS | IOSurface，BGRA8 | 兩邊共用的 `MTLDevice` | `MTLSharedEvent` | `viz_platform`，配的時候 |
| Windows | D3D11 的共用 texture，RGBA8，Viz 的 D3D12 打開它 | ANGLE 的 device | 共用的 `ID3D11Fence` | `gl_angle`，匯入時 |

- **一次只歸一邊**，由型別說：`SharedTexture` 是 ANGLE 的，`acquire` 之後的 `AcquiredTexture` 是 Viz 的。還回去時不用記號：Viz 的 GPU 讀完最後一次才還。
- **不在 CPU 上等**：影片的畫面是「等它解完才說有這一張」，WebGL 每個 frame 都要畫，不能這樣。只有驅動不給記號時才在 CPU 上等（lavapipe）。
- **一定要清**：新配的記憶體裡可能是別的程式留下的畫面，網頁什麼都沒畫就交出去時會看得到。
- **圖是上下顛倒的**，由畫它的 quad 翻過來，那是第二份的事。

### 在哪條 thread、什麼時候打開

WebGL 在 GPU process 裡自己一條 thread，所有網頁共用（第 13 條）。sandbox 不為它多開任何東西，所以要讀檔案、載入驅動的事，Linux 和 Windows 上在進 sandbox 之前做完（第 10、15 條）：

| 平台 | 啟動時、進 sandbox 之前 | 用到時、在 sandbox 裡 |
| --- | --- | --- |
| Linux | WebGL 的 thread 打開 ANGLE | context、shader、配圖、畫 |
| Windows | `CrGpuMain` 開 D3D11 的 device、載入編 shader 的 DLL；WebGL 的 thread 用那個 device 打開 ANGLE，它自己從頭到尾不用權限 | 同上 |
| macOS | 沒有 | 第一次有東西要畫時打開 ANGLE，之後同上 |

- **打開之前先告訴 Browser**（`VizHostMsg::OpensWebGl`）：GPU process 在這時不見了，之後的都不打開，只是沒有 WebGL。
- **`--webgl=off|gpu|any`**：`off` 是預設，因為網頁還用不到；`any` 連在 CPU 上畫的驅動也用，給測試。哪些驅動不用是第 11 條。
- **watchdog 也看著這條 thread**。

### 測試

- **`gl_angle`**：三個平台上各畫一個三角形、讀回來比每個像素；壞的參數是錯誤，不當掉；一個 context 看不到、弄不壞別的。
- **共用的圖**：ANGLE 畫、Viz 的 device 讀，每個像素都對，Linux 上每種排法都試。Viz 有沒有等，不能只靠「故意畫得慢」：Linux 和 macOS 的那兩張卡不等也對。所以讓記號由測試自己給，或讓對方的工作在另一條 queue 上同時進行，看 Viz 有沒有先做完。
- **sandbox**：在 GPU process 真正的 sandbox 裡跑同樣的事。Windows 上自己一個執行檔，因為 token 要由 process 的第一條 thread 先交出去，libtest 做不到。
- **CI 沒有顯示卡**：用 Mesa 的 lavapipe。ANGLE 在它上面不給記號，所以 CI 只測得到在 CPU 上等的那條路，有記號的要在有顯示卡的電腦上跑。lavapipe 還要打得開 `/dev/udmabuf` 才共用得了圖，CI 準備環境時打開它。

### 分階段

1. **ANGLE 的 fork 和 CI**：三個平台都編成改過名字的靜態函式庫；第一個 release。
2. **crate**：下載和驗證、安全的那一層；每天的 CI 提醒 ANGLE 舊了。
3. **Linux**，4. **macOS**，5. **Windows**：GPU process 的 sandbox 裡畫，Viz 不複製就顯示；哪些電腦不開；啟動的代價。

## 缺點

- **又一個大的 C++ 專案要跟**：比 FFmpeg 更大，它沒有版本號；每個月取一次修正、約每 8 週換一條分支（「已決定的事項」第 7 條）。處理的是網頁給的 shader，安全更新要跟緊。
- **C++ 的記憶體錯誤只關得住、擋不住**：靠 GPU process 的 sandbox，它比 renderer 的鬆。
- **下載和執行檔變大**：編譯時多下載 6.1 MB（Linux）、4.1 MB（macOS）、8.0 MB（Windows）；執行檔在 Linux 上大 4.0 MiB，壓縮後 1.3 MiB。
- **GPU process 裡多一個 device**：打開它讓第一個畫面在 Linux 上晚約 40 ms、多 1 MiB，在 Windows 上晚約 50 ms、多約 31 MiB（`progress.md` 的「啟動的代價」）。macOS 上用到才付。第二份做完之前預設不開，沒有這個代價。
- **device 壞掉之後，在 sandbox 裡開不了新的**（Linux 和 Windows）：要換一個 GPU process。

## 理由和其他做法

後端、從哪裡來、怎麼連結、共用的方式：選了什麼、不選什麼在「已決定的事項」，每一題的比較在 `details.md`。

- **不做**：WebGL 一直是 `null`。
- **和第二份合成一份**：這份做完之前網頁上看不到東西，但是有風險的都在這裡；分開之後第二份開始時已經知道它們通了。

## 先例

- **FFmpeg 的那一份**（[RFC 0259](../0259-ffmpeg-decoders/README.md)）：fork 的 CI 編好、連同綁定放上 release，編譯時下載並驗證，另外一個 crate 包成安全的。
- **三家的 WebGL**：`details.md`。

## 已決定的事項

2026-12-26 確認：

1. **先做 WebGL**，WebGPU 和用 GPU 畫網頁內容排在它後面。WebGL 用的網頁最多，它要做的「canvas 自成一層、指令送到 GPU process、GPU 壞掉之後怎麼恢復」WebGPU 也用得到。用 GPU 畫網頁內容要先量值不值得（[RFC 0095](../0095-vello-gpu/README.md)），和 WebGL 沒有先後的關係。
2. **WebGL 分成兩份 RFC**：這份是 ANGLE 和畫面的共用，第二份是 WebGL 1 和 2。不選照 WebGL 1、2 分開：ANGLE 會檢查參數，WebGL 2 只是多一批函式。不選一份：風險都在前半，要能早點停。不另外寫路線圖：只有兩份。
3. **Linux 上 ANGLE 用 Vulkan 的後端**。Viz 用的就是 Vulkan，所以是同一個驅動，sandbox 不用替另一套驅動開檔案；共用畫面在這台上試過是對的；CI 沒有顯示卡，lavapipe 開得起來。Chromium 在 Linux 上不用它的理由（它畫網頁內容用 GL，和 ANGLE 的 Vulkan 後端不能配在一起）在我們這裡不成立。不選系統的 GL（Chromium、WebKit）：多一套驅動。不選兩個都做：兩條路都要測和維護；之後真的需要再加，WebGL 那一層不用改，因為 ANGLE 對上一直是 OpenGL ES。代價：沒有 Vulkan 的電腦沒有 WebGL；打開它比 GL 多約 20 ms 和 6 MiB；Linux 桌面上沒有人預設這樣用，驅動的問題比較少前例。
4. **自己的 fork，用 ANGLE 原本的建置系統（GN）編**，和 FFmpeg 的 fork 同一種做法：開一個 repo，CI 編好三個平台放上 release，machopo 編譯時下載並驗證雜湊。升級是換分支重編；在 Linux 上試編過，不改原始碼、約 45 秒（`details.md` 的「試編 A」）。不選換成別的建置系統（Firefox、WebKit）：好處是能和整個瀏覽器一起編，我們只在 CI 編一次，用不到；代價是每次升級都要重新產生檔案清單，而且桌面 Linux 的 Vulkan 要自己補（WebKit 的清單沒有 Vulkan，Firefox 的只給 Android）。不選拿別人編好的（Electron 附的）：有哪些後端、多久更新由別人決定。不選 `mozangle`：只有 D3D11 和 shader 的翻譯器。代價：多維護一個 repo 和它的 CI。
5. **fork 是 `machopo/mangle`**，在組織裡、用自己的名字，和 `machopo/grempreg` 一樣，不會和官方的搞混。裡面是完整的 ANGLE（從 GitHub 上官方的鏡像開始），加上 `machopo/` 底下我們的設定和腳本，和一個發 release 的 workflow；描述寫明它是 ANGLE 的 fork，函式庫照舊叫 `libEGL`、`libGLESv2`。不選 `machopo/angle`：容易被當成官方的。
6. **靜態連結，EGL 和 OpenGL ES 的函式以外的名字全部加前綴**。V8 和 ANGLE 各帶一份 libc++、abseil 和 zlib，不改名連結不起來；加了前綴之後同名的是 0 個，兩邊在同一支程式裡都跑對（`details.md` 的「和 V8 撞名」）。改名是 fork 的 CI 的一步，machopo 拿到的已經改好。不選動態函式庫（Firefox、WebKit 的 macOS）：Windows 的 GPU process 不准載入不是微軟簽章的 DLL，要替它放寬；打包、測試、開發時也都要找得到那兩個檔案。不選兩邊共用一份 libc++ 和 abseil（Chromium）：V8 和 ANGLE 每次升級就要一起換。代價：執行檔多約 4 MiB，沒有用到的 process 每個多約 0.3 MiB（Linux 上量的）。三個平台都試過。
7. **跟 Chrome 的 Extended Stable 的分支，每個月取一次修正**，從 160（`chromium/8195`）開始，約每 8 週換到下一條。每天的 CI 比對：用的版本落後超過一個月就失敗，和 `ffmpeg-release` 同一種做法；不設成一有新的就失敗，因為幾乎每週都有。已經有人在利用的漏洞不等一個月。不選 Stable（Chrome）：2 到 3 週就換一次分支，每次幾百個改動都要在三個平台重新確認，而同一段時間拿到的修正沒有比較多（`details.md` 的「分支」）。不選 Beta（Firefox）和 `main`（WebKit）：還沒經過大量使用者，`main` 也沒有只含修正的分支。代價：新功能和加速最多晚約兩個月。
8. **新的 crate `gl_angle`，只包 ANGLE**，是第五個可以寫 `unsafe` 的，和 `media_ffmpeg` 同一種做法：安全論證只談 ANGLE，每次升級要重看的範圍清楚。把共用的記憶體變成 Viz 的 texture 照舊在 `viz_platform`（影片的畫面已經在那裡做），兩個 crate 互不依賴，由 `viz` 接起來。不選放進 `viz_platform`：它的 `unsafe` 已經是最多的，視窗和 OpenGL 是兩件事。
9. **ANGLE 和 Viz 各有自己的 device，圖放在兩邊都打得開的記憶體裡**，由 `viz_platform` 配、ANGLE 匯入，另外交一個「畫好了」的記號；驅動沒有這種記號時，畫完在 CPU 上等。在這台上用 machopo 的 wgpu 試過是對的，1080p 每個 frame 交接 0.04 ms（`details.md` 的「畫好的圖怎麼給 Viz」）。不選兩邊用同一個 device（Chromium 在兩邊的 API 一樣時）：Windows 上一個是 D3D11、一個是 D3D12，要繞路；macOS 幾乎沒有差別；Linux 上省約 3 MiB 和開啟的 22 到 45 ms，但是網頁的程式把 device 弄壞時 Viz 跟著壞，每次送指令也都要鎖。不選讀回 CPU 再上傳：每個 frame 複製兩次。這是 `gl_angle` 和 `viz_platform` 裡面的事，之後要替 Linux 改也不影響 WebGL 那一層。
10. **Linux 和 Windows 上，GPU process 啟動時就打開 ANGLE**（`eglInitialize`），在進 sandbox 之前（Windows 上在那之前要做完的是 D3D11 的 device，第 15 條）；context、shader、畫圖等網頁用到才做，在 sandbox 裡都試過可以。macOS 第一次用到才開，因為它的 sandbox 一直准許打開驅動。代價是每次開瀏覽器一次，Linux 上約 40 ms、1 MiB，Windows 上約 50 ms、31 MiB，和分頁的數目無關；Chrome 的統計裡約三分之一的網頁瀏覽會建 WebGL 的 context，多數人很快就用到。打開時當掉的話，之後的 GPU process 不開它，只是沒有 WebGL（和硬體解碼同一種做法）。不選用到才開：進了 sandbox 打不開驅動，試過是失敗的；要讓它開得了，得讓 sandbox 一直准許那些檔案，或多一個替它開檔案的 process。不選第一次用到時換一個 GPU process：畫面會白一下，影片要重新解碼。不選 WebGL 自己一個 process：多一種 process、它的 sandbox 和一直佔著的記憶體。量的數字在 `details.md` 的「什麼時候打開 ANGLE」。
11. **哪些電腦沒有 WebGL，照 Chromium**：Linux 上驅動要有 Vulkan 1.3 以上，而且說得出自己是誰（`driverId`）；沒有顯示卡時，Linux 上沒有（測試用一個開關打開 lavapipe），Windows 上用 WARP；另外有一份已知有問題的顯示卡和驅動的清單，從 Chromium 的抄和我們有關的，做法和硬體解碼的 `gpu_driver_bug_list` 一樣。macOS 上只看清單，現在是空的。不選 ANGLE 自己的最低要求（Vulkan 1.1）：多出來的是舊驅動，我們沒有那些電腦可以測。查到的在 `details.md` 的「哪些驅動不用」。

2026-12-27 確認（第 2 段）：

12. **先拿起一個 context 才畫得了，拿著的時候借走 `Display`**（`Display::make_current` 給一個 `Current<'_>`，OpenGL 的函式都在它上面）。OpenGL 的指令畫到「這條 thread 現在的 context」，一個 GPU process 替好幾個網頁畫，弄錯就是把一個網頁的圖畫到另一個網頁上。這樣寫，忘了換、同時拿兩個都編譯不過，切換失敗（GPU 重置）也只在一個地方處理。Chromium 也是一批指令切換一次，但靠寫的人記得。不選每個函式自己檢查（Firefox、WebKit）：兩百多個函式都要記得檢查，漏一個沒有東西會說；速度沒有差別（檢查不到 1 ns）。代價：指令要一批一批處理，`Current` 不能長期存著。函式和 OpenGL 一對一、物件用整數編號、陣列連同大小交給 ANGLE 檢查，三家都這樣，照做。量的在 `details.md` 的「現在的 context」。

2026-12-27 確認（第 3 段）：

13. **WebGL 在 GPU process 裡自己一條 thread，所有網頁共用**（Firefox、WebKit 也是）。驅動在第一次畫的時候才編譯 shader，那條 thread 就卡住：這台上小的 32 ms，故意寫重的 9 秒。和畫視窗的分開，網頁在編 shader 時視窗照樣捲動、播影片。不選和 Viz 畫視窗的同一條（Chromium）：整個視窗跟著停，要另外寫排程器決定先做誰的，而且一個呼叫卡住時還是沒辦法。不選每個 canvas 一條：沒有查到誰這樣做，好處只多了網頁之間不互相等，但要推翻第 12 條。代價：多一條沒事時睡著的 thread，畫好的圖要交給另一條，卡死的偵測也要看它；一個網頁編得久，別的網頁的 WebGL 要等。GPU 是同一顆，網頁畫得太重時視窗還是會慢。量的在 `details.md` 的「WebGL 在哪條 thread 上」。

2026-12-27 確認（第 4 段）：

14. **macOS 上畫好的圖放在 IOSurface 裡**，由 `viz_platform` 配、做成 `MTLTexture`，ANGLE 匯入同一個；記號是 `MTLSharedEvent`。三家的 WebGL 都這樣，而且只有 IOSurface 能直接交給系統當一層，全螢幕的時候之後可以不經過 Viz 合成，比較省電。不選同一張顯示卡上直接共用的 Metal texture：在 M4 上畫滿一次 4K 快約 0.15 ms（0.16 對 0.31 ms），記憶體一樣，但是要直接交給系統時就得重做。交接的時間兩種一樣。量的在 `details.md` 的「macOS 上的記憶體」。

2026-12-27 確認（第 5 段）：

15. **Windows 上 ANGLE 用的 D3D11 device 由我們開好，再交給它**（`eglCreateDeviceANGLE`）。`CrGpuMain` 開完 Viz 的 device，趁還在 sandbox 之外接著開這個、載入編 shader 的 `d3dcompiler_47.dll`，然後進 sandbox；WebGL 的 thread 拿到 device 之後自己打開 ANGLE、編 shader、畫，都不用權限。在和 GPU process 一樣的 sandbox 設定裡試過，每個像素都對。不選 ANGLE 在 WebGL 的 thread 上自己開（Linux 的寫法）：能載入驅動的 token 一次只能在一條 thread 上，要改 `sunaba`、發新版，那部分的安全論證也要重寫。不選 ANGLE 在 `CrGpuMain` 上自己開、再把開好的 ANGLE 交過去：也畫得對、時間一樣，但是之後就不能和別人共用一個 device。另一個好處是一定和 Viz 同一張顯示卡，不用再照編號找。代價：哪張卡、什麼 feature level 由我們選，不是 ANGLE 選。試的在 `details.md` 的「Windows 上由誰打開 device」。
16. **Windows 上 WebGL 的 D3D11 device 先自己一個，之後和解影片的共用**。用顯示卡解 H.264 也要一個 D3D11 的 device，也只能在啟動時開。最後共用：分開的話，WebGL 預設打開之後，每個人每次啟動都多付約 25 ms 和 25 MiB；共用只有在驅動編特別大的 shader 時影片會等（約 120 ms），一般的在 33 ms 以內，先解好的 4 張撐得住。先分開，因為解影片的那個在另一份（RFC 0274）、另一個分支上，而且 WebGL 預設關著，沒有人付這個代價。換過去只要改成把那一個交給 ANGLE（第 15 條）；時機是兩邊都在 `main` 上之後、WebGL 預設打開之前，那時用真的影片確認不會頓。不選一直分開：要換掉整個 GPU process 才能從 device 壞掉恢復，所以分開也保不住正在播的影片。量的在 `details.md` 的「和解影片的共用 device」。
17. **Windows 上畫好的圖由 D3D11 配，D3D12 打開**（`viz_platform` 用第 15 條的 device 配 `SHARED_NTHANDLE` 的 texture，ANGLE 匯入同一個，Viz 的 device 用 handle 打開）；記號是共用的 `ID3D11Fence`，Viz 的 D3D12 queue 等它。Chromium、Firefox 的 WebGL 和用顯示卡解的 H.264 都由 D3D11 配，各家的驅動在這條路上都有人先走過，我們只有一張 AMD 可以試。不選 D3D12 配、D3D11 打開（和 Linux、macOS 一樣由 Viz 的 device 配）：在這張卡上對錯、速度、記憶體都量不出差別，但是沒有查到 WebGL 有誰這樣做。量的在 `details.md` 的「Windows 上的記憶體」。

第 15、17 條的細節，照各平台原本的樣子做，沒有另外問：圖是 RGBA8，和 Linux 一樣；新的圖由 `gl_angle` 匯入時清成透明，在 ANGLE 的 thread 上，這樣 D3D11 的 immediate context 從頭到尾只有那條 thread 用；`d3d11.dll` 要用時才載入，不連結，renderer 不會載入它；device 的 feature level 是 11_1，沒有的話 11_0；不用 WebGL 的顯示卡只有 VMware 和 Matrox 的，Chromium 清單裡其他的 Windows 項目都是沒有 Direct3D 12 的舊驅動，Viz 本來就用不了。

## 待決定

無。

## 之後的可能

- **WebGL 1 和 2（第二份）**。開始時要知道的：
  - Windows 上，WebGL 預設打開之前，改成和解影片的共用 D3D11 的 device，用真的影片確認不會頓，並重量啟動的時間（第 16 條）。
  - GPU 重置之後 ANGLE 的 context 全部失效，`Display` 在 sandbox 裡又開不回來，所以要結束 GPU process、換一個新的（Chromium 也是）。
  - 畫 WebGL 的 quad 要把圖翻過來；多畫一次來翻要多一次複製。
  - `--webgl` 的預設改成 `gpu`；測 WebGL 的 thread 卡住時 watchdog 會發現，現在沒有東西能卡住它。
- canvas 2D 和 WebGPU 的畫面走同一種「給 Viz 一張圖和一個記號」的路。

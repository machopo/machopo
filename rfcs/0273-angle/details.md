# RFC 0273 的細節

2026-12-26 查的原始碼都是當天的主線：Chromium、ANGLE、WebKit、Firefox。標【推論】的是從讀到的東西推出來的，標【照記憶】的沒有查。

## 三家怎麼用 ANGLE

| | Windows | macOS | Linux |
| --- | --- | --- | --- |
| Chromium | ANGLE，D3D11 | ANGLE，Metal | ANGLE，系統的 GL（ANGLE 的 Vulkan 後端預設關著） |
| Firefox | ANGLE，D3D11 | ANGLE，Metal | 系統的 GL，ANGLE 只翻譯 shader |
| WebKit | ANGLE，D3D11 | ANGLE，Metal | ANGLE，系統的 GL |

- Chromium：`ui/gl/init/gl_display_initializer.cc` 的 `GetEGLInitDisplays`、`ui/gl/gl_switches.cc` 的 `kDefaultANGLEVulkan`。
- Firefox：`StaticPrefList.yaml` 的 `webgl.disable-angle` 在 Windows 和 macOS 是 `false`、其他是 `true`；`webgl.angle.try-d3d11` 只在 Windows 是 `true`；Metal 的在 `GLLibraryEGL::CreateDisplayForMetalDevice`；shader 在 `WebGLShaderValidator.cpp`。
- WebKit：`Source/ThirdParty/ANGLE/CMakeLists.txt` 有 `D3D.cmake`、`GL.cmake`、`Metal.cmake`，沒有 Vulkan 的；`GraphicsContextGLCocoa.mm` 選 Metal。
- ANGLE 沒有 D3D12 的後端（它的 `README.md`）。有把 D3D11 疊在 D3D12 的 device 上的擴充（`EGL_ANGLE_platform_angle_d3d11on12`），Chromium 要用開關才會選到。

**誰檢查參數**：WebKit 建 context 時打開 `EGL_CONTEXT_WEBGL_COMPATIBILITY_ANGLE` 和 `EGL_ROBUST_RESOURCE_INITIALIZATION_ANGLE`（`GraphicsContextGLANGLE.cpp`）；Chromium 的 passthrough decoder 建 context 時要求 `GL_ANGLE_webgl_compatibility`，沒有就失敗（`gles2_cmd_decoder_passthrough.cc`）。

**WebGL 模式不夠，還要關掉 client array**：`EGL_CONTEXT_CLIENT_ARRAYS_ENABLED_ANGLE` 預設是開的，這時 `glVertexAttribPointer` 收得下程式自己的指標，WebGL 模式到畫的時候才拒絕（`validationES2.h`、`validationES.cpp`）。關掉之後，設的時候就拒絕。`gl_angle` 建 context 時要關，它的測試要用對齊的位址：沒對齊的會被另一條規則擋下，看起來像是擋對了。

## Linux 的後端：Vulkan 或系統的 GL

| | Vulkan | 系統的 GL |
| --- | --- | --- |
| 驅動 | 就是 Viz 用的那一個，已經載入 | 另外一套（例如 Mesa 的 radeonsi），進 sandbox 之前要先打開 |
| 畫進 dmabuf | 這台上 8 種格式都對 | 沒有測出結論（下面「實測」） |
| 打開要多久、多少記憶體（單獨量，這台，Steam 的那一份） | 40 到 47 ms、約 14 MiB（自己編的 31 ms） | 18 到 24 ms、約 8 MiB |
| 沒有顯示卡時 | lavapipe，CI 已經在用 | Mesa 的 llvmpipe【推論】 |
| 支援到 | OpenGL ES 3.2（有認證） | 看驅動 |
| 沒有 Vulkan 的電腦 | 沒有 WebGL（Viz 在那裡用 wgpu 的 GL） | 有 |
| 誰這樣做 | Linux 桌面上沒有人預設；Chromium 有開關，Android 上會用 | Chromium、WebKit（都經過 ANGLE）；Firefox 直接用 |

**為什麼 Chromium 在 Linux 上不用 Vulkan**：它的註解說，它把 ANGLE 的 share group 的鎖關掉了，ANGLE 的 Vulkan 後端因此不能跨 thread，而它畫網頁內容的 Skia 用的是 GL，所以兩個不配在一起（`IsDefaultANGLEVulkan`）。這個理由在我們這裡不成立：Viz 本來就是 Vulkan，網頁內容是 CPU 畫的。它另外要求驅動是 Vulkan 1.3 以上，說更舊的不可靠。

## ANGLE 從哪裡來、用什麼編

ANGLE 沒有發佈編好的檔案，官方只支援用 GN 和 Chromium 的一套工具（`depot_tools`）編。

| | A. 自己的 fork，用 GN | B. 自己的 fork，換成別的建置系統 | C. 拿別人編好的 | D. `mozangle` |
| --- | --- | --- | --- | --- |
| 怎麼做 | 照官方的編法，只抓要的相依 | 從 GN 產生檔案清單，轉成 CMake 或別的 | 從 Electron 的 release 拿出 `libEGL`、`libGLESv2` | Servo 用的 crate，用 `cc` 編 |
| 三個平台、Linux 的 Vulkan | 都有 | WebKit 的清單沒有 Vulkan，Firefox 的只給 Android，桌面的 Linux 要自己補 | 有哪些後端由別人決定 | 只有 D3D11 和 shader 的翻譯器 |
| 升級 | 換分支、重編 | 換分支、重新產生清單、修對不上的 | 等別人 | 等別人 |
| 裁剪、找錯用的版本 | 可以 | 可以 | 不行 | 不行 |
| 誰這樣做 | Chromium | Firefox（`update-angle.py` 產生 `moz.build`）、WebKit（`gni-to-cmake.py` 產生 CMake） | 沒有查到瀏覽器這樣做 | Servo |

- Firefox 和 WebKit 換掉 GN，是因為 ANGLE 要和整個瀏覽器一起編。我們只在 CI 編好放上 release，沒有這個理由。
- 升級的頻率：WebKit 在 2026-11-07 到 12-18 之間換了六次，約一週一次；Firefox 跟著 Chromium 的 beta，設定成至少隔 6 天自動開一次更新。
- WebKit 對 ANGLE 的修改（`changes.diff`）碰到 351 個檔案；Firefox 另外放在 `patches/`。

**試編 A**（2026-12-26，這台，Linux，`chromium/8154` 的 `a7c669049d`，只開 Vulkan 後端，不改原始碼）：

- **不用 `depot_tools`**：它會先下載一整套 Google 內部的工具。寫一支小程式讀 ANGLE 的 `DEPS`，只抓要的 repo，約一分鐘；加上 ANGLE 本身共約 1.7 GB，其中一半以上用不到，還能再少。V8 的 fork 也是這樣直接用 `gn` 和 `ninja`。
- `gn` 和 clang 要用 `DEPS` 和 `tools/clang/scripts/update.py` 指定的版本，V8 的 fork 帶的太舊，`gn` 不認得新的設定。
- **編 681 步，約 45 秒**（24 條 thread；CPU 時間約 13 分鐘，4 核的 runner 估約 4 分鐘【推論】）。
- **大小**：`libGLESv2.so` 5.8 MB、`libEGL.so` 0.3 MB（strip 之後），前者壓縮後 2.2 MB。只需要系統的 libc、libm、libgcc；Vulkan 的 loader 執行時才載入。這台編出來的要 glibc 2.43，CI 要在舊的 Ubuntu 上編。
- **畫出來是對的**：下面「實測」的 dmabuf 測試 8 種都過。
- 靜態函式庫在下面「和 V8 撞名」。

**fork 的腳本**（`machopo/build.py`，2026-12-26 在 `chromium/8195` 的 `afee95e898` 上寫的）和「試編 A」不同的地方：

- **來源用 git 的 submodule**：ANGLE 的 `DEPS` 裡是 git repo 的，`.gitmodules` 都有，所以直接 `git submodule update --depth 1`，只要其中 16 個。`gn` 和 `ninja` 照 `DEPS` 寫的版本從 Chromium 的套件伺服器下載，clang 用它的 `update.py`。
- **從自己的一份 `machopo/BUILD.gn` 開始**（`gn` 的 `--root-target`）：把需要的全部放進一個靜態函式庫（`complete_static_lib`），所以 ANGLE 的檔案一個都不用改。
- **Linux 用 Chromium 的 Debian sysroot**：能在多舊的系統上跑，和 CI 的 runner 是哪一版無關，不必找舊的 Ubuntu。
- **留下不改名的只有標頭檔宣告的那 819 個**：EGL、OpenGL ES 3.2 和它們的擴充。OpenGL ES 1 的 WebGL 用不到，也加前綴。
- **授權**：從每個 `.o` 編譯時讀的檔案找出用到了哪些專案，把它們的授權合成一份；找不到授權就停。

三個平台都編得出來，畫得對（fork 的 CI，2026-12-27）：

| | 函式庫，壓縮後 | CI 上從頭到尾 | 畫圖用的 |
| --- | --- | --- | --- |
| Linux | 24 MB，6.1 MB | 5 到 7 分鐘 | lavapipe |
| macOS | 14 MB，4.1 MB | 約 6 分鐘 | runner 的虛擬 GPU |
| Windows | 35 MB，8.0 MB | 約 14 分鐘 | WARP |

- **Windows 要 Chromium 指定的那一版 SDK**（10.0.28000），runner 沒有：workflow 下載微軟的安裝程式，核對雜湊再裝。Chromium 換版本時 workflow 會停下來。
- **GitHub 的 macOS runner 常常排不到**：等 15 分鐘就取消，重跑就好。

## 和 V8 撞名

`librusty_v8` 的靜態函式庫裡有約 4,000 個 `absl::` 和約 20,000 個 `std::__Cr::` 的符號（`nm -C --defined-only`，數的是有這些名字的行）。ANGLE 用 GN 編的是同樣的名字，版本不一定一樣。直接連結在一起，同名的實體函式會讓連結失敗；同名的 inline 函式和 template，linker 會不說一聲就挑其中一份，另一邊的程式就用到大小不對的型別【推論】。

**在這台上試過的**（2026-12-26，Linux，「試編 A」的同一份，加上 `use_thin_lto = false`，否則物件檔是 LLVM 的中間格式）：

- **只換 namespace 不夠**：libc++ 的改成 `__Mg`、abseil 的改成 `mangle` 之後，還有 620 個和 V8 同名（`operator new`、`std::runtime_error`、`__cxxabiv1`、zlib 的 `Cr_z_*`、llvm-libc），連結失敗。
- **把 `egl*`、`gl*` 以外的名字全部加前綴**（`llvm-objcopy --redefine-syms`，22,202 個，0.1 秒）：和 V8 同名的剩 0 個。`llvm-objcopy` 對 Windows 和 macOS 的物件檔也做得到（先用一小段 C++ 試過；整個 ANGLE 的在下面）。
- **連結進同一支 Rust 程式，兩邊都跑對**：V8 跑 JavaScript 三次（配置物件、`Intl`、正規表示式），ANGLE 在另一條 thread 和主 thread 各畫一次、讀回來的像素對。
- **靜態連結的代價**：執行檔 +6.1 MB；沒有用到 ANGLE 的 process 每個多 0.33 MiB 改過的記憶體（連結時要填位址的表）。
- `angle_use_custom_libvulkan` 要關掉：預設只在自己旁邊找 `libvulkan`，關掉才用系統的。

**三個平台上用整個 ANGLE 試的**（2026-12-27，fork 的 CI 編的，和 machopo 現在的 V8 的 release 比名字）：改名之後，三個平台和 V8 同名的都是 0 個。兩個平台各有一件特別的事：

- **Windows：目的檔裡有給連結器的指示（`.drectve`），用文字寫著名字，`objcopy` 改不到**。clang 24 在用到 `delete[]` 的目的檔裡都要求連結器帶上 `?__empty_global_delete@@YAXPEAX_K@Z`，改了名連結就失敗。這種名字留著不改；它標著「重複時留任何一份」，V8 之後也有的話不衝突。腳本把這樣的名字列出來（兩個），指示裡出現別的就停。
- **macOS：C++ 最底層的那一套（`__cxa_*`、例外的型別）不在函式庫裡**，Chromium 在那裡用系統的 `libc++abi`（要和系統的 framework 共用同一份狀態）。和 V8 連結在一起時，用到的會是 V8 帶的那一份。這一層的介面是固定的（系統的那份本來就比 ANGLE 用的舊），所以用哪一份都可以。

**別人怎麼做**：

- Chromium：靜態（`ui/gl/features.gni` 的 `use_static_angle` 預設打開），它整個 repo 只有一份 abseil。
- WebKit：macOS 是動態函式庫（`libANGLE-shared`），其他平台是靜態。
- Firefox：動態，和主程式放在一起（`GLLibraryEGL.cpp` 載入 `libEGL.dll`、`libEGL.dylib`）。

**Windows 的限制**：我們的 GPU process 只准載入微軟簽章的 DLL（`gpu_sandbox.rs` 的 `policy`，和 renderer 一樣）。自己編的 `libGLESv2.dll` 沒有這個簽章，會被擋下；要載入就得對 GPU process 放寬這一條。

## 分支

ANGLE 的 repo 替每一版 Chromium 開一條 `chromium/<號碼>` 的分支（chromiumdash 的 `angle_branch`）。最近五版開分支的日子：157 是 2026-10-12、158 是 10-26、159 是 11-09、160 是 11-30、161 是 12-14，相隔兩到三週。2026-12-26 的正式版是 159（`chromium/8154`）。

分支開出來之後還會收到從 `main` 挑過來的修正，直到那一版的 Chrome 不再支援（2026-12-26 查 chromiumdash 和 ANGLE 的 log）：

| | 現在的分支 | 多久換分支 | 10-20 到 12-17 之間換過幾次 ANGLE | 誰跟它 |
| --- | --- | --- | --- | --- |
| Extended Stable | 156（`chromium/8078`），從 2026-10-20 用到現在；下一條是 160（`chromium/8195`），2027-01-05 正式發佈 | 約 8 週（這次遇到年底，11 週） | 9 次，都在同一條分支上 | Chrome 給公司用的版本 |
| Stable | 159（`chromium/8154`） | 2 到 3 週 | 8 次，經過 4 條分支 | Chrome |
| Beta | 161（`chromium/8219`） | 2 到 3 週 | 沒有數 | Firefox |
| `main` | — | 沒有分支 | — | WebKit（約每週取一次，晚 4 到 17 天） |

- 換分支帶進來的改動多：156 到 159 之間 455 個 commit。同一條分支上只有挑過來的修正，標題以 `[M156]` 這樣開頭。
- 挑過來的不少是 `Vulkan:`、`D3D11:`、`Metal:` 後端的錯。

## 畫好的圖怎麼給 Viz

| | A. 各自的 device，共用記憶體 | B. 兩邊用同一個 device | C. 讀回 CPU 再上傳 |
| --- | --- | --- | --- |
| 三個平台 | 都行 | Windows 不能直接用：ANGLE 是 D3D11、沒有 D3D12 的後端，Viz 是 D3D12，wgpu 沒有 D3D11 的後端（繞過去的辦法在下面）；macOS 的 `MTLDevice` 本來就是同一張卡同一個，差別不大；所以只有 Linux 得到好處 | 都行 |
| 多花的 | 多一個 device（這台約 3 MiB、22 到 45 ms，下面「什麼時候打開 ANGLE」），每個 frame 交一次記號 | 不用 | 每個 frame 複製兩次 |
| 麻煩的地方 | 圖的格式和排法要兩邊都收 | device 要由 ANGLE 開、擴充要兩邊都夠；ANGLE 和 wgpu 送指令給同一個 queue，每次都要鎖（`eglLockVulkanQueueANGLE`）；一邊把 device 弄壞，另一邊跟著壞 | 慢 |
| 誰這樣做 | Firefox（`gfx/gl/SharedSurface*`：dmabuf 和 D3D11 都有 fence）、WebKit（macOS：IOSurface 和 `MTLSharedEvent`）、Chromium 兩邊的 API 不同時 | Chromium 兩邊的 API 一樣時：Windows 都是 D3D11（`QueryD3D11DeviceObjectFromANGLE`），Vulkan 打開時（`InitializeFromANGLE`） | 沒有人平常這樣做 |

**B 在 Windows 上繞過去的兩種辦法**：(1) D3D11On12：微軟的轉接層，讓 D3D11 的程式跑在 D3D12 的 device 上；ANGLE 有這個選項（`EGL_ANGLE_platform_angle_d3d11on12`），Chromium 只當成手動的開關，不是預設。多一層轉換，也沒有比較省：疊在一個已經開好的 D3D12 device 上，ANGLE 打得開，多約 34 MiB，自己一個 D3D11 device 是約 30 MiB（2026-12-27，RX 7900 XTX，只試了打開，沒有畫）。(2) 兩邊都改用 Vulkan：ANGLE 和 wgpu 在 Windows 上都有，但是 Viz 的視窗呈現和硬體解碼都是照 D3D12 做的，要重做。

**誰配置那塊圖**：Firefox（`CreateDMABufSurface`、`CreateTexture2D`）和 Chromium（shared image 的 factory）都是瀏覽器自己配、ANGLE 匯入，不是 ANGLE 配。

**在這台上試過 A**（2026-12-26，自己編的 ANGLE 靜態連結，和 machopo 同一版的 wgpu 30.0.1；wgpu 的 device 配 dmabuf，ANGLE 匯入、畫，wgpu 的 shader 讀）：

- **8 種排法都對**，包括有壓縮的（2 到 3 個 plane）；同一塊圖來回畫三次、每次換顏色，1024×512 沒有錯的像素。兩個方向都用 sync_file 等。
- **不用在 CPU 上等**：1080p 故意畫得慢（約 8 ms），wgpu 送出讀取時 ANGLE 都還在畫（12 次都是），結果都對。
- **每個 frame 的 CPU 時間**（1080p，300 個 frame 平均）：ANGLE 畫和給記號 0.02 ms，wgpu 匯入記號、等、送出 0.04 ms。
- **不等也是對的**（12 次都對）：這張卡把兩邊的工作照順序排。所以「故意畫得慢」的測試在這張卡上抓不到忘了等，要用別的方法查。
- **lavapipe**：ANGLE 自己不給它記號（`vk_renderer.cpp` 的 `!isLavapipe`），改成畫完在 CPU 上等，它唯一的一種排法是對的。別的驅動沒有這個記號時也走這條退路，所以 CI 測得到退路，測不到有記號的那條。它的 dmabuf 是用 `/dev/udmabuf` 做的，打不開時沒有 dmabuf 相關的擴充，圖就不能共用；CI 的 runner 平常沒有權限，要自己打開（`progress.md` 的「找到的問題」）。
- 做好之後，在 GPU process 的 sandbox 裡也對（`progress.md` 的「驗收」）；macOS 和 Windows 的在下面。

**Viz 要等網頁的圖畫完嗎**（2026-12-27，這台，wgpu 30.0.1 和 ANGLE 在兩條 thread 上，1080p）：網頁一張接一張地畫很重的圖，最多兩張還沒畫完；Viz 每秒 60 次畫自己很小的一筆，量從送出到 GPU 做完（中位數）。每格 3 秒：

| 網頁畫一張要 | 網頁沒在畫 | Viz 完全不碰網頁的圖 | Viz 讓 GPU 等記號（第 9 條） | Viz 只拿已經畫完的 |
| --- | --- | --- | --- | --- |
| 約 8 ms | 1.1 ms | 9.0 | 6.7，圖的年紀 17 | 4.0，圖的年紀 20 |
| 約 55 ms | 1.0 | 63 | 63，圖的年紀 71 | 35，圖的年紀 104 |
| 約 330 ms | 1.2 | 360 | 362，圖的年紀 366 | 192，圖的年紀 574 |

- **等不等都一樣久**：GPU 一次做一件，Viz 就算一張網頁的圖都不用，也要排在它後面。所以「畫完了才換上」救不了視窗，只讓圖變舊；照第 9 條讓 GPU 等。
- 把 ANGLE 的 queue 設成低優先權（`EGL_IMG_context_priority`）可以讓 Viz 排到前面，但是不能打斷正在做的那一件。沒有試。

**圖怎麼還給 ANGLE**：Viz 讀完最後一次、GPU 也做完了，才還（和硬體解碼的畫面同一種做法，`GpuContext::drop_once_read`）。所以這個方向不用記號，也和有沒有 sync_file 無關。

**誰把新的圖清成透明**：匯入的那一邊，用 ANGLE 清，在 WebGL 的 thread 上。新配的記憶體裡可能是別人留下的，ANGLE 的「沒畫過的是 0」不管匯入的圖（`DmaBufImageSiblingVkLinux` 沒有它的初始化）。不由 Viz 配的時候清：ANGLE 第一次用時當它的內容是未定的（`VK_IMAGE_LAYOUT_UNDEFINED`），有壓縮的排法可能把清好的丟掉。

- 用的是 `glClearTexImageEXT`（`GL_EXT_clear_texture`）：不用 framebuffer，也不管現在的 clear color、mask、scissor。
- **當場就清，不等到有人畫**：ANGLE 平常把清空記著、第一次用到時才做，記號不會讓它做；但是 EGLImage 的 texture 一律馬上做（`TextureVk::updateMustBeFlushed`）。所以網頁什麼都沒畫就交出去的，也是透明的。升級 ANGLE 時有測試看著（`viz` 的 `a_new_picture_is_transparent_whatever_its_memory_had`：拿掉清空，兩種驅動上都看得到前一張的內容）。

**圖是上下顛倒的**：OpenGL 的第 0 列在下面，它在記憶體裡是第一列，對 Viz 是最上面。WebGL 的圖要由畫它的 quad 翻過來（第二份 RFC）；多畫一次來翻要多一次複製。

**有些排法 ANGLE 會認錯**：modifier 是 64 位元，EGL 分成兩個 32 位元的數字給，ANGLE 拼回來時把下半當成有正負號的（`DmaBufImageSiblingVkLinux.cpp` 的 `GetModifier`），所以第 31 個位元是 1 的會變成另一個。這台的 8 種都沒有；AMD 的 Vega 有些壓縮的是。`gl_angle` 不列出這種，也不收，就用別種排法。

### macOS 上的記憶體

2026-12-27，M4（macOS 26），`gl_angle` 用的那一份 ANGLE 和 wgpu 30.0.1 在同一個 process，release 的小程式（沒有留）。

| | A. IOSurface | B. 同一張顯示卡上直接共用的 Metal texture |
| --- | --- | --- |
| 誰這樣做 | Chromium（`IOSurfaceImageBacking`）、Firefox（`SharedSurfaceIO.cpp`）、WebKit（`GraphicsContextGLCocoa.mm`） | 三家的 WebGL 都沒有；WebKit 只在 WebXR 用 |
| 之後能不能直接交給系統當一層，不經過 Viz 合成 | 能 | 不能，Core Animation 只收 IOSurface |
| ANGLE 和 Viz 要不要是同一個 `MTLDevice` | 照這裡的接法要；IOSurface 本身不用 | 要 |
| 新的圖裡有什麼 | 系統多半給 0，不保證（Chromium 的 `ui/gfx/mac/io_surface.cc` 為此自己清），要清 | 可能是這個 process 以前的東西，要清 |
| 畫滿一次（1080p／4K） | 0.08 ms／0.31 ms | 0.06 ms／0.16 ms |
| Viz 讀一次（1080p／4K） | 0.44 ms／0.99 ms | 0.31 ms／0.78 ms |
| 一張的大小（1080p／4K） | 約 4／16 MiB | 約 4／16 MiB |

- B 比較快，推測是 GPU 可以壓縮它【推論】。畫滿一次是一個 frame 裡多半只有一次的事：開了反鋸齒時，場景畫在另一塊記憶體，最後才寫進這一張【推論】。
- **兩種都對**：61×37 和 1080p，各四種顏色輪流，每個像素都比；故意畫得慢（約 15 ms），Viz 送出時 ANGLE 都還在畫。
- **交接每個 frame 的 CPU 時間**：ANGLE 畫和給記號 0.01 到 0.03 ms，Viz 等和送出 0.02 到 0.04 ms，兩種一樣。
- **記號是 `MTLSharedEvent`**（`EGL_ANGLE_metal_shared_event_sync`），三家也是。給了之後一定要 `glFlush`，不然它不會來。
- **不等也是對的**，和 Linux 的那張卡一樣，所以測試不能靠「故意畫得慢」。這裡比較好測：記號可以由 CPU 給，所以交一個還沒來的給 Viz，看它有沒有先做。
- **Viz 怎麼等**：直接在 Viz 的 `MTLCommandQueue` 上送一個只有「等這個 event」的 command buffer。Apple 的文件說 queue 在 event 來之前不做它後面的（「Synchronizing events within a single device」、「About synchronization events」），所以之後送的不管是什麼都等。
  - 不用 wgpu 的 `add_wait_event`：畫、compute、複製、隔一次才送的，各試 10 次都有擋住，但它的文件說 Metal 准許同一條 queue 上的工作重疊，要打開 `enable_strict_event_sync` 才保證；看它的原始碼，那個保證到不了下一次送出，而且打開之後每次送出都多一個 command buffer，沒有 WebGL 的也是。
- **記號一直不來時**（例如 GPU 重置），系統 5 秒後放行，後面的照樣做（M4、macOS 26，試過一次）。這 5 秒視窗不動。
- **每張圖自己一個 event**，數字往上數。共用一個的話，不同的圖誰先畫完不一定，後面的先到會讓前面的提早放行。
- **新的圖由配它的人（`viz_platform`）清成透明**，不像 Linux 由 `gl_angle` 匯入時清：ANGLE 的 Metal 後端沒有 `GL_EXT_clear_texture`，用 framebuffer 清要先存、後還原網頁設的一堆狀態，漏一個就是清不乾淨或弄壞網頁的設定。清的那一次在自己新開的 queue 上做、等它做完：排在 Viz 的 queue 後面的話，Viz 忙的時候要一張新的圖就得等。
- **IOSurface 給 ANGLE 的兩種接法**都對：做成 pbuffer 再 `eglBindTexImage`（WebKit），或由 Viz 做成 `MTLTexture` 再變成 EGLImage（`EGL_ANGLE_metal_texture_client_buffer`）。用後一種：和 Linux 的 `create_texture_in` 是同一條路，不用多管一個 EGL surface。它要求 texture 是 ANGLE 的 `MTLDevice` 做的；用 `registryID` 指定顯示卡（`EGL_ANGLE_platform_angle_device_id`），兩邊拿到的是同一個。
- 沒有試：Intel 的 Mac 和有兩張顯示卡的；GPU 重置。

### Windows 上的記憶體

2026-12-27，Windows 11，RX 7900 XTX 和 WARP，`gl_angle` 用的那一份 ANGLE 和一個 D3D12 device 在同一個 process，release 的小程式（沒有放進 repo）。

| | A. D3D11 配，D3D12 打開 | B. D3D12 配，D3D11 打開 |
| --- | --- | --- |
| 誰這樣做 | Chromium（`D3DImageBackingFactory`）、Firefox（`SharedSurface_ANGLEShareHandle`） | 沒有查到 WebGL 有誰 |
| 畫滿一次（1080p／4K） | 0.02 ms／0.044 到 0.048 ms | 0.02 ms／0.047 到 0.049 ms |
| 複製一次（1080p／4K） | 0.014 ms／0.043 到 0.049 ms | 0.014 ms／0.042 到 0.043 ms |
| 兩張的大小（1080p／4K） | 17／64 MiB | 17／64 MiB |
| 之後能不能直接交給系統當一層（`IDCompositionDevice4::CreateCompositionTexture`） | 系統收 | 系統收 |

- **兩種都對**：RGBA 和 BGRA，61×37 和 1080p，每張換顏色，每個像素都比；進了 sandbox 之後配的也對。
- **記號**：ANGLE 的 device 的 immediate context 給一個共用的 `ID3D11Fence`（先 `glFlush`，之後 `Flush`），Viz 的 D3D12 queue 用 `Wait` 等。交接的 CPU 時間：ANGLE 畫和給記號約 0.1 ms，Viz 等和送出 0.02 ms。Chromium 也是這樣給（`GLFenceWin`）。
- **不等就是錯的**：1080p，8 張裡錯 2 張（讀到前一張或空的）。和 Linux、macOS 的那兩張卡不同，這裡忘了等看得出來。
- **D3D11 的 texture 要用 `eglCreateImageKHR` 的 `EGL_D3D11_TEXTURE_ANGLE` 匯入**，它要是 ANGLE 的 device 配的。
- 給系統當一層的只試到它收下，沒有顯示出來。沒有試：別家的驅動、有兩張顯示卡的。

## 現在的 context

三家怎麼保證指令送到對的 context（2026-12-27，各自的 `main`）：

- **Chromium**：處理一批指令之前切換一次（`CommandBufferStub::PerformWork` 裡的 `MakeCurrent`），之後這一批都不再檢查。
- **Firefox**：每個函式都經過 `BEFORE_GL_CALL`，先比 thread-local 裡記的是不是自己（`GLContext::MakeCurrent`）。
- **WebKit**：每個函式開頭呼叫 `makeContextCurrent()`，先比 `currentContext == this`。

這台上量的（Radeon 890M，ANGLE 的 Vulkan 後端，release，各 15 次的中位數，跑兩次）：

| | 時間 |
| --- | --- |
| `glUniform4f` | 10.5、14.8 ns |
| 自己先比 thread-local，再 `glUniform4f` | 11.3、15.2 ns |
| 每次都 `eglMakeCurrent`（同一個），再 `glUniform4f` | 105、106 ns |
| `glUniform4f` 加 `glDrawArrays`，同一個 context | 191、234 ns |
| 同上，每次換一個 context | 9.4、12.3 µs |

所以檢查不貴，真的換才貴：換一次相當於幾十次小的繪圖。

## WebGL 在哪條 thread 上

`Display` 不能換 thread（「已決定的事項」第 12 條），所以在哪條 thread 打開 ANGLE，所有網頁的 WebGL 就在哪條上跑。

**一個呼叫會把 thread 卡住多久**（2026-12-27，這台，`gl_angle` 的 release，1080p，三種大小的 ray marching shader，每次都是驅動沒看過的，各 3 次；`target/` 裡的小程式，沒有留）：

| shader | `glCompileShader` 到問完連結好了沒 | 第一次畫：呼叫回來 | 第二次畫：呼叫回來 | 第二次畫：GPU 畫完 |
| --- | --- | --- | --- | --- |
| 1 KB | 1.5 到 2.1 ms | 32 到 39 ms | 0.03 ms | 7 到 8 ms |
| 2 KB | 1.4 到 2.0 ms | 156 到 187 ms | 0.03 ms | 51 到 53 ms |
| 3 KB | 1.9 到 2.6 ms | 527 到 541 ms | 0.03 ms | 276 到 278 ms |
| 7 KB（只量呼叫） | 3.3 到 6.2 ms | 8.7 到 9.0 秒 | | |

- 卡住的是驅動編譯 shader：第一次畫的時候才編，而且在叫它的那條 thread 上。lavapipe 也是（同樣三種，32 到 445 ms）。
- 這幾支故意寫得重（一個迴圈套一個迴圈），一般網頁的多半輕得多；但是網頁要寫多重都可以。
- GPU 是同一顆：網頁畫得太重，視窗照樣會慢，和在哪條 thread 上無關。

**三家**（2026-12-27，各自的 `main`）：

- **Chromium**：在 `CrGpuMain`，Viz 畫視窗也在這條。一個排程器（`gpu/command_buffer/service/scheduler.cc`）決定先做誰的，只在兩個指令之間讓（`CommandBufferStub` 問 `ShouldYield`），一個指令卡住時沒有辦法。
- **Firefox**：自己一條（`CanvasRenderer`，`gfx/ipc/CanvasRenderThread.cpp`），所有網頁共用，堆疊 4 MB（ANGLE 編某些 shader 時用得很深）。Linux 上 nouveau 和舊的 NVIDIA 驅動例外：它們的 GL 不能在兩條 thread 上用，退回畫視窗的那條。
- **WebKit**：自己一條（`RemoteGraphicsContextGL work queue`），所有網頁共用。

## 什麼時候打開 ANGLE

- **macOS**：GPU process 一開始就在 sandbox 裡，打開驅動要的東西都在它准許的清單上，所以第一次有網頁用 WebGL 時才開，沒用到的人不付代價。ANGLE 要的也都在清單上：用 GPU process 真正的 profile（從 `gpu_sandbox.rs` 抄出來的）試過，進去之後才打開、建 context、編 shader、畫、交給 wgpu 都對（2026-12-27，M4）；做好之後 `shell` 的測試在同一個 sandbox 裡也這樣跑。打開 26 到 57 ms；Viz 已經畫過時，從打開到畫完第一張共多約 3 MiB。
- **Linux、Windows**：GPU process 開好 Viz 的 device 才進 sandbox，之後打不開檔案、載不了驅動。

| | A. 啟動時就打開 | B. 第一次用到時換一個 GPU process | C. WebGL 自己一個 process |
| --- | --- | --- | --- |
| 沒用到的人 | 每次啟動多 20 到 45 ms、3 MiB、3 條 thread | 不付 | 不付 |
| 用到的人 | 不用等 | 第一次時整個 GPU process 換掉：畫面白一下（只換 process 時約 10 ms，RFC 0250 量的，不含 ANGLE）、正在硬體解碼的影片要重來、每個分頁的圖重新上傳 | 第一次時多等一個 process 啟動；一直多一個 process 的記憶體 |
| WebGL 弄壞 GPU process 時 | Viz 跟著重開 | 同左 | Viz 不受影響 |
| 要做的 | 最少 | Browser 要記得這次要開、不算在「當掉幾次」裡 | 新的 process 種類、它的 sandbox、圖要跨 process 交給 Viz |
| 誰這樣做 | Chromium（所有畫面都靠它） | 沒有查到 | 沒有查到 |

**為什麼 Linux 和 Windows 上不能等到用到才開**：進了 sandbox 之後才打開，試過是失敗的（這台，`Display::initialize` 的 Vulkan error -9：找不到驅動）。打開時 Vulkan 的 loader 和驅動要讀上百個檔案（`icd.d`、驅動的 `.so`、`drirc.d`、`/sys`），再打開 `/dev/dri/renderD*`；sandbox 一進去就不能放寬。要能晚開，只有把那些路徑留著准許，或另外放一個 process 替它開檔案（Chromium 在 Linux 上有這種 broker，但是它的 GL 還是在 sandbox 之前就初始化）：兩種都讓被攻破的 GPU process 多摸得到東西，後一種還多一個機制，省的是 30 ms 和 3 MiB。

量的（2026-12-26，這台，自己編的 ANGLE 和 wgpu 30.0.1 在同一個 process，Viz 的 device 先開好）：

| | 時間 | `Private_Dirty` | thread |
| --- | --- | --- | --- |
| 打開（`eglInitialize`） | 22 到 45 ms（12 次，多半 28 到 31） | 3 MiB | +3 |
| 第一個 context | 0.3 ms | 1.2 MiB | 0 |
| 第一次編 shader 和連結 | 1 ms | 1.5 MiB | +24（ANGLE 的 thread pool，照 CPU 的數目） |

- **只有「打開」要在 sandbox 之前**：用 GPU process 真正的 policy（從 `gpu_sandbox.rs` 抄出來的）試過，進去之後 context、shader、dmabuf 的來回、sync_file 都對。
- 和 Viz 的 device 同時開（兩條 thread）：兩個都好要 48 到 55 ms，一個接一個約 57 ms，省不了多少。
- 比之前單獨量的（31 到 47 ms、約 14 MiB）記憶體少，因為驅動 Viz 已經載入過了。
- **做好之後在 machopo 裡量**（`progress.md` 的「啟動的代價」）：第一個畫面晚約 40 ms，GPU process 多 1 MiB。
- 24 條 thread 是第一次編 shader 時才有的。可以用 ANGLE 的 `postWorkerTask` 改成交給我們的 thread，但是 GPU process 裡沒有別的工作要用一群 thread，換了只是自己再養一群，所以留著 ANGLE 的。

### Windows 上由誰打開 device

GPU process 啟動時的 token 才載得了驅動，它一次只在一條 thread 上（`sunaba` 的 `InitialToken`），現在是 `CrGpuMain`；WebGL 的 thread 從頭到尾打不開檔案，也載不了 DLL。

2026-12-27，Windows 11，RX 7900 XTX，`gl_angle` 用的那一份 ANGLE，release 的小程式（沒有放進 repo），`sunaba` 0.1.4 和 GPU process 一樣的設定：`CrGpuMain` 開好 D3D12 和 D3D11、進 sandbox，之後另一條 thread 打開 ANGLE、編 shader、配共用的圖、畫，D3D12 讀回來比。

| 做法 | 顯示卡 | WARP |
| --- | --- | --- |
| `CrGpuMain` 開好 D3D11 的 device，交給 ANGLE | 對（重複跑 20 次；1080p、RGBA 和 BGRA 也對） | 對 |
| 同上，但是沒有先載入 `d3dcompiler_47.dll` | 第一個 shader 就連結失敗 | 沒有試 |
| ANGLE 在 WebGL 的 thread 上自己開 | `eglInitialize` 失敗 | 沒有試 |
| ANGLE 在 `CrGpuMain` 上自己開（39 到 44 ms），進 sandbox 之後交給 WebGL 的 thread | 對（3 次） | 對 |

- **編譯器要先載入**：ANGLE 到第一次編 shader 才載入它（`HLSLCompiler::ensureInitialized`），那時已經在 sandbox 裡。用系統資料夾裡的那一份，是微軟簽章的；先載入約 1 ms。在 machopo 裡，Viz 的 wgpu 現在也用它編 shader，所以已經載入了；我們照樣自己載入，不靠 wgpu 用哪一個編譯器。
- **時間**：D3D11 的 device 約 25 到 55 ms、30 MiB，是代價的全部；拿到它之後 ANGLE 打開只要 1 到 2 ms、不到 1 MiB。所以進 sandbox 之前只要等 device，不用等 ANGLE。
- **device 壞掉之後，在 sandbox 裡開不了新的**：顯示卡上再開一個是 `DXGI_ERROR_UNSUPPORTED`（3 次都是；不在 sandbox 裡就開得了），WARP 可以。和 Linux 一樣，要換一個新的 GPU process。
- **別家**：Chromium 由 ANGLE 開，自己再向 ANGLE 要（`QueryD3D11DeviceObjectFromANGLE`）。把開好的交給 ANGLE，Firefox 有這條路（`GLLibraryEGL::CreateDisplay(ID3D11Device*)`），它的 WebGL 用的是 ANGLE 自己開的。

### 和解影片的共用 device

用顯示卡解 H.264 時（Media Foundation 配 D3D11），每張解好的圖要在 device 的 immediate context 上複製一次。共用一個 device 時，那個 context 有一把鎖（`ID3D11Multithread`），WebGL 在用它時解碼器要等。

2026-12-27，Windows 11，RX 7900 XTX，release 的小程式（沒有放進 repo）。沒有真的解影片，用「每 8 ms 複製一張 1080p 的圖、給一個 fence」代替；寫的是一次複製從送出到做完最久多久，每種 1 到 7 輪。shader 每次都是新的，驅動沒有存過。

| 網頁在做什麼 | 各自的 device | 共用 |
| --- | --- | --- |
| 沒事 | 2 到 5 ms | 2 到 5 ms |
| 一直畫很重的圖（一張約 30 ms） | 97 到 100 ms | 75 到 91 ms |
| 一口氣畫 20 到 60 種新的 shader，先都連結好（場景第一次出現） | 2 到 5 ms | 9 到 33 ms |
| 一個接一個編、畫：10 到 120 行的 shader | 2 到 5 ms | 3 到 25 ms |
| 同上，220 行 | 2 到 4 ms | 48 到 88 ms |
| 同上，400 行 | 2 ms | 118 到 120 ms |

- **等的是驅動編 shader**：第一次畫的時候 context 的鎖一直被拿著【推論：等的時間和那一次畫的時間一樣長】。一口氣畫很多種時反而不久。
- **畫得很重時兩種一樣慢**，因為顯示卡只有一顆。
- **看不看得到**：播放器先解好 4 張存著（`media` 的 `MOST_READY`），60 fps 撐約 67 ms，30 fps 約 133 ms。
- **分開多付的**：第二個 D3D11 device 約 25 ms、25 MiB（已經有一個時量的）。
- 沒有試：別家的驅動；真的影片。
- **別家**：Chromium 的畫面、WebGL 用 ANGLE 的同一個。Firefox 的 WebGL 用 ANGLE 自己開的，解影片的可以和畫視窗的共用（`DeviceManagerDx::CreateDecoderDevice`）。

## 哪些驅動不用

- **ANGLE 的 Vulkan 後端自己的最低要求是 Vulkan 1.1**（`libANGLE/renderer/vulkan`）。Chromium 用它時要求 1.3，而且驅動要說得出自己是誰（`driverId`），註解寫著比 1.3 舊的「rarely reliable enough」（`gl_switches.cc` 的 `ANGLEVulkanMeetsMinRequirements`）。它在桌面 Linux 上沒有別的 Vulkan 黑名單（Android 的很長）。
- **已知有問題的**：Chromium 的 `software_rendering_list.json` 照顯示卡和驅動的版本關掉 WebGL。Windows 的多半是 2010 年前後的驅動。Linux 的是照 OpenGL 的驅動寫的，對 Vulkan 沒有用。
- **沒有顯示卡時**：Chromium 在 Linux 上預設沒有 WebGL，要 `--enable-unsafe-swiftshader` 才有（在 GPU process 裡把網頁的 shader 編成 CPU 的程式，它說不安全）；Windows 上預設用 WARP（`kAllowD3D11WarpFallback`）。Firefox 每個平台預設都沒有（`webgl.forbid-software`），理由是讓網頁改用 2D canvas 比較好。
- machopo 已經有一份這樣的清單，給硬體解碼用（`viz` 的 `gpu_driver_bug_list`）。
- **macOS 的是空的**：Chromium 在 macOS 上關掉 WebGL 的只有 VMware 的虛擬顯示卡、Intel 的 HD 3000 和 945、NVIDIA 的 FX 5200，和一種用改裝工具硬裝驅動的 AMD FirePro D300。前面幾種沒有 Metal，machopo 要的 macOS 14 也都跑不了；最後一種 Apple 不支援。ANGLE 自己會拒絕太舊的顯示卡，那時就沒有 WebGL。要加的話另外要寫怎麼認出顯示卡：wgpu 在 Metal 上不說廠牌和型號。

## 實測

2026-12-26，Framework 筆電（Radeon 890M，Mesa 的 RADV，Fedora 45）。用兩份 ANGLE 各跑一次，結果一樣：Steam 帶的（2.1.23105，`5d4df51d1d7d`），和自己編的（上面「試編 A」）；程式是 Python 呼叫 EGL、GL 和 GBM，沒有放進 repo；`viz` 的 `webgl` 測試現在做同樣的事。

- **打得開**：Vulkan 後端、沒有視窗（surfaceless）、WebGL 模式的 ES 3 的 context。要的擴充都有：`EGL_EXT_image_dma_buf_import_modifiers`、`EGL_ANDROID_native_fence_sync`、`GL_ANGLE_webgl_compatibility`、`GL_ANGLE_robust_client_memory`。
- **畫進 dmabuf，另一份驅動讀**：GBM 配一塊 256×128 的 RGBA，ANGLE 用 Vulkan 畫兩個顏色、給出一個 sync_file，Mesa 的 GL 等它、讀回來。驅動支援的 8 種排法（modifier，包括壓縮的）全部 32,768 個像素都對。讀的那一份是 Mesa 的 GL；Viz 的 wgpu 讀的結果在「畫好的圖怎麼給 Viz」。
- **GL 後端的同一個測試不算數**：8 種只有第一種過。測試在同一條 thread 上輪流用 ANGLE 和 Mesa 的 GL，而 ANGLE 的 GL 後端底下也是 Mesa 的 GL，它記著的「現在是哪個 context」因此不對【推論】。
- **lavapipe**：兩份都開得起來，但是沒有 `EGL_ANDROID_native_fence_sync`；畫圖的結果在「畫好的圖怎麼給 Viz」。
- **WebGL 模式裡擴充要先要**：`GL_OES_EGL_image` 沒有先用 `glRequestExtensionANGLE` 要，匯入時是 `GL_INVALID_OPERATION`。

## 份量

- WebGL 1 有約 140 個函式，2 再加約 130 個，另外約 40 個擴充。Servo 的 WebGL 1 有 162 個 method，126 個不超過 15 行。
- WebKit 把指令送到 GPU process 的兩端，約 3,300 行由腳本（`Tools/Scripts/generate-gpup-webgl`）產生，手寫的約 1,300 行。

這些是第二份的事，記在這裡是因為它們是分成兩份的理由。

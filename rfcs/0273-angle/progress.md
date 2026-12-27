# RFC 0273 的進度：ANGLE，和它畫的圖怎麼給 Viz

開始日期：2026-12-26

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a. fork 的腳本，Linux 編得出來 | ✅ | 2026-12-26 |
| 1b. fork 的 CI，三個平台都編得出來、畫得對，和 V8 沒有同名 | ✅ | 2026-12-27 |
| 1c. 第一個 release | ✅ | 2026-12-27 |
| 2. crate | ✅ | 2026-12-27 |
| 3a. `gl_angle`：畫進別人配的 dmabuf，給「畫好了」的記號，指定顯示卡 | ✅ | 2026-12-27 |
| 3b. `viz_platform`：配兩邊都用的圖，Viz 等記號、還回去 | ✅ | 2026-12-27 |
| 3c. WebGL 的 thread，GPU process 啟動時打開 ANGLE | ✅ | 2026-12-27 |
| 3d. Viz 不複製就畫，在 sandbox 裡 | ✅ | 2026-12-27 |
| 3e. 啟動的代價，文件，整段的檢查 | ✅ | 2026-12-27 |
| 4. macOS | ✅ | 2026-12-27 |
| 5. Windows | ✅ | 2026-12-27 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 從一份全新的 clone 編得出來，不用裝 `depot_tools` | fork 的 `python machopo/build.py` |
| 編好的函式庫連結進 Rust 的程式，在兩條 thread 上各畫一個三角形，每個像素都對；WebGL 的規則是開著的（拿程式的記憶體當頂點會被拒絕） | 同一支腳本最後跑的 `machopo/smoke.rs` |
| EGL、OpenGL ES 的函式以外，沒有一個名字沒加前綴 | 同一支腳本，有漏的就停 |
| 從 release 下載、驗證、連結，在畫面外畫得出三角形 | `cargo test -p gl_angle`，不設 `MANGLE_DIR` |
| 同時拿兩個 context、丟掉正在用的、拿到別的 thread：編譯不過 | `cargo test -p gl_angle` 的文件測試 |
| ANGLE 畫的，Viz 不複製就顯示，每個像素都對（Linux 上每種排法，macOS，Windows） | `cargo test -p viz webgl`；CI 走的那條（Linux 的 lavapipe）加 `MACHOPO_GPU_ADAPTER=cpu`，Windows 上那是 WARP |
| Viz 的 GPU 等 ANGLE 的記號（macOS、Windows）；新的圖是透明的（macOS；Windows 的在 `gl_angle`） | `cargo test -p viz_platform --lib shared_texture`、`cargo test -p gl_angle --test it d3d11` |
| 在 GPU process 的 sandbox 裡建 context、編 shader、畫、顯示（Linux、macOS；macOS 上連打開 ANGLE 也在裡面） | `cargo test -p shell --test it webgl::` |
| 同上，Windows：先開好 device，進 sandbox 之後才打開 ANGLE | `cargo test -p shell --test webgl_sandbox_windows`（顯示卡和 WARP 各一次） |
| 打開驅動時當掉的，下一個 GPU process 不開；已經在跑、第一次用到才打開的也是 | `cargo test -p browser --lib gpu_host::` |
| 每天的 CI 說得出 ANGLE 舊了 | `python3 scripts/ci_angle_test.py`；對真的伺服器跑 `python3 scripts/ci.py angle --check` |

## 之後的段落開始時要知道的

第二份 RFC：

- Windows 上，WebGL 預設打開之前，改成和解影片的共用 D3D11 的 device，用真的影片確認不會頓，並重量啟動的時間（決定第 16 條）。
- GPU 重置之後 ANGLE 的 context 全部失效，`Display` 在 sandbox 裡又開不回來，所以要結束 GPU process、換一個新的（Chromium 也是）。
- 圖是上下顛倒的，由畫它的 quad 翻過來（`details.md` 的「畫好的圖怎麼給 Viz」）。
- `--webgl` 的預設改成 `gpu`；測 WebGL 的 thread 卡住時 watchdog 會發現。

## 做過的檢查

### 1a（2026-12-26，Linux，Radeon 890M）

- fork 在 `../third_party/mangle`，分支 `machopo`，從 `chromium/8195` 的 `afee95e898` 開始。ANGLE 自己的檔案沒有改。
- **全新的 clone**：抓、編、打包、畫，全部 1 分 32 秒（684 步）。壓縮後 6.1 MB，函式庫 24 MB。
- **畫出來的**：這台的 RADV 和 lavapipe（`VK_DRIVER_FILES` 指過去）都對。
- **和 V8 同名的**：改名之前 3,624 個，之後 0 個（和 machopo 現在連結的 V8 的 118,273 個名字比）；函式庫向外要的名字也沒有一個是 V8 定義的。
- **弄壞腳本，看檢查抓不抓得到**：8 個都抓到。一個名字漏改；EGL 也加了前綴；多留了一批不該留的；某個專案沒有授權；沒開 WebGL 的規則；顏色不對；沒有畫；給 `gn` 一個它沒有的參數。其中「多留了一批」第一次沒抓到：當時的檢查照「要留的」那份清單比，清單本身寬了就看不出來；改成直接查「不是標頭檔宣告的函式，就要有前綴」。

### 1b（2026-12-27，fork 的 CI：`ubuntu-24.04`、`windows-2025`、`macos-26`）

- 三個平台都編得出來，最後的程式都畫得對：Linux 用 lavapipe，Windows 用 WARP，macOS 用 runner 的虛擬 GPU。綁定的函式三個平台一樣，819 個。
- **和 V8 同名的**：三個平台都是 0 個。把 CI 編好的抓下來，和 V8 的 release 比（macOS 的 V8 有 115,436 個名字，Windows 的 156,971 個）。
- **找到的錯，都在我們的腳本和測試裡**：
  - 「WebGL 模式拒絕程式的記憶體」這項測試，之前會過是碰巧：傳進去的位址沒有對齊，被另一條規則擋下。改用對齊的位址，並關掉 `EGL_CONTEXT_CLIENT_ARRAYS_ENABLED_ANGLE`；兩個設定各自拿掉都會失敗。
  - Windows 上改名漏了寫在連結器指示裡的名字，連結時少一個函式（`details.md` 的「和 V8 撞名」）。現在指示裡出現沒列進來的名字，腳本就停；從清單各拿掉一個，都抓得到。
- **排不到機器**：GitHub 的 macOS runner 這天三次等滿 15 分鐘被取消，只重跑那一個就好，其他平台編好的會留著。

### 1c（2026-12-27）

- `machopo-v8195-1`：三個平台的壓縮檔 6.06 MB（Linux）、4.10 MB（macOS）、8.03 MB（Windows），連同 `SHA256SUMS`。fork 的 `machopo` 分支在 ANGLE 的 `afee95e898` 上只有一個 commit。

### 2（2026-12-27，Linux，Radeon 890M）

- **下載和驗證搬成自己的 crate（`prebuilt`）**：和 `media_ffmpeg` 的是同一段，兩份一樣的程式遲早只改到一份。`media_ffmpeg` 改用它，測試跟著搬。`ci.py` 的 `ffmpeg` 和 `angle` 也共用換 release 的那一段。
- **`gl_angle`**：單元測試 2 個、整合測試 18 個、編譯不過的 5 個，從 release 下載的那一份在 RADV 和 lavapipe 上都過。`prebuilt` 6 個、`media_ffmpeg` 77 個照樣過。
- **讀過緩衝區結尾的畫圖不是錯誤**：原本的測試以為 ANGLE 會拒絕。開了 robust access、驅動也做得到時，ANGLE 交給驅動，讀到 0 或同一個緩衝區裡的數字，WebGL 准這樣，Chromium 和 Firefox 也是。測試改成看不看得到別的 context 放的數字。
- **弄壞程式**：
  - `gl_angle` 和 `prebuilt` 的 44 個都抓到：context 的每一個屬性、放掉 context 的兩步、交給 ANGLE 的每一個長度、三個型別不能換 thread、雜湊的兩次比對。第一輪是 46 個，漏了四個：兩個是 EGL 說失敗時沒有人看（補了測試）；一個是「只要那一版、不要更新的」這個屬性，開不開都一樣，因為 WebGL 模式本來就不換版本，拿掉了；一個是改法本身沒有改變行為（只換了參數的名字），不算。
  - `ci.py angle` 的 16 個都抓到。
- **不穩定的測試，找到原因修好了**：`ci_angle_test.py` 在機器忙的時候失敗（12 個同時跑，約七成）。它把 `time.sleep` 換掉來數重試了幾次，而 `subprocess` 有時限地等 `git` 結束時也用同一個 `time.sleep`，被一起數進去。`ci_ffmpeg_test.py` 有同樣的寫法。改成 `ci.py` 重試前的等待有自己的名字，測試只換那一個；兩份在同樣的情況下各 160 輪都過。
- **`ci.py angle --check` 對真的伺服器**：4.6 秒，沒有落後。
- **整個 workspace**：`cargo test --workspace` 10,605 個過、13 個平常不跑；clippy 和 `cargo fmt --check` 過。
- **還沒在 Windows 和 macOS 上跑過 `gl_angle` 的測試**：和第 4、5 段一起。

### 3a（2026-12-27，Linux，Radeon 890M）

- `gl_angle`：單元測試 5 個、整合測試 20 個、編譯不過的 5 個，在 RADV 和 lavapipe 上都過。真的畫進 dmabuf、指定顯示卡，要有人配記憶體，在 3d 測。
- **sync 的擴充不用要**：`GL_OES_EGL_image` 要先跟 ANGLE 要；`GL_OES_EGL_sync` 一直開著，去要反而留下一個錯誤（測試抓到的）。
- **弄壞程式**：30 個，抓到 24 個（一個是補了測試才抓到：每次給記號都留下一個沒關的檔案）。其餘 6 個：
  - 畫完沒有 `glFlush`：抓不到，因為 ANGLE 建記號時已經送出；EGL 的規格要呼叫者自己送，留著。
  - 沒有要 `GL_OES_EGL_image`、沒有記號時沒有等（只有 lavapipe 走這條）：3d 真的畫進去時才看得到，那時再試一次。
  - 毀掉 EGLImage、記號建好了卻拿不到檔案時的等待、第 31 個位元是 1 的 modifier 沒有濾掉：這兩個驅動上都看不到，靠審查。

### 3b（2026-12-27，Linux，Radeon 890M）

- `viz_platform`：67 個測試過，RADV 和 lavapipe 都跑。視窗的 dmabuf 用的 Vulkan 搬到 `linux/vulkan.rs`，和共用的圖一起用；視窗的行為沒有改。
- **Viz 真的有等**：`details.md` 說「故意畫得慢」在這張卡上抓不到忘了等，因為同一條 queue 的工作照順序做。改成讓對方的工作在另一條只算不畫的 queue 上（約 165 ms），兩邊同時進行：不等的話 Viz 1.6 ms 就做完，等的話一定在它之後。這項測試要自己一個 process：同一個 process 裡別的測試放掉顯示記憶體時，核心會讓之後的工作等之前的全部做完，忘了等也看不出來。
- **驅動不收對方的檔案時**：RADV 只收 sync_file，拿別的給它就在 CPU 上等；lavapipe 收得下，自己等。
- **弄壞程式**：22 個，抓到 17 個（第一輪漏了 10 個，補了測試）。其餘 5 個：
  - 換手的兩個方向弄反、紅藍對調：3d 真的畫進去時才看得到，那時再試一次。
  - semaphore 沒有說要匯出、沒有銷毀：RADV 不說也給匯出，沒有銷毀只是多佔一點記憶體，靠審查。

### 3c（2026-12-27，Linux，Radeon 890M）

- **只有 `--webgl` 時才打開**（`off`、`gpu`、`any`，預設 `off`）：第二份做完之前網頁用不到，先打開只是讓每個人多付約 30 ms 和 3 MiB（`details.md`）。第二份把預設改成 `gpu`。
- **Viz 的 device 能匯出 sync_file 的就都匯出**，不再只有 Wayland 的視窗要：不然沒有視窗時（測試）和別的驅動共用不了圖。
- **測試**：`viz` 在 RADV 和 lavapipe 上各 323 個過、8 個略過；`browser` 的單元測試 384 個、整合測試 502 個，`protocol`、`shell` 的單元測試和 `gpu_sandbox` 都過。
  - ANGLE 在進 sandbox 之前打開，重開的 GPU process 也是（`browser` 的 `webgl_is_open_before_the_sandbox`）。
  - 一整個 `machopo` 帶 `--webgl=any`：開得起來，還截得到畫面（`shell` 的 `webgl`）。
- `test.py browser fuzz`：五支各 2 分鐘，沒有找到東西。
- **弄壞程式**：33 個，抓到 31 個（第一輪漏了 5 個，補了 3 個的測試）。其餘 2 個：
  - `off` 時不先離開：等價，後面看驅動時一樣不收，只差一行 log。
  - 不先問 Viz 的 device 共用得了圖嗎：這台的兩個驅動都可以，靠審查。
- WebGL 的 thread 卡住時 watchdog 會發現：要有東西卡住它才測得到，第二份再測。
- **不穩定的測試，原因還沒找到**：`browser` 的 `audio_element::what_an_element_plays_is_heard_to_its_end` 失敗過一次，聽到 11,105 個 sample（下限 11,500，少約 8 ms），當時同時跑著 7 個 cargo。之後沒有重現：單獨 121 次、另外 48 個空轉的程式佔著 CPU 時 99 次、整套 4 次。這一步沒有動到聲音。

### 3d（2026-12-27，Linux，Radeon 890M）

- **ANGLE 畫、Viz 不複製就顯示**，每個像素都對：RADV 的 8 種排法、lavapipe 的 1 種；來回 12 次，畫一張時另一張照樣顯示。重複跑 836 次沒有失敗。
- **在真的 sandbox 裡也對**（`shell` 的 `webgl_is_drawn_and_shown_in_the_sandbox`）：兩邊的驅動先打開，進 sandbox 之後才建 context、編 shader、配記憶體、畫。
- **新的圖是透明的**：改成 `gl_angle` 匯入時就清（`create_texture_in`），不是叫匯入的人記得清。不清的話，網頁什麼都沒畫時，Viz 顯示的是那塊記憶體原本的內容，兩種驅動上都看得到。
- **GPU 換掉時**，還在 Viz 手上的圖回不來，ANGLE 那邊的 texture 由下一次要圖時刪掉。
- **弄壞程式**：19 個，抓到 15 個，包括 3a 留下的 2 個（沒有要 `GL_OES_EGL_image`、沒有記號時沒有等）。其餘 4 個，原因在 `docs/test-gaps.md`：
  - 記號沒有交給 Viz；換手的兩個方向弄反（3b 留下的 2 個）：這張卡上看不出來，靠審查。
  - 紅藍對調（3b 留下的）：畫出來的一樣，因為 Viz 照自己說的格式讀；Vulkan 的 validation layer 會說。
- **Vulkan 的 validation layer**（1.4.363，連同 synchronization，`viz` 和 `viz_platform` 的這些測試）。wgpu 會接走它的訊息，要設 `VK_KHRONOS_VALIDATION_DEBUG_ACTION=VK_DBG_LAYER_ACTION_LOG_MSG` 才看得到。說了這些，都不影響畫面：
  - 我們的：配 linear 的圖時 `VkSubresourceLayout::size` 要填 0，填了實際的大小（`viz_platform` 的 `create_linear_image`；Wayland 視窗的 buffer 在畫的和 compositor 用的不是同一張顯示卡時也用它）。Mesa 不看它；不收的驅動會退回自己的排法，一行就不一定對齊 256 bytes。2026-12-27 改成 0（`linear_layout`，有單元測試，放回原本的值會失敗）：同一批測試在兩種驅動上都不再有這條訊息，視窗的測試在顯示卡和 lavapipe 上都過。
  - ANGLE 的：在 Linux 上把圖交給別的驅動時用了 `VK_QUEUE_FAMILY_FOREIGN_EXT`，但只有在 Android 上才打開 `VK_EXT_queue_family_foreign`；要了 `VK_KHR_incremental_present`，沒有要它相依的 `VK_KHR_swapchain`。
  - wgpu 的 shader（naga）的一種寫法；測試裡故意做得慢的工作沒有同步、沒有收拾。

### 3e（2026-12-27，Linux，Radeon 890M）

**啟動的代價**：release、headless、自己的 GPU process，從執行到截到第一個畫面；三種輪流跑，各 12 次，寫中位數（最小到最大）。記憶體是 GPU process 的。

| | 時間 | `Private_Dirty` | Pss | thread |
| --- | --- | --- | --- | --- |
| 這份 RFC 之前（`87538cdb`） | 107 ms（97 到 116） | 40.4 MiB | 99.7 MiB | 18 |
| 現在，預設（`--webgl=off`） | 104 ms（99 到 111） | 40.7 MiB | 100.6 MiB | 18 或 19 |
| 現在，`--webgl=gpu` | 144 ms（136 到 156） | 41.7 MiB | 103.1 MiB | 23 |

- **沒有打開它的人**：時間分不出差別，多的 0.3 MiB 和執行檔裡可寫的資料多出來的一樣多（`.data` 和 `.data.rel.ro`，0.28 MiB）。
- **打開它**：第一個畫面晚約 40 ms，因為 GPU process 等它開好才進 sandbox、才開始畫。
- 執行檔去掉符號後大 4.0 MiB（166.0 到 170.1），壓縮後大 1.3 MiB（44.8 到 46.1，zstd -19）。

**整段的檢查**：`cargo test --workspace` 10,627 個過、0 個失敗、14 個平常不跑；`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` 都過；`ci.py angle --check` 沒有落後。3e 沒有改程式。

**CI 上第一次跑**（2026-12-27，`d7fabd16`）：WebGL 的 11 個測試失敗，其他都過。之前只在這台上跑過 lavapipe，就寫了「CI 測得到」。

- **原因**：lavapipe 要打得開 `/dev/udmabuf` 才有 dmabuf、modifier 和 sync_file 的擴充；它屬於 `kvm` 群組，登入桌面的使用者有權限，CI 的 runner 沒有。
- **怎麼確認的**：把 Ubuntu 24.04 的 Mesa 25.2.8（CI 用的）和 26.04 的 26.2.4 抓到這台跑，打得開時 `viz`、`browser` 的 `gpu_process`、`shell` 的 `gpu_` 和 `webgl` 全過，打不開時失敗的和 CI 說的一樣。所以和 Mesa 的版本無關。
- **修正**：CI 準備環境時打開它的權限（`.github/actions/setup`）。不改成打不開就跳過：CI 會永遠沒測到 WebGL，也沒有人知道。
- **順便**：`gl_angle` 的測試在 ANGLE 的 thread 上失敗時，訊息算在開那條 thread 的測試名下，那一個過了就不印，CI 的 log 裡因此看不到原因。現在失敗的測試自己印出訊息和在哪一行。

### 4 開始之前（2026-12-27，macOS，M4）

- `cargo test -p gl_angle`：單元測試 2 個、整合測試 17 個、編譯不過的 5 個都過（dmabuf 的只在 Linux 上）。
- 用小程式試了共用的記憶體、記號、在 sandbox 裡打開，結果在 `details.md` 的「macOS 上的記憶體」和「什麼時候打開 ANGLE」。沒有改程式。

### 4（2026-12-27，macOS 26，M4）

- **做了什麼**：`gl_angle` 收 `MTLTexture`、給 `MTLSharedEvent` 的記號、照 `registryID` 指定顯示卡；`viz_platform` 配 IOSurface、清成透明、讓 Viz 等記號；`viz` 把兩邊接起來，第一次有東西要畫時才打開 ANGLE。Linux 的那一半搬到自己的檔案（`webgl/pictures/linux.rs`、`gl_angle` 的 `image.rs`），內容沒有改。
- **ANGLE 畫、Viz 不複製就顯示**，每個像素都對，WebGL 1 和 2 都是；一張在畫時另一張照樣顯示，來回 12 次。
- **在真的 sandbox 裡也對**（`shell` 的 `webgl_is_drawn_and_shown_in_the_sandbox`）：先進 sandbox，之後才開 Viz 的 device 和 ANGLE、編 shader、畫。
- **Viz 真的有等**：記號由測試自己給，還沒給之前 Viz 的 queue 上什麼都做不完。記號一直不來時，5.0 秒後放行，之後的工作照樣做。
- **打不開時**：排著隊的工作要丟掉。crossbeam 的 channel 在沒有人收之後照樣留著裡面的東西，網頁交來的就一直佔著記憶體，所以改用標準函式庫的（會丟掉）。
- **一個測試原本靠 Linux 才會過**：`a_picture_that_the_gpu_is_to_read_yet_isnt_drawn_to` 看的是「Viz 送出的還沒做完」，在 Linux 上把圖還回去本身就要送一次，macOS 上不用。改成測試自己先送一次。**在 Linux 上這會卡住**（第 5 段時從 CI 發現的）：按住的 queue 只收得下一次，Mesa 讓第二次的 `vkQueueSubmit` 等前一次做完，而放開 queue 的就是在等的那條 thread。CI 上 `viz` 的 4 個測試（一個卡住，三個等它放開顯示卡的鎖）等到 2 小時的上限。改成 Linux 上不多送那一次，和第 3 段時一樣。
- **弄壞程式**：47 個，抓到 46 個（第一輪漏了 7 個，補了 6 個的測試：忘了放掉的兩個、不用等時也等、沒有的 plane、一啟動就打開、還沒開好就說開好了）。漏的一個是 ANGLE 說收不下時沒有看：macOS 上要有第二張顯示卡才會發生，同一段程式在 Linux 的 `dmabuf` 測試裡測得到。
- **Linux 的程式在這台編不了**，只檢查了型別（把平台的條件對調，`viz_platform` 的 Linux 那一半用替身）。要在 Linux 或 CI 上跑過才算數。
- **沒有試過**：Intel 的 Mac、有兩張顯示卡的、GPU 重置（`docs/test-gaps.md`）。
- **整段的檢查**：`cargo test --workspace` 10,604 個過、0 個失敗、12 個平常不跑；`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` 都過。新的測試重複跑沒有失敗：`viz` 的 `webgl` 和 `gl_angle` 的 `metal` 各 321 次，`viz_platform` 的 `shared_texture` 94 次。

### 5（2026-12-27，Windows 11，RX 7900 XTX 和 WARP）

- **做了什麼**：`viz_platform` 在 Viz 的顯示卡上開 D3D11 的 device，在上面配共用的圖和 fence，Viz 的 D3D12 打開它們、等 fence；`gl_angle` 用給它的 device 畫，匯入 `ID3D11Texture2D`、設 `ID3D11Fence`；`viz` 接起來，`CrGpuMain` 開 device、WebGL 的 thread 打開 ANGLE。
- **ANGLE 畫、Viz 不複製就顯示**，每個像素都對，WebGL 1 和 2 都是，顯示卡和 WARP 都是；來回 12 次。
- **在真的 sandbox 裡也對**（`shell` 的 `webgl_sandbox_windows`，GPU process 自己的 policy）：兩邊的 device 先開好，降權之後才編 shader、配圖、畫。自己一個執行檔，因為 token 要由 process 的第一條 thread 先交出去，libtest 的那一條做不到。Linux 和 macOS 的那個測試沒有改做法，畫圖的部分搬成共用的檔案。
- **失敗的那個測試改好了**（`a_draw_beyond_the_buffers_end_sees_nothing_of_anothers`）：第一個頂點的位移超過 32 位元時，D3D11 的後端回報錯誤，ANGLE 故意讓那個 context 失效；別的 context 照樣能畫，建得了新的。測試改成 Windows 上准許這樣，並且最後看別的還畫得對。
- **圖放掉之後，D3D11 要到下一次 `Flush` 才在背景還記憶體**：數 handle 的測試一開始每張多一個，查了不是漏掉的。平常 ANGLE 每張圖都 `Flush`。
- **整套測試找到的錯**：圖在 Viz 還等著它時被丟掉，原本把 fence 永遠留著（queue 不保證會留）。fence 留著整個 D3D12 的 device，而壞掉的 device 有人拿著時 Windows 不給新的，所以沒有 sandbox 的 GPU process 在 device 壞掉之後，Viz 只剩 CPU 可以畫（在 sandbox 裡的是整個 process 換掉，不受影響）。`viz` 的 `a_driver_that_loses_the_device_is_given_nothing_more` 和 WebGL 的測試一起跑時 12 次失敗 5 次。改成等 queue 過了那個等待就放，25 次都過。
- **弄壞程式**：53 個，第一輪抓到 40 個；fence 那一段改寫之後另外 5 個，都抓到。53 個裡，補了 3 個測試（沒有設 fence 時有沒有等、handle 有沒有關、device 的 feature level）之後多抓到 4 個；1 個是多餘的檢查，拿掉了（能畫的 texture 只有一種 usage）。其餘 8 個：
  - 等價的 4 個：沒有檢查 ANGLE 給的 EGLDevice 是不是 null（下一步也是錯誤）；沒有先看能不能畫（清的時候就是錯誤）；別的 device 的 fence（Direct3D 自己拒絕）；共用的權限只要讀（D3D12 只拿來讀，照 Chromium 兩個都要）。
  - 這台看不出來的 4 個，在 `docs/test-gaps.md`：給 fence 之後沒有 `Flush`；沒有先載入編譯器；清單上的顯示卡也開；「正在開」說得比開 device 晚。
- **整套的檢查**：`cargo test --workspace` 跑了兩輪，各 10,599 個通過、5 個跳過、1 個失敗，兩個失敗的都找到原因、改好了：第一輪是上面的 fence；第二輪是 `shell` 的 `hot_paths::a_large_message_to_another_sites_frame`，和 WebGL 無關，是測試的競爭：電腦很忙時，頁面拖到第一次來回之後才送 iframe 的大小，Browser 在 mark 之後才處理，就多數了。把那個順序做出來，原本的寫法 4 次都失敗；mark 之前多來回一次（排在大小的後面），4 次都過。clippy、fmt 和 `sanity.py` 的八項都過。
- **沒有跑的測試**：用顯示卡解影片、開它的解碼器的（`viz` 的 `by_the_gpu` 和 `decoders_are_made_at_once`，`shell` 的 `accelerated_video`）：這一段沒有動到解碼，在這台上要另外安排才跑。
- **重複跑**：新的測試 `gl_angle` 30 次、`viz_platform` 8 次、`viz` 20 次、sandbox 裡的 10 次，都過。
- **Linux 和 macOS**：動到的程式（`gl_angle`、`viz_platform`、`viz`，連同測試）檢查了型別，沒有在那兩個平台上跑。
- **沒有試過**：別家的顯示卡、有兩張顯示卡的、GPU 重置。

**啟動的代價**：release、headless、自己的 GPU process，從執行到截到第一個畫面；兩種輪流跑，各 15 次，寫中位數（最小到最大）。記憶體是 GPU process 的。

| | 時間 | private bytes | working set |
| --- | --- | --- | --- |
| 預設（`--webgl=off`） | 219 ms（209 到 234） | 366 MiB | 206 MiB |
| `--webgl=gpu` | 269 ms（253 到 302） | 397 MiB | 234 MiB |

- **打開它**：第一個畫面晚約 50 ms，多約 31 MiB，幾乎都是 D3D11 的 device（`details.md` 的「Windows 上由誰打開 device」）。決定第 16 條改成共用之後，有硬體解碼的人就不用多付。
- 沒有和這一段之前的版本比：`off` 時只多了執行檔裡的 ANGLE。

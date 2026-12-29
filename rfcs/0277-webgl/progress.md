# RFC 0277 的進度：網頁上的 WebGL 1 和 2

<!-- 設計理由寫在 README.md，支撐決定的查證和量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-28
完成日期：2026-12-30（Linux：Radeon 890M 和 lavapipe；macOS 26：M4；Windows 11：RX 7900 XTX 和 WARP。最後幾天的改動沒有在 macOS 上跑，見「沒有試的」）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a 指令的表和格式，過直接通道到 WebGL 的 thread，問問題和回答 | 完成 | 2026-12-28 |
| 1b `webgl` 這個 crate 和 JS 的介面：`getContext`、`clear`、shader、緩衝區、一個三角形、`getError` | 完成 | 2026-12-28 |
| 1c canvas 自己一層，圖在 Viz 裡上下翻過來，頁面的 frame 等它 | 完成 | 2026-12-28 |
| 1d 量：一批多大、在路上的上限、問一次要多久；照數字決定 | 完成 | 2026-12-28 |
| 1e fuzz、文件，整段的檢查 | 完成 | 2026-12-28 |
| 2a 畫圖的設定（混色、深度、stencil、裁切……），畫布的深度、stencil 和 MSAA，`getParameter`；Khronos 測試的跑法 | 完成 | 2026-12-28 |
| 2b shader 的 uniform 和 attribute，`drawElements` | 完成 | 2026-12-28 |
| 2c texture、framebuffer、renderbuffer，`readPixels` | 完成 | 2026-12-28 |
| 2d 圖片、canvas、影片當 texture；`toDataURL`、`drawImage` 讀 WebGL 的 canvas | 完成 | 2026-12-28 |
| 2e 擴充，壓縮的 texture | 完成 | 2026-12-28 |
| 2f context 不見和回來的事件，`WEBGL_lose_context` | 完成 | 2026-12-28 |
| 2g Khronos 的 WebGL 1 測試，沒過的修好或說明 | 完成 | 2026-12-28 |
| 2h fuzz、文件，整段的檢查 | 完成 | 2026-12-28 |
| 3a `getContext("webgl2")`：和 WebGL 1 共用的成員，GLSL ES 3.00 的 shader、新的 uniform 和 attribute，一次畫很多個、vertex array、畫到好幾張 | 完成 | 2026-12-29 |
| 3b 緩衝區：新的綁定點、互相複製、讀回來，uniform block | 完成 | 2026-12-29 |
| 3c 3D 和陣列的 texture、`texStorage`、sampler，從緩衝區上傳和讀到緩衝區；framebuffer 分成讀和畫的、`blitFramebuffer`、MSAA 的 renderbuffer | 完成 | 2026-12-29 |
| 3d query、sync、transform feedback | 完成 | 2026-12-29 |
| 3e WebGL 2 的擴充 | 完成 | 2026-12-29 |
| 3f 畫布和 texture 的 `display-p3` | 完成 | 2026-12-29 |
| 3g Khronos 的 WebGL 2 測試，沒過的修好或說明 | 完成 | 2026-12-29 |
| 3h fuzz、文件，整段的檢查 | 完成 | 2026-12-29 |
| 4a `OffscreenCanvas` 的 context，在 main thread 和 worker 裡：畫、讀回來、`transferToImageBitmap()`、數量的上限、不見和回來 | 完成 | 2026-12-29 |
| 4b worker 畫的圖到畫面上，main thread 讀得到 | 完成 | 2026-12-29 |
| 4c Khronos 和 WPT 的 `OffscreenCanvas` 測試，沒過的修好或說明 | 完成 | 2026-12-29 |
| 4d fuzz、文件，整段的檢查 | 完成 | 2026-12-29 |
| 5a SVG 檔的 `<img>` 畫進 2D 和 WebGL 的 canvas | 完成 | 2026-12-29 |
| 5b GPU 記憶體的上限 | 完成 | 2026-12-29 |
| 5c 一直弄壞 GPU 的網站不給 WebGL | 完成 | 2026-12-29 |
| 5d 影片在 GPU 上直接變成 texture | 完成 | 2026-12-29 |
| 5e 量效能：看不到的 canvas 變慢、上傳少複製一次、啟動 | 完成 | 2026-12-29 |
| 5f Windows 和解影片的共用 device；Khronos 的整套在 Windows 和 macOS 上 | 完成 | 2026-12-30 |
| 5g 預設打開：WPT 的清單、情境、`about:demo`、文件，整段的檢查 | 完成 | 2026-12-29 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 指令 | 寫成位元組再讀回來一樣；不是指令的位元組之後都不讀 | `cargo test -p protocol webgl` |
| | 網頁呼叫的變成對的指令，參數照 WebIDL 轉換；別種的物件是 `TypeError`；綁著的物件 GC 收不走，放掉的會刪掉 | `cargo test -p dom_js --test it webgl::`；`cargo test -p webgl` |
| | GPU process 由 ANGLE 照順序做，問了有回答；一個 context 的錯只有它聽得到；送很多時，別的 context 不用等它全部做完 | `cargo test -p browser --test it webgl::`（兩側都是真的程式，中間是真的通道）；`cargo test -p viz --lib webgl` |
| | 在路上的有上限，滿了網頁就等 | 同上；`cargo test -p renderer --lib webgl::` |
| 規範 | Khronos 的測試，兩個版本 | `python3 scripts/test.py webgl`；和 `scripts/webgl/expected.txt` 一樣 |
| | 介面的形狀、`texImage2D` 的來源 | `python3 scripts/test.py wpt webgl` |
| | 網頁要了擴充才用得到它帶來的東西；這台沒有的不說有 | `cargo test -p gl_angle --test it extensions::`；`cargo test -p viz --lib webgl::extensions`；`cargo test -p webgl`；`cargo test -p dom_js --test it webgl::extensions` |
| 畫面 | 不上下顛倒、位置和大小對，`alpha`、`premultipliedAlpha`、`preserveDrawingBuffer`、`display-p3` 對；和 DOM 的改變在同一個 frame | `cargo test -p shell --test it webgl::`；`cargo test -p viz --lib webgl` |
| | 圖還沒畫好時只有那個網頁的 frame 等，別的網頁和瀏覽器的介面照常；畫不出來了就不等 | `cargo test -p viz --lib a_page_waits_for_what_webgl_draws_and_no_other_does`，和 `surface_aggregator`、`begin_frame_source`、`webgl_images` 的測試 |
| | canvas 是自己一層，只有畫過才變，看不到時不送、一直畫時會慢下來 | `cargo test -p compositor`；`cargo test -p paint --test it layerize::`；`cargo test -p renderer --lib webgl`；`shell` 的 `what_is_drawn_on_no_page_is_done` |
| | 兩個網站各有頁面的、worker 的、iframe 的 canvas：看得到的會動，背景的不畫，切回來接著畫；`about:demo` 換掉 GPU process 之後接著畫 | `python3 scripts/test.py scenarios webgl`（加 `--window` 是真的視窗） |
| worker | 畫的在頁面的 `<canvas>` 上，main thread 忙著時照樣動，網頁讀得到；worker 結束時最後一張還在；GPU 忙不過來時少畫 | `cargo test -p shell --test it webgl::`；`cargo test -p viz --lib webgl`；`cargo test -p dom_js --test it webgl::offscreen` |
| 影片 | 變成 texture 時每一格的顏色對，轉過的、上下顛倒的也是；script 拿到的是這個 frame 看得到的那一張 | `cargo test -p viz --lib webgl::videos`；`shell` 的 `a_texture_has_a_videos_picture`、`script_has_the_picture_that_is_seen_when_viz_says` |
| context 不見 | GPU process 換掉、Viz 換 device、開太多個、網頁自己叫的：網頁聽得到，攔下來的話之後拿得到新的 | `cargo test -p webgl loss`；`cargo test -p dom_js --test it webgl::loss`；`cargo test -p viz --lib webgl::contexts`；`shell` 的 `webgl::a_page_draws_again` |
| 不可信的輸入 | 被接管的 renderer 送的不會讓 GPU process panic，不該有的是壞訊息 | `cargo test -p browser --test it renderer_to_gpu_fuzz::`；`python3 scripts/test.py browser fuzz` |
| | 照任何順序、用任何數字呼叫，自己的 context 不會不見，旁邊那一頁的圖不變、也沒有錯誤 | `cargo test -p viz --lib webgl::any_commands`；`MACHOPO_TEST_SEED=<頁>` 跑別的 60 頁 |
| | GPU 記憶體超過上限的那一次是 `OUT_OF_MEMORY`，之前有的都還在 | `cargo test -p viz --lib webgl::memory` |
| | 一直弄壞 GPU 的網站沒有 WebGL，別的網站照常；過 2 分鐘或使用者自己去時再給 | `cargo test -p browser webgl_blocks`；`cargo test -p shell --test it webgl::` |
| | 編 shader 太久時 watchdog 換掉 GPU process，網頁再畫得出來 | `shell` 的 `a_page_that_keeps_the_gpu_busy_is_ended_by_the_watchdog` |

## 做過的檢查

2026-12-28 到 12-30。Linux 是筆電（Radeon 890M，Mesa 的 RADV，也用 lavapipe 跑），macOS 是 M4 的 MacBook Air（macOS 26.7.3），Windows 是 Windows 11（RX 7900 XTX，也用 WARP 跑）。

**測試**

| 平台 | 跑了什麼 | 結果 |
| --- | --- | --- |
| Linux，第 5 段做完、有 RFC 0279 的 `main` | `cargo test --workspace` | 11,382 個全部通過 |
| macOS，修好那裡找到的之後 | 同上 | 只有兩個不過，都和這份無關（下面的「不穩定的測試」） |
| Windows，接到最新的 `main` 之後，最後的程式 | 同上，略過用顯示卡解影片的 | 11,658 個通過、0 個失敗 |
| Linux 的 CI（Ubuntu 24.04，lavapipe），接到最新的 `main` 之前 | 同上，加上 lint 的全部 | 11,388 個通過、0 個失敗、13 個跳過 |
| 三個平台，各在自己那一段 | clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` | 都過 |
| Linux 和 macOS 的型別，在 Windows 上查的（`gl_angle`、`viz_platform`、`viz`，連測試），最後的程式 | `cargo clippy --target` | 沒有錯誤 |

- **情境**：沒有視窗的 173 個，真視窗的 129 個（Wayland），都過；macOS 和 Windows 上跑了 `webgl`、`demo-webgl` 兩種，看過截圖。
- **process 邊界**：84 個情境和 20 個新的隨機種子，第 1 到第 5 段做完時各跑一次，都和預期一樣。
- **WPT**：Linux 上 `webgl/`、`html/canvas/`、`<canvas>` 和 `<video>` 的目錄都和預期一樣；接到最新的 `main` 之後，Windows 上再跑 `webgl/` 和三個 canvas 的目錄，也是。`webgl/` 沒過的只有不做的（`label`、`drawingBufferFormat`、`drawingBufferStorage()`，和 Chromium 也關著的 `drawingBufferToneMapping()`），和測試自己重複的成員。`paint-timing/first-contentful-canvas-webgl2` 沒有加：它要 Paint Timing。
- **fuzz**：每一段做完各跑五個 fuzzer 5 分鐘，沒有找到問題；`renderer_to_gpu` 一共約 150 萬次。
- **隨機的 WebGL 指令**（`webgl::any_commands`）：顯示卡上約 15 萬頁、lavapipe 上約 12 萬頁，macOS 4,740 頁，Windows 4,800 頁。找到的在下面。

**Khronos 的測試**（過幾頁；Chrome 160 在同一台）

| | WebGL 1（971 頁） | WebGL 2（2,865 頁） |
| --- | --- | --- |
| Linux，Radeon | 968 | 2,860 |
| macOS | 969 | 2,861 |
| macOS，Chrome | 968 | 2,858 |
| Windows | 968 | 2,855 |
| Windows，Chrome | 967 | 2,850 |

- **Chrome 過而我們沒過的只有兩頁**：`exif-orientation`（80 項，都是 `createImageBitmap` 的 `imageOrientation: "none"`：我們照 WPT 不看 EXIF 的方向，三家現在都看，規範目前沒有 `"none"`）和 `tex-image-10bpc`（要 16 位元的 PNG）。
- 其他沒過的，Chrome 也不過：ANGLE 不讓名字裡有兩個連著的底線、ANGLE 對不能用的 mipmap 範圍說法不同、AMD 的驅動、Direct3D 11 後端的六頁。每一頁的原因在 `scripts/webgl/expected.txt`，看驅動或系統的也標著。
- 反過來 Chrome 沒過而我們過的：`offscreencanvas` 的四頁（worker 裡少了函式）和 `drawingbuffer-storage-test`。
- 接到最新的 `main` 之後，Windows 上兩個版本各重跑一次整套，過的頁數一樣；Linux 和 macOS 上的是 2026-12-29 的。

**擴充**：macOS 上 WebGL 1 有 38 個、WebGL 2 有 36 個，Windows 上 34 個和 31 個，比 Chrome 在同一台上少的都是決定不做的。

**mutation test**：約 2,300 條，第一輪抓到九成多，漏的大多補了測試、再跑都抓到；有幾條因此發現是多餘的檢查，拿掉了。`viz` 和 `gl_angle` 的在顯示卡和 lavapipe 上都跑。剩下的都在 `docs/test-gaps.md`：補不了測試的在「只靠審查」，等價的在「等價、不用處理的 mutation」。

**不穩定的測試**

- `viz` 的 WebGL 測試很多個 process 一起跑時偶爾整批失敗：一個測試已經結束，它的 context 還有話要說，找不到人聽時整條共用的 `WebGL` thread 停掉。改成沒人聽就算了，同樣的跑法 120 次都過。`a_context_keeps_no_picture_that_it_drew` 把 GPU 還沒讀完的圖也算在內，改成每一步等 GPU 做完，160 次都過。
- 和這份無關、改好了的：`shell` 的 `whatever_a_renderer_does_each_picture_comes_once_and_goes_back`，故意送的壞資料可能在 `send()` 回來之前就失敗。機器很忙時 900 次裡約 40 次不過，改好之後 1,500 次都過。
- 和這份無關、還沒有修的：
  - `renderer` 的 `resource_timing::tests::a_loads_times`（macOS，整個 crate 一起跑時 4 次有 3 次不過）：先讀 `Instant` 再讀 `TimeTicks`，兩次之間過了多久就早多久，測試一點誤差都不容許。
  - `shell` 的 `a_gpu_process_has_only_the_listed_part_of_its_browsers_environment`（macOS）：`sunaba` 的 `macos::environment` 用空字串判斷環境變數到哪裡為止，總長度剛好對齊 8 時系統不補空字串。只有測試用到這個函式。
  - `shell` 的 `event_loop::a_parser_parses_on_while_responses_keep_coming`（機器忙時頁面等不到結果，原因還沒找）。

## 找到的問題

我們的程式：

- **canvas 換大小時，`WebGL` 那條 thread 可能把自己鎖死，所有網頁的 WebGL 都停住。** 丟掉舊的圖時會等 GPU，等的時候在同一條 thread 上聽到另一張圖用完了，要放回清單，而清單正被它自己鎖著。改成先放開清單再丟。隨機指令找到的：顯示卡上 100 次卡住 54 次，lavapipe 上 50 次才 2 次，所以另外寫了每次都碰得到的 `a_picture_is_given_back_while_another_goes`。
- **GPU process 自己等自己**（三個平台都是同一段）。顯示卡解的影片變成 texture 之後，要等 GPU 讀完才還給解碼器，留著的是整個 image。網頁和 Viz 都先放手時，wgpu 在 `submit` 裡發現 GPU 讀完了、放掉最後一份，image 又要拿 `submit_lock`，而那個鎖就在這條 thread 手上：視窗不動，30 到 60 秒後 watchdog 換掉 GPU process。只有顯示卡解、頁面上也在放的影片會，CPU 解的測試都看不到。改成留著的是 image 時直接放手（`PictureToRead::drop_once_read`），`a_picture_whose_image_is_gone_goes_back_as_viz_submits` 守著。
- **不在頁面上的 canvas 一直畫時，沒有東西讓 GPU 開始做。** ANGLE 用 Vulkan 時把指令留到交圖、讀像素或 `finish()` 才交給驅動。量的時候留了 2 秒的份量，超過驅動一次能做的時間，核心把筆電的 GPU 重置了一次。改成 task 結束時請 GPU 開始，最多落後 16 個 task。
- **每個 frame 把 60 fps 的影片變成 texture 時一頓一頓**：挑的是「main thread 開始做這個 frame 時加一個間隔」該出現的那一張，那個時刻每次早晚幾 ms。改成 `BeginFrame` 說這個 frame 什麼時候看得到，照它挑（下面的「數字」）。
- **影片變成 sRGB 的 texture 時一直是第一張**（Windows）。ANGLE 的 Direct3D 11 後端在 CPU 上複製，把來源讀一份留著，不知道 Viz 又畫了新的進去。讀過之後再畫新的時，把同一塊記憶體再交給 ANGLE 一次（`gl_angle` 的 `is_drawn_to`）。
- **`KHR_parallel_shader_compile` 讓網頁停住**（macOS）。sandbox 不給問有幾顆 CPU，ANGLE 就一條編 shader 的 thread 都不開，工作卻照排。profile 多放行 `hw.ncpu`，Chromium 的也放行。
- **`bufferData` 說的大小超過 2 GiB 時 context 不見**（Windows），兩次之後整個網站沒有 WebGL。送出去之前就說 `INVALID_OPERATION`，和 Chrome 一樣。
- **交出去的圖，GPU 還沒畫就說畫完了**（macOS、Windows）：等 ANGLE 是直接對平台的 queue 說的，wgpu 不知道。後面多交一個空的給 wgpu。
- **WebGL 1 的 context 一建好就帶著一個錯誤，新的圖也沒有清成透明**（Linux）：要打開 `GL_EXT_texture_storage`，ANGLE 才肯清共用的圖。
- **shared worker 沒有 WebGL**：只跑 shared worker 的 process 沒有通往 GPU process 的通道，因為以前 worker 不畫東西。
- **GPU 重置時可能不記到任何網站**：Browser 先聽到 context 不見、才聽到重置的話，就不知道那時哪些網站有 WebGL。改成先說重置。
- **Khronos 的測試找到的**：`getVertexAttrib` 問浮點數的 attribute 有沒有正規化時一律是 `false`；影片當 texture 時大小用的是 `videoWidth`，像素不是正方形的影片不對；收了 `RGB10_A2UI` 的圖片；同一種錯誤聽到兩次；壓縮的 texture 太大時說錯是哪一種錯誤。
- **GPU 記憶體的帳**（隨機指令和審查找到的）：什麼都不會做的指令也記了帳；平面的 texture 說自己深度是 0 時躲得過上限。都只有惡意的 renderer 送得出來。

別人的程式，我們繞過去的（沒有向上游回報）：

- **lavapipe 畫到記憶體外面**：用 modifier 建的圖，它說要的記憶體只到最後一列，畫的時候一次讀寫 4 列，高度不是 4 的倍數時 GPU process 約每 6 次當掉一次。配記憶體時對這個驅動多留 3 列。
- **ANGLE 在沒有 program 時接著寫一個停住的 transform feedback 會當掉**：renderer 擋，`gl_angle` 再擋一次，因為壞掉的 renderer 可以直接送。
- **第一個頂點的位置放不進 32 位元時 context 不見**（macOS、Windows）：Chrome 也是，寫在 `docs/limitations.md`。
- lavapipe 複製深度和 stencil 其中一個時兩個都複製，25.2 版用 scissor 清多個 sample 的圖時多蓋到左邊半個 pixel：只有測試放寬。

測試：

- **CI 的 lavapipe 上三個測試不過，在開發用的 Linux 上都過**：Linux 的驅動沒有 `KHR_parallel_shader_compile`，測試卻一定要有；4096×4096 的畫布在那裡配不出來（`udmabuf` 一塊最多 64 MiB），watchdog 的測試因此沒有讓 GPU 忙到，改成 2048×2048；上面那半個 pixel。
- **`viz` 的測試看不到錯在哪**：在 ANGLE 的 thread 上發現的錯，印成開那條 thread 的測試的，而那個測試過了。現在印在發現的測試上。
- **`dom_wasm` 的 `a_guest_gets_the_plain_members`** 在加了新的 interface 之後會失敗，改了 `interfaces.rs` 時也要跑 `cargo test -p dom_wasm --test it wit`。

## 數字

都是 release、headless，除非另外說。一批多大、在路上放多少在 `details.md` 的「一批多大、在路上放多少」。

**第一個畫面**（輪流跑的中位數）

| | 沒有 WebGL | 有 WebGL（預設） |
| --- | --- | --- |
| Linux，各 12 次 | 87 ms | 97 ms |
| Windows，各 11 次 | 226 ms，GPU process 396 MiB | 228 ms，396 MiB |

- Linux 上原本差 40 ms，大部分是 Vulkan 的 loader 載入每一家的驅動（Fedora 裝了 13 個），Viz 和 ANGLE 各一次。Browser 啟動 GPU process 時告訴它只載入這台有的，沒有 WebGL 的也快了 14 ms。
- Windows 上和解 H.264 的共用一個 D3D11 的 device，所以沒有多花；各開一個時是 258 ms、428 MiB。兩個功能都關掉是 189 ms、366 MiB。
- macOS 上用到才打開。

**上傳一張 1920×1080**（Linux，網頁的 script 等多久，ms；到 GPU 做完只多 0.01 到 0.1，另外標的除外）

| | machopo | Chrome 160 |
| --- | --- | --- |
| 陣列 | 0.56 | 0.81 |
| 陣列，上下顛倒 | 0.79 | 2.75 |
| `ImageBitmap` | 0.52 | 2.63 |
| `<img>` | 1.53 | 9.19 |
| 2D canvas | 4.46 | 0.02（做完 0.62） |
| `bufferData`，8 MB | 0.92 | 0.60 |

2D canvas 慢，因為我們的由 CPU 畫。

**影片變成 texture**（Linux，script 等的／到 GPU 做完，ms，90 張的中位數）

| 影片 | 在 renderer 裡用 CPU 換 | 現在 | Chrome 160 |
| --- | --- | --- | --- |
| 1080p，顯示卡解碼（VP9） | 9.5／10.6 | 0.00／1.40–1.50 | 0.10／2.20 |
| 4K，顯示卡解碼（VP9） | 22.3／24.9 | 0.00／3.00 | 0.10／4.60 |
| 1080p，CPU 解碼（VP9） | 6.3／7.8 | 0.90–1.00／2.55–3.60 | |
| 4K，CPU 解碼（VP9） | 18.0／20.7 | 2.20／5.40–5.80 | |

**真的影片，每個 frame 變成 texture**（macOS，1080p60 的 H.264，每張畫著自己的號碼）

| | 看到幾張（約 1,195 張裡） | 連著兩個 frame 同一張 |
| --- | --- | --- |
| 照 `BeginFrame` 挑之前，顯示卡解碼 | 868–997 | 198–327 |
| 現在，顯示卡解碼（7 次） | 1,195 六次、1,194 一次 | 0 |
| Chrome 160（2 次） | 1,177、1,195 | 19、1 |

真的視窗裡、網頁同時在忙（從頭播 12 輪，共約 1,643 張）：之前沒看到 58 和 117 張，現在兩次都是 0，Chrome 390。整段播時還是可能跳幾張（`docs/limitations.md`）。

**和解影片的共用 device**（Windows，1080p60 的 H.264 由顯示卡解，真的視窗，各一次；840 張裡沒看到幾張、最久停多久）

| 旁邊在做什麼 | 各自的 device | 共用 |
| --- | --- | --- |
| 沒事 | 1，26 ms | 2，29 ms |
| 同一頁每個 frame 把影片變成 texture | 2，33 ms | 1，27 ms |
| 別的網站一個接一個編 60 行的 shader | 沒有量 | 2，28 ms |
| 同上，120 行 | 沒有量 | 1，沒有停 |
| 同上，220 行 | 1，沒有停 | **14，50 ms** |
| 同上，400 行 | 1，沒有停 | **143，117 ms** |

不停地編大的 shader 時會頓，是共用造成的：驅動編的時候拿著 context 的鎖，解碼器拿一張解好的圖平常 0.1 ms，這時最久等 53 ms（220 行）和 108 ms（400 行），先解好的 4 張撐不過去。120 行以內的撐得過去，和 RFC 0273 的決定 16 估的一樣，所以照那一條繼續共用。這些 iframe 是故意的：不停地編從來沒有編過的 shader，一般的網頁多半在載入時編一次。

**worker 畫得比 GPU 快時**（Linux，shader 一次比一次重，看視窗上的是多久以前畫的）：忙得過來時和頁面自己畫的一樣（16 到 25 ms）；忙不過來時比頁面的新（最重的 205 和 293 ms），GPU process 的 GPU 記憶體也少（303 和 366 MiB）。

**其他的代價**：每次配置 GPU 記憶體多約 0.1 µs（算上限）；沒有交圖的 task，GPU process 每個多約 15 µs（請 GPU 開始）；建一個 context 0.4–0.5 ms，問 Browser 可不可以的那一次在誤差裡。

## 沒有試的

- **最後幾天的改動沒有在 macOS 上跑**：GPU process 自己等自己的修正、CI 的三個測試，和接到最新的 `main`。只在 Windows 上查過型別。
- 真的 GPU 重置，別家的顯示卡，有兩張顯示卡的電腦，Intel 的 Mac（`docs/test-gaps.md`）。
- `viz` 的 `by_the_gpu` 裡平常不跑的 `as_many_decoders_as_there_may_be_decode_at_once`（同時開 32 個 VP9 的解碼器）。另外五個和 `shell` 的 `accelerated_video` 一個一個跑過，都過，共用的 device 上解的每個 pixel 都和 CPU 解的一樣。
- fuzz 在第 5 段做到一半之後，只有 `renderer_to_gpu` 再跑過。

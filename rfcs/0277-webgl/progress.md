# RFC 0277 的進度：網頁上的 WebGL 1 和 2

<!-- 設計理由寫在 README.md，支撐決定的查證和量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-28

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
| 5f Windows 和解影片的共用 device；Khronos 的整套在 Windows 和 macOS 上 | 完成 | 2026-12-29 |
| 5g 預設打開：WPT 的清單、情境、`about:demo`、文件，整段的檢查 | 完成（Linux） | 2026-12-29 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| renderer 送的指令在 GPU process 由 ANGLE 照順序做：編 shader、連結、出錯，問了有回答 | `cargo test -p browser --test it webgl::`：兩側都是真的程式，中間是真的通道 |
| 一個 context 的錯只有它聽得到；送來不是指令的東西，那個 context 沒了，Browser 聽到壞訊息，別的 context 照樣畫 | 同上；`cargo test -p viz --lib webgl` |
| 輪流：一個 context 送很多時，別的不用等它全部做完 | `cargo test -p viz --lib webgl` |
| 在路上的有上限，renderer 滿了就等，GPU process 收到超過的是壞訊息 | 同上；`cargo test -p renderer --lib webgl::` |
| 網頁呼叫的變成對的指令；參數照 WebIDL 轉換；別種的物件是 `TypeError`；綁著的物件 GC 收不走，放掉的會刪掉 | `cargo test -p dom_js --test it webgl::`；`cargo test -p webgl` |
| 真的 machopo 裡，網頁編 shader、連結、畫三角形，錯誤聽得到；沒有打開時 `getContext` 是 `null`；GPU process 換掉時舊的 context 不見了，之後拿得到新的 | `cargo test -p shell --test it webgl::a_` |
| 畫的圖在頁面上：不上下顛倒、位置和大小對、`alpha` 和 `premultipliedAlpha` 對、`preserveDrawingBuffer` 留得住、換大小；和 DOM 的改變在同一個 frame；GPU process 換掉之後那裡是空的 | `cargo test -p shell --test it webgl::`；`cargo test -p viz --lib webgl`；`cargo test -p browser --test it webgl::` |
| 圖還沒畫好時，那個網頁的 frame 等，不叫它畫下一個；別的網頁和瀏覽器的介面照常；畫不出來了就不等 | `cargo test -p viz --lib a_page_waits_for_what_webgl_draws_and_no_other_does`，和 `surface_aggregator`、`begin_frame_source`、`webgl_images` 的測試 |
| canvas 是自己一層，只有畫過才變，看不到時不送 | `cargo test -p compositor`；`cargo test -p paint --test it layerize::`；`cargo test -p renderer --lib webgl` |
| 指令寫成位元組再讀回來一樣；不是指令的位元組之後都不讀 | `cargo test -p protocol webgl` |
| 被接管的 renderer 送的 WebGL 訊息不會讓 GPU process panic；不該有的是壞訊息，建得起來的聽得到結果 | `cargo test -p browser --test it renderer_to_gpu_fuzz::`；`python3 scripts/test.py browser fuzz`（每天的 CI 也跑） |
| 混色、深度、stencil、裁切這些設定送得到、問得回來；`depth`、`stencil`、`antialias` 要了就有，沒要就沒有；網頁怎麼設定都不影響清空和交圖，交完圖設定照舊 | `cargo test -p viz --lib webgl::drawing_buffer`；`cargo test -p webgl`；`cargo test -p dom_js --test it webgl::` |
| texture 的像素照網頁的陣列怎麼排的到得了、讀得回來一樣，大的分幾次也是；畫到網頁自己的 framebuffer 時，canvas 照常顯示、換大小，兩邊互不影響；`alpha: false` 的 canvas 沒有 alpha 可以複製；讀到邊界外面的陣列不變 | `cargo test -p viz --lib webgl::textures`；`cargo test -p webgl`；`cargo test -p dom_js --test it webgl::textures`；`cargo test -p shell --test it webgl::a_page_reads` |
| 網頁要了擴充才用得到它帶來的東西：函式、可以問的數字、texture 的格式、shader 的語法；這台沒有的不說有；畫很多次、一次畫好幾個、vertex array、畫到好幾張、壓縮的 texture 照規範 | `cargo test -p gl_angle --test it extensions::`；`cargo test -p viz --lib webgl::extensions`；`cargo test -p webgl`；`cargo test -p dom_js --test it webgl::extensions` |
| context 不見時網頁聽得到，攔下來的話之後拿得到新的、自己畫回來：GPU process 換掉、Viz 換 device、同時畫的超過 16 個、網頁自己叫的；建不起來時當場聽到為什麼 | `cargo test -p webgl loss`；`cargo test -p dom_js --test it webgl::loss`；`cargo test -p renderer --lib webgl`；`cargo test -p viz --lib webgl::contexts`；`cargo test -p shell --test it webgl::a_page_draws_again` |
| worker 用 WebGL 畫的在頁面的 `<canvas>` 上；main thread 忙著時照樣動；網頁讀得到；worker 結束、GPU process 換掉時各是該有的樣子；GPU 忙不過來時 worker 少畫 | `cargo test -p shell --test it webgl::`；`cargo test -p viz --lib webgl`，和 `webgl_images`、`surface_aggregator`、`display`、`thread` 的測試；`cargo test -p renderer --lib webgl`；`cargo test -p dom_js --test it webgl::offscreen` |
| Khronos 的測試 | `python3 scripts/test.py webgl`；和 `scripts/webgl/expected.txt` 一樣 |
| 網頁照任何順序、用任何數字呼叫，它的 context 不會不見，旁邊那一頁的圖不變、也沒有錯誤 | `cargo test -p viz --lib webgl::any_commands`；`MACHOPO_TEST_SEED=<頁>` 跑別的 60 頁 |

## 做過的檢查

### 1a（2026-12-28，Linux 這台筆電：Radeon 890M）

`protocol`、`gl_angle`、`viz`、`renderer`、`browser` 的測試全部通過；`viz` 的 WebGL 和兩側連起來的那個也用 lavapipe（`MACHOPO_GPU_ADAPTER=cpu`）跑過。clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` 通過。

**找到的問題**：WebGL 1 的 context 一建好就帶著一個錯誤，新的圖也沒有清成透明（Linux）。WebGL 1 時 ANGLE 要打開 `GL_EXT_texture_storage` 才肯清 `RGBA8` 的共用圖。改成建圖時一起打開；Chromium 對每個 WebGL context 都開。之前的測試只用 WebGL 2 建圖，現在兩種都試。

**mutation test**：93 條。第一輪 83 條抓到 73 條，沒抓到的 10 條：

| 沒抓到的 | 怎麼處理 |
| --- | --- |
| 同一件事擋了兩、三次：關掉或不見了的 context 不再做事、不再說話；沒有人問時來的回答；大小是 0 的 canvas（配圖那一層本來就不收） | 多的檢查拿掉，只留一個；留下的這次都抓到了 |
| 還有事要做的 context 排在新來的前面還是後面 | 兩種都公平，差一則訊息；合成一行 |
| 沒有指令的一批不算大小 | 補了測試 |
| 建 context 時 ANGLE 已經有錯，照樣給網頁用 | 只有 ANGLE 或驅動出錯時才會發生，故意造成不了；上面的問題就是它抓到的。記在 `docs/test-gaps.md` |

改完之後對改過的地方再跑 10 條，全部抓到。

### 1b（2026-12-28，同一台）

`webgl`、`dom`、`dom_api`、`dom_api_macros`、`dom_js`、`dom_wasm`、`renderer`、`protocol`、`browser`、`viz` 的測試，`shell` 的單元測試和 `webgl::`、`canvas` 的整合測試全部通過。WPT 的五個 canvas 目錄（`the-canvas-element`、`canvas-host`、`canvas-context`、`manual/imagebitmap`、`the-offscreen-canvas`）429 項沒有退步。clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` 通過。

**和原本想的不同的地方**：

- **有沒有 WebGL，Browser 給 renderer 通道時就說**（`FromBrowser::Channel` 的 `webgl`）：沒有打開驅動時 `getContext` 當場是 `null`，不用去問。
- **`getContext` 的選項是一個 dictionary**，裝著 2D 和 WebGL 的成員（和 Blink 一樣）：不這樣的話，要先知道是哪一種 context 才讀得了選項，讀的順序就和 Chrome 不同。
- 三種物件（緩衝區、shader、program）共用一個 GC 型別，照種類分成三個 interface。

**留到後面的**：

| 什麼 | 什麼時候 |
| --- | --- |
| 畫的圖顯示出來；canvas 換大小 | 1c |
| `antialias`、`depth`、`stencil`；太大的 canvas 畫小一點；`webglcontextlost`、`webglcontextcreationerror`；`WebGLObject` 的 `label` | 第 2 段 |
| WebGL 1 和 2 共用的成員寫一次就好（介面表的 mixin）：現在只有一個 interface 用 | 第 3 段 |

**mutation test**：102 條，`webgl` 的 56 條、`dom` 和 `dom_api` 的 41 條、通道和 GPU process 換掉的 5 條。後 41 條一次編進去、執行時用環境變數選一條，只編一次。第一輪沒抓到的：

| 沒抓到的 | 怎麼處理 |
| --- | --- |
| context 不見了還記指令；已經沒了的物件再說一次沒了 | 多的檢查，拿掉 |
| 一批放不下時前面的先送；太長的 shader；問了才知道不見了；沒刪掉的物件沒人用時留著；同一個 program 刪兩次時 shader 只放一次；`flush()` 當場送 | 補了測試，都抓到了 |
| context 不見時不丟掉還沒送的那一批；一個 task 裡同一個 context 記兩次 | 等價：只差記憶體，送的時候一樣沒有東西 |

### 1c（2026-12-28，同一台）

`protocol`、`gl_angle`、`viz_platform`、`viz`、`compositor`、`webgl`、`dom_js`、`paint`、`renderer` 的測試，`browser` 的單元測試和 `webgl::` 的整合測試，`shell` 的全部測試（整合測試 1,190 個）通過；WebGL 的也用 lavapipe 跑過。WPT 的五個 canvas 目錄 429 項沒有退步。clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` 通過。真視窗的情境留到這一段做完時。

**和原本想的不同的地方**：

- **圖的號碼由 renderer 給，`Show` 是一則普通的訊息**，不用等回答：GPU process 的 IO thread 收到時就答應有這張圖，所以頁面的 frame 到 Viz 時一定找得到它（`docs/architecture.md`）。
- **翻過來和乘上 alpha 都在 Viz 畫 quad 時做**，不多畫一次。
- **畫面上看不到的 canvas 不交圖**，留到看得到的時候；它一直畫時也會變慢（5e）。
- **`alpha: false` 的圖還是帶 alpha**，一直是 1，網頁寫不到：沒有一種不帶 alpha 的格式是兩邊的 device 在三個平台上都收的。
- **太大的 canvas 畫小一點**，和 Blink 同樣的算法，提前從第 2 段做了。

**找到的問題**：

- **在 lavapipe 上（CI 用的），GPU process 約每 6 次當掉一次。** 原因在 Mesa：它畫的時候一次讀寫 4 列，但用 modifier 建的圖，它說要的記憶體只到最後一列，高度不是 4 的倍數時就寫到外面。Mesa 26.3.2 和現在的 `main` 都是這樣（`lp_texture.c` 的 `llvmpipe_resource_from_handle`）。我們配記憶體時對這個驅動多留 3 列，視窗的 buffer 也是；單元測試看記憶體夠不夠大，沒有多留時失敗。修好後同一個測試重複 96 次都過。真的顯示卡不受影響。沒有向上游回報。

**留到後面的**：

| 什麼 | 什麼時候 |
| --- | --- |
| Viz 的 device 不見時，context 也要馬上不見（Chromium 是這樣）：現在不再畫的 canvas 一直是空的 | 第 2 段，和 `webglcontextlost` 一起 |
| `drawImage`、`toDataURL` 這些讀 WebGL 的 canvas | 第 2 段，和 `readPixels` 一起 |
| 清空新的一張圖時，要不受網頁的 `colorMask`、`scissor`、綁著的 framebuffer、`RASTERIZER_DISCARD` 影響；網頁的 `colorMask` 和 `alpha: false` 的要合起來 | 加這些函式的時候（第 2、3 段） |
| 看不到的 canvas 一直畫時要變慢 | 5e，做完了 |
| canvas 搬到另一個分頁的文件時，再畫一次才看得到（2D 的 canvas 也是） | 不排 |

**mutation test**：106 條，一次編進去，執行時用環境變數選，跑完約 85 秒。第一輪抓到 98 條，其他的：

| 沒抓到的 | 怎麼處理 |
| --- | --- |
| 等著的 frame 超過上限時；frame 裡沒有東西要畫；context 拿著已經交出去的最後一張 | 補了測試，都抓到了 |
| 換成同一張圖也算有改變 | 是這一條寫錯了，改對後抓到 |
| 只等圖的 frame 沒有時限 | 同一件事擋了兩次，多的拿掉 |
| task 結束、frame 結束時不送指令 | 畫面一樣，只差早一點開始做；記在 `docs/test-gaps.md` |
| 每次畫都記一次 | 等價，記在 `docs/test-gaps.md` |

### 1d（2026-12-28，同一台）

量到的數字在 `details.md` 的「一批多大、在路上放多少」，照它決定了第 6、7 條：批次大小和上限都維持先前暫定的。改了一處：大的資料一塊從 8 MiB 改成 512 KiB，上傳快到兩到三倍。`bufferData` 從 JS 多複製的那一次留著：切小之後和 Chrome 差不多。

`webgl`、`protocol` 的測試和 `browser`、`shell`、`viz`、`renderer` 的 WebGL 的測試通過。mutation test 5 條（切不切、切在哪、放不下時先送前面的、到了大小就送），全部抓到；一則多大本身沒有測試守著，記在 `docs/test-gaps.md`。

### 1e（2026-12-28，同一台）

**fuzz 分兩層**：

- 收 renderer 訊息的那一層：現有的 `renderer_to_gpu` 多一種訊息。五個 fuzzer 各跑 5 分鐘、2 個 process（`renderer_to_gpu` 24 萬次），沒有找到問題。
- 真的由 ANGLE 做的那一層：隨機指令的測試（`viz` 的 `webgl::any_commands`），平常 60 頁、不到 1 秒。定稿後顯示卡上跑 6,000 頁、lavapipe 上 3,600 頁，都過；寫的過程中另外跑過約 4 萬頁。

**找到的問題**：

- **canvas 換大小時，GPU process 的 WebGL 那條 thread 可能把自己鎖死，所有網頁的 WebGL 都停住。** 丟掉舊大小的圖時會等 GPU，等的時候在同一條 thread 上聽到另一張圖用完了，要放回清單，而清單正被它自己鎖著。改成先放開清單再丟。沒有修正時，隨機測試在顯示卡上 100 次卡住 54 次、lavapipe 上 50 次卡住 2 次；CI 只有 lavapipe，所以另外寫了一個每次都碰得到的（`a_picture_is_given_back_while_another_goes`）。Linux 丟圖時一定會等；Windows 有時會送出一次工作，那時一樣可能聽到，沒有實際碰過；macOS 不會。
- **1c 的一個測試不穩**（`a_context_keeps_no_picture_that_it_drew`）：機器忙時 40 次失敗 9 到 12 次。它數 context 裡有幾張圖，GPU 還沒讀完的也算在內。改成每一步等 GPU 做完，160 次都過。

**情境不在這一段寫**：情境和 `about:demo` 都用預設的設定跑，WebGL 現在預設關著。第 5 段預設打開時寫；在那之前由 `shell` 的 `webgl` 測試守。

**mutation test**：12 條，`viz` 7 條、`browser` 5 條，在顯示卡和 lavapipe 上都抓到。第一輪「偶爾沒有切換 context」只有別的測試抓到，隨機測試沒有：旁邊那一頁每次畫一樣的東西，指令送錯地方時看起來還是對的。改成先清空、確認是空的、再畫，就抓到了。

**整段的檢查**（整個第 1 段）：

- 整個 workspace 的測試約 10,800 個，除了下面兩個都通過；單獨再跑，兩個都過。`shell` 的 `event_loop::a_parser_parses_on_while_responses_keep_coming` 是本來就不穩的，機器忙時頁面等不到結果，單獨跑 13 次都過，原因還沒找；`automation_pipe::a_signal_ends_machopo_as_closing_it_does` 是因為從 shell 的背景跑，收不到 SIGINT。
- 整個 workspace 的 clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` 通過。
- process 邊界：84 個情境和 20 個新的隨機種子都和預期一樣。
- 真視窗的情境（Wayland）：127 份都過，另外一份照設計跳過；驅動視窗的 pipe 測試和 Wayland 的平台測試也過。
- 沒有在 macOS 和 Windows 上跑過，留到整份 RFC 做完時一起。`shell` 的 `webgl_sandbox_windows.rs` 改過，還沒有編過。

### 2a（2026-12-28，同一台）

`gl_angle`、`protocol`、`webgl`、`dom`、`dom_api`、`renderer` 的全部測試，`viz`、`dom_js`、`browser`、`shell` 的 WebGL 的測試通過；`viz` 和 `gl_angle` 的也用 lavapipe 跑過。隨機指令顯示卡上 3,000 頁、lavapipe 上 1,800 頁，都過。clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` 通過。

**和原本想的不同的地方**：

- **只收數字的函式寫成一張表**（`protocol::plain_webgl_functions!`）：指令、GPU process 做它的那一行、JS 的函式都從這一張表來，加一個函式只加一行。
- **有 `antialias` 時，網頁畫在每個像素 4 個取樣的 renderbuffer 上**，交圖時才合成一張（和 Chrome、Firefox 一樣是 4 個）。沒有時直接畫在圖上。
- **`alpha: false` 的 canvas，網頁問 `COLOR_WRITEMASK` 時得到自己設的**，不是真的那一份（alpha 一直不寫）。
- **`getParameter` 的上限在建 context 時一次給，其餘的去問 GPU process**（第 3 條決定）；`VENDOR`、`RENDERER`、`VERSION` 是固定的字串，和 Chrome 一樣。

**Khronos 的 WebGL 1 測試**：`python3 scripts/test.py webgl`。現在過 940 頁裡的 267 頁，沒有一頁讓 machopo 當掉。沒過的多半是用到還沒有的函式（`bindAttribLocation`、`readPixels`、`createTexture` 這些），`expected.txt` 等 2g 才列。

**留到後面的**：

| 什麼 | 什麼時候 |
| --- | --- |
| `FRAMEBUFFER_BINDING`、`RENDERBUFFER_BINDING`、`TEXTURE_BINDING_*`、`UNPACK_*_WEBGL` 的 `getParameter` | 2c |
| 綁著網頁自己的 framebuffer 時，清空、交圖之後要綁回去，`colorMask` 不加上 `alpha: false` 的 | 2c |
| 一個 process 的 context 到 32 個就建不起來：Chrome 是讓最舊的不見。Khronos 的 `context-creation`、`context-eviction-with-garbage-collection` 因此不過 | 2f，和 context 不見的事件一起 |

**mutation test**：41 條（`viz` 22、`webgl` 和 `protocol` 9、`dom_api` 6、`gl_angle` 4）。第一輪沒抓到的 4 條：

| 沒抓到的 | 怎麼處理 |
| --- | --- |
| 網頁關掉深度或 stencil 的寫入時，新的一張沒有清掉它們（兩條） | 補了測試，都抓到了 |
| `colorMask` 的紅和 alpha 對調 | 測試用的數字剛好對稱，換了一組，抓到了 |
| 合成一張之後不綁回網頁的 framebuffer | 後面那一步本來就會綁，多的拿掉 |

### 2b（2026-12-28，同一台）

`gl_angle`、`protocol`、`webgl`、`dom`、`dom_api`、`renderer` 的全部測試，`viz`、`dom_js`、`browser`、`shell` 的 WebGL 的測試通過；`viz` 和 `gl_angle` 的也用 lavapipe 跑過。隨機指令顯示卡上和 lavapipe 上各 2,400 頁，都過。clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` 通過。

**和原本想的不同的地方**：

- **program 有哪些 attribute 和 uniform、各在哪裡，連結之後第一次用到時一次問齊**，不是一個名字問一次。陣列第二個之後的位置就是下一個號碼（ANGLE 照這樣給），所以 `lights[2]` 不用再問。
- **其他要問的數字用同一種問題**（`protocol::webgl::Numbers`）：buffer 的、attribute 的、uniform 的值、精確度，差別只在問的是什麼。
- **uniform 的位置記著是第幾次連結的**：重新連結之後舊的就不算數，不用找出網頁手上有哪些。
- **`uniform3fv` 這些收的數字 16 個以內不配置記憶體**：一個 4×4 的矩陣剛好放得下，每畫一個東西都會設一次。

**Khronos 的 WebGL 1 測試**：過 971 頁裡的 381 頁（2a 寫的 940 頁沒有算 `deqp/data` 的 31 頁，那 31 頁現在都過）。沒過的逐頁看過原因：幾乎都要 `readPixels`、texture 或 framebuffer；`shader-with-double-underscore` Chrome 也不過（ANGLE 不讓名字裡有兩個連著的底線）；`context-hidden-alpha` 整套跑時拿不到 context，是前面的頁留下的 32 個還沒被 GC 收走，單獨跑拿得到。

**留到後面的**：不是方陣的矩陣、沒有正負號的 uniform、一次設一部分的 `srcOffset`、`srcLength`，和 `vertexAttribI*` 是 WebGL 2 的（第 3 段）；`VERTEX_ATTRIB_ARRAY_DIVISOR` 和擴充一起（2e）。

**mutation test**：53 條（`webgl` 和 `protocol` 21、`dom_api` 和 `dom` 16、`viz` 9、`gl_angle` 7）。第一輪沒抓到的 3 條，補了測試，都抓到了：

| 沒抓到的 | 補的測試 |
| --- | --- |
| 沒有驗證過的 program，說它驗證過了 | 連結好、還沒驗證時看一次 |
| shader 的數字範圍，最小的和最大的對調 | 整數的下限比上限多一位，兩個不一樣 |
| 別的 program 的 uniform 位置也收 | 拿另一個 context 的來用：兩邊都是第一次連結，號碼一樣 |

### 2c（2026-12-28，同一台）

`gl_angle`、`protocol`、`webgl`、`dom`、`dom_api`、`renderer` 的全部測試，`viz`、`dom_js`、`browser`、`shell` 的 WebGL 的測試通過；`viz` 和 `gl_angle` 的也用 lavapipe 跑過。隨機指令加了新的指令和問題，顯示卡上和 lavapipe 上各 2,400 頁，都過。clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` 通過。

**和原本想的不同的地方**：

- **像素怎麼排都在 renderer 處理**（`pixelStorei` 的每列對齊、上下翻、乘上 alpha），送出去的一列接一列，中間沒有空隙。GPU process 的 ANGLE 一直是對齊 1，`pixelStorei` 不用送，`getParameter` 問它也不用等。
- **超過 512 KiB 的圖照列切成幾個指令**（一塊資料的上限是 1d 量的），第一個指令不對時，後面的都不做：GPU process 在第一個前後看 ANGLE 有沒有錯，先收著原本就有的。`texSubImage2D` 先送最後幾列：放得下它們，前面的就都放得下。
- **`readPixels` 一次最多要 8 MiB**，更大的分幾次問。GPU process 說讀到幾欄、幾列，framebuffer 外面的在網頁的陣列裡不動。答案從收到的那塊記憶體直接寫進網頁的陣列，不多複製一次。
- **canvas 的 framebuffer 誰都不能改**：網頁綁著 canvas 時叫 `framebufferTexture2D` 這些，renderer 就回錯誤，不送；GPU process 真的收到時，那個 context 沒了。
- **`alpha: false` 的 canvas 不能複製成有 alpha 的 texture**：它的圖其實有 alpha（一直是 1），所以 ANGLE 不會發現，由 GPU process 自己看。
- **`checkFramebufferStatus`、`getFramebufferAttachmentParameter` 要等 GPU process**：framebuffer 有哪些東西 renderer 知道（物件由它拿著），完不完整由 ANGLE 說。`getFramebufferAttachmentParameter` 問是哪個物件、哪一種時不用等。

**Khronos 的 WebGL 1 測試**：過 971 頁裡的 799 頁（2b 是 381 頁）。沒過的 172 頁都對得到原因（照訊息和頁面用到的函式分，分不出來的 7 頁看了頁面）：多數把圖片、canvas、影片當 texture，或用 `drawImage`、`toDataURL` 讀 WebGL 的 canvas（2d）；用到壓縮的 texture 的是 2e；拿不到 context 的 19 頁多半是前面的頁留下的還沒收走（2f），2b 時過、這次沒過的 3 頁就是這樣，單獨跑都過；`shader-with-double-underscore` Chrome 也不過，另外 2 頁是 `OffscreenCanvas` 的（第 4 段），Chrome 那次也沒跑過。

**留到後面的**：

| 什麼 | 什麼時候 |
| --- | --- |
| 圖片、canvas、影片、`ImageData` 當 texture（`texImage2D`、`texSubImage2D` 參數少的那幾種） | 2d |
| 壓縮的 texture；半精度和浮點的 texture 和 `readPixels`；sRGB；`WEBGL_draw_buffers` 的其他掛點 | 2e |
| 讀和畫分開的 framebuffer、`PIXEL_PACK_BUFFER` 這些、更多種 texture | 第 3 段 |
| 上傳時多複製的那一次（陣列到一塊自己的記憶體，再到那一批）值不值得省 | 3c 改成直接寫進那一批，沒有了 |

**mutation test**：84 條（`webgl` 38、`viz` 24、`dom_js` 16、`gl_angle` 6）。第一輪沒抓到的 5 條：

| 沒抓到的 | 怎麼處理 |
| --- | --- |
| 讀到最後一列了還繼續問 GPU process | 補了測試，抓到了 |
| 讀出來的列照對齊 4 排（`PACK_ALIGNMENT` 沒設成 1） | RGBA 的一列一定是 4 的倍數，看不出來：補了一個像素 2 個位元組的，抓到了 |
| 刪掉的 cube texture 還綁著 | 補了測試，抓到了 |
| GPU process 收到要讀超過 8 MiB 的，過了 8 MiB 還收 | 結果一樣：答案本身裝不下，那個 context 一樣沒了。這一道檢查是不先要那麼多記憶體 |
| `copy_tex_sub_image_2d` 的參數對調 | 改到的只是名字，順序沒變；順序錯的由 `viz` 的測試抓到 |

### 2d（2026-12-28，同一台）

`webgl`、`gfx`、`canvas`、`raster`、`compositor`、`dom_api`、`dom_js`、`renderer` 的全部測試，`shell` 的 WebGL 的測試通過。clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` 通過。WPT 的 `html/canvas/element/manual`、`html/canvas/element/video`、`html/canvas/element/drawing-images-to-the-canvas`、`html/canvas/element/fill-and-stroke-styles`、`html/canvas/offscreen/manual`、`html/semantics/embedded-content/the-canvas-element` 共 385 個測試都和預期一樣。

**和原本想的不同的地方**：

- **沒有新的 IPC 訊息**：圖片、canvas、影片、`ImageData`、`ImageBitmap` 用 `createImageBitmap` 已經有的那一套拿像素（解碼、alpha 要不要乘上），只是當場做好、不交給別的 thread；`webgl` 這個 crate 再上下翻、排成 texture 的格式，之後和陣列走同一條路。
- **`ImageBitmap` 不看 `pixelStorei` 的上下翻和乘上 alpha**：它做的時候網頁已經說過要怎樣了（規範）。影片沒有 alpha，乘不乘都一樣，所以不換算。
- **影片還沒有第一張圖時什麼都不做，也不是錯**，連大小都還不知道時才是 `INVALID_VALUE`（Blink 這樣）。
- **`premultipliedAlpha: false` 的 canvas 匯出時顏色照原樣**：編 PNG、JPEG、WebP 的函式原本只分「不透明」和「乘過 alpha」，多了第三種（`gfx::AlphaType`）。先乘再除會差 1。
- **讀 WebGL 的 canvas 時不管網頁綁著哪個 framebuffer**：先綁回 canvas、讀完再綁回去。
- **把 context 已經不見的 WebGL canvas 當 texture 是 `INVALID_OPERATION`**（Blink 這樣），不是給一張透明的。

**Khronos 的 WebGL 1 測試**：過 971 頁裡的 913 頁（2c 是 799 頁）。最後又跑了一次是 885 頁：多出來的都是拿不到 context，那 37 頁單獨跑全過，每次是哪些頁看排在誰後面。第一次沒過的 58 頁：

| 幾頁 | 原因 | 什麼時候 |
| --- | --- | --- |
| 23 | 一個 process 的 context 到 32 個就建不起來，Chrome 是讓最舊的不見。11 頁單獨跑就過，是前面的頁留下的還沒收走；`textures/webgl_canvas` 的 8 頁自己一頁就建超過 32 個；4 頁測的就是建很多個和 context 不見 | 2f |
| 9 | 壓縮的 texture，和 `context/methods` 要的 `compressedTexImage2D` | 2e |
| 10 | 把 SVG 檔的 `<img>` 當 texture：`drawImage` 也還不畫 SVG 檔（`docs/limitations.md`） | 不在這份 RFC |
| 1 | `textures/misc/exif-orientation`：513 項裡 80 項，都是 `createImageBitmap` 的 `imageOrientation: "none"`。這裡照 WPT 的 `createImageBitmap-exif-orientation_none.html`，不看 EXIF 的方向；Chrome 160、Firefox、WebKit 現在都把 `"none"` 當成 `"from-image"`，規範目前沒有 `"none"`（說之後會加回來，意思不同） | 規範把 `"none"` 加回來時再看 |
| 14 | `OffscreenCanvas`（13 頁）和 WebGL 2（`texture-srgb-upload`） | 第 3、4 段 |
| 1 | `shader-with-double-underscore`，Chrome 也不過 | 不用處理 |

**一張圖當 texture 要多久**（release 版，Radeon 890M，1080p，毫秒；第一個數字是 `texImage2D` 本身，網頁的 script 等著；第二個是到 GPU 做完、讀得回來為止）：

| 來源 | machopo | Chrome 160 |
| --- | --- | --- |
| 陣列 | 1.2／1.8 | 0.4／1.3 |
| `ImageData` | 1.1／1.6 | 2.6／4.0 |
| `ImageBitmap` | 0.7／1.2 | 2.2／3.4 |
| PNG 的 `<img>`（每次都重新解碼） | 11.6／12.6 | 15.5／17.4 |
| JPEG 的 `<img>` | 4.3／5.4 | 8.3／9.7 |
| 2D 的 canvas（剛畫過） | 4.2／5.2 | 0.1／1.0 |
| WebGL 的 canvas | 5.7／6.7 | 0.0／0.5 |
| 影片，顯示卡解碼 | 9.5／10.6 | 0.1／2.1 |
| 影片，CPU 解碼 | 6.3／7.8 | 0.1／2.3 |
| 4K 的影片，顯示卡解碼 | 22.3／24.9 | 0.1／4.1 |
| 4K 的影片，CPU 解碼 | 18.0／20.7 | 0.1／4.0 |

像素本來就在 CPU 上的比 Chrome 快；本來在 GPU 上的（影片、canvas）Chrome 直接在 GPU 上複製，我們要拿回來再送過去。

**留到後面的**：影片在 GPU 上直接變成 texture（第 5 段，「已決定的事項」第 10 條）；壓縮的 texture、浮點的 texture 收圖片（2e）。

**mutation test**：50 條（`webgl` 26、`dom_js` 21、`raster` 3）。第一輪沒抓到的 3 條，補了測試，都抓到了：

| 沒抓到的 | 補的測試 |
| --- | --- |
| context 不見了還去看來源（後面本來就會再看一次） | 不見之後給跨來源的影片：不該丟 `SecurityError` |
| 綁著的是另一種 texture 也收 | 只綁了 `TEXTURE_2D`，給 cube 的一面 |
| `drawImage` 把 WebGL 的 canvas 的寬高對調 | 在真的 machopo 裡畫一個 3×1 的 |

### 2e（2026-12-28，同一台）

`gl_angle`、`protocol`、`webgl`、`dom`、`dom_api`、`dom_js`、`renderer` 的全部測試，`viz` 和 `shell` 的 WebGL 的測試通過；`gl_angle` 和 `viz` 的在 Radeon 和 lavapipe 上都跑過。隨機的指令多跑了約 18,000 頁（兩種驅動），沒有不該有的。clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` 通過。

**做了 37 個擴充**：第 9 條的 38 個裡，`WEBGL_lose_context` 和 context 不見的事件一起做（2f）。這台顯示卡有其中 32 個，沒有的 5 個（`KHR_parallel_shader_compile`、`WEBGL_compressed_texture_astc`、`_etc`、`_etc1`、`_pvrtc`）Chrome 160 在這台也沒有。

**和原本想的不同的地方**：

- **能有哪些擴充，GPU process 建 context 時說一次；網頁有沒有要過，由 renderer 記著並檢查**。原本以為 ANGLE 都會檢查，但有的它一開始就開著（深度的 texture），有的 machopo 建畫布時自己就要開，網頁沒要也會動。
- **打開一個擴充不等回答**：能不能開已經知道了。
- **壓縮的 texture 一次要給 ANGLE 全部**，不能像一般的照列切：大的先分塊送過去，GPU process 湊齊了才叫 ANGLE。長度不對時只送一個位元組，讓 ANGLE 照它自己的順序決定是哪一種錯誤。
- **浮點的 texture 要能畫上去，得用另一個名字建**（`RGBA32F`）：網頁打開 `WEBGL_color_buffer_float` 之後由 GPU process 換掉（Chromium 也這樣）。
- **vertex array 綁著哪些緩衝區記在 DOM 的物件裡**，和 context 自己的那一份是同一種東西，換綁時整份換掉。

**找到的問題**：`getVertexAttrib` 問 `VERTEX_ATTRIB_ARRAY_NORMALIZED` 時，浮點數的 attribute 一律是 `false`，網頁給的是 `true`：ANGLE 只替整數記這件事，因為對浮點數沒有差別。改成 renderer 自己記（Blink 也自己記）。Khronos 的 `oes-vertex-array-object` 抓到的，2b 的測試只有假的 GPU process，看不出來。

**Khronos 的 WebGL 1 測試**：`conformance/extensions` 52 頁過 51 頁，Radeon 和 lavapipe 一樣；沒過的 `angle-instanced-arrays-out-of-bounds` Chrome 160 在這台也不過，沒過的 14 項相同。全部 971 頁一起跑時過 853 頁，比 2d 少，因為擴充的頁面現在真的在測、建的 context 更多，更快就到 32 個；拿不到 context 的 91 頁分成六批再跑，過了 80 頁。扣掉這個原因是 933 頁，剩下的 38 頁：

| 幾頁 | 原因 | 什麼時候 |
| --- | --- | --- |
| 11 | 自己一頁就建超過 32 個 context，或測的就是這件事 | 2f |
| 14 | `OffscreenCanvas`（13 頁）和 WebGL 2（`texture-srgb-upload`） | 第 3、4 段 |
| 10 | 把 SVG 檔的 `<img>` 當 texture（2d 說過） | 不在這份 RFC |
| 1 | `exif-orientation`（2d 說過） | 不在這份 RFC |
| 2 | `shader-with-double-underscore`、`angle-instanced-arrays-out-of-bounds`，Chrome 在這台也不過 | 不用處理 |

**macOS 和 Windows 上要看的**（和其他的一起，在 RFC 做完時）：這台沒有的 5 個擴充，和能畫到沒有 alpha 的浮點數 texture（`RGB32F`），那裡才第一次真的跑到。

**mutation test**：174 條（`webgl` 104、`dom_js` 30、`viz` 29、`gl_angle` 9、`protocol` 2）。第一輪抓到 158 條，沒抓到的 16 條：

| 沒抓到的 | 怎麼處理 |
| --- | --- |
| 擴充少了它要的另一半還說有；ASTC 的 HDR 說反；能畫到 `RGB32F` 的顯示卡沒換名字、不能的換了（4 條） | 這台的顯示卡看不出來：改成從一串名字算出來，用編出來的名單測，抓到了 |
| `texture` 剛好是最大的邊長；ASTC 的 6×5 和 5×6 對調；context 不見了、沒要過擴充時問 `COMPLETION_STATUS_KHR`；刪掉沒綁著的 vertex array；`drawBuffersWEBGL` 收到負數（5 條） | 補了測試，抓到了 |
| GPU process 說 shader、program 編好了沒有，說反了（2 條） | 這台和 lavapipe 都沒有那個擴充，測試在有的顯示卡上才跑：macOS、Windows |
| 深度的 texture 一個像素幾個位元組、放在哪種陣列（2 條） | WebGL 1 的深度 texture 不收像素，一律是錯誤，看不出來；WebGL 2 收，第 3 段會測到 |
| `SRGB_ALPHA` 的圖片多排一次；`Int32Array` 直接讀不逐一轉換；vertex array 沒刪成也解開（3 條） | 結果一樣：排的方式沒有變；兩種讀法的數字相同；沒刪成的本來就不會綁著 |

### 2f（2026-12-28，同一台）

`webgl`、`dom`、`dom_api`、`dom_js`、`compositor`、`renderer`、`protocol` 的全部測試，`dom_wasm` 的 `wit`，`viz`、`browser` 和 `shell` 的 WebGL 的測試通過；`viz` 的在 Radeon 和 lavapipe 上都跑過。WPT 的 canvas 目錄（`the-canvas-element`、`canvas-host`、`canvas-context`、`manual/imagebitmap`、`offscreen`）515 個測試沒有退步。clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` 通過。

**做的事照 Blink**（WebKit 的數量和做法也一樣；Firefox 也收掉最久沒用的，但上限大得多，見 `details.md` 的「數量的上限和壞的網站」）：

- 一個 process 同時畫的最多 16 個，再建一個時最久沒用的不見，Console 有警告。之前是建到 32 個就建不起來。
- 網頁在 `webglcontextlost` 裡攔下預設動作，才會再拿到 context：GPU 的問題每秒試一次；因為太多而不見的，別的放掉時試，不搶別人的；`WEBGL_lose_context` 弄掉的等網頁叫 `restoreContext`。
- `getContext` 建不起來時，當場在 canvas 上送 `webglcontextcreationerror`，說是沒有 GPU 還是這一次沒建成。

**和原本想的不同的地方**：

- **context 不見時，`createBuffer` 這些還是給一個物件**，不是 `null`（之前寫成 `null`）：規範這樣說，沒有想到會不見的網頁才不會出錯。這種物件不能用。
- **Viz 換 device 時，所有 context 一起不見**（1c 留下的）：Linux 和 Windows 上那時 GPU process 本來就換掉了，所以只有 macOS 和 `--in-process-gpu` 會走到。
- **`getContext` 現在會跑網頁的 script**（送事件），所以分成兩步：先做不會跑 script 的，要建 WebGL 的才做第二步。

**不做的**：`WebGLObject` 的 `label`。Khronos 的 IDL 有，但 Chromium、Firefox 和 WebKit 的程式裡都沒有。

**找到的問題**：`dom_wasm` 的 `a_guest_gets_the_plain_members` 從 2b 起就會失敗，因為新的 interface 沒有加進它的清單；改了 `interfaces.rs` 時也要跑 `cargo test -p dom_wasm --test it wit`。

**Khronos 的 WebGL 1 測試**：全部一起跑，971 頁過 936 頁，`conformance/context` 21 頁全過（lavapipe 也是），沒有因為 context 不夠而失敗的了。剩下的 35 頁：

| 幾頁 | 原因 | 什麼時候 |
| --- | --- | --- |
| 22 | `OffscreenCanvas` 的 WebGL（21 頁；`textures/webgl_canvas` 的 8 頁也用到它）和 WebGL 2（`texture-srgb-upload`） | 第 3、4 段 |
| 10 | 把 SVG 檔的 `<img>` 當 texture（2d 說過） | 不在這份 RFC |
| 1 | `exif-orientation`（2d 說過） | 不在這份 RFC |
| 2 | Chrome 在這台也不過（2e 說過） | 不用處理 |

**macOS 和 Windows 上要看的**（和其他的一起，在 RFC 做完時）：`cargo test -p viz --lib webgl::contexts` 的 `all_are_lost_with_vizs_device`，macOS 上 Viz 換 device 真的會走到這裡。

**mutation test**：117 條（`webgl` 41、`dom` 和 `dom_api` 43、`renderer` 23、`viz` 8、`compositor` 2；`renderer` 的 3 條在真的 machopo 裡看）。第一輪抓到 108 條，沒抓到的 9 條：

| 沒抓到的 | 怎麼處理 |
| --- | --- |
| 已經不見、但還不知道時叫 `loseContext`；網頁自己弄掉的因為有空位就回來；「全部不見」在隊伍裡排兩次、只做得了一次；預設的 vertex array 沒有換新的；還沒關掉就說有空位（6 條） | 補了測試，抓到了 |
| device 剛不見、還沒有新的時就先說一次 | 結果一樣：有新的時會再說 |
| 一批指令太大時當作不見了 | 走不到：每個指令有大小的上限，一批到 64 KiB 就送 |
| 不見時給的物件丟掉時記一個刪除的指令 | 結果一樣：它不屬於任何 context，沒有人送 |

### 2g（2026-12-28，同一台）

沒過的 35 頁照原因列進 `scripts/webgl/expected.txt`，原因和 2f 的表一樣，沒有還能在這一段修的。在 Radeon 上跑四次、lavapipe 上跑一次，每次都是同樣的 936 頁過，另外的 35 頁不過；Radeon 上一次約 65 秒，lavapipe 約 108 秒。`scripts/webgl/conformance_test.py` 通過。

### 2h（2026-12-28，同一台）

**fuzz**：五個 fuzzer 各跑 5 分鐘、2 個 process（`renderer_to_gpu` 22 萬次，`gpu_to_renderer` 14 萬次），沒有找到問題。隨機的 WebGL 指令在顯示卡上跑 6,000 頁、lavapipe 上 3,600 頁，都過。

**WPT 的 `webgl/`**：WebGL 預設關著，所以不在清單裡；這次在 machopo 前面加上 `--webgl=any` 試跑一次。17 個測試裡，用 WebGL 1 的 `texImage2D`、`texSubImage2D`、`bufferSubData`、壓縮的 texture、stencil、`uniformMatrix` 和 framebuffer 這些都過。沒過的：

| 沒過的 | 原因 |
| --- | --- |
| 用 WebGL 2 的 3 個測試，和 `idlharness` 裡 WebGL 2 的部分 | 第 3 段 |
| `idlharness`：`WebGLRenderingContext` 沒有 `drawingBufferColorSpace`、`unpackColorSpace`、`drawingBufferFormat`、`drawingBufferStorage` | 前兩個 3f 做了，後兩個不做（決定 12）；Chrome 160 都有 |
| `drawingBufferToneMapping` | Chromium 也關著（`WebGLToneMapping` 還是 `experimental`），不做 |
| `label`；`idlharness` 說有兩個成員同名 | 2f 說過；後一個是測試自己的，每個瀏覽器都一樣 |

第 5 段預設打開時加進 `tests/wpt/include.txt`。

**整段的檢查**（整個第 2 段）：

- 整個 workspace 的測試 10,989 個全部通過。
- 整個 workspace 的 clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` 通過。
- process 邊界：84 個情境和 20 個新的隨機種子都和預期一樣。
- 真視窗的情境（Wayland）：127 份都過；驅動視窗的 pipe 測試和 Wayland 的平台測試也過。
- 沒有在 macOS 和 Windows 上跑過，留到整份 RFC 做完時一起。

### 3a（2026-12-29，同一台）

`gl_angle`、`protocol`、`webgl`、`dom`、`dom_api`、`dom_api_macros`、`dom_js`、`dom_wasm`、`renderer` 的全部測試，`viz`、`browser`、`shell` 的 WebGL 的測試通過；`viz` 和 `gl_angle` 的也用 lavapipe 跑過。隨機指令（加了這一步的指令和 ES 3.00 的 shader）顯示卡上 2,400 頁、lavapipe 上 1,800 頁，都過。clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` 通過。

**怎麼做的**：

- **WebGL 1 和 2 的 context 是同一種物件**（`dom::WebGlRenderingContext`、`webgl::Context`），裡面記著是哪一版，JS 的 interface 照它選。Blink 是兩個類別，`WebGL2RenderingContext` 接在共用的底下（`WebGLRenderingContextBase`）。
- **共用的成員只寫一次**：介面表多了 `mixin`，兩個 interface 各寫一行 `includes`，和 WebIDL 一樣。
- **WebGL 1 用擴充才有的函式，WebGL 2 是自己的**（一次畫很多個、vertex array、畫到好幾張）：同一個函式，`gl_angle` 照版本叫 ANGLE 的哪一個，因為 ANGLE 在 OpenGL ES 3 裡關掉了擴充的名字。
- **vertex array 兩種**：WebGL 2 的是 `WebGLVertexArrayObject`，擴充的是 `WebGLVertexArrayObjectOES`，給錯是 `TypeError`，和 Chrome、Firefox、WebKit 一樣。
- **`srcOffset` 和 `srcLength` 只複製那一段**：WebAssembly 的程式每次都給它的整塊記憶體。

**和 Chrome 不一樣的**：`uniform1fv(null, 清單, srcOffset)` 的 `srcOffset` 超過清單時，這裡是 `INVALID_VALUE`，Chrome 因為位置是 `null` 就什麼都不說。沒有看過網頁靠這個。

**Khronos 的測試**：WebGL 1 過 971 頁裡的 937 頁，多了 `texture-srgb-upload`（要 WebGL 2 的那一頁）。WebGL 2 跑了和這一步有關的目錄，654 頁過 575 頁，`conformance/uniforms`、`programs`、`attribs`、`conformance2/attribs`、`vertex_arrays` 全過，`conformance/glsl` 310 頁過 309 頁。沒過的都對到了後面的步驟：叫了還沒有的函式（`texStorage2D`、`texImage3D`、`bindBufferBase`、`blitFramebuffer`、`createQuery` 這些），或用到 WebGL 2 才有的格式和 framebuffer 的規則（3c）。

**找到的問題**：`viz` 的 WebGL 測試很多個 process 一起跑時偶爾整批失敗（120 次 3 次，1a 起就有）。是測試自己的：一個測試已經結束，它的 context 還有話要說，找不到人聽時整條共用的 `WebGL` thread 停掉，後面的測試都跟著失敗。改成沒人聽就算了，同樣的跑法 120 次都過。

**mutation test**：87 條（`webgl` 35、`dom_api` 和 `dom_js` 18、`viz` 17、`gl_angle` 7、`dom_api_macros` 7、`protocol` 3），都在 overlay 裡跑，`viz` 和 `gl_angle` 的在 Radeon 和 lavapipe 上都跑。第一輪抓到 84 條，沒抓到的 3 條都補了測試，抓到了：不見的 context 的 `getFragDataLocation` 給 0；64 位元的上限沒有讀，用的是規範的最小值；WebGL 2 的 `EXT_color_buffer_half_float` 還要另一個擴充。

### 3b（2026-12-29，同一台）

`gl_angle`、`protocol`、`webgl`、`bindings`、`dom`、`dom_api`、`dom_js`、`renderer` 的全部測試，`viz`、`shell` 的 WebGL 的測試和 `dom_wasm` 的 `wit` 通過；`viz` 和 `gl_angle` 的也用 lavapipe 跑過。隨機指令（加了這一步的）顯示卡上 5,040 頁、lavapipe 上 4,560 頁，都過。clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` 通過。

**怎麼做的**：

- **uniform 和 uniform block 的資料**在程式連結完時跟著其他的一起給，`getActiveUniforms`、`getActiveUniformBlockParameter` 這些不用再問。只有 `UNIFORM_BLOCK_BINDING` 要問，因為它不用重新連結就會變。
- **`getBufferSubData`** 一塊最多 8 MiB，從最後一塊開始問：最後一塊在，前面的就都在，所以不會寫了一半才發現錯。
- **緩衝區是放頂點編號的還是放別的**，網頁第一次綁它時決定，之後不能換（複製用的兩個綁定點除外）。renderer 自己擋，因為 renderer 記的綁定要和 ANGLE 的一樣。
- **`bufferData` 這些的 `srcOffset`、`length` 只複製那一段**，和 3a 的 `uniform*v` 一樣；讀共用的記憶體（`SharedArrayBuffer`）時也只複製那一段，之前是整塊。
- **綁著 `PIXEL_UNPACK_BUFFER` 時從陣列或圖片填 texture、綁著 `PIXEL_PACK_BUFFER` 時讀到陣列**都是 `INVALID_OPERATION`。從緩衝區填和讀到緩衝區在 3c。

**Khronos 的測試**：WebGL 1 一樣過 971 頁裡的 937 頁。WebGL 2 第一次跑全部：2,865 頁過 1,133 頁。`conformance2/buffers`、`uniforms`、`state` 26 頁過 18 頁，沒過的 8 頁都用到後面的步驟才有的函式：transform feedback（3d）、從緩衝區填 texture、sampler、讀和畫的 framebuffer（3c）。整批用 debug 的 machopo 跑要 11 分鐘，因為 `conformance2/textures` 和 `deqp` 的 1,600 多頁大多叫了還沒有的函式。

**mutation test**：138 條（`webgl` 76、`dom` 和 `dom_api` 和 `dom_js` 33、`viz` 17、`gl_angle` 9、`bindings` 3），都在 overlay 裡跑，`viz` 和 `gl_angle` 的在 Radeon 和 lavapipe 上都跑。第一輪有 10 條沒抓到：6 條補了測試，抓到了（壓縮的 texture 在綁著緩衝區時、刪掉的程式問不存在的項目、context 回來之後 uniform 的緩衝區要是空的、`getUniformIndices` 給的陣列可以改、共用的記憶體超出 view 的範圍）；另外 4 條是多餘的檢查，拿掉了。

### 3c 前半：texture 和 sampler（2026-12-29，同一台）

`gl_angle`、`protocol`、`webgl`、`dom`、`dom_api`、`dom_api_macros`、`renderer` 的全部測試，`viz`、`dom_js`、`browser`、`shell` 的 WebGL 的測試和 `dom_wasm` 的 `wit` 通過；`viz` 和 `gl_angle` 的也用 lavapipe 跑過。隨機指令（加了這一步的）顯示卡上 1,440 頁、lavapipe 上 960 頁，都過。clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` 通過。Khronos 的測試等後半做完一起跑。

**怎麼做的**：

- **2D 的和有很多層的走同一條路**：大小一律是寬、高、層數，2D 的是一層。陣列、圖片、壓縮的資料都是，WebGL 1 的也是，所以大的一樣分成 512 KiB 一塊送。
- **網頁的陣列是借來讀的，不先整個複製**：之前 `texImage2D` 先把陣列整個複製一份再排，現在直接從網頁的記憶體排進指令裡，只讀用得到的那些 byte。網頁在讀的中間不會跑，所以借著是安全的。
- **`texImage2D` 最後一個參數可以是陣列、圖片，或在緩衝區裡的位置**：介面表照 WebIDL 的規則看它是什麼來挑函式，不是在函式裡自己猜。
- **圖片可以變成 WebGL 2 的格式**（`RGB10_A2`、`RGBA16F`、`RGBA8UI` 這些）：在 renderer 裡從 RGBA 換算，結果和 Blink 的 `WebGLImageConversion` 一樣。
- **每種格式能配哪些型別、哪種陣列**由 renderer 看（要先知道一個像素幾個 byte 才能排）；大小、格式和 texture 合不合由 ANGLE 看。

**和 Chrome 不一樣的**：`texImage2D(…, div)` 這樣最後給一個不是圖片的元素時，這裡是 `TypeError`；照 WebIDL 的字面，它會被當成數字 0（緩衝區裡的位置），變成 `INVALID_OPERATION`。

**mutation test**：191 條（`webgl` 134、`dom`、`dom_api` 和 `dom_js` 32、`viz` 20、`gl_angle` 5），都在 overlay 裡跑，`viz` 和 `gl_angle` 的在 Radeon 和 lavapipe 上都跑。第一輪沒抓到的 11 條：6 條補了測試，抓到了（層和層之間有空隙時不能整塊複製、大得算不出來的 3D 的大小、陣列太短、大小算不出來、綁不成的 sampler、`ImageBitmap` 當來源），4 條是等價的（在 `docs/test-gaps.md`），1 條改了等於沒改。

### 3c 後半：framebuffer（2026-12-29，同一台）

`gl_angle`、`protocol`、`webgl`、`dom`、`dom_api`、`renderer` 的全部測試，`viz`、`dom_js`、`browser`、`shell` 的 WebGL 的測試和 `dom_wasm` 的 `wit` 通過；`viz` 和 `gl_angle` 的也用 lavapipe 跑過。隨機指令（加了這一步的）顯示卡和 lavapipe 上各 4,320 頁，都過。clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` 通過。

**怎麼做的**：

- **網頁的 canvas 在 ANGLE 裡是一個普通的 framebuffer**，所以網頁說「畫到 canvas」「讀 canvas」時，GPU process 換成那一個；抗鋸齒的 canvas 要讀時先合成一張。哪個顏色要畫、要讀（`drawBuffers`、`readBuffer`）也另外記，網頁問的時候看到的是 `BACK`。
- **WebGL 2 的 canvas 的深度一律是 `DEPTH24_STENCIL8`**，不管網頁要的是深度、stencil 還是兩個都要：複製深度時兩邊的格式要一樣，網頁沒辦法知道 canvas 是哪一種，Chrome 和 WebKit 也是這一種。
- **`alpha: false` 的 canvas 底下其實有 alpha**（圖交給 Viz 時要 RGBA），所以複製完再把 alpha 填回 1。從一個像素取樣好幾次的 framebuffer 複製過來時，OpenGL ES 要兩邊格式一樣：先複製到一張沒有 alpha 的，再到 canvas。這樣才會和沒有 alpha 的 canvas 一樣，該收的收、該錯的錯。
- **`readPixels` 讀到緩衝區裡**只送位置和怎麼排，ANGLE 寫，網頁不等。
- **`toDataURL`、`drawImage` 要 canvas 的內容**改成一個自己的問題（`CanvasPixels`）：網頁那時綁著什麼 framebuffer、什麼緩衝區都不影響，也不用先換掉再換回來。
- **`getInternalformatParameter`** 問的是顯示卡，整數的格式例外：OpenGL ES 3.0 說它們不能取樣好幾次，renderer 自己答。

**找到的問題**：

- 影片當 texture 時，大小用的是 `videoWidth`、`videoHeight`。像素不是正方形的影片這兩個不一樣，要用影片實際有幾個像素（Khronos 的 `npot-video-sizing` 找到的）。
- 圖片當 texture 時收了 `RGB10_A2UI`，規範裡只有這一種格式不能用圖片填。綁著 `PIXEL_UNPACK_BUFFER` 時拿還沒有畫面的影片來填，錯誤是 `INVALID_VALUE`，要是 `INVALID_OPERATION`。
- lavapipe（Mesa 用 CPU 畫的驅動）複製深度或 stencil 其中一個時，兩個都複製。是它自己的錯，顯示卡上沒有；測試在這裡放寬。

**和 Chrome 不一樣的**：

- renderbuffer 的格式給 `DEPTH_STENCIL` 時，`RENDERBUFFER_INTERNAL_FORMAT` 說的是 `DEPTH24_STENCIL8`，和 Firefox 一樣；Chrome 和 WebKit 說網頁給的那個。
- `invalidateFramebuffer` 用在不完整的 framebuffer 上不是錯誤；Blink 是 `INVALID_FRAMEBUFFER_OPERATION`。
- `getInternalformatParameter` 問 `SAMPLES` 以外的，一律是 `INVALID_ENUM`；Blink 對整數的格式不看問的是什麼，都給空的陣列。

**Khronos 的測試**：WebGL 1 一樣過 971 頁裡的 937 頁。WebGL 2 跑了這一步的目錄：

| 目錄 | 過 | 沒過的 |
|---|---|---|
| `conformance2/reading`、`renderbuffers`、`samplers`、`uniforms` | 27／27 | |
| `conformance2/rendering` | 49／50 | 要 transform feedback（3d） |
| `conformance2/buffers`、`misc`、`state` | 15／25 | 要 query、sync、transform feedback（3d）和 WebGL 2 的擴充（3e） |
| `conformance2/textures` | 787／926 | 68 頁用 `OffscreenCanvas` 的 WebGL（第 4 段）、68 頁用 SVG 的圖片（原本就沒有）、`origin-clean-conformance-offscreencanvas`（第 4 段），另外 2 頁在下面 |
| `conformance/textures` | 137／157 | 和 WebGL 1 時沒過的一樣 |

另外 2 頁：`immutable-tex-render-feedback` Chrome 160 也沒過（ANGLE 對不能用的 mipmap 範圍說法不同）；`tex-image-10bpc` 要 16 位元的 PNG，我們的圖片一律先解成 8 位元（寫在 `docs/limitations.md`）。

**mutation test**：192 條（`webgl` 94、`viz` 64、`dom`、`dom_api` 和 `dom_js` 28、`gl_angle` 6），都在 overlay 裡跑，`viz` 和 `gl_angle` 的在 Radeon 和 lavapipe 上都跑。第一輪抓到 178 條。沒抓到的 14 條：11 條補了測試，抓到了（大多是「讀的和畫的不是同一個 framebuffer」時沒有分開測），2 條是等價的（在 `docs/test-gaps.md`），1 條是多餘的檢查，拿掉了。

### 3d（2026-12-29，同一台）

`gl_angle`、`protocol`、`webgl`、`dom`、`dom_api`、`renderer` 的全部測試，`viz`、`dom_js`、`browser`、`shell` 的 WebGL 的測試和 `dom_wasm` 的 `wit` 通過；`viz` 和 `gl_angle` 的也用 lavapipe 跑過。隨機指令（加了這一步的）顯示卡和 lavapipe 上各 9,600 頁，都過。clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` 通過。

**怎麼做的**：

- **query 和 fence 做完了沒有，一個 task 裡最多問 GPU process 一次**，一次把還在等的全部問齊。規範說結果在同一個 task 裡不會變，網頁也常常每個 frame 把好幾個都看一遍，一個一個問就要等好幾次。
- **`clientWaitSync` 不等**：能給的時間上限（`MAX_CLIENT_WAIT_TIMEOUT_WEBGL`）是 0，和 Chrome 一樣，main thread 不會停在那裡。
- **transform feedback 有沒有在寫由 renderer 自己記**，和 Blink 一樣：寫的時候不能換 program、不能重新連結、不能換緩衝區，這些都不用問。少了哪個緩衝區、同一個綁了兩次，也在 renderer 擋。
- **正在寫的 transform feedback 不能刪**。網頁不要了、GC 收走時也是，等它寫完才刪。

**找到的問題**：ANGLE 在沒有 program 時接著寫（`glResumeTransformFeedback`）一個停住的 transform feedback 會當掉（讀了空的指標）。Blink 在 renderer 就擋下，所以 Chrome 碰不到；我們的 renderer 也擋，`gl_angle` 另外再看一次，因為壞掉的 renderer 可以直接送這個指令。還沒有回報給 ANGLE。

**Khronos 的測試**：WebGL 1 一樣過 971 頁裡的 937 頁。WebGL 2 跑了 `conformance2` 的 `attribs`、`buffers`、`context`、`misc`、`programs`、`query`、`rendering`、`state`、`sync`、`transform_feedback`、`uniforms`、`vertex_arrays`，和 `deqp` 裡 transform feedback、sync、query、物件的生命、讀狀態的那幾個目錄：160 頁全過。

**mutation test**：179 條（`webgl` 120、`dom`、`dom_api` 和 `dom_js` 33、`viz` 19、`gl_angle` 7），都在 overlay 裡跑，`viz` 和 `gl_angle` 的在 Radeon 和 lavapipe 上都跑。第一輪抓到 161 條。沒抓到的 18 條：16 條補了測試，抓到了（大多是一個迴圈裡一起測的幾件事要分開測，和停住時、綁著別的時沒有測），1 條是多餘的檢查，拿掉了，1 條測不出來（fence 要不要先把工作送出去，在 `docs/test-gaps.md`）。

### 3e（2026-12-29，同一台）

`gl_angle`、`protocol`、`webgl`、`dom`、`dom_api`、`renderer` 的全部測試，`viz`、`dom_js`、`browser`、`shell` 的 WebGL 的測試和 `dom_wasm` 的 `wit` 通過；`viz` 和 `gl_angle` 的也用 lavapipe 跑過。隨機指令（加了這一步的）顯示卡上 25,320 頁、lavapipe 上 26,460 頁，都過。clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` 通過。

**怎麼做的**：WebGL 2 多了 13 個擴充。

- **大部分只是把 ANGLE 有的打開**：shader 的那幾個（`EXT_conservative_depth`、`NV_shader_noperspective_interpolation`、`OES_sample_variables`）沒有函式，也沒有要另外看的東西。
- **每種格式要哪個擴充，和 WebGL 1 的寫在同一張表**（`webgl` 的 `formats.rs`）：`EXT_color_buffer_float`、`EXT_render_snorm`、`EXT_texture_norm16`、`WEBGL_render_shared_exponent` 讓哪些格式能當 renderbuffer、`copyTexImage2D` 能用哪些、`SHORT` 和 `UNSIGNED_SHORT` 的像素幾個 byte，都從那裡來。
- **`OES_draw_buffers_indexed`**：每張畫到的圖有自己的混色和遮罩。canvas 清成透明、把 alpha 填回 1 時，之前直接改「全部」的遮罩再改回來，會把網頁給其他幾張的蓋掉，所以網頁打開這個擴充之後只改第一張的。
- **`WEBGL_shader_pixel_local_storage`**：canvas 換一張圖、改大小、讀回來時會改綁著的 framebuffer，那會讓 pixel local storage 結束，所以前後先停住再接回去（決定 11）。網頁自己呼叫會結束它的函式時，ANGLE 只在呼叫是對的時候才結束，而 Khronos 的測試要錯的呼叫也結束，所以那 13 種呼叫先送一個「結束」。只在可能開始過之後才送，沒用它的網頁不會多送。
- **每個 plane 的 texture 是網頁的物件，由 framebuffer 拿著**，網頁放掉了也還在。網頁問 plane 是哪個 texture 時再向 GPU process 確認一次，因為 ANGLE 可能沒有收下，或那個 texture 已經刪掉了。

**和 Chrome 不一樣的**：打開擴充之後，`getInternalformatParameter` 也收 `RGB9_E5` 和有正負號的格式（`R8_SNORM` 這些），因為那時它們能當 renderbuffer；Blink 還是 `INVALID_ENUM`。

**Khronos 的測試**：WebGL 1 一樣過 971 頁裡的 937 頁。WebGL 2 跑了 `conformance` 的 `extensions` 和 `conformance2` 裡除了 `canvas`、`glsl3`、`offscreencanvas`、`samplers`、`textures`、`wasm` 以外的：190 頁全過，包括 pixel local storage 的那一頁。

**mutation test**：143 條，都在 overlay 裡跑，`viz` 和 `gl_angle` 的在 Radeon 和 lavapipe 上都跑。第一輪抓到 137 條。沒抓到的 6 條：4 條補了測試，抓到了（`colorMaskiOES` 的 alpha、一個擴充在 ANGLE 的名稱、把 canvas 的 alpha 填回 1 時只改第一張的遮罩、不該結束 pixel local storage 的呼叫）；2 條是多餘的檢查（context 不見時，之後的每一步本來就什麼都不做），拿掉了。

### 3f（2026-12-29，同一台）

`canvas`、`dom`、`dom_api`、`gl_angle`、`protocol`、`renderer`、`webgl` 的全部測試，`viz`、`dom_js`、`browser`、`shell` 的 WebGL 的測試和 `dom_wasm` 的 `wit` 通過；`viz` 和 `gl_angle` 的也用 lavapipe 跑過。隨機指令顯示卡和 lavapipe 上各 2,400 頁，都過。clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` 通過。`createImageBitmap` 也改到了，所以跑了 WPT 的 `html/canvas/element` 的 `manual/imagebitmap`、`pixel-manipulation`、`drawing-images-to-the-canvas` 和 `html/canvas/offscreen/manual`：126 個，都和預期一樣。

**怎麼做的**：網頁說畫布的顏色是 `display-p3` 時，它畫的數字不變，換算在別人要看的時候才做。

- **顯示**：由 Viz 畫 quad 的 shader 換算（`fs_display_p3`、`fs_unpremultiplied_display_p3`），不多畫一次。`readPixels` 是網頁自己的數字，不換算。
- **讀回來**（`toDataURL`、`toBlob`、畫到 2D 的 canvas）：GPU process 給原本的數字，renderer 換算（`canvas` 的 `color.rs`）。
- **圖片變成 texture**：先知道來源是哪一種（`display-p3` 的 `ImageData` 和 WebGL 的 canvas、其他的都是 sRGB），和 `unpackColorSpace` 不一樣時換算。`UNPACK_COLORSPACE_CONVERSION_WEBGL` 是 `NONE` 時只有 `<img>` 和 `<video>` 不換算，和 Blink 一樣。
- **改 `drawingBufferColorSpace` 會清掉畫布**：規範和 Blink 都是這樣。設成一樣的值什麼都不做。
- **context 不見又回來時兩個屬性都留著**，不見時也能讀寫：它們是網頁那一側的物件記的。

**量到的顏色**：`(204, 77, 51)` 的 `display-p3` 顯示成 `(221, 64, 37)`，和 Chrome 160 一樣。`canvas` 的換算和 `color()` 的換算（`computed_style`）比過 27,000 種顏色，兩個方向都比，最多差半級。

**Khronos 的測試**：它的 texture 頁面會用 `unpackColorSpace` 的兩種值各跑一次（圖片、影片、canvas、`ImageData`、`ImageBitmap`）。WebGL 1 一樣過 971 頁裡的 937 頁。WebGL 2 的 `conformance` 的 `context`、`textures` 和 `conformance2` 的 `canvas`、`context`、`samplers`、`textures` 是 1,115 頁過 956 頁；沒過的 159 頁都不是顏色：SVG 的圖片、用 `OffscreenCanvas` 的 WebGL 當來源的、`exif-orientation`、`immutable-tex-render-feedback`、`tex-image-10bpc`，原因在 2g 和 3c 說過。

**mutation test**：49 條，都在 overlay 裡跑，`viz` 的在 Radeon 和 lavapipe 上都跑。第一輪抓到 43 條。3 條補了測試（最暗的幾級顏色有沒有取最近的、半透明的畫布讀回來時換算前要不要先除以 alpha），抓到了。2 條沒抓到，結果是 shader 要改：顏色比 alpha 大時（網頁拿來做發光的效果，會加在底下的東西上），原本切到和 alpha 一樣大，光就沒了；現在留著，Skia 也是這樣。剩的 1 條是一樣的程式：alpha 是 0 時改除以多小的數，結果都一樣。

### 3g：Khronos 的 WebGL 2 測試（2026-12-29，同一台）

整套在兩個驅動上各跑一次，都是 debug 的 machopo：Radeon 上 2,865 頁過 2,684 頁（8 分鐘，8 個 machopo），lavapipe 上過 2,682 頁（14 分鐘，7 個）。修好下面的錯之後，lavapipe 上重跑兩個版本的 `extensions` 和 `textures/misc`，差的那一頁過了；Radeon 上重跑 WebGL 1 整套（971 頁過 937 頁，和之前一樣）和 WebGL 2 有關的 1,371 頁，沒過的都在清單裡。`conformance2` 的 `glsl3`（60 頁）、`wasm`（19 頁）和 `deqp` 的八百多頁是第一次跑全部。

| 沒過的 | 頁數 | 原因 |
| --- | --- | --- |
| `OffscreenCanvas` 的 WebGL | 98 | 第 4 段：兩個 `offscreencanvas` 的目錄 20 頁、兩個 `webgl_canvas` 的目錄 76 頁、另外 2 頁 |
| SVG 檔的 `<img>` 當 texture | 78 | 原本就沒有（2d 說過） |
| `exif-orientation`、`shader-with-double-underscore` | 2 | 2g 說過 |
| `immutable-tex-render-feedback`、`tex-image-10bpc` | 2 | 3c 說過 |
| `deqp` 的 `unary_operator_00` | 1 | `mediump uint` 的 `-x`：測試要的是 32 位元的數字，Mesa 給的不一樣，應該是用 16 位元算【推論】。Chrome 160 在這台上是同樣的 16 項沒過，Chromium 的清單也列著幾張 AMD 的顯示卡 |
| `webgl-stencil-texturing`（只有 lavapipe） | 1 | lavapipe 讀不完整的 texture 的 stencil 時給 1，要 0。Chrome 160 用 lavapipe 時一樣沒過 |

**找到的問題**（lavapipe 上才看得到，它的 cube map 可以比 2D 的 texture 大）：壓縮的 texture 太大時，`webgl` 拿兩種上限裡大的那個比，沒看出太大，後面才因為資料太多說 `OUT_OF_MEMORY`；要的是 `INVALID_VALUE`。改成照種類看它自己的上限，弄壞它的 5 種改法都有測試抓到。

**工具**：`expected.txt` 的一行可以是整個目錄（結尾是 `/`），也可以是只有某些驅動不過的頁面（`?`）。

### 3h（2026-12-29，同一台）

**fuzz**：五個 fuzzer 各跑 5 分鐘、2 個 process（`renderer_to_gpu` 19 萬次，`gpu_to_renderer` 12 萬次），沒有找到問題。隨機的 WebGL 指令（兩個版本都有）在顯示卡上跑 36,000 頁、lavapipe 上 27,600 頁，都過。

**WPT 的 `webgl/`**：和 2h 一樣，在 machopo 前面加上 `--webgl=any` 試跑一次。用 WebGL 2 的測試都過了。17 個測試裡 15 個全過，`idlharness` 2,099 項過 2,091 項；沒過的都是 2h 的表裡說過的：`drawingBufferFormat`、`drawingBufferStorage`、`drawingBufferToneMapping`、`label` 和測試自己的「成員同名」。

**整段的檢查**（整個第 3 段）：

- 整個 workspace 的測試 11,205 個全部通過。
- 整個 workspace 的 clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` 通過。
- process 邊界：84 個情境和 20 個新的隨機種子都和預期一樣。
- 真視窗的情境（Wayland）：127 份都過；驅動視窗的 pipe 測試和 Wayland 的平台測試也過。
- 沒有在 macOS 和 Windows 上跑過，留到整份 RFC 做完時一起。

### 4a（2026-12-29，同一台）

**做了什麼**：`OffscreenCanvas` 的 `getContext('webgl')` 和 `getContext('webgl2')`，在網頁和 worker 裡都有。`transferToImageBitmap()` 把圖交出去，之後畫布是空的（`preserveDrawingBuffer` 也一樣，和 Blink 相同）；context 不見了時丟 `InvalidStateError`。`convertToBlob()`、`createImageBitmap()`、`drawImage()`、`texImage2D()` 讀得到。`transferControlToOffscreen()` 來的還不會到畫面上，那是 4b。

**和原本想的不一樣的**：

- **消息不再說是哪個 canvas**：原本 main thread 收到「某個 `<canvas>` 的 context 有消息」，`OffscreenCanvas` 沒有節點可以說。改成「這個 thread 的 context 有消息」，`dom` 自己有一份清單，全部問一遍（沒有要送什麼，看的是 renderer 這一側記的）。
- **停掉 worker 時不等 GPU**：renderer 結束時會等 worker 的 thread，worker 又可能在等 GPU 畫一個很慢的 shader。所以停掉時它的 context 當場算不見了，等的就醒來。

**測試**：`dom_js`（全部 1,235 個）、`renderer`（479 個）、`dom`、`dom_api`、`webgl`、`viz`、`browser`、`shell` 有關的都過；`shell` 多一個真的跑起來的：網頁有 5 個 context，worker 用 WebGL 2 畫、讀、交出 `ImageBitmap`、再開 4 個把自己的第一個擠掉，網頁的都還在。WPT 的 `html/canvas/offscreen/manual`、`html/canvas/element/manual/imagebitmap`、`workers/semantics` 在清單裡的 53 個測試沒有不該有的結果。

**mutation test**：49 條，都在 overlay 裡跑，48 條抓到，剩的 1 條只差記憶體，寫在 `docs/test-gaps.md`。第一輪沒抓到的補了測試：第二個 context 也要聽到消息、Console 的警告要算在自己的文件上，還有停掉 worker 時真的停掉它的 script（這條原本就沒有東西守著，script 自己等 5 秒結束，測試看不出來）。worker 裡的圖片那條要在 renderer 的 process 裡弄壞才看得到，另外 build 了一次。

### 4b（2026-12-29，同一台）

**做了什麼**：`transferControlToOffscreen()` 來的 canvas，WebGL 畫的圖直接到 Viz（「已決定的事項」第 13 條）。在 main thread 上畫的 `OffscreenCanvas` 也走同一條路。`drawImage()`、`toDataURL()` 讀那個 `<canvas>` 時，拿到 GPU process 裡最新的一張。

**和原本想的不一樣的**：

- **一張要到 GPU 畫完才算不在路上**。原本和頁面的 canvas 一樣，指令做完就算；但頁面的有 frame 擋著，worker 的沒有，GPU 慢的時候沒畫的會越積越多。代價是 GPU 還在畫的時候，`WebGL` 那條 thread 每 1 ms 看一次畫完了沒有。
- **看得到、讀得到的那一張不跟著 worker 走**：worker 停掉之後 `<canvas>` 上還是最後一張，所以 context 收掉、圖留著，直到 `<canvas>` 沒了。留著的也算在一個 process 的上限裡，不夠時先收它們。
- **停掉 worker 時，它的 context 不再算「不見了」**（4a 是這樣做的）：不見了的話，畫面上那一張也會沒有。改成 worker 自己不能再等、不能再畫，別人照樣讀得到。

**查證**：4a 說 Chrome 沒有全部加起來的上限，那時沒有看原始碼。這次看了：Blink 的清單是每個 thread 一份（`webgl_rendering_context_base.cc` 的 `ActiveContexts()`），GPU process 建 context 時也不數有幾個（`gpu_channel.cc` 的 `CreateCommandBuffer`），所以沒有錯。

**量**（release，800 × 600 的 canvas，每個 frame 畫滿一次，shader 一次比一次重；看抓下來的視窗上是多久以前畫的）：

| shader 的迴圈 | 在哪裡畫 | 每秒幾次 `requestAnimationFrame` | 畫面上的是多久以前的（中位數，ms） | GPU process 用的 GPU 記憶體（MiB） |
| --- | --- | --- | --- | --- |
| 1 | worker | 59.8 | 16 | 293 |
| 1 | 頁面 | 59.9 | 16 | 292 |
| 12,000 | worker | 60.1 | 25 | 295 |
| 12,000 | 頁面 | 60.0 | 25 | 298 |
| 20,000 | worker | 47.1 | 48 | 303 |
| 20,000 | 頁面 | 45.2 | 65 | 369 |
| 40,000 | worker | 24.9 | 88 | 303 |
| 40,000 | 頁面 | 22.4 | 125 | 368 |
| 100,000 | worker | 10.3 | 205 | 303 |
| 100,000 | 頁面 | 7.5 | 293 | 366 |

GPU 忙得過來時一樣；忙不過來時，worker 的比頁面自己畫的還新、用的記憶體也少，所以不用再多一道控制（Viz 還沒畫上一張時也不叫 worker 畫）。

**測試**：`viz`（436 個，WebGL 的也用 lavapipe）、`compositor`、`renderer`、`webgl`、`dom`、`dom_api`、`dom_js`、`protocol`、`canvas`、`gl_angle` 全部，`browser` 和 `shell` 有關 canvas、影片、GPU process 的都過。`shell` 多三個真的跑起來的：worker 畫的在頁面上、讀得到、停掉之後還在；網頁的 script 被一個同步的 request 卡住時照樣動；GPU process 換掉後 worker 拿得到新的 context、又畫得出來。WPT 的 `html/canvas/offscreen/manual`、`html/canvas/offscreen/canvas-host`、`html/canvas/element/manual/imagebitmap`、`workers/semantics` 在清單裡的 123 個測試沒有不該有的結果。

**mutation test**：90 條，一次編進去，第一輪抓到 81 條。其他的：

| 沒抓到的 | 怎麼處理 |
| --- | --- |
| 從上面數的圖，讀的時候上下顛倒、一直從第一列讀 | 測試本來就有，那一輪漏跑；補跑時都抓到 |
| 讀回來的圖沒有說是 `display-p3` 的；worker 結束之後 context 沒有收掉；一個 context 只剩畫面上那一張時，等位置的沒有聽到 | 補了測試，都抓到了 |
| 不見了的 context 還說它做完了多少；GPU 畫完了之後再看一次 | 多的檢查，拿掉 |
| worker 的 frame 結束時不把圖交出去 | 要弄壞真的 renderer process 才看得到，另外 build 了一次：`shell` 的三個測試失敗 |
| device 不見之後還一直看 GPU 畫完了沒有 | 等價，記在 `docs/test-gaps.md` |

### 4c（2026-12-29，同一台）

**Khronos 的測試**：`offscreencanvas/`、`textures/webgl_canvas/` 和兩頁 `origin-clean-conformance-offscreencanvas`，WebGL 1 的 21 頁、WebGL 2 的 98 頁，Radeon 和 lavapipe 上都全過，所以從 `scripts/webgl/expected.txt` 拿掉了。`methods-worker` Chrome 160 不過（worker 裡少了函式），我們過。

**找到的問題**：`offscreencanvas-transfer-image-bitmap` 第一次沒過。它在頁面上開 16 個 context，再開 16 個 worker 各一個，再開 16 個 worker 裡的 worker 各一個，一共 48 個，超過一個 process 的 32 個；Chrome 沒有這個上限。改成 64 個（頁面的 16 個加上 12 個 worker 各 4 個）。不拿掉：惡意的網頁可以用它佔 GPU process 的記憶體。

**WPT**：`html/canvas/offscreen/manual`、`imagebitmap` 裡用到 WebGL 的（`offscreencanvas.getcontext`、`transfer.to.imagebitmap`、`resize`、`transferrable`，頁面和 worker 的都有；`imageBitmapRendering-transferFromImageBitmap-webgl`）和 `css/css-transforms/animation/canvas-webgl-translate-in-animation`，加上 `--webgl=any` 時全過。清單上的測試不帶這個開關，所以到第 5 段預設打開時才加進 `tests/wpt/include.txt`。同一次跑的別的測試沒過的，都和 WebGL 無關（SVG 的圖片、影片的顏色、worker 裡的字型、2D context 的 `toneMapping`）。

### 4d（2026-12-29，同一台）

**fuzz**：五個 fuzzer 各跑 5 分鐘、2 個 process（`renderer_to_gpu` 30 萬次，`gpu_to_renderer` 16 萬次），沒有找到問題；4b 加的訊息照型別產生，自動在裡面。隨機的 WebGL 指令在顯示卡上跑 36,000 頁、lavapipe 上 18,000 頁，都過。

**Khronos 的整套**（Radeon）：WebGL 1 過 971 頁裡的 958 頁（3g 是 937），WebGL 2 過 2,865 頁裡的 2,782 頁（3g 是 2,684）。多的剛好是 4c 的 21 頁和 98 頁，沒過的都在 `scripts/webgl/expected.txt`。

**整段的檢查**（整個第 4 段）：

- 整個 workspace 的測試過 11,236 個，1 個沒過：`shell` 的 `whatever_a_renderer_does_each_picture_comes_once_and_goes_back`，解影片的測試。機器很忙時 900 次裡約 40 次不過，4b 之前的版本也一樣，所以不是這一段弄壞的。原因在測試自己：它送出一包會讓驅動失敗的資料，GPU 那一側可能在 `send()` 回來之前就說失敗了，`send()` 直接回錯誤，測試還沒有記下這是它自己弄壞的。改成先記下再看錯誤（2026-12-29，和這份 RFC 無關，自己一個 commit），機器很忙時跑 1,500 次都過。
- 整個 workspace 的 clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` 通過。
- process 邊界：84 個情境和 20 個新的隨機種子都和預期一樣。
- 真視窗的情境（Wayland）：127 份都過；驅動視窗的 pipe 測試和 Wayland 的平台測試也過。
- 沒有在 macOS 和 Windows 上跑過，留到整份 RFC 做完時一起。

### 5a（2026-12-29，同一台）

**做了什麼**：`<img>` 顯示的是 SVG 檔時，`drawImage()`、`createPattern()`、`createImageBitmap()` 和 WebGL 的 texture 都收。

- **2D 的 canvas 照向量畫**：錄的是圖的繪圖指令，不先變成像素，放大之後邊緣還是清楚的（三家都這樣）。`globalAlpha` 或合成模式不是預設的時候，整張圖先畫在一個 layer 上，疊在一起的形狀才不會互相透出來。
- **檔案沒說多大時**照 canvas 的大小（有長寬比的照比例放到最大），和規範、Chrome、WebKit 一樣；Firefox 用 300×150。
- **`createImageBitmap()` 直接畫成要的大小**，不是畫好再縮放。檔案沒說多寬多高、也沒給 `resizeWidth` 和 `resizeHeight` 兩個時是 `InvalidStateError`（Chrome 和 WebKit 也是）。
- **WebGL 的 texture 是 `img.width` × `img.height` 那麼大**。檔案和 `<img>` 都沒說多大時，texture 變成 0×0，而且是 `INVALID_VALUE`：Khronos 的 `tex-image-svg-image-no-natural-width-and-height` 要這樣，Chrome 也是。

**沒有做**：SVG 的 `<image>` 元素當來源（`docs/limitations.md`），Khronos 的測試沒有用到。

**Khronos 的測試**：原本因為 SVG 沒過的 88 頁，Radeon 和 lavapipe 上都過了，從 `scripts/webgl/expected.txt` 拿掉。整套再跑一次（Radeon）：WebGL 1 過 971 頁裡的 968 頁，WebGL 2 過 2,865 頁裡的 2,860 頁，沒過的 8 頁都在清單上。

**WPT**：`html/canvas/element/drawing-images-to-the-canvas/2d.drawImage.svg` 變成過了；加進清單的是 `createImageBitmap-svg-resize` 和 `drawimage_svg_image_with_foreign_object_does_not_taint`。`canvas-createImageBitmap-resize` 的 SVG 那一項不過，也不加進清單：它要 `resizeQuality` 不同時畫出來的不一樣，照向量畫的本來就一樣；Chrome 160 那一項也不過。

**mutation test**：45 條，一次編進去，第一輪抓到 38 條。沒抓到的 7 條都補了測試，重跑都抓到：圖只畫下面那一部分時的位置和高度、高是 0 的圖、什麼都沒畫時不算用過別的來源的圖、別的來源的圖做的 `ImageBitmap`、自己給了大小的 `texImage2D`、`copy` 模式。最後一條原本以為是多的檢查，拿掉之後新的測試才看出來：有裁切時，`copy` 會把裁切外面的也清掉。

**測試**：`gfx`、`canvas`、`dom`、`dom_api`、`dom_js`、`renderer`、`webgl` 全部過；WPT 的 `html/canvas` 清單上的 3,184 項都和預期一樣；整個 workspace 的 clippy、`cargo fmt --check`、八個 `sanity.py` 通過。

### 5b（2026-12-29，同一台）

**做了什麼**：一個 renderer process 的 WebGL 合計最多用 GPU 能用的記憶體的一半（這台是 10.5 GiB）。會配置的指令做之前先算做完是多少，超過就不做，網頁聽到 `OUT_OF_MEMORY`，之前有的都還在，可以繼續畫。

- **自己記，不用 ANGLE 的統計**：它把壓縮的 texture 多算 8 到 16 倍，而且只說得出已經有的（`details.md` 的「GPU 記憶體的上限」）。
- **比 GPU 收得下的還大的**照舊是 ANGLE 說的 `INVALID_VALUE`，和有沒有空間無關。
- **canvas 自己放不下時是 context 不見**：網頁改 `width`、`height` 時沒有地方可以說錯誤，和驅動配置失敗時一樣。
- 不算的有兩種，寫在 `docs/limitations.md`。
- **花多少時間**（release，各 5,000 次，每次幾 µs，誤差約 0.05）：`bufferData` 到同一個緩衝區 0.18 → 0.26，到很多個 0.24–0.32 → 0.32–0.36；16×16 的 `texImage2D` 0.56–0.62 → 0.66–0.70。每次配置多約 0.1 µs，畫的指令不受影響。

**寫的過程中找到的**：

- **網頁同一種錯誤聽到兩次。** 要知道一次配置有沒有失敗，得先把 ANGLE 之前的錯誤收下來；網頁接著又錯一次同一種時，收下來的和 ANGLE 的各有一份，但 OpenGL 同一種只記一個。Khronos 的 `draw_elements` 和 `draw_elements_instanced` 因此不過。改成回答 `getError` 時兩邊合起來算。
- **沒有做的也記了帳**：壓縮的 texture 說資料在緩衝區裡、但沒有綁著緩衝區時，什麼都不會做，也沒有錯誤。隨機指令的測試（留很少空間、檢查有沒有超過）換新的種子時，一半會碰到。
- **可以躲過上限**：平面的 texture 說自己深度是 0 時算成 0 個位元組，ANGLE 根本不看那個數字。後面這兩種都只有惡意的 renderer 才會送。

**Khronos 的整套**（Radeon）：WebGL 1 過 971 頁裡的 968 頁（42 秒），WebGL 2 過 2,865 頁裡的 2,860 頁（414 秒），和這一步之前一樣，沒過的都在清單上。

**隨機指令**：顯示卡上 6,000 頁、lavapipe 上 3,600 頁，五頁裡一頁只留 5,000 個位元組，都過；最後的程式再用新的種子跑 2,400 頁和 1,800 頁，也都過。

**mutation test**：70 條全部抓到。第一輪有 3 條沒抓到（canvas 有多少空間時沒有扣掉別的 context 的、負的大小當成很大的數、把之前的錯誤當成這次分配的），各補了測試。

**測試**：`protocol`、`gl_angle`、`viz_platform`、`webgl`、`viz` 全部過，`renderer` 和 `dom_js` 的 WebGL 測試過；`viz` 的 WebGL 測試也用 lavapipe 跑過。整個 workspace 的 clippy、`cargo fmt --check`、八個 `sanity.py` 通過。`viz_platform` 問 GPU 有多少記憶體的三個平台都有寫，Windows 和 macOS 的只從這台檢查編得過，留到整份 RFC 做完時跑。

### 5c（2026-12-29，同一台）

**做了什麼**（決定 15）：一個網站 2 分鐘內讓 GPU 出錯兩次，就不給它 WebGL，到 2 分鐘過去，或使用者自己重新整理、輸入網址時才再給；所有網站合起來三次時，都不給。

- **每個 context 建之前，GPU process 先問 Browser**，不見了再告訴它。所以 GPU process 突然沒了時，Browser 知道那時哪些網站有 WebGL。網站是 Browser 自己查的，renderer 只說是哪個 local root 要的。
- **網頁聽到的和 Chrome 一樣**：`webglcontextcreationerror` 說「Web page caused context loss and was blocked」。已經打開的頁面不會自己每秒再試，要網頁呼叫 `restoreContext()`，或重新整理。
- **有 WebGL 時的當掉不算進 GPU process 自己的次數**（最近的第 3 次就不再開）。不然網頁可以讓整個瀏覽器退回不用 GPU process。
- **不需要像 Chrome 那樣，給 Khronos 的測試一個關掉它的開關**：我們的每一頁都是工具導覽過去的，算使用者自己去的。

**做的時候改的設計**：原本照 Chrome 分「驅動說是誰造成的」。查了 ANGLE 的程式，它從來不說。它分得出的是另一種：驅動或 ANGLE 自己出錯時，只放棄一個 context，別的照常。所以現在是：

- GPU 整個重置了（`Display::is_lost`）：換一個 GPU process，那時有 WebGL 的網站都記一次。
- 只有一個 context 不見：只記那一個網站，別的網頁不受影響。第一版沒有分，任何一個 context 不見都會換掉整個 GPU process。

**寫的過程中找到的**：shared worker 從第 4 段起就沒有 WebGL。只跑 shared worker 的 process，Browser 不給它通往 GPU process 的通道，因為以前 worker 不畫東西；之前的測試只有 dedicated worker 的。現在給了，也有測試（自己一個 commit）。

**最後審查時找到的**：Browser 聽到「context 不見了」之後才聽到「GPU 重置了」的話，就不知道那時哪些網站有 WebGL，那一次不會記到任何網站。有兩種情形會這樣：Viz 自己的 device 先發現重置時，和 context 正在建的時候。改成先說重置、再說不見；前一種有測試，後一種要驅動剛好在那時放棄，只靠審查。

**Khronos 的整套**（Radeon）：WebGL 1 過 971 頁裡的 968 頁，WebGL 2 過 2,865 頁裡的 2,860 頁，和這一步之前一樣，沒過的都在清單上。

**mutation test**：58 條全部抓到。

**測試**：`protocol`、`gl_angle`、`viz`、`webgl`、`renderer`、`browser` 全部過，`dom_js` 和 `shell` 的 WebGL 測試過；`gl_angle` 和 `viz` 的 WebGL 測試也用 lavapipe 跑過。新的測試在機器很忙時重複跑（`shell` 的 240 次、`viz` 的 60 次）都過。整個 workspace 的 clippy、`cargo fmt --check`、八個 `sanity.py` 通過。

**fuzz**：`test.py browser fuzz` 的五個各跑 5 分鐘，都沒有找到問題。`renderer_to_gpu` 那一個輪到時正好碰上改到一半的程式、編不過，之後自己補跑。

**花多少時間**（release，建一個 context 的中位數）：0.4–0.5 ms，和之前一樣；多問 Browser 一次在誤差裡。

**沒有試的**：真的 GPU 重置（`docs/test-gaps.md`）。Windows 和 macOS 上，只有一個 context 不見的那幾種也還沒有跑過，等整份 RFC 做完時一起。

### 5d：影片變成 texture（2026-12-29，同一台）

照決定 17 做：renderer 只說是哪一張（顯示卡解碼的），或送 Y、U、V 三個平面（CPU 解碼的）；Viz 用自己的 device 換成轉正的 RGB，畫進和 ANGLE 共用的 texture；ANGLE 複製進網頁的。兩邊互相等都是 GPU 在等。怎麼做的在 `docs/architecture.md`。

**花多少時間**（release、headless，`texImage2D(video)`，90 張的中位數，ms；「呼叫」是 script 等的，「全部」到 GPU 做完）：

| 影片 | 之前：呼叫／全部 | 現在 | Chrome 160 |
| --- | --- | --- | --- |
| 1080p，顯示卡解碼（VP9） | 9.5／10.6 | 0.00／1.40–1.50 | 0.10／2.20 |
| 4K，顯示卡解碼（VP9） | 22.3／24.9 | 0.00／3.00 | 0.10／4.60 |
| 1080p，CPU 解碼（VP9） | 6.3／7.8 | 0.90–1.00／2.55–3.60 | |
| 4K，CPU 解碼（VP9） | 18.0／20.7 | 2.20／5.40–5.80 | |
| 1080p60，CPU 解碼（H.264） | | 0.50／1.5–1.6 | 0.00／1.65–1.70 |
| 4K60，CPU 解碼（H.264） | | 1.4–1.9／3.5–4.7 | 0.00／2.9–3.1 |

- Chrome 的影片由誰解碼沒有指定，兩種開關量到的一樣。同一張放進第二個 texture 是 0.00–0.10 ms：不再送、也不再轉換。
- CPU 解碼時 script 等的是把三個平面複製到共用記憶體。
- 這台的 Mesa 現在只有 VP9 的硬體解碼（H.264 的驅動沒有裝），所以顯示卡解碼的只量 VP9。

**哪些用法這樣做**：整張、`UNSIGNED_BYTE` 的 `RGB`、`RGBA`、`TEXTURE_2D`，`texImage2D` 和 `texSubImage2D` 都是；轉過的影片（手機直著拍的）和 `UNPACK_FLIP_Y_WEBGL`、預乘 alpha 也是。其他的照舊用 CPU（`docs/limitations.md`）。Chromium 和 WebKit 快的更少：都只有 `texImage2D`，Chromium 的轉過的不算。

**和 2D canvas 不一樣的地方**：顏色交界的地方，GPU 把四個像素共用的顏色從旁邊平均過去（和螢幕上一樣），2D canvas 取最近的那一個。96×64 的測試影片 6,144 個像素裡有 531 個不同，最多差 82；四個色塊裡面的完全一樣。

**做的時候改的**：

- 平面和 RGB 的圖都算在 context 的記憶體裡（5b 的上限），放不下時不換，網頁在 `texImage2D` 聽到 `OUT_OF_MEMORY`；只有沒有那張圖（解碼器或 GPU process 剛換掉）時什麼都不說。
- Linux 的測試原本用「擋住 Viz 的 queue」看 ANGLE 有沒有等。但 Mesa 要那一次真的送出去才給 sync_file，連測試自己都停住，拿掉等待也看不出。改成讓 GPU 在另一條 queue 上做零點幾秒的事（`SlowWork`），兩個驅動都等它，每一種漏等才抓得到。

**mutation test**：83 條，80 條抓到。第一輪 68 條漏了 13 條：兩條是多餘的程式，拿掉了；補了三個新測試，另外加強六個。剩下 3 條寫進 `docs/test-gaps.md`：換手的 barrier 方向（兩條）和顯示記憶體真的用完時。

**測試**：`gfx`、`media`、`protocol`、`gl_angle`、`viz_platform`、`viz`、`webgl`、`renderer`、`browser` 全部過，`dom_js` 和 `shell` 的 WebGL 測試過；`gl_angle` 和 `viz` 的也用 lavapipe 跑過。整個 workspace 的 clippy、`cargo fmt --check`、八個 `sanity.py` 通過；`gl_angle` 和 `viz_platform` 在 Windows、macOS 的 clippy 也過（只編譯，沒有跑）。

**隨機的**：`webgl::any_commands` 用新的 seed 在 Radeon 和 lavapipe 上各 3,000 頁，沒有問題。fuzz 的 `renderer_to_gpu` 跑 5 分鐘（24.8 萬次），沒有找到問題。

**Khronos 的整套**（Radeon）：WebGL 1 過 971 頁裡的 968 頁，WebGL 2 過 2,865 頁裡的 2,860 頁，和之前一樣。

**macOS 和 Windows 上要看的**（和其他的一起，在 RFC 做完時）：`cargo test -p gl_angle`、`cargo test -p viz_platform`、`cargo test -p viz webgl`（`webgl::videos` 的全部）、`cargo test -p shell webgl`（`a_texture_has_a_videos_picture`）。`viz` 的 `pictures/macos.rs`、`pictures/windows.rs` 的 `lend` 和 `draw` 還沒有編譯過。

### 5e：看不到的 canvas（2026-12-29，同一台）

**找到的問題**：不在頁面上的 canvas 一直畫時，沒有東西讓 GPU 開始做。ANGLE 用 Vulkan 時把指令留著，到交圖、讀像素或 `finish()` 才一次交給驅動。量測時留了 2 秒的份量，交出去超過驅動一次能做的時間，核心把這台筆電的 GPU 重置了一次（幾秒後自己恢復，只有那個 context 不見）。`glFlush` 不夠：同一張圖還在畫時，ANGLE 可以先不送。

**做了什麼**：一個 task 結束時，送過指令、又沒有交圖的 context 多送一則 `WebGlMsg::Submit`。GPU process 收到時建一個 fence，ANGLE 這時一定會送；GPU 做完之前算 1 MiB 在路上（`TASK_ON_THE_WAY`），所以最多落後 16 個 task，再多時網頁等。交了圖的 task 不用送，所以平常每個 frame 畫一次的網頁沒有多做什麼。

**三個平台的 fence 不一樣**：Linux 和 macOS 用 EGL 的；Windows 上 ANGLE 的 Direct3D 11 後端沒有，用 `ID3D11Fence`。問做完了沒有用 `eglGetSyncAttrib`，不用 `eglClientWaitSync`：後者在 Metal 上，沒有現在的 context 時是錯誤。後面這兩件是讀 ANGLE 的程式找到的，這台只編得過 Windows 和 macOS 的 `gl_angle`（clippy），沒有跑。

**量的**（release、headless，每個 frame 畫 25 ms，36 個 frame，各三次；落後是最後一個 frame 之後還要等多久）：

| canvas | 之前 | 現在 | Chrome 160 |
| --- | --- | --- | --- |
| 不在頁面上 | 745–888 ms | 385–409 ms | 943 ms |
| 看得到 | 296–342 ms | 314–336 ms | 99 ms |
| 看得到，真的視窗 | 沒有量 | 9–27 ms | 50–52 ms |

- 真的視窗裡，視窗的 buffer 要等螢幕用完才還，落後自然有上限；headless 沒有螢幕，所以那一列的差別不處理。
- **代價**：沒有交圖的 task，GPU process 每個多約 15 µs（4,000 個 task，每個只畫 5 次：之前每個 6–7 µs，現在 21–22 µs）。網頁只有在落後 16 個時才等得到。

**做的時候改的**：第一版在 frame 中間送指令的那一次也算 task 結束，看得到的 canvas 每個 frame 就會多送一次。分成兩個：交圖之前只送（`send_webgl_commands`），task 真的結束才叫 GPU 開始（`end_webgl_task`）。

**mutation test**：27 條全部抓到，另外手動弄壞 renderer 主執行緒的那一個呼叫，`shell` 的 `what_is_drawn_on_no_page_is_done` 抓得到。

**測試**：`protocol`、`gl_angle`、`viz`、`webgl`、`renderer`、`browser` 全部過，`dom_js` 和 `shell` 的 WebGL 測試過；`gl_angle` 和 `viz` 的也用 lavapipe 跑過。整個 workspace 的 clippy、`cargo fmt --check`、八個 `sanity.py` 通過。

**Khronos 的整套**（Radeon）：WebGL 1 過 971 頁裡的 968 頁，WebGL 2 過 2,865 頁裡的 2,860 頁，和之前一樣。

**fuzz**：`renderer_to_gpu` 跑 5 分鐘（301,578 次），沒有找到問題。

**macOS 和 Windows 上要看的**（和其他的一起，在 RFC 做完時）：`cargo test -p gl_angle` 的 `the_gpu_begins_with_what_is_submitted`、`cargo test -p viz webgl` 的兩個 `a_task_…`，新的 fence 在那裡第一次真的跑到。

### 5e：上傳和啟動（2026-12-29，同一台）

**上傳**（1920×1080，release、headless，各 5 次的中位數；ms，「呼叫」是 script 等的，「全部」到 GPU 做完）：

| | machopo 呼叫 | 全部 | Chrome 160 呼叫 | 全部 |
| --- | --- | --- | --- | --- |
| `bufferData`，8 MB | 0.92 | 0.94 | 0.60 | 0.64 |
| `texImage2D`，陣列 | 0.56 | 0.57 | 0.81 | 0.86 |
| `texSubImage2D`，陣列 | 0.49 | 0.50 | 0.88 | 0.93 |
| 陣列，上下顛倒 | 0.79 | 0.82 | 2.75 | 2.80 |
| `ImageData` | 0.80 | 0.84 | 2.78 | 2.86 |
| `ImageBitmap` | 0.52 | 0.55 | 2.63 | 2.71 |
| `<img>` | 1.53 | 1.57 | 9.19 | 9.31 |
| 2D canvas | 4.46 | 4.50 | 0.02 | 0.62 |
| 64×64，2,000 次，每次 | 0.004 | 0.005 | 0.004 | 0.005 |

多複製的那一次 3c 就沒有了，這裡不用再做什麼。2D canvas 慢，因為我們的由 CPU 畫：每次要拍一份快照、把 alpha 除回去、再放進那一批；Chrome 的本來就在 GPU 上。這要 2D canvas 也在 GPU 上畫才會不一樣，不在這份 RFC。

**啟動**：打開 WebGL 讓第一個畫面晚約 40 ms，其中大部分是 Vulkan 的 loader 載入每一家的驅動。Fedora 裝了 13 個，Viz 的 device 載入一次，ANGLE 自己再載入一次。只載入這台有的 GPU 的（和 lavapipe）就省下來，所以 Browser 啟動 GPU process 時告訴 loader 不要載入別家的（`shell` 的 `gpu_sandbox`）。沒有打開 WebGL 的也快了。

release、headless，輪流各 12 次的中位數，第一個畫面：

| | 之前 | 現在 |
| --- | --- | --- |
| 沒有 WebGL | 101 ms | 87 ms |
| 打開 WebGL | 140 ms | 97 ms |
| 沒有 WebGL，GPU 解影片 | 112 ms | 101 ms |
| 打開 WebGL，GPU 解影片 | 160 ms | 109 ms |

- 打開 WebGL 剩下的代價是約 10 ms、GPU process 約 1 MiB、4 條 thread。原本想讓 VA-API 和 ANGLE 同時打開，剩下的太少，不做。
- shared worker 的 process 現在也有通往 GPU process 的通道，帶著 4 MiB 的共用記憶體；沒有用到時只佔位址，實際的記憶體是 0。
- 只試過這台（AMD，一張 GPU）。Intel、NVIDIA 和兩張 GPU 的電腦只有單元測試。

**mutation test**：8 條全部抓到。第一次 kernel 沒說驅動名字的那一條沒抓到，補了 `a_gpu_whose_driver_the_kernel_doesnt_say_is_one_all_the_same`。

**測試**：`shell` 的 `gpu_sandbox` 和 WebGL 測試過，clippy、`cargo fmt --check`、八個 `sanity.py` 通過。

### 5g：預設打開（2026-12-29，同一台）

`--webgl` 的預設從 `off` 改成 `gpu`。merge 回 `main` 之前還要做完 5f（決定 16，和 RFC 0273 的決定 16）。

**WPT**：`webgl/` 整個、`html/canvas/offscreen/manual` 和 `imagebitmap` 裡用 WebGL 的、`canvas-webgl-translate-in-animation` 加進 `tests/wpt/include.txt`；跑 WPT 時帶 `--webgl=any`，沒有顯示卡的機器也一樣。沒過的只有 2h 的表裡不做的（`label`、`drawingBufferFormat`、`drawingBufferStorage()`、`drawingBufferToneMapping()`）和測試自己重複的成員。Radeon 和 lavapipe 上的結果相同。`paint-timing/first-contentful-canvas-webgl2` 沒有加：它要 Paint Timing，我們沒有。

**情境**：

- `demo-webgl`：`about:demo` 多了一個 WebGL 2 畫的方塊，六面貼著上面那個 2D canvas。轉、停、網頁自己弄掉 context、`about:gpucrash` 換掉 GPU process，之後都接著畫。
- `webgl`：兩個網站的兩個分頁，每頁有三張一直畫的 canvas（頁面、worker、別的網站的 iframe）。看得到的會動，背景的不畫，切回來接著畫。
- 「DOM 和 canvas 同一個 frame 換」由 `shell` 的 `a_page_changes_with_what_it_draws` 守：情境只比得出有沒有變，比不出兩個顏色一不一樣。

**watchdog**：`shell` 的 `a_page_that_keeps_the_gpu_busy_is_ended_by_the_watchdog`。網頁畫 100 次 4096×4096 的重 shader，watchdog 2 秒後說卡住的是 `WebGL`，換一個 GPU process，網頁再畫得出來。只在 lavapipe 上、用一個核心跑：在真的顯示卡上可能帶走整個桌面。同時 20 個、共 60 次都過。

**找到的**：Viz 是 Browser 的 thread 時（`--in-process-gpu`、`--single-process`）網頁沒有 WebGL，之前沒有寫下來；記進 `docs/limitations.md`，兩個情境都用預設的 GPU process。

**mutation test**：watchdog 不看 `WebGL` 這條 thread、預設改回 `off`，兩條都抓到。

**整段的檢查**（整個第 5 段，除了 5f）：

- 整個 workspace 的測試 11,324 個全部通過，13 個照設定跳過。整個 workspace 的 clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` 通過。
- 情境：沒有視窗的 173 個，第一次 `demo-script` 沒過，因為它數 `about:demo` 有幾個按鈕，這裡多了兩個；改了預期，重跑通過。真視窗的（Wayland）129 個都過，驅動視窗的 pipe 測試和 Wayland 的平台測試也過。
- process 邊界：84 個情境和 20 個新的隨機種子都和預期一樣。
- WPT 的 `webgl/`、`html/canvas/`、`<canvas>` 和 `<video>` 的目錄，和 canvas、影片的 reftest，都和預期一樣。
- fuzz 沒有再跑：5c 跑過五個，之後改的只有 renderer 給 GPU process 的訊息，5d 和 5e 各跑過 `renderer_to_gpu`。
- 沒有在 macOS 和 Windows 上跑過（下一節）。

**rebase 到有 RFC 0279 的 `main` 之後**（2026-12-29）：整個 workspace 的測試 11,382 個全部通過，clippy、`cargo fmt --check`、八個 `sanity.py` 通過；沒有視窗的情境 173 個都過；WPT 的 `webgl/`、`html/canvas/`、`resource-timing/` 都和預期一樣。Khronos 的沒有重跑。

### 5f：在 macOS 上（2026-12-29，M4 的 MacBook Air、macOS 26.7.3）

`viz` 的 macOS 部分（影片變成 texture 的 `lend` 和 `draw`）不用改就編得過、測試也過，編不過的只有測試自己的一個型別。第一次跑找到的錯，各一個 commit：

| 錯 | 怎麼發現的 | 網頁會怎樣 | 改成 |
| --- | --- | --- | --- |
| GPU process 的 sandbox 不給問有幾顆 CPU（`hw.ncpu`）。ANGLE 照那個數字開編 shader 的 thread，問不到是 0，一條都不開，工作卻照排 | Khronos 的 `khr-parallel-shader-compile` 沒有回答 | 用 `KHR_parallel_shader_compile` 的網頁（three.js 會用）停住，25 到 50 秒後 watchdog 換掉 GPU process，context 不見。Linux 的兩個驅動都沒有這個擴充，所以沒看到 | profile 多放行 `hw.ncpu`（Chromium 的也放行） |
| 交出去的圖，GPU 還沒畫就說畫完了：Viz 等 ANGLE 是直接對 Metal 的 queue 說的，wgpu 不知道，它自己的又都做完了 | `viz` 的 `what_is_presented_is_on_the_way_till_the_gpu_has_drawn_it`，每次都沒過 | 沒有東西擋住畫得比 GPU 快的 worker，GPU 上越排越多 | 等的後面多交一個空的給 wgpu。Windows 的寫法一樣，一起改了，在那裡也跑過了 |
| 不見了的 context 的 fence 永遠不會做完：ANGLE 不再替它送出任何東西，而 Metal 的 fence 只記在還沒送的那一批裡 | `gl_angle` 的 `the_gpu_begins_with_what_is_submitted` 停在 30 秒 | 不會碰到：`viz` 馬上丟掉那種 fence | context 已經不見時不給 fence |
| 每個 frame 把 60 fps 的影片變成 texture，有的連著拿到兩次、有的拿不到：挑的是「主執行緒開始做這個 frame 時加一個間隔」該出現的那一張，那個時刻每次早晚幾 ms。每個平台都一樣 | 看真的影片（下面） | `texImage2D`、`drawImage` 拿到的影片一頓一頓：在視窗裡是網頁同時有別的工作時，沒有視窗時一直都會（那時 frame 開始的時刻本來就晃）。頁面上的 `<video>` 沒事，那是 Viz 照螢幕更新的時刻挑的 | `BeginFrame` 說這個 frame 什麼時候看得到，照它挑（Chromium 的 `BeginFrameArgs` 也帶著時刻） |
| 測試用的 `HeldQueue` 不能交給別的 thread | `viz` 的測試編不過 | 只有測試 | 說明為什麼可以（`viz_platform` 的 `soundness.md`） |

**測試**（debug，修好之後）：`gl_angle` 85 個、`viz_platform` 49 個、`viz` 462 個（WebGL 的 128 個）、`webgl` 173 個、`browser` 的 WebGL 12 個、`shell` 的 WebGL 和 GPU process 的 sandbox 31 個，全部通過。修好之前沒過的只有表裡那幾個。fence、共用 texture 和影片的測試另外各重跑 8 到 40 次，都過。

全部改完之後跑了整個 workspace 的測試：只有兩個不過，都和這個分支無關，在 macOS 上本來就不穩，還沒有修：

- `renderer` 的 `resource_timing::tests::a_loads_times`：整個 crate 一起跑時 4 次有 3 次不過，單獨跑 200 次都過。它先讀 `Instant` 再讀 `TimeTicks` 來換算開始的時刻，兩次之間過了多久，算出來就早多久，而測試一點誤差都不容許。
- `shell` 的 `a_gpu_process_has_only_the_listed_part_of_its_browsers_environment`：`sunaba` 的 `macos::environment` 用空字串判斷環境變數到哪裡為止。總長度剛好對齊 8 時系統不補空字串，後面系統自己的字串（`pfz`、`stack_guard`……）就被當成環境變數。把一個變數一次加長一個字，每 8 種長度有 2 種不過。只有測試用到這個函式。

整個 workspace 的 clippy、`cargo fmt --check` 和八個 `sanity.py` 通過。

**擴充**：WebGL 1 有 38 個、WebGL 2 有 36 個，和 Chrome 160 在這台上的一樣，只少不給網頁的計時（`docs/limitations.md`）。Linux 沒有的 5 個都有；能畫到 `RGB32F`（WebGL 1 的 `RGB` 加 `FLOAT`）的，兩邊也一樣。

**Khronos 的整套**（都是修好之後的 machopo，WebGL 1 用 `perf`、WebGL 2 用 debug；Chrome 160 在同一台）：

| | machopo | Chrome |
| --- | --- | --- |
| WebGL 1（971 頁） | 969 | 968 |
| WebGL 2（2,865 頁） | 2,861 | 2,858 |

- Chrome 過而我們沒過的只有 `exif-orientation` 和 `tex-image-10bpc`，兩個都在清單上、寫了理由。兩邊都沒過的是 `shader-with-double-underscore` 和 `immutable-tex-render-feedback`。
- 反過來 Chrome 沒過而我們過的：`offscreencanvas` 的四頁（worker 裡少了函式）和 `drawingbuffer-storage-test`。
- 只有 macOS 不過的沒有。`angle-instanced-arrays-out-of-bounds` 在這台上兩邊都過，`expected.txt` 改成看驅動。
- Chrome 的 WebGL 2 整套過 2,857 頁，`basic_types_separate_triangles` 在電腦忙的時候 30 秒沒有回應，單獨重跑 8 秒就過。
- 用 Chrome 跑時 macOS 會跳出要鑰匙圈的對話框，沒有人回答就每一頁都停住：`test.py webgl --browser chrome` 現在給它假的鑰匙圈。

**情境**：`test.py scenarios webgl` 的 4 次都過；`--window` 的 2 個（`webgl`、`demo-webgl`）也過，截圖看過。螢幕鎖著、關著時 macOS 不畫視窗，`--window` 要等解鎖才能跑。

**真的影片，沒有視窗**（1080p60 的 H.264，20 秒，每張畫著自己的號碼；每個 frame `texImage2D(video)` 再畫滿 1920×1080 的 canvas，用 `readPixels` 進 buffer 讀回號碼。讀得到的有 1,193 到 1,195 張；`perf` 和 debug 的都有，看到的一樣）：

| | 看到幾張 | 連著兩個 frame 同一張 | `texImage2D` 中位數／最多（ms） |
| --- | --- | --- | --- |
| 修好之前，顯示卡解碼（4 次） | 868–997 | 198–327 | 0.00／0.30 |
| 修好之前，CPU 解碼 | 1,116 | 80 | |
| 修好之後，顯示卡解碼（7 次） | 1,195 六次、1,194 一次 | 0 | 0.00／0.20 |
| 修好之後，CPU 解碼 | 1,194（共 1,194） | 2 | 0.00／0.10 |
| Chrome 160（2 次） | 1,177、1,195 | 19、1 | 0.20–0.30／0.50 |

- 都是每秒 60 個 frame，解碼器沒有丟。少的那一張是一次 35 ms 的 frame。
- 不讀號碼的，修好之前有一次 176 ms 的停頓，不知道為什麼；修好之後跑三次，最長的 frame 是 23 ms。

**真的影片，在視窗裡**（同一頁，60 Hz 的螢幕）：不頓。整段播一次的，`perf` 兩次、debug 三次：每秒 60 個 frame，1,195 張都看到（一次因為有一個 33 ms 的 frame 少兩張）；Chrome 兩次也都看到。這樣修好之前也一樣（debug 4 次都沒有少），因為網頁沒有別的事時，frame 開始的時刻在視窗裡很平均。

跳不跳要看影片的時間和螢幕更新差多少，播一次只碰到一種。所以另外從頭播 12 輪、每輪晚一點開始、各看 2.8 秒（共約 1,643 張），網頁同時做別的事（每 0 到 12 ms 來一個 0 到 8 ms 的工作）：

| | 沒看到的張數 | 有跳的輪數（12 輪裡） |
| --- | --- | --- |
| 修好之前（2 次） | 58、117 | 7、6 |
| 修好之後（2 次） | 0、0 | 0、0 |
| Chrome 160（1 次） | 390 | 12 |

- 網頁閒著時，修好前後都是 0（各 1 次）。
- 還是可能跳：影片的時間慢慢滑過螢幕更新的時刻時，頁面拿到的沒有 Viz 挑圖時的那 1 ms 偏移。修好之後、網頁忙著時整段播兩次，有一次少 9 張（共 1,194 張），應該就是這個（`docs/limitations.md`）。

**隨機的**：`webgl::any_commands` 用新的 seed 跑了 4,740 頁。第一次跑到第 840 頁左右時有一頁的 context 不見：transform feedback 進行中，`drawArrays` 的 `first` 是 19 億，ANGLE 的 Metal 後端算出來的寫入位置放不進 32 位元，說 `OUT_OF_MEMORY`，context 就沒了。Chrome 在這台上也一樣。測試在 macOS 上改成不給那麼大的 `first`，也寫進 `docs/limitations.md`。

**mutation test**：15 條全部抓到：修正的 7 條（其中三條是測試停住，WebGL 等不到回答）、影片時刻的 8 條。後面那 8 條第一輪漏了 3 條，補強了兩個測試。`seen_at` 的接線由 `shell` 的 `script_has_the_picture_that_is_seen_when_viz_says` 守著。`docs/test-gaps.md` 原本有一列說「拿掉 fence 的 `GL_SYNC_FLUSH_COMMANDS_BIT` 看不出來」，在 macOS 上會停住，刪掉了。

### 5f：在 Windows 上（2026-12-29，Windows 11、RX 7900 XTX）

`viz` 的 Windows 部分第一次就編得過。第一次跑 `gl_angle` 有 1 個、`viz` 有 5 個測試沒過，Khronos 的有兩頁是我們的錯。找到的，各一個 commit：

| 錯 | 怎麼發現的 | 網頁會怎樣 | 改成 |
| --- | --- | --- | --- |
| 影片變成 sRGB 的 texture（`SRGB8`、`SRGB8_ALPHA8`）時一直是第一張。ANGLE 的 Direct3D 11 後端在 CPU 上複製到這些格式，把來源讀一份留著，不知道 Viz 又畫了新的進去；之後複製到別的格式時，還把那一份舊的寫回共用的 texture | Khronos 的 `tex-2d-srgb8-rgb-unsigned_byte`、`tex-2d-srgb8_alpha8-rgba-unsigned_byte` | 影片停在第一張 | 讀過之後再畫新的時，把同一塊記憶體再交給 ANGLE 一次（`gl_angle` 的 `is_drawn_to`） |
| `bufferData` 說的大小超過 2 GiB 時 context 不見：Direct3D 沒有那麼大的緩衝區 | `webgl::any_commands` | 兩次之後整個網站沒有 WebGL | 送出去之前就是 `INVALID_OPERATION`，和 Chrome 一樣 |
| 交出去的圖，GPU 還沒畫就說畫完了 | `what_is_presented_is_on_the_way_till_the_gpu_has_drawn_it` | 和 macOS 上的同一個，在那裡修了。這裡跑過，會過；拿掉那一段就不過 | |
| 測試自己的假設：取樣的位置差 1/1024（Direct3D 只分到 1/256）、沒有寫 `gl_PointSize`、`glFinish` 之後馬上問 `ID3D11Fence`、用 5-6-5 讀 GPU 存成四個位元組的 texture | `gl_angle` 1 個、`viz` 3 個測試 | 只有測試 | 各自改好 |

**和解影片的共用 device**（RFC 0273 的決定 16）：`VideoDecoders::d3d11_device` 給解 H.264 的那一個，`WebGl::open_beside` 讓 ANGLE 用它畫；沒有的時候（驅動不解 H.264、`--disable-accelerated-video-decode`、WARP）照舊另外開一個。`d3dcompiler_47.dll` 改成自己載入（`load_shader_compiler`），和用哪一個 device 無關。解影片的那一個改成先要 feature level 11.1，不說的話 Direct3D 只給 11.0，ANGLE 會少東西。`viz` 的 WebGL 測試現在全部在共用的 device 上跑，`webgl_sandbox_windows` 也是；`gl_angle` 的測試讓另一條 thread 一直用同一個 device 複製 texture，ANGLE 同時畫 500 次，兩邊都對。

啟動（release、headless，rebase 之後輪流各 11 次的中位數；之前量的 15 次差不到 4 ms）：

| | 第一個畫面 | GPU process 自己的記憶體 |
| --- | --- | --- |
| 之前：兩個 device | 258 ms | 428 MiB |
| **現在：共用一個** | 228 ms | 396 MiB |
| `--webgl off` | 226 ms | 396 MiB |
| `--disable-accelerated-video-decode`：只有 ANGLE 的 | 225 ms | 398 MiB |
| 兩個都給：一個都不開 | 189 ms | 366 MiB |

共用之後，WebGL 預設打開對啟動沒有多花什麼。

**擴充**：WebGL 1 有 34 個、WebGL 2 有 31 個，比 Chrome 160 在這台上的少計時的和 `OVR_multiview2`，都是決定不做的（`docs/limitations.md`）。`gl.MAX_…` 這些數字全部一樣，能不能畫到 `RGB32F` 也一樣（不能）。

**Khronos 的整套**（debug 的 machopo，全部修好、rebase 之後跑的；Chrome 160 在同一台；各 4 個同時跑）：

| | machopo | Chrome |
| --- | --- | --- |
| WebGL 1（971 頁） | 968 | 967 |
| WebGL 2（2,865 頁） | 2,855 | 2,850 |

- Chrome 過而我們沒過的只有 `exif-orientation` 和 `tex-image-10bpc`，都在清單上、寫了理由。
- 只有 Windows 不過的有六頁，Chrome 也不過，每一頁過幾項、沒過幾項都一樣，是 ANGLE 的 Direct3D 11 後端：`expected.txt` 現在可以寫是哪個系統的（`linux`、`macos`、`windows`）。
- 跑整套時不用顯示卡解影片，所以 ANGLE 用的是另外開的 device。

**情境**：`test.py scenarios webgl` 的 4 次、`--window` 的 2 次都過，截圖看過。

**隨機的**：`webgl::any_commands` 跑了 4,800 頁。沒過的只有兩種，都是 Direct3D 收不了的數字：上面的 `bufferData`，和 `drawArrays` 的 `first` 有好幾億、第一個頂點的位置放不進 32 位元，這種 Chrome 的 context 也不見（用同一段 script 試過；寫進 `docs/limitations.md`）。測試不把後面這種算成錯。

**測試**（debug，rebase 到 macOS 的修正之後）：整個 workspace 11,368 個全部通過，clippy、`cargo fmt --check` 和八個 `sanity.py` 通過。`viz` 的在沒有顯示卡時（`MACHOPO_GPU_ADAPTER=cpu`，用 WARP）和 `webgl_sandbox_windows` 在兩種上也都過。改到的 crate 用 Linux 和 macOS 的 target 檢查過型別。

**mutation test**：14 條，抓到 13 條，其中兩條第一次漏掉（說沒有解影片的 device 時，測試照樣過），補強了測試。沒抓到的是問 fence 時不順便送出（`GL_SYNC_FLUSH_COMMANDS_BIT`）：在 macOS 上抓得到。

**真的影片，由 CPU 解**（1080p60 的 H.264，14 秒，真的視窗，60 Hz 的螢幕，release）：影片自己放、每個 frame 變成 texture 再畫、旁邊另一個網站的 iframe 一直編 220 行的 shader（一個約 100 ms），三種都看到 840 張裡的 829 或 830 張；停了兩次更新的有 10 到 18 張，最久 35 ms，影片自己放時就有這麼多。頁面的 frame 間隔都在 20 ms 以內，只有變成 texture 的那次有一個 38 ms 的。各跑一次。

**變成 sRGB 的 texture**：1080p 每張約 16 ms，RGBA 的不到 0.1 ms；同一台的 Chrome 約 21 ms，原因一樣。

**真的影片，由顯示卡解**（同一段影片、真的視窗，共用之前和之後的 release，各一次；解碼器和 ANGLE 這時才真的用同一個 device）。每一格是 840 張裡沒看到幾張、最久停多久：

| 旁邊在做什麼 | 各自的 device | 共用 |
| --- | --- | --- |
| 沒事 | 1，26 ms | 2，29 ms |
| 同一頁每個 frame 把影片變成 texture | 2，33 ms | 1，27 ms |
| 別的網站一個接一個編 60 行的 shader | 沒有量 | 2，28 ms |
| 同上，120 行 | 沒有量 | 1，沒有停 |
| 同上，220 行 | 1，沒有停 | **14，50 ms** |
| 同上，400 行 | 1，沒有停 | **143，117 ms** |
| 變成 texture，別的網站同時編 220 行的 | 沒有量 | 19，61 ms（第一次整個停住：下面的錯，這是修好之後的） |

- **一直編大的 shader 時會頓**，是共用造成的：驅動編的時候拿著 context 的鎖，解碼器拿一張解好的圖平常 0.1 ms，這時最久等 53 ms（220 行）和 108 ms（400 行），各自的 device 時最久 7 ms。先解好的 4 張撐不過去。
- **120 行以內的不會**，不停地編也一樣：最久等 16 ms（60 行）和 34 ms（120 行），先解好的撐得過去。和 RFC 0273 的決定 16 估的一樣，所以照那一條繼續共用，沒有多解幾張，也沒有改回各自一個。
- 這些 iframe 是故意的：不停地編從來沒有編過的 shader。一般的網頁多半在載入時編一次。

**找到的錯：GPU process 自己等自己**，和共用無關，三個平台都是同一段。影片的圖變成 texture 之後，要等 GPU 讀完才還給解碼器；留著的是整個 image。網頁和 Viz 都先放手時，發現 GPU 讀完的那條 thread 放掉最後一份，image 又要拿 `submit_lock` 去等 GPU。wgpu 在 `submit` 裡看 GPU 做完了沒有，那時 `submit_lock` 就在這條 thread 自己手上，於是永遠停住：視窗不動，30 到 60 秒後 watchdog 換掉 GPU process。只有顯示卡解的、頁面上也在放的影片會，所以 CPU 解的那些測試都看不到；別的網站在編 shader 時 GPU 讀得晚，才容易碰上。改成留著的是 image 時直接放手，它自己本來就會等 GPU（`PictureToRead::drop_once_read`）。測試 `a_picture_whose_image_is_gone_goes_back_as_viz_submits` 在修之前停住，修好之後過；弄壞它的 4 條 mutant 都抓到。改的只有 `viz`：它的 467 個測試、`shell` 的 WebGL 和影片的測試都過。

**同一頁的 frame 會晚**：所有網頁的 WebGL 在同一條 thread 上，別的網站編 220 行的 shader 時，把影片變成 texture 的那一頁 14 秒裡有 128 個 frame 超過 25 ms，最久 121 ms（CPU 解時量的）；它的 `<video>` 沒有因此多停。寫進 `docs/limitations.md`。

**平常不跑的、用顯示卡解碼的測試**：`shell` 的 `accelerated_video` 和 `viz` 的 `by_the_gpu` 裡的五個，一個一個跑，都過：在共用的 device 上解的 H.264（和 D3D12 的 VP9），每個 pixel 都和 CPU 解的一樣，中途換大小、從中間開始也是。

**沒有跑的**：`by_the_gpu` 的 `as_many_decoders_as_there_may_be_decode_at_once`，它同時開到能開的上限（VP9 是 32 個）。

### 5f：Linux 的 CI（2026-12-30）

三個平台都做完之後，CI（Ubuntu 24.04，lavapipe，Mesa 25.2.8）上有三個測試不過，在開發用的 Linux（Mesa 26.3.2）上都過。都是測試的問題，產品的程式沒有改：

| 測試 | 為什麼 | 改成 |
| --- | --- | --- |
| `shell` 的 `a_page_has_its_shaders_compiled_beside_it` | 在 macOS 上加的，一定要有 `KHR_parallel_shader_compile`，Linux 的兩個驅動都沒有 | Linux 上沒有那個擴充時不問 |
| `shell` 的 `a_page_that_keeps_the_gpu_busy_is_ended_by_the_watchdog` | 畫布 4096×4096，加上替 lavapipe 多留的 3 列，比 64 MiB 多一點。配不出來（`VK_ERROR_OUT_OF_DEVICE_MEMORY`），context 不見，GPU 沒有忙到 | 畫布改成 2048×2048；不過的時候說網頁有沒有忙到，和 machopo 的記錄 |
| `viz` 的 `pixels_are_read_to_a_buffer` | 每個 pixel 有好幾個 sample 時，這一版的 lavapipe 用 scissor 清的多蓋到左邊半個 pixel。讀進 buffer 的位置都對 | 和畫布上真的有的比 |

- 最後一個原本看不到錯在哪：`viz` 的測試在 ANGLE 的 thread 上發現的錯，印成開那條 thread 的測試的，而那個測試過了。現在印在發現的測試上。
- 4096×4096 的寫進 `docs/limitations.md`：只有在 CPU 上畫（`--webgl any`）時會。
- 改過的 `pixels_are_read_to_a_buffer` 跑了 4 條 mutant（沒有先合起 sample、不照排法、錯一欄、不看 offset），都抓到。

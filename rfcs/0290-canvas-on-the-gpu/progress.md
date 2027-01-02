# RFC 0290 的進度：用 GPU 畫 2D 的 canvas

<!-- 設計理由寫在 README.md，支撐決定的查證和量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2027-01-01
完成日期：2027-01-02（Linux：Radeon 890M 和 lavapipe；macOS 26：M4；Windows 11：RX 7900 XTX。接到最新的 `main` 之後的整份檢查只在 Linux 上跑）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 0 原型（不合併） | ✅ | 2027-01-01 |
| 1 頁面裡的畫布 | ✅ | 2027-01-01 |
| 1a　fork：內建的混色，每種底都對 | ✅ | 2027-01-01 |
| 1b　`raster`：把畫布錄下來的指令算成 GPU 的形狀 | ✅ | 2027-01-01 |
| 1c　`protocol` 和 `viz`：送過去、檢查、畫在畫布上、算記憶體 | ✅ | 2027-01-01 |
| 1d　`renderer` 和 `compositor`：哪些用 GPU、自己的 layer、太大的一格分段 | ✅ | 2027-01-01 |
| 1e　讀回，兩邊搬來搬去 | ✅ | 2027-01-01 |
| 1f　GPU process 換掉：清空、`contextlost` 和 `contextrestored` | ✅ | 2027-01-01 |
| 1g　很多重疊的 `multiply` 這類 | ✅ | 2027-01-01 |
| 1h　收尾：效果的測試、`bench.py canvas`、重新量、整個階段的檢查 | ✅ | 2027-01-01 |
| 2 來源：都不讀回來 | ✅ | 2027-01-01 |
| 2a　另一個畫布；畫布的圖片改成屬於整個 renderer process | ✅ | 2027-01-01 |
| 2b　硬體解碼的影片 | ✅ | 2027-01-01 |
| 2c　WebGL 畫到 2D 的畫布 | ✅ | 2027-01-01 |
| 2d　2D 的畫布當 WebGL 的 texture | ✅ | 2027-01-01 |
| 2e　小的畫布畫了 GPU 上的東西時，改用 GPU | ✅ | 2027-01-01 |
| 2f　收尾：`bench.py canvas`、整個階段的檢查 | ✅ | 2027-01-01 |
| 3 worker 的 `OffscreenCanvas` | ✅ | 2027-01-01 |
| 3a　`OffscreenCanvas` 由 GPU 畫，在 worker 裡和 main thread 上都是；每個 worker 自己的 `CanvasRaster` thread | ✅ | 2027-01-01 |
| 3b　畫好的直接給 Viz，不經過頁面的 main thread | ✅ | 2027-01-01 |
| 3c　worker 裡的來源也不讀回來：WebGL、`ImageBitmap`；`bitmaprenderer` 直接顯示 | ✅ | 2027-01-01 |
| 3d　收尾：`bench.py canvas`、整個階段的檢查 | ✅ | 2027-01-01 |
| 4 記憶體和三個平台 | ✅ | 2027-01-02 |
| 4a　一個網頁的上限照電腦的記憶體；所有的合計用完時不會一直重畫 | ✅ | 2027-01-01 |
| 4b　看不到的分頁放掉備用的 texture；備用的留多少 | ✅ | 2027-01-02 |
| 4c　畫布周圍的內容自己一層時，範圍對齊到 64 像素 | ✅ | 2027-01-02 |
| 4d　用電池時的耗電，macOS 和 Windows | ✅ | 2027-01-02 |
| 4e　預設打開，拿掉 `--gpu-canvas` | ✅ | 2027-01-02 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 頁面裡的畫布 | 頁面裡的畫布用 GPU 畫，和用 CPU 畫的一樣：漸層、文字、圖片、混色、沒有 alpha 的、放大的、一次畫幾萬筆的、每格重來的 | `cargo test -p shell --test it gpu_raster::the_gpu_process_draws_canvases_as_the_cpu_does` |
| | 讀回來的和 CPU 畫的一樣：`getImageData()` 一次和很多次、比一塊大的、`toDataURL()`、`toBlob()`、`createImageBitmap()`、畫到別的畫布（大的、小的、當圖案）、頁面一載入就畫的 | `cargo test -p shell --test it gpu_raster::pages_read_the_canvases_that_the_gpu_process_draws` |
| | 網頁的效果蓋到 GPU 畫的畫布，和蓋到 CPU 畫的一樣：`opacity`、`filter`、`mask`、混色、`clip-path`、圓角、捲動、透視、上面有 `backdrop-filter` | `cargo test -p shell --test it gpu_raster::effects_are_on_the_canvases_that_the_gpu_process_draws` |
| | GPU process 當掉時，它畫的畫布清空，網頁和 worker 聽到 `contextlost` 和 `contextrestored`，重畫後和原來一樣；CPU 畫的還在 | `cargo test -p shell --test it gpu_raster::canvases_are_lost_with_the_gpu_process` |
| 來源 | 畫布畫到別的畫布，和 CPU 畫的一樣，一次都不讀回來：原樣、一部分、縮很小、當圖案、畫到自己、不在頁面上的、同源 `<iframe>` 裡的，還有已經關掉的視窗的（用 `ImageBitmap` 和圖案留著） | `cargo test -p shell --test it gpu_raster::canvases_are_drawn_on_others_where_they_are` |
| | 影片畫到用 GPU 的畫布：CPU 解碼的和 CPU 畫的一樣；顯示卡解碼的也一樣（顏色的邊緣除外），而且一次都不讀回來 | `cargo test -p shell --test it gpu_raster::canvases_are_drawn_with_videos`；顯示卡解碼的要手動跑：`cargo test -p shell --test it gpu_raster::canvases_are_drawn_with_the_gpus_videos_where_they_are -- --ignored` |
| | WebGL 畫的畫到 2D 的畫布，和 CPU 畫的一樣，一次都不讀回來 | `cargo test -p shell --test it gpu_raster::canvases_are_drawn_with_what_webgl_drew_where_it_is` |
| | 2D 的畫布當 WebGL 的 texture，和讀成像素的一樣，兩種畫布都不讀回來 | `cargo test -p shell --test it gpu_raster::webgl_has_textures_of_canvases_where_they_are` |
| | 小的畫布畫了 GPU 上的東西，也不讀回來 | `cargo test -p shell --test it gpu_raster::small_canvases_are_drawn_with_what_the_gpu_process_has_where_it_is` |
| worker | worker 裡 2D 和 WebGL 互相畫、畫好的用 `ImageBitmap` 送給頁面放到 `bitmaprenderer` 上、worker 自己的 `bitmaprenderer`，和 CPU 畫的一樣，一次都不讀回來 | `cargo test -p shell --test it gpu_raster::what_a_worker_draws_is_shown_where_it_is` |
| | worker 畫的，頁面忙的時候照樣換上畫面；頁面自己的 `OffscreenCanvas` 換圖時，頁面不用跟著交 frame | `cargo test -p shell --test it gpu_raster::a_workers_canvas_is_shown_past_its_page` |
| 混色 | 27 種模式，配上有沒有 alpha、五種畫的東西、三種剪裁 | `cargo test -p raster gpu`，有顯示卡和 lavapipe 各一次 |
| | fork 內建的混色 | fork 的 `README.machopo.md` 的「Tests」 |
| 記憶體 | 一個網頁的上限；看不到的分頁每個畫布留一張；關掉之後都還；合計用完時不會一直重畫 | `cargo test -p viz`、`cargo test -p compositor`；占多少用手量（`details.md` 的「看不到的分頁留著多少」） |
| 安全 | renderer 亂送也不會讓 GPU process 出事 | `cargo test -p viz gpu_raster`；`python3 scripts/test.py browser fuzz` 的 `renderer_to_gpu` |
| 預設 | 有顯示卡時由它畫，`--gpu-raster=off` 時不是 | `cargo test -p shell --bin machopo` 的 `a_gpu_draws_the_pages_tiles_unless_told_not_to`；`python3 scripts/viz_mode_test.py` |
| 速度 | 由 CPU 畫、由 GPU 畫和 Chrome 各花多少 | `python3 scripts/bench.py canvas` |

## 做過的檢查

2027-01-01 和 01-02。Linux 是 Framework 筆電（Ryzen AI 9 HX 370、Radeon 890M，Fedora 45，Mesa 的 RADV，也用 lavapipe 跑），macOS 是 MacBook Air（M4，24 GB；macOS 26.7.3），Windows 是桌機（Core i9-13900K，64 GB，Radeon RX 7900 XTX，3840×2160；Windows 11）。

**測試**

| 平台 | 跑了什麼 | 結果 |
| --- | --- | --- |
| Linux，接到 `main` 的 `5d8a62239` 之後、預設打開的程式 | `cargo test --workspace` | 12,878 個通過、0 個失敗、14 個略過 |
| macOS，預設打開之前 | `gfx`、`canvas`、`protocol`、`webgl`、`compositor`、`raster`、`renderer`、`viz`、`browser`、`dom`、`dom_js`、`shell` | 6,746 個都過 |
| Windows，同上 | `cargo test --workspace` | 12,780 個通過、0 個失敗、13 個略過 |
| Linux 和 macOS，手動 | 顯示卡解碼的影片畫到畫布（平常略過） | 都過 |
| Linux，最後的程式 | 格式、clippy、`protocol_overview.py --check`、八項 `sanity.py`、`ci.py patches --check` | 都過 |

- **process 邊界**：84 個情境和 20 個新的 seed，每段做完在 Linux 上各跑一次，都和預期一樣。
- **fuzz**：五個目標，每次動到訊息都各跑 3 分鐘，沒有找到問題；接到最新的 `main` 之後又跑一次，也沒有。
- **fork 自己的測試**，最後的版本，lavapipe：`vello_common`、`vello_cpu`、`vello_gpu`、`glifo` 都過；`vello_tests` 7,206 個，直接畫和拆成兩半畫各一次，都過。給瀏覽器用的 WebGL 那一版編得過，沒有跑。
- **reftest 和 WPT**：由 CPU 畫時，`html/canvas/element`、`html/canvas/offscreen`、`the-canvas-element` 和 `imagebitmap-renderingcontext` 共 3,473 項，和 reftest 的 `canvas`、`effects`、`images`，都和預期一樣。它們的畫布幾乎都比 128×128 小，平常測不到 GPU 這條路，所以每一段都把下限暫時改成 1 再跑一次，由 GPU 畫了約 1,300 次，也沒有和預期不同的，跑完還原。
- **預設打開的程式**：reftest 的 `canvas` 15 個，由 CPU 畫和 `--gpu-raster` 都過；`viz_mode_test.py` 8 個和 `canvas_test.py` 4 個都過。
- **和 CPU 畫的差多少**，滿分 255：
  - 27 種混色大部分最多差 4。例外是 `lighter` 的邊緣，最多 64（CPU 先夾到白色再乘上蓋到多少，GPU 反過來，和 Skia 一樣），和 `color-dodge`、`color-burn` 畫半透明的圖片，最多 40（要除以一個可能接近 0 的數）。
  - 畫布畫到畫布最多差 5，WebGL 的 2，當 WebGL 的 texture 5，小的畫布 6。顯示卡解碼的影片平均差 0.5 到 0.7，在顏色的邊緣最多 94：CPU 取最近的顏色，GPU 平均。
  - `clip-path` 是圓形時，邊緣那一圈最多差 25；圓角的弧線上最多 16。兩邊算邊緣的方法不同，影片和 WebGL 的畫布本來就這樣。
- **層的範圍從 256 改成 64**（4c）：受影響的 reftest 71 個都過；WPT 2,946 個裡失敗 3 個 `filter-effects` 的，以前就這樣。100 張畫布夾著文字的一頁，renderer 的圖從 234 變成 162 MiB；錄下來的 Stripe 和 MDN，捲動沒有變慢，改視窗大小時 64 次更新合計多 6 ms。
- **真的視窗**：
  - macOS，使用者看過：一頁 48 張畫布，捲動、縮放、改視窗大小、切分頁都正常；用滑鼠在和視窗一樣大的畫布上畫，20 多秒裡沒有一格超過 25 ms。
  - Windows，由程式操作：一頁 96 張，捲動、縮放、改大小、切分頁、縮到最小再回來，邊做邊截圖三輪、每輪約 1,200 張，沒有空白的畫布。故意留一個沒畫的對照組都抓得到。切分頁時有一格是白的，由 CPU 畫也一樣（`docs/limitations.md`）。
- **顯示卡的記憶體會不會用完**：Windows 那台一個網頁的上限（15.9 GiB）加上正在用的，比顯示卡的 24 GiB 少，一個網頁用不完，所以沒有試。所有網頁合計的上限比顯示卡多，那時的處理在 `details.md` 的「超過上限時」。

**mutation test**：約 650 個，第一輪抓到九成。漏的大多補了測試，約十個是多餘的程式，拿掉了；只剩一個抓不到，要兩條 thread 剛好撞在一起，記在 `docs/test-gaps.md`。漏最多的是混色（36 個漏 9 個）、讀回和畫布畫到畫布（各 7 個）。

**原型**（第 0 段，不合併）：四條標準都過（「已決定的事項」第 4 條）。CPU 時間的中位數是 0.20 倍，最差的 `lighter` 是 0.45 倍，3840×2178 上六種都有 60 fps；fork 多 238 行、少 77 行，不含測試。

**不穩定的測試**：

- `raster` 比畫面的測試在 Radeon 上很多個一起跑時，約一成會有一到三個像素取到隔壁的顏色，不畫畫布的也會；一次只跑一個，300 次都沒有，lavapipe 上也沒有。應該是驅動的問題：`RADV_DEBUG=novrsflatshading` 關掉它的一個加速之後，1,500 次都沒有。還沒回報 Mesa。
- `shell` 的 `devtools::what_a_task_leaves_for_the_browser_goes_as_it_ends`（假設走網路的比 blob 先到）和 `event_loop::a_parser_parses_on_while_responses_keep_coming`，機器很忙時各失敗過，RFC 0282 也記過，沒有改。
- `shell` 的 `devtools_lifecycle::the_lifecycle_so_far_is_told_as_it_is_turned_on`：晚到的 `networkIdle` 落在收掉事件和 `Page.disable` 之間。改成先關掉再收，288 次都過。
- `browser` 的 `video_element::a_flash_is_seen_as_its_beep_is_heard`：兩個 MP4 各數到 5 次閃光，應該是 4；單獨跑和把 CPU 占滿跑都沒有重現。讀程式的推測是測試把收回的畫面也算進去。
- `browser` 的 `render_process_host::tests::a_sync_loads_body_…` 和 `audio_element::what_an_element_plays_is_heard_to_its_end`：好幾個測試程式同時跑時各失敗過一次，單獨跑都過。
- 測試自己的錯，都改了：兩個 process 不一定照順序聽到「可以畫了」；旋轉過的圖片每個驅動選的像素不同，容許的從 15 個改成 24 個（CI 上失敗過）；讀像素的 thread 先回答、後放掉圖，下一張畫布有時由 CPU 畫（真的網頁也碰得到，CI 上失敗過）；`made_messages_have_tiles_drawn` 湊不出要的訊息；Linux 上兩個測試同時各開一個裝置，EGL 不接受。

## 找到的問題

畫布由 GPU 畫才碰到的，都修了：

- **視窗關掉時，它排著還沒畫的畫布被丟掉**，別的視窗拿著它的圖，畫出來是空白。改成畫完才結束。
- **漸層的顏色每格都變的畫布，一陣子之後畫不出來**：用過的顏色表都留著，比一批的上限還長。`main` 上先在 tile 修好（fork 只留最近用過的），接過來之後畫布也好了。一張每格 60 種新漸層的畫布，接之前開始約一秒後就有畫不出來的，接之後沒有。太長的一批也不再讓那條 thread 停掉。
- **合計的記憶體用完時，網頁一直重畫、一直不見**：改成每次把那個 process 的畫布上限減半（`details.md` 的「超過上限時」）。
- **看不到的分頁留得比需要的多**，四個原因，Windows 上 8 個每格都畫的 4K 畫布從最多 1,175 降到約 370 MiB：
  - wgpu 一次向驅動要最多 64 MiB，一張 4K 的圖比一半多一點，剩下的白白占著，改成最多 16（`viz` 的 `DRIVER_MEMORY_BLOCKS`）；
  - Viz 留著的最後一個 frame 和畫布自己留的不是同一張，改成藏之前先把還沒畫的 commit 畫完；
  - 藏起來時已經在路上的 main frame 照樣跑，又換一次圖，改成不跑（和 Chromium 的 `ProxyMain::BeginMainFrame` 一樣）；
  - shader 編好之前由 CPU 畫的那幾格，當圖片送過去之後沒有放掉，改成畫完一個 frame 就放。
- **很多小畫布的一頁反覆開關，GPU process 越占越多，網頁關掉也不還**（Windows 和 Linux）：wgpu 留著重用的 command list。合併之後才查到原因，改成一批最多 8 張（「數字」的「很多小畫布為什麼多占記憶體」）。
- **關掉分頁之後，有時約 250 MiB 沒有馬上還**（macOS，62 次裡有 14 次）：wgpu 只在有東西送出或 `poll` 時才看 GPU 做完了沒有，而關掉之後沒有東西再畫。改成每個 frame 畫完之前都看著（`WgpuRenderer::draw` 的 `drop_once_read`）。macOS 上照樣關 27 次都還了；Windows 和 Linux 上，修之前也沒有碰到。多花的量不出來。

本來就有、這次才看到的，也修了：

- **搬到另一個同源視窗的畫布，會畫到那個視窗別的畫布上**：每個 local root 的編號都從 1 開始。現在先看是不是自己的。內容還是不會跟過去（`docs/limitations.md`）。
- **有圓角的畫布，邊緣落在半個點上時，少了最右一行和最下一列**（macOS 上看到的，影片和捲動的容器也走這裡）：`WgpuRenderer::scissor` 把位置和寬高各自捨去小數，改成照 cc 的 `ToEnclosingClipRect` 往外取。
- **Linux 上，兩個以上的 WebGL context 都用顯示卡解碼的影片時，GPU process 被自己的 sandbox 結束**：驅動用到的一類 `ioctl` 沒有放行。
- **`transferControlToOffscreen()` 的畫布由 WebGL 畫時，`image-rendering: pixelated` 沒有作用**。

沒有修的：

- 很多小畫布的一頁（96 個 450×300）切走後，畫布各剩一張，共 72 MiB，但散在很多塊裡，占著約 550 MiB（`docs/limitations.md`；Windows 上量的）。
- 分頁藏起來時，commit 剛好在等圖片解碼的話不等它，那一次每個畫布還是兩張。
- 錄下來的 Stripe 改視窗大小之後，有時停在另一個捲動位置，兩種 `LAYER_GRID` 都一樣，沒有查。

## 數字

各平台的表在 `details.md`：「第 1 段做完量到的」到「第 3 段做完量到的」和「用電池時的耗電」是 Linux 的，還有「macOS 上量到的」和「Windows 上量到的」。只寫在這裡的：

- **耗電，macOS**（2027-01-02，`chart`，2048×1388 的視窗，由 CPU、GPU、GPU、CPU 畫各 190 秒，亮度固定）：整台電腦由 CPU 畫是 6.89、6.58 W，由 GPU 畫是 2.88、2.71 W，少了 59%。都有 60 fps；CPU 用量從一顆核心的 88% 降到 44%。瓦數是 `AppleSmartBattery` 的 `AccumulatedSystemLoad`，每次取 119 秒的平均。
- **看不到的分頁**，最後的程式，剛開的瀏覽器，8 個 4K 的畫布每格都畫：

  | | 空的 | 切走之後 | 關掉之後 |
  | --- | --- | --- | --- |
  | Linux，MiB | 84 | 366、367 | 95 到 106 |
  | macOS | 117 | 362 到 390 | 84 到 117 |
  | Windows | 沒有記 | 358 到 376 | 100 到 118 |

- **預設打開的程式，Linux**（2027-01-02，3840×2178，每種量一次 4 秒），由 CPU 畫 / 由 GPU 畫，每格的 CPU 時間：`chart` 33.4 / 4.8 ms、`sprites` 42.9 / 1.9、`lighter` 31.8 / 6.3、`texture` 40.0 / 4.2、`worker` 39.3 / 4.7。由 GPU 畫的都有 60 fps，由 CPU 畫的是 28 到 41。

**很多小畫布為什麼多占記憶體**（2027-01-02）：改成一批最多 8 張，原本是 256（「已決定的事項」第 11 條）。

- 原因：wgpu 每個 render pass 開兩份 D3D12 的 command list（換 texture 狀態的一份、畫的一份），畫完留在那個 command encoder 裡重用，不會刪；encoder 也全部留著。每個畫布一個 pass，一批 96 個就要 194 份，每個 encoder 遲早都輪到這麼大的一批。Vulkan 的後端也這樣留；Metal 的用完就丟，所以 macOS 沒有這個問題。
- 和畫什麼無關：同一頁的八種畫布（不動的、每格重畫的、worker 的、WebGL 畫進來的……）在 Windows 上都會。
- Windows 上試過兩種修法，同一頁開關 20 次（空的是 375 MiB）：

  | | 留著的 list | GPU process 的 private，MiB | 每格的 CPU 週期，百萬個 |
  | --- | --- | --- | --- |
  | 一批最多 256 張（原本的） | 4,578 | 2,057 | 41.4 |
  | 一批最多 8 個畫布，tile 照舊 | 1,492，還在慢慢多 | 1,090 | 40.3 |
  | wgpu 每個 encoder 最多留 32 份（要 fork） | 960 | 1,399 | 46.4 |

- 做的是第二種，tile 也一起限制（`protocol` 的 `MAX_BATCH_TILES`）。96 個 450×300 的畫布，同一頁開關之後 GPU process 的記憶體，MiB：

  | 開關幾次後 | Windows，private：原本的 / 8 張 / 用 CPU 畫 | Linux，private：原本的 / 8 張 / 用 CPU 畫 | Linux，驅動另外占的系統記憶體（GTT）：原本的 / 8 張 / 用 CPU 畫 |
  | --- | --- | --- | --- |
  | 10 | 1,754 / 867 / 487 | 184 / 69 / 74 | 430 / 73 / 84 |
  | 30 | 2,089 / 932 / 497 | 264 / 77 / 76 | 717 / 95 / 84 |
  | 60 | 2,159 / 1,004 / 498 | 276 / 79 / 77 | 717 / 101 / 89 |

- 代價，新舊輪流量：
  - Windows，每格所有 process 的 CPU 週期，百萬個：那一頁從 39.3 變 40.5；一直捲動的文字頁 20.4 和 19.8，每格跳 1,700 像素的 21.5 和 20.6，都在誤差裡。
  - Linux，每格的 CPU 時間，各 5 次的中位數：那一頁從 5.33 變 5.67 ms（GPU 從 4.47 變 5.05 ms）；捲動的 2.08 和 2.17 ms，跳著捲的 4.50 和 4.50 ms。都有 60 fps。
  - 用 GPU 畫的 tile 最大 2048×512，一格通常只有幾塊，本來就不到 8。
- 不動的那一頁改前改後的截圖，兩個平台上每個像素都一樣。
- mutation test 7 個，Windows 和 Linux 上都全部抓到。「命令太多才分批」的測試換成比較少、比較複雜的 tile：原本的 15 個現在會先因為塊數分批。

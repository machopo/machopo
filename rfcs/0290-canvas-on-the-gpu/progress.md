# RFC 0290 的進度：用 GPU 畫 2D 的 canvas

<!-- 設計理由寫在 README.md，支撐決定的查證和量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2027-01-01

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
| 4 記憶體和三個平台 | | |
| 4a　一個網頁的上限照電腦的記憶體；所有的合計用完時不會一直重畫 | ✅ | 2027-01-01 |
| 4b　看不到的分頁放掉備用的 texture；備用的留多少 | ✅ | 2027-01-02 |
| 4c　畫布周圍的內容自己一層時，範圍對齊到 64 像素 | ✅ | 2027-01-02 |
| 4d　用電池時的耗電，macOS 和 Windows | ✅ | 2027-01-02 |
| 4e　預設打開，拿掉 `--gpu-canvas` | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 頁面裡的畫布用 GPU 畫，和用 CPU 畫的一樣：漸層、文字、圖片、混色、沒有 alpha 的、放大的、一次畫幾萬筆的、每格重來的 | `cargo test -p shell --test it gpu_raster::the_gpu_process_draws_canvases_as_the_cpu_does` |
| 讀回來的和 CPU 畫的一樣：`getImageData()` 一次和很多次、比一塊大的、`toDataURL()`、`toBlob()`、`createImageBitmap()`、畫到別的畫布（大的、小的、當圖案）、頁面一載入就畫的 | `cargo test -p shell --test it gpu_raster::pages_read_the_canvases_that_the_gpu_process_draws` |
| 網頁的效果蓋到 GPU 畫的畫布，和蓋到 CPU 畫的一樣：`opacity`、`filter`、`mask`、混色、`clip-path`、圓角、捲動、透視、上面有 `backdrop-filter` | `cargo test -p shell --test it gpu_raster::effects_are_on_the_canvases_that_the_gpu_process_draws` |
| 畫布畫到別的畫布，和 CPU 畫的一樣，一次都不讀回來：原樣、一部分、縮很小、當圖案、畫到自己、不在頁面上的、同源 `<iframe>` 裡的，還有已經關掉的視窗的（用 `ImageBitmap` 和圖案留著） | `cargo test -p shell --test it gpu_raster::canvases_are_drawn_on_others_where_they_are` |
| 影片畫到用 GPU 的畫布：CPU 解碼的和 CPU 畫的一樣；顯示卡解碼的也一樣（顏色的邊緣除外），而且一次都不讀回來 | `cargo test -p shell --test it gpu_raster::canvases_are_drawn_with_videos`；顯示卡解碼的要手動跑：`cargo test -p shell --test it gpu_raster::canvases_are_drawn_with_the_gpus_videos_where_they_are -- --ignored` |
| WebGL 畫的畫到 2D 的畫布，和 CPU 畫的一樣，一次都不讀回來 | `cargo test -p shell --test it gpu_raster::canvases_are_drawn_with_what_webgl_drew_where_it_is` |
| 2D 的畫布當 WebGL 的 texture，和讀成像素的一樣，兩種畫布都不讀回來 | `cargo test -p shell --test it gpu_raster::webgl_has_textures_of_canvases_where_they_are` |
| worker 裡 2D 和 WebGL 互相畫、畫好的用 `ImageBitmap` 送給頁面放到 `bitmaprenderer` 上、worker 自己的 `bitmaprenderer`，和 CPU 畫的一樣，一次都不讀回來 | `cargo test -p shell --test it gpu_raster::what_a_worker_draws_is_shown_where_it_is` |
| 小的畫布畫了 GPU 上的東西，也不讀回來 | `cargo test -p shell --test it gpu_raster::small_canvases_are_drawn_with_what_the_gpu_process_has_where_it_is` |
| GPU process 當掉時，它畫的畫布清空，網頁和 worker 聽到 `contextlost` 和 `contextrestored`，重畫後和原來一樣；CPU 畫的還在 | `cargo test -p shell --test it gpu_raster::canvases_are_lost_with_the_gpu_process` |
| worker 畫的，頁面忙的時候照樣換上畫面；頁面自己的 `OffscreenCanvas` 換圖時，頁面不用跟著交 frame | `cargo test -p shell --test it gpu_raster::a_workers_canvas_is_shown_past_its_page` |

## 做過的檢查

### 第 0 段：原型

2027-01-01，Linux（Ryzen AI 9 HX 370、Radeon 890M，Fedora 45，RADV）。程式在本機的 branch `0290-prototype`，Vello 的 fork 在本機的 branch `canvas-blend`，都沒有 push，也不合併。用環境變數 `MACHOPO_GPU_CANVAS=<最小的面積>` 打開，沒設時和現在一樣。

量到的數字在 `details.md` 的「原型量到的」。對照「已決定的事項」第 4 條：

| 標準 | 結果 |
| --- | --- |
| CPU 時間的中位數是現在的 1/2 以下 | 0.20（2560×1452） |
| 最差的那一種不比現在慢 | `lighter`，0.45 |
| 3840×2178 上六種都有 60 fps | 都有 |
| 改到的上游原有的程式 300 行以內 | 多 238 行、少 77 行，不含測試；兩個加起來是 315 行 |

**原型沒做的**，都是第 1 段之後要做的：

- 讀回用 GPU 的畫布：`getImageData()`、`toDataURL()` 和當成別的畫布的來源時是空的；`putImageData()` 沒有效果。
- GPU process 換掉、shader 還沒編好、兩邊搬來搬去。
- worker 的畫布。
- 一格裡畫非常多筆時，不會先送一部分。
- 新的行為還沒有自己的測試，也沒跑 mutation test。
- fork 的內建混色在底不是透明時不對（`details.md` 的「原型量到的」最後；1a 修好了）。

**跑過的測試**：machopo 的 `raster`、`compositor`、`compositor_paint`、`viz`、`protocol`、`renderer` 都過；`browser`、`shell`、reftest 和 WPT 沒有跑。fork 的 `vello_common`、`vello_cpu`、`vello_gpu`、`glifo` 都過；`vello_tests` 在 lavapipe 上，直接畫和拆成兩半畫各 7,180 個，都過；在 Radeon 上有四個濾鏡的測試不過，沒改的 `cf63c046` 也一樣。fork 給瀏覽器用的 WebGL 那一版沒有編過。

### 第 1 段

在同一台機器上，`0290` 這個 branch。fork 的改動在 `machopo` 分支（2027-01-01 push，`rev` 是 `5bd3bfa9`，之前的位置留在 tag `machopo-2027-01-01`）；換 `rev` 的 commit 排在用到它的前面。

**1a，fork**（2027-01-01）：

- 底不是透明時，有用到內建混色的那一張先畫進一個圖層，再貼回去；底是透明的（畫布都是）直接畫，不多花時間。
- `vello_gpu` 160 個測試、`vello_common`、`vello_cpu` 和 `glifo` 都過。`vello_tests` 在 lavapipe 上 7,204 個都過，直接畫和拆成兩半畫各一次。給瀏覽器用的 WebGL 那一版編得過，沒有跑。
- mutation test 8 個：一開始 7 個抓到，漏掉的是「混色的路徑被當成不透明」，補了一個測試之後抓到。

**1b，`raster`**（2027-01-01）：

- `TileRecorder::record_canvas` 錄一張畫布的下一張圖。一批放不下時回報 `TooLarge`，`CanvasDrawing::middle` 說從哪裡切成兩段，一段畫在另一段上面。
- 27 種模式，配上有沒有 alpha、五種畫的東西、三種剪裁，都和 CPU 畫的比，在 Radeon 和 lavapipe 上都過。大部分差 4 以內，兩種例外：
  - `lighter` 在邊緣的像素最多差 64：CPU 先夾到白色再乘上覆蓋率，GPU 反過來，Skia 的兩種畫法也是反過來。
  - `color-dodge` 和 `color-burn` 畫半透明的圖片時最多差 40：公式要除以一個可能接近 0 的數，圖層的顏色只有 8 位元。
- mutation test 36 個都抓到（`mutants-raster.toml`）；第一輪漏掉 9 個，一個是多餘的程式，刪掉了，其他的補了測試。

**1c，`protocol` 和 `viz`**（2027-01-01）。畫布還沒有接上，頁面的行為沒有變：

- 一個 renderer process 有兩個記錄的人：`RasterRecorder::Tiles` 和 `Canvases`，每則訊息帶著是哪一個（`ToGpuRaster`）。各有自己的字、圖片和中間的 texture（第 6 條），各自開始、各自放掉；其中一個送了壞的，兩個都不再畫。
- `BatchTile::over` 說畫在什麼上面：什麼都沒有、tile 的一塊（只有 tile 可以），或畫布的上一張（只有畫布可以）。上一張在那一批裡是一張有編號的圖片，畫完編號就作廢；已經不在的當成空的。
- 畫布的圖和 tile、影片分開算：一個 process 在 Viz 最多 1 GiB，renderer 自己守一半，張數最多是全部的八分之一。這些數字先用著，第 4 段再定（4a 改成電腦記憶體的四分之一）。
- 放掉的畫布的 texture 留給下一張用，另外放，不和 tile 的混在一起；留著的不超過正在用的那些的大小。
- `viz` 523 個測試在 Radeon 上過，`gpu_raster` 的 23 個在 lavapipe 上也過；`protocol`、`compositor`、`browser`、`renderer`，和 `shell` 的 `--lib` 都過。clippy 和八項 `sanity.py` 都過。`test.py browser fuzz` 五個各跑 3 分鐘，沒有失敗。
- mutation test 38 個都抓到（`mutants-viz.toml`、`mutants-protocol.toml`）。第一輪 39 個漏掉 3 個：兩個補了測試；一個是「畫布的上一張和同一批的圖片用了同一個編號」，那個檢查併進「和留著的圖片用了同一個編號」，不再是分開的程式。

**1d，`renderer` 和 `compositor`**（2027-01-01）。第一次接到頁面上，用暫時的開關 `--gpu-canvas` 打開（第 4 段拿掉），沒有它時和以前一樣：

- 哪些用 GPU、圖怎麼送、commit 怎麼等，寫在 `docs/architecture.md` 的「2D 的 canvas 也可以由 GPU process 上色」。頁面怎麼等，和 README 原本寫的不同，理由在 `details.md` 的「頁面怎麼等畫布」。
- 一個 canvas 照四張圖算記憶體，這個數字夠：Viz 收到 `DestroySharedImage` 就把帳還回來，同時活著的最多是畫面上的、等著換上的 commit 的、最後畫好的和正在畫的各一張，而有 commit 在等時不會開始下一個 main frame。
- 2560×1452、放大 2 倍，每一格的 CPU 時間和原型差不多，都是 60 fps：空白的 1.5 ms、折線和字 3.8、圓 8.0、小圖 2.2、漸層 4.0、`lighter` 5.9（原型是 1.5、3.6、7.7、1.9、4.3、5.5）。這是各量 4 秒的一次，正式的是 1h 量的（`details.md` 的「第 1 段做完量到的」）。
- 和 CPU 畫的比：上面六種加上 `multiply`，各在同一格停下來比整個畫面。大部分最多差 2%；超過的，`lighter` 有 203 個像素，最多 8%（1b 說的邊緣）；漸層有 3 個，最多 17%，在矩形的角上，座標不是整數，那個像素只蓋到一點點。
- `compositor` 347、`renderer` 529、`paint` 23 + 570、`viz` 523、`protocol` 156 + 28、`browser` 425 + 604、`raster` 186、`shell` 的 `--lib --bins` 225 + 26 個測試都過；格式、clippy、八項 `sanity.py` 都過。`test.py browser fuzz` 五個各跑 3 分鐘，沒有失敗。`shell` 的那個比較測試在 lavapipe 上也過。
- 沒有打開開關時：reftest 的 `canvas`、`effects`、`images` 43 個都過；WPT 的 `html/canvas/element`、`html/canvas/offscreen` 和 `the-canvas-element` 3,439 項都和預期一樣。
- mutation test 61 個都抓到（`mutants-canvases.toml`），其中一個是停不下來的迴圈，靠逾時發現。第一輪漏掉 3 個，都補了測試：切成幾段的後面還有別的畫布、沒有 alpha 的畫布、很大的畫布的圖層。

**1e，讀回和兩邊搬**（2027-01-01）。一樣要 `--gpu-canvas`：

- 怎麼讀、怎麼搬寫在 `docs/architecture.md` 的「2D 的 canvas 也可以由 GPU process 上色」，理由在 `details.md` 的「怎麼讀回來」。
- GPU 放不下的一筆（1d 是整筆不畫）改成：讀回來，這次剩下的由 CPU 畫完，再把像素送過去。一次 flush 最多讀回一次。
- **查到一個 `main` 上就有的錯**：畫布搬到另一個同源的視窗時（`window.open()`），會畫到那個視窗裡別的畫布上，讀到的也是別張的。原因是每個 local root 的點陣圖編號都從 1 開始，搬過去就撞號。現在先看是不是自己的，不是就從空的開始。原本的內容還是不會跟過去，寫在 `docs/limitations.md`。
- `compositor` 351、`renderer` 539、`viz` 527、`protocol` 157 + 28、`browser` 425 + 605、`raster` 187 個測試都過；格式、clippy、八項 `sanity.py` 都過。`viz`、`raster` 和 `shell` 的比較測試在 lavapipe 上也過。
- 沒有打開開關時：reftest 的 `canvas`、`effects`、`images` 43 個都過；WPT 的 `html/canvas/element`、`html/canvas/offscreen` 和 `the-canvas-element` 3,439 項都和預期一樣。
- `test.py browser fuzz` 五個各跑 3 分鐘，沒有失敗。第一次跑時 `gpu_to_renderer` 卡住：讀回和其他照順序送的東西一樣，要等 GPU process 說收到前面的 grant 才送出去，而 fuzzer 有時候不說。這是 fuzzer 漏掉的，已經補上，也加了重現它的測試。真的 GPU process 不說的話，讀的人會一直等，和它不回答時一樣。
- mutation test 48 個都抓到（`mutants-readback.toml`），其中 6 個是停不下來的等待，靠逾時發現。第一輪漏掉 7 個，都補了測試：別的 process 的畫布也能讀、失敗過的 process 一再聽到失敗、沒有人聽到 GPU process 不在了、沒有 alpha 的新畫布、CPU 畫過的又畫一次、每一段像素都寫在最上面、搬過去時沒帶像素。
- 有兩個測試在七個測試程式同時跑時失敗過一次，單獨跑都過，和這一步無關：`browser` 的 `render_process_host::tests::a_sync_loads_body_…` 和 `video_element::a_flash_is_seen_as_its_beep_is_heard_after_a_break`（差 53 ms，量的是時間）。

**1f**（2027-01-01）：

- GPU process 換了一個或 context 沒了時，它畫的畫布清空，網頁聽到 `contextlost`，再聽到 `contextrestored`；`isContextLost()` 說得出來。怎麼做在 `docs/architecture.md` 的「2D 的 canvas 也可以由 GPU process 上色」。
- **和 Chromium 不一樣的**：不等新的 GPU process 就當場恢復，因為還沒有它時由 CPU 畫；網頁在 `contextlost` 裡設的狀態留著，照規範，Chromium 恢復時再清一次；看不到的頁面也馬上聽到，Chromium 等它看得到才說。
- `compositor` 352、`renderer` 539、`dom_js` 11 + 1,321 + 1、`dom_api` 91 + 332、`dom` 46 + 566、`canvas` 33、`viz` 527、`raster` 187、`protocol` 157 + 28、`browser` 425 + 605 個測試都過，`shell` 名字有 `canvas` 的也過；`viz`、`raster` 和 `shell` 的 `gpu_raster` 在 lavapipe 上也過。格式、clippy、八項 `sanity.py` 都過。
- 沒有打開開關時，reftest 和 WPT 的結果和 1e 一樣。
- mutation test 24 個，第一輪都抓到（`mutants-lost.toml`）。

**1g**（2027-01-01）：

- `multiply` 和 `exclusion` 用顯示卡內建的混色，其他 12 種照重疊的深度分層。怎麼做和量到的數字在 `details.md` 的「要先讀底色的模式」。
- fork：併進原本的「Blend draws with fixed-function blending where it can」。`vello_gpu` 160 個測試都過。`vello_tests` 在 lavapipe 上 7,204 個，直接畫和拆成兩半畫各一次，只有檢查壞訊息的那一個失敗（它拿新的模式的編號當成不存在的）；改好之後和混色有關的 889 個都過。給瀏覽器用的 WebGL 那一版編得過，沒有跑。5 個 mutant 都抓到。
- 27 種模式和 CPU 畫的比，還是都過。`raster` 187、`compositor` 352、`renderer` 539、`viz` 527、`protocol` 157 + 28、`canvas` 33、`browser` 425 + 605、`shell` 的 `gpu_raster` 4 個都過；`browser` 的 `audio_element::what_an_element_plays_is_heard_to_its_end` 在好幾個測試程式同時跑時失敗過一次，單獨跑過，和這一步無關。
- 沒有打開開關時，reftest 和 WPT 的結果和 1e 一樣；網頁的混色也走同一段 fork，所以加跑 WPT 的 `css/compositing`，248 項都和預期一樣。
- mutation test 20 個都抓到（`mutants-overlap.toml`）。第一輪漏掉兩個，補了測試；有一個其實等價，是多餘的一行，拿掉了。
- **`raster` 的測試在 Radeon 上偶爾失敗，是顯示卡的驅動畫錯**，不是這份改出來的，不畫畫布的測試也會。同一個測試開 12 個 process 一起畫，約一成會有一到三個像素取到隔壁的顏色；一次只開一個，300 次都沒有；lavapipe 上沒有。`RADV_DEBUG=novrsflatshading` 關掉驅動的一個加速之後，1,500 次都沒有：那個加速讓單色的地方一次算 2×2 個像素，看起來會漏到下一筆。還沒有在別的顯示卡上試，也還沒回報 Mesa。

**1h，收尾**（2027-01-01）：

- 新的工具 `bench.py canvas`，量到的數字和 MotionMark 在 `details.md` 的「第 1 段做完量到的」。CPU 時間的中位數是現在的 0.24（2560×1452）和 0.12（3840×2178），3840×2178 上八種都有 60 fps。工具的 4 個測試過；讀數字的部分弄壞 12 處，都抓到。
- 網頁的效果蓋到畫布上，和 CPU 畫的一樣，在 Radeon 和 lavapipe 上都過。`clip-path` 是圓形時，邊緣那一圈最多差 25/255：CPU 畫的直接裁進 tile，自己一層的由 Viz 的 shader 裁，兩邊算邊緣的方法不同。影片和 WebGL 的畫布本來就是這樣，所以測試改用邊在整數像素上的多邊形。
- `test.py reftest --gpu-raster`（每天的 CI 跑）連畫布也用 GPU 畫，不過 reftest 的畫布大多比 128×128 小，只有三張真的是 GPU 畫的。
- **WPT 和 reftest 的畫布太小，平常測不到 GPU 這條路**（WPT 的幾乎都是 100×50），所以把下限暫時改成 1 跑了一次，跑完還原：
  - WPT 的 `html/canvas/element`、`html/canvas/offscreen` 和 `the-canvas-element` 3,439 項都和預期一樣，log 裡有 948 次由 GPU 畫。
  - 有畫布的五個資料夾的 reftest 53 個，在 Radeon 和 lavapipe 上都過。
  - 在 lavapipe 上跑 WPT 的 `css/compositing` 和畫布的混色，457 項有 2 個不過：文字那一行有一個像素差 1/255，那兩頁沒有畫布，單獨重跑三次都過。是網頁的字由 GPU 畫時已知的差別（`docs/testing.md`）。
- 整個階段的檢查：`cargo test --workspace` 12,645 個都過（13 個平常就略過）；格式、clippy、`protocol_overview.py` 和八項 `sanity.py` 都過；`test.py boundary` 84 個情境和 20 個新的 seed 都和預期一樣；`test.py browser fuzz` 五個各跑 3 分鐘，沒有失敗。

### 第 2 段

**2a，另一個畫布**（2027-01-01）。一樣要 `--gpu-canvas`：

- 怎麼做在 `docs/architecture.md` 的「2D 的 canvas 也可以由 GPU process 上色」，理由在 `details.md` 的「來源」。
- 和 CPU 畫的比，最多差 5/255，一次都沒有讀回來：原樣、一部分、縮得很小、當圖案、畫到自己、不在頁面上的、同源 `<iframe>` 裡的，還有已經關掉的視窗的。
- `gfx` 52、`canvas` 34、`compositor_paint` 15、`protocol` 157 + 28、`raster` 189、`compositor` 362、`viz` 532 + 1 + 8、`renderer` 541、`dom` 46 + 566、`dom_api` 91 + 333、`dom_js` 11 + 1,332 + 1 個測試都過，`browser` 名字有 `fuzz` 的 23 個和 `shell` 的 `gpu_raster` 6 個也過；格式、clippy、`protocol_overview.py` 和八項 `sanity.py` 都過。
- mutation test 72 個都抓到（`mutants-sources.toml`），其中 2 個是自己等自己，靠逾時發現。第一輪 71 個漏掉 7 個：5 個補了測試（縮小的圖層從哪一張做、借來的圖片叫什麼、frame 裡寫是誰的圖片、畫布的圖片不是 compositor 的、snapshot 留在 GPU 上）；2 個其實等價，是多餘的程式，拿掉了（另外數畫布有幾個、改由 CPU 畫時清掉借來的清單）。

**2b，顯示卡解碼的影片**（2027-01-01）。一樣要 `--gpu-canvas`：

- 怎麼做在 `docs/architecture.md` 的同一段，理由在 `details.md` 的「顯示卡解碼的影片」。
- Linux 上用真的顯示卡解 VP9（手動跑），畫到畫布、縮小、只畫一部分、當圖案，一次都沒有讀回來。和 CPU 畫的平均差 0.49、0.70、0.62（滿分 255），最多的一點差 94，都在顏色的邊緣：CPU 取最近的顏色，GPU 平均。同一張畫面故意移一個像素來比是 1.34 到 1.99，所以測試的界線是 1.0。CPU 解碼的最多差 8 以內。
- 在 Viz 裡，四種旋轉、四種色彩和每一種解碼器的 texture，和 CPU 算的最多差 3。
- `canvas` 34、`paint` 23 + 570、`protocol` 157 + 28、`raster` 190、`compositor` 365、`viz` 537 + 1、`renderer` 542、`browser` 425 + 605、`shell` 26 + 225 + 1,354 + 1 個測試，除了下面兩個都過；格式、clippy、`protocol_overview.py` 和八項 `sanity.py` 都過。
- `raster` 的 `a_patterns_tile_is_drawn_once` 在很多程式同時用 GPU 時失敗，是第 1 段記過的驅動錯誤，避開它（`RADV_DEBUG=novrsflatshading`）就過。
- `browser` 的 `video_element::a_flash_is_seen_as_its_beep_is_heard` 在九個測試程式同時跑時失敗過一次：兩個 MP4 各數到 5 次閃光，應該是 4。它沒有畫布，也不用顯示卡解碼，走不到這一步改的程式。之後單獨跑 6 次、把 CPU 占滿跑 150 次都過，沒有重現。讀程式的推測：renderer 收回一張已經告訴 Viz、還沒到時間的畫面，之後再說一次時會複製成新的圖（`video_output.rs` 的 `show`），而測試數的是白色的圖有幾張，把收回的也算進去。
- mutation test 34 個都抓到（`mutants-videos.toml`）。第一輪漏掉 1 個：轉換用的 texture 從池子拿出來卻沒有用，補了測試。
- `browser` 的 `made_messages_have_tiles_drawn` 用亂數做訊息，一批多了「影片」之後，64 個 byte 做出來的幾乎沒有一批全對，要看的情況一次都沒有出現。改成長短不一的輸入（沒有的部分是空的），一萬次裡各出現二三十次。
- `test.py browser fuzz` 五個各跑 3 分鐘，沒有失敗。

**2c，WebGL 畫到 2D 的畫布**（2027-01-01）。一樣要 `--gpu-canvas`：

- 怎麼做在 `docs/architecture.md` 的同一段，理由在 `details.md` 的「WebGL 畫的」。
- 同一個頁面由 GPU 畫和由 CPU 畫，最多差 2/255。由 CPU 畫時 WebGL 讀回來 36 次，由 GPU 畫時 WebGL 和畫布都是 0 次。
- `browser` 425 + 605、`canvas` 34、`compositor` 368、`dom_api` 91 + 333、`dom_js` 11 + 1,333 + 1、`gfx` 52、`protocol` 158 + 28、`raster` 190、`renderer` 543、`shell` 225 + 26 + 1 + 1,355、`viz` 552 + 1、`webgl` 175 個測試都過；格式、clippy、`protocol_overview.py` 和八項 `sanity.py` 都過。
- 等 WebGL 畫好的測試（`viz` 的 `thread::tests::tiles::webgl`）24 個一起跑，共 4,000 次，沒有失敗。
- mutation test 74 個都抓到（`mutants-webgl.toml`）。第一輪 75 個漏掉 4 個：3 個補了測試（超過一種顏色最亮的光、等著要讀的圖片先被放掉、複製之後畫布上的東西還在）；1 個是多餘的程式，拿掉了（分開看沒有 alpha 的畫布）。
- `test.py browser fuzz` 五個各跑 3 分鐘，沒有失敗。

**2d，2D 的畫布當 WebGL 的 texture**（2027-01-01）。一樣要 `--gpu-canvas`：

- 怎麼做在 `docs/architecture.md` 的同一段，理由在 `details.md` 的「2D 的畫布當 WebGL 的 texture」。
- 同一個頁面由 GPU 畫和由 CPU 畫，最後一張最多差 5/255（三張都在測試的界線 8 以內），兩種畫布都沒有讀回來；有顯示卡的和 lavapipe 都過。比的時候先乘上 alpha：沒有乘的，很淡的邊緣兩邊的顏色差很多，看不出來。
- 找到一個錯：兩個以上的 context 都用顯示卡解碼的影片當 texture 時，GPU process 被自己的 sandbox 結束。和 2D 的畫布無關，第 1 段的程式就重現得出來。驅動送一件「只要等、沒有東西要畫」的工作時，把幾個 sync file 合成一個（`SYNC_IOC_MERGE`），這一類 `ioctl` 沒有放行；單獨一個 commit 修掉，修完再開同一頁就沒有了。Chromium 的 GPU process 放行所有的 `ioctl`。
- 2c 的整個瀏覽器的測試在沒有顯示卡的機器上沒有 WebGL，會失敗，加上 `--webgl=any`。
- `browser` 425 + 605、`canvas` 34、`compositor` 370、`dom_api` 91 + 333、`dom_js` 11 + 1,334 + 1、`gfx` 52、`protocol` 159 + 28、`raster` 190、`renderer` 544、`shell` 225 + 26 + 1 + 1,356、`viz` 565 + 1、`webgl` 177 個測試都過；格式、clippy、`protocol_overview.py` 和八項 `sanity.py` 都過。
- 等畫布的測試（`viz`）24 個一起跑，共 4,000 次，沒有失敗。第一次跑 1,000 次失敗 72 次，是兩個測試假設兩個 process 照順序聽到「可以畫了」，其實沒有一定；改成可以畫之後第二個才連上。
- mutation test 52 個都抓到（`mutants-textures.toml`），其中「等到了卻不往下做」是等到逾時才發現。第一輪 54 個漏掉 2 個，都是多餘的程式，拿掉了（輪到之前先看有沒有事做、另外看是不是 sRGB）。
- `test.py browser fuzz` 五個各跑 3 分鐘，沒有失敗（程式已經含 2e，它沒有新的訊息）。

**2e，小的畫布**（2027-01-01）。一樣要 `--gpu-canvas`：

- 理由在 `details.md` 的「小的畫布」。搬過去的路是第 1 段做的，這裡只多了什麼時候走。
- 五個 60×50 左右的畫布畫別的畫布、WebGL 和圖案，再被大畫布放大來畫：由 GPU 畫和由 CPU 畫最後一張最多差 6/255，一次都沒有讀回來。拿掉這一步，同一頁讀回來 6 次。有顯示卡的和 lavapipe 都過。
- 查了 Chrome 之後改了 `details.md` 的比較表：它搬的是畫了「在 GPU 上的 canvas」的畫布，影片不算。它的小畫布一開始就在 GPU 上，結果和這裡一樣。
- `canvas` 34、`compositor` 371、`dom_api` 91 + 333、`dom_js` 11 + 1,334 + 1、`renderer` 546、`shell` 225 + 26 + 1 + 1,357、`viz` 565 + 1、`webgl` 177 個測試，除了 `shell` 的 `event_loop::a_parser_parses_on_while_responses_keep_coming` 都過。那一個在機器很忙時會逾時，以前就有；單獨跑三次都過。
- mutation test 7 個都抓到（`mutants-small.toml`）。用整個瀏覽器的那一個在 overlay 裡開不起瀏覽器，直接在工作目錄裡弄壞、跑完再還原。

**2f，第 2 段的收尾**（2027-01-01）：

- 數字在 `details.md` 的「第 2 段做完量到的」：四種來源在兩種大小上都到 60 fps，CPU 時間是由 CPU 畫時的 1/5 到 1/100。`bench.py canvas` 多了 `canvas`、`webgl`、`video` 和 `texture` 四種。
- 量了之後改了 2d 的一件事：網頁把畫布交給 WebGL 時不再等它送出去，一次從平均 1.8 ms（4K 是 2.4 ms）降到 0.03 ms。等的那幾個測試 24 個一起跑，共 2,000 次，沒有失敗。mutation test 換掉 1 個、多了 5 個，這兩個檔案的 10 個都抓到，其中 2 個是等到逾時才發現；第一輪漏掉 1 個，是測試靠時間差看有沒有在等，改成直接看還有幾張沒交。
- 找到但沒有改：4K 的畫布畫 WebGL 畫的，GPU process 每兩格向驅動要一次 texture。4b 改了。
- `cargo test --workspace` 12,759 個都過（14 個平常就略過）；顯示卡解碼的影片畫到畫布的那個測試手動跑，也過。格式、clippy、`protocol_overview.py` 和八項 `sanity.py` 都過。
- `test.py boundary` 84 個情境和 20 個新的 seed 都和預期一樣。模糊測試是改 2d 那件事之前跑的（2d 的紀錄），之後訊息和 GPU process 都沒有再改。
- 沒有打開開關時：reftest 的 `canvas`、`effects`、`images` 都過；WPT 的 `html/canvas/element`、`html/canvas/offscreen` 和 `the-canvas-element` 沒有和預期不同的。
- 把下限暫時改成 1，同樣的 WPT 由 GPU 畫再跑一次（3,439 項，由 GPU 畫了 943 次），也沒有和預期不同的。跑完還原。
- 第 1 段 push 之後 CI 失敗了一次：`renderer` 的 `a_canvas_that_was_lost_begins_anew_once_its_page_heard`。讀像素的 thread 先回答、後放掉圖，main thread 夠快時圖佔的位置還沒還，下一張畫布就由 CPU 畫。真的網頁也碰得到，只是晚一點才改用 GPU。改成先放掉再回答：`renderer` 的畫布測試 24 個一起跑，2,000 次裡從失敗 177 次變成 0 次。
- 第 2 段 push 之後 CI 又失敗了一次：`raster` 的 `what_the_gpu_has_is_drawn_without_its_pixels`。旋轉過、不平滑的圖片，取樣點落在兩個像素中間的，每個驅動選的那一邊不一樣：960 個像素裡，Radeon 和 CPU 畫的差 14 個，lavapipe 差 16 個，CI 的機器差 17 個，測試只容許 15 個。改成 24 個。在本機用 lavapipe 就能重現，之前 `raster` 只在 Radeon 上跑。

### 第 3 段

**3a，`OffscreenCanvas` 由 GPU 畫**（2027-01-01）。一樣要 `--gpu-canvas`：

- 怎麼做在 `docs/architecture.md` 的同一段；形狀在哪裡算是已決定的事項 7。這一步畫好的圖還是經過頁面的 main thread 才顯示，下一步才直接給 Viz。
- 一頁有 main thread 的和 worker 的 `OffscreenCanvas`，由 GPU 畫和由 CPU 畫的截圖一模一樣。
- GPU process 結束時，worker 裡的畫布也清空，聽到 `contextlost` 和 `contextrestored`，之後再由 GPU 畫；用整個瀏覽器測。
- `compositor` 372、`dom` 46 + 566、`dom_api` 91 + 333、`dom_js` 11 + 1,337 + 1、`renderer` 548 個測試都過，`shell` 的 `gpu_raster` 也過；格式、clippy、`protocol_overview.py` 和八項 `sanity.py` 都過。
- mutation test 17 個都抓到（`mutants-offscreen.toml`）。第一輪漏掉 1 個：DOM 記著的 context 裡，沒有人用的沒有清掉；補了測試。
- WPT 的 `html/canvas/element`、`html/canvas/offscreen` 和 `the-canvas-element` 共 3,439 項，沒有打開開關的，和把下限暫時改成 1、由 GPU 畫的，都沒有和預期不同的。跑完還原。

**3b，畫好的直接給 Viz**（2027-01-01）。一樣要 `--gpu-canvas`：

- 怎麼做和為什麼在 `details.md` 的「worker 畫好的怎麼到畫面上」，量到的也在那裡。
- 順便改對一處：`transferControlToOffscreen()` 的畫布由 WebGL 畫時，`image-rendering: pixelated` 之前沒有作用。
- 測試：`protocol` 159 + 28、`viz` 568、`compositor` 375、`dom` 47 + 566、`dom_api` 91 + 333、`dom_js` 11 + 1,338 + 1、`renderer` 551、`browser` 425 + 605、`shell` 225 + 26 + 1,358 個都過；格式、clippy、`protocol_overview.py` 和八項 `sanity.py` 都過。
- mutation test 41 個都抓到（`mutants-presented.toml`）。第一輪漏掉 5 個，補了三處的測試：頁面自己的 `OffscreenCanvas` 也這樣交、worker 交出去的一張算一格、Viz 還沒畫到交來的那張時不發下一個 `BeginFrame`（其中 2 個第一輪寫得編不過，改了寫法才看得出來漏掉）。
- WPT：`html/canvas/element`、`html/canvas/offscreen` 和 `the-canvas-element` 共 3,439 項，沒有打開開關的，和把下限暫時改成 1、由 GPU 畫的（畫了 1,305 次），都沒有和預期不同的。跑完還原。reftest 的 `canvas`、`effects`、`images` 也都過。
- 模糊測試：`test.py browser fuzz` 五個目標各 3 分鐘，沒有找到問題。

**3c，worker 裡的來源也不讀回來**（2027-01-01）。一樣要 `--gpu-canvas`：

- 怎麼做和為什麼在 `details.md` 的「`ImageBitmap` 和 `bitmaprenderer`」。worker 的 WebGL 用的是和頁面同一段程式，只差沒有接上。
- 順便改對一處：WebGL 的 context 等畫布時，一開始是整個 process 一起數，頁面會跟著等 worker 的；改成每個 context 只等自己的。
- GPU process 不見時，`bitmaprenderer` 上的圖也跟著不見，網頁放下一張就有了。加進原本的測試（`canvases_are_lost_with_the_gpu_process`）。
- 測試：`compositor` 377、`dom` 47 + 566、`dom_api` 91 + 333、`dom_js` 11 + 1,339 + 1、`renderer` 553、`viz` 568、`browser` 425 + 605、`shell` 225 + 26 + 1,359 個都過；格式、clippy、`protocol_overview.py` 和八項 `sanity.py` 都過。新的整個瀏覽器的測試在 Radeon 和 lavapipe 上都過。
- mutation test 21 個都抓到（`mutants-bitmaps.toml`）。第一輪漏掉 1 個：worker 的圖改走頁面，畫面看不出來，由 `renderer` 新的測試抓。
- WPT：`html/canvas/element`、`html/canvas/offscreen`、`the-canvas-element` 和 `imagebitmap-renderingcontext` 共 3,473 項，沒有打開開關的，和把下限暫時改成 1、由 GPU 畫的（畫了 1,338 次），都沒有和預期不同的。跑完還原。reftest 的 `canvas`、`effects`、`images` 也都過。

**3d，第 3 段的收尾**（2027-01-01）：

- 數字在 `details.md` 的「第 3 段做完量到的」：worker 畫的在兩種大小上都到 60 fps，CPU 時間是由 CPU 畫時的 1/3 到 1/7。`bench.py canvas` 多了 `worker` 和 `bitmap` 兩種；工具自己的測試（`canvas_test.py`）過。
- `cargo test --workspace` 12,782 個裡 12,781 個過（14 個平常就略過）。沒過的是 `shell` 的 `devtools_lifecycle::the_lifecycle_so_far_is_told_as_it_is_turned_on`，和畫布無關：網路安靜 500 ms 之後才來的 `networkIdle`，在機器忙時落在測試收掉事件和 `Page.disable` 之間。把等待改成 480 和 495 ms 就能重現（144 次全部失敗）；改成先關掉再收，同樣的等待 288 次都過，這個檔案的 11 個測試也都過。
- 格式、clippy、`protocol_overview.py` 和八項 `sanity.py` 都過。
- `test.py boundary` 84 個情境和 20 個新的 seed 都和預期一樣。`test.py browser fuzz` 五個目標各 3 分鐘，沒有找到問題。
- 沒有打開開關的 reftest 和 WPT、把下限改成 1 由 GPU 畫的 WPT，是 3c 跑的（3c 的紀錄），之後瀏覽器的程式沒有再改。
- 準備第 4 段時發現草稿寫的 Chromium 不對：把看不到的分頁的畫布壓縮起來的那個功能預設關著。「待決定」改了。

### 第 4 段

**4a，一個網頁的上限**（2027-01-01）：

- `browser::shared_image_limits` 給每個 process 的畫布電腦記憶體的四分之一，不知道有多少記憶體時 1 GiB。WebGL 拿著的畫布的圖不在合計裡，所以最多還是 1 GiB。12 個 4K 的畫布從 12 變成 60 fps（`details.md` 的「超過上限時」）。
- 順便查了合計用完時會怎樣，發現網頁會一直重畫、一直不見，改成每次把那個 process 的畫布上限減半（`viz` 的 `GpuRasterClients::no_memory`）。tile 放不下時也減，因為占著的可能就是畫布。GPU 真的做不出畫布的 texture 時，那個 process 本來就整個換回 CPU，不會重複。
- 要在有獨立顯示卡的電腦上看的：畫布把顯示卡的記憶體用完時會怎樣（Windows 那台）。
- mutation test 14 個都抓到（`mutants-limit.toml`）。第一輪漏掉 3 個（減半之後可能比原本多、每張放不下的都減、WebGL 也跟著變大），補了測試；第二個補了還是漏掉，因為測試裡前後兩次剛好減成一樣多，換了數字才抓到。

**4b，看不到的分頁和備用的 texture**（2027-01-02）：

- 一張還在的圖最多留三張備用的 texture，5 秒沒用就放掉（`viz` 的 `FreeCanvases`；決定 10）。不再畫的畫布和看不到的分頁都因此只剩最後一張，不用另外通知：8 個 4K 的從 639 變成 371 MiB（`details.md` 的「看不到的分頁留著多少」）。
- 最後一個看得到的分頁藏起來時，renderer 叫 GPU process 放掉畫布的字、圖片和暫存的圖層（`GpuCanvases::hidden`）。
- 4K 的畫布畫 WebGL 畫的，每格的 CPU 時間也少了三分之一以上（`details.md` 的「第 2 段做完量到的」）。
- mutation test 17 個抓到 16 個（`mutants-hidden.toml`）。第一輪漏掉 2 個：renderer 沒有真的去放，補了測試；另一個是兩條 thread 剛好撞在一起才看得出來，記在 `docs/test-gaps.md`。

**4c，層的範圍對齊到 64 像素**（2027-01-02）：

- `paint` 的 `LAYER_GRID` 從 256 改成 64。原本和 CPU 的 tile 一樣大，由 GPU 畫時 tile 已經不是 256，沒有理由再一樣。
- 100 張畫布夾著文字的一頁，renderer 的圖合計從 234 變成 162 MiB。
- 錄好的網站沒有變慢，用同一個執行檔、只換這個數字比（各 9 輪，raster 合計的中位數，256 → 64）：捲動 Stripe 321 → 298 ms、MDN 24.8 → 24.4 ms；改視窗大小 MDN 74.8 → 76.7 ms，Stripe 59 → 65 ms，64 次更新合計多 6 ms。
- Stripe 改視窗大小的數字有兩種，約 60 和約 250 ms：改回原本的大小之後，頁面停在兩個位置之一（`scrollY` 約 11971 或 11045），後者露出一個每格都在動的畫布。兩種大小的 `LAYER_GRID` 都是 9 輪裡 6 輪停在後者，和這次的改動無關；為什麼會停在兩個地方沒有查。
- mutation test 5 個都抓到（`mutants-grid.toml`）。
- 受影響的 reftest（`canvas`、`effects`、`images`、`scroll`、`position`、`transforms`、`frames`）71 個都過。WPT 的 `css-position`、`css-scroll-anchoring`、`css-overflow`、`css-transforms`、`filter-effects` 和 canvas 的三個目錄，2,946 個測試裡失敗 3 個，都是 `filter-effects` 的，以前就這樣（RFC 0012、0181 記過）。

**4d，macOS 和 Windows 要看的**（整份一次做完，不用每段都跑）：

1. 測試：`cargo test -p gfx -p canvas -p protocol -p webgl -p compositor -p raster -p renderer -p viz -p browser -p dom -p dom_js -p shell`。
2. 速度，和 Chrome 比：`python3 scripts/bench.py canvas --kinds chart,shapes,sprites,fills,lighter,multiply,canvas,webgl,texture,worker,bitmap`。標準和原型的一樣（「已決定的事項」第 4 條）：由 GPU 畫的每格 CPU 時間在現在的一半以下，不掉格。影片另外用 `--kinds video --video <檔案>`；Windows 上要加 `--disable-accelerated-video-decode` 才穩定，這個工具沒有加，所以 Windows 不量影片。
3. 畫得對不對，用 `--gpu-canvas` 開真的視窗：在分頁之間切換、縮放、改視窗大小、捲動一頁有很多畫布的網頁，畫布沒有變空白、沒有閃。
4. 看不到的分頁：8 個 3840×2160 的畫布畫好，切到別的分頁 10 秒，GPU process 的記憶體掉到約每個畫布一張（32 MiB）；切回來馬上看得到。
5. macOS 用電池：`chart` 由 CPU 畫和由 GPU 畫各兩次，交錯，看瓦數。
6. Windows，獨立顯示卡：電腦記憶體的四分之一可能比顯示卡的記憶體多。先算會不會：上限（記憶體的四分之一，每個畫布照四張圖算）加上正在用的比顯示卡的記憶體少的話，一個網頁用不完，記下數字就好。會用完的話，先把工作存檔再試：一頁開到上限那麼多個 3840×2160 的畫布，每格都畫。要看的是網頁還能動、畫布不見之後會重新畫、不會一直閃，別的程式沒事。

**4d，macOS 的結果**（2027-01-02，MacBook Air，M4、24 GB，macOS 26.7.3，branch 在 `671201d53`）。找到並修好一個錯，是 `viz` 裡原本就有的：

- **測試**：上面第 1 項的 6,736 個都過。平常略過的 `canvases_are_drawn_with_the_gpus_videos_where_they_are`（真的用顯示卡解碼）手動跑也過。
- **速度**：過了標準，數字在 `details.md` 的「macOS 上量到的」。CPU 時間的中位數是現在的 0.34 倍（2560×1452）和 0.23 倍（3840×2178），沒有一種變慢，都有 60 fps。Chrome 沒有量。
- **工具**：`bench.py` 在 macOS 上原本讀不到 CPU 時間，補上了（`scripts/bench/common.py` 的 `macos_processes`，用 libproc）。`ipc_test.py` 裡原本在 macOS 上略過的那個測試改成也跑，27 個都過。
- **看不到的分頁**：每個畫布剩一張，切回來馬上看得到，數字在同一段。
- **畫得對不對，自動比的**：一頁 48 張畫布，捲到六個位置、改成四種視窗大小、切走 7 秒再切回來，由 CPU 畫和由 GPU 畫各截一次圖，每 7 個顏色取一個來比，沒有差超過 16/255 的。沒有讀回來過。
- **找到的錯：有圓角的畫布，邊緣落在半個點上時，最右一行和最下一列的點不見**。網頁用 `transform: scale(0.8)` 之類縮放時才會這樣；沒有圓角的、位置是整數的都對，由 CPU 畫的也對。原因是 `WgpuRenderer::scissor` 把 clip 的位置和寬高各自捨去小數，`main` 上就有，影片和捲動的容器也走這裡；2D 的畫布改由 GPU 畫之後才碰到。改成照 cc 的 `ToEnclosingClipRect`，clip 蓋到一點點的點都算，離整數不到 1/256 的當成整數（Chromium 是 0.00001，`f32` 在幾千的位置差得比這個多）。
  - 改完之後，五種縮放、有沒有圓角、三種大小的畫布，四邊都和 CPU 畫的一樣；上面那頁縮放成六種大小，也沒有差超過 16/255 的。
  - 圓角的弧線上，兩邊原本就最多差 16：GPU 照 Chromium 的 fast rounded corners 估計一個點蓋到多少，CPU 算的是實際的面積。沒有改。
  - 測試：`viz` 多兩個，`effects_are_on_the_canvases_that_the_gpu_process_draws` 多一個縮小的圓角畫布，而且每個畫布的邊上都有東西。mutation test 9 個：7 個抓到；另外兩個是等價的（空的 clip 另外處理、不超過貼圖的大小），那兩段多餘，拿掉了。一開始還漏掉「畫布少了右邊」，因為測試裡的畫布邊上是透明的，改了之後抓到。
  - 改完再跑：`viz` 和 `shell` 的測試；reftest 的 `transforms`、`scroll`、`effects`、`canvas`、`hidpi`、`position`、`frames` 64 個（`--gpu-raster`），都過。WPT 的 `css-transforms`、`css-overflow`、`css-backgrounds`、`css-masking`、`compositing` 和畫布的兩個目錄共 20,221 項，4 項和預期不同（`text-overflow-012`、`020`、`022` 和 `webkit-line-clamp-027`），沒有這個修正時也一樣。
- **真的視窗，使用者看過**：同樣一頁 48 張畫布，捲動、縮放、改視窗大小、切換分頁（快速切，和離開 8.8 秒再切回來）都正常，沒有空白、沒有閃。machopo 沒有縮放網頁的功能，縮放是網頁自己用 `transform` 做的。另外用滑鼠在一張和視窗一樣大的畫布上畫，也正常，20 多秒裡沒有一格超過 25 ms。
- **耗電**：`chart`，2048×1388 的視窗，由 CPU、GPU、GPU、CPU 畫各 190 秒，亮度固定、沒有碰電腦。整台電腦由 CPU 畫是 6.89、6.58 W，由 GPU 畫是 2.88、2.71 W，少了 59%（少 3.9 W）。都有 60 fps；machopo 的 CPU 用量從一顆核心的 88% 降到 44%。瓦數是 `AppleSmartBattery` 的 `AccumulatedSystemLoad`，每次取 119 秒的平均。

**4d，Windows 的結果**（2027-01-02；i9-13900K、RX 7900 XTX、3840×2160 59 Hz、Windows 11；數字在 `details.md` 的「Windows 上量到的」）：

1. 測試：第一次整個 workspace 失敗 1 個，`gpu_raster::canvases_are_drawn_on_others_where_they_are`，電腦很忙時 24 輪失敗 21 輪。是真的 bug（下面的第 1 個）；修好之後一樣忙，27 輪都過。五個都修好之後整個 workspace 12,777 個通過、0 個失敗、14 個略過，clippy 沒有警告。接上 macOS 的修正之後再跑一次，12,778 個通過、1 個失敗：`event_loop::a_parser_parses_on_while_responses_keep_coming`，測試的 server 送 1.7 MB 的網頁時連線被重設，RFC 0282 也記過一次，沒有查原因；之後單獨跑 20 次、`shell` 整套再跑一次都過。
2. 速度：通過。由 GPU 畫的每格 CPU 時間是現在的 0.33 倍（2560×1452，11 種的中位數）和 0.16 倍（3840×2178），沒有一種比現在慢；是 Chrome 的 0.96 和 1.11 倍。量測工具裡有幾種只有 55 到 58 fps，是 Windows 上沒有視窗時的計時器不準；真的視窗裡量最重的幾種（`canvas`、`shapes`、`fills`、`lighter`，3584×2129）都是 59.9 fps，5 秒裡沒有一格超過 20 ms。
3. 真的視窗：96 個畫布的一頁，滾輪捲動、跳著捲、改大小、縮放、`zoom`、切分頁、縮到最小再回來，邊做邊截螢幕 1,199 張，沒有一張有空白的畫布，沒有 `contextlost`。對照組（故意留一個沒畫的）20 張都抓到。切分頁時有一格是白的，不加 `--gpu-canvas` 也一樣，不是這份 RFC 造成的，記在 `docs/limitations.md`。
4. 看不到的分頁：第一次沒過，8 個每格都畫的 4K 畫布切走後還有 1,109 到 1,175 MiB；修好之後 340 到 374 MiB（15 次），關掉網頁回到 82 MiB。切回來馬上看得到。
6. 顯示卡的記憶體：電腦 63.6 GiB，一個網頁的上限是四分之一，15.9 GiB；加上正在用的 1.6 GiB 是 17.5 GiB，比顯示卡的 24 GiB 少，所以一個網頁用不完，沒有試。所有網頁合計可以到一半，31.8 GiB，比顯示卡多：兩個這樣的網頁會用完，那時的處理見 4a。

找到、修好的五個（1、3、4、5 在三個平台共用的程式裡；2 在 Windows 和 Linux 上，Metal 不看那個設定）：

1. 視窗關掉時，它排著還沒畫的畫布被丟掉，可是別的視窗可能有它的圖，畫出來是空白。改成排著的畫完才結束（`renderer` 的 `CanvasRaster`）。
2. wgpu 一次向驅動要最多 64 MiB，一張 4K 的圖要 32.06 MiB，比一半多一點，剩下的一半放不下另一張，白白占著。改成最多 16 MiB，大的圖自己一塊（`viz` 的 `DRIVER_MEMORY_BLOCKS`）。4b 猜的「多約 90 MiB」就是這類。
3. 藏起來的分頁，Viz 留著它最後一個 frame，裡面的圖和畫布自己留的不是同一張，所以一個畫布兩張。改成藏之前先把還沒畫的 commit 畫出來；commit 還在等畫布的圖時，等它畫完才藏（`ProxyImpl`）。
4. 分頁藏起來時已經在路上的 main frame 照樣跑，又換一次圖。改成不跑，等分頁再顯示（和 Chromium 的 `ProxyMain::BeginMainFrame` 一樣）。
5. 瀏覽器剛開時 shader 還沒編好，畫布的頭幾格由 CPU 畫、當圖片送給 GPU process。沒有人要的圖片要等下一批 tile 才放掉，只有畫布在動的網頁一直沒有下一批，8 個 4K 的多占 256 MiB。改成畫完一個 frame 就放掉。

- mutation test：`mutants-closed.toml` 2 個都抓到，其中一個是停不下來的等待，靠逾時發現；`mutants-kept.toml` 18 個都抓到。第一輪漏掉 5 個：一個是多餘的程式，刪掉了；其他的補了測試，其中記憶體那個補兩次才抓到，因為我以為兩張圖會共用一塊，印出來才知道一塊只放得下一張。
- 沒有修的：
  - 很多小畫布的一頁（96 個 450×300）切走後，畫布各只剩一張（共 72 MiB），但散在很多塊裡，塊要全空才還給驅動：用到 268 MiB，占著 484 MiB。一次最多要 4 MiB 時只少 45 MiB，所以維持 16。同一頁開關 7 次沒有變多。
  - 同一頁另外占著幾百 MiB 的系統記憶體：反覆開關 60 次，從約 200 MiB 長到 550 MiB，第 40 次之後不再長（551、551、550）；不用 GPU 畫時是 50 MiB。原本只開關 7 次，寫成停在 300 到 370 MiB，次數不夠。GPU process 自己的記憶體（private，和前面那項有一部分重疊）同時從約 220 長到 1,741 MiB，不用 GPU 畫時是 376。是 wgpu 留著重用的 D3D12 command list，後來改成一批最多 8 張，見最後的「很多小畫布為什麼多占記憶體」。
  - 畫布自己用的圖片（`GpuCanvases`）沒有人要了，還是等下一批或分頁藏起來才放掉。
  - 藏起來時 commit 在等圖片解碼的話不等它，那一次還是兩張。
- **Linux 要再量一次**第 4 項，而且要量每格都畫的、剛開瀏覽器就量的：之前在 Linux 上只量畫好就不動的，那種在 Windows 上修之前也是好的（341 MiB），所以看不出來。macOS 已經這樣再量過，見下面。另外要量很多小畫布的一頁反覆開關之後 GPU process 的記憶體：wgpu 的 Vulkan 後端也把 command buffer 全部留著。

**4d，macOS 再驗證一次**（2027-01-02，同一台 MacBook Air，插著電，branch 在 `cc7864089`，有 Windows 上修好的五個；沒有視窗）：

- **測試**：上面第 1 項的 6,746 個都過，clippy（`compositor`、`raster`、`renderer`、`viz`、`shell`）沒有警告。平常略過的 `canvases_are_drawn_with_the_gpus_videos_where_they_are` 手動跑也過。
- **看不到的分頁**：過了。剛開的瀏覽器，8 個 3840×2160 的畫布每格都畫，切走 6.5 到 8 秒後 GPU process 的 `footprint`，12 次都是 362 到 390 MiB；空的時候是 117，所以每個畫布約一張。五個修正之前的版本照樣量，12 次裡有 2 次多留（615 和 739 MiB），其他 10 次是 362 到 390 MiB。切回來到拿到截圖約 0.12 秒。
- **畫得對不對**：上次自動比的三種（48 張畫布的一頁、六種縮放、畫布的四邊）再跑一次，結果一樣，沒有讀回來過。
- **速度**：沒有變。`chart`、`fills`、`lighter`、`canvas`、`texture`、`worker` 各量一輪，由 GPU 畫的每格 CPU 時間是 5.2 到 8.2 ms，都有 59 到 60 fps。
- **找到並修好一個：關掉分頁之後，有時約 250 MiB（8 張圖）沒有馬上還**。修之前 62 次裡有 14 次，其他的 8 秒內都回到 91 到 223 MiB。留著的至少 25 秒不會自己還，同一個瀏覽器再開關一次分頁後大多就還了，不會一直長。Windows 上修好的五個之前的版本也會（4 次裡有 1 次）。
  - 原因：wgpu 只在有東西 submit 或 `poll` 時才看 GPU 做完了沒有，做完才放掉貼圖。關掉分頁之後沒有東西再畫，最後一個 frame 用過的圖就一直等著。影片的圖也有這個問題，已經用 `GpuContext::drop_once_read` 處理：還有在等的就每 20 ms 看一次。
  - 改法：`WgpuRenderer::draw` 畫完一個 frame 之後也呼叫 `drop_once_read(())`，三個平台都走這裡。修好之後照樣關 27 次，都還了（84 到 117 MiB）。
  - 代價量不出來：修之前和之後輪流各 5 次，一張每格都畫的圖表，所有 process 的 CPU 時間中位數是每格 4.75 和 4.70 ms，喚醒 CPU 都是每格 1.8 次；網頁不動時每秒 0.4 ms、約 2 次，也一樣。沒有用電池量瓦數。
  - 測試：`viz` 的 `the_gpu_is_looked_at_till_it_has_drawn_a_frame`（讓 GPU 停著，所以不靠時間差）。`a_decoder_has_its_textures_again_once_the_gpu_has_read_them` 裡「畫完之後沒有東西在等」那一句拿掉了，因為現在 frame 本身就在等。mutation test（`mutants-drawn.toml`）4 個都抓到；第一輪漏掉「在畫之前就呼叫」，因為第一次畫之前還有沒送出的上傳，改成測第二次畫的。
  - 改完再跑：`viz` 574 個、`shell` 1,590 個，都過。`a_signal_ends_machopo_as_closing_it_does` 失敗過一次，是因為放在 shell 的背景工作裡跑（背景工作忽略 SIGINT），在前景跑 25 次都過。Linux 上還沒跑過；Windows 上的見下面。
- 沒有看的：真的視窗（使用者是在這五個修正之前看的）、切分頁時有沒有一格是白的。

**4d，Windows 再驗證一次**（2027-01-02，同一台桌機，branch 在 `d0b03688d`；「舊版」是 macOS 的兩個 `viz` 修正之前、有 Windows 上修好的五個）：通過，沒有找到新的錯。

- **測試**：整個 workspace 12,780 個通過、0 個失敗、13 個略過，clippy 沒有警告。macOS 加的 `the_gpu_is_looked_at_till_it_has_drawn_a_frame` 在 Windows 上也抓得到：拿掉 `drop_once_read(())` 那一行就失敗。
- **看不到的和關掉的分頁**：剛開的瀏覽器，8 個 3840×2160、每格都畫，新舊兩版輪流各 12 個。切走 7 秒後是 358 到 376 MiB（舊版 359 到 375），切回來約 55 ms；切走之後關掉，和看得到時直接關掉，8 秒後都是 100 到 118 MiB（舊版 101 到 118）。macOS 上「關掉之後有時多留 250 MiB」，舊版 24 次裡一次也沒有，所以這台上看不出修正的效果，只看得出沒有壞。
- **代價**：沒有。新舊兩版輪流各 8 次，2560×1452 的 `chart` 每格用的 CPU 週期（`QueryProcessCycleTime`，所有 process），中位數是 14.66 和 14.60 百萬個，GPU process 是 2.52 和 2.48；網頁不動時每秒 0.35 和 0.33 百萬個。
- **速度**：沒有變。`chart`、`fills`、`lighter`、`canvas`、`texture`、`worker` 各量一輪，由 GPU 畫的每格 CPU 時間是 2.4 到 9.6 ms。
- **真的視窗**：同一頁 96 個畫布、同樣的動作跑兩次，每次截螢幕約 1,200 張，沒有空白的畫布，沒有 `contextlost`，不動時 60 fps。切分頁時那一格白的還在。
- **很多小畫布的一頁**，照「Windows 上量到的」那個表再量，新舊兩版各 8 次：切走 9 秒後的中位數是 550 和 566 MiB（530 到 627），關掉後 430 和 415 MiB（357 到 469）。每次差到 100 MiB，表裡的是只量一次的。
- 系統記憶體那一項原本寫得不對，改在上面「沒有修的」裡。

**很多小畫布為什麼多占記憶體**（2027-01-02，同一台桌機，Windows）：查到原因，改成一批最多 8 張（「已決定的事項」第 11 條）。

- 和畫什麼無關：同一頁的八種畫布（不動的、每格重畫的、worker 的、WebGL 畫進來的……）各自 96 個、反覆開關 30 次，八種都會，GPU process 的 private 是 799 到 1,242 MiB。
- wgpu 每個 render pass 開兩份 command list（換 texture 狀態的一份、畫的一份），畫完留在那個 command encoder 的 `free_lists` 裡重用，不會刪；encoder 也全部留著重用。每個畫布一個 pass，一批 96 個就要 194 份，每個 encoder 遲早都輪到這麼大的一批。在 wgpu 裡加計數來數，開關 20 次之後 29 個 encoder 共留著 4,578 份，網頁關掉也還在。heap 裡對得上：85,456 bytes 的有好幾千塊，是驅動替每一份配的。
- 先猜錯的：以為是 encoder 太多，數了只有 9 到 29 個；wgpu 的 texture 和 buffer 在網頁關掉後都有還。
- Metal 後端用完就丟，所以 macOS 沒有這個問題。Vulkan 後端的寫法和 D3D12 一樣，多少沒有量。
- 試過兩種修法，同一頁開關 20 次（開發版，所以和上面的數字不能直接比）：

| | 留著的 list | private，MiB（空的是 375） | 系統記憶體，MiB | 每格的 CPU 週期，百萬個：全部 / GPU process |
| --- | --- | --- | --- | --- |
| 一批最多 256 張（原本的） | 4,578 | 2,057 | 510 | 41.4 / 23.5 |
| 一批最多 8 個畫布，tile 照舊 | 1,492，還在慢慢多 | 1,090 | 202 | 40.3 / 24.4 |
| wgpu 每個 encoder 最多留 32 份（要 fork） | 960 | 1,399 | 571 | 46.4 / 31.0 |

- 做的是第二種，tile 也一起限制（`protocol` 的 `MAX_BATCH_TILES`）。只限制畫布時，一個 encoder 一次最多還是用到 58 份，8 個畫布用不到那麼多，應該是 tile 的；都限制之後最多 34。同一頁開關 60 次，三個同時跑，開發版：

| 開關幾次後 | 原本的：list／private／系統記憶體，MiB | 一批最多 8 張 | 用 CPU 畫畫布 |
| --- | --- | --- | --- |
| 10 | 約 3,700／1,754／450 | 約 820／867／112 | 約 110／487／40 |
| 30 | 約 4,700／2,089／513 | 約 1,080／932／131 | 126／497／43 |
| 50 | 約 4,900／2,142／493 | 約 1,180／1,020／136 | 126／497／43 |
| 60 | 5,044／2,159／503 | 1,216／1,004／141 | 126／498／43 |

- **代價**，新舊輪流量，每格所有 process 的 CPU 週期，中位數，百萬個：96 個畫布的那一頁 39.3 變 40.5（GPU process 22.8 變 24.5），兩版都有 60 fps；一直捲動的文字頁 20.4 和 19.8；每格跳 1,700 像素的 21.5 和 20.6，都在誤差裡。用 GPU 畫的 tile 最大 2048×512，一格通常只有幾塊，本來就不到 8。
- 一個測試的意思跟著變了：15 個很複雜的 tile 原本是因為命令太多才分批，現在會先因為塊數分批，所以改成 5 個更複雜的，並且確認第一批真的不到 8 塊。
- **做過的檢查**：整個 workspace 12,782 個通過、0 個失敗、13 個略過，clippy 沒有警告。不動的那一頁（96 個畫布，分成 12 批以上）改前改後的截圖每個像素都一樣。
- mutation test：`mutants-batches.toml` 7 個都抓到。舊的 `mutants-canvases.toml` 第一個和現在的程式對不上了（`LEAST_PIXELS` 那一行後來改過），整份跑不起來，沒有在這裡修。

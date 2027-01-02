# RFC 0290 的細節：用 GPU 畫 2D 的 canvas

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 量到的

2026-12-31，`4cbb82908`（`perf` profile），一台 Linux 筆電（Ryzen AI 9 HX 370，內建的 Radeon 890M），不開視窗，1280×800 的視窗。RFC 0284 做完之後在 `34ab480f6` 重量過一次（scale 2），六種都差不到 0.3 ms。

### 每一格要多久

一個蓋滿視窗的畫布，每個 `requestAnimationFrame()` 重畫一次：

| 名稱 | 每一格畫什麼 |
| --- | --- |
| blank | 清掉整張，一個 80×80 的方塊 |
| chart | 清掉整張，8 條 400 個點的折線，40 個字串 |
| shapes | 清掉整張，1,500 個半徑 16 的圓 |
| sprites | 清掉整張，800 張 64×64 的 `ImageBitmap` |
| fills | 不清，30 個佔四分之一畫面的漸層 |
| lighter | 塗黑，500 個半徑 40、`lighter` 的圓 |

每一格的 CPU 時間（ms，所有 process、所有 thread 加起來），量 3 秒取平均。Chrome 的視窗扣掉工具列，畫布矮一成。

scale 2，我們的畫布 2560×1452，Chrome 的 2560×1314：

| | 我們 | fps | `CanvasRaster` | GPU process 的 main thread（上傳） | compositor（重畫 tile） | Chrome 用 GPU | fps |
| --- | --- | --- | --- | --- | --- | --- | --- |
| blank | 11.7 | 60 | 5.8 | 2.7 | 1.8 | 2.5 | 60 |
| chart | 13.5 | 60 | 7.5 | 2.3 | 1.8 | 3.2 | 60 |
| shapes | 18.1 | 60 | 10.5 | 2.8 | 1.9 | 4.0 | 60 |
| sprites | 22.3 | 57 | 15.4 | 3.7 | 1.8 | 4.5 | 60 |
| fills | 31.6 | 39 | 22.3 | 4.6 | 2.8 | 1.9 | 60 |
| lighter | 12.4 | 60 | 5.6 | 2.8 | 1.9 | 2.7 | 60 |

scale 3，我們的 3840×2178，Chrome 的 3840×1971：

| | 我們 | fps | Chrome 用 GPU | fps |
| --- | --- | --- | --- | --- |
| blank | 31.4 | 47 | 3.8 | 60 |
| chart | 33.7 | 42 | 3.1 | 60 |
| shapes | 38.5 | 35 | 3.9 | 60 |

GPU 自己忙的時間（驅動報的）：scale 2 我們 2.9 到 4.4 ms，Chrome 1.6 到 5.2 ms；scale 3 我們約 7.3 ms，Chrome 2.7 到 4.4 ms。所以改成 GPU 畫之後，GPU 不一定更忙。

**Chrome 不開視窗時預設不用 GPU**，要加 `--enable-gpu --use-angle=vulkan --enable-features=Vulkan --ignore-gpu-blocklist`，並且用 `SystemInfo.getInfo` 確認。沒加的時候它也是 CPU 畫，這六種每格是 5.5 到 26.8 ms，不能當成「Chrome 用 GPU」的數字。

### 自己一層的畫布要多少

WebGL 的 canvas 已經是自己的 layer，所以拿它看「怎麼顯示」這一段本身多貴。`34ab480f6`，畫布 2560×1452，每一格只清成另一個顏色，上面有一行白色的標題；「混色」是標題有 `mix-blend-mode: difference`：

| | CPU，全部加起來 | GPU | GPU 的記憶體 |
| --- | --- | --- | --- |
| WebGL，自己一層 | 1.6 ms | 3.0 ms | 285 MiB |
| 同上，標題混色 | 2.0 ms | 3.8 ms | 334 MiB |
| 2D（blank），畫進 tile | 11.9 ms | 4.5 ms | 223 MiB |
| 同上，標題混色 | 12.0 ms | 4.9 ms | 232 MiB |

- 自己一層時，除了畫布本身要畫的，每一格不到 2 ms。
- 跨 layer 的混色每一格多 0.4 ms 的 CPU、0.8 ms 的 GPU 和約 50 MiB；畫進 tile 時多 0.1 ms、0.4 ms 和約 10 MiB。差別比省下的小很多。
- WebGL 的記憶體有一部分是 ANGLE 自己的，2D 的畫布用不到。

### 很多小畫布要多少

`34ab480f6`，2027-01-01，畫面 scale 2，64×64 的畫布，每張每一格都重畫（底色加一條折線）。CPU 是全部的 process 加起來，每一格，量兩輪：

| | 1 張 | 100 張 | 100 張的 GPU |
| --- | --- | --- | --- |
| machopo，用 CPU 畫、畫進 tile | 1.9 ms | 5.9、6.2 ms | 2.3、3.1 ms |
| Chrome，用 GPU 畫、各自一層（預設） | 2.1、2.2 ms | 7.8、7.3 ms | 3.2、2.8 ms |
| Chrome，小的用 CPU 畫（關掉 `AcceleratedSmallCanvases`） | 2.7、2.1 ms | 9.0、9.1 ms | 2.4、2.2 ms |

小的畫布搬到 GPU，Chrome 省了約 1.5 ms，但我們現在用 CPU 畫的已經比它少。

### 畫布的 thread 在做什麼

`perf` 照函式的名稱粗分（2560×1452）：

| | 上色 | 複製和清除 | 算形狀 |
| --- | --- | --- | --- |
| blank | 77% | 22% | 0% |
| chart | 61% | 21% | 15% |
| shapes | 47% | 14% | 30% |
| sprites | 78% | 16% | 4% |
| fills | 86% | 12% | 0% |
| lighter | 39% | 24% | 30% |

`raster::draw_into` 每一格都把整張舊的當成圖片畫進場景（混色要看得到底色），再整張重新算一次；Viz 還拿著舊的快照，所以又先複製一份。這就是 blank 也要 5.8 ms 的原因。

### `vello_gpu` 畫一格要多久

一個獨立的程式，用 fork 的 `cf63c046` 直接畫在一張 texture 上，不經過 process。中位數，ms，2560×1452：

| | 記錄（算形狀） | 交給驅動 | GPU | GPU，先貼舊的那張 |
| --- | --- | --- | --- | --- |
| blank | 0.0 | 0.1 | 0.0 | 1.0 |
| chart，沒有字 | 1.9 | 0.1 | 0.3 | 1.4 |
| shapes | 3.4 | 0.3 | 0.8 | 1.7 |
| sprites | 0.2 | 0.2 | 0.9 | 1.6 |
| fills | 0.0 | 0.2 | 2.8 | 3.4 |
| lighter，50 個圓 | 0.4 | 1.8 | 2.1 | 2.8 |
| lighter，500 個圓 | 2.4 | 24.6 | 7.7 | 8.1 |
| `destination-out`，500 個圓 | 2.1 | 20.1 | 7.9 | 8.1 |
| `multiply`，500 個圓 | 2.2 | 20.4 | 7.8 | 5.9 |

- 不是預設的混色，每一筆約 40 µs，因為 `Scene::with_optional_blend_layer` 每一筆開一個圖層。
- **這些圖層併不起來**。排程把混色排在「底已經畫好」的下一輪，而底就是前一筆混完的結果，所以每一筆自己一輪（`schedule/mod.rs` 的 `compose_layer`）。500 個 `lighter` 的圓，2560×1452，「交給驅動」的時間：

  | | 暫存的圖至少 512×512（預設） | 4096×2048 |
  | --- | --- | --- |
  | 隨機擺，有的重疊 | 24.6 ms | 20.9 ms |
  | 排成格子，完全不重疊 | 16.0 ms | 15.9 ms |
  | 500 個先照平常疊好，整層混一次（結果不一樣，只拿來比） | 0.35 ms | 0.39 ms |

  RFC 0284 的遮罩併得起來，因為每一個遮罩的底是它自己那一組，彼此獨立。
- 3840×2178 上，blank、chart、shapes 的記錄和交給驅動都差不多，先貼舊的那張時 GPU 是 1.6 到 2.4 ms。

### 估計做完之後

現在的時間，扣掉 `CanvasRaster`、上傳和重畫 tile，加上「記錄」和「交給驅動」。**沒有算**送過 process、檢查和 compositor 剩下的工作，原型要量的就是這些。

| | 現在 | 估計 | 比例 |
| --- | --- | --- | --- |
| blank | 11.7 | 1.5 | 0.13 |
| chart | 13.5 | 3.9 | 0.29 |
| shapes | 18.1 | 6.6 | 0.36 |
| sprites | 22.3 | 1.8 | 0.08 |
| fills | 31.6 | 2.1 | 0.07 |
| lighter，不改 fork | 12.4 | 29 | 2.4 |
| lighter，用內建的混色，當成和 shapes 一樣快 | 12.4 | 4.8 | 0.39 |

### 原型量到的

2027-01-01，同一台筆電。每一格的 CPU 是所有 process 加起來，含寫成位元組、過 process 和檢查；「現在」是 `34ab480f6`。原型量的時候沒有別的東西在跑，兩種輪流量。

2560×1452，兩輪的平均：

| | 現在 | 原型 | 比例 | Chrome 用 GPU | GPU，現在 → 原型 | fps，現在 → 原型 |
| --- | --- | --- | --- | --- | --- | --- |
| blank | 11.8 | 1.5 | 0.13 | 2.5 | 3.0 → 2.4 | 60 → 60 |
| chart | 13.4 | 3.6 | 0.27 | 3.2 | 4.5 → 2.8 | 60 → 60 |
| shapes | 18.0 | 7.7 | 0.43 | 4.0 | 3.3 → 2.7 | 60 → 60 |
| sprites | 21.7 | 1.9 | 0.09 | 4.5 | 5.9 → 2.9 | 58 → 60 |
| fills | 31.8 | 4.3 | 0.13 | 1.9 | 3.7 → 5.2 | 39 → 60 |
| lighter | 12.2 | 5.5 | 0.45 | 2.7 | 3.1 → 2.9 | 60 → 60 |

3840×2178，一輪：

| | 現在 | 原型 | 比例 | GPU，現在 → 原型 | fps，現在 → 原型 |
| --- | --- | --- | --- | --- | --- |
| blank | 31.3 | 1.2 | 0.04 | 7.0 → 3.8 | 47 → 60 |
| chart | 34.0 | 4.7 | 0.14 | 7.3 → 4.3 | 42 → 60 |
| shapes | 37.7 | 8.9 | 0.24 | 7.3 → 3.9 | 36 → 60 |
| sprites | 39.5 | 1.9 | 0.05 | 9.7 → 4.5 | 34 → 60 |
| fills | 65.4 | 4.1 | 0.06 | 7.9 → 8.7 | 18 → 60 |
| lighter | 28.2 | 6.4 | 0.23 | 7.0 → 5.1 | 55 → 60 |

- 剩下的時間多半是 renderer 算形狀：shapes 4.4 ms、lighter 3.1、chart 1.9、fills 1.3。GPU process 的 main thread 是 0.6 到 1.9 ms。
- shapes、fills 和 lighter 還是 Chrome 的兩倍左右。

其他的內容，2560×1452，一到兩輪：

| | 現在 | 原型 | GPU，現在 → 原型 |
| --- | --- | --- | --- |
| 60 行字，每一格都不同 | 15.1 | 2.3 | 4.2 → 2.3 |
| 10 個 `multiply` 的長條，不重疊 | 8.7 | 1.8 | 2.9 → 3.2 |
| 500 個 `multiply` 的圓，很多重疊 | 13.9 | 13.0 | 3.2 → 16.4 |
| 14 張 300×240 的卡片，每張都在動 | 6.6 | 1.9 | 3.4 → 2.5 |
| 同上，都不動 | 0.7 | 0.5 | 0 → 0 |

**很多重疊的 `multiply` 在原型裡還不行**，後來解決了（下面的「要先讀底色的模式」）：CPU 只省一點，GPU 忙五倍，GPU 的記憶體從約 160 MiB 變成 700 到 900 MiB（暫存的圖層最多 8 張、每張 4096×4096）。原型已經讓連著、同一種模式、不重疊的幾筆共用一個圖層；共用之前是每秒 40 格、CPU 29 ms。

小的畫布，下限設成 1 量的，每張每一格都重畫（同「很多小畫布要多少」）：

| | 現在 | 原型 | GPU，現在 → 原型 |
| --- | --- | --- | --- |
| 1 張 64×64 | 1.9 | 1.5 | 1.9 → 2.0 |
| 1 張 128×128 | 1.9 | 1.5 | 2.0 → 1.9 |
| 1 張 256×256 | 2.3 | 1.6 | 2.1 → 1.9 |
| 1 張 512×512 | 2.3 | 1.8 | 2.3 → 1.9 |
| 100 張 32×32 | 4.9、4.9 | 5.3、5.6 | 2.7 → 2.8 |
| 100 張 64×64 | 5.9、6.0、6.0 | 5.9、5.8、5.7 | 2.8 → 3.0 |
| 100 張 128×128 | 9.8、9.6、10.2 | 6.2、6.4、6.0 | 3.3 → 3.2 |
| 100 張 256×256 | 15.8 | 7.6 | 3.7 → 3.2 |
| 100 張 64×64，只有 1 張在動 | 2.1、2.4 | 1.6、2.5 | 2.1 → 2.1 |

100 張時，64×64 打平，更小的反而慢一成；記憶體多約 15 到 30 MiB。

**畫出來的一樣嗎**：11 頁停在同一格，和 CPU 畫的比。其中一頁有全部 26 種 `globalCompositeOperation`，一頁有陰影、虛線、裁切、圖案、放射漸層、外框字和轉過的圖。差超過 2% 的只有零星幾個像素；最大的差在 `lighter` 的圓的邊緣（23/255）：顏色超過 1 時，GPU 是先乘覆蓋率再加，CPU 是加完再照覆蓋率混。

**快取的重複**：見下面的「字和圖片的快取」。

**改了 fork 多少**：上游原有的檔案多 238 行、少 77 行，另外加測試 54 行；新的檔案 101 行。

**做的時候發現的**，正式做時要顧到：

- 要貼在下面的上一張，要留到這一批送出去才能放掉。先放掉的話，GPU process 會把這一批當成壞訊息。
- 換頁時上一張可能已經跟著它的 layer 不見了，這不是壞訊息，當成空的。
- GPU process 留著重用的 texture 上限是 32 MiB，一張 3840×2178 就要 33 MiB，所以永遠用不到。原型先改成 160 MiB。
- 暫存的圖層最高 2048，3840×2178 的放不下。原型先改成 4096。
- **fork 的內建混色還沒守住 Vello 的一個約定**：塗底的顏色和場景分開，不當成混色的底。畫布的底是透明的，不受影響；網頁的 tile 底是白的，直接畫在上面的 `destination-over` 會和 CPU 畫的不同。正式做時，底不是透明的要照舊先畫在圖層上。
- 沒開圖層的清除和 `copy`，用「減掉不透明的黑色」和平常的畫法就畫得出來。

### 第 1 段做完量到的

2027-01-01，同一台筆電，`python3 scripts/bench.py canvas`：三種畫法輪流量，各三輪、每輪 5 秒，取中位數。三種的畫布一樣大（前面的表裡 Chrome 的矮一成）。每一格是「現在用 CPU 畫 / 用 GPU 畫 / Chrome 用 GPU 畫」。

2560×1452：

| | CPU，ms | GPU，ms | GPU 的記憶體，MiB | fps |
| --- | --- | --- | --- | --- |
| blank | 11.8 / 1.8 / 2.9 | 3.1 / 2.4 / 1.7 | 161 / 154 / 119 | 60 / 60 / 60 |
| chart | 13.7 / 4.4 / 3.6 | 4.7 / 2.7 / 2.8 | 162 / 155 / 254 | 60 / 60 / 60 |
| shapes | 18.3 / 7.7 / 5.2 | 3.0 / 3.9 / 2.5 | 161 / 154 / 119 | 60 / 60 / 60 |
| sprites | 22.3 / 2.4 / 5.5 | 3.6 / 2.8 / 2.6 | 161 / 155 / 134 | 58 / 60 / 60 |
| fills | 33.4 / 4.9 / 2.2 | 4.1 / 6.6 / 5.9 | 161 / 155 / 119 | 38 / 60 / 60 |
| lighter | 12.6 / 5.9 / 3.8 | 3.1 / 3.0 / 3.8 | 161 / 155 / 119 | 60 / 60 / 60 |
| multiply | 13.9 / 7.0 / 4.2 | 3.2 / 3.5 / 3.8 | 161 / 158 / 119 | 60 / 60 / 60 |
| darken | 14.1 / 7.3 / 4.1 | 3.1 / 8.9 / 3.7 | 161 / 239 / 119 | 60 / 60 / 60 |

3840×2178：

| | CPU，ms | GPU，ms | GPU 的記憶體，MiB | fps |
| --- | --- | --- | --- | --- |
| blank | 30.8 / 2.0 / 3.1 | 7.3 / 3.6 / 3.2 | 273 / 254 / 267 | 47 / 60 / 60 |
| chart | 33.2 / 5.3 / 3.8 | 7.4 / 3.9 / 4.7 | 273 / 255 / 569 | 43 / 60 / 60 |
| shapes | 37.3 / 9.1 / 4.8 | 7.6 / 5.3 / 4.5 | 273 / 254 / 267 | 36 / 60 / 60 |
| sprites | 39.2 / 2.6 / 4.7 | 7.5 / 4.1 / 4.3 | 273 / 255 / 267 | 34 / 60 / 60 |
| fills | 64.2 / 5.4 / 2.6 | 8.6 / 12.8 / 9.1 | 271 / 259 / 267 | 19 / 60 / 60 |
| lighter | 27.7 / 7.0 / 3.3 | 7.3 / 5.4 / 5.6 | 273 / 255 / 267 | 54 / 60 / 60 |
| multiply | 30.9 / 7.8 / 3.4 | 7.4 / 5.7 / 5.6 | 273 / 257 / 267 | 46 / 60 / 60 |
| darken | 31.3 / 8.6 / 3.4 | 7.4 / 13.0 / 5.6 | 273 / 481 / 267 | 45 / 60 / 60 |

- **CPU 時間是現在的幾倍**，前六種的中位數：2560×1452 上 0.24，Chrome 是 0.26；3840×2178 上兩個都是 0.12。
- **每一種分開看，八種裡有六種還是比 Chrome 慢**，是它的 1.2 到 2.6 倍，差在算形狀（上面的「原型量到的」）；空白的和小圖比它快。
- GPU 比現在忙的：`darken` 這類要先讀底色的，和很大的漸層（3840×2178 上一格 12.8 ms，離 16.7 不遠）。Chrome 的漸層也最忙。

MotionMark 裡用 2D 畫布的四項（版本和跑法同 [RFC 0282 量的](../0282-tiles-on-the-gpu/details.md#motionmark)，每項 10 秒，兩種輪流各三輪，中位數），分數越高越好：

| | 用 CPU 畫 | 用 GPU 畫 | 幾倍 |
| --- | --- | --- | --- |
| Canvas Arcs | 849 | 882 | 1.04 |
| Canvas Lines | 9,556 | 11,491 | 1.20 |
| Paths | 7,869 | 7,652 | 0.97 |
| Images | 205 | 207 | 1.01 |
| 整段用掉幾個 CPU | 0.82 | 0.62 | 0.76 |

- CPU 少用兩成四，分數卻差不多：這些測試一直加東西，加到趕不上 60 fps 為止。Canvas Arcs 和 Paths 最忙的是算形狀的那條 thread（`CanvasRaster`，分別到 87% 和 66%），兩種畫法都要算。
- Images 是很多張 50×50 的畫布，比下限（128×128）小，兩種都由 CPU 畫，所以沒有差。
- Paths 慢 3%，三輪都不重疊，沒有查為什麼。

### 第 2 段做完量到的

2027-01-01，同一台筆電，跑法和上面一樣，多了 `--video`（1080p、60 fps 的 VP9）。每一格是「現在用 CPU 畫 / 用 GPU 畫 / Chrome 用 GPU 畫」：

| | 畫布 | CPU，ms | GPU，ms | GPU 的記憶體，MiB | fps |
| --- | --- | --- | --- | --- | --- |
| canvas：畫另一個畫布 | 2560×1452 | 24.3 / 4.3 / 3.8 | 3.4 / 2.7 / 3.0 | 161 / 156 / 134 | 51 / 60 / 60 |
| webgl：畫 WebGL 畫的 | 2560×1452 | 221.0 / 2.7 / 3.0 | 57.2 / 6.1 / 6.4 | 293 / 304 / 296 | 4 / 60 / 60 |
| texture：當 WebGL 的 texture | 2560×1452 | 19.3 / 3.8 / 3.2 | 5.4 / 6.6 / 6.7 | 302 / 370 / 432 | 60 / 60 / 60 |
| video：畫影片 | 2560×1452 | 26.4 / 2.3 / 14.7 | 7.6 / 5.8 / 3.6 | 245 / 237 / 157 | 43 / 60 / 60 |
| canvas | 3840×2178 | 51.2 / 4.5 / 3.3 | 7.7 / 4.6 / 4.6 | 274 / 319 / 335 | 24 / 60 / 60 |
| webgl | 3840×2178 | 517.5 / 5.3 / 2.8 | 202.2 / 9.7 / 8.8 | 577 / 689 / 634 | 2 / 60 / 60 |
| texture | 3840×2178 | 39.4 / 4.6 / 12.9 | 10.7 / 9.3 / 10.8 | 601 / 736 / 970 | 30 / 60 / 60 |
| video | 3840×2178 | 56.6 / 2.5 / 13.6 | 15.9 / 7.9 / 4.8 | 358 / 336 / 306 | 22 / 60 / 60 |

- 四種都到 60 fps，CPU 時間是現在的 1/5 到 1/100。差最多的是畫 WebGL 畫的：每一格畫 21 次，以前每畫一次就讀回來一次。
- `texture` 的前兩個數字是改成「網頁不等畫布送出去」（「2D 的畫布當 WebGL 的 texture」）之後另外量的，Chrome 的是之前那一次量的。
- **video 不能和 Chrome 比 CPU**：它這樣開時用 CPU 解 VP9（它自己說的是 `VpxVideoDecoder`），這裡用顯示卡解。
- Chrome 的 `texture` 在 3840×2178 上三輪是 13.0、6.6 和 12.9 ms，不穩定，沒有查為什麼。
- `webgl` 在 3840×2178 上比 2560×1452 多花一倍，多的都在 GPU process 向驅動要 texture：2 秒裡要了 61 次、共 426 ms，2560×1452 上一次都沒有。一格要兩張（WebGL 的複本和畫布的下一張），留著重用的照「現在有幾張圖」算，常常只留得下一張。第 4 段改成一張還在的圖留三張備用、5 秒沒用就放掉：每格的 CPU 從 3.2、3.1 變成 1.7、2.1 ms，記憶體一樣（兩輪）。

### 第 3 段做完量到的

2027-01-01，同一台筆電，三輪、每輪 3 秒的中位數。三種畫的是同一張圖表：`chart` 由頁面畫；`worker` 由 worker 畫在 `transferControlToOffscreen()` 拿來的畫布上；`bitmap` 由 worker 畫在自己的畫布上，`transferToImageBitmap()` 送給頁面，放到 `bitmaprenderer` 上。每一格是「現在用 CPU 畫 / 用 GPU 畫 / Chrome 用 GPU 畫」：

| | 畫布 | CPU，ms | GPU，ms | GPU 的記憶體，MiB | fps |
| --- | --- | --- | --- | --- | --- |
| chart | 2560×1452 | 13.6 / 4.5 / 3.8 | 4.6 / 2.8 / 2.7 | 159 / 155 / 239 | 60 / 60 / 60 |
| worker | 2560×1452 | 15.9 / 4.0 / 3.7 | 3.2 / 2.7 / 2.7 | 161 / 157 / 239 | 60 / 60 / 60 |
| bitmap | 2560×1452 | 16.2 / 4.6 / 6.0 | 3.2 / 2.6 / 3.0 | 161 / 157 / 284 | 60 / 60 / 60 |
| chart | 3840×2178 | 33.3 / 5.4 / 3.8 | 7.3 / 3.9 / 4.5 | 273 / 255 / 535 | 43 / 60 / 60 |
| worker | 3840×2178 | 35.0 / 5.1 / 4.0 | 7.3 / 4.0 / 4.6 | 281 / 257 / 568 | 30 / 60 / 60 |
| bitmap | 3840×2178 | 35.3 / 5.4 / 11.8 | 7.2 / 3.8 / 3.6 | 273 / 256 / 636 | 30 / 60 / 60 |

- 由 GPU 畫時，在 worker 裡和在頁面上差不多，CPU 時間是由 CPU 畫時的 1/3 到 1/7，4K 也到 60 fps。
- `worker` 每格的 CPU 時間比 Chrome 多 8 % 到 28 %，`bitmap` 比 Chrome 少 23 % 到 54 %。Chrome 的 `bitmap` 為什麼比它的 `worker` 多，沒有查。
- 記憶體在 4K 上不到 Chrome 的一半。

### 用電池時的耗電

2027-01-02，同一台筆電，用電池，`perf` 的 build，1400×880 的視窗（scale 1.33，畫布 1867×1075）。三種畫法輪流跑，各兩次，第二輪的順序反過來；每次先跑 20 秒讓讀數穩定，再量 40 秒。「晶片」是 CPU 和 GPU 合計（amdgpu 的 PPT），「整台」是電池的電流乘電壓，都是兩次的平均：

| | 晶片，W | 整台，W | CPU，% | fps |
| --- | --- | --- | --- | --- |
| chart，由 CPU 畫 | 7.8 | 16.3 | 94 | 60 |
| chart，由 GPU 畫 | 4.0 | 10.2 | 26 | 60 |
| chart，Chrome | 6.8 | 13.5 | 59 | 60 |
| sprites，由 CPU 畫 | 9.1 | 17.6 | 120 | 46 |
| sprites，由 GPU 畫 | 4.1 | 10.3 | 16 | 60 |
| sprites，Chrome | 4.2 | 10.4 | 33 | 60 |

- 由 GPU 畫比由 CPU 畫，晶片少用一半左右，整台少四成。sprites 由 CPU 畫還到不了 60 fps。
- 和 Chrome 比，chart 的晶片少四成，sprites 一樣。Chrome 的視窗小一點，畫布是 1835×1041，少 5 % 的像素。它的 chart 為什麼比 sprites 多用這麼多，沒有查。
- 晶片的兩次差在 0.2 W 以內。整台的起伏大得多，由 GPU 畫的兩次差到 1.4 W：兩輪的螢幕亮度不同，同一輪裡一樣。所以整台的小差別不能當真。

### macOS 上量到的

2027-01-02，MacBook Air（M4、24 GB，macOS 26.7.3，插著電），`python3 scripts/bench.py canvas`，三輪、每輪 5 秒的中位數。每一格是「現在用 CPU 畫 / 用 GPU 畫」，比例是後者除以前者。macOS 說不出 GPU 忙多久和佔多少記憶體；Chrome 沒有量。`video` 是 1080p 60 fps 的 H.264，由顯示卡解碼。

| | 2560×1452：CPU，ms | 比例 | fps | 3840×2178：CPU，ms | 比例 | fps |
| --- | --- | --- | --- | --- | --- | --- |
| blank | 11.1 / 2.6 | 0.23 | 60 / 60 | 20.9 / 2.7 | 0.13 | 60 / 60 |
| chart | 11.5 / 5.7 | 0.50 | 60 / 60 | 24.4 / 5.7 | 0.23 | 60 / 60 |
| shapes | 14.3 / 6.6 | 0.46 | 60 / 60 | 28.7 / 7.1 | 0.25 | 60 / 60 |
| sprites | 17.0 / 3.9 | 0.23 | 60 / 60 | 30.7 / 4.2 | 0.14 | 56 / 60 |
| fills | 22.3 / 6.4 | 0.29 | 60 / 60 | 48.3 / 5.8 | 0.12 | 28 / 60 |
| lighter | 11.1 / 5.6 | 0.51 | 60 / 60 | 21.0 / 5.8 | 0.28 | 60 / 60 |
| multiply | 12.0 / 5.8 | 0.49 | 60 / 60 | 25.4 / 6.3 | 0.25 | 60 / 60 |
| canvas | 17.1 / 5.8 | 0.34 | 60 / 60 | 36.3 / 6.7 | 0.18 | 42 / 60 |
| webgl | 125.0 / 4.9 | 0.04 | 5 / 60 | 262.7 / 4.9 | 0.02 | 2 / 60 |
| texture | 11.7 / 8.0 | 0.68 | 60 / 60 | 24.8 / 8.5 | 0.34 | 39 / 60 |
| worker | 19.3 / 6.3 | 0.32 | 60 / 60 | 27.1 / 7.4 | 0.27 | 60 / 60 |
| bitmap | 18.6 / 6.7 | 0.36 | 60 / 60 | 31.1 / 8.1 | 0.26 | 42 / 60 |
| video | 20.2 / 4.2 | 0.21 | 60 / 60 | 40.6 / 4.5 | 0.11 | 33 / 60 |

- **CPU 時間的中位數是現在的 0.34 和 0.23 倍**，最差的都是 `texture`，0.68 和 0.34 倍，沒有一種變慢。每一種都有 60 fps；由 CPU 畫時，3840×2178 上有七種掉格。
- `webgl` 由 CPU 畫時只有 5 和 2 fps：每一格都要把 WebGL 畫的讀回來。
- **看不到的分頁**：8 個 3840×2160 的，切到別的分頁之後 GPU process 剩 456 MiB，16 個剩 721 MiB（`footprint` 說的整個 process），每個畫布 33 MiB，剛好一張。剛畫完時 8 個是 644 MiB。切回來到拿到截圖約 0.1 秒，和切走之前每個像素都一樣。

### 看不到的分頁留著多少

2027-01-01，同一台筆電。很多個和視窗一樣大、畫好就不動的畫布，開另一個分頁蓋過去 15 秒。GPU 的記憶體，MiB：

| | 空的 | 看得到 | 看不到 | 每個畫布留著 |
| --- | --- | --- | --- | --- |
| Chrome，30 個 3840×2178 的 | 284 | 1,716 | 1,242 | 31.9，剛好一張 |
| 這裡，8 個 3840×2178 的 | 84 | 639 | 646 | 70，約兩張 |
| Chrome，8 個 2560×1452 的 | 136 | 329 | 222 | 11，比一張（14）少，因為空的那部分也變小了 |
| 這裡，8 個 2560×1452 的 | 80 | 343 | 348 | 33，約兩張 |

- 做完之後（備用的 5 秒沒用就放掉）：8 個 3840×2178 的從 639 變成 371 MiB，每個留著 36 MiB，約一張。8 個 2560×1452 的剩 283 MiB，比 8 張多約 90 MiB；多的是向驅動一大塊一大塊要的、沒有用到的部分，第 4 段在 Windows 上查到並改小了（「Windows 上量到的」）。
- 2027-01-02 接上 macOS 和 Windows 的修正之後再量，這次每格都在畫、瀏覽器一開就載入。切走 15 秒之後剩下的，修正之前和之後：8 個 3840×2178 的 371、371、403 和 372、369、370 MiB（Chrome 540、494、541），8 個 2560×1452 的 221、287 和 221、205 MiB。在這裡修正之前也沒有 Windows 上多的那幾百 MiB。
- 同一次量的，看得到的一個 3840×2178 的畫布（`bench.py canvas`，各三輪）：顯示卡的記憶體 chart 255 → 171、sprites 255 → 172、multiply 257 → 181、canvas 319 → 208、texture 775 → 656 MiB，都是因為一次向驅動要的變少。每格的 CPU 和 GPU 時間沒有變多，都有 60 fps。
- Chromium 看不到時不再重用，把多的放掉（`CanvasRenderingContext2D::PageVisibilityChanged` 的 `SetResourceRecyclingEnabled`）。
- Firefox 和 WebKit 只讀了原始碼，畫布的程式裡沒看到針對看不到的處理；Firefox 是系統說記憶體不夠時才放（`CanvasRenderingContext2D::OnMemoryPressure`）。

### Windows 上量到的

2027-01-02，i9-13900K、RX 7900 XTX、Windows 11，Chrome 160.0.8195.19。

速度，跑法和「第 2 段做完量到的」一樣，三輪、每輪 3 秒的中位數。每一格是「現在用 CPU 畫 / 用 GPU 畫 / Chrome 用 GPU 畫」；Windows 上沒有量 GPU 用了多久和它的記憶體：

| | 畫布 | CPU，ms | fps |
| --- | --- | --- | --- |
| chart | 2560×1452 | 13.2 / 5.9 / 5.1 | 60 / 60 / 60 |
| shapes | 2560×1452 | 18.2 / 6.0 / 7.6 | 59 / 59 / 60 |
| sprites | 2560×1452 | 24.0 / 2.0 / 7.3 | 49 / 59 / 60 |
| fills | 2560×1452 | 26.8 / 6.6 / 4.4 | 43 / 59 / 60 |
| lighter | 2560×1452 | 12.5 / 7.8 / 6.6 | 60 / 59 / 60 |
| multiply | 2560×1452 | 14.8 / 7.9 / 9.1 | 60 / 59 / 60 |
| canvas | 2560×1452 | 22.8 / 7.0 / 6.0 | 53 / 56 / 60 |
| webgl | 2560×1452 | 223.6 / 2.8 / 6.0 | 4 / 60 / 60 |
| texture | 2560×1452 | 16.6 / 4.9 / 5.3 | 59 / 60 / 60 |
| worker | 2560×1452 | 11.8 / 5.2 / 5.4 | 46 / 59 / 60 |
| bitmap | 2560×1452 | 12.7 / 5.7 / 4.8 | 47 / 60 / 60 |
| chart | 3840×2178 | 29.0 / 4.3 / 5.3 | 46 / 58 / 60 |
| shapes | 3840×2178 | 35.2 / 8.3 / 7.7 | 38 / 59 / 60 |
| sprites | 3840×2178 | 42.2 / 3.7 / 7.4 | 32 / 59 / 60 |
| fills | 3840×2178 | 58.3 / 7.3 / 4.8 | 20 / 59 / 60 |
| lighter | 3840×2178 | 26.0 / 7.4 / 6.0 | 56 / 58 / 60 |
| multiply | 3840×2178 | 28.7 / 6.2 / 10.0 | 49 / 58 / 60 |
| canvas | 3840×2178 | 48.6 / 6.2 / 5.6 | 24 / 55 / 60 |
| webgl | 3840×2178 | 500.0 / 2.8 / 6.3 | 2 / 60 / 60 |
| texture | 3840×2178 | 33.2 / 6.5 / 3.2 | 30 / 59 / 60 |
| worker | 3840×2178 | 26.8 / 8.4 / 5.3 | 31 / 60 / 60 |
| bitmap | 3840×2178 | 32.1 / 5.2 / 4.0 | 31 / 60 / 60 |

- CPU 時間是現在的幾倍，中位數：2560×1452 上 0.33，3840×2178 上 0.16；最多的是 `lighter` 的 0.62（2560×1452）。
- 55 到 59 fps 是量測的方式造成的：沒有視窗時 `BeginFrame` 靠計時器，Windows 的計時器約 15.6 ms 一格，兩格之間忽長忽短（常見 31 ms 接著幾 ms）。真的視窗跟著螢幕走，`canvas`、`shapes`、`fills`、`lighter` 在 3584×2129 上都是 59.9 fps，兩格之間最多 18.1 ms。

看不到的分頁，8 個 3840×2160、每格都畫的畫布，開另一個分頁蓋過去 8 秒。GPU process 的顯示卡記憶體，MiB；修之後和 Chrome 各量兩三次，差不到 5：

| | 空的 | 看得到 | 看不到 | 關掉 | 畫布占的（看不到減關掉） |
| --- | --- | --- | --- | --- | --- |
| 修之前 | 80 | 1,271 到 1,398 | 1,109 到 1,175 | | |
| 修之後 | 80 | 599 | 340 | 82 | 258 |
| Chrome | 45 | 572 | 303 | 41 | 262 |

- 8 張圖本來就要 253 MiB，兩邊都只多幾 MiB。Chrome 換別的時間藏，看不到時是 300 到 333。這裡比 Chrome 多的約 36 MiB 是什麼都沒開時就有的：那時向驅動要了 36 MiB，只用到 8 MiB。Chromium 一次只要 64 KiB，幾乎沒有這種空的。
- 一次最多要多少，同樣的網頁看得到 → 看不到：64 MiB 是 1,398 → 1,174，32 是 985 → 665，16 是 890 → 634，8 是 881 → 617（只改這個，其他幾個還沒修）。

很多小畫布：96 個 450×300 的一頁（自己畫的、worker 畫的、WebGL 畫的都有）：

| | 空的 | 剛畫好 | 捲動、改大小、縮放之後 | 看不到 9 秒 | 關掉 |
| --- | --- | --- | --- | --- | --- |
| 這裡，用 GPU 畫 | 96 | 383 | 531 | 515 | 435 |
| 這裡，用 CPU 畫 | 96 | 188 | 414 | 334 | 286 |
| Chrome | 82 | 422 | 1,091 | 407 | 365 |

- 看不到時比 Chrome 多的是碎片：圖散在很多塊裡，塊要全空才還得掉。關掉之後留著的，用 CPU 畫時也有，主要是留著重用的 tile。

### 超過上限時

2027-01-01，同一台筆電。很多個 3840×2178 的畫布疊在一起，每一格各畫 20 個長方形，量 4 秒：

| 幾個 | 這裡，fps | 這裡，每格的 CPU | 這裡，GPU 的記憶體 | Chrome，fps | Chrome，每格的 CPU | Chrome，GPU 的記憶體 |
| --- | --- | --- | --- | --- | --- | --- |
| 8 | 60 | 2.1 ms | 1,231 MiB | 60 | 2.3 ms | 739 MiB |
| 9 | 45 | 33.0 ms | 1,324 MiB | | | |
| 12 | 12 | 128.8 ms | 1,691 MiB | 60 | 3.0 ms | 1,415 MiB |

- 第 9 個起由 CPU 畫，第一個就讓每格的 CPU 時間從 2.1 變成 33 ms。上限改成電腦記憶體的四分之一之後（這台 15 GiB 多）：

| 幾個 | 這裡，fps | 這裡，每格的 CPU | 這裡，GPU 的記憶體 | Chrome，fps | Chrome，每格的 CPU | Chrome，GPU 的記憶體 |
| --- | --- | --- | --- | --- | --- | --- |
| 9 | 60 | 2.4 ms | 1,297 MiB | | | |
| 12 | 60 | 2.4 ms | 1,678 MiB | 60 | 3.0 ms | 1,415 MiB |
| 16 | 60 | 2.5 ms | 2,258 MiB | 60 | 3.3 ms | 1,280 MiB |
| 24 | 60 | 2.9 ms | 3,225 MiB | 46 | 10.3 ms | 3,444 MiB |

- **所有網頁的合計用完時，不能一直重畫**。合計滿了，Viz 叫放不下的那個 process 把畫布都放掉；網頁收到 `contextrestored` 馬上重畫，又放不下，又放掉。用很小的合計（300 MiB）試 12 個 2560×1440 的畫布：3 秒裡不見了 1,092 次，畫面上什麼都留不住。現在每次不見，那個網頁的畫布以後最多只能用當時的一半，放不下的由 CPU 畫：同一個網頁每個畫布只不見一次就穩定了。
- Chrome 沒有上限：30 個不再畫的都在 GPU 上，用了 1.4 GiB。讀到的程式裡只限制一個畫布的面積（`CanvasRenderingContextHost`）。
- Firefox 限制數量，不限制記憶體：一個 context 最多 200 個（`gfx.canvas.accelerated.max-draw-target-count`），只讀了原始碼。

### 要先讀底色的模式

2026-12-31 的原型之後還剩 14 種模式，每一筆要先讀它底下的顏色，所以要一個圖層。很多重疊時太慢，第 1 段這樣解決（2027-01-01）：

- **`multiply` 和 `exclusion` 其實不用讀**，拆得成顯示卡內建的混色。`multiply` 的結果是三項相加，內建的混色一次做得了兩項，所以同一個形狀畫兩次；`exclusion` 一次就好。Firefox 的 `multiply` 也是畫兩次，底不透明時只畫一次（`DrawTargetWebgl.cpp`）。Skia 沒有拆：Ganesh 用顯示卡另外的混色擴充，沒有時和 Graphite 一樣先複製底色。
- **其他 12 種照重疊的深度分層**。一筆放在它碰到的、比它早的那幾筆的上一層，同一層的互相不重疊，一起畫、一起混。中間只有 `save()`、`restore()` 和座標的改變時不會斷開，有剪裁才會。原型是碰到一筆重疊的就換一層，500 個圓要很多層。

500 個重疊的圓，2560×1452，每格，兩輪的平均：

| | CPU，現在 → 改之前 → 改之後 | GPU，同左 | GPU 的記憶體，同左 |
| --- | --- | --- | --- |
| `multiply` | 14.1 → 12.6 → 7.5 ms | 3.0 → 16.4 → 3.2 ms | 161 → 480 到 580 → 158 MiB |
| `exclusion` | 14.4 → 12.8 → 6.3 ms | 3.0 → 16.5 → 2.8 ms | 161 → 480 到 580 → 155 MiB |
| `darken` | 14.5 → 12.7 → 7.2 ms | 3.0 → 16.5 → 8.2 ms | 161 → 440 到 650 → 239 MiB |
| `hue` | 30.7 → 13.9 → 7.3 ms | 3.4 → 16.7 → 8.7 ms | 161 → 990 到 1,350 → 239 MiB |

`hue` 現在只有每秒 39 格，改之後是 60。這 12 種的 GPU 時間還是現在的兩倍多，網頁很少這樣用，先不處理。

## 怎麼顯示

| | A. 用 GPU 的有自己的 layer，小的畫進 tile | B. 都畫進頁面的 tile | C. 都有自己的 layer |
| --- | --- | --- | --- |
| 每改一次要做的事 | Viz 換一張圖 | 它蓋到的 tile 整塊重畫 | 和 A 一樣 |
| 額外的 GPU 時間，2560×1452 | 沒有 | 多貼一次，約 1 ms | 沒有 |
| renderer 的 CPU | 不用重畫 tile | 每一格都要記錄那幾個 tile | 和 A 一樣 |
| 很多小畫布的頁面 | 不多出 layer | 不多出 layer | 每個一層，蓋在上面的東西也要分出去 |
| 遮罩、混色蓋到它 | 走跨 layer 的那條路（RFC 0284 做完了），和影片、WebGL 一樣；有混色的頁面每個 frame 多約 0.8 ms 的 GPU | 在 tile 裡就能做，但畫布每改一次都要重混 | 和 A 一樣 |
| 要新做的 | WebGL 的 layer 幾乎現成 | tile 的命令指到畫布的 texture，並且要等畫布先畫好 | 和 A 一樣 |
| 誰這樣做 | WebKitGTK（面積 128×129 起）；Android 的 WebView | Mac 和 iPhone 的 Safari；Firefox 接近：當成一張圖，由 WebRender 貼 | 桌面版的 Chromium，用 GPU 的沒有面積下限 |

2027-01-01 重讀 `main`，之前這一列把 Chromium 和 WebKit 都寫錯了：

- **Chromium**：用 GPU 的都有自己的 layer（`IsComposited`），桌面版不管大小（「什麼時候用 GPU」）。用 CPU 畫的（常讀的）在 Linux 和 Windows 畫進頁面，在 macOS 也有自己的 layer：`CreateSharedImagePool` 在 CPU 和 GPU 能共用同一塊記憶體時，才替它建 shared image，macOS 的 IOSurface 可以。
- **WebKit**：看 `canvasCompositingStrategy`。用 Skia 的平台，用 GPU 的都有自己的 layer（`delegatesDisplay`），CPU 的畫進頁面。Mac 和 iPhone 上平常的 2D 畫布雖然用 GPU 畫，還是畫進它所在的那一層（`CanvasPaintedToEnclosingLayer`），註解說之後想改成都自己一層。只讀了程式，沒有在 Mac 上確認。
- A 和 C 是同一種架構，只差面積的下限訂多少。

### 頁面被切成很多層

`layerize` 只把內容接到最後一層，所以自己一層的畫布後面的內容都要另開一層，就算沒有疊到畫布。2027-01-01 用 `34ab480f6` 量，scale 2，150×120 的 WebGL canvas，每張上面一行字、下面一行字；拿來比的那一頁畫面一樣，只是畫布放在文件的最後，文字全部在同一層：

| | 畫布以外的層數 | CPU，每一格，兩輪 | GPU 的記憶體，兩輪 |
| --- | --- | --- | --- |
| 28 張，每張都在動，切開 | 29 | 4.2、4.0 ms | 263、263 MiB |
| 同上，文字在同一層 | 1 | 4.0、3.8 ms | 259、262 MiB |
| 100 張，1 張在動，切開 | 101 | 0.7、0.7 ms | 427、426 MiB |
| 同上，文字在同一層 | 1 | 0.7、0.7 ms | 218、220 MiB |

- **CPU 幾乎沒有差別**：28 張差 0.2 ms，GPU 差約 0.5 ms。
- **記憶體是一張約 2 MiB**，照 100 張算的：每層的範圍對齊到 256 像素（`LAYER_GRID`），一塊約 620×360 的內容放在 768 到 1024 乘 512 到 768 的 texture 裡。Chromium 只對齊到 64（`TileSizeCalculator`），同一塊不到 1 MiB（算的）。第 4 段也改成 64：另一頁 100 張 300×240 的畫布、夾著文字，renderer 的圖合計從 234 變成 162 MiB，28 張的從 67 變成 49 MiB（Viz 自己算的）。
- 之前寫的「14 張多 65 MiB，一張 4.6 MiB」是錯的：GPU 的記憶體是一大塊一大塊要的（8 到 64 MiB），14 張那一頁剛好多要了一塊。1 到 4 張和 20、28 張量到的都差不到 10 MiB。

三家怎麼做：

- **Chromium** 往回找前面的層，中間沒有疊到的就合進去（`PaintArtifactCompositor` 的 `Layerizer`）。但它拿一整段內容的外框去比，這種頁面合不起來：上一張下面的字和下一張上面的字是同一段，外框蓋到中間的畫布。用 DevTools 的 `LayerTree` 看，14 張 2D 的畫布也多出 13 層（理由是 `Overlap`），我們是 14 層。
- **Firefox** 一個一個圖元比（WebRender 的 `update_prim_dependencies` 找第一個沒有疊到的 `SubSlice`），最多分出 4 張自己一層的圖，其他的畫進 tile。
- **WebKit** 的畫布排在同一個 `RenderLayer` 的文字之後畫（`normalFlowLayers`），所以文字留在原來那一層；另外有 `RenderLayer` 的才測有沒有疊到。

在我們這裡暫時加計數，數照 Chromium 的做法會剩幾層（錄好的八個網站，畫布以外的）：Stripe 22 → 14、MDN 13 → 8、GitHub 8 → 6，CNN 少 0 到 3，Apple 少 0 到 1，Wikipedia、YouTube、Hacker News 不變；14 張畫布的那一頁 15 → 13，100 張的 101 → 88。

### 頁面怎麼等畫布

圖在 `CanvasRaster` thread 上算形狀，算好才送給 GPU process，所以頁面的 frame 可能比它的圖早到 Viz。兩種等法：

| | 在 Viz 等 | 在 renderer 等 |
| --- | --- | --- |
| 怎麼做 | 照 WebGL：先答應一張圖，frame 到了、圖還沒到就掛著（RFC 0277 第 4 條） | commit 先不換上，圖都送出去了再換，和等圖片解碼一樣 |
| 等的時候捲動 | 停住：那一頁拿不到下一個 `BeginFrame` | 照樣動，畫的是前一個 frame |
| renderer 出錯時 | Viz 等一張不會來的圖，要另外處理 | Viz 不會看到沒有圖的 frame |

選在 renderer 等（2027-01-01，1d）。README 原本寫照 WebGL。WebGL 不能這樣做，因為它的圖是 GPU process 自己畫的，renderer 不知道什麼時候好；這裡的形狀是 renderer 自己算的，送出去之後 GPU process 又照順序做，所以知道什麼時候不用再等。

### worker 畫好的怎麼到畫面上

3b，2027-01-01。照這裡的 WebGL 已經有的做法：頁面的 frame 只說那裡是哪一個畫布，Viz 畫的時候用它最新的一張。

- **不照 Chromium 給每個畫布一個 frame sink**。那樣每換一張要交一個 frame，也要多管一組 `BeginFrame` 和 surface 的號碼。WebGL 在這裡用的是編號，2D 用另一種做法的話，同一件事就有兩套。
- **由算形狀的 thread 送，排在圖的後面**。worker 自己不知道圖什麼時候送出去。同一條通道照順序做，所以 Viz 收到時那張圖一定在了；前面有 WebGL 還沒畫好的圖時，這一則也跟著排在後面。
- **上一張等下一張交出去才放掉**。先放的話，Viz 剛好在中間畫就是空的。
- **不是新的 frame，所以要另外擋**。頁面的 frame 和 Viz 的 `BeginFrame` 互相等，這條路兩邊都沒有。做法是 Viz 還沒畫到交來的那張時，不發下一個 `BeginFrame`。WebGL 不用：它的 `Present` 到 GPU 畫完才算結束。
- **第一張還是要經過 main thread 一次**：頁面要先知道那裡改由誰畫，換大小也是。Chromium 也一樣：`transferControlToOffscreen()` 時先放一層透明的（`HTMLCanvasElement::CreateLayer`），main thread 收到 surface 的編號才換成真的（`SurfaceLayerBridge::EmbedSurface`）。

量的時候頁面忙 3 秒、worker 每格畫一個數字：直接給 Viz 的每秒照樣約 60 張；由 CPU 畫、經過頁面的，3 秒都停著。頁面的 compositor 也不用再跟著每張交一個 frame，9 秒裡只交了 18 個。

### 怎麼讀回來

1e，2027-01-01。畫布由 `CanvasRaster` thread 畫，讀也由它讀，所以和畫的順序一定對。

- **回答不經過 compositor thread**。GPU process 說的其他事（tile 畫不畫、context 還在不在）都先到 compositor thread，照那條路做的話會互相等：compositor thread 在等畫布的圖送出去，要送的那條 thread 在等 compositor thread 轉交像素。所以由 IO thread 直接交給等的那條。
- **每次讀一定有一個回答**，不管圖在不在、GPU 還能不能畫。沒有時間上限：GPU process 卡住時由它的 watchdog 結束，通道斷掉就等於回答「沒有」。
- **一次最多 8 MiB，一個 renderer process 同時只有一個在讀**。4K 的畫布是 33 MB，分成幾次要；沒有這個限制的話，renderer 可以叫 GPU process 同時準備很多份。
- **只讀得到自己的**：編號只在那個 process 自己的圖裡找。別的網站的畫布在別的 process。

### 字和圖片的快取

畫布在 `CanvasRaster` thread 上算形狀，tile 在 compositor thread 上，原型裡各有一個記錄器，字和圖片的快取也就各一份。多出來的是照設定算的，沒有量：

- **字**：畫布上有字就多一頁 4 MiB，最多 16 MiB（RFC 0282 第 6 條的上限）。
- **圖片**：只有同一張同時在頁面上、又畫到畫布上時才有兩份。一張 3840×2160 的照片是 32 MiB。遊戲的圖多半只畫到畫布上，不會重複；沒有找到這種網頁有多少的統計。

共用一個記錄器的話，記錄時要一直拿著鎖，因為字放在快取的哪裡、這一批用到哪些圖片，都是邊記邊決定的。兩條 thread 會變成輪流做，畫布多的頁面捲動時，一格的時間是兩邊加起來。只共用圖片的話，還要保證圖片比用到它的兩種批次都先送到，丟掉時兩邊都沒有在用。

三家怎麼做（2027-01-01 讀各自的 `main`，沒有實測）：

- **Chromium** 的圖片分開。頁面的 tile 用 `SharedCompositorWorkerContextProvider` 那一份 `GpuImageDecodeCache`，畫布用 main thread 的 context 自己的那一份（`WebGraphicsContext3DProviderImpl::ImageDecodeCache`，正在用的最多 64 MiB）；GPU process 裡的 `ServiceTransferCache` 也用 `decoder_id` 分開找。字的 texture 是 Skia 的，所有人共用，最多 8 MiB；但每個 decoder 的 `SkStrikeClient` 給字型自己的編號，所以同一個字還是各放一份。
- **Firefox** 全部分開：頁面由 WebRender 畫，畫布由 `SharedContextWebgl` 用自己的 texture 和 `GlyphCache` 畫，最多 256 MiB（`gfx.canvas.accelerated.cache-size`）。
- **WebKit** 在 Mac 和 iPhone 上，一個網頁的 layer 和畫布走同一個 `RemoteRenderingBackendProxy`（`WebPage::ensureRemoteRenderingBackendProxy`），圖片和字型只送一次。WebKitGTK 沒有查。

## 來源

### 圖片是誰的

第 1 段做的時候，畫布的圖片屬於畫它的那個 local root 的 frame sink，和 tile 一樣。2a 改成屬於整個 renderer process（`SharedImageOf::Canvases`），因為：

- 視窗關掉時它的 sink 就收掉，圖也跟著不見。但同一個 process 的別的視窗可能還拿著它的 `ImageBitmap`、圖案，或已經錄好還沒畫的指令，用 CPU 畫時這些都還畫得出來。
- 第 3 段的 worker 沒有 frame sink。

什麼時候放掉：renderer 說沒有人要了（`DestroyPicture`）；context 不見了，script 手上還有的也不留（`DestroyPictures`）；process 的通道斷掉。後面那個不能省：網頁可以一直拿著不見了的快照，那些圖會一直占著記憶體，Viz 也不知道這個 process 已經放棄了舊的。

Chromium 的 shared image 也屬於 process 的 GPU 通道，不屬於哪個 frame sink（`SharedImageInterface`）；Firefox 整個 GPU process 的畫布共用一個 context（`CanvasTranslator::sSharedContext`）；WebKit 跨網頁用的圖放在一個網頁 process 一份的 `RemoteSharedResourceCache`。

### 一個畫布畫到另一個

`drawImage()`、`createPattern()`、`createImageBitmap()` 拿到的快照是一個編號，指著 GPU process 裡那張圖；畫到用 GPU 的畫布上時，跟著那一批借給它當圖片（`TileBatch::lent`）。要像素的才讀，一張快照最多讀一次。

- **不用另外複製**：每次 flush 都是一張新的圖，舊的不會再被寫。Chromium 是還有人在用時才換一張（`EnsureResourceReadyForDraw`）。
- **縮得很小的**：CPU 先把圖片一級一級縮好再畫，這裡沒有像素，由 GPU 縮，每個像素是上一級四個的平均，和 Skia 做 mipmap 一樣。邊長每次都能對半時和 CPU 算的一樣，不能時差一點點。
- **兩個視窗各有一條畫布的 thread**：要畫別條 thread 還沒送出去的圖時，先等它送，再輪到自己錄。等的方向跟著 script 的先後，不會互相等。
- **留著的圖**：快照另外算一張圖的記憶體，放不下時照舊讀像素。錄的指令裡留著超過 32 MiB 就先畫掉，不等這一格結束（Blink 的 `kMaxPinnedImageBytes`）。

### 顯示卡解碼的影片

解碼器把畫面留在 GPU process 裡，renderer 手上只有編號。畫到用 GPU 的畫布時把編號跟著那一批送去，轉成 RGB 也在那裡做，和 WebGL 的 texture 用同一段程式（`video_converter`）。Chromium 也是在 GPU 上轉（`PaintCanvasVideoRenderer`）。

- **誰拿著那一張**：renderer 送出那一批就可能馬上說「這張用完了」，這句話由 GPU process 的 IO thread 當場處理，比 Viz 的 thread 畫到那一批還早。所以 IO thread 讀到那一批時就先拿著，跟著訊息排進 Viz 的佇列。另一種做法是 renderer 等 Viz 畫完才還，但解碼器只有 8 張可以用，多等一趟會讓它停下來。
- **什麼時候還**：要等 GPU 真的讀完，不然解碼器會把下一張寫在上面。
- **轉好的不留著**：同一張通常只畫一次；留著的話，每部影片要多一張 RGB，4K 的一張 32 MiB。
- **一批最多 4 張**：不管畫多小，轉換都要一整張的記憶體。
- **顏色的邊緣和 CPU 畫的不一樣**：影片每四個像素才有一個顏色，GPU 從旁邊平均過去，和 `<video>` 自己顯示的一樣，CPU 取最近的。所以測試比的是平均差：樣本的影片差 0.5 到 0.7（滿分 255），畫歪一個像素會超過 1.3。
- **還是走 CPU 的**：CPU 解碼的影片轉好再送過去；`createImageBitmap(video)` 要像素，照舊讀回來。

### WebGL 畫的

WebGL 在 GPU process 的另一條 thread 上畫，renderer 送出指令就走，不等它。所以 2D 的畫布要畫它時，那張圖多半還沒好。三家都只擋 2D 的那一串指令（讀原始碼）：

| | 怎麼拿 | 沒畫好時誰等 |
|---|---|---|
| Chromium | 在 GPU 上複製一份（`RasterInterface::CopySharedImage`），沒再畫之前一直用同一份 | GPU process 的排程只擋那一串指令（`SyncToken`） |
| Firefox | 兩種畫布在同一條 thread 上畫，WebGL 做一張快照給 2D 那一側（`CanvasChild::SnapshotExternalCanvas`） | 2D 那一串指令停在那裡，等快照做好（`CanvasTranslator::PauseUntilSync`） |
| WebKit | WebGL 做一張快照放進 GPU process 裡共用的快取，2D 那一側用編號拿（`RemoteSharedResourceCache`） | 2D 那一串指令延後，thread 照樣做別的（`cacheNativeImageFromSharedNativeImage`） |
| 這裡 | 和 Chromium 一樣 | 和 Chromium 一樣：只擋那個 process 的畫布（`CanvasCommands`） |

- **為什麼要複製一份**：WebGL 的圖上下顛倒，可能沒有乘上 alpha，也可能是 `display-p3`。轉成和別的畫布一樣，錄、借、讀回像素的程式都不用分。
- **WebGL 那一側**：交出去的是原本那張，自己複製一份接著畫，和 `preserveDrawingBuffer` 時顯示一個 frame 一樣（`DrawingBuffer::hand_over`）。
- **不讓它堆起來**：頁面可以在同一格裡一直「畫一點、拿一張」。顯示的圖有 frame 在擋，這種沒有，所以 Viz 用完之前都算在路上，一個 context 最多四張，再多就等。
- **哪些還是讀回來**：`toDataURL()` 這些要像素的；`createImageBitmap()` 和 `transferToImageBitmap()` 遇到沒有乘上 alpha 或 `display-p3` 的畫布時，因為它們之後可能再變成 texture，要原來的值。
- **不見了的和新的**：context 不見時 renderer 說「之前的都丟掉」，但 WebGL 的圖不是由畫布的那條 thread 送的，新的第一張可能比這句話先到。所以這句話帶一個編號，只丟比它小的。

### 2D 的畫布當 WebGL 的 texture

方向反過來，這次是 WebGL 等 2D 的畫布。三家（讀原始碼）：

| | 怎麼拿 | 沒畫好時誰等 |
|---|---|---|
| Chromium | 在 GPU 上複製進 texture（`TexImageViaGPU`、`CopyToTexture`） | GPU process 的排程只擋那個 WebGL 的指令（`SyncToken`） |
| Firefox | 只送編號（`SurfaceDescriptorCanvasSurface`），WebGL 那一側去拿 | 兩種畫布在同一條 thread 上，拿的時候先把 2D 還沒做的做完（`CanvasTranslator::TryResolveExportedSurface`） |
| WebKit | 讀成像素再當 texture（`GraphicsContextGLImageExtractor`） | 網頁等 |
| 這裡 | 和 Chromium 一樣 | 和 Chromium 一樣：只擋那個 context（`webgl/contexts.rs` 的 `Line`） |

- **哪些用法**：和影片一樣，只有整張、`TEXTURE_2D`、`RGB` 或 `RGBA`、`UNSIGNED_BYTE`、`unpackColorSpace` 是 `srgb` 的。其他的照舊讀像素。Chromium 的格式多得多。
- **網頁不等畫布送出去**：`texImage2D()` 只叫 context 等，算形狀的那條 thread 把畫布送出去之後，接著把它交給 context。
- **但是把 WebGL 畫的拿去畫 2D 畫布之前，要先等前面交給 WebGL 的都送出去**，不然兩邊可能互相等：2D 那一串指令停著等 WebGL 的圖，那個 context 又停著等一張畫布，而那張畫布排在 2D 那一串的後面。等的是算形狀，不是 GPU。每個 context 只等自己的：一開始是整個 process 一起數，3c 加入 worker 之後，那樣頁面會停下來等 worker 算形狀。Viz 那邊 context 本來就各排各的，所以別人等著的不會擋到它。
- **一開始是每次 `texImage2D()` 都等**，比較簡單；量了之後才改：一次平均等 1.8 ms（4K 是 2.4 ms），Chrome 是 0.1 和 0.3 ms。改了之後是 0.03 ms。
- **誰交給誰**：context 先聽到編號，做出一個「等的」和一個「給的」。「給的」跟著 Viz 收到的那一則走，到 `CrGpuMain` 才把圖放進去。走到哪裡被丟掉都一樣：context 聽到沒有這張圖，接著往下做。沒有圖的時候，`texImage2D()` 得到一張透明的，`texSubImage2D()` 不改原來的。
- **記憶體**：context 拿著的圖，畫布可能早就放掉、不算了。讓 WebGL 停著，一直畫新的、給它、再放掉，GPU 的記憶體就沒有上限。所以另外數 context 拿著多少，和畫布用同一個上限，超過的就不給。在路上的也算，一張至少算 64 KiB，所以一個 context 最多等 256 張。

### `ImageBitmap` 和 `bitmaprenderer`

3c，2027-01-01。常見的寫法是 worker 用沒有放在頁面上的 `OffscreenCanvas` 畫，`transferToImageBitmap()` 之後送給頁面，頁面放到 `bitmaprenderer` 上。圖一直在 GPU 上，以前到最後一步才讀回來畫進 tile。三家（讀原始碼）：

| | 頁面的 `bitmaprenderer` | `OffscreenCanvas` 的 |
|---|---|---|
| Chromium | 自己一層，就是 `ImageBitmap` 的那張圖；在 CPU 上的先送上去（`ImageBitmapRenderingContext::PrepareTransferableResource`） | 在 GPU 上畫到另一張，交給那個畫布的 frame sink（`GetResourceForPushFrame`） |
| Firefox | 自己的 `ImageContainer`（`UpdateWebRenderCanvasData`） | 和 2D 一樣直接交給合成器（`Redraw`） |
| WebKit | 畫進頁面的那一層（`canvasCompositingStrategy` 的 `CanvasPaintedToEnclosingLayer`） | 把它那塊 buffer 交給畫布的那一層（`OffscreenCanvas::commitToPlaceholderCanvas` 的 `setPlaceholderBuffer`） |
| 這裡 | 在 GPU 上的自己一層，就是那張圖；在 CPU 上的畫進 tile | 在 GPU 上的直接交給 Viz，不複製；在 CPU 上的經過頁面的 main thread |

- **照已決定的事項 1 分**：在 GPU 上的畫布自己一層，CPU 的畫進 tile。這裡沒有新的選擇。
- **多小都自己一層**。圖已經在 GPU 上了，畫進 tile 要先讀回來，比多一層貴。
- **不照 Chromium 再畫一張**：`ImageBitmap` 交出去之後沒有人會再改它，直接顯示就好。
- **圖佔的記憶體跟著圖走**。WebGL 做的圖以前算在 `ImageBitmap` 上，現在 `ImageBitmap` 沒了、畫面上可能還在用它，所以改成算在圖本身。
- **GPU process 不見時沒有事件**：規範的 `contextlost` 只給 2D。畫布是空的，等網頁放下一張。

### 小的畫布

面積不到 128×128 的由 CPU 畫，因為自己一層比畫它還貴。但是畫了 GPU 上的東西時，CPU 要先把那張圖整張讀回來，通常比小畫布自己大得多，所以這時候也改用 GPU，之後一直是。

- **算不算「GPU 上的東西」看那一次錄的指令裡有沒有這種圖片**，包括當圖案的。錄的時候本來就要數它們佔多少（上面的「一個畫布畫到另一個」），不用另外找。
- **和 Chrome 不一樣的**：Chrome 的小畫布一開始就在 GPU 上，它搬的是設了 `willReadFrequently`、或讀過兩次的。這裡這兩種不搬：網頁說了要常讀，搬過去之後每次讀都要等 GPU。所以常讀的畫布畫影片時，和以前一樣把整張影片讀回來。
- **一次建很多**：從一張大畫布切出幾百個小的，每一個都變成 GPU 的。和 Chrome 一樣；記憶體和張數的上限照舊擋著，放不下的由 CPU 畫。

## 三家的做法

2026-12-31 讀的，都是各自的 `main`。Chromium 是 `f7fea509a2b8`，其他兩家沒有記 commit。

### 什麼時候用 GPU

| | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| 最小 | 桌面版沒有：`AcceleratedSmallCanvases` 預設打開，跳過面積 128×129 的檢查（`kMinimumAccelerated2dCanvasSize`）。照註解，檢查是為了 Android 的 WebView 留的，那裡用 GPU 畫小畫布會當掉 | 面積 128×128（`gfx.canvas.accelerated.min-size`），每邊至少 16 | Apple 的平台 0，用 Skia 的 128×129（`MinimumAccelerated2DContextArea`） |
| 最大 | 面積 32,768×8,192，邊長 65,535（用不用 GPU 都一樣） | 邊長 8,192（`max-size`） | 沒有查 |
| 常讀 | 第 2 次 `getImageData()` 就搬回 CPU（`kFallbackToCPUAfterReadbacks`）；設了 `willReadFrequently` 的一開始就是 | 前 10 格裡超過三成退回 CPU 或重新上傳太多，就改用 CPU（`UsageProfile`） | 只看 `willReadFrequently` |
| 很多畫布 | 搬回 CPU 的超過 100 個、佔 95% 時，新的都用 CPU | 沒有查 | 沒有查 |
| 從 CPU 搬到 GPU | 畫了別的在 GPU 上的 canvas 時（`WillDrawImage`），影片不算；設了 `willReadFrequently` 的也搬（Linux 的 AMD 除外，會畫壞） | 沒有查 | 沒有查 |

2027-01-01 在 Chrome 160（Linux，打開 GPU）上確認過：16×16 的畫布也有自己的 layer；加上 `--disable-blink-features=AcceleratedSmallCanvases` 之後 128×128 的沒有，128×129 的有。

### 誰畫、怎麼排隊

- **Chromium**：main thread 記錄 `PaintOp`，GPU process 用 Skia 畫。圖還有人在用時換一張，需要時先複製舊的（`EnsureResourceReadyForDraw`），一格一開始就整張蓋掉的不複製。最多留 3 張用過的，最多落後 2 格。
- **Firefox**：content process 記錄，GPU process 的 `CanvasTranslator` 播放到 `DrawTargetWebgl`，也就是用 WebGL 畫。路徑先在 CPU 上切成三角形（WGR），留在快取裡。`lighter`、`destination-out`、`multiply`、`screen` 等九種模式用 GPU 畫，會清掉形狀外面的四種另外處理，其他的退回 CPU。
- **WebKit**：`RemoteRenderingBackend` 把繪圖指令送到 GPU process 畫。

### 內容不見的時候

- **Chromium**：清空，發出 `contextlost`，再試最多 4 次拿回來，成功就發 `contextrestored`。
- **Firefox**：一樣清空並發兩個事件（`OnRemoteCanvasLost`、`OnRemoteCanvasRestored`）。
- **WebKit**：GPU process 換掉時重新建立每一張。網頁那邊自己拿得到的畫面（`createBackingStoreHandleForGPUProcess()`）還在，就接著用同一張；其他的重建一張空的。不會告訴網頁：2D 的 canvas 沒有這兩個事件，`EventNames.json` 裡只有 WebGL 的（`webglcontextlost`、`webglcontextrestored`）。

### worker 和影片

2026-12-31 讀 `main`：

- **worker 的 `OffscreenCanvas`**：三家都用 GPU 畫。Chromium 的 `OffscreenCanvas::ShouldAccelerate2dContext` 只看 GPU 能不能用，沒有面積的下限；Firefox 是 `gfx.canvas.remote.allow-offscreen`，預設打開；WebKit 和頁面的畫布共用 `CanvasBase::shouldAccelerate`。
- **worker 畫好的怎麼到畫面上**（2027-01-01 讀 `main`）：三家都直接交給合成器，不經過頁面的 main thread。Chromium 是那個畫布自己的 frame sink（`CanvasResourceDispatcher::DispatchFrame`），Firefox 是 `ImageBridgeChild`（`OffscreenCanvasDisplayHelper::CommitFrameToCompositor`），WebKit 是 `PlaceholderLayerContents::copyFrame`。用 Chrome 160 試過：main thread 卡住 2 秒，worker 的 2D 畫布照樣每秒換 60 張。這裡怎麼做在 3b（上面的 worker 畫好的怎麼到畫面上）。
- **形狀在哪裡算**：三家的 worker 都只記下畫了什麼，在 GPU process 裡才算。Chromium 是 GPU process 的 main thread，Firefox 是 `CanvasRenderThread`，都是大家共用一條；WebKit 是每個 `RemoteRenderingBackend` 一條，每個 worker 有自己的。這裡在 renderer 算，頁面的畫布有 `CanvasRaster` 這條 thread，worker 由 GPU 畫時也有自己的一條（已決定的事項 7）。
- **算形狀比 script 久**：2560×1452、由 GPU 畫，每格 script 和算形狀各花 chart 0.8 / 1.9 ms、shapes 2.3 / 4.3 ms、fills 0.4 / 1.3 ms、multiply 1.2 / 3.5 ms。
- **影片畫進畫布**：三家都有留在 GPU 上的路。Chromium 是 `HTMLVideoElement::CreateStaticBitmapImage` 的 `CreateAcceleratedImageFromVideoFrame`；Firefox 把解碼的 process 裡那張畫面的編號直接交給 `CanvasTranslator`（`MaybeGetSurfaceDescriptorForRemoteCanvas`）；WebKit 是 `GraphicsContext::drawVideoFrame`。

## 參考資料

- Chromium：`third_party/blink/renderer/core/html/canvas/html_canvas_element.cc`、`modules/canvas/canvas2d/base_rendering_context_2d.{h,cc}`、`modules/canvas/canvas2d/canvas_rendering_context_2d.cc`。
- Firefox：`dom/canvas/DrawTargetWebgl.cpp`、`dom/canvas/CanvasRenderingContext2D.cpp`、`gfx/layers/ipc/CanvasTranslator.cpp`、`layout/generic/nsHTMLCanvasFrame.cpp`、`modules/libpref/init/StaticPrefList.yaml`。
- WebKit：`Source/WebCore/html/CanvasBase.cpp`、`Source/WebCore/rendering/RenderLayerCompositor.cpp`、`Source/WebCore/page/Settings.yaml`、`Source/WebKit/WebProcess/GPU/graphics/RemoteRenderingBackendProxy.cpp`。

# RFC 0282 的細節：用 GPU 畫網頁的內容

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 量到的

2026-12-29，Framework 筆電（Ryzen AI 9 HX 370、Radeon 890M、Fedora 45、Mesa 的 RADV）。沒有量的：macOS、Windows、真的視窗、耗電、GPU 的記憶體、MotionMark、Chrome 自己的數字。

### 現在花在哪裡

`python3 scripts/bench.py raster`，`5decc4c55`，`perf` 的 build，headless，scale 2（2560×1600），一條 raster thread，改視窗大小的階段。單位是 ms，整個階段的合計。

| 頁面 | 更新 | `PrepareTiles` | 算形狀 | 上色 | 讀像素、交出去 | GPU process 寫進 GPU | GPU process submit | 4 條 raster thread 時的 `PrepareTiles` |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Gutenberg | 80 | 377.8 | 198.9 | 161.4 | 19.2 | 154.1 | 82.4 | 165.3 |
| SQLite | 80 | 605.3 | 497.4 | 77.8 | 15.0 | 266.6 | 89.5 | 263.6 |
| NewsSite-Next | 71 | 567.2 | 213.5 | 304.8 | 47.7 | 246.6 | 109.5 | 283.0 |

- 有圖片的 tile 分別佔 31%、0%、34%。遮罩、濾鏡、模糊、圖案、點陣的字在這三頁都是 0。
- 這個階段在固定的時間裡更新，不同次的合計不能直接比，要除以更新的次數。

### 真實的網站

2026-12-29，`016b0d23f`（升級 Vello 之後），`bench.py raster`，三次的中位數，括號裡是最少和最多的。單位是 ms。

| 頁面 | 階段 | 更新 | `PrepareTiles` | 最長的一次 | tile | 一個 tile，µs | 有圖片的 | 有圖案的 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Gutenberg | 捲動 | 240 | 71.5 (58.8–72.4) | 3.3 | 628 | 114 | 102 | 0 |
| Gutenberg | 改大小 | 80 | 368.7 (366.9–375.7) | 6.8 | 3549 | 104 | 1114 | 0 |
| SQLite | 捲動 | 4 | 0.1 (0.1–0.1) | 0.1 | 0 |  | 0 | 0 |
| SQLite | 改大小 | 80 | 623.9 (622.7–628.9) | 12.4 | 3933 | 159 | 0 | 0 |
| NewsSite-Next | 捲動 | 77 | 10.2 (9.6–10.3) | 0.3 | 537 | 19 | 261 | 0 |
| NewsSite-Next | 改大小 | 72 | 565.7 (559.9–572.1) | 12.4 | 6393 | 88 | 2173 | 0 |
| Wikipedia | 捲動 | 228 | 125.3 (120.4–131.4) | 3.3 | 347 | 361 | 9 | 117 |
| Wikipedia | 改大小 | 111 | 500.0 (498.8–502.5) | 10.8 | 5259 | 95 | 217 | 378 |
| GitHub | 捲動 | 58 | 7.7 (7.5–8.7) | 1.2 | 96 | 80 | 0 | 0 |
| GitHub | 改大小 | 44 | 180.7 (176.1–180.7) | 8.3 | 2552 | 71 | 0 | 0 |
| MDN | 捲動 | 234 | 108.9 (103.9–110.3) | 21.4 | 936 | 116 | 26 | 0 |
| MDN | 改大小 | 65 | 322.4 (314.7–322.4) | 35.3 | 4249 | 76 | 169 | 18 |
| Hacker News | 捲動 | 10 | 0.5 (0.3–0.5) | 0.1 | 0 |  | 0 | 0 |
| Hacker News | 改大小 | 80 | 376.5 (375.0–381.3) | 9.1 | 2880 | 131 | 0 | 318 |
| CNN | 捲動 | 350 | 1029.7 (964.9–1061.6) | 98.2 | 3276 | 314 | 590 | 249 |
| CNN | 改大小 | 7 | 124.3 (75.2–198.2) | 78.6 | 1327 | 94 | 51 | 64 |
| Apple | 捲動 | 95 | 129.5 (122.7–134.3) | 51.4 | 449 | 288 | 145 | 156 |
| Apple | 改大小 | 67 | 503.8 (493.3–506.9) | 17.4 | 4991 | 101 | 35 | 184 |
| Stripe | 捲動 | 284 | 3480.3 (3383.6–3497.8) | 434.0 | 4560 | 763 | 963 | 515 |
| Stripe | 改大小 | 64 | 492.3 (256.4–504.1) | 13.5 | 3524 | 140 | 1228 | 187 |
| YouTube | 捲動 | 225 | 598.1 (593.4–633.1) | 18.2 | 1952 | 306 | 1057 | 52 |
| YouTube | 改大小 | 29 | 473.5 (448.9–481.0) | 38.0 | 1601 | 296 | 583 | 66 |

- 三次之間多半差幾個百分點。不穩的是改大小時的 CNN（main thread 太忙，那段時間只更新幾次）和 Stripe。
- 「有圖片的」是只差圖片、不然 GPU 畫得了的 tile。
- 遮罩和點陣的字都是 0，但 machopo 還沒有 CSS 的 `mask`：MDN、Wikipedia 和 CNN 的圖示現在是黑方塊。之後的 `mask` 打算用另一層畫、由 Viz 合起來，GPU 畫的還是一般的內容，所以原型不等它。
- 還沒有拆成「算形狀」和「上色」各佔多少的合計：多條 thread 的時候兩者重疊。

### `vello_gpu` 的原型

在 repo 外面寫的小程式，上游的 `b14c41d4e`（2026-12-21）。三種自己編的頁面，整頁 2560×1600 重畫，單位是 µs 的 CPU 時間，20 次的中間值。

「準備」是 Vello 把場景排成 pass 的那一步，在 B 裡由 renderer 做。「A 留下的」和「B 留下的」是 GPU process 要做的部分。

| 頁面 | tile | 現在（算形狀＋上色＋上傳） | 算形狀 | 準備 | 交給 GPU | A 留下的 | B 留下的 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 文字，第一次畫 | 256×256，70 個 | 12,504 | 9,026 | 191 | 1,209 | 10,426 | 1,209 |
| 文字，字在快取裡 | 256×256 | 同上 | 1,812 | 205 | 995 | 3,012 | 995 |
| 文字，第一次畫 | 2560×416，4 個 | 9,696 | 6,946 | 162 | 209 | 7,317 | 209 |
| 文字，字在快取裡 | 2560×416 | 同上 | 1,178 | 169 | 183 | 1,530 | 183 |
| 卡片，第一次畫 | 256×256 | 8,182 | 5,667 | 152 | 951 | 6,770 | 951 |
| 卡片，字在快取裡 | 256×256 | 同上 | 2,006 | 156 | 1,206 | 3,368 | 1,206 |
| 卡片，第一次畫 | 2560×416 | 8,272 | 4,757 | 111 | 310 | 5,178 | 310 |
| 卡片，字在快取裡 | 2560×416 | 同上 | 1,055 | 105 | 112 | 1,272 | 112 |
| 圖片 | 256×256 | 7,810 | 603 | 47 | 1,749 | 2,399 | 1,749 |
| 圖片 | 2560×416 | 5,183 | 333 | 14 | 193 | 540 | 193 |

- 「第一次畫」用的是完全不開快取的數字。真的第一次還要把字畫進快取，量到 2560×416 的一條約 0.9 到 1.3 ms，不開快取是 2 到 3 ms。
- **小的 tile 時，圖片的頁面 B 沒有比 A 少很多**（約七成）：形狀很少，花的都是每個 tile 固定的開銷。大的 tile 就沒有這個問題。
- B 沒有算進去的：寫成位元組、過 process、檢查。原型要量。
- **不同次之間會差到一倍**（CPU 的時脈）。「字在快取裡」的合計重跑幾次的範圍：文字 256×256 是 2.1 到 3.0 ms，2560×416 是 0.8 到 1.5 ms；卡片是 2.5 到 3.7 ms、0.8 到 1.8 ms。現在的做法是 8 到 12 ms，所以結論不變。
- GPU 自己忙 1 到 4 ms。
- **快取放在 CPU 上沒有用**：算形狀省下的，被貼字吃掉（文字頁的上色從 1.5 變成 5.7 ms）。RFC 0007 不採用它是對的，但「GPU 幫不上文字」不對：在 GPU 上貼字幾乎不花 CPU。

整頁的資料量，256×256 的 tile：

| 頁面 | 像素 | 第一次畫（strip＋覆蓋率＋顏色） | 字在快取裡 |
| --- | --- | --- | --- |
| 文字 | 17,920 KiB | 2,312 KiB（約 1/8） | 519 KiB（約 1/35） |
| 卡片 | 17,920 KiB | 1,674 KiB（約 1/11） | 903 KiB（約 1/20） |
| 圖片 | 17,920 KiB | 104 KiB，圖片另外送一次 | 同左 |

### 像素差多少

1,064,960 個像素的文字頁：GPU 和 CPU 最多差 1；開和不開字的快取最多差 1（125 個像素）；字照不同的順序放進快取，最多差 1（69 個像素）。最後一項就是 reftest 不能用 GPU 畫的原因。字要和 machopo 現在一樣對齊到 ¼ 個像素，不對齊時差到 60。

### 啟動

`Renderer::new`（編 shader、建 pipeline）：關掉 Mesa 的快取時 62.7 ms、多 8.9 MiB；有快取時約 16 ms、1.6 MiB。同一個 device 再建一個約 7 ms。

## `vello_gpu` 畫得了什麼

2026-12-29，同樣的東西由 `vello_cpu` 和 `vello_gpu` 各畫在 256×256 上比。上游是 `b14c41d4e`。

| 畫法 | 結果 | 最多差 |
| --- | --- | --- |
| 好幾個形狀合起來裁切（`DestIn` 的圖層） | 都畫得了 | 1 |
| 用漸層當遮罩（`DestIn` 的圖層） | 都畫得了 | 2 |
| `clear`、`copy`、`source-in`、`source-out`、`destination-in`、`destination-atop`，當成圖層 | 都畫得了 | 1 |
| 同樣六種，直接用在一個形狀上 | GPU 會 panic | |
| 模糊一個圖層 | 都畫得了 | 3 |
| tile 外面的東西模糊進來 | 都畫得了 | 4 |
| 四個角半徑不同的陰影（模糊的形狀） | 都畫得了 | 3 |
| 顏色矩陣（`grayscale` 這類） | 兩邊都 panic；加上 `#1765` 之後都畫得了 | 1 |
| 灰階、模糊、陰影串在一起 | 加上 `#1765` 之後都畫得了 | 3 |
| 重複的圖案 | 都畫得了 | 1 |
| `multiply` 的圖層 | 都畫得了 | 2 |
| 圓錐漸層 | 都畫得了 | 1 |
| 彩色 emoji（COLR） | 都畫得了 | 3 |

- 直接用在形狀上會 panic 的六種，只有 canvas 的錄製裡會出現。canvas 照舊由 CPU 畫，這份碰不到。
- `vello_gpu` 自己說還不支援的：遮罩（`Layer::mask`）、濾鏡的圖（一個接一個的串可以）、上面那六種。
- 沒有試的：比 texture 上限大的圖片、點陣的字、[RFC 0280](../0280-css-paint-gaps/README.md) 加的畫法、macOS 和 Windows。

要拿的 PR，2026-12-29 都還開著：

| PR | 做什麼 | 大小 | 試過什麼 |
| --- | --- | --- | --- |
| `#1765` | 顏色矩陣 | +1,055 −182，41 個檔案 | 套上、畫對了 |
| `#2155` | 斜的字不用快取 | +98 −4，8 個檔案 | 套上；先畫正的、再畫斜的同樣幾個字，和不用快取的比，錯的像素從 884 個變成 0 |

上游自己的測試（`vello_tests`）在合了這兩個 PR 的版本上跑過一次，用這張 Radeon。沒過的只有三種：

| 沒過的 | 為什麼 |
| --- | --- |
| 變形過的彩色 emoji | `#2155` 的參考圖比上游 12 月 14 日的 `#2166`（改了彩色字的畫法）舊，最多差 14。合在 `#2166` 之前全過，合進它就失敗；升級時重新產生參考圖 |
| 巢狀的濾鏡，GPU | 沒有套 PR 也失敗，2 到 10 個像素，最多差 6 |
| **從快取貼的彩色 emoji，GPU** | 沒有套 PR 也失敗，**看得出來**，見下面 |

最後兩列各挑了幾個改在 lavapipe 上跑，都過，所以只在 lavapipe 上測是看不到的。

**從快取貼的彩色 emoji 在這張 Radeon 上會畫錯**：四個 emoji 裡的 🎉 有 562 個像素不一樣，最多差 245，像是一部分取到旁邊那一列；另外三個是對的。原因還沒查。上面「彩色 emoji 最多差 3」那一項沒有用快取，所以沒碰到。

### 字的快取

原型裡碰到過 `MissingAtlasEntry`：先把一頁的 tile 全部算好，再一個一個 render。2026-12-29 用 200 個 tile 試的：

| 怎麼做 | 上游 | 加上 `#2156` |
| --- | --- | --- |
| 200 個都算好，再一起 render | 出錯 | 一樣出錯 |
| 算好一個就 render 一個 | 沒事 | 沒事 |

- 原因：快取用 render 的次數當時間，64 次沒用到就丟掉。後面的 tile 還沒 render，它的字已經被當成沒人用。
- `#2156` 讓 render 過的字算「剛用過」，修的是同一個場景 render 很多次的情形，不是這個。我們每個場景只 render 一次，所以**不用拿它**。
- 記錄的一半本來就是算好一個 tile 就記錄一個，不會出錯。但 64 次等於 64 個 tile，一頁 256×256 的有 70 個，只出現在少數 tile 的字會丟掉再畫。`GlyphCacheConfig` 有這個設定，只是 `vello_gpu` 沒有讓呼叫的人改，所以 fork 補上。

## A 和 B

把 GPU process 想成所有分頁共用的廚房。A 是每個分頁交食譜，切菜和下鍋都在廚房；B 是分頁自己切好，廚房只下鍋。

| | A. 交「畫什麼」 | B. 交算好的形狀 |
| --- | --- | --- |
| 誰這樣做 | Chromium、Firefox、Apple 的 WebKit | 沒有人完全這樣 |
| GPU process 的 CPU 時間（文字頁，256×256） | 第一次約 10 ms，之後約 3 ms | 約 1 ms |
| 一個分頁很忙時 | 其他分頁的畫面也等 | 只有它自己等 |
| 先要做的 | 繪圖指令、字型都能過 process；非同步的 raster | 沒有 |
| Vello | 照原樣用 | fork 多一個後端 |
| 字的快取 | 全部共用一份 | 每個網頁 process 一份 |
| 不可信的輸入 | 繪圖指令和字型 | 固定大小的數字 |
| 資料量 | 應該更少（沒有量） | 像素的 1/8 到 1/35（文字頁） |

- **為什麼 A 要先有非同步的 raster**：重的工作搬到共用的 process，不能讓整個視窗等一個分頁。B 的重的工作留在 renderer 原本的 thread 上，和現在一樣，只是變短。
- **[RFC 0245](../0245-gpu-process-roadmap/details.md) 估的 2 到 2.5 份**是照 A 算的，其中兩份是前置。B 兩份都不用先做，所以不寫路線圖，一份 RFC 分段做。
- **如果 Vello 和 Skia 一樣，形狀大多由 GPU 算，A 會比較好**：交過去的東西少，廚房裡的工作也不重。

**從 B 改走 A 時留得下來的**：GPU process 執行的一半（它就是原本的 wgpu 後端）、圖片留在 GPU 上、`Player` 的兩份實作、開關和退路、測試。白做的是記錄的一半和它的檢查。

### Chromium 為什麼換掉

它在 OOP-R（out-of-process rasterization）之前，是 renderer 自己跑 Skia，把 OpenGL 的指令經過 command buffer 送到 GPU process。設計簡報寫的理由：

| 理由 | 這份碰得到嗎 |
| --- | --- |
| 主要的：想用 Vulkan，但 command buffer 裡全是 OpenGL | 不會。我們送的是 Vello 的資料，wgpu 再轉成 Vulkan、Metal 或 Direct3D |
| 順便的：OpenGL 的指令太瑣碎，改送繪圖指令比較快（Android 上 raster 的時間少 10 到 15%） | 應該不會。一批 tile 一則訊息 |

現在的 Chromium 也不是全部在 GPU process 算：字形由 renderer 的 `SkStrikeServer` 算好，GPU process 的 `SkStrikeClient` 收圖或外框線。Firefox 的 WebRender 和 Apple 的 WebKit 則是把字型本身交過去（`FontTemplate`、`CacheFont`）。

Chrome 新的 Graphite 也在處理 A 的問題。Google 說 GPU process 的 main thread 容易太忙，所以把「準備」（`Recorder`）和「送出」分開，讓準備能移到別的 thread。那條線和 B 的很像，只是都在同一個 process 裡；2026-12-29 讀到的說法是，網頁內容目前還在 main thread 上準備。

## 上游改得多快

`vello_gpu` 在 2026-07-24 重寫（`#1759`），新的後端會依賴的東西從那時到 `b14c41d4e`（2026-12-21）改了幾次（2026-12-29 用完整的歷史查的）：

| 東西 | 次數 |
| --- | --- |
| `Backend` 介面 | 2（2026-08-12 的 `#1812`、2026-09-09 的 `#1889`） |
| `GpuStrip` | 0（2026-07-27 換成 WESL 時最後一次） |
| `ExternalTextureRun` | 2（2026-08-12、09-02） |
| `BlendStrip`、`BlendOp`、`DrawPassBindings` | 0 |
| `FilterPassPlan` | 1（2026-11-23） |

常變的是它們前後的檔案：2026-11-10 到 12-21，`scene_preparer.rs`（場景怎麼排成 pass）改了 4 次，`resources.rs`（字和圖片的快取）5 次，記錄的一半會用到。12 月的三個大改動裡，`#2121`、`#2144` 改的是 `scene.rs` 和 `text.rs`，`#2143` 改的是 `resources.rs`、`scene_preparer.rs` 和 wgpu 的後端，都沒有動到介面。

升級的 59 個 commit 一共改了四個 crate（`vello_common`、`vello_cpu`、`vello_gpu`、`glifo`）的 118 個檔案。machopo 這邊要跟著改的主要是 `raster` 的 `vello_backend.rs`：`fill`、`stroke` 和圖層改成傳結構（`#2121`、`#2144`）。

## tile 的大小

- **Chromium**（`cc/layers/tile_size_calculator.cc`，2026-12-29 讀的）：用 GPU 時寬和畫面一樣，高是四分之一，進位到 32 的倍數。內容比畫面的一半窄時高改成二分之一，比四分之一窄時整個高。
- **machopo**：256×256。`MAX_SHARED_IMAGE_BYTES` 和給 renderer 的 region 都照它定；用 GPU 畫時不送像素，這兩個只管 CPU 的路。

## 參考資料

- [Chromium 的 OOP-R 設計簡報](https://docs.google.com/presentation/d/1eOjb7CIbXAj3AXGjgWC_RnEY-qUe5ZMc8jfFXE-WPoE/htmlpresent)
- [OOP-R on Canvas2D](https://docs.google.com/document/d/1NwKi0Z-c1kQWAdKjj41283YWfLBQFegAIWnvgCvq95k/export?format=pdf)（2019-09-08）
- [Google 介紹 Skia Graphite](https://blog.google/chromium/introducing-skia-graphite-chromes/)
- [WebKit 的 bug 302601](https://bugs.webkit.org/show_bug.cgi?id=302601)：拿掉 CPU 和 GPU 混用的模式
- [WebKitGTK 2.48](https://webkitgtk.org/2025/04/08/webkitgtk-2.48.html)、[2.50](https://webkitgtk.org/2025/11/26/webkitgtk-2.50.html)
- Vello 的 PR：[#1765](https://github.com/linebender/vello/pull/1765)、[#2155](https://github.com/linebender/vello/pull/2155)、[#2156](https://github.com/linebender/vello/pull/2156)（看過，不拿）、[#2165](https://github.com/linebender/vello/pull/2165)
- 讀過的程式：Chromium 的 `skia` 的 `SkChromeRemoteGlyphCache`、`gpu/command_buffer` 的 `raster_implementation.cc`；Firefox 的 `gfx/wr/webrender_api/src/font.rs`；WebKit 的 `RemoteRenderingBackend.messages.in`

# RFC 0290：用 GPU 畫 2D 的 canvas

- 開始日期：2026-12-31
- 狀態：🚧 已排程：2027-01-01
- 進度：`progress.md`
- 細節：`details.md`

## 摘要

`<canvas>` 的 2D 畫布現在由 CPU 畫好，每改一次就把整張送到 GPU。這份 RFC 改成：renderer 只算形狀，GPU process 直接畫在 GPU 上的那塊畫布，畫好的圖留在 GPU 上給 Viz 用。走的是 [RFC 0282](../0282-tiles-on-the-gpu/README.md) 畫網頁內容的那條路，加上 [RFC 0277](../0277-webgl/README.md) 顯示 WebGL 的那條路。小的、常被讀回像素的畫布照舊用 CPU。

## 動機

2026-12-31 量的（`4cbb82908`，一台 Linux 筆電，畫布 2560×1452；做法和其他數字在 `details.md` 的「量到的」）：

| 每一格畫什麼 | 我們：CPU | 我們：fps | Chrome 160 用 GPU：CPU |
| --- | --- | --- | --- |
| 一個小方塊 | 11.7 ms | 60 | 2.5 ms |
| 8 條折線和 40 個字 | 13.5 ms | 60 | 3.2 ms |
| 1,500 個圓 | 18.1 ms | 60 | 4.0 ms |
| 800 張小圖 | 22.3 ms | 57 | 4.5 ms |
| 30 個大的漸層 | 31.6 ms | 39 | 1.9 ms |
| 500 個 `lighter` 的圓 | 12.4 ms | 60 | 2.7 ms |

- **幾乎沒畫東西也要 11.7 ms**：花在整張的底複製一份、上色、送到 GPU、把它蓋到的 tile 重畫。畫布越大越慢，和畫了多少關係不大。
- **4K 跟不上**：3840×2178 上，一個小方塊每格要 31.4 ms，只有 47 fps；1,500 個圓是 35 fps。Chrome 都是 60 fps，3 到 4 ms。
- 花在畫布那條 thread 上的時間，61% 到 99% 是上色和複製，GPU 可以接手；算形狀最多佔三成。

用得到的是遊戲、地圖、圖表、繪圖工具這類整塊都是 canvas 的網頁。

目標：

1. 上面六種的 CPU 時間，兩個 process 合計少一半以上，沒有一種比現在慢。
2. 4K 上一般的動畫維持 60 fps。
3. 畫面和 CPU 畫的看不出差別。
4. renderer 照舊碰不到 GPU；它交過來的資料壞掉時，不能弄壞 GPU process，也讀不到別的網頁的東西。

要解決的 `docs/limitations.md` 裡的限制：

- `<canvas>` 那一條：用 CPU 畫、畫進它所在的 layer、快照是一份複本。
- WebGL 那幾條裡，2D 的 canvas 當 texture 時像素在 CPU 上準備。
- 影片畫進 canvas 那一條：硬體解碼的畫面要先讀回 CPU。

**不在範圍內**：

- 還沒有的 API：`filter`、`lang`、浮點的畫布、`desynchronized`。
- WebGPU。
- SVG：跟著頁面的 tile 由 GPU 畫，RFC 0282 做完了。
- Speedometer：它的圖表不是瓶頸（`docs/performance-gaps.md`）。

## 設計概要

網頁的作者看不到新的 API，只是大的畫布順很多，也比較省電。

```text
現在    renderer：算形狀 → 上色 ──整張像素──▶ GPU process：上傳 → 重畫它蓋到的 tile → Viz
之後    renderer：算形狀 ──形狀的資料──▶ GPU process：畫在畫布上 ─────────────────▶ Viz
```

作者碰得到的不同：

- **GPU process 當掉時畫布會清空**，並發出規範的 `contextlost` 和 `contextrestored`，和 Chrome、Firefox 一樣（「已決定的事項」第 3 條）。
- **第一次 `getImageData()` 會等 GPU**。讀第二次起搬回 CPU 畫，和現在、和 Chrome 一樣；設了 `willReadFrequently` 的從頭到尾都在 CPU。

## 詳細設計

### 沿用什麼、要新做什麼

| | 沿用 | 新做 |
| --- | --- | --- |
| 算形狀、送過去、檢查 | RFC 0282 的記錄和執行兩半、`protocol::gpu_raster` 的資料格式和上限 | 目標從 tile 換成一直留著的畫布 |
| 在哪條 thread 算 | 現在的 `CanvasRaster` thread | 它改成記錄，不上色 |
| 給 Viz 看 | WebGL 的 layer 和等圖的機制 | 上下不用翻 |
| 頁面的 frame 等畫布 | 只有那一頁等（RFC 0277 第 4 條） | 無 |
| 讀回像素 | WebGL 的讀回 | 無 |

**形狀在 renderer 算**，不把繪圖指令交給 GPU process。這是 RFC 0282 第 1 條選的邊界，理由對畫布一樣成立，兩種畫法並存只會多一條路，所以這裡不再問。

### 一格怎麼畫

畫布和 tile 不一樣的地方是：下一格畫在上一格的上面，而上一格可能還在螢幕上。

1. 這一格一開始就清掉整張或整張塗滿的，直接從空的一張畫起，不看舊的。動畫幾乎都是這種。
2. 不然先把舊的那張整張貼上去，再畫新的。在 2560×1452 上 GPU 多花約 1 ms，CPU 不變。
3. Viz 沒有在用舊的那張、這一格又沒有要看底色的混色時，可以直接畫在上面。

用過的 texture 輪流用。Chrome 最多留 3 張等著再用。

### 清除和混色

`vello_gpu` 有兩個問題，都和混色有關（量到的數字在 `details.md` 的「`vello_gpu` 畫一格要多久」）：

- **會清掉原本東西的六種模式直接用在形狀上會 panic**（`docs/render-gaps.md`）。
- **其他不是預設的模式，每一筆開一個圖層**，在 GPU process 約 30 到 50 µs。500 個 `lighter` 的圓要 20 到 25 ms，比現在全部用 CPU 畫還慢。網頁的 `mask` 沒有這個問題：遮罩彼此獨立，Vello 會併在一起（[RFC 0284](../0284-css-masking-and-blending/README.md) 量過，400 個也只要 13 個命令）。畫布的每一筆都要看前一筆畫完的樣子，併不起來，圓完全不重疊、暫存的圖開大都一樣。

| 模式 | 打算怎麼畫 |
| --- | --- |
| 清掉整張的 `clearRect()` | 換一張空的 |
| 清掉一塊的 `clearRect()`，和 `lighter`、`destination-out`、`destination-over`、`source-atop`、`xor`、`screen` | 改 fork：用顯示卡內建的混色，不開圖層。Skia 就是這樣畫，Viz 的 `screen` 和 `plus-lighter` 也是（RFC 0284 第 5 條） |
| `copy`、`source-in`、`source-out`、`destination-in`、`destination-atop`：形狀外面也會清掉 | 在 `raster` 開一個圖層，現在就支援 |
| `multiply` 這類要先讀底色的 14 種 | 連著、同一種模式、互相不重疊的幾筆共用一個圖層，在 renderer 做，不用改 fork。很多重疊的還太慢（`details.md` 的「原型量到的」），第 1 段再處理 |

改 fork 的那一項原本是這份 RFC 最不確定的地方，原型證實做得到：500 個 `lighter` 的圓，全部的 CPU 時間從 12.2 ms 變成 5.5 ms。

### 哪些畫布用 GPU

下限見「已決定的事項」第 1 條，其他的照 Chrome，邊長的上限照 Firefox：

- 面積至少 128×128 像素；邊長不超過 8,192，再大的顯示卡不一定支援。
- 沒有設 `willReadFrequently`，也還沒讀回兩次。
- 頁面的 tile 是用 GPU 畫的。`--gpu-raster` 一起管，不另外加開關。
- 小的畫布上畫了 GPU 上的東西（影片、WebGL、另一個 GPU 畫布）時，改用 GPU，不然每次都要讀回來。

不照做的：Chrome 在一頁建了一百個以上、95% 都搬回 CPU 時，新的畫布一開始就用 CPU。

用 CPU 畫的照舊畫進頁面的 tile。

### 搬來搬去

- **CPU → GPU**：shader 編好之前先用 CPU 畫（RFC 0282 第 7 條），可以用 GPU 之後，把目前的像素當成第一張送過去。
- **GPU → CPU**：讀回第二次時，拿讀回的那份像素接著畫，和現在搬回 main thread 是同一條路。
- 兩個方向都會改變它是不是自己的 layer，所以那一格要重新 paint。

### 遮罩、混色、`opacity`、`filter` 蓋到畫布

不用另外做。`layerize::handed_effects` 看的是「這一組裡有沒有不在 tile 裡的 layer」，影片、WebGL 的 canvas 和別的 process 的 iframe 已經是，用 GPU 的畫布是同一種（`ForeignContent`）。有的話整組交給 compositor 和 Viz，跨 layer 的遮罩和 16 種混色都有了（RFC 0284）。

代價：頁面同時有混色和這種畫布時，整頁先畫進一張和視窗一樣大的圖。拿 WebGL 的 canvas 量，2560×1452 上每一格多 0.4 ms 的 CPU、0.8 ms 的 GPU 和約 50 MiB（`details.md` 的「自己一層的畫布要多少」）。沒有混色的頁面沒有這一筆。

### 畫布和別的東西

- 畫布畫到另一個畫布、WebGL 拿畫布當 texture、硬體解碼的影片畫到畫布：都在 GPU 上，不讀回來。同一個 renderer 的命令照順序執行，所以之後再改原本的那張，不會影響已經畫過去的。
- 頁面的圖片：已經送過去給 tile 用的，畫布能不能用同一份，見「待決定」第 2 題。
- `toDataURL()`、`toBlob()`、`createImageBitmap()`、列印：讀回來。

### 安全

GPU process 的檢查和 RFC 0282 的一樣：先複製再檢查、每個編號只在自己的 renderer 裡找、數量有上限。畫布多出來的：

- 編號指的是「這個 renderer 的第幾個畫布」，不存在的、大小不對的是壞訊息。
- 新的畫布和輪流用的 texture 先清掉，不會露出別人以前的內容。
- 畫布的記憶體算在那個 renderer 的帳上。

### 測試

- **和 CPU 的結果比**：`raster` 現有的比較測試，加上每一種混色模式、清除、連續畫好幾格。在 lavapipe 上跑，CI 做得到。
- **壞的資料**：每一種檢查一個測試，加進 renderer 到 GPU process 的 fuzz。
- **出錯的路**：GPU process 換掉、記憶體不夠、搬來搬去的時候剛好在讀像素。
- **效果蓋到畫布**：`opacity`、`filter`、`mask`、混色的元素裡放一個用 GPU 的畫布，和用 CPU 的比，照 RFC 0284 的 `effects/` 那幾份寫。
- **reftest 用 GPU 再跑一次**：每天的 CI 已經有 `--gpu-raster`，畫布跟著進去。WPT 照舊用 CPU 畫：它的 canvas 測試比對確切的像素值。
- **量測**：`details.md` 的六種畫布放進 `bench.py`；MotionMark 的 Canvas Arcs、Canvas Lines、Paths、Images。
- **只能手動看的**：真的顯示卡上順不順、耗電。

### 分階段

0. **原型**（2027-01-01 做完，不合併；`details.md` 的「原型量到的」）：fork 的混色、一個畫布從頭到尾走新的路。照「已決定的事項」第 4 條的標準決定要不要繼續。
1. **頁面裡的畫布**：哪些用 GPU、自己的 layer、搬來搬去、讀回、內容不見的事件。
2. **來源**：圖片、另一個畫布、影片、WebGL 兩個方向，都不讀回來。
3. **worker 的 `OffscreenCanvas`**。
4. **記憶體和三個平台**：看不到的分頁、耗電、macOS 和 Windows 上量過，過了才預設打開。

### 和其他 RFC

- **RFC 0284**（`mask` 和混色）2026-12-31 做完，已經在 `main`。它和這份會改同樣的檔案，所以這份等它做完才開始；它也補上了效果蓋到畫布時要走的路。
- **RFC 0278 的 B11**（元素自己的 layer）還沒開始，會改同一段分 layer 的程式，不要和第 1 段同時做。

## 缺點

- **畫布後面的內容要另開一層**，除非先做「待決定」第 1 題的。
- **有混色的頁面多一張和視窗一樣大的暫存圖**（上面的「遮罩、混色、`opacity`、`filter` 蓋到畫布」）。
- **畫布多一種畫法要維護**，CPU 的不會拿掉。
- **要多改 Vello 的 fork**：內建的混色上游沒有。
- **GPU 的記憶體用得多**：2560×1452 一張 14 MiB，動畫時同時有兩到四張。
- **內容可能不見**：現在的畫布在 renderer 的記憶體裡，GPU process 當掉也還在。
- **偶爾讀一次像素的網頁會變慢**：要等 GPU 畫完再讀回來。
- **網頁更容易認出是哪一種顯示卡**：讀回來的像素跟著顯示卡差 1 或 2。別的瀏覽器也是。

## 理由和其他做法

為什麼要自己的 layer，見「已決定的事項」第 1 條；顯示方式的比較在 `details.md` 的「怎麼顯示」。

- **繼續用 CPU，只省掉不必要的複製**：2560×1452 上，光是上傳和重畫 tile 就要 4 到 7 ms，上色還是最大的一塊，4K 照樣跟不上。
- **把繪圖指令交給 GPU process**（Chromium、WebKit）：要另外做一套指令和字型的檢查，算形狀的時間擠到所有網頁共用的 process。RFC 0282 已經比較過。
- **用 WebGL 畫**（Firefox）：等於自己寫一個 2D 的繪圖引擎。
- **不做**：整塊都是 canvas 的網頁在大螢幕上會一直掉格，而且比別的瀏覽器耗電。

## 先例

| | 什麼時候用 GPU | 誰畫 | 怎麼顯示 |
| --- | --- | --- | --- |
| Chromium | 沒有常讀的都用，桌面版沒有下限 | GPU process 照繪圖指令畫 | 用 GPU 的有自己的 layer |
| Firefox | 面積 128×128 起，邊長 8,192 以內，沒有常讀 | GPU process 用 WebGL 畫，複雜的路徑先在 CPU 上切好 | 當成一張圖，由 WebRender 貼 |
| WebKit | 沒有設 `willReadFrequently`；Apple 的平台沒有下限，用 Skia 的是面積 128×129 起 | GPU process 照繪圖指令畫 | 用 Skia 的有自己的 layer；Mac 和 iPhone 畫進頁面 |
| **這份** | 下限照 Firefox，常讀的照 Chromium | GPU process 上色，**renderer 算形狀** | 用 GPU 的有自己的 layer，用 CPU 的畫進 tile（第 1 條） |

- **照 Chromium 做的**：讀回兩次就搬回 CPU、最多落後兩格。
- **不照做的**：Firefox 量前 10 格，太常退回 CPU 或重新上傳時改用 CPU。我們沒有「畫到一半退回 CPU」這種路，不需要它。

## 已決定的事項

使用者決定。沒有寫日期的是 2026-12-31。

1. **用 GPU 的畫布有自己的 layer，用 CPU 的畫進頁面的 tile；面積 128×128 起用 GPU**（2026-12-31 決定，2027-01-01 用改正過的對照重新確認，量完原型定了下限）。理由：每改一次只換一張圖，頁面不用重畫。WebGL 的 canvas 已經是這樣，2560×1452 上每一格一共 1.6 ms，現在畫進 tile 的 2D 畫布是 11.9 ms；遮罩和混色蓋到它要走的路，RFC 0284 也做好了。這是 Chromium 的架構，桌面版的下限是 0；WebKitGTK 是 128×129。
   - 下限不降到 0（桌面版的 Chromium、Apple 平台的 WebKit）：原型量到 100 張每一格都重畫時，128×128 從 9.9 ms 降到 6.2 ms，64×64 打平，32×32 反而慢一成，記憶體還多 15 到 30 MiB（`details.md` 的「原型量到的」）。Chrome 降到 0 有省，是因為它用 CPU 畫小畫布比較慢，100 張 64×64 約 9 ms，我們是 6 ms。
   - 不選用 GPU 畫、再畫進頁面（Mac 和 iPhone 的 Safari，Firefox 接近）：畫布每變一次，它蓋到的 tile 就要重畫。WebKit 的註解說之後也想改成都自己一層。
   - 代價：畫布後面的內容要另開一層（下面「待決定」第 1 題）；同一頁有混色時，每一格多 0.8 ms 的 GPU 和約 50 MiB（`details.md` 的「自己一層的畫布要多少」）。
2. **worker 的 `OffscreenCanvas` 也在這份**，排在第 3 段。理由：Chromium、Firefox、WebKit 在 worker 裡都用 GPU 畫（`details.md` 的「worker 和影片」），畫法、檢查和 GPU process 那一側沿用前面幾段的。
   - 不選另開一份：不會比現在慢，但 worker 裡的大畫布要更晚才變快。
   - 畫布之間、影片、WebGL 的來源（第 2 段）不能拆出去：畫布到了 GPU 上，畫到另一個畫布或給 WebGL 當 texture 時要先讀回來，會比現在慢。
3. **GPU process 當掉時畫布清成空的，發 `contextlost` 和 `contextrestored`**。理由：照規範，Chromium 和 Firefox 都是；平常不花成本，一直在動的畫布下一格就重畫。代價：只畫一次、又不處理這兩個事件的網頁（靜態的圖表）會留下空白，要重新整理；現在的內容在 renderer 裡，不會不見。
   - 不選每一格都讀回來留一份：每一格多複製一整張，省下的要賠掉不少，沒有瀏覽器這樣做。
   - 不選停下來不動時才留一份：每張多占一份記憶體（2560×1452 是 14 MiB），還多一套機制，沒有瀏覽器為了這個這樣做。之後要加也不用改這份的設計。
   - WebKit 有的畫布接得回來，其他的變成空的，也不告訴網頁（`details.md` 的「內容不見的時候」）。
4. **原型的標準分三段**（2027-01-01），看到數字之前先定好，免得事後替結果找理由：

   | | 繼續 | 停下來討論 | 不做 |
   | --- | --- | --- | --- |
   | 六種畫布，兩個 process 合計的 CPU 時間和現在比，取中位數 | 1/2 以下 | 1/2 到 0.7 | 超過 0.7 |
   | 最差的那一種 | 不比現在慢 | 比現在慢 | |
   | 3840×2178 上每秒幾格（現在 blank 47、chart 42、shapes 35） | 六種都有 60 | 有的不到 | |
   | 改到的上游原有的程式 | 300 行以內 | 超過 300 行 | |

   - 包括寫成位元組、過 process 和檢查的時間。
   - Chrome 現在是 0.06 到 0.24，中位數約 0.2。原型還沒調過，所以用 1/2 決定要不要繼續，Chrome 的數字是做完時的目標。
   - 另外量 64×64 到 512×512、一張和一百張，決定下限（「已決定的事項」第 1 條）。這不影響要不要繼續。
   - 不選 1/3 或 1/5（Chrome 的水準）：拿沒調過的原型去比太嚴。照 `vello_gpu` 單獨量的估計是 0.07 到 0.39，但沒有算過 process 和檢查，GPU raster 那次實際就比估計多。沒有查到別的瀏覽器公開過這種標準。

## 待決定

照要決定的順序。都在原型之後，各段開始前決定。

1. **不重疊的內容要不要在這份就合回同一層**（第 1 段前）：現在畫布後面的內容都要另開一層。CPU 幾乎沒有差別，記憶體一張約 2 MiB。照 Chromium 的做法，這種頁面合不起來，要像 Firefox 一個一個圖元比才行（`details.md` 的「頁面被切成很多層」）。RFC 0278 的 B11 裡也有這一項。
2. **字和圖片的快取要不要和 tile 共用**（第 1、2 段前）：畫布和 tile 在不同的 thread 上算形狀，各自一份就不用鎖，但字的快取多 4 到 16 MiB，同一張圖片會在 GPU 上放兩次。
3. **畫布的記憶體上限，和看不到的分頁怎麼辦**（第 4 段前）：Chromium 把看不到的分頁的畫布讀回來壓縮，放掉 GPU 上的。

## 之後的可能

- 浮點的畫布和 HDR。
- `CanvasRenderingContext2D.filter`。
- WebGPU 的 canvas 用同一條顯示的路。

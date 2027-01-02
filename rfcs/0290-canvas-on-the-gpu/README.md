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

- **GPU process 當掉時畫布會清空**，並發出規範的 `contextlost` 和 `contextrestored`，和 Chrome、Firefox 一樣（「已決定的事項」第 3 條）。不等新的 GPU process：還沒有它時由 CPU 畫。
- **第一次 `getImageData()` 會等 GPU**。讀第二次起搬回 CPU 畫，和現在、和 Chrome 一樣；設了 `willReadFrequently` 的從頭到尾都在 CPU。

## 詳細設計

### 沿用什麼、要新做什麼

| | 沿用 | 新做 |
| --- | --- | --- |
| 算形狀、送過去、檢查 | RFC 0282 的記錄和執行兩半、`protocol::gpu_raster` 的資料格式和上限 | 目標從 tile 換成一直留著的畫布 |
| 在哪條 thread 算 | 現在的 `CanvasRaster` thread | 它改成記錄，不上色 |
| 給 Viz 看 | WebGL 的 layer | 上下不用翻 |
| 頁面的 frame 等畫布 | commit 等圖片解碼的位置（`details.md` 的「頁面怎麼等畫布」） | 等的是圖送出去，不是畫完 |
| 讀回像素 | WebGL 的讀回 | 分塊讀，回答直接交給等的 thread（`details.md` 的「怎麼讀回來」） |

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
| `source-in`、`source-out`、`destination-in`、`destination-atop`：形狀外面也會清掉 | 錄的時候就已經開了一個圖層，不用改 |
| `copy` | 先清掉剪裁範圍裡的，再照平常的畫，不開圖層 |
| `multiply`、`exclusion` | 也改 fork 用內建的混色。`multiply` 一筆畫兩次，Firefox 也是 |
| `darken`、`overlay`、`hue` 這類要先讀底色的 12 種 | 連著、同一種模式的幾筆照重疊的深度分層，不重疊的共用一個圖層，在 renderer 做，不用改 fork（`details.md` 的「要先讀底色的模式」） |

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

- **CPU → GPU**：shader 編好之前先用 CPU 畫（RFC 0282 第 7 條），可以用 GPU 之後，下一次畫它時把目前的像素當成第一張送過去。沒有再畫的不搬。
- **GPU → CPU**：讀回第二次時，拿讀回的那份像素接著畫，和現在搬回 main thread 是同一條路。
- 兩個方向都會改變它是不是自己的 layer，所以那一格要重新 paint。
- **GPU 放不下的**：一筆就超過一批的上限，或圖片比 GPU process 留的還大（邊長超過 8,192，或像素超過圖片快取的上限）時，把畫布讀回來，這次剩下的由 CPU 畫完，再把像素送過去，畫布還是用 GPU 的。很少見；每一格都這樣的網頁會比全部用 CPU 慢一點，因為多了一次讀回。

### 遮罩、混色、`opacity`、`filter` 蓋到畫布

不用另外做。`layerize::handed_effects` 看的是「這一組裡有沒有不在 tile 裡的 layer」，影片、WebGL 的 canvas 和別的 process 的 iframe 已經是，用 GPU 的畫布是同一種（`ForeignContent`）。有的話整組交給 compositor 和 Viz，跨 layer 的遮罩和 16 種混色都有了（RFC 0284）。

代價：頁面同時有混色和這種畫布時，整頁先畫進一張和視窗一樣大的圖。拿 WebGL 的 canvas 量，2560×1452 上每一格多 0.4 ms 的 CPU、0.8 ms 的 GPU 和約 50 MiB（`details.md` 的「自己一層的畫布要多少」）。沒有混色的頁面沒有這一筆。

### 畫布和別的東西

- 畫布畫到另一個畫布、WebGL 拿畫布當 texture、硬體解碼的影片畫到畫布：都在 GPU 上，不讀回來（`details.md` 的「來源」）。每畫一次是一張新的圖，所以之後再改原本的那張，不會影響已經畫過去的。
- 畫布的圖片是整個 renderer process 的，不是哪個視窗的：視窗關掉之後，別的視窗還能畫它的畫布（`details.md` 的「圖片是誰的」）。
- 頁面的圖片：畫布自己送一份，不用 tile 的（「已決定的事項」第 6 條）。
- `toDataURL()`、`toBlob()`、列印：讀回來。`createImageBitmap()` 要裁切、縮放或翻面的才讀。

### 安全

GPU process 的檢查和 RFC 0282 的一樣：先複製再檢查、每個編號只在自己的 renderer 裡找、數量有上限。畫布多出來的：

- 編號指的是「這個 renderer 的第幾張圖」，只在它自己的裡面找。已經不在的當成空的，不是壞訊息：context 不見時，送出去的訊息可能還在路上。大小不對的是壞訊息。
- 新的畫布和輪流用的 texture 先清掉，不會露出別人以前的內容。
- 畫布的記憶體算在那個 renderer 的帳上。

### 測試

- **和 CPU 的結果比**：`raster` 現有的比較測試，加上每一種混色模式、清除、連續畫好幾格。在 lavapipe 上跑，CI 做得到。
- **壞的資料**：每一種檢查一個測試，加進 renderer 到 GPU process 的 fuzz。
- **出錯的路**：GPU process 換掉、記憶體不夠、搬來搬去的時候剛好在讀像素。
- **效果蓋到畫布**：`opacity`、`filter`、`mask`、混色、裁切、`backdrop-filter` 的元素裡放一個用 GPU 的畫布，和用 CPU 的比。寫成 `shell` 的測試，不是 reftest：一份 reftest 的兩頁由同一種畫法畫，兩頁錯得一樣時看不出來。
- **reftest 用 GPU 再跑一次**：每天的 CI 已經有 `--gpu-raster`，畫布跟著進去（預設打開之前，`test.py` 多給 `--gpu-canvas`）。WPT 照舊用 CPU 畫：它的 canvas 測試比對確切的像素值。
- **量測**：`bench.py canvas`，`details.md` 的六種畫布加上 `multiply` 和 `darken`；MotionMark 的 Canvas Arcs、Canvas Lines、Paths、Images。
- **只能手動看的**：真的顯示卡上順不順、耗電。

### 分階段

0. **原型**（2027-01-01 做完，不合併；`details.md` 的「原型量到的」）：fork 的混色、一個畫布從頭到尾走新的路。照「已決定的事項」第 4 條的標準決定要不要繼續。
1. **頁面裡的畫布**：哪些用 GPU、自己的 layer、搬來搬去、讀回、內容不見的事件。
2. **來源**：圖片、另一個畫布、影片、WebGL 兩個方向，都不讀回來。
3. **worker 的 `OffscreenCanvas`**。
4. **記憶體和三個平台**：看不到的分頁、小的層少占一點（「已決定的事項」第 5 條）、耗電、macOS 和 Windows 上量過，過了才預設打開。

### 和其他 RFC

- **RFC 0284**（`mask` 和混色）2026-12-31 做完，已經在 `main`。它和這份會改同樣的檔案，所以這份等它做完才開始；它也補上了效果蓋到畫布時要走的路。
- **RFC 0278 的 B11**（元素自己的 layer）還沒開始，會改同一段分 layer 的程式，不要和第 1 段同時做。

## 缺點

- **畫布後面的內容要另開一層**，一張多約 2 MiB，到 RFC 0278 的 B11 才合得回去（「已決定的事項」第 5 條）。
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
   - 代價：畫布後面的內容要另開一層（第 5 條）；同一頁有混色時，每一格多 0.8 ms 的 GPU 和約 50 MiB（`details.md` 的「自己一層的畫布要多少」）。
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
5. **畫布前後不重疊的內容不在這份合回同一層**（2027-01-01），留給 [RFC 0278](../0278-html-css-dom-roadmap/README.md) 的 B11。理由：CPU 幾乎沒有差別，只多一張約 2 MiB 的記憶體，Chrome 在這種頁面的層數也一樣（14 張畫布，它多 13 層，我們多 14 層）；B11 本來就要改同一段程式。數字在 `details.md` 的「頁面被切成很多層」。
   - 不選照 Chromium 的做法合：它拿整段內容的外框去比，對畫布幾乎沒用，14 張只從 15 層變 13 層。對一般網站有用，那是 B11 的事。
   - 不選照 Firefox 一個一個圖元比：照理 14 張只剩 1 層，但要改得最多，B11 會再動到同一段。
   - 一張 2 MiB 裡有一半以上是層的範圍對齊到 256 像素，Chromium 只對齊到 64。第 4 段改成 64（4c）。
6. **畫布的字和圖片自己放一份，不和 tile 共用**（2027-01-01）。理由：畫布和 tile 在不同的 thread 上算形狀，各自一份就不用互相等。Firefox 全部分開，Chromium 的圖片也是（`details.md` 的「字和圖片的快取」）。
   - 代價，照設定算的：畫布上有字時多 4 到 16 MiB；同一張圖片在頁面和畫布上都有時放兩份，一張 4K 的照片是 32 MiB。
   - 不選只共用圖片：要保證圖片比用到它的兩種批次都先送到，丟掉前兩邊都用完，沒有查到誰這樣做。圖片重複真的成為問題時再加，不用改這份的設計。
   - 不選全部共用（Mac 和 iPhone 的 WebKit）：兩條 thread 要輪流做，邊捲動邊更新畫布時，一格的時間是兩邊加起來。
7. **worker 的畫布，形狀在 worker 自己的一條 thread 上算**（2027-01-01），在 renderer 裡，worker 第一次由 GPU 畫時才開。理由：算形狀比 script 久，分開才能同時進行；頁面的畫布已經是這樣（`CanvasRaster`），worker 照用。WebKit 也是每個 worker 一條，不過在 GPU process 裡（`details.md` 的「worker 和影片」）。
   - 代價：每個這種 worker 多一條 thread。一個 renderer 同時還是只有一條在算（記錄的狀態大家共用），所以和頁面同時畫時會輪流，好處是不會被別人的讀取和排隊卡住。
   - 不選 worker 自己算：一格的時間是 script 加算形狀，沒有查到誰這樣做。
   - 不選大家共用一條（Chromium、Firefox 是 GPU process 裡共用）：一個 worker 讀像素時，頁面和別的 worker 的畫布都要等。
8. **看不到的分頁，每個畫布只留最後一張**（2027-01-01）：切走時放掉留著重用的 texture，切回來馬上看得到。理由：看不到就不會再畫，重用的沒有用。Chrome 預設這樣做，實際量過剛好留一張（`details.md` 的「看不到的分頁留著多少」）。
   - 代價：最後那張還是占著，3840×2178 的一張約 32 MiB。
   - 不選過幾分鐘再讀回來壓縮：切回來要解壓縮、重新上傳，多一套機制。Chromium 寫了但預設關著（`kCanvas2DHibernation`，註解說因為 PDF 預覽空白和 ARM64 的 macOS 上畫布壞掉），沒有查到誰預設這樣做。
   - 不選維持現狀：看不到的分頁占的是需要的兩倍。
9. **一個網頁的畫布最多用電腦記憶體的四分之一**（2027-01-01），一個 renderer process 算在一起，所有網頁合計還是最多一半。每個畫布照樣先照四張圖算，所以 3840×2178 的在 8 GB 的電腦上放得下 16 個，16 GB 的 32 個。理由：原本固定 1 GiB 只放得下 8 個，第 9 個起由 CPU 畫，從 60 掉到 45 fps，12 個時剩 12 fps，Chrome 還是 60（`details.md` 的「超過上限時」）。Chromium 的 tile 用這種算法，這裡的 tile 也是；沒有查到誰用在畫布上。
   - 代價：獨立顯示卡的記憶體可能比這少，先用完。那時網頁會收到畫布不見、重新畫。要在有獨立顯示卡的電腦上看過。
   - 不選維持 1 GiB：超過就很慢。
   - 不選只有合計的上限（Chrome 沒看到畫布的總量上限）：一個網頁可以把額度用光，別的網頁的畫布會被清掉。

10. **畫布的快取還是自己算，備用的 texture 照「還在的圖」留，5 秒沒用就放掉**（2027-01-01，看完程式只有這樣說得通，沒有另外問）：
   - 圖片的快取和暫存的圖層和 tile 的分開算，各有上限。Chromium 的畫布也有自己的圖片快取（64 MiB，`WebGraphicsContext3DProviderImpl::ImageDecodeCache`），這裡是 256 MiB，因為比快取大的圖片要把畫布讀回來用 CPU 畫，64 MiB 放不下 2,400 萬像素的照片。分頁看不到時整個放掉，所以多出來的只在看得到時。
   - 每張還在的圖最多留三張備用，和 Chromium 一樣（`kMaxRecycledCanvasResources`）；合計超過 256 MiB 時，最多留和圖一樣多，因為備用的不在任何人的帳上。5 秒沒用的放掉，Chromium 的 tile 也是 5 秒（`cc::ResourcePool`）。第 8 條要的「切走時放掉」就是這樣來的，不用另外告訴 GPU process。
11. **一批最多 8 張，畫布和 tile 都是**（2027-01-02），原本是 256。理由：wgpu 在 D3D12 上把用過的 command list 全部留著重用，每個 encoder 留的是它畫過最大的一批那麼多，一頁 96 個小畫布反覆開關後，GPU process 占到 2.2 GB；8 張時是 1.0 GB，用 CPU 畫是 0.5 GB，CPU 的用量只多約 3%（`progress.md` 的「很多小畫布為什麼多占記憶體」）。送的那一側照 8 張分批，GPU process 不收更大的。
   - 代價：還是會留著約 0.5 GB，網頁關掉也還在。
   - 原本想在 GPU process 裡把收到的一批拆開畫，做不到：Vello 一次把整批畫進同一個 encoder，要拆就要改 fork。
   - 不選改 wgpu、限制一個 encoder 留幾份：要多維護一個 fork，留著的是 1.4 GB，CPU 多約 12%（list 一直重建）。
   - 其他瀏覽器怎麼做沒有查：這是 wgpu 的作法造成的，它們都不用它畫畫布。

## 待決定

沒有了。

## 之後的可能

- 浮點的畫布和 HDR。
- `CanvasRenderingContext2D.filter`。
- WebGPU 的 canvas 用同一條顯示的路。

# RFC 0282：用 GPU 畫網頁的內容

- 開始日期：2026-12-29
- 狀態：🚧 已排程：2026-12-30（第 0 到 3 段做完）
- 細節：`details.md`

## 摘要

網頁的內容（文字、圖片、背景、陰影）現在由 CPU 畫成像素，再上傳到 GPU。這份 RFC 改成：renderer 只算出形狀，把算好的資料交給 GPU process，由 GPU 上色。用的是同一家的 `vello_gpu`。

做完之後，捲動和改視窗大小時 CPU 的工作少很多，120 Hz 和 4K 的螢幕比較跟得上。沒有 GPU 的機器和自動測試照舊用 CPU 畫。

## 動機

現況（2026-12-29，`5decc4c55`，這台 Linux 筆電，2560×1600，`bench.py raster` 改視窗大小的階段）：

| 頁面 | 每次更新平均 | 最長的一次 | GPU process 另外花在上傳 |
| --- | --- | --- | --- |
| Gutenberg | 4.7 ms | 6.7 ms | 1.9 ms |
| SQLite（幾乎都是文字） | 7.6 ms | 11.6 ms | 3.3 ms |
| NewsSite-Next | 8.0 ms | 12.7 ms | 3.5 ms |

120 Hz 的一格是 8.3 ms，4K 的像素還要再多一倍，所以現在跟不上。真實的網站捲動時就會卡：最長的一次，上面三頁都在 3.3 ms 以內，CNN 是 98 ms，Stripe 是 434 ms（`details.md` 的「真實的網站」）。

[RFC 0095](../0095-vello-gpu/README.md) 在 2026-11-11 把 GPU raster 延後，理由有三個，現在都有答案（`details.md` 的「量到的」）：

| 當時的理由 | 現在 |
| --- | --- |
| 不知道 `vello_gpu` 自己在 CPU 上花多少 | 量了：整頁 0.2 到 1.8 ms，看 tile 的大小 |
| 文字多的頁面瓶頸在算形狀，GPU 幫不上 | 不對：算過的字存在 GPU 上重複用，文字的 CPU 時間剩四分之一左右；換成大的 tile，剩十分之一左右 |
| 圖片要先有 GPU 上的快取 | 照樣要做，是這份的一段；`vello_gpu` 在 12 月支援了直接畫圖片 |

目標：

1. 捲動和改視窗大小時，renderer 和 GPU process 的 CPU 時間合計少一半以上，三個平台都是。
2. 畫面和 CPU 畫的看不出差別。
3. renderer 照舊碰不到 GPU；它交過來的資料壞掉時，不能弄壞 GPU process，也讀不到別的網頁的東西。
4. 沒有變快的地方不能變慢：第一個畫面、記憶體都量過。

要解決的 `docs/limitations.md` 裡的限制：「Paint 和 raster」的「tile 的 raster 是同步的……」那一條，改寫成剩下的部分（還是同步的，但短很多；上傳的那幾句拿掉）。

**不在範圍內**：

- **用 GPU 畫 2D 的 canvas**：之後另一份 RFC。canvas 照舊由 CPU 畫好，當成一張圖片。
- **非同步的 raster**（沒畫好的先空著）：做完之後還會掉格再考慮。
- **Speedometer**：它量的是 main thread，這份不會讓它變快。

## 設計概要

使用者看不到新的東西，只是捲動和改視窗大小比較順。

一個 tile 的路，前後對照：

```text
現在    renderer：算形狀 → 上色 ──像素（整頁 17.5 MiB）──▶ GPU process：上傳到 GPU
之後    renderer：算形狀 ──形狀的資料（整頁 0.5 到 2.3 MiB）──▶ GPU process：檢查 → GPU 上色
```

- **算形狀**：曲線、圓角、文字蓋到哪些像素，邊緣要多淡。這一步 `vello_gpu` 本來就在 CPU 上做，和現在的 `vello_cpu` 是同一份程式。
- **上色**：填顏色、貼圖片、漸層、疊圖層、模糊。GPU 很擅長。
- **算過的字留在 GPU 上**：同一個字第二次出現時只要說「貼那一個」。
- **圖片只送一次**：之後的 tile 只說「畫第幾張圖片」。

`--gpu-raster=off|gpu|any` 控制它，意思和 `--webgl` 的一樣：`any` 連在 CPU 上跑的驅動也用，給測試。

## 詳細設計

### 邊界切在哪裡

切在 Vello 的「算形狀」和「上色」之間（「已決定的事項」第 1 條）。

Vello 裡面本來就有這條線。`vello_gpu` 把一個場景排成一連串的 pass，再交給一個內部的介面（`schedule::execute` 的 `Backend`，5 種 pass），現在有 wgpu 和 WebGL 兩個後端。所以 fork 做的是**第三個後端**，分成兩半：

| | 在哪裡 | 做什麼 |
| --- | --- | --- |
| 記錄的一半 | renderer | 不碰 GPU，把每個 pass 和它要的資料寫成位元組 |
| 執行的一半 | GPU process | 讀位元組、檢查，照順序交給原本的 wgpu 後端 |

- **renderer 不會多出 GPU 的依賴**：`vello_gpu` 不帶 `wgpu` 這個 feature 編得過（2026-12-29 試過）。`raster` 和 `compositor` 照舊不依賴 wgpu，`sanity.py deps` 守得住。
- **資料的形狀已經是現成的**：給 GPU 的結構都是固定大小的數字（`GpuStrip` 24 bytes），本來就要整塊複製到 GPU。
- **Vello 記著的 GPU 狀態兩邊各一份**：中間的 texture 有多大、字放在快取的哪裡、漸層的色帶。renderer 算的時候要知道它們，GPU process 照著做；GPU process 換掉時兩邊一起清空。

### 一批資料怎麼過去

多一種訊息「畫這些 tile」（`protocol::gpu_raster` 的 `TileBatch`），和現在送像素的 `CreateSharedImage` 走同一條通道、同樣在用到它們的 frame 之前送，所以不用另外對時：

- **它是整個 renderer process 的，不是 `CompositorFrameSinkMsg` 的一種**：字的快取整個 process 一份，每一批都接著上一批，不管 tile 是哪個 sink 的。sink 已經不在的那些也照樣畫，後面的批次會用到它帶來的字。
- 每個 tile 的編號和大小在訊息裡，其他的（pass、要加進快取的字、用到第幾張圖片）放在共用記憶體的 region，一塊 256 KiB，一批最多 64 塊。大小和放像素的一樣，兩種才能輪流用同一批 region；長度不同的話，先來的會把額度用完，另一種永遠等不到。
- **重新開始時先說一聲**（`GpuRasterMsg::Begin`）：之後的都不靠之前的，GPU process 換一個新的執行的一半，圖片也從頭。沒說、前一批又沒畫成，就不畫。
- **上限是兩邊共用的常數**，不用由 GPU process 告訴 renderer，它們本來就是同一個 build。只有圖片的例外（下面的「圖片」）。GPU process 只說「現在可以用 GPU 畫」和「現在不行」。
- **整批的形狀、覆蓋率、顏色各合成一份，GPU process 只上傳一次**，每個 tile 的 pass 只說用哪一段。每個 tile 各上傳各的時，一個 pass 要兩倍以上的 CPU 時間（`details.md` 的「第 1 段的原型：真的網頁」）。
- GPU process 一批只 submit 一次。不和它自己要畫的 frame 併成同一次：試過，省不了什麼。
- 沒有空的 region 時 renderer 等，和現在一樣，所以不會無限堆積。
- tile 畫好就是一張 shared image，之後的路（frame 指名、放掉、記憶體的上限）都不變。

### GPU process 怎麼檢查

renderer 可能被攻破，所以資料一律當成不可信的（`viz` 的規則：不 panic）。

- **先複製到自己的記憶體再檢查**：region 的內容 renderer 隨時改得了，檢查完才改就繞過去了。
- **每一個編號和範圍都要在它該在的陣列、tile 或圖片裡**，不對就是壞訊息，結束那個 renderer。
- **每個 renderer 的字、圖片和中間的 texture 各自一份**，編號只在自己的裡面找，指不到別人的。
- **數量有上限**：一批的位元組和命令（pass、換貼圖、改快取）各有一個，中間的 texture 有張數和邊長的。記錄的一半照同一份上限先擋：放不下的 tile 整個收回來，等下一批；自己一批還放不下的由 CPU 畫。所以正常的 renderer 不會送出被拒絕的東西。GPU 的工作還是可能太多，那時和現在一樣靠 watchdog。
- **一批要畫到它拿到的每一塊 tile，而且都先清掉**：少畫一塊，那塊記憶體以前的內容就會被看到。
- **圖片的記憶體算在 process 的帳上**，超過就是壞訊息；和別的 shared image 一起算進全部的上限，那個滿了只當成 GPU 的記憶體不夠。沒到齊的圖片不能畫，texture 不會露出別人以前的內容。
- **沒畫成分三種**，都只影響那一個 renderer：
  - 來得太晚（GPU 的裝置剛換掉、前一批沒畫成）：不畫，不算誰的錯。
  - 資料不對：壞訊息。
  - GPU 的記憶體不夠、驅動出錯、Vello panic：告訴它「現在不行」，再告訴它的 sink 圖都不在了（和裝置換掉時一樣），之後它都用 CPU 畫。
- 訊息本身由 `test.py browser fuzz` 測（「renderer 到 GPU process」的那個目標），裡面的命令由 fork 的測試拿改壞的資料餵它。

### 整頁用同一種畫法

一個 renderer 的 tile 全部用 GPU 畫，或全部用 CPU 畫，不混用。這樣只有一條路要想，模糊的地方也不會在兩個 tile 之間看到細微的色差。

| | 誰這樣做 |
| --- | --- |
| 整頁一種 | Chromium；WebKitGTK（2025-11 起） |
| 每個 tile 自己選 | WebKitGTK 在 2.50 做過，後來拿掉，說 tile 改成適合 GPU 的大小之後就沒有用處了 |

用 CPU 的時候：

- 顯示卡是 CPU 模擬的，或 `--gpu-raster=off`；
- shader 還沒編好，或 GPU process 畫這個 renderer 的 tile 失敗過；
- renderer 算形狀時 Vello panic 三次：弄壞它的東西還在網頁上，再試也一樣。前兩次只換一個新的記錄的一半，那一批還沒送的 tile 由 CPU 畫；
- Viz 退回 Browser 的 process（GPU process 短時間內當掉太多次）：那裡沒有 sandbox，也可能就是 GPU raster 弄壞的；
- 自動測試，除非特別要求。

**出錯時的退路**：某個 tile 太複雜、Vello 說排不下時，那一個 tile 由 CPU 畫好、照現在的路送。這在 renderer 算形狀的時候就知道，不用等 GPU process 回答。平常不會走到。

### Vello 還缺的東西

machopo 用得到的畫法，2026-12-29 各畫一次、和 CPU 的結果比過，全部列在 `details.md` 的「`vello_gpu` 畫得了什麼」。缺的由 fork 補（「已決定的事項」第 2 條）：

| 缺的 | 怎麼補 |
| --- | --- |
| 顏色濾鏡（`grayscale` 這類） | 上游的 PR `#1765`，試過，和 CPU 最多差 1 |
| 斜的字可能拿到快取裡正的字 | 上游的 PR `#2155`，試過，錯的 884 個像素變成 0 |
| 字在快取裡留得太短：64 次 render 沒用到就丟掉，而我們一個 tile 就是一次，一頁有 70 個 | 自己改：讓呼叫的人設定留多久，很小 |
| 字的快取滿了不騰位子：新的字每次都當成形狀重畫，比沒有快取還慢 | 自己改：畫完那個 tile 之後丟掉最久沒用的四分之一。原型上試過（`details.md` 的「字的快取」） |
| 彩色 emoji 從 GPU 的快取貼時，在這張 Radeon 上有的會畫錯；lavapipe 上是對的 | 自己改：貼在整數的位置，存進快取的也從整數的位置開始，很小。原因第 1 段查到了（`details.md` 的「`vello_gpu` 畫得了什麼」）：位置剛好在兩個像素正中間時，每張顯示卡選的不同 |
| 遮罩（好幾個形狀合起來的裁切） | 不改 fork：改成多疊一層，最多差 2 |
| 圖案、點陣的字 | 不改 fork：CPU 畫好一小塊，當成圖片送過去。圖案要留著重複用，不能每個 tile 重畫一次 |
| 有的字高了一個像素 | 自己改，很小：快取把位置向下取整，而對齊到整數的位置換算回來會變成 99.99999；離整數不到 1/64 個像素的當成那個整數。原型是在 `raster` 放字時每個字都多加 1/64，結果沒有進快取的字也跟著差 4 階，所以改在 fork |

前三項在第 0 段放進了 fork，第四、五項在第 2a 步，最後一項在第 2b 步。兩個 PR 上游合進去之後，fork 就拿掉自己的那一份。

**一個 tile 算完就要馬上記錄**，不能先把一批 tile 都算好再一起記錄：快取在那之間丟掉的字，後面的 tile 就找不到（`details.md` 的「字的快取」）。

### 字的快取

一個 renderer process 一份，它的分頁和 iframe 共用，由 compositor thread 擁有，借給正在畫 tile 的那個 local root，所以沒有鎖（「已決定的事項」第 6 條）。一頁 1024×1024（4 MiB），不夠才加，最多 4 頁；滿了丟最久沒用的。process 裡的分頁都不在畫面上時整份放掉，和 tile 一樣。

### 同一份 playback 給兩種畫法

`raster` 的 `Player` 改成對一個 trait 泛型，`vello_cpu` 和 `vello_gpu` 的場景各實作一次。上游在 12 月把兩邊的 API 改成一樣的結構（`FillDraw`、`StrokeDraw`、`Layer`），所以實作會很薄。

以前畫到旁邊再貼回來的（模糊、陰影、濾鏡），第 0 段升級 Vello 之後都直接是一個圖層，包括 tile 外面的東西模糊進來的部分。CPU 的那條路因此也快了：小的濾鏡快約 10 倍（`progress.md`）。

### 圖片

- 解碼和縮小照舊在 renderer 做；選好的那一層第一次用到時送過去一次，GPU process 留著，一張圖片一張 texture。Chromium、Firefox 也是在 CPU 上解碼（`details.md` 的「圖片」）。
- **renderer 決定留哪些、放掉哪些**（和 tile 一樣），GPU process 只守上限。Chromium 也是 renderer 的 `GpuImageDecodeCache` 決定。上限（「已決定的事項」第 8 條）要看機器有多少記憶體，sandbox 裡的 renderer 不知道，所以由 Browser 告訴 GPU process，GPU process 說「可以用 GPU 畫」時一起告訴 renderer。
- **和字的快取一樣是整個 process 一份、和 tile 走同一條通道**：先送「這幾張不用了」，再送新圖片的像素，再送用到它們的那一批 tile。兩邊照同樣的順序加減，算出來的量永遠一樣，所以 GPU process 的上限就是 renderer 的上限，不用多留。
- 圖片的像素裝進和 tile 一樣大的 region，一塊裡可以有好幾張小的；大的分成好幾塊，全部到齊才畫得了。
- 圖片已經在 GPU 上時不必再解碼：CPU 那份快取丟掉了也沒關係。
- 一批 tile 用到的圖片在那一批送出去之前不丟。放不下時先送出這一批，再騰位子；一個 tile 自己就放不下，或圖片比 texture 的上限（8,192）大時，那個 tile 由 CPU 畫。
- canvas 每畫一次就是新的圖片，整張送一次；舊的那張沒有人要了，下一批就放掉。

### tile 的大小

用 GPU 畫時一個 tile 最大 2048×512，不看螢幕多大（「已決定的事項」第 9 條），切到內容的邊緣為止，所以 1080p 上是 1920×512；用 CPU 畫時照舊是 256×256。GPU 上每個 tile 都有固定的開銷，大的比較省；太大的話，一次更新要做的事變多，會頓一下。

內容只變了一部分時，只重畫 tile 裡有變的那一塊：在 GPU 上從舊的 tile 複製過來，再畫變的地方。

### 啟動

編 `vello_gpu` 的 shader 約 50 ms（這台 Linux；GPU process 在 sandbox 裡，用不到驅動存在硬碟上的快取）。所以 GPU process 啟動時先在背景編好，不等第一個網頁。還沒編好之前整頁由 CPU 畫，好了才告訴 renderer 可以用 GPU，下一個 frame 整頁重畫、一次換過去（「已決定的事項」第 7 條）。換了一個 GPU process 時，renderer 先當成不行，等新的那個自己說可以。

### 測試

- **和 CPU 的結果比**：`raster` 的 `one_of_everything_is_drawn` 每一種畫法用兩條路各畫一次，差多少有上限（一般的 2，模糊、陰影和彩色 emoji 是 4）。在 lavapipe 上跑，所以 CI 做得到；但有的錯只在真的顯示卡上出現（上面的彩色 emoji），所以每次升級 Vello 和第 5 段都要在三台機器的顯示卡上各跑一次。
- **壞的資料**：每一種檢查一個測試，加上 fuzz；mutation test 照 `docs/testing.md`。
- **出錯的路**：GPU process 換掉之後，字、圖片和 tile 都回得來；排不下的 tile 由 CPU 畫。
- **`raster` 自己的測試用這台電腦的 GPU**，沒有就用 CPU 模擬的（CI 的 lavapipe）；`MACHOPO_GPU_ADAPTER=cpu` 指定用後者。
- **reftest、WPT、情境照舊用 CPU 畫**：GPU 畫的會跟著字在快取裡的位置差 1（RFC 0007 量過），每台機器的顯示卡也不同，不能拿來比。
- **量測**：`bench.py raster` 兩種畫法都報；加上 MotionMark（現在的數字在 `details.md`），前後各量一次。
- **只能手動看的**：真的顯示卡上捲動和改大小順不順、字清不清楚、耗電。

### 分階段

0. **升級 Vello**（2026-12-29 做完，`progress.md`）：fork 跟到最新的上游（落後 59 個 commit，API 改了），放進上面兩個 PR。不等這份 RFC 的其他部分，單獨 merge。
1. **原型**（2026-12-30 做完，不合併；`progress.md`）：把「第三個後端」做到能畫真的網頁，在同一個 process 裡。量了 GPU process 要做多少、fork 要改多少，決定照 B 繼續（「已決定的事項」第 5 條）。同時量了 MotionMark 現在的數字，查了彩色 emoji 為什麼畫錯。
2. **形狀和文字**（2026-12-30 做完，`progress.md`）：訊息、檢查、字的快取、退路和 `--gpu-raster`。預設關著；有圖片的 tile 先當成「排不下」，由 CPU 畫。做完時在真的兩個 process 上把原型的數字再量一次。
3. **圖片**（2026-12-30 做完，`progress.md`），留在 GPU 上。做完之後，除了第 4 段的那幾種畫法，整頁都由 GPU 畫。
4. **大的 tile**，只重畫有變的部分，和剩下的畫法（濾鏡、遮罩、圖案、點陣的字）。
5. **三個平台**：各自的驅動、記憶體、啟動、耗電，過了才預設打開。

## 缺點

- **沒有別的瀏覽器照這樣切**，可能有還沒想到的問題。所以先做了原型，並且在量之前寫好什麼情況要改走別的路。
- **要維護 Vello 的一個後端**：它跟著上游的內部結構走。它從 2026-07-24 重寫之後改過那個介面 2 次，`GpuStrip` 在 7 月底之後沒有變過（`details.md` 的「上游改得多快」）。
- **兩種畫法都要維護和測試**：CPU 的不會拿掉。大部分的程式兩邊共用。
- **每個網頁 process 一份字的快取**：Chromium 是全部共用一份。一份 4 到 16 MiB。
- **GPU process 多一種不可信的輸入**，而且比像素複雜得多。
- **同步的 raster 還在**：一個很複雜的畫面照樣會讓 frame 變長，只是門檻高很多。

## 理由和其他做法

完整的比較在 `details.md` 的「A 和 B」。

- **A. 把「畫什麼」整份交給 GPU process**（Chromium、Firefox、Apple 的 WebKit）：第 1 條寫了為什麼不選。它是退場時要走的路。
- **C. renderer 用 WebGL 的那條通道自己畫**：`vello_gpu` 有 WebGL 的後端，但它綁在瀏覽器的 JS 介面上，畫好的東西又在另一個 device 上。
- **讓 renderer 直接用 GPU**（WebKitGTK）：和 sandbox 相反，RFC 0095 已經排除。
- **開 4 條 raster thread**：平均的時間少約一半，但 CPU 的工作沒有變少，每個 renderer 多 12 到 17 MB（[RFC 0096](../0096-raster-speed/README.md) 因此不預設）。
- **不做**：4K 和 120 Hz 的螢幕上，文字多的頁面改大小時會一直掉格。

## 先例

| | 用 GPU 畫 | 形狀在哪裡算 | 字在哪裡算 |
| --- | --- | --- | --- |
| Chromium | macOS、Windows、Android、ChromeOS 預設；Linux 由遠端的開關決定 | GPU process | renderer 算好字形，送過去 |
| Firefox | 全部 | GPU process | GPU process |
| WebKit（Apple） | 全部 | GPU process | GPU process |
| WebKitGTK | 2.48 起預設 | web process 自己用 GPU | web process |
| **這份** | 三個平台，沒有 GPU 時用 CPU | **renderer** | **renderer** |

- **Chromium 以前和這份比較像**：renderer 自己跑 Skia，把 OpenGL 的指令送到 GPU process。後來換成 A，理由是那些指令綁死了 OpenGL，而且太瑣碎。這兩點我們的資料都沒有（`details.md` 的「Chromium 為什麼換掉」）。
- **照 Chromium 做的**：整頁一種畫法、圖片由 renderer 決定留哪些、GPU process 當掉太多次就不用 GPU。

## 已決定的事項

2026-12-29 確認：

1. **邊界切在 Vello 的「算形狀」和「上色」之間（B），先做原型，不行就改走 A**。Vello 的形狀是在 CPU 上算的，而且是最花時間的一步：整頁文字第一次畫約 9 ms，字進了快取之後約 2 ms。選 A，這些都擠到所有網頁共用的 GPU process；選 B，那裡只剩約 1 ms。另外 A 要先讓繪圖指令和字型都能跨 process。不選 A 的代價：沒有前例，要維護 Vello 的一個後端，字的快取每個網頁 process 一份。改走 A 的條件：Vello 拆開之後改動太大、很難跟上游，或 GPU process 的工作沒有明顯比 A 少（數字是第 4 條）。
2. **Vello 缺的功能由我們的 fork 補**，不等上游，也不為了缺的功能留著混用的畫法。上游已經有 PR 的直接拿來用，合進去之後拿掉自己的。
3. **量測用 11 頁：原本的三頁，加上 8 個錄下來離線重播的真實網站**（Wikipedia、GitHub、MDN、Hacker News、CNN、Apple、Stripe、YouTube；`docs/benchmarks.md`）。只用原本三頁不行：它們沒有圖案、捲動時幾乎不用畫，看不到真實網站卡的地方。不直接連上網站量：內容天天變，改程式前後不能比。MotionMark 只當參考，它畫的東西和一般網頁差很多。
4. **原型的標準分三段**，看到數字之前先定好，免得事後替結果找理由。不選只定一條線：差一點點也得照做。界線是估的，沒有查到別的瀏覽器公開過這種標準。

   | | 繼續 | 停下來討論 | 不照原計畫 |
   | --- | --- | --- | --- |
   | GPU process 的 CPU 時間，和 A 比 | 不到 1/3 | 1/3 到 1/2 | 超過 1/2：改走 A |
   | renderer 和 GPU process 合計的 CPU 時間，和現在比 | 少一半以上 | 少 30% 到 50% | 少不到 30%：整份停下來 |
   | 改到的上游原有的程式 | 300 行以內 | 超過 300 行 | |

   - 任何一頁都不能比現在慢。
   - 每一頁各算各的比例，再取中位數。捲動和改視窗大小都算；沒有東西要畫的階段、三次之間差太多的（CNN 改視窗大小）不算。
   - 包括寫成位元組、過 process 和檢查的時間。用大的 tile 判斷，小的 tile 的數字一起報。
   - 上游的歷史已經查過，不用再試「寫在舊的上游上，再 rebase」。

2026-12-30 確認：

5. **照 B 繼續，不改走 A**。同一天確認了兩次：第一次看的「GPU process 和 A 比」是 0.38 到 0.39，那是大的 tile 算錯大小量出來的；改對之後是捲動 0.54、改大小 0.48（`details.md` 的「第 1 段的原型：真的網頁」）。捲動超過了第 4 條的 1/2，照約定要改走 A，看過正確的數字之後還是選 B：
   - 標準定錯了。B 在 GPU process 的時間，八成是交給驅動和上傳圖片，A 一樣要付，所以就算 B 自己的部分不花時間也有約 0.4，1/3 不可能達到。B 自己的部分是 A 的八分之一。
   - 選 B 是為了平常少佔 GPU process，一個網頁很忙時不拖到別的。最忙的那幾次兩種差不多：捲動時一次佔住超過 8 ms 的，A 有 12 次，B 有 9 次，都是在上傳大圖。
   - B 不是比較省：兩個 process 合計，B 比 A 多約一成。A 還要讀進、檢查繪圖指令和字型，原型沒有算，會吃掉其中一部分。
   - 走 A 也省不了改 fork：上游的 `Renderer` 不能把好幾個 tile 放在同一次送出裡。第 2、3 段做好的也要重做一大半。

   不選「先不用 GPU 畫」：兩個 process 合計的 CPU 時間是現在的三分之一，不做就放棄了。還沒驗證的：macOS、Windows、耗電和 GPU 的記憶體（第 5 段）。
6. **字的快取一個 renderer process 一份，一頁 4 MiB，最多 16 MiB**。英文的網頁多半只用一頁，中文和日文的長條目全部留著要 20 到 24 MiB；限制在 16 MiB，算形狀只比不限慢 4%（`details.md` 的「字的快取」）。
   - 不選最多 8 MiB：中日文的長頁面再慢約一成。
   - 不選每個 local root 一份：同樣的字重複畫、重複佔記憶體，也沒有別人這樣做。
   - 不能像 Chromium 和 Firefox 那樣很多網頁共用一份：字放在哪裡是 renderer 決定的，共用就會讓網頁知道別的網頁用了哪些字。
7. **shader 還沒編好之前先用 CPU 畫，編好之後整頁換成 GPU**。第一個畫面因此不會比現在晚，驅動編得很慢或編不出來時網頁照樣看得到。換過去時看得到的部分重畫一次，全部好了才換上去；走的是 GPU process 換掉時就有的那條路。沒有查到別的瀏覽器這樣做。
   - 不選等編好再畫（Chromium、Firefox）：編多久，第一個畫面就晚多久，我們的 GPU process 又用不到驅動存在硬碟上的快取。它只在 shader 晚一點點時比較好：錄下來的 11 個網站算起來，最多早約 10 ms。
   - 做完時在真的視窗量第一個畫面，不能比現在慢（2026-12-30 在 Linux 上量過，沒有變慢：`details.md` 的「啟動」）。
8. **圖片在 GPU 上和 tile 分開算，一個 renderer process 最多 256 MiB**，記憶體不到 4 GB 的機器 128 MiB，和 Chromium 的 renderer 一樣。量過的 11 頁最多的是 Stripe，195 MiB，所以往回捲也不用再傳；一次更新最多用到 53 MiB，4K 的視窗也放得下（`details.md` 的「圖片」）。它是上限，多數網頁只用到幾 MiB；滿了丟最久沒用的，process 裡的分頁都不在畫面上時全放。
   - 不選一律 128 MiB：Stripe 和 Apple 往回捲要再傳一部分，4K 的視窗可能剛好不夠。
   - 不選和 tile 合算：圖片多時會擠掉 tile，還要另外決定先丟哪一種。沒有查到別人這樣做。
   - 不選「不設上限，一陣子沒用到就丟」（Firefox）：我們的 tile 畫好就不再用圖片，還在畫面上的也會被當成沒人用。

9. **用 GPU 畫時 tile 固定是 2048×512，只重畫有變的部分**。1080p、2560×1600 和 4K 都量過（`details.md` 的「tile 的大小」）：和 256×256 比，捲動時畫 tile 的時間是 0.71、0.58、0.41 倍。沒有查到別家用一樣的大小：Firefox 是固定的 1024×512（Windows 上 512×512），Safari 的 macOS 版高 512、寬跟著網頁。
   - 不選 Chromium 的（和畫面一樣寬、四分之一高）：平均沒有比較省（0.67、0.58、0.48 倍），一塊太大，最久的一次更新在 2560×1600 和 4K 上多半變長，有的到兩倍以上（CNN 91 到 183 ms）；只有一小塊在動時也貴兩三倍，要一起做「只重畫有變的部分」才行。1080p 上它好一點。
   - 不選 1024×512：4K 上少省一截（0.49 倍），其他地方差不多。
   - 不選跟著螢幕浮動：省不省看的是一塊有多大，不是佔螢幕的幾分之一，跟著 4K 放大反而慢。只在一台筆電的顯示卡上量過，第 5 段在另外兩台上重量，大小是一個常數，要換很容易。
   - 只重畫有變的部分（Chromium、Firefox、WebKit 都有做）：整塊重畫的話，只有一小塊在動時比現在用 CPU 畫還慢，1080p 每格從 0.77 變成 1.19 ms，2560×1600 從 0.45 變成 0.59，4K 從 0.48 變成 0.56。做完重量，不能比現在慢。

## 待決定

括號裡是哪一段開始前要決定，寫的看法都還沒有確認。

1. **（第 5 段）CI 上要不要拿一部分 reftest 用 GPU 的路在 lavapipe 上再跑一次**。

## 之後的可能

- **用 GPU 畫 2D 的 canvas**：走同一種訊息，省掉 canvas 每次整張送。
- **非同步的 raster**。
- **字的濃淡**：上游的 PR `#2165` 讓呼叫的人調整字的濃淡，或許可以解決文字比 Chrome 細、淡的那一條限制（`docs/limitations.md` 的「Paint 和 raster」）。CPU 和 GPU 都能用，和這份無關。

# RFC 0277：網頁上的 WebGL 1 和 2

- 開始日期：2026-12-28
- 狀態：🚧 已排程：2026-12-28
- 細節：`details.md`；進度和驗收：`progress.md`

## 摘要

讓網頁用得到 WebGL：`canvas.getContext('webgl')` 和 `'webgl2'` 給出真的 context，網頁叫的 OpenGL 指令從 renderer 送到 GPU process，由 ANGLE 畫，畫好的圖不複製就由 Viz 合成。這是 WebGL 的第二份 RFC，底層（ANGLE、怎麼畫、怎麼把圖給 Viz）在 [RFC 0273](../0273-angle/README.md) 做完了。做完之後預設打開。

## 動機

現況（2026-12-28，`main` 的 `e04c3b82`）：`getContext('webgl')` 和 `'webgl2'` 回 `null`，地圖、3D 的網頁、遊戲都不能用。GPU process 裡已經畫得出來，但只有測試用得到，`--webgl` 預設是 `off`。

Chrome 的統計（chromestatus，2026-12-26，頁面瀏覽的百分比）：

| | % |
| --- | --- |
| `<canvas>` 建了 WebGL 1 的 context | 34.0 |
| `<canvas>` 建了 WebGL 2 的 context | 6.8 |
| 讀顯示卡的型號（`WEBGL_debug_renderer_info`） | 35.0 |
| `OffscreenCanvas` 建了 WebGL 1、2 的 context | 3.6、2.9 |

讀型號的比建 WebGL 1 的還多，所以大部分頁面應該只是在認裝置，不是要畫東西【推論】。真的要畫的，現在的函式庫多半要 WebGL 2：量過的七個頁面裡有六個（three.js 的三個、水族箱、Babylon.js、deck.gl），只有 MapLibre 的那一頁是 WebGL 1（`details.md` 的「真的網頁叫多少次」）。

目標：

1. 地圖（MapLibre）、three.js、Babylon.js、deck.gl 這些函式庫的網頁畫得對，操作起來順。
2. 對得上規範：Khronos 的 WebGL 測試在 WebGL 1 和 2 都跑，沒過的每一項說得出原因。
3. 網頁不能靠 WebGL 讀到別的網頁或別的程式的東西，也不能弄壞瀏覽器：指令是不可信的輸入，畫太久或弄壞 GPU 的只影響它自己。
4. 沒有用 WebGL 的網頁不多付：啟動時間、記憶體都量過。

要解決的 `docs/limitations.md` 裡的限制：「WebGL 只有底層……網頁上還沒有」那一條和它的 Windows 那兩點、`<canvas>` 和 `OffscreenCanvas` 兩條裡的 WebGL 部分；`docs/test-gaps.md` 裡 `WebGL` 的 thread 卡住時 watchdog 會不會發現的那一列。

**不在範圍內**：

- WebGPU、WebXR。
- 用 GPU 畫 2D 的 canvas 和網頁內容。
- 給 WebAssembly 的 component（`dom_wasm`）用；一般的 wasm 經過 JS 照樣能用。
- Viz 退回 Browser 的 process 時的 WebGL：那裡沒有 sandbox，`getContext` 回 `null`。
- V8 的 Fast API calls（JS 直接呼叫原生函式的捷徑）：2D 的 canvas 上量過、不做（[RFC 0061](../0061-bindings-performance/README.md) 第 2 條）。WebGL 的函式大多只收數字，比較合用，見「之後的可能」。

## 設計概要

網頁照平常的寫法就能用：

```js
const gl = canvas.getContext('webgl2');
gl.clearColor(1, 0, 0, 1);
gl.clear(gl.COLOR_BUFFER_BIT); // 只是記下來，馬上回來
gl.getError();                 // 要問 GPU process，等它回答
```

一個 frame 的路：

```text
renderer                                  GPU process
main thread                               WebGL 的 thread           Viz
  gl.xxx() 記進一批      ──一批指令──▶    ANGLE 照順序畫
  frame 結束：「這張好了，第 N 張」 ──▶   畫完，第 N 張給 Viz ────▶  有第 N 張了
  頁面的 frame：「這裡放第 N 張」 ─────────────────────────────────▶ 兩邊都到了才顯示
```

- **指令是單向的**：網頁一直叫，不等 GPU process。量過的頁面畫起來之後，一個 frame 叫 12 到 4,441 次，幾乎沒有一次要等答案。
- **WebGL 的 `<canvas>` 自己一層**，和影片一樣；2D 的照舊畫進頁面的 layer。
- **DOM 和 canvas 同一個 frame 換**：地圖拖動時，上面的標籤不會和地圖錯開。

## 詳細設計

### 指令怎麼過去

renderer 把指令排成一批，用現有的直接通道當一則訊息送過去（Firefox 的做法，「已決定的事項」第 2 條）。

- **一張表說有哪些指令**，放在 `protocol`：名字、參數的型別。兩邊都從它來，多一個函式就多一行。
- **寫成位元組用現有的格式**（postcard）。在這台上試過：寫一個指令約 11 ns、讀約 7 ns，像水族箱那麼多的一個 frame（約 4,000 個、54 KB）兩邊合計約 0.07 ms（`details.md` 的「寫成位元組要多久」）。
- **什麼時候送**：累積到 64 KiB（「已決定的事項」第 6 條）、要問問題之前、frame 結束、用到它的 task 結束。
- **大的資料**（texture、頂點）一樣在批裡，切成 512 KiB 一塊（量過最快的大小，和 Chrome 差不多）；到 64 KiB 時走共用記憶體，通道本來就會。給 ANGLE 之前先複製到 GPU process 自己的記憶體：共用記憶體的內容 renderer 隨時改得了，檢查完才改就繞過檢查了。
- **不會無限堆積**：每個 context 在路上的最多 16 MiB，超過時 renderer 等（「已決定的事項」第 7 條）。

### 誰記得什麼

renderer 只記它本來就得記的，其他的問 GPU process（WebKit 的做法，「已決定的事項」第 3 條）。

- **物件的號碼由 renderer 給**：`createTexture()` 不用等。GPU process 收到沒有的、重複的號碼時，那個 context 作廢。
- **綁著哪個物件由 renderer 記**：`getParameter(gl.CURRENT_PROGRAM)` 要還同一個 JS 物件，GPU process 不知道 JS 的物件。
- **上限和支援的擴充在建 context 時一次給齊**，之後不變。
- **shader 的程式連結好之後，所有的 uniform 和 attribute 一次給齊**：deck.gl 載入時問了 5,834 次 `getActiveUniform` 和 3,087 次 `getUniformLocation`，一次一次問要來回快九千次。
- **其他的問**：`getError`、少用的 `getParameter`、`readPixels`、編 shader 的錯誤訊息。問的時候先把前面的指令送出去，main thread 等答案；GPU process 不在了就當成 context 沒了，不會卡住。
- **參數對不對由 ANGLE 檢查**，它有 WebGL 模式；renderer 只檢查 ANGLE 看不到的（別的 context 的物件、JS 的陣列長度、還沒載入好或別的網站的圖片）。所以錯誤兩邊都有，`getError` 先給 renderer 自己的，沒有才問。

### 畫好的圖和頁面的 frame 對齊

指令是 GPU process 的另一條 thread 在畫，頁面的 frame 到 Viz 時，那張圖可能還沒畫好。

只有那一頁的 frame 等，視窗的其他部分照常更新（Firefox 的做法，「已決定的事項」第 4 條）。

- Viz 已經有「frame 先放著，等別的東西到了才顯示」的機制（跨網站的 iframe 用的），多一種要等的東西：第 N 張圖。
- **等的是指令都交給驅動了，不是 GPU 畫完**：後面那一段由「畫好了」的記號接手（RFC 0273 第 9、14、17 條），不佔 CPU。
- **一頁等著的時候，Viz 不叫它畫下一個**。不這樣的話，新的 frame 一直換掉等著的那一個，每次都差一點，就永遠不顯示。網頁也因此自動慢到 GPU process 跟得上的速度。
- **等到圖好了為止，沒有時限**（「已決定的事項」第 5 條）。context 不見、canvas 不在了、GPU process 換掉時不再等。

### canvas 的那一層

- `compositor` 多一種 layer，說哪個 canvas、第幾張；Viz 畫的時候把圖上下翻過來（OpenGL 的第 0 列在下面）。
- `alpha`、`premultipliedAlpha`、`antialias`（MSAA，交出去之前合成一張）、`preserveDrawingBuffer`（留著原本的、交一份複本）都照規範。
- 要像素的地方（`toDataURL`、`toBlob`、`drawImage`、`createImageBitmap`、列印）從 GPU process 讀回來。

### worker 裡的 canvas

網頁把 `<canvas>` 交給 worker 之後（`transferControlToOffscreen()`），圖直接到 Viz，不經過 main thread（「已決定的事項」第 13 條）：

- **那一層說的是哪個 context，不是第幾張**。WebGL 的 thread 每畫好一張，就換掉那個 context 給人看的那一張，叫 Viz 重畫。
- **main thread 只在大小或 context 換了時才要做事**，每一張它都不知道，忙著時動畫照樣走。
- **不和頁面的 frame 對齊**：worker 和 main thread 本來就各跑各的，規範也沒有說要對齊。
- **worker 跑得比 GPU 快時**，沒畫好的到了兩張就不叫它的 `requestAnimationFrame()`（Chromium 也是兩張）。沒有頁面的 frame 擋著，所以一張要到 GPU 真的畫完才算好，不是指令做完就算。
- **worker 結束之後，最後一張留在畫面上**：context 收掉，圖還在，直到 canvas 沒了。
- **main thread 要像素時**（`drawImage(canvas)`、`toDataURL()`、列印），向 GPU process 要那個 context 最新給人看的那一張。

### context 會不見

- **網頁要準備好它隨時會沒了**，這是規範的一部分：`webglcontextlost`、`webglcontextrestored`。GPU process 換掉、GPU 重置、開太多個，都走這條路。
- **數量有上限**：一個 renderer 同時畫的 16 個，超過時收掉最久沒用的，Console 有警告，worker 裡每個 worker 4 個（和 Chromium、WebKit 一樣）。
- **GPU 重置之後**，ANGLE 在 sandbox 裡開不了新的 device，所以那個 GPU process 結束、換一個新的（Chromium 也是）。
- **一個網站一直弄壞它時，不再給它 WebGL**，而且不算進「GPU process 當掉太多次就退回 Browser 的 process」：不然一個壞的網頁就讓整個瀏覽器少一層保護。

### 程式放在哪裡

| 哪裡 | 做什麼 |
| --- | --- |
| `protocol` | 指令的表、問題和答案、每一種的上限 |
| 新的 crate `webgl`（renderer 這一側，純 safe Rust，不碰 DOM） | context 記得的事、renderer 該做的檢查、排成一批；和 `canvas` 之於 2D 一樣 |
| `dom_api`、`dom_js` | JS 的介面：約 230 個函式、560 個常數 |
| `renderer`、`compositor` | 送出去、等答案、那一層、什麼時候交一張 |
| `viz` | 收指令、檢查、叫 `gl_angle`；圖到了沒有 |
| `gl_angle` | 其餘的 OpenGL 函式（現在約 45 個） |
| `browser`、`shell` | 哪個網站不給、GPU process 換掉、`--webgl` 的預設 |

### 安全

- **指令是攻擊者能寫的**：號碼、大小、長度、順序都可能是假的。數字由 ANGLE 檢查；收記憶體的函式，長度由 `gl_angle` 從 slice 來。解出來的不對是壞訊息，那個 renderer 結束。
- **context 之間隔開**：一個 context 的號碼在別的沒有意義（RFC 0273 有測試）。沒畫過的記憶體是 0。
- **別的網站的圖片**照規範不能當 texture，沒有 CORS 就丟例外：不然用 shader 的時間猜得出內容。
- **ANGLE 或驅動自己有洞時**靠 GPU process 的 sandbox，每個月跟 ANGLE 的修正。

### 測試

- **Khronos 的 WebGL 測試**（約 3,000 頁，21 MB）：主要的驗收。不放進 repo 也不上 CI，照 `test.py players` 的做法，固定一個 commit、下載時驗證雜湊、在本機跑，預期不過的列成一份清單。
- **WPT 的 `webgl/`**（19 個檔案）：介面的形狀、`texImage2D` 的來源。
- **reftest 和情境**：DOM 和 canvas 同一個 frame 換、GPU process 換掉之後畫得回來、好幾頁同時用、背景的分頁。CI 上用 lavapipe。情境和 `about:demo` 都用預設的設定跑，所以第 5 段預設打開時才寫；在那之前由 `shell` 的 `webgl` 測試在真的 machopo 裡守。
- **fuzz**：收 renderer 訊息的那一層由現有的 `renderer_to_gpu` 多一種訊息。真的由 ANGLE 做的那一層是隨機指令的測試，種子固定，平常的 `cargo test` 就跑，指令照型別產生，之後加的自動在裡面：fuzzer 靠 coverage 找路，ANGLE 裡面看不到，用 fuzzer 沒有比較好。
- **mutation test**：每一段照慣例。
- **watchdog**：網頁編一個很久的 shader，GPU process 被換掉。

### 分階段

每一段開始前只決定那一段的事。

1. **一條路打通**：指令的表、一批一批送、問問題、canvas 自己一層、和頁面的 frame 對齊；`clear`、一個三角形、`getError`。要用 `--webgl=gpu` 才有。
2. **WebGL 1**：其餘的函式、圖片和影片當 texture、讀回像素、擴充（只有量 GPU 時間的不做，「已決定的事項」第 9 條）、context 不見和回來、數量的上限。
3. **WebGL 2** 和它的擴充。
4. **`OffscreenCanvas` 和 worker**。
5. **打開**：影片在 GPU 上直接變成 texture（「已決定的事項」第 10 條）、記憶體的上限、不給壞的網站、Windows 上和解影片的共用 device（RFC 0273 第 16 條）、三個平台的測試和啟動的代價；預設改成打開。

## 缺點

- **網頁碰得到驅動了**。這是瀏覽器裡最常被攻擊的地方之一；我們靠 ANGLE 的檢查、GPU process 的 sandbox 和每月的更新，三家也是。
- **函式很多**，大多是機械式的，但每一個都要對得上規範。
- **一批滿了或 frame 結束才送**，GPU process 比 WebKit 那種兩邊一直看著同一個位置的晚一點開始畫。
- **問問題時 main thread 停下來**：規範的介面就是同步的，三家也是。常問的一次給齊，量過的頁面畫起來之後幾乎不問。
- **GPU process 多一份工作和記憶體**：一個 canvas 至少兩張圖，有 MSAA 的更多。

## 理由和其他做法

- **不做會怎樣**：地圖和 3D 的網頁一直不能用；認裝置的那些頁面也會把我們當成很舊的或假的瀏覽器【推論】。
- **指令直接在 renderer 裡畫**：不用送，但 renderer 的 sandbox 要對驅動打開，等於沒有。三家現在都不這樣做。
- **改用 wgpu 做一套 WebGL**：RFC 0273 的「為什麼是 ANGLE」比較過。
- 指令怎麼送、誰記得什麼、畫面怎麼對齊，各種做法的比較在 `details.md`。

## 先例

三家都把指令送到 GPU process，canvas 自己一層。Chromium 和 WebKit 用 ANGLE 的 WebGL 模式檢查參數；Firefox 自己檢查，ANGLE 只當驅動和翻譯 shader。不同的地方：

| | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| 指令怎麼送 | 1 MiB 的環狀緩衝區，用訊息說寫到哪 | 排成一批，一則訊息 | 2 MiB 的環狀緩衝區，位置也共用 |
| 誰記得狀態 | 兩邊各一份 | 大部分在網頁這一側 | 大部分用問的 |
| 圖還沒畫好時 | 整個視窗的這個 frame 等 | 那一頁的 frame 等 | 網頁的 main thread 等 |

## 已決定的事項

從 RFC 0273 帶過來的：WebGL 分成兩份，WebGL 1 和 2 都在這一份（第 2 條）；WebGL 在 GPU process 裡自己一條 thread，所有網頁共用（第 13 條）；Windows 上預設打開之前要先和解影片的共用 device（第 16 條）。

2026-12-28 確認：

1. **WebGL 1、2 和 worker 都在這一份，照「分階段」的五段做**，每段做完可以先 merge；前四段要加 `--webgl=gpu` 才有，第 5 段才預設打開。不選這一份只做 WebGL 1、2 另開一份：量過的七個頁面有六個要 WebGL 2，而參數大多由 ANGLE 檢查，WebGL 2 主要是多約 90 個函式，分開省不到什麼。不選不做 worker 和少用的擴充：約 3% 的頁面瀏覽在 `OffscreenCanvas` 上建 WebGL，預設打開之後還要回頭補。
2. **指令一批一則訊息**，走解影片已經在用的直接通道。水族箱那麼多的一個 frame，寫加讀約 0.07 ms，哪一種送法都要付。
   - 不選把管道開到直接通道上（共用的環狀緩衝區，用訊息說寫到哪；Chromium 的做法）：一樣是一批一則訊息，開始畫的時間相同，估計一個 frame 只省約 5 µs；64 KiB 以上的內容現在就會走共用記憶體。卻要放寬 `ipc` 對互不信任的兩端的規則，檢查、模型和 fuzz 都要加。
   - 不選兩邊一起看位置的環狀緩衝區（WebKit）：能早點開始畫，但是全新的協定，三個平台都要 `unsafe`。批做小一點能拿回大部分。
   - 不選一個指令一則訊息：一個 frame 會有幾千次系統呼叫。
   - 之後量到不夠快時，換掉的只有送的那一層，指令的表和格式照用。
3. **renderer 只記必要的，其他的問 GPU process**：綁著的物件、上限和擴充（建 context 時一次拿齊）、每個程式的 uniform 和 attribute（連結好時一次拿齊）。量過的七個頁面畫起來之後 10 秒內沒有一次要等；載入時最多的 deck.gl 剩約 250 次，GPU process 有空時一次 8–12 µs，合計約 2–3 ms。
   - 不選 renderer 幾乎全部都記（Firefox）：每個函式都要跟著更新、還要自己檢查參數，同一件事和 ANGLE 各算一次，可能對不上。
   - 不選兩邊各記一份（Chromium）：程式最多，好處和上一個一樣。
   - 之後發現哪個設定常被問，單獨加記那一個。
4. **圖還沒畫好時，只有那一頁的 frame 等**，接在 Viz 現有的「等別的 surface 到了才顯示」上；等的時候不叫那一頁畫下一個，免得新的一直換掉等著的那一個。DOM 和 canvas 因此一定同一個 frame 換。
   - 不選整個視窗等（Chromium）：網頁畫得慢時，分頁列和網址列也跟著慢。
   - 不選網頁的 main thread 等（WebKit）：每個 frame 都可能擋住 script。
   - 不選都不等、先用上一張（影片的做法）：地圖和上面用 DOM 做的標記會差一個 frame。
5. **那一頁等到圖好了為止，沒有時限**。平常只差幾 ms；很重的 shader 第一次編要好幾秒時，那一頁停在上一個畫面，視窗的其他部分照常。真的卡死時由 watchdog 換掉 GPU process。三家的 WebGL 都沒有「等一下就放棄」（`details.md` 的「等太久時」）。
   - 不選過了時限先用上一張：DOM 和 canvas 有時候對齊、有時候不對齊，還要記得哪個 canvas 遲到了。只有編超過時限時才有差，真的碰到這種網頁再加，不用改掉別的。
6. **指令累積到 64 KiB 就先送，GPU process 不用等整個 frame 都排好**。量過的網頁一個 frame 最多 38 KB，剛好一次送完；15 萬個指令 7.9–8.0 ms，和 Chrome 差不多（`details.md` 的「一批多大、在路上放多少」）。Firefox 是 100 KB，Chromium 在 GPU process 閒著時約 64 KiB。
   - 不選 16 KiB：指令很多時只快一點（15 萬個快約 0.3 ms），一般的網頁卻要多送幾次。
   - 不選 1 MiB：指令很多時 GPU process 空等，15 萬個慢約五成。
7. **送出去、還沒做完的，每個 context 最多 16 MiB**，超過時網頁的 script 等。只有 GPU process 在忙時才有差：它編一個約 150 ms 的 shader 時，網頁接著傳 8 MB 不用等，32 MB 要等，和 Chrome 量到的一樣（Chromium 放大資料的地方上限也是 16 MiB）。
   - 不選 4 MiB：傳 8 MB 就要等。
   - 不選 64 MiB：傳 32 MB 也不用等，但一個惡意網頁開滿 64 個 context 可以佔 4 GiB。一個 process 的 context 合計能用多少 GPU 記憶體見第 14 條。
8. **網頁問顯示卡的型號時照實說**，給 ANGLE 的字串，和 Chromium 一樣（`details.md` 的「顯示卡的型號」）。我們的 User-Agent 帶著 Chrome 的版本，型號的格式和它對得上，才不會被當成假的瀏覽器【推論】；函式庫也靠它決定畫質、避開驅動的 bug。代價是比較容易認出是同一台電腦；ANGLE 給網頁的字串不帶驅動的版本。
   - 不選說差不多的一類（Firefox）：要維護一張型號的對照表，新的顯示卡會被說成很舊的，畫質可能被調低。
   - 不選每台都說同一句（WebKit）：它只跑在 Apple 的裝置上，我們有各種廠牌。
   - 之後要做防追蹤的設定時，在同一個地方換掉字串就好。
9. **WebGL 1 的擴充第 2 段全部做，只有 `EXT_disjoint_timer_query` 先不給網頁**。
   - 全部：Chromium 登記 39 個，WebKit 的清單幾乎一樣，Firefox 少幾個。量過的 4 個用 WebGL 1 的頁面合起來問了 28 個（`details.md` 的「函式和擴充」），剩下的 11 個大多只是打開 ANGLE 的一個開關，其中一大半 WebGL 2 也要。原本寫的是只做最常用的，分兩次做沒有省到什麼。
   - 不給的那一個讓網頁很準地量 GPU 畫了多久，可以拿來從時間差推別人的資料。Firefox 和 WebKit 預設不給；Chromium 在有 site isolation 的平台上給，精度沒有看到調低。量過的頁面會問有沒有它，但沒有一頁真的拿它量時間。之後要給時只是多一個擴充，不影響別的；WebGL 2 的 `EXT_disjoint_timer_query_webgl2` 一樣。
   - 不選給但把時間取粗（像 `performance.now()` 的 0.1 ms）：要做的和照實給一樣多，沒查到誰這樣做，現在也沒有網頁需要。
10. **影片在 GPU 上直接變成 texture，不經過 renderer，第 5 段、預設打開之前做**。顯示卡解碼的直接用 Viz 那邊的圖；CPU 解碼的把解出來的 YUV 送過去，由 GPU 換成 RGB。現在是在 renderer 裡用 CPU 換好再送（`progress.md` 的 2d）：1080p 一張要網頁等 6–10 ms，4K 要 18–22 ms，每秒 60 張的影片跟不上；Chrome 160 是 0.1 ms。
   - 誰這樣做：Chromium（`PaintCanvasVideoRenderer`）、Firefox（`SurfaceDescriptorGPUVideo`，CPU 解的走共用記憶體）、WebKit 在 Cocoa 上（`copyTextureFromVideoFrame`）。三家都留著經過 CPU 的路，走不了 GPU 時才用；我們的也留著。
   - 放在第 5 段：它只影響速度，先做的話第 3、4 段加上 WebGL 2 和 worker 時還要再改一次。
   - 不選維持現在：360 度影片、影片貼圖、視訊會議的背景模糊會卡。
   - 不選只把 CPU 解碼的改成送 YUV：省約 3 ms，但顯示卡解碼的還是要先搬回來。
11. **WebGL 2 的 40 個擴充，第 3 段做 36 個，包括 `WEBGL_shader_pixel_local_storage`**（2026-12-29；哪家有哪些見 `details.md` 的「函式和擴充」）。
   - `WEBGL_shader_pixel_local_storage` 只有 Chromium 有，但 Rive 已經在 Mac 上用它，這台上量到畫的張數是沒有它時的 2.7–4.3 倍。主要的工作 ANGLE 做好了；我們要在清畫布和交出畫面時先暫停它（`glFramebufferPixelLocalStorageInterruptANGLE`）。不選先不做（Firefox、WebKit）：之後要再回來補一次。代價是網頁碰得到的 ANGLE 程式變多，而且比較新。
   - 不做的 4 個：兩個 `…base_vertex_base_instance` 還是草案，三家都沒有預設打開；`EXT_disjoint_timer_query_webgl2` 照決定 9；`OVR_multiview2` 只有 VR 用得到，等有 WebXR 時再做。
12. **畫布的顏色做 `display-p3`，浮點數的畫布先不做**（2026-12-29；三家的做法見 `details.md` 的「畫布的顏色」）。`drawingBufferColorSpace` 和 `unpackColorSpace` 都做：顯示、讀回來和圖片變成 texture 時換算成對的顏色，視窗是 sRGB，更鮮豔的顏色會被切掉。
   - 不選只有 sRGB：三家都有 `display-p3`，用它的網頁在我們這裡顏色會偏淡。之後整個瀏覽器支援廣色域時，這段換算還用得到。
   - 不選連 `drawingBufferStorage()` 一起做（Chromium）：它主要給 HDR 用，我們的視窗每個顏色是 8 位元，做了看不出差別；查過的 7 個函式庫都沒有用到。等視窗支援廣色域或 HDR 時一起做。
13. **worker 畫的圖直接到 Viz，不經過 main thread**，和 `<video>` 一樣；main thread 只說 canvas 在哪裡、多大（2026-12-29；三種做法見 `details.md` 的「worker 的圖怎麼到畫面上」）。網頁把 WebGL 搬到 worker，就是要 main thread 忙的時候動畫還能走。
   - 誰這樣做：Firefox（影片和 `OffscreenCanvas` 走同一條路）、WebKit（worker 直接換掉那一層的內容）。
   - 不選經過 main thread：做的最少，但 main thread 忙著時動畫就停住，三家的 WebGL 都不這樣。
   - 不選每個 canvas 自己一個 frame sink（Chromium）：登記、換大小、交 frame 都要各做一套，網頁看不出差別。
   - 代價：canvas 換大小時，頁面的排版還是要等 main thread。
14. **一個 renderer process 的 WebGL 合計最多用 GPU 能用的記憶體的一半，超過的那一次配置失敗**：網頁的 `getError` 是 `OUT_OF_MEMORY`，其他的照常（2026-12-29；三家的做法和量到的見 `details.md` 的「GPU 記憶體的上限」）。GPU process 是所有網頁共用的，內顯用的又是電腦的 RAM，一個網頁不該用光它。量過的七個頁面只用 26 到 241 MiB，離上限很遠。
   - 不選沒有上限（Chromium、Firefox）：一個網頁幾秒就拿得到 8 GiB，用光時別的網頁一起受影響。
   - 不選超過就讓 context 不見：只超過一點的網頁也整個畫布沒了；`OUT_OF_MEMORY` 是 WebGL 本來就有的錯誤，網頁可以自己處理。
   - 代價：會配置的指令做之前要先估大小；很大的內容可能被擋。
15. **一個網站 2 分鐘內第 2 次弄壞 GPU，就不給它 WebGL**；過 2 分鐘，或使用者自己重新整理、輸入網址時再給，和 Chromium 一樣（2026-12-29；三家的做法見 `details.md` 的「數量的上限和壞的網站」）。算的是兩種：GPU process 沒了，或 GPU 整個重置（看不出是誰弄的，那時有 WebGL 的網站都記一次）；驅動只放棄一個 context、別的照常（只記那一個網站）。不同的網站合起來 2 分鐘內 3 次時，誰都不給，一樣過 2 分鐘再給。
   - 合起來的那一條也用 2 分鐘，不用算 GPU process 當掉次數的 5 分鐘：一個網站 2 分鐘內到 2 次就停了，自己湊不到 3 次；用 5 分鐘的話，它隔 2 分鐘再來一次，就害所有網站都沒有。
   - 原本想的是照驅動說的，只記造成重置的那個網站。做的時候查了 ANGLE：它從來不說是誰，一律是「不知道」；而且重置之後要換一個 GPU process 才開得了新的 context，所以和 GPU process 沒了是同一件事（5c）。
   - 不選等使用者重新整理才再給：被連累的網站不會自己好。代價是壞的網頁一直開著時，過 2 分鐘又可以再弄壞。
   - 不選一次就不給：驅動偶爾出錯一次，開著的地圖和遊戲就都要重新整理。
   - 不選不分網站（Firefox、WebKit）：一個壞的網頁害到所有網頁。
16. **Khronos 的測試裡 Chrome 160 過的，我們也要過，才預設打開**（2026-12-29；數字和三家的做法見 `details.md` 的「Khronos 的 WebGL 測試」）。沒過的幾乎都是同一件事：SVG 檔的 `<img>` 畫不進 canvas，這一段補上。剩下的一頁一頁列在 `scripts/webgl/expected.txt`，各寫理由。Windows 和 macOS 上也各跑一次整套；沒過的都要知道為什麼。
17. **影片的顏色由 Viz 換好，再交給 ANGLE**（2026-12-29，第 5 段）。Viz 用自己的 device、和螢幕上同一個 shader，把影片的 YUV 換成 RGB，畫進和 ANGLE 共用的 texture；ANGLE 再用 `GL_CHROMIUM_copy_texture` 複製進網頁的 texture（上下顛倒、乘上 alpha、換格式都由它做）。ANGLE 等 Viz 畫完是排在 GPU 上等，CPU 不停。Chrome 這樣做。好處是換顏色的程式只有一份，WebGL 裡和螢幕上的顏色一定一樣，以後 GPU 畫的 2D canvas 和 WebGPU 也走同一條路；代價是 GPU 多畫一次，每個用到影片的 context 多一張 RGB 的圖（1080p 約 8 MB，4K 約 32 MB）。不選的：ANGLE 直接讀 YUV、自己換（Firefox、WebKit），少畫一次，但換顏色的程式要有兩份、三個平台各要一套只給影片用的匯入，Windows 還要先和解影片的共用 device；由 CPU 等 Viz 畫完再複製，最簡單，但所有網頁的 WebGL 在同一條 thread 上，會一起停。
   - 不選照現在的樣子就打開：把 SVG 檔的圖示、地圖的標記畫進 WebGL 或 2D 的 canvas 很常見，現在什麼都沒有。
   - 不選一頁都不能不過（Khronos 發認證的規則）：剩下的 Chrome 也不過，要改的是 ANGLE 和驅動；另有幾頁和 WPT 要的相反。

## 之後的可能

- WebGPU：自己一層的 canvas、圖和頁面對齊、context 不見的處理都用得到。
- 用 GPU 畫 2D 的 canvas：它的圖可以直接當 WebGL 的 texture，不用讀回來再送。
- Fast API calls：預設打開之後，真的網頁上量到呼叫的成本看得出來時再試。

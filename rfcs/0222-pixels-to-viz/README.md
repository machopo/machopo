# RFC 0222：給 Viz 的像素（B5）

- 開始日期：2026-12-16
- 狀態：✅ 已完成：2026-12-17（驗收、量到的數字和做過的檢查在 [`progress.md`](progress.md)）
- 路線圖：[RFC 0203](../0203-process-boundary-roadmap/README.md) 的 B5（`roadmap.md` 的「軌道 B：大的資料怎麼走」）。依賴 A1（[RFC 0211](../0211-request-results-and-budgets/README.md)）和 K2（[RFC 0205](../0205-boundary-stress-suite/README.md)）。
- 細節：[`details.md`](details.md)（今天的程式、實測、三家的做法、讀了哪些原始碼）

## 摘要

renderer 交給 Viz 的像素有兩種：tile 和 canvas 的快照。今天：

- tile 畫在 Browser 給的共用記憶體（region）裡；
- 每邊不超過 8,192 的 canvas 自己是一個 layer，每次改了，整張快照複製進一塊空的 region，沒有空的就整張放在訊息裡。

結果：

- 很多 canvas 同時重畫時，佇列排滿，renderer 被結束；
- 超過 128 MiB 的快照送不出去，那個 canvas 看不到；
- canvas 不算在 tile 的預算裡；
- Viz 的 shared image 上限照 frame sink 算，renderer 碰到上限時不知道。

這份的做法（「已決定的事項」五條）：

- **canvas 一律畫進 tile**：canvas 不再當 layer，快照畫進它所在的 picture layer 的 tile，今天每邊超過 8,192 的 canvas 就是這樣。跨 process 的像素只剩 tile：每塊最多 256 KiB，一定在 region 裡。canvas 自然算進 tile 的預算，只上傳畫面上看得到的部分。
- **tile 拿不到 region 時，raster 的 thread 等**：不放進訊息，Viz 跟不上時 renderer 慢下來，而不是被結束。
- **拿掉帶在 frame 裡的像素**：只有測試在用。
- **預算一個 renderer process 一份**：renderer 先查，Viz 照 process 擋。
- **Viz 拒絕時 renderer 知道**：超過 process 的上限是壞訊息；合計滿了或 GPU 配不出來時，renderer 當成 context lost 重畫。

## 動機

今天的情況（`details.md` 的「今天的程式」和「實測」）：

- **正常的頁面讓 renderer 沒了**：24 個 2,048×2,048 的 canvas 每個畫面重畫，0.4 秒時佇列滿，renderer 被結束；Chrome 通過（`canvases-every-frame`）。原因是每個快照 16 MiB，空的 region 不夠時就放進訊息。
- **超過一則訊息的快照看不到**：每邊不超過 8,192 的 canvas 是 layer，快照最多 256 MiB。超過 128 MiB 的 `CreateSharedImage` 送不出去，送的結果被丟掉，那個 canvas 不畫。
- **32 MiB 以上的快照永遠放在訊息裡**：它要 64 MiB 那一級的 region，加上 tile 的就超過每條通道 64 MiB 的上限。這時複製三次。
- **顯示得小的大 canvas 每個畫面照樣傳整張**：一個 2,048² 的 canvas 在畫面上只有 32 px，每次改了也上傳 16 MiB。
- **預算**：
  - canvas 不算在 tile 的預算裡。
  - Viz 的上限照 frame sink 算：一個 renderer 有幾個 local root，就有幾份。合計是所有分頁和 Browser 的 UI 共用的，一個 renderer 用得完。
  - Viz 不建的時候 renderer 不知道，那一塊空著。
- **流量控制**：`CreateSharedImage` 不受 `BeginFrame` 管。唯一的煞車是 region 回不回來，而拿不到 region 時退回放進訊息。積壓留在 Browser 裡兩個沒有上限的佇列（Viz 和 GPU 的 thread）。
- **帶在 frame 裡的像素**：renderer 沒有 GPU 的 shared image 時，每個 frame 帶著它畫的全部像素。超過 128 MiB 的 frame 送不出去，畫面停住。只有 `shell::headless` 用 process 的 renderer 時走這條路，用的是測試；視窗、`--headless` 和 `--single-process` 都有 shared image。

用 RFC 0203 的規則說（`inventory.md`）：

- `CreateSharedImage` 違反規則 2（送的結果丟掉）、4（上限只有 Browser 查）和 6；
- `SubmitCompositorFrame` 違反規則 1（`viz.rs` 的 14 處 `legacy_unbounded`）、2（太大的被丟掉後 sink 停住）、3（Viz 留著的 frame 沒有位元組的預算）、4 和 6。

### 目標

1. 像素不放在訊息裡，沒有「一則訊息」的上限。`canvases-every-frame` 轉成通過。一個 8,192×8,192 的 canvas 每個畫面重畫也畫得出來。
2. Browser 這一側在路上的像素有上限（規則 3），和頁面有幾個 canvas、多大無關。Viz 的訊息在通道佇列裡的量照 RFC 0220 的配額表：renderer 送給 Browser 的方向不超過 128 MiB（RFC 0203 的第 19 條）。
3. canvas 算進預算（第 1 條之後就是 tile 的預算）。shared image 的上限照 process 算，renderer 先檢查（規則 4）。一個 renderer 用不完大家共用的合計（規則 6）。
4. 超過預算時，頁面看到的是 tile 的優先順序（看得到的先畫），不是空的，也不是 renderer 沒了。Viz 拒絕時 renderer 知道、重畫。
5. 送給 Viz 的結果不丟掉（`render_thread.rs` 的那一處 `LET_UNDERSCORE_EXPECT_ALLOWED`）。
6. `crates/protocol/src/viz.rs` 的 14 處 `legacy_unbounded` 清掉（`sanity.py` 的 `PROTOCOL_LEGACY_UNBOUNDED` 的 `viz.rs` 到 0）。
7. 效率（RFC 0203 的第 6 條：先量基準）：
   - 一個畫面、重畫一塊 tile 的訊息數和複製次數不比今天多（`docs/hot-paths.md`）；
   - 顯示得比 backing 小的 canvas，每個畫面的 CPU 不比今天多；
   - 1:1 顯示的 canvas，每個畫面多的 CPU 不超過第 1 條量到的（`viewport` 約 3 ms），仍是 60 fps。

### 不在範圍內

- **在 GPU 上畫的 canvas**（Chromium 的 `RasterSharedImage`、Firefox 的 remote canvas、WebKit 加速的 canvas）：像素就不用跨 process，但這要一個畫 canvas 的 GPU 那一側，是另一個功能（「之後的可能」）。
- **1:1 的 canvas 多的那約 3 ms**：來源在 raster 和 Viz（第 1 條），改進它們不需要新的機制，對所有的圖都有用（「之後的可能」）。
- **canvas 只重畫變了的範圍**：今天沒有記哪裡變了（「之後的可能」）。
- **WebGL、`OffscreenCanvas` 自己的 frame sink**：machopo 沒有。`transferControlToOffscreen()` 的 canvas 今天由 main thread 收下 worker 提交的畫面（`dom/src/canvas.rs` 的 `PlaceholderInbox`），第 1 條不改變它。
- **shared image 和 frame sink 的個數**：C2。
- **GPU 驅動自己的記憶體用完**：照今天（`docs/limitations.md` 的「隔離」第一條）。
- **做的時候發現的新問題**：照 RFC 0203 的「已決定的事項」第 5 條，記進 `docs/limitations.md`、加一個情境，不加進這份。

### 預計解決的 `docs/limitations.md` 條目

- 「平台和建置」：canvas 的快照複製進共用記憶體、放在訊息裡（三次）的那幾句。
- 「隔離」：
  - 「正常的頁面會讓 renderer 被 Browser 結束的情況」的 (3)：很多 canvas 同時重畫，和超過 128 MiB 的 canvas 沒有 GPU 的 shared image 時送不出去；
  - 「renderer 還能讓 Browser 結束的地方」：「shared image 有每個 client 和合計的上限」改成照 process。
- 「Viz、GPU 和記憶體」：「canvas 成為 layer 時的快照不算在預算裡」。

另外要跟著改的（不是限制）：「Bindings 和 DOM API」的 `<canvas>` 那一條說寬和高都不超過 8192 時是自己的 compositor layer。

### 和其他 RFC 的先後

- **B2**（[RFC 0219](../0219-renderer-to-browser-content/README.md)）已經做完。路線圖說 B5 用 B2 定下來的「renderer 送給 Browser 的大內容怎麼走」；第 1 條之後跨過去的只有固定大小的 tile，用不到 B2 的把手（第 1 條的「不選的」D）。
- **A4**（[RFC 0218](../0218-bad-message-guards-and-interleaving/README.md)）已經做完：render pass 的上限兩邊都查了。
- **K1**（[RFC 0204](../0204-process-boundary-checks/README.md)）定了 `CompositorFrame` 用審計過的手寫 `impl MaxWireLen`（它的「分階段」2b）。
- **C2** 排在這份後面：它動 `viz` 的佇列和個數。

## 設計概要

**給網頁的作者**：

- 24 個 2,048×2,048 的 canvas 每個畫面重畫，畫得出來，不會沒了；顯示得小的 canvas 只上傳畫面上的那一小塊。
- 一個 8,192×8,192 的 canvas 畫得出來。
- 1:1 顯示的大 canvas（例如蓋滿視窗的遊戲）每個畫面多花一些 CPU，在 compositor thread 和 Browser 上，不在 main thread 上。
- 一個 renderer 的 tile 超過它的預算時，canvas 和其他內容一樣照 tile 的優先順序：看得到的先畫，沒分到的畫 layer 的背景色。
- Browser 的 GPU thread 跟不上時，這個 renderer 的畫面、`requestAnimationFrame` 和 input 跟著慢下來，不會被結束。

**給之後改這部分程式的人**：

- **canvas 沒有自己的 layer**：canvas 的 display item 一律留在它所在的 picture layer 裡，canvas 改了，蓋到的 tile 重 raster。`TextureLayer` 只有 canvas 在用，整個拿掉。
- **跨 process 的像素只有 tile**：`CreateSharedImage` 的像素跨 process 時只解得出 region，最多一塊 tile。frame 不帶像素。
- **region 就是額度**：tile 拿不到 region 時，raster 的 thread 請 Browser 多給一塊（到上限為止），然後等一塊空出來。GPU thread 把像素複製進 staging 之後就放掉 region，和原本一樣。
- **預算**：每個 renderer process 一份，涵蓋它所有 local root 的 tile，看得到的跨 local root 先拿，藏起來的 local root 放掉它的 tile。Viz 照 process 擋：超過 process 的上限是壞訊息；合計滿了或 GPU 配不出來時，送 context lost 給那個 process。

## 詳細設計

照「已決定的事項」寫；驗收和量到的數字在 `progress.md`。

### canvas 畫進 tile（`paint`、`renderer`、`compositor`）

- `paint/src/layerize.rs`：`canvas_layer` 和 `CanvasLayer` 拿掉，canvas 的 chunk 和其他 chunk 一樣分進 picture layer。`layerize` 的 `max_texture_size` 參數只給 `canvas_layer` 用，跟著拿掉。
- `renderer/src/compositing.rs`：建 `Layer::Texture` 和記 canvas 的 layer id 的那段拿掉。
- `compositor`：`TextureLayer`、`LayerImpl::Texture`、`SharedImages::create_from` 和交出快照的 `SnapshotPixels` 拿掉。
- canvas 改了：它的 display item 帶著新的快照，那個範圍的 tile 失效、重 raster，和原本每邊超過 8,192 的 canvas 一樣。第 1 條的實測用同一個改法（只改 `canvas_layer` 的呼叫）畫的 canvas 都到了畫面上（截圖檢查）。
- `transferControlToOffscreen()` 的 canvas：main thread 收下 worker 的畫面後，和一般的 canvas 一樣（`dom/src/canvas.rs` 的 `PlaceholderInbox`）。
- 快照：`canvas/src/lib.rs` 照舊複製一份給 display item；raster 第一次用時再複製一次（`raster/src/vello_backend.rs`），這一次留給「之後的可能」。

### tile 的像素和 region（`ipc`、`compositor`、`protocol`）

- **拿 region**：`SharedImages::take_buffer` 在 process 模式下只用 region。拿不到時：
  1. 請 Browser 多給一塊（`Control::Wanted`，原本只在把位元組放進訊息時送）；
  2. 等到有一塊空出來（對方說讀完了）、Browser 給了新的一塊，或通道關了。
- **通道關了**：renderer 正在結束，這塊 tile 不送。
- **誰等**：raster 的 thread（有好幾塊 tile 時是 raster pool 的 thread，只有一塊時是 compositor thread）。compositor thread 本來就等這一波 raster。
- **process 內的 `SharedImages`**（`--single-process`、單元測試）：沒有 region，照舊用自己的記憶體，不等。
- **`CreateSharedImage` 的像素**：一個新的型別，跨 process 時只解得出 region（放在訊息裡的位元組解不出來，是壞訊息），長度最多一塊 tile（`default_tile_size` 256：256 KiB）；process 內帶自己的位元組。它取代 `SharedBuffer`，`legacy_unbounded` 少一處。
- **送的結果**：`render_thread.rs` 送給 Viz 的那一處不再丟掉結果（`LET_UNDERSCORE_EXPECT_ALLOWED` 少一處）。

### 拿掉帶在 frame 裡的像素（`shell`、`compositor`、`viz`、`protocol`）

- `shell::headless` 對 process 的 renderer 也給 `gpu`：Browser 照視窗的做法給它 region，它的 tile 走 shared image。headless 本來就處理 `CreateSharedImage`。
- 刪掉 `TransferableResource.pixels`（`legacy_unbounded` 少一處）、compositor 沒有 shared image 時的那條路（`TILE_PIXELS`、`BigBuffer::copy_from_slice`），和 Viz 從 frame 上傳像素的那段（`wgpu_renderer.rs`）。
- `LayerTreeSettings` 的預設改成有 process 內的 `SharedImages`；從 frame 讀像素的測試（compositor 的單元測試 7 處、`browser` 的 `multi_local_root` 1 處）改從 shared image 讀（`compositor/src/fake_gpu.rs`）。

### 預算（`compositor`、`browser`、`viz`）

- **renderer**：`tile_memory_limit` 和 `tile_image_limit`（Viz 的一半，32,768 張）一個 process 一份。同一個 process 的 `LayerTreeHostImpl` 都在一條 compositor thread 上（`CompositorRunner`）：交給一個 local root 做事之前告訴它別的用了多少（`share_tile_memory`），它照「已決定的事項」第 8 條排：看得到的 tile 最多用到「預算 − 別的看得到的」，預先畫的最多用到「預算 − 別的全部的」；被擠到的下一次排的時候讓出來。不用 `Rc`、`RefCell`，也不用鎖。
- **藏起來的 local root**：上限是 0，tile 都放掉（它在 Viz 的 shared image 跟著還掉），commit 也不 raster；切回來時先 raster 看得到的才畫（量到的時間在 `progress.md`）。
- **Viz**：`SharedImageUsage` 照 renderer process 算（`ChildProcessId`），不照 frame sink：每個 process 最多預算的 2 倍、65,536 張，每張記著算在誰的帳上，sink 走時一張張還；合計照舊（RAM 的一半）。Browser 自己的 UI 算一個（`BROWSER`）。
- **sink 是哪個 process 的**：`FrameSinkId` 照分頁編，分不出 process，由 Browser 在登記 sink 時告訴 Viz（`VizMsg::RegisterFrameSinkId`）；shared image 只給登記過的 sink。

### Viz 拒絕（`viz`、`compositor`）

- **超過那個 process 的上限**：壞訊息，照其他壞訊息結束那個 renderer。守規矩的 renderer 先查自己的預算，碰不到：同一個 process 給 Viz 的訊息走同一條通道、照順序處理，兩邊算的一樣，Viz 的上限又是預算的 2 倍。預算也算張數（一張有像素的 tile 一張 image，Viz 的一半，「已決定的事項」第 9 條）。每個 local root 排 tile 之前都要知道別的拿了多少：deadline 同時到的幾個也一個一個說（做的時候找到的：原本只在每一輪開頭說一次，同時到的都照同一份數字 raster）。
- **合計滿了、GPU 配不出來**：Viz 送 `CompositorMsg::ContextLost` 給那個 process 的 sink。renderer 照原本的 context lost（`did_lose_layer_tree_frame_sink`）丟掉自己的 tile，它在 Viz 的 shared image 跟著還掉，下個畫面重畫。等著 main frame 的 local root 不在 context lost 的 task 裡畫，deadline 提前到現在（cc 的 `IMMEDIATE`），整個 process 的都放掉 tile 之後才一個一個畫（做的時候找到的：原本馬上畫，後面的還算著前面的舊 tile）。raster 是同步的，重畫完才畫畫面，所以看到的是頓一下，不是空白。

### `CompositorFrame` 的上限（`protocol`）

- 照 K1 定的，`CompositorFrame` 寫審計過的手寫 `impl MaxWireLen`：上限是 `CompositorFrameSinkMsg::check` 查的各個個數（render pass、quad、shared quad state、filter、activation 的相依、hit test 的區域、resource）乘上各自的大小：quad 和 shared quad state 不論在哪個 render pass 一起算，每個 pass 其他的部分照最多的 pass 數算。上限是 92,869,148 bytes（88.6 MiB），一則訊息最多 134,217,711。resource 原本不限個數，最多 65,536 個（一個 process 在 Viz 最多的 shared image 張數，「已決定的事項」第 10 條）。一個測試把每個個數放到上限、每個元素最長，編碼後正好是這個上限。
- 拿掉像素之後，`viz.rs` 的 14 處 `legacy_unbounded` 都換成有上限的型別或這個 impl，`sanity.py` 的 `PROTOCOL_LEGACY_UNBOUNDED` 的 `viz.rs` 到 0。

### 失敗

| 情況 | 結果 |
| --- | --- |
| region 用完 | raster 的 thread 等（第 2 條） |
| 等的時候通道關了 | 那塊 tile 不送；renderer 正在結束 |
| Browser 的 GPU thread 跟不上或卡住 | 那個 renderer 的 compositor 等：畫面、`requestAnimationFrame` 和 input 跟著等。等超過 15 秒，hang monitor 記成沒有回應（只記錄） |
| renderer 拿著 region 不送 | 佔的是它那條通道的 region（最多 64 MiB），原本就是這樣 |
| 跨 process 的 `CreateSharedImage` 帶著放在訊息裡的位元組，或比一塊 tile 大 | 壞訊息 |
| 超過那個 process 的上限 | 壞訊息 |
| 合計滿了、GPU 配不出來 | 那個 process 的 renderer 收到 context lost，丟掉 tile、重畫 |
| 帶著像素的 frame | 沒有這個欄位，解不出來 |
| frame 的 resource 超過 65,536 個 | 壞訊息（守規矩的 compositor 一塊有像素的 tile 一個，最多 32,768） |

### 測試

做了的和結果在 `progress.md` 的「驗收」和「做過的檢查」。

- **模型**：路線圖說 B5 不需要（`roadmap.md` 的「哪幾份需要模型或證明」）。等 region 的只有 renderer 自己，協定不變。
- **單元測試**：
  - canvas 一律留在 picture layer 裡；canvas 改了時它蓋到的 tile 失效（含 `transferControlToOffscreen()` 的 canvas）；
  - `ipc`：等 region 的被三種事叫醒（讀完、給了新的、通道關了）；只解得出 region 的型別解不出放在訊息裡的位元組；
  - 照 process 的預算（renderer 和 Viz 兩邊）；
  - Viz 拒絕時的兩種結果。
- **跨 process**：用假的 renderer，測超過 process 的上限是壞訊息、`CreateSharedImage` 帶放在訊息裡的位元組是壞訊息。
- **熱路徑**：`docs/hot-paths.md` 加「一個畫面、重畫一個 canvas」，有計數測試。「重畫一塊 tile」那一列不變。
- **壓力測試**（`test.py boundary`）：
  - `canvases-every-frame` 改成預期通過；
  - 加的情境：一個 8,192×8,192 的 canvas 每個畫面重畫；Viz 跟不上時（很多 canvas 同時重畫）Browser 這一側在路上的像素不超過 region 的池子；很多 local root 各有 canvas（照 process 的預算）。
- **量測**：`bench.py ipc` 加 canvas 的 case（第 1 條的實測用的頁面：顯示得小的、1:1 的），第 0 段先量今天的 machopo 和 Chrome。
- **reftest 和 WPT**：canvas 改由 raster 取樣，結果可能變。本機跑 canvas 相關的 reftest 和 WPT 的 `html/canvas/`。
- **Browser 收 renderer 訊息的 fuzzer**（`test.py browser fuzz`）跑一次；`ipc` 改了等 region 的地方，本機跑 `test.py ipc fuzz` 和 `miri`。
- **mutation test**：每一段的新行為。

### 分階段

| 段 | 內容 | 做完時看得到的 |
| --- | --- | --- |
| 0 | `bench.py ipc` 加 canvas 的 case，量今天的 machopo 和 Chrome | 基準的數字在 `progress.md` |
| 1a | canvas 一律畫進 tile：拿掉 `canvas_layer`、`TextureLayer`、`create_from`；跑 canvas 相關的 reftest 和 WPT | `canvases-every-frame` 通過；8,192² 的 canvas 畫得出來；變了的 reftest、WPT 看過 |
| 1b | tile 拿不到 region 時等；`CreateSharedImage` 的像素跨 process 只能是 region、最多一塊 tile；送的結果不丟 | 沒有 tile 放進訊息；Viz 跟不上的情境通過；熱路徑的計數不變 |
| 1c | headless 的 process renderer 給 shared image；拿掉帶在 frame 裡的像素 | `TransferableResource.pixels` 刪掉 |
| 2a | 預算一個 process 一份（renderer 和 Viz） | 很多 local root 的情境通過 |
| 2b | Viz 拒絕：超過 process 的上限是壞訊息；合計滿了、GPU 配不出來時 context lost | Viz 拒絕的測試 |
| 2c | `CompositorFrame` 的手寫 `impl MaxWireLen`，`viz.rs` 的 `legacy_unbounded` 到 0 | `sanity.py` 的清單少 14 處 |
| 2d | 量和驗收，收尾 | 驗收的數字；`docs/` 更新 |

## 缺點

- **1:1 的 canvas 每個畫面多約 3 ms 的 CPU**（第 1 條的實測 2.4–3.1 ms，做完時和第 0 段輪流量到 2.96 ms，Ryzen AI 9 HX 370），在 compositor thread 和 Browser 上；較慢的機器更多。來源是 raster 和 Viz 的三處（「之後的可能」）。
- **canvas 改了，和它共用 tile 的其他內容跟著重 raster**。真的造成問題時，可以讓 canvas 自己一個 picture layer，仍然是同一套機制。
- **Viz 跟不上時 compositor 等**（第 2 條）：這個 renderer 的畫面、`requestAnimationFrame` 和 input 跟著等，fps 下降；原本這時候是放進訊息，多了 renderer 被結束。等超過 15 秒時，Browser 的 hang monitor 把它記成沒有回應（只記錄）。
- **很多 local root 的 renderer 每個分到的預算變少**：原本每個 local root 一份，改成一個 process 一份（第 4 條）。Chromium 每個 compositor 一份。
- **切回藏起來的分頁要重新 raster 看得到的 tile**（第 8 條）：在這台機器上 7–14 ms（`progress.md`），原本不到 2 ms；慢的機器、高 DPI 的大視窗更久。Chromium 一樣放掉。
- **合計一直滿時可能一再重畫**：別的 renderer 佔著合計時，這個 renderer 重畫後又被拒絕、又 context lost（第 5 條，記在 `docs/limitations.md`）。Chromium 的 GPU process 在 context lost 第五次、或和上一次隔不到五秒時重開自己（第 9 條）；machopo 的 Viz 在 Browser 裡，沒有對應的做法，碰到再說。

## 理由和其他做法

完整的比較在 `details.md` 的「各瀏覽器的做法」，每一條不選的和理由在「已決定的事項」。

- **canvas 畫進 tile**（第 1 條）：跨 process 的像素只剩固定大小的 tile，一條路、一套預算，拿掉的程式比加的多；顯示得小的 canvas 只傳看得到的。代價是 1:1 的 canvas 每個畫面多約 3 ms。machopo 的 canvas 一律用 CPU 畫，Chromium 在同樣的處境下也是這樣做。
- **拿不到 region 時等**（第 2 條）：Browser 這一側在路上的像素有上限，頁面看到的是變慢，不是洞或閃；只加一個叫醒的機制。代價是等的時候 input 也等。
- **拿掉帶在 frame 裡的像素**（第 3 條）：只有測試在用，而且測的不是實際在用的路。
- **一個 process 一份預算**（第 4 條）：頁面多放 iframe 換不到更多 GPU 記憶體，一個 renderer 用不完大家共用的合計。
- **Viz 拒絕時**（第 5 條）：壞訊息只給守規矩的 renderer 碰不到的情況；碰得到的走現成的 context lost。

不做的話：`canvases-every-frame` 照樣讓 renderer 被結束，超過 128 MiB 的 canvas 看不到，一個 renderer 能用完所有分頁共用的 GPU 記憶體，Viz 不建的圖一直空著。

## 先例

- **像素不放在訊息裡**：三家都是。
- **用 CPU 畫的 canvas 畫進 tile**：Chromium 在 Linux、Windows 用 GPU 合成、canvas 用 CPU 畫時是這樣（在 Chrome 裡是少數，平常的 canvas 在 GPU 上畫）。WebKit 的 GPU process 畫 tile 時，把不加速的 canvas 當圖讀。Firefox 的 canvas 是 content process 的 shmem，WebRender 再上傳成 texture。
- **staging 滿了就等**：Chromium 的 one-copy 最多 32 MiB（`max_staging_buffer_usage_in_bytes`），滿了 raster worker 等 GPU。
- **一個 frame 在路上**：三家都有。Chromium 等 `DidReceiveCompositorFrameAck`，Firefox 2 個 transaction，WebKit 等 `DisplayDidRefresh`。machopo 的 `BeginFrame` 一次一個，`DisplayScheduler` 在有沒畫的 frame 時不發。
- **建不出 shared image 時**：
  - Chromium 拆掉那個 client 的整條 channel（context lost），renderer 重建；
  - WebKit 換成空的 backend，canvas 是空白的；
  - Firefox 退回軟體的目標。

## 已決定的事項

2026-12-16 逐條確認：

1. **canvas 一律畫進 tile，不再當 layer**（2026-12-16）：
   - 每個 `<canvas>` 都照今天每邊超過 8,192 的 canvas 的做法：快照當成圖，畫進它所在的 picture layer 的 tile，跟著 tile raster、上傳。canvas layer 那條路（`LayerImpl::Texture`、用快照建 shared image）拿掉。
   - 跨 process 的像素只剩 tile：每塊 256 KiB，一定在 region 裡。tile 拿不到 region 時改成等，不放進訊息（怎麼等是第 2 條）。

   不選的：
   - **A 分塊進 region**（canvas 當 layer，快照分塊送進同一張 texture）：要新的分塊訊息、Viz 裡「還沒收齊」的狀態、塊和池子的大小；顯示得比 backing 小的 canvas 仍然每個畫面傳整張。沒有一家這樣送 canvas。
   - **A+C 混合**（顯示得小的畫進 tile，其餘照 A）：保住 1:1 的成本，但有兩條路加一個門檻，A 的全部都要做。
   - **照舊，只拿掉放進訊息的退路**（快照超過一塊 region 的上限才畫進 tile）：改動最小、1:1 不變慢。但有兩條路、region 大小不一、canvas layer 要另外記帳；2 倍螢幕上的全視窗 canvas（約 20–33 MiB）超過門檻，照樣走 tile。
   - **B 每個 canvas 長期一塊 region**：Browser 替頁面留著和 canvas 大小成正比的記憶體，texture 也還在。
   - **D 用 B2 的把手讓 Viz 拉**：canvas 晚一個畫面更新（或 Viz 扣著 frame 等），和上傳搶 renderer 可寫的 ring，GPU thread 上多一次複製。
   - **E 新做一條長期的 data pipe**：要改 `ipc`，tile 和 canvas 兩套。

   實測（`details.md` 的「實測」，在另一個 worktree 把 `canvas_layer` 改成一律不分出去）：
   - 顯示得比 backing 小的 canvas，每個畫面的 CPU 少約 30%（8 個 2,048² 顯示成 32 px：67.7 → 48.1 ms），Browser 的少約 95%。
   - 1:1 的每個畫面多 2.4–3.1 ms（一個 1,200×900：4.8 → 7.9 ms），三頁都還是 60 fps。多出來的在 raster（快照第一次用時整張複製、逐點取樣）和 Browser 逐塊上傳。

   對照（讀原始碼，`details.md` 的「canvas 的像素怎麼到合成的一方」）：
   - Chromium 在 Linux、Windows 用 GPU 合成、canvas 用 CPU 畫時就是這樣：沒有 shared image 的 pool 時 `IsComposited()` 是 false，快照畫進 display list。這在 Chrome 是少數，Chrome 平常的 canvas 在 GPU 上畫。machopo 的 canvas 一律用 CPU 畫，處境和那一格相同。
   - 合成的一方能直接讀共用記憶體時（Chromium 的軟體合成和 Apple、WebKit），每個 canvas 長期留幾塊 content process 建的共用記憶體（B）。只有 Firefox 共用記憶體和 texture 兩份都留。

   確認時問了：
   - 「共用記憶體是不是佔建立者那邊」：記在誰的帳上看平台（Linux 的 cgroup 記在第一個碰到那一頁的），留多久看誰還拿著。所以 B 的問題是同時有多少，不是誰建的。
   - 「為什麼不用 data pipe」：D 和 E 列成選項比較過。
   - 「哪個比較乾淨」：C 只剩一條路、協定變小、預算只有一套、是拿掉程式。
   - 「會不會讓 Speedometer 退步」：沒跑。讀程式的判斷是 C 多的成本在 compositor thread 和 Browser，不在 Speedometer 計時的 main thread 上（main thread 把 commit 交出去就繼續，`compositor/src/proxy_main.rs`）；用到 canvas 的是 Charts-chartjs 和 Perf-Dashboard。
   - 「C 是不是像 Chrome」：像 Chrome 在同樣處境下的做法，不像 Chrome 平常的做法。

2. **tile 拿不到 region 時，raster 的 thread 等**（2026-12-16）：
   - 照今天請 Browser 多給一塊（到上限為止），然後等一塊空出來再畫進去。不放進訊息，不多複製。
   - compositor thread 等這一波 raster：今天 raster 本來就是同步的，compositor 也在等它。
   - region 空出來或通道關掉時，叫醒等的人。
   - 不設等的上限：region 回來的路（Viz 的 thread → GPU thread 複製進 staging → renderer 的 IO thread）不經過 compositor thread，不會自己擋住自己；等不到只會是 GPU thread 卡住，那時畫面本來就停了。

   不選的：
   - **先畫在 renderer 自己的記憶體裡，region 空出來再複製進去送，frame 等這些 tile**：要記著還沒送的 tile、frame 要等，擋住時多一次複製；frame 一樣要等，input 也一樣晚。
   - **這一次不畫，畫 layer 的背景色，下一個畫面再試**：最簡單，compositor 永遠不停；Chromium 在 tile 記憶體不夠時是這樣（`MarkTilesOutOfMemory`，畫成 layer 的 `safe_opaque_background_color()`）。但第 1 條之後文字、圖片和 canvas 都走 tile，洞會出現在任何內容上，開頁和 resize 時池子還小就會有；負載一直太重時 canvas 每個畫面閃。還要補：下個畫面重試、一開始給夠一個畫面的 region、headless 不畫有洞的 frame。
   - **等，但設上限，超過改成畫背景色**：compositor 不會停太久，但 Viz 一直跟不上時變成閃。量到 input 等太久再考慮。

   實測：第 1 條的 C 的 trace 裡，`full2048` 約 9,600 塊 tile 有 22 塊拿不到 region（18 塊在送的時候才有、4 塊放進訊息），16 塊在頭 0.72 秒池子還在長的時候，6 塊在 2.5 秒和 3.7 秒；`viewport`、`small8` 沒有。只有一個 canvas、沒有別的分頁也會發生。

   對照（讀原始碼）：
   - Chromium 的 one-copy：staging 用到 32 MiB 時 raster worker 等 GPU 的 query（`cc/raster/staging_buffer_pool.cc`）。cc 的 raster 是非同步的，compositor thread 不等它。
   - Firefox 不在 buffer 這一層等，shmem 不夠就再配，靠 refresh driver 在 2 個 transaction 沒完成時停下來擋。
   - WebKit（GTK/WPE）的 swap chain 最多 4 塊，不在 buffer 這一層等，靠一次一個 frame 在路上（`AcceleratedSurface.cpp` 的 `nextTarget` 只 `ASSERT`）。
   - machopo 的 region 池子有上限（Browser 不替頁面無限配），滿了總要有一方等。

   確認時問了：
   - 「拿不到的情況有可能發生嗎」：會。池子最多 64 MiB（約 256 塊 tile），和這條通道的其他大訊息共用；tile 的預算最少 512 MiB；GPU thread 是所有 renderer 和 Browser 的 UI 共用的一條，也在那裡畫畫面（`AutoVsync`）。
   - 「compositor 卡住時會怎樣」：只有那個 renderer process 的 compositor thread 等。它的畫面停在最後一個 frame，`requestAnimationFrame` 停（`BeginMainFrame` 是 compositor 發的），input 等（先交給 compositor thread）；script、timer、網路照跑，別的 renderer、Browser 的 UI 和記憶體不受影響。
   - 原本選了「這一次不畫」，知道一般內容也畫在 tile 裡之後改成這一條。

3. **拿掉帶在 frame 裡的像素**（2026-12-16）：
   - `shell::headless` 的 process renderer 也給 shared image，和視窗、`--headless`、`--single-process` 一樣。
   - 刪掉 `TransferableResource.pixels`、compositor 沒有 shared image 時把像素複製進 frame 的那條路，和 Viz 從 frame 上傳像素的那段。compositor 的預設設定和單元測試改用 process 內的 `SharedImages`。
   - 像素只剩 tile 一條路，「像素不放在訊息裡」沒有例外；process 模式的測試也走實際在用的 region。

   不選的：**留著，加上限**：兩條路，多一個上限和它的測試；只有測試在用，而且測的不是實際在用的路。

   今天走這條路的只有 `shell::headless` 用 process 的 renderer（`headless.rs` 對 `Process` 給 `gpu = None`，當初的 commit 沒有寫理由），也就是 `site_per_process`、`multi_local_root` 這類測試。headless 本來就處理 `CreateSharedImage`。給 `None` 有沒有別的原因，在那一段開始時試過才知道。

   對照（讀原始碼）：三家都不把像素放在 frame 裡。Chromium 的 `TransferableResource` 只帶 mailbox；Firefox 的圖在 shmem 的區塊裡；WebKit 交 handle（IOSurface 的 send right 或 `ShareableBitmap` 的 handle）。

4. **預算一個 renderer process 一份**（2026-12-16）（路線圖的第二題）：
   - renderer：同一個 process 的所有 local root 共用一份 tile 預算（今天的 `tile_memory_limit`）。它們都在同一條 compositor thread 上，共用一個計數器，不用鎖。怎麼分（例如看得到的 tile 先拿）在那一段開始前定。
   - Viz：照 process 擋，上限是一份的 2 倍；所有人的合計照舊（RAM 的一半）。Viz 的 `FrameSinkId` 照分頁編（`client_id` 是分頁的 id 加 1），分不出 process，所以由 Browser 告訴 Viz 每個 sink 是哪個 process 的。

   不選的：**一個 local root 一份**（今天的做法，也是 Chromium 的 cc：每個 compositor 一份）：頁面多放同一個 site 的跨站 iframe 就多一份，每份在 Viz 是 1 GiB 起；C2 限制個數之前沒有上限，限制之後也可能比合計大。一個 renderer 能用完大家共用的合計（RFC 0203 的規則 6）。

   代價：有很多 local root 的 renderer，每個分到的變少。

   對照（讀原始碼）：Chromium 的 GPU process 照 channel（每個 renderer process 一條）記帳、不設上限；WebKit 把 GPU process 配的 IOSurface 記在那個 web process 的帳上，超過時結束那個 web process；Firefox 沒有照 content process 的上限。

5. **Viz 拒絕時：超過 process 的上限是壞訊息，其餘的當成 context lost**（2026-12-16）：
   - 超過那個 process 的上限：壞訊息，結束那個 renderer。守規矩的 renderer 送之前先查自己的預算，碰不到：同一個 process 給 Viz 的訊息走同一條通道、照順序處理，兩邊算的一樣，Viz 的上限又是預算的 2 倍。
   - 所有人的合計滿了、GPU 配不出來（守規矩的 renderer 也碰得到）：Viz 送 context lost 給那個 process，renderer 走今天的 context lost（`CompositorMsg::ContextLost` → `did_lose_layer_tree_frame_sink`）：丟掉自己的 tile，它在 Viz 佔的跟著還掉，下個畫面重畫。raster 是同步的，看到的是頓一下，不是空白。

   不選的：**一律只丟那一張、告訴 renderer，不記壞訊息**：不分情況，最寬鬆；但被攻破的 renderer 一直超過上限也只是被拒絕，和其他上限（規則 4：renderer 先查，Browser 再擋）不一致。

   今天：超過上限時 Viz 不建那張圖，只記一行 log（`viz/src/display.rs` 的 `SharedImageUsage::past`），renderer 不知道，那塊 tile 空著，直到它因為別的原因重畫（規則 2）。

   對照（讀原始碼，`details.md` 的「上限和超過時看到的」）：Chromium 建不出 shared image 時拆掉那個 client 的整條 channel，renderer 當成 context lost 重建，因為記憶體不夠失去 5 次就重開 GPU process；WebKit 超過 web process 的帳時結束那個 web process，canvas 的 buffer 建不出來時是空白的；Firefox 退回軟體繪圖。

6. **`bench.py ipc` 加兩個 canvas 的 case，量每個畫面的時間和 CPU**（2026-12-16，第 0 段開始前，兩題分開確認）：
   - 兩頁：`canvases-shown-small`（8 個 2,048² 的 canvas 顯示成 32 px：看傳了多少）、`canvas-one-to-one`（一個 1,200×900 的 canvas 1:1：看 1:1 多花的 CPU）。每個畫面畫一次隨機色相的漸層，tile 不會是單色（單色的不送像素，會偏向新的做法）。
   - 量每個畫面的時間，和整個瀏覽器所有 process 每個畫面的 CPU：頁面在開始計時和結束時各通知一次，工具在這兩個時間點讀 CPU。CPU 先只在 Linux 量（讀 `/proc`；machopo 的 `SystemInfo.getProcessInfo` 不給 `cpuTime`），其他平台只量時間。CPU 只量這兩個 case。

   不選的：
   - **第 1 條實測的五頁全加**：`small24` 和 `small8` 同一類、只是更慢；`full2048`、`quad` 和 `viewport` 同一類。
   - **只量時間**：1:1 的頁面兩邊都是 60 fps（每個畫面 16.7 ms），量不出差別；目標 7 的「1:1 多的 CPU」要另外看 trace。

7. **第 1b 段的三題**（2026-12-16，1b 開始前，一起列出，使用者回「都照建議」）：
   1. **等 region 的是 `ipc` 的一個方法**：`Link::wait_region(len) -> Option<Writer>`。沒有空的就送一次 `Wanted`，在池子那把鎖的 condvar 上等；region 還回來（`Released`，或沒送出去的 `Writer` 被丟掉）、Browser 給了新的（`Granted`）、通道結束三件事叫醒它，通道結束時回 `None`。不能在 IO thread 上叫（放出 region 的就是它）：debug build 檢查，文件寫明。
      - 理由：等和池子是同一把鎖，不會漏掉叫醒；`ipc` 的 data pipe 也是在 `ipc` 裡等空間（`Producer::write`）；「被三種事叫醒」直接在 `ipc` 的測試裡測。協定不變。
      - 不選的：**`ipc` 只通知、compositor 自己等**：兩把鎖，要用計數防漏叫醒，callback 在 IO thread 上跑，之後別的要等 region 的再寫一次。**輪詢**（拿不到就睡 1 ms）：每次等最多多 1 ms、白醒。
      - 對照：Chromium 等在擁有 buffer 的池子裡（`cc/raster/staging_buffer_pool.cc` 的 `AcquireStagingBuffer` 拿著池子的鎖，每 1 ms 查一次 GPU 的 query，256 次之後一直等），不在 Mojo；用輪詢是因為 GPU 的 query 沒有通知。Firefox、WebKit 不在 buffer 這一層等（第 2 條），沒有對應。
   2. **region 池子照舊**：一開始 16 塊 256 KiB（`render_process_host.rs` 的 `TILE_REGIONS`），等的時候送 `Wanted`，到每條通道 64 MiB 之前 Browser 都給（`peer_region_limit`），和 renderer 送給 Browser 的大訊息共用。一開始那 16 塊一直在（池子不縮，挑最短的夠長的那塊），所以整塊的 tile 不會永遠等不到。
      - 理由：等的代價是一次到 Browser IO thread 的來回；寫 RFC 時的實測（第 2 條）`full2048` 約 9,600 塊裡 22 塊拿不到，16 塊在頭 0.72 秒池子還在長的時候。「Viz 跟不上」的情境量 tile 等了多久，不夠再加。
      - 不選的：**一開始就給夠一個畫面**（例如 64 塊）：開頁時少等幾次，每個有 GPU 的 renderer 多佔 12 MiB（寫過就一直在）。**tile 和大訊息分開兩個池子**：tile 不排在大訊息後面，但 `ipc` 多一種池子和上限。兩者都是多一個機制，沒有量到需要。
      - 對照：Chromium 的 staging 每個 compositor 最多 32 MiB（`cc/trees/layer_tree_settings.h` 的 `max_staging_buffer_usage_in_bytes`），和大訊息分開：Mojo 的 `BigBuffer` 超過 64 KiB 時每則訊息自己建一塊共用記憶體（`mojo/public/cpp/base/big_buffer.h`），沒有池子。Firefox 的 shmem 不夠就再配；WebKit 每個 layer 的 swap chain 最多 4 塊。
   3. **送給 Viz 失敗時**：`Gone`（通道結束，renderer 正在結束；等 region 時回 `None` 也一樣）不做事，那塊 tile 不送；`Refused`（這一端自己的錯，1b 之後 `CreateSharedImage` 只帶 region 的編號，照理不會發生）是 bug：debug build 和 `ci` profile panic，release 記一行 error，那塊 tile 空著（Viz 不畫它沒有的 shared image），到它因為別的原因重畫。
      - 理由：和 `submit_compositor_frame` 今天對 `Refused` 的處理一樣（那個 frame 不畫）；整條連線斷掉時 renderer 本來就結束。
      - 不選的：**任何失敗都當成 context lost**：`Gone` 時沒用，`Refused` 是固定的 bug 時每個畫面重來一次。**把結果傳回那塊 tile，下個畫面再 raster**：要從 `SharedImages::create` 一路接回 tile manager，只為了照理不會發生的情況。
      - 對照：三家都不逐則處理送的結果，處理整條連線斷掉：Chromium 送給斷掉的 Mojo remote 的訊息直接丟掉，`AsyncLayerTreeFrameSink::OnMojoConnectionError` 叫 `DidLoseLayerTreeFrameSink`；Firefox 的 `WebRenderBridgeChild` 不看 `SendUpdateResources` 的回傳，actor 斷了由 `ActorDestroy` 處理；WebKit 的 `RemoteRenderingBackendProxy::send` 失敗時記一行 log、把整條 GPU process 的連線標成沒有回應（`didBecomeUnresponsive`，之後怎麼處理沒有讀到）。

8. **第 2a 段的兩題**（2026-12-17，2a 開始前，分開列出，使用者先問了第 1 題 Chromium 怎麼做，再回「都照建議」）：
   1. **預算在 local root 之間：看得到的先拿，跨 local root 排**：
      - 每個 local root 排 tile 的時候，看得到的最多用到「預算 − 同一個 process 別的 local root 看得到的」，預先畫的最多用到「預算 − 別的 local root 全部的」。看得到的變多、擠到別人預先畫的時，那些 local root 下一次排的時候讓出來。
      - 帳在 compositor thread 上（`CompositorRunner`），交給一個 local root 做事之前告訴它上限、做完讀回它用了多少：不用 `Rc`、`RefCell`，也不用鎖。
      - 理由：哪個 local root 先排，結果都一樣；一個 local root 預先畫的擠不掉另一個看得到的。讓出要等對方下一次排，中間最多到預算的 2 倍（看得到的合計、預先畫的合計各不超過一份），第 5 條 Viz 的 2 倍接得住。
      - 不選的：**先到先拿**：最簡單，但先排的 local root 預先畫的可以把後排的看得到的擠成背景色，結果看 `BeginFrame` 的先後。**平均分**：大的主 frame 和小的 iframe 拿一樣多，用不完的別人拿不到。
      - 對照（讀原始碼）：Chromium 不分，每個 compositor 一整份：`GetGpuMemoryPolicy`（`third_party/blink/renderer/platform/widget/compositing/layer_tree_settings.cc`）不看 `is_for_embedded_frame`。一個 compositor 裡，看得到的（`TilePriority::NOW`）對硬上限、其他的對軟上限（桌面預設兩個一樣），超過時從優先順序最低的放（`cc/tiles/tile_manager.cc` 的 `AssignGpuMemoryToTiles`）。A 是把這條規則的範圍放大到整個 process。Firefox 的 content process 不 raster tile（送 display list，WebRender 在 GPU process 畫）；WebKit 沒有預算，照 layer 的範圍畫。
   2. **藏起來的 local root 放掉它的 tile**：上限是 0。切回來時先 raster 看得到的才畫，頓一下、不是空白，這一段量多久。不和別人共用 process 的分頁藏起來時，一樣放掉 GPU 記憶體。
      - 不選的：**留著，排在所有人後面**：切回來不用重新 raster；但藏起來的 local root 沒有 `BeginFrame`、自己不會排，要多一條從外面叫它放掉的路和它的測試。
      - 對照（讀原始碼）：Chromium 看不到時上限是 0、不留任何 tile（`cc/trees/layer_tree_host_impl.cc` 的 `UpdateTileManagerMemoryPolicy`）。WebKit 把一段時間沒顯示的 buffer 標成 volatile，系統可以收回（`RemoteLayerBackingStoreCollection.mm`）。

9. **第 2b 段的三題**（2026-12-17，2b 開始前，一起列出，使用者回「都照建議」；第 3 題是開始前讀程式時找到的）：
   1. **超過 process 的上限在 Viz 查**：用 2a 照 process 記的帳。超過時 Viz 經過 Browser 給每個 sink 的 callback 回報，Browser 照 IO thread 查到壞訊息的那條路結束 renderer。
      - 理由：帳只有一本，在記憶體配置的地方；Viz 本來就要記合計。
      - 不選的：**在 IO thread 查**：壞訊息都在一個地方查，但 IO thread 要另記一本帳（建立加、刪掉減，sink 被收回時減掉它的），兩本要一直一致，Viz 照 process 記的帳只剩 log 用。
      - 對照（讀原始碼）：三家都在 GPU process 查，再請能結束 renderer 的一方動手。Chromium 建 shared image 失敗（參數不對也一樣）時停掉那個 client 的整條 channel（`gpu/ipc/service/shared_image_stub.cc` 的 `OnError` → `GpuChannel::Stop`）；WebKit 的 `MESSAGE_CHECK` 不過時，GPU process 請 UI process 結束那個 web process（`GPUProcess::terminateWebProcess`）；Firefox 的 `WebRenderBridgeParent::RecvUpdateResources` 收到壞的 resource 資料時 `IPC_FAIL`。
   2. **context lost 一個 process 送一次，等它在 Viz 的 image 歸零才能再送**：renderer 處理 context lost 時刪掉全部的 image，Viz 那邊歸零。中間的拒絕不再送。
      - 理由：renderer 收到之前，同一個畫面剩下的 tile 還在路上，每一張都會被拒絕；不合併的話，renderer 丟掉、重畫好幾次。不用改協定。被攻破、不刪 image 的 renderer 不會再收到，但照樣被拒絕。
      - 不選的：**每批訊息送一次**：renderer 處理第一次之前可能收到好幾次，白畫好幾輪。**context lost 和 `CreateSharedImage` 帶代號，Viz 不收舊的**：最精確，但要改協定。
      - 對照（讀原始碼）：Chromium 第一次失敗就停掉整條 channel，之後的訊息都不處理，等 renderer 建新的連線；「歸零才再送」近似它。Firefox、WebKit 沒有對應的合併。
      - 代價（記進 `docs/limitations.md`）：合計一直是滿的時（實際上多半是獨立顯示卡的記憶體不夠），renderer 每重畫一次就被拒絕一次。Chromium 的 GPU process 在 context lost 第五次、或和上一次隔不到五秒時重開自己（不論原因，`gpu/ipc/service/gpu_channel_manager.cc` 的 `OnContextLost`；2b 做時讀到，原本寫成「記憶體不夠失去 5 次」）；machopo 的 Viz 在 Browser 裡，沒有對應的做法。
   3. **renderer 也算 image 的張數**：2a 的共用帳加上張數，`assign_tile_memory` 和算位元組一樣，到上限就不再放（一塊 tile 一張，單色的不算）。renderer 的上限是 Viz 的一半（32,768），和位元組一樣留兩倍的餘地，第 5 條的「守規矩的 renderer 碰不到」才成立，超過仍是壞訊息。
      - 理由：compositor 只限制一個畫面的 quad 數（`MAX_QUADS`，262,144），不限 layer 和 tile 的數目：很多小的、不是單色的合成 layer，位元組遠低於預算，張數也會超過 65,536。
      - 不選的：**張數超過時不當壞訊息（context lost 或只拒絕那一張）**：簡單，但這種頁面一直重畫或少了 tile。
      - 對照（讀原始碼）：Chromium 的 cc 照位元組和張數一起算（`cc/tiles/tile_manager.cc` 的 `MemoryUsage::Exceeds` 兩個都查，張數的上限預設是 `kDefaultNumResourcesLimit`，10,000,000）；WebKit 每個 web process 的 canvas 張數有上限（加速的 5,000、全部 50,000，`RemoteSharedResourceCache.cpp`），超過時建不出來或改用不加速的，不結束 process。

10. **第 2c 段的兩題**（2026-12-17，2c 開始前，一起列出，使用者回「都照建議」）：照現在的上限，`CompositorFrame` 的最壞長度約 93 MB（quad 27 MB、shared quad state 58 MB、render pass 5 MB、resource 2 MB），一則訊息最多 134 MB，現有的上限都不用動。
    1. **一個 frame 最多 65,536 個 resource**（`MAX_RESOURCES`，和一個 process 在 Viz 最多的 shared image 張數一樣）：超過的 frame 一定有 resource 畫不出東西；守規矩的 compositor 一塊 tile 一個，最多 32,768，編譯期檢查。
       - 不選的：**`MAX_QUADS`（262,144）**：沒有 quad 畫的 resource 沒用，但比較鬆（8 MB）。**不限**：最壞長度算不出來，違反規則 1。
       - 對照（讀原始碼）：三家都不限個數，只限一則訊息的長度。Chromium 讀 frame 時只查結構（`services/viz/public/cpp/compositing/compositor_frame_mojom_traits.cc`、`compositor_render_pass_mojom_traits.cc`：有 pass、root 的輸出不空、quad 有 shared quad state；shared quad state 跟著它的第一個 quad 序列化），mojo 那一層的上限這次沒找到現在的數字（舊的 `Configuration::max_message_num_bytes` 已經不在）；Firefox 的 display list 是一塊 `ByteBuf`，IPC 一則最多 256 MiB（`ipc/chromium/src/chrome/common/ipc_channel.h` 的 `kMaximumMessageSize`）；WebKit 超過 4 KiB 的放進共用記憶體（`Source/WebKit/Platform/IPC/unix/ConnectionUnix.cpp`），沒找到總長度的上限，解 vector 時只防不可信的長度一次配太多（`ArgumentCoders.h`）。
    2. **手寫 `impl MaxWireLen`，欄位照舊是 `Vec`**：frame、render pass、metadata、hit test 的清單四個型別各寫一個，上限是 `CompositorFrameSinkMsg::check` 查的個數乘上各自的大小；一個測試把每個個數都放到上限，`check` 過、編碼後不超過算出來的；四個登記在 `sanity.py` 的 `PROTOCOL_MANUAL_MAX_WIRE_LEN`。
       - 理由：個數照舊只在 `check` 一處查，壞訊息的原因照舊；改動只在 `protocol`。和 Chromium 一樣讀的時候查，不靠型別。
       - 不選的：**上限各自獨立的清單換成 `BoundedVec`**（filter、backdrop filter、activation 的相依、hit test 的區域），只有彼此牽連的手寫：型別擋得多、手寫的只要兩個，但建 frame 的地方要改約 150 處（大多是測試），這幾項變成解碼失敗，壞訊息的原因比現在籠統。

11. **第 2d 段的兩件**（2026-12-17，2d 開始前，分開列出，使用者先回第 2 件「A」，再回第 1 件「可以」）：
    1. **和第 0 段比 canvas 的 CPU**：`bench.py ipc --against 34f7378a`（`../machopo-against` 切到第 0 段的 commit、另外 build），兩個版本輪流跑。兩個版本的 `third_party.toml`、toolchain、`Cargo.lock` 一樣。
    2. **切回分頁要等多久（第 8 條第 2 題）用一次性的腳本量**：借 `bench.py raster` 的 pipe 和 log，在 headless 載入它的三個頁面，開一個空白分頁讓原來的藏起來，再切回去，從 `Target.activateTarget` 量到 Viz 畫出這個分頁新的第一個畫面；現在的版本和 `34f7378a`（藏起來不放掉 tile）各量。腳本不留，量法和數字寫在 `progress.md`。
       - 理由：第 8 條只要量出這個數字；量法和 Chromium、Firefox 自己的一樣：Chromium 的 `Browser.Tabs.TotalSwitchDuration3` 從切換開始到第一個畫面呈現，另有沒存著畫面的變體（`third_party/blink/common/page/content_to_visible_time_reporter.cc` 的 `NoSavedFrames_Loaded`）；Firefox 的 `tabSwitchComposite` 到新分頁的 layer 第一次合成（`browser/components/tabbrowser/AsyncTabSwitcher.sys.mjs`）。WebKit 的沒有查。
       - 不選的：**加進 `bench.py raster` 成為固定的一段**：之後能重量，但要多寫工具的測試、維護它。不量 Chrome：要先確認 headless 的 Chrome 在 `Target.activateTarget` 時會不會把背景的分頁藏起來。

## 待決定

沒有。

## 之後的可能

- **raster 畫 canvas 的三處改進**（第 1 條量到的）：快照第一次用時不再整張複製（`raster/src/vello_backend.rs` 的 `decoded`）、1:1 對齊的圖直接複製不取樣、Viz 上傳時重複用 staging buffer。對所有的圖和 tile 都有用。
- **canvas 只重畫變了的範圍**：canvas 記下畫過的範圍，只讓那幾塊 tile 失效。canvas 畫進 tile 之後，這比當 layer 時容易。
- **canvas 自己一個 picture layer**：不和別的內容共用 tile。
- **在 GPU 上畫的 canvas**：Chromium、Firefox 和 WebKit（加速時）都是。像素不跨 process，要一個 GPU 那一側的 canvas。
- **tile 只重畫變了的範圍**：Chromium 的 partial raster，tile 重複用、不每次建新的。

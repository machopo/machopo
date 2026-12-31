# RFC 0284 的細節：`mask` 和混色

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

Chromium 的說法都是 2026-12-30 從它的 `main`（`74e0e48f`）讀的原始碼，沒有在真的瀏覽器上跑過；標【照記憶】的沒有查。

## 做之前的 WPT

2026-12-30，macOS（Apple M4），`ec867d50d`，release build：`test.py wpt --all --profile release` 跑下面的目錄。「整份過」是檔案裡的每一項都過。

| 目錄 | 整份過的檔案 | 其中的 subtest |
| --- | --- | --- |
| `css-masking/mask-image/` | 18／118 | — |
| `css-masking/parsing/`（含 `clip-path`） | 15／28 | 213／474 |
| `css-masking/animations/`（含 `clip-path`、`mask-border`） | 5／21 | 1965／5609 |
| `css-masking/mask-svg-content/`（G2） | 2／12 | — |
| `css-masking/hit-test/` | 5／5 | 5／5 |
| `compositing/mix-blend-mode/` | 4／48 | 0／18 |
| `compositing/parsing/` | 5／10 | 11／86 |
| `compositing/background-blending/` | 1／3 | — |
| `compositing/isolation/` | 2／2 | 42／42 |
| `compositing/svg/` | 1／2 | — |
| `compositing/` 這一層 | 5／16 | 10／21 |
| 合計 | 63／265 | |

- 過的 reftest 有一些只是剛好：測試頁和參考頁都沒有遮罩，看起來就一樣。
- `compositing/` 這一層沒過的，有 7 個是根元素的背景（`root-element-opacity.html`、`root-element-filter.html`、`root-element-background-image-transparency-001.html` 到 `-004.html`、`root-element-background-margin-opacity.html`），也就是「混色和頁面的底」那一段。
- `opacity-and-transform-animation-crash.html` 逾時：它呼叫 `document.execCommand`，machopo 沒有。
- 做完之後預計還是不過的：`mask-svg-content/`、`mask-image-url-local-mask.html` 和 `mask-image-url-remote-mask.html`（G2）、`mask-border-*`（不做）、`mask-image-ib-split*.html` 和 `mask-image-inline-sliced-1.html`（C6）。

## 誰畫：三種做法

| | A. 看內容在不在同一層 | B. 一律交給 compositor | C. 一律畫進 tile |
| --- | --- | --- | --- |
| 頁面有 200 個圖示 | layer 不變；碰到的 tile 各多幾個 GPU 的命令（下一節） | 多約 600 個 layer、200 個 render pass（一個 frame 最多 1024 個） | 同 A |
| 捲動區塊的淡出 | 捲動照舊在 compositor，遮罩不動、不重畫 | 同 A | 捲動容器不能是 layer，每捲一次 main thread 重畫 |
| 影片、WebGL 的 canvas、別的 process 的 iframe | 對 | 對 | 做不到：它們不在 tile 裡 |
| 混色要混到的底在別的 layer | 對 | 對 | 要把前面的全部併成一個 layer |
| 要維護的畫法 | 兩套 | 一套 | 一套 |
| 主要動到 | `paint`、`raster`、`compositor`、`viz`、`protocol` | `paint`、`compositor`、`viz`、`protocol` | `paint` |
| 誰這樣做 | Chromium；machopo 的 `opacity`、`filter` | machopo 的 `backdrop-filter` | — |

200 個圖示的數字是照每個遮罩多三個 layer、一個 pass 推的，沒有量。

`clip-path` 是第四種：raster 用 `ClipPath` 直接裁，不用暫存的圖；只有 clip 的軸和外面不同、或跨 layer 時才用 mask layer。遮罩有半透明的地方，不能當成 clip。

## 用 GPU 畫 tile 時的遮罩

2026-12-31，macOS（Apple M4），release build：一個暫時的測試（沒有留在 repo）用 `raster` 的 `TileRecorder` 和 fork 的 `Player` 畫一個 2048×512 的 tile，和 CPU 畫的比。圖示是 16×16 CSS px、四條橫線，scale 是 2；時間是 12 次裡最短的。「GPU」包括執行命令、送出和等它畫完。

| 內容 | 命令 | 資料 | renderer 記錄 | GPU | 一批 8 個 tile，GPU | CPU 畫 |
| --- | --- | --- | --- | --- | --- | --- |
| 400 個圖示，沒有遮罩 | 2 | 38 KB | 0.11 ms | 0.66 ms | 1.2 ms | 0.38 ms |
| 1 個遮罩 | 7 | 2 KB | 0.00 ms | 1.32 ms | 3.6 ms | 0.14 ms |
| 200 個遮罩 | 7 | 309 KB | 0.30 ms | 1.17 ms | 4.3 ms | 0.77 ms |
| 400 個遮罩 | 13 | 618 KB | 0.59 ms | 1.80 ms | 7.5 ms（7 個） | 1.40 ms |
| 整個 tile 一個漸層的遮罩 | 7 | 57 KB | 0.13 ms | 1.12 ms | 4.3 ms | 1.65 ms |
| 50 個，兩層遮罩、上面那層用亮度 | 13 | 261 KB | 0.21 ms | 1.49 ms | 7.2 ms | 0.61 ms |
| 200 個，同上 | 73 | 1.0 MB | 0.89 ms | 5.62 ms | 25.9 ms（5 個） | 2.05 ms |
| 400 個，同上 | 133 | 2.1 MB | 1.81 ms | 10.1 ms | 28.6 ms（3 個） | 3.93 ms |

- 顏色最多差 1（有亮度或漸層的），其他的一樣。沒有一個 tile 退回 CPU。
- 命令的上限是一批 16,384 個，資料超過 4 MB 就換下一批，都離得很遠。
- 內容和遮罩併成一張圖（先畫遮罩，再用 `SrcATop` 疊上顏色）只快一點點：400 個時 1.54 ms。不值得多一條只適用於單色的路。
- **會清掉東西的模式**（`Clear`、`Src`、`SrcIn`、`DstIn`、`SrcOut`、`DstATop`）直接拿來畫一筆時，那個 tile 退回 CPU（`draws_destructively`）；包成 `SaveLayer` 就可以。
- 27 種模式各對著 tile 的白底畫一次，直接畫和包成一層都是：兩邊都沒有混到白底，畫出來就是自己的顏色。

## 混色要交給 compositor 的條件

照 `DecompositeEffect`。混色的元素 E 在一組 G 裡（G 是離它最近的、自成一組的 effect）：

1. E 裡面的東西跨 layer，或有影片這類不在 tile 裡的：交出去（和 `opacity` 一樣）。
2. G 裡畫在 E 前面的東西，不是全部都在 E 的那個 layer：交出去。
3. 前面什麼都沒有：不用交，混不到東西就等於沒有混。

交出去時 G 也一起交（`handed_effects` 本來就會把外面的都標上）。遮罩不看底，只要第 1 條。

根元素那一組的情形：`<body>` 裡有一個捲動容器，後面一個 `mix-blend-mode` 的標題。標題的底跨了 layer，所以標題和根元素那一組都交給 compositor，整頁先畫進根元素的 render surface，再疊到白底上。沒有捲動容器時全部在同一個 tile 的場景裡，不多開暫存的圖。

**做的時候多出來的**（第 4 段）：

- **第 2 條的「前面的東西」看兩件事**：那一組第一個 chunk 在別的 layer，或那一組裡已經有別的 effect 要交出去。後者會把 layer 在它的邊界切開，前面的東西就不在同一個 layer 了。chunk 照畫的順序走一次就夠，不用再回頭。
- **那一組（G）一定要有 render surface**，叫 `BackdropScope`（cc 的 `kBackdropScope`）。Backdrop Root 要的是同一件事，所以共用，原本叫 `BackdropRoot`。
- **合成的 effect 夾在中間時**：E 外面有圓角、轉過的裁切或 `clip-path` 時，`composited_effects` 在 G 和 E 之間合成 render surface。混色留在 E 上的話，E 在那個 render surface 裡是唯一的東西，什麼都混不到。所以在最外面多加一個 `Mixed(E)` 帶著模式，E 自己照 `SrcOver`。Blink 是把模式放在合成的最外面那一個上；這裡另外加一個，因為合成的 effect 可能是好幾個元素共用的。
- **整頁那一組在 `LayoutView` 上**，不在根元素上：top layer 的盒子（`<dialog>`、`::backdrop`）是根元素的兄弟，也要混得到頁面。它只給 compositor 用（`isolated` 是假的），畫進 tile 時不多開暫存的圖。
- **直接在 root 的 pass 裡的照 `SrcOver`**：底下只有視窗的白色，規範說混不到；Viz 也不收。

## render surface 的面積

Viz 給每個 client 一個上限：root 以外的 pass 加起來最多是 root 的 8 倍面積，超過的不畫，照順序，後面的先丟。第 4 段之前很少碰到，碰到了也只少一塊。現在頁面自己那一組是最後一個 pass，丟掉它就是**整頁變白**：16 種模式各一個捲動容器的測試頁（33 個 render surface）就這樣。

兩件事一起改：

- **render surface 只到畫得到的地方那麼大**。原本照 layer 的 tile 算，layer 的範圍對齊到 256 的格子，80×80 的盒子要 512×256 的 pass。改成和 display list 的範圍取交集。
- **compositor 自己守住上限**（`PassBudget::area`）：先照平常畫一次、把面積加起來；沒有超過就是它，幾乎每一頁都是。超過時重畫一次，從後面的元素開始，放不下的畫進外面的 pass：看得到，但沒有效果。畫裡面的東西之前先替外面那一個留一個視窗的面積，所以放棄的是裡面的小的，不是整頁。數目超過 1,024 個時本來就這樣做。

Chromium 沒有這個上限，它的 GPU process 用完記憶體時結束再開。

## Viz 的算式

規範（compositing-1 的 5.8.1 和 10）的混色和疊合合在一起：

```text
Cs' = (1 - αb)·Cs + αb·B(Cb, Cs)      先和底混
co  = αs·Cs' + αb·Cb·(1 - αs)         再照 src-over 疊
```

`Cs`、`Cb` 是沒有乘 alpha 的顏色，`B` 是那一種模式的函式。第二行就是平常的 src-over，所以 shader 只要輸出 `αs·Cs'` 和 `αs`，用現有的 `PREMULTIPLIED_ALPHA_BLENDING` 就好，不必另外的 pipeline 狀態。`opacity`、抗鋸齒的邊只改 `αs`，自然是對的。

`plus-lighter` 不是混色，是另一種疊合：兩邊乘過 alpha 的顏色相加、夾在 1 以內。GPU 固定的 `One, One` 就是它，8-bit 的 texture 會自己夾。`screen` 的 `S + D − S·D` 對乘過 alpha 的顏色也成立，用 `One, OneMinusSrc`。

底的複製：`backdrop-filter` 現在做的是「結束 pass、複製、再開 pass」。混色照用，範圍是那個 quad 在畫面上看得到的地方。底有轉過或縮放時，shader 照 quad 在目標裡的像素位置讀底，不用管 transform。複製的 texture 一畫完就還回去，同一個 frame 裡一樣大的下一個接著用，所以很多個小元素不會多出很多張。

一個 frame 畫壞一塊時（damage），混色不移動像素，不用像 `backdrop-filter` 那樣把範圍放大。

### 複製底要多少時間

2026-12-31，macOS（Apple M4），`ci` profile：一個暫時的測試（沒有留在 repo）用 `WgpuRenderer` 畫 2560×1664 的一頁（40 塊單色的 tile，上面是混色的元素），每種 200 個 frame，等 GPU 做完，取中位數。混色的元素用 `backdrop-filter: invert` 代替，走的是同一段「結束 pass、複製、再開 pass」。

| 混色的元素 | 沒有根元素那一組 | 有那一組，不複製 | 有那一組，也複製 |
| --- | --- | --- | --- |
| 頂列，2560×160 | 0.68 ms | 1.17 ms | 1.13 ms |
| 半個視窗，1280×832 | 0.74 ms | 1.19 ms | 1.27 ms |
| 整個視窗 | 0.99 ms | 1.25 ms | 2.03 ms |
| 8 個 300×200 | 1.09 ms | 1.43 ms | 2.77 ms |

- 一個元素時，除了和視窗一樣大的，看不出差別。
- 很多個時每個約多 0.17 ms，因為每一個都要結束 pass 再開一次。前後相連、沒有疊到的可以共用一次複製，真的碰到再做。

## 遮罩的 property

| property | 值 | 和背景的差別 |
| --- | --- | --- |
| `mask-image` | `none`、`<image>`、`url()` | 走 CORS；`url(#id)` 見 README |
| `mask-position`、`mask-size`、`mask-repeat` | 同背景 | `-webkit-mask-position-x`、`-y` 是它的 longhand，照 Chrome |
| `mask-origin` | `border-box`（initial）、`padding-box`、`content-box`、`fill-box`、`stroke-box`、`view-box` | 後三個在 HTML 的盒子上分別等於 `content-box`、`border-box`、`border-box`（css-masking-1） |
| `mask-clip` | 同上，加 `no-clip` | |
| `mask-composite` | `add`（initial）、`subtract`、`intersect`、`exclude` | 新的；最底下那一層的不算 |
| `mask-mode` | `match-source`（initial）、`alpha`、`luminance` | 新的；一般的圖 `match-source` 就是 `alpha` |
| `mask` | 上面全部 | 寫一個盒子時同時是 origin 和 clip |

`-webkit-mask`、`-webkit-mask-image`、`-webkit-mask-size`、`-webkit-mask-repeat`、`-webkit-mask-origin`、`-webkit-mask-clip`、`-webkit-mask-composite`、`-webkit-mask-position` 都是別名。只有兩個收的值不同：

- `-webkit-mask-origin`、`-webkit-mask-clip` 另外收 `border`、`padding`、`content`，`-webkit-mask-clip` 還收 `text`（`ConsumePrefixedBackgroundBox`）。`text` 和漸層字的遮罩是同一種，可以共用。
- `-webkit-mask-composite` 收的是另一組：`clear`、`copy`、`source-over`、`source-in`、`source-out`、`source-atop`、`destination-*`、`xor`、`plus-lighter`（`ConsumePrefixedMaskComposite`）。

可以插值的：`mask-position`、`mask-size`（清單照背景的規則）；其他的一格一格換。

## 遮罩的圖還沒到

Chromium 的 `UpdateEffect`：有任何一張遮罩的圖還在下載，那個元素的 effect 的 opacity 就是 0；全部到了或失敗了才畫，失敗的當成全透明。machopo 的 `StyleImage` 本來就分「還在下載」和「失敗」，圖到了會讓用它的元素重畫（`StyleImages::settle`）；這裡還要讓 pre-paint 重走那個元素，因為 effect 變了。

## 要跟著改的地方

- **stacking context**：`ComputedStyle::is_stacking_context` 加上兩個；`forces_flat_transform_style` 也是（註解已經寫著等它們）。
- **Backdrop Root**：pre-paint 的 `is_backdrop_root`。
- **`IntersectionObserver` v2**：`Mapper::distorted` 加上混色和遮罩。
- **cull rect**：遮罩和混色都不移動像素，不用改。
- **ink**：遮罩只會讓元素畫得更少，不用改；`mask-clip: no-clip` 也不會畫到盒子原本畫得到的範圍外面。
- **每個 tile 是不是單一顏色的判斷**（`color_if_solid_in_rect`）：不用改，遇到 `SaveLayer` 本來就說不是。
- **display list 找 tile 要畫的 op**（`cover_state_ops`）：會清掉東西的 `SaveLayer` 當成哪裡都畫得到，知道範圍的照範圍（README 的「Effect node」）。一般的混色不會清掉東西，只到內容畫得到的地方（`BlendMode::is_destructive`）；不分開的話，頁面有幾百個混色的元素時每個 tile 都要全部跑一次。
- **沿用上次畫的 stacking context**：遮罩是元素自己的 item，照 item 的規則；自成一組的旗標變了時，effect node 變了，pre-paint 的比對會發現。

## 參考資料

- 規範：css-masking-1（`https://drafts.csswg.org/css-masking-1/`）、compositing-1（`https://drafts.csswg.org/compositing-1/`）。
- Blink：`paint_property_tree_builder.cc`（`UpdateEffect`、`NeedsEffect`）、`css_mask_painter.cc`、`box_painter_base.cc`（`PaintFillLayer`、`PaintMaskImages`）、`view_painter.cc`（`PaintRootGroup`、`PaintRootElementGroup`）、`paint_layer.cc`（`HasNonIsolatedDescendantWithBlendMode`）、`paint_artifact_compositor.cc`（`DecompositeEffect`）、`property_tree_manager.cc`（`RenderSurfaceReasonForEffect`）、`element_style_resources.cc`（`LoadMaskSource`）、`css_parsing_utils.cc`。
- cc 和 viz：`effect_node.h`、`skia_renderer.cc`。

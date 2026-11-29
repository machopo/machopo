# RFC 0137：compositor 和 Viz 的 2D 矩陣

- 開始日期：2026-11-29
- 狀態：🚧 已排程：2026-11-29
- 進度和驗收：`progress.md`
- 細節：`details.md`

## 摘要

讓 compositor 的 layer 和 Viz 的 quad 帶任意的 2D 仿射矩陣（cc 的 `TransformNode` 的矩陣、Viz 的 `SharedQuadState::quad_to_target_transform`），被縮放、旋轉、skew 的捲動容器和 `<canvas>` 也能成為自己的 layer：捲動時 compositor thread 自己移動、不重新 paint 和 raster，canvas 變了只換它的 texture。這是 [RFC 0135](../0135-oopif-roadmap/README.md) 路線圖的 `G1`（軌道 A 的第一份，和 process 模型無關），之後 `G2` 的多 render pass、`F2` 的 OOPIF 畫面、`I1` 的 hit test 都建在它上面。四個設計選擇見「已決定的事項」。

## 動機

現況（2026-11-29，`main` `9894baba`；完整的盤點在 `details.md` 的「現況」）：compositor 和 Viz 只會平移 layer。

- paint 的 transform property tree 已經是 2D 仿射矩陣（`gfx::Transform`），但 `paint::layerize::can_be_layer` 只讓「到根只有平移」的內容成為 layer，轉給 compositor 時 `renderer` 的 `compositing.rs` 也 `expect` 只有平移。
- compositor 的 `TransformNode` 只有 `offset`（加上捲動和 sticky 的位移），`PropertyTrees::position`、`clip_rect`、`scroll_hit_test`、`frame_attribution` 都把各層的 offset 加起來；layer 的 quad 放在對齊像素的位置，可見範圍、interest rect、damage 和 tile 的 raster 比例（等於裝置比例）都照平移算。
- `protocol::viz::SharedQuadState` 只有 `clip_rect`、`rounded_clip`、`opacity`，quad 都是目標空間裡軸對齊的矩形；`SurfaceAggregator` 嵌子 surface 時只平移它的 quad；`WgpuRenderer` 在 CPU 上算 quad 的四個角、用 scissor 裁切、在目標像素空間算圓角的覆蓋率，tile 用最近點取樣、沒有邊框像素。

所以被縮放或旋轉的捲動容器，每次捲動都重跑 pre-paint 和 paint、再 commit，它所在的整個 layer 重新 raster；`transform` 不只平移的 `<canvas>`，每次畫都把快照畫進頁面的 display list、重新 raster 它碰到的 tile。RFC 0134 的原型也量到：OOPIF 的 surface 在 `scale`、`rotate` 底下無法成為 layer，不能像 canvas 一樣退回父 renderer 的 CPU raster。

**目標**

1. compositor 的 property tree 和 Viz 的 quad 帶 2D 仿射矩陣；Viz 畫得出不軸對齊的 quad，邊緣反鋸齒、tile 之間沒有接縫。
2. 被縮放、旋轉、skew 的捲動容器和 `<canvas>` 成為 layer：畫出來的和畫進 layer 時一樣（reftest），捲動在 compositor thread 上做（滾輪的位移換算到容器自己的方向），canvas 變了只換 texture。
3. compositor thread 上的 hit test（捲動、frame 的歸屬）和 paint 的 hit test（被 compositor 移動的內容）照矩陣算。
4. 矩陣的型別放在 `gfx`，`I1` 的 `HitTestRegion` 照用。

**不在範圍內**

- 多 render pass（render surface）和用到它的效果：群組的 `opacity`、`filter`、`mix-blend-mode`、`clip-path` 的遮罩、兩層以上的圓角、已決定的事項第 2 條表達不出來的 clip（例如轉過、有圓角的捲動容器）（`G2`）。
- 3D 的 transform、`perspective`（machopo 的 `transform` 只有 2D 的函式）。
- 讓 `transform` 本身成為 compositing reason（`will-change`、compositor 上的 `transform` 動畫，RFC 0049），和 transform 變了時不重新 paint。
- OOPIF 的 surface 嵌合（`F2`）；Viz 合成時嵌入的 surface 被轉過（只有 Browser 的 UI 嵌分頁，都是軸對齊的；`F2` 才有轉過的嵌入，那時已經有 `G2`）。
- resize 的同步（`G3`）。

要解決的 `docs/limitations.md` 的限制：

- 「Compositor、layer 和 input」的「被縮放、旋轉，或它和外面有 opacity 的捲動容器不會成為 layer」的縮放、旋轉的部分（opacity 的部分等 `G2`）。
- 「`<canvas>`」的「transform 不只平移（`scale`、`rotate`、skew）……時，每次變了都把快照畫進頁面的 display list」的 transform 的部分。

## 設計概要

做完之後，對網頁的作者：

- `transform: rotate(10deg)` 或 `scale(1.5)` 的捲動容器，捲動起來和沒有 transform 的一樣順：JS 忙的時候照樣捲動，滾輪照容器自己的方向捲（轉了 90 度的容器，滾輪往下捲，它的內容在畫面上往旁邊走，和 Chrome 一樣）。
- 被轉過、縮放的 `<canvas>` 每次畫只換它自己的 texture，不重新 raster 頁面。
- 畫面和沒有 layer 時一樣：放大的 layer 照放大後的解析度 raster（不糊），轉過的邊緣反鋸齒。

對改 machopo 的人：

- compositor 的 `TransformNode` 帶 `gfx::Transform`（到 parent 的空間），`PropertyTrees` 給每個 layer 一個到目標空間的矩陣（cc 的 `ScreenSpaceTransform`），不再只是一個點。
- `SharedQuadState::quad_to_target_transform`：quad 的 `rect` 在 quad 自己的空間，矩陣把它對應到 render pass 的目標空間（Viz 的同名欄位）。
- layer 成不成為 layer 的條件放寬到「transform 隨便、clip 表達得出來」（已決定的事項第 2 條），其他條件（沒有 opacity、至多一個圓角、沒有路徑 clip）照舊，等 `G2`。

## 詳細設計

每一處要改的地方在 `details.md` 的「現況」，這裡寫做法；四個選擇的理由在「已決定的事項」。

### 矩陣

照已決定的事項第 1 條：資料是 2D 仿射的 `gfx::Transform`（`[a, b, c, d, e, f]`，CSS 的 `matrix()`，paint 已經在用），介面照 4×4 設計，之後要做 3D 時改動集中在 `gfx`：

- compositor、`protocol::viz`、Viz 只用 `gfx::Transform` 的方法，不讀寫那 6 個數。
- 方法照意義、用 Chromium 的 `gfx::Transform` 的名字：已有的 `then`、`inverse`、`map_point`、`map_rect`（對應過去取外接矩形）、`as_translation`，補上 `preserves_2d_axis_alignment`（cc 的 `Preserves2dAxisAlignment`）、`scale_components_2d`（cc 的 `MathUtil::ComputeTransform2dScaleComponents`）、`is_invertible`、`project_point`（hit test 用：現在是逆矩陣，3D 時是射線和平面的交點）。
- Viz 的頂點傳齊次座標（`vec4`，現在 w 是 1）：之後要透視時 CPU 算出 w，WGSL 預設就做透視正確的插值。
- canvas、SVG 這些規範上就是 2D 的地方照舊直接用 `Transform([..])`（Blink 的 `AffineTransform`）；之後的 3D 讓 CSS、property tree、compositor、Viz 這條路換成 4×4，它們留在 2D。

### compositor

- **property tree**：`TransformNode` 的 `offset` 換成 `matrix: Transform`（到 parent）。捲動和 sticky 的位移接在節點的矩陣之後（cc 的 scroll translation node 和 sticky 的 translation）：它們的節點只移動（paint 不做又轉又捲的節點），接在前或後一樣；接在之後，只平移的那一串節點照原本的順序一個一個加起來，位置和以前的每個位元都一樣（原本打算接在矩陣之前，第 1b 段改成這樣）。`position` 換成到 document 空間的矩陣 `to_document`（cc 的 `TransformTree::ToScreen`，少了裝置比例），每次用到時沿著節點乘起來，和原本的 `position` 一樣不快取（原本打算快取到捲動的 offsets 變了：每個 layer 一次、深度不大，沒有量到需要）；compositor thread 的 hit test 用它的逆矩陣把點對應回每個空間（第 2a 段）。`renderer` 的 `compositing.rs` 在第 2 段照抄 paint 的矩陣，第 1b 段寫成平移的矩陣、照舊 `expect` 只有平移。
- **layer 的 quad**：picture layer 的每個 tile 的 quad 在 layer 的 content 空間（照 raster 的比例縮放過），`quad_to_target_transform` 是「layer 到目標空間的矩陣 × 裝置比例 ÷ raster 比例（x、y 各一）」減掉 viewport 的捲動（cc 的 `draw_transform`），每個 layer 一個 `SharedQuadState`（cc 一樣）；tile 的 quad 要雙線性取樣（`nearest_neighbor: false`），1:1 時 Viz 取最近點。只有平移時照舊對齊到像素（cc 的 `TransformTree::UpdateSnapping` 只對 2D 平移），矩陣就是那個整數的平移，矩形照舊用加法移動、大小不變（不經過矩陣的外接矩形，那會在浮點數上差一點，scissor 就少一個像素），canvas 的 quad 的大小照舊四捨五入到像素；不只平移時不對齊。
- **可見範圍和 interest rect**：viewport 用逆矩陣對應回 layer 的空間、取外接矩形（cc 的 `MathUtil::ProjectEnclosingClippedRect`），再像現在一樣長大成 interest rect；矩陣不可逆（縮放成 0）的 layer 不畫。
- **damage**：layer 裡變了的範圍用矩陣對應到目標空間、取外接矩形。
- **raster 的比例**（已決定的事項第 4 條）：每個 picture layer 的理想比例是它到目標空間的矩陣（含裝置比例）的 x、y 兩個縮放分量（`scale_components_2d`），大的最多是小的 5 倍，夾在「1 ÷ layer 較短的邊」和 10000 之間，並且「layer 的大小 × 比例」不溢位（cc 的 `GetIdealContentsScale`、`GetPreferredRasterScale`、`MinimumContentsScale`、`MaximumContentsScale`）。理想的比例變了就換一個新的 tiling 重新 raster；`Tiling` 和 `raster` 的 `contents_scale` 從一個 `f32` 改成 x、y 兩個。記憶體照舊交給 tile 的預算和優先序：可見的 tile 大約是螢幕的面積，和比例無關。
- **tile 的邊框**（已決定的事項第 6 條）：每個 picture layer 的 tile 都多 raster 一圈邊框像素，和相鄰的 tile 重疊（cc 的 `PictureLayerTiling::kBorderTexels`、`TilingData`）：256 的 tile 放 254 的內容，quad 的 texture 座標不含邊框，雙線性取樣讀得到鄰居的像素，tile 之間不出現接縫。靠近 tile 邊的 invalidation 讓重疊的 tile 都重新 raster。
- **clip**：照已決定的事項第 2 條，每個 layer 的 clip 鏈裡的每個 clip 在 commit 時照它自己的空間分類：
  1. 矩形，clip 的空間到目標空間保持軸對齊：對應成目標空間的矩形，和其他同類的交起來放進 `clip_rect`，Viz 用 scissor（和 Chromium 一樣；被裁的 layer 怎麼轉都可以，scissor 是逐個像素裁的）。
  2. 矩形，不在目標空間軸對齊、但 clip 的空間和 layer 的空間互相保持軸對齊（轉過的捲動容器的 overflow clip 和它的內容）：對應到 layer 的空間，產生 quad 時裁掉每個 tile 的 quad 的 `rect` 和 texture 座標，捲動時在 compositor thread 上重算；裁過的範圍就是 `quad_layer_rect`，裁出來的邊照已決定的事項第 3 條反鋸齒（Chromium 沒有這一種，它在這裡用 `kClipAxisAlignment` 的 render surface）。
  3. 圓角：只在圓角的空間到目標空間保持軸對齊時，照舊放進 `rounded_clip`（目標空間，和 Chromium 的 shader 的圓角一樣）。
  4. 都不是：paint 不讓它成為 layer（下面的 layerize），照舊畫進外面的 layer，等 `G2`。
- **compositor thread 的 hit test**：`scroll_hit_test` 和 `frame_attribution` 把輸入的點用每個空間的逆矩陣對應回去再比（cc 的 `LayerTreeImpl::FindLayerThatIsHitByPoint` 對應到 layer 的空間）。
- **捲動的位移**：滾輪的位移照舊直接是容器自己的方向的位移，不換算（cc 的 `InputHandler::ScrollSingleNode`：只有觸控這類直接操作畫面的，才用 `ScrollNodeWithViewportSpaceDelta` 把畫面上的位移對應到容器的空間，讓內容跟著手指；滾輪是「捲固定的量」，用 `ScrollNodeWithLocalDelta` 直接套上）。原本寫成換算，第 2 段開始前核對 cc 的程式時改正（2026-11-29）；machopo 沒有觸控的捲動。

### protocol::viz

- `SharedQuadState` 加 `quad_to_target_transform: Transform`（預設 identity）和 `quad_layer_rect`（layer 在 quad 的空間裡的範圍，已決定的事項第 3 條；cc 的一定有，這裡是 `Option`，`None` 是沒有邊是 layer 的外邊，不反鋸齒：Browser 的 UI 的 quad、第 1b 段之前 compositor 送的），`DrawQuad::rect` 改成在 quad 的空間；`clip_rect`、`rounded_clip` 照舊在目標空間。
- `CompositorFrame::check`（renderer 送來的 frame 的檢查）不檢查矩陣：不是有限的數、不可逆的矩陣的 quad 不算錯，Viz 不畫它（cc 一樣跳過不可逆的）。原本打算把不是有限的數的矩陣當成壞訊息，但 `check` 本來就不檢查座標（NaN 和無限大畫不出東西，wgpu 也收），矩陣照同樣的規則；當成壞訊息的話，數值上的邊角情況會讓 Browser 結束那個 renderer（2026-11-29，第 1a 段）。renderer 的 frame 照舊不嵌 surface。

### Viz

- **`SurfaceAggregator`**：嵌子 surface 時，子 surface 的 quad 的矩陣接在嵌入的 quad 的矩陣和它的位置之後，quad 的 `rect` 留在自己的空間；`clip_rect` 用同一個矩陣對應成矩形（保持軸對齊時精確）。Browser 的 UI 只把分頁平移到它的位置；縮放或轉過的嵌入不在範圍內（見「不在範圍內」）：clip 是對應過去的外接矩形，子 surface 自己的圓角 clip 不跟著（只留嵌入它的 quad 的），記一筆 debug 的 log。原本打算在 debug build 斷言，改成這樣是因為 Viz 照 Browser 的規則能不 panic 就不 panic（嵌入的矩陣雖然是 Browser 自己的 UI 給的，範圍外的情況也只該畫得不完全，不該結束 Browser）（2026-11-29，第 1a 段）。
- **`WgpuRenderer`**：
  - quad 的四個角在 CPU 上照 `quad_to_target_transform` 對應到目標像素再換成 NDC（現在就在 CPU 上算角，只是多乘矩陣），頂點的位置是齊次座標（已決定的事項第 1 條）。
  - 取樣逐個 quad 決定（已決定的事項第 6 條）：tile 的 quad 只有整數平移、又和來源一樣大、角落在整數像素上時用最近點（像素和現在一樣），其他的用雙線性（`linear_bind_group`，canvas 已經在用）；標了 `nearest_neighbor` 的照舊最近點。
  - 非軸對齊的邊的反鋸齒（已決定的事項第 3 條）：quad 的邊和 `quad_layer_rect` 的邊重合時才開那個邊（cc 的 `DrawQuad::IsLeftEdge` 這類判斷，tile 之間的邊不開）；CPU 把要反鋸齒的邊往外推半個像素，每個頂點帶它到四個邊的目標像素距離（`@interpolate(linear)`），fragment shader 取 `clamp(距離 + 0.5, 0, 1)` 的最小值當覆蓋率。只有平移又對齊像素的 quad 不開。
  - `clip_rect` 照舊是 scissor；`rounded_clip` 照舊在目標空間算覆蓋率（只放在目標空間軸對齊的圓角）。Viz 不知道第 2 種 clip：compositor 送來的 quad 已經裁過。

### paint

- **layerize**：`can_be_layer` 不再要求只有平移，改成「空間沒被壓扁（矩陣可逆），clip 鏈裡每個 clip 都是上面 compositor 的 clip 的第 1 到 3 種」（已決定的事項第 2 條）；沒有 opacity、至多一個圓角、沒有路徑 clip 照舊。canvas、sticky 盒子的條件跟著同一個判斷。paint 和 compositor 用同一個算法判斷「clip 和 layer 互相軸對齊」：從 layer 的節點往上乘到 clip 的節點（paint 的 `PropertyTrees::to_ancestor`、compositor 的 `to_ancestor`，cc 的 `CombineTransformsBetween`），不取逆矩陣，保持軸對齊的乘起來是精確的 0；clip 的空間不在 layer 之上時不算（原本打算用「layer 的逆矩陣乘 clip 的」，第 2b 段改成這樣：逆矩陣的浮點誤差讓同一個方向的 clip 也可能不是精確的 0，兩邊的判斷就可能不同，compositor 的 debug build 會停下來）。`painted_rect`（layer 的大小）在轉過、縮放的空間（sticky 盒子在轉過的容器裡）也照往上乘的矩陣算；只平移的照舊。
- **滾輪找容器的範圍**：`ScrollNode::picked_box`，容器的 border box 和它的 overflow clip 的聯集，compositor 的 `ScrollTreeNode::border_box` 和 paint 的 region 都用它（第 2b 段加的：overflow clip 是 padding box 的每一邊取整數，可能超出 border box 半個 CSS px，放大十倍就是 5 px；main thread 的 hit test 在那裡點到內容、捲這個容器，compositor 只照 border box 就找不到它。以前放大的容器不成為 layer，region 把它交給 main thread，所以沒碰到）。
- **hit test**：`hit_test.rs` 的 hit test region 和 frame 歸屬的 rect 用矩陣對應到移動它的空間（已決定的事項第 8 條）：移動它的空間只平移時照舊在 root 的空間算好、移過去（結果和以前的一樣，原點是不是整數都照舊）；轉過、縮放時從 rect 自己的空間往上乘到移動它的空間（不用逆矩陣，和它同方向的內容對應過去剛好是矩形），對不齊時取外接矩形，歸屬的 rect 標成 `masked`；已經在 root 的空間的（sticky 盒子可能蓋到容器的那些）用逆矩陣對應過去、取外接矩形。不再 `expect` 只有平移。

### 測試

- **單元測試**：`gfx` 的矩陣（保持軸對齊、縮放分量、外接矩形）；`compositor` 的 property tree（轉過、縮放的節點的 `to_target`、可見範圍、damage、raster 比例、hit test、滾輪位移的換算、clip 的分類）；`protocol::viz` 的 `check`（不是有限的數的矩陣是壞訊息）；`viz` 的 aggregator（矩陣接起來、軸對齊的嵌入的 clip）。
- **像素測試**：`viz` 的 `WgpuRenderer`（offscreen）畫轉過的 quad：位置、雙線性取樣下 tile 之間沒有接縫、反鋸齒的邊、裁掉的 quad 和 scissor。
- **reftest**（`tests/reftests/`）：轉過、縮放的捲動容器（捲動前後）和 canvas 畫成 layer 時，和同樣的內容直接畫出來的參考頁一樣（不能捲動、內容照捲過的位置擺好的容器；canvas 換成同樣內容的圖片）；先找 WPT 的 `css/css-transforms/`、`css/cssom-view/` 有沒有涵蓋，有的話加進 `tests/wpt/include.txt`。
- **端對端**：`browser` 或 `shell` 照 `scrolling_goes_on_while_script_keeps_the_main_thread_busy` 的做法，script 讓 main thread 忙的時候，轉過的捲動容器照樣捲；滾輪捲轉了 90 度的容器，捲的是它自己的方向（和 main thread 捲的一樣）。
- **mutation test**：每一段的新行為。
- **效能**：`bench.py raster` 和 `base::census` 看縮放的 layer 照比例 raster 的成本和 tile 的記憶體；main thread 上的 `transform: scale()` 動畫套在成為 layer 的捲動容器上時，每個 frame 重新 raster 的量（已決定的事項第 9 條，第 2b 段量的）。

### 分階段

1. **compositor 和 Viz 會畫帶矩陣的 quad**。paint 照舊只送平移的 layer，所以畫面不變；分成兩小段（已決定的事項第 5 條）：
   - 1a：`gfx` 的方法、`protocol::viz` 的 `quad_to_target_transform`、`quad_layer_rect` 和檢查、aggregator 接起矩陣、`WgpuRenderer`（齊次座標的頂點、照矩陣算角、取樣、反鋸齒）。compositor 一律送 identity；用 `gfx`、`protocol`、aggregator 的單元測試和 `WgpuRenderer` 的 offscreen 像素測試守著。
   - 1b：compositor 的 property tree 和 quad（矩陣、`to_target`、可見範圍、interest rect、damage、二維的 raster 比例和 `raster` 的參數、tile 的邊框、clip 的分類和裁 quad）；用 compositor 的單元測試守著。
2. **轉過、縮放的捲動容器和 canvas 成為 layer**，分成兩小段（已決定的事項第 7 條）：
   - 2a：輸入。compositor thread 的 `scroll_hit_test` 和 `frame_attribution` 把點用逆矩陣對應回每個空間再比，clip 一個一個比；paint 的 hit test region 和 frame 歸屬的 rect 用矩陣對應到移動它的空間。paint 照舊只讓只平移的成為 layer，行為不變；用單元測試守著。
   - 2b：放寬 layerize（和 compositor 的 `draw_clips` 同一個條件）、`compositing.rs` 照抄矩陣；reftest、端對端測試、WPT；量比例一直在變時重新 raster 的量（已決定的事項第 9 條）；更新 `docs/limitations.md`。

## 缺點

- 每個 tile 多一圈邊框（所有的 layer）：256 的 tile 數多約 1.6%，raster 的量也多這麼多（每個 tile 的記憶體不變）；靠近 tile 邊的 invalidation 重新 raster 兩個 tile。
- 照比例 raster：縮放變了（改 `transform` 時）要換新的 tiling、重新 raster 整個 layer 的 interest rect；main thread 上的 `scale()` 動畫套在成為 layer 的捲動容器上時，每個 frame 都要，內容比顯示的高時比畫進頁面（重新 raster 外面的 layer 被它碰到的 tile）多幾倍（已決定的事項第 9 條）。
- 轉過的、有圓角的捲動容器，和 clip 的轉法和 layer 不同、也不在目標空間軸對齊的，還是要等 `G2` 才成為 layer。
- clip 的第 2 種和 Chromium 不同（Chromium 用 render surface）：compositor 多一段裁 quad 的程式，要用 reftest（和直接畫出來的比）守著。
- compositor 每個 frame 對每個 layer 沿著節點把矩陣乘起來（原本是把位移加起來，一樣不快取）。

## 理由和其他做法

大致照 Chromium 的分法：沒有 render surface 時 cc 能做的（任意矩陣的 quad、目標空間的 scissor、目標空間軸對齊的 shader 的圓角），這份做；cc 要 render surface 才做得到的（`RenderSurfaceReason::kRoundedCorner`、群組的 opacity、filter，和大部分的 `kClipAxisAlignment`），留給 `G2`。只有一處多做：和 layer 互相軸對齊的矩形 clip 由 compositor 裁 quad（已決定的事項第 2 條），讓轉過的捲動容器不必等 `G2`；它只在 compositor 裡，Viz 不依賴它，`G2` 之後可以留著當不必離屏的快速路徑。每一題的比較在「待決定」和 `details.md` 的「選項的比較」。

不做的話：轉過、縮放的捲動容器和 canvas 照舊每次重新 paint 和 raster；`G2`、`F2`、`I1` 都沒有矩陣可用（RFC 0135 的已決定的事項第 3 條）。

和 RFC 0049（compositor 的動畫，草稿）：它的「compositor 的矩陣」和「Viz 的 affine quad」由這份做，0049 之後只剩動畫本身（compositing reason、impl thread 上的 tick、和 main thread 的同步）和 effect tree（`G2`）。

## 先例

- **Chromium**：cc 的 `TransformNode`（`local`、`to_parent`）和 `TransformTree::ToScreen`；`DrawProperties` 的 `target_space_transform`、`screen_space_transform`；`SharedQuadState::quad_to_target_transform`、`visible_quad_layer_rect`、`clip_rect`（目標空間）；`DrawQuad::visible_rect`；Blink 的 `PropertyTreeManager::SyntheticEffectType`（矩形 clip 不和 render surface 軸對齊時加 `kClipAxisAlignment` 的 render surface）、`ShaderBasedRRect`；`PictureLayerImpl::UpdateIdealScales`（`ideal_contents_scale_`）和 `PictureLayerTilingSet` 的多個比例；`TilingData` 的 border texel；`RenderSurfaceReason::kClipAxisAlignment`；`SkiaRenderer` 的 per-edge AA（`DrawQuadParams::aa_flags`，只在 quad 的邊是 layer 可見範圍的邊時開，tile 之間的邊不開）；`InputHandler::ScrollSingleNode`（滾輪用 `ScrollNodeWithLocalDelta`，觸控用 `ScrollNodeWithViewportSpaceDelta`）。
- **Gecko**：WebRender 的 spatial tree（每個 spatial node 一個矩陣）、`ClipChain` 在 local 空間的矩形 clip 和需要時的 clip mask。

## 已決定的事項

1. **矩陣用 2D 仿射的 `gfx::Transform`，介面照 4×4 設計（M1）**（2026-11-29，使用者決定）：paint、compositor、`protocol::viz`、Viz 一路用 `gfx::Transform`；compositor、protocol、Viz 只用它的方法（不讀寫那 6 個數），方法照意義、用 Chromium 的名字（`map_rect`、`project_point`、`preserves_2d_axis_alignment`、`scale_components_2d`……），Viz 的頂點傳齊次座標；之後的 3D 讓 CSS、property tree、compositor、Viz 這條路換成 4×4，canvas 和 SVG 留在 2D（Blink 的 `AffineTransform` 和 `gfx::Transform` 也是分開的）。理由：machopo 的 `transform` 只有 2D 的函式，來源本來就是 2D，算起來精確、型別小；換成 4×4 時改動集中在 `gfx`。3D 本身要的（`preserve-3d` 的 rendering context 和深度排序、`backface-visibility`、透視的 w ≤ 0 裁切、flattening）是新的演算法，現在存 4×4 也換不到，沒有來源也測不到。不選現在就用 4×4（M2：邊界上要和 paint 的 2D 轉換，透視的投影和裁切要寫卻沒有頁面測得到；每個 `SharedQuadState` 64 bytes，2D 是 24）。

2. **不軸對齊的 clip：Chromium 的規則加上 compositor 裁 quad（K1+）**（2026-11-29，使用者決定）：clip 照它自己的空間分類（「詳細設計」的 compositor 的 clip）：在目標空間軸對齊的矩形用 scissor；和 layer 互相軸對齊的矩形由 compositor 裁掉 quad 的幾何；圓角只在它的空間到目標空間保持軸對齊時（目標空間的 `rounded_clip`）；其他的不成為 layer，等 `G2`。第一和第三種和 Chromium 一樣（Blink 的 `PropertyTreeManager::SyntheticEffectType`：矩形 clip 不和 render surface 軸對齊時一定加 `kClipAxisAlignment` 的 render surface，這個理由不像 opacity 在只管一個 layer 時拿掉；`ShaderBasedRRect` 在那時也不用 shader 的圓角）。第二種是 Chromium 沒有的：Chromium 在那裡用 render surface，這份還沒有 render surface，不做的話轉過、skew 的捲動容器全部要等 `G2`；它只在 compositor 裡（每個 frame 每個 tile 交一次矩形），Viz 和 shader 不變，裁出來的邊照第 3 條反鋸齒，`G2` 之後可以留著當快速路徑（省一次離屏的 pass）。不選嚴格照 Chromium（少裁 quad 的程式，但轉過的捲動容器要等 `G2`）；不選 shader 在 quad 的空間裁（K2：每個頂點多帶約 12 個 float，只多解決轉過、有圓角的捲動容器，`G2` 之後 Viz 裡兩條路並存）；不選 stencil（K3：要 stencil 的 attachment、每個 clip 多畫一次、邊緣沒有反鋸齒，Chromium 也不這樣做）。
3. **不軸對齊的邊用 per-edge AA（A1）**（2026-11-29，使用者決定）：照 Chromium 的 `SkiaRenderer::CalculateDrawQuadParams`（`GetRectilinearEdgeFlags`：只開 layer 的外邊、而且沒被 `visible_rect` 裁到的邊）：`SharedQuadState` 加 cc 的 `quad_layer_rect`，quad 的邊和它重合時才開那個邊，tile 之間的邊不開（否則相鄰的 tile 各自淡出，留下半透明的縫）；要反鋸齒的邊往外推半個像素，覆蓋率從頂點插值的到邊的像素距離算（對 2D 仿射在螢幕上是線性的，插值精確；`@interpolate(linear)` 讓之後的透視不會把它校正錯）。和 Chromium 唯一不同的地方是第 2 條的裁邊：Chromium 被 `visible_rect` 裁到的邊不開（那只是剔除），這裡第 2 種 clip 裁出來的是真正的 clip 的邊，所以 `quad_layer_rect` 是「layer 的範圍 ∩ 第 2 種 clip」，判斷外邊的方法不必改。成本只在轉過的 quad：每個頂點多 4 個 float、外邊多畫半個像素寬；只有平移又對齊像素的不開，結果不變。不選整個 render pass 開 4× MSAA（A2：不必分哪些邊、quad 之間也沒有縫，但 color attachment 變 4 倍，4K 多約 100 MB 加一次 resolve 的頻寬，沒轉的內容也付；只有 5 級覆蓋率，和 vello 的連續覆蓋率不同，Chromium 的合成也不這樣做）；不選不做（A3：轉過的邊有鋸齒，和沒有 layer 時 vello 畫的不一樣，reftest 對不上）。
4. **tile 照二維的理想比例 raster（S1）**（2026-11-29，使用者決定）：照 Chromium 的 `LayerImpl::GetIdealContentsScale`：layer 到螢幕的矩陣（含裝置比例）的 x、y 兩個縮放分量（`gfx::Vector2dF`），`GetPreferredRasterScale` 讓大的最多是小的 5 倍；上下限照 `PictureLayerImpl::UpdateIdealScales`（`MinimumContentsScale` 是 1 ÷ 較短的邊，`kMaxIdealContentsScale` 是 10000）和 `MaximumContentsScale`（大小乘比例不溢位）；沒有 compositor 動畫時，理想的比例變了就換（`ShouldAdjustRasterScale` 的「Match the raster scale in all other cases」）。記憶體不靠比例的上限擋：可見的 tile 大約是螢幕的面積，和比例無關，其餘交給 tile 的預算和優先序（`tile_memory_limit` 已經照 Chromium）。`Tiling` 和 `raster` 的 `contents_scale` 改成二維，多半是機械性的修改，vello 用矩陣畫，非等比例也一樣。不選一維、取較大的分量（S1′，Chromium 舊的做法：`scaleX(4)`、skew 會在另一個方向多 raster，`scaleX(4)` 的可見範圍約多 4 倍的 tile，容易超過預算）；不選照舊用裝置比例（S2：放大的糊、縮小的浪費，和不成為 layer 時不一樣，reftest 對不上）。
5. **第 1 段分成 1a（protocol 和 Viz）、1b（compositor）**（2026-11-29，使用者決定）：1a 不碰 compositor（它一律送 identity），Viz 的像素測試先守住「畫得對」，1b 出錯時分得出是哪一邊；每一小段跑改到的 crate 的測試、`sanity.py` 和 mutation test，1b 做完跑整個 workspace 的測試、fmt 和 clippy。不選一次做完（審核和找問題都比較難）。clip 的分類不另外決定：paint 只送表達得出來的 layer，compositor 只判斷 clip 到目標空間是否保持軸對齊（是就 scissor，不是就裁 quad，debug build 斷言它和 layer 互相軸對齊），paint 的 layerize 用同一個 `gfx` 的判斷。
6. **每個 tile 都有一圈邊框，取樣照 Skia 的實際效果（B1）**（2026-11-29，使用者決定）：照 Chromium，所有 picture layer 的 tile 都有 1 像素的邊框（`PictureLayerTiling` 的 `TilingData tiling_data_{..., kBorderTexels}`，`kBorderTexels = 1`），和 layer 怎麼轉無關；SkiaRenderer 的 `GetSampling` 預設雙線性（`nearest_neighbor` 才用最近點），Skia 的 `TextureOp::Make` 在 quad 軸對齊、和來源一樣大、角落在整數像素上時（`FilterAndMipmapHaveNoEffect`）降成最近點，所以這裡也逐個 quad 決定：對齊像素的最近點（像素和現在一樣），其他的雙線性。tile 的配置只有一種，layer 從平移變成旋轉（縮放分量不變時）不必重新切 tile、重新 raster。代價：所有頁面的 tile 數和 raster 多約 1.6%（256 的 tile；測試用的 64 的 tile 約 6.5%），compositor 用 tile 數算預算的單元測試要改數字，畫面用現有的 reftest 確認不變。不選只有不只平移的 layer 有邊框（B2：只有平移的完全不動，但 tile 的配置有兩種，平移和旋轉之間切換時要整個重新切 tile、重新 raster，和 Chromium 不同）。
7. **第 2 段分成 2a（輸入）、2b（成為 layer）**（2026-11-29，使用者決定）：「只有平移」的假設除了 layerize，還在 compositor thread 的 hit test 和 frame 歸屬（容器原點的位移、document 空間的 clip 的外接矩形）和 paint 的 hit test region 與歸屬的 rect（減掉容器的原點，`expect` 只有平移）；先讓輸入照矩陣算對、paint 照舊只送平移的 layer（行為不變），2b 打開之後滾輪走到 compositor 的 hit test 時已經是對的，可以直接用端對端測試驗證。不選先打開 layer（中間那一段轉過的容器的滾輪會被 compositor 用平移的位置找錯）。
8. **沒有和移動它的空間互相軸對齊的 hit test region 和 frame 歸屬的 rect，取外接矩形、歸屬標成不知道（H1）**（2026-11-29，使用者決定）：paint 的 region 和歸屬的 rect 用矩陣對應到移動它的空間（document、成為 layer 的容器的內容、sticky 盒子），和那個空間互相軸對齊時精確（轉過的容器裡和它同方向的內容，最常見）；對不齊時取外接矩形：region 變大，那裡的滾輪交給 main thread 捲（照樣對、比較慢），歸屬的 rect 標成 `masked`（不知道，main thread 判斷，cc 的 `FindFrameElementIdAtPoint` 對 mask 也這樣），也改正了現在轉過的 iframe 連它外接矩形的角落都算它的。cc 把 region 存在每個 layer 的空間、用 `PointHitsRect`、`PointHitsRegion` 把點逆對應過去，永遠精確；不選照它讓每個 rect 帶自己的 transform node（H2：資料多一份 node，compositor 每次 hit test 對每個 rect 沿著節點乘矩陣，程式多得多；RFC 0135 的 `I1` 本來就要在 Viz 做帶矩陣的 `HitTestRegion`，frame 歸屬精確的那條路在那裡，現在做會被它取代）。
9. **比例一直在變時照 Chromium 不固定（F1）**（2026-11-29，使用者決定）：main thread 上的 `transform: scale()` 動畫（或 script 每個 frame 改 `transform`）套在成為 layer 的捲動容器上時，照第 4 條每個 frame 換 tiling、重新 raster 整個 interest rect（Chromium 也是：`ShouldAdjustRasterScale` 只在 cc 的動畫中保留最大的動畫比例、`will-change: transform` 時不換，main thread 改的照理想的比例換）。第 2b 段量（臨時的 compositor 測試，256 的 tile、2x、1280×800，顯示 300×300 的容器的 `scale` 每個 frame 加 0.01，九個 frame）：內容 300×300 時成為 layer 和畫進頁面一樣，81 個 tile；內容 300×3000 時成為 layer 459 個（每個 frame 約 51 個），畫進頁面 81 個，約 5.7 倍。少見的組合，記進 `docs/limitations.md`；RFC 0049 讓動畫在 compositor 上跑時照 Chromium 保留最大的比例。不選比例連續在變時先維持舊的、停下來才換（F2：要自己判斷「停了」，最後一個 frame 之後未必有 commit，是 Chromium 沒有的 heuristic）；不選 transform 在動畫的容器先不成為 layer（F3：paint 要知道 transform 是不是在動畫，是 RFC 0049 的範圍，動畫期間捲動它也要重新 paint）。
## 待決定

無。

## 之後的可能

- `G2`：多 render pass，群組的 `opacity`、`filter`、`mix-blend-mode`、`clip-path`、兩層以上的圓角、已決定的事項第 2 條表達不出來的 clip。
- RFC 0049 的 compositor 上的 `transform` 動畫（`transform` 成為 compositing reason 之後，transform 變了不重新 paint，只換矩陣）。
- 3D 的 transform 和 `perspective`（矩陣換成 4×4）。
- `I1` 的跨 process hit test 用同一個矩陣。

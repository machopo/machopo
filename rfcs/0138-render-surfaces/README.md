# RFC 0138：compositor 的 render surface 和 Viz 的多個 render pass

- 開始日期：2026-11-29
- 狀態：✅ 已完成：2026-11-30
- 進度和驗收：`progress.md`
- 細節：`details.md`

## 摘要

compositor 照 cc 有一棵 effect tree，在需要的地方建 render surface（cc 的 `RenderSurfaceImpl`），每個 render surface 是 frame 裡的一個 render pass：先畫進一張離屏的 texture，再用 `CompositorRenderPassDrawQuad` 畫進外面的 pass。有了它，群組的 opacity、filter、`clip-path`、兩層以上的圓角、和 layer 及 document 都不軸對齊的 clip 底下的捲動容器和 canvas 也能成為 layer；Viz 的 aggregator 嵌入不能合併的 surface 時，讓它成為自己的 pass（圓角疊得起來、嵌入可以轉）。這是 [RFC 0135](../0135-oopif-roadmap/README.md) 路線圖的 `G2`，接在 [RFC 0137](../0137-layer-transforms/README.md)（`G1`）之後，`F2` 的 OOPIF 畫面建在它上面。設計的選擇在「已決定的事項」，進度和驗收在 `progress.md`。

## 動機

現況（2026-11-29，`main` `7ceaf2a8`；完整的盤點在 `details.md` 的「現況」）：每個 frame 只有一個 render pass。

- **paint**：effect 只有 opacity 和 `filter` 兩種，一律畫進所在的 layer（`SaveLayer`）。`can_be_layer` 不讓 effect 底下、`clip-path` 底下、兩層以上的圓角底下、和轉得和 layer 及 document 都不同的 clip 底下的捲動容器和 canvas 成為 layer。
- **compositor**：沒有 effect tree，`SharedQuadState::opacity` 一直是 1；每個 frame 一個 render pass。
- **Viz**：aggregator 只取每個 frame 的最後一個 pass；嵌入的 surface 的 quad 只帶得了一個圓角，子 surface 的 quad 有自己的圓角時，嵌入它的 quad 的圓角就被丟掉。`WgpuRenderer` 只畫最後一個 pass，沒有中間的 texture，shader 沒有 filter、mask 和 src-over 以外的混合。
- **兩個畫錯的地方**：
  - `position: fixed` 的盒子不經過 `can_be_layer`：在祖先的 opacity 底下照樣自成一個 layer（filter 讓它在自己的 containing block 裡，不是 fixed 的 layer），群組被切成幾個 layer、各自做一次效果。和群組裡其他內容重疊的地方效果算兩次（2026-11-29 用 reftest 確認：opacity 0.5 的群組裡重疊的 20 px，每個通道差到 65）。
  - Browser 在卡片的版面下給分頁 8 px 的圓角（嵌入的 surface 的 quad 的圓角）；分頁裡有圓角、碰到分頁的角的捲動容器，它的 quad 帶著自己的圓角，分頁的圓角就不見了，內容畫到圓角外面。RFC 0134 的實驗 6 在 iframe 上量到同樣的漏色（父 35 px、子 4 px）。

所以這些捲動容器捲動時重新 paint、raster，這些 canvas 每次畫都重新 raster 頁面的 tile；`F2` 的 OOPIF 不能畫進父 frame 的 layer，在這些效果底下就畫不出來（RFC 0134 實驗 6）。

**目標**

1. compositor 有 effect tree，照 Blink 和 cc 的規則決定哪裡要 render surface；每個 render surface 一個 render pass。
2. Viz 畫多個 render pass：`CompositorRenderPassDrawQuad` 帶矩陣、clip、圓角、opacity 和 filter；aggregator 照 Chromium 合併或保留嵌入的 surface 的 root pass。
3. 群組的 opacity、filter、`clip-path`、兩層以上的圓角、和 layer 及 document 都不軸對齊的 clip（例如轉過又有圓角的捲動容器）底下的捲動容器和 canvas 成為 layer，畫出來和直接畫的一樣（reftest）。
4. 上面兩個畫錯的地方畫對。

**不在範圍內**

- machopo 還沒有的 CSS：`mix-blend-mode`、`backdrop-filter`、`mask` 和 `mask-image`、`filter: url()`；`isolation` 的混合語意跟著 `mix-blend-mode`。
- 讓 opacity、filter 本身成為 compositing reason（`will-change`、compositor 上的動畫，RFC 0049）；render pass 的快取（cc 的 `cache_render_pass`）。
- 3D 的 transform、`perspective`。
- OOPIF 的嵌合（`F2`）；Viz 的 partial swap（Viz 每個 frame 照舊整個重畫）。

要解決的 `docs/limitations.md` 的限制：

- 「Compositor、layer 和 input」：「`position: fixed` 的盒子在祖先的 `opacity` 底下照樣自成一個 layer」、「有些捲動容器不會成為 layer」（有 opacity 的、clip 要 render surface 的）、「在兩層以上的圓角 clip 底下的捲動容器不成為 layer」、「這些捲動容器上的滾輪還是要等 main thread」裡不成為 layer 的那些。
- 「Viz、GPU 和記憶體」：「每個 frame 只有一個 render pass。Viz 嵌入 surface 時，嵌入的矩陣只能是平移」，連同每個 quad 只帶得了一個圓角、分頁的圓角不見的那一段。
- 「`<canvas>`」：畫布有 opacity、clip 畫不出來時不是自己的 layer。
- 「`filter`」：「filter 底下不成為 compositor 的 layer」（filter 的動畫照舊在 main thread，RFC 0049）。

## 設計概要

對網頁的作者：

- `opacity`、`filter`、`clip-path` 底下的捲動容器，和兩層圓角裡的捲動容器，捲動起來和其他的一樣順：JS 忙的時候照樣捲；`opacity: 0.5` 的 `<canvas>` 每次畫只換它的 texture。
- 畫面照舊：群組的 opacity 是整個群組一起透明（重疊的地方不會比較深）；blur 和陰影照舊伸到盒子外面；`clip-path` 的邊照舊反鋸齒。

對改 machopo 的人：

- paint 照 Blink：effect 底下沒有要自成 layer 的東西時照舊畫進 layer（Blink 的 `DecompositeEffect`），有的時候交給 compositor 成為 effect node；compositor 畫不出來的 clip 由 paint 加一個合成的 effect（Blink 的 `SynthesizeCcEffectsForClipsIfNeeded`），`clip-path` 的路徑再加一個 mask layer。`can_be_layer` 只剩「空間沒被壓扁」：有東西可捲的捲動容器都成為 layer。
- compositor 的 `PropertyTrees` 多一棵 effect tree，layer 多一個 effect 的節點和混合方式；`generate_compositor_frame` 照 render surface 產生多個 pass，最外面的是 root；filter 照 render surface 的比例換成 Viz 的。
- `protocol::viz`：`Material::RenderPass`（Viz 的 `CompositorRenderPassDrawQuad`）、`CompositorRenderPass::filters`、`SharedQuadState::blend_mode`。
- Viz 畫每一個 pass、它們的 filter（color matrix、照 vello 的 decimated blur、陰影）和 mask（`DstIn`）；aggregator 不能合併的 surface 成為自己的 pass。

## 詳細設計

開始時的程式在 `details.md` 的「現況」；選擇的理由在「已決定的事項」，比較在 `details.md` 的「選項的比較」。

### paint：哪些 effect 交給 compositor

- **effect node**（已決定的事項第 7 條）：layerize 照舊照捲動容器、sticky、fixed、canvas 切好 layer 之後，effect 的 chunk 跨兩個以上的 layer、或其中有 canvas 的，交給 compositor（`handed_effects`）；有 filter、output clip 卻不在它的 layer 的 clip 外面的也交（例如捲動容器自己的 filter，背景沒畫東西、chunk 全在捲動容器的 layer 裡：畫進那個 layer 的話，compositor 在 layer 上的 clip 會把 filter 擴散出去的部分裁掉；Blink 的 layer 的狀態 upcast 不到 effect 時不 decomposite，`PropertyTreeState::CanUpcastWith`；第 7 條原本沒有這一條，browser 的端對端測試在 paint 的檢查 panic 才發現），交出去的外面的 effect 也一起交。再在交出去的 effect 的邊界上切 layer（`split_at_effects`），每個 layer 記它最內層交出去的 effect（`PendingLayer::effect`），`chunks_to_display_list` 不畫它和它外面的，更內層的照舊畫進 layer（`SaveLayer`）。和 Blink 的 `Layerizer::DecompositeEffect` 一樣：effect 底下只有一個不必自成的 layer 時畫進去。document 的 layer 一直是第一個、在 root 的 effect：它的第一個 chunk 就在交出去的 effect 裡時，前面留一個空的（renderer 讓第一個 layer 不透明、帶 document 的背景；原本會把它切進 effect，背景跟著進了 filter 的 render surface，陰影的 reftest 才發現：opacity 看不出來，白色淡一半疊在白色上還是白色）。哪些捲動容器是 layer（`composited`）由 `FrameView` 算一次，layerize（`paint::layerize_with`）、scroll tree 和 main thread 的範圍都用同一份（測試可以直接指定）。
- **合成的 effect**（`composited_effects`，Blink 的 `SynthesizeCcEffectsForClipsIfNeeded`）：每個 layer 的 compositor 的 clip 鏈（它的 clip 往外），交出去的 effect 放在它被 compositor 分組的 clip（它的 clip 和它裡面所有 layer、effect 的 clip 的共同祖先，和 compositor 算的一樣）之後；最內層以外的圓角各合成一個 `RoundedCorner`（它的 render surface 的 quad 帶那個圓角，Blink 的 `ForceRenderSurfaceIfSyntheticRoundedCornerClip`）；然後反覆看每個 clip，直到不再合成：它可能畫進的空間（往外到第一個一定有 render surface 的，交出去的 opacity 可能有、可能沒有，都算）都對齊時是 scissor（圓角的是 quad 的圓角），可能帶它的 quad（往內到第一個一定有的，或 layer）都對齊時裁 quad（矩形的），都不是時在它前面合成一個 `ClipAxisAlignment`（已決定的事項第 9、10 條）。`compositing.rs` 照 paint 的順序，和前一個 layer 的開頭一樣的沿用、不同的地方開始建新的 compositor effect，所以合成的 effect 每段連續的 layer 一個。
  - `clip-path`（已決定的事項第 4 條）：路徑的 clip 在它之後合成一個 `ClipPath` 的 effect（和 `RoundedCorner` 一樣：它的 clip 就是那個 clip，render surface 的 quad 裁到路徑的外框，一定有 render surface），renderer 的 `compositing.rs` 在它的最後一個 layer 之後加一個 mask layer（Blink 的 `EmitClipMaskLayer`）：在 clip 的空間，範圍是路徑的外框取到整數的 device pixel，display list 是裁到那些路徑、填滿不透明的顏色（和 paint 裁內容同一套，邊的反鋸齒一樣），混合是 `DstIn`；clip 在 fixed 盒子裡時它也是 fixed 的；路徑和範圍沒變就沿用 layer 和 display list，不重新 raster。`clip-path` 剛好是一個矩形、橢圓或圓角矩形（`inset()`、`circle()`、`ellipse()`）時，paint 的 clip node 是那個圓角矩形、不帶路徑（`gfx::Path` 照 Skia 的 `SkPath::isRRect`、`isOval` 記下加在空路徑上的形狀，之後任何改動都忘掉；Blink 的 `MaybeConvertToFloatRoundedRect`），走 shader 的圓角，不必 mask layer。
- **`can_be_layer`**：空間沒被壓扁；圓角、軸對齊、路徑、opacity 和 filter 都交給上面的。filter 的 render surface 一定有，所以合成 effect 時它是「一定有」的那一層（opacity 的不是）。canvas 和 sticky 盒子跟著。fixed 盒子在 opacity 底下時，那個 opacity 跨兩個以上的 layer、交給 compositor，所以群組畫對了。
- **raster invalidation**：chunk 的狀態只比 layer 自己畫的 effect（交出去的那個以內的），交出去的 effect 改了（例如 filter 的值）不重新 raster，compositor 畫的照新的畫（原本整串都比，改了交出去的 opacity 或 filter 也會重新 raster 它的 layer）。
- **hit test**：opacity、filter 都不影響 hit test。圓角底下的捲動容器成為 layer 之後，compositor 的滾輪範圍照舊用 clip 的外框（和一個圓角的一樣），frame 的歸屬照舊標成不知道。`clip-path` 的路徑底下的，compositor 照路徑判斷（已決定的事項第 13 條：clip node 帶著路徑）。

### compositor：effect tree 和 render surface

- **effect tree**（cc 的 `EffectTree`、`EffectNode`）：opacity、空間（transform node）、它所在的 clip（cc 的 `clip_id`），filter（paint 的 `ImageFilter`，在它的空間的 CSS px），和 `render_surface_reason`（`Opacity`、`RoundedCorner`、`ClipAxisAlignment`、`Filter`、`ClipPath`）；layer 多一個 effect 的節點（它最內層交給 compositor 的）。合成的圓角不另外帶圓角：effect 的 clip 就是那個圓角的 clip，layer 的 clip 鏈在它下面停住（只帶最內層的），render surface 的 quad 從它往上，就帶到它（原本打算讓 effect 帶自己的圓角：同一個資料不存兩份，改成這樣）；合成的軸對齊的 effect 的 clip 是那個 clip 的上一層，那個 clip 在 render surface 裡畫。`renderer` 的 `compositing.rs` 照抄 paint 的。
- **哪些 effect 有 render surface**（已決定的事項第 2 條）：照 Blink 的 `RenderSurfaceReasonForEffect` 和 `UpdateConditionalRenderSurfaceReasons`：從最深的 effect 往上數它控制幾個（直接在它裡面的 layer 一個、有 render surface 的子 effect 一個、沒有的子 effect 把它控制的傳上來）；opacity 控制兩個以上時有，其他的理由控制一個以上時有。沒有 render surface 的 effect 的 opacity 乘進它底下的 quad 的 opacity（cc 的 `LayerDrawOpacity`）。opacity 是 0 的 effect 和它裡面的都不畫、tile 也不 raster（cc 的 `EffectNode::is_drawn`）。
- **render surface 的空間和大小**（cc 的 `RenderSurfaceImpl`）：effect 的空間到 document 只平移時，render surface 是 document 的像素、移動取整數的像素（裡面的 layer 和它的 quad 照舊 1:1、取最近點）；不只平移時，在 effect 的空間，乘上它到畫面的兩個縮放分量（cc 的 surface contents scale，和 tile 的 raster 比例同一個算法），剩下的轉動和 skew 放在 render pass 的 quad 的矩陣裡。範圍是它裡面的 layer 的 quad（照 viewport 剔除過）和 render surface 畫到的範圍的聯集，裁到各自的 scissor，取整數像素，最多是 texture 的上限（cc 的 `CalculateContentRectFromAccumulatedContentRect`）；畫不到東西的 render surface 不畫。
- **filter**：照 render surface 的兩個縮放分量換成 Viz 的 `FilterOperation`（cc 的 `filters_scale`，compositor 在這裡乘；sigma 夾到 532、最多 32 個，其他的數不是有限的換成 0：Viz 收不下的會讓 renderer 被當成壞訊息結束）。render surface 的範圍是畫到的範圍照 filter 擴散的距離往外擴（每個軸各自：blur 三個 sigma，陰影再加位移；cc 的 `MapRect`），Viz 的 blur 才有地方擴散、texture 的邊是透明的。它裡面的 layer 看得到的範圍（畫哪些 tile、tile 的優先順序）和 interest rect，是 viewport 在 filter 的空間往外推它擴散的距離（cc 的 `ExpandClipForPixelMovingFilter`：外面的東西會被擴散進畫面）。
- **mask layer**：`ClipPath` 的 render surface 裡最後一個 layer，quad 的混合是 `DstIn`（layer 的 `blend_mode`）；它透明的 tile 也畫（一般的 layer 略過）：路徑外面的 tile 是透明的單色，要畫出來才擦得掉底下的，路徑整個蓋住的是不透明的單色，兩種都不佔 texture。compositor 的 clip node 帶著路徑（只給滾輪判斷用，第 13 條）。
- **frame**：layer 照 paint 的順序分到它的 render surface（一個 effect 的 layer 是連續的一串），每個 render surface 一個 `CompositorRenderPass`，id 照它的 effect（Viz 照 id 留 texture），裡面的 layer 的 quad 的矩陣到那個 surface 的空間；render surface 的 quad 放進外面的 pass，帶它的矩陣、clip、圓角和 opacity。pass 照「裡面的先」排，root 在最後；quad 太多時照 pass 的順序扣 Viz 的上限，root 最底下的先丟。
- **clip**：render surface 的 clip 是它的 effect 的 clip 和它裡面所有東西的 clip 的共同祖先（跳出 effect 的 clip 的 layer，例如捲動容器裡的 fixed 盒子，讓它再往外）。layer 從它的 clip 到 render surface 的 clip（不含）之間的，照 RFC 0137 的分類畫在那個 pass 裡（對齊照 render surface 的空間：只平移的照 document，其他的照它的 transform node，往上乘、不取逆矩陣）；render surface 的 clip 和它外面、到外面的 render surface 的 clip 之間的，由它的 quad 帶（和它的空間互相軸對齊、但不和外面的對齊的，裁掉它的 quad）。
- **damage**：照舊一份、在 document 的空間（Viz 每個 frame 整個重畫，用不到每個 render surface 的）；effect tree 變了是整個 damage（property tree 比較不同）；在 compositor 的 effect 裡的 layer 的 damage 不照 clip 裁（只會大不會小：它的 clip 可能和 document、它自己的軸都不對齊）。它外面的 filter 讓它照擴散的距離往外擴（在 filter 的空間擴，cc 的 `FilterOperations::MapRect`）。

### protocol::viz

- `Material::RenderPass { render_pass_id }`（Viz 的 `CompositorRenderPassDrawQuad`）：`rect` 是那個 pass 的範圍，`SharedQuadState` 的矩陣、clip、圓角和 opacity 照舊。
- `CompositorRenderPass::filters`（Viz 的同名欄位）：`FilterOperation` 的 color matrix、blur、陰影，照順序一個接一個，是 `compositor_paint::ImageFilter` 那一套在 Viz 的版本；畫那個 pass 的 quad 畫的是套過 filter 的。filter 的數在 pass 的像素裡：compositor 照 render surface 的比例換算 sigma 和位移（Chromium 的 quad 另外帶 `filters_scale`，machopo 的 compositor 建 pass 時就知道比例，quad 不必再帶；原本打算放在 quad 上，照 Chromium 放在 pass 上：同一個 pass 的 filter 只有一份）。aggregator 複製 client 的 pass 時帶著它的 filter 和 quad 的混合，自己為 surface 建的 pass 沒有 filter。
- `SharedQuadState` 加一個混合的方式（`BlendMode` 的 `SrcOver`、`DstIn`；mask layer 用，已決定的事項第 4 條）；`check` 不收 root pass 裡不是 `SrcOver` 的（client 的 root pass 可能被合併進嵌入它的 pass，mask 會擦掉嵌入它的一方畫的東西；合法的 frame 的 mask layer 一定在 `clip-path` 的 render surface 裡）。
- `CompositorFrame::check`：pass 的 id 不重複；render pass 的 quad 只指到排在它前面的 pass（沒有環）；每個 pass 的 filter 最多 32 個（`MAX_FILTERS`，machopo 的 `filter` 一個函式是一個，Chromium 不設上限），數都是有限的、sigma 不是負的。
- render pass 的記憶體（已決定的事項第 5 條）：Viz 照每個 client 的 root pass 限制它的非 root 的 pass 的總面積。

### Viz

- **aggregator**：子 surface 的每個 pass 都留著，id 換成 Viz 自己的、跨 frame 不變（Chromium 的 `ResolvedFrameData`）；子 surface 的 root pass 照 Chromium 的 `CanPotentiallyMergePass`、`CanMergeMaskFilterInfo` 判斷：opacity 是 1、矩陣保持軸對齊、圓角疊得起來時合併進嵌入它的 pass（和現在一樣），不然成為自己的 pass，由一個 render pass 的 quad 帶嵌入的矩陣、clip、圓角和 opacity。分頁的圓角和分頁裡的圓角因此疊得起來，轉過、縮放的嵌入也畫得對。
- **`WgpuRenderer`**：pass 依序畫，非 root 的畫進 Viz 自己的 texture（大小取到 64 的倍數、照 id 跨 frame 留著，pass 不在了就放掉，Chromium 的 `CalculateTextureSizeForRenderPass`、`UpdateRenderPassTextures`），root 畫進輸出。render pass 的 quad 用雙線性取樣那張 texture，fragment shader 裡做 pass 最後的那幾個 color matrix（已決定的事項第 12 條）、opacity、圓角和邊的反鋸齒；blur、陰影和它們前面的 color matrix 畫完 pass 之後各自多畫幾次，進同樣大的 texture（第 3 條；中間的 texture 照大小留給下一個 frame）；blur 的 sigma 最大 532（Skia 的 `kMaxSigma`，raster 也夾到同樣的值：太大的 sigma 平方之後是無限大，`vello_common` 的規劃停不下來）；texture 外面對 filter 是透明的（Skia 的 decal）；mask layer 用 `DstIn` 的 pipeline（每種輸出格式和混合方式一個 pipeline，quad 換了混合方式就換）。

### 測試

- **單元測試**：paint 的 layerize（哪些 effect 交給 compositor、合成的 effect）；compositor 的 effect tree、render surface 的理由、範圍、filter、mask、damage、滾輪；`protocol::viz` 的 `check`（id、環、filter、root 的混合）；aggregator 的合併和不合併、id 的對應；renderer 的 effect 和 mask layer。拿某種效果當「不成為 layer」的測試改成直接指定哪些容器是 layer（第 4 段之後沒有 CSS 做得到）。
- **像素測試**：`WgpuRenderer` 的 offscreen 測試：render pass 的 quad（矩陣、圓角、opacity）、每一種 filter（和 raster 用同一份 display list 畫的直接比）、`DstIn`。
- **reftest**：每一種效果底下的捲動容器和 canvas 成為 layer 時，和直接畫的一樣；fixed 盒子在 opacity 群組裡。WPT 的 `css/filter-effects/`、`css/css-masking/`、`css/compositing/` 沒有捲過的捲動容器、canvas 在這些效果底下的，machopo 自己寫了 12 份；那些目錄照樣跑過。
- **端對端**：main thread 忙的時候，opacity、filter、`clip-path` 底下的捲動容器照樣捲，之後點到捲進來的連結。
- **情境**：Browser 的卡片版面下，分頁的圓角在有圓角的捲動容器上照樣裁得到（視窗那一層）；`about:demo` 的轉過、有圓角、有陰影、淡出的盒子。
- **mutation test**：每一段的新行為。
- **效能**：沒有量 render pass 和 filter 在 GPU 上的時間（machopo 還沒有量 Viz 的 GPU 時間的工具，見 `docs/test-gaps.md` 的「缺少的工具和檢查」）；記憶體由第 5 條的上限守，量了它的 k。

### 分階段

分成四段，每段開始前再決定怎麼分（第 6、8、11、14 條）：

1. **Viz 會畫多個 render pass**：1a protocol 的 render pass 的 quad 和檢查、`WgpuRenderer` 的 pass 和 texture；1b aggregator 的合併和不合併、記憶體的上限。compositor 照舊一個 pass；分頁的圓角和轉過的嵌入畫對了。
2. **compositor 的 effect tree 和 render surface**：2a compositor；2b paint 交出 opacity 的 effect、合成兩層以上的圓角和不軸對齊的 clip（矩形和圓角的）的 effect；fixed 盒子、轉過的圓角的捲動容器畫對了。
3. **filter**：3a protocol 和 Viz 的 color matrix、blur、陰影；3b compositor 的範圍和 damage 照 filter 擴大、paint 交出 filter 的 effect。
4. **`clip-path`**：mask layer 和 `DstIn`、圓角矩形的 `clip-path`、compositor 照路徑判斷滾輪。

## 缺點

- 每個 render surface 多一張離屏的 texture 和一次畫；blur 和陰影再多幾次。
- filter 有兩份實作：raster（vello_cpu）和 Viz（WGSL），結果要對得上（reftest 允許的差）。
- Viz 多一種要管的 GPU 記憶體（render pass 的 texture）。
- mask layer 多 raster 一個 picture layer（完全在路徑裡、完全在外面的 tile 是單色，不佔 texture）；compositor 的 clip node 多帶 `clip-path` 的路徑（判斷滾輪用）。
- paint、compositor、Viz 三邊都多一層邏輯（哪些 effect 交出去、哪裡有 render surface、pass 的合併）。

## 理由和其他做法

照 Chromium 的分法：Blink 決定哪些 effect 交給 compositor、哪裡要合成的 effect（它知道 layer 是怎麼切的），cc 照 effect tree 建 render surface，Viz 只畫 pass 和合併嵌入的 surface。RFC 0137 已經讓不用 render surface 就畫得出來的那些成為 layer（一個圓角、和 layer 軸對齊的 clip），這份補上要 render surface 的。各題的比較在 `details.md` 的「選項的比較」。

不做的話：這些效果底下的捲動容器和 canvas 照舊每次重新 paint 和 raster；fixed 盒子在 opacity 底下和分頁的圓角照舊畫錯；`F2` 的 OOPIF 在這些效果底下畫不出來（RFC 0135 的決策 3）。

和 RFC 0049（compositor 的動畫，草稿）：它要的 effect tree 由這份做，0049 只剩動畫本身和讓 opacity、filter 成為 compositing reason。

## 先例

- **Chromium**：Blink 的 `PaintArtifactCompositor`（`Layerizer::DecompositeEffect`）、`PropertyTreeManager`（`RenderSurfaceReasonForEffect`、`UpdateConditionalRenderSurfaceReasons`、`SynthesizeCcEffectsForClipsIfNeeded`、`EmitClipMaskLayer`）；cc 的 `EffectTree`、`RenderSurfaceImpl`、`DamageTracker`、`FilterOperations`；Viz 的 `CompositorRenderPassDrawQuad`、`SurfaceAggregator`（`CanPotentiallyMergePass`、`CanMergeMaskFilterInfo`）、`ResolvedFrameData`、`DirectRenderer`（`CalculateTextureSizeForRenderPass`、`CanSkipRenderPass`）、`SkiaRenderer`（`UpdateRenderPassTextures`、`CalculateRPDQParams`）。細節和引用在 `details.md` 的「Chromium 的對照」。
- **Gecko**：WebRender 的 picture（stacking context 需要時是一個離屏的 surface）、`ClipChain` 需要時的 clip mask。
- **vello**：`vello_common` 的 decimated Gaussian blur（raster 的 blur 用的，Viz 的 blur 可以照同一個規劃）。

## 已決定的事項

1. **範圍：machopo 已經有、要 render surface 才畫得出的效果都做（R1）**（2026-11-29，使用者決定）：群組的 opacity、filter（machopo 有的十個函式）、`clip-path`、兩層以上的圓角、和 layer 及 document 都不軸對齊的 clip 底下的內容可以成為 layer，aggregator 不能合併的 surface 成為自己的 pass；fixed 盒子在 effect 底下、分頁的圓角這兩個畫錯的地方一起畫對。理由：這是路線圖的 `G2`，`F2` 的 OOPIF 不能退回畫進父 frame 的 layer，在任何 machopo 支援的效果底下都要畫得出；Chromium 在這些效果底下都用 render surface。不選先做一半（R2：render pass、opacity、圓角、軸對齊，filter 和 `clip-path` 下一份；小一半，但 `F2` 之前還是要補）；不選加上 `mix-blend-mode`（R3：machopo 還沒有這個 CSS，style、paint、raster、Viz 都要加，還有 Blink 對混合的 decomposite 規則，是自己一份 RFC 的量；`backdrop-filter`、`mask-image` 也一樣，之後各自建在這份的 render surface 上）。
2. **哪些 effect 有 render surface：照 Blink 和 cc，opacity 是有條件的（E1）**（2026-11-29，使用者決定）：paint 照 Blink 的 `DecompositeEffect`，effect 底下沒有要自成 layer 的東西時照舊畫進 layer，有的時候交給 compositor；交給 compositor 的 effect，filter、mask、合成的圓角和軸對齊一定有 render surface，opacity 只在控制兩個以上的 layer 或 render surface 時有，只控制一個時乘進那個 layer 的 quad 的 opacity（Blink 的 `UpdateConditionalRenderSurfaceReasons`：「controls less than two composited layers or render surfaces」，cc 的 `LayerDrawOpacity`）。兩者畫出來一樣：同一個 layer 的 quad 不互相重疊（tile 的邊框只拿來取樣、不畫出來），群組的 opacity 就是每個 quad 的。代價是 layerize 之後數每個 effect 底下的 layer（commit 時走過 layer 一次）。不選一律有 render surface（E2：程式少一段，但 `opacity: 0.5` 的 canvas、只控制一個 layer 的 opacity 每個 frame 多一張 texture 和一次畫，和 Chromium 不同）。
3. **filter 都在 Viz 做，blur 照 vello 的 decimated blur（V1）**（2026-11-29，使用者決定）：machopo 的十個 `filter` 函式都由 Viz 套在 render pass 的 texture 上：color matrix（brightness、contrast、grayscale、hue-rotate、invert、opacity、saturate、sepia）照順序一個一個套，最後的幾個由畫 render pass 的 quad 在 fragment shader 裡乘（第 12 條；原本寫連續的幾個先在 CPU 上乘成一個，不成立）；blur 照 raster 用的 vello 的步驟在 WGSL 裡做（`vello_common` 的 `plan_decimated_blur` 算出縮小幾次和 kernel：[1,3,3,1]/8 的縮小直到 σ ≤ 2、最多 13 個 tap 的分離 kernel、再放大，中間是 8 位元的 premultiplied RGBA，和 vello_cpu 一樣），陰影是 alpha 模糊、上色、移動，再把原本的畫在上面。會移動像素的 filter 讓 damage 和 render surface 的範圍往外擴大（cc 的 `FilterOperations::MapRect`、`ExpandRect`）。blur 在 render surface 自己的空間裡做、轉動留給它的 quad 的矩陣（和 Chromium 一樣，合乎 filter 在元素的座標裡算）；raster 對轉過的 blur 是近似（vello 丟掉矩陣的斜向項），轉過的 blur 兩邊差一點，reftest 容許。Chromium 的 filter 也都在 Viz（`RenderSurfaceFilters::BuildImageFilter` 串成 Skia 的 image filter，Skia 的 GPU blur 在 σ 大時也先縮小）。不選只有 color matrix（V2：不必擴大 damage 和範圍，但 `F2` 前還是要做，blur 底下的捲動容器照舊重新 raster）；不選不縮小的 Gaussian（V3：`blur(20px)` 在 2x 是 241 個 tap、每個像素兩個方向 482 次取樣，大的 blur 每個 frame 都慢，和 raster 也對不上）。
4. **`clip-path` 和不在 document 的軸上的圓角用 mask layer（C1）**（2026-11-29，使用者決定）：照 Blink 的 `SynthesizeCcEffectsForClipsIfNeeded` 和 `EmitClipMaskLayer`：paint 在那個 clip 合成一個 effect，它的 render surface 裁到 clip 的外框，裡面最後加一個 mask layer（填滿 clip 的路徑或那個圓角矩形的 picture layer，照一般的 tile raster）；Viz 用 `DstIn` 混合畫它（目的地乘上 mask 的 alpha；mask 的透明 tile 也要畫，才擦得掉路徑外的）。邊的反鋸齒和直接畫的同一套（都是 vello），mask 只 raster 一次、捲動時不動，完全在裡面和完全在外面的 tile 是單色、不佔 texture；Viz 只多一種 blend state。`clip-path` 剛好是軸對齊的圓角矩形（`inset(... round ...)`）時，paint 把它當成圓角的 clip（Blink 的 `MaybeConvertToFloatRoundedRect`），走 shader 的圓角、不用 mask layer（實作時照 Skia 的 `SkPath::isRRect`、`isOval` 認出形狀，`circle()`、`ellipse()` 也是）。轉過的圓角後來改由第 9 條在第 2 段處理（同一張 render surface，不必多一個 mask layer；2026-11-29），這一條只剩 `clip-path`。不選 Viz 自己畫路徑（C2：Viz 要有路徑的三角化和反鋸齒，邊和 vello 不同，protocol 多一種不可信的幾何）；不選照舊不成為 layer（C3：違反第 1 條，`F2` 的 OOPIF 在 `clip-path` 底下畫不出）。

5. **render pass 的記憶體：照 Chromium 留著和重用，再加每個 client 的上限（M1）**（2026-11-29，使用者決定）：非 root 的 pass 的 texture 寬高取到 64 的倍數、夾到 texture 的上限、照 Viz 的 id 跨 frame 留著，這個 frame 沒有的放掉（Chromium 的 `CalculateTextureSizeForRenderPass`、`UpdateRenderPassTextures`）；每個 client 的 frame 的非 root 的 pass 加起來最多是它的 root pass 的 k 倍，超過的 pass 不畫（畫它的 quad 什麼都不畫）、記一筆 log，aggregator 不合併時建的 pass 算嵌入它的 client 的。k 是 8（4K、2x 的視窗約 265 MB）：第 2b 段量（暫時記下每個 client 每個 frame 用掉幾倍，跑全部的情境 102 次和 reftest 161 個），最多是 1.66 倍（`about:demo` 轉過、有圓角、淡出的盒子：opacity 的 render surface 和軸對齊的 render surface 都在），留約 5 倍的空間，夠四、五層和 viewport 一樣大的 render surface 疊起來。`tests/sites/` 的網站沒有會建 render surface 的東西（沒有 opacity 的群組、圓角的捲動容器），量不到。原本打算第 1 段量，但那時只有 aggregator 不合併的分頁是 pass（2026-11-29，第 1a 段）。blur 的中間 texture 照大小留給下一個 frame，下一個 frame 沒用到的放掉。理由：pass 的數量和大小由不可信的 renderer 決定；Chromium 的 GPU 在自己的 process，記憶體不夠時那個 process 結束、Browser 再開一個，所以 Chromium 沒有這個上限，machopo 的 GPU 在 Browser 裡（RFC 0123：renderer 送什麼都不能讓 Browser 結束）；正常的頁面的 render surface 裁到看得到的範圍，碰不到上限，上限跟著視窗的大小和裝置比例長。不選算進 shared image 的預算（M2：renderer 分配 tile 時不知道 pass 要多少，tile 用滿預算時正常的頁面的 pass 也畫不出來；Chromium 的 cc 也不把 render surface 算進 tile 的預算）；不選沒有上限（M3：一個 renderer 可以要 1024 張 8192² 的 texture，GPU 的記憶體不夠時所有的分頁和 Browser 的 UI 都受影響）。
6. **第 1 段分成 1a（protocol 和 `WgpuRenderer`）、1b（aggregator）**（2026-11-29，使用者決定）：1a 不碰 aggregator（它照舊輸出一個 pass），用手組的多個 pass 的 frame 的 offscreen 像素測試守住「pass 畫得對」；1b 再讓 aggregator 保留和合併 pass，第 5 條的上限也在 1b（只有 aggregator 知道 pass 是哪個 client 的，`WgpuRenderer` 拿到的是合起來的 frame；原本打算放在 1a），出錯時分得出是畫還是合併；每一小段跑改到的 crate 的測試、`sanity.py` 和 mutation test，1b 做完跑整個 workspace 的測試、fmt 和 clippy。不選一次做完（審核和找問題都比較難）。
7. **哪些 effect 交給 compositor：在現有的切法上多兩步（L1）**（2026-11-29，使用者決定）：layerize 照舊照捲動容器、sticky、fixed、canvas 切 layer；一個 effect 的 chunk 跨兩個以上的 layer，或其中有 canvas（texture 裡畫不進 effect），它就交給 compositor（這樣的 effect 的祖先也跨兩個以上，交出去的一定連著到根）；再在這種 effect 的邊界上切 layer，每個 layer 記它最內層交給 compositor 的 effect，更內層的照舊畫進 layer（`SaveLayer`）。effect 建 stacking context，它的 chunk 在 paint 的順序裡是連續的，它底下的 layer 也是連續的一串，compositor 把整串換成一個畫 render surface 的 quad。和 Blink 的 `Layerizer::LayerizeGroup`、`DecompositeEffect` 結果一樣（成為 layer 的和現在一樣多：effect 底下只有一個不必自成的 layer 時畫進去）；少數邊角情況 Blink 多一個 render surface、L1 畫進 layer（例如只在捲動容器的內容裡的 filter：那個 layer 跟著捲動，畫出來一樣）。不選照 Blink 的遞迴改寫 layerize（L2：結構一樣，之後做 layer 合併（RFC 0077）時好接，但等於重寫 layerize，現在沒有合併時結果和 L1 幾乎一樣）。
8. **第 2 段分成 2a（compositor）、2b（paint 和 renderer）**（2026-11-29，使用者決定）：2a 是 effect tree、render surface 的理由、範圍和空間、frame 分成多個 pass、opacity 0 不畫，用手組的 property tree 和 layer 的單元測試守著，paint 照舊不交出 effect（畫面不變）；2b 是第 7 條、合成兩層以上的圓角和不軸對齊的 clip、`can_be_layer` 放寬、`compositing.rs` 照抄 effect，reftest、WPT、端對端、情境，量第 5 條的 k。不選一次做完（出錯時分不出是 compositor 還是 paint）。
9. **轉過的圓角 clip 用它自己的空間的 render surface，不用 mask layer（T1）**（2026-11-29，使用者決定）：圓角 clip 和它畫進去的空間不軸對齊時（例如轉了 30 度、有 `border-radius` 的捲動容器），和矩形的一樣合成一個 `ClipAxisAlignment` 的 effect：render surface 在 clip 的空間，clip 在裡面是軸對齊的圓角，layer 的 quad 照一般的 shader 圓角帶它；改了第 4 條（原本給 mask layer），第 4 段只剩 `clip-path`。Chromium 不這樣做：cc 的 `ClipNode` 只有矩形，圓角是 `EffectNode` 的 `mask_filter_info`，套在 effect 畫到外面的空間（不軸對齊時 shader 畫不出，Blink 的 `ShaderBasedRRect` 對 `kSyntheticFor2dAxisAlignment` 直接放棄、用 `EmitClipMaskLayer`），一個 clip 只合成一個 effect，沒有「軸對齊的 surface 裡再一層快速圓角」；machopo 的 compositor 的 clip 本來就帶圓角，render surface 裡的 clip 照它自己的空間套（第 2a 段），接得起來。Chromium 在這裡也建一張在 clip 的空間的 render surface，所以 T1 只是少了 mask：不必 raster mask 的 tile（300×300 CSS px 在 2x 約 8 個、2 MB）、每個 frame 少畫一次整個範圍的 `DstIn`、縮放時 mask 不必重新 raster；兩者都在 clip 的空間畫好再轉著取樣一次，邊的品質一樣（和直接畫的比用 fuzzy 的 reftest）。不選照第 4 條用 mask layer（T2：和 Chromium 一樣，邊由 vello 畫，但多 raster 一個 picture layer、多畫一次 `DstIn`）。
10. **有條件的 render surface 底下的 clip：照 Blink 保守地判斷，加上 machopo 的裁 quad（K3）**（2026-11-29，使用者決定）：paint 合成 effect 時要判斷 clip 和它畫進去的空間對不對齊，但 opacity 有沒有 render surface 是 compositor 照數量決定的（第 2 條），paint 看不到。照 Blink 的 `EffectStateMayBe2dAxisMisalignedToRenderSurface`：交給 compositor 的 opacity 的空間和外面的可能不對齊時（轉過、skew），它裡面的 clip 畫進去的空間是「兩個之一」；clip 和兩個都對齊時是 scissor，和 layer（或畫 render surface 的 quad 的空間）對齊時裁 quad（RFC 0137 的第 2 條，在哪個空間都成立），都不是才合成 `ClipAxisAlignment`（在 clip 自己的空間，有沒有那個 opacity 的 surface 都一樣）。Blink 碰到「可能不對齊」就替裡面每個 clip 合成；machopo 有裁 quad，常見的情況（裡面沒有 clip、或是和它的內容同方向的捲動容器）不必合成。compositor 照第 2 條不變。不選讓轉過的 opacity 一律保留 render surface（K1：規則簡單，但轉過、只控制一個 layer 的 opacity 每個 frame 多一個 pass，例如轉過的半透明 canvas，Blink 不多）。
11. **第 3 段分成 3a（protocol 和 Viz）、3b（compositor 和 paint）**（2026-11-30，使用者決定）：3a 是 filter 的資料和 `check`、Viz 畫 filter（color matrix、照 vello 的 decimated blur、陰影），用手組的帶 filter 的 frame 的 offscreen 像素測試和 vello_cpu 畫的直接比，compositor 和 paint 不動（畫面不變）；3b 是 compositor 的 effect 帶 filter（`Filter` 的理由、範圍和 damage 照 filter 擴大）、paint 交出 filter 的 effect（`can_be_layer` 拿掉 filter），reftest、WPT 的 filter-effects、端對端、情境；第 2b 段拿 filter 當「不成為 layer」的 hit test 測試改成直接告訴 paint 哪些容器是 layer（filter、之後 `clip-path` 底下的都會是 layer，不再有 CSS 能讓有東西可捲的容器不是）。不選一次做完（blur 對不上時分不出是 Viz 的算法還是 compositor 給的範圍和比例）。
12. **color matrix 照順序一個一個套，最後的幾個由畫 pass 的 quad 乘（CM2）**（2026-11-30，使用者決定）：第 3 條原本寫「在 render pass 的 quad 的 fragment shader 裡乘，連續的幾個先在 CPU 上乘成一個」，3a 實作時發現兩件事：每個 filter 函式的結果都夾到 0 到 1（Skia 的 matrix color filter 每個都夾，machopo 的 raster 也是），例如 `brightness(2) brightness(0.5)` 不等於什麼都不做，所以不能先乘成一個；blur 或陰影前面的 color matrix 不能等到 quad 取樣時才乘。改成：pass 的 filter 裡，最後一個不是 color matrix 的之後的那些（都是 color matrix 時是全部），由畫那個 pass 的 quad 取樣之後照順序乘，最多 8 個（每個 quad 一段 uniform，dynamic offset，656 bytes；CSS 的 filter 很少更多，多的照下面的畫）；其他的 quad 是 0 個。在它們前面的各自畫一次，進另一張 texture。Chromium 一樣：整串都是 color filter 時，SkiaRenderer 畫 render pass 的 quad 時把它當 paint 的 color filter，其他的串成 image filter。最常見的 `grayscale`、`brightness`、`opacity()` 因此不必多畫一次整個 pass、多佔一張 texture（2x 下 1280×800 的 `grayscale(1)`：16 MB 的 texture、每個 frame 約 32 MB 的讀寫）。代價是 quad 的 shader 和 pipeline 多一個 uniform，所有 quad 都要綁（換了才重綁）；轉過、縮放的 pass 先雙線性取樣再乘，邊上和 raster 差一點（Chromium 也一樣）。不選每個 color matrix 都另外畫（CM1：簡單、quad 的 shader 不動，但上面那些每個 frame 都要多畫、多佔記憶體）。
13. **滾輪落在 `clip-path` 底下的捲動容器時，compositor 照路徑判斷（W3）**（2026-11-30，使用者決定）：容器成為 layer 之後由 compositor 判斷滾輪給誰；`clip-path` 是任意形狀，外框裡、路徑外的地方 main thread 的 hit test 打不到這個容器（捲底下的）。renderer 把 clip 的路徑也帶給 compositor 的 clip node（只給判斷滾輪用，畫照舊是 mask layer；`Arc` 共用、不複製），compositor 判斷時點要在路徑裡（`gfx::Path::contains`，和 main thread 的 hit test 同一個），結果和 main thread 一樣，JS 忙時也照樣捲；每個滾輪多幾次點在路徑裡的判斷，protocol 不變。Chromium 的 cc 的 clip node 只有矩形；Blink 的 mask layer 是 hit-testable，註解提到 `IsInitialScrollHitTestReliable`，看起來 cc 判斷不可靠時在捲動開始時請 main thread 做 hit test（沒有確認）。不選用外框（W1：和圓角現在一樣、程式最少，但 `circle()` 的四個角約佔外框的 21%，那裡的滾輪捲錯）；不選交給 main thread（W2：對得上，但 JS 忙時捲不動，目標的「`clip-path` 底下的容器 JS 忙時照樣捲」要改）。圓角現在用外框判斷，之後可以照同樣的方式精確，不在這一段。
14. **第 4 段不分段（S1）**（2026-11-30，使用者決定）：protocol 和 Viz 的 `DstIn`（`SharedQuadState` 一個欄位、Viz 一個 blend state）、paint 合成 `ClipPath` 的 effect 和 mask layer、compositor 和 renderer、改寫拿 `clip-path` 當「不成為 layer」的測試，一次做完。Viz 的部分小，`DstIn` 的像素測試和 mask layer 的 reftest 一起看，出問題時比較好判斷在哪裡。不選照第 3 段分成 4a、4b（S2：4a 只有一個欄位和一個 blend state，單獨審查的價值不大）。

## 待決定

無（「分階段」的每一段開始前，再決定那一段的事）。

## 之後的可能

- `mix-blend-mode`、`backdrop-filter`、`mask-image`（各自的 RFC，建在這份的 render surface 上）。
- RFC 0049：opacity、filter 的動畫在 compositor 上跑，effect tree 的值在 impl thread 上改。
- render pass 的快取、Viz 的 partial swap。
- `F2`：OOPIF 的 surface 嵌在任何效果底下。

# RFC 0138 的進度：compositor 的 render surface 和 Viz 的多個 render pass

<!-- 排程（開始實作）時複製進 RFC 的資料夾。怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

完成：2026-11-30，Linux（Fedora 45，x86_64，AMD Radeon 890M，Vulkan）。開始日期：2026-11-29。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a. protocol 和 `WgpuRenderer` 會畫多個 render pass（`Material::RenderPass`、`check` 的 id 和參照、非 root 的 pass 的 texture、render pass 的 quad 的矩陣、clip、圓角、opacity、反鋸齒） | 做完 | 2026-11-29 |
| 1b. aggregator 保留子 surface 的 pass、合併或不合併 root pass（分頁的圓角、轉過的嵌入）、每個 client 的上限 | 做完 | 2026-11-29 |
| 2a. compositor 的 effect tree 和 render surface（理由、範圍和空間、多個 pass、opacity 0 不畫） | 做完 | 2026-11-29 |
| 2b. paint 交出 effect（第 7 條）、合成兩層以上的圓角和不軸對齊的 clip（矩形和圓角的，第 9、10 條）、`compositing.rs` 照抄 effect；fixed 盒子、轉過的圓角的捲動容器、reftest、端對端、量上限的 k | 做完 | 2026-11-30 |
| 3a. protocol 和 Viz 畫 filter（color matrix、blur、陰影；最後的 color matrix 由 quad 乘） | 做完 | 2026-11-30 |
| 3b. compositor 的 effect 帶 filter、paint 交出 filter 的 effect；hit test 測試改寫 | 做完 | 2026-11-30 |
| 4. `clip-path`（mask layer、`DstIn`、compositor 照路徑判斷滾輪） | 做完 | 2026-11-30 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| **protocol** | |
| `CompositorFrame::check`：render pass 的 quad 只畫排在它的 pass 之前的 pass（不是之後的、不是自己、不是沒有的），可以畫好幾次；pass 的 id 不重複（root 也是） | `cargo test -p protocol --lib -- viz::tests::a_quad_draws_a_pass_drawn_before_its_own` |
| `check`：每個 pass 的 filter 最多 32 個（剛好 32 個的收），數都是有限的、blur 和陰影的 sigma 不是負的；root pass 的 quad 不能是 `DstIn` | `cargo test -p protocol --lib -- viz::tests::a_passs_filters viz::tests::a_mask_is_in_a_pass` |
| **Viz：render pass** | |
| pass 的範圍是 `output_rect` 蓋到的整數像素、最多是 texture 的上限，沒有面積或不是有限的數的不畫；它的 texture 每邊取到 64 的倍數、最多是上限 | `cargo test -p viz --lib -- wgpu_renderer::tests::a_pass` |
| 畫出來的：pass 畫進自己的 texture，畫它的 quad 照矩陣放、1:1 取最近點、pass 沒畫的地方是透明的；畫它的 quad 帶 opacity 時整個 pass 一起淡（重疊的地方不會比較深）；pass 從自己的原點畫起（quad、clip、圓角都是）；pass 畫 pass；pass 自己的圓角和畫它的 quad 的圓角都裁得到；轉過的 pass 雙線性取樣、邊反鋸齒；放大的 pass 雙線性取樣；沒有 pass 的 frame 是背景色；畫沒有的、沒有面積的 pass 什麼都不畫，id 重複的 pass 只畫第一個；pass 的 texture 跨 frame 留著、夠大就重用、frame 沒有它就放掉 | `cargo test -p viz --lib -- wgpu_renderer::drawing_tests::a_pass wgpu_renderer::drawing_tests::passes wgpu_renderer::drawing_tests::a_frame_without`（GPU；`MACHOPO_GPU_ADAPTER=cpu` 時 CPU 的 adapter，以下的像素測試同） |
| 分頁的圓角裁得到分頁裡有自己的圓角、碰到分頁的角的 layer | `cargo test -p viz --lib -- wgpu_renderer::drawing_tests::a_tabs_rounded_corners` |
| **Viz：filter** | |
| Viz 畫 filter 和 raster（vello_cpu）畫的一樣：blur（σ 1、3、8：不縮小、縮小一次、兩次）、color matrix（grayscale、會加上常數的 invert）、陰影（在原本的底下、只有陰影；之後接 color matrix）、blur 之後的 color matrix；每個通道差 3 以內（GPU 上 1 以內） | `cargo test -p viz --lib -- wgpu_renderer::drawing_tests::a_blur_is wgpu_renderer::drawing_tests::a_color_matrix wgpu_renderer::drawing_tests::a_drop_shadow wgpu_renderer::drawing_tests::filters_go` |
| color matrix 照順序一個一個套、每個之後夾到 0 到 1（`brightness(2) brightness(0.5)` 五次是一半亮）：blur 前面的另外畫、blur 後面的十個（兩個另外畫、八個在 quad 裡）、十一個，都和 raster 一樣；只有 color matrix 的 pass 由畫它的 quad 乘、不另外用 texture，之後畫的別的 quad 不受影響 | `cargo test -p viz --lib -- wgpu_renderer::drawing_tests::color_matrices_are_drawn_in_order wgpu_renderer::drawing_tests::a_passs_color_matrices` |
| texture 外面對 filter 是透明的：從外面移進來的陰影和 raster 一樣，邊上的 blur 不把邊重複出去 | `cargo test -p viz --lib -- wgpu_renderer::drawing_tests::what_is_past_a_textures_edges` |
| blur 的 sigma 最大 532（Skia 的 `kMaxSigma`）：更大的畫得和 532 一樣（不會一直縮小下去），Viz 和 raster 都是，兩邊的上限相同 | `cargo test -p viz --lib -- wgpu_renderer::drawing_tests::a_blur_past_the_largest`、`cargo test -p raster --lib -- a_blur_past_the_largest` |
| filter 用的 texture 照大小留給下一個 frame，下一個 frame 沒用到的放掉；之前帶 filter、這個 frame 不帶的 pass 畫它自己畫的 | `cargo test -p viz --lib -- wgpu_renderer::drawing_tests::filters_draw_into` |
| blur 的 kernel 換成雙線性取樣：中間一個、每兩個合成一個、剩一個的在它的 texel 上；quad 乘的是最後一個不是 color matrix 的之後的，最多 8 個 | `cargo test -p viz --lib -- filters::tests` |
| **Viz：mask 和 aggregator** | |
| `DstIn` 只留下 mask 蓋住的（不透明的全留、一半的留一半、透明的擦掉，沒蓋到的不動），之後畫的照常疊上去；root pass 裡的不畫 | `cargo test -p viz --lib -- wgpu_renderer::drawing_tests::a_mask_keeps_only_what_it_covers` |
| aggregator：子 surface 的 root 以外的 pass 照樣是 pass、在 root 之前，id 照 client 和它自己的 id 換成 Viz 的、跨 frame 不變，client 的 frame 沒有它了就忘掉；畫它的 quad 指到新的 id，沒有的不畫；同一個 surface 嵌兩次只複製一次；複製時帶著 pass 的 filter 和 quad 的混合，為不合併的 surface 建的 pass 和 root 沒有 filter | `cargo test -p viz --lib -- surface_aggregator::tests::a_surfaces_passes surface_aggregator::tests::a_surface_embedded_twice surface_aggregator::tests::a_clients_pass_keeps` |
| aggregator：嵌入時半透明、轉過、兩個圓角疊不起來的 surface 成為自己的 pass（背景色在裡面），畫它的 quad 帶嵌入的矩陣、clip、圓角、opacity 和 layer rect；圓角在嵌入的圓角裡的、縮放的照舊合併（圓角跟著縮放） | `cargo test -p viz --lib -- surface_aggregator::tests::a_surface_faded surface_aggregator::tests::a_surface_under_two surface_aggregator::tests::a_surface_turned surface_aggregator::tests::an_embedded_surface` |
| 每個 client 的 root 以外的 pass 最多是它的 root 的 8 倍面積（剛好用完的算），超過的不複製、畫它的 quad 什麼都不畫；不合併時建的 pass 算嵌入它的 client 的 | `cargo test -p viz --lib -- surface_aggregator::tests::a_clients_passes_cover` |
| **compositor** | |
| render surface：opacity 控制兩個 layer 時有（它們的 quad 在自己的 pass、不淡，root 的一個 quad 淡著畫它，1:1）；控制一個 layer 或一個 render surface 時沒有（opacity 乘進那個的 quad）；opacity 0 的和它裡面的不畫、不 raster；並排的和巢狀的各一個 pass、在畫它的 pass 之前 | `cargo test -p compositor --lib -- layer_tree_host_impl::tests::an_opacity layer_tree_host_impl::tests::an_effect_of_opacity_zero layer_tree_host_impl::tests::render_surfaces_side_by_side` |
| render surface 的 clip：layer 的 clip 畫到它的 effect 的 clip 為止，effect 的 clip 和外面的在畫它的 quad 上；跳出 effect 的 clip 的 layer 讓它再往外；合成的圓角在畫它的 quad 上、layer 只帶最內層的；合成的軸對齊的 clip 在 render surface 的空間裡是 scissor、畫它的 quad 轉著；和它的軸對齊、不和外面的對齊的 clip 裁掉畫它的 quad | `cargo test -p compositor --lib -- layer_tree_host_impl::tests::a_surfaces layer_tree_host_impl::tests::a_rounded_corner_effect layer_tree_host_impl::tests::a_clip_axis_alignment` |
| 只平移小數像素的 render surface 是 document 的像素移動整數的像素：裡面的和畫它的 quad 都在整數像素上；多個 pass 一起守 Viz 的 quad 的上限，先畫的 pass 留著、root 最底下的先丟 | `cargo test -p compositor --lib -- layer_tree_host_impl::tests::a_surface_only_moved layer_tree_host_impl::tests::a_frames_passes_keep` |
| filter：一個 layer 也有 render surface，在 pass 的像素裡（2x 時 sigma 和位移兩倍，非等比縮放的空間各軸各自乘），pass 照它擴散的距離往外擴；換成 Viz 的數時個數、sigma、不是有限的數都守住；看得到的範圍、interest rect、tile 記憶體的順序和 damage 照它擴散的距離擴大；什麼都看不到的不建 pass，reach 大到無限的照樣畫 | `cargo test -p compositor --lib -- tests::a_filter tests::a_filters tests::a_layer_a_filter tests::what_a_filter_spreads tests::what_changed_under_a_filter` |
| mask layer 的 quad 在 `ClipPath` 的 render surface 裡畫成 `DstIn`，透明的 tile 也畫；root 的 quad 都是 `SrcOver` | `cargo test -p compositor --lib -- tests::a_mask_layers` |
| 判斷滾輪時照 clip 的路徑：外框裡、路徑外的是 viewport 的 | `cargo test -p compositor --lib -- a_wheel_picks_a_container_inside_a_path_clips_paths` |
| **paint** | |
| 交出 effect：opacity、filter 底下的 canvas 是 layer、在那個 effect 裡；只蓋住一個 layer 的 filter（fixed 盒子在它的 containing block 裡）畫進那個 layer；layer 不畫交出去的 effect，畫更內層的；filter 在捲動容器自己身上、chunk 全在它的 layer 裡時照樣交（opacity 照舊畫進去）；document 的 layer 留在第一個、不在 effect 裡 | `cargo test -p paint --test it -- layerize::a_canvas_under_an_effect layerize::a_filter_over_one_layer layerize::a_layer_doesnt_paint layerize::a_filter_outside_its_layers_clip layerize::the_documents_layer_stays_first` |
| 捲動容器：filter、`clip-path` 的多邊形底下的是 layer，在交出去的或合成的 effect 裡；`circle()` 底下的沒有合成的 effect（最內層的圓角在 quad 上）；沒東西可捲、壓扁的照舊畫進去；filter 底下的 sticky 盒子由 compositor 移動 | `cargo test -p paint --test it -- layerize::a_scroller_under_a_filter layerize::a_scroller_under_a_clip_path layerize::scrollers_with_nothing_to_scroll layerize::the_compositor_moves_the_sticky` |
| 合成 effect：兩層圓角的外層一個 `RoundedCorner`；轉了不同角度的內層容器在外層 clip 的空間一個 `AxisAlignment`；轉過的 opacity 底下、只和 root 對齊的 clip，和轉過的 opacity 可能帶的、只和 layer 對齊的 clip，各一個 `AxisAlignment`（K3）；filter、路徑的 render surface 一定有，對齊它的 clip 不必合成；兩層圓角的 canvas | `cargo test -p paint --test it -- layerize::a_scroller_is_a_layer_under_rounded layerize::a_scroller_in_a_turned_one layerize::a_clip_under_an_opacity layerize::a_clip_over_an_opacity layerize::a_clip_on_a_filters_axes layerize::a_canvas_is_a_layer_under_rounded` |
| `clip-path` 剛好是一個 `inset() round`、`circle()`、`inset()` 時，clip node 是那個圓角矩形、不帶路徑（畫成 `ClipRRect`）；多邊形是路徑 | `cargo test -p paint --test it -- artifact::a_clip_path_of_a_rounded_rect_alone` |
| 交給 compositor 的 filter 改了，layer 不重新 raster（只比 layer 自己畫的 effect） | `cargo test -p paint --test it -- raster_invalidation::a_changed_filter_the_compositor_draws` |
| hit test 的測試直接指定哪些容器是 layer（`Page::with_layers`） | `cargo test -p paint --test it -- hit_test::` |
| **renderer 和 gfx** | |
| renderer 建 compositor 的 effect：opacity（兩個 layer 在裡面）、filter（理由是 `Filter`）、合成的圓角（它的 clip 是那個圓角）、合成的軸對齊（它的 clip 是那個 clip 的外面一層）、路徑（`ClipPath`，它的 clip 是那個路徑的 clip），每個 layer 在它最內層的；scroll tree 照傳進來的 `composited` | `cargo test -p renderer --lib -- compositing::tests::the_effects_around compositing::tests::a_filter_around compositing::tests::the_scroll_tree` |
| mask layer 在路徑的 effect 的最後、`DstIn`、在 clip 的空間、範圍是外框取到整數像素；再畫一樣的時沿用同一個 layer 和 display list；在 fixed 盒子裡時是 fixed 的 | `cargo test -p renderer --lib -- compositing::tests::a_path_clips_mask` |
| `gfx::RRectF::contains_rect`：矩形的四個角都在圓角矩形裡（邊上算），NaN 不算 | `cargo test -p gfx --lib -- a_rounded_rect_contains_a_rect` |
| `gfx::Path` 記下加在空路徑上的矩形、橢圓、圓角矩形（radii 照 Skia 調整過的）；移動、縮放之後照樣是，轉、翻、壓扁之後不是；之後再加任何東西、加在別的東西之後、合併別的路徑都不是；路徑相等只比點和填色規則 | `cargo test -p gfx --lib -- a_rect_oval_or_rounded_rect_alone paths_are_the_same_by_their_segments` |
| **畫出來的（reftest）** | |
| opacity 群組裡的 fixed 盒子重疊的地方只淡一次；opacity 底下捲過的捲動容器（背景和內容一起淡）；兩層圓角裡捲過的；轉過、有圓角、捲過的；opacity 底下的 canvas | `python3 scripts/test.py reftest effects/opacity-group-fixed.html effects/opacity-scroller.html effects/rounded-in-rounded-scroller.html transforms/scroller-turned-rounded.html effects/canvas-opacity.html` |
| blur 底下捲過的捲動容器、灰階和陰影底下捲過的、縮放 1.5 倍又 blur 的、blur 和 sepia 底下的 canvas（Viz 和 raster 的 blur 差幾階） | `python3 scripts/test.py reftest effects/blur-scroller.html effects/shadow-scroller.html effects/canvas-filter.html transforms/scroller-scaled-blur.html` |
| `clip-path` 的多邊形底下捲過的捲動容器、`circle()` 底下的、多邊形底下的 canvas | `python3 scripts/test.py reftest effects/clip-path-scroller.html effects/clip-path-circle-scroller.html effects/clip-path-canvas.html` |
| **端對端和視窗** | |
| main thread 忙的時候滾輪照樣捲 opacity、filter、`clip-path` 的多邊形底下的，兩層圓角裡的，轉過又有圓角的容器，之後點到捲進來的連結；捲成為 layer 的容器（縮放、opacity、filter 底下的）不重新 raster | `cargo test -p browser --test it -- a_container_layer_in_a_render_surface scrolling_a_container_layer_rasters_nothing_again` |
| 在視窗裡：`about:demo` 轉過、有圓角、有陰影、淡出的盒子，main thread 忙的時候照樣捲，之後點到捲進來的那一列 | `python3 scripts/test.py scenarios demo-turned`（`--window` 在真的視窗裡） |
| 在視窗裡：側邊欄的版面下，分頁的卡片的圓角蓋過填滿它的、有圓角的捲動容器 | `python3 scripts/test.py scenarios card-corners --window`，看 `card-corners` 的截圖 |

## 做過的檢查

### 新的測試

- protocol：`check` 的 pass 的參照和 id、filter 的個數和數、root 的 mask。
- Viz：`WgpuRenderer` 的 pass 的範圍和 texture、像素測試約 25 個（render pass、分頁的圓角、每一種 filter 和 raster 直接比、color matrix 的順序、texture 的邊、最大的 sigma、texture 的重用、`DstIn`）、shader 的 WGSL 檢查、`LinearKernel` 和 quad 的 color matrix 的單元測試；aggregator 9 個（pass 和 id、合併和不合併、上限、嵌兩次、filter 和混合）。
- compositor：render surface 的理由、clip、範圍、上限，filter 的範圍、縮放、數、看得到的範圍、interest rect、tile 的記憶體、damage，mask layer 的 quad，滾輪照路徑。
- paint：交出 effect 和切 layer、合成的 effect（圓角、軸對齊、K3 的兩個方向、路徑）、filter 和 `clip-path` 底下的捲動容器和 canvas、document 的 layer、raster invalidation、圓角矩形的 `clip-path`。
- renderer：compositor 的 effect（opacity、filter、合成的、路徑）、mask layer。gfx：`RRectF::contains_rect`、`Path` 記下的形狀和相等。raster：sigma 的上限。
- reftest 12 份、browser 的端對端（opacity、filter、`clip-path`、兩層圓角、轉過的圓角；捲動不重新 raster）、情境 `card-corners`；`about:demo` 和情境 `demo-turned` 的轉過的盒子加了圓角、opacity 和陰影。

### 改了的測試

- 拿某種效果當「不成為 layer」的測試，每一段那種效果成為 layer 時跟著改：opacity 和兩層圓角的（2b）先改成 `filter: opacity(…)`，filter 的（3b）再改；第 4 段之後沒有 CSS 能讓有東西可捲的容器不是 layer（壓扁的除外，它也不進 region）。最後的做法：paint 的 hit test 測試直接指定哪些容器是 layer（`Page::with_layers`）；renderer 走整條 pipeline 的兩個也直接指定（`composited` 由 `FrameView` 算一次、傳給 `PaintArtifactCompositor::update`，layerize（`paint::layerize_with`）和 scroll tree 用同一份，原本三處各算一次）；layerize、raster invalidation、canvas、sticky 的改用 `overflow: clip`（有 clip、不是捲動容器）或壓扁的空間（`scale(0, 1)`）。
- browser 的 `scrolling_a_container_layer_rasters_nothing_again`：opacity、filter 底下的改成成為 layer、捲動不重新 raster。paint 的 artifact 測試裡 `inset()`、一個 `<rect>` 的 `<clipPath>` 現在是矩形的 clip，改用多邊形當路徑的例子。

### 找到的問題（都在 commit 之前修好）

- 非 root 的 pass 的 texture 比它的範圍大（取到 64 的倍數），頂點換成 NDC 時原本用範圍的大小，內容被拉長（1a）。
- 1a 的測試用 `Transform::rotate(FRAC_PI_4)`：`rotate` 收的是度數（2a 發現）。
- 原本就有、這份修好的：opacity 群組裡的 fixed 盒子重疊的地方淡兩次（reftest 原本差 65）；分頁的圓角裁不到分頁裡有自己圓角的 layer。
- 第 2 段開始前加的限制（fixed 盒子在祖先的 filter 底下自成 layer）不成立：filter 是 fixed 後代的 containing block，刪掉（2b）。
- 很大的 sigma 平方之後是無限大，`vello_common` 的規劃停不下來：Viz 照收的話整條 Viz thread 卡住，raster 交給 vello 時整個 layer 被略過；照 Skia 兩邊都夾到 532（3a）。
- 取樣器的 clamp-to-edge 把 texture 的邊重複出去，vello_cpu 和 Skia（decal）當成透明；改成取樣碰到邊時自己讀四個 texel（3a）。內容貼著 texture 的邊時 blur 比 raster 淡一點（σ 3 時邊上 116 比 145），compositor 在 filter 四周留了空間，只有 clip 切掉的地方會貼邊。
- filter 在捲動容器自己身上、背景沒畫東西時，照第 7 條畫進捲動容器的 layer，會被 layer 的 clip 裁掉擴散的部分，paint 的檢查在 renderer 裡 panic；照 Blink 的 `CanUpcastWith` 也交（3b，browser 的測試抓到）。
- 第一個 chunk 就在交出去的 effect 裡時，document 的 layer（不透明、白色背景）被切進 effect，背景進了 filter 的 render surface（3b，`shadow-scroller` 的 reftest 抓到；2b 的 opacity 看不出來）。
- raster invalidation 比 chunk 的整串 effect，改了交出去的 opacity 或 filter 會重新 raster（3b）。
- mask layer 路徑外的透明 tile 被 compositor 略過，`DstIn` 擦不掉底下的（4）。
- `gfx::Path` 多了記下的形狀之後，layout 帶著它的 enum 太大（改成 `Box`），derive 的 `PartialEq` 讓同樣點的路徑不相等（改成只比點和填色規則）（4）。

### mutation test

| 段 | spec | 個數 | 結果 |
| --- | --- | --- | --- |
| 1a | `mutants-1a.toml` | 18 | 全部抓到；第一輪「沒有 pass 的 frame 不清輸出」沒抓到（走不到，但程式照舊清成背景色），補了測試 |
| 1b | `mutants-1b.toml` | 14 | 全部抓到；第一輪「剛好用完預算的不放」沒抓到（只數個數），改成看放了哪幾個 |
| 2a | `mutants-2a.toml` | 20 | 全部抓到 |
| 2b | `mutants-2b.toml` | 16 | 全部抓到；第一輪 3 個沒抓到（只在 canvas 上的 opacity、在交出去的 effect 的邊界切 layer、組不包住 layer 的 clip），都補了測試 |
| 3a | `mutants-3a.toml` | 35 | 全部抓到（拿掉 Viz 的 sigma 上限的 hung，算抓到）；第一輪「raster 的 sigma 沒有上限」沒抓到（vello 略過的頁面和模糊到看不見的一樣），改成一大片紅色 |
| 3b | `mutants-3b.toml` | 20 | 全部抓到；filter 的 reach 的上限是多餘的（`f32` 的 `min`、`max` 略過 NaN，無限大的 reach 照樣畫得出），拿掉；兩處走不到的程式也拿掉 |
| 4 | `mutants-4.toml` | 24 | 全部抓到 |

每段寫 spec 前先補了 mutant 會碰到、卻沒有測試走到的地方（例如 color matrix 會加常數的那一個、mask 的範圍取整數像素、Viz 不畫 root pass 裡的 mask）。

### 不穩定的測試

整個 workspace 一起跑、機器很忙時偶爾失敗，單獨跑都過：shell 的 `devtools_log::a_new_window_a_click_doesnt_open_is_logged_at_the_document`（RFC 0132 記下的；2b、4 各一次，單獨跑 3 次、5 次都過）、`script::an_idle_period_ends_at_the_next_frame_once_frames_are_drawn`（2b 一次：`load` 之後 100 ms 要求 idle callback，假設那時沒有 frame 在畫；單獨跑 20 次都過）。

### 量測

- k（第 5 條）：暫時在 aggregator 記下每個 client 每個 frame 用掉幾倍（沒有留下），跑情境 102 次和 reftest 161 個：64 個 frame 有 pass，最多 1.66 倍（`about:demo` 的轉過的盒子），其次 1 倍（分頁的圓角）和以下；k 定為 8。
- Viz 的 filter 和 raster 的差：GPU 上每個通道最多 1，`MACHOPO_GPU_ADAPTER=cpu` 最多 3（σ 8，縮小兩次）。WPT 的 `css/filter-effects/clip-under-filter-001.html`、`-002.html` 的 blur 改由 Viz 畫之後和參考頁差最多 5（11247 個像素：縮小的格子起點的奇偶不同），metadata 記 `fuzzy`。

### 跑過的檢查

- 每段：改到的 crate 的測試和 clippy、`sanity.py`；動到 `WgpuRenderer`（視窗那一層）的段（1a、3a、4）和每段做完時跑 reftest、情境和真視窗的情境。
- 最後（2026-11-30，Linux）：`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`；`sanity.py` 的 numerics、docs、boundary、deps、tests、unsafe、spans；`cargo test --workspace --no-fail-fast` 5273 通過、0 失敗、1 忽略；`python3 scripts/test.py reftest`（168，0 個非預期的結果）；`python3 scripts/test.py scenarios`（102 次，0 失敗）；`python3 scripts/test.py scenarios --window`（Wayland，77 次，0 失敗；`pipe --window` 通過），看過 `demo-turned`（轉過的盒子的陰影跟著它轉、在它下方，圓角平滑，捲過的列裁在圓角矩形裡）和 `card-corners`（卡片的圓弧約 7 個像素，角上是側邊欄的灰色）的截圖；`python3 scripts/test.py wpt css/css-masking css/filter-effects css/css-transforms css/css-backgrounds css/css-overflow css/css-position html/canvas css/css-color css/compositing css/cssom-view css/css-contain css/css-shapes svg/painting`（3308 個測試、30608 個 check），0 個非預期的結果。
